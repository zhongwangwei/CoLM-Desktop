use super::*;
use crate::registry::digest;
use std::fs;
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "colm-model-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn registry(&self) -> Registry {
        Registry::open(self.0.join("registry")).unwrap()
    }
    fn case(&self) -> PathBuf {
        let path = self.0.join("case");
        fs::create_dir(&path).unwrap();
        fs::write(path.join("case.nml"), "&nl_colm\n DEF_CASE_NAME = 'test'\n SITE_landtype = 7\n DEF_TUNING_CSOILC = 0.008\n DEF_dir_output = 'out'\n SITE_fsitedata = 'site.nc'\n UNKNOWN_LEGACY = 42\n/\n").unwrap();
        fs::write(path.join("site.nc"), b"fixture dataset").unwrap();
        path
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn code() -> CodeRef {
    CodeRef {
        kind: CodeKind::Official,
        workspace: None,
        commit: None,
        source_sha256: "a".repeat(64),
    }
}
fn draft(parent: VersionRef) -> ModelDraft {
    ModelDraft {
        code_editable: None,
        id: "experiment".into(),
        name: "Experiment".into(),
        note: "Evaluate coefficient sensitivity".into(),
        parent,
        code: code(),
        overlay: Overlay::default(),
        applicability: Applicability::default(),
        generation: 0,
        derived_from: None,
        created_unix: 0,
    }
}

fn case_with(tmp: &Temp, name: &str, extra: &str) -> PathBuf {
    let path = tmp.0.join(name);
    fs::create_dir(&path).unwrap();
    fs::write(
        path.join("case.nml"),
        format!("&nl_colm\n DEF_CASE_NAME = '{name}'\n SITE_fsitedata = 'site.nc'\n{extra}/\n"),
    )
    .unwrap();
    fs::write(path.join("site.nc"), b"fixture dataset").unwrap();
    path
}

#[test]
fn official_read_only_optimistic_save_and_immutable_freeze() {
    let tmp = Temp::new();
    let reg = tmp.registry();
    let official = reg.install_official(code()).unwrap();
    assert_eq!(
        reg.install_official(code()).unwrap().version,
        official.version
    );
    let mut invalid = draft(official.version.clone());
    invalid.id = "official".into();
    assert!(reg.create_draft(invalid).is_err());
    let mut d = reg.create_draft(draft(official.version)).unwrap();
    let stale = d.clone();
    d.overlay
        .physics
        .insert("DEF_TUNING_CSOILC".into(), "0.006".into());
    let d = reg.save_draft(d, 1).unwrap();
    assert_eq!(d.generation, 2);
    assert!(reg.save_draft(stale, 1).is_err());
    let first = reg.freeze(&d.id, &tmp.0).unwrap();
    assert_eq!(first.version, reg.freeze(&d.id, &tmp.0).unwrap().version);
    let mut changed = d;
    changed
        .overlay
        .physics
        .insert("DEF_TUNING_CSOILC".into(), "0.007".into());
    reg.save_draft(changed, 2).unwrap();
    let second = reg.freeze("experiment", &tmp.0).unwrap();
    assert_eq!(second.version.revision, 2);
    assert_eq!(
        reg.get(&first.version).unwrap().overlay.physics["DEF_TUNING_CSOILC"],
        "0.006"
    );
}

#[test]
fn reject_unknown_fields_case_fields_paths_invalid_values_and_periods() {
    let tmp = Temp::new();
    let reg = tmp.registry();
    let official = reg.install_official(code()).unwrap();
    assert!(reg
        .get(&VersionRef {
            id: "../escape".into(),
            revision: 1
        })
        .is_err());
    for (key, value) in [
        ("UNKNOWN", "1"),
        ("DEF_CASE_NAME", "'hijack'"),
        ("DEF_TUNING_CSOILC", "-1.0"),
        ("DEF_TUNING_CSOILC", "NaN"),
        ("DEF_TUNING_CSOILC", "1\n EVIL = 2"),
    ] {
        let mut overlay = Overlay::default();
        overlay.physics.insert(key.into(), value.into());
        assert!(validate_overlay(&overlay).is_err(), "{key}={value}");
    }
    let mut d = draft(official.version);
    d.applicability.validation = Some(Period {
        start: "2025-02-29".into(),
        end: "2025-03-01".into(),
    });
    assert!(reg.create_draft(d).is_err());
    assert!(serde_json::from_str::<Overlay>(r#"{"arbitrary_json_override":true}"#).is_err());
}

#[test]
fn migration_is_lossless_idempotent_and_reversible_and_run_is_isolated() {
    let tmp = Temp::new();
    let reg = tmp.registry();
    let case = tmp.case();
    let before = fs::read(case.join("case.nml")).unwrap();
    let binding = reg.migrate_case(&case, code()).unwrap();
    assert_eq!(
        binding.version,
        reg.migrate_case(&case, code()).unwrap().version
    );
    assert_eq!(before, fs::read(case.join("case.nml")).unwrap());
    let run = reg
        .materialize_run(&binding.version, &case, &tmp.0.join("run"), "op-1")
        .unwrap();
    assert_eq!(run.case_sha256, digest(&before));
    let doc =
        colm_namelist::parse(&fs::read_to_string(run.run_case.join("case.nml")).unwrap()).unwrap();
    assert_eq!(doc.get("DEF_TUNING_CSOILC").unwrap().as_f64(), Some(0.008));
    assert_eq!(doc.get("UNKNOWN_LEGACY").unwrap().as_f64(), Some(42.0));
    let Some(colm_namelist::Value::Str(site)) = doc.get("SITE_fsitedata") else {
        panic!("missing site path");
    };
    assert_eq!(
        Path::new(site).canonicalize().unwrap(),
        case.join("site.nc").canonicalize().unwrap()
    );
    assert!(
        !run.run_case.join("site.nc").exists(),
        "large data must stay shared"
    );
    assert_eq!(before, fs::read(case.join("case.nml")).unwrap());
    assert!(reg
        .materialize_run(&binding.version, &case, &tmp.0.join("run"), "op-2")
        .is_err());
    reg.rollback_migration(&case).unwrap();
    assert!(!case.join(BINDING_FILE).exists());
    assert!(!case.join(CASE_DATA_FILE).exists());
    assert_eq!(before, fs::read(case.join("case.nml")).unwrap());
    assert_eq!(
        binding.version,
        reg.migrate_case(&case, code()).unwrap().version
    );
}

#[test]
fn selecting_official_clears_legacy_model_overrides_only_in_run_copy() {
    let tmp = Temp::new();
    let reg = tmp.registry();
    let case = tmp.case();
    reg.migrate_case(&case, code()).unwrap();
    let official = reg.install_official(code()).unwrap();
    let run = reg
        .materialize_run(
            &official.version,
            &case,
            &tmp.0.join("official-run"),
            "official-run",
        )
        .unwrap();
    let doc =
        colm_namelist::parse(&fs::read_to_string(run.run_case.join("case.nml")).unwrap()).unwrap();
    assert!(doc.get("DEF_TUNING_CSOILC").is_none());
    assert!(fs::read_to_string(case.join("case.nml"))
        .unwrap()
        .contains("0.008"));
}

#[test]
fn process_assets_are_copied_frozen_and_tamper_detected() {
    let tmp = Temp::new();
    let reg = tmp.registry();
    let case = tmp.case();
    let mut text = fs::read_to_string(case.join("case.nml")).unwrap();
    text = text.replace(
        "/\n",
        "/\n&nl_colm_material\n DEF_USE_METHANE = .true.\n DEF_METHANE_PARAM_FILE = 'process.nml'\n/\n",
    );
    fs::write(case.join("case.nml"), text).unwrap();
    fs::write(case.join("process.nml"), "&nl_colm_methane_parameter\n/\n").unwrap();
    let binding = reg.migrate_case(&case, code()).unwrap();
    let frozen = reg.get(&binding.version).unwrap();
    assert_eq!(frozen.overlay.process_files.len(), 1);
    fs::write(case.join("process.nml"), "changed later").unwrap();
    let run = reg
        .materialize_run(&binding.version, &case, &tmp.0.join("run"), "process-run")
        .unwrap();
    let asset = &frozen.overlay.process_files[0];
    assert_eq!(
        fs::read_to_string(run.run_case.join(&asset.relative_path)).unwrap(),
        "&nl_colm_methane_parameter\n/\n"
    );
    fs::write(
        reg.revision_dir(&binding.version)
            .unwrap()
            .join(&asset.relative_path),
        "tampered",
    )
    .unwrap();
    assert!(reg.get(&binding.version).is_err());
}

#[test]
fn hybrid_assets_remain_frozen_and_inherited_revision_needs_no_live_network_file() {
    let tmp = Temp::new();
    let reg = tmp.registry();
    let official = reg.install_official(code()).unwrap();
    let mut d = draft(official.version);
    fs::write(tmp.0.join("network.onnx"), b"network").unwrap();
    let hash = digest(b"network");
    d.overlay.hybrid = Some(HybridBundle { config: format!("[[slot]]\nname = 'land_class'\nkind = 'param'\nmodel = 'network.onnx'\nsha256 = '{hash}'\nfeatures = ['temperature']\n[[slot.outputs]]\nname = 'vcmax'\n"), assets: vec![Asset { relative_path: "network.onnx".into(), sha256: hash }] });
    let d = reg.create_draft(d).unwrap();
    let frozen = reg.freeze(&d.id, &tmp.0).unwrap();
    fs::remove_file(tmp.0.join("network.onnx")).unwrap();
    let mut changed = d;
    changed.note = "Updated scientific interpretation".into();
    reg.save_draft(changed, 1).unwrap();
    let later = reg.freeze("experiment", &tmp.0).unwrap();
    assert_eq!(later.version.revision, 2);
    let mut child = draft(frozen.version);
    child.id = "child".into();
    reg.create_draft(child).unwrap();
    assert!(reg
        .freeze("child", &tmp.0)
        .unwrap()
        .overlay
        .hybrid
        .is_some());
}

#[test]
fn malicious_asset_paths_and_unlisted_hybrid_references_are_rejected() {
    let tmp = Temp::new();
    let reg = tmp.registry();
    let official = reg.install_official(code()).unwrap();
    let mut d = draft(official.version.clone());
    d.overlay.process_files.push(Asset {
        relative_path: "../outside".into(),
        sha256: "a".repeat(64),
    });
    assert!(reg.create_draft(d).is_err());
    let mut d = draft(official.version);
    d.overlay.hybrid = Some(HybridBundle { config: "[[slot]]\nname='land_class'\nkind='param'\nfeatures=['x']\nmodel='../outside.onnx'\nsha256='a'\n[[slot.outputs]]\nname='x'\n".into(), assets: vec![] });
    reg.create_draft(d).unwrap();
    assert!(reg.freeze("experiment", &tmp.0).is_err());
}

#[test]
fn pft_and_land_cover_scope_cannot_be_silently_dropped() {
    let mut overlay = Overlay::default();
    overlay.parameters.push(ParameterOverrideRecord {
        parameter_id: "lct:IGBP:DEF_LC_VMAX25".into(),
        raw_key: "DEF_LC_VMAX25".into(),
        scope_instance: ParameterScopeInstance {
            kind: "case-scalar".into(),
            scheme: None,
            index: None,
            type_name: None,
            process_file: None,
        },
        value: "40.0".into(),
        expected_old_value: None,
        unit: None,
    });
    assert!(validate_overlay(&overlay).is_err());
}

#[test]
fn coefficients_are_frozen_but_all_scheme_controls_are_case_owned() {
    for key in [
        "DEF_TUNING_CSOILC",
        "DEF_LC_VMAX25",
        "DEF_PFT_VMAX25(1)",
        "DEF_GridRiverLake_FloodInfiltMax",
        "DEF_ISO_REF_RATIO_H2_18O",
        "DEF_ISO_INIT_DELTA_HDO",
        "DEF_MT_N2O_EF5_NH4",
    ] {
        assert!(is_model_field(key), "{key}");
    }
    for key in [
        "DEF_USE_LCT",
        "DEF_USE_PFT",
        "DEF_USE_PC",
        "DEF_SUBGRID_SCHEME",
        "DEF_USE_USGS",
        "DEF_USE_IGBP",
        "DEF_LC_YEAR",
        "DEF_LAI_START_YEAR",
        "SITE_fsitedata",
        "DEF_SOIL_REFL_SCHEME",
        "DEF_USE_Campbell_SOIL_MODEL",
        "DEF_USE_VariablySaturatedFlow",
        "DEF_USE_BGC",
        "DEF_URBAN_RUN",
        "DEF_USE_ISOTOPE",
        "DEF_USE_METHANE",
        "DEF_USE_SEDIMENT",
        "DEF_USE_GridRiverLakeFlow",
        "DEF_USE_LULCC",
        "DEF_TUNING_CROP_PLANTING_DAY",
        "DEF_ISOTOPE_SPECIES",
        "DEF_SOLUTE_NAMES",
        "DEF_SOLUTE_PARAM_FILES",
        "DEF_ISOTOPE_PARAM_FILE",
        "DEF_METHANE_PARAM_FILE",
        "DEF_SEDIMENT_PARAM_FILE",
        "DEF_MT_BALANCE_ABORT_NBAD",
        // 含水层混合水量是每次模拟的输入水量，归算例而不是模型系数（2026-11-12）。
        "DEF_MT_AQUIFER_MIXING_WATER_MM",
        "DEF_SOLO_PFT",
        "DEF_FAST_PC",
        "DEF_PC_CROP_SPLIT",
        "DEF_PC_RAD_1D",
        "DEF_GRIDBASED_ROUTING_MAX_DT",
    ] {
        assert!(!is_model_field(key), "{key}");
    }
    let tmp = Temp::new();
    let reg = tmp.registry();
    let case = tmp.case();
    let original = fs::read_to_string(case.join("case.nml"))
        .unwrap()
        .replace("/\n", " DEF_SOIL_REFL_SCHEME = 1\n/\n");
    fs::write(case.join("case.nml"), &original).unwrap();
    let migrated = reg.migrate_case(&case, code()).unwrap();
    assert!(!reg
        .get(&migrated.version)
        .unwrap()
        .overlay
        .physics
        .contains_key("DEF_SOIL_REFL_SCHEME"));
    let run = reg
        .materialize_run(
            &migrated.version,
            &case,
            &tmp.0.join("surface-run"),
            "surface",
        )
        .unwrap();
    let doc =
        colm_namelist::parse(&fs::read_to_string(run.run_case.join("case.nml")).unwrap()).unwrap();
    assert_eq!(doc.get("DEF_SOIL_REFL_SCHEME").unwrap().as_f64(), Some(1.0));
    assert_eq!(fs::read_to_string(case.join("case.nml")).unwrap(), original);
}

#[test]
fn forcing_configuration_is_frozen_and_its_data_reference_remains_read_only() {
    let tmp = Temp::new();
    let reg = tmp.registry();
    let case = tmp.case();
    let text = fs::read_to_string(case.join("case.nml"))
        .unwrap()
        .replace("/\n", " DEF_forcing_namelist = 'forcing.nml'\n/\n");
    fs::write(case.join("case.nml"), text).unwrap();
    fs::write(
        case.join("forcing.nml"),
        "&nl_colm_forcing\n DEF_forcing%dir = '.'\n/\n",
    )
    .unwrap();
    let official = reg.install_official(code()).unwrap();
    let run = reg
        .materialize_run(&official.version, &case, &tmp.0.join("run"), "forcing-copy")
        .unwrap();
    let doc =
        colm_namelist::parse(&fs::read_to_string(run.run_case.join("case.nml")).unwrap()).unwrap();
    let Some(colm_namelist::Value::Str(path)) = doc.get("DEF_forcing_namelist") else {
        panic!("missing forcing namelist");
    };
    assert_eq!(
        Path::new(path).canonicalize().unwrap(),
        run.run_case.join("forcing.nml").canonicalize().unwrap()
    );
    let before = fs::read(run.run_case.join("forcing.nml")).unwrap();
    fs::write(case.join("forcing.nml"), "changed").unwrap();
    assert_eq!(before, fs::read(run.run_case.join("forcing.nml")).unwrap());
    let forcing = colm_namelist::parse(std::str::from_utf8(&before).unwrap()).unwrap();
    let Some(colm_namelist::Value::Str(directory)) = forcing.get("DEF_forcing%dir") else {
        panic!("missing forcing directory");
    };
    assert_eq!(
        Path::new(directory).canonicalize().unwrap(),
        case.canonicalize().unwrap()
    );
}

#[test]
fn materialized_nested_namelist_uses_case_working_directory() {
    let tmp = Temp::new();
    let reg = tmp.registry();
    let case = tmp.case();
    fs::create_dir_all(case.join("met/subdir")).unwrap();
    fs::create_dir_all(case.join("config/met/subdir")).unwrap();
    fs::write(case.join("met/subdir/met.nc"), b"actual forcing").unwrap();
    fs::write(case.join("config/met/subdir/met.nc"), b"wrong nested data").unwrap();
    let text = fs::read_to_string(case.join("case.nml"))
        .unwrap()
        .replace("/\n", " DEF_forcing_namelist = 'config/forcing.nml'\n/\n");
    fs::write(case.join("case.nml"), text).unwrap();
    fs::write(
        case.join("config/forcing.nml"),
        "&nl_colm_forcing\n DEF_dir_forcing='met/'\n DEF_forcing%fprefix(1)='subdir/met.nc'\n/\n",
    )
    .unwrap();
    let official = reg.install_official(code()).unwrap();
    let run = reg
        .materialize_run(&official.version, &case, &tmp.0.join("run"), "nested")
        .unwrap();
    let forcing =
        colm_namelist::parse(&fs::read_to_string(run.run_case.join("forcing.nml")).unwrap())
            .unwrap();
    let Some(colm_namelist::Value::Str(directory)) = forcing.get("DEF_dir_forcing") else {
        panic!("missing forcing directory");
    };
    let Some(colm_namelist::Value::Str(prefix)) = forcing.get("DEF_forcing%fprefix(1)") else {
        panic!("missing forcing prefix");
    };
    assert_eq!(prefix, "subdir/met.nc");
    assert_eq!(
        std::path::Path::new(directory).canonicalize().unwrap(),
        case.join("met").canonicalize().unwrap()
    );
    assert_eq!(
        fs::read(format!("{directory}{prefix}")).unwrap(),
        b"actual forcing"
    );
}

#[test]
fn materialized_directory_fields_keep_their_trailing_separator() {
    let tmp = Temp::new();
    let reg = tmp.registry();
    let case = tmp.case();
    let data = tmp.0.join("Forcing");
    fs::create_dir_all(&data).unwrap();
    let text = fs::read_to_string(case.join("case.nml"))
        .unwrap()
        .replace("/\n", " DEF_forcing_namelist = 'forcing.nml'\n/\n");
    fs::write(case.join("case.nml"), text).unwrap();
    fs::write(
        case.join("forcing.nml"),
        format!(
            "&nl_colm_forcing\n DEF_dir_forcing = '{}/'\n DEF_forcing%fprefix(1) = 'met.nc'\n/\n",
            data.display()
        ),
    )
    .unwrap();
    let official = reg.install_official(code()).unwrap();
    let run = reg
        .materialize_run(&official.version, &case, &tmp.0.join("run"), "slash")
        .unwrap();
    let forcing =
        colm_namelist::parse(&fs::read_to_string(run.run_case.join("forcing.nml")).unwrap())
            .unwrap();
    let Some(colm_namelist::Value::Str(directory)) = forcing.get("DEF_dir_forcing") else {
        panic!("missing forcing directory");
    };
    assert!(directory.ends_with(std::path::MAIN_SEPARATOR));
    assert_eq!(
        Path::new(directory).canonicalize().unwrap(),
        data.canonicalize().unwrap()
    );
}

#[test]
fn expected_old_value_rejects_stale_parameter_edits() {
    let tmp = Temp::new();
    let reg = tmp.registry();
    let case = tmp.case();
    let migrated = reg.migrate_case(&case, code()).unwrap();
    let mut child = draft(migrated.version);
    let descriptor = colm_case::parameters::find("DEF_TUNING_CSOILC").unwrap();
    child.overlay.parameters.push(ParameterOverrideRecord {
        parameter_id: descriptor.id.clone(),
        raw_key: "DEF_TUNING_CSOILC".into(),
        scope_instance: ParameterScopeInstance {
            kind: "case-scalar".into(),
            scheme: None,
            index: None,
            type_name: None,
            process_file: None,
        },
        value: "0.006".into(),
        expected_old_value: Some("0.007".into()),
        unit: None,
    });
    assert!(reg
        .create_draft(child)
        .unwrap_err()
        .to_string()
        .contains("changed since"));
}

#[test]
fn material_species_and_file_columns_are_case_owned_while_physics_is_a_model_field() {
    // 名字/物种/文件是算例选择（Character），不能作为模型参数写。
    for key in [
        "DEF_ISOTOPE_SPECIES",
        "DEF_SOLUTE_NAMES",
        "DEF_ISOTOPE_PARAM_FILE",
        "DEF_SOLUTE_PARAM_FILES",
        "DEF_METHANE_PARAM_FILE",
        "DEF_SEDIMENT_PARAM_FILE",
        "DEF_USE_ISOTOPE",
        "DEF_USE_METHANE",
    ] {
        let mut overlay = Overlay::default();
        overlay.physics.insert(key.into(), "'CL'".into());
        assert!(validate_overlay(&overlay).is_err(), "{key}");
    }
    // 物理系数是模型字段，但类型必须对：Real 字段写非数字照样打回。
    let mut overlay = Overlay::default();
    overlay
        .physics
        .insert("DEF_ISO_REF_RATIO_H2_18O".into(), "2.0052e-3".into());
    assert!(validate_overlay(&overlay).is_ok());
    for raw in ["'abc'", "'NaN'", "'Infinity'"] {
        let mut overlay = Overlay::default();
        overlay
            .physics
            .insert("DEF_ISO_REF_RATIO_H2_18O".into(), raw.into());
        assert!(validate_overlay(&overlay).is_err(), "{raw}");
    }
    let mut overlay = Overlay::default();
    overlay.parameters.push(ParameterOverrideRecord {
        parameter_id: colm_case::parameters::find("DEF_MT_BALANCE_ABORT_NBAD")
            .unwrap()
            .id
            .clone(),
        raw_key: "DEF_MT_BALANCE_ABORT_NBAD".into(),
        scope_instance: ParameterScopeInstance {
            kind: "case-scalar".into(),
            scheme: None,
            index: None,
            type_name: None,
            process_file: None,
        },
        value: "1".into(),
        expected_old_value: None,
        unit: None,
    });
    // 超差停机阈值是 Integer，不算模型系数。
    assert!(validate_overlay(&overlay).is_err());
}

#[test]
fn material_file_references_are_case_choices_while_assets_remain_frozen() {
    let key = "DEF_SOLUTE_PARAM_FILES";
    let mut overlay = Overlay::default();
    overlay.parameters.push(ParameterOverrideRecord {
        parameter_id: colm_case::parameters::find(key).unwrap().id.clone(),
        raw_key: key.to_ascii_lowercase(),
        scope_instance: ParameterScopeInstance {
            kind: "case-scalar".into(),
            scheme: None,
            index: None,
            type_name: None,
            process_file: None,
        },
        value: "'CH4:process/CH4.nml'".into(),
        expected_old_value: None,
        unit: None,
    });
    assert!(validate_overlay(&overlay).is_err());
    overlay.process_files.push(Asset {
        relative_path: "process/CH4.nml".into(),
        sha256: "a".repeat(64),
    });
    assert!(validate_overlay(&overlay).is_err());
    let empty = colm_namelist::parse("").unwrap();
    assert_eq!(
        case_process_references(&overlay, &empty, None).unwrap(),
        Some(colm_namelist::Value::Str("CH4:process/CH4.nml".into()))
    );
    let selected =
        colm_namelist::parse("&nl_colm\nDEF_SOLUTE_PARAM_FILES='other.nml'\n/\n").unwrap();
    assert_eq!(
        case_process_references(&overlay, &selected, None).unwrap(),
        Some(colm_namelist::Value::Str("other.nml".into()))
    );
    let cleared = colm_namelist::parse("&nl_colm\nDEF_SOLUTE_PARAM_FILES=''\n/\n").unwrap();
    let reloaded = colm_namelist::parse(&cleared.to_string()).unwrap();
    assert_eq!(
        case_process_references(&overlay, &reloaded, None).unwrap(),
        Some(colm_namelist::Value::Str(String::new()))
    );
    overlay.parameters[0].value = "'CH4:../outside.nml'".into();
    assert!(validate_overlay(&overlay).is_err());
    assert!(case_process_references(&overlay, &empty, None).is_err());
}

fn land_class_record(scheme: &str, index: u8, value: &str) -> ParameterOverrideRecord {
    ParameterOverrideRecord {
        parameter_id: format!("lct:{scheme}:DEF_LC_VMAX25"),
        raw_key: "DEF_LC_VMAX25".into(),
        scope_instance: ParameterScopeInstance {
            kind: "land-cover-class".into(),
            scheme: Some(scheme.into()),
            index: Some(index),
            type_name: None,
            process_file: None,
        },
        value: value.into(),
        expected_old_value: None,
        unit: None,
    }
}

#[test]
fn model_writes_each_land_class_into_its_own_slot_at_every_scale() {
    let tmp = Temp::new();
    let reg = tmp.registry();
    let official = reg.install_official(code()).unwrap();
    let mut d = draft(official.version.clone());
    d.overlay.parameters = vec![
        land_class_record("IGBP", 7, "40.0"),
        land_class_record("IGBP", 8, "50.0"),
    ];
    reg.create_draft(d).unwrap();
    let version = reg.freeze("experiment", &tmp.0).unwrap();
    // 单点（本站地类 7）和没有本站地类的格点算例都逐地类写；不再只写本站那一类，也不写不带下标的旧形式。
    for (name, extra) in [
        ("site", " SITE_landtype = 7\n"),
        ("grid", " DEF_SUBGRID_SCHEME = 'IGBP'\n"),
    ] {
        let case = case_with(&tmp, name, extra);
        let run = reg
            .materialize_run(
                &version.version,
                &case,
                &tmp.0.join(format!("run-{name}")),
                name,
            )
            .unwrap();
        let doc = colm_namelist::parse(&fs::read_to_string(run.run_case.join("case.nml")).unwrap())
            .unwrap();
        assert_eq!(
            doc.get("DEF_LC_VMAX25(7)").unwrap().as_f64(),
            Some(40.0),
            "{name}"
        );
        assert_eq!(
            doc.get("DEF_LC_VMAX25(8)").unwrap().as_f64(),
            Some(50.0),
            "{name}"
        );
        assert!(doc.get("DEF_LC_VMAX25").is_none(), "{name}");
    }

    // 两页都改过：算例说清是 IGBP 就只写 IGBP 的；没说清就不猜。
    let mut d = draft(official.version);
    d.id = "both".into();
    d.overlay.parameters = vec![
        land_class_record("IGBP", 7, "40.0"),
        land_class_record("USGS", 20, "60.0"),
    ];
    reg.create_draft(d).unwrap();
    let both = reg.freeze("both", &tmp.0).unwrap();
    let igbp = case_with(&tmp, "igbp", " DEF_SUBGRID_SCHEME = 'IGBP'\n");
    let run = reg
        .materialize_run(&both.version, &igbp, &tmp.0.join("run-igbp"), "igbp")
        .unwrap();
    let doc =
        colm_namelist::parse(&fs::read_to_string(run.run_case.join("case.nml")).unwrap()).unwrap();
    assert_eq!(doc.get("DEF_LC_VMAX25(7)").unwrap().as_f64(), Some(40.0));
    assert!(doc.get("DEF_LC_VMAX25(20)").is_none());
    let unknown = case_with(&tmp, "unknown", "");
    let error = reg
        .materialize_run(
            &both.version,
            &unknown,
            &tmp.0.join("run-unknown"),
            "unknown",
        )
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("both IGBP and USGS"),
        "{error:#}"
    );
}

/// 旧版本把五个整算例气孔标量记在地类页里；读出来改记成同一张表按地类改（`DEF_MEDLYN_G1` → `DEF_LC_G1(lc)`），
/// 旧哨兵 `-1`（没改）丢掉。
#[test]
fn legacy_stomatal_land_class_records_become_per_class_tables() {
    let legacy = |raw: &str, value: &str| ParameterOverrideRecord {
        parameter_id: format!("lct:IGBP:{raw}"),
        raw_key: raw.into(),
        value: value.into(),
        ..land_class_record("IGBP", 7, value)
    };
    let overlay = Overlay {
        parameters: vec![
            legacy("DEF_MEDLYN_G1", "4.0"),
            legacy("DEF_BALL_BERRY_GRADM", "-1"),
        ],
        ..Overlay::default()
    };
    let upgraded = model_overlay(&overlay);
    assert_eq!(upgraded.parameters.len(), 1);
    assert_eq!(upgraded.parameters[0].raw_key, "DEF_LC_G1");
    assert_eq!(upgraded.parameters[0].parameter_id, "lct:IGBP:DEF_LC_G1");
    assert_eq!(upgraded.parameters[0].scope_instance.index, Some(7));
    validate_overlay(&upgraded).unwrap();

    let tmp = Temp::new();
    let reg = tmp.registry();
    let official = reg.install_official(code()).unwrap();
    reg.create_draft(draft(official.version)).unwrap();
    // 旧版本留在磁盘上的草稿：记录原样写回文件，读出时才改记。
    let file = tmp.0.join("registry/drafts/experiment.json");
    let mut stored: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    stored["overlay"]["parameters"] = serde_json::to_value(&overlay.parameters).unwrap();
    fs::write(&file, serde_json::to_vec(&stored).unwrap()).unwrap();
    let version = reg.freeze("experiment", &tmp.0).unwrap();
    let case = case_with(&tmp, "site", " SITE_landtype = 7\n");
    let run = reg
        .materialize_run(&version.version, &case, &tmp.0.join("run"), "legacy")
        .unwrap();
    let doc =
        colm_namelist::parse(&fs::read_to_string(run.run_case.join("case.nml")).unwrap()).unwrap();
    assert_eq!(doc.get("DEF_LC_G1(7)").unwrap().as_f64(), Some(4.0));
    assert!(doc.get("DEF_MEDLYN_G1").is_none());
}

#[test]
fn migration_files_bare_land_class_values_under_the_site_class_and_refuses_them_on_grids() {
    let tmp = Temp::new();
    let reg = tmp.registry();
    reg.install_official(code()).unwrap();
    let site = case_with(
        &tmp,
        "site",
        " SITE_landtype = 7\n DEF_LC_VMAX25 = 40.0\n DEF_LC_HTOP0(9) = 3.0\n",
    );
    let binding = reg.migrate_case(&site, code()).unwrap();
    let frozen = reg.get(&binding.version).unwrap();
    let mut scopes = frozen
        .overlay
        .parameters
        .iter()
        .map(|record| (record.raw_key.clone(), record.scope_instance.index))
        .collect::<Vec<_>>();
    scopes.sort();
    assert_eq!(
        scopes,
        [
            ("DEF_LC_HTOP0".to_string(), Some(9)),
            ("DEF_LC_VMAX25".to_string(), Some(7)),
        ]
    );
    let grid = case_with(&tmp, "grid", " DEF_LC_VMAX25 = 40.0\n");
    let error = reg.migrate_case(&grid, code()).unwrap_err();
    assert!(
        format!("{error:#}").contains("DEF_LC_VMAX25(lc)"),
        "{error:#}"
    );
}

#[test]
fn runtime_structure_controls_pft_parameter_materialization() {
    for (kind, field) in [("pft", "DEF_USE_PFT"), ("pc-pft", "DEF_USE_PC")] {
        for mode in [
            "matching",
            "opposite",
            "lct",
            "conflicting",
            "legacy",
            "invalid",
        ] {
            let tmp = Temp::new();
            let reg = tmp.registry();
            let case = tmp.case();
            let official = reg.install_official(code()).unwrap();
            let mut d = draft(official.version);
            let mut doc =
                colm_namelist::parse(&fs::read_to_string(case.join("case.nml")).unwrap()).unwrap();
            if mode == "legacy" {
                doc.insert(
                    "DEF_SUBGRID_SCHEME",
                    colm_namelist::Value::Str("PC".into()),
                    "nl_colm",
                )
                .unwrap();
            } else {
                let selected = match mode {
                    "opposite" if field == "DEF_USE_PFT" => "DEF_USE_PC",
                    "opposite" => "DEF_USE_PFT",
                    "lct" => "DEF_USE_LCT",
                    _ => field,
                };
                for key in ["DEF_USE_LCT", "DEF_USE_PFT", "DEF_USE_PC"] {
                    doc.insert(
                        key,
                        colm_namelist::Value::Bool(
                            key == selected || (mode == "conflicting" && key == "DEF_USE_LCT"),
                        ),
                        "nl_colm",
                    )
                    .unwrap();
                }
                if mode == "invalid" {
                    doc.insert(field, colm_namelist::Value::Int(1), "nl_colm")
                        .unwrap();
                }
            }
            fs::write(case.join("case.nml"), doc.to_string()).unwrap();
            d.overlay.parameters.push(ParameterOverrideRecord {
                parameter_id: format!("{kind}:DEF_PFT_VMAX25"),
                raw_key: "DEF_PFT_VMAX25".into(),
                scope_instance: ParameterScopeInstance {
                    kind: kind.into(),
                    scheme: None,
                    index: Some(0),
                    type_name: None,
                    process_file: None,
                },
                value: "40.0".into(),
                expected_old_value: None,
                unit: None,
            });
            reg.create_draft(d).unwrap();
            let frozen = reg.freeze("experiment", &tmp.0).unwrap();
            let result =
                reg.materialize_run(&frozen.version, &case, &tmp.0.join("run"), "runtime-scope");
            if mode == "matching" {
                let run = result.unwrap();
                let doc = colm_namelist::parse(
                    &fs::read_to_string(run.run_case.join("case.nml")).unwrap(),
                )
                .unwrap();
                assert_eq!(doc.get("DEF_PFT_VMAX25(1)").unwrap().as_f64(), Some(40.0));
            } else {
                assert!(
                    result.is_err(),
                    "{kind}: {mode} must reject mismatched structure"
                );
                assert!(
                    !tmp.0.join("run").exists(),
                    "failed materialization must clean up"
                );
            }
        }
    }
}

#[test]
fn cases_whose_switches_change_nothing_bind_to_official_without_new_versions() {
    let tmp = Temp::new();
    let reg = tmp.registry();
    // What the case generator writes: switches CoLM forces off anyway, plus a default value.
    let case = case_with(
        &tmp,
        "plain",
        " DEF_USE_FERT = .false.\n DEF_USE_CNSOYFIXN = .false.\n DEF_USE_NITRIF = .false.\n DEF_Aerosol_Readin = .false.\n DEF_USE_BGC = .false.\n",
    );
    let binding = reg.migrate_case(&case, code()).unwrap();
    assert_eq!(binding.version.id, "official");
    assert_eq!(reg.list().unwrap().len(), 1, "no migrated version");
    assert!(reg.drafts().unwrap().is_empty(), "no migration draft");
}

#[test]
fn identical_model_changes_in_two_cases_share_one_version() {
    let tmp = Temp::new();
    let reg = tmp.registry();
    let a = case_with(&tmp, "a", " DEF_TUNING_CSOILC = 0.008\n");
    let b = case_with(
        &tmp,
        "b",
        " DEF_TUNING_CSOILC = 0.008\n DEF_USE_FERT = .false.\n DEF_USE_CROP = .false.\n",
    );
    let first = reg.migrate_case(&a, code()).unwrap().version;
    let second = reg.migrate_case(&b, code()).unwrap().version;
    assert_ne!(first.id, "official");
    assert_eq!(first, second);
    assert_eq!(reg.list().unwrap().len(), 2);
}

#[test]
fn freezing_an_existing_configuration_returns_that_version_and_drops_the_draft() {
    let tmp = Temp::new();
    let reg = tmp.registry();
    let official = reg.install_official(code()).unwrap();
    let mut pc = draft(official.version.clone());
    pc.id = "pc".into();
    pc.overlay
        .physics
        .insert("DEF_TUNING_CSOILC".into(), "0.006".into());
    reg.create_draft(pc).unwrap();
    let pc = reg.freeze("pc", &tmp.0).unwrap();
    // Repeating the same coefficient change reuses the existing revision.
    let mut again = draft(pc.version.clone());
    again.id = "pc-again".into();
    again
        .overlay
        .physics
        .insert("DEF_TUNING_CSOILC".into(), "0.006".into());
    reg.create_draft(again).unwrap();
    // 为做研究而冻结：同样复用已有版本，但草稿留着接研究结果。
    assert_eq!(
        reg.freeze_keeping("pc-again", &tmp.0, true)
            .unwrap()
            .version,
        pc.version
    );
    assert!(reg.drafts().unwrap().iter().any(|d| d.id == "pc-again"));
    assert_eq!(reg.freeze("pc-again", &tmp.0).unwrap().version, pc.version);
    assert!(reg.drafts().unwrap().iter().all(|d| d.id != "pc-again"));
    // Undoing every change is the official model itself.
    let mut back = draft(pc.version.clone());
    back.id = "back".into();
    back.overlay
        .physics
        .insert("DEF_TUNING_CSOILC".into(), "0.004".into());
    reg.create_draft(back).unwrap();
    assert_eq!(
        reg.freeze("back", &tmp.0).unwrap().version,
        official.version
    );
}

#[test]
fn a_case_can_be_bound_to_a_chosen_version_without_deriving_one() {
    let tmp = Temp::new();
    let reg = tmp.registry();
    let official = reg.install_official(code()).unwrap();
    let case = case_with(&tmp, "member", " DEF_USE_BGC = .true.\n");
    let binding = reg
        .migrate_case_to(&case, code(), Some(official.version.clone()))
        .unwrap();
    assert_eq!(binding.version, official.version);
    assert_eq!(reg.list().unwrap().len(), 1);
    assert!(reg.drafts().unwrap().is_empty());
}

#[test]
fn forced_off_rules_match_colm() {
    // Compare without blanks: the Fortran spells both `IF (.not. X) THEN` and `IF(.not. X)THEN`.
    let source: String = include_str!("../../../vendor/CoLM202X/share/MOD_Namelist.F90")
        .to_ascii_uppercase()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    for (parent, child) in crate::equivalence::FORCED_OFF {
        let guard = format!("IF(.NOT.{parent})THEN");
        let assignment = format!("{child}=.FALSE.");
        let found = source.match_indices(&guard).any(|(start, _)| {
            let block = &source[start..(start + 1500).min(source.len())];
            block.contains(&assignment)
        });
        assert!(
            found,
            "{parent} off no longer forces {child} off in MOD_Namelist.F90"
        );
    }
}

#[test]
fn clearing_legacy_process_references_survives_reload_and_materialization() {
    let tmp = Temp::new();
    let reg = tmp.registry();
    let case = tmp.case();
    let text = fs::read_to_string(case.join("case.nml")).unwrap().replace(
        "/\n",
        "/\n&nl_colm_material\n DEF_SOLUTE_PARAM_FILES = 'process.nml'\n/\n",
    );
    fs::write(case.join("case.nml"), text).unwrap();
    fs::write(case.join("process.nml"), "&nl_colm_solute_parameter\n/\n").unwrap();
    let binding = reg.migrate_case(&case, code()).unwrap();
    let mut frozen = reg.get(&binding.version).unwrap();
    frozen.overlay.physics.insert(
        "DEF_SOLUTE_PARAM_FILES".into(),
        format!("'{}'", frozen.overlay.process_files[0].relative_path),
    );
    frozen.overlay_sha256 = crate::registry::digest_json(&frozen.overlay).unwrap();
    frozen.fingerprint = crate::registry::revision_fingerprint(&frozen).unwrap();
    crate::registry::write_json(
        &reg.revision_dir(&binding.version)
            .unwrap()
            .join("revision.json"),
        &frozen,
    )
    .unwrap();
    let cleared = reg
        .materialize_run_with_case_changes(
            &binding.version,
            &case,
            &tmp.0.join("cleared"),
            "clear-reference",
            &[],
            &["DEF_SOLUTE_PARAM_FILES".into()],
        )
        .unwrap();
    let reloaded = reg
        .materialize_run(
            &binding.version,
            &cleared.run_case,
            &tmp.0.join("reloaded"),
            "reload-reference",
        )
        .unwrap();
    let doc =
        colm_namelist::parse(&fs::read_to_string(reloaded.run_case.join("case.nml")).unwrap())
            .unwrap();
    assert_eq!(
        doc.get("DEF_SOLUTE_PARAM_FILES"),
        Some(&colm_namelist::Value::Str(String::new()))
    );
    assert_eq!(reg.get(&binding.version).unwrap(), frozen);
}

#[test]
fn clearing_one_material_family_keeps_other_frozen_references() {
    let tmp = Temp::new();
    let reg = tmp.registry();
    let case = tmp.case();
    let text = fs::read_to_string(case.join("case.nml")).unwrap()
        + "&nl_colm_material\n DEF_SOLUTE_PARAM_FILES = 'solute.nml'\n DEF_METHANE_PARAM_FILE = 'methane.nml'\n/\n";
    fs::write(case.join("case.nml"), text).unwrap();
    fs::write(case.join("solute.nml"), "&nl_colm_solute_parameter\n/\n").unwrap();
    let methane = "&nl_colm_methane_parameter\n/\n";
    fs::write(case.join("methane.nml"), methane).unwrap();
    let binding = reg.migrate_case(&case, code()).unwrap();
    let frozen = reg.get(&binding.version).unwrap();
    let asset = frozen
        .overlay
        .process_files
        .iter()
        .find(|asset| asset.sha256 == digest(methane.as_bytes()))
        .unwrap();
    assert_ne!(asset.relative_path, "methane.nml");
    let run = reg
        .materialize_run_with_case_changes(
            &binding.version,
            &case,
            &tmp.0.join("clear-one-family"),
            "clear-one-family",
            &[],
            &["DEF_SOLUTE_PARAM_FILES".into()],
        )
        .unwrap();
    let doc =
        colm_namelist::parse(&fs::read_to_string(run.run_case.join("case.nml")).unwrap()).unwrap();
    assert_eq!(
        doc.get("DEF_SOLUTE_PARAM_FILES"),
        Some(&colm_namelist::Value::Str(String::new()))
    );
    assert_eq!(
        doc.get("DEF_METHANE_PARAM_FILE"),
        Some(&colm_namelist::Value::Str(asset.relative_path.clone()))
    );
    assert_eq!(
        fs::read_to_string(run.run_case.join(&asset.relative_path)).unwrap(),
        methane
    );
}

#[test]
fn materialization_adds_a_missing_material_group_for_new_material_fields() {
    // 上游把材料拆进 `&nl_colm_material`，而建例（尤其空间算例）只写 `&nl_colm`；
    // 用户第一次在已有算例上开材料时，物化路径必须补组再插，否则保存与运行前预览
    // 都会撞 "this namelist has no group"（实测 2026-11-12）。
    let tmp = Temp::new();
    let reg = tmp.registry();
    let case = tmp.case();
    let binding = reg.migrate_case(&case, code()).unwrap();
    let run = reg
        .materialize_run_with_case_changes(
            &binding.version,
            &case,
            &tmp.0.join("material-group-run"),
            "material-group",
            &[(
                "DEF_MT_AQUIFER_MIXING_WATER_MM".into(),
                colm_namelist::Value::Real {
                    text: "1000.".into(),
                },
            )],
            &[],
        )
        .unwrap();
    let text = fs::read_to_string(run.run_case.join("case.nml")).unwrap();
    assert!(text.contains("&nl_colm_material"), "{text}");
    assert_eq!(text.matches("&nl_colm_material").count(), 1, "{text}");
    let doc = colm_namelist::parse(&text).unwrap();
    assert_eq!(
        doc.get("DEF_MT_AQUIFER_MIXING_WATER_MM")
            .and_then(colm_namelist::Value::as_f64),
        Some(1000.0)
    );
    // 第二个材料字段插进同一个组，不会再补一个空组。
    let again = reg
        .materialize_run_with_case_changes(
            &binding.version,
            &case,
            &tmp.0.join("material-group-run-2"),
            "material-group-2",
            &[
                (
                    "DEF_MT_AQUIFER_MIXING_WATER_MM".into(),
                    colm_namelist::Value::Real {
                        text: "1000.".into(),
                    },
                ),
                ("DEF_USE_ISOTOPE".into(), colm_namelist::Value::Bool(true)),
            ],
            &[],
        )
        .unwrap();
    let text = fs::read_to_string(again.run_case.join("case.nml")).unwrap();
    assert_eq!(text.matches("&nl_colm_material").count(), 1, "{text}");
    let doc = colm_namelist::parse(&text).unwrap();
    assert_eq!(
        doc.get("DEF_USE_ISOTOPE"),
        Some(&colm_namelist::Value::Bool(true))
    );
}

#[test]
fn migration_canonicalizes_mixed_case_pft_overrides() {
    let tmp = Temp::new();
    let reg = tmp.registry();
    let case = case_with(
        &tmp,
        "Mixed",
        " DEF_USE_PFT = .true.\n def_pft_Vmax25(1) = 40.0\n",
    );
    let binding = reg.migrate_case(&case, code()).unwrap();
    let frozen = reg.get(&binding.version).unwrap();
    let parameter = &frozen.overlay.parameters[0];
    assert_eq!(parameter.parameter_id, "pft:DEF_PFT_VMAX25");
    assert_eq!(parameter.scope_instance.index, Some(0));
}

#[test]
fn migration_keeps_each_vegetation_scheme_in_case_data_and_runs_follow_case_edits() {
    for (scheme, field) in [
        ("IGBP", "DEF_USE_LCT"),
        ("USGS", "DEF_USE_LCT"),
        ("PFT", "DEF_USE_PFT"),
        ("PC", "DEF_USE_PC"),
    ] {
        let tmp = Temp::new();
        let reg = tmp.registry();
        let case = tmp.case();
        let mut doc =
            colm_namelist::parse(&fs::read_to_string(case.join("case.nml")).unwrap()).unwrap();
        for key in ["DEF_USE_LCT", "DEF_USE_PFT", "DEF_USE_PC"] {
            doc.insert(key, colm_namelist::Value::Bool(key == field), "nl_colm")
                .unwrap();
        }
        doc.insert(
            "DEF_SUBGRID_SCHEME",
            colm_namelist::Value::Str(scheme.into()),
            "nl_colm",
        )
        .unwrap();
        let original = doc.to_string();
        fs::write(case.join("case.nml"), &original).unwrap();
        let binding = reg.migrate_case(&case, code()).unwrap();
        let frozen = reg.get(&binding.version).unwrap();
        let data: CaseData =
            serde_json::from_slice(&fs::read(case.join(CASE_DATA_FILE)).unwrap()).unwrap();
        for key in [
            "DEF_USE_LCT",
            "DEF_USE_PFT",
            "DEF_USE_PC",
            "DEF_SUBGRID_SCHEME",
        ] {
            assert!(
                data.fields.keys().any(|k| k.eq_ignore_ascii_case(key)),
                "{scheme}: {key}"
            );
            assert!(!frozen
                .overlay
                .physics
                .keys()
                .any(|k| k.eq_ignore_ascii_case(key)));
            assert!(!binding
                .model_fields
                .iter()
                .any(|k| k.eq_ignore_ascii_case(key)));
        }
        assert_eq!(fs::read_to_string(case.join("case.nml")).unwrap(), original);
        // Selecting a different case scheme keeps the exact same revision.
        for key in ["DEF_USE_LCT", "DEF_USE_PFT", "DEF_USE_PC"] {
            doc.insert(
                key,
                colm_namelist::Value::Bool(key == "DEF_USE_PC"),
                "nl_colm",
            )
            .unwrap();
        }
        fs::write(case.join("case.nml"), doc.to_string()).unwrap();
        let run = reg
            .materialize_run(&binding.version, &case, &tmp.0.join("run"), "scheme-edit")
            .unwrap();
        let output =
            colm_namelist::parse(&fs::read_to_string(run.run_case.join("case.nml")).unwrap())
                .unwrap();
        assert_eq!(
            output.get("DEF_USE_PC"),
            Some(&colm_namelist::Value::Bool(true))
        );
        assert_eq!(
            reg.migrate_case(&case, code()).unwrap().version,
            binding.version
        );
    }
}

#[test]
fn historical_scheme_overlays_remain_readable_without_overriding_cases() {
    let tmp = Temp::new();
    let reg = tmp.registry();
    let official = reg.install_official(code()).unwrap();
    let case = tmp.case();
    let d = reg.create_draft(draft(official.version)).unwrap();
    let mut frozen = reg.freeze(&d.id, &tmp.0).unwrap();
    for (key, value) in [
        ("DEF_USE_LCT", ".false."),
        ("DEF_USE_PFT", ".true."),
        ("DEF_USE_PC", ".false."),
        ("DEF_SUBGRID_SCHEME", "'PFT'"),
        ("DEF_USE_BGC", ".true."),
        ("DEF_USE_Campbell_SOIL_MODEL", ".false."),
        ("DEF_USE_VariablySaturatedFlow", ".true."),
    ] {
        frozen.overlay.physics.insert(key.into(), value.into());
    }
    // Recreate an authentic old revision, then leave its bytes and identity intact.
    frozen.overlay_sha256 = crate::registry::digest_json(&frozen.overlay).unwrap();
    frozen.fingerprint = crate::registry::revision_fingerprint(&frozen).unwrap();
    let path = reg
        .revision_dir(&frozen.version)
        .unwrap()
        .join("revision.json");
    crate::registry::write_json(&path, &frozen).unwrap();
    let bytes = fs::read(&path).unwrap();
    assert_eq!(reg.get(&frozen.version).unwrap(), frozen);
    let run = reg
        .materialize_run(&frozen.version, &case, &tmp.0.join("run"), "old-scheme")
        .unwrap();
    let doc =
        colm_namelist::parse(&fs::read_to_string(run.run_case.join("case.nml")).unwrap()).unwrap();
    assert!(doc.get("DEF_USE_PFT").is_none());
    assert!(doc.get("DEF_USE_BGC").is_none());
    assert!(doc.get("DEF_USE_Campbell_SOIL_MODEL").is_none());
    assert_eq!(fs::read(&path).unwrap(), bytes);
    let mut child = draft(frozen.version);
    child.id = "child".into();
    let child = reg.create_draft(child).unwrap();
    assert!(child.overlay.physics.is_empty());
    // Drafts saved before the ownership change can be reopened and saved safely.
    let mut legacy_draft = child.clone();
    legacy_draft
        .overlay
        .physics
        .insert("DEF_USE_PC".into(), ".true.".into());
    let draft_path = reg.root.join("drafts").join("child.json");
    crate::registry::write_json(&draft_path, &legacy_draft).unwrap();
    let reopened = reg.draft("child").unwrap();
    assert!(reopened.overlay.physics.is_empty());
    let saved = reg.save_draft(reopened, 1).unwrap();
    assert_eq!(saved.generation, 2);
    let mut forbidden = saved;
    forbidden
        .overlay
        .physics
        .insert("DEF_USE_PFT".into(), ".true.".into());
    assert!(reg.save_draft(forbidden, 2).is_err());
}

#[test]
fn case_process_controls_can_change_or_clear_without_a_new_revision() {
    let tmp = Temp::new();
    let reg = tmp.registry();
    let case = tmp.case();
    let official = reg.install_official(code()).unwrap();
    let patches = vec![
        (
            "DEF_USE_Campbell_SOIL_MODEL".into(),
            colm_namelist::Value::Bool(false),
        ),
        (
            "DEF_USE_VariablySaturatedFlow".into(),
            colm_namelist::Value::Bool(true),
        ),
        ("DEF_USE_BGC".into(), colm_namelist::Value::Bool(true)),
        (
            "DEF_TUNING_CROP_PLANTING_DAY".into(),
            crate::validation::literal("120.0").unwrap(),
        ),
    ];
    let run = reg
        .materialize_run_with_case_changes(
            &official.version,
            &case,
            &tmp.0.join("run"),
            "controls",
            &patches,
            &[],
        )
        .unwrap();
    let doc =
        colm_namelist::parse(&fs::read_to_string(run.run_case.join("case.nml")).unwrap()).unwrap();
    assert_eq!(
        doc.get("DEF_USE_Campbell_SOIL_MODEL"),
        Some(&colm_namelist::Value::Bool(false))
    );
    assert_eq!(
        doc.get("DEF_USE_BGC"),
        Some(&colm_namelist::Value::Bool(true))
    );
    assert!(
        doc.get("DEF_TUNING_CROP_PLANTING_DAY").is_some(),
        "the explicit planting setting remains a case field"
    );
    let clear = reg
        .materialize_run_with_case_changes(
            &official.version,
            &run.run_case,
            &tmp.0.join("cleared"),
            "clear",
            &[],
            &["DEF_TUNING_CROP_PLANTING_DAY".into()],
        )
        .unwrap();
    let doc = colm_namelist::parse(&fs::read_to_string(clear.run_case.join("case.nml")).unwrap())
        .unwrap();
    assert!(doc.get("DEF_TUNING_CROP_PLANTING_DAY").is_none());
    assert_eq!(reg.list().unwrap().len(), 1);
    assert_eq!(reg.get(&official.version).unwrap(), official);
    assert!(reg
        .materialize_run_with_case_changes(
            &official.version,
            &case,
            &tmp.0.join("bad"),
            "bad",
            &[],
            &["DEF_TUNING_CSOILC".into()]
        )
        .is_err());
}

#[test]
fn model_equivalence_ignores_historical_case_controls_but_keeps_coefficients() {
    let mut legacy = Overlay::default();
    legacy.physics.insert("DEF_USE_PC".into(), ".true.".into());
    legacy.physics.insert("DEF_USE_BGC".into(), ".true.".into());
    assert!(is_noop(&legacy));
    legacy
        .physics
        .insert("DEF_TUNING_CSOILC".into(), "0.008".into());
    assert!(!is_noop(&legacy));
    let mut current = Overlay::default();
    current
        .physics
        .insert("DEF_TUNING_CSOILC".into(), "0.008".into());
    assert!(same_effect(&legacy, &current));
}

#[test]
fn case_local_runs_are_isolated_and_only_allow_the_reserved_location() {
    let tmp = Temp::new();
    let reg = tmp.registry();
    let case = tmp.case();
    let official = reg.install_official(code()).unwrap();
    let original = fs::read(case.join("case.nml")).unwrap();
    let first = reg
        .materialize_case_run(&official.version, &case, &case, "first")
        .unwrap();
    fs::create_dir(first.run_case.join("out")).unwrap();
    fs::write(first.run_case.join("out/old.nc"), "result").unwrap();
    let second = reg
        .materialize_case_run(&official.version, &case, &case, "second")
        .unwrap();
    assert_eq!(
        second.run_case,
        case.canonicalize().unwrap().join("runs/second")
    );
    assert!(!second.run_case.join("runs").exists());
    assert!(!second.run_case.join("out/old.nc").exists());
    assert_eq!(original, fs::read(case.join("case.nml")).unwrap());
    assert!(reg
        .materialize_case_run(&official.version, &case, &case, "../escape")
        .is_err());
    assert!(reg
        .materialize_run(
            &official.version,
            &case,
            &case.join("arbitrary"),
            "arbitrary"
        )
        .is_err());
    assert!(reg
        .materialize_run(&official.version, &case, &case.join("runs/wrong"), "id")
        .is_err());
    assert!(reg
        .materialize_run(
            &official.version,
            &case,
            &first.run_case.join("nested"),
            "nested"
        )
        .is_err());
}

#[cfg(unix)]
#[test]
fn case_local_runs_reject_symlink_escape() {
    let tmp = Temp::new();
    let reg = tmp.registry();
    let case = tmp.case();
    let official = reg.install_official(code()).unwrap();
    let outside = tmp.0.join("outside");
    fs::create_dir(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, case.join("runs")).unwrap();
    assert!(reg
        .materialize_case_run(&official.version, &case, &case, "escape")
        .is_err());
    assert!(reg
        .materialize_run(
            &official.version,
            &case,
            &case.join("runs/escape"),
            "escape"
        )
        .is_err());
    assert!(!outside.join("escape").exists());
    fs::create_dir(outside.join("nested")).unwrap();
    assert!(reg
        .materialize_run(
            &official.version,
            &case,
            &case.join("runs/nested/escape"),
            "escape"
        )
        .is_err());
    assert!(!outside.join("nested/escape").exists());
}

#[test]
fn deleting_modified_revisions_never_rebinds_a_case_to_a_reused_number() {
    let tmp = Temp::new();
    let reg = tmp.registry();
    let parent = reg.install_official(code()).unwrap().version;
    reg.create_draft(draft(parent)).unwrap();
    let freeze = |value: &str| {
        let reg = tmp.registry();
        let mut d = reg.draft("experiment").unwrap();
        d.overlay
            .physics
            .insert("DEF_TUNING_CSOILC".into(), value.into());
        let generation = d.generation;
        let saved = reg.save_draft(d, generation).unwrap();
        reg.freeze_keeping(&saved.id, &tmp.0, true).unwrap().version
    };
    let first = freeze("0.005");
    let second = freeze("0.006");
    reg.remove(&second).unwrap();
    let third = freeze("0.007");
    assert_eq!(third.revision, 3);
    assert!(reg.get(&second).is_err());

    let case = tmp.case();
    reg.migrate_case_to(&case, code(), Some(third.clone()))
        .unwrap();
    reg.force_remove(&third).unwrap();
    reg.remove(&first).unwrap();
    let fourth = freeze("0.009");
    assert_eq!(fourth.revision, 4);
    let error = reg.migrate_case(&case, code()).unwrap_err();
    assert_eq!(error.to_string(), missing_revision_message(&third));

    fs::write(reg.root().join("retired-revisions/experiment.json"), "0").unwrap();
    assert!(reg.force_remove(&fourth).is_err());
    assert!(reg.get(&fourth).is_ok());
    assert!(reg.freeze("experiment", &tmp.0).is_err());
}

#[test]
fn removing_a_revision_keeps_the_baseline_children_and_shared_sources() {
    let tmp = Temp::new();
    let reg = tmp.registry();
    let first = reg.install_official(code()).unwrap();
    let mut newer_code = code();
    newer_code.source_sha256 = "b".repeat(64);
    let latest = reg.install_official(newer_code.clone()).unwrap();
    assert_eq!(latest.version.revision, 2);
    for code in [code(), newer_code] {
        let source = reg
            .root()
            .join("sources")
            .join(source_cache_name(&code).unwrap());
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("code.json"), "{}").unwrap();
    }
    // The latest official baseline always stays.
    assert!(reg.remove(&latest.version).is_err());
    // A draft and then a frozen child keep their parent.
    let mut draft = reg.create_draft(draft(first.version.clone())).unwrap();
    draft
        .overlay
        .physics
        .insert("DEF_TUNING_CSOILC".into(), "0.006".into());
    let draft = reg.save_draft(draft, 1).unwrap();
    assert!(reg.remove(&first.version).is_err());
    let child = reg.freeze(&draft.id, &tmp.0).unwrap();
    // The draft stays after freezing and keeps its base; drop it like a user would.
    fs::remove_file(reg.root().join("drafts").join(format!("{}.json", draft.id))).unwrap();
    let error = reg.remove(&first.version).unwrap_err().to_string();
    assert!(error.contains("derived"), "{error}");
    // The child shares the first revision's code, so its snapshot survives the child's removal.
    let removed = reg.remove(&child.version).unwrap();
    assert_eq!(removed.len(), 1);
    assert!(reg.get(&child.version).is_err());
    let removed = reg.remove(&first.version).unwrap();
    assert_eq!(
        removed.len(),
        2,
        "revision and its now unused source snapshot"
    );
    assert!(!removed[1].exists());
    assert_eq!(
        reg.list()
            .unwrap()
            .iter()
            .map(|r| r.version.clone())
            .collect::<Vec<_>>(),
        vec![latest.version]
    );
}

#[test]
fn pruning_keeps_the_latest_bound_derived_and_draft_bases_and_shared_sources() {
    let tmp = Temp::new();
    let reg = tmp.registry();
    let code_of = |c: char| CodeRef {
        source_sha256: c.to_string().repeat(64),
        ..code()
    };
    let source = |c: char| {
        reg.root()
            .join("sources")
            .join(source_cache_name(&code_of(c)).unwrap())
    };
    // official#1..#6: a = derived base, b = bound, c = unused but shares its code with the
    // derived version, d = draft base, e = unused, f = latest.
    let official: Vec<_> = "abcdef"
        .chars()
        .map(|c| {
            fs::create_dir_all(source(c)).unwrap();
            fs::write(source(c).join("code.json"), "{}").unwrap();
            fs::write(source(c).join("payload"), vec![0u8; 1000]).unwrap();
            reg.install_official(code_of(c)).unwrap().version
        })
        .collect();
    let mut derived = draft(official[0].clone());
    derived.code = code_of('c');
    let mut derived = reg.create_draft(derived).unwrap();
    derived
        .overlay
        .physics
        .insert("DEF_TUNING_CSOILC".into(), "0.006".into());
    reg.save_draft(derived, 1).unwrap();
    let frozen = reg.freeze("experiment", &tmp.0).unwrap();
    fs::remove_file(reg.root().join("drafts/experiment.json")).unwrap();
    let mut pending = draft(official[3].clone());
    pending.id = "pending".into();
    pending.code = code_of('d');
    reg.create_draft(pending).unwrap();
    let keep = vec![official[1].clone()];
    let removed = vec![official[2].clone(), official[4].clone()];

    let preview = reg.prune_official(&keep, true).unwrap();
    assert!(preview.dry_run);
    assert_eq!(preview.removed, removed);
    assert_eq!(
        preview.paths,
        vec![
            reg.revision_dir(&official[2]).unwrap(),
            reg.revision_dir(&official[4]).unwrap(),
            source('e'),
        ],
        "the shared c snapshot stays; e's goes with its revision"
    );
    assert!(preview.bytes > 1000);
    assert_eq!(reg.list().unwrap().len(), 7, "a dry run removes nothing");
    assert!(source('e').is_dir());

    let report = reg.prune_official(&keep, false).unwrap();
    assert_eq!(report.removed, removed);
    assert_eq!(report.paths, preview.paths);
    assert_eq!(report.bytes, preview.bytes);
    let reasons: Vec<_> = report
        .kept
        .iter()
        .map(|k| (k.version.revision, k.reason.as_str()))
        .collect();
    assert!(reasons[0].1.contains("derived"), "{reasons:?}");
    assert!(reasons[1].1.contains("uses it"), "{reasons:?}");
    assert!(reasons[2].1.contains("draft"), "{reasons:?}");
    assert!(reasons[3].1.contains("latest"), "{reasons:?}");
    assert_eq!(
        reasons.iter().map(|r| r.0).collect::<Vec<_>>(),
        vec![1, 2, 4, 6]
    );
    let left: Vec<_> = reg.list().unwrap().into_iter().map(|r| r.version).collect();
    assert_eq!(
        left,
        vec![
            frozen.version.clone(),
            official[0].clone(),
            official[1].clone(),
            official[3].clone(),
            official[5].clone(),
        ]
    );
    for (c, kept) in [
        ('a', true),
        ('b', true),
        ('c', true),
        ('d', true),
        ('e', false),
        ('f', true),
    ] {
        assert_eq!(source(c).is_dir(), kept, "source {c}");
    }
    assert!(
        fs::read_dir(reg.root().join("sources"))
            .unwrap()
            .chain(fs::read_dir(reg.root().join("versions/official")).unwrap())
            .all(|e| !e.unwrap().file_name().to_string_lossy().starts_with('.')),
        "no trash left behind"
    );
    // Nothing else is unused: a second pass removes nothing.
    assert!(reg.prune_official(&keep, false).unwrap().removed.is_empty());
}

#[test]
fn a_case_bound_to_a_tidied_revision_says_so_and_can_be_rebound() {
    let tmp = Temp::new();
    let reg = tmp.registry();
    let old = reg.install_official(code()).unwrap().version;
    let latest = reg
        .install_official(CodeRef {
            source_sha256: "b".repeat(64),
            ..code()
        })
        .unwrap()
        .version;
    let case = tmp.case();
    fs::write(
        case.join(BINDING_FILE),
        serde_json::to_vec(&CaseBinding {
            schema: SCHEMA,
            version: old.clone(),
            original_case_sha256: "x".repeat(64),
            migrated_unix: 0,
            model_fields: Vec::new(),
        })
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        reg.prune_official(&[], false).unwrap().removed,
        vec![old.clone()]
    );
    let error = reg
        .migrate_case_to(&case, code(), None)
        .unwrap_err()
        .to_string();
    assert_eq!(error, missing_revision_message(&old));
    // 直接读一个被整理掉的修订也要给可识别消息，不能漏出 revision.json 的路径错误。
    assert_eq!(
        reg.get(&old).unwrap_err().to_string(),
        missing_revision_message(&old)
    );
    // 持有旧目标改绑时同样可识别。
    assert_eq!(
        reg.migrate_case_to(&case, code(), Some(old.clone()))
            .unwrap_err()
            .to_string(),
        missing_revision_message(&old)
    );
    assert!(error.starts_with("model revision official#1 is no longer in the model registry"));
    let rebound = reg
        .migrate_case_to(&case, code(), Some(latest.clone()))
        .unwrap();
    assert_eq!(rebound.version, latest);
}

#[test]
fn a_draft_is_deleted_with_its_staged_assets_and_its_frozen_revision_stays() {
    let tmp = Temp::new();
    let reg = tmp.registry();
    let official = reg.install_official(code()).unwrap();
    let mut d = draft(official.version.clone());
    d.overlay
        .physics
        .insert("DEF_TUNING_CSOILC".into(), "0.006".into());
    reg.create_draft(d).unwrap();
    let frozen = reg.freeze("experiment", &tmp.0).unwrap();
    let staged = tmp.0.join("registry/draft-assets/experiment/x");
    fs::create_dir_all(&staged).unwrap();
    let removed = reg.delete_draft("experiment").unwrap();
    assert_eq!(removed.len(), 2, "{removed:?}");
    assert!(reg.drafts().unwrap().is_empty());
    assert!(!staged.exists());
    assert_eq!(reg.get(&frozen.version).unwrap(), frozen);
    assert!(
        reg.delete_draft("experiment").is_err(),
        "a second delete says so"
    );
    assert!(reg.delete_draft("../versions").is_err());
}

fn process_record(file: &str, id: &str, key: &str, value: &str) -> ParameterOverrideRecord {
    ParameterOverrideRecord {
        parameter_id: id.into(),
        raw_key: key.into(),
        scope_instance: ParameterScopeInstance {
            kind: "process-file".into(),
            scheme: None,
            index: None,
            type_name: None,
            process_file: Some(file.into()),
        },
        value: value.into(),
        expected_old_value: None,
        unit: None,
    }
}

#[test]
fn standard_material_parameters_can_change_without_carrying_the_file() {
    let accepted = |file: &str, id: &str, key: &str, value: &str| {
        let mut overlay = Overlay::default();
        overlay
            .parameters
            .push(process_record(file, id, key, value));
        validation::validate_overlay(&overlay).is_ok()
    };
    let sediment = "standard_sediment_parameter.nml";
    let density = "process:sediment:DEF_SEDIMENT%grain_density";
    assert!(accepted(
        sediment,
        density,
        "DEF_SEDIMENT%grain_density",
        "2500.0"
    ));
    // A misspelt file would silently never apply.
    assert!(!accepted(
        "standard_sediment.nml",
        density,
        "DEF_SEDIMENT%grain_density",
        "2500.0"
    ));
    // A methane coefficient does not belong in the sediment file.
    assert!(!accepted(
        sediment,
        "process:methane:DEF_METHANE%q10methane",
        "DEF_METHANE%q10methane",
        "2.5"
    ));
    // The inundation mode is chosen by the case when it is created; a version must not override it.
    assert!(!accepted(
        "standard_methane_parameter.nml",
        "process:methane:DEF_METHANE%inundation_mode",
        "DEF_METHANE%inundation_mode",
        "'hybrid'"
    ));
    assert!(accepted(
        "standard_methane_parameter.nml",
        "process:methane:DEF_METHANE%q10methane",
        "DEF_METHANE%q10methane",
        "2.5"
    ));
}

#[test]
fn version_changes_land_on_the_case_parameter_file_and_skip_cases_without_it() {
    let tmp = Temp::new();
    let reg = tmp.registry();
    let file = "standard_sediment_parameter.nml";
    let template = include_str!("../../../vendor/CoLM202X/run/standard_sediment_parameter.nml");
    let with = case_with(
        &tmp,
        "with-sediment",
        &format!(
            " SITE_landtype = 7\n/\n&nl_colm_material\n DEF_USE_SEDIMENT = .true.\n \
             DEF_SEDIMENT_PARAM_FILE = '{file}'\n"
        ),
    );
    fs::write(with.join(file), template).unwrap();
    let without = case_with(&tmp, "without-sediment", " SITE_landtype = 7\n");
    let official = reg.install_official(code()).unwrap();
    let mut d = draft(official.version);
    d.overlay.parameters.push(process_record(
        file,
        "process:sediment:DEF_SEDIMENT%grain_density",
        "DEF_SEDIMENT%grain_density",
        "2500.0",
    ));
    // One diameter per grain-size class.
    d.overlay.parameters.push(process_record(
        file,
        "process:sediment:DEF_SEDIMENT%grain_diameter",
        "DEF_SEDIMENT%grain_diameter",
        "1.0e-5, 2.0e-4, 2.0e-3",
    ));
    reg.create_draft(d).unwrap();
    let version = reg.freeze("experiment", &tmp.0).unwrap();
    assert!(version.overlay.process_files.is_empty());
    let run = reg
        .materialize_run(&version.version, &with, &tmp.0.join("run-with"), "with")
        .unwrap();
    let doc = colm_namelist::parse(&fs::read_to_string(run.run_case.join(file)).unwrap()).unwrap();
    assert_eq!(
        doc.get("DEF_SEDIMENT%grain_density").unwrap().as_f64(),
        Some(2500.0)
    );
    assert_eq!(
        doc.get("DEF_SEDIMENT%grain_diameter").unwrap().to_string(),
        colm_namelist::parse("&g\n x = 1.0e-5, 2.0e-4, 2.0e-3\n/\n")
            .unwrap()
            .get("x")
            .unwrap()
            .to_string()
    );
    // Everything else stays as the case had it.
    assert_eq!(
        doc.get("DEF_SEDIMENT%porosity").unwrap().as_f64(),
        Some(0.4)
    );
    let run = reg
        .materialize_run(
            &version.version,
            &without,
            &tmp.0.join("run-without"),
            "without",
        )
        .unwrap();
    assert!(!run.run_case.join(file).exists());
}

#[test]
fn forcing_edits_target_referenced_clone_without_case_projection() {
    for legacy in [false, true] {
        let tmp = Temp::new();
        let reg = tmp.registry();
        let case = tmp.case();
        let source = tmp.0.join("shared.nml");
        let original = "&nl_colm_forcing\n DEF_forcing%HEIGHT_V = 10.0\n/\n";
        fs::write(&source, original).unwrap();
        let mut text = format!(
            "&nl_colm\n DEF_forcing_namelist = '{}'\n/\n",
            source.display()
        );
        if legacy {
            text.push_str("&nl_colm_forcing\n DEF_forcing%HEIGHT_V = 20.0\n/\n");
        }
        fs::write(case.join("case.nml"), &text).unwrap();
        let official = reg.install_official(code()).unwrap();
        let run = reg
            .materialize_run_with_case_fields(
                &official.version,
                &case,
                &tmp.0.join("run"),
                "forcing-edit",
                &[(
                    "DEF_forcing%HEIGHT_V".into(),
                    colm_namelist::Value::Real {
                        text: "30.0".into(),
                    },
                )],
            )
            .unwrap();
        let doc = colm_namelist::parse(&fs::read_to_string(run.run_case.join("case.nml")).unwrap())
            .unwrap();
        assert!(doc.get("DEF_forcing%HEIGHT_V").is_none());
        let Some(colm_namelist::Value::Str(path)) = doc.get("DEF_forcing_namelist") else {
            panic!()
        };
        let forcing = colm_namelist::parse(&fs::read_to_string(path).unwrap()).unwrap();
        assert_eq!(
            forcing.get("DEF_forcing%HEIGHT_V"),
            Some(&colm_namelist::Value::Real {
                text: "30.0".into()
            })
        );
        assert_eq!(fs::read_to_string(source).unwrap(), original);
        assert_eq!(fs::read_to_string(case.join("case.nml")).unwrap(), text);
    }
}

#[test]
fn isotope_scalar_override_targets_owned_parameter_file() {
    for legacy in [false, true] {
        let tmp = Temp::new();
        let reg = tmp.registry();
        let case = tmp.case();
        let original = "&nl_colm_isotope_parameter\n DEF_ISO_ICE_SUPERSAT_SLOPE = 0.005\n/\n";
        fs::write(case.join("isotope.nml"), original).unwrap();
        let mut text = "&nl_colm\n/\n&nl_colm_material\n DEF_USE_ISOTOPE = .true.\n DEF_ISOTOPE_PARAM_FILE = 'isotope.nml'\n/\n".to_owned();
        if legacy {
            text.push_str("&nl_colm_isotope_parameter\n DEF_ISO_ICE_SUPERSAT_SLOPE = 0.006\n/\n");
        }
        fs::write(case.join("case.nml"), &text).unwrap();
        let official = reg.install_official(code()).unwrap();
        let mut d = draft(official.version);
        let key = "DEF_ISO_ICE_SUPERSAT_SLOPE";
        d.overlay.parameters.push(ParameterOverrideRecord {
            parameter_id: colm_case::parameters::find(key).unwrap().id.clone(),
            raw_key: key.into(),
            scope_instance: ParameterScopeInstance {
                kind: "case-scalar".into(),
                scheme: None,
                index: None,
                type_name: None,
                process_file: None,
            },
            value: "0.01".into(),
            expected_old_value: None,
            unit: None,
        });
        let d = reg.create_draft(d).unwrap();
        let frozen = reg.freeze(&d.id, &tmp.0).unwrap();
        let run = reg
            .materialize_run(&frozen.version, &case, &tmp.0.join("run"), "isotope-edit")
            .unwrap();
        let doc = colm_namelist::parse(&fs::read_to_string(run.run_case.join("case.nml")).unwrap())
            .unwrap();
        assert!(doc.get(key).is_none());
        let Some(colm_namelist::Value::Str(path)) = doc.get("DEF_ISOTOPE_PARAM_FILE") else {
            panic!()
        };
        let params =
            colm_namelist::parse(&fs::read_to_string(run.run_case.join(path)).unwrap()).unwrap();
        assert_eq!(params.get(key).unwrap().to_string(), "0.01");
        assert_eq!(
            fs::read_to_string(case.join("isotope.nml")).unwrap(),
            original
        );
        assert_eq!(fs::read_to_string(case.join("case.nml")).unwrap(), text);
        // Remote caches retain server-absolute references without a frozen binding rewrite.
        fs::write(
            case.join(".colm-desktop.json"),
            r#"{"remote_directory":"/server/case"}"#,
        )
        .unwrap();
        let remote_text = text.replace("isotope.nml", "/server/case/isotope.nml");
        fs::write(case.join("case.nml"), &remote_text).unwrap();
        let remote = reg
            .materialize_run(
                &frozen.version,
                &case,
                &tmp.0.join("remote"),
                "remote-isotope",
            )
            .unwrap();
        let remote_doc =
            colm_namelist::parse(&fs::read_to_string(remote.run_case.join("case.nml")).unwrap())
                .unwrap();
        let Some(colm_namelist::Value::Str(path)) = remote_doc.get("DEF_ISOTOPE_PARAM_FILE") else {
            panic!()
        };
        // Fortran 路径去掉 Windows verbatim 前缀，比较实际目标而非两种路径表示。
        assert!(Path::new(path)
            .canonicalize()
            .unwrap()
            .starts_with(remote.run_case.canonicalize().unwrap()));
        let remote_params = colm_namelist::parse(&fs::read_to_string(path).unwrap()).unwrap();
        assert_eq!(remote_params.get(key).unwrap().to_string(), "0.01");
        assert_eq!(
            fs::read_to_string(case.join("isotope.nml")).unwrap(),
            original
        );
        assert_eq!(
            fs::read_to_string(case.join("case.nml")).unwrap(),
            remote_text
        );
        // A shared version may carry isotope coefficients for non-isotope cases.
        fs::write(
            case.join("case.nml"),
            text.replace(".true.", ".false.")
                .replace("isotope.nml", "missing.nml"),
        )
        .unwrap();
        let inactive = reg
            .materialize_run(&frozen.version, &case, &tmp.0.join("inactive"), "inactive")
            .unwrap();
        assert!(!inactive
            .run_case
            .join("model_isotope_parameter.nml")
            .exists());
        fs::write(
            case.join("case.nml"),
            text.replace("isotope.nml", "missing.nml"),
        )
        .unwrap();
        assert!(reg
            .materialize_run(&frozen.version, &case, &tmp.0.join("missing"), "missing")
            .unwrap_err()
            .to_string()
            .contains("isotope parameter file is missing"));
    }
}

#[test]
fn forcing_edits_resolve_remote_cache_header_without_rewriting_server_data() {
    let tmp = Temp::new();
    let reg = tmp.registry();
    let case = tmp.case();
    fs::write(
        case.join(".colm-desktop.json"),
        r#"{"remote_directory":"/server/case"}"#,
    )
    .unwrap();
    fs::write(
        case.join("case.nml"),
        "&nl_colm\n DEF_forcing_namelist = '/server/case/forcing.nml'\n/\n",
    )
    .unwrap();
    fs::write(
        case.join("forcing.nml"),
        "&nl_colm_forcing\n DEF_dir_forcing = '/server/data'\n/\n",
    )
    .unwrap();
    let official = reg.install_official(code()).unwrap();
    let run = reg
        .materialize_run_with_case_fields(
            &official.version,
            &case,
            &tmp.0.join("run"),
            "remote-forcing",
            &[(
                "DEF_forcing%HEIGHT_V".into(),
                colm_namelist::Value::Real {
                    text: "30.0".into(),
                },
            )],
        )
        .unwrap();
    let forcing =
        colm_namelist::parse(&fs::read_to_string(run.run_case.join("forcing.nml")).unwrap())
            .unwrap();
    assert_eq!(
        forcing.get("DEF_dir_forcing"),
        Some(&colm_namelist::Value::Str("/server/data".into()))
    );
    assert_eq!(
        forcing.get("DEF_forcing%HEIGHT_V").unwrap().to_string(),
        "30.0"
    );
}

#[test]
fn force_remove_keeps_baseline_and_sources_used_by_remaining_drafts_and_revisions() {
    let tmp = Temp::new();
    let reg = tmp.registry();
    let first = reg.install_official(code()).unwrap();
    let mut newer = code();
    newer.source_sha256 = "b".repeat(64);
    let latest = reg.install_official(newer).unwrap();
    let source = reg
        .root()
        .join("sources")
        .join(source_cache_name(&code()).unwrap());
    fs::create_dir_all(&source).unwrap();
    fs::write(source.join("code.json"), "shared source").unwrap();
    let mut spec = draft(first.version.clone());
    spec.overlay
        .physics
        .insert("DEF_TUNING_CSOILC".into(), "0.006".into());
    let draft = reg.create_draft(spec).unwrap();
    let child = reg.freeze_keeping(&draft.id, &tmp.0, true).unwrap();
    let draft_path = reg.root().join("drafts").join(format!("{}.json", draft.id));
    let draft_before = fs::read(&draft_path).unwrap();
    assert!(reg.remove(&first.version).is_err());
    assert!(reg.force_remove(&latest.version).is_err());
    let removed = reg.force_remove(&first.version).unwrap();
    assert_eq!(removed.len(), 1);
    assert!(reg.get(&first.version).is_err());
    assert!(reg.get(&child.version).is_ok());
    assert_eq!(fs::read(&draft_path).unwrap(), draft_before);
    assert!(
        source.exists(),
        "remaining child and draft still need the source"
    );
    assert_eq!(
        reg.drafts().unwrap().len(),
        1,
        "orphan metadata remains listable"
    );
    assert!(
        reg.draft(&draft.id).is_err(),
        "opening still requires its parent"
    );
    assert!(
        reg.freeze(&draft.id, &tmp.0).is_err(),
        "freezing still requires its parent"
    );
    reg.remove(&child.version).unwrap();
    assert!(
        source.exists(),
        "the remaining draft alone must retain its source"
    );
    assert!(reg.get(&latest.version).is_ok());
    assert_eq!(fs::read(&draft_path).unwrap(), draft_before);
    reg.delete_draft(&draft.id).unwrap();
    assert!(reg.drafts().unwrap().is_empty());
    assert!(
        source.exists(),
        "draft deletion leaves code workspace cleanup to callers"
    );
}

/// 历史 revision 把「当时算模型字段、现在归算例」的值存在 `overlay.physics` 里（例如含水层
/// 混合水量 2500 mm）。`model_overlay` 不能再静默丢掉：迁到 `legacy_case_overrides`，
/// 运行物料化按旧行为在模型设置之后应用，同一冻结版本的计算参数保持不变；派生版本继承迁移值。
#[test]
fn legacy_model_case_control_records_migrate_into_runs_instead_of_vanishing() {
    let key = "DEF_MT_AQUIFER_MIXING_WATER_MM";
    let mut legacy = Overlay::default();
    legacy.physics.insert(key.into(), "2500.".into());
    let migrated = model_overlay(&legacy);
    assert!(migrated.physics.is_empty());
    assert_eq!(
        migrated.legacy_case_overrides.get(key).map(String::as_str),
        Some("2500.")
    );
    validate_overlay(&migrated).unwrap();
    // 读两次不能把迁移值再挪走或丢。
    assert_eq!(model_overlay(&migrated), migrated);

    // 落盘成旧冻结版本（旧代码会把该值写进 physics），再跑带 1000 mm 的算例。
    let tmp = Temp::new();
    let reg = tmp.registry();
    let official = reg.install_official(code()).unwrap();
    let mut d = reg.create_draft(draft(official.version.clone())).unwrap();
    d.overlay
        .physics
        .insert("DEF_TUNING_CSOILC".into(), "0.006".into());
    let d = reg.save_draft(d, 1).unwrap();
    let frozen = reg.freeze(&d.id, &tmp.0).unwrap();

    let dir = reg.revision_dir(&frozen.version).unwrap();
    let file = dir.join("revision.json");
    let mut stored: FrozenRevision = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    stored.overlay.physics.insert(key.into(), "2500.".into());
    stored.overlay_sha256 = crate::registry::digest_json(&stored.overlay).unwrap();
    stored.fingerprint = crate::registry::revision_fingerprint(&stored).unwrap();
    fs::write(&file, serde_json::to_vec(&stored).unwrap()).unwrap();

    let loaded = reg.get(&frozen.version).unwrap();
    assert!(
        loaded.overlay.physics.contains_key(key),
        "revision.json 原样保留历史值"
    );

    // 派生版本继承迁移值：新 revision 的 legacy_case_overrides 里能读到 2500。
    let mut child = draft(frozen.version.clone());
    child.id = "legacy-child".into();
    let child = reg.create_draft(child).unwrap();
    assert_eq!(
        child
            .overlay
            .legacy_case_overrides
            .get(key)
            .map(String::as_str),
        Some("2500.")
    );

    // 原有算例值保留历史模型覆盖，后续编辑与删除由元数据明确记录。
    let explicit_case = tmp.0.join("legacy-aquifer");
    fs::create_dir(&explicit_case).unwrap();
    fs::write(
        explicit_case.join("case.nml"),
        "&nl_colm\n DEF_CASE_NAME = 'legacy-aquifer'\n SITE_fsitedata = 'site.nc'\n/\n\
         &nl_colm_material\n DEF_MT_AQUIFER_MIXING_WATER_MM = 1000.0\n/\n",
    )
    .unwrap();
    fs::write(explicit_case.join("site.nc"), b"fixture dataset").unwrap();
    reg.migrate_case_to(&explicit_case, code(), Some(frozen.version.clone()))
        .unwrap();
    let metadata: serde_json::Value =
        serde_json::from_slice(&fs::read(explicit_case.join(CASE_DATA_FILE)).unwrap()).unwrap();
    assert!(metadata.get("case_field_edits").is_none());
    let run_doc = |dir: &str| {
        let run = reg
            .materialize_run(&frozen.version, &explicit_case, &tmp.0.join(dir), dir)
            .unwrap();
        colm_namelist::parse(&fs::read_to_string(run.run_case.join("case.nml")).unwrap()).unwrap()
    };
    // 未编辑的旧算例写着 1000，历史模型的 2500 仍然生效。
    let doc = run_doc("run-explicit");
    assert_eq!(
        doc.get(key).and_then(|value| value.as_f64()),
        Some(2500.0),
        "旧模型的有效参数必须保留"
    );
    assert!(tmp.0.join("run-explicit").join(CASE_DATA_FILE).is_file());
    // 界面编辑成 3000：运行必须用 3000。
    let edited = reg
        .materialize_run_with_case_fields(
            &frozen.version,
            &explicit_case,
            &tmp.0.join("run-edited"),
            "run-edited",
            &[(
                key.into(),
                colm_namelist::Value::Real {
                    text: "3000.".into(),
                },
            )],
        )
        .unwrap();
    let doc = colm_namelist::parse(&fs::read_to_string(edited.run_case.join("case.nml")).unwrap())
        .unwrap();
    assert_eq!(
        doc.get(key).and_then(|value| value.as_f64()),
        Some(3000.0),
        "用户修改的 3000 mm 必须生效"
    );
    // 显式删除：不能把历史默认值恢复回来。
    let cleared = reg
        .materialize_run_with_case_changes(
            &frozen.version,
            &explicit_case,
            &tmp.0.join("run-cleared"),
            "run-cleared",
            &[],
            &[key.into()],
        )
        .unwrap();
    let doc = colm_namelist::parse(&fs::read_to_string(cleared.run_case.join("case.nml")).unwrap())
        .unwrap();
    assert!(doc.get(key).is_none(), "显式删除后不能再被迁移默认值恢复");
    // 保存新值后重开普通运行，不能再依赖当次传入的 case_fields。
    let mut saved =
        colm_namelist::parse(&fs::read_to_string(explicit_case.join("case.nml")).unwrap()).unwrap();
    saved
        .set(
            key,
            colm_namelist::Value::Real {
                text: "3000.".into(),
            },
        )
        .unwrap();
    let data = case_data_with_field_edits(&explicit_case, &[key.into()], &[])
        .unwrap()
        .unwrap();
    crate::registry::write_json(&explicit_case.join(CASE_DATA_FILE), &data).unwrap();
    fs::write(explicit_case.join("case.nml"), saved.to_string()).unwrap();
    assert_eq!(
        run_doc("run-saved-edit").get(key).and_then(|v| v.as_f64()),
        Some(3000.0)
    );
    // 保存删除后再重开，元数据必须阻止旧覆盖恢复。
    saved.remove(key).unwrap();
    let data = case_data_with_field_edits(&explicit_case, &[], &[key.to_lowercase()])
        .unwrap()
        .unwrap();
    crate::registry::write_json(&explicit_case.join(CASE_DATA_FILE), &data).unwrap();
    fs::write(explicit_case.join("case.nml"), saved.to_string()).unwrap();
    assert!(run_doc("run-saved-removal").get(key).is_none());
    assert!(
        case_data_with_field_edits(&explicit_case, &["DEF_CASE_NAME".into()], &[])
            .unwrap()
            .is_none()
    );
    assert!(run_doc("run-after-unrelated-edit").get(key).is_none());
    // 删除后再次设置恢复算例值，不能被旧的 Removed 记录挡住。
    saved
        .insert(
            key,
            colm_namelist::Value::Real {
                text: "1000.".into(),
            },
            "nl_colm_material",
        )
        .unwrap();
    let data = case_data_with_field_edits(&explicit_case, &[key.into()], &[])
        .unwrap()
        .unwrap();
    crate::registry::write_json(&explicit_case.join(CASE_DATA_FILE), &data).unwrap();
    fs::write(explicit_case.join("case.nml"), saved.to_string()).unwrap();
    assert_eq!(
        run_doc("run-reset-after-removal")
            .get(key)
            .and_then(|v| v.as_f64()),
        Some(1000.0)
    );
    // 算例完全没写：历史值作为默认迁移进来。
    let absent_case = case_with(&tmp, "legacy-aquifer-absent", "");
    let run = reg
        .materialize_run(
            &frozen.version,
            &absent_case,
            &tmp.0.join("run-absent"),
            "run-absent",
        )
        .unwrap();
    let doc =
        colm_namelist::parse(&fs::read_to_string(run.run_case.join("case.nml")).unwrap()).unwrap();
    assert_eq!(
        doc.get(key).and_then(|value| value.as_f64()),
        Some(2500.0),
        "算例没写时历史值仍是默认（迁移保留旧行为）"
    );
}

#[test]
fn legacy_case_edits_reject_corrupt_or_unsupported_metadata() {
    let key = "DEF_MT_AQUIFER_MIXING_WATER_MM";
    let tmp = Temp::new();
    let case = tmp.case();
    let reg = tmp.registry();
    reg.migrate_case(&case, code()).unwrap();
    let path = case.join(CASE_DATA_FILE);
    let original = fs::read(&path).unwrap();
    fs::write(&path, "{broken").unwrap();
    assert!(case_data_with_field_edits(&case, &[key.into()], &[]).is_err());
    let mut data: CaseData = serde_json::from_slice(&original).unwrap();
    data.schema = SCHEMA + 1;
    crate::registry::write_json(&path, &data).unwrap();
    assert!(case_data_with_field_edits(&case, &[key.into()], &[]).is_err());
    data.schema = SCHEMA;
    data.case_field_edits
        .insert("DEF_CASE_NAME".into(), CaseFieldEdit::Removed);
    crate::registry::write_json(&path, &data).unwrap();
    assert!(case_data_with_field_edits(&case, &[key.into()], &[]).is_err());
}

/// 实际派生入口会把旧 revision 的原始 overlay 当“改动”传给 `create_draft`；里面的
/// 已迁移字段必须先迁走，不能再当模型参数塞回 physics（否则报不是可写模型字段）。
#[test]
fn deriving_from_a_legacy_model_migrates_the_raw_overlay_records() {
    let key = "DEF_MT_AQUIFER_MIXING_WATER_MM";
    let tmp = Temp::new();
    let reg = tmp.registry();
    let official = reg.install_official(code()).unwrap();
    let mut d = reg.create_draft(draft(official.version.clone())).unwrap();
    d.overlay
        .physics
        .insert("DEF_TUNING_CSOILC".into(), "0.006".into());
    let d = reg.save_draft(d, 1).unwrap();
    let frozen = reg.freeze(&d.id, &tmp.0).unwrap();
    // 旧代码时代：含水层混合水量（Real DEF_MT_*）与方案开关都被当成模型字段写进 physics。
    let mut legacy_raw = reg.get(&frozen.version).unwrap();
    legacy_raw.overlay.physics.insert(key.into(), "-1.".into());
    legacy_raw
        .overlay
        .physics
        .insert("DEF_USE_PFT".into(), ".true.".into());
    legacy_raw.overlay_sha256 = crate::registry::digest_json(&legacy_raw.overlay).unwrap();
    legacy_raw.fingerprint = crate::registry::revision_fingerprint(&legacy_raw).unwrap();
    crate::registry::write_json(
        &reg.revision_dir(&frozen.version)
            .unwrap()
            .join("revision.json"),
        &legacy_raw,
    )
    .unwrap();

    let legacy = reg.get(&frozen.version).unwrap();
    let mut child = draft(frozen.version.clone());
    child.id = "derived".into();
    // 真实入口：直接传旧模型原始 overlay。
    child.overlay = legacy.overlay.clone();
    let child = reg.create_draft(child).unwrap();
    assert!(
        !child.overlay.physics.contains_key(key),
        "已迁移字段不能再回到模型参数"
    );
    assert!(
        !child.overlay.physics.contains_key("DEF_USE_PFT"),
        "从无模型所有权的方案开关仍按原策略丢弃"
    );
    assert_eq!(
        child
            .overlay
            .legacy_case_overrides
            .get(key)
            .map(String::as_str),
        Some("-1.")
    );
    validate_overlay(&child.overlay).unwrap();
    let frozen_child = reg.freeze(&child.id, &tmp.0).unwrap();
    assert_ne!(frozen_child.version.id, "official");
    // 去重可能返回旧的、原始 overlay 还存 physics 的 revision；按运行视图（model_overlay）断言。
    assert_eq!(
        model_overlay(&frozen_child.overlay)
            .legacy_case_overrides
            .get(key)
            .map(String::as_str),
        Some("-1.")
    );
}

/// 显式 `-1` 与「没写」对算例所有权语义不同：冻结去重不能套用模型默认值的等价规则，
/// 否则会把显式覆盖丢掉、删除草稿，运行改用算例值。
#[test]
fn explicit_legacy_case_override_is_not_equivalent_to_absence() {
    let key = "DEF_MT_AQUIFER_MIXING_WATER_MM";
    let mut explicit = Overlay::default();
    explicit
        .legacy_case_overrides
        .insert(key.into(), "-1.".into());
    assert!(!is_noop(&explicit));
    assert!(!same_effect(&explicit, &Overlay::default()));

    let mut spelled_differently = Overlay::default();
    spelled_differently
        .legacy_case_overrides
        .insert(key.into(), "-1.0".into());
    assert!(same_effect(&explicit, &spelled_differently));

    let mut other_value = Overlay::default();
    other_value
        .legacy_case_overrides
        .insert(key.into(), "2500.".into());
    assert!(!same_effect(&explicit, &other_value));
}

#[test]
fn freezing_an_explicit_legacy_override_does_not_reuse_official_and_still_migrates() {
    let key = "DEF_MT_AQUIFER_MIXING_WATER_MM";
    let tmp = Temp::new();
    let reg = tmp.registry();
    let official = reg.install_official(code()).unwrap();
    let mut d = draft(official.version.clone());
    d.overlay
        .legacy_case_overrides
        .insert(key.into(), "-1.".into());
    let d = reg.create_draft(d).unwrap();
    let frozen = reg.freeze(&d.id, &tmp.0).unwrap();
    assert_ne!(
        frozen.version.id, "official",
        "显式覆盖不能被当成 no-op 去重掉"
    );
    assert_eq!(
        frozen
            .overlay
            .legacy_case_overrides
            .get(key)
            .map(String::as_str),
        Some("-1.")
    );

    let absent = case_with(&tmp, "absent", "");
    let run = reg
        .materialize_run(
            &frozen.version,
            &absent,
            &tmp.0.join("run-absent"),
            "absent",
        )
        .unwrap();
    let doc =
        colm_namelist::parse(&fs::read_to_string(run.run_case.join("case.nml")).unwrap()).unwrap();
    assert_eq!(
        doc.get(key).and_then(|value| value.as_f64()),
        Some(-1.0),
        "算例没写时显式迁移值要继续生效"
    );

    let explicit = tmp.0.join("explicit");
    fs::create_dir(&explicit).unwrap();
    fs::write(
        explicit.join("case.nml"),
        "&nl_colm\n DEF_CASE_NAME = 'explicit'\n SITE_fsitedata = 'site.nc'\n/\n\
         &nl_colm_material\n DEF_MT_AQUIFER_MIXING_WATER_MM = 1000.0\n/\n",
    )
    .unwrap();
    fs::write(explicit.join("site.nc"), b"fixture dataset").unwrap();
    let run = reg
        .materialize_run(
            &frozen.version,
            &explicit,
            &tmp.0.join("run-explicit"),
            "explicit",
        )
        .unwrap();
    let doc =
        colm_namelist::parse(&fs::read_to_string(run.run_case.join("case.nml")).unwrap()).unwrap();
    assert_eq!(
        doc.get(key).and_then(|value| value.as_f64()),
        Some(-1.0),
        "未编辑的旧算例继续应用历史模型覆盖"
    );
}

#[test]
fn freezing_a_refreshed_candidate_is_atomic_for_draft_state() {
    let tmp = Temp::new();
    let reg = tmp.registry();
    let parent = reg.install_official(code()).unwrap();
    let original = reg.create_draft(draft(parent.version)).unwrap();
    let mut candidate = original.clone();
    candidate.code.source_sha256 = "b".repeat(64);
    candidate.note = "refreshed candidate".into();
    // Publication cannot replace a file where the revision directory must be.
    fs::write(reg.root().join("versions").join(&candidate.id), "blocked").unwrap();
    assert!(reg
        .freeze_draft_keeping(candidate.clone(), &tmp.0, true)
        .is_err());
    assert_eq!(reg.draft(&original.id).unwrap(), original);
    fs::remove_file(reg.root().join("versions").join(&candidate.id)).unwrap();
    let frozen = reg
        .freeze_draft_keeping(candidate.clone(), &tmp.0, true)
        .unwrap();
    assert_eq!(frozen.code, candidate.code);
    assert_eq!(reg.draft(&original.id).unwrap(), original);
    reg.save_draft(original.clone(), original.generation)
        .unwrap();
    assert!(reg.freeze_draft_keeping(candidate, &tmp.0, true).is_err());
}

#[test]
fn draft_ownership_is_compatible_with_legacy_readers_and_writers() {
    let tmp = Temp::new();
    let reg = tmp.registry();
    let parent = reg.install_official(code()).unwrap();
    let mut input = draft(parent.version);
    input.code_editable = Some(false);
    let saved = reg.create_draft(input).unwrap();
    let path = reg.root().join("drafts/experiment.json");
    let mut legacy: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert!(
        legacy.get("code_editable").is_none(),
        "old pinned readers reject unknown fields"
    );
    legacy["generation"] = 2.into();
    legacy["note"] = "written by beta12".into();
    fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
    let loaded = reg.draft(&saved.id).unwrap();
    assert_eq!(loaded.code_editable, Some(false));
    assert_eq!(loaded.generation, 2);
    assert_eq!(loaded.note, "written by beta12");
}

#[test]
fn legacy_preflight_migrates_all_beta13_drafts() {
    let tmp = Temp::new();
    let reg = tmp.registry();
    let parent = reg.install_official(code()).unwrap();
    let saved = reg.create_draft(draft(parent.version)).unwrap();
    let path = reg.root().join("drafts/experiment.json");
    let mut inline = saved.clone();
    inline.code_editable = Some(false);
    fs::write(&path, serde_json::to_vec(&inline).unwrap()).unwrap();
    let reg = Registry::open(reg.root()).unwrap();
    reg.prepare_legacy_drafts().unwrap();
    assert_eq!(reg.draft(&saved.id).unwrap(), inline);
    let disk: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert!(disk.get("code_editable").is_none());
}

#[test]
fn explicit_same_workspace_ownership_survives_legacy_overlay_writes() {
    let tmp = Temp::new();
    let reg = tmp.registry();
    let official = reg.install_official(code()).unwrap();
    let mut base = draft(official.version);
    base.id = "workspace-base".into();
    base.code.kind = CodeKind::Workspace;
    base.code.workspace = Some("shared".into());
    base.code.commit = Some("a".repeat(40));
    let base = reg.create_draft(base).unwrap();
    let parent = reg.freeze(&base.id, &tmp.0).unwrap();
    let mut child = draft(parent.version);
    child.code = parent.code;
    child.code_editable = Some(true);
    let child = reg.create_draft(child).unwrap();
    let path = reg.root().join("drafts/experiment.json");
    let mut legacy: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert!(legacy.get("code_editable").is_none());
    legacy["generation"] = 2.into();
    legacy["overlay"]["physics"]["DEF_TUNING_CSOILC"] = "0.006".into();
    fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
    let current = reg.draft(&child.id).unwrap();
    assert_eq!(current.code_editable, Some(true));
    assert_eq!(current.overlay.physics["DEF_TUNING_CSOILC"], "0.006");
    // Old writers changing the code identity cannot reuse ownership of another source.
    legacy["code"]["source_sha256"] = "b".repeat(64).into();
    fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
    assert_eq!(reg.draft(&child.id).unwrap().code_editable, None);
}

#[test]
fn failed_draft_publication_cannot_grant_ownership_after_a_legacy_save() {
    let tmp = Temp::new();
    let reg = tmp.registry();
    let parent = reg.install_official(code()).unwrap();
    let mut input = draft(parent.version);
    input.code_editable = Some(false);
    let old = reg.create_draft(input).unwrap();
    let mut requested = old.clone();
    requested.code_editable = Some(true);
    let obstacle = reg
        .root()
        .join(format!("drafts/experiment.tmp-{}", std::process::id()));
    fs::create_dir(&obstacle).unwrap();
    assert!(reg.save_draft(requested, old.generation).is_err());
    assert_eq!(reg.draft(&old.id).unwrap(), old);
    fs::remove_dir(&obstacle).unwrap();
    let path = reg.root().join("drafts/experiment.json");
    let mut legacy: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    legacy["generation"] = 2.into();
    fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
    assert_eq!(reg.draft(&old.id).unwrap().code_editable, Some(false));
}

#[test]
fn malformed_ownership_metadata_fails_closed_and_inline_beta13_can_recover_it() {
    let tmp = Temp::new();
    let reg = tmp.registry();
    let parent = reg.install_official(code()).unwrap();
    let mut input = draft(parent.version);
    input.code_editable = Some(false);
    let saved = reg.create_draft(input).unwrap();
    let metadata = reg.root().join("draft-metadata/experiment.json");
    fs::write(&metadata, "broken").unwrap();
    assert!(reg
        .draft(&saved.id)
        .unwrap_err()
        .to_string()
        .contains("invalid draft ownership metadata"));
    assert!(reg.save_draft(saved.clone(), saved.generation).is_err());
    // Beta13's inline value is authoritative and can repair an interrupted migration.
    fs::write(
        reg.root().join("drafts/experiment.json"),
        serde_json::to_vec(&saved).unwrap(),
    )
    .unwrap();
    reg.prepare_legacy_drafts().unwrap();
    assert_eq!(reg.draft(&saved.id).unwrap(), saved);
}

#[test]
fn pending_ownership_recovers_before_delegation_and_survives_later_legacy_writes() {
    let tmp = Temp::new();
    let reg = tmp.registry();
    let parent = reg.install_official(code()).unwrap();
    let mut input = draft(parent.version);
    input.code_editable = Some(false);
    let old = reg.create_draft(input).unwrap();
    let path = reg.root().join("drafts/experiment.json");
    let metadata_path = reg.root().join("draft-metadata/experiment.json");
    let mut metadata: serde_json::Value =
        serde_json::from_slice(&fs::read(&metadata_path).unwrap()).unwrap();
    metadata["previous"] = metadata["ownership"].clone();
    metadata["ownership"]["editable"] = true.into();
    let mut next = old.clone();
    next.code_editable = None;
    next.generation += 1;
    metadata["pending"] = crate::registry::digest_json(&next).unwrap().into();
    fs::write(&metadata_path, serde_json::to_vec(&metadata).unwrap()).unwrap();
    assert_eq!(
        reg.draft(&old.id).unwrap(),
        old,
        "preparing alone cannot change ownership"
    );
    fs::write(&path, serde_json::to_vec(&next).unwrap()).unwrap();
    assert_eq!(
        reg.draft(&old.id).unwrap().code_editable,
        Some(true),
        "published draft recovers the pending ownership"
    );
    reg.prepare_legacy_drafts().unwrap();
    next.generation += 1;
    next.note = "legacy writer after recovery".into();
    fs::write(&path, serde_json::to_vec(&next).unwrap()).unwrap();
    assert_eq!(reg.draft(&old.id).unwrap().code_editable, Some(true));
}

#[test]
fn materialized_run_preserves_only_explicit_crop_metadata() {
    for crop in [None, Some(false), Some(true)] {
        let tmp = Temp::new();
        let reg = tmp.registry();
        let case = tmp.case();
        let mut metadata =
            serde_json::json!({"engine":"fortran", "remote_directory":"/server/original"});
        if let Some(crop) = crop {
            metadata["crop"] = crop.into();
        }
        let original = metadata.to_string();
        fs::write(case.join(".colm-desktop.json"), &original).unwrap();
        let binding = reg.migrate_case(&case, code()).unwrap();
        let run = reg
            .materialize_run(&binding.version, &case, &tmp.0.join("run"), "run")
            .unwrap();
        let frozen = run.run_case.join(".colm-desktop.json");
        match crop {
            Some(value) => {
                let actual: serde_json::Value =
                    serde_json::from_slice(&fs::read(frozen).unwrap()).unwrap();
                assert_eq!(actual, serde_json::json!({"crop":value}));
            }
            None => assert!(!frozen.exists()),
        }
        assert_eq!(
            fs::read_to_string(case.join(".colm-desktop.json")).unwrap(),
            original
        );
    }
}

#[test]
fn materialized_run_preserves_cdr_toml_and_relative_psd_csv() {
    let tmp = Temp::new();
    let reg = tmp.registry();
    let case = tmp.case();
    fs::write(
        case.join("energy_farm_psd.csv"),
        "diameter_um,mass_fraction\n50,1.0\n",
    )
    .unwrap();
    fs::write(
        case.join("cdr.toml"),
        "[cdr]\nenabled = true\npathways = [\"erw\"]\n[erw.feedstock]\npsd_csv = \"energy_farm_psd.csv\"\n",
    )
    .unwrap();
    let binding = reg.migrate_case(&case, code()).unwrap();
    let run = reg
        .materialize_run(&binding.version, &case, &tmp.0.join("run"), "run")
        .unwrap();
    assert!(run.run_case.join("cdr.toml").is_file());
    assert!(run.run_case.join("energy_farm_psd.csv").is_file());
    assert!(run.inputs.contains_key("cdr.toml"));
    assert!(run.inputs.contains_key("energy_farm_psd.csv"));
}

#[test]
fn materialized_run_rewrites_relative_soilgrids_dir_and_parent_psd_without_digest_mismatch() {
    let tmp = Temp::new();
    let reg = tmp.registry();
    let case = tmp.case();
    let soilgrids = case.join("soilgrids");
    fs::create_dir_all(&soilgrids).unwrap();
    fs::write(soilgrids.join("phh2o_05cm_mean_250m.nc"), b"dummy").unwrap();
    let parent_psd = tmp.0.join("shared_psd.csv");
    fs::write(&parent_psd, "diameter_um,mass_fraction\n50,1.0\n").unwrap();
    let rel_psd = "../shared_psd.csv";
    fs::write(
        case.join("cdr.toml"),
        format!(
            "[cdr]\nenabled = true\npathways = [\"erw\"]\n[erw.feedstock]\npsd_csv = {:?}\n[erw.soil]\nsoilgrids_dir = \"soilgrids\"\n",
            rel_psd
        ),
    )
    .unwrap();

    let binding = reg.migrate_case(&case, code()).unwrap();
    let run = reg
        .materialize_run(&binding.version, &case, &tmp.0.join("run_rel"), "run")
        .unwrap();
    let dst_toml: toml::Value =
        toml::from_str(&fs::read_to_string(run.run_case.join("cdr.toml")).unwrap()).unwrap();
    let rewritten_dir = dst_toml["erw"]["soil"]["soilgrids_dir"].as_str().unwrap();
    let rewritten_psd = dst_toml["erw"]["feedstock"]["psd_csv"].as_str().unwrap();
    assert_eq!(
        PathBuf::from(rewritten_dir),
        soilgrids.canonicalize().unwrap()
    );
    assert_eq!(
        PathBuf::from(rewritten_psd),
        parent_psd.canonicalize().unwrap()
    );
}

#[test]
fn inspect_and_rewrite_cdr_toml_handles_quoted_keys_dotted_keys_and_inline_tables() {
    let doc = r#"
cdr.enabled = true

[erw.feedstock]
"psd_csv" = "psd.csv"

[erw."soil"]
"soil_ph_file" = '/local/case/inputs/ph.nc'
soilgrids_dir = '/server/soilgrids'

[erw]
river = { background_file = "/local/case/glorich.csv" }
application = { "application_map_file" = "/server/app.nc" }
"#;
    let parsed = inspect_cdr_toml_assets(doc).unwrap();
    assert!(parsed.enabled);
    assert_eq!(
        parsed
            .assets
            .iter()
            .map(|a| (a.key, a.path.as_str(), a.is_directory))
            .collect::<Vec<_>>(),
        vec![
            ("psd_csv", "psd.csv", false),
            ("application_map_file", "/server/app.nc", false),
            ("soilgrids_dir", "/server/soilgrids", true),
            ("soil_ph_file", "/local/case/inputs/ph.nc", false),
            ("background_file", "/local/case/glorich.csv", false),
        ]
    );

    let rewritten =
        rewrite_cdr_toml_asset_paths(doc, |_, val| Ok(val.replace("/local/case/", "/srv/case/")))
            .unwrap();
    let reparsed = inspect_cdr_toml_assets(&rewritten).unwrap();
    assert!(reparsed
        .assets
        .iter()
        .any(|a| a.key == "soil_ph_file" && a.path == "/srv/case/inputs/ph.nc"));
    assert!(reparsed
        .assets
        .iter()
        .any(|a| a.key == "background_file" && a.path == "/srv/case/glorich.csv"));

    assert!(inspect_cdr_toml_assets("[cdr\nenabled = true").is_err());
}
