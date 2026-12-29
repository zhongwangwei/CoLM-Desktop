//! CLI commands for OpenBench-style unified YAML configuration (`colm-cli config ...`).

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, ensure, Context, Result};
use colm_config::{
    export_case, init_template, load_config, render_project, validate_config, CaseKind,
};

use crate::Opts;

pub fn cmd_config(subcmd: &str, opts: &Opts, pos_offset: usize) -> Result<()> {
    match subcmd {
        "init" => cmd_init(opts),
        "validate" => cmd_validate(opts, pos_offset),
        "render" => cmd_render(opts, pos_offset),
        "run" => cmd_run(opts, pos_offset),
        "export" => cmd_export(opts, pos_offset),
        other => bail!(
            "unknown config subcommand {other:?}; expected init, validate, render, run, or export"
        ),
    }
}

fn require_pos(opts: &Opts, idx: usize, label: &str) -> Result<PathBuf> {
    let raw = opts
        .positional
        .get(idx)
        .with_context(|| format!("missing required {label}"))?;
    Ok(PathBuf::from(raw))
}

fn flag_is_true(opts: &Opts, name: &str) -> bool {
    opts.get(name)
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
}

fn shell_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn copy_dir_all(src: &Path, dst: &Path) -> Result<()> {
    std::fs::create_dir_all(dst)
        .with_context(|| format!("cannot create directory {}", dst.display()))?;
    for entry in std::fs::read_dir(src).with_context(|| format!("cannot list {}", src.display()))? {
        let entry = entry?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        let ty = entry.file_type()?;
        if ty.is_dir() {
            copy_dir_all(&src_path, &dst_path)?;
        } else {
            std::fs::copy(&src_path, &dst_path).with_context(|| {
                format!(
                    "cannot copy {} to {}",
                    src_path.display(),
                    dst_path.display()
                )
            })?;
        }
    }
    Ok(())
}

// Only this render's files belong to the run. A previous run can span more years.
fn year_namelists(case: &colm_config::RenderedCase) -> impl Iterator<Item = &PathBuf> {
    case.files.iter().filter(|path| {
        path.file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_prefix("case_"))
            .and_then(|n| n.strip_suffix(".nml"))
            .is_some_and(|year| year.len() >= 4 && year.bytes().all(|c| c.is_ascii_digit()))
    })
}

// Each local segment runs in a child CLI. A branch starts a new history even
// though it also uses --stage colm. Only later years continue the same series.
pub(super) const CONTINUATION_CASE: &str = "COLM_YEARLY_CONTINUATION_CASE";

fn select_local_stage(cmd: &mut Command, case: &Path, branched: bool, segment: usize) {
    if branched || segment > 0 {
        cmd.args(["--stage", "colm"]);
    }
    if segment > 0 {
        cmd.env(CONTINUATION_CASE, case);
    } else {
        cmd.env_remove(CONTINUATION_CASE);
    }
}

fn branch_local_from_spinup(
    spinup_dir: &Path,
    target_dir: &Path,
    case_name: &str,
    branch_year: i32,
) -> Result<()> {
    let spinup_out = spinup_dir.join("out").join(case_name);
    let target_out = target_dir.join("out").join(case_name);
    let rst_name = format!("{branch_year:04}-001-00000");
    let src_rst = spinup_out.join("restart").join(&rst_name);
    ensure!(
        src_rst.is_dir(),
        "shared spin-up restart directory not found: {}",
        src_rst.display()
    );
    std::fs::create_dir_all(target_out.join("restart"))?;
    std::fs::create_dir_all(target_out.join("history"))?;
    for shared in ["landdata", "riverlake"] {
        let src = spinup_out.join(shared);
        let dst = target_out.join(shared);
        if src.is_dir() && !dst.exists() {
            copy_dir_all(&src, &dst)?;
        }
    }
    let src_const = spinup_out.join("restart").join("const");
    let dst_const = target_out.join("restart").join("const");
    if src_const.is_dir() && !dst_const.exists() {
        copy_dir_all(&src_const, &dst_const)?;
    }
    let dst_rst = target_out.join("restart").join(&rst_name);
    if dst_rst.exists() {
        std::fs::remove_dir_all(&dst_rst)?;
    }
    copy_dir_all(&src_rst, &dst_rst)?;
    Ok(())
}

fn run_local_case_cmd(
    exe: &Path,
    case_dir: &Path,
    kernel: &str,
    cfg: &colm_config::ColmConfig,
    opts: &Opts,
    branched: bool,
    segment: usize,
) -> Result<()> {
    let mut cmd = Command::new(exe);
    cmd.arg("run")
        .arg(case_dir)
        .arg("--kernel")
        .arg(kernel)
        .arg("--engine")
        .arg(cfg.execution.engine.as_str())
        .arg("--preprocessors")
        .arg(cfg.execution.preprocessors.as_str())
        .arg("--stream")
        .arg("1");
    if let Some(mv) = cfg
        .execution
        .model_version
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty() && !m.eq_ignore_ascii_case("official"))
    {
        cmd.arg("--model-version").arg(mv);
        if let Some(ws_root) = opts.get("--workspace-root") {
            cmd.arg("--workspace-root").arg(ws_root);
        }
    }
    select_local_stage(&mut cmd, case_dir, branched, segment);
    let status = cmd
        .status()
        .with_context(|| format!("failed to run case {}", case_dir.display()))?;
    ensure!(
        status.success(),
        "case {} failed with {status}",
        case_dir.display()
    );
    Ok(())
}

fn cmd_init(opts: &Opts) -> Result<()> {
    let kind_raw = opts.get("--kind").unwrap_or_else(|| "latlon".to_owned());
    let kind = CaseKind::parse(&kind_raw).ok_or_else(|| {
        anyhow::anyhow!(
            "unknown --kind {kind_raw:?}; expected latlon, single_point, unstructured, or catchment"
        )
    })?;
    let text = init_template(kind);
    if let Some(out) = opts.get("--out") {
        let path = Path::new(&out);
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, &text)?;
        println!("wrote template ({}) to {}", kind.as_str(), path.display());
    } else {
        print!("{text}");
    }
    Ok(())
}

fn cmd_validate(opts: &Opts, pos_offset: usize) -> Result<()> {
    let yaml_path = require_pos(opts, pos_offset, "<colm.yaml>")?;
    let loaded = load_config(&yaml_path)?;
    let check_paths = !flag_is_true(opts, "--no-path-check");
    let report = validate_config(&loaded, check_paths);
    if flag_is_true(opts, "--json") {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        let s = &report.summary;
        println!(
            "config: {} (kind={}, spinup={}, run={}..{}, experiments={:?}, target={}{})",
            s.name,
            s.kind,
            s.spinup_mode,
            s.run_start,
            s.run_end,
            s.experiments,
            s.target,
            s.remote_host
                .as_deref()
                .map(|h| format!("@{h}"))
                .unwrap_or_default()
        );
        for w in &report.warnings {
            println!("warning: {w}");
        }
        for e in &report.errors {
            eprintln!("error: {e}");
        }
        if report.ok {
            println!("validation: ok");
        }
    }
    ensure!(
        report.ok,
        "YAML validation failed with {} error(s)",
        report.errors.len()
    );
    Ok(())
}

fn cmd_render(opts: &Opts, pos_offset: usize) -> Result<()> {
    let yaml_path = require_pos(opts, pos_offset, "<colm.yaml>")?;
    let loaded = load_config(&yaml_path)?;
    let report = validate_config(&loaded, false);
    if !report.ok {
        for e in &report.errors {
            eprintln!("error: {e}");
        }
        bail!(
            "YAML validation failed with {} error(s); refusing to render",
            report.errors.len()
        );
    }
    let out_override = opts.get("--out").map(PathBuf::from);
    let rendered = render_project(&loaded, out_override.as_deref())?;
    if flag_is_true(opts, "--json") {
        println!("{}", serde_json::to_string_pretty(&rendered)?);
    } else {
        println!("rendered project to {}", rendered.root.display());
        for c in &rendered.cases {
            println!(
                "  case [{}]: {} ({} files)",
                c.role,
                c.dir.display(),
                c.files.len()
            );
        }
        for s in &rendered.scripts {
            println!("  script: {}", s.display());
        }
        if let Some(study) = &rendered.study_file {
            println!("  study: {}", study.display());
        }
    }
    Ok(())
}

fn cmd_run(opts: &Opts, pos_offset: usize) -> Result<()> {
    let yaml_path = require_pos(opts, pos_offset, "<colm.yaml>")?;
    let loaded = load_config(&yaml_path)?;
    let check_paths = !flag_is_true(opts, "--no-path-check");
    let dry_run = flag_is_true(opts, "--dry-run");
    let report = validate_config(&loaded, check_paths && !dry_run);
    if !report.ok {
        for e in &report.errors {
            eprintln!("error: {e}");
        }
        bail!(
            "YAML validation failed with {} error(s); refusing to run",
            report.errors.len()
        );
    }

    let out_override = opts.get("--out").map(PathBuf::from);
    let rendered = render_project(&loaded, out_override.as_deref())?;
    let cfg = &loaded.config;

    if dry_run {
        println!("dry-run: rendered {}", rendered.root.display());
        for c in &rendered.cases {
            println!("  would run case [{}]: {}", c.role, c.dir.display());
        }
        if let Some(submit) = &rendered.submit_script {
            println!("  would submit via: bash {}", submit.display());
        }
        if let Some(eval) = &cfg.evaluation {
            println!("  would evaluate against: {}", eval.obs);
        }
        if let Some(sub) = cfg.postprocess.as_ref().and_then(|p| p.subset.as_ref()) {
            println!(
                "  would subset history (vars={:?}, compress={:?})",
                sub.vars, sub.compress
            );
        }
        if let Some(study_path) = &rendered.study_file {
            println!("  would create & run study from {}", study_path.display());
        }
        return Ok(());
    }

    if let Some(host) = &cfg.execution.host {
        if rendered.submit_script.is_some() {
            let quoted_root = shell_single_quote(&cfg.paths.root);
            let submit_path = format!("{}/scripts/submit_all.sh", cfg.paths.root);
            let quoted_submit = shell_single_quote(&submit_path);
            let local_src = format!("{}/", rendered.root.display());
            let remote_dst = format!("{host}:{}/", cfg.paths.root);
            println!("rendered remote scripts under {}", rendered.root.display());
            println!("next steps for remote host {host}:");
            println!(
                "  rsync -avz {} {}",
                shell_single_quote(&local_src),
                shell_single_quote(&remote_dst)
            );
            println!("  ssh {host} \"bash {quoted_submit}\"");
            if flag_is_true(opts, "--submit-remote") {
                let mkdir_status = Command::new("ssh")
                    .arg(host)
                    .arg(format!("mkdir -p {quoted_root}"))
                    .status()
                    .with_context(|| format!("failed to invoke ssh {host} mkdir"))?;
                ensure!(
                    mkdir_status.success(),
                    "remote mkdir failed with {mkdir_status}"
                );
                let rsync_status = Command::new("rsync")
                    .arg("-avz")
                    .arg(&local_src)
                    .arg(&remote_dst)
                    .status()
                    .with_context(|| format!("failed to rsync project to {host}"))?;
                ensure!(
                    rsync_status.success(),
                    "rsync to {host} exited with {rsync_status}"
                );
                let status = Command::new("ssh")
                    .arg(host)
                    .arg(format!("bash {quoted_submit}"))
                    .status()
                    .with_context(|| format!("failed to invoke ssh {host}"))?;
                ensure!(
                    status.success(),
                    "remote submit_all.sh exited with {status}"
                );
            }
            return Ok(());
        }
        bail!(
            "remote execution without a scheduler target requires execution.target: slurm|pbs|lsf"
        );
    }

    if cfg.execution.target.is_scheduler() {
        let submit = rendered
            .submit_script
            .as_ref()
            .context("scheduler render did not emit submit_all.sh")?;
        let status = Command::new("bash")
            .arg(submit)
            .status()
            .with_context(|| format!("failed to run {}", submit.display()))?;
        ensure!(status.success(), "submit_all.sh exited with {status}");
        return Ok(());
    }

    // Local execution via the current `colm-cli` binary.
    let exe = std::env::current_exe().context("cannot determine current colm-cli executable")?;
    let kernel = opts
        .get("--kernel")
        .or_else(|| cfg.execution.kernel_dir.clone())
        .context("local execution requires --kernel <dir> or execution.kernel_dir")?;

    let has_shared_spinup = cfg
        .time
        .spinup
        .as_ref()
        .is_some_and(|sp| sp.mode == colm_config::SpinupMode::SharedPrefix);
    let branch_year: i32 = cfg
        .time
        .run
        .start
        .split('-')
        .next()
        .context("invalid time.run.start year")?
        .parse()
        .context("invalid time.run.start year")?;
    let mut spinup_case_dir: Option<PathBuf> = None;

    for case in &rendered.cases {
        let is_spinup = has_shared_spinup && case.role == "spinup";
        let mut branched = false;
        if !is_spinup {
            if let Some(sp_dir) = &spinup_case_dir {
                branch_local_from_spinup(sp_dir, &case.dir, &cfg.name, branch_year)?;
                branched = true;
            }
        }

        let mut years = year_namelists(case).peekable();
        if years.peek().is_some() {
            for (idx, year_nml) in years.enumerate() {
                std::fs::copy(year_nml, case.dir.join("case.nml")).with_context(|| {
                    format!("failed to activate {} as case.nml", year_nml.display())
                })?;
                run_local_case_cmd(&exe, &case.dir, &kernel, cfg, opts, branched, idx)?;
            }
        } else {
            run_local_case_cmd(&exe, &case.dir, &kernel, cfg, opts, branched, 0)?;
        }

        if is_spinup {
            spinup_case_dir = Some(case.dir.clone());
            continue;
        }
        if let Some(eval) = &cfg.evaluation {
            let mut mcmd = Command::new(&exe);
            mcmd.arg("metrics")
                .arg(&case.dir)
                .arg("--obs")
                .arg(&eval.obs);
            if eval.corrected {
                mcmd.arg("--corrected").arg("1");
            }
            if let Some(freq) = &eval.history_freq {
                mcmd.arg("--history-freq").arg(freq);
            }
            let mstatus = mcmd.status()?;
            ensure!(
                mstatus.success(),
                "metrics evaluation for {} failed with {mstatus}",
                case.dir.display()
            );
        }
        if let Some(sub) = cfg.postprocess.as_ref().and_then(|p| p.subset.as_ref()) {
            let subset_out = case.dir.join("subset");
            let mut scmd = Command::new(&exe);
            scmd.arg("history-subset")
                .arg(&case.dir)
                .arg("--out")
                .arg(&subset_out);
            if !sub.vars.is_empty() {
                scmd.arg("--vars").arg(sub.vars.join(","));
            }
            if let Some(from) = &sub.from {
                scmd.arg("--from").arg(from);
            }
            if let Some(to) = &sub.to {
                scmd.arg("--to").arg(to);
            }
            if let Some(compress) = sub.compress {
                scmd.arg("--compress").arg(compress.to_string());
            }
            let sstatus = scmd.status().with_context(|| {
                format!("failed to run history-subset for {}", case.dir.display())
            })?;
            ensure!(
                sstatus.success(),
                "history-subset for {} failed with {sstatus}",
                case.dir.display()
            );
        }
    }

    if let Some(study_path) = &rendered.study_file {
        if let Some(first_case) = rendered.cases.first() {
            let output = Command::new(&exe)
                .arg("study-create")
                .arg(&first_case.dir)
                .arg("--spec")
                .arg(study_path)
                .output()
                .with_context(|| {
                    format!("failed to run study-create for {}", study_path.display())
                })?;
            ensure!(
                output.status.success(),
                "study-create failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
            let study_dir = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            ensure!(
                !study_dir.is_empty(),
                "study-create returned an empty study directory"
            );
            let rstatus = Command::new(&exe)
                .arg("study-run")
                .arg(&study_dir)
                .arg("--kernel")
                .arg(&kernel)
                .arg("--engine")
                .arg(cfg.execution.engine.as_str())
                .arg("--preprocessors")
                .arg(cfg.execution.preprocessors.as_str())
                .arg("--stream")
                .arg("1")
                .status()
                .with_context(|| format!("failed to run study-run for {study_dir}"))?;
            ensure!(
                rstatus.success(),
                "study-run for {study_dir} failed with {rstatus}"
            );
        }
    }
    Ok(())
}

fn cmd_export(opts: &Opts, pos_offset: usize) -> Result<()> {
    let case_dir = require_pos(opts, pos_offset, "<case-dir>")?;
    let yaml = export_case(&case_dir)?;
    if let Some(out) = opts.get("--out") {
        let path = Path::new(&out);
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, &yaml)?;
        println!("exported {} to {}", case_dir.display(), path.display());
    } else {
        print!("{yaml}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortened_yearly_run_only_uses_current_render() {
        let dir = std::env::temp_dir().join(format!("colm-year-plan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let source = r#"
api_version: colm/v1
name: Demo
paths: {root: .}
case:
  kind: single_point
  single_point: {lon: 11.3, lat: 47.1}
time:
  run: {start: 2008-12-31, end: 2010-01-01}
  segment: yearly
"#;
        let render = |s| {
            let config = colm_config::parse_config_str(s).unwrap();
            render_project(&config, Some(&dir)).unwrap().cases.remove(0)
        };
        render(source);
        let case = render(
            &source
                .replace("2008-12-31", "2009-01-01")
                .replace("2010-01-01", "2009-12-31"),
        );
        assert_eq!(
            year_namelists(&case).cloned().collect::<Vec<_>>(),
            [case.dir.join("case_2009.nml")]
        );
        assert!(case.dir.join("case_2008.nml").is_file());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_following_segments_keep_history_even_when_branching() {
        let case = Path::new("cases/Demo");
        for branched in [false, true] {
            for segment in 0..=2 {
                let mut cmd = Command::new("colm-cli");
                select_local_stage(&mut cmd, case, branched, segment);
                let colm_only = cmd.get_args().any(|arg| arg == "colm");
                assert_eq!(colm_only, branched || segment > 0);
                let continuation = cmd
                    .get_envs()
                    .find(|(k, _)| *k == CONTINUATION_CASE)
                    .unwrap()
                    .1;
                assert_eq!(continuation, (segment > 0).then_some(case.as_os_str()));
            }
        }
    }

    #[test]
    fn cli_config_init_and_validate_round_trip() {
        let dir = std::env::temp_dir().join(format!("colm-cli-config-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let yaml_path = dir.join("colm.yaml");
        let init_opts = Opts {
            flags: vec![
                ("--kind".into(), "catchment".into()),
                ("--out".into(), yaml_path.to_string_lossy().into()),
            ],
            positional: vec![],
        };
        cmd_config("init", &init_opts, 0).unwrap();
        let val_opts = Opts {
            flags: vec![("--no-path-check".into(), "1".into())],
            positional: vec![yaml_path.to_string_lossy().into()],
        };
        cmd_config("validate", &val_opts, 0).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cli_config_run_dry_run_supports_study_and_postprocess_subset() {
        let dir = std::env::temp_dir().join(format!("colm-cli-config-dry-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let yaml_path = dir.join("colm.yaml");
        let out_dir = dir.join("rendered");
        std::fs::write(
            &yaml_path,
            r#"
api_version: colm/v1
name: dry_study_demo
paths: { root: /tmp/dry_study_demo }
case:
  kind: single_point
  single_point:
    lon: 11.3175
    lat: 47.1167
time:
  run: { start: 2002-01-01, end: 2003-12-31 }
study:
  kind: tuning
  method: differential-evolution
  budget: { population: 8, generations: 2, jobs: 2 }
postprocess:
  subset:
    vars: [f_rnet, f_fevpa]
    compress: 4
"#,
        )
        .unwrap();
        let run_opts = Opts {
            flags: vec![
                ("--dry-run".into(), "1".into()),
                ("--out".into(), out_dir.to_string_lossy().into()),
            ],
            positional: vec![yaml_path.to_string_lossy().into()],
        };
        cmd_config("run", &run_opts, 0).unwrap();
        assert!(out_dir.join("study.json").is_file());
        assert!(out_dir.join("cases/dry_study_demo/case.nml").is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cli_boolean_flags_accept_bare_and_equals_forms_without_breaking_json_payload() {
        let to_vec = |xs: &[&str]| xs.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();

        let opts1 = Opts::parse(&to_vec(&[
            "validate",
            "colm.yaml",
            "--no-path-check",
            "--json",
        ]))
        .unwrap();
        assert_eq!(opts1.positional, vec!["validate", "colm.yaml"]);
        assert!(flag_is_true(&opts1, "--no-path-check"));
        assert!(flag_is_true(&opts1, "--json"));

        let opts2 = Opts::parse(&to_vec(&["validate", "--no-path-check", "colm.yaml"])).unwrap();
        assert_eq!(opts2.positional, vec!["validate", "colm.yaml"]);
        assert!(flag_is_true(&opts2, "--no-path-check"));

        let opts3 = Opts::parse(&to_vec(&["run", "colm.yaml", "--dry-run=1"])).unwrap();
        assert_eq!(opts3.positional, vec!["run", "colm.yaml"]);
        assert!(flag_is_true(&opts3, "--dry-run"));

        let opts4 = Opts::parse(&to_vec(&["case", "--json", "{\"enabled\":true}"])).unwrap();
        assert_eq!(opts4.positional, vec!["case"]);
        assert_eq!(opts4.get("--json").as_deref(), Some("{\"enabled\":true}"));

        assert_eq!(shell_single_quote("/a/b's c"), "'/a/b'\\''s c'");
    }

    #[test]
    fn branch_local_from_spinup_copies_restart_and_shared_dirs() {
        let dir = std::env::temp_dir().join(format!("colm-cli-branch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let spin = dir.join("spinup");
        let exp = dir.join("erw");
        let src_rst = spin.join("out/demo/restart/2016-001-00000");
        let src_land = spin.join("out/demo/landdata");
        std::fs::create_dir_all(&src_rst).unwrap();
        std::fs::create_dir_all(&src_land).unwrap();
        std::fs::write(src_rst.join("state.nc"), b"rst").unwrap();
        std::fs::write(src_land.join("patch.nc"), b"land").unwrap();
        std::fs::create_dir_all(&exp).unwrap();

        branch_local_from_spinup(&spin, &exp, "demo", 2016).unwrap();
        assert_eq!(
            std::fs::read(exp.join("out/demo/restart/2016-001-00000/state.nc")).unwrap(),
            b"rst"
        );
        assert_eq!(
            std::fs::read(exp.join("out/demo/landdata/patch.nc")).unwrap(),
            b"land"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
