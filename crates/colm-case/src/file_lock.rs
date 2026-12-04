//! Cross-process mutation lock for a stable sibling file. Never unlink the lock file.
use anyhow::{Context, Result};
use std::path::Path;

pub const CDR_PUBLISH_LOCK_FILE: &str = ".cdr-publish.lock";

#[derive(Clone, Copy)]
enum LockMode {
    Exclusive,
    Shared,
}

/// Blocks until exclusively locked; closing the returned file releases the lock, including on exit.
pub fn exclusive(path: &Path) -> Result<std::fs::File> {
    acquire(path, None, LockMode::Exclusive, false, 0o600)
}

/// Waits at most `timeout` for lock ownership; the file remains locked until closed.
pub fn exclusive_timeout(path: &Path, timeout: std::time::Duration) -> Result<std::fs::File> {
    acquire(path, Some(timeout), LockMode::Exclusive, false, 0o600)
}

/// Blocks until a shared (read) lock is acquired, creating the lock file if needed.
pub fn shared(path: &Path) -> Result<std::fs::File> {
    acquire(path, None, LockMode::Shared, false, 0o600)
}

/// Blocks until a shared (read) lock is acquired on an existing file opened read-only.
pub fn shared_readonly(path: &Path) -> Result<std::fs::File> {
    acquire(path, None, LockMode::Shared, true, 0o600)
}

/// Blocks until exclusively locked, creating new lock files as `0o644` (subject to umask) so
/// read-only peers can open them for `shared_readonly`.
pub fn exclusive_shared_readable(path: &Path) -> Result<std::fs::File> {
    acquire(path, None, LockMode::Exclusive, false, 0o644)
}

/// Waits at most `timeout` for exclusive lock ownership, creating new lock files as `0o644`
/// (subject to umask) so read-only peers can open them for `shared_readonly`.
pub fn exclusive_timeout_shared_readable(
    path: &Path,
    timeout: std::time::Duration,
) -> Result<std::fs::File> {
    acquire(path, Some(timeout), LockMode::Exclusive, false, 0o644)
}

/// Blocks until a shared (read) lock is acquired, creating new lock files as `0o644` (subject to
/// umask) so read-only peers can open them for `shared_readonly`.
pub fn shared_readable(path: &Path) -> Result<std::fs::File> {
    acquire(path, None, LockMode::Shared, false, 0o644)
}

fn check_safe_checkpoint_lock_path(lock_path: &Path) -> Result<()> {
    if let Ok(meta) = std::fs::symlink_metadata(lock_path) {
        anyhow::ensure!(
            !meta.file_type().is_symlink() && !meta.is_dir(),
            "refusing to lock unsafe checkpoint lock path {}",
            lock_path.display()
        );
    }
    Ok(())
}

/// Ensures `dir` exists, creates or opens `dir/.cdr-publish.lock` (`0o644` subject to umask),
/// and returns an exclusive (`LOCK_EX`) guard held until dropped.
pub fn lock_checkpoint_dir_exclusive(dir: &Path) -> Result<std::fs::File> {
    std::fs::create_dir_all(dir)
        .with_context(|| format!("cannot create checkpoint directory {}", dir.display()))?;
    let lock_path = dir.join(CDR_PUBLISH_LOCK_FILE);
    check_safe_checkpoint_lock_path(&lock_path)?;
    exclusive_shared_readable(&lock_path)
        .with_context(|| format!("cannot lock checkpoint directory {}", dir.display()))
}

/// Ensures `dir` exists, creates or opens `dir/.cdr-publish.lock` (`0o644` subject to umask),
/// and returns a shared (`LOCK_SH`) guard held until dropped.
pub fn lock_checkpoint_dir_shared(dir: &Path) -> Result<std::fs::File> {
    std::fs::create_dir_all(dir)
        .with_context(|| format!("cannot create checkpoint directory {}", dir.display()))?;
    let lock_path = dir.join(CDR_PUBLISH_LOCK_FILE);
    check_safe_checkpoint_lock_path(&lock_path)?;
    shared_readable(&lock_path)
        .with_context(|| format!("cannot lock checkpoint directory {}", dir.display()))
}

/// Ensures `dir/.cdr-publish.lock` exists as a regular `0o644` (subject to umask) file
/// so subsequent read-only mounts or `0o555` restart directories can acquire a real `LOCK_SH`.
pub fn ensure_checkpoint_lock_file(dir: &Path) -> Result<()> {
    let lock_path = dir.join(CDR_PUBLISH_LOCK_FILE);
    check_safe_checkpoint_lock_path(&lock_path)?;
    let _guard = shared_readable(&lock_path)
        .with_context(|| format!("cannot initialize checkpoint lock {}", lock_path.display()))?;
    Ok(())
}

#[cfg(unix)]
#[allow(unsafe_code)]
fn flock_file(
    file: &std::fs::File,
    mode: LockMode,
    timeout: Option<std::time::Duration>,
) -> Result<()> {
    use std::os::fd::AsRawFd;
    extern "C" {
        fn flock(fd: std::ffi::c_int, operation: std::ffi::c_int) -> std::ffi::c_int;
    }
    let began = std::time::Instant::now();
    let op = match mode {
        LockMode::Exclusive => 2,
        LockMode::Shared => 1,
    };
    loop {
        if unsafe {
            flock(
                file.as_raw_fd(),
                if timeout.is_some() { op | 4 } else { op },
            )
        } == 0
        {
            return Ok(());
        }
        let error = std::io::Error::last_os_error();
        match (error.kind(), timeout) {
            (std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted, Some(timeout)) => {
                wait_for_retry(began, timeout)?
            }
            (std::io::ErrorKind::Interrupted, None) => {}
            _ => return Err(error).context("cannot lock file"),
        }
    }
}

#[allow(unsafe_code)]
fn acquire(
    path: &Path,
    timeout: Option<std::time::Duration>,
    mode: LockMode,
    read_only: bool,
    unix_create_mode: u32,
) -> Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    let _ = unix_create_mode;
    if !read_only {
        options.write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(unix_create_mode);
        }
    }
    let file = options.open(path).context("cannot open file lock")?;
    #[cfg(unix)]
    flock_file(&file, mode, timeout)?;
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        let began = std::time::Instant::now();
        #[repr(C)]
        struct Overlapped {
            internal: usize,
            internal_high: usize,
            offset: u32,
            offset_high: u32,
            event: *mut std::ffi::c_void,
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn LockFileEx(
                handle: *mut std::ffi::c_void,
                flags: u32,
                reserved: u32,
                low: u32,
                high: u32,
                overlapped: *mut Overlapped,
            ) -> i32;
        }
        let mut overlapped = Overlapped {
            internal: 0,
            internal_high: 0,
            offset: 0,
            offset_high: 0,
            event: std::ptr::null_mut(),
        };
        let lock_flags = match mode {
            LockMode::Exclusive => 2,
            LockMode::Shared => 0,
        };
        loop {
            if unsafe {
                LockFileEx(
                    file.as_raw_handle(),
                    if timeout.is_some() {
                        lock_flags | 1
                    } else {
                        lock_flags
                    },
                    0,
                    u32::MAX,
                    u32::MAX,
                    &mut overlapped,
                )
            } != 0
            {
                break;
            }
            let error = std::io::Error::last_os_error();
            match (error.raw_os_error(), timeout) {
                (Some(33), Some(timeout)) => wait_for_retry(began, timeout)?,
                _ => return Err(error).context("cannot lock file"),
            }
        }
    }
    #[cfg(not(any(unix, windows)))]
    anyhow::bail!("file locking is unsupported on this platform");
    Ok(file)
}

fn wait_for_retry(began: std::time::Instant, timeout: std::time::Duration) -> Result<()> {
    let remaining = timeout.saturating_sub(began.elapsed());
    if remaining.is_zero() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "timed out waiting for file lock",
        )
        .into());
    }
    std::thread::sleep(remaining.min(std::time::Duration::from_millis(25)));
    Ok(())
}

/// Only reports a process absent when the OS proves it; inaccessible owners stay protected.
#[allow(unsafe_code)]
pub fn process_is_alive(pid: u32) -> Result<bool> {
    anyhow::ensure!(pid > 0, "invalid process PID");
    #[cfg(unix)]
    {
        let pid = i32::try_from(pid).context("invalid process PID")?;
        extern "C" {
            fn kill(pid: i32, signal: i32) -> i32;
        }
        if unsafe { kill(pid, 0) } == 0 {
            return Ok(true);
        }
        let error = std::io::Error::last_os_error();
        match error.raw_os_error() {
            Some(3) => Ok(false), // ESRCH
            Some(1) => Ok(true),  // EPERM
            _ => Err(error).context("cannot check process owner"),
        }
    }
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        extern "system" {
            fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut std::ffi::c_void;
            fn WaitForSingleObject(handle: *mut std::ffi::c_void, milliseconds: u32) -> u32;
            fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
        }
        let handle = unsafe { OpenProcess(0x00100000, 0, pid) }; // SYNCHRONIZE
        if handle.is_null() {
            let error = std::io::Error::last_os_error();
            return match error.raw_os_error() {
                Some(87) => Ok(false), // ERROR_INVALID_PARAMETER: PID does not exist
                Some(5) => Ok(true),   // ERROR_ACCESS_DENIED
                _ => Err(error).context("cannot check process owner"),
            };
        }
        let status = unsafe { WaitForSingleObject(handle, 0) };
        let error = std::io::Error::last_os_error();
        unsafe {
            CloseHandle(handle);
        }
        match status {
            0 => Ok(false),
            258 => Ok(true),
            _ => Err(error).context("cannot check process owner"),
        }
    }
    #[cfg(not(any(unix, windows)))]
    anyhow::bail!("process checks are unsupported on this platform")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_lock_times_out_and_can_be_reacquired() {
        let path = std::env::temp_dir().join(format!("colm-bounded-lock-{}", std::process::id()));
        let owner = exclusive(&path).unwrap();
        let began = std::time::Instant::now();
        let error = exclusive_timeout(&path, std::time::Duration::from_millis(50)).unwrap_err();
        assert_eq!(
            error.downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::TimedOut
        );
        assert!(began.elapsed() < std::time::Duration::from_secs(2));
        drop(owner);
        drop(exclusive_timeout(&path, std::time::Duration::ZERO).unwrap());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn process_probe_preserves_live_owners_and_rejects_invalid_pids() {
        assert!(process_is_alive(std::process::id()).unwrap());
        assert!(process_is_alive(0).is_err());
        #[cfg(unix)]
        assert!(process_is_alive(u32::MAX).is_err());
    }

    #[test]
    fn lock_child() {
        let Some(path) = std::env::var_os("COLM_TEST_LOCK_PATH") else {
            return;
        };
        let path = std::path::PathBuf::from(path);
        std::fs::write(path.with_extension("ready"), "ready").unwrap();
        let _lock = exclusive(&path).unwrap();
        std::fs::write(path.with_extension("done"), "done").unwrap();
    }

    #[test]
    fn independent_process_waits_until_owner_releases_the_file() {
        let path = std::env::temp_dir().join(format!(
            "colm-mutation-lock-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let lock = exclusive(&path).unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "file_lock::tests::lock_child", "--nocapture"])
            .env("COLM_TEST_LOCK_PATH", &path)
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let began = std::time::Instant::now();
        while !path.with_extension("ready").exists()
            && began.elapsed() < std::time::Duration::from_secs(5)
        {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(path.with_extension("ready").exists());
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(!path.with_extension("done").exists());
        drop(lock);
        while child.try_wait().unwrap().is_none()
            && began.elapsed() < std::time::Duration::from_secs(5)
        {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        if child.try_wait().unwrap().is_none() {
            let _ = child.kill();
        }
        assert!(child.wait().unwrap().success());
        assert!(path.with_extension("done").exists());
        for file in [
            &path,
            &path.with_extension("ready"),
            &path.with_extension("done"),
        ] {
            std::fs::remove_file(file).unwrap();
        }
    }

    #[test]
    fn shared_locks_allow_concurrent_readers_and_block_writers() {
        let path = std::env::temp_dir().join(format!("colm-shared-lock-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let r1 = shared(&path).unwrap();
        let r2 = shared_readonly(&path).unwrap();
        let blocked = exclusive_timeout(&path, std::time::Duration::from_millis(50)).unwrap_err();
        assert_eq!(
            blocked.downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::TimedOut
        );
        drop(r1);
        drop(r2);
        let w = exclusive_timeout(&path, std::time::Duration::ZERO).unwrap();
        drop(w);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn shared_readable_locks_allow_readonly_shared_and_timeout_on_contention() {
        let path =
            std::env::temp_dir().join(format!("colm-shared-readable-lock-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let ex = exclusive_shared_readable(&path).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(
                mode & 0o022,
                0,
                "lock file must not be group/world writable: {mode:#o}"
            );
            assert_eq!(
                mode & 0o600,
                0o600,
                "lock file must keep owner rw: {mode:#o}"
            );
        }
        let blocked =
            exclusive_timeout_shared_readable(&path, std::time::Duration::from_millis(50))
                .unwrap_err();
        assert_eq!(
            blocked.downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::TimedOut
        );
        drop(ex);

        let r1 = shared_readable(&path).unwrap();
        let r2 = shared_readonly(&path).unwrap();
        let blocked_writer =
            exclusive_timeout_shared_readable(&path, std::time::Duration::from_millis(50))
                .unwrap_err();
        assert_eq!(
            blocked_writer
                .downcast_ref::<std::io::Error>()
                .unwrap()
                .kind(),
            std::io::ErrorKind::TimedOut
        );
        drop(r1);
        drop(r2);

        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn ensure_checkpoint_lock_file_creates_shared_readable_lock_and_rejects_symlinks() {
        let dir = std::env::temp_dir().join(format!("colm-ensure-lock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        ensure_checkpoint_lock_file(&dir).unwrap();
        let lock_path = dir.join(CDR_PUBLISH_LOCK_FILE);
        assert!(lock_path.is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&lock_path).unwrap().permissions().mode();
            assert_eq!(
                mode & 0o022,
                0,
                "lock file must not be group/world writable: {mode:#o}"
            );
            assert_eq!(
                mode & 0o600,
                0o600,
                "lock file must keep owner rw: {mode:#o}"
            );
        }
        // Idempotent when already present.
        ensure_checkpoint_lock_file(&dir).unwrap();

        let dir_conflict = dir.join("dir_conflict");
        std::fs::create_dir_all(dir_conflict.join(CDR_PUBLISH_LOCK_FILE)).unwrap();
        let err = ensure_checkpoint_lock_file(&dir_conflict).unwrap_err();
        assert!(
            format!("{err:#}").contains("unsafe checkpoint lock path"),
            "got: {err:#}"
        );

        #[cfg(unix)]
        {
            let sym_dir = dir.join("sym_conflict");
            std::fs::create_dir_all(&sym_dir).unwrap();
            let target = sym_dir.join("target");
            std::fs::write(&target, b"").unwrap();
            std::os::unix::fs::symlink(&target, sym_dir.join(CDR_PUBLISH_LOCK_FILE)).unwrap();
            let sym_err = ensure_checkpoint_lock_file(&sym_dir).unwrap_err();
            assert!(
                format!("{sym_err:#}").contains("unsafe checkpoint lock path"),
                "got: {sym_err:#}"
            );
        }

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn lock_checkpoint_dir_guards_enforce_exclusion_and_reject_unsafe_paths() {
        let dir = std::env::temp_dir().join(format!("colm-dir-guards-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        // 1. Exclusive guard creates dir + 0o644 lock file and blocks concurrent exclusive lock.
        let ex_dir = dir.join("exclusive_case/2008-001-00000");
        let ex_guard = lock_checkpoint_dir_exclusive(&ex_dir).unwrap();
        let ex_lock = ex_dir.join(CDR_PUBLISH_LOCK_FILE);
        assert!(ex_lock.is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&ex_lock).unwrap().permissions().mode();
            assert_eq!(mode & 0o022, 0);
            assert_eq!(mode & 0o600, 0o600);
        }
        let blocked =
            exclusive_timeout_shared_readable(&ex_lock, std::time::Duration::from_millis(40))
                .unwrap_err();
        assert_eq!(
            blocked.downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::TimedOut
        );
        drop(ex_guard);
        let reacquired =
            exclusive_timeout_shared_readable(&ex_lock, std::time::Duration::from_millis(40))
                .unwrap();
        drop(reacquired);

        // 2. Shared guard allows multiple concurrent holders while blocking exclusive writers.
        let sh_dir = dir.join("shared_case/2008-001-00000");
        let sh1 = lock_checkpoint_dir_shared(&sh_dir).unwrap();
        let sh2 = lock_checkpoint_dir_shared(&sh_dir).unwrap();
        let sh_lock = sh_dir.join(CDR_PUBLISH_LOCK_FILE);
        let blocked_ex =
            exclusive_timeout_shared_readable(&sh_lock, std::time::Duration::from_millis(40))
                .unwrap_err();
        assert_eq!(
            blocked_ex.downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::TimedOut
        );
        drop(sh1);
        let still_blocked =
            exclusive_timeout_shared_readable(&sh_lock, std::time::Duration::from_millis(40))
                .unwrap_err();
        assert_eq!(
            still_blocked
                .downcast_ref::<std::io::Error>()
                .unwrap()
                .kind(),
            std::io::ErrorKind::TimedOut
        );
        drop(sh2);
        let ex_after_sh =
            exclusive_timeout_shared_readable(&sh_lock, std::time::Duration::from_millis(40))
                .unwrap();
        drop(ex_after_sh);

        // 3. Reject directory and symlink conflicts at `.cdr-publish.lock`.
        let dir_conflict = dir.join("dir_conflict");
        std::fs::create_dir_all(dir_conflict.join(CDR_PUBLISH_LOCK_FILE)).unwrap();
        assert!(format!(
            "{:#}",
            lock_checkpoint_dir_exclusive(&dir_conflict).unwrap_err()
        )
        .contains("unsafe checkpoint lock path"));
        assert!(format!(
            "{:#}",
            lock_checkpoint_dir_shared(&dir_conflict).unwrap_err()
        )
        .contains("unsafe checkpoint lock path"));

        #[cfg(unix)]
        {
            let sym_dir = dir.join("sym_conflict");
            std::fs::create_dir_all(&sym_dir).unwrap();
            let target = sym_dir.join("target");
            std::fs::write(&target, b"").unwrap();
            std::os::unix::fs::symlink(&target, sym_dir.join(CDR_PUBLISH_LOCK_FILE)).unwrap();
            assert!(
                format!("{:#}", lock_checkpoint_dir_exclusive(&sym_dir).unwrap_err())
                    .contains("unsafe checkpoint lock path")
            );
            assert!(
                format!("{:#}", lock_checkpoint_dir_shared(&sym_dir).unwrap_err())
                    .contains("unsafe checkpoint lock path")
            );
        }

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
