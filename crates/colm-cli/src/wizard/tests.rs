use super::*;
use colm_config::{render_project, validate_config, CaseKind, ExecutionTarget, SpinupMode};
use std::fs;
use std::io::Cursor;
use std::path::PathBuf;

const SITE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../examples/Sitedata/CN-Cng_2008-2009_FLUXNET2015_site.nc"
);
const MET: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../examples/Forcing/CN-Cng_2008-2009_FLUXNET2015_Met.nc"
);

fn directory(tag: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("colm-wizard-{tag}-{}", std::process::id()));
    fs::create_dir(&path).unwrap();
    path
}

fn answer(lines: &[&str], init: bool) -> (Action, String) {
    let mut out = Vec::new();
    let action = session(&mut Cursor::new(lines.join("\n") + "\n"), &mut out, init).unwrap();
    (action, String::from_utf8(out).unwrap())
}

#[test]
fn back_rebuilds_dependent_choices_and_invalid_values_retry_without_overwriting() {
    let dir = directory("point");
    let old = dir.join("old.yaml");
    fs::write(&old, "keep me").unwrap();
    let yaml = dir.join("new config.yaml");
    let path = yaml.to_str().unwrap();
    let (action, log) = answer(
        &[
            "9",
            "1",
            "2",
            "back",
            "1",
            "../bad",
            "demo",
            SITE,
            "",
            "",
            dir.to_str().unwrap(),
            "",
            "",
            MET,
            "2023-02-29",
            "2008-07-02",
            "2008-02-01",
            "2009-12-31",
            "0",
            "1800",
            "",
            "2",
            "2",
            "1",
            "3",
            "",
            "no_such_var",
            "Rnet，fsena",
            "",
            "",
            "",
            old.to_str().unwrap(),
            path,
            "2",
        ],
        false,
    );
    assert!(
        matches!(action, Action::Cli(args) if args == ["config","run",path,"--dry-run"]),
        "{log}"
    );
    assert_eq!(fs::read_to_string(old).unwrap(), "keep me");
    assert!(log.contains("已存在") && log.contains("未知的输出开关") && log.contains("请重新填写"));
    let loaded = load_config(&yaml).unwrap();
    let cfg = &loaded.config;
    assert_eq!(cfg.case.kind, CaseKind::SinglePoint);
    assert!(cfg.case.latlon.is_none() && cfg.forcing.as_ref().unwrap().preset.is_none());
    let point = cfg.case.single_point.as_ref().unwrap();
    assert_ne!(point.site_file.as_deref(), Some(SITE));
    assert_eq!(point.landtype, Some(10));
    assert!(validate_config(&loaded, true).ok);
    assert_eq!(cfg.time.spinup.as_ref().unwrap().repeat, Some(3));
    assert_eq!(cfg.case.output.hist_vars, ["rnet", "fsena"]);
    let case = render_project(&loaded, None).unwrap().cases.remove(0);
    assert!(fs::read_to_string(case.dir.join("forcing.nml"))
        .unwrap()
        .contains("'POINT'"));
    let text = fs::read_to_string(case.dir.join("case.nml")).unwrap();
    assert!(
        text.contains("spinup_repeat = 3")
            && text.contains("spinup_month = 7")
            && text.contains("spinup_day = 2")
    );
    assert!(
        text.contains("SITE_lon_location = 123.509") && text.contains("SITE_lat_location = 44.59")
    );
    assert!(text.contains("USE_SITE_landtype = .true."));
    assert_eq!(cfg.time.greenwich, Some(false));
    assert!(log.contains("预热已覆盖整个模拟时段"));
    assert!(case.dir.join("history.nml").is_file());
    assert!(setup::save(path, cfg).is_err());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn spatial_inputs_render_with_scheduler_and_shared_spinup() {
    let dir = directory("spatial");
    let root = dir.to_str().unwrap();
    // The runner's temp directory can include spaces or a DOS short name like RUNNER~1.
    let scheduler_root = if cfg!(windows) {
        r"C:\runs"
    } else {
        "/srv/runs"
    };
    for (choice, kind) in [
        ("2", CaseKind::LatLon),
        ("3", CaseKind::Unstructured),
        ("4", CaseKind::Catchment),
    ] {
        let yaml = dir.join(format!("{}.yaml", kind.as_str()));
        let mut answers = vec![choice, kind.as_str()];
        if kind == CaseKind::LatLon {
            answers.extend(["-10", "10", "-20", "20", "NaN", "0.5", "0.5"]);
        } else {
            answers.extend(["mesh.nc", "1"]);
        }
        answers.extend([
            "3",
            "1",
            "2",
            scheduler_root,
            root,
            root,
            "1",
            "",
            root,
            "2016-01-01",
            "2016-12-31",
            "",
            "3",
            "2015-01-01",
            "3",
            "",
            "3",
            "unsafe&bin",
            "",
            "unsafe:queue",
            "batch",
            "4",
            yaml.to_str().unwrap(),
            "1",
        ]);
        let (action, log) = answer(&answers, true);
        assert!(matches!(action, Action::Done) && yaml.is_file(), "{log}");
        assert!(
            log.contains("调度路径不能包含") && log.contains("请检查队列名称"),
            "{log}"
        );
        let loaded = load_config(&yaml).unwrap();
        assert!(validate_config(&loaded, false).ok);
        let cfg = &loaded.config;
        assert_eq!(cfg.case.kind, kind);
        assert!(cfg.case.physics.bgc.as_ref().unwrap().enabled);
        assert_eq!(cfg.execution.target, ExecutionTarget::Slurm);
        assert_eq!(cfg.paths.root, scheduler_root);
        assert_eq!(
            cfg.time.spinup.as_ref().unwrap().mode,
            SpinupMode::SharedPrefix
        );
        let rendered = render_project(&loaded, Some(&dir)).unwrap();
        assert_eq!(rendered.cases.len(), 2);
        assert!(rendered.submit_script.unwrap().is_file());
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn edit_from_review_and_open_saved_yaml() {
    let root = directory("edit");
    let yaml = root.join("colm.yaml");
    let path = yaml.to_str().unwrap();
    let (action, log) = answer(
        &[
            "1",
            "case",
            SITE,
            "",
            "",
            "",
            "",
            "",
            MET,
            "2008-01-01",
            "2008-01-02",
            "",
            "",
            "",
            "",
            "",
            "",
            "",
            "",
            path,
            "4",
            "7",
            "2",
            "rnet",
            "1",
            "2",
            "kernels/default",
            path,
            "",
        ],
        true,
    );
    assert!(matches!(action, Action::Done) && yaml.is_file(), "{log}");
    let cfg = load_config(&yaml).unwrap().config;
    assert_eq!(cfg.case.output.hist_freq.as_deref(), Some("daily"));
    assert_eq!(cfg.execution.engine.as_str(), "fortran");
    assert!(!root.join("cases").exists());
    let (action, _) = answer(&["2", root.to_str().unwrap(), "2"], false);
    assert!(matches!(action, Action::Cli(args) if args == ["config", "validate", path]));
    let (action, _) = answer(&["4", path, "3", ""], false);
    assert!(matches!(action, Action::Done));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn cancellation_and_noninteractive_entry_points_are_safe() {
    let root = directory("quit");
    let yaml = root.join("colm.yaml");
    let mut answers = vec![
        "",
        "demo",
        SITE,
        "",
        "",
        "",
        "",
        "",
        MET,
        "2008-01-01",
        "2008-01-02",
        "",
        "",
        "",
        "",
        "",
        "",
        "",
        "",
        yaml.to_str().unwrap(),
    ];
    for tail in [vec![], vec!["q"], vec!["3", "1"]] {
        answers.truncate(20);
        answers.extend(tail);
        assert!(matches!(answer(&answers, true).0, Action::Done));
        assert!(!yaml.exists());
        assert!(!root.join("colm.yaml.inputs").exists());
    }
    for lines in [vec!["0"], vec!["1", "back", "q"], vec!["3", "2", "quit"]] {
        assert!(matches!(answer(&lines, false).0, Action::Done));
    }
    assert!(!requested(&["config".into(), "init".into()]));
    assert!(!requested(&["--help".into()]));
    assert!(requested(&["init".into()]));
    assert!(requested(&["wizard".into()]));
    fs::remove_dir_all(root).unwrap();
}
