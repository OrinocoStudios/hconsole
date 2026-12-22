//! The driver against fake agents that replay what the real adapters send.

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, PipeWriter, Write, pipe};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::thread;

use acp::driver::{Accounts, DriveError, Driver, Event, Launched, Launcher, Saved};
use acp::rpc::{Connection, Handler, RpcError};
use config::{Agent, Profile};
use harness::launch::LaunchSpec;
use harness::relay::Why;
use serde_json::{Value, json};

#[derive(Clone, Copy, PartialEq)]
enum Turn {
    Reply,
    /// Claude's synthetic usage-limit text, then a normal end of turn.
    QuotaChunk,
    /// An error response carrying a quota code.
    QuotaError,
    /// "Authentication required", as Claude answers with no login.
    NoLogin,
    /// A normal reply whose second chunk happens to open like a limit.
    LimitWordsMidReply,
    /// An internal error: neither quota nor login.
    Broken,
}

#[derive(Clone, Default)]
struct Script {
    turns: Vec<Turn>,
    fail_auth: bool,
    fail_load: bool,
    no_session_id: bool,
    mode: Option<String>,
}

/// Every message a fake agent received, by profile.
type Logs = Arc<Mutex<HashMap<String, Vec<Value>>>>;

struct Fakes {
    scripts: HashMap<String, Script>,
    logs: Logs,
}

impl Launcher for Fakes {
    fn launch(&self, profile: &Profile, handler: Arc<dyn Handler>) -> io::Result<Launched> {
        let script = self.scripts[&profile.name].clone();
        let mode = script.mode.clone();
        let (client_in, mut agent_out) = pipe()?;
        let (agent_in, client_out) = pipe()?;
        let (name, logs) = (profile.name.clone(), self.logs.clone());
        thread::spawn(move || {
            let mut turns = script.turns.clone().into_iter();
            for line in BufReader::new(agent_in).lines() {
                let msg: Value = serde_json::from_str(&line.unwrap()).unwrap();
                logs.lock()
                    .unwrap()
                    .entry(name.clone())
                    .or_default()
                    .push(msg.clone());
                if msg.get("id").is_none() || msg.get("method").is_none() {
                    continue;
                }
                let reply = match answer(&name, &script, &mut turns, &msg, &mut agent_out) {
                    Ok(result) => json!({"jsonrpc": "2.0", "id": msg["id"], "result": result}),
                    Err(error) => json!({"jsonrpc": "2.0", "id": msg["id"], "error": error}),
                };
                writeln!(agent_out, "{reply}").unwrap();
            }
        });
        Ok(Launched {
            connection: Connection::new(BufReader::new(client_in), client_out, handler),
            spec: LaunchSpec {
                auth_method: Some("login".into()),
                session_new: json!({"mcpServers": [], "_meta": {"from": profile.name}}),
                mode,
                ..LaunchSpec::default()
            },
        })
    }
}

fn chunk(text: &str) -> Value {
    json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "s",
        "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}}}})
}

/// The fake agent's answer: a result, or an error object.
fn answer(
    name: &str,
    script: &Script,
    turns: &mut impl Iterator<Item = Turn>,
    msg: &Value,
    out: &mut PipeWriter,
) -> Result<Value, Value> {
    let mut say = |text: &str| writeln!(out, "{}", chunk(text)).unwrap();
    let end_turn = json!({"stopReason": "end_turn"});
    match msg["method"].as_str().unwrap() {
        "initialize" => Ok(
            json!({"protocolVersion": 1, "agentCapabilities": {"loadSession": true,
                "sessionCapabilities": {"list": {}}}}),
        ),
        "authenticate" if script.fail_auth => {
            Err(json!({"code": -32000, "message": "not logged in"}))
        }
        "authenticate" => Ok(json!({})),
        "session/new" if script.no_session_id => Ok(json!({})),
        "session/new" => Ok(json!({"sessionId": format!("s-{name}")})),
        "session/set_mode" => Ok(json!({})),
        "session/list" if msg["params"]["cursor"] == "2" => Ok(json!({"sessions": [
            {"sessionId": "old", "cwd": "/b"}, {"title": "no id"}]})),
        "session/list" => Ok(json!({"nextCursor": "2", "sessions": [
            {"sessionId": "new", "cwd": "/a", "title": "Fix it", "updatedAt": "2026-12-22T10:00:00Z"}]})),
        "session/load" if script.fail_load => {
            Err(json!({"code": -32002, "message": "no such session"}))
        }
        "session/load" => {
            say("replayed history");
            Ok(Value::Null)
        }
        "session/prompt" => match turns.next().unwrap_or(Turn::Reply) {
            Turn::Reply => {
                say(&format!("reply from {name}"));
                Ok(end_turn)
            }
            Turn::QuotaChunk => {
                say("You've hit your limit · resets 3pm");
                Ok(end_turn)
            }
            Turn::QuotaError => Err(json!({"code": -32000, "message": "quota",
                "data": {"type": "insufficient_quota"}})),
            Turn::LimitWordsMidReply => {
                say("Set it per route. ");
                say("Usage limits apply per client.");
                Ok(end_turn)
            }
            Turn::NoLogin => Err(json!({"code": -32000, "message": "Authentication required"})),
            Turn::Broken => Err(json!({"code": -32603, "message": "Internal error"})),
        },
        _ => Err(json!({"code": -32601, "message": "unknown"})),
    }
}

fn profile(name: &str, agent: Agent) -> Profile {
    Profile {
        name: name.into(),
        ..Profile::of(agent)
    }
}

struct Run {
    driver: Driver<Fakes>,
    events: Receiver<Event>,
    logs: Logs,
}

fn start(profiles: &[(&str, Agent, Script)]) -> Result<Run, DriveError> {
    start_with(profiles, None)
}

/// [`start`], picking up `saved` from an earlier run of the app.
fn start_with(profiles: &[(&str, Agent, Script)], saved: Option<Saved>) -> Result<Run, DriveError> {
    start_on(None, profiles, saved)
}

/// [`start_with`], on the account `first`. Those called `spare` are left
/// out of the relay order; the driver is not told of one called `later`.
fn start_on(
    first: Option<&str>,
    profiles: &[(&str, Agent, Script)],
    saved: Option<Saved>,
) -> Result<Run, DriveError> {
    let logs = Logs::default();
    let fakes = Fakes {
        scripts: profiles
            .iter()
            .map(|(n, _, s)| (n.to_string(), s.clone()))
            .collect(),
        logs: logs.clone(),
    };
    let (tx, events) = channel();
    let order = profiles
        .iter()
        .map(|(n, _, _)| n.to_string())
        .filter(|n| n != "spare" && n != "later")
        .collect();
    let driver = Driver::start(
        fakes,
        Accounts {
            profiles: profiles
                .iter()
                .filter(|(n, _, _)| *n != "later")
                .map(|(n, a, _)| profile(n, *a))
                .collect(),
            order,
            first: first.map(str::to_owned),
        },
        PathBuf::from("/work"),
        tx,
        Arc::new(|method: &str, _: &Value| Err(RpcError::method_not_found(method))),
        saved,
    )?;
    Ok(Run {
        driver,
        events,
        logs,
    })
}

fn quota_then(turn: Turn) -> Script {
    Script {
        turns: vec![turn],
        ..Script::default()
    }
}

/// The text of every prompt `name` received.
fn prompts(run: &Run, name: &str) -> Vec<String> {
    sent(run, name, "session/prompt")
        .iter()
        .map(|p| p["prompt"][0]["text"].as_str().unwrap().to_owned())
        .collect()
}

fn sent(run: &Run, name: &str, method: &str) -> Vec<Value> {
    run.logs
        .lock()
        .unwrap()
        .get(name)
        .into_iter()
        .flatten()
        .filter(|m| m["method"] == method)
        .map(|m| m["params"].clone())
        .collect()
}

fn events(run: &Run) -> Vec<Event> {
    run.events.try_iter().collect()
}

fn saved(profile: &str, id: &str) -> Option<Saved> {
    Some(Saved {
        profile: profile.into(),
        session_id: id.into(),
        show: false,
    })
}

#[test]
fn a_past_session_opened_again_sends_its_history_once() {
    let show = Saved {
        show: true,
        ..saved("a", "old-id").unwrap()
    };
    let mut run = start_with(&[("a", Agent::Claude, Script::default())], Some(show)).unwrap();
    let replayed = Event::Replayed(vec![chunk("replayed history")["params"]["update"].clone()]);
    assert_eq!(events(&run), [replayed]);
    run.driver.prompt("go on").unwrap();
    let after = events(&run);
    assert!(!after.iter().any(|e| matches!(e, Event::Replayed(_))));
}

#[test]
fn a_past_session_that_will_not_load_sends_no_history() {
    let show = Saved {
        show: true,
        ..saved("a", "gone").unwrap()
    };
    let script = Script {
        fail_load: true,
        ..Script::default()
    };
    let run = start_with(&[("a", Agent::Claude, script)], Some(show)).unwrap();
    assert!(!events(&run).iter().any(|e| matches!(e, Event::Replayed(_))));
}

#[test]
fn past_sessions_are_listed_page_by_page() {
    let fakes = Fakes {
        scripts: HashMap::from([("a".to_owned(), Script::default())]),
        logs: Logs::default(),
    };
    let found = acp::past::list(&fakes, &profile("a", Agent::Claude)).unwrap();
    let ids: Vec<_> = found
        .iter()
        .map(|p| (p.id.as_str(), p.title.as_str()))
        .collect();
    assert_eq!(
        ids,
        [("new", "Fix it"), ("old", "")],
        "one without id is left out"
    );
    assert_eq!(found[0].cwd, PathBuf::from("/a"));
}

#[test]
fn the_driver_says_which_session_it_is_on() {
    let run = start(&[("a", Agent::Claude, Script::default())]).unwrap();
    assert_eq!(run.driver.session(), saved("a", "s-a").unwrap());
}

#[test]
fn a_saved_session_is_picked_up_on_its_profile() {
    let mut run = start_with(
        &[
            ("a", Agent::Claude, Script::default()),
            ("b", Agent::Claude, Script::default()),
        ],
        saved("b", "old-id"),
    )
    .unwrap();
    assert_eq!(sent(&run, "b", "session/load")[0]["sessionId"], "old-id");
    assert!(sent(&run, "a", "initialize").is_empty(), "a is not started");
    assert_eq!(run.driver.session(), saved("b", "old-id").unwrap());
    run.driver.prompt("go on").unwrap();
    assert_eq!(prompts(&run, "b"), ["go on"]);
    assert!(
        !events(&run).contains(&Event::Update(chunk("replayed history"))),
        "the user saw that history before closing"
    );
}

#[test]
fn a_relay_after_a_restart_carries_what_was_said_before_it() {
    let mut run = start_with(
        &[
            ("a", Agent::Claude, quota_then(Turn::QuotaChunk)),
            ("b", Agent::Codex, Script::default()),
        ],
        saved("a", "old-id"),
    )
    .unwrap();
    run.driver.prompt("go on").unwrap();
    let handoff = &prompts(&run, "b")[0];
    assert!(handoff.contains("replayed history"), "{handoff}");
}

#[test]
fn a_saved_session_that_will_not_load_starts_afresh_and_says_so() {
    let script = Script {
        fail_load: true,
        ..Script::default()
    };
    let run = start_with(&[("a", Agent::Claude, script)], saved("a", "gone")).unwrap();
    assert_eq!(run.driver.session(), saved("a", "s-a").unwrap());
    let said = events(&run);
    assert!(
        said.iter()
            .any(|e| matches!(e, Event::Notice(n) if n.contains("previous session"))),
        "{said:?}"
    );
}

#[test]
fn a_saved_session_on_a_profile_now_gone_starts_as_usual() {
    let run = start_with(&[("a", Agent::Claude, Script::default())], saved("x", "id")).unwrap();
    assert!(sent(&run, "a", "session/load").is_empty());
    assert_eq!(run.driver.session(), saved("a", "s-a").unwrap());
    assert!(says_context_is_lost(&run));
}

#[test]
fn a_saved_session_whose_profile_is_skipped_says_it_was_lost() {
    let script = Script {
        fail_auth: true,
        ..Script::default()
    };
    let run = start_with(
        &[
            ("a", Agent::Claude, script),
            ("b", Agent::Codex, Script::default()),
        ],
        saved("a", "id"),
    )
    .unwrap();
    assert_eq!(run.driver.active(), "b");
    assert!(says_context_is_lost(&run));
}

fn says_context_is_lost(run: &Run) -> bool {
    events(run)
        .iter()
        .any(|e| matches!(e, Event::Notice(n) if n.contains("previous session")))
}

#[test]
fn sets_the_session_up_as_the_launch_asks() {
    let run = start(&[("a", Agent::Claude, Script::default())]).unwrap();
    let new = &sent(&run, "a", "session/new")[0];
    assert_eq!(new["cwd"], "/work");
    assert_eq!(new["_meta"]["from"], "a");
    assert_eq!(sent(&run, "a", "authenticate")[0]["methodId"], "login");
    let init = &sent(&run, "a", "initialize")[0];
    assert_eq!(init["clientCapabilities"]["terminal"], false);
}

#[test]
fn a_launch_with_a_mode_sets_it_on_the_new_session() {
    let script = Script {
        mode: Some("default".into()),
        ..Script::default()
    };
    let run = start(&[("claude", Agent::Claude, script)]).unwrap();
    assert_eq!(
        sent(&run, "claude", "session/set_mode"),
        vec![json!({"sessionId": "s-claude", "modeId": "default"})]
    );
}

#[test]
fn without_a_mode_the_agent_keeps_its_own() {
    let run = start(&[("claude", Agent::Claude, Script::default())]).unwrap();
    assert!(sent(&run, "claude", "session/set_mode").is_empty());
}

#[test]
fn prompts_go_to_the_first_profile() {
    let mut run = start(&[("a", Agent::Claude, Script::default())]).unwrap();
    let result = run.driver.prompt("hello").unwrap();
    assert_eq!(result["stopReason"], "end_turn");
    assert_eq!(prompts(&run, "a"), ["hello"]);
    assert!(events(&run).contains(&Event::Update(chunk("reply from a"))));
}

#[test]
fn a_usage_limit_hands_the_session_to_the_next_agent() {
    let mut run = start(&[
        ("a", Agent::Claude, quota_then(Turn::QuotaChunk)),
        ("b", Agent::Codex, Script::default()),
    ])
    .unwrap();
    run.driver.prompt("fix the login bug").unwrap();

    assert_eq!(run.driver.active(), "b");
    let handoff = &prompts(&run, "b")[0];
    assert!(handoff.starts_with("## Handoff"), "{handoff}");
    assert_eq!(handoff.matches("fix the login bug").count(), 1, "{handoff}");
    assert!(!handoff.contains("hit your limit"), "{handoff}");
    assert!(handoff.contains("ran out of quota"), "{handoff}");
    let seen = events(&run);
    assert!(seen.contains(&Event::Relay {
        from: "a".into(),
        to: "b".into(),
        why: Why::OutOfQuota,
    }));
    assert!(seen.contains(&Event::Update(chunk("reply from b"))));
}

#[test]
fn a_quota_error_hands_over_too() {
    let mut run = start(&[
        ("a", Agent::Codex, quota_then(Turn::QuotaError)),
        ("b", Agent::Grok, Script::default()),
    ])
    .unwrap();
    assert_eq!(run.driver.prompt("hi").unwrap()["stopReason"], "end_turn");
    assert_eq!(run.driver.active(), "b");
}

#[test]
fn the_same_agent_on_another_account_resumes_the_conversation() {
    let mut run = start(&[
        ("claude-1", Agent::Claude, quota_then(Turn::QuotaChunk)),
        ("claude-2", Agent::Claude, Script::default()),
    ])
    .unwrap();
    run.driver.prompt("fix the login bug").unwrap();

    assert_eq!(
        sent(&run, "claude-2", "session/load")[0]["sessionId"],
        "s-claude-1"
    );
    assert_eq!(prompts(&run, "claude-2"), ["fix the login bug"]);
    assert!(
        !events(&run).contains(&Event::Update(chunk("replayed history"))),
        "a resumed history is not shown again"
    );
}

#[test]
fn a_failed_resume_falls_back_to_the_handoff() {
    let mut run = start(&[
        ("claude-1", Agent::Claude, quota_then(Turn::QuotaChunk)),
        (
            "claude-2",
            Agent::Claude,
            Script {
                fail_load: true,
                ..Script::default()
            },
        ),
    ])
    .unwrap();
    run.driver.prompt("fix it").unwrap();
    assert!(prompts(&run, "claude-2")[0].starts_with("## Handoff"));
}

#[test]
fn a_profile_that_cannot_log_in_is_skipped() {
    let mut run = start(&[
        ("a", Agent::Claude, quota_then(Turn::QuotaChunk)),
        (
            "b",
            Agent::Codex,
            Script {
                fail_auth: true,
                ..Script::default()
            },
        ),
        ("c", Agent::Claude, quota_then(Turn::NoLogin)),
        ("d", Agent::Grok, Script::default()),
    ])
    .unwrap();
    run.driver.prompt("hi").unwrap();

    assert_eq!(run.driver.active(), "d");
    let seen = events(&run);
    let relays: Vec<(String, Why)> = seen
        .iter()
        .filter_map(|e| match e {
            Event::Relay { from, why, .. } => Some((from.clone(), *why)),
            _ => None,
        })
        .collect();
    assert_eq!(
        relays,
        [("a".into(), Why::OutOfQuota), ("c".into(), Why::Failed)],
        "c is not said to be out of quota"
    );
    let skipped: Vec<String> = seen
        .into_iter()
        .filter_map(|e| match e {
            Event::Skipped { profile, .. } => Some(profile),
            _ => None,
        })
        .collect();
    assert_eq!(skipped, ["b", "c"]);
}

#[test]
fn when_every_profile_is_out_the_error_says_so() {
    let mut run = start(&[
        ("a", Agent::Claude, quota_then(Turn::QuotaChunk)),
        ("b", Agent::Codex, quota_then(Turn::QuotaError)),
    ])
    .unwrap();
    assert!(matches!(
        run.driver.prompt("hi"),
        Err(DriveError::Exhausted)
    ));
}

#[test]
fn a_lost_login_hands_over_and_says_why() {
    let mut run = start(&[
        ("a", Agent::Claude, quota_then(Turn::NoLogin)),
        ("b", Agent::Codex, Script::default()),
    ])
    .unwrap();
    run.driver.prompt("fix the login bug").unwrap();

    assert_eq!(run.driver.active(), "b");
    let handoff = &prompts(&run, "b")[0];
    assert!(handoff.contains("lost its login"), "{handoff}");
    assert!(!handoff.contains("quota"), "{handoff}");
    assert!(events(&run).contains(&Event::Relay {
        from: "a".into(),
        to: "b".into(),
        why: Why::NoLogin,
    }));
}

#[test]
fn other_errors_are_returned_without_a_relay() {
    let mut run = start(&[
        ("a", Agent::Claude, quota_then(Turn::Broken)),
        ("b", Agent::Codex, Script::default()),
    ])
    .unwrap();
    assert!(matches!(run.driver.prompt("hi"), Err(DriveError::Rpc(_))));
    assert_eq!(run.driver.active(), "a");
}

#[test]
fn switching_by_hand_carries_the_conversation_over() {
    let mut run = start(&[
        ("a", Agent::Claude, Script::default()),
        ("b", Agent::Codex, Script::default()),
    ])
    .unwrap();
    run.driver.prompt("remember the word kiwi").unwrap();
    run.driver.switch("b").unwrap();
    run.driver.prompt("which word?").unwrap();

    assert_eq!(run.driver.active(), "b");
    let first = &prompts(&run, "b")[0];
    assert!(first.starts_with("## Handoff"), "{first}");
    assert!(first.contains("at the user's request"), "{first}");
    assert!(!first.contains("quota"), "{first}");
    assert!(
        first.contains("remember the word kiwi") && first.contains("which word?"),
        "{first}"
    );
    assert!(first.contains("reply from a"), "{first}");
}

#[test]
fn switching_to_another_account_of_the_same_agent_resumes() {
    let mut run = start(&[
        ("claude-1", Agent::Claude, Script::default()),
        ("claude-2", Agent::Claude, Script::default()),
    ])
    .unwrap();
    run.driver.prompt("hello").unwrap();
    run.driver.switch("claude-2").unwrap();
    run.driver.prompt("again").unwrap();
    assert_eq!(prompts(&run, "claude-2"), ["again"]);
}

#[test]
fn a_profile_outside_the_relay_order_is_only_used_when_asked_for() {
    let mut run = start(&[
        ("spare", Agent::Grok, Script::default()),
        ("a", Agent::Claude, quota_then(Turn::QuotaChunk)),
    ])
    .unwrap();
    assert_eq!(run.driver.active(), "a");
    assert!(matches!(
        run.driver.prompt("hi"),
        Err(DriveError::Exhausted)
    ));
    run.driver.switch("spare").unwrap();
    assert_eq!(run.driver.active(), "spare");
}

#[test]
fn the_account_to_start_on_does_not_join_the_relay_order() {
    let accounts = [
        ("spare", Agent::Grok, Script::default()),
        ("a", Agent::Claude, quota_then(Turn::QuotaChunk)),
    ];
    let run = start_on(Some("spare"), &accounts, None).unwrap();
    assert_eq!(run.driver.active(), "spare");

    let mut run = start_on(Some("spare"), &accounts, saved("a", "id")).unwrap();
    assert_eq!(run.driver.active(), "a", "the saved session leads");
    assert!(matches!(
        run.driver.prompt("hi"),
        Err(DriveError::Exhausted)
    ));
}

#[test]
fn an_account_added_while_it_runs_can_be_switched_to() {
    let mut run = start(&[
        ("a", Agent::Claude, Script::default()),
        ("later", Agent::Claude, Script::default()),
    ])
    .unwrap();
    assert!(run.driver.switch("later").is_err());
    run.driver.know(profile("later", Agent::Claude));
    run.driver.switch("later").unwrap();
    assert_eq!(run.driver.active(), "later");
    assert_eq!(sent(&run, "later", "session/load")[0]["sessionId"], "s-a");
}

#[test]
fn switching_to_an_unknown_profile_keeps_the_session() {
    let mut run = start(&[("a", Agent::Claude, Script::default())]).unwrap();
    assert!(run.driver.switch("nope").is_err());
    assert_eq!(run.driver.active(), "a");
}

#[test]
fn limit_words_inside_a_reply_are_not_a_usage_limit() {
    let mut run = start(&[
        ("a", Agent::Claude, quota_then(Turn::LimitWordsMidReply)),
        ("b", Agent::Codex, Script::default()),
    ])
    .unwrap();
    run.driver.prompt("how do I rate limit nginx?").unwrap();
    assert_eq!(run.driver.active(), "a");
}

#[test]
fn a_session_without_an_id_does_not_start() {
    let run = start(&[(
        "a",
        Agent::Claude,
        Script {
            no_session_id: true,
            ..Script::default()
        },
    )]);
    assert!(matches!(run, Err(DriveError::Exhausted)));
}

#[test]
fn switching_to_the_active_profile_changes_nothing() {
    let mut run = start(&[("a", Agent::Claude, Script::default())]).unwrap();
    run.driver.switch("a").unwrap();
    assert_eq!(sent(&run, "a", "initialize").len(), 1);
}

#[test]
fn the_handoff_names_the_profile_that_ran_out() {
    let mut run = start(&[
        ("a", Agent::Claude, quota_then(Turn::QuotaChunk)),
        ("b", Agent::Codex, quota_then(Turn::NoLogin)),
        ("c", Agent::Grok, Script::default()),
    ])
    .unwrap();
    run.driver.prompt("hi").unwrap();
    let handoff = &prompts(&run, "c")[0];
    assert!(handoff.contains("from a,"), "{handoff}");
}

#[test]
fn a_permission_reply_selects_the_choice_or_cancels() {
    assert_eq!(
        acp::driver::permission_reply(Some("allow")),
        serde_json::json!({"outcome": {"outcome": "selected", "optionId": "allow"}})
    );
    assert_eq!(
        acp::driver::permission_reply(None),
        serde_json::json!({"outcome": {"outcome": "cancelled"}})
    );
}
