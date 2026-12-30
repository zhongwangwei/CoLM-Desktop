use super::*;

/// 一份手写的、字段齐全的输出。守住「前端拿到的形状」——照
/// `sites_tests.rs`/`forcing_tests.rs` 的做法（这份 JSON 与 `colm-cli
/// site-new --out /tmp/mysite.nc --lon 123.5092 --lat 44.5933 --json 1`
/// 实测跑出来的形状一致，已核实）。
const SAMPLE: &str = r#"{
  "path": "/tmp/mysite.nc",
  "texture": 7,
  "texture_name": "loam",
  "bvic": 0.18,
  "sand_silt_clay": [0.0, 0.0, 0.0],
  "landtype": null,
  "from_site": [],
  "from_raster": [],
  "from_default": [
    "soil_s_v_alb", "soil_d_v_alb", "soil_s_n_alb", "soil_d_n_alb",
    "elevation", "lakedepth", "elvstd", "sloperatio",
    "soil_vf_clay", "soil_wf_clay", "soil_wf_om", "soil_texture"
  ],
  "from_lookup": [],
  "needs_external": ["IGBP_classification", "LAI_year", "LAI_monthly", "SAI_monthly"],
  "site_kind": "natural",
  "mode": "igbp",
  "readiness": "blocked",
  "self_contained": false
}"#;

#[test]
fn parses_the_documented_json_shape() {
    let r: SiteReport = serde_json::from_str(SAMPLE).expect("parses");
    assert_eq!(r.path, "/tmp/mysite.nc");
    assert_eq!(r.texture, 7);
    assert_eq!(r.texture_name, "loam");
    assert!(r.landtype.is_none(), "没给 --landtype 时该是 null");
    assert_eq!(r.from_default.len(), 12);
    assert!(r.from_site.is_empty());
    assert!(r.from_raster.is_empty());
    assert_eq!(r.site_kind, "natural");
    assert_eq!(r.mode, "igbp");
    assert_eq!(r.readiness, "blocked");
    assert!(!r.self_contained);
    assert!(r.needs_external.contains(&"LAI_year".to_string()));
}

#[test]
fn a_given_landtype_survives_the_round_trip() {
    let s = SAMPLE.replace("\"landtype\": null", "\"landtype\": 10");
    let r: SiteReport = serde_json::from_str(&s).expect("parses");
    assert_eq!(r.landtype, Some(10));
}

#[test]
fn build_site_new_args_omits_landtype_and_rawdata_when_not_given() {
    // **地类不给就不该出现 `--landtype`。** 这不是省事——`colm-cli` 那边
    // 对「没给」与「给了某个地类」是两条不同的路径（`site::skeleton` 的
    // 文档），拼一个空字符串或猜一个数字都会把用户没说的话说死。
    let args = build_site_new_args("out.nc", 123.5092, 44.5933, None, None, "igbp", false);
    assert_eq!(
        args,
        vec![
            "site-new", "--out", "out.nc", "--lon", "123.5092", "--lat", "44.5933", "--mode",
            "igbp", "--json", "1",
        ]
    );
    assert!(!args.iter().any(|a| a == "--landtype"));
    assert!(!args.iter().any(|a| a == "--rawdata"));
    assert!(!args.iter().any(|a| a == "--crop"));
}

#[test]
fn build_site_new_args_includes_landtype_and_rawdata_when_given() {
    let args = build_site_new_args(
        "out.nc",
        123.5092,
        44.5933,
        Some(12),
        Some("/data/raw"),
        "pft",
        true,
    );
    let i = args
        .iter()
        .position(|a| a == "--landtype")
        .expect("给了地类就该有 --landtype");
    assert_eq!(args[i + 1], "12");
    let j = args
        .iter()
        .position(|a| a == "--rawdata")
        .expect("给了 rawdata 就该有 --rawdata");
    assert_eq!(args[j + 1], "/data/raw");
    let k = args.iter().position(|a| a == "--mode").unwrap();
    assert_eq!(args[k + 1], "pft");
    let c = args.iter().position(|a| a == "--crop").unwrap();
    assert_eq!(args[c + 1], "1");
}

#[test]
fn build_site_new_args_accepts_negative_coordinates() {
    // `colm-cli` 的 `Opts::parse` 只看当前 token 是不是以 `--` 开头来分辨
    // flag，值本身以 `-` 开头也照收——这里只守住我们这边拼出来的参数
    // 长什么样；负经纬度真能被 colm-cli 解析对是它自己的测试的事
    // （已用 `./target/debug/colm-cli site-new --lon -70.5 --lat -33.2`
    // 实测核实过一次）。
    let args = build_site_new_args("out.nc", -70.5, -33.2, None, None, "igbp", false);
    assert!(args.contains(&"-70.5".to_string()));
    assert!(args.contains(&"-33.2".to_string()));
}

#[test]
fn prepared_site_and_forcing_are_installed_together() {
    let dir = std::env::temp_dir().join(format!("colm-prepared-pair-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let site_stage = dir.join(".site.stage");
    let forcing_stage = dir.join(".forcing.stage");
    let site_final = dir.join("A_site.nc");
    let forcing_final = dir.join("A_Met.nc");
    std::fs::write(&site_stage, b"new site").unwrap();
    std::fs::write(&forcing_stage, b"new forcing").unwrap();
    std::fs::write(&site_final, b"old site").unwrap();
    std::fs::write(&forcing_final, b"old forcing").unwrap();

    install_pair([&site_stage, &forcing_stage], [&site_final, &forcing_final]).unwrap();

    assert_eq!(std::fs::read(&site_final).unwrap(), b"new site");
    assert_eq!(std::fs::read(&forcing_final).unwrap(), b"new forcing");
    assert!(!site_stage.exists());
    assert!(!forcing_stage.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn prepared_pair_checks_both_inputs_before_touching_old_outputs() {
    let dir =
        std::env::temp_dir().join(format!("colm-prepared-pair-missing-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let site_stage = dir.join(".site.stage");
    let forcing_stage = dir.join(".forcing.stage");
    let site_final = dir.join("A_site.nc");
    let forcing_final = dir.join("A_Met.nc");
    std::fs::write(&site_stage, b"new site").unwrap();
    std::fs::write(&site_final, b"old site").unwrap();
    std::fs::write(&forcing_final, b"old forcing").unwrap();

    assert!(install_pair([&site_stage, &forcing_stage], [&site_final, &forcing_final],).is_err());

    assert_eq!(std::fs::read(&site_final).unwrap(), b"old site");
    assert_eq!(std::fs::read(&forcing_final).unwrap(), b"old forcing");
    assert!(site_stage.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn prepared_pair_rejects_symlinks_before_installing() {
    use std::os::unix::fs::symlink;

    let dir =
        std::env::temp_dir().join(format!("colm-prepared-pair-symlink-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let outside = dir.join("outside.nc");
    let site_stage = dir.join(".site.stage");
    let forcing_stage = dir.join(".forcing.stage");
    let site_final = dir.join("A_site.nc");
    let forcing_final = dir.join("A_Met.nc");
    std::fs::write(&outside, b"outside").unwrap();
    symlink(&outside, &site_stage).unwrap();
    std::fs::write(&forcing_stage, b"new forcing").unwrap();
    std::fs::write(&site_final, b"old site").unwrap();
    std::fs::write(&forcing_final, b"old forcing").unwrap();

    let err =
        install_pair([&site_stage, &forcing_stage], [&site_final, &forcing_final]).unwrap_err();
    assert!(err.contains("符号链接") || err.contains("symlink"), "{err}");
    assert_eq!(std::fs::read(&site_final).unwrap(), b"old site");
    assert_eq!(std::fs::read(&forcing_final).unwrap(), b"old forcing");
    assert_eq!(std::fs::read(&outside).unwrap(), b"outside");
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn prepared_pair_rejects_symlink_outputs_before_installing() {
    use std::os::unix::fs::symlink;

    let dir = std::env::temp_dir().join(format!(
        "colm-prepared-pair-final-symlink-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let outside = dir.join("outside.nc");
    let site_stage = dir.join(".site.stage");
    let forcing_stage = dir.join(".forcing.stage");
    let site_final = dir.join("A_site.nc");
    let forcing_final = dir.join("A_Met.nc");
    std::fs::write(&site_stage, b"new site").unwrap();
    std::fs::write(&forcing_stage, b"new forcing").unwrap();
    std::fs::write(&outside, b"outside").unwrap();
    symlink(&outside, &site_final).unwrap();
    std::fs::write(&forcing_final, b"old forcing").unwrap();

    let err =
        install_pair([&site_stage, &forcing_stage], [&site_final, &forcing_final]).unwrap_err();
    assert!(err.contains("符号链接") || err.contains("symlink"), "{err}");
    assert_eq!(std::fs::read(&outside).unwrap(), b"outside");
    assert_eq!(std::fs::read(&forcing_final).unwrap(), b"old forcing");
    assert!(site_stage.exists());
    assert!(forcing_stage.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pft_site_path_resolves_the_case_relative_site_file() {
    let dir = std::env::temp_dir().join(format!("colm-pft-case-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("input")).unwrap();
    std::fs::write(
        dir.join("case.nml"),
        "&nl_colm\n DEF_USE_LCT=.false.\n DEF_USE_PFT=.true.\n DEF_USE_PC=.false.\n SITE_landtype=12\n SITE_fsitedata='input/site.nc'\n/\n",
    )
    .unwrap();
    assert_eq!(
        pft_site_input(&dir).unwrap(),
        (dir.join("input/site.nc"), Some(12))
    );
}

/// **这条才是两边结构体不脱钩的保证。** `colm-cli` 在另一个 workspace，
/// 两个 crate 不互相依赖；`SiteReport` 与 `cmd_site_new` 拼的那份 JSON
/// 各写各的。哪天那边改了字段名，只有拿真输出跑一遍才发现得了。
///
/// 没有 `colm-cli` 的构建产物就跳过——与本仓库其余需要外部制品的测试
/// 一致（照 `sites_tests.rs:40` 的判据）。这条不需要任何数据集，只需要
/// `colm-cli` 本身，所以判据是二进制在不在，不是环境变量。
#[test]
fn it_parses_what_the_real_cli_prints() {
    let cli = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/colm-cli");
    if !cli.is_file() {
        return;
    }
    let dir = std::env::temp_dir().join(format!("colm-sitedata-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let out = dir.join("site.nc");

    let args = build_site_new_args(
        &out.display().to_string(),
        123.5092,
        44.5933,
        None,
        None,
        "igbp",
        false,
    );
    let json = match crate::sidecar::capture(&args) {
        Ok(j) => j,
        Err(e) => panic!("colm-cli site-new 跑不起来：{e}"),
    };
    let report: SiteReport =
        serde_json::from_str(&json).expect("真 CLI 的输出必须能解析成 SiteReport");
    assert_eq!(
        report.from_default.len(),
        12,
        "只给经纬度、不给 rawdata：12 个必需字段该全部落到标称假设"
    );
    assert!(report.landtype.is_none(), "没给 --landtype 就该是 null");
    assert!(report.from_site.is_empty());
    assert!(report.from_raster.is_empty());
    assert_eq!(report.site_kind, "natural");
    assert_eq!(report.mode, "igbp");
    assert_eq!(report.readiness, "blocked");
    assert!(!report.self_contained);
    assert!(report
        .needs_external
        .contains(&"soil_vf_quartz_mineral".to_string()));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn rawdata_must_be_an_existing_absolute_directory() {
    let missing = std::env::temp_dir().join("colm-missing-rawdata-for-site");
    let text = missing.display().to_string();
    assert!(super::validate_rawdata_dir(Some(&text)).is_err());
    assert!(super::validate_rawdata_dir(Some("relative/rawdata")).is_err());
    assert!(super::validate_rawdata_dir(None).is_ok());
    assert!(super::validate_rawdata_dir(Some("   ")).is_ok());
    let dir = std::env::temp_dir().join(format!(
        "colm-rawdata-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    assert!(super::validate_rawdata_dir(Some(&dir.display().to_string())).is_ok());
    let _ = std::fs::remove_dir_all(&dir);
}

// These tests exercise the same session-scoped native folder grant.
static INSTALL_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn installing_a_prepared_file_copies_into_place_and_refuses_unconfirmed_overwrite() {
    let _lock = INSTALL_LOCK.lock().unwrap();
    let dir = std::env::temp_dir().join(format!(
        "colm-install-file-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let source = dir.join("staged_site.nc");
    std::fs::write(&source, b"site-data").unwrap();
    let destination = dir.join("root").join("Sitedata").join("CN-Cng_site.nc");
    let root = dir.join("root");
    std::fs::create_dir(&root).unwrap();
    super::select_dataset_root(root.to_str());
    let install = |target: &Path| {
        super::install_prepared_file(
            source.display().to_string(),
            target.display().to_string(),
            Some(true),
        )
    };
    assert!(install(&destination).is_err(), "unregistered source");
    super::remember_prepared_file(source.to_str().unwrap(), true).unwrap();
    assert!(
        install(&dir.join("Sitedata/A_site.nc")).is_err(),
        "wrong root"
    );
    assert!(
        install(&root.join("Forcing/A_Met.nc")).is_err(),
        "wrong kind"
    );
    assert!(
        install(&root.join("Sitedata/A.txt")).is_err(),
        "wrong suffix"
    );
    super::select_dataset_root(None);
    assert!(install(&destination).is_err(), "cancelled folder selection");
    super::select_dataset_root(root.to_str());
    assert!(!root.join("Sitedata").exists());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&dir, root.join("Sitedata")).unwrap();
        assert!(install(&destination).is_err());
        std::fs::remove_file(root.join("Sitedata")).unwrap();
    }
    super::install_prepared_file(
        source.display().to_string(),
        destination.display().to_string(),
        None,
    )
    .unwrap();
    assert_eq!(std::fs::read(&destination).unwrap(), b"site-data");
    assert!(
        destination.parent().unwrap().is_dir(),
        "parent folders are created"
    );

    let alias = root.join("Sitedata/../Sitedata/CN-Cng_site.nc");
    assert!(super::authorized_destination(&destination, true, &alias)
        .unwrap_err()
        .contains("Cannot replace the source file"));

    // 未确认覆盖：拒绝且保留旧文件。
    std::fs::write(&source, b"new-data").unwrap();
    assert!(install(&destination).is_err(), "changed source");
    super::remember_prepared_file(source.to_str().unwrap(), true).unwrap();
    let error = super::install_prepared_file(
        source.display().to_string(),
        destination.display().to_string(),
        None,
    )
    .unwrap_err();
    assert!(error.contains("目标文件已存在"), "{error}");
    assert_eq!(std::fs::read(&destination).unwrap(), b"site-data");

    // 显式确认后替换。
    super::install_prepared_file(
        source.display().to_string(),
        destination.display().to_string(),
        Some(true),
    )
    .unwrap();
    assert_eq!(std::fs::read(&destination).unwrap(), b"new-data");
    // 目标目录里不留临时文件。
    assert!(!std::fs::read_dir(destination.parent().unwrap())
        .unwrap()
        .any(|entry| entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .contains("colm-install")));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn unsupported_hard_links_never_replace_a_competing_prepared_file() {
    let _lock = INSTALL_LOCK.lock().unwrap();
    let dir = std::env::temp_dir().join(format!(
        "colm-install-race-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let source = dir.join("source.nc");
    let destination = dir.join("Forcing/target_Met.nc");
    std::fs::write(&source, b"new-data").unwrap();
    super::select_dataset_root(dir.to_str());
    super::remember_prepared_file(source.to_str().unwrap(), false).unwrap();
    let error = super::install_prepared_file_with_link(
        source.display().to_string(),
        destination.display().to_string(),
        None,
        |_, destination| {
            // 模拟复制结束后另一进程创建目标，随后卷拒绝硬链接。
            std::fs::write(destination, b"competing-data")?;
            Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "hard links unsupported",
            ))
        },
    )
    .unwrap_err();
    assert!(error.contains("未覆盖目标文件"), "{error}");
    assert_eq!(std::fs::read(&destination).unwrap(), b"competing-data");
    assert_eq!(std::fs::read(&source).unwrap(), b"new-data");
    assert_eq!(std::fs::read_dir(dir.join("Forcing")).unwrap().count(), 1);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn station_publication_rejects_unsafe_names_and_never_overwrites_source() {
    let root = std::env::temp_dir().join(format!("colm-publish-station-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let source = root.join("Forcing/A_Met.nc");
    for id in ["", "../a", "a/b", "a\\b", " A", "a:stream", ".hidden"] {
        assert!(
            station_destination(&root, id, false, std::slice::from_ref(&source), true).is_err()
        );
    }
    assert!(!root.exists());
    assert_eq!(
        station_destination(&root, "A", false, std::slice::from_ref(&source), false).unwrap(),
        source
    );
    std::fs::write(&source, b"input").unwrap();
    let canonical = source.canonicalize().unwrap();
    #[cfg(unix)]
    {
        let alias = root.join("alias.nc");
        std::fs::hard_link(&source, &alias).unwrap();
        assert!(station_destination(&root, "A", false, &[alias], true)
            .unwrap_err()
            .contains("输入文件"));
    }
    assert!(station_destination(
        &root,
        "A",
        false,
        &[root.join("normalized.nc"), canonical],
        true
    )
    .unwrap_err()
    .contains("输入文件"));
    assert!(
        station_destination(&root, "A", false, &[root.join("another.nc")], false)
            .unwrap_err()
            .starts_with(crate::forcing::EXISTING_PRODUCT)
    );
    assert_eq!(std::fs::read(&source).unwrap(), b"input");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn station_stop_between_children_keeps_old_outputs_and_allows_the_next_publication() {
    let _serial = crate::sidecar::CHILD_PROCESS_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let root = std::env::temp_dir().join(format!("colm-station-stop-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let staged = root.join(".new.nc");
    let target = root.join("old.nc");
    std::fs::write(&staged, b"new").unwrap();
    std::fs::write(&target, b"old").unwrap();
    let task = PreparationToken::new();
    tauri::async_runtime::block_on(crate::sidecar::cancel_preparation()).unwrap();
    assert!(task.check().is_err());
    let error = install_staged([&staged], [&target], true, task).unwrap_err();
    assert!(error.contains("已停止"), "{error}");
    assert_eq!(std::fs::read(&target).unwrap(), b"old");
    assert_eq!(std::fs::read(&staged).unwrap(), b"new");
    install_staged([&staged], [&target], true, PreparationToken::new()).unwrap();
    assert_eq!(std::fs::read(&target).unwrap(), b"new");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn station_pair_does_not_clobber_a_writer_between_preflight_and_install() {
    let root = std::env::temp_dir().join(format!("colm-station-race-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let input = root.join("source.nc");
    let site = station_destination(&root, "B", true, std::slice::from_ref(&input), false).unwrap();
    let met = station_destination(&root, "B", false, std::slice::from_ref(&input), false).unwrap();
    let staged_site = site.with_file_name(".site");
    let staged_met = met.with_file_name(".met");
    std::fs::write(&staged_site, b"new site").unwrap();
    std::fs::write(&staged_met, b"new met").unwrap();
    std::fs::write(&met, b"competing writer").unwrap();
    let result = install_staged(
        [&staged_site, &staged_met],
        [&site, &met],
        false,
        PreparationToken::new(),
    )
    .unwrap_err();
    assert!(
        result.starts_with(crate::forcing::EXISTING_PRODUCT),
        "{result}"
    );
    assert!(!site.exists());
    assert_eq!(std::fs::read(&met).unwrap(), b"competing writer");
    std::fs::remove_file(&met).unwrap();
    install_staged(
        [&staged_site, &staged_met],
        [&site, &met],
        false,
        PreparationToken::new(),
    )
    .unwrap();
    assert_eq!(std::fs::read(&site).unwrap(), b"new site");
    assert_eq!(std::fs::read(&met).unwrap(), b"new met");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn station_publication_requires_verified_cadence_heights_and_slots() {
    let slots: Vec<_> = (1..=8).map(|index| serde_json::json!({
        "index": index, "meaning": "", "optional": index == 5, "guessed": (index != 5).then_some("field"),
        "units": "unit", "wants": "unit"
    })).collect();
    let mut probe: crate::forcing::Probe = serde_json::from_value(serde_json::json!({
        "variables": [], "slots": slots, "steps": 2, "step_uniform": true, "step_seconds": 1800,
        "time_units": "seconds", "time_first": 0, "time_last": 1800,
        "height_v": 10, "height_t": 2, "height_q": 2
    }))
    .unwrap();
    verify_station_forcing(&probe).unwrap();
    probe.step_uniform = false;
    assert!(verify_station_forcing(&probe).is_err());
    probe.step_uniform = true;
    probe.height_q = None;
    assert!(verify_station_forcing(&probe).is_err());
    probe.height_q = Some(2.);
    probe.slots[0].units = Some("different".into());
    assert!(verify_station_forcing(&probe).is_err());
    probe.slots[0].guessed = None;
    assert!(verify_station_forcing(&probe).is_err());
}

#[test]
fn real_cli_publishes_a_station_from_a_table_with_a_short_gap() {
    let _serial = crate::sidecar::CHILD_PROCESS_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    use crate::forcing::{convert_forcing_table, probe_forcing_gaps, GapOptions, SlotChoice};

    let cli = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/colm-cli");
    if !cli.is_file() {
        return;
    }
    let dir = std::env::temp_dir().join(format!("colm-publish-flow-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let table = dir.join("observations.txt");
    let observations = "site,time,Tair,Qair,Psurf,Precip,Wind,SWdown,LWdown\n\
        A,2020-01-01 00:00:00,280,.005,100000,0,2,0,300\n\
        A,2020-01-01 01:00:00,,.005,100010,0,2,0,301\n\
        A,2020-01-01 02:00:00,282,.005,100020,0,2,0,302\n";
    std::fs::write(&table, observations).unwrap();

    tauri::async_runtime::block_on(async {
        let slots = [
            (1, "Tair", "K"),
            (2, "Qair", "kg/kg"),
            (3, "Psurf", "Pa"),
            (4, "Precip", "mm/hr"),
            (6, "Wind", "m/s"),
            (7, "SWdown", "W/m2"),
            (8, "LWdown", "W/m2"),
        ]
        .into_iter()
        .map(|(index, name, units)| SlotChoice {
            index,
            name: name.into(),
            units: units.into(),
            also_add: vec![],
        })
        .collect();
        let imported = convert_forcing_table(
            table.display().to_string(),
            Some(dir.join("scratch").display().to_string()),
            slots,
            serde_json::from_value(serde_json::json!({
                "time_column": "time", "site_column": "site", "step_seconds": 3600,
                "latitude": 50., "longitude": 10., "utc_offset": 0., "heights": [10., 2., 2.]
            }))
            .unwrap(),
            None,
        )
        .await
        .unwrap();
        assert_eq!(imported.len(), 1);
        let source = &imported[0].staged_path;
        let gap = GapOptions {
            adaptive: true,
            rain_reference: None,
            external_slots: vec![],
            short_gap: 2,
            utc_offset: Some(0.),
            latitude: Some(50.),
            longitude: Some(10.),
            era5: None,
            min_overlap: 24,
        };
        // The normalized NetCDF carries its own column names and canonical units.
        let probe = |path: &str| probe_forcing_gaps(path.to_owned(), vec![], gap.clone());
        let before = probe(source).await.unwrap();
        assert_eq!(before.missing, 1);
        let restaged = crate::forcing::stage_station_forcing(source.clone(), vec![], None, None)
            .await
            .unwrap();
        assert_eq!(probe(&restaged).await.unwrap().missing, 1);
        assert_eq!(
            before
                .variables
                .iter()
                .find(|v| v.slot == 1)
                .unwrap()
                .short_missing,
            1
        );
        let publish = |era5: Option<String>, overwrite: bool| {
            publish_station(
                dir.display().to_string(),
                "A".into(),
                restaged.clone(),
                StationPublishOptions {
                    original_path: Some(table.display().to_string()),
                    slots: vec![],
                    gap: GapOptions {
                        era5,
                        ..gap.clone()
                    },
                    mode: "igbp".into(),
                    crop: false,
                    rawdata: None,
                    landtype: Some(10),
                    create_site: true,
                    overwrite,
                },
            )
        };
        let result = publish(None, false).await.unwrap();
        let site = dir.join("Sitedata/A_site.nc");
        let met = dir.join("Forcing/A_Met.nc");
        assert_eq!(result["site"]["path"].as_str(), site.to_str());
        assert_eq!(result["met"].as_str(), met.to_str());
        assert_eq!(result["report"]["unresolved"], 0);
        assert_eq!(
            result["report"]["variables"][0]["methods"][0]["method"],
            "linear"
        );
        assert_eq!(probe(met.to_str().unwrap()).await.unwrap().missing, 0);
        assert_eq!(probe(source).await.unwrap().missing, 1);
        // The CLI resolves point-cache inputs that were unknown at the first overwrite check.
        assert!(before.era5_inputs.is_empty());
        let mut payload = serde_json::to_value(&before).unwrap();
        payload["era5_inputs"] = serde_json::json!([met.canonicalize().unwrap()]);
        let resolved: crate::forcing::GapReport = serde_json::from_value(payload).unwrap();
        assert!(protect_station_inputs(&met, &resolved.era5_inputs).is_err());
        assert!(protect_station_inputs(&site, &resolved.era5_inputs).is_ok());
        assert!(serde_json::to_value(&resolved)
            .unwrap()
            .get("era5_inputs")
            .is_none());
        let previous = [std::fs::read(&site).unwrap(), std::fs::read(&met).unwrap()];
        assert!(previous.iter().all(|bytes| !bytes.is_empty()));
        assert!(publish(None, false)
            .await
            .unwrap_err()
            .starts_with(crate::forcing::EXISTING_PRODUCT));
        for reference in [&met, &site] {
            let error = publish(Some(reference.display().to_string()), true)
                .await
                .unwrap_err();
            assert!(error.contains("输入文件"), "{error}");
        }
        assert_eq!(
            previous,
            [std::fs::read(&site).unwrap(), std::fs::read(&met).unwrap()]
        );
        assert_eq!(std::fs::read_to_string(&table).unwrap(), observations);
    });
    std::fs::remove_dir_all(dir).unwrap();
}
