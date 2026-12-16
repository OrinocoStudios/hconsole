//! When to hand a session to the next profile: the active agent reports it is
//! out of quota or has lost its login, and the user's relay order says who
//! takes over.

use std::collections::HashSet;

use serde_json::Value;

/// Why a session left a profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    OutOfQuota,
    NoLogin,
    /// The user moved it.
    Asked,
    /// It failed as it took over (its own reason was shown when skipped).
    Failed,
}

impl Why {
    /// How the handoff tells the next agent, after the profile's name.
    pub fn handoff_words(self) -> &'static str {
        match self {
            Why::OutOfQuota => ", which ran out of quota",
            Why::NoLogin => ", which lost its login",
            Why::Asked => ", at the user's request",
            Why::Failed => ", which failed as it took over",
        }
    }
}

/// What an agent says when it stops for one reason: codes in its errors and
/// metadata, and how its own text opens (matched at the start, so an agent
/// merely talking about limits is not taken for one). See
/// `specs/acp-matrix.md`.
struct Signs {
    codes: &'static [&'static str],
    openings: &'static [&'static str],
}

/// An exhausted quota or plan limit. Rate limits count: on a subscription
/// they last hours. Overloads and other errors do not.
const QUOTA: Signs = Signs {
    codes: &[
        "quota_exhausted",
        "rate_limited",
        "rate_limit_error",
        "insufficient_quota",
    ],
    openings: &[
        "you've hit your",
        "you've reached your",
        "you're out of usage",
        "you're out of extra usage",
        "your org is out of usage",
        "usage limit",
    ],
};

/// A login that is missing, expired or revoked.
const LOGIN: Signs = Signs {
    codes: &["auth_required", "unauthorized"],
    // Claude's own synthetic texts, whole enough not to open a normal reply.
    openings: &[
        "invalid api key · please run /login",
        "please run /login",
        "oauth token has expired",
    ],
};

/// ACP's `authRequired` error code.
const AUTH_REQUIRED: i64 = -32000;

/// Whether a JSON-RPC message from the agent says it stopped for want of
/// quota or of a login, and which; quota wins when both show. Only where the
/// adapters report it is looked at: the error of a response, the `_meta` of
/// a prompt result or session update, and the opening of the agent's text.
/// A tool update's `_meta` carries the tool's output, not the agent's state.
pub fn stop_signal(message: &Value) -> Option<Why> {
    let update = &message["params"]["update"];
    let kind = update["sessionUpdate"].as_str().unwrap_or_default();
    let update_meta = match kind {
        "tool_call" | "tool_call_update" => &Value::Null,
        _ => &update["_meta"],
    };
    let shows = |signs: &Signs| {
        if kind == "agent_message_chunk" {
            return update["content"]["text"]
                .as_str()
                .is_some_and(|text| signs.open(text));
        }
        [&message["error"], &message["result"]["_meta"], update_meta]
            .into_iter()
            .any(|value| signs.carried_by(value))
    };
    if shows(&QUOTA) {
        Some(Why::OutOfQuota)
    } else if message["error"]["code"] == AUTH_REQUIRED || shows(&LOGIN) {
        Some(Why::NoLogin)
    } else {
        None
    }
}

impl Signs {
    fn carried_by(&self, value: &Value) -> bool {
        match value {
            Value::String(text) => {
                (text.len() <= 256 && self.codes.iter().any(|code| text.contains(code)))
                    || self.open(text)
            }
            Value::Array(items) => items.iter().any(|item| self.carried_by(item)),
            Value::Object(fields) => fields.values().any(|field| self.carried_by(field)),
            _ => false,
        }
    }

    fn open(&self, text: &str) -> bool {
        let text = text.trim_start();
        self.openings.iter().any(|opening| {
            text.get(..opening.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(opening))
        })
    }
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

    fn failure(kind: &str) -> Value {
        json!({"params": {"update": {"_meta": {"failure": {"kind": kind}}}}})
    }

    #[test]
    fn recognises_quota_signals_from_each_agent() {
        let quota = Some(Why::OutOfQuota);
        assert_eq!(stop_signal(&failure("quota_exhausted")), quota);
        assert_eq!(stop_signal(&failure("rate_limited")), quota);
        assert_eq!(
            stop_signal(
                &json!({"error": {"code": -32000, "data": {"type": "insufficient_quota"}}})
            ),
            quota,
            "a quota code wins over the auth error code"
        );
        assert_eq!(
            stop_signal(&json!({"error": {"message": "rate_limit_error: slow down"}})),
            quota
        );
        assert_eq!(
            stop_signal(&json!({"error": {"message": "Usage limit reached for grok-4.5"}})),
            quota
        );
        assert_eq!(
            stop_signal(&chunk("You've hit your limit · resets 3pm")),
            quota
        );
    }

    #[test]
    fn recognises_a_lost_login() {
        let login = Some(Why::NoLogin);
        assert_eq!(
            stop_signal(&json!({"error": {"code": -32000, "message": "Authentication required"}})),
            login
        );
        assert_eq!(stop_signal(&failure("auth_required")), login);
        assert_eq!(
            stop_signal(&chunk("Invalid API key · Please run /login")),
            login
        );
        assert_eq!(
            stop_signal(&chunk(
                "OAuth token has expired. Please obtain a new token."
            )),
            login
        );
    }

    #[test]
    fn ignores_passing_and_unrelated_failures() {
        assert_eq!(
            stop_signal(&json!({"error": {"data": {"kind": "overloaded"}}})),
            None
        );
        assert_eq!(
            stop_signal(&json!({"error": {"code": -32603, "message": "boom"}})),
            None
        );
        assert_eq!(
            stop_signal(&chunk("Let's raise the rate limit in nginx.")),
            None
        );
        assert_eq!(
            stop_signal(&chunk("The adapter maps 429 to rate_limited.")),
            None
        );
        assert_eq!(
            stop_signal(&chunk("To fix it, please run /login again later.")),
            None
        );
        assert_eq!(
            stop_signal(&chunk("Authentication required means a 401.")),
            None
        );
        assert_eq!(
            stop_signal(&chunk("Invalid API key errors come from…")),
            None
        );
        let tool_meta = json!({"params": {"update": {"sessionUpdate": "tool_call_update",
            "_meta": {"claudeCode": {"toolResponse": {"stdout": "{\"error\":\"unauthorized\"}"}}}}}});
        assert_eq!(
            stop_signal(&tool_meta),
            None,
            "a tool's output is not the agent's state"
        );
        let tool_output = json!({"params": {"update": {"sessionUpdate": "tool_call_update",
            "content": [{"content": {"text": "const CODES = [\"quota_exhausted\", \"auth_required\"];"}}]}}});
        assert_eq!(
            stop_signal(&tool_output),
            None,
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
