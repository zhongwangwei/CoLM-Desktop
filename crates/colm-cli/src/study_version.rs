//! 研究用哪一版模型（界面“运行方式”里的模型版本）。
//!
//! 研究第一次以 `study-run --model-version NAME` 运行时，把那个修改版**拍成快照**：它的 `colm-cli`、`colm-rs` 与两个
//! Rust 前处理（改过 Fortran 时连同它的内核）复制到研究目录的 `version/` 下，记进 `model-version.json`。之后续跑、
//! 重试都用这份快照——工作区里接着改代码、重编，不会让一个研究的成员混着两版程序跑完。
//!
//! 版本记在单独的文件里而不是研究设定里：设定是 `deny_unknown_fields`，交给修改版自己的 `colm-cli` 去跑时它未必
//! 认得新字段。交出去的那个进程带着 [`DELEGATED_ENV`]，不会再按这个文件转交一次。

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::study;

pub(crate) const FILE: &str = "model-version.json";
pub(crate) const DELEGATED_ENV: &str = "COLM_STUDY_BY_PARENT";

#[cfg(test)]
thread_local! {
    static TEST_DELEGATED_OVERRIDE: std::cell::Cell<Option<bool>> =
        const { std::cell::Cell::new(None) };
}

#[cfg(test)]
fn is_delegated() -> bool {
    TEST_DELEGATED_OVERRIDE
        .with(std::cell::Cell::get)
        .unwrap_or_else(|| std::env::var_os(DELEGATED_ENV).is_some())
}

#[cfg(not(test))]
fn is_delegated() -> bool {
    std::env::var_os(DELEGATED_ENV).is_some()
}
/// 快照里的程序：编排、主循环、两个前处理。
const PROGRAMS: [&str; 4] = ["colm-cli", "colm-rs", "mksrfdata-rs", "mkinidata-rs"];

/// 研究固定下来的模型版本。
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub(crate) struct Pinned {
    pub name: String,
    pub head: String,
    pub base_commit: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub based_on: Option<String>,
    pub touches: colm_workspace::version::Touches,
    /// 快照里的 `colm-cli`。
    pub cli: PathBuf,
    /// 用哪个内核：改过 Fortran 时是快照里的那份，否则是正式内核。
    pub kernel: PathBuf,
    pub pinned_unix: i64,
    #[serde(default)]
    pub model_revision: Option<colm_model::FrozenRevision>,
    #[serde(default)]
    pub model_root: Option<PathBuf>,
}

fn exe(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_owned()
    }
}

pub(crate) fn pinned(study_dir: &Path) -> Result<Option<Pinned>> {
    let path = study_dir.join(FILE);
    if !path.is_file() {
        return Ok(None);
    }
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    Ok(Some(serde_json::from_str(&text)?))
}

/// 研究有没有任何任务开始过（开始过就不能再换版本）。建研究时成员已经落成算例（`Materialized`），那还不算开始。
fn started(study_dir: &Path) -> Result<bool> {
    use study::state::TaskStatus;
    let Some(state) = study::runner::status_state(study_dir)? else {
        return Ok(false);
    };
    Ok(state
        .tasks
        .values()
        .any(|task| !matches!(task.status, TaskStatus::Pending | TaskStatus::Materialized)))
}

fn copy_dir(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

/// 把修改版拍成快照，写 `model-version.json`。
fn pin(
    study_dir: &Path,
    readiness: &colm_workspace::version::Readiness,
    official_kernel: &Path,
) -> Result<Pinned> {
    let dest = study_dir.join("version");
    let bin = dest.join("bin");
    let _ = std::fs::remove_dir_all(&dest);
    std::fs::create_dir_all(&bin)?;
    let source_bin = readiness
        .cli
        .parent()
        .context("the version's colm-cli has no directory")?;
    for program in PROGRAMS {
        let from = source_bin.join(exe(program));
        std::fs::copy(&from, bin.join(exe(program)))
            .with_context(|| format!("cannot snapshot {}", from.display()))?;
    }
    let kernel = if readiness.kernel != official_kernel {
        let to = dest.join("kernel");
        copy_dir(&readiness.kernel, &to)?;
        to
    } else {
        official_kernel.to_path_buf()
    };
    let pinned = Pinned {
        name: readiness.name.clone(),
        head: readiness.head.clone(),
        base_commit: readiness.base_commit.clone(),
        note: readiness.note.clone(),
        based_on: readiness.based_on.clone(),
        touches: readiness.touches,
        cli: bin.join(exe("colm-cli")),
        kernel,
        pinned_unix: crate::provenance::now() as i64,
        model_revision: None,
        model_root: None,
    };
    std::fs::write(study_dir.join(FILE), serde_json::to_string_pretty(&pinned)?)?;
    Ok(pinned)
}

/// 这次 `study-run` 用哪一版：已经固定过就用固定的（再给别的版本名就报错）；没固定过、给了修改版名、研究还没开始
/// 跑，就检查就绪并拍快照；其余情况是官方版（`None`）。
pub(crate) fn ensure(
    study_dir: &Path,
    requested: Option<&str>,
    workspace_root: &Path,
    engine: &str,
    preprocessors: &str,
    official_kernel: &Path,
) -> Result<Option<Pinned>> {
    let requested = requested.filter(|name| !name.is_empty());
    let result = match (pinned(study_dir)?, requested) {
        (Some(pinned), Some(name)) if name != pinned.name => bail!(
            "this Study was started with model version {}; it cannot switch to {name}. Create a new Study for another version",
            pinned.name
        ),
        (Some(pinned), _) => Ok(Some(pinned)),
        (None, None | Some("official")) => Ok(None),
        (None, Some(name)) => {
            if started(study_dir)? {
                bail!(
                    "this Study was started with the official version; it cannot switch to {name}. Create a new Study for another version"
                );
            }
            let readiness = crate::provenance::resolve(
                workspace_root,
                name,
                engine,
                preprocessors,
                official_kernel,
            )?;
            pin(study_dir, &readiness, official_kernel).map(Some)
        }
    }?;
    if let Some(pinned) = result.as_ref().filter(|p| p.model_revision.is_none()) {
        // A successful pin remains usable even if its history needs repair on the next run.
        if let Err(error) = record_pin(study_dir, workspace_root, pinned) {
            eprintln!("warning: study snapshot is saved, but its workspace ledger could not be updated: {error:#}");
        }
    }
    Ok(result)
}

fn record_pin(study_dir: &Path, workspace_root: &Path, pinned: &Pinned) -> Result<()> {
    let workspace = colm_workspace::Workspace::open(workspace_root, &pinned.name)?;
    let id = study_dir
        .file_name()
        .context("study directory has no name")?
        .to_string_lossy();
    colm_workspace::studies::append(
        &workspace,
        study_dir,
        &id,
        &pinned.head,
        "local",
        pinned.pinned_unix.max(0) as u64,
    )
}

/// 交给快照里的 `colm-cli` 跑这个研究。`args` 是去掉了版本与内核参数的 `study-run` 原参数（不含子命令）。
pub(crate) fn delegate(pinned: &Pinned, args: &[String]) -> Result<i32> {
    crate::require_forcing_exclusion(&pinned.cli)?;
    let status = std::process::Command::new(&pinned.cli)
        .arg("study-run")
        .args(args)
        .arg("--kernel")
        .arg(&pinned.kernel)
        .env(DELEGATED_ENV, "1")
        .env("COLM_AUDIT_BY_PARENT", "1")
        .status()
        .with_context(|| format!("cannot start {}", pinned.cli.display()))?;
    Ok(status.code().unwrap_or(1))
}

/// 会按当前程序重算 provenance 的身份敏感命令：写回模型版本、提交/取回远程研究、单侧证据核验，
/// 以及单研究的复制。它们都读研究 pin；写回/核验/复制在 pin 到冻结模型修订时会调用
/// `verify_frozen_inputs`：参数目录与来源哈希编在程序里，pin 到旧修订后由当前程序重算会与 pin
/// 时不同，输入被误报成变了（#6b，P1-8 同类）。`study-clone` 只在 pin 带 `model_revision` 时重算，
/// 但它同样读 pin 并复制版本目录，仍整条转交，保证复制与将来运行用的是同一份程序。
///
/// `study-compare` 有两个研究目录、`hybrid-fit` 有一个逗号分隔的 `--studies` 列表，不能按
/// “第一条位置参数”取研究；它们由 [`comparison_decision`] 与 [`hybrid_fit_decision`] 单独判定。
const PINNED_CLI_COMMANDS: [&str; 7] = [
    "study-save-version",
    "model-import-study",
    "remote-study-run",
    "remote-study-fetch",
    "study-verified-side",
    "study-verify-comparison",
    "study-clone",
];

/// 这些命令从哪取研究目录。各入口的实际读法不同，不能统一按位置参数取。
fn pinned_command_study_dir(command: &str, opts: &crate::Opts) -> Option<PathBuf> {
    if !PINNED_CLI_COMMANDS.contains(&command) {
        return None;
    }
    if command == "model-import-study" {
        opts.get("--study-dir").map(PathBuf::from)
    } else {
        opts.positional.first().map(PathBuf::from)
    }
}

/// `hybrid-fit` 的 `--studies` 是一个逗号分隔的列表（GUI 在 `hybrid_fit_args` 里也这样拼），
/// 不是重复的 `--study-dir`。与 `cmd_hybrid_fit` 的读法保持一致，否则判定看的研究和真正
/// 喂给特征提取的研究不是同一批。
fn hybrid_study_dirs(opts: &crate::Opts) -> Vec<PathBuf> {
    opts.get("--studies")
        .map(|value| {
            value
                .split(',')
                .map(str::trim)
                .filter(|study| !study.is_empty())
                .map(PathBuf::from)
                .collect()
        })
        .unwrap_or_default()
}

/// 整条命令该由哪份 `colm-cli` 执行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PinnedCommand {
    /// 当前程序执行，行为不变。
    Local,
    /// 整条命令交给这份程序（研究 pin 指向它）。
    Delegate(PathBuf),
    /// 命令横跨多个研究，而它们的 pin 不一致：没有哪一份程序能同时核验所有输入。
    /// 携带给调用方的可行动原因；这不是“可以退回本地执行”的情况。
    Refuse(String),
}

fn ensure_pinned_program(pin: &Pinned) -> Result<()> {
    anyhow::ensure!(
        pin.cli.is_file(),
        "this Study was created with model version {} whose colm-cli is missing at {}; restore that version's program or create the Study again",
        pin.name,
        pin.cli.display()
    );
    Ok(())
}

/// 写回研究成员的两条命令。成员都放在 `--member` 里，缺省由命令自己解析成 `best`。
const MEMBER_WRITE_BACK_COMMANDS: [&str; 2] = ["study-save-version", "model-import-study"];

/// manifest 里与成员身份有关的两项：研究 id（核对检查点属于同一个研究）与基线成员。
struct ManifestIdentity {
    id: Option<String>,
    baseline: Option<String>,
    kind: Option<String>,
}

/// 只扫 manifest 的 `id` 与 `members[].baseline`，不反序列化整份 `StudySpec`：manifest 由 pin 时
/// 那份程序写成，字段可能比当前结构旧；为了一个布尔位把 spec 整份校验一遍，会把“能确认的基线”
/// 读成“读不出来”，进而多拒绝一类本来安全的写回。
fn manifest_identity(study_dir: &Path) -> ManifestIdentity {
    let value = std::fs::read_to_string(study_dir.join("manifest.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok());
    let Some(value) = value else {
        return ManifestIdentity {
            id: None,
            baseline: None,
            kind: None,
        };
    };
    let id = value
        .get("id")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);
    let baseline = value
        .get("members")
        .and_then(serde_json::Value::as_array)
        .and_then(|members| {
            members.iter().find_map(|member| {
                if member.get("baseline").and_then(serde_json::Value::as_bool) != Some(true) {
                    return None;
                }
                member
                    .get("id")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned)
            })
        });
    let kind = value
        .get("spec")
        .and_then(|spec| spec.get("kind"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);
    ManifestIdentity { id, baseline, kind }
}

/// 检查点里记的最优成员。manifest 读得到 id 时要求与检查点一致：复用或搬来的检查点不能替
/// 另一个研究作证，宁可当作读不出 best。
fn best_member_in_state(study_dir: &Path, manifest_id: Option<&str>) -> Option<String> {
    let loaded = study::checkpoint::load_latest::<study::state::StudyState>(
        &study_dir.join("checkpoints/state"),
    )
    .ok()??;
    if manifest_id.is_some_and(|id| id != loaded.payload.study_id) {
        return None;
    }
    loaded.payload.best_member
}

/// 旧程序不会按成员在服务器上核验：`--member` 是上一批给当前程序加的。
///
/// 研究 pin 到别的 `colm-cli` 时整条命令会被转交，那个程序只走 best/baseline 的旧路径。请求
/// 别的成员时不能把“旧程序照跑”当成核验成功，必须在起子进程、读 SSH 凭据之前拒绝：写回的是
/// 模型版本，弱核验的后果要等到复现结果不对才发现。best/baseline 与未指定成员保持原有转交。
fn member_write_back_refusal(
    command: &str,
    opts: &crate::Opts,
    study_dir: &Path,
    pin: &Pinned,
) -> Option<String> {
    if !MEMBER_WRITE_BACK_COMMANDS.contains(&command) {
        return None;
    }
    // 未指定成员由旧程序解析成 best；字面量 `best` 也由它当场解析，不需要这里的检查点。
    let member = opts.get("--member")?;
    if member == "best" {
        return None;
    }
    let identity = manifest_identity(study_dir);
    if identity.kind.as_deref() == Some("uncertainty") {
        // 不确定性研究本来就没有"最优成员"语义，远程按成员核验只服务率定；
        // 旧 pin 程序对它的成员写回不做 best/baseline 比较，不应因此拒绝。
        return None;
    }
    if identity.baseline.as_deref() == Some(member.as_str()) {
        return None;
    }
    let best = best_member_in_state(study_dir, identity.id.as_deref());
    if best.as_deref() == Some(member.as_str()) {
        return None;
    }
    Some(if best.is_some() {
        format!(
            "this Study is bound to the model-version program {}, which does not verify a member other than best or baseline on the server (the current program would pass it as --member, but the pinned program is not given that flag); member {member} would therefore be written back after the weaker state-only verification; write back the best or baseline member instead, or rebuild the Study with the current program and run it again",
            pin.name
        )
    } else {
        format!(
            "cannot confirm from the Study state at {} whether member {member} is the best or baseline member (the state is missing, unreadable, or records no best member); this Study is bound to the model-version program {}, which only verifies best and baseline members on the server, so writing back another member would silently use the weaker state-only verification; restore the Study state, write back the best or baseline member, or rebuild the Study with the current program and run it again",
            study_dir.join("checkpoints/state").display(),
            pin.name
        )
    })
}

/// 单研究命令：pin 为空或就是当前程序时本地执行；否则先看写回成员是否旧程序能按成员核验，
/// 再决定整条转交还是拒绝。
fn single_study_decision(
    command: &str,
    opts: &crate::Opts,
    current_exe: &Path,
) -> Result<PinnedCommand> {
    let Some(study_dir) = pinned_command_study_dir(command, opts) else {
        return Ok(PinnedCommand::Local);
    };
    let Some(pin) = pinned(&study_dir)? else {
        return Ok(PinnedCommand::Local);
    };
    if same_program(&pin.cli, current_exe) {
        return Ok(PinnedCommand::Local);
    }
    ensure_pinned_program(&pin)?;
    if let Some(reason) = member_write_back_refusal(command, opts, &study_dir, &pin) {
        return Ok(PinnedCommand::Refuse(reason));
    }
    Ok(PinnedCommand::Delegate(pin.cli))
}

/// `study-compare` 两侧分别绑定哪份程序。
///
/// 两侧都空/当前 → 本地；两侧相同且不是当前 → 交给那一份；否则拒绝：任何一份 CLI 都只会用
/// 自己的参数目录与来源哈希去核验**两侧**，用其中一侧的程序校验另一侧就是静默换证据来源。
/// 按侧各起一个进程再合并是另一条路（GUI 的 `verified_study_side` 已经这样做），本命令不
/// 假装能做到。
fn comparison_decision(opts: &crate::Opts, current_exe: &Path) -> Result<PinnedCommand> {
    let (Some(left_dir), Some(right_dir)) = (opts.positional.first(), opts.positional.get(1))
    else {
        // 少一个目录时让 `study-compare` 自己的参数校验报错，不在这里抢先翻译成 pin 错误。
        return Ok(PinnedCommand::Local);
    };
    let left = pinned(Path::new(left_dir))?;
    let right = pinned(Path::new(right_dir))?;
    let left_cli = left
        .as_ref()
        .map_or_else(|| current_exe.to_path_buf(), |pin| pin.cli.clone());
    let right_cli = right
        .as_ref()
        .map_or_else(|| current_exe.to_path_buf(), |pin| pin.cli.clone());
    if same_program(&left_cli, current_exe) && same_program(&right_cli, current_exe) {
        return Ok(PinnedCommand::Local);
    }
    if same_program(&left_cli, &right_cli) {
        if let Some(pin) = left.as_ref().or(right.as_ref()) {
            ensure_pinned_program(pin)?;
        }
        return Ok(PinnedCommand::Delegate(left_cli));
    }
    // 两侧绑定不同程序：比较两个模型版本本来就是受支持的功能（integration 测试
    // `two_model_versions_are_calibrated_with_the_same_design_and_compared`），而此时任何
    // 一份 CLI 都只代表自己那一版，不能替另一侧作证。保持原有本地路径：compare 会把
    // `inputs_verified`/`same_inputs` 降级为 false 并在结果里说明，而不是拒绝整个比较
    // （拒绝会让"比较两个版本"这个核心流程直接不可用）。
    Ok(PinnedCommand::Local)
}

/// `hybrid-fit` 会把所有 `--studies` 的特征拼成一个样本集，并在 `prepare_study` 里逐个调用
/// `verify_frozen_inputs`。全部相同且不是当前 → 交给那份程序；全部空/当前 → 本地；混合则拒绝：
/// 落到本地会拿当前程序校验旧研究的输入、去抽特征，落到任何一份旧程序又会用错另一批研究。
fn hybrid_fit_decision(opts: &crate::Opts, current_exe: &Path) -> Result<PinnedCommand> {
    let studies = hybrid_study_dirs(opts);
    if studies.is_empty() {
        // 参数缺失或为空时让 `hybrid-fit` 自己报错。
        return Ok(PinnedCommand::Local);
    }
    let mut programs = Vec::with_capacity(studies.len());
    let mut pins = Vec::with_capacity(studies.len());
    for study in &studies {
        let pin = pinned(study)?;
        programs.push(
            pin.as_ref()
                .map_or_else(|| current_exe.to_path_buf(), |pin| pin.cli.clone()),
        );
        pins.push(pin);
    }
    if programs
        .iter()
        .all(|program| same_program(program, current_exe))
    {
        return Ok(PinnedCommand::Local);
    }
    let first = &programs[0];
    if programs.iter().all(|program| same_program(program, first)) {
        // 走到这里 `first` 一定不是当前程序，所以至少有一条 pin。
        if let Some(pin) = pins.iter().flatten().next() {
            ensure_pinned_program(pin)?;
        }
        return Ok(PinnedCommand::Delegate(first.clone()));
    }
    let mut distinct: Vec<String> = Vec::new();
    for program in &programs {
        let text = program.display().to_string();
        if !distinct.contains(&text) {
            distinct.push(text);
        }
    }
    Ok(PinnedCommand::Refuse(format!(
        "hybrid-fit mixes Studies bound to different model-version programs ({}); feature extraction and frozen-input verification would use the wrong program for some Studies, so the fitted rows would mix revisions; put every Study on one model version revision, or rebuild them so their pins agree",
        distinct.join(", ")
    )))
}

/// 纯判定：只读 pin 文件与给定的当前程序，不启动进程、不读 stdin。拆出来是为了让调用方能在
/// 读远程凭据、起子进程之前拿到 `Refuse`，并且测试可以直接锁住“多条研究绑不同程序”的边界。
pub(crate) fn pinned_command_decision(
    command: &str,
    opts: &crate::Opts,
    current_exe: &Path,
) -> Result<PinnedCommand> {
    if command == "study-compare" {
        return comparison_decision(opts, current_exe);
    }
    if command == "hybrid-fit" {
        return hybrid_fit_decision(opts, current_exe);
    }
    single_study_decision(command, opts, current_exe)
}

/// 判定整条命令的归属。已经由父进程交出来的程序不再转交：它的 `current_exe` 可能不是 pin 里
/// 记的那条路径，再按 pin 转交会套娃。
pub(crate) fn pinned_command_plan(command: &str, opts: &crate::Opts) -> Result<PinnedCommand> {
    if is_delegated() {
        return Ok(PinnedCommand::Local);
    }
    let current =
        std::env::current_exe().context("cannot locate the running colm-cli executable")?;
    pinned_command_decision(command, opts, &current)
}

/// 转交整条命令：子命令、原位置参数、原 flags（含重复 flag 与原顺序），不重解释路径与值。
fn pinned_command_args(command: &str, opts: &crate::Opts) -> Vec<String> {
    let mut args = vec![command.to_owned()];
    args.extend(opts.positional.iter().cloned());
    for (flag, value) in &opts.flags {
        args.extend([flag.clone(), value.clone()]);
    }
    args
}

/// 用 [`PinnedCommand::Delegate`] 指定的程序执行整条命令，返回它的退出码。stdout/stderr 继承，
/// 输出直接交给调用方（GUI sidecar）；`auth_line` 是调用方从 stdin 读到的 SSH 凭据原文，按原样
/// 从子进程的 stdin 送进去——远程命令的凭据只能读一次，父进程读了就必须转给真正执行的程序。
pub(crate) fn run_pinned_command(
    program: &Path,
    command: &str,
    opts: &crate::Opts,
    auth_line: Option<&str>,
) -> Result<i32> {
    let mut child = std::process::Command::new(program);
    child
        .args(pinned_command_args(command, opts))
        .env(DELEGATED_ENV, "1")
        .env("COLM_AUDIT_BY_PARENT", "1");
    if auth_line.is_some() {
        child.stdin(std::process::Stdio::piped());
    }
    let mut child = child.spawn().with_context(|| {
        format!(
            "cannot start the Study's model version program {}",
            program.display()
        )
    })?;
    if let Some(line) = auth_line {
        use std::io::Write;
        let mut stdin = child
            .stdin
            .take()
            .context("the delegated colm-cli has no stdin")?;
        let mut payload = line.to_owned();
        if !payload.ends_with('\n') {
            payload.push('\n');
        }
        if let Err(error) = stdin.write_all(payload.as_bytes()) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error)
                .context("cannot forward SSH authentication to the Study's model version program");
        }
    }
    let status = child.wait().with_context(|| {
        format!(
            "cannot wait for the Study's model version program {}",
            program.display()
        )
    })?;
    Ok(status.code().unwrap_or(1))
}

/// 创建/预检研究时该由哪份程序写 manifest 与 provenance。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CreationExecutor {
    Local,
    Delegate(PathBuf),
}

fn resolved(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_owned())
}

fn same_program(left: &Path, right: &Path) -> bool {
    resolved(left) == resolved(right)
}

/// 运行研究时用的是该修订的 `revision_cli`（[`delegate`]），创建/预检必须由同一份程序做：
/// `verify_frozen_inputs` 用程序内嵌的参数目录与来源文件重算 provenance 哈希，两份不同代码算出的
/// 值对不上，研究就会建得成却跑不起来（P1-8）。
///
/// 只看 `revision_cli` 是不是当前可执行文件，不再对官方/workspace 特判：官方修订也可能是另一份
/// 构建（缓存里那份），按官方就本地处理会让创建与运行用两份程序算哈希。CLI 还不存在时也返回
/// `Delegate`，由 [`delegate_creation`] 按运行侧同一条路径先补齐，补不齐再明确拒绝。
pub(crate) fn creation_executor(current_exe: &Path, revision_cli: &Path) -> CreationExecutor {
    if same_program(current_exe, revision_cli) {
        CreationExecutor::Local
    } else {
        CreationExecutor::Delegate(revision_cli.to_owned())
    }
}

/// 按运行侧同一条路径准备好修订自己的 `colm-cli`。
///
/// workspace 修订缓存不在时，[`revision_cli`] 会退到工作区现在编的那份（可能已经改过），所以即使
/// 文件存在也必须先把代码冻结进缓存；官方修订的程序就在按内容命名的缓存里，文件在就说明已经
/// 准备过。两边用到时才做，避免每次创建都重算源码哈希。
fn prepare_revision_cli(opts: &crate::Opts, revision: &colm_model::FrozenRevision) -> Result<()> {
    let ready = if revision.code.workspace.is_some() {
        crate::model_version::cached_options(opts, &revision.code)?.is_some()
    } else {
        crate::model_version::cached_official_cli(opts, &revision.code)?.is_file()
    };
    if ready {
        return Ok(());
    }
    crate::model_version::verify_code(opts, &revision.code)?;
    crate::model_version::cache_code(opts, &revision.code)?;
    Ok(())
}

/// 转交给修订 CLI 的参数：子命令、**原始**算例目录（不是 prepare_create 的临时冻结输入目录）、原样
/// 透传的 flags，以及研究设定。设定原本是位置参数时补成 `--spec`；已经是 flag 时不要写两遍。
pub(crate) fn creation_delegate_args(
    command: &str,
    case_root: &Path,
    spec_file: &Path,
    flags: &[(String, String)],
) -> Vec<String> {
    let mut args = vec![command.to_owned(), case_root.to_string_lossy().into_owned()];
    for (flag, value) in flags {
        args.extend([flag.clone(), value.clone()]);
    }
    if !flags.iter().any(|(flag, _)| flag == "--spec") {
        args.extend([
            "--spec".to_owned(),
            spec_file.to_string_lossy().into_owned(),
        ]);
    }
    args
}

/// 把创建/预检整条命令交给将来运行这份研究的那份 `colm-cli`。成功返回它的 stdout 交给调用方原样
/// 打印（`study-create` 打印的是研究目录）；`None` 表示没有选冻结修订、或当前程序就是那份程序，
/// 按现有路径继续。快照 CLI 自己的 `study-create` 会做它版本的 prepare/pin/capture，当前程序
/// 只负责转交、核对输出与退出码。
pub(crate) fn delegate_creation(
    command: &str,
    opts: &crate::Opts,
    case_root: &Path,
    spec_file: &Path,
) -> Result<Option<String>> {
    // 已经由父进程交出来的程序不再转交：它自己就是那份修订的 colm-cli。
    if is_delegated() {
        return Ok(None);
    }
    let Some(version) = crate::model_version::selected(opts)? else {
        return Ok(None);
    };
    let store = crate::model_version::registry(opts)?;
    let revision = store.get(&version)?;
    // 官方修订也要走同一条准备路径：`revision_cli` 指向缓存里的程序，缓存缺失时运行侧同样起不来。
    // 准备与定位放在同一个上下文里：两者任一失败，用户都需要知道是哪个修订、下一步能做什么。
    let (cli, _) = (|| -> Result<_> {
        prepare_revision_cli(opts, &revision)?;
        revision_cli(opts, &revision)
    })()
    .with_context(|| {
        format!(
            "model version {} r{} must create or preflight this Study itself, but its colm-cli could not be prepared; rebuild that version or restore its source, then retry (or create the Study without freezing that model version)",
            revision.version.id, revision.version.revision
        )
    })?;
    let current =
        std::env::current_exe().context("cannot locate the running colm-cli executable")?;
    match creation_executor(&current, &cli) {
        CreationExecutor::Local => Ok(None),
        CreationExecutor::Delegate(program) => Ok(Some(create_with_revision_cli(
            command,
            &revision,
            &program,
            case_root,
            spec_file,
            &opts.flags,
        )?)),
    }
}

struct CreationRun {
    success: bool,
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn run_creation_cli(cli: &Path, args: &[String]) -> Result<CreationRun> {
    let output = std::process::Command::new(cli)
        .args(args)
        .env(DELEGATED_ENV, "1")
        .env("COLM_AUDIT_BY_PARENT", "1")
        .output()
        .with_context(|| {
            format!(
                "cannot start the model version's colm-cli at {}; rebuild this version, or create the Study with the official version",
                cli.display()
            )
        })?;
    Ok(CreationRun {
        success: output.status.success(),
        code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

/// 用修订自己的 `colm-cli` 建/预检研究。只有一种失败可以在本地兼容：旧修订不认 GUI 自动加的
/// `include_baseline`（与 [`ensure_revision_reads_spec`] 同一处置），去掉这个增强重试一次——改的是
/// 临时副本，绝不重写用户给的设定文件。其余失败原样带回并补上修订身份与可行动的方向。
fn create_with_revision_cli(
    command: &str,
    revision: &colm_model::FrozenRevision,
    cli: &Path,
    case_root: &Path,
    spec_file: &Path,
    flags: &[(String, String)],
) -> Result<String> {
    // 第一次尝试就用剥掉 parent_study 的副本：旧修订读不了这个新元数据，而新程序不介意少一个
    // 审计字段；创建成功后由这里把谱系写回研究目录。
    let sanitized = spec_for_older_program(spec_file, false)?;
    let mut args = creation_delegate_args(command, case_root, &sanitized, flags);
    // GUI 的 study-create/study-preflight 一直把 `--spec 原文件` 放在 flags 里；
    // `creation_delegate_args` 只在没有 --spec 时才补副本，于是剥离 parent_study 的副本根本
    // 没送出去（5a）。这里统一把已有的 --spec 重指到副本，第一次尝试与重试走同一条路径。
    set_spec_argument(&mut args, &sanitized);
    let (run, retry_spec) = (|| -> Result<(CreationRun, Option<PathBuf>)> {
        let run = run_creation_cli(cli, &args)?;
        if !run.success && run.stderr.contains("unknown field `include_baseline`") {
            let copy = spec_for_older_program(spec_file, true)?;
            let mut retry = args.clone();
            set_spec_argument(&mut retry, &copy);
            return match run_creation_cli(cli, &retry) {
                Ok(run) => Ok((run, Some(copy))),
                Err(error) => {
                    let _ = std::fs::remove_file(&copy);
                    Err(error)
                }
            };
        }
        Ok((run, None))
    })()?;
    let result = finish_creation(command, revision, case_root, run);
    if let Some(copy) = retry_spec {
        let _ = std::fs::remove_file(&copy);
    }
    let _ = std::fs::remove_file(&sanitized);
    let root = result?;
    if command == "study-create" {
        study::spec::write_parent_study_metadata(Path::new(root.trim()), spec_file)?;
    }
    Ok(root)
}

fn finish_creation(
    command: &str,
    revision: &colm_model::FrozenRevision,
    case_root: &Path,
    run: CreationRun,
) -> Result<String> {
    if !run.success {
        return Err(creation_failure(command, revision, &run));
    }
    // 修订程序的警告照常出现在父进程的 stderr 上，不吞掉。
    if !run.stderr.is_empty() {
        eprint!("{}", run.stderr);
    }
    if command == "study-create" {
        let Some(root) = study_root_from_stdout(&run.stdout) else {
            return Err(anyhow::anyhow!(
                "model version {} r{} reported a created Study but printed no Study directory; create the Study with the official version, or rebuild this version on the current code",
                revision.version.id,
                revision.version.revision
            ));
        };
        if let Err(error) = bound_revision(Path::new(root), revision) {
            discard_unusable_study(Path::new(root), case_root);
            return Err(anyhow::anyhow!(
                "model version {} r{} was built from older code that did not bind the Study it created at {root} to this revision ({error:#}); create the Study with the official version, or rebuild this version on the current code",
                revision.version.id,
                revision.version.revision
            ));
        }
    }
    Ok(run.stdout)
}

fn creation_failure(
    command: &str,
    revision: &colm_model::FrozenRevision,
    run: &CreationRun,
) -> anyhow::Error {
    let verb = if command == "study-create" {
        "create"
    } else {
        "preflight"
    };
    let detail = stderr_tail(&run.stderr);
    if outdated_code(&run.stderr) {
        return anyhow::anyhow!(
            "model version {} r{} was built from older code that cannot {verb} this Study ({detail}); create the Study with the official version, or rebuild this version on the current code",
            revision.version.id,
            revision.version.revision
        );
    }
    let status = run
        .code
        .map_or_else(String::new, |code| format!(" (exit status {code})"));
    anyhow::anyhow!(
        "model version {} r{} could not {verb} this Study{status}: {detail}",
        revision.version.id,
        revision.version.revision
    )
}

/// 修订程序报的错是不是"这份代码比这个功能老"。`unknown command` 说明它连 `study-create` 都还没有。
fn outdated_code(stderr: &str) -> bool {
    [
        "unknown field",
        "unknown variant",
        "unexpected argument",
        "unknown command",
    ]
    .iter()
    .any(|marker| stderr.contains(marker))
}

fn stderr_tail(stderr: &str) -> String {
    let trimmed = stderr.trim();
    if trimmed.is_empty() {
        return "no error output".to_owned();
    }
    let lines: Vec<&str> = trimmed.lines().rev().take(12).collect();
    lines.into_iter().rev().collect::<Vec<_>>().join("\n")
}

fn study_root_from_stdout(stdout: &str) -> Option<&str> {
    stdout
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
}

/// 研究目录里有没有这份修订的 `model-version.json`。还不会在创建时绑定修订的旧程序会跳过这一步，
/// 于是研究建得成、第一次运行才知道没有它——在这里就拦下并说清怎么办。
fn bound_revision(study_root: &Path, revision: &colm_model::FrozenRevision) -> Result<()> {
    let path = study_root.join(FILE);
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    let pin: serde_json::Value =
        serde_json::from_str(&text).with_context(|| format!("cannot parse {}", path.display()))?;
    let version = &pin["model_revision"]["version"];
    anyhow::ensure!(
        version["id"].as_str() == Some(revision.version.id.as_str())
            && version["revision"].as_u64() == Some(revision.version.revision),
        "the Study does not record this revision"
    );
    Ok(())
}

/// 只删刚被那个子进程建出来、却绑定不了修订的研究：位置必须正好在 `<原始算例>/.colm/studies` 下
/// 且有 manifest，子进程输出被误读时绝不能删到用户别的目录。
fn discard_unusable_study(study_root: &Path, case_root: &Path) {
    let (Ok(root), Ok(case)) = (
        colm_kernel::manifest::absolute(study_root),
        colm_kernel::manifest::absolute(case_root),
    ) else {
        return;
    };
    let studies = case.join(".colm/studies");
    if root.parent() == Some(studies.as_path()) && root.join("manifest.json").is_file() {
        let _ = std::fs::remove_dir_all(root);
    }
}

/// 交给旧修订 CLI 的设定临时副本。
///
/// 旧修订的 `StudySpec` 是 `deny_unknown_fields`：这一轮新增的 `parent_study`（审计元数据）会被
/// 判未知字段；`include_baseline` 是 GUI 自动加的增强，旧修订也可能不认。两者都不属于执行语义，
/// 按同一份设定剥掉后写临时副本，用户给的设定文件保持原样。谱系由调用方在创建成功后写进研究目录的
/// [`study::spec::PARENT_STUDY_FILE`]。
fn spec_for_older_program(spec_file: &Path, drop_include_baseline: bool) -> Result<PathBuf> {
    let mut value: serde_json::Value = serde_json::from_slice(&std::fs::read(spec_file)?)
        .with_context(|| format!("invalid study spec {}", spec_file.display()))?;
    if let Some(map) = value.as_object_mut() {
        map.remove("parent_study");
        if drop_include_baseline {
            if let Some(budget) = map.get_mut("budget").and_then(|b| b.as_object_mut()) {
                // 旧 StudyBudget 是 deny_unknown_fields：它只看键在不在，写 `false` 一样被拒，
                // 所以整键删掉而不是置 false（5b）。
                budget.remove("include_baseline");
            }
        }
    }
    // pixel-overlap 是这一轮新增的**执行语义**（#17），不是审计元数据。旧修订的
    // `colm-cli` 只会 in-cell，剥字段会悄悄换成另一种配对，指标看起来正常却不可复现。
    // 所以显式拒绝；in-cell 是旧行为，缺省不写、显式写了也整键删掉（旧程序不认这个键）。
    if let Some(targets) = value
        .get_mut("targets")
        .and_then(|targets| targets.as_array_mut())
    {
        for target in targets {
            let key = target
                .get("key")
                .and_then(|key| key.as_str())
                .unwrap_or("<unnamed>")
                .to_string();
            let Some(source) = target.get_mut("source").and_then(|s| s.as_object_mut()) else {
                continue;
            };
            if source.get("kind").and_then(|kind| kind.as_str()) != Some("grid") {
                continue;
            }
            match source.get("matching").and_then(|m| m.as_str()) {
                Some("in-cell") => {
                    source.remove("matching");
                }
                Some("pixel-overlap") => bail!(
                    "target {key}: matching = pixel-overlap needs area-weighted pixel-boundary matching, which the model version's older colm-cli cannot reproduce (it only supports in-cell matching); rebuild this version on the current code, or set matching = in-cell"
                ),
                Some(other) => bail!(
                    "target {key}: unknown grid matching {other:?}; this colm-cli supports in-cell and pixel-overlap, and an older program cannot reproduce anything else"
                ),
                None => {}
            }
        }
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let path = std::env::temp_dir().join(format!(
        "colm-study-delegated-{}-{nanos}.json",
        std::process::id()
    ));
    std::fs::write(&path, serde_json::to_vec_pretty(&value)?)?;
    Ok(path)
}

fn set_spec_argument(args: &mut [String], spec_file: &Path) {
    if let Some(index) = args.iter().position(|arg| arg == "--spec") {
        if let Some(value) = args.get_mut(index + 1) {
            *value = spec_file.to_string_lossy().into_owned();
        }
    }
}

/// 两个研究里最优成员的成绩（`study-compare`，“比较两个版本”）。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct Side {
    pub study: String,
    pub version: String,
    pub head: Option<String>,
    pub status: String,
    pub best_member: Option<String>,
    pub calibration: Option<f64>,
    pub validation: Option<f64>,
    pub baseline_calibration: Option<f64>,
    pub baseline_validation: Option<f64>,
}

fn comparison_version(study_dir: &Path) -> Result<(String, Option<String>)> {
    use crate::remote_cmd::remote_study::{recorded_model_version, RecordedModelVersion};

    if let Some(version) = pinned(study_dir)? {
        return Ok((version.name, Some(version.head)));
    }
    match recorded_model_version(study_dir)? {
        Some(RecordedModelVersion::Official) => Ok(("official".into(), None)),
        Some(RecordedModelVersion::Workspace { name, head, .. }) => Ok((name, Some(head))),
        // 没有 pin 也没有远程记录：本地 Study 只在 `--model-version` 时才写 pin，所以
        // 比较页仍按官方版处理（旧语义）。证据页面对同一情形报 unknown：见
        // `study::runner::evidence_model_identity`，不能把"没有记录"当成官方记录。
        None => Ok(("official".into(), None)),
    }
}

fn side(study_dir: &Path) -> Result<(Side, study::spec::StudySpec)> {
    let manifest = study::engine::status(study_dir)?;
    let state = study::checkpoint::load_latest::<study::state::StudyState>(
        &study_dir.join("checkpoints/state"),
    )?
    .map(|loaded| loaded.payload);
    let (version, head) = comparison_version(study_dir)?;
    let best = state.as_ref().and_then(|s| s.best_member.clone());
    let candidate = |member: &str| {
        state
            .as_ref()
            .and_then(|s| s.candidates.get(member))
            .cloned()
    };
    let baseline = manifest
        .members
        .iter()
        .find(|m| m.baseline)
        .and_then(|m| candidate(&m.id));
    let best_candidate = best.as_deref().and_then(candidate);
    Ok((
        Side {
            study: study_dir.display().to_string(),
            version,
            head,
            status: state.as_ref().map_or_else(
                || "not started".to_owned(),
                |s| format!("{:?}", s.status).to_lowercase(),
            ),
            best_member: best,
            calibration: best_candidate
                .as_ref()
                .and_then(|c| c.calibration)
                .or(state.as_ref().and_then(|s| s.best_objective)),
            validation: best_candidate.as_ref().and_then(|c| c.validation),
            baseline_calibration: baseline.as_ref().and_then(|c| c.calibration),
            baseline_validation: baseline.as_ref().and_then(|c| c.validation),
        },
        manifest.spec,
    ))
}

/// 两份设定除了内核目录之外是否一致（公平比较的前提：同样的参数、预算、种子、目标与时段）。
pub(crate) fn same_design(a: &study::spec::StudySpec, b: &study::spec::StudySpec) -> Result<bool> {
    let strip = |spec: &study::spec::StudySpec| -> Result<serde_json::Value> {
        let mut value = serde_json::to_value(spec)?;
        if let Some(map) = value.as_object_mut() {
            map.remove("kernel_dir");
            // 谱系是审计元数据，不属于执行设计：远程 staging 会故意把 parent_study 清成 None
            // （服务器引擎可能不认识它），留在这里会让本机 Some / 远端 None 判成不同设计，
            // 派生研究取回时被误拒（7a）。
            map.remove("parent_study");
            // Paths relocate across hosts; observation contents are checked separately.
            map.insert(
                "observations".into(),
                serde_json::to_value(spec.observations.keys().collect::<Vec<_>>())?,
            );
        }
        Ok(value)
    };
    Ok(strip(a)? == strip(b)?)
}

/// 比较两个版本：两个研究各自率定的最优成员，看验证期（没有验证期就看率定期）上谁的目标值更低。
pub(crate) fn compare(a: &Path, b: &Path) -> Result<serde_json::Value> {
    let (left, left_spec) = side(a)?;
    let (right, right_spec) = side(b)?;
    let same = same_design(&left_spec, &right_spec)?;
    let inputs = comparison_inputs(a).and_then(|left_inputs| {
        comparison_inputs(b).map(|right_inputs| {
            let full = !left_inputs.base_cases.is_empty()
                && !right_inputs.base_cases.is_empty()
                && left_inputs
                    .base_cases
                    .values()
                    .chain(right_inputs.base_cases.values())
                    .all(crate::fingerprint::has_full_forcing_content);
            (
                study::model::same_conditions(&left_inputs, &right_inputs),
                full,
            )
        })
    });
    let inputs = inputs.and_then(|same_inputs| {
        anyhow::ensure!(
            left == side(a)?.0 && right == side(b)?.0,
            "Study comparison scores or model identity changed during verification"
        );
        Ok(same_inputs)
    });
    let verified = inputs.as_ref().is_ok_and(|(_, full)| *full);
    let same_inputs = inputs.as_ref().is_ok_and(|(same, _)| *same);
    let mut result = verdict(left, right, same);
    if !same_inputs {
        result["better"] = serde_json::Value::Null;
    }
    result["same_design"] = serde_json::json!(same);
    result["same_inputs"] = serde_json::json!(same_inputs);
    result["inputs_verified"] = serde_json::json!(verified);
    result["forcing_contents_verified"] = serde_json::json!(verified);
    let notes = result["notes"]
        .as_array_mut()
        .expect("verdict notes is an array");
    match inputs {
        Err(error) => notes.push(serde_json::json!(format!("full-content inputs, observations and outputs could not be verified: {error:#}; no version winner is reported"))),
        Ok((false, true)) => notes.push(serde_json::json!("the Studies use different scientific input or observation contents; no version winner is reported")),
        Ok((_, false)) => notes.push(serde_json::json!("forcing content fingerprints are excluded; only the recorded non-forcing scope was verified; no version winner is reported")),
        Ok((true, true)) => (),
    }
    Ok(result)
}

/// Each side is verified in its own process so SSH credentials cannot cross host boundaries.
pub(crate) fn verified_side(study_dir: &Path) -> Result<serde_json::Value> {
    let (side, spec) = side(study_dir)?;
    let verification = comparison_inputs(study_dir).and_then(|identity| {
        anyhow::ensure!(
            side == self::side(study_dir)?.0,
            "Study score or model identity changed during side verification"
        );
        Ok(identity)
    });
    let (inputs, verified, notes) = match verification {
        Ok(identity) => {
            let full = !identity.base_cases.is_empty()
                && identity
                    .base_cases
                    .values()
                    .all(crate::fingerprint::has_full_forcing_content);
            (
                Some(identity),
                full,
                if full {
                    Vec::new()
                } else {
                    vec!["forcing content fingerprints are excluded; non-forcing scope only".into()]
                },
            )
        }
        Err(error) => (
            None,
            false,
            vec![format!(
                "full-content scientific evidence could not be verified: {error:#}"
            )],
        ),
    };
    Ok(serde_json::json!({
        "schema":1,
        "side":side,
        "spec":spec,
        "input_identity":inputs,
        "verified":verified,
        "notes":notes,
    }))
}

fn comparison_inputs(study_dir: &Path) -> Result<study::model::StudyInputIdentity> {
    let record = study_dir.join(crate::remote_cmd::remote_study::RECORD);
    match std::fs::symlink_metadata(&record) {
        Ok(_) => return crate::remote_cmd::remote_study::verified_comparison(study_dir),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
        Err(error) => return Err(error).context("cannot inspect Study remote submission"),
    }
    local_comparison_inputs(study_dir, &[])
}

/// best 与 baseline 固定核验；`--member` 指定的成员追加在后面。去重并拒绝 best/baseline：
/// 它们本来就在固定核验范围里，再要一次只会让证据里的 `kind` 说不清。
fn comparison_members(
    manifest: &study::spec::Manifest,
    state: &study::state::StudyState,
    selected: &[String],
) -> Result<Vec<String>> {
    let best = state
        .best_member
        .as_deref()
        .context("Study has no best member")?;
    let baseline = manifest
        .members
        .iter()
        .find(|member| member.baseline)
        .context("Study has no baseline member")?
        .id
        .clone();
    let mut members = vec![best.to_owned()];
    if baseline != best {
        members.push(baseline);
    }
    for id in selected {
        anyhow::ensure!(
            manifest.members.iter().any(|member| &member.id == id),
            "unknown Study member {id}"
        );
        anyhow::ensure!(
            !members.contains(id),
            "Study member {id} is the best or baseline member; it is already verified without \
             --member"
        );
        members.push(id.clone());
    }
    Ok(members)
}

fn local_comparison_inputs(
    study_dir: &Path,
    selected: &[String],
) -> Result<study::model::StudyInputIdentity> {
    let manifest = study::engine::status(study_dir)?;
    let state = study::checkpoint::load_latest::<study::state::StudyState>(
        &study_dir.join("checkpoints/state"),
    )?
    .context("Study has no state")?
    .payload;
    anyhow::ensure!(
        state.schema_version == 1 && state.study_id == manifest.id,
        "Study state identity changed"
    );
    anyhow::ensure!(
        !matches!(
            state.status,
            study::state::StudyStatus::Running
                | study::state::StudyStatus::Ready
                | study::state::StudyStatus::NeedsReview
        ),
        "Study is not in a verified finished state"
    );
    let members = comparison_members(&manifest, &state, selected)?;
    let member_refs = members.iter().map(String::as_str).collect::<Vec<_>>();
    let before = study::runner::evidence_file_snapshot(&manifest, &state, &member_refs)?;
    study::engine::verify_frozen_inputs(&manifest)?;
    let inputs = study::model::verified_inputs(&manifest)?;
    for member in &member_refs {
        study::runner::verify_member_evidence(&manifest, &state, member)?;
    }
    anyhow::ensure!(
        before == study::runner::evidence_file_snapshot(&manifest, &state, &member_refs)?,
        "Study comparison inputs or outputs changed during verification"
    );
    Ok(inputs)
}

/// 解析 `study-verify-comparison --member`：单值或逗号分隔。空项立刻报错，重复项去重。
///
/// 为什么由服务器解析而不是客户端拼好：`--member` 是服务器命令契约的一部分，旧引擎会把它
/// 当成未知参数忽略（本程序的参数解析器接受任意 `--flag value`），所以空列表绝不能悄悄变成
/// “没请求成员”——那正是要拒绝的弱核验。
pub(crate) fn parse_selected_members(raw: Option<&str>) -> Result<Vec<String>> {
    let Some(raw) = raw else {
        return Ok(Vec::new());
    };
    let mut selected: Vec<String> = Vec::new();
    for part in raw.split(',') {
        let id = part.trim();
        anyhow::ensure!(!id.is_empty(), "--member needs a non-empty Study member id");
        if !selected.iter().any(|existing| existing == id) {
            selected.push(id.to_owned());
        }
    }
    Ok(selected)
}

/// 有序的「相对路径 + 内容哈希」摘要；服务器证据里的成员条目与结果树都用它。
pub(crate) fn tree_digest(files: &std::collections::BTreeMap<String, String>) -> String {
    let mut text = String::new();
    for (path, sha256) in files {
        text.push_str(path);
        text.push('\0');
        text.push_str(sha256);
        text.push('\n');
    }
    colm_kernel::sha256_hex(text.as_bytes())
}

/// 一个成员自己的结果文件与评估身份在结果树里的摘要。
///
/// 两端都从同一份 `results_sha256` 计算：客户端拿它把服务器证据里的成员条目绑回本机下载的
/// 字节，不用再信任服务器多给的字段。空表示结果树里没有该成员的评估证据。
pub(crate) fn member_evidence_digest(
    results_sha256: &std::collections::BTreeMap<String, String>,
    member_id: &str,
) -> Option<String> {
    let tasks = format!("tasks/{member_id}/");
    let proofs = format!("provenance/{member_id}/");
    let files = results_sha256
        .iter()
        .filter(|(path, _)| path.starts_with(&tasks) || path.starts_with(&proofs))
        .map(|(path, sha256)| (path.clone(), sha256.clone()))
        .collect::<std::collections::BTreeMap<_, _>>();
    (!files.is_empty()).then(|| tree_digest(&files))
}

/// `--member` 指定成员自己的证据条目。
///
/// 服务器像最优点和基线一样核验了这些成员：任务成功、结果树哈希、评估身份、参数/样本哈希与
/// 目标源内容（`local_comparison_inputs` 里的 `verify_member_evidence`）。条目只陈述“该成员的
/// 分数被现场重算并核对过”这一层；比较结论仍只排 best+baseline，所以 `metrics_recomputed`
/// 保持 false，不把成员写回的证据冒充成版本比较的指标重算。
fn selected_member_entries(
    manifest: &study::spec::Manifest,
    state: &study::state::StudyState,
    results_sha256: &std::collections::BTreeMap<String, String>,
    selected: &[String],
) -> Result<Vec<serde_json::Value>> {
    let best = state.best_member.as_deref();
    let baseline = manifest
        .members
        .iter()
        .find(|member| member.baseline)
        .map(|member| member.id.as_str());
    selected
        .iter()
        .map(|id| {
            anyhow::ensure!(
                manifest.members.iter().any(|member| &member.id == id),
                "unknown Study member {id}"
            );
            anyhow::ensure!(
                best != Some(id.as_str()) && baseline != Some(id.as_str()),
                "Study member {id} is the best or baseline member; it is already verified without \
                 --member"
            );
            let candidate = state.candidates.get(id).with_context(|| {
                format!("Study member {id} has no recorded candidate objective; its score cannot be verified")
            })?;
            let evidence_sha256 = member_evidence_digest(results_sha256, id).with_context(|| {
                format!("Study member {id} has no evaluation evidence in the results tree")
            })?;
            Ok(serde_json::json!({
                "id": id,
                "kind": "selected",
                "scores": {
                    "feasible": candidate.feasible,
                    "calibration": candidate.calibration,
                    "validation": candidate.validation,
                },
                "evidence_sha256": evidence_sha256,
                "metrics_recomputed": false,
            }))
        })
        .collect()
}

/// Executed by the bound remote job's CLI, never accepted as a frontend assertion.
///
/// `member` 是 `--member` 的原值（可选，逗号分隔）。不传时逐字节保持旧证据形状：只有 best 与
/// baseline 被核验，JSON 里也不出现 `members`，旧客户端照旧可读。
pub(crate) fn local_comparison_evidence(
    study_dir: &Path,
    member: Option<&str>,
) -> Result<serde_json::Value> {
    let selected = parse_selected_members(member)?;
    let state = study::checkpoint::load_latest::<study::state::StudyState>(
        &study_dir.join("checkpoints/state"),
    )?
    .context("Study has no verified state")?
    .payload;
    let state_sha256 = colm_kernel::sha256_hex(&serde_json::to_vec(&state)?);
    let manifest = study::engine::status(study_dir)?;
    let members = comparison_members(&manifest, &state, &selected)?;
    let member_refs = members.iter().map(String::as_str).collect::<Vec<_>>();
    let files_before = study::runner::evidence_file_snapshot(&manifest, &state, &member_refs)?;
    let inputs = local_comparison_inputs(study_dir, &selected)?;
    let results_sha256 = comparison_results_sha256(study_dir)?;
    let after = study::checkpoint::load_latest::<study::state::StudyState>(
        &study_dir.join("checkpoints/state"),
    )?
    .context("Study state disappeared during comparison")?
    .payload;
    anyhow::ensure!(
        state_sha256 == colm_kernel::sha256_hex(&serde_json::to_vec(&after)?),
        "Study state changed during comparison verification"
    );
    anyhow::ensure!(
        inputs == study::model::verified_inputs(&manifest)?,
        "Study scientific inputs changed during comparison verification"
    );
    anyhow::ensure!(
        files_before == study::runner::evidence_file_snapshot(&manifest, &after, &member_refs)?,
        "Study raw outputs or evaluation evidence changed during comparison verification"
    );
    let member_entries = selected_member_entries(&manifest, &state, &results_sha256, &selected)?;
    let pin = pinned(study_dir)?;
    let revision = pin.as_ref().and_then(|pin| pin.model_revision.as_ref());
    let evidence = serde_json::json!({
        "schema":1,
        "study_id":manifest.id,
        "root":manifest.root,
        "spec":manifest.spec,
        "model_revision":revision,
        "pinned":pin,
        "best_member":state.best_member,
        "state_sha256":state_sha256,
        "state":state,
        "input_identity":inputs,
        "input_scope":"sha256-nonforcing-v1",
        "forcing_content_policy":"excluded-v1",
        "forcing_contents_verified":false,
        "results_sha256":results_sha256,
    });
    Ok(attach_selected_members(evidence, member_entries))
}

/// 只为显式请求的成员追加 `members`。空列表时不写这个键：旧调用方按旧形状读证据，新增字段
/// 只在服务器确实多做了一层核验时出现，不能被误解成“成员列表为空也算核验过”。
fn attach_selected_members(
    mut evidence: serde_json::Value,
    member_entries: Vec<serde_json::Value>,
) -> serde_json::Value {
    if !member_entries.is_empty() {
        evidence["members"] = serde_json::Value::Array(member_entries);
    }
    evidence
}

pub(crate) fn comparison_results_sha256(
    study_dir: &Path,
) -> Result<std::collections::BTreeMap<String, String>> {
    fn paths(root: &Path, dir: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let path = entry.path();
            if kind.is_dir() {
                paths(root, &path, files)?;
            } else {
                anyhow::ensure!(kind.is_file(), "Study results contain a non-regular file");
                files.push(path.strip_prefix(root)?.to_path_buf());
            }
        }
        Ok(())
    }
    let root = study_dir.join("results");
    let mut before = Vec::new();
    paths(&root, &root, &mut before)?;
    before.sort();
    let before_stats = before
        .iter()
        .map(|relative| {
            Ok((
                relative.clone(),
                crate::fingerprint::stable_file_identity(&std::fs::metadata(root.join(relative))?),
            ))
        })
        .collect::<Result<std::collections::BTreeMap<_, _>>>()?;
    let hashes = before
        .iter()
        .map(|relative| {
            let key = relative
                .to_str()
                .context("Study result path is not UTF-8")?
                .replace('\\', "/");
            let file = crate::fingerprint::full_file(&root.join(relative), "result")?;
            Ok((key, file.sha256))
        })
        .collect::<Result<_>>()?;
    let mut after = Vec::new();
    paths(&root, &root, &mut after)?;
    after.sort();
    let after_stats = after
        .iter()
        .map(|relative| {
            Ok((
                relative.clone(),
                crate::fingerprint::stable_file_identity(&std::fs::metadata(root.join(relative))?),
            ))
        })
        .collect::<Result<std::collections::BTreeMap<_, _>>>()?;
    anyhow::ensure!(
        before == after && before_stats == after_stats,
        "Study results changed during comparison verification"
    );
    Ok(hashes)
}

/// 两边成绩的判定（目标值越小越好，与率定的目标函数一致）。
pub(crate) fn verdict(left: Side, right: Side, same: bool) -> serde_json::Value {
    let mut notes = Vec::new();
    if !same {
        notes.push("the two Studies differ in parameters, budget, seed, targets or periods; this is not a fair comparison".to_owned());
    }
    if left.version == right.version {
        notes.push("both Studies use the same model version".to_owned());
    }
    let has_validation = left.validation.is_some() && right.validation.is_some();
    if !has_validation {
        notes.push("no validation score on both sides; compared on the calibration period, which favours whichever fits the training data harder".to_owned());
    }
    let (l, r) = if has_validation {
        (left.validation, right.validation)
    } else {
        (left.calibration, right.calibration)
    };
    let better = match (l, r) {
        _ if !same => None,
        (Some(l), Some(r)) if !l.is_finite() || !r.is_finite() => None,
        (Some(l), Some(r)) if (l - r).abs() <= 1e-12 * l.abs().max(r.abs()).max(1.0) => Some("tie"),
        (Some(l), Some(r)) if l < r => Some("a"),
        (Some(_), Some(_)) => Some("b"),
        _ => None,
    };
    if same && better.is_none() {
        notes.push("at least one Study has no best member yet".to_owned());
    }
    serde_json::json!({
        "a": left,
        "b": right,
        "same_design": same,
        "period": if has_validation { "validation" } else { "calibration" },
        "better": better,
        "notes": notes,
    })
}

/// `study-clone <研究>`：按同一份设定（参数、预算、种子、目标、时段，以及建研究时冻结的标准化）在同一个项目里
/// 再建一个研究，给“比较两个版本”的另一边用。返回新研究的目录。
pub(crate) fn clone_study(study_dir: &Path) -> Result<PathBuf> {
    let study_dir = colm_kernel::manifest::absolute(study_dir)?;
    let manifest = study::engine::status(&study_dir)?;
    // 研究在 `<项目>/.colm/studies/<编号>/`。
    let case_root = study_dir
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .filter(|_| {
            study_dir
                .parent()
                .is_some_and(|p| p.ends_with(Path::new(".colm").join("studies")))
        })
        .with_context(|| {
            format!(
                "{} is not under <project>/.colm/studies",
                study_dir.display()
            )
        })?
        .to_path_buf();
    let spec_file = std::env::temp_dir().join(format!(
        "colm-study-clone-{}-{}.json",
        std::process::id(),
        crate::provenance::now()
    ));
    std::fs::write(&spec_file, serde_json::to_string_pretty(&manifest.spec)?)?;
    let model_pin = pinned(&study_dir)?.filter(|p| p.model_revision.is_some());
    let created = (|| {
        if model_pin.is_some() {
            study::engine::verify_frozen_inputs(&manifest)?;
            study::model::verified_inputs(&manifest)?;
            let first = manifest
                .spec
                .base_cases
                .first()
                .context("Study has no base cases")?;
            let baseline = study::model::base_case(&manifest, first)?;
            study::engine::create_from_baselines(
                &case_root,
                &spec_file,
                baseline.parent().context("baseline directory")?,
            )
        } else {
            study::engine::create(&case_root, &spec_file)
        }
    })();
    let _ = std::fs::remove_file(&spec_file);
    let created = PathBuf::from(created?.root);
    let finalization = (|| -> Result<()> {
        if let Some(mut pin) = model_pin {
            let source = study_dir.join("version");
            let target = created.join("version");
            if source.is_dir() {
                copy_dir(&source, &target)?;
            }
            if let Ok(relative) = pin.kernel.strip_prefix(&source) {
                pin.kernel = target.join(relative);
            }
            if let Ok(relative) = pin.cli.strip_prefix(&source) {
                pin.cli = target.join(relative);
            }
            std::fs::write(created.join(FILE), serde_json::to_vec_pretty(&pin)?)?;
        }
        study::model::capture_inputs(&study::engine::status(&created)?)?;
        Ok(())
    })();
    if let Err(error) = finalization {
        let _ = std::fs::remove_dir_all(&created);
        return Err(error);
    }
    Ok(created)
}

#[cfg(test)]
#[path = "study_version_tests.rs"]
mod study_version_tests;

/// 冻结的模型修订用哪个 `colm-cli` 跑研究（修改版用它工作区里编出的，否则用该修订源码缓存的官方程序），
/// 以及它改动了哪些部分。
pub(crate) fn revision_cli(
    opts: &crate::Opts,
    revision: &colm_model::FrozenRevision,
) -> Result<(PathBuf, colm_workspace::version::Touches)> {
    let cached = crate::model_version::cached_options(opts, &revision.code)?;
    if let Some(name) = revision.code.workspace.as_deref() {
        let flags = cached.as_ref().unwrap_or(opts);
        let workspace = colm_workspace::Workspace::open(
            &crate::provenance::workspace_root(flags.get("--workspace-root")),
            name,
        )?;
        let changed = workspace.changes_from_official()?;
        Ok((
            workspace.bin().join(exe("colm-cli")),
            colm_workspace::version::touches(changed.iter().map(|c| c.path.as_str())),
        ))
    } else {
        Ok((
            crate::model_version::cached_official_cli(opts, &revision.code)?,
            colm_workspace::version::Touches {
                engine: false,
                kernel: false,
            },
        ))
    }
}

/// 研究交给冻结修订自己的 `colm-cli` 跑，而研究设定是 `deny_unknown_fields`：代码早于某个新设定的修订
/// 读不了它，研究要到运行时才报 "unknown field"（2026-10-23 实测：10-22 的程序拒绝 `include_baseline`、
/// `corrected`、`morris`）。建研究时先让那个程序预检一遍准备好的设定：
/// - 只是不认得 `include_baseline`（GUI 自动加的增强，不改研究的含义）：去掉它再试；
/// - 不认得别的设定（Morris、订正观测、不确定性分析的目标……）：拒绝建研究并说明原因；
/// - 旧程序读得懂、却按旧规则拒绝（如旧程序不许不确定性分析带对照观测），而当前程序的预检通过：
///   同样拒绝。原来只认 unknown field，这种拒绝被放过，旧程序运行时静默丢掉目标（复验 B2-04）；
/// - 两边都拒绝的是普通预检错误，不在这里判，照旧交给当前程序的预检报。
pub(crate) fn ensure_revision_reads_spec(
    cli: &Path,
    case_root: &Path,
    spec_file: &Path,
    revision: &colm_model::FrozenRevision,
) -> Result<()> {
    ensure_revision_reads_spec_with(cli, case_root, spec_file, revision, || {
        study::runner::preflight_create(case_root, spec_file).is_ok()
    })
}

fn ensure_revision_reads_spec_with(
    cli: &Path,
    case_root: &Path,
    spec_file: &Path,
    revision: &colm_model::FrozenRevision,
    current_accepts: impl Fn() -> bool,
) -> Result<()> {
    let probe = || -> Result<Option<String>> {
        let output = std::process::Command::new(cli)
            .arg("study-preflight")
            .arg(case_root)
            .arg("--spec")
            .arg(spec_file)
            .env(DELEGATED_ENV, "1")
            .output()
            .with_context(|| format!("cannot start {}", cli.display()))?;
        if output.status.success() {
            return Ok(None);
        }
        let text = String::from_utf8_lossy(&output.stderr).into_owned();
        let unknown = text.contains("unknown field") || text.contains("unknown variant");
        Ok((unknown || current_accepts()).then_some(text))
    };
    let Some(error) = probe()? else {
        return Ok(());
    };
    if error.contains("unknown field `include_baseline`") {
        let mut spec = study::spec::read_spec(spec_file)?;
        spec.budget.include_baseline = false;
        std::fs::write(spec_file, serde_json::to_vec_pretty(&spec)?)?;
        let Some(error) = probe()? else {
            return Ok(());
        };
        return Err(unreadable(revision, &error));
    }
    Err(unreadable(revision, &error))
}

fn unreadable(revision: &colm_model::FrozenRevision, error: &str) -> anyhow::Error {
    let detail = error
        .lines()
        .find(|line| line.contains("unknown field") || line.contains("unknown variant"))
        .or_else(|| error.lines().rev().find(|line| !line.trim().is_empty()))
        .unwrap_or(error)
        .trim();
    anyhow::anyhow!(
        "model version {} r{} was built from older code that cannot read this study design ({detail}); create the study with the official version, or rebuild this version on the current code",
        revision.version.id,
        revision.version.revision
    )
}

/// 研究第一次运行用的引擎与前处理。和模型版本一样记在单独的文件里而不是研究设定里：设定交给冻结修订的
/// 旧 `colm-cli` 去读，新字段会被 `deny_unknown_fields` 拒绝（见 [`ensure_revision_reads_spec`]）。
pub(crate) const RUN_OPTIONS_FILE: &str = "run-options.json";

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub(crate) struct RunOptions {
    pub engine: String,
    pub preprocessors: String,
}

pub(crate) fn run_options(study_dir: &Path) -> Result<Option<RunOptions>> {
    let path = study_dir.join(RUN_OPTIONS_FILE);
    if !path.is_file() {
        return Ok(None);
    }
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    Ok(Some(serde_json::from_str(&text)?))
}

/// 这次运行该用的引擎与前处理。原来续跑用的是界面当时的选择（缺省 Rust）：用 Fortran 跑了一半的研究，
/// 打开后点"恢复"会把已完成的成员判成过期、换 Rust 整批重跑，一个研究里混着两种引擎的结果（GUI 审查 R8）。
/// 没记过就按这次的请求（不给就是 Rust）记下；记过的沿用，明确要另一种就拒绝。
pub(crate) fn frozen_run_options(
    study_dir: &Path,
    engine: Option<&str>,
    preprocessors: Option<&str>,
) -> Result<RunOptions> {
    let recorded = run_options(study_dir)?;
    let pick = |label: &str,
                requested: Option<&str>,
                recorded: Option<&String>|
     -> Result<String> {
        match (requested, recorded) {
            (Some(requested), Some(recorded)) if requested != recorded => bail!(
                "this Study runs with the {recorded} {label}; it cannot switch to {requested}. Create a new Study for another {label}"
            ),
            (Some(requested), _) => Ok(requested.to_string()),
            (None, Some(recorded)) => Ok(recorded.clone()),
            (None, None) => Ok("rust".into()),
        }
    };
    let options = RunOptions {
        engine: pick("engine", engine, recorded.as_ref().map(|r| &r.engine))?,
        preprocessors: pick(
            "preprocessors",
            preprocessors,
            recorded.as_ref().map(|r| &r.preprocessors),
        )?,
    };
    if recorded.is_none() {
        std::fs::write(
            study_dir.join(RUN_OPTIONS_FILE),
            serde_json::to_vec_pretty(&options)?,
        )?;
    }
    Ok(options)
}

pub(crate) fn pin_revision(
    study_dir: &Path,
    revision: &colm_model::FrozenRevision,
    model_root: &Path,
    opts: &crate::Opts,
) -> Result<Pinned> {
    crate::model_version::verify_code(opts, &revision.code)?;
    crate::model_version::cache_code(opts, &revision.code)?;
    let manifest = study::engine::status(study_dir)?;
    let kernel = opts
        .get("--kernel")
        .or(manifest.spec.kernel_dir)
        .map(PathBuf::from)
        .unwrap_or_default();
    let kernel = if kernel.is_dir() {
        let target = study_dir.join("version/kernel");
        copy_dir(&kernel, &target)?;
        target
    } else {
        kernel
    };
    let (cli, touches) = revision_cli(opts, revision)?;
    let pinned = Pinned {
        name: revision.version.id.clone(),
        head: revision
            .code
            .commit
            .clone()
            .unwrap_or_else(|| revision.code.source_sha256.clone()),
        base_commit: revision.code.commit.clone().unwrap_or_default(),
        note: revision.note.clone(),
        based_on: revision.parent.as_ref().map(|p| p.id.clone()),
        touches,
        cli,
        kernel,
        pinned_unix: crate::provenance::now() as i64,
        model_revision: Some(revision.clone()),
        model_root: Some(model_root.to_owned()),
    };
    std::fs::write(study_dir.join(FILE), serde_json::to_vec_pretty(&pinned)?)?;
    Ok(pinned)
}

pub(crate) fn validate_revision_request(study: &Path, opts: &crate::Opts) -> Result<()> {
    if let Some(requested) = crate::model_version::selected(opts)? {
        let pinned = pinned(study)?.and_then(|p| p.model_revision).context(
            "this Study has no frozen model revision; create a Study with the selected revision",
        )?;
        anyhow::ensure!(
            pinned.version == requested,
            "Study is locked to another model revision"
        );
    }
    Ok(())
}
fn revision_options(pinned: &Pinned, opts: &crate::Opts) -> Result<crate::Opts> {
    let mut flags = opts
        .flags
        .iter()
        .filter(|(k, _)| k != "--model-root")
        .cloned()
        .collect::<Vec<_>>();
    flags.push((
        "--model-root".into(),
        pinned
            .model_root
            .as_ref()
            .context("pinned revision has no registry")?
            .to_string_lossy()
            .into_owned(),
    ));
    Ok(crate::Opts {
        flags,
        positional: opts.positional.clone(),
    })
}
pub(crate) fn validate_pinned(
    pinned: &mut Pinned,
    opts: &crate::Opts,
    kernel: &Path,
    engine: &str,
    preprocessors: &str,
) -> Result<()> {
    let Some(revision) = &pinned.model_revision else {
        return Ok(());
    };
    let options = revision_options(pinned, opts)?;
    crate::model_version::verify_code(&options, &revision.code)?;
    anyhow::ensure!(
        revision.overlay.hybrid.is_none() || engine == "rust",
        "hybrid model revisions require Rust"
    );
    let kernel = if pinned.kernel.as_os_str().is_empty() {
        kernel
    } else {
        &pinned.kernel
    };
    crate::model_version::check_kernel_for_engine(
        revision,
        &colm_kernel::Kernel::open_manifest(kernel)?,
        engine == "rust" && crate::model_version::supports_runtime_crop(&pinned.cli),
    )?;
    let used = if let Some(name) = &revision.code.workspace {
        let cached = crate::model_version::cached_options(&options, &revision.code)?
            .context("missing frozen workspace")?;
        crate::provenance::resolve(
            &crate::provenance::workspace_root(cached.get("--workspace-root")),
            name,
            engine,
            preprocessors,
            kernel,
        )?
        .kernel
    } else {
        kernel.to_owned()
    };
    pinned.kernel = used;
    Ok(())
}
