use super::*;

fn line(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

/// 第 634 轮在 Claude Code 2.1.293 上录下的消息（略去无关字段）。
#[test]
fn stream_json_becomes_panel_events() {
    let mut state = ClaudeState::default();
    let init = line(
        r#"{"type":"system","subtype":"init","session_id":"4844562a-80d3-4f2e-9901-649fea21b2f0","apiKeySource":"none"}"#,
    );
    assert!(map_event(&init, &mut state).is_empty());
    assert_eq!(
        state.session_id.as_deref(),
        Some("4844562a-80d3-4f2e-9901-649fea21b2f0")
    );

    let text = line(
        r#"{"type":"stream_event","event":{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"4"}}}"#,
    );
    assert_eq!(
        map_event(&text, &mut state),
        [Outbound::AssistantDelta { text: "4".into() }]
    );
    let thinking = line(
        r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"thinking_delta","thinking":"hm"}}}"#,
    );
    assert_eq!(
        map_event(&thinking, &mut state),
        [Outbound::ReasoningDelta { text: "hm".into() }]
    );

    // Claude Code 自己的工具出卡片；colm 的工具与 ToolSearch 不出（转发层出 / 内部步骤）。
    let uses = line(
        r#"{"type":"assistant","message":{"content":[
        {"type":"tool_use","id":"toolu_1","name":"Write","input":{"file_path":"/w/hello.txt","content":"hi"}},
        {"type":"tool_use","id":"toolu_2","name":"mcp__colm__list_cases","input":{"root":"/d"}},
        {"type":"tool_use","id":"toolu_3","name":"ToolSearch","input":{"query":"select:x"}}]}}"#,
    );
    let events = map_event(&uses, &mut state);
    assert_eq!(events.len(), 1);
    assert!(
        matches!(&events[0], Outbound::ToolCall { id, name, tier: Tier::Code, summary, .. }
        if id == "toolu_1" && name == "Write" && summary == "写文件：/w/hello.txt")
    );

    let results = line(
        r#"{"type":"user","message":{"content":[
        {"type":"tool_result","tool_use_id":"toolu_1","content":"File created successfully"},
        {"type":"tool_result","tool_use_id":"toolu_2","content":[{"type":"text","text":"{}"}]}]}}"#,
    );
    let events = map_event(&results, &mut state);
    assert_eq!(events.len(), 1);
    assert!(
        matches!(&events[0], Outbound::ToolResult { id, ok: true, result, .. }
        if id == "toolu_1" && result == "File created successfully")
    );

    let result = line(
        r#"{"type":"result","subtype":"success","is_error":false,"result":"4","usage":{"input_tokens":6,"cache_creation_input_tokens":100,"cache_read_input_tokens":900,"output_tokens":42}}"#,
    );
    map_event(&result, &mut state);
    assert_eq!(state.result, Some((true, "4".to_owned())));
    assert_eq!(state.usage.prompt_tokens, 1006);
    assert_eq!(state.usage.completion_tokens, 42);

    let mut failed = ClaudeState::default();
    map_event(
        &line(r#"{"type":"result","subtype":"error_max_turns","is_error":true}"#),
        &mut failed,
    );
    assert_eq!(failed.result, Some((false, "error_max_turns".to_owned())));
}

#[test]
fn permission_answers_and_session_ids_have_the_expected_shape() {
    let input = json!({ "file_path": "/w/a", "content": "x" });
    let allow: Value = serde_json::from_str(&permission_answer(true, &input, None)).unwrap();
    assert_eq!(allow, json!({ "behavior": "allow", "updatedInput": input }));
    let deny: Value = serde_json::from_str(&permission_answer(false, &input, Some("no"))).unwrap();
    assert_eq!(deny, json!({ "behavior": "deny", "message": "no" }));
    let id = new_session_id();
    let parts: Vec<&str> = id.split('-').collect();
    assert_eq!(
        parts.iter().map(|p| p.len()).collect::<Vec<_>>(),
        [8, 4, 4, 4, 12]
    );
    assert!(parts[2].starts_with('4'));
    assert!("89ab".contains(&parts[3][..1]));
    assert_ne!(new_session_id(), id);
    assert_eq!(summary("Bash", &json!({ "command": "ls" })), "执行命令：ls");
}

#[test]
fn model_and_effort_become_command_line_flags_only_when_chosen() {
    assert!(choice_args(&ExternalChoice::default()).is_empty());
    let chosen = ExternalChoice {
        model: Some("opus".into()),
        effort: Some("xhigh".into()),
    };
    assert_eq!(
        choice_args(&chosen),
        ["--model", "opus", "--effort", "xhigh"]
    );
    let odd = ExternalChoice {
        model: Some("-p".into()),
        effort: Some("very high".into()),
    };
    assert!(choice_args(&odd).is_empty());
}

struct Sink;
impl TurnSink for Sink {
    fn emit(&mut self, _: Outbound) {}
    fn approve(&mut self, _: Outbound) -> crate::agent::Decision {
        crate::agent::Decision::Deny(None)
    }
}

fn launch_at(root: std::path::PathBuf) -> Launch {
    Launch {
        cwd: root,
        mcp_exe: "unused-mcp".into(),
        bridge_addr: String::new(),
        bridge_token: String::new(),
        instructions: String::new(),
        web: false,
    }
}

#[test]
fn a_cancelled_claude_request_does_not_spawn_the_command() {
    let root = std::env::temp_dir();
    let mut session = ClaudeSession::new(launch_at(root.clone()), None);
    let error = session
        .run(
            "nonexistent-cancelled-claude".into(),
            &root.join("unused"),
            "message",
            &mut Sink,
            &AtomicBool::new(true),
        )
        .unwrap_err();
    assert_eq!(error.to_string(), "cancelled");
}

#[cfg(unix)]
fn fake_claude(label: &str, script: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let root = std::env::temp_dir().join(format!(
        "colm-claude-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let exe = root.join("fake-cli");
    std::fs::write(&exe, format!("#!/bin/sh\n{script}\n")).unwrap();
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o700)).unwrap();
    (root, exe)
}

#[cfg(unix)]
fn cancel_fake_claude(label: &str, script: &str, text: String) {
    let (root, exe) = fake_claude(label, script);
    let signal = std::sync::Arc::new(AtomicBool::new(false));
    let flag = signal.clone();
    let target = root.clone();
    let worker = std::thread::spawn(move || {
        let mut session = ClaudeSession::new(launch_at(target.clone()), None);
        session.run(exe, &target.join("unused"), &text, &mut Sink, &flag)
    });
    let began = std::time::Instant::now();
    while !root.join("ready").exists() && began.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(root.join("ready").exists());
    std::thread::sleep(Duration::from_millis(250));
    let cancelled = std::time::Instant::now();
    signal.store(true, Ordering::SeqCst);
    assert_eq!(worker.join().unwrap().unwrap_err().to_string(), "cancelled");
    assert!(cancelled.elapsed() < Duration::from_millis(1500));
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[test]
fn claude_cancel_waits_for_a_child_that_closed_stdout() {
    cancel_fake_claude(
        "closed-stdout",
        "cat >/dev/null\necho ready > ready\nexec 1>&-\nsleep 2",
        "message".into(),
    );
}

#[cfg(unix)]
#[test]
fn claude_cancel_reaches_stderr_inherited_by_a_descendant_after_parent_exit() {
    cancel_fake_claude(
        "inherited-stderr",
        "cat >/dev/null\nexec 1>&-\n(trap '' TERM; sleep 2) &\necho ready > ready\nexit 0",
        "message".into(),
    );
}

#[cfg(unix)]
#[test]
fn claude_cancel_interrupts_a_blocked_large_stdin_write() {
    cancel_fake_claude(
        "blocked-stdin",
        "echo ready > ready\nexec sleep 2",
        "x".repeat(1024 * 1024),
    );
}

#[cfg(unix)]
#[test]
fn claude_completed_output_keeps_the_full_input_and_final_answer() {
    let (root, exe) = fake_claude("completed", "cat >received\nprintf '%s\\n' '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\"}'");
    let mut session = ClaudeSession::new(launch_at(root.clone()), None);
    let text = "x".repeat(1024 * 1024);
    let result = session
        .run(
            exe,
            &root.join("unused"),
            &text,
            &mut Sink,
            &AtomicBool::new(false),
        )
        .unwrap();
    assert_eq!(result.content, "done");
    assert_eq!(
        std::fs::read(root.join("received")).unwrap(),
        text.as_bytes()
    );
    assert!(session.started);
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[test]
fn claude_failed_first_turn_preserves_diagnostic_and_retries_without_resume() {
    let (root, exe) = fake_claude(
        "failed-start",
        r#"
if [ ! -e attempted ]; then
    touch attempted
    echo "please sign in" >&2
    exit 1
fi
echo "$@" > args
cat >/dev/null
echo '{"type":"result","subtype":"success","is_error":false,"result":"done"}'
"#,
    );
    let mut session = ClaudeSession::new(launch_at(root.clone()), None);
    let run = |session: &mut ClaudeSession, text: &str| {
        session.run(
            exe.clone(),
            &root.join("unused"),
            text,
            &mut Sink,
            &AtomicBool::new(false),
        )
    };
    let err = run(&mut session, &"x".repeat(1024 * 1024)).unwrap_err();
    assert!(err.to_string().contains("please sign in"), "{err}");
    assert!(session.resume_id().is_none());
    run(&mut session, "retry").unwrap();
    assert!(std::fs::read_to_string(root.join("args"))
        .unwrap()
        .contains("--session-id "));
    assert!(session.resume_id().is_some());
    run(&mut session, "next").unwrap();
    assert!(std::fs::read_to_string(root.join("args"))
        .unwrap()
        .contains("--resume "));
    std::fs::remove_dir_all(root).unwrap();
}
