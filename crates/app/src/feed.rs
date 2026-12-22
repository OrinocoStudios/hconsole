//! What the agent panel shows: the user's prompts, the agent's replies,
//! its tool calls and notices about relays, built from driver events.

use crate::shortcuts::keys;
use acp::driver::Event;
use acp::team::TeamEvent;
use config::lang::tr;
use config::say;
use harness::handoff::last_request;
use harness::relay::Why;
use iced::widget::markdown;
use serde_json::Value;

#[derive(Debug, PartialEq)]
pub enum Entry {
    User(String),
    Agent(Reply),
    Tool {
        id: String,
        title: String,
        status: String,
    },
    /// Another agent, on its own account, working for this one.
    Helper(Helper),
    Notice(String),
}

#[derive(Debug, PartialEq)]
pub struct Helper {
    /// Its number in this run; 0 once it belongs to an earlier one.
    pub id: u64,
    pub to: String,
    pub task: String,
    pub state: HelperState,
    /// The whole task and reply show, not just a line of each.
    pub open: bool,
}

#[derive(Debug, PartialEq)]
pub enum HelperState {
    /// What it is doing now.
    Working(String),
    Done(Reply),
    Failed(String),
}

/// An agent reply: its text, and the same text parsed as markdown as it
/// streams in, so drawing it does not parse it again every frame.
#[derive(Debug, Default)]
pub struct Reply {
    pub text: String,
    markdown: markdown::Content,
}

impl Reply {
    pub fn push_str(&mut self, chunk: &str) {
        self.text.push_str(chunk);
        self.markdown.push_str(chunk);
    }

    pub fn items(&self) -> &[markdown::Item] {
        self.markdown.items()
    }
}

impl From<&str> for Reply {
    fn from(text: &str) -> Self {
        let mut reply = Reply::default();
        reply.push_str(text);
        reply
    }
}

impl PartialEq for Reply {
    fn eq(&self, other: &Self) -> bool {
        self.text == other.text
    }
}

/// The status of a tool no agent runs any more.
pub fn settled(status: String) -> String {
    match status.as_str() {
        "completed" | "failed" => status,
        _ => "interrumpida".into(),
    }
}

/// Whether a replayed session worked on an SSH host, through our remote
/// tools: by their titles, as each agent writes them.
pub fn worked_remotely(updates: &[Value]) -> bool {
    updates.iter().any(|u| {
        let title = u["title"].as_str().unwrap_or_default();
        title.starts_with("remote: ") || title.starts_with("mcp__remote__")
    })
}

/// Entries of a past session shown when it opens again.
const HISTORY: usize = 200;

#[derive(Debug, Default)]
pub struct Feed {
    pub entries: Vec<Entry>,
}

impl Feed {
    pub fn user(&mut self, text: &str) {
        self.entries.push(Entry::User(text.into()));
    }

    pub fn notice(&mut self, text: impl Into<String>) {
        self.entries.push(Entry::Notice(keys(&text.into())));
    }

    /// Follows a helper, on the entry it was given.
    pub fn team(&mut self, event: TeamEvent) {
        let (id, state) = match event {
            TeamEvent::Asked { id, to, task, .. } => {
                return self.entries.push(Entry::Helper(Helper {
                    id,
                    to,
                    task,
                    state: HelperState::Working(String::new()),
                    open: false,
                }));
            }
            TeamEvent::Step { id, what } => (id, HelperState::Working(what)),
            TeamEvent::Done { id, outcome } => (
                id,
                match outcome {
                    Ok(reply) => HelperState::Done(reply.as_str().into()),
                    Err(why) => HelperState::Failed(why),
                },
            ),
        };
        let helper = self.entries.iter_mut().rev().find_map(|e| match e {
            Entry::Helper(helper) if helper.id == id => Some(helper),
            _ => None,
        });
        if let Some(helper) = helper {
            helper.state = state;
        }
    }

    /// Marks the helpers still at work as cut short: nobody follows them.
    pub fn leave_helpers(&mut self) {
        for entry in &mut self.entries {
            if let Entry::Helper(helper) = entry
                && matches!(helper.state, HelperState::Working(_))
            {
                helper.state = HelperState::Failed("interrumpido".into());
            }
        }
    }

    pub fn apply(&mut self, event: &Event) {
        match event {
            Event::Update(message) => self.update(&message["params"]["update"]),
            Event::Replayed(updates) => self.replay(updates),
            Event::Relay { from, to, why } => self.notice(match why {
                Why::OutOfQuota => say!("{from} out of quota → {to}", "{from} sin cuota → {to}"),
                Why::NoLogin => say!("{from} signed out → {to}", "{from} sin login → {to}"),
                Why::Asked | Why::Failed => format!("{from} → {to}"),
            }),
            Event::Notice(text) => self.notice(text.clone()),
            Event::Skipped { profile, reason } => {
                self.notice(format!("{profile} skipped: {reason}"))
            }
        }
    }

    /// The end of a past session, from the updates its agent replayed.
    fn replay(&mut self, updates: &[Value]) {
        let mut past = Feed::default();
        for update in updates {
            if update["sessionUpdate"] == "user_message_chunk" {
                let text = update["content"]["text"].as_str().unwrap_or_default();
                if let Some(request) = last_request(text) {
                    past.notice(tr("handoff from another agent", "relevo desde otro agente"));
                    past.user(request);
                    continue;
                }
                match past.entries.last_mut() {
                    // One message can come in parts.
                    Some(Entry::User(said)) => *said = format!("{said}\n{text}"),
                    _ => past.user(text),
                }
            } else {
                past.update(update);
            }
        }
        let earlier = past.entries.len().saturating_sub(HISTORY);
        if earlier > 0 {
            self.notice(say!(
                "{earlier} earlier entries not shown",
                "{earlier} entradas anteriores no se muestran"
            ));
        }
        self.entries
            .extend(past.entries.into_iter().skip(earlier).map(|e| match e {
                Entry::Tool { id, title, status } => Entry::Tool {
                    id,
                    title,
                    status: settled(status),
                },
                entry => entry,
            }));
    }

    fn update(&mut self, update: &Value) {
        let text = |key: &str| update[key].as_str().unwrap_or_default().to_owned();
        match update["sessionUpdate"].as_str() {
            Some("agent_message_chunk") => {
                let chunk = update["content"]["text"].as_str().unwrap_or_default();
                match self.entries.last_mut() {
                    Some(Entry::Agent(reply)) => reply.push_str(chunk),
                    _ => self.entries.push(Entry::Agent(chunk.into())),
                }
            }
            // An update may come for a call never announced: ACP allows it.
            Some("tool_call" | "tool_call_update") => {
                let id = text("toolCallId");
                let known = self.entries.iter_mut().rev().find_map(|e| match e {
                    Entry::Tool {
                        id: tool,
                        title,
                        status,
                    } if *tool == id => Some((title, status)),
                    _ => None,
                });
                match known {
                    Some((title, status)) => {
                        if let Some(new) = update["title"].as_str() {
                            *title = new.into();
                        }
                        if let Some(new) = update["status"].as_str() {
                            *status = new.into();
                        }
                    }
                    None => self.entries.push(Entry::Tool {
                        id,
                        title: text("title"),
                        status: text("status"),
                    }),
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn update(update: Value) -> Event {
        Event::Update(
            json!({"method": "session/update", "params": {"sessionId": "s", "update": update}}),
        )
    }

    fn chunk(text: &str) -> Event {
        update(
            json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}}),
        )
    }

    #[test]
    fn a_helper_is_one_entry_from_the_task_to_the_reply() {
        let mut feed = Feed::default();
        for (id, to) in [(1, "codex"), (2, "claude-2")] {
            feed.team(TeamEvent::Asked {
                id,
                to: to.into(),
                task: "revisa".into(),
                stop: Default::default(),
            });
        }
        feed.team(TeamEvent::Step {
            id: 2,
            what: "Read a.rs".into(),
        });
        feed.team(TeamEvent::Done {
            id: 1,
            outcome: Ok("bien".into()),
        });
        let states: Vec<_> = feed
            .entries
            .iter()
            .map(|e| match e {
                Entry::Helper(h) => &h.state,
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(states[0], &HelperState::Done("bien".into()));
        assert_eq!(states[1], &HelperState::Working("Read a.rs".into()));
    }

    #[test]
    fn a_streamed_reply_parses_its_markdown_as_it_grows() {
        let mut feed = Feed::default();
        for part in ["Uno.\n", "\nDos **neg", "rita**.\n\n- a\n- b"] {
            feed.apply(&chunk(part));
        }
        let Entry::Agent(reply) = &feed.entries[0] else {
            panic!("not a reply: {:?}", feed.entries[0]);
        };
        let whole = iced::widget::markdown::Content::parse(&reply.text);
        assert_eq!(reply.text, "Uno.\n\nDos **negrita**.\n\n- a\n- b");
        assert_eq!(reply.items().len(), whole.items().len());
        assert_eq!(reply.items().len(), 3);
    }

    #[test]
    fn streamed_chunks_join_into_one_reply_per_turn() {
        let mut feed = Feed::default();
        feed.user("hi");
        feed.apply(&chunk("Hel"));
        feed.apply(&chunk("lo."));
        feed.user("again");
        feed.apply(&chunk("Yes."));
        assert_eq!(
            feed.entries,
            [
                Entry::User("hi".into()),
                Entry::Agent("Hello.".into()),
                Entry::User("again".into()),
                Entry::Agent("Yes.".into()),
            ]
        );
    }

    #[test]
    fn a_tool_call_is_updated_in_place() {
        let mut feed = Feed::default();
        feed.apply(&update(json!({"sessionUpdate": "tool_call", "toolCallId": "t1", "title": "remote: read_file", "status": "pending"})));
        feed.apply(&chunk("Reading."));
        feed.apply(&update(
            json!({"sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed"}),
        ));
        assert_eq!(
            feed.entries,
            [
                Entry::Tool {
                    id: "t1".into(),
                    title: "remote: read_file".into(),
                    status: "completed".into()
                },
                Entry::Agent("Reading.".into()),
            ]
        );
    }

    #[test]
    fn text_after_a_tool_call_starts_a_new_reply() {
        let mut feed = Feed::default();
        feed.apply(&chunk("First."));
        feed.apply(&update(json!({"sessionUpdate": "tool_call", "toolCallId": "t1", "title": "ls", "status": "pending"})));
        feed.apply(&chunk("Then."));
        assert_eq!(feed.entries.len(), 3);
        assert_eq!(feed.entries[2], Entry::Agent("Then.".into()));
    }

    #[test]
    fn an_update_for_an_unseen_tool_call_adds_it() {
        let mut feed = Feed::default();
        feed.apply(&update(json!({"sessionUpdate": "tool_call_update", "toolCallId": "t9", "title": "ls", "status": "completed"})));
        assert_eq!(
            feed.entries,
            [Entry::Tool {
                id: "t9".into(),
                title: "ls".into(),
                status: "completed".into()
            }]
        );
    }

    #[test]
    fn relays_and_skips_become_notices() {
        let mut feed = Feed::default();
        feed.apply(&Event::Relay {
            from: "claude".into(),
            to: "codex".into(),
            why: Why::OutOfQuota,
        });
        feed.apply(&Event::Relay {
            from: "codex".into(),
            to: "claude".into(),
            why: Why::Asked,
        });
        feed.apply(&Event::Skipped {
            profile: "grok".into(),
            reason: "no login".into(),
        });
        assert_eq!(
            feed.entries,
            [
                Entry::Notice("claude out of quota → codex".into()),
                Entry::Notice("codex → claude".into()),
                Entry::Notice("grok skipped: no login".into()),
            ]
        );
    }

    #[test]
    fn a_replayed_session_shows_its_end_with_no_tool_running() {
        let said = |kind: &str, text: &str| json!({"sessionUpdate": kind, "content": {"type": "text", "text": text}});
        let mut updates = vec![
            said("user_message_chunk", "arregla"),
            said("user_message_chunk", "esto"),
            json!({"sessionUpdate": "tool_call", "toolCallId": "1", "title": "ls", "status": "pending"}),
            said("agent_message_chunk", "Hecho"),
            said("agent_message_chunk", "."),
        ];
        assert!(!worked_remotely(&updates));
        assert!(worked_remotely(&[
            json!({"sessionUpdate": "tool_call", "title": "remote: run_command"})
        ]));
        let mut feed = Feed::default();
        feed.apply(&Event::Replayed(updates.clone()));
        assert_eq!(
            feed.entries,
            [
                Entry::User("arregla\nesto".into()),
                Entry::Tool {
                    id: "1".into(),
                    title: "ls".into(),
                    status: "interrumpida".into(),
                },
                Entry::Agent("Hecho.".into()),
            ]
        );
        for n in 0..HISTORY {
            updates.push(said(
                ["user_message_chunk", "agent_message_chunk"][n % 2],
                "x",
            ));
        }
        let mut feed = Feed::default();
        feed.apply(&Event::Replayed(updates));
        assert_eq!(feed.entries.len(), HISTORY + 1);
        assert_eq!(
            feed.entries[0],
            Entry::Notice("3 earlier entries not shown".into())
        );
    }

    #[test]
    fn other_updates_are_ignored() {
        let mut feed = Feed::default();
        feed.apply(&update(
            json!({"sessionUpdate": "available_commands_update", "availableCommands": []}),
        ));
        feed.apply(&update(json!({"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": "hmm"}})));
        assert!(feed.entries.is_empty());
    }
}
