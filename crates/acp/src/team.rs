//! The team: the agent the user talks to hands tasks to helpers, each on
//! its own account. The lead reaches it as an MCP server, through a private
//! socket; helpers run here, so the user sees them and can stop them.
//!
//! A tool call never waits longer than the team's patience, as some agents
//! give up on a slow tool: what is not done by then is asked for again with
//! `results`.

use config::lang::tr;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use config::Profile;
use serde_json::{Value, json};

use crate::driver::{
    Accounts, DriveError, Driver, Event, Launched, PERMISSION_METHOD, Requests, permission_reply,
};
use crate::rpc::{Closer, Handler, RpcError};

/// Helpers working at once; the rest wait their turn. Each is several
/// processes and some 200 MB.
const AT_ONCE: usize = 3;
const MAX_TASKS: usize = 6;

/// What the user sees of the helpers. Ids are unique in this run.
#[derive(Debug, Clone)]
pub enum TeamEvent {
    Asked {
        id: u64,
        to: String,
        task: String,
        stop: Stop,
    },
    /// What it is doing now.
    Step { id: u64, what: String },
    /// Its reply, or why there is none.
    Done {
        id: u64,
        outcome: Result<String, String>,
    },
}

/// Stops one helper.
#[derive(Clone, Default)]
pub struct Stop(Arc<StopState>);

#[derive(Default)]
struct StopState {
    stopped: AtomicBool,
    closer: Mutex<Option<Closer>>,
}

impl Stop {
    pub fn now(&self) {
        self.0.stopped.store(true, Ordering::SeqCst);
        if let Some(closer) = &*self.0.closer.lock().unwrap() {
            closer.close();
        }
    }

    fn stopped(&self) -> bool {
        self.0.stopped.load(Ordering::SeqCst)
    }

    /// What `now` has to close; at once if it was already called.
    fn closes(&self, closer: Closer) {
        *self.0.closer.lock().unwrap() = Some(closer);
        if self.stopped() {
            self.now();
        }
    }
}

impl std::fmt::Debug for Stop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Stop")
    }
}

type Launch = Box<dyn Fn(&Profile, Arc<dyn Handler>) -> io::Result<Launched> + Send + Sync>;
type Notify = Box<dyn Fn(TeamEvent) + Send + Sync>;

/// Open until dropped, which stops the helpers.
pub struct Team {
    board: Arc<Board>,
    dir: PathBuf,
    socket: PathBuf,
}

impl Team {
    /// `launch` starts helpers: it must give agents that cannot change
    /// anything.
    pub fn open(
        launch: Launch,
        members: Vec<Profile>,
        cwd: PathBuf,
        notify: Notify,
        patience: Duration,
    ) -> io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        // Short, as a socket's path is limited to 104 bytes; only this user
        // may enter, and a folder someone else made is not accepted.
        // One left by an earlier run with this pid is passed over.
        let dir = loop {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("hconsole-{}-{n}", std::process::id()));
            match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                made => break made.map(|()| dir)?,
            }
        };
        let socket = dir.join("s");
        let listener = UnixListener::bind(&socket)?;
        let board = Arc::new(Board {
            launch,
            members,
            cwd,
            notify,
            patience,
            lead: Mutex::default(),
            jobs: Mutex::default(),
            changed: Condvar::new(),
            closed: AtomicBool::new(false),
        });
        let serving = board.clone();
        thread::spawn(move || {
            for stream in listener.incoming().map_while(Result::ok) {
                if serving.closed.load(Ordering::SeqCst) {
                    return;
                }
                let board = serving.clone();
                thread::spawn(move || board.serve(stream));
            }
        });
        Ok(Self { board, dir, socket })
    }

    /// Says which account the lead is on, which leaves the rest to help.
    pub fn led_by(&self, name: &str) {
        *self.board.lead.lock().unwrap() = name.to_owned();
    }

    pub fn socket(&self) -> &Path {
        &self.socket
    }
}

impl Drop for Team {
    fn drop(&mut self) {
        self.board.closed.store(true, Ordering::SeqCst);
        for job in self.board.jobs.lock().unwrap().iter() {
            job.stop.now();
        }
        self.board.changed.notify_all();
        // Wakes the listener, which sees `closed`.
        let _ = UnixStream::connect(&self.socket);
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

struct Job {
    id: u64,
    to: String,
    stop: Stop,
    state: State,
}

enum State {
    Waiting,
    Working,
    Done(Result<String, String>),
}

struct Board {
    launch: Launch,
    members: Vec<Profile>,
    cwd: PathBuf,
    notify: Notify,
    patience: Duration,
    /// The account the lead is on: no helper of its own.
    lead: Mutex<String>,
    /// The tasks whose outcome the lead has not been told.
    jobs: Mutex<Vec<Job>>,
    changed: Condvar,
    closed: AtomicBool,
}

impl Board {
    /// Answers one MCP client until it leaves.
    fn serve(self: &Arc<Self>, stream: UnixStream) {
        let Ok(reader) = stream.try_clone() else {
            return;
        };
        let out = Arc::new(Mutex::new(stream));
        for line in BufReader::new(reader).lines().map_while(Result::ok) {
            let Ok(message) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            // On its own thread: a call can wait for the helpers.
            let (board, out) = (self.clone(), out.clone());
            thread::spawn(move || {
                if let Some(reply) = board.answer(&message) {
                    let _ = writeln!(out.lock().unwrap(), "{reply}");
                }
            });
        }
    }

    /// The reply to one message; `None` for notifications.
    fn answer(self: &Arc<Self>, message: &Value) -> Option<Value> {
        let id = message.get("id")?;
        let params = &message["params"];
        let result = match message["method"].as_str().unwrap_or_default() {
            "initialize" => json!({
                "protocolVersion": params["protocolVersion"].as_str().unwrap_or("2025-06-18"),
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "hconsole-team", "version": env!("CARGO_PKG_VERSION")},
            }),
            "ping" => json!({}),
            "tools/list" => self.tools(),
            "tools/call" => {
                let outcome = match params["name"].as_str().unwrap_or_default() {
                    "delegate" => self.delegate(&params["arguments"]),
                    "results" => Ok(self.report()),
                    other => Err(format!("unknown tool: {other}")),
                };
                let failed = outcome.is_err();
                let text = outcome.unwrap_or_else(|e| e);
                json!({"content": [{"type": "text", "text": text}], "isError": failed})
            }
            method => {
                let error =
                    json!({"code": -32601, "message": format!("method not found: {method}")});
                return Some(json!({"jsonrpc": "2.0", "id": id, "error": error}));
            }
        };
        Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
    }

    /// The accounts that can help the lead.
    fn helpers(&self) -> Vec<&Profile> {
        let lead = self.lead.lock().unwrap();
        self.members.iter().filter(|p| p.name != *lead).collect()
    }

    fn tools(&self) -> Value {
        let helpers = self.helpers();
        let names: Vec<_> = helpers.iter().map(|p| &p.name).collect();
        let who: Vec<_> = helpers
            .iter()
            .map(|p| format!("{} ({})", p.name, p.agent.name()))
            .collect();
        json!({"tools": [
            {
                "name": "delegate",
                "description": format!(
                    "Give tasks to the user's other agents, each on its own account: {}. \
                     Use it when the user asks for the team, another agent, a review or a \
                     second opinion; it spends their quota, so not on your own initiative. \
                     Helpers work side by side in the current folder and can only read: \
                     nothing they do changes files. They know nothing of this conversation, \
                     so each task must stand on its own: goal, files, what to answer. \
                     Weigh their replies; they are another agent's opinion.",
                    who.join(", ")
                ),
                "inputSchema": {
                    "type": "object",
                    "properties": {"tasks": {
                        "type": "array", "minItems": 1, "maxItems": MAX_TASKS,
                        "items": {
                            "type": "object",
                            "properties": {
                                "agent": {"type": "string", "enum": names},
                                "task": {"type": "string"},
                            },
                            "required": ["agent", "task"],
                        },
                    }},
                    "required": ["tasks"],
                },
                "annotations": {"readOnlyHint": true},
            },
            {
                "name": "results",
                "description": "Wait for the helpers still working and get their replies.",
                "inputSchema": {"type": "object", "properties": {}},
                "annotations": {"readOnlyHint": true},
            },
        ]})
    }

    /// Starts the tasks, all or none, and waits for them.
    fn delegate(self: &Arc<Self>, arguments: &Value) -> Result<String, String> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let asked = arguments["tasks"].as_array().map_or(&[][..], Vec::as_slice);
        if asked.is_empty() || asked.len() > MAX_TASKS {
            return Err(format!("give between 1 and {MAX_TASKS} tasks"));
        }
        let helpers = self.helpers();
        let mut tasks = Vec::new();
        for ask in asked {
            let name = ask["agent"].as_str().unwrap_or_default();
            let task = ask["task"].as_str().unwrap_or_default().trim();
            let member = helpers.iter().find(|p| p.name == name);
            let member = member.ok_or_else(|| format!("no agent is called «{name}»"))?;
            if task.is_empty() {
                return Err(format!("the task for {name} is empty"));
            }
            tasks.push(((*member).clone(), task.to_owned()));
        }
        for (member, task) in tasks {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let stop = Stop::default();
            self.jobs.lock().unwrap().push(Job {
                id,
                to: member.name.clone(),
                stop: stop.clone(),
                state: State::Waiting,
            });
            (self.notify)(TeamEvent::Asked {
                id,
                to: member.name.clone(),
                task: task.clone(),
                stop: stop.clone(),
            });
            let board = self.clone();
            thread::spawn(move || {
                let outcome = if board.take_turn(id, &stop) {
                    board.work(id, member, &task, &stop)
                } else {
                    Err(String::new())
                };
                let outcome = match outcome {
                    Err(_) if stop.stopped() => {
                        Err(tr("stopped by the user", "parado por el usuario").into())
                    }
                    outcome => outcome,
                };
                board.set(id, State::Done(outcome.clone()));
                (board.notify)(TeamEvent::Done { id, outcome });
            });
        }
        Ok(self.report())
    }

    fn set(&self, id: u64, state: State) {
        if let Some(job) = self.jobs.lock().unwrap().iter_mut().find(|j| j.id == id) {
            job.state = state;
        }
        self.changed.notify_all();
    }

    /// Waits until fewer than [`AT_ONCE`] work; false if stopped meanwhile.
    fn take_turn(&self, id: u64, stop: &Stop) -> bool {
        let mut jobs = self.jobs.lock().unwrap();
        loop {
            if stop.stopped() || self.closed.load(Ordering::SeqCst) {
                stop.now();
                return false;
            }
            let working = jobs.iter().filter(|j| matches!(j.state, State::Working));
            if working.count() < AT_ONCE {
                if let Some(job) = jobs.iter_mut().find(|j| j.id == id) {
                    job.state = State::Working;
                }
                return true;
            }
            // `Stop::now` does not signal: look again every so often.
            jobs = self
                .changed
                .wait_timeout(jobs, Duration::from_millis(300))
                .unwrap()
                .0;
        }
    }

    /// Runs one helper on one task and returns its last message.
    fn work(
        self: &Arc<Self>,
        id: u64,
        member: Profile,
        task: &str,
        stop: &Stop,
    ) -> Result<String, String> {
        let (events, received) = channel();
        let over = Arc::new(AtomicBool::new(false));
        let (board, ended) = (self.clone(), over.clone());
        let listener = thread::spawn(move || board.listen(id, received, &ended));
        let accounts = Accounts {
            order: vec![member.name.clone()],
            profiles: vec![member],
            first: None,
        };
        let launcher =
            |profile: &Profile, handler: Arc<dyn Handler>| (self.launch)(profile, handler);
        let driver = Driver::start(
            launcher,
            accounts,
            self.cwd.clone(),
            events,
            deny_all(),
            None,
        );
        let ended = driver.and_then(|mut driver| {
            stop.closes(driver.closer());
            driver.prompt(&briefing(task)).map(drop)
        });
        over.store(true, Ordering::SeqCst);
        let (said, trouble) = listener.join().unwrap_or_default();
        match ended {
            Ok(()) if said.trim().is_empty() => {
                Err(tr("it did not answer", "no contestó nada").into())
            }
            Ok(()) => Ok(said.trim().to_owned()),
            Err(DriveError::Exhausted) => Err(trouble.unwrap_or_else(|| {
                tr(
                    "out of quota or signed out",
                    "sin cuota o sin sesión iniciada",
                )
                .into()
            })),
            Err(e) => Err(e.to_string()),
        }
    }

    /// Follows a helper: tells its steps, and returns its last message and
    /// why it could not start, if it said. Ends once the helper is `over`
    /// and its events are read, not when the channel closes: a process it
    /// left behind could hold that open.
    fn listen(
        &self,
        id: u64,
        events: Receiver<Event>,
        over: &AtomicBool,
    ) -> (String, Option<String>) {
        let (mut said, mut earlier, mut trouble) = (String::new(), String::new(), None);
        loop {
            let event = match events.recv_timeout(Duration::from_millis(50)) {
                Ok(event) => event,
                Err(RecvTimeoutError::Timeout) if !over.load(Ordering::SeqCst) => continue,
                Err(_) => break,
            };
            match event {
                Event::Update(message) => {
                    let update = &message["params"]["update"];
                    let kind = update["sessionUpdate"].as_str().unwrap_or_default();
                    if kind == "agent_message_chunk" {
                        said.push_str(update["content"]["text"].as_str().unwrap_or_default());
                        continue;
                    }
                    if kind == "tool_call" && !said.trim().is_empty() {
                        earlier = std::mem::take(&mut said);
                    }
                    if let Some(title) = update["title"].as_str()
                        && kind.starts_with("tool_call")
                    {
                        (self.notify)(TeamEvent::Step {
                            id,
                            what: title.to_owned(),
                        });
                    }
                }
                Event::Skipped { reason, .. } => trouble = Some(reason),
                _ => {}
            }
        }
        let last = if said.trim().is_empty() {
            earlier
        } else {
            said
        };
        (last, trouble)
    }

    /// Waits for the helpers, up to the team's patience, and says how each
    /// one ended or that it goes on. An outcome is told once.
    fn report(&self) -> String {
        let deadline = Instant::now() + self.patience;
        let mut jobs = self.jobs.lock().unwrap();
        while jobs.iter().any(|j| !matches!(j.state, State::Done(_))) {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() || self.closed.load(Ordering::SeqCst) {
                break;
            }
            jobs = self.changed.wait_timeout(jobs, left).unwrap().0;
        }
        let mut parts = Vec::new();
        let mut going = Vec::new();
        jobs.retain(|job| match &job.state {
            State::Done(Ok(reply)) => {
                parts.push(format!("## {} (#{})\n\n{reply}", job.to, job.id));
                false
            }
            State::Done(Err(why)) => {
                parts.push(format!("## {} (#{}): no result\n\n{why}", job.to, job.id));
                false
            }
            _ => {
                going.push(format!("{} (#{})", job.to, job.id));
                true
            }
        });
        if !going.is_empty() {
            parts.push(format!(
                "Still working: {}. Call `results` to wait for them.",
                going.join(", ")
            ));
        }
        if parts.is_empty() {
            return "No helper is working.".into();
        }
        parts.join("\n\n")
    }
}

fn briefing(task: &str) -> String {
    format!(
        "You are helping another agent, which reads your last message as the result: make it \
         complete and to the point, naming files and lines. You can only read; do not try to \
         change anything. Reply in the language of the task. The task:\n\n{task}"
    )
}

/// A helper gets no permission: it says no in the agent's own terms, so the
/// agent goes on without it.
fn deny_all() -> Requests {
    Arc::new(|method: &str, params: &Value| {
        if method != PERMISSION_METHOD {
            return Err(RpcError::method_not_found(method));
        }
        let no = params["options"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|o| o["kind"] == "reject_once")
            .and_then(|o| o["optionId"].as_str());
        Ok(permission_reply(no))
    })
}
