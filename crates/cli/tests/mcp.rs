use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(10);

fn read_json_rpc_line(rx: &mpsc::Receiver<std::io::Result<String>>, label: &str) -> Value {
    let line = rx
        .recv_timeout(TIMEOUT)
        .unwrap_or_else(|err| panic!("timed out waiting for {label}: {err}"))
        .unwrap_or_else(|err| panic!("failed reading {label} from stdout: {err}"));
    let value: Value = serde_json::from_str(&line)
        .unwrap_or_else(|err| panic!("stdout line for {label} is not valid JSON ({err}): {line}"));
    assert_eq!(
        value.get("jsonrpc").and_then(Value::as_str),
        Some("2.0"),
        "stdout line for {label} is not JSON-RPC 2.0: {value}"
    );
    value
}

fn run_handshake(args: &[&str]) {
    let mut child = Command::new(assert_cmd::cargo::cargo_bin!("flek"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to spawn flek mcp");

    let mut stdin = child.stdin.take().expect("stdin piped");
    let stdout = child.stdout.take().expect("stdout piped");

    let (tx, rx) = mpsc::channel();
    let reader = thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        loop {
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) => break,
                Ok(_) => {
                    if tx.send(Ok(line)).is_err() {
                        break;
                    }
                }
                Err(err) => {
                    let _ = tx.send(Err(err));
                    break;
                }
            }
        }
    });

    let initialize = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-11-25",
            "capabilities": {},
            "clientInfo": {
                "name": "test",
                "version": "0.1.0"
            }
        }
    });
    writeln!(stdin, "{initialize}").expect("write initialize");
    stdin.flush().expect("flush initialize");

    let init_resp = read_json_rpc_line(&rx, "initialize");
    assert_eq!(init_resp["id"], 1);
    assert_eq!(init_resp["result"]["serverInfo"]["name"], "flek");
    assert_eq!(
        init_resp["result"]["serverInfo"]["version"],
        env!("CARGO_PKG_VERSION")
    );
    assert!(init_resp["result"]["capabilities"]["tools"].is_object());

    let initialized = json!({
        "jsonrpc": "2.0",
        "method": "notifications/initialized"
    });
    writeln!(stdin, "{initialized}").expect("write notifications/initialized");

    let list_tools = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/list"
    });
    writeln!(stdin, "{list_tools}").expect("write tools/list");
    stdin.flush().expect("flush tools/list");

    let tools_resp = read_json_rpc_line(&rx, "tools/list");
    assert_eq!(tools_resp["id"], 2);
    let tools = tools_resp["result"]["tools"]
        .as_array()
        .expect("tools/list response must contain tools array");
    let names: Vec<&str> = tools
        .iter()
        .map(|tool| {
            tool.get("name")
                .and_then(Value::as_str)
                .expect("tool entry must have string name")
        })
        .collect();
    assert_eq!(
        names,
        vec![
            "list_channels",
            "read_channel",
            "read_thread",
            "search",
            "send_message"
        ]
    );

    drop(stdin);

    let deadline = Instant::now() + TIMEOUT;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(remaining) {
            Ok(Ok(line)) => {
                let value: Value = serde_json::from_str(&line)
                    .unwrap_or_else(|err| panic!("extra stdout line is not JSON ({err}): {line}"));
                assert_eq!(
                    value.get("jsonrpc").and_then(Value::as_str),
                    Some("2.0"),
                    "extra stdout line is not JSON-RPC 2.0: {value}"
                );
            }
            Ok(Err(err)) => panic!("error reading trailing stdout: {err}"),
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let _ = child.kill();
                panic!("timed out waiting for flek mcp stdout to close");
            }
        }
    }

    let status = loop {
        if let Some(status) = child.try_wait().expect("try_wait failed") {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            panic!("timed out waiting for flek mcp to exit");
        }
        thread::sleep(Duration::from_millis(20));
    };

    reader.join().expect("stdout reader thread panicked");
    assert!(status.success(), "flek mcp exited with {status}");
}

#[test]
fn mcp_stdio_initialize_and_lists_five_tools_on_empty_db() {
    let dir = tempfile::tempdir().expect("create temp dir");
    let db_path = dir.path().join("empty.db");
    let db_str = db_path.to_str().expect("utf-8 temp path");
    run_handshake(&["--db", db_str, "mcp"]);
}

#[test]
fn mcp_verbose_logging_stays_off_stdout() {
    let dir = tempfile::tempdir().expect("create temp dir");
    let db_path = dir.path().join("empty.db");
    let db_str = db_path.to_str().expect("utf-8 temp path");
    run_handshake(&["-vv", "--db", db_str, "mcp"]);
}
