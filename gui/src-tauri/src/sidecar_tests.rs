use super::*;

#[test]
fn run_history_distinguishes_signal_failure_from_explicit_cancellation() {
    assert_eq!(run_history_status(&Ok((-1, false))), "failed");
    assert_eq!(run_history_status(&Ok((143, true))), "cancelled");
    assert_eq!(run_history_status(&Ok((-1, true))), "cancelled");
    assert_eq!(run_history_status(&Ok((0, false))), "succeeded");
}

#[test]
fn run_arguments_forward_plain_mpi_rank_count() {
    let args = run_args("/case", "/kernel", false, None, 8, None, None).expect("args");
    assert_eq!(
        args.windows(2).find(|pair| pair[0] == "--ranks"),
        Some(&["--ranks".into(), "8".into()][..])
    );
    assert!(!args
        .iter()
        .any(|arg| matches!(arg.as_str(), "master" | "io" | "worker")));
}

#[test]
fn batch_parallelism_accounts_for_ranks_per_case() {
    assert_eq!(batch_width(8, 12, 4), 3);
    assert_eq!(batch_width(8, 12, 1), 8);
}

#[test]
fn concurrent_rust_cases_split_the_cores_as_threads() {
    assert_eq!(threads_per_case(16, 4), 4);
    assert_eq!(threads_per_case(16, 3), 5);
    assert_eq!(threads_per_case(4, 8), 1);
    assert_eq!(threads_per_case(16, 1), 16);
    assert_eq!(threads_per_case(16, 0), 16);
}

#[test]
fn spatial_grid_dimensions_reject_partial_global_cells() {
    assert_eq!(grid_dimensions(0.5, 0.25).unwrap(), (720, 720));
    assert!(grid_dimensions(7.0, 0.5).is_err());
    assert!(grid_dimensions(0.0, 0.5).is_err());
    assert!(grid_dimensions(f64::MIN_POSITIVE, 0.5).is_err());
}

#[test]
fn existing_mesh_is_only_accepted_for_unstructured_cases() {
    assert_eq!(
        existing_unstructured_mesh("unstructured", Some("/data/PearlRiver.nc".into())).unwrap(),
        Some("/data/PearlRiver.nc".into())
    );
    assert!(existing_unstructured_mesh("unstructured", None).is_err());
    assert!(existing_unstructured_mesh("latlon", Some("/data/mesh.nc".into())).is_err());
}

#[test]
fn development_prefers_the_workspace_cli_over_a_stale_staged_sidecar() {
    let sibling = std::path::PathBuf::from("/app");
    let candidates = cli_candidates(Some(sibling.clone()));
    let staged = sibling.join(exe_name());
    let staged_position = candidates.iter().position(|path| path == &staged).unwrap();
    let workspace_position = candidates
        .iter()
        .position(|path| path.ends_with(format!("target/debug/{}", exe_name())))
        .unwrap();
    if cfg!(debug_assertions) {
        assert!(workspace_position < staged_position);
    } else {
        assert!(staged_position < workspace_position);
    }
}

#[test]
fn development_prefers_repository_kernels_over_stale_staged_resources() {
    let resource = std::path::PathBuf::from("/staged");
    let roots = kernel_roots(Some(resource.clone()));
    let staged = resource.join("kernels");
    let staged_position = roots.iter().position(|root| root == &staged).unwrap();
    let repository_position = roots
        .iter()
        .position(|root| root.ends_with("../../kernels"))
        .unwrap();
    if cfg!(debug_assertions) {
        assert!(repository_position < staged_position);
    } else {
        assert!(staged_position < repository_position);
    }
}

#[test]
fn crop_wizard_fields_enable_crop_site_auditing() {
    let fields = [crate::config::FieldChange {
        path: "DEF_TUNING_CROP_PLANTING_DAY".into(),
        value: "120".into(),
    }];
    assert!(is_crop_case(&fields));
    assert!(!is_crop_case(&[]));
}

#[test]
fn crop_creation_checks_values_and_last_assignment() {
    for (path, value, expected) in [
        ("DEF_TUNING_CROP_PLANTING_DAY", "0.", false),
        ("DEF_TUNING_CROP_PLANTING_DAY", "1.2D2", true),
        ("DEF_USE_CROP", ".true.", true),
        ("DEF_USE_IRRIGATION", ".true.", true),
        ("DEF_USE_CROP", ".false.", false),
    ] {
        assert_eq!(
            is_crop_case(&[crate::config::FieldChange {
                path: path.into(),
                value: value.into(),
            }]),
            expected
        );
    }
    assert!(!is_crop_case(&[
        crate::config::FieldChange {
            path: "DEF_USE_CROP".into(),
            value: ".true.".into()
        },
        crate::config::FieldChange {
            path: "def_use_crop".into(),
            value: ".false.".into()
        },
    ]));
}

#[test]
fn bgc_case_requires_its_runtime_inputs() {
    let mut fields = vec![crate::config::FieldChange {
        path: "DEF_USE_BGC".into(),
        value: ".true.".into(),
    }];
    assert!(validate_bgc_runtime(None, &fields)
        .unwrap_err()
        .contains("运行时数据目录"));

    let root = std::env::temp_dir().join(format!("colm-bgc-runtime-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let ndep = root
        .join("ndep")
        .join("fndep_colm_hist_simyr1849-2006_1.9x2.5_c100428.nc");
    std::fs::create_dir_all(ndep.parent().unwrap()).unwrap();
    std::fs::write(&ndep, []).unwrap();
    assert!(validate_bgc_runtime(root.to_str(), &fields)
        .unwrap_err()
        .contains("硝化数据"));

    fields.push(crate::config::FieldChange {
        path: "DEF_USE_NITRIF".into(),
        value: ".false.".into(),
    });
    assert!(validate_bgc_runtime(root.to_str(), &fields).is_ok());
    fields.pop();
    for family in ["CONC_O2_UNSAT", "O2_DECOMP_DEPTH_UNSAT"] {
        let dir = root.join("nitrif").join(family);
        std::fs::create_dir_all(&dir).unwrap();
        for layer in 1..=10 {
            std::fs::write(dir.join(format!("{family}_l{layer:02}.nc")), []).unwrap();
        }
    }
    assert!(validate_bgc_runtime(root.to_str(), &fields).is_ok());

    fields.push(crate::config::FieldChange {
        path: "DEF_NDEP_FREQUENCY".into(),
        value: "2".into(),
    });
    assert!(validate_bgc_runtime(root.to_str(), &fields)
        .unwrap_err()
        .contains("fndep_colm_monthly.nc"));
    std::fs::write(root.join("ndep/fndep_colm_monthly.nc"), []).unwrap();
    assert!(validate_bgc_runtime(root.to_str(), &fields).is_ok());
    fields.pop();

    fields.push(crate::config::FieldChange {
        path: "DEF_USE_FIRE".into(),
        value: ".true.".into(),
    });
    assert!(validate_bgc_runtime(root.to_str(), &fields)
        .unwrap_err()
        .contains("abm_colm_double_fillcoast.nc"));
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
    assert!(validate_bgc_runtime(root.to_str(), &fields).is_ok());
    fields.pop();

    fields.push(crate::config::FieldChange {
        path: "DEF_TUNING_CROP_PLANTING_DAY".into(),
        value: "120".into(),
    });
    assert!(
        validate_bgc_runtime(root.to_str(), &fields).is_ok(),
        "colm-cli new supplies the disabled CROP-management defaults"
    );
    fields.pop();

    fields.extend([
        crate::config::FieldChange {
            path: "DEF_TUNING_CROP_PLANTING_DAY".into(),
            value: "0".into(),
        },
        crate::config::FieldChange {
            path: "DEF_USE_FERT".into(),
            value: ".true.".into(),
        },
        crate::config::FieldChange {
            path: "DEF_FERT_SOURCE".into(),
            value: "1".into(),
        },
    ]);
    assert!(
        validate_bgc_runtime(root.to_str(), &fields).is_ok(),
        "zero planting day and fertilizer alone do not activate crop"
    );
    fields.push(crate::config::FieldChange {
        path: "DEF_USE_CROP".into(),
        value: ".true.".into(),
    });
    assert!(validate_bgc_runtime(root.to_str(), &fields)
        .unwrap_err()
        .contains("播种日期运行时目录缺少数据"));
    std::fs::create_dir_all(root.join("crop")).unwrap();
    std::fs::write(root.join("crop/plantdt-colm-64cfts-rice2_fillcoast.nc"), []).unwrap();
    assert!(validate_bgc_runtime(root.to_str(), &fields)
        .unwrap_err()
        .contains("fertnitro_fillcoast.nc"));
    std::fs::write(root.join("crop/fertnitro_fillcoast.nc"), []).unwrap();
    assert!(validate_bgc_runtime(root.to_str(), &fields).is_ok());
    fields.truncate(1);

    fields.extend([
        crate::config::FieldChange {
            path: "DEF_TUNING_CROP_PLANTING_DAY".into(),
            value: "120".into(),
        },
        crate::config::FieldChange {
            path: "DEF_USE_FERT".into(),
            value: ".false.".into(),
        },
        crate::config::FieldChange {
            path: "DEF_USE_IRRIGATION".into(),
            value: ".true.".into(),
        },
        crate::config::FieldChange {
            path: "DEF_IRRIGATION_ALLOCATION".into(),
            value: "1".into(),
        },
    ]);
    assert!(validate_bgc_runtime(root.to_str(), &fields)
        .unwrap_err()
        .contains("surfdata_irrigation_method_96x144.nc"));
    std::fs::write(root.join("crop/surfdata_irrigation_method_96x144.nc"), []).unwrap();
    assert!(validate_bgc_runtime(root.to_str(), &fields).is_ok());

    fields.last_mut().unwrap().value = "3".into();
    assert!(validate_bgc_runtime(root.to_str(), &fields)
        .unwrap_err()
        .contains("surfdata_irrigation_allocation.nc"));
    std::fs::write(root.join("crop/surfdata_irrigation_allocation.nc"), []).unwrap();
    assert!(validate_bgc_runtime(root.to_str(), &fields).is_ok());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_progress_line_is_parsed_into_step_and_date() {
    // 实测格式：`TIMESTEP = 1 | DATE = 2008-01-01-00000`，
    // 末段是 YYYY-MM-DD-SSSSS（当天秒数）。日期原样传，不在这里解释。
    let p = parse_progress(" TIMESTEP = 1 | DATE = 2008-01-01-00000").expect("parses");
    assert_eq!(p.step, 1);
    assert_eq!(p.date, "2008-01-01-00000");
    let p = parse_progress("TIMESTEP = 528 | DATE = 2008-01-11-84600").expect("parses");
    assert_eq!(p.step, 528);
}

#[test]
fn an_ordinary_line_is_not_progress() {
    assert!(parse_progress(" CoLM Execution Completed.").is_none());
    assert!(parse_progress(" Note: something changed").is_none());
    assert!(parse_progress("").is_none());
}

#[test]
fn rangecheck_chatter_is_dropped_but_its_alarms_are_not() {
    // 85% 的日志是这种行。丢掉它们是安全的**只因为**越界时同一行尾部会
    // 追加 ` with NAN` / ` Out of Range!`，而那两句是 colm-kernel 的失败标记。
    // 若把带告警的那种也丢了，一次带 NaN 的运行在界面上就完全看不出来。
    let quiet = " Check vector data:    lakedepth    [m]      is in (    0.1000000000E+00,    0.1000000000E+00)";
    assert!(is_rangecheck_noise(quiet));

    let nan =
        " Check vector data:    t_soisno     [K]      is in (    0.1E+00,    0.1E+00) with NAN";
    let oor = " Check vector data:    wliq_soisno  [kg/m2]  is in (   -0.1E+03,    0.1E+03) Out of Range!";
    assert!(!is_rangecheck_noise(nan), "an alarm must reach the log");
    assert!(!is_rangecheck_noise(oor), "an alarm must reach the log");
}

#[test]
fn other_lines_survive_the_filter() {
    for l in [
        " CoLM Execution Completed.",
        " Note: DEF_USE_VariablySaturatedFlow is automaticlly set to .true.",
        " Warning: energy balance violation    1.23      10",
        "  mksrfdata  ok",
    ] {
        assert!(!is_rangecheck_noise(l), "{l}");
        assert!(parse_progress(l).is_none(), "{l}");
    }
}

#[test]
fn the_executable_name_follows_the_platform() {
    let n = exe_name();
    if cfg!(windows) {
        assert!(n.ends_with(".exe"));
    } else {
        assert!(!n.contains('.'));
    }
}

#[test]
fn a_blank_line_carries_nothing_and_is_dropped() {
    // 实测：丢掉 RangeCheck 之后剩的 5330 行里 2644 行是空行 —— 一半的
    // 环形缓冲区容量会被它们占掉，而它们什么也不说明。
    // 这不是按文本猜价值，是「空的就是空的」。
    for l in ["", "   ", "\t"] {
        assert!(l.trim().is_empty());
        assert!(!is_rangecheck_noise(l));
        assert!(parse_progress(l).is_none());
    }
}

#[test]
fn it_tells_a_spinup_step_from_a_normal_one() {
    // CoLM.F90:749 与 :747 是两条不同的 format 语句。只认前者的话，
    // 预热行的整段尾巴会留在 `date` 里 —— 实测变成
    // "2008-01-01-00000 Spinup (cycle 1 of 3)"。不崩，但界面分不出正在预热，
    // 进度条还会跨轮次单调增长而看不出重来过。
    let p = parse_progress("TIMESTEP = 1 | DATE = 2008-01-01-00000").unwrap();
    assert_eq!(
        (p.step, p.date.as_str(), p.spinup),
        (1, "2008-01-01-00000", None)
    );

    let p = parse_progress("TIMESTEP = 7 | DATE = 2008-01-01-10800 Spinup (cycle 2 of 3)").unwrap();
    assert_eq!(p.step, 7);
    assert_eq!(p.date, "2008-01-01-10800", "日期不该混进轮次计数");
    assert_eq!(p.spinup, Some((2, 3)));
}

#[test]
fn the_stage_marker_is_ours_and_does_not_collide() {
    // 标记由 colm-cli 自己打。实测 CoLM 的 34180 行输出里没有一行以 `===`
    // 开头，也没有一处出现 `colm-stage` —— 所以不必去认 CoLM 的措辞，
    // 而那正是要避免的：上游把 automatically 拼成 automaticlly 已经教过一次。
    assert_eq!(
        parse_stage("=== colm-stage mksrfdata begin ==="),
        Some(("mksrfdata".into(), "begin".into()))
    );
    assert_eq!(
        parse_stage("=== colm-stage colm failed ==="),
        Some(("colm".into(), "failed".into()))
    );
    // CoLM 自己的输出一行都不该被认成标记
    for l in [
        "TIMESTEP = 1 | DATE = 2008-01-01-00000",
        " Note: DEF_USE_VariablySaturatedFlow is automaticlly set to .true.",
        "=== something else ===",
    ] {
        assert_eq!(parse_stage(l), None, "{l:?} 不该被认成阶段标记");
    }
}

#[test]
fn every_run_event_says_which_case_it_came_from() {
    // 批量跑 90 个站点时，事件是全局广播的 —— 没有这个字段，前端收到的是
    // 一锅粥。加字段而不是改事件名：三个 listen 是 check-gui 守着的接口。
    let p = Progress {
        run_id: "run-1".into(),
        case: "/tmp/a".into(),
        stage: "colm".into(),
        step: 1,
        total_steps: 48,
        date: "2008-01-01-00000".into(),
        spinup: None,
    };
    let json = serde_json::to_string(&p).unwrap();
    assert!(json.contains("\"case\":\"/tmp/a\""));
    assert!(json.contains("\"run_id\":\"run-1\""));
    assert!(json.contains("\"total_steps\":48"));
    let d = Done {
        run_id: "run-1".into(),
        case: "/tmp/a".into(),
        requested_stage: Some("mkinidata".into()),
        code: 0,
        total: 10,
        dropped: 3,
        reason: None,
        cancelled: false,
    };
    let done_json = serde_json::to_string(&d).unwrap();
    assert!(done_json.contains("\"case\""));
    assert!(done_json.contains("\"requested_stage\":\"mkinidata\""));
    assert!(done_json.contains("\"cancelled\":false"));
    let l = Lines {
        run_id: "run-1".into(),
        case: "/tmp/a".into(),
        lines: vec!["x".into()],
    };
    let s = serde_json::to_string(&l).unwrap();
    assert!(s.contains("\"case\"") && s.contains("\"lines\""), "{s}");
    let m = StageMark {
        run_id: "run-1".into(),
        case: "/tmp/a".into(),
        stage: "colm".into(),
        state: "ok".into(),
    };
    assert!(serde_json::to_string(&m)
        .unwrap()
        .contains("\"stage\":\"colm\""));
}

#[test]
fn cancellation_covers_a_batch_case_before_it_spawns() {
    let processes = RunProcesses::default();
    let case = "/tmp/queued".to_string();
    processes.prepare(std::slice::from_ref(&case)).unwrap();
    assert_eq!(processes.cancel(Some(vec![case.clone()])).unwrap(), 1);
    assert!(processes.take_cancelled(&case).unwrap());
    assert!(!processes.take_cancelled(&case).unwrap());
}

#[test]
fn one_batch_cannot_schedule_the_same_case_twice() {
    let processes = RunProcesses::default();
    let case = "/tmp/duplicate".to_string();
    let error = processes.prepare(&[case.clone(), case]).unwrap_err();
    assert!(error.to_lowercase().contains("duplicate case"), "{error}");
}

#[test]
fn cancellation_wins_the_spawn_registration_race() {
    let processes = RunProcesses::default();
    let case = "/tmp/racing".to_string();
    processes.prepare(std::slice::from_ref(&case)).unwrap();
    processes.cancel(Some(vec![case.clone()])).unwrap();
    assert!(!processes.remember(&case, u32::MAX).unwrap());
    assert!(processes.forget(&case).unwrap());
}

#[test]
fn a_study_cancel_can_identify_the_scheduler_it_killed() {
    let processes = RunProcesses::default();
    let key = study_process_key("/tmp/study");
    processes.prepare(std::slice::from_ref(&key)).unwrap();
    assert!(processes.remember(&key, 42).unwrap());
    assert_eq!(processes.running_pid(&key).unwrap(), Some(42));
    processes.forget(&key).unwrap();
    assert_eq!(processes.running_pid(&key).unwrap(), None);
}

#[test]
fn study_process_keys_normalize_equivalent_paths() {
    let suffix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "colm-study-process-key-{}-{suffix}",
        std::process::id()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let plain = study_process_key(root.to_str().unwrap());
    let slash = study_process_key(&format!("{}/", root.display()));
    assert_eq!(plain, slash);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn sidecar_failures_are_persisted_in_the_study_log() {
    let root = std::env::temp_dir().join(format!(
        "colm-study-sidecar-log-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    append_study_event(
        root.to_str().unwrap(),
        &serde_json::json!({"kind":"study_failed","reason":"signal: 9"}),
    );
    let event: serde_json::Value = serde_json::from_str(
        std::fs::read_to_string(root.join("study.log"))
            .unwrap()
            .trim(),
    )
    .unwrap();
    assert_eq!(event["reason"], "signal: 9");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn cancelling_a_finished_case_does_not_poison_its_next_run() {
    let processes = RunProcesses::default();
    let case = "/tmp/finished".to_string();
    assert_eq!(processes.cancel(Some(vec![case.clone()])).unwrap(), 0);
    processes.prepare(std::slice::from_ref(&case)).unwrap();
    assert!(!processes.take_cancelled(&case).unwrap());
}

#[cfg(unix)]
#[test]
fn cancellation_terminates_the_sidecar_and_its_child_process_group() {
    let processes = RunProcesses::default();
    let key = "/tmp/process-tree".to_string();
    processes.prepare(std::slice::from_ref(&key)).unwrap();
    let mut child = colm_kernel::run::top_level_sidecar(&mut std::process::Command::new("sh"))
        .args(["-c", "sleep 30 & wait"])
        .spawn()
        .unwrap();
    let pid = child.id();
    assert!(processes.remember(&key, pid).unwrap());
    assert_eq!(processes.cancel(Some(vec![key.clone()])).unwrap(), 1);
    child.wait().unwrap();
    assert!(
        !process_group_alive(pid),
        "process group {pid} survived cancellation"
    );
    assert!(processes.forget(&key).unwrap());
}

#[test]
fn a_failed_run_says_why_not_just_the_exit_code() {
    // 退出码 1 对用户什么都没说。真正的原因在 `colm-cli` 的 stderr 上 ——
    // 而那条管道原来是 `piped()` 了却从来没人读，于是原因被丢掉，
    // 界面只剩「失败（退出码 1）」。实测踩过：真实原因是
    // `Forcing does not cover simulation period!`。
    let err = vec![
        "Error: 阶段 colm 失败".to_string(),
        "Caused by:".to_string(),
        "    Forcing does not cover simulation period!".to_string(),
    ];
    let why = failure_reason(&err).expect("有 stderr 就该有原因");
    assert!(why.contains("Forcing does not cover"), "{why}");

    // 空 stderr 不能编出一个原因来 —— 那比不说更误导。
    assert_eq!(failure_reason(&[]), None);
    assert_eq!(failure_reason(&["   ".to_string()]), None);
}

#[test]
fn requested_batch_cpu_count_is_bounded_by_the_machine() {
    assert_eq!(batch_width(0, 8, 1), 1);
    assert_eq!(batch_width(4, 8, 1), 4);
    assert_eq!(batch_width(99, 8, 1), 8);
    assert_eq!(batch_width(4, 0, 1), 1);
}

#[test]
fn evaluation_plan_forwards_case_obs_and_kernel() {
    assert_eq!(
        evaluation_plan_args("/case".into(), "/obs.nc".into(), "/kernel".into()),
        [
            "evaluation-plan",
            "/case",
            "--obs",
            "/obs.nc",
            "--kernel",
            "/kernel",
        ]
    );
}

#[test]
fn selected_evaluation_variables_are_forwarded_individually() {
    let args = metrics_args(
        "/case".into(),
        "/obs.nc".into(),
        0,
        false,
        true,
        Some(vec!["Rnet".into(), "GPP".into(), "NEE".into()]),
        None,
        None,
        None,
    );
    let pairs = args
        .windows(2)
        .filter(|window| window[0] == "--pairs-var")
        .map(|window| window[1].as_str())
        .collect::<Vec<_>>();
    assert_eq!(pairs, ["Rnet", "GPP", "NEE"]);
}

#[test]
fn evaluation_date_window_is_forwarded_as_half_open_unix_bounds() {
    let args = metrics_args(
        "/case".into(),
        "/obs.nc".into(),
        0,
        false,
        true,
        None,
        None,
        Some(1_600_000_000),
        Some(1_700_000_000),
    );
    assert!(args.windows(2).any(|pair| pair == ["--from", "1600000000"]));
    assert!(args.windows(2).any(|pair| pair == ["--to", "1700000000"]));
}

#[test]
fn batch_summary_distinguishes_success_from_attempted() {
    let summary = BatchSummary {
        total: 4,
        succeeded: 3,
        failed: 1,
    };
    let json = serde_json::to_string(&summary).unwrap();
    assert_eq!(json, r#"{"total":4,"succeeded":3,"failed":1}"#);
}

#[test]
fn a_requested_stage_is_forwarded_to_the_cli_without_changing_full_runs() {
    assert_eq!(
        run_args("/case", "/kernel", false, Some("mksrfdata"), 1, None, None).unwrap(),
        [
            "run",
            "/case",
            "--kernel",
            "/kernel",
            "--stream",
            "1",
            "--ranks",
            "1",
            "--stage",
            "mksrfdata",
        ]
    );
    assert_eq!(
        run_args("/case", "/kernel", true, None, 1, None, None).unwrap(),
        ["run", "/case", "--kernel", "/kernel", "--stream", "1", "--ranks", "1", "--force", "1",]
    );
    assert!(run_args("/case", "/kernel", false, Some("unknown"), 1, None, None).is_err());
}

#[test]
fn study_run_always_uses_streaming_ndjson() {
    let args = study_run_args(
        "/study".into(),
        "/kernel".into(),
        false,
        Some(4),
        Some(true),
        None,
    );
    assert_eq!(
        args,
        [
            "study-run",
            "/study",
            "--kernel",
            "/kernel",
            "--stream",
            "1",
            "--jobs",
            "4",
            "--retry-failed",
            "1",
        ]
    );

    let args = study_run_args("/study".into(), "  ".into(), true, None, None, None);
    assert_eq!(args, ["study-run", "/study", "--stream", "1"]);
}

#[test]
fn study_apply_preview_forwards_member_without_output_path() {
    assert_eq!(
        study_apply_preview_args("/study".into(), "best".into()),
        ["study-apply-preview", "/study", "--member", "best"]
    );
    assert_eq!(
        study_apply_args("/study".into(), "m000001".into(), "/out".into()),
        [
            "study-apply",
            "/study",
            "--member",
            "m000001",
            "--out",
            "/out"
        ]
    );
}

#[test]
fn study_events_are_strict_json_lines() {
    let event = parse_study_event_line(r#"{"type":"task_done","member":"m000001"}"#).unwrap();
    assert_eq!(event["type"], "task_done");
    assert_eq!(event["member"], "m000001");
    assert!(parse_study_event_line("not json").is_none());
    assert!(parse_study_event_line("   ").is_none());
}

#[test]
fn only_raw_study_task_logs_are_suppressed_from_the_gui() {
    let log = serde_json::json!({"kind":"task_log","line":"TIMESTEP = 1"});
    let done = serde_json::json!({"kind":"task_done","member":"m000001"});
    assert!(is_study_task_log(&log));
    assert!(!is_study_task_log(&done));
}

#[test]
fn study_task_logs_are_forwarded_at_a_bounded_rate() {
    let start = Instant::now();
    let mut last = None;
    assert!(should_forward_study_task_log(&mut last, start));
    assert!(!should_forward_study_task_log(
        &mut last,
        start + EMIT_INTERVAL / 2
    ));
    assert!(should_forward_study_task_log(
        &mut last,
        start + EMIT_INTERVAL
    ));
}

#[test]
fn shutdown_marks_pending_runs_as_cancelled() {
    let processes = RunProcesses::default();
    let key = "/tmp/shutdown-pending".to_string();
    processes.prepare(std::slice::from_ref(&key)).unwrap();
    assert_eq!(processes.cancel_on_shutdown().unwrap(), 1);
    assert!(processes.take_cancelled(&key).unwrap());
}

#[test]
fn study_spec_temp_names_are_unique_and_json_suffixed() {
    let a = write_temp_study_spec("{}").unwrap();
    let b = write_temp_study_spec("{}").unwrap();
    assert_ne!(a, b);
    assert_eq!(a.extension().and_then(|s| s.to_str()), Some("json"));
    assert!(a
        .file_name()
        .unwrap()
        .to_string_lossy()
        .starts_with("colm-study-"));
    std::fs::remove_file(a).unwrap();
    std::fs::remove_file(b).unwrap();
}

#[test]
fn contextual_study_rows_keep_catalog_id_and_pft_index() {
    let descriptor = colm_case::parameters::all()
        .iter()
        .find(|descriptor| descriptor.id == "pft:DEF_PFT_VMAX25")
        .unwrap();
    let row = study_row(
        descriptor,
        "pft-type",
        crate::config::ParameterScopeInstance {
            kind: "pft-type".into(),
            scheme: None,
            index: Some(2),
            type_name: Some("needleleaf evergreen temperate tree".into()),
            process_file: None,
        },
        45.0,
    )
    .unwrap();
    assert_eq!(row.id, "pft:DEF_PFT_VMAX25");
    assert_eq!(row.scope_instance.index, Some(2));
    assert_eq!(row.default, 45.0);
    assert_eq!(row.min, Some(0.0));
}

#[test]
fn engine_is_forwarded_only_when_chosen_and_must_be_known() {
    let args = run_args("/case", "/kernel", false, None, 1, Some("fortran"), None).unwrap();
    assert!(args.ends_with(&["--engine".to_string(), "fortran".to_string()]));
    let args = run_args("/case", "/kernel", false, None, 1, None, None).unwrap();
    assert!(!args.iter().any(|arg| arg == "--engine"));
    assert!(run_args("/case", "/kernel", false, None, 1, Some("auto"), None).is_err());
    let args = study_run_args(
        "/s".into(),
        "/k".into(),
        true,
        None,
        None,
        Some("rust".into()),
    );
    assert!(args.ends_with(&["--engine".to_string(), "rust".to_string()]));
}

#[test]
fn stage_headings_name_the_step_in_plain_words() {
    assert_eq!(
        stage_heading("input-check"),
        "──── 检查实际输入（input-check）────"
    );
    assert_eq!(
        stage_heading("input-verify"),
        "──── 核验运行输入（input-verify）────"
    );
    assert_eq!(
        super::stage_heading("mksrfdata"),
        "──── 制作地表数据（mksrfdata）────"
    );
    assert_eq!(super::stage_heading("colm"), "──── 模拟（colm）────");
    assert_eq!(super::stage_heading("other"), "──── other ────");
}

#[test]
fn hybrid_commands_forward_case_kernel_and_install_options() {
    assert_eq!(
        hybrid_check_args("/case".into(), "/kernel".into(), None, None).unwrap(),
        ["hybrid-check", "/case", "--kernel", "/kernel"]
    );
    let revision = colm_model::VersionRef {
        id: "old-workspace".into(),
        revision: 1,
    };
    let selected = hybrid_check_args(
        "/case".into(),
        "/kernel".into(),
        Some(&revision),
        Some("fortran"),
    )
    .unwrap();
    assert_eq!(
        &selected[..4],
        ["model-hybrid-check", "/case", "--kernel", "/kernel"]
    );
    assert!(selected
        .windows(4)
        .any(|flags| flags == ["--model-id", "old-workspace", "--model-revision", "1"]));
    assert!(selected.ends_with(&["--preprocessors".into(), "fortran".into()]));
    assert!(hybrid_check_args(
        "/case".into(),
        "/kernel".into(),
        Some(&revision),
        Some("app")
    )
    .is_err());
    assert!(hybrid_check_args(
        "/case".into(),
        "/kernel".into(),
        Some(&colm_model::VersionRef {
            id: "old-workspace".into(),
            revision: 0
        }),
        None
    )
    .is_err());
    assert_eq!(
        hybrid_climate_args("/case".into(), "/kernel".into()),
        ["hybrid-climate", "/case", "--kernel", "/kernel"]
    );
    let args = hybrid_install_args(
        "/case".into(),
        "/m.mlp.json".into(),
        "pft".into(),
        &[" pftclass".into(), "".into(), "porsl[1] ".into()],
        &["DEF_PFT_VMAX25:10:80:sigmoid".into()],
        Some("/norm.json".into()),
        true,
    )
    .unwrap();
    assert_eq!(
        args,
        [
            "hybrid-install",
            "/case",
            "--model",
            "/m.mlp.json",
            "--slot",
            "pft",
            "--features",
            "pftclass,porsl[1]",
            "--output",
            "DEF_PFT_VMAX25:10:80:sigmoid",
            "--normalize",
            "/norm.json",
            "--force",
            "1"
        ]
    );
    let bare = hybrid_install_args(
        "/case".into(),
        "/m.onnx".into(),
        "land_class".into(),
        &["patchclass".into()],
        &["DEF_LC_VMAX25".into()],
        Some(" ".into()),
        false,
    )
    .unwrap();
    assert!(!bare.contains(&"--normalize".to_string()) && !bare.contains(&"--force".to_string()));
    assert!(hybrid_install_args(
        "/c".into(),
        "/m".into(),
        "pft".into(),
        &[" ".into()],
        &["X".into()],
        None,
        false
    )
    .is_err());
}

#[test]
fn hybrid_fit_arguments_follow_the_request() {
    let request = FitRequest {
        studies: vec!["/p/.colm/studies/s-1".into(), "/p/.colm/studies/s-2".into()],
        network: serde_json::json!({ "slot": "pft" }),
        kernel_dir: "/k".into(),
        out_dir: "/p/ai-models".into(),
        name: "vcmax-climate".into(),
        ridge: Some(0.1),
        epochs: None,
        learning_rate: None,
        weight: Some("pftfrac".into()),
    };
    let args = hybrid_fit_args(
        &request,
        "/p/ai-models/vcmax-climate.network.json",
        "/p/ai-models/vcmax-climate.mlp.json",
    )
    .unwrap();
    assert_eq!(
        args,
        [
            "hybrid-fit",
            "--studies",
            "/p/.colm/studies/s-1,/p/.colm/studies/s-2",
            "--network",
            "/p/ai-models/vcmax-climate.network.json",
            "--kernel",
            "/k",
            "--out",
            "/p/ai-models/vcmax-climate.mlp.json",
            "--ridge",
            "0.1",
            "--weight",
            "pftfrac",
        ]
    );
    // 不许没有 Study，模型名不许带路径。
    let empty = FitRequest {
        studies: vec![],
        ..request.clone()
    };
    assert!(hybrid_fit_args(&empty, "n", "m").is_err());
    let bad = FitRequest {
        name: "../x".into(),
        ..request
    };
    assert!(hybrid_fit_args(&bad, "n", "m").is_err());
}

#[test]
fn a_model_version_is_passed_only_when_it_is_not_the_official_one() {
    let args = run_args("/case", "/kernel", false, None, 1, None, Some("snow")).unwrap();
    assert!(args.windows(2).any(|w| w == ["--model-version", "snow"]));
    for version in [None, Some("official")] {
        let args = run_args("/case", "/kernel", false, None, 1, None, version).unwrap();
        assert!(!args.iter().any(|a| a == "--model-version"));
    }
    assert!(run_args("/case", "/kernel", false, None, 1, None, Some("../x")).is_err());
    assert!(run_args("/case", "/kernel", false, None, 1, None, Some("-x")).is_err());
}

#[test]
fn study_runs_only_name_a_modified_version() {
    assert!(validate_model_version(Some("snow")).is_ok());
    assert!(validate_model_version(Some("official")).is_ok());
    assert!(validate_model_version(Some("../x")).is_err());
}

#[test]
fn explicit_preprocessor_preserves_default_and_rejects_unknown_backend() {
    let mut args = vec!["run".to_string()];
    super::add_preprocessors(&mut args, None).unwrap();
    assert_eq!(args, ["run"]);
    super::add_preprocessors(&mut args, Some("fortran")).unwrap();
    assert_eq!(args, ["run", "--preprocessors", "fortran"]);
    let previous = args.clone();
    assert!(super::add_preprocessors(&mut args, Some("shell-command")).is_err());
    assert_eq!(args, previous);
}

#[test]
fn crop_detection_accepts_case_insensitive_frozen_parameter_keys() {
    assert!(super::is_crop_case(&[crate::config::FieldChange {
        path: "def_tuning_crop_planting_day".into(),
        value: "120".into(),
    }]));
}
fn verified_comparison_fixture(version: &str, observation_sha: &str) -> VerifiedStudySide {
    serde_json::from_value(serde_json::json!({
        "schema":1,
        "side":{"study":"/project/.colm/studies/a","version":version,"head":null,"status":"completed","best_member":"candidate","calibration":2.0,"validation":1.0,"baseline_calibration":3.0,"baseline_validation":2.0},
        "spec":{"kernel_dir":"/local/kernel","observations":{"site":"/local/obs.nc"},"base_cases":["site"],"parameters":["p"],"seed":1,"targets":["Qle"]},
        "input_identity":{"schema":1,"base_cases":{"site":{"schema":1,"algorithm":"sha256-full-v1","complete":true,"data_sha256":"11".repeat(32),"data_settings":{"period":"same"},"unresolved":[],"files":{"data":{"path":"/local/input.nc","sha256":"11".repeat(32),"category":"data","bytes":100},"model":{"path":"/local/model.nml","sha256":version,"category":"model","bytes":100}}}},"observations":{"site":{"path":"/local/obs.nc","sha256":observation_sha,"bytes":100,"category":"observation"}}},
        "verified":true,"notes":[]
    })).unwrap()
}

#[test]
fn study_comparison_allows_relocated_data_and_different_model_parameters() {
    let a = verified_comparison_fixture("version-a", &"aa".repeat(32));
    let mut b = verified_comparison_fixture("version-b", &"aa".repeat(32));
    b.spec["kernel_dir"] = serde_json::json!("/server/kernel");
    b.spec["observations"]["site"] = serde_json::json!("/server/obs.nc");
    b.input_identity.as_mut().unwrap()["base_cases"]["site"]["files"]["data"]["path"] =
        serde_json::json!("/server/input.nc");
    b.input_identity.as_mut().unwrap()["observations"]["site"]["path"] =
        serde_json::json!("/server/obs.nc");
    b.side.validation = Some(2.0);
    let result = compare_verified_study_sides(a, b).unwrap();
    assert_eq!(result["same_design"], true);
    assert_eq!(result["same_inputs"], true);
    assert_eq!(result["better"], "a");
    assert_eq!(result["period"], "validation");
}

#[test]
fn study_comparison_never_ranks_changed_or_unverified_evidence() {
    for change in [
        "observation",
        "data",
        "settings",
        "partial",
        "unverified",
        "design",
    ] {
        let a = verified_comparison_fixture("version-a", &"aa".repeat(32));
        let mut b = verified_comparison_fixture("version-b", &"aa".repeat(32));
        match change {
            "observation" => {
                b.input_identity.as_mut().unwrap()["observations"]["site"]["sha256"] =
                    serde_json::json!("bb".repeat(32))
            }
            "data" => {
                b.input_identity.as_mut().unwrap()["base_cases"]["site"]["data_sha256"] =
                    serde_json::json!("bb".repeat(32))
            }
            "settings" => {
                b.input_identity.as_mut().unwrap()["base_cases"]["site"]["data_settings"]
                    ["period"] = serde_json::json!("different")
            }
            "partial" => {
                b.input_identity.as_mut().unwrap()["base_cases"]["site"]["complete"] =
                    serde_json::json!(false)
            }
            "unverified" => b.verified = false,
            "design" => b.spec["seed"] = serde_json::json!(2),
            _ => unreachable!(),
        }
        b.side.validation = Some(2.0);
        let result = compare_verified_study_sides(a, b).unwrap();
        assert!(result["better"].is_null(), "{change}: {result}");
    }
}

#[test]
fn study_comparison_uses_only_finite_scores_and_labels_missing_validation() {
    let mut a = verified_comparison_fixture("version-a", &"aa".repeat(32));
    let mut b = verified_comparison_fixture("version-b", &"aa".repeat(32));
    a.side.validation = None;
    b.side.validation = None;
    a.side.calibration = Some(f64::INFINITY);
    let result = compare_verified_study_sides(a, b).unwrap();
    assert!(result["better"].is_null());
    assert_eq!(result["period"], "calibration");
    assert!(result["notes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|note| note.as_str().unwrap().contains("independent validation")));
}

#[cfg(unix)]
fn creation_test_dir(label: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "colm-create-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}

#[cfg(unix)]
#[test]
fn creation_timeout_reaps_writers_before_removing_fresh_case() {
    let dir = creation_test_dir("timeout");
    let creations = CaseCreations::default();
    let creation = CaseCreation::begin(
        &creations,
        dir.to_str().unwrap(),
        Duration::from_millis(150),
    )
    .unwrap();
    std::fs::create_dir(&dir).unwrap();
    let mut command = std::process::Command::new("sh");
    command.current_dir(&dir).args([
        "-c",
        "echo $$ > pid; (sleep 30; echo late > late-write) & wait",
    ]);
    let error = creation.capture_command(&mut command).unwrap_err();
    assert!(error.contains("超时"), "{error}");
    let pid: u32 = std::fs::read_to_string(dir.join("pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(!process_group_alive(pid));
    assert!(!dir.join("late-write").exists());
    drop(creation);
    assert!(!dir.exists());
    assert!(creations.0.inner.lock().unwrap().pending.is_empty());
}

#[cfg(unix)]
#[test]
fn creation_cancel_stops_only_its_own_process_and_blocks_later_stages() {
    let dir = creation_test_dir("cancel");
    let creations = CaseCreations::default();
    let runs = RunProcesses::default();
    runs.prepare(&["unrelated-run".into()]).unwrap();
    let creation =
        CaseCreation::begin(&creations, dir.to_str().unwrap(), Duration::from_secs(10)).unwrap();
    assert!(
        CaseCreation::begin(&creations, dir.to_str().unwrap(), Duration::from_secs(10)).is_err()
    );
    std::fs::create_dir(&dir).unwrap();
    let worker = creation.clone();
    let handle = std::thread::spawn(move || {
        worker.capture_command(std::process::Command::new("sh").args(["-c", "sleep 30 & wait"]))
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    while creations.0.running_pid(&creation.0.key).unwrap().is_none() {
        assert!(Instant::now() < deadline, "child did not start");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        creations
            .0
            .cancel(Some(vec![creation.0.key.clone()]))
            .unwrap(),
        1
    );
    assert!(handle.join().unwrap().unwrap_err().contains("取消"));
    assert!(runs
        .inner
        .lock()
        .unwrap()
        .pending
        .contains(&run_process_key("unrelated-run").unwrap()));
    assert!(creation
        .capture_command(std::process::Command::new("sh").args(["-c", "exit 0"]))
        .unwrap_err()
        .contains("取消"));
    drop(creation);
    assert!(!dir.exists());
}

#[cfg(unix)]
#[test]
fn creation_completion_keeps_outputs_and_failure_preserves_existing_directory() {
    let dir = creation_test_dir("success");
    let creations = CaseCreations::default();
    let creation =
        CaseCreation::begin(&creations, dir.to_str().unwrap(), Duration::from_secs(5)).unwrap();
    std::fs::create_dir(&dir).unwrap();
    for _ in 0..2 {
        let output = creation
            .capture_command(
                std::process::Command::new("sh")
                    .args(["-c", "printf result; printf diagnostic >&2"]),
            )
            .unwrap();
        assert_eq!(output, "result");
    }
    creation.complete().unwrap();
    drop(creation);
    assert!(dir.exists());
    std::fs::write(dir.join("existing"), "keep").unwrap();
    let existing =
        CaseCreation::begin(&creations, dir.to_str().unwrap(), Duration::from_secs(5)).unwrap();
    assert!(existing
        .capture_command(std::process::Command::new("sh").args(["-c", "echo failure >&2; exit 1"]))
        .unwrap_err()
        .contains("failure"));
    drop(existing);
    assert_eq!(
        std::fs::read_to_string(dir.join("existing")).unwrap(),
        "keep"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
#[test]
fn creation_cancel_between_steps_does_not_spawn_the_next_writer() {
    let dir = creation_test_dir("between");
    let creations = CaseCreations::default();
    let creation =
        CaseCreation::begin(&creations, dir.to_str().unwrap(), Duration::from_secs(5)).unwrap();
    std::fs::create_dir(&dir).unwrap();
    creation
        .capture_command(std::process::Command::new("sh").args(["-c", "exit 0"]))
        .unwrap();
    assert_eq!(
        creations
            .0
            .cancel(Some(vec![creation.0.key.clone()]))
            .unwrap(),
        1
    );
    let mut command = std::process::Command::new("sh");
    command
        .current_dir(&dir)
        .args(["-c", "echo unexpected > late-write"]);
    assert!(creation
        .capture_command(&mut command)
        .unwrap_err()
        .contains("取消"));
    assert!(!dir.join("late-write").exists());
    drop(creation);
    assert!(!dir.exists());
}

#[cfg(unix)]
#[test]
fn creation_drains_both_pipes_and_reaps_leftover_children() {
    let dir = creation_test_dir("pipes");
    let creations = CaseCreations::default();
    let creation =
        CaseCreation::begin(&creations, dir.to_str().unwrap(), Duration::from_secs(5)).unwrap();
    std::fs::create_dir(&dir).unwrap();
    let mut command = std::process::Command::new("sh");
    command.current_dir(&dir).args(["-c", "echo $$ > pid; i=0; while [ $i -lt 10000 ]; do printf abcdefgh; printf ijklmnop >&2; i=$((i + 1)); done; sleep 30 & exit 0"]);
    let stdout = creation.capture_command(&mut command).unwrap();
    assert_eq!(stdout.len(), 80000);
    let pid: u32 = std::fs::read_to_string(dir.join("pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(!process_group_alive(pid));
    drop(creation);
    assert!(!dir.exists());
}

#[cfg(unix)]
#[test]
fn creation_aliases_share_one_reservation_and_cancellation_key() {
    let root = creation_test_dir("aliases");
    std::fs::create_dir_all(root.join("sub")).unwrap();
    let link = root.join("alias");
    std::os::unix::fs::symlink(&root, &link).unwrap();
    let dir = root.join("new");
    let creations = CaseCreations::default();
    let creation =
        CaseCreation::begin(&creations, dir.to_str().unwrap(), Duration::from_secs(5)).unwrap();
    for alias in [root.join("sub/../new"), link.join("new")] {
        assert_eq!(
            creation_key(alias.to_str().unwrap()).unwrap(),
            creation.0.key
        );
        assert!(
            CaseCreation::begin(&creations, alias.to_str().unwrap(), Duration::from_secs(5))
                .is_err()
        );
    }
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("case.nml"), "owned").unwrap();
    let worker = creation.clone();
    let handle = std::thread::spawn(move || {
        worker.capture_command(std::process::Command::new("sh").args(["-c", "sleep 30 & wait"]))
    });
    let deadline = Instant::now() + Duration::from_secs(3);
    while creations.0.running_pid(&creation.0.key).unwrap().is_none() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        creations
            .0
            .cancel(Some(vec![
                creation_key(link.join("new").to_str().unwrap()).unwrap()
            ]))
            .unwrap(),
        1
    );
    assert!(handle.join().unwrap().unwrap_err().contains("取消"));
    assert!(creation.finish(Err("cancelled".into())).is_err());
    drop(creation);
    assert!(!dir.exists());
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[test]
fn creation_reports_cleanup_failure_and_keeps_unreaped_writer_registered() {
    let dir = creation_test_dir("cleanup-error");
    let creations = CaseCreations::default();
    let creation =
        CaseCreation::begin(&creations, dir.to_str().unwrap(), Duration::from_secs(5)).unwrap();
    // A file at the output path makes directory cleanup fail on every platform/user.
    std::fs::write(&dir, "keep").unwrap();
    let error = creation.finish(Err("cancelled".into())).unwrap_err();
    assert!(error.contains("cancelled") && error.contains("无法清理"));
    creation.0.writers_reaped.store(false, Ordering::SeqCst);
    let key = creation.0.key.clone();
    let error = creation
        .finish(Err("termination failed".into()))
        .unwrap_err();
    assert!(error.contains("创建进程未停止") && error.contains("禁止同目录重建"));
    drop(creation);
    assert!(creations.0.inner.lock().unwrap().pending.contains(&key));
    assert!(dir.is_file());
    std::fs::remove_file(dir).unwrap();
}

#[cfg(unix)]
#[test]
fn creation_cancellation_before_pid_registration_keeps_the_writer_addressable() {
    let dir = creation_test_dir("spawn-race");
    let creations = CaseCreations::default();
    let creation =
        CaseCreation::begin(&creations, dir.to_str().unwrap(), Duration::from_secs(5)).unwrap();
    let mut child = colm_kernel::run::top_level_sidecar(&mut std::process::Command::new("sh"))
        .args(["-c", "sleep 30 & wait"])
        .spawn()
        .unwrap();
    assert_eq!(
        creations
            .0
            .cancel(Some(vec![creation.0.key.clone()]))
            .unwrap(),
        1
    );
    creation.remember_child(child.id()).unwrap();
    assert_eq!(
        creations.0.running_pid(&creation.0.key).unwrap(),
        Some(child.id())
    );
    assert!(creation.check().unwrap_err().contains("取消"));
    assert!(
        CaseCreation::begin(&creations, dir.to_str().unwrap(), Duration::from_secs(5)).is_err()
    );
    // A later cancellation can still target the child after the registration race.
    assert_eq!(
        creations
            .0
            .cancel(Some(vec![creation.0.key.clone()]))
            .unwrap(),
        1
    );
    child.wait().unwrap();
    assert!(!process_group_alive(child.id()));
}

#[cfg(unix)]
#[test]
fn creation_rechecks_destination_after_reserving_it() {
    let dir = creation_test_dir("completed-before-reservation");
    let creations = CaseCreations::default();
    // A second request can pass its initial check before the first request completes.
    assert!(!dir.exists());
    let first =
        CaseCreation::begin(&creations, dir.to_str().unwrap(), Duration::from_secs(5)).unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("case.nml"), "first case").unwrap();
    first.finish(Ok(String::new())).unwrap();
    drop(first);
    let second =
        CaseCreation::begin(&creations, dir.to_str().unwrap(), Duration::from_secs(5)).unwrap();
    assert!(second
        .validate_destination(false)
        .unwrap_err()
        .contains("已经有一个算例"));
    assert!(second
        .validate_destination(true)
        .unwrap_err()
        .contains("already exists"));
    drop(second);
    assert_eq!(
        std::fs::read_to_string(dir.join("case.nml")).unwrap(),
        "first case"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn redirect_output_dir_creates_symlink_to_target() {
    let temp = std::env::temp_dir().join(format!("colm-redirect-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&temp);
    let case_dir = temp.join("demo_case");
    let target_dir = temp.join("external_output");
    std::fs::create_dir_all(&case_dir).unwrap();
    std::fs::create_dir_all(case_dir.join("out")).unwrap();

    tauri::async_runtime::block_on(redirect_output_dir(
        case_dir.to_str().unwrap().into(),
        target_dir.to_str().unwrap().into(),
    ))
    .unwrap();

    assert!(case_dir.join("out").is_symlink());
    std::fs::write(case_dir.join("out").join("test.txt"), "hello").unwrap();
    assert_eq!(
        std::fs::read_to_string(target_dir.join("test.txt")).unwrap(),
        "hello"
    );
    let _ = std::fs::remove_dir_all(&temp);
}

#[test]
fn startup_keeps_reservation_until_pid_registration() {
    let processes = RunProcesses::default();
    let case = "/tmp/starting".to_string();
    processes.prepare(std::slice::from_ref(&case)).unwrap();
    assert!(!processes.take_cancelled(&case).unwrap());
    assert!(processes.prepare(std::slice::from_ref(&case)).is_err());
    assert_eq!(processes.cancel(Some(vec![case.clone()])).unwrap(), 1);
    assert!(!processes.remember(&case, u32::MAX).unwrap());
    assert!(processes.prepare(std::slice::from_ref(&case)).is_err());
    assert!(processes.forget(&case).unwrap());
    processes.prepare(std::slice::from_ref(&case)).unwrap();
}

#[test]
fn preparation_failure_releases_reservation_for_retry() {
    let processes = RunProcesses::default();
    let case = "/tmp/invalid-start".to_string();
    processes.prepare(std::slice::from_ref(&case)).unwrap();
    assert!(!processes.take_cancelled(&case).unwrap());
    assert!(run_args(&case, "kernel", false, Some("invalid"), 1, None, None).is_err());
    processes.forget(&case).unwrap();
    assert_eq!(processes.cancel(Some(vec![case.clone()])).unwrap(), 0);
    processes.prepare(std::slice::from_ref(&case)).unwrap();
    assert!(!processes.take_cancelled(&case).unwrap());
}

#[test]
fn a_case_with_broken_metadata_does_not_stay_running() {
    let dir = std::env::temp_dir().join(format!("colm-broken-meta-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(".colm-desktop.json"), "{ not json").unwrap();
    let case = dir.to_string_lossy().into_owned();
    let processes = RunProcesses::default();
    processes.prepare(std::slice::from_ref(&case)).unwrap();
    assert!(released_on_error(&processes, &case, || {
        crate::remote::server_case_args(&case, "").map(|_| ())
    })
    .is_err());
    processes.prepare(std::slice::from_ref(&case)).unwrap();
    processes
        .with_idle(|| Ok(()))
        .expect_err("the retry holds the reservation");
    processes.forget(&case).unwrap();
    processes.with_idle(|| Ok(())).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn batch_budget_tracks_the_selected_stage_implementations() {
    let budget = batch_cpu_budget(None, Some("fortran"), Some("rust"), 4, Some(1));
    assert_eq!(batch_width(8, 8, budget), 2);
    assert_eq!(
        batch_cpu_budget(None, Some("fortran"), Some("rust"), 4, Some(6)),
        6
    );
    assert_eq!(
        batch_cpu_budget(None, Some("rust"), Some("fortran"), 4, Some(1)),
        4
    );
    assert_eq!(
        batch_cpu_budget(Some("colm"), Some("fortran"), Some("rust"), 4, Some(8)),
        4
    );
    assert_eq!(
        batch_cpu_budget(Some("mkinidata"), Some("fortran"), Some("rust"), 4, Some(2)),
        2
    );
    assert_eq!(
        batch_cpu_budget(Some("mksrfdata"), Some("rust"), Some("fortran"), 4, Some(8)),
        4
    );
    assert_eq!(batch_cpu_budget(None, None, None, 4, Some(2)), 2);
    assert_eq!(batch_cpu_budget(None, None, None, 4, None), 1);
}

#[test]
fn template_creation_preserves_generated_forcing_path() {
    let fields = vec![
        crate::config::FieldChange {
            path: " def_FORCING_namelist ".into(),
            value: "old.nml".into(),
        },
        crate::config::FieldChange {
            path: "DEF_USE_CROP".into(),
            value: ".true.".into(),
        },
    ];
    let mut generated = fields.clone();
    preserve_generated_forcing(Some("ERA5"), &mut generated);
    assert_eq!(generated.len(), 1);
    assert_eq!(generated[0].path, "DEF_USE_CROP");
    let mut imported = fields.clone();
    preserve_generated_forcing(None, &mut imported);
    assert_eq!(imported.len(), 2);
}

#[test]
fn stderr_capture_preserves_nonempty_lines_for_failure_reason() {
    let mut emitted = Vec::new();
    let captured = read_stderr_lines(
        std::io::Cursor::new("checking inputs\n \nError: missing data\n"),
        |line| {
            emitted.push(line.to_string());
        },
    );
    assert_eq!(captured, ["checking inputs", "Error: missing data"]);
    assert_eq!(emitted, captured);
    assert_eq!(
        failure_reason(&captured).as_deref(),
        Some("内核失败原因（原文） / Kernel failure reason (original): checking inputs / Error: missing data")
    );
}

#[cfg(unix)]
#[test]
fn stderr_is_emitted_before_the_process_closes_its_pipe() {
    use std::io::Write;
    let (mut writer, reader) = std::os::unix::net::UnixStream::pair().unwrap();
    let (sender, receiver) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || {
        read_stderr_lines(BufReader::new(reader), |line| {
            sender.send(line.to_string()).unwrap();
        })
    });
    writeln!(writer, "checking inputs").unwrap();
    assert_eq!(
        receiver.recv_timeout(Duration::from_secs(2)).unwrap(),
        "checking inputs"
    );
    writeln!(writer, "Error: missing data").unwrap();
    drop(writer);
    assert_eq!(
        thread.join().unwrap(),
        ["checking inputs", "Error: missing data"]
    );
    assert_eq!(
        receiver.try_iter().collect::<Vec<_>>(),
        ["Error: missing data"]
    );
}

#[test]
fn input_fingerprints_are_opt_in_for_ipc_run_arguments() {
    for enabled in [None, Some(false), Some(true)] {
        let mut args = run_args("/case", "/kernel", false, None, 1, None, None).unwrap();
        add_input_fingerprints(&mut args, enabled);
        assert_eq!(
            args.iter().any(|arg| arg == "--record-input-fingerprints"),
            enabled == Some(true)
        );
        if enabled == Some(true) {
            assert!(args.ends_with(&["--record-input-fingerprints".into(), "1".into()]));
        }
    }
}

#[test]
fn log_lines_are_batched_in_order_and_never_held_back_while_quiet() {
    let (send, received) = std::sync::mpsc::channel();
    let collector = std::thread::spawn(move || {
        let mut out = Vec::new();
        batch_pump_events(received, Duration::from_millis(500), |event| {
            out.push(match event {
                PumpEvent::Lines(lines) => format!("lines:{}", lines.len()),
                PumpEvent::Stage(stage, state) => format!("stage:{stage}:{state}"),
                _ => "other".into(),
            })
        });
        out
    });
    // A burst of 3000 lines becomes a handful of events, not 3000.
    for index in 0..3000 {
        send.send(PumpEvent::Line(format!("line {index}"))).unwrap();
    }
    send.send(PumpEvent::Stage("colm".into(), "begin".into()))
        .unwrap();
    send.send(PumpEvent::Line("after stage".into())).unwrap();
    // The last line is delivered within the interval although nothing else arrives.
    std::thread::sleep(Duration::from_millis(1500));
    drop(send);
    let events = collector.join().unwrap();
    assert_eq!(events.len(), 3, "{events:?}");
    assert_eq!(events[0], "lines:3000");
    assert_eq!(events[1], "stage:colm:begin");
    assert_eq!(events[2], "lines:1");
}

#[test]
fn a_quiet_program_still_gets_its_pending_line_flushed_by_the_timer() {
    let (send, received) = std::sync::mpsc::channel();
    let (seen, observed) = std::sync::mpsc::channel();
    let collector = std::thread::spawn(move || {
        batch_pump_events(received, Duration::from_millis(30), |event| {
            if let PumpEvent::Lines(lines) = event {
                seen.send(lines).unwrap();
            }
        })
    });
    send.send(PumpEvent::Line("preparing".into())).unwrap();
    // Sender still open: only the timer can deliver it.
    let lines = observed.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(lines, vec!["preparing".to_string()]);
    drop(send);
    collector.join().unwrap();
}

#[test]
fn study_run_history_records_the_studys_actual_end_state() {
    let done = |status: &str| {
        serde_json::json!({"type":"study_done","kind":"study_done","study":"s","status":status})
            .to_string()
    };
    assert_eq!(study_run_status(&done("completed")), "completed");
    assert_eq!(
        study_run_status(&done("completed_with_failures")),
        "completed_with_failures"
    );
    assert_eq!(study_run_status(&done("paused")), "paused");
    assert_eq!(study_run_status(&done("needs_review")), "needs_review");
    assert_eq!(
        study_run_status(r#"{"type":"study_done","kind":"study_done"}"#),
        "succeeded"
    );
    assert_eq!(study_run_status("not json"), "succeeded");
}

#[test]
fn model_tidy_waits_for_runs_and_creations_and_holds_both_off_while_it_works() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let runs = RunProcesses::default();
    let creations = CaseCreations::default();
    let tidy = |runs: &RunProcesses, creations: &CaseCreations| {
        crate::model::while_idle(runs, creations, || Ok("tidied"))
    };
    let case = "/tmp/tidy-run".to_string();
    runs.prepare(std::slice::from_ref(&case)).unwrap();
    let error = tidy(&runs, &creations).unwrap_err();
    assert!(error.contains("整理模型缓存"), "{error}");
    runs.forget(&case).unwrap();
    let created = "/tmp/tidy-new-case".to_string();
    creations.0.prepare(std::slice::from_ref(&created)).unwrap();
    assert!(
        tidy(&runs, &creations).is_err(),
        "a case being created blocks it"
    );
    creations.0.forget(&created).unwrap();
    assert_eq!(tidy(&runs, &creations).unwrap(), "tidied");
    // While it works, a run cannot register; it starts once the tidy returns.
    let registered = AtomicBool::new(false);
    std::thread::scope(|scope| {
        crate::model::while_idle(&runs, &creations, || {
            let waiter = scope.spawn(|| {
                runs.prepare(std::slice::from_ref(&case)).unwrap();
                registered.store(true, Ordering::SeqCst);
            });
            std::thread::sleep(std::time::Duration::from_millis(100));
            assert!(!registered.load(Ordering::SeqCst), "run started mid-tidy");
            Ok(waiter)
        })
        .unwrap()
        .join()
        .unwrap();
    });
    assert!(registered.load(Ordering::SeqCst));
}

// 表是进程级静态的：两种归属放在同一条测试里，免得并行测试互相终止对方登记的子进程。
#[cfg(unix)]
#[test]
fn detached_children_stop_by_owner_without_cancelling_other_operations() {
    let _serial = CHILD_PROCESS_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let sleeper = || {
        let mut command = std::process::Command::new("sh");
        command.args(["-c", "sleep 30"]);
        colm_kernel::run::top_level_sidecar(&mut command);
        command.spawn().unwrap()
    };
    let mut remote = sleeper();
    let remote_guard = register_remote_child(remote.id(), Some("/case/a".into()));
    let mut preparation = sleeper();
    let preparation_guard = register_child(preparation.id(), ChildOwner::Preparation);
    // 别的算例的停止不碰它，数据准备的停止也不碰远程提交。
    assert_eq!(
        tauri::async_runtime::block_on(cancel_remote_submission("/case/b".into())).unwrap(),
        0
    );
    assert_eq!(
        tauri::async_runtime::block_on(cancel_preparation()).unwrap(),
        1
    );
    assert!(
        !preparation.wait().unwrap().success(),
        "preparation was terminated"
    );
    assert!(
        preparation_guard.stopped(),
        "a stopped preparation reports why it failed"
    );
    assert!(!remote_guard.stopped());
    drop(preparation_guard);
    assert_eq!(
        tauri::async_runtime::block_on(cancel_remote_submission("/case/a".into())).unwrap(),
        1,
        "the owner cancels the remaining remote child"
    );
    assert!(
        !remote.wait().unwrap().success(),
        "the child was terminated"
    );
    drop(remote_guard);
    assert_eq!(
        tauri::async_runtime::block_on(cancel_remote_submission("/case/a".into())).unwrap(),
        0,
        "the guard removes a finished child from the registry"
    );
}

// 只有这一条测试安装窗口那份登记表（进程级 OnceLock），其它测试用各自的 RunProcesses。
#[test]
fn config_writes_into_a_running_case_are_refused() {
    let root =
        std::env::temp_dir().join(format!("colm-running-case-writes-{}", std::process::id()));
    let running = root.join("running");
    let idle = root.join("idle");
    std::fs::create_dir_all(&running).unwrap();
    std::fs::create_dir_all(&idle).unwrap();
    let processes = RunProcesses::default();
    install_run_registry(&processes);
    // Cleanup and publication share this lock for the full filesystem action.
    with_case_writes(&[&idle.join("case.nml")], || {
        assert!(processes.inner.try_lock().is_err());
        Ok(())
    })
    .unwrap();
    let key = running.display().to_string();
    processes.prepare(std::slice::from_ref(&key)).unwrap();
    let error = refuse_writes_into_running_cases(&[&running.join("case.nml")]).unwrap_err();
    assert!(error.contains("算例正在运行"), "{error}");
    // 规范化后才比较：带 `..` 的写法也拦得住。
    assert!(tauri::async_runtime::block_on(redirect_output_dir(
        key.clone(),
        idle.display().to_string()
    ))
    .is_err());
    assert!(!running.join("out").exists());
    let roundabout = idle.join("..").join("running").join("forcing.nml");
    assert!(refuse_writes_into_running_cases(&[&roundabout]).is_err());
    refuse_writes_into_running_cases(&[&idle.join("case.nml")]).unwrap();
    processes.forget(&key).unwrap();
    refuse_writes_into_running_cases(&[&running.join("case.nml")]).unwrap();
    assert!(std::sync::Arc::ptr_eq(
        &migration_processes().inner,
        &processes.inner
    ));
    migration_processes()
        .prepare(std::slice::from_ref(&key))
        .unwrap();
    assert!(processes.prepare(std::slice::from_ref(&key)).is_err());
    assert!(refuse_writes_into_running_cases(&[&running.join("case.nml")]).is_err());
    migration_processes().forget(&key).unwrap();
    refuse_writes_into_running_cases(&[&running.join("case.nml")]).unwrap();

    // A late experiment in the YAML is running. Nothing in the project may be published.
    let loaded = colm_config::parse_config_str(
        "api_version: colm/v1
name: station
paths: { root: ./standalone }
case:
  kind: single_point
  single_point: { lon: 11.0, lat: 47.0, landtype: 1 }
time:
  run: { start: 2010-01-01, end: 2011-12-31 }
experiments: [{ id: ctrl, overrides: {} }, { id: trial, overrides: {} }]",
    )
    .unwrap();
    let trial = root.join("cases/station_trial");
    let control = root.join("cases/station_ctrl");
    std::fs::create_dir_all(&trial).unwrap();
    let original = trial.join("case.nml");
    std::fs::write(&original, "original").unwrap();
    let key = trial.display().to_string();
    processes.prepare(std::slice::from_ref(&key)).unwrap();
    let render = || {
        tauri::async_runtime::block_on(crate::yaml_config::render_import(
            loaded.clone(),
            Some(root.clone()),
        ))
    };
    let error = render().unwrap_err();
    assert!(error.contains("算例正在运行"), "{error}");
    assert!(!control.exists());
    assert_eq!(std::fs::read_to_string(&original).unwrap(), "original");
    processes.forget(&key).unwrap();
    assert_eq!(render().unwrap().cases.len(), 2);
    assert!(control.join("case.nml").is_file());
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn many_process_groups_stop_together_not_one_after_another() {
    let children: Vec<_> = (0..20)
        .map(|_| {
            let mut command = std::process::Command::new("sh");
            command.args(["-c", "sleep 30"]);
            colm_kernel::run::top_level_sidecar(&mut command);
            command.spawn().unwrap()
        })
        .collect();
    let started = std::time::Instant::now();
    let outcomes = terminate_all(
        children
            .iter()
            .map(|child| (child.id(), child.id()))
            .collect(),
    );
    // 串行是 20 × 约 300 ms；两批并行只需要两次等待。
    assert!(
        started.elapsed() < std::time::Duration::from_secs(4),
        "took {:?}",
        started.elapsed()
    );
    assert_eq!(outcomes.len(), 20);
    assert!(outcomes.iter().all(|(_, outcome)| outcome.is_ok()));
    for mut child in children {
        assert!(!child.wait().unwrap().success());
    }
}

/// 一个仍在运行的子进程，自己是一个进程组（模拟 GUI 启动的外层 CLI）。
#[cfg(unix)]
fn grouped_sleeper() -> std::process::Child {
    // `&& wait` 让 sh 本身留在进程里（单条命令时 sh 会 exec 掉 sleep，进程名会变成
    // sleep，锁文件里记录的可执行文件对不上，反倒测不到补杀路径）。
    let mut command = std::process::Command::new("sh");
    command.args(["-c", "sleep 30 & wait"]);
    colm_kernel::run::top_level_sidecar(&mut command);
    command.spawn().unwrap()
}

/// 已经退出、只留 PID 的子进程（模拟随进程组退出的内层 CLI）。
#[cfg(unix)]
fn exited_child_id() -> u32 {
    let mut child = std::process::Command::new("sh")
        .args(["-c", "exit 0"])
        .spawn()
        .unwrap();
    let pid = child.id();
    assert!(child.wait().unwrap().success());
    pid
}

fn temporary_study_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "colm-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_run_lock(dir: &std::path::Path, pid: u32, run_id: Option<&str>) {
    write_run_lock_for(dir, pid, run_id, "/bin/sh");
}

fn write_run_lock_for(dir: &std::path::Path, pid: u32, run_id: Option<&str>, executable: &str) {
    write_run_lock_at(dir, pid, run_id, executable, 1);
}

fn write_run_lock_at(
    dir: &std::path::Path,
    pid: u32,
    run_id: Option<&str>,
    executable: &str,
    started_unix: i64,
) {
    let mut value = serde_json::json!({
        "pid": pid,
        "executable": executable,
        "argv_sha256": "sha",
        "started_unix": started_unix,
        "heartbeat_unix": 1,
    });
    if let Some(run_id) = run_id {
        value["run_id"] = serde_json::Value::String(run_id.into());
    }
    std::fs::write(dir.join("run.lock"), serde_json::to_vec(&value).unwrap()).unwrap();
}

fn lock_snapshot(
    pid: u32,
    executable: &str,
    run_id: Option<&str>,
    started_unix: i64,
) -> StudyLockSnapshot {
    StudyLockSnapshot {
        pid,
        executable: Some(executable.into()),
        started_unix: Some(started_unix),
        run_id: run_id.map(str::to_owned),
    }
}

#[test]
fn a_study_run_keeps_its_run_id_until_cancellation_finishes() {
    let processes = RunProcesses::default();
    let key = "study:/tmp/locked-study";
    processes.prepare_study_run(key, "run-1").unwrap();
    assert_eq!(processes.running_identity(key).unwrap(), None);
    // 取消可以在 spawn 与 PID 登记之间到达：那时只有运行 ID 能说明“这次运行还没启动”。
    processes.cancel(Some(vec![key.into()])).unwrap();
    assert!(!processes.remember(key, 4242).unwrap());
    let identity = processes.running_identity(key).unwrap();
    assert_eq!(
        identity, None,
        "a cancelled run never exposes a live identity"
    );
    processes.forget(key).unwrap();
    assert_eq!(processes.running_identity(key).unwrap(), None);
}

#[cfg(unix)]
#[test]
fn a_study_run_reports_both_the_outer_pid_and_the_run_id() {
    let mut child = grouped_sleeper();
    let processes = RunProcesses::default();
    let key = "study:/tmp/locked-study";
    processes.prepare_study_run(key, "run-outer-inner").unwrap();
    assert!(processes.remember(key, child.id()).unwrap());
    let identity = processes.running_identity(key).unwrap().unwrap();
    assert_eq!(identity.pid, child.id());
    assert_eq!(identity.run_id.as_deref(), Some("run-outer-inner"));
    processes.forget(key).unwrap();
    assert_eq!(processes.running_identity(key).unwrap(), None);
    terminate_process_tree(child.id()).unwrap();
    let _ = child.wait();
}

#[test]
fn read_study_lock_keeps_only_a_usable_identity() {
    let dir = temporary_study_dir("study-lock-snapshot");
    let study = dir.to_string_lossy().to_string();
    assert_eq!(read_study_lock(&study), None);
    write_run_lock_for(&dir, 4242, Some("run-1"), "/bin/sh");
    assert_eq!(
        read_study_lock(&study),
        Some(StudyLockSnapshot {
            pid: 4242,
            executable: Some("/bin/sh".into()),
            started_unix: Some(1),
            run_id: Some("run-1".into()),
        })
    );
    // 旧格式锁没有 run_id：快照必须保留 None，收尾才能回落到 PID。
    write_run_lock(&dir, 4242, None);
    assert_eq!(
        read_study_lock(&study),
        Some(StudyLockSnapshot {
            pid: 4242,
            executable: Some("/bin/sh".into()),
            started_unix: Some(1),
            run_id: None,
        })
    );
    // 更旧的记录可能把启动时间叫 `start`；没有它就只能比对 PID 与可执行文件。
    std::fs::write(
        dir.join("run.lock"),
        br#"{"pid":4242,"executable":"/bin/sh","start":7}"#,
    )
    .unwrap();
    assert_eq!(
        read_study_lock(&study).and_then(|lock| lock.started_unix),
        Some(7)
    );
    std::fs::write(dir.join("run.lock"), b"{broken").unwrap();
    assert_eq!(read_study_lock(&study), None);
    std::fs::write(dir.join("run.lock"), b"  \n").unwrap();
    assert_eq!(read_study_lock(&study), None);
    std::fs::write(dir.join("run.lock"), br#"{"pid":"4242"}"#).unwrap();
    assert_eq!(read_study_lock(&study), None);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn lock_identity_rejects_another_runs_lock_before_any_termination() {
    let other = StudyLockSnapshot {
        pid: 10,
        executable: Some("/bin/sh".into()),
        started_unix: Some(1),
        run_id: Some("run-other".into()),
    };
    // 锁里带运行 ID 时它说了算：即使 PID 恰好等于本次登记的那个，也不是这次运行的锁。
    let error = lock_identity_matches(Some(&other), Some("run-ours"), Some(10)).unwrap_err();
    assert!(error.contains("run-other"), "{error}");
    assert!(error.contains("run-ours"), "{error}");
    // 冻结修订时外层 PID 与锁里的内层 PID 不同，但运行 ID 能认领。
    assert!(lock_identity_matches(Some(&other), Some("run-other"), Some(99)).is_ok());
    assert!(lock_identity_matches(None, Some("run-ours"), Some(99)).is_ok());
}

#[test]
fn a_bare_lock_is_only_claimed_by_its_own_pid() {
    let bare = StudyLockSnapshot {
        pid: 10,
        executable: Some("/bin/sh".into()),
        started_unix: Some(1),
        run_id: None,
    };
    // 旧锁没有运行 ID，只能按锁里的 PID 认。冻结修订时 GUI 登记的外层 PID 与它不同，
    // 调用方会把锁 owner 的 PID 传进来，而不是拿外层 PID 去否决。
    assert!(lock_identity_matches(Some(&bare), Some("run-ours"), Some(10)).is_ok());
    assert!(lock_identity_matches(Some(&bare), None, Some(10)).is_ok());
    // PID 对不上，或没有 PID：没有证据就不认领（不杀进程，让 CLI 拒绝并保留锁）。
    assert!(lock_identity_matches(Some(&bare), Some("run-ours"), Some(11)).is_err());
    assert!(lock_identity_matches(Some(&bare), Some("run-ours"), None).is_err());
}

#[test]
fn finalize_cancel_uses_the_lock_owner_pid_for_a_legacy_bare_lock() {
    let with_id = StudyLockSnapshot {
        pid: 4242,
        executable: Some("/bin/sh".into()),
        started_unix: Some(1),
        run_id: Some("run-1".into()),
    };
    // 锁里有运行 ID：外层 PID 只用于定位进程组，认领靠环境变量里的运行 ID。
    let (args, env) = finalize_cancel_invocation("/tmp/study", 99, Some("run-1"), Some(&with_id));
    assert_eq!(args[0], "study-finalize-cancel");
    assert_eq!(args[1], "/tmp/study");
    assert_eq!(&args[2..], ["--pid", "99"]);
    assert_eq!(
        env,
        vec![(STUDY_RUN_ID_ENV.to_string(), "run-1".to_string())]
    );

    // 旧锁没有运行 ID：必须把锁 owner 的 PID 交给 CLI 按 PID 认领；硬塞锁里不存在的
    // 运行 ID 会被 CLI 当成“调度器变了”拒绝，留下进程已停、锁还在。
    let bare = StudyLockSnapshot {
        pid: 4242,
        executable: Some("/bin/sh".into()),
        started_unix: Some(1),
        run_id: None,
    };
    let (args, env) = finalize_cancel_invocation("/tmp/study", 99, Some("run-1"), Some(&bare));
    assert_eq!(&args[2..], ["--pid", "4242"]);
    assert!(env.is_empty());

    // 没有锁（进程还没写锁，或已被收尾）：保持外层 PID + 运行 ID。
    let (args, env) = finalize_cancel_invocation("/tmp/study", 99, Some("run-1"), None);
    assert_eq!(&args[2..], ["--pid", "99"]);
    assert_eq!(
        env,
        vec![(STUDY_RUN_ID_ENV.to_string(), "run-1".to_string())]
    );

    // 手工/旧路径没有运行 ID 时不能凭空造一个。
    assert!(finalize_cancel_invocation("/tmp/study", 99, None, None)
        .1
        .is_empty());
}

#[cfg(unix)]
#[test]
fn cancelling_a_delegated_study_claims_the_lock_by_run_id_and_stops_the_tree() {
    let dir = temporary_study_dir("delegated-cancel");
    let study = dir.to_string_lossy().to_string();
    let processes = RunProcesses::default();
    let key = study_process_key(&study);
    let mut outer = grouped_sleeper();
    processes
        .prepare_study_run(&key, "run-outer-inner")
        .unwrap();
    assert!(processes.remember(&key, outer.id()).unwrap());
    // 锁里是内层 CLI 的 PID（已随进程组退出），和 GUI 登记的外层 PID 不同。
    write_run_lock(&dir, exited_child_id(), Some("run-outer-inner"));

    let calls = std::sync::Mutex::new(Vec::new());
    let out = cancel_study_run_with(&processes, &study, |args, env| {
        calls.lock().unwrap().push((args.to_vec(), env.to_vec()));
        Ok("cancelled".into())
    })
    .unwrap();
    assert_eq!(out, "cancelled");
    let calls = calls.into_inner().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].0[0], "study-cancel");
    assert!(calls[0].1.is_empty());
    let (finalize, env) = &calls[1];
    assert_eq!(finalize[0], "study-finalize-cancel");
    assert_eq!(finalize[1], study);
    assert_eq!(&finalize[2..], ["--pid", &outer.id().to_string()]);
    assert_eq!(
        env,
        &vec![(STUDY_RUN_ID_ENV.to_string(), "run-outer-inner".into())]
    );
    // 进程组被终止：外层 CLI 与它启动的成员一起退出。
    assert!(!outer.wait().unwrap().success());
    processes.forget(&key).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
#[test]
fn cancelling_kills_the_inner_scheduler_even_outside_the_terminated_group() {
    let dir = temporary_study_dir("escaped-inner");
    let study = dir.to_string_lossy().to_string();
    let processes = RunProcesses::default();
    let key = study_process_key(&study);
    let mut outer = grouped_sleeper();
    processes.prepare_study_run(&key, "run-1").unwrap();
    assert!(processes.remember(&key, outer.id()).unwrap());
    // 内层 CLI 理论上随外层进程组退出；万一它跑到别的进程组里，锁文件里的 PID 是唯一线索。
    let mut escaped = grouped_sleeper();
    let escaped_pid = escaped.id();
    // 锁里记的可执行文件必须与这个 PID 真正在跑的程序一致，补杀才允许动手。
    let image = process_image_name(escaped_pid).expect("the escaped process has a known image");
    write_run_lock_for(&dir, escaped_pid, Some("run-1"), &image);
    assert!(process_alive(escaped_pid));

    cancel_study_run_with(&processes, &study, |_, _| Ok("cancelled".into())).unwrap();
    assert!(
        !process_alive(escaped_pid),
        "the lock owner must be stopped"
    );
    assert!(!escaped.wait().unwrap().success());
    assert!(!outer.wait().unwrap().success());
    processes.forget(&key).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
#[test]
fn a_reused_pid_with_another_program_is_not_killed_from_the_lock_file() {
    let dir = temporary_study_dir("reused-lock-pid");
    let study = dir.to_string_lossy().to_string();
    // 记录的调度器已经不在了，PID 被一个无关程序复用：锁里写的可执行文件对不上，
    // 补杀必须放弃（否则会误杀别的进程），让 CLI 收尾自己拒绝。
    let mut reused = grouped_sleeper();
    let reused_pid = reused.id();
    write_run_lock_for(&dir, reused_pid, Some("run-1"), "/usr/local/bin/colm-cli");
    let lock = read_study_lock(&study);
    terminate_study_lock_owner(lock.as_ref()).unwrap();
    assert!(process_alive(reused_pid), "a reused pid must not be killed");
    terminate_process_tree(reused_pid).unwrap();
    let _ = reused.wait();
    std::fs::remove_dir_all(dir).unwrap();
}

/// 同名可执行文件但锁里的运行 ID 是另一轮：必须在终止任何进程前拒绝。先组杀再比对会把
/// 本次登记的进程组和另一轮持锁的调度器都杀掉，这正是“迟到的取消误杀后来者”。
#[cfg(unix)]
#[test]
fn a_lock_from_another_run_is_rejected_before_any_process_is_stopped() {
    let dir = temporary_study_dir("other-run-lock");
    let study = dir.to_string_lossy().to_string();
    let processes = RunProcesses::default();
    let key = study_process_key(&study);
    let mut outer = grouped_sleeper();
    let mut other = grouped_sleeper();
    processes.prepare_study_run(&key, "run-ours").unwrap();
    assert!(processes.remember(&key, outer.id()).unwrap());
    let image = process_image_name(other.id()).expect("the other scheduler has a known image");
    write_run_lock_for(&dir, other.id(), Some("run-other"), &image);

    let calls = std::sync::Mutex::new(Vec::new());
    let error = cancel_study_run_with(&processes, &study, |args, env| {
        calls.lock().unwrap().push((args.to_vec(), env.to_vec()));
        Ok("cancelled".into())
    })
    .unwrap_err();
    assert!(error.contains("run-other"), "{error}");
    assert!(
        calls.lock().unwrap().is_empty(),
        "refusal must happen before cancel.request or finalize"
    );
    assert!(
        process_alive(outer.id()),
        "the registered tree must not be killed"
    );
    assert!(
        process_alive(other.id()),
        "another run's scheduler must not be killed"
    );

    terminate_process_tree(outer.id()).unwrap();
    let _ = outer.wait();
    terminate_process_tree(other.id()).unwrap();
    let _ = other.wait();
    processes.forget(&key).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

/// 旧锁没有运行 ID：启动后登记过同一份锁身份，PID、可执行文件与启动时间都对得上，才允许
/// 补杀，并用锁里的 PID（不是外层 PID）收尾，否则 CLI 会拒绝，进程停了锁还在。
#[cfg(unix)]
#[test]
fn a_legacy_bare_lock_with_a_matching_executable_is_still_stopped() {
    let dir = temporary_study_dir("legacy-bare-cancel");
    let study = dir.to_string_lossy().to_string();
    let processes = RunProcesses::default();
    let key = study_process_key(&study);
    let mut outer = grouped_sleeper();
    let mut legacy = grouped_sleeper();
    processes.prepare_study_run(&key, "run-ours").unwrap();
    assert!(processes.remember(&key, outer.id()).unwrap());
    let legacy_pid = legacy.id();
    let image = process_image_name(legacy_pid).expect("the legacy scheduler has a known image");
    write_run_lock_for(&dir, legacy_pid, None, &image);
    assert!(process_alive(legacy_pid));
    // 轮询线程本来会登记这份身份；测试直接注入，省掉真实等待。
    processes
        .remember_startup_lock(&key, read_study_lock(&study).unwrap())
        .unwrap();

    let calls = std::sync::Mutex::new(Vec::new());
    cancel_study_run_with(&processes, &study, |args, env| {
        calls.lock().unwrap().push((args.to_vec(), env.to_vec()));
        Ok("cancelled".into())
    })
    .unwrap();
    assert!(
        !process_alive(legacy_pid),
        "the legacy lock owner must be stopped"
    );
    assert!(!outer.wait().unwrap().success());
    let calls = calls.into_inner().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[1].0[0], "study-finalize-cancel");
    assert_eq!(&calls[1].0[2..], ["--pid", &legacy_pid.to_string()]);
    assert!(
        calls[1].1.is_empty(),
        "a bare lock must not claim a run id it never wrote"
    );
    let _ = legacy.wait();
    processes.forget(&key).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
#[test]
fn cancelling_without_a_registered_process_finalizes_idle_state_only() {
    let dir = temporary_study_dir("idle-cancel");
    let study = dir.to_string_lossy().to_string();
    let processes = RunProcesses::default();
    let calls = std::sync::Mutex::new(Vec::new());
    cancel_study_run_with(&processes, &study, |args, env| {
        calls.lock().unwrap().push((args.to_vec(), env.to_vec()));
        Ok(String::new())
    })
    .unwrap();
    let calls = calls.into_inner().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].0[0], "study-cancel");
    assert_eq!(
        calls[1].0,
        vec!["study-finalize-idle-cancel".to_string(), study.clone()]
    );
    assert!(calls[1].1.is_empty());
    std::fs::remove_dir_all(dir).unwrap();
}

/// 裸锁没有运行 ID，而启动后也没观察到它：不能只凭锁里的 PID 补杀（PID 可能被另一个
/// 同名 colm-cli 复用），连 cancel.request 与收尾都不能写。
#[cfg(unix)]
#[test]
fn a_bare_lock_without_a_startup_observation_is_rejected_before_any_termination() {
    let dir = temporary_study_dir("bare-lock-unobserved");
    let study = dir.to_string_lossy().to_string();
    let processes = RunProcesses::default();
    let key = study_process_key(&study);
    let mut outer = grouped_sleeper();
    let mut legacy = grouped_sleeper();
    processes.prepare_study_run(&key, "run-ours").unwrap();
    assert!(processes.remember(&key, outer.id()).unwrap());
    let legacy_pid = legacy.id();
    let image = process_image_name(legacy_pid).expect("the legacy scheduler has a known image");
    write_run_lock_for(&dir, legacy_pid, None, &image);

    let calls = std::sync::Mutex::new(Vec::new());
    let error = cancel_study_run_with(&processes, &study, |args, env| {
        calls.lock().unwrap().push((args.to_vec(), env.to_vec()));
        Ok("cancelled".into())
    })
    .unwrap_err();
    assert!(error.contains("never observed"), "{error}");
    assert!(
        calls.lock().unwrap().is_empty(),
        "refusal must not write cancel.request or finalize"
    );
    assert!(
        process_alive(outer.id()),
        "the registered tree must not be stopped either"
    );
    assert!(
        process_alive(legacy_pid),
        "an unconfirmed bare lock owner must not be killed"
    );

    terminate_process_tree(outer.id()).unwrap();
    let _ = outer.wait();
    terminate_process_tree(legacy_pid).unwrap();
    let _ = legacy.wait();
    processes.forget(&key).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

/// 轮询线程在启动后第一次看到 run.lock 时登记它；测试注入读取序列，不真等 150 ms。
#[test]
fn the_first_lock_seen_after_startup_is_registered_for_the_run() {
    let processes = RunProcesses::default();
    let key = "study:/tmp/polled-study";
    processes.prepare_study_run(key, "run-1").unwrap();
    assert!(processes.remember(key, 4242).unwrap());
    let lock = lock_snapshot(9001, "/opt/colm-cli", None, 1_700_000_000);
    let mut reads = std::collections::VecDeque::from([None, None, Some(lock.clone())]);
    let slept = std::cell::Cell::new(0);
    let observed = poll_first_study_lock(
        || reads.pop_front().unwrap_or(None),
        || true,
        |_| slept.set(slept.get() + 1),
        None,
    );
    assert_eq!(observed, Some(lock.clone()));
    assert_eq!(slept.get(), 2, "the first two polls saw no lock");
    processes
        .remember_startup_lock(key, observed.unwrap())
        .unwrap();
    assert_eq!(
        processes
            .running_identity(key)
            .unwrap()
            .unwrap()
            .startup_lock,
        Some(lock)
    );
    processes.forget(key).unwrap();
}

/// 运行在锁出现之前就失败退出：轮询必须立刻停，不能空等满 5 秒。
#[test]
fn the_lock_watcher_stops_when_the_run_is_gone_and_never_sleeps() {
    let reads = std::cell::Cell::new(0);
    let observed = poll_first_study_lock(
        || {
            reads.set(reads.get() + 1);
            None
        },
        || false,
        |_| panic!("no wait after the run ended"),
        None,
    );
    assert_eq!(observed, None);
    assert_eq!(reads.get(), 1);
}

#[test]
fn the_lock_watcher_gives_up_after_its_short_window() {
    let slept = std::cell::Cell::new(0);
    let observed = poll_first_study_lock(|| None, || true, |_| slept.set(slept.get() + 1), None);
    assert_eq!(observed, None);
    assert_eq!(slept.get(), STUDY_LOCK_POLL_TRIES);
}

/// 启动前就存在的陈旧锁不能被登记成本次运行的身份：登记了就等于允许取消认领
/// 另一个进程的锁，PID 复用窗口又回来了。陈旧锁一直不变时轮询只能超时返回 None。
#[test]
fn a_lock_that_existed_before_startup_is_not_registered_as_ours() {
    let stale = lock_snapshot(7001, "/opt/colm-cli", None, 1_600_000_000);
    let slept = std::cell::Cell::new(0);
    let observed = poll_first_study_lock(
        || Some(stale.clone()),
        || true,
        |_| slept.set(slept.get() + 1),
        Some(&stale),
    );
    assert_eq!(observed, None);
    assert_eq!(slept.get(), STUDY_LOCK_POLL_TRIES);
}

/// 陈旧锁被本次运行替换后仍需登记：只排除与启动前快照身份相同的锁。
#[test]
fn a_lock_that_replaces_a_stale_one_is_registered() {
    let stale = lock_snapshot(7001, "/opt/colm-cli", None, 1_600_000_000);
    let fresh = lock_snapshot(7002, "/opt/colm-cli", None, 1_700_000_000);
    let mut reads = std::collections::VecDeque::from([
        Some(stale.clone()),
        Some(stale.clone()),
        Some(fresh.clone()),
    ]);
    let observed = poll_first_study_lock(
        || reads.pop_front().unwrap_or(None),
        || true,
        |_| {},
        Some(&stale),
    );
    assert_eq!(observed, Some(fresh));
}

/// 只保留第一次观察（心跳刷新或后来换锁都不能改写它），并且运行结束后清干净 ——
/// 否则同一研究目录的下一次运行会把上一轮的锁当成自己的启动身份。
#[test]
fn a_startup_lock_is_never_rewritten_and_dies_with_its_run() {
    let processes = RunProcesses::default();
    let key = "study:/tmp/lock-lifecycle";
    processes.prepare_study_run(key, "run-1").unwrap();
    assert!(processes.remember(key, 4242).unwrap());
    let first = lock_snapshot(9001, "/opt/colm-cli", None, 1);
    processes.remember_startup_lock(key, first.clone()).unwrap();
    processes
        .remember_startup_lock(key, lock_snapshot(9002, "/opt/colm-cli", None, 2))
        .unwrap();
    assert_eq!(
        processes
            .running_identity(key)
            .unwrap()
            .unwrap()
            .startup_lock,
        Some(first)
    );
    processes.forget(key).unwrap();
    // 运行结束之后迟到的轮询结果不能留给下一次运行。
    processes
        .remember_startup_lock(key, lock_snapshot(9003, "/opt/colm-cli", None, 3))
        .unwrap();
    processes.prepare_study_run(key, "run-2").unwrap();
    assert!(processes.remember(key, 4243).unwrap());
    assert_eq!(
        processes
            .running_identity(key)
            .unwrap()
            .unwrap()
            .startup_lock,
        None
    );
    processes.forget(key).unwrap();
}

/// 启动时登记的锁已经被另一个 PID 的旧格式锁替换：拒绝，且一个进程都不杀、什么都不写。
#[cfg(unix)]
#[test]
fn a_bare_lock_replaced_by_another_pid_is_rejected_before_any_termination() {
    let dir = temporary_study_dir("bare-lock-pid-replaced");
    let study = dir.to_string_lossy().to_string();
    let processes = RunProcesses::default();
    let key = study_process_key(&study);
    let mut outer = grouped_sleeper();
    let mut first = grouped_sleeper();
    let mut other = grouped_sleeper();
    processes.prepare_study_run(&key, "run-ours").unwrap();
    assert!(processes.remember(&key, outer.id()).unwrap());
    let image = process_image_name(first.id()).expect("the first scheduler has a known image");
    write_run_lock_at(&dir, first.id(), None, &image, 1);
    processes
        .remember_startup_lock(&key, read_study_lock(&study).unwrap())
        .unwrap();
    write_run_lock_at(&dir, other.id(), None, &image, 1);

    let calls = std::sync::Mutex::new(Vec::new());
    let error = cancel_study_run_with(&processes, &study, |args, env| {
        calls.lock().unwrap().push((args.to_vec(), env.to_vec()));
        Ok("cancelled".into())
    })
    .unwrap_err();
    assert!(error.contains("changed since this run started"), "{error}");
    assert!(
        calls.lock().unwrap().is_empty(),
        "refusal must not write cancel.request or finalize"
    );
    assert!(process_alive(outer.id()), "our tree must not be stopped");
    assert!(
        process_alive(first.id()) && process_alive(other.id()),
        "neither lock owner may be killed"
    );

    terminate_process_tree(outer.id()).unwrap();
    let _ = outer.wait();
    terminate_process_tree(first.id()).unwrap();
    let _ = first.wait();
    terminate_process_tree(other.id()).unwrap();
    let _ = other.wait();
    processes.forget(&key).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

/// PID 与可执行文件都被复用（同名 colm-cli 拿到同一个 PID）时，只有启动时间能把两轮
/// 运行分开；启动时间变了就必须拒绝。
#[cfg(unix)]
#[test]
fn a_bare_lock_with_a_different_start_time_is_rejected_before_any_termination() {
    let dir = temporary_study_dir("bare-lock-started-replaced");
    let study = dir.to_string_lossy().to_string();
    let processes = RunProcesses::default();
    let key = study_process_key(&study);
    let mut outer = grouped_sleeper();
    let mut legacy = grouped_sleeper();
    processes.prepare_study_run(&key, "run-ours").unwrap();
    assert!(processes.remember(&key, outer.id()).unwrap());
    let legacy_pid = legacy.id();
    let image = process_image_name(legacy_pid).expect("the legacy scheduler has a known image");
    write_run_lock_at(&dir, legacy_pid, None, &image, 1);
    processes
        .remember_startup_lock(&key, read_study_lock(&study).unwrap())
        .unwrap();
    write_run_lock_at(&dir, legacy_pid, None, &image, 2);

    let calls = std::sync::Mutex::new(Vec::new());
    let error = cancel_study_run_with(&processes, &study, |args, env| {
        calls.lock().unwrap().push((args.to_vec(), env.to_vec()));
        Ok("cancelled".into())
    })
    .unwrap_err();
    assert!(error.contains("started"), "{error}");
    assert!(calls.lock().unwrap().is_empty());
    assert!(process_alive(outer.id()));
    assert!(process_alive(legacy_pid));

    terminate_process_tree(outer.id()).unwrap();
    let _ = outer.wait();
    terminate_process_tree(legacy_pid).unwrap();
    let _ = legacy.wait();
    processes.forget(&key).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

/// 带 run_id 的锁仍按 ID 认领：启动快照与当前锁不同也不能否决它，否则冻结修订的
/// 委托运行会回到“进程已停、锁还在”的老问题。
#[cfg(unix)]
#[test]
fn a_run_id_lock_is_still_claimed_even_when_the_startup_snapshot_differs() {
    let dir = temporary_study_dir("run-id-ignores-startup-lock");
    let study = dir.to_string_lossy().to_string();
    let processes = RunProcesses::default();
    let key = study_process_key(&study);
    let mut outer = grouped_sleeper();
    processes
        .prepare_study_run(&key, "run-outer-inner")
        .unwrap();
    assert!(processes.remember(&key, outer.id()).unwrap());
    processes
        .remember_startup_lock(&key, lock_snapshot(9001, "/opt/colm-cli", None, 1))
        .unwrap();
    // 委托运行里锁记的是内层 PID（已随进程组退出），和启动快照完全不同。
    write_run_lock(&dir, exited_child_id(), Some("run-outer-inner"));

    let calls = std::sync::Mutex::new(Vec::new());
    cancel_study_run_with(&processes, &study, |args, env| {
        calls.lock().unwrap().push((args.to_vec(), env.to_vec()));
        Ok("cancelled".into())
    })
    .unwrap();
    let calls = calls.into_inner().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[1].0[0], "study-finalize-cancel");
    assert_eq!(
        calls[1].1,
        vec![(STUDY_RUN_ID_ENV.to_string(), "run-outer-inner".into())]
    );
    assert!(!outer.wait().unwrap().success());
    processes.forget(&key).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

/// 空白锁文件（写了一半、读不懂）当“没有锁”处理，不能因此拒绝一次正常取消。
#[cfg(unix)]
#[test]
fn a_blank_lock_file_does_not_block_cancellation() {
    let dir = temporary_study_dir("blank-lock");
    let study = dir.to_string_lossy().to_string();
    let processes = RunProcesses::default();
    let key = study_process_key(&study);
    let mut outer = grouped_sleeper();
    processes.prepare_study_run(&key, "run-ours").unwrap();
    assert!(processes.remember(&key, outer.id()).unwrap());
    std::fs::write(dir.join("run.lock"), b"  \n\t").unwrap();

    let calls = std::sync::Mutex::new(Vec::new());
    cancel_study_run_with(&processes, &study, |args, env| {
        calls.lock().unwrap().push((args.to_vec(), env.to_vec()));
        Ok("cancelled".into())
    })
    .unwrap();
    assert!(!outer.wait().unwrap().success());
    let calls = calls.into_inner().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(&calls[1].0[2..], ["--pid", &outer.id().to_string()]);
    assert_eq!(
        calls[1].1,
        vec![(STUDY_RUN_ID_ENV.to_string(), "run-ours".into())]
    );
    processes.forget(&key).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

/// 真实文件路径下的接线：外层 CLI 启动后锁才出现，后台线程仍要把它记进这次运行。
/// 轮询间隔是 150 ms，这里最多等 2 秒（不是任务禁止的“真等几秒”）。
#[cfg(unix)]
#[test]
fn the_background_watcher_registers_a_lock_that_appears_after_spawn() {
    let dir = temporary_study_dir("observer-real-lock");
    let study = dir.to_string_lossy().to_string();
    let processes = RunProcesses::default();
    let key = study_process_key(&study);
    let mut child = grouped_sleeper();
    processes.prepare_study_run(&key, "run-1").unwrap();
    assert!(processes.remember(&key, child.id()).unwrap());
    spawn_study_lock_observer(&processes, &key, &study, None);
    std::thread::sleep(Duration::from_millis(20));
    let image = process_image_name(child.id()).expect("the scheduler has a known image");
    write_run_lock_for(&dir, child.id(), None, &image);

    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let observed = processes
            .running_identity(&key)
            .unwrap()
            .and_then(|identity| identity.startup_lock);
        if observed.is_some() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the background watcher never registered the lock"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    terminate_process_tree(child.id()).unwrap();
    let _ = child.wait();
    processes.forget(&key).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn cancelled_study_errors_keep_cancelled_history_status() {
    assert_eq!(
        study_result_status(&Err(r#"{"kind":"study_cancelled"}"#.into())),
        "cancelled"
    );
    assert_eq!(study_result_status(&Err("engine failed".into())), "failed");
}

#[cfg(unix)]
#[test]
fn remote_bench_creation_and_probe_cancel_only_their_owner() {
    let _serial = CHILD_PROCESS_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let spawn = |owner| {
        let mut command = std::process::Command::new("sleep");
        command.arg("30");
        let child = colm_kernel::run::top_level_sidecar(&mut command)
            .spawn()
            .unwrap();
        let guard = register_child(child.id(), owner);
        (child, guard)
    };
    for owner in [ChildOwner::RemoteProbe, ChildOwner::RemoteLoad] {
        let request = owner("check-a".into());
        let other_request = owner("check-b".into());
        let (mut other, other_guard) = spawn(other_request.clone());
        assert_eq!(cancel_request(request.clone()).unwrap(), 0);
        let (mut late, guard) = spawn(request.clone());
        assert!(guard.stopped());
        assert!(!late.wait().unwrap().success());
        assert!(!other_guard.stopped());
        assert_eq!(cancel_request(other_request.clone()).unwrap(), 1);
        assert!(!other.wait().unwrap().success());
        finish_request(request.clone()).unwrap();
        finish_request(other_request).unwrap();
        assert!(!cancelled_requests().lock().unwrap().contains(&request));
    }
    let (mut a, ag) = spawn(remote_bench_owner("audit-a"));
    let (mut b, bg) = spawn(remote_bench_owner("audit-b"));
    let (mut c, cg) = spawn(ChildOwner::RemoteCreation("batch:audit".into()));
    let queued = remote_bench_owner("audit-a");
    assert_eq!(cancel_remote_bench_children("audit-a").unwrap(), 1);
    assert!(!a.wait().unwrap().success());
    assert!(ag.stopped());
    let (mut delayed, delayed_guard) = spawn(queued);
    assert!(
        delayed_guard.stopped(),
        "queued remote work keeps its original cancellation epoch"
    );
    assert!(!delayed.wait().unwrap().success());
    assert!(!bg.stopped() && !cg.stopped());
    assert_eq!(cancel_remote_creation_children("batch:audit").unwrap(), 1);
    assert!(!c.wait().unwrap().success());
    assert!(!bg.stopped());
    assert_eq!(cancel_remote_bench_children("audit-b").unwrap(), 1);
    assert!(!b.wait().unwrap().success());
    let (mut late, late_guard) = spawn(ChildOwner::RemoteCreation("batch:audit".into()));
    assert!(
        late_guard.stopped(),
        "cancellation survives a child registering late"
    );
    assert!(!late.wait().unwrap().success());
    drop(cg);
    drop(late_guard);
    allow_remote_creation("batch:audit");
    let (mut retry, retry_guard) = spawn(ChildOwner::RemoteCreation("batch:audit".into()));
    assert!(
        !retry_guard.stopped(),
        "a new operation can reuse its directory"
    );
    assert_eq!(cancel_remote_creation_children("batch:audit").unwrap(), 1);
    assert!(!retry.wait().unwrap().success());
    allow_remote_creation("batch:audit");
}

#[cfg(unix)]
#[test]
fn legacy_study_options_never_select_a_current_revision_or_remote_head() {
    let dir = creation_test_dir("legacy-study-options");
    std::fs::create_dir_all(&dir).unwrap();
    let mut args = vec!["study-run".into(), dir.display().to_string()];
    assert!(study_model_options(&dir, &mut args, None, false).is_err());
    let cli = dir.join("colm-cli");
    std::fs::write(&cli, "snapshot").unwrap();
    std::fs::write(
        dir.join("model-version.json"),
        serde_json::json!({
            "name": "legacy", "head": "old-head", "cli": cli
        })
        .to_string(),
    )
    .unwrap();
    let original = args.clone();
    study_model_options(&dir, &mut args, None, false).unwrap();
    assert_eq!(args, original);
    assert!(study_model_options(&dir, &mut args, None, true).is_err());
    let selected = colm_model::VersionRef {
        id: "official".into(),
        revision: 1,
    };
    assert!(study_model_options(&dir, &mut args, Some(&selected), false).is_err());
    std::fs::remove_file(cli).unwrap();
    assert!(study_model_options(&dir, &mut args, None, false).is_err());
    std::fs::write(
        dir.join("model-version.json"),
        serde_json::json!({"model_revision": {"version": {"id": "older", "revision": 2}}})
            .to_string(),
    )
    .unwrap();
    assert!(study_model_options(&dir, &mut args, Some(&selected), false).is_err());
    study_model_options(&dir, &mut args, None, true).unwrap();
    assert!(args.windows(2).any(|pair| pair == ["--model-id", "older"]));
    assert!(args
        .windows(2)
        .any(|pair| pair == ["--model-revision", "2"]));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn explicit_threads_override_environment_for_budget_and_child() {
    assert_eq!(
        effective_threads(Some(4), Some(OsStr::new("32")), 16),
        Some(4)
    );
    assert_eq!(
        effective_threads(None, Some(OsStr::new("32")), 16),
        Some(32)
    );
    assert_eq!(effective_threads(None, Some(OsStr::new("0")), 16), Some(16));
    assert_eq!(effective_threads(None, None, 16), None);
    let mut command = std::process::Command::new("unused");
    command.env("RAYON_NUM_THREADS", "32");
    configure_run_threads(&mut command, Some(4));
    assert_eq!(execution_environment(&command)["RAYON_NUM_THREADS"], "4");
    command.env_remove("RAYON_NUM_THREADS");
    assert!(execution_environment(&command)["RAYON_NUM_THREADS"].is_null());
}

#[cfg(unix)]
#[test]
fn case_path_aliases_share_registration_lookup_and_cancellation() {
    let root = creation_test_dir("aliases");
    std::fs::create_dir_all(root.join("case")).unwrap();
    std::os::unix::fs::symlink(root.join("case"), root.join("alias")).unwrap();
    let case = root.join("case").display().to_string();
    let alias = format!("{}/alias/", root.display());
    let processes = RunProcesses::default();
    processes.prepare(std::slice::from_ref(&case)).unwrap();
    assert!(processes.prepare(std::slice::from_ref(&alias)).is_err());
    assert!(processes.remember(&alias, 42).unwrap());
    assert_eq!(processes.running_pid(&case).unwrap(), Some(42));
    processes.forget(&alias).unwrap();
    assert!(processes.running_pid(&case).unwrap().is_none());
    processes.prepare(std::slice::from_ref(&case)).unwrap();
    assert_eq!(processes.cancel(Some(vec![alias.clone()])).unwrap(), 1);
    assert!(processes.forget(&case).unwrap());
    assert!(processes.prepare(&[case, alias]).is_err());
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[test]
fn migration_cancel_before_spawn_does_not_execute_command() {
    let processes = RunProcesses::default();
    let case = creation_test_dir("migration-before").display().to_string();
    processes.prepare(std::slice::from_ref(&case)).unwrap();
    processes.cancel(Some(vec![case.clone()])).unwrap();
    let mut command = std::process::Command::new("must-never-be-launched");
    let error = capture_registered_command(&mut command, &processes, &case, None).unwrap_err();
    assert!(error.contains("Migration cancelled"), "{error}");
    assert!(processes.forget(&case).unwrap());
}

#[cfg(unix)]
#[test]
fn migration_cancel_terminates_registered_process_and_keeps_cancelled_status() {
    let _serial = CHILD_PROCESS_TEST_LOCK.lock().unwrap();
    let processes = RunProcesses::default();
    let case = creation_test_dir("migration-live").display().to_string();
    processes.prepare(std::slice::from_ref(&case)).unwrap();
    let worker_processes = processes.clone();
    let worker_case = case.clone();
    let worker = std::thread::spawn(move || {
        let mut command = std::process::Command::new("sh");
        command.args(["-c", "exec sleep 30"]);
        capture_registered_command(&mut command, &worker_processes, &worker_case, None)
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while processes.running_pid(&case).unwrap().is_none() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(processes.running_pid(&case).unwrap().is_some());
    assert_eq!(processes.cancel(Some(vec![case.clone()])).unwrap(), 1);
    assert!(worker.join().unwrap().is_err());
    assert!(processes.forget(&case).unwrap());
}

#[cfg(unix)]
#[test]
fn migration_preparation_is_registered_and_releases_on_import_failure() {
    let _serial = CHILD_PROCESS_TEST_LOCK.lock().unwrap();
    let case = creation_test_dir("migration-import").display().to_string();
    let preparing_case = case.clone();
    let result = tauri::async_runtime::block_on(capture_migration(
        vec!["model-migrate-case".into(), case.clone()],
        move || {
            // 模拟历史导入仍在进行时，用户已经发来停止请求。
            assert_eq!(
                migration_processes()
                    .cancel(Some(vec![preparing_case.clone()]))
                    .unwrap(),
                1
            );
            assert!(migration_processes()
                .inner
                .lock()
                .unwrap()
                .cancelled
                .contains(&run_process_key(&preparing_case).unwrap()));
            Err("import failed before any sidecar launch".into())
        },
    ));
    assert_eq!(
        result.unwrap_err(),
        "import failed before any sidecar launch"
    );
    migration_processes()
        .prepare(std::slice::from_ref(&case))
        .unwrap();
    assert!(
        !migration_processes().forget(&case).unwrap(),
        "old cancellation was released with its reservation"
    );
}

#[test]
fn timed_out_probes_release_active_slots_and_reserve_only_their_paths() {
    let pool = Arc::new(SiteProbePool::default());
    let (release, waiting) = std::sync::mpsc::channel::<()>();
    let waiting = Arc::new(Mutex::new(waiting));
    for index in 0..4 {
        let waiting = waiting.clone();
        let result = bounded_site_probe(
            pool.clone(),
            format!("hung-{index}").into(),
            Duration::from_millis(20),
            move |_| {
                waiting.lock().unwrap().recv().unwrap();
                Ok(true)
            },
        );
        assert!(result.unwrap_err().contains("timed out"));
    }
    assert_eq!(pool.active.load(Ordering::SeqCst), 0);
    assert_eq!(pool.workers.lock().unwrap().len(), 4);
    let retry = bounded_site_probe::<bool>(
        pool.clone(),
        "hung-0".into(),
        Duration::from_secs(1),
        |_| panic!("the previous worker still owns this path"),
    );
    assert!(retry.unwrap_err().contains("still waiting for storage"));
    assert!(bounded_site_probe(
        pool.clone(),
        "healthy".into(),
        Duration::from_secs(1),
        |_| { Ok(true) }
    )
    .unwrap());
    for _ in 0..4 {
        release.send(()).unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    while !pool.workers.lock().unwrap().is_empty() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        bounded_site_probe(pool, "hung-0".into(), Duration::from_secs(1), |_| Ok(true)).unwrap()
    );
}

#[test]
fn outstanding_site_probe_workers_are_bounded() {
    let pool = Arc::new(SiteProbePool::default());
    for index in 0..32 {
        pool.workers.lock().unwrap().insert(
            format!("hung-{index}").into(),
            Arc::new(AtomicBool::new(true)),
        );
    }
    let result = bounded_site_probe::<bool>(pool, "extra".into(), Duration::from_secs(1), |_| {
        panic!("no worker may start after the outstanding worker limit")
    });
    assert!(result
        .unwrap_err()
        .contains("Too many unfinished site probes"));
}

#[test]
#[cfg(unix)]
fn site_probe_deadline_terminates_and_reaps_sidecar() {
    let pool = Arc::new(SiteProbePool::default());
    let (send, receive) = std::sync::mpsc::channel();
    let result = bounded_site_probe(
        pool.clone(),
        "subprocess".into(),
        Duration::from_millis(100),
        move |probe| {
            let mut command = std::process::Command::new("sh");
            command.args(["-c", "echo $$; exec sleep 30"]);
            let result = probe.capture_command(&mut command);
            send.send(result).unwrap();
            Ok(())
        },
    );
    assert!(result.unwrap_err().contains("timed out"));
    assert!(receive
        .recv_timeout(Duration::from_secs(3))
        .unwrap()
        .unwrap_err()
        .contains("timed out"));
    let deadline = Instant::now() + Duration::from_secs(2);
    while !pool.workers.lock().unwrap().is_empty() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn site_probe_waits_for_admission_within_original_deadline() {
    let pool = Arc::new(SiteProbePool::default());
    pool.active.store(4, Ordering::SeqCst);
    let release_pool = pool.clone();
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(40));
        release_pool.active.fetch_sub(1, Ordering::SeqCst);
    });
    let started = Instant::now();
    let result = bounded_site_probe(
        pool.clone(),
        "queued".into(),
        Duration::from_millis(500),
        move |probe| {
            assert!(probe.deadline <= started + Duration::from_millis(510));
            assert!(Instant::now().duration_since(started) >= Duration::from_millis(30));
            Ok(true)
        },
    );
    release.join().unwrap();
    assert!(result.unwrap());
    assert_eq!(pool.active.load(Ordering::SeqCst), 3);
}

fn write_test_kernel_dir(dir: &std::path::Path, preset: &str, programs: &[(&str, &[u8])]) {
    std::fs::create_dir_all(dir).unwrap();
    let mut hashes = serde_json::Map::new();
    for (prog, bytes) in programs {
        std::fs::write(dir.join(colm_kernel::program_file(prog)), bytes).unwrap();
        hashes.insert(
            (*prog).into(),
            serde_json::Value::String(colm_kernel::sha256_hex(bytes)),
        );
    }
    let manifest = serde_json::json!({
        "schema": 1,
        "preset": preset,
        "platform": std::env::consts::OS,
        "colm_git_sha": "test",
        "generator_args": "SinglePoint LULC_IGBP CaMaOFF CROPOFF",
        "build_profile": "production",
        "macros": ["SinglePoint", "LULC_IGBP"],
        "built_with": "test",
        "netcdf_c": "test",
        "netcdf_fortran": "test",
        "hdf5": "",
        "sha256": hashes,
    });
    std::fs::write(
        dir.join("manifest.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
}

#[test]
fn list_kernels_in_roots_accepts_present_binaries_without_hashing_and_skips_incomplete_presets() {
    let root = std::env::temp_dir().join(format!("colm-list-kernels-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let primary = root.join("primary");
    let fallback = root.join("fallback");
    std::fs::create_dir_all(&primary).unwrap();
    std::fs::create_dir_all(&fallback).unwrap();

    // 有效预设（usgs）与内容与清单不符的预设（default）：列表枚举阶段均应列出。
    let valid_bins = [
        ("mksrfdata", b"a".as_slice()),
        ("mkinidata", b"b".as_slice()),
        ("colm", b"c".as_slice()),
    ];
    write_test_kernel_dir(&primary.join("usgs"), "usgs", &valid_bins);
    write_test_kernel_dir(&primary.join("default"), "default", &valid_bins);
    std::fs::write(
        primary
            .join("default")
            .join(colm_kernel::program_file("colm")),
        b"tampered-bytes",
    )
    .unwrap();

    // 缺少 colm 二进制的预设、_runtime 目录、顶层普通文件均应跳过。
    write_test_kernel_dir(&primary.join("incomplete"), "incomplete", &valid_bins[..2]);
    std::fs::create_dir_all(primary.join("_runtime/bin")).unwrap();
    std::fs::write(primary.join(".DS_Store"), b"noise").unwrap();

    // 回落目录不应和第一层非空目录混在一起。
    write_test_kernel_dir(&fallback.join("crop"), "crop", &valid_bins);

    let entries =
        list_kernels_in_roots(&[root.join("nonexistent"), primary.clone(), fallback.clone()]);
    let presets: Vec<&str> = entries.iter().map(|entry| entry.preset.as_str()).collect();
    assert_eq!(presets, vec!["default", "usgs"]);

    // 若第一层没有任何有效预设，则落到第二层。
    let empty_first = root.join("empty-first");
    std::fs::create_dir_all(&empty_first).unwrap();
    let fallback_entries = list_kernels_in_roots(&[empty_first, fallback]);
    let fallback_presets: Vec<&str> = fallback_entries
        .iter()
        .map(|entry| entry.preset.as_str())
        .collect();
    assert_eq!(fallback_presets, vec!["crop"]);

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn in_flight_kernel_scan_deduplicates_concurrent_calls_and_rescans_after_completion() {
    let coordinator = Arc::new(InFlightKernelScan::default());
    let calls = Arc::new(AtomicUsize::new(0));
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();

    let first_coord = coordinator.clone();
    let first_calls = calls.clone();
    let first = std::thread::spawn(move || {
        first_coord.run(move || {
            let n = first_calls.fetch_add(1, Ordering::SeqCst) + 1;
            entered_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            Ok(vec![KernelEntry {
                preset: format!("scan-{n}"),
                dir: "/kernels/default".into(),
                generator_args: String::new(),
                macros: Vec::new(),
                colm_git_sha: String::new(),
                platform: String::new(),
            }])
        })
    });

    entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();

    let second_coord = coordinator.clone();
    let second_calls = calls.clone();
    let second = std::thread::spawn(move || {
        second_coord.run(move || {
            second_calls.fetch_add(1, Ordering::SeqCst);
            Ok(Vec::new())
        })
    });

    // 确保第二个线程已进入等待队列，而不是立刻跑起第二次扫描。
    std::thread::sleep(Duration::from_millis(30));
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    release_tx.send(()).unwrap();
    let res1 = first.join().unwrap().unwrap();
    let res2 = second.join().unwrap().unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(res1[0].preset, "scan-1");
    assert_eq!(res2[0].preset, "scan-1");

    // 完成后不永久缓存：下一次调用会重新扫描。
    let res3 = coordinator
        .run(|| {
            let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
            Ok(vec![KernelEntry {
                preset: format!("scan-{n}"),
                dir: "/kernels/default".into(),
                generator_args: String::new(),
                macros: Vec::new(),
                colm_git_sha: String::new(),
                platform: String::new(),
            }])
        })
        .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(res3[0].preset, "scan-2");
}

#[test]
fn in_flight_kernel_scan_unblocks_waiters_and_recovers_after_panic() {
    let coordinator = Arc::new(InFlightKernelScan::default());
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();

    let first_coord = coordinator.clone();
    let first = std::thread::spawn(move || {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _ = first_coord.run(move || {
                entered_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                panic!("simulated panic during kernel scan");
            });
        }))
    });

    entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();

    let second_coord = coordinator.clone();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let second = std::thread::spawn(move || {
        let res = second_coord.run(|| Ok(Vec::new()));
        done_tx.send(res).unwrap();
    });

    std::thread::sleep(Duration::from_millis(30));
    release_tx.send(()).unwrap();

    assert!(first.join().unwrap().is_err());
    let waiter_err = done_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("waiter must be unblocked when leader panics")
        .err()
        .expect("waiter receives error after leader panic");
    assert!(
        waiter_err.contains("Kernel scan aborted unexpectedly"),
        "{waiter_err}"
    );
    second.join().unwrap();

    // 槽位已释放，后续扫描可正常恢复。
    let recovered = coordinator
        .run(|| {
            Ok(vec![KernelEntry {
                preset: "default".into(),
                dir: "/kernels/default".into(),
                generator_args: String::new(),
                macros: Vec::new(),
                colm_git_sha: String::new(),
                platform: String::new(),
            }])
        })
        .unwrap();
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].preset, "default");
}

#[cfg(unix)]
#[test]
fn shutdown_stops_pruning_before_waiting_for_launch_locks_even_if_registration_is_late() {
    let _serial = CHILD_PROCESS_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let spawn = || {
        let mut cmd = std::process::Command::new("sleep");
        cmd.arg("10");
        colm_kernel::run::top_level_sidecar(&mut cmd)
            .spawn()
            .unwrap()
    };
    let mut first = spawn();
    let first_guard = register_child(first.id(), ChildOwner::ModelPrune);
    let mut late = spawn();
    let runs = RunProcesses::default();
    let launch_guard = runs.inner.lock().unwrap();
    stop_pruning_on_shutdown();
    let late_guard = register_child(late.id(), ChildOwner::ModelPrune);
    STOP_PRUNING.store(false, Ordering::Release);
    drop(launch_guard);
    assert!(first_guard.stopped() && late_guard.stopped());
    assert!(!first.wait().unwrap().success());
    assert!(!late.wait().unwrap().success());
}
