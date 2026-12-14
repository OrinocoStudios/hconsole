//! Prepares an agent's launch exactly as the app will and prints it as JSON,
//! so a probe can start the real adapter with it.
//! Usage: cargo run -p harness --example launch -- <claude|codex|grok> <state dir>
//! Env: PROFILE_HOME=<account dir>  DISABLED=a,b  ENABLED_MCPS=x,y  GROK_INSPECT=<file with `grok inspect --json`>

use std::path::PathBuf;

use config::{Agent, Profile};
use harness::launch::{Dirs, Request, prepare};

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
    let roots = [".claude/skills", ".agents/skills", ".codex/skills"].map(|r| user_home.join(r));
    let skills = harness::skills::discover(&roots);
    let inspect = std::env::var("GROK_INSPECT")
        .map(|file| std::fs::read_to_string(file).expect("GROK_INSPECT file"))
        .unwrap_or_default();
    let dirs = Dirs {
        user_home,
        state: PathBuf::from(args.get(1).expect("state dir")),
        adapters: installed_adapters(),
    };
    let request = Request {
        base_preamble: "Start every reply with the exact marker [OH].",
        skills: &skills,
        disabled_skills: &list("DISABLED"),
        enabled_mcps: &list("ENABLED_MCPS"),
        grok_process_plugins: &harness::grok_home::process_plugins(&inspect),
        remote_tools: None,
    };
    let profile = Profile {
        home: std::env::var("PROFILE_HOME").ok().map(PathBuf::from),
        ..Profile::of(agent)
    };
    let spec = prepare(&profile, &dirs, &request).expect("prepare");
    let env: serde_json::Map<String, serde_json::Value> =
        spec.env.into_iter().map(|(k, v)| (k, v.into())).collect();
    let out = serde_json::json!({
        "program": spec.program, "args": spec.args, "env": env,
        "auth_method": spec.auth_method, "session_new": spec.session_new,
    });
    println!("{out}");
}

/// The adapters `npm install --prefix adapters` put in this repo, if any.
fn installed_adapters() -> Option<PathBuf> {
    let dir = PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../adapters/node_modules/.bin"
    ));
    dir.is_dir().then_some(dir)
}
