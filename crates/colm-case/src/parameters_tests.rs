use std::collections::{BTreeMap, BTreeSet};

use super::parameters::{self, ParameterScope};

#[test]
fn catalog_counts_match_current_sources() {
    // 840 + PR #504 的 104 个火诊断历史开关（`history_var_type`）+ PR #507 的
    // `DEF_HIST_grid_as_model_mesh` + 河湖汇流运行时开关 `DEF_USE_GridRiverLakeFlow`
    // + 按地类的气孔五张表 `DEF_LC_GRADM/BINTER/G1/G0/LAMBDA`（地类参数个数不变：原来那五个
    // 整算例标量挪回全局参数）。
    // 上游 7d2fca93（MaterialTransport 改名 + rawdata）后总数 951 -> 964；
    // 上游 25a324db（卫星比辐射率 DEF_USE_SatelliteEmissivity）后 964 -> 965；
    // b0ac3079（DEF_PC_RAD_1D）后 965 -> 966（schema_descriptors 1009 -> 1010）。
    assert_eq!(colm_schema::all().len(), 966);
    assert_eq!(parameters::schema_descriptors().len(), 1010);
    assert_eq!(parameters::land_cover_descriptors().len(), 88);
    assert_eq!(parameters::pft_descriptors().len(), 87);
    assert_eq!(parameters::pc_pft_descriptors().len(), 87);
    // 上游 7d2fca93 把通用 material_parameter_type 换成按 species 的
    // solute_parameter_type（9 项）加 MOD_MT_Namelist 的 18 个 DEF_ISO_* 模块变量，
    // 过程参数从 170 涨到 187。
    assert_eq!(parameters::process_descriptors().len(), 187);
}

#[test]
fn descriptor_ids_are_unique() {
    let mut ids = BTreeSet::new();
    for descriptor in parameters::all() {
        assert!(ids.insert(&descriptor.id), "duplicate id {}", descriptor.id);
    }
}

#[test]
fn continuous_study_ranges_match_runtime_parameter_domains() {
    let descriptor = |name: &str| {
        parameters::all()
            .iter()
            .find(|descriptor| descriptor.raw_key == name)
            .unwrap()
    };
    for name in [
        "DEF_TUNING_CNFAC",
        "DEF_TUNING_ZLND",
        "DEF_MEDLYN_G1",
        "DEF_LC_CHIL",
        "DEF_PFT_CHIL",
    ] {
        let parameter = descriptor(name);
        assert!(parameter.calibration_eligible, "{name}");
        assert!(
            parameter.supports_log_range,
            "{name} accepts positive log bounds"
        );
    }
    assert!(!descriptor("DEF_TUNING_SMPMIN").supports_log_range);
    let planting = descriptor("DEF_TUNING_CROP_PLANTING_DAY");
    assert!(
        !planting.calibration_eligible,
        "planting day is integer-valued"
    );
    assert!(!planting.supports_linear_range && !planting.supports_log_range);
    assert_eq!(planting.visibility, parameters::Visibility::EditableExpert);
    crate::tuning::validate_value(&planting.raw_key, 120.0).unwrap();
    for descriptor in parameters::all().iter().filter(|d| d.calibration_eligible) {
        assert_eq!(descriptor.value_kind, "real", "{}", descriptor.id);
    }
}

#[test]
fn every_descriptor_has_complete_display_and_write_metadata() {
    use super::parameters::{Storage, Visibility};
    for descriptor in parameters::all() {
        for (label, value) in [
            ("section", descriptor.section.as_str()),
            ("subgroup_zh", descriptor.subgroup_zh.as_str()),
            ("subgroup_en", descriptor.subgroup_en.as_str()),
            ("default_provider", descriptor.default_provider.as_str()),
            ("source_location", descriptor.source_location.as_str()),
            ("doc_zh", descriptor.doc_zh.as_str()),
            ("doc_en", descriptor.doc_en.as_str()),
        ] {
            assert!(
                !value.trim().is_empty(),
                "{} missing {label}",
                descriptor.id
            );
        }
        if matches!(
            descriptor.visibility,
            Visibility::EditableCommon
                | Visibility::EditableScientific
                | Visibility::EditableExpert
        ) {
            assert_ne!(descriptor.storage, Storage::ReadOnly, "{}", descriptor.id);
            assert!(
                !descriptor.write_strategy.trim().is_empty(),
                "{}",
                descriptor.id
            );
        }
        if descriptor.structural_parameter {
            assert!(!descriptor.supports_log_range, "{}", descriptor.id);
        }
    }
}

#[test]
fn every_schema_field_is_covered_and_classified() {
    let mut by_raw = BTreeMap::<&str, usize>::new();
    for descriptor in parameters::schema_descriptors() {
        *by_raw.entry(&descriptor.raw_key).or_default() += 1;
        assert_ne!(
            descriptor.section, "未分类",
            "{} unclassified",
            descriptor.raw_key
        );
        assert!(
            parameters::field_section(
                &descriptor.raw_key,
                colm_schema::find(&descriptor.raw_key).and_then(|f| f.group)
            )
            .is_some(),
            "{} has no field_section",
            descriptor.raw_key
        );
    }
    for field in colm_schema::all() {
        let expected = if crate::land_cover::is_parameter(field.name) {
            2
        } else {
            1
        };
        assert_eq!(
            by_raw.get(field.name).copied(),
            Some(expected),
            "{} coverage",
            field.name
        );
    }
}

#[test]
fn lc_schema_fields_have_distinct_scheme_ids() {
    for id in ["lct:IGBP:DEF_LC_VMAX25", "lct:USGS:DEF_LC_VMAX25"] {
        let vmax = parameters::find(id).expect("DEF_LC_VMAX25 descriptor");
        assert_eq!(vmax.scope, ParameterScope::LandCoverClass);
        for alias in ["vcmax", "vmax25", "Vcmax25", "最大羧化速率"] {
            assert!(vmax.aliases.iter().any(|a| a == alias));
        }
    }
}

#[test]
fn pft_and_pc_vcmax_have_stable_distinct_ids_and_aliases() {
    let pft = parameters::find("pft:DEF_PFT_VMAX25").expect("PFT VMAX25");
    let pc = parameters::find("pc-pft:DEF_PFT_VMAX25").expect("PC-PFT VMAX25");
    assert_eq!(pft.raw_key, "DEF_PFT_VMAX25");
    assert_eq!(pc.raw_key, "DEF_PFT_VMAX25");
    assert_eq!(pft.scope, ParameterScope::PftType);
    assert_eq!(pc.scope, ParameterScope::PcPftComponent);
    for alias in ["vcmax", "vmax25", "Vcmax25", "最大羧化速率"] {
        assert!(pft.aliases.iter().any(|a| a == alias), "missing {alias}");
        assert!(pc.aliases.iter().any(|a| a == alias), "missing {alias}");
    }
}

#[test]
fn required_science_aliases_exist() {
    for alias in ["D50", "P50", "g1", "beta"] {
        assert!(parameters::find(alias).is_some(), "missing alias {alias}");
    }
}

#[test]
fn added_tunable_parameters_use_the_existing_expert_tier() {
    use super::parameters::Visibility;

    assert!(parameters::all()
        .iter()
        .all(|descriptor| descriptor.visibility != Visibility::EditableScientific));
    for id in [
        "case:DEF_TUNING_DEWMX",
        "lct:IGBP:DEF_LC_VMAX25",
        "pft:DEF_PFT_VMAX25",
        "pc-pft:DEF_PFT_VMAX25",
    ] {
        assert_eq!(
            parameters::find(id).expect(id).visibility,
            Visibility::EditableExpert,
            "{id} must stay behind the existing Expert mode"
        );
    }
}

#[test]
fn catalog_exports_json() {
    let json = parameters::to_json().expect("json export");
    assert!(json.contains("lct:IGBP:DEF_LC_VMAX25"));
    assert!(json.contains("process:methane:DEF_METHANE"));
}

#[test]
fn schema_destinations_and_sources_preserve_catalog_identity() {
    for field in colm_schema::all() {
        let descriptor = parameters::find(field.name).unwrap();
        let target = match field.group {
            Some("nl_colm_forcing") => Some("forcing.nml"),
            Some("nl_colm_history") => Some("history.nml"),
            Some("nl_colm_isotope_parameter") => Some("DEF_ISOTOPE_PARAM_FILE"),
            Some(_) => Some("case.nml"),
            None => None,
        };
        assert_eq!(
            descriptor.storage_target.as_deref(),
            target,
            "{}",
            field.name
        );
        assert_eq!(descriptor.storage, parameters::Storage::CaseNml);
        assert_eq!(descriptor.catalog_version, 2);
        if let Some(target) = target {
            assert!(descriptor.write_strategy.contains(target));
        } else {
            assert_eq!(
                descriptor.write_strategy,
                "read-only derived value; do not write"
            );
        }
        let source = if field.name == "DEF_USE_NH4_LEACHING"
            || field.name != "DEF_USE_SEDIMENT"
                && matches!(
                    field.group,
                    Some("nl_colm_material" | "nl_colm_isotope_parameter")
                ) {
            "MOD_MT_Namelist.F90"
        } else {
            "MOD_Namelist.F90"
        };
        assert_eq!(
            descriptor.source_location,
            format!("{source}:{}", field.line)
        );
        if source == "MOD_MT_Namelist.F90" {
            assert!(
                !descriptor.calibration_eligible,
                "source correction must not invalidate frozen Study providers"
            );
        }
        if !matches!(descriptor.scope, ParameterScope::LandCoverClass) {
            assert_eq!(descriptor.default_provider, format!("{source} declaration"));
        }
    }
}

#[test]
fn real_schema_catalog_defaults_are_readable_namelist_literals() {
    for field in colm_schema::all()
        .iter()
        .filter(|field| matches!(field.default, colm_schema::Default::Real(_)))
    {
        let descriptor = parameters::find(field.name).unwrap();
        let value = descriptor.default.as_deref().unwrap();
        assert_eq!(
            colm_namelist::real_literal(value),
            Some(value),
            "{}: {value}",
            descriptor.id
        );
        colm_namelist::parse(&format!("&defaults\nvalue = {value}\n/\n"))
            .unwrap_or_else(|error| panic!("{}: {error}", descriptor.id));
    }
}
