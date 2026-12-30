use super::*;

#[test]
fn hosts_are_checked_and_strings_quoted_for_the_remote_shell() {
    assert_eq!(Ssh::new(" 7920land ").unwrap().host, "7920land");
    assert!(Ssh::new("zhwei@172.16.100.17").is_ok());
    for bad in ["", "-oProxyCommand=evil", "a b"] {
        assert!(Ssh::new(bad).is_err(), "{bad}");
    }
    assert_eq!(quote("/media/data02/x y"), "'/media/data02/x y'");
    assert_eq!(quote("it's"), r"'it'\''s'");
}

#[test]
fn connection_failures_say_what_to_do() {
    let output = |code, stderr: &str| Output {
        success: false,
        code: Some(code),
        stdout: String::new(),
        stderr: stderr.into(),
    };
    let unreachable = connection_hint(
        "7920l",
        &output(
            255,
            "kex_exchange_identification: Connection closed by remote host",
        ),
    );
    assert!(
        unreachable.contains("cannot connect") && unreachable.contains("7920l"),
        "{unreachable}"
    );
    let password = connection_hint(
        "tianhe",
        &output(255, "Permission denied (publickey,keyboard-interactive)."),
    );
    assert!(
        password.contains("log in once in a terminal (ssh tianhe)"),
        "{password}"
    );
    let hostkey = connection_hint("x", &output(255, "Host key verification failed."));
    assert!(hostkey.contains("host key"), "{hostkey}");
    assert!(connection_hint("x", &output(1, "boom")).starts_with("the remote command failed"));
}

#[cfg(unix)]
#[test]
fn staged_source_upload_retries_partial_transfers_without_local_cat() {
    use crate::engine::{self, Source};
    use std::os::unix::fs::PermissionsExt;
    // Isolate PATH overrides from other tests and never contact a real SSH host.
    const CHILD: &str = "COLM_UPLOAD_STUB_CHILD";
    let root = std::env::temp_dir().join(format!("colm-upload-stub-{}", std::process::id()));
    if std::env::var_os(CHILD).is_none() {
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        for (name, script) in [
            (
                "ssh",
                r#"#!/bin/bash
if [[ "${!#}" == *"tar -czf -"* ]]; then
  head -c 200000 /dev/zero >&2
fi
if [[ "${!#}" == *"tar -xzf -"* && -n "$COLM_MUTATE_SOURCE_TARBALL" ]]; then
  printf changed > "$COLM_MUTATE_SOURCE_TARBALL"
fi
exec /bin/bash -c "${!#}"
"#,
            ),
            (
                "cat",
                "#!/bin/bash\necho local-cat-forbidden >&2; exit 99\n",
            ),
            (
                "tar",
                r#"#!/bin/bash
if [[ "$*" == *"--null"* ]]; then
  head -c 200000 /dev/zero >&2
fi
PATH=/usr/bin:/bin exec tar "$@"
"#,
            ),
            // Production Linux supplies flock; tests run sequentially on macOS too.
            ("flock", "#!/bin/bash\nexit 0\n"),
        ] {
            let path = bin.join(name);
            std::fs::write(&path, script).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "ssh::ssh_tests::staged_source_upload_retries_partial_transfers_without_local_cat",
                "--nocapture",
            ])
            .env(CHILD, &root)
            .env_remove("COLM_MUTATE_SOURCE_TARBALL")
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&root);
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    let root = std::path::PathBuf::from(std::env::var_os(CHILD).unwrap());
    let source = root.join("source");
    std::fs::create_dir_all(&source).unwrap();
    std::fs::write(source.join("Cargo.lock"), "lock").unwrap();
    std::fs::write(source.join("complete.rs"), "complete").unwrap();
    let tarball = root.join("source.tar.gz");
    let pack = || {
        assert!(Command::new("tar")
            .args(["-czf"])
            .arg(&tarball)
            .arg("-C")
            .arg(&source)
            .arg(".")
            .status()
            .unwrap()
            .success());
    };
    pack();
    let server = root.join("server").to_string_lossy().into_owned();
    let ssh = Ssh::new("stub-only").unwrap();
    let transfer = root.join("transfer");
    let remote = root.join("remote");
    let output = root.join("downloaded");
    std::fs::create_dir(&transfer).unwrap();
    let names = vec!["-notes".to_owned(), "two names".to_owned()];
    for name in &names {
        std::fs::write(transfer.join(name), name).unwrap();
    }
    ssh.upload_list(&transfer, &names, remote.to_str().unwrap())
        .unwrap();
    ssh.download(remote.to_str().unwrap(), &names, &output)
        .unwrap();
    for name in &names {
        assert_eq!(std::fs::read_to_string(output.join(name)).unwrap(), *name);
    }
    std::os::unix::fs::symlink("-notes", remote.join("alias")).unwrap();
    assert!(ssh
        .download(remote.to_str().unwrap(), &["alias".into()], &output)
        .is_err());
    assert!(!output.join("alias").is_symlink());
    let snapshot = engine::snapshot(&Source::Tarball(tarball.clone())).unwrap();
    let dest = std::path::PathBuf::from(engine::engine_dir(&server, &snapshot.id)).join("src");
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(dest.join("Cargo.lock"), "partial transfer").unwrap();
    assert!(!engine::uploaded(&ssh, &server, &snapshot.id).unwrap());
    let valid = std::fs::read(&tarball).unwrap();
    std::fs::write(&tarball, &valid[..valid.len() / 2]).unwrap();
    assert!(engine::upload(&ssh, &server, &snapshot).is_err());
    assert!(!engine::uploaded(&ssh, &server, &snapshot.id).unwrap());
    assert_eq!(
        std::fs::read_to_string(dest.join("Cargo.lock")).unwrap(),
        "partial transfer"
    );
    std::fs::write(source.join("Cargo.lock"), "changed lock").unwrap();
    pack();
    let error = engine::upload(&ssh, &server, &snapshot).unwrap_err();
    assert!(error.to_string().contains("source changed"), "{error:#}");
    assert!(!engine::uploaded(&ssh, &server, &snapshot.id).unwrap());
    assert_eq!(
        std::fs::read_to_string(dest.join("Cargo.lock")).unwrap(),
        "partial transfer"
    );
    assert_eq!(
        std::fs::read_dir(dest.parent().unwrap()).unwrap().count(),
        1
    );

    std::fs::write(source.join("Cargo.lock"), "lock").unwrap();
    assert!(Command::new("git")
        .arg("-C")
        .arg(&source)
        .args(["init", "-q"])
        .status()
        .unwrap()
        .success());
    let checkout = engine::snapshot(&Source::Checkout(source.clone())).unwrap();
    std::fs::write(source.join("Cargo.lock"), "changed checkout lock").unwrap();
    let error = engine::upload(&ssh, &server, &checkout).unwrap_err();
    assert!(error.to_string().contains("source changed"), "{error:#}");
    assert!(!engine::uploaded(&ssh, &server, &checkout.id).unwrap());

    std::fs::write(&tarball, valid).unwrap();
    // The fake SSH process changes the original after validation and before reading stdin.
    std::env::set_var("COLM_MUTATE_SOURCE_TARBALL", &tarball);
    assert!(engine::upload(&ssh, &server, &snapshot).unwrap());
    std::env::remove_var("COLM_MUTATE_SOURCE_TARBALL");
    assert_eq!(std::fs::read(&tarball).unwrap(), b"changed");
    assert_eq!(
        std::fs::read_to_string(dest.join("Cargo.lock")).unwrap(),
        "lock"
    );
    assert!(dest.join("complete.rs").is_file());
    assert!(engine::uploaded(&ssh, &server, &snapshot.id).unwrap());
    assert!(!engine::upload(&ssh, &server, &snapshot).unwrap());

    let bin = source.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    for (_, name) in engine::BINARIES {
        let binary = bin.join(name);
        std::fs::write(&binary, "complete").unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    pack();
    let prebuilt = engine::Prebuilt::open(&tarball).unwrap();
    let target = std::path::PathBuf::from(engine::engine_dir(&server, &prebuilt.id));
    std::fs::create_dir_all(target.join("bin")).unwrap();
    std::fs::copy(bin.join("colm-rs"), target.join("bin/colm-rs")).unwrap();
    assert!(!engine::prebuilt_present(&ssh, &server, &prebuilt.id).unwrap());
    assert!(engine::upload_prebuilt(&ssh, &server, &prebuilt).unwrap());
    assert!(target.join(".upload-complete").is_file());
    assert!(!engine::upload_prebuilt(&ssh, &server, &prebuilt).unwrap());
    std::fs::remove_file(bin.join("colm-cli")).unwrap();
    pack();
    let broken = engine::Prebuilt::open(&tarball).unwrap();
    assert!(engine::upload_prebuilt(&ssh, &server, &broken).is_err());
    assert!(!engine::prebuilt_present(&ssh, &server, &broken.id).unwrap());
}

#[cfg(unix)]
#[test]
fn the_servers_environment_script_runs_first_without_touching_stdout() {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let run = |env: Option<&str>, script: &str| {
        let mut child = Command::new("bash")
            .arg("-s")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(with_env_script(env, script).as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        (
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    // What the preparation sets is visible to the script; what it prints is not output.
    let (stdout, stderr) = run(
        Some("echo module-loaded\nexport COLM_TEST_TOOL=conda"),
        "echo \"tool=$COLM_TEST_TOOL\"",
    );
    assert_eq!(stdout, "tool=conda\n");
    assert!(stderr.contains("module-loaded"));
    // Heredoc scripts (how most server commands carry Python) keep working behind it.
    let (stdout, _) = run(
        Some("export COLM_TEST_TOOL=conda"),
        "cat <<'COLM_TEST_EOF'\nheredoc ok\nCOLM_TEST_EOF\necho \"$COLM_TEST_TOOL\"",
    );
    assert_eq!(stdout, "heredoc ok\nconda\n");
    // CRLF line endings from Windows editors are normalized before running in bash.
    let (stdout, stderr) = run(
        Some("echo crlf-loaded\r\nexport COLM_TEST_TOOL=conda_crlf\r\n"),
        "echo \"tool=$COLM_TEST_TOOL\"",
    );
    assert_eq!(stdout, "tool=conda_crlf\n");
    assert!(stderr.contains("crlf-loaded"));
    // Nothing configured: the script goes out unchanged.
    for env in [None, Some(""), Some("  \n")] {
        assert_eq!(with_env_script(env, "echo hi\n"), "echo hi\n");
    }
}

#[test]
fn shared_ssh_command_allows_gui_reply_time_without_changing_batch_timeout() {
    const CHILD: &str = "COLM_SSH_TIMEOUT_TEST_CHILD";
    let Ok(mode) = std::env::var(CHILD) else {
        for mode in ["batch", "none", "config", "key", "password", "key-password"] {
            let mut command = Command::new(std::env::current_exe().unwrap());
            command.args([
                "--exact",
                "ssh::ssh_tests::shared_ssh_command_allows_gui_reply_time_without_changing_batch_timeout",
                "--nocapture",
            ]).env(CHILD, mode)
                .env("COLM_SSH_AUTH_STDIN", if matches!(mode, "batch" | "none") { "0" } else { "1" })
                .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
            if mode == "batch" {
                command
                    .env_remove("COLM_SSH_GUI_BROKER")
                    .env_remove("COLM_SSH_GUI_TOKEN");
            } else {
                command
                    .env("COLM_SSH_GUI_BROKER", "127.0.0.1:1234")
                    .env("COLM_SSH_GUI_TOKEN", "a".repeat(64));
            }
            let mut child = command.spawn().unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(format!("{{\"host\":\"server\",\"auth\":\"{mode}\"}}\n").as_bytes())
                .unwrap();
            let result = child.wait_with_output().unwrap();
            assert!(
                result.status.success(),
                "{} {}",
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr)
            );
        }
        return;
    };
    crate::auth::initialize_from_stdin().unwrap();
    let command = Ssh::new("server").unwrap().command().unwrap();
    let timeouts: Vec<_> = command
        .get_args()
        .filter(|arg| arg.to_string_lossy().starts_with("ConnectTimeout="))
        .collect();
    assert_eq!(
        timeouts,
        [if mode == "batch" {
            "ConnectTimeout=60"
        } else {
            "ConnectTimeout=660"
        }]
    );
    assert!(command
        .get_args()
        .any(|arg| arg == "ServerAliveInterval=15"));
    assert!(command.get_args().any(|arg| arg == "ServerAliveCountMax=2"));
    #[cfg(unix)]
    {
        let paths: Vec<_> = command
            .get_args()
            .filter_map(|arg| arg.to_str()?.strip_prefix("ControlPath="))
            .collect();
        assert_eq!(paths.len(), 1);
        if matches!(mode.as_str(), "password" | "key-password" | "key") {
            assert_eq!(paths, ["none"]);
        } else {
            assert!(paths[0].ends_with("/%C") || paths[0] == "none");
        }
    }
}

#[cfg(unix)]
#[test]
fn control_socket_fits_macos_and_uses_a_private_directory() {
    use std::os::unix::fs::MetadataExt;

    let cmd = Ssh::new("stub-only").unwrap().command().unwrap();
    let path = cmd
        .get_args()
        .find_map(|arg| arg.to_str()?.strip_prefix("ControlPath="))
        .unwrap();
    let dir = path.strip_suffix("/%C").unwrap();
    // OpenSSH appends a temporary suffix before publishing the 40-byte %C hash.
    assert!(dir.len() + 1 + 40 + 17 < 104);
    let meta = std::fs::symlink_metadata(dir).unwrap();
    assert!(meta.is_dir());
    assert_eq!(meta.mode() & 0o077, 0);
    assert_eq!(meta.uid(), current_uid().unwrap());
}

#[cfg(unix)]
#[test]
fn downloaded_files_cannot_follow_existing_links() {
    use std::os::unix::fs::symlink;
    let root = std::env::temp_dir().join(format!("colm-unpack-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let out = root.join("out");
    let outside = root.join("outside");
    std::fs::create_dir(&out).unwrap();
    std::fs::create_dir(&outside).unwrap();
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::fast(),
    ));
    let mut header = tar::Header::new_gnu();
    header.set_mode(0o600);
    header.set_size(2);
    tar.append_data(&mut header, "data/sub/file", &b"ok"[..])
        .unwrap();
    let bytes = tar.into_inner().unwrap().finish().unwrap();
    let extract = || unpack_download(&bytes[..], &["data".into()], &out);
    symlink(&outside, out.join("data")).unwrap();
    assert!(extract().is_err());
    assert!(!outside.join("sub").exists());
    std::fs::remove_file(out.join("data")).unwrap();
    std::fs::create_dir_all(out.join("data/sub")).unwrap();
    let file = out.join("data/sub/file");
    symlink(outside.join("file"), &file).unwrap();
    assert!(extract().is_err());
    assert!(!outside.join("file").exists());
    std::fs::remove_file(&file).unwrap();
    assert!(unpack_download(&bytes[..], &["unrelated".into()], &out).is_err());
    extract().unwrap();
    assert_eq!(std::fs::read(file).unwrap(), b"ok");
    std::fs::remove_dir_all(root).unwrap();
}
