//! A session that outlives its agent: prompts go to the active profile,
//! and when it reports it is out of quota the driver hands the session to
//! the next profile in the user's order.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

use config::{Agent, Profile};
use harness::handoff::Transcript;
use harness::launch::LaunchSpec;
use harness::relay;
use serde_json::{Value, json};

use crate::rpc::{Connection, Handler, RpcError};

/// What the user sees happen.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// A `session/update` from the active agent.
    Update(Value),
    /// The session moved to another profile.
    Relay { from: String, to: String },
    /// A profile could not take the session over.
    Skipped { profile: String, reason: String },
}

#[derive(Debug)]
pub enum DriveError {
    Rpc(RpcError),
    Io(io::Error),
    /// Every profile is out of quota or would not start.
    Exhausted,
    /// No profile has that name.
    UnknownProfile(String),
}

/// How agent requests (permissions, files, terminals) are answered.
pub type Requests = Arc<dyn Fn(&str, &Value) -> Result<Value, RpcError> + Send + Sync>;

/// The method an agent asks the user's permission with.
pub const PERMISSION_METHOD: &str = "session/request_permission";

/// The reply to a permission request: the chosen option, or cancelled.
pub fn permission_reply(chosen: Option<&str>) -> Value {
    match chosen {
        Some(id) => json!({"outcome": {"outcome": "selected", "optionId": id}}),
        None => json!({"outcome": {"outcome": "cancelled"}}),
    }
}

/// A running agent and how it wants its session set up.
pub struct Launched {
    pub connection: Connection,
    pub spec: LaunchSpec,
}

pub trait Launcher {
    fn launch(&self, profile: &Profile, handler: Arc<dyn Handler>) -> io::Result<Launched>;
}

impl<F> Launcher for F
where
    F: Fn(&Profile, Arc<dyn Handler>) -> io::Result<Launched>,
{
    fn launch(&self, profile: &Profile, handler: Arc<dyn Handler>) -> io::Result<Launched> {
        self(profile, handler)
    }
}

pub struct Driver<L> {
    launcher: L,
    /// The profiles in relay order.
    profiles: Vec<Profile>,
    /// Their names, in the same order, for [`relay::next_profile`].
    order: Vec<String>,
    cwd: PathBuf,
    recorder: Arc<Recorder>,
    exhausted: HashSet<String>,
    live: Live,
    /// Set after a switch that could not resume: the next prompt carries
    /// the handoff from this profile.
    handoff_from: Option<String>,
}

/// The agent the session is on.
struct Live {
    profile: Profile,
    connection: Connection,
    session_id: String,
}

impl<L: Launcher> Driver<L> {
    /// Starts a session on the first of `profiles`, given in relay order,
    /// that comes up.
    pub fn start(
        launcher: L,
        profiles: Vec<Profile>,
        cwd: PathBuf,
        events: Sender<Event>,
        requests: Requests,
    ) -> Result<Self, DriveError> {
        let recorder = Arc::new(Recorder {
            transcript: Mutex::default(),
            out_of_quota: AtomicBool::new(false),
            first_chunk: AtomicBool::new(true),
            muted: AtomicBool::new(false),
            events,
            requests,
        });
        let mut exhausted = HashSet::new();
        for profile in &profiles {
            let opened = open(&launcher, &recorder, &cwd, profile, None);
            if let Some((live, _)) = skip_on_error(opened, profile, &recorder, &mut exhausted) {
                let order = profiles.iter().map(|p| p.name.clone()).collect();
                return Ok(Self {
                    launcher,
                    profiles,
                    order,
                    cwd,
                    recorder,
                    exhausted,
                    live,
                    handoff_from: None,
                });
            }
        }
        Err(DriveError::Exhausted)
    }

    /// Moves the session to `to` at the user's request.
    pub fn switch(&mut self, to: &str) -> Result<(), DriveError> {
        let profile = self
            .profile(to)
            .ok_or_else(|| DriveError::UnknownProfile(to.to_owned()))?
            .clone();
        // The user may know its quota is back.
        self.exhausted.remove(to);
        if to == self.active() {
            return Ok(());
        }
        let from = self.active().to_owned();
        let (live, resumed) = self.open(&profile)?;
        self.take_over(live);
        if !resumed {
            self.handoff_from = Some(from);
        }
        Ok(())
    }

    /// The profile the session is on.
    pub fn active(&self) -> &str {
        &self.live.profile.name
    }

    /// Sends the user's text and returns the prompt result, moving to the
    /// next profile as often as quota runs out.
    pub fn prompt(&mut self, text: &str) -> Result<Value, DriveError> {
        self.recorder.transcript.lock().unwrap().user(text);
        let mut message = match self.handoff_from.take() {
            Some(from) => self.handoff(&from),
            None => text.to_owned(),
        };
        // The last profile that ran out, which the handoff names; set from
        // the first relay on.
        let mut ran_out: Option<String> = None;
        loop {
            self.recorder.out_of_quota.store(false, Ordering::SeqCst);
            self.recorder.first_chunk.store(true, Ordering::SeqCst);
            let result = self.live.connection.request(
                "session/prompt",
                json!({"sessionId": self.live.session_id, "prompt": [{"type": "text", "text": message}]}),
            );
            let out_of_quota = self.recorder.out_of_quota.load(Ordering::SeqCst)
                || matches!(&result, Err(e) if relay::is_quota_signal(&e.raw));
            let active = self.active().to_owned();
            match (result, &ran_out) {
                (Ok(result), _) if !out_of_quota => return Ok(result),
                _ if out_of_quota => ran_out = Some(active.clone()),
                (Err(e), None) => return Err(DriveError::Rpc(e)),
                // A profile just taken over that fails at once (often no
                // login) is skipped like one that would not start.
                (Err(e), Some(_)) => self.recorder.emit(Event::Skipped {
                    profile: active.clone(),
                    reason: e.message,
                }),
                (Ok(_), _) => unreachable!("an Ok result without a quota signal returned above"),
            }
            self.exhausted.insert(active);
            let from = ran_out.clone().expect("set on the first relay");
            message = self.hand_over(text, &from)?;
        }
    }

    /// Moves the session to the next profile that comes up, and returns
    /// what to prompt it with; `ran_out` is the profile the work comes from.
    fn hand_over(&mut self, text: &str, ran_out: &str) -> Result<String, DriveError> {
        loop {
            let next = relay::next_profile(&self.order, self.active(), &self.exhausted)
                .ok_or(DriveError::Exhausted)?;
            let profile = self
                .profile(next)
                .expect("order holds profile names")
                .clone();
            let opened = self.open(&profile);
            if let Some((live, resumed)) =
                skip_on_error(opened, &profile, &self.recorder, &mut self.exhausted)
            {
                self.take_over(live);
                return Ok(if resumed {
                    text.to_owned()
                } else {
                    self.handoff(ran_out)
                });
            }
        }
    }

    /// Starts `profile`, resuming the active conversation when it can.
    fn open(&self, profile: &Profile) -> Result<(Live, bool), DriveError> {
        let previous = (self.live.profile.agent, self.live.session_id.as_str());
        open(
            &self.launcher,
            &self.recorder,
            &self.cwd,
            profile,
            Some(previous),
        )
    }

    fn take_over(&mut self, live: Live) {
        let to = live.profile.name.clone();
        let from = std::mem::replace(&mut self.live, live).profile.name;
        self.recorder.emit(Event::Relay { from, to });
    }

    /// The prompt that lets a new agent pick the work up from `from`.
    fn handoff(&self, from: &str) -> String {
        let handoff = self.recorder.transcript.lock().unwrap().handoff(from);
        format!("{handoff}\n\nReply to the user's last request.")
    }

    fn profile(&self, name: &str) -> Option<&Profile> {
        self.profiles.iter().find(|p| p.name == name)
    }
}

/// The opened agent, or `None` after telling the user why `profile` was
/// skipped and setting it aside.
fn skip_on_error<T>(
    opened: Result<T, DriveError>,
    profile: &Profile,
    recorder: &Recorder,
    exhausted: &mut HashSet<String>,
) -> Option<T> {
    opened
        .map_err(|e| {
            recorder.emit(Event::Skipped {
                profile: profile.name.clone(),
                reason: e.to_string(),
            });
            exhausted.insert(profile.name.clone());
        })
        .ok()
}

/// Starts `profile`'s agent and its session: resumes `previous` when it
/// was the same agent and this one can load it (a second account of the
/// same CLI sharing history), otherwise a new session. Says whether it
/// resumed.
fn open(
    launcher: &impl Launcher,
    recorder: &Arc<Recorder>,
    cwd: &Path,
    profile: &Profile,
    previous: Option<(Agent, &str)>,
) -> Result<(Live, bool), DriveError> {
    let Launched { connection, spec } = launcher.launch(profile, recorder.clone())?;
    let init = connection.request("initialize", initialize())?;
    if let Some(method) = &spec.auth_method {
        connection.request("authenticate", json!({"methodId": method}))?;
    }
    let mut params = json!({"cwd": cwd, "mcpServers": []});
    merge(&mut params, &spec.session_new);

    let can_load = init["agentCapabilities"]["loadSession"] == true;
    let resume = previous.filter(|(agent, _)| *agent == profile.agent && can_load);
    let mut resumed = None;
    if let Some((_, id)) = resume {
        let mut load = params.clone();
        load["sessionId"] = json!(id);
        // The agent replays the history it loads; the user has seen it.
        recorder.muted.store(true, Ordering::SeqCst);
        let loaded = connection.request("session/load", load);
        recorder.muted.store(false, Ordering::SeqCst);
        resumed = loaded.ok().map(|_| id.to_owned());
    }
    let session_id = match resumed.clone() {
        Some(id) => id,
        None => connection.request("session/new", params)?["sessionId"]
            .as_str()
            .ok_or_else(|| RpcError::new(-32603, "session/new gave no sessionId"))?
            .to_owned(),
    };
    if let Some(mode) = &spec.mode {
        connection.request(
            "session/set_mode",
            json!({"sessionId": session_id, "modeId": mode}),
        )?;
    }
    let live = Live {
        profile: profile.clone(),
        connection,
        session_id,
    };
    Ok((live, resumed.is_some()))
}
fn initialize() -> Value {
    json!({
        "protocolVersion": 1,
        // Files and terminals stay with the agent; over SSH the harness
        // gives it remote tools by MCP instead.
        "clientCapabilities": {"fs": {"readTextFile": false, "writeTextFile": false}, "terminal": false},
        "clientInfo": {"name": "orinoco-term", "version": env!("CARGO_PKG_VERSION")},
    })
}

/// `extra`'s top-level fields over `params`.
fn merge(params: &mut Value, extra: &Value) {
    if let (Some(params), Some(extra)) = (params.as_object_mut(), extra.as_object()) {
        params.extend(extra.clone());
    }
}

/// Watches what the active agent sends: keeps the transcript, notices a
/// usage limit, and passes the rest on to the user.
struct Recorder {
    transcript: Mutex<Transcript>,
    out_of_quota: AtomicBool,
    /// Whether the next agent text opens its turn: only an opening can be
    /// a usage-limit message, as chunks split text anywhere.
    first_chunk: AtomicBool,
    muted: AtomicBool,
    events: Sender<Event>,
    requests: Requests,
}

impl Recorder {
    fn emit(&self, event: Event) {
        let _ = self.events.send(event);
    }
}

impl Handler for Recorder {
    fn notification(&self, message: Value) {
        if self.muted.load(Ordering::SeqCst) {
            return;
        }
        let update = &message["params"]["update"];
        let chunk = update["sessionUpdate"] == "agent_message_chunk";
        let opening = chunk && self.first_chunk.swap(false, Ordering::SeqCst);
        if (opening || !chunk) && relay::is_quota_signal(&message) {
            self.out_of_quota.store(true, Ordering::SeqCst);
            return;
        }
        let mut transcript = self.transcript.lock().unwrap();
        match update["sessionUpdate"].as_str() {
            Some("agent_message_chunk") => {
                transcript.agent_chunk(update["content"]["text"].as_str().unwrap_or_default());
            }
            Some("tool_call" | "tool_call_update") => {
                for location in update["locations"].as_array().into_iter().flatten() {
                    if let Some(path) = location["path"].as_str() {
                        transcript.touch(Path::new(path));
                    }
                }
            }
            _ => {}
        }
        drop(transcript);
        self.emit(Event::Update(message));
    }

    fn request(&self, method: &str, params: &Value) -> Result<Value, RpcError> {
        (self.requests)(method, params)
    }
}

impl From<RpcError> for DriveError {
    fn from(e: RpcError) -> Self {
        Self::Rpc(e)
    }
}

impl From<io::Error> for DriveError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

impl std::fmt::Display for DriveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Rpc(e) => write!(f, "{} ({})", e.message, e.code),
            Self::Io(e) => e.fmt(f),
            Self::Exhausted => f.write_str("every profile is out of quota or would not start"),
            Self::UnknownProfile(name) => write!(f, "no profile is called {name}"),
        }
    }
}
