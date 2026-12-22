//! The window as it was when the app closed: its tabs, their cards and
//! agent conversations, and the session each was on. Only the last state,
//! in one file; long-term memory is another matter.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use iced_term::blocks::Block;
use serde::{Deserialize, Serialize};

use crate::editor::Mode;
use crate::feed::{Entry, Feed, Helper, HelperState, settled};
use crate::groups::{Group, GroupId};
use crate::setup::Target;

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Workspace {
    /// The tab shown.
    pub current: usize,
    pub tabs: Vec<SavedTab>,
    pub mode: Mode,
    pub show_agent: bool,
    /// What was typed in the editor and not sent.
    pub draft: String,
    /// Commands sent from the editor, oldest first.
    pub history: Vec<String>,
    /// The window's width and height.
    pub size: Option<(f32, f32)>,
    /// The account last chosen: new conversations start on it.
    pub account: Option<String>,
    /// The SSH host of each agent session that worked on one, by its id:
    /// opened again it must not run its tools here.
    pub hosts: BTreeMap<String, String>,
    pub groups: Vec<Group>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedTab {
    pub target: Target,
    /// The name the user gave it.
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub group: Option<GroupId>,
    /// The shell's folder: the tab opens there again.
    pub cwd: Option<String>,
    /// Each block with how many feed entries came before it.
    pub blocks: Vec<(usize, Block)>,
    pub finished: u64,
    pub since: usize,
    pub feed: Vec<SavedEntry>,
    /// The agent session the conversation was on.
    pub session: Option<SavedSession>,
    /// The agent was mid-answer.
    pub busy: bool,
    /// The only accounts its conversation may use, if limited.
    #[serde(default)]
    pub allowed: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedSession {
    pub profile: String,
    pub id: String,
    /// The folder it started in: agents file their sessions by folder, so
    /// it only loads from there.
    pub cwd: PathBuf,
}

impl SavedTab {
    /// The numbers made to agree with what was read, whatever the file says.
    pub fn checked(mut self) -> Self {
        let entries = self.feed.len();
        self.since = self.since.min(entries);
        self.finished = self.finished.max(self.blocks.len() as u64);
        for (after, _) in &mut self.blocks {
            *after = (*after).min(entries);
        }
        self
    }
}

pub fn save_feed(feed: &Feed) -> Vec<SavedEntry> {
    let entry = |entry: &Entry| match entry {
        Entry::User(text) => SavedEntry::User(text.clone()),
        Entry::Agent(reply) => SavedEntry::Agent(reply.text.clone()),
        Entry::Notice(text) => SavedEntry::Notice(text.clone()),
        Entry::Tool { id, title, status } => SavedEntry::Tool {
            id: id.clone(),
            title: title.clone(),
            status: status.clone(),
        },
        Entry::Helper(helper) => SavedEntry::Helper {
            to: helper.to.clone(),
            task: helper.task.clone(),
            outcome: match &helper.state {
                HelperState::Working(_) => Err("interrumpido".into()),
                HelperState::Done(reply) => Ok(reply.text.clone()),
                HelperState::Failed(why) => Err(why.clone()),
            },
        },
    };
    feed.entries.iter().map(entry).collect()
}

pub fn load_feed(saved: Vec<SavedEntry>) -> Feed {
    let entry = |entry| match entry {
        SavedEntry::User(text) => Entry::User(text),
        SavedEntry::Agent(text) => Entry::Agent(text.as_str().into()),
        SavedEntry::Notice(text) => Entry::Notice(text),
        SavedEntry::Tool { id, title, status } => Entry::Tool {
            id,
            title,
            status: settled(status),
        },
        SavedEntry::Helper { to, task, outcome } => Entry::Helper(Helper {
            id: 0,
            to,
            task,
            state: match outcome {
                Ok(reply) => HelperState::Done(reply.as_str().into()),
                Err(why) => HelperState::Failed(why),
            },
            open: false,
        }),
    };
    Feed {
        entries: saved.into_iter().map(entry).collect(),
    }
}

/// A feed entry as text: a reply's markdown is parsed again on load.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum SavedEntry {
    User(String),
    Agent(String),
    Tool {
        id: String,
        title: String,
        status: String,
    },
    Helper {
        to: String,
        task: String,
        outcome: Result<String, String>,
    },
    Notice(String),
}

/// Writes `workspace` to `path`, readable by this user only: it holds
/// command output and conversations. Written beside and renamed over, so a
/// crash mid-write leaves the last good one.
pub fn save(path: &Path, workspace: &Workspace) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    // One write at a time: the one at close can meet a timed one.
    static WRITING: Mutex<()> = Mutex::new(());
    let _writing = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let partial = path.with_extension("partial");
    // A leftover one could carry looser permissions: start it anew.
    let _ = std::fs::remove_file(&partial);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&partial)?;
    file.write_all(&serde_json::to_vec(workspace)?)?;
    file.sync_all()?;
    std::fs::rename(&partial, path)
}

/// The workspace saved at `path`, if any could be read.
pub fn load(path: &Path) -> Option<Workspace> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace() -> Workspace {
        Workspace {
            mode: Mode::Agent,
            show_agent: true,
            draft: "a medias".into(),
            history: vec!["ls".into()],
            size: Some((1200.0, 800.0)),
            account: Some("claude-2".into()),
            hosts: BTreeMap::from([("s-2".into(), "homelab".into())]),
            groups: vec![Group {
                id: 1,
                name: "trabajo".into(),
                folded: true,
            }],
            current: 1,
            tabs: vec![
                SavedTab {
                    target: Target::Local,
                    name: Some("api".into()),
                    group: Some(1),
                    cwd: Some("/tmp".into()),
                    blocks: vec![(
                        1,
                        Block {
                            command: "ls".into(),
                            exit: Some(0),
                            ..Block::default()
                        },
                    )],
                    finished: 3,
                    since: 0,
                    feed: vec![
                        SavedEntry::User("hola".into()),
                        SavedEntry::Agent("**hola**".into()),
                        SavedEntry::Helper {
                            to: "codex".into(),
                            task: "revisa".into(),
                            outcome: Ok("bien".into()),
                        },
                    ],
                    session: Some(SavedSession {
                        profile: "claude".into(),
                        id: "s-1".into(),
                        cwd: "/tmp".into(),
                    }),
                    busy: true,
                    allowed: Some(vec!["claude".into()]),
                },
                SavedTab {
                    target: Target::Ssh("homelab".into()),
                    name: None,
                    group: None,
                    cwd: None,
                    blocks: Vec::new(),
                    finished: 0,
                    since: 0,
                    feed: Vec::new(),
                    session: None,
                    busy: false,
                    allowed: None,
                },
            ],
        }
    }

    #[test]
    fn what_is_saved_comes_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state/workspace.json");
        save(&path, &workspace()).unwrap();
        assert_eq!(load(&path), Some(workspace()));
    }

    #[test]
    fn a_conversation_comes_back_with_cut_tools_marked() {
        let tool = |status: &str| SavedEntry::Tool {
            id: "t".into(),
            title: "ls".into(),
            status: status.into(),
        };
        let said = vec![
            SavedEntry::User("hola".into()),
            SavedEntry::Agent("**hola**".into()),
            SavedEntry::Notice("aviso".into()),
            tool("completed"),
        ];
        assert_eq!(save_feed(&load_feed(said.clone())), said);
        assert_eq!(
            save_feed(&load_feed(vec![tool("pending")])),
            [tool("interrumpida")]
        );
    }

    #[test]
    fn numbers_that_do_not_add_up_are_brought_in_range() {
        let mut tab = workspace().tabs.remove(0);
        tab.feed.truncate(1);
        tab.blocks[0].0 = 9;
        tab.since = 9;
        tab.finished = 0;
        let tab = tab.checked();
        assert_eq!((tab.blocks[0].0, tab.since, tab.finished), (1, 1, 1));
    }

    #[test]
    fn only_this_user_can_read_it() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("workspace.json");
        save(&path, &workspace()).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn a_file_from_an_older_version_still_loads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("workspace.json");
        let mut old = serde_json::to_value(workspace()).unwrap();
        old.as_object_mut().unwrap().remove("account").unwrap();
        std::fs::write(&path, old.to_string()).unwrap();
        let loaded = load(&path).expect("missing fields take their default");
        assert_eq!((loaded.tabs.len(), loaded.account), (2, None));
    }

    #[test]
    fn a_missing_or_broken_file_is_no_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("workspace.json");
        assert_eq!(load(&path), None);
        std::fs::write(&path, "{ broken").unwrap();
        assert_eq!(load(&path), None);
    }
}
