//! 三段编排：mksrfdata → mkinidata → colm。
//!
//! 每一段都是「跑 → 收日志 → 判成败 → 抽覆盖」。判成败在 `outcome`，
//! 抽覆盖在 `overrides`，本模块只负责把它们串起来并落一份日志。
//!
//! stdout 与 stderr 都要收。gfortran 运行时的错误只走 stderr，所以
//! `FAILURE_MARKERS` 里的 `Fortran runtime error` 与 `Error termination`
//! 在只读 stdout 时**永远不可能命中**；实测 namelist 文件缺失时 stdout 是
//! 0 字节而 stderr 有 302 字节，日志会空得看不出原因。

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result};

use crate::manifest::Kernel;
use crate::outcome::{adjudicate, Outcome, Stage};
use crate::overrides::{extract, Override};

type SpawnObserver = Box<dyn FnMut(u32, &Path)>;
thread_local! {
    static SPAWN_OBSERVER: std::cell::RefCell<Option<SpawnObserver>> =
        const { std::cell::RefCell::new(None) };
}

/// Run `work` while every stage child this thread starts is reported to `observer` as
/// `(pid, program)`. Callers that track who is computing (the Study scheduler) need the
/// model process, not their own PID. Observers do not nest; the previous one is restored.
pub fn observe_spawns<T>(
    observer: impl FnMut(u32, &Path) + 'static,
    work: impl FnOnce() -> T,
) -> T {
    let previous = SPAWN_OBSERVER.with(|slot| slot.replace(Some(Box::new(observer))));
    struct Restore(Option<Option<SpawnObserver>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            if let Some(previous) = self.0.take() {
                SPAWN_OBSERVER.with(|slot| *slot.borrow_mut() = previous);
            }
        }
    }
    let _restore = Restore(Some(previous));
    work()
}

fn report_spawn(pid: u32, program: &Path) {
    SPAWN_OBSERVER.with(|slot| {
        if let Some(observer) = slot.borrow_mut().as_mut() {
            observer(pid, program);
        }
    });
}

/// `ETXTBSY`（Linux/macOS 都是 26）：可执行文件仍有进程以写模式打开着。
/// Windows 上 26 是别的错误，所以只在 unix 上认它。
const TEXT_FILE_BUSY: i32 = 26;

/// 撞上 `Text file busy` 就短暂退避后重试，最多 8 次（累计约 0.7 s）。
///
/// 写完一个可执行文件、关掉句柄之后，同进程的另一个线程若恰好在 fork，
/// 子进程会带着那个写句柄的副本，直到它自己 exec（`O_CLOEXEC` 那时才生效）。
/// 这段窗口里 exec 同一个 inode 就报 ETXTBSY —— 改名换路径也没用，inode 没变。
/// Ubuntu CI 上 colm-kernel 的并行测试就这么偶发失败过；桌面端一边安装内核
/// 一边起别的子进程，也有同样的窗口。窗口只有微秒级，重试就够了。
fn retry_text_file_busy<T>(mut spawn: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    let mut attempt = 0u64;
    loop {
        match spawn() {
            Err(e) if cfg!(unix) && e.raw_os_error() == Some(TEXT_FILE_BUSY) && attempt < 8 => {
                attempt += 1;
                std::thread::sleep(std::time::Duration::from_millis(20 * attempt));
            }
            result => return result,
        }
    }
}

/// 一段跑完之后知道的一切。
#[derive(Debug)]
pub struct StageReport {
    /// 实际启动的命令；由最终 Command 提取，不另行推测 launcher。
    pub execution: serde_json::Value,
    pub stage: Stage,
    pub outcome: Outcome,
    /// 日志落盘的位置。失败时报给用户看的就是它。
    pub log: PathBuf,
    /// CoLM 在这一段里声明的静默覆盖。
    pub overrides: Vec<Override>,
}

impl StageReport {
    pub fn succeeded(&self) -> bool {
        matches!(self.outcome, Outcome::Succeeded)
    }
}

/// 跑一段，只在结束时拿到全部输出。
///
/// `artifacts` 是这一段必须产出的文件，交给 `adjudicate` 做硬校验 ——
/// 必须列到**文件**，不能只列目录：目录在程序写任何东西之前就已存在，
/// 于是「跑完了但什么都没写」恰好抓不到。
pub fn run_stage(
    kernel: &Kernel,
    stage: Stage,
    namelist: &Path,
    work: &Path,
    artifacts: &[PathBuf],
) -> Result<StageReport> {
    run_stage_streaming(kernel, stage, namelist, work, artifacts, &mut |_| {})
}

/// 同上，但每读到 stdout 的一行就交给 `on_line` 一次。
///
/// **为什么需要它。** `colm.x` 在一次 528 步的运行里打出 5330 行，其中
/// 528 行是 `TIMESTEP = n | DATE = ...`；GUI 的进度条与日志窗全靠它们。
/// 用 `Command::output()` 的话这些行要等整段跑完才一起到达，进度条从
/// 0 直接跳到 100，日志窗在运行期间一片空白 —— 界面那边的限流、批量发送、
/// `TIMESTEP` 解析全都建在一个永远不会按时到达的输入上。
///
/// 传给 `on_line` 的是**去掉行尾换行的一行**；写进日志的仍是原始字节，
/// 逐字节与 `Command::output()` 那条路相同（下面按 `read_until` 收，
/// 保留行尾符，不重新拼接）。
///
/// stderr 由一个单独的线程读到底。**必须是单独的线程**：两个管道都由本进程
/// 读，如果先把 stdout 读完再读 stderr，子进程在 stderr 管道写满时就会阻塞，
/// 而本进程正等着一个再也不会来的 stdout —— 双方各等各的。
/// 代价是 stderr 不参与逐行回调，它整块在末尾追加。这是可以接受的：
/// gfortran 的运行时错误意味着这一段已经结束了，没有「实时」可言。
/// Windows 上不让子进程弹出自己的控制台窗口。
///
/// **一次运行会起四个进程**：界面起 `colm-cli`，它再依次起 `mksrfdata.x`、
/// `mkinidata.x`、`colm.x`。四个都是控制台程序，而 Windows 默认给控制台
/// 程序开一个新窗口 —— 于是点一次「运行」，屏幕上会闪出四个黑框，
/// 其中跑模型那个还会停留几分钟，关掉它就把模型杀了。
///
/// `CREATE_NO_WINDOW` = 0x0800_0000。不用 `DETACHED_PROCESS`：
/// 那个会让子进程脱离作业对象，界面退出时模型还在后台跑。
///
/// 非 Windows 平台是恒等函数 —— **判断放在这里而不是每个调用点**，
/// 否则四处各写一遍 `#[cfg(windows)]`，漏掉一处就是一个只在 Windows 上
/// 看得见的窗口，而开发机上永远复现不出来。
pub fn no_console(cmd: &mut std::process::Command) -> &mut std::process::Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    cmd
}

/// GUI 启动的顶层 `colm-cli` 放进自己的进程组。
///
/// 用户点取消时，界面可以按这个进程组杀掉 `colm-cli` 与它正在跑的
/// `mksrfdata.x`/`mkinidata.x`/`colm.x`，而不是只杀父进程留下 Fortran 孤儿。
/// Windows 走 `taskkill /T`，这里只保留不弹黑框的标志。
pub fn top_level_sidecar(cmd: &mut std::process::Command) -> &mut std::process::Command {
    no_console(cmd);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    cmd
}

/// RangeCheck 的逐变量播报里**不带异常标记**的那些行。
///
/// 实测一次 11 年的 AT-Neu：2208 万行，占 `colm.log` 2.0 GB 的绝大部分。
/// 90 个站点就是 180 GB —— 而且这些字节先在内存里攒成一个 `String` 才落盘。
///
/// **丢掉它们是无损的。** `MOD_RangeCheck.F90:262-270` 在越界或出现 NAN 时
/// 往同一行尾部追加 ` with NAN` / ` Out of Range!`，而带标记的行**不满足**
/// 这里的判据、会原样留下；`case.nml` 里打开 `DEF_USE_CoLMDEBUG` 的话，
/// `MOD_RangeCheck.F90:295` 还会直接 `CoLM_stop` 把运行终止掉 ——
/// 所以一次异常既进日志也让运行失败，两条路都不依赖这些播报行。
///
/// `RangeCheck`/`CoLMDEBUG` 本身也是运行时开关了（`DEF_USE_RangeCheck` /
/// `DEF_USE_CoLMDEBUG`，`MOD_Namelist.F90`，默认 `.false.`），不是编译期宏——
/// 默认设置下这个函数基本不会遇到匹配的行，因为内核压根不打印它们；
/// 用户在 `case.nml` 里打开调试之后，丢弃这段逻辑才会真正派上用场。
///
/// 判据取「以 `)` 收尾」而不是只看前缀：范围那一对括号是格式串的最后一项，
/// 带标记的行一定在它后面还有字符。往**留下**的方向偏 ——
/// 少删一行只是日志大一点，多删一行可能删掉唯一的线索。
pub fn is_benign_rangecheck(line: &str) -> bool {
    let t = line.trim_end();
    let t = t.trim_start();
    // 两种前缀：`MOD_RangeCheck.F90:148` 是 block（栅格），其余是 vector。
    // block 那个中间是**两个空格**，照抄不改。
    (t.starts_with("Check vector data:") || t.starts_with("Check block  data:"))
        && t.ends_with(')')
        && !t.contains("Out of Range")
        && !t.contains("NAN")
}

pub fn run_stage_streaming(
    kernel: &Kernel,
    stage: Stage,
    namelist: &Path,
    work: &Path,
    artifacts: &[PathBuf],
    on_line: &mut dyn FnMut(&str),
) -> Result<StageReport> {
    run_stage_streaming_ranks(kernel, stage, namelist, work, artifacts, 1, on_line)
}

/// MPI 启动：每个 rank 执行同一个程序和同一份 namelist；Flat 或 grouped 的
/// master/io/worker 角色由 CoLM 内核在运行时划分。MPI 内核即使只有一个 rank
/// 也必须经 launcher 启动。
pub fn run_stage_streaming_ranks(
    kernel: &Kernel,
    stage: Stage,
    namelist: &Path,
    work: &Path,
    artifacts: &[PathBuf],
    ranks: usize,
    on_line: &mut dyn FnMut(&str),
) -> Result<StageReport> {
    let exe = kernel.program(stage.program());
    let uses_mpi = kernel.manifest.macros.iter().any(|item| item == "USEMPI");
    run_stage_streaming_with_command(
        kernel,
        stage,
        &exe,
        namelist,
        work,
        artifacts,
        &[],
        ranks,
        uses_mpi,
        false,
        on_line,
    )
}

/// Run one serial preprocessor selected by the caller instead of the Fortran
/// executable stored in the kernel.  The model stage always stays bound to the
/// verified kernel; this is only for the Rust mksrfdata/mkinidata replacements.
#[allow(clippy::too_many_arguments)]
pub fn run_stage_streaming_with_executable(
    kernel: &Kernel,
    stage: Stage,
    executable: &Path,
    namelist: &Path,
    work: &Path,
    artifacts: &[PathBuf],
    arguments: &[String],
    on_line: &mut dyn FnMut(&str),
) -> Result<StageReport> {
    run_stage_streaming_with_command(
        kernel, stage, executable, namelist, work, artifacts, arguments, 1, false, false, on_line,
    )
}

/// 用外部 launcher（`COLM_MPIEXEC`/`COLM_MPIEXEC_ARGS`，例如 `srun`）启动一个普通可执行文件，
/// 每个 rank 跑同一份 namelist。Rust 引擎的多进程走这里：它不链接 MPI，只认 `SLURM_*` 等环境变量。
#[allow(clippy::too_many_arguments)]
pub fn run_stage_streaming_external_ranks(
    kernel: &Kernel,
    stage: Stage,
    executable: &Path,
    namelist: &Path,
    work: &Path,
    artifacts: &[PathBuf],
    arguments: &[String],
    ranks: usize,
    on_line: &mut dyn FnMut(&str),
) -> Result<StageReport> {
    anyhow::ensure!(
        ranks > 1,
        "an external launcher is only needed for more than one rank"
    );
    run_stage_streaming_with_command(
        kernel, stage, executable, namelist, work, artifacts, arguments, ranks, false, true,
        on_line,
    )
}

#[allow(clippy::too_many_arguments)]
fn run_stage_streaming_with_command(
    kernel: &Kernel,
    stage: Stage,
    exe: &Path,
    namelist: &Path,
    work: &Path,
    artifacts: &[PathBuf],
    extra_args: &[String],
    ranks: usize,
    uses_mpi: bool,
    external_launcher: bool,
    on_line: &mut dyn FnMut(&str),
) -> Result<StageReport> {
    let (program, args) = launch_command(
        exe,
        namelist,
        extra_args,
        ranks,
        uses_mpi,
        external_launcher,
    )?;
    let mut cmd = Command::new(&program);
    configure_preprocessor_run(&mut cmd, stage, external_launcher)?;
    let hdf5_file_locking = std::env::var_os("HDF5_USE_FILE_LOCKING");
    configure_hdf5_file_locking(&mut cmd, hdf5_file_locking.as_deref());
    configure_kernel_runtime(&mut cmd, exe, uses_mpi)?;
    no_console(&mut cmd)
        .args(args)
        .current_dir(work)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let execution = execution_description(&cmd, stage, ranks, uses_mpi || external_launcher);
    let mut child = retry_text_file_busy(|| cmd.spawn())
        .with_context(|| format!("failed to spawn {}", program.display()))?;
    report_spawn(child.id(), &program);

    let mut err_pipe = child.stderr.take().context("no stderr pipe")?;
    let errs = std::thread::spawn(move || {
        let mut raw = Vec::new();
        let _ = err_pipe.read_to_end(&mut raw);
        raw
    });

    let mut text = String::new();
    let mut muted = 0usize;
    let mut terminated_after_success = false;
    {
        let out = child.stdout.take().context("no stdout pipe")?;
        let mut reader = BufReader::new(out);
        let mut raw = Vec::new();
        while reader.read_until(b'\n', &mut raw).unwrap_or(0) > 0 {
            let chunk = String::from_utf8_lossy(&raw);
            let line = chunk.trim_end_matches(['\n', '\r']);
            // 无异常标记的 RangeCheck 播报既不进日志也不进回调。
            // **两处一起挡**：日志是 2 GB 的那一半，回调是把这 2 GB
            // 逐行推过进程边界给界面、再由界面丢掉的那一半。
            if is_benign_rangecheck(line) {
                muted += 1;
                raw.clear();
                continue;
            }
            on_line(line);
            text.push_str(&chunk);

            // MSYS2 的 netCDF DLL 会在 AWS SDK 的进程退出清理里永久等待。
            // 成功标记是每个 CoLM 程序的最后一行，且文件都已关闭；此时终止
            // 进程只跳过坏掉的 DLL 析构，后面的错误标记与产物检查仍会执行。
            // ponytail: remove when MSYS2's netCDF no longer links the hanging AWS cleanup.
            if (kernel.manifest.platform.starts_with("MINGW")
                || kernel.manifest.platform.starts_with("UCRT64"))
                && line.contains(stage.success_marker())
                && child
                    .try_wait()
                    .context("cannot inspect the child")?
                    .is_none()
            {
                child
                    .kill()
                    .context("cannot terminate the completed child")?;
                terminated_after_success = true;
                break;
            }
            raw.clear();
        }
    }

    let status = child.wait().context("cannot wait for the child")?;
    let raw_err = errs
        .join()
        .map_err(|_| anyhow::anyhow!("stderr reader panicked"))?;
    let stderr = String::from_utf8_lossy(&raw_err);
    if !stderr.is_empty() {
        text.push_str("\n--- stderr ---\n");
        text.push_str(&stderr);
    }

    // 说出丢了多少。**静默地少掉 2200 万行，与「这一段没做范围检查」
    // 在日志上长得一样** —— 而那两件事完全不同。
    if muted > 0 {
        text.push_str(&format!(
            "\n--- {muted} 行无异常的 RangeCheck 播报未记入本日志。\n带 NAN / Out of Range 标记的行一律保留；\ncase.nml 里打开了 DEF_USE_CoLMDEBUG 的话，那种行还会直接终止运行。---\n"
        ));
    }

    let log = work.join(format!("{}.log", stage.program()));
    std::fs::write(&log, text.as_bytes())
        .with_context(|| format!("cannot write {}", log.display()))?;

    Ok(StageReport {
        execution,
        stage,
        outcome: adjudicate(
            stage,
            if terminated_after_success {
                Some(0)
            } else {
                status.code()
            },
            &text,
            artifacts,
        ),
        log,
        overrides: extract(&text),
    })
}

fn execution_description(
    command: &Command,
    stage: Stage,
    ranks: usize,
    launched: bool,
) -> serde_json::Value {
    let rayon = command
        .get_envs()
        .find(|(key, _)| *key == std::ffi::OsStr::new("RAYON_NUM_THREADS"))
        .map(|(_, value)| value.map(|value| value.to_string_lossy().into_owned()))
        .unwrap_or_else(|| {
            std::env::var_os("RAYON_NUM_THREADS").map(|value| value.to_string_lossy().into_owned())
        });
    let requested = rayon
        .as_deref()
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|value| *value > 0);
    serde_json::json!({
        "stage": stage.program(),
        "program": command.get_program().to_string_lossy(),
        "args": command.get_args().map(|arg| arg.to_string_lossy().into_owned()).collect::<Vec<_>>(),
        "launcher_used": launched,
        "ranks": ranks,
        "rayon_num_threads": rayon,
        "thread_mode": if requested.is_some() { "explicit" } else { "auto" },
        "requested_threads": requested,
        "available_parallelism": std::thread::available_parallelism().ok().map(|count| count.get()),
    })
}

fn launch_command(
    exe: &Path,
    namelist: &Path,
    extra_args: &[String],
    ranks: usize,
    uses_mpi: bool,
    external_launcher: bool,
) -> Result<(PathBuf, Vec<String>)> {
    anyhow::ensure!(ranks > 0, "MPI rank count must be at least 1");
    if !uses_mpi && !external_launcher {
        anyhow::ensure!(ranks == 1, "non-MPI kernels only support one rank");
        let mut args = vec![namelist.to_string_lossy().into_owned()];
        args.extend_from_slice(extra_args);
        return Ok((exe.to_path_buf(), args));
    }
    let program = std::env::var_os("COLM_MPIEXEC")
        .map(PathBuf::from)
        .or_else(|| bundled_mpi_root(exe).and_then(|root| bundled_mpiexec(&root)))
        .unwrap_or_else(|| PathBuf::from("mpiexec"));
    let mut args: Vec<String> = std::env::var("COLM_MPIEXEC_ARGS")
        .ok()
        .map(|value| value.split_whitespace().map(str::to_owned).collect())
        .unwrap_or_default();
    args.extend([
        "-n".into(),
        ranks.to_string(),
        exe.to_string_lossy().into_owned(),
        namelist.to_string_lossy().into_owned(),
    ]);
    args.extend_from_slice(extra_args);
    Ok((program, args))
}

/// SMB/NAS 上的 netCDF-4 forcing 是只读输入；HDF5 的 POSIX 文件锁在这类
/// 挂载上并不可靠，多个 MPI rank 同时打开同一个月文件会报笼统的 HDF error。
/// 用户显式设置时优先，默认关闭锁以兼容共享只读资料库。
fn configure_hdf5_file_locking(cmd: &mut Command, inherited: Option<&std::ffi::OsStr>) {
    if inherited.is_none() {
        cmd.env("HDF5_USE_FILE_LOCKING", "FALSE");
    }
}

fn configure_preprocessor_run(cmd: &mut Command, stage: Stage, external: bool) -> Result<()> {
    if stage == Stage::MkSrfData && external {
        static SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let time = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos();
        let sequence = SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        cmd.env(
            "COLM_PREPROCESS_RUN_ID",
            format!("{}-{time}-{sequence}", std::process::id()),
        );
    }
    Ok(())
}

fn bundled_mpi_root(exe: &Path) -> Option<PathBuf> {
    let root = exe.parent()?.parent()?.join("_runtime");
    root.is_dir().then_some(root)
}

fn bundled_mpiexec(root: &Path) -> Option<PathBuf> {
    ["mpiexec", "mpiexec.exe"]
        .into_iter()
        .map(|name| root.join("bin").join(name))
        .find(|path| path.is_file())
}

fn configure_kernel_runtime(cmd: &mut Command, exe: &Path, uses_mpi: bool) -> Result<()> {
    let Some(root) = bundled_mpi_root(exe) else {
        return Ok(());
    };
    let lib = root.join("lib");
    // Linux serial presets also link to the bundled NetCDF and Fortran libraries.
    #[cfg(target_os = "linux")]
    prepend_env_path(cmd, "LD_LIBRARY_PATH", &lib)?;
    if !uses_mpi {
        return Ok(());
    }
    prepend_env_path(cmd, "PATH", &root.join("bin"))?;
    #[cfg(target_os = "macos")]
    {
        prepend_env_path(cmd, "DYLD_LIBRARY_PATH", &lib)?;
        prepend_env_path(cmd, "DYLD_FALLBACK_LIBRARY_PATH", &lib)?;
    }
    cmd.env("OPAL_PREFIX", &root)
        .env("PRTE_PREFIX", &root)
        .env("PMIX_PREFIX", &root)
        .env("OMPI_MCA_component_path", lib.join("openmpi"));
    Ok(())
}

fn prepend_env_path(cmd: &mut Command, name: &str, first: &Path) -> Result<()> {
    let mut paths = vec![first.to_path_buf()];
    if let Some(current) = std::env::var_os(name) {
        paths.extend(std::env::split_paths(&current));
    }
    cmd.env(
        name,
        std::env::join_paths(paths).with_context(|| format!("cannot construct {name}"))?,
    );
    Ok(())
}

#[cfg(test)]
#[path = "run_tests.rs"]
mod run_tests;

#[cfg(test)]
mod spawn_observer_tests {
    use super::*;

    #[test]
    #[cfg(unix)]
    fn a_busy_executable_is_retried_and_other_errors_are_not() {
        let mut calls = 0;
        let ok = retry_text_file_busy(|| {
            calls += 1;
            if calls < 3 {
                Err(std::io::Error::from_raw_os_error(TEXT_FILE_BUSY))
            } else {
                Ok(calls)
            }
        });
        assert_eq!(ok.expect("third attempt"), 3);

        let mut calls = 0;
        let missing = retry_text_file_busy(|| -> std::io::Result<()> {
            calls += 1;
            Err(std::io::ErrorKind::NotFound.into())
        });
        assert_eq!(missing.unwrap_err().kind(), std::io::ErrorKind::NotFound);
        assert_eq!(calls, 1);

        let mut calls = 0;
        let busy = retry_text_file_busy(|| -> std::io::Result<()> {
            calls += 1;
            Err(std::io::Error::from_raw_os_error(TEXT_FILE_BUSY))
        });
        assert_eq!(busy.unwrap_err().raw_os_error(), Some(TEXT_FILE_BUSY));
        assert_eq!(calls, 9);
    }

    #[test]
    fn spawns_are_reported_only_inside_the_observed_work_and_observers_restore() {
        let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        report_spawn(1, Path::new("/outside"));
        let outer = seen.clone();
        observe_spawns(
            move |pid, program| outer.borrow_mut().push((pid, program.to_path_buf())),
            || {
                report_spawn(7, Path::new("/bin/colm-rs"));
                let inner = std::rc::Rc::new(std::cell::RefCell::new(0));
                let counted = inner.clone();
                observe_spawns(
                    move |_, _| *counted.borrow_mut() += 1,
                    || report_spawn(8, Path::new("/bin/mksrfdata-rs")),
                );
                assert_eq!(*inner.borrow(), 1);
                report_spawn(9, Path::new("/bin/mkinidata-rs"));
            },
        );
        report_spawn(10, Path::new("/after"));
        assert_eq!(
            *seen.borrow(),
            vec![
                (7, PathBuf::from("/bin/colm-rs")),
                (9, PathBuf::from("/bin/mkinidata-rs"))
            ]
        );
    }
}
