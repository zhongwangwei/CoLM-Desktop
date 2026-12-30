use super::*;

#[test]
fn automatic_scheduler_does_not_treat_unverified_qsub_as_a_bare_server() {
    let mut probe = colm_remote::probe::Probe::default();
    assert_eq!(detected_scheduler(&probe).unwrap(), Scheduler::Bare);
    probe.qsub_unverified = true;
    assert!(detected_scheduler(&probe)
        .unwrap_err()
        .to_string()
        .contains("qsub"));
    probe.schedulers = vec!["lsf".into()];
    assert_eq!(detected_scheduler(&probe).unwrap(), Scheduler::Lsf);
    probe.qsub_unverified = false;
    probe.schedulers = vec!["pbs".into(), "lsf".into()];
    assert_eq!(detected_scheduler(&probe).unwrap(), Scheduler::Pbs);
}

// 映射与算例路径用的是 Unix 本机路径（Windows 上不是绝对路径，`parse_mapping` 会拒绝）。
#[cfg(unix)]
fn maps() -> Vec<Mapping> {
    vec![
        parse_mapping(
            "/Volumes/Data/Data/PLUMBER2s=/media/zhwei/data02/zhwei/training2026/PLUMBER2s",
        )
        .unwrap(),
        parse_mapping("/Volumes/Data/Data=/media/zhwei/data02/zhwei").unwrap(),
    ]
}

#[cfg(unix)]
#[test]
fn root_mapping_keeps_the_separator_and_defers_to_specific_prefixes() {
    let maps = [
        parse_mapping("/=/mirror").unwrap(),
        parse_mapping("/data/=/specific/").unwrap(),
    ];
    let resolve = |path| place(path, Path::new("/case"), "/run", &maps);
    assert_eq!(parse_mapping("///=/mirror").unwrap(), maps[0]);
    assert_eq!(resolve("/"), Placed::Remote("/mirror/".into()));
    assert_eq!(
        resolve("/other/file.nc"),
        Placed::Remote("/mirror/other/file.nc".into())
    );
    assert_eq!(resolve("/data/"), Placed::Remote("/specific/".into()));
    assert_eq!(resolve("/case/input"), Placed::Remote("/run/input".into()));
    let root = [parse_mapping("/data=/").unwrap()];
    for (path, expected) in [("/data", "/"), ("/data/file.nc", "/file.nc")] {
        assert_eq!(
            place(path, Path::new("/case"), "/run", &root),
            Placed::Remote(expected.into())
        );
    }
}

#[cfg(unix)]
#[test]
fn paths_go_into_the_case_copy_or_through_the_longest_mapping() {
    let case = Path::new("/Users/me/Desktop/CA-Qfo-pc");
    let remote = "/srv/colm/cases/CA-Qfo-pc-1234abcd";
    // 算例目录内：换成副本目录，目录值保留结尾的 `/`。
    assert_eq!(
        place("/Users/me/Desktop/CA-Qfo-pc/site.nc", case, remote, &maps()),
        Placed::Remote(format!("{remote}/site.nc"))
    );
    assert_eq!(
        place(
            "/Users/me/Desktop/CA-Qfo-pc/rawdata_unused/",
            case,
            remote,
            &maps()
        ),
        Placed::Remote(format!("{remote}/rawdata_unused/"))
    );
    assert_eq!(
        place("site.nc", case, remote, &maps()),
        Placed::Remote(format!("{remote}/site.nc"))
    );
    // 更具体的对应优先。
    assert_eq!(
        place(
            "/Volumes/Data/Data/PLUMBER2s/Forcing/",
            case,
            remote,
            &maps()
        ),
        Placed::Remote("/media/zhwei/data02/zhwei/training2026/PLUMBER2s/Forcing/".into())
    );
    assert_eq!(
        place("/Volumes/Data/Data/CoLMrawdata/", case, remote, &maps()),
        Placed::Remote("/media/zhwei/data02/zhwei/CoLMrawdata/".into())
    );
    // 按路径分量比：/Volumes/Data/DataX 不在 /Volumes/Data/Data 之下。
    assert_eq!(
        place("/Volumes/Data/DataX/f.nc", case, remote, &maps()),
        Placed::Keep
    );
    // 对应不上、本机存在：报出来。
    let here = std::env::temp_dir();
    assert!(matches!(
        place(&here.to_string_lossy(), case, remote, &maps()),
        Placed::Unmapped(_)
    ));
    for bad in ["relative=/x", "/a", "/a=relative"] {
        assert!(parse_mapping(bad).is_err(), "{bad}");
    }
}

#[cfg(unix)]
#[test]
fn staging_copies_inputs_only_and_rewrites_every_path() {
    let root = std::env::temp_dir().join(format!("colm-remote-stage-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let case = root.join("CA-Qfo-pc");
    std::fs::create_dir_all(case.join("out/CA-Qfo-pc/history")).unwrap();
    std::fs::write(case.join("out/CA-Qfo-pc/history/h.nc"), "big").unwrap();
    std::fs::write(case.join("colm.log"), "log").unwrap();
    std::fs::write(case.join("stages.json"), "{}").unwrap();
    std::fs::write(case.join("site.nc"), "site").unwrap();
    let c = case.display();
    std::fs::write(
        case.join("case.nml"),
        format!(
            "&nl_colm\n DEF_CASE_NAME = 'CA-Qfo-pc'\n SITE_fsitedata = '{c}/site.nc'\n DEF_dir_rawdata = '{c}/rawdata_unused/'\n DEF_dir_output = '{c}/out/'\n DEF_forcing_namelist = '{c}/forcing.nml'\n DEF_simulation_time%start_year = 2004\n/\n"
        ),
    )
    .unwrap();
    std::fs::write(
        case.join("forcing.nml"),
        "&nl_colm_forcing\n DEF_dir_forcing = '/Volumes/Data/Data/PLUMBER2s/Forcing/'\n DEF_forcing%fprefix(1) = 'CA-Qfo_2004-2010_FLUXNET2015_Met.nc'\n/\n",
    )
    .unwrap();
    let staging = root.join("staging");
    let remote = "/srv/colm/cases/CA-Qfo-pc-1234abcd";
    let staged = stage_case(&case, &staging, remote, &maps(), false).unwrap();
    // 输出、日志、阶段指纹不随算例上传。
    assert!(
        !staging.join("out").exists()
            && !staging.join("colm.log").exists()
            && !staging.join("stages.json").exists()
    );
    assert!(staging.join("site.nc").is_file());
    let case_nml = std::fs::read_to_string(staging.join("case.nml")).unwrap();
    assert!(
        case_nml.contains(&format!("SITE_fsitedata = '{remote}/site.nc'")),
        "{case_nml}"
    );
    assert!(
        case_nml.contains(&format!("DEF_dir_output = '{remote}/out/'")),
        "{case_nml}"
    );
    assert!(case_nml.contains(&format!("DEF_forcing_namelist = '{remote}/forcing.nml'")));
    assert!(case_nml.contains(&format!("DEF_dir_rawdata = '{remote}/rawdata_unused/'")));
    assert!(case_nml.contains("start_year = 2004"));
    let forcing = std::fs::read_to_string(staging.join("forcing.nml")).unwrap();
    assert!(
        forcing.contains(
            "DEF_dir_forcing = '/media/zhwei/data02/zhwei/training2026/PLUMBER2s/Forcing/'"
        ),
        "{forcing}"
    );
    assert!(
        forcing.contains("fprefix(1) = 'CA-Qfo_2004-2010_FLUXNET2015_Met.nc'"),
        "file-name prefixes stay as they are"
    );
    // 指向服务器数据的路径交给提交前核对。
    assert_eq!(
        staged.remote_inputs,
        ["/media/zhwei/data02/zhwei/training2026/PLUMBER2s/Forcing/"]
    );
    assert!(staged.unmapped.is_empty());

    // 对应不上的本机文件：默认报出来；允许上传时随算例一起传。
    let outside = root.join("extra.nc");
    std::fs::write(&outside, "x").unwrap();
    let nml = std::fs::read_to_string(case.join("case.nml"))
        .unwrap()
        .replace(
            " DEF_simulation_time",
            &format!(
                " DEF_file_SoilInit = '{}'\n DEF_simulation_time",
                outside.display()
            ),
        );
    std::fs::write(case.join("case.nml"), nml).unwrap();
    let _ = std::fs::remove_dir_all(&staging);
    assert_eq!(
        stage_case(&case, &staging, remote, &maps(), false)
            .unwrap()
            .unmapped,
        std::slice::from_ref(&outside)
    );
    let _ = std::fs::remove_dir_all(&staging);
    let uploaded = stage_case(&case, &staging, remote, &maps(), true).unwrap();
    assert_eq!(uploaded.uploaded_extra, [outside]);
    assert!(staging.join("inputs/extra.nc").is_file());
    assert!(std::fs::read_to_string(staging.join("case.nml"))
        .unwrap()
        .contains(&format!("'{remote}/inputs/extra.nc'")));
    let _ = std::fs::remove_dir_all(&root);
}

fn opts(args: &[&str]) -> Opts {
    Opts::parse(&args.iter().map(|a| a.to_string()).collect::<Vec<_>>()).unwrap()
}

#[test]
fn the_run_plan_defaults_to_rust_and_supports_remote_ranks_for_both_engines() {
    let plan = RunPlan::from_opts(&opts(&[])).unwrap();
    assert_eq!(
        (
            plan.engine.as_str(),
            plan.resources.ranks,
            plan.resources.nodes
        ),
        ("rust", 1, 0)
    );
    assert_eq!(plan.preprocessors, "rust");
    let plan = RunPlan::from_opts(&opts(&[
        "--engine", "fortran", "--ranks", "8", "--nodes", "2",
    ]))
    .unwrap();
    assert_eq!((plan.resources.ranks, plan.resources.nodes), (8, 2));
    let rust = RunPlan::from_opts(&opts(&["--ranks", "4"])).unwrap();
    assert_eq!((rust.engine.as_str(), rust.resources.ranks), ("rust", 4));
    assert!(RunPlan::from_opts(&opts(&["--engine", "fortran", "--ranks", "0"])).is_err());
    assert!(RunPlan::from_opts(&opts(&["--engine", "cobol"])).is_err());
    assert!(RunPlan::from_opts(&opts(&["--launcher", "ssh"])).is_err());
}

#[test]
fn the_job_body_launches_mpi_through_srun_only_where_that_fits() {
    let body = |args: &[&str], scheduler| {
        let plan = RunPlan::from_opts(&opts(args)).unwrap();
        job_body(
            "/r",
            "eng",
            "/r/cases/c",
            "/r/kernels/k",
            &plan,
            scheduler,
            &opts(args),
        )
        .unwrap()
    };
    let slurm = body(&["--engine", "fortran", "--ranks", "8"], Scheduler::Slurm);
    assert!(slurm.contains("export COLM_MPIEXEC=srun\n"), "{slurm}");
    assert!(
        slurm.contains("--engine fortran --preprocessors rust --ranks 8"),
        "{slurm}"
    );
    // 没有调度系统或别的调度系统：Rust 预处理也要 Launcher 环境，所以导出 mpiexec；
    // 纯 Fortran 引擎（预处理也用 Fortran）不需要 COLM_MPIEXEC。
    let bare = body(&["--engine", "fortran", "--ranks", "8"], Scheduler::Bare);
    assert!(
        bare.contains("COLM_MPIEXEC=mpiexec") && bare.contains("--ranks 8"),
        "{bare}"
    );
    let bare_fortran = body(
        &[
            "--engine",
            "fortran",
            "--preprocessors",
            "fortran",
            "--ranks",
            "8",
        ],
        Scheduler::Bare,
    );
    assert!(
        !bare_fortran.contains("COLM_MPIEXEC") && bare_fortran.contains("--ranks 8"),
        "{bare_fortran}"
    );
    // 显式选择优先于调度系统。
    let forced = body(
        &[
            "--engine",
            "fortran",
            "--ranks",
            "8",
            "--launcher",
            "mpiexec",
        ],
        Scheduler::Slurm,
    );
    // 显式 mpiexec 也仍是 Rust 预处理需要的启动器。
    assert!(forced.contains("COLM_MPIEXEC=mpiexec"), "{forced}");
    let srun_bare = body(
        &["--engine", "fortran", "--ranks", "8", "--launcher", "srun"],
        Scheduler::Bare,
    );
    assert!(srun_bare.contains("COLM_MPIEXEC=srun"));
    // 一个进程不用 MPI，也就不写启动器和 --ranks。
    let one = body(&["--engine", "fortran"], Scheduler::Slurm);
    assert!(
        !one.contains("COLM_MPIEXEC") && !one.contains("--ranks"),
        "{one}"
    );
    // Rust 引擎的作业体不变。
    let rust = body(&[], Scheduler::Slurm);
    assert!(rust.contains("--engine rust --preprocessors rust") && !rust.contains("--ranks"));
    assert!(rust.contains(" --location server"), "{rust}");
    // 编引擎的并行度至少 8，与运行线程数无关。
    assert!(rust.contains("-j 8"), "{rust}");
}

#[test]
fn source_digest_tracks_bytes_and_paths_not_metadata_or_creation_order() {
    let root = std::env::temp_dir().join(format!("colm-content-hash-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    for name in ["a", "b"] {
        std::fs::create_dir_all(root.join(name).join("crates/demo/src")).unwrap();
        std::fs::write(root.join(name).join("Cargo.toml"), "[workspace]\n").unwrap();
    }
    for (name, order) in [("a", ["a.rs", "b.rs"]), ("b", ["b.rs", "a.rs"])] {
        for file in order {
            std::fs::write(root.join(name).join("crates/demo/src").join(file), file).unwrap();
        }
    }
    let a = root.join("a");
    let first = source_content_sha256(&a).unwrap();
    assert_eq!(first.len(), 64);
    assert_eq!(first, source_content_sha256(&root.join("b")).unwrap());
    std::fs::write(a.join("crates/demo/src/a.rs"), "a.rs").unwrap();
    assert_eq!(first, source_content_sha256(&a).unwrap());
    std::fs::create_dir_all(a.join("crates/demo/target")).unwrap();
    std::fs::write(a.join("crates/demo/target/generated.rs"), "ignored").unwrap();
    std::fs::write(a.join("crates/demo/data.nc"), "ignored").unwrap();
    assert_eq!(first, source_content_sha256(&a).unwrap());
    std::fs::write(a.join("crates/demo/src/a.rs"), "z.rs").unwrap();
    assert_ne!(first, source_content_sha256(&a).unwrap());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(root.join("b"), a.join("crates/link")).unwrap();
        assert!(source_content_sha256(&a).is_err());
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn app_source_cache_uses_digest_and_rejects_partial_snapshots() {
    let root = std::env::temp_dir().join(format!("colm-source-cache-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let source = root.join("source");
    let cache = root.join("cache");
    std::fs::create_dir_all(&source).unwrap();
    std::fs::write(source.join("Cargo.toml"), "[workspace]\n").unwrap();
    std::fs::write(source.join("Cargo.lock"), "first").unwrap();
    let tarball = root.join("source.tar.gz");
    let pack = || {
        assert!(Command::new("tar")
            .arg("-czf")
            .arg(&tarball)
            .arg("-C")
            .arg(&source)
            .args(["Cargo.toml", "Cargo.lock"])
            .status()
            .unwrap()
            .success());
        let mut bytes = std::fs::read(&tarball).unwrap();
        bytes.resize(16384, 0);
        std::fs::write(&tarball, bytes).unwrap();
    };
    pack();
    let workers: Vec<_> = (0..3)
        .map(|_| {
            let tarball = tarball.clone();
            let cache = cache.clone();
            std::thread::spawn(move || unpack_app_source(&tarball, &cache).unwrap())
        })
        .collect();
    let paths: Vec<_> = workers
        .into_iter()
        .map(|worker| worker.join().unwrap())
        .collect();
    assert!(paths.iter().all(|path| path == &paths[0]));
    let first = paths[0].clone();
    assert_eq!(first, unpack_app_source(&tarball, &cache).unwrap());
    std::fs::write(source.join("Cargo.lock"), "other").unwrap();
    pack();
    let second = unpack_app_source(&tarball, &cache).unwrap();
    assert_ne!(first, second);
    assert_eq!(
        std::fs::read_to_string(first.join("Cargo.lock")).unwrap(),
        "first"
    );
    assert_eq!(
        std::fs::read_to_string(second.join("Cargo.lock")).unwrap(),
        "other"
    );
    std::fs::remove_file(second.join(".colm-source-sha256")).unwrap();
    assert!(unpack_app_source(&tarball, &cache).is_err());
    assert!(second.join("Cargo.lock").exists());
    std::fs::remove_dir_all(root).unwrap();
}

/// 本机结果比远程运行新时不自动覆盖；明确要求才覆盖；没有本机结果或本机结果更旧时照常取回。
#[test]
fn fetching_refuses_to_overwrite_local_results_newer_than_the_remote_job() {
    assert!(refuse_to_overwrite_newer(None, 100, false).is_ok());
    assert!(refuse_to_overwrite_newer(Some(90), 100, false).is_ok());
    assert!(refuse_to_overwrite_newer(Some(100), 100, false).is_ok());
    let err = refuse_to_overwrite_newer(Some(101), 100, false).unwrap_err();
    assert!(err.to_string().contains("newer than this remote job"));
    assert!(refuse_to_overwrite_newer(Some(101), 100, true).is_ok());
}

/// 2026-10-19：同一个作业取回第二次被"本机结果比服务器运行新"拦住——那份"更新的"本机结果就是它上一次取回写的。
#[test]
fn a_job_can_be_fetched_again_into_its_own_run_directory() {
    let per_run =
        serde_json::json!({"model_run": {"run_case": "/p/AT-Neu/runs/abc", "operation_id": "abc"}});
    assert!(fetches_into_its_own_run_directory(Some(&per_run)));
    // Older records, or ones without a per-run directory, still protect newer local results.
    assert!(!fetches_into_its_own_run_directory(None));
    assert!(!fetches_into_its_own_run_directory(Some(
        &serde_json::json!({"engine": "rust"})
    )));
    assert!(!fetches_into_its_own_run_directory(Some(
        &serde_json::json!({"model_run": null})
    )));
}

#[test]
fn job_connection_binding_is_optional_and_contains_no_password() {
    let legacy = serde_json::json!({
        "host": "server", "root": "/work", "job": "job-1", "remote_case": "/work/case",
        "case_name": "case", "engine": "rust", "submitted_at": 1
    });
    let mut record: Record = serde_json::from_value(legacy).unwrap();
    assert!(record.ssh_auth.is_none());
    record.ssh_auth = Some(colm_remote::auth::Connection {
        host: "server".into(),
        username: "user".into(),
        port: 2222,
        auth: "password".into(),
        identity_file: String::new(),
    });
    let encoded = serde_json::to_value(&record).unwrap();
    assert!(encoded["ssh_auth"].get("password").is_none());
    assert_eq!(serde_json::from_value::<Record>(encoded).unwrap(), record);
}

fn remote_kernel(name: &str, sha: &str, modified: u64) -> colm_remote::kernel::RemoteKernel {
    colm_remote::kernel::RemoteKernel {
        name: name.into(),
        dir: format!("/srv/kernels/{name}"),
        preset: "default".into(),
        macros: Vec::new(),
        platform: "Linux-x86_64".into(),
        colm_git_sha: sha.into(),
        full: true,
        modified,
    }
}

fn version(touches_kernel: bool) -> RemoteVersion {
    RemoteVersion {
        kind: colm_model::CodeKind::Workspace,
        name: "snow".into(),
        head: "0123456789abcdef".into(),
        src: PathBuf::from("src"),
        touches: colm_workspace::version::Touches {
            engine: true,
            kernel: touches_kernel,
        },
        value: json!({ "kind": "workspace", "name": "snow" }),
    }
}

/// 修改版改了 Fortran：只认用它自己的提交编的内核；官方运行的 auto 不挑这种内核，哪怕它最新。
#[test]
fn modified_versions_and_official_runs_never_share_a_fortran_kernel() {
    let kernels = vec![
        remote_kernel("default-a", "f59ffdce", 10),
        remote_kernel("default-b", "ws-snow-01234567", 30),
        remote_kernel("default-c", "ws-other-89abcdef", 40),
    ];
    assert_eq!(version(true).kernel_identity(), "ws-snow-01234567");
    assert_eq!(
        version_kernel(&kernels, "default", Some(&version(true))).unwrap(),
        Some("/srv/kernels/default-b".into())
    );
    // 没改 Fortran 的修改版与官方版一样用正式内核。
    assert_eq!(
        version_kernel(&kernels, "default", Some(&version(false))).unwrap(),
        None
    );
    assert_eq!(version_kernel(&kernels, "default", None).unwrap(), None);
    let official = official_kernels(&kernels);
    assert_eq!(
        colm_remote::kernel::newest_full(&official, "default").map(|k| k.name.as_str()),
        Some("default-a")
    );
    let missing = version_kernel(&kernels[..1], "default", Some(&version(true))).unwrap_err();
    assert!(format!("{missing:#}").contains("remote-kernel --preset default --model-version snow"));
}

#[test]
fn fetched_results_record_the_server_jobs_outcome() {
    let submitted = json!({ "schema": 1, "version": { "kind": "official" }, "location": { "kind": "server", "host": "7920" } });
    let ok = fetched_provenance(&submitted, Some(job::State::Finished { exit_code: 0 }));
    assert_eq!(ok["ok"], true);
    assert!(ok["error"].is_null());
    assert_eq!(ok["location"]["host"], "7920");
    assert!(ok["finished"].as_u64().is_some());
    let failed = fetched_provenance(&submitted, Some(job::State::Finished { exit_code: 3 }));
    assert_eq!(failed["ok"], false);
    assert_eq!(failed["error"], "the server job exited with status 3");
    assert!(fetched_provenance(&submitted, None)["ok"].is_null());
}

fn completed_output_fixture(label: &str) -> PendingFixture {
    let (fixture, _) = PendingFixture::new(label);
    let out = fixture.0.join("out/fixture");
    std::fs::create_dir_all(out.join("history")).unwrap();
    std::fs::write(
        out.join("history/fixture_hist_2004.nc"),
        vec![b'A'; 3 * 1024 * 1024],
    )
    .unwrap();
    crate::provenance::write_value(
        &fixture.0,
        &json!({"schema":1,"ok":true,"model_run":{"revision":1},"execution_snapshot":"0123456789abcdef"}),
    );
    fixture
}

#[test]
fn completed_outputs_reject_same_size_middle_tampering_without_resealing() {
    use std::io::{Seek, SeekFrom, Write};
    let fixture = completed_output_fixture("completed-tamper");
    let proof = verify_completed_outputs(&fixture.0).unwrap();
    let file = fixture.0.join("out/fixture/history/fixture_hist_2004.nc");
    let mut output = std::fs::OpenOptions::new().write(true).open(&file).unwrap();
    output.seek(SeekFrom::Start(1_500_000)).unwrap();
    output.write_all(b"B").unwrap();
    drop(output);
    assert!(verify_completed_outputs(&fixture.0)
        .unwrap_err()
        .to_string()
        .contains("original completed output hashes"));
    assert_eq!(
        crate::provenance::read(&fixture.0).unwrap().unwrap(),
        proof["provenance"]
    );
    assert_eq!(std::fs::metadata(file).unwrap().len(), 3 * 1024 * 1024);
}

#[test]
fn completed_outputs_reject_missing_extra_and_symlink_history_members() {
    let fixture = completed_output_fixture("completed-members");
    let history = fixture.0.join("out/fixture/history");
    let original = history.join("fixture_hist_2004.nc");
    let saved = fixture.0.join("original.nc");
    std::fs::rename(&original, &saved).unwrap();
    assert!(verify_completed_outputs(&fixture.0).is_err());
    std::fs::rename(&saved, &original).unwrap();
    std::fs::write(history.join("extra.nc"), b"extra").unwrap();
    assert!(verify_completed_outputs(&fixture.0).is_err());
    std::fs::remove_file(history.join("extra.nc")).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&original, history.join("unrecorded-link.nc")).unwrap();
        assert!(verify_completed_outputs(&fixture.0)
            .unwrap_err()
            .to_string()
            .contains("symlink"));
        std::fs::remove_file(history.join("unrecorded-link.nc")).unwrap();
        std::fs::rename(&original, &saved).unwrap();
        std::os::unix::fs::symlink(&saved, &original).unwrap();
        assert!(verify_completed_outputs(&fixture.0)
            .unwrap_err()
            .to_string()
            .contains("symlink"));
    }
}

#[test]
fn staged_fetch_requires_the_original_complete_history_table() {
    let fixture = completed_output_fixture("staged-completion");
    let proof = verify_completed_outputs(&fixture.0).unwrap();
    let expected = recorded_history_hashes(&proof["provenance"]).unwrap();
    let stage = FetchStage::new(&fixture.0).unwrap();
    let history = stage.0.join("history");
    std::fs::create_dir(&history).unwrap();
    let name = "fixture_hist_2004.nc";
    std::fs::copy(
        fixture.0.join("out/fixture/history").join(name),
        history.join(name),
    )
    .unwrap();
    verify_history_hashes(&history, &expected).unwrap();
    std::fs::write(history.join(name), b"modified during transfer").unwrap();
    assert!(verify_history_hashes(&history, &expected).is_err());
    // A transfer failure leaves the old result and its original provenance intact.
    assert_eq!(
        verify_completed_outputs(&fixture.0).unwrap()["provenance"],
        proof["provenance"]
    );
}

#[test]
fn transient_output_changes_are_detected_even_when_completed_bytes_are_restored() {
    let fixture = completed_output_fixture("completed-restored");
    let before = verify_completed_outputs(&fixture.0).unwrap();
    let path = fixture.0.join("out/fixture/history/fixture_hist_2004.nc");
    let bytes = std::fs::read(&path).unwrap();
    std::fs::write(&path, b"different output read during fetch").unwrap();
    std::fs::write(&path, bytes).unwrap();
    let after = verify_completed_outputs(&fixture.0).unwrap();
    assert_eq!(before["history_sha256"], after["history_sha256"]);
    assert_ne!(before["history_inventory"], after["history_inventory"]);
    assert_ne!(before, after);
}

#[test]
fn partial_and_legacy_fetches_preserve_execution_success_but_cannot_rank() {
    let fixture = completed_output_fixture("uncertified-fetch");
    let proof = verify_completed_outputs(&fixture.0).unwrap();
    let submitted = json!({"schema":1,"location":{"kind":"server"}});
    for (proof, partial) in [(Some(&proof), true), (None, false)] {
        let mut fetched =
            fetched_provenance(&submitted, Some(job::State::Finished { exit_code: 0 }));
        fetch_certification(&mut fetched, proof, partial);
        assert_eq!(fetched["execution_ok"], true);
        assert_eq!(fetched["ok"], false);
        assert_eq!(fetched["output_verification"]["status"], "unavailable");
        if let Some(proof) = proof {
            assert_eq!(
                fetched["remote_execution_provenance"]["output_sha256"],
                proof["provenance"]["output_sha256"]
            );
        }
        let inputs = crate::fingerprint::FullInputIdentity::unavailable("fixture");
        assert!(verify_recorded_inputs(&fixture.0, &fetched, &inputs)
            .unwrap_err()
            .to_string()
            .contains("partial or lacks"));
    }
    let mut fetched = fetched_provenance(&submitted, Some(job::State::Finished { exit_code: 0 }));
    fetch_certification(&mut fetched, Some(&proof), false);
    assert_eq!(fetched["ok"], true);
    let mut failed_proof = proof;
    failed_proof["provenance"]["ok"] = json!(false);
    fetch_certification(&mut fetched, Some(&failed_proof), false);
    assert_eq!(fetched["ok"], false);
}

#[test]
fn legacy_fetch_checks_output_integrity_without_scientific_certification() {
    let fixture = completed_output_fixture("legacy-diagnostic-fetch");
    let (_, pending) = PendingFixture::new("legacy-submission");
    let mut provenance = crate::provenance::read(&fixture.0).unwrap().unwrap();
    provenance["model_run"] = serde_json::Value::Null;
    crate::provenance::write_value(&fixture.0, &provenance);
    let proof = verify_completed_outputs(&fixture.0).unwrap();
    verify_submitted_output_identity(&proof, &pending.record).unwrap();
    let expected = recorded_history_hashes(&proof["provenance"]).unwrap();
    let stage = FetchStage::new(&fixture.0).unwrap();
    let history = stage.0.join("history");
    std::fs::create_dir(&history).unwrap();
    let name = "fixture_hist_2004.nc";
    std::fs::copy(
        fixture.0.join("out/fixture/history").join(name),
        history.join(name),
    )
    .unwrap();
    verify_history_hashes(&history, &expected).unwrap();
    assert_eq!(verify_completed_outputs(&fixture.0).unwrap(), proof);
    let mut fetched = fetched_provenance(
        pending.record.provenance.as_ref().unwrap(),
        Some(job::State::Finished { exit_code: 0 }),
    );
    fetch_certification(&mut fetched, Some(&proof), false);
    assert_eq!(fetched["execution_ok"], true);
    assert_eq!(fetched["ok"], false);
    assert_eq!(fetched["output_verification"]["status"], "unavailable");
    assert_eq!(fetched["remote_execution_provenance"], proof["provenance"]);
    for field in ["case_name", "snapshot"] {
        let mut changed = proof.clone();
        if field == "case_name" {
            changed["case_name"] = json!("another-case");
        } else {
            changed["provenance"]["execution_snapshot"] = json!("another-snapshot");
        }
        assert!(verify_submitted_output_identity(&changed, &pending.record).is_err());
    }
    std::fs::write(history.join(name), b"changed during download").unwrap();
    assert!(verify_history_hashes(&history, &expected).is_err());
    std::fs::write(
        fixture.0.join("out/fixture/history").join(name),
        b"changed after proof",
    )
    .unwrap();
    assert!(verify_completed_outputs(&fixture.0).is_err());
}

#[test]
fn model_fetch_never_downgrades_missing_or_mismatched_identity_to_legacy() {
    let fixture = completed_output_fixture("model-fetch-identity");
    let (_, pending) = PendingFixture::new("model-submission");
    let mut record = pending.record;
    let mut proof = verify_completed_outputs(&fixture.0).unwrap();
    let model = proof["provenance"]["model_run"].clone();
    // A model on either side requires matching objects on both sides.
    assert!(verify_submitted_output_identity(&proof, &record).is_err());
    record.provenance.as_mut().unwrap()["remote_model_run"] = model.clone();
    proof["provenance"]["model_run"] = serde_json::Value::Null;
    assert!(verify_submitted_output_identity(&proof, &record).is_err());
    proof["provenance"]["model_run"] = json!({"revision":2});
    assert!(verify_submitted_output_identity(&proof, &record).is_err());
    proof["provenance"]["model_run"] = model;
    assert!(verify_submitted_output_identity(&proof, &record).is_err());
    let mut inputs = crate::fingerprint::FullInputIdentity::unavailable("fixture");
    proof["provenance"]["full_input_identity"] = serde_json::to_value(&inputs).unwrap();
    assert!(verify_submitted_output_identity(&proof, &record).is_err());
    inputs.complete = true;
    inputs.unresolved.clear();
    proof["provenance"]["full_input_identity"] = serde_json::to_value(&inputs).unwrap();
    verify_submitted_output_identity(&proof, &record).unwrap();
    let mut fetched = fetched_provenance(
        record.provenance.as_ref().unwrap(),
        Some(job::State::Finished { exit_code: 0 }),
    );
    fetch_certification(&mut fetched, Some(&proof), false);
    assert_eq!(fetched["ok"], true);
    assert_eq!(fetched["output_verification"]["status"], "passed");
    proof["provenance"]["full_input_identity"]["algorithm"] = json!("sampled");
    assert!(verify_submitted_output_identity(&proof, &record).is_err());
    for invalid in [json!(false), json!("legacy"), json!([])] {
        record.provenance.as_mut().unwrap()["remote_model_run"] = invalid.clone();
        proof["provenance"]["model_run"] = invalid;
        assert!(verify_submitted_output_identity(&proof, &record).is_err());
    }
}

#[test]
fn only_an_old_cli_without_the_verifier_can_return_unverified_diagnostics() {
    let failed = |code, message: &str| colm_remote::ssh::Output {
        success: false,
        code,
        stdout: String::new(),
        stderr: message.into(),
    };
    assert!(parse_output_verification(failed(
        Some(1),
        "Error: unknown command: verify-completed-outputs\nusage"
    ))
    .unwrap()
    .is_none());
    for (code, message) in [
        (
            Some(1),
            "Error: history differs from original completed output hashes",
        ),
        (Some(255), "Permission denied"),
        (
            Some(255),
            "Error: unknown command: verify-completed-outputs",
        ),
        (Some(1), "unknown command: other-command"),
    ] {
        assert!(parse_output_verification(failed(code, message)).is_err());
    }
    let fixture = completed_output_fixture("proof-parser");
    let mut proof = verify_completed_outputs(&fixture.0).unwrap();
    proof["history_sha256"]["history/fixture_hist_2004.nc"] = json!("b".repeat(64));
    assert!(parse_output_verification(colm_remote::ssh::Output {
        success: true,
        code: Some(0),
        stdout: proof.to_string(),
        stderr: String::new()
    })
    .is_err());
    assert!(recorded_history_hashes(
        &json!({"output_sha256":{"../history/escape.nc":"a".repeat(64)}})
    )
    .is_err());
    assert_eq!(
        recorded_history_hashes(
            &json!({"output_sha256":{"history\\fixture_hist_2004.nc":"a".repeat(64)}})
        )
        .unwrap(),
        recorded_history_hashes(
            &json!({"output_sha256":{"history/fixture_hist_2004.nc":"a".repeat(64)}})
        )
        .unwrap()
    );
}

/// `--model-version`：源码要干净；出处里带着版本、提交与改动范围。
#[test]
fn a_remote_model_version_must_be_committed_and_carries_its_provenance() {
    use colm_workspace::git;
    let root = std::env::temp_dir().join(format!("colm-remote-version-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let repo = root.join("source");
    std::fs::create_dir_all(repo.join("vendor/CoLM202X/main")).unwrap();
    std::fs::write(repo.join("vendor/CoLM202X/main/MOD_A.F90"), "! a\n").unwrap();
    git::run(&repo, &["init", "-q", "-b", "main"]).unwrap();
    git::set_identity(&repo).unwrap();
    git::run(&repo, &["add", "-A"]).unwrap();
    git::run(&repo, &["commit", "-q", "-m", "base"]).unwrap();
    let ws_root = root.join("ws");
    let ws =
        colm_workspace::Workspace::create(&ws_root, "snow", repo.to_str().unwrap(), None).unwrap();
    std::fs::write(ws.src().join("vendor/CoLM202X/main/MOD_A.F90"), "! b\n").unwrap();
    let opts = Opts::parse(&[
        "--model-version".into(),
        "snow".into(),
        "--workspace-root".into(),
        ws_root.display().to_string(),
    ])
    .unwrap();
    let dirty = remote_version(&opts)
        .err()
        .expect("uncommitted changes are refused");
    assert!(format!("{dirty:#}").contains("uncommitted"));
    git::run(&ws.src(), &["commit", "-q", "-am", "fortran"]).unwrap();
    let version = remote_version(&opts).unwrap().expect("a modified version");
    assert!(version.touches.kernel && !version.touches.engine);
    assert_eq!(version.value["name"], "snow");
    assert_eq!(version.value["head"], version.head.as_str());
    assert_eq!(version.src, ws.src());
    let official = Opts::parse(&["--model-version".into(), "official".into()]).unwrap();
    assert!(remote_version(&official).unwrap().is_none());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn inventory_does_not_hide_broken_workspace_metadata_or_root_errors() {
    let root = std::env::temp_dir().join(format!("colm-strict-inventory-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    assert!(inventory_workspace_versions(&root).unwrap().is_empty());
    std::fs::create_dir_all(root.join("broken")).unwrap();
    std::fs::write(root.join("broken/workspace.json"), "not JSON").unwrap();
    assert!(inventory_workspace_versions(&root).is_err());
    let file = root.join("not-a-directory");
    std::fs::write(&file, "x").unwrap();
    assert!(inventory_workspace_versions(&file).is_err());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn successful_cleanup_preserves_removed_fact_when_unlock_fails() {
    let value = cleanup_result(
        json!({"removed":"0123456789abcdef"}),
        Err(anyhow::anyhow!("SSH disconnected")),
    )
    .unwrap();
    assert_eq!(value["removed"], "0123456789abcdef");
    assert!(value["warning"]
        .as_str()
        .unwrap()
        .contains("SSH disconnected"));
    assert!(cleanup_result(json!({"refused":["referenced"]}), Ok(())).is_err());
}

struct PendingFixture(PathBuf);
impl PendingFixture {
    fn new(label: &str) -> (Self, PendingRun) {
        let path = std::env::temp_dir().join(format!(
            "colm-pending-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(
            path.join("case.nml"),
            "&nl_colm\n DEF_CASE_NAME = 'fixture'\n/\n",
        )
        .unwrap();
        let path = path.canonicalize().unwrap();
        let pending = PendingRun {
            schema: 1,
            source_case: path.clone(),
            run_case: path.clone(),
            record: Record {
                ssh_auth: None,
                host: "test-server".into(),
                root: "/data/colm".into(),
                job: "run-original-operation".into(),
                remote_case: "/data/colm/cases/fixture-one".into(),
                case_name: "fixture".into(),
                engine: "0123456789abcdef".into(),
                submitted_at: 1,
                scheduler: "bare".into(),
                scheduler_id: None,
                provenance: Some(json!({"operation_id":"original-operation"})),
            },
        };
        (Self(path), pending)
    }
    fn retry(&self) -> Opts {
        Opts {
            positional: vec![self.0.to_string_lossy().into_owned()],
            flags: vec![
                ("--operation-id".into(), "new-operation".into()),
                ("--model-id".into(), "new-model".into()),
                ("--model-revision".into(), "2".into()),
            ],
        }
    }
}
impl Drop for PendingFixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn ssh_success_response_loss_survives_restart_and_blocks_a_new_model_run() {
    let (fixture, pending) = PendingFixture::new("response-loss");
    let submissions = std::cell::Cell::new(0);
    let failed: Result<()> = submit_with_intent(&pending, || {
        // The server accepted the launch, then the SSH response was lost.
        submissions.set(submissions.get() + 1);
        Err(anyhow::anyhow!(
            "SSH connection lost after remote acceptance"
        ))
    });
    assert!(failed.is_err());
    let reopened = read_pending(&fixture.0).unwrap().unwrap();
    assert_eq!(reopened.record.job, pending.record.job);
    assert_eq!(reopened.record.provenance, pending.record.provenance);
    assert!(cmd_run(&fixture.retry())
        .unwrap_err()
        .to_string()
        .contains("unresolved outcome"));
    assert!(submit_with_intent(&pending, || {
        submissions.set(submissions.get() + 1);
        Ok(())
    })
    .is_err());
    assert_eq!(submissions.get(), 1);
    assert!(read_record(&fixture.0).is_err());
}

#[test]
fn local_record_failure_retains_the_original_job_until_reconciliation() {
    let (fixture, pending) = PendingFixture::new("record-failure");
    let submissions = std::cell::Cell::new(0);
    submit_with_intent(&pending, || {
        submissions.set(submissions.get() + 1);
        Ok(())
    })
    .unwrap();
    // A completed SSH submission must stay reserved when the final local write fails.
    std::fs::create_dir(fixture.0.join(RECORD)).unwrap();
    assert!(finish_pending(&pending, &pending.record).is_err());
    assert!(cmd_run(&fixture.retry())
        .unwrap_err()
        .to_string()
        .contains("unresolved outcome"));
    assert_eq!(submissions.get(), 1);
    assert_eq!(
        read_pending(&fixture.0).unwrap().unwrap().record.job,
        pending.record.job
    );
    std::fs::remove_dir(fixture.0.join(RECORD)).unwrap();
    finish_pending(&pending, &pending.record).unwrap();
    assert!(read_pending(&fixture.0).unwrap().is_none());
    assert_eq!(read_record(&fixture.0).unwrap().job, pending.record.job);
}

#[cfg(unix)]
#[test]
fn pending_status_rejects_a_server_script_for_another_case_or_operation() {
    let (fixture, mut pending) = PendingFixture::new("identity");
    pending.record.root = fixture.0.to_string_lossy().into_owned();
    pending.record.remote_case = format!("{}/cases/fixture", pending.record.root);
    let dir = PathBuf::from(job::job_dir(&pending.record.root, &pending.record.job));
    std::fs::create_dir_all(&dir).unwrap();
    let correct=format!("# colm-engine-snapshot: {}\n# colm-run-case: {}\n# colm-operation-id: original-operation\n",pending.record.engine,serde_json::to_string(&pending.record.remote_case).unwrap());
    std::fs::write(dir.join("script.sh"), &correct).unwrap();
    std::fs::write(dir.join("pid"), "123\n").unwrap();
    let run = || {
        Command::new("bash")
            .arg("-c")
            .arg(pending_identity_script(&pending).unwrap())
            .output()
            .unwrap()
    };
    assert!(run().status.success());
    std::fs::write(
        dir.join("script.sh"),
        correct.replace("original-operation", "different-operation"),
    )
    .unwrap();
    assert!(!run().status.success());
    std::fs::write(
        dir.join("script.sh"),
        correct.replace("fixture\"", "different\""),
    )
    .unwrap();
    assert!(!run().status.success());
}

#[cfg(unix)]
#[test]
fn a_pending_slurm_submission_adopts_the_one_job_in_its_directory() {
    let (fixture, mut pending) = PendingFixture::new("adopt");
    pending.record.root = fixture.0.to_string_lossy().into_owned();
    pending.record.remote_case = format!("{}/cases/fixture", pending.record.root);
    pending.record.scheduler = "slurm".into();
    let dir = PathBuf::from(job::job_dir(&pending.record.root, &pending.record.job));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("script.sh"), format!("# colm-engine-snapshot: {}\n# colm-run-case: {}\n# colm-operation-id: original-operation\n", pending.record.engine, serde_json::to_string(&pending.record.remote_case).unwrap())).unwrap();
    std::fs::write(dir.join("scheduler"), "slurm\n").unwrap();
    let bin = fixture.0.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let stub = |name: &str, body: &str| {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(bin.join(name), format!("#!/bin/bash\n{body}\n")).unwrap();
        std::fs::set_permissions(bin.join(name), std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    stub("sbatch", "exit 1");
    stub("sacct", "true");
    let run = || {
        Command::new("bash")
            .arg("-c")
            .arg(pending_identity_script(&pending).unwrap())
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .output()
            .unwrap()
    };
    // Two jobs in the same directory are not guessed between.
    stub(
        "squeue",
        "echo \"8675098|$(pwd -P)\"; echo \"8675099|$(pwd -P)\"",
    );
    let out = run();
    assert!(String::from_utf8_lossy(&out.stdout).contains("identity=incomplete"));
    assert!(!dir.join("sched_id").exists());
    stub(
        "squeue",
        "echo \"1|/elsewhere\"; echo \"8675099|$(pwd -P)\"",
    );
    let out = run();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .collect::<Vec<_>>(),
        ["identity=verified", "8675099", "slurm"]
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("sched_id")).unwrap(),
        "8675099\n"
    );
}

#[test]
fn packaged_sources_take_precedence_over_an_enclosing_checkout() {
    let root = std::env::temp_dir().join(format!(
        "colm-package-source-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(root.join("crates/colm-cli")).unwrap();
    std::fs::write(root.join("Cargo.lock"), "version = 3").unwrap();
    let executable = root.join("Example.app/Contents/MacOS");
    let resource = root.join("Example.app/Contents/Resources/engine");
    std::fs::create_dir_all(&executable).unwrap();
    std::fs::create_dir_all(&resource).unwrap();
    let archive = resource.join("colm-src.tar.gz");
    std::fs::write(&archive, b"selection fixture").unwrap();
    assert!(
        matches!(engine_source_at(&executable, std::slice::from_ref(&resource)).unwrap(), Source::Tarball(path) if path == archive)
    );
    std::fs::remove_file(&archive).unwrap();
    assert!(
        matches!(engine_source_at(&executable, &[resource]).unwrap(), Source::Checkout(path) if path == root)
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn actual_remote_manifest_rejects_classification_crop_and_unknown_metadata() {
    let root = std::env::temp_dir().join(format!(
        "remote-kernel-check-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let registry = colm_model::Registry::open(&root).unwrap();
    let mut revision = registry
        .install_official(colm_model::CodeRef {
            kind: colm_model::CodeKind::Official,
            workspace: None,
            commit: None,
            source_sha256: "a".repeat(64),
        })
        .unwrap();
    revision
        .overlay
        .physics
        .insert("DEF_USE_USGS".into(), ".true.".into());
    let mut metadata = serde_json::json!({"schema":1,"preset":"same-preset","platform":"Linux-x86_64","colm_git_sha":"fixture","generator_args":"","macros":["SinglePoint","LULC_IGBP"],"built_with":"fixture","netcdf_c":"","netcdf_fortran":"","hdf5":"","sha256":{}});
    // Historical case selectors cannot dictate a model's remote kernel requirements.
    check_remote_kernel_manifest(&metadata.to_string(), "/server/kernel", &revision).unwrap();
    revision
        .overlay
        .parameters
        .push(colm_model::ParameterOverrideRecord {
            parameter_id: colm_case::parameters::find("DEF_LC_VMAX25")
                .unwrap()
                .id
                .clone(),
            raw_key: "DEF_LC_VMAX25".into(),
            scope_instance: colm_model::ParameterScopeInstance {
                kind: "land-cover-class".into(),
                scheme: Some("USGS".into()),
                index: Some(1),
                type_name: None,
                process_file: None,
            },
            value: "40".into(),
            expected_old_value: None,
            unit: None,
        });
    assert!(
        check_remote_kernel_manifest(&metadata.to_string(), "/server/kernel", &revision).is_err()
    );
    metadata["macros"] = serde_json::json!(["SinglePoint", "LULC_USGS"]);
    check_remote_kernel_manifest(&metadata.to_string(), "/server/kernel", &revision).unwrap();
    revision
        .overlay
        .parameters
        .push(colm_model::ParameterOverrideRecord {
            parameter_id: "pft:DEF_PFT_VMAX25".into(),
            raw_key: "DEF_PFT_VMAX25".into(),
            scope_instance: colm_model::ParameterScopeInstance {
                kind: "pft".into(),
                scheme: None,
                index: Some(16),
                type_name: None,
                process_file: None,
            },
            value: "40".into(),
            expected_old_value: None,
            unit: None,
        });
    assert!(
        check_remote_kernel_manifest(&metadata.to_string(), "/server/kernel", &revision).is_err()
    );
    metadata["macros"] = serde_json::json!(["SinglePoint", "LULC_USGS", "CROP"]);
    check_remote_kernel_manifest(&metadata.to_string(), "/server/kernel", &revision).unwrap();
    for macros in [
        serde_json::json!([]),
        serde_json::json!(["LULC_IGBP", "LULC_USGS"]),
    ] {
        metadata["macros"] = macros;
        assert!(
            check_remote_kernel_manifest(&metadata.to_string(), "/server/kernel", &revision)
                .is_err()
        );
    }
    assert!(check_remote_kernel_manifest("{}", "/server/kernel", &revision).is_err());
    metadata["schema"] = serde_json::json!(999);
    assert!(
        check_remote_kernel_manifest(&metadata.to_string(), "/server/kernel", &revision).is_err()
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn remote_materialized_run_recovers_verified_revision_without_selection_flags() {
    let root = std::env::temp_dir().join(format!(
        "remote-revision-check-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let registry = colm_model::Registry::open(root.join("registry")).unwrap();
    let revision = registry
        .install_official(colm_model::CodeRef {
            kind: colm_model::CodeKind::Official,
            workspace: None,
            commit: None,
            source_sha256: "a".repeat(64),
        })
        .unwrap();
    let case = root.join("case");
    std::fs::create_dir_all(&case).unwrap();
    std::fs::write(
        case.join("case.nml"),
        "&nl_colm\n DEF_CASE_NAME='demo'\n DEF_dir_output='out'\n/\n",
    )
    .unwrap();
    assert!(materialized_revision(&case, None).unwrap().is_none());
    std::fs::create_dir_all(registry.root().join("runs")).unwrap();
    let run = registry
        .materialize_run(
            &revision.version,
            &case,
            &registry.root().join("runs/op"),
            "op",
        )
        .unwrap();
    assert_eq!(
        materialized_revision(&run.run_case, None).unwrap(),
        Some(revision)
    );
    let mut corrupt = run.clone();
    corrupt.overlay_sha256 = "b".repeat(64);
    std::fs::write(
        run.run_case.join(colm_model::RUN_MANIFEST),
        serde_json::to_vec(&corrupt).unwrap(),
    )
    .unwrap();
    assert!(materialized_revision(&run.run_case, None).is_err());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn case_owned_remote_run_uses_explicit_registry_without_weakening_identity_checks() {
    let (fixture, _) = PendingFixture::new("case-owned-revision");
    let registry = colm_model::Registry::open(fixture.0.join("registry")).unwrap();
    let code = colm_model::CodeRef {
        kind: colm_model::CodeKind::Official,
        workspace: None,
        commit: None,
        source_sha256: "a".repeat(64),
    };
    let revision = registry.install_official(code.clone()).unwrap();
    let case = fixture.0.join("case");
    std::fs::create_dir_all(case.join("runs")).unwrap();
    std::fs::write(
        case.join("case.nml"),
        "&nl_colm\n DEF_CASE_NAME='demo'\n DEF_dir_output='out'\n/\n",
    )
    .unwrap();
    let run = registry
        .materialize_run(&revision.version, &case, &case.join("runs/op"), "op")
        .unwrap();
    assert!(materialized_revision(&run.run_case, None).is_err());
    assert_eq!(
        materialized_revision(&run.run_case, Some(registry.root())).unwrap(),
        Some(revision)
    );
    // A supplied wrong registry must fail, never fall back to another location.
    let wrong = colm_model::Registry::open(fixture.0.join("wrong-registry")).unwrap();
    wrong
        .install_official(colm_model::CodeRef {
            source_sha256: "b".repeat(64),
            ..code
        })
        .unwrap();
    assert!(materialized_revision(&run.run_case, Some(wrong.root())).is_err());
    assert!(materialized_revision(&run.run_case, Some(&fixture.0.join("missing"))).is_err());
    for field in ["code", "revision_fingerprint", "overlay_sha256"] {
        let mut corrupt = serde_json::to_value(&run).unwrap();
        if field == "code" {
            corrupt[field]["source_sha256"] = json!("c".repeat(64));
        } else {
            corrupt[field] = json!("c".repeat(64));
        }
        std::fs::write(
            run.run_case.join(colm_model::RUN_MANIFEST),
            serde_json::to_vec(&corrupt).unwrap(),
        )
        .unwrap();
        assert!(materialized_revision(&run.run_case, Some(registry.root())).is_err());
    }
}

#[test]
fn server_destination_is_confined_to_project_runs() {
    assert_eq!(
        server_destination("/data/My project/", Some("run-123")).unwrap(),
        "/data/My project/runs/run-123"
    );
    assert_eq!(
        server_destination("/data/project", None).unwrap(),
        "/data/project"
    );
    for bad in [
        "/",
        "relative",
        "/data/../other",
        "/data/./other",
        "/data/\nother",
        "/data\\other",
    ] {
        assert!(server_destination(bad, Some("run-123")).is_err(), "{bad}");
    }
    assert!(server_destination("/data/project", Some("../escape")).is_err());
}

fn materialized_staging_fixture(label: &str) -> (PendingFixture, colm_model::MaterializedRun) {
    let (fixture, _) = PendingFixture::new(label);
    let source = fixture.0.join("source");
    std::fs::create_dir_all(source.join("rawdata")).unwrap();
    std::fs::create_dir_all(source.join("runs")).unwrap();
    std::fs::write(source.join("site.nc"), b"site-data").unwrap();
    let site = colm_kernel::manifest::plain(source.join("site.nc"))
        .to_string_lossy()
        .replace('\\', "/");
    let rawdata = colm_kernel::manifest::plain(source.join("rawdata"))
        .to_string_lossy()
        .replace('\\', "/");
    let forcing = colm_kernel::manifest::plain(source.join("forcing.nml"))
        .to_string_lossy()
        .replace('\\', "/");
    std::fs::write(
        source.join("case.nml"),
        format!(
            "&nl_colm\n DEF_CASE_NAME='demo'\n SITE_fsitedata='{site}'\n DEF_file_mesh='{site}'\n DEF_dir_rawdata='{rawdata}/'\n DEF_forcing_namelist='{forcing}'\n DEF_dir_output='out/'\n/\n"
        ),
    ).unwrap();
    std::fs::write(
        source.join("forcing.nml"),
        "&nl_colm_forcing\n DEF_dir_forcing='/server/data/'\n/\n",
    )
    .unwrap();
    let registry = colm_model::Registry::open(fixture.0.join("registry")).unwrap();
    let revision = registry
        .install_official(colm_model::CodeRef {
            kind: colm_model::CodeKind::Official,
            workspace: None,
            commit: None,
            source_sha256: "a".repeat(64),
        })
        .unwrap();
    let run = registry
        .materialize_run(&revision.version, &source, &source.join("runs/op"), "op")
        .unwrap();
    (fixture, run)
}

#[test]
fn materialized_run_source_case_files_are_staged_and_rewritten() {
    let (fixture, run) = materialized_staging_fixture("materialized-stage");
    let staging = fixture.0.join("stage");
    // 研究与单次运行共用的入口必须自行读取真实 manifest。
    let staged = stage_case(
        &run.run_case,
        &staging,
        "/server/project/cases/demo",
        &[],
        false,
    )
    .unwrap();
    let doc =
        colm_namelist::parse(&std::fs::read_to_string(staging.join("case.nml")).unwrap()).unwrap();
    assert_eq!(
        doc.get("SITE_fsitedata"),
        Some(&Value::Str("/server/project/cases/demo/site.nc".into()))
    );
    assert_eq!(doc.get("DEF_file_mesh"), doc.get("SITE_fsitedata"));
    assert_eq!(
        std::fs::read(staging.join("site.nc")).unwrap(),
        b"site-data"
    );
    assert!(staged
        .unmapped
        .iter()
        .any(|path| path.canonicalize().unwrap() == run.source_case.join("rawdata")));
    assert!(!staged.unmapped.iter().any(|path| path.ends_with("site.nc")));
    assert!(staged.bytes >= b"site-data".len() as u64);
    let transported: colm_model::MaterializedRun =
        serde_json::from_slice(&std::fs::read(staging.join(colm_model::RUN_MANIFEST)).unwrap())
            .unwrap();
    assert_eq!(
        transported.run_case,
        PathBuf::from("/server/project/cases/demo")
    );
    assert!(transported.artifact_paths.iter().all(|path| {
        let path = path.to_string_lossy();
        path.starts_with("/server/project/cases/demo/") && !path.contains('\\')
    }));
    assert_eq!(
        transported.effective_nml_sha256,
        colm_kernel::sha256_hex(&std::fs::read(staging.join("case.nml")).unwrap())
    );
    // 具名映射仍优先，外部目录不会被自动携带。
    let maps = [
        parse_mapping(&format!(
            "{}=/server/raw",
            colm_kernel::manifest::plain(run.source_case.join("rawdata")).display()
        ))
        .unwrap(),
        parse_mapping(&format!(
            "{}=/server/site.nc",
            colm_kernel::manifest::plain(run.source_case.join("site.nc")).display()
        ))
        .unwrap(),
    ];
    let mapped = fixture.0.join("mapped");
    let staged = stage_case(&run.run_case, &mapped, "/server/case", &maps, false).unwrap();
    assert!(staged.unmapped.is_empty());
    assert!(!mapped.join("site.nc").exists());
    assert!(staged
        .remote_inputs
        .contains(&"/server/site.nc".to_string()));
    assert!(staged.remote_inputs.contains(&"/server/raw/".to_string()));
}

#[test]
fn materialized_staging_rejects_conflicting_inputs_and_accepts_identical_files() {
    for conflict in ["different file", "directory", "same file"] {
        let (fixture, run) = materialized_staging_fixture("materialized-conflict");
        let existing = run.run_case.join("site.nc");
        if conflict == "directory" {
            std::fs::create_dir(&existing).unwrap();
        } else {
            std::fs::write(
                &existing,
                if conflict == "same file" {
                    b"site-data".as_slice()
                } else {
                    b"different".as_slice()
                },
            )
            .unwrap();
        }
        let staging = fixture.0.join("stage");
        let result = stage_case(&run.run_case, &staging, "/server/case", &[], false);
        if conflict == "same file" {
            assert!(result.is_ok());
            assert_eq!(
                std::fs::read(staging.join("site.nc")).unwrap(),
                b"site-data"
            );
        } else {
            assert!(result
                .unwrap_err()
                .to_string()
                .contains("conflicting staged input"));
        }
        assert_eq!(
            std::fs::read(run.source_case.join("site.nc")).unwrap(),
            b"site-data"
        );
    }
}

#[test]
fn materialized_staging_validates_manifest_before_copying() {
    let (fixture, run) = materialized_staging_fixture("materialized-identity");
    let mut invalid = run.clone();
    invalid.run_case = run.source_case.clone();
    std::fs::write(
        run.run_case.join(colm_model::RUN_MANIFEST),
        serde_json::to_vec(&invalid).unwrap(),
    )
    .unwrap();
    let staging = fixture.0.join("stage");
    assert!(
        stage_case(&run.run_case, &staging, "/server/case", &[], false)
            .unwrap_err()
            .to_string()
            .contains("model run path changed")
    );
    assert!(!staging.exists());
}

#[test]
fn materialized_staging_refuses_artifacts_outside_the_run() {
    let (fixture, mut run) = materialized_staging_fixture("materialized-artifact");
    run.artifact_paths.push(run.source_case.join("site.nc"));
    std::fs::write(
        run.run_case.join(colm_model::RUN_MANIFEST),
        serde_json::to_vec(&run).unwrap(),
    )
    .unwrap();
    let error = stage_case(
        &run.run_case,
        &fixture.0.join("stage"),
        "/server/case",
        &[],
        false,
    )
    .unwrap_err();
    assert!(error
        .to_string()
        .contains("model artifact escapes run case"));
}

#[cfg(unix)]
#[test]
fn materialized_staging_does_not_auto_upload_links_or_parent_traversal() {
    use std::os::unix::fs::symlink;
    let (fixture, run) = materialized_staging_fixture("materialized-bounds");
    let outside = fixture.0.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("site.nc"), b"external-data").unwrap();
    let source = &run.source_case;
    std::fs::create_dir(source.join("sub")).unwrap();
    symlink(source.join("site.nc"), source.join("linked.nc")).unwrap();
    symlink(&outside, source.join("external")).unwrap();
    for (index, path) in [
        source.join("linked.nc"),
        source.join("external/site.nc"),
        source.join("sub/../../outside/site.nc"),
    ]
    .into_iter()
    .enumerate()
    {
        let staging = fixture.0.join(format!("stage-{index}"));
        std::fs::create_dir(&staging).unwrap();
        let nml = staging.join("case.nml");
        std::fs::write(
            &nml,
            format!("&nl_colm\n SITE_fsitedata='{}'\n/\n", path.display()),
        )
        .unwrap();
        let mut staged = Staged::default();
        rewrite_namelist(
            &nml,
            &run.run_case,
            "/server/case",
            &[],
            false,
            &staging,
            &mut staged,
            false,
            Some(source),
        )
        .unwrap();
        assert_eq!(staged.unmapped, vec![path]);
        assert_eq!(staged.bytes, 0);
        assert_eq!(std::fs::read_dir(&staging).unwrap().count(), 1);
    }
    assert_eq!(
        std::fs::read(outside.join("site.nc")).unwrap(),
        b"external-data"
    );
}

#[test]
fn explicitly_uploaded_inputs_reject_same_name_with_different_content() {
    let (fixture, _) = PendingFixture::new("uploaded-input-conflict");
    let case = fixture.0.join("case");
    let first = fixture.0.join("one");
    let second = fixture.0.join("two");
    for path in [&case, &first, &second] {
        std::fs::create_dir(path).unwrap();
    }
    std::fs::write(first.join("site.nc"), b"first").unwrap();
    std::fs::write(second.join("site.nc"), b"second").unwrap();
    let first_path = colm_kernel::manifest::plain(first.join("site.nc"))
        .to_string_lossy()
        .replace('\\', "/");
    let second_path = colm_kernel::manifest::plain(second.join("site.nc"))
        .to_string_lossy()
        .replace('\\', "/");
    std::fs::write(
        case.join("case.nml"),
        format!("&nl_colm\n SITE_fsitedata='{first_path}'\n DEF_file_mesh='{second_path}'\n/\n"),
    )
    .unwrap();
    let error = stage_case(&case, &fixture.0.join("stage"), "/server/case", &[], true).unwrap_err();
    assert!(error.to_string().contains("conflicting staged input"));
}

#[cfg(unix)]
#[test]
fn server_inputs_ignore_local_existence_and_user_maps() {
    let root = std::env::temp_dir().join(format!("colm-server-inputs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let case = root.join("mirror");
    std::fs::create_dir_all(case.join("runs/old")).unwrap();
    let external = root.join("server-dataset.nc");
    std::fs::write(&external, b"local file with same name must not be uploaded").unwrap();
    std::fs::write(case.join("case.nml"), format!("&nl_colm\n DEF_CASE_NAME='demo'\n SITE_fsitedata='{}'\n DEF_forcing_namelist='{}/forcing.nml'\n DEF_dir_output='out/'\n/\n", external.display(), case.display())).unwrap();
    std::fs::write(
        case.join("forcing.nml"),
        "&nl_colm_forcing\n DEF_dir_forcing='/server/data/'\n/\n",
    )
    .unwrap();
    std::fs::write(case.join("runs/old/huge.nc"), b"do not stage old results").unwrap();
    std::fs::write(
        case.join(".colm-desktop.json"),
        r#"{"crop":true,"remote_directory":"/server/base","engine":"fortran"}"#,
    )
    .unwrap();
    let staging = root.join("stage");
    let maps = vec![Mapping {
        local: root.to_string_lossy().into_owned(),
        remote: "/wrong".into(),
    }];
    let staged = stage_case_inputs(
        &case,
        &staging,
        "/server/project/runs/new",
        &maps,
        false,
        true,
    )
    .unwrap();
    let doc =
        colm_namelist::parse(&std::fs::read_to_string(staging.join("case.nml")).unwrap()).unwrap();
    assert_eq!(
        doc.get("SITE_fsitedata"),
        Some(&Value::Str(external.to_string_lossy().into_owned()))
    );
    assert_eq!(
        doc.get("DEF_forcing_namelist"),
        Some(&Value::Str("/server/project/runs/new/forcing.nml".into()))
    );
    assert_eq!(
        doc.get("DEF_dir_output"),
        Some(&Value::Str("/server/project/runs/new/out/".into()))
    );
    assert!(staged.unmapped.is_empty());
    assert!(staged
        .remote_inputs
        .contains(&external.to_string_lossy().into_owned()));
    assert!(!staging.join("runs").exists());
    let metadata: serde_json::Value =
        serde_json::from_slice(&std::fs::read(staging.join(".colm-desktop.json")).unwrap())
            .unwrap();
    assert_eq!(metadata, serde_json::json!({"crop":true}));
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[test]
fn server_destination_claim_rejects_unowned_existing_and_escaped_directories() {
    let root = std::env::temp_dir().join(format!("colm-server-claim-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let target = root.join("runs/run-1");
    let execute = |claim: &str| {
        std::process::Command::new("python3")
            .args(["-c", CLAIM_SERVER_RUN])
            .arg(&root)
            .arg(&target)
            .arg(claim)
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success()
    };
    assert!(!execute("0"));
    std::fs::write(
        root.join(".colm-desktop-server.json"),
        serde_json::to_vec(&json!({"schema":1,"remote_directory":root.to_string_lossy()})).unwrap(),
    )
    .unwrap();
    assert!(execute("0"));
    assert!(!target.exists());
    assert!(execute("1"));
    std::fs::write(target.join("keep"), b"original").unwrap();
    assert!(!execute("1"));
    assert_eq!(std::fs::read(target.join("keep")).unwrap(), b"original");
    std::fs::remove_dir_all(root.join("runs")).unwrap();
    std::os::unix::fs::symlink(&root, root.join("runs")).unwrap();
    assert!(!execute("0"));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn server_configuration_maps_windows_cache_paths_before_server_path_validation() {
    let case = Path::new(r"\\?\C:\Users\user\case\runs\run-1");
    let remote = "/data/project/runs/run-1";
    for path in [
        r"C:\Users\user\case\runs\run-1\forcing.nml",
        r"\\?\C:\Users\user\case\runs\run-1\forcing.nml",
        "C:/Users/user/case/runs/run-1/forcing.nml",
    ] {
        assert_eq!(
            server_place(path, case, remote, &[]).unwrap(),
            Placed::Remote(format!("{remote}/forcing.nml"))
        );
    }
    let aliases = vec![Mapping {
        local: r"C:\short-run".into(),
        remote: remote.into(),
    }];
    assert_eq!(
        server_place(r"C:\short-run\params\", case, remote, &aliases).unwrap(),
        Placed::Remote(format!("{remote}/params/"))
    );
    let unc_case = Path::new(r"\\?\UNC\server\share\case");
    assert_eq!(
        server_place(r"\\server\share\case\forcing.nml", unc_case, remote, &[]).unwrap(),
        Placed::Remote(format!("{remote}/forcing.nml"))
    );
    for path in [
        r"C:\elsewhere\forcing.nc",
        "C:/elsewhere/forcing.nc",
        r"/data\forcing.nc",
        r"C:\short-run\..\escape.nc",
        r"C:\short-run-other\forcing.nc",
    ] {
        assert!(
            server_place(path, case, remote, &aliases).is_err(),
            "{path}"
        );
    }
    assert_eq!(
        server_place("/data/forcing.nc", case, remote, &aliases).unwrap(),
        Placed::Remote("/data/forcing.nc".into())
    );
}

#[test]
fn frozen_official_source_is_not_a_workspace_version() {
    let opts = Opts::parse(&["--frozen-model-source".into(), "frozen/source".into()]).unwrap();
    let official = remote_version(&opts).unwrap().unwrap();
    assert_eq!(official.kind, colm_model::CodeKind::Official);
    assert_eq!(official.kernel_identity(), "bundled");
    assert_eq!(official.value["kind"], "official");
    assert!(
        matches!(source_for(Some(&official)).unwrap(), Source::Checkout(path) if path == Path::new("frozen/source"))
    );
    let conflicting = Opts::parse(&[
        "--frozen-model-source".into(),
        "frozen/source".into(),
        "--model-version".into(),
        "snow".into(),
    ])
    .unwrap();
    assert!(remote_version(&conflicting).is_err());
}

#[test]
#[cfg(unix)]
fn frozen_official_prebuilt_requires_matching_source_and_workspace_still_requires_build() {
    let root =
        std::env::temp_dir().join(format!("colm-cli-frozen-prebuilt-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("ENGINE"), "source=abc123\narch=x86_64\n").unwrap();
    let tarball = root.join("engine.tar.gz");
    assert!(Command::new("tar")
        .arg("-czf")
        .arg(&tarball)
        .arg("-C")
        .arg(&root)
        .arg("ENGINE")
        .status()
        .unwrap()
        .success());
    let opts = Opts::parse(&[
        "--frozen-model-source".into(),
        root.display().to_string(),
        "--prebuilt".into(),
        tarball.display().to_string(),
    ])
    .unwrap();
    let official = remote_version(&opts).unwrap().unwrap();
    let mut probe = colm_remote::probe::Probe {
        arch: "x86_64".into(),
        ..Default::default()
    };
    let snapshot = |id: &str| {
        Ok(engine::Snapshot {
            id: id.into(),
            source: Source::Checkout(root.clone()),
            files: Vec::new(),
        })
    };
    let auto = Opts::parse(&[]).unwrap();
    let no_lock = colm_remote::probe::parse(
        "/root",
        "os=Linux\narch=x86_64\ncargo=cargo 1.95\ncc=cc\ncmake=cmake\nflock=\n",
    );
    assert!(no_lock.missing_flock);
    for options in [&auto, &opts] {
        let error = engine_for_probe(
            options,
            "auto",
            "fixture",
            &no_lock,
            Some(&official),
            snapshot("abc123"),
            |_| Ok(false),
        )
        .err()
        .unwrap();
        assert!(error.to_string().contains("flock"));
        assert!(!error.to_string().contains("compiler"));
    }
    for (id, kind) in [("abc123", "source"), ("pre-", "prebuilt")] {
        let engine = engine_for_probe(
            &opts,
            "auto",
            "fixture",
            &no_lock,
            Some(&official),
            snapshot("abc123"),
            |candidate| Ok(candidate.starts_with(id)),
        )
        .unwrap();
        assert_eq!(engine.kind(), kind);
    }
    probe.cc = true;
    probe.toolchain_installable = true;
    for selected in [&official, &version(false)] {
        assert!(matches!(
            engine_for_probe(
                &auto,
                "auto",
                "fixture",
                &probe,
                Some(selected),
                snapshot("bootstrap-fixture"),
                |_| unreachable!()
            )
            .unwrap(),
            Engine::Source(_)
        ));
    }
    assert!(matches!(
        engine_for_probe(
            &opts,
            "auto",
            "fixture",
            &probe,
            Some(&official),
            snapshot("abc123"),
            |_| unreachable!()
        )
        .unwrap(),
        Engine::Prebuilt(_)
    ));
    assert!(engine_for_probe(
        &auto,
        "prebuilt",
        "fixture",
        &probe,
        Some(&official),
        snapshot("bootstrap-fixture"),
        |_| unreachable!()
    )
    .is_err());
    assert!(engine_for_probe(
        &auto,
        "auto",
        "fixture",
        &probe,
        Some(&official),
        Err(anyhow::anyhow!("source unavailable")),
        |_| unreachable!()
    )
    .err()
    .unwrap()
    .to_string()
    .contains("source unavailable"));
    probe.toolchain_installable = false;
    for mode in ["auto", "prebuilt"] {
        assert!(matches!(
            engine_for_probe(
                &opts,
                mode,
                "fixture",
                &probe,
                Some(&official),
                snapshot("abc123"),
                |_| unreachable!()
            )
            .unwrap(),
            Engine::Prebuilt(_)
        ));
        let mismatch = engine_for_probe(
            &opts,
            mode,
            "fixture",
            &probe,
            Some(&official),
            snapshot("different"),
            |_| unreachable!(),
        )
        .err()
        .unwrap();
        assert!(mismatch.to_string().contains("does not match"));
        let modified = engine_for_probe(
            &opts,
            mode,
            "fixture",
            &probe,
            Some(&version(false)),
            snapshot("abc123"),
            |_| unreachable!(),
        )
        .err()
        .unwrap();
        assert!(modified.to_string().contains("own source"));
    }
    probe.arch = "aarch64".into();
    assert!(engine_for_probe(
        &opts,
        "prebuilt",
        "fixture",
        &probe,
        Some(&official),
        snapshot("abc123"),
        |_| unreachable!()
    )
    .is_err());
    assert!(engine_for_probe(
        &opts,
        "prebuilt",
        "fixture",
        &probe,
        Some(&official),
        Err(anyhow::anyhow!("source unavailable")),
        |_| unreachable!()
    )
    .err()
    .unwrap()
    .to_string()
    .contains("source unavailable"));
    probe.cargo = Some("cargo".into());
    probe.cmake = true;
    probe.cc = true;
    for selected in [&official, &version(false)] {
        assert!(matches!(
            engine_for_probe(
                &opts,
                "auto",
                "fixture",
                &probe,
                Some(selected),
                snapshot("abc123"),
                |_| unreachable!()
            )
            .unwrap(),
            Engine::Source(_)
        ));
    }
    assert!(engine_for_probe(
        &opts,
        "prebuilt",
        "fixture",
        &probe,
        Some(&version(false)),
        snapshot("abc123"),
        |_| unreachable!()
    )
    .is_err());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn job_input_fingerprints_default_off_and_forward_only_explicit_opt_in() {
    for scheduler in [
        Scheduler::Bare,
        Scheduler::Slurm,
        Scheduler::Pbs,
        Scheduler::Lsf,
    ] {
        for (args, enabled) in [
            (vec![], false),
            (vec!["--record-input-fingerprints", "0"], false),
            (vec!["--record-input-fingerprints", "1"], true),
        ] {
            let opts = opts(&args);
            let plan = RunPlan::from_opts(&opts).unwrap();
            let body = job_body(
                "/r",
                "eng",
                "/r/cases/c",
                "/r/kernels/k",
                &plan,
                scheduler,
                &opts,
            )
            .unwrap();
            assert_eq!(body.contains(" --record-input-fingerprints 1"), enabled);
            assert!(
                body.find(" fingerprint-policy").unwrap() < body.find("/colm-cli run ").unwrap()
            );
            assert!(!body.contains(" --record-input-fingerprints 0"));
        }
    }
}

#[test]
fn disabled_content_fetch_keeps_model_binding_and_checks_output_paths() {
    let fixture = completed_output_fixture("disabled-content-fetch");
    let (_, pending) = PendingFixture::new("disabled-content-submission");
    let mut record = pending.record;
    let mut provenance = crate::provenance::read(&fixture.0).unwrap().unwrap();
    provenance["verification"] =
        json!({"status":"disabled","input_fingerprints":false,"content_fingerprints":false});
    provenance["input_sources"] = json!({"forcing":"/server/forcing"});
    provenance["model_run"]["operation_id"] = json!("submitted-operation");
    for key in [
        "output_sha256",
        "execution_program_sha256",
        "full_input_identity",
    ] {
        provenance.as_object_mut().unwrap().remove(key);
    }
    // Write exactly this completion without the test fixture writer resealing hashes.
    let completion = fixture.0.join("out/fixture").join(crate::provenance::FILE);
    std::fs::write(completion, serde_json::to_vec(&provenance).unwrap()).unwrap();
    let proof = verify_completed_outputs(&fixture.0).unwrap();
    assert!(proof["history_sha256"].is_null());
    record.provenance.as_mut().unwrap()["remote_model_run"] = provenance["model_run"].clone();
    record.provenance.as_mut().unwrap()["record_input_fingerprints"] = json!(false);
    verify_submitted_output_identity(&proof, &record).unwrap();
    let history = fixture.0.join("out/fixture/history");
    verify_fetched_history(&history, &proof).unwrap();
    let parsed = parse_output_verification(colm_remote::ssh::Output {
        success: true,
        code: Some(0),
        stdout: serde_json::to_string(&proof).unwrap(),
        stderr: String::new(),
    })
    .unwrap()
    .unwrap();
    assert_eq!(parsed, proof);
    let mut fetched = fetched_provenance(
        record.provenance.as_ref().unwrap(),
        Some(job::State::Finished { exit_code: 0 }),
    );
    fetch_certification(&mut fetched, Some(&proof), false);
    assert_eq!(fetched["ok"], true);
    assert_eq!(fetched["input_sources"], provenance["input_sources"]);
    assert!(fetched.get("execution_program_sha256").is_none());
    assert!(fetched.get("output_sha256").is_none());
    assert_eq!(fetched["output_verification"]["status"], "disabled");
    assert!(verify_recorded_inputs(
        &fixture.0,
        &fetched,
        &crate::fingerprint::FullInputIdentity::unavailable("disabled")
    )
    .is_err());
    let mut wrong = proof.clone();
    wrong["provenance"]["model_run"]["operation_id"] = json!("wrong-operation");
    assert!(verify_submitted_output_identity(&wrong, &record).is_err());
    std::fs::remove_file(history.join("fixture_hist_2004.nc")).unwrap();
    assert!(verify_fetched_history(&history, &proof).is_err());
    std::fs::write(history.join("different.nc"), b"unhashed output").unwrap();
    assert!(verify_fetched_history(&history, &proof).is_err());
}

#[test]
fn disabled_unbound_fetch_requires_explicit_policy_and_remains_uncertified() {
    let fixture = completed_output_fixture("disabled-unbound-fetch");
    let (_, pending) = PendingFixture::new("disabled-unbound-submission");
    let mut record = pending.record;
    let mut provenance = crate::provenance::read(&fixture.0).unwrap().unwrap();
    provenance["model_run"] = serde_json::Value::Null;
    provenance["verification"] =
        json!({"status":"disabled","input_fingerprints":false,"content_fingerprints":false});
    let completion = fixture.0.join("out/fixture").join(crate::provenance::FILE);
    std::fs::write(completion, serde_json::to_vec(&provenance).unwrap()).unwrap();
    let proof = verify_completed_outputs(&fixture.0).unwrap();
    assert!(record.provenance.as_ref().unwrap()["remote_model_run"].is_null());
    assert!(verify_submitted_output_identity(&proof, &record).is_err());
    record.provenance.as_mut().unwrap()["record_input_fingerprints"] = json!(true);
    assert!(verify_submitted_output_identity(&proof, &record).is_err());
    record.provenance.as_mut().unwrap()["record_input_fingerprints"] = json!(false);
    verify_submitted_output_identity(&proof, &record).unwrap();
    verify_fetched_history(&fixture.0.join("out/fixture/history"), &proof).unwrap();
    let mut fetched = fetched_provenance(
        record.provenance.as_ref().unwrap(),
        Some(job::State::Finished { exit_code: 0 }),
    );
    fetch_certification(&mut fetched, Some(&proof), false);
    assert_eq!(fetched["execution_ok"], true);
    assert_eq!(fetched["ok"], false);
    assert_eq!(fetched["output_verification"]["status"], "unavailable");
}

#[test]
fn disabled_fetch_rejects_downgrade_or_ambiguous_disable_markers() {
    let (_, pending) = PendingFixture::new("disabled-downgrade");
    let mut record = pending.record;
    let model = json!({"revision":1,"operation_id":"same-operation"});
    record.provenance.as_mut().unwrap()["remote_model_run"] = model.clone();
    let proof = json!({"case_name":record.case_name,"provenance":{
        "execution_snapshot":record.engine,"model_run":model,
        "verification":{"status":"disabled","input_fingerprints":false,"content_fingerprints":false}
    }});
    assert!(verify_submitted_output_identity(&proof, &record).is_err());
    record.provenance.as_mut().unwrap()["record_input_fingerprints"] = json!(true);
    assert!(verify_submitted_output_identity(&proof, &record).is_err());
    record.provenance.as_mut().unwrap()["record_input_fingerprints"] = json!(false);
    verify_submitted_output_identity(&proof, &record).unwrap();
    for (key, value) in [
        ("status", json!("rejected")),
        ("input_fingerprints", json!(true)),
        ("content_fingerprints", json!(null)),
    ] {
        let mut changed = proof.clone();
        changed["provenance"]["verification"][key] = value;
        assert!(verify_submitted_output_identity(&changed, &record).is_err());
    }
}

#[test]
fn nonforcing_scope_can_fetch_verified_outputs_without_claiming_forcing_verification() {
    let fixture = completed_output_fixture("nonforcing-fetch");
    let (_, pending) = PendingFixture::new("nonforcing-submission");
    let mut record = pending.record;
    let mut proof = verify_completed_outputs(&fixture.0).unwrap();
    record.provenance.as_mut().unwrap()["remote_model_run"] =
        proof["provenance"]["model_run"].clone();
    let mut inputs = crate::fingerprint::FullInputIdentity::unavailable("fixture");
    inputs.algorithm = "sha256-nonforcing-v1".into();
    inputs.complete = true;
    inputs.unresolved.clear();
    inputs
        .data_settings
        .insert("forcing_content_policy".into(), "excluded-v1".into());
    proof["provenance"]["full_input_identity"] = serde_json::to_value(&inputs).unwrap();
    proof["provenance"]["verification"] = json!({"status":"partial","content_fingerprints":true,"input_fingerprints":true,"forcing_contents_verified":false});
    verify_submitted_output_identity(&proof, &record).unwrap();
    let history = fixture.0.join("out/fixture/history");
    verify_fetched_history(&history, &proof).unwrap();
    let mut fetched = fetched_provenance(
        record.provenance.as_ref().unwrap(),
        Some(job::State::Finished { exit_code: 0 }),
    );
    fetch_certification(&mut fetched, Some(&proof), false);
    assert_eq!(fetched["ok"], true);
    assert_eq!(fetched["verification"]["status"], "partial");
    assert_eq!(fetched["verification"]["forcing_contents_verified"], false);
    assert_eq!(fetched["output_verification"]["status"], "passed");
    assert!(verify_recorded_inputs(&fixture.0, &fetched, &inputs)
        .unwrap_err()
        .to_string()
        .contains("cannot invoke a remote CLI"));
    inputs.algorithm = "sha256-full-v1".into();
    assert!(verify_recorded_inputs(&fixture.0, &fetched, &inputs)
        .unwrap_err()
        .to_string()
        .contains("cannot invoke a remote CLI"));
    std::fs::write(history.join("fixture_hist_2004.nc"), b"tampered").unwrap();
    assert!(verify_fetched_history(&history, &proof).is_err());
    proof["provenance"]["full_input_identity"]["data_settings"]["forcing_content_policy"] =
        json!("unknown");
    assert!(verify_submitted_output_identity(&proof, &record).is_err());
}

#[cfg(unix)]
#[test]
fn job_policy_guard_blocks_old_engines_before_running_the_model() {
    use std::os::unix::fs::PermissionsExt;
    let (fixture, _) = PendingFixture::new("forcing-policy-guard");
    let cli = fixture.0.join("cli");
    for (response, success) in [
        ("{}", false),
        (r#"{"forcing_content_policy":"excluded-v1"}"#, true),
    ] {
        std::fs::write(&cli, format!("#!/bin/sh\nprintf '%s\\n' '{response}'\n")).unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o700)).unwrap();
        let script = format!(
            "{}printf model-started",
            forcing_policy_guard(cli.to_str().unwrap())
        );
        let output = std::process::Command::new("sh")
            .arg("-c")
            .arg(script)
            .output()
            .unwrap();
        assert_eq!(output.status.success(), success);
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).contains("model-started"),
            success
        );
    }
}

#[cfg(unix)]
#[test]
fn optional_logs_do_not_block_a_history_download() {
    let (fixture, _) = PendingFixture::new("fetch-logs");
    let history = fixture.0.join("out/site/history");
    std::fs::create_dir_all(&history).unwrap();
    let listed = std::process::Command::new("sh")
        .args([
            "-c",
            &fetch_listing(fixture.0.to_str().unwrap(), "out/site/history"),
        ])
        .output()
        .unwrap();
    assert!(listed.status.success());
    assert_eq!(listed.stdout, b"out/site/history\n");
    assert!(unhashed_history_files(&history).is_err());
    std::fs::write(history.join("run.nc"), b"nc").unwrap();
    assert_eq!(unhashed_history_files(&history).unwrap().len(), 1);
}

#[test]
fn fetch_counts_only_downloaded_netcdf_files_even_when_publishing_into_existing_history() {
    let (fixture, _) = PendingFixture::new("fetch-counts");
    let staged = fixture.0.join("stage");
    let history = fixture.0.join("history");
    std::fs::create_dir_all(&staged).unwrap();
    std::fs::create_dir_all(&history).unwrap();
    std::fs::write(staged.join("new.nc"), b"abc").unwrap();
    std::fs::write(history.join("old.nc"), b"1234").unwrap();
    std::fs::write(history.join("notes.txt"), b"ignored").unwrap();
    std::fs::create_dir(history.join("directory.nc")).unwrap();
    let download = history_snapshot(&staged).unwrap();
    publish_partial_history(&staged, &history, &fixture.0.join("backup")).unwrap();
    let published = history_snapshot(&history).unwrap();
    assert_eq!((download.files, download.bytes), (1, 3));
    assert_eq!((published.files, published.bytes), (2, 7));
    assert_eq!(published.inventory, history_inventory(&history).unwrap());
}

#[cfg(unix)]
#[test]
fn partial_fetch_publication_rolls_back_instead_of_mixing_history() {
    let root = std::env::temp_dir().join(format!(
        "colm-partial-publish-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let (staged, history, replaced) = (
        root.join("staged"),
        root.join("history"),
        root.join("replaced"),
    );
    for dir in [&staged, &history, &replaced] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(staged.join("a.nc"), "new a").unwrap();
    std::fs::write(staged.join("b.nc"), "new b").unwrap();
    std::fs::write(history.join("a.nc"), "old a").unwrap();
    std::fs::write(history.join("b.nc"), "old b").unwrap();
    // Setting b.nc aside fails: its backup slot is a non-empty directory.
    std::fs::create_dir_all(replaced.join("b.nc/blocker")).unwrap();
    let error = publish_partial_history(&staged, &history, &replaced)
        .unwrap_err()
        .to_string();
    assert!(error.contains("rolled back"), "{error}");
    assert_eq!(
        std::fs::read_to_string(history.join("a.nc")).unwrap(),
        "old a"
    );
    assert_eq!(
        std::fs::read_to_string(history.join("b.nc")).unwrap(),
        "old b"
    );

    std::fs::remove_dir_all(replaced.join("b.nc")).unwrap();
    std::fs::write(staged.join("a.nc"), "new a").unwrap();
    publish_partial_history(&staged, &history, &replaced).unwrap();
    assert_eq!(
        std::fs::read_to_string(history.join("a.nc")).unwrap(),
        "new a"
    );
    assert_eq!(
        std::fs::read_to_string(history.join("b.nc")).unwrap(),
        "new b"
    );
    std::fs::remove_dir_all(root).unwrap();
}

/// CentOS 8 (the 摆渡船 login node) answers `python3` with 3.6: no `text=` or `capture_output=` in
/// `subprocess.run`, no `date.fromisoformat`. Scripts that run on a server must avoid them.
#[test]
fn server_side_python_runs_on_python_3_6() {
    for (name, source) in [
        (
            "remote_cases.py",
            include_str!("remote_cmd/remote_cases.py"),
        ),
        (
            "remote_cases_batch.py",
            include_str!("remote_cmd/remote_cases_batch.py"),
        ),
        ("forcing_directory.rs", include_str!("forcing_directory.rs")),
        ("remote_files.rs", include_str!("remote_files.rs")),
        (
            "remote_workspace_cmd.rs",
            include_str!("remote_workspace_cmd.rs"),
        ),
        ("history_cleanup.rs", include_str!("history_cleanup.rs")),
    ] {
        for forbidden in [
            "text=True",
            "capture_output",
            "fromisoformat",
            "missing_ok",
            "dirs_exist_ok",
        ] {
            assert!(
                !source.contains(forbidden),
                "{name} uses {forbidden}, which Python 3.6 does not have"
            );
        }
    }
}

#[test]
fn reading_results_on_a_server_allows_only_result_commands() {
    for command in [
        "remote-cancel",
        "run",
        "remote-history-cleanup",
        "series; rm -rf /",
    ] {
        let opts = crate::Opts {
            positional: vec!["/nowhere".into()],
            flags: vec![("--command".into(), command.into())],
        };
        let error = cmd_read(&opts).unwrap_err().to_string();
        assert!(error.contains("only reads results"), "{command}: {error}");
    }
}

#[cfg(unix)]
#[test]
fn results_are_read_with_the_newest_built_engine_or_else_the_run_engine() {
    use std::os::unix::fs::PermissionsExt;
    let root = std::env::temp_dir().join(format!("colm-read-engine-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let stub = |engine: &str| {
        let bin = root.join(format!("engine/{engine}/bin"));
        std::fs::create_dir_all(&bin).unwrap();
        let path = bin.join("colm-cli");
        std::fs::write(&path, format!("#!/bin/sh\necho {engine} \"$@\"\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        // ls -t 按修改时间排：让后写的确实更新。
        std::thread::sleep(std::time::Duration::from_millis(1100));
    };
    let run = |args: &[&str]| {
        let script = read_script(
            root.to_str().unwrap(),
            "old-run",
            &args.iter().map(|a| a.to_string()).collect::<Vec<_>>(),
        );
        let out = std::process::Command::new("bash")
            .arg("-c")
            .arg(script)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    };
    stub("old-run");
    assert_eq!(run(&["series", "/case"]), "old-run series /case");
    stub("new-desktop");
    assert_eq!(
        run(&["history-map", "/case", "--var", "f_fsena", "--index", "3"]),
        "new-desktop history-map /case --var f_fsena --index 3"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn a_pack_submission_the_server_marked_failed_is_resolved_not_left_pending() {
    let (fixture, mut pending) = PendingFixture::new("pack-failed");
    pending.record.root = fixture.0.to_string_lossy().into_owned();
    pending.record.remote_case = format!("{}/cases/fixture", pending.record.root);
    pending.record.scheduler = "lsf".into();
    let dir = PathBuf::from(job::job_dir(&pending.record.root, &pending.record.job));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("script.sh"), format!("# colm-engine-snapshot: {}\n# colm-run-case: {}\n# colm-operation-id: original-operation\n", pending.record.engine, serde_json::to_string(&pending.record.remote_case).unwrap())).unwrap();
    std::fs::write(dir.join("scheduler"), "lsf-pack\n").unwrap();
    let run = || {
        let out = Command::new("bash")
            .arg("-c")
            .arg(pending_identity_script(&pending).unwrap())
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    assert!(
        run().starts_with("identity=incomplete"),
        "no id yet and no failure mark"
    );
    std::fs::write(
        dir.join("submit_failed"),
        "the node job could not be submitted\n",
    )
    .unwrap();
    let out = run();
    assert_eq!(
        out.lines().collect::<Vec<_>>(),
        ["identity=failed", "the node job could not be submitted"]
    );
}

// 服务器上用的就是 POSIX sh；这里直接执行生成的片段，覆盖首次写入、内容相同不动、内容变化原子替换。
#[cfg(unix)]
#[test]
fn kernel_manifest_is_written_without_an_empty_window() {
    let root = std::env::temp_dir().join(format!("colm-manifest-write-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let dir = root.join("kernels/default-1");
    let target = dir.join("manifest.json");
    let run = |manifest: &str| {
        let status = std::process::Command::new("sh")
            .arg("-c")
            .arg(super::write_manifest_script(
                dir.to_str().unwrap(),
                manifest,
            ))
            .status()
            .unwrap();
        assert!(status.success());
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name != "manifest.json")
            .collect();
        assert!(leftovers.is_empty(), "temporary files left: {leftovers:?}");
    };
    run("{\"schema\": 1}");
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "{\"schema\": 1}\n"
    );
    let inode = |path: &std::path::Path| {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(path).unwrap().ino()
    };
    let first = inode(&target);
    run("{\"schema\": 1}");
    assert_eq!(inode(&target), first, "an unchanged manifest is left alone");
    run("{\"schema\": 2}");
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "{\"schema\": 2}\n"
    );
    assert_ne!(
        inode(&target),
        first,
        "a changed manifest is replaced by rename, not rewritten"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn rust_multi_process_gets_a_launcher_and_node_args() {
    let body = |args: &[&str], scheduler| {
        let plan = RunPlan::from_opts(&opts(args)).unwrap();
        job_body(
            "/r",
            "eng",
            "/r/cases/c",
            "/r/kernels/k",
            &plan,
            scheduler,
            &opts(args),
        )
        .unwrap()
    };
    let slurm = body(
        &["--engine", "rust", "--ranks", "4", "--nodes", "2"],
        Scheduler::Slurm,
    );
    assert!(slurm.contains("--ranks 4"), "{slurm}");
    assert!(slurm.contains("export COLM_MPIEXEC=srun\n"), "{slurm}");
    assert!(
        slurm.contains(
            "COLM_MPIEXEC_ARGS=\"--nodes=2 --ntasks-per-node=2 --cpus-per-task=8 --distribution=block:block\""
        ),
        "{slurm}"
    );
    let bare = body(&["--engine", "rust", "--ranks", "4"], Scheduler::Bare);
    assert!(bare.contains("export COLM_MPIEXEC=mpiexec"), "{bare}");
    // 一个进程仍走原来的直接执行，不产生启动器变量。
    let single = body(&["--engine", "rust"], Scheduler::Slurm);
    assert!(!single.contains("COLM_MPIEXEC"), "{single}");
}

#[test]
fn automatic_parallel_budget_resolves_threads_and_scheduler_resources_once() {
    for (engine, ranks, threads) in [("rust", 2, 48), ("fortran", 96, 1)] {
        let args = opts(&[
            "--parallel",
            "auto",
            "--engine",
            engine,
            "--nodes",
            "2",
            "--cores-per-node",
            "48",
            "--mem-gb",
            "64",
        ]);
        let plan = RunPlan::from_opts(&args).unwrap();
        assert_eq!(
            (plan.resources.nodes, plan.resources.ranks, plan.threads),
            (2, ranks, threads)
        );
        assert_eq!(plan.resources.cpus, threads);
        assert_eq!(plan.resources.memory_gb, Some(64));
        let body = job_body("/r", "eng", "/c", "/k", &plan, Scheduler::Slurm, &args).unwrap();
        let script = job::job_script(
            "/r",
            "j",
            &body,
            &Spec {
                scheduler: Scheduler::Slurm,
                resources: plan.resources.clone(),
                name: "budget".into(),
            },
        )
        .unwrap();
        assert!(script.contains("#SBATCH --nodes=2"), "{script}");
        assert!(
            script.contains(&format!("#SBATCH --ntasks={ranks}")),
            "{script}"
        );
        assert!(
            script.contains(&format!("#SBATCH --cpus-per-task={threads}")),
            "{script}"
        );
        assert!(
            script.contains(&format!("--nodes=2 --ntasks-per-node={}", ranks / 2)),
            "{script}"
        );
        assert!(
            script.contains(&format!("RAYON_NUM_THREADS={threads}")),
            "{script}"
        );
        assert!(
            script.contains(&format!(
                "--cpus-per-task={threads} --distribution=block:block"
            )),
            "{script}"
        );
        assert_eq!(plan.parallel_json()["total_cpus"], 96);
        assert_eq!(plan.parallel_json()["memory_gb_per_node"], 64);
    }
}

#[test]
fn automatic_parallel_budget_rejects_conflicting_or_incomplete_inputs() {
    for bad in ["--ranks", "--threads", "--cpus"] {
        let error = RunPlan::from_opts(&opts(&[
            "--parallel",
            "auto",
            "--nodes",
            "2",
            "--cores-per-node",
            "48",
            bad,
            "1",
        ]))
        .err()
        .unwrap()
        .to_string();
        assert!(error.contains(bad), "{error}");
    }
    for args in [
        vec!["--parallel", "wrong"],
        vec!["--parallel", "auto", "--nodes", "2"],
        vec!["--parallel", "auto", "--cores-per-node", "48"],
        vec![
            "--parallel",
            "auto",
            "--nodes",
            "0",
            "--cores-per-node",
            "48",
        ],
    ] {
        assert!(RunPlan::from_opts(&opts(&args)).is_err());
    }
}

#[test]
fn planned_nodes_and_slurm_launch_nodes_cannot_diverge() {
    for engine in ["rust", "fortran"] {
        let args = opts(&[
            "--engine",
            engine,
            "--ranks",
            "96",
            "--threads",
            "1",
            "--cores-per-node",
            "48",
        ]);
        let plan = RunPlan::from_opts(&args).unwrap();
        assert_eq!(plan.resources.nodes, 2);
        let body = job_body("/r", "eng", "/c", "/k", &plan, Scheduler::Slurm, &args).unwrap();
        assert!(body.contains("--nodes=2 --ntasks-per-node=48"), "{body}");
        assert!(!body.contains("--nodes=96"));
    }
    let args = opts(&["--ranks", "96", "--threads", "1"]);
    let plan = RunPlan::from_opts(&args).unwrap();
    let body = job_body("/r", "eng", "/c", "/k", &plan, Scheduler::Slurm, &args).unwrap();
    assert_eq!(plan.resources.nodes, 0);
    assert!(!body.contains("--nodes="), "{body}");
    assert!(!body.contains("--ntasks-per-node="), "{body}");
}

#[test]
fn automatic_multi_node_requires_a_defined_scheduler_placement() {
    let args = opts(&[
        "--parallel",
        "auto",
        "--nodes",
        "2",
        "--cores-per-node",
        "48",
    ]);
    let plan = RunPlan::from_opts(&args).unwrap();
    for scheduler in [Scheduler::Bare, Scheduler::Pbs] {
        assert!(job_body("/r", "eng", "/c", "/k", &plan, scheduler, &args).is_err());
    }
    assert!(job_body("/r", "eng", "/c", "/k", &plan, Scheduler::Lsf, &args).is_ok());
    let explicit_mpiexec = RunPlan::from_opts(&opts(&[
        "--parallel",
        "auto",
        "--nodes",
        "2",
        "--cores-per-node",
        "48",
        "--launcher",
        "mpiexec",
    ]))
    .unwrap();
    assert!(explicit_mpiexec
        .validate_scheduler(Scheduler::Slurm)
        .is_err());
    explicit_mpiexec.validate_scheduler(Scheduler::Lsf).unwrap();
    let explicit_srun = RunPlan::from_opts(&opts(&[
        "--parallel",
        "auto",
        "--nodes",
        "2",
        "--cores-per-node",
        "48",
        "--launcher",
        "srun",
    ]))
    .unwrap();
    assert!(explicit_srun.validate_scheduler(Scheduler::Lsf).is_err());
    let single = RunPlan::from_opts(&opts(&[
        "--parallel",
        "auto",
        "--nodes",
        "1",
        "--cores-per-node",
        "48",
    ]))
    .unwrap();
    for scheduler in [
        Scheduler::Bare,
        Scheduler::Slurm,
        Scheduler::Pbs,
        Scheduler::Lsf,
    ] {
        single.validate_scheduler(scheduler).unwrap();
    }
}

#[test]
fn lsf_automatic_scripts_keep_cpu_slots_separate_from_mpi_processes() {
    for (engine, preprocessors, ranks) in [
        ("rust", "rust", 2),
        ("fortran", "rust", 96),
        ("fortran", "fortran", 96),
    ] {
        let args = opts(&[
            "--parallel",
            "auto",
            "--nodes",
            "2",
            "--cores-per-node",
            "48",
            "--engine",
            engine,
            "--preprocessors",
            preprocessors,
        ]);
        let plan = RunPlan::from_opts(&args).unwrap();
        let body = job_body("/r", "eng", "/c", "/k", &plan, Scheduler::Lsf, &args).unwrap();
        let script = job::job_script(
            "/r",
            "lsf-auto",
            &body,
            &Spec {
                scheduler: Scheduler::Lsf,
                resources: plan.resources.clone(),
                name: "lsf-auto".into(),
            },
        )
        .unwrap();
        assert!(script.contains("#BSUB -n 96"), "{script}");
        assert!(script.contains("span[ptile=48]"), "{script}");
        assert!(script.contains(&format!("--ranks {ranks}")), "{script}");
        assert!(script.contains(&format!("-ppn {}", ranks / 2)), "{script}");
        assert!(
            script.contains("I_MPI_JOB_RESPECT_PROCESS_PLACEMENT=off"),
            "{script}"
        );
        assert!(script.contains("LSB_MCPU_HOSTS"), "{script}");
    }
}

#[cfg(unix)]
#[test]
fn lsf_auto_launcher_checks_real_mpi_family_allocation_and_kernel_runtime() {
    use std::os::unix::fs::PermissionsExt;
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir =
        std::env::temp_dir().join(format!("colm-lsf-launcher-{}-{unique}", std::process::id()));
    let kernels = dir.join("kernels with spaces");
    let kernel = kernels.join("preset");
    let runtime = kernels.join("_runtime");
    let bin = runtime.join("bin");
    std::fs::create_dir_all(&kernel).unwrap();
    std::fs::create_dir_all(&bin).unwrap();
    let launcher = bin.join("mpiexec");
    std::fs::write(&launcher, "#!/bin/sh\nif [ \"${QA_REQUIRE_RUNTIME:-}\" = 1 ]; then [ \"${OPAL_PREFIX:-}\" = \"$QA_RUNTIME\" ] && [ \"${PRTE_PREFIX:-}\" = \"$QA_RUNTIME\" ] && [ \"${OMPI_MCA_component_path:-}\" = \"$QA_RUNTIME/lib/openmpi\" ] || exit 2; fi\nif [ \"$1\" = --version ] && [ \"${QA_VERSION_STYLE:-}\" = intel ]; then exit 1; fi\nprintf '%s\\n' \"$QA_MPI_VERSION\"\n").unwrap();
    let info = bin.join("ompi_info");
    std::fs::write(&info, "#!/bin/sh\n[ \"${QA_LSF_COMPONENTS:-}\" = error ] && exit 2\nfor component in ras plm; do if [ \"${QA_LSF_COMPONENTS:-}\" = both ] || [ \"${QA_LSF_COMPONENTS:-}\" = \"$component\" ]; then printf 'mca:%s:lsf:version:1\\n' \"$component\"; fi; done\nexit 0\n").unwrap();
    for file in [&launcher, &info] {
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let args = opts(&[
        "--parallel",
        "auto",
        "--nodes",
        "2",
        "--cores-per-node",
        "4",
    ]);
    let plan = RunPlan::from_opts(&args).unwrap();
    let external_launcher = dir.join("external-mpiexec");
    std::fs::copy(&launcher, &external_launcher).unwrap();
    let run = |version: &str,
               components: &str,
               hosts: &str,
               extra: Option<(&str, &str)>,
               fortran: bool,
               explicit: Option<&Path>| {
        let fortran_plan = RunPlan::from_opts(&opts(&[
            "--parallel",
            "auto",
            "--nodes",
            "2",
            "--cores-per-node",
            "4",
            "--engine",
            "fortran",
            "--preprocessors",
            "fortran",
        ]))
        .unwrap();
        let script = lsf_auto_launcher(
            if fortran { &fortran_plan } else { &plan },
            kernel.to_str().unwrap(),
        );
        let mut command = Command::new("bash");
        command.args(["-c", &format!("set -e\n{script}\nprintf '%s\\n' \"$COLM_MPIEXEC\" \"$COLM_MPIEXEC_ARGS\" \"${{I_MPI_JOB_RESPECT_PROCESS_PLACEMENT:-}}\"\n")]);
        command
            .env("QA_MPI_VERSION", version)
            .env("QA_LSF_COMPONENTS", components)
            .env(
                "QA_VERSION_STYLE",
                if version.starts_with("Intel") {
                    "intel"
                } else {
                    "openmpi"
                },
            )
            .env("QA_REQUIRE_RUNTIME", if fortran { "1" } else { "0" })
            .env("QA_RUNTIME", &runtime)
            .env("LSB_MCPU_HOSTS", hosts)
            .env_remove("COLM_MPIEXEC_ARGS")
            .env_remove("HYDRA_HOST_FILE")
            .env_remove("I_MPI_JOB_RESPECT_PROCESS_PLACEMENT");
        if fortran {
            command.env_remove("COLM_MPIEXEC");
        } else {
            command.env("COLM_MPIEXEC", &launcher);
        }
        if let Some(extra) = extra {
            command.env(extra.0, extra.1);
        }
        if let Some(explicit) = explicit {
            command.env("COLM_MPIEXEC", explicit);
        }
        command.output().unwrap()
    };
    let intel = run(
        "Intel(R) MPI Library 2021.3",
        "",
        "hostA 4 hostB 4",
        None,
        false,
        None,
    );
    assert!(
        intel.status.success(),
        "{}",
        String::from_utf8_lossy(&intel.stderr)
    );
    assert!(String::from_utf8_lossy(&intel.stdout).contains("-bootstrap lsf -ppn 1\noff\n"));
    let openmpi = run(
        "mpiexec (Open MPI) 4.1.6",
        "both",
        "hostA 4 hostB 4",
        None,
        false,
        None,
    );
    assert!(
        openmpi.status.success(),
        "{}",
        String::from_utf8_lossy(&openmpi.stderr)
    );
    assert!(String::from_utf8_lossy(&openmpi.stdout)
        .contains("--map-by ppr:1:node:PE=4 --bind-to core"));
    let hydra_version = "HYDRA build details:\nVersion: 4.2.3\nLaunchers available: ssh rsh fork slurm ll lsf sge manual persist\nResource management kernels available: user slurm ll lsf sge pbs cobalt";
    let hydra = run(hydra_version, "", "hostA 4 hostB 4", None, false, None);
    assert!(
        hydra.status.success(),
        "{}",
        String::from_utf8_lossy(&hydra.stderr)
    );
    assert!(String::from_utf8_lossy(&hydra.stdout).contains("-rmk lsf -bootstrap lsf -ppn 1"));
    let hostfile = run(
        hydra_version,
        "",
        "hostA 4 hostB 4",
        Some(("HYDRA_HOST_FILE", "/different/hosts")),
        false,
        None,
    );
    assert!(!hostfile.status.success());
    assert!(String::from_utf8_lossy(&hostfile.stderr).contains("remove HYDRA_HOST_FILE"));
    for version in [
        hydra_version.replace("ll lsf sge manual", "ll lsf-other sge manual"),
        hydra_version.replace("ll lsf sge pbs", "ll other-lsf sge pbs"),
        "HYDRA build details:\nVersion: 4.2.3\nlsf exists only in descriptive text".to_owned(),
    ] {
        let output = run(&version, "", "hostA 4 hostB 4", None, false, None);
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr)
            .contains("native LSF launcher and resource-manager"));
    }
    for name in ["prte_info", "prte-info"] {
        let prte_info = bin.join(name);
        std::fs::copy(&info, &prte_info).unwrap();
        let prte = run(
            "mpiexec (Open MPI) 5.0.8",
            "both",
            "hostA 4 hostB 4",
            None,
            false,
            None,
        );
        assert!(
            prte.status.success(),
            "{}",
            String::from_utf8_lossy(&prte.stderr)
        );
        std::fs::remove_file(prte_info).unwrap();
    }
    // Open MPI 4 must query its own components even if unrelated PRTE tools are installed.
    let unrelated_prte = bin.join("prte-info");
    std::fs::write(&unrelated_prte, "#!/bin/sh\nexit 2\n").unwrap();
    std::fs::set_permissions(&unrelated_prte, std::fs::Permissions::from_mode(0o700)).unwrap();
    let bundled = run(
        "mpiexec (Open MPI) 4.1.6",
        "both",
        "hostA 4 hostB 4",
        None,
        true,
        None,
    );
    assert!(
        bundled.status.success(),
        "{}",
        String::from_utf8_lossy(&bundled.stderr)
    );
    let text = String::from_utf8(bundled.stdout).unwrap();
    assert!(text.starts_with(launcher.to_str().unwrap()));
    assert!(text.contains("--map-by ppr:4:node:PE=1 --bind-to core"));
    let explicit_bundled = run(
        "mpiexec (Open MPI) 4.1.6",
        "both",
        "hostA 4 hostB 4",
        None,
        true,
        Some(&launcher),
    );
    assert!(
        explicit_bundled.status.success(),
        "{}",
        String::from_utf8_lossy(&explicit_bundled.stderr)
    );
    let conflicting = run(
        "Intel(R) MPI Library",
        "",
        "hostA 4 hostB 4",
        None,
        true,
        Some(&external_launcher),
    );
    assert!(!conflicting.status.success());
    assert!(String::from_utf8_lossy(&conflicting.stderr)
        .contains("MPI bundled with this Fortran kernel"));
    let rust_override = run(
        "Intel(R) MPI Library",
        "",
        "hostA 4 hostB 4",
        None,
        false,
        Some(&external_launcher),
    );
    assert!(rust_override.status.success());
    assert!(String::from_utf8_lossy(&rust_override.stdout)
        .starts_with(external_launcher.to_str().unwrap()));
    for (version, components, hosts, extra, message) in [
        (
            "MPICH unrelated launcher",
            "both",
            "hostA 4 hostB 4",
            None,
            "supports Intel MPI",
        ),
        (
            "mpiexec (Open MPI) 4.1.6",
            "ras",
            "hostA 4 hostB 4",
            None,
            "native LSF allocation and launch",
        ),
        (
            "mpiexec (Open MPI) 4.1.6",
            "error",
            "hostA 4 hostB 4",
            None,
            "Cannot inspect",
        ),
        (
            "Intel(R) MPI Library",
            "",
            "hostA 8",
            None,
            "different node count",
        ),
        (
            "Intel(R) MPI Library",
            "",
            "hostA 3 hostB 5",
            None,
            "different CPU count",
        ),
        ("Intel(R) MPI Library", "", "", None, "different node count"),
        (
            "Intel(R) MPI Library",
            "",
            "hostA 4 hostB 4",
            Some(("COLM_MPIEXEC_ARGS", "-ppn 2")),
            "remove it or select manual",
        ),
    ] {
        let output = run(version, components, hosts, extra, false, None);
        assert!(
            !output.status.success(),
            "unexpected success for {version}/{components}/{hosts}"
        );
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(message),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn automatic_parallel_budget_rejects_single_point_cases() {
    let dir = std::env::temp_dir().join(format!("colm-budget-case-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("case.nml"), "&nl_colm\nDEF_CASE_NAME='site'\n/\n").unwrap();
    let plan = RunPlan::from_opts(&opts(&[
        "--parallel",
        "auto",
        "--nodes",
        "2",
        "--cores-per-node",
        "48",
    ]))
    .unwrap();
    assert!(plan
        .validate_case(&dir, None)
        .unwrap_err()
        .to_string()
        .contains("station batches"));
    std::fs::write(
        dir.join("case.nml"),
        "&nl_colm\nDEF_CASE_NAME='region'\nDEF_file_mesh='/mesh.nc'\n/\n",
    )
    .unwrap();
    plan.validate_case(&dir, None).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
    assert!(replay_remote_flag("--parallel"));
}

#[test]
fn auto_replay_reuses_the_budget_instead_of_a_conflicting_materialized_rank_count() {
    let prepared = opts(&["--engine", "rust", "--ranks", "2"]);
    let supplied = opts(&[
        "--parallel",
        "auto",
        "--nodes",
        "2",
        "--cores-per-node",
        "48",
    ]);
    let replay = replay_remote_options(&prepared, supplied.flags).unwrap();
    assert!(replay.get("--ranks").is_none());
    let plan = RunPlan::from_opts(&replay).unwrap();
    assert_eq!(
        (plan.resources.nodes, plan.resources.ranks, plan.threads),
        (2, 2, 48)
    );
    let manual = replay_remote_options(&prepared, vec![]).unwrap();
    assert_eq!(manual.get("--ranks").as_deref(), Some("2"));
    assert!(replay_remote_options(&prepared, vec![("--untrusted".into(), "1".into())]).is_err());
}

#[test]
fn auto_budget_rejects_scheduler_topology_directive_overrides() {
    let plan = |directive: &str| {
        RunPlan::from_opts(&opts(&[
            "--parallel",
            "auto",
            "--nodes",
            "1",
            "--cores-per-node",
            "48",
            "--directive",
            directive,
        ]))
        .unwrap()
    };
    for directive in [
        "--nodes=4",
        "--ntasks 9",
        "--cpus-per-task=2",
        "--ntasks-per-node=3",
        "-N2",
        "-n 8",
        "-c4",
        "--constraint=cpu --nodes=3",
    ] {
        assert!(
            plan(directive)
                .validate_scheduler(Scheduler::Slurm)
                .is_err(),
            "{directive}"
        );
    }
    for directive in [
        "--constraint=cpu",
        "--hint=nomultithread",
        "--account=project",
    ] {
        plan(directive)
            .validate_scheduler(Scheduler::Slurm)
            .unwrap();
    }
    assert!(plan("-l select=4:ncpus=48")
        .validate_scheduler(Scheduler::Pbs)
        .is_err());
    assert!(plan("-n 200").validate_scheduler(Scheduler::Lsf).is_err());
    let manual = RunPlan::from_opts(&opts(&["--directive", "--nodes=4"])).unwrap();
    manual.validate_scheduler(Scheduler::Slurm).unwrap();
}

#[test]
fn every_srun_step_gets_the_allocated_cpu_count_including_pure_fortran() {
    for (engine, preprocessors) in [
        ("rust", "rust"),
        ("fortran", "rust"),
        ("fortran", "fortran"),
    ] {
        let args = opts(&[
            "--engine",
            engine,
            "--preprocessors",
            preprocessors,
            "--ranks",
            "4",
            "--nodes",
            "2",
            "--threads",
            "6",
            "--cpus",
            "8",
        ]);
        let plan = RunPlan::from_opts(&args).unwrap();
        let body = job_body("/r", "eng", "/c", "/k", &plan, Scheduler::Slurm, &args).unwrap();
        let script = job::job_script(
            "/r",
            "j",
            &body,
            &Spec {
                scheduler: Scheduler::Slurm,
                resources: plan.resources.clone(),
                name: "step-cpus".into(),
            },
        )
        .unwrap();
        assert!(script.contains("#SBATCH --cpus-per-task=8"), "{script}");
        assert!(script.contains("COLM_MPIEXEC_ARGS=\"--nodes=2 --ntasks-per-node=2 --cpus-per-task=8 --distribution=block:block\""), "{script}");
        assert!(script.contains("RAYON_NUM_THREADS=6"), "{script}");
    }
}

#[test]
fn operator_stop_requires_confirmation_expected_job_and_packed_record_before_ssh() {
    let (fixture, mut pending) = PendingFixture::new("operator-stop");
    let mut options = fixture.retry();
    assert!(cmd_confirm_stopped(&options)
        .unwrap_err()
        .to_string()
        .contains("explicit confirmation"));
    options
        .flags
        .push(("--confirmed-stopped".into(), "1".into()));
    options.flags.push(("--job".into(), "wrong-job".into()));
    std::fs::write(
        fixture.0.join(RECORD),
        serde_json::to_vec(&pending.record).unwrap(),
    )
    .unwrap();
    assert!(cmd_confirm_stopped(&options)
        .unwrap_err()
        .to_string()
        .contains("recorded job changed"));
    options.flags.last_mut().unwrap().1 = pending.record.job.clone();
    assert!(cmd_confirm_stopped(&options)
        .unwrap_err()
        .to_string()
        .contains("only packed stations"));
    pending.record.scheduler = "slurm-pack".into();
    std::fs::write(
        fixture.0.join(RECORD),
        serde_json::to_vec(&pending.record).unwrap(),
    )
    .unwrap();
    assert!(cmd_confirm_stopped(&options)
        .unwrap_err()
        .to_string()
        .contains("scheduler job ID is missing"));
}

#[test]
fn remote_read_rejects_record_identity_drift_before_ssh() {
    let (fixture, pending) = PendingFixture::new("remote-read-expected-identity");
    std::fs::write(
        fixture.0.join(RECORD),
        serde_json::to_vec(&pending.record).unwrap(),
    )
    .unwrap();
    let case_str = fixture.0.to_string_lossy().into_owned();

    let matching_opts = Opts {
        positional: vec![case_str.clone()],
        flags: vec![
            ("--command".into(), "cdr-summary".into()),
            ("--expected-host".into(), pending.record.host.clone()),
            ("--expected-job".into(), pending.record.job.clone()),
            (
                "--expected-remote-case".into(),
                format!("{}/", pending.record.remote_case),
            ),
        ],
    };
    verify_expected_read_record(&pending.record, &matching_opts).unwrap();

    for (flag, wrong_value, needle) in [
        ("--expected-host", "other-host", "record host changed"),
        ("--expected-job", "other-job", "record job changed"),
        (
            "--expected-remote-case",
            "/remote/cases/other",
            "record remote_case changed",
        ),
    ] {
        let mut flags = vec![
            ("--command".into(), "cdr-summary".into()),
            ("--expected-host".into(), pending.record.host.clone()),
            ("--expected-job".into(), pending.record.job.clone()),
            (
                "--expected-remote-case".into(),
                pending.record.remote_case.clone(),
            ),
        ];
        if let Some((_, value)) = flags.iter_mut().find(|(k, _)| k == flag) {
            *value = wrong_value.into();
        }
        let err = cmd_read(&Opts {
            positional: vec![case_str.clone()],
            flags,
        })
        .unwrap_err()
        .to_string();
        assert!(err.contains(needle), "for {flag}, got: {err}");
    }
}

#[test]
fn remote_only_inventory_does_not_advertise_cleanup_before_local_checks() {
    let mut result = json!({"engines": [
        {"id": "source", "can_clean": true, "protected_reasons": []},
        {"id": "busy", "can_clean": false, "protected_reasons": ["active job"]}
    ]});
    mark_remote_inventory(&mut result).unwrap();
    assert_eq!(result["local_versions_checked"], false);
    for item in result["engines"].as_array().unwrap() {
        assert!(item.get("can_clean").is_none());
    }
    assert_eq!(result["engines"][1]["protected_reasons"][0], "active job");
}
