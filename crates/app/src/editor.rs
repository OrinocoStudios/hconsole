//! The editor at the bottom of the window: one line that goes either to the
//! current terminal or to the agent, depending on its mode.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Shell,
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
    /// Bytes for the current terminal, as if typed there.
    Shell(Vec<u8>),
    Prompt(String),
    /// `/cambiar <perfil>`: move the session to that profile.
    Switch(String),
    Nothing,
}

/// `line` as typed into a terminal, Return included.
pub fn shell_line(line: &str) -> Vec<u8> {
    let mut bytes = line.trim_end_matches(['\r', '\n']).as_bytes().to_vec();
    bytes.push(b'\r');
    bytes
}

pub fn submit(mode: Mode, line: &str) -> Submit {
    if mode == Mode::Shell {
        return Submit::Shell(shell_line(line));
    }
    let line = line.trim();
    match line
        .strip_prefix("/cambiar ")
        .or_else(|| line.strip_prefix("/switch "))
        .map(str::trim)
    {
        Some("") => Submit::Nothing,
        Some(profile) => Submit::Switch(profile.into()),
        None if line.is_empty() || line == "/cambiar" || line == "/switch" => Submit::Nothing,
        None => Submit::Prompt(line.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_toggle_both_ways() {
        assert_eq!(Mode::Shell.toggled(), Mode::Agent);
        assert_eq!(Mode::Agent.toggled(), Mode::Shell);
    }

    #[test]
    fn a_shell_line_is_typed_into_the_terminal_with_return() {
        assert_eq!(
            submit(Mode::Shell, "ls -la"),
            Submit::Shell(b"ls -la\r".to_vec())
        );
    }

    #[test]
    fn an_empty_shell_line_still_presses_return() {
        assert_eq!(submit(Mode::Shell, ""), Submit::Shell(b"\r".to_vec()));
    }

    #[test]
    fn a_shell_line_keeps_its_spaces() {
        // A leading space keeps a command out of zsh's history.
        assert_eq!(
            submit(Mode::Shell, " secret"),
            Submit::Shell(b" secret\r".to_vec())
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
    fn cambiar_and_switch_move_the_session() {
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
    fn cambiar_without_a_profile_does_nothing() {
        assert_eq!(submit(Mode::Agent, "/cambiar  "), Submit::Nothing);
    }

    #[test]
    fn in_shell_mode_cambiar_is_just_a_command() {
        assert_eq!(
            submit(Mode::Shell, "/cambiar codex"),
            Submit::Shell(b"/cambiar codex\r".to_vec())
        );
    }
}
