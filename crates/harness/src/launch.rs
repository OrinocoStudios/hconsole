//! How to start each agent's ACP adapter so that it runs with the harness's
//! preamble and, over SSH, only with the remote tools. Values come from the
//! 2026-12-14 ACP spikes. The user's global context is dropped for Claude
//! (`settingSources: []`) and Grok (private `GROK_HOME`); Codex still loads
//! `~/.codex` (pending).

use std::path::PathBuf;

use config::Agent;
use serde_json::{Value, json};

/// A stdio MCP server, as ACP's `session/new` takes it.
#[derive(Debug, Clone, PartialEq)]
pub struct McpServer {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

pub struct Session<'a> {
    pub preamble: &'a str,
    /// The prepared `GROK_HOME` (see [`crate::grok_home`]).
    pub grok_home: PathBuf,
    /// Remote tools for an SSH session. Grok needs none: it routes its own
    /// file and terminal calls through the ACP client.
    pub remote_tools: Option<McpServer>,
}

#[derive(Debug, Default, PartialEq)]
pub struct LaunchSpec {
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    /// ACP `authenticate` method to call before `session/new`, if any.
    pub auth_method: Option<String>,
    /// Fields merged into the `session/new` params.
    pub session_new: Value,
}

pub fn spec(agent: Agent, session: &Session) -> LaunchSpec {
    let remote = || -> Vec<Value> { session.remote_tools.iter().map(McpServer::to_acp).collect() };
    let over_ssh = session.remote_tools.is_some();
    match agent {
        Agent::Claude => {
            let mut options = json!({ "settingSources": [] });
            if over_ssh {
                options["disallowedTools"] = json!(CLAUDE_NATIVE_TOOLS);
            }
            LaunchSpec {
                program: "claude-agent-acp".into(),
                session_new: json!({
                    "mcpServers": remote(),
                    "systemPrompt": {"mode": "append", "content": [{"type": "text", "text": session.preamble}]},
                    "_meta": {"claudeCode": {"options": options}},
                }),
                ..LaunchSpec::default()
            }
        }
        Agent::Codex => {
            let mut config = json!({ "developer_instructions": session.preamble });
            if over_ssh {
                config["features"] = json!({"shell_tool": false, "unified_exec": false, "apply_patch_freeform": false});
            }
            LaunchSpec {
                program: "codex-acp".into(),
                env: vec![("CODEX_CONFIG".into(), config.to_string())],
                session_new: json!({ "mcpServers": remote() }),
                ..LaunchSpec::default()
            }
        }
        Agent::Grok => LaunchSpec {
            program: "grok".into(),
            args: vec!["agent".into(), "stdio".into()],
            env: vec![("GROK_HOME".into(), session.grok_home.display().to_string())],
            auth_method: Some("grok.com".into()),
            session_new: json!({ "mcpServers": [] }),
        },
    }
}

/// Claude Code tools that touch files or run commands; blocked when the
/// remote tools must do that work instead.
const CLAUDE_NATIVE_TOOLS: &[&str] = &[
    "Read",
    "Write",
    "Edit",
    "MultiEdit",
    "Bash",
    "BashOutput",
    "KillShell",
    "Glob",
    "Grep",
    "NotebookEdit",
    "LS",
];

impl McpServer {
    fn to_acp(&self) -> Value {
        let env: Vec<Value> = self
            .env
            .iter()
            .map(|(name, value)| json!({"name": name, "value": value}))
            .collect();
        json!({"name": self.name, "command": self.command, "args": self.args, "env": env})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(remote: bool) -> Session<'static> {
        Session {
            preamble: "Start with [OH].",
            grok_home: PathBuf::from("/tmp/grok-home"),
            remote_tools: remote.then(|| McpServer {
                name: "remote".into(),
                command: "orinoco-remote".into(),
                args: vec!["--host".into(), "homelab".into()],
                env: vec![("A".into(), "1".into())],
            }),
        }
    }

    fn env<'a>(spec: &'a LaunchSpec, key: &str) -> Option<&'a str> {
        spec.env
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    #[test]
    fn claude_appends_preamble_and_drops_user_settings() {
        let s = spec(Agent::Claude, &session(false));
        assert_eq!(s.program, "claude-agent-acp");
        assert_eq!(
            s.session_new["systemPrompt"],
            json!({"mode": "append", "content": [{"type": "text", "text": "Start with [OH]."}]})
        );
        assert_eq!(
            s.session_new["_meta"]["claudeCode"]["options"]["settingSources"],
            json!([])
        );
        assert_eq!(s.session_new["mcpServers"], json!([]));
        assert!(
            s.session_new["_meta"]["claudeCode"]["options"]
                .get("disallowedTools")
                .is_none()
        );
    }

    #[test]
    fn claude_over_ssh_gets_remote_tools_and_no_native_ones() {
        let s = spec(Agent::Claude, &session(true));
        assert_eq!(
            s.session_new["mcpServers"],
            json!([{"name": "remote", "command": "orinoco-remote", "args": ["--host", "homelab"],
                    "env": [{"name": "A", "value": "1"}]}])
        );
        let blocked = &s.session_new["_meta"]["claudeCode"]["options"]["disallowedTools"];
        for tool in ["Read", "Write", "Edit", "Bash", "Glob", "Grep"] {
            assert!(
                blocked.as_array().unwrap().contains(&json!(tool)),
                "{tool} not blocked"
            );
        }
    }

    #[test]
    fn codex_gets_preamble_through_codex_config() {
        let s = spec(Agent::Codex, &session(false));
        assert_eq!(s.program, "codex-acp");
        let config: Value = serde_json::from_str(env(&s, "CODEX_CONFIG").unwrap()).unwrap();
        assert_eq!(config["developer_instructions"], "Start with [OH].");
        assert!(config.get("features").is_none());
    }

    #[test]
    fn codex_over_ssh_turns_off_shell_and_patch_tools() {
        let s = spec(Agent::Codex, &session(true));
        let config: Value = serde_json::from_str(env(&s, "CODEX_CONFIG").unwrap()).unwrap();
        assert_eq!(
            config["features"],
            json!({"shell_tool": false, "unified_exec": false, "apply_patch_freeform": false})
        );
        assert_eq!(s.session_new["mcpServers"][0]["name"], "remote");
    }

    #[test]
    fn grok_runs_in_its_prepared_home_and_authenticates() {
        let s = spec(Agent::Grok, &session(true));
        assert_eq!(
            (s.program.as_str(), s.args.as_slice()),
            ("grok", &["agent".to_string(), "stdio".to_string()][..])
        );
        assert_eq!(env(&s, "GROK_HOME"), Some("/tmp/grok-home"));
        assert_eq!(s.auth_method.as_deref(), Some("grok.com"));
        assert_eq!(s.session_new["mcpServers"], json!([]));
    }
}
