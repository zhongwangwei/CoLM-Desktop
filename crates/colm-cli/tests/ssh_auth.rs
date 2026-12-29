#![cfg(unix)]

use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};

use serde_json::json;

#[test]
fn packaged_cli_serves_only_the_target_password_without_exposing_it() {
    let dir = std::env::temp_dir().join(format!("colm-cli-ssh-auth-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let stub = dir.join("ssh");
    std::fs::write(&stub, r#"#!/bin/bash
set -eu
if [ "$1" = '-G' ]; then
  printf 'user researcher\nhostname server\nhostkeyalias trusted-target\n'
  exit 0
fi
[[ "$*" != *'test-only secret'* ]]
! env | /usr/bin/grep -q 'test-only secret'
if [ "$COLM_TEST_AUTH_MODE" = config ]; then
  [[ "$*" != *'StrictHostKeyChecking='* ]]
else
  [[ "$*" == *'StrictHostKeyChecking=yes'* ]]
fi
if [[ "$*" == *'BatchMode=no'* ]]; then
  [[ "$*" == *'ControlPath=none'* ]]
  [[ "$SSH_ASKPASS_REQUIRE" = force ]]
  if "$SSH_ASKPASS" "researcher@jump-host's password: "; then exit 91; fi
  password=$("$SSH_ASKPASS" "researcher@trusted-target's password: ")
  [[ "$password" = 'test-only secret' ]]
  if [[ "$*" == *'fail-only'* ]]; then
    printf '%s\n' "$password" >&2
    exit 255
  fi
else
  [[ "$*" == *'BatchMode=yes'* ]]
  [[ -z "${COLM_SSH_ASKPASS_TOKEN:-}" ]]
fi
cat >/dev/null
printf 'hostname=stub\nos=Linux\narch=x86_64\ncargo=cargo\ncmake=cmake\ncc=cc\nroot_exists=1\nroot_writable=1\n'
"#).unwrap();
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    let call = |mode: &str, host: &str| {
        let payload = json!({"host":host,"username":"researcher","port":2222,
            "auth":mode,"identity_file":"","password":if mode == "password" { Some("test-only secret") } else { None }});
        let mut child = Command::new(env!("CARGO_BIN_EXE_colm-cli"))
            .args(["remote-probe", "--host", host, "--root", "/data/colm"])
            .env("PATH", format!("{}:/usr/bin:/bin", dir.display()))
            .env("COLM_SSH_AUTH_STDIN", "1")
            .env("COLM_TEST_AUTH_MODE", mode)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(child.stdin.take().unwrap(), "{payload}").unwrap();
        child.wait_with_output().unwrap()
    };
    for mode in ["config", "key", "password"] {
        let output = call(mode, "server");
        assert!(
            output.status.success(),
            "{mode}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let answer: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(answer["hostname"], "stub");
        assert!(!String::from_utf8_lossy(&output.stdout).contains("test-only secret"));
    }
    let failed = call("password", "fail-only");
    assert!(!failed.status.success());
    assert!(!String::from_utf8_lossy(&failed.stderr).contains("test-only secret"));
    assert!(String::from_utf8_lossy(&failed.stderr).contains("[redacted]"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn invalid_utf8_arguments_and_askpass_prompts_fail_without_panicking() {
    use std::os::unix::ffi::OsStringExt;
    for askpass in [false, true] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_colm-cli"));
        command.env_remove("COLM_SSH_ASKPASS_BROKER");
        if askpass {
            command.env("COLM_SSH_ASKPASS_BROKER", "127.0.0.1:1");
        } else {
            command.arg("case-crop");
        }
        let output = command
            .arg(std::ffi::OsString::from_vec(vec![0xff]))
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(!String::from_utf8_lossy(&output.stderr).contains("panicked"));
        assert!(output.stdout.is_empty());
        if !askpass {
            assert!(String::from_utf8_lossy(&output.stderr).contains("not valid UTF-8"));
        }
    }
}

#[test]
fn validating_a_project_does_not_consult_the_active_ssh_connection() {
    use colm_remote::auth::{check_connection, Connection};
    check_connection(Some(&Connection {
        host: "server-a".into(),
        username: String::new(),
        port: 0,
        auth: "config".into(),
        identity_file: String::new(),
    }))
    .unwrap();
    let mut cfg = colm_config::parse_config_str(
        r#"
api_version: colm/v1
name: demo
paths: {root: /tmp/demo}
case: {kind: unstructured, unstructured: {mesh_file: mesh.nc}}
forcing: {preset: CMFDv2, dir: met}
time: {run: {start: 2019-01-01, end: 2019-12-31}}
execution: {target: slurm, host: server-b}
"#,
    )
    .unwrap();
    assert!(colm_config::validate_config(&cfg, false).ok);
    assert!(colm_remote::ssh::Ssh::new("server-b").is_err());
    for invalid in ["", "-bad", "a b", "bad:host", "bad/path", "bad\\path"] {
        cfg.config.execution.host = Some(invalid.into());
        assert!(!colm_config::validate_config(&cfg, false).ok, "{invalid}");
    }
}

#[test]
fn remote_config_upload_preserves_paths_and_submits_only_after_both_commands_succeed() {
    let dir = std::env::temp_dir().join(format!("colm-config-upload-{}", std::process::id()));
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let stub = |name: &str, text: &str| {
        let path = bin.join(name);
        std::fs::write(&path, format!("#!/bin/bash\nset -eu\n{text}\n")).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    stub(
        "ssh",
        r#"
[[ "$1" == -- && "$2" == server-b ]]
if [[ "$3" == "bash -- "* ]]; then
    test -s "$DEST/cases/demo/case.nml"
    touch "$MARKER"
    exit 0
fi
exec bash -c "$3""#,
    );
    stub("rsync", "exit 91");
    let remote = dir.join("remote's project $HOME");
    let marker = dir.join("submitted");
    let yaml = dir.join("demo.yaml");
    std::fs::write(
        &yaml,
        format!(
            r#"
api_version: colm/v1
name: demo
paths: {{root: "{}"}}
case: {{kind: unstructured, unstructured: {{mesh_file: mesh.nc}}}}
forcing: {{preset: CMFDv2, dir: met}}
time: {{run: {{start: 2019-01-01, end: 2019-12-31}}}}
execution: {{target: slurm, host: server-b}}
"#,
            remote.display()
        ),
    )
    .unwrap();
    let call = |program: &str| {
        let mut cmd = Command::new(program);
        cmd.env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .env("COLM_AUDIT_BY_PARENT", "1")
            .env("MARKER", &marker)
            .env("DEST", &remote);
        cmd
    };
    let run = || {
        call(env!("CARGO_BIN_EXE_colm-cli"))
            .args(["config", "run"])
            .arg(&yaml)
            .arg("--out")
            .arg(dir.join("local's project"))
            .arg("--submit-remote")
            .output()
            .unwrap()
    };
    let output = run();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(marker.is_file());
    std::fs::remove_file(&marker).unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    let printed = stdout
        .lines()
        .skip_while(|s| !s.starts_with("  (set -o pipefail"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(call("bash")
        .args(["-c", &printed])
        .status()
        .unwrap()
        .success());
    assert!(marker.is_file());
    std::fs::remove_file(&marker).unwrap();
    // Simulate a valid archive followed by a local read failure, then a remote failure.
    stub(
        "tar",
        r#"/usr/bin/tar "$@"; if [[ "$1" == -czf ]]; then exit 1; fi"#,
    );
    assert!(!run().status.success());
    assert!(!marker.exists());
    stub(
        "tar",
        r#"/usr/bin/tar "$@"; if [[ "$1" == -xzf ]]; then exit 1; fi"#,
    );
    assert!(!run().status.success());
    assert!(!marker.exists());
    std::fs::remove_dir_all(dir).unwrap();
}
