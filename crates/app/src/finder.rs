//! What an app opened from the Finder misses: launchd gives it a bare `PATH`,
//! no `LANG` and `/` as its folder. The agents' CLIs live on the user's own
//! `PATH`, which only their shell's startup files know.

use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// Folders every process gets on `PATH`.
const SYSTEM: [&str; 5] = ["/usr/local/bin", "/usr/bin", "/bin", "/usr/sbin", "/sbin"];
/// Around the value, to tell it from what the startup files print.
const MARK: &str = "__hconsole_path__";

/// Whether `path` is the bare one launchd gives.
pub fn is_bare(path: Option<&str>) -> bool {
    path.unwrap_or_default()
        .split(':')
        .all(|dir| dir.is_empty() || SYSTEM.contains(&dir))
}

/// The `PATH` that `shell` ends up with once it ran the user's startup
/// files; `None` when it takes longer than `patience`.
pub fn shell_path(shell: &str, patience: Duration) -> Option<String> {
    let mut child = Command::new(shell)
        .args(["-ilc", &format!("printf '{MARK}%s{MARK}' \"$PATH\"")])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut out = child.stdout.take()?;
    let (found, wait) = mpsc::channel();
    std::thread::spawn(move || {
        // Stops at the second mark: something the startup files left running
        // may keep the pipe open.
        let (mut seen, mut chunk) = (Vec::new(), [0; 4096]);
        while let Ok(n @ 1..) = out.read(&mut chunk) {
            seen.extend_from_slice(&chunk[..n]);
            if let Some(path) = between_marks(&String::from_utf8_lossy(&seen)) {
                let _ = found.send(path);
                return;
            }
        }
    });
    let path = wait.recv_timeout(patience).ok();
    let _ = child.kill();
    let _ = child.wait();
    path.filter(|path| !path.is_empty())
}

fn between_marks(out: &str) -> Option<String> {
    let (_, rest) = out.split_once(MARK)?;
    let (path, _) = rest.split_once(MARK)?;
    Some(path.to_owned())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::time::Instant;

    use super::*;

    /// A stand-in shell; it gets `-ilc <script>`.
    fn shell(body: &str) -> (tempfile::TempDir, String) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("shell");
        std::fs::write(&file, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&file, PermissionsExt::from_mode(0o755)).unwrap();
        let path = file.display().to_string();
        (dir, path)
    }

    #[test]
    fn only_launchds_path_is_bare() {
        assert!(is_bare(None));
        assert!(is_bare(Some("/usr/bin:/bin:/usr/sbin:/sbin")));
        assert!(!is_bare(Some("/Users/me/.local/bin:/usr/bin:/bin")));
    }

    #[test]
    fn the_path_is_found_among_startup_noise() {
        let (_dir, sh) = shell("echo hola; PATH=/mine:/bin; eval \"$2\"; echo adios");
        assert_eq!(
            shell_path(&sh, Duration::from_secs(5)).as_deref(),
            Some("/mine:/bin")
        );
    }

    #[test]
    fn a_program_left_running_does_not_hold_it() {
        let (_dir, sh) = shell("sleep 4 & PATH=/mine:/bin; eval \"$2\"");
        let start = Instant::now();
        assert!(shell_path(&sh, Duration::from_secs(3)).is_some());
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn a_stuck_shell_is_given_up_on() {
        let (_dir, sh) = shell("exec sleep 5");
        assert_eq!(shell_path(&sh, Duration::from_millis(200)), None);
    }

    #[test]
    fn a_missing_shell_gives_nothing() {
        assert_eq!(shell_path("/no/such/shell", Duration::from_secs(1)), None);
    }
}
