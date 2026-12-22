//! The harness's own record of a session, agent-neutral, and the handoff text
//! that lets another agent pick the work up when the active one leaves (out
//! of quota, logged out, or the user's choice): the last turns as they were, earlier requests in brief, and the
//! files touched. The files themselves stay in the workspace.

use std::collections::BTreeSet;
use std::fmt::Write;
use std::path::{Path, PathBuf};

use crate::relay::Why;
use crate::text::cap;

/// How every handoff starts: [`last_request`] knows one by it.
const OPENING: &str = "## Handoff\nYou are taking over this session from ";
/// Turns kept word for word in a handoff; earlier ones are summarised.
const RECENT_TURNS: usize = 6;
/// Longest text kept for one of the last turns.
const MAX_TURN: usize = 2000;
/// Earlier requests listed, the latest ones, and the text kept of each.
const EARLIER_REQUESTS: usize = 20;
const MAX_REQUEST: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    User,
    Agent,
}

#[derive(Debug, Default)]
pub struct Transcript {
    turns: Vec<(Role, String)>,
    files: BTreeSet<PathBuf>,
}

impl Transcript {
    pub fn user(&mut self, text: &str) {
        self.turns.push((Role::User, cap(text, MAX_TURN)));
    }

    /// Adds streamed agent text to the agent's current turn.
    pub fn agent_chunk(&mut self, text: &str) {
        match self.turns.last_mut() {
            // A handoff keeps MAX_TURN chars of a turn; hold no more than
            // that many in the widest UTF-8.
            Some((Role::Agent, turn)) if turn.len() < MAX_TURN * 4 => turn.push_str(text),
            Some((Role::Agent, _)) => {}
            _ => self.turns.push((Role::Agent, text.to_owned())),
        }
    }

    /// Records a file a tool call read or changed.
    pub fn touch(&mut self, path: &Path) {
        if !self.files.contains(path) {
            self.files.insert(path.to_owned());
        }
    }

    /// Text for the first prompt of the agent taking over from `from`.
    pub fn handoff(&self, from: &str, why: Why) -> String {
        let mut text = format!(
            "{OPENING}{from}{}. \
             Carry on with the work; the workspace is as it was left.",
            why.handoff_words()
        );
        let (earlier, recent) = self
            .turns
            .split_at(self.turns.len().saturating_sub(RECENT_TURNS));
        let requests: Vec<&str> = earlier
            .iter()
            .filter(|(role, _)| *role == Role::User)
            .map(|(_, turn)| turn.as_str())
            .collect();
        if !requests.is_empty() {
            text.push_str("\n\n### Earlier requests");
            for turn in &requests[requests.len().saturating_sub(EARLIER_REQUESTS)..] {
                let _ = write!(text, "\n- {}", cap(turn, MAX_REQUEST));
            }
        }
        if !recent.is_empty() {
            text.push_str("\n\n### Last turns");
            for (role, turn) in recent {
                let who = if *role == Role::User { "User" } else { "Agent" };
                let _ = write!(text, "\n\n{who}: {}", cap(turn, MAX_TURN));
            }
        }
        if !self.files.is_empty() {
            text.push_str("\n\n### Files touched");
            for file in &self.files {
                let _ = write!(text, "\n- {}", file.display());
            }
        }
        text
    }
}

/// The user's request inside a handoff prompt, to show that instead of the
/// whole; `None` for any other text.
pub fn last_request(prompt: &str) -> Option<&str> {
    let (_, last) = prompt.strip_prefix(OPENING)?.rsplit_once("\n\nUser: ")?;
    let end = [
        "\n\n### Files touched\n",
        "\n\nReply to the user's last request.",
    ]
    .iter()
    .filter_map(|after| last.find(after))
    .min();
    Some(&last[..end.unwrap_or(last.len())])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_handoff_gives_back_the_request_it_carries() {
        let mut t = Transcript::default();
        t.user("Fix the login bug");
        t.agent_chunk("Done");
        t.user("Now the\n\nlogout");
        let end = "\n\nReply to the user's last request.";
        let text = t.handoff("claude", Why::Asked) + end;
        assert_eq!(last_request(&text), Some("Now the\n\nlogout"));
        t.touch(Path::new("src/a.rs"));
        let text = t.handoff("claude", Why::Asked) + end;
        assert_eq!(last_request(&text), Some("Now the\n\nlogout"));
        assert_eq!(last_request("User: hi"), None);
    }

    #[test]
    fn hands_over_turns_and_touched_files() {
        let mut t = Transcript::default();
        t.user("Fix the login bug");
        t.agent_chunk("Looking");
        t.agent_chunk(" at auth.rs");
        t.touch(Path::new("src/b.rs"));
        t.touch(Path::new("src/a.rs"));
        t.touch(Path::new("src/a.rs"));

        let text = t.handoff("claude", Why::OutOfQuota);
        assert!(text.starts_with("## Handoff"));
        assert!(text.contains("claude"));
        assert!(text.contains("User: Fix the login bug"));
        assert!(text.contains("Agent: Looking at auth.rs"));
        let files = text.find("src/a.rs").unwrap();
        assert!(files < text.find("src/b.rs").unwrap());
        assert_eq!(text.matches("src/a.rs").count(), 1);
    }

    #[test]
    fn keeps_recent_turns_whole_and_only_earlier_requests() {
        let mut t = Transcript::default();
        for i in 0..10 {
            t.user(&format!("request {i}"));
            t.agent_chunk(&format!("reply {i}"));
        }
        let text = t.handoff("codex", Why::OutOfQuota);
        assert!(text.contains("- request 0"));
        assert!(!text.contains("reply 0"));
        assert!(text.contains("User: request 7"));
        assert!(text.contains("Agent: reply 9"));
        assert!(!text.contains("User: request 6"));
    }

    #[test]
    fn keeps_the_earlier_requests_list_short() {
        let mut t = Transcript::default();
        for i in 0..100 {
            t.user(&format!("request {i} {}", "y".repeat(500)));
            t.agent_chunk("ok");
        }
        let text = t.handoff("claude", Why::OutOfQuota);
        assert!(!text.contains("- request 0 "));
        assert!(text.contains("- request 96 "));
        assert!(text.chars().count() < 12_000, "{}", text.chars().count());
    }

    #[test]
    fn holds_no_more_of_a_turn_than_a_handoff_uses() {
        let mut t = Transcript::default();
        t.user(&"u".repeat(MAX_TURN * 10));
        for _ in 0..1000 {
            t.agent_chunk(&"a".repeat(100));
        }
        assert!(
            t.turns
                .iter()
                .all(|(_, turn)| turn.len() <= MAX_TURN * 4 + 100)
        );
    }

    #[test]
    fn caps_long_turns() {
        let mut t = Transcript::default();
        t.user(&"x".repeat(MAX_TURN * 2));
        let text = t.handoff("grok", Why::OutOfQuota);
        assert!(text.contains(&format!("{}…", "x".repeat(MAX_TURN))));
        assert!(!text.contains(&"x".repeat(MAX_TURN + 1)));
    }
}
