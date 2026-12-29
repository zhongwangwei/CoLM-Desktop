//! 经系统 `ssh` 在远程主机上执行脚本、传文件。

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{bail, Context, Result};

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
    match env_script.map(str::trim).filter(|text| !text.is_empty()) {
        Some(env) => format!("{{\n{env}\n}} >&2\n{script}"),
        None => script.to_owned(),
    }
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
        command.args(["-o", "ServerAliveInterval=30"]);
        if cfg!(unix) {
            command.args([
                "-o",
                "ControlMaster=auto",
                "-o",
                "ControlPath=/tmp/colm-ssh-%C",
                "-o",
                "ControlPersist=120",
            ]);
        }
        command.arg(&self.host);
        Ok(command)
    }

    /// 在远程主机上用 bash 执行一段脚本（经 stdin 传，免去层层转义）。
    pub fn run(&self, script: &str) -> Result<Output> {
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
        if entries.is_empty() {
            return Ok(());
        }
        self.upload_with(
            Command::new("tar")
                .arg("-czf")
                .arg("-")
                .arg("-C")
                .arg(base)
                .args(entries),
            remote_dir,
        )
    }

    /// 把 `base` 下的一长串文件传上去：清单经临时文件交给 `tar -T`，不受命令行长度限制。
    pub fn upload_list(&self, base: &Path, files: &[String], remote_dir: &str) -> Result<()> {
        // One list per upload: concurrent uploads in one process must not share it.
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let list = std::env::temp_dir().join(format!(
            "colm-upload-{}-{}.txt",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::write(&list, files.join("\n") + "\n")?;
        let result = self.upload_with(
            Command::new("tar")
                .arg("-czf")
                .arg("-")
                .arg("-C")
                .arg(base)
                .arg("-T")
                .arg(&list),
            remote_dir,
        );
        let _ = std::fs::remove_file(&list);
        result
    }

    /// 把一个现成的 `.tar.gz` 传上去解开。
    pub fn upload_tarball(&self, tarball: &Path, remote_dir: &str) -> Result<()> {
        let file = std::fs::File::open(tarball)
            .with_context(|| format!("cannot read {}", tarball.display()))?;
        self.upload_stream(file.into(), remote_dir)
    }

    /// 把 `producer` 的输出（gzip 压缩的 tar 流）在远程解到 `remote_dir`。
    fn upload_with(&self, producer: &mut Command, remote_dir: &str) -> Result<()> {
        producer
            .env("COPYFILE_DISABLE", "1")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut producer = producer.spawn().context("cannot start tar")?;
        let stream = producer.stdout.take().context("no tar output")?;
        let result = self.upload_stream(stream.into(), remote_dir);
        let producer = producer.wait_with_output()?;
        result?;
        if !producer.status.success() {
            bail!(
                "packing failed: {}",
                String::from_utf8_lossy(&producer.stderr).trim()
            );
        }
        Ok(())
    }

    fn upload_stream(&self, stream: Stdio, remote_dir: &str) -> Result<()> {
        let remote = unpack_command(remote_dir);
        let ssh = self
            .command()?
            .arg(remote)
            .stdin(stream)
            .output()
            .context("cannot start ssh")?;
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
        let list: Vec<String> = entries.iter().map(|e| quote(e)).collect();
        let remote = format!("tar -czf - -C {} {}", quote(remote_dir), list.join(" "));
        let mut ssh = self
            .command()?
            .arg(remote)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("cannot start ssh")?;
        let stream = ssh.stdout.take().context("no ssh output")?;
        let tar = Command::new("tar")
            .arg("-xzf")
            .arg("-")
            .arg("-C")
            .arg(local_dir)
            .stdin(stream)
            .output()
            .context("cannot start tar")?;
        let ssh = ssh.wait_with_output()?;
        if !ssh.status.success() {
            bail!(
                "download from {}:{remote_dir} failed: {}",
                self.host,
                crate::auth::redact(&String::from_utf8_lossy(&ssh.stderr)).trim()
            );
        }
        if !tar.status.success() {
            bail!(
                "tar failed: {}",
                String::from_utf8_lossy(&tar.stderr).trim()
            );
        }
        Ok(())
    }
}

/// ssh 失败时给用户的说明：连不上、要密码/口令、主机密钥未知，分别该怎么办。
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
