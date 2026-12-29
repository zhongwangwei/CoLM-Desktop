use super::*;

/// 严格模式的要求：顶层是对象，全部属性列入 `required`，不许额外属性；名字唯一；描述非空。
#[test]
fn every_standard_tool_has_a_strict_mode_schema() {
    let registry = Registry::standard_with(true, true);
    let mut names = std::collections::BTreeSet::new();
    for tool in registry.tools() {
        assert!(names.insert(tool.name()), "duplicate tool {}", tool.name());
        assert!(
            tool.name().len() <= 64
                && tool
                    .name()
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_')
        );
        assert!(!tool.description().is_empty());
        let schema = tool.parameters();
        assert_eq!(schema["type"], "object", "{}", tool.name());
        assert_eq!(schema["additionalProperties"], false, "{}", tool.name());
        let properties: Vec<&String> = schema["properties"].as_object().unwrap().keys().collect();
        let required: Vec<&str> = schema["required"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(properties.len(), required.len(), "{}", tool.name());
        for property in properties {
            assert!(
                required.contains(&property.as_str()),
                "{} {property}",
                tool.name()
            );
        }
        // C 级只有开发工作区里的这几个（第 4 节）：别的工具不该悄悄变成代码操作。
        if tool.tier() == Tier::Code {
            assert!(
                [
                    "workspace_create",
                    "apply_patch",
                    "revert",
                    "build_engine",
                    "build_kernel",
                    "run_tests",
                    "run_case_with",
                    "parity_check",
                    "regression_check",
                    "remote_workspace_submit",
                    "remote_workspace_cancel",
                    "remote_workspace_fetch",
                ]
                .contains(&tool.name()),
                "{} is a code-tier tool but not a workspace tool",
                tool.name()
            );
        }
    }
    let api = registry.api_tools(true);
    assert_eq!(api.len(), names.len());
    assert_eq!(api[0]["type"], "function");
    assert_eq!(api[0]["function"]["strict"], true);
    assert!(registry.api_tools(false)[0]["function"]
        .get("strict")
        .is_none());
}

#[test]
fn long_results_are_truncated_to_valid_json_with_a_note() {
    let small = json!({"a": 1});
    assert_eq!(result_text(&small), r#"{"a":1}"#);
    let big = json!({ "text": "中".repeat(MAX_RESULT_CHARS) });
    let text = result_text(&big);
    let parsed: Value =
        serde_json::from_str(&text).expect("truncated result must remain valid JSON");
    assert_eq!(parsed["truncated"], true);
    assert!(parsed["original_chars"].as_u64().unwrap() > MAX_RESULT_CHARS as u64);
    assert!(parsed["preview"]
        .as_str()
        .unwrap()
        .starts_with("{\"text\":\"中"));
    assert!(parsed["note"]
        .as_str()
        .unwrap()
        .contains("Narrow the request"));
    assert!(text.chars().count() <= MAX_RESULT_CHARS);

    // Escaped characters also fit: quotes/newlines expand during serialization.
    let escaped = json!({ "text": "\n\"".repeat(MAX_RESULT_CHARS / 2) });
    let escaped_text = result_text(&escaped);
    assert!(serde_json::from_str::<Value>(&escaped_text).is_ok());
    assert!(escaped_text.chars().count() <= MAX_RESULT_CHARS);
}

#[test]
fn string_nulls_from_the_model_count_as_missing() {
    let args = serde_json::json!({ "name": "null", "start": " ", "end": "None", "mode": "pc" });
    assert_eq!(opt_str(&args, "name"), None);
    assert_eq!(opt_str(&args, "start"), None);
    assert_eq!(opt_str(&args, "end"), None);
    assert_eq!(opt_str(&args, "missing"), None);
    assert_eq!(opt_str(&args, "mode"), Some("pc"));
}

#[test]
fn driving_the_window_replaces_background_case_and_study_actions() {
    let names = |registry: &Registry| -> Vec<&str> { registry.tools().map(|t| t.name()).collect() };
    let plain = Registry::standard_with(false, false);
    for name in [
        "create_case",
        "create_study",
        "run_study",
        "study_control",
        "run_case",
        "set_case_fields",
    ] {
        assert!(names(&plain).contains(&name));
    }
    assert!(!names(&plain).contains(&"ui_state"));
    let window = Registry::standard_with(true, true);
    for name in [
        "create_case",
        "create_study",
        "run_study",
        "study_control",
        "run_case",
        "set_case_fields",
    ] {
        assert!(!names(&window).contains(&name));
    }
    let remote = Registry::standard_for(false, false, true);
    assert!(names(&remote).contains(&"run_study"));
    assert!(!names(&remote).contains(&"ui_state"));
    for tool in ["ui_state", "ui_commit", "web_search"] {
        assert!(names(&window).contains(&tool), "{tool}");
    }
}

#[test]
fn basic_file_tools_are_shared_by_builtin_and_mcp_registries() {
    for registry in [Registry::standard(), Registry::standard_with(false, true)] {
        for (name, tier) in [
            ("path_info", Tier::Read),
            ("list_directory", Tier::Read),
            ("read_text_file", Tier::Read),
            ("create_directory", Tier::Act),
            ("copy_file", Tier::Act),
            ("write_text_file", Tier::Act),
        ] {
            let tool = registry
                .find(name)
                .unwrap_or_else(|| panic!("missing {name}"));
            assert_eq!(tool.tier(), tier, "{name}");
        }
    }
}

#[test]
fn current_page_kernel_clears_or_replaces_startup_default_without_a_model() {
    struct Window(Value);
    impl ui::UiBridge for Window {
        fn request(&self, action: &str, _: Value) -> Result<Value> {
            assert_eq!(action, "state");
            Ok(self.0.clone())
        }
    }
    let state = |kernel: Value| ToolContext {
        kernel_dir: Some(std::env::temp_dir().join("boot")),
        ui: Some(ui::UiHandle(Arc::new(Window(
            json!({"kernelDir":kernel,"preprocessors":"rust"}),
        )))),
        ..ToolContext::default()
    };
    assert!(state(Value::Null)
        .selected_context()
        .unwrap()
        .kernel_dir
        .is_none());
    let actual = std::env::temp_dir().join("crop");
    assert_eq!(
        state(json!(actual)).selected_context().unwrap().kernel_dir,
        Some(actual)
    );
    assert!(state(json!("relative/kernel")).selected_context().is_err());
}

#[test]
fn cli_history_paths_are_isolated_and_unset_overrides_are_removed() {
    let mut context = ToolContext::default();
    let standalone = context.cli_command();
    context.history_paths = Some(HistoryPaths {
        history_desktop_path: Some("/repos/desktop".into()),
        history_upstream_path: Some("  ".into()),
    });
    let first = context.cli_command();
    context.history_paths = Some(HistoryPaths::default());
    let second = context.cli_command();
    let env = |cmd: &Command| {
        cmd.get_envs()
            .filter(|(k, _)| k.to_string_lossy().starts_with("COLM_HISTORY_"))
            .map(|(k, v)| (k.to_owned(), v.map(ToOwned::to_owned)))
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let desktop = std::ffi::OsStr::new("COLM_HISTORY_DESKTOP_PATH");
    let upstream = std::ffi::OsStr::new("COLM_HISTORY_UPSTREAM_PATH");
    assert!(env(&standalone).is_empty());
    assert_eq!(
        env(&first)[desktop].as_deref(),
        Some(std::ffi::OsStr::new("/repos/desktop"))
    );
    assert_eq!(env(&first)[upstream], None);
    assert_eq!(env(&second)[desktop], None);
    assert_eq!(env(&second)[upstream], None);
}

#[test]
fn remote_only_bridge_does_not_request_window_selection() {
    struct Remote;
    impl ui::UiBridge for Remote {
        fn has_window(&self) -> bool {
            false
        }
        fn request(&self, action: &str, _: Value) -> Result<Value> {
            panic!("unexpected request {action}")
        }
    }
    let ctx = ToolContext {
        ui: Some(ui::UiHandle(Arc::new(Remote))),
        kernel_dir: Some("/fixture".into()),
        ..Default::default()
    };
    let selected = ctx.selected_context().unwrap();
    assert_eq!(selected.kernel_dir, ctx.kernel_dir);
    assert!(selected.ui.is_some());
}
