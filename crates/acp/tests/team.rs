//! The team against fake agents, asked over its socket as an agent's MCP
//! client does.

use std::io::{self, BufRead, BufReader, Write, pipe};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use acp::driver::Launched;
use acp::rpc::{Connection, Handler};
use acp::team::{Team, TeamEvent};
use config::{Agent, Profile};
use harness::launch::LaunchSpec;
use serde_json::{Value, json};

/// What an agent does with its prompt, by profile name.
fn act(name: &str) -> &'static str {
    match name {
        "colgado" => "hang",
        "agotado" => "quota",
        _ => "reply",
    }
}

fn launch(profile: &Profile, handler: Arc<dyn Handler>) -> io::Result<Launched> {
    if profile.name == "roto" {
        return Err(io::Error::other("no arranca"));
    }
    let (client_in, mut out) = pipe()?;
    let (agent_in, client_out) = pipe()?;
    let name = profile.name.clone();
    thread::spawn(move || {
        for line in BufReader::new(agent_in).lines().map_while(Result::ok) {
            let msg: Value = serde_json::from_str(&line).unwrap();
            let mut say = |update: Value| {
                let _ = writeln!(
                    out,
                    "{}",
                    json!({"jsonrpc": "2.0", "method": "session/update",
                        "params": {"sessionId": "s", "update": update}})
                );
            };
            let text = |t: &str| json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": t}});
            let mut reply = json!({"result": {"sessionId": "s"}});
            if msg["method"] == "session/prompt" {
                match act(&name) {
                    "hang" => {
                        say(
                            json!({"sessionUpdate": "tool_call", "toolCallId": "1", "title": "Read a.rs"}),
                        );
                        continue;
                    }
                    "quota" => {
                        reply = json!({"error": {"code": -32000, "message": "usage limit", "data": {"codexErrorInfo": "usageLimitExceeded"}}});
                    }
                    _ => {
                        say(text("Voy a mirar."));
                        say(
                            json!({"sessionUpdate": "tool_call", "toolCallId": "1", "title": "Read a.rs"}),
                        );
                        let asked = msg["params"]["prompt"][0]["text"].as_str().unwrap();
                        let task = asked.lines().last().unwrap();
                        say(text(&format!("{name}: {task}")));
                    }
                }
            }
            reply["jsonrpc"] = json!("2.0");
            reply["id"] = msg["id"].clone();
            let _ = writeln!(out, "{reply}");
        }
    });
    Ok(Launched {
        connection: Connection::new(BufReader::new(client_in), client_out, handler),
        spec: LaunchSpec::default(),
    })
}

struct Lead {
    team: Team,
    events: Receiver<TeamEvent>,
    lines: Mutex<BufReader<UnixStream>>,
}

fn team(names: &[&str], patience: Duration) -> Lead {
    let members = names
        .iter()
        .map(|name| Profile {
            name: (*name).into(),
            agent: Agent::Codex,
            home: None,
        })
        .collect();
    let (tx, events) = channel();
    let tx = Mutex::new(tx);
    let team = Team::open(
        Box::new(launch),
        members,
        PathBuf::from("/"),
        Box::new(move |e| {
            let _ = tx.lock().unwrap().send(e);
        }),
        patience,
    )
    .unwrap();
    let stream = UnixStream::connect(team.socket()).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    Lead {
        team,
        events,
        lines: Mutex::new(BufReader::new(stream)),
    }
}

impl Lead {
    fn ask(&self, method: &str, params: Value) -> Value {
        let mut lines = self.lines.lock().unwrap();
        let ask = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        writeln!(lines.get_mut(), "{ask}").unwrap();
        let mut line = String::new();
        lines.read_line(&mut line).unwrap();
        serde_json::from_str::<Value>(&line).unwrap()["result"].clone()
    }

    fn call(&self, tool: &str, arguments: Value) -> (String, bool) {
        let result = self.ask("tools/call", json!({"name": tool, "arguments": arguments}));
        (
            result["content"][0]["text"].as_str().unwrap().into(),
            result["isError"] == true,
        )
    }

    fn event(&self) -> TeamEvent {
        self.events.recv_timeout(Duration::from_secs(10)).unwrap()
    }
}

const LONG: Duration = Duration::from_secs(8);

fn tasks(list: &[(&str, &str)]) -> Value {
    let tasks: Vec<_> = list
        .iter()
        .map(|(to, task)| json!({"agent": to, "task": task}))
        .collect();
    json!({"tasks": tasks})
}

#[test]
fn the_tools_name_the_members() {
    let lead = team(&["codex", "claude-2"], LONG);
    let list = lead.ask("tools/list", json!({}));
    let names: Vec<_> = list["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["delegate", "results"]);
    let agent =
        &list["tools"][0]["inputSchema"]["properties"]["tasks"]["items"]["properties"]["agent"];
    assert_eq!(agent["enum"], json!(["codex", "claude-2"]));
}

#[test]
fn the_lead_is_not_its_own_helper() {
    let lead = team(&["codex", "claude-2"], LONG);
    lead.team.led_by("codex");
    let list = lead.ask("tools/list", json!({})).to_string();
    assert!(
        list.contains("claude-2") && !list.contains("\"codex\""),
        "{list}"
    );
    assert!(lead.call("delegate", tasks(&[("codex", "x")])).1);
}

#[test]
fn several_helpers_answer_in_one_call_with_their_last_message() {
    let lead = team(&["codex", "claude-2"], LONG);
    let (text, failed) = lead.call(
        "delegate",
        tasks(&[("codex", "revisa"), ("claude-2", "investiga")]),
    );
    assert!(!failed);
    assert!(text.contains("codex: revisa"), "{text}");
    assert!(text.contains("claude-2: investiga"), "{text}");
    assert!(!text.contains("Voy a mirar"), "{text}");
}

#[test]
fn the_user_sees_who_got_what_each_step_and_the_end() {
    let lead = team(&["codex"], LONG);
    lead.call("delegate", tasks(&[("codex", "revisa")]));
    let TeamEvent::Asked { id, to, task, .. } = lead.event() else {
        panic!("not asked");
    };
    assert_eq!((to.as_str(), task.as_str()), ("codex", "revisa"));
    let TeamEvent::Step { id: step, what } = lead.event() else {
        panic!("no step");
    };
    assert_eq!((step, what.as_str()), (id, "Read a.rs"));
    let TeamEvent::Done { id: done, outcome } = lead.event() else {
        panic!("not done");
    };
    assert_eq!((done, outcome), (id, Ok("codex: revisa".into())));
}

#[test]
fn a_slow_helper_is_reported_as_working_and_can_be_stopped() {
    let lead = team(&["colgado", "codex"], Duration::from_millis(600));
    let (text, failed) = lead.call(
        "delegate",
        tasks(&[("colgado", "piensa"), ("codex", "revisa")]),
    );
    assert!(!failed);
    assert!(text.contains("codex: revisa"), "{text}");
    assert!(text.contains("results"), "{text}");
    let stop = loop {
        if let TeamEvent::Asked { to, stop, .. } = lead.event()
            && to == "colgado"
        {
            break stop;
        }
    };
    stop.now();
    let (text, _) = lead.call("results", json!({}));
    assert!(text.contains("stopped by the user"), "{text}");
    // What was told once is not told again.
    assert!(!text.contains("codex: revisa"), "{text}");
}

#[test]
fn a_helper_that_fails_does_not_sink_the_others() {
    let lead = team(&["roto", "agotado", "codex"], LONG);
    let (text, failed) = lead.call(
        "delegate",
        tasks(&[("roto", "a"), ("agotado", "b"), ("codex", "c")]),
    );
    assert!(!failed);
    assert!(text.contains("no arranca"), "{text}");
    assert!(text.contains("out of quota"), "{text}");
    assert!(text.contains("codex: c"), "{text}");
}

#[test]
fn a_bad_request_starts_nobody() {
    let lead = team(&["codex"], LONG);
    for bad in [
        tasks(&[("codex", "x"), ("nadie", "y")]),
        tasks(&[]),
        tasks(&[("codex", " ")]),
        json!({}),
    ] {
        assert!(lead.call("delegate", bad).1);
    }
    assert!(lead.events.try_recv().is_err());
}

#[test]
fn a_folder_left_by_an_earlier_run_is_passed_over() {
    let taken: Vec<_> = (0..60)
        .map(|n| std::env::temp_dir().join(format!("hconsole-{}-{n}", std::process::id())))
        .filter(|dir| std::fs::create_dir(dir).is_ok())
        .collect();
    let lead = team(&["codex"], LONG);
    assert!(!taken.iter().any(|dir| lead.team.socket().starts_with(dir)));
    for dir in taken {
        std::fs::remove_dir(dir).unwrap();
    }
}

#[test]
fn closing_the_team_stops_its_helpers_and_removes_the_socket() {
    let lead = team(&["colgado"], Duration::from_millis(200));
    lead.call("delegate", tasks(&[("colgado", "piensa")]));
    let socket = lead.team.socket().to_owned();
    let Lead { team, events, .. } = lead;
    drop(team);
    let ended = events.iter().any(|e| {
        matches!(
            e,
            TeamEvent::Done {
                outcome: Err(_),
                ..
            }
        )
    });
    assert!(ended);
    assert!(!socket.exists());
}
