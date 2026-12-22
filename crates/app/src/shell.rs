//! Shell hooks for command blocks. A local zsh starts with `ZDOTDIR` set to
//! a folder of ours. Its startup files run the user's own ones first, then
//! add hooks that print OSC 133 marks around each command (see
//! `iced_term::blocks`). At the end of `.zshrc`, `ZDOTDIR` is back to the
//! user's, so `.zlogin` and child shells are untouched. A bash outside a Mac
//! starts with `--rcfile` naming a file of ours that does the same.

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

/// As [`ZSHRC`], for bash 4.4 or later: `PS0` is what it prints between
/// reading a command and running it.
const BASHRC: &str = r#"# orinoco-term: the user's startup file runs first, then the command marks.
_ot_dir=${BASH_SOURCE[0]%/*}
[[ -r ~/.bashrc ]] && source ~/.bashrc
{
  builtin printf '%s\n' "$HISTFILE"
  builtin compgen -c | command grep -v '^_'
} >| "$_ot_dir/names" 2>/dev/null
unset _ot_dir
_ot_mark=$ORINOCO_MARK
unset ORINOCO_MARK
_ot_running=
# The mark takes the command from the history, so all of them must reach it.
# What the user keeps out of theirs is deleted once it ran.
_ot_ignore=$HISTIGNORE
unset HISTIGNORE
case :$HISTCONTROL: in
  *:ignorespace:* | *:ignoreboth:*)
    _ot_ignore=" *${_ot_ignore:+:$_ot_ignore}"
    HISTCONTROL=${HISTCONTROL//ignoreboth/ignoredups}
    HISTCONTROL=${HISTCONTROL//ignorespace/}
    ;;
esac
_ot_enc() {
  REPLY=${1//\%/%25}
  [[ $REPLY == *[[:cntrl:]]* ]] || return 0
  local i byte code
  for i in {1..31} 127; do
    builtin printf -v byte '\\x%02x' $i
    builtin printf -v byte "$byte"
    builtin printf -v code '%%%02X' $i
    REPLY=${REPLY//"$byte"/$code}
  done
}
# The last history entry: its number into _ot_at, its line into REPLY.
_ot_entry() {
  _ot_at= REPLY=
  [[ -o history ]] || return 0
  REPLY=$(HISTTIMEFORMAT= builtin history 1)
  _ot_at=${REPLY%%[^ 0-9]*} _ot_at=${_ot_at# *} _ot_at=${_ot_at// /}
  REPLY=${REPLY#*[0-9][* ] }
}
_ot_forget() {
  local pattern patterns
  [[ -n $_ot_ignore ]] || return 0
  _ot_entry
  IFS=: builtin read -ra patterns <<< "$_ot_ignore"
  for pattern in "${patterns[@]}"; do
    if [[ -n $_ot_at && $REPLY == $pattern ]]; then
      builtin history -d "$_ot_at"
      return 0
    fi
  done
}
_ot_precmd() {
  local code=$? REPLY _ot_at
  if [[ -n $_ot_running ]]; then
    builtin printf '\e]133;D;%s;%s\a' "$_ot_mark" $code
    _ot_forget
  fi
  _ot_running=
  _ot_enc "$PWD"
  builtin printf '\e]7;file://%s%s\a' "$HOSTNAME" "$REPLY"
  builtin printf '\e]133;A;%s\a\e[H\e[2J\e[3J' "$_ot_mark"
  return $code
}
_ot_preexec() {
  local REPLY _ot_at
  _ot_entry
  _ot_enc "$REPLY"
  builtin printf '\e]133;C;%s;%s\a' "$_ot_mark" "$REPLY"
}
if ((BASH_VERSINFO[0] * 100 + BASH_VERSINFO[1] >= 404)); then
  PROMPT_COMMAND="_ot_precmd${PROMPT_COMMAND:+$'\n'$PROMPT_COMMAND}"
  # The empty substring is there to set the flag in this shell, not in the
  # substitution's.
  PS0='${_ot_mark:$((_ot_running=1,0)):0}$(_ot_preexec)'$PS0
fi
"#;

/// The file in the hooks' folder where the shell writes what it can run.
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
        ("bashrc", BASHRC),
    ] {
        harness::home::write_private(&dir.join(name), body)?;
    }
    Ok(dir)
}

/// The shells that can carry the hooks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Zsh,
    Bash,
}

impl Kind {
    /// A Mac's own bash is too old for the marks.
    pub fn of(shell: &str) -> Option<Self> {
        match Path::new(shell).file_name()?.to_str()? {
            "zsh" => Some(Kind::Zsh),
            "bash" if !cfg!(target_os = "macos") => Some(Kind::Bash),
            _ => None,
        }
    }
}

/// How a shell starts with the hooks.
#[derive(Debug, PartialEq, Eq)]
pub struct Hooked {
    pub args: Vec<String>,
    pub env: HashMap<String, String>,
}

/// How a tab's shell starts to print block marks; `None` for one that
/// cannot. `user_zdotdir` is the app's own `ZDOTDIR`.
pub fn hooked(
    target: &Target,
    shell: &str,
    hooks: &Path,
    user_zdotdir: Option<String>,
) -> Option<Hooked> {
    if *target != Target::Local {
        return None;
    }
    Some(match Kind::of(shell)? {
        Kind::Zsh => {
            let mut env = HashMap::from([("ZDOTDIR".to_owned(), hooks.display().to_string())]);
            env.extend(user_zdotdir.map(|user| ("ORINOCO_USER_ZDOTDIR".to_owned(), user)));
            Hooked {
                args: vec!["-l".into()],
                env,
            }
        }
        Kind::Bash => Hooked {
            args: vec![
                "--rcfile".into(),
                hooks.join("bashrc").display().to_string(),
                "-i".into(),
            ],
            env: HashMap::new(),
        },
    })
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
    fn only_a_local_shell_gets_the_hooks() {
        let dir = Path::new("/state/zsh");
        let local = hooked(&Target::Local, "/bin/zsh", dir, None).unwrap();
        assert_eq!(local.args, ["-l"]);
        assert_eq!(
            local.env,
            HashMap::from([("ZDOTDIR".into(), "/state/zsh".into())])
        );
        let bash = hooked(&Target::Local, "/bin/bash", dir, None);
        assert_eq!(bash.is_none(), cfg!(target_os = "macos"));
        assert!(hooked(&Target::Local, "/usr/bin/fish", dir, None).is_none());
        assert!(hooked(&Target::Ssh("h".into()), "/bin/zsh", dir, None).is_none());
    }

    #[test]
    fn the_users_own_zdotdir_is_passed_on() {
        let start = hooked(&Target::Local, "zsh", Path::new("/s"), Some("/cfg".into()));
        assert_eq!(start.unwrap().env["ORINOCO_USER_ZDOTDIR"], "/cfg");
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

    /// Bash with the hooks on a terminal, as the app runs it: `script` gives
    /// it one, since a bash on a pipe has no history nor `PS0`.
    #[cfg(target_os = "linux")]
    fn bash(home: &Path, dir: &Path, typed: &str) -> String {
        let line = format!("bash --rcfile {}/bashrc -i", dir.display());
        let mut child = Command::new("script")
            .args(["-qec", &line, "/dev/null"])
            .env_clear()
            .env("HOME", home)
            .env("PATH", "/usr/bin:/bin")
            .env("TERM", "xterm-256color")
            .env(iced_term::blocks::MARK_ENV, "tok")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        use std::io::Write;
        let mut stdin = child.stdin.take().unwrap();
        for line in typed.split_inclusive('\r') {
            std::thread::sleep(std::time::Duration::from_millis(300));
            stdin.write_all(line.as_bytes()).unwrap();
        }
        let out = child.wait_with_output().unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_real_bash_marks_each_command_after_the_users_rc() {
        let (_state, dir) = hooks();
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join(".bashrc"),
            "PS1='$ '\necho rc-loaded\nalias mio=ls\nPROMPT_COMMAND='echo \"was $?\"'\n",
        )
        .unwrap();
        let out = bash(
            home.path(),
            &dir,
            "echo hola 50%\rfalse\recho \"[$ORINOCO_MARK]\"\rexit\r",
        );
        assert!(out.contains("rc-loaded"), "{out:?}");
        assert!(
            out.contains("\x1b]133;C;tok;echo hola 50%25\x07hola 50%"),
            "{out:?}"
        );
        assert!(out.contains("\x1b]133;D;tok;0\x07"), "{out:?}");
        assert!(out.contains("\x1b]133;D;tok;1\x07"), "{out:?}");
        assert!(out.contains("was 1"), "the user's own prompt: {out:?}");
        assert!(out.contains("\x07[]\r\n"), "no token to read: {out:?}");
        let known = std::fs::read_to_string(dir.join(NAMES)).unwrap();
        assert!(known.lines().next().unwrap().ends_with(".bash_history"));
        for name in ["mio", "ls", "cd", "while"] {
            assert!(known.lines().any(|n| n == name), "{name}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn bash_keeps_out_of_the_history_what_the_user_does() {
        let (_state, dir) = hooks();
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join(".bashrc"),
            "HISTCONTROL=ignoreboth\nHISTIGNORE='pwd:bg'\n",
        )
        .unwrap();
        let out = bash(
            home.path(),
            &dir,
            "echo uno\r echo secreto\rpwd\recho dos\rexit\r",
        );
        for command in ["echo uno", " echo secreto", "pwd", "echo dos"] {
            assert!(
                out.contains(&format!("\x1b]133;C;tok;{command}\x07")),
                "{command}: {out:?}"
            );
        }
        let history = std::fs::read_to_string(home.path().join(".bash_history")).unwrap();
        assert_eq!(history, "echo uno\necho dos\nexit\n");
    }
}
