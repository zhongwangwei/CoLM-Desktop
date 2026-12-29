use super::*;

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("colm-gui-project-{name}"));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).expect("mkdir");
    d
}

fn make_case(root: &Path, dir: &str, name: &str) -> PathBuf {
    let d = root.join(dir);
    std::fs::create_dir_all(&d).expect("mkdir");
    std::fs::write(
        d.join("case.nml"),
        format!("&nl_colm\n   DEF_CASE_NAME = '{name}'\n/\n"),
    )
    .expect("write");
    d
}

#[test]
fn a_directory_with_a_case_nml_is_a_case() {
    let root = tmp("basic");
    make_case(&root, "one", "CN-Cng");
    make_case(&root, "two", "AT-Neu");
    // 没有 case.nml 的目录不算
    std::fs::create_dir_all(root.join("not-a-case")).expect("mkdir");

    let cases = list_cases(root.to_string_lossy().into_owned()).expect("lists");
    assert_eq!(cases.len(), 2);
    // 按算例名排序，不是按目录名 —— 界面上用户看到的是算例名
    assert_eq!(cases[0].name, "AT-Neu");
    assert_eq!(cases[1].name, "CN-Cng");
}

#[test]
fn the_name_comes_from_the_namelist_not_the_directory() {
    // 目录叫 whatever，算例叫 CN-Cng。产物路径由后者决定，
    // 所以界面必须显示后者，否则用户在磁盘上找不到自己的东西。
    let root = tmp("naming");
    make_case(&root, "whatever", "CN-Cng");
    let cases = list_cases(root.to_string_lossy().into_owned()).expect("lists");
    assert_eq!(cases[0].name, "CN-Cng");
    assert!(cases[0].dir.ends_with("whatever"));
}

#[test]
fn a_case_without_a_history_file_is_marked_as_not_run() {
    let root = tmp("unrun");
    let d = make_case(&root, "one", "CN-Cng");
    let cases = list_cases(root.to_string_lossy().into_owned()).expect("lists");
    assert!(!cases[0].has_history);

    // 放一个 history 进去就算跑过
    let h = d.join("out/CN-Cng/history");
    std::fs::create_dir_all(&h).expect("mkdir");
    std::fs::write(h.join("CN-Cng_hist_2008-01.nc"), b"not really netcdf").expect("write");
    let cases = list_cases(root.to_string_lossy().into_owned()).expect("lists");
    assert!(cases[0].has_history);

    mark_results_stale(vec![d.to_string_lossy().into_owned()]).unwrap();
    let cases = list_cases(root.to_string_lossy().into_owned()).expect("lists");
    assert!(
        !cases[0].has_history,
        "stale history must stay hidden after a rescan"
    );
    colm_case::clear_results_stale(&d).unwrap();
    let cases = list_cases(root.to_string_lossy().into_owned()).expect("lists");
    assert!(cases[0].has_history);
}

#[test]
fn history_lookup_honors_custom_output_roots_and_stale_markers() {
    let root = tmp("custom-output-history");
    for (folder, output) in [
        ("relative", "../relative-results".to_string()),
        (
            "absolute",
            root.join("absolute-results").to_string_lossy().into_owned(),
        ),
    ] {
        let case = make_case(&root, folder, "site");
        std::fs::write(
            case.join("case.nml"),
            format!("&nl_colm\n DEF_CASE_NAME='site'\n DEF_dir_output='{output}'\n/\n"),
        )
        .unwrap();
        let history = case.join(&output).join("site/history");
        std::fs::create_dir_all(&history).unwrap();
        std::fs::write(history.join("site_hist_2003-01.nc"), b"fixture").unwrap();
        assert!(history_of(&case, "site").is_some(), "{output}");
        assert!(
            list_cases(root.to_string_lossy().into_owned())
                .unwrap()
                .iter()
                .find(|entry| entry.dir == case.to_string_lossy())
                .unwrap()
                .has_history
        );
        mark_results_stale(vec![case.to_string_lossy().into_owned()]).unwrap();
        assert!(
            !list_cases(root.to_string_lossy().into_owned())
                .unwrap()
                .iter()
                .find(|entry| entry.dir == case.to_string_lossy())
                .unwrap()
                .has_history
        );
    }
}

#[test]
fn a_path_like_case_name_cannot_escape_history_lookup() {
    let root = tmp("escaped-history");
    make_case(&root, "case", "../escape");
    let outside = root.join("escape/history");
    std::fs::create_dir_all(&outside).expect("mkdir outside history");
    std::fs::write(outside.join("escape_hist_2008-01.nc"), b"not really netcdf").expect("write");

    let cases = list_cases(root.to_string_lossy().into_owned()).expect("lists");
    assert_eq!(cases[0].name, "case");
    assert!(
        !cases[0].has_history,
        "invalid DEF_CASE_NAME must not read ../escape/history"
    );
    assert!(validate_case_name("../escape").is_err());
}

#[test]
fn a_missing_directory_says_so_rather_than_returning_nothing() {
    // 返回空列表会被界面渲染成「这里没有算例」，而真相是路径写错了。
    let e = list_cases("/no/such/place/at/all".into()).unwrap_err();
    assert!(e.contains("/no/such/place"), "{e}");
}

#[test]
fn spatial_metadata_uses_real_mesh_paths_not_site_template_defaults() {
    let root = tmp("spatial-metadata");
    for (name, fields, expected) in [
        ("site", "SITE_fsrfdata = 'site.nc'\n DEF_domain%edgew = -180\n DEF_file_mesh = ''\n DEF_CatchmentMesh_data = ' NuLl '\n ! DEF_file_mesh = 'comment.nc'", false),
        ("template", "SITE_fsrfdata = 'site.nc'\n DEF_file_mesh = 'path/to/mesh/file'\n DEF_CatchmentMesh_data = 'path/to/catchment/data'", false),
        ("region", "DEF_file_mesh = 'mesh.nc'", true),
        ("catchment", "DEF_CatchmentMesh_data = 'catchment.nc'", true),
    ] {
        let case = make_case(&root, name, name);
        std::fs::write(case.join("case.nml"), format!("&nl_colm\n DEF_CASE_NAME = '{name}'\n {fields}\n/\n")).unwrap();
        assert_eq!(colm_case::is_spatial_case(&case.join("case.nml")).unwrap(), expected);
    }
    let entries = list_cases(root.to_string_lossy().into_owned()).unwrap();
    for entry in entries {
        assert_eq!(
            entry.spatial,
            matches!(entry.name.as_str(), "region" | "catchment"),
            "{}",
            entry.name
        );
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn an_opened_spatial_case_recovers_its_wizard_choices() {
    let text = "&nl_colm\n DEF_CASE_NAME = 'c8'\n DEF_domain%edgew = 96.25\n DEF_domain%edgee = 104.25\n \
                DEF_domain%edges = 37.75\n DEF_domain%edgen = 43.25\n DEF_file_mesh = '/w/mesh.nc'\n \
                DEF_GRIDBASED_lon_res = 0.25\n DEF_GRIDBASED_lat_res = 0.25\n DEF_USE_PFT = .true.\n \
                DEF_USE_GridRiverLakeFlow = .false.\n DEF_USE_BGC = .true.\n/\n";
    let stages = r#"{"colm":{"kernel":"preset=latlon;platform=Darwin-arm64;args=GRID LULC_IGBP;macros=GRIDBASED,GridRiverLakeFlow,LULC_IGBP"}}"#;
    let p = case_profile(text, true, Some(stages), None).expect("profile");
    assert_eq!(p.grid, Some("latlon"));
    assert_eq!(p.subgrid, "PFT");
    assert!(p.bgc && !p.river && !p.urban);
    assert_eq!(p.domain, Some([96.25, 104.25, 37.75, 43.25]));
    assert_eq!(p.resolution, Some([0.25, 0.25]));
    assert_eq!(p.kernel_preset.as_deref(), Some("latlon"));
}

#[test]
fn an_opened_case_brings_back_its_inputs() {
    let text =
        "&nl_colm\n DEF_CASE_NAME = 'spatial-case9'\n DEF_simulation_time%start_year = 2003\n \
                DEF_simulation_time%start_month = 3\n DEF_simulation_time%end_year = 2003\n \
                DEF_simulation_time%end_month = 4\n DEF_simulation_time%end_day = 2\n \
                DEF_simulation_time%end_sec = 86400\n DEF_simulation_time%timestep = 1800.\n \
                DEF_dir_rawdata = '/d/raw/'\n DEF_dir_runtime = '/d/run/'\n \
                DEF_forcing_namelist = '/c/forcing.nml'\n/\n";
    let p = case_profile(text, true, None, None).expect("profile");
    assert_eq!(
        p.inputs,
        CaseInputs {
            name: "spatial-case9".into(),
            rawdata: "/d/raw/".into(),
            runtime: "/d/run/".into(),
            forcing_namelist: "/c/forcing.nml".into(),
            start: "2003-03-01".into(),
            end: "2003-04-02".into(),
            timestep: 1800.0,
        }
    );
}

#[test]
fn an_opened_site_case_reads_usgs_and_methane_from_the_last_run() {
    let text =
        "&nl_colm\n DEF_CASE_NAME = 's'\n DEF_USE_METHANE = .true.\n DEF_METHANE_PARAM_FILE = 'ch4.nml'\n/\n";
    let stages = r#"{"mksrfdata":{"kernel":"preset=usgs;macros=SinglePoint,LULC_USGS"}}"#;
    let p = case_profile(text, false, Some(stages), None).expect("profile");
    assert_eq!((p.grid, p.subgrid), (None, "USGS"));
    assert!(p.methane && !p.river);
    assert_eq!(p.domain, None);
    let fresh = case_profile(text, false, None, None).expect("profile");
    assert_eq!((fresh.subgrid, fresh.kernel_preset), ("IGBP", None));
}

#[test]
fn classification_survives_pft_and_pc_runtime_structure() {
    let stages = r#"{"colm":{"kernel":"preset=usgs;macros=SinglePoint,LULC_USGS"}}"#;
    for structure in ["PFT", "PC"] {
        let text = format!("&nl_colm\n DEF_USE_{structure}=.true.\n/\n");
        let ran = case_profile(&text, false, Some(stages), Some("igbp")).unwrap();
        assert_eq!(ran.subgrid, structure);
        assert_eq!(ran.classification, "IGBP");
        assert_eq!(ran.classification_source, "creation");
        let created = case_profile(&text, false, None, Some("usgs")).unwrap();
        assert_eq!(created.classification, "USGS");
        assert_eq!(created.classification_source, "creation");
    }
    let legacy = case_profile("&nl_colm\n/\n", false, None, None).unwrap();
    assert_eq!(legacy.classification_source, "legacy-default");
}

#[test]
fn selected_case_scheme_takes_precedence_over_prior_kernel_classification() {
    let stages = r#"{"colm":{"kernel":"preset=usgs;macros=SinglePoint,LULC_USGS"}}"#;
    for scheme in ["IGBP", "USGS", "PFT", "PC"] {
        let text = format!(
            "&nl_colm\n DEF_SUBGRID_SCHEME='{scheme}'\n DEF_USE_LCT=.{}.\n DEF_USE_PFT=.{}.\n DEF_USE_PC=.{}.\n/\n",
            matches!(scheme, "IGBP" | "USGS"), scheme == "PFT", scheme == "PC",
        );
        let profile = case_profile(&text, false, Some(stages), Some("usgs")).unwrap();
        assert_eq!(profile.subgrid, scheme);
        assert_eq!(
            profile.classification,
            if scheme == "IGBP" { "IGBP" } else { "USGS" }
        );
        assert_eq!(
            profile.classification_source,
            if matches!(scheme, "IGBP" | "USGS") {
                "case"
            } else {
                "creation"
            }
        );
        assert_eq!(profile.kernel_preset.as_deref(), Some("usgs"));
    }
}

#[test]
fn opening_a_directory_without_case_nml_is_refused() {
    let root = tmp("open-none");
    assert!(open_case_blocking(root.to_string_lossy().into_owned()).is_err());
    let dir = make_case(&root, "c", "CN-Cng");
    let opened = open_case_blocking(dir.to_string_lossy().into_owned()).expect("opens");
    assert_eq!(opened.entry.name, "CN-Cng");
    assert_eq!(Path::new(&opened.root), root.as_path());
}

#[test]
fn a_never_run_case_recovers_usgs_and_crop_from_creation() {
    let text = "&nl_colm\n DEF_CASE_NAME = 's'\n DEF_USE_BGC = .true.\n DEF_USE_PFT = .true.\n \
                DEF_TUNING_CROP_PLANTING_DAY = 120\n/\n";
    let p = case_profile(text, false, None, Some("pft")).expect("profile");
    assert!(p.crop, "the planting-day field marks a crop case");
    let lct = "&nl_colm\n DEF_CASE_NAME = 'u'\n DEF_USE_LCT = .true.\n/\n";
    assert_eq!(
        case_profile(lct, false, None, Some("usgs"))
            .unwrap()
            .subgrid,
        "USGS"
    );
    assert_eq!(
        case_profile(lct, false, None, Some("urban-usgs"))
            .unwrap()
            .subgrid,
        "USGS"
    );
    assert_eq!(
        case_profile(lct, false, None, Some("igbp"))
            .unwrap()
            .subgrid,
        "IGBP"
    );
    // 算例分类选择优先于上次内核；内核仍提供作物能力。
    let stages = r#"{"colm":{"kernel":"preset=crop;macros=SinglePoint,LULC_IGBP,CROP"}}"#;
    let ran = case_profile(lct, false, Some(stages), Some("usgs")).unwrap();
    assert_eq!(ran.subgrid, "USGS");
    assert!(ran.crop);
}

#[test]
fn the_creation_record_round_trips() {
    let root = tmp("mode-record");
    let dir = make_case(&root, "c", "CN-Cng");
    let record = CaseRecord {
        mode: Some("usgs".into()),
        domain: Some("watershed".into()),
        shapefile: Some("/d/basin.shp".into()),
        engine: None,
        ..Default::default()
    };
    record_case(&dir.to_string_lossy(), &record).unwrap();
    assert_eq!(recorded_case(&dir), record);
    let opened = open_case_blocking(dir.to_string_lossy().into_owned()).expect("opens");
    assert_eq!(opened.profile.domain_kind.as_deref(), Some("watershed"));
    assert_eq!(opened.profile.shapefile.as_deref(), Some("/d/basin.shp"));
    assert_eq!(opened.profile.subgrid, "USGS");
}

#[test]
fn run_host_round_trips_and_local_selection_preserves_case_metadata() {
    let root = tmp("run-host-record");
    let dir = make_case(&root, "c", "CN-Cng");
    let dir_arg = dir.to_string_lossy().into_owned();
    assert_eq!(
        open_case_blocking(dir_arg.clone())
            .unwrap()
            .profile
            .run_host,
        None
    );
    let mut record = CaseRecord {
        mode: Some("usgs".into()),
        domain: Some("watershed".into()),
        shapefile: Some("/d/basin.shp".into()),
        engine: Some("rust".into()),
        site: Some("/d/site.nc".into()),
        obs_file: Some("/d/obs.nc".into()),
        ..Default::default()
    };
    record_case(&dir_arg, &record).unwrap();
    set_case_run_host(dir_arg.clone(), Some("7920l".into())).unwrap();
    record.run_host = Some("7920l".into());
    assert_eq!(recorded_case(&dir), record);
    assert_eq!(
        open_case_blocking(dir_arg.clone())
            .unwrap()
            .profile
            .run_host
            .as_deref(),
        Some("7920l")
    );
    for host in [Some(String::new()), None] {
        set_case_run_host(dir_arg.clone(), Some("7920l".into())).unwrap();
        set_case_run_host(dir_arg.clone(), host).unwrap();
        record.run_host = None;
        assert_eq!(recorded_case(&dir), record);
    }
}

#[test]
fn run_host_rejects_invalid_hosts_and_broken_metadata_without_writing() {
    let root = tmp("run-host-invalid");
    assert!(set_case_run_host(root.to_string_lossy().into_owned(), None).is_err());
    assert!(!root.join(PROFILE_FILE).exists());
    let dir = make_case(&root, "c", "CN-Cng");
    let dir_arg = dir.to_string_lossy().into_owned();
    for host in [" ", "host name", "host\nname", "host\0name", "-option"] {
        assert!(set_case_run_host(dir_arg.clone(), Some(host.into())).is_err());
        assert!(!dir.join(PROFILE_FILE).exists());
    }
    std::fs::write(dir.join(PROFILE_FILE), "{broken").unwrap();
    assert!(set_case_run_host(dir_arg.clone(), Some("7920l".into())).is_err());
    assert_eq!(
        std::fs::read_to_string(dir.join(PROFILE_FILE)).unwrap(),
        "{broken"
    );
    std::fs::remove_file(dir.join(PROFILE_FILE)).unwrap();
    set_case_run_host(dir_arg, Some("7920l".into())).unwrap();
    assert_eq!(recorded_case(&dir).run_host.as_deref(), Some("7920l"));
}

#[test]
fn creation_record_write_errors_are_returned_to_the_creation_transaction() {
    let root = tmp("record-write-error");
    let missing = root.join("missing");
    assert!(record_case(&missing.to_string_lossy(), &CaseRecord::default()).is_err());
    assert!(!missing.exists());
}

#[test]
fn opened_meshes_keep_their_files_and_no_implied_global_domain() {
    let text = "&nl_colm\n DEF_CASE_NAME = 'm'\n DEF_file_mesh = '/d/mesh.nc'\n/\n";
    let p = case_profile(text, true, None, None).expect("profile");
    assert_eq!(p.grid, Some("unstructured"));
    assert_eq!(p.mesh_file.as_deref(), Some("/d/mesh.nc"));
    assert_eq!(
        p.domain, None,
        "schema defaults are not an explicit global domain"
    );
    let catch = "&nl_colm\n DEF_CASE_NAME = 'c'\n DEF_CatchmentMesh_data = '/d/basins.nc'\n/\n";
    let p = case_profile(catch, true, None, None).expect("profile");
    assert_eq!(p.catchment_file.as_deref(), Some("/d/basins.nc"));
}

#[test]
fn default_observation_matches_site_and_forcing() {
    let root = tmp("default-obs");
    let dir = make_case(&root, "obs-case", "CN-Cng");
    let data_root = root.join("dataset");
    let forcing_dir = data_root.join("Forcing");
    let obs_dir = data_root.join("Observation");
    std::fs::create_dir_all(&forcing_dir).unwrap();
    std::fs::create_dir_all(&obs_dir).unwrap();
    let obs_file = obs_dir.join("CN-Cng_2008-2009_FLUXNET2015_Flux.nc");
    std::fs::write(&obs_file, b"netcdf").unwrap();

    let forcing_nml = format!(
        "&nl_colm_forcing\n DEF_dir_forcing = '{}'\n DEF_forcing%fprefix(1) = 'CN-Cng_2008-2009_FLUXNET2015_Met.nc'\n/\n",
        forcing_dir.display()
    );
    std::fs::write(dir.join("forcing.nml"), forcing_nml).unwrap();

    let opened = open_case_blocking(dir.to_string_lossy().into_owned()).expect("opens");
    assert_eq!(
        opened.profile.obs_file.as_deref(),
        Some(obs_file.to_str().unwrap())
    );
}

#[test]
fn server_case_cannot_change_its_owning_host() {
    let root = tmp("server-owned-host");
    let dir = make_case(&root, "site", "CN-Cng");
    let argument = dir.to_string_lossy().into_owned();
    let record = CaseRecord {
        run_host: Some("compute".into()),
        remote_directory: Some("/server/project/site".into()),
        ..Default::default()
    };
    record_case(&argument, &record).unwrap();
    let listed = list_cases(root.to_string_lossy().into_owned()).unwrap();
    assert_eq!(listed[0].run_host.as_deref(), Some("compute"));
    assert_eq!(
        listed[0].remote_directory.as_deref(),
        Some("/server/project/site")
    );
    let opened = open_case_blocking(argument.clone()).unwrap();
    assert_eq!(opened.entry.run_host, listed[0].run_host);
    assert_eq!(opened.entry.remote_directory, listed[0].remote_directory);
    for host in [None, Some("other".into())] {
        assert!(set_case_run_host(argument.clone(), host).is_err());
        assert_eq!(recorded_case(&dir), record);
    }
    set_case_run_host(argument.clone(), Some("compute".into())).unwrap();
    assert_eq!(
        open_case_blocking(argument)
            .unwrap()
            .profile
            .remote_directory
            .as_deref(),
        Some("/server/project/site")
    );
}

#[test]
fn a_project_reopens_as_the_form_it_was_created_with() {
    let root = tmp("wizard-seed");
    let dir = make_case(&root, "site", "CN-Cng");
    std::fs::write(
        dir.join("case.nml"),
        "&nl_colm\n DEF_CASE_NAME = 'CN-Cng'\n DEF_HIST_FREQ = 'HOURLY'\n DEF_dir_output = '/x/out/'\n DEF_simulation_time%spinup_year = 2009\n/\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("forcing.nml"),
        "&nl_colm_forcing\n DEF_dir_forcing = '/data/forcing/'\n DEF_forcing%fprefix(1) = 'CN-Cng_Met.nc'\n/\n",
    )
    .unwrap();
    record_case(
        &dir.to_string_lossy(),
        &CaseRecord {
            mode: Some("pc".into()),
            engine: Some("rust".into()),
            site: Some("/data/sites/CN-Cng_site.nc".into()),
            run_host: Some("compute".into()),
            remote_directory: Some("/server/work/333/CN-Cng".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let seed = project_wizard_seed_blocking(root.to_string_lossy().into_owned()).unwrap();
    let form = &seed.form;
    let get = |key: &str| form.get(key).map(String::as_str);
    assert_eq!(get("host"), Some("compute"));
    assert_eq!(get("engine"), Some("rust"));
    assert_eq!(get("kind"), Some("site"));
    assert_eq!(get("subgrid"), Some("IGBP"));
    assert_eq!(get("name"), Some("333"));
    assert_eq!(get("sitedir"), Some("/data/sites"));
    assert_eq!(get("forcingdir"), Some("/data/forcing/"));
    // A server project keeps its local cache out of the form: the wizard picks the cache itself.
    assert_eq!(get("root"), None);
    // Each site comes back as a draft, and paths or per-site times never leak into the options.
    assert_eq!(seed.drafts.len(), 1);
    assert_eq!(seed.drafts[0].site, "/data/sites/CN-Cng_site.nc");
    assert_eq!(seed.drafts[0].name, "CN-Cng");
    // The site card needs no rescan: forcing file and period come from the case itself.
    assert_eq!(seed.sites.len(), 1);
    assert_eq!(
        seed.sites[0].met_file.as_deref(),
        Some("/data/forcing/CN-Cng_Met.nc")
    );
    assert_eq!(seed.sites[0].start, seed.drafts[0].start);
    assert_eq!(seed.sites[0].end, seed.drafts[0].end);
    assert!(seed
        .case_values
        .keys()
        .all(|name| !name.contains("dir_") && !name.contains("spinup_")));
    assert_eq!(
        seed.case_values.get("DEF_HIST_FREQ").map(String::as_str),
        Some("HOURLY")
    );
}

#[test]
fn shell_open_receives_plain_windows_paths() {
    assert_eq!(
        super::plain_windows_path(r"\\?\C:\Users\me\out.nc"),
        r"C:\Users\me\out.nc"
    );
    assert_eq!(
        super::plain_windows_path(r"\\?\UNC\server\share\out.nc"),
        r"\\server\share\out.nc"
    );
    assert_eq!(
        super::plain_windows_path("/Users/me/out.nc"),
        "/Users/me/out.nc"
    );
}

// 服务器项目：观测按 Sitedata/../Observation 的约定在服务器上推路径，不要求本机有这个文件。
#[test]
fn server_projects_take_the_observation_beside_their_server_sitedata() {
    let record = CaseRecord {
        site: Some(
            "/media/zhwei/data02/zhwei/training2026/PLUMBER2s/Sitedata/US-MMS_1999-2014_FLUXNET2015_site.nc"
                .into(),
        ),
        run_host: Some("7920mp".into()),
        remote_directory: Some("/media/zhwei/data02/zhwei/colm-desktop/ttt/US-MMS".into()),
        ..Default::default()
    };
    assert_eq!(
        case_default_observation(std::path::Path::new("/nonexistent"), &record).as_deref(),
        Some(
            "/media/zhwei/data02/zhwei/training2026/PLUMBER2s/Observation/US-MMS_1999-2014_FLUXNET2015_Flux.nc"
        )
    );
    // 用户自己指定过的观测优先。
    let chosen = CaseRecord {
        obs_file: Some("/data/obs/custom.nc".into()),
        ..record.clone()
    };
    assert_eq!(
        case_default_observation(std::path::Path::new("/nonexistent"), &chosen).as_deref(),
        Some("/data/obs/custom.nc")
    );
    // 认不出命名约定就不猜。
    let unknown = CaseRecord {
        site: Some("/data/sites/odd-name.nc".into()),
        ..record
    };
    assert_eq!(
        case_default_observation(std::path::Path::new("/nonexistent"), &unknown),
        None
    );
}

#[test]
fn open_case_keeps_unavailable_forcing_repairable_without_validating_it() {
    let root = tmp("forcing-repairable-open");
    for (name, header, remote) in [
        ("missing", "missing.nml", false),
        ("malformed", "forcing.nml", false),
        ("remote-shared", "/server/shared/forcing.nml", true),
    ] {
        let dir = make_case(&root, name, name);
        let text = format!(
            "&nl_colm\n DEF_CASE_NAME='{name}'\n DEF_GRIDBASED_lon_res=1.0\n DEF_GRIDBASED_lat_res=1.0\n DEF_USE_PFT=.true.\n DEF_forcing_namelist='{header}'\n/\n"
        );
        std::fs::write(dir.join("case.nml"), &text).unwrap();
        if name == "malformed" {
            std::fs::write(dir.join(header), "not a namelist").unwrap();
        }
        if remote {
            std::fs::write(
                dir.join(".colm-desktop.json"),
                r#"{"run_host":"server","remote_directory":"/server/project/case"}"#,
            )
            .unwrap();
        }
        let argument = dir.to_string_lossy().into_owned();
        let opened = open_case_blocking(argument.clone()).unwrap_or_else(|error| {
            panic!("{name}: cannot reach forcing repair controls: {error}")
        });
        assert_eq!(opened.profile.grid, Some("latlon"));
        assert_eq!(opened.profile.subgrid, "PFT");
        assert_eq!(opened.profile.inputs.forcing_namelist, header);
        let error = crate::config::read_case(text.clone(), Some(argument.clone()))
            .err()
            .expect("opening must not turn an unavailable header into valid defaults");
        assert!(
            error.contains(header),
            "{name}: missing header diagnostic: {error}"
        );
        assert!(crate::config::case_forcing_input(argument.clone()).is_err());
        if name != "missing" {
            assert!(
                tauri::async_runtime::block_on(crate::config::set_field_batch(
                    vec![argument],
                    "DEF_simulation_time%start_year".into(),
                    "2001".into(),
                    None,
                ))
                .is_err(),
                "{name}: save must still reject the unreadable header"
            );
        }
        assert_eq!(std::fs::read_to_string(dir.join("case.nml")).unwrap(), text);
    }
}

#[test]
fn multi_site_marker_roundtrips_and_rejects_invalid_values() {
    let root = tmp("multi-site-marker");
    let root_text = root.display().to_string();
    project_remember_multi_site(root_text.clone(), "per-site".into(), 3).unwrap();
    assert_eq!(
        read_multi_site_marker(&root),
        Some(("per-site", "3".to_owned()))
    );
    assert!(project_remember_multi_site(root_text, "grid".into(), 3).is_err());
    assert!(
        project_remember_multi_site(root.display().to_string(), "first-year".into(), 0).is_err()
    );
    std::fs::write(
        root.join(MULTI_SITE_MARKER),
        r#"{"mode":"first-year","repeat":"nope"}"#,
    )
    .unwrap();
    assert_eq!(read_multi_site_marker(&root), None);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn reopening_a_spatial_project_backfills_grid_bounds_and_forcing() {
    let profile = case_profile(
        "&nl_colm
 DEF_forcing_namelist = 'forcing.nml'
 DEF_domain%edgew = 100.0
 DEF_domain%edgee = 110.0
 DEF_domain%edges = 20.0
 DEF_domain%edgen = 30.0
 DEF_GRIDBASED_lon_res = 0.1
 DEF_GRIDBASED_lat_res = 0.05
 DEF_file_mesh = '/mesh/a.nc'
/
",
        true,
        None,
        None,
    )
    .expect("spatial profile");
    let forcing = colm_namelist::parse(
        "&nl_colm_forcing
 DEF_forcing%dataset = 'CMFD'
 DEF_dir_forcing = '/data/CMFD/'
/
",
    )
    .expect("forcing doc");
    let form = spatial_wizard_choices(&profile, Some(&forcing));
    assert_eq!(form["west"], "100");
    assert_eq!(form["east"], "110");
    assert_eq!(form["south"], "20");
    assert_eq!(form["north"], "30");
    assert_eq!(form["dlon"], "0.1");
    assert_eq!(form["dlat"], "0.05");
    assert!(!form.contains_key("mesh"), "latlon grids have no mesh file");
    assert_eq!(form["forcing_mode"], "directory");
    assert_eq!(form["forcing_dataset"], "CMFD");
    assert_eq!(form["spatial_forcingdir"], "/data/CMFD/");

    // 自定义强迫场配置（非模板数据集）：回填成"使用已有配置文件"。
    let custom = colm_namelist::parse(
        "&nl_colm_forcing
 DEF_forcing%dataset = 'POINT'
/
",
    )
    .expect("custom forcing doc");
    let form = spatial_wizard_choices(&profile, Some(&custom));
    assert_eq!(form["forcing_mode"], "config");
    assert_eq!(form["forcing"], "forcing.nml");
    assert!(!form.contains_key("forcing_dataset"));

    // 流域单元网格：只回填网格文件，不写经纬度边界。
    let catchment = case_profile(
        "&nl_colm
 DEF_CatchmentMesh_data = '/mesh/catchment.nc'
/
",
        true,
        None,
        None,
    )
    .expect("catchment profile");
    let form = spatial_wizard_choices(&catchment, None);
    assert_eq!(form["catchment"], "/mesh/catchment.nc");
    assert!(!form.contains_key("west"));
    assert!(!form.contains_key("forcing_mode"));

    // 非结构网格：回填 mesh 文件。
    let unstructured = case_profile(
        "&nl_colm
 DEF_file_mesh = '/mesh/ugrid.nc'
/
",
        true,
        None,
        None,
    )
    .expect("unstructured profile");
    let form = spatial_wizard_choices(&unstructured, None);
    assert_eq!(form["mesh"], "/mesh/ugrid.nc");
    assert!(!form.contains_key("catchment"));
}

#[test]
fn crop_profile_uses_runtime_values_not_presence() {
    for (assignment, crop) in [
        ("DEF_TUNING_CROP_PLANTING_DAY=0.", false),
        ("DEF_TUNING_CROP_PLANTING_DAY=-1", false),
        ("DEF_TUNING_CROP_PLANTING_DAY=1.2D2", true),
        ("DEF_USE_CROP=.true.", true),
        ("DEF_USE_IRRIGATION=.true.", true),
        ("DEF_USE_CROP=.false.", false),
    ] {
        let text = format!("&nl_colm\n{assignment}\n/\n");
        assert_eq!(
            case_profile(&text, false, None, None).unwrap().crop,
            crop,
            "{assignment}"
        );
        assert!(
            case_profile(
                &text,
                false,
                Some(r#"{"colm":{"kernel":"preset=crop;macros=CROP"}}"#),
                None
            )
            .unwrap()
            .crop
        );
    }
}

#[test]
fn crop_site_cache_reuses_identity_and_retries_failed_reads() {
    let dir = tmp("crop-cache");
    let site = dir.join("site.nc");
    std::fs::write(&site, b"fixture").unwrap();
    let cache = SiteCropCache::default();
    assert!(cache.read(&site, "12".into(), || Ok(true)).unwrap());
    assert!(cache.read(&site, "12".into(), || panic!("cached")).unwrap());
    assert!(!cache.read(&site, "7".into(), || Ok(false)).unwrap());
    std::fs::write(&site, b"changed fixture").unwrap();
    assert!(cache
        .read(&site, "12".into(), || Err("broken".into()))
        .is_err());
    assert!(!cache.read(&site, "12".into(), || Ok(false)).unwrap());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn crop_profile_preserves_fortran_spatial_intent_and_reports_unknown_site() {
    let dir = tmp("crop-intent");
    std::fs::write(
        dir.join("case.nml"),
        "&nl_colm\n DEF_TUNING_CROP_PLANTING_DAY=0\n/\n",
    )
    .unwrap();
    assert!(!case_profile_of(&dir, true).unwrap().crop);
    std::fs::write(
        dir.join(".colm-desktop.json"),
        r#"{"engine":"fortran","crop":true}"#,
    )
    .unwrap();
    assert!(case_profile_of(&dir, true).unwrap().crop);
    std::fs::remove_file(dir.join(".colm-desktop.json")).unwrap();
    std::fs::write(
        dir.join("case.nml"),
        "&nl_colm\n SITE_fsitedata='missing.nc'\n/\n",
    )
    .unwrap();
    let profile = case_profile_of(&dir, false).unwrap();
    assert!(!profile.crop);
    assert!(profile.crop_problem.unwrap().contains("missing.nc"));
    std::fs::write(
        dir.join(".colm-desktop.json"),
        r#"{"remote_directory":"/server/case","run_host":"server"}"#,
    )
    .unwrap();
    assert!(case_profile_of(&dir, false).unwrap().crop_problem.is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn missing_site_is_only_skipped_by_repair_probe() {
    let dir = tmp("missing-site-probe");
    let doc = colm_namelist::parse("&nl_colm\n SITE_fsitedata='missing.nc'\n/\n").unwrap();
    assert!(!site_crop_if_present(&dir, &doc).unwrap());
    assert!(site_crop(&dir, &doc).is_err());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn timed_out_crop_probe_does_not_populate_cache() {
    let dir = tmp("crop-deadline-cache");
    let site = dir.join("site.nc");
    std::fs::write(&site, b"fixture").unwrap();
    let cache = SiteCropCache::default();
    let checks = std::cell::Cell::new(0);
    let result = cache.read_checked(
        &site,
        "12".into(),
        || Ok(true),
        || {
            checks.set(checks.get() + 1);
            if checks.get() > 1 {
                Err("timed out".into())
            } else {
                Ok(())
            }
        },
    );
    assert_eq!(result.unwrap_err(), "timed out");
    assert!(!cache.read(&site, "12".into(), || Ok(false)).unwrap());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn failed_site_probe_preserves_explicit_observation_without_discovery() {
    let dir = tmp("crop-failed-observation");
    std::fs::write(
        dir.join("case.nml"),
        "&nl_colm\n SITE_fsitedata='missing.nc'\n/\n",
    )
    .unwrap();
    std::fs::write(
        dir.join(".colm-desktop.json"),
        r#"{"obs_file":"/unavailable/Observation/explicit.nc"}"#,
    )
    .unwrap();
    let profile = case_profile_of(&dir, false).unwrap();
    assert!(profile.crop_problem.is_some());
    assert_eq!(
        profile.obs_file.as_deref(),
        Some("/unavailable/Observation/explicit.nc")
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn local_artifacts_respect_native_selection_and_reject_launch_targets() {
    let root = tmp("open-native");
    let picked = root.join("project");
    std::fs::create_dir(&picked).unwrap();
    let report = picked.join("report.html");
    std::fs::write(&report, "report").unwrap();
    assert!(local_artifact(Path::new("relative.csv")).is_err());
    assert!(local_artifact(&picked).is_ok());
    let report = local_artifact(&report).unwrap();
    assert!(!picked_artifact(&report));
    remember_open_pick(picked.to_str().unwrap());
    assert!(picked_artifact(&report));
    assert!(!picked_artifact(
        &root.canonicalize().unwrap().join("project2")
    ));
    for name in [
        "run.exe",
        "run.command",
        "run.bat",
        "run.sh",
        "run.desktop",
        "run.lnk",
        "run.url",
    ] {
        let target = picked.join(name);
        std::fs::write(&target, "").unwrap();
        assert!(local_artifact(&target).is_err());
    }
    for ext in ["app", "pkg", "mpkg", "scptd", "saver", "ApPeX"] {
        let bundle = picked.join(format!("Tool.{ext}"));
        std::fs::create_dir(&bundle).unwrap();
        assert!(local_artifact(&bundle).is_err());
    }
    #[cfg(target_os = "macos")]
    {
        let bundle = picked.join("Tool.unknown");
        std::fs::create_dir_all(bundle.join("Contents")).unwrap();
        std::fs::write(bundle.join("Contents/Info.plist"), "").unwrap();
        assert!(local_artifact(&bundle).is_err());
    }
    #[cfg(windows)]
    {
        assert!(require_local_drive(Path::new(r"\\server\share\file.nc")).is_err());
        assert!(require_local_drive(Path::new(r"\\?\UNC\server\share\file.nc")).is_err());
        let plain = windows_shell_path(&report).unwrap();
        assert!(!plain.to_string_lossy().starts_with(r"\\?\"));
        assert_eq!(plain.canonicalize().unwrap(), report);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&report, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(local_artifact(&report).is_err());
        let outside = root.join("outside.txt");
        std::fs::write(&outside, "").unwrap();
        let alias = picked.join("alias.txt");
        std::os::unix::fs::symlink(&outside, &alias).unwrap();
        assert!(!picked_artifact(&local_artifact(&alias).unwrap()));
    }
    std::fs::remove_dir_all(root).unwrap();
}
