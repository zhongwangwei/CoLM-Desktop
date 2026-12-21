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
            println!("rendered remote scripts under {}", rendered.root.display());
            println!("next steps for remote host {host}:");
            println!(
                "  rsync -avz {}/ {host}:{}/",
                rendered.root.display(),
                cfg.paths.root
            );
            println!(
                "  ssh {host} 'bash {}/scripts/submit_all.sh'",
                cfg.paths.root
            );
            if flag_is_true(opts, "--submit-remote") {
                let status = Command::new("ssh")
                    .arg(host)
                    .arg(format!("bash '{}/scripts/submit_all.sh'", cfg.paths.root))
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

    for case in &rendered.cases {
        let status = Command::new(&exe)
            .arg("run")
            .arg(&case.dir)
            .arg("--kernel")
            .arg(&kernel)
            .arg("--engine")
            .arg(cfg.execution.engine.as_str())
            .arg("--preprocessors")
            .arg(cfg.execution.preprocessors.as_str())
            .arg("--stream")
            .arg("1")
            .status()
            .with_context(|| format!("failed to run case {}", case.dir.display()))?;
        ensure!(
            status.success(),
            "case {} failed with {status}",
            case.dir.display()
        );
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
}
