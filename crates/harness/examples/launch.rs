//! Prepares an agent's launch exactly as the app will and prints it as JSON,
//! so a probe can start the real adapter with it.
//! Usage: cargo run -p harness --example launch -- <claude|codex|grok> <state dir>
//! Env: PROFILE_HOME=<account dir>  DISABLED=a,b  ENABLED_MCPS=x,y  GROK_INSPECT=<file with `grok inspect --json`>

use std::path::PathBuf;

use config::{Agent, Profile};
use harness::launch::{Dirs, Request, Role, prepare};

fn list(var: &str) -> Vec<String> {
    std::env::var(var)
        .map(|v| {
            v.split(',')
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let agent = Agent::ALL
        .into_iter()
        .find(|a| args.first().is_some_and(|name| name == a.name()))
        .unwrap_or_default();
    let user_home = PathBuf::from(std::env::var("HOME").expect("HOME"));
    let roots = harness::skills::user_roots(&user_home);
    let skills = harness::skills::discover(&roots);
    let inspect = std::env::var("GROK_INSPECT")
        .map(|file| std::fs::read_to_string(file).expect("GROK_INSPECT file"))
        .unwrap_or_default();
    let dirs = Dirs {
        user_home,
        state: PathBuf::from(args.get(1).expect("state dir")),
        adapters: harness::launch::installed_adapters(),
    };
    let request = Request {
        base_preamble: "Start every reply with the exact marker [OH].",
        skills: &skills,
        disabled_skills: &list("DISABLED"),
        enabled_mcps: &list("ENABLED_MCPS"),
        grok_process_plugins: &harness::grok_home::process_plugins(&inspect),
        role: Role::Lead(None),
        claude_mode: None,
        remote: None,
    };
    let profile = Profile {
        home: std::env::var("PROFILE_HOME").ok().map(PathBuf::from),
        ..Profile::of(agent)
    };
    let spec = prepare(&profile, &dirs, &request).expect("prepare");
    let env: serde_json::Map<String, serde_json::Value> =
        spec.env.into_iter().map(|(k, v)| (k, v.into())).collect();
    let mut session_new = spec.session_new;
    // MCP headers and env can hold tokens: never print their values.
    for server in session_new["mcpServers"]
        .as_array_mut()
        .into_iter()
        .flatten()
    {
        for key in ["headers", "env"] {
            let pairs = server
                .get_mut(key)
                .and_then(serde_json::Value::as_array_mut);
            for pair in pairs.into_iter().flatten() {
                pair["value"] = "<redacted>".into();
            }
        }
    }
    let out = serde_json::json!({
        "program": spec.program, "args": spec.args, "env": env,
        "auth_method": spec.auth_method, "session_new": session_new, "notes": spec.notes,
    });
    println!("{out}");
}
