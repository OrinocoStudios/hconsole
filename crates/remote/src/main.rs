//! `orinoco-remote --host <ssh host> [--root <dir>]`: MCP server on stdio
//! whose tools run on the host. Skills come from `ORINOCO_SKILLS`.
//!
//! `orinoco-remote --team <socket>`: carries MCP between stdio and the app,
//! which serves the team itself (see `acp::team`).

use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::process::ExitCode;

use harness::launch::SKILLS_ENV;
use remote::exec::Ssh;
use remote::mcp;
use remote::tools::Tools;

fn main() -> ExitCode {
    let mut host = None;
    let mut root = "~".to_owned();
    let mut args = std::env::args().skip(1);
    while let Some(flag) = args.next() {
        match (flag.as_str(), args.next()) {
            ("--host", Some(value)) => host = Some(value),
            ("--root", Some(value)) => root = value,
            ("--team", Some(socket)) => return told(carry(&socket)),
            _ => return usage(),
        }
    }
    let Some(host) = host else { return usage() };
    let skills: BTreeMap<_, _> = std::env::var(SKILLS_ENV)
        .ok()
        .and_then(|json| serde_json::from_str(&json).ok())
        .unwrap_or_default();

    let tools = Tools {
        exec: Ssh::new(host),
        root,
        skills,
    };
    told(mcp::serve(&tools, io::stdin().lock(), io::stdout()))
}

/// Copies stdin to the socket and the socket to stdout until either ends.
fn carry(socket: &str) -> io::Result<()> {
    let mut app = UnixStream::connect(socket)?;
    let mut replies = app.try_clone()?;
    std::thread::spawn(move || {
        let _ = pass(io::stdin().lock(), &mut app);
        // The agent is gone: nobody reads what may still come.
        std::process::exit(0);
    });
    pass(&mut replies, io::stdout().lock())
}

/// Copies as it comes. Not `io::copy`: on Linux it splices, which locks the
/// pipe while it waits for more, so the agent could not read what it holds.
fn pass(mut from: impl Read, mut to: impl Write) -> io::Result<()> {
    let mut chunk = [0; 8192];
    loop {
        match from.read(&mut chunk) {
            Ok(0) => return Ok(()),
            Ok(n) => {
                to.write_all(&chunk[..n])?;
                to.flush()?;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

fn told(outcome: io::Result<()>) -> ExitCode {
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("orinoco-remote: {e}");
            ExitCode::FAILURE
        }
    }
}

fn usage() -> ExitCode {
    eprintln!("usage: orinoco-remote --host <ssh host> [--root <dir>] | --team <socket>");
    ExitCode::from(2)
}
