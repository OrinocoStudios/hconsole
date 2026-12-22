//! Runs one prompt with the user's accounts as a team, and prints what the
//! app would show: `cargo run -p app --example team -- <lead> <dir> <prompt>`.
//! Spends quota.

use std::path::PathBuf;
use std::sync::mpsc::channel;
use std::time::Instant;

use acp::driver::Event;
use acp::team::TeamEvent;
use app::accounts;
use app::agent::{Command, Note, Settings, spawn};
use app::setup::load_config;
use harness::launch::{Dirs, installed_adapters};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [lead, dir, prompt] = args.as_slice() else {
        panic!("usage: team <lead> <dir> <prompt>");
    };
    let home = PathBuf::from(std::env::var("HOME").unwrap());
    let config = load_config(&home.join(".config/orinoco-term/config.toml"), &home).unwrap();
    let helpers = accounts::list(&config, &home)
        .into_iter()
        .filter(|a| a.ready)
        .map(|a| a.name)
        .collect();
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let repo = repo.canonicalize().unwrap();
    let settings = Settings {
        dirs: Dirs {
            state: home.join(".local/state/orinoco-term"),
            adapters: installed_adapters(),
            user_home: home,
        },
        config,
        cwd: dir.into(),
        remote: None,
        first: Some(lead.clone()),
        saved: None,
        allowed: None,
        helpers,
        team_program: repo.join("target/debug/orinoco-remote"),
    };
    let start = Instant::now();
    let (tx, notes) = channel();
    let tx = std::sync::Mutex::new(tx);
    let commands = spawn(settings, move |note| {
        let _ = tx.lock().unwrap().send(note);
    });
    commands.send(Command::Prompt(prompt.clone())).unwrap();
    for note in notes {
        let at = start.elapsed().as_secs();
        match note {
            Note::Event(Event::Update(m)) => {
                let update = &m["params"]["update"];
                match update["sessionUpdate"].as_str() {
                    Some("agent_message_chunk") => {
                        print!("{}", update["content"]["text"].as_str().unwrap_or_default());
                    }
                    Some("tool_call") => println!("\n[{at}s] tool {}", update["title"]),
                    _ => {}
                }
            }
            Note::Event(event) => println!("\n[{at}s] {event:?}"),
            Note::Team(TeamEvent::Asked { id, to, task, .. }) => {
                println!("\n[{at}s] #{id} {to} <- {task}");
            }
            Note::Team(event) => println!("\n[{at}s] {event:?}"),
            Note::Permission(ask, reply) => {
                println!("\n[{at}s] permission asked, refused: {ask:?}");
                reply.send(None);
            }
            Note::Session(now) => println!("\n[{at}s] on {}", now.profile),
            Note::Done(outcome) => {
                println!("\n[{at}s] done {outcome:?}");
                return;
            }
        }
    }
}
