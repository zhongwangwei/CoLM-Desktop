//! CLI commands for OpenBench-style unified YAML configuration (`colm-cli config ...`).

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, ensure, Context, Result};
use colm_config::render::{prepare_point_inputs, render_project_with_workspace, PointInputs};
use colm_config::{
    export_case, init_template, load_config, validate_config, CaseKind, EngineKind, LoadedConfig,
    RenderResult,
};

use colm_remote::ssh::quote as shell_single_quote;

use crate::Opts;

pub fn cmd_config(subcmd: &str, opts: &Opts, pos_offset: usize) -> Result<()> {
    match subcmd {
        "point-inputs" => {
            let engine = match crate::requested_engine(opts.get("--engine").as_deref())? {
                crate::ModelEngine::Rust => EngineKind::Rust,
                crate::ModelEngine::Fortran => EngineKind::Fortran,
            };
            let mapping = opts
                .get("--vnames-json")
                .map(|json| serde_json::from_str(&json))
                .transpose()?;
            let inputs = inspect_point_inputs(
                opts.get("--site").as_deref(),
                opts.get("--met").as_deref(),
                engine,
                mapping.as_ref(),
            )
            .map_err(anyhow::Error::msg)?;
            println!("{}", serde_json::to_string(&inputs)?);
            Ok(())
        }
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

// Shared by config validate/render/run and the desktop's NetCDF-free window process.
fn inspect_point_inputs(
    site: Option<&str>,
    met: Option<&str>,
    engine: EngineKind,
    mapping: Option<&[String; 8]>,
) -> Result<PointInputs, String> {
    let coordinates = site
        .map(|file| colm_srfdata::site::location(Path::new(file)).map(|p| (p.lon, p.lat)))
        .transpose()
        .map_err(|err| format!("{err:#}"))?;
    let variables = met
        .map(|file| {
            let dataset = netcdf::open(file).with_context(|| format!("cannot open {file}"))?;
            let variables = if let Some(names) = mapping {
                names.clone()
            } else {
                let names = dataset.variables().map(|v| v.name()).collect::<Vec<_>>();
                let (slots, missing) = colm_forcing::resolve(&names);
                ensure!(missing.is_empty(), "{file}: {}", missing.join("; "));
                slots.names().map(str::to_owned)
            };
            if engine == EngineKind::Fortran {
                colm_forcing::point::validate_fortran_mapping(
                    &dataset,
                    variables.each_ref().map(String::as_str),
                )
                .with_context(|| format!("cannot use {file} directly"))?;
            }
            Ok::<_, anyhow::Error>(variables)
        })
        .transpose()
        .map_err(|err| format!("{err:#}"))?;
    Ok(PointInputs {
        coordinates,
        variables,
    })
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
        .args(
            cfg.execution
                .run_args(opts.get("--workspace-root").as_deref()),
        );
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
    let mut loaded = load_config(&yaml_path)?;
    let check_paths = !flag_is_true(opts, "--no-path-check");
    let mut report = validate_config(&loaded, check_paths);
    if report.ok && check_paths {
        if let Err(err) = prepare_point_inputs(&mut loaded, inspect_point_inputs) {
            report.errors.push(format!("{err:#}"));
            report.ok = false;
        }
    }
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

fn render_for_cli(loaded: &mut LoadedConfig, opts: &Opts) -> Result<RenderResult> {
    prepare_point_inputs(loaded, inspect_point_inputs)?;
    if let Some(kernel) = opts.get("--kernel") {
        loaded.config.execution.kernel_dir = Some(kernel);
    }
    let out = opts.get("--out").map(PathBuf::from);
    render_project_with_workspace(
        loaded,
        out.as_deref(),
        opts.get("--workspace-root").as_deref(),
    )
}

fn cmd_render(opts: &Opts, pos_offset: usize) -> Result<()> {
    let yaml_path = require_pos(opts, pos_offset, "<colm.yaml>")?;
    let mut loaded = load_config(&yaml_path)?;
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
    let rendered = render_for_cli(&mut loaded, opts)?;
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
    let mut loaded = load_config(&yaml_path)?;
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

    let rendered = render_for_cli(&mut loaded, opts)?;
    let cfg = &loaded.config;

    let experiment_for =
        |case: &colm_config::RenderedCase| -> Result<Option<colm_config::ColmConfig>> {
            cfg.experiments
                .iter()
                .find(|exp| !case.is_spinup_prefix && exp.id == case.role)
                .map(|exp| {
                    loaded
                        .materialize_overrides(&exp.overrides)
                        .map(|(_, cfg)| cfg)
                })
                .transpose()
        };
    if dry_run {
        println!("dry-run: rendered {}", rendered.root.display());
        for case in &rendered.cases {
            let experiment = experiment_for(case)?;
            let effective = experiment.as_ref().unwrap_or(cfg);
            println!(
                "  would run case [{}]: {} (engine={}, name={})",
                case.role,
                case.dir.display(),
                effective.execution.engine.as_str(),
                colm_config::validate::effective_case_name(effective)?
            );
            if case.is_spinup_prefix {
                continue;
            }
            if let Some(eval) = &effective.evaluation {
                println!("  would evaluate against: {}", eval.obs);
            }
            if let Some(sub) = effective
                .postprocess
                .as_ref()
                .and_then(|p| p.subset.as_ref())
            {
                println!(
                    "  would subset history (vars={:?}, compress={:?})",
                    sub.vars, sub.compress
                );
            }
        }
        if let Some(submit) = &rendered.submit_script {
            println!("  would submit via: bash {}", submit.display());
        }
        if let Some(study_path) = &rendered.study_file {
            println!("  would create & run study from {}", study_path.display());
        }
        return Ok(());
    }

    if let Some(host) = &cfg.execution.host {
        if rendered.submit_script.is_some() {
            let submit_path = format!("{}/scripts/submit_all.sh", cfg.paths.root);
            let quoted_submit = shell_single_quote(&submit_path);
            let unpack = colm_remote::ssh::unpack_command(&cfg.paths.root);
            println!("rendered remote scripts under {}", rendered.root.display());
            println!("next steps for remote host {host}:");
            println!(
                "  (set -o pipefail; COPYFILE_DISABLE=1 tar -czf - -C {} . | ssh -- {} {}) &&",
                shell_single_quote(&rendered.root.to_string_lossy()),
                shell_single_quote(host),
                shell_single_quote(&unpack)
            );
            let submit = format!("bash -- {quoted_submit}");
            println!(
                "  ssh -- {} {}",
                shell_single_quote(host),
                shell_single_quote(&submit)
            );
            if flag_is_true(opts, "--submit-remote") {
                // Keep interactive system SSH for config run. Check both ends before submitting.
                let mut tar = Command::new("tar")
                    .env("COPYFILE_DISABLE", "1")
                    .args(["-czf", "-", "-C"])
                    .arg(&rendered.root)
                    .arg(".")
                    .stdout(std::process::Stdio::piped())
                    .spawn()
                    .context("failed to start tar")?;
                let upload = Command::new("ssh")
                    .args(["--", host, &unpack])
                    .stdin(tar.stdout.take().context("no tar output")?)
                    .status();
                let packed = tar.wait()?;
                let upload =
                    upload.with_context(|| format!("failed to upload project to {host}"))?;
                ensure!(upload.success(), "upload to {host} exited with {upload}");
                ensure!(packed.success(), "packing the project exited with {packed}");
                let status = Command::new("ssh")
                    .args(["--", host])
                    .arg(submit)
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
    let cli_kernel = opts.get("--kernel");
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
        let is_spinup = case.is_spinup_prefix;
        let experiment = experiment_for(case)?;
        let effective = experiment.as_ref().unwrap_or(cfg);
        let kernel = cli_kernel
            .as_deref()
            .or(effective.execution.kernel_dir.as_deref())
            .context("local execution requires --kernel <dir> or execution.kernel_dir")?;
        let metrics = effective
            .evaluation
            .as_ref()
            .filter(|_| !is_spinup)
            .map(|eval| evaluation_command(&exe, &case.dir, eval, &effective.time.run))
            .transpose()?;
        let mut branched = false;
        if !is_spinup {
            if let Some(sp_dir) = &spinup_case_dir {
                branch_local_from_spinup(
                    sp_dir,
                    &case.dir,
                    &colm_config::validate::effective_case_name(effective)?,
                    branch_year,
                )?;
                branched = true;
            }
        }

        let mut years = year_namelists(case).peekable();
        if years.peek().is_some() {
            for (idx, year_nml) in years.enumerate() {
                std::fs::copy(year_nml, case.dir.join("case.nml")).with_context(|| {
                    format!("failed to activate {} as case.nml", year_nml.display())
                })?;
                run_local_case_cmd(&exe, &case.dir, kernel, effective, opts, branched, idx)?;
            }
        } else {
            run_local_case_cmd(&exe, &case.dir, kernel, effective, opts, branched, 0)?;
        }

        if is_spinup {
            spinup_case_dir = Some(case.dir.clone());
            continue;
        }
        if let Some(mut mcmd) = metrics {
            let mstatus = mcmd.status()?;
            ensure!(
                mstatus.success(),
                "metrics evaluation for {} failed with {mstatus}",
                case.dir.display()
            );
        }
        if let Some(sub) = effective
            .postprocess
            .as_ref()
            .and_then(|p| p.subset.as_ref())
        {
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
        run_study(&exe, &rendered.root, study_path, cfg, opts)?;
    }
    Ok(())
}

fn run_study(
    exe: &Path,
    root: &Path,
    study_path: &Path,
    cfg: &colm_config::ColmConfig,
    opts: &Opts,
) -> Result<()> {
    let output = Command::new(exe)
        .arg("study-create")
        .arg(root.join("cases"))
        .arg("--spec")
        .arg(study_path)
        .output()
        .with_context(|| format!("failed to run study-create for {}", study_path.display()))?;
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
    // Use the kernel resolved and frozen in the Study manifest, including an explicit override.
    let rstatus = Command::new(exe)
        .arg("study-run")
        .arg(&study_dir)
        .args(
            cfg.execution
                .run_args(opts.get("--workspace-root").as_deref()),
        )
        .status()
        .with_context(|| format!("failed to run study-run for {study_dir}"))?;
    ensure!(
        rstatus.success(),
        "study-run for {study_dir} failed with {rstatus}"
    );
    Ok(())
}

fn evaluation_command(
    exe: &Path,
    case_dir: &Path,
    eval: &colm_config::EvaluationConfig,
    run: &colm_config::TimeRange,
) -> Result<Command> {
    let mut mcmd = Command::new(exe);
    mcmd.arg("metrics")
        .arg(case_dir)
        .args(eval.metrics_args(&eval.obs, run)?);
    Ok(mcmd)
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
    fn metrics_honor_filters_and_skip_calendar_years_not_records() {
        let loaded = colm_config::parse_config_str(
            r#"
api_version: colm/v1
name: eval
paths: {root: .}
case: {kind: single_point}
time: {run: {start: 2019-07-01, start_sec: 1800, end: 2021-01-01}}
evaluation: {obs: obs.nc, vars: [Qle, Qh], min_coverage: 0.75, spinup_skip_years: 1}
"#,
        )
        .unwrap();
        let mut eval = loaded.config.evaluation.unwrap();
        let run = &loaded.config.time.run;
        let build = |eval: &colm_config::EvaluationConfig| {
            evaluation_command(Path::new("cli"), Path::new("case"), eval, run)
        };
        let cmd = build(&eval).unwrap();
        let args = cmd
            .get_args()
            .map(|v| v.to_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            args,
            [
                "metrics",
                "case",
                "--obs",
                "obs.nc",
                "--pairs-var",
                "Qle",
                "--pairs-var",
                "Qh",
                "--min-coverage",
                "0.75",
                "--from",
                "1593563400"
            ]
        );
        eval.vars.push("unknown".into());
        assert!(build(&eval).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn study_uses_case_parent_and_same_workspace_as_run() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("colm-config-study-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("cases/demo")).unwrap();
        let exe = dir.join("cli");
        std::fs::write(
            &exe,
            r#"#!/bin/sh
set -eu
case "$1" in
  study-create) test -d "$2/demo"; echo "$2/study" ;;
  study-run) printf '%s\n' "$@" > "$(dirname "$0")/args" ;;
  *) exit 1 ;;
esac
"#,
        )
        .unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut cfg = colm_config::parse_config_str(&init_template(CaseKind::SinglePoint))
            .unwrap()
            .config;
        cfg.execution.model_version = Some("custom".into());
        let opts = Opts {
            flags: vec![("--workspace-root".into(), "my workspace".into())],
            positional: vec![],
        };
        run_study(&exe, &dir, &dir.join("study.json"), &cfg, &opts).unwrap();
        let args = std::fs::read_to_string(dir.join("args")).unwrap();
        assert!(args.starts_with(&format!("study-run\n{}/cases/study\n", dir.display())));
        assert!(args.contains("--model-version\ncustom\n--workspace-root\nmy workspace\n"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn remote_scheduler_uses_execution_paths_and_preserves_explicit_study_kernel() {
        let dir = std::env::temp_dir().join(format!("colm-scheduled-study-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let yaml = dir.join("config.yaml");
        let opts = Opts {
            flags: vec![
                ("--dry-run".into(), "1".into()),
                ("--out".into(), dir.to_string_lossy().into()),
                ("--workspace-root".into(), "/cluster/my workspace".into()),
                ("--kernel".into(), "/cluster/kernel".into()),
            ],
            positional: vec![yaml.to_string_lossy().into()],
        };
        for (extra, kernel) in [
            ("", "/cluster/kernel"),
            (", kernel_dir: /specific", "/specific"),
        ] {
            std::fs::write(
                &yaml,
                format!(
                    r#"
api_version: colm/v1
name: trial
paths: {{root: /cluster/run}}
case:
  kind: single_point
  single_point: {{lon: 11, lat: 47}}
time: {{run: {{start: 2018-01-01, end: 2020-01-01}}}}
execution: {{target: slurm, host: cluster, model_version: custom}}
evaluation: {{obs: /remote/obs.nc, history_freq: HOURLY}}
study: {{base_cases: [trial]{extra}}}
"#
                ),
            )
            .unwrap();
            cmd_config("run", &opts, 0).unwrap();
            let study: serde_json::Value =
                serde_json::from_slice(&std::fs::read(dir.join("study.json")).unwrap()).unwrap();
            assert_eq!(study["kernel_dir"], kernel);
            let finish = std::fs::read_to_string(dir.join("scripts/finish.sbatch")).unwrap();
            assert!(!finish.contains(dir.to_str().unwrap()), "{finish}");
            for expected in [
                "/cluster/run/bin/colm-cli",
                "/cluster/run/cases/trial",
                "/remote/obs.nc",
                "--history-freq",
                "HOURLY",
                "--workspace-root",
                "/cluster/my workspace",
            ] {
                assert!(finish.contains(expected), "{expected}: {finish}");
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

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
            colm_config::render_project(&config, Some(&dir))
                .unwrap()
                .cases
                .remove(0)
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
    fn cli_config_renders_site_coordinates_and_real_scalar_wind_slot() {
        let dir = std::env::temp_dir().join(format!("colm-cli-point-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
        let met = dir.join("station.nc");
        {
            let mut data = netcdf::create(&met).unwrap();
            for name in [
                "Tair", "Qair", "Psurf", "Precip", "Wind_N", "SWdown", "LWdown",
            ] {
                data.add_variable::<f64>(name, &[]).unwrap();
            }
        }
        let yaml = dir.join("config.yaml");
        let mut cfg = load_config(&examples.join("colm_single_point.yaml"))
            .unwrap()
            .config;
        assert_eq!(cfg.time.greenwich, Some(true));
        let point = cfg.case.single_point.as_mut().unwrap();
        point.site_file = Some(
            examples
                .join("Sitedata/AT-Neu_2010-2012_FLUXNET-CH4_site.nc")
                .display()
                .to_string(),
        );
        point.met_file = Some(met.display().to_string());
        std::fs::write(&yaml, cfg.to_yaml().unwrap()).unwrap();
        let opts = Opts {
            flags: vec![("--out".into(), dir.display().to_string())],
            positional: vec![yaml.display().to_string()],
        };
        cmd_config("render", &opts, 0).unwrap();
        let case = dir.join("cases/at_neu_demo");
        let nml = std::fs::read_to_string(case.join("case.nml")).unwrap();
        let doc = colm_namelist::parse(&nml).unwrap();
        for (key, want) in [
            ("SITE_lon_location", 11.3175),
            ("SITE_lat_location", 47.1166),
        ] {
            let value = doc.get(key).unwrap().as_f64().unwrap();
            assert!((value - want).abs() < 1e-5, "{key}: {value}");
        }
        let forcing = std::fs::read_to_string(case.join("forcing.nml")).unwrap();
        assert!(forcing.contains("'NULL' 'Wind_N'"), "{forcing}");
        let exported = colm_config::parse_config_str(&export_case(&case).unwrap()).unwrap();
        let restored = colm_config::render_forcing_nml(&exported.config)
            .unwrap()
            .unwrap();
        assert!(restored.contains("'NULL' 'Wind_N'"), "{restored}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn point_probe_preserves_cf_wind_and_requires_specific_humidity_for_fortran() {
        let met = std::env::temp_dir().join(format!("colm-point-rh-{}.nc", std::process::id()));
        {
            let mut data = netcdf::create(&met).unwrap();
            for name in [
                "Tair",
                "Psurf",
                "Precip",
                "eastward_wind",
                "northward_wind",
                "SWdown",
                "LWdown",
            ] {
                data.add_variable::<f64>(name, &[]).unwrap();
            }
            data.add_variable::<f64>("RH", &[])
                .unwrap()
                .put_attribute("units", "%")
                .unwrap();
        }
        let rust = inspect_point_inputs(None, met.to_str(), EngineKind::Rust, None).unwrap();
        let names = rust.variables.unwrap();
        assert_eq!(&names[4..6], ["eastward_wind", "northward_wind"]);
        let err = inspect_point_inputs(None, met.to_str(), EngineKind::Fortran, None)
            .err()
            .unwrap();
        assert!(err.contains("RH") && err.contains("kg/kg"), "{err}");
        std::fs::remove_file(met).unwrap();
    }

    #[test]
    fn fortran_point_checks_the_rendered_file_and_selected_variables() {
        let met = std::env::temp_dir().join(format!("colm-point-map-{}.nc", std::process::id()));
        let nml = met.with_extension("nml");
        {
            let mut data = netcdf::create(&met).unwrap();
            for name in [
                "Tair", "Qair", "custom_q", "Psurf", "Precip", "Wind", "SWdown", "LWdown",
            ] {
                data.add_variable::<f64>(name, &[]).unwrap();
            }
            data.add_variable::<f64>("RH", &[])
                .unwrap()
                .put_attribute("units", "%")
                .unwrap();
        }
        let yaml = format!(
            r#"
api_version: colm/v1
name: test
paths: {{ root: ./run }}
case:
  kind: single_point
  single_point: {{ lon: 11, lat: 47, met_file: '{}' }}
time: {{run: {{start: 2010-01-01, end: 2011-12-31}}}}
execution: {{engine: fortran}}
forcing:
  overrides:
    DEF_forcing%vname: [Tair, RH, Psurf, Precip, 'NULL', Wind, SWdown, LWdown]
"#,
            met.display()
        );
        let mut loaded = colm_config::parse_config_str(&yaml).unwrap();
        let text = colm_config::render_forcing_nml(&loaded.config)
            .unwrap()
            .unwrap();
        std::fs::write(&nml, &text).unwrap();
        let reject_rh = |loaded: &mut LoadedConfig| {
            let err = prepare_point_inputs(loaded, inspect_point_inputs).unwrap_err();
            assert!(format!("{err:#}").contains("RH"), "{err:#}");
        };
        reject_rh(&mut loaded);
        let forcing = loaded.config.forcing.as_mut().unwrap();
        forcing.file = Some(nml.display().to_string());
        forcing.overrides.clear();
        loaded.config.case.single_point.as_mut().unwrap().met_file = None;
        reject_rh(&mut loaded);
        loaded
            .config
            .forcing
            .as_mut()
            .unwrap()
            .overrides
            .insert("DEF_forcing%vname(2)".into(), "custom_q".into());
        prepare_point_inputs(&mut loaded, inspect_point_inputs).unwrap();
        assert_eq!(loaded.config.forcing.as_ref().unwrap().overrides.len(), 1);
        std::fs::write(&nml, text.replace("'POINT'", "'OTHER'")).unwrap();
        loaded.config.forcing.as_mut().unwrap().overrides.clear();
        prepare_point_inputs(&mut loaded, inspect_point_inputs).unwrap();
        std::fs::remove_file(nml).unwrap();
        std::fs::remove_file(met).unwrap();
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
