//! Shell hooks for command blocks. A local zsh starts with `ZDOTDIR` set to
//! a folder of ours. Its startup files run the user's own ones first, then
//! add hooks that print OSC 133 marks around each command (see
//! `iced_term::blocks`). At the end of `.zshrc`, `ZDOTDIR` is back to the
//! user's, so `.zlogin` and child shells are untouched.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};

use crate::setup::Target;

/// Each file runs the user's file of the same name, with `ZDOTDIR` set to
/// theirs while it runs.
const ZSHENV: &str = r#"# orinoco-term: the user's startup files run first; see .zshrc.
_ot_dir=$ZDOTDIR
_ot_user=${ORINOCO_USER_ZDOTDIR:-$HOME}
unset ORINOCO_USER_ZDOTDIR
ZDOTDIR=$_ot_user
[[ -r $ZDOTDIR/.zshenv ]] && source $ZDOTDIR/.zshenv
_ot_user=$ZDOTDIR
ZDOTDIR=$_ot_dir
"#;

const ZPROFILE: &str = r#"ZDOTDIR=$_ot_user
[[ -r $ZDOTDIR/.zprofile ]] && source $ZDOTDIR/.zprofile
_ot_user=$ZDOTDIR
ZDOTDIR=$_ot_dir
"#;

const ZSHRC: &str = r#"ZDOTDIR=$_ot_user
# macOS sets HISTFILE from ZDOTDIR before this file: back to the user's.
[[ $HISTFILE == $_ot_dir/.zsh_history ]] && HISTFILE=$ZDOTDIR/.zsh_history
[[ -r $ZDOTDIR/.zshrc ]] && source $ZDOTDIR/.zshrc
# Back to the user's ZDOTDIR: zsh reads their .zlogin, children skip ours.
[[ $ZDOTDIR == $HOME ]] && unset ZDOTDIR
# For the editor's completion: the history file, then all that can run.
{
  builtin print -r -- "$HISTFILE"
  builtin print -rl -- ${(k)aliases} ${(k)functions:#_*} ${(k)builtins} ${(k)commands} $reswords
} >| $_ot_dir/names 2>/dev/null
unset _ot_dir _ot_user

# Command blocks: A before each prompt, C;<command> as it starts, D;<exit>.
# OSC 7 tells the app the working directory, since the prompt is hidden.
# Each mark carries the terminal's token, kept out of the environment so
# programs cannot copy it; marks without it are ignored.
_ot_mark=$ORINOCO_MARK
unset ORINOCO_MARK
_ot_running=
# Percent-encodes `%` and control bytes into REPLY: newlines and tabs
# survive, and no byte can end a mark early.
_ot_enc() {
  setopt localoptions extendedglob
  REPLY=${1//(#m)[%[:cntrl:]]/%${(l:2::0:)$(( [##16] #MATCH ))}}
}
_ot_precmd() {
  local code=$?
  [[ -n $_ot_running ]] && printf '\e]133;D;%s;%s\a' $_ot_mark $code
  _ot_running=
  _ot_enc $PWD
  printf '\e]7;file://%s%s\a' "$HOST" "$REPLY"
  # Then clear the screen: what came before is in a card now.
  printf '\e]133;A;%s\a\e[H\e[2J\e[3J' $_ot_mark
}
_ot_preexec() {
  _ot_running=1
  _ot_enc $1
  printf '\e]133;C;%s;%s\a' $_ot_mark "$REPLY"
}
precmd_functions=(_ot_precmd $precmd_functions)
preexec_functions+=(_ot_preexec)
"#;

/// The file in the hooks' folder where zsh writes what it can run.
pub const NAMES: &str = "names";

/// Writes the startup files under `state` and returns their folder.
pub fn install(state: &Path) -> io::Result<PathBuf> {
    let dir = state.join("zsh");
    harness::home::create_private_dir(&dir)?;
    // Staged and renamed: a zsh starting in another window never reads a
    // half-written file.
    for (name, body) in [
        (".zshenv", ZSHENV),
        (".zprofile", ZPROFILE),
        (".zshrc", ZSHRC),
    ] {
        harness::home::write_private(&dir.join(name), body)?;
    }
    Ok(dir)
}

/// What a tab's shell needs in its environment to print block marks. Only a
/// local zsh gets the hooks; `user_zdotdir` is the app's own `ZDOTDIR`.
pub fn env(
    target: &Target,
    shell: &str,
    hooks: &Path,
    user_zdotdir: Option<String>,
) -> HashMap<String, String> {
    let zsh = Path::new(shell)
        .file_name()
        .is_some_and(|name| name == "zsh");
    if *target != Target::Local || !zsh {
        return HashMap::new();
    }
    let mut env = HashMap::from([("ZDOTDIR".to_owned(), hooks.display().to_string())]);
    if let Some(user) = user_zdotdir {
        env.insert("ORINOCO_USER_ZDOTDIR".into(), user);
    }
    env
}

#[cfg(test)]
mod tests {
    use std::process::{Command, Stdio};

    use super::*;

    fn hooks() -> (tempfile::TempDir, PathBuf) {
        let state = tempfile::tempdir().unwrap();
        let dir = install(state.path()).unwrap();
        (state, dir)
    }

    #[test]
    fn install_writes_the_startup_files() {
        let (_state, dir) = hooks();
        for name in [".zshenv", ".zprofile", ".zshrc"] {
            let body = std::fs::read_to_string(dir.join(name)).unwrap();
            assert!(body.contains(&format!("$ZDOTDIR/{name}")), "{name}");
        }
    }

    #[test]
    fn only_a_local_zsh_gets_the_hooks() {
        let dir = Path::new("/state/zsh");
        let local = env(&Target::Local, "/bin/zsh", dir, None);
        assert_eq!(
            local,
            HashMap::from([("ZDOTDIR".into(), "/state/zsh".into())])
        );
        assert!(env(&Target::Local, "/bin/bash", dir, None).is_empty());
        assert!(env(&Target::Ssh("h".into()), "/bin/zsh", dir, None).is_empty());
    }

    #[test]
    fn the_users_own_zdotdir_is_passed_on() {
        let env = env(&Target::Local, "zsh", Path::new("/s"), Some("/cfg".into()));
        assert_eq!(env["ORINOCO_USER_ZDOTDIR"], "/cfg");
    }

    /// Runs an interactive zsh with the hooks, as the app would.
    fn zsh(home: &Path, dir: &Path, script: &str) -> String {
        let out = Command::new("zsh")
            .arg("-il")
            .env_clear()
            .env("HOME", home)
            .env("PATH", "/usr/bin:/bin")
            .env("ZDOTDIR", dir)
            .env(iced_term::blocks::MARK_ENV, "tok")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .and_then(|mut child| {
                use std::io::Write;
                child.stdin.take().unwrap().write_all(script.as_bytes())?;
                child.wait_with_output()
            })
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    #[test]
    fn zsh_says_what_it_can_run_and_keeps_the_users_history() {
        let (_state, dir) = hooks();
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join(".zshrc"),
            "alias mio=ls\nmia() { :; }\n_oculta() { :; }\n",
        )
        .unwrap();
        // As macOS does in /etc/zshrc.
        zsh(home.path(), &dir, "exit\n");
        let known = std::fs::read_to_string(dir.join(NAMES)).unwrap();
        for name in ["mio", "mia", "ls", "cd", "while"] {
            assert!(known.lines().any(|n| n == name), "{name}");
        }
        assert!(!known.lines().any(|n| n == "_oculta"));
        let history = known.lines().next().unwrap();
        assert!(!history.starts_with(dir.to_str().unwrap()), "{history}");
    }

    #[test]
    fn commands_cannot_read_the_mark_token() {
        let (_state, dir) = hooks();
        let home = tempfile::tempdir().unwrap();
        let out = zsh(
            home.path(),
            &dir,
            "echo \"[$ORINOCO_MARK]\"\nenv | grep -c ORINOCO_MARK\nexit\n",
        );
        assert!(out.contains("[]\n"), "{out:?}");
        assert!(out.contains("\x070\n"), "{out:?}");
    }

    #[test]
    fn a_command_line_reaches_the_mark_whole() {
        let (_state, dir) = hooks();
        let home = tempfile::tempdir().unwrap();
        let out = zsh(
            home.path(),
            &dir,
            "echo 'a\tb
c' 50%
exit
",
        );
        // Percent-encoded: a later repeat types back the very same line.
        assert!(
            out.contains("\x1b]133;C;tok;echo 'a%09b%0Ac' 50%25\x07"),
            "{out:?}"
        );
    }

    #[test]
    fn a_real_zsh_marks_each_command_after_the_users_rc() {
        let (_state, dir) = hooks();
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join(".zshrc"), "PS1='$ '\necho rc-loaded\n").unwrap();
        let out = zsh(home.path(), &dir, "echo hola\nfalse\nexit\n");
        assert!(out.contains("rc-loaded"), "{out:?}");
        assert!(out.contains("\x1b]133;C;tok;echo hola\x07hola"), "{out:?}");
        assert!(out.contains("\x1b]133;D;tok;0\x07"), "{out:?}");
        assert!(
            out.contains("\x1b]133;C;tok;false\x07\x1b]133;D;tok;1\x07"),
            "{out:?}"
        );
        // The working directory (the test's own), with the host before it.
        let cwd = std::env::current_dir().unwrap().display().to_string();
        assert!(out.contains("\x1b]7;file://"), "{out:?}");
        let path = cwd.replace('%', "%25");
        assert!(
            out.contains(&format!("{path}\x07\x1b]133;A;tok\x07\x1b[H")),
            "{out:?}"
        );
    }

    #[test]
    fn after_startup_zdotdir_is_the_users_again() {
        let (_state, dir) = hooks();
        let home = tempfile::tempdir().unwrap();
        let out = zsh(
            home.path(),
            &dir,
            "echo \"zdotdir=${ZDOTDIR-unset}\"\nexit\n",
        );
        assert!(out.contains("zdotdir=unset"), "{out:?}");
    }
}
