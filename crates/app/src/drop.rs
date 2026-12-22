//! A file dropped on the window: its path, typed where the input goes. In
//! an SSH tab the file is copied to the host first (`scp`), so the path
//! typed is one the host can open.

use config::say;
use std::ffi::OsString;
use std::path::Path;

/// Where dropped files land on a host, under its home. Not the shell's own
/// directory: an SSH tab has no marks to say which it is, and a fixed
/// folder never overwrites the user's files.
pub const UPLOADS: &str = "orinoco-uploads";

/// The connection `orinoco-remote` shares with the host, when it is up.
const CONTROL: [&str; 4] = [
    "-o",
    "ControlMaster=auto",
    "-o",
    "ControlPath=~/.ssh/orinoco-%C",
];

/// `text` as one shell word.
pub fn quote(text: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-+@%:,=~".contains(c);
    if !text.is_empty() && text.chars().all(plain) {
        return text.to_owned();
    }
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// What a drop of `path` types: the quoted path and a space, or `None` when
/// the name holds control characters, which would reach the terminal as
/// keys.
pub fn typed(path: &str) -> Option<String> {
    (!path.chars().any(char::is_control)).then(|| format!("{} ", quote(path)))
}

/// What a drop of `local` types in an SSH tab, once it is on the host.
pub fn remote_typed(local: &Path) -> Option<String> {
    let name = local.file_name()?.to_str()?;
    if name.chars().any(char::is_control) {
        return None;
    }
    Some(format!("~/{UPLOADS}/{} ", quote(name)))
}

/// `ssh` arguments that make the uploads folder on `host`.
pub fn mkdir_args(host: &str) -> Vec<OsString> {
    let mut args = options();
    args.extend([host.into(), format!("mkdir -p {UPLOADS}").into()]);
    args
}

/// `scp` arguments that copy `local` (a folder too) into the uploads
/// folder on `host`. Never asks for a password: a host that needs one
/// fails here, and says so.
pub fn scp_args(host: &str, local: &Path) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec!["-q".into(), "-r".into()];
    args.extend(options());
    args.extend([
        "--".into(),
        local.into(),
        format!("{host}:{UPLOADS}/").into(),
    ]);
    args
}

fn options() -> Vec<OsString> {
    let mut args: Vec<OsString> = vec!["-o".into(), "BatchMode=yes".into()];
    args.extend(CONTROL.iter().map(OsString::from));
    args
}

/// Copies `local` to `host`, blocking: the uploads folder first, then the
/// file. The error is what `ssh` or `scp` said.
pub fn upload(host: &str, local: &Path) -> Result<(), String> {
    use std::process::{Command, Stdio};
    let run = |program: &str, args: Vec<OsString>| {
        let out = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("{program}: {e}"))?;
        if out.status.success() {
            return Ok(());
        }
        let said = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        Err(if said.is_empty() {
            say!("{program} failed", "{program} falló")
        } else {
            said
        })
    };
    run("ssh", mkdir_args(host))?;
    run("scp", scp_args(host, local))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_paths_stay_bare_and_the_rest_are_quoted() {
        assert_eq!(quote("/tmp/a-b_c.1.txt"), "/tmp/a-b_c.1.txt");
        assert_eq!(quote("/tmp/my file.txt"), "'/tmp/my file.txt'");
        assert_eq!(quote("it's $HOME"), r"'it'\''s $HOME'");
    }

    #[test]
    fn a_drop_types_the_path_and_a_space() {
        assert_eq!(typed("/tmp/a b").as_deref(), Some("'/tmp/a b' "));
        // A name with ESC or a newline could act as keys: refused.
        assert_eq!(typed("/tmp/a\x1b[201~b"), None);
        assert_eq!(typed("/tmp/a\nb"), None);
    }

    #[test]
    fn an_upload_types_where_it_landed_on_the_host() {
        assert_eq!(
            remote_typed(Path::new("/Users/me/my report.pdf")).as_deref(),
            Some("~/orinoco-uploads/'my report.pdf' ")
        );
        assert_eq!(remote_typed(Path::new("/x/a\nb")), None);
    }

    #[test]
    fn scp_copies_into_the_uploads_folder_without_prompts() {
        let args = scp_args("homelab", Path::new("/tmp/a b"));
        let args: Vec<_> = args.iter().map(|a| a.to_str().unwrap()).collect();
        assert_eq!(
            args,
            [
                "-q",
                "-r",
                "-o",
                "BatchMode=yes",
                "-o",
                "ControlMaster=auto",
                "-o",
                "ControlPath=~/.ssh/orinoco-%C",
                "--",
                "/tmp/a b",
                "homelab:orinoco-uploads/"
            ]
        );
        let mkdir = mkdir_args("homelab");
        let mkdir: Vec<_> = mkdir.iter().map(|a| a.to_str().unwrap()).collect();
        assert_eq!(mkdir.last(), Some(&"mkdir -p orinoco-uploads"));
        assert!(mkdir.contains(&"BatchMode=yes"));
        assert!(mkdir.contains(&"homelab"));
    }
}
