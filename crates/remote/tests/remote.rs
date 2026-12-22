use std::collections::BTreeMap;
use std::fs;
use std::time::{Duration, Instant};

use remote::exec::{Exec, Local, Ssh, bounded, quote, shell_path};
use remote::mcp::{answer, serve};
use remote::tools::Tools;
use serde_json::{Value, json};
use tempfile::TempDir;

fn tools(dir: &TempDir) -> Tools<Local> {
    Tools {
        exec: Local,
        root: dir.path().display().to_string(),
        skills: BTreeMap::new(),
    }
}

fn call(tools: &Tools<Local>, name: &str, args: Value) -> Result<String, String> {
    tools.call(name, &args)
}

#[test]
fn quoting_survives_the_shell() {
    for text in ["plain", "it's here", "$(rm -rf /)", "a\"b\\c", ""] {
        let ran = Local
            .run(
                &format!("printf %s {}", quote(text)),
                b"",
                Duration::from_secs(5),
            )
            .unwrap();
        assert_eq!(String::from_utf8(ran.stdout).unwrap(), text);
    }
}

#[test]
fn reads_a_file_relative_to_the_root() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("notes.txt"), "hello").unwrap();
    assert_eq!(
        call(&tools(&dir), "read_file", json!({"path": "notes.txt"})).unwrap(),
        "hello"
    );
}

#[test]
fn reading_a_missing_file_is_an_error() {
    let dir = TempDir::new().unwrap();
    let err = call(&tools(&dir), "read_file", json!({"path": "nope.txt"})).unwrap_err();
    assert!(err.contains("nope.txt"), "{err}");
}

#[test]
fn writes_a_file_and_its_dirs() {
    let dir = TempDir::new().unwrap();
    call(
        &tools(&dir),
        "write_file",
        json!({"path": "a b/it's.txt", "content": "x\ny"}),
    )
    .unwrap();
    assert_eq!(
        fs::read_to_string(dir.path().join("a b/it's.txt")).unwrap(),
        "x\ny"
    );
}

#[test]
fn edits_the_one_occurrence() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("f.rs");
    fs::write(&file, "let a = 1;\nlet b = 2;\n").unwrap();
    let t = tools(&dir);
    call(
        &t,
        "edit_file",
        json!({"path": "f.rs", "old_string": "b = 2", "new_string": "b = 3"}),
    )
    .unwrap();
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        "let a = 1;\nlet b = 3;\n"
    );
}

#[test]
fn an_edit_that_is_missing_or_ambiguous_changes_nothing() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("f.txt");
    fs::write(&file, "x x").unwrap();
    let t = tools(&dir);
    for old in ["x", "y"] {
        let err = call(
            &t,
            "edit_file",
            json!({"path": "f.txt", "old_string": old, "new_string": "z"}),
        );
        assert!(err.is_err(), "{old}");
    }
    assert_eq!(fs::read_to_string(&file).unwrap(), "x x");
}

#[test]
fn runs_a_command_in_the_root_with_its_exit_code() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("here.txt"), "").unwrap();
    let out = call(
        &tools(&dir),
        "run_command",
        json!({"command": "ls; echo oops >&2; exit 3"}),
    )
    .unwrap();
    assert!(out.contains("here.txt"), "{out}");
    assert!(out.contains("oops"), "{out}");
    assert!(out.contains("[exit 3]"), "{out}");
}

#[test]
fn a_slow_command_is_stopped_at_its_timeout() {
    let dir = TempDir::new().unwrap();
    let start = Instant::now();
    let out = call(
        &tools(&dir),
        "run_command",
        json!({"command": "sleep 30", "timeout_secs": 1}),
    )
    .unwrap();
    assert!(start.elapsed() < Duration::from_secs(10));
    assert!(out.contains("timed out"), "{out}");
}

#[test]
fn reads_an_enabled_skill_from_this_machine() {
    let dir = TempDir::new().unwrap();
    let skill = dir.path().join("tdd.md");
    fs::write(&skill, "Tests first.").unwrap();
    let mut t = tools(&dir);
    t.skills.insert("tdd".into(), skill);
    assert_eq!(
        call(&t, "read_skill", json!({"name": "tdd"})).unwrap(),
        "Tests first."
    );
    let err = call(&t, "read_skill", json!({"name": "hyperframes"})).unwrap_err();
    assert!(err.contains("tdd"), "names the skills there are: {err}");
}

#[test]
fn unknown_tools_and_missing_arguments_are_errors() {
    let dir = TempDir::new().unwrap();
    let t = tools(&dir);
    assert!(call(&t, "delete_everything", json!({})).is_err());
    assert!(call(&t, "read_file", json!({})).is_err());
}

#[test]
fn every_listed_tool_has_a_schema() {
    let list = remote::tools::list();
    let names: Vec<&str> = list["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "read_file",
            "write_file",
            "edit_file",
            "run_command",
            "read_skill"
        ]
    );
    for tool in list["tools"].as_array().unwrap() {
        assert_eq!(tool["inputSchema"]["type"], "object");
        let read_only = tool["annotations"]["readOnlyHint"] == true;
        let reads = ["read_file", "read_skill"].contains(&tool["name"].as_str().unwrap());
        assert_eq!(read_only, reads, "{}", tool["name"]);
    }
}

#[test]
fn speaks_mcp() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("n.txt"), "hi").unwrap();
    let t = tools(&dir);
    let init = answer(&t, json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}})).unwrap();
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert!(init["result"]["capabilities"]["tools"].is_object());
    assert_eq!(
        answer(
            &t,
            json!({"jsonrpc":"2.0","method":"notifications/initialized"})
        ),
        None
    );

    let ok = answer(&t, json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"read_file","arguments":{"path":"n.txt"}}})).unwrap();
    assert_eq!(ok["id"], 2);
    assert_eq!(ok["result"]["content"][0]["text"], "hi");
    assert_ne!(ok["result"]["isError"], true);

    let bad = answer(&t, json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"read_file","arguments":{"path":"zz"}}})).unwrap();
    assert_eq!(bad["result"]["isError"], true);

    let unknown = answer(&t, json!({"jsonrpc":"2.0","id":4,"method":"nope"})).unwrap();
    assert_eq!(unknown["error"]["code"], -32601);
}

#[test]
fn tool_calls_run_side_by_side() {
    let dir = TempDir::new().unwrap();
    let call = |id: u32| {
        json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {
            "name": "run_command", "arguments": {"command": format!("sleep 1; echo done{id}")}}})
        .to_string()
    };
    let input = format!("{}\n{}\n", call(1), call(2));
    let mut out = Vec::new();
    let started = Instant::now();
    serve(&tools(&dir), input.as_bytes(), &mut out).unwrap();
    assert!(
        started.elapsed() < Duration::from_millis(1800),
        "two 1 s commands took {:?}",
        started.elapsed()
    );
    let replies: Vec<Value> = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    for id in [1, 2] {
        let reply = replies.iter().find(|r| r["id"] == id).unwrap();
        let text = reply["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains(&format!("done{id}")), "{text}");
    }
}

#[test]
fn the_remote_command_survives_a_csh_login_shell() {
    let script = "printf '%s\\n' \"it's\" 'a\\b' '!x'\necho $((1 + 1))";
    let expected = "it's\na\\b\n!x\n2\n";
    let remote = Ssh::new("host").command(script);
    let line = remote
        .get_args()
        .last()
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    // Few Linux systems have a csh.
    let shells = ["/bin/sh", "/bin/csh", "/bin/tcsh"];
    for shell in shells.iter().filter(|s| std::path::Path::new(s).exists()) {
        let out = std::process::Command::new(shell)
            .args(["-c", &line])
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            expected,
            "{shell}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn serves_line_by_line_until_eof() {
    let dir = TempDir::new().unwrap();
    let input = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\"}\nnot json\n{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}\n";
    let mut out = Vec::new();
    serve(&tools(&dir), input.as_bytes(), &mut out).unwrap();
    let replies: Vec<Value> = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(replies.len(), 3);
    assert_eq!(replies[0]["id"], 1);
    assert_eq!(replies[1]["error"]["code"], -32700);
    assert_eq!(replies[2]["id"], 2);
}

#[test]
fn ssh_never_prompts_and_reuses_one_connection() {
    let cmd = Ssh::new("homelab").command("echo hi");
    let args: Vec<String> = cmd
        .get_args()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    assert_eq!(cmd.get_program(), "ssh");
    for option in ["BatchMode=yes", "ControlMaster=auto"] {
        assert!(args.iter().any(|a| a == option), "{option} in {args:?}");
    }
    let host = args.iter().position(|a| a == "homelab").expect("host");
    assert_eq!(args[host + 1].as_str(), "--");
    assert_eq!(args.len(), host + 3, "one word for the host's shell");
}

#[test]
fn a_home_path_expands_on_the_host() {
    let home = std::env::var("HOME").unwrap();
    for (path, expected) in [
        ("~", home.clone()),
        ("~/a b", format!("{home}/a b")),
        ("~x", "~x".into()),
    ] {
        let ran = Local
            .run(
                &format!("printf %s {}", shell_path(path)),
                b"",
                Duration::from_secs(5),
            )
            .unwrap();
        assert_eq!(String::from_utf8(ran.stdout).unwrap(), expected);
    }
}

#[test]
fn an_empty_old_string_is_refused() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("f.txt"), "").unwrap();
    let err = call(
        &tools(&dir),
        "edit_file",
        json!({"path": "f.txt", "old_string": "", "new_string": "z"}),
    )
    .unwrap_err();
    assert!(err.contains("empty"), "{err}");
    assert_eq!(fs::read_to_string(dir.path().join("f.txt")).unwrap(), "");
}

#[test]
fn over_ssh_the_host_stops_a_script_at_its_timeout() {
    let script = bounded("sleep 30", Duration::from_secs(7));
    assert!(
        script.contains("timeout -k 2 7 sh -c 'sleep 30'"),
        "{script}"
    );
    let ran = Local
        .run(
            &bounded("echo ok", Duration::from_secs(7)),
            b"",
            Duration::from_secs(5),
        )
        .unwrap();
    assert_eq!(ran.stdout, b"ok\n");
}
