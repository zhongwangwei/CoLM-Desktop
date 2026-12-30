//! Startup IDs belong to the command that produced each event, including protocol failures.
use serde_json::{json, Value};
use std::io::Write;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

#[test]
fn stdio_echoes_each_startup_id_and_keeps_legacy_clients_compatible() {
    let root = std::env::temp_dir().join(format!(
        "colm-startup-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_colm-agent"))
        .args(["--data-dir", root.to_str().unwrap(), "--cli"])
        .arg(env!("CARGO_BIN_EXE_colm-agent"))
        .arg("--key-file")
        .arg(root.join("keys.json"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    for command in [
        json!({"type":"configure", "startup_id":"old", "provider":{"base_url":"https://example.invalid", "model":"offline"}, "project_root":root}),
        json!({"type":"new_session", "startup_id":"old"}),
        json!({"type":"configure", "startup_id":"failed"}),
        json!({"type":"new_session", "startup_id":"new"}),
        json!({"type":"resume_session", "id":"not-saved", "startup_id":"resume"}),
        json!({"type":"new_session"}),
    ] {
        writeln!(input, "{command}").unwrap();
    }
    drop(input);
    let output = child.wait_with_output().unwrap();
    let _ = std::fs::remove_dir_all(&root);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let events: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .filter(|event: &Value| event["type"] == "ready" || event["type"] == "error")
        .collect();
    assert_eq!(events.len(), 6, "{events:?}");
    assert_eq!(
        events
            .iter()
            .map(|event| event["startup_id"].clone())
            .collect::<Vec<_>>(),
        vec![
            json!("old"),
            json!("old"),
            json!("failed"),
            json!("new"),
            json!("resume"),
            Value::Null
        ]
    );
    assert_eq!(events[2]["type"], "error");
    assert_ne!(events[1]["session"], events[3]["session"]);
    assert_eq!(events[3]["session"], events[4]["session"]);
    assert!(!events[5].as_object().unwrap().contains_key("startup_id"));
}

#[test]
fn missing_key_is_rejected_before_turn_acceptance() {
    assert_rejected(None, "never sent", "no API key");
}

#[test]
fn malformed_key_is_rejected_before_turn_acceptance() {
    assert_rejected(Some("{"), "never sent", "not a valid key file");
}

#[test]
fn oversized_request_is_rejected_without_persisting_the_turn() {
    assert_rejected(
        Some(r#"{"http://127.0.0.1:1":"offline"}"#),
        &"x".repeat(125_000),
        "context window",
    );
}

fn assert_rejected(keys: Option<&str>, text: &str, expected: &str) {
    let root = std::env::temp_dir().join(format!(
        "colm-rejected-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    if let Some(keys) = keys {
        std::fs::write(root.join("keys.json"), keys).unwrap();
    }
    let mut child = Command::new(env!("CARGO_BIN_EXE_colm-agent"))
        .args(["--data-dir", root.to_str().unwrap(), "--cli"])
        .arg(env!("CARGO_BIN_EXE_colm-agent"))
        .arg("--key-file")
        .arg(root.join("keys.json"))
        .env_remove("COLM_AGENT_API_KEY")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    for command in [
        json!({"type":"configure", "provider":{"base_url":"http://127.0.0.1:1", "model":"offline", "context_window":110_000, "max_output_tokens":1024}, "project_root":root}),
        json!({"type":"user_message", "text":text, "request_id":"unsent"}),
    ] {
        writeln!(input, "{command}").unwrap();
    }
    drop(input);
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let events: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(
        events.iter().any(|e| e["type"] == "error"
            && e["request_id"] == "unsent"
            && e["message"].as_str().is_some_and(|v| v.contains(expected))),
        "{events:?}"
    );
    assert!(!events
        .iter()
        .any(|e| e["type"] == "turn_started" || e["type"] == "tool_call"));
    assert!(colm_agent::session::list(&root).unwrap().is_empty());
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[test]
fn busy_configure_is_rejected_without_blocking_cancel() {
    use std::os::unix::fs::PermissionsExt;
    let root = std::env::temp_dir().join(format!("colm-busy-configure-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let stub = root.join("claude");
    std::fs::write(&stub, "#!/bin/sh\nexec /bin/sleep 3\n").unwrap();
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_colm-agent"))
        .env("PATH", &root)
        .arg("--data-dir")
        .arg(&root)
        .arg("--cli")
        .arg(env!("CARGO_BIN_EXE_colm-agent"))
        .arg("--key-file")
        .arg(root.join("keys.json"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut configure = json!({"type":"configure", "provider":{"base_url":"https://example.invalid", "model":"offline"}, "project_root":root, "backend":"claude_code"});
    let mut input = child.stdin.take().unwrap();
    writeln!(input, "{configure}").unwrap();
    writeln!(input, "{}", json!({"type":"user_message", "text":"test"})).unwrap();
    configure["startup_id"] = json!("busy");
    writeln!(input, "{configure}").unwrap();
    for request in [
        json!({"type":"new_session", "startup_id":"busy-new"}),
        json!({"type":"resume_session", "id":"other", "startup_id":"busy-resume"}),
        json!({"type":"user_message", "text":"duplicate"}),
    ] {
        writeln!(input, "{request}").unwrap();
    }
    writeln!(input, "{}", json!({"type":"cancel"})).unwrap();
    drop(input);
    let output = child.wait_with_output().unwrap();
    for session in std::fs::read_dir(root.join("sessions")).unwrap() {
        let path = session.unwrap().path().join("audit.jsonl");
        if path.exists() {
            let audit = std::fs::read_to_string(path).unwrap();
            assert!(!audit.contains("stop the current answer"), "{audit}");
            assert!(
                !audit.contains("still answering the previous message"),
                "{audit}"
            );
        }
    }
    std::fs::remove_dir_all(root).unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    for id in ["busy-new", "busy-resume"] {
        assert!(
            stdout
                .lines()
                .map(|line| serde_json::from_str::<Value>(line).unwrap())
                .any(|event| event["startup_id"] == id && event["type"] == "error"),
            "{stdout}"
        );
    }
    let reply = stdout
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .find(|event| event["startup_id"] == "busy")
        .unwrap();
    assert_eq!(reply["type"], "error", "{stdout}");
    assert!(
        reply["message"].as_str().unwrap().contains("reconfiguring"),
        "{stdout}"
    );
}
