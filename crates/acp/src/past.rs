//! The sessions an account had before, as its agent lists them.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use config::Profile;
use serde_json::{Value, json};

use crate::driver::{DriveError, Launched, Launcher, greet};
use crate::rpc::Handler;

/// Sessions asked for per account; older ones are left out.
const LIMIT: usize = 200;

/// An agent that takes longer to answer (a login waiting for a browser, no
/// network) is stopped.
const PATIENCE: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Past {
    pub id: String,
    /// What the agent calls it: often how the first prompt starts.
    pub title: String,
    /// The folder it ran in: it only loads from there.
    pub cwd: PathBuf,
    /// When it last changed, in RFC 3339.
    pub updated: String,
}

/// Listing needs nothing from the client.
struct Quiet;

impl Handler for Quiet {
    fn notification(&self, _: Value) {}
}

/// The past sessions of `profile`, newest first; none when its agent
/// cannot list them. Starts the agent just for this.
pub fn list(launcher: &impl Launcher, profile: &Profile) -> Result<Vec<Past>, DriveError> {
    let Launched {
        mut connection,
        spec,
    } = launcher.launch(profile, Arc::new(Quiet))?;
    connection.give_up_after(PATIENCE);
    let init = greet(&connection, &spec)?;
    if init["agentCapabilities"]["sessionCapabilities"]["list"].is_null() {
        return Ok(Vec::new());
    }
    let mut found = Vec::new();
    let mut params = json!({});
    loop {
        let page = connection.request("session/list", params)?;
        let sessions = page["sessions"].as_array().into_iter().flatten();
        found.extend(sessions.filter_map(past));
        match page["nextCursor"].as_str() {
            Some(cursor) if found.len() < LIMIT => params = json!({ "cursor": cursor }),
            _ => break,
        }
    }
    found.truncate(LIMIT);
    Ok(found)
}

fn past(session: &Value) -> Option<Past> {
    let text = |key: &str| session[key].as_str().map(str::to_owned);
    Some(Past {
        id: text("sessionId")?,
        title: text("title").unwrap_or_default(),
        cwd: text("cwd")?.into(),
        updated: text("updatedAt").unwrap_or_default(),
    })
}
