//! Drives a real session from the command line, to try the client and the
//! relay against the installed CLIs.
//! Usage: cargo run -p acp --example chat -- <cwd> <state dir> <profiles> <step>...
//!   profiles: comma-separated agent names in relay order (claude,codex,grok)
//!   step: a prompt, or `/switch <profile>`
//! The adapters must be on PATH. Every agent permission request is refused.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::channel;
use std::thread;

use acp::driver::{Driver, Event, Launched};
use acp::rpc::{Connection, Handler, RpcError};
use config::{Agent, Profile};
use harness::launch::{Dirs, Request, prepare};
use serde_json::{Value, json};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [cwd, state, names, steps @ ..] = args.as_slice() else {
        panic!("usage: chat <cwd> <state dir> <profiles> <step>...");
    };
    let cwd = PathBuf::from(cwd);
    let profiles: Vec<Profile> = names
        .split(',')
        .map(|name| {
            let agent = Agent::ALL.into_iter().find(|a| a.name() == name);
            Profile::of(agent.unwrap_or_else(|| panic!("unknown agent {name}")))
        })
        .collect();
    let dirs = Dirs {
        user_home: PathBuf::from(std::env::var("HOME").expect("HOME")),
        state: PathBuf::from(state),
        adapters: installed_adapters(),
    };

    let launch_dir = cwd.clone();
    let launcher = move |profile: &Profile, handler: Arc<dyn Handler>| {
        let request = Request {
            base_preamble: "Keep replies to one short sentence.",
            skills: &[],
            disabled_skills: &[],
            enabled_mcps: &[],
            grok_process_plugins: &[],
            remote_tools: None,
        };
        let spec = prepare(profile, &dirs, &request)?;
        let connection = Connection::spawn(&spec, &launch_dir, handler)?;
        Ok(Launched { connection, spec })
    };
    let (tx, events) = channel();
    let printer = thread::spawn(move || {
        for event in events {
            match event {
                Event::Update(m) => {
                    let update = &m["params"]["update"];
                    if update["sessionUpdate"] == "agent_message_chunk" {
                        print!("{}", update["content"]["text"].as_str().unwrap_or_default());
                    }
                }
                other => println!("\n[{other:?}]"),
            }
        }
    });

    let mut driver = Driver::start(launcher, profiles, cwd, tx, Arc::new(refuse))
        .unwrap_or_else(|e| panic!("start: {e}"));
    for step in steps {
        println!("\n>>> [{}] {step}", driver.active());
        let outcome = match step.strip_prefix("/switch ") {
            Some(to) => driver.switch(to).map(|()| Value::Null),
            None => driver.prompt(step),
        };
        match outcome {
            Ok(result) => println!("\n<<< {result}"),
            Err(e) => println!("\n!!! {e}"),
        }
    }
    drop(driver);
    let _ = printer.join();
}

fn refuse(method: &str, params: &Value) -> Result<Value, RpcError> {
    if method != "session/request_permission" {
        return Err(RpcError::method_not_found(method));
    }
    let options = params["options"].as_array().cloned().unwrap_or_default();
    let reject = options
        .iter()
        .find(|o| o["kind"].as_str().is_some_and(|k| k.starts_with("reject")))
        .or(options.first());
    Ok(match reject {
        Some(o) => json!({"outcome": {"outcome": "selected", "optionId": o["optionId"]}}),
        None => json!({"outcome": {"outcome": "cancelled"}}),
    })
}

/// The adapters `npm install --prefix adapters` put in this repo, if any.
fn installed_adapters() -> Option<PathBuf> {
    let dir = PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../adapters/node_modules/.bin"
    ));
    dir.is_dir().then_some(dir)
}
