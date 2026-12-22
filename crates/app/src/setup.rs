//! What the app reads at start: config, profiles in relay order, and what
//! each tab runs.

use std::path::Path;

use config::Config;

/// The variables a Claude Code session sets for the programs it starts,
/// when this app was started from one: the agents and shells it opens must
/// not think they run inside that session. Started any other way, nothing
/// is dropped, so the user's own `CLAUDE_CODE_*` settings stay.
pub fn host_session_vars(names: impl IntoIterator<Item = String>) -> Vec<String> {
    let names: Vec<String> = names.into_iter().collect();
    if !names.iter().any(|n| n == "CLAUDECODE") {
        return Vec::new();
    }
    let ours = |n: &str| {
        matches!(n, "CLAUDECODE" | "CLAUDE_PID" | "CLAUDE_EFFORT")
            || ["CLAUDE_CODE_", "CLAUDE_AGENT_SDK_", "CLAUDE_PREVIEW_"]
                .iter()
                .any(|p| n.starts_with(p))
    };
    names.into_iter().filter(|n| ours(n)).collect()
}

/// Where a tab's shell runs.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Target {
    Local,
    Ssh(String),
}

impl std::fmt::Display for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Target::Local => f.write_str("local"),
            Target::Ssh(host) => write!(f, "ssh {host}"),
        }
    }
}

/// The config at `path`, whose language the app speaks from here on, with `~` meaning `user_home`; defaults when the
/// file does not exist.
pub fn load_config(path: &Path, user_home: &Path) -> Result<Config, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Config::from_toml(&text)
            .map(|config| {
                config::lang::speak(config.ui.language);
                config.resolved(user_home)
            })
            .map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Whether a font file named like `family` is in one of `dirs` (spaces and
/// case ignored): iced falls back silently, often to a proportional font.
pub fn font_found(family: &str, dirs: &[std::path::PathBuf]) -> bool {
    let squash = |s: &str| s.replace(' ', "").to_lowercase();
    let family = squash(family);
    dirs.iter()
        .filter_map(|dir| std::fs::read_dir(dir).ok())
        .flatten()
        .flatten()
        .any(|entry| {
            // Linux keeps each family in a folder of its own. `file_type`
            // follows no links, so a loop of them ends here.
            entry.file_type().is_ok_and(|kind| kind.is_dir())
                && font_found(&family, &[entry.path()])
                || squash(&entry.file_name().to_string_lossy()).starts_with(&family)
        })
}

/// Where this system keeps its fonts.
pub fn font_dirs(home: &Path) -> Vec<std::path::PathBuf> {
    if cfg!(target_os = "macos") {
        vec![
            "/System/Library/Fonts".into(),
            "/Library/Fonts".into(),
            home.join("Library/Fonts"),
        ]
    } else {
        vec![
            "/usr/share/fonts".into(),
            "/usr/local/share/fonts".into(),
            home.join(".local/share/fonts"),
            home.join(".fonts"),
        ]
    }
}

/// Program and args a tab runs for `target`, given the user's shell.
pub fn tab_command(target: &Target, shell: &str) -> (String, Vec<String>) {
    match target {
        Target::Local => (shell.into(), vec!["-l".into()]),
        Target::Ssh(host) => ("ssh".into(), vec![host.clone()]),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn a_font_is_found_by_its_file_name() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("JetBrainsMono-Regular.ttf"), "").unwrap();
        fs::write(dir.path().join("Menlo.ttc"), "").unwrap();
        fs::create_dir_all(dir.path().join("truetype/hack")).unwrap();
        fs::write(dir.path().join("truetype/hack/Hack-Regular.ttf"), "").unwrap();
        assert!(
            font_found("Hack", &[dir.path().into()]),
            "in a folder of its own"
        );
        let dirs = [dir.path().to_path_buf()];
        assert!(font_found("JetBrains Mono", &dirs));
        assert!(font_found("menlo", &dirs));
        assert!(!font_found("Fira Code", &dirs));
        assert!(!font_found("Menlo", &[dir.path().join("missing")]));
    }

    fn names(vars: &[&str]) -> Vec<String> {
        vars.iter().map(|v| v.to_string()).collect()
    }

    #[test]
    fn started_inside_a_claude_code_session_its_vars_are_dropped() {
        let dropped = host_session_vars(names(&[
            "CLAUDECODE",
            "CLAUDE_CODE_SESSION_ID",
            "CLAUDE_AGENT_SDK_VERSION",
            "CLAUDE_PID",
            "CLAUDE_CONFIG_DIR",
            "HOME",
        ]));
        assert_eq!(
            dropped,
            names(&[
                "CLAUDECODE",
                "CLAUDE_CODE_SESSION_ID",
                "CLAUDE_AGENT_SDK_VERSION",
                "CLAUDE_PID",
            ])
        );
    }

    #[test]
    fn started_outside_one_the_user_claude_vars_stay() {
        assert!(host_session_vars(names(&["CLAUDE_CODE_USE_BEDROCK", "HOME"])).is_empty());
    }

    #[test]
    fn a_missing_config_is_the_default() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            load_config(&dir.path().join("nope.toml"), dir.path()).unwrap(),
            Config::default()
        );
    }

    #[test]
    fn a_broken_config_says_where() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        fs::write(&file, "agent = [").unwrap();
        let err = load_config(&file, dir.path()).unwrap_err();
        assert!(err.contains("config.toml"), "{err}");
    }

    #[test]
    fn a_local_tab_runs_a_login_shell_and_an_ssh_tab_runs_ssh() {
        assert_eq!(
            tab_command(&Target::Local, "/bin/zsh"),
            ("/bin/zsh".into(), vec!["-l".into()])
        );
        assert_eq!(
            tab_command(&Target::Ssh("homelab".into()), "/bin/zsh"),
            ("ssh".into(), vec!["homelab".into()])
        );
    }
}
