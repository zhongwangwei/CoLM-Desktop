//! 起 `colm-cli` 子进程，把它的输出**降速之后**再交给前端。
//!
//! 为什么必须降速：实测 CN-Cng 冬季窗口（528 个模型步）的 `colm.log` 有
//! 39215 行 / 3.3 MB，其中 **33357 行（85%）是 `Check vector data`**，
//! 也就是 RangeCheck 的逐变量播报。外推到完整两年（35088 步）约
//! **260 万行 / 220 MB**，而进度行是每模型步一行、约 110 行/秒。
//! 逐行发给 webview 会把它打死。
//!
//! 于是三条处置：
//! 1. RangeCheck 行**直接丢弃** —— 它只在越界时才有信息，而越界会被
//!    `colm-kernel` 的失败标记抓住（`with NAN` / `Out of Range!`）；
//! 2. 进度行解析成步数与日期，**节流到最多每 100 毫秒一次**；
//! 3. 其余行进环形缓冲区，并**按批发送**，同样每 100 毫秒一批。
//!
//! 第 3 条为什么是批量而不是逐行：丢掉 RangeCheck 之后仍有约 10 行/步
//! （`Checking forcing` / `Time elapsed` / `VSF scheme this step` …），
//! 完整两年就是 35 万行、约 1180 事件/秒 —— 照样打死 webview。
//! 而**按前缀去列举「哪些是逐步碎语」是脆的**：CoLM 把 automatically 拼成
//! automaticlly 这件事已经教过一次，上游随时会改措辞。批量节流不判断任何一行
//! 的价值，只保证事件率有上界。
//!
//! 逐行抽取必须在**独立线程**里做 —— 管道满了之后不读就会死锁。
//!
//! **`RangeCheck`（连带 `CoLMDEBUG`）现在是运行时开关**
//! （`DEF_USE_RangeCheck` / `DEF_USE_CoLMDEBUG`，`case.nml` 里设，
//! 默认 `.false.`），不再是编译期宏。上面「39215 行 / 33357 行」是
//! 开着调试时的实测数——默认关闭之后这条子栏跑出来的 `colm.log`
//! 基本不会再有 `Check vector data` 那一路。但这段丢弃逻辑仍然要留着：
//! 用户随时可能在 `case.nml` 里把 `DEF_USE_RangeCheck` 打开去调试，
//! 这时候同一个内核照样会吐出那 85%，丢弃与节流两条路都还用得上。

use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{Emitter, Manager};

/// 流式运行保留的日志行上限。这里是每个 reader 线程自己的短暂缓冲，
/// 不再暴露全局共享 RunLog，避免并发算例互相清空。
const LOG_CAPACITY: usize = 4_000;

/// 事件最快多久发一次。进度与日志各自受这个上界约束，于是无论子进程
/// 打得多快，webview 每秒最多收到约 20 个事件。
const EMIT_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Default, Clone)]
pub struct RunProcesses {
    inner: Arc<Mutex<RunProcessState>>,
}

/// Creation has its own registry so canceling runs never cancels a draft being created.
#[derive(Default, Clone)]
pub struct CaseCreations(RunProcesses);

const CASE_CREATION_TIMEOUT: Duration = Duration::from_secs(120);

pub(crate) fn creation_key(dir: &str) -> Result<String, String> {
    let mut ancestor = std::path::absolute(dir).map_err(|e| e.to_string())?;
    let mut missing = Vec::new();
    loop {
        match ancestor.canonicalize() {
            Ok(mut path) => {
                for tail in missing.into_iter().rev() {
                    path.push(tail);
                }
                return Ok(path.to_string_lossy().into_owned());
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                missing.push(
                    ancestor
                        .file_name()
                        .ok_or_else(|| format!("cannot resolve creation directory: {dir}"))?
                        .to_os_string(),
                );
                if !ancestor.pop() {
                    return Err(error.to_string());
                }
            }
            Err(error) => return Err(error.to_string()),
        }
    }
}

#[tauri::command]
pub async fn case_creation_cancel(
    app: tauri::AppHandle,
    creations: tauri::State<'_, CaseCreations>,
    dir: String,
    host: Option<String>,
) -> Result<usize, String> {
    let processes = creations.0.clone();
    let local = if let Some(host) = host.filter(|host| !host.is_empty()) {
        crate::remote::server_for(app.clone(), &host)?;
        let (_, cache) = crate::remote_cases::cache_paths(
            &app.path().app_data_dir().map_err(|e| e.to_string())?,
            &host,
            &dir,
        )?;
        cache.to_string_lossy().into_owned()
    } else {
        dir
    };
    let key = creation_key(&local)?;
    tauri::async_runtime::spawn_blocking(move || {
        let stopped = cancel_remote_creation_children(&key)?;
        processes
            .cancel(Some(vec![key]))
            .map(|local| local + stopped)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Cancels the creations writing these local directories (blocking).
pub(crate) fn cancel_creations(
    creations: &CaseCreations,
    dirs: &[String],
) -> Result<usize, String> {
    let keys = dirs
        .iter()
        .map(|dir| creation_key(dir))
        .collect::<Result<Vec<_>, _>>()?;
    creations.0.cancel(Some(keys))
}

impl CaseCreations {
    pub(crate) fn idle_generation(&self, busy: &str) -> Result<u64, String> {
        self.0.idle_generation(busy)
    }

    pub(crate) fn with_idle_generation<T>(
        &self,
        busy: &str,
        expected: u64,
        action: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        self.0
            .with_idle_generation(busy, Some(expected), |_| action())
    }

    pub(crate) fn cancel_on_shutdown(&self) -> Result<usize, String> {
        self.0.cancel(None)
    }
    /// Hold the creation registry so no case creation starts while `action` runs.
    pub(crate) fn with_idle_because<T>(
        &self,
        busy: &str,
        action: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        self.0.with_idle_because(busy, action)
    }
}

#[derive(Clone)]
pub(crate) struct CaseCreation(Arc<CreationState>);

struct CreationState {
    processes: RunProcesses,
    key: String,
    fresh: bool,
    deadline: Instant,
    complete: std::sync::atomic::AtomicBool,
    writers_reaped: std::sync::atomic::AtomicBool,
}

impl Drop for CreationState {
    fn drop(&mut self) {
        if self.fresh
            && !self.complete.load(Ordering::SeqCst)
            && self.writers_reaped.load(Ordering::SeqCst)
        {
            let _ = std::fs::remove_dir_all(&self.key);
        }
        if self.writers_reaped.load(Ordering::SeqCst) {
            allow_remote_creation(&self.key);
            let _ = self.processes.forget(&self.key);
        }
    }
}

impl CaseCreation {
    pub(crate) fn begin(
        creations: &CaseCreations,
        dir: &str,
        timeout: Duration,
    ) -> Result<Self, String> {
        let key = creation_key(dir)?;
        creations.0.prepare(std::slice::from_ref(&key))?;
        allow_remote_creation(&key);
        // The reserved key prevents another creator from claiming this output while
        // its existence is checked and until cleanup has finished.
        let fresh = !std::path::Path::new(&key).exists();
        Ok(Self(Arc::new(CreationState {
            fresh,
            processes: creations.0.clone(),
            key,
            deadline: Instant::now() + timeout,
            complete: std::sync::atomic::AtomicBool::new(false),
            writers_reaped: std::sync::atomic::AtomicBool::new(true),
        })))
    }
    pub(crate) fn validate_destination(&self, require_fresh: bool) -> Result<(), String> {
        let path = std::path::Path::new(&self.0.key);
        if require_fresh && !self.0.fresh {
            return Err(format!(
                "算例目录已存在，换一个算例名或根目录再建 / case directory already exists; choose a new case name: {}",
                path.display()
            ));
        }
        if path.join("case.nml").exists() {
            return Err(format!(
                "{} 里已经有一个算例，换一个算例名或根目录再建 / {} already contains a case; choose another case name or root",
                path.display(),
                path.display()
            ));
        }
        Ok(())
    }
    pub(crate) fn check(&self) -> Result<(), String> {
        let state = self
            .0
            .processes
            .inner
            .lock()
            .map_err(|_| "creation registry poisoned")?;
        if state.cancelled.contains(&self.0.key) {
            return Err("算例创建已取消".into());
        }
        if Instant::now() >= self.0.deadline {
            return Err("算例创建超时；请检查系统文件访问授权和数据路径后重试".into());
        }
        Ok(())
    }
    fn complete(&self) -> Result<(), String> {
        self.check()?;
        let mut state = self
            .0
            .processes
            .inner
            .lock()
            .map_err(|_| "creation registry poisoned")?;
        if state.cancelled.contains(&self.0.key) {
            return Err("算例创建已取消".into());
        }
        state.pending.remove(&self.0.key);
        self.0.complete.store(true, Ordering::SeqCst);
        Ok(())
    }
    fn failure(&self, error: String) -> String {
        if !self.0.writers_reaped.load(Ordering::SeqCst) {
            return format!("{error}; 创建进程未停止，禁止同目录重建，请查看进程/权限");
        }
        if self.0.fresh {
            if let Err(cleanup) = std::fs::remove_dir_all(&self.0.key) {
                if cleanup.kind() != std::io::ErrorKind::NotFound {
                    return format!("{error}; 无法清理未完成算例 {}: {cleanup}", self.0.key);
                }
            }
        }
        error
    }
    pub(crate) fn finish(&self, result: Result<String, String>) -> Result<String, String> {
        result
            .and_then(|output| self.complete().map(|_| output))
            .map_err(|error| self.failure(error))
    }
    pub(crate) async fn capture(&self, args: Vec<String>) -> Result<String, String> {
        self.check()?;
        let creation = self.clone();
        tauri::async_runtime::spawn_blocking(move || {
            capture_with(&args, |args| {
                let mut command = sidecar_command(resolve_cli());
                command.args(args);
                creation.capture_command(&mut command)
            })
        })
        .await
        .map_err(|e| e.to_string())?
    }
    fn remember_child(&self, pid: u32) -> Result<(), String> {
        let mut state = self
            .0
            .processes
            .inner
            .lock()
            .map_err(|_| "creation registry poisoned")?;
        if state.pids.contains_key(&self.0.key) {
            return Err("creation already has an active child".into());
        }
        // Cancellation can win before registration. Keep the PID visible so a failed
        // termination can be retried; check() will stop the newly registered child.
        state.pids.insert(self.0.key.clone(), pid);
        state.pending.remove(&self.0.key);
        Ok(())
    }
    fn capture_command(&self, command: &mut std::process::Command) -> Result<String, String> {
        use std::io::Read;
        self.check()?;
        let mut child = colm_kernel::run::top_level_sidecar(command)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        self.0.writers_reaped.store(false, Ordering::SeqCst);
        let mut stdout = child.stdout.take().expect("piped stdout");
        let mut stderr = child.stderr.take().expect("piped stderr");
        let output = std::thread::spawn(move || {
            let mut bytes = Vec::new();
            stdout.read_to_end(&mut bytes).map(|_| bytes)
        });
        let errors = std::thread::spawn(move || {
            let mut bytes = Vec::new();
            stderr.read_to_end(&mut bytes).map(|_| bytes)
        });
        let outcome: Result<std::process::ExitStatus, String> = (|| {
            self.remember_child(child.id())?;
            loop {
                self.check()?;
                if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
                    return Ok(status);
                }
                std::thread::sleep(Duration::from_millis(25));
            }
        })();
        // Reap before returning or allowing the outer guard to clean the case directory.
        if outcome.is_err() && child.try_wait().map_err(|e| e.to_string())?.is_none() {
            terminate_process_tree(child.id())
                .map_err(|error| format!("无法终止创建进程 {}: {error}", child.id()))?;
        }
        let waited = child.wait().map_err(|e| e.to_string());
        // A helper must not outlive the creation command and keep its pipes open.
        #[cfg(unix)]
        if process_group_alive(child.id()) {
            terminate_process_tree(child.id())
                .map_err(|error| format!("无法终止创建子进程组 {}: {error}", child.id()))?;
        }
        waited?;
        self.0.writers_reaped.store(true, Ordering::SeqCst);
        {
            let mut state = self
                .0
                .processes
                .inner
                .lock()
                .map_err(|_| "creation registry poisoned")?;
            state.pids.remove(&self.0.key);
            state.pending.insert(self.0.key.clone());
        }
        let stdout = output
            .join()
            .map_err(|_| "creation stdout reader panicked")?
            .map_err(|e| e.to_string())?;
        let stderr = errors
            .join()
            .map_err(|_| "creation stderr reader panicked")?
            .map_err(|e| e.to_string())?;
        let status = outcome?;
        self.check()?;
        if !status.success() {
            return Err(String::from_utf8_lossy(&stderr).trim().to_string());
        }
        Ok(String::from_utf8_lossy(&stdout).into_owned())
    }
}

#[derive(Default)]
struct RunProcessState {
    generation: u64,
    pids: HashMap<String, u32>,
    pending: HashSet<String>,
    cancelled: HashSet<String>,
    /// 研究运行（`study:` 键）这一次的“运行 ID”。
    ///
    /// 为什么不能只记 PID：冻结模型修订的研究由外层 CLI 委托给快照里的内层 CLI 运行，
    /// 持研究锁的是内层 CLI，GUI 启动的却是外层 CLI。停掉进程树后，收尾接口拿外层 PID
    /// 去核对锁里的内层 PID 必然对不上，于是进程已停、锁还在、取消状态没落盘。运行 ID
    /// 由 GUI 每次运行新生成，启动与收尾两次调用都传给 CLI（CLI 写进 `run.lock`），
    /// 与 PID 无关地证明“这把锁是这次运行写的”。
    study_run_ids: HashMap<String, String>,
    /// 启动后第一次轮询到的 `run.lock` 身份。裸锁（旧 CLI 不写运行 ID）取消时，只有当前
    /// 锁与它逐字段相同才允许补杀；单看锁里的 PID + 可执行文件名挡不住 PID 复用。
    startup_locks: HashMap<String, StudyLockSnapshot>,
}

impl RunProcessState {
    /// 这次运行仍在进行或正要开始；`cancelled` 一旦置位，后续的锁身份登记就没有意义了。
    fn has_live_run(&self, key: &str) -> bool {
        !self.cancelled.contains(key) && (self.pids.contains_key(key) || self.pending.contains(key))
    }
}

/// GUI 侧登记的一次运行身份：外层 PID 用于终止进程组，运行 ID 用于认领研究锁，
/// 启动时观察到的锁身份用于否决裸锁。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RunningIdentity {
    pub pid: u32,
    pub run_id: Option<String>,
    pub startup_lock: Option<StudyLockSnapshot>,
}

fn run_process_key(key: &str) -> Result<String, String> {
    match key.strip_prefix("study:") {
        Some(dir) => creation_key(dir).map(|dir| format!("study:{dir}")),
        None => creation_key(key),
    }
}

impl RunProcesses {
    /// Hold the launch registry while removing generated output, so no GUI run starts mid-delete.
    pub(crate) fn with_idle<T>(
        &self,
        action: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        self.with_idle_because("请等待正在运行或准备中的任务结束后再删除文件夹", action)
    }

    /// [`Self::with_idle`] with the refusal the caller's work needs.
    pub(crate) fn with_idle_because<T>(
        &self,
        busy: &str,
        action: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        self.with_idle_generation(busy, None, |_| action())
    }

    pub(crate) fn idle_generation(&self, busy: &str) -> Result<u64, String> {
        self.with_idle_generation(busy, None, Ok)
    }

    pub(crate) fn with_idle_generation<T>(
        &self,
        busy: &str,
        expected: Option<u64>,
        action: impl FnOnce(u64) -> Result<T, String>,
    ) -> Result<T, String> {
        let state = self
            .inner
            .lock()
            .map_err(|_| "run process registry poisoned")?;
        if !state.pids.is_empty()
            || !state.pending.is_empty()
            || expected.is_some_and(|generation| generation != state.generation)
        {
            return Err(busy.into());
        }
        action(state.generation)
    }

    /// Reject a second live process for the same key before starting a run.
    fn prepare(&self, keys: &[String]) -> Result<(), String> {
        let mut state = self
            .inner
            .lock()
            .map_err(|_| "run process registry poisoned")?;
        Self::reserve(&mut state, keys)
    }

    fn reserve(state: &mut RunProcessState, keys: &[String]) -> Result<(), String> {
        let keys = keys
            .iter()
            .map(|key| run_process_key(key))
            .collect::<Result<Vec<_>, _>>()?;
        let mut unique = HashSet::with_capacity(keys.len());
        if let Some(key) = keys.iter().find(|key| !unique.insert(key.as_str())) {
            return Err(format!(
                "一次运行请求中算例重复 / Duplicate case in one run request: {key}"
            ));
        }
        if let Some(key) = keys
            .iter()
            .find(|key| state.pids.contains_key(*key) || state.pending.contains(*key))
        {
            return Err(format!(
                "{key} 正在运行或准备中 / {key} is already running or preparing"
            ));
        }
        state.generation = state
            .generation
            .checked_add(1)
            .ok_or("运行变更计数已耗尽 / Run generation exhausted")?;
        state.pending.extend(keys.iter().cloned());
        Ok(())
    }

    /// Register a Study run together with the ID that will claim its `run.lock` on cancellation.
    fn prepare_study_run(&self, key: &str, run_id: &str) -> Result<(), String> {
        let normalized = run_process_key(key)?;
        let key = normalized.as_str();
        let mut state = self
            .inner
            .lock()
            .map_err(|_| "run process registry poisoned")?;
        Self::reserve(&mut state, std::slice::from_ref(&key.to_string()))?;
        state
            .study_run_ids
            .insert(key.to_string(), run_id.to_string());
        Ok(())
    }

    /// Returns false when cancellation won the race between spawn and PID
    /// registration. The caller must terminate the just-spawned process tree.
    fn remember(&self, key: &str, pid: u32) -> Result<bool, String> {
        let normalized = run_process_key(key)?;
        let key = normalized.as_str();
        let mut state = self
            .inner
            .lock()
            .map_err(|_| "run process registry poisoned")?;
        if state.cancelled.contains(key) {
            return Ok(false);
        }
        if state.pids.contains_key(key) {
            return Err(format!(
                "{key} 正在运行或准备中 / {key} is already running or preparing"
            ));
        }
        state.pending.remove(key);
        state.pids.insert(key.to_string(), pid);
        crate::live_runs::record(key, pid);
        Ok(true)
    }

    fn take_cancelled(&self, key: &str) -> Result<bool, String> {
        let normalized = run_process_key(key)?;
        let key = normalized.as_str();
        let mut state = self
            .inner
            .lock()
            .map_err(|_| "run process registry poisoned")?;
        let cancelled = state.cancelled.remove(key);
        if cancelled {
            state.pending.remove(key);
        }
        Ok(cancelled)
    }

    fn forget(&self, key: &str) -> Result<bool, String> {
        let normalized = run_process_key(key)?;
        let key = normalized.as_str();
        let mut state = self
            .inner
            .lock()
            .map_err(|_| "run process registry poisoned")?;
        if let Some(pid) = state.pids.remove(key) {
            crate::live_runs::clear(pid);
        }
        state.pending.remove(key);
        state.study_run_ids.remove(key);
        state.startup_locks.remove(key);
        Ok(state.cancelled.remove(key))
    }

    /// 后台轮询只收运行还在登记表里的结果：进程已退出（`forget` 之后）或取消已开始，
    /// 迟到的锁身份不能留给同一研究目录的下一次运行。
    fn remember_startup_lock(&self, key: &str, lock: StudyLockSnapshot) -> Result<(), String> {
        let normalized = run_process_key(key)?;
        let key = normalized.as_str();
        let mut state = self
            .inner
            .lock()
            .map_err(|_| "run process registry poisoned")?;
        if state.has_live_run(key) {
            state.startup_locks.entry(key.to_string()).or_insert(lock);
        }
        Ok(())
    }

    /// 后台观察线程用：运行结束或被取消后就不必再读 `run.lock`。
    fn study_run_active(&self, key: &str) -> Result<bool, String> {
        let normalized = run_process_key(key)?;
        let key = normalized.as_str();
        self.inner
            .lock()
            .map_err(|_| "run process registry poisoned".to_string())
            .map(|state| state.has_live_run(key))
    }

    /// 只给测试用的事后检查（生产路径一律走 [`RunProcesses::running_identity`]，它保证 PID
    /// 与运行 ID 在同一把锁下取出）。
    #[cfg(test)]
    fn running_pid(&self, key: &str) -> Result<Option<u32>, String> {
        let normalized = run_process_key(key)?;
        let key = normalized.as_str();
        self.inner
            .lock()
            .map_err(|_| "run process registry poisoned".to_string())
            .map(|state| state.pids.get(key).copied())
    }

    /// PID、运行 ID 与启动时观察到的锁身份一起取出来：取消收尾要用 PID 终止进程组、用运行
    /// ID 认领研究锁、用锁身份否决裸锁。三者必须在同一把锁下读取，否则中途 `forget` 会把
    /// 它们拆成不匹配的几半。
    fn running_identity(&self, key: &str) -> Result<Option<RunningIdentity>, String> {
        let normalized = run_process_key(key)?;
        let key = normalized.as_str();
        let state = self
            .inner
            .lock()
            .map_err(|_| "run process registry poisoned".to_string())?;
        Ok(state.pids.get(key).copied().map(|pid| RunningIdentity {
            pid,
            run_id: state.study_run_ids.get(key).cloned(),
            startup_lock: state.startup_locks.get(key).cloned(),
        }))
    }

    pub(crate) fn cancel_on_shutdown(&self) -> Result<usize, String> {
        let active = {
            let state = self
                .inner
                .lock()
                .map_err(|_| "run process registry poisoned")?;
            state
                .pids
                .keys()
                .chain(state.pending.iter())
                .cloned()
                .collect::<HashSet<_>>()
        };
        let mut cancelled = 0;
        let mut failures = Vec::new();
        for key in active.iter().filter(|key| key.starts_with("study:")) {
            let study_dir = key.trim_start_matches("study:").to_string();
            let identity = match self.running_identity(key) {
                Ok(identity) => identity,
                Err(error) => {
                    failures.push(format!("{key}: {error}"));
                    continue;
                }
            };
            // 与手动取消同一条顺序：先核对锁身份，锁属于另一轮就一个进程都不杀；核对通过
            // 后才写取消请求、组杀、补杀，最后用同一份快照收尾。
            let lock = read_study_lock(&study_dir);
            if let Some(lock) = lock.as_ref().filter(|lock| lock.run_id.is_none()) {
                let observed = identity
                    .as_ref()
                    .and_then(|identity| identity.startup_lock.as_ref());
                if let Err(error) = bare_lock_matches_startup(lock, observed) {
                    failures.push(format!("{key}: {error}"));
                    continue;
                }
            }
            if let Some(identity) = &identity {
                let expected_pid = lock_owner_or_registered_pid(lock.as_ref(), identity.pid);
                if let Err(error) = lock_identity_matches(
                    lock.as_ref(),
                    identity.run_id.as_deref(),
                    Some(expected_pid),
                ) {
                    failures.push(format!("{key}: {error}"));
                    continue;
                }
            }
            let _ = capture(&["study-cancel".into(), study_dir.clone()]);
            match self.cancel(Some(vec![key.clone()])) {
                Ok(count) => {
                    cancelled += count;
                    if let Some(identity) = identity {
                        // 进程组杀掉之后再确认锁文件的持有者（内层 CLI）也停了，否则
                        // 收尾接口会以“调度器还在运行”拒绝，留下进程已停、锁还在的状态。
                        if let Err(error) = terminate_study_lock_owner(lock.as_ref()) {
                            failures.push(format!("{key}: {error}"));
                            continue;
                        }
                        if let Err(error) = finalize_study_cancel(
                            &study_dir,
                            identity.pid,
                            identity.run_id.as_deref(),
                            lock.as_ref(),
                        ) {
                            failures.push(format!("{key}: {error}"));
                        }
                    }
                }
                Err(error) => failures.push(format!("{key}: {error}")),
            }
        }
        let ordinary = active
            .into_iter()
            .filter(|key| !key.starts_with("study:"))
            .collect::<Vec<_>>();
        match self.cancel(Some(ordinary)) {
            Ok(count) => cancelled += count,
            Err(error) => failures.push(error),
        }
        if failures.is_empty() {
            Ok(cancelled)
        } else {
            Err(failures.join("; "))
        }
    }

    pub(crate) fn cancel(&self, keys: Option<Vec<String>>) -> Result<usize, String> {
        let keys = keys
            .map(|keys| {
                keys.iter()
                    .map(|key| run_process_key(key))
                    .collect::<Result<Vec<_>, _>>()
            })
            .transpose()?;
        let (requested, targets) = {
            let mut state = self
                .inner
                .lock()
                .map_err(|_| "run process registry poisoned")?;
            let active = state
                .pids
                .keys()
                .chain(state.pending.iter())
                .cloned()
                .collect::<HashSet<_>>();
            let requested = keys
                .map(|keys| {
                    keys.into_iter()
                        .filter(|key| active.contains(key))
                        .collect::<HashSet<_>>()
                })
                .unwrap_or(active);
            let targets = requested
                .iter()
                .filter_map(|key| state.pids.get(key).copied().map(|pid| (key.clone(), pid)))
                .collect::<Vec<_>>();
            state.cancelled.extend(requested.iter().cloned());
            (requested, targets)
        };
        let mut failures = Vec::new();
        for (key, outcome) in terminate_all(targets) {
            if let Err(error) = outcome {
                failures.push(format!("{key}: {error}"));
                if let Ok(mut state) = self.inner.lock() {
                    state.cancelled.remove(&key);
                }
            }
        }
        if !failures.is_empty() {
            return Err(failures.join("; "));
        }
        Ok(requested.len())
    }
}

/// 窗口管理的那份运行登记，供不经 tauri State 的写配置路径查询。
///
/// 原来"算例正在运行时不许改配置"只靠前端拦：重启后前端忘了在跑的、两个页面同时开着、
/// AI 助手直接调命令，都会在 mksrfdata 和主循环之间改掉 case.nml，各阶段读到的配置不一致
/// （第 732 轮）。登记表本身只有一份，这里存的是它的克隆（内部共用同一个 Arc）。
static RUN_REGISTRY: OnceLock<RunProcesses> = OnceLock::new();

pub(crate) fn install_run_registry(processes: &RunProcesses) {
    let _ = RUN_REGISTRY.set(processes.clone());
}

/// Check all targets before the first write, then block new launches until publication finishes.
/// Remote runs use uploaded snapshots, and study keys do not name case directories.
pub(crate) fn with_case_writes<T>(
    paths: &[&std::path::Path],
    write: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let Some(processes) = RUN_REGISTRY.get() else {
        return write();
    };
    let state = processes
        .inner
        .lock()
        .map_err(|_| "run process registry poisoned")?;
    let running: Vec<_> = state
        .pids
        .keys()
        .chain(&state.pending)
        .filter(|key| !key.starts_with("study:"))
        .map(std::path::Path::new)
        .collect();
    if !running.is_empty() {
        for path in paths {
            // Resolve aliases even if the final directory has not yet been created.
            let target = PathBuf::from(creation_key(&path.to_string_lossy())?);
            if let Some(dir) = running.iter().find(|dir| target.starts_with(dir)) {
                return Err(format!(
                    "算例正在运行，等它结束或停止后再改配置：{}",
                    dir.display()
                ));
            }
        }
    }
    write()
}

pub(crate) fn refuse_writes_into_running_cases(paths: &[&std::path::Path]) -> Result<(), String> {
    with_case_writes(paths, || Ok(()))
}

pub(crate) fn sidecar_command(program: impl AsRef<OsStr>) -> std::process::Command {
    let mut command = std::process::Command::new(program);
    colm_kernel::run::no_console(&mut command);
    command.env("COLM_AUDIT_BY_PARENT", "1");
    command
}

/// 同时终止多个进程组。每组发信号后要等约 300 ms 确认退出，串行时批量停 90 个站点要近半分钟
/// （第 735 轮）。每批最多 16 个，免得一下子起上百个 kill/ps 子进程。
fn terminate_all<T: Send>(targets: Vec<(T, u32)>) -> Vec<(T, Result<(), String>)> {
    const AT_ONCE: usize = 16;
    let mut outcomes = Vec::with_capacity(targets.len());
    let mut rest = targets.into_iter().peekable();
    while rest.peek().is_some() {
        let batch: Vec<_> = rest.by_ref().take(AT_ONCE).collect();
        std::thread::scope(|scope| {
            let handles: Vec<_> = batch
                .into_iter()
                .map(|(tag, pid)| scope.spawn(move || (tag, terminate_process_tree(pid))))
                .collect();
            for handle in handles {
                outcomes.push(handle.join().expect("process termination thread panicked"));
            }
        });
    }
    outcomes
}

#[cfg(unix)]
pub(crate) fn terminate_process_tree(pid: u32) -> Result<(), String> {
    // `top_level_sidecar` made the process group id equal to `pid`; negative pid
    // addresses that group, so the active Fortran child dies with colm-cli.
    let group = format!("-{pid}");
    let term = sidecar_command("kill")
        .args(["-TERM", "--", group.as_str()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("cannot signal process group {pid}: {e}"))?;
    if !term.success() && process_group_alive(pid) {
        return Err(format!("cannot terminate process group {pid}: {term}"));
    }
    std::thread::sleep(Duration::from_millis(300));
    if process_group_alive(pid) {
        let kill = sidecar_command("kill")
            .args(["-KILL", "--", group.as_str()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|e| format!("cannot kill process group {pid}: {e}"))?;
        std::thread::sleep(Duration::from_millis(50));
        if !kill.success() || process_group_alive(pid) {
            return Err(format!("cannot kill process group {pid}: {kill}"));
        }
    }
    Ok(())
}

#[cfg(windows)]
pub(crate) fn terminate_process_tree(pid: u32) -> Result<(), String> {
    let status = sidecar_command("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("cannot run taskkill: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("taskkill failed for pid {pid}: {status}"))
    }
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn terminate_process_tree(pid: u32) -> Result<(), String> {
    let status = sidecar_command("kill")
        .arg(pid.to_string())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("cannot run kill: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("kill failed for pid {pid}: {status}"))
    }
}

/// 只杀一个进程（不按进程组）。用于研究锁里的内层 CLI：它可能不在 GUI 停掉的进程组里，
/// 按自己的进程组编号发信号会落空，最后剩下“进程组已杀、锁持有者还在”的状态。
#[cfg(unix)]
fn terminate_process(pid: u32) -> Result<(), String> {
    if !process_alive(pid) {
        return Ok(());
    }
    let term = sidecar_command("kill")
        .args(["-TERM", "--", &pid.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("cannot signal process {pid}: {e}"))?;
    if !term.success() && process_alive(pid) {
        return Err(format!("cannot terminate process {pid}: {term}"));
    }
    std::thread::sleep(Duration::from_millis(300));
    if process_alive(pid) {
        let kill = sidecar_command("kill")
            .args(["-KILL", "--", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|e| format!("cannot kill process {pid}: {e}"))?;
        std::thread::sleep(Duration::from_millis(50));
        if !kill.success() || process_alive(pid) {
            return Err(format!("cannot kill process {pid}: {kill}"));
        }
    }
    Ok(())
}

#[cfg(windows)]
fn terminate_process(pid: u32) -> Result<(), String> {
    if !process_alive(pid) {
        return Ok(());
    }
    let status = sidecar_command("taskkill")
        .args(["/PID", &pid.to_string(), "/F"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("cannot run taskkill: {e}"))?;
    if status.success() || !process_alive(pid) {
        Ok(())
    } else {
        Err(format!("taskkill failed for pid {pid}: {status}"))
    }
}

#[cfg(not(any(unix, windows)))]
fn terminate_process(pid: u32) -> Result<(), String> {
    terminate_process_tree(pid)
}

/// 这个 PID 是否还是一个活进程（僵尸不算：已退出、只等父进程收尸）。
#[cfg(unix)]
fn process_alive(pid: u32) -> bool {
    if let Ok(output) = sidecar_command("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
    {
        if output.status.success() {
            return String::from_utf8_lossy(&output.stdout)
                .lines()
                .any(|status| !status.trim_start().starts_with('Z'));
        }
    }
    // `ps` 不可用的受限环境：`kill -0` 至少能排除“进程已不存在”。
    sidecar_command("kill")
        .args(["-0", "--", &pid.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(windows)]
fn process_alive(pid: u32) -> bool {
    sidecar_command("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
        .output()
        .is_ok_and(|output| {
            output.status.success()
                && String::from_utf8_lossy(&output.stdout).contains(&format!("\"{pid}\""))
        })
}

#[cfg(not(any(unix, windows)))]
fn process_alive(pid: u32) -> bool {
    sidecar_command("kill")
        .args(["-0", "--", &pid.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// `run.lock` 里取消需要的那部分身份。
///
/// 只读一次，并在“核对 → 终止 → 收尾”之间复用：两次读之间锁可能被另一个调度器换掉，
/// 拿两份不同的身份去先验后杀会自相矛盾。`run_id` 缺省表示升级前冻结的 CLI 写的旧锁，
/// 那种锁只能按 PID、可执行文件和启动时间核对。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StudyLockSnapshot {
    pid: u32,
    executable: Option<String>,
    /// 锁记录里的进程启动时间（Unix 秒）；`started_unix` 是现行字段，`start` 是旧记录别名。
    started_unix: Option<i64>,
    run_id: Option<String>,
}

impl StudyLockSnapshot {
    /// 当前锁与启动时观察到的是否还是同一个调度器。
    ///
    /// `heartbeat_unix` 每 10 秒由持锁者刷新，不能进比对；`argv_sha256` 不是任务要求的身份
    /// 字段，旧锁也可能没有。PID 会被复用，所以 `started_unix` 必须一起比 —— 只按 PID +
    /// 可执行文件比对正是这次要堵的误杀路径。
    fn same_identity(&self, observed: &Self) -> bool {
        self.pid == observed.pid
            && self.executable == observed.executable
            && self.started_unix == observed.started_unix
            && self.run_id == observed.run_id
    }
}

/// 读 `run.lock` 的身份快照。坏记录/读不到都当没有：真正的最终校验在 CLI 收尾里做，
/// GUI 这里只为“要不要杀、杀谁、用什么身份收尾”提供一份一致的证据。
fn read_study_lock(study_dir: &str) -> Option<StudyLockSnapshot> {
    let bytes = std::fs::read(PathBuf::from(study_dir).join("run.lock")).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let pid = value
        .get("pid")?
        .as_u64()
        .and_then(|pid| u32::try_from(pid).ok())?;
    let text = |key: &str| {
        value
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    let started_unix = value
        .get("started_unix")
        .and_then(serde_json::Value::as_i64)
        .or_else(|| value.get("start").and_then(serde_json::Value::as_i64));
    Some(StudyLockSnapshot {
        pid,
        executable: text("executable"),
        started_unix,
        run_id: text("run_id"),
    })
}

/// 启动后观察第一次 `run.lock` 的间隔与窗口：150 ms × 33 次 ≈ 5 秒。
///
/// 只用来确认裸锁身份，不能一直轮询（研究可能跑几小时），也不能无限等（用户点停止时
/// 没有登记就该立刻得到可行动错误，而不是卡到锁出现）。
const STUDY_LOCK_POLL_INTERVAL: Duration = Duration::from_millis(150);
const STUDY_LOCK_POLL_TRIES: usize = 33;

/// 轮询到第一份锁身份、运行结束或窗口用尽。
///
/// `read`／`running`／`sleep` 注入给测试：“锁在第 N 次出现”“进程已退出”“超时”都能
/// 立刻验证，不必真等 5 秒。
fn poll_first_study_lock(
    mut read: impl FnMut() -> Option<StudyLockSnapshot>,
    mut running: impl FnMut() -> bool,
    mut sleep: impl FnMut(Duration),
    stale: Option<&StudyLockSnapshot>,
) -> Option<StudyLockSnapshot> {
    for _ in 0..STUDY_LOCK_POLL_TRIES {
        if let Some(lock) = read() {
            // 启动前就存在的陈旧锁不是本次运行写的：若把它登记成本次启动身份，取消时就会
            // 认领另一个进程的锁（正是 observer 窗口里剩下的最后一条误杀路径）。只接受与
            // 启动前快照身份不同的锁；陈旧锁一直不变时宁可不登记（取消裸锁于是拒绝）。
            let stale_matches = stale.is_some_and(|stale| stale.same_identity(&lock));
            if !stale_matches {
                return Some(lock);
            }
        }
        if !running() {
            return None;
        }
        sleep(STUDY_LOCK_POLL_INTERVAL);
    }
    None
}

/// 后台线程只做一件事：把本次运行第一次见到的锁身份记进登记表。
///
/// 运行可能在锁写出来之前就失败退出，所以每轮都先问登记表还在不在；结束后迟到的结果由
/// [`RunProcesses::remember_startup_lock`] 丢掉，不会污染同一研究目录的下一次运行。
fn spawn_study_lock_observer(
    processes: &RunProcesses,
    key: &str,
    study_dir: &str,
    stale: Option<StudyLockSnapshot>,
) {
    let processes = processes.clone();
    let key = key.to_string();
    let study_dir = study_dir.to_string();
    std::thread::spawn(move || {
        let observed = poll_first_study_lock(
            || read_study_lock(&study_dir),
            || processes.study_run_active(&key).unwrap_or(false),
            std::thread::sleep,
            stale.as_ref(),
        );
        if let Some(lock) = observed {
            let _ = processes.remember_startup_lock(&key, lock);
        }
    });
}

/// 锁是否属于这次取消，必须在任何终止操作之前回答。
///
/// 锁带运行 ID 时它是唯一权威：PID 会被复用，冻结修订时锁里还可能是内层 PID，拿外层 PID
/// 去比对只会误杀。锁不带运行 ID（升级前的旧锁）时只能信锁自己写的 PID；调用方要传的
/// `expected_pid` 也是从同一份快照取出的 owner PID，而不是外层包装 PID。返回 Err 时一个
/// 进程都不杀，把错误原样交给用户，留给仍在运行的那次研究。
fn lock_identity_matches(
    lock: Option<&StudyLockSnapshot>,
    expected_run_id: Option<&str>,
    expected_pid: Option<u32>,
) -> Result<(), String> {
    let Some(lock) = lock else {
        return Ok(());
    };
    match lock.run_id.as_deref() {
        Some(lock_run_id) if expected_run_id == Some(lock_run_id) => Ok(()),
        Some(lock_run_id) => Err(format!(
            "run.lock belongs to another study run ({lock_run_id}), not to this run ({}); \
             refusing to stop any process. Wait for that run to finish, then cancel again.",
            expected_run_id.unwrap_or("no run id")
        )),
        None => match expected_pid {
            Some(pid) if pid == lock.pid => Ok(()),
            Some(pid) => Err(format!(
                "run.lock names scheduler PID {} for a legacy run without a run id, but the cancel \
                 expected PID {pid}; refusing to stop it",
                lock.pid
            )),
            None => Err(format!(
                "run.lock names scheduler PID {} for a legacy run without a run id, and the cancel \
                 has no matching PID; refusing to stop it",
                lock.pid
            )),
        },
    }
}

/// 旧锁（没有运行 ID）里记的 owner PID 才是持锁调度器；GUI 登记的外层 PID 只用于终止
/// 进程组。冻结修订时两者必然不同，拿外层 PID 去核对旧锁会拒绝掉本来能收的锁。
fn lock_owner_or_registered_pid(lock: Option<&StudyLockSnapshot>, registered: u32) -> u32 {
    lock.filter(|lock| lock.run_id.is_none())
        .map_or(registered, |lock| lock.pid)
}

/// 裸锁（旧 CLI 没有运行 ID）必须与启动后第一次观察到的锁身份逐字段相同才允许认领。
///
/// 只凭锁自己写的 PID + 可执行文件名核对等于让锁自证：陈旧裸锁的 PID 被另一个同名
/// `colm-cli` 复用时两边都对得上，迟到的取消就会杀掉那一轮。启动时登记的 `started_unix`
/// 是唯一能区分两次进程身份的字段；没有登记就拒绝，让用户先确认进程，不赌误杀。
fn bare_lock_matches_startup(
    lock: &StudyLockSnapshot,
    observed: Option<&StudyLockSnapshot>,
) -> Result<(), String> {
    let Some(observed) = observed else {
        return Err(format!(
            "run.lock names scheduler PID {} for a legacy run without a run id, and this run never \
             observed the lock; refusing to stop any process, write cancel.request or finalize. \
             Wait for that run to finish or check for a stale colm-cli process, then cancel again.",
            lock.pid
        ));
    };
    if lock.same_identity(observed) {
        return Ok(());
    }
    Err(format!(
        "run.lock changed since this run started (startup: {}; now: {}); it is held by another \
         run, so refusing to stop any process, write cancel.request or finalize. Wait for that \
         run to finish or check the process, then cancel again.",
        describe_lock_identity(observed),
        describe_lock_identity(lock)
    ))
}

fn describe_lock_identity(lock: &StudyLockSnapshot) -> String {
    format!(
        "PID {} executable {} started {}",
        lock.pid,
        lock.executable.as_deref().unwrap_or("<unknown>"),
        lock.started_unix
            .map_or_else(|| "<unknown>".to_string(), |started| started.to_string()),
    )
}

/// 停掉锁快照记录的调度器（冻结模型修订时是内层 CLI）。
///
/// 调用方必须先拿同一份快照做过 [`lock_identity_matches`]：这一步只补上“PID 没被无关
/// 程序复用”的最后一道可执行文件校验。锁可能来自旧调度器，PID 会被别的程序复用；只有
/// 当前跑的可执行文件名与锁里记录的一致才动手，否则留给 CLI 收尾拒绝——宁可留下进程已停、
/// 锁还在，也不误杀别的进程。
fn terminate_study_lock_owner(lock: Option<&StudyLockSnapshot>) -> Result<(), String> {
    let Some(lock) = lock else {
        return Ok(());
    };
    if !process_alive(lock.pid) {
        return Ok(());
    }
    let matches_recorded = lock.executable.as_deref().is_some_and(|expected| {
        process_image_name(lock.pid).is_some_and(|image| {
            std::path::Path::new(expected).file_name() == Some(OsStr::new(&image))
        })
    });
    if !matches_recorded {
        return Ok(());
    }
    terminate_process_tree(lock.pid)?;
    if process_alive(lock.pid) {
        terminate_process(lock.pid)?;
    }
    Ok(())
}

/// 这个 PID 现在运行的可执行文件名，平台说不出来时为 `None`。
#[cfg(unix)]
fn process_image_name(pid: u32) -> Option<String> {
    let output = sidecar_command("ps")
        .args(["-o", "comm=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text.lines().next()?.trim();
    if line.is_empty() {
        return None;
    }
    Some(
        std::path::Path::new(line)
            .file_name()?
            .to_string_lossy()
            .into_owned(),
    )
}

#[cfg(windows)]
fn process_image_name(pid: u32) -> Option<String> {
    let output = sidecar_command("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let image = text
        .lines()
        .next()?
        .split(',')
        .next()?
        .trim()
        .trim_matches('"');
    (!image.is_empty()).then(|| image.to_string())
}

#[cfg(not(any(unix, windows)))]
fn process_image_name(_pid: u32) -> Option<String> {
    None
}

/// 收尾：锁带运行 ID 时靠环境变量认领；旧锁只能把锁里的 PID 作为 `--pid`，因为 GUI
/// 登记的外层 PID 可能只是外层包装，真正的持锁调度器在锁里。
fn finalize_study_cancel(
    study_dir: &str,
    outer_pid: u32,
    run_id: Option<&str>,
    lock: Option<&StudyLockSnapshot>,
) -> Result<String, String> {
    let (args, env) = finalize_cancel_invocation(study_dir, outer_pid, run_id, lock);
    capture_with_env(&args, &env)
}

/// 旧锁（没有 run_id）必须把锁 owner 的 PID 传给 `--pid`：GUI 登记的 PID 在冻结修订时
/// 是外层包装，CLI 按 PID 认领会以“调度器变了”拒绝，于是进程已停、锁还在。锁里已经有
/// 运行 ID 时仍传外层 PID + 环境变量，CLI 按运行 ID 校验（两者在委托运行里本来就不同）。
fn finalize_cancel_invocation(
    study_dir: &str,
    outer_pid: u32,
    run_id: Option<&str>,
    lock: Option<&StudyLockSnapshot>,
) -> (Vec<String>, Vec<(String, String)>) {
    let bare_lock = lock.filter(|lock| lock.run_id.is_none());
    let pid = bare_lock.map_or(outer_pid, |lock| lock.pid);
    let args = vec![
        "study-finalize-cancel".to_string(),
        study_dir.to_string(),
        "--pid".into(),
        pid.to_string(),
    ];
    // 锁里没有运行 ID 时硬塞一个调用方的 ID，CLI 会按 ID 校验并拒绝；旧锁只能按 PID 认。
    let env: Vec<(String, String)> = if bare_lock.is_some() {
        Vec::new()
    } else {
        run_id
            .map(|run_id| vec![(STUDY_RUN_ID_ENV.to_string(), run_id.to_string())])
            .unwrap_or_default()
    };
    (args, env)
}

#[cfg(unix)]
fn process_group_alive(pid: u32) -> bool {
    if let Ok(output) = sidecar_command("ps")
        .args(["-A", "-o", "pgid=,stat="])
        .output()
    {
        if output.status.success() {
            let group = pid.to_string();
            return String::from_utf8_lossy(&output.stdout).lines().any(|line| {
                let mut fields = line.split_whitespace();
                fields.next() == Some(group.as_str())
                    && fields.next().is_some_and(|stat| !stat.starts_with('Z'))
            });
        }
    }
    // 某些受限环境（GUI 沙箱、精简容器）不允许执行 `ps`；直接当作“组已退出”会让后台
    // helper 继续持有 stdout/stderr 管道，reader 线程一直等到 helper 自然退出。`pgrep -g`
    // 不读 ps 的进程表格式，能只按进程组判断还有没有活进程。
    pgrep_group_alive(pid)
}

#[cfg(unix)]
fn pgrep_group_alive(pid: u32) -> bool {
    let Ok(output) = sidecar_command("pgrep")
        .args(["-g", &pid.to_string()])
        .output()
    else {
        return false;
    };
    output.status.success() && !String::from_utf8_lossy(&output.stdout).trim().is_empty()
}

// 每个进程组终止要等约 300 ms 确认退出；批量停 90 个站点时同步命令会让窗口卡几十秒。
#[tauri::command]
pub async fn cancel_runs(
    processes: tauri::State<'_, RunProcesses>,
    cases: Option<Vec<String>>,
) -> Result<usize, String> {
    let processes = processes.inner().clone();
    tauri::async_runtime::spawn_blocking(move || processes.cancel(cases))
        .await
        .map_err(|e| e.to_string())?
}

/// 不写本机运行状态、因而不在 `RunProcesses` 里的 `colm-cli` 子进程：远程提交/编引擎/取回，以及
/// 准备页的数据准备（做站点文件、转换/补缺强迫场、下载 ERA5）。关窗/退出时同样必须被终止，否则界面
/// 承诺的"没交上去的停止"不成立（GUI 审查 2026-10-22 P1-2）；数据准备原来走 `capture_untracked`，
/// 和窗口同一个进程组，退出后变成孤儿继续写文件，页面上也停不了（第 732 轮）。
///
/// 用进程级静态表而不是给每个命令加 State：这些子进程在 `spawn_blocking` 里跑，签名里没有
/// AppHandle；而这只有一个窗口进程会写。登记的是 PID，也就是 `top_level_sidecar` 建的进程组 ID，
/// 按组终止。值里记归属（停止按钮按它挑）和是否已被要求停止（用来给出"已停止"而不是空报错）。
#[cfg(test)]
pub(crate) static CHILD_PROCESS_TEST_LOCK: Mutex<()> = Mutex::new(());

static REMOTE_BENCH_EPOCHS: OnceLock<Mutex<HashMap<String, u64>>> = OnceLock::new();
fn remote_bench_epochs() -> &'static Mutex<HashMap<String, u64>> {
    REMOTE_BENCH_EPOCHS.get_or_init(|| Mutex::new(HashMap::new()))
}
pub(crate) fn remote_bench_owner(host: &str) -> ChildOwner {
    let epoch = remote_bench_epochs()
        .lock()
        .ok()
        .and_then(|epochs| epochs.get(host).copied())
        .unwrap_or(0);
    ChildOwner::RemoteBench(host.to_owned(), epoch)
}

fn cancelled_requests() -> &'static Mutex<HashSet<ChildOwner>> {
    static CANCELLED: OnceLock<Mutex<HashSet<ChildOwner>>> = OnceLock::new();
    CANCELLED.get_or_init(|| Mutex::new(HashSet::new()))
}
pub(crate) fn allow_remote_creation(key: &str) {
    if let Ok(mut cancelled) = cancelled_requests().lock() {
        cancelled.remove(&ChildOwner::RemoteCreation(key.to_owned()));
    }
}

static DETACHED_CHILDREN: OnceLock<Mutex<HashMap<u32, (ChildOwner, bool)>>> = OnceLock::new();

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ChildOwner {
    /// 远程子进程；单算例提交带着算例目录（单算例"停止"按它找），编引擎、取回这类为 `None`。
    Remote(Option<String>),
    /// 准备页的数据准备。页面同一时间只跑一件，停止就停全部。
    Preparation,
    /// Remote OpenBench requests belonging to one selected server.
    RemoteBench(String, u64),
    /// One load request, independent of other panels reading the same server.
    RemoteLoad(String),
    /// Connection and inventory probes share a single Resources page request ID.
    RemoteProbe(String),
    /// Remote creation writers, keyed by local cache directory or batch ID.
    RemoteCreation(String),
    /// Other sidecars must also be reaped when the app closes.
    Background,
    ModelPrune,
    /// "比较"页的 OpenBench：装环境、检查配置、运行评估。同一时间只跑一件。
    Bench,
    /// 历史记录里"按记录设置重跑"：真的把整段模型跑一遍。同一时间只跑一件。
    Replay,
    /// U01 历史仓库同步（`history-sync`，可能 fetch/clone 两个仓库）。同一时间只跑一件。
    HistorySync,
}

fn detached_children() -> &'static Mutex<HashMap<u32, (ChildOwner, bool)>> {
    DETACHED_CHILDREN.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 子进程登记项：读输出结束（含错误路径）后自动移除，避免 PID 复用后误杀。
pub(crate) struct DetachedChildGuard {
    pid: u32,
    live: Arc<Mutex<bool>>,
}

#[derive(Clone)]
pub(crate) struct ChildCancellation {
    pid: u32,
    live: Arc<Mutex<bool>>,
}
impl ChildCancellation {
    pub(crate) fn pid(&self) -> u32 {
        self.pid
    }
    pub(crate) fn stop(&self) -> Result<(), String> {
        let live = self.live.lock().map_err(|_| "child lifetime unavailable")?;
        if *live {
            stop_registered_child(self.pid)?;
        }
        Ok(())
    }
}

impl DetachedChildGuard {
    pub(crate) fn cancellation(&self) -> ChildCancellation {
        ChildCancellation {
            pid: self.pid,
            live: self.live.clone(),
        }
    }
    /// 这个子进程是否被停止按钮或关窗终止过。
    pub(crate) fn stopped(&self) -> bool {
        detached_children()
            .lock()
            .map(|children| children.get(&self.pid).is_some_and(|(_, stopped)| *stopped))
            .unwrap_or(false)
    }
}

impl Drop for DetachedChildGuard {
    fn drop(&mut self) {
        let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
        *live = false;
        crate::ssh_credentials::cancel_pid(self.pid);
        if let Ok(mut children) = detached_children().lock() {
            children.remove(&self.pid);
        }
    }
}

static STOP_PRUNING: AtomicBool = AtomicBool::new(false);

pub(crate) fn stop_pruning_on_shutdown() {
    STOP_PRUNING.store(true, Ordering::Release);
    if let Err(error) = cancel_children_where(|owner| *owner == ChildOwner::ModelPrune) {
        eprintln!("failed to stop model pruning: {error}");
    }
}

pub(crate) fn register_child(pid: u32, owner: ChildOwner) -> DetachedChildGuard {
    // Keep the cancellation marker locked through registration, closing cancel-before-spawn.
    let cancelled = if matches!(
        owner,
        ChildOwner::RemoteCreation(_) | ChildOwner::RemoteProbe(_) | ChildOwner::RemoteLoad(_)
    ) {
        cancelled_requests().lock().ok()
    } else {
        None
    };
    let bench_epochs = if matches!(owner, ChildOwner::RemoteBench(..)) {
        remote_bench_epochs().lock().ok()
    } else {
        None
    };
    let mut stopped = match &owner {
        ChildOwner::RemoteBench(host, epoch) => bench_epochs
            .as_ref()
            .is_some_and(|epochs| epochs.get(host).copied().unwrap_or(0) != *epoch),
        ChildOwner::RemoteCreation(_) | ChildOwner::RemoteProbe(_) | ChildOwner::RemoteLoad(_) => {
            cancelled
                .as_ref()
                .is_some_and(|items| items.contains(&owner))
        }
        _ => false,
    };
    if let Ok(mut children) = detached_children().lock() {
        stopped |= owner == ChildOwner::ModelPrune && STOP_PRUNING.load(Ordering::Acquire);
        children.insert(pid, (owner, stopped));
    }
    if stopped {
        let _ = terminate_process_tree(pid);
    }
    DetachedChildGuard {
        pid,
        live: Arc::new(Mutex::new(true)),
    }
}

#[cfg(all(test, unix))]
pub(crate) fn register_remote_child(pid: u32, case: Option<String>) -> DetachedChildGuard {
    register_child(pid, ChildOwner::Remote(case))
}

/// 只终止这一个远程子进程（启动失败/传凭据失败时用）。
pub(crate) fn kill_remote_child(pid: u32) -> Result<(), String> {
    terminate_process_tree(pid)
}

/// Credential cancellation only targets a still-registered child, marking it before killing.
fn stop_registered_child(pid: u32) -> Result<(), String> {
    let mut children = detached_children()
        .lock()
        .map_err(|_| "child process registry poisoned")?;
    if let Some((_, stopped)) = children.get_mut(&pid) {
        *stopped = true;
        terminate_process_tree(pid)?;
    }
    Ok(())
}

/// 终止所有登记的子进程（远程与数据准备）；返回成功发出终止的个数。关窗/退出时调用。
pub(crate) fn cancel_detached_children() -> Result<usize, String> {
    PREPARATION_EPOCH.fetch_add(1, Ordering::AcqRel);
    let migrations = migration_processes().cancel(None);
    let detached = cancel_children_where(|_| true);
    Ok(migrations? + detached?)
}

fn cancel_children_where(wanted: impl Fn(&ChildOwner) -> bool) -> Result<usize, String> {
    let pids: Vec<u32> = {
        let mut children = detached_children()
            .lock()
            .map_err(|_| "child process registry poisoned")?;
        let mut pids: Vec<u32> = children
            .iter_mut()
            .filter(|(_, (owner, _))| wanted(owner))
            .map(|(pid, (_, stopped))| {
                *stopped = true;
                *pid
            })
            .collect();
        pids.sort_unstable();
        pids
    };
    for pid in &pids {
        crate::ssh_credentials::cancel_pid(*pid);
    }
    let mut cancelled = 0;
    let mut failures = Vec::new();
    for (pid, outcome) in terminate_all(pids.into_iter().map(|pid| (pid, pid)).collect()) {
        match outcome {
            Ok(()) => cancelled += 1,
            Err(error) => failures.push(format!("{pid}: {error}")),
        }
    }
    if failures.is_empty() {
        Ok(cancelled)
    } else {
        Err(failures.join("; "))
    }
}

/// 停掉一个算例正在进行的服务器提交（`colm-cli remote-run` 还没返回）。单算例远程运行原来在提交期间
/// 没有停止按钮，只有关窗才停得掉（GUI 审查 runs #2）。停下以后服务器上可能已经排上了作业，台账照常
/// 记成"提交未确认"，由运行面板核对，不当作没提交。
#[tauri::command]
pub async fn cancel_remote_submission(case: String) -> Result<usize, String> {
    tauri::async_runtime::spawn_blocking(move || {
        cancel_children_where(|owner| *owner == ChildOwner::Remote(Some(case.clone())))
    })
    .await
    .map_err(|error| error.to_string())?
}

/// 停掉"比较"页正在跑的 OpenBench 任务（安装或评估）。
pub(crate) fn cancel_bench_children() -> Result<usize, String> {
    cancel_children_where(|owner| *owner == ChildOwner::Bench)
}

pub(crate) fn cancel_remote_bench_children(host: &str) -> Result<usize, String> {
    let mut epochs = remote_bench_epochs()
        .lock()
        .map_err(|_| "remote bench cancellation registry poisoned")?;
    let epoch = epochs.entry(host.to_owned()).or_default();
    *epoch = epoch.wrapping_add(1);
    cancel_children_where(
        |owner| matches!(owner, ChildOwner::RemoteBench(owned, _) if owned == host),
    )
}
pub(crate) fn cancel_remote_creation_children(key: &str) -> Result<usize, String> {
    cancel_request(ChildOwner::RemoteCreation(key.to_owned()))
}

pub(crate) fn cancel_request(request: ChildOwner) -> Result<usize, String> {
    let mut cancelled = cancelled_requests()
        .lock()
        .map_err(|_| "request cancellation registry poisoned")?;
    cancelled.insert(request.clone());
    cancel_children_where(|owner| *owner == request)
}

// A publication spans several children. Stop must also cover the gaps between them.
static PREPARATION_EPOCH: AtomicUsize = AtomicUsize::new(0);

pub(crate) struct PreparationToken(usize);

impl PreparationToken {
    pub(crate) fn new() -> Self {
        Self(PREPARATION_EPOCH.load(Ordering::Acquire))
    }

    pub(crate) fn check(&self) -> Result<(), String> {
        if self.0 != PREPARATION_EPOCH.load(Ordering::Acquire) {
            return Err("已停止：数据准备被中断 / Data preparation stopped".into());
        }
        Ok(())
    }
}

/// 停掉准备页正在跑的数据准备。返回终止的进程数；校验阶段可能没有可终止的准备进程。
#[tauri::command]
pub async fn cancel_preparation() -> Result<usize, String> {
    PREPARATION_EPOCH.fetch_add(1, Ordering::AcqRel);
    tauri::async_runtime::spawn_blocking(move || {
        cancel_children_where(|owner| *owner == ChildOwner::Preparation)
    })
    .await
    .map_err(|error| error.to_string())?
}

/// 停掉正在跑的历史重跑。返回终止的进程数。
#[tauri::command]
pub async fn history_replay_cancel() -> Result<usize, String> {
    tauri::async_runtime::spawn_blocking(move || {
        cancel_children_where(|owner| *owner == ChildOwner::Replay)
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Only clear the marker once both the request and its cancellation have settled.
pub(crate) fn finish_request(request: ChildOwner) -> Result<(), String> {
    cancelled_requests()
        .lock()
        .map_err(|_| "request cancellation registry poisoned")?
        .remove(&request);
    Ok(())
}

/// 停掉正在跑的历史仓库同步（U01 `assistant_history_sync`）。返回终止的进程数；0 表示没有在跑的。
pub(crate) fn cancel_history_sync_children() -> Result<usize, String> {
    cancel_children_where(|owner| *owner == ChildOwner::HistorySync)
}

/// 历史重跑专用的 [`capture_async`]：它真的跑整段模型，原来走不登记的 `capture_untracked`：没有停止、关窗
/// 不停、同一个算例还能再开一次（GUI 审查 G-04）。现在自成进程组并登记，同一时间只许一个。
pub(crate) async fn capture_replay_async(args: Vec<String>) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        static REPLAY: Mutex<()> = Mutex::new(());
        let _guard = REPLAY
            .try_lock()
            .map_err(|_| "已经有一个历史重跑在进行，请等它结束或先停止它".to_string())?;
        capture_with(&args, capture_replay)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn capture_replay(args: &[String]) -> Result<String, String> {
    let cli = resolve_cli();
    let mut command = sidecar_command(&cli);
    command
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let child = colm_kernel::run::top_level_sidecar(&mut command)
        .spawn()
        .map_err(|e| format!("cannot start {}: {e}", cli.display()))?;
    let guard = register_child(child.id(), ChildOwner::Replay);
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        if guard.stopped() {
            return Err("已停止：重跑被中断".into());
        }
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// 数据准备专用的 [`capture_async`]：子进程自成进程组并登记，停止按钮和关窗都能按组终止。
pub(crate) async fn capture_preparation_async(args: Vec<String>) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || capture_with(&args, capture_preparation))
        .await
        .map_err(|e| e.to_string())?
}

fn capture_preparation(args: &[String]) -> Result<String, String> {
    let cli = resolve_cli();
    let mut command = sidecar_command(&cli);
    command
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let child = colm_kernel::run::top_level_sidecar(&mut command)
        .spawn()
        .map_err(|e| format!("cannot start {}: {e}", cli.display()))?;
    let guard = register_child(child.id(), ChildOwner::Preparation);
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        if guard.stopped() {
            return Err("已停止：数据准备被中断，输出文件可能不完整".into());
        }
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// 与 `colm-cli` 的 `study::runner::RUN_ID_ENV` 必须同名。GUI 不依赖 CLI crate（窗口进程要
/// 挡掉 NetCDF/HDF5），只能各自重写常量；改一边必须同时改另一边。
const STUDY_RUN_ID_ENV: &str = "COLM_STUDY_RUN_ID";

/// 每次本地研究运行生成一个新 ID：进程号 + 纳秒时间 + 进程内计数器，够区分本机先后两次运行。
/// 不用随机数是因为不引入依赖；它的用途只是身份比对，不是安全令牌。
fn new_study_run_id() -> String {
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default();
    format!(
        "study-{:x}-{:x}-{:x}",
        std::process::id(),
        nanos,
        SEQ.fetch_add(1, Ordering::Relaxed)
    )
}

fn study_process_key(study_dir: &str) -> String {
    let path = PathBuf::from(study_dir);
    let path = std::fs::canonicalize(&path).unwrap_or(path);
    format!("study:{}", path.display())
}

fn remember_process(
    processes: &RunProcesses,
    key: &str,
    child: &mut std::process::Child,
) -> Result<(), String> {
    let pid = child.id();
    match processes.remember(key, pid) {
        Ok(true) => Ok(()),
        Ok(false) => terminate_process_tree(pid).inspect_err(|_| {
            let _ = child.kill();
            let _ = processes.forget(key);
        }),
        Err(error) => {
            let _ = terminate_process_tree(pid);
            let _ = child.kill();
            Err(error)
        }
    }
}

fn wait_process(
    child: &mut std::process::Child,
    processes: &RunProcesses,
    key: &str,
) -> Result<(std::process::ExitStatus, bool), String> {
    match child.wait() {
        Ok(status) => Ok((status, processes.forget(key)?)),
        Err(error) => {
            let _ = terminate_process_tree(child.id());
            let _ = processes.forget(key);
            Err(error.to_string())
        }
    }
}

fn take_process_pipes(
    child: &mut std::process::Child,
    processes: &RunProcesses,
    key: &str,
) -> Result<(std::process::ChildStdout, std::process::ChildStderr), String> {
    let (Some(out), Some(err)) = (child.stdout.take(), child.stderr.take()) else {
        let _ = terminate_process_tree(child.id());
        let _ = processes.forget(key);
        return Err("sidecar did not expose its stdout/stderr pipes".into());
    };
    Ok((out, err))
}

/// 三个事件都带 `case`。**批量跑的时候这是唯一能分辨来源的东西** ——
/// 事件是全局广播的，90 个站点同时在跑时前端收到的是一锅粥。
///
/// 加字段而不是改事件名：现有三个 `listen` 是 `xtask check-gui`
/// 静态守着的接口，加字段不破坏它，改名会。
#[derive(Serialize, Clone)]
struct Progress {
    /// 一次前端运行请求的标识；同一算例重跑时用它丢弃上一轮迟到事件。
    run_id: String,
    /// 算例目录，唯一标识
    case: String,
    /// `mksrfdata` / `mkinidata` / `colm`。来自 `colm-cli` 自己打的阶段标记，
    /// **不是**从 CoLM 的输出措辞里猜的。
    stage: String,
    step: u64,
    /// 由 case.nml 的起止时刻、步长与预热轮数精确算出。
    total_steps: u64,
    /// CoLM 打印的 `YYYY-MM-DD-SSSSS`，原样传，不解释
    date: String,
    /// 预热轮次 `(第几轮, 共几轮)`。正常推进时是 `None`。
    ///
    /// CoLM 在 spin-up 期间用另一种 format（`CoLM.F90:747`），行尾多一段
    /// `Spinup (cycle 1 of 3)`。不单独认的话那段会整个留在 `date` 里，
    /// 界面既分不出正在预热，进度条还会跨轮次单调增长而看不出重来过。
    spinup: Option<(u32, u32)>,
}

/// 某一段开始或结束。批量运行时界面靠它画三段式进度。
#[derive(Serialize, Clone)]
struct StageMark {
    run_id: String,
    case: String,
    stage: String,
    /// `begin` / `ok` / `failed`
    state: String,
}

#[derive(Serialize, Clone)]
struct Lines {
    run_id: String,
    case: String,
    lines: Vec<String>,
}

#[derive(Serialize, Clone)]
struct Done {
    run_id: String,
    case: String,
    /// `None` 表示三段完整流程；有值表示这次只请求了其中一段。
    requested_stage: Option<String>,
    code: i32,
    /// 子进程一共打了多少行
    total: usize,
    /// 其中多少行被当作 RangeCheck 丢掉了
    dropped: usize,
    /// 失败原因。**`colm-cli` 的错误走 stderr，而这里原来只读 stdout** ——
    /// 于是界面上只剩一句「失败（退出码 1）」，用户要自己去磁盘上翻
    /// `colm.log` 才知道是哪一段、为什么。实测踩过一次
    /// （`Forcing does not cover simulation period!`）。
    ///
    /// 成功时是 `None`：stderr 上偶尔有无关紧要的东西，
    /// 把它当成「原因」显示出来，比不显示更误导。
    reason: Option<String>,
    cancelled: bool,
}

pub(crate) use colm_kernel::progress::{parse_log, parse_progress, parse_stage};

/// 日志窗里一段开始时的标题行。
fn stage_heading(stage: &str) -> String {
    let what = match stage {
        "input-check" => "检查实际输入",
        "input-verify" => "核验运行输入",
        "mksrfdata" => "制作地表数据",
        "mkinidata" => "制作初始场",
        "colm" => "模拟",
        _ => "",
    };
    if what.is_empty() {
        format!("──── {stage} ────")
    } else {
        format!("──── {what}（{stage}）────")
    }
}

/// RangeCheck 的逐变量播报。**判据只有一份**，在 `colm-kernel` 里 ——
/// 那边已经在源头挡掉了这些行（不进日志也不进回调），所以这里通常一行都
/// 收不到。留着这一层是因为它们仍可能从别处来：用户手上更老的内核、
/// 或者将来某个不走 `run_stage_streaming` 的路径。
///
/// 两处各写一份判据的话，「哪一行算噪声」迟早会分叉，
/// 而分叉的表现是界面上冒出几百万行、或者反过来吞掉一条 Out of Range。
fn is_rangecheck_noise(line: &str) -> bool {
    colm_kernel::run::is_benign_rangecheck(line)
}

/// 找 `colm-cli`。发行版顺序：环境变量 → 自己旁边（打包进去的 sidecar）
/// → 仓库构建产物 → PATH。开发版把仓库产物放在自己旁边之前，避免
/// `gui/src-tauri/target/debug/colm-cli` 中残留的旧暂存版本遮住当前 CLI。
///
/// **第二条必须是 `current_exe()` 的同级目录，不是 `resource_dir()`。**
/// Tauri 把 `externalBin` 放在主二进制**旁边** —— macOS 的
/// `Contents/MacOS/colm-cli`，而 `resource_dir()` 指的是
/// `Contents/Resources/`，那里只有图标。实测打包出来的 `.app` 因此一路
/// 回落到 PATH，解析成裸名 `colm-cli`：开发机上仓库产物那条兜住了，
/// 装到别人机器上第一次点「运行」就是 `cannot start colm-cli`。
///
/// 不再需要 `AppHandle`：四条回落全部只看进程自身与环境，跟 Tauri 无关。
pub fn resolve_cli() -> PathBuf {
    if let Ok(p) = std::env::var("COLM_CLI") {
        let p = PathBuf::from(p);
        if p.is_file() {
            return p;
        }
    }
    let sibling = std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(PathBuf::from));
    for p in cli_candidates(sibling) {
        if p.is_file() {
            return p;
        }
    }
    PathBuf::from(exe_name()) // 交给 PATH
}

fn cli_candidates(sibling_dir: Option<PathBuf>) -> Vec<PathBuf> {
    let workspace = ["../../target/debug", "../../target/release"].map(|rel| {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(rel)
            .join(exe_name())
    });
    let sibling = sibling_dir.map(|dir| dir.join(exe_name()));
    // 仓库里的 debug 与 release 产物：先用最近编译的那个。固定先 debug 的话，release 刚编好，
    // 界面却还在用几小时前的 debug 版（实测助手因此缺了新加的工具）。
    let mut workspace = workspace.to_vec();
    workspace.sort_by_key(|path| {
        let has_stamp = path
            .parent()
            .map(|dir| dir.join("colm-build-source.json").is_file())
            .unwrap_or(false);
        (
            !has_stamp,
            std::cmp::Reverse(
                std::fs::metadata(path)
                    .and_then(|meta| meta.modified())
                    .ok(),
            ),
        )
    });
    if cfg!(debug_assertions) {
        workspace.into_iter().chain(sibling).collect()
    } else {
        sibling.into_iter().chain(workspace).collect()
    }
}

/// 一个可选的物理预设，交给前端做下拉框。
#[derive(Clone, Serialize)]
pub struct KernelEntry {
    /// `manifest.json` 里的 preset 名 —— 不是目录名。两者一致时也以清单为准，
    /// 因为跑起来认的是清单。
    pub preset: String,
    pub dir: String,
    /// 编译期宏组合。**这才是预设的身份** —— 目录叫什么无所谓，
    /// 「这个内核到底编进了什么物理」只有这一行说了算。
    pub generator_args: String,
    /// 预处理后实际生效的宏；前端匹配内核只能看它，不能相信请求参数。
    pub macros: Vec<String>,
    pub colm_git_sha: String,
    pub platform: String,
}

type SharedKernelScan = Arc<(
    Mutex<Option<Result<Vec<KernelEntry>, String>>>,
    std::sync::Condvar,
)>;

/// 同一时间只跑一轮内核枚举；启动超时后点击“重试启动”等并发请求等待这一轮结果，不再叠加第二轮扫盘。
/// 完成后清空进行中的槽位（不长期缓存结果），确保新建内核后再次检查能立即看到最新目录。
#[derive(Default)]
struct InFlightKernelScan {
    active: Mutex<Option<SharedKernelScan>>,
}

impl InFlightKernelScan {
    fn run(
        &self,
        scan: impl FnOnce() -> Result<Vec<KernelEntry>, String>,
    ) -> Result<Vec<KernelEntry>, String> {
        let (slot, leader) = {
            let mut active = self
                .active
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(existing) = active.as_ref() {
                (existing.clone(), false)
            } else {
                let slot: SharedKernelScan = Default::default();
                *active = Some(slot.clone());
                (slot, true)
            }
        };
        if !leader {
            let (lock, ready) = &*slot;
            let mut outcome = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            while outcome.is_none() {
                outcome = ready
                    .wait(outcome)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
            }
            return outcome.clone().expect("checked above");
        }
        let mut guard = ClearKernelScanOnDrop {
            owner: self,
            slot,
            settled: false,
        };
        let result = scan();
        guard.finish(&result);
        result
    }
}

struct ClearKernelScanOnDrop<'a> {
    owner: &'a InFlightKernelScan,
    slot: SharedKernelScan,
    settled: bool,
}

impl ClearKernelScanOnDrop<'_> {
    fn finish(&mut self, result: &Result<Vec<KernelEntry>, String>) {
        {
            let mut active = self
                .owner
                .active
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if active
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, &self.slot))
            {
                *active = None;
            }
        }
        let (lock, ready) = &*self.slot;
        *lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(result.clone());
        ready.notify_all();
        self.settled = true;
    }
}

impl Drop for ClearKernelScanOnDrop<'_> {
    fn drop(&mut self) {
        if !self.settled {
            self.finish(&Err(
                "读取模型内核时发生内部中断 / Kernel scan aborted unexpectedly".into(),
            ));
        }
    }
}

/// 列出能用的物理预设。
///
/// 发行版顺序：环境变量 → 随程序打包的那份 → 仓库构建产物。开发版把
/// 仓库放在资源目录前，因为 `target/debug/kernels` 可能残留上次暂存的
/// 不完整预设。打包资源仍让「用户什么都不用装」成立 —— Fortran 内核
/// 是构建产物，用户不该为了跑一个站点去装 gfortran 与 netcdf-fortran。
///
/// 这里用 `resource_dir()` 是**对的**，与 `resolve_cli` 不同：Tauri 把
/// `bundle.resources` 放进 `Contents/Resources/`，而把 `externalBin`
/// 放在主二进制旁边。两个目录不同，两处各按各的来。
///
/// 枚举时只走 `Kernel::open_installed`（校验 `manifest.json` + 检查三个可执行文件在场），
/// 不在启动阶段逐一读取数百 MB 二进制计算 sha256：Windows 上串行读 45 个未签名 `.exe`
/// 容易触发实时杀毒扫描并超过启动超时。真正的 sha256 完整性校验在运行 Fortran 阶段前
/// 由 `colm-cli` 调 `Kernel::open` 执行。
#[tauri::command]
pub async fn list_kernels(app: tauri::AppHandle) -> Result<Vec<KernelEntry>, String> {
    tauri::async_runtime::spawn_blocking(move || list_kernels_blocking(app))
        .await
        .map_err(|e| e.to_string())?
}

fn list_kernels_blocking(app: tauri::AppHandle) -> Result<Vec<KernelEntry>, String> {
    static SCAN: OnceLock<InFlightKernelScan> = OnceLock::new();
    SCAN.get_or_init(Default::default).run(move || {
        let mut roots: Vec<PathBuf> = Vec::new();
        if let Ok(p) = std::env::var("COLM_KERNELS") {
            roots.push(PathBuf::from(p));
        }
        roots.extend(kernel_roots(app.path().resource_dir().ok()));
        Ok(list_kernels_in_roots(&roots))
    })
}

fn list_kernels_in_roots(roots: &[PathBuf]) -> Vec<KernelEntry> {
    for root in roots {
        let Ok(rd) = std::fs::read_dir(root) else {
            continue;
        };
        let mut found: Vec<KernelEntry> = rd
            .filter_map(|e| e.ok())
            .filter(|e| !e.file_type().is_ok_and(|t| t.is_file()))
            .filter_map(|e| {
                // 走 `Kernel::open_installed`：校验清单结构与三个二进制在场，
                // 不在启动枚举时把整套内核读进内存算 sha256；运行期再由 `Kernel::open` 验哈希。
                let k = colm_kernel::Kernel::open_installed(&e.path()).ok()?;
                Some(KernelEntry {
                    preset: k.manifest.preset.clone(),
                    dir: k.dir.to_string_lossy().into_owned(),
                    generator_args: k.manifest.generator_args.clone(),
                    macros: k.manifest.macros.clone(),
                    colm_git_sha: k.manifest.colm_git_sha.clone(),
                    platform: k.manifest.platform.clone(),
                })
            })
            .collect();
        found.sort_by(|a, b| a.preset.cmp(&b.preset));
        if !found.is_empty() {
            // 记一行。跟 `resolve_cli` 同一个道理：仓库那条回落在开发机上
            // 永远命中，不把选中的那一层打出来，就分不清「装出来的程序自带
            // 内核」与「它其实在读源码树」。下拉框是空的时候，这也是唯一线索。
            eprintln!(
                "colm-desktop: {} preset(s) from {}",
                found.len(),
                root.display()
            );
            return found; // 先命中的那一层赢，不混着列
        }
    }
    Vec::new()
}

fn kernel_roots(resource_dir: Option<PathBuf>) -> Vec<PathBuf> {
    let repository = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../kernels");
    let resource = resource_dir.map(|dir| dir.join("kernels"));
    if cfg!(debug_assertions) {
        std::iter::once(repository).chain(resource).collect()
    } else {
        resource
            .into_iter()
            .chain(std::iter::once(repository))
            .collect()
    }
}

fn exe_name() -> &'static str {
    if cfg!(windows) {
        "colm-cli.exe"
    } else {
        "colm-cli"
    }
}

fn validate_run_stage(stage: Option<&str>) -> Result<(), String> {
    match stage {
        None | Some("mksrfdata" | "mkinidata" | "colm") => Ok(()),
        Some(other) => Err(format!(
            "未知运行阶段 {other:?}；只能选择 mksrfdata、mkinidata 或 colm"
        )),
    }
}

pub(crate) fn validate_run_id(run_id: &str) -> Result<(), String> {
    (!run_id.trim().is_empty())
        .then_some(())
        .ok_or_else(|| "运行 ID 不能为空 / run_id must not be empty".to_string())
}

/// GUI 的单算例与批量路径必须构造完全相同的 sidecar 参数。
fn run_args(
    case: &str,
    kernel: &str,
    force: bool,
    stage: Option<&str>,
    mpi_ranks: usize,
    engine: Option<&str>,
    model_version: Option<&str>,
) -> Result<Vec<String>, String> {
    validate_run_stage(stage)?;
    validate_engine(engine)?;
    validate_model_version(model_version)?;
    if mpi_ranks == 0 || mpi_ranks > 4096 {
        return Err("MPI 进程数须为 1–4096 / mpiRanks must be between 1 and 4096".into());
    }
    let mut args = vec![
        "run".to_string(),
        case.to_string(),
        "--kernel".to_string(),
        kernel.to_string(),
        "--stream".to_string(),
        "1".to_string(),
        "--ranks".to_string(),
        mpi_ranks.to_string(),
    ];
    if let Some(stage) = stage {
        args.extend(["--stage".to_string(), stage.to_string()]);
    }
    if force {
        args.extend(["--force".to_string(), "1".to_string()]);
    }
    // 不给就不写：`colm-cli` 自己的默认值（rust）是唯一的来源，界面不再复述一份。
    if let Some(engine) = engine {
        args.extend(["--engine".to_string(), engine.to_string()]);
    }
    // 官方版不写：与没有这一项的旧调用完全相同。
    if let Some(version) = model_version.filter(|v| *v != "official") {
        args.extend(["--model-version".to_string(), version.to_string()]);
    }
    Ok(args)
}

/// Opt-in only: older IPC callers omit this field and skip bulk input hashing.
pub(crate) fn add_input_fingerprints(args: &mut Vec<String>, enabled: Option<bool>) {
    if enabled == Some(true) {
        args.extend(["--record-input-fingerprints".into(), "1".into()]);
    }
}

/// 模型版本：`official` 或一个工作区名（与工作区名同一套校验，拼进命令行前挡住）。
fn validate_model_version(version: Option<&str>) -> Result<(), String> {
    match version {
        None | Some("official") => Ok(()),
        Some(name) => crate::workspace::valid_name(name),
    }
}

/// `colm` 第三段的引擎。拼错的值在这里拦下，而不是让 sidecar 起来之后才报。
fn validate_engine(engine: Option<&str>) -> Result<(), String> {
    match engine {
        None | Some("rust") | Some("fortran") => Ok(()),
        Some(other) => Err(format!("未知模拟引擎 {other:?}；只能选择 rust 或 fortran")),
    }
}

/// 跑一个算例。返回子进程的退出码。
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn run_case(
    app: tauri::AppHandle,
    processes: tauri::State<'_, RunProcesses>,
    run_id: String,
    case: String,
    kernel: String,
    force: bool,
    stage: Option<String>,
    mpi_ranks: usize,
    engine: Option<String>,
    threads: Option<usize>,
    model_version: Option<String>,
    model_revision: Option<colm_model::VersionRef>,
    preprocessors: Option<String>,
    record_input_fingerprints: Option<bool>,
) -> Result<i32, String> {
    validate_run_id(&run_id)?;
    let processes = processes.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        run_case_blocking(
            app,
            processes,
            run_id,
            case,
            kernel,
            force,
            stage,
            mpi_ranks,
            engine,
            threads,
            model_version,
            model_revision,
            preprocessors,
            record_input_fingerprints,
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

/// 在自己的线程上读 stderr。
///
/// **必须另起一条线程。** 与 stdout 轮流读的话，一边的管道写满时子进程
/// 会阻塞在那儿，而我们正卡在另一边等 —— 一个不报错的死锁。
/// `colm-kernel::run` 里是同样的处理。
///
/// 普通命令只归集错误；运行命令同时实时发给日志窗。
fn read_stderr_lines(reader: impl std::io::BufRead, mut on_line: impl FnMut(&str)) -> Vec<String> {
    let mut errors = Vec::new();
    for line in reader.lines().map_while(Result::ok) {
        if !line.trim().is_empty() {
            on_line(&line);
            errors.push(line);
        }
    }
    errors
}

fn drain_stderr(err: std::process::ChildStderr) -> std::thread::JoinHandle<Vec<String>> {
    std::thread::spawn(move || read_stderr_lines(BufReader::new(err), |_| {}))
}

/// stderr 里哪一段值得当作「失败原因」摆到状态栏上。
///
/// 取最后几行而不是第一行：anyhow 的链条是**由外向内**打的，
/// 最里面那层才是真正的原因（「强迫场覆盖不到」而不是「阶段 colm 失败」）。
fn failure_reason(err: &[String]) -> Option<String> {
    let tail: Vec<&str> = err.iter().rev().take(4).map(String::as_str).rev().collect();
    let s = tail.join(" / ");
    (!s.trim().is_empty())
        .then(|| format!("内核失败原因（原文） / Kernel failure reason (original): {s}"))
}

/// 读子进程的 stdout，边读边发事件，返回读完之后的统计与日志缓冲区。
///
/// **单算例与批量共用这一份。** 复制一份的话，「阶段标记要不要丢进日志窗」
/// 这类判断会在两处各写一次，然后慢慢分叉 —— 而两处的差异只会在
/// 「批量跑时日志不对」这种最难查的形式下暴露。
fn pump(
    app: &tauri::AppHandle,
    run_id: &str,
    case: &str,
    out: std::process::ChildStdout,
) -> std::thread::JoinHandle<(usize, usize, VecDeque<String>)> {
    let h = app.clone();
    let run_id = run_id.to_string();
    let case_id = case.to_string();
    let total_steps = crate::config::read_timing(vec![case_id.clone()])
        .map(|t| t.total_steps)
        .unwrap_or(0);
    std::thread::spawn(move || {
        let (events, received) = std::sync::mpsc::channel::<PumpEvent>();
        let emitter = {
            let (h, run_id, case_id) = (h.clone(), run_id.clone(), case_id.clone());
            std::thread::spawn(move || {
                batch_pump_events(received, EMIT_INTERVAL, |event| match event {
                    PumpEvent::Lines(lines) => {
                        let _ = h.emit(
                            "run://lines",
                            Lines {
                                run_id: run_id.clone(),
                                case: case_id.clone(),
                                lines,
                            },
                        );
                    }
                    PumpEvent::Stage(stage, state) => {
                        let _ = h.emit(
                            "run://stage",
                            StageMark {
                                run_id: run_id.clone(),
                                case: case_id.clone(),
                                stage,
                                state,
                            },
                        );
                    }
                    PumpEvent::Progress(progress) => {
                        let _ = h.emit("run://progress", progress);
                    }
                    PumpEvent::Line(_) => {}
                })
            })
        };
        let (mut total, mut dropped) = (0usize, 0usize);
        let mut last_progress = Instant::now() - EMIT_INTERVAL;
        let mut buf: VecDeque<String> = VecDeque::with_capacity(LOG_CAPACITY);
        // 当前在哪一段。各阶段串行，所以一个变量就够。
        let mut stage = String::from("mksrfdata");
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            total += 1;
            // 阶段标记先认：它不进日志窗，也不该被当成噪声丢掉。
            if let Some((name, state)) = parse_stage(&line) {
                dropped += 1;
                // 日志窗里给每段一个醒目的标题。
                if state == "begin" {
                    let heading = stage_heading(&name);
                    if buf.len() == LOG_CAPACITY {
                        buf.pop_front();
                    }
                    buf.push_back(heading.clone());
                    let _ = events.send(PumpEvent::Line(heading));
                }
                stage = name.clone();
                let _ = events.send(PumpEvent::Stage(name, state));
                continue;
            }
            if is_rangecheck_noise(&line) {
                dropped += 1;
                continue;
            }
            // 空行不承载信息，却占掉环形缓冲区一半的容量（实测 2644/5330）。
            if line.trim().is_empty() {
                dropped += 1;
                continue;
            }
            if let Some(s) = parse_progress(&line) {
                if last_progress.elapsed() >= EMIT_INTERVAL {
                    last_progress = Instant::now();
                    let _ = events.send(PumpEvent::Progress(Progress {
                        run_id: run_id.clone(),
                        case: case_id.clone(),
                        stage: stage.clone(),
                        step: s.step,
                        total_steps,
                        date: s.date,
                        spinup: s.spinup,
                    }));
                }
                continue;
            }
            if buf.len() == LOG_CAPACITY {
                buf.pop_front();
            }
            buf.push_back(line.clone());
            let _ = events.send(PumpEvent::Line(line));
        }
        // Everything read is emitted before the caller reports completion.
        drop(events);
        let _ = emitter.join();
        (total, dropped, buf)
    })
}

/// What the stdout reader hands to the emitter, in output order.
enum PumpEvent {
    Line(String),
    Lines(Vec<String>),
    Stage(String, String),
    Progress(Progress),
}

/// Batch log lines into at most one event per `interval` (the header's rate bound) without
/// holding a line back for more than `interval`, even when the program then stays quiet for
/// minutes. Pending lines are flushed before a stage mark or progress event to keep order.
fn batch_pump_events(
    received: std::sync::mpsc::Receiver<PumpEvent>,
    interval: Duration,
    mut emit: impl FnMut(PumpEvent),
) {
    use std::sync::mpsc::RecvTimeoutError;
    let mut pending = Vec::new();
    let mut deadline: Option<Instant> = None;
    let flush = |pending: &mut Vec<String>, emit: &mut dyn FnMut(PumpEvent)| {
        if !pending.is_empty() {
            emit(PumpEvent::Lines(std::mem::take(pending)));
        }
    };
    loop {
        let next = match deadline {
            Some(at) => received.recv_timeout(at.saturating_duration_since(Instant::now())),
            None => received.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match next {
            Ok(PumpEvent::Line(line)) => {
                pending.push(line);
                deadline.get_or_insert_with(|| Instant::now() + interval);
            }
            Ok(PumpEvent::Lines(lines)) => {
                pending.extend(lines);
                deadline.get_or_insert_with(|| Instant::now() + interval);
            }
            Ok(other) => {
                flush(&mut pending, &mut emit);
                deadline = None;
                emit(other);
            }
            Err(RecvTimeoutError::Timeout) => {
                flush(&mut pending, &mut emit);
                deadline = None;
            }
            Err(RecvTimeoutError::Disconnected) => {
                flush(&mut pending, &mut emit);
                return;
            }
        }
    }
}

/// 同时最多跑几个算例。
///
fn batch_width(requested: usize, available: usize, ranks_per_case: usize) -> usize {
    requested.clamp(1, (available / ranks_per_case.max(1)).max(1))
}

// Stages run sequentially, so reserve their largest CPU demand.
fn batch_cpu_budget(
    stage: Option<&str>,
    engine: Option<&str>,
    preprocessors: Option<&str>,
    mpi_ranks: usize,
    threads: Option<usize>,
) -> usize {
    let model = stage.is_none() || stage == Some("colm");
    let preprocessing = stage != Some("colm");
    let rust = (model && engine.unwrap_or("rust") == "rust")
        || (preprocessing && preprocessors.unwrap_or("rust") == "rust");
    let fortran =
        (model && engine == Some("fortran")) || (preprocessing && preprocessors == Some("fortran"));
    let rust_threads = if rust { threads.unwrap_or(1) } else { 1 };
    rust_threads.max(if fortran { mpi_ranks } else { 1 })
}

/// 批量里每个算例给 Rust 引擎的线程数（`RAYON_NUM_THREADS`）：同时跑的算例平分 CPU 核。
///
/// `colm-rs` 默认取全部逻辑核；同时跑 `width` 个算例时不限的话，每个都开满核，
/// 线程数是核数的 `width` 倍，互相抢 CPU。单算例运行不设，仍用全部核。
fn threads_per_case(available: usize, width: usize) -> usize {
    (available / width.max(1)).max(1)
}

fn grid_dimensions(dlon: f64, dlat: f64) -> Result<(usize, usize), String> {
    if !dlon.is_finite() || !dlat.is_finite() || dlon <= 0.0 || dlat <= 0.0 {
        return Err("dlon and dlat must be positive finite numbers".into());
    }
    let (nlon, nlat) = (360.0 / dlon, 180.0 / dlat);
    if (nlon - nlon.round()).abs() > 1e-9 || (nlat - nlat.round()).abs() > 1e-9 {
        return Err("dlon and dlat must divide the global 360° × 180° grid".into());
    }
    if nlon > usize::MAX as f64 || nlat > usize::MAX as f64 {
        return Err("grid dimensions exceed this platform's address space".into());
    }
    let dimensions = (nlon.round() as usize, nlat.round() as usize);
    let cells = dimensions
        .0
        .checked_mul(dimensions.1)
        .ok_or_else(|| "grid cell count overflows this platform".to_string())?;
    i64::try_from(cells).map_err(|_| "grid element identity exceeds int64".to_string())?;
    Ok(dimensions)
}

#[derive(Debug, Serialize)]
pub struct BatchSummary {
    total: usize,
    succeeded: usize,
    failed: usize,
}

/// 用固定数量的工作线程跑一批算例，始终把空出来的 CPU 核补上。
///
/// 一个算例失败**不中止整批**：90 个站点里有一个跑不通，其余 89 个仍要跑完。
/// 失败信息随那个算例自己的 `run://done`（`code != 0`）到达。
#[tauri::command]
// Tauri exposes these as named IPC arguments; wrapping them would only move the
// same fields into a second frontend/backend shape.
#[allow(clippy::too_many_arguments)]
pub async fn run_batch(
    app: tauri::AppHandle,
    processes: tauri::State<'_, RunProcesses>,
    run_id: String,
    cases: Vec<String>,
    kernel: String,
    max_concurrent: usize,
    force: bool,
    stage: Option<String>,
    mpi_ranks: usize,
    engine: Option<String>,
    threads: Option<usize>,
    model_version: Option<String>,
    model_revision: Option<colm_model::VersionRef>,
    preprocessors: Option<String>,
    record_input_fingerprints: Option<bool>,
) -> Result<BatchSummary, String> {
    validate_run_id(&run_id)?;
    let processes = processes.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        run_batch_blocking(
            app,
            processes,
            run_id,
            cases,
            kernel,
            max_concurrent,
            force,
            stage,
            mpi_ranks,
            engine,
            threads,
            model_version,
            model_revision,
            preprocessors,
            record_input_fingerprints,
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

// Mirrors the command's named arguments; a wrapper would only duplicate them.
#[allow(clippy::too_many_arguments)]
fn run_batch_blocking(
    app: tauri::AppHandle,
    processes: RunProcesses,
    run_id: String,
    cases: Vec<String>,
    kernel: String,
    max_concurrent: usize,
    force: bool,
    stage: Option<String>,
    mpi_ranks: usize,
    engine: Option<String>,
    threads: Option<usize>,
    model_version: Option<String>,
    model_revision: Option<colm_model::VersionRef>,
    preprocessors: Option<String>,
    record_input_fingerprints: Option<bool>,
) -> Result<BatchSummary, String> {
    validate_run_stage(stage.as_deref())?;
    validate_engine(engine.as_deref())?;
    validate_model_version(model_version.as_deref())?;
    if mpi_ranks == 0 || mpi_ranks > 4096 {
        return Err("MPI 进程数须为 1–4096 / mpiRanks must be between 1 and 4096".into());
    }
    if threads.is_some_and(|threads| threads == 0 || threads > 4096) {
        return Err("线程数须为 1–4096 / threads must be between 1 and 4096".into());
    }
    let available = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    // 显式界面设置优先，批量调度预算必须与子进程实际收到的值一致。
    let threads = effective_threads(
        threads,
        std::env::var_os("RAYON_NUM_THREADS").as_deref(),
        available,
    );
    let total = cases.len();
    processes.prepare(&cases)?;
    let per_case = batch_cpu_budget(
        stage.as_deref(),
        engine.as_deref(),
        preprocessors.as_deref(),
        mpi_ranks,
        threads,
    );
    let width = batch_width(max_concurrent, available, per_case).min(total.max(1));
    let threads = threads.unwrap_or_else(|| threads_per_case(available, width));
    let queue = Arc::new(Mutex::new(VecDeque::from(cases)));
    let succeeded = Arc::new(AtomicUsize::new(0));
    let mut workers = Vec::with_capacity(width);
    for _ in 0..width {
        let version = model_version.clone();
        let revision = model_revision.clone();
        let preprocessors = preprocessors.clone();
        let (a, r, k, q, ok, requested_stage, p, e) = (
            app.clone(),
            run_id.clone(),
            kernel.clone(),
            Arc::clone(&queue),
            Arc::clone(&succeeded),
            stage.clone(),
            processes.clone(),
            engine.clone(),
        );
        workers.push(std::thread::spawn(move || loop {
            // 一个 worker 的 panic 不该把队列锁永久毒死；恢复锁后其余站点
            // 仍能继续排队运行。
            let case = q
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .pop_front();
            let Some(case) = case else { break };
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run_one(
                    &a,
                    &p,
                    &r,
                    &case,
                    &k,
                    force,
                    requested_stage.as_deref(),
                    mpi_ranks,
                    e.as_deref(),
                    Some(threads),
                    version.as_deref(),
                    revision.as_ref(),
                    preprocessors.as_deref(),
                    record_input_fingerprints,
                )
            }));
            match outcome {
                Ok(Ok(0)) => {
                    ok.fetch_add(1, Ordering::Relaxed);
                }
                Ok(Ok(_)) => {}
                Ok(Err(error)) => {
                    // 子进程连启动都失败时没有 stdout 可供 pump 发 done；这里补齐，
                    // 否则这个站点会永久停在“待运行”。
                    let _ = a.emit(
                        "run://done",
                        Done {
                            run_id: r.clone(),
                            case,
                            requested_stage: requested_stage.clone(),
                            code: -1,
                            total: 0,
                            dropped: 0,
                            reason: Some(error),
                            cancelled: false,
                        },
                    );
                }
                Err(_) => {
                    let _ = p.cancel(Some(vec![case.clone()]));
                    let _ = p.forget(&case);
                    // catch_unwind 保证这一站即使触发内部 panic，也会收到终态，
                    // UI 不会永远把它留在“运行中”，worker 还可继续取下一站。
                    let _ = a.emit(
                        "run://done",
                        Done {
                            run_id: r.clone(),
                            case,
                            requested_stage: requested_stage.clone(),
                            code: -1,
                            total: 0,
                            dropped: 0,
                            reason: Some("运行线程异常退出".into()),
                            cancelled: false,
                        },
                    );
                }
            }
        }));
    }
    for worker in workers {
        let _ = worker.join(); // 单个 worker 异常不能让其余 worker 停下
    }
    let succeeded = succeeded.load(Ordering::Relaxed);
    Ok(BatchSummary {
        total,
        succeeded,
        failed: total.saturating_sub(succeeded),
    })
}

#[allow(clippy::too_many_arguments)]
fn run_case_blocking(
    app: tauri::AppHandle,
    processes: RunProcesses,
    run_id: String,
    case: String,
    kernel: String,
    force: bool,
    stage: Option<String>,
    mpi_ranks: usize,
    engine: Option<String>,
    threads: Option<usize>,
    model_version: Option<String>,
    model_revision: Option<colm_model::VersionRef>,
    preprocessors: Option<String>,
    record_input_fingerprints: Option<bool>,
) -> Result<i32, String> {
    if threads.is_some_and(|threads| threads == 0 || threads > 4096) {
        return Err("线程数须为 1–4096 / threads must be between 1 and 4096".into());
    }
    processes.prepare(std::slice::from_ref(&case))?;
    run_one(
        &app,
        &processes,
        &run_id,
        &case,
        &kernel,
        force,
        stage.as_deref(),
        mpi_ranks,
        engine.as_deref(),
        threads,
        model_version.as_deref(),
        model_revision.as_ref(),
        preprocessors.as_deref(),
        record_input_fingerprints,
    )
}

/// 启动前的一步：失败就放掉 `prepare` 留下的登记。原来核对算例身份（`server_case_args`）放在这之外，
/// 算例的 `.colm-desktop.json` 坏了就早退、登记一直留着：这个算例（批量时整批）在本次会话里永远
/// "already running"，删历史、整理模型也一起被拒（GUI 审查 2026-10-22，B01）。
fn released_on_error<T>(
    processes: &RunProcesses,
    case: &str,
    step: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    step().inspect_err(|_| {
        let _ = processes.forget(case);
    })
}

fn effective_threads(
    explicit: Option<usize>,
    inherited: Option<&OsStr>,
    available: usize,
) -> Option<usize> {
    explicit.or_else(|| {
        inherited.map(|value| {
            value
                .to_str()
                .and_then(|value| value.parse::<usize>().ok())
                .filter(|value| *value > 0)
                .unwrap_or(available)
        })
    })
}

fn configure_run_threads(command: &mut std::process::Command, threads: Option<usize>) {
    if let Some(threads) = threads {
        command.env("RAYON_NUM_THREADS", threads.to_string());
    }
}

fn execution_environment(command: &std::process::Command) -> serde_json::Value {
    let mut environment = serde_json::Map::new();
    for key in ["RAYON_NUM_THREADS", "COLM_MPIEXEC", "COLM_MPIEXEC_ARGS"] {
        let value = command
            .get_envs()
            .find(|(name, _)| *name == OsStr::new(key))
            .map(|(_, value)| value.map(|value| value.to_string_lossy().into_owned()))
            .unwrap_or_else(|| {
                std::env::var_os(key).map(|value| value.to_string_lossy().into_owned())
            });
        environment.insert(key.into(), serde_json::json!(value));
    }
    serde_json::Value::Object(environment)
}

fn run_history_status(result: &Result<(i32, bool), String>) -> &'static str {
    match result {
        Ok((_, true)) => "cancelled",
        Ok((0, false)) => "succeeded",
        _ => "failed",
    }
}

/// `run_case` 里除去日志缓冲区那部分的逻辑，批量与单算例共用。
#[allow(clippy::too_many_arguments)]
fn run_one(
    app: &tauri::AppHandle,
    processes: &RunProcesses,
    run_id: &str,
    case: &str,
    kernel: &str,
    force: bool,
    stage: Option<&str>,
    mpi_ranks: usize,
    engine: Option<&str>,
    threads: Option<usize>,
    model_version: Option<&str>,
    model_revision: Option<&colm_model::VersionRef>,
    preprocessors: Option<&str>,
    record_input_fingerprints: Option<bool>,
) -> Result<i32, String> {
    let cli = resolve_cli();
    let mut cmd = sidecar_command(&cli);
    // 显式设置覆盖继承环境；未指定时仍继承用户环境。
    configure_run_threads(&mut cmd, threads);
    let (mut args, event) = released_on_error(processes, case, || {
        crate::remote::server_case_args(case, "")?;
        let mut args = run_args(case, kernel, force, stage, mpi_ranks, engine, model_version)?;
        add_input_fingerprints(&mut args, record_input_fingerprints);
        crate::model::options(&mut args, model_revision)?;
        add_preprocessors(&mut args, preprocessors)?;
        let event = crate::history::command_start_for_execution(
            &args,
            Some(run_id),
            Some(execution_environment(&cmd)),
        )?;
        Ok((args, event))
    })?;
    if let Some(event) = &event {
        args.extend(["--operation-id".into(), event.operation_id.clone()]);
    }
    let result = (|| {
        if processes.take_cancelled(case)? {
            let _ = app.emit(
                "run://done",
                Done {
                    run_id: run_id.to_string(),
                    case: case.to_string(),
                    requested_stage: stage.map(str::to_string),
                    code: -1,
                    total: 0,
                    dropped: 0,
                    reason: Some("运行已取消".into()),
                    cancelled: true,
                },
            );
            return Ok((-1, true));
        }
        let mut child = colm_kernel::run::top_level_sidecar(&mut cmd)
            .args(args)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| {
                let _ = processes.forget(case);
                format!("cannot start {}: {e}", cli.display())
            })?;
        remember_process(processes, case, &mut child)?;
        if let Some(event) = &event {
            crate::live_runs::bind_operation(child.id(), &event.operation_id);
        }
        let (out, err_pipe) = take_process_pipes(&mut child, processes, case)?;
        let _ = app.emit(
            "run://started",
            serde_json::json!({ "run_id": run_id, "case": case, "source_case":case,"operation_id":event.as_ref().map(|event|&event.operation_id), "execution_environment": execution_environment(&cmd) }),
        );
        let reader = pump(app, run_id, case, out);
        let error_app = app.clone();
        let error_run_id = run_id.to_string();
        let error_case = case.to_string();
        let errs = std::thread::spawn(move || {
            read_stderr_lines(BufReader::new(err_pipe), |line| {
                let _ = error_app.emit(
                    "run://lines",
                    Lines {
                        run_id: error_run_id.clone(),
                        case: error_case.clone(),
                        lines: vec![line.to_string()],
                    },
                );
            })
        });
        let (status, cancelled) = wait_process(&mut child, processes, case)?;
        let (total, dropped, _) = reader.join().map_err(|_| "reader thread panicked")?;
        let err = errs.join().map_err(|_| "stderr thread panicked")?;
        let code = status.code().unwrap_or(-1);
        let _ = app.emit(
            "run://done",
            Done {
                run_id: run_id.to_string(),
                case: case.to_string(),
                requested_stage: stage.map(str::to_string),
                code,
                total,
                dropped,
                reason: if cancelled {
                    Some("运行已取消".into())
                } else {
                    (code != 0).then(|| failure_reason(&err)).flatten()
                },
                cancelled,
            },
        );
        Ok((code, cancelled))
    })();
    let status = run_history_status(&result);
    let result = result.map(|(code, _)| code);
    let code = result.as_ref().ok().copied();
    match (
        crate::history::command_finish(event.as_ref(), result, status),
        code,
    ) {
        // 运行已经结束、终态也发过了，只是台账没写进去：照实报运行结果，台账的问题记进这个算例的日志。
        // 原来把它当成运行失败返回，批量 worker 再补一条 code -1 的终态，同一站点两条相反的结果
        //（GUI 审查 2026-10-22，B09）。
        (Err(error), Some(code)) => {
            let _ = app.emit(
                "run://lines",
                Lines {
                    run_id: run_id.to_string(),
                    case: case.to_string(),
                    lines: vec![format!(
                        "运行已结束（退出码 {code}），但历史记录没能写入：{error}"
                    )],
                },
            );
            Ok(code)
        }
        (finished, _) => finished,
    }
}

/// 新建一个算例。sidecar 会补齐站点文件、生成强迫场与算例 namelist。
///
/// 经纬度、地类、时间步长、默认窗口都由 `colm-cli new` 从文件里读出来 ——
/// 界面上只需要问「选哪个站」「叫什么名字」，以及可选的窗口收窄。
#[tauri::command]
// **参数多是因为它就是 `colm-cli new` 的命令行**，不是可以随手打包的
// 内部函数签名。打成一个结构体会让前端的 `invoke` 从「一组具名参数」
// 变成「一个嵌套对象」，而 `xtask check-gui` 正是逐个比对参数名的 ——
// 那层静态检查比这条 lint 值钱。
#[allow(clippy::too_many_arguments)]
pub async fn new_case(
    creations: tauri::State<'_, CaseCreations>,
    site: String,
    out: String,
    name: Option<String>,
    start: Option<String>,
    end: Option<String>,
    // rawdata 对任何缺少地类、LAI/SAI 或土壤变量的站点都可能需要；runtime
    // 供 URBAN/BGC 等过程读取。两者都由前处理/基本设定按当前契约传入。
    rawdata: Option<String>,
    runtime: Option<String>,
    // 强迫场文件。空就不传 —— `colm-cli new` 会走命名约定（`Sitedata`
    // 的兄弟目录 `Forcing/`），内置数据集正常。只有「用自己的数据」才
    // 需要显式指定：前处理页转出来的产物不在那个位置也不叫那个名字，
    // 而约定失败的方式是**推出原始强迫场并静默用它** —— 用户以为跑的
    // 是自己转换的数据，实际跑的是原始的。
    met: Option<String>,
    // 当前向导选择的运行契约。必须在 `new` 阶段传给 CLI；PFT/PC 字段稍后
    // 才批量写入 case.nml，若不显式传，站点就绪检查只能误按 IGBP 处理。
    mode: Option<String>,
    // 进门向导选出的运行时初值。只在新建时写；已有算例绝不能被启动向导覆盖。
    fields: Vec<crate::config::FieldChange>,
    model_revision: Option<colm_model::VersionRef>,
    engine: Option<String>,
    run_host: Option<String>,
) -> Result<String, String> {
    let run_host = crate::project::validate_run_host(run_host)?;
    let fields = crate::model::creation_fields(fields, model_revision.as_ref())?;
    validate_bgc_runtime(runtime.as_deref(), &fields)?;
    let recorded_mode = mode.clone();
    let case_dir = out.clone();
    // 目录里已经有一个算例（例如名字不同、`list_cases` 里显示成别的名字）：`colm-cli new` 会在它上面
    // 重写 case.nml，把别人的算例改掉。
    if PathBuf::from(&case_dir).join("case.nml").is_file() {
        return Err(format!(
            "{case_dir} 里已经有一个算例，换一个算例名或根目录再建"
        ));
    }
    let creation = CaseCreation::begin(&creations, &case_dir, CASE_CREATION_TIMEOUT)?;
    let result = async {
        creation.validate_destination(false)?;
        let mut args = vec![
            "new".to_string(),
            "--site".into(),
            site.clone(),
            "--out".into(),
            out,
        ];
        for (flag, v) in [
            ("--name", name),
            ("--start", start),
            ("--end", end),
            ("--rawdata", rawdata),
            ("--runtime", runtime),
            ("--met", met),
            ("--mode", mode),
        ] {
            if let Some(v) = v {
                if !v.trim().is_empty() {
                    args.push(flag.into());
                    args.push(v);
                }
            }
        }
        if is_crop_case(&fields) {
            args.push("--crop".into());
            args.push("1".into());
        }
        let output = creation.capture(args).await?;
        creation.check()?;
        // 记下所选计算核心与站点；同目录约定下的观测文件作为结果页的默认对照。
        let mut record = crate::project::CaseRecord {
            mode: recorded_mode,
            run_host,
            engine,
            site: Some(site.clone()),
            ..Default::default()
        };
        record.obs_file =
            crate::project::case_default_observation(std::path::Path::new(&case_dir), &record)
                .or_else(|| {
                    crate::project::sibling(std::path::Path::new(&site), "Observation", 1)
                        .map(|p| p.display().to_string())
                });
        crate::project::record_case(&case_dir, &record)?;
        crate::config::apply_fields(&case_dir, &fields)?;
        creation.check()?;
        crate::model::bind_new_case(&case_dir, model_revision, &creation, &fields).await?;
        Ok(output)
    }
    .await;
    creation.finish(result)
}

struct SpatialCaseRequest {
    domain: String,
    grid_kind: String,
    shapefile: Option<String>,
    west: Option<f64>,
    east: Option<f64>,
    south: Option<f64>,
    north: Option<f64>,
    dlon: Option<f64>,
    dlat: Option<f64>,
    mesh_file: Option<String>,
    catchment_file: Option<String>,
    out: String,
    name: String,
    /// 已有的 forcing namelist；与 `forcing_dataset` 二选一。
    forcing: Option<String>,
    /// 标准网格强迫数据集名（`colm_case::forcing_templates`）与本机数据目录：建例时写出 `<case>/forcing.nml`。
    forcing_dataset: Option<String>,
    forcing_dir: Option<String>,
    rawdata: String,
    runtime: String,
    start: String,
    end: String,
    timestep: f64,
    mode: String,
    fields: Vec<crate::config::FieldChange>,
}

/// 可选的标准网格强迫数据集（上游 `run/forcing/*.nml` 模板，站点用的 `POINT` 除外）。
#[tauri::command]
pub fn forcing_datasets() -> Vec<String> {
    colm_case::forcing_templates::forcing_datasets()
        .map(str::to_owned)
        .collect()
}

/// 重定向算例的输出目录至外部自定义路径（通过软链接连接 `<case>/out`）。
#[tauri::command]
pub async fn redirect_output_dir(
    case_dir: String,
    target_dir: String,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let case_path = PathBuf::from(case_dir);
        let target_path = PathBuf::from(target_dir);
        with_case_writes(&[&case_path, &target_path], || {
            redirect_case_output(&case_path, &target_path)
        })
    })
    .await
    .map_err(|error| error.to_string())?
}

fn redirect_case_output(
    case_path: &std::path::Path,
    target_path: &std::path::Path,
) -> Result<serde_json::Value, String> {
    let out_link = case_path.join("out");
    if !target_path.is_absolute() || target_path.starts_with(&out_link) {
        return Err("输出目录必须为独立的绝对路径".into());
    }

    let out_canonical = out_link.canonicalize().unwrap_or_else(|_| out_link.clone());
    let target_canonical = target_path
        .canonicalize()
        .unwrap_or_else(|_| target_path.to_path_buf());
    if out_canonical == target_canonical {
        return Ok(serde_json::json!({
            "out": out_link.display().to_string(),
            "target": target_path.display().to_string(),
        }));
    }

    std::fs::create_dir_all(target_path).map_err(|e| {
        format!(
            "无法创建输出目录 {}：{e} / cannot create output folder {}: {e}",
            target_path.display(),
            target_path.display()
        )
    })?;

    // Create the replacement first. In particular Windows may deny symlink
    // creation without Developer Mode. Never remove a working link in that case.
    let staged = case_path.join(format!(".out-link-{}", std::process::id()));
    #[cfg(unix)]
    std::os::unix::fs::symlink(target_path, &staged)
        .map_err(|e| format!("无法创建输出目录链接 {}: {e}", target_path.display()))?;
    #[cfg(windows)]
    if let Err(error) = std::os::windows::fs::symlink_dir(target_path, &staged) {
        if error.raw_os_error() != Some(1314) {
            return Err(error.to_string());
        }
        // A local NTFS junction does not require the symlink privilege. Keep both
        // paths outside the command text, including spaces and quotes.
        let status = sidecar_command("powershell.exe")
            .args(["-NoProfile","-NonInteractive","-Command","$ErrorActionPreference='Stop'; New-Item -ItemType Junction -Path $env:COLM_LINK -Target $env:COLM_TARGET | Out-Null"])
            .env("COLM_LINK",&staged).env("COLM_TARGET",target_path)
            .output().map_err(|e|e.to_string())?;
        if !status.status.success() {
            return Err(format!("无法创建输出目录链接，请检查 Windows 开发人员模式或符号链接权限 / Check Windows Developer Mode or symlink privileges: {error}"));
        }
    }
    let publish = (|| -> Result<(), String> {
        if !out_link.is_symlink() && out_link.is_dir() {
            std::fs::remove_dir(&out_link).map_err(|e| {
                format!("默认输出目录非空或不可写 / output folder not empty or not writable: {e}")
            })?;
        } else if !out_link.is_symlink() && out_link.exists() {
            return Err("输出路径已经存在且不是目录".into());
        }
        #[cfg(windows)]
        if out_link.is_symlink() {
            std::fs::remove_dir(&out_link).map_err(|e| e.to_string())?;
        }
        std::fs::rename(&staged, &out_link).map_err(|e| e.to_string())
    })();
    if let Err(error) = publish {
        #[cfg(unix)]
        let _ = std::fs::remove_file(&staged);
        #[cfg(windows)]
        let _ = std::fs::remove_dir(&staged);
        return Err(error);
    }
    Ok(serde_json::json!({
        "out": out_link.display().to_string(),
        "target": target_path.display().to_string(),
    }))
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn new_spatial_case(
    creations: tauri::State<'_, CaseCreations>,
    domain: String,
    grid_kind: String,
    shapefile: Option<String>,
    west: Option<f64>,
    east: Option<f64>,
    south: Option<f64>,
    north: Option<f64>,
    dlon: Option<f64>,
    dlat: Option<f64>,
    mesh_file: Option<String>,
    catchment_file: Option<String>,
    out: String,
    name: String,
    forcing: Option<String>,
    forcing_dataset: Option<String>,
    forcing_dir: Option<String>,
    rawdata: String,
    runtime: String,
    start: String,
    end: String,
    timestep: f64,
    mode: String,
    fields: Vec<crate::config::FieldChange>,
    model_revision: Option<colm_model::VersionRef>,
    engine: Option<String>,
    run_host: Option<String>,
) -> Result<String, String> {
    let run_host = crate::project::validate_run_host(run_host)?;
    let mut fields = crate::model::creation_fields(fields, model_revision.as_ref())?;
    preserve_generated_forcing(forcing_dataset.as_deref(), &mut fields);
    let request = SpatialCaseRequest {
        domain,
        grid_kind,
        shapefile,
        west,
        east,
        south,
        north,
        dlon,
        dlat,
        mesh_file,
        catchment_file,
        out,
        name,
        forcing,
        forcing_dataset,
        forcing_dir,
        rawdata,
        runtime,
        start,
        end,
        timestep,
        mode,
        fields,
    };
    validate_bgc_runtime(Some(&request.runtime), &request.fields)?;
    if !matches!(request.domain.as_str(), "watershed" | "region" | "global") {
        return Err("domain 只能是 watershed、region 或 global / domain must be watershed, region, or global".into());
    }
    if !matches!(
        request.grid_kind.as_str(),
        "latlon" | "unstructured" | "catchment"
    ) {
        return Err("gridKind 只能是 latlon、unstructured 或 catchment / gridKind must be latlon, unstructured, or catchment".into());
    }
    let case_dir = PathBuf::from(&request.out);
    if case_dir.exists() {
        return Err(format!(
            "算例目录已存在，换一个算例名或根目录再建 / case directory already exists; choose a new case name: {}",
            case_dir.display()
        ));
    }
    let creation = CaseCreation::begin(&creations, &request.out, CASE_CREATION_TIMEOUT)?;
    let result = async {
        creation.validate_destination(true)?;
        std::fs::create_dir_all(&case_dir).map_err(|e| {
            format!(
                "无法创建 {}：{e} / cannot create {}: {e}",
                case_dir.display(),
                case_dir.display()
            )
        })?;
        let cleanup = |error: String| creation.failure(error);
        let existing_mesh =
            existing_unstructured_mesh(&request.grid_kind, request.mesh_file.clone())
                .map_err(cleanup)?;
        let mesh = if let Some(mesh) = existing_mesh {
            mesh
        } else if request.grid_kind == "catchment" {
            request
                .catchment_file
                .clone()
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| cleanup("catchmentFile is required".into()))?
        } else {
            let dlon = request
                .dlon
                .ok_or_else(|| cleanup("dlon is required".into()))?;
            let dlat = request
                .dlat
                .ok_or_else(|| cleanup("dlat is required".into()))?;
            let (nlon, nlat) = grid_dimensions(dlon, dlat).map_err(cleanup)?;
            let mesh = case_dir.join("mesh.nc").to_string_lossy().into_owned();
            let mut args = vec![
                "mesh-new".into(),
                "--out".into(),
                mesh.clone(),
                "--grid-kind".into(),
                request.grid_kind.clone(),
                "--nlon".into(),
                nlon.to_string(),
                "--nlat".into(),
                nlat.to_string(),
            ];
            // 不传非海洋 mask：`DEF_LANDONLY`（缺省开）已按 RawData 的地表覆盖剔除海洋，上游的
            // `MOD_MeshFilter` 也是可选的。`colm-cli mesh-new --non-ocean-mask` 留给命令行的高级用法。
            match request.domain.as_str() {
                "watershed" => {
                    let shp = request
                        .shapefile
                        .clone()
                        .filter(|value| !value.trim().is_empty())
                        .ok_or_else(|| cleanup("shapefile is required".into()))?;
                    args.extend(["--shp".into(), shp]);
                }
                "region" => {
                    for (flag, value) in [
                        ("--west", request.west),
                        ("--east", request.east),
                        ("--south", request.south),
                        ("--north", request.north),
                    ] {
                        args.extend([
                            flag.into(),
                            value
                                .ok_or_else(|| cleanup(format!("{flag} is required")))?
                                .to_string(),
                        ]);
                    }
                }
                "global" => {}
                _ => unreachable!(),
            }
            creation.capture(args).await.map_err(cleanup)?;
            mesh
        };
        let manifest = case_dir
            .join("spatial-input.manifest.json")
            .to_string_lossy()
            .into_owned();
        creation
            .capture(vec![
                "spatial-preflight".into(),
                "--grid-kind".into(),
                request.grid_kind.clone(),
                "--input".into(),
                mesh.clone(),
                "--out".into(),
                manifest,
            ])
            .await
            .map_err(cleanup)?;
        // 强迫场：选了标准数据集就按模板写出 `<case>/forcing.nml`；否则用用户给的 namelist。
        let forcing = match request
            .forcing_dataset
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            Some(dataset) => {
                let dir = request
                    .forcing_dir
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| cleanup("forcingDir is required with forcingDataset".into()))?;
                if !std::path::Path::new(dir).is_absolute() || !std::path::Path::new(dir).is_dir() {
                    return Err(cleanup(format!(
                        "choose an existing absolute forcing data directory: {dir}"
                    )));
                }
                let text = colm_case::forcing_templates::render_forcing_namelist(dataset, dir)
                    .map_err(|e| cleanup(format!("{e:#}")))?;
                let path = case_dir.join("forcing.nml");
                std::fs::write(&path, text)
                    .map_err(|e| cleanup(format!("cannot write {}: {e}", path.display())))?;
                path.to_string_lossy().into_owned()
            }
            None => request
                .forcing
                .clone()
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| {
                    cleanup("choose a forcing dataset or an existing forcing namelist".into())
                })?,
        };
        let recorded = crate::project::CaseRecord {
            mode: Some(request.mode.clone()),
            run_host,
            domain: Some(request.domain.clone()),
            shapefile: request.shapefile.clone(),
            engine,
            ..Default::default()
        };
        let mut args = vec![
            "spatial-new".into(),
            "--grid-kind".into(),
            request.grid_kind.clone(),
            "--mesh".into(),
            mesh,
            "--out".into(),
            request.out.clone(),
            "--name".into(),
            request.name,
            "--forcing".into(),
            forcing,
            "--rawdata".into(),
            request.rawdata,
            "--runtime".into(),
            request.runtime,
            "--start".into(),
            request.start,
            "--end".into(),
            request.end,
            "--timestep".into(),
            request.timestep.to_string(),
            "--mode".into(),
            request.mode,
        ];
        if request.grid_kind == "latlon" {
            args.extend([
                "--dlon".into(),
                request.dlon.expect("validated above").to_string(),
                "--dlat".into(),
                request.dlat.expect("validated above").to_string(),
            ]);
        }
        let output = creation.capture(args).await.map_err(cleanup)?;
        crate::project::record_case(&request.out, &recorded)?;
        crate::config::apply_fields(&request.out, &request.fields).map_err(cleanup)?;
        creation.check()?;
        crate::model::bind_new_case(&request.out, model_revision, &creation, &request.fields)
            .await?;
        Ok(output)
    }
    .await;
    creation.finish(result)
}

fn existing_unstructured_mesh(
    grid_kind: &str,
    mesh_file: Option<String>,
) -> Result<Option<String>, String> {
    let mesh_file = mesh_file.filter(|value| !value.trim().is_empty());
    match (grid_kind, mesh_file) {
        ("unstructured", Some(mesh)) => Ok(Some(mesh)),
        ("unstructured", None) => Err("meshFile is required for an unstructured grid".into()),
        (_, Some(_)) => Err("已有 mesh NetCDF 目前仅支持非结构网格".into()),
        (_, None) => Ok(None),
    }
}

pub(crate) fn is_crop_case(fields: &[crate::config::FieldChange]) -> bool {
    let assignments = fields
        .iter()
        .filter(|field| {
            [
                "DEF_USE_CROP",
                "DEF_USE_IRRIGATION",
                "DEF_TUNING_CROP_PLANTING_DAY",
            ]
            .iter()
            .any(|name| field.path.eq_ignore_ascii_case(name))
        })
        .map(|field| format!("{} = {}", field.path, field.value))
        .collect::<Vec<_>>()
        .join("\n");
    colm_namelist::parse(&format!("&nl_colm\n{assignments}\n/\n"))
        .is_ok_and(|doc| colm_case::crop_enabled(&doc))
}

fn validate_bgc_runtime(
    runtime: Option<&str>,
    fields: &[crate::config::FieldChange],
) -> Result<(), String> {
    let field = |name: &str| {
        fields
            .iter()
            .rev()
            .find(|field| field.path == name)
            .map(|field| field.value.trim())
    };
    let logical = |name: &str, default| {
        field(name)
            .map(|value| matches!(value.to_ascii_lowercase().as_str(), ".true." | "true" | "t"))
            .unwrap_or(default)
    };
    let integer = |name: &str, default| {
        field(name)
            .and_then(|value| value.parse::<i64>().ok())
            .unwrap_or(default)
    };
    let real = |name: &str, default| {
        field(name)
            .and_then(|value| value.split('_').next())
            .and_then(|value| value.replace(['d', 'D'], "e").parse::<f64>().ok())
            .unwrap_or(default)
    };
    let bgc = logical("DEF_USE_BGC", false);
    if is_crop_case(fields) && !bgc {
        return Err("作物过程需要开启 DEF_USE_BGC / Crop processes require DEF_USE_BGC".into());
    }
    if !bgc {
        return Ok(());
    }
    let root = runtime
        .filter(|path| !path.trim().is_empty())
        .map(PathBuf::from);
    crate::config::validate_bgc_runtime_dir(
        root.as_deref(),
        bgc,
        integer("DEF_NDEP_FREQUENCY", 1),
        logical("DEF_USE_NITRIF", true),
        logical("DEF_USE_FIRE", false),
    )?;
    let root = root.expect("BGC runtime was validated above");
    if is_crop_case(fields) {
        for (name, label) in crate::config::crop_runtime_files(
            real("DEF_TUNING_CROP_PLANTING_DAY", 0.0),
            logical("DEF_USE_FERT", false),
            integer("DEF_FERT_SOURCE", 1),
            logical("DEF_USE_IRRIGATION", false),
            integer("DEF_IRRIGATION_ALLOCATION", 1),
        ) {
            let file = root.join(name);
            if !file.is_file() {
                return Err(format!("{label}运行时目录缺少数据：{}", file.display()));
            }
        }
    }
    Ok(())
}

/// 评估：把模型与观测配对，出指标与配对点。
///
/// 走 sidecar 而不是在这里算 —— 要读两个 NetCDF 文件。
/// 单站点**一次拿全**：指标表、双线图、散点图用同一批配对结果。
/// 多站点排名传 `summary_only`，避免把每站几十万配对点送进 WebView。
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn metrics(
    app: tauri::AppHandle,
    case: String,
    obs: String,
    spinup: usize,
    corrected: bool,
    summary_only: bool,
    pair_vars: Option<Vec<String>>,
    max_points: Option<usize>,
    from: Option<i64>,
    to: Option<i64>,
) -> Result<String, String> {
    let server = crate::remote::evaluation_server(&case, &obs);
    let args = metrics_args(
        case.clone(),
        obs,
        spinup,
        corrected,
        summary_only,
        pair_vars,
        max_points,
        from,
        to,
    );
    // 结果在服务器上就在服务器上算（`obs` 是服务器上的路径），只回传指标与抽样后的配对点：
    // 原来要先把整份 history 取回本机、再把观测文件也弄到本机才能评估（2026-10-22 用户定的）。
    if let Some(host) = server {
        return crate::remote::read_on_server(&app, &host, case, "metrics", flag_pairs(&args[2..]))
            .await;
    }
    capture_async(args).await
}

/// `["--flag", "value", …]` 拆成成对的参数，转给 `remote-read`。
fn flag_pairs(args: &[String]) -> Vec<(&str, String)> {
    args.chunks(2)
        .filter_map(|pair| match pair {
            [flag, value] => Some((flag.as_str(), value.clone())),
            _ => None,
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn metrics_args(
    case: String,
    obs: String,
    spinup: usize,
    corrected: bool,
    summary_only: bool,
    pair_vars: Option<Vec<String>>,
    max_points: Option<usize>,
    from: Option<i64>,
    to: Option<i64>,
) -> Vec<String> {
    let mut args = vec![
        "metrics".to_string(),
        case,
        "--obs".into(),
        obs,
        "--spinup".into(),
        spinup.to_string(),
        "--json".into(),
        "1".into(),
    ];
    // 能量闭合订正。**默认关**：design.md §2.8 的目标值是拿未订正的观测算的，
    // 换默认会让那些数字集体失效。但订正版回答的是另一个问题 ——
    // 实测 AT-Neu：未订正时 Qle 偏差 +19.8 W/m²，订正后是 -1.2。
    if corrected {
        args.push("--corrected".into());
        args.push("1".into());
    }
    if summary_only {
        args.push("--summary-only".into());
        args.push("1".into());
    }
    for pair_var in pair_vars.unwrap_or_default() {
        args.push("--pairs-var".into());
        args.push(pair_var);
    }
    if let Some(max_points) = max_points {
        args.push("--max-points".into());
        args.push(max_points.to_string());
    }
    for (flag, value) in [("--from", from), ("--to", to)] {
        if let Some(value) = value {
            args.push(flag.into());
            args.push(value.to_string());
        }
    }
    args
}

/// 当前算例与观测文件共同支持哪些评估变量。只读首个 history 文件的结构，
/// 不加载长时间序列，供 GUI 在真正计算前展示完整可选清单和缺失原因。
#[tauri::command]
pub async fn evaluation_catalog(
    app: tauri::AppHandle,
    case: String,
    obs: String,
) -> Result<String, String> {
    if let Some(host) = crate::remote::evaluation_server(&case, &obs) {
        return crate::remote::read_on_server(
            &app,
            &host,
            case,
            "evaluation-catalog",
            vec![("--obs", obs)],
        )
        .await;
    }
    capture_async(vec![
        "evaluation-catalog".to_string(),
        case,
        "--obs".into(),
        obs,
    ])
    .await
}

fn evaluation_plan_args(case: String, obs: String, kernel_dir: String) -> Vec<String> {
    vec![
        "evaluation-plan".to_string(),
        case,
        "--obs".into(),
        obs,
        "--kernel".into(),
        kernel_dir,
    ]
}

/// 未运行算例也能预览哪些评估目标可用于不确定性分析/参数调优。
#[tauri::command]
pub async fn evaluation_plan(
    case: String,
    obs: String,
    kernel_dir: String,
) -> Result<String, String> {
    capture_async(evaluation_plan_args(case, obs, kernel_dir)).await
}

/// 取绘图数据。
///
/// 走 sidecar 而不是在这里读 —— 窗口进程不链接 netcdf，
/// 不该为了画一条曲线把整个静态 HDF5 拖进来。
#[tauri::command]
pub async fn series(
    app: tauri::AppHandle,
    case: String,
    vars: String,
    from: Option<i64>,
    to: Option<i64>,
    max_points: Option<usize>,
) -> Result<String, String> {
    if let Some(host) = crate::remote::results_on_server(&case) {
        let mut flags = vec![("--vars", vars)];
        for (flag, value) in [
            ("--from", from.map(|v| v.to_string())),
            ("--to", to.map(|v| v.to_string())),
            ("--max-points", max_points.map(|v| v.to_string())),
        ] {
            if let Some(value) = value {
                flags.push((flag, value));
            }
        }
        return crate::remote::read_on_server(&app, &host, case, "series", flags).await;
    }
    let mut args = vec!["series".to_string(), case, "--vars".into(), vars];
    for (flag, value) in [
        ("--from", from.map(|v| v.to_string())),
        ("--to", to.map(|v| v.to_string())),
        ("--max-points", max_points.map(|v| v.to_string())),
    ] {
        if let Some(value) = value {
            args.push(flag.into());
            args.push(value);
        }
    }
    capture_async(args).await
}

/// 全量能量通量统计与同一数据的绘图样本；窗口进程不读取 NetCDF。
#[tauri::command]
pub async fn energy_summary(
    app: tauri::AppHandle,
    case: String,
    from: Option<i64>,
    to: Option<i64>,
) -> Result<String, String> {
    if let Some(host) = crate::remote::results_on_server(&case) {
        let flags = [("--from", from), ("--to", to)]
            .into_iter()
            .filter_map(|(flag, value)| value.map(|v| (flag, v.to_string())))
            .collect();
        return crate::remote::read_on_server(&app, &host, case, "energy-summary", flags).await;
    }
    let mut args = vec!["energy-summary".to_string(), case];
    for (flag, value) in [("--from", from), ("--to", to)] {
        if let Some(value) = value {
            args.extend([flag.into(), value.to_string()]);
        }
    }
    capture_async(args).await
}

/// 轻量结果索引：变量、单位、维度与时间覆盖。数值仍由 `series` 按需读取。
#[tauri::command]
pub async fn history_catalog(app: tauri::AppHandle, case: String) -> Result<String, String> {
    if let Some(host) = crate::remote::results_on_server(&case) {
        return crate::remote::read_on_server(&app, &host, case, "history-catalog", Vec::new())
            .await;
    }
    capture_async(vec!["history-catalog".to_string(), case]).await
}

/// 格点变量某一时间步的整张图（`colm-cli history-map`）。服务器上的运行照样在服务器上读，只传回这一张图。
#[tauri::command]
pub async fn history_map(
    app: tauri::AppHandle,
    case: String,
    var: String,
    index: usize,
) -> Result<String, String> {
    let flags = vec![("--var", var), ("--index", index.to_string())];
    if let Some(host) = crate::remote::results_on_server(&case) {
        return crate::remote::read_on_server(&app, &host, case, "history-map", flags).await;
    }
    let mut args = vec!["history-map".to_string(), case];
    for (flag, value) in flags {
        args.push(flag.into());
        args.push(value);
    }
    capture_async(args).await
}

#[derive(Serialize)]
pub struct StudyParameterContextRow {
    name: String,
    id: String,
    scope: &'static str,
    scope_instance: crate::config::ParameterScopeInstance,
    catalog_version: u32,
    default: f64,
    default_provider: String,
    label_zh: String,
    label_en: String,
    scale: String,
    review: &'static str,
    min: Option<f64>,
    min_inclusive: Option<bool>,
    max: Option<f64>,
    max_inclusive: Option<bool>,
    sentinel: Option<f64>,
    sentinel_meaning: Option<&'static str>,
}

/// Contextual Study selector rows derived from the same catalog and value
/// readers used by manual editing. Indexed rows are emitted only when every
/// selected case shares that exact LCT class or PFT/PC component.
#[tauri::command]
pub async fn study_parameter_contexts(
    dirs: Vec<String>,
    kernel_dir: String,
    types: Option<Vec<u8>>,
) -> Result<Vec<StudyParameterContextRow>, String> {
    if dirs.is_empty() {
        return Err("没有可配置的算例".into());
    }
    let choices = study_type_choices_for(&dirs, &kernel_dir, false).await?;
    if choices.spatial {
        return spatial_study_rows(&dirs, &kernel_dir, &choices, &types.unwrap_or_default());
    }
    let field_states = crate::config::field_states(dirs.clone(), kernel_dir.clone(), None)?;
    let fields = field_states
        .iter()
        .map(|state| (state.name.to_ascii_lowercase(), state))
        .collect::<HashMap<_, _>>();
    let mut rows = Vec::new();
    for descriptor in colm_case::parameters::all().iter().filter(|descriptor| {
        descriptor.calibration_eligible
            && !descriptor.structural_parameter
            && matches!(
                descriptor.scope,
                colm_case::parameters::ParameterScope::CaseScalar
            )
    }) {
        let Some(state) = fields.get(&descriptor.raw_key.to_ascii_lowercase()) else {
            continue;
        };
        if !matches!(state.mode, crate::config::FieldMode::Editable)
            || state.mixed
            || state.effective_mixed
        {
            continue;
        }
        let Some(default) = state.effective_value.as_deref().and_then(parse_number) else {
            continue;
        };
        rows.push(study_row(
            descriptor,
            "case-scalar",
            crate::config::ParameterScopeInstance {
                kind: "case-scalar".into(),
                scheme: None,
                index: None,
                type_name: None,
                process_file: None,
            },
            default,
        )?);
    }

    let lct = crate::config::land_cover_contexts(dirs.clone(), kernel_dir.clone())?;
    if lct.len() == dirs.len()
        && lct.iter().all(|context| {
            context.scheme == lct[0].scheme && context.class_index == lct[0].class_index
        })
    {
        let context = &lct[0];
        for descriptor in colm_case::parameters::land_cover_descriptors()
            .into_iter()
            .filter(|descriptor| {
                descriptor.calibration_eligible
                    && descriptor
                        .id
                        .split(':')
                        .nth(1)
                        .is_some_and(|scheme| scheme == context.scheme)
            })
        {
            let Some(state) = fields.get(&descriptor.raw_key.to_ascii_lowercase()) else {
                continue;
            };
            if !matches!(state.mode, crate::config::FieldMode::Editable)
                || state.mixed
                || state.default_mixed
                || state.effective_mixed
            {
                continue;
            }
            let Some(default) = state.effective_value.as_deref().and_then(parse_number) else {
                continue;
            };
            rows.push(study_row(
                descriptor,
                "land-cover-class",
                crate::config::ParameterScopeInstance {
                    kind: "land-cover-class".into(),
                    scheme: Some(context.scheme.into()),
                    index: Some(context.class_index),
                    type_name: None,
                    process_file: None,
                },
                default,
            )?);
        }
    }

    let mut common_pfts: Option<HashMap<u8, crate::sitedata::PftComponentReport>> = None;
    for dir in &dirs {
        let components = match crate::sitedata::site_pfts(dir.clone(), kernel_dir.clone()).await {
            Ok(components) => components,
            Err(_) => {
                common_pfts = None;
                break;
            }
        };
        let current = components
            .into_iter()
            .filter(|component| component.pft_type != 0)
            .map(|component| (component.pft_type, component))
            .collect::<HashMap<_, _>>();
        match &mut common_pfts {
            Some(common) => common.retain(|pft, _| current.contains_key(pft)),
            None => common_pfts = Some(current),
        }
    }
    if let Some(common_pfts) = common_pfts {
        let mut pft_types = common_pfts.keys().copied().collect::<Vec<_>>();
        pft_types.sort_unstable();
        for pft_type in pft_types {
            let states =
                crate::config::pft_parameter_states(dirs.clone(), pft_type, kernel_dir.clone())?;
            for state in states
                .into_iter()
                .filter(|state| !state.default_mixed && !state.mixed)
            {
                let scope = if state.scope_kind == "pc-pft" {
                    colm_case::parameters::ParameterScope::PcPftComponent
                } else {
                    colm_case::parameters::ParameterScope::PftType
                };
                let Some(descriptor) = colm_case::parameters::all().iter().find(|descriptor| {
                    descriptor.raw_key.eq_ignore_ascii_case(state.name)
                        && descriptor.scope == scope
                        && descriptor.calibration_eligible
                        && !descriptor.structural_parameter
                }) else {
                    continue;
                };
                let Some(default) = parse_number(&state.effective_value) else {
                    continue;
                };
                let component = &common_pfts[&pft_type];
                rows.push(study_row(
                    descriptor,
                    if state.scope_kind == "pc-pft" {
                        "pc-pft-component"
                    } else {
                        "pft-type"
                    },
                    crate::config::ParameterScopeInstance {
                        kind: if state.scope_kind == "pc-pft" {
                            "pc-pft-component"
                        } else {
                            "pft-type"
                        }
                        .into(),
                        scheme: None,
                        index: Some(pft_type),
                        type_name: Some(component.name_en.clone()),
                        process_file: None,
                    },
                    default,
                )?);
            }
        }
    }
    rows.sort_by(|left, right| {
        left.id
            .cmp(&right.id)
            .then(left.scope_instance.index.cmp(&right.scope_instance.index))
    });
    Ok(rows)
}

/// 研究页选地类或植物类型用：这批算例是单点还是格点、按哪套类型（IGBP、USGS、PFT、PC）、格点算例里实际有哪些地类。
#[derive(Debug, Serialize)]
pub struct StudyTypeChoices {
    spatial: bool,
    /// `igbp`、`usgs`、`pft`、`pc`。
    kind: &'static str,
    /// 地类或植物类型号的上限（含）：IGBP 17、USGS 24、PFT 15（CROP 内核 78）。
    max: u8,
    /// 格点 LCT 算例 landdata 里各算例都有的地类；没做过前处理或不是 LCT 时为空（那就全部可选）。
    present: Option<Vec<u8>>,
}

#[tauri::command]
pub async fn study_type_choices(
    dirs: Vec<String>,
    kernel_dir: String,
) -> Result<StudyTypeChoices, String> {
    study_type_choices_for(&dirs, &kernel_dir, true).await
}

async fn study_type_choices_for(
    dirs: &[String],
    kernel_dir: &str,
    read_present: bool,
) -> Result<StudyTypeChoices, String> {
    let kernel = colm_kernel::Kernel::open_manifest(std::path::Path::new(kernel_dir))
        .map_err(|error| format!("{error:#}"))?;
    let has = |name: &str| kernel.manifest.macros.iter().any(|item| item == name);
    let mut spatial = None;
    let mut subgrid = None;
    for dir in dirs {
        let case_nml = std::path::Path::new(dir).join("case.nml");
        let this = colm_case::is_spatial_case(&case_nml).map_err(|error| format!("{error:#}"))?;
        if spatial.replace(this).is_some_and(|before| before != this) {
            return Err("一次研究里不能同时有单点和格点算例".into());
        }
        let text = std::fs::read_to_string(&case_nml).map_err(|error| format!("{dir}: {error}"))?;
        let doc = colm_namelist::parse(&text).map_err(|error| format!("{dir}: {error:#}"))?;
        let logical = |name: &str| matches!(doc.get(name), Some(colm_namelist::Value::Bool(true)));
        let kind = if logical("DEF_USE_PC") {
            "pc"
        } else if logical("DEF_USE_PFT") {
            "pft"
        } else if has("LULC_USGS") {
            "usgs"
        } else {
            "igbp"
        };
        if subgrid.replace(kind).is_some_and(|before| before != kind) {
            return Err("所选算例的次网格结构（LCT、PFT、PC）不同；请分开研究".into());
        }
    }
    let spatial = spatial.unwrap_or(false);
    let kind = subgrid.unwrap_or("igbp");
    let max = match kind {
        "usgs" => 24,
        "igbp" => 17,
        "pft" | "pc" if has("CROP") => 78,
        "pft" | "pc" => 15,
        other => return Err(format!("unknown subgrid structure {other}")),
    };
    let mut present: Option<Vec<u8>> = None;
    if read_present && spatial && matches!(kind, "igbp" | "usgs") {
        for dir in dirs {
            let json = capture_async(vec!["case-land-classes".into(), dir.clone()]).await?;
            let value: serde_json::Value = serde_json::from_str(&json)
                .map_err(|error| format!("colm-cli case-land-classes 的输出解析不了：{error}"))?;
            let Some(classes) = value["classes"].as_array() else {
                present = None;
                break;
            };
            let here = classes
                .iter()
                .filter_map(|class| class.as_u64().and_then(|class| u8::try_from(class).ok()))
                .collect::<Vec<_>>();
            present = Some(match present {
                Some(before) => before
                    .into_iter()
                    .filter(|class| here.contains(class))
                    .collect(),
                None => here,
            });
        }
    }
    Ok(StudyTypeChoices {
        spatial,
        kind,
        max,
        present,
    })
}

/// 格点算例的研究参数：整算例系数照常从字段状态取；地类（LCT）或植物类型（PFT/PC）参数按研究页选的类型号
/// 逐个给一行，默认值取各类型的表值。活动条件（植物水力、气孔方案）按算例开关筛；地类在不在 landdata 里由
/// 建研究时的检查报。
fn spatial_study_rows(
    dirs: &[String],
    kernel_dir: &str,
    choices: &StudyTypeChoices,
    types: &[u8],
) -> Result<Vec<StudyParameterContextRow>, String> {
    let field_states = crate::config::field_states(dirs.to_vec(), kernel_dir.to_string(), None)?;
    let fields = field_states
        .iter()
        .map(|state| (state.name.to_ascii_lowercase(), state))
        .collect::<HashMap<_, _>>();
    let mut rows = Vec::new();
    for descriptor in colm_case::parameters::all().iter().filter(|descriptor| {
        descriptor.calibration_eligible
            && !descriptor.structural_parameter
            && matches!(
                descriptor.scope,
                colm_case::parameters::ParameterScope::CaseScalar
            )
    }) {
        let Some(state) = fields.get(&descriptor.raw_key.to_ascii_lowercase()) else {
            continue;
        };
        if !matches!(state.mode, crate::config::FieldMode::Editable)
            || state.mixed
            || state.effective_mixed
        {
            continue;
        }
        let Some(default) = state.effective_value.as_deref().and_then(parse_number) else {
            continue;
        };
        rows.push(study_row(
            descriptor,
            "case-scalar",
            crate::config::ParameterScopeInstance {
                kind: "case-scalar".into(),
                scheme: None,
                index: None,
                type_name: None,
                process_file: None,
            },
            default,
        )?);
    }
    let docs = dirs
        .iter()
        .map(|dir| {
            let text = std::fs::read_to_string(std::path::Path::new(dir).join("case.nml"))
                .map_err(|error| format!("{dir}: {error}"))?;
            colm_namelist::parse(&text).map_err(|error| format!("{dir}: {error:#}"))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let all = |name: &str, default: bool| {
        docs.iter().all(|doc| match doc.get(name) {
            Some(colm_namelist::Value::Bool(value)) => *value,
            _ => default,
        })
    };
    let schema_default = |name: &str| {
        matches!(
            colm_schema::find(name).map(|field| field.default),
            Some(colm_schema::Default::Logical(true))
        )
    };
    let plant_hydraulics = all(
        "DEF_USE_PLANTHYDRAULICS",
        schema_default("DEF_USE_PLANTHYDRAULICS"),
    );
    let medlyn = all("DEF_USE_MEDLYNST", schema_default("DEF_USE_MEDLYNST"));
    let wue = all("DEF_USE_WUEST", schema_default("DEF_USE_WUEST"));
    let types = types
        .iter()
        .copied()
        .filter(|index| *index >= 1 && *index <= choices.max)
        .collect::<Vec<_>>();
    if matches!(choices.kind, "igbp" | "usgs") {
        let scheme = choices.kind.to_ascii_uppercase();
        let usgs = choices.kind == "usgs";
        for descriptor in colm_case::parameters::land_cover_descriptors()
            .into_iter()
            .filter(|descriptor| {
                descriptor.calibration_eligible
                    && descriptor.id.split(':').nth(1) == Some(scheme.as_str())
            })
        {
            use colm_case::land_cover::Condition;
            let Some(meta) = colm_case::land_cover::parameter(&descriptor.raw_key) else {
                continue;
            };
            let active = match meta.condition {
                Condition::Always => true,
                Condition::PlantHydraulics => plant_hydraulics,
                Condition::BallBerry => !medlyn && !wue,
                Condition::Medlyn => medlyn && !wue,
                Condition::Wue => wue && !medlyn,
            };
            if !active {
                continue;
            }
            for &class in &types {
                let Some(default) = colm_case::land_cover::default_value(
                    &descriptor.raw_key,
                    usgs,
                    i64::from(class),
                )
                .map_err(|error| format!("{error:#}"))?
                else {
                    continue;
                };
                rows.push(study_row(
                    descriptor,
                    "land-cover-class",
                    crate::config::ParameterScopeInstance {
                        kind: "land-cover-class".into(),
                        scheme: Some(scheme.clone()),
                        index: Some(class),
                        type_name: None,
                        process_file: None,
                    },
                    default,
                )?);
            }
        }
    } else {
        let pc = choices.kind == "pc";
        let campbell = all(
            "DEF_USE_Campbell_SOIL_MODEL",
            schema_default("DEF_USE_Campbell_SOIL_MODEL"),
        );
        let scope = if pc {
            colm_case::parameters::ParameterScope::PcPftComponent
        } else {
            colm_case::parameters::ParameterScope::PftType
        };
        let label = if pc { "pc-pft-component" } else { "pft-type" };
        for descriptor in colm_case::parameters::all().iter().filter(|descriptor| {
            descriptor.scope == scope
                && descriptor.calibration_eligible
                && !descriptor.structural_parameter
        }) {
            for &pft in &types {
                let Some(default) =
                    colm_case::pft::default_value(&descriptor.raw_key, pft, campbell, pc)
                        .map_err(|error| format!("{error:#}"))?
                        .filter(|value| *value != -999.0 && (*value + 999.9).abs() >= 1e-9)
                else {
                    continue;
                };
                rows.push(study_row(
                    descriptor,
                    label,
                    crate::config::ParameterScopeInstance {
                        kind: label.into(),
                        scheme: None,
                        index: Some(pft),
                        type_name: colm_case::pft::pft_name(pft).map(|name| name.en.to_string()),
                        process_file: None,
                    },
                    default,
                )?);
            }
        }
    }
    rows.sort_by(|left, right| {
        left.id
            .cmp(&right.id)
            .then(left.scope_instance.index.cmp(&right.scope_instance.index))
    });
    Ok(rows)
}

fn study_row(
    descriptor: &colm_case::parameters::ParameterDescriptor,
    scope: &'static str,
    scope_instance: crate::config::ParameterScopeInstance,
    default: f64,
) -> Result<StudyParameterContextRow, String> {
    let tuning =
        colm_case::tuning::find(&descriptor.raw_key).map_err(|error| format!("{error:#}"))?;
    let lc = colm_case::land_cover::parameter(&descriptor.raw_key);
    // PFT、地类参数的范围用内核规则与名称表取交集后的结果（带开闭），和版本页参数表同一个来源。
    let rule = colm_case::pft::bounds(&descriptor.raw_key)
        .or_else(|| colm_case::land_cover::bounds(&descriptor.raw_key));
    let min = tuning
        .and_then(|meta| meta.min.map(|bound| bound.value))
        .or_else(|| rule.and_then(|bounds| bounds.min));
    let max = tuning
        .and_then(|meta| meta.max.map(|bound| bound.value))
        .or_else(|| rule.and_then(|bounds| bounds.max));
    let min_inclusive = min.map(|bound| {
        tuning
            .and_then(|meta| meta.min.map(|value| value.inclusive))
            .or_else(|| rule.map(|bounds| bounds.min_inclusive))
            .unwrap_or_else(|| validate_bound(descriptor, bound))
    });
    let max_inclusive = max.map(|bound| {
        tuning
            .and_then(|meta| meta.max.map(|value| value.inclusive))
            .or_else(|| rule.map(|bounds| bounds.max_inclusive))
            .unwrap_or_else(|| validate_bound(descriptor, bound))
    });
    let sentinel = tuning
        .and_then(|meta| meta.sentinel.map(|value| value.value))
        .or_else(|| lc.map(|meta| meta.sentinel));
    let sentinel_meaning = tuning
        .and_then(|meta| meta.sentinel.map(|value| value.meaning))
        .or_else(|| lc.map(|_| "inherit contextual default"));
    Ok(StudyParameterContextRow {
        name: descriptor.raw_key.clone(),
        id: descriptor.id.clone(),
        scope,
        scope_instance,
        catalog_version: descriptor.catalog_version,
        default,
        default_provider: descriptor.default_provider.clone(),
        label_zh: descriptor.label_zh.clone(),
        label_en: descriptor.label_en.clone(),
        scale: descriptor
            .recommended_scale
            .clone()
            .unwrap_or_else(|| "linear".into()),
        review: "expert_range_only",
        min,
        min_inclusive,
        max,
        max_inclusive,
        sentinel,
        sentinel_meaning,
    })
}

fn validate_bound(descriptor: &colm_case::parameters::ParameterDescriptor, value: f64) -> bool {
    match descriptor.scope {
        colm_case::parameters::ParameterScope::LandCoverClass => {
            colm_case::land_cover::validate_override(&descriptor.raw_key, value).is_ok()
        }
        colm_case::parameters::ParameterScope::PftType
        | colm_case::parameters::ParameterScope::PcPftComponent => {
            colm_case::pft::validate_override(&descriptor.raw_key, value).is_ok()
        }
        _ => true,
    }
}

fn parse_number(value: &str) -> Option<f64> {
    value
        .trim()
        .split('_')
        .next()
        .unwrap_or(value)
        .replace(['d', 'D'], "e")
        .parse()
        .ok()
}

/// 比较两个版本：用同一份设定再建一个研究。返回新研究的目录。
#[tauri::command]
pub async fn study_clone(study_dir: String) -> Result<String, String> {
    if study_dir.contains('\0') || !PathBuf::from(&study_dir).is_absolute() {
        return Err("研究目录须为绝对路径".into());
    }
    Ok(capture_async(vec!["study-clone".into(), study_dir])
        .await?
        .trim()
        .to_owned())
}

/// 比较两个版本：两个研究最优成员的率定期与验证期成绩。
#[tauri::command]
pub async fn study_compare(
    app: tauri::AppHandle,
    a: String,
    b: String,
) -> Result<serde_json::Value, String> {
    for dir in [&a, &b] {
        if dir.contains('\0') || !PathBuf::from(dir).is_absolute() {
            return Err("研究目录须为绝对路径".into());
        }
    }
    let mut event = crate::history::start(
        "study-compare",
        Some(&a),
        serde_json::json!({"action":"study-compare","a":a,"b":b}),
    )?;
    let result = async {
        let left = verified_study_side(&app, &a).await?;
        let right = verified_study_side(&app, &b).await?;
        compare_verified_study_sides(left, right)
    }
    .await;
    if let Ok(value) = &result {
        event.detail["comparison"] = serde_json::json!({"same_design":value["same_design"],"same_inputs":value["same_inputs"],"inputs_verified":value["inputs_verified"],"better":value["better"],"period":value["period"]});
    }
    crate::history::finish(&event, result, "succeeded")
}

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct StudyComparisonSide {
    study: String,
    version: String,
    head: Option<String>,
    status: String,
    best_member: Option<String>,
    calibration: Option<f64>,
    validation: Option<f64>,
    baseline_calibration: Option<f64>,
    baseline_validation: Option<f64>,
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct VerifiedStudySide {
    schema: u32,
    side: StudyComparisonSide,
    spec: serde_json::Value,
    input_identity: Option<serde_json::Value>,
    verified: bool,
    notes: Vec<String>,
}

async fn verified_study_side(
    app: &tauri::AppHandle,
    dir: &str,
) -> Result<VerifiedStudySide, String> {
    let canonical =
        std::fs::canonicalize(dir).map_err(|e| format!("cannot open Study for comparison: {e}"))?;
    let dir = canonical.to_str().ok_or("Study path is not UTF-8")?;
    let config = crate::remote::remote_config(app.clone())?;
    let mut recorded_remote = false;
    for file in [".colm-remote-study.json", ".colm-remote-study-pending.json"] {
        match std::fs::symlink_metadata(PathBuf::from(dir).join(file)) {
            Ok(_) => {
                recorded_remote = true;
                break;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
            Err(error) => return Err(format!("cannot inspect Study connection binding: {error}")),
        }
    }
    let server = if recorded_remote {
        Some(crate::remote::study_server(&config, dir)?)
    } else {
        None
    };
    // Separate sidecars keep each captured SSH connection out of the other side's auth state.
    let value = crate::remote::ssh_cli_json(
        vec!["study-verified-side".into(), dir.into()],
        crate::remote::resource_dir(app),
        server.as_ref(),
    )
    .await?;
    let side: VerifiedStudySide =
        serde_json::from_value(value).map_err(|e| format!("invalid verified Study side: {e}"))?;
    if side.schema != 1 {
        return Err("unsupported verified Study side schema".into());
    }
    if !side.spec.is_object() || side.side.study != dir {
        return Err("verified Study side does not match the requested Study".into());
    }
    Ok(side)
}

fn same_study_inputs(a: &serde_json::Value, b: &serde_json::Value) -> bool {
    if a["schema"] != 1 || b["schema"] != 1 {
        return false;
    }
    let (Some(left), Some(right), Some(left_obs), Some(right_obs)) = (
        a["base_cases"].as_object(),
        b["base_cases"].as_object(),
        a["observations"].as_object(),
        b["observations"].as_object(),
    ) else {
        return false;
    };
    let sha = |value: &serde_json::Value| {
        value
            .as_str()
            .is_some_and(|value| value.len() == 64 && value.bytes().all(|c| c.is_ascii_hexdigit()))
    };
    !left.is_empty()
        && left.len() == right.len()
        && left_obs.len() == right_obs.len()
        && left.iter().all(|(site, a)| {
            right.get(site).is_some_and(|b| {
                a["schema"] == 1
                    && b["schema"] == 1
                    && a["complete"] == true
                    && b["complete"] == true
                    && a["algorithm"] == "sha256-full-v1"
                    && b["algorithm"] == a["algorithm"]
                    && sha(&a["data_sha256"])
                    && a["data_sha256"] == b["data_sha256"]
                    && a["data_settings"].is_object()
                    && a["data_settings"] == b["data_settings"]
                    && a["unresolved"].as_array().is_some_and(Vec::is_empty)
                    && b["unresolved"].as_array().is_some_and(Vec::is_empty)
            })
        })
        && left_obs.iter().all(|(site, a)| {
            right_obs.get(site).is_some_and(|b| {
                sha(&a["sha256"])
                    && a["sha256"] == b["sha256"]
                    && a["bytes"].as_u64().is_some()
                    && a["bytes"] == b["bytes"]
            })
        })
}

fn comparison_design(spec: &serde_json::Value) -> Result<serde_json::Value, String> {
    let mut value = spec.clone();
    let map = value
        .as_object_mut()
        .ok_or("Study design must be an object")?;
    map.remove("kernel_dir");
    let observations = map
        .get("observations")
        .and_then(serde_json::Value::as_object)
        .ok_or("Study design has no observation mapping")?;
    let mut sites = observations.keys().cloned().collect::<Vec<_>>();
    sites.sort();
    map.insert("observations".into(), serde_json::json!(sites));
    Ok(value)
}

fn compare_verified_study_sides(
    left: VerifiedStudySide,
    right: VerifiedStudySide,
) -> Result<serde_json::Value, String> {
    if left.schema != 1 || right.schema != 1 {
        return Err("unsupported verified Study side schema".into());
    }
    let same_design = comparison_design(&left.spec)? == comparison_design(&right.spec)?;
    let inputs_verified = left.verified
        && right.verified
        && left
            .input_identity
            .as_ref()
            .zip(right.input_identity.as_ref())
            .is_some_and(|(a, b)| same_study_inputs(a, a) && same_study_inputs(b, b));
    let same_inputs = inputs_verified
        && left
            .input_identity
            .as_ref()
            .zip(right.input_identity.as_ref())
            .is_some_and(|(a, b)| same_study_inputs(a, b));
    let mut notes = left.notes;
    notes.extend(right.notes);
    if !same_design {
        notes.push("the Studies differ in parameters, budget, seed, targets or periods; no version winner is reported".into());
    }
    if !inputs_verified {
        notes.push("full scientific input, observation and output identities could not be verified; no version winner is reported".into());
    } else if !same_inputs {
        notes.push("the Studies use different scientific input or observation contents; no version winner is reported".into());
    }
    if left.side.version == right.side.version {
        notes.push("both Studies use the same model version".into());
    }
    let has_validation = left.side.validation.is_some() && right.side.validation.is_some();
    if !has_validation {
        notes.push("no validation score on both sides; comparison uses the calibration period and does not establish independent validation improvement".into());
    }
    let (a, b) = if has_validation {
        (left.side.validation, right.side.validation)
    } else {
        (left.side.calibration, right.side.calibration)
    };
    let better = match (a, b) {
        (Some(a), Some(b)) if same_design && same_inputs && a.is_finite() && b.is_finite() => {
            Some(if (a - b).abs() <= 1e-12 * a.abs().max(b.abs()).max(1.0) {
                "tie"
            } else if a < b {
                "a"
            } else {
                "b"
            })
        }
        _ => None,
    };
    if same_design && same_inputs && better.is_none() {
        notes.push("at least one Study has no finite best-member score".into());
    }
    Ok(
        serde_json::json!({"a":left.side,"b":right.side,"same_design":same_design,"same_inputs":same_inputs,"inputs_verified":inputs_verified,"period":if has_validation { "validation" } else { "calibration" },"better":better,"notes":notes}),
    )
}

#[tauri::command]
pub async fn study_create_json(
    case_root: String,
    spec_json: String,
    model_revision: Option<colm_model::VersionRef>,
) -> Result<String, String> {
    capture_study_spec("study-create", case_root, spec_json, model_revision).await
}

#[tauri::command]
pub async fn study_preflight_json(
    case_root: String,
    spec_json: String,
    model_revision: Option<colm_model::VersionRef>,
) -> Result<String, String> {
    capture_study_spec("study-preflight", case_root, spec_json, model_revision).await
}

async fn capture_study_spec(
    command: &str,
    case_root: String,
    spec_json: String,
    model_revision: Option<colm_model::VersionRef>,
) -> Result<String, String> {
    let path = write_temp_study_spec(&spec_json)?;
    let mut args = vec![
        command.to_string(),
        case_root,
        "--spec".into(),
        path.display().to_string(),
    ];
    let result = match crate::model::options(&mut args, model_revision.as_ref()) {
        Ok(()) => capture_async(args).await,
        Err(error) => Err(error),
    };
    let _ = std::fs::remove_file(path);
    result
}

fn write_temp_study_spec(spec_json: &str) -> Result<PathBuf, String> {
    use std::io::Write;

    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    for n in 0..100u32 {
        let path = std::env::temp_dir().join(format!(
            "colm-study-{}-{nanos}-{n}.json",
            std::process::id(),
        ));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                if let Err(error) = file.write_all(spec_json.as_bytes()) {
                    let _ = std::fs::remove_file(&path);
                    return Err(error.to_string());
                }
                return Ok(path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.to_string()),
        }
    }
    Err("cannot allocate a temporary Study spec file".into())
}

#[tauri::command]
pub async fn study_status(study_dir: String) -> Result<String, String> {
    capture_async(vec!["study-status".to_string(), study_dir]).await
}

// 旧研究只能沿用自己的程序快照，不能由当前默认修订或远程工作区 HEAD 补齐身份。
pub(crate) fn study_model_options(
    study_dir: &std::path::Path,
    args: &mut Vec<String>,
    revision: Option<&colm_model::VersionRef>,
    remote: bool,
) -> Result<(), String> {
    let missing = "旧研究缺少可核对的模型快照，请新建研究；原结果保留。 / This legacy study has no identifiable model snapshot; create a new study. Existing results are preserved.";
    let text = std::fs::read_to_string(study_dir.join("model-version.json"))
        .map_err(|_| missing.to_string())?;
    let pin: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    if let Some(version) = pin.get("model_revision").and_then(|v| v.get("version")) {
        let pinned: colm_model::VersionRef =
            serde_json::from_value(version.clone()).map_err(|e| e.to_string())?;
        if revision.is_some_and(|requested| requested != &pinned) {
            return Err(
                "研究不能切换冻结修订。 / Study cannot switch its frozen model revision.".into(),
            );
        }
        return crate::model::options(args, Some(&pinned));
    }
    if revision.is_some() || args.iter().any(|arg| arg == "--model-version") {
        return Err("旧研究不能绑定当前修订，请新建研究。 / A legacy study cannot bind a current revision; create a new study.".into());
    }
    if remote {
        return Err("无法核对旧研究的远程代码身份，请使用本机快照或新建研究。 / Cannot verify legacy remote code identity; use the local snapshot or create a new study.".into());
    }
    if !["name", "head"]
        .iter()
        .all(|key| pin[*key].as_str().is_some_and(|s| !s.trim().is_empty()))
        || !pin["cli"]
            .as_str()
            .is_some_and(|path| std::path::Path::new(path).is_file())
    {
        return Err(missing.into());
    }
    Ok(())
}

#[tauri::command]
// Named IPC arguments, as for `run_batch`: a wrapper struct would only add a
// second frontend/backend shape for the same fields.
#[allow(clippy::too_many_arguments)]
pub async fn study_run(
    app: tauri::AppHandle,
    processes: tauri::State<'_, RunProcesses>,
    study_dir: String,
    kernel: String,
    stream: bool,
    jobs: Option<usize>,
    retry_failed: Option<bool>,
    engine: Option<String>,
    model_version: Option<String>,
    model_revision: Option<colm_model::VersionRef>,
) -> Result<String, String> {
    validate_engine(engine.as_deref())?;
    validate_model_version(model_version.as_deref())?;
    let key = study_process_key(&study_dir);
    let mut args = study_run_args(study_dir, kernel, stream, jobs, retry_failed, engine);
    // 研究第一次给修改版时拍快照，之后续跑沿用（`colm-cli study-run --model-version`）；官方版不加参数。
    if let Some(version) = model_version.filter(|v| v != "official") {
        args.extend(["--model-version".into(), version]);
    }
    let study_path = std::path::PathBuf::from(&args[1]);
    study_model_options(&study_path, &mut args, model_revision.as_ref(), false)?;
    // 运行 ID 在启动前就登记：取消可能发生在 spawn 与 PID 登记之间，那时收尾没有 PID 可
    // 依赖，运行 ID 至少能让迟到的收尾认出“这次运行还没有锁”，而不是去动后来者的锁。
    let run_id = new_study_run_id();
    processes.prepare_study_run(&key, &run_id)?;
    let processes = processes.inner().clone();
    tauri::async_runtime::spawn_blocking(move || study_run_blocking(app, processes, args, run_id))
        .await
        .map_err(|e| e.to_string())?
}

fn study_run_args(
    study_dir: String,
    kernel: String,
    _stream: bool,
    jobs: Option<usize>,
    retry_failed: Option<bool>,
    engine: Option<String>,
) -> Vec<String> {
    let mut args = vec!["study-run".to_string(), study_dir];
    if !kernel.trim().is_empty() {
        args.extend(["--kernel".into(), kernel]);
    }
    // Study runs are always streamed: progress is NDJSON on one `study://event` channel instead of
    // a giant capture. React 前端改为每 3 秒读 `study_status`，不再订阅这个事件（GUI 审查 A-13）。
    args.extend(["--stream".into(), "1".into()]);
    if let Some(jobs) = jobs {
        args.push("--jobs".into());
        args.push(jobs.to_string());
    }
    if retry_failed.unwrap_or(false) {
        args.push("--retry-failed".into());
        args.push("1".into());
    }
    if let Some(engine) = engine {
        args.extend(["--engine".into(), engine]);
    }
    args
}

fn parse_study_event_line(line: &str) -> Option<serde_json::Value> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    serde_json::from_str::<serde_json::Value>(line).ok()
}

fn is_study_task_log(payload: &serde_json::Value) -> bool {
    payload.get("kind").and_then(serde_json::Value::as_str) == Some("task_log")
}

fn should_forward_study_task_log(last: &mut Option<Instant>, now: Instant) -> bool {
    if last.is_none_or(|previous| now.saturating_duration_since(previous) >= EMIT_INTERVAL) {
        *last = Some(now);
        true
    } else {
        false
    }
}

fn append_study_event(study_dir: &str, payload: &serde_json::Value) {
    let Ok(line) = serde_json::to_string(payload) else {
        return;
    };
    if let Ok(mut log) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(PathBuf::from(study_dir).join("study.log"))
    {
        let _ = writeln!(log, "{line}");
    }
}

fn study_run_blocking(
    app: tauri::AppHandle,
    processes: RunProcesses,
    args: Vec<String>,
    run_id: String,
) -> Result<String, String> {
    let mut args = args;
    let event = crate::history::command_start(&args).inspect_err(|_| {
        if let Some(dir) = args.get(1) {
            let _ = processes.forget(&study_process_key(dir));
        }
    })?;
    if let Some(event) = &event {
        args.extend(["--operation-id".into(), event.operation_id.clone()]);
    }
    let result = study_run_untracked(app, processes, args, &run_id);
    let status = study_result_status(&result);
    crate::history::command_finish(event.as_ref(), result, status)
}

fn study_result_status(result: &Result<String, String>) -> &'static str {
    result
        .as_deref()
        .map(study_run_status)
        .unwrap_or_else(|error| {
            if serde_json::from_str::<serde_json::Value>(error)
                .ok()
                .is_some_and(|value| value["kind"] == "study_cancelled")
            {
                "cancelled"
            } else {
                "failed"
            }
        })
}

/// History status for a study-run that exited normally: the CLI also exits 0 when the Study
/// pauses, finishes with failures or needs review, and says so in its final `study_done`.
fn study_run_status(output: &str) -> &'static str {
    let event: serde_json::Value = serde_json::from_str(output).unwrap_or_default();
    match event["status"].as_str() {
        Some("completed") => "completed",
        Some("completed_with_failures") => "completed_with_failures",
        Some("cancelled") => "cancelled",
        Some("paused") => "paused",
        Some("needs_review") => "needs_review",
        _ => "succeeded",
    }
}
fn study_run_untracked(
    app: tauri::AppHandle,
    processes: RunProcesses,
    args: Vec<String>,
    run_id: &str,
) -> Result<String, String> {
    let cli = resolve_cli();
    let study_dir = args.get(1).cloned().unwrap_or_default();
    let study_key = study_process_key(&study_dir);
    let mut cmd = sidecar_command(&cli);
    // 外层 CLI 会把这个变量原样传给委托出来的内层 CLI（std 子进程继承环境），所以冻结
    // 模型修订时持有研究锁的内层 CLI 写进 `run.lock` 的就是这个 ID。
    cmd.env(STUDY_RUN_ID_ENV, run_id);
    let stale = read_study_lock(&study_dir);
    let mut child = colm_kernel::run::top_level_sidecar(&mut cmd)
        .args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| {
            let _ = processes.forget(&study_key);
            format!("cannot start {}: {e}", cli.display())
        })?;
    remember_process(&processes, &study_key, &mut child)?;
    let (out, err) = take_process_pipes(&mut child, &processes, &study_key)?;
    // 只读研究目录的 run.lock，把本次运行第一次见到的身份记下来；取消裸锁时它是唯一能
    // 区分“这轮运行持有的锁”与“PID 被复用后出现的同名锁”的证据。启动前已经存在的锁快照
    // 用来排除陈旧锁，否则旧锁的 PID 被复用时仍会被当成这次启动的身份。
    spawn_study_lock_observer(&processes, &study_key, &study_dir, stale);
    let errs = drain_stderr(err);
    let mut last = None;
    let mut last_task_log_emit = None;
    for line in BufReader::new(out).lines().map_while(Result::ok) {
        let mut payload = parse_study_event_line(&line)
            .unwrap_or_else(|| serde_json::json!({"type":"log","kind":"log","line":line}));
        if let Some(object) = payload.as_object_mut() {
            object
                .entry("study_dir")
                .or_insert_with(|| serde_json::Value::String(study_dir.clone()));
        }
        // Member logs already live on disk; forward only a heartbeat sample so
        // the GUI has live output without flooding the webview.
        if is_study_task_log(&payload) {
            if should_forward_study_task_log(&mut last_task_log_emit, Instant::now()) {
                let _ = app.emit("study://event", payload);
            }
            continue;
        }
        last = Some(payload.clone());
        let _ = app.emit("study://event", payload);
    }
    let (status, cancelled) = wait_process(&mut child, &processes, &study_key)?;
    let err = errs.join().map_err(|_| "stderr thread panicked")?;
    if cancelled {
        let payload = serde_json::json!({
            "type":"study_cancelled",
            "kind":"study_cancelled",
            "study_dir":study_dir,
            "reason":"运行已取消"
        });
        let _ = app.emit("study://event", payload.clone());
        return Err(serde_json::to_string(&payload).unwrap_or_else(|_| "运行已取消".into()));
    }
    if !status.success() {
        let reason = failure_reason(&err).unwrap_or_else(|| format!("study-run failed: {status}"));
        let payload = serde_json::json!({
            "type":"study_failed",
            "kind":"study_failed",
            "study_dir":study_dir,
            "reason":reason
        });
        append_study_event(&study_dir, &payload);
        let _ = app.emit("study://event", payload.clone());
        return Err(serde_json::to_string(&payload).unwrap_or(reason));
    }
    Ok(last.map(|value| value.to_string()).unwrap_or_else(|| {
        serde_json::json!({"type":"study_done","kind":"study_done"}).to_string()
    }))
}

#[tauri::command]
pub async fn study_pause(study_dir: String) -> Result<String, String> {
    capture_async(vec!["study-pause".to_string(), study_dir]).await
}

#[tauri::command]
pub async fn study_resume(study_dir: String) -> Result<String, String> {
    capture_async(vec!["study-resume".to_string(), study_dir]).await
}

#[tauri::command]
pub async fn study_cancel(
    processes: tauri::State<'_, RunProcesses>,
    study_dir: String,
) -> Result<String, String> {
    let processes = processes.inner().clone();
    tauri::async_runtime::spawn_blocking(move || cancel_study_run(&processes, &study_dir))
        .await
        .map_err(|e| e.to_string())?
}

/// 停止一次本地研究运行并落盘取消状态。
///
/// 顺序有原因：先读一次 `run.lock` 的身份快照并核对——锁若属于另一轮运行，必须在任何
/// 终止动作前拒绝，否则会误杀后来者；然后写 `cancel.request` 让本次 CLI 在阶段边界自己
/// 停；再按进程组终止（外层 CLI 与它启动的 Fortran/内层 CLI 都在这个组里）；接着用同一份
/// 快照补杀锁持有者（冻结修订时真正持锁的内层 CLI 可能不在组里）；最后用同一份快照选出
/// 的身份认领 `run.lock` 并落盘取消状态。少了最后一步就会留下“进程已停、锁还在、状态没
/// 落盘”，下一次运行再也起不来。
pub(crate) fn cancel_study_run(
    processes: &RunProcesses,
    study_dir: &str,
) -> Result<String, String> {
    cancel_study_run_with(processes, study_dir, |args, env| {
        capture_with_env(args, env)
    })
}

/// 收尾步骤抽成可注入的 `run`：本机没有真实 CLI 的测试也能断言调用顺序、`--pid` 和环境
/// 变量里的运行 ID，而不是只测 `resolve_cli` 找不找得到程序。
fn cancel_study_run_with(
    processes: &RunProcesses,
    study_dir: &str,
    run: impl Fn(&[String], &[(String, String)]) -> Result<String, String>,
) -> Result<String, String> {
    let key = study_process_key(study_dir);
    let identity = processes.running_identity(&key)?;
    // 同一份快照走完核对、补杀、收尾，避免中途锁被换掉后拿两份不同的身份做决定。
    let lock = read_study_lock(study_dir);
    // 裸锁没有运行 ID，不能只信锁自己写的 PID：必须还是启动后轮询登记的那把锁。没有登记
    // （刚启动尚未看到锁、旧数据）同样拒绝，不写 cancel.request、不杀、不 finalize。
    if let Some(lock) = lock.as_ref().filter(|lock| lock.run_id.is_none()) {
        let observed = identity
            .as_ref()
            .and_then(|identity| identity.startup_lock.as_ref());
        bare_lock_matches_startup(lock, observed)?;
    }
    if let Some(identity) = &identity {
        let expected_pid = lock_owner_or_registered_pid(lock.as_ref(), identity.pid);
        lock_identity_matches(
            lock.as_ref(),
            identity.run_id.as_deref(),
            Some(expected_pid),
        )?;
    }
    let out = run(&["study-cancel".to_string(), study_dir.to_string()], &[])?;
    processes.cancel(Some(vec![key]))?;
    if let Some(identity) = identity {
        terminate_study_lock_owner(lock.as_ref())?;
        let (args, env) = finalize_cancel_invocation(
            study_dir,
            identity.pid,
            identity.run_id.as_deref(),
            lock.as_ref(),
        );
        run(&args, &env)?;
    } else {
        run(
            &[
                "study-finalize-idle-cancel".to_string(),
                study_dir.to_string(),
            ],
            &[],
        )?;
    }
    Ok(out)
}

#[tauri::command]
pub async fn study_retry(
    study_dir: String,
    include_review: Option<bool>,
) -> Result<String, String> {
    let mut args = vec!["study-retry".to_string(), study_dir];
    if include_review.unwrap_or(false) {
        args.push("--include-review".into());
        args.push("1".into());
    }
    capture_async(args).await
}

#[tauri::command]
pub async fn study_export(study_dir: String, out: String) -> Result<String, String> {
    capture_async(vec![
        "study-export".to_string(),
        study_dir,
        "--out".into(),
        out,
    ])
    .await
}

#[tauri::command]
pub async fn study_apply(
    study_dir: String,
    member: String,
    out: String,
    name: Option<String>,
) -> Result<String, String> {
    let mut args = study_apply_args(study_dir, member, out);
    if let Some(name) = name {
        args.push("--name".into());
        args.push(name);
    }
    capture_async(args).await
}

fn study_apply_args(study_dir: String, member: String, out: String) -> Vec<String> {
    vec![
        "study-apply".to_string(),
        study_dir,
        "--member".into(),
        member,
        "--out".into(),
        out,
    ]
}

#[tauri::command]
pub async fn study_apply_preview(study_dir: String, member: String) -> Result<String, String> {
    capture_async(study_apply_preview_args(study_dir, member)).await
}

fn study_apply_preview_args(study_dir: String, member: String) -> Vec<String> {
    vec![
        "study-apply-preview".to_string(),
        study_dir,
        "--member".into(),
        member,
    ]
}

#[tauri::command]
pub async fn study_result(study_dir: String, path: String) -> Result<String, String> {
    capture_async(vec![
        "study-result".to_string(),
        study_dir,
        "--path".into(),
        path,
    ])
    .await
}

/// 算例的 AI 参数化（混合模型）配置，JSON；没有配置时 `installed` 为 false。
#[tauri::command]
pub async fn hybrid_info(case: String) -> Result<String, String> {
    capture_async(vec!["hybrid-info".to_string(), case]).await
}

/// 在算例上空跑模型（不模拟），JSON：各插槽的行数与特征、输出的范围。
#[tauri::command]
pub async fn hybrid_check(
    case: String,
    kernel_dir: String,
    model_revision: Option<colm_model::VersionRef>,
    preprocessors: Option<String>,
) -> Result<String, String> {
    capture_async(hybrid_check_args(
        case,
        kernel_dir,
        model_revision.as_ref(),
        preprocessors.as_deref(),
    )?)
    .await
}

fn hybrid_check_args(
    case: String,
    kernel_dir: String,
    model_revision: Option<&colm_model::VersionRef>,
    preprocessors: Option<&str>,
) -> Result<Vec<String>, String> {
    let mut args = vec![
        if model_revision.is_some() {
            "model-hybrid-check"
        } else {
            "hybrid-check"
        }
        .to_string(),
        case,
        "--kernel".into(),
        kernel_dir,
    ];
    if model_revision.is_some() {
        crate::model::options(&mut args, model_revision)?;
        if let Some(value) = preprocessors {
            if !matches!(value, "rust" | "fortran") {
                return Err("preprocessors must be rust or fortran".into());
            }
            args.extend(["--preprocessors".into(), value.into()]);
        }
    }
    Ok(args)
}

/// 把同一个模型装到每个算例上。参数名用 `dirs`：`ipc.js` 据此拦下正在运行的算例。
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn hybrid_install(
    dirs: Vec<String>,
    model: String,
    slot: String,
    features: Vec<String>,
    outputs: Vec<String>,
    normalize: Option<String>,
    force: bool,
    outside_physics: bool,
) -> Result<String, String> {
    let mut log = String::new();
    for dir in dirs {
        let mut args = hybrid_install_args(
            dir.clone(),
            model.clone(),
            slot.clone(),
            &features,
            &outputs,
            normalize.clone(),
            force,
        )?;
        if outside_physics {
            args.extend(["--outside".to_string(), "physics".to_string()]);
        }
        log += &capture_async(args)
            .await
            .map_err(|e| format!("{dir}: {e}"))?;
    }
    Ok(log)
}

fn hybrid_install_args(
    case: String,
    model: String,
    slot: String,
    features: &[String],
    outputs: &[String],
    normalize: Option<String>,
    force: bool,
) -> Result<Vec<String>, String> {
    let features: Vec<&str> = features
        .iter()
        .map(|f| f.trim())
        .filter(|f| !f.is_empty())
        .collect();
    if features.is_empty() {
        return Err("至少要一个输入特征".into());
    }
    if outputs.is_empty() {
        return Err("至少要一个输出参数".into());
    }
    let mut args = vec![
        "hybrid-install".to_string(),
        case,
        "--model".into(),
        model,
        "--slot".into(),
        slot,
        "--features".into(),
        features.join(","),
    ];
    for output in outputs {
        args.push("--output".into());
        args.push(output.clone());
    }
    if let Some(normalize) = normalize.filter(|n| !n.trim().is_empty()) {
        args.push("--normalize".into());
        args.push(normalize);
    }
    if force {
        args.push("--force".into());
        args.push("1".into());
    }
    Ok(args)
}

/// 给每个算例算气候特征（`hybrid_climate/`），供 `clim_*` 特征使用。写算例目录，所以参数名用 `dirs`。
#[tauri::command]
pub async fn hybrid_climate(dirs: Vec<String>, kernel_dir: String) -> Result<String, String> {
    let mut log = String::new();
    for dir in dirs {
        log += &capture_async(hybrid_climate_args(dir.clone(), kernel_dir.clone()))
            .await
            .map_err(|e| format!("{dir}: {e}"))?;
    }
    Ok(log)
}

fn hybrid_climate_args(case: String, kernel_dir: String) -> Vec<String> {
    vec![
        "hybrid-climate".to_string(),
        case,
        "--kernel".into(),
        kernel_dir,
    ]
}

/// 删掉每个算例的 `hybrid.toml` 及它引用的模型文件。
#[tauri::command]
pub async fn hybrid_remove(dirs: Vec<String>) -> Result<String, String> {
    let mut log = String::new();
    for dir in dirs {
        log += &capture_async(vec!["hybrid-remove".to_string(), dir.clone()])
            .await
            .map_err(|e| format!("{dir}: {e}"))?;
    }
    Ok(log)
}

/// 项目里的调优 Study（两步法的第一步），JSON 数组。
#[tauri::command]
pub async fn hybrid_studies(root: String) -> Result<String, String> {
    capture_async(vec!["hybrid-studies".to_string(), root]).await
}

/// 两步法的拟合选项：线性网络用岭回归闭式解（`ridge`），有隐藏层时用 Adam（`epochs`、`learning_rate`）。
#[derive(Debug, Default, Clone, serde::Deserialize)]
pub struct FitRequest {
    pub studies: Vec<String>,
    /// 与 Study 的 `hybrid` 段同格式。
    pub network: serde_json::Value,
    pub kernel_dir: String,
    /// 输出目录与名字：写出 `<名字>.mlp.json`、`.norm.json`、`.fit.json` 与 `.network.json`。
    pub out_dir: String,
    pub name: String,
    #[serde(default)]
    pub ridge: Option<f64>,
    #[serde(default)]
    pub epochs: Option<u32>,
    #[serde(default)]
    pub learning_rate: Option<f64>,
    #[serde(default)]
    pub weight: Option<String>,
}

pub(crate) fn hybrid_fit_args(
    request: &FitRequest,
    network_file: &str,
    model: &str,
) -> Result<Vec<String>, String> {
    if request.studies.is_empty() {
        return Err("至少选一个调优 Study".into());
    }
    if request.name.is_empty()
        || !request
            .name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err("模型名只能用字母、数字、- 和 _".into());
    }
    let mut args = vec![
        "hybrid-fit".to_string(),
        "--studies".into(),
        request.studies.join(","),
        "--network".into(),
        network_file.to_owned(),
        "--kernel".into(),
        request.kernel_dir.clone(),
        "--out".into(),
        model.to_owned(),
    ];
    if let Some(ridge) = request.ridge {
        args.extend(["--ridge".into(), ridge.to_string()]);
    }
    if let Some(epochs) = request.epochs {
        args.extend(["--epochs".into(), epochs.to_string()]);
    }
    if let Some(rate) = request.learning_rate {
        args.extend(["--learning-rate".into(), rate.to_string()]);
    }
    if let Some(weight) = request.weight.as_ref().filter(|w| !w.is_empty()) {
        args.extend(["--weight".into(), weight.clone()]);
    }
    Ok(args)
}

/// 两步法：在选中的调优 Study 上拟合“特征 → 参数”网络。返回 `.fit.json` 报告（含留一 Study 交叉验证与
/// 均值基准）和三个文件的路径；不过门槛也照样写出，由界面决定能不能装到算例。
#[tauri::command]
pub async fn hybrid_fit(request: FitRequest) -> Result<serde_json::Value, String> {
    let dir = std::path::PathBuf::from(&request.out_dir);
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let stem = dir.join(&request.name);
    let network_file = format!("{}.network.json", stem.display());
    let model = format!("{}.mlp.json", stem.display());
    let args = hybrid_fit_args(&request, &network_file, &model)?;
    std::fs::write(
        &network_file,
        serde_json::to_string_pretty(&request.network).map_err(|e| e.to_string())?,
    )
    .map_err(|e| format!("{network_file}: {e}"))?;
    capture_async(args).await?;
    let report_file = format!("{}.fit.json", stem.display());
    let report: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(&report_file).map_err(|e| format!("{report_file}: {e}"))?,
    )
    .map_err(|e| e.to_string())?;
    Ok(serde_json::json!({
        "report": report,
        "model": model,
        "normalize": format!("{}.norm.json", stem.display()),
        "network": network_file,
        "report_file": report_file,
    }))
}

static MIGRATION_PROCESSES: OnceLock<RunProcesses> = OnceLock::new();
fn migration_processes() -> &'static RunProcesses {
    RUN_REGISTRY
        .get()
        .unwrap_or_else(|| MIGRATION_PROCESSES.get_or_init(RunProcesses::default))
}

/// 迁移属于具体算例，停止运行也要停止它；登记先于后台调度，避免启动间隙丢失取消。
pub(crate) async fn capture_migration(
    mut args: Vec<String>,
    prepare_inputs: impl FnOnce() -> Result<(), String> + Send + 'static,
) -> Result<String, String> {
    let activity = crate::model::BindingChange::begin()?;
    let case = args
        .get(1)
        .ok_or("缺少迁移算例 / Missing migration case")?
        .clone();
    migration_processes().prepare(std::slice::from_ref(&case))?;
    tauri::async_runtime::spawn_blocking(move || {
        let _activity = activity;
        let processes = migration_processes();
        let event = match prepare_inputs().and_then(|()| crate::history::command_start(&args)) {
            Ok(event) => event,
            Err(error) => {
                let _ = processes.forget(&case);
                return Err(error);
            }
        };
        if let Some(event) = &event {
            args.extend(["--operation-id".into(), event.operation_id.clone()]);
        }
        let mut command = sidecar_command(resolve_cli());
        command.args(&args);
        let result = capture_registered_command(&mut command, processes, &case, event.as_ref());
        let cancelled = processes.forget(&case)?;
        let phase = if result.is_ok() {
            "succeeded"
        } else if cancelled {
            "cancelled"
        } else {
            "failed"
        };
        crate::history::command_finish(event.as_ref(), result, phase)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn capture_registered_command(
    command: &mut std::process::Command,
    processes: &RunProcesses,
    case: &str,
    event: Option<&colm_history::Event>,
) -> Result<String, String> {
    // 不消耗取消标记，终态审计与后续启动检查都需要它。
    if processes
        .inner
        .lock()
        .map_err(|_| "run process registry poisoned")?
        .cancelled
        .contains(&run_process_key(case)?)
    {
        return Err("迁移已取消 / Migration cancelled".into());
    }
    let mut child = colm_kernel::run::top_level_sidecar(command)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    remember_process(processes, case, &mut child)?;
    if let Some(event) = event {
        crate::live_runs::bind_operation(child.id(), &event.operation_id);
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!(
            "迁移未完成 / Migration did not finish: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub(crate) fn site_probe<T: Send + 'static>(
    path: std::path::PathBuf,
    work: impl FnOnce(SiteProbe) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    static POOL: OnceLock<Arc<SiteProbePool>> = OnceLock::new();
    bounded_site_probe(
        POOL.get_or_init(Default::default).clone(),
        std::path::absolute(path).map_err(|error| error.to_string())?,
        Duration::from_secs(15),
        work,
    )
}

#[derive(Default)]
struct SiteProbePool {
    active: AtomicUsize,
    workers: Mutex<HashMap<std::path::PathBuf, Arc<AtomicBool>>>,
}

struct SiteProbeSlot(Arc<SiteProbePool>);
impl Drop for SiteProbeSlot {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::SeqCst);
    }
}

struct SiteProbeWorker {
    pool: Arc<SiteProbePool>,
    path: std::path::PathBuf,
}
impl Drop for SiteProbeWorker {
    fn drop(&mut self) {
        if let Ok(mut workers) = self.pool.workers.lock() {
            workers.remove(&self.path);
        }
    }
}

fn bounded_site_probe<T: Send + 'static>(
    pool: Arc<SiteProbePool>,
    path: std::path::PathBuf,
    timeout: Duration,
    work: impl FnOnce(SiteProbe) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let deadline = Instant::now() + timeout;
    let timed_out = Arc::new(AtomicBool::new(false));
    let worker = loop {
        if Instant::now() >= deadline {
            return Err(site_probe_timeout());
        }
        {
            let mut workers = pool.workers.lock().map_err(|error| error.to_string())?;
            if let Some(previous) = workers.get(&path) {
                if previous.load(Ordering::SeqCst) {
                    return Err(format!(
                        "上次站点读取仍在等待存储 / Previous site probe still waiting for storage: {}",
                        path.display()
                    ));
                }
            } else if pool.active.load(Ordering::SeqCst) < 4 {
                // shortcut: the OS may never return hung I/O, so cap outstanding workers too.
                if workers.len() >= 32 {
                    return Err("挂起的站点读取过多，请恢复存储连接 / Too many unfinished site probes; restore storage access".into());
                }
                pool.active.fetch_add(1, Ordering::SeqCst);
                workers.insert(path.clone(), timed_out.clone());
                break SiteProbeWorker {
                    pool: pool.clone(),
                    path,
                };
            }
        }
        std::thread::sleep(
            Duration::from_millis(10).min(deadline.saturating_duration_since(Instant::now())),
        );
    };
    let _slot = SiteProbeSlot(pool);
    let probe = SiteProbe { deadline };
    let (send, receive) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("site-probe".into())
        .spawn(move || {
            let result = work(probe);
            drop(worker);
            let _ = send.send(result);
        })
        .map_err(|e| e.to_string())?;
    receive
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .map_err(|error| match error {
            std::sync::mpsc::RecvTimeoutError::Timeout => {
                timed_out.store(true, Ordering::SeqCst);
                site_probe_timeout()
            }
            std::sync::mpsc::RecvTimeoutError::Disconnected => {
                "站点读取进程意外结束 / Site probe stopped".into()
            }
        })?
}

fn site_probe_timeout() -> String {
    "站点读取超时，请检查文件或存储连接后重试 / Site probe timed out".into()
}

pub(crate) struct SiteProbe {
    deadline: Instant,
}
impl SiteProbe {
    pub(crate) fn check(&self) -> Result<(), String> {
        if Instant::now() >= self.deadline {
            Err(site_probe_timeout())
        } else {
            Ok(())
        }
    }

    pub(crate) fn capture(&self, args: &[String]) -> Result<String, String> {
        capture_with(args, |args| {
            self.check()?;
            let mut command = sidecar_command(resolve_cli());
            command.args(args);
            self.capture_command(&mut command)
        })
    }

    fn capture_command(&self, command: &mut std::process::Command) -> Result<String, String> {
        self.check()?;
        let child = colm_kernel::run::top_level_sidecar(command)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        let pid = child.id();
        let guard = register_child(pid, ChildOwner::Background);
        let (send, receive) = std::sync::mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let _ = send.send(child.wait_with_output());
        });
        loop {
            if self.check().is_err() || guard.stopped() {
                // Keep the path reserved until cleanup completes.
                let terminated = terminate_process_tree(pid);
                let _ = receive.recv();
                terminated?;
                return Err(if guard.stopped() {
                    "operation cancelled".into()
                } else {
                    site_probe_timeout()
                });
            }
            match receive.recv_timeout(Duration::from_millis(25)) {
                Ok(output) => {
                    let output = output.map_err(|e| e.to_string())?;
                    self.check()?;
                    return if output.status.success() {
                        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
                    } else {
                        Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
                    };
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    return Err("Site probe output reader stopped".into())
                }
            }
        }
    }
}

pub(crate) async fn capture_async(args: Vec<String>) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || capture(&args))
        .await
        .map_err(|e| e.to_string())?
}

/// 跑一次 sidecar，把 stdout 整个收回来。
///
/// 用于短命令（`new` / `series`）；跑模型那种长命令走 `run_case` 的流式路径。
pub(crate) fn capture(args: &[String]) -> Result<String, String> {
    capture_with(args, capture_untracked)
}

/// [`capture`] 加上给子进程的环境变量。研究取消收尾要带 [`STUDY_RUN_ID_ENV`]：CLI 用它
/// 认出 `run.lock` 是这次运行的，而不是后来另一个调度器的。
fn capture_with_env(args: &[String], env: &[(String, String)]) -> Result<String, String> {
    capture_with(args, |args| capture_untracked_with_env(args, env))
}

fn capture_with(
    args: &[String],
    execute: impl FnOnce(&[String]) -> Result<String, String>,
) -> Result<String, String> {
    let mut args = args.to_vec();
    if !args.iter().any(|a| a == "--history-db") {
        crate::model::options(&mut args, None)?;
    }
    let mut event = crate::history::command_start(&args)?;
    if let Some(event) = &event {
        args.extend(["--operation-id".into(), event.operation_id.clone()]);
    }
    let result = execute(&args);
    let status = crate::history::capture_audit_status(event.as_mut(), &result);
    crate::history::command_finish(event.as_ref(), result, status)
}
fn capture_untracked(args: &[String]) -> Result<String, String> {
    capture_untracked_with_env(args, &[])
}

fn capture_untracked_with_env(args: &[String], env: &[(String, String)]) -> Result<String, String> {
    let cli = resolve_cli();
    let mut cmd = sidecar_command(&cli);
    if !env.is_empty() {
        cmd.envs(env.iter().map(|(key, value)| (key, value)));
    }
    colm_kernel::run::top_level_sidecar(&mut cmd);
    let child = cmd
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start {}: {e}", cli.display()))?;
    let owner = if args.first().is_some_and(|command| command == "model-prune") {
        ChildOwner::ModelPrune
    } else {
        ChildOwner::Background
    };
    let guard = register_child(child.id(), owner);
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if guard.stopped() {
        return Err("operation cancelled".into());
    }
    if !out.status.success() {
        // sidecar 的错误信息在 stderr，原样交给用户 —— 它比我们能编的更具体
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

// Template generation owns this path; stale advanced fields must not replace it.
pub(crate) fn preserve_generated_forcing(
    dataset: Option<&str>,
    fields: &mut Vec<crate::config::FieldChange>,
) {
    if dataset.is_some_and(|value| !value.trim().is_empty()) {
        fields.retain(|field| {
            !field
                .path
                .trim()
                .eq_ignore_ascii_case("DEF_forcing_namelist")
        });
    }
}

#[cfg(test)]
#[path = "sidecar_tests.rs"]
mod sidecar_tests;

/// Preserve the CLI's default while rejecting misspelled explicit selections.
pub(crate) fn add_preprocessors(args: &mut Vec<String>, value: Option<&str>) -> Result<(), String> {
    match value {
        None => Ok(()),
        Some("rust" | "fortran") => {
            args.extend(["--preprocessors".into(), value.unwrap().into()]);
            Ok(())
        }
        Some(_) => {
            Err("前处理引擎须为 rust 或 fortran / preprocessors must be rust or fortran".into())
        }
    }
}

#[cfg(test)]
mod deletion_guard_tests {
    use super::*;

    #[test]
    fn idle_generation_rejects_a_run_that_started_and_finished_during_scan() {
        let processes = RunProcesses::default();
        let generation = processes.idle_generation("busy").unwrap();
        processes.prepare(&["case".into()]).unwrap();
        processes.forget("case").unwrap();
        let mut deleted = false;
        assert!(processes
            .with_idle_generation("changed", Some(generation), |_| {
                deleted = true;
                Ok(())
            })
            .is_err());
        assert!(!deleted);
    }

    #[test]
    fn deletion_requires_no_pending_or_running_process() {
        let processes = RunProcesses::default();
        assert!(processes.with_idle(|| Ok(())).is_ok());
        processes.prepare(&["case".into()]).unwrap();
        assert!(processes.with_idle(|| Ok(())).is_err());
        processes.remember("case", 123).unwrap();
        assert!(processes.with_idle(|| Ok(())).is_err());
        processes.forget("case").unwrap();
        assert!(processes.with_idle(|| Ok(())).is_ok());
    }
}
