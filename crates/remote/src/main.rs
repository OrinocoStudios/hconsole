//! `orinoco-remote --host <ssh host> [--root <dir>]`: MCP server on stdio
//! whose tools run on the host. Skills come from `ORINOCO_SKILLS`.

use std::collections::BTreeMap;
use std::io;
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
    match mcp::serve(&tools, io::stdin().lock(), io::stdout().lock()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("orinoco-remote: {e}");
            ExitCode::FAILURE
        }
    }
}

fn usage() -> ExitCode {
    eprintln!("usage: orinoco-remote --host <ssh host> [--root <dir>]");
    ExitCode::from(2)
}
