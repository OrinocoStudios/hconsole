//! Where a tool's shell script runs: this machine, or a host over `ssh`.

use std::io::{self, Read, Write};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug, Default, PartialEq)]
pub struct Ran {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// Exit code; `None` when stopped.
    pub code: Option<i32>,
    pub timed_out: bool,
}

pub trait Exec: Send + Sync {
    /// Runs `script` with `sh`, feeding it `input`, for at most `timeout`.
    fn run(&self, script: &str, input: &[u8], timeout: Duration) -> io::Result<Ran>;
}

/// Runs scripts on this machine.
pub struct Local;

impl Exec for Local {
    fn run(&self, script: &str, input: &[u8], timeout: Duration) -> io::Result<Ran> {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", script]);
        run(cmd, input, timeout)
    }
}

/// Runs scripts on `host`, as `ssh` and `~/.ssh/config` know it. Runs share
/// one background connection; `ssh` never asks for a password or a host
/// key, since stdin carries the script's input.
pub struct Ssh {
    host: String,
    /// When the shared connection was last known to be up.
    master_seen: Mutex<Option<Instant>>,
}

/// Short enough for a unix socket path; `ssh` keeps it private to the user.
const CONTROL_PATH: &str = "ControlPath=~/.ssh/orinoco-%C";
/// How long the shared connection outlives its last use.
const MASTER_PERSIST_SECS: u64 = 600;
/// What the host's `timeout` exits with when it stopped the script.
const TIMEOUT_EXIT: i32 = 124;
/// The host stops a script first; this machine only steps in if it cannot.
const LOCAL_GRACE: Duration = Duration::from_secs(5);

impl Ssh {
    pub fn new(host: impl Into<String>) -> Self {
        Self {
            host: host.into(),
            master_seen: Mutex::new(None),
        }
    }

    /// `ssh` running `script` with `sh` on the host, whatever the user's
    /// login shell there: the script travels as one word of plain
    /// characters (csh would choke on newlines and expand `!`), which `sh`
    /// turns back with `printf %b`.
    pub fn command(&self, script: &str) -> Command {
        let mut cmd = self.ssh();
        cmd.args(["-o", "ControlMaster=auto", &self.host, "--"]);
        cmd.arg(format!(
            "sh -c 'x=$1; set --; eval \"$(printf %b \"$x\")\"' sh '{}'",
            octal_escaped(script)
        ));
        cmd
    }

    /// Opens the shared connection unless it was seen up within half its
    /// lifetime. Runs work without it too, each on its own connection.
    fn keep_master(&self) {
        let mut seen = self.master_seen.lock().unwrap_or_else(|e| e.into_inner());
        let fresh = Duration::from_secs(MASTER_PERSIST_SECS / 2);
        if seen.is_none_or(|at| at.elapsed() > fresh) {
            self.start_master();
        }
        *seen = Some(Instant::now());
    }

    fn start_master(&self) {
        if let Some(home) = std::env::var_os("HOME") {
            let _ = std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(PathBuf::from(home).join(".ssh"));
        }
        let quiet = |mut cmd: Command| {
            cmd.stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            cmd.status().is_ok_and(|s| s.success())
        };
        let mut check = self.ssh();
        check.args(["-O", "check", &self.host]);
        if !quiet(check) {
            let mut start = self.ssh();
            let persist = format!("ControlPersist={MASTER_PERSIST_SECS}");
            start.args(["-o", "ControlMaster=yes", "-o", &persist, "-fN", &self.host]);
            quiet(start);
        }
    }

    fn ssh(&self) -> Command {
        let mut cmd = Command::new("ssh");
        cmd.args([
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=15",
            "-o",
            CONTROL_PATH,
        ]);
        cmd
    }
}

impl Exec for Ssh {
    fn run(&self, script: &str, input: &[u8], timeout: Duration) -> io::Result<Ran> {
        self.keep_master();
        let mut ran = run(
            self.command(&bounded(script, timeout)),
            input,
            timeout + LOCAL_GRACE,
        )?;
        if ran.code == Some(TIMEOUT_EXIT) {
            ran.code = None;
            ran.timed_out = true;
        }
        Ok(ran)
    }
}

/// `script`, stopped by the host after `timeout` where it has `timeout(1)`:
/// stopping the local `ssh` leaves the script running there.
pub fn bounded(script: &str, timeout: Duration) -> String {
    let q = quote(script);
    let secs = timeout.as_secs().max(1);
    format!(
        "if command -v timeout >/dev/null 2>&1; then exec timeout -k 2 {secs} sh -c {q}; else exec sh -c {q}; fi"
    )
}

/// `text` for `printf %b`, every byte but plain ones as `\0ooo`.
fn octal_escaped(text: &str) -> String {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b" _./,:=+-@".contains(&b);
    let mut out = String::with_capacity(text.len());
    for &b in text.as_bytes() {
        if plain(b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("\\0{b:03o}"));
        }
    }
    out
}

/// `text` as one POSIX shell word.
pub fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// `path` as a shell word that still expands a leading `~` or `~/`.
pub fn shell_path(path: &str) -> String {
    match path.strip_prefix('~') {
        Some("") => "~".into(),
        Some(rest) if rest.starts_with('/') => format!("~/{}", quote(&rest[1..])),
        _ => quote(path),
    }
}

/// Runs `cmd` in its own process group, so a timeout stops whatever it
/// started too.
fn run(mut cmd: Command, input: &[u8], timeout: Duration) -> io::Result<Ran> {
    let stdin = if input.is_empty() {
        Stdio::null()
    } else {
        Stdio::piped()
    };
    cmd.stdin(stdin)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd.process_group(0);
    let mut child = cmd.spawn()?;
    let stdin = child.stdin.take();
    let stdout = child.stdout.take().expect("piped");
    let stderr = child.stderr.take().expect("piped");

    thread::scope(|scope| {
        if let Some(mut stdin) = stdin {
            scope.spawn(move || stdin.write_all(input));
        }
        let stdout = scope.spawn(|| read_all(stdout));
        let stderr = scope.spawn(|| read_all(stderr));
        let (code, timed_out) = wait(&mut child, timeout)?;
        Ok(Ran {
            stdout: stdout.join().unwrap_or_default(),
            stderr: stderr.join().unwrap_or_default(),
            code,
            timed_out,
        })
    })
}

fn read_all(mut pipe: impl Read) -> Vec<u8> {
    let mut out = Vec::new();
    let _ = pipe.read_to_end(&mut out);
    out
}

/// Waits for `child`; past `timeout` stops its whole group.
fn wait(child: &mut Child, timeout: Duration) -> io::Result<(Option<i32>, bool)> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok((status.code(), false));
        }
        if Instant::now() >= deadline {
            let group = format!("-{}", child.id());
            let _ = Command::new("kill")
                .args(["-s", "KILL", "--", &group])
                .status();
            child.wait()?;
            return Ok((None, true));
        }
        thread::sleep(Duration::from_millis(20));
    }
}
