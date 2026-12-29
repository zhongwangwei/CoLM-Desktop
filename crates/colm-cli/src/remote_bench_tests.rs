#![cfg_attr(windows, allow(unused_imports, dead_code))]
use super::*;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use colm_remote::sched::Scheduler;
use colm_remote::ssh::quote;
use serde_json::json;

#[test]
fn configured_bench_cores_reach_openbench_without_changing_frozen_yaml() {
    let config = "project:\n  num_cores: 8\n  output_dir: output\n";
    let (_, cores) = bench_resources(
        &crate::Opts {
            flags: Vec::new(),
            positional: Vec::new(),
        },
        config,
        Scheduler::Slurm,
    )
    .unwrap();
    let body = super::run_body(
        "/srv/colm",
        "/srv/colm/openbench",
        &request(config),
        "run-cores",
        0,
        cores,
    )
    .unwrap();
    assert!(body.contains("run openbench.yaml --cores 8"));
    assert!(body.contains(&format!("printf '%s' {} > openbench.yaml", quote(config))));
}

fn fixture_body(
    base: &str,
    root: &str,
    request: &RunRequest,
    id: &str,
    created: u64,
) -> anyhow::Result<String> {
    super::run_body(base, root, request, id, created, 4)
}

#[test]
fn comparison_resources_follow_config_and_bound_auto_workers() {
    let options = |cpus: Option<&str>| crate::Opts {
        flags: cpus
            .map(|value| vec![("--cpus".into(), value.into())])
            .unwrap_or_default(),
        positional: Vec::new(),
    };
    let config = "project:\n  num_cores: 8\n";
    let (resources, cores) = bench_resources(&options(None), config, Scheduler::Slurm).unwrap();
    assert_eq!((resources.cpus, resources.ranks, cores), (8, 1, 8));
    assert!(bench_resources(&options(Some("1")), config, Scheduler::Slurm).is_err());
    assert_eq!(
        bench_resources(&options(Some("16")), config, Scheduler::Slurm)
            .unwrap()
            .1,
        8
    );
    for config in [
        "project:\n  num_cores: 0\n",
        "project:\n  num_cores: null\n",
        "project:\n  name: cmp\n",
    ] {
        let (resources, cores) = bench_resources(&options(None), config, Scheduler::Slurm).unwrap();
        assert_eq!((resources.cpus, cores), (4, 4));
        assert_eq!(
            bench_resources(&options(Some("16")), config, Scheduler::Slurm)
                .unwrap()
                .1,
            16
        );
    }
    for config in [
        "project: {num_cores: 8}",
        "project:\n  num_cores: -1\n",
        "project:\n  num_cores: 1.5\n",
        "project:\n  num_cores: 8\n  num_cores: 4\n",
        "project:\n  nested:\n    num_cores: 8\n",
    ] {
        assert!(
            bench_resources(&options(None), config, Scheduler::Slurm).is_err(),
            "{config}"
        );
    }
}

#[test]
fn comparison_resource_keys_cannot_hide_worker_counts() {
    let opts = crate::Opts {
        flags: Vec::new(),
        positional: Vec::new(),
    };
    for config in [
        "project:\n  \"num_\\u0063ores\": 64\n",
        "\"\\u0070roject\":\n  num_cores: 64\n",
        "key: &name num_cores\nproject:\n  *name: 64\n",
        "defaults: &defaults {project: {num_cores: 64}}\n<<: *defaults\n",
        "\"pro\\\nject\":\n  num_cores: 64\n",
    ] {
        assert!(
            bench_resources(&opts, config, Scheduler::Slurm).is_err(),
            "{config}"
        );
    }
    let (resources, cores) = bench_resources(
        &opts,
        "\u{feff}project:\n  num_cores: 8\n",
        Scheduler::Slurm,
    )
    .unwrap();
    assert_eq!((resources.cpus, cores), (8, 8));
}

#[test]
fn project_scalars_cannot_hide_values_on_continuation_lines() {
    for (field, value) in [("num_cores", "8"), ("output_dir", "/tmp/outside")] {
        for head in ["", "null", "safe"] {
            let config = format!("project:\n  {field}: {head}\n    # continuation\n    {value}\n");
            assert!(
                project_scalar_from_config(&config, field).is_err(),
                "{config}"
            );
        }
    }
    assert_eq!(
        configured_bench_cores("project:\n  num_cores:\n  output_dir: output\n").unwrap(),
        None
    );
    assert_eq!(
        output_dir_from_config("project:\n  output_dir:\n  num_cores: 8\n").unwrap(),
        "output"
    );
}

#[test]
fn bare_comparison_keeps_cpu_budget_without_scheduler_node_limits() {
    let mut opts = crate::Opts {
        flags: vec![
            ("--cores-per-node".into(), "8".into()),
            ("--walltime".into(), "not-a-time".into()),
        ],
        positional: Vec::new(),
    };
    let config = "project:\n  num_cores: 16\n";
    let (resources, cores) = bench_resources(&opts, config, Scheduler::Bare).unwrap();
    assert_eq!(
        (resources.cpus, resources.cores_per_node, cores),
        (16, 0, 16)
    );
    for scheduler in [Scheduler::Slurm, Scheduler::Pbs, Scheduler::Lsf] {
        assert!(bench_resources(&opts, config, scheduler).is_err());
    }
    opts.flags[0].1 = "32".into();
    for scheduler in [Scheduler::Slurm, Scheduler::Pbs, Scheduler::Lsf] {
        let error = bench_resources(&opts, config, scheduler).unwrap_err();
        assert!(error.to_string().contains("walltime"));
    }
    opts.flags.push(("--cpus".into(), "8".into()));
    assert!(bench_resources(&opts, config, Scheduler::Bare).is_err());
    opts.flags.last_mut().unwrap().1 = "0".into();
    assert!(bench_resources(&opts, config, Scheduler::Bare).is_err());
}

fn request(config: &str) -> RunRequest {
    RunRequest {
        name: "versions_vs_flux".into(),
        config: config.into(),
        sites: vec![Site {
            id: "AT_Neu".into(),
            station: "AT-Neu".into(),
            history_dir: "/data/x y/out/AT-Neu/history".into(),
            prefix: "AT-Neu_hist_".into(),
            lon: None,
            lat: None,
        }],
        ref_root: Some("/data/ref".into()),
    }
}

/// 不需要 PREPARE 的请求（没有单点模拟）：端到端沙箱里只演 check/run 这一步。
fn frozen_request(config: &str) -> RunRequest {
    RunRequest {
        name: "versions_vs_flux".into(),
        config: config.into(),
        sites: Vec::new(),
        ref_root: None,
    }
}

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("colm-bench-{tag}-{}-{nanos}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 经 stdin 把脚本交给 bash：和 `Ssh::run` 一样，避免把整段脚本塞进命令行参数。
fn bash_with_stdin(args: &[&str], script: &str) -> (bool, String, String) {
    use std::io::Write;
    let mut child = Command::new("bash")
        .args(args)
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
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

fn bash_script(script: &str) -> (bool, String, String) {
    let output = Command::new("bash").arg("-c").arg(script).output().unwrap();
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[cfg(unix)]
#[test]
fn legacy_openbench_scripts_do_not_pin_unrelated_engine_snapshots() {
    let dir = temp_dir("legacy-inventory").canonicalize().unwrap();
    let base = dir.to_str().unwrap();
    let root = format!("{base}/openbench");
    let (archive, sha) = uv_archive("linux-x86_64").unwrap();
    let id = unique_job("run").unwrap();
    let run = fixture_body(base, &root, &request("project:\n  name: cmp\n"), &id, 0).unwrap();
    let install = format!(
        "test -x '{root}/env/bin/python' || {{ echo '先装专用 Python' >&2; exit 1; }}\n\
         {}'{root}/tools/uv' pip install --python '{root}/env/bin/python' colm-openbench=={OPENBENCH_VERSION}\n\
         {}echo '预取地图底图'\n{}",
        exports(&root, &UV_ENV), program_env(&root),
        python_here(&root, PREFETCH_SCRIPT, &[], "COLM_BENCH_PREFETCH")
    );
    for (name, body, scheduler) in [
        (
            unique_job("uv").unwrap(),
            install_uv_body(&root, archive, sha),
            Scheduler::Bare,
        ),
        (unique_job("openbench").unwrap(), install, Scheduler::Bare),
        (id.clone(), run.clone(), Scheduler::Pbs),
    ] {
        let job = dir.join("jobs").join(&name);
        std::fs::create_dir_all(&job).unwrap();
        let spec = Spec {
            scheduler,
            ..Spec::bare()
        };
        std::fs::write(
            job.join("script.sh"),
            job::job_script(base, &name, &body, &spec).unwrap(),
        )
        .unwrap();
    }
    let inventory = || {
        let (ok, stdout, err) =
            bash_script(&colm_remote::engine_inventory::script(base, "list", "", ""));
        assert!(ok, "{err}");
        serde_json::from_str::<serde_json::Value>(&stdout).unwrap()["cleanup_blockers"].clone()
    };
    assert_eq!(inventory(), json!([]));
    let mixed = run.replace(
        "trap _colm_finish_run EXIT",
        "trap _colm_finish_run EXIT\n../engine/0123456789abcdef/bin/colm-cli run",
    );
    std::fs::write(
        dir.join("jobs").join(&id).join("script.sh"),
        job::job_script(base, &id, &mixed, &Spec::bare()).unwrap(),
    )
    .unwrap();
    assert_eq!(inventory().as_array().unwrap().len(), 1);
    std::fs::remove_dir_all(dir).unwrap();
}

/// 生成的作业脚本整份交给 `bash -n` 查语法：作业体是拼出来的 shell，引号或 here-document 出错要在这里暴露。
#[cfg(unix)]
fn assert_bash_parses(body: &str) {
    let script = job::job_script("/srv/colm", "bench-run-1", body, &Spec::bare()).unwrap();
    let (success, _, stderr) = bash_with_stdin(&["-n"], &script);
    assert!(success, "{stderr}\n{script}");
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

fn read_json(path: &Path) -> serde_json::Value {
    serde_json::from_str(&read(path)).unwrap()
}

#[test]
fn unix_seconds_become_the_same_iso_timestamp_the_window_process_writes() {
    assert_eq!(iso8601_utc(0), "1970-01-01T00:00:00Z");
    assert_eq!(iso8601_utc(1_700_000_000), "2023-11-14T22:13:20Z");
    assert_eq!(iso8601_utc(1_700_000_001), "2023-11-14T22:13:21Z");
}

#[test]
fn the_submit_intent_records_the_pre_generated_job_id_before_submitting() {
    let intent = submit_intent("bench-run-7-123", 1_700_000_000, "abc123");
    let value: serde_json::Value = serde_json::from_str(&intent).unwrap();
    assert_eq!(value["id"], "bench-run-7-123");
    assert_eq!(value["created_unix"], 1_700_000_000u64);
    assert_eq!(value["config_sha"], "abc123");
    // 清理/释放脚本用 `sed -n 's/^ *"id": *"..."'` 读它：必须一行一个字段。
    assert!(
        intent
            .lines()
            .any(|line| line.trim_start().starts_with("\"id\":")),
        "{intent}"
    );
}

// ---- R03：远程 output_dir 只能落在本次运行目录内 ----

#[test]
fn remote_output_dir_is_normalized_inside_the_run_directory() {
    // 没写 project.output_dir：沿用 OpenBench 的默认 output。
    assert_eq!(output_dir_from_config("x: 1\n").unwrap(), "output");
    assert_eq!(
        output_dir_from_config("project:\n  name: cmp\n  output_dir: ./custom-output/\n").unwrap(),
        "custom-output"
    );
    assert_eq!(
        output_dir_from_config("project:\n  output_dir: \"a/b\"\n").unwrap(),
        "a/b"
    );
    // 词法上能落回运行目录的 `..` 安全归一，不拒绝。
    assert_eq!(
        output_dir_from_config("project:\n  output_dir: sim/../out\n").unwrap(),
        "out"
    );
    for bad in [
        "../shared",
        "/srv/shared",
        "a/../../out",
        ".",
        "sim/..",
        "~/shared",
        "%USERPROFILE%/out",
        "nested/%COLM_OUTPUT%",
        "$HOME/out",
        "${HOME}/out",
        "nested/$OUTPUT",
    ] {
        let error =
            output_dir_from_config(&format!("project:\n  output_dir: {bad}\n")).unwrap_err();
        let error = error.to_string();
        assert!(error.contains("output_dir"), "{bad:?}: {error}");
    }
    // `output_dir:` 空值在 YAML 是 null：用默认 output，不拒绝。
    assert_eq!(
        output_dir_from_config("project:\n  output_dir:\n").unwrap(),
        "output"
    );
    // 不写在 project 段的 output_dir 不能猜：OpenBench 不会读它，猜错就绕过了隔离。
    assert!(output_dir_from_config("output_dir: /tmp/x\nproject:\n  name: cmp\n").is_err());
    // 嵌在 project 的子块里同样不是 project.output_dir。
    assert!(output_dir_from_config("project:\n  nested:\n    output_dir: ./x\n").is_err());
    // 这些写法能让 OpenBench 看到另一份 output_dir 而逐行扫描看不到：一律拒绝，不猜。
    for unsupported in [
        "project: {name: cmp, output_dir: /tmp/x}\n",
        "project:\n  <<: *defaults\n",
        "---\nproject:\n  output_dir: ./x\n",
        "project:\n  name: cmp\nproject:\n  output_dir: ./x\n",
    ] {
        assert!(
            output_dir_from_config(unsupported).is_err(),
            "{unsupported:?}"
        );
    }
}

/// R03：运行记录里的输出根/报告路径要拼进取回清单，绝对路径与 `..` 不能通过。
#[test]
fn recorded_run_paths_stay_inside_the_run_directory() {
    assert_eq!(
        run_relative_path("results/demo/reports/evaluation_report.html", "report").unwrap(),
        "results/demo/reports/evaluation_report.html"
    );
    for bad in ["../shared", "/tmp/x", "a/../../x", ".", "a//../../x"] {
        assert!(run_relative_path(bad, "report").is_err(), "{bad:?}");
    }
}

#[test]
fn the_run_job_records_and_uses_the_configured_output_dir() {
    let body = fixture_body(
        "/srv/colm",
        "/srv/colm/openbench",
        &request("project:\n  name: cmp\n  output_dir: ./results\n"),
        "bench-run-1",
        0,
    )
    .unwrap();
    let project = "/srv/colm/openbench/projects/versions_vs_flux";
    let run = format!("{project}/runs/bench-run-1");
    assert!(body.contains("\"output_dir\": \"results\""), "{body}");
    // R04：准备结果落进本次运行目录；配置里的 fulllist 位置只放一份指向它的清单副本。
    assert!(body.contains(&format!("'{run}/sim/AT_Neu.nc'")), "{body}");
    assert!(body.contains(&format!("'{run}/sim/AT_Neu.csv'")), "{body}");
    assert!(
        !body.contains(&format!("'{project}/sim/AT_Neu.nc'")),
        "共享目录不能再是准备结果的落点：{body}"
    );
    assert!(
        body.contains(&format!(
            "cp '{run}/sim/AT_Neu.csv' '{project}/sim/AT_Neu.csv'"
        )),
        "{body}"
    );
    #[cfg(unix)]
    assert_bash_parses(&body);
}

// ---- 远程 run 的作业体（C07） ----

#[test]
fn the_run_job_freezes_a_run_snapshot_and_runs_inside_it() {
    let config = "general:\n  name: \"versions_vs_flux\"\n  note: it's $HOME `x`\n";
    let body = fixture_body(
        "/srv/colm",
        "/srv/colm/openbench",
        &request(config),
        "bench-run-9",
        1_700_000_000,
    )
    .unwrap();
    let project = "/srv/colm/openbench/projects/versions_vs_flux";
    let run = format!("{project}/runs/bench-run-9");
    // 冻结文件都写在这次运行的目录里；配置用 printf 原样落盘（不经过 here-document / 变量展开）。
    assert!(
        body.contains(&format!("mkdir -p '{project}/runs'")),
        "{body}"
    );
    assert!(body.contains(&format!("mkdir '{run}'")), "{body}");
    assert!(body.contains(&format!("cd '{run}'")), "{body}");
    assert!(body.contains("> openbench.yaml"), "{body}");
    assert!(body.contains("> sites.json"), "{body}");
    assert!(body.contains("> inputs.json"), "{body}");
    assert!(body.contains("> meta.json"), "{body}");
    assert!(body.contains("\"config_sha\":"), "{body}");
    assert!(
        body.contains("\"created_at\": \"2023-11-14T22:13:20Z\""),
        "{body}"
    );
    assert!(body.contains("\"state\": \"running\""), "{body}");
    // check/run 必须在这次运行的目录里执行（./output 落在 run 目录），不能回到项目根。
    let cd = body.find(&format!("cd '{run}'")).unwrap();
    let check = body.find(" check openbench.yaml").unwrap();
    let run_stage = body.find(" run openbench.yaml").unwrap();
    assert!(cd < check && check < run_stage, "{body}");
    // R04：准备结果在本次运行目录里冻结，配置文本指向的项目 sim/ 只放指向它的清单副本。
    assert!(
        body.contains(&format!("mkdir -p '{project}/sim'")),
        "{body}"
    );
    assert!(body.contains(&format!("'{run}/sim/AT_Neu.nc'")), "{body}");
    assert!(
        body.contains(&format!(
            "cp '{run}/sim/AT_Neu.csv' '{project}/sim/AT_Neu.csv'"
        )),
        "{body}"
    );
    assert!(
        body.contains("export OPENBENCH_REF_ROOT='/data/ref'"),
        "{body}"
    );
    assert!(
        body.contains("export OPENBENCH_HOME='/srv/colm/openbench/home'"),
        "{body}"
    );
    #[cfg(unix)]
    assert_bash_parses(&body);
}

#[test]
fn the_run_job_installs_its_finish_trap_before_doing_any_work() {
    let body = fixture_body(
        "/srv/colm",
        "/srv/colm/openbench",
        &frozen_request("x"),
        "bench-run-7",
        1_700_000_000,
    )
    .unwrap();
    // 收尾 trap 在真正干活之前装好：评估失败/取消时也要写 meta、释放占位。
    let trap = body.find("trap _colm_finish_run EXIT").unwrap();
    let first_work = body.find("test -x").unwrap();
    assert!(trap < first_work, "{body}");
    assert!(body.contains("_colm_finish_run() {"), "{body}");
    assert!(body.contains("_colm_release_active_job"), "{body}");
    // 锁内核对所有权再释放，且 lock helper 在 trap 之前定义。
    let lock = body.find("_colm_lock_acquire() {").unwrap();
    assert!(lock < trap, "{body}");
    assert!(body.contains("rm -rf"), "{body}");
    #[cfg(unix)]
    assert_bash_parses(&body);
}

#[test]
fn the_run_job_refuses_unsafe_names_paths_and_terminators() {
    let base = "/srv/colm";
    let root = "/srv/colm/openbench";
    let mut bad = request("x");
    bad.name = "../escape".into();
    assert!(fixture_body(base, root, &bad, "bench-run-1", 0).is_err());
    let mut bad = request("x");
    bad.sites[0].station = "AT,Neu".into();
    assert!(fixture_body(base, root, &bad, "bench-run-1", 0).is_err());
    let mut bad = request("x");
    bad.sites[0].history_dir = "relative/history".into();
    assert!(fixture_body(base, root, &bad, "bench-run-1", 0).is_err());
    let mut bad = request("x");
    bad.sites[0].prefix = "a*b_hist_".into();
    assert!(fixture_body(base, root, &bad, "bench-run-1", 0).is_err());
    let mut bad = request("x");
    bad.ref_root = Some("data/ref".into());
    assert!(fixture_body(base, root, &bad, "bench-run-1", 0).is_err());
    // 配置里有 NUL 字节时 shell 无法原样写下，宁可提前拒绝。
    let mut bad = request("a\0b");
    bad.sites.clear();
    assert!(fixture_body(base, root, &bad, "bench-run-1", 0).is_err());
}

#[test]
fn the_run_job_refuses_an_oversized_configuration() {
    let mut huge = request("x");
    huge.config = "a".repeat(512 * 1024 + 1);
    huge.sites.clear();
    assert!(fixture_body("/srv/colm", "/srv/colm/openbench", &huge, "bench-run-1", 0).is_err());
}

/// PREPARE 的签名是 `folder prefix out_nc out_csv station [lon] [lat]`：经纬度是成对的可选参数。
/// 缺省时必须停在站点名（多传空参数会让脚本把空串当坐标）；两个都给时按位置紧跟在站点名后面。
#[test]
fn station_coordinates_reach_prepare_only_when_both_are_given() {
    let base = "/srv/colm";
    let root = "/srv/colm/openbench";
    let plain = fixture_body(base, root, &request("x"), "bench-run-1", 0).unwrap();
    assert!(!plain.contains("'-77.5'"), "{plain}");
    let mut located = request("x");
    located.sites[0].lon = Some(-77.5);
    located.sites[0].lat = Some(40.25);
    let body = fixture_body(base, root, &located, "bench-run-1", 0).unwrap();
    assert!(
        body.contains("'AT-Neu' '-77.5' '40.25'"),
        "经纬度要成对跟在 station 后面：{body}"
    );
    #[cfg(unix)]
    assert_bash_parses(&body);
    // 只给一半：签名是成对的，宁可拒绝也不写出半份坐标。
    let mut half = request("x");
    half.sites[0].lon = Some(-77.5);
    assert!(fixture_body(base, root, &half, "bench-run-1", 0).is_err());
    // 范围与 Tauri 侧一致：|lat| <= 90、|lon| <= 360。
    let mut out_of_range = request("x");
    out_of_range.sites[0].lon = Some(400.0);
    out_of_range.sites[0].lat = Some(0.0);
    assert!(fixture_body(base, root, &out_of_range, "bench-run-1", 0).is_err());
}

// ---- 远程 run 的端到端沙箱：冻结、成功指针、失败只写自己 meta（C07） ----

/// 找一个能跑收尾脚本的 python3。优先 PATH 上的（开发机常见 miniforge/homebrew），再退回系统
/// 路径；`/usr/bin/python3` 可能只是 Xcode 的"请安装命令行工具"壳，所以不排在最前。
#[cfg(unix)]
fn system_python3() -> Option<PathBuf> {
    let found = Command::new("bash")
        .arg("-c")
        .arg("command -v python3")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        .filter(|path| !path.is_empty());
    found
        .map(PathBuf::from)
        .filter(|path| path.is_file())
        .or_else(|| {
            [
                "/opt/homebrew/bin/python3",
                "/usr/local/bin/python3",
                "/usr/bin/python3",
            ]
            .iter()
            .map(PathBuf::from)
            .find(|path| path.is_file())
        })
}

#[cfg(unix)]
fn write_executable(path: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, body).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// 一个假"服务器根"：`<base>/openbench/env/bin/{python,openbench}` + `<base>/jobs/<作业号>/`。
/// `openbench` 是本地 bash 替身，`python` 转给系统 python3（收尾脚本只依赖标准库）。
#[cfg(unix)]
struct RunSandbox {
    base: PathBuf,
    root: PathBuf,
}

#[cfg(unix)]
impl RunSandbox {
    fn new(tag: &str, failing: bool) -> Self {
        Self::new_with_output(tag, failing, "output")
    }

    /// 指定 OpenBench 的输出目录（R03：自定义 output_dir 的收尾也要能找到报告）。
    fn new_with_output(tag: &str, failing: bool, output_dir: &str) -> Self {
        let base = temp_dir(&format!("run-{tag}"));
        let root = base.join("openbench");
        std::fs::create_dir_all(root.join("env/bin")).unwrap();
        std::fs::create_dir_all(root.join("projects")).unwrap();
        let python = system_python3().expect("the run-job sandbox needs a python3");
        write_executable(
            &root.join("env/bin/python"),
            &format!(
                "#!/bin/bash\nexec {} \"$@\"\n",
                quote(&python.to_string_lossy())
            ),
        );
        let stub = if failing {
            r#"#!/bin/bash
case "$1" in
check) echo 'check ok'; exit 0;;
run) echo 'boom: metric missing' >&2; exit 3;;
*) echo "unexpected stage $*" >&2; exit 2;;
esac
"#
            .to_owned()
        } else {
            format!(
                r#"#!/bin/bash
case "$1" in
check) echo 'check ok'; exit 0;;
run)
  mkdir -p {output_dir}/demo/reports
  printf '<html>fresh report</html>\n' > {output_dir}/demo/reports/evaluation_report_standalone.html
  echo 'run ok'
  exit 0;;
*) echo "unexpected stage $*" >&2; exit 2;;
esac
"#
            )
        };
        write_executable(&root.join("env/bin/openbench"), &stub);
        Self { base, root }
    }

    fn base_text(&self) -> String {
        self.base.to_string_lossy().into_owned()
    }

    fn root_text(&self) -> String {
        self.root.to_string_lossy().into_owned()
    }

    fn project(&self) -> PathBuf {
        self.root.join("projects/versions_vs_flux")
    }

    fn claim(&self, id: &str, intent: &str) -> String {
        let (ok, out, err) = bash_script(&acquire_script(
            &self.project().to_string_lossy(),
            id,
            intent,
        ));
        assert!(ok, "{err}");
        out.trim().to_owned()
    }

    /// 像真实作业那样执行作业体：`job_script` 外壳（`cd <jobs>/<id>` + `set -e` 子 shell + 写
    /// `exit_code`），stdout/stderr 写进 `<jobs>/<id>/log`（收尾脚本从那里取失败输出）。
    fn run_job(&self, id: &str, body: &str) -> (String, Option<String>) {
        use std::io::Write;
        use std::process::Command;
        let job = self.base.join("jobs").join(id);
        std::fs::create_dir_all(&job).unwrap();
        let script = job::job_script(&self.base_text(), id, body, &Spec::bare()).unwrap();
        let out = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(job.join("log"))
            .unwrap();
        let mut child = Command::new("bash")
            .arg("-s")
            .stdin(Stdio::piped())
            .stdout(out.try_clone().unwrap())
            .stderr(out)
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(script.as_bytes())
            .unwrap();
        child.wait().unwrap();
        let log = std::fs::read_to_string(job.join("log")).unwrap_or_default();
        let code = std::fs::read_to_string(job.join("exit_code"))
            .ok()
            .map(|text| text.trim().to_owned());
        (log, code)
    }
}

#[cfg(unix)]
impl Drop for RunSandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

#[cfg(unix)]
#[test]
fn a_successful_remote_run_freezes_its_snapshot_and_moves_the_success_pointer() {
    if system_python3().is_none() {
        eprintln!("skipping: no python3 available for the run-job sandbox");
        return;
    }
    let sandbox = RunSandbox::new("success", false);
    let id = "bench-run-1-1";
    let created_unix = 1_700_000_000u64;
    let config = "general:\n  name: \"versions_vs_flux\"\n  note: it's $HOME `x`\n";
    let config_sha = sha256_hex(config.as_bytes());
    let request = frozen_request(config);
    let body = fixture_body(
        &sandbox.base_text(),
        &sandbox.root_text(),
        &request,
        id,
        created_unix,
    )
    .unwrap();
    assert_eq!(
        sandbox.claim(id, &submit_intent(id, created_unix, &config_sha)),
        "acquired"
    );
    let (log, code) = sandbox.run_job(id, &body);
    assert_eq!(code.as_deref(), Some("0"), "{log}");

    let project = sandbox.project();
    let run = project.join("runs").join(id);
    // 冻结的配置逐字节等于提交的文本（printf '%s'，不补换行、不展开变量）。
    assert_eq!(
        std::fs::read(run.join("openbench.yaml")).unwrap(),
        config.as_bytes()
    );
    assert_eq!(read_json(&run.join("sites.json")), json!([]));
    let inputs = read_json(&run.join("inputs.json"));
    assert_eq!(inputs["config_sha"], config_sha);
    let meta = read_json(&run.join("meta.json"));
    assert_eq!(meta["run_id"], id);
    assert_eq!(meta["state"], "succeeded");
    assert_eq!(meta["config_sha"], config_sha);
    assert_eq!(meta["created_at"], "2023-11-14T22:13:20Z");
    assert_eq!(
        meta["report"],
        "output/demo/reports/evaluation_report_standalone.html"
    );
    // 只有成功才写指针，且报告路径相对这次运行的目录。
    let latest = read_json(&project.join("latest-success.json"));
    assert_eq!(latest["run_id"], id);
    assert_eq!(latest["config_sha"], config_sha);
    assert_eq!(
        latest["report"],
        "output/demo/reports/evaluation_report_standalone.html"
    );
    assert!(latest["finished_at"].as_str().unwrap().ends_with('Z'));
    assert!(latest["finished_unix"].as_u64().unwrap() > 0);
    // 状态页的"最近一次运行"也从同一次运行的 meta 里读（不是只有 latest-success）：
    // 这条把真实 FINISH_SCRIPT 写出来的 meta 与 status_script/parse_status 串起来验一遍。
    let (ok, text, status_err) = bash_script(&status_script(&sandbox.root_text()));
    assert!(ok, "{status_err}");
    let status = parse_status(&sandbox.root_text(), &text);
    let row = status["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|project| project["name"] == "versions_vs_flux")
        .unwrap();
    assert_eq!(row["latest_success"]["run_id"], id, "{row}");
    let latest_run = &row["latest_run"];
    assert_eq!(latest_run["run_id"], id, "{latest_run}");
    assert_eq!(latest_run["state"], "succeeded", "{latest_run}");
    assert_eq!(latest_run["config_sha"], config_sha, "{latest_run}");
    assert!(
        latest_run["report"].as_str().unwrap().ends_with(&format!(
            "/runs/{id}/output/demo/reports/evaluation_report_standalone.html"
        )),
        "成功运行的报告是运行目录里的绝对路径：{latest_run}"
    );
    // 占位与锁都释放（锁内核对所有权后删）。
    assert!(!project.join(".active-job").exists());
    assert!(!project.join(".active-job.lock").exists());
}

/// R03：自定义 output_dir 的一次运行，meta 与指针里记的都是实际落盘的报告路径，
/// 收尾脚本按它找报告，而不是死看 `output/`。
#[cfg(unix)]
#[test]
fn a_custom_output_dir_run_records_and_finds_its_own_report() {
    if system_python3().is_none() {
        eprintln!("skipping: no python3 available for the run-job sandbox");
        return;
    }
    let sandbox = RunSandbox::new_with_output("custom", false, "results/nested");
    let id = "bench-run-5-5";
    let config = "project:\n  name: versions_vs_flux\n  output_dir: ./results/nested\n";
    let config_sha = sha256_hex(config.as_bytes());
    let request = frozen_request(config);
    let body = fixture_body(
        &sandbox.base_text(),
        &sandbox.root_text(),
        &request,
        id,
        1_700_000_000,
    )
    .unwrap();
    assert_eq!(
        sandbox.claim(id, &submit_intent(id, 1_700_000_000, &config_sha)),
        "acquired"
    );
    let (log, code) = sandbox.run_job(id, &body);
    assert_eq!(code.as_deref(), Some("0"), "{log}");

    let project = sandbox.project();
    let run = project.join("runs").join(id);
    let meta = read_json(&run.join("meta.json"));
    assert_eq!(meta["output_dir"], "results/nested");
    assert_eq!(
        meta["report"],
        "results/nested/demo/reports/evaluation_report_standalone.html"
    );
    let latest = read_json(&project.join("latest-success.json"));
    assert_eq!(
        latest["report"],
        "results/nested/demo/reports/evaluation_report_standalone.html"
    );
    assert!(run
        .join("results/nested/demo/reports/evaluation_report_standalone.html")
        .is_file());
}

#[cfg(unix)]
#[test]
fn a_failed_remote_run_writes_only_its_own_meta_and_keeps_the_success_pointer() {
    if system_python3().is_none() {
        eprintln!("skipping: no python3 available for the run-job sandbox");
        return;
    }
    let sandbox = RunSandbox::new("failed", true);
    let id = "bench-run-2-2";
    let project = sandbox.project();
    std::fs::create_dir_all(project.join("runs")).unwrap();
    let previous = "{\n  \"run_id\": \"bench-run-0\",\n  \"config_sha\": \"old\",\n  \"report\": \"output/old/reports/evaluation_report_standalone.html\",\n  \"finished_at\": \"2026-10-01T00:00:00Z\",\n  \"finished_unix\": 1\n}\n";
    std::fs::write(project.join("latest-success.json"), previous).unwrap();
    let request = frozen_request("x: 1\n");
    let body = fixture_body(
        &sandbox.base_text(),
        &sandbox.root_text(),
        &request,
        id,
        1_700_000_000,
    )
    .unwrap();
    assert_eq!(
        sandbox.claim(
            id,
            &submit_intent(id, 1_700_000_000, &sha256_hex(b"x: 1\n"))
        ),
        "acquired"
    );
    let (log, code) = sandbox.run_job(id, &body);
    assert_eq!(code.as_deref(), Some("3"), "{log}");
    let meta = read_json(&project.join("runs").join(id).join("meta.json"));
    assert_eq!(meta["state"], "failed");
    assert_eq!(meta["report"], serde_json::Value::Null);
    let error = meta["error"].as_str().unwrap();
    assert!(error.starts_with("这次运行失败（退出码 3）"), "{error}");
    assert!(error.contains("boom: metric missing"), "{error}");
    // 上次成功的指针一个字节都没动。
    assert_eq!(read(&project.join("latest-success.json")), previous);
    // 状态页能看到这次失败：latest_run 来自真实 FINISH_SCRIPT 写出的 meta，原因与身份都在
    // （只有 latest-success 的话这里还会显示"还没有运行记录"）。
    let (ok, text, status_err) = bash_script(&status_script(&sandbox.root_text()));
    assert!(ok, "{status_err}");
    let status = parse_status(&sandbox.root_text(), &text);
    let row = status["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|project| project["name"] == "versions_vs_flux")
        .unwrap();
    assert!(row["report"].is_null(), "失败没有报告：{row}");
    assert_eq!(row["latest_success"]["run_id"], "bench-run-0", "{row}");
    let latest_run = &row["latest_run"];
    assert_eq!(latest_run["run_id"], id, "{latest_run}");
    assert_eq!(latest_run["state"], "failed", "{latest_run}");
    let status_error = latest_run["error"].as_str().unwrap();
    assert!(
        status_error.contains("这次运行失败（退出码 3）")
            && status_error.contains("boom: metric missing"),
        "{status_error}"
    );
    assert!(!project.join(".active-job").exists());
}

#[cfg(unix)]
#[test]
fn a_run_job_that_cannot_start_still_releases_the_placeholder() {
    if system_python3().is_none() {
        eprintln!("skipping: no python3 available for the run-job sandbox");
        return;
    }
    let sandbox = RunSandbox::new("noenv", false);
    std::fs::remove_file(sandbox.root.join("env/bin/openbench")).unwrap();
    let id = "bench-run-3-3";
    let request = frozen_request("x: 1\n");
    let body = fixture_body(
        &sandbox.base_text(),
        &sandbox.root_text(),
        &request,
        id,
        1_700_000_000,
    )
    .unwrap();
    assert_eq!(
        sandbox.claim(
            id,
            &submit_intent(id, 1_700_000_000, &sha256_hex(b"x: 1\n"))
        ),
        "acquired"
    );
    let (log, code) = sandbox.run_job(id, &body);
    assert_eq!(code.as_deref(), Some("1"), "{log}");
    assert!(log.contains("先装 OpenBench"), "{log}");
    // 环境没装、作业体第一步就失败：EXIT trap 仍要释放占位（旧实现把 trap 放在 env 检查之后）。
    assert!(!sandbox.project().join(".active-job").exists());
    assert!(!sandbox.project().join("runs").join(id).exists());
}

// ---- GUI-07 服务器侧：同名比较的活动作业占位（C16 锁 + C09 意图） ----

/// 用状态脚本真实的输出格式构造 [`job::Report`]：占位判定只看解析结果，不需要真的连服务器。
fn job_report(
    state: &str,
    detail: Option<&str>,
    terminal: bool,
    cancel_requested: bool,
) -> job::Report {
    let mut text = format!("state={state}\n");
    if let Some(detail) = detail {
        text.push_str(&format!("detail={detail}\n"));
    }
    if terminal {
        text.push_str("terminal=confirmed\n");
    }
    if cancel_requested {
        text.push_str("cancel_requested=yes\n");
    }
    job::parse_report(&text).unwrap()
}

#[test]
fn an_unfinished_comparison_job_has_one_stable_refusal_prefix() {
    let message = active_job_error("bench-run-84692-1792749735388362000");
    assert_eq!(
        message,
        "这个比较还有未完成的评估作业（作业号 bench-run-84692-1792749735388362000）；\
         先核对终态或停止它，避免重复写同一个成果目录。"
    );
    // 前端按这个前缀把中文原句映射成英文提示；改字要同步改比较页的映射。
    assert!(
        message.starts_with("这个比较还有未完成的评估作业（作业号 "),
        "{message}"
    );
    assert!(
        lock_timeout_error().starts_with("这个比较的活动作业锁一直被占用"),
        "{}",
        lock_timeout_error()
    );
}

#[test]
fn only_a_confirmed_terminal_job_frees_the_stale_placeholder() {
    // 排队中/运行中：拒绝重复提交，错误里带的就是占位记的作业号。
    for state in ["queued", "running"] {
        let report = job_report(state, None, false, false);
        assert_eq!(
            active_job_refusal("bench-run-1", &report, false).as_deref(),
            Some(active_job_error("bench-run-1").as_str()),
            "{state}"
        );
    }
    // 取消请求在途、调度器尚未确认：仍然是排队/运行，占位不能放，也不能判终态。
    for state in ["queued", "running"] {
        let cancelling = job_report(state, Some("PENDING"), false, true);
        assert!(
            cancelling.cancel_requested && !cancelling.terminal,
            "{state}"
        );
        assert!(active_job_refusal("bench-run-1", &cancelling, true).is_some());
    }
    // 已确认终态：有退出码，或调度器确认 CANCELLED/FAILED/COMPLETED → 陈旧占位可以清掉重新提交。
    for (state, detail) in [
        ("finished 0", None),
        ("finished 2", None),
        ("lost", Some("CANCELLED by 1026|0:0")),
        ("lost", Some("TIMEOUT|0:0")),
        ("lost", Some("COMPLETED|0:0")),
        ("lost", Some("FAILED (LSF EXIT)")),
    ] {
        let report = job_report(state, detail, true, false);
        assert!(report.terminal, "{state} {detail:?}");
        assert_eq!(
            active_job_refusal("bench-run-1", &report, true),
            None,
            "{state} {detail:?}"
        );
        assert_eq!(
            active_job_refusal("bench-run-1", &report, false),
            None,
            "{state} {detail:?}"
        );
    }
    // 调度器回答了"查不到这个作业"（terminal=false）：不是查询失败，但也没确认怎么结束 ——
    // 不能据此放行重复提交（审查报告第 6 条：以前所有 Lost 都当可结束）。
    let lost = job_report("lost", None, false, false);
    assert!(active_job_refusal("bench-run-1", &lost, true).is_some());
    // Unknown 不能一律当终态：作业目录还在，可能只是这次查不到，宁可拒绝。
    let unknown = job_report("unknown", None, false, false);
    assert!(active_job_refusal("bench-run-1", &unknown, true).is_some());
    // A fresh claim also has no job directory: only fenced stale recovery may free it.
    assert!(active_job_refusal("bench-run-1", &unknown, false).is_some());
}

#[test]
fn only_a_provably_absent_job_may_be_reclaimed_by_the_grace_rule() {
    // C09 的恢复路径：只有"作业确实不存在"的证据才允许按陈旧回收。
    assert!(abandoned_placeholder(
        &job_report("unknown", None, false, false),
        false
    ));
    assert!(!abandoned_placeholder(
        &job_report("unknown", None, false, false),
        true
    ));
    assert!(!abandoned_placeholder(
        &job_report("lost", None, false, false),
        true
    ));
    assert!(!abandoned_placeholder(
        &job_report("lost", Some("COMPLETED|0:0"), true, false),
        true
    ));
    for state in ["queued", "running", "finished 0"] {
        assert!(!abandoned_placeholder(
            &job_report(state, None, false, false),
            false
        ));
    }
}

// ---- R09：已终止、结果未知 ----

#[test]
fn a_job_that_ended_without_an_exit_code_is_terminal_with_an_unknown_result() {
    use JobEnd::{Cancelled, EndedUnknown, Failed, Succeeded};
    let cases: &[(&str, Option<&str>, bool, Option<JobEnd>)] = &[
        ("queued", None, false, None),
        ("running", Some("RUNNING"), false, None),
        ("unknown", None, false, None),
        ("finished 0", None, false, Some(Succeeded)),
        ("finished 3", None, false, Some(Failed)),
        ("lost", Some("CANCELLED by 1026|0:0"), true, Some(Cancelled)),
        ("lost", Some("FAILED (LSF EXIT)"), true, Some(Failed)),
        // COMPLETED 只是退出码还没经 NFS 回来：继续等退出码，不能当成"结果未知"。
        ("lost", Some("COMPLETED|0:0"), true, None),
        // 进程没了、也没有退出码：R09 的"已终止、结果未知"。
        (
            "lost",
            Some("the job process is gone"),
            true,
            Some(EndedUnknown),
        ),
    ];
    for (state, detail, terminal, expected) in cases {
        let report = job_report(state, *detail, *terminal, false);
        assert_eq!(
            JobEnd::from_report(&report),
            *expected,
            "{state} {detail:?} terminal={terminal}"
        );
    }

    // 状态查询把这条路径交给前端：ended=unknown + result_unknown，不再只有 terminal=true。
    let gone = job_report("lost", Some("the job process is gone"), true, false);
    let status = job_status_json("bench-run-1", &gone);
    assert_eq!(status["ended"], "unknown");
    assert_eq!(status["result_unknown"], true);
    assert_eq!(status["terminal"], true);
    // 占位不能继续挡住新提交：进程已经没了，陈旧占位按"重跑"回收。
    assert!(!placeholder_unfinished(&gone, true));
    assert_eq!(active_job_refusal("bench-run-1", &gone, true), None);

    // 正常成功/失败/取消的 JSON 不回归。
    let finished = job_status_json("bench-run-1", &job_report("finished 0", None, false, false));
    assert_eq!(finished["ended"], "succeeded");
    assert_eq!(finished["result_unknown"], false);
    let failed = job_status_json("bench-run-1", &job_report("finished 2", None, false, false));
    assert_eq!(failed["ended"], "failed");
    let cancelled = job_status_json(
        "bench-run-1",
        &job_report("lost", Some("CANCELLED by 1026|0:0"), true, false),
    );
    assert_eq!(cancelled["ended"], "cancelled");
}

#[test]
fn stopping_a_job_whose_process_is_gone_advances_instead_of_failing() {
    // Stop 撞上已经消失的 PID：状态已经是终态，返回可行动的结论而不是 kill 的错误。
    let gone = job_report("lost", Some("the job process is gone"), true, false);
    let outcome = cancel_outcome("bench-run-1", &gone).unwrap();
    assert_eq!(outcome["request_accepted"], false);
    assert_eq!(outcome["ended"], "unknown");
    assert_eq!(outcome["result_unknown"], true);
    assert!(
        outcome["note"].as_str().unwrap().contains("已经不在"),
        "{outcome}"
    );

    // 作业还在排队/运行而取消失败：不能吞掉，返回 None 让调用方报错。
    for state in ["queued", "running"] {
        assert!(
            cancel_outcome("bench-run-1", &job_report(state, None, false, false)).is_none(),
            "{state}"
        );
    }
    // COMPLETED 但没有退出码：调度系统确认结束了，Stop 不该报错；结果仍按等待退出码处理。
    let completed = job_report("lost", Some("COMPLETED|0:0"), true, false);
    let outcome = cancel_outcome("bench-run-1", &completed).unwrap();
    assert_eq!(outcome["request_accepted"], false);
    assert_eq!(outcome["result_unknown"], false);
}

#[test]
fn a_comparison_folder_is_the_only_place_a_placeholder_can_live() {
    assert_eq!(
        project_dir("/srv/colm/openbench", "versions_vs_flux").unwrap(),
        "/srv/colm/openbench/projects/versions_vs_flux"
    );
    for bad in ["", "../escape", "a/b", "a b", "名字"] {
        assert!(project_dir("/srv/colm/openbench", bad).is_err(), "{bad:?}");
    }
}

#[test]
fn the_claim_script_takes_the_slot_under_a_lock_and_records_the_intent() {
    let project = "/srv/colm/openbench/projects/versions_vs_flux";
    let intent = submit_intent("bench-run-1", 1_700_000_000, "abc");
    let script = acquire_script(project, "bench-run-1", &intent);
    // `mkdir` 是原子的：只有一个提交能建成；所有占位改动都在 `_colm_lock_acquire` 之后。
    let lock = script.find("_colm_lock_acquire() {").unwrap();
    let mkdir = script
        .find("if ! mkdir '/srv/colm/openbench/projects/versions_vs_flux/.active-job'")
        .unwrap();
    let lock_use = script.find("if ! _colm_lock_acquire; then").unwrap();
    let write_intent = script
        .find("> '/srv/colm/openbench/projects/versions_vs_flux/.active-job'/intent")
        .unwrap();
    let verify = script.find("[ \"$(cat").unwrap();
    assert!(lock < lock_use && lock_use < mkdir, "{script}");
    assert!(mkdir < write_intent && write_intent < verify, "{script}");
    assert!(script.contains("echo acquired"), "{script}");
    assert!(script.contains("echo lost"), "{script}");
    assert!(script.contains("echo lock_timeout"), "{script}");
    assert!(script.contains("printf 'busy %s\\n'"), "{script}");
    assert!(
        script.contains("mkdir -p '/srv/colm/openbench/projects/versions_vs_flux'"),
        "{script}"
    );
    #[cfg(unix)]
    assert_bash_parses(&script);
}

#[test]
fn the_release_command_only_removes_the_placeholder_it_owns() {
    let script = release_script("/srv/colm dir/openbench/projects/x y", "bench-run-1");
    assert!(script.contains("_colm_lock_acquire() {"), "{script}");
    assert!(
        script.contains("\"$_colm_current\" = 'bench-run-1'"),
        "{script}"
    );
    // 先核对作业号再删：上一轮作业收尾时不能删掉新一轮提交占的位。
    assert!(
        script.contains("rm -rf '/srv/colm dir/openbench/projects/x y/.active-job'"),
        "{script}"
    );
    assert!(
        script.contains("echo released") && script.contains("echo kept"),
        "{script}"
    );
    assert!(script.contains("echo lock_timeout"), "{script}");
    #[cfg(unix)]
    assert_bash_parses(&script);
}

#[test]
fn placeholder_output_is_parsed_strictly() {
    // 远程脚本的 stdout 可能带环境准备的杂音，取最后一个非空行。
    assert_eq!(
        parse_slot("module: loaded\nacquired\n\n"),
        Some(Slot::Acquired)
    );
    assert_eq!(
        parse_slot("busy bench-run-2\n"),
        Some(Slot::Busy("bench-run-2".into()))
    );
    assert_eq!(parse_slot("lock_timeout\n"), Some(Slot::LockTimeout));
    assert_eq!(parse_slot("lost\n"), Some(Slot::Lost));
    // 看不懂的输出不能当成占住：否则会白白提交一份、写同一个成果目录。
    assert_eq!(parse_slot("something else\n"), None);
    assert_eq!(parse_slot(""), None);
    assert_eq!(parse_probe("none\n"), Some(None));
    assert_eq!(parse_probe("empty\n"), Some(None));
    assert_eq!(
        parse_probe("busy bench-run-3\n"),
        Some(Some("bench-run-3".into()))
    );
    assert_eq!(parse_probe("?"), None);
}

#[test]
fn the_probe_used_before_fetching_never_mutates_the_placeholder() {
    let script = active_job_probe_script("/srv/colm/openbench/projects/x");
    assert!(
        script.contains("echo none") && script.contains("printf 'busy %s\\n'"),
        "{script}"
    );
    // 取回是只读动作：创建、删除、改写占位都会直接破坏活动作业保护。
    for forbidden in ["mkdir", "rm -rf", "printf '%s'", "_colm_lock"] {
        assert!(!script.contains(forbidden), "{forbidden} in {script}");
    }
    // 只有 intent、还没有 id 的占位也要能读出预生成作业号（C09 的恢复路径）。
    assert!(script.contains("\"id\":"), "{script}");
    #[cfg(unix)]
    assert_bash_parses(&script);
}

#[test]
fn a_freshly_claimed_slot_is_not_mistaken_for_a_crash_leftover() {
    let script = placeholder_expired_script("/srv/colm openbench/projects/x");
    // 只看占位目录的修改时间：刚占住、作业还没提交出去的窗口里，并发的另一份提交不能清掉它。
    assert!(
        script.contains("find '/srv/colm openbench/projects/x/.active-job' -maxdepth 0 -mmin +1")
    );
    assert!(
        script.contains("echo stale") && script.contains("echo fresh"),
        "{script}"
    );
    #[cfg(unix)]
    assert_bash_parses(&script);
}

/// 在真实 bash 下跑一遍占位脚本（临时目录，不连 SSH）：证明 `mkdir` 原子占位、重复提交读到原
/// 作业号、释放只删自己的作业号、释放后能重新占位、只有 intent 的占位也能释放。
#[cfg(unix)]
#[test]
fn the_active_job_scripts_really_claim_and_release_on_disk() {
    let base = temp_dir("active-job");
    std::fs::create_dir_all(base.join("projects")).unwrap();
    let project = base.join("projects/versions_vs_flux");
    let project_text = project.to_string_lossy().into_owned();
    let intent = |id: &str| submit_intent(id, 1_700_000_000, "cfg");

    let first = bash_script(&acquire_script(
        &project_text,
        "bench-run-1",
        &intent("bench-run-1"),
    ));
    assert!(first.0, "{}", first.2);
    assert_eq!(first.1.trim(), "acquired");
    assert_eq!(read(&project.join(".active-job/id")).trim(), "bench-run-1");
    assert!(project.join(".active-job/intent").is_file());
    assert!(!project.join(".active-job.lock").exists());

    // 另一份提交拿同一个比较：看到占位里原作业号，并且不能覆盖它。
    let second = bash_script(&acquire_script(
        &project_text,
        "bench-run-2",
        &intent("bench-run-2"),
    ));
    assert_eq!(second.1.trim(), "busy bench-run-1");
    assert_eq!(read(&project.join(".active-job/id")).trim(), "bench-run-1");

    // 释放只认自己的作业号：别人的 release 不能删掉占位。
    let foreign = bash_script(&release_script(&project_text, "bench-run-2"));
    assert!(foreign.0, "{}", foreign.2);
    assert_eq!(foreign.1.trim(), "kept");
    assert!(
        project.join(".active-job").exists(),
        "a foreign release must not remove the claim"
    );
    let own = bash_script(&release_script(&project_text, "bench-run-1"));
    assert!(own.0, "{}", own.2);
    assert_eq!(own.1.trim(), "released");
    assert!(
        !project.join(".active-job").exists(),
        "the owner release removes the claim"
    );

    // 释放后可以重新占位；取回前的只读探针分别看到 none 与 busy <作业号>。
    assert_eq!(
        bash_script(&active_job_probe_script(&project_text))
            .1
            .trim(),
        "none"
    );
    assert_eq!(
        bash_script(&acquire_script(
            &project_text,
            "bench-run-3",
            &intent("bench-run-3")
        ))
        .1
        .trim(),
        "acquired"
    );
    assert_eq!(
        bash_script(&active_job_probe_script(&project_text))
            .1
            .trim(),
        "busy bench-run-3"
    );
    // 只有 intent 没有 id（占位在写 id 前崩掉）：probe 仍报作业号，release 按 intent 里的号删。
    std::fs::remove_file(project.join(".active-job/id")).unwrap();
    assert_eq!(
        bash_script(&active_job_probe_script(&project_text))
            .1
            .trim(),
        "busy bench-run-3"
    );
    let recovered = bash_script(&release_script(&project_text, "bench-run-3"));
    assert_eq!(recovered.1.trim(), "released");
    assert!(!project.join(".active-job").exists());

    let _ = std::fs::remove_dir_all(&base);
}

/// 两个进程抢同一把锁：临界区里 `mkdir guard` 只有一个能成功。锁失效时两边都会进临界区，
/// 第二次 mkdir 会打印 BROKEN。
#[cfg(unix)]
#[test]
fn the_active_job_lock_serialises_two_writers() {
    let base = temp_dir("lock-serial");
    let project = base.join("projects/x");
    std::fs::create_dir_all(&project).unwrap();
    let project_text = project.to_string_lossy().into_owned();
    // Both the actual utility and a deterministic reproduction of uutils 0.8.0's
    // concurrent mkdir success must preserve mutual exclusion.
    for simulate_mkdir_race in [false, true] {
        let mkdir_shim = if simulate_mkdir_race {
            format!(
                r#"_colm_mkdir_binary=$(type -P mkdir)
mkdir() {{
  if [ "$1" = '{project}/.active-job.lock' ] && [ ! -e "$1" ]; then
    sleep 0.15
    "$_colm_mkdir_binary" -p "$1"
  else
    "$_colm_mkdir_binary" "$@"
  fi
  return $?
}}
"#,
                project = project_text,
            )
        } else {
            String::new()
        };
        // 放大 mkdir 到写 owner 的窗口，让另一进程有机会检查尚未写完的锁。
        let script = format!(
            r#"{helpers}
{mkdir_shim}
date() {{ sleep 0.15; command date "$@"; }}
hold() {{
  if ! _colm_lock_acquire; then echo timeout; exit 1; fi
  if ! mkdir '{project}/guard'; then echo BROKEN; fi
  sleep 0.15
  rmdir '{project}/guard'
  _colm_lock_release
}}
hold & hold &
wait
"#,
            helpers = lock_helpers(&project_text, "one"),
            project = project_text,
        );
        let (success, out, err) = bash_script(&script);
        assert!(success, "{err}");
        assert!(
            !out.contains("BROKEN") && !out.contains("timeout"),
            "两个进程同时进了临界区或超时（mkdir shim={simulate_mkdir_race}）：{out}\n{err}"
        );
        assert!(!project.join(".active-job.lock").exists(), "锁要释放");
        assert!(
            !project.join(".active-job.lock.reclaim").exists(),
            "admission guard must only cover directory bookkeeping"
        );
    }
    let _ = std::fs::remove_dir_all(&base);
}

/// 写 owner 时可能只来得及写令牌；缺时间不代表从 Unix epoch 起就持有锁。
#[cfg(unix)]
#[test]
fn a_fresh_incomplete_owner_is_not_reclaimed() {
    let base = temp_dir("lock-incomplete");
    let project = base.join("projects/x");
    let lock = project.join(".active-job.lock");
    std::fs::create_dir_all(&lock).unwrap();
    std::fs::write(lock.join("owner"), "writing-token\n").unwrap();
    let script = format!(
        "{}\nif _colm_lock_acquire; then echo STOLEN; _colm_lock_release; else echo timeout; fi\n",
        lock_helpers(&project.to_string_lossy(), "contender")
    );
    let (success, out, err) = bash_script(&script);
    assert!(success, "{err}");
    assert_eq!(out.trim(), "timeout");
    assert_eq!(read(&lock.join("owner")), "writing-token\n");
    let _ = std::fs::remove_dir_all(&base);
}

/// 进程被 SIGKILL 留下的锁（owner 时间很旧）要能被下一次提交回收；刚写的锁不能抢。
#[cfg(unix)]
#[test]
fn a_dead_holder_does_not_wedge_the_active_job_lock() {
    let base = temp_dir("lock-stale");
    let project = base.join("projects/x");
    std::fs::create_dir_all(&project).unwrap();
    let project_text = project.to_string_lossy().into_owned();
    let lock = project.join(".active-job.lock");
    std::fs::create_dir_all(&lock).unwrap();
    let now = unix_now();
    let mut exited = Command::new("true").spawn().unwrap();
    let dead_pid = exited.id();
    exited.wait().unwrap();
    let host = bash_script("uname -n").1;
    let namespace = bash_script("readlink /proc/self/ns/pid 2>/dev/null || uname -s").1;
    std::fs::write(
        lock.join("owner"),
        format!(
            "dead-token\n{}\n{dead_pid}\n{}\n{}\n",
            now - 120,
            host.trim(),
            namespace.trim()
        ),
    )
    .unwrap();
    let intent = submit_intent("bench-run-9", now, "cfg");
    let claim = bash_script(&acquire_script(&project_text, "bench-run-9", &intent));
    assert_eq!(claim.1.trim(), "acquired", "{}", claim.2);
    assert_eq!(read(&project.join(".active-job/id")).trim(), "bench-run-9");

    // 刚写下的锁（时间新鲜）不能被另一份提交当陈旧抢走。
    let fresh = bash_script(&acquire_script(&project_text, "bench-run-10", &intent));
    assert_eq!(fresh.1.trim(), "busy bench-run-9", "{}", fresh.2);
    let _ = std::fs::remove_dir_all(&base);
}

/// C16 的复现形状：旧作业的收尾（release id1）与新提交（锁内把占位换成 id2）交错。
/// 旧实现"cat id1 → rm"会把新占位删掉；新实现等锁、锁内核对，看到 id2 就保留。
#[cfg(unix)]
#[test]
fn an_old_exit_cannot_delete_a_new_claim() {
    let base = temp_dir("lock-interleave");
    let project = base.join("projects/x");
    std::fs::create_dir_all(&project).unwrap();
    let project_text = project.to_string_lossy().into_owned();
    let placeholder = project.join(".active-job");
    let intent = |id: &str| submit_intent(id, 1_700_000_000, "cfg");
    let claim = bash_script(&acquire_script(
        &project_text,
        "bench-run-1",
        &intent("bench-run-1"),
    ));
    assert_eq!(claim.1.trim(), "acquired");

    // 另一个提交持有锁 0.3 秒，把占位换成自己的作业号（模拟"陈旧清理后立刻重新占位"）。
    let script = format!(
        r#"{helpers}
if ! _colm_lock_acquire; then exit 1; fi
printf 'locked\n' > '{signal}'
sleep 0.3
rm -rf '{ph}'
mkdir '{ph}'
printf '%s\n' 'bench-run-2' > '{ph}/id'
printf '%s' {intent2} > '{ph}/intent'
_colm_lock_release
"#,
        helpers = lock_helpers(&project_text, "new"),
        signal = project.join("locked.signal").to_string_lossy(),
        ph = placeholder.to_string_lossy(),
        intent2 = quote(&intent("bench-run-2")),
    );
    let mut new_claim = Command::new("bash").arg("-c").arg(&script).spawn().unwrap();
    // 等新提交真的持有锁再让旧收尾去抢，否则测试变成"旧收尾先跑"的另一种合法交错。
    for _ in 0..100 {
        if project.join("locked.signal").exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(project.join("locked.signal").exists(), "新提交没拿到锁");
    let old = bash_script(&release_script(&project_text, "bench-run-1"));
    assert_eq!(old.1.trim(), "kept", "{}", old.2);
    new_claim.wait().unwrap();
    assert_eq!(read(&placeholder.join("id")).trim(), "bench-run-2");
    assert!(placeholder.exists(), "旧作业的收尾不能删掉新占位");
    let _ = std::fs::remove_dir_all(&base);
}

// ---- C09：提交回执丢失的三种分类 ----

fn receipt(
    sequence: Vec<Result<ReceiptProbe, &'static str>>,
) -> impl FnMut() -> Result<ReceiptProbe> {
    let mut sequence = sequence.into_iter();
    move || match sequence.next() {
        Some(Ok(probe)) => Ok(probe),
        Some(Err(_)) => Err(anyhow::anyhow!("scheduler is down")),
        None => Ok(ReceiptProbe::Inconclusive),
    }
}

#[test]
fn a_receipt_lost_after_the_server_accepted_the_job_is_kept() {
    use std::time::Duration;
    use ReceiptProbe::{Absent, Inconclusive, Present};
    let zero = Duration::ZERO;
    // 目的：只要有一次看到作业存在，就按"已接收但回执丢失"处理，不能判成未提交。
    assert_eq!(
        recheck_receipt_with(3, zero, receipt(vec![Ok(Absent), Ok(Present)])),
        ReceiptClass::Accepted
    );
    assert_eq!(
        recheck_receipt_with(
            3,
            zero,
            receipt(vec![Ok(Inconclusive), Ok(Inconclusive), Ok(Present)])
        ),
        ReceiptClass::Accepted
    );
    // 连续三次明确查无记录：判定未接受（调用方释放占位并返回原提交错误）。
    assert_eq!(
        recheck_receipt_with(3, zero, receipt(vec![Ok(Absent), Ok(Absent), Ok(Absent)])),
        ReceiptClass::Absent
    );
    // 查询本身失败：不确定，保留占位（不能把一次 SSH 抖动说成没提交）。
    assert_eq!(
        recheck_receipt_with(3, zero, receipt(vec![Err("down")])),
        ReceiptClass::Uncertain
    );
    // 证据不够（混着 inconclusive）：也不确定。
    assert_eq!(
        recheck_receipt_with(
            3,
            zero,
            receipt(vec![Ok(Absent), Ok(Inconclusive), Ok(Absent)])
        ),
        ReceiptClass::Uncertain
    );
}

#[test]
fn the_receipt_recheck_is_bounded() {
    use std::cell::Cell;
    let calls = Cell::new(0);
    let zero = std::time::Duration::ZERO;
    let verdict = recheck_receipt_with(3, zero, || {
        calls.set(calls.get() + 1);
        Ok(ReceiptProbe::Inconclusive)
    });
    assert_eq!(verdict, ReceiptClass::Uncertain);
    assert_eq!(calls.get(), 3, "有界重查最多 3 次");
}

#[test]
fn reports_map_to_the_three_receipt_verdicts() {
    // 排队/运行/结束/调度器确认的终态：作业确实在服务器上。
    for state in ["queued", "running", "finished 0"] {
        assert_eq!(
            receipt_probe(&job_report(state, None, false, false), false),
            ReceiptProbe::Present,
            "{state}"
        );
    }
    assert_eq!(
        receipt_probe(
            &job_report("lost", Some("CANCELLED by 1026|0:0"), true, false),
            false
        ),
        ReceiptProbe::Present
    );
    // 调度器确认"查无记录"：作业不存在。
    assert_eq!(
        receipt_probe(&job_report("lost", None, false, false), true),
        ReceiptProbe::Absent
    );
    // 作业目录都没有：提交脚本没跑到创建身份那一步。
    assert_eq!(
        receipt_probe(&job_report("unknown", None, false, false), false),
        ReceiptProbe::Absent
    );
    // 目录在、状态还查不到：不能当未提交，也不能当已接收。
    assert_eq!(
        receipt_probe(&job_report("unknown", None, false, false), true),
        ReceiptProbe::Inconclusive
    );
}

// ---- remote-bench-fetch：run 目标选择与取回清单（C07） ----

#[test]
fn only_relative_entries_are_passed_to_tar() {
    assert_eq!(
        clean_entries("output/demo/reports\n\n../escape\n/abs/openbench.yaml\n"),
        vec!["output/demo/reports".to_owned()]
    );
    assert!(require_report(&["output/demo/reports".to_owned()]).is_ok());
    let error = require_report(&["openbench.yaml".to_owned(), "meta.json".to_owned()])
        .unwrap_err()
        .to_string();
    assert!(
        error.starts_with("服务器上还没有可显示的评估报告"),
        "{error}"
    );
}

#[test]
fn the_success_pointer_and_run_meta_are_parsed_or_refused_with_one_prefix() {
    let latest = parse_latest_success(
        "{\n \"run_id\": \"bench-run-1\", \"config_sha\": \"abc\", \"report\": null\n}",
    )
    .unwrap();
    assert_eq!(latest.run_id, "bench-run-1");
    assert_eq!(latest.config_sha, "abc");
    let error = parse_latest_success("not json").unwrap_err().to_string();
    assert!(error.starts_with("服务器上的运行记录读不懂："), "{error}");

    assert!(succeeded_state(
        "bench-run-1",
        &parse_run_meta("{\"state\":\"succeeded\"}").unwrap()
    )
    .is_ok());
    let failed = succeeded_state(
        "bench-run-1",
        &parse_run_meta("{\"state\":\"failed\"}").unwrap(),
    )
    .unwrap_err()
    .to_string();
    assert!(
        failed.starts_with("这次运行没有成功，没有可显示的评估报告"),
        "{failed}"
    );
    // 旧运行记录没有 output_dir/report：按默认输出根取，报告路径交给通配清单（不拒绝）。
    let legacy_run = parse_run_meta("{\"state\":\"succeeded\"}").unwrap();
    assert_eq!(legacy_run.output_dir, "output");
    assert!(legacy_run.report.is_none());
    // 新运行记录带自定义输出根与报告路径，取回清单按它走。
    let custom = parse_run_meta(
        "{\"state\":\"succeeded\",\"output_dir\":\"results\",\
         \"report\":\"results/demo/reports/evaluation_report.html\"}",
    )
    .unwrap();
    assert_eq!(custom.output_dir, "results");
    assert_eq!(
        custom.report.as_deref(),
        Some("results/demo/reports/evaluation_report.html")
    );
    // 空状态（记录被人改坏）也要把话说清楚，不能伪装成成功。
    let unknown = succeeded_state("bench-run-1", &parse_run_meta("{}").unwrap())
        .unwrap_err()
        .to_string();
    assert!(unknown.contains("状态 未知"), "{unknown}");
}

/// run 目录的取回清单：冻结文件 + 这次运行自己的 reports/metrics/scores（不碰别的运行）。
#[cfg(unix)]
#[test]
fn the_fetch_listing_only_looks_inside_the_selected_run() {
    let base = temp_dir("fetch-list");
    let project = base.join("projects/p");
    let run = project.join("runs/bench-run-1");
    std::fs::create_dir_all(run.join("output/demo/reports")).unwrap();
    std::fs::create_dir_all(run.join("output/demo/metrics")).unwrap();
    for name in ["openbench.yaml", "meta.json", "sites.json", "inputs.json"] {
        std::fs::write(run.join(name), "{}").unwrap();
    }
    let (success, out, err) =
        bash_script(&run_listing_script(&run.to_string_lossy(), "output", None));
    assert!(success, "{err}");
    let entries = clean_entries(&out);
    for expected in [
        "openbench.yaml",
        "meta.json",
        "sites.json",
        "inputs.json",
        "output/demo/reports",
        "output/demo/metrics",
    ] {
        assert!(entries.iter().any(|entry| entry == expected), "{entries:?}");
    }
    assert!(require_report(&entries).is_ok());

    // 运行目录不存在：明确给哨兵，不能默默按别的路径取。
    let (_, missing, _) = bash_script(&run_listing_script(
        "/nope/runs/bench-run-1",
        "output",
        None,
    ));
    assert!(missing.contains(NO_SUCH_REMOTE_PATH), "{missing}");

    // 旧式项目：项目根 output/ 的老布局照旧能取。
    let legacy = base.join("projects/old");
    std::fs::create_dir_all(legacy.join("output/demo/reports")).unwrap();
    std::fs::write(legacy.join("openbench.yaml"), "x").unwrap();
    let (success, out, err) = bash_script(&legacy_listing_script(&legacy.to_string_lossy()));
    assert!(success, "{err}");
    let entries = clean_entries(&out);
    assert!(
        entries.iter().any(|entry| entry == "output/demo/reports"),
        "{entries:?}"
    );
    assert!(
        entries.iter().any(|entry| entry == "openbench.yaml"),
        "{entries:?}"
    );
    assert!(require_report(&entries).is_ok());

    // 有 runs/ 但这次运行没有报告：拒绝装一份只有指标的镜像。
    std::fs::remove_dir_all(run.join("output/demo/reports")).unwrap();
    let (_, out, _) = bash_script(&run_listing_script(&run.to_string_lossy(), "output", None));
    let error = require_report(&clean_entries(&out))
        .unwrap_err()
        .to_string();
    assert!(
        error.starts_with("服务器上还没有可显示的评估报告"),
        "{error}"
    );
    let _ = std::fs::remove_dir_all(&base);
}

/// R03：运行记录里写了自定义输出目录/报告时，取回清单按它取，不再猜 `output/*/reports`。
#[cfg(unix)]
#[test]
fn the_fetch_listing_follows_the_output_dir_recorded_in_the_run() {
    let base = temp_dir("fetch-list-custom");
    let run = base.join("projects/p/runs/bench-run-2");
    let report_rel = "results/demo/reports/evaluation_report_standalone.html";
    std::fs::create_dir_all(run.join("results/demo/reports")).unwrap();
    std::fs::write(run.join(report_rel), "<p>ok</p>").unwrap();
    std::fs::create_dir_all(run.join("results/demo/scores")).unwrap();
    let (success, out, err) = bash_script(&run_listing_script(
        &run.to_string_lossy(),
        "results",
        Some(report_rel),
    ));
    assert!(success, "{err}");
    let entries = clean_entries(&out);
    assert!(
        entries.iter().any(|entry| entry == report_rel),
        "{entries:?}"
    );
    assert!(
        entries.iter().any(|entry| entry == "results/demo/reports"),
        "{entries:?}"
    );
    assert!(
        entries.iter().any(|entry| entry == "results/demo/scores"),
        "{entries:?}"
    );
    require_recorded_report(&entries, Some(report_rel)).unwrap();

    // 记录里的报告被删了：只列到父目录也要明确拒绝，不能装一份没有报告的镜像。
    std::fs::remove_file(run.join(report_rel)).unwrap();
    let (success, out, err) = bash_script(&run_listing_script(
        &run.to_string_lossy(),
        "results",
        Some(report_rel),
    ));
    assert!(success, "{err}");
    let entries = clean_entries(&out);
    let error = require_recorded_report(&entries, Some(report_rel)).unwrap_err();
    assert!(error.to_string().contains("报告"), "{error}");
    let _ = std::fs::remove_dir_all(&base);
}

// ---- 状态页的报告发现：新式项目只认 latest-success（C07） ----

#[cfg(unix)]
#[test]
fn the_status_script_finds_reports_through_the_success_pointer_only() {
    let base = temp_dir("status");
    let projects = base.join("projects");
    let ok = projects.join("new_ok");
    std::fs::create_dir_all(ok.join("runs/bench-run-ok/output/demo/reports")).unwrap();
    std::fs::write(
        ok.join("runs/bench-run-ok/output/demo/reports/evaluation_report_standalone.html"),
        "<p>ok</p>",
    )
    .unwrap();
    let pointer = json!({
        "run_id": "bench-run-ok",
        "config_sha": "abc123",
        "report": "output/demo/reports/evaluation_report_standalone.html",
        "finished_at": "2026-10-28T00:00:00Z",
        "finished_unix": 1,
    });
    std::fs::write(
        ok.join("latest-success.json"),
        format!("{}\n", serde_json::to_string_pretty(&pointer).unwrap()),
    )
    .unwrap();
    // 失败/未成功过的新式项目：即使 output/ 里有旧报告也不能显示，免得把上次残留当成果。
    let failed = projects.join("new_failed");
    std::fs::create_dir_all(failed.join("runs/bench-run-fail/output/demo/reports")).unwrap();
    std::fs::write(
        failed.join("runs/bench-run-fail/output/demo/reports/evaluation_report.html"),
        "<p>old</p>",
    )
    .unwrap();
    // 旧式项目：没有 runs/，按项目根 output/ 发现。
    let legacy = projects.join("legacy");
    std::fs::create_dir_all(legacy.join("output/demo/reports")).unwrap();
    std::fs::write(
        legacy.join("output/demo/reports/evaluation_report.html"),
        "<p>legacy</p>",
    )
    .unwrap();

    let (success, text, err) = bash_script(&status_script(&base.to_string_lossy()));
    assert!(success, "{err}");
    let value = parse_status(&base.to_string_lossy(), &text);
    let find = |name: &str| {
        value["projects"]
            .as_array()
            .unwrap()
            .iter()
            .find(|project| project["name"] == name)
            .unwrap()
            .clone()
    };
    let ok = find("new_ok");
    assert!(
        ok["report"]
            .as_str()
            .unwrap()
            .contains("/runs/bench-run-ok/output/demo/reports/evaluation_report_standalone.html"),
        "报告来自 latest-success 指向的 run output：{ok}"
    );
    assert_eq!(ok["latest_success"]["run_id"], "bench-run-ok");
    assert_eq!(ok["latest_success"]["config_sha"], "abc123");
    assert_eq!(ok["latest_success"]["finished_at"], "2026-10-28T00:00:00Z");
    let failed = find("new_failed");
    assert!(failed["report"].is_null(), "{failed}");
    assert!(failed["latest_success"].is_null(), "{failed}");
    let legacy = find("legacy");
    assert!(legacy["report"]
        .as_str()
        .unwrap()
        .contains("/legacy/output/demo/reports/evaluation_report.html"));
    assert!(legacy["latest_success"].is_null(), "{legacy}");
    let _ = std::fs::remove_dir_all(&base);
}

// ---- 状态页的"最近一次运行"：失败/进行中也要看得见（C07 远程侧补全） ----

/// 写一次运行的 `meta.json`。运行作业体与 `FINISH_SCRIPT` 写的都是 indent=2 的 JSON，
/// `status_script` 按行取字段依赖这个格式（真实运行里不会出现别的排版）。
#[cfg(unix)]
fn write_run_meta(run_dir: &Path, meta: serde_json::Value) {
    std::fs::create_dir_all(run_dir).unwrap();
    std::fs::write(
        run_dir.join(RUN_META_FILE),
        serde_json::to_string_pretty(&meta).unwrap(),
    )
    .unwrap();
}

#[cfg(unix)]
#[test]
fn the_status_script_keeps_history_columns_aligned_with_the_parser() {
    // 脚本输出必须先经过 parse_status 验证列对齐：此前去掉排序键时漏了 created_at，
    // 报告路径被解析成完成时间，历史里"查看报告"消失、错误原因错位（验收复核 P2）。
    let base = temp_dir("status-history-columns");
    let project = base.join("projects/cmp");
    let report_rel = "output/demo/reports/evaluation_report_standalone.html";
    let ok_run = project.join("runs/bench-run-ok");
    std::fs::create_dir_all(ok_run.join("output/demo/reports")).unwrap();
    std::fs::write(ok_run.join(report_rel), "<p>ok</p>").unwrap();
    write_run_meta(
        &ok_run,
        json!({
            "run_id": "bench-run-ok",
            "state": "succeeded",
            "config_sha": "sha-ok",
            "created_at": iso8601_utc(1_700_000_100),
            "created_unix": 1_700_000_100u64,
            "finished_at": iso8601_utc(1_700_000_200),
            "report": report_rel,
        }),
    );
    let failed_run = project.join("runs/bench-run-fail");
    write_run_meta(
        &failed_run,
        json!({
            "run_id": "bench-run-fail",
            "state": "failed",
            "config_sha": "sha-fail",
            "created_at": iso8601_utc(1_700_000_300),
            "created_unix": 1_700_000_300u64,
            "finished_at": iso8601_utc(1_700_000_400),
            "error": "missing forcing file",
        }),
    );
    let (success, text, error) = bash_script(&status_script(&base.to_string_lossy()));
    assert!(success, "{error}");
    let value = parse_status(&base.to_string_lossy(), &text);
    let project_value = value["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|project| project["name"] == "cmp")
        .unwrap();
    let runs = project_value["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 2, "{project_value}");
    // 按 created_at 降序：失败的在最前。
    assert_eq!(runs[0]["run_id"], "bench-run-fail");
    assert_eq!(runs[0]["created_at"], iso8601_utc(1_700_000_300));
    assert_eq!(runs[0]["finished_at"], iso8601_utc(1_700_000_400));
    assert_eq!(runs[0]["error"], "missing forcing file");
    assert!(runs[0]["report"].is_null());
    assert_eq!(runs[1]["run_id"], "bench-run-ok");
    assert_eq!(runs[1]["created_at"], iso8601_utc(1_700_000_100));
    assert_eq!(runs[1]["finished_at"], iso8601_utc(1_700_000_200));
    let report = runs[1]["report"].as_str().expect("report path survives");
    assert!(report.ends_with(report_rel), "{report}");
    assert!(runs[1]["error"].is_null(), "{}", runs[1]);
    let _ = std::fs::remove_dir_all(&base);
}

#[cfg(unix)]
#[test]
fn the_status_script_refuses_incomplete_history_when_mktemp_fails() {
    let base = temp_dir("status-history-no-temp");
    std::fs::create_dir_all(base.join("projects/cmp/runs")).unwrap();
    let script = format!(
        "mktemp() {{ return 1; }}\n{}",
        status_script(&base.to_string_lossy())
    );
    let (success, text, error) = bash_script(&script);
    assert!(
        !success,
        "cannot present incomplete history as successful: {text}"
    );
    assert!(error.contains("Cannot read run history"), "{error}");
    assert!(!text.lines().any(|line| line.starts_with("run=")));
    std::fs::remove_dir_all(base).unwrap();
}

#[cfg(unix)]
#[test]
fn the_status_script_selects_newest_runs_before_limiting() {
    // 205 次运行：目录名字典序与创建时间同向时旧实现会先截 200 再排序，最新 5 次被漏掉。
    // 状态脚本必须先按创建时间取最近 20 次再输出（本次验收 P3 回归，F-C-02 残留）。
    let base = temp_dir("status-runs-order");
    let project = base.join("projects/cmp");
    std::fs::create_dir_all(&project).unwrap();
    for index in 0..205u64 {
        let run_id = format!("bench-run-{index:03}");
        write_run_meta(
            &project.join("runs").join(&run_id),
            json!({
                "run_id": run_id,
                "state": "succeeded",
                "config_sha": "sha",
                "created_unix": 1_700_000_000u64 + index,
                "created_at": iso8601_utc(1_700_000_000u64 + index),
            }),
        );
    }
    let (success, text, error) = bash_script(&status_script(&base.to_string_lossy()));
    assert!(success, "{error}");
    let runs: Vec<&str> = text
        .lines()
        .filter(|line| line.starts_with("run="))
        .collect();
    assert_eq!(runs.len(), 20, "{text}");
    assert!(
        runs.iter().any(|line| line.contains("bench-run-204")),
        "the newest run must survive the limit: {text}"
    );
    assert!(
        runs.iter().any(|line| line.contains("bench-run-185")),
        "the newest 20 are selected: {text}"
    );
    assert!(
        !runs.iter().any(|line| line.contains("bench-run-000")),
        "older runs are dropped after sorting: {text}"
    );
    let _ = std::fs::remove_dir_all(&base);
}

#[cfg(unix)]
#[test]
fn the_status_script_reports_the_newest_run_and_its_failure_reason() {
    let base = temp_dir("status-latest-run");
    let projects = base.join("projects");

    // 先成功后失败的新式项目：B（失败）的 created_unix 最大，目录名字典序却居中——
    // 无论实现取 glob 的第一个还是最后一个，都会选错成 A（成功）或 C（进行中）。
    let mixed = projects.join("cmp_mixed");
    let report_rel = "output/demo/reports/evaluation_report_standalone.html";
    write_run_meta(
        &mixed.join("runs/bench-run-a"),
        json!({
            "run_id": "bench-run-a",
            "project": "cmp_mixed",
            "created_at": "2026-10-26T00:00:00Z",
            "created_unix": 100,
            "finished_at": "2026-10-26T00:01:00Z",
            "finished_unix": 160,
            "state": "succeeded",
            "config_sha": "sha-a",
            "output_dir": "output",
            "report": report_rel,
        }),
    );
    std::fs::create_dir_all(mixed.join("runs/bench-run-a/output/demo/reports")).unwrap();
    std::fs::write(mixed.join("runs/bench-run-a").join(report_rel), "<p>a</p>").unwrap();
    std::fs::write(
        mixed.join(LATEST_SUCCESS_FILE),
        serde_json::to_string_pretty(&json!({
            "run_id": "bench-run-a",
            "config_sha": "sha-a",
            "report": report_rel,
            "finished_at": "2026-10-26T00:01:00Z",
            "finished_unix": 160,
        }))
        .unwrap(),
    )
    .unwrap();
    // B 失败：error 里带 | 和（JSON 转义后的）换行，状态行必须仍是可解析的一行。
    write_run_meta(
        &mixed.join("runs/bench-run-b"),
        json!({
            "run_id": "bench-run-b",
            "project": "cmp_mixed",
            "created_at": "2026-10-27T00:00:00Z",
            "created_unix": 300,
            "finished_at": "2026-10-27T00:05:00Z",
            "finished_unix": 600,
            "state": "failed",
            "config_sha": "sha-b",
            "output_dir": "output",
            "report": null,
            "error": "这次运行失败（退出码 1）；输出末尾：\nTraceback (most recent call last):\n  File \"demo.py\", line 3 | boom",
        }),
    );
    // C 进行中：unix 居中，不该被选成最新；进行中的运行也没有报告/结束时间。
    write_run_meta(
        &mixed.join("runs/bench-run-c"),
        json!({
            "run_id": "bench-run-c",
            "project": "cmp_mixed",
            "created_at": "2026-10-26T12:00:00Z",
            "created_unix": 200,
            "state": "running",
            "config_sha": "sha-c",
            "output_dir": "output",
        }),
    );

    // 只有一个进行中的新式项目：状态页要能显示"最近运行：进行中"。
    let running = projects.join("cmp_running");
    write_run_meta(
        &running.join("runs/bench-run-live"),
        json!({
            "run_id": "bench-run-live",
            "created_at": "2026-10-28T00:00:00Z",
            "created_unix": 400,
            "state": "running",
            "config_sha": "sha-live",
            "output_dir": "output",
        }),
    );

    // 旧 meta 缺字段：能取到多少给多少，不能让整页状态打挂。
    let sparse = projects.join("cmp_sparse");
    write_run_meta(
        &sparse.join("runs/bench-run-sparse"),
        json!({
            "run_id": "bench-run-sparse",
            "state": "succeeded",
            "created_unix": 500,
        }),
    );

    // 坏 meta / 位数离谱的 created_unix / 没有 meta 的 run 目录：都不报错，也都不编造一次运行。
    let broken = projects.join("cmp_broken");
    std::fs::create_dir_all(broken.join("runs/bench-run-bad")).unwrap();
    std::fs::write(broken.join("runs/bench-run-bad/meta.json"), "这不是 JSON\n").unwrap();
    write_run_meta(
        &broken.join("runs/bench-run-huge"),
        json!({
            "run_id": "bench-run-huge",
            "state": "failed",
            "created_unix": 12_345_678_901_234_567_890u64,
        }),
    );
    std::fs::create_dir_all(broken.join("runs/bench-run-empty")).unwrap();

    // 旧式项目：没有 runs/，latest_run 必须缺省，报告仍按旧的 output/ 扫描。
    let legacy = projects.join("legacy");
    std::fs::create_dir_all(legacy.join("output/demo/reports")).unwrap();
    std::fs::write(
        legacy.join("output/demo/reports/evaluation_report.html"),
        "<p>legacy</p>",
    )
    .unwrap();

    // 失败原因很长：状态行里要再截断（一行一个项目的输出不能被一条日志撑爆）。
    let long = projects.join("cmp_long_error");
    write_run_meta(
        &long.join("runs/bench-run-long"),
        json!({
            "run_id": "bench-run-long",
            "state": "failed",
            "created_unix": 600,
            "config_sha": "sha-long",
            "error": format!("{}|tail", "x".repeat(5_000)),
        }),
    );

    let (success, text, err) = bash_script(&status_script(&base.to_string_lossy()));
    assert!(success, "{err}");
    let value = parse_status(&base.to_string_lossy(), &text);
    let find = |name: &str| {
        value["projects"]
            .as_array()
            .unwrap()
            .iter()
            .find(|project| project["name"] == name)
            .unwrap()
            .clone()
    };
    // 每个项目恰好一行：error 里的换行/| 不能多分出一行或一列。
    assert_eq!(
        text.lines()
            .filter(|line| line.starts_with("project="))
            .count(),
        6,
        "{text}"
    );

    let mixed_row = find("cmp_mixed");
    assert_eq!(
        mixed_row["latest_success"]["run_id"], "bench-run-a",
        "latest_success 仍指向最后一次成功：{mixed_row}"
    );
    assert!(
        mixed_row["report"]
            .as_str()
            .unwrap()
            .contains("/runs/bench-run-a/output/demo/reports/evaluation_report_standalone.html"),
        "{mixed_row}"
    );
    let run = &mixed_row["latest_run"];
    assert_eq!(run["run_id"], "bench-run-b", "{run}");
    assert_eq!(run["state"], "failed", "{run}");
    assert_eq!(run["config_sha"], "sha-b", "{run}");
    assert_eq!(run["created_at"], "2026-10-27T00:00:00Z", "{run}");
    assert_eq!(run["finished_at"], "2026-10-27T00:05:00Z", "{run}");
    assert!(run["report"].is_null(), "{run}");
    let error = run["error"].as_str().unwrap();
    assert!(
        error.contains("这次运行失败") && error.contains("Traceback") && error.contains("demo.py"),
        "{error}"
    );
    assert!(!error.contains('|'), "| 会破坏状态行的分列：{error}");
    assert!(!error.contains("\\n"), "JSON 转义的换行要换成空格：{error}");

    // 进行中的运行：有身份、没有报告/结束时间/失败原因。
    let live = find("cmp_running")["latest_run"].clone();
    for key in [
        "run_id",
        "state",
        "report",
        "finished_at",
        "created_at",
        "config_sha",
        "error",
    ] {
        assert!(live.get(key).is_some(), "latest_run 缺 {key}：{live}");
    }
    assert_eq!(live["run_id"], "bench-run-live", "{live}");
    assert_eq!(live["state"], "running", "{live}");
    assert_eq!(live["config_sha"], "sha-live", "{live}");
    assert!(live["report"].is_null(), "{live}");
    assert!(
        live["finished_at"].is_null() && live["error"].is_null(),
        "{live}"
    );

    // 缺字段的旧 meta：退化为可解析的子集，不整条丢掉也不编造。
    let sparse_run = find("cmp_sparse")["latest_run"].clone();
    assert_eq!(sparse_run["run_id"], "bench-run-sparse", "{sparse_run}");
    assert_eq!(sparse_run["state"], "succeeded", "{sparse_run}");
    assert!(sparse_run["config_sha"].is_null(), "{sparse_run}");
    assert!(sparse_run["created_at"].is_null(), "{sparse_run}");
    assert!(sparse_run["finished_at"].is_null(), "{sparse_run}");
    assert!(sparse_run["report"].is_null(), "{sparse_run}");

    // 坏 meta 一律当没有：不报错，也不能把坏数字/坏 JSON 当成一次运行。
    assert!(
        find("cmp_broken")["latest_run"].is_null(),
        "{}",
        find("cmp_broken")
    );
    // 旧式项目没有 latest_run。
    let legacy_row = find("legacy");
    assert!(
        legacy_row["report"]
            .as_str()
            .unwrap()
            .contains("/legacy/output/demo/reports/evaluation_report.html"),
        "{legacy_row}"
    );
    assert!(legacy_row["latest_run"].is_null(), "{legacy_row}");

    // 很长的失败原因被截到上限，且末尾不会因为截断多出 |。
    let long_error = find("cmp_long_error")["latest_run"]["error"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        long_error.len(),
        STATUS_ERROR_LIMIT as usize,
        "{long_error}"
    );
    assert!(!long_error.contains('|'), "{long_error}");

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn server_status_lines_become_the_same_shape_as_the_local_status() {
    // a：有 latest-success，也有最近一次失败运行（追加 7 段）；d：只有运行号没有 state（坏记录，
    // 整条 latest_run 不给）；b/c：旧式/无运行记录。
    let text = "uname=Linux x86_64\ncurl=/usr/bin/curl\nsha=/usr/bin/sha256sum\nuv=0.12.5\npython=Python 3.12.14\nopenbench=3.0.8\nproject=a|/srv/ob/projects/a/runs/x/output/a/reports/evaluation_report_standalone.html|bench-run-x|abc123|2026-10-28T00:00:00Z|bench-run-y|failed|def456|2026-10-27T00:00:00Z|2026-10-27T00:05:00Z|/srv/ob/projects/a/runs/y/output/a/reports/evaluation_report.html|boom\nproject=b|\nproject=c|/srv/ob/projects/c/output/c/reports/evaluation_report.html\nproject=d|/srv/ob/projects/d/output/d/reports/evaluation_report.html|bench-run-d|sha-d|2026-10-28T00:00:00Z|bench-run-partial\n";
    let value = parse_status("/srv/ob", text);
    assert_eq!(value["platform"], "linux-x86_64");
    assert_eq!(value["uv_version"], "0.12.5");
    assert_eq!(value["openbench"], "3.0.8");
    assert_eq!(value["openbench_pinned"], OPENBENCH_VERSION);
    assert_eq!(value["projects"][0]["name"], "a");
    assert_eq!(
        value["projects"][0]["latest_success"]["run_id"],
        "bench-run-x"
    );
    assert_eq!(
        value["projects"][0]["latest_success"]["config_sha"],
        "abc123"
    );
    // 最近一次运行与前端 `ProjectRun` 同形：七个键都在，缺的写 null。
    let run = &value["projects"][0]["latest_run"];
    for key in [
        "run_id",
        "state",
        "report",
        "finished_at",
        "created_at",
        "config_sha",
        "error",
    ] {
        assert!(run.get(key).is_some(), "latest_run 缺 {key}：{run}");
    }
    assert_eq!(run["run_id"], "bench-run-y", "{run}");
    assert_eq!(run["state"], "failed", "{run}");
    assert_eq!(run["config_sha"], "def456", "{run}");
    assert_eq!(run["created_at"], "2026-10-27T00:00:00Z", "{run}");
    assert_eq!(run["finished_at"], "2026-10-27T00:05:00Z", "{run}");
    assert_eq!(
        run["report"], "/srv/ob/projects/a/runs/y/output/a/reports/evaluation_report.html",
        "{run}"
    );
    assert_eq!(run["error"], "boom", "{run}");
    // 旧式项目/无运行记录：latest_run 缺省。
    assert!(value["projects"][1]["report"].is_null());
    assert!(value["projects"][1]["latest_success"].is_null());
    assert!(value["projects"][1]["latest_run"].is_null());
    assert_eq!(
        value["projects"][2]["report"],
        "/srv/ob/projects/c/output/c/reports/evaluation_report.html"
    );
    assert!(value["projects"][2]["latest_run"].is_null());
    // 运行号在但 state 缺（手改坏的行）：宁可不显示，也不替它编一个进行中/成功。
    assert_eq!(
        value["projects"][3]["latest_success"]["run_id"],
        "bench-run-d"
    );
    assert!(
        value["projects"][3]["latest_run"].is_null(),
        "{}",
        value["projects"][3]
    );
    // 什么都没装：版本都是空的，平台照报。
    let empty = parse_status("/srv/ob", "uname=Linux aarch64\ncurl=\nsha=\n");
    assert!(empty["uv_version"].is_null() && empty["downloader"].is_null());
    assert_eq!(empty["platform"], "linux-aarch64");
}

// ---- 其余命令的原样回归 ----

#[test]
fn the_uv_install_verifies_the_pinned_checksum_before_unpacking() {
    let (archive, sha) = uv_archive("linux-x86_64").unwrap();
    let body = install_uv_body("/srv/colm/openbench", archive, sha);
    let verify = body.find(sha).unwrap();
    let unpack = body.find("tar -xzf").unwrap();
    assert!(verify < unpack, "{body}");
    assert!(body.contains(&format!("releases/download/{UV_VERSION}/{archive}")));
    assert!(body.contains("sha256sum -c -") && body.contains("shasum -a 256 -c -"));
    #[cfg(unix)]
    assert_bash_parses(&body);
}

#[test]
fn registration_passes_every_field_quoted() {
    let request = Register {
        name: "OpenBench_LH_Daily".into(),
        root_dir: "/data/ref/LH dir".into(),
        data_type: "stn".into(),
        tim_res: "Day".into(),
        years: (1996, 2022),
        category: None,
        fulllist: Some("/data/ref/list.csv".into()),
        variables: vec!["Latent_Heat:LE:W m-2".into()],
    };
    let script = register_script("/srv/colm/openbench", &request).unwrap();
    assert!(script.contains("--root-dir '/data/ref/LH dir'"), "{script}");
    assert!(script.contains("-v 'Latent_Heat:LE:W m-2'"), "{script}");
    assert!(script.contains("--years 1996 2022"), "{script}");
    let mut bad = request;
    bad.data_type = "grid; rm -rf /".into();
    assert!(register_script("/srv/colm/openbench", &bad).is_err());
}

/// OpenBench 3.0.8 的 tim_res 白名单（config/loader.py 的 VALID_TIM_RES_VALUES + Nmonth）：
/// 旧白名单只有 Hour/Day/Month/Year，登记 6Hour/8Day/climatology 参考数据会被本地挡掉。
#[test]
fn registration_accepts_every_time_resolution_openbench_3_0_8_knows() {
    let base = Register {
        name: "OpenBench_LH".into(),
        root_dir: "/data/ref".into(),
        data_type: "stn".into(),
        tim_res: "Day".into(),
        years: (1996, 2022),
        category: None,
        fulllist: None,
        variables: vec!["Latent_Heat:LE:W m-2".into()],
    };
    for tim_res in [
        "Month",
        "Day",
        "Hour",
        "Year",
        "3Hour",
        "6Hour",
        "8Day",
        "climatology-month",
        "climatology-year",
        "1month",
        "3month",
        "12month",
    ] {
        let request = Register {
            tim_res: tim_res.into(),
            ..base.clone()
        };
        let script = register_script("/srv/colm/openbench", &request)
            .unwrap_or_else(|error| panic!("{tim_res} 应该被接受：{error}"));
        assert!(
            script.contains(&format!("--tim-res {tim_res}")),
            "{tim_res}: {script}"
        );
    }
    // 大小写：固定值不区分（OpenBench 会归一成 canonical 名），Nmonth 则要求小写 month。
    for accepted in ["3hour", "Climatology-Year", "month", "3month"] {
        let request = Register {
            tim_res: accepted.into(),
            ..base.clone()
        };
        assert!(
            register_script("/srv/colm/openbench", &request).is_ok(),
            "{accepted}"
        );
    }
    for rejected in ["Week", "5Day", "0month", "3MONTH", "12", ""] {
        let request = Register {
            tim_res: rejected.into(),
            ..base.clone()
        };
        assert!(
            register_script("/srv/colm/openbench", &request).is_err(),
            "{rejected:?} 不该被接受"
        );
    }
}

#[test]
fn uninstall_removes_only_the_named_folders_under_the_environment_root() {
    let script = uninstall_script("/srv/colm/openbench", &["env", "tools"]);
    assert!(
        script.contains("rm -rf '/srv/colm/openbench/env' '/srv/colm/openbench/tools'"),
        "{script}"
    );
    // 登记表与比较不在其中。
    assert!(
        !script.contains("/home") && !script.contains("/projects"),
        "{script}"
    );
    #[cfg(unix)]
    assert_bash_parses(&script);
}

#[test]
fn the_openbench_install_prefetches_basemaps_for_offline_compute_nodes() {
    let body = python_here("/srv/ob", PREFETCH_SCRIPT, &[], "COLM_BENCH_PREFETCH");
    assert!(body.contains("natural_earth"), "{body}");
    #[cfg(unix)]
    assert_bash_parses(&body);
}

#[test]
fn a_model_variable_mapping_refuses_colons_and_trims_fields() {
    assert_eq!(
        model_variable_spec(" Latent_Heat", "f_lfevpa ", "W m-2").unwrap(),
        "Latent_Heat:f_lfevpa:W m-2"
    );
    for (variable, varname, unit) in [
        ("Latent_Heat", "f:lfevpa", "W m-2"),
        ("Latent_Heat", "f_lfevpa", "W m-2:x"),
        ("", "f_lfevpa", "W m-2"),
        ("Latent_Heat", "f_lfevpa", "W\nm-2"),
    ] {
        assert!(
            model_variable_spec(variable, varname, unit).is_err(),
            "{variable:?} {varname:?} {unit:?}"
        );
    }
}

// ---- 取消/查询失败在真实状态脚本下的整条链：用替身调度器跑 `job::status_script` ----

/// 状态脚本在真实 bash 下的沙箱：替身 squeue/sacct/scancel 读到 `$STUBS/*` 里的文件，和
/// `job_tests.rs` 的写法一致；这里只跑状态/取消脚本，不连 SSH。
#[cfg(unix)]
struct StatusSandbox {
    root: std::path::PathBuf,
    bin: std::path::PathBuf,
}

#[cfg(unix)]
impl StatusSandbox {
    fn new(tag: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("colm-bench-status-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let sandbox = Self { root, bin };
        sandbox.stub("squeue", "cat \"$STUBS/slurm_state\" 2>/dev/null; true");
        sandbox.stub("sacct", "cat \"$STUBS/sacct_out\" 2>/dev/null; true");
        sandbox.stub("scancel", "echo \"$@\" > \"$STUBS/cancelled\"");
        sandbox
    }

    fn stub(&self, name: &str, body: &str) {
        write_executable(&self.bin.join(name), &format!("#!/bin/bash\n{body}\n"));
    }

    fn set(&self, file: &str, value: &str) {
        std::fs::write(self.bin.join(file), value).unwrap();
    }

    fn unset(&self, file: &str) {
        let _ = std::fs::remove_file(self.bin.join(file));
    }

    fn work(&self) -> String {
        self.root.join("work").to_string_lossy().into_owned()
    }

    fn prepare_job(&self, id: &str) -> std::path::PathBuf {
        let dir = self.root.join("work/jobs").join(id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("scheduler"), "slurm").unwrap();
        std::fs::write(dir.join("sched_id"), "4242").unwrap();
        dir
    }

    /// 和 `Ssh::run` 一样把脚本经 stdin 交给 `bash -s`。
    fn run(&self, script: &str) -> (String, String, bool) {
        use std::io::Write;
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

    fn report(&self, id: &str) -> job::Report {
        let (out, err, ok) = self.run(&job::status_script(&self.work(), id, 5));
        assert!(ok, "{err}");
        job::parse_report(&out).unwrap_or_else(|error| panic!("{error}\n{out}"))
    }
}

#[cfg(unix)]
impl Drop for StatusSandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// 审查报告第 6 条：取消请求被调度系统收下时作业可能还 queued；此时不能算结束，占位也不能放。
/// 只有 sacct 确认 CANCELLED 后才结束并释放占位（以前请求一收下前端就写 cancelled、占位被清）。
#[cfg(unix)]
#[test]
fn a_cancelled_job_frees_the_placeholder_only_after_the_scheduler_confirms_it() {
    let sb = StatusSandbox::new("cancel");
    let id = "bench-run-1";
    sb.prepare_job(id);
    sb.set("slurm_state", "PENDING\n");
    let project = sb.root.join("work/openbench/projects/versions_vs_flux");
    std::fs::create_dir_all(&project).unwrap();
    let project_text = project.to_string_lossy().into_owned();
    let intent = submit_intent(id, unix_now(), "cfg");
    let claim = sb.run(&acquire_script(&project_text, id, &intent));
    assert!(claim.2, "{}", claim.1);
    assert!(project.join(".active-job").exists());

    let queued = sb.report(id);
    assert_eq!(queued.status.state, job::State::Queued);
    assert!(!queued.cancel_requested && !queued.terminal);
    assert!(placeholder_unfinished(&queued, true));

    // 服务器收下取消：作业还在排队，状态必须是"正在取消"而不是已取消。
    let requested = sb.run(&job::cancel_script(&sb.work(), id));
    assert!(requested.2, "{}", requested.1);
    assert!(
        requested.0.contains("cancellation_requested"),
        "{}",
        requested.0
    );
    assert_eq!(
        std::fs::read_to_string(sb.bin.join("cancelled"))
            .unwrap()
            .trim(),
        "4242"
    );
    let in_flight = sb.report(id);
    assert_eq!(in_flight.status.state, job::State::Queued);
    assert!(in_flight.cancel_requested, "前端要显示正在取消");
    assert!(!in_flight.terminal);
    assert_eq!(job::ended(&in_flight.status), None);
    assert!(placeholder_unfinished(&in_flight, true), "未确认前占位不放");

    // 调度器仍说在运行：还是不能结束。
    sb.set("slurm_state", "RUNNING\n");
    let running = sb.report(id);
    assert_eq!(running.status.state, job::State::Running);
    assert!(running.cancel_requested && !running.terminal);

    // sacct 确认 CANCELLED：这才算结束，占位才可以释放。
    sb.unset("slurm_state");
    sb.set("sacct_out", "CANCELLED by 1026|0:0\n");
    let confirmed = sb.report(id);
    assert_eq!(confirmed.status.state, job::State::Lost);
    assert!(confirmed.terminal);
    assert_eq!(job::ended(&confirmed.status), Some("cancelled"));
    assert!(!placeholder_unfinished(&confirmed, true));
    let released = sb.run(&release_script(&project_text, id));
    assert!(released.2, "{}", released.1);
    assert!(
        !project.join(".active-job").exists(),
        "确认终态后陈旧占位才清掉"
    );
}

/// 查询失败时状态脚本输出 `query=failed`，`job::report` 直接报错 —— 提交/取回流程在读取占位作业
/// 状态这一步就会带着可诊断错误中止，不会走到"释放占位"的分支。
#[cfg(unix)]
#[test]
fn a_failed_status_query_never_releases_the_placeholder() {
    let sb = StatusSandbox::new("query-down");
    let id = "bench-run-2";
    sb.prepare_job(id);
    let project = sb.root.join("work/openbench/projects/versions_vs_flux");
    std::fs::create_dir_all(&project).unwrap();
    let project_text = project.to_string_lossy().into_owned();
    let claim = sb.run(&acquire_script(
        &project_text,
        id,
        &submit_intent(id, unix_now(), "cfg"),
    ));
    assert!(claim.2, "{}", claim.1);

    sb.stub(
        "squeue",
        "echo 'slurm_load_jobs error: Unable to contact slurm controller' >&2; exit 1",
    );
    sb.stub("sacct", "echo 'slurmdbd is down' >&2; exit 1");
    let (out, err, ok) = sb.run(&job::status_script(&sb.work(), id, 5));
    assert!(ok, "{err}");
    let error = job::parse_report(&out).unwrap_err().to_string();
    assert!(error.starts_with("查询作业状态失败："), "{error}");
    assert!(
        error.contains("Unable to contact slurm controller"),
        "{error}"
    );
    assert!(project.join(".active-job").exists(), "查询失败不释放占位");
}

#[cfg(unix)]
#[test]
fn delayed_submission_cannot_dispatch_after_its_claim_was_recovered() {
    let sb = StatusSandbox::new("delayed-submit-fence");
    sb.stub(
        "sbatch",
        "printf '%s\\n' \"$PWD\" >> \"$STUBS/dispatches\"; echo 4242",
    );
    let base = sb.work();
    let project = format!("{base}/openbench/projects/x");
    let first = "bench-run-first";
    let second = "bench-run-second";
    let claim = |id: &str| acquire_script(&project, id, &submit_intent(id, unix_now(), "cfg"));
    assert_eq!(sb.run(&claim(first)).0.trim(), "acquired");
    let spec = Spec {
        scheduler: Scheduler::Slurm,
        resources: Resources {
            cpus: 1,
            ..Resources::default()
        },
        name: "bench-fence".into(),
    };
    let script = |id: &str| {
        let (before, after) = submission_fence(&project, id);
        job::fenced_submit_script(&base, id, "true", &spec, &before, &after).unwrap()
    };
    let delayed_first = script(first);
    assert_eq!(
        sb.run(&release_unsubmitted_script(&project, &base, first, true))
            .0
            .trim(),
        "kept"
    );
    assert!(
        sb.run(&format!(
            "touch -t 200001010000 {}",
            quote(&placeholder_path(&project))
        ))
        .2
    );
    assert_eq!(
        sb.run(&release_unsubmitted_script(&project, &base, first, true))
            .0
            .trim(),
        "released"
    );
    assert_eq!(sb.run(&claim(second)).0.trim(), "acquired");
    let second_result = sb.run(&script(second));
    assert!(second_result.2, "{}", second_result.1);
    let first_result = sb.run(&delayed_first);
    assert!(
        !first_result.2,
        "a recovered claimant dispatched: {}",
        first_result.0
    );
    assert!(
        first_result.1.contains("claim changed"),
        "{}",
        first_result.1
    );
    assert!(!Path::new(&job::job_dir(&base, first)).exists());
    assert_eq!(read(&sb.bin.join("dispatches")).lines().count(), 1);
    assert_eq!(
        read(&Path::new(&placeholder_path(&project)).join("id")).trim(),
        second
    );
    // Delayed receipt cleanup cannot remove B, and B's durable directory cannot be reclaimed.
    assert_eq!(
        sb.run(&release_unsubmitted_script(&project, &base, first, false))
            .0
            .trim(),
        "superseded"
    );
    assert_eq!(
        sb.run(&release_unsubmitted_script(&project, &base, second, false))
            .0
            .trim(),
        "kept"
    );
}

#[cfg(unix)]
#[test]
fn job_directory_creation_prevents_reclaim_before_scheduler_acknowledges() {
    let sb = StatusSandbox::new("created-not-acknowledged");
    let base = sb.work();
    let project = format!("{base}/openbench/projects/x");
    let id = "bench-run-creating";
    assert_eq!(
        sb.run(&acquire_script(
            &project,
            id,
            &submit_intent(id, unix_now(), "cfg")
        ))
        .0
        .trim(),
        "acquired"
    );
    let (before, after) = submission_fence(&project, id);
    let script = format!(
        "set -e\n{before}mkdir -p {}\n{after}",
        quote(&job::job_dir(&base, id))
    );
    assert!(sb.run(&script).2);
    assert!(
        !Path::new(&format!("{project}/{ACTIVE_JOB_LOCK}")).exists(),
        "scheduler call must not hold project lock"
    );
    assert!(
        sb.run(&format!(
            "touch -t 200001010000 {}",
            quote(&placeholder_path(&project))
        ))
        .2
    );
    assert_eq!(
        sb.run(&release_unsubmitted_script(&project, &base, id, true))
            .0
            .trim(),
        "kept"
    );
    let lost = job_report("lost", None, false, false);
    assert!(active_job_refusal(id, &lost, true).is_some());
    assert!(!abandoned_placeholder(&lost, true));
}

#[cfg(unix)]
#[test]
fn old_placeholder_without_a_fence_is_not_assumed_safe_to_reclaim() {
    let base = temp_dir("legacy-claim");
    let project = base
        .join("openbench/projects/x")
        .to_string_lossy()
        .into_owned();
    let id = "bench-run-old";
    let legacy_intent = format!("{{\n  \"id\": \"{id}\"\n}}\n");
    assert_eq!(
        bash_script(&acquire_script(&project, id, &legacy_intent))
            .1
            .trim(),
        "acquired"
    );
    assert!(
        bash_script(&format!(
            "touch -t 200001010000 {}",
            quote(&placeholder_path(&project))
        ))
        .0
    );
    assert_eq!(
        bash_script(&release_unsubmitted_script(
            &project,
            &base.to_string_lossy(),
            id,
            true
        ))
        .1
        .trim(),
        "kept"
    );
    std::fs::remove_dir_all(base).unwrap();
}

#[cfg(unix)]
#[test]
fn a_live_but_slow_lock_holder_is_never_stolen_by_its_timestamp() {
    let base = temp_dir("live-stale-lock");
    let project = base.join("projects/x");
    let lock = project.join(ACTIVE_JOB_LOCK);
    std::fs::create_dir_all(&lock).unwrap();
    let host = bash_script("uname -n").1;
    let owner = format!(
        "live-holder\n{}\n{}\n{}\n{}\n",
        unix_now() - 120,
        std::process::id(),
        host.trim(),
        bash_script("readlink /proc/self/ns/pid 2>/dev/null || uname -s")
            .1
            .trim()
    );
    std::fs::write(lock.join("owner"), &owner).unwrap();
    let (ok, out, error) = bash_script(&format!(
        "{}\nif _colm_lock_acquire; then echo STOLEN; _colm_lock_release; else echo blocked; fi",
        lock_helpers(&project.to_string_lossy(), "contender")
    ));
    assert!(ok, "{error}");
    assert_eq!(out.trim(), "blocked");
    assert_eq!(read(&lock.join("owner")), owner);
    std::fs::remove_dir_all(base).unwrap();
}

#[cfg(unix)]
#[test]
fn a_different_pid_namespace_cannot_prove_the_lock_owner_dead() {
    let base = temp_dir("foreign-namespace-lock");
    let project = base.join("projects/x");
    let lock = project.join(ACTIVE_JOB_LOCK);
    std::fs::create_dir_all(&lock).unwrap();
    let mut exited = Command::new("true").spawn().unwrap();
    let dead_pid = exited.id();
    exited.wait().unwrap();
    let owner = format!(
        "foreign-holder\n{}\n{dead_pid}\n{}\nforeign-pid-namespace\n",
        unix_now() - 120,
        bash_script("uname -n").1.trim()
    );
    std::fs::write(lock.join("owner"), &owner).unwrap();
    let (ok, out, error) = bash_script(&format!(
        "{}\nif _colm_lock_acquire; then echo STOLEN; _colm_lock_release; else echo blocked; fi",
        lock_helpers(&project.to_string_lossy(), "contender")
    ));
    assert!(ok, "{error}");
    assert_eq!(out.trim(), "blocked");
    assert_eq!(read(&lock.join("owner")), owner);
    std::fs::remove_dir_all(base).unwrap();
}

#[test]
fn output_directory_keeps_literal_unpaired_percent() {
    assert_eq!(normalize_output_dir("100%/out").unwrap(), "100%/out");
}

#[test]
fn status_parses_historical_runs_for_the_compare_page() {
    let text = "\
project=demo|/root/projects/demo/runs/r1/report.html
run=demo|r1|succeeded|sha1|2026-01-01T00:00:00Z|2026-01-02T00:00:00Z|/root/projects/demo/runs/r1/report.html|
run=demo|r2|failed|sha2|2026-01-03T00:00:00Z|2026-01-03T01:00:00Z||boom
run=demo|bad|weird|||||
project=other|/root/projects/other/output/x/reports/evaluation_report.html
run=other|r9|running|sha9|2026-01-04T00:00:00Z|||
";
    let status = super::parse_status("/root", text);
    let rows = status["projects"].as_array().unwrap();
    let demo = rows.iter().find(|row| row["name"] == "demo").unwrap();
    let runs = demo["runs"].as_array().unwrap();
    // 乱序/坏 meta 行被忽略；历史运行按 created_at 升序。
    assert_eq!(runs.len(), 2, "{demo}");
    // 历史运行按 created_at 降序（与本机列表一致，F-C-02）。
    assert_eq!(runs[0]["run_id"], "r2");
    assert_eq!(runs[0]["state"], "failed");
    assert_eq!(runs[0]["error"], "boom");
    assert!(runs[0]["report"].is_null());
    assert_eq!(runs[1]["run_id"], "r1");
    assert_eq!(runs[1]["state"], "succeeded");
    assert_eq!(runs[1]["config_sha"], "sha1");
    let other = rows.iter().find(|row| row["name"] == "other").unwrap();
    assert_eq!(other["runs"].as_array().unwrap()[0]["run_id"], "r9");
}

#[test]
fn download_lists_fold_nested_paths_so_tar_does_not_self_hardlink() {
    // 报告文件与其父目录同时进 tar 清单时，macOS tar 会报 "hardlink pointing to itself"
    // 并以非零退出码结束（F-C-01 真实服务器验收）。下载清单只保留父目录。
    let entries = vec![
        "run-in.json".to_string(),
        "output/cmp/reports/evaluation_report_standalone.html".to_string(),
        "output/cmp/reports".to_string(),
        "output/cmp/metrics".to_string(),
    ];
    assert_eq!(
        super::nested_entries(&entries),
        vec![
            "run-in.json".to_string(),
            "output/cmp/reports".to_string(),
            "output/cmp/metrics".to_string()
        ]
    );
    // 无嵌套时保持顺序，重复路径只留一次。
    assert_eq!(
        super::nested_entries(&["b".to_string(), "a".to_string(), "b".to_string()]),
        vec!["b".to_string(), "a".to_string()]
    );
    assert_eq!(
        super::nested_entries(&[
            "reports".to_string(),
            "reports/report.html".to_string(),
            "reports-old/report.html".to_string(),
        ]),
        vec!["reports".to_string(), "reports-old/report.html".to_string()]
    );
}

#[test]
fn remote_history_runs_keep_only_the_newest_twenty() {
    let mut text = String::new();
    for index in 1..=25 {
        text.push_str(&format!(
            "project=demo|/root/projects/demo/output/x/reports/evaluation_report.html\nrun=demo|r{index:02}|succeeded|sha{index}|2026-01-{index:02}T00:00:00Z|||\n"
        ));
    }
    let status = super::parse_status("/root", &text);
    let runs = status["projects"].as_array().unwrap()[0]["runs"]
        .as_array()
        .unwrap();
    assert_eq!(runs.len(), 20);
    assert_eq!(runs[0]["run_id"], "r25");
    assert_eq!(runs[19]["run_id"], "r06");
}
