use super::*;
use crate::layout::layout_tests::{source_repo, temp};
use std::path::PathBuf;

/// 把 Fortran 里的常数 2.0 改成 3.0 的补丁（路径相对仓库根）。
const FORTRAN_DIFF: &str = "diff --git a/vendor/CoLM202X/main/MOD_Demo.F90 b/vendor/CoLM202X/main/MOD_Demo.F90\n--- a/vendor/CoLM202X/main/MOD_Demo.F90\n+++ b/vendor/CoLM202X/main/MOD_Demo.F90\n@@ -1,5 +1,5 @@\n MODULE MOD_Demo\n   IMPLICIT NONE\n-  REAL(8), PARAMETER :: k = 2.0\n+  REAL(8), PARAMETER :: k = 3.0\n CONTAINS\n   SUBROUTINE twice(x, y)\n     REAL(8), INTENT(in) :: x\n";

fn fresh(tag: &str) -> (PathBuf, Workspace) {
    let root = temp(tag);
    let repo = root.join("source");
    source_repo(&repo);
    let ws = Workspace::create(&root.join("ws"), "demo", repo.to_str().unwrap(), None).unwrap();
    (root, ws)
}

#[test]
fn paths_are_extracted_and_the_forbidden_ones_refused() {
    let paths = touched_paths(FORTRAN_DIFF).unwrap();
    assert_eq!(paths, ["vendor/CoLM202X/main/MOD_Demo.F90"]);
    let created = "diff --git a/new.rs b/new.rs\nnew file mode 100644\n--- /dev/null\n+++ b/new.rs\n@@ -0,0 +1 @@\n+fn x() {}\n";
    assert_eq!(touched_paths(created).unwrap(), ["new.rs"]);
    assert!(touched_paths("just words\n").is_err());
    assert!(touched_paths(&created.replace("100644", "120000")).is_err());
    assert!(touched_paths(&created.replace("+++ b/", "+++ other/")).is_err());
    assert!(touched_paths("--- other/demo.rs\n+++ b/demo.rs\n").is_err());
    assert_eq!(
        touched_paths("rename from a/notes\nrename to b/notes\n").unwrap(),
        ["a/notes", "b/notes"]
    );
    for bad in [
        "../outside",
        "/etc/passwd",
        "a/../../b",
        ".git/config",
        "src/.git/hooks/x",
        "oracle/golden/CN-Cng.nc",
        "oracle/golden",
        "Oracle/Golden",
        "",
        "a\\b",
    ] {
        assert!(check_path(bad).is_err(), "{bad:?}");
    }
    for ok in [
        "crates/colm-core/src/demo.rs",
        "vendor/CoLM202X/main/MOD_Demo.F90",
        "oracle/scripts/x.sh",
    ] {
        assert!(check_path(ok).is_ok(), "{ok}");
    }
}

#[test]
fn a_patch_becomes_a_commit_and_can_be_reverted() {
    let (root, ws) = fresh("patch");
    let applied = apply(&ws, FORTRAN_DIFF, "k = 3").unwrap();
    assert_eq!(applied.files, ["vendor/CoLM202X/main/MOD_Demo.F90"]);
    let text = std::fs::read_to_string(ws.src().join("vendor/CoLM202X/main/MOD_Demo.F90")).unwrap();
    assert!(text.contains("k = 3.0") && !text.contains("k = 2.0"));
    let commits = git::commits_since(&ws.src(), &ws.info.base_commit).unwrap();
    assert_eq!(commits.len(), 1);
    assert_eq!(commits[0].subject, "ws: k = 3");
    assert!(!git::is_dirty(&ws.src()).unwrap());

    // 再打同一个补丁：已经改过了，应用不上，文件不动。
    let err = apply(&ws, FORTRAN_DIFF, "again").unwrap_err();
    assert!(format!("{err:#}").contains("does not apply"), "{err:#}");
    assert_eq!(
        git::commits_since(&ws.src(), &ws.info.base_commit)
            .unwrap()
            .len(),
        1
    );

    // 撤回到基线：文件回到原样，提交被丢弃。
    revert_to(&ws, &ws.info.base_commit).unwrap();
    let text = std::fs::read_to_string(ws.src().join("vendor/CoLM202X/main/MOD_Demo.F90")).unwrap();
    assert!(text.contains("k = 2.0"));
    assert!(git::commits_since(&ws.src(), &ws.info.base_commit)
        .unwrap()
        .is_empty());
    // 只能撤回到工作区自己的提交；乱写的提交号也拒绝。
    assert!(revert_to(&ws, "zzzz").is_err());
    assert!(revert_to(&ws, "").is_err());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn bad_patches_change_nothing() {
    let (root, ws) = fresh("bad");
    let before = git::head(&ws.src()).unwrap();
    // 越界、碰黄金、二进制、超大、空提交说明、碰不存在的内容。
    let outside = FORTRAN_DIFF.replace("vendor/CoLM202X/main/MOD_Demo.F90", "../evil.F90");
    assert!(apply(&ws, &outside, "x").is_err());
    let golden = FORTRAN_DIFF.replace("vendor/CoLM202X/main/MOD_Demo.F90", "oracle/golden/a.nc");
    assert!(apply(&ws, &golden, "x").is_err());
    assert!(apply(&ws, &format!("{FORTRAN_DIFF}GIT binary patch\n"), "x").is_err());
    assert!(apply(&ws, &"x".repeat(MAX_PATCH_BYTES + 1), "x").is_err());
    assert!(apply(&ws, FORTRAN_DIFF, "").is_err());
    assert!(apply(&ws, FORTRAN_DIFF, "two\nlines").is_err());
    let wrong = FORTRAN_DIFF.replace("k = 2.0", "k = 9.0");
    assert!(apply(&ws, &wrong, "x").is_err());
    assert_eq!(git::head(&ws.src()).unwrap(), before);
    assert!(!git::is_dirty(&ws.src()).unwrap());

    // 工作区里有没提交的改动时拒绝，免得把别人的改动混进补丁提交。
    std::fs::write(ws.src().join("stray.txt"), "x").unwrap();
    git::run(&ws.src(), &["add", "stray.txt"]).unwrap();
    assert!(apply(&ws, FORTRAN_DIFF, "x").is_err());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_whole_change_can_be_exported_as_one_patch() {
    let (root, ws) = fresh("export");
    apply(&ws, FORTRAN_DIFF, "k = 3").unwrap();
    let exported = export(&ws).unwrap();
    assert!(exported.contains("-  REAL(8), PARAMETER :: k = 2.0"));
    assert!(exported.contains("+  REAL(8), PARAMETER :: k = 3.0"));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn quoted_protected_paths_are_rejected_before_any_file_changes() {
    let (root, ws) = fresh("quoted");
    let path = ws.src().join("oracle/golden/reference.txt");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "original\n").unwrap();
    git::run(&ws.src(), &["add", "."]).unwrap();
    git::run(&ws.src(), &["commit", "-m", "fixture"]).unwrap();
    let before = ws.head().unwrap();
    let diff = "diff --git \"a/oracle/golden/reference.txt\" \"b/oracle/golden/reference.txt\"\n--- \"a/oracle/golden/reference.txt\"\n+++ \"b/oracle/golden/reference.txt\"\n@@ -1 +1 @@\n-original\n+tampered\n";
    let err = apply(&ws, diff, "tamper").unwrap_err();
    assert!(err.to_string().contains("quoted"));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "original\n");
    assert_eq!(ws.head().unwrap(), before);
    assert!(!git::is_dirty(&ws.src()).unwrap());
    let _ = std::fs::remove_dir_all(root);
}

/// 只改权限的一段没有 `---`/`+++`，路径只在 `diff --git` 头里；它和一段正常改动拼在一起时也要被挡住。
#[test]
fn mode_only_sections_on_protected_paths_are_rejected() {
    let (root, ws) = fresh("modeonly");
    let golden = ws.src().join("oracle/golden/reference.txt");
    std::fs::create_dir_all(golden.parent().unwrap()).unwrap();
    std::fs::write(&golden, "original\n").unwrap();
    crate::git::run(&ws.src(), &["add", "-A"]).unwrap();
    crate::git::run(&ws.src(), &["commit", "-q", "-m", "golden"]).unwrap();
    let diff = format!(
        "diff --git a/oracle/golden/reference.txt b/oracle/golden/reference.txt\nold mode 100644\nnew mode 100755\n{FORTRAN_DIFF}"
    );
    assert!(touched_paths(&diff)
        .unwrap()
        .iter()
        .any(|p| p == "oracle/golden/reference.txt"));
    assert!(apply(&ws, &diff, "x").is_err());
    let mode = std::fs::metadata(&golden).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            mode.permissions().mode() & 0o111,
            0,
            "the protected file must keep its mode"
        );
    }
    let _ = mode;
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn diff_headers_with_spaces_and_renames_are_split_correctly() {
    assert_eq!(
        header_paths("a/my dir/x.F90 b/my dir/x.F90").unwrap(),
        ["my dir/x.F90"]
    );
    assert_eq!(
        header_paths("a/old.rs b/new.rs").unwrap(),
        ["old.rs", "new.rs"]
    );
    assert!(header_paths("old.rs new.rs").is_err());
}

/// 路径写法不同、落到的是同一个受保护文件：空段、`.` 段、大小写（macOS 与 Windows 的文件系统不分大小写）。
#[test]
fn protected_paths_cannot_be_reached_through_another_spelling() {
    for path in [
        "oracle//golden/ref.txt",
        "oracle/./golden/ref.txt",
        "./oracle/golden/ref.txt",
        "Oracle/Golden/ref.txt",
        "ORACLE/golden/ref.txt",
        ".GIT/config",
        "crates/x/.Git/hooks/pre-commit",
        "crates//colm-core/src/lib.rs",
    ] {
        assert!(check_path(path).is_err(), "{path} must be rejected");
    }
    assert!(check_path("crates/colm-core/src/lib.rs").is_ok());
    assert!(check_path("oracle/scripts/build_kernel.sh").is_ok());
}

#[test]
fn file_restore_is_literal_and_preserves_other_changes() {
    let (root, ws) = fresh("single-file");
    // Windows forbids pathspec-magic punctuation and control characters in filenames.
    let odd = if cfg!(windows) {
        "literal [ab] file.rs"
    } else {
        ":(glob)* tab\tline\n.rs"
    };
    std::fs::write(ws.src().join(odd), "new\n").unwrap();
    git::run(&ws.src(), &["add", "-A"]).unwrap();
    git::run(&ws.src(), &["commit", "-qm", "new file"]).unwrap();
    apply(&ws, FORTRAN_DIFF, "other file").unwrap();
    assert!(ws
        .changes_from_official()
        .unwrap()
        .iter()
        .any(|f| f.path == odd));
    assert!(diff_file(&ws, odd).unwrap().diff.contains("+new"));
    let count = git::commits_since(&ws.src(), ws.official_base())
        .unwrap()
        .len();
    revert_file(&ws, odd, "restore new file").unwrap();
    assert!(!ws.src().join(odd).exists());
    assert!(
        std::fs::read_to_string(ws.src().join("vendor/CoLM202X/main/MOD_Demo.F90"))
            .unwrap()
            .contains("k = 3.0")
    );
    assert_eq!(
        git::commits_since(&ws.src(), ws.official_base())
            .unwrap()
            .len(),
        count + 1
    );
    assert!(!git::is_dirty(&ws.src()).unwrap());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn restore_deleted_file_and_inherited_changes_against_official() {
    let (root, mut ws) = fresh("restore-deleted");
    let file = "vendor/CoLM202X/main/MOD_Demo.F90";
    apply(&ws, FORTRAN_DIFF, "parent change").unwrap();
    let official = ws.info.base_commit.clone();
    let parent = ws.head().unwrap();
    ws.update(|info| {
        info.root_commit = Some(official);
        info.base_commit = parent;
    })
    .unwrap();
    assert!(diff_file(&ws, file).unwrap().diff.contains("k = 2.0"));
    git::run(&ws.src(), &["rm", "--", file]).unwrap();
    git::run(&ws.src(), &["commit", "-qm", "delete"]).unwrap();
    revert_file(&ws, file, "restore official").unwrap();
    assert!(std::fs::read_to_string(ws.src().join(file))
        .unwrap()
        .contains("k = 2.0"));
    assert!(ws.changes_from_official().unwrap().is_empty());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn invalid_or_dirty_file_restore_changes_nothing() {
    let (root, ws) = fresh("restore-denied");
    apply(&ws, FORTRAN_DIFF, "change").unwrap();
    let head = ws.head().unwrap();
    for path in [
        "../x",
        "/tmp/x",
        "a\\b",
        "a\0b",
        ".git/config",
        "oracle/golden/x",
        "C:/x",
        "absent",
        "vendor",
    ] {
        assert!(diff_file(&ws, path).is_err(), "{path:?}");
        assert!(revert_file(&ws, path, "restore").is_err(), "{path:?}");
    }
    let file = "vendor/CoLM202X/main/MOD_Demo.F90";
    for message in ["", "a\nb", "a\rb", "a\0b"] {
        assert!(revert_file(&ws, file, message).is_err());
    }
    std::fs::write(ws.src().join("uncommitted"), "keep").unwrap();
    assert!(revert_file(&ws, file, "restore").is_err());
    assert_eq!(ws.head().unwrap(), head);
    assert_eq!(
        std::fs::read_to_string(ws.src().join("uncommitted")).unwrap(),
        "keep"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[test]
fn file_actions_reject_symlink_files_and_parents() {
    let (root, ws) = fresh("restore-symlink");
    std::os::unix::fs::symlink("/tmp", ws.src().join("link")).unwrap();
    git::run(&ws.src(), &["add", "link"]).unwrap();
    git::run(&ws.src(), &["commit", "-qm", "link"]).unwrap();
    assert!(diff_file(&ws, "link").is_err());
    assert!(revert_file(&ws, "link", "restore").is_err());
    apply(&ws, FORTRAN_DIFF, "change").unwrap();
    std::fs::remove_dir_all(ws.src().join("vendor")).unwrap();
    std::os::unix::fs::symlink("/tmp", ws.src().join("vendor")).unwrap();
    assert!(diff_file(&ws, "vendor/CoLM202X/main/MOD_Demo.F90").is_err());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn diff_output_is_bounded_and_binary_is_described() {
    let (root, ws) = fresh("bounded-diff");
    std::fs::write(ws.src().join("large"), "line\n".repeat(MAX_PATCH_BYTES)).unwrap();
    std::fs::write(ws.src().join("binary"), [0, 1, 2]).unwrap();
    git::run(&ws.src(), &["add", "-A"]).unwrap();
    git::run(&ws.src(), &["commit", "-qm", "fixtures"]).unwrap();
    let diff = diff_file(&ws, "large").unwrap();
    assert!(diff.truncated);
    assert!(diff.diff.len() <= MAX_PATCH_BYTES);
    assert!(diff_file(&ws, "binary")
        .unwrap()
        .diff
        .contains("Binary files"));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn renamed_files_are_separate_literal_changes() {
    let (root, ws) = fresh("rename-file");
    let original = "vendor/CoLM202X/main/MOD_Demo.F90";
    let renamed = if cfg!(windows) {
        "renamed [ab] file.F90"
    } else {
        "renamed file\t\n.F90"
    };
    git::run(&ws.src(), &["mv", "--", original, renamed]).unwrap();
    git::run(&ws.src(), &["commit", "-qm", "rename"]).unwrap();
    let files = ws.changes_from_official().unwrap();
    assert_eq!(files.len(), 2);
    assert!(files.iter().any(|f| f.path == original));
    assert!(files.iter().any(|f| f.path == renamed));
    revert_file(&ws, original, "restore original").unwrap();
    assert!(ws.src().join(original).is_file());
    assert!(ws.src().join(renamed).is_file());
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[test]
fn diff_failure_retains_bounded_stderr_without_blocking() {
    use std::process::{Command, Stdio};
    let child = Command::new("sh")
        .args(["-c", "printf 'original diff error: invalid config\\n' >&2; i=0; while [ $i -lt 2000 ]; do printf 'more diagnostic details\\n' >&2; i=$((i+1)); done; exit 17"])
        .stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let error = read_diff_output(child).unwrap_err().to_string();
    assert!(error.contains("original diff error: invalid config"));
    assert!(error.contains("17"));
    assert!(error.len() < 17 * 1024);
}

#[test]
fn hunk_payload_markers_are_contents_not_paths() {
    let diff = "--- a/notes.txt\n+++ b/notes.txt\n@@ -1 +1 @@\n--- old heading\n+++ new heading\n--- a/second.txt\n+++ b/second.txt\n@@ -1 +1 @@\n-before\n+after\n";
    assert_eq!(touched_paths(diff).unwrap(), ["notes.txt", "second.txt"]);
    let (root, ws) = fresh("patch-payload-markers");
    crate::files::create_text(&ws, "notes.txt", "-- old heading\n", "notes").unwrap();
    crate::files::create_text(&ws, "second.txt", "before\n", "second").unwrap();
    let applied = apply(&ws, diff, "update headings").unwrap();
    assert_eq!(applied.files, ["notes.txt", "second.txt"]);
    assert_eq!(
        std::fs::read_to_string(ws.src().join("notes.txt")).unwrap(),
        "++ new heading\n"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn failed_patch_commit_restores_disk_and_index() {
    let (root, ws) = fresh("patch-commit-failure");
    let before = std::fs::read(ws.src().join("vendor/CoLM202X/main/MOD_Demo.F90")).unwrap();
    let head = ws.head().unwrap();
    git::run(&ws.src(), &["config", "user.name", ""]).unwrap();
    assert!(apply(&ws, FORTRAN_DIFF, "edit").is_err());
    assert_eq!(ws.head().unwrap(), head);
    assert_eq!(
        std::fs::read(ws.src().join("vendor/CoLM202X/main/MOD_Demo.F90")).unwrap(),
        before
    );
    assert!(!git::is_dirty(&ws.src()).unwrap());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn patch_staging_failure_restores_worktree_without_touching_another_index_lock() {
    let (root, ws) = fresh("patch-staging-failure");
    let before = std::fs::read(ws.src().join("vendor/CoLM202X/main/MOD_Demo.F90")).unwrap();
    let index_lock = ws.src().join(".git/index.lock");
    std::fs::write(&index_lock, "another Git operation").unwrap();
    assert!(apply(&ws, FORTRAN_DIFF, "edit").is_err());
    assert_eq!(
        std::fs::read(ws.src().join("vendor/CoLM202X/main/MOD_Demo.F90")).unwrap(),
        before
    );
    assert_eq!(
        std::fs::read_to_string(&index_lock).unwrap(),
        "another Git operation"
    );
    std::fs::remove_file(index_lock).unwrap();
    assert!(!git::is_dirty(&ws.src()).unwrap());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn ignored_patch_path_cannot_leave_a_partly_staged_edit() {
    let (root, ws) = fresh("patch-ignored-rollback");
    std::fs::write(ws.src().join(".git/info/exclude"), "data.nc\n").unwrap();
    let module = "vendor/CoLM202X/main/MOD_Demo.F90";
    let original = std::fs::read(ws.src().join(module)).unwrap();
    let index = std::fs::read(ws.src().join(".git/index")).unwrap();
    let diff = format!("{FORTRAN_DIFF}diff --git a/data.nc b/data.nc\nnew file mode 100644\n--- /dev/null\n+++ b/data.nc\n@@ -0,0 +1 @@\n+data\n");
    let error = apply(&ws, &diff, "ignored file").unwrap_err();
    assert!(
        !format!("{error:#}").contains("rollback incomplete"),
        "{error:#}"
    );
    assert_eq!(std::fs::read(ws.src().join(module)).unwrap(), original);
    assert!(!ws.src().join("data.nc").exists());
    // Status may refresh stat data; selected staged contents remain untouched.
    assert!(git::run(&ws.src(), &["diff", "--cached"])
        .unwrap()
        .is_empty());
    assert!(!index.is_empty());
    assert!(!git::is_dirty(&ws.src()).unwrap());
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[test]
fn partial_patch_io_failure_restores_the_files_git_already_changed() {
    use std::os::unix::fs::PermissionsExt;
    let (root, ws) = fresh("patch-partial-io");
    std::fs::create_dir(ws.src().join("ro")).unwrap();
    std::fs::set_permissions(ws.src().join("ro"), std::fs::Permissions::from_mode(0o555)).unwrap();
    let module = "vendor/CoLM202X/main/MOD_Demo.F90";
    let original = std::fs::read(ws.src().join(module)).unwrap();
    let diff = format!("{FORTRAN_DIFF}diff --git a/ro/new.txt b/ro/new.txt\nnew file mode 100644\n--- /dev/null\n+++ b/ro/new.txt\n@@ -0,0 +1 @@\n+new\n");
    let error = apply(&ws, &diff, "readonly parent").unwrap_err();
    std::fs::set_permissions(ws.src().join("ro"), std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(
        !format!("{error:#}").contains("rollback incomplete"),
        "{error:#}"
    );
    assert_eq!(std::fs::read(ws.src().join(module)).unwrap(), original);
    assert!(!ws.src().join("ro/new.txt").exists());
    assert!(!git::is_dirty(&ws.src()).unwrap());
    let _ = std::fs::remove_dir_all(root);
}
