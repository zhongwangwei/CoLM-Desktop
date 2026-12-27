use std::path::PathBuf;

use crate::{
    export_case, init_template, load_config, parse_config_str, render_cdr_toml, render_project,
    validate_config, CaseKind,
};

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("colm-config-test-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn all_four_init_templates_parse_and_validate_cleanly() {
    for kind in [
        CaseKind::LatLon,
        CaseKind::SinglePoint,
        CaseKind::Unstructured,
        CaseKind::Catchment,
    ] {
        let yaml = init_template(kind);
        assert!(
            yaml.contains("[范例 A] kind: latlon"),
            "missing latlon example in {kind:?}"
        );
        assert!(
            yaml.contains("[范例 B] kind: single_point"),
            "missing single_point example in {kind:?}"
        );
        assert!(
            yaml.contains("[范例 C] kind: unstructured"),
            "missing unstructured example in {kind:?}"
        );
        assert!(
            yaml.contains("[范例 D] kind: catchment"),
            "missing catchment example in {kind:?}"
        );
        let loaded =
            parse_config_str(&yaml).unwrap_or_else(|e| panic!("{kind:?} failed parse: {e:#}"));
        let report = validate_config(&loaded, false);
        assert!(
            report.ok,
            "{kind:?} template failed validation: {:?}",
            report.errors
        );
    }
}

#[test]
fn strict_kind_mismatch_is_rejected() {
    let yaml = r#"
api_version: colm/v1
name: mismatch_demo
paths: { root: /tmp/demo }
case:
  kind: latlon
  latlon:
    domain: { south: 15.0, north: 55.0, west: 70.0, east: 140.0 }
    resolution: { dlon: 0.1, dlat: 0.1 }
  catchment:
    mesh_file: /tmp/basin.nc
forcing:
  preset: CMFDv2
  dir: /tmp/cmfd
time:
  run: { start: 2016-01-01, end: 2016-12-31 }
"#;
    let loaded = parse_config_str(yaml).unwrap();
    let report = validate_config(&loaded, false);
    assert!(!report.ok);
    assert!(
        report
            .errors
            .iter()
            .any(|e| e.contains("case.catchment must not be set")),
        "{:?}",
        report.errors
    );
}

#[test]
fn extends_inheritance_merges_and_detects_cycles() {
    let root = temp_dir("extends");
    let base = root.join("base.yaml");
    let child = root.join("child.yaml");
    std::fs::write(
        &base,
        r#"
api_version: colm/v1
name: base_case
paths:
  root: /tmp/base
  rawdata: /shr03/CoLMrawdata
  runtime: /shr03/CoLMruntime
case:
  kind: latlon
  latlon:
    domain: { south: 15.0, north: 55.0, west: 70.0, east: 140.0 }
    resolution: { dlon: 0.1, dlat: 0.1 }
forcing:
  preset: CMFDv2
  dir: /shr03/CoLM_Forcing/CMFDv2
time:
  run: { start: 2016-01-01, end: 2016-12-31 }
"#,
    )
    .unwrap();
    std::fs::write(
        &child,
        r#"
extends: base.yaml
name: child_case
time:
  run: { start: 2018-01-01, end: 2019-12-31 }
"#,
    )
    .unwrap();
    let loaded = load_config(&child).unwrap();
    assert_eq!(loaded.config.name, "child_case");
    assert_eq!(loaded.config.time.run.start, "2018-01-01");
    assert_eq!(
        loaded.config.paths.rawdata.as_deref(),
        Some("/shr03/CoLMrawdata")
    );
    assert!(validate_config(&loaded, false).ok);

    // Cycle detection.
    let cyc_a = root.join("cyc_a.yaml");
    let cyc_b = root.join("cyc_b.yaml");
    std::fs::write(&cyc_a, "extends: cyc_b.yaml\nname: a\n").unwrap();
    std::fs::write(&cyc_b, "extends: cyc_a.yaml\nname: b\n").unwrap();
    let err = load_config(&cyc_a).unwrap_err();
    assert!(format!("{err:#}").contains("cyclic"), "{err:#}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn renders_shared_spinup_branched_erw_experiments_and_slurm_chain() {
    let root = temp_dir("erw-render");
    let yaml = r#"
api_version: colm/v1
name: china_erw_0p1deg
paths:
  root: /tmp/erw_run
  rawdata: /shr03/CoLMrawdata
  runtime: /shr03/CoLMruntime
case:
  kind: latlon
  latlon:
    domain: { south: 15.0, north: 55.0, west: 70.0, east: 140.0 }
    resolution: { dlon: 0.1, dlat: 0.1 }
    blocks: { nx: 36, ny: 18 }
  land_cover: igbp
  subgrid: pft
  land_cover_year: 2020
  physics:
    bgc: { enabled: true, nitrif: true, fert: false, cn_init: /shr03/CoLMruntime/cnsteadystate.nc }
    riverlake: { enabled: true, regional: true, file: /shr03/CoLMruntime/unitcatchment/grid_routing_data_06min.nc }
forcing:
  preset: CMFDv2
  dir: /shr03/CoLM_Forcing/CMFDv2/Data_forcing_03hr_010deg
  regional: true
time:
  greenwich: true
  timestep_s: 1800
  spinup: { mode: shared_prefix, start: 2014-01-01, end: 2015-12-31 }
  run: { start: 2016-01-01, end: 2017-12-31 }
  segment: yearly
modules:
  cdr:
    enabled: true
    pathways: [erw]
    erw:
      feedstock: { preset: Blue_Ridge_2_CaCO3, p80_um: 100.0, n_bins: 8 }
      application: { mode: annual, rate_t_ha: 0.0, tillage_depth_m: 0.15, apply_day_of_year: 120, cropland_only: true }
experiments:
  - id: erw
    overrides:
      modules.cdr.erw.application.rate_t_ha: 50.0
  - id: ctrl
    overrides: {}
execution:
  target: slurm
  host: land
  resources:
    partition: h3c
    nodes: 2
    ntasks_per_node: 1
    cpus_per_task: 128
    mem: 100G
    time: 3-00:00:00
"#;
    let loaded = parse_config_str(yaml).unwrap();
    let report = validate_config(&loaded, false);
    assert!(report.ok, "{:?}", report.errors);

    let res = render_project(&loaded, Some(&root)).unwrap();
    assert_eq!(res.cases.len(), 3); // spinup + erw + ctrl
    assert!(root
        .join("cases/china_erw_0p1deg_spinup/case_2014.nml")
        .is_file());
    assert!(root
        .join("cases/china_erw_0p1deg_spinup/case_2015.nml")
        .is_file());
    assert!(root
        .join("cases/china_erw_0p1deg_erw/case_2016.nml")
        .is_file());
    assert!(root
        .join("cases/china_erw_0p1deg_erw/case_2017.nml")
        .is_file());
    assert!(root
        .join("cases/china_erw_0p1deg_erw/forcing.nml")
        .is_file());

    let erw_cdr =
        std::fs::read_to_string(root.join("cases/china_erw_0p1deg_erw/cdr.toml")).unwrap();
    let ctrl_cdr =
        std::fs::read_to_string(root.join("cases/china_erw_0p1deg_ctrl/cdr.toml")).unwrap();
    assert!(erw_cdr.contains("rate_t_ha = 50.0"), "{erw_cdr}");
    assert!(ctrl_cdr.contains("rate_t_ha = 0.0"), "{ctrl_cdr}");

    let submit = std::fs::read_to_string(res.submit_script.unwrap()).unwrap();
    assert!(submit.contains("prep.sbatch"), "{submit}");
    assert!(submit.contains("branch_from_spinup.sbatch"), "{submit}");
    assert!(submit.contains("erw_y2016"), "{submit}");
    assert!(submit.contains("ctrl_y2016"), "{submit}");

    let seg = std::fs::read_to_string(root.join("scripts/run_segment.sbatch")).unwrap();
    assert!(seg.contains("HDF5_USE_FILE_LOCKING=\"FALSE\""), "{seg}");
    assert!(seg.contains("#SBATCH --nodes=2"), "{seg}");
    assert!(seg.contains("#SBATCH --partition=h3c"), "{seg}");
    assert!(
        seg.contains("mkdir -p \"$OUT/restart/${NEXT_YEAR}-001-00000\""),
        "{seg}"
    );

    // Export round-trip check.
    let exported = export_case(&root.join("cases/china_erw_0p1deg_erw")).unwrap();
    let re_loaded = parse_config_str(&exported).unwrap();
    assert!(validate_config(&re_loaded, false).ok);
    assert_eq!(re_loaded.config.case.kind, CaseKind::LatLon);
    assert_eq!(re_loaded.config.name, "china_erw_0p1deg");

    // Verify cdr TOML helper directly.
    let toml_text = render_cdr_toml(&loaded.config.modules.cdr.clone().unwrap()).unwrap();
    let parsed: toml::Value = toml::from_str(&toml_text).unwrap();
    assert_eq!(parsed["cdr"]["enabled"].as_bool(), Some(true));

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn custom_forcing_renders_valid_namelist() {
    let yaml = r#"
api_version: colm/v1
name: custom_forc_demo
paths: { root: /tmp/custom_forc }
case:
  kind: latlon
  latlon:
    domain: { south: 20.0, north: 40.0, west: 100.0, east: 120.0 }
    resolution: { dlon: 0.25, dlat: 0.25 }
forcing:
  custom:
    dataset: MY_DATA
    dir: /tmp/my_forcing
    startyr: 2015
    endyr: 2016
    dtime: [10800, 10800]
    offset: [0, 0]
    fprefix: ['Temp/t_', 'Prec/p_']
    vname: ['temp', 'prec']
    timelog: ['instant', 'backward']
    tintalgo: ['linear', 'uniform']
time:
  run: { start: 2015-01-01, end: 2016-12-31 }
"#;
    let loaded = parse_config_str(yaml).unwrap();
    let report = validate_config(&loaded, false);
    assert!(report.ok, "{:?}", report.errors);
    let nml = crate::render_forcing_nml(&loaded.config).unwrap().unwrap();
    let doc = colm_namelist::parse(&nml).unwrap();
    assert!(doc.get("DEF_forcing%dataset").is_some());
    assert!(nml.contains("DEF_forcing%fprefix(1) = 'Temp/t_'"), "{nml}");
    assert!(nml.contains("DEF_forcing%fprefix(2) = 'Prec/p_'"), "{nml}");
}

#[test]
fn pbs_and_lsf_submit_scripts_emit_scheduler_dependencies() {
    for (target, expected_cmd, expected_ext) in [
        ("pbs", "qsub -W depend=afterok:", "prep.pbs"),
        ("lsf", "bsub -w \"done(", "prep.lsf"),
    ] {
        let root = temp_dir(&format!("sched-{target}"));
        let yaml = format!(
            r#"
api_version: colm/v1
name: sched_demo
paths: {{ root: /tmp/sched_demo }}
case:
  kind: latlon
  latlon:
    domain: {{ south: 20.0, north: 40.0, west: 100.0, east: 120.0 }}
    resolution: {{ dlon: 0.25, dlat: 0.25 }}
forcing:
  preset: CMFDv2
  dir: /tmp/cmfd
time:
  spinup: {{ mode: shared_prefix, start: 2014-01-01, end: 2014-12-31 }}
  run: {{ start: 2015-01-01, end: 2015-12-31 }}
  segment: yearly
execution:
  target: {target}
  resources: {{ partition: batch, nodes: 1, cpus_per_task: 32, time: 12:00:00 }}
"#
        );
        let loaded = parse_config_str(&yaml).unwrap();
        assert!(validate_config(&loaded, false).ok);
        let res = render_project(&loaded, Some(&root)).unwrap();
        let submit = std::fs::read_to_string(res.submit_script.unwrap()).unwrap();
        assert!(submit.contains(expected_cmd), "{target}: {submit}");
        assert!(submit.contains(expected_ext), "{target}: {submit}");
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[test]
fn runoff_scheme_defaults_to_topmodel_and_round_trips() {
    let root = temp_dir("runoff-default");
    let yaml_default = r#"
api_version: colm/v1
name: runoff_default
paths: { root: /tmp/runoff_default }
case:
  kind: latlon
  latlon:
    domain: { south: 20.0, north: 40.0, west: 100.0, east: 120.0 }
    resolution: { dlon: 0.25, dlat: 0.25 }
forcing:
  preset: CMFDv2
  dir: /tmp/cmfd
time:
  run: { start: 2015-01-01, end: 2015-12-31 }
"#;
    let loaded = parse_config_str(yaml_default).unwrap();
    assert!(validate_config(&loaded, false).ok);
    let nml = crate::render_case_nml(
        &loaded.config,
        &root,
        "2015-01-01",
        "2015-12-31",
        false,
        false,
    )
    .unwrap();
    assert!(nml.contains("DEF_Runoff_SCHEME = 0"), "{nml}");
    assert!(nml.contains("DEF_TOPMOD_method = 0"), "{nml}");

    let yaml_vic = r#"
api_version: colm/v1
name: runoff_vic
paths: { root: /tmp/runoff_vic }
case:
  kind: latlon
  latlon:
    domain: { south: 20.0, north: 40.0, west: 100.0, east: 120.0 }
    resolution: { dlon: 0.25, dlat: 0.25 }
  physics:
    runoff_scheme: 1
forcing:
  preset: CMFDv2
  dir: /tmp/cmfd
time:
  run: { start: 2015-01-01, end: 2015-12-31 }
"#;
    let vic = parse_config_str(yaml_vic).unwrap();
    assert!(validate_config(&vic, false).ok);
    let vic_nml =
        crate::render_case_nml(&vic.config, &root, "2015-01-01", "2015-12-31", false, false)
            .unwrap();
    assert!(vic_nml.contains("DEF_Runoff_SCHEME = 1"), "{vic_nml}");
    assert!(!vic_nml.contains("DEF_TOPMOD_method"), "{vic_nml}");

    let yaml_bad = yaml_vic.replace("runoff_scheme: 1", "runoff_scheme: 4");
    let bad = parse_config_str(&yaml_bad).unwrap();
    assert!(!validate_config(&bad, false).ok);

    // Export round-trip check with explicit runoff_scheme = 0 and topmodel_method = 2.
    let yaml_rt = yaml_vic.replace(
        "runoff_scheme: 1",
        "runoff_scheme: 0\n    topmodel_method: 2",
    );
    let rt = parse_config_str(&yaml_rt).unwrap();
    let res = render_project(&rt, Some(&root)).unwrap();
    let exported = export_case(&res.cases[0].dir).unwrap();
    let re = parse_config_str(&exported).unwrap();
    assert_eq!(re.config.case.physics.runoff_scheme, Some(0));
    assert_eq!(re.config.case.physics.topmodel_method, Some(2));

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn relative_paths_root_resolves_against_yaml_directory() {
    let root = temp_dir("rel-root");
    let cfg_dir = root.join("project");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    let yaml_path = cfg_dir.join("colm.yaml");
    std::fs::write(
        &yaml_path,
        r#"
api_version: colm/v1
name: rel_demo
paths: { root: ./out_run }
case:
  kind: single_point
  single_point: { lon: 11.3, lat: 47.1 }
time:
  run: { start: 2015-01-01, end: 2015-12-31 }
"#,
    )
    .unwrap();
    let loaded = load_config(&yaml_path).unwrap();
    let res = render_project(&loaded, None).unwrap();
    assert_eq!(res.root, cfg_dir.join("./out_run"));
    assert!(cfg_dir.join("out_run/cases/rel_demo/case.nml").is_file());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn shared_prefix_zeroes_spinup_cdr_and_uses_dynamic_cdr_detection() {
    let root = temp_dir("spinup-cdr-zero");
    let yaml = r#"
api_version: colm/v1
name: erw_zero_spin
paths: { root: /tmp/erw_zero_spin }
case:
  kind: latlon
  latlon:
    domain: { south: 20.0, north: 40.0, west: 100.0, east: 120.0 }
    resolution: { dlon: 0.5, dlat: 0.5 }
forcing:
  preset: CMFDv2
  dir: /tmp/cmfd
time:
  spinup: { mode: shared_prefix, start: 2014-01-01, end: 2014-12-31 }
  run: { start: 2015-01-01, end: 2015-12-31 }
  segment: yearly
modules:
  cdr:
    enabled: true
    pathways: [erw]
    erw:
      feedstock: { preset: Blue_Ridge_2_CaCO3, p80_um: 100.0, n_bins: 8 }
      application:
        mode: schedule
        rate_t_ha: 50.0
        application_map_file: /tmp/rate_map.nc
        schedule: [[120, 50.0]]
        years: [2015]
experiments:
  - id: erw
    overrides: {}
  - id: ctrl
    overrides:
      modules.cdr.erw.application.rate_t_ha: 0.0
execution:
  target: slurm
"#;
    let loaded = parse_config_str(yaml).unwrap();
    let res = render_project(&loaded, Some(&root)).unwrap();
    let spin_cdr =
        std::fs::read_to_string(root.join("cases/erw_zero_spin_spinup/cdr.toml")).unwrap();
    let parsed: toml::Value = toml::from_str(&spin_cdr).unwrap();
    let app = &parsed["erw"]["application"];
    assert_eq!(app["rate_t_ha"].as_float(), Some(0.0));
    assert_eq!(app["mode"].as_str(), Some("annual"));
    assert!(app.get("application_map_file").is_none());
    assert!(app.get("schedule").is_none());
    assert!(app.get("years").is_none());

    // Experiment-only CDR: scripts still check cdr.toml dynamically.
    let yaml_exp_only = r#"
api_version: colm/v1
name: exp_only_cdr
paths: { root: /tmp/exp_only_cdr }
case:
  kind: latlon
  latlon:
    domain: { south: 20.0, north: 40.0, west: 100.0, east: 120.0 }
    resolution: { dlon: 0.5, dlat: 0.5 }
forcing:
  preset: CMFDv2
  dir: /tmp/cmfd
time:
  run: { start: 2015-01-01, end: 2015-12-31 }
  segment: none
experiments:
  - id: erw
    overrides:
      modules.cdr:
        enabled: true
        pathways: [erw]
  - id: ctrl
    overrides: {}
execution:
  target: slurm
"#;
    let loaded2 = parse_config_str(yaml_exp_only).unwrap();
    let root2 = root.join("exp_only");
    let _res2 = render_project(&loaded2, Some(&root2)).unwrap();
    let prep = std::fs::read_to_string(root2.join("scripts/prep.sbatch")).unwrap();
    let seg = std::fs::read_to_string(root2.join("scripts/run_segment.sbatch")).unwrap();
    let submit = std::fs::read_to_string(root2.join("scripts/submit_all.sh")).unwrap();
    assert!(prep.contains("exp_only_cdr_erw"), "{prep}");
    assert!(prep.contains("exp_only_cdr_ctrl"), "{prep}");
    assert!(prep.contains("[ -f \"$CASE_DIR/cdr.toml\" ]"), "{prep}");
    assert!(seg.contains("[ -f \"$CASE_DIR/cdr.toml\" ]"), "{seg}");
    assert!(submit.contains("\"all\""), "{submit}");
    assert_eq!(res.cases.len(), 3);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn pbs_lsf_scripts_do_not_use_srun_and_support_segment_none() {
    let root = temp_dir("pbs-lsf-runtime");
    for (target, expected_env, ext) in [
        ("pbs", "NCPUS:-${PBS_NP:-32}", "pbs"),
        ("lsf", "LSB_DJOB_NUMPROC:-32", "lsf"),
    ] {
        let yaml = format!(
            r#"
api_version: colm/v1
name: sched_rt
paths: {{ root: /tmp/sched_rt }}
case:
  kind: latlon
  latlon:
    domain: {{ south: 20.0, north: 40.0, west: 100.0, east: 120.0 }}
    resolution: {{ dlon: 0.25, dlat: 0.25 }}
forcing:
  preset: CMFDv2
  dir: /tmp/cmfd
time:
  run: {{ start: 2015-01-01, end: 2016-12-31 }}
  segment: none
execution:
  target: {target}
  resources: {{ partition: batch, nodes: 1, cpus_per_task: 32, time: 12:00:00 }}
"#
        );
        let sub = root.join(target);
        let loaded = parse_config_str(&yaml).unwrap();
        let res = render_project(&loaded, Some(&sub)).unwrap();
        let seg = std::fs::read_to_string(sub.join(format!("scripts/run_segment.{ext}"))).unwrap();
        let submit = std::fs::read_to_string(res.submit_script.unwrap()).unwrap();
        assert!(!seg.contains("srun "), "{target}: {seg}");
        assert!(seg.contains("CASE_DIR=\"${1:-${CASE_DIR:-}}\""), "{seg}");
        assert!(seg.contains("YEAR=\"${2:-${YEAR:-}}\""), "{seg}");
        assert!(seg.contains(expected_env), "{seg}");
        assert!(submit.contains("all"), "{submit}");
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn single_point_met_file_renders_forcing_nml_and_round_trips_meta() {
    let root = temp_dir("sp-met-file");
    let yaml = r#"
api_version: colm/v1
name: sp_demo
paths: { root: /tmp/sp_demo }
case:
  kind: single_point
  single_point:
    site_file: /tmp/AT-Neu_Sitedata.nc
    met_file: /tmp/Forcing/AT-Neu_Met.nc
  land_cover: usgs
  subgrid: lct
  physics:
    crop: true
time:
  run: { start: 2002-01-01, end: 2003-12-31 }
execution:
  engine: fortran
  target: slurm
"#;
    let loaded = parse_config_str(yaml).unwrap();
    let res = render_project(&loaded, Some(&root)).unwrap();
    let case_dir = &res.cases[0].dir;
    let case_nml = std::fs::read_to_string(case_dir.join("case.nml")).unwrap();
    let forcing_nml = std::fs::read_to_string(case_dir.join("forcing.nml")).unwrap();
    let meta: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(case_dir.join(".colm-desktop.json")).unwrap(),
    )
    .unwrap();
    let prep = std::fs::read_to_string(root.join("scripts/prep.sbatch")).unwrap();

    assert!(case_nml.contains("DEF_forcing_namelist"), "{case_nml}");
    assert!(forcing_nml.contains("DEF_forcing%dataset          = 'POINT'"));
    assert!(forcing_nml.contains("DEF_forcing%fprefix(1)       = 'AT-Neu_Met.nc'"));
    assert_eq!(meta["mode"].as_str(), Some("usgs"));
    assert_eq!(meta["engine"].as_str(), Some("fortran"));
    assert_eq!(meta["crop"].as_bool(), Some(true));
    assert!(!prep.contains("--grid-kind single_point"), "{prep}");
    assert!(prep.contains("--crop"), "{prep}");

    let exported = export_case(case_dir).unwrap();
    let re = parse_config_str(&exported).unwrap();
    assert_eq!(re.config.case.land_cover, crate::LandCoverKind::Usgs);
    assert_eq!(
        re.config
            .case
            .single_point
            .as_ref()
            .and_then(|s| s.met_file.as_deref()),
        Some("/tmp/Forcing/AT-Neu_Met.nc")
    );
    assert!(re.config.forcing.is_none());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn export_preserves_standalone_root_and_forcing_overrides() {
    let root = temp_dir("export-overrides");
    let case_dir = root.join("standalone_case");
    std::fs::create_dir_all(&case_dir).unwrap();
    let yaml = r#"
api_version: colm/v1
name: forc_ovr
paths: { root: /tmp/forc_ovr }
case:
  kind: latlon
  latlon:
    domain: { south: 20.0, north: 40.0, west: 100.0, east: 120.0 }
    resolution: { dlon: 0.25, dlat: 0.25 }
  land_cover: usgs
forcing:
  preset: CMFDv2
  dir: /tmp/cmfd
  overrides:
    DEF_forcing%startyr: 1995
time:
  run: { start: 2015-01-01, end: 2015-12-31 }
"#;
    let loaded = parse_config_str(yaml).unwrap();
    let rendered = render_project(&loaded, Some(&root)).unwrap();
    // Copy rendered files into standalone directory outside `cases/`.
    for f in &rendered.cases[0].files {
        let name = f.file_name().unwrap();
        std::fs::copy(f, case_dir.join(name)).unwrap();
    }
    let exported = export_case(&case_dir).unwrap();
    let re = parse_config_str(&exported).unwrap();
    assert_eq!(re.config.paths.root, case_dir.to_string_lossy());
    assert_eq!(re.config.case.land_cover, crate::LandCoverKind::Usgs);
    let ovr = &re.config.forcing.as_ref().unwrap().overrides;
    assert_eq!(
        ovr.get("DEF_forcing%startyr").and_then(|v| v.as_i64()),
        Some(1995)
    );
    let _ = std::fs::remove_dir_all(&root);
}
