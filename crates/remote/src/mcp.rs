//! MCP over stdio: newline-delimited JSON-RPC.

use std::io::{self, BufRead, Write};
use std::sync::Mutex;
use std::sync::mpsc::sync_channel;
use std::thread;

use serde_json::{Value, json};

use crate::exec::Exec;
use crate::tools::{self, Tools};

const LATEST_PROTOCOL: &str = "2025-06-18";
/// Tool calls run at once; below sshd's default `MaxSessions` (10), as each
/// is a session on the shared connection.
const MAX_RUNNING: usize = 6;
/// Tools that change files, run one at a time so an edit never reads what
/// another is writing.
const WRITERS: [&str; 2] = ["write_file", "edit_file"];

/// The reply to one message; `None` for notifications.
pub fn answer<E: Exec>(tools: &Tools<E>, message: Value) -> Option<Value> {
    let id = message.get("id")?.clone();
    let params = &message["params"];
    let result = match message["method"].as_str().unwrap_or_default() {
        "initialize" => json!({
            "protocolVersion": params["protocolVersion"].as_str().unwrap_or(LATEST_PROTOCOL),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "orinoco-remote", "version": env!("CARGO_PKG_VERSION")},
        }),
        "ping" => json!({}),
        "tools/list" => tools::list(),
        "tools/call" => {
            let name = params["name"].as_str().unwrap_or_default();
            let (text, is_error) = match tools.call(name, &params["arguments"]) {
                Ok(text) => (text, false),
                Err(text) => (text, true),
            };
            json!({"content": [{"type": "text", "text": text}], "isError": is_error})
        }
        method => return Some(error(id, -32601, &format!("method not found: {method}"))),
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

/// Answers messages until `input` ends. Tool calls run side by side, up to
/// [`MAX_RUNNING`], so a long command does not hold the others up; the rest
/// are answered in order.
pub fn serve<E: Exec>(
    tools: &Tools<E>,
    input: impl BufRead,
    output: impl Write + Send,
) -> io::Result<()> {
    let output = Mutex::new(output);
    let send = |reply: Value| -> io::Result<()> {
        let mut output = output.lock().unwrap_or_else(|e| e.into_inner());
        writeln!(output, "{reply}")?;
        output.flush()
    };
    let (free, take) = sync_channel(MAX_RUNNING);
    for _ in 0..MAX_RUNNING {
        free.send(()).expect("room for every slot");
    }
    let writing = Mutex::new(());
    thread::scope(|scope| {
        for line in input.lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let message: Value = match serde_json::from_str(&line) {
                Ok(message) => message,
                Err(e) => {
                    send(error(Value::Null, -32700, &e.to_string()))?;
                    continue;
                }
            };
            if message["method"] != "tools/call" {
                if let Some(reply) = answer(tools, message) {
                    send(reply)?;
                }
                continue;
            }
            take.recv().expect("serve keeps a sender");
            let (free, send, writing) = (free.clone(), &send, &writing);
            scope.spawn(move || {
                let writes =
                    WRITERS.contains(&message["params"]["name"].as_str().unwrap_or_default());
                let _turn = writes.then(|| writing.lock().unwrap_or_else(|e| e.into_inner()));
                if let Some(reply) = answer(tools, message) {
                    // A closed output ends the loop on its next write.
                    let _ = send(reply);
                }
                let _ = free.send(());
            });
        }
        Ok(())
    })
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}
