//! MCP over stdio: newline-delimited JSON-RPC.

use std::io::{self, BufRead, Write};

use serde_json::{Value, json};

use crate::exec::Exec;
use crate::tools::{self, Tools};

const LATEST_PROTOCOL: &str = "2025-06-18";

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

pub fn serve<E: Exec>(
    tools: &Tools<E>,
    input: impl BufRead,
    mut output: impl Write,
) -> io::Result<()> {
    for line in input.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str(&line) {
            Ok(message) => answer(tools, message),
            Err(e) => Some(error(Value::Null, -32700, &e.to_string())),
        };
        if let Some(reply) = reply {
            writeln!(output, "{reply}")?;
            output.flush()?;
        }
    }
    Ok(())
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}
