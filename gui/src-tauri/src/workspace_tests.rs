use super::*;

#[test]
fn workspace_names_are_checked_before_they_reach_the_command_line() {
    for ok in ["emis", "fix-1", "a_b", "A1"] {
        assert!(valid_name(ok).is_ok(), "{ok}");
    }
    for bad in ["", "../x", "a/b", "-x", "a b", "a;b", &"x".repeat(41)] {
        assert!(valid_name(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn the_command_line_is_the_command_then_the_arguments() {
    assert_eq!(args("ws-list", &[]), ["ws-list"]);
    assert_eq!(
        args("ws-delete", &["--name", "emis"]),
        ["ws-delete", "--name", "emis"]
    );
}

#[test]
fn create_defaults_to_the_app_source_and_omits_blank_revision() {
    for source in [None, Some("  ")] {
        assert_eq!(
            create_args("experiment", source, Some(" ")).unwrap(),
            ["ws-create", "--name", "experiment", "--from", "app"]
        );
    }
    assert!(create_args("../escape", None, None).is_err());
    for rev in ["--help", "main other", "main\0"] {
        assert!(create_args("experiment", None, Some(rev)).is_err());
    }
}

#[test]
fn create_validates_local_sources_and_preserves_single_arguments() {
    let root = std::env::temp_dir().join(format!("colm workspace args {}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let package = root.join("source.tar.gz");
    std::fs::write(&package, b"fixture").unwrap();
    for source in [&root, &package] {
        let source = source.to_str().unwrap();
        assert_eq!(
            create_args("experiment", Some(source), Some(" feature/test ")).unwrap(),
            [
                "ws-create",
                "--name",
                "experiment",
                "--from",
                source,
                "--rev",
                "feature/test"
            ]
        );
    }
    let wrong_file = root.join("source.txt");
    std::fs::write(&wrong_file, b"fixture").unwrap();
    for bad in [
        "relative/repo",
        "https://example.com/repo",
        "app",
        "\0",
        wrong_file.to_str().unwrap(),
        root.join("missing").to_str().unwrap(),
    ] {
        assert!(
            create_args("experiment", Some(bad), None).is_err(),
            "{bad:?}"
        );
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn remote_workspace_commands_reject_unknown_actions_and_keep_json_as_one_argument() {
    let request =
        serde_json::json!({"action":"verify", "case":"/data/case with spaces", "preset":"default"});
    let command = remote_args("demo", "submit", None, Some(&request)).unwrap();
    assert_eq!(command.last().unwrap(), &request.to_string());
    assert_eq!(command[0], "remote-workspace");
    assert!(remote_args("demo", "shell", None, None).is_err());
    assert!(remote_args(
        "demo",
        "submit",
        None,
        Some(&serde_json::json!({"action":"shell"}))
    )
    .is_err());
    assert!(remote_args("demo", "cancel", Some("../escape"), None).is_err());
    assert!(remote_args("demo", "status", None, None).is_err());
    assert!(remote_args("demo", "list", None, None).is_ok());
    assert_eq!(
        remote_args("demo", "fetch", Some("job-123"), None)
            .unwrap()
            .last()
            .unwrap(),
        "job-123"
    );
}

#[test]
fn remote_knowledge_does_not_require_a_local_workspace_or_job() {
    let request = serde_json::json!({"source":"/data/source with spaces","query":"water","paths":["crates/core/src/lib.rs"]});
    let args = remote_args("", "knowledge", None, Some(&request)).unwrap();
    assert_eq!(args.last().unwrap(), &request.to_string());
    // knowledge 不传只被 submit 读取的 `--name`（F-L-05/L-02 同族假参数）。
    assert!(!args.iter().any(|arg| arg == "--name"), "{args:?}");
    let submit = remote_args(
        "ws",
        "submit",
        None,
        Some(&serde_json::json!({"action":"test","target":{"kind":"engine"},"budget":{"threads":1,"jobs":1}})),
    )
    .unwrap();
    assert!(submit.iter().any(|arg| arg == "--name"), "{submit:?}");
    assert!(remote_args("", "knowledge", None, None).is_err());
    assert!(remote_args("../escape", "knowledge", None, Some(&request)).is_err());
    assert!(remote_args("", "submit", None, Some(&request)).is_err());
}

#[test]
fn version_checks_and_provenance_reads_validate_before_the_command_line() {
    let kernel = std::env::temp_dir().join("kernels").join("default");
    let kernel = kernel.to_str().unwrap();
    let command = version_check_args("snow", kernel, None).unwrap();
    assert_eq!(
        command,
        [
            "version-check",
            "--name",
            "snow",
            "--kernel",
            kernel,
            "--engine",
            "rust"
        ]
    );
    assert_eq!(
        version_check_args("snow", kernel, Some("fortran")).unwrap()[6],
        "fortran"
    );
    assert!(version_check_args("../x", kernel, None).is_err());
    assert!(version_check_args("snow", "kernels/default", None).is_err());
    assert!(version_check_args("snow", kernel, Some("auto")).is_err());
}

#[test]
fn a_new_version_can_start_from_another_version_and_carry_a_purpose() {
    assert_eq!(
        version_create_args(
            "snow",
            Some("beta"),
            Some("  lower aged-snow NIR albedo  "),
            None,
            None
        )
        .unwrap(),
        [
            "ws-create",
            "--name",
            "snow",
            "--from",
            "ws:beta",
            "--note",
            "lower aged-snow NIR albedo"
        ]
    );
    assert_eq!(
        version_create_args("snow", Some(" "), Some(""), None, None).unwrap(),
        ["ws-create", "--name", "snow", "--from", "app"]
    );
    assert!(version_create_args("snow", Some("../x"), None, None, None).is_err());
    assert!(version_create_args("snow", None, Some(&"x".repeat(501)), None, None).is_err());
}

#[test]
fn local_checks_map_to_fixed_commands() {
    assert_eq!(
        check_args("snow", "build-engine", None, None, None).unwrap(),
        ["ws-build-engine", "--name", "snow"]
    );
    assert_eq!(
        check_args("snow", "build-kernel", Some("usgs"), None, None).unwrap(),
        ["ws-build-kernel", "--name", "snow", "--preset", "usgs"]
    );
    assert_eq!(
        check_args("snow", "test-cargo", None, None, None).unwrap()[6],
        "colm-core"
    );
    assert_eq!(
        check_args("snow", "test-drift", None, None, None).unwrap()[4],
        "drift"
    );
    let case = std::env::temp_dir().join("case");
    let case = case.to_str().unwrap();
    assert_eq!(
        check_args("snow", "parity", None, None, Some(case)).unwrap(),
        [
            "ws-parity",
            "--name",
            "snow",
            "--case",
            case,
            "--preset",
            "default"
        ]
    );
    assert!(check_args("snow", "parity", None, None, None).is_err());
    assert!(check_args("snow", "parity", None, None, Some("rel/case")).is_err());
    assert!(check_args("snow", "build-kernel", Some("../x"), None, None).is_err());
    assert!(check_args("snow", "test-cargo", None, Some("a b"), None).is_err());
    assert!(check_args("snow", "rm", None, None, None).is_err());
}

#[test]
fn single_file_commands_validate_paths_and_messages() {
    assert_eq!(
        file_args("demo", "a tab\tline\n.rs", None).unwrap(),
        ["ws-diff", "--name", "demo", "--path", "a tab\tline\n.rs"]
    );
    assert_eq!(
        file_args("demo", "x.rs", Some("restore")).unwrap(),
        [
            "ws-revert-file",
            "--name",
            "demo",
            "--path",
            "x.rs",
            "--message",
            "restore"
        ]
    );
    for path in [
        "",
        "/x",
        "../x",
        "a/../x",
        "a\\b",
        "C:/x",
        "a\0b",
        ".git/config",
        "Oracle/Golden/a",
        "oracle/golden",
        "a//b",
    ] {
        assert!(file_args("demo", path, None).is_err(), "{path:?}");
    }
    for message in ["", "a\nb", "a\rb", "a\0b", &"x".repeat(201)] {
        assert!(file_args("demo", "x", Some(message)).is_err());
    }
}

#[test]
fn text_saves_carry_a_content_baseline_and_creates_never_do() {
    let hash = "a".repeat(64);
    let save = write_file_args("demo", "vendor/a.F90", "  fix k  ", Some(&hash), false).unwrap();
    assert_eq!(
        save,
        [
            "ws-write",
            "--name",
            "demo",
            "--path",
            "vendor/a.F90",
            "--message",
            "fix k",
            "--expect-sha256",
            &hash
        ]
    );
    assert!(!save.iter().any(|argument| argument == "--create-only"));
    let create = write_file_args("demo", "vendor/b.F90", "add", None, true).unwrap();
    assert_eq!(
        create,
        [
            "ws-write",
            "--name",
            "demo",
            "--path",
            "vendor/b.F90",
            "--message",
            "add",
            "--create-only",
            "1"
        ]
    );
    assert!(!create.iter().any(|argument| argument == "--expect-sha256"));
    // 新建要求文件不存在，基线要求文件存在且没变：两者叠加没有意义，直接拒绝。
    assert!(write_file_args("demo", "a.F90", "x", Some(&hash), true).is_err());
    // 基线形状不对（不是 64 位十六进制）不进命令行；空白等于没给。
    for bad in ["abc", &"g".repeat(64), &"a".repeat(63)] {
        assert!(
            write_file_args("demo", "a.F90", "x", Some(bad), false).is_err(),
            "{bad}"
        );
    }
    assert_eq!(
        write_file_args("demo", "a.F90", "x", Some("   "), false)
            .unwrap()
            .len(),
        7,
        "空白基线等于没给；命令只有 ws-write 和那五个必填参数"
    );
    // 大写哈希规范化成小写，避免同一内容因为大小写被写入端判成冲突。
    assert_eq!(
        write_file_args("demo", "a.F90", "x", Some(&"A".repeat(64)), false)
            .unwrap()
            .last()
            .unwrap(),
        &hash
    );
    assert!(write_file_args("demo", "../a.F90", "x", None, true).is_err());
    assert!(write_file_args("demo", "a.F90", "", None, true).is_err());
}

#[test]
fn adding_local_files_can_refuse_to_replace_an_existing_name() {
    let command = put_args(
        "demo",
        "vendor/table.nc",
        "/tmp/table.nc",
        false,
        "add",
        true,
    )
    .unwrap();
    assert_eq!(
        command,
        [
            "ws-put",
            "--name",
            "demo",
            "--path",
            "vendor/table.nc",
            "--from",
            "/tmp/table.nc",
            "--message",
            "add",
            "--create-only",
            "1"
        ]
    );
    // 界面上的"替换"不带 create-only：保持整文件覆盖语义。
    let replace = put_args(
        "demo",
        "vendor/table.nc",
        "/tmp/table.nc",
        false,
        "fix",
        false,
    )
    .unwrap();
    assert!(!replace.iter().any(|argument| argument == "--create-only"));
    // 文件夹替换没有新建语义。
    assert!(put_args("demo", "vendor/main", "/tmp/main", true, "x", true).is_err());
    assert!(put_args("demo", "../x", "/tmp/x", false, "x", false).is_err());
    assert!(put_args("demo", "x", "/tmp/x", false, "", false).is_err());
}

#[test]
fn cli_option_like_free_text_is_rejected_at_the_gui_boundary() {
    // 实测：`colm-cli ws-create --name x --from app --note --example` 会被全局参数解析当成
    // 「--note 缺值」，退出 1；在 Tauri 边界挡住并说清原因（不改全局解析）。
    let error = reject_option_like("--example", "目的", "Purpose").unwrap_err();
    assert!(error.contains("目的不能以 -- 开头"), "{error}");
    assert!(
        error.contains("Purpose must not start with --"),
        "错误要双语：{error}"
    );
    // 单个 `-` 不会被 CLI 当成选项；中间出现 `--` 也不是问题。
    assert!(reject_option_like("-x", "目的", "Purpose").is_ok());
    assert!(reject_option_like("调整 a--b 的参数", "目的", "Purpose").is_ok());

    for error in [
        version_create_args("snow", None, Some("--example"), None, None).unwrap_err(),
        version_create_args("snow", None, Some("  --example"), None, None).unwrap_err(),
        write_file_args("demo", "a.F90", "--example", None, true).unwrap_err(),
        put_args("demo", "a.F90", "/tmp/a.F90", false, "--example", false).unwrap_err(),
        file_args("demo", "a.F90", Some("--example")).unwrap_err(),
        file_args("demo", "--example", None).unwrap_err(),
        put_args("demo", "--example", "/tmp/a", false, "x", false).unwrap_err(),
    ] {
        assert!(error.contains("不能以 -- 开头"), "{error}");
        assert!(
            error.contains("must not start with --"),
            "错误要双语：{error}"
        );
    }
    // 正常文本/路径照旧通过。
    assert!(version_create_args("snow", None, Some("改用新的参数"), None, None).is_ok());
    assert!(write_file_args("demo", "a.F90", "fix k", None, true).is_ok());
}

#[test]
fn workspace_open_confines_targets_and_requires_a_native_editor_choice() {
    let root = std::env::temp_dir().join(format!("colm-open-{}", std::process::id()));
    let src = root.join("src");
    std::fs::create_dir_all(src.join(".git")).unwrap();
    let file = src.join("test.F90");
    std::fs::write(&file, "").unwrap();
    assert_eq!(
        workspace_target(&root, None).unwrap(),
        src.canonicalize().unwrap()
    );
    assert_eq!(
        workspace_target(&root, Some("test.F90")).unwrap(),
        file.canonicalize().unwrap()
    );
    assert!(workspace_target(&root, Some("../src/test.F90")).is_err());
    assert!(selected_editor(std::env::current_exe().unwrap().to_str().unwrap()).is_err());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&root, src.join("outside")).unwrap();
        std::os::unix::fs::symlink(src.join(".git"), src.join("hidden")).unwrap();
        for link in ["outside", "hidden"] {
            assert!(workspace_target(&root, Some(link)).is_err());
        }
    }
    #[cfg(target_os = "macos")]
    let editor = root.join("Editor.app");
    #[cfg(target_os = "macos")]
    std::fs::create_dir(&editor).unwrap();
    #[cfg(not(target_os = "macos"))]
    let editor = std::env::current_exe().unwrap();
    select_editor(editor.to_str());
    assert_eq!(
        selected_editor(editor.to_str().unwrap()).unwrap(),
        editor.canonicalize().unwrap()
    );
    select_editor(None);
    assert!(selected_editor(editor.to_str().unwrap()).is_err());
    std::fs::remove_dir_all(root).unwrap();
}
