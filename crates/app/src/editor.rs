//! The editor at the bottom of the window: text that goes either to the
//! current terminal or to the agent, depending on its mode, and the
//! commands typed before.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum Mode {
    Shell,
    #[default]
    Agent,
}

impl Mode {
    pub fn toggled(self) -> Self {
        match self {
            Mode::Shell => Mode::Agent,
            Mode::Agent => Mode::Shell,
        }
    }
}

/// What submitting the editor's line does.
#[derive(Debug, PartialEq, Eq)]
pub enum Submit {
    /// A line for the current terminal; [`shell_line`] makes it bytes.
    Shell(String),
    Prompt(String),
    /// `/switch <perfil>`: move the session to that profile.
    Switch(String),
    Nothing,
}

/// `line` as typed into a terminal, Return included. Where the program
/// asked for bracketed paste (zsh at its prompt), several lines go as one
/// paste, so they run as one command; its ESC bytes are dropped so the text
/// cannot end the paste early. Elsewhere the lines are typed as they are.
pub fn shell_line(line: &str, bracketed: bool) -> Vec<u8> {
    let line = line.trim_end_matches(['\r', '\n']);
    let mut bytes = Vec::with_capacity(line.len() + 13);
    if bracketed && line.contains('\n') {
        bytes.extend_from_slice(b"\x1b[200~");
        bytes.extend(line.bytes().filter(|&b| b != 0x1b));
        bytes.extend_from_slice(b"\x1b[201~");
    } else {
        bytes.extend_from_slice(line.as_bytes());
    }
    bytes.push(b'\r');
    bytes
}

pub fn submit(mode: Mode, line: &str) -> Submit {
    if mode == Mode::Shell {
        return Submit::Shell(line.to_owned());
    }
    let line = line.trim();
    match argument(line, SWITCH) {
        Some("") => Submit::Nothing,
        Some(profile) => Submit::Switch(profile.into()),
        None if line.is_empty() || argument(line, TEAM) == Some("") => Submit::Nothing,
        None => Submit::Prompt(line.into()),
    }
}

/// The names of each command: the one shown, then its Spanish alias.
const SWITCH: [&str; 2] = ["/switch", "/cambiar"];
const TEAM: [&str; 2] = ["/team", "/equipo"];

/// What follows the command in `line`, if `line` is that command.
fn argument<'a>(line: &'a str, names: [&str; 2]) -> Option<&'a str> {
    let line = line.trim();
    let (name, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    names.contains(&name).then(|| rest.trim())
}

pub fn asks_the_team(line: &str) -> bool {
    argument(line, TEAM).is_some()
}

/// `/team <tarea>` spelled out for the agent; any other prompt as it is.
pub fn for_the_agent(prompt: &str) -> String {
    match argument(prompt, TEAM) {
        Some(task) if !task.is_empty() => format!(
            "Use your team for this: split it with the `delegate` tool of the `team` server \
             among the agents it lists, wait for them all, then compare what they say and give \
             me your conclusion, naming who said what where they differ.\n\n{task}"
        ),
        _ => prompt.to_owned(),
    }
}

/// Commands sent from the editor, oldest first, browsed with Up and Down.
#[derive(Debug, Default)]
pub struct History {
    entries: Vec<String>,
    /// The entry shown while browsing; `None` when not browsing.
    at: Option<usize>,
    /// What was typed before browsing began, given back past the newest.
    draft: String,
}

impl From<Vec<String>> for History {
    fn from(entries: Vec<String>) -> Self {
        Self {
            entries,
            ..Self::default()
        }
    }
}

impl History {
    /// The commands kept, oldest first.
    pub fn entries(&self) -> &[String] {
        &self.entries
    }

    /// Entries kept; older ones are dropped.
    pub const LIMIT: usize = 500;

    /// Records a sent command, as zsh would: blanks, repeats of the last one
    /// and lines starting with a space are left out.
    pub fn push(&mut self, line: &str) {
        self.at = None;
        let kept = line.trim().is_empty()
            || line.starts_with(' ')
            || self.entries.last().is_some_and(|last| last == line);
        if kept {
            return;
        }
        if self.entries.len() == Self::LIMIT {
            self.entries.remove(0);
        }
        self.entries.push(line.to_owned());
    }

    /// The entry before the one shown; `typed` is kept as the draft when
    /// browsing starts. `None` when there is nothing older.
    pub fn back(&mut self, typed: &str) -> Option<String> {
        let at = match self.at {
            Some(0) => return None,
            Some(at) => at - 1,
            None => {
                self.draft = typed.to_owned();
                self.entries.len().checked_sub(1)?
            }
        };
        self.at = Some(at);
        Some(self.entries[at].clone())
    }

    /// The entry after the one shown, or the draft past the newest; `None`
    /// when not browsing.
    pub fn forward(&mut self) -> Option<String> {
        let at = self.at? + 1;
        if at < self.entries.len() {
            self.at = Some(at);
            Some(self.entries[at].clone())
        } else {
            self.at = None;
            Some(std::mem::take(&mut self.draft))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn team_asks_for_the_team() {
        for line in ["/team revisa el login", "/equipo revisa el login"] {
            assert!(asks_the_team(line), "{line}");
            let sent = for_the_agent(line);
            assert!(sent.contains("`delegate`") && sent.ends_with("revisa el login"));
        }
        for line in ["revisa el equipo", "/teams revisa"] {
            assert!(!asks_the_team(line), "{line}");
            assert_eq!(for_the_agent(line), line);
        }
    }

    #[test]
    fn team_without_a_task_does_nothing() {
        assert_eq!(submit(Mode::Agent, "/team "), Submit::Nothing);
    }

    #[test]
    fn a_multi_line_command_is_pasted_whole_where_paste_is_on() {
        // Bracketed paste: zsh takes the lines as one buffer, then Return runs it.
        assert_eq!(
            shell_line("for f in *; do\n  echo $f\ndone", true),
            b"\x1b[200~for f in *; do\n  echo $f\ndone\x1b[201~\r".to_vec()
        );
    }

    #[test]
    fn without_paste_mode_the_lines_are_typed_as_they_are() {
        // sh over SSH, or a REPL, never asked for bracketed paste.
        assert_eq!(shell_line("a\nb", false), b"a\nb\r".to_vec());
        assert_eq!(shell_line("ls", true), b"ls\r".to_vec());
    }

    #[test]
    fn pasted_text_cannot_end_the_paste_early() {
        assert_eq!(
            shell_line("echo \x1b[201~\nrm x", true),
            b"\x1b[200~echo [201~\nrm x\x1b[201~\r".to_vec()
        );
    }

    #[test]
    fn history_goes_back_and_returns_the_draft() {
        let mut history = History::default();
        history.push("ls");
        history.push("git status");
        assert_eq!(history.back("gi").as_deref(), Some("git status"));
        assert_eq!(history.back("git status").as_deref(), Some("ls"));
        assert_eq!(history.back("ls"), None);
        assert_eq!(history.forward().as_deref(), Some("git status"));
        assert_eq!(history.forward().as_deref(), Some("gi"));
        assert_eq!(history.forward(), None);
    }

    #[test]
    fn history_skips_blanks_repeats_and_spaced_lines() {
        let mut history = History::default();
        for line in ["ls", "ls", "   ", " secret", "pwd"] {
            history.push(line);
        }
        assert_eq!(history.back("").as_deref(), Some("pwd"));
        assert_eq!(history.back("").as_deref(), Some("ls"));
        assert_eq!(history.back(""), None);
    }

    #[test]
    fn sending_ends_browsing_and_history_is_bounded() {
        let mut history = History::default();
        history.push("a");
        history.back("");
        history.push("b");
        assert_eq!(history.forward(), None);
        assert_eq!(history.back("").as_deref(), Some("b"));
        for n in 0..History::LIMIT + 10 {
            history.push(&n.to_string());
        }
        assert_eq!(history.entries.len(), History::LIMIT);
    }

    #[test]
    fn modes_toggle_both_ways() {
        assert_eq!(Mode::Shell.toggled(), Mode::Agent);
        assert_eq!(Mode::Agent.toggled(), Mode::Shell);
    }

    #[test]
    fn a_shell_line_is_typed_into_the_terminal_with_return() {
        assert_eq!(
            submit(Mode::Shell, "ls -la"),
            Submit::Shell("ls -la".into())
        );
    }

    #[test]
    fn an_empty_shell_line_still_presses_return() {
        assert_eq!(shell_line("", true), b"\r".to_vec());
    }

    #[test]
    fn a_shell_line_keeps_its_spaces() {
        // A leading space keeps a command out of zsh's history.
        assert_eq!(
            submit(Mode::Shell, " secret"),
            Submit::Shell(" secret".into())
        );
    }

    #[test]
    fn an_agent_line_is_a_trimmed_prompt() {
        assert_eq!(
            submit(Mode::Agent, "  hola \n"),
            Submit::Prompt("hola".into())
        );
    }

    #[test]
    fn a_blank_agent_line_does_nothing() {
        assert_eq!(submit(Mode::Agent, "   "), Submit::Nothing);
    }

    #[test]
    fn switch_and_cambiar_move_the_session() {
        assert_eq!(
            submit(Mode::Agent, "/cambiar codex"),
            Submit::Switch("codex".into())
        );
        assert_eq!(
            submit(Mode::Agent, "/switch  claude-2 "),
            Submit::Switch("claude-2".into())
        );
    }

    #[test]
    fn switch_without_a_profile_does_nothing() {
        assert_eq!(submit(Mode::Agent, "/switch  "), Submit::Nothing);
    }

    #[test]
    fn in_shell_mode_switch_is_just_a_command() {
        assert_eq!(
            submit(Mode::Shell, "/switch codex"),
            Submit::Shell("/switch codex".into())
        );
    }
}
