//! `--team` carries lines both ways between stdio and the socket.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::process::{Command, Stdio};

#[test]
fn carries_lines_both_ways_and_ends_with_the_agent() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("s");
    let listener = UnixListener::bind(&socket).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_orinoco-remote"))
        .arg("--team")
        .arg(&socket)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let (app, _) = listener.accept().unwrap();
    let mut heard = BufReader::new(app);
    let mut line = String::new();

    writeln!(stdin, "ask").unwrap();
    heard.read_line(&mut line).unwrap();
    assert_eq!(line, "ask\n");
    writeln!(heard.get_mut(), "reply").unwrap();
    line.clear();
    stdout.read_line(&mut line).unwrap();
    assert_eq!(line, "reply\n");

    drop(stdin);
    assert!(child.wait().unwrap().success());
}
