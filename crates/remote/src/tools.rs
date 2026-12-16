//! The tools the agent sees, run through an [`Exec`].

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use harness::launch::READ_SKILL_TOOL;
use serde_json::{Value, json};

use crate::exec::{Exec, Ran, shell_path};

/// Longest text a tool returns, in chars.
const MAX_OUTPUT: usize = 100_000;
const FILE_TIMEOUT: Duration = Duration::from_secs(60);
const DEFAULT_COMMAND_SECS: u64 = 120;
const MAX_COMMAND_SECS: u64 = 600;

pub struct Tools<E> {
    pub exec: E,
    /// Dir on the host that relative paths and commands start from; `~`
    /// means the remote user's home.
    pub root: String,
    /// Enabled skills: name → its `SKILL.md` on this machine.
    pub skills: BTreeMap<String, PathBuf>,
}

/// The `tools/list` result.
pub fn list() -> Value {
    let string = json!({"type": "string"});
    let schema = |props: Value, required: &[&str]| json!({"type": "object", "properties": props, "required": required});
    // Clients run read-only tools side by side.
    let reads = json!({"readOnlyHint": true});
    json!({"tools": [
        {"name": "read_file", "description": "Read a text file on the session's host.",
         "inputSchema": schema(json!({"path": string}), &["path"]), "annotations": reads},
        {"name": "write_file", "description": "Write a text file on the session's host, creating its dirs.",
         "inputSchema": schema(json!({"path": string, "content": string}), &["path", "content"])},
        {"name": "edit_file", "description": "Replace the one occurrence of old_string with new_string in a file on the session's host.",
         "inputSchema": schema(json!({"path": string, "old_string": string, "new_string": string}), &["path", "old_string", "new_string"])},
        {"name": "run_command", "description": "Run a shell command on the session's host, in the session's dir.",
         "inputSchema": schema(json!({"command": string, "timeout_secs": {"type": "integer", "maximum": MAX_COMMAND_SECS}}), &["command"])},
        {"name": READ_SKILL_TOOL, "description": "Read one of the user's skills by name.",
         "inputSchema": schema(json!({"name": string}), &["name"]), "annotations": reads},
    ]})
}

impl<E: Exec> Tools<E> {
    pub fn call(&self, name: &str, args: &Value) -> Result<String, String> {
        let text = |key: &str| {
            args.get(key)
                .and_then(Value::as_str)
                .ok_or_else(|| format!("missing `{key}`"))
        };
        match name {
            "read_file" => self.read(text("path")?).map(|bytes| shown(&bytes)),
            "write_file" => {
                let path = text("path")?;
                self.write(path, text("content")?)?;
                Ok(format!("Wrote {path}."))
            }
            "edit_file" => self.edit(text("path")?, text("old_string")?, text("new_string")?),
            "run_command" => {
                let secs = args.get("timeout_secs").and_then(Value::as_u64);
                self.command(text("command")?, secs.unwrap_or(DEFAULT_COMMAND_SECS))
            }
            READ_SKILL_TOOL => self.skill(text("name")?),
            _ => Err(format!("unknown tool `{name}`")),
        }
    }

    fn read(&self, path: &str) -> Result<Vec<u8>, String> {
        let ran = self.sh(&format!("cat -- {}", shell_path(path)), b"", FILE_TIMEOUT)?;
        stdout_if_ok(ran, || format!("could not read {path}"))
    }

    fn write(&self, path: &str, content: &str) -> Result<(), String> {
        let p = shell_path(path);
        let script = format!("mkdir -p -- \"$(dirname -- {p})\" && cat > {p}");
        let ran = self.sh(&script, content.as_bytes(), FILE_TIMEOUT)?;
        stdout_if_ok(ran, || format!("could not write {path}")).map(drop)
    }

    fn edit(&self, path: &str, old: &str, new: &str) -> Result<String, String> {
        if old.is_empty() {
            return Err("`old_string` is empty".into());
        }
        let text =
            String::from_utf8(self.read(path)?).map_err(|_| format!("{path} is not text"))?;
        let mut found = text.match_indices(old).map(|(at, _)| at);
        let (Some(at), None) = (found.next(), found.next()) else {
            return Err(match text.contains(old) {
                true => {
                    format!("`old_string` appears more than once in {path}; include more context")
                }
                false => format!("`old_string` is not in {path}"),
            });
        };
        let edited = [&text[..at], new, &text[at + old.len()..]].concat();
        self.write(path, &edited)?;
        Ok(format!("Edited {path}."))
    }

    fn command(&self, command: &str, secs: u64) -> Result<String, String> {
        let secs = secs.clamp(1, MAX_COMMAND_SECS);
        let ran = self.sh(command, b"", Duration::from_secs(secs))?;
        let mut out = shown(&ran.stdout);
        if !ran.stderr.is_empty() {
            out.push_str("\n[stderr]\n");
            out.push_str(&shown(&ran.stderr));
        }
        out.push_str(&match (ran.timed_out, ran.code) {
            (true, _) => format!("\n[timed out after {secs}s]"),
            (false, Some(code)) => format!("\n[exit {code}]"),
            (false, None) => "\n[killed]".into(),
        });
        Ok(out)
    }

    fn skill(&self, name: &str) -> Result<String, String> {
        let Some(file) = self.skills.get(name) else {
            let names: Vec<&str> = self.skills.keys().map(String::as_str).collect();
            return Err(format!("no skill `{name}`; enabled: {}", names.join(", ")));
        };
        fs::read_to_string(file).map_err(|e| format!("could not read skill `{name}`: {e}"))
    }

    /// Runs `body` from the root dir.
    fn sh(&self, body: &str, input: &[u8], timeout: Duration) -> Result<Ran, String> {
        let script = format!("cd {} && {body}", shell_path(&self.root));
        self.exec
            .run(&script, input, timeout)
            .map_err(|e| format!("could not reach the host: {e}"))
    }
}

/// `ran`'s stdout if it exited 0, else what went wrong.
fn stdout_if_ok(ran: Ran, failed: impl FnOnce() -> String) -> Result<Vec<u8>, String> {
    if ran.code == Some(0) {
        return Ok(ran.stdout);
    }
    if ran.timed_out {
        return Err(format!("{}: timed out", failed()));
    }
    let err = String::from_utf8_lossy(&ran.stderr).trim().to_owned();
    Err(if err.is_empty() { failed() } else { err })
}

/// Output as text, cut at [`MAX_OUTPUT`] chars.
fn shown(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    match text.char_indices().nth(MAX_OUTPUT) {
        Some((end, _)) => format!("{}\n[output cut at {MAX_OUTPUT} chars]", &text[..end]),
        None => text.into_owned(),
    }
}
