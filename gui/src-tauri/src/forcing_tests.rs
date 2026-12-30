use super::*;

/// **这条才是两边结构体不脱钩的保证。** `colm-cli` 在另一个 workspace，
/// 两个 crate 不互相依赖；`Probe`/`SlotGuess` 与 `ForcingProbe`/`SlotProbe`
/// 各写各的。哪天那边改了字段名，只有拿真输出跑一遍才发现得了。
///
/// CN-Cng 是黄金回归站点（`forcing_convert.rs` 等测试同款），PLUMBER2 的
/// 90 个站点只有标量 `Wind`，第 5 槽（东向风）猜不到，三个观测高度都在。
///
/// 没有数据集或没建 `colm-cli` 就跳过 —— 与本仓库其余需要 PLUMBER2 的
/// 测试一致（照 `sites_tests.rs:40`）。
#[test]
fn it_parses_what_the_real_cli_prints_for_plumber2() {
    let Ok(root) = std::env::var("PLUMBER2_ROOT") else {
        return;
    };
    let met = format!("{root}/Forcing/CN-Cng_2008-2009_FLUXNET2015_Met.nc");
    if !std::path::Path::new(&met).is_file() {
        return;
    }
    let json = match crate::sidecar::capture(&[
        "forcing-probe".into(),
        met,
        "--json".into(),
        "1".into(),
    ]) {
        Ok(j) => j,
        // colm-cli 的构建产物不一定在 —— 那是另一条判据，不是这条要测的。
        Err(_) => return,
    };
    let probe: Probe = serde_json::from_str(&json).expect("真 CLI 的输出必须能解析成 Probe");
    assert_eq!(probe.slots.len(), 8);
    assert_eq!(
        probe.slots[0].guessed.as_deref(),
        Some("Tair"),
        "第 1 槽是气温"
    );
    assert_eq!(probe.height_v, Some(6.0));
    assert_eq!(probe.height_t, Some(6.0));
    assert_eq!(probe.height_q, Some(6.0));
}

/// 城市站那份。实测 Urban-PLUMBER 的 21 个站点没有三个观测高度标量，
/// 而风是 `Wind_E` + `Wind_N` 两个分量 —— 第 5 槽（东向风）**有**值，
/// 这与 PLUMBER2 的标量 `Wind`（第 5 槽为空）正好相反。两种形式都要
/// 覆盖，只测一种会漏（上一条测的是 PLUMBER2 那种）。
///
/// `URBAN_PLUMBER_ROOT` 未设就跳过。
#[test]
fn it_parses_what_the_real_cli_prints_for_urban_plumber() {
    let Ok(root) = std::env::var("URBAN_PLUMBER_ROOT") else {
        return;
    };
    let met = format!("{root}/Forcing/AU-Preston_metforcing_v1.nc");
    if !std::path::Path::new(&met).is_file() {
        return;
    }
    let json = match crate::sidecar::capture(&[
        "forcing-probe".into(),
        met,
        "--json".into(),
        "1".into(),
    ]) {
        Ok(j) => j,
        Err(_) => return,
    };
    let probe: Probe = serde_json::from_str(&json).expect("真 CLI 的输出必须能解析成 Probe");
    assert_eq!(probe.height_v, None, "城市站没有观测高度标量");
    assert_eq!(probe.height_t, None);
    assert_eq!(probe.height_q, None);
    assert_eq!(
        probe.slots[3].guessed.as_deref(),
        Some("Rainf"),
        "第 4 槽（降水）"
    );
    assert_eq!(
        probe.slots[4].guessed.as_deref(),
        Some("Wind_E"),
        "第 5 槽（东向风）：Urban-PLUMBER 是 Wind_E + Wind_N 两个分量"
    );
}

#[test]
fn build_convert_args_joins_also_add_with_plus_and_omits_height_when_none() {
    let slots = vec![
        SlotChoice {
            index: 1,
            name: "Tair".into(),
            units: "K".into(),
            also_add: vec![],
        },
        SlotChoice {
            index: 4,
            name: "Rainf".into(),
            units: "kg/m2/s".into(),
            also_add: vec!["Snowf".into()],
        },
    ];
    let args = build_convert_args("src.nc", "dst.nc", &slots, None);
    assert_eq!(
        args,
        vec![
            "forcing-convert",
            "src.nc",
            "dst.nc",
            "--slot",
            "1=Tair:K",
            "--slot",
            "4=Rainf:kg/m2/s+Snowf",
        ]
    );
    assert!(
        !args.iter().any(|a| a == "--height"),
        "没给高度就不该出现 --height"
    );
}

#[test]
fn build_convert_args_adds_height_when_given() {
    let args = build_convert_args("src.nc", "dst.nc", &[], Some([10.0, 12.5, 12.5]));
    let i = args
        .iter()
        .position(|a| a == "--height")
        .expect("给了高度就该有 --height");
    assert_eq!(args[i + 1], "10,12.5,12.5");
}

#[test]
fn gap_repair_args_keep_science_options_explicit_and_auditable() {
    let slots = vec![SlotChoice {
        index: 4,
        name: "Rainf".into(),
        units: "kg/m2/s".into(),
        also_add: vec!["Snowf".into()],
    }];
    let options = GapOptions {
        adaptive: true,
        rain_reference: Some("/nearby.nc".into()),
        external_slots: vec![3],
        short_gap: 3,
        utc_offset: Some(9.5),
        latitude: Some(-37.73),
        longitude: Some(145.01),
        era5: Some("/cache/era5".into()),
        min_overlap: 24,
    };
    let args = build_gap_args(
        "forcing-repair",
        "source.nc",
        Some("repaired.nc"),
        &slots,
        &options,
    );
    for pair in [
        ["--slot", "4=Rainf:kg/m2/s+Snowf"],
        ["--external-slot", "3"],
        ["--short-gap", "3"],
        ["--adaptive", "1"],
        ["--rain-reference", "/nearby.nc"],
        ["--utc-offset", "9.5"],
        ["--lat", "-37.73"],
        ["--lon", "145.01"],
        ["--era5", "/cache/era5"],
        ["--min-overlap", "24"],
        ["--json", "1"],
    ] {
        assert!(
            args.windows(2).any(|window| window == pair),
            "missing {pair:?} in {args:?}"
        );
    }
}

#[test]
fn table_import_args_preserve_station_columns_timezones_and_slot_units() {
    let options = super::TableImportOptions {
        external_slots: vec![8],
        time_column: "timestamp".into(),
        site_column: Some("station".into()),
        latitude_column: Some("lat".into()),
        longitude_column: Some("lon".into()),
        landtype_column: Some("igbp".into()),
        utc_offset_column: Some("utc_offset".into()),
        utc_offset: None,
        latitude: None,
        longitude: None,
        step_seconds: Some(1800),
        land_cover_scheme: Some("IGBP".into()),
        heights: Some([10.0, 2.0, 2.0]),
    };
    let slots = vec![super::SlotChoice {
        index: 4,
        name: "Rain".into(),
        units: "mm/hr".into(),
        also_add: vec!["Snow".into()],
    }];
    let args = super::build_table_convert_args("raw.csv", "Forcing", &slots, &options);
    assert_eq!(args[0], "forcing-table-convert");
    assert!(args.windows(2).any(|pair| pair == ["--external-slot", "8"]));
    assert!(args.windows(2).any(|pair| pair == ["--time", "timestamp"]));
    assert!(args.windows(2).any(|pair| pair == ["--site", "station"]));
    assert!(args
        .windows(2)
        .any(|pair| pair == ["--step-seconds", "1800"]));
    assert!(args
        .windows(2)
        .any(|pair| pair == ["--land-cover-scheme", "IGBP"]));
    assert!(args
        .windows(2)
        .any(|pair| pair == ["--slot", "4=Rain:mm/hr+Snow"]));
    assert!(args.windows(2).any(|pair| pair == ["--height", "10,2,2"]));
    assert_eq!(args[args.len() - 2..], ["--json", "1"]);
}

fn probe_with_shape(name: &str, dimensions: &[(&str, usize)]) -> Probe {
    Probe {
        variables: vec![name.into()],
        columns: vec![],
        shapes: vec![VariableShape {
            name: name.into(),
            dimensions: dimensions
                .iter()
                .map(|(name, len)| DimensionShape {
                    name: (*name).into(),
                    len: *len,
                })
                .collect(),
        }],
        slots: vec![],
        steps: 10,
        step_seconds: 1800.0,
        step_uniform: true,
        time_units: "seconds since 2000-01-01 00:00:00".into(),
        time_first: 0.0,
        time_last: 16200.0,
        height_v: None,
        height_t: None,
        height_q: None,
        suggest_dst: String::new(),
    }
}

#[test]
fn point_cbl_accepts_known_names_but_rejects_a_regional_grid() {
    let point = probe_with_shape("PBLH", &[("time", 10), ("y", 1), ("x", 1)]);
    assert_eq!(cbl_variable(&point).unwrap(), "PBLH");

    let regional = probe_with_shape("blh", &[("time", 10), ("lat", 180), ("lon", 360)]);
    let error = cbl_variable(&regional).expect_err("区域场不能静默取第一个像元");
    assert!(
        error.contains("SinglePoint") && error.contains("180"),
        "{error}"
    );
}

#[test]
fn point_cbl_requires_an_explicit_time_dimension() {
    let no_time = probe_with_shape("boundary_layer_height", &[("record", 10), ("site", 1)]);
    assert!(cbl_variable(&no_time).unwrap_err().contains("time"));
}

#[test]
fn reject_same_dir_rejects_same_directory_and_the_tmp_private_tmp_alias() {
    let scratch = std::env::temp_dir().join("colm-forcing-reject-same-dir-test");
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).unwrap();
    let src = scratch.join("src.nc");
    std::fs::write(&src, b"x").unwrap();

    // 同目录：拒绝。
    let dst_same = scratch.join("dst.nc");
    assert!(
        reject_same_dir(&src, &dst_same).is_err(),
        "产物与源文件同目录必须拒绝"
    );

    // 不同目录：放行。
    let elsewhere = scratch.join("out");
    std::fs::create_dir_all(&elsewhere).unwrap();
    assert!(
        reject_same_dir(&src, &elsewhere.join("dst.nc")).is_ok(),
        "不同目录不该被拒绝"
    );

    let fresh = scratch.join("fresh/nested/output.nc");
    assert!(reject_same_dir(&src, &fresh).is_ok());
    assert!(fresh.parent().unwrap().is_dir());
    assert!(!fresh.exists());

    // macOS：`/tmp` 是指向 `/private/tmp` 的符号链接，两条路径字面上不同、
    // 磁盘上是同一处。不 canonicalize 就识破不了这层别名。
    if std::path::Path::new("/private/tmp").is_dir() {
        let real_src = std::path::Path::new("/tmp").join("colm-forcing-alias-src.nc");
        std::fs::write(&real_src, b"x").unwrap();
        let alias_dst = std::path::Path::new("/private/tmp").join("colm-forcing-alias-dst.nc");
        assert!(
            reject_same_dir(&real_src, &alias_dst).is_err(),
            "/tmp 与 /private/tmp 是同一个地方，该被识破"
        );
        let _ = std::fs::remove_file(&real_src);
    }
}

/// 上游有两处 `trim(dir_forcing)//trim(fprefix(1))` 不加斜杠（`MOD_Forcing.F90:296/1259`），
/// 接 CBL 时写的公共目录必须以 `/` 结尾。
#[test]
fn forcing_dir_always_ends_with_a_separator() {
    assert_eq!(
        super::forcing_dir_text(std::path::Path::new("/data/forcing")),
        "/data/forcing/"
    );
    assert_eq!(
        super::forcing_dir_text(std::path::Path::new("/data/forcing/")),
        "/data/forcing/"
    );
}

#[test]
fn an_existing_product_is_overwritten_only_on_request() {
    let dir = std::env::temp_dir().join(format!("colm-existing-product-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let dst = dir.join("A_colm.nc");
    let dst = dst.to_string_lossy();
    assert!(refuse_existing(&dst, None).is_ok(), "nothing there yet");
    std::fs::write(&*dst, "referenced by a case").unwrap();
    let error = refuse_existing(&dst, None).unwrap_err();
    assert!(error.starts_with(EXISTING_PRODUCT), "{error}");
    assert!(refuse_existing(&dst, Some(false)).is_err());
    assert!(refuse_existing(&dst, Some(true)).is_ok());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cbl_configuration_commits_both_files_or_neither() {
    use crate::config::{set_fields_with_forcing, FieldChange, Prepared};
    use std::fs;
    for scenario in [
        "success",
        "invalid-kernel",
        "invalid-case",
        "readonly-case",
        "stale-forcing",
        "stale-case-reference",
    ] {
        let root = std::env::temp_dir().join(format!(
            "colm-cbl-transaction-{}-{scenario}",
            std::process::id()
        ));
        fs::create_dir_all(&root).unwrap();
        let case = root.join("case.nml");
        // A custom absolute reference must survive the update.
        let header = root.join("custom-forcing.nml");
        let original_case = format!("&nl_colm\n DEF_CASE_NAME = 'cbl-test'\n DEF_USE_CBL_HEIGHT = .true.\n DEF_forcing_namelist = '{}'\n/\n", header.display());
        let original_case = if scenario == "invalid-case" {
            original_case.replace("/\n", " DEF_simulation_time%timestep = -1\n/\n")
        } else {
            original_case
        };
        let original_forcing =
            "&nl_colm_forcing\n DEF_forcing%dataset = 'POINT'\n DEF_forcing%CBL_vname = 'old'\n/\n";
        let updated = original_forcing.replace("'old'", "'PBLH'");
        fs::write(&case, &original_case).unwrap();
        fs::write(&header, original_forcing).unwrap();
        let prepared = Prepared::replacement(
            header.clone(),
            original_forcing.into(),
            updated.clone(),
            (case.clone(), original_case.clone()),
        )
        .unwrap();
        let other_header = root.join("other-forcing.nml");
        fs::write(&other_header, original_forcing).unwrap();
        let expected_case = if scenario == "stale-case-reference" {
            let changed = original_case
                .replace(
                    &header.to_string_lossy().to_string(),
                    &other_header.to_string_lossy(),
                )
                .replace(
                    "DEF_USE_CBL_HEIGHT = .true.",
                    "DEF_USE_CBL_HEIGHT = .false.",
                );
            fs::write(&case, &changed).unwrap();
            changed
        } else {
            original_case.clone()
        };
        let permissions = fs::metadata(&case).unwrap().permissions();
        if scenario == "readonly-case" {
            let mut readonly = permissions.clone();
            readonly.set_readonly(true);
            fs::set_permissions(&case, readonly).unwrap();
        }
        let expected_forcing = if scenario == "stale-forcing" {
            fs::write(&header, "changed concurrently").unwrap();
            "changed concurrently"
        } else {
            original_forcing
        };
        let kernel = (scenario == "invalid-kernel")
            .then(|| root.join("missing-kernel").to_string_lossy().into_owned());
        let result = set_fields_with_forcing(
            vec![root.to_string_lossy().into_owned()],
            vec![FieldChange {
                path: "DEF_USE_CBL_HEIGHT".into(),
                value: ".true.".into(),
            }],
            &[],
            kernel,
            None,
            Some(&prepared),
        );
        fs::set_permissions(&case, permissions).unwrap();
        if scenario == "success" {
            result.unwrap();
            let doc = colm_namelist::parse(&fs::read_to_string(&case).unwrap()).unwrap();
            assert_eq!(
                doc.get("DEF_USE_CBL_HEIGHT"),
                Some(&colm_namelist::Value::Bool(true))
            );
            assert_eq!(
                doc.get("DEF_forcing_namelist"),
                Some(&colm_namelist::Value::Str(
                    header.to_string_lossy().into_owned()
                ))
            );
            assert!(doc.get("DEF_forcing%CBL_vname").is_none());
            assert_eq!(fs::read_to_string(&header).unwrap(), updated);
        } else {
            let error = result.expect_err(scenario);
            match scenario {
                "invalid-kernel" => assert!(error.contains("missing-kernel"), "{error}"),
                "invalid-case" => assert!(error.contains("timestep"), "{error}"),
                "readonly-case" => assert!(error.contains("case.nml"), "{error}"),
                "stale-forcing" | "stale-case-reference" => {
                    assert!(error.contains("已改变"), "{error}")
                }
                _ => unreachable!(),
            }
            assert_eq!(fs::read_to_string(&case).unwrap(), expected_case);
            assert_eq!(fs::read_to_string(&header).unwrap(), expected_forcing);
        }
        assert_eq!(fs::read_to_string(&other_header).unwrap(), original_forcing);
        fs::remove_dir_all(&root).unwrap();
    }
}

#[test]
fn station_probe_forwards_samples_and_review_and_accepts_old_json() {
    let old_column: TableColumn = serde_json::from_str(r#"{"name":"TA","units":"K"}"#).unwrap();
    assert!(old_column.samples.is_empty());
    let mut json = serde_json::to_value(probe_with_shape("TA", &[("time", 10)])).unwrap();
    json.as_object_mut().unwrap().remove("columns");
    json["slots"] = serde_json::json!([{
        "index":1, "optional":false, "meaning":"air temperature", "guessed":"TA",
        "units":"K", "wants":"K"
    }]);
    let old: Probe = serde_json::from_value(json.clone()).unwrap();
    assert!(old.columns.is_empty() && old.slots[0].review.is_empty());
    json["columns"] = serde_json::json!([{
        "name":"TA","units":null,"min":14.0,"max":273.0,"median":143.5,"count":4,
        "samples":[272.0,null,273.0,14.0,15.0],
        "min_row":4, "max_row":3, "missing":0, "invalid":1, "first_invalid":2,
        "scale_groups":[{"slot":1,"unit":"K","count":2,"row":1,"value":272.0},
                        {"slot":1,"unit":"degC","count":2,"row":4,"value":14.0}]
    }]);
    let slot = &mut json["slots"][0];
    slot["units_inferred"] = serde_json::json!(true);
    slot["height"] = serde_json::json!(2.0);
    slot["review"] = serde_json::json!(["range"]);
    let current: Probe = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(serde_json::to_value(&current).unwrap(), json);
    let mut table_slot = json["slots"][0].clone();
    table_slot["column"] = table_slot
        .as_object_mut()
        .unwrap()
        .remove("guessed")
        .unwrap();
    let parsed: TableSlot = serde_json::from_value(table_slot.clone()).unwrap();
    assert_eq!(serde_json::to_value(parsed).unwrap(), table_slot);
}

#[test]
fn humidity_fallback_only_adds_one_valid_column_and_unit() {
    let mut args = vec!["forcing-stage".to_owned()];
    append_humidity_fallback(&mut args, None).unwrap();
    for [name, unit] in [
        ["", "%"],
        ["RH", " "],
        ["RH:VPD", "%"],
        ["RH", "%+VPD"],
        ["--slot", "%"],
    ] {
        assert!(append_humidity_fallback(&mut args, Some([name.into(), unit.into()])).is_err());
    }
    assert_eq!(args, ["forcing-stage"]);
    append_humidity_fallback(&mut args, Some(["VPD 2m".into(), "kPa".into()])).unwrap();
    assert_eq!(args, ["forcing-stage", "--humidity-fallback", "VPD 2m:kPa"]);
}

#[cfg(windows)]
#[test]
fn model_paths_do_not_mix_verbatim_and_forward_slashes() {
    use std::path::Path;
    assert_eq!(
        super::forcing_dir_text(Path::new(r"\\?\C:\data\met")),
        "C:/data/met/"
    );
    assert_eq!(
        super::model_path(Path::new(r"\\?\UNC\share\folder\ozone.nc")),
        "//share/folder/ozone.nc"
    );
}
