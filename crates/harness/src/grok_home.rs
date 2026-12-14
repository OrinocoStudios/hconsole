//! A private `GROK_HOME`: the user's login linked, the user's config kept,
//! and the harness's keys laid over it (rules, skills, plugins, compat).
//!
//! Grok ignores `--rules` and `--system-prompt` under `agent stdio`, and its
//! `GROK_CONFIG` overlay only accepts models/features/toolset, so the home
//! directory is the one place to set these.

use std::fs;
use std::io;
use std::path::Path;

use serde_json::Value;

use crate::home;

#[derive(Hash)]
pub struct GrokSetup<'a> {
    pub preamble: &'a str,
    pub disabled_skills: &'a [String],
    /// Plugins that start MCP servers or hooks (see [`process_plugins`]).
    pub process_plugins: &'a [String],
    /// MCP server and plugin names the user allows.
    pub enabled_mcps: &'a [String],
}

pub fn prepare(home: &Path, user_grok_dir: &Path, setup: &GrokSetup) -> io::Result<()> {
    home::create_private_dir(home)?;
    home::link_login(home, user_grok_dir, "grok login")?;
    home::link_optional(home, user_grok_dir, "mcp_credentials.json")?;
    let rules = home.join("rules");
    fs::create_dir_all(&rules)?;
    home::write_private(&rules.join("harness.md"), setup.preamble)?;

    let mut config = home::read_config(&user_grok_dir.join("config.toml"))?;
    home::keep_only(&mut config, "mcp_servers", setup.enabled_mcps);
    turn_off_foreign_sources(home::table(&mut config, "compat"));
    home::append(
        home::table(&mut config, "paths"),
        "extra_rule_dirs",
        [rules.display().to_string().into()],
    );
    home::append(
        home::table(&mut config, "skills"),
        "disabled",
        setup
            .disabled_skills
            .iter()
            .map(|name| name.as_str().into()),
    );
    let blocked = setup
        .process_plugins
        .iter()
        .filter(|p| !setup.enabled_mcps.contains(p));
    home::append(
        home::table(&mut config, "plugins"),
        "disabled",
        blocked.map(|p| p.as_str().into()),
    );
    home::write_private(&home.join("config.toml"), &config.to_string())
}

/// What Grok picks up from other agents' homes, forced off because it starts
/// processes or adds context the harness does not control. Their skills are
/// left as the user set them; the harness's disabled list governs those.
fn turn_off_foreign_sources(compat: &mut toml::Table) {
    const OFF: [(&str, &[&str]); 3] = [
        ("claude", &["hooks", "agents", "rules", "mcps"]),
        ("cursor", &["hooks", "agents", "rules", "mcps", "skills"]),
        ("codex", &["hooks"]),
    ];
    for (agent, keys) in OFF {
        let sources = home::table(compat, agent);
        for key in keys {
            sources.insert((*key).into(), false.into());
        }
    }
}

/// Plugins in `grok inspect --json` that start MCP servers or hooks; the
/// ones that only bring skills stay, so the skill list alone governs them.
pub fn process_plugins(inspect_json: &str) -> Vec<String> {
    let Ok(inspect) = serde_json::from_str::<Value>(inspect_json) else {
        return Vec::new();
    };
    let plugins = inspect["plugins"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    plugins
        .iter()
        .filter(|p| {
            p["provides"]["hooks"] == true || p["provides"]["mcpServers"].as_u64().unwrap_or(0) > 0
        })
        .filter_map(|p| p["name"].as_str().map(str::to_owned))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup<'a>(preamble: &'a str, disabled: &'a [String]) -> GrokSetup<'a> {
        GrokSetup {
            preamble,
            disabled_skills: disabled,
            process_plugins: &[],
            enabled_mcps: &[],
        }
    }

    fn user_dir(config: &str) -> tempfile::TempDir {
        let user = tempfile::tempdir().unwrap();
        fs::write(user.path().join("auth.json"), "{}").unwrap();
        fs::write(user.path().join("config.toml"), config).unwrap();
        user
    }

    fn written(home: &Path) -> toml::Table {
        fs::read_to_string(home.join("config.toml"))
            .unwrap()
            .parse()
            .unwrap()
    }

    #[test]
    fn writes_rules_compat_and_disabled_skills() {
        let user = user_dir("");
        let home = tempfile::tempdir().unwrap();

        prepare(
            home.path(),
            user.path(),
            &setup("Start with [OH].", &["hyperframes".into()]),
        )
        .unwrap();

        assert_eq!(
            fs::read_to_string(home.path().join("rules/harness.md")).unwrap(),
            "Start with [OH]."
        );
        assert!(
            home.path()
                .join("auth.json")
                .symlink_metadata()
                .unwrap()
                .file_type()
                .is_symlink()
        );
        let config = written(home.path());
        assert_eq!(
            config["skills"]["disabled"],
            toml::Value::from(vec!["hyperframes"])
        );
        assert_eq!(config["compat"]["claude"]["hooks"].as_bool(), Some(false));
        assert!(
            config["compat"]["claude"].get("skills").is_none(),
            "Claude skills must stay visible"
        );
        assert_eq!(config["compat"]["cursor"]["skills"].as_bool(), Some(false));
        assert_eq!(
            config["paths"]["extra_rule_dirs"],
            toml::Value::from(vec![home.path().join("rules").display().to_string()])
        );
    }

    #[test]
    fn keeps_user_config_and_merges_lists() {
        let user = user_dir(
            "[permission]\ndeny = [\"Bash(rm -rf *)\"]\n[skills]\ndisabled = [\"old\"]\n[paths]\nextra_rule_dirs = [\"/mine\"]\n",
        );
        let home = tempfile::tempdir().unwrap();

        prepare(home.path(), user.path(), &setup("p", &["new".into()])).unwrap();

        let config = written(home.path());
        assert_eq!(
            config["permission"]["deny"],
            toml::Value::from(vec!["Bash(rm -rf *)"])
        );
        assert_eq!(
            config["skills"]["disabled"],
            toml::Value::from(vec!["old", "new"])
        );
        assert_eq!(
            config["paths"]["extra_rule_dirs"],
            toml::Value::from(vec![
                "/mine".to_owned(),
                home.path().join("rules").display().to_string()
            ])
        );
    }

    #[test]
    fn disables_process_plugins_and_mcps_outside_the_allowlist() {
        let user =
            user_dir("[mcp_servers.a]\ncommand = \"a\"\n[mcp_servers.obsidian]\ncommand = \"o\"\n");
        let home = tempfile::tempdir().unwrap();
        let installed = ["context-mode".to_owned(), "engram".to_owned()];
        let enabled = ["engram".to_owned(), "obsidian".to_owned()];

        prepare(
            home.path(),
            user.path(),
            &GrokSetup {
                preamble: "p",
                disabled_skills: &[],
                process_plugins: &installed,
                enabled_mcps: &enabled,
            },
        )
        .unwrap();

        let config = written(home.path());
        assert_eq!(
            config["plugins"]["disabled"],
            toml::Value::from(vec!["context-mode"])
        );
        let mcps: Vec<&String> = config["mcp_servers"].as_table().unwrap().keys().collect();
        assert_eq!(mcps, ["obsidian"]);
    }

    #[test]
    fn preparing_twice_is_fine() {
        let user = user_dir("");
        let home = tempfile::tempdir().unwrap();
        prepare(home.path(), user.path(), &setup("a", &[])).unwrap();
        prepare(home.path(), user.path(), &setup("b", &[])).unwrap();
        assert_eq!(
            fs::read_to_string(home.path().join("rules/harness.md")).unwrap(),
            "b"
        );
    }

    #[test]
    fn fails_clearly_without_login() {
        let user = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let err = prepare(home.path(), user.path(), &setup("p", &[])).unwrap_err();
        assert!(err.to_string().contains("grok login"), "{err}");
    }

    #[test]
    fn picks_plugins_that_start_processes() {
        let json = r#"{"plugins": [
            {"name": "atlassian-mcp", "provides": {"skills": 15, "hooks": false, "mcpServers": 1}},
            {"name": "orinoco-ventas", "provides": {"skills": 3, "hooks": false, "mcpServers": 0}},
            {"name": "sub-meter", "provides": {"hooks": true}}
        ]}"#;
        assert_eq!(process_plugins(json), ["atlassian-mcp", "sub-meter"]);
        assert!(process_plugins("not json").is_empty());
    }

    #[test]
    fn isolation_keys_win_over_the_user_but_skills_stay_theirs() {
        let user = user_dir("[compat.claude]\nskills = false\nmcps = true\nhooks = true\n");
        let home = tempfile::tempdir().unwrap();
        prepare(home.path(), user.path(), &setup("p", &[])).unwrap();
        let config = written(home.path());
        assert_eq!(config["compat"]["claude"]["skills"].as_bool(), Some(false));
        assert_eq!(config["compat"]["claude"]["mcps"].as_bool(), Some(false));
        assert_eq!(config["compat"]["claude"]["hooks"].as_bool(), Some(false));
    }

    #[test]
    fn links_mcp_credentials_when_the_user_has_them() {
        let user = user_dir("");
        fs::write(user.path().join("mcp_credentials.json"), "{}").unwrap();
        let home = tempfile::tempdir().unwrap();
        prepare(home.path(), user.path(), &setup("p", &[])).unwrap();
        assert_eq!(
            fs::read_link(home.path().join("mcp_credentials.json")).unwrap(),
            user.path().join("mcp_credentials.json")
        );
    }
}
