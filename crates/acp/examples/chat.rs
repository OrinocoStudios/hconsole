//! Drives a real session from the command line, to try the client and the
//! relay against the installed CLIs.
//! Usage: cargo run -p acp --example chat -- <cwd> <state dir> <profiles> <step>...
//!   profiles: comma-separated agent names in relay order (claude,codex,grok);
//!   `agent@dir` uses the account in `dir`
//!   step: a prompt, or `/switch <profile>`
//! Adapters come from the repo's `adapters/` (or PATH). Permission requests
//! are refused unless `ALLOW_TOOLS=1`.
//! Over SSH: `REMOTE_HOST=<ssh host>` (and `REMOTE_ROOT`, default `~`) runs the
//! tools there through `orinoco-remote` (`cargo build -p remote` first).
//! `SKILL_ROOT=<dir>` offers the skills found there.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::channel;
use std::thread;

use acp::driver::{Accounts, Driver, Event, Launched};
use acp::rpc::{Connection, Handler, RpcError};
use config::{Agent, Profile};
use harness::launch::{Dirs, Remote, Request, Role, prepare};
use harness::skills;
use serde_json::Value;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [cwd, state, names, steps @ ..] = args.as_slice() else {
        panic!("usage: chat <cwd> <state dir> <profiles> <step>...");
    };
    let cwd = PathBuf::from(cwd);
    let profiles: Vec<Profile> = names
        .split(',')
        .map(|entry| {
            let (name, home) = entry.split_once('@').unzip();
            let name = name.unwrap_or(entry);
            let agent = Agent::ALL.into_iter().find(|a| a.name() == name);
            Profile {
                name: entry.into(),
                home: home.map(PathBuf::from),
                ..Profile::of(agent.unwrap_or_else(|| panic!("unknown agent {name}")))
            }
        })
        .collect();
    let dirs = Dirs {
        user_home: PathBuf::from(std::env::var("HOME").expect("HOME")),
        state: PathBuf::from(state),
        adapters: harness::launch::installed_adapters(),
    };

    let skills = std::env::var("SKILL_ROOT")
        .map(|root| skills::discover(&[PathBuf::from(root)]))
        .unwrap_or_default();
    let remote = std::env::var("REMOTE_HOST").ok().map(|host| Remote {
        // Built next to this example's dir: target/<profile>/orinoco-remote.
        program: std::env::current_exe()
            .ok()
            .and_then(|exe| Some(exe.parent()?.parent()?.join("orinoco-remote")))
            .expect("target dir"),
        host,
        root: std::env::var("REMOTE_ROOT").unwrap_or_else(|_| "~".into()),
    });

    let enabled_mcps: Vec<String> = std::env::var("ENABLED_MCPS")
        .map(|names| names.split(',').map(String::from).collect())
        .unwrap_or_default();
    let launch_dir = cwd.clone();
    let launcher = move |profile: &Profile, handler: Arc<dyn Handler>| {
        let request = Request {
            base_preamble: "Keep replies to one short sentence.",
            skills: &skills,
            disabled_skills: &[],
            enabled_mcps: &enabled_mcps,
            grok_process_plugins: &[],
            role: Role::Lead(None),
            claude_mode: None,
            remote: remote.clone(),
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

    let kind = if std::env::var("ALLOW_TOOLS").is_ok_and(|v| v == "1") {
        "allow_once"
    } else {
        "reject"
    };
    let answer = Arc::new(move |method: &str, params: &Value| pick(method, params, kind));
    let accounts = Accounts {
        order: profiles.iter().map(|p| p.name.clone()).collect(),
        profiles,
        first: None,
    };
    let mut driver = Driver::start(launcher, accounts, cwd, tx, answer, None)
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

/// Answers a permission request with the first option whose kind starts with `kind`.
fn pick(method: &str, params: &Value, kind: &str) -> Result<Value, RpcError> {
    if method != acp::driver::PERMISSION_METHOD {
        return Err(RpcError::method_not_found(method));
    }
    let options = params["options"].as_array().cloned().unwrap_or_default();
    let chosen = options
        .iter()
        .find(|o| o["kind"].as_str().is_some_and(|k| k.starts_with(kind)))
        .or(options.first());
    Ok(acp::driver::permission_reply(
        chosen.and_then(|o| o["optionId"].as_str()),
    ))
}
