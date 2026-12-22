//! Completion for the editor in terminal mode: the rest of a command typed
//! before, and what can follow the cursor (commands, files, git branches,
//! package scripts, SSH hosts).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::shell::Kind;
use crate::{git, palette};

/// What the user's own zsh can run, and what they ran.
#[derive(Debug, Default)]
pub struct Known {
    /// Commands, aliases, functions and builtins, sorted.
    names: Vec<String>,
    /// One-line commands and how often each ran: most used first, and the
    /// newest first among equals.
    used: Vec<(String, u32)>,
}

/// Commands kept.
const USED: usize = 5000;

impl Known {
    /// `names`: the history file on the first line, then a name per line
    /// (see `shell`). `sent` is what this app's editor ran, oldest first.
    /// What cannot be read is left empty.
    pub fn read(names: &Path, shell: Option<Kind>, sent: &[String]) -> Self {
        let text = std::fs::read(names).unwrap_or_default();
        let text = String::from_utf8_lossy(&text);
        let mut lines = text.lines();
        let history = lines.next().filter(|path| !path.is_empty());
        let mut names: Vec<String> = lines
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .collect();
        names.sort_unstable();
        names.dedup();
        let history = history
            .and_then(|path| std::fs::read(path).ok())
            .map(|bytes| match shell {
                Some(Kind::Bash) => bash_history(&bytes),
                _ => zsh_history(&bytes),
            })
            .unwrap_or_default();
        // The same run can be in both: the higher count wins, not the sum.
        let mut used = counted(sent.iter().map(String::as_str));
        let mut at: HashMap<String, usize> = used
            .iter()
            .enumerate()
            .map(|(at, (command, _))| (command.clone(), at))
            .collect();
        for (command, count) in counted(history.iter().map(String::as_str)) {
            match at.get(&command) {
                Some(&at) => used[at].1 = used[at].1.max(count),
                None => {
                    at.insert(command.clone(), used.len());
                    used.push((command, count));
                }
            }
        }
        used.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
        used.truncate(USED);
        Self { names, used }
    }

    /// `line` was sent to a shell.
    pub fn ran(&mut self, line: &str) {
        if !worth_keeping(line) {
            return;
        }
        let before = self.used.iter().position(|(command, _)| command == line);
        let count = before.map_or(1, |at| self.used.remove(at).1 + 1);
        let at = self.used.partition_point(|(_, other)| *other > count);
        self.used.insert(at, (line.to_owned(), count));
    }

    /// The rest of the most used command that starts with `line`.
    pub fn suggestion(&self, line: &str) -> Option<&str> {
        if line.trim().is_empty() {
            return None;
        }
        self.used
            .iter()
            .filter_map(|(command, _)| command.strip_prefix(line))
            .find(|rest| !rest.is_empty())
    }

    /// The names that start with `typed`, most used first.
    fn named(&self, typed: &str) -> Vec<String> {
        let mut uses: HashMap<&str, u32> = HashMap::new();
        for (command, count) in &self.used {
            if let Some(name) = command.split_whitespace().next() {
                *uses.entry(name).or_default() += count;
            }
        }
        let mut found: Vec<&String> = self
            .names
            .iter()
            .filter(|name| name.starts_with(typed))
            .collect();
        found.sort_by_key(|name| std::cmp::Reverse(uses.get(name.as_str()).copied()));
        found.into_iter().cloned().collect()
    }
}

/// As zsh with `HIST_IGNORE_SPACE`, and without what the editor cannot show
/// on its line.
fn worth_keeping(command: &str) -> bool {
    !command.trim().is_empty() && !command.starts_with(' ') && !command.contains(char::is_control)
}

/// Each command of a history once, newest first, and how often it is there.
fn counted<'a>(oldest_first: impl DoubleEndedIterator<Item = &'a str>) -> Vec<(String, u32)> {
    let mut at: HashMap<&str, usize> = HashMap::new();
    let mut found: Vec<(String, u32)> = Vec::new();
    for command in oldest_first.rev().filter(|c| worth_keeping(c)) {
        match at.get(command) {
            Some(&at) => found[at].1 += 1,
            None => {
                at.insert(command, found.len());
                found.push((command.to_owned(), 1));
            }
        }
    }
    found
}

/// The commands of a bash history file, oldest first: one per line, under a
/// `#<time>` line when `HISTTIMEFORMAT` is set.
fn bash_history(bytes: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(bytes)
        .lines()
        .filter(|line| {
            let time = line.strip_prefix('#');
            !time.is_some_and(|t| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit()))
        })
        .map(str::to_owned)
        .collect()
}

/// The one-line commands of a zsh history file, oldest first.
fn zsh_history(bytes: &[u8]) -> Vec<String> {
    // zsh writes some bytes as 0x83 and the byte with a bit flipped.
    let mut plain = Vec::with_capacity(bytes.len());
    let mut rest = bytes.iter();
    while let Some(&byte) = rest.next() {
        match byte {
            0x83 => plain.extend(rest.next().map(|b| b ^ 0x20)),
            _ => plain.push(byte),
        }
    }
    let text = String::from_utf8_lossy(&plain);
    let mut continues = false;
    text.lines()
        .filter(|line| {
            let inside = std::mem::replace(&mut continues, line.ends_with('\\'));
            !inside && !continues
        })
        .map(|line| {
            // The extended format: `: <time>:<seconds>;<command>`.
            line.strip_prefix(": ")
                .and_then(|l| l.split_once(';'))
                .filter(|(meta, _)| meta.bytes().all(|b| b.is_ascii_digit() || b == b':'))
                .map_or(line, |(_, command)| command)
                .to_owned()
        })
        .collect()
}

/// The first word of a suggestion, with the blanks before it.
pub fn first_word(rest: &str) -> &str {
    let word = rest.len() - rest.trim_start().len();
    let end = rest[word..]
        .find([' ', '/'])
        .map_or(rest.len(), |at| word + at);
    &rest[..end
        .max(1)
        .max(rest.chars().next().map_or(0, char::len_utf8))]
}

/// Where the line would run.
pub struct Place<'a> {
    /// `None` while the shell has not said.
    pub cwd: Option<&'a Path>,
    pub home: &'a Path,
}

/// Something the word at the cursor can become.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// The whole word, unquoted.
    value: String,
    /// What the menu shows.
    pub label: String,
    /// A folder: more can follow it in the same word.
    dir: bool,
}

/// What can replace the word that starts at `start`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// Where the word starts in the line, in bytes.
    pub start: usize,
    pub items: Vec<Candidate>,
    /// The word as typed, unquoted.
    typed: String,
    /// It starts with a bare `~`, which must stay unquoted.
    tilde: bool,
    /// The items are whole command lines, not words: they go in as they are.
    lines: bool,
}

/// What `/` at the start of the line lists: the commands that start with
/// what follows it, most used first.
pub fn most_used(line: &str, known: &Known) -> Option<Found> {
    // More than one slash is a path.
    let typed = line.strip_prefix('/').filter(|rest| !rest.contains('/'))?;
    let lower = typed.to_lowercase();
    let items: Vec<Candidate> = known
        .used
        .iter()
        .filter(|(command, _)| command.to_lowercase().starts_with(&lower))
        .take(LISTED)
        .map(|(command, _)| Candidate {
            value: command.clone(),
            label: command.clone(),
            dir: false,
        })
        .collect();
    (!items.is_empty()).then(|| Found {
        start: 0,
        items,
        typed: typed.into(),
        tilde: false,
        lines: true,
    })
}

/// Commands `/` lists at most.
const LISTED: usize = 50;

impl Found {
    /// The word is already the only thing it can be.
    pub fn settled(&self) -> bool {
        !self.lines && matches!(self.items.as_slice(), [only] if only.value == self.typed)
    }

    /// Item `at` as it goes in the line, with what follows it.
    pub fn accept(&self, at: usize) -> Option<String> {
        let item = self.items.get(at)?;
        if self.lines {
            return Some(item.value.clone());
        }
        let end = if item.dir { "" } else { " " };
        Some(format!("{}{end}", self.quoted(&item.value)))
    }

    /// What every item has in common, when that is more than was typed.
    pub fn common(&self) -> Option<String> {
        let (first, rest) = self.items.split_first()?;
        let mut common = first.value.as_str();
        for item in rest {
            let same = common
                .char_indices()
                .zip(item.value.chars())
                .find(|((_, a), b)| a != b)
                .map_or(common.len().min(item.value.len()), |((at, _), _)| at);
            common = &common[..same];
        }
        (common.len() > self.typed.len() && common.starts_with(&self.typed))
            .then(|| self.quoted(common))
    }

    /// `value` as one shell word.
    fn quoted(&self, value: &str) -> String {
        let plain = |c: char| c.is_alphanumeric() || "/._-+@%:,".contains(c);
        let mut word = String::with_capacity(value.len());
        for (at, c) in value.chars().enumerate() {
            if !(plain(c) || at == 0 && self.tilde) {
                word.push('\\');
            }
            word.push(c);
        }
        word
    }
}

/// The word under the cursor and the ones before it in its command.
struct Words {
    before: Vec<String>,
    start: usize,
    typed: String,
    tilde: bool,
    /// It holds `$`, a glob or a substitution: only zsh knows its value.
    expands: bool,
}

fn words(line: &str) -> Words {
    let mut before = Vec::new();
    let (mut start, mut typed, mut expands) = (0, String::new(), false);
    let mut quote = None;
    let mut chars = line.char_indices();
    while let Some((at, c)) = chars.next() {
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some('\''), _) => typed.push(c),
            (_, '\\') => typed.extend(chars.next().map(|(_, c)| c)),
            (Some(_), '$' | '`') | (None, '$' | '`' | '*' | '?' | '[') => {
                expands = true;
                typed.push(c);
            }
            (Some(_), _) => typed.push(c),
            (None, '\'' | '"') => quote = Some(c),
            (None, _) if c.is_whitespace() || "|;&(<>".contains(c) => {
                if start < at {
                    before.push(std::mem::take(&mut typed));
                }
                match c {
                    '|' | ';' | '&' | '(' | '\n' => before.clear(),
                    // A file follows, not a command.
                    '<' | '>' => before.push(c.into()),
                    _ => {}
                }
                typed.clear();
                (start, expands) = (at + c.len_utf8(), false);
            }
            (None, _) => typed.push(c),
        }
    }
    Words {
        before,
        start,
        typed,
        tilde: line[start..].starts_with('~'),
        expands,
    }
}

/// What can follow in `line`, which ends at the cursor; `None` when there is
/// nothing to offer.
pub fn complete(line: &str, known: &Known, place: &Place) -> Option<Found> {
    let words = words(line);
    if words.expands {
        return None;
    }
    let typed = words.typed.as_str();
    let assigns = |w: &str| w.split_once('=').is_some_and(|(name, _)| !name.is_empty());
    let runs = ["sudo", "command", "exec", "env", "time", "nohup", "noglob"];
    let skipped = words
        .before
        .iter()
        .take_while(|w| assigns(w) || runs.contains(&w.as_str()))
        .count();
    let before: Vec<&str> = words.before[skipped..].iter().map(String::as_str).collect();
    let path = typed.contains('/') || words.tilde || typed.starts_with('.');
    let plain = |found: Vec<String>| {
        let starts = found.into_iter().filter(|v| v.starts_with(typed));
        starts
            .map(|value| Candidate {
                label: value.clone(),
                value,
                dir: false,
            })
            .collect::<Vec<_>>()
    };
    let files = |only_dirs| files(typed, words.tilde, only_dirs, place);
    let items = match before.as_slice() {
        [] if path => files(false),
        [] if typed.is_empty() => Vec::new(),
        [] => plain(known.named(typed)),
        _ if typed.starts_with('-') => Vec::new(),
        ["git"] => plain(GIT.map(str::to_owned).to_vec()),
        ["git", verb, ..] if BRANCHED.contains(verb) && !path => {
            let mut items = plain(place.cwd.map(git::branches).unwrap_or_default());
            if !["switch", "branch"].contains(verb) {
                items.extend(files(false));
            }
            items
        }
        ["npm" | "pnpm" | "yarn" | "bun", "run"] => {
            plain(place.cwd.map(scripts).unwrap_or_default())
        }
        ["ssh"] if !path => {
            let config = std::fs::read_to_string(place.home.join(".ssh/config"));
            plain(palette::ssh_hosts(&config.unwrap_or_default()))
        }
        ["cd" | "pushd" | "rmdir", ..] => files(true),
        _ => files(false),
    };
    let done = matches!(items.as_slice(), [only] if only.value == typed && only.dir);
    (!items.is_empty() && !done).then(|| Found {
        start: words.start,
        items,
        typed: words.typed.clone(),
        tilde: words.tilde,
        lines: false,
    })
}

const GIT: [&str; 32] = [
    "add",
    "am",
    "apply",
    "bisect",
    "blame",
    "branch",
    "checkout",
    "cherry-pick",
    "clean",
    "clone",
    "commit",
    "config",
    "diff",
    "fetch",
    "grep",
    "init",
    "log",
    "merge",
    "mv",
    "pull",
    "push",
    "rebase",
    "reflog",
    "remote",
    "reset",
    "restore",
    "revert",
    "show",
    "stash",
    "status",
    "switch",
    "worktree",
];

/// The git commands that take a branch.
const BRANCHED: [&str; 11] = [
    "branch",
    "checkout",
    "cherry-pick",
    "diff",
    "log",
    "merge",
    "rebase",
    "reset",
    "revert",
    "show",
    "switch",
];

/// The files the typed path can become: folders end in `/`, hidden ones only
/// show once a dot is typed, and case matters only if something matches it.
fn files(typed: &str, tilde: bool, only_dirs: bool, place: &Place) -> Vec<Candidate> {
    let (folder, name) = typed.split_at(typed.rfind('/').map_or(0, |at| at + 1));
    let root: Option<PathBuf> = match folder.strip_prefix("~/") {
        Some(rest) if tilde => Some(place.home.join(rest)),
        _ if folder.starts_with('/') => Some(folder.into()),
        _ => place.cwd.map(|cwd| cwd.join(folder)),
    };
    let entries = root.and_then(|root| std::fs::read_dir(root).ok());
    let lower = name.to_lowercase();
    let mut found: Vec<(String, PathBuf)> = entries
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| Some((entry.file_name().into_string().ok()?, entry.path())))
        // A control character would reach the terminal as a key.
        .filter(|(n, _)| !n.contains(char::is_control))
        .filter(|(n, _)| n.to_lowercase().starts_with(&lower))
        .filter(|(n, _)| !n.starts_with('.') || name.starts_with('.'))
        .collect();
    if found.iter().any(|(n, _)| n.starts_with(name)) {
        found.retain(|(n, _)| n.starts_with(name));
    }
    found.sort_unstable();
    found
        .into_iter()
        .map(|(n, path)| (n, path.is_dir()))
        .filter(|(_, dir)| *dir || !only_dirs)
        .map(|(n, dir)| {
            // `-rf` as a file name would be read as options.
            let here = if folder.is_empty() && n.starts_with('-') {
                "./"
            } else {
                folder
            };
            let end = if dir { "/" } else { "" };
            Candidate {
                value: format!("{here}{n}{end}"),
                label: format!("{n}{end}"),
                dir,
            }
        })
        .collect()
}

/// The scripts of the nearest `package.json`.
fn scripts(cwd: &Path) -> Vec<String> {
    let package = cwd
        .ancestors()
        .find_map(|dir| std::fs::read(dir.join("package.json")).ok())
        .and_then(|text| serde_json::from_slice::<serde_json::Value>(&text).ok());
    let scripts = package.as_ref().and_then(|p| p["scripts"].as_object());
    scripts
        .into_iter()
        .flat_map(|scripts| scripts.keys().cloned())
        .filter(|name| !name.contains(char::is_control))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    /// A home with a project in it.
    fn home() -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        let project = home.path().join("project");
        for dir in ["src", "Mis cosas", ".git/refs/heads/feat"] {
            fs::create_dir_all(project.join(dir)).unwrap();
        }
        for file in [
            "Cargo.toml",
            "Cargo.lock",
            ".env",
            "it's $1.txt",
            "-rf",
            "a\nb",
        ] {
            fs::write(project.join(file), "").unwrap();
        }
        fs::write(
            project.join("package.json"),
            r#"{"scripts":{"test":"x","test:unit":"y"}}"#,
        )
        .unwrap();
        fs::write(project.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(project.join(".git/refs/heads/main"), "").unwrap();
        fs::write(project.join(".git/refs/heads/feat/ui"), "").unwrap();
        fs::write(
            project.join(".git/packed-refs"),
            "# pack-refs\n0123 refs/heads/old\n0123 refs/tags/v1\n",
        )
        .unwrap();
        fs::create_dir(home.path().join(".ssh")).unwrap();
        fs::write(
            home.path().join(".ssh/config"),
            "Host homelab lab-*\n  User x\nhost vps\n",
        )
        .unwrap();
        home
    }

    fn found(home: &Path, line: &str) -> Option<Found> {
        let known = Known {
            names: ["cargo", "cat", "cd", "git"].map(str::to_owned).to_vec(),
            used: vec![("git status".into(), 2), ("cat x".into(), 1)],
        };
        let cwd = home.join("project");
        let place = Place {
            cwd: Some(&cwd),
            home,
        };
        complete(line, &known, &place)
    }

    fn labels(line: &str) -> Vec<String> {
        let home = home();
        found(home.path(), line).map_or(Vec::new(), |f| {
            f.items.into_iter().map(|i| i.label).collect()
        })
    }

    /// `line` once its only candidate is accepted.
    fn accepted(line: &str) -> String {
        let home = home();
        let found = found(home.path(), line).unwrap();
        assert_eq!(found.items.len(), 1, "{:?}", found.items);
        format!("{}{}", &line[..found.start], found.accept(0).unwrap())
    }

    #[test]
    fn the_first_word_is_a_command_and_the_next_a_file() {
        assert_eq!(labels("ca"), ["cat", "cargo"]);
        assert_eq!(labels("FOO=1 sudo ca"), ["cat", "cargo"]);
        assert_eq!(labels("ls | ca"), ["cat", "cargo"]);
        assert_eq!(labels("(ca"), ["cat", "cargo"]);
        assert_eq!(labels("cat Car"), ["Cargo.lock", "Cargo.toml"]);
        assert_eq!(labels("cat <Car"), ["Cargo.lock", "Cargo.toml"]);
        assert_eq!(labels(""), [""; 0]);
        assert_eq!(labels("ls -"), [""; 0]);
    }

    #[test]
    fn folders_only_where_only_they_fit() {
        assert_eq!(labels("cd "), ["Mis cosas/", "src/"]);
        assert_eq!(accepted("cd s"), "cd src/");
    }

    #[test]
    fn hidden_files_wait_for_the_dot_and_case_only_counts_if_it_helps() {
        assert!(!labels("cat ").contains(&".env".into()));
        assert_eq!(accepted("cat .e"), "cat .env ");
        assert_eq!(accepted("cat cargo.t"), "cat Cargo.toml ");
    }

    #[test]
    fn a_name_goes_in_as_one_word() {
        assert_eq!(accepted("cd mis"), "cd Mis\\ cosas/");
        assert_eq!(accepted("cd 'Mis c"), "cd Mis\\ cosas/");
        assert_eq!(accepted("cd Mis\\ c"), "cd Mis\\ cosas/");
        assert_eq!(accepted("cat it"), "cat it\\'s\\ \\$1.txt ");
        assert_eq!(
            accepted("cat ~/project/Cargo.t"),
            "cat ~/project/Cargo.toml "
        );
        assert!(labels("rm ").contains(&"-rf".into()));
        let home = home();
        let all = found(home.path(), "rm ").unwrap();
        assert_eq!(all.accept(0).unwrap(), "./-rf ");
        assert!(all.items.iter().all(|i| !i.value.contains('\n')));
    }

    #[test]
    fn what_only_zsh_can_expand_is_left_alone() {
        assert_eq!(labels("cat $HOME/"), [""; 0]);
        assert_eq!(labels("cat *.to"), [""; 0]);
    }

    #[test]
    fn git_npm_and_ssh_know_their_arguments() {
        assert_eq!(accepted("git chec"), "git checkout ");
        assert_eq!(labels("git switch "), ["feat/ui", "main", "old"]);
        assert_eq!(accepted("git merge f"), "git merge feat/ui ");
        assert_eq!(labels("pnpm run te"), ["test", "test:unit"]);
        assert_eq!(labels("ssh "), ["homelab", "vps"]);
    }

    #[test]
    fn several_candidates_share_a_start() {
        let home = home();
        let common = |line: &str| found(home.path(), line).unwrap().common();
        assert_eq!(common("cat Ca").as_deref(), Some("Cargo."));
        assert_eq!(common("cat Cargo."), None);
        assert_eq!(common("cat "), None);
    }

    /// What is known after running `sent`, oldest first.
    fn ran(sent: &[&str]) -> Known {
        let sent: Vec<String> = sent.iter().map(|s| (*s).to_owned()).collect();
        Known::read(Path::new("/nonexistent"), None, &sent)
    }

    #[test]
    fn a_suggestion_is_the_rest_of_the_most_used_match() {
        let mut known = ran(&["git push", "git status", "git push", "git log", "a\nb"]);
        assert_eq!(known.suggestion("git"), Some(" push"));
        assert_eq!(known.suggestion("git l"), Some("og"));
        assert_eq!(known.suggestion("git push"), None);
        assert_eq!(known.suggestion("a"), None);
        assert_eq!(known.suggestion(" "), None);
        // Among equals, the newest.
        known.ran("git status");
        assert_eq!(known.suggestion("git"), Some(" status"));
        known.ran(" secreto");
        assert_eq!(known.suggestion(" s"), None);
    }

    #[test]
    fn a_slash_lists_the_most_used_commands() {
        let known = ran(&["ls", "git push", "Git x", "ls", "ls", "git push"]);
        let list = |line: &str| {
            most_used(line, &known).map_or(Vec::new(), |f| {
                (0..f.items.len()).filter_map(|i| f.accept(i)).collect()
            })
        };
        assert_eq!(list("/"), ["ls", "git push", "Git x"]);
        assert_eq!(list("/gi"), ["git push", "Git x"]);
        assert_eq!(list("/usr/l"), [""; 0], "a path");
        assert_eq!(list("ls"), [""; 0]);
    }

    #[test]
    fn a_word_that_is_complete_is_settled() {
        let home = home();
        assert!(found(home.path(), "cat Cargo.toml").unwrap().settled());
        assert!(!found(home.path(), "cat Cargo.").unwrap().settled());
    }

    #[test]
    fn the_first_word_of_a_suggestion_ends_at_a_blank_or_a_slash() {
        assert_eq!(first_word(" push origin"), " push");
        assert_eq!(first_word("tatus"), "tatus");
        assert_eq!(first_word("/src/lib"), "/");
        assert_eq!(first_word("\u{f1}u"), "\u{f1}u");
    }

    #[test]
    fn a_bash_history_loses_its_times_and_keeps_its_accents() {
        let file = "#1734900000\ngit status\n# a note\necho Ã\nls \\\n".as_bytes();
        let read = bash_history(file);
        assert_eq!(read, ["git status", "# a note", "echo Ã", "ls \\"]);
    }

    #[test]
    fn the_zsh_history_counts_with_what_the_editor_ran() {
        let dir = tempfile::tempdir().unwrap();
        let history = dir.path().join("history");
        // zsh writes a byte such as 0x89 as 0x83 0xA9.
        fs::write(
            &history,
            b": 1:0;ls\n: 2:0;for i in 1; do\\\necho; done\necho a;b\n: 3:0;ls\necho \xc3\x83\xa9\n",
        )
        .unwrap();
        let names = dir.path().join("names");
        fs::write(&names, format!("{}\nls\ncat\nls\n", history.display())).unwrap();
        let known = Known::read(&names, Some(Kind::Zsh), &["ls".into(), "pwd".into()]);
        assert_eq!(known.names, ["cat", "ls"]);
        let used: Vec<_> = known.used.iter().map(|(c, n)| (c.as_str(), *n)).collect();
        assert_eq!(
            used,
            [("ls", 2), ("pwd", 1), ("echo \u{c9}", 1), ("echo a;b", 1)]
        );
        assert!(
            Known::read(&dir.path().join("none"), None, &[])
                .names
                .is_empty()
        );
    }
}
