//! A private `GROK_HOME` for one session: the user's login is linked, never
//! copied, and the harness owns the config (rules, skills, compat).
//!
//! Grok ignores `--rules` and `--system-prompt` under `agent stdio`, and its
//! `GROK_CONFIG` overlay only accepts models/features/toolset, so the home
//! directory is the one place to set these.

use std::fs;
use std::io;
use std::path::Path;

pub fn prepare(
    home: &Path,
    user_grok_dir: &Path,
    preamble: &str,
    disabled_skills: &[String],
) -> io::Result<()> {
    let user_auth = user_grok_dir.join("auth.json");
    if !user_auth.exists() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("{} not found: run `grok login` first", user_auth.display()),
        ));
    }

    let rules = home.join("rules");
    fs::create_dir_all(&rules)?;
    fs::write(rules.join("harness.md"), preamble)?;

    let auth = home.join("auth.json");
    match auth.symlink_metadata() {
        Ok(meta) if meta.file_type().is_symlink() => fs::remove_file(&auth)?,
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!(
                    "{} is not a symlink; refusing to replace it",
                    auth.display()
                ),
            ));
        }
        Err(_) => {}
    }
    std::os::unix::fs::symlink(&user_auth, &auth)?;

    let user_config = match fs::read_to_string(user_grok_dir.join("config.toml")) {
        Ok(text) => text
            .parse()
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => toml::Table::new(),
        Err(e) => return Err(e),
    };
    fs::write(
        home.join("config.toml"),
        harness_config(user_config, &rules, disabled_skills).to_string(),
    )
}

/// The user's Grok config with the harness's keys laid over it: foreign
/// harness sources off, the harness rules dir and disabled skills appended.
fn harness_config(
    mut config: toml::Table,
    rules: &Path,
    disabled_skills: &[String],
) -> toml::Table {
    let off = |keys: &[&str]| -> toml::Value {
        keys.iter()
            .map(|k| (k.to_string(), false.into()))
            .collect::<toml::Table>()
            .into()
    };
    let compat = table(&mut config, "compat");
    for agent in ["claude", "cursor"] {
        compat.insert(
            agent.into(),
            off(&["hooks", "skills", "agents", "rules", "mcps"]),
        );
    }
    compat.insert("codex".into(), off(&["hooks", "skills"]));

    append(
        table(&mut config, "paths"),
        "extra_rule_dirs",
        [rules.display().to_string()],
    );
    append(
        table(&mut config, "skills"),
        "disabled",
        disabled_skills.iter().cloned(),
    );
    config
}

/// `config[key]` as a table, replacing whatever non-table was there.
fn table<'a>(config: &'a mut toml::Table, key: &str) -> &'a mut toml::Table {
    let entry = config
        .entry(key)
        .or_insert_with(|| toml::Table::new().into());
    if !entry.is_table() {
        *entry = toml::Table::new().into();
    }
    let toml::Value::Table(table) = entry else {
        unreachable!()
    };
    table
}

/// Appends `items` to the array `table[key]`, skipping ones already there.
fn append(table: &mut toml::Table, key: &str, items: impl IntoIterator<Item = String>) {
    let entry = table
        .entry(key)
        .or_insert_with(|| toml::Value::Array(vec![]));
    if !entry.is_array() {
        *entry = toml::Value::Array(vec![]);
    }
    let toml::Value::Array(list) = entry else {
        unreachable!()
    };
    for item in items.into_iter().map(toml::Value::from) {
        if !list.contains(&item) {
            list.push(item);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_login_and_writes_rules_and_config() {
        let user = tempfile::tempdir().unwrap();
        fs::write(user.path().join("auth.json"), "{}").unwrap();
        let home = tempfile::tempdir().unwrap();

        prepare(
            home.path(),
            user.path(),
            "Start with [OH].",
            &["hyperframes".into()],
        )
        .unwrap();

        let auth = home.path().join("auth.json");
        assert!(auth.symlink_metadata().unwrap().file_type().is_symlink());
        assert_eq!(fs::read_link(&auth).unwrap(), user.path().join("auth.json"));
        assert_eq!(
            fs::read_to_string(home.path().join("rules/harness.md")).unwrap(),
            "Start with [OH]."
        );

        let config: toml::Table = fs::read_to_string(home.path().join("config.toml"))
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(
            config["skills"]["disabled"].as_array().unwrap()[0].as_str(),
            Some("hyperframes")
        );
        assert_eq!(config["compat"]["claude"]["hooks"].as_bool(), Some(false));
        assert_eq!(
            config["paths"]["extra_rule_dirs"].as_array().unwrap()[0].as_str(),
            home.path().join("rules").to_str()
        );
    }

    #[test]
    fn keeps_user_config_and_merges_lists() {
        let user = tempfile::tempdir().unwrap();
        fs::write(user.path().join("auth.json"), "{}").unwrap();
        fs::write(
            user.path().join("config.toml"),
            "[permission]\ndeny = [\"Bash(rm -rf *)\"]\n[skills]\ndisabled = [\"old\"]\n[paths]\nextra_rule_dirs = [\"/mine\"]\n",
        )
        .unwrap();
        let home = tempfile::tempdir().unwrap();

        prepare(home.path(), user.path(), "p", &["new".into()]).unwrap();

        let config: toml::Table = fs::read_to_string(home.path().join("config.toml"))
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(
            config["permission"]["deny"].as_array().unwrap()[0].as_str(),
            Some("Bash(rm -rf *)")
        );
        let strings = |v: &toml::Value| -> Vec<String> {
            v.as_array()
                .unwrap()
                .iter()
                .map(|s| s.as_str().unwrap().to_owned())
                .collect()
        };
        assert_eq!(strings(&config["skills"]["disabled"]), ["old", "new"]);
        assert_eq!(
            strings(&config["paths"]["extra_rule_dirs"]),
            [
                "/mine".to_owned(),
                home.path().join("rules").display().to_string()
            ]
        );
    }

    #[test]
    fn fails_clearly_without_login() {
        let user = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let err = prepare(home.path(), user.path(), "p", &[]).unwrap_err();
        assert!(err.to_string().contains("grok login"), "{err}");
    }

    #[test]
    fn refuses_to_replace_a_real_auth_file() {
        let user = tempfile::tempdir().unwrap();
        fs::write(user.path().join("auth.json"), "{}").unwrap();
        let home = tempfile::tempdir().unwrap();
        fs::write(home.path().join("auth.json"), "real").unwrap();
        assert!(prepare(home.path(), user.path(), "p", &[]).is_err());
        assert_eq!(
            fs::read_to_string(home.path().join("auth.json")).unwrap(),
            "real"
        );
    }

    #[test]
    fn preparing_twice_is_fine() {
        let user = tempfile::tempdir().unwrap();
        fs::write(user.path().join("auth.json"), "{}").unwrap();
        let home = tempfile::tempdir().unwrap();
        prepare(home.path(), user.path(), "a", &[]).unwrap();
        prepare(home.path(), user.path(), "b", &[]).unwrap();
        assert_eq!(
            fs::read_to_string(home.path().join("rules/harness.md")).unwrap(),
            "b"
        );
    }
}
