//! 远程作业：每个作业一个目录 `<根>/jobs/<作业号>/`，里面有 `script.sh`、`log`、`phase`（当前阶段，脚本自己写）与
//! `exit_code`；没有调度系统时还有 `pid`，有调度系统时是 `scheduler` 与 `sched_id`。作业号由本地生成；关掉
//! 应用也能凭它接着查状态、看日志、取消。
//!
//! 没有调度系统（`Scheduler::Bare`）时用 `setsid nohup` 直接后台运行；Slurm、PBS、LSF 由 [`crate::sched`] 生成
//! 指令头与提交、查询、取消的命令。

use anyhow::{bail, Context, Result};
use serde::Serialize;

use crate::sched::{self, Resources, Scheduler};
use crate::ssh::{quote, Ssh};

/// 作业目录。
pub fn job_dir(root: &str, id: &str) -> String {
    format!("{}/jobs/{id}", root.trim_end_matches('/'))
}

/// 作业号只许字母、数字、`-`、`_`（拼进路径前挡住 `..` 之类）。
pub fn check_id(id: &str) -> Result<()> {
    if id.is_empty()
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        bail!("not a job id: {id}");
    }
    Ok(())
}

/// 怎么提交：哪种调度系统、要什么资源、作业叫什么。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spec {
    pub scheduler: Scheduler,
    pub resources: Resources,
    pub name: String,
}

impl Spec {
    /// 没有调度系统：直接后台运行。
    pub fn bare() -> Self {
        Self {
            scheduler: Scheduler::Bare,
            resources: Resources {
                cpus: 1,
                ..Resources::default()
            },
            name: "colm".into(),
        }
    }
}

/// 作业脚本（`script.sh` 的全文）：调度指令头、环境准备、作业体、退出码。
/// 提交前可以把它给用户看。
pub fn job_script(root: &str, id: &str, body: &str, spec: &Spec) -> Result<String> {
    check_id(id)?;
    let dir = job_dir(root, id);
    // LSF 的 `-oo` 和 PBS 的 `-o` 要等作业结束才把输出写回去（摆渡船实测 2026-10-20：作业 08:55 开始，
    // `log` 直到 08:58 结束才出现），运行期间读不到阶段、步数和日志。这两种由脚本自己把输出实时追加到
    // `log`，调度系统的输出另写到 `scheduler.log`，结束时就不会把 `log` 盖掉。Slurm 的 `--output` 本来就是实时写的。
    let spooled = matches!(spec.scheduler, Scheduler::Lsf | Scheduler::Pbs);
    let header = sched::directives(
        spec.scheduler,
        &spec.name,
        &format!("{dir}/{}", if spooled { "scheduler.log" } else { "log" }),
        &spec.resources,
    )?;
    let mut script = String::from("#!/bin/bash\n");
    for line in header {
        script.push_str(&line);
        script.push('\n');
    }
    if spooled {
        script.push_str(&format!("exec >> {} 2>&1\n", quote(&format!("{dir}/log"))));
    }
    script.push_str(&format!("cd {} || exit 1\n", quote(&dir)));
    if let Some(env) = &spec.resources.env_script {
        let normalized = env.replace("\r\n", "\n").replace('\r', "\n");
        script.push_str(normalized.trim_end());
        script.push('\n');
    }
    // `set -e`：作业体里任何一步失败就停，退出码如实反映（否则最后一条命令的状态会把前面的失败盖住）。
    // The scheduler must see the body's result, not the successful receipt write.
    script.push_str(&format!(
        "(\nset -e\n{body}\n)\nCOLM_JOB_EXIT_CODE=$?\n[ ! -d exit_code ] || exit 1\nCOLM_RECEIPT=$(mktemp ./exit_code.XXXXXX) || exit 1\necho \"$COLM_JOB_EXIT_CODE\" > \"$COLM_RECEIPT\" && mv -f \"$COLM_RECEIPT\" exit_code || exit 1\nexit \"$COLM_JOB_EXIT_CODE\"\n"
    ));
    anyhow::ensure!(
        !script.contains('\0') && !script.lines().any(|line| line == "COLM_JOB_EOF"),
        "the job script contains a reserved script delimiter"
    );
    Ok(script)
}

/// 提交作业的远程脚本：写下作业脚本，交给调度系统（或脱离 ssh 会话在后台跑），最后一行回报作业号。
/// 作业脚本里可以 `echo 阶段 > phase` 报告进度；结束时写下退出码。
pub fn submit_script(root: &str, id: &str, body: &str, spec: &Spec) -> Result<String> {
    submit_script_with(root, id, body, spec, sched::launch(spec.scheduler), "", "")
}

/// Fence ownership and job-directory creation together, then unlock before a slow scheduler call.
pub fn fenced_submit_script(
    root: &str,
    id: &str,
    body: &str,
    spec: &Spec,
    before_create: &str,
    after_create: &str,
) -> Result<String> {
    submit_script_with(
        root,
        id,
        body,
        spec,
        sched::launch(spec.scheduler),
        before_create,
        after_create,
    )
}

/// 和 [`submit_script`] 一样，但放进这一批的节点队列（[`crate::pack`]），由载体按节点打包运行。
pub fn packed_submit_script(
    root: &str,
    id: &str,
    body: &str,
    spec: &Spec,
    pack: &crate::pack::Pack,
) -> Result<String> {
    let launch = crate::pack::launch(root, id, pack, spec.scheduler, &spec.resources)?;
    // Packed stations rely on setsid for group cancellation, even on macOS.
    let check = if spec.scheduler == Scheduler::Bare {
        "command -v setsid >/dev/null 2>&1 || { echo 'packed background jobs require setsid; submit individually or install setsid' >&2; exit 1; }\n"
    } else {
        ""
    };
    submit_script_with(root, id, body, spec, &launch, check, "")
}

fn submit_script_with(
    root: &str,
    id: &str,
    body: &str,
    spec: &Spec,
    launch: &str,
    before_create: &str,
    after_create: &str,
) -> Result<String> {
    let dir = quote(&job_dir(root, id));
    let script = job_script(root, id, body, spec)?;
    let prelude = if spec.scheduler == Scheduler::Bare {
        crate::probe::BUILD_PATH_PRELUDE
    } else {
        sched::PATH_PRELUDE
    };
    Ok(format!(
        "set -e\n{prelude}mkdir -p {jobs}\n{before_create}mkdir {dir} || {{ echo 'job identity already exists; inspect its status instead of resubmitting' >&2; exit 1; }}\n{after_create}cd {dir}\ncat > script.sh <<'COLM_JOB_EOF'\n{script}COLM_JOB_EOF\nchmod +x script.sh\n{launch}",
        jobs = quote(&format!("{}/jobs",root.trim_end_matches('/'))),
    ))
}

/// 作业状态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum State {
    /// 调度系统里排队，还没开始。
    Queued,
    Running,
    Finished {
        exit_code: i32,
    },
    /// 进程（或队列里的作业）不在了却没留下退出码（机器重启、被杀、超时）。
    Lost,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Status {
    #[serde(flatten)]
    pub state: State,
    pub phase: Option<String>,
    /// 调度系统给的原始状态词（`PENDING`、`TIMEOUT 0:0`…），没有调度系统时为空。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub log_tail: String,
}

/// 一次状态查询的完整结论：`Status` 之外再带上比较页与占位判断需要的两个结论。
///
/// 为什么不在 [`Status`]/[`State`] 上加字段或变体：远程运行、远程研究、打包运行都会构造或穷举这两个
/// 类型（不在本次修复范围），多加一个字段就得同步改那些流程；这里让同一个状态脚本多输出两行，
/// [`status`] 仍返回旧形状，[`report`] 才把新结论交给比较页。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub status: Status,
    /// 已经向调度系统发过取消、它收下了；但作业可能还在排队或运行，终止尚未确认。
    /// 前端据此显示"正在取消"，不能据此写 cancelled。
    pub cancel_requested: bool,
    /// 调度系统确认作业已经结束：有退出码，或调度器给出 CANCELLED/FAILED/COMPLETED 之类终态词
    /// （没有调度系统时是进程探测确认进程不在了）。`state=lost` 只说明"查不到记录"时是 false ——
    /// 那是调度器回答了"没有这个作业"，不是确认它怎么结束的。
    pub terminal: bool,
}

/// 作业不在队列里、也没有退出码（`Lost`），但调度系统明确记下了它怎么结束的：`cancelled` 或 `failed`。
/// land02 实测（2026-10-19）：取消 40 个还在排队的作业后，sacct 是 `CANCELLED by 1026|0:0`；它们从没开始，
/// 所以没有 `exit_code`。只认 `Finished` 时这些站点永远"待核对"，界面一直显示运行中，也不能重新提交。
/// 不编造退出码；调度系统说法含糊（`COMPLETED` 却没有退出码、查不到记录）的仍是 `Lost`。
pub fn ended(status: &Status) -> Option<&'static str> {
    if status.state != State::Lost {
        return None;
    }
    let detail = status.detail.as_deref()?.to_ascii_uppercase();
    if detail.contains("CANCELLED") {
        return Some("cancelled");
    }
    [
        "FAILED",
        "TIMEOUT",
        "OUT_OF_MEMORY",
        "NODE_FAIL",
        "PREEMPTED",
        "BOOT_FAIL",
        "DEADLINE",
    ]
    .iter()
    .any(|word| detail.contains(word))
    .then_some("failed")
}

pub fn status_script(root: &str, id: &str, lines: usize) -> String {
    let dir = quote(&job_dir(root, id));
    format!(
        r#"{prelude}cd {dir} 2>/dev/null || {{ echo "state=unknown"; exit 0; }}
colm_status_query() {{
{query}}}
COLM_QUERY=
if [ ! -s exit_code ]; then COLM_QUERY=$(colm_status_query); fi
if [ -s exit_code ] && [ -f cancelled ]; then echo "state=lost"; echo "detail=CANCELLED by request (exit $(cat exit_code))"; echo "terminal=confirmed"
elif [ -s exit_code ]; then echo "state=finished $(cat exit_code)"
elif [ -f operator_stop ] && [ ! -L operator_stop ] && [ -O operator_stop ] && grep -Fqx -- "$(cat scheduler):$(cat sched_id):${{PWD##*/}}" operator_stop && printf '%s\n' "$COLM_QUERY" | grep -Eq '^state=(unknown|lost)$' && ! printf '%s\n' "$COLM_QUERY" | grep -Eq '^(query=failed|terminal=confirmed)'; then
  echo "state=lost"; echo "detail=CANCELLED: operator verified station processes stopped; original outcome unavailable"; echo "terminal=confirmed"
else printf '%s\n' "$COLM_QUERY"; fi
if [ -f cancel_requested ]; then echo "cancel_requested=yes"; else echo "cancel_requested=no"; fi
echo "phase=$(tail -n 1 phase 2>/dev/null)"
echo "---log---"
tail -n {lines} log 2>/dev/null
true
"#,
        prelude = sched::PATH_PRELUDE,
        query = sched::QUERY,
    )
}

/// Caller must hold the lifecycle lease and prepend the recorded job identity check.
/// Re-probe within this same SSH call before recording the operator's explicit attestation.
pub fn confirm_stopped_script(root: &str, id: &str) -> String {
    if check_id(id).is_err() {
        return "echo 'invalid job id' >&2; exit 1\n".to_owned();
    }
    let report = status_script(root, id, 0);
    format!(
        r#"set -e
[ -O {dir} ] && [ ! -L {dir} ] || {{ echo 'job directory is not owned' >&2; exit 1; }}
colm_report() {{
{report}}}
BEFORE=$(set +e; colm_report)
printf '%s\n' "$BEFORE" | grep -q '^query=failed' && {{ printf '%s\n' "$BEFORE" >&2; exit 1; }}
if printf '%s\n' "$BEFORE" | grep -Eq '^(state=finished |terminal=confirmed)'; then printf '%s\n' "$BEFORE"; exit 0; fi
printf '%s\n' "$BEFORE" | grep -Eq '^state=(unknown|lost)$' || {{ echo 'station is still queued or running' >&2; exit 1; }}
cd {dir}
case "$(cat scheduler)" in *-pack) ;; *) echo 'only packed stations can be reconciled' >&2; exit 1;; esac
P=$(cat pool)
[ -d "$P/claimed/{id}" ] && [ -O "$P/claimed/{id}" ] && [ ! -L "$P/claimed/{id}" ] || {{ echo 'station has no owned claim' >&2; exit 1; }}
C=$(cat "$P/claimed/{id}/carrier" 2>/dev/null)
[ -n "$C" ] || {{ echo 'carrier receipt is missing; a carrier may still launch this station' >&2; exit 1; }}
MATCHES=0
for c in "$P"/carriers/c*; do
  [ -d "$c" ] && [ ! -L "$c" ] && [ -O "$c" ] || continue
  [ "$(cat "$c/sched_id" 2>/dev/null)" = "$C" ] || continue
  MATCHES=$((MATCHES + 1))
done
[ "$MATCHES" -eq 1 ] || {{ echo 'carrier receipt has no unique owned carrier identity' >&2; exit 1; }}
if [ -e operator_stop ] || [ -L operator_stop ]; then
  [ -f operator_stop ] && [ ! -L operator_stop ] && [ -O operator_stop ] && grep -Fqx -- "$(cat scheduler):$(cat sched_id):{id}" operator_stop || {{ echo 'operator audit identity changed' >&2; exit 1; }}
else
  TMP=$(mktemp ./operator_stop.XXXXXX)
  trap 'rm -f "$TMP"' EXIT
  printf '%s\n' "$(cat scheduler):$(cat sched_id):{id}" "operator=$(id -un)" "confirmed_at=$(date -u +%Y-%m-%dT%H:%M:%SZ)" 'basis=operator verified station processes stopped; outcome unavailable' > "$TMP"
  ln "$TMP" operator_stop
  rm -f "$TMP"
  trap - EXIT
fi
set +e
colm_report
"#,
        dir = quote(&job_dir(root, id)),
    )
}

/// 状态脚本解析出来的原始字段。`query_error` 只由 `parse_report` 变成错误：`parse_status` 的历史
/// 调用方（别的远程流程、旧测试文本）不认查询失败这个概念，保持原样返回 `Unknown`。
struct Parsed {
    status: Status,
    cancel_requested: bool,
    terminal: bool,
    query_error: Option<String>,
}

fn parse_fields(text: &str) -> Parsed {
    let (head, log) = text.split_once("---log---\n").unwrap_or((text, ""));
    let mut state = State::Unknown;
    let mut phase = None;
    let mut detail = None;
    let mut cancel_requested = false;
    let mut terminal = false;
    let mut query_error = None;
    for line in head.lines() {
        if let Some(value) = line.strip_prefix("state=") {
            state = match value.split_whitespace().collect::<Vec<_>>().as_slice() {
                ["queued"] => State::Queued,
                ["running"] => State::Running,
                ["lost"] => State::Lost,
                ["finished", code] => State::Finished {
                    exit_code: code.parse().unwrap_or(-1),
                },
                _ => State::Unknown,
            };
        } else if let Some(value) = line.strip_prefix("phase=") {
            phase = Some(value.trim().to_owned()).filter(|p| !p.is_empty());
        } else if let Some(value) = line.strip_prefix("detail=") {
            detail = Some(value.trim().to_owned()).filter(|d| !d.is_empty());
        } else if let Some(value) = line.strip_prefix("cancel_requested=") {
            cancel_requested = value.trim() == "yes";
        } else if let Some(value) = line.strip_prefix("terminal=") {
            terminal = value.trim() == "confirmed";
        } else if let Some(value) = line.strip_prefix("query=failed") {
            let reason = value.trim_start_matches([':', ' ']).trim();
            query_error = Some(if reason.is_empty() {
                "the scheduler did not answer and did not say why".to_owned()
            } else {
                reason.to_owned()
            });
        }
    }
    // 有退出码就是确认终态；`terminal=` 只对 lost 有意义，放在别的状态上不采信（脚本按契约不会那样写，
    // 这里挡住被拼错/旧版本脚本误导的可能）。cancel_requested 在任何状态都保留：排队/运行中带着它
    // 就是前端要显示的"正在取消"。
    if matches!(state, State::Finished { .. }) {
        terminal = true;
    }
    if !matches!(state, State::Lost | State::Finished { .. }) {
        terminal = false;
    }
    Parsed {
        status: Status {
            state,
            phase,
            detail,
            log_tail: crate::auth::redact(log),
        },
        cancel_requested,
        terminal,
        query_error,
    }
}

pub fn parse_status(text: &str) -> Status {
    parse_fields(text).status
}

/// 和 [`parse_status`] 一样解析，但把"查询失败"变成错误。
///
/// 调度器暂时不可用（squeue/sacct 非零退出或命令不存在）时，状态脚本输出 `query=failed <原因>`；
/// 这不是"作业丢了"，绝不能落成 lost/终态：比较页要把这个错误当成"终态暂不可确认"，保留作业身份
/// 继续核对。调用方拿到的是可诊断的错误文本（Tauri 会把它转成 Err 交给前端）。
pub fn parse_report(text: &str) -> Result<Report> {
    let parsed = parse_fields(text);
    if let Some(reason) = parsed.query_error {
        bail!("查询作业状态失败：{reason}");
    }
    Ok(Report {
        status: parsed.status,
        cancel_requested: parsed.cancel_requested,
        terminal: parsed.terminal,
    })
}

/// 取消：调度系统的作业交给它结束；后台进程则结束整个进程组（`setsid` 让作业自成一组）。
pub fn cancel_script(root: &str, id: &str) -> String {
    let dir = quote(&job_dir(root, id));
    format!(
        "{prelude}cd {dir} || exit 1\n{cancel}",
        prelude = sched::PATH_PRELUDE,
        cancel = sched::CANCEL,
    )
}

/// 提交的结果：没有调度系统时是进程号，有调度系统时是它给的作业号。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Submitted {
    pub scheduler: &'static str,
    pub pid: Option<u32>,
    pub scheduler_id: Option<String>,
}

fn engine_body(engine_id: &str, body: &str) -> Result<String> {
    let digest = engine_id.strip_prefix("pre-").unwrap_or(engine_id);
    anyhow::ensure!(
        digest.len() == 16
            && digest
                .bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)),
        "invalid engine snapshot"
    );
    Ok(format!("# colm-engine-snapshot: {engine_id}\n{body}"))
}

pub fn submit(
    ssh: &Ssh,
    root: &str,
    id: &str,
    body: &str,
    spec: &Spec,
    engine_id: &str,
) -> Result<Submitted> {
    submit_with(ssh, root, id, body, spec, engine_id, None)
}

/// 带上批次时站点放进节点队列（任何调度系统都打包）；不带时和 [`submit`] 一样。
pub fn submit_with(
    ssh: &Ssh,
    root: &str,
    id: &str,
    body: &str,
    spec: &Spec,
    engine_id: &str,
    pack: Option<&crate::pack::Pack>,
) -> Result<Submitted> {
    check_id(id)?;
    let body = engine_body(engine_id, body)?;
    let script = match pack {
        Some(pack) => packed_submit_script(root, id, &body, spec, pack)?,
        None => submit_script(root, id, &body, spec)?,
    };
    let out = ssh.run_ok(&script)?;
    let last = out
        .trim()
        .lines()
        .last()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .context("the job did not report an id")?;
    if let Some(batch) = last.strip_prefix("pack ") {
        check_id(batch)?;
        return Ok(Submitted {
            scheduler: match spec.scheduler {
                Scheduler::Slurm => "slurm-pack",
                Scheduler::Lsf => "lsf-pack",
                Scheduler::Pbs => "pbs-pack",
                Scheduler::Bare => "bare-pack",
            },
            pid: None,
            scheduler_id: Some(batch.to_owned()),
        });
    }
    Ok(match spec.scheduler {
        Scheduler::Bare => Submitted {
            scheduler: "bare",
            pid: Some(
                last.parse()
                    .context("the job did not report a process id")?,
            ),
            scheduler_id: None,
        },
        other => Submitted {
            scheduler: other.name(),
            pid: None,
            scheduler_id: Some(last.to_owned()),
        },
    })
}

/// 不带引擎快照的作业（比较页在服务器上装 OpenBench、跑评估）：作业目录、日志、阶段、退出码与取消都和
/// 模拟作业一样。明确标注不使用 CoLM 引擎，让清理程序区分这类作业与缺失标记的旧作业。不支持打包。
pub fn submit_plain(ssh: &Ssh, root: &str, id: &str, body: &str, spec: &Spec) -> Result<Submitted> {
    submit_plain_fenced(ssh, root, id, body, spec, "", "")
}

/// Plain submission with a server-side ownership fence around directory creation.
pub fn submit_plain_fenced(
    ssh: &Ssh,
    root: &str,
    id: &str,
    body: &str,
    spec: &Spec,
    before_create: &str,
    after_create: &str,
) -> Result<Submitted> {
    check_id(id)?;
    let out = ssh.run_ok(&fenced_submit_script(
        root,
        id,
        &format!("# colm-engine-snapshot: none\n{body}"),
        spec,
        before_create,
        after_create,
    )?)?;
    let last = out
        .trim()
        .lines()
        .last()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .context("the job did not report an id")?;
    Ok(match spec.scheduler {
        Scheduler::Bare => Submitted {
            scheduler: "bare",
            pid: Some(
                last.parse()
                    .context("the job did not report a process id")?,
            ),
            scheduler_id: None,
        },
        other => Submitted {
            scheduler: other.name(),
            pid: None,
            scheduler_id: Some(last.to_owned()),
        },
    })
}

pub fn status(ssh: &Ssh, root: &str, id: &str, lines: usize) -> Result<Status> {
    Ok(report(ssh, root, id, lines)?.status)
}

/// 和 [`status`] 同一次查询，但把取消请求/确认终态一起带回来（比较页与占位判断用）。
pub fn report(ssh: &Ssh, root: &str, id: &str, lines: usize) -> Result<Report> {
    check_id(id)?;
    parse_report(&ssh.run_ok(&status_script(root, id, lines))?)
}

pub fn cancel(ssh: &Ssh, root: &str, id: &str) -> Result<()> {
    check_id(id)?;
    ssh.run_ok(&cancel_script(root, id)).map(|_| ())
}

#[cfg(test)]
#[path = "job_tests.rs"]
mod job_tests;
