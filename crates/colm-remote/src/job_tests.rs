use std::io::Write;
#[cfg(unix)]
use std::path::Path;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use super::*;

fn slurm_spec() -> Spec {
    Spec {
        scheduler: Scheduler::Slurm,
        resources: Resources {
            cpus: 8,
            ranks: 0,
            nodes: 0,
            cores_per_node: 0,
            memory_gb: Some(32),
            walltime: Some("02:00:00".into()),
            partition: Some("cpu".into()),
            account: None,
            env_script: Some("module load rust".into()),
            directives: Vec::new(),
        },
        name: "colm_t".into(),
    }
}

#[test]
fn job_scripts_detach_record_and_report() {
    let script = submit_script("/data/colm/", "j-1", "echo hi > out.txt", &Spec::bare()).unwrap();
    assert!(script.contains("mkdir -p '/data/colm/jobs'"));
    assert!(script.contains("mkdir '/data/colm/jobs/j-1' ||"));
    assert!(script.contains("setsid nohup ./script.sh > log 2>&1 < /dev/null &"));
    assert!(script.contains("echo hi > out.txt") && script.contains("COLM_JOB_EXIT_CODE=$?"));
    assert!(!script.contains("#SBATCH"));
    assert!(status_script("/data/colm", "j-1", 40).contains("tail -n 40 log"));
    let cancel = cancel_script("/data/colm", "j-1");
    assert!(cancel.contains("kill \"$1\" -- -\"$P\"") && cancel.contains("signal_group -TERM 2"));
    assert!(submit_script("/r", "job", "true\nCOLM_JOB_EOF\n", &Spec::bare()).is_err());
    assert!(submit_script("/r", "job", "echo COLM_JOB_EOF", &Spec::bare()).is_ok());
    assert!(check_id("20261008-ca-qfo_1").is_ok());
    for bad in ["", "../x", "a/b", "x y"] {
        assert!(check_id(bad).is_err(), "{bad}");
        assert!(job_script("/r", bad, "true", &Spec::bare()).is_err());
    }
}

#[test]
fn scheduler_job_script_has_directives_environment_then_body() {
    let script = job_script("/r", "j-1", "echo body", &slurm_spec()).unwrap();
    let at = |needle: &str| {
        script
            .find(needle)
            .unwrap_or_else(|| panic!("{needle}\n{script}"))
    };
    assert!(script.starts_with("#!/bin/bash\n#SBATCH --job-name=colm_t\n"));
    assert!(at("#SBATCH --time=02:00:00") < at("cd '/r/jobs/j-1'"));
    assert!(at("cd '/r/jobs/j-1'") < at("module load rust"));
    assert!(at("module load rust") < at("echo body"));
    assert!(at("echo body") < at("COLM_JOB_EXIT_CODE=$?"));
}

#[test]
fn lsf_and_pbs_jobs_write_their_log_while_running_and_keep_scheduler_output_apart() {
    for (scheduler, directive) in [
        (Scheduler::Lsf, "#BSUB -oo /r/jobs/j-1/scheduler.log"),
        (Scheduler::Pbs, "#PBS -o /r/jobs/j-1/scheduler.log"),
    ] {
        let spec = Spec {
            scheduler,
            ..slurm_spec()
        };
        let script = job_script("/r", "j-1", "echo body", &spec).unwrap();
        let at = |needle: &str| {
            script
                .find(needle)
                .unwrap_or_else(|| panic!("{needle}\n{script}"))
        };
        assert!(script.contains(directive), "{script}");
        assert!(!script.contains("/r/jobs/j-1/log\n"), "{script}");
        assert!(at("exec >> '/r/jobs/j-1/log' 2>&1") < at("cd '/r/jobs/j-1'"));
    }
    let slurm = job_script("/r", "j-1", "echo body", &slurm_spec()).unwrap();
    assert!(slurm.contains("#SBATCH --output=/r/jobs/j-1/log"));
    assert!(
        !slurm.contains("exec >>"),
        "Slurm writes --output live already"
    );
}

#[cfg(unix)]
#[test]
fn an_lsf_job_log_holds_the_output_before_the_job_ends() {
    let root = std::env::temp_dir().join(format!("colm-lsf-live-log-{}", std::process::id()));
    let dir = root.join("jobs/j-1");
    std::fs::create_dir_all(&dir).unwrap();
    let spec = Spec {
        scheduler: Scheduler::Lsf,
        resources: Resources {
            env_script: None,
            ..slurm_spec().resources
        },
        ..slurm_spec()
    };
    // 作业体在结束前读自己的日志：调度系统结束时才回写的话，这里读到的是空的。
    let body = "echo 'TIMESTEP = 7 | DATE = 2003-01-01-10800'\ngrep -q 'TIMESTEP = 7' log";
    let script = job_script(root.to_str().unwrap(), "j-1", body, &spec).unwrap();
    std::fs::write(dir.join("script.sh"), &script).unwrap();
    let status = std::process::Command::new("bash")
        .arg(dir.join("script.sh"))
        .status()
        .unwrap();
    assert!(status.success());
    assert_eq!(
        std::fs::read_to_string(dir.join("exit_code"))
            .unwrap()
            .trim(),
        "0"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn job_scripts_return_the_recorded_exit_code_to_every_scheduler() {
    let sb = Sandbox::new("recorded-exit-status");
    for scheduler in [
        Scheduler::Bare,
        Scheduler::Slurm,
        Scheduler::Pbs,
        Scheduler::Lsf,
    ] {
        for (body, expected) in [
            ("true", 0),
            ("false\necho should-not-run > continued", 1),
            ("exit 37", 37),
        ] {
            let id = format!("job-{scheduler:?}-{expected}");
            let dir = sb.job_dir(&id);
            std::fs::create_dir_all(&dir).unwrap();
            let spec = Spec {
                scheduler,
                ..Spec::bare()
            };
            let script = job_script(&sb.work(), &id, body, &spec).unwrap();
            std::fs::write(dir.join("script.sh"), script).unwrap();
            let result = Command::new("bash")
                .arg(dir.join("script.sh"))
                .output()
                .unwrap();
            assert_eq!(
                std::fs::read_to_string(dir.join("exit_code"))
                    .unwrap()
                    .trim(),
                expected.to_string()
            );
            assert_eq!(
                result.status.code(),
                Some(expected),
                "{scheduler:?}: scheduler must observe the body's result"
            );
            assert!(!dir.join("continued").exists());
        }
    }
}

#[cfg(unix)]
#[test]
fn recorded_failure_takes_precedence_over_lsf_done() {
    let sb = Sandbox::new("lsf-done-recorded-failure");
    let dir = sb.job_dir("failed");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("scheduler"), "lsf\n").unwrap();
    std::fs::write(dir.join("sched_id"), "555\n").unwrap();
    std::fs::write(dir.join("exit_code"), "1\n").unwrap();
    sb.set("lsf_state", "DONE\n");
    let report = sb.report("failed");
    assert_eq!(report.status.state, State::Finished { exit_code: 1 });
    assert!(report.terminal);
}

#[cfg(unix)]
#[test]
fn a_job_that_cannot_write_its_exit_record_does_not_report_success() {
    let sb = Sandbox::new("exit-record-write-failure");
    let dir = sb.job_dir("blocked-record");
    std::fs::create_dir_all(dir.join("exit_code")).unwrap();
    let script = job_script(&sb.work(), "blocked-record", "true", &Spec::bare()).unwrap();
    let (_, _, success) = sb.run(&script);
    assert!(!success);
}

#[test]
fn status_output_is_parsed() {
    let running = parse_status(
        "state=running\nphase=building the Rust engine\n---log---\nCompiling colm-core\n",
    );
    assert_eq!(running.state, State::Running);
    assert_eq!(running.phase.as_deref(), Some("building the Rust engine"));
    assert_eq!(running.log_tail, "Compiling colm-core\n");
    let done = parse_status("state=finished 0\nphase=\n---log---\n");
    assert_eq!(done.state, State::Finished { exit_code: 0 });
    assert_eq!(done.phase, None);
    assert_eq!(parse_status("state=lost\n---log---\n").state, State::Lost);
    assert_eq!(parse_status("state=unknown\n").state, State::Unknown);
    let queued = parse_status("state=queued\ndetail=PENDING\nphase=\n---log---\n");
    assert_eq!(queued.state, State::Queued);
    assert_eq!(queued.detail.as_deref(), Some("PENDING"));
    let json = serde_json::to_value(&done).unwrap();
    assert_eq!(json["state"], "finished");
    assert_eq!(json["exit_code"], 0);
    assert!(json.get("detail").is_none());
    assert_eq!(serde_json::to_value(&queued).unwrap()["state"], "queued");
}

#[test]
fn a_report_separates_cancelling_from_ended_and_query_failure() {
    // 取消请求在途：状态仍是排队，但前端要知道这是"正在取消"。
    let cancelling = parse_report("state=queued\ndetail=PENDING\ncancel_requested=yes\n").unwrap();
    assert_eq!(cancelling.status.state, State::Queued);
    assert!(cancelling.cancel_requested);
    assert!(!cancelling.terminal);
    assert_eq!(ended(&cancelling.status), None);
    // 有退出码 = 确认终态，不管脚本有没有写 terminal=。
    let finished = parse_report("state=finished 3\ncancel_requested=no\n").unwrap();
    assert_eq!(finished.status.state, State::Finished { exit_code: 3 });
    assert!(finished.terminal);
    assert!(!finished.cancel_requested);
    // 调度器确认终态词才把 lost 变成终态；查无记录（没有 terminal= 行）不是。
    let confirmed = parse_report("state=lost\ndetail=TIMEOUT|0:0\nterminal=confirmed\n").unwrap();
    assert!(confirmed.terminal);
    let recordless = parse_report("state=lost\n").unwrap();
    assert!(!recordless.terminal);
    // 别的状态上误写的 terminal= 不采信：终态只可能是 finished 或调度器确认的 lost。
    let wrong = parse_report("state=running\nterminal=confirmed\n").unwrap();
    assert!(!wrong.terminal);
    // 查询失败是错误，不是状态：错误里带现场原因，方便前端显示也方便排查。
    let error =
        parse_report("state=unknown\nquery=failed squeue: Unable to contact slurm controller\n")
            .unwrap_err()
            .to_string();
    assert!(error.starts_with("查询作业状态失败："), "{error}");
    assert!(
        error.contains("Unable to contact slurm controller"),
        "{error}"
    );
    // 旧格式（没有新行）仍按原样解析，其他远程流程的既有调用方不用跟着改。
    assert_eq!(
        parse_status("state=queued\ndetail=PENDING\n").state,
        State::Queued
    );
}

// ---- 用模拟的调度命令真正执行生成的脚本（bash 与 sed 在 macOS 与 Linux 上都有；调度命令的输出格式照各家文档） ----

// 沙箱用 bash 与 POSIX 工具扮演调度器。Windows 上 `bash` 会落到没装发行版的 WSL，
// 真正提交、轮询作业的测试只在 Unix 上跑。
struct Sandbox {
    root: PathBuf,
    bin: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("colm-remote-sched-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let sandbox = Self { root, bin };
        // Slurm
        sandbox.stub(
            "sbatch",
            "echo \"$@\" > \"$STUBS/sbatch_args\"\necho '4242;cluster1'",
        );
        sandbox.stub("squeue", "cat \"$STUBS/slurm_state\" 2>/dev/null; true");
        sandbox.stub("sacct", "cat \"$STUBS/sacct_out\" 2>/dev/null; true");
        sandbox.stub("scancel", "echo \"$@\" >> \"$STUBS/cancelled\"");
        // PBS
        sandbox.stub(
            "qsub",
            "echo \"$@\" > \"$STUBS/qsub_args\"\necho '777.pbsserver'",
        );
        sandbox.stub(
            "qstat",
            "[ -f \"$STUBS/pbs_state\" ] && echo \"Job Id: 777.pbsserver\" && echo \"    job_state = $(cat \"$STUBS/pbs_state\")\"; true",
        );
        sandbox.stub("qdel", "echo \"$@\" >> \"$STUBS/cancelled\"");
        // LSF
        sandbox.stub(
            "bsub",
            "cat > \"$STUBS/bsub_script\"\necho 'Job <555> is submitted to queue <normal>.'",
        );
        sandbox.stub("bjobs", "cat \"$STUBS/lsf_state\" 2>/dev/null; true");
        sandbox.stub("bkill", "echo \"$@\" >> \"$STUBS/cancelled\"");
        sandbox
    }

    fn stub(&self, name: &str, body: &str) {
        let path = self.bin.join(name);
        std::fs::write(&path, format!("#!/bin/bash\n{body}\n")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    #[cfg(unix)]
    fn set(&self, file: &str, value: &str) {
        std::fs::write(self.bin.join(file), value).unwrap();
    }

    #[cfg(unix)]
    fn unset(&self, file: &str) {
        let _ = std::fs::remove_file(self.bin.join(file));
    }

    #[cfg(unix)]
    fn read(&self, file: &str) -> String {
        std::fs::read_to_string(self.bin.join(file)).unwrap_or_default()
    }

    fn work(&self) -> String {
        self.root.join("work").to_string_lossy().into_owned()
    }

    /// 和 `Ssh::run` 一样把脚本经 stdin 交给 `bash -s`。
    fn run(&self, script: &str) -> (String, String, bool) {
        let mut child = Command::new("bash")
            .arg("-s")
            .env("STUBS", &self.bin)
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin:/usr/sbin:/sbin", self.bin.display()),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(script.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        (
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
            output.status.success(),
        )
    }

    #[cfg(unix)]
    fn status(&self, id: &str) -> Status {
        let (out, err, ok) = self.run(&status_script(&self.work(), id, 5));
        assert!(ok, "{err}");
        parse_status(&out)
    }

    #[cfg(unix)]
    fn report(&self, id: &str) -> Report {
        let (out, err, ok) = self.run(&status_script(&self.work(), id, 5));
        assert!(ok, "{err}");
        parse_report(&out).unwrap_or_else(|error| panic!("{error}\n{out}"))
    }

    #[cfg(unix)]
    fn report_text(&self, id: &str) -> String {
        let (out, err, ok) = self.run(&status_script(&self.work(), id, 5));
        assert!(ok, "{err}");
        out
    }

    #[cfg(unix)]
    fn job_dir(&self, id: &str) -> PathBuf {
        Path::new(&job_dir(&self.work(), id)).to_path_buf()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[cfg(unix)]
#[test]
fn slurm_job_goes_queued_running_finished() {
    let sb = Sandbox::new("slurm");
    let spec = slurm_spec();
    let (out, err, ok) =
        sb.run(&submit_script(&sb.work(), "j-1", "echo run; echo going > phase", &spec).unwrap());
    assert!(ok, "{err}");
    assert_eq!(
        out.trim().lines().last(),
        Some("4242"),
        "the cluster suffix is dropped"
    );
    let dir = sb.job_dir("j-1");
    assert_eq!(
        std::fs::read_to_string(dir.join("sched_id"))
            .unwrap()
            .trim(),
        "4242"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("scheduler"))
            .unwrap()
            .trim(),
        "slurm"
    );
    assert!(sb.read("sbatch_args").contains("--parsable script.sh"));

    sb.set("slurm_state", "PENDING\n");
    let queued = sb.status("j-1");
    assert_eq!(queued.state, State::Queued);
    assert_eq!(queued.detail.as_deref(), Some("PENDING"));

    sb.set("slurm_state", "RUNNING\n");
    assert_eq!(sb.status("j-1").state, State::Running);

    // 调度器真正执行作业脚本：它必须在作业目录之外也能跑（sbatch 会拷贝脚本）。
    let run = Command::new("bash")
        .arg(dir.join("script.sh"))
        .env("PATH", "/usr/bin:/bin")
        .current_dir("/")
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    sb.unset("slurm_state");
    let done = sb.status("j-1");
    assert_eq!(done.state, State::Finished { exit_code: 0 });
    assert_eq!(done.phase.as_deref(), Some("going"));
}

#[cfg(unix)]
#[test]
fn retrying_a_reserved_job_never_launches_it_twice() {
    let sb = Sandbox::new("duplicate-submit");
    let spec = slurm_spec();
    let script = submit_script(&sb.work(), "once", "echo run", &spec).unwrap();
    let (_, error, success) = sb.run(&script);
    assert!(success, "{error}");
    let original = std::fs::read(sb.job_dir("once").join("script.sh")).unwrap();
    let (_, error, success) =
        sb.run(&submit_script(&sb.work(), "once", "echo changed", &spec).unwrap());
    assert!(!success);
    assert!(error.contains("job identity already exists"));
    assert_eq!(
        std::fs::read(sb.job_dir("once").join("script.sh")).unwrap(),
        original
    );
}

#[cfg(unix)]
#[test]
fn slurm_job_the_scheduler_killed_is_lost_with_its_reason() {
    let sb = Sandbox::new("slurm-lost");
    let spec = slurm_spec();
    assert!(
        sb.run(&submit_script(&sb.work(), "j-2", "true", &spec).unwrap())
            .2
    );
    sb.unset("slurm_state");
    sb.set("sacct_out", "TIMEOUT|0:0\n");
    let lost = sb.status("j-2");
    assert_eq!(lost.state, State::Lost);
    assert_eq!(lost.detail.as_deref(), Some("TIMEOUT|0:0"));
    // 调度器确认了结束方式：终态成立（lost 仍不编造退出码，ended 负责说"失败"）。
    let report = sb.report("j-2");
    assert!(report.terminal);
    assert_eq!(ended(&report.status), Some("failed"));
}

// ---- 查询失败不能落成 lost（审查报告第 6 条）：squeue/sacct 是"问调度器"，不是"作业不见了" ----

#[cfg(unix)]
#[test]
fn a_scheduler_that_cannot_be_queried_is_unknown_not_lost() {
    let sb = Sandbox::new("slurm-query-down");
    let spec = slurm_spec();
    assert!(
        sb.run(&submit_script(&sb.work(), "j-q", "true", &spec).unwrap())
            .2
    );
    // 调度器不可用：两条命令都非零退出，stdout 里没有状态可读。
    sb.stub(
        "squeue",
        "echo 'slurm_load_jobs error: Unable to contact slurm controller' >&2; exit 1",
    );
    sb.stub("sacct", "echo 'slurmdbd: cannot connect' >&2; exit 1");
    let text = sb.report_text("j-q");
    // 脚本自己仍 exit 0（这样 ssh 层不把"查询失败"和"连接断了"混在一起），但状态绝不能是 lost。
    assert!(text.contains("state=unknown"), "{text}");
    assert!(text.contains("query=failed"), "{text}");
    assert_eq!(parse_status(&text).state, State::Unknown);
    let error = parse_report(&text).unwrap_err().to_string();
    assert!(error.contains("查询作业状态失败"), "{error}");
    assert!(
        error.contains("Unable to contact slurm controller"),
        "{error}"
    );
    assert!(error.contains("cannot connect"), "{error}");
    assert!(ended(&parse_status(&text)).is_none(), "查询失败不是终态");
}

#[cfg(unix)]
#[test]
fn one_scheduler_command_failing_without_a_record_is_a_query_failure_too() {
    // squeue 挂了、sacct 正常回答"没有记录"：作业可能还在跑（sacct 只收已经结束的），不能当 lost。
    let sb = Sandbox::new("slurm-query-partial");
    let spec = slurm_spec();
    assert!(
        sb.run(&submit_script(&sb.work(), "j-q2", "true", &spec).unwrap())
            .2
    );
    sb.stub(
        "squeue",
        "echo 'Unable to contact slurm controller' >&2; exit 1",
    );
    sb.unset("sacct_out");
    let text = sb.report_text("j-q2");
    assert!(text.contains("query=failed"), "{text}");
    assert!(parse_report(&text).is_err());
    assert_eq!(parse_status(&text).state, State::Unknown);
}

#[cfg(unix)]
#[test]
fn a_scheduler_that_answers_without_a_record_is_lost_but_not_terminal() {
    // 两条命令都正常退出、都没有这个作业：确实查不到（不是查询失败），但没确认怎么结束的。
    let sb = Sandbox::new("slurm-no-record");
    let spec = slurm_spec();
    assert!(
        sb.run(&submit_script(&sb.work(), "j-n", "true", &spec).unwrap())
            .2
    );
    sb.unset("slurm_state");
    sb.unset("sacct_out");
    let report = sb.report("j-n");
    assert_eq!(report.status.state, State::Lost);
    assert_eq!(report.status.detail, None);
    assert!(!report.terminal, "查无记录不是终态");
    assert_eq!(ended(&report.status), None);
}

#[cfg(unix)]
#[test]
fn a_missing_scheduler_message_is_not_a_query_failure() {
    // squeue 对无效作业号也是非零退出；那是回答"没有这个作业号"，不是调度器坏了。
    let sb = Sandbox::new("slurm-invalid-id");
    let spec = slurm_spec();
    assert!(
        sb.run(&submit_script(&sb.work(), "j-i", "true", &spec).unwrap())
            .2
    );
    sb.stub(
        "squeue",
        "echo 'slurm_load_jobs error: Invalid job id specified' >&2; exit 1",
    );
    sb.set("sacct_out", "CANCELLED by 1026|0:0\n");
    let report = sb.report("j-i");
    assert_eq!(report.status.state, State::Lost);
    assert!(report.terminal);
    assert_eq!(ended(&report.status), Some("cancelled"));
}

#[cfg(unix)]
#[test]
fn a_lsf_scheduler_that_is_down_is_not_a_lost_job_but_a_missing_job_is() {
    let sb = Sandbox::new("lsf-down");
    let dir = sb.job_dir("j-lsf");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("scheduler"), "lsf").unwrap();
    std::fs::write(dir.join("sched_id"), "555").unwrap();
    sb.stub("bjobs", "echo 'LSF is down. Please wait' >&2; exit 255");
    let text = sb.report_text("j-lsf");
    assert!(text.contains("query=failed"), "{text}");
    assert!(parse_report(&text).is_err());
    // 调度器明确说没有这个作业：那是回答，落成 lost（但没给结束方式，不是终态）。
    sb.stub("bjobs", "echo 'Job <555> is not found' >&2; exit 255");
    let report = sb.report("j-lsf");
    assert_eq!(report.status.state, State::Lost);
    assert!(!report.terminal);
    assert_eq!(ended(&report.status), None);
}

#[cfg(unix)]
#[test]
fn a_terminal_word_straight_from_squeue_is_not_running() {
    // 取消在途的 Slurm 作业偶尔还在 squeue 里显示终态词：此时不能报 running（那会让前端一直等）。
    let sb = Sandbox::new("slurm-squeue-terminal");
    let spec = slurm_spec();
    assert!(
        sb.run(&submit_script(&sb.work(), "j-t", "true", &spec).unwrap())
            .2
    );
    sb.set("slurm_state", "CANCELLED\n");
    let report = sb.report("j-t");
    assert_eq!(report.status.state, State::Lost);
    assert!(report.terminal);
    assert_eq!(ended(&report.status), Some("cancelled"));
}

#[cfg(unix)]
#[test]
fn a_scheduler_job_without_its_id_yet_is_unknown_not_gone() {
    // 提交窗口里 sched_id 还没写：作业可能正在提交，不能报"没有这个作业"（更不能算终态）。
    let sb = Sandbox::new("sched-no-id");
    let dir = sb.job_dir("j-partial");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("scheduler"), "slurm").unwrap();
    let report = sb.report("j-partial");
    assert_eq!(report.status.state, State::Unknown);
    assert!(!report.terminal);
}

#[cfg(unix)]
#[test]
fn slurm_cancel_acceptance_does_not_forge_a_terminal_state() {
    let sb = Sandbox::new("slurm-cancel");
    let spec = slurm_spec();
    assert!(
        sb.run(&submit_script(&sb.work(), "j-3", "sleep 100", &spec).unwrap())
            .2
    );
    sb.set("slurm_state", "PENDING\n");
    let (out, err, ok) = sb.run(&cancel_script(&sb.work(), "j-3"));
    assert!(ok, "{err}");
    assert!(out.contains("cancellation_requested"));
    assert_eq!(sb.read("cancelled").trim(), "4242");
    assert!(!sb.job_dir("j-3").join("exit_code").exists());
    assert!(
        sb.job_dir("j-3").join("cancel_requested").is_file(),
        "请求被收下只留标记，不写终态"
    );
    // 取消在途：作业仍在排队，状态是 queued + cancel_requested，不是结束。
    let queued = sb.report("j-3");
    assert_eq!(queued.status.state, State::Queued);
    assert!(queued.cancel_requested);
    assert!(!queued.terminal);
    assert_eq!(ended(&queued.status), None);
    sb.set("slurm_state", "RUNNING\n");
    let running = sb.report("j-3");
    assert_eq!(running.status.state, State::Running);
    assert!(running.cancel_requested);
    assert!(!running.terminal);
    // 调度器只是查不到记录：lost 但不是确认终态。
    sb.unset("slurm_state");
    let silent = sb.report("j-3");
    assert_eq!(silent.status.state, State::Lost);
    assert!(!silent.terminal);
    // 调度器确认 CANCELLED：这才算结束，ended 说"已取消"。
    sb.set("sacct_out", "CANCELLED by 1026|0:0\n");
    let confirmed = sb.report("j-3");
    assert_eq!(confirmed.status.state, State::Lost);
    assert!(confirmed.terminal);
    assert_eq!(ended(&confirmed.status), Some("cancelled"));
    assert!(!sb.job_dir("j-3").join("exit_code").exists());
}

#[cfg(unix)]
#[test]
fn slurm_keeps_submission_diagnostics_separate_from_the_job_id() {
    let sb = Sandbox::new("slurm-warning");
    sb.stub(
        "sbatch",
        "echo 'sbatch: warning: account adjusted' >&2; echo '4242;cluster1'",
    );
    let (out, err, ok) = sb.run(&submit_script(&sb.work(), "warn", "true", &slurm_spec()).unwrap());
    assert!(ok, "{err}");
    assert_eq!(out.trim(), "4242");
    assert!(err.contains("account adjusted"), "{err}");
    assert_eq!(
        std::fs::read_to_string(sb.job_dir("warn").join("sched_id")).unwrap(),
        "4242\n"
    );

    sb.stub("sbatch", "echo 4242 >&2");
    let (_, err, ok) = sb.run(&submit_script(&sb.work(), "empty", "true", &slurm_spec()).unwrap());
    assert!(!ok && err.contains("sbatch gave no job id"), "{err}");
    assert!(!sb.job_dir("empty").join("sched_id").exists());
}

#[cfg(unix)]
#[test]
fn a_failed_submission_is_reported_not_swallowed() {
    let sb = Sandbox::new("slurm-fail");
    sb.stub(
        "sbatch",
        "echo 'sbatch: error: invalid partition specified: nope' >&2; exit 1",
    );
    let (_, err, ok) = sb.run(&submit_script(&sb.work(), "j-4", "true", &slurm_spec()).unwrap());
    assert!(!ok);
    assert!(
        err.contains("sbatch failed") && err.contains("invalid partition"),
        "{err}"
    );
}

#[cfg(unix)]
#[test]
fn a_job_slurm_accepted_despite_an_sbatch_error_is_found_by_its_directory() {
    let sb = Sandbox::new("slurm-garbled");
    sb.stub(
        "sbatch",
        "echo 'sbatch: error: Batch job submission failed: Unexpected message received' >&2; exit 1",
    );
    // squeue lists another job of the user too; only the one in this job's directory counts.
    sb.stub(
        "squeue",
        "echo \"8675098|/elsewhere\"; echo \"8675099|$(pwd -P)\"",
    );
    let (out, err, ok) = sb.run(&submit_script(&sb.work(), "j-6", "true", &slurm_spec()).unwrap());
    assert!(ok, "{err}");
    assert_eq!(out.trim().lines().last(), Some("8675099"));
    assert!(sb.job_dir("j-6").join("sched_id").exists());
    assert!(err.contains("accepted (8675099)"), "{err}");

    // A job that already finished is only in sacct.
    let sb = Sandbox::new("slurm-garbled-done");
    sb.stub("sbatch", "echo 'Unexpected message received' >&2; exit 1");
    sb.stub("sacct", "echo \"8675101|$(pwd -P)\"");
    let (out, err, ok) = sb.run(&submit_script(&sb.work(), "j-7", "true", &slurm_spec()).unwrap());
    assert!(ok, "{err}");
    assert_eq!(out.trim().lines().last(), Some("8675101"));

    // Two candidates are not guessed between.
    let sb = Sandbox::new("slurm-garbled-two");
    sb.stub("sbatch", "echo 'Unexpected message received' >&2; exit 1");
    sb.stub("squeue", "echo \"1|$(pwd -P)\"; echo \"2|$(pwd -P)\"");
    let (_, err, ok) = sb.run(&submit_script(&sb.work(), "j-8", "true", &slurm_spec()).unwrap());
    assert!(!ok);
    assert!(err.contains("sbatch failed"), "{err}");
    assert!(!sb.job_dir("j-8").join("sched_id").exists());
}

#[cfg(unix)]
#[test]
fn pbs_job_states_and_cancel() {
    let sb = Sandbox::new("pbs");
    sb.stub(
        "qsub",
        "echo \"$@\" > \"$STUBS/qsub_args\"; echo 777.pbsserver; echo warning >&2",
    );
    let mut spec = slurm_spec();
    spec.scheduler = Scheduler::Pbs;
    let (out, err, ok) = sb.run(&submit_script(&sb.work(), "j-5", "true", &spec).unwrap());
    assert!(ok, "{err}");
    assert_eq!(out.trim().lines().last(), Some("777.pbsserver"));
    assert!(sb.read("qsub_args").contains("script.sh"));
    let script = std::fs::read_to_string(sb.job_dir("j-5").join("script.sh")).unwrap();
    assert!(script.contains("#PBS -l select=1:ncpus=8:mpiprocs=1:mem=32gb"));

    sb.set("pbs_state", "Q");
    assert_eq!(sb.status("j-5").state, State::Queued);
    sb.set("pbs_state", "R");
    assert_eq!(sb.status("j-5").state, State::Running);
    sb.set("pbs_state", "E");
    assert_eq!(sb.status("j-5").state, State::Running);
    sb.unset("pbs_state");
    assert_eq!(sb.status("j-5").state, State::Lost);

    assert!(sb.run(&cancel_script(&sb.work(), "j-5")).2);
    assert_eq!(sb.read("cancelled").trim(), "777.pbsserver");
    assert!(sb.job_dir("j-5").join("cancel_requested").is_file());
    assert!(!sb.job_dir("j-5").join("exit_code").exists());
}

#[cfg(unix)]
#[test]
fn a_pbs_job_the_scheduler_finished_is_terminal() {
    // qstat -f 没有活动作业，qstat -xf 给出结束状态与退出码：调度器确认了终态。
    let sb = Sandbox::new("pbs-history");
    let dir = sb.job_dir("j-pb");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("scheduler"), "pbs").unwrap();
    std::fs::write(dir.join("sched_id"), "777.pbsserver").unwrap();
    sb.stub(
        "qstat",
        "case \"$1\" in -xf) printf '    job_state = C\\n    Exit_status = 3\\n';; esac",
    );
    let report = sb.report("j-pb");
    assert_eq!(report.status.state, State::Lost);
    assert!(report.terminal);
    assert_eq!(ended(&report.status), Some("failed"), "{:?}", report.status);
    sb.stub("qstat", "case \"$1\" in -xf) echo 'invalid option -- x' >&2; exit 2;; *) echo 'Unknown Job Id' >&2; exit 1;; esac");
    let absent = sb.report("j-pb");
    assert_eq!(absent.status.state, State::Lost);
    assert!(!absent.terminal);
    sb.stub("qstat", "echo '    job_state = Q'");
    assert!(sb.run(&cancel_script(&sb.work(), "j-pb")).2);
    assert_eq!(sb.status("j-pb").state, State::Queued);
    sb.stub("qstat", "echo 'Unknown Job Id' >&2; exit 1");
    assert!(sb.run(&cancel_script(&sb.work(), "j-pb")).2);
    let cancelled = sb.report("j-pb");
    assert!(cancelled.terminal);
    assert_eq!(ended(&cancelled.status), Some("cancelled"));
    // 两条查询命令都连不上：查询失败，不是 lost。
    sb.stub(
        "qstat",
        "echo 'qstat: cannot connect to server' >&2; exit 1",
    );
    let text = sb.report_text("j-pb");
    assert!(text.contains("query=failed"), "{text}");
    assert_eq!(parse_status(&text).state, State::Unknown);
    assert!(parse_report(&text).is_err());
}

#[cfg(unix)]
#[test]
fn lsf_job_states_and_cancel() {
    let sb = Sandbox::new("lsf");
    let mut spec = slurm_spec();
    spec.scheduler = Scheduler::Lsf;
    let (out, err, ok) = sb.run(&submit_script(&sb.work(), "j-6", "true", &spec).unwrap());
    assert!(ok, "{err}");
    assert_eq!(out.trim().lines().last(), Some("555"));
    assert!(
        sb.read("bsub_script").contains("#BSUB -n 8"),
        "bsub reads the script on stdin"
    );

    sb.set("lsf_state", "PEND\n");
    assert_eq!(sb.status("j-6").state, State::Queued);
    sb.set("lsf_state", "RUN\n");
    assert_eq!(sb.status("j-6").state, State::Running);
    // LSF 的 EXIT 是它确认的"非零退出"：终态，不再是"查不到"。
    sb.set("lsf_state", "EXIT\n");
    let failed = sb.report("j-6");
    assert_eq!(failed.status.state, State::Lost);
    assert!(failed.terminal);
    assert_eq!(ended(&failed.status), Some("failed"), "{:?}", failed.status);
    // 取消请求被收下之后出现的 EXIT 是取消的确认。
    std::fs::write(sb.job_dir("j-6").join("cancel_requested"), "").unwrap();
    let cancelled = sb.report("j-6");
    assert_eq!(
        ended(&cancelled.status),
        Some("cancelled"),
        "{:?}",
        cancelled.status
    );
    assert!(cancelled.terminal);
    std::fs::remove_file(sb.job_dir("j-6").join("cancel_requested")).unwrap();

    assert!(sb.run(&cancel_script(&sb.work(), "j-6")).2);
    assert_eq!(sb.read("cancelled").trim(), "555");
    assert!(sb.job_dir("j-6").join("cancel_requested").is_file());
    assert!(!sb.job_dir("j-6").join("exit_code").exists());
}

#[test]
fn submitted_reports_the_right_id_kind() {
    // `submit` 解析最后一行：有调度系统时是字符串作业号，没有时是进程号。
    let bare = Submitted {
        scheduler: "bare",
        pid: Some(12),
        scheduler_id: None,
    };
    assert_eq!(serde_json::to_value(&bare).unwrap()["pid"], 12);
}

#[cfg(unix)]
#[test]
fn cancellation_failures_never_forge_a_terminal_state() {
    for (scheduler, command) in [("slurm", "scancel"), ("pbs", "qdel"), ("lsf", "bkill")] {
        let sb = Sandbox::new(&format!("cancel-fail-{scheduler}"));
        let dir = PathBuf::from(sb.work()).join("jobs/j-fail");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("scheduler"), scheduler).unwrap();
        std::fs::write(dir.join("sched_id"), "123").unwrap();
        sb.stub(command, "echo permission-denied >&2; exit 7");
        let (out, err, ok) = sb.run(&cancel_script(&sb.work(), "j-fail"));
        assert!(!ok && err.contains("permission-denied"), "{out} {err}");
        assert!(!dir.join("exit_code").exists());
        assert!(
            !dir.join("cancel_requested").exists(),
            "取消请求没被收下：不能留下'正在取消'的标记"
        );
        std::fs::write(dir.join("exit_code"), "0").unwrap();
        assert!(sb.run(&cancel_script(&sb.work(), "j-fail")).2);
        assert_eq!(std::fs::read_to_string(dir.join("exit_code")).unwrap(), "0");
    }
}

#[cfg(unix)]
#[test]
fn a_bare_job_without_a_pid_is_unknown_not_gone() {
    let sb = Sandbox::new("bare-no-pid");
    let dir = sb.job_dir("j-bare");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("scheduler"), "bare").unwrap();
    // 占位刚建、launch 还没写下 pid：既不能报 running，也不能报"进程没了"（那会放行重复提交）。
    let report = sb.report("j-bare");
    assert_eq!(report.status.state, State::Unknown);
    assert!(!report.terminal);
    // pid 写下但进程已经不在：没有调度系统可问，进程探测就是确认终态。
    std::fs::write(dir.join("pid"), "99999999").unwrap();
    let gone = sb.report("j-bare");
    assert_eq!(gone.status.state, State::Lost);
    assert!(gone.terminal);
    assert_eq!(ended(&gone.status), None, "进程没了不等于失败");
}

#[cfg(unix)]
#[test]
fn a_missing_darwin_supervisor_does_not_prove_its_child_group_stopped() {
    let sb = Sandbox::new("darwin-supervisor-gone");
    let dir = sb.job_dir("station");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("scheduler"), "bare").unwrap();
    for file in ["pid", "supervisor"] {
        std::fs::write(dir.join(file), "99999999").unwrap();
    }
    let report = sb.report("station");
    assert_eq!(report.status.state, State::Unknown);
    assert!(!report.terminal);
    assert!(!sb.run(&cancel_script(&sb.work(), "station")).2);
    assert!(!dir.join("exit_code").exists());
    std::fs::write(dir.join("exit_code"), "0").unwrap();
    let finished = sb.report("station");
    assert_eq!(finished.status.state, State::Finished { exit_code: 0 });
    assert!(finished.terminal);
}

#[cfg(unix)]
#[test]
fn darwin_bare_jobs_cancel_only_their_own_group_and_keep_natural_exits() {
    let sb = Sandbox::new("darwin-bare");
    sb.stub("uname", "echo Darwin");
    let run = |id, body| {
        let script = submit_script(&sb.work(), id, body, &Spec::bare()).unwrap();
        let (out, err, ok) = sb.run(&script);
        assert!(ok, "{err}");
        let dir = sb.job_dir(id);
        assert_eq!(
            std::fs::read_to_string(dir.join("pid")).unwrap().trim(),
            out.trim()
        );
        dir
    };
    let wait = |id| {
        for _ in 0..100 {
            if sb.job_dir(id).join("exit_code").exists() {
                return sb.report(id);
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        panic!(
            "no exit for {id}: {:?}",
            std::fs::read_to_string(sb.job_dir(id).join("log"))
        );
    };
    let dir = run("active", "trap '' TERM; exec sleep 12");
    assert_eq!(sb.status("active").state, State::Running);
    let pid = std::fs::read(dir.join("pid")).unwrap();
    std::fs::write(dir.join("pid"), "99999999").unwrap();
    assert!(!sb.run(&cancel_script(&sb.work(), "active")).2);
    assert!(!dir.join("cancel_requested").exists());
    std::fs::write(dir.join("pid"), pid).unwrap();
    let (_, err, ok) = sb.run(&cancel_script(&sb.work(), "active"));
    assert!(ok, "{err}");
    let report = wait("active");
    assert!(report.terminal);
    assert_eq!(ended(&report.status), Some("cancelled"));

    let dir = run("finished", "exit 7");
    assert_eq!(
        wait("finished").status.state,
        State::Finished { exit_code: 7 }
    );
    assert!(sb.run(&cancel_script(&sb.work(), "finished")).2);
    assert!(!dir.join("cancelled").exists());
}

#[cfg(unix)]
#[test]
fn bare_query_tracks_surviving_group_members() {
    let sb = Sandbox::new("bare-group");
    let script = format!(
        "kill() {{ [ \"$*\" = '-0 -- -98765' ]; }}\n{}",
        crate::sched::QUERY.replace("$(cat pid 2>/dev/null)", "98765")
    );
    let (out, _, _) = sb.run(&script);
    assert!(
        out.contains("state=running") && !out.contains("terminal=confirmed"),
        "{out}"
    );
}

#[cfg(unix)]
#[test]
fn bare_cancel_only_escalates_a_surviving_member_with_original_identity() {
    for mode in ["survived", "replaced", "finished", "gone", "denied"] {
        let sb = Sandbox::new(mode);
        let setup = r#"
cd "$STUBS"
mkdir -p proc/123 proc/124
echo 123 > pid
echo ./script.sh > proc/123/cmdline
start() { printf '1 (name) '; printf '0 %.0s' {1..19}; echo "$1"; }
start 10 > proc/123/stat
start 20 > proc/124/stat
sleep() { :; }
readlink() { pwd -P; }
ps() {
  case "$2" in
    uid=) id -u ;;
    sid=) echo 123 ;;
    *) for n in 123 124; do if [ -e "proc/$n/stat" ]; then echo "$n 123 123 $(id -u) S"; fi; done ;;
  esac
}
kill() {
  case "$1" in
    -TERM)
      rm proc/123/stat
      case "$MODE" in
        replaced) start 21 > proc/124/stat ;;
        finished) rm proc/124/stat; echo 0 > exit_code; return 1 ;;
        denied) return 1 ;;
      esac ;;
    -KILL) rm proc/124/stat; [ "$MODE" != gone ] || return 1; touch escalated ;;
  esac
}
"#;
        let (_, err, ok) = sb.run(&format!(
            "MODE={mode}\n{setup}\n{}",
            sched::CANCEL.replace("/proc/", "proc/")
        ));
        assert_eq!(
            ok,
            matches!(mode, "survived" | "gone" | "finished"),
            "{mode}: {err}"
        );
        assert_eq!(sb.bin.join("escalated").is_file(), mode == "survived");
        assert_eq!(sb.bin.join("exit_code").is_file(), ok);
        assert_eq!(
            sb.bin.join("cancelled").is_file(),
            matches!(mode, "survived" | "gone")
        );
        if mode == "finished" {
            assert_eq!(sb.read("exit_code").trim(), "0");
        }
    }
}

#[test]
fn cancellation_rejects_unknown_schedulers_and_unsafe_bare_pids() {
    for scheduler in ["unknown", "bare"] {
        let sb = Sandbox::new(&format!("cancel-invalid-{scheduler}"));
        let dir = PathBuf::from(sb.work()).join("jobs/j-invalid");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("scheduler"), scheduler).unwrap();
        std::fs::write(dir.join("pid"), "0").unwrap();
        assert!(!sb.run(&cancel_script(&sb.work(), "j-invalid")).2);
        assert!(!dir.join("exit_code").exists());
    }
}

#[test]
fn engine_markers_accept_source_and_prebuilt_and_refuse_injection() {
    for id in ["0123456789abcdef", "pre-0123456789abcdef"] {
        assert!(engine_body(id, "true")
            .unwrap()
            .starts_with(&format!("# colm-engine-snapshot: {id}\n")));
    }
    for id in [
        "",
        "../engine",
        "pre-0123456789abcdeF",
        "0123456789abcdef\nfalse",
    ] {
        assert!(engine_body(id, "true").is_err());
    }
}

#[cfg(unix)]
#[test]
fn stale_bare_pid_cannot_cancel_an_unrelated_process() {
    let sb = Sandbox::new("stale-bare-pid");
    let dir = sb.job_dir("stale");
    std::fs::create_dir_all(&dir).unwrap();
    // Our test process cannot be this job's session leader with this job's cwd.
    std::fs::write(dir.join("pid"), std::process::id().to_string()).unwrap();
    let (_, error, ok) = sb.run(&format!("set -e\n{}", cancel_script(&sb.work(), "stale")));
    assert!(!ok && error.contains("job process"), "{error}");
    assert!(!dir.join("exit_code").exists());
}

// ---- 按节点打包（crate::pack）：载体脚本真的在沙箱里跑，flock 与 setsid 用替身（macOS 没有） ----

#[cfg(unix)]
fn pack_sandbox(tag: &str, partition_line: &str) -> Sandbox {
    let sb = Sandbox::new(tag);
    sb.stub("scontrol", &format!("echo '{partition_line}'"));
    // One socket of two cores, four logical CPUs (hyperthreads).
    sb.stub("sinfo", "echo '1 2 4'");
    sb.stub("flock", "exit 0");
    sb.stub("setsid", "exec \"$@\"");
    // Each submission gets the next id and is pending until a test marks it gone.
    sb.stub(
        "sbatch",
        "n=$(cat \"$STUBS/next\" 2>/dev/null || echo 100); echo $((n + 1)) > \"$STUBS/next\"\necho \"$n\" >> \"$STUBS/live\"; pwd >> \"$STUBS/submitted_from\"; echo \"$@\" >> \"$STUBS/sbatch_args\"; echo \"$n\"",
    );
    sb.stub(
        "squeue",
        "while [ $# -gt 0 ]; do [ \"$1\" = -j ] && id=$2; shift; done\n[ -n \"$id\" ] && grep -qx \"$id\" \"$STUBS/live\" 2>/dev/null && echo RUNNING; true",
    );
    sb
}

#[cfg(unix)]
fn pack_spec() -> (Spec, crate::pack::Pack) {
    (
        slurm_spec(),
        crate::pack::Pack {
            pool: "batch-1".into(),
            slots: 0,
        },
    )
}

#[cfg(unix)]
#[test]
fn an_exclusive_partition_queues_sites_and_adds_a_node_job_per_node_of_sites() {
    let sb = pack_sandbox(
        "pack",
        "PartitionName=cpu AllowGroups=ALL OverSubscribe=EXCLUSIVE State=UP",
    );
    let (spec, pack) = pack_spec();
    let bodies = [
        ("j-a", "true"),
        ("j-b", "exit 3"),
        ("j-c", "sleep 20"),
        ("j-d", "true"),
    ];
    for (id, body) in bodies {
        let script = packed_submit_script(&sb.work(), id, body, &spec, &pack).unwrap();
        let (out, err, ok) = sb.run(&script);
        assert!(ok, "{id}: {err}");
        assert_eq!(out.trim().lines().last(), Some("pack batch-1"), "{id}");
        assert_eq!(
            std::fs::read_to_string(sb.job_dir(id).join("scheduler")).unwrap(),
            "slurm-pack\n"
        );
    }
    // Two slots per node (sinfo): a and b share the first node job, c needs a second; d fits.
    assert_eq!(sb.read("live").lines().collect::<Vec<_>>(), ["100", "101"]);
    let pool = std::path::PathBuf::from(crate::pack::pool_dir(&sb.work(), "batch-1"));
    assert_eq!(
        std::fs::read_to_string(pool.join("slots")).unwrap().trim(),
        "2"
    );
    let carrier = std::fs::read_to_string(pool.join("carriers/c0/script.sh")).unwrap();
    assert!(carrier.contains("#SBATCH --partition=cpu"), "{carrier}");
    assert!(carrier.contains("#SBATCH --cpus-per-task=1"), "{carrier}");
    assert!(
        carrier.contains("#SBATCH --output=carrier.log"),
        "each carrier logs in its own directory"
    );
    let queued = sb.status("j-a");
    assert_eq!(queued.state, State::Queued);
    assert!(queued.detail.unwrap().contains("waiting in node pack"));

    // Cancelling a site no node job has taken: nothing will run it, and nothing forges an exit code.
    let (out, err, ok) = sb.run(&cancel_script(&sb.work(), "j-d"));
    assert!(ok, "{err}");
    assert!(out.contains("cancellation_requested"));
    assert!(
        sb.read("cancelled").is_empty(),
        "the node job itself is never scancelled"
    );
    let cancelled = sb.status("j-d");
    assert_eq!(cancelled.state, State::Lost);
    assert_eq!(
        cancelled.detail.as_deref(),
        Some("cancelled before it started")
    );

    // Run the first node job as Slurm would, with two cores.
    let child = Command::new("bash")
        .arg(pool.join("carriers/c0/script.sh"))
        .current_dir(pool.join("carriers/c0"))
        .env("STUBS", &sb.bin)
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin:/usr/sbin:/sbin", sb.bin.display()),
        )
        .env("SLURM_JOB_ID", "100")
        .env("SLURM_CPUS_ON_NODE", "2")
        .env("COLM_PACK_LINGER", "2")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let wait_for = |what: &str, done: &dyn Fn() -> bool| {
        for _ in 0..200 {
            if done() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        panic!("timed out waiting for {what}");
    };
    wait_for("c to start", &|| pool.join("claimed/j-c/carrier").is_file());
    let running = sb.status("j-c");
    assert_eq!(running.state, State::Running);
    assert!(running.detail.unwrap().contains("node pack job 100"));
    // Cancelling a running site stops only that site; the node job goes on and then ends.
    let (_, err, ok) = sb.run(&cancel_script(&sb.work(), "j-c"));
    assert!(ok, "{err}");
    let child = std::cell::RefCell::new(child);
    wait_for("the node job to end", &|| {
        child.borrow_mut().try_wait().unwrap().is_some()
    });
    assert_eq!(sb.status("j-a").state, State::Finished { exit_code: 0 });
    assert_eq!(sb.status("j-b").state, State::Finished { exit_code: 3 });
    // 运行中被停下的站点说"已停止"，不是退出码 143 的"失败"。
    let stopped = sb.status("j-c");
    assert_eq!(stopped.state, State::Lost);
    assert_eq!(crate::job::ended(&stopped), Some("cancelled"));
    assert!(stopped.detail.unwrap().contains("exit 143"));
    assert!(
        !pool.join("claimed/j-d/carrier").exists(),
        "a cancelled site never runs"
    );
    assert!(pool.join("carriers/c0/closing").is_file());
    // Every site ran exactly once, in its own directory, with its own log.
    for id in ["j-a", "j-b", "j-c"] {
        assert_eq!(
            std::fs::read_to_string(pool.join(format!("claimed/{id}/carrier"))).unwrap(),
            "100\n"
        );
    }
}

#[cfg(unix)]
#[test]
fn a_shared_partition_packs_too_and_asks_for_a_whole_node() {
    // land02: shared nodes, but at most three running jobs per user.
    let sb = pack_sandbox("pack-shared", "PartitionName=cpu OverSubscribe=NO State=UP");
    let (spec, pack) = pack_spec();
    let script = packed_submit_script(&sb.work(), "j-s", "true", &spec, &pack).unwrap();
    let (out, err, ok) = sb.run(&script);
    assert!(ok, "{err}");
    assert_eq!(out.trim().lines().last(), Some("pack batch-1"));
    assert_eq!(
        std::fs::read_to_string(sb.job_dir("j-s").join("scheduler")).unwrap(),
        "slurm-pack\n"
    );
    let pool = std::path::PathBuf::from(crate::pack::pool_dir(&sb.work(), "batch-1"));
    assert_eq!(
        std::fs::read_to_string(pool.join("slots")).unwrap().trim(),
        "2",
        "physical cores"
    );
    let submitted = sb.read("submitted_from");
    assert_eq!(submitted.lines().count(), 1, "one node job");
    assert!(submitted.contains("carriers/c0"), "{submitted}");
    // Its node job asks for every logical CPU of a node, so the two cores are really its own.
    assert!(
        sb.read("sbatch_args").contains("--cpus-per-task=4"),
        "{}",
        sb.read("sbatch_args")
    );
}

#[cfg(unix)]
#[test]
fn a_site_whose_node_job_cannot_be_submitted_leaves_the_queue() {
    let sb = pack_sandbox("pack-fail", "PartitionName=cpu OverSubscribe=EXCLUSIVE");
    sb.stub(
        "sbatch",
        "echo 'sbatch: error: invalid account' >&2; exit 1",
    );
    let (spec, pack) = pack_spec();
    let script = packed_submit_script(&sb.work(), "j-f", "true", &spec, &pack).unwrap();
    let (_, err, ok) = sb.run(&script);
    assert!(!ok);
    assert!(
        err.contains("sbatch failed") && err.contains("invalid account"),
        "{err}"
    );
    let pool = std::path::PathBuf::from(crate::pack::pool_dir(&sb.work(), "batch-1"));
    assert!(
        !pool.join("queue/j-f").exists(),
        "no node job would ever run it"
    );
    assert!(!sb.job_dir("j-f").join("sched_id").exists());
    // 确定不会再跑：留下标记，之后核对这次提交时据此判失败、放开重新提交。
    assert!(sb.job_dir("j-f").join("submit_failed").is_file());
    assert!(pool.join("carriers/c0/closing").exists());
}

#[cfg(unix)]
#[test]
fn a_claimed_station_survives_an_extra_carrier_submission_failure() {
    let sb = pack_sandbox("pack-claimed", "PartitionName=cpu OverSubscribe=EXCLUSIVE");
    sb.stub(
        "sbatch",
        r#"test ! -e ../../../../jobs/j-f/sched_id || exit 4
mkdir ../../claimed/j-f
echo 100 > ../../claimed/j-f/carrier
echo "invalid id""#,
    );
    // An invalid response skips Slurm's delayed recovery loop.
    sb.stub("squeue", "echo COMPLETED");
    let (spec, pack) = pack_spec();
    let script = packed_submit_script(&sb.work(), "j-f", "true", &spec, &pack).unwrap();
    let (_, err, ok) = sb.run(&script);
    assert!(ok, "{err}");
    assert!(!sb.job_dir("j-f").join("submit_failed").exists());
    assert_eq!(
        std::fs::read_to_string(sb.job_dir("j-f").join("sched_id"))
            .unwrap()
            .trim(),
        "batch-1"
    );
    for (scheduler, mock, state) in [
        ("slurm", "squeue", "COMPLETED"),
        ("pbs", "qstat", "job_state = C"),
    ] {
        sb.stub(mock, &format!("echo '{state}'"));
        let (out, _, _) = sb.run(&format!(
            "{}\nCOLM_BASE={scheduler}; colm_alive 100",
            crate::pack::ALIVE
        ));
        assert!(out.is_empty(), "{out}");
    }
}

#[cfg(unix)]
#[test]
fn a_partition_that_hands_out_whole_node_memory_gets_a_fair_share_per_cpu() {
    // land02 (Slurm 19.05, CR_CORE_MEMORY): without --mem a job takes the node's whole memory.
    let line = |extra: &str| format!("PartitionName=cpu Default=YES MaxNodes=3 {extra} State=UP");
    let submit = |tag: &str, partition: &str, memory: Option<u32>| {
        let sb = Sandbox::new(tag);
        sb.stub("scontrol", &format!("echo '{partition}'"));
        sb.stub("sinfo", "printf '320000 96\\n384000 96+\\n'");
        let mut spec = slurm_spec();
        spec.resources.memory_gb = memory;
        let (_, err, ok) = sb.run(&submit_script(&sb.work(), "j-m", "true", &spec).unwrap());
        assert!(ok, "{err}");
        sb.read("sbatch_args")
    };
    let args = submit(
        "mem-unlimited",
        &line("OverSubscribe=NO DefMemPerNode=UNLIMITED"),
        None,
    );
    assert!(
        args.contains("--mem-per-cpu=3333M"),
        "smallest node per CPU: {args}"
    );
    for (tag, partition, memory) in [
        (
            "mem-set",
            line("OverSubscribe=NO DefMemPerNode=UNLIMITED"),
            Some(32),
        ),
        (
            "mem-exclusive",
            line("OverSubscribe=EXCLUSIVE DefMemPerNode=UNLIMITED"),
            None,
        ),
        (
            "mem-default",
            line("OverSubscribe=NO DefMemPerCPU=2000"),
            None,
        ),
    ] {
        let args = submit(tag, &partition, memory);
        assert!(!args.contains("--mem-per-cpu"), "{tag}: {args}");
    }
}

#[test]
fn a_job_the_scheduler_ended_without_an_exit_code_is_over() {
    let lost = |detail: Option<&str>| Status {
        state: State::Lost,
        phase: None,
        detail: detail.map(str::to_owned),
        log_tail: String::new(),
    };
    // land02: queued jobs cancelled before they started (sacct `CANCELLED by 1026|0:0`).
    assert_eq!(
        ended(&lost(Some("CANCELLED by 1026|0:0"))),
        Some("cancelled")
    );
    assert_eq!(
        ended(&lost(Some("cancelled before it started"))),
        Some("cancelled")
    );
    assert_eq!(ended(&lost(Some("TIMEOUT|0:0"))), Some("failed"));
    assert_eq!(
        ended(&lost(Some("node pack job 100 OUT_OF_MEMORY|0:125"))),
        Some("failed")
    );
    // Unclear endings stay lost: a COMPLETED job without an exit code, or no record at all.
    assert_eq!(ended(&lost(Some("COMPLETED|0:0"))), None);
    assert_eq!(ended(&lost(None)), None);
    let finished = Status {
        state: State::Finished { exit_code: 0 },
        ..lost(Some("CANCELLED"))
    };
    assert_eq!(ended(&finished), None, "an exit code decides by itself");
}

#[cfg(unix)]
#[test]
fn an_lsf_batch_is_packed_with_a_whole_node_per_job() {
    // 摆渡船: LSF, 48 cores per node in the server settings (2 here).
    let sb = pack_sandbox("pack-lsf", "unused");
    sb.stub(
        "bsub",
        "n=$(cat \"$STUBS/next\" 2>/dev/null || echo 700); echo $((n + 1)) > \"$STUBS/next\"\necho \"$n\" >> \"$STUBS/live\"; printf '%s\\n' \"$*\" >> \"$STUBS/bsub_args\"; cat > /dev/null; echo \"Job <$n> is submitted to queue <normal>.\"",
    );
    sb.stub(
        "bjobs",
        "for a in \"$@\"; do id=$a; done\ngrep -qx \"$id\" \"$STUBS/live\" 2>/dev/null && echo RUN; true",
    );
    let mut spec = slurm_spec();
    spec.scheduler = Scheduler::Lsf;
    spec.resources.partition = Some("normal".into());
    let pack = crate::pack::Pack {
        pool: "batch-l".into(),
        slots: 2,
    };
    for (id, body) in [("j-a", "true"), ("j-b", "exit 4"), ("j-c", "true")] {
        let (out, err, ok) =
            sb.run(&packed_submit_script(&sb.work(), id, body, &spec, &pack).unwrap());
        assert!(ok, "{id}: {err}");
        assert_eq!(out.trim().lines().last(), Some("pack batch-l"));
        assert_eq!(
            std::fs::read_to_string(sb.job_dir(id).join("scheduler")).unwrap(),
            "lsf-pack\n"
        );
    }
    let args = sb.read("bsub_args");
    assert_eq!(
        args.lines().count(),
        2,
        "two node jobs for three stations at two per node"
    );
    assert!(
        args.lines()
            .all(|line| line.contains("-n 2 -R span[hosts=1]")),
        "{args}"
    );
    let waiting = sb.status("j-a");
    assert_eq!(waiting.state, State::Queued);
    assert!(waiting
        .detail
        .unwrap()
        .contains("waiting in node pack: 700 RUN"));
    // The first node job runs as LSF would start it.
    let pool = std::path::PathBuf::from(crate::pack::pool_dir(&sb.work(), "batch-l"));
    let out = Command::new("bash")
        .arg(pool.join("carriers/c0/script.sh"))
        .current_dir(pool.join("carriers/c0"))
        .env("STUBS", &sb.bin)
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin:/usr/sbin:/sbin", sb.bin.display()),
        )
        .env("LSB_JOBID", "700")
        .env("COLM_PACK_LINGER", "2")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(pool.join("claimed/j-a/carrier")).unwrap(),
        "700\n"
    );
    assert_eq!(sb.status("j-a").state, State::Finished { exit_code: 0 });
    assert_eq!(sb.status("j-b").state, State::Finished { exit_code: 4 });
}

#[cfg(unix)]
#[test]
fn a_bare_batch_without_setsid_fails_before_claiming_the_job() {
    let sb = pack_sandbox("pack-missing-setsid", "unused");
    let (_, pack) = pack_spec();
    let script = packed_submit_script(&sb.work(), "j-x", "true", &Spec::bare(), &pack).unwrap();
    let (_, err, ok) = sb.run(&format!(
        "command() {{ if [ \"$2\" = setsid ]; then return 1; fi; builtin command \"$@\"; }}\n{script}"
    ));
    assert!(!ok && err.contains("require setsid"), "{err}");
    assert!(!sb.job_dir("j-x").exists());
}

#[cfg(unix)]
#[test]
fn a_machine_without_a_scheduler_runs_its_batch_in_one_background_carrier() {
    let sb = pack_sandbox("pack-bare", "unused");
    // Record how the carrier would be started instead of starting it.
    sb.stub("setsid", "echo \"$@\" >> \"$STUBS/setsid_args\"");
    let pack = crate::pack::Pack {
        pool: "batch-b".into(),
        slots: 4,
    };
    let (out, err, ok) =
        sb.run(&packed_submit_script(&sb.work(), "j-x", "true", &Spec::bare(), &pack).unwrap());
    assert!(ok, "{err}");
    assert_eq!(out.trim().lines().last(), Some("pack batch-b"));
    assert_eq!(
        std::fs::read_to_string(sb.job_dir("j-x").join("scheduler")).unwrap(),
        "bare-pack\n"
    );
    // The carrier is started in the background; give it a moment to record how.
    for _ in 0..50 {
        if !sb.read("setsid_args").is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(sb.read("setsid_args").contains("nohup ./script.sh"));
    let pool = std::path::PathBuf::from(crate::pack::pool_dir(&sb.work(), "batch-b"));
    let pid = std::fs::read_to_string(pool.join("carriers/c0/sched_id")).unwrap();
    assert!(
        pid.trim().parse::<u32>().is_ok(),
        "the carrier is known by its process id"
    );
}

#[cfg(unix)]
#[test]
fn a_station_outcome_stays_unconfirmed_after_its_lsf_carrier_ends() {
    let sb = pack_sandbox("pack-lsf-gone", "unused");
    sb.stub(
        "bsub",
        "cat > /dev/null; echo 'Job <900> is submitted to queue <normal>.'",
    );
    // 901 ended (EXIT); 902 cannot be asked (LSF down); anything else is unknown to LSF.
    sb.stub(
        "bjobs",
        "for a in \"$@\"; do id=$a; done\ncase $id in 901) echo EXIT;; 902) echo 'LSF is down. Please wait' >&2; exit 255;; *) echo \"Job <$id> is not found\" >&2;; esac",
    );
    let mut spec = slurm_spec();
    spec.scheduler = Scheduler::Lsf;
    let pack = crate::pack::Pack {
        pool: "batch-g".into(),
        slots: 1,
    };
    let pool = std::path::PathBuf::from(crate::pack::pool_dir(&sb.work(), "batch-g"));
    for (id, carrier) in [("j-x", "901"), ("j-y", "902"), ("j-z", "903")] {
        let (_, err, ok) =
            sb.run(&packed_submit_script(&sb.work(), id, "true", &spec, &pack).unwrap());
        assert!(ok, "{id}: {err}");
        // Claimed by a node job that then went away without the station writing its exit code.
        std::fs::create_dir_all(pool.join(format!("claimed/{id}"))).unwrap();
        std::fs::write(
            pool.join(format!("claimed/{id}/carrier")),
            format!("{carrier}\n"),
        )
        .unwrap();
    }
    let ended = sb.status("j-x");
    assert_eq!(ended.state, State::Unknown);
    assert_eq!(crate::job::ended(&ended), None, "{:?}", ended.detail);
    assert!(ended
        .detail
        .unwrap()
        .contains("station outcome unconfirmed"));
    let silent = sb.report_text("j-y");
    assert!(parse_report(&silent)
        .unwrap_err()
        .to_string()
        .contains("LSF is down"));
    let missing = sb.report("j-z");
    assert!(!missing.terminal, "missing history is not a confirmed end");
    assert_eq!(crate::job::ended(&missing.status), None);
}

// 入队一侧拿着 `$P/.lock` 的 flock 起载体；没有调度系统时载体是直接起的后台进程，继承了 8 号描述符就
// 一直占着这把锁，后面的站点全卡在 flock 上（2026-10-22，T7920 上停了 5 分钟）。沙箱里 flock 是替身，
// 所以直接看载体进程手里还有没有 8 号描述符。
#[cfg(unix)]
#[test]
fn a_bare_carrier_does_not_carry_the_enqueue_lock_away() {
    let sb = pack_sandbox("pack-bare-lock", "unused");
    sb.stub(
        "setsid",
        "if [ -e /dev/fd/8 ]; then echo open; else echo closed; fi >> \"$STUBS/fd8\"",
    );
    let pack = crate::pack::Pack {
        pool: "batch-l".into(),
        slots: 4,
    };
    let (_, err, ok) =
        sb.run(&packed_submit_script(&sb.work(), "j-l", "true", &Spec::bare(), &pack).unwrap());
    assert!(ok, "{err}");
    for _ in 0..50 {
        if !sb.read("fd8").is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!(sb.read("fd8").trim(), "closed");
}

#[cfg(unix)]
#[test]
fn packed_status_preserves_scheduler_evidence_and_station_results() {
    let sb = Sandbox::new("pack-report");
    let dir = sb.job_dir("j-pack");
    let pool = sb.root.join("pool");
    let claim = pool.join("claimed/j-pack");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::create_dir_all(&claim).unwrap();
    std::fs::write(dir.join("pool"), pool.to_str().unwrap()).unwrap();
    std::fs::write(claim.join("carrier"), "4242").unwrap();
    for (scheduler, live, queued, terminal) in [
        ("slurm", "RUNNING", "PENDING", "COMPLETED|0:0"),
        ("pbs", "R", "Q", "F"),
        ("lsf", "RUN", "PEND", "DONE"),
    ] {
        std::fs::write(dir.join("scheduler"), format!("{scheduler}-pack")).unwrap();
        let state_file = format!("{scheduler}_state");
        sb.set(&state_file, live);
        assert_eq!(sb.report("j-pack").status.state, State::Running);
        sb.set(&state_file, queued);
        assert_eq!(sb.report("j-pack").status.state, State::Queued);
        if scheduler == "slurm" {
            sb.unset(&state_file);
            sb.set("sacct_out", terminal);
        } else {
            sb.set(&state_file, terminal);
        }
        let report = sb.report("j-pack");
        assert!(!report.terminal, "{scheduler}");
        assert_eq!(report.status.state, State::Unknown);
        assert_eq!(
            ended(&report.status),
            None,
            "carrier success cannot confirm the station has stopped"
        );
        std::fs::write(dir.join("exit_code"), "0").unwrap();
        assert_eq!(
            sb.report("j-pack").status.state,
            State::Finished { exit_code: 0 }
        );
        std::fs::remove_file(dir.join("exit_code")).unwrap();
        sb.unset(&state_file);
        sb.unset("sacct_out");
        let missing = sb.report("j-pack");
        assert!(!missing.terminal);
        assert_eq!(ended(&missing.status), None);
        let command = match scheduler {
            "slurm" => "squeue",
            "pbs" => "qstat",
            _ => "bjobs",
        };
        sb.stub(command, "echo scheduler_unavailable >&2; exit 1");
        assert!(parse_report(&sb.report_text("j-pack")).is_err());
    }
    std::fs::write(dir.join("scheduler"), "slurm-pack").unwrap();
    sb.stub("squeue", "echo 'CANCELLED|by request'");
    let cancelled = sb.report("j-pack");
    assert!(!cancelled.terminal);
    assert_eq!(ended(&cancelled.status), None);
    let (_, error, ok) = sb.run(&cancel_script(&sb.work(), "j-pack"));
    assert!(ok, "{error}");
    let requested = sb.report("j-pack");
    assert!(requested.cancel_requested);
    assert!(!requested.terminal);
    assert_eq!(ended(&requested.status), None);
    assert!(claim.join("cancel").is_file());
    sb.stub("squeue", "echo scheduler_unavailable >&2; exit 1");
    assert!(parse_report(&sb.report_text("j-pack")).is_err());
    sb.stub(
        "squeue",
        "echo 7 > exit_code; echo scheduler_unavailable >&2; exit 1",
    );
    assert_eq!(
        sb.report("j-pack").status.state,
        State::Finished { exit_code: 7 },
        "station result published during the query takes precedence"
    );
}

#[cfg(unix)]
#[test]
fn a_pack_wrapper_result_survives_carrier_loss_without_forging_cancellation() {
    let sb = Sandbox::new("pack-unharvested-result");
    let dir = sb.job_dir("j-pack");
    let pool = sb.root.join("pool");
    let claim = pool.join("claimed/j-pack");
    let carrier = pool.join("carriers/c0");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::create_dir_all(&claim).unwrap();
    std::fs::create_dir_all(carrier.join("done")).unwrap();
    std::fs::write(dir.join("scheduler"), "slurm-pack").unwrap();
    std::fs::write(dir.join("pool"), pool.to_str().unwrap()).unwrap();
    let no_receipt = sb.report("j-pack");
    assert_eq!(no_receipt.status.state, State::Unknown);
    assert!(!no_receipt.terminal);
    std::fs::write(claim.join("carrier"), "4242").unwrap();
    std::fs::write(carrier.join("sched_id"), "4242").unwrap();
    sb.set("sacct_out", "COMPLETED|0:0");
    for invalid in ["", "unfinished", "-1", "256", "18446744073709551615"] {
        std::fs::write(carrier.join("done/j-pack"), invalid).unwrap();
        assert!(!sb.report("j-pack").terminal, "{invalid:?}");
    }
    std::fs::write(carrier.join("done/j-pack"), "143\n").unwrap();
    std::fs::create_dir_all(carrier.join("term")).unwrap();
    std::fs::write(carrier.join("term/j-pack"), "1").unwrap();
    assert!(
        !sb.report("j-pack").terminal,
        "leader exit cannot confirm group termination"
    );
    std::fs::remove_file(carrier.join("term/j-pack")).unwrap();
    std::fs::write(claim.join("cancel"), "").unwrap();
    std::fs::write(dir.join("cancel_requested"), "").unwrap();
    let report = sb.report("j-pack");
    assert_eq!(report.status.state, State::Finished { exit_code: 143 });
    assert_eq!(
        ended(&report.status),
        None,
        "no invented cancellation label"
    );
    assert!(report.terminal);
    assert!(
        !dir.join("exit_code").exists(),
        "query must remain read-only"
    );
    assert!(!dir.join("cancelled").exists());
    std::fs::write(carrier.join("done/j-pack"), "0\n").unwrap();
    assert_eq!(
        sb.report("j-pack").status.state,
        State::Finished { exit_code: 0 }
    );
    // A reused scheduler id cannot identify the carrier uniquely.
    let other = pool.join("carriers/c1");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("sched_id"), "4242").unwrap();
    assert!(!sb.report("j-pack").terminal);
    std::fs::write(other.join("sched_id"), "9999").unwrap();
    std::fs::write(carrier.join("sched_id"), "9999").unwrap();
    assert!(!sb.report("j-pack").terminal, "no matching carrier");
    std::fs::write(carrier.join("sched_id"), "4242").unwrap();
    std::fs::write(dir.join("exit_code"), "7").unwrap();
    assert_eq!(
        sb.report("j-pack").status.state,
        State::Finished { exit_code: 7 }
    );
}

#[cfg(unix)]
#[test]
fn an_unclaimed_pack_station_can_be_cancelled_without_inventing_a_carrier_end() {
    let sb = Sandbox::new("pack-unclaimed-report");
    let dir = sb.job_dir("j-pack");
    let pool = sb.root.join("pool");
    let carrier = pool.join("carriers/c0");
    std::fs::create_dir_all(&dir).unwrap();
    for child in ["queue", "claimed", "carriers/c0"] {
        std::fs::create_dir_all(pool.join(child)).unwrap();
    }
    std::fs::write(dir.join("scheduler"), "slurm-pack").unwrap();
    std::fs::write(dir.join("pool"), pool.to_str().unwrap()).unwrap();
    std::fs::write(pool.join("queue/j-pack"), "").unwrap();
    assert_eq!(
        sb.report("j-pack").status.state,
        State::Queued,
        "carrier publication still pending"
    );
    std::fs::write(carrier.join("sched_id"), "4242").unwrap();
    sb.set("sacct_out", "COMPLETED|0:0");
    let report = sb.report("j-pack");
    assert!(
        !report.terminal,
        "a future carrier may still claim this station"
    );
    assert_eq!(ended(&report.status), None);
    assert_eq!(
        report.status.state,
        State::Queued,
        "the station remains safely cancellable through the normal UI and CLI"
    );
    sb.stub("squeue", "echo scheduler_unavailable >&2; exit 1");
    sb.unset("sacct_out");
    assert!(parse_report(&sb.report_text("j-pack")).is_err());
    let (_, err, ok) = sb.run(&cancel_script(&sb.work(), "j-pack"));
    assert!(ok, "{err}");
    let report = sb.report("j-pack");
    assert!(report.terminal);
    assert_eq!(ended(&report.status), Some("cancelled"));
    assert!(
        pool.join("claimed/j-pack/cancelled").exists(),
        "the claim prevents any later carrier running the cancelled station"
    );
}

#[cfg(unix)]
#[test]
fn a_packed_station_can_finish_after_its_bare_carrier_is_killed() {
    let sb = pack_sandbox("pack-carrier-killed", "unused");
    let spec = Spec {
        scheduler: Scheduler::Slurm,
        ..Spec::bare()
    };
    let pack = crate::pack::Pack {
        pool: "batch-survivor".into(),
        slots: 1,
    };
    let body = "echo ready > started\nfor ((i=0; i<300; i++)); do [ -f release ] && break; sleep 0.05; done\n[ -f release ]";
    let (_, error, ok) =
        sb.run(&packed_submit_script(&sb.work(), "j-survivor", body, &spec, &pack).unwrap());
    assert!(ok, "{error}");
    // The scheduler stub reserves the carrier; this test owns its actual process.
    let dir = sb.job_dir("j-survivor");
    std::fs::write(dir.join("scheduler"), "bare-pack").unwrap();
    let pool = std::path::PathBuf::from(crate::pack::pool_dir(&sb.work(), &pack.pool));
    let mut carrier = Command::new("bash")
        .arg(pool.join("carriers/c0/script.sh"))
        .current_dir(pool.join("carriers/c0"))
        .env("STUBS", &sb.bin)
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin:/usr/sbin:/sbin", sb.bin.display()),
        )
        .env("COLM_PACK_LINGER", "2")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !dir.join("started").is_file() {
        assert!(
            std::time::Instant::now() < deadline,
            "station did not start"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    carrier.kill().unwrap();
    carrier.wait().unwrap();
    let still_owned = sb.report("j-survivor");
    assert_eq!(still_owned.status.state, State::Unknown);
    assert!(!still_owned.terminal);
    assert_eq!(ended(&still_owned.status), None);
    std::fs::write(dir.join("release"), "").unwrap();
    while !dir.join("exit_code").is_file() {
        assert!(
            std::time::Instant::now() < deadline,
            "station did not finish"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(
        sb.report("j-survivor").status.state,
        State::Finished { exit_code: 0 }
    );
}

#[cfg(unix)]
#[test]
fn operator_stop_reconciles_only_claimed_unknown_pack_and_preserves_real_results() {
    let sb = Sandbox::new("operator-stop");
    let dir = sb.job_dir("j-pack");
    let pool = sb.root.join("pool");
    let claim = pool.join("claimed/j-pack");
    let carrier = pool.join("carriers/c0");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::create_dir_all(carrier.join("done")).unwrap();
    std::fs::write(dir.join("scheduler"), "slurm-pack").unwrap();
    std::fs::write(dir.join("sched_id"), "j-pack").unwrap();
    std::fs::write(dir.join("pool"), pool.to_str().unwrap()).unwrap();
    let script = confirm_stopped_script(&sb.work(), "j-pack");
    assert!(!sb.run(&script).2, "an unclaimed station cannot be closed");
    std::fs::create_dir_all(&claim).unwrap();
    assert!(
        !sb.run(&script).2,
        "missing carrier receipt must not authorize a possible future launch"
    );
    assert!(!dir.join("operator_stop").exists());
    std::fs::write(claim.join("carrier"), "4242").unwrap();
    std::fs::write(carrier.join("sched_id"), "4242").unwrap();
    sb.set("slurm_state", "RUNNING");
    assert!(
        !sb.run(&script).2,
        "live carrier requires normal cancellation"
    );
    assert!(!dir.join("operator_stop").exists());
    sb.unset("slurm_state");
    sb.set("sacct_out", "COMPLETED|0:0");
    let forged = dir.join("forged-audit");
    std::fs::write(&forged, "slurm-pack:j-pack:j-pack\n").unwrap();
    std::os::unix::fs::symlink(&forged, dir.join("operator_stop")).unwrap();
    assert!(!sb.run(&script).2, "symlink audit must be rejected");
    assert!(!sb.report("j-pack").terminal);
    std::fs::remove_file(dir.join("operator_stop")).unwrap();
    let (out, err, ok) = sb.run(&script);
    assert!(ok, "{err}");
    let report = parse_report(&out).unwrap();
    assert!(report.terminal);
    assert_eq!(ended(&report.status), Some("cancelled"));
    assert!(!dir.join("exit_code").exists());
    assert!(!dir.join("cancel_requested").exists(), "no kill request");
    let audit = std::fs::read_to_string(dir.join("operator_stop")).unwrap();
    assert!(audit.contains("operator=") && audit.contains("confirmed_at="));
    assert!(sb.run(&script).2);
    assert_eq!(
        std::fs::read_to_string(dir.join("operator_stop")).unwrap(),
        audit
    );
    std::fs::write(carrier.join("done/j-pack"), "0").unwrap();
    assert_eq!(
        sb.report("j-pack").status.state,
        State::Finished { exit_code: 0 }
    );
    std::fs::write(dir.join("exit_code"), "7").unwrap();
    assert_eq!(
        sb.report("j-pack").status.state,
        State::Finished { exit_code: 7 }
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("operator_stop")).unwrap(),
        audit
    );
}

#[cfg(unix)]
#[test]
fn operator_stop_reprobe_never_overwrites_an_existing_wrapper_result() {
    let sb = Sandbox::new("operator-stop-result");
    let dir = sb.job_dir("j-pack");
    let pool = sb.root.join("pool");
    let claim = pool.join("claimed/j-pack");
    let carrier = pool.join("carriers/c0");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::create_dir_all(&claim).unwrap();
    std::fs::create_dir_all(carrier.join("done")).unwrap();
    std::fs::write(dir.join("scheduler"), "slurm-pack").unwrap();
    std::fs::write(dir.join("sched_id"), "j-pack").unwrap();
    std::fs::write(dir.join("pool"), pool.to_str().unwrap()).unwrap();
    std::fs::write(claim.join("carrier"), "4242").unwrap();
    std::fs::write(carrier.join("sched_id"), "4242").unwrap();
    std::fs::write(carrier.join("done/j-pack"), "0").unwrap();
    let (out, err, ok) = sb.run(&confirm_stopped_script(&sb.work(), "j-pack"));
    assert!(ok, "{err}");
    assert_eq!(
        parse_report(&out).unwrap().status.state,
        State::Finished { exit_code: 0 }
    );
    assert!(!dir.join("operator_stop").exists());
}

#[test]
fn scheduler_fields_stay_single_arguments() {
    for scheduler in [Scheduler::Slurm, Scheduler::Pbs, Scheduler::Lsf] {
        let mut spec = slurm_spec();
        spec.scheduler = scheduler;
        assert!(job_script("/data/with spaces", "j", "true", &spec).is_err());
        spec.name = "one\ntwo".into();
        assert!(job_script("/data", "j", "true", &spec).is_err());
    }
    assert!(!confirm_stopped_script("/root", "../bad").contains("../bad"));
}

#[cfg(unix)]
#[test]
fn historical_queries_can_still_describe_an_active_job() {
    let sb = Sandbox::new("active-in-history");
    let dir = sb.job_dir("j-active");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("exit_code"), "").unwrap();
    std::fs::write(dir.join("scheduler"), "slurm").unwrap();
    std::fs::write(dir.join("sched_id"), "123").unwrap();
    sb.stub("squeue", "exit 1");
    for (reply, expected) in [("PENDING", State::Queued), ("RUNNING", State::Running)] {
        sb.set("sacct_out", &format!("{reply}|0:0"));
        assert_eq!(sb.status("j-active").state, expected);
    }
    assert!(sb.run(&cancel_script(&sb.work(), "j-active")).2);
    assert_eq!(sb.read("cancelled").trim(), "123");
    std::fs::write(dir.join("scheduler"), "pbs").unwrap();
    for (reply, expected) in [("Q", State::Queued), ("R", State::Running)] {
        sb.stub(
            "qstat",
            &format!("[ \"$1\" = -xf ] || exit 1; echo '    job_state = {reply}'"),
        );
        assert_eq!(sb.status("j-active").state, expected);
    }
}

#[cfg(unix)]
#[test]
fn packed_cancellation_holds_the_slot_until_the_group_exits() {
    let sb = pack_sandbox("pack-survivor", "PartitionName=cpu Default=YES");
    let (mut spec, pack) = pack_spec();
    spec.resources.partition = None;
    sb.stub("sinfo", "printf 'other 1 1 2\\ncpu* 1 4 8\\n'");
    let script = packed_submit_script(&sb.work(), "j", "true", &spec, &pack).unwrap();
    let (_, err, ok) = sb.run(&script);
    assert!(ok, "{err}");
    let pool = PathBuf::from(crate::pack::pool_dir(&sb.work(), "batch-1"));
    assert_eq!(
        std::fs::read_to_string(pool.join("slots")).unwrap().trim(),
        "4"
    );
    let carrier = pool.join("carriers/c0");
    let run = format!(
        r#"cd {} || exit 1
SLURM_SUBMIT_DIR=$PWD
COLM_PACK_LINGER=2
mkdir -p running pg term done ../../claimed/j
echo 123 > running/j
echo 123 > pg/j
echo 143 > done/j
echo 1 > term/j
# Model a surviving group without sending a signal.
kill() {{
  case "$1" in
  -0) [ ! -f escalated ];;
  -KILL) [ -f running/j ] && [ ! -e "$JOBS/j/exit_code" ] || exit 2; touch escalated;;
  *) exit 3;;
  esac
}}
loops=0
sleep() {{ loops=$((loops + 1)); [ "$loops" -lt 5 ] || exit 4; }}
source ./script.sh
"#,
        quote(carrier.to_str().unwrap())
    );
    let (_, err, ok) = sb.run(&run);
    assert!(ok, "{err}");
    assert!(carrier.join("escalated").exists());
    assert!(sb.job_dir("j").join("cancelled").exists());
}
