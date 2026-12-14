//! When to hand a session to the next profile: the active agent reports it is
//! out of quota, and the user's relay order says who takes over.

use std::collections::HashSet;

use serde_json::Value;

/// Error codes the adapters use for an exhausted quota or plan limit.
const CODES: [&str; 4] = [
    "quota_exhausted",
    "rate_limited",
    "rate_limit_error",
    "insufficient_quota",
];

/// How the CLIs word it in plain text (Claude's synthetic usage-limit
/// messages, Grok's errors); matched at the start of a text, so an agent
/// merely talking about limits is not taken for one. See
/// `specs/acp-matrix.md`.
const OPENINGS: [&str; 6] = [
    "you've hit your",
    "you've reached your",
    "you're out of usage",
    "you're out of extra usage",
    "your org is out of usage",
    "usage limit",
];

/// Whether a JSON-RPC message from the agent says it is out of quota or
/// hit a plan limit. Only where the adapters report it is looked at: the
/// error of a response, the `_meta` of a prompt result or session update,
/// and the opening of the agent's own text. Rate limits count: on a
/// subscription they last hours. Overloads and other errors do not.
pub fn is_quota_signal(message: &Value) -> bool {
    let update = &message["params"]["update"];
    if update["sessionUpdate"] == "agent_message_chunk" {
        return update["content"]["text"]
            .as_str()
            .is_some_and(opens_with_limit);
    }
    [
        &message["error"],
        &message["result"]["_meta"],
        &update["_meta"],
    ]
    .into_iter()
    .any(carries_quota_code)
}

fn carries_quota_code(value: &Value) -> bool {
    match value {
        Value::String(text) => {
            (text.len() <= 256 && CODES.iter().any(|code| text.contains(code)))
                || opens_with_limit(text)
        }
        Value::Array(items) => items.iter().any(carries_quota_code),
        Value::Object(fields) => fields.values().any(carries_quota_code),
        _ => false,
    }
}

fn opens_with_limit(text: &str) -> bool {
    let text = text.trim_start();
    OPENINGS.iter().any(|opening| {
        text.get(..opening.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(opening))
    })
}

/// The profile after `current` in `order`, wrapping round and skipping the
/// exhausted ones; `None` when every profile is exhausted.
pub fn next_profile<'a>(
    order: &'a [String],
    current: &str,
    exhausted: &HashSet<String>,
) -> Option<&'a str> {
    let start = order.iter().position(|p| p == current).map_or(0, |i| i + 1);
    (0..order.len())
        .map(|k| order[(start + k) % order.len()].as_str())
        .find(|p| *p != current && !exhausted.contains(*p))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn chunk(text: &str) -> Value {
        json!({"method": "session/update", "params": {"update": {
            "sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}}}})
    }

    #[test]
    fn recognises_quota_signals_from_each_agent() {
        let failure = |kind| json!({"params": {"update": {"_meta": {"failure": {"kind": kind}}}}});
        assert!(is_quota_signal(&failure("quota_exhausted")));
        assert!(is_quota_signal(&failure("rate_limited")));
        assert!(is_quota_signal(
            &json!({"error": {"code": -32000, "data": {"type": "insufficient_quota"}}})
        ));
        assert!(is_quota_signal(
            &json!({"error": {"message": "rate_limit_error: slow down"}})
        ));
        assert!(is_quota_signal(
            &json!({"error": {"message": "Usage limit reached for grok-4.5"}})
        ));
        assert!(is_quota_signal(&chunk(
            "You've hit your limit · resets 3pm"
        )));
    }

    #[test]
    fn ignores_passing_and_unrelated_failures() {
        assert!(!is_quota_signal(
            &json!({"error": {"data": {"kind": "overloaded"}}})
        ));
        assert!(!is_quota_signal(
            &json!({"error": {"code": -32000, "message": "Authentication required"}})
        ));
        assert!(!is_quota_signal(&chunk(
            "Let's raise the rate limit in nginx."
        )));
        assert!(!is_quota_signal(&chunk(
            "The adapter maps 429 to rate_limited."
        )));
        let tool_output = json!({"params": {"update": {"sessionUpdate": "tool_call_update",
            "content": [{"content": {"text": "const CODES = [\"quota_exhausted\"];"}}]}}});
        assert!(
            !is_quota_signal(&tool_output),
            "file contents are not the agent's state"
        );
    }

    #[test]
    fn picks_the_next_profile_that_still_has_quota() {
        let order: Vec<String> = ["a", "b", "c"].map(String::from).to_vec();
        let none = HashSet::new();
        let b_out: HashSet<String> = ["b".to_owned()].into();
        let all_out: HashSet<String> = order.iter().cloned().collect();
        assert_eq!(next_profile(&order, "a", &none), Some("b"));
        assert_eq!(next_profile(&order, "a", &b_out), Some("c"));
        assert_eq!(next_profile(&order, "c", &none), Some("a"));
        assert_eq!(next_profile(&order, "zzz", &none), Some("a"));
        assert_eq!(next_profile(&order, "a", &all_out), None);
    }
}
