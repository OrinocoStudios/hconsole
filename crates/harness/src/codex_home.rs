//! A private `CODEX_HOME`: the user's login and command rules linked, the
//! user's config kept except for MCP servers outside the allowlist, and
//! Codex's own skill listing off, because the harness index lists them.
//! Leaving `~/.codex` out also drops its AGENTS.md and hooks.

use std::io;
use std::path::Path;

use crate::home;

/// Codex features (as of codex 0.170) that start MCP servers or hooks of
/// their own; `codex features list` shows the current set.
pub const PROCESS_FEATURES: [&str; 4] = ["plugins", "remote_plugin", "apps", "hooks"];

pub fn prepare(home: &Path, user_codex_dir: &Path, enabled_mcps: &[String]) -> io::Result<()> {
    home::create_private_dir(home)?;
    home::link_login(home, user_codex_dir, "codex login")?;
    home::link_optional(home, user_codex_dir, "rules")?;

    let mut config = home::read_config(&user_codex_dir.join("config.toml"))?;
    home::keep_only(&mut config, "mcp_servers", enabled_mcps);
    // Run from the dir holding the user's codex dir (often `~`), Codex reads
    // that dir as project config, MCPs and hooks included, once the project
    // is trusted; codex-acp trusts the cwd unless an entry already says no.
    if let Some(owner) = user_codex_dir.parent() {
        let untrusted = toml::Table::from_iter([("trust_level".into(), "untrusted".into())]);
        home::table(&mut config, "projects").insert(owner.display().to_string(), untrusted.into());
    }
    home::table(&mut config, "skills").insert("include_instructions".into(), false.into());
    // Plugins and apps bring their own MCP servers (xcodebuildmcp and the
    // like, local processes) and hooks: only `enabled_mcps` may add any.
    let features = home::table(&mut config, "features");
    for feature in PROCESS_FEATURES {
        features.insert(feature.into(), false.into());
    }
    home::write_private(&home.join("config.toml"), &config.to_string())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn keeps_user_config_and_rules_but_only_allowed_mcps_and_no_native_skills() {
        let user = tempfile::tempdir().unwrap();
        fs::write(user.path().join("auth.json"), "{}").unwrap();
        fs::create_dir(user.path().join("rules")).unwrap();
        fs::write(
            user.path().join("config.toml"),
            "model = \"gpt\"\n[mcp_servers.context-mode]\ncommand = \"cm\"\n[mcp_servers.obsidian]\ncommand = \"ob\"\n",
        )
        .unwrap();
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("codex-home");

        prepare(&home, user.path(), &["obsidian".into()]).unwrap();

        assert!(
            home.join("auth.json")
                .symlink_metadata()
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            fs::read_link(home.join("rules")).unwrap(),
            user.path().join("rules")
        );
        let config: toml::Table = fs::read_to_string(home.join("config.toml"))
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(config["model"].as_str(), Some("gpt"));
        let mcps: Vec<&String> = config["mcp_servers"].as_table().unwrap().keys().collect();
        assert_eq!(mcps, ["obsidian"]);
        assert_eq!(
            config["skills"]["include_instructions"].as_bool(),
            Some(false)
        );
    }

    #[test]
    fn the_dir_holding_the_codex_dir_is_untrusted_so_its_config_stays_out() {
        let root = tempfile::tempdir().unwrap();
        let user = root.path().join(".codex");
        fs::create_dir(&user).unwrap();
        fs::write(user.join("auth.json"), "{}").unwrap();
        let repo = root.path().join("repo");
        fs::write(
            user.join("config.toml"),
            format!(
                "[projects.\"{}\"]\ntrust_level = \"trusted\"\n[projects.\"{}\"]\ntrust_level = \"trusted\"\n",
                root.path().display(),
                repo.display()
            ),
        )
        .unwrap();
        let home = root.path().join("state/codex-home");

        prepare(&home, &user, &[]).unwrap();

        let config: toml::Table = fs::read_to_string(home.join("config.toml"))
            .unwrap()
            .parse()
            .unwrap();
        let trust =
            |dir: &Path| config["projects"][&dir.display().to_string()]["trust_level"].as_str();
        assert_eq!(trust(root.path()), Some("untrusted"));
        assert_eq!(trust(&repo), Some("trusted"));
    }

    #[test]
    fn plugins_apps_and_hooks_are_off_so_no_process_starts_unasked() {
        let user = tempfile::tempdir().unwrap();
        fs::write(user.path().join("auth.json"), "{}").unwrap();
        fs::write(
            user.path().join("config.toml"),
            "[features]\nplugins = true\nhooks = true\nfast = true\n",
        )
        .unwrap();
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("codex-home");

        prepare(&home, user.path(), &[]).unwrap();

        let config: toml::Table = fs::read_to_string(home.join("config.toml"))
            .unwrap()
            .parse()
            .unwrap();
        for feature in PROCESS_FEATURES {
            assert_eq!(
                config["features"][feature].as_bool(),
                Some(false),
                "{feature}"
            );
        }
        assert_eq!(config["features"]["fast"].as_bool(), Some(true));
    }

    #[test]
    fn fails_clearly_without_login() {
        let user = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let err = prepare(home.path(), user.path(), &[]).unwrap_err();
        assert!(err.to_string().contains("codex login"), "{err}");
    }
}
