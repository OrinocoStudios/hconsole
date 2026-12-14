//! A private `CODEX_HOME`: the user's login and command rules linked, the
//! user's config kept except for MCP servers outside the allowlist, and
//! Codex's own skill listing off, because the harness index lists them.
//! Leaving `~/.codex` out also drops its AGENTS.md and hooks.

use std::io;
use std::path::Path;

use crate::home;

pub fn prepare(home: &Path, user_codex_dir: &Path, enabled_mcps: &[String]) -> io::Result<()> {
    home::create_private_dir(home)?;
    home::link_login(home, user_codex_dir, "codex login")?;
    home::link_optional(home, user_codex_dir, "rules")?;

    let mut config = home::read_config(&user_codex_dir.join("config.toml"))?;
    home::keep_only(&mut config, "mcp_servers", enabled_mcps);
    home::table(&mut config, "skills").insert("include_instructions".into(), false.into());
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
    fn fails_clearly_without_login() {
        let user = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let err = prepare(home.path(), user.path(), &[]).unwrap_err();
        assert!(err.to_string().contains("codex login"), "{err}");
    }
}
