//! The agent accounts to choose from, and adding one: a folder of its own,
//! an entry in the config, and the CLI's login, which the user completes.

use config::lang::tr;
use config::say;
use std::path::Path;

use config::{Agent, Config, Profile};

use crate::drop::quote;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub name: String,
    /// The address it is signed in with, where the CLI keeps it readable
    /// (Claude). Logins themselves are never read.
    pub who: Option<String>,
    /// Whether someone signed in to it. The usual accounts always pass:
    /// their CLIs may keep the login elsewhere, and say so themselves.
    pub ready: bool,
}

impl Account {
    pub fn label(&self) -> String {
        match (&self.who, self.ready) {
            (Some(who), _) => format!("{} · {who}", self.name),
            (None, true) => self.name.clone(),
            (None, false) => say!("{} · not signed in", "{} · sin iniciar sesión", self.name),
        }
    }
}

/// Every account in the config, as its folder says it is now.
pub fn list(config: &Config, user_home: &Path) -> Vec<Account> {
    let account = |profile: Profile| {
        // Claude keeps this file beside its usual folder, but inside a
        // second account's.
        let dir = profile.home.as_deref();
        let who = (profile.agent == Agent::Claude)
            .then(|| claude_address(&dir.unwrap_or(user_home).join(".claude.json")))
            .flatten();
        let ready = match (dir, profile.agent) {
            (None, _) => true,
            (Some(_), Agent::Claude) => who.is_some(),
            (Some(dir), _) => dir.join("auth.json").exists(),
        };
        Account {
            name: profile.name,
            who,
            ready,
        }
    };
    config.profiles().into_iter().map(account).collect()
}

/// `allowed` with `name` switched on or off, out of `all`; `None` is no
/// limit. The last one cannot go.
pub fn toggled(
    allowed: Option<&[String]>,
    name: &str,
    all: &[String],
) -> Result<Option<Vec<String>>, &'static str> {
    let is_in = |n: &String| allowed.is_none_or(|names| names.contains(n));
    let now: Vec<String> = all
        .iter()
        .filter(|n| is_in(n) != (*n == name))
        .cloned()
        .collect();
    match now.len() {
        0 => Err(tr(
            "the tab needs at least one account",
            "la pestaña necesita al menos una cuenta",
        )),
        n if n == all.len() => Ok(None),
        _ => Ok(Some(now)),
    }
}

fn claude_address(path: &Path) -> Option<String> {
    let state: serde_json::Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    Some(state["oauthAccount"]["emailAddress"].as_str()?.to_owned())
}

/// A new account for `agent`: the first `<agent>-N` whose name and folder
/// nobody uses.
pub fn next(config: &Config, agent: Agent, user_home: &Path) -> Profile {
    let taken = config.profiles();
    (2..)
        .map(|n| format!("{}-{n}", agent.name()))
        .map(|name| Profile {
            home: Some(user_home.join(format!(".{name}"))),
            name,
            agent,
        })
        .find(|new| {
            let free = |p: &Profile| p.name != new.name && p.home != new.home;
            taken.iter().all(free) && new.home.as_deref().is_some_and(|dir| !dir.exists())
        })
        .expect("numbers do not run out")
}

/// The config file's `text` with `profile` added at its end, the rest left
/// as the user wrote it. A config without profiles means one per agent, so
/// those are written out too, or the new one would replace them.
pub fn added(text: &str, profile: &Profile) -> Result<String, String> {
    let before = Config::from_toml(text).map_err(|e| e.to_string())?;
    let mut wanted = before.profiles();
    let mut new = if before.profiles.is_empty() {
        wanted.clone()
    } else {
        Vec::new()
    };
    new.push(profile.clone());
    wanted.push(profile.clone());

    let mut text = text.to_owned();
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    for Profile { name, agent, home } in &new {
        let quoted = |s: &str| toml::Value::String(s.to_owned()).to_string();
        text += &format!(
            "\n[[profiles]]\nname = {}\nagent = {}\n",
            quoted(name),
            quoted(agent.name())
        );
        if let Some(home) = home {
            text += &format!("home = {}\n", quoted(&home.to_string_lossy()));
        }
    }
    let after = Config::from_toml(&text).map_err(|e| e.to_string())?;
    if after.profiles != wanted {
        return Err(tr(
            "could not add the account without touching the others",
            "no pude añadir la cuenta sin tocar las demás",
        )
        .into());
    }
    Ok(text)
}

/// Writes the config file whole or not at all, for this user only; a link
/// (dotfiles) stays one.
pub fn write(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let real = path.canonicalize().unwrap_or_else(|_| path.to_owned());
    harness::home::write_private(&real, text)
}

/// The command that signs in to `profile`.
pub fn login_command(profile: &Profile) -> String {
    let (var, login) = match profile.agent {
        Agent::Claude => ("CLAUDE_CONFIG_DIR", "claude auth login"),
        Agent::Codex => ("CODEX_HOME", "codex login"),
        Agent::Grok => ("GROK_HOME", "grok login"),
    };
    match &profile.home {
        Some(home) => format!("{var}={} {login}", quote(&home.to_string_lossy())),
        None => login.into(),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn second_claude(home: &Path) -> Profile {
        Profile {
            name: "claude-2".into(),
            agent: Agent::Claude,
            home: Some(home.join(".claude-2")),
        }
    }

    #[test]
    fn a_tab_is_limited_to_some_accounts_and_never_to_none() {
        let all = ["claude".to_owned(), "codex".to_owned()];
        let only = toggled(None, "codex", &all).unwrap();
        assert_eq!(only, Some(vec!["claude".to_owned()]));
        assert!(toggled(only.as_deref(), "claude", &all).is_err());
        assert_eq!(toggled(only.as_deref(), "codex", &all), Ok(None));
    }

    #[test]
    fn each_account_says_who_it_is_and_whether_it_is_signed_in() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let signed = |mail: &str| format!(r#"{{"oauthAccount":{{"emailAddress":"{mail}"}}}}"#);
        fs::write(home.join(".claude.json"), signed("uno@example.com")).unwrap();
        let mut config = Config {
            profiles: Config::default().profiles(),
            ..Config::default()
        };
        config.profiles.push(second_claude(home));
        config.profiles.push(Profile {
            name: "codex-2".into(),
            agent: Agent::Codex,
            home: Some(home.join(".codex-2")),
        });
        let labels = || -> Vec<_> { list(&config, home).iter().map(Account::label).collect() };
        assert_eq!(
            labels(),
            [
                "claude · uno@example.com",
                "codex",
                "grok",
                "claude-2 · not signed in",
                "codex-2 · not signed in",
            ]
        );
        for name in [".claude-2", ".codex-2"] {
            fs::create_dir(home.join(name)).unwrap();
        }
        fs::write(
            home.join(".claude-2/.claude.json"),
            signed("dos@example.com"),
        )
        .unwrap();
        fs::write(home.join(".codex-2/auth.json"), "{}").unwrap();
        assert_eq!(labels()[3..], ["claude-2 · dos@example.com", "codex-2"]);
    }

    #[test]
    fn a_new_account_takes_a_free_name_and_folder() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let mut config = Config::default();
        assert_eq!(next(&config, Agent::Claude, home), second_claude(home));
        config.profiles.push(second_claude(home));
        fs::create_dir(home.join(".claude-3")).unwrap();
        let profile = next(&config, Agent::Claude, home);
        assert_eq!(profile.name, "claude-4");
        assert_eq!(profile.home, Some(home.join(".claude-4")));
    }

    #[test]
    fn adding_keeps_the_file_and_the_usual_accounts() {
        let home = Path::new("/Users/me");
        let text = "# mío\n[ui]\nfont_size = 14\n";
        let once = added(text, &second_claude(home)).unwrap();
        assert!(once.starts_with(text), "{once}");
        let names = |text: &str| -> Vec<_> {
            let config = Config::from_toml(text).unwrap();
            config.profiles().into_iter().map(|p| p.name).collect()
        };
        assert_eq!(names(&once), ["claude", "codex", "grok", "claude-2"]);
        let third = Profile {
            name: "claude-3".into(),
            ..second_claude(home)
        };
        let twice = added(&once, &third).unwrap();
        assert_eq!(
            names(&twice),
            ["claude", "codex", "grok", "claude-2", "claude-3"]
        );
        // Works from no file at all; refuses to touch one it cannot extend.
        assert_eq!(names(&added("", &third).unwrap()).len(), 4);
        assert!(added("profiles = []\n", &third).is_err());
        assert!(added("[ui\n", &third).is_err());
    }

    #[test]
    fn a_linked_config_is_written_through_and_a_failed_write_keeps_it() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = tempfile::tempdir().unwrap();
        let (real, link) = (
            dir.path().join("dotfiles"),
            dir.path().join("cfg/config.toml"),
        );
        write(&link, "nuevo").unwrap();
        assert_eq!(fs::read_to_string(&link).unwrap(), "nuevo");
        fs::remove_file(&link).unwrap();
        fs::create_dir(&real).unwrap();
        fs::write(real.join("term.toml"), "viejo").unwrap();
        symlink(real.join("term.toml"), &link).unwrap();
        write(&link, "otro").unwrap();
        assert!(link.symlink_metadata().unwrap().is_symlink());
        assert_eq!(fs::read_to_string(real.join("term.toml")).unwrap(), "otro");

        fs::set_permissions(&real, fs::Permissions::from_mode(0o500)).unwrap();
        assert!(write(&link, "a medias").is_err());
        assert_eq!(fs::read_to_string(&link).unwrap(), "otro");
        fs::set_permissions(&real, fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[test]
    fn the_login_goes_to_the_accounts_own_folder() {
        let claude = second_claude(Path::new("/Users/me"));
        assert_eq!(
            login_command(&claude),
            "CLAUDE_CONFIG_DIR=/Users/me/.claude-2 claude auth login"
        );
        let codex = Profile {
            name: "codex-2".into(),
            agent: Agent::Codex,
            home: Some("/Users/my name/.codex-2".into()),
        };
        assert_eq!(
            login_command(&codex),
            "CODEX_HOME='/Users/my name/.codex-2' codex login"
        );
        assert_eq!(login_command(&Profile::of(Agent::Grok)), "grok login");
    }
}
