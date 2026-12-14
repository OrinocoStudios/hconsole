//! The one entry point for starting an agent: prepares what the agent needs
//! on disk (a private home for Codex and Grok) and says how to launch its
//! ACP adapter so it runs with the harness's preamble, without the user's
//! global context, with only the allowed skills and MCP servers, and over
//! SSH only with the remote tools. Values come from the 2026-12-14 spikes.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::path::PathBuf;

use config::Agent;
use serde_json::{Value, json};

use crate::grok_home::{self, GrokSetup};
use crate::skills::{self, Skill};
use crate::{codex_home, preamble};

/// A stdio MCP server, as ACP's `session/new` takes it.
#[derive(Debug, Clone, PartialEq)]
pub struct McpServer {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

pub struct Dirs {
    /// The user's home, holding `.codex` and `.grok`.
    pub user_home: PathBuf,
    /// Where the harness keeps the agents' private homes; stable across
    /// runs so their sessions can be resumed.
    pub state: PathBuf,
}

pub struct Request<'a> {
    pub base_preamble: &'a str,
    /// Every discovered skill; `disabled_skills` says which ones are off.
    pub skills: &'a [Skill],
    pub disabled_skills: &'a [String],
    /// MCP server and plugin names the user allows.
    pub enabled_mcps: &'a [String],
    /// Grok plugins that start processes (see [`crate::grok_home::process_plugins`]).
    pub grok_process_plugins: &'a [String],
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

pub fn prepare(agent: Agent, dirs: &Dirs, request: &Request) -> io::Result<LaunchSpec> {
    let indexed = || {
        let enabled = skills::enabled(request.skills, request.disabled_skills);
        preamble::build(request.base_preamble, &enabled)
    };
    let remote = || -> Vec<Value> { request.remote_tools.iter().map(McpServer::to_acp).collect() };
    let over_ssh = request.remote_tools.is_some();
    Ok(match agent {
        Agent::Claude => {
            let mut options = json!({ "settingSources": [] });
            if over_ssh {
                options["disallowedTools"] = json!(CLAUDE_NATIVE_TOOLS);
            }
            LaunchSpec {
                program: "claude-agent-acp".into(),
                session_new: json!({
                    "mcpServers": remote(),
                    "systemPrompt": {"mode": "append", "content": [{"type": "text", "text": indexed()}]},
                    "_meta": {"claudeCode": {"options": options}},
                }),
                ..LaunchSpec::default()
            }
        }
        Agent::Codex => {
            let home = home_dir(dirs, "codex", request.enabled_mcps);
            codex_home::prepare(&home, &dirs.user_home.join(".codex"), request.enabled_mcps)?;
            let mut config = json!({ "developer_instructions": indexed() });
            if over_ssh {
                config["features"] = json!({"shell_tool": false, "unified_exec": false, "apply_patch_freeform": false});
            }
            LaunchSpec {
                program: "codex-acp".into(),
                env: vec![
                    ("CODEX_HOME".into(), home.display().to_string()),
                    ("CODEX_CONFIG".into(), config.to_string()),
                ],
                session_new: json!({ "mcpServers": remote() }),
                ..LaunchSpec::default()
            }
        }
        Agent::Grok => {
            let setup = GrokSetup {
                preamble: &preamble::build(request.base_preamble, &[]),
                disabled_skills: request.disabled_skills,
                process_plugins: request.grok_process_plugins,
                enabled_mcps: request.enabled_mcps,
            };
            let home = home_dir(dirs, "grok", &setup);
            grok_home::prepare(&home, &dirs.user_home.join(".grok"), &setup)?;
            LaunchSpec {
                program: "grok".into(),
                args: vec!["agent".into(), "stdio".into()],
                env: vec![("GROK_HOME".into(), home.display().to_string())],
                auth_method: Some("grok.com".into()),
                session_new: json!({ "mcpServers": [] }),
            }
        }
    })
}

/// The private home for one setup of `agent`. Sessions with the same setup
/// share it, so they can resume each other's history; a different setup
/// gets its own, so two sessions never rewrite each other's config.
fn home_dir(dirs: &Dirs, agent: &str, setup: impl Hash) -> PathBuf {
    let mut hasher = DefaultHasher::new();
    setup.hash(&mut hasher);
    dirs.state
        .join(format!("{agent}-home-{:016x}", hasher.finish()))
}

/// Claude Code tools that touch files or run commands; blocked when the
/// remote tools must do that work instead. Subagents inherit the block
/// (checked 2026-12-14).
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
    use std::fs;

    use super::*;

    struct Fixture {
        _user: tempfile::TempDir,
        _state: tempfile::TempDir,
        dirs: Dirs,
        skills: Vec<Skill>,
    }

    fn fixture() -> Fixture {
        let user = tempfile::tempdir().unwrap();
        for agent in [".codex", ".grok"] {
            fs::create_dir_all(user.path().join(agent)).unwrap();
            fs::write(user.path().join(agent).join("auth.json"), "{}").unwrap();
        }
        let state = tempfile::tempdir().unwrap();
        let skill = |name: &str| Skill {
            name: name.into(),
            description: format!("{name} skill."),
            dir: PathBuf::from(format!("/skills/{name}")),
        };
        Fixture {
            dirs: Dirs {
                user_home: user.path().to_path_buf(),
                state: state.path().to_path_buf(),
            },
            _user: user,
            _state: state,
            skills: vec![skill("tdd"), skill("video")],
        }
    }

    fn request<'a>(f: &'a Fixture, disabled: &'a [String], remote: bool) -> Request<'a> {
        Request {
            base_preamble: "Start with [OH].",
            skills: &f.skills,
            disabled_skills: disabled,
            enabled_mcps: &[],
            grok_process_plugins: &[],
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
    fn claude_gets_preamble_with_index_of_enabled_skills_and_no_user_settings() {
        let f = fixture();
        let s = prepare(
            Agent::Claude,
            &f.dirs,
            &request(&f, &["video".into()], false),
        )
        .unwrap();
        assert_eq!(s.program, "claude-agent-acp");
        let prompt = s.session_new["systemPrompt"]["content"][0]["text"]
            .as_str()
            .unwrap();
        assert!(prompt.starts_with("Start with [OH]."));
        assert!(prompt.contains("- tdd: tdd skill."));
        assert!(!prompt.contains("video"));
        assert_eq!(s.session_new["systemPrompt"]["mode"], "append");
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
        let f = fixture();
        let s = prepare(Agent::Claude, &f.dirs, &request(&f, &[], true)).unwrap();
        assert_eq!(
            s.session_new["mcpServers"],
            json!([{"name": "remote", "command": "orinoco-remote", "args": ["--host", "homelab"],
                    "env": [{"name": "A", "value": "1"}]}])
        );
        let blocked = s.session_new["_meta"]["claudeCode"]["options"]["disallowedTools"]
            .as_array()
            .unwrap();
        for tool in ["Read", "Write", "Edit", "Bash", "Glob", "Grep"] {
            assert!(blocked.contains(&json!(tool)), "{tool} not blocked");
        }
    }

    #[test]
    fn codex_runs_in_a_private_home_with_the_harness_skill_index() {
        let f = fixture();
        let s = prepare(
            Agent::Codex,
            &f.dirs,
            &request(&f, &["video".into()], false),
        )
        .unwrap();
        assert_eq!(s.program, "codex-acp");
        let home = PathBuf::from(env(&s, "CODEX_HOME").unwrap());
        assert!(home.starts_with(&f.dirs.state));
        let config: Value = serde_json::from_str(env(&s, "CODEX_CONFIG").unwrap()).unwrap();
        let instructions = config["developer_instructions"].as_str().unwrap();
        assert!(instructions.starts_with("Start with [OH]."));
        assert!(instructions.contains("- tdd: tdd skill."));
        assert!(!instructions.contains("video"));
        assert!(config.get("features").is_none());
        let written: toml::Table = fs::read_to_string(home.join("config.toml"))
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(
            written["skills"]["include_instructions"].as_bool(),
            Some(false)
        );
    }

    #[test]
    fn codex_over_ssh_turns_off_shell_and_patch_tools() {
        let f = fixture();
        let s = prepare(Agent::Codex, &f.dirs, &request(&f, &[], true)).unwrap();
        let config: Value = serde_json::from_str(env(&s, "CODEX_CONFIG").unwrap()).unwrap();
        assert_eq!(
            config["features"],
            json!({"shell_tool": false, "unified_exec": false, "apply_patch_freeform": false})
        );
        assert_eq!(s.session_new["mcpServers"][0]["name"], "remote");
    }

    #[test]
    fn each_distinct_setup_gets_its_own_home_and_the_same_one_reuses_it() {
        let f = fixture();
        let home = |disabled: &[String]| {
            let s = prepare(Agent::Grok, &f.dirs, &request(&f, disabled, false)).unwrap();
            env(&s, "GROK_HOME").unwrap().to_owned()
        };
        let plain = home(&[]);
        assert_eq!(home(&[]), plain);
        assert_ne!(home(&["video".into()]), plain);
        assert!(std::path::Path::new(&plain).starts_with(&f.dirs.state));
    }

    #[test]
    fn grok_runs_in_a_private_home_and_authenticates() {
        let f = fixture();
        let s = prepare(Agent::Grok, &f.dirs, &request(&f, &["video".into()], true)).unwrap();
        assert_eq!(
            (s.program.as_str(), s.args.as_slice()),
            ("grok", &["agent".to_owned(), "stdio".to_owned()][..])
        );
        let home = PathBuf::from(env(&s, "GROK_HOME").unwrap());
        assert!(home.starts_with(&f.dirs.state));
        assert_eq!(s.auth_method.as_deref(), Some("grok.com"));
        assert_eq!(s.session_new["mcpServers"], json!([]));
        assert_eq!(
            fs::read_to_string(home.join("rules/harness.md")).unwrap(),
            "Start with [OH]."
        );
        assert!(
            fs::read_to_string(home.join("config.toml"))
                .unwrap()
                .contains("\"video\"")
        );
    }
}
