//! The one entry point for starting an agent: prepares what the agent needs
//! on disk (a private home for Codex and Grok) and says how to launch its
//! ACP adapter so it runs with the harness's preamble, without the user's
//! global context, with only the allowed skills and MCP servers, and over
//! SSH only with the remote tools. Values come from the 2026-12-14 spikes.

use config::lang::tr;
use config::say;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::{fs, io};

use config::{Agent, Profile};
use serde_json::{Value, json};

use crate::grok_home::{self, GrokSetup};
use crate::preamble::{self, SkillsFrom};
use crate::skills::{self, Skill};
use crate::{codex_home, home};

/// An SSH session: its tools run on `host` through `orinoco-remote`.
#[derive(Debug, Clone, PartialEq)]
pub struct Remote {
    /// The `orinoco-remote` binary.
    pub program: PathBuf,
    pub host: String,
    /// Dir on the host the session works in.
    pub root: String,
}

/// The remote tool that hands the agent a skill from this machine.
pub const READ_SKILL_TOOL: &str = "read_skill";
/// Env var telling `orinoco-remote` the enabled skills, as `{name: SKILL.md path}`.
pub const SKILLS_ENV: &str = "ORINOCO_SKILLS";

#[derive(Debug, Clone)]
pub struct Dirs {
    /// The user's home, holding `.codex` and `.grok`.
    pub user_home: PathBuf,
    /// Where the harness keeps the agents' private homes; stable across
    /// runs so their sessions can be resumed.
    pub state: PathBuf,
    /// Where the ACP adapters for Claude and Codex are installed (the repo's
    /// `adapters/node_modules/.bin`). `None` looks them up on `PATH`.
    pub adapters: Option<PathBuf>,
}

/// Where an agent finds the team it can hand tasks to.
#[derive(Debug, Clone, PartialEq)]
pub struct TeamServer {
    /// The `orinoco-remote` binary, which carries MCP to the socket.
    pub program: PathBuf,
    pub socket: PathBuf,
}

/// What an agent is started for.
#[derive(Debug, Clone, PartialEq)]
pub enum Role {
    /// The user talks to it; it may have a team.
    Lead(Option<TeamServer>),
    /// Another agent gave it a task: it reads, and can change nothing. No
    /// MCP servers, as those can act; no skills, to spare tokens.
    Helper,
}

pub struct Request<'a> {
    pub role: Role,
    pub base_preamble: &'a str,
    /// Every discovered skill; `disabled_skills` says which ones are off.
    pub skills: &'a [Skill],
    pub disabled_skills: &'a [String],
    /// MCP server and plugin names the user allows.
    pub enabled_mcps: &'a [String],
    /// Grok plugins that start processes (see [`crate::grok_home::process_plugins`]).
    pub grok_process_plugins: &'a [String],
    /// Claude's permission mode (`default`, `auto`, …); `None` keeps the
    /// adapter's, which is `auto`.
    pub claude_mode: Option<&'a str>,
    /// Remote tools for an SSH session. Grok gets none and does not start:
    /// its own file and terminal tools would run on this machine.
    pub remote: Option<Remote>,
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
    /// ACP session mode to set once the session is open; `None` keeps the
    /// agent's own.
    pub mode: Option<String>,
    /// What the user should hear about this launch (an enabled MCP the
    /// agent does not define, …).
    pub notes: Vec<String>,
}

pub fn prepare(profile: &Profile, dirs: &Dirs, request: &Request) -> io::Result<LaunchSpec> {
    let agent = profile.agent;
    let over_ssh = request.remote.is_some();
    let helper = request.role == Role::Helper;
    if helper && over_ssh {
        return Err(io::Error::other(tr(
            "the team's helpers do not work over SSH yet",
            "los ayudantes del equipo aún no trabajan por SSH",
        )));
    }
    let enabled_mcps = if helper { &[] } else { request.enabled_mcps };
    let enabled = if helper {
        Vec::new()
    } else {
        skills::enabled(request.skills, request.disabled_skills)
    };
    let indexed = || {
        let from = if over_ssh {
            SkillsFrom::ReadSkillTool
        } else {
            SkillsFrom::Files
        };
        preamble::build(request.base_preamble, &enabled, from)
    };
    // A helper's private home is apart, so its sessions stay off the
    // user's list. The lead's keeps its name: its sessions are there.
    let kind = &match helper {
        true => format!("{}-helper", agent.name()),
        false => agent.name().to_owned(),
    };
    // The servers of our own.
    let ours = || -> Vec<Value> {
        let remote = request.remote.iter().map(|r| remote_server(r, &enabled));
        let team = match &request.role {
            Role::Lead(Some(team)) => Some(team_server(team)),
            _ => None,
        };
        remote.chain(team).collect()
    };
    Ok(match agent {
        Agent::Claude => {
            let mut options = json!({ "settingSources": [] });
            if over_ssh {
                options["disallowedTools"] = json!(CLAUDE_NATIVE_TOOLS);
            }
            if helper {
                options["tools"] = json!(["Read", "Grep", "Glob"]);
                // Its sessions are not the user's: they stay off the list.
                options["persistSession"] = json!(false);
            }
            if let Role::Lead(Some(_)) = &request.role {
                options["allowedTools"] = json!([format!("mcp__{TEAM_SERVER}")]);
            }
            let mut env = claude_account(profile, dirs)?;
            // claude.ai connectors (Gmail, Slack, …) come with the account,
            // not the settings: only `[mcps] enabled` may add tools.
            env.push(("ENABLE_CLAUDEAI_MCP_SERVERS".into(), "false".into()));
            let (mut servers, notes) = claude_mcps(&dirs.user_home, enabled_mcps);
            servers.splice(0..0, ours());
            LaunchSpec {
                program: adapter(dirs, "claude-agent-acp"),
                env,
                notes,
                session_new: json!({
                    "mcpServers": servers,
                    "systemPrompt": {"mode": "append", "content": [{"type": "text", "text": indexed()}]},
                    "_meta": {"claudeCode": {"options": options}},
                }),
                mode: request.claude_mode.filter(|_| !helper).map(str::to_owned),
                ..LaunchSpec::default()
            }
        }
        Agent::Codex => {
            let account = account_dir(profile, dirs);
            let home = home_dir(dirs, kind, (enabled_mcps, &account));
            codex_home::prepare(&home, &account, enabled_mcps)?;
            let mut config = json!({ "developer_instructions": indexed() });
            if over_ssh {
                config["features"] = json!({"shell_tool": false, "unified_exec": false, "apply_patch_freeform": false});
            }
            LaunchSpec {
                program: adapter(dirs, "codex-acp"),
                env: vec![
                    ("CODEX_HOME".into(), home.display().to_string()),
                    ("CODEX_CONFIG".into(), config.to_string()),
                ],
                session_new: json!({ "mcpServers": ours() }),
                // Its sandbox, and no approval that could lift it.
                mode: helper.then(|| "read-only".into()),
                ..LaunchSpec::default()
            }
        }
        Agent::Grok if over_ssh => {
            return Err(io::Error::other(tr(
                "grok does not work over SSH yet: its tools would run on this Mac",
                "grok aún no trabaja por SSH: sus herramientas correrían en este Mac",
            )));
        }
        Agent::Grok => {
            let setup = GrokSetup {
                preamble: &preamble::build(request.base_preamble, &[], SkillsFrom::Files),
                disabled_skills: request.disabled_skills,
                process_plugins: request.grok_process_plugins,
                enabled_mcps,
            };
            let account = account_dir(profile, dirs);
            let home = home_dir(dirs, kind, (&setup, &account));
            grok_home::prepare(&home, &account, &setup)?;
            let mut env = vec![("GROK_HOME".into(), home.display().to_string())];
            if helper {
                // Checked 2026-12-22: holds for its tools and its shell,
                // except in temp folders, which the profile leaves writable.
                env.push(("GROK_SANDBOX".into(), "read-only".into()));
            }
            LaunchSpec {
                program: "grok".into(),
                args: vec!["agent".into(), "stdio".into()],
                env,
                auth_method: Some("grok.com".into()),
                session_new: json!({ "mcpServers": ours() }),
                ..LaunchSpec::default()
            }
        }
    })
}

/// The user's Claude MCP servers (`~/.claude.json`, user scope, the usual
/// account's for every Claude profile) that `enabled` names, in its order,
/// as ACP `session/new` entries; with a note for each name Claude does not
/// define. Their headers and env can hold tokens: they go only to the
/// adapter, in `session/new`.
fn claude_mcps(user_home: &Path, enabled: &[String]) -> (Vec<Value>, Vec<String>) {
    if enabled.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let config: Value = fs::read_to_string(user_home.join(".claude.json"))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    let defined = &config["mcpServers"];
    let mut servers = Vec::new();
    let mut notes = Vec::new();
    for name in enabled {
        let def = &defined[name];
        match acp_mcp(name, def) {
            Some(server) => servers.push(server),
            None if def.is_null() => notes.push(say!(
                "claude has no MCP “{name}” in ~/.claude.json",
                "claude no tiene el MCP «{name}» en ~/.claude.json"
            )),
            None => notes.push(say!(
                "the MCP “{name}” in ~/.claude.json cannot be used",
                "el MCP «{name}» de ~/.claude.json no se puede usar"
            )),
        }
    }
    (servers, notes)
}

/// One Claude MCP definition as an ACP server; `None` when there is none.
fn acp_mcp(name: &str, def: &Value) -> Option<Value> {
    // ACP wants maps as `[{name, value}]`.
    let pairs = |map: &Value| -> Value {
        map.as_object()
            .into_iter()
            .flatten()
            .map(|(k, v)| {
                let value = v.as_str().map_or_else(|| v.to_string(), str::to_owned);
                json!({"name": k, "value": value})
            })
            .collect()
    };
    match def["type"].as_str() {
        Some(kind @ ("http" | "sse")) => Some(json!({
            "type": kind, "name": name, "url": def["url"].as_str()?, "headers": pairs(&def["headers"]),
        })),
        None | Some("stdio") => Some(json!({
            "name": name,
            "command": def["command"].as_str()?,
            "args": def["args"].as_array().cloned().unwrap_or_default(),
            "env": pairs(&def["env"]),
        })),
        Some(_) => None,
    }
}

/// An adapter's program: in the installed dir if there is one, else on `PATH`.
fn adapter(dirs: &Dirs, name: &str) -> String {
    match &dirs.adapters {
        Some(dir) => dir.join(name).display().to_string(),
        None => name.into(),
    }
}

/// The adapters inside HConsole.app, the ones `npm install --prefix adapters`
/// put next to the running binary, or those of the repo it was built from;
/// `None` leaves them to PATH.
pub fn installed_adapters() -> Option<PathBuf> {
    let repo = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
    adapters_for(&std::env::current_exe().unwrap_or_default(), repo)
}

fn adapters_for(exe: &Path, repo: &Path) -> Option<PathBuf> {
    const NPM: &str = "adapters/node_modules/.bin";
    let beside = exe.parent()?;
    let bundled = beside
        .parent()
        .map(|dir| dir.join("Resources/adapters/bin"));
    bundled
        .into_iter()
        .chain([beside.join(NPM), repo.join(NPM)])
        .find(|dir| dir.is_dir())
}

/// The profile's account dir: its `home` (resolved when the config was
/// loaded), or the agent's usual dir (`~/.claude`, `~/.codex`, `~/.grok`).
fn account_dir(profile: &Profile, dirs: &Dirs) -> PathBuf {
    match &profile.home {
        Some(home) => home.clone(),
        None => dirs.user_home.join(format!(".{}", profile.agent.name())),
    }
}

/// The env that points Claude Code at a second account. Claude keeps its
/// login per config dir; its session history is shared with the usual
/// account (`projects/`), so a session can move between the two whole.
fn claude_account(profile: &Profile, dirs: &Dirs) -> io::Result<Vec<(String, String)>> {
    let usual = account_dir(&Profile::of(Agent::Claude), dirs);
    let account = account_dir(profile, dirs);
    if account == usual {
        return Ok(Vec::new());
    }
    if !account.is_dir() {
        let login = format!("CLAUDE_CONFIG_DIR={} claude auth login", account.display());
        return Err(home::not_found(&account, &login));
    }
    // An account that already has its own history keeps it.
    if account.join("projects").symlink_metadata().is_err() {
        home::link_optional(&account, &usual, "projects")?;
    }
    Ok(vec![(
        "CLAUDE_CONFIG_DIR".into(),
        account.display().to_string(),
    )])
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

/// The team's name as an MCP server.
const TEAM_SERVER: &str = "team";

fn team_server(team: &TeamServer) -> Value {
    json!({
        "name": TEAM_SERVER,
        "command": team.program.display().to_string(),
        "args": ["--team", team.socket.display().to_string()],
        "env": [],
    })
}

/// The `orinoco-remote` MCP server, as ACP's `session/new` takes it.
fn remote_server(remote: &Remote, skills: &[&Skill]) -> Value {
    let files: serde_json::Map<String, Value> = skills
        .iter()
        .map(|s| (s.name.clone(), Value::from(s.file().display().to_string())))
        .collect();
    json!({
        "name": "remote",
        "command": remote.program.display().to_string(),
        "args": ["--host", remote.host, "--root", remote.root],
        "env": [{"name": SKILLS_ENV, "value": Value::Object(files).to_string()}],
    })
}

#[cfg(test)]
mod tests {
    use std::path::Path;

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
                adapters: None,
            },
            _user: user,
            _state: state,
            skills: vec![skill("tdd"), skill("video")],
        }
    }

    fn request<'a>(f: &'a Fixture, disabled: &'a [String], remote: bool) -> Request<'a> {
        Request {
            role: Role::Lead(None),
            base_preamble: "Start with [OH].",
            skills: &f.skills,
            disabled_skills: disabled,
            enabled_mcps: &[],
            grok_process_plugins: &[],
            claude_mode: None,
            remote: remote.then(|| Remote {
                program: PathBuf::from("/bin/orinoco-remote"),
                host: "homelab".into(),
                root: "~/work".into(),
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
    fn a_lead_gets_its_team_as_a_server() {
        let f = fixture();
        for agent in Agent::ALL {
            let mut request = request(&f, &[], false);
            request.role = Role::Lead(Some(TeamServer {
                program: "/bin/orinoco-remote".into(),
                socket: "/tmp/t/s".into(),
            }));
            let s = prepare(&Profile::of(agent), &f.dirs, &request).unwrap();
            let server = &s.session_new["mcpServers"][0];
            assert_eq!(server["name"], "team", "{agent:?}");
            assert_eq!(server["args"], json!(["--team", "/tmp/t/s"]));
        }
    }

    #[test]
    fn a_helper_can_only_read_and_has_no_servers_or_skills() {
        let f = fixture();
        let enabled = ["obsidian".to_owned()];
        let spec = |agent| {
            let mut request = request(&f, &[], false);
            request.role = Role::Helper;
            request.enabled_mcps = &enabled;
            request.claude_mode = Some("bypassPermissions");
            let s = prepare(&Profile::of(agent), &f.dirs, &request).unwrap();
            assert_eq!(s.session_new["mcpServers"], json!([]), "{agent:?}");
            assert!(s.notes.is_empty());
            s
        };
        let claude = spec(Agent::Claude);
        let options = &claude.session_new["_meta"]["claudeCode"]["options"];
        assert_eq!(options["tools"], json!(["Read", "Grep", "Glob"]));
        assert_eq!(claude.mode, None);
        assert!(
            !claude.session_new["systemPrompt"]
                .to_string()
                .contains("video")
        );
        assert_eq!(spec(Agent::Codex).mode.as_deref(), Some("read-only"));
        assert_eq!(env(&spec(Agent::Grok), "GROK_SANDBOX"), Some("read-only"));
    }

    #[test]
    fn a_helper_has_a_home_apart_and_the_lead_keeps_its_own() {
        let f = fixture();
        for (agent, var) in [(Agent::Codex, "CODEX_HOME"), (Agent::Grok, "GROK_HOME")] {
            let home = |role| {
                let mut request = request(&f, &[], false);
                request.role = role;
                let s = prepare(&Profile::of(agent), &f.dirs, &request).unwrap();
                let home = PathBuf::from(env(&s, var).unwrap());
                home.file_name().unwrap().to_str().unwrap().to_owned()
            };
            let team = TeamServer {
                program: "/bin/x".into(),
                socket: "/tmp/s".into(),
            };
            let lead = home(Role::Lead(None));
            assert!(lead.starts_with(&format!("{}-home-", agent.name())));
            assert_eq!(lead, home(Role::Lead(Some(team))));
            assert!(home(Role::Helper).starts_with(&format!("{}-helper-home-", agent.name())));
        }
    }

    #[test]
    fn a_helper_does_not_start_over_ssh() {
        let f = fixture();
        let mut request = request(&f, &[], true);
        request.role = Role::Helper;
        for agent in Agent::ALL {
            assert!(prepare(&Profile::of(agent), &f.dirs, &request).is_err());
        }
    }

    #[test]
    fn the_app_bundles_adapters_win_over_the_repos() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        let npm = repo.join("adapters/node_modules/.bin");
        fs::create_dir_all(&npm).unwrap();
        let exe = dir.path().join("H.app/Contents/MacOS/hconsole");
        assert_eq!(adapters_for(&exe, &repo), Some(npm));
        // The app's own folder need not exist for `..` to work.
        let bundled = dir.path().join("H.app/Contents/Resources/adapters/bin");
        fs::create_dir_all(&bundled).unwrap();
        assert_eq!(adapters_for(&exe, &repo), Some(bundled));
        assert_eq!(adapters_for(Path::new("/x/y"), Path::new("/no")), None);
    }

    #[test]
    fn claude_gets_preamble_with_index_of_enabled_skills_and_no_user_settings() {
        let f = fixture();
        let s = prepare(
            &Profile::of(Agent::Claude),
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
    fn claude_starts_in_the_configured_mode_and_codex_in_its_own() {
        let f = fixture();
        let mut r = request(&f, &[], false);
        r.claude_mode = Some("default");
        let claude = prepare(&Profile::of(Agent::Claude), &f.dirs, &r).unwrap();
        let codex = prepare(&Profile::of(Agent::Codex), &f.dirs, &r).unwrap();
        assert_eq!(claude.mode.as_deref(), Some("default"));
        assert_eq!(codex.mode, None);
    }

    #[test]
    fn claude_never_loads_the_claude_ai_connectors_of_the_account() {
        let f = fixture();
        let s = prepare(
            &Profile::of(Agent::Claude),
            &f.dirs,
            &request(&f, &[], false),
        )
        .unwrap();
        assert_eq!(env(&s, "ENABLE_CLAUDEAI_MCP_SERVERS"), Some("false"));
    }

    #[test]
    fn claude_over_ssh_gets_remote_tools_and_no_native_ones() {
        let f = fixture();
        let s = prepare(
            &Profile::of(Agent::Claude),
            &f.dirs,
            &request(&f, &[], true),
        )
        .unwrap();
        let server = &s.session_new["mcpServers"][0];
        assert_eq!(server["name"], "remote");
        assert_eq!(server["command"], "/bin/orinoco-remote");
        assert_eq!(
            server["args"],
            json!(["--host", "homelab", "--root", "~/work"])
        );
        assert_eq!(server["env"][0]["name"], SKILLS_ENV);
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
            &Profile::of(Agent::Codex),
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
        let s = prepare(&Profile::of(Agent::Codex), &f.dirs, &request(&f, &[], true)).unwrap();
        let config: Value = serde_json::from_str(env(&s, "CODEX_CONFIG").unwrap()).unwrap();
        assert_eq!(
            config["features"],
            json!({"shell_tool": false, "unified_exec": false, "apply_patch_freeform": false})
        );
        assert_eq!(s.session_new["mcpServers"][0]["name"], "remote");
    }

    fn profile(agent: Agent, home: &Path) -> Profile {
        Profile {
            home: Some(home.to_path_buf()),
            ..Profile::of(agent)
        }
    }

    #[test]
    fn grok_does_not_start_over_ssh_where_its_tools_would_run_here() {
        let f = fixture();
        let err = prepare(&Profile::of(Agent::Grok), &f.dirs, &request(&f, &[], true)).unwrap_err();
        assert!(err.to_string().contains("SSH"), "{err}");
    }

    #[test]
    fn claude_gets_only_the_enabled_mcps_of_the_user_and_hears_of_unknown_ones() {
        let f = fixture();
        fs::write(
            f.dirs.user_home.join(".claude.json"),
            r#"{"mcpServers": {
                "obsidian": {"type": "http", "url": "http://127.0.0.1:27123/mcp/",
                             "headers": {"Authorization": "Bearer t"}},
                "pencil": {"type": "stdio", "command": "pencil", "args": ["mcp"],
                           "env": {"KEY": "v"}},
                "aws": {"command": "aws-mcp"}
            }}"#,
        )
        .unwrap();
        let enabled = ["pencil", "obsidian", "ghost"].map(String::from);
        let request = Request {
            enabled_mcps: &enabled,
            ..request(&f, &[], false)
        };
        let s = prepare(&Profile::of(Agent::Claude), &f.dirs, &request).unwrap();

        assert_eq!(
            s.session_new["mcpServers"],
            json!([
                {"name": "pencil", "command": "pencil", "args": ["mcp"],
                 "env": [{"name": "KEY", "value": "v"}]},
                {"type": "http", "name": "obsidian", "url": "http://127.0.0.1:27123/mcp/",
                 "headers": [{"name": "Authorization", "value": "Bearer t"}]},
            ])
        );
        assert_eq!(s.notes.len(), 1, "{:?}", s.notes);
        assert!(s.notes[0].contains("ghost"));
    }

    #[test]
    fn claude_default_account_keeps_its_own_config_dir() {
        let f = fixture();
        let s = prepare(
            &Profile::of(Agent::Claude),
            &f.dirs,
            &request(&f, &[], false),
        )
        .unwrap();
        assert_eq!(env(&s, "CLAUDE_CONFIG_DIR"), None);
    }

    #[test]
    fn claude_second_account_uses_its_config_dir_and_shares_session_history() {
        let f = fixture();
        fs::create_dir_all(f.dirs.user_home.join(".claude/projects")).unwrap();
        fs::create_dir_all(f.dirs.user_home.join(".claude-2")).unwrap();

        let s = prepare(
            &profile(Agent::Claude, &f.dirs.user_home.join(".claude-2")),
            &f.dirs,
            &request(&f, &[], false),
        )
        .unwrap();

        let account = f.dirs.user_home.join(".claude-2");
        assert_eq!(env(&s, "CLAUDE_CONFIG_DIR"), account.to_str());
        assert_eq!(
            fs::read_link(account.join("projects")).unwrap(),
            f.dirs.user_home.join(".claude/projects")
        );
    }

    #[test]
    fn claude_account_without_its_dir_says_how_to_log_in() {
        let f = fixture();
        let err = prepare(
            &profile(Agent::Claude, &f.dirs.user_home.join(".claude-2")),
            &f.dirs,
            &request(&f, &[], false),
        )
        .unwrap_err();
        assert!(err.to_string().contains("claude auth login"), "{err}");
    }

    #[test]
    fn codex_account_profile_logs_in_with_that_account() {
        let f = fixture();
        let account = f.dirs.user_home.join(".codex-2");
        fs::create_dir_all(&account).unwrap();
        fs::write(account.join("auth.json"), "{}").unwrap();

        let second = prepare(
            &profile(Agent::Codex, &f.dirs.user_home.join(".codex-2")),
            &f.dirs,
            &request(&f, &[], false),
        )
        .unwrap();
        let first = prepare(
            &Profile::of(Agent::Codex),
            &f.dirs,
            &request(&f, &[], false),
        )
        .unwrap();

        let home = PathBuf::from(env(&second, "CODEX_HOME").unwrap());
        assert_eq!(
            fs::read_link(home.join("auth.json")).unwrap(),
            account.join("auth.json")
        );
        assert_ne!(env(&second, "CODEX_HOME"), env(&first, "CODEX_HOME"));
    }

    #[test]
    fn each_distinct_setup_gets_its_own_home_and_the_same_one_reuses_it() {
        let f = fixture();
        let home = |disabled: &[String]| {
            let s = prepare(
                &Profile::of(Agent::Grok),
                &f.dirs,
                &request(&f, disabled, false),
            )
            .unwrap();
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
        let s = prepare(
            &Profile::of(Agent::Grok),
            &f.dirs,
            &request(&f, &["video".into()], false),
        )
        .unwrap();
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

    #[test]
    fn adapters_come_from_the_installed_dir_and_grok_from_path() {
        let mut f = fixture();
        f.dirs.adapters = Some(PathBuf::from("/opt/adapters"));
        let program = |agent| {
            prepare(&Profile::of(agent), &f.dirs, &request(&f, &[], false))
                .unwrap()
                .program
        };
        assert_eq!(program(Agent::Claude), "/opt/adapters/claude-agent-acp");
        assert_eq!(program(Agent::Codex), "/opt/adapters/codex-acp");
        assert_eq!(program(Agent::Grok), "grok");
    }

    #[test]
    fn over_ssh_skills_are_read_through_the_remote_tool() {
        let f = fixture();
        let prompt = |agent, remote| {
            let s = prepare(&Profile::of(agent), &f.dirs, &request(&f, &[], remote)).unwrap();
            match agent {
                Agent::Claude => s.session_new["systemPrompt"]["content"][0]["text"]
                    .as_str()
                    .unwrap()
                    .to_owned(),
                _ => env(&s, "CODEX_CONFIG").unwrap().to_owned(),
            }
        };
        for agent in [Agent::Claude, Agent::Codex] {
            let local = prompt(agent, false);
            assert!(local.contains("/skills/tdd/SKILL.md"), "{local}");
            let remote = prompt(agent, true);
            assert!(remote.contains("read_skill"), "{remote}");
            assert!(remote.contains("tdd"), "{remote}");
            assert!(!remote.contains("/skills/tdd/SKILL.md"), "{remote}");
        }
    }

    #[test]
    fn the_remote_tools_serve_only_the_enabled_skills() {
        let f = fixture();
        let disabled = ["video".to_owned()];
        let s = prepare(
            &Profile::of(Agent::Claude),
            &f.dirs,
            &request(&f, &disabled, true),
        )
        .unwrap();
        let served = s.session_new["mcpServers"][0]["env"][0]["value"]
            .as_str()
            .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(served).unwrap(),
            json!({"tdd": "/skills/tdd/SKILL.md"})
        );
    }
}
