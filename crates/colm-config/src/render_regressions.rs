use crate::{parse_config_str, render_project, validate_config, SegmentMode};
use std::fs;

const SHARED: &str = r#"
api_version: colm/v1
name: demo
paths: {root: runs}
case:
  kind: unstructured
  unstructured: {mesh_file: mesh.nc}
forcing: {preset: CMFDv2, dir: met}
time:
  spinup: {mode: shared_prefix, start: 2014-01-01, end: 2014-12-31}
  run: {start: 2015-01-01, end: 2016-12-31}
  segment: yearly
execution: {target: slurm}
"#;

fn root(tag: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("colm-render-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&path);
    path
}

#[test]
fn shared_prefix_suppresses_default_application_and_clears_old_modules() {
    let root = root("modules");
    let mut loaded = parse_config_str(SHARED).unwrap();
    loaded.config.modules.cdr = Some(serde_json::json!({"enabled": true}));
    loaded.config.modules.hybrid = Some(serde_json::json!({"slot": "pft"}));
    let rendered = render_project(&loaded, Some(&root)).unwrap();
    let read = |i: usize| {
        toml::from_str::<toml::Value>(
            &fs::read_to_string(rendered.cases[i].dir.join("cdr.toml")).unwrap(),
        )
        .unwrap()
    };
    assert_eq!(
        read(0)["erw"]["application"]["rate_t_ha"].as_float(),
        Some(0.0)
    );
    assert!(read(1).get("erw").is_none());
    loaded.config.modules = Default::default();
    render_project(&loaded, Some(&root)).unwrap();
    for case in rendered.cases {
        assert!(!case.dir.join("cdr.toml").exists());
        assert!(!case.dir.join("hybrid.toml").exists());
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn rerender_preserves_user_modules_and_stops_before_writing_any_case() {
    let root = root("manual");
    let mut loaded = parse_config_str(SHARED).unwrap();
    loaded.config.modules.cdr = Some(serde_json::json!({"enabled": true}));
    let cases = render_project(&loaded, Some(&root)).unwrap().cases;
    let prefix = cases[0].dir.join("case.nml");
    let cdr = cases[1].dir.join("cdr.toml");
    let edited = fs::read_to_string(&cdr).unwrap().replace("true", "false");
    fs::write(&cdr, &edited).unwrap();
    fs::write(&prefix, "unchanged").unwrap();
    loaded.config.modules = Default::default();
    assert!(render_project(&loaded, Some(&root)).is_err());
    assert_eq!(fs::read_to_string(&cdr).unwrap(), edited);
    assert_eq!(fs::read_to_string(&prefix).unwrap(), "unchanged");
    fs::remove_file(cdr).unwrap();
    let hybrid = cases[1].dir.join("hybrid.toml");
    fs::write(&hybrid, "manual = true").unwrap();
    assert!(render_project(&loaded, Some(&root)).is_err());
    assert_eq!(fs::read_to_string(hybrid).unwrap(), "manual = true");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn shared_prefix_rejects_an_experiment_named_spinup_before_writing() {
    let root = root("collision");
    let loaded = parse_config_str(&format!("{SHARED}experiments: [{{id: spinup}}]")).unwrap();
    assert!(!validate_config(&loaded, false).ok);
    assert!(render_project(&loaded, Some(&root)).is_err());
    assert!(!root.exists());
}

#[test]
fn scheduler_preflight_and_segments_use_the_actual_case_mode() {
    for (target, ext) in [("slurm", "sbatch"), ("pbs", "pbs"), ("lsf", "lsf")] {
        for mode in ["catchment", "unstructured"] {
            let root = root(&format!("{target}-{mode}"));
            let mut loaded = parse_config_str(
                &SHARED
                    .replace("slurm", target)
                    .replace("unstructured", mode),
            )
            .unwrap();
            loaded.config.modules.hybrid = Some(serde_json::json!({"slot": "pft"}));
            let first = render_project(&loaded, Some(&root)).unwrap();
            assert!(first.cases[1].dir.join("case_2015.nml").exists());
            loaded.config.time.segment = SegmentMode::None;
            render_project(&loaded, Some(&root)).unwrap();
            for kind in ["prep", "branch_from_spinup", "run_segment"] {
                let script =
                    fs::read_to_string(root.join(format!("scripts/{kind}.{ext}"))).unwrap();
                assert!(script.contains(&format!("--{mode}")), "{script}");
                assert!(
                    script.contains("--hybrid \"$CASE_DIR/hybrid.toml\""),
                    "{script}"
                );
                if kind == "branch_from_spinup" {
                    assert!(!script.contains("case_2015.nml"));
                }
            }
            fs::remove_dir_all(root).unwrap();
        }
    }
}

#[test]
fn main_named_spinup_and_shared_prefix_have_distinct_roles_and_paths() {
    let root = root("roles");
    let loaded = parse_config_str(&SHARED.replace("name: demo", "name: spinup")).unwrap();
    let dirs = crate::case_directories(&loaded, Some(&root)).unwrap();
    assert!(!root.exists());
    let cases = render_project(&loaded, Some(&root)).unwrap().cases;
    assert!(cases[0].is_spinup_prefix);
    assert!(!cases[1].is_spinup_prefix);
    assert_eq!(dirs, [cases[0].dir.clone(), cases[1].dir.clone()]);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn spatial_hybrid_rejects_multi_rank_scheduler() {
    let root = root("ranks");
    let mut loaded = parse_config_str(SHARED).unwrap();
    loaded.config.execution.resources = Some(crate::ResourcesConfig {
        ntasks_per_node: Some(2),
        ..Default::default()
    });
    loaded.config.modules.hybrid = Some(serde_json::json!({}));
    assert!(!validate_config(&loaded, false).ok);
    assert!(render_project(&loaded, Some(&root)).is_err());
    assert!(!root.exists());
}

#[cfg(unix)]
#[test]
fn a_whole_run_branch_ignores_a_previous_year_plan_and_rejects_stale_remote_modules() {
    use std::os::unix::fs::PermissionsExt;
    let root = root("branch");
    let mut loaded = parse_config_str(SHARED).unwrap();
    render_project(&loaded, Some(&root)).unwrap();
    loaded.config.time.segment = SegmentMode::None;
    let cases = render_project(&loaded, Some(&root)).unwrap().cases;

    let restart = cases[0].dir.join("out/demo/restart/2015-001-00000");
    fs::create_dir_all(&restart).unwrap();
    fs::write(restart.join("demo_restart_2015-001-00000_lc.nc"), "x").unwrap();
    let exe = root.join("bin/colm-rs");
    fs::create_dir_all(exe.parent().unwrap()).unwrap();
    fs::write(
        &exe,
        r#"#!/bin/bash
echo "$@"
grep 'end_year = 2016' "$1/case.nml"
"#,
    )
    .unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
    let run = || {
        std::process::Command::new("bash")
            .arg(root.join("scripts/branch_from_spinup.sbatch"))
            .output()
            .unwrap()
    };
    let output = run();
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("--unstructured"));
    fs::write(cases[1].dir.join("cdr.toml"), "[cdr]\\nenabled=true").unwrap();
    let mismatch = run();
    assert!(!mismatch.status.success());
    assert!(String::from_utf8_lossy(&mismatch.stderr).contains("Module mismatch"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn export_derives_spinup_and_preserves_independent_restart_compression() {
    let root = root("export");
    let mut loaded = parse_config_str(SHARED).unwrap();
    loaded.config.time.spinup = None;
    loaded.config.time.segment = SegmentMode::None;
    loaded.config.case.output.hist_vars = vec!["rnet".into()];
    loaded.config.case.output.compress_level = Some(3);
    let dir = render_project(&loaded, Some(&root))
        .unwrap()
        .cases
        .remove(0)
        .dir;
    let history = dir.join("history.nml");
    fs::write(
        &history,
        fs::read_to_string(&history)
            .unwrap()
            .replace("DEF_hist_vars%", "def_HIST_VARS%"),
    )
    .unwrap();
    let case = dir.join("case.nml");
    fs::write(
        &case,
        fs::read_to_string(&case)
            .unwrap()
            .replace("DEF_REST_CompressLevel = 3", "DEF_REST_CompressLevel = 5"),
    )
    .unwrap();
    let re = parse_config_str(&crate::export_case(&dir).unwrap()).unwrap();
    assert_eq!(re.config.case.output.hist_vars, ["rnet"]);
    assert!(!re
        .config
        .case
        .namelist_overrides
        .keys()
        .any(|k| k.to_ascii_lowercase().contains("%spinup_")));
    render_project(&re, Some(&root)).unwrap();
    let nml = fs::read_to_string(case).unwrap();
    assert!(nml.contains("DEF_REST_CompressLevel = 5"), "{nml}");
    assert!(nml.contains("DEF_HIST_CompressLevel = 3"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn reject_unsafe_remote_and_scheduler_fields_before_writes() {
    let root = root("scheduler-invalid");
    for field in [
        "host",
        "partition",
        "account",
        "time",
        "mem",
        "exclude",
        "env",
        "directives",
        "root",
    ] {
        let mut loaded = parse_config_str(SHARED).unwrap();
        let execution = &mut loaded.config.execution;
        let res = execution.resources.get_or_insert_with(Default::default);
        let bad = "name\nsecond line".to_owned();
        match field {
            "host" => execution.host = Some("-invalid".into()),
            "partition" => res.partition = Some(bad),
            "account" => res.account = Some(bad),
            "time" => res.time = Some(bad),
            "mem" => res.mem = Some(bad),
            "exclude" => res.exclude = Some(bad),
            "env" => {
                res.env.insert("1BAD".into(), "x".into());
            }
            "directives" => res.directives = vec!["--qos=normal\nsecond line".to_owned()],
            _ => {
                execution.host = Some("cluster".into());
                loaded.config.paths.root = bad;
            }
        }
        assert!(!validate_config(&loaded, false).ok, "{field}");
        assert!(render_project(&loaded, Some(&root)).is_err(), "{field}");
        assert!(!root.exists());
    }
}

#[test]
fn scheduler_treats_paths_and_env_as_literal_data() {
    let root = root("literal");
    let mut loaded = parse_config_str(SHARED).unwrap();
    loaded.config.paths.root = "/srv/user's $data".into();
    loaded.config.execution.host = Some("user@cluster".into());
    let value = "path ' \" $HOME \\ `text`";
    let res = loaded
        .config
        .execution
        .resources
        .get_or_insert_with(Default::default);
    res.env.insert("EXAMPLE".into(), value.into());
    let rendered = render_project(&loaded, Some(&root)).unwrap();
    let prep = fs::read_to_string(root.join("scripts/prep.sbatch")).unwrap();
    assert!(
        prep.contains(r#"#SBATCH --chdir="/srv/user's $data""#),
        "{prep}"
    );
    assert!(prep.contains(r#"BIN="/srv/user's \$data/bin""#), "{prep}");
    let submit = fs::read_to_string(rendered.submit_script.unwrap()).unwrap();
    assert!(submit.contains(r#"ROOT="/srv/user's \$data""#), "{submit}");
    #[cfg(unix)]
    {
        let export = prep
            .lines()
            .find(|line| line.starts_with("export EXAMPLE="))
            .unwrap();
        let output = std::process::Command::new("bash")
            .arg("-c")
            .arg(format!("{export}\nprintf '%s' \"$EXAMPLE\""))
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout, value.as_bytes());
    }
    fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[test]
fn scheduler_finishes_after_all_experiments_with_their_own_metrics_and_one_study() {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;
    for (target, ext, dependency) in [
        ("slurm", "sbatch", "--dependency=afterok:5:7"),
        ("pbs", "pbs", "depend=afterok:5:7"),
        ("lsf", "lsf", "done(5) && done(7)"),
    ] {
        let root = root(&format!("finish-{target}"));
        let loaded = parse_config_str(&format!(
            r#"{}
evaluation: {{obs: "/data/A's $file.nc", vars: [Qle, Qh], min_coverage: 0.75, spinup_skip_years: 1}}
experiments:
  - id: a
  - id: b
    overrides: {{evaluation.vars: [Qh], evaluation.corrected: true}}
study: {{base_cases: [demo_a, demo_b]}}
"#,
            SHARED.replace(
                "target: slurm",
                &format!("target: {target}, kernel_dir: /remote/kernel, model_version: custom")
            )
        ))
        .unwrap();
        let result = render_project(&loaded, Some(&root)).unwrap();
        let run = Command::new("bash")
            .args([
                "-c",
                r#"
submit() {
  echo "$*" >> "$ROOT/submitted"
  wc -l < "$ROOT/submitted" | tr -d ' '
}
sbatch() { submit "$@"; }
qsub() { submit "$@"; }
bsub() { cat >/dev/null; echo "Job <$(submit "$@")> is submitted"; }
source "$0"
"#,
            ])
            .arg(result.submit_script.unwrap())
            .output()
            .unwrap();
        assert!(run.status.success(), "{run:?}");
        let submitted = fs::read_to_string(root.join("submitted")).unwrap();
        assert_eq!(submitted.lines().count(), 8, "{submitted}");
        assert!(
            submitted.lines().last().unwrap().contains(dependency),
            "{submitted}"
        );
        let spec: serde_json::Value =
            serde_json::from_slice(&fs::read(root.join("study.json")).unwrap()).unwrap();
        assert_eq!(spec["kernel_dir"], "/remote/kernel");
        let cli = root.join("bin/colm-cli");
        fs::create_dir_all(cli.parent().unwrap()).unwrap();
        fs::write(
            &cli,
            r#"#!/bin/bash
echo "$*" >> "$LOG"
if [ "$1" = study-create ]; then echo "$2/study 1"; fi
"#,
        )
        .unwrap();
        fs::set_permissions(cli, fs::Permissions::from_mode(0o755)).unwrap();
        let log = root.join("log");
        let run = Command::new("bash")
            .arg(root.join(format!("scripts/finish.{ext}")))
            .env("LOG", &log)
            .output()
            .unwrap();
        assert!(run.status.success(), "{run:?}");
        let log = fs::read_to_string(log).unwrap();
        let calls: Vec<_> = log.lines().collect();
        assert_eq!(calls.len(), 4, "{log}");
        assert!(calls[0].contains("demo_a --obs /data/A's $file.nc --pairs-var Qle --pairs-var Qh --min-coverage 0.75 --from 1451606400"), "{log}");
        assert!(calls[1].contains("demo_b --obs /data/A's $file.nc --corrected 1 --pairs-var Qh --min-coverage 0.75 --from 1451606400"), "{log}");
        assert_eq!(
            calls[2],
            format!(
                "study-create {0}/cases --spec {0}/study.json",
                root.display()
            )
        );
        assert!(calls[3].starts_with(&format!("study-run {}/cases/study 1 ", root.display())));
        assert!(calls[3].contains("--model-version custom"), "{log}");
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn scheduled_study_without_a_kernel_fails_before_creating_cases() {
    let root = root("study-missing-kernel");
    let loaded = parse_config_str(&format!("{SHARED}study: {{base_cases: [demo]}}")).unwrap();
    let error = render_project(&loaded, Some(&root)).unwrap_err();
    assert!(error.to_string().contains("study.kernel_dir"));
    assert!(!root.exists());
}

#[test]
fn evaluation_is_checked_before_rendering_any_case() {
    let root = root("eval-errors");
    for target in ["local", "slurm"] {
        let base = SHARED.replace("slurm", target);
        for (input, field) in [
            ("vars: [BadFlux]", "evaluation.vars"),
            ("spinup_skip_years: 2", "evaluation.spinup_skip_years"),
            ("spinup_skip_years: 9999", "evaluation.spinup_skip_years"),
        ] {
            let loaded =
                parse_config_str(&format!("{base}evaluation: {{obs: obs.nc, {input}}}")).unwrap();
            let report = validate_config(&loaded, false);
            assert!(
                report.errors.iter().any(|e| e.contains(field)),
                "{report:?}"
            );
            assert!(render_project(&loaded, Some(&root)).is_err());
            assert!(!root.exists());
        }
        let loaded = parse_config_str(&format!(
            r#"{base}
evaluation: {{obs: obs.nc, vars: [qLE], spinup_skip_years: 1}}
experiments:
  - id: good
  - id: bad
    overrides: {{evaluation.vars: [BadFlux]}}
"#
        ))
        .unwrap();
        let report = validate_config(&loaded, false);
        assert_eq!(report.errors.len(), 1, "{report:?}");
        assert!(report.errors[0].contains("bad") && report.errors[0].contains("BadFlux"));
        assert!(render_project(&loaded, Some(&root)).is_err());
        assert!(!root.exists());
    }
    let mut loaded = parse_config_str(&format!(
        "{SHARED}evaluation: {{obs: obs.nc, spinup_skip_years: 1}}"
    ))
    .unwrap();
    loaded.config.time.spinup = None;
    loaded.config.time.run.start = "2020-02-29".into();
    loaded.config.time.run.end = "2022-12-31".into();
    assert!(validate_config(&loaded, false)
        .errors
        .iter()
        .any(|e| e.contains("2021-02-29")));
}

#[test]
fn pbs_rejects_commas_in_submitted_case_directories() {
    let mut loaded = parse_config_str(&SHARED.replace("slurm", "pbs")).unwrap();
    let root = root("pbs,comma");
    assert!(render_project(&loaded, Some(&root)).is_err());
    assert!(!root.exists());
    loaded.config.paths.root = "a,b".into();
    assert!(!validate_config(&loaded, false).ok);
    loaded.config.paths.root = "runs".into();
    loaded.config.name = "demo,other".into();
    assert!(!validate_config(&loaded, false).ok);
}

#[test]
fn default_history_warns_when_inline_spinup_consumes_the_run() {
    let mut loaded = parse_config_str(SHARED).unwrap();
    loaded.config.time.segment = SegmentMode::None;
    let sp = loaded.config.time.spinup.as_mut().unwrap();
    sp.mode = crate::SpinupMode::Inline;
    sp.years = Some(2);
    sp.repeat = Some(1);
    for (freq, warn) in [(None, true), (Some("none"), false)] {
        loaded.config.case.output.hist_freq = freq.map(str::to_owned);
        let report = validate_config(&loaded, false);
        assert!(report.ok);
        assert_eq!(
            report.warnings.iter().any(|w| w.contains("no history")),
            warn
        );
    }
}

#[test]
fn exported_inline_cutoffs_keep_custom_dates_and_seconds() {
    let root = root("custom-cutoff");
    let mut loaded = parse_config_str(SHARED).unwrap();
    loaded.config.time.segment = SegmentMode::None;
    loaded.config.time.spinup = None;
    loaded.config.time.run.start = "2015-02-01".into();
    loaded.config.time.run.start_sec = Some(1800);
    let dir = render_project(&loaded, Some(&root))
        .unwrap()
        .cases
        .remove(0)
        .dir;
    let path = dir.join("case.nml");
    let original = fs::read_to_string(&path).unwrap();
    for (year, month, day, sec) in [(2016, 2, 1, 1800), (2016, 6, 15, 3600), (2015, 6, 15, 3600)] {
        let text = original
            .replace("spinup_year = 0", &format!("spinup_year = {year}"))
            .replace("spinup_month = 1", &format!("spinup_month = {month}"))
            .replace("spinup_day = 1", &format!("spinup_day = {day}"))
            .replace("spinup_sec = 0", &format!("spinup_sec = {sec}"))
            .replace("spinup_repeat = 0", "spinup_repeat = 2");
        fs::write(&path, &text).unwrap();
        let re = parse_config_str(&crate::export_case(&dir).unwrap()).unwrap();
        if month == 2 {
            assert!(!re
                .config
                .case
                .namelist_overrides
                .keys()
                .any(|k| k.to_ascii_lowercase().contains("%spinup_")));
        }
        render_project(&re, Some(&root)).unwrap();
        let after = fs::read_to_string(&path).unwrap();
        for line in text.lines().filter(|l| l.contains("%spinup_")) {
            assert!(after.contains(line), "{line}\n{after}");
        }
    }
    let leap_start = original
        .replace("start_year = 2015", "start_year = 2016")
        .replace("start_day = 1", "start_day = 29")
        .replace("end_year = 2016", "end_year = 2018")
        .replace("spinup_year = 0", "spinup_year = 2017");
    let implicit: Vec<_> = leap_start
        .lines()
        .filter(|l| !l.contains("%spinup_") || l.contains("%spinup_year"))
        .collect();
    fs::write(&path, implicit.join("\n")).unwrap();
    let re = parse_config_str(&crate::export_case(&dir).unwrap()).unwrap();
    render_project(&re, Some(&root)).unwrap();
    let after = fs::read_to_string(&path).unwrap();
    for field in [
        "year = 2017",
        "month = 1",
        "day = 1",
        "sec = 0",
        "repeat = 1",
    ] {
        assert!(after.contains(&format!("%spinup_{field}\n")), "{after}");
    }
    fs::remove_dir_all(root).unwrap();
}
