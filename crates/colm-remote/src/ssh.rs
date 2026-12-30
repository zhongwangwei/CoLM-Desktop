//! 经系统 `ssh` 在远程主机上执行脚本、传文件。

use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{bail, ensure, Context, Result};

/// 一台远程主机（用户 ssh 配置里的别名，或 `user@host`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ssh {
    pub host: String,
    /// 服务器配置里的环境准备（`module load …`、`export PATH=…`）：在每次远程执行前先跑一遍，
    /// 这样探测、读站点、创建算例、准备引擎用的 `python3`、`cargo`、`cmake` 与运行作业时是同一批。
    /// 由调用方经 `COLM_REMOTE_ENV_SCRIPT` 交给 colm-cli。
    pub env_script: Option<String>,
}

/// 环境变量名：桌面应用启动 colm-cli 时用它传服务器配置里的环境准备。
pub const ENV_SCRIPT_VAR: &str = "COLM_REMOTE_ENV_SCRIPT";

/// 把环境准备放在脚本前面。它的输出（`module load` 常会打印）转到 stderr，不混进要解析的 stdout；
/// 用花括号而不是子 shell，`export` 才留在后面的脚本里。
pub fn with_env_script(env_script: Option<&str>, script: &str) -> String {
    let normalized = env_script.map(|text| text.replace("\r\n", "\n").replace('\r', "\n"));
    match normalized
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
    {
        Some(env) => format!("{{\n{env}\n}} >&2\n{script}"),
        None => script.to_owned(),
    }
}

#[cfg(unix)]
fn current_uid() -> Option<u32> {
    use std::os::unix::fs::MetadataExt;
    static UID: std::sync::OnceLock<Option<u32>> = std::sync::OnceLock::new();
    *UID.get_or_init(|| {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let probe = std::env::temp_dir().join(format!(
            ".colm-uid-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir(&probe).ok()?;
        let uid = std::fs::symlink_metadata(&probe).ok().map(|m| m.uid());
        let _ = std::fs::remove_dir(&probe);
        uid
    })
}

#[cfg(unix)]
fn private_control_path() -> Option<String> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    let uid = current_uid()?;
    // Allow for the 40-byte %C, slash, temporary suffix and NUL in macOS sun_path.
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(std::path::PathBuf::from)
        .map(|d| d.join("colm-ssh"))
        .filter(|p| p.is_absolute() && p.as_os_str().len() + 1 + 40 + 17 < 104)
        .unwrap_or_else(|| std::path::PathBuf::from(format!("/tmp/colm-ssh-{uid}")));
    if let Err(error) = std::fs::DirBuilder::new().mode(0o700).create(&dir) {
        if error.kind() != std::io::ErrorKind::AlreadyExists {
            return None;
        }
    }
    let meta = std::fs::symlink_metadata(&dir).ok()?;
    (meta.is_dir() && meta.uid() == uid && meta.mode() & 0o077 == 0)
        .then(|| format!("{}/%C", dir.display()))
}

/// 单引号转义，供拼进远程 shell 命令。
pub fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// Command run by the remote shell when receiving a gzipped tar stream.
pub fn unpack_command(remote_dir: &str) -> String {
    let dir = quote(remote_dir);
    format!("mkdir -p -- {dir} && tar -xzf - -C {dir}")
}

/// 一次 ssh 调用的结果。
#[derive(Debug, Clone)]
pub struct Output {
    pub success: bool,
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// Preserve whether SSH confirmed a remote command's terminal exit.
#[derive(Debug)]
pub struct CommandFailure {
    pub code: Option<i32>,
    pub message: String,
}
impl std::fmt::Display for CommandFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for CommandFailure {}

impl Ssh {
    pub fn new(host: &str) -> Result<Self> {
        let host = host.trim();
        // 别名或 user@host；拒绝会被 ssh 当成选项的写法。
        if host.is_empty() || host.starts_with('-') || host.contains(char::is_whitespace) {
            bail!("not an ssh host: {host:?}");
        }
        crate::auth::check_host(host)?;
        Ok(Self {
            host: host.to_owned(),
            env_script: std::env::var(ENV_SCRIPT_VAR)
                .ok()
                .filter(|text| !text.trim().is_empty()),
        })
    }

    /// ssh 命令的公共部分：不交互、连接超时、保活；Unix 上复用连接（经跳板机时省掉每次握手）。
    fn command(&self) -> Result<Command> {
        crate::auth::check_host(&self.host)?;
        let mut command = Command::new("ssh");
        crate::auth::configure(&mut command)?;
        command.args([
            "-o",
            "ServerAliveInterval=15",
            "-o",
            "ServerAliveCountMax=2",
        ]);
        #[cfg(unix)]
        if !command.get_args().any(|arg| arg == "ControlPath=none") {
            if let Some(control_path) = private_control_path() {
                command.args([
                    "-o",
                    "ControlMaster=auto",
                    "-o",
                    &format!("ControlPath={control_path}"),
                    "-o",
                    "ControlPersist=120",
                ]);
            } else {
                command.args(["-o", "ControlMaster=no", "-o", "ControlPath=none"]);
            }
        }
        command.arg(&self.host);
        Ok(command)
    }

    /// 在远程主机上用 bash 执行一段脚本（经 stdin 传，免去层层转义）。
    pub fn run(&self, script: &str) -> Result<Output> {
        crate::auth::begin_ssh_attempt();
        let mut child = self
            .command()?
            .arg("bash -s")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("cannot start ssh (is OpenSSH installed?)")?;
        let mut stdin = child.stdin.take().context("no stdin")?;
        let script = with_env_script(self.env_script.as_deref(), script);
        // Drain both output pipes while sending. A failed connection often closes stdin first.
        let (output, sent) = std::thread::scope(|scope| {
            let sender = scope.spawn(move || stdin.write_all(script.as_bytes()));
            (child.wait_with_output(), sender.join())
        });
        let output = output?;
        crate::auth::finish_ssh_attempt(output.status.code());
        if output.status.success() {
            sent.map_err(|_| anyhow::anyhow!("SSH input writer panicked"))??;
        }
        Ok(Output {
            success: output.status.success(),
            code: output.status.code(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: crate::auth::redact(&String::from_utf8_lossy(&output.stderr)),
        })
    }

    /// 同上，失败时把 stderr 带出来。
    pub fn run_ok(&self, script: &str) -> Result<String> {
        let output = self.run(script)?;
        if !output.success {
            return Err(CommandFailure {
                code: output.code,
                message: connection_hint(&self.host, &output),
            }
            .into());
        }
        Ok(output.stdout)
    }

    /// 把本地 `base` 下的 `entries` 打包传到远程目录 `remote_dir`（不存在就建）。
    pub fn upload(&self, base: &Path, entries: &[String], remote_dir: &str) -> Result<()> {
        self.upload_list(base, entries, remote_dir)
    }

    /// GNU tar and bsdtar both read NUL-separated names literally, including leading dashes.
    pub fn upload_list(&self, base: &Path, files: &[String], remote_dir: &str) -> Result<()> {
        if files.is_empty() {
            return Ok(());
        }
        for file in files {
            check_transfer_path(Path::new(file))?;
        }
        let mut tar = Command::new("tar")
            .env("COPYFILE_DISABLE", "1")
            .args(["-czf", "-", "-C"])
            .arg(base)
            .args(["--null", "-T", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("cannot start tar")?;
        let mut input = tar.stdin.take().context("no tar input")?;
        let output = tar.stdout.take().context("no tar output")?;
        std::thread::scope(|scope| {
            let writer = scope.spawn(move || -> std::io::Result<()> {
                for file in files {
                    input.write_all(file.as_bytes())?;
                    input.write_all(&[0])?;
                }
                Ok(())
            });
            let pack = scope.spawn(move || tar.wait_with_output());
            let result = self.upload_stream(output.into(), remote_dir);
            let packed = pack
                .join()
                .map_err(|_| anyhow::anyhow!("tar wait failed"))??;
            result?;
            ensure!(
                packed.status.success(),
                "packing failed: {}",
                String::from_utf8_lossy(&packed.stderr).trim()
            );
            writer
                .join()
                .map_err(|_| anyhow::anyhow!("tar list writer failed"))??;
            Ok(())
        })
    }

    /// 把一个现成的 `.tar.gz` 传上去解开。
    pub fn upload_tarball(&self, tarball: &Path, remote_dir: &str) -> Result<()> {
        let file = std::fs::File::open(tarball)
            .with_context(|| format!("cannot read {}", tarball.display()))?;
        self.upload_stream(file.into(), remote_dir)
    }

    fn upload_stream(&self, stream: Stdio, remote_dir: &str) -> Result<()> {
        crate::auth::begin_ssh_attempt();
        let remote = unpack_command(remote_dir);
        let ssh = self
            .command()?
            .arg(remote)
            .stdin(stream)
            .output()
            .context("cannot start ssh")?;
        crate::auth::finish_ssh_attempt(ssh.status.code());
        if !ssh.status.success() {
            return Err(CommandFailure {
                code: ssh.status.code(),
                message: format!(
                    "upload to {}:{remote_dir} failed: {}",
                    self.host,
                    crate::auth::redact(&String::from_utf8_lossy(&ssh.stderr)).trim()
                ),
            }
            .into());
        }
        Ok(())
    }

    /// 把远程目录 `remote_dir` 下的 `entries` 取回本地目录 `local_dir`。
    pub fn download(&self, remote_dir: &str, entries: &[String], local_dir: &Path) -> Result<()> {
        if entries.is_empty() {
            return Ok(());
        }
        std::fs::create_dir_all(local_dir)
            .with_context(|| format!("cannot create {}", local_dir.display()))?;
        ensure!(
            std::fs::symlink_metadata(local_dir)?.is_dir(),
            "download destination must be a directory, not a link"
        );
        for entry in entries {
            check_transfer_path(Path::new(entry))?;
        }
        let list: Vec<String> = entries.iter().map(|e| quote(e)).collect();
        let remote = format!(
            "COPYFILE_DISABLE=1 tar -czf - -C {} -- {}",
            quote(remote_dir),
            list.join(" ")
        );
        crate::auth::begin_ssh_attempt();
        let mut ssh = self
            .command()?
            .arg(remote)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("cannot start ssh")?;
        let stream = ssh.stdout.take().context("no ssh output")?;
        let stderr = ssh.stderr.take().context("no ssh stderr")?;
        let diagnostic = std::thread::spawn(move || {
            let mut output = Vec::new();
            let mut reader = stderr.take(64 * 1024);
            reader.read_to_end(&mut output)?;
            std::io::copy(&mut reader.into_inner(), &mut std::io::sink())?;
            Ok::<_, std::io::Error>(output)
        });
        let extracted = unpack_download(stream, entries, local_dir);
        let stopped_locally = extracted.is_err() && ssh.kill().is_ok();
        let status = ssh.wait()?;
        if !stopped_locally || status.code() == Some(255) {
            crate::auth::finish_ssh_attempt(status.code());
        }
        let stderr = diagnostic
            .join()
            .map_err(|_| anyhow::anyhow!("ssh stderr reader failed"))??;
        if !status.success()
            && !stderr.is_empty()
            && (!stopped_locally || status.code() == Some(255))
        {
            bail!(
                "download from {}:{remote_dir} failed: {}",
                self.host,
                crate::auth::redact(&String::from_utf8_lossy(&stderr)).trim()
            );
        }
        extracted?;
        ensure!(
            status.success(),
            "download from {}:{remote_dir} failed: {status}",
            self.host
        );
        Ok(())
    }
}

fn check_transfer_path(path: &Path) -> Result<()> {
    ensure!(
        !path.as_os_str().is_empty()
            && !path.as_os_str().as_encoded_bytes().contains(&0)
            && path
                .components()
                .all(|component| matches!(component, std::path::Component::Normal(_))),
        "expected a relative transfer path: {}",
        path.display()
    );
    Ok(())
}

fn unpack_download(stream: impl Read, entries: &[String], local_dir: &Path) -> Result<()> {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(stream));
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        check_transfer_path(&path)?;
        let kind = entry.header().entry_type();
        ensure!(
            kind.is_dir() || kind.is_file(),
            "download only accepts regular files and directories: {}",
            path.display()
        );
        ensure!(
            entries.iter().any(|name| path.starts_with(name)),
            "unrequested download path: {}",
            path.display()
        );
        let target = local_dir.join(&path);
        let mut directory = local_dir.to_owned();
        let parent = if kind.is_dir() {
            path.as_path()
        } else {
            path.parent().context("missing file parent")?
        };
        for component in parent.components() {
            directory.push(component);
            match std::fs::create_dir(&directory) {
                Ok(()) => (),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    ensure!(
                        std::fs::symlink_metadata(&directory)?.is_dir(),
                        "not a plain directory: {}",
                        directory.display()
                    );
                }
                Err(error) => return Err(error.into()),
            }
        }
        if kind.is_file() {
            if let Ok(meta) = std::fs::symlink_metadata(&target) {
                ensure!(meta.is_file(), "not a regular file: {}", target.display());
            }
            ensure!(
                entry.unpack_in(local_dir)?,
                "unsafe download path: {}",
                path.display()
            );
        }
    }
    // Consume tar padding and verify the gzip checksum before reporting success.
    std::io::copy(&mut archive.into_inner(), &mut std::io::sink())?;
    Ok(())
}

pub fn connection_hint(host: &str, output: &Output) -> String {
    let stderr = output.stderr.trim();
    let hint = if output.code == Some(255) {
        if stderr.contains("Host key verification failed")
            || stderr.contains("REMOTE HOST IDENTIFICATION")
        {
            "the server's host key is unknown or changed; connect once in a terminal (ssh HOST) and check it"
        } else if stderr.contains("Permission denied") {
            "ssh authentication failed; check the selected username, key or password. For one-time codes, log in once in a terminal (ssh HOST) so the connection can be reused, or set up a key"
        } else {
            "cannot connect; check the alias in ~/.ssh/config, the VPN or jump host, and that `ssh HOST` works in a terminal"
        }
    } else {
        "the remote command failed"
    };
    let tail: Vec<&str> = stderr.lines().rev().take(4).collect();
    format!(
        "{} ({}): {}",
        hint.replace("HOST", host),
        host,
        tail.into_iter().rev().collect::<Vec<_>>().join(" ")
    )
}

#[cfg(test)]
#[path = "ssh_tests.rs"]
mod ssh_tests;
