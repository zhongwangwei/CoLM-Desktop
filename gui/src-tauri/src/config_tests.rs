use super::*;

fn set_batch(dirs: Vec<String>, path: String, value: String) -> Result<BatchWrite, String> {
    tauri::async_runtime::block_on(super::set_field_batch(dirs, path, value, None))
}

fn set_batches(dirs: Vec<String>, fields: Vec<FieldChange>) -> Result<BatchWrite, String> {
    tauri::async_runtime::block_on(super::set_fields_batch(dirs, fields, None))
}

fn set_test_spinup(dirs: Vec<String>, years: u32, repeat: u32) -> Result<BatchWrite, String> {
    super::set_spinup_blocking(dirs, years, repeat, None, None)
}

const SAMPLE: &str = "\
&nl_colm

! 用户自己的笔记 —— 保存一次不该把它冲掉
   DEF_CASE_NAME = 'CN-Cng'          ! 冬季窗口
   DEF_USE_OZONEDATA = .FALSE.
   DEF_simulation_time%start_year = 2008
   DEF_simulation_time%timestep = 1800.
   USE_SITE_topostd = .false.
/
";

#[test]
fn reading_a_case_marks_what_the_schema_knows() {
    let e = read_case(SAMPLE.into(), None).expect("parses");
    let by = |n: &str| e.iter().find(|x| x.path == n).expect(n);
    assert!(by("DEF_CASE_NAME").known);
    assert_eq!(by("DEF_CASE_NAME").group, Some("nl_colm"));
    assert!(!by("DEF_CASE_NAME").derived);
    // 上游删掉的字段。CoLM 读到会 `Cannot match namelist object name` 然后停 ——
    // 界面该在开跑前点名它，而不是让用户对着那句报错发呆。
    assert!(!by("USE_SITE_topostd").known);
}

#[test]
fn forcing_dataset_values_come_from_the_template_registry_not_the_old_schema_list() {
    // 标准模板（CMFD/ERA5/…）必须能保存、能出现在第 3 步下拉里；上游 schema 的旧 8 值
    // 不能继续当权威（本次验收 P2，F-N-07 残留）。
    for dataset in [
        "CMFD", "CMFDv2", "ERA5", "ERA5LAND", "CMIP6", "POINT", "GSWP3", "QIAN", "CLDAS", "JRA55",
        "CPL7", "GSWP2",
    ] {
        assert!(
            typed_scalar("DEF_forcing%dataset", dataset).is_ok(),
            "{dataset}"
        );
    }
    for template_name in [
        "ERA5_LEddy",
        "MPI-ESM1-2-HR_ssp585",
        "CRUJRA_local",
        "NOT_A_DATASET",
    ] {
        let error = typed_scalar("DEF_forcing%dataset", template_name)
            .unwrap_err()
            .to_string();
        assert!(error.contains("CMFD"), "{error}");
        assert!(error.contains(template_name), "{error}");
    }
    let field = colm_schema::find("DEF_forcing%dataset").expect("schema has the dataset field");
    let allowed = super::forcing_dataset_values();
    assert!(allowed.contains(&"CMFD"));
    assert!(allowed.contains(&"ERA5"));
    assert!(allowed.contains(&"CMIP6"));
    assert!(allowed.contains(&"POINT"));
    assert!(!allowed.contains(&"ERA5_LEddy"));
    assert!(!allowed.contains(&"MPI-ESM1-2-HR_ssp585"));
    assert_ne!(allowed, field.values, "schema 旧白名单不再作为权威");
}

#[test]
fn described_defaults_are_writable_fortran_literals() {
    let fields = describe_fields();
    let default = |name: &str| {
        fields
            .iter()
            .find(|field| field.name == name)
            .unwrap_or_else(|| panic!("missing {name}"))
            .default
            .as_str()
    };
    assert_eq!(default("DEF_Runoff_SCHEME"), "3");
    assert_eq!(default("DEF_USE_SNICAR"), ".false.");
    assert_eq!(default("DEF_precip_phase_discrimination_scheme"), "I");
    assert_eq!(default("DEF_SSP"), "off");
    assert_eq!(default("DEF_simulation_time%timestep"), "1800.");
    for name in [
        "DEF_BALL_BERRY_GRADM",
        "DEF_BALL_BERRY_BINTER",
        "DEF_MEDLYN_G1",
        "DEF_MEDLYN_G0",
        "DEF_WUE_LAMBDA",
    ] {
        assert_eq!(default(name), "-1.0", "{name}");
    }
    for name in [
        "DEF_TUNING_ZLND",
        "DEF_TUNING_CAPR",
        "DEF_PH_ROOT_RADIUS",
        "DEF_OZONE_KO3",
        "DEF_DS_SHORTWAVE_SIMPLE_LIMIT",
    ] {
        assert!(!default(name).is_empty(), "{name}");
    }
}

#[test]
fn unknown_fields_names_the_ones_colm_would_reject() {
    // USE_SITE_topostd 与 USE_SITE_BVIC 都在上游自己发布的单点示例
    // run/examples/SiteSYSUAtmos_IGBP_VG.nml 里，而两者都已从
    // MOD_Namelist.F90 删除 —— 那个示例现在根本跑不了。
    let u = unknown_fields(SAMPLE.into()).expect("parses");
    assert_eq!(u, ["USE_SITE_topostd"]);

    let pft =
        unknown_fields("&nl_colm\n DEF_PFT_C3C4(15)=0\n DEF_PFT_C3C4(80)=0\n/\n".into()).unwrap();
    assert_eq!(pft, ["DEF_PFT_C3C4(80)"], "only slots 1..=79 are valid");

    // 数组元素形式：schema 只登记基名，不能把合法的 `DEF_LC_BETA(10)` 报成 CoLM 不认识（F-R-04）。
    let indexed = unknown_fields(
        "&nl_colm\n DEF_LC_BETA(10)=0.5\n DEF_forcing%fprefix(1)='a.nc'\n/\n".into(),
    )
    .unwrap();
    assert_eq!(indexed, Vec::<String>::new());
    // 基名也不认识的才该报。
    let unknown_indexed = unknown_fields("&nl_colm\n DEF_NOT_A_FIELD(1)=0\n/\n".into()).unwrap();
    assert_eq!(unknown_indexed, ["DEF_NOT_A_FIELD(1)"]);
}

#[test]
fn changing_one_field_leaves_every_other_line_byte_identical() {
    // colm-namelist 的往返保证。用户的注释与对齐是他们自己的东西。
    let out = set_field(SAMPLE.into(), "DEF_CASE_NAME".into(), "CN-Cng-wet".into()).expect("sets");
    let differing: Vec<usize> = SAMPLE
        .lines()
        .zip(out.lines())
        .enumerate()
        .filter(|(_, (a, b))| a != b)
        .map(|(i, _)| i + 1)
        .collect();
    assert_eq!(differing.len(), 1, "changed lines: {differing:?}");
    assert_eq!(SAMPLE.lines().count(), out.lines().count());
    assert!(out.contains("'CN-Cng-wet'"));
    // 行尾注释还在
    assert!(out.contains("! 冬季窗口"));
}

#[test]
fn a_value_of_the_wrong_type_is_refused_before_it_reaches_the_file() {
    // 前端只送字符串；类型由 schema 决定。送错了要在这里就被拦下，
    // 而不是写进文件、等 CoLM 跑起来才报。
    let e = set_field(
        SAMPLE.into(),
        "DEF_simulation_time%start_year".into(),
        "早点".into(),
    )
    .unwrap_err();
    assert!(e.contains("integer"), "{e}");
    let e = set_field(SAMPLE.into(), "DEF_USE_OZONEDATA".into(), "yes".into()).unwrap_err();
    assert!(e.contains("logical"), "{e}");
    let e = set_field(
        SAMPLE.into(),
        "DEF_simulation_time%timestep".into(),
        "half".into(),
    )
    .unwrap_err();
    assert!(e.contains("real"), "{e}");
    let e = set_field(
        SAMPLE.into(),
        "DEF_simulation_time%timestep".into(),
        "NaN".into(),
    )
    .unwrap_err();
    assert!(e.contains("finite"), "{e}");
}

#[test]
fn material_case_csv_values_reject_nonfinite_and_malformed_numbers() {
    for field in [] {
        assert!(!colm_model::is_model_field(field));
        let input = format!("&nl_colm\n{field}=''\n/\n");
        for invalid in ["NaN", "1,inf", "1,,2", "1,unknown"] {
            assert!(set_field(input.clone(), field.into(), invalid.into())
                .unwrap_err()
                .contains("finite numbers"));
        }
        for valid in ["", "1", "1.0,-2.5,1D-3"] {
            set_field(input.clone(), field.into(), valid.into()).unwrap();
        }
    }
}

#[test]
fn a_real_keeps_the_spelling_it_was_given() {
    // 1800. 与 1800.0 与 1.8e3 在 Fortran 里等价，但往返要还原用户写的那种，
    // 否则每次保存都改写一遍用户没动过的写法。
    for spelling in ["3600.", "3600.0", "3.6e3"] {
        let out = set_field(
            SAMPLE.into(),
            "DEF_simulation_time%timestep".into(),
            spelling.into(),
        )
        .expect("sets");
        assert!(out.contains(spelling), "{spelling} not found in output");
    }
}

#[test]
fn a_string_longer_than_the_declared_length_is_refused() {
    // DEF_CASE_NAME 是 character(len=256)。超长会被 Fortran 悄悄截断，
    // 于是产物目录名与用户以为的不同 —— 在这里拦下说得清楚得多。
    let long = "x".repeat(300);
    let e = set_field(SAMPLE.into(), "DEF_CASE_NAME".into(), long).unwrap_err();
    assert!(e.contains("256"), "{e}");
}

#[test]
fn case_name_must_not_be_a_path() {
    let too_long = "界".repeat(86);
    for name in [
        "../escape",
        "/tmp/escape",
        "C:\\escape",
        "nested/case",
        " case",
        "case ",
        "bad\ncase",
        too_long.as_str(),
    ] {
        let e = set_field(SAMPLE.into(), "def_case_name".into(), name.into()).unwrap_err();
        assert!(e.contains("DEF_CASE_NAME"), "{name:?}: {e}");
    }
}

#[test]
fn setting_a_field_the_file_does_not_have_is_an_error_not_an_append() {
    // 静默追加会写出一个同名字段出现两次的文件，Fortran 取最后一个，
    // 而用户在界面上看到的是第一个。
    let e = set_field(SAMPLE.into(), "DEF_HIST_FREQ".into(), "HOURLY".into()).unwrap_err();
    assert!(e.contains("no such field"), "{e}");
}

/// 造 n 个算例目录，每个一份 case.nml。`tag` 让各测试互不干扰 ——
/// 本项目没有引入 tempfile，与 `sites_tests` 一样自己套一层。
fn batch(tag: &str, texts: &[&str]) -> Vec<String> {
    let tmp = std::env::temp_dir().join(format!("colm-batch-{tag}"));
    let _ = std::fs::remove_dir_all(&tmp);
    batch_in(&tmp, texts)
}

fn batch_in(tmp: &std::path::Path, texts: &[&str]) -> Vec<String> {
    texts
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let d = tmp.join(format!("case{i}"));
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("case.nml"), t).unwrap();
            d.display().to_string()
        })
        .collect()
}

fn pft_test_kernel(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("colm-pft-kernel-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut hashes = serde_json::Map::new();
    for program in colm_kernel::manifest::PROGRAMS {
        let bytes = format!("fake {program}");
        std::fs::write(
            dir.join(colm_kernel::manifest::program_file(program)),
            bytes.as_bytes(),
        )
        .unwrap();
        hashes.insert(
            program.into(),
            serde_json::Value::String(colm_kernel::manifest::sha256_hex(bytes.as_bytes())),
        );
    }
    let manifest = serde_json::json!({
        "schema": 1,
        "preset": "pft-test",
        "platform": std::env::consts::OS,
        "colm_git_sha": "test",
        "generator_args": "SinglePoint LULC_IGBP CaMaOFF CROPOFF",
        "build_profile": "debug",
        "macros": ["SinglePoint", "LULC_IGBP", "URBAN_MODEL"],
        "built_with": "test",
        "netcdf_c": "test",
        "netcdf_fortran": "test",
        "hdf5": "",
        "sha256": hashes,
    });
    std::fs::write(
        dir.join("manifest.json"),
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();
    dir
}

const NML_A: &str = "&nl_colm\n   DEF_simulation_time%start_year = 2002\n   DEF_simulation_time%end_year = 2013\n   DEF_HIST_FREQ = 'HOURLY'\n/\n";
const NML_B: &str = "&nl_colm\n   DEF_simulation_time%start_year = 2005\n   DEF_simulation_time%end_year = 2008\n   DEF_HIST_FREQ = 'DAILY'\n/\n";

#[test]
fn one_change_lands_in_every_case_of_the_batch() {
    // 勾了 20 个站点是要配"这一次运行"，不是配其中第一个。只改第一个的话，
    // 另外 19 个会带着未改的配置跑完，而界面上看不出任何异常。
    let dirs = batch("every", &[NML_A, NML_B]);
    let r = set_batch(dirs.clone(), "DEF_HIST_FREQ".into(), "MONTHLY".into()).unwrap();
    assert_eq!(r.written, 2);
    for d in &dirs {
        let t = std::fs::read_to_string(std::path::Path::new(d).join("case.nml")).unwrap();
        assert!(t.contains("MONTHLY"), "{d} 没被改到：{t}");
    }
    // 回传的是代表算例（第一个）的新内容，前端拿它继续显示。
    assert!(r.text.contains("MONTHLY"));
    assert!(r.text.contains("2002"), "代表算例应当是第一个");
}

#[test]
fn related_changes_land_atomically_in_every_case() {
    let dirs = batch("related", &[NML_A, NML_B]);
    let topo = std::env::temp_dir().join("colm-batch-related-topography");
    std::fs::create_dir_all(&topo).unwrap();
    let r = set_batches(
        dirs.clone(),
        vec![
            FieldChange {
                path: "DEF_USE_Forcing_Downscaling".into(),
                value: ".true.".into(),
            },
            FieldChange {
                path: "DEF_USE_Forcing_Downscaling_Simple".into(),
                value: ".false.".into(),
            },
            FieldChange {
                path: "DEF_DS_HiresTopographyDataDir".into(),
                value: topo.display().to_string(),
            },
        ],
    )
    .unwrap();
    assert_eq!(r.written, 2);
    for d in &dirs {
        let text = std::fs::read_to_string(std::path::Path::new(d).join("case.nml")).unwrap();
        assert!(text.contains("DEF_USE_Forcing_Downscaling = .true."));
        assert!(text.contains("DEF_USE_Forcing_Downscaling_Simple = .false."));
        assert!(text.contains(&format!(
            "DEF_DS_HiresTopographyDataDir = '{}'",
            topo.display()
        )));
    }
}

#[test]
fn runtime_contracts_are_checked_before_batch_write() {
    let dirs = batch(
        "contract-material",
        &["&nl_colm\n DEF_USE_ISOTOPE=.true.\n DEF_USE_Campbell_SOIL_MODEL=.true.\n/\n"],
    );
    let before = std::fs::read_to_string(std::path::Path::new(&dirs[0]).join("case.nml")).unwrap();
    let err = set_batch(dirs.clone(), "DEF_HIST_FREQ".into(), "MONTHLY".into()).unwrap_err();
    assert!(
        err.contains("示踪与物质输运") && err.contains("van Genuchten"),
        "{err}"
    );
    assert_eq!(
        std::fs::read_to_string(std::path::Path::new(&dirs[0]).join("case.nml")).unwrap(),
        before
    );

    let dirs = batch(
        "contract-lct",
        &["&nl_colm\n DEF_USE_LCT=.true.\n DEF_USE_PFT=.true.\n DEF_USE_PC=.false.\n/\n"],
    );
    let err = set_batch(dirs, "DEF_HIST_FREQ".into(), "MONTHLY".into()).unwrap_err();
    assert!(err.contains("DEF_USE_LCT"), "{err}");

    // 水同位素属于通用 MATERIAL，不依赖 BGC；只有 CH4 需要 PFT/PC 的碳氮池。变饱和流下要一份正的
    // 含水层混合水量。
    let dirs = batch(
        "contract-isotope",
        &["&nl_colm\n DEF_USE_ISOTOPE=.true.\n DEF_MT_AQUIFER_MIXING_WATER_MM=1000.\n/\n"],
    );
    set_batch(dirs, "DEF_HIST_FREQ".into(), "MONTHLY".into()).unwrap();

    let dirs = batch(
        "contract-urban-pc",
        &["&nl_colm\n SITE_fsitedata='site.nc'\n DEF_USE_LCT=.false.\n DEF_USE_PC=.true.\n DEF_URBAN_RUN=.true.\n DEF_URBAN_type_scheme=2\n/\n"],
    );
    set_batch(dirs, "DEF_HIST_FREQ".into(), "MONTHLY".into()).unwrap();
}

#[test]
fn stomatal_tuning_rejects_inactive_or_unsafe_values() {
    let dirs = batch(
        "stomatal-inactive",
        &["&nl_colm\n DEF_USE_MEDLYNST=.false.\n DEF_USE_WUEST=.false.\n/\n"],
    );
    let before = std::fs::read_to_string(std::path::Path::new(&dirs[0]).join("case.nml")).unwrap();
    let err = set_batch(dirs.clone(), "DEF_MEDLYN_G1".into(), "4.0".into()).unwrap_err();
    assert!(err.contains("Medlyn"), "{err}");
    assert_eq!(
        std::fs::read_to_string(std::path::Path::new(&dirs[0]).join("case.nml")).unwrap(),
        before
    );

    set_batches(
        dirs,
        vec![
            FieldChange {
                path: "DEF_USE_MEDLYNST".into(),
                value: ".true.".into(),
            },
            FieldChange {
                path: "DEF_USE_WUEST".into(),
                value: ".false.".into(),
            },
            FieldChange {
                path: "DEF_MEDLYN_G1".into(),
                value: "4.0".into(),
            },
        ],
    )
    .expect("scheme and its coefficients are one valid atomic edit");

    let conflict =
        colm_namelist::parse("&nl_colm\n DEF_USE_MEDLYNST=.true.\n DEF_USE_WUEST=.true.\n/\n")
            .unwrap();
    let err = super::validate_runtime_contract(&conflict, &std::env::temp_dir(), None).unwrap_err();
    assert!(err.contains("不能同时开启"), "{err}");

    for (tag, field, value) in [
        ("gradm", "DEF_BALL_BERRY_GRADM", "1.6"),
        ("binter", "DEF_BALL_BERRY_BINTER", "-0.1"),
        ("g1", "DEF_MEDLYN_G1", "-0.1"),
        ("g0", "DEF_MEDLYN_G0", "NaN"),
        ("lambda", "DEF_WUE_LAMBDA", "0.0"),
    ] {
        let text = format!("&nl_colm\n {field}={value}\n/\n");
        let doc = colm_namelist::parse(&text).unwrap();
        let err = super::validate_runtime_contract(&doc, &std::env::temp_dir(), None).unwrap_err();
        assert!(err.contains(field), "{tag}: {err}");
    }
}

#[test]
fn every_model_fatal_runtime_combination_is_rejected_before_write() {
    for (tag, text, expected) in [
        (
            "bgc-lct",
            "&nl_colm\n DEF_USE_BGC=.true.\n/\n",
            "PFT 或 DEF_USE_PC",
        ),
        (
            "methane-no-bgc",
            "&nl_colm\n DEF_USE_LCT=.false.\n DEF_USE_PFT=.true.\n DEF_USE_METHANE=.true.\n/\n",
            "甲烷输运",
        ),
        (
            "material-campbell",
            "&nl_colm\n DEF_USE_LCT=.false.\n DEF_USE_PFT=.true.\n DEF_USE_BGC=.true.\n DEF_USE_ISOTOPE=.true.\n DEF_USE_Campbell_SOIL_MODEL=.true.\n/\n",
            "van Genuchten",
        ),
        (
            "material-negative",
            "&nl_colm\n DEF_USE_ISOTOPE=.true.\n DEF_MT_AQUIFER_MIXING_WATER_MM=1000.\n DEF_MT_BALANCE_ABORT_NBAD=-1\n/\n",
            "非负整数",
        ),
        (
            "material-relative-humidity",
            "&nl_colm\n DEF_USE_ISOTOPE=.true.\n DEF_MT_AQUIFER_MIXING_WATER_MM=1000.\n DEF_ISO_CG_RELHUM_MAX=1.0\n/\n",
            "严格位于 0 与 1",
        ),
        (
            "material-snow-equilibrium",
            "&nl_colm\n DEF_USE_ISOTOPE=.true.\n DEF_MT_AQUIFER_MIXING_WATER_MM=1000.\n DEF_ISO_SNOWMELT_EQUILIBRATION=1.1\n/\n",
            "SNOWMELT_EQUILIBRATION",
        ),
        (
            "material-canopy-equilibrium",
            "&nl_colm\n DEF_USE_ISOTOPE=.true.\n DEF_MT_AQUIFER_MIXING_WATER_MM=1000.\n DEF_ISO_CANOPY_EQUILIBRATION=-0.1\n/\n",
            "CANOPY_EQUILIBRATION",
        ),
        (
            "material-sublimation-skin",
            "&nl_colm\n DEF_USE_ISOTOPE=.true.\n DEF_MT_AQUIFER_MIXING_WATER_MM=1000.\n DEF_ISO_SUBL_SKIN_MM=-0.1\n/\n",
            "SUBL_SKIN_MM",
        ),
        (
            "material-supersaturation",
            "&nl_colm\n DEF_USE_ISOTOPE=.true.\n DEF_MT_AQUIFER_MIXING_WATER_MM=1000.\n DEF_ISO_ICE_SUPERSAT_SLOPE=-0.1\n/\n",
            "ICE_SUPERSAT_SLOPE",
        ),
        (
            "timestep-zero",
            "&nl_colm\n DEF_simulation_time%timestep=0.0\n/\n",
            "1 到 3600 之间的整秒数",
        ),
        (
            "timestep-too-long",
            "&nl_colm\n DEF_simulation_time%timestep=7200.0\n/\n",
            "1 到 3600 之间的整秒数",
        ),
        (
            "lulcc-site",
            "&nl_colm\n SITE_fsitedata='site.nc'\n DEF_USE_LULCC=.true.\n/\n",
            "SinglePoint",
        ),
        (
            "lulcc-bgc",
            "&nl_colm\n DEF_USE_LCT=.false.\n DEF_USE_PFT=.true.\n DEF_USE_BGC=.true.\n DEF_USE_LULCC=.true.\n/\n",
            "USGS 或 BGC",
        ),
        (
            "lulcc-regional-routing",
            "&nl_colm\n DEF_USE_LULCC=.true.\n DEF_UnitCatchment_regional=.true.\n/\n",
            "DEF_UnitCatchment_regional",
        ),
        (
            "urban-bgc-site",
            "&nl_colm\n SITE_fsitedata='site.nc'\n DEF_USE_LCT=.true.\n DEF_URBAN_RUN=.true.\n DEF_URBAN_type_scheme=2\n DEF_USE_BGC=.true.\n/\n",
            "DEF_USE_BGC 需要 DEF_USE_PFT 或 DEF_USE_PC",
        ),
    ] {
        let dirs = batch(tag, &[text]);
        let err = set_batch(dirs, "DEF_HIST_FREQ".into(), "MONTHLY".into())
            .unwrap_err();
        assert!(err.contains(expected), "{tag}: {err}");
    }
}

#[test]
fn compile_time_classification_and_crop_constraints_use_kernel_facts() {
    let dir = std::env::temp_dir();
    let lulcc = colm_namelist::parse("&nl_colm\n DEF_USE_LULCC=.true.\n/\n").unwrap();
    let err = super::validate_runtime_contract(
        &lulcc,
        &dir,
        Some(super::KernelFacts {
            single: false,
            usgs: true,
            crop: false,
            catchment: false,
            grid_river: false,
        }),
    )
    .unwrap_err();
    assert!(err.contains("USGS"), "{err}");

    let crop = colm_namelist::parse("&nl_colm\n/\n").unwrap();
    let err = super::validate_runtime_contract(
        &crop,
        &dir,
        Some(super::KernelFacts {
            single: false,
            usgs: false,
            crop: true,
            catchment: false,
            grid_river: false,
        }),
    )
    .unwrap_err();
    assert!(err.contains("CROP") && err.contains("BGC"), "{err}");
}

#[test]
fn crop_management_runtime_files_are_checked_before_write() {
    let root = std::env::temp_dir().join(format!("colm-crop-runtime-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("crop")).unwrap();
    let ndep = root.join("ndep/fndep_colm_hist_simyr1849-2006_1.9x2.5_c100428.nc");
    std::fs::create_dir_all(ndep.parent().unwrap()).unwrap();
    std::fs::write(ndep, []).unwrap();
    let facts = Some(super::KernelFacts {
        single: true,
        usgs: false,
        crop: true,
        catchment: false,
        grid_river: false,
    });
    let doc = |fields: &str| {
        colm_namelist::parse(&format!(
            "&nl_colm\n DEF_USE_LCT=.false.\n DEF_USE_PFT=.true.\n DEF_USE_BGC=.true.\n DEF_USE_NITRIF=.false.\n DEF_dir_runtime='{}'\n {fields}\n/\n",
            root.display()
        ))
        .unwrap()
    };

    super::validate_runtime_contract(
        &doc(
            "DEF_TUNING_CROP_PLANTING_DAY=120.\n DEF_USE_FERT=.false.\n DEF_USE_IRRIGATION=.false.",
        ),
        &root,
        facts,
    )
    .unwrap();

    let err = super::validate_runtime_contract(
        &doc("DEF_USE_FERT=.false.\n DEF_USE_IRRIGATION=.false."),
        &root,
        facts,
    )
    .unwrap_err();
    assert!(err.contains("CROP 播种日期"), "{err}");
    let runtime_crop = doc("DEF_USE_CROP=.true.\n DEF_TUNING_CROP_PLANTING_DAY=0\n DEF_USE_FERT=.false.\n DEF_USE_IRRIGATION=.false.");
    let err = super::validate_runtime_contract(&runtime_crop, &root, None).unwrap_err();
    assert!(err.contains("CROP 播种日期"), "{err}");
    std::fs::write(
        root.join(".colm-desktop.json"),
        r#"{"engine":"fortran","crop":true}"#,
    )
    .unwrap();
    let err = super::validate_runtime_contract(&doc("DEF_TUNING_CROP_PLANTING_DAY=0"), &root, None)
        .unwrap_err();
    assert!(err.contains("CROP 播种日期"), "{err}");
    std::fs::write(root.join("crop/plantdt-colm-64cfts-rice2_fillcoast.nc"), []).unwrap();

    let source_one = doc("DEF_USE_FERT=.true.\n DEF_USE_IRRIGATION=.false.\n DEF_FERT_SOURCE=1");
    let err = super::validate_runtime_contract(&source_one, &root, facts).unwrap_err();
    assert!(err.contains("fertnitro_fillcoast.nc"), "{err}");
    std::fs::write(root.join("crop/fertnitro_fillcoast.nc"), []).unwrap();
    super::validate_runtime_contract(&source_one, &root, facts).unwrap();

    let source_two = doc("DEF_USE_FERT=.true.\n DEF_USE_IRRIGATION=.false.\n DEF_FERT_SOURCE=2");
    let err = super::validate_runtime_contract(&source_two, &root, facts).unwrap_err();
    assert!(err.contains("fertilizer_2015soc.nc"), "{err}");
    std::fs::write(root.join("crop/fertilizer_2015soc.nc"), []).unwrap();
    super::validate_runtime_contract(&source_two, &root, facts).unwrap();

    let allocation_one =
        doc("DEF_USE_FERT=.false.\n DEF_USE_IRRIGATION=.true.\n DEF_IRRIGATION_ALLOCATION=1");
    let err = super::validate_runtime_contract(&allocation_one, &root, facts).unwrap_err();
    assert!(
        err.contains("surfdata_irrigation_method_96x144.nc"),
        "{err}"
    );
    std::fs::write(root.join("crop/surfdata_irrigation_method_96x144.nc"), []).unwrap();
    super::validate_runtime_contract(&allocation_one, &root, facts).unwrap();

    let allocation_three =
        doc("DEF_USE_FERT=.false.\n DEF_USE_IRRIGATION=.true.\n DEF_IRRIGATION_ALLOCATION=3");
    let err = super::validate_runtime_contract(&allocation_three, &root, facts).unwrap_err();
    assert!(err.contains("surfdata_irrigation_allocation.nc"), "{err}");
    std::fs::write(root.join("crop/surfdata_irrigation_allocation.nc"), []).unwrap();
    super::validate_runtime_contract(&allocation_three, &root, facts).unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn bgc_runtime_contract_checks_selected_ndep_nitrif_and_fire_inputs() {
    let root = std::env::temp_dir().join(format!("colm-bgc-contract-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let doc = |fields: &str| {
        colm_namelist::parse(&format!(
            "&nl_colm\n DEF_USE_LCT=.false.\n DEF_USE_PFT=.true.\n DEF_USE_PC=.false.\n DEF_USE_BGC=.true.\n DEF_dir_runtime='{}'\n {fields}\n/\n",
            root.display()
        ))
        .unwrap()
    };

    let err =
        super::validate_runtime_contract(&doc("DEF_USE_NITRIF=.false."), &root, None).unwrap_err();
    assert!(err.contains("氮沉降"), "{err}");
    let annual = root.join("ndep/fndep_colm_hist_simyr1849-2006_1.9x2.5_c100428.nc");
    std::fs::create_dir_all(annual.parent().unwrap()).unwrap();
    std::fs::write(annual, []).unwrap();
    super::validate_runtime_contract(&doc("DEF_USE_NITRIF=.false."), &root, None).unwrap();

    let monthly = root.join("ndep/fndep_colm_monthly.nc");
    let err = super::validate_runtime_contract(
        &doc("DEF_NDEP_FREQUENCY=2\n DEF_USE_NITRIF=.false."),
        &root,
        None,
    )
    .unwrap_err();
    assert!(err.contains("fndep_colm_monthly.nc"), "{err}");
    std::fs::write(monthly, []).unwrap();

    let err = super::validate_runtime_contract(
        &doc("DEF_NDEP_FREQUENCY=2\n DEF_USE_NITRIF=.false.\n DEF_USE_FIRE=.true."),
        &root,
        None,
    )
    .unwrap_err();
    assert!(err.contains("abm_colm_double_fillcoast.nc"), "{err}");
    for name in [
        "fire/abm_colm_double_fillcoast.nc",
        "fire/peatf_colm_360x720_c100428.nc",
        "fire/gdp_colm_360x720_c100428.nc",
        "fire/colmforc.Li_2017_HYDEv3.2_CMIP6_hdm_0.5x0.5_AVHRR_simyr1850-2016_c180202.nc",
        "fire/clmforc.Li_2012_climo1995-2011.T62.lnfm_Total_c140423.nc",
    ] {
        let file = root.join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, []).unwrap();
    }
    super::validate_runtime_contract(
        &doc("DEF_NDEP_FREQUENCY=2\n DEF_USE_NITRIF=.false.\n DEF_USE_FIRE=.true."),
        &root,
        None,
    )
    .unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn child_paths_are_not_written_to_inactive_cases_in_a_batch() {
    let on = "&nl_colm
 DEF_USE_SoilInit=.true.
 DEF_file_SoilInit='null'
/
";
    let off = "&nl_colm
 DEF_USE_SoilInit=.false.
/
";
    let dirs = batch("mixed-path", &[on, off]);
    let file = std::path::Path::new(&dirs[0]).join("soil-init.nc");
    std::fs::write(&file, "stub").unwrap();
    let err = set_batch(dirs, "DEF_file_SoilInit".into(), file.display().to_string()).unwrap_err();
    assert!(err.contains("case1") && err.contains("土壤初始场"), "{err}");
}

#[test]
fn enabled_picker_paths_must_exist_and_match_kind() {
    let dir = batch("contract-path", &[NML_A]).remove(0);
    let missing = std::env::temp_dir().join("colm-missing-soil-init.nc");
    let err = set_batches(
        vec![dir.clone()],
        vec![
            FieldChange {
                path: "DEF_USE_SoilInit".into(),
                value: ".true.".into(),
            },
            FieldChange {
                path: "DEF_file_SoilInit".into(),
                value: missing.display().to_string(),
            },
        ],
    )
    .unwrap_err();
    assert!(err.contains("DEF_file_SoilInit"), "{err}");

    let file = std::path::Path::new(&dir).join("soil-init.nc");
    std::fs::write(&file, "stub").unwrap();
    set_batches(
        vec![dir],
        vec![
            FieldChange {
                path: "DEF_USE_SoilInit".into(),
                value: ".true.".into(),
            },
            FieldChange {
                path: "DEF_file_SoilInit".into(),
                value: file.display().to_string(),
            },
        ],
    )
    .unwrap();
}

#[test]
fn write_all_rolls_back_files_already_written_on_late_failure() {
    let dirs = batch("write-rollback", &[NML_A, NML_B]);
    let first = std::path::Path::new(&dirs[0]).join("case.nml");
    let second = std::path::Path::new(&dirs[1]).join("case.nml");
    let before = std::fs::read_to_string(&first).unwrap();
    let original_permissions = std::fs::metadata(&second).unwrap().permissions();
    let mut perms = original_permissions.clone();
    perms.set_readonly(true);
    std::fs::set_permissions(&second, perms).unwrap();

    let err = super::write_all(&[
        (dirs[0].clone(), "first was changed".into()),
        (dirs[1].clone(), "second cannot be changed".into()),
    ])
    .unwrap_err();

    std::fs::set_permissions(&second, original_permissions).unwrap();
    assert!(err.contains("case.nml"), "{err}");
    assert_eq!(std::fs::read_to_string(first).unwrap(), before);
}

#[test]
fn a_batch_write_that_cannot_finish_writes_nothing() {
    // 半批配置好的算例与整批配置好的在界面上长得一样，而它们跑出来的
    // 东西不一样 —— 所以宁可一份都不写。
    let dirs = batch("nothing", &[NML_A, "&nl_colm\n   这不是 namelist"]);
    let before = std::fs::read_to_string(std::path::Path::new(&dirs[0]).join("case.nml")).unwrap();
    let e = set_batch(dirs.clone(), "DEF_HIST_FREQ".into(), "MONTHLY".into())
        .expect_err("坏文件必须让整批失败");
    assert!(e.contains("case1"), "错误要说清是哪一个：{e}");
    assert_eq!(
        std::fs::read_to_string(std::path::Path::new(&dirs[0]).join("case.nml")).unwrap(),
        before,
        "第一个算例不该被动过"
    );
}

#[test]
fn wizard_fields_are_written_together() {
    let dir = batch("wizard", &[SAMPLE]).remove(0);
    let runtime = std::path::Path::new(&dir).join("runtime");
    let ndep = runtime.join("ndep/fndep_colm_hist_simyr1849-2006_1.9x2.5_c100428.nc");
    std::fs::create_dir_all(ndep.parent().unwrap()).unwrap();
    std::fs::write(ndep, []).unwrap();
    super::apply_fields(
        &dir,
        &[
            FieldChange {
                path: "DEF_USE_PFT".into(),
                value: ".true.".into(),
            },
            FieldChange {
                path: "DEF_USE_LCT".into(),
                value: ".false.".into(),
            },
            FieldChange {
                path: "DEF_USE_BGC".into(),
                value: ".true.".into(),
            },
            FieldChange {
                path: "DEF_USE_NITRIF".into(),
                value: ".false.".into(),
            },
            FieldChange {
                path: "DEF_dir_runtime".into(),
                value: runtime.display().to_string(),
            },
            FieldChange {
                path: "DEF_USE_METHANE".into(),
                value: ".true.".into(),
            },
            FieldChange {
                path: "DEF_SOLUTE_NAMES".into(),
                value: "Cl".into(),
            },
            FieldChange {
                path: "DEF_METHANE_PARAM_FILE".into(),
                value: "standard_methane_parameter.nml".into(),
            },
            FieldChange {
                path: "DEF_SOLUTE_PARAM_FILES".into(),
                value: "Cl:standard_chloride_parameter.nml".into(),
            },
        ],
    )
    .unwrap();
    let text = std::fs::read_to_string(std::path::Path::new(&dir).join("case.nml")).unwrap();
    let doc = colm_namelist::parse(&text).unwrap();
    for (name, value) in [
        ("DEF_USE_PFT", ".true."),
        ("DEF_USE_LCT", ".false."),
        ("DEF_USE_BGC", ".true."),
        ("DEF_USE_METHANE", ".true."),
        ("DEF_METHANE_PARAM_FILE", "'standard_methane_parameter.nml'"),
        ("DEF_SOLUTE_NAMES", "'Cl'"),
        (
            "DEF_SOLUTE_PARAM_FILES",
            "'Cl:standard_chloride_parameter.nml'",
        ),
    ] {
        assert_eq!(doc.get(name).unwrap().to_string(), value, "{name}");
    }
}

#[test]
fn methane_wizard_stages_safe_single_point_parameters() {
    let dir = batch("wizard-ch4", &[SAMPLE]).remove(0);
    super::apply_fields(
        &dir,
        &[FieldChange {
            path: "DEF_METHANE_PARAM_FILE".into(),
            value: "standard_methane_parameter.nml".into(),
        }],
    )
    .unwrap();
    let ch4 =
        std::fs::read_to_string(std::path::Path::new(&dir).join("standard_methane_parameter.nml"))
            .unwrap();
    assert!(ch4.contains("DEF_METHANE%inundation_mode  = 'wetwat'"));
    assert!(ch4.contains("DEF_METHANE%enable_rice_paddy = .false."));
    assert!(ch4.contains("DEF_METHANE%use_spatial_ph   = .false."));
    assert!(ch4.contains("DEF_METHANE%write_ch4_history = .true."));
}

#[test]
fn existing_case_material_defaults_commit_only_after_candidate_validation() {
    for (family, kind, filename) in [
        ("Cl", "solute", "standard_chloride_parameter.nml"),
        ("CH4", "gas", "standard_methane_parameter.nml"),
    ] {
        // 材质字段住在 `&nl_colm_material`；建例的后端（colm-case）只写 `&nl_colm`，
        // 所以这里按真实算例补上新组，`colm_model` 的插入才找得到落点。
        let case_text = format!("{SAMPLE}&nl_colm_material\n/\n");
        let dirs = batch(
            &format!("existing-material-{family}"),
            &[case_text.as_str(), case_text.as_str()],
        );
        let source = std::path::Path::new(&dirs[0]);
        let work = std::path::Path::new(&dirs[1]);
        // 已经建好的算例带着建例时生成的标准参数文件（甲烷用 wetwat 这类安全缺省）；
        // 预览会把它连同 case.nml 一起复制过去，提交时只校验、不重写用户已有的文件。
        if kind == "gas" {
            super::stage_methane_parameter(&dirs[0], None).unwrap();
        } else {
            super::stage_solute_parameter(
                &dirs[0],
                "standard_chloride_parameter.nml",
                super::STANDARD_PARAM_TEMPLATES
                    .iter()
                    .find(|(name, _)| *name == "standard_chloride_parameter.nml")
                    .unwrap()
                    .1,
                (None, None),
            )
            .unwrap();
        }
        let defaults = std::fs::read(source.join(filename)).unwrap();
        let registry = colm_model::Registry::open(work.join("registry")).unwrap();
        let official = registry
            .install_official(colm_model::CodeRef {
                kind: colm_model::CodeKind::Official,
                workspace: None,
                commit: None,
                source_sha256: "a".repeat(64),
            })
            .unwrap();
        let runtime = work.join("runtime");
        std::fs::create_dir_all(runtime.join("ndep")).unwrap();
        std::fs::write(
            runtime.join("ndep/fndep_colm_hist_simyr1849-2006_1.9x2.5_c100428.nc"),
            [],
        )
        .unwrap();
        let mut fields = [
            ("DEF_USE_Campbell_SOIL_MODEL", ".false."),
            ("DEF_USE_VariablySaturatedFlow", ".true."),
            ("DEF_USE_PFT", ".true."),
            ("DEF_USE_LCT", ".false."),
            ("DEF_USE_BGC", ".true."),
            ("DEF_USE_NITRIF", ".false."),
        ]
        .into_iter()
        .map(|(path, value)| FieldChange {
            path: path.into(),
            value: value.into(),
        })
        .collect::<Vec<_>>();
        if kind == "gas" {
            fields.push(FieldChange {
                path: "DEF_USE_METHANE".into(),
                value: ".true.".into(),
            });
            fields.push(FieldChange {
                path: "DEF_METHANE_PARAM_FILE".into(),
                value: filename.into(),
            });
        } else {
            fields.push(FieldChange {
                path: "DEF_SOLUTE_NAMES".into(),
                value: family.into(),
            });
            fields.push(FieldChange {
                path: "DEF_SOLUTE_PARAM_FILES".into(),
                value: format!("{family}:{filename}"),
            });
        }
        fields.push(FieldChange {
            path: "DEF_dir_runtime".into(),
            value: runtime.display().to_string(),
        });
        let patches = fields
            .iter()
            .map(|f| (f.path.clone(), typed(&f.path, &f.value).unwrap()))
            .collect::<Vec<_>>();
        let candidate = registry
            .materialize_run_with_case_changes(
                &official.version,
                source,
                &work.join("preview"),
                "material-preview",
                &patches,
                &[],
            )
            .unwrap();
        let contexts = vec![candidate.run_case.display().to_string()];
        let before = std::fs::read(source.join("case.nml")).unwrap();
        let mut invalid = fields.clone();
        invalid.push(FieldChange {
            path: "DEF_simulation_time%timestep".into(),
            value: "0.0".into(),
        });
        assert!(super::set_fields_with_changes(
            vec![dirs[0].clone()],
            invalid,
            &[],
            None,
            Some(&contexts)
        )
        .is_err());
        assert_eq!(std::fs::read(source.join("case.nml")).unwrap(), before);
        // 校验失败不碰已有的参数文件。
        assert_eq!(std::fs::read(source.join(filename)).unwrap(), defaults);
        assert!(candidate.run_case.join(filename).is_file());
        super::set_fields_with_changes(vec![dirs[0].clone()], fields, &[], None, Some(&contexts))
            .unwrap();
        assert!(source.join(filename).is_file());
        let text = std::fs::read_to_string(source.join("case.nml")).unwrap();
        let doc = colm_namelist::parse(&text).unwrap();
        super::validate_runtime_contract(&doc, source, None).unwrap();
        if kind == "gas" {
            assert_eq!(character(&doc, "DEF_METHANE_PARAM_FILE"), filename);
        } else {
            assert_eq!(
                character(&doc, "DEF_SOLUTE_PARAM_FILES"),
                format!("{family}:{filename}")
            );
        }
    }
}

#[test]
fn material_staging_preserves_existing_files_when_adding_a_family() {
    let dir = batch("material-stage-preserve", &[SAMPLE]).remove(0);
    let case = std::path::Path::new(&dir);
    let existing = [
        "standard_methane_parameter.nml",
        "standard_isotope_parameter.nml",
        "standard_sediment_parameter.nml",
    ];
    for file in existing {
        std::fs::write(case.join(file), format!("! user-edited {file}\n")).unwrap();
    }
    // 上游把四种材料的文件拆成 family 字段：同位素/甲烷/泥沙各一份单文件，溶质仍是名单。
    let fields = [
        ("DEF_METHANE_PARAM_FILE", "standard_methane_parameter.nml"),
        ("DEF_ISOTOPE_PARAM_FILE", "standard_isotope_parameter.nml"),
        ("DEF_SEDIMENT_PARAM_FILE", "standard_sediment_parameter.nml"),
        (
            "DEF_SOLUTE_PARAM_FILES",
            "Cl:standard_chloride_parameter.nml",
        ),
    ]
    .into_iter()
    .map(|(path, value)| FieldChange {
        path: path.into(),
        value: value.into(),
    })
    .collect::<Vec<_>>();
    super::stage_material_parameters(&dir, &fields, None, (None, None)).unwrap();
    for file in existing {
        assert_eq!(
            std::fs::read_to_string(case.join(file)).unwrap(),
            format!("! user-edited {file}\n")
        );
    }
    let chloride = case.join("standard_chloride_parameter.nml");
    assert!(colm_namelist::parse(&std::fs::read_to_string(chloride).unwrap()).is_ok());
    // A removed default is generated again, while the other files stay untouched.
    std::fs::remove_file(case.join(existing[0])).unwrap();
    super::stage_material_parameters(&dir, &fields, None, (None, None)).unwrap();
    assert!(std::fs::read_to_string(case.join(existing[0]))
        .unwrap()
        .contains("'wetwat'"));
}

#[test]
fn material_staging_only_updates_explicit_process_parameters() {
    let dir = batch("material-stage-edits", &[SAMPLE]).remove(0);
    let case = std::path::Path::new(&dir);
    let ch4 = case.join("standard_methane_parameter.nml");
    let chloride = case.join("standard_chloride_parameter.nml");
    std::fs::write(&ch4, "&nl_colm_methane_parameter\n! custom methane settings\n DEF_METHANE%inundation_mode = 'wetwat'\n DEF_METHANE%use_spatial_ph = .true.\n/\n").unwrap();
    std::fs::write(&chloride, format!("&nl_colm_solute_parameter\n! custom chloride settings\n {SOLUTE_INIT_CONC} = 0.2\n {SOLUTE_PRECIP_CONC} = 0.3\n/\n")).unwrap();
    super::stage_methane_parameter(&dir, Some("routing")).unwrap();
    super::stage_solute_parameter(
        &dir,
        "standard_chloride_parameter.nml",
        super::STANDARD_PARAM_TEMPLATES
            .iter()
            .find(|(name, _)| *name == "standard_chloride_parameter.nml")
            .unwrap()
            .1,
        (Some("0.4"), None),
    )
    .unwrap();
    let ch4_text = std::fs::read_to_string(ch4).unwrap();
    let doc = colm_namelist::parse(&ch4_text).unwrap();
    assert_eq!(doc.get(METHANE_MODE).unwrap().to_string(), "'routing'");
    assert!(super::logical(&doc, "DEF_METHANE%use_spatial_ph"));
    assert!(ch4_text.contains("custom methane settings"));
    let chloride_text = std::fs::read_to_string(chloride).unwrap();
    let doc = colm_namelist::parse(&chloride_text).unwrap();
    assert_eq!(doc.get(SOLUTE_INIT_CONC).unwrap().to_string(), "0.4");
    assert_eq!(doc.get(SOLUTE_PRECIP_CONC).unwrap().to_string(), "0.3");
    assert!(chloride_text.contains("custom chloride settings"));
}

#[test]
fn material_staging_generates_nh4_and_no3_solute_templates() {
    // 上游 MaterialTransport 自带 NH4/NO3 溶质参数文件；向导选这两个 family 时
    // 必须像 Cl 一样把模板落到算例目录（2026-11-12）。
    let dir = batch("material-stage-nh4", &[SAMPLE]).remove(0);
    let case = std::path::Path::new(&dir);
    let fields = [FieldChange {
        path: "DEF_SOLUTE_PARAM_FILES".into(),
        value: "NH4:standard_nh4_parameter.nml,NO3:standard_no3_parameter.nml".into(),
    }];
    super::stage_material_parameters(&dir, &fields, None, (None, None)).unwrap();
    for file in ["standard_nh4_parameter.nml", "standard_no3_parameter.nml"] {
        let text = std::fs::read_to_string(case.join(file)).unwrap();
        let doc = colm_namelist::parse(&text).unwrap();
        assert_eq!(
            doc.get("DEF_SOLUTE%unit_kind").unwrap().to_string(),
            "'mass_fraction'"
        );
    }
    // 单溶质时向导浓度字段写进该文件；多溶质时无法用一个标量同时表达，模板保持缺省。
    let dir = batch("material-stage-nh4-conc", &[SAMPLE]).remove(0);
    let case = std::path::Path::new(&dir);
    let fields = [FieldChange {
        path: "DEF_SOLUTE_PARAM_FILES".into(),
        value: "NH4:standard_nh4_parameter.nml".into(),
    }];
    super::stage_material_parameters(&dir, &fields, None, (Some("0.05"), Some("0.1"))).unwrap();
    let doc = colm_namelist::parse(
        &std::fs::read_to_string(case.join("standard_nh4_parameter.nml")).unwrap(),
    )
    .unwrap();
    assert_eq!(doc.get(SOLUTE_INIT_CONC).unwrap().to_string(), "0.05");
    assert_eq!(doc.get(SOLUTE_PRECIP_CONC).unwrap().to_string(), "0.1");
}

#[test]
fn material_staging_does_not_create_arbitrary_parameter_paths() {
    let dir = batch("material-stage-paths", &[SAMPLE]).remove(0);
    super::stage_material_parameters(
        &dir,
        &[FieldChange {
            path: "DEF_SOLUTE_PARAM_FILES".into(),
            value: "CH4:custom.nml,Cl:subdir/standard_chloride_parameter.nml".into(),
        }],
        None,
        (None, None),
    )
    .unwrap();
    let case = std::path::Path::new(&dir);
    assert!(!case.join("custom.nml").exists());
    assert!(!case.join("subdir").exists());
}

#[cfg(unix)]
#[test]
fn material_staging_rejects_symlink_targets_without_writing_external_files() {
    let dir = batch("material-stage-symlink", &[SAMPLE]).remove(0);
    let case = std::path::Path::new(&dir);
    let target = case.join("user-owned.nml");
    std::fs::write(&target, "user-owned contents").unwrap();
    let link = case.join("standard_methane_parameter.nml");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    for mode in [None, Some("routing")] {
        let error = super::stage_methane_parameter(&dir, mode).unwrap_err();
        assert!(error.contains("符号链接"), "{error}");
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            "user-owned contents"
        );
    }
    std::fs::remove_file(&target).unwrap();
    assert!(super::stage_methane_parameter(&dir, None).is_err());
    assert!(!target.exists());
}

#[test]
fn expert_process_parameters_are_read_from_case_local_files() {
    let dir = batch("expert-process", &[SAMPLE]).remove(0);
    super::apply_fields(
        &dir,
        &[FieldChange {
            path: "DEF_METHANE_PARAM_FILE".into(),
            value: "standard_methane_parameter.nml".into(),
        }],
    )
    .unwrap();
    let files = process_parameter_files(dir.clone(), None).unwrap();
    let ch4 = files
        .iter()
        .find(|file| file.title == "standard_methane_parameter.nml")
        .expect("CH4 parameter file");
    assert_eq!(ch4.section, "材料");
    let q10 = ch4
        .entries
        .iter()
        .find(|entry| entry.path == "DEF_METHANE%q10methane")
        .expect("q10 methane");
    assert_eq!(q10.value, "2.0");
    assert_eq!(q10.default.as_deref(), Some("2."));
    let mode = ch4
        .entries
        .iter()
        .find(|entry| entry.path == "DEF_METHANE%inundation_mode")
        .expect("inundation mode");
    assert_eq!(mode.value, "'wetwat'");
    assert_eq!(mode.default.as_deref(), Some("'hybrid'"));
    // 没给内核时不认为有网格河湖：只给不依赖河湖的选项（这份样例不是站点，可以开动态湿地）。
    assert_eq!(mode.options, ["wetwat", "satellite", "dynamic_wtd"]);
    let biome = ch4
        .entries
        .iter()
        .find(|entry| entry.path == "DEF_METHANE%use_biome_f_methane")
        .expect("biome methane yield");
    assert_eq!(biome.value, ".true.");
    assert_eq!(biome.default.as_deref(), Some(".false."));
    let scalar = ch4
        .entries
        .iter()
        .find(|entry| entry.path == "DEF_METHANE%f_methane")
        .expect("omitted code-default scalar");
    assert!(scalar.unset);
    assert_eq!(scalar.value, "0.2");
    let hydrology = ch4
        .entries
        .iter()
        .find(|entry| entry.path == "DEF_METHANE_hydrology%vdcf")
        .expect("omitted hydrology default");
    assert!(hydrology.unset);
    assert_eq!(hydrology.default.as_deref(), Some("2."));
}

#[test]
fn expert_process_parameter_writes_only_that_case_file() {
    let dir = batch("expert-process-write", &[SAMPLE]).remove(0);
    super::apply_fields(
        &dir,
        &[FieldChange {
            path: "DEF_METHANE_PARAM_FILE".into(),
            value: "standard_methane_parameter.nml".into(),
        }],
    )
    .unwrap();
    let r = set_process_parameter_field_batch(
        vec![dir.clone()],
        "standard_methane_parameter.nml".into(),
        "DEF_METHANE%f_methane".into(),
        "0.25".into(),
    )
    .unwrap();
    assert_eq!(r.written, 1);
    let text =
        std::fs::read_to_string(std::path::Path::new(&dir).join("standard_methane_parameter.nml"))
            .unwrap();
    assert!(text.contains("DEF_METHANE%f_methane = 0.25"));
    assert!(
        std::fs::read_to_string(std::path::Path::new(&dir).join("case.nml"))
            .unwrap()
            .contains("CN-Cng")
    );
}

#[test]
fn expert_process_parameter_batch_write_updates_all_cases() {
    let dirs = batch("expert-process-batch-write", &[SAMPLE, SAMPLE]);
    for dir in &dirs {
        super::apply_fields(
            dir,
            &[FieldChange {
                path: "DEF_METHANE_PARAM_FILE".into(),
                value: "standard_methane_parameter.nml".into(),
            }],
        )
        .unwrap();
    }
    let r = set_process_parameter_field_batch(
        dirs.clone(),
        "standard_methane_parameter.nml".into(),
        "DEF_METHANE%f_methane".into(),
        "0.31".into(),
    )
    .unwrap();
    assert_eq!(r.written, 2);
    for dir in &dirs {
        let text = std::fs::read_to_string(
            std::path::Path::new(dir).join("standard_methane_parameter.nml"),
        )
        .unwrap();
        assert!(
            text.contains("DEF_METHANE%f_methane = 0.31"),
            "{dir}: {text}"
        );
    }
}

#[test]
fn expert_core_tuning_batch_write_updates_all_cases() {
    let dirs = batch("expert-core-batch-write", &[SAMPLE, SAMPLE]);
    let r = set_batch(dirs.clone(), "DEF_TUNING_ZLND".into(), "0.02".into()).unwrap();
    assert_eq!(r.written, 2);
    for dir in dirs {
        let text = std::fs::read_to_string(std::path::Path::new(&dir).join("case.nml")).unwrap();
        assert!(text.contains("DEF_TUNING_ZLND = 0.02"), "{dir}: {text}");
    }
}

#[test]
fn expert_process_parameter_batch_write_is_all_or_nothing() {
    let dirs = batch("expert-process-batch-atomic", &[SAMPLE, SAMPLE]);
    for dir in &dirs {
        super::apply_fields(
            dir,
            &[FieldChange {
                path: "DEF_METHANE_PARAM_FILE".into(),
                value: "standard_methane_parameter.nml".into(),
            }],
        )
        .unwrap();
    }
    let first = std::path::Path::new(&dirs[0]).join("standard_methane_parameter.nml");
    let before = std::fs::read_to_string(&first).unwrap();
    std::fs::remove_file(std::path::Path::new(&dirs[1]).join("standard_methane_parameter.nml"))
        .unwrap();
    let err = set_process_parameter_field_batch(
        dirs.clone(),
        "standard_methane_parameter.nml".into(),
        "DEF_METHANE%f_methane".into(),
        "0.41".into(),
    )
    .unwrap_err();
    assert!(err.contains("standard_methane_parameter.nml"), "{err}");
    assert_eq!(std::fs::read_to_string(first).unwrap(), before);
}

#[test]
fn every_standard_process_parameter_has_a_fortran_code_default() {
    let known: std::collections::BTreeSet<String> = super::process_code_defaults()
        .into_iter()
        .map(|field| field.path.to_ascii_lowercase())
        .collect();
    for (name, text) in [
        (
            "CH4",
            include_str!("../../../vendor/CoLM202X/run/standard_methane_parameter.nml"),
        ),
        (
            "chloride",
            include_str!("../../../vendor/CoLM202X/run/standard_chloride_parameter.nml"),
        ),
        (
            "isotope",
            include_str!("../../../vendor/CoLM202X/run/standard_isotope_parameter.nml"),
        ),
        (
            "sediment",
            include_str!("../../../vendor/CoLM202X/run/standard_sediment_parameter.nml"),
        ),
    ] {
        let doc = colm_namelist::parse(text).unwrap();
        let missing: Vec<_> = doc
            .paths()
            .into_iter()
            // `&nl_colm_mt_forcing` 是各物种的强迫设置（`forcing_*`），不是参数模块的
            // 代码缺省值，过程参数页也不改它们。
            .filter(|path| !path.starts_with("forcing_"))
            .filter(|path| !known.contains(&path.to_ascii_lowercase()))
            .collect();
        assert!(missing.is_empty(), "{name}: {missing:?}");
    }
}

#[test]
fn process_group_not_filename_decides_the_expert_page() {
    let dir = batch("expert-group", &[SAMPLE]).remove(0);
    super::apply_fields(
        &dir,
        &[FieldChange {
            path: "DEF_METHANE_PARAM_FILE".into(),
            value: "standard_methane_parameter.nml".into(),
        }],
    )
    .unwrap();
    let source = std::path::Path::new(&dir).join("standard_methane_parameter.nml");
    let opaque = std::path::Path::new(&dir).join("opaque_parameter.nml");
    std::fs::copy(source, &opaque).unwrap();
    let file = super::process_entries(&opaque, "opaque_parameter.nml".into()).unwrap();
    assert_eq!(file.section, "材料");
}

#[test]
fn process_group_comments_do_not_hide_insertable_defaults() {
    let dir = batch("expert-group-comment", &[SAMPLE]).remove(0);
    let path = std::path::Path::new(&dir).join("commented_parameter.nml");
    std::fs::write(
        &path,
        "&nl_colm_methane_parameter ! user note\n DEF_METHANE%q10methane=2.0\n/ ! done\n",
    )
    .unwrap();
    let file = super::process_entries(&path, "commented_parameter.nml".into()).unwrap();
    assert_eq!(file.section, "材料");
    assert!(
        file.entries
            .iter()
            .any(|entry| entry.path == "DEF_METHANE%f_methane" && entry.unset),
        "commented group start must still receive known insertable defaults"
    );
}

#[test]
fn process_writes_validate_the_fortran_type_not_a_malformed_file_value() {
    let dir = batch("expert-code-type", &[SAMPLE]).remove(0);
    super::apply_fields(
        &dir,
        &[FieldChange {
            path: "DEF_METHANE_PARAM_FILE".into(),
            value: "standard_methane_parameter.nml".into(),
        }],
    )
    .unwrap();
    let path = std::path::Path::new(&dir).join("standard_methane_parameter.nml");
    let original = std::fs::read_to_string(&path).unwrap();
    let malformed = original.replace(
        "DEF_METHANE%q10methane       = 2.0",
        "DEF_METHANE%q10methane       = 'wrong'",
    );
    std::fs::write(&path, &malformed).unwrap();
    let err = set_process_parameter_field_batch(
        vec![dir],
        "standard_methane_parameter.nml".into(),
        "DEF_METHANE%q10methane".into(),
        "still-wrong".into(),
    )
    .unwrap_err();
    assert!(err.contains("实数"), "{err}");
    assert_eq!(std::fs::read_to_string(path).unwrap(), malformed);
}

#[test]
fn invalid_wizard_field_leaves_the_case_unchanged() {
    let dir = batch("wizard-invalid", &[SAMPLE]).remove(0);
    let path = std::path::Path::new(&dir).join("case.nml");
    let before = std::fs::read_to_string(&path).unwrap();
    let err = super::apply_fields(
        &dir,
        &[
            FieldChange {
                path: "DEF_USE_PFT".into(),
                value: ".true.".into(),
            },
            FieldChange {
                path: "DEF_USE_RangeCheck".into(),
                value: "yes".into(),
            },
        ],
    )
    .unwrap_err();
    assert!(err.contains("logical"), "{err}");
    assert_eq!(std::fs::read_to_string(path).unwrap(), before);
}

#[test]
fn urban_classification_rejects_values_outside_ncar_and_lcz() {
    let err = super::typed("DEF_URBAN_type_scheme", "-18").unwrap_err();
    assert!(err.contains("1, 2"), "{err}");
    assert_eq!(
        super::typed("DEF_URBAN_type_scheme", "2").unwrap(),
        colm_namelist::Value::Int(2)
    );
}

#[test]
fn urban_classification_only_offers_ncar_when_its_required_table_exists() {
    let root = std::env::temp_dir().join(format!("colm-urban-schemes-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let nml = |raw: &std::path::Path| {
        format!(
            "&nl_colm\n DEF_URBAN_RUN=.true.\n DEF_URBAN_type_scheme=2\n DEF_dir_rawdata='{}'\n/\n",
            raw.display()
        )
    };
    let missing = runtime_states(&nml(&root), &["SinglePoint"]);
    assert_eq!(
        runtime_state(&missing, "DEF_URBAN_type_scheme").allowed_values,
        vec!["2"]
    );
    let invalid = colm_namelist::parse(
        &nml(&root).replace("DEF_URBAN_type_scheme=2", "DEF_URBAN_type_scheme=1"),
    )
    .unwrap();
    let error = super::validate_runtime_contract(&invalid, &root, None).unwrap_err();
    assert!(error.contains("NCAR_urban_properties.nc"), "{error}");

    std::fs::create_dir_all(root.join("urban")).unwrap();
    std::fs::write(root.join("urban/NCAR_urban_properties.nc"), []).unwrap();
    let complete = runtime_states(&nml(&root), &["SinglePoint"]);
    assert!(runtime_state(&complete, "DEF_URBAN_type_scheme")
        .allowed_values
        .is_empty());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn fields_the_batch_disagrees_on_are_reported() {
    let dirs = batch("varies", &[NML_A, NML_B]);
    let v = super::varying_fields(dirs).unwrap();
    assert!(v.iter().any(|p| p == "DEF_HIST_FREQ"), "{v:?}");
    assert!(
        v.iter().any(|p| p == "DEF_simulation_time%start_year"),
        "{v:?}"
    );

    // 单个算例永远没有分歧 —— 而不是"每个字段都算分歧"。
    assert!(super::varying_fields(batch("alone", &[NML_A]))
        .unwrap()
        .is_empty());
}

#[test]
fn spin_up_is_computed_per_case_not_shared() {
    // 各站点的强迫场起点不同。用同一个绝对年份会让一部分算例的预热落在
    // 窗口之外（等于没预热），另一部分落得过深（等于把输出砍掉一大截）。
    let dirs = batch("spinup", &[NML_A, NML_B]);
    set_test_spinup(dirs.clone(), 1, 10).unwrap();
    let year = |d: &str| {
        let t = std::fs::read_to_string(std::path::Path::new(d).join("case.nml")).unwrap();
        t.lines()
            .find(|l| l.contains("spinup_year"))
            .map(|l| l.split('=').nth(1).unwrap().trim().to_string())
            .expect("写了 spinup_year")
    };
    assert_eq!(year(&dirs[0]), "2003", "起点 2002 的算例预热到 2003");
    assert_eq!(year(&dirs[1]), "2006", "起点 2005 的算例预热到 2006");

    // 读回来：窗口不一致要报出来，预热设置一致则不报。
    let t = super::read_timing(dirs.clone()).unwrap();
    assert_eq!(t.count, 2);
    assert!(t.window_varies, "两个算例的窗口本来就不同");
    assert!(!t.spinup_varies);
    assert_eq!(t.spinup_years, 1);
    assert_eq!(t.spinup_repeat, 10);
    // 输出从预热结束处才开始 —— 这是预热的代价，界面必须能说出来。
    assert_eq!(t.output_start, "2003-01-01");
}

#[test]
fn spinup_that_covers_the_whole_window_is_rejected_without_erasing_the_old_value() {
    let dirs = batch("spinup-too-long", &[NML_B]);
    let path = std::path::Path::new(&dirs[0]).join("case.nml");
    let before = std::fs::read_to_string(&path).unwrap();

    let err = set_test_spinup(dirs, 3, 10).unwrap_err();
    assert!(err.contains("预热截止时间必须早于模拟结束时间"), "{err}");
    assert_eq!(std::fs::read_to_string(path).unwrap(), before);
}

#[test]
fn spinup_rejects_a_leap_day_cutoff_that_does_not_exist() {
    let dirs = batch(
        "spinup-leap-day",
        &["&nl_colm\n DEF_simulation_time%start_year=2008\n DEF_simulation_time%start_month=2\n DEF_simulation_time%start_day=29\n DEF_simulation_time%end_year=2011\n DEF_simulation_time%end_month=1\n DEF_simulation_time%end_day=1\n/\n"],
    );
    let path = std::path::Path::new(&dirs[0]).join("case.nml");
    let before = std::fs::read_to_string(&path).unwrap();

    let err = set_test_spinup(dirs, 1, 1).unwrap_err();
    assert!(
        err.contains("spin-up cutoff date is invalid") && err.contains("2009-02-29"),
        "{err}"
    );
    assert_eq!(std::fs::read_to_string(path).unwrap(), before);
}

#[test]
fn spinup_rejects_a_repeat_outside_fortran_integer() {
    let dirs = batch("spinup-repeat-overflow", &[NML_A]);
    let err = set_test_spinup(dirs, 1, i32::MAX as u32 + 1).unwrap_err();
    assert!(err.contains("Fortran INTEGER"), "{err}");
}

#[test]
fn spinup_rejects_a_cutoff_second_outside_a_day() {
    let dirs = batch(
        "spinup-second-overflow",
        &["&nl_colm
 DEF_simulation_time%start_year=2008
 DEF_simulation_time%start_sec=86401
 DEF_simulation_time%end_year=2010
 DEF_simulation_time%end_month=1
 DEF_simulation_time%end_day=1
/
"],
    );
    let err = set_test_spinup(dirs, 1, 1).unwrap_err();
    assert!(err.contains("civil day"), "{err}");
}

#[test]
fn spinup_rejects_a_cutoff_year_outside_i32() {
    let dirs = batch(
        "spinup-overflow",
        &["&nl_colm\n DEF_simulation_time%start_year=2147483640\n DEF_simulation_time%end_year=2147483647\n/\n"],
    );
    let err = set_test_spinup(dirs, 10, 1).unwrap_err();
    assert!(
        err.contains("spin-up cutoff year is outside the supported i32 range"),
        "{err}"
    );
}

#[test]
fn one_spinup_cycle_is_not_erased() {
    let dirs = batch("spinup_one", &[NML_A]);
    set_test_spinup(dirs.clone(), 1, 1).unwrap();
    let t = super::read_timing(dirs).unwrap();
    assert_eq!(t.spinup_years, 1);
    assert_eq!(t.spinup_repeat, 1);
    assert_eq!(t.output_start, "2003-01-01");
}

#[test]
fn either_zero_spinup_input_still_means_disabled() {
    let dirs = batch("spinup_zero_repeat", &[NML_B]);
    set_test_spinup(dirs.clone(), 30, 0).unwrap();
    let t = super::read_timing(dirs).unwrap();
    assert_eq!((t.spinup_years, t.spinup_repeat), (0, 0));
}

#[test]
fn spinup_inside_the_start_year_counts_like_colm() {
    // CoLM 比较的是截止时间戳是否晚于起始时间戳（CoLM.F90:341），不是年份差：
    // 1992-01-01 开始、1992-06-01 截止的预热必须被读成开启，否则研究页会把窗口算错。
    let with_spinup = colm_namelist::parse(
        "&nl_colm\n\
         DEF_simulation_time%start_year = 1992\n\
         DEF_simulation_time%start_month = 1\n\
         DEF_simulation_time%start_day = 1\n\
         DEF_simulation_time%end_year = 1993\n\
         DEF_simulation_time%end_month = 1\n\
         DEF_simulation_time%end_day = 1\n\
         DEF_simulation_time%spinup_year = 1992\n\
         DEF_simulation_time%spinup_month = 6\n\
         DEF_simulation_time%spinup_day = 1\n\
         DEF_simulation_time%spinup_repeat = 2\n\
         DEF_simulation_time%timestep = 1800.\n/\n",
    )
    .unwrap();
    let disabled = colm_namelist::parse(
        "&nl_colm\n\
         DEF_simulation_time%start_year = 1992\n\
         DEF_simulation_time%start_month = 1\n\
         DEF_simulation_time%start_day = 1\n\
         DEF_simulation_time%end_year = 1993\n\
         DEF_simulation_time%end_month = 1\n\
         DEF_simulation_time%end_day = 1\n\
         DEF_simulation_time%spinup_year = 0\n\
         DEF_simulation_time%spinup_repeat = 2\n\
         DEF_simulation_time%timestep = 1800.\n/\n",
    )
    .unwrap();
    let on = super::one_timing(&with_spinup);
    let off = super::one_timing(&disabled);
    assert_eq!(
        on.4, "1992-06-01",
        "output starts after the same-year spin-up"
    );
    assert!(
        on.5 > off.5,
        "same-year spin-up adds steps: {on:?} vs {off:?}"
    );
}

#[test]
fn total_model_steps_include_every_spinup_cycle() {
    let doc = colm_namelist::parse(
        "&nl_colm\n\
         DEF_simulation_time%start_year = 1992\n\
         DEF_simulation_time%start_month = 12\n\
         DEF_simulation_time%start_day = 31\n\
         DEF_simulation_time%start_sec = 84600\n\
         DEF_simulation_time%end_year = 2004\n\
         DEF_simulation_time%end_month = 11\n\
         DEF_simulation_time%end_day = 28\n\
         DEF_simulation_time%end_sec = 45000\n\
         DEF_simulation_time%spinup_year = 1993\n\
         DEF_simulation_time%spinup_month = 12\n\
         DEF_simulation_time%spinup_day = 31\n\
         DEF_simulation_time%spinup_sec = 84600\n\
         DEF_simulation_time%spinup_repeat = 10\n\
         DEF_simulation_time%timestep = 1800.\n/\n",
    )
    .unwrap();
    assert_eq!(super::one_timing(&doc).5, 366_458);
}

#[test]
fn every_source_namelist_field_has_a_named_ui_section() {
    // 参数页不再用「其他」兜底。上游新增字段时应该在 CI 里
    // 点名，迫使我们读它的 namelist 语义后再归类，而不是随手堆进杂物箱。
    let missing: Vec<_> = colm_schema::all()
        .iter()
        .filter(|f| !f.name.starts_with("DEF_hist_vars%"))
        .filter(|f| super::field_section(f.name, f.group).is_none())
        .map(|f| f.name)
        .collect();
    assert!(missing.is_empty(), "还没归类的源码字段：{missing:?}");
}

#[test]
fn forcing_namelist_path_is_used_by_colm_and_stays_visible() {
    let f = colm_schema::find("DEF_forcing_namelist").expect("源码里还有这个字段");
    assert_eq!(super::field_section(f.name, f.group), Some("文件与目录"));

    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../vendor/CoLM202X/share/MOD_Namelist.F90");
    let Ok(text) = std::fs::read_to_string(source) else {
        return; // 未取 submodule 时由 schema drift 测试负责
    };
    assert!(
        text.contains("file=trim(DEF_forcing_namelist)"),
        "CoLM 已不再用 DEF_forcing_namelist，重新评估是否从界面和算例里删掉"
    );
}

#[test]
fn kernel_macros_decide_which_parameters_are_relevant() {
    let default = ["SinglePoint"].into_iter().collect();
    let with_da = ["SinglePoint", "DataAssimilation"].into_iter().collect();
    let with_river = ["SinglePoint", "GridRiverLakeFlow"].into_iter().collect();

    let relevant = |name, have| {
        let f = colm_schema::find(name).expect(name);
        super::field_is_relevant(f, have)
    };
    assert!(relevant("DEF_CASE_NAME", &default));
    assert!(relevant("DEF_dir_output", &default));
    // LULC/BGC/CROP/URBAN/LULCC 那组改造之后：URBAN_MODEL 与 BGC 不再是
    // 编译期宏（main/URBAN/、main/BGC/ 始终编译进去，DEF_URBAN_RUN/
    // DEF_USE_BGC 在 MOD_Namelist.F90 里改成运行时开关），所以
    // `DEF_URBAN_RUN`/`DEF_USE_CN_INIT` 现在在**每个**内核下都相关——
    // 不再有一个「URBAN_MODEL 没编进去」或「BGC 没编进去」的内核让它们
    // 变得不相关，用户设了就会在运行时生效（或不生效，那是 DEF_URBAN_RUN/
    // DEF_USE_BGC 本身的值决定的，不是这个函数管的编译期相关性）。
    assert!(relevant("DEF_URBAN_RUN", &default));
    assert!(relevant("DEF_USE_CN_INIT", &default));
    assert!(relevant("DEF_USE_ISOTOPE", &default));
    // DataAssimilation 仍然是真正的编译期宏（这组改造没有碰它），
    // 用来验证「宏决定相关性」这条机制本身还成立。
    assert!(!relevant("DEF_DA_TWS", &default));
    assert!(relevant("DEF_DA_TWS", &with_da));
    // 上游不止一项漏了 requires；单点内核没有任何河网过程时，整个分栏
    // 必须为空，不能让任意一个漏标字段把它撑出来。
    for field in colm_schema::all()
        .iter()
        .filter(|field| super::field_section(field.name, field.group) == Some("河道与水库"))
    {
        assert!(
            !super::field_is_relevant(field, &default),
            "单点内核仍显示河道字段：{}",
            field.name
        );
    }
    assert!(!relevant("DEF_ElementNeighbour_file", &default));
    assert!(!relevant("DEF_Reservoir_Method", &default));
    assert!(relevant("DEF_ElementNeighbour_file", &with_river));
    assert!(relevant("DEF_Reservoir_Method", &with_river));
    for field in colm_schema::all()
        .iter()
        .filter(|field| super::field_section(field.name, field.group) == Some("网格与并行"))
    {
        assert!(
            !super::field_is_relevant(field, &default),
            "单点内核仍显示网格/MPI 字段：{}",
            field.name
        );
    }
}

fn runtime_states(text: &str, macros: &[&str]) -> Vec<FieldState> {
    let have = macros.iter().copied().collect();
    super::field_states_for_at(text, &have, None).expect("runtime field states")
}

fn mode<'a>(states: &'a [FieldState], name: &str) -> &'a FieldMode {
    &states
        .iter()
        .find(|state| state.name == name)
        .expect(name)
        .mode
}

fn runtime_state<'a>(states: &'a [FieldState], name: &str) -> &'a FieldState {
    states.iter().find(|state| state.name == name).expect(name)
}

fn runtime_state_mut<'a>(states: &'a mut [FieldState], name: &str) -> &'a mut FieldState {
    states
        .iter_mut()
        .find(|state| state.name == name)
        .expect(name)
}

#[test]
fn a_site_file_alone_marks_the_case_as_single_point_for_field_visibility() {
    // 新建算例向导和未选内核的草稿只有 caseValues 里的 SITE_fsitedata、没有 SinglePoint 宏。
    // 这时站点身份字段必须仍按单点隐藏，否则界面会显示 SITE_landtype=-1、
    // USE_SITE_landtype=.false. 这种与建例结果相反的默认值。
    let states = runtime_states(
        "&nl_colm\n\
         SITE_fsitedata = 'site.nc'\n\
         DEF_USE_LCT = .true.\n\
         DEF_USE_PFT = .false.\n\
         DEF_USE_PC = .false.\n\
         DEF_USE_BGC = .false.\n\
         DEF_URBAN_RUN = .false.\n/
",
        &["LULC_IGBP"],
    );
    for name in [
        "SITE_fsitedata",
        "SITE_lon_location",
        "SITE_lat_location",
        "SITE_landtype",
        "USE_SITE_landtype",
    ] {
        assert_eq!(*mode(&states, name), FieldMode::Hidden, "{name}");
        assert!(
            runtime_state(&states, name)
                .reason
                .is_some_and(|reason| reason.contains("由选择站点并建算例按站点自动确定")),
            "{name} keeps the explanation"
        );
    }
}

#[test]
fn natural_lct_singlepoint_hides_unreachable_and_overwritten_fields() {
    let states = runtime_states(
        "&nl_colm\n\
         SITE_landtype = 10\n\
         DEF_USE_LCT = .true.\n\
         DEF_USE_PFT = .false.\n\
         DEF_USE_PC = .false.\n\
         DEF_USE_Campbell_SOIL_MODEL = .false.\n\
         DEF_USE_BGC = .false.\n\
         DEF_URBAN_RUN = .false.\n\
         DEF_USE_ISOTOPE = .false.\n/\n",
        &["SinglePoint", "LULC_IGBP"],
    );
    for name in [
        "SITE_fsitedata",
        "SITE_lon_location",
        "SITE_lat_location",
        "SITE_landtype",
        "USE_SITE_landtype",
        "USE_SITE_pctpfts",
        "USE_SITE_pctcrop",
        "USE_SITE_lakedepth",
        "USE_SITE_dbedrock",
        "USE_srfdata_from_larger_region",
        "DEF_dir_existing_srfdata",
        "USE_srfdata_from_3D_gridded_data",
        "DEF_SOLO_PFT",
        "DEF_FAST_PC",
        "DEF_PC_CROP_SPLIT",
        "DEF_PC_RAD_1D",
        "DEF_SUBGRID_SCHEME",
        "DEF_LANDONLY",
        "DEF_USE_DOMINANT_PATCHTYPE",
        "DEF_USE_SOILPAR_UPS_FIT",
        "USE_zip_for_aggregation",
        "DEF_Srfdata_CompressLevel",
        "DEF_USE_LAIFEEDBACK",
        "DEF_LULCC_SCHEME",
        "DEF_HighResSoil",
        "DEF_HighResVeg",
        "DEF_PROSPECT",
        "DEF_HighResUrban_albedo",
        "DEF_RSS_SCHEME",
        "DEF_USE_VariablySaturatedFlow",
        "DEF_TOPMOD_method",
        "DEF_USE_Dynamic_Lake",
        "DEF_USE_Dynamic_Wetland",
        "DEF_Forcing_Interp_Method",
        "DEF_HISTORY_IN_VECTOR",
        "DEF_HIST_grid_as_forcing",
        "DEF_HIST_lon_res",
        "DEF_HIST_lat_res",
        "DEF_HIST_mode",
        "DEF_HIST_WriteBack",
        "DEF_HIST_CompressLevel",
        "DEF_USE_SrfdataDiag",
        "DEF_USE_ClimForcing_for_Spinup",
        // Rust 不读 landdata 的单点 LAI：保持缺省（读站点文件）时隐藏。
        "USE_SITE_LAI",
    ] {
        assert_eq!(mode(&states, name), &FieldMode::Hidden, "{name}");
    }
    for name in [
        "USE_SITE_htop",
        "DEF_USE_SoilInit",
        "DEF_USE_SnowInit",
        "DEF_USE_WaterTableInit",
        "DEF_USE_Forcing_Downscaling",
        "DEF_USE_Forcing_Downscaling_Simple",
        "DEF_HIST_FREQ",
        "DEF_WRST_FREQ",
    ] {
        assert_eq!(mode(&states, name), &FieldMode::Editable, "{name}");
    }
    let hidden_in_main_pages = states
        .iter()
        .filter(|state| state.mode == FieldMode::Hidden)
        .filter(|state| {
            let field = colm_schema::find(&state.name).expect(&state.name);
            matches!(
                super::field_section(field.name, field.group),
                Some("站点" | "地表数据" | "初始场" | "强迫场" | "水热过程" | "输出与重启")
            )
        })
        .count();
    assert!(
        hidden_in_main_pages >= 46,
        "单点自然站仍只隐藏了 {hidden_in_main_pages} 项"
    );
}

#[test]
fn singlepoint_pc_hides_fast_pc_because_that_switch_is_not_in_the_site_path() {
    let states = runtime_states(
        "&nl_colm\n\
         SITE_landtype = 10\n\
         DEF_USE_LCT = .false.\n\
         DEF_USE_PFT = .false.\n\
         DEF_USE_PC = .true.\n\
         DEF_URBAN_RUN = .false.\n/\n",
        &["SinglePoint", "LULC_IGBP"],
    );

    assert_eq!(mode(&states, "DEF_FAST_PC"), &FieldMode::Hidden);
}

#[test]
fn child_fields_follow_initial_forcing_runoff_and_process_switches() {
    let off = runtime_states(
        "&nl_colm\n\
         DEF_USE_PFT = .true.\n\
         DEF_USE_LCT = .false.\n\
         DEF_USE_BGC = .true.\n\
         DEF_USE_SoilInit = .false.\n\
         DEF_USE_SnowInit = .false.\n\
         DEF_USE_CN_INIT = .false.\n\
         DEF_USE_WaterTableInit = .false.\n\
         DEF_USE_Forcing_Downscaling = .false.\n\
         DEF_USE_Forcing_Downscaling_Simple = .false.\n\
         DEF_Runoff_SCHEME = 3\n\
         DEF_USE_SNICAR = .false.\n\
         DEF_USE_OZONESTRESS = .false.\n/\n",
        &["SinglePoint", "LULC_IGBP"],
    );
    for name in [
        "DEF_file_SoilInit",
        "DEF_file_SnowInit",
        "DEF_file_cn_init",
        "DEF_file_WaterTable",
        "DEF_DS_HiresTopographyDataDir",
        "DEF_DS_precipitation_adjust_scheme",
        "DEF_DS_longwave_adjust_scheme",
        "DEF_VIC_OPT",
        "DEF_file_VIC_para",
        "DEF_file_VIC_OPT",
        "DEF_Aerosol_Readin",
        "DEF_Aerosol_Clim",
        "DEF_USE_OZONEDATA",
        "DEF_file_Ozone",
    ] {
        assert_eq!(mode(&off, name), &FieldMode::Hidden, "{name}");
    }

    let on = runtime_states(
        "&nl_colm\n\
         DEF_USE_PFT = .true.\n\
         DEF_USE_LCT = .false.\n\
         DEF_USE_BGC = .true.\n\
         DEF_USE_SoilInit = .true.\n\
         DEF_USE_SnowInit = .true.\n\
         DEF_USE_CN_INIT = .true.\n\
         DEF_USE_WaterTableInit = .true.\n\
         DEF_USE_Forcing_Downscaling = .true.\n\
         DEF_Runoff_SCHEME = 1\n\
         DEF_VIC_OPT = .true.\n\
         DEF_USE_SNICAR = .true.\n\
         DEF_Aerosol_Readin = .true.\n\
         DEF_USE_OZONESTRESS = .true.\n\
         DEF_USE_OZONEDATA = .false.\n/\n",
        &["SinglePoint", "LULC_IGBP"],
    );
    for name in [
        "DEF_file_SoilInit",
        "DEF_file_SnowInit",
        "DEF_file_cn_init",
        "DEF_DS_HiresTopographyDataDir",
        "DEF_DS_precipitation_adjust_scheme",
        "DEF_DS_longwave_adjust_scheme",
        "DEF_VIC_OPT",
        "DEF_USE_OZONEDATA",
        "DEF_Aerosol_Readin",
        "DEF_Aerosol_Clim",
    ] {
        assert_eq!(mode(&on, name), &FieldMode::Editable, "{name}");
    }
    assert_eq!(mode(&on, "DEF_file_Ozone"), &FieldMode::Hidden);
    let ozone_file = runtime_states(
        "&nl_colm\n DEF_USE_OZONESTRESS=.true.\n DEF_USE_OZONEDATA=.true.\n/\n",
        &["SinglePoint", "LULC_IGBP"],
    );
    assert_eq!(mode(&ozone_file, "DEF_file_Ozone"), &FieldMode::Editable);
    // SoilInit wins over a separate water-table file; VIC only exposes its selected input mode.
    assert_eq!(mode(&on, "DEF_file_VIC_OPT"), &FieldMode::Editable);
    for name in ["DEF_file_WaterTable", "DEF_file_VIC_para"] {
        assert_eq!(mode(&on, name), &FieldMode::Hidden, "{name}");
    }

    let simple = runtime_states(
        "&nl_colm\n\
         DEF_USE_Forcing_Downscaling = .false.\n\
         DEF_USE_Forcing_Downscaling_Simple = .true.\n/\n",
        &["SinglePoint", "LULC_IGBP"],
    );
    assert_eq!(
        mode(&simple, "DEF_DS_HiresTopographyDataDir"),
        &FieldMode::Hidden,
        "简化降尺度使用 CoLM 自带地形数据，不应要求额外目录"
    );
}

#[test]
fn methane_hides_isotope_only_process_parameters() {
    let states = runtime_states(
        "&nl_colm\n\
         DEF_USE_METHANE=.true.\n\
         DEF_METHANE_PARAM_FILE='ch4.nml'\n/\n",
        &["SinglePoint", "LULC_IGBP"],
    );
    for name in [
        "DEF_ISO_USE_FRACTIONATION",
        "DEF_ISO_KINETIC_SCHEME",
        "DEF_ISO_SOIL_DIFFUSION",
        "DEF_MT_SOIL_INIT_FILE",
    ] {
        assert_eq!(mode(&states, name), &FieldMode::Hidden, "{name}");
    }
}

#[test]
fn singlepoint_surface_fields_follow_the_actual_lai_and_albedo_sources() {
    assert_eq!(
        super::field_section("DEF_USE_LAIFEEDBACK", Some("nl_colm")),
        Some("生态与生地化")
    );

    let from_site = runtime_states(
        "&nl_colm\n\
         USE_SITE_LAI=.true.\n\
         DEF_USE_BGC=.false.\n\
         DEF_SOIL_REFL_SCHEME=2\n/\n",
        &["SinglePoint", "LULC_IGBP"],
    );
    for name in [
        "DEF_LC_YEAR",
        "DEF_LAI_START_YEAR",
        "DEF_LAI_END_YEAR",
        "DEF_LAI_MONTHLY",
        "DEF_LAI_CHANGE_YEARLY",
    ] {
        assert_eq!(mode(&from_site, name), &FieldMode::Hidden, "{name}");
    }
    assert_eq!(
        mode(&from_site, "DEF_SOIL_REFL_SCHEME"),
        &FieldMode::Editable
    );
    assert_eq!(
        mode(&from_site, "USE_SITE_soilreflectance"),
        &FieldMode::Editable
    );

    let static_fallback = runtime_states(
        "&nl_colm\n\
         USE_SITE_LAI=.false.\n\
         DEF_LAI_CHANGE_YEARLY=.false.\n\
         DEF_SOIL_REFL_SCHEME=1\n/\n",
        &["SinglePoint", "LULC_IGBP"],
    );
    for name in ["DEF_LC_YEAR", "DEF_LAI_CHANGE_YEARLY"] {
        assert_eq!(mode(&static_fallback, name), &FieldMode::Editable, "{name}");
    }
    for name in [
        // Rust 只读月尺度 LAI：缺省 `.true.` 时不给改。
        "DEF_LAI_MONTHLY",
        "DEF_LAI_START_YEAR",
        "DEF_LAI_END_YEAR",
        "USE_SITE_soilreflectance",
    ] {
        assert_eq!(mode(&static_fallback, name), &FieldMode::Hidden, "{name}");
    }

    let yearly_fallback = runtime_states(
        "&nl_colm\n\
         USE_SITE_LAI=.false.\n\
         DEF_LAI_CHANGE_YEARLY=.true.\n/\n",
        &["SinglePoint", "LULC_IGBP"],
    );
    assert_eq!(mode(&yearly_fallback, "DEF_LC_YEAR"), &FieldMode::Hidden);
    assert_eq!(
        mode(&yearly_fallback, "DEF_LAI_START_YEAR"),
        &FieldMode::Editable
    );
    assert_eq!(
        mode(&yearly_fallback, "DEF_LAI_END_YEAR"),
        &FieldMode::Editable
    );
}

#[test]
fn water_balance_equilibrium_is_not_a_bgc_only_control() {
    assert_eq!(
        super::field_section("DEF_CheckEquilibrium", Some("nl_colm")),
        Some("水热过程")
    );
    let states = runtime_states(
        "&nl_colm\n SITE_landtype=10\n DEF_USE_BGC=.false.\n/\n",
        &["SinglePoint", "LULC_IGBP"],
    );
    assert_eq!(mode(&states, "DEF_CheckEquilibrium"), &FieldMode::Editable);
}

#[test]
fn subgrid_bgc_crop_urban_and_landtype_constraints_are_composed() {
    let pft_bgc = runtime_states(
        "&nl_colm\n\
         SITE_landtype = 10\n\
         DEF_USE_LCT = .false.\n\
         DEF_USE_PFT = .true.\n\
         DEF_USE_PC = .false.\n\
         DEF_USE_BGC = .true.\n\
         DEF_URBAN_RUN = .false.\n/\n",
        &["SinglePoint", "LULC_IGBP"],
    );
    assert_eq!(mode(&pft_bgc, "USE_SITE_pctpfts"), &FieldMode::Editable);
    assert_eq!(mode(&pft_bgc, "DEF_USE_NITRIF"), &FieldMode::Editable);
    assert_eq!(mode(&pft_bgc, "DEF_USE_CN_INIT"), &FieldMode::Editable);
    for crop_only in [
        "USE_SITE_pctcrop",
        "DEF_USE_FERT",
        "DEF_FERT_SOURCE",
        "DEF_USE_CNSOYFIXN",
        "DEF_USE_IRRIGATION",
    ] {
        assert_eq!(mode(&pft_bgc, crop_only), &FieldMode::Hidden, "{crop_only}");
    }

    let pc_crop_urban = runtime_states(
        "&nl_colm\n\
         SITE_landtype = 13\n\
         DEF_USE_LCT = .false.\n\
         DEF_USE_PFT = .false.\n\
         DEF_USE_PC = .true.\n\
         DEF_USE_BGC = .true.\n\
         DEF_URBAN_RUN = .true.\n/\n",
        &["SinglePoint", "LULC_IGBP", "CROP"],
    );
    // 城市单点只有 urban patch；即使内核带 PC/CROP/BGC，也没有 PFT/crop patch
    // 可以消费这些比例和生地化子过程。
    for natural_only in [
        "DEF_PC_CROP_SPLIT",
        "DEF_PC_RAD_1D",
        "USE_SITE_pctpfts",
        "USE_SITE_pctcrop",
        "DEF_USE_FERT",
        "DEF_USE_NITRIF",
    ] {
        assert_eq!(
            mode(&pc_crop_urban, natural_only),
            &FieldMode::Hidden,
            "{natural_only}"
        );
    }
    assert_eq!(mode(&pc_crop_urban, "DEF_URBAN_BEM"), &FieldMode::Editable);
    assert_eq!(mode(&pc_crop_urban, "DEF_URBAN_ONLY"), &FieldMode::Hidden);
    for forced_off in [
        "DEF_VEG_SNOW",
        "DEF_USE_MEDLYNST",
        "DEF_USE_WUEST",
        "DEF_USE_SUPERCOOL_WATER",
        "DEF_USE_PLANTHYDRAULICS",
        "DEF_USE_OZONESTRESS",
        "DEF_USE_OZONEDATA",
        "DEF_SPLIT_SOILSNOW",
    ] {
        assert_eq!(
            mode(&pc_crop_urban, forced_off),
            &FieldMode::Hidden,
            "{forced_off}"
        );
    }
}

#[test]
fn ozone_is_leaf_physiology_not_a_bgc_only_process() {
    let natural = runtime_states(
        "&nl_colm\n SITE_landtype=1\n DEF_USE_BGC=.false.\n/\n",
        &["SinglePoint", "LULC_IGBP"],
    );
    assert_eq!(mode(&natural, "DEF_USE_OZONESTRESS"), &FieldMode::Editable);
    let lake = runtime_states(
        "&nl_colm\n SITE_landtype=17\n DEF_USE_BGC=.true.\n/\n",
        &["SinglePoint", "LULC_IGBP"],
    );
    for name in [
        "DEF_USE_OZONESTRESS",
        "DEF_USE_OZONEDATA",
        "DEF_USE_MEDLYNST",
        "DEF_USE_WUEST",
        "DEF_BALL_BERRY_GRADM",
        "DEF_BALL_BERRY_BINTER",
        "DEF_MEDLYN_G1",
        "DEF_MEDLYN_G0",
        "DEF_WUE_LAMBDA",
        "DEF_VEG_SNOW",
    ] {
        assert_eq!(mode(&lake, name), &FieldMode::Hidden, "{name}");
    }
}

#[test]
fn stomatal_tuning_fields_follow_the_selected_scheme() {
    for (name, text, visible) in [
        (
            "Ball–Berry",
            "&nl_colm\n SITE_landtype=1\n DEF_USE_MEDLYNST=.false.\n DEF_USE_WUEST=.false.\n/\n",
            ["DEF_BALL_BERRY_GRADM", "DEF_BALL_BERRY_BINTER"].as_slice(),
        ),
        (
            "Medlyn",
            "&nl_colm\n SITE_landtype=1\n DEF_USE_MEDLYNST=.true.\n DEF_USE_WUEST=.false.\n/\n",
            ["DEF_MEDLYN_G1", "DEF_MEDLYN_G0"].as_slice(),
        ),
        (
            "WUE",
            "&nl_colm\n SITE_landtype=1\n DEF_USE_MEDLYNST=.false.\n DEF_USE_WUEST=.true.\n/\n",
            ["DEF_WUE_LAMBDA"].as_slice(),
        ),
    ] {
        let states = runtime_states(text, &["SinglePoint", "LULC_IGBP"]);
        for field in [
            "DEF_BALL_BERRY_GRADM",
            "DEF_BALL_BERRY_BINTER",
            "DEF_MEDLYN_G1",
            "DEF_MEDLYN_G0",
            "DEF_WUE_LAMBDA",
        ] {
            let expected = if visible.contains(&field) {
                &FieldMode::Editable
            } else {
                &FieldMode::Hidden
            };
            assert_eq!(mode(&states, field), expected, "{name}: {field}");
        }
    }

    let ball_berry = runtime_states(
        "&nl_colm\n SITE_landtype=1\n DEF_USE_MEDLYNST=.false.\n DEF_USE_WUEST=.false.\n/\n",
        &["SinglePoint", "LULC_IGBP"],
    );
    let medlyn = runtime_states(
        "&nl_colm\n SITE_landtype=1\n DEF_USE_MEDLYNST=.true.\n DEF_USE_WUEST=.false.\n/\n",
        &["SinglePoint", "LULC_IGBP"],
    );
    let mixed = super::merge_field_states(&[ball_berry, medlyn]);
    for field in [
        "DEF_BALL_BERRY_GRADM",
        "DEF_BALL_BERRY_BINTER",
        "DEF_MEDLYN_G1",
        "DEF_MEDLYN_G0",
        "DEF_WUE_LAMBDA",
    ] {
        assert_eq!(mode(&mixed, field), &FieldMode::Hidden, "mixed: {field}");
    }

    let conflict = runtime_states(
        "&nl_colm\n SITE_landtype=1\n DEF_USE_MEDLYNST=.true.\n DEF_USE_WUEST=.true.\n/\n",
        &["SinglePoint", "LULC_IGBP"],
    );
    for field in [
        "DEF_BALL_BERRY_GRADM",
        "DEF_BALL_BERRY_BINTER",
        "DEF_MEDLYN_G1",
        "DEF_MEDLYN_G0",
        "DEF_WUE_LAMBDA",
    ] {
        assert_eq!(
            mode(&conflict, field),
            &FieldMode::Hidden,
            "conflict: {field}"
        );
    }
}

#[test]
fn land_cover_expert_defaults_follow_classification_and_site_landtype() {
    let igbp = runtime_states(
        "&nl_colm
 SITE_landtype=1
 DEF_USE_LCT=.true.
 DEF_USE_PFT=.false.
 DEF_USE_PC=.false.
 DEF_USE_PLANTHYDRAULICS=.true.
 DEF_USE_MEDLYNST=.false.
 DEF_USE_WUEST=.false.
/
",
        &["SinglePoint", "LULC_IGBP"],
    );
    let default = |states: &[FieldState], name: &str| {
        parse_real(
            runtime_state(states, name)
                .context_default
                .as_deref()
                .unwrap_or_else(|| panic!("missing contextual default for {name}")),
        )
        .expect("numeric contextual default")
    };
    assert_eq!(mode(&igbp, "DEF_LC_HTOP0"), &FieldMode::Editable);
    assert_eq!(default(&igbp, "DEF_LC_HTOP0"), 17.0);
    assert_eq!(default(&igbp, "DEF_LC_VMAX25"), 54.0);
    // 气孔表按地类：Ball–Berry 方案下 `DEF_LC_GRADM` 给出本地类表值，Medlyn 的 `DEF_LC_G1` 不用。
    assert_eq!(default(&igbp, "DEF_LC_GRADM"), 9.0);
    assert_eq!(mode(&igbp, "DEF_LC_G1"), &FieldMode::Hidden);
    assert_eq!(default(&igbp, "DEF_LC_KMAX_SUN"), 2.0e-8);
    assert_eq!(
        runtime_state(&igbp, "DEF_LC_C3C4").allowed_values,
        ["-1", "0", "1"]
    );

    let usgs = runtime_states(
        "&nl_colm
 SITE_landtype=13
 DEF_USE_LCT=.true.
 DEF_USE_PLANTHYDRAULICS=.true.
/
",
        &["SinglePoint", "LULC_USGS"],
    );
    assert_eq!(default(&usgs, "DEF_LC_HTOP0"), 35.0);
    assert_eq!(default(&usgs, "DEF_LC_VMAX25"), 72.0);

    let pft = runtime_states(
        "&nl_colm
 SITE_landtype=1
 DEF_USE_LCT=.false.
 DEF_USE_PFT=.true.
 DEF_USE_PC=.false.
/
",
        &["SinglePoint", "LULC_IGBP"],
    );
    assert_eq!(mode(&pft, "DEF_LC_HTOP0"), &FieldMode::Hidden);
    assert!(runtime_state(&pft, "DEF_LC_HTOP0")
        .context_default
        .is_none());

    let no_hydraulics = runtime_states(
        "&nl_colm
 SITE_landtype=1
 DEF_USE_LCT=.true.
 DEF_USE_PLANTHYDRAULICS=.false.
/
",
        &["SinglePoint", "LULC_IGBP"],
    );
    assert_eq!(mode(&no_hydraulics, "DEF_LC_HTOP0"), &FieldMode::Editable);
    assert_eq!(mode(&no_hydraulics, "DEF_LC_KMAX_SUN"), &FieldMode::Hidden);
}

#[test]
fn all_sites_keeps_land_cover_defaults_editable_but_marks_different_tables() {
    let first = runtime_states(
        "&nl_colm
 SITE_landtype=1
 DEF_USE_LCT=.true.
/
",
        &["SinglePoint", "LULC_IGBP"],
    );
    let second = runtime_states(
        "&nl_colm
 SITE_landtype=2
 DEF_USE_LCT=.true.
/
",
        &["SinglePoint", "LULC_IGBP"],
    );
    let merged = super::merge_field_states(&[first, second]);
    let height = runtime_state(&merged, "DEF_LC_HTOP0");
    assert_eq!(height.mode, FieldMode::Editable);
    assert!(
        !height.mixed,
        "different defaults are not applicability conflicts"
    );
    assert!(height.default_mixed);
    assert!(height.context_default.is_none());
    assert!(height.built_in_default.is_none());
    assert!(height.effective_value.is_none());
    assert!(!runtime_state(&merged, "DEF_LC_Z0MR").default_mixed);
}

#[test]
fn land_cover_contexts_keep_each_case_class_instead_of_flattening_the_batch() {
    let dirs = batch(
        "lc-contexts",
        &[
            "&nl_colm\n DEF_USE_LCT=.true.\n SITE_landtype=1\n/\n",
            "&nl_colm\n DEF_USE_LCT=.true.\n SITE_landtype=2\n/\n",
        ],
    );
    let kernel = pft_test_kernel("lc-contexts");
    let contexts = land_cover_contexts(dirs.clone(), kernel.display().to_string()).unwrap();
    assert_eq!(contexts.len(), 2);
    assert_eq!(contexts[0].dir, dirs[0]);
    assert_eq!(contexts[0].scheme, "IGBP");
    assert_eq!(contexts[0].class_index, 1);
    assert_eq!(contexts[1].class_index, 2);
}

#[test]
fn land_cover_expert_override_batch_write_is_validated_and_atomic() {
    let dirs = batch(
        "lc-expert-all",
        &[
            "&nl_colm\n SITE_landtype=1\n/\n",
            "&nl_colm\n SITE_landtype=2\n/\n",
        ],
    );
    let written = set_batch(dirs.clone(), "DEF_LC_VMAX25".into(), "60".into()).unwrap();
    assert_eq!(written.written, 2);
    // 逐地类的数组：写到各自本站地类那一格，不写不带下标的（那在 Fortran 里只改第 1 个地类）。
    for (dir, class) in dirs.iter().zip([1, 2]) {
        let text = std::fs::read_to_string(std::path::Path::new(dir).join("case.nml")).unwrap();
        assert!(
            text.contains(&format!("DEF_LC_VMAX25({class}) = 60")),
            "{dir}: {text}"
        );
        assert!(!text.contains("DEF_LC_VMAX25 ="), "{dir}: {text}");
    }
    let states = field_states_for_at(
        &std::fs::read_to_string(std::path::Path::new(&dirs[1]).join("case.nml")).unwrap(),
        &std::collections::BTreeSet::from(["SinglePoint", "LULC_IGBP"]),
        None,
    )
    .unwrap();
    let state = states.iter().find(|s| s.name == "DEF_LC_VMAX25").unwrap();
    assert_eq!(state.override_value.as_deref(), Some("60"));

    let before: Vec<_> = dirs
        .iter()
        .map(|dir| std::fs::read_to_string(std::path::Path::new(dir).join("case.nml")).unwrap())
        .collect();
    let error = set_batch(dirs.clone(), "DEF_LC_FVEG0".into(), "1.1".into()).unwrap_err();
    assert!(error.contains("DEF_LC_FVEG0"), "{error}");
    for (dir, expected) in dirs.iter().zip(before) {
        assert_eq!(
            std::fs::read_to_string(std::path::Path::new(dir).join("case.nml")).unwrap(),
            expected
        );
    }
}

#[test]
fn pft_expert_defaults_and_sparse_batch_overrides_use_fortran_slots() {
    const CASE: &str = "&nl_colm\n SITE_landtype=10\n DEF_USE_LCT=.false.\n DEF_USE_PFT=.true.\n DEF_USE_PC=.false.\n DEF_USE_BGC=.false.\n DEF_USE_MEDLYNST=.false.\n DEF_USE_WUEST=.false.\n/\n";
    let dirs = batch("pft-expert-all", &[CASE, CASE]);
    let kernel = pft_test_kernel("states");
    let kernel_dir = kernel.display().to_string();

    let states = pft_parameter_states(dirs.clone(), 13, kernel_dir.clone()).unwrap();
    let height = states
        .iter()
        .find(|state| state.name == "DEF_PFT_HTOP0")
        .expect("PFT height");
    assert_eq!(parse_real(&height.default), Some(0.5));
    assert!(states.iter().any(|state| state.name == "DEF_PFT_GRADM"));
    assert!(!states.iter().any(|state| state.name == "DEF_PFT_G1"));

    let written = tauri::async_runtime::block_on(set_pft_parameter_batch(
        dirs.clone(),
        13,
        "DEF_PFT_VMAX25".into(),
        Some("60".into()),
        kernel_dir.clone(),
    ))
    .unwrap();
    assert_eq!(written.written, 2);
    for dir in &dirs {
        let text = std::fs::read_to_string(std::path::Path::new(dir).join("case.nml")).unwrap();
        assert!(text.contains("DEF_PFT_VMAX25(14) = 60"), "{dir}: {text}");
    }

    tauri::async_runtime::block_on(set_pft_parameter_batch(
        dirs.clone(),
        13,
        "DEF_PFT_VMAX25".into(),
        None,
        kernel_dir.clone(),
    ))
    .unwrap();
    for dir in &dirs {
        let text = std::fs::read_to_string(std::path::Path::new(dir).join("case.nml")).unwrap();
        assert!(!text.contains("DEF_PFT_VMAX25"), "{dir}: {text}");
    }

    let err = tauri::async_runtime::block_on(set_pft_parameter_batch(
        dirs.clone(),
        13,
        "DEF_PFT_MXMAT".into(),
        Some("1e20".into()),
        kernel_dir.clone(),
    ))
    .unwrap_err();
    assert!(err.contains("i32") || err.contains("Fortran"), "{err}");

    let before: Vec<_> = dirs
        .iter()
        .map(|dir| std::fs::read_to_string(std::path::Path::new(dir).join("case.nml")).unwrap())
        .collect();
    assert!(tauri::async_runtime::block_on(set_pft_parameter_batch(
        dirs.clone(),
        13,
        "DEF_PFT_SQRTDI".into(),
        Some("0".into()),
        kernel_dir,
    ))
    .is_err());
    for (dir, expected) in dirs.iter().zip(before) {
        assert_eq!(
            std::fs::read_to_string(std::path::Path::new(dir).join("case.nml")).unwrap(),
            expected
        );
    }
}

#[test]
fn a_case_wide_stomatal_override_hides_the_ignored_pft_coefficient() {
    let dirs = batch(
        "pft-global-stomata",
        &["&nl_colm\n SITE_landtype=10\n DEF_USE_LCT=.false.\n DEF_USE_PFT=.true.\n DEF_USE_PC=.false.\n DEF_USE_MEDLYNST=.false.\n DEF_USE_WUEST=.false.\n DEF_BALL_BERRY_GRADM=9.5\n/\n"],
    );
    let kernel = pft_test_kernel("global-stomata");
    let states = pft_parameter_states(dirs, 13, kernel.display().to_string()).unwrap();
    assert!(!states.iter().any(|state| state.name == "DEF_PFT_GRADM"));
    assert!(states.iter().any(|state| state.name == "DEF_PFT_BINTER"));
}

#[test]
fn pft_expert_visibility_follows_pft_structure_and_available_defaults() {
    let natural_doc = colm_namelist::parse(
        "&nl_colm\n SITE_landtype=10\n DEF_USE_BGC=.true.\n DEF_USE_PFT=.true.\n/\n",
    )
    .unwrap();
    let natural_macros = ["SinglePoint", "LULC_IGBP"].into_iter().collect();
    let natural = VisibilityContext::new(&natural_doc, &natural_macros);
    let meta = |name| colm_case::pft::parameter(name).unwrap();

    assert!(colm_case::pft::all_parameters()
        .iter()
        .all(|parameter| !pft_parameter_applies(parameter, &natural, 0)));
    assert!(pft_parameter_applies(meta("DEF_PFT_LIVEWDCN"), &natural, 1));
    assert!(!pft_parameter_applies(
        meta("DEF_PFT_LIVEWDCN"),
        &natural,
        13
    ));
    assert!(pft_parameter_applies(
        meta("DEF_PFT_STEM_LEAF"),
        &natural,
        1
    ));
    assert!(!pft_parameter_applies(
        meta("DEF_PFT_STEM_LEAF"),
        &natural,
        13
    ));
    assert!(pft_parameter_has_default(meta("DEF_PFT_PSI50_ROOT"), &natural, 13).unwrap());

    let crop_doc = colm_namelist::parse(
        "&nl_colm\n SITE_landtype=12\n DEF_USE_BGC=.true.\n DEF_USE_PFT=.true.\n DEF_USE_FERT=.true.\n DEF_FERT_SOURCE=1\n/\n",
    )
    .unwrap();
    let crop_macros = ["SinglePoint", "LULC_IGBP", "CROP"].into_iter().collect();
    let crop = VisibilityContext::new(&crop_doc, &crop_macros);
    assert!(pft_parameter_applies(meta("DEF_PFT_LFEMERG"), &crop, 15));
    assert!(pft_parameter_applies(meta("DEF_PFT_LFEMERG"), &crop, 16));
    assert!(pft_parameter_applies(meta("DEF_PFT_LFEMERG"), &crop, 17));
    assert!(pft_parameter_applies(meta("DEF_PFT_MANURE"), &crop, 15));
    let no_manure_doc = colm_namelist::parse(
        "&nl_colm\n DEF_USE_BGC=.true.\n DEF_USE_FERT=.true.\n DEF_FERT_SOURCE=2\n/\n",
    )
    .unwrap();
    let no_manure = VisibilityContext::new(&no_manure_doc, &crop_macros);
    assert!(!pft_parameter_applies(
        meta("DEF_PFT_MANURE"),
        &no_manure,
        15
    ));
    assert!(pft_parameter_has_default(meta("DEF_PFT_LFEMERG"), &crop, 17).unwrap());
    assert!(!pft_parameter_has_default(meta("DEF_PFT_LFEMERG"), &crop, 33).unwrap());
}

#[test]
fn expert_core_tuning_fields_follow_runtime_switches() {
    let natural = runtime_states(
        "&nl_colm
\
         SITE_landtype=1
\
         DEF_Runoff_SCHEME=3
\
         DEF_USE_BGC=.false.
\
         DEF_USE_PLANTHYDRAULICS=.true.
\
         DEF_USE_OZONESTRESS=.true.
\
         DEF_USE_Forcing_Downscaling=.false.
\
         DEF_USE_Forcing_Downscaling_Simple=.false.
/\n",
        &["SinglePoint", "LULC_IGBP"],
    );
    for name in [
        "DEF_TUNING_ZLND",
        "DEF_TUNING_CAPR",
        "DEF_TUNING_CSOILC",
        "DEF_TUNING_SOIL_ICE_IMPEDANCE",
        "DEF_TUNING_SNOW_COVER_EXPONENT",
        "DEF_PH_ROOT_RADIUS",
        "DEF_OZONE_KO3",
    ] {
        assert_eq!(mode(&natural, name), &FieldMode::Editable, "{name}");
    }
    for name in [
        "DEF_TUNING_WETWATMAX",
        "DEF_TUNING_SMPMAX",
        "DEF_TUNING_SMPMAX_HR",
        "DEF_TUNING_TOPMOD_DECAY",
        "DEF_TUNING_SIMPLE_VIC_DS",
        "DEF_TUNING_SIMPLE_VIC_WS",
        "DEF_TUNING_IRRIGATION_START_SEC",
        "DEF_DS_TEMP_LAPSE_RATE",
        "DEF_DS_SHORTWAVE_LIMIT",
        "DEF_DS_SHORTWAVE_SIMPLE_LIMIT",
    ] {
        assert_eq!(mode(&natural, name), &FieldMode::Hidden, "{name}");
    }

    let lake = runtime_states(
        "&nl_colm
 SITE_landtype=17
 DEF_USE_PLANTHYDRAULICS=.true.
 DEF_USE_OZONESTRESS=.true.
/\n",
        &["SinglePoint", "LULC_IGBP"],
    );
    for name in [
        "DEF_TUNING_CSOILC",
        "DEF_TUNING_SOIL_ICE_IMPEDANCE",
        "DEF_TUNING_SIMPLE_VIC_DS",
        "DEF_TUNING_SIMPLE_VIC_WS",
        "DEF_PH_ROOT_RADIUS",
        "DEF_OZONE_KO3",
    ] {
        assert_eq!(mode(&lake, name), &FieldMode::Hidden, "{name}");
    }

    let dry_lake = runtime_states(
        "&nl_colm
 SITE_landtype=17
 DEF_USE_Dynamic_Lake=.true.
/
",
        &["SinglePoint", "LULC_IGBP"],
    );
    assert_eq!(
        mode(&dry_lake, "DEF_TUNING_SOIL_ICE_IMPEDANCE"),
        &FieldMode::Editable
    );

    let urban = runtime_states(
        "&nl_colm
 SITE_landtype=13
 DEF_URBAN_RUN=.true.
/\n",
        &["SinglePoint", "LULC_IGBP"],
    );
    assert_eq!(mode(&urban, "DEF_TUNING_CSOILC"), &FieldMode::Editable);
    assert_eq!(
        mode(&urban, "DEF_TUNING_TRSMX0"),
        &FieldMode::Editable,
        "urban runs force plant hydraulics off, so the transpiration cap applies"
    );
    let hydraulics = runtime_states(
        "&nl_colm
 SITE_landtype=10
/\n",
        &["SinglePoint", "LULC_IGBP"],
    );
    assert_ne!(
        mode(&hydraulics, "DEF_TUNING_TRSMX0"),
        &FieldMode::Editable,
        "plant hydraulics (on by default) never reads the transpiration cap"
    );
    let no_hydraulics = runtime_states(
        "&nl_colm
 SITE_landtype=10
 DEF_USE_PLANTHYDRAULICS=.false.
/\n",
        &["SinglePoint", "LULC_IGBP"],
    );
    assert_eq!(
        mode(&no_hydraulics, "DEF_TUNING_TRSMX0"),
        &FieldMode::Editable
    );
    assert_eq!(
        mode(&urban, "DEF_TUNING_SOIL_ICE_IMPEDANCE"),
        &FieldMode::Editable,
        "urban pervious ground uses WATER_2014 soil hydraulics"
    );

    let wetland = runtime_states(
        "&nl_colm
 SITE_landtype=11
/\n",
        &["SinglePoint", "LULC_IGBP"],
    );
    assert_eq!(mode(&wetland, "DEF_TUNING_WETWATMAX"), &FieldMode::Editable);

    let dynamic_wetland = runtime_states(
        "&nl_colm
 SITE_landtype=1
 DEF_USE_Dynamic_Wetland=.true.
/\n",
        &["SinglePoint", "LULC_IGBP"],
    );
    assert_eq!(
        mode(&dynamic_wetland, "DEF_TUNING_WETWATMAX"),
        &FieldMode::Editable
    );

    let full = runtime_states(
        "&nl_colm
 DEF_USE_Forcing_Downscaling=.true.
 DEF_USE_Forcing_Downscaling_Simple=.false.
/\n",
        &["SinglePoint", "LULC_IGBP"],
    );
    for name in [
        "DEF_DS_TEMP_LAPSE_RATE",
        "DEF_DS_LONGWAVE_LIMIT",
        "DEF_DS_SHORTWAVE_LIMIT",
    ] {
        assert_eq!(mode(&full, name), &FieldMode::Editable, "{name}");
    }
    assert_eq!(
        mode(&full, "DEF_DS_SHORTWAVE_SIMPLE_LIMIT"),
        &FieldMode::Hidden
    );
    assert_eq!(
        mode(&full, "DEF_DS_LONGWAVE_LAPSE_RATE"),
        &FieldMode::Hidden,
        "a non-glacier site does not use the glacier longwave lapse rate"
    );

    let glacier_longwave_ii = runtime_states(
        "&nl_colm
 SITE_landtype=15
 DEF_USE_Forcing_Downscaling=.true.
 DEF_DS_longwave_adjust_scheme='II'
/
",
        &["SinglePoint", "LULC_IGBP"],
    );
    assert_eq!(
        mode(&glacier_longwave_ii, "DEF_DS_LONGWAVE_LAPSE_RATE"),
        &FieldMode::Editable
    );

    let simple = runtime_states(
        "&nl_colm
 DEF_USE_Forcing_Downscaling=.false.
 DEF_USE_Forcing_Downscaling_Simple=.true.
/\n",
        &["SinglePoint", "LULC_IGBP"],
    );
    for name in [
        "DEF_DS_TEMP_LAPSE_RATE",
        "DEF_DS_LONGWAVE_LIMIT",
        "DEF_DS_SHORTWAVE_SIMPLE_LIMIT",
    ] {
        assert_eq!(mode(&simple, name), &FieldMode::Editable, "{name}");
    }
    assert_eq!(mode(&simple, "DEF_DS_SHORTWAVE_LIMIT"), &FieldMode::Hidden);

    let irrigated_crop = runtime_states(
        "&nl_colm
 SITE_landtype=12
 DEF_USE_IRRIGATION=.true.
/
",
        &["SinglePoint", "LULC_IGBP", "CROP"],
    );
    for name in [
        "DEF_TUNING_CROP_PLANTING_DAY",
        "DEF_TUNING_IRRIGATION_START_SEC",
        "DEF_TUNING_IRRIGATION_DURATION_SEC",
        "DEF_TUNING_IRRIGATION_MAX_DEPTH",
        "DEF_TUNING_IRRIGATION_THRESHOLD_FRACTION",
        "DEF_TUNING_IRRIGATION_SUPPLY_FRACTION",
        "DEF_TUNING_IRRIGATION_MIN_CPHASE",
        "DEF_TUNING_IRRIGATION_MAX_CPHASE",
        "DEF_TUNING_IRRIGATION_PONDMX",
    ] {
        assert_eq!(mode(&irrigated_crop, name), &FieldMode::Editable, "{name}");
    }
}

#[test]
fn runoff_fields_follow_the_selected_scheme_and_live_call_paths() {
    for scheme in 0..=3 {
        let states = runtime_states(
            &format!("&nl_colm\n DEF_Runoff_SCHEME={scheme}\n/\n"),
            &["LULC_IGBP"],
        );
        assert_eq!(
            mode(&states, "DEF_TOPMOD_method"),
            if scheme == 0 {
                &FieldMode::Editable
            } else {
                &FieldMode::Hidden
            },
            "TOPMODEL method under runoff scheme {scheme}"
        );
        assert_eq!(
            mode(&states, "DEF_VIC_OPT"),
            if scheme == 1 {
                &FieldMode::Editable
            } else {
                &FieldMode::Hidden
            },
            "VIC option under runoff scheme {scheme}"
        );
        for name in [
            "DEF_TUNING_SMPMAX",
            "DEF_TUNING_SIMPLE_VIC_DS",
            "DEF_TUNING_SIMPLE_VIC_WS",
        ] {
            assert_eq!(
                mode(&states, name),
                &FieldMode::Hidden,
                "{name} has no live caller under runoff scheme {scheme}"
            );
        }
    }
}

#[test]
fn expert_core_tuning_validation_matches_fortran_limits() {
    let ok = colm_namelist::parse(
        "&nl_colm
\
         DEF_TUNING_ZLND=.01
\
         DEF_TUNING_CAPR=2.0
\
         DEF_TUNING_CNFAC=.5
\
         DEF_TUNING_WIMP=.5
\
         DEF_TUNING_SMPMAX=-10.
\
         DEF_TUNING_SMPMIN=-20.
\
         DEF_TUNING_SMPMAX_HR=-2.
\
         DEF_TUNING_SMPMIN_HR=-3.
\
         DEF_TUNING_SIMPLE_VIC_DS=.1
\
         DEF_TUNING_SIMPLE_VIC_WS=.6
\
         DEF_TUNING_IRRIGATION_START_SEC=21600.
\
         DEF_TUNING_IRRIGATION_DURATION_SEC=3600.
\
         DEF_TUNING_IRRIGATION_MIN_CPHASE=1.
\
         DEF_TUNING_IRRIGATION_MAX_CPHASE=4.
\
         DEF_TUNING_CROP_PLANTING_DAY=120.
\
         DEF_PH_ROOT_RADIUS=2.9e-4
\
         DEF_OZONE_KO3=0.
\
         DEF_DS_TEMP_LAPSE_RATE=0.
\
         DEF_DS_SHORTWAVE_LIMIT=1.
/\n",
    )
    .unwrap();
    validate_expert_tuning(
        &ok,
        [
            "DEF_TUNING_ZLND",
            "DEF_TUNING_CAPR",
            "DEF_TUNING_CNFAC",
            "DEF_TUNING_WIMP",
            "DEF_TUNING_SMPMAX",
            "DEF_TUNING_SMPMIN",
            "DEF_TUNING_SMPMAX_HR",
            "DEF_TUNING_SMPMIN_HR",
            "DEF_TUNING_SIMPLE_VIC_DS",
            "DEF_TUNING_SIMPLE_VIC_WS",
            "DEF_TUNING_IRRIGATION_START_SEC",
            "DEF_TUNING_IRRIGATION_DURATION_SEC",
            "DEF_TUNING_IRRIGATION_MIN_CPHASE",
            "DEF_TUNING_IRRIGATION_MAX_CPHASE",
            "DEF_TUNING_CROP_PLANTING_DAY",
            "DEF_PH_ROOT_RADIUS",
            "DEF_OZONE_KO3",
            "DEF_DS_TEMP_LAPSE_RATE",
            "DEF_DS_SHORTWAVE_LIMIT",
        ]
        .into_iter()
        .map(String::from),
    )
    .unwrap();

    for (name, value, message) in [
        ("DEF_TUNING_ZLND", "0.", "大于 0"),
        ("DEF_TUNING_CNFAC", "1.1", "0 到 1"),
        ("DEF_TUNING_WIMP", "1.", "小于 1"),
        ("DEF_TUNING_SIMPLE_VIC_DS", "0.", "大于 0"),
        ("DEF_TUNING_IRRIGATION_START_SEC", "86400.", "86400（不含）"),
        ("DEF_TUNING_IRRIGATION_THRESHOLD_FRACTION", "1.1", "0 到 1"),
        ("DEF_TUNING_CROP_PLANTING_DAY", "367.", "1 到 366"),
        ("DEF_TUNING_CROP_PLANTING_DAY", "120.5", "整数"),
        ("DEF_OZONE_KO3", "-0.1", "不小于 0"),
        ("DEF_DS_TEMP_LAPSE_RATE", "-0.1", "不小于 0"),
    ] {
        let text = format!("&nl_colm\n {name}={value}\n/\n");
        let doc = colm_namelist::parse(&text).unwrap();
        let err = validate_expert_tuning(&doc, [name.to_string()]).unwrap_err();
        assert!(err.contains(message), "{name}: {err}");
    }

    let bad_pair = colm_namelist::parse(
        "&nl_colm
 DEF_TUNING_SMPMAX=-20.
 DEF_TUNING_SMPMIN=-10.
/\n",
    )
    .unwrap();
    let err = validate_expert_tuning(
        &bad_pair,
        ["DEF_TUNING_SMPMAX".into(), "DEF_TUNING_SMPMIN".into()],
    )
    .unwrap_err();
    assert!(err.contains("DEF_TUNING_SMPMIN"), "{err}");

    for (text, names, message) in [
        (
            "&nl_colm\n DEF_TUNING_SIMPLE_VIC_DS=.8\n DEF_TUNING_SIMPLE_VIC_WS=.6\n/\n",
            ["DEF_TUNING_SIMPLE_VIC_DS", "DEF_TUNING_SIMPLE_VIC_WS"],
            "小于等于",
        ),
        (
            "&nl_colm\n DEF_TUNING_IRRIGATION_MIN_CPHASE=3.\n DEF_TUNING_IRRIGATION_MAX_CPHASE=2.\n/\n",
            [
                "DEF_TUNING_IRRIGATION_MIN_CPHASE",
                "DEF_TUNING_IRRIGATION_MAX_CPHASE",
            ],
            "起始作物阶段",
        ),
    ] {
        let doc = colm_namelist::parse(text).unwrap();
        let err = validate_expert_tuning(&doc, names.into_iter().map(String::from)).unwrap_err();
        assert!(err.contains(message), "{err}");
    }
}

#[test]
fn interception_choices_expose_all_eight_schemes_in_both_engines() {
    let macros = ["SinglePoint", "LULC_IGBP"].into_iter().collect();
    let fortran =
        field_states_for_engine_at("&nl_colm\n/\n", &macros, None, Some("fortran")).unwrap();
    let rust = field_states_for_engine_at("&nl_colm\n/\n", &macros, None, Some("rust")).unwrap();
    let expected = ["1", "2", "3", "4", "5", "6", "7", "8"];
    assert_eq!(
        runtime_state(&rust, "DEF_Interception_scheme").allowed_values,
        expected
    );
    assert_eq!(
        runtime_state(&fortran, "DEF_Interception_scheme").allowed_values,
        expected
    );

    let fallback = runtime_states("&nl_colm\n/\n", &["SinglePoint", "LULC_IGBP"]);
    assert_eq!(
        runtime_state(&fallback, "DEF_Interception_scheme").allowed_values,
        expected
    );
}

#[test]
fn lake_wetland_and_hyperspectral_fields_follow_actual_capabilities() {
    assert_eq!(
        super::field_section("DEF_HighResUrban_albedo", Some("nl_colm")),
        Some("地表数据")
    );
    // IGBP constants in MOD_Vars_Global.F90: WATERBODY=17, WETLAND=11.
    for (landtype, visible, hidden) in [
        (17, "DEF_USE_Dynamic_Lake", "DEF_USE_Dynamic_Wetland"),
        (11, "DEF_USE_Dynamic_Wetland", "DEF_USE_Dynamic_Lake"),
    ] {
        let text = format!("&nl_colm\n SITE_landtype={landtype}\n/\n");
        let states = runtime_states(&text, &["SinglePoint", "LULC_IGBP"]);
        assert_eq!(
            mode(&states, visible),
            &FieldMode::Editable,
            "landtype {landtype}"
        );
        assert_eq!(
            mode(&states, hidden),
            &FieldMode::Hidden,
            "landtype {landtype}"
        );
    }
    let regular = runtime_states("&nl_colm\n/\n", &["SinglePoint", "LULC_IGBP"]);
    let spectral = runtime_states(
        "&nl_colm\n/\n",
        &["SinglePoint", "LULC_IGBP", "HYPERSPECTRAL"],
    );
    for name in [
        "DEF_HighResSoil",
        "DEF_HighResVeg",
        "DEF_PROSPECT",
        "DEF_HighResUrban_albedo",
    ] {
        assert_eq!(mode(&regular, name), &FieldMode::Hidden, "{name}");
    }
    for name in [
        "DEF_HighResSoil",
        "DEF_HighResVeg",
        "DEF_PROSPECT",
        "DEF_HighResUrban_albedo",
    ] {
        let state = runtime_state(&spectral, name);
        assert_eq!(
            state.mode,
            FieldMode::Editable,
            "{name}: {:?}",
            state.reason
        );
    }
}

#[test]
fn runtime_choices_prevent_invalid_singlepoint_combinations() {
    let states = runtime_states(
        "&nl_colm\n\
         DEF_USE_Forcing_Downscaling=.true.\n\
         DEF_USE_Forcing_Downscaling_Simple=.false.\n\
         DEF_USE_MEDLYNST=.true.\n\
         DEF_USE_WUEST=.false.\n/\n",
        &["SinglePoint", "LULC_IGBP"],
    );
    assert_eq!(
        runtime_state(&states, "DEF_USE_Forcing_Downscaling_Simple").allowed_values,
        [".false."]
    );
    assert_eq!(
        runtime_state(&states, "DEF_DS_precipitation_adjust_scheme").allowed_values,
        ["I", "II"]
    );
    assert_eq!(
        runtime_state(&states, "DEF_USE_WUEST").allowed_values,
        [".false."]
    );
}

#[test]
fn spatial_runtime_does_not_offer_the_unlaunched_python_mpi_scheme() {
    let states = runtime_states(
        "&nl_colm\n\
         DEF_USE_Forcing_Downscaling=.true.\n\
         DEF_USE_Forcing_Downscaling_Simple=.false.\n/\n",
        &["GRIDBASED", "FLAT_SPMD", "USEMPI"],
    );
    assert_eq!(
        runtime_state(&states, "DEF_DS_precipitation_adjust_scheme").allowed_values,
        ["I", "II"]
    );
}

#[test]
fn batch_visibility_uses_every_case_instead_of_a_representative() {
    let bgc_off = runtime_states(
        "&nl_colm\n\
         DEF_USE_LCT=.false.\n\
         DEF_USE_PFT=.true.\n\
         DEF_USE_BGC=.false.\n\
         DEF_USE_SoilInit=.false.\n/\n",
        &["SinglePoint", "LULC_IGBP"],
    );
    let bgc_on = runtime_states(
        "&nl_colm\n\
         DEF_USE_LCT=.false.\n\
         DEF_USE_PFT=.true.\n\
         DEF_USE_BGC=.true.\n\
         DEF_USE_SoilInit=.false.\n/\n",
        &["SinglePoint", "LULC_IGBP"],
    );
    let merged = super::merge_field_states(&[bgc_off, bgc_on]);

    let nitrif = runtime_state(&merged, "DEF_USE_NITRIF");
    assert_eq!(nitrif.mode, FieldMode::Editable);
    assert!(nitrif.mixed, "批量条件差异必须显式警告");
    assert_eq!(
        mode(&merged, "DEF_file_SoilInit"),
        &FieldMode::Hidden,
        "所有算例都不使用的子字段才应隐藏"
    );
}

#[test]
fn batch_runtime_choices_are_intersected_and_empty_intersections_are_locked() {
    let full = runtime_states(
        "&nl_colm\n\
         DEF_USE_Forcing_Downscaling=.true.\n\
         DEF_USE_Forcing_Downscaling_Simple=.false.\n/\n",
        &["SinglePoint", "LULC_IGBP"],
    );
    let simple = runtime_states(
        "&nl_colm\n\
         DEF_USE_Forcing_Downscaling=.false.\n\
         DEF_USE_Forcing_Downscaling_Simple=.true.\n/\n",
        &["SinglePoint", "LULC_IGBP"],
    );
    let merged = super::merge_field_states(&[full, simple]);
    assert_eq!(
        runtime_state(&merged, "DEF_USE_Forcing_Downscaling").allowed_values,
        [".false."]
    );
    assert_eq!(
        runtime_state(&merged, "DEF_USE_Forcing_Downscaling_Simple").allowed_values,
        [".false."]
    );

    // 人工构造两个互斥的合法值，锁定“空交集不能被误解为无限制”的语义。
    let mut left = runtime_states("&nl_colm\n/\n", &["SinglePoint", "LULC_IGBP"]);
    let mut right = left.clone();
    runtime_state_mut(&mut left, "DEF_USE_WUEST").allowed_values = vec![".true."];
    runtime_state_mut(&mut right, "DEF_USE_WUEST").allowed_values = vec![".false."];
    let merged = super::merge_field_states(&[left, right]);
    let wuest = runtime_state(&merged, "DEF_USE_WUEST");
    assert_eq!(wuest.mode, FieldMode::Disabled);
    assert!(wuest.allowed_values.is_empty());
    assert!(wuest.mixed);
    assert!(wuest.reason.unwrap().contains("没有共同合法值"));
}

#[test]
fn explicit_override_export_import_round_trip_omits_inherited_defaults() {
    let dirs = batch(
        "parameter-override-roundtrip",
        &["&nl_colm\n DEF_CASE_NAME='case0'\n DEF_TUNING_ZLND=0.02\n/\n"],
    );
    let bundle = export_parameter_overrides(dirs.clone(), None).unwrap();
    let records = &bundle.cases[0].records;
    assert!(records
        .iter()
        .any(|record| { record.parameter_id == "case:DEF_TUNING_ZLND" && record.value == "0.02" }));
    assert!(!records
        .iter()
        .any(|record| record.raw_key == "DEF_TUNING_CAPR"));

    tauri::async_runtime::block_on(reset_field_batch(
        dirs.clone(),
        "DEF_TUNING_ZLND".into(),
        None,
    ))
    .unwrap();
    let json = serde_json::to_string(&bundle).unwrap();
    let preview = preview_import_parameter_overrides(dirs.clone(), json.clone(), None).unwrap();
    assert!(preview.can_apply, "{:#?}", preview.items);
    let before = std::fs::read_to_string(std::path::Path::new(&dirs[0]).join("case.nml")).unwrap();
    assert!(apply_import_parameter_overrides(
        dirs.clone(),
        json.clone(),
        "stale-preview-token".into(),
        None,
    )
    .is_err());
    assert_eq!(
        std::fs::read_to_string(std::path::Path::new(&dirs[0]).join("case.nml")).unwrap(),
        before
    );
    let applied =
        apply_import_parameter_overrides(dirs.clone(), json, preview.version_token, None).unwrap();
    assert_eq!(applied.changed, 1);
    let text = std::fs::read_to_string(std::path::Path::new(&dirs[0]).join("case.nml")).unwrap();
    let doc = colm_namelist::parse(&text).unwrap();
    assert_eq!(
        doc.get("DEF_TUNING_ZLND").map(ToString::to_string),
        Some("0.02".into())
    );
}

#[test]
fn process_export_omits_present_values_equal_to_fortran_code_defaults() {
    let dirs = batch(
        "parameter-process-default-export",
        &["&nl_colm\n DEF_CASE_NAME='case0'\n/\n"],
    );
    std::fs::write(
        std::path::Path::new(&dirs[0]).join("methane_parameter.nml"),
        "&nl_colm_methane_parameter\n DEF_METHANE%q10methane=2.\n DEF_METHANE%f_methane=0.25\n/\n",
    )
    .unwrap();
    let bundle = export_parameter_overrides(dirs, None).unwrap();
    let records = &bundle.cases[0].records;
    assert!(!records
        .iter()
        .any(|record| record.raw_key == "DEF_METHANE%q10methane"));
    assert!(records
        .iter()
        .any(|record| { record.raw_key == "DEF_METHANE%f_methane" && record.value == "0.25" }));
}

/// 逐地类的 `DEF_LC_X(lc)` 按地类导出，导入到没有本站地类的格点算例也落在同一个地类格。
#[test]
fn indexed_land_class_overrides_export_and_import_by_class() {
    let source = batch(
        "parameter-export-lc-class",
        &["&nl_colm\n DEF_CASE_NAME='case0'\n DEF_USE_LCT=.true.\n DEF_USE_USGS=.false.\n DEF_LC_VMAX25(10)=40.\n/\n"],
    );
    let bundle = export_parameter_overrides(source, None).unwrap();
    let record = bundle.cases[0]
        .records
        .iter()
        .find(|record| record.raw_key == "DEF_LC_VMAX25")
        .unwrap();
    assert_eq!(record.scope_instance.index, Some(10));
    assert_eq!(record.scope_instance.scheme.as_deref(), Some("IGBP"));
    let target = batch(
        "parameter-import-lc-grid",
        &["&nl_colm\n DEF_CASE_NAME='case0'\n DEF_USE_LCT=.true.\n DEF_USE_USGS=.false.\n/\n"],
    );
    let json = serde_json::to_string(&bundle).unwrap();
    let preview = preview_import_parameter_overrides(target.clone(), json.clone(), None).unwrap();
    assert!(preview.can_apply, "{:#?}", preview.items);
    apply_import_parameter_overrides(target.clone(), json, preview.version_token, None).unwrap();
    let doc = colm_namelist::parse(
        &std::fs::read_to_string(std::path::Path::new(&target[0]).join("case.nml")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        doc.get("DEF_LC_VMAX25(10)")
            .and_then(|value| value.as_f64()),
        Some(40.0)
    );
    assert!(doc.get("DEF_LC_VMAX25").is_none());
}

#[test]
fn parameter_import_refuses_igbp_to_usgs_numeric_index_copy() {
    let source = batch(
        "parameter-export-igbp",
        &["&nl_colm\n DEF_CASE_NAME='case0'\n DEF_USE_LCT=.true.\n DEF_USE_USGS=.false.\n SITE_landtype=5\n DEF_LC_VMAX25=40.\n/\n"],
    );
    let bundle = export_parameter_overrides(source, None).unwrap();
    let target = batch(
        "parameter-import-usgs",
        &["&nl_colm\n DEF_CASE_NAME='case0'\n DEF_USE_LCT=.true.\n DEF_USE_USGS=.true.\n SITE_landtype=5\n/\n"],
    );
    let before =
        std::fs::read_to_string(std::path::Path::new(&target[0]).join("case.nml")).unwrap();
    let preview = preview_import_parameter_overrides(
        target.clone(),
        serde_json::to_string(&bundle).unwrap(),
        None,
    )
    .unwrap();
    assert!(!preview.can_apply);
    assert!(preview.items.iter().any(|item| item
        .reason
        .as_deref()
        .is_some_and(|reason| reason.contains("IGBP 与 USGS"))));
    assert_eq!(
        std::fs::read_to_string(std::path::Path::new(&target[0]).join("case.nml")).unwrap(),
        before
    );
}

#[test]
fn pft_matrix_multi_cell_write_is_one_atomic_case_batch() {
    let dirs = batch(
        "pft-matrix-atomic",
        &[
            "&nl_colm\n DEF_USE_LCT=.false.\n DEF_USE_PFT=.true.\n DEF_USE_PC=.false.\n SITE_landtype=5\n/\n",
            "&nl_colm\n DEF_USE_LCT=.false.\n DEF_USE_PFT=.true.\n DEF_USE_PC=.false.\n SITE_landtype=5\n/\n",
        ],
    );
    let kernel = pft_test_kernel("matrix-atomic");
    let result = set_pft_parameters(
        vec![
            PftBatchChange {
                dirs: dirs.clone(),
                pft_type: 13,
                name: "DEF_PFT_VMAX25".into(),
                value: Some("55".into()),
            },
            PftBatchChange {
                dirs: dirs.clone(),
                pft_type: 14,
                name: "DEF_PFT_VMAX25".into(),
                value: Some("65".into()),
            },
        ],
        kernel.display().to_string(),
    )
    .unwrap();
    assert_eq!(result.changed, 2);
    for dir in dirs {
        let text = std::fs::read_to_string(std::path::Path::new(&dir).join("case.nml")).unwrap();
        assert!(text.contains("DEF_PFT_VMAX25(14) = 55"));
        assert!(text.contains("DEF_PFT_VMAX25(15) = 65"));
    }
}

#[test]
fn spatial_cases_hide_site_fields_and_lock_the_generated_grid() {
    let text = "&nl_colm\n DEF_CASE_NAME = 'pr'\n DEF_USE_LCT = .true.\n/\n";
    let mode = |states: &[FieldState], name: &str| {
        states
            .iter()
            .find(|s| s.name == name)
            .unwrap_or_else(|| panic!("{name} has no state"))
            .mode
    };
    for (grid, macros) in [
        ("catchment", ["CATCHMENT", "CatchLateralFlow", "LULC_IGBP"]),
        ("latlon", ["GRIDBASED", "GridRiverLakeFlow", "LULC_IGBP"]),
    ] {
        let have: std::collections::BTreeSet<&str> = macros.into_iter().collect();
        let states = field_states_for_at(text, &have, None).unwrap();
        for site in [
            "SITE_fsitedata",
            "SITE_lon_location",
            "USE_SITE_LAI",
            "USE_SITE_ForcingReadAhead",
        ] {
            assert!(
                matches!(mode(&states, site), FieldMode::Hidden),
                "{grid}: {site}"
            );
        }
        assert!(
            matches!(mode(&states, "DEF_domain%edgew"), FieldMode::Disabled),
            "{grid}"
        );
        let catchment = grid == "catchment";
        assert_eq!(
            matches!(mode(&states, "DEF_CatchmentMesh_data"), FieldMode::Disabled),
            catchment,
            "{grid}"
        );
        assert_eq!(
            matches!(mode(&states, "DEF_file_mesh"), FieldMode::Hidden),
            catchment,
            "{grid}"
        );
        assert_eq!(
            matches!(mode(&states, "DEF_GRIDBASED_lon_res"), FieldMode::Disabled),
            !catchment,
            "{grid}"
        );
        // 网格过滤会改掉向导生成的网格掩膜：空间算例一律不给改。
        assert!(
            matches!(mode(&states, "DEF_file_mesh_filter"), FieldMode::Hidden),
            "{grid}"
        );
        for name in [
            "DEF_BlockInfoFile",
            "DEF_AverageElementSize",
            "DEF_nx_blocks",
            "DEF_ny_blocks",
            "DEF_PIO_groupsize",
            "DEF_nIO_eq_nBlock",
        ] {
            assert!(
                matches!(mode(&states, name), FieldMode::Hidden),
                "{grid}: {name}"
            );
        }
    }
}

#[test]
fn the_river_switch_hides_the_other_river_fields() {
    let mode = |states: &[FieldState], name: &str| {
        states
            .iter()
            .find(|s| s.name == name)
            .unwrap_or_else(|| panic!("{name} has no state"))
            .mode
    };
    let have: std::collections::BTreeSet<&str> = ["GRIDBASED", "GridRiverLakeFlow", "LULC_IGBP"]
        .into_iter()
        .collect();
    let on = field_states_for_at("&nl_colm\n DEF_USE_LCT = .true.\n/\n", &have, None).unwrap();
    assert!(matches!(
        mode(&on, "DEF_USE_GridRiverLakeFlow"),
        FieldMode::Editable
    ));
    assert!(matches!(
        mode(&on, "DEF_Reservoir_Method"),
        FieldMode::Editable
    ));
    assert!(matches!(
        mode(&on, "DEF_UnitCatchment_regional"),
        FieldMode::Hidden
    ));
    let off = field_states_for_at(
        "&nl_colm\n DEF_USE_LCT = .true.\n DEF_USE_GridRiverLakeFlow = .false.\n/\n",
        &have,
        None,
    )
    .unwrap();
    assert!(matches!(
        mode(&off, "DEF_USE_GridRiverLakeFlow"),
        FieldMode::Editable
    ));
    for name in [
        "DEF_Reservoir_Method",
        "DEF_UnitCatchment_file",
        "DEF_USE_LEVEE",
    ] {
        assert!(matches!(mode(&off, name), FieldMode::Hidden), "{name}");
    }
    let catchment: std::collections::BTreeSet<&str> =
        ["CATCHMENT", "CatchLateralFlow", "LULC_IGBP"]
            .into_iter()
            .collect();
    let states =
        field_states_for_at("&nl_colm\n DEF_USE_LCT = .true.\n/\n", &catchment, None).unwrap();
    assert!(matches!(
        mode(&states, "DEF_USE_GridRiverLakeFlow"),
        FieldMode::Hidden
    ));
}

#[test]
fn reservoir_parameter_file_only_shows_with_reservoir_method_one() {
    let text = "&nl_colm\n DEF_USE_LCT = .true.\n/\n";
    let states = runtime_states(text, LATLON_KERNEL);
    assert!(matches!(
        mode(&states, "DEF_ReservoirPara_file"),
        FieldMode::Hidden
    ));
    let text = "&nl_colm\n DEF_USE_LCT = .true.\n DEF_Reservoir_Method = 1\n/\n";
    let states = runtime_states(text, LATLON_KERNEL);
    assert!(matches!(
        mode(&states, "DEF_ReservoirPara_file"),
        FieldMode::Editable
    ));
}

const CATCHMENT_KERNEL: &[&str] = &["CATCHMENT", "CatchLateralFlow", "LULC_IGBP", "URBAN_MODEL"];
const LATLON_KERNEL: &[&str] = &["GRIDBASED", "GridRiverLakeFlow", "LULC_IGBP", "URBAN_MODEL"];
const UNSTRUCTURED_KERNEL: &[&str] = &[
    "UNSTRUCTURED",
    "GridRiverLakeFlow",
    "LULC_IGBP",
    "URBAN_MODEL",
];

#[test]
fn river_page_shows_only_the_fields_each_routing_reads() {
    let text = "&nl_colm\n DEF_USE_LCT = .true.\n/\n";
    let catchment = runtime_states(text, CATCHMENT_KERNEL);
    for name in [
        "DEF_ElementNeighbour_file",
        "DEF_USE_EstimatedRiverDepth",
        "DEF_Reservoir_Method",
    ] {
        assert!(
            !matches!(mode(&catchment, name), FieldMode::Hidden),
            "{name}"
        );
    }
    for name in [
        "DEF_UnitCatchment_file",
        "DEF_USE_LEVEE",
        "DEF_CaMa_FloodFeedback",
    ] {
        assert!(
            matches!(mode(&catchment, name), FieldMode::Hidden),
            "{name}"
        );
    }
    let latlon = runtime_states(text, LATLON_KERNEL);
    for name in ["DEF_ElementNeighbour_file", "DEF_CaMa_FloodFeedback"] {
        assert!(matches!(mode(&latlon, name), FieldMode::Hidden), "{name}");
    }
    assert!(matches!(
        mode(&latlon, "DEF_Reservoir_Method"),
        FieldMode::Editable
    ));
}

#[test]
fn catchment_lateral_flow_hides_the_runoff_schemes() {
    let text = "&nl_colm\n DEF_USE_LCT = .true.\n/\n";
    let catchment = runtime_states(text, CATCHMENT_KERNEL);
    let latlon = runtime_states(text, LATLON_KERNEL);
    for name in [
        "DEF_Runoff_SCHEME",
        "DEF_TOPMOD_method",
        "DEF_TUNING_TOPMOD_DECAY",
        "DEF_USE_VariablySaturatedFlow",
    ] {
        assert!(
            matches!(mode(&catchment, name), FieldMode::Hidden),
            "{name}"
        );
    }
    // 经纬度网格的变饱和流由 van Genuchten 缺省另行隐藏，这里只对照产流方案。
    assert!(!matches!(
        mode(&latlon, "DEF_Runoff_SCHEME"),
        FieldMode::Hidden
    ));
}

#[test]
fn flood_feedback_is_offered_only_when_its_preconditions_hold() {
    let base = "&nl_colm\n DEF_USE_LCT = .true.\n DEF_USE_VariablySaturatedFlow = .true.\n";
    let ready = format!("{base} DEF_Runoff_SCHEME = 0\n/\n");
    let states = runtime_states(&ready, LATLON_KERNEL);
    assert!(matches!(
        mode(&states, "DEF_GridRiverLake_FloodFeedback"),
        FieldMode::Editable
    ));
    let wrong_runoff = format!("{base} DEF_Runoff_SCHEME = 1\n/\n");
    let states = runtime_states(&wrong_runoff, LATLON_KERNEL);
    assert!(matches!(
        mode(&states, "DEF_GridRiverLake_FloodFeedback"),
        FieldMode::Disabled
    ));
    // 已经打开但条件不满足：仍显示，只允许关掉。
    let stale =
        format!("{base} DEF_GridRiverLake_FloodFeedback = .true.\n DEF_Runoff_SCHEME = 1\n/\n");
    let states = runtime_states(&stale, LATLON_KERNEL);
    let state = runtime_state(&states, "DEF_GridRiverLake_FloodFeedback");
    assert!(matches!(state.mode, FieldMode::Editable));
    assert_eq!(state.allowed_values, vec![".false."]);
    let states = runtime_states(&ready, LATLON_KERNEL);
    assert!(matches!(
        mode(&states, "DEF_GridRiverLake_FloodInfiltMax"),
        FieldMode::Hidden
    ));
    // 没显式打开变饱和流，但用 van Genuchten（缺省）时上游会强制打开：同样可选。
    let implicit_vsf =
        "&nl_colm\n DEF_USE_LCT = .true.\n DEF_USE_VariablySaturatedFlow = .false.\n \
                        DEF_Runoff_SCHEME = 0\n/\n";
    let states = runtime_states(implicit_vsf, LATLON_KERNEL);
    assert!(matches!(
        mode(&states, "DEF_GridRiverLake_FloodFeedback"),
        FieldMode::Editable
    ));
    let states = runtime_states(&ready, CATCHMENT_KERNEL);
    assert!(matches!(
        mode(&states, "DEF_GridRiverLake_FloodFeedback"),
        FieldMode::Hidden
    ));
    // PR 512 allows feedback together with LULCC; the Rust engine supports it
    // for single-process LULCC (multi-process LULCC is rejected elsewhere).
    let with_lulcc = format!("{base} DEF_Runoff_SCHEME = 0\n DEF_USE_LULCC = .true.\n/\n");
    let states = runtime_states(&with_lulcc, LATLON_KERNEL);
    assert!(matches!(
        mode(&states, "DEF_GridRiverLake_FloodFeedback"),
        FieldMode::Editable
    ));
}

#[test]
fn vector_history_is_offered_only_on_unstructured_kernels() {
    let text = "&nl_colm\n DEF_USE_LCT = .true.\n/\n";
    assert!(!matches!(
        mode(
            &runtime_states(text, UNSTRUCTURED_KERNEL),
            "DEF_HISTORY_IN_VECTOR"
        ),
        FieldMode::Hidden
    ));
    for kernel in [LATLON_KERNEL, CATCHMENT_KERNEL] {
        assert!(matches!(
            mode(&runtime_states(text, kernel), "DEF_HISTORY_IN_VECTOR"),
            FieldMode::Hidden
        ));
    }
}

#[test]
fn spatial_dynamic_water_bodies_do_not_depend_on_a_site_landtype() {
    let text = "&nl_colm\n DEF_USE_LCT = .true.\n/\n";
    let states = runtime_states(text, LATLON_KERNEL);
    for name in [
        "DEF_USE_Dynamic_Lake",
        "DEF_USE_Dynamic_Wetland",
        "DEF_TUNING_WETWATMAX",
    ] {
        assert!(!matches!(mode(&states, name), FieldMode::Hidden), "{name}");
    }
}

#[test]
fn forced_lai_switches_can_only_be_restored() {
    let lulcc = "&nl_colm\n DEF_USE_LCT = .true.\n DEF_USE_LULCC = .true.\n DEF_LAI_CHANGE_YEARLY = .false.\n/\n";
    let states = runtime_states(lulcc, LATLON_KERNEL);
    let state = runtime_state(&states, "DEF_LAI_CHANGE_YEARLY");
    assert!(matches!(state.mode, FieldMode::Editable));
    assert_eq!(state.allowed_values, vec![".true."]);
    assert!(matches!(
        mode(&states, "DEF_LAI_MONTHLY"),
        FieldMode::Hidden
    ));

    let pft = "&nl_colm\n DEF_USE_PFT = .true.\n DEF_LAI_MONTHLY = .false.\n/\n";
    let states = runtime_states(pft, LATLON_KERNEL);
    let state = runtime_state(&states, "DEF_LAI_MONTHLY");
    assert!(matches!(state.mode, FieldMode::Editable));
    assert_eq!(state.allowed_values, vec![".true."]);
}

#[test]
fn rust_unported_history_switches_hide_until_changed() {
    let text = "&nl_colm\n DEF_USE_LCT = .true.\n/\n";
    let states = runtime_states(text, LATLON_KERNEL);
    for name in [
        "DEF_Output_2mWMO",
        "DEF_URBAN_ONLY",
        "DEF_HIST_mode",
        "DEF_HIST_WriteBack",
        "DEF_HIST_grid_as_model_mesh",
        "DEF_SUBGRID_SCHEME",
    ] {
        assert!(matches!(mode(&states, name), FieldMode::Hidden), "{name}");
    }
    let changed = "&nl_colm\n DEF_USE_LCT = .true.\n DEF_Output_2mWMO = .true.\n DEF_HIST_mode = 'block'\n/\n";
    let states = runtime_states(changed, LATLON_KERNEL);
    for name in ["DEF_Output_2mWMO", "DEF_HIST_mode"] {
        let state = runtime_state(&states, name);
        assert!(matches!(state.mode, FieldMode::Editable), "{name}");
        assert!(state.reason.is_some(), "{name}");
    }
}

#[test]
fn baseflow_optimisation_is_not_tied_to_data_assimilation() {
    // 单块区域（多块区域 Rust 未移植，另有测试）。
    let text =
        "&nl_colm\n DEF_USE_LCT = .true.\n DEF_domain%edgew = 110.\n DEF_domain%edgee = 112.\n \
                DEF_domain%edges = 23.\n DEF_domain%edgen = 25.\n/\n";
    assert!(!matches!(
        mode(
            &runtime_states(text, LATLON_KERNEL),
            "DEF_Optimize_Baseflow"
        ),
        FieldMode::Hidden
    ));
    assert!(matches!(
        mode(
            &runtime_states(text, CATCHMENT_KERNEL),
            "DEF_Optimize_Baseflow"
        ),
        FieldMode::Hidden
    ));
}

#[test]
fn runtime_contract_rejects_catchment_only_gaps_and_bad_compression() {
    let dir = std::env::temp_dir();
    let facts = Some(super::KernelFacts {
        single: false,
        usgs: false,
        crop: false,
        catchment: true,
        grid_river: false,
    });
    for field in ["DEF_URBAN_RUN", "DEF_USE_LULCC"] {
        let doc = colm_namelist::parse(&format!(
            "&nl_colm\n DEF_USE_LCT = .true.\n DEF_URBAN_type_scheme = 2\n {field} = .true.\n/\n"
        ))
        .unwrap();
        let err = super::validate_runtime_contract(&doc, &dir, facts).unwrap_err();
        assert!(err.contains("流域网格") && err.contains(field), "{err}");
    }
    // 材料拆成 family 后没有单一字段可点名，流域网格的拦截只报「材料」。
    let doc =
        colm_namelist::parse("&nl_colm\n DEF_USE_LCT = .true.\n DEF_SOLUTE_NAMES = 'Cl'\n/\n")
            .unwrap();
    let err = super::validate_runtime_contract(&doc, &dir, facts).unwrap_err();
    assert!(
        err.contains("流域网格") && err.contains("示踪与物质输运"),
        "{err}"
    );
    let doc =
        colm_namelist::parse("&nl_colm\n DEF_USE_LCT = .true.\n DEF_HIST_CompressLevel = 12\n/\n")
            .unwrap();
    let err = super::validate_runtime_contract(&doc, &dir, None).unwrap_err();
    assert!(err.contains("DEF_HIST_CompressLevel"), "{err}");
}

#[test]
fn methane_inundation_options_follow_dynamic_wetland_and_river_routing() {
    assert_eq!(
        super::methane_inundation_options(false, false),
        ["wetwat", "satellite"]
    );
    assert_eq!(
        super::methane_inundation_options(false, true),
        ["wetwat", "satellite", "routing"]
    );
    assert_eq!(
        super::methane_inundation_options(true, false),
        ["wetwat", "satellite", "dynamic_wtd"]
    );
    assert_eq!(
        super::methane_inundation_options(true, true),
        ["wetwat", "satellite", "routing", "dynamic_wtd", "hybrid"]
    );
}

#[test]
fn check_equilibrium_stays_editable_with_an_engine_note() {
    let text = "&nl_colm\n DEF_USE_LCT = .true.\n/\n";
    let states = runtime_states(text, LATLON_KERNEL);
    let state = runtime_state(&states, "DEF_CheckEquilibrium");
    assert!(matches!(state.mode, FieldMode::Editable));
    assert!(state
        .reason
        .is_some_and(|reason| reason.contains("Fortran")));
}

/// 甲烷算例：向导选的淹没方案写进 CH4 文件；专家页改方案时动态湿地跟着改；派生的
/// `DEF_wetland_finundation_scheme` 显示方案号；方案与河湖、动态湿地不一致时运行前拦下。
#[test]
fn methane_inundation_mode_drives_dynamic_wetland_and_the_derived_scheme() {
    let dir = batch("methane-mode", &[SAMPLE]).remove(0);
    let fields = |mode: &str| {
        vec![
            FieldChange {
                path: "DEF_USE_PFT".into(),
                value: ".true.".into(),
            },
            FieldChange {
                path: "DEF_USE_LCT".into(),
                value: ".false.".into(),
            },
            FieldChange {
                path: "DEF_USE_BGC".into(),
                value: ".true.".into(),
            },
            FieldChange {
                path: "DEF_USE_NITRIF".into(),
                value: ".false.".into(),
            },
            FieldChange {
                path: "DEF_USE_METHANE".into(),
                value: ".true.".into(),
            },
            FieldChange {
                path: "DEF_METHANE_PARAM_FILE".into(),
                value: "standard_methane_parameter.nml".into(),
            },
            FieldChange {
                path: "DEF_USE_Dynamic_Wetland".into(),
                value: if mode == "hybrid" {
                    ".true."
                } else {
                    ".false."
                }
                .into(),
            },
            FieldChange {
                path: super::METHANE_MODE.into(),
                value: mode.into(),
            },
        ]
    };
    let case_dir = std::path::Path::new(&dir);
    // BGC 的运行前校验要求氮沉降数据在运行时目录里（样例的运行时目录是相对路径）。
    let ndep =
        case_dir.join("path/to/runtime/ndep/fndep_colm_hist_simyr1849-2006_1.9x2.5_c100428.nc");
    std::fs::create_dir_all(ndep.parent().unwrap()).unwrap();
    std::fs::write(&ndep, []).unwrap();
    super::apply_fields(&dir, &fields("hybrid")).unwrap();
    let ch4 = std::fs::read_to_string(case_dir.join("standard_methane_parameter.nml")).unwrap();
    assert!(
        ch4.contains("DEF_METHANE%inundation_mode  = 'hybrid'"),
        "{ch4}"
    );
    let case = std::fs::read_to_string(case_dir.join("case.nml")).unwrap();
    assert!(!case.contains("inundation_mode"), "{case}");

    let states = field_states_for_at(
        &case,
        &LATLON_KERNEL.iter().copied().collect(),
        Some(case_dir),
    )
    .unwrap();
    let scheme = runtime_state(&states, "DEF_wetland_finundation_scheme");
    assert_eq!(scheme.effective_value.as_deref(), Some("6"));
    assert_eq!(scheme.scope_label.as_deref(), Some("hybrid"));
    assert!(matches!(
        mode(&states, "DEF_USE_Dynamic_Wetland"),
        FieldMode::Disabled
    ));

    let doc = colm_namelist::parse(&case).unwrap();
    let grid_facts = super::KernelFacts {
        single: false,
        usgs: false,
        crop: false,
        catchment: false,
        grid_river: true,
    };
    let grid = Some(grid_facts);
    super::validate_runtime_contract(&doc, case_dir, grid).unwrap();
    let no_river = Some(super::KernelFacts {
        grid_river: false,
        ..grid_facts
    });
    let err = super::validate_runtime_contract(&doc, case_dir, no_river).unwrap_err();
    assert!(err.contains("网格河湖"), "{err}");

    // 专家页改成 routing：动态湿地同批关掉。
    super::set_process_parameter_field_batch(
        vec![dir.clone()],
        "standard_methane_parameter.nml".into(),
        super::METHANE_MODE.into(),
        "'routing'".into(),
    )
    .unwrap();
    let case = std::fs::read_to_string(case_dir.join("case.nml")).unwrap();
    let doc = colm_namelist::parse(&case).unwrap();
    assert!(!super::logical(&doc, "DEF_USE_Dynamic_Wetland"));
    super::validate_runtime_contract(&doc, case_dir, grid).unwrap();

    // 手改 case.nml 让两者打架：运行前拦下。
    let mut doc = doc;
    super::put(
        &mut doc,
        "DEF_USE_Dynamic_Wetland",
        colm_namelist::Value::Bool(true),
    )
    .unwrap();
    let err = super::validate_runtime_contract(&doc, case_dir, grid).unwrap_err();
    assert!(err.contains("DEF_USE_Dynamic_Wetland"), "{err}");
}

#[test]
fn eight_day_lai_and_landdata_site_lai_are_flagged_for_the_rust_engine() {
    let site: &[&str] = &["SinglePoint", "LULC_IGBP"];
    let text = "&nl_colm\n DEF_USE_LCT = .true.\n SITE_landtype = 10\n/\n";
    let states = runtime_states(text, site);
    // 缺省读站点 LAI：USE_SITE_LAI 不给关（Rust 不读 landdata 的单点 LAI）。
    assert!(matches!(mode(&states, "USE_SITE_LAI"), FieldMode::Hidden));
    let text =
        "&nl_colm\n DEF_USE_LCT = .true.\n SITE_landtype = 10\n DEF_LAI_MONTHLY = .false.\n/\n";
    let state = runtime_state(&runtime_states(text, site), "DEF_LAI_MONTHLY").clone();
    assert!(matches!(state.mode, FieldMode::Editable));
    assert_eq!(state.allowed_values, vec![".true."]);
    let state = runtime_state(&runtime_states(text, LATLON_KERNEL), "DEF_LAI_MONTHLY").clone();
    assert_eq!(state.allowed_values, vec![".true."]);
}

#[test]
fn dynamic_lake_follows_catchment_and_urban_limits() {
    let text = "&nl_colm\n DEF_USE_LCT = .true.\n/\n";
    assert!(matches!(
        mode(
            &runtime_states(text, CATCHMENT_KERNEL),
            "DEF_USE_Dynamic_Lake"
        ),
        FieldMode::Hidden
    ));
    let urban = "&nl_colm\n DEF_USE_LCT = .true.\n DEF_URBAN_RUN = .true.\n/\n";
    assert!(matches!(
        mode(
            &runtime_states(urban, LATLON_KERNEL),
            "DEF_USE_Dynamic_Lake"
        ),
        FieldMode::Hidden
    ));
    assert!(!matches!(
        mode(&runtime_states(text, LATLON_KERNEL), "DEF_USE_Dynamic_Lake"),
        FieldMode::Hidden
    ));
}

#[test]
fn baseflow_optimisation_needs_a_single_block_domain_for_rust() {
    let domain = |w: f64, e: f64, s: f64, n: f64| {
        format!(
            "&nl_colm\n DEF_USE_LCT = .true.\n DEF_domain%edgew = {w}\n DEF_domain%edgee = {e}\n \
             DEF_domain%edges = {s}\n DEF_domain%edgen = {n}\n/\n"
        )
    };
    let one = domain(110.0, 112.0, 23.0, 25.0);
    assert_eq!(
        super::spatial_blocks(&colm_namelist::parse(&one).unwrap()),
        1
    );
    assert!(!matches!(
        mode(
            &runtime_states(&one, LATLON_KERNEL),
            "DEF_Optimize_Baseflow"
        ),
        FieldMode::Hidden
    ));
    let many = domain(100.0, 120.0, 20.0, 30.0);
    assert_eq!(
        super::spatial_blocks(&colm_namelist::parse(&many).unwrap()),
        8
    );
    assert!(matches!(
        mode(
            &runtime_states(&many, LATLON_KERNEL),
            "DEF_Optimize_Baseflow"
        ),
        FieldMode::Hidden
    ));
}

#[test]
fn runtime_contract_mirrors_engine_entry_checks() {
    let dir = std::env::temp_dir();
    let grid = Some(super::KernelFacts {
        single: false,
        usgs: false,
        crop: false,
        catchment: false,
        grid_river: true,
    });
    let check = |extra: &str| {
        let doc =
            colm_namelist::parse(&format!("&nl_colm\n DEF_USE_LCT = .true.\n{extra}/\n")).unwrap();
        super::validate_runtime_contract(&doc, &dir, grid)
    };
    let err = check(" DEF_simulation_time%timestep = 1800.5\n").unwrap_err();
    assert!(err.contains("整秒"), "{err}");
    let err = check(" DEF_HIST_lon_res = 0.\n").unwrap_err();
    assert!(err.contains("DEF_HIST_lon_res"), "{err}");
    let err =
        check(" DEF_GridRiverLake_FloodFeedback = .true.\n DEF_Runoff_SCHEME = 1\n").unwrap_err();
    assert!(err.contains("漫滩回馈"), "{err}");
    check(" DEF_GridRiverLake_FloodFeedback = .true.\n DEF_Runoff_SCHEME = 0\n").unwrap();
    let err =
        check(" DEF_USE_LULCC = .true.\n DEF_simulation_time%start_year = 1997\n").unwrap_err();
    assert!(err.contains("1997"), "{err}");
    check(" DEF_USE_LULCC = .true.\n DEF_simulation_time%start_year = 1995\n").unwrap();
}

/// 输出变量开关写进 `DEF_HIST_vars_namelist` 指的文件（上游与 `colm-rs` 只从那里读），不写 case.nml。
#[test]
fn history_variable_toggles_go_to_the_history_namelist() {
    let dir = batch("history-toggle", &[SAMPLE]).remove(0);
    let case_dir = std::path::Path::new(&dir);
    tauri::async_runtime::block_on(super::set_field_batch(
        vec![dir.clone()],
        "DEF_hist_vars%fsena".into(),
        ".false.".into(),
        None,
    ))
    .unwrap();
    let case = std::fs::read_to_string(case_dir.join("case.nml")).unwrap();
    assert!(
        case.contains("DEF_HIST_vars_namelist = 'history.nml'"),
        "{case}"
    );
    assert!(!case.contains("DEF_hist_vars%"), "{case}");
    let history = std::fs::read_to_string(case_dir.join(super::HISTORY_FILE)).unwrap();
    assert!(history.contains("&nl_colm_history"), "{history}");
    assert!(
        history.contains("DEF_hist_vars%fsena = .false."),
        "{history}"
    );
    // 第二次改另一项：沿用同一个文件。
    tauri::async_runtime::block_on(super::set_field_batch(
        vec![dir.clone()],
        "DEF_hist_vars%fevpa".into(),
        ".false.".into(),
        None,
    ))
    .unwrap();
    let doc =
        colm_namelist::parse(&std::fs::read_to_string(case_dir.join("case.nml")).unwrap()).unwrap();
    let overrides = super::history_overrides(&doc, case_dir);
    assert_eq!(overrides.get("DEF_hist_vars%fsena"), Some(&false));
    assert_eq!(overrides.get("DEF_hist_vars%fevpa"), Some(&false));
}

#[test]
fn urban_forces_off_wue_hydraulics_and_their_parameters() {
    let urban = "&nl_colm\n DEF_USE_LCT = .true.\n DEF_URBAN_RUN = .true.\n/\n";
    let states = runtime_states(urban, LATLON_KERNEL);
    // 上游在城市时关掉 WUE 与植物水力：实际用 Ball–Berry，参数随之切换。
    assert!(matches!(mode(&states, "DEF_WUE_LAMBDA"), FieldMode::Hidden));
    assert!(matches!(mode(&states, "DEF_PH_KRMAX"), FieldMode::Hidden));
    assert!(!matches!(
        mode(&states, "DEF_BALL_BERRY_GRADM"),
        FieldMode::Hidden
    ));
    let natural = runtime_states("&nl_colm\n DEF_USE_LCT = .true.\n/\n", LATLON_KERNEL);
    assert!(!matches!(
        mode(&natural, "DEF_WUE_LAMBDA"),
        FieldMode::Hidden
    ));
    assert!(matches!(
        mode(&natural, "DEF_BALL_BERRY_GRADM"),
        FieldMode::Hidden
    ));
}

#[test]
fn subgrid_specific_surface_switches_follow_the_subgrid() {
    let lct = runtime_states("&nl_colm\n DEF_USE_LCT = .true.\n/\n", LATLON_KERNEL);
    let pc = runtime_states(
        "&nl_colm\n DEF_USE_LCT = .false.\n DEF_USE_PC = .true.\n/\n",
        LATLON_KERNEL,
    );
    let pft = runtime_states(
        "&nl_colm\n DEF_USE_LCT = .false.\n DEF_USE_PFT = .true.\n/\n",
        LATLON_KERNEL,
    );
    for name in ["DEF_FAST_PC", "DEF_SOLO_PFT"] {
        assert!(matches!(mode(&lct, name), FieldMode::Hidden), "{name}");
    }
    assert!(!matches!(mode(&pc, "DEF_FAST_PC"), FieldMode::Hidden));
    assert!(matches!(mode(&pc, "DEF_SOLO_PFT"), FieldMode::Hidden));
    assert!(!matches!(mode(&pft, "DEF_SOLO_PFT"), FieldMode::Hidden));
    // 2m WMO 只在经纬度网格；输出变量文件由输出变量页管理。
    assert!(matches!(
        mode(
            &runtime_states("&nl_colm\n DEF_USE_LCT = .true.\n/\n", UNSTRUCTURED_KERNEL),
            "DEF_Output_2mWMO"
        ),
        FieldMode::Hidden
    ));
    assert!(matches!(
        mode(&lct, "DEF_HIST_vars_namelist"),
        FieldMode::Disabled
    ));
}

fn isotope_fields(fractionation: bool, mixing: &str) -> Vec<FieldChange> {
    [
        ("DEF_USE_ISOTOPE", ".true."),
        ("DEF_ISOTOPE_SPECIES", "H2_18O,HDO"),
        ("DEF_ISOTOPE_PARAM_FILE", "standard_isotope_parameter.nml"),
        (
            "DEF_ISO_USE_FRACTIONATION",
            if fractionation { ".true." } else { ".false." },
        ),
        ("DEF_MT_AQUIFER_MIXING_WATER_MM", mixing),
    ]
    .into_iter()
    .map(|(path, value)| FieldChange {
        path: path.into(),
        value: value.into(),
    })
    .collect()
}

#[test]
fn isotope_wizard_stages_parameter_files_without_the_forcing_group() {
    let dir = batch("wizard-iso", &[SAMPLE]).remove(0);
    super::apply_fields(&dir, &isotope_fields(false, "1000.0")).unwrap();
    let text =
        std::fs::read_to_string(std::path::Path::new(&dir).join("standard_isotope_parameter.nml"))
            .unwrap();
    // 不分馏：强迫组整组去掉（两个引擎都按没有材料强迫处理），材料元数据组保留。
    assert!(!text.contains("&nl_colm_mt_forcing"), "{text}");
    assert!(!text.contains("prate1sfc"), "{text}");
    assert!(text.contains("不分馏"), "{text}");
    // 上游把 O18/HDO 两份文件合并成一份，两个参考比值都在里面。
    assert!(text.contains("2.0052e-3"), "{text}");
    assert!(text.contains("1.5576e-4"), "{text}");
    let doc = colm_namelist::parse(
        &std::fs::read_to_string(std::path::Path::new(&dir).join("case.nml")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        doc.get("DEF_MT_AQUIFER_MIXING_WATER_MM")
            .unwrap()
            .to_string(),
        "1000.0"
    );
}

#[test]
fn isotope_fractionation_keeps_the_isogsm_forcing_group() {
    let text = super::isotope_parameter_text(
        include_str!("../../../vendor/CoLM202X/run/standard_isotope_parameter.nml"),
        true,
    )
    .unwrap();
    assert!(text.contains("&nl_colm_mt_forcing"));
    assert!(text.contains("prate1sfc"));
    let stripped = super::isotope_parameter_text(&text, false).unwrap();
    // 去掉的只是两个 `&nl_colm_mt_forcing` 强迫组：参数组留下，结果仍能解析。
    assert!(!stripped.contains("&nl_colm_mt_forcing"), "{stripped}");
    assert!(
        stripped.contains("&nl_colm_isotope_parameter"),
        "{stripped}"
    );
    assert!(colm_namelist::parse(&stripped).is_ok(), "{stripped}");
    assert_eq!(
        super::isotope_parameter_text(&stripped, false).unwrap(),
        stripped
    );
    assert_eq!(
        text.matches("&nl_colm_mt_forcing").count()
            - stripped.matches("&nl_colm_mt_forcing").count(),
        2
    );
}

#[test]
fn isotope_runtime_contract_rejects_unsafe_combinations() {
    let dir = batch("iso-contract", &[SAMPLE]).remove(0);
    let err = super::apply_fields(&dir, &isotope_fields(false, "0.0")).unwrap_err();
    assert!(err.contains("含水层混合水量"), "{err}");
    let mut lulcc = isotope_fields(false, "1000.0");
    lulcc.push(FieldChange {
        path: "DEF_USE_LULCC".into(),
        value: ".true.".into(),
    });
    let err = super::apply_fields(&dir, &lulcc).unwrap_err();
    assert!(err.contains("LULCC"), "{err}");
    // 失败的写入不留下半成品。
    let text = std::fs::read_to_string(std::path::Path::new(&dir).join("case.nml")).unwrap();
    assert!(!text.contains("DEF_USE_ISOTOPE"));
    // 空间算例：分馏的强迫组读 IsoGSM，主强迫换成别的数据集就拒绝。
    let case = std::path::Path::new(&dir);
    std::fs::write(
        case.join("forcing.nml"),
        "&nl_colm_forcing\n DEF_forcing%dataset = 'GSWP3'\n/\n",
    )
    .unwrap();
    let mut gswp3 = isotope_fields(true, "1000.0");
    gswp3.push(FieldChange {
        path: "DEF_forcing_namelist".into(),
        value: "forcing.nml".into(),
    });
    let err = super::apply_fields(&dir, &gswp3).unwrap_err();
    assert!(err.contains("IsoGSM") && err.contains("GSWP3"), "{err}");
    std::fs::write(
        case.join("forcing.nml"),
        "&nl_colm_forcing\n DEF_forcing%dataset = 'IsoGSM'\n/\n",
    )
    .unwrap();
    super::apply_fields(&dir, &gswp3).unwrap();
    // 站点算例：材料强迫不支持 POINT，分馏没有同位素水汽可读；不分馏可以。
    let site = SAMPLE.replace("/\n", " SITE_fsitedata = 'site.nc'\n/\n");
    let dir = batch("iso-contract-site", &[&site]).remove(0);
    let err = super::apply_fields(&dir, &isotope_fields(true, "1000.0")).unwrap_err();
    assert!(err.contains("单点"), "{err}");
    super::apply_fields(&dir, &isotope_fields(false, "1000.0")).unwrap();
}

#[test]
fn isotope_fields_follow_the_material_types() {
    let mode = |states: &[FieldState], name: &str| {
        states
            .iter()
            .find(|s| s.name == name)
            .unwrap_or_else(|| panic!("{name} has no state"))
            .mode
    };
    let methane = "&nl_colm\n DEF_USE_METHANE = .true.\n \
                   DEF_METHANE_PARAM_FILE = 'ch4.nml'\n/\n";
    let isotope = "&nl_colm\n DEF_USE_ISOTOPE = .true.\n \
                   DEF_ISOTOPE_SPECIES = 'H2_18O,HDO'\n/\n";
    let point: std::collections::BTreeSet<&str> =
        ["SinglePoint", "LULC_IGBP"].into_iter().collect();
    let grid: std::collections::BTreeSet<&str> = ["GRIDBASED", "GridRiverLakeFlow", "LULC_IGBP"]
        .into_iter()
        .collect();
    let states = field_states_for_at(methane, &grid, None).unwrap();
    assert!(matches!(
        mode(&states, "DEF_MT_AQUIFER_MIXING_WATER_MM"),
        FieldMode::Hidden
    ));
    let states = field_states_for_at(isotope, &grid, None).unwrap();
    assert!(!matches!(
        mode(&states, "DEF_MT_AQUIFER_MIXING_WATER_MM"),
        FieldMode::Hidden
    ));
    assert!(!matches!(
        mode(&states, "DEF_ISO_USE_FRACTIONATION"),
        FieldMode::Hidden
    ));
    let states = field_states_for_at(isotope, &point, None).unwrap();
    assert!(matches!(
        mode(&states, "DEF_ISO_USE_FRACTIONATION"),
        FieldMode::Hidden
    ));
}

fn material_fields(rows: &[(&str, &str)]) -> Vec<FieldChange> {
    rows.iter()
        .map(|(path, value)| FieldChange {
            path: (*path).into(),
            value: (*value).into(),
        })
        .collect()
}

#[test]
fn solute_wizard_writes_its_concentrations_into_the_parameter_file() {
    let dir = batch("wizard-solute", &[SAMPLE]).remove(0);
    super::apply_fields(
        &dir,
        &material_fields(&[
            ("DEF_SOLUTE_NAMES", "Cl"),
            (
                "DEF_SOLUTE_PARAM_FILES",
                "Cl:standard_chloride_parameter.nml",
            ),
            (super::SOLUTE_INIT_CONC, "1.0e-5"),
            (super::SOLUTE_PRECIP_CONC, "2.0e-6"),
        ]),
    )
    .unwrap();
    let case = std::path::Path::new(&dir);
    let text = std::fs::read_to_string(case.join("standard_chloride_parameter.nml")).unwrap();
    let parameters = colm_namelist::parse(&text).unwrap();
    assert_eq!(
        parameters.get(super::SOLUTE_INIT_CONC).unwrap().to_string(),
        "1.0e-5"
    );
    assert_eq!(
        parameters
            .get(super::SOLUTE_PRECIP_CONC)
            .unwrap()
            .to_string(),
        "2.0e-6"
    );
    // 浓度不进 case.nml；打开算例时从参数文件读回。
    let case_text = std::fs::read_to_string(case.join("case.nml")).unwrap();
    assert!(!case_text.contains("init_conc"));
    let doc = colm_namelist::parse(&case_text).unwrap();
    assert_eq!(
        super::solute_concentrations(&doc, case),
        Some([1.0e-5, 2.0e-6])
    );
    // 负数或不是数都拒绝，文件不动。
    for bad in ["-1", "abc"] {
        let err = super::apply_fields(
            &dir,
            &material_fields(&[
                (
                    "DEF_SOLUTE_PARAM_FILES",
                    "Cl:standard_chloride_parameter.nml",
                ),
                (super::SOLUTE_INIT_CONC, bad),
            ]),
        )
        .unwrap_err();
        assert!(err.contains("init_conc"), "{err}");
    }
}

#[test]
fn sediment_needs_a_spatial_case_with_grid_routing() {
    let fields = material_fields(&[
        ("DEF_USE_SEDIMENT", ".true."),
        ("DEF_SEDIMENT_PARAM_FILE", "standard_sediment_parameter.nml"),
    ]);
    let site = SAMPLE.replace("/\n", " SITE_fsitedata = 'site.nc'\n/\n");
    let dir = batch("sediment-site", &[&site]).remove(0);
    let err = super::apply_fields(&dir, &fields).unwrap_err();
    assert!(err.contains("空间算例"), "{err}");
    let dir = batch("sediment-spatial", &[SAMPLE]).remove(0);
    let mut no_river = fields.clone();
    no_river.push(FieldChange {
        path: "DEF_USE_GridRiverLakeFlow".into(),
        value: ".false.".into(),
    });
    let err = super::apply_fields(&dir, &no_river).unwrap_err();
    assert!(err.contains("DEF_USE_GridRiverLakeFlow"), "{err}");
    let mut with_river = fields.clone();
    with_river.push(FieldChange {
        path: "DEF_USE_GridRiverLakeFlow".into(),
        value: ".true.".into(),
    });
    super::apply_fields(&dir, &with_river).unwrap();
    let staged =
        std::fs::read_to_string(std::path::Path::new(&dir).join("standard_sediment_parameter.nml"))
            .unwrap();
    assert_eq!(
        staged,
        include_str!("../../../vendor/CoLM202X/run/standard_sediment_parameter.nml")
    );
}

/// `DEF_SOLUTE_PARAM_FILES` 用 `;` 分隔、按位置写、带 `null` 占位时，GUI 与 Fortran 读出同一份文件；
/// 甲烷走自己的单文件字段，不参与溶质名单。
#[test]
fn parameter_file_lists_follow_the_fortran_rules() {
    let text = "&nl_colm\n DEF_USE_METHANE = .true.\n \
                DEF_METHANE_PARAM_FILE = 'my_ch4_parameter.nml'\n \
                DEF_SOLUTE_NAMES = 'Cl,NO3'\n \
                DEF_SOLUTE_PARAM_FILES = 'null; my_no3_parameter.nml'\n/\n";
    let dir = batch("param-files-semicolon", &[text]).remove(0);
    let case = std::path::Path::new(&dir);
    std::fs::write(
        case.join("my_ch4_parameter.nml"),
        "&nl_colm_methane_parameter\n DEF_METHANE%inundation_mode = 'wetwat'\n/\n",
    )
    .unwrap();
    std::fs::write(
        case.join("my_no3_parameter.nml"),
        "&nl_colm_solute_parameter\n DEF_SOLUTE%init_conc = 0.1\n/\n",
    )
    .unwrap();
    let doc =
        colm_namelist::parse(&std::fs::read_to_string(case.join("case.nml")).unwrap()).unwrap();
    assert_eq!(super::methane_mode(&doc, case).as_deref(), Some("wetwat"));
    let files = super::process_parameter_files_at(&dir).unwrap();
    assert!(files
        .iter()
        .any(|file| file.title == "my_ch4_parameter.nml"));
    assert!(files
        .iter()
        .any(|file| file.title == "my_no3_parameter.nml"));
}

/// 过程参数保存前走引擎同一份校验：负的 Q10 当场拒绝、文件不动；合法值照常保存。
#[test]
fn invalid_methane_parameters_are_refused_before_saving() {
    let dir = batch("expert-process-validate", &[SAMPLE]).remove(0);
    super::apply_fields(
        &dir,
        &[FieldChange {
            path: "DEF_METHANE_PARAM_FILE".into(),
            value: "standard_methane_parameter.nml".into(),
        }],
    )
    .unwrap();
    let file = std::path::Path::new(&dir).join("standard_methane_parameter.nml");
    let before = std::fs::read_to_string(&file).unwrap();
    let err = set_process_parameter_field_batch(
        vec![dir.clone()],
        "standard_methane_parameter.nml".into(),
        "DEF_METHANE%q10methane".into(),
        "-2.0".into(),
    )
    .unwrap_err();
    assert!(
        err.contains("未保存") && err.contains("q10methane"),
        "{err}"
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
    set_process_parameter_field_batch(
        vec![dir],
        "standard_methane_parameter.nml".into(),
        "DEF_METHANE%q10methane".into(),
        "2.5".into(),
    )
    .unwrap();
    assert!(std::fs::read_to_string(&file)
        .unwrap()
        .contains("DEF_METHANE%q10methane       = 2.5"));
}

/// 上游 `SELECT CASE` 里比声明长度还长的别名存不进去（upstream-bugs #83）。上游再加这种别名时
/// 这里先报出来，GUI 那边的过滤只是防线。
#[test]
fn no_schema_option_is_longer_than_its_character_length() {
    let too_long: Vec<_> = colm_schema::all()
        .iter()
        .filter_map(|field| match field.kind {
            colm_schema::FieldKind::Character { len } => Some((field, len)),
            _ => None,
        })
        .flat_map(|(field, len)| {
            field
                .values
                .iter()
                .filter(move |value| value.len() > len)
                .map(move |value| format!("{} = {value}", field.name))
        })
        .collect();
    assert!(too_long.is_empty(), "{too_long:?}");
    let kinetic = super::describe_fields()
        .into_iter()
        .find(|field| field.name == "DEF_ISO_OPEN_WATER_KINETIC")
        .unwrap();
    assert_eq!(kinetic.values, ["EXPONENT", "MJ79"]);
}

/// 城市单点也能按地类改（2026-10-21 起两个引擎都按地类取值），与非城市站点一样可编辑、不带"仅 Fortran"说明。
#[test]
fn land_class_overrides_on_urban_sites_work_on_both_engines() {
    let state = |text: &str| {
        let have: std::collections::BTreeSet<&str> =
            ["SinglePoint", "LULC_IGBP"].into_iter().collect();
        field_states_for_at(text, &have, None)
            .unwrap()
            .into_iter()
            .find(|state| state.name == "DEF_LC_C3C4")
            .unwrap()
    };
    let urban = "&nl_colm\n SITE_fsitedata = 'site.nc'\n SITE_landtype = 10\n USE_SITE_landtype = .true.\n \
                 DEF_URBAN_RUN = .true.\n/\n";
    for text in [
        urban.to_string(),
        urban.replace(" DEF_URBAN_RUN = .true.\n", ""),
    ] {
        let state = state(&text);
        assert!(matches!(state.mode, FieldMode::Editable), "{text}");
        assert!(state.reason.is_none(), "{text}");
    }
}

#[test]
fn case_data_validation_uses_selected_model_and_keeps_source_on_error() {
    let original = "&nl_colm\n DEF_CASE_NAME = 'data'\n DEF_USE_LCT = .true.\n DEF_USE_LULCC = .false.\n DEF_simulation_time%start_year = 1995\n/\n";
    let selected = original.replace(".false.", ".true.");
    let source = batch("model-data-source", &[original]).remove(0);
    let context = batch("model-data-context", &[&selected]).remove(0);
    let error = super::set_fields_with_context(
        vec![source.clone()],
        vec![FieldChange {
            path: "DEF_simulation_time%start_year".into(),
            value: "1997".into(),
        }],
        None,
        Some(std::slice::from_ref(&context)),
    )
    .unwrap_err();
    assert!(error.contains("1997"), "{error}");
    assert_eq!(
        std::fs::read_to_string(std::path::Path::new(&source).join("case.nml")).unwrap(),
        original
    );
    assert_eq!(
        std::fs::read_to_string(std::path::Path::new(&context).join("case.nml")).unwrap(),
        selected
    );
}

#[test]
fn process_parent_switches_remain_editable_while_their_children_follow_them() {
    for (parent, child) in [
        ("DEF_URBAN_RUN", "DEF_URBAN_type_scheme"),
        ("DEF_USE_ISOTOPE", "DEF_ISOTOPE_SPECIES"),
    ] {
        for enabled in [false, true] {
            let states = runtime_states(
                &format!("&nl_colm\n{parent}=.{enabled}.\n/\n"),
                &["SinglePoint", "LULC_IGBP", "URBAN_MODEL"],
            );
            assert_eq!(
                mode(&states, parent),
                &FieldMode::Editable,
                "{parent}={enabled}"
            );
            assert_eq!(
                mode(&states, child),
                if enabled {
                    &FieldMode::Editable
                } else {
                    &FieldMode::Hidden
                },
                "{child}"
            );
        }
    }
}

#[test]
fn placeholder_path_options_accept_a_real_path_without_relaxing_scientific_enums() {
    let dir = batch("unitcatchment-path", &[NML_A]).remove(0);
    let path = std::path::Path::new(&dir).join("O'Brien-not-yet-provided-unit-catchment.nc");
    assert!(!path.exists());
    set_batch(
        vec![dir.clone()],
        "DEF_UnitCatchment_file".into(),
        format!("'{}'", path.display().to_string().replace('\'', "''")),
    )
    .unwrap();
    let text = std::fs::read_to_string(std::path::Path::new(&dir).join("case.nml")).unwrap();
    let doc = colm_namelist::parse(&text).unwrap();
    assert_eq!(
        doc.get("DEF_UnitCatchment_file"),
        Some(&colm_namelist::Value::Str(path.display().to_string()))
    );
    for value in ["", "NONE", "NULL"] {
        assert!(typed("DEF_UnitCatchment_file", value).is_ok());
    }
    assert!(typed("DEF_ISO_KINETIC_SCHEME", "not-a-scheme").is_err());
    assert!(typed("DEF_Runoff_SCHEME", "99").is_err());
}

#[test]
fn path_placeholder_tokens_and_quoted_literals_follow_the_form_contract() {
    let placeholders = ["", "  NONE  ", " 'null' ", "\" NULL \""];
    for name in [
        "DEF_UnitCatchment_file",
        "DEF_group%PATH",
        "DEF_dir_runtime",
        "DEF_forcing_namelist",
    ] {
        assert!(path_placeholder_options(name, &placeholders));
    }
    assert!(!path_placeholder_options("DEF_profile", &placeholders));
    assert!(!path_placeholder_options(
        "DEF_file",
        &["NULL", "science-option"]
    ));
    for (raw, expected) in [
        ("'O''Brien.nc'", "O'Brien.nc"),
        ("O'Brien.nc", "O'Brien.nc"),
        ("\"double\"\"quote.nc\"", "double\"quote.nc"),
    ] {
        assert_eq!(
            typed("DEF_UnitCatchment_file", raw).unwrap(),
            colm_namelist::Value::Str(expected.into())
        );
    }
    assert!(typed("DEF_ISO_KINETIC_SCHEME", "'not-a-scheme'").is_err());
}

#[test]
fn atomic_replacement_failure_does_not_remove_the_existing_destination() {
    let dir = batch("atomic-replace", &[NML_A]).remove(0);
    let target = std::path::Path::new(&dir).join("case.nml");
    let missing = std::path::Path::new(&dir).join("missing-staged-file");
    assert!(replace_file_atomic(&missing, &target).is_err());
    assert_eq!(std::fs::read_to_string(&target).unwrap(), NML_A);
    let staged = std::path::Path::new(&dir).join("staged-file");
    std::fs::write(&staged, "replacement").unwrap();
    replace_file_atomic(&staged, &target).unwrap();
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "replacement");
    assert!(!staged.exists());
}

#[test]
fn vic_parameter_file_follows_scalar_or_grid_mode() {
    for grid in [false, true] {
        let states = runtime_states(
            &format!(
                "&nl_colm\n DEF_Runoff_SCHEME=1\n DEF_VIC_OPT=.{}.\n/\n",
                grid
            ),
            &["SinglePoint", "LULC_IGBP"],
        );
        assert_eq!(
            mode(&states, "DEF_file_VIC_para"),
            if grid {
                &FieldMode::Hidden
            } else {
                &FieldMode::Editable
            }
        );
        assert_eq!(
            mode(&states, "DEF_file_VIC_OPT"),
            if grid {
                &FieldMode::Editable
            } else {
                &FieldMode::Hidden
            }
        );
    }
}

#[test]
fn replay_spinup_retains_the_first_formal_year_and_counts_extra_cycles() {
    let dirs = batch("spinup-replay", &[NML_A]);
    super::set_spinup_blocking(dirs.clone(), 1, 10, None, Some(true)).unwrap();
    let timing = super::read_timing(dirs.clone()).unwrap();
    assert_eq!(timing.output_start, timing.start);
    let text = std::fs::read_to_string(std::path::Path::new(&dirs[0]).join("case.nml")).unwrap();
    let doc = colm_namelist::parse(&text).unwrap();
    let legacy = super::one_timing(&doc);
    assert!(timing.total_steps > legacy.5);
    // Changing the repetition count preserves the saved replay mode.
    super::set_spinup_blocking(dirs.clone(), 1, 2, None, None).unwrap();
    assert_eq!(
        super::read_timing(dirs.clone()).unwrap().output_start,
        timing.start
    );
    super::set_spinup_blocking(dirs.clone(), 0, 0, None, None).unwrap();
    assert!(!colm_case::spinup_replay_enabled(std::path::Path::new(&dirs[0])).unwrap());
}

#[test]
fn replay_spinup_allows_a_single_year_of_forcing() {
    let dirs = batch(
        "spinup-replay-one-year",
        &["&nl_colm
 DEF_simulation_time%start_year=2002
 DEF_simulation_time%start_month=1
 DEF_simulation_time%start_day=1
 DEF_simulation_time%end_year=2003
 DEF_simulation_time%end_month=1
 DEF_simulation_time%end_day=1
 DEF_simulation_time%timestep=3600.
/
"],
    );
    super::set_spinup_blocking(dirs.clone(), 1, 10, None, Some(true)).unwrap();
    let timing = super::read_timing(dirs.clone()).unwrap();
    assert_eq!(timing.output_start, "2002-01-01");
    assert_eq!(timing.total_steps, 365 * 24 * 11);
    let err = super::set_spinup_blocking(dirs, 2, 10, None, Some(true)).unwrap_err();
    assert!(err.contains("预热截止时间"));
}

#[test]
fn creating_optional_configuration_is_staged_before_replacing_existing_files() {
    let dirs = batch("optional-config-stage-failure", &[NML_A]);
    let root = std::path::Path::new(&dirs[0]);
    let original = std::fs::read_to_string(root.join("case.nml")).unwrap();
    let result = super::write_files_atomic_untracked(&[
        (root.join("case.nml"), "replacement".into()),
        (root.join("spinup.nml"), "replay".into()),
        (root.join("missing").join("other.nml"), "failure".into()),
    ]);
    assert!(result.is_err());
    assert_eq!(
        std::fs::read_to_string(root.join("case.nml")).unwrap(),
        original
    );
    assert!(!root.join("spinup.nml").exists());
    assert!(std::fs::read_dir(root).unwrap().all(|entry| !entry
        .unwrap()
        .file_name()
        .to_string_lossy()
        .starts_with('.')));
}

#[test]
fn a_failed_configuration_restore_keeps_its_backup() {
    use std::io::Error;

    let dirs = batch("config-restore-failure", &[NML_A]);
    let root = std::path::Path::new(&dirs[0]);
    let case = root.join("case.nml");
    let forcing = root.join("forcing.nml");
    std::fs::write(&forcing, "previous").unwrap();
    let error = super::write_files_atomic_using(
        &[
            (forcing.clone(), "staged".into()),
            (case.clone(), "enable CBL".into()),
        ],
        |source, target| {
            if target == case || source.to_string_lossy().contains(".bak-") {
                return Err(Error::other("injected replacement failure"));
            }
            replace_file_atomic(source, target)
        },
    )
    .unwrap_err();
    assert_eq!(std::fs::read_to_string(&case).unwrap(), NML_A);
    assert_eq!(std::fs::read_to_string(&forcing).unwrap(), "staged");
    let backup = std::fs::read_dir(root)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.to_string_lossy().contains(".forcing.nml.bak-"))
        .unwrap();
    assert_eq!(std::fs::read_to_string(&backup).unwrap(), "previous");
    assert!(error.contains(&*backup.to_string_lossy()));
}

#[test]
fn server_case_runtime_checks_keep_server_paths_and_numerical_guards() {
    let root = std::env::temp_dir().join(format!("colm-server-runtime-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join(".colm-desktop.json"),
        r#"{"run_host":"compute","remote_directory":"/srv/projects/site"}"#,
    )
    .unwrap();
    let doc = colm_namelist::parse("&nl_colm\n DEF_USE_LCT=.false.\n DEF_USE_PFT=.true.\n DEF_USE_BGC=.true.\n DEF_USE_NITRIF=.false.\n DEF_dir_runtime='/srv/data/runtime'\n DEF_USE_CN_INIT=.true.\n DEF_file_cn_init='runtime/cnsteadystate.nc'\n/\n").unwrap();
    super::validate_runtime_contract(&doc, &root, None).unwrap();
    let checks = super::server_runtime_paths(&doc, &root, None).unwrap();
    let paths: Vec<_> = checks
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["path"].as_str().unwrap())
        .collect();
    assert!(paths.contains(&"/srv/projects/site/runtime/cnsteadystate.nc"));
    assert!(
        paths.contains(&"/srv/data/runtime/ndep/fndep_colm_hist_simyr1849-2006_1.9x2.5_c100428.nc")
    );
    let crop_paths = super::runtime_paths(&doc, &root, Some(true)).unwrap();
    assert!(crop_paths
        .iter()
        .any(|(path, _, _)| path.contains("/crop/plantdt-")));
    let mut invalid = doc.clone();
    put(
        &mut invalid,
        "DEF_NDEP_FREQUENCY",
        colm_namelist::Value::Int(9),
    )
    .unwrap();
    assert!(super::validate_runtime_contract(&invalid, &root, None)
        .unwrap_err()
        .contains("DEF_NDEP_FREQUENCY"));
    std::fs::remove_file(root.join(".colm-desktop.json")).unwrap();
    assert!(super::validate_runtime_contract(&doc, &root, None).is_err());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn spatial_forcing_edit_preserves_custom_fields_and_shared_source() {
    let dirs = batch("spatial-forcing-edit", &[NML_A]);
    let dir = std::path::Path::new(&dirs[0]);
    let shared = dir.parent().unwrap().join("shared.nml");
    let original = "&nl_colm_forcing\n DEF_dir_forcing='/old/'\n DEF_forcing%dataset='CUSTOM'\n DEF_forcing%offset=17\n/\n";
    std::fs::write(&shared, original).unwrap();
    let mut case = colm_namelist::parse(NML_A).unwrap();
    put(
        &mut case,
        "DEF_GRIDBASED_lon_res",
        colm_namelist::Value::Real { text: "1.0".into() },
    )
    .unwrap();
    put(
        &mut case,
        "DEF_forcing_namelist",
        colm_namelist::Value::Str(shared.to_string_lossy().into_owned()),
    )
    .unwrap();
    std::fs::write(dir.join("case.nml"), case.to_string()).unwrap();
    let prepared = case_forcing::prepare(
        &dirs,
        &ForcingInput {
            directory: dirs[0].clone(),
            dataset: None,
        },
    )
    .unwrap();
    let preview = dir.join("preview");
    std::fs::create_dir_all(&preview).unwrap();
    std::fs::copy(dir.join("case.nml"), preview.join("case.nml")).unwrap();
    prepared.stage_preview(preview.to_str().unwrap()).unwrap();
    assert_eq!(
        character(
            &colm_namelist::parse(&std::fs::read_to_string(preview.join("forcing.nml")).unwrap())
                .unwrap(),
            "DEF_forcing%dataset"
        ),
        "CUSTOM"
    );
    assert!(!dir.join("forcing.nml").exists());
    super::set_fields_with_forcing(dirs.clone(), vec![], &[], None, None, Some(&prepared)).unwrap();
    assert_eq!(
        character(
            &colm_namelist::parse(&std::fs::read_to_string(dir.join("case.nml")).unwrap()).unwrap(),
            "DEF_forcing_namelist"
        ),
        "forcing.nml"
    );
    assert_eq!(std::fs::read_to_string(shared).unwrap(), original);
    let saved =
        colm_namelist::parse(&std::fs::read_to_string(dir.join("forcing.nml")).unwrap()).unwrap();
    assert_eq!(
        saved.get("DEF_forcing%offset"),
        Some(&colm_namelist::Value::Int(17))
    );
    assert_eq!(character(&saved, "DEF_forcing%dataset"), "CUSTOM");
    assert_eq!(
        case_forcing_input(dirs[0].clone()).unwrap().directory,
        format!("{}/", dirs[0])
    );
    assert!(prepared.unchanged().is_err());
    let prepared = case_forcing::prepare(
        &dirs,
        &ForcingInput {
            directory: dirs[0].clone(),
            dataset: Some("MSWX".into()),
        },
    )
    .unwrap();
    let before = std::fs::read(dir.join("case.nml")).unwrap();
    let owned = dir.join("forcing.nml");
    let original_permissions = std::fs::metadata(&owned).unwrap().permissions();
    let mut readonly = original_permissions.clone();
    readonly.set_readonly(true);
    std::fs::set_permissions(&owned, readonly).unwrap();
    assert!(
        super::set_fields_with_forcing(dirs.clone(), vec![], &[], None, None, Some(&prepared))
            .is_err()
    );
    std::fs::set_permissions(&owned, original_permissions).unwrap();
    assert_eq!(std::fs::read(dir.join("case.nml")).unwrap(), before);
    assert_eq!(
        character(
            &colm_namelist::parse(&std::fs::read_to_string(owned).unwrap()).unwrap(),
            "DEF_forcing%dataset"
        ),
        "CUSTOM"
    );
}

#[test]
fn spatial_forcing_read_resolves_server_cache_and_preserves_server_data_path() {
    let dirs = batch("spatial-forcing-remote", &["&nl_colm\n DEF_GRIDBASED_lon_res=1.0\n DEF_forcing_namelist='/server/project/case/forcing.nml'\n/\n"]);
    let dir = std::path::Path::new(&dirs[0]);
    std::fs::write(
        dir.join(".colm-desktop.json"),
        r#"{"run_host":"server","remote_directory":"/server/project/case"}"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("forcing.nml"),
        "&nl_colm_forcing\n DEF_dir_forcing='/server/data'\n DEF_forcing%dataset='MSWX'\n/\n",
    )
    .unwrap();
    assert_eq!(
        case_forcing_input(dirs[0].clone()).unwrap().directory,
        "/server/data"
    );
    let preview = case_namelist_preview(dirs[0].clone()).unwrap();
    assert_eq!(preview.files.len(), 2);
    assert!(preview.files[1].text.contains("/server/data"));
    assert!(preview.warnings.is_empty());
    let mut doc =
        colm_namelist::parse(&std::fs::read_to_string(dir.join("case.nml")).unwrap()).unwrap();
    load_forcing_fields(&mut doc, dir).unwrap();
    assert_eq!(character(&doc, "DEF_dir_forcing"), "/server/data");
    set_batches(
        dirs.clone(),
        material_fields(&[("DEF_forcing%HEIGHT_V", "30.0")]),
    )
    .unwrap();
    let saved =
        colm_namelist::parse(&std::fs::read_to_string(dir.join("forcing.nml")).unwrap()).unwrap();
    assert_eq!(
        saved.get("DEF_forcing%HEIGHT_V").unwrap().to_string(),
        "30.0"
    );
    assert_eq!(character(&saved, "DEF_dir_forcing"), "/server/data");
    let prepared = case_forcing::prepare(
        &dirs,
        &ForcingInput {
            directory: "/server/new-data".into(),
            dataset: None,
        },
    )
    .unwrap();
    assert_eq!(
        character(
            &colm_namelist::parse(&prepared.text).unwrap(),
            "DEF_dir_forcing"
        ),
        "/server/new-data/"
    );
    assert_eq!(prepared.path, dir.join("forcing.nml"));
    assert!(case_forcing::prepare(
        &[],
        &ForcingInput {
            directory: "/data".into(),
            dataset: None
        }
    )
    .is_err());
}

#[test]
fn namelist_preview_is_read_only_and_keeps_case_when_forcing_is_unavailable() {
    let original = "&nl_colm\n DEF_forcing_namelist='nested/shared.nml'\n/\n";
    let dirs = batch("namelist-preview", &[original]);
    let dir = std::path::Path::new(&dirs[0]);
    std::fs::create_dir(dir.join("nested")).unwrap();
    let forcing = "! user comments stay intact\n&nl_colm_forcing\n DEF_dir_forcing='/data'\n/\n";
    std::fs::write(dir.join("nested/shared.nml"), forcing).unwrap();
    let preview = case_namelist_preview(dirs[0].clone()).unwrap();
    assert_eq!(preview.files[0].name, "case.nml");
    assert_eq!(preview.files[0].text, original);
    assert_eq!(preview.files[1].name, "forcing: shared.nml");
    assert_eq!(preview.files[1].text, forcing);
    assert!(preview.warnings.is_empty());
    assert_eq!(
        std::fs::read_to_string(dir.join("case.nml")).unwrap(),
        original
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("nested/shared.nml")).unwrap(),
        forcing
    );
    std::fs::remove_file(dir.join("nested/shared.nml")).unwrap();
    let preview = case_namelist_preview(dirs[0].clone()).unwrap();
    assert_eq!(preview.files.len(), 1);
    assert_eq!(preview.files[0].text, original);
    assert_eq!(preview.warnings.len(), 1);
    assert!(preview.warnings[0].contains("shared.nml"));
    let broken = "&nl_colm\n DEF_CASE_NAME='unterminated";
    std::fs::write(dir.join("case.nml"), broken).unwrap();
    let preview = case_namelist_preview(dirs[0].clone()).unwrap();
    assert_eq!(preview.files[0].text, broken);
    assert_eq!(preview.warnings.len(), 1);
    std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
}

#[test]
fn namelist_preview_limits_text_reads() {
    let dirs = batch("namelist-preview-size", &[NML_A]);
    let dir = std::path::Path::new(&dirs[0]);
    std::fs::File::create(dir.join("case.nml"))
        .unwrap()
        .set_len(4 * 1024 * 1024 + 1)
        .unwrap();
    assert!(case_namelist_preview(dirs[0].clone())
        .unwrap_err()
        .contains("4 MiB"));
    std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
}

#[test]
fn rejected_wizard_edit_leaves_history_and_case_files_unchanged() {
    let dir = batch("wizard-history-invalid", &[SAMPLE]).remove(0);
    let case = std::path::Path::new(&dir).join("case.nml");
    let history = std::path::Path::new(&dir).join(super::HISTORY_FILE);
    let before = std::fs::read_to_string(&case).unwrap();
    let err = super::apply_fields(
        &dir,
        &[
            FieldChange {
                path: "DEF_hist_vars%f_rnet".into(),
                value: ".false.".into(),
            },
            FieldChange {
                path: "DEF_simulation_time%timestep".into(),
                value: "1800.5".into(),
            },
        ],
    )
    .unwrap_err();
    assert!(!err.is_empty());
    assert_eq!(std::fs::read_to_string(&case).unwrap(), before);
    // At most the harmless empty group that staging creates; never the rejected switch.
    let staged = std::fs::read_to_string(&history).unwrap_or_default();
    assert!(!staged.contains("f_rnet"), "{staged}");
}

#[test]
fn history_edits_never_write_outside_the_case_directory() {
    let mut dirs = batch("history-outside", &[SAMPLE, SAMPLE]);
    let other = std::path::PathBuf::from(dirs.pop().unwrap());
    let dir = dirs.pop().unwrap();
    let shared = other.join("history.nml");
    std::fs::write(
        &shared,
        "&nl_colm_history\nDEF_hist_vars%f_fsena = .false.\n/\n",
    )
    .unwrap();
    let case = std::path::Path::new(&dir).join("case.nml");
    for target in [
        shared.display().to_string(),
        format!(
            "../{}/history.nml",
            other.file_name().unwrap().to_string_lossy()
        ),
    ] {
        let text = std::fs::read_to_string(&case).unwrap();
        let mut doc = colm_namelist::parse(&text).unwrap();
        super::put(
            &mut doc,
            "DEF_HIST_vars_namelist",
            colm_namelist::Value::Str(target),
        )
        .unwrap();
        std::fs::write(&case, doc.to_string()).unwrap();
        let _ = std::fs::remove_file(std::path::Path::new(&dir).join(super::HISTORY_FILE));
        super::apply_fields(
            &dir,
            &[FieldChange {
                path: "DEF_hist_vars%f_rnet".into(),
                value: ".false.".into(),
            }],
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(&shared).unwrap(),
            "&nl_colm_history\nDEF_hist_vars%f_fsena = .false.\n/\n",
            "the other case's file is untouched"
        );
        let local =
            std::fs::read_to_string(std::path::Path::new(&dir).join(super::HISTORY_FILE)).unwrap();
        assert!(
            local.contains("f_rnet") && local.contains("f_fsena"),
            "{local}"
        );
        assert!(std::fs::read_to_string(&case)
            .unwrap()
            .contains("'history.nml'"));
    }
}

#[test]
fn per_type_parameters_list_a_default_for_every_class_or_plant_type() {
    let igbp = parameter_type_defaults("lct:IGBP:DEF_LC_VMAX25".into()).unwrap();
    assert_eq!(igbp.len(), 17);
    assert_eq!(igbp[0].index, 1);
    // Grassland (IGBP 10) carries 52 umol in MOD_Const_LC.
    assert_eq!(igbp[9].value, Some(52.0));
    assert_eq!(
        parameter_type_defaults("lct:USGS:DEF_LC_VMAX25".into())
            .unwrap()
            .len(),
        24
    );
    let pft = parameter_type_defaults("pft:DEF_PFT_VMAX25".into()).unwrap();
    assert_eq!(pft.len(), 79);
    assert_eq!(pft[0].index, 0);
    assert!(pft[1].value.is_some(), "{pft:?}");
    assert_eq!(
        parameter_type_defaults("pc-pft:DEF_PFT_VMAX25".into())
            .unwrap()
            .len(),
        79
    );
    assert!(parameter_type_defaults("case:DEF_TUNING_CNFAC".into()).is_err());
    assert!(parameter_type_defaults("lct:XX:DEF_LC_VMAX25".into()).is_err());
}

#[test]
fn standard_material_parameters_list_numbers_a_version_may_change() {
    let files = standard_process_parameters().unwrap();
    let names: Vec<_> = files.iter().map(|f| f.file).collect();
    assert_eq!(
        names,
        colm_case::parameters::process::STANDARD_PARAM_FILES
            .iter()
            .map(|(name, _)| *name)
            .collect::<Vec<_>>()
    );
    let of = |file: &str| &files.iter().find(|f| f.file == file).unwrap().parameters;
    let sediment = of("standard_sediment_parameter.nml");
    let density = sediment
        .iter()
        .find(|p| p.path == "DEF_SEDIMENT%grain_density")
        .unwrap();
    assert_eq!(density.value.parse::<f64>().unwrap(), 2650.0);
    assert!(sediment
        .iter()
        .all(|p| p.group != "nl_colm_material_forcing"));
    let methane = of("standard_methane_parameter.nml");
    assert!(methane.iter().any(|p| p.path == "DEF_METHANE%q10methane"));
    // Switches and the cases' own choices stay with the case.
    assert!(methane
        .iter()
        .all(|p| p.kind != "logical" && p.path != "DEF_METHANE%inundation_mode"));
    assert!(of("standard_chloride_parameter.nml")
        .iter()
        .all(|p| p.path != "DEF_SOLUTE%init_conc" && p.path != "DEF_SOLUTE%precip_default_conc"));
    // Everything offered here is accepted as a version change without carrying the file.
    let mut overlay = colm_model::Overlay::default();
    for file in &files {
        for p in &file.parameters {
            overlay
                .parameters
                .push(colm_model::ParameterOverrideRecord {
                    parameter_id: p.id.clone(),
                    raw_key: p.path.clone(),
                    scope_instance: colm_model::ParameterScopeInstance {
                        kind: "process-file".into(),
                        scheme: None,
                        index: None,
                        type_name: None,
                        process_file: Some(file.file.into()),
                    },
                    value: p.value.clone(),
                    expected_old_value: None,
                    unit: None,
                });
        }
    }
    colm_model::validate_overlay(&overlay).unwrap();
}

// 与前端 `scientific-setup.test.ts` 共用的判例：同一份清单，两边各自判断是否拦下（第 736 轮）。
#[test]
fn option_combinations_agree_with_the_shared_cases() {
    let cases: serde_json::Value = serde_json::from_str(include_str!(
        "../../src/features/versions/option-combinations.json"
    ))
    .unwrap();
    for case in cases["cases"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let macros: Vec<&str> = case["kernel_macros"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m.as_str().unwrap())
            .collect();
        let facts = super::KernelFacts {
            single: macros.contains(&"SinglePoint"),
            usgs: macros.contains(&"LULC_USGS"),
            crop: macros.contains(&"CROP"),
            catchment: macros.contains(&"CATCHMENT"),
            grid_river: macros.contains(&"GridRiverLakeFlow"),
        };
        let subgrid = case["subgrid"].as_str().unwrap();
        let mut text = String::from("&nl_colm\n DEF_simulation_time%start_year=2005\n");
        for (key, on) in [
            ("DEF_USE_LCT", subgrid == "LCT"),
            ("DEF_USE_PFT", subgrid == "PFT"),
            ("DEF_USE_PC", subgrid == "PC"),
        ] {
            text.push_str(&format!(
                " {key}={}\n",
                if on { ".true." } else { ".false." }
            ));
        }
        let control = case["control"].as_str().unwrap();
        for (key, value) in case["values"].as_object().unwrap() {
            if key != control {
                text.push_str(&format!(" {key}={}\n", value.as_str().unwrap()));
            }
        }
        text.push_str(&format!(
            " {control}={}\n/\n",
            case["choice"].as_str().unwrap()
        ));
        let doc = colm_namelist::parse(&text).unwrap();
        let outcome = super::validate_runtime_contract(&doc, &std::env::temp_dir(), Some(facts));
        // 放行的组合接着会去查运行期数据文件（BGC 的氮沉降等）；测试机上没有这些文件，
        // 那是数据问题，不是组合被拒。
        let rejected = outcome
            .as_ref()
            .is_err_and(|error| !error.contains("数据缺失"));
        assert_eq!(
            rejected,
            case["kernel_rejects"].as_bool().unwrap(),
            "{name}: {outcome:?}"
        );
    }
}

#[test]
fn case_land_cover_reports_what_creation_wrote() {
    let root = std::env::temp_dir().join(format!(
        "colm-gui-landcover-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("case.nml"),
        "&nl_colm\n SITE_fsitedata = 'site.nc'\n SITE_landtype = 10\n USE_SITE_landtype = .true.\n/\n",
    )
    .unwrap();
    assert_eq!(
        super::case_land_cover(root.to_str().unwrap().to_string()).unwrap(),
        super::CaseLandCover {
            landtype: Some(10),
            use_site_landtype: true
        }
    );
    // 没写过地类的算例（含上游默认 -1 的旧文件）不能把 -1 当真实地类显示。
    std::fs::write(
        root.join("case.nml"),
        "&nl_colm\n SITE_fsitedata = 'site.nc'\n SITE_landtype = -1\n USE_SITE_landtype = .false.\n/\n",
    )
    .unwrap();
    assert_eq!(
        super::case_land_cover(root.to_str().unwrap().to_string()).unwrap(),
        super::CaseLandCover {
            landtype: None,
            use_site_landtype: false
        }
    );
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn legacy_material_fields_migrate_to_material_families() {
    let mut doc = colm_namelist::parse(
        "&nl_colm\n @@DEF_USE_MATERIAL@@ = .true.\n @@DEF_MATERIAL_@@NUM = 3\n \
         @@DEF_MATERIAL_@@NAMES = 'HDO,CH4,SEDIMENT'\n \
         @@DEF_MATERIAL_@@TYPES = 'isotope,gas,particle'\n \
         @@DEF_MATERIAL_@@PARAM_FILES = 'HDO:hdo.nml,CH4:ch4.nml,SEDIMENT:sed.nml'\n \
         @@DEF_MATERIAL_@@USE_FRACTIONATION = .true.\n /\n",
    )
    .unwrap();
    assert!(super::migrate_legacy_material(&mut doc));
    assert_eq!(
        doc.get("DEF_USE_ISOTOPE"),
        Some(&colm_namelist::Value::Bool(true))
    );
    assert_eq!(
        doc.get("DEF_ISOTOPE_SPECIES"),
        Some(&colm_namelist::Value::Str("HDO".into()))
    );
    assert_eq!(
        doc.get("DEF_ISOTOPE_PARAM_FILE"),
        Some(&colm_namelist::Value::Str("hdo.nml".into()))
    );
    assert_eq!(
        doc.get("DEF_USE_METHANE"),
        Some(&colm_namelist::Value::Bool(true))
    );
    assert_eq!(
        doc.get("DEF_METHANE_PARAM_FILE"),
        Some(&colm_namelist::Value::Str("ch4.nml".into()))
    );
    assert_eq!(
        doc.get("DEF_USE_SEDIMENT"),
        Some(&colm_namelist::Value::Bool(true))
    );
    // Migrated in memory; saving routes this value into the isotope parameter file.
    assert_eq!(
        doc.get("DEF_ISO_USE_FRACTIONATION"),
        Some(&colm_namelist::Value::Bool(true))
    );
    assert!(doc.get("@@DEF_MATERIAL_@@USE_FRACTIONATION").is_none());
    assert!(doc.get("@@DEF_USE_MATERIAL@@").is_none());
    assert!(doc.get("@@DEF_MATERIAL_@@NAMES").is_none());
    assert!(doc.get("@@DEF_MATERIAL_@@PARAM_FILES").is_none());
}

#[test]
fn case_material_removal_accepts_family_fields_but_rejects_derived_fields() {
    validate_case_removals(
        &[],
        &["DEF_SOLUTE_NAMES".into(), "DEF_SOLUTE_PARAM_FILES".into()],
    )
    .unwrap();
    assert!(validate_case_removals(&[], &["DEF_hist_vars%fsena".into()]).is_err());
    assert!(validate_case_removals(
        &[FieldChange {
            path: "DEF_SOLUTE_NAMES".into(),
            value: "'Cl'".into()
        }],
        &["DEF_SOLUTE_NAMES".into()]
    )
    .is_err());
}

#[test]
fn first_material_enable_stages_missing_standard_file_without_touching_existing_files() {
    let dir = batch("first-material", &[SAMPLE]).remove(0);
    let preview = std::path::Path::new(&dir).join("preview");
    std::fs::create_dir(&preview).unwrap();
    let fields = material_fields(&[("DEF_METHANE_PARAM_FILE", "standard_methane_parameter.nml")]);
    assert!(stage_case_material_parameters(&dir, preview.to_str().unwrap(), &fields).is_err());
    std::fs::write(
        preview.join("standard_methane_parameter.nml"),
        include_str!("../../../vendor/CoLM202X/run/standard_methane_parameter.nml"),
    )
    .unwrap();
    let staged = stage_case_material_parameters(&dir, preview.to_str().unwrap(), &fields).unwrap();
    assert_eq!(staged.len(), 1);
    assert_eq!(
        staged[0].1,
        include_str!("../../../vendor/CoLM202X/run/standard_methane_parameter.nml")
    );
    assert!(
        !staged[0].0.exists(),
        "staging must not write before the atomic commit"
    );
    std::fs::write(&staged[0].0, "user custom parameters").unwrap();
    assert!(
        stage_case_material_parameters(&dir, preview.to_str().unwrap(), &fields)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        std::fs::read_to_string(&staged[0].0).unwrap(),
        "user custom parameters"
    );
}

#[test]
fn isotope_first_enable_context_save_uses_effective_fractionation() {
    for (mode, explicit, template_default, expected_forcing) in [
        ("default", None, false, false),
        ("disabled", Some(false), true, false),
        ("enabled", Some(true), false, true),
    ] {
        let source = batch(&format!("isotope-context-{mode}"), &[SAMPLE]).remove(0);
        let context = batch(&format!("isotope-preview-{mode}"), &[SAMPLE]).remove(0);
        let template = material_parameter_template("standard_isotope_parameter.nml")
            .unwrap()
            .replace(
                "DEF_ISO_USE_FRACTIONATION      = .false.",
                &format!("DEF_ISO_USE_FRACTIONATION      = .{template_default}."),
            );
        std::fs::write(
            std::path::Path::new(&context).join("standard_isotope_parameter.nml"),
            template,
        )
        .unwrap();
        std::fs::write(
            std::path::Path::new(&source).join("forcing.nml"),
            "&nl_colm_forcing\n DEF_forcing%dataset = 'IsoGSM'\n/\n",
        )
        .unwrap();
        let mut fields = isotope_fields(explicit.unwrap_or(false), "1000.0");
        if explicit.is_none() {
            fields.retain(|field| field.path != "DEF_ISO_USE_FRACTIONATION");
        }
        fields.push(FieldChange {
            path: "DEF_forcing_namelist".into(),
            value: "'forcing.nml'".into(),
        });
        super::set_fields_with_context(vec![source.clone()], fields, None, Some(&[context]))
            .unwrap();
        let text = std::fs::read_to_string(
            std::path::Path::new(&source).join("standard_isotope_parameter.nml"),
        )
        .unwrap();
        assert_eq!(
            text.contains("&nl_colm_mt_forcing"),
            expected_forcing,
            "{mode}"
        );
        let parameters = colm_namelist::parse(&text).unwrap();
        assert_eq!(
            parameters.get("DEF_ISO_USE_FRACTIONATION"),
            Some(&colm_namelist::Value::Bool(expected_forcing)),
            "{mode}"
        );
    }
}

#[test]
fn isotope_context_save_keeps_existing_user_forcing_and_rejects_batches_atomically() {
    let sources = batch("isotope-context-batch", &[SAMPLE, SAMPLE]);
    let invalid = SAMPLE.replace(
        "DEF_USE_OZONEDATA = .FALSE.",
        "DEF_USE_OZONEDATA = .FALSE.\n DEF_USE_LULCC = .true.",
    );
    let contexts = batch("isotope-preview-batch", &[SAMPLE, &invalid]);
    let template = material_parameter_template("standard_isotope_parameter.nml").unwrap();
    for context in &contexts {
        std::fs::write(
            std::path::Path::new(context).join("standard_isotope_parameter.nml"),
            template,
        )
        .unwrap();
    }
    let fields = isotope_fields(false, "1000.0");
    let error =
        super::set_fields_with_context(sources.clone(), fields.clone(), None, Some(&contexts))
            .unwrap_err();
    assert!(error.contains("LULCC"), "{error}");
    for source in &sources {
        let source = std::path::Path::new(source);
        assert_eq!(
            std::fs::read_to_string(source.join("case.nml")).unwrap(),
            SAMPLE
        );
        assert!(!source.join("standard_isotope_parameter.nml").exists());
    }
    let parameter = std::path::Path::new(&sources[0]).join("standard_isotope_parameter.nml");
    let custom = format!("! user's existing forcing settings\n{template}");
    std::fs::write(&parameter, &custom).unwrap();
    super::set_fields_with_context(vec![sources[0].clone()], fields, None, Some(&contexts[..1]))
        .unwrap();
    assert_eq!(std::fs::read_to_string(parameter).unwrap(), custom);
}

#[test]
fn isotope_edits_reach_the_parameter_file_and_are_read_back_without_case_duplicates() {
    let dir = batch("isotope-file-route", &[SAMPLE]).remove(0);
    apply_fields(&dir, &isotope_fields(false, "1000.0")).unwrap();
    let parameter = std::path::Path::new(&dir).join("standard_isotope_parameter.nml");
    let case = std::path::Path::new(&dir).join("case.nml");
    assert!(
        colm_namelist::parse(&std::fs::read_to_string(&case).unwrap())
            .unwrap()
            .get("DEF_ISO_USE_FRACTIONATION")
            .is_none()
    );
    set_batches(
        vec![dir.clone()],
        material_fields(&[("DEF_ISO_ICE_SUPERSAT_SLOPE", "0.01")]),
    )
    .unwrap();
    let params = colm_namelist::parse(&std::fs::read_to_string(&parameter).unwrap()).unwrap();
    assert_eq!(
        params
            .get("DEF_ISO_ICE_SUPERSAT_SLOPE")
            .unwrap()
            .to_string(),
        "0.01"
    );
    let mut saved = colm_namelist::parse(&std::fs::read_to_string(&case).unwrap()).unwrap();
    assert!(saved.get("DEF_ISO_ICE_SUPERSAT_SLOPE").is_none());
    load_isotope_fields(&mut saved, std::path::Path::new(&dir)).unwrap();
    assert_eq!(
        saved.get("DEF_ISO_ICE_SUPERSAT_SLOPE").unwrap().to_string(),
        "0.01"
    );
    assert_eq!(
        saved.get("DEF_ISO_USE_FRACTIONATION"),
        Some(&colm_namelist::Value::Bool(false))
    );
    let before_disable = std::fs::read_to_string(&parameter).unwrap();
    set_batches(
        vec![dir.clone()],
        material_fields(&[
            ("DEF_USE_ISOTOPE", ".false."),
            ("DEF_ISOTOPE_PARAM_FILE", "'null'"),
        ]),
    )
    .unwrap();
    assert_eq!(std::fs::read_to_string(&parameter).unwrap(), before_disable);
}

#[test]
fn saving_case_fields_persists_legacy_material_migration() {
    let text = SAMPLE.replace("DEF_USE_OZONEDATA = .FALSE.", "DEF_USE_OZONEDATA = .FALSE.\n @@DEF_USE_MATERIAL@@ = .false.\n @@DEF_MATERIAL_@@NAMES = ''");
    let dir = batch("save-legacy-material", &[&text]).remove(0);
    set_batches(
        vec![dir.clone()],
        material_fields(&[("DEF_HIST_FREQ", "'DAILY'")]),
    )
    .unwrap();
    let saved = std::fs::read_to_string(std::path::Path::new(&dir).join("case.nml")).unwrap();
    assert!(!saved.contains("@@DEF_"), "{saved}");
}

#[test]
fn isotope_edits_reject_external_files_without_staging_writes() {
    let dir = batch("isotope-boundary", &[SAMPLE]).remove(0);
    let case = std::path::Path::new(&dir);
    let outside = case
        .parent()
        .unwrap()
        .join(format!("outside-isotope-{}.nml", std::process::id()));
    let text = "&nl_colm_isotope_parameter\n DEF_ISO_ICE_SUPERSAT_SLOPE = 0.01\n/\n";
    std::fs::write(&outside, text).unwrap();
    let files = vec![
        outside.to_string_lossy().into_owned(),
        format!("../{}", outside.file_name().unwrap().to_string_lossy()),
    ];
    #[cfg(unix)]
    let files = {
        let mut files = files;
        std::os::unix::fs::symlink(&outside, case.join("linked-isotope.nml")).unwrap();
        files.push("linked-isotope.nml".into());
        std::os::unix::fs::symlink(outside.parent().unwrap(), case.join("linked-dir")).unwrap();
        files.push(format!(
            "linked-dir/{}",
            outside.file_name().unwrap().to_string_lossy()
        ));
        files
    };
    for file in files {
        let mut doc = colm_namelist::parse(&format!("&nl_colm\n DEF_ISOTOPE_PARAM_FILE = '{file}'\n/\n&nl_colm_isotope_parameter\n DEF_ISO_ICE_SUPERSAT_SLOPE = 0.02\n/\n")).unwrap();
        let mut pending = Vec::new();
        let error = stage_isotope_fields(&mut doc, case, &mut pending).unwrap_err();
        assert!(error.contains("read-only"), "{error}");
        assert!(pending.is_empty());
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), text);
    }
    std::fs::remove_file(outside).unwrap();
}

#[test]
fn shared_isotope_files_allow_unrelated_case_saves_but_reject_parameter_changes() {
    let dirs = batch(
        "shared-isotope-read-only",
        &[SAMPLE, SAMPLE, SAMPLE, SAMPLE],
    );
    let first = std::path::Path::new(&dirs[0]);
    let outside = first.parent().unwrap().join("shared-isotope.nml");
    let mut parameters = colm_namelist::parse(
        &isotope_parameter_text(
            material_parameter_template("standard_isotope_parameter.nml").unwrap(),
            false,
        )
        .unwrap(),
    )
    .unwrap();
    put(
        &mut parameters,
        "DEF_ISO_ICE_SUPERSAT_SLOPE",
        colm_namelist::Value::Real {
            text: "0.01".into(),
        },
    )
    .unwrap();
    let original = parameters.to_string();
    std::fs::write(&outside, &original).unwrap();
    let files = vec![
        outside.to_string_lossy().into_owned(),
        "../shared-isotope.nml".into(),
    ];
    #[cfg(unix)]
    let files = {
        let mut files = files;
        std::os::unix::fs::symlink(
            &outside,
            std::path::Path::new(&dirs[2]).join("linked-isotope.nml"),
        )
        .unwrap();
        files.push("linked-isotope.nml".into());
        std::os::unix::fs::symlink(
            first.parent().unwrap(),
            std::path::Path::new(&dirs[3]).join("linked-dir"),
        )
        .unwrap();
        files.push("linked-dir/shared-isotope.nml".into());
        files
    };
    for (dir, file) in dirs.iter().zip(files) {
        apply_fields(dir, &isotope_fields(false, "1000.0")).unwrap();
        let case_file = std::path::Path::new(dir).join("case.nml");
        let mut doc = colm_namelist::parse(&std::fs::read_to_string(&case_file).unwrap()).unwrap();
        put(
            &mut doc,
            "DEF_ISOTOPE_PARAM_FILE",
            colm_namelist::Value::Str(file.clone()),
        )
        .unwrap();
        std::fs::write(&case_file, doc.to_string()).unwrap();

        apply_fields(dir, &material_fields(&[("DEF_HIST_FREQ", "'DAILY'")])).unwrap();
        set_batches(
            vec![dir.clone()],
            material_fields(&[("DEF_HIST_FREQ", "'MONTHLY'")]),
        )
        .unwrap();
        let saved = colm_namelist::parse(&std::fs::read_to_string(&case_file).unwrap()).unwrap();
        assert_eq!(
            saved.get("DEF_HIST_FREQ"),
            Some(&colm_namelist::Value::Str("MONTHLY".into()))
        );
        assert_eq!(
            saved.get("DEF_ISOTOPE_PARAM_FILE"),
            Some(&colm_namelist::Value::Str(file))
        );
        assert!(saved.get("DEF_ISO_ICE_SUPERSAT_SLOPE").is_none());
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), original);

        let before = std::fs::read_to_string(&case_file).unwrap();
        let changes = material_fields(&[
            ("DEF_HIST_FREQ", "'HOURLY'"),
            ("DEF_ISO_ICE_SUPERSAT_SLOPE", "0.02"),
        ]);
        assert!(apply_fields(dir, &changes)
            .unwrap_err()
            .contains("read-only"));
        assert_eq!(std::fs::read_to_string(&case_file).unwrap(), before);
        assert!(set_batches(vec![dir.clone()], changes)
            .unwrap_err()
            .contains("read-only"));
        assert_eq!(std::fs::read_to_string(&case_file).unwrap(), before);
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), original);
    }
    std::fs::remove_dir_all(first.parent().unwrap()).unwrap();
}

#[test]
fn forcing_fields_save_reload_in_referenced_owned_header() {
    for legacy in [false, true] {
        let dir = batch("forcing-fields-route", &[SAMPLE]).remove(0);
        let root = std::path::Path::new(&dir);
        let shared = root.parent().unwrap().join(format!(
            "shared-forcing-{}.nml",
            root.file_name().unwrap().to_string_lossy()
        ));
        let original = "&nl_colm_forcing\n DEF_forcing%HEIGHT_V = 10.0\n/\n";
        std::fs::write(&shared, original).unwrap();
        let mut doc =
            colm_namelist::parse(&std::fs::read_to_string(root.join("case.nml")).unwrap()).unwrap();
        put(
            &mut doc,
            "DEF_forcing_namelist",
            colm_namelist::Value::Str(shared.to_string_lossy().into_owned()),
        )
        .unwrap();
        if legacy {
            put(
                &mut doc,
                "DEF_forcing%HEIGHT_V",
                typed("DEF_forcing%HEIGHT_V", "20.0").unwrap(),
            )
            .unwrap();
        }
        std::fs::write(root.join("case.nml"), doc.to_string()).unwrap();
        set_batches(
            vec![dir.clone()],
            material_fields(&[("DEF_forcing%HEIGHT_V", "30.0")]),
        )
        .unwrap();
        let saved =
            colm_namelist::parse(&std::fs::read_to_string(root.join("case.nml")).unwrap()).unwrap();
        assert!(saved.get("DEF_forcing%HEIGHT_V").is_none());
        let header = root.join(character(&saved, "DEF_forcing_namelist"));
        assert!(header
            .canonicalize()
            .unwrap()
            .starts_with(root.canonicalize().unwrap()));
        let forcing = colm_namelist::parse(&std::fs::read_to_string(header).unwrap()).unwrap();
        assert_eq!(
            forcing.get("DEF_forcing%HEIGHT_V").unwrap().to_string(),
            "30.0"
        );
        let entries = read_case(saved.to_string(), Some(dir.clone())).unwrap();
        assert_eq!(
            entries
                .iter()
                .find(|e| e.path == "DEF_forcing%HEIGHT_V")
                .unwrap()
                .value,
            "30.0"
        );
        assert_eq!(std::fs::read_to_string(&shared).unwrap(), original);
        std::fs::remove_file(shared).unwrap();
    }
}

#[test]
fn forcing_reference_and_values_change_together_without_copying_stale_values() {
    let dir = batch("forcing-selected-header", &[SAMPLE]).remove(0);
    let root = std::path::Path::new(&dir);
    for (file, v, t) in [("first.nml", 10, 11), ("second.nml", 20, 21)] {
        std::fs::write(root.join(file),format!("&nl_colm_forcing\n DEF_forcing%HEIGHT_V = {v}.0\n DEF_forcing%HEIGHT_T = {t}.0\n/\n")).unwrap();
    }
    apply_fields(
        &dir,
        &material_fields(&[("DEF_forcing_namelist", "'first.nml'")]),
    )
    .unwrap();
    let before = case_save_input_snapshot(std::slice::from_ref(&dir), &[]).unwrap();
    apply_fields(
        &dir,
        &material_fields(&[
            ("DEF_forcing_namelist", "'second.nml'"),
            ("DEF_forcing%HEIGHT_V", "30.0"),
        ]),
    )
    .unwrap();
    let second =
        colm_namelist::parse(&std::fs::read_to_string(root.join("second.nml")).unwrap()).unwrap();
    assert_eq!(
        second.get("DEF_forcing%HEIGHT_V").unwrap().to_string(),
        "30.0"
    );
    assert_eq!(
        second.get("DEF_forcing%HEIGHT_T").unwrap().to_string(),
        "21.0"
    );
    assert_ne!(
        case_save_input_snapshot(std::slice::from_ref(&dir), &[]).unwrap(),
        before
    );
    let before = case_save_input_snapshot(std::slice::from_ref(&dir), &[]).unwrap();
    std::fs::write(root.join("second.nml"), "&nl_colm_forcing\n/\n").unwrap();
    assert_ne!(case_save_input_snapshot(&[dir], &[]).unwrap(), before);
}

#[cfg(unix)]
#[test]
fn forcing_save_rejects_symlink_target_without_touching_shared_header() {
    let dir = batch("forcing-symlink-target", &[SAMPLE]).remove(0);
    let root = std::path::Path::new(&dir);
    let shared = root.parent().unwrap().join(format!(
        "shared-{}.nml",
        root.file_name().unwrap().to_string_lossy()
    ));
    let original = "&nl_colm_forcing\n DEF_forcing%HEIGHT_V = 10.0\n/\n";
    std::fs::write(&shared, original).unwrap();
    std::os::unix::fs::symlink(&shared, root.join("forcing.nml")).unwrap();
    let mut doc =
        colm_namelist::parse(&std::fs::read_to_string(root.join("case.nml")).unwrap()).unwrap();
    put(
        &mut doc,
        "DEF_forcing_namelist",
        colm_namelist::Value::Str(shared.to_string_lossy().into_owned()),
    )
    .unwrap();
    std::fs::write(root.join("case.nml"), doc.to_string()).unwrap();
    let before = std::fs::read(root.join("case.nml")).unwrap();
    assert!(set_batches(
        vec![dir.clone()],
        material_fields(&[("DEF_forcing%HEIGHT_V", "30.0")])
    )
    .unwrap_err()
    .contains("regular file"));
    assert_eq!(std::fs::read(root.join("case.nml")).unwrap(), before);
    assert_eq!(std::fs::read_to_string(&shared).unwrap(), original);
    std::fs::remove_file(shared).unwrap();
}

#[test]
fn forcing_array_writes_require_all_typed_slots() {
    assert!(typed("DEF_forcing%dtime", "1800").is_err());
    assert!(typed("DEF_forcing%vname", "'temperature'").is_err());
    assert!(typed("DEF_forcing%dtime", "1,2,3,4,5,6,7,'bad'").is_err());
    assert!(typed("DEF_forcing%dtime", "1,2,3,4,5,6,7,8").is_ok());
    assert!(typed("DEF_forcing%vname", "'a','b','c','d','e','f','g','h'").is_ok());
}

#[test]
fn forcing_read_case_projects_header_and_reports_unavailable_files() {
    let dir = batch("forcing-effective-read", &[SAMPLE]).remove(0);
    let root = std::path::Path::new(&dir);
    let mut doc = colm_namelist::parse(SAMPLE).unwrap();
    put(
        &mut doc,
        "DEF_forcing_namelist",
        colm_namelist::Value::Str("forcing.nml".into()),
    )
    .unwrap();
    assert!(read_case(doc.to_string(), Some(dir.clone()))
        .err()
        .unwrap()
        .contains("forcing.nml"));
    std::fs::write(root.join("forcing.nml"), "&nl_colm_forcing\nDEF_dir_forcing='/actual/data'\nDEF_forcing%dataset='CUSTOM'\nDEF_forcing%dtime=1,2,3,4,5,6,7,8\n/\n").unwrap();
    let entries = read_case(doc.to_string(), Some(dir.clone())).unwrap();
    assert_eq!(
        entries
            .iter()
            .find(|e| e.path == "DEF_dir_forcing")
            .unwrap()
            .value,
        "'/actual/data'"
    );
    assert_eq!(
        entries
            .iter()
            .find(|e| e.path == "DEF_forcing%dataset")
            .unwrap()
            .value,
        "'CUSTOM'"
    );
    std::fs::write(root.join("forcing.nml"), "broken").unwrap();
    assert!(read_case(doc.to_string(), Some(dir.clone()))
        .err()
        .unwrap()
        .contains("forcing.nml"));
}

#[test]
fn forcing_full_array_save_preserves_shared_header() {
    let dir = batch("forcing-array-save", &[SAMPLE]).remove(0);
    let root = std::path::Path::new(&dir);
    let shared = root.parent().unwrap().join("forcing-array-shared.nml");
    let original = "&nl_colm_forcing\nDEF_forcing%dtime=1,2,3,4,5,6,7,8\n/\n";
    std::fs::write(&shared, original).unwrap();
    let mut doc = colm_namelist::parse(SAMPLE).unwrap();
    put(
        &mut doc,
        "DEF_forcing_namelist",
        colm_namelist::Value::Str(shared.to_string_lossy().into_owned()),
    )
    .unwrap();
    std::fs::write(root.join("case.nml"), doc.to_string()).unwrap();
    assert!(set_batches(
        vec![dir.clone()],
        material_fields(&[("DEF_forcing%dtime", "1800")])
    )
    .is_err());
    set_batches(
        vec![dir.clone()],
        material_fields(&[("DEF_forcing%dtime", "8,7,6,5,4,3,2,1")]),
    )
    .unwrap();
    let entries = read_case(
        std::fs::read_to_string(root.join("case.nml")).unwrap(),
        Some(dir),
    )
    .unwrap();
    assert_eq!(
        entries
            .iter()
            .find(|e| e.path == "DEF_forcing%dtime")
            .unwrap()
            .value,
        "8 7 6 5 4 3 2 1"
    );
    assert_eq!(std::fs::read_to_string(&shared).unwrap(), original);
    std::fs::remove_file(shared).unwrap();
}

#[test]
fn forcing_remote_shared_header_never_reads_same_named_local_file() {
    let dir = batch("forcing-remote-external", &[SAMPLE]).remove(0);
    let root = std::path::Path::new(&dir);
    std::fs::write(
        root.join(".colm-desktop.json"),
        r#"{"run_host":"server","remote_directory":"/server/project/case"}"#,
    )
    .unwrap();
    let shared = root.parent().unwrap().join("remote-shared.nml");
    std::fs::write(
        &shared,
        "&nl_colm_forcing\nDEF_dir_forcing='/wrong/local/data'\n/\n",
    )
    .unwrap();
    let mut doc = colm_namelist::parse(SAMPLE).unwrap();
    put(
        &mut doc,
        "DEF_forcing_namelist",
        colm_namelist::Value::Str(shared.to_string_lossy().into_owned()),
    )
    .unwrap();
    let error = read_case(doc.to_string(), Some(dir.clone())).err().unwrap();
    assert!(error.contains("not cached"), "{error}");
    std::fs::remove_file(shared).unwrap();
}

#[test]
fn all_seven_forcing_arrays_enforce_schema_arity_and_element_types() {
    use colm_namelist::Value;
    use colm_schema::FieldKind;

    let fields = colm_schema::all()
        .iter()
        .filter(|field| field.group == Some("nl_colm_forcing") && field.arity.is_some())
        .collect::<Vec<_>>();
    assert_eq!(fields.len(), 7);
    for field in fields {
        let arity = field.arity.unwrap();
        let (scalar, wrong_type) = match field.kind {
            FieldKind::Integer => ("1800", "'wrong type'"),
            FieldKind::Real => ("90.5", "'wrong type'"),
            FieldKind::Character { .. } => ("'value'", "1800"),
            FieldKind::Logical => panic!("unexpected logical forcing array: {}", field.name),
        };
        assert!(
            typed(field.name, scalar).is_err(),
            "{} accepted one slot",
            field.name
        );
        for length in [arity - 1, arity + 1] {
            assert!(
                typed(field.name, &vec![scalar; length].join(", ")).is_err(),
                "{} accepted {length} slots instead of {arity}",
                field.name
            );
        }
        let mut complete = vec![scalar; arity];
        if field.name == "DEF_forcing%regbnd" {
            assert_eq!(arity, 4);
            complete = vec!["-90", "90.5", "-180.0", "180"];
        }
        let result = typed(field.name, &complete.join(", "))
            .unwrap_or_else(|error| panic!("{} rejected complete array: {error}", field.name));
        let Value::List(values) = result else {
            panic!("{} did not produce an array", field.name);
        };
        assert_eq!(values.len(), arity, "{} lost slots", field.name);
        complete[arity - 1] = wrong_type;
        assert!(
            typed(field.name, &complete.join(", ")).is_err(),
            "{} accepted wrong element type",
            field.name
        );
    }
    for non_finite in ["NaN", "Inf", "-Inf", "1e999"] {
        assert!(
            typed(
                "DEF_forcing%regbnd",
                &format!("-90, 90.5, -180.0, {non_finite}")
            )
            .is_err(),
            "regbnd accepted non-finite element {non_finite}"
        );
    }
}

#[test]
fn case_data_save_candidate_rejects_missing_or_bad_forcing_replacements_before_commit() {
    let dirs = batch("forcing-reference-repair", &[SAMPLE, SAMPLE]);
    let source = std::path::Path::new(&dirs[0]);
    let work = std::path::Path::new(&dirs[1]);
    let mut doc = colm_namelist::parse(SAMPLE).unwrap();
    put(
        &mut doc,
        "DEF_forcing_namelist",
        colm_namelist::Value::Str("broken-original.nml".into()),
    )
    .unwrap();
    let original = doc.to_string();
    std::fs::write(source.join("case.nml"), &original).unwrap();
    std::fs::write(source.join("broken-original.nml"), "broken original").unwrap();
    std::fs::write(source.join("bad-replacement.nml"), "bad replacement").unwrap();
    std::fs::write(
        source.join("valid-replacement.nml"),
        "&nl_colm_forcing\n DEF_dir_forcing='/repaired/data'\n DEF_forcing%dataset='CUSTOM'\n/\n",
    )
    .unwrap();
    let registry = colm_model::Registry::open(work.join("registry")).unwrap();
    let official = registry
        .install_official(colm_model::CodeRef {
            kind: colm_model::CodeKind::Official,
            workspace: None,
            commit: None,
            source_sha256: "a".repeat(64),
        })
        .unwrap();
    // case_data_save creates this real model candidate before calling its commit
    // routine. Exercise both stages without constructing a native AppHandle.
    for replacement in [
        "missing.nml",
        "bad-replacement.nml",
        "valid-replacement.nml",
    ] {
        let fields = material_fields(&[("DEF_forcing_namelist", replacement)]);
        let candidate_fields = fields
            .iter()
            .map(|field| {
                (
                    field.path.clone(),
                    typed(&field.path, &field.value).unwrap(),
                )
            })
            .collect::<Vec<_>>();
        let destination = work.join(format!("preview-{replacement}"));
        let candidate = registry.materialize_run_with_case_changes(
            &official.version,
            source,
            &destination,
            "forcing-repair",
            &candidate_fields,
            &[],
        );
        if replacement != "valid-replacement.nml" {
            let error = candidate
                .expect_err("invalid replacement must fail before commit")
                .to_string();
            if replacement == "missing.nml" {
                assert!(
                    error.contains("referenced configuration is missing"),
                    "{error}"
                );
            } else {
                assert!(error.contains("namelist"), "{error}");
            }
            assert_eq!(
                std::fs::read_to_string(source.join("case.nml")).unwrap(),
                original
            );
            assert!(!destination.exists(), "rejected preview must be cleaned up");
        } else {
            let candidate = candidate.unwrap();
            let contexts = vec![candidate.run_case.to_string_lossy().into_owned()];
            set_fields_with_forcing(
                vec![dirs[0].clone()],
                fields,
                &[],
                None,
                Some(&contexts),
                None,
            )
            .unwrap();
            let saved = std::fs::read_to_string(source.join("case.nml")).unwrap();
            assert_eq!(
                character(
                    &colm_namelist::parse(&saved).unwrap(),
                    "DEF_forcing_namelist"
                ),
                replacement
            );
            let entries = read_case(saved, Some(dirs[0].clone())).unwrap();
            assert_eq!(
                entries
                    .iter()
                    .find(|entry| entry.path == "DEF_dir_forcing")
                    .unwrap()
                    .value,
                "'/repaired/data'"
            );
        }
        assert_eq!(
            std::fs::read_to_string(source.join("broken-original.nml")).unwrap(),
            "broken original"
        );
    }
}

#[test]
fn crop_site_metadata_makes_the_runtime_switch_read_only() {
    let doc = colm_namelist::parse(
        "&nl_colm\n DEF_USE_PFT=.true.\n DEF_USE_BGC=.true.\n DEF_USE_CROP=.false.\n SITE_landtype=12\n/\n",
    )
    .unwrap();
    let have = std::collections::BTreeSet::from(["SinglePoint", "LULC_IGBP"]);
    let mut context = VisibilityContext::new(&doc, &have);
    let field = colm_schema::find("DEF_USE_CROP").unwrap();
    assert_eq!(field_runtime_state(field, &context).0, FieldMode::Editable);
    context.site_requires_crop = true;
    assert_eq!(
        field_runtime_state(field, &context),
        (
            FieldMode::Disabled,
            Some(SITE_CROP_REQUIRED),
            vec![".true."]
        )
    );
}

#[test]
fn a_positive_planting_day_keeps_spatial_crop_editable_after_save() {
    let spatial_crop = runtime_states(
        "&nl_colm
 DEF_USE_PFT=.true.
 DEF_USE_BGC=.true.
 DEF_USE_CROP=.true.
 DEF_TUNING_CROP_PLANTING_DAY=120.
/
",
        &["GRIDBASED", "LULC_IGBP"],
    );
    assert_eq!(
        mode(&spatial_crop, "DEF_TUNING_CROP_PLANTING_DAY"),
        &FieldMode::Editable
    );
    assert_eq!(mode(&spatial_crop, "DEF_USE_CROP"), &FieldMode::Editable);
    let spatial_default = runtime_states(
        "&nl_colm
 DEF_USE_PFT=.true.
 DEF_USE_BGC=.true.
 DEF_TUNING_CROP_PLANTING_DAY=0.
/
",
        &["GRIDBASED", "LULC_IGBP"],
    );
    assert_eq!(
        mode(&spatial_default, "DEF_TUNING_CROP_PLANTING_DAY"),
        &FieldMode::Editable
    );
}

#[test]
fn saving_the_rust_crop_runtime_marker_writes_case_namelist() {
    let dirs = batch("crop-runtime-marker-save", &[SAMPLE]);
    let case = std::path::Path::new(&dirs[0]);
    let runtime = case.join("runtime");
    std::fs::create_dir_all(runtime.join("ndep")).unwrap();
    std::fs::write(
        runtime.join("ndep/fndep_colm_hist_simyr1849-2006_1.9x2.5_c100428.nc"),
        b"ndep",
    )
    .unwrap();
    std::fs::create_dir_all(runtime.join("crop")).unwrap();
    std::fs::write(
        runtime.join("crop/plantdt-colm-64cfts-rice2_fillcoast.nc"),
        b"plantdt",
    )
    .unwrap();
    let fields = material_fields(&[
        ("DEF_USE_LCT", ".false."),
        ("DEF_USE_PFT", ".true."),
        ("DEF_USE_BGC", ".true."),
        ("DEF_USE_NITRIF", ".false."),
        ("DEF_USE_FERT", ".false."),
        ("DEF_USE_CROP", ".true."),
        ("DEF_dir_runtime", runtime.to_string_lossy().as_ref()),
    ]);
    super::set_fields_with_forcing(dirs.clone(), fields, &[], None, None, None).unwrap();
    let saved = std::fs::read_to_string(std::path::Path::new(&dirs[0]).join("case.nml")).unwrap();
    let document = colm_namelist::parse(&saved).unwrap();
    assert_eq!(
        document.get("DEF_USE_CROP"),
        Some(&colm_namelist::Value::Bool(true))
    );
}

#[test]
fn startup_history_import_does_not_block_or_repeat() {
    use std::sync::mpsc;
    use std::time::Duration;

    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let (finished_tx, finished_rx) = mpsc::channel();
    let (duplicate_tx, duplicate_rx) = mpsc::channel();
    let (returned_tx, returned_rx) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        let started = std::sync::Once::new();
        super::start_history_import(&started, move || {
            let _ = entered_tx.send(());
            let _ = release_rx.recv();
            let _ = finished_tx.send(());
        });
        super::start_history_import(&started, move || {
            let _ = duplicate_tx.send(());
        });
        let _ = returned_tx.send(());
    });

    let entered = entered_rx.recv_timeout(Duration::from_secs(5));
    let returned = returned_rx.recv_timeout(Duration::from_secs(1));
    // 断言前放行模拟的慢目录读取，失败时也不能把测试线程留在等待状态。
    let _ = release_tx.send(());
    worker.join().unwrap();
    let finished = finished_rx.recv_timeout(Duration::from_secs(5));
    assert!(entered.is_ok(), "the background import did not start");
    assert!(returned.is_ok(), "startup waited for the history import");
    assert!(finished.is_ok(), "the background import did not finish");
    assert_eq!(
        duplicate_rx.try_recv(),
        Err(mpsc::TryRecvError::Disconnected)
    );
}

#[test]
fn real_defaults_and_writes_use_readable_namelist_literals() {
    for field in describe_fields()
        .iter()
        .filter(|f| f.kind == "Real" && f.arity.is_none())
    {
        let text = format!("&literal\nvalue={}\n/\n", field.default);
        assert!(
            colm_namelist::parse(&text).is_ok(),
            "{}: {}",
            field.name,
            field.default
        );
        assert!(!field.default.contains("_r8"), "{}", field.name);
    }
    for input in ["1.25_r8", "1.25_R4", "1.25D-3_r8"] {
        let value = typed_scalar("DEF_BALL_BERRY_GRADM", input).unwrap();
        assert!(!value.to_string().contains('_'));
        assert!(colm_namelist::parse(&format!("&literal\nvalue={value}\n/\n")).is_ok());
        assert_eq!(
            typed_like(&colm_namelist::Value::Real { text: "0.0".into() }, input).unwrap(),
            value
        );
    }
    for input in ["1.0_garbage", "1.0_r8_more", "NaN_r8", "inf_r8"] {
        assert!(
            typed_scalar("DEF_BALL_BERRY_GRADM", input).is_err(),
            "{input}"
        );
        assert!(
            typed_like(&colm_namelist::Value::Real { text: "0.0".into() }, input).is_err(),
            "{input}"
        );
    }
}

#[test]
fn fortran_fields_are_visible_only_in_their_supported_runtime_context() {
    let macros = ["SinglePoint", "LULC_IGBP"].into_iter().collect();
    let text = "&nl_colm\n/\n";
    let rust = field_states_for_engine_at(text, &macros, None, Some("rust")).unwrap();
    let fortran = field_states_for_engine_at(text, &macros, None, Some("fortran")).unwrap();
    for name in ["USE_SITE_ForcingReadAhead", "USE_SITE_HistWriteBack"] {
        assert!(matches!(runtime_state(&rust, name).mode, FieldMode::Hidden));
        assert!(matches!(
            runtime_state(&fortran, name).mode,
            FieldMode::Editable
        ));
    }
    assert!(field_states_for_engine_at(text, &macros, None, Some("unknown")).is_err());
}

#[test]
fn derived_field_write_is_rejected_even_when_already_present() {
    let field = colm_schema::all()
        .iter()
        .find(|f| f.group.is_none() && f.name != "DEF_USE_CROP")
        .unwrap();
    let text = format!("&nl_colm\n {}='old'\n/\n", field.name);
    let mut doc = colm_namelist::parse(&text).unwrap();
    assert!(put(
        &mut doc,
        field.name,
        colm_namelist::Value::Str("new".into())
    )
    .is_err());
    assert_eq!(doc.to_string(), text);
    assert!(put(&mut doc, "DEF_USE_CROP", colm_namelist::Value::Bool(true)).is_ok());
}

#[test]
fn history_compression_is_hidden_for_all_single_point_material_modes_only() {
    for methane in [".false.", ".true."] {
        let text = format!("&nl_colm\n DEF_USE_LCT = .true.\n DEF_USE_METHANE = {methane}\n/\n");
        let single = runtime_states(&text, &["SinglePoint", "LULC_IGBP"]);
        let state = runtime_state(&single, "DEF_HIST_CompressLevel");
        assert_eq!(state.mode, FieldMode::Hidden, "methane={methane}");
        assert!(state.reason.unwrap().contains("单点历史 writer 不使用压缩"));
        let spatial = runtime_states(&text, &["LULC_IGBP"]);
        assert_eq!(
            mode(&spatial, "DEF_HIST_CompressLevel"),
            &FieldMode::Editable,
            "methane={methane}"
        );
    }
}

#[test]
fn fortran_flood_feedback_keeps_its_supported_runoff_adjustment_path() {
    let macros = ["GRIDBASED", "GridRiverLakeFlow", "LULC_IGBP"]
        .into_iter()
        .collect();
    let text = "&nl_colm\n DEF_USE_GridRiverLakeFlow=.true.\n DEF_Runoff_SCHEME=3\n/\n";
    let fortran = field_states_for_engine_at(text, &macros, None, Some("fortran")).unwrap();
    assert!(matches!(
        runtime_state(&fortran, "DEF_GridRiverLake_FloodFeedback").mode,
        FieldMode::Editable
    ));
    let rust = field_states_for_engine_at(text, &macros, None, Some("rust")).unwrap();
    assert!(!matches!(
        runtime_state(&rust, "DEF_GridRiverLake_FloodFeedback").mode,
        FieldMode::Editable
    ));
}

#[test]
fn case_save_snapshot_tracks_metadata_creation_changes_and_removal() {
    let dir = batch("case-metadata-snapshot", &[SAMPLE]).remove(0);
    let dirs = vec![dir.clone()];
    let path = std::path::Path::new(&dir).join(colm_model::CASE_DATA_FILE);
    let absent = case_save_input_snapshot(&dirs, &[]).unwrap();
    std::fs::write(&path, "{}").unwrap();
    let present = case_save_input_snapshot(&dirs, &[]).unwrap();
    assert_ne!(present, absent);
    std::fs::write(&path, "{\"case_field_edits\":{}}").unwrap();
    assert_ne!(case_save_input_snapshot(&dirs, &[]).unwrap(), present);
    std::fs::remove_file(path).unwrap();
    assert_eq!(case_save_input_snapshot(&dirs, &[]).unwrap(), absent);
}

#[test]
fn crop_fortran_marker_is_staged_without_polluting_namelist() {
    let dirs = batch(
        "crop-marker",
        &["&nl_colm\n DEF_USE_CROP=.true.\n DEF_TUNING_CROP_PLANTING_DAY=0\n/\n"],
    );
    let dir = std::path::Path::new(&dirs[0]);
    let metadata = dir.join(".colm-desktop.json");
    std::fs::write(&metadata, r#"{"engine":"fortran","run_host":"server"}"#).unwrap();
    let mut doc =
        colm_namelist::parse(&std::fs::read_to_string(dir.join("case.nml")).unwrap()).unwrap();
    let mut writes = Vec::new();
    stage_fortran_crop(&mut doc, dir, &mut writes).unwrap();
    assert!(doc.get("DEF_USE_CROP").is_none());
    let record: serde_json::Value = serde_json::from_str(&writes[0].1).unwrap();
    assert_eq!(record["crop"], true);
    assert_eq!(record["run_host"], "server");
    assert!(!std::fs::read_to_string(metadata).unwrap().contains("crop"));
    doc = colm_namelist::parse("&nl_colm\n DEF_USE_CROP=.false.\n/\n").unwrap();
    stage_fortran_crop(&mut doc, dir, &mut writes).unwrap();
    assert_eq!(writes.len(), 1);
    let record: serde_json::Value = serde_json::from_str(&writes[0].1).unwrap();
    assert_eq!(record["crop"], false);
}

#[test]
fn metadata_commands_open_manifest_without_reading_kernel_executables() {
    let kernel_dir =
        std::env::temp_dir().join(format!("colm-manifest-only-kernel-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&kernel_dir);
    std::fs::create_dir_all(&kernel_dir).unwrap();
    let manifest = serde_json::json!({
        "schema": 1,
        "preset": "default",
        "platform": std::env::consts::OS,
        "colm_git_sha": "test",
        "generator_args": "SinglePoint LULC_IGBP CaMaOFF CROPOFF",
        "build_profile": "production",
        "macros": ["SinglePoint", "LULC_IGBP", "URBAN_MODEL"],
        "built_with": "test",
        "netcdf_c": "test",
        "netcdf_fortran": "test",
        "hdf5": "",
        "sha256": {
            "mksrfdata": "deadbeef",
            "mkinidata": "deadbeef",
            "colm": "deadbeef",
        },
    });
    std::fs::write(
        kernel_dir.join("manifest.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();

    let kernel_path = kernel_dir.to_string_lossy().into_owned();
    let irrelevant =
        irrelevant_fields(kernel_path.clone()).expect("irrelevant_fields uses manifest");
    assert!(!irrelevant.is_empty());

    let vars = crate::histvars::hist_vars("&nl_colm\n/\n".into(), kernel_path, None, None)
        .expect("hist_vars uses manifest");
    assert!(!vars.is_empty());

    let _ = std::fs::remove_dir_all(&kernel_dir);
}

#[test]
fn cached_forcing_paths_stay_in_the_selected_case() {
    use std::path::Path;
    let dir = batch("remote-forcing-check", &[SAMPLE]).remove(0);
    let root = Path::new(&dir);
    let check = |path: &str| {
        case_forcing::cached_forcing_path(root, Path::new("/server/test"), Path::new(path))
    };
    for path in [
        "/server/test/../../local/file",
        "../other.nml",
        "/opt/shared/forcing.nml",
        "/server/test/dir/../forcing.nml",
    ] {
        assert!(check(path).is_err(), "{path}");
    }
    assert_eq!(
        check("/server/test/forcing.nml").unwrap(),
        root.join("forcing.nml")
    );
    assert_eq!(check("forcing.nml").unwrap(), root.join("forcing.nml"));
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(root.parent().unwrap(), root.join("escape")).unwrap();
        assert!(check("escape/forcing.nml").is_err());
    }
}

#[test]
fn staged_history_header_creates_nothing_before_commit_and_refuses_symlinks() {
    let dir = batch("history-memory", &[SAMPLE]).remove(0);
    let root = std::path::Path::new(&dir);
    let mut doc = colm_namelist::parse(SAMPLE).unwrap();
    let (target, text) = stage_history_file(
        &mut doc,
        root,
        &[FieldChange {
            path: "DEF_hist_vars%fsena".into(),
            value: ".false.".into(),
        }],
    )
    .unwrap();
    assert!(text.contains("fsena"));
    assert!(!target.exists());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(root.join("case.nml"), target).unwrap();
        assert!(stage_history_file(&mut doc, root, &[]).is_err());
    }
}

#[test]
fn reset_removes_history_override_from_its_header() {
    let dirs = batch("reset-header", &[SAMPLE]);
    let path = "DEF_hist_vars%fsena";
    set_batch(dirs.clone(), path.into(), ".false.".into()).unwrap();
    let target = std::path::Path::new(&dirs[0]).join(HISTORY_FILE);
    assert!(std::fs::read_to_string(&target).unwrap().contains(path));
    reset_field(dirs, path.into(), None).unwrap();
    assert!(!std::fs::read_to_string(target).unwrap().contains(path));
}

#[test]
fn external_cbl_header_is_copied_into_the_case_and_referenced_locally() {
    let dirs = batch("external-cbl", &[SAMPLE, SAMPLE]);
    let dir = std::path::Path::new(&dirs[0]);
    let external = std::path::Path::new(&dirs[1]).join("forcing.nml");
    let original =
        "&nl_colm_forcing\n DEF_forcing%dataset = 'POINT'\n DEF_forcing%CBL_vname = 'old'\n/\n";
    let edited = original.replace("'old'", "'PBLH'");
    let case = dir.join("case.nml");
    let case_text=format!("&nl_colm\n DEF_CASE_NAME = 'cbl-test'\n DEF_USE_CBL_HEIGHT = .false.\n DEF_forcing_namelist = '{}'\n/\n", external.display());
    std::fs::write(&external, original).unwrap();
    std::fs::write(&case, &case_text).unwrap();
    let forcing = Prepared::replacement(
        external.clone(),
        original.into(),
        edited.clone(),
        (case.clone(), case_text),
    )
    .unwrap();
    set_fields_with_forcing(
        vec![dirs[0].clone()],
        vec![FieldChange {
            path: "DEF_USE_CBL_HEIGHT".into(),
            value: ".true.".into(),
        }],
        &[],
        None,
        None,
        Some(&forcing),
    )
    .unwrap();
    assert_eq!(std::fs::read_to_string(&external).unwrap(), original);
    assert_eq!(
        std::fs::read_to_string(dir.join("forcing.nml")).unwrap(),
        edited
    );
    let doc = colm_namelist::parse(&std::fs::read_to_string(case).unwrap()).unwrap();
    assert_eq!(character(&doc, "DEF_forcing_namelist"), "forcing.nml");
}

#[cfg(unix)]
#[test]
fn shared_parent_links_are_not_case_local_headers() {
    let dir = batch("linked-parent", &[SAMPLE]).remove(0);
    let root = std::path::Path::new(&dir);
    let link = root.join("shared");
    std::os::unix::fs::symlink(root.parent().unwrap(), &link).unwrap();
    let shared = root.with_extension("shared.nml");
    std::fs::write(&shared, "shared").unwrap();
    let source = link.join(shared.file_name().unwrap());
    assert!(!inside_case(&source, root));
    assert_eq!(
        forcing_target(root, &source).unwrap(),
        (root.join("forcing.nml"), false)
    );
    std::fs::remove_file(shared).unwrap();
    assert!(inside_case(&root.join("forcing.nml"), root));
    let mut doc = colm_namelist::parse(SAMPLE).unwrap();
    put(
        &mut doc,
        "DEF_HIST_vars_namelist",
        colm_namelist::Value::Str("shared/linked_history.nml".into()),
    )
    .unwrap();
    let (target, _) = stage_history_file(&mut doc, root, &[]).unwrap();
    assert_eq!(target, root.join(HISTORY_FILE));
}
