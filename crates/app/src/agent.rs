//! The agent session on its own thread: the GUI sends [`Command`]s and gets
//! [`Note`]s back. Permission requests wait for the user's answer.

use config::say;
use std::path::{Path, PathBuf};
use std::process::{Command as Process, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::Duration;

pub use acp::driver::Saved;
use acp::driver::{
    Accounts, Driver, Event, Launched, Launcher, PERMISSION_METHOD, Requests, permission_reply,
};
use acp::past::Past;
use acp::rpc::{Connection, Handler, RpcError};
use acp::team::{Team, TeamEvent};
use config::{Agent, Config, Profile};
use harness::launch::{Dirs, Remote, Request, Role, TeamServer, prepare};
use harness::skills;
use serde_json::Value;

pub enum Command {
    Prompt(String),
    /// Moves the session to this profile, which may be newer than the
    /// session: the user's `/switch`.
    Switch(Profile),
    /// Nothing but coming up, which shows a past session's history.
    Open,
}

#[derive(Debug, Clone)]
pub enum Note {
    /// The session it is on: once up, and after every command, as relays
    /// and switches move it.
    Session(Saved),
    Event(Event),
    /// How the helpers it gave tasks to are doing.
    Team(TeamEvent),
    Permission(Ask, Reply),
    /// The last command finished.
    Done(Result<(), String>),
}

/// Where the user's answer to a permission request goes.
#[derive(Debug, Clone)]
pub struct Reply(Sender<Option<String>>);

impl Reply {
    pub fn send(&self, choice: Option<String>) {
        let _ = self.0.send(choice);
    }
}

/// What a session needs to start.
pub struct Settings {
    pub config: Config,
    pub dirs: Dirs,
    /// Dir the agent works in on this machine.
    pub cwd: PathBuf,
    /// The SSH host the session works on, if any.
    pub remote: Option<Remote>,
    /// The account to start on, if the user chose one.
    pub first: Option<String>,
    /// A session from an earlier run to pick up.
    pub saved: Option<Saved>,
    /// The only accounts it may use, by name; all of them when unset.
    pub allowed: Option<Vec<String>>,
    /// The accounts signed in to, which can help the one it is on.
    pub helpers: Vec<String>,
    /// The `orinoco-remote` binary, which agents reach the team through.
    pub team_program: PathBuf,
}

/// How long an agent's call to its team waits: some give up on a tool
/// after a minute.
const TEAM_PATIENCE: Duration = Duration::from_secs(45);

/// Starts the session on its own thread. Dropping the returned sender ends
/// it, and the agents with it.
pub fn spawn(settings: Settings, notify: impl Fn(Note) + Send + Sync + 'static) -> Sender<Command> {
    let (commands, inbox) = mpsc::channel();
    thread::spawn(move || run(settings, Arc::new(notify), inbox));
    commands
}

fn run(settings: Settings, notify: Arc<dyn Fn(Note) + Send + Sync>, inbox: Receiver<Command>) {
    let Settings {
        config,
        dirs,
        cwd,
        remote,
        first,
        saved,
        allowed,
        helpers,
        team_program,
    } = settings;
    let mut profiles = config.profiles();
    profiles.retain(|p| allowed.as_ref().is_none_or(|names| names.contains(&p.name)));
    let mut members = profiles.clone();
    members.retain(|p| helpers.contains(&p.name));
    if in_temp(&cwd) {
        members.retain(|p| p.agent != Agent::Grok);
    }
    // Over SSH there is none yet: the remote tools can write.
    let team = (remote.is_none() && members.len() > 1).then(|| {
        let start = launcher(config.clone(), dirs.clone(), cwd.clone(), None, |_| {
            Role::Helper
        });
        let tell = notify.clone();
        Team::open(
            Box::new(move |profile, handler| start.launch(profile, handler)),
            members,
            cwd.clone(),
            Box::new(move |event| tell(Note::Team(event))),
            TEAM_PATIENCE,
        )
    });
    let team = match team.transpose() {
        Ok(team) => team.map(Arc::new),
        Err(e) => {
            notify(Note::Event(Event::Notice(say!(
                "no team: {e}",
                "sin equipo: {e}"
            ))));
            None
        }
    };
    let mut order = config.relay_order();
    order.retain(|name| profiles.iter().any(|p| &p.name == name));
    let accounts = Accounts {
        profiles,
        order,
        first,
    };
    let leading = team.clone();
    let launcher = launcher(config, dirs, cwd.clone(), remote, move |profile| {
        Role::Lead(leading.as_ref().map(|team| {
            team.led_by(&profile.name);
            TeamServer {
                program: team_program.clone(),
                socket: team.socket().to_owned(),
            }
        }))
    });
    let (events, received) = mpsc::channel();
    let forward = notify.clone();
    thread::spawn(move || received.into_iter().for_each(|e| forward(Note::Event(e))));
    let asker = notify.clone();
    let requests: Requests = Arc::new(move |method: &str, params: &Value| {
        if method != PERMISSION_METHOD {
            return Err(RpcError::method_not_found(method));
        }
        let (reply, choice) = mpsc::channel();
        asker(Note::Permission(ask(params), Reply(reply)));
        Ok(permission_reply(choice.recv().ok().flatten().as_deref()))
    });

    let mut driver = match Driver::start(launcher, accounts, cwd, events, requests, saved) {
        Ok(driver) => driver,
        Err(e) => return notify(Note::Done(Err(e.to_string()))),
    };
    notify(Note::Session(driver.session()));
    for command in inbox {
        let outcome = match command {
            Command::Open => Ok(()),
            Command::Prompt(text) => driver.prompt(&text).map(drop),
            Command::Switch(to) => {
                let name = to.name.clone();
                driver.know(to);
                driver.switch(&name)
            }
        };
        let now = driver.session();
        // A switch that failed left another name there.
        if let Some(team) = &team {
            team.led_by(&now.profile);
        }
        notify(Note::Session(now));
        notify(Note::Done(outcome.map_err(|e| e.to_string())));
    }
}

/// Whether `dir` is one Grok can write to even when told to only read: its
/// sandbox leaves the temporary folders open.
fn in_temp(dir: &Path) -> bool {
    let real = |dir: &Path| dir.canonicalize().unwrap_or_else(|_| dir.to_owned());
    let dir = real(dir);
    [
        Path::new("/tmp"),
        Path::new("/var/folders"),
        &std::env::temp_dir(),
    ]
    .into_iter()
    .any(|temp| dir.starts_with(real(temp)))
}

/// The sessions `profile` had before, as its agent lists them.
pub fn past(config: Config, dirs: Dirs, profile: &Profile) -> Result<Vec<Past>, String> {
    let cwd = dirs.user_home.clone();
    acp::past::list(
        &launcher(config, dirs, cwd, None, |_| Role::Lead(None)),
        profile,
    )
    .map_err(|e| e.to_string())
}

/// Starts agents in `cwd` the way the harness prepares them for their role.
fn launcher(
    config: Config,
    dirs: Dirs,
    cwd: PathBuf,
    remote: Option<Remote>,
    role: impl Fn(&Profile) -> Role,
) -> impl Launcher {
    let skills = skills::discover(&skills::user_roots(&dirs.user_home));
    let preamble = config
        .harness
        .preamble
        .as_ref()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .unwrap_or_default();
    let Config {
        agent: agent_config,
        skills: skills_config,
        mcps,
        ..
    } = config;
    move |profile: &Profile, handler: Arc<dyn Handler>| {
        let grok_plugins = match profile.agent {
            Agent::Grok => grok_process_plugins(),
            _ => Vec::new(),
        };
        let request = Request {
            role: role(profile),
            base_preamble: &preamble,
            skills: &skills,
            disabled_skills: &skills_config.disabled,
            enabled_mcps: &mcps.enabled,
            grok_process_plugins: &grok_plugins,
            claude_mode: agent_config.claude_mode.as_deref(),
            remote: remote.clone(),
        };
        let spec = prepare(profile, &dirs, &request)?;
        let connection = Connection::spawn(&spec, &cwd, handler)?;
        Ok(Launched { connection, spec })
    }
}

/// Grok plugins that start processes, from `grok inspect --json`: run
/// once per app run, as it costs a process start, and kept in memory only.
/// A failed inspect is not kept, so the next launch asks again.
fn grok_process_plugins() -> Vec<String> {
    static KNOWN: OnceLock<Vec<String>> = OnceLock::new();
    if let Some(known) = KNOWN.get() {
        return known.clone();
    }
    let inspected = Process::new("grok")
        .args(["inspect", "--json"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|out| out.status.success());
    match inspected {
        Some(out) => KNOWN
            .get_or_init(|| {
                harness::grok_home::process_plugins(&String::from_utf8_lossy(&out.stdout))
            })
            .clone(),
        None => Vec::new(),
    }
}

/// A permission the agent asks for: what for, and the options' ids and labels.
#[derive(Debug, Clone, PartialEq)]
pub struct Ask {
    pub title: String,
    pub options: Vec<(String, String)>,
}

pub fn ask(params: &Value) -> Ask {
    let label = |key: &str, o: &Value| o[key].as_str().unwrap_or_default().to_owned();
    Ask {
        title: label("title", &params["toolCall"]),
        options: params["options"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|o| (label("optionId", o), label("name", o)))
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn temporary_folders_are_told_by_their_real_path() {
        assert!(in_temp(Path::new("/tmp")));
        assert!(in_temp(&std::env::temp_dir()));
        assert!(!in_temp(Path::new("/usr")));
    }

    #[test]
    fn reads_what_a_permission_request_asks() {
        let params = json!({
            "sessionId": "s",
            "toolCall": {"toolCallId": "t1", "title": "remote: run_command"},
            "options": [
                {"optionId": "allow", "name": "Allow", "kind": "allow_once"},
                {"optionId": "no", "name": "Reject", "kind": "reject_once"},
            ],
        });
        assert_eq!(
            ask(&params),
            Ask {
                title: "remote: run_command".into(),
                options: vec![
                    ("allow".into(), "Allow".into()),
                    ("no".into(), "Reject".into())
                ],
            }
        );
    }
}
