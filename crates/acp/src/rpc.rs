//! Newline-delimited JSON-RPC 2.0 over a reader and a writer: the agent's
//! stdout and stdin. A thread reads the agent's lines; requests wait for
//! their answer on a channel.

use config::say;
use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use harness::launch::LaunchSpec;
use serde_json::{Value, json};

/// A JSON-RPC error, with the whole message it came in, for the quota check.
#[derive(Debug, Clone, PartialEq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    pub raw: Value,
}

impl RpcError {
    pub fn method_not_found(method: &str) -> Self {
        Self::new(-32601, format!("{method} is not supported"))
    }

    pub(crate) fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            raw: Value::Null,
        }
    }

    fn from_message(raw: Value) -> Self {
        let error = &raw["error"];
        Self {
            code: error["code"].as_i64().unwrap_or(0),
            message: error["message"].as_str().unwrap_or_default().to_owned(),
            raw,
        }
    }

    fn closed() -> Self {
        Self::new(-32000, "the agent closed the connection")
    }
}

/// What the client does with what the agent sends on its own.
pub trait Handler: Send + Sync {
    /// A notification, such as `session/update`.
    fn notification(&self, message: Value);

    /// A request the agent makes of the client; every one gets an answer.
    fn request(&self, method: &str, _params: &Value) -> Result<Value, RpcError> {
        Err(RpcError::method_not_found(method))
    }
}

type Answer = Result<Value, RpcError>;

/// Requests waiting for their answer; `None` once the agent is gone.
type Waiting = Arc<Mutex<Option<HashMap<u64, Sender<Answer>>>>>;

pub struct Connection {
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    waiting: Waiting,
    next_id: AtomicU64,
    child: Option<Child>,
    /// How long a request may take; no limit when unset, as a prompt can
    /// last hours.
    patience: Option<Duration>,
}

impl Connection {
    pub fn new<R, W>(reader: R, writer: W, handler: Arc<dyn Handler>) -> Self
    where
        R: BufRead + Send + 'static,
        W: Write + Send + 'static,
    {
        let writer: Arc<Mutex<Box<dyn Write + Send>>> = Arc::new(Mutex::new(Box::new(writer)));
        let waiting: Waiting = Arc::new(Mutex::new(Some(HashMap::new())));
        let (out, waits) = (writer.clone(), waiting.clone());
        thread::spawn(move || {
            for line in reader.lines() {
                let Ok(line) = line else { break };
                // Adapters may print other things; only JSON is protocol.
                let Ok(message) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                dispatch(message, &*handler, &out, &waits);
            }
            for (_, answer) in waits.lock().unwrap().take().into_iter().flatten() {
                let _ = answer.send(Err(RpcError::closed()));
            }
        });
        Self {
            writer,
            waiting,
            next_id: AtomicU64::new(1),
            child: None,
            patience: None,
        }
    }

    /// Starts the agent the launch describes, in `cwd`.
    pub fn spawn(spec: &LaunchSpec, cwd: &Path, handler: Arc<dyn Handler>) -> io::Result<Self> {
        let mut child = Command::new(&spec.program)
            .args(&spec.args)
            .envs(spec.env.iter().map(|(k, v)| (k, v)))
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let (stdout, stdin) = (child.stdout.take().unwrap(), child.stdin.take().unwrap());
        let mut connection = Self::new(BufReader::new(stdout), stdin, handler);
        connection.child = Some(child);
        Ok(connection)
    }

    /// Sends a request and waits for its answer.
    pub fn request(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = channel();
        match self.waiting.lock().unwrap().as_mut() {
            Some(waiting) => waiting.insert(id, tx),
            None => return Err(RpcError::closed()),
        };
        let message = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        if send(&self.writer, &message).is_err() {
            if let Some(waiting) = self.waiting.lock().unwrap().as_mut() {
                waiting.remove(&id);
            }
            return Err(RpcError::closed());
        }
        let Some(patience) = self.patience else {
            return rx.recv().unwrap_or_else(|_| Err(RpcError::closed()));
        };
        rx.recv_timeout(patience).unwrap_or_else(|e| match e {
            RecvTimeoutError::Timeout => Err(RpcError::new(
                -32000,
                say!(
                    "no answer in {} s",
                    "sin respuesta en {} s",
                    patience.as_secs()
                ),
            )),
            RecvTimeoutError::Disconnected => Err(RpcError::closed()),
        })
    }

    pub(crate) fn closer(&self) -> Closer {
        Closer(self.waiting.clone())
    }

    /// Makes every request from here on fail after `patience`.
    pub fn give_up_after(&mut self, patience: Duration) {
        self.patience = Some(patience);
    }
}

/// Ends a connection's requests from another thread.
#[derive(Clone)]
pub(crate) struct Closer(Waiting);

impl Closer {
    /// The requests in flight, and any later one, fail as if the agent had
    /// gone.
    pub(crate) fn close(&self) {
        for (_, answer) in self.0.lock().unwrap().take().into_iter().flatten() {
            let _ = answer.send(Err(RpcError::closed()));
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        if let Some(child) = &mut self.child {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn dispatch(
    mut message: Value,
    handler: &dyn Handler,
    out: &Mutex<Box<dyn Write + Send>>,
    waiting: &Waiting,
) {
    let id = message.get_mut("id").map(Value::take);
    match (message["method"].as_str(), id) {
        (Some(method), Some(id)) => {
            let reply = match handler.request(method, &message["params"]) {
                Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
                Err(e) => json!({"jsonrpc": "2.0", "id": id,
                    "error": {"code": e.code, "message": e.message}}),
            };
            let _ = send(out, &reply);
        }
        (Some(_), None) => handler.notification(message),
        (None, Some(id)) => {
            let answer = id
                .as_u64()
                .and_then(|id| waiting.lock().unwrap().as_mut()?.remove(&id));
            if let Some(answer) = answer {
                let _ = answer.send(match message.get("error") {
                    Some(_) => Err(RpcError::from_message(message)),
                    None => Ok(message["result"].take()),
                });
            }
        }
        (None, None) => {}
    }
}

fn send(out: &Mutex<Box<dyn Write + Send>>, message: &Value) -> io::Result<()> {
    let mut out = out.lock().unwrap();
    writeln!(out, "{message}")?;
    out.flush()
}

#[cfg(test)]
mod tests {
    use std::io::{BufReader, PipeReader, PipeWriter, pipe};
    use std::sync::Mutex;
    use std::thread;

    use serde_json::json;

    use super::*;

    #[derive(Default)]
    struct Seen(Mutex<Vec<Value>>);

    impl Handler for Seen {
        fn notification(&self, message: Value) {
            self.0.lock().unwrap().push(message);
        }
    }

    /// A connection to an agent played by `agent`, which reads the
    /// client's lines and writes its own.
    fn connect(
        handler: Arc<dyn Handler>,
        agent: impl FnOnce(BufReader<PipeReader>, PipeWriter) + Send + 'static,
    ) -> Connection {
        let (client_in, agent_out) = pipe().unwrap();
        let (agent_in, client_out) = pipe().unwrap();
        thread::spawn(move || agent(BufReader::new(agent_in), agent_out));
        Connection::new(BufReader::new(client_in), client_out, handler)
    }

    fn line(reader: &mut BufReader<PipeReader>) -> Value {
        let mut text = String::new();
        reader.read_line(&mut text).unwrap();
        serde_json::from_str(&text).unwrap()
    }

    fn write(writer: &mut PipeWriter, message: Value) {
        writeln!(writer, "{message}").unwrap();
    }

    #[test]
    fn a_request_can_be_given_up_on() {
        let mut conn = connect(Arc::new(Seen::default()), |mut r, _w| {
            line(&mut r);
            // Never answers, but stays there.
            line(&mut r);
        });
        conn.give_up_after(Duration::from_millis(20));
        let err = conn.request("initialize", json!({})).unwrap_err();
        assert!(err.message.contains("no answer"), "{}", err.message);
        let _ = conn.request("end", json!({}));
    }

    #[test]
    fn answers_requests_and_passes_notifications_on() {
        let seen = Arc::new(Seen::default());
        let conn = connect(seen.clone(), |mut r, mut w| {
            let req = line(&mut r);
            assert_eq!(req["method"], "initialize");
            write(
                &mut w,
                json!({"jsonrpc": "2.0", "method": "session/update", "params": {"n": 1}}),
            );
            write(
                &mut w,
                json!({"jsonrpc": "2.0", "id": req["id"], "result": {"ok": true}}),
            );
        });
        let result = conn.request("initialize", json!({})).unwrap();
        assert_eq!(result, json!({"ok": true}));
        assert_eq!(seen.0.lock().unwrap()[0]["params"]["n"], 1);
    }

    #[test]
    fn error_answers_keep_the_whole_message() {
        let conn = connect(Arc::new(Seen::default()), |mut r, mut w| {
            let req = line(&mut r);
            let error =
                json!({"code": -32000, "message": "nope", "data": {"type": "insufficient_quota"}});
            write(
                &mut w,
                json!({"jsonrpc": "2.0", "id": req["id"], "error": error}),
            );
        });
        let err = conn.request("session/prompt", json!({})).unwrap_err();
        assert_eq!((err.code, err.message.as_str()), (-32000, "nope"));
        assert_eq!(err.raw["error"]["data"]["type"], "insufficient_quota");
    }

    #[test]
    fn every_agent_request_gets_an_answer() {
        let conn = connect(Arc::new(Seen::default()), |mut r, mut w| {
            write(
                &mut w,
                json!({"jsonrpc": "2.0", "id": 7, "method": "fs/read_text_file", "params": {}}),
            );
            // The client's own request may come before or after the reply.
            let (a, b) = (line(&mut r), line(&mut r));
            let (reply, req) = if a.get("method").is_none() {
                (a, b)
            } else {
                (b, a)
            };
            assert_eq!(reply["id"], 7);
            assert_eq!(reply["error"]["code"], -32601);
            write(
                &mut w,
                json!({"jsonrpc": "2.0", "id": req["id"], "result": null}),
            );
        });
        conn.request("ping", json!({})).unwrap();
    }

    #[test]
    fn skips_lines_that_are_not_json() {
        let conn = connect(Arc::new(Seen::default()), |mut r, mut w| {
            let req = line(&mut r);
            writeln!(w, "Debugger attached.").unwrap();
            write(
                &mut w,
                json!({"jsonrpc": "2.0", "id": req["id"], "result": 1}),
            );
        });
        assert_eq!(conn.request("x", json!({})).unwrap(), json!(1));
    }

    #[test]
    fn a_closed_agent_fails_the_waiting_requests() {
        let conn = connect(Arc::new(Seen::default()), |mut r, _w| {
            line(&mut r);
        });
        assert!(conn.request("x", json!({})).is_err());
        assert!(conn.request("y", json!({})).is_err(), "and the later ones");
    }
}
