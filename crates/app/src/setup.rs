//! What the app reads at start: config, profiles in relay order, and what
//! each tab runs.

use std::path::Path;

use config::Config;

/// Where a tab's shell runs.
#[derive(Debug, Clone, PartialEq, Eq)]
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

/// The config at `path`; defaults when the file does not exist.
pub fn load_config(path: &Path) -> Result<Config, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Config::from_toml(&text).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
        Err(e) => Err(format!("{}: {e}", path.display())),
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
    fn a_missing_config_is_the_default() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            load_config(&dir.path().join("nope.toml")).unwrap(),
            Config::default()
        );
    }

    #[test]
    fn a_broken_config_says_where() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        fs::write(&file, "agent = [").unwrap();
        let err = load_config(&file).unwrap_err();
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
