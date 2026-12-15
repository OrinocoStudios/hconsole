//! Shared pieces of a private agent home (`GROK_HOME`, `CODEX_HOME`): the
//! user's login and rules linked in, never copied, and the user's TOML
//! config edited before the harness writes it back. The written config can
//! hold MCP tokens, so the home is 0700 and the files 0600.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// `path` with a leading `~` meaning the user's home.
pub fn expand(path: &Path, user_home: &Path) -> PathBuf {
    match path.strip_prefix("~") {
        Ok(rest) => user_home.join(rest),
        Err(_) => path.to_path_buf(),
    }
}

pub fn create_private_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
}

/// Writes `text` to `path` owner-only, through a staged file renamed into
/// place, so a reader never sees half a file.
pub fn write_private(path: &Path, text: &str) -> io::Result<()> {
    let staged = staged(path);
    let written = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&staged)
        .and_then(|mut file| file.write_all(text.as_bytes()));
    finish(written, &staged, path)
}

/// Links `user_dir/auth.json` into `home`; without it the agent has no login.
pub fn link_login(home: &Path, user_dir: &Path, login_hint: &str) -> io::Result<()> {
    let user_auth = user_dir.join("auth.json");
    if !user_auth.exists() {
        return Err(not_found(&user_auth, login_hint));
    }
    replace_link(&user_auth, &home.join("auth.json"))
}

/// The error for a missing login: what is missing and the command that
/// makes it.
pub fn not_found(path: &Path, login_command: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        format!("{} not found: run `{login_command}` first", path.display()),
    )
}

/// Links `user_dir/name` into `home` when the user has it.
pub fn link_optional(home: &Path, user_dir: &Path, name: &str) -> io::Result<()> {
    let target = user_dir.join(name);
    if !target.exists() {
        return Ok(());
    }
    replace_link(&target, &home.join(name))
}

/// Points `link` at `target`, replacing only a previous link, never a file
/// or directory the user may have put there.
fn replace_link(target: &Path, link: &Path) -> io::Result<()> {
    match link.symlink_metadata() {
        Ok(meta) if !meta.file_type().is_symlink() => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!(
                    "{} is not a symlink; refusing to replace it",
                    link.display()
                ),
            ));
        }
        Ok(_) if fs::read_link(link)? == target => return Ok(()),
        _ => {}
    }
    let staged = staged(link);
    finish(symlink(target, &staged), &staged, link)
}

/// A unique sibling of `path`, so sessions preparing the same home at once
/// never write to the same file.
fn staged(path: &Path) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    path.with_extension(format!("staged-{}-{n}", std::process::id()))
}

/// Renames `staged` over `path` once it is ready, or removes it.
fn finish(ready: io::Result<()>, staged: &Path, path: &Path) -> io::Result<()> {
    let result = ready.and_then(|()| fs::rename(staged, path));
    if result.is_err() {
        let _ = fs::remove_file(staged);
    }
    result
}

/// The user's TOML config at `path`, or an empty table when there is none.
pub fn read_config(path: &Path) -> io::Result<toml::Table> {
    match fs::read_to_string(path) {
        Ok(text) => text
            .parse()
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(toml::Table::new()),
        Err(e) => Err(e),
    }
}

/// `config[key]` as a table, replacing whatever non-table was there.
pub fn table<'a>(config: &'a mut toml::Table, key: &str) -> &'a mut toml::Table {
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
pub fn append(table: &mut toml::Table, key: &str, items: impl IntoIterator<Item = toml::Value>) {
    let entry = table
        .entry(key)
        .or_insert_with(|| toml::Value::Array(vec![]));
    if !entry.is_array() {
        *entry = toml::Value::Array(vec![]);
    }
    let toml::Value::Array(list) = entry else {
        unreachable!()
    };
    for item in items {
        if !list.contains(&item) {
            list.push(item);
        }
    }
}

/// Drops every entry of `config[key]` whose name is not in `allowed`.
pub fn keep_only(config: &mut toml::Table, key: &str, allowed: &[String]) {
    if let Some(toml::Value::Table(entries)) = config.get_mut(key) {
        entries.retain(|name, _| allowed.iter().any(|a| a == name));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn private_dir_and_file_are_owner_only() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("home");
        create_private_dir(&dir).unwrap();
        write_private(&dir.join("config.toml"), "a = 1").unwrap();
        write_private(&dir.join("config.toml"), "a = 2").unwrap();
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&dir.join("config.toml")), 0o600);
        assert_eq!(
            fs::read_to_string(dir.join("config.toml")).unwrap(),
            "a = 2"
        );
    }

    #[test]
    fn links_login_and_replaces_only_a_previous_link() {
        let user = tempfile::tempdir().unwrap();
        fs::write(user.path().join("auth.json"), "{}").unwrap();
        let home = tempfile::tempdir().unwrap();

        link_login(home.path(), user.path(), "x login").unwrap();
        link_login(home.path(), user.path(), "x login").unwrap();
        let auth = home.path().join("auth.json");
        assert_eq!(fs::read_link(&auth).unwrap(), user.path().join("auth.json"));

        fs::remove_file(&auth).unwrap();
        fs::write(&auth, "real").unwrap();
        assert!(link_login(home.path(), user.path(), "x login").is_err());
        assert_eq!(fs::read_to_string(&auth).unwrap(), "real");
    }

    #[test]
    fn missing_login_names_the_command() {
        let user = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let err = link_login(home.path(), user.path(), "grok login").unwrap_err();
        assert!(err.to_string().contains("grok login"), "{err}");
    }

    #[test]
    fn optional_link_skips_what_the_user_lacks() {
        let user = tempfile::tempdir().unwrap();
        fs::create_dir(user.path().join("rules")).unwrap();
        let home = tempfile::tempdir().unwrap();

        link_optional(home.path(), user.path(), "rules").unwrap();
        link_optional(home.path(), user.path(), "rules").unwrap();
        link_optional(home.path(), user.path(), "absent").unwrap();

        assert_eq!(
            fs::read_link(home.path().join("rules")).unwrap(),
            user.path().join("rules")
        );
        assert!(!home.path().join("absent").exists());
    }

    #[test]
    fn missing_config_is_empty() {
        assert!(
            read_config(Path::new("/no/such/config.toml"))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn append_creates_and_dedups() {
        let mut config = toml::Table::new();
        append(table(&mut config, "a"), "list", ["x".into(), "y".into()]);
        append(table(&mut config, "a"), "list", ["y".into(), "z".into()]);
        assert_eq!(config["a"]["list"], toml::Value::from(vec!["x", "y", "z"]));
    }

    #[test]
    fn keep_only_filters_named_entries() {
        let mut config: toml::Table =
            "[mcp_servers.a]\ncommand = \"a\"\n[mcp_servers.b]\ncommand = \"b\"\n"
                .parse()
                .unwrap();
        keep_only(&mut config, "mcp_servers", &["b".into(), "missing".into()]);
        let names: Vec<&String> = config["mcp_servers"].as_table().unwrap().keys().collect();
        assert_eq!(names, ["b"]);
        keep_only(&mut config, "absent", &[]);
        assert!(!config.contains_key("absent"));
    }
}
