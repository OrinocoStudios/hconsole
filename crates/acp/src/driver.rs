//! A session that outlives its agent: prompts go to the active profile,
//! and when it reports it is out of quota or logged out the driver hands
//! the session to the next profile in the user's order.

use config::lang::tr;
use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

use config::{Agent, Profile};
use harness::handoff::Transcript;
use harness::launch::LaunchSpec;
use harness::relay::{self, Why};
use serde_json::{Value, json};

use crate::rpc::{Closer, Connection, Handler, RpcError};

/// What the user sees happen.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// A `session/update` from the active agent.
    Update(Value),
    /// The updates a saved session replayed as it loaded, asked for with
    /// [`Saved::show`].
    Replayed(Vec<Value>),
    /// The session moved to another profile, and why.
    Relay { from: String, to: String, why: Why },
    /// A profile could not take the session over.
    Skipped { profile: String, reason: String },
    /// Something about a launch the user should know.
    Notice(String),
}

#[derive(Debug)]
pub enum DriveError {
    Rpc(RpcError),
    Io(io::Error),
    /// Every profile is out of quota, logged out, or would not start.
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

/// The session a driver is on, kept so a later run can pick it up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saved {
    pub profile: String,
    pub session_id: String,
    /// The user does not see its history yet: send it.
    pub show: bool,
}

/// The accounts a session can be on.
pub struct Accounts {
    pub profiles: Vec<Profile>,
    /// The names of those it may be handed to unasked, in turn.
    pub order: Vec<String>,
    /// The one to start on when no saved session says otherwise, whether
    /// or not it is in `order`.
    pub first: Option<String>,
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
    profiles: Vec<Profile>,
    /// The names of those a session may be handed to unasked, in turn.
    order: Vec<String>,
    cwd: PathBuf,
    recorder: Arc<Recorder>,
    exhausted: HashSet<String>,
    live: Live,
    /// Set after a switch that could not resume: the next prompt carries
    /// the handoff from this profile.
    handoff_from: Option<(String, Why)>,
}

/// The agent the session is on.
struct Live {
    profile: Profile,
    connection: Connection,
    session_id: String,
}

impl<L: Launcher> Driver<L> {
    /// Starts a session on the first account that comes up: `saved`'s,
    /// which loads that session, then `accounts.first`, then the relay
    /// order. When `saved` is not resumed the user is told.
    pub fn start(
        launcher: L,
        accounts: Accounts,
        cwd: PathBuf,
        events: Sender<Event>,
        requests: Requests,
        saved: Option<Saved>,
    ) -> Result<Self, DriveError> {
        let Accounts {
            profiles,
            order,
            first,
        } = accounts;
        let resuming = saved.is_some();
        let recorder = Arc::new(Recorder {
            transcript: Mutex::default(),
            stopped: Mutex::default(),
            noted: Mutex::default(),
            first_chunk: AtomicBool::new(true),
            muted: AtomicBool::new(false),
            rebuilding: AtomicBool::new(resuming),
            replay: Mutex::new(saved.as_ref().filter(|s| s.show).map(|_| Vec::new())),
            events,
            requests,
        });
        let named = |name: &str| profiles.iter().find(|p| p.name == name);
        let saved = saved.filter(|s| named(&s.profile).is_some());
        let mut tries: Vec<Profile> = Vec::new();
        let leading = saved.as_ref().map(|s| &s.profile).into_iter().chain(&first);
        for profile in leading.chain(&order).filter_map(|name| named(name)) {
            if !tries.contains(profile) {
                tries.push(profile.clone());
            }
        }
        let mut exhausted = HashSet::new();
        for profile in &tries {
            let previous = saved
                .as_ref()
                .filter(|s| s.profile == profile.name)
                .map(|s| (profile.agent, s.session_id.as_str()));
            let opened = open(&launcher, &recorder, &cwd, profile, previous);
            if let Some((live, resumed)) = skip_on_error(opened, profile, &recorder, &mut exhausted)
            {
                if resuming && !resumed {
                    recorder.emit(Event::Notice(
                        tr(
                            "could not resume the previous session: starting a new one",
                            "no pude retomar la sesión anterior: empieza una nueva",
                        )
                        .into(),
                    ));
                }
                recorder.rebuilding.store(false, Ordering::SeqCst);
                let replay = recorder.replay.lock().unwrap().take();
                if let Some(replay) = replay.filter(|_| resumed) {
                    recorder.emit(Event::Replayed(replay));
                }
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

    /// Makes `profile` one [`Self::switch`] can move to: the user may have
    /// added it since the session started.
    pub fn know(&mut self, profile: Profile) {
        self.profiles.retain(|p| p.name != profile.name);
        self.profiles.push(profile);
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
        self.take_over(live, Why::Asked);
        if !resumed {
            self.handoff_from = Some((from, Why::Asked));
        }
        Ok(())
    }

    /// The session it is on now: relays and switches change it.
    pub fn session(&self) -> Saved {
        Saved {
            profile: self.live.profile.name.clone(),
            session_id: self.live.session_id.clone(),
            show: false,
        }
    }

    /// The profile the session is on.
    pub fn active(&self) -> &str {
        &self.live.profile.name
    }

    /// Sends the user's text and returns the prompt result, moving to the
    /// next profile as often as one runs out of quota or loses its login.
    pub fn prompt(&mut self, text: &str) -> Result<Value, DriveError> {
        self.recorder.transcript.lock().unwrap().user(text);
        let mut message = match self.handoff_from.take() {
            Some((from, why)) => self.handoff(&from, why),
            None => text.to_owned(),
        };
        // The last profile that left and why, which the handoff names; set
        // from the first relay on.
        let mut left: Option<(String, Why)> = None;
        loop {
            *self.recorder.stopped.lock().unwrap() = None;
            self.recorder.first_chunk.store(true, Ordering::SeqCst);
            let result = self.live.connection.request(
                "session/prompt",
                json!({"sessionId": self.live.session_id, "prompt": [{"type": "text", "text": message}]}),
            );
            let stopped = self.recorder.stopped.lock().unwrap().take().or_else(|| {
                result
                    .as_ref()
                    .err()
                    .and_then(|e| relay::stop_signal(&e.raw))
            });
            let active = self.active().to_owned();
            match (result, stopped, &left) {
                (Ok(result), None, _) => return Ok(result),
                (Err(e), None, None) => return Err(DriveError::Rpc(e)),
                // A profile just taken over that fails at once (often no
                // login) is skipped like one that would not start: the work
                // still comes from the one before.
                (Err(e), None, Some(_)) => self.recorder.emit(Event::Skipped {
                    profile: active.clone(),
                    reason: e.message,
                }),
                (_, Some(Why::NoLogin), Some(_)) => self.recorder.emit(Event::Skipped {
                    profile: active.clone(),
                    reason: "no login".into(),
                }),
                (_, Some(why), _) => left = Some((active.clone(), why)),
            }
            // Why the active profile leaves: its own reason, or the
            // failure just shown when it was skipped.
            let hop = match stopped {
                Some(why) if left.as_ref().is_some_and(|(p, _)| *p == active) => why,
                _ => Why::Failed,
            };
            self.exhausted.insert(active);
            let from = left.clone().expect("set on the first relay");
            message = self.hand_over(text, &from, hop)?;
        }
    }

    /// Moves the session to the next profile that comes up, and returns
    /// what to prompt it with; `left` is the profile the work comes from.
    fn hand_over(
        &mut self,
        text: &str,
        left: &(String, Why),
        hop: Why,
    ) -> Result<String, DriveError> {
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
                self.take_over(live, hop);
                return Ok(if resumed {
                    text.to_owned()
                } else {
                    self.handoff(&left.0, left.1)
                });
            }
        }
    }

    /// Ends the active agent's requests from another thread.
    pub(crate) fn closer(&self) -> Closer {
        self.live.connection.closer()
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

    fn take_over(&mut self, live: Live, why: Why) {
        let to = live.profile.name.clone();
        let from = std::mem::replace(&mut self.live, live).profile.name;
        self.recorder.emit(Event::Relay { from, to, why });
    }

    /// The prompt that lets a new agent pick the work up from `from`.
    fn handoff(&self, from: &str, why: Why) -> String {
        let handoff = self.recorder.transcript.lock().unwrap().handoff(from, why);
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
    for note in &spec.notes {
        if recorder.noted.lock().unwrap().insert(note.clone()) {
            recorder.emit(Event::Notice(note.clone()));
        }
    }
    let init = greet(&connection, &spec)?;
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

/// Opens the connection as `spec` asks; returns what the agent can do.
pub(crate) fn greet(connection: &Connection, spec: &LaunchSpec) -> Result<Value, RpcError> {
    let init = connection.request("initialize", initialize())?;
    if let Some(method) = &spec.auth_method {
        connection.request("authenticate", json!({"methodId": method}))?;
    }
    Ok(init)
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
/// usage limit or a lost login, and passes the rest on to the user.
struct Recorder {
    transcript: Mutex<Transcript>,
    /// Why the agent stopped this turn, when it said so in an update.
    stopped: Mutex<Option<Why>>,
    /// Launch notes already shown, so a relay does not repeat them.
    noted: Mutex<HashSet<String>>,
    /// Whether the next agent text opens its turn: only an opening can be
    /// a usage-limit or login message, as chunks split text anywhere.
    first_chunk: AtomicBool,
    muted: AtomicBool,
    /// Starting from a saved session: its replay fills the transcript.
    rebuilding: AtomicBool,
    /// That replay, when the user is to see it.
    replay: Mutex<Option<Vec<Value>>>,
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
        let update = &message["params"]["update"];
        if self.muted.load(Ordering::SeqCst) {
            // After a restart the replay is all there is of the conversation:
            // a later relay hands it on.
            if self.rebuilding.load(Ordering::SeqCst) {
                self.record(update);
                if let Some(replay) = &mut *self.replay.lock().unwrap() {
                    replay.push(update.clone());
                }
            }
            return;
        }
        let chunk = update["sessionUpdate"] == "agent_message_chunk";
        let opening = chunk && self.first_chunk.swap(false, Ordering::SeqCst);
        if let Some(why) = (opening || !chunk)
            .then(|| relay::stop_signal(&message))
            .flatten()
        {
            *self.stopped.lock().unwrap() = Some(why);
            return;
        }
        self.record(update);
        self.emit(Event::Update(message));
    }

    fn request(&self, method: &str, params: &Value) -> Result<Value, RpcError> {
        (self.requests)(method, params)
    }
}

impl Recorder {
    /// Keeps `update` in the transcript.
    fn record(&self, update: &Value) {
        let mut transcript = self.transcript.lock().unwrap();
        match update["sessionUpdate"].as_str() {
            // Only a replay has these: live prompts are recorded as sent.
            Some("user_message_chunk") if self.rebuilding.load(Ordering::SeqCst) => {
                transcript.user(update["content"]["text"].as_str().unwrap_or_default());
            }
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
            Self::Exhausted => {
                f.write_str("every profile is out of quota, logged out, or would not start")
            }
            Self::UnknownProfile(name) => write!(f, "no profile is called {name}"),
        }
    }
}
