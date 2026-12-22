//! The list of past agent sessions (⌘Y): what each account's agent lists,
//! joined newest first, and how each reads in the palette.

use config::lang::tr;
use config::say;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use acp::past::Past;
use config::Agent;

use crate::action::Action;
use crate::attach::{tail, tilde};
use crate::palette::Item;

/// Characters of a title a row shows.
const TITLE: usize = 60;

/// A past session, enough to open it again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resume {
    pub profile: String,
    pub id: String,
    pub cwd: PathBuf,
    /// The SSH host its tools ran on, if any.
    pub host: Option<String>,
    /// When it last changed, in seconds since 1970; 0 when unknown.
    pub updated: i64,
}

impl Resume {
    /// It changed so recently that another program may still be on it.
    pub fn may_be_live(&self, now: i64) -> bool {
        self.updated > 0 && now - self.updated < 120
    }
}

/// A session in the list.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Row {
    agent: Agent,
    title: String,
    /// The account's place in the order of preference, first is 0.
    rank: usize,
    resume: Resume,
}

/// The list as it fills: each account answers on its own.
#[derive(Debug, Default)]
pub struct Sessions {
    rows: Vec<Row>,
}

impl Sessions {
    /// Adds what account `profile` listed. Accounts of one agent can share
    /// their history: a session shows once, on the account of lowest `rank`
    /// whoever answers first.
    pub fn add(
        &mut self,
        profile: &str,
        agent: Agent,
        rank: usize,
        found: Vec<Past>,
        hosts: &BTreeMap<String, String>,
    ) {
        for past in found {
            let known = |r: &Row| r.agent == agent && r.resume.id == past.id;
            if let Some(row) = self.rows.iter_mut().find(|r| known(r)) {
                if rank < row.rank {
                    row.rank = rank;
                    row.resume.profile = profile.into();
                }
                continue;
            }
            self.rows.push(Row {
                agent,
                title: past.title,
                rank,
                resume: Resume {
                    updated: epoch(&past.updated).unwrap_or(0),
                    profile: profile.into(),
                    host: hosts.get(&past.id).cloned(),
                    id: past.id,
                    cwd: past.cwd,
                },
            });
        }
        self.rows
            .sort_by_key(|r| std::cmp::Reverse(r.resume.updated));
    }

    pub fn items(&self, now: i64, home: &Path) -> Vec<Item> {
        let item = |row: &Row| {
            let title = row.title.split_whitespace().collect::<Vec<_>>().join(" ");
            let title = match title.chars().count() {
                0 => tr("(untitled)", "(sin título)").to_owned(),
                n if n > TITLE => {
                    let start: String = title.chars().take(TITLE - 1).collect();
                    format!("{start}…")
                }
                _ => title,
            };
            let place = match &row.resume.host {
                Some(host) => format!("ssh {host}"),
                None => tail(&tilde(&row.resume.cwd.to_string_lossy(), home), 30),
            };
            Item {
                label: format!(
                    "{title}\n{} · {} · {place}",
                    ago(row.resume.updated, now),
                    row.resume.profile
                ),
                action: Action::Resume(row.resume.clone()),
            }
        };
        self.rows.iter().map(item).collect()
    }
}

/// Seconds since 1970, now.
pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// How long before `now` something was.
fn ago(then: i64, now: i64) -> String {
    let minutes = (now - then).max(0) / 60;
    match (then, minutes) {
        (0, _) => tr("no date", "sin fecha").into(),
        (_, 0) => tr("now", "ahora").into(),
        (_, 1..60) => say!("{minutes} min ago", "hace {minutes} min"),
        (_, 60..1440) => say!("{} h ago", "hace {} h", minutes / 60),
        _ => say!("{} d ago", "hace {} d", minutes / 1440),
    }
}

/// Seconds since 1970 of an RFC 3339 date, whatever its offset.
fn epoch(date: &str) -> Option<i64> {
    let number = |from: usize, to: usize| date.get(from..to)?.parse::<i64>().ok();
    let (year, month, day) = (number(0, 4)?, number(5, 7)?, number(8, 10)?);
    let time = number(11, 13)? * 3600 + number(14, 16)? * 60 + number(17, 19)?;
    // The zone follows the seconds and their optional fraction.
    let zone = date
        .get(19..)?
        .trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    let offset = match zone.split_at_checked(1) {
        Some(("Z" | "z", "")) => 0,
        Some((sign @ ("+" | "-"), rest)) => {
            let (hours, minutes) = rest.split_once(':')?;
            let seconds = hours.parse::<i64>().ok()? * 3600 + minutes.parse::<i64>().ok()? * 60;
            if sign == "+" { seconds } else { -seconds }
        }
        _ => return None,
    };
    // Days since 1970, with years starting in March so that leap days end them.
    let (y, m) = if month > 2 {
        (year, month - 3)
    } else {
        (year - 1, month + 9)
    };
    let days =
        y * 365 + y.div_euclid(4) - y.div_euclid(100) + y.div_euclid(400) + (m * 153 + 2) / 5 + day
            - 1
            - 719_468;
    Some(days * 86_400 + time - offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn past(id: &str, title: &str, updated: &str) -> Past {
        Past {
            id: id.into(),
            title: title.into(),
            cwd: "/Users/me/dev".into(),
            updated: updated.into(),
        }
    }

    #[test]
    fn dates_are_read_whatever_their_fraction_and_offset() {
        assert_eq!(epoch("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(epoch("2000-02-29T12:00:00.123Z"), Some(951_825_600));
        assert_eq!(epoch("2000-02-29T14:00:00.123456+02:00"), Some(951_825_600));
        assert_eq!(epoch("2000-02-29T10:30:00-01:30"), Some(951_825_600));
        for bad in [
            "",
            "ayer",
            "2000-02-29",
            "2000-02-29T12:00:00",
            "ñññññññññññññññ",
        ] {
            assert_eq!(epoch(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_newest_session_of_any_account_comes_first_and_shared_ones_once() {
        let mut list = Sessions::default();
        let hosts = BTreeMap::from([("b".to_owned(), "homelab".to_owned())]);
        let claude = vec![
            past("a", "Arregla\n el login", "1970-01-01T01:00:00Z"),
            past("c", "", "raro"),
        ];
        list.add("claude-2", Agent::Claude, 1, claude.clone(), &hosts);
        list.add("claude", Agent::Claude, 0, claude.clone(), &hosts);
        list.add("claude-3", Agent::Claude, 2, claude, &hosts);
        let long = "x".repeat(80);
        list.add(
            "codex",
            Agent::Codex,
            3,
            vec![past("b", &long, "1970-01-01T02:00:00Z")],
            &hosts,
        );
        let items = list.items(3 * 3600, Path::new("/Users/me"));
        let labels: Vec<_> = items.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                format!("{}…\n1 h ago · codex · ssh homelab", "x".repeat(59)).as_str(),
                "Arregla el login\n2 h ago · claude · ~/dev",
                "(untitled)\nno date · claude · ~/dev",
            ]
        );
        let Action::Resume(first) = &items[0].action else {
            panic!("opens the session");
        };
        assert_eq!(
            (first.id.as_str(), first.host.as_deref()),
            ("b", Some("homelab"))
        );
    }

    #[test]
    fn only_a_session_changed_just_now_may_be_live() {
        let at = |updated| Resume {
            profile: "claude".into(),
            id: "a".into(),
            cwd: "/".into(),
            host: None,
            updated,
        };
        assert!(at(1000).may_be_live(1119));
        assert!(!at(1000).may_be_live(1120));
        assert!(!at(0).may_be_live(60), "no known date");
    }

    #[test]
    fn age_reads_in_the_largest_whole_unit() {
        let day = 86_400;
        assert_eq!(ago(day, day + 59), "now");
        assert_eq!(ago(day, day + 60 * 59), "59 min ago");
        assert_eq!(ago(day, 2 * day - 1), "23 h ago");
        assert_eq!(ago(day, 3 * day), "2 d ago");
        assert_eq!(ago(2 * day, day), "now", "a clock behind");
    }
}
