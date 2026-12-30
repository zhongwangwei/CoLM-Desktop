//! colm-rs 驱动里的纯函数。

use super::*;

#[test]
fn optional_baseflow_defaults_only_for_missing_files_or_fields() -> Result<()> {
    let root = std::env::temp_dir().join(colm_runtime::cdr_io::new_cdr_checkpoint_id());
    let layout = colm_case::Layout::new(&root);
    let read = |block| read_block_baseflow_scales(&layout, "site", block, 2);
    assert_eq!(read("missing")?, None);
    let dir = layout.out().join("site/restart/ParaOpt");
    std::fs::create_dir_all(&dir)?;
    let path = |block| dir.join(format!("site_baseflow_{block}.nc"));
    netcdf::create(path("empty"))?.close()?;
    assert_eq!(read("empty")?, None);
    std::fs::write(path("bad"), b"invalid NetCDF")?;
    assert!(read("bad").is_err());
    for (block, patches, dims) in [
        ("valid", 2, &["patch"][..]),
        ("long", 3, &["patch"]),
        ("short", 1, &["patch"]),
        ("rank", 2, &["patch", "extra"]),
    ] {
        let mut file = netcdf::create(path(block))?;
        file.add_dimension("patch", patches)?;
        file.add_dimension("extra", 1)?;
        file.add_variable::<f64>("scale_baseflow", dims)?
            .put_values(&[0.5, 1.5, 2.5][..patches], ..)?;
        file.close()?;
        if block == "valid" {
            assert_eq!(read(block)?, Some(vec![0.5, 1.5]));
        } else {
            assert!(read(block).is_err(), "accepted {block} baseflow");
        }
    }
    std::fs::remove_dir_all(root)?;
    Ok(())
}

fn day(year: i32, julian_day: u16) -> CalendarTime {
    CalendarTime {
        year,
        julian_day,
        seconds: 0,
    }
}

/// 2000 年以后每个年末都换土地覆盖；以前只在换入 1990、1995、2000 时换。
#[test]
fn lulcc_year_ends_follow_the_next_year() {
    let end = |start| {
        let boundary = lulcc_year_end(start);
        (boundary.year, boundary.julian_day, boundary.seconds)
    };
    assert_eq!(end(day(2005, 100)), (2005, 365, 86_400));
    assert_eq!(end(day(2003, 1)), (2003, 365, 86_400));
    assert_eq!(end(day(1995, 364)), (1999, 365, 86_400));
    assert_eq!(end(day(1990, 1)), (1994, 365, 86_400));
    assert_eq!(end(day(1985, 1)), (1989, 365, 86_400));
    assert_eq!(end(day(1996, 1)), (1999, 365, 86_400));
    // 闰年的年末是第 366 天。
    assert_eq!(end(day(2008, 1)), (2008, 366, 86_400));
}

fn parse_arguments(args: &[&str]) -> Result<Arguments> {
    Arguments::parse(args.iter().map(|arg| (*arg).to_owned()))
}

#[test]
fn spmd_flags_are_parsed_and_must_come_together() {
    let arguments = parse_arguments(&[
        "case",
        "--land-cover",
        "igbp",
        "--case-outputs",
        "--spmd-check",
        "--rank",
        "2",
        "--ranks",
        "4",
    ])
    .unwrap();
    assert!(arguments.spmd_check);
    assert_eq!(arguments.rank, Some(2));
    assert_eq!(arguments.ranks, Some(4));

    let error = parse_arguments(&[
        "case",
        "--land-cover",
        "igbp",
        "--case-outputs",
        "--rank",
        "1",
    ])
    .err()
    .expect("--rank without --ranks must be rejected");
    assert!(format!("{error:#}").contains("--rank and --ranks"));

    let error = parse_arguments(&[
        "case",
        "--land-cover",
        "igbp",
        "--case-outputs",
        "--rank",
        "4",
        "--ranks",
        "4",
    ])
    .err()
    .expect("an out-of-range rank must be rejected");
    assert!(format!("{error:#}").contains("outside 0..4"));
}

#[test]
fn explicit_ranks_are_recognized_and_size_one_stays_single_process() {
    let arguments = parse_arguments(&[
        "case",
        "--land-cover",
        "igbp",
        "--case-outputs",
        "--rank",
        "1",
        "--ranks",
        "2",
    ])
    .unwrap();
    let info = requested_rank_info(&arguments)
        .unwrap()
        .expect("two ranks must be recognized");
    assert_eq!((info.rank(), info.size()), (1, 2));

    let arguments = parse_arguments(&[
        "case",
        "--land-cover",
        "igbp",
        "--case-outputs",
        "--rank",
        "0",
        "--ranks",
        "1",
    ])
    .unwrap();
    assert!(requested_rank_info(&arguments).unwrap().is_none());
}

#[test]
fn spmd_rendezvous_path_is_unique_per_slurm_job_and_step() {
    let env = |name: &str| match name {
        "SLURM_JOB_ID" => Some("job123".to_owned()),
        "SLURM_STEP_ID" => Some("456".to_owned()),
        _ => None,
    };
    assert_eq!(
        spmd_rendezvous_path(std::path::Path::new("/out"), env),
        std::path::PathBuf::from("/out/.colm-spmd/endpoint-jobjob123-step456")
    );
    let plain = spmd_rendezvous_path(std::path::Path::new("/out"), |_| None);
    assert_eq!(plain, std::path::PathBuf::from("/out/.colm-spmd/endpoint"));
    let custom = spmd_rendezvous_path(std::path::Path::new("/out"), |name| {
        (name == "COLM_SPMD_RENDEZVOUS").then(|| "/shared/endpoint".to_owned())
    });
    assert_eq!(custom, std::path::PathBuf::from("/shared/endpoint"));
}

/// 实测过的上游行为：`DEF_simulation_time%end_sec = 0` 时，Fortran 的
/// `2005-01-01 00:00 → 2005-01-02 00:00` 窗口跑 48 个 30 分钟步，最后一步的
/// `end_time` 在 `RuntimeClock` 里记成「1 月 1 日 86400 秒」。逐个 step 的
/// `end_time` 必须用同一种表示去比较，否则窗口跑完也认为没跑过任何一步。
#[test]
fn a_midnight_window_end_is_compared_in_the_clock_representation() {
    use colm_core::{CalendarTime, RuntimeClock};

    let start = CalendarTime {
        year: 2005,
        julian_day: 1,
        seconds: 0,
    };
    let end = CalendarTime {
        year: 2005,
        julian_day: 2,
        seconds: 0,
    };
    let clock_end = clock_style_end(end);
    assert_eq!(
        clock_end,
        CalendarTime {
            year: 2005,
            julian_day: 1,
            seconds: 86_400
        }
    );

    let mut clock = RuntimeClock::new(start, end, start, 1800.0, 0).unwrap();
    let mut last = None;
    while let Some(step) = clock.next_step() {
        last = Some(step.end_time);
    }
    assert_eq!(
        last,
        Some(clock_end),
        "the window must end at the clock's own representation"
    );
}

/// 年初的 `sec = 0` 终点要落到上一年的最后一天 86400 秒（闰年 366）。
#[test]
fn a_new_year_midnight_end_falls_back_to_the_previous_year() {
    let end = CalendarTime {
        year: 2004,
        julian_day: 1,
        seconds: 0,
    };
    assert_eq!(
        clock_style_end(end),
        CalendarTime {
            year: 2003,
            julian_day: 365,
            seconds: 86_400
        }
    );
    let leap_end = CalendarTime {
        year: 2005,
        julian_day: 1,
        seconds: 0,
    };
    assert_eq!(
        clock_style_end(leap_end),
        CalendarTime {
            year: 2004,
            julian_day: 366,
            seconds: 86_400
        }
    );
}

#[test]
fn lake_only_block_writes_no_land_cdr_sidecar_and_resumes_cleanly() {
    use colm_core::material::MaterialSet;
    use colm_runtime::cdr::CdrRuntime;

    let tmp_dir = std::env::temp_dir().join(format!("colm_rs_lake_cdr_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).unwrap();

    let mut set = MaterialSet::default();
    let idx = set.append_cdr_solutes().unwrap();
    let loaded = colm_runtime::cdr::parse_cdr_toml(
        "[cdr]\nenabled = true\n",
        None,
        PathBuf::from("cdr.toml"),
    )
    .unwrap();
    let cdr_rt = CdrRuntime::from_loaded(&loaded, idx).unwrap();

    let restart_path = tmp_dir.join("case_restart_2025-01-01-01800_N00E000.nc");
    {
        let mut f = netcdf::create(&restart_path).unwrap();
        f.add_dimension("patch", 1).unwrap();
        f.add_variable::<f64>("t_soisno", &["patch"])
            .unwrap()
            .put_values(&[285.0], ..)
            .unwrap();
    }

    // Lake-only / non-soil block writes no land CDR sidecar (write_land_cdr_restart_if_active
    // checks states.iter().any(|s| s.cdr.is_some()), which is false when patch_type != 0).
    let states: Vec<StandardLctSnowSoilState> = Vec::new();
    let wrote = write_land_cdr_restart_if_active(
        &restart_path,
        &states,
        Some(&cdr_rt.restart_metadata()),
        "ckpt-lake",
        false,
    )
    .unwrap();
    assert!(!wrote);
    let sidecar = colm_runtime::cdr_io::cdr_restart_sidecar_path(&restart_path).unwrap();
    assert!(
        !sidecar.exists(),
        "lake-only block should not write a land CDR sidecar"
    );

    // Resuming a non-soil block with seed_aqueous_pools=false must NOT demand a land sidecar.
    let loaded_none =
        load_land_cdr_sidecar_if_needed(Some(&restart_path), false, false, &cdr_rt, 1).unwrap();
    assert!(loaded_none.is_none());

    // Conversely, a soil block resuming evolved CDR aqueous tracers without a sidecar must fail.
    let soil_err =
        load_land_cdr_sidecar_if_needed(Some(&restart_path), true, false, &cdr_rt, 1).unwrap_err();
    assert!(format!("{soil_err:#}").contains("required CDR sidecar"));

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn cdr_restart_rejects_checkpoint_mismatch_and_refuses_to_mix_cold_aqueous_with_old_sidecar() {
    use colm_core::cdr::{
        BgcCdrDiagnostics, ErwLayerState, ErwPatchState, ErwStepFluxes, PsdBinState, SOIL_LAYERS,
    };
    use colm_core::material::MaterialSet;
    use colm_runtime::cdr::CdrRuntime;

    let tmp_dir = std::env::temp_dir().join(format!("colm_rs_ckpt_cdr_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).unwrap();

    let mut set = MaterialSet::default();
    let idx = set.append_cdr_solutes().unwrap();
    let loaded = colm_runtime::cdr::parse_cdr_toml(
        "[cdr]\nenabled = true\n",
        None,
        PathBuf::from("cdr.toml"),
    )
    .unwrap();
    let cdr_rt = CdrRuntime::from_loaded(&loaded, idx).unwrap();

    let restart_path = tmp_dir.join("case_restart_2025-01-01-03600_N00E000.nc");
    {
        let mut f = netcdf::create(&restart_path).unwrap();
        f.add_dimension("patch", 1).unwrap();
        f.add_variable::<f64>("t_soisno", &["patch"])
            .unwrap()
            .put_values(&[285.0], ..)
            .unwrap();
    }
    let sidecar = colm_runtime::cdr_io::cdr_restart_sidecar_path(&restart_path).unwrap();
    let mut erw = ErwPatchState {
        layers: (0..SOIL_LAYERS)
            .map(|_| ErwLayerState {
                soil_ph_pw: 6.2,
                soil_ph_lab: 6.0,
                pco2_atm: 0.004,
                cec_molc_m2: 10.0,
                appelo_alpha: 3.4,
                exch_ca_molc_m2: 5.0,
                exch_mg_molc_m2: 1.5,
                exch_nak_molc_m2: 0.5,
                exch_al_molc_m2: 0.1,
                exch_h_molc_m2: 2.9,
                soil_sic_mol_m2: 0.0,
                soil_amsi_mol_m2: 0.0,
                beerling_ta_offset_mol_l: 0.0,
                bins: vec![PsdBinState {
                    radius_m: 1.0e-5,
                    count_per_m2: 1.0,
                    mass_kg_m2: 0.5,
                }],
            })
            .collect(),
        applied_rock_cum_kg_m2: 10.0,
        dissolved_rock_cum_kg_m2: 2.0,
        cdr_soil_cum_mol_m2: 0.3,
        baseline_soil_ph_pw: [6.0; SOIL_LAYERS],
        baseline_divalent_mol_l: [1.0e-3; SOIL_LAYERS],
        baseline_aq_conc_mol_l: [0.0; 6],
        last_bgc_diag: BgcCdrDiagnostics::new(SOIL_LAYERS),
        last_fluxes: ErwStepFluxes::default(),
    };
    erw.layers[0].bins[0].mass_kg_m2 = 0.5;
    let meta = cdr_rt.restart_metadata();

    // 1. Interrupted write leaves new unstamped main restart + old sidecar -> rejected whether seeding or not.
    colm_runtime::cdr_io::write_cdr_restart(
        &sidecar,
        Some(&[Some(erw.clone())]),
        None,
        Some(&meta),
        Some("ckpt-old"),
    )
    .unwrap();
    let mix_err =
        load_land_cdr_sidecar_if_needed(Some(&restart_path), true, true, &cdr_rt, 1).unwrap_err();
    assert!(format!("{mix_err:#}").contains("refusing to mix"));
    let unstamped_err =
        load_land_cdr_sidecar_if_needed(Some(&restart_path), true, false, &cdr_rt, 1).unwrap_err();
    assert!(format!("{unstamped_err:#}").contains("cdr_checkpoint_id"));

    // 2. Stamped with a DIFFERENT checkpoint ID -> rejected!
    let member = colm_runtime::cdr_io::land_checkpoint_member(&restart_path).unwrap();
    colm_runtime::cdr_io::stamp_restart_cdr_checkpoint(&restart_path, "ckpt-new", &member, false)
        .unwrap();
    let mismatch_err =
        load_land_cdr_sidecar_if_needed(Some(&restart_path), true, false, &cdr_rt, 1).unwrap_err();
    assert!(format!("{mismatch_err:#}").contains("checkpoint ID mismatch"));

    // 3. Stamped with matching checkpoint ID & member -> accepted and restores state cleanly!
    colm_runtime::cdr_io::write_cdr_restart_with_member(
        &sidecar,
        Some(&[Some(erw.clone())]),
        None,
        Some(&meta),
        Some("ckpt-new"),
        Some(&member),
    )
    .unwrap();
    let restored = load_land_cdr_sidecar_if_needed(Some(&restart_path), true, false, &cdr_rt, 1)
        .unwrap()
        .expect("matching checkpoint ID must restore land CDR state");
    assert_eq!(restored, vec![Some(erw)]);

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn cdr_checkpoint_set_enforces_single_batch_id_across_blocks_river_and_open_history_window() {
    use colm_core::cdr::{
        BgcCdrDiagnostics, ErwLayerState, ErwPatchState, ErwStepFluxes, PsdBinState, SOIL_LAYERS,
    };
    use colm_core::material::MaterialSet;
    use colm_hist::schedule::ScheduledRecord;
    use colm_runtime::cdr::CdrRuntime;
    use colm_runtime::cdr_io::{
        land_checkpoint_member, read_restart_cdr_hist_window_open, read_restart_checkpoint_id,
        read_restart_checkpoint_member, river_checkpoint_member, stamp_restart_cdr_checkpoint,
        write_cdr_hist_window, CdrHistoryAccumulator, CdrPatchHistorySnapshot,
    };

    let tmp_dir = std::env::temp_dir().join(format!("colm_rs_ckpt_set_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).unwrap();

    let mut set = MaterialSet::default();
    let idx = set.append_cdr_solutes().unwrap();
    let loaded = colm_runtime::cdr::parse_cdr_toml(
        "[cdr]\nenabled = true\n",
        None,
        PathBuf::from("cdr.toml"),
    )
    .unwrap();
    let cdr_rt = CdrRuntime::from_loaded(&loaded, idx).unwrap();

    let mut acc = CdrHistoryAccumulator::new_with_records(
        tmp_dir.join("hist"),
        "demo".to_owned(),
        vec![ScheduledRecord {
            record: 0,
            suffix: "2025-01".to_owned(),
            write_at_tick: colm_hist::schedule::tick_seconds(2025, 1, 3600).unwrap(),
            label_minutes: 1060,
            natural_boundary: true,
        }],
        cdr_rt.solute_indices,
        false,
        None,
    );
    let erw = ErwPatchState {
        layers: (0..SOIL_LAYERS)
            .map(|_| ErwLayerState {
                soil_ph_pw: 6.2,
                soil_ph_lab: 6.0,
                pco2_atm: 0.004,
                cec_molc_m2: 10.0,
                appelo_alpha: 3.4,
                exch_ca_molc_m2: 5.0,
                exch_mg_molc_m2: 1.5,
                exch_nak_molc_m2: 0.5,
                exch_al_molc_m2: 0.1,
                exch_h_molc_m2: 2.9,
                soil_sic_mol_m2: 0.0,
                soil_amsi_mol_m2: 0.0,
                beerling_ta_offset_mol_l: 0.0,
                bins: vec![PsdBinState::default()],
            })
            .collect(),
        applied_rock_cum_kg_m2: 10.0,
        dissolved_rock_cum_kg_m2: 2.0,
        cdr_soil_cum_mol_m2: 0.3,
        baseline_soil_ph_pw: [6.0; SOIL_LAYERS],
        baseline_divalent_mol_l: [1.0e-3; SOIL_LAYERS],
        baseline_aq_conc_mol_l: [0.0; 6],
        last_bgc_diag: BgcCdrDiagnostics::new(SOIL_LAYERS),
        last_fluxes: ErwStepFluxes {
            dissolution_kg_m2_s: 1.0e-7,
            cdr_soil_mol_m2_s: 2.0e-7,
            ..ErwStepFluxes::default()
        },
    };
    let patch_snap = [CdrPatchHistorySnapshot {
        soil_dz_m: [0.1; SOIL_LAYERS],
        erw: Some(&erw),
        material_step: None,
    }];
    acc.push_snapshots(
        CalendarTime {
            year: 2025,
            julian_day: 1,
            seconds: 1800,
        },
        1800.0,
        false,
        &patch_snap,
        None,
    )
    .unwrap();
    let snap = acc
        .snapshot_window()
        .expect("expected open half-hour window");

    let mk_nc = |name: &str| {
        let p = tmp_dir.join(name);
        let mut f = netcdf::create(&p).unwrap();
        f.add_dimension("patch", 1).unwrap();
        f.add_variable::<f64>("t_soisno", &["patch"])
            .unwrap()
            .put_values(&[285.0], ..)
            .unwrap();
        p
    };
    let b0 = mk_nc("b0.nc");
    let b1 = mk_nc("b1.nc");
    let riv = mk_nc("riv.nc");
    let win_path = colm_runtime::cdr_io::cdr_hist_restart_sidecar_path(&b0).unwrap();

    stamp_restart_cdr_checkpoint(&b0, "batch-1", &land_checkpoint_member(&b0).unwrap(), true)
        .unwrap();
    stamp_restart_cdr_checkpoint(&b1, "batch-1", &land_checkpoint_member(&b1).unwrap(), true)
        .unwrap();
    stamp_restart_cdr_checkpoint(
        &riv,
        "batch-1",
        &river_checkpoint_member(&riv).unwrap(),
        true,
    )
    .unwrap();
    assert_eq!(read_restart_cdr_hist_window_open(&b0).unwrap(), Some(true));

    let comp = |p: &PathBuf, restored: bool, expected_member: String| -> CdrCheckpointComponent {
        CdrCheckpointComponent {
            path: p.clone(),
            restored,
            checkpoint_id: read_restart_checkpoint_id(p).unwrap(),
            checkpoint_member: read_restart_checkpoint_member(p).unwrap(),
            hist_window_open: read_restart_cdr_hist_window_open(p).unwrap(),
            expected_member,
        }
    };
    let land_comp =
        |p: &PathBuf, restored: bool| comp(p, restored, land_checkpoint_member(p).unwrap());
    let riv_comp =
        |p: &PathBuf, restored: bool| comp(p, restored, river_checkpoint_member(p).unwrap());

    // 1. Open window declared (cdr_hist_window_open=1) while sidecar is MISSING -> must reject!
    let err_missing_win = validate_cdr_checkpoint_set(
        &[
            land_comp(&b0, true),
            land_comp(&b1, true),
            riv_comp(&riv, true),
        ],
        Some(&win_path),
    )
    .unwrap_err();
    assert!(format!("{err_missing_win:#}").contains("is missing"));

    // 2. Write matching open window sidecar -> validates and restores cleanly!
    write_cdr_hist_window(&win_path, Some(&snap), Some("batch-1")).unwrap();
    let restored = validate_cdr_checkpoint_set(
        &[
            land_comp(&b0, true),
            land_comp(&b1, true),
            riv_comp(&riv, true),
        ],
        Some(&win_path),
    )
    .unwrap()
    .expect("matching batch-1 set must restore window");
    assert_eq!(restored.steps, 1);

    // 3. Cross-block mismatch -> rejected!
    let b1_other = mk_nc("b1_other.nc");
    stamp_restart_cdr_checkpoint(
        &b1_other,
        "batch-2",
        &land_checkpoint_member(&b1_other).unwrap(),
        true,
    )
    .unwrap();
    let err_block = validate_cdr_checkpoint_set(
        &[land_comp(&b0, true), land_comp(&b1_other, true)],
        Some(&win_path),
    )
    .unwrap_err();
    assert!(format!("{err_block:#}").contains("checkpoint ID mismatch"));

    // 4. River batch mismatch -> rejected!
    let riv_other = mk_nc("riv_other.nc");
    stamp_restart_cdr_checkpoint(
        &riv_other,
        "batch-2",
        &river_checkpoint_member(&riv_other).unwrap(),
        true,
    )
    .unwrap();
    let err_riv = validate_cdr_checkpoint_set(
        &[land_comp(&b0, true), riv_comp(&riv_other, true)],
        Some(&win_path),
    )
    .unwrap_err();
    assert!(format!("{err_riv:#}").contains("checkpoint ID mismatch"));

    // 5. Mixed cold + restored components -> rejected!
    let b1_cold = mk_nc("b1_cold.nc");
    let err_mixed = validate_cdr_checkpoint_set(
        &[land_comp(&b0, true), land_comp(&b1_cold, false)],
        Some(&win_path),
    )
    .unwrap_err();
    assert!(format!("{err_mixed:#}").contains("refusing partial recovery"));

    // 6. Closed window declared (cdr_hist_window_open=0) while stale sidecar exists -> rejected!
    let b0_closed = mk_nc("b0_closed.nc");
    stamp_restart_cdr_checkpoint(
        &b0_closed,
        "batch-1",
        &land_checkpoint_member(&b0_closed).unwrap(),
        false,
    )
    .unwrap();
    let err_stale =
        validate_cdr_checkpoint_set(&[land_comp(&b0_closed, true)], Some(&win_path)).unwrap_err();
    assert!(format!("{err_stale:#}").contains("stale sidecar"));

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn cdr_checkpoint_rejects_swapped_identical_shape_block_sidecars_and_block_files() {
    use colm_core::cdr::{
        BgcCdrDiagnostics, ErwLayerState, ErwPatchState, ErwStepFluxes, PsdBinState, SOIL_LAYERS,
    };
    use colm_core::material::MaterialSet;
    use colm_runtime::cdr::CdrRuntime;
    use colm_runtime::cdr_io::{
        cdr_restart_sidecar_path, land_checkpoint_member, read_restart_cdr_hist_window_open,
        read_restart_checkpoint_id, read_restart_checkpoint_member, stamp_restart_cdr_checkpoint,
        write_cdr_restart_with_member,
    };

    let tmp_dir = std::env::temp_dir().join(format!("colm_rs_swap_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).unwrap();

    let mut set = MaterialSet::default();
    let idx = set.append_cdr_solutes().unwrap();
    let loaded = colm_runtime::cdr::parse_cdr_toml(
        "[cdr]\nenabled = true\n",
        None,
        PathBuf::from("cdr.toml"),
    )
    .unwrap();
    let cdr_rt = CdrRuntime::from_loaded(&loaded, idx).unwrap();
    let meta = cdr_rt.restart_metadata();
    let erw = ErwPatchState {
        layers: (0..SOIL_LAYERS)
            .map(|_| ErwLayerState {
                soil_ph_pw: 6.2,
                soil_ph_lab: 6.0,
                pco2_atm: 0.004,
                cec_molc_m2: 10.0,
                appelo_alpha: 3.4,
                exch_ca_molc_m2: 5.0,
                exch_mg_molc_m2: 1.5,
                exch_nak_molc_m2: 0.5,
                exch_al_molc_m2: 0.1,
                exch_h_molc_m2: 2.9,
                soil_sic_mol_m2: 0.0,
                soil_amsi_mol_m2: 0.0,
                beerling_ta_offset_mol_l: 0.0,
                bins: vec![PsdBinState::default(); cdr_rt.psd_template.len()],
            })
            .collect(),
        applied_rock_cum_kg_m2: 5.0,
        dissolved_rock_cum_kg_m2: 1.0,
        cdr_soil_cum_mol_m2: 0.2,
        baseline_soil_ph_pw: [6.0; SOIL_LAYERS],
        baseline_divalent_mol_l: [1.0e-3; SOIL_LAYERS],
        baseline_aq_conc_mol_l: [0.0; 6],
        last_bgc_diag: BgcCdrDiagnostics::new(SOIL_LAYERS),
        last_fluxes: ErwStepFluxes::default(),
    };

    let b0 = tmp_dir.join("case_restart_2020-01-02_lc2020_block0.nc");
    let b1 = tmp_dir.join("case_restart_2020-01-02_lc2020_block1.nc");
    for p in [&b0, &b1] {
        netcdf::create(p).unwrap();
        let member = land_checkpoint_member(p).unwrap();
        let sidecar = cdr_restart_sidecar_path(p).unwrap();
        write_cdr_restart_with_member(
            &sidecar,
            Some(&[Some(erw.clone())]),
            None,
            Some(&meta),
            Some("batch-swap"),
            Some(&member),
        )
        .unwrap();
        stamp_restart_cdr_checkpoint(p, "batch-swap", &member, false).unwrap();
    }

    // 1. Swap ONLY block1's .cdr.nc sidecar onto block0's sidecar path -> must fail member check.
    let s0 = cdr_restart_sidecar_path(&b0).unwrap();
    let s1 = cdr_restart_sidecar_path(&b1).unwrap();
    let s0_orig = tmp_dir.join("s0_orig.cdr.nc");
    std::fs::copy(&s0, &s0_orig).unwrap();
    std::fs::copy(&s1, &s0).unwrap();
    let err_sidecar_swap =
        load_land_cdr_sidecar_if_needed(Some(&b0), true, false, &cdr_rt, 1).unwrap_err();
    assert!(
        format!("{err_sidecar_swap:#}").contains("checkpoint member mismatch"),
        "expected sidecar swap rejection, got: {err_sidecar_swap:#}"
    );

    // 2. Swap BOTH block1's main file AND sidecar onto block0 paths (same batch-swap ID, same 1 patch)
    //    -> rejected by BOTH load_land_cdr_sidecar_if_needed and validate_cdr_checkpoint_set!
    std::fs::copy(&b1, &b0).unwrap();
    let err_full_swap =
        load_land_cdr_sidecar_if_needed(Some(&b0), true, false, &cdr_rt, 1).unwrap_err();
    assert!(
        format!("{err_full_swap:#}").contains("checkpoint member mismatch"),
        "expected full block swap rejection, got: {err_full_swap:#}"
    );
    let comp = |p: &PathBuf| CdrCheckpointComponent {
        path: p.clone(),
        restored: true,
        checkpoint_id: read_restart_checkpoint_id(p).unwrap(),
        checkpoint_member: read_restart_checkpoint_member(p).unwrap(),
        hist_window_open: read_restart_cdr_hist_window_open(p).unwrap(),
        expected_member: land_checkpoint_member(p).unwrap(),
    };
    let err_set_swap = validate_cdr_checkpoint_set(&[comp(&b0), comp(&b1)], None).unwrap_err();
    assert!(
        format!("{err_set_swap:#}").contains("checkpoint member mismatch"),
        "expected set member swap rejection, got: {err_set_swap:#}"
    );

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn cdr_staged_checkpoint_verifies_completeness_publishes_sidecars_first_and_cleans_up() {
    use colm_core::cdr::{
        BgcCdrDiagnostics, ErwLayerState, ErwPatchState, ErwStepFluxes, PsdBinState, SOIL_LAYERS,
    };
    use colm_core::material::MaterialSet;
    use colm_runtime::cdr::CdrRuntime;
    use colm_runtime::cdr_io::{
        cdr_hist_restart_sidecar_path, cdr_restart_sidecar_path, land_checkpoint_member,
        stamp_restart_cdr_checkpoint, write_cdr_restart_with_member,
    };

    let tmp_dir = std::env::temp_dir().join(format!("colm_rs_stage_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    let final_dir = tmp_dir.join("final");
    std::fs::create_dir_all(&final_dir).unwrap();

    let mut set = MaterialSet::default();
    let idx = set.append_cdr_solutes().unwrap();
    let loaded = colm_runtime::cdr::parse_cdr_toml(
        "[cdr]\nenabled = true\n",
        None,
        PathBuf::from("cdr.toml"),
    )
    .unwrap();
    let cdr_rt = CdrRuntime::from_loaded(&loaded, idx).unwrap();
    let meta = cdr_rt.restart_metadata();
    let erw = ErwPatchState {
        layers: (0..SOIL_LAYERS)
            .map(|_| ErwLayerState {
                soil_ph_pw: 6.2,
                soil_ph_lab: 6.0,
                pco2_atm: 0.004,
                cec_molc_m2: 10.0,
                appelo_alpha: 3.4,
                exch_ca_molc_m2: 5.0,
                exch_mg_molc_m2: 1.5,
                exch_nak_molc_m2: 0.5,
                exch_al_molc_m2: 0.1,
                exch_h_molc_m2: 2.9,
                soil_sic_mol_m2: 0.0,
                soil_amsi_mol_m2: 0.0,
                beerling_ta_offset_mol_l: 0.0,
                bins: vec![PsdBinState::default(); cdr_rt.psd_template.len()],
            })
            .collect(),
        applied_rock_cum_kg_m2: 1.0,
        dissolved_rock_cum_kg_m2: 0.2,
        cdr_soil_cum_mol_m2: 0.05,
        baseline_soil_ph_pw: [6.0; SOIL_LAYERS],
        baseline_divalent_mol_l: [1.0e-3; SOIL_LAYERS],
        baseline_aq_conc_mol_l: [0.0; 6],
        last_bgc_diag: BgcCdrDiagnostics::new(SOIL_LAYERS),
        last_fluxes: ErwStepFluxes::default(),
    };

    // Seed a stale open-window sidecar in final_dir that must be cleaned once a closed-window checkpoint publishes.
    let final_main = final_dir.join("case_restart_2020-01-02_lc2020_w180_s90.nc");
    let stale_hist = cdr_hist_restart_sidecar_path(&final_main).unwrap();
    std::fs::write(&stale_hist, b"stale").unwrap();

    // 1. Incomplete stage (main written WITHOUT sidecar or stamps) -> fails verify, Drop removes stage, final_dir untouched.
    let bad_stage_root = final_dir.join(".cdr-stage-bad");
    {
        let stage = StagedCheckpointDir::new(bad_stage_root.clone()).unwrap();
        let staged_main = stage
            .path()
            .join("case_restart_2020-01-02_lc2020_w180_s90.nc");
        netcdf::create(&staged_main).unwrap();
        let err = verify_staged_cdr_checkpoint(
            &[staged_main],
            &[true],
            None,
            false,
            None,
            Some("ckpt-1"),
            false,
        )
        .unwrap_err();
        assert!(format!("{err:#}").contains("missing"));
    }
    assert!(!bad_stage_root.exists(), "dropped stage must be removed");
    assert!(
        !final_main.exists(),
        "failed stage must not publish main file"
    );
    assert!(
        stale_hist.is_file(),
        "failed stage must leave final_dir untouched"
    );

    // 2. Complete stage (closed history window) -> verifies, removes stale .cdr_hist.nc, publishes sidecars+main, cleans stage.
    let good_stage_root = final_dir.join(".cdr-stage-good");
    let mut stage = StagedCheckpointDir::new(good_stage_root.clone()).unwrap();
    let staged_main = stage
        .path()
        .join("case_restart_2020-01-02_lc2020_w180_s90.nc");
    netcdf::create(&staged_main).unwrap();
    let member = land_checkpoint_member(&staged_main).unwrap();
    let staged_sidecar = cdr_restart_sidecar_path(&staged_main).unwrap();
    write_cdr_restart_with_member(
        &staged_sidecar,
        Some(&[Some(erw)]),
        None,
        Some(&meta),
        Some("ckpt-good"),
        Some(&member),
    )
    .unwrap();
    stamp_restart_cdr_checkpoint(&staged_main, "ckpt-good", &member, false).unwrap();
    let staged_win_path = cdr_hist_restart_sidecar_path(&staged_main).unwrap();
    verify_staged_cdr_checkpoint(
        std::slice::from_ref(&staged_main),
        &[true],
        None,
        false,
        Some(&staged_win_path),
        Some("ckpt-good"),
        false,
    )
    .unwrap();
    let stale_names = vec![staged_win_path.file_name().unwrap().to_os_string()];
    publish_staged_checkpoint_dir(stage.path(), &final_dir, &[staged_main], &stale_names).unwrap();
    let _ = std::fs::remove_dir(stage.path());
    stage.disarm();

    assert!(!good_stage_root.exists());
    assert!(
        !stale_hist.exists(),
        "stale .cdr_hist.nc must be removed for closed window"
    );
    assert!(final_main.is_file());
    assert!(cdr_restart_sidecar_path(&final_main).unwrap().is_file());

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn cdr_publish_staged_checkpoint_preserves_old_files_on_delayed_write_error() {
    let dir = std::env::temp_dir().join(colm_runtime::cdr_io::new_cdr_checkpoint_id());
    let stage = dir.join("stage");
    std::fs::create_dir_all(&stage).unwrap();
    for name in ["main.nc", "sidecar.nc"] {
        std::fs::write(dir.join(name), b"old").unwrap();
        std::fs::write(stage.join(name), b"new").unwrap();
    }
    let mut flushed = 0;
    let err = publish_staged_checkpoint_dir_with_sync(
        &stage,
        &dir,
        &[stage.join("main.nc")],
        &[],
        |file| {
            flushed += 1;
            if flushed == 2 {
                return Err(std::io::Error::other("delayed write failure"));
            }
            file.sync_all()
        },
    )
    .unwrap_err();
    assert!(format!("{err:#}").contains("delayed write failure"));
    assert!(!dir.join(CDR_PUBLISH_TXN_FILE).exists());
    for name in ["main.nc", "sidecar.nc"] {
        assert_eq!(std::fs::read(dir.join(name)).unwrap(), b"old");
        assert_eq!(std::fs::read(stage.join(name)).unwrap(), b"new");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn cdr_publish_staged_checkpoint_rolls_back_previous_checkpoint_on_partial_failure() {
    use colm_runtime::cdr_io::{cdr_hist_restart_sidecar_path, cdr_restart_sidecar_path};

    let tmp_dir = std::env::temp_dir().join(format!("colm_rs_pub_rb_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    let final_dir = tmp_dir.join("final");
    let stage_dir = final_dir.join(".cdr-stage-fail");
    std::fs::create_dir_all(&stage_dir).unwrap();

    // Existing intact checkpoint + open-window hist sidecar in final_dir, PLUS an obstructing
    // non-empty directory at one target main filename so Phase B fails AFTER removing stale hist
    // and publishing the sidecar.
    let sidecar_name = cdr_restart_sidecar_path(Path::new("case_restart_2020-01-02_lc2020_b0.nc"))
        .unwrap()
        .file_name()
        .unwrap()
        .to_os_string();
    let hist_name =
        cdr_hist_restart_sidecar_path(Path::new("case_restart_2020-01-02_lc2020_b0.nc"))
            .unwrap()
            .file_name()
            .unwrap()
            .to_os_string();
    let main_name = "case_restart_2020-01-02_lc2020_b0.nc";

    let final_sidecar = final_dir.join(&sidecar_name);
    let final_hist = final_dir.join(&hist_name);
    let final_main_dir = final_dir.join(main_name);
    std::fs::write(&final_sidecar, b"old-sidecar-bytes").unwrap();
    std::fs::write(&final_hist, b"old-hist-bytes").unwrap();
    std::fs::create_dir_all(&final_main_dir).unwrap();
    std::fs::write(final_main_dir.join("keep"), b"obstruct").unwrap();

    let staged_sidecar = stage_dir.join(&sidecar_name);
    let staged_main = stage_dir.join(main_name);
    std::fs::write(&staged_sidecar, b"new-sidecar-bytes").unwrap();
    std::fs::write(&staged_main, b"new-main-bytes").unwrap();

    let err = publish_staged_checkpoint_dir(
        &stage_dir,
        &final_dir,
        std::slice::from_ref(&staged_main),
        std::slice::from_ref(&hist_name),
    )
    .unwrap_err();
    assert!(
        format!("{err:#}").contains("cannot publish staged checkpoint file"),
        "expected publish rename error, got: {err:#}"
    );

    // Every pre-existing file & stale sidecar in final_dir must be restored intact, and journal
    // and backup directories must have been cleaned up.
    assert_eq!(std::fs::read(&final_sidecar).unwrap(), b"old-sidecar-bytes");
    assert_eq!(std::fs::read(&final_hist).unwrap(), b"old-hist-bytes");
    assert!(final_main_dir.is_dir());
    assert!(!final_dir.join(CDR_PUBLISH_TXN_FILE).exists());
    let leftovers: Vec<_> = std::fs::read_dir(&final_dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with(CDR_PUBLISH_MIRROR_PREFIX)
        })
        .collect();
    assert!(
        leftovers.is_empty(),
        "mirror dirs must be cleaned on rollback"
    );

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn cdr_recover_incomplete_checkpoint_publish_restores_previous_checkpoint_after_sigkill() {
    let tmp_dir = std::env::temp_dir().join(format!("colm_rs_sigkill_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    let final_dir = tmp_dir.join("restart");
    let bak_dir_name = format!("{CDR_PUBLISH_MIRROR_PREFIX}crash");
    let bak_dir = final_dir.join(&bak_dir_name);
    std::fs::create_dir_all(&bak_dir).unwrap();

    // Simulate SIGKILL right after Phase B overwrote the sidecar and removed stale hist, while
    // writing a brand-new extra file and leaving the main restart half-published.
    let main_name = "case_restart_2020-01-02_lc2020_b0.nc";
    let sidecar_name = "case_cdr_restart_2020-01-02_lc2020_b0.nc";
    let hist_name = "case_cdr_hist_restart_2020-01-02_lc2020.nc";
    let extra_name = "case_extra_new_file.nc";

    std::fs::write(bak_dir.join(main_name), b"intact-old-main").unwrap();
    std::fs::write(bak_dir.join(sidecar_name), b"intact-old-sidecar").unwrap();
    std::fs::write(bak_dir.join(hist_name), b"intact-old-hist").unwrap();

    std::fs::write(final_dir.join(sidecar_name), b"partial-new-sidecar").unwrap();
    std::fs::write(final_dir.join(main_name), b"partial-new-main").unwrap();
    std::fs::write(final_dir.join(extra_name), b"uncommitted-extra").unwrap();

    let txn = CdrPublishTxn {
        backup_dir: bak_dir_name,
        backed_up_files: vec![
            main_name.to_owned(),
            sidecar_name.to_owned(),
            hist_name.to_owned(),
        ],
        published_files: vec![
            sidecar_name.to_owned(),
            main_name.to_owned(),
            extra_name.to_owned(),
        ],
    };
    std::fs::write(
        final_dir.join(CDR_PUBLISH_TXN_FILE),
        serde_json::to_vec(&txn).unwrap(),
    )
    .unwrap();

    assert!(recover_incomplete_checkpoint_publish(&final_dir).unwrap());
    assert_eq!(
        std::fs::read(final_dir.join(main_name)).unwrap(),
        b"intact-old-main"
    );
    assert_eq!(
        std::fs::read(final_dir.join(sidecar_name)).unwrap(),
        b"intact-old-sidecar"
    );
    assert_eq!(
        std::fs::read(final_dir.join(hist_name)).unwrap(),
        b"intact-old-hist"
    );
    assert!(!final_dir.join(extra_name).exists());
    assert!(!final_dir.join(CDR_PUBLISH_TXN_FILE).exists());
    assert!(!bak_dir.exists());

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn cdr_recover_respects_publish_lock_preserves_legacy_backups_and_rejects_path_traversal() {
    let tmp_dir = std::env::temp_dir().join(format!("colm_rs_lock_safe_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);

    // 1. Concurrent publish lock: a second process calling `recover_incomplete_checkpoint_publish`
    //    must wait until the active publisher commits (removes txn) and drops the lock, rather than
    //    rolling back the live publisher mid-Phase B.
    let live_dir = tmp_dir.join("live");
    let mirror_name = format!("{CDR_PUBLISH_MIRROR_PREFIX}live");
    let mirror_dir = live_dir.join(&mirror_name);
    std::fs::create_dir_all(&mirror_dir).unwrap();
    let main_name = "case_restart_2020-01-02_lc2020_b0.nc";
    std::fs::write(mirror_dir.join(main_name), b"old-main").unwrap();
    std::fs::write(live_dir.join(main_name), b"new-main").unwrap();
    let live_txn = CdrPublishTxn {
        backup_dir: mirror_name,
        backed_up_files: vec![main_name.to_owned()],
        published_files: vec![main_name.to_owned()],
    };
    std::fs::write(
        live_dir.join(CDR_PUBLISH_TXN_FILE),
        serde_json::to_vec(&live_txn).unwrap(),
    )
    .unwrap();
    let lock = acquire_checkpoint_publish_lock(&live_dir).unwrap();
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let done_bg = done.clone();
    let live_dir_bg = live_dir.clone();
    let handle = std::thread::spawn(move || {
        let res = recover_incomplete_checkpoint_publish(&live_dir_bg).unwrap();
        done_bg.store(true, std::sync::atomic::Ordering::SeqCst);
        res
    });
    std::thread::sleep(std::time::Duration::from_millis(80));
    assert!(
        !done.load(std::sync::atomic::Ordering::SeqCst),
        "recovery must block while publisher holds .cdr-publish.lock"
    );
    assert_eq!(
        std::fs::read(live_dir.join(main_name)).unwrap(),
        b"new-main"
    );
    // Publisher commits and releases the lock.
    std::fs::remove_file(live_dir.join(CDR_PUBLISH_TXN_FILE)).unwrap();
    drop(lock);
    assert!(!handle.join().unwrap());
    assert_eq!(
        std::fs::read(live_dir.join(main_name)).unwrap(),
        b"new-main"
    );
    assert!(!mirror_dir.exists());

    // 2. Legacy `.cdr-backup-*` without journal: refuse to delete the only backup of an old crash!
    let legacy_dir = tmp_dir.join("legacy");
    let legacy_bak = legacy_dir.join(".cdr-backup-old");
    std::fs::create_dir_all(&legacy_bak).unwrap();
    std::fs::write(legacy_bak.join(main_name), b"only-old-copy").unwrap();
    let err_legacy = recover_incomplete_checkpoint_publish(&legacy_dir).unwrap_err();
    assert!(format!("{err_legacy:#}").contains("legacy interrupted checkpoint backup"));
    assert_eq!(
        std::fs::read(legacy_bak.join(main_name)).unwrap(),
        b"only-old-copy"
    );

    // 3. Path traversal in journal (`../escape.txt` or bad `backup_dir` prefix): reject untouched!
    let trav_dir = tmp_dir.join("trav");
    let trav_mirror = trav_dir.join(format!("{CDR_PUBLISH_MIRROR_PREFIX}t"));
    std::fs::create_dir_all(&trav_mirror).unwrap();
    let outside_file = tmp_dir.join("escape.txt");
    std::fs::write(&outside_file, b"keep-outside").unwrap();
    let bad_txn = CdrPublishTxn {
        backup_dir: format!("{CDR_PUBLISH_MIRROR_PREFIX}t"),
        backed_up_files: Vec::new(),
        published_files: vec!["../escape.txt".to_owned()],
    };
    std::fs::write(
        trav_dir.join(CDR_PUBLISH_TXN_FILE),
        serde_json::to_vec(&bad_txn).unwrap(),
    )
    .unwrap();
    let err_trav = recover_incomplete_checkpoint_publish(&trav_dir).unwrap_err();
    assert!(format!("{err_trav:#}").contains("must be a single path component"));
    assert_eq!(std::fs::read(&outside_file).unwrap(), b"keep-outside");

    let bad_prefix_txn = CdrPublishTxn {
        backup_dir: ".cdr-backup-forged".to_owned(),
        backed_up_files: Vec::new(),
        published_files: Vec::new(),
    };
    std::fs::write(
        trav_dir.join(CDR_PUBLISH_TXN_FILE),
        serde_json::to_vec(&bad_prefix_txn).unwrap(),
    )
    .unwrap();
    let err_prefix = recover_incomplete_checkpoint_publish(&trav_dir).unwrap_err();
    assert!(format!("{err_prefix:#}").contains("unexpected prefix"));

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn cdr_read_guard_blocks_concurrent_publish_and_supports_readonly_dirs_while_missing_backup_fails()
{
    let tmp_dir = std::env::temp_dir().join(format!("colm_rs_read_guard_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);

    // 1. Holding CheckpointReadGuard across startup reads blocks concurrent publish until released,
    //    preventing mixed-generation reads.
    let gen_dir = tmp_dir.join("gen_final");
    let stage_dir = tmp_dir.join("gen_stage");
    std::fs::create_dir_all(&gen_dir).unwrap();
    std::fs::create_dir_all(&stage_dir).unwrap();
    let main_name = "case_restart_2020-01-02_lc2020_b0.nc";
    let sidecar_name = "case_cdr_restart_2020-01-02_lc2020_b0.nc";
    std::fs::write(gen_dir.join(main_name), b"gen1-main").unwrap();
    std::fs::write(gen_dir.join(sidecar_name), b"gen1-sidecar").unwrap();
    std::fs::write(stage_dir.join(main_name), b"gen2-main").unwrap();
    std::fs::write(stage_dir.join(sidecar_name), b"gen2-sidecar").unwrap();

    let guard = prepare_restart_dir_for_read(&gen_dir).unwrap();
    let published = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let published_bg = published.clone();
    let stage_bg = stage_dir.clone();
    let gen_bg = gen_dir.clone();
    let staged_main_bg = stage_dir.join(main_name);
    let handle = std::thread::spawn(move || {
        publish_staged_checkpoint_dir(&stage_bg, &gen_bg, &[staged_main_bg], &[]).unwrap();
        published_bg.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    std::thread::sleep(std::time::Duration::from_millis(80));
    assert!(
        !published.load(std::sync::atomic::Ordering::SeqCst),
        "publish must block while reader holds CheckpointReadGuard"
    );
    assert_eq!(
        std::fs::read(gen_dir.join(main_name)).unwrap(),
        b"gen1-main"
    );
    assert_eq!(
        std::fs::read(gen_dir.join(sidecar_name)).unwrap(),
        b"gen1-sidecar"
    );
    drop(guard);
    handle.join().unwrap();
    assert!(published.load(std::sync::atomic::Ordering::SeqCst));
    assert_eq!(
        std::fs::read(gen_dir.join(main_name)).unwrap(),
        b"gen2-main"
    );
    assert_eq!(
        std::fs::read(gen_dir.join(sidecar_name)).unwrap(),
        b"gen2-sidecar"
    );

    // 2. Missing backup member inside mirror dir MUST fail recovery AND keep journal + remaining
    //    backups intact instead of silently dropping the txn and reporting success.
    let miss_dir = tmp_dir.join("missing_bak");
    let miss_mirror = miss_dir.join(format!("{CDR_PUBLISH_MIRROR_PREFIX}miss"));
    std::fs::create_dir_all(&miss_mirror).unwrap();
    std::fs::write(miss_mirror.join(main_name), b"old-main-backup").unwrap();
    std::fs::write(miss_dir.join(main_name), b"partial-main").unwrap();
    let miss_txn = CdrPublishTxn {
        backup_dir: format!("{CDR_PUBLISH_MIRROR_PREFIX}miss"),
        backed_up_files: vec![main_name.to_owned(), sidecar_name.to_owned()],
        published_files: vec![main_name.to_owned(), sidecar_name.to_owned()],
    };
    let miss_txn_path = miss_dir.join(CDR_PUBLISH_TXN_FILE);
    std::fs::write(&miss_txn_path, serde_json::to_vec(&miss_txn).unwrap()).unwrap();
    let err_miss = recover_incomplete_checkpoint_publish(&miss_dir).unwrap_err();
    assert!(
        format!("{err_miss:#}").contains("missing backup member"),
        "expected missing backup error, got: {err_miss:#}"
    );
    assert!(
        miss_txn_path.is_file(),
        "txn journal must stay on disk when recovery fails"
    );
    assert_eq!(
        std::fs::read(miss_mirror.join(main_name)).unwrap(),
        b"old-main-backup"
    );

    // 3. Clean read-only restart directory (`0o555` with `.cdr-publish.lock` from publish) can
    //    resume cleanly while holding a shared lock, while a read-only directory containing an
    //    incomplete txn is rejected clearly.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let ro_dir = tmp_dir.join("readonly_restart");
        std::fs::create_dir_all(&ro_dir).unwrap();
        std::fs::write(ro_dir.join(main_name), b"ro-main").unwrap();
        drop(acquire_checkpoint_publish_lock(&ro_dir).unwrap());
        std::fs::set_permissions(&ro_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        let ro_guard = prepare_restart_dir_for_read(&ro_dir).unwrap();
        drop(ro_guard);

        std::fs::set_permissions(&ro_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(
            ro_dir.join(CDR_PUBLISH_TXN_FILE),
            serde_json::to_vec(&miss_txn).unwrap(),
        )
        .unwrap();
        std::fs::set_permissions(&ro_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        let ro_dirty_err = match prepare_restart_dir_for_read(&ro_dir) {
            Ok(_) => panic!("expected read-only dirty restart dir to fail"),
            Err(err) => err,
        };
        assert!(
            format!("{ro_dirty_err:#}").contains("read-only restart directory"),
            "got: {ro_dirty_err:#}"
        );
        std::fs::set_permissions(&ro_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn cdr_prepare_restart_dir_concurrent_recovery_does_not_deadlock_spmd_barrier() {
    let tmp_dir = std::env::temp_dir().join(format!("colm_rs_spmd_rec_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    let dir = tmp_dir.join("restart");
    let mirror_name = format!("{CDR_PUBLISH_MIRROR_PREFIX}spmd");
    let mirror_dir = dir.join(&mirror_name);
    std::fs::create_dir_all(&mirror_dir).unwrap();

    let main_name = "case_restart_2020-01-02_lc2020_b0.nc";
    std::fs::write(mirror_dir.join(main_name), b"intact-old-main").unwrap();
    std::fs::write(dir.join(main_name), b"partial-new-main").unwrap();
    let txn = CdrPublishTxn {
        backup_dir: mirror_name,
        backed_up_files: vec![main_name.to_owned()],
        published_files: vec![main_name.to_owned()],
    };
    std::fs::write(
        dir.join(CDR_PUBLISH_TXN_FILE),
        serde_json::to_vec(&txn).unwrap(),
    )
    .unwrap();

    let n_ranks = 4;
    let start_barrier = std::sync::Arc::new(std::sync::Barrier::new(n_ranks));
    let spmd_barrier = std::sync::Arc::new(std::sync::Barrier::new(n_ranks));
    let (tx, rx) = std::sync::mpsc::channel();

    let handles: Vec<_> = (0..n_ranks)
        .map(|rank| {
            let dir_c = dir.clone();
            let sb = start_barrier.clone();
            let eb = spmd_barrier.clone();
            let tx_c = tx.clone();
            std::thread::spawn(move || {
                sb.wait();
                let guard = prepare_restart_dir_for_read(&dir_c).unwrap();
                // Simulate holding `restart_read_guard` across SPMD collective `exchange` at L1777.
                eb.wait();
                let bytes = std::fs::read(dir_c.join(main_name)).unwrap();
                assert_eq!(bytes, b"intact-old-main", "rank {rank} saw wrong content");
                drop(guard);
                tx_c.send(rank).unwrap();
            })
        })
        .collect();
    drop(tx);

    for _ in 0..n_ranks {
        rx.recv_timeout(std::time::Duration::from_secs(5))
            .expect("concurrent prepare_restart_dir_for_read + SPMD barrier deadlocked");
    }
    for h in handles {
        h.join().unwrap();
    }
    assert!(!dir.join(CDR_PUBLISH_TXN_FILE).exists());
    assert!(!mirror_dir.exists());

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[cfg(unix)]
#[test]
fn cdr_publish_lock_file_enforces_nfs_safe_locking_and_rejects_lockless_bypass_on_rw_fs() {
    use std::os::unix::fs::PermissionsExt;

    let tmp_dir = std::env::temp_dir().join(format!("colm_rs_nfs_lock_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    let main_name = "case_restart_2020-01-02_lc2020_b0.nc";

    // 1. Legacy/cross-node NFS compatibility: both readers (`prepare_restart_dir_for_read`) and
    //    publishers (`acquire_checkpoint_publish_lock`) lock regular file `dir/.cdr-publish.lock`,
    //    so older processes using `colm_case::file_lock::exclusive` on `.cdr-publish.lock` remain
    //    strictly mutually exclusive across rolling upgrades and NFS clients.
    let compat_dir = tmp_dir.join("compat");
    std::fs::create_dir_all(&compat_dir).unwrap();
    std::fs::write(compat_dir.join(main_name), b"main").unwrap();
    let read_guard = prepare_restart_dir_for_read(&compat_dir).unwrap();
    let compat_lock_file = compat_dir.join(CDR_PUBLISH_LOCK_FILE);
    assert!(compat_lock_file.is_file());
    let legacy_writer_blocked = colm_case::file_lock::exclusive_timeout(
        &compat_lock_file,
        std::time::Duration::from_millis(40),
    )
    .unwrap_err();
    assert!(is_lock_timeout_err(&legacy_writer_blocked));
    drop(read_guard);

    let legacy_ex = colm_case::file_lock::exclusive_timeout(
        &compat_lock_file,
        std::time::Duration::from_millis(40),
    )
    .unwrap();
    let new_writer_blocked =
        try_acquire_checkpoint_publish_lock(&compat_dir, std::time::Duration::from_millis(40))
            .unwrap_err();
    assert!(is_lock_timeout_err(&new_writer_blocked));
    drop(legacy_ex);

    // 2. Published/pre-locked `0o555` and `0o575` directories (`.cdr-publish.lock` `0o444`/`0o644`)
    //    acquire a REAL kernel `LOCK_SH` via `shared_readonly`: even `chmod 0o755` cannot bypass it.
    for (label, dir_mode, lock_mode) in [
        ("ro_555_with_444_lock", 0o555_u32, 0o444_u32),
        ("grp_575_with_644_lock", 0o575_u32, 0o644_u32),
    ] {
        let dir = tmp_dir.join(label);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(main_name), b"main").unwrap();
        let lock_file = dir.join(CDR_PUBLISH_LOCK_FILE);
        std::fs::write(&lock_file, b"").unwrap();
        std::fs::set_permissions(&lock_file, std::fs::Permissions::from_mode(lock_mode)).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(dir_mode)).unwrap();

        let guard = prepare_restart_dir_for_read(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&lock_file, std::fs::Permissions::from_mode(0o644)).unwrap();
        let writer_blocked =
            try_acquire_checkpoint_publish_lock(&dir, std::time::Duration::from_millis(40))
                .unwrap_err();
        assert!(
            is_lock_timeout_err(&writer_blocked),
            "{label}: got {writer_blocked:#}"
        );
        drop(guard);
        let writer_ok =
            try_acquire_checkpoint_publish_lock(&dir, std::time::Duration::from_millis(40))
                .unwrap();
        drop(writer_ok);
    }

    // 3. Unreadable `0o000` `.cdr-publish.lock` fails loudly (`cannot lock`), never bypasses.
    let unred_dir = tmp_dir.join("unreadable_lock");
    std::fs::create_dir_all(&unred_dir).unwrap();
    std::fs::write(unred_dir.join(main_name), b"main").unwrap();
    let unred_lock = unred_dir.join(CDR_PUBLISH_LOCK_FILE);
    std::fs::write(&unred_lock, b"").unwrap();
    std::fs::set_permissions(&unred_lock, std::fs::Permissions::from_mode(0o000)).unwrap();
    let err_unred = match prepare_restart_dir_for_read(&unred_dir) {
        Ok(_) => panic!("unreadable .cdr-publish.lock must fail rather than bypassing"),
        Err(err) => err,
    };
    assert!(
        format!("{err_unred:#}").contains("cannot lock"),
        "got: {err_unred:#}"
    );
    std::fs::set_permissions(&unred_lock, std::fs::Permissions::from_mode(0o644)).unwrap();

    // 4. `0o555` and `0o575` dirs WITHOUT `.cdr-publish.lock` unconditionally refuse lockless bypass
    //    (`refusing to bypass publish lock`).
    for (label, mode) in [("ro_555_nolock", 0o555_u32), ("grp_575_nolock", 0o575_u32)] {
        let dir = tmp_dir.join(label);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(main_name), b"main").unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode)).unwrap();
        let err = match prepare_restart_dir_for_read(&dir) {
            Ok(_) => panic!("{label}: must refuse lockless bypass"),
            Err(err) => err,
        };
        assert!(
            format!("{err:#}").contains("refusing to bypass publish lock"),
            "{label}: got {err:#}"
        );
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    // 5. Dirty `0o555` dir WITH `.cdr-publish.lock` and `.cdr-publish-txn.tmp` detects read-only via
    //    write probe and refuses clearly without mutating the dir.
    let dirty_ro = tmp_dir.join("dirty_ro");
    std::fs::create_dir_all(&dirty_ro).unwrap();
    drop(acquire_checkpoint_publish_lock(&dirty_ro).unwrap());
    std::fs::write(dirty_ro.join(CDR_PUBLISH_TXN_TMP), b"incomplete").unwrap();
    std::fs::set_permissions(&dirty_ro, std::fs::Permissions::from_mode(0o555)).unwrap();
    let dirty_err = match prepare_restart_dir_for_read(&dirty_ro) {
        Ok(_) => panic!("dirty read-only dir with .cdr-publish-txn.tmp must fail"),
        Err(err) => err,
    };
    assert!(
        format!("{dirty_err:#}").contains("read-only restart directory"),
        "got: {dirty_err:#}"
    );
    std::fs::set_permissions(&dirty_ro, std::fs::Permissions::from_mode(0o755)).unwrap();

    // 6. Non-existent restart directory fails fast rather than returning a lockless guard.
    let missing_dir = tmp_dir.join("does_not_exist");
    let missing_err = match prepare_restart_dir_for_read(&missing_dir) {
        Ok(_) => panic!("missing restart dir must fail"),
        Err(err) => err,
    };
    assert!(
        format!("{missing_err:#}").contains("does not exist; run mksrfdata and mkinidata"),
        "got: {missing_err:#}"
    );

    // 7. Pre-initializing `.cdr-publish.lock` via `ensure_checkpoint_lock_file` lets subsequent
    //    `0o555` read-only directories acquire a real `LOCK_SH` that blocks concurrent writers.
    let pre_dir = tmp_dir.join("pre_initialized_ro");
    std::fs::create_dir_all(&pre_dir).unwrap();
    std::fs::write(pre_dir.join(main_name), b"main").unwrap();
    colm_case::file_lock::ensure_checkpoint_lock_file(&pre_dir).unwrap();
    std::fs::set_permissions(&pre_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    let pre_guard = prepare_restart_dir_for_read(&pre_dir).unwrap();
    std::fs::set_permissions(&pre_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    let blocked =
        try_acquire_checkpoint_publish_lock(&pre_dir, std::time::Duration::from_millis(40))
            .unwrap_err();
    assert!(is_lock_timeout_err(&blocked), "got: {blocked:#}");
    drop(pre_guard);

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn cdr_cross_writing_runs_never_deadlock_between_input_and_output_dirs() {
    let tmp_dir = std::env::temp_dir().join(format!("colm_rs_cross_lock_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    let dir_a = tmp_dir.join("dir_a");
    let dir_b = tmp_dir.join("dir_b");
    std::fs::create_dir_all(&dir_a).unwrap();
    std::fs::create_dir_all(&dir_b).unwrap();

    let in_a = dir_a.join("a_restart_2020-01-01-00000_lc2020_w180_s90.nc");
    let in_b = dir_b.join("b_restart_2020-01-01-00000_lc2020_w180_s90.nc");
    {
        let mut fa = netcdf::create(&in_a).unwrap();
        fa.add_attribute("cdr_checkpoint_id", "ckpt-a").unwrap();
        let mut fb = netcdf::create(&in_b).unwrap();
        fb.add_attribute("cdr_checkpoint_id", "ckpt-b").unwrap();
    }

    // Both runs capture startup identity and drop startup guard before entering the run loop,
    // then cross-write `dir_a -> dir_b` and `dir_b -> dir_a` concurrently.
    let guard_a = prepare_restart_dir_for_read(&dir_a).unwrap();
    let id_a = capture_restart_template_identity(&in_a, false, false, false).unwrap();
    drop(guard_a);

    let guard_b = prepare_restart_dir_for_read(&dir_b).unwrap();
    let id_b = capture_restart_template_identity(&in_b, false, false, false).unwrap();
    drop(guard_b);

    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let (tx, rx) = std::sync::mpsc::channel();

    let spawn_cross = |in_file: PathBuf,
                       id: RestartTemplateIdentity,
                       out_dir: PathBuf,
                       out_name: &'static str,
                       b: std::sync::Arc<std::sync::Barrier>,
                       tx: std::sync::mpsc::Sender<&'static str>| {
        std::thread::spawn(move || {
            for round in 0..8 {
                b.wait();
                let stage_dir = out_dir.join(format!(".stage-{out_name}-{round}"));
                std::fs::create_dir_all(&stage_dir).unwrap();
                let staged_main = stage_dir.join(out_name);
                // Short-lived input lock inside `write_evolved_restart` drops on return, strictly
                // before `publish_staged_checkpoint_dir` acquires output LOCK_EX.
                let err = write_evolved_restart(&[], &[], &[], &in_file, &staged_main, Some(&id))
                    .unwrap_err();
                assert!(format!("{err:#}").contains("every written patch needs its own overrides"));
                std::fs::write(&staged_main, format!("out-{out_name}-{round}")).unwrap();
                publish_staged_checkpoint_dir(&stage_dir, &out_dir, &[staged_main], &[]).unwrap();
                let _ = std::fs::remove_dir(&stage_dir);
            }
            tx.send(out_name).unwrap();
        })
    };

    let h1 = spawn_cross(
        in_a,
        id_a,
        dir_b.clone(),
        "a_to_b_restart.nc",
        barrier.clone(),
        tx.clone(),
    );
    let h2 = spawn_cross(in_b, id_b, dir_a.clone(), "b_to_a_restart.nc", barrier, tx);

    for _ in 0..2 {
        rx.recv_timeout(std::time::Duration::from_secs(5))
            .expect("cross-writing single-point runs deadlocked");
    }
    h1.join().unwrap();
    h2.join().unwrap();

    assert_eq!(
        std::fs::read(dir_b.join("a_to_b_restart.nc")).unwrap(),
        b"out-a_to_b_restart.nc-7"
    );
    assert_eq!(
        std::fs::read(dir_a.join("b_to_a_restart.nc")).unwrap(),
        b"out-b_to_a_restart.nc-7"
    );

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn cdr_write_evolved_restart_locks_input_and_rejects_replaced_main_or_pft_generation() {
    let tmp_dir = std::env::temp_dir().join(format!("colm_rs_tmpl_gen_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    let in_dir = tmp_dir.join("in_ckpt");
    let out_dir = tmp_dir.join("out_ckpt");
    std::fs::create_dir_all(&in_dir).unwrap();
    std::fs::create_dir_all(&out_dir).unwrap();

    let restart_in = in_dir.join("case_restart_2020-01-01-00000_lc2020_w180_s90.nc");
    let pft_in = colm_runtime::pft::pft_restart_path(&restart_in).unwrap();
    let bgc_in = colm_runtime::bgc::bgc_time_path(&restart_in).unwrap();
    let urban_in = urban_restart_path(&restart_in).unwrap();
    {
        let mut f = netcdf::create(&restart_in).unwrap();
        f.add_attribute("cdr_checkpoint_id", "gen1").unwrap();
        let mut fp = netcdf::create(&pft_in).unwrap();
        fp.add_attribute("tag", "pft-gen1").unwrap();
        let mut fb = netcdf::create(&bgc_in).unwrap();
        fb.add_attribute("tag", "bgc-gen1").unwrap();
        let mut fu = netcdf::create(&urban_in).unwrap();
        fu.add_attribute("tag", "urban-gen1").unwrap();
    }

    let id_gen1 = capture_restart_template_identity(&restart_in, true, true, true).unwrap();

    // 1. Active publish lock on `restart_in`'s directory blocks `write_evolved_restart`.
    let pub_lock = acquire_checkpoint_publish_lock(&in_dir).unwrap();
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let done_bg = done.clone();
    let rin_bg = restart_in.clone();
    let rout_bg = out_dir.join("out.nc");
    let id_bg = id_gen1.clone();
    let handle = std::thread::spawn(move || {
        let err =
            write_evolved_restart(&[], &[], &[], &rin_bg, &rout_bg, Some(&id_bg)).unwrap_err();
        done_bg.store(true, std::sync::atomic::Ordering::SeqCst);
        format!("{err:#}")
    });
    std::thread::sleep(std::time::Duration::from_millis(80));
    assert!(
        !done.load(std::sync::atomic::Ordering::SeqCst),
        "write_evolved_restart must acquire input read lock before inspecting/reading templates"
    );
    drop(pub_lock);
    let msg = handle.join().unwrap();
    assert!(
        msg.contains("every written patch needs its own overrides"),
        "expected identity verification to pass and fail only on empty slices, got: {msg}"
    );

    // 2. Replace main restart across generations (`gen1` -> `gen2`): identity check rejects it.
    let stage1 = tmp_dir.join(".stage1");
    std::fs::create_dir_all(&stage1).unwrap();
    let staged_main = stage1.join(restart_in.file_name().unwrap());
    {
        let mut f = netcdf::create(&staged_main).unwrap();
        f.add_attribute("cdr_checkpoint_id", "gen2-replaced")
            .unwrap();
        f.add_attribute("extra_gen2", "different-bytes").unwrap();
    }
    publish_staged_checkpoint_dir(&stage1, &in_dir, &[staged_main], &[]).unwrap();

    let err_main = write_evolved_restart(
        &[],
        &[],
        &[],
        &restart_in,
        &out_dir.join("out.nc"),
        Some(&id_gen1),
    )
    .unwrap_err();
    assert!(
        format!("{err_main:#}")
            .contains("changed or was replaced by another checkpoint generation"),
        "got: {err_main:#}"
    );

    // 3. Re-capture after main update, then replace ONLY `pft_in`, `bgc_in`, or `urban_in`: each swap is rejected.
    let id_gen2 = capture_restart_template_identity(&restart_in, true, true, true).unwrap();
    let stage2 = tmp_dir.join(".stage2");
    std::fs::create_dir_all(&stage2).unwrap();
    let staged_pft = stage2.join(pft_in.file_name().unwrap());
    {
        let mut fp = netcdf::create(&staged_pft).unwrap();
        fp.add_attribute("tag", "pft-gen2-swapped-with-longer-attr")
            .unwrap();
    }
    publish_staged_checkpoint_dir(&stage2, &in_dir, &[staged_pft], &[]).unwrap();

    let err_pft = write_evolved_restart(
        &[],
        &[],
        &[],
        &restart_in,
        &out_dir.join("out.nc"),
        Some(&id_gen2),
    )
    .unwrap_err();
    assert!(
        format!("{err_pft:#}").contains("input PFT restart file"),
        "got: {err_pft:#}"
    );

    let id_gen3 = capture_restart_template_identity(&restart_in, true, true, true).unwrap();
    let stage3 = tmp_dir.join(".stage3");
    std::fs::create_dir_all(&stage3).unwrap();
    let staged_bgc = stage3.join(bgc_in.file_name().unwrap());
    {
        let mut fb = netcdf::create(&staged_bgc).unwrap();
        fb.add_attribute("tag", "bgc-gen3-swapped-with-longer-attr")
            .unwrap();
    }
    publish_staged_checkpoint_dir(&stage3, &in_dir, &[staged_bgc], &[]).unwrap();
    let err_bgc = write_evolved_restart(
        &[],
        &[],
        &[],
        &restart_in,
        &out_dir.join("out.nc"),
        Some(&id_gen3),
    )
    .unwrap_err();
    assert!(
        format!("{err_bgc:#}").contains("input BGC restart file"),
        "got: {err_bgc:#}"
    );

    let id_gen4 = capture_restart_template_identity(&restart_in, true, true, true).unwrap();
    let stage4 = tmp_dir.join(".stage4");
    std::fs::create_dir_all(&stage4).unwrap();
    let staged_urban = stage4.join(urban_in.file_name().unwrap());
    {
        let mut fu = netcdf::create(&staged_urban).unwrap();
        fu.add_attribute("tag", "urban-gen4-swapped-with-longer-attr")
            .unwrap();
    }
    publish_staged_checkpoint_dir(&stage4, &in_dir, &[staged_urban], &[]).unwrap();
    let err_urban = write_evolved_restart(
        &[],
        &[],
        &[],
        &restart_in,
        &out_dir.join("out.nc"),
        Some(&id_gen4),
    )
    .unwrap_err();
    assert!(
        format!("{err_urban:#}").contains("input urban restart file"),
        "got: {err_urban:#}"
    );

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn cdr_publish_staged_checkpoint_rejects_reserved_metadata_output_and_stale_names() {
    let tmp_dir =
        std::env::temp_dir().join(format!("colm_rs_reserved_names_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    let final_dir = tmp_dir.join("final");
    std::fs::create_dir_all(&final_dir).unwrap();
    let existing = final_dir.join("existing_restart.nc");
    std::fs::write(&existing, b"keep-me").unwrap();

    for (idx, bad_name) in [
        ".cdr-restore-tmp-case_restart.nc",
        ".CDR-RESTORE-TMP-case.nc",
        CDR_PUBLISH_TXN_TMP,
        ".CDR-PUBLISH-TXN.TMP",
        CDR_PUBLISH_TXN_FILE,
        CDR_PUBLISH_LOCK_FILE,
        ".CDR-PUBLISH.LOCK",
        ".cdr-backup-case.nc",
        ".cdr-mirror-case.nc",
        ".cdr-stage-case.nc",
        colm_case::file_lock::CDR_MIRROR_MARKER_FILE,
    ]
    .into_iter()
    .enumerate()
    {
        let stage_bad = tmp_dir.join(format!("stage_bad_{idx}"));
        std::fs::create_dir_all(&stage_bad).unwrap();
        let staged_file = stage_bad.join(bad_name);
        std::fs::write(&staged_file, b"bad").unwrap();
        let err =
            publish_staged_checkpoint_dir(&stage_bad, &final_dir, &[staged_file], &[]).unwrap_err();
        assert!(
            format!("{err:#}").contains("reserved checkpoint metadata"),
            "{bad_name}: got {err:#}"
        );
        assert!(
            !final_dir.join(CDR_PUBLISH_TXN_FILE).exists(),
            "{bad_name}: failed validation must not leave txn file"
        );
    }

    // Valid staged file with a reserved name passed in `remove_stale_in_final` must also fail
    // BEFORE backing up or modifying `final_dir`.
    let stage_stale = tmp_dir.join("stage_stale");
    std::fs::create_dir_all(&stage_stale).unwrap();
    let valid_main = stage_stale.join("case_restart.nc");
    std::fs::write(&valid_main, b"good").unwrap();
    for bad_stale in [
        ".cdr-restore-tmp-old",
        CDR_PUBLISH_LOCK_FILE,
        ".cdr-backup-old",
    ] {
        let stale_err = publish_staged_checkpoint_dir(
            &stage_stale,
            &final_dir,
            std::slice::from_ref(&valid_main),
            &[std::ffi::OsString::from(bad_stale)],
        )
        .unwrap_err();
        assert!(
            format!("{stale_err:#}").contains("reserved checkpoint metadata"),
            "{bad_stale}: got {stale_err:#}"
        );
        assert!(!final_dir.join("case_restart.nc").exists());
    }

    assert_eq!(std::fs::read(&existing).unwrap(), b"keep-me");
    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn ensure_dir_nfs_safe_accepts_existing_dir_and_rejects_regular_file() {
    let tmp_dir = std::env::temp_dir().join(format!("colm_rs_ensure_dir_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);

    let nested = tmp_dir.join("a/b/c");
    ensure_dir_nfs_safe(&nested).unwrap();
    assert!(nested.is_dir());

    for kind in [
        std::io::ErrorKind::AlreadyExists,
        std::io::ErrorKind::StaleNetworkFileHandle,
        std::io::ErrorKind::NotFound,
    ] {
        let leaf = nested.join(format!("{kind:?}/new"));
        retry_nfs_mkdir(&leaf, kind.into()).unwrap();
        assert!(leaf.is_dir());
    }

    // Calling again on an already existing directory is an immediate no-op.
    let start = std::time::Instant::now();
    ensure_dir_nfs_safe(&nested).unwrap();
    assert!(start.elapsed() < std::time::Duration::from_secs(1));

    // A regular file at the target path must fail immediately with AlreadyExists
    // instead of waiting out the NFS negative-dentry deadline.
    let regular_file = tmp_dir.join("not_a_dir");
    std::fs::write(&regular_file, b"file").unwrap();
    let file_start = std::time::Instant::now();
    let err = ensure_dir_nfs_safe(&regular_file).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);
    assert!(file_start.elapsed() < std::time::Duration::from_secs(1));

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn sha256_matches_nist_test_vectors() {
    fn hex(bytes: &[u8; 32]) -> String {
        let mut s = String::with_capacity(64);
        for b in bytes {
            use std::fmt::Write;
            let _ = write!(&mut s, "{b:02x}");
        }
        s
    }

    let hash = |data: &[u8]| {
        let mut h = Sha256::new();
        h.update(data);
        h.finalize()
    };

    assert_eq!(
        hex(&hash(b"")),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        hex(&hash(b"abc")),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        hex(&hash(
            b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
        )),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
    );

    // Multi-block (>128 bytes) fed across arbitrary chunk boundaries.
    let payload: Vec<u8> = b"0123456789abcdef".repeat(12); // 192 bytes
    let mut streamed = Sha256::new();
    streamed.update(&payload[..13]);
    streamed.update(&payload[13..77]);
    streamed.update(&payload[77..140]);
    streamed.update(&payload[140..]);
    assert_eq!(hex(&streamed.finalize()), hex(&hash(&payload)));
    assert_eq!(
        hex(&hash(&payload)),
        "3d9a6592b3096b64bba3fae887dbb547da24079ce4310bccf181eafa828451d3"
    );
}

#[test]
fn verify_restart_template_identity_tolerates_mtime_only_drift_and_rejects_inplace_edit() {
    use std::io::{Read, Seek, SeekFrom, Write};
    let tmp_dir = std::env::temp_dir().join(format!("colm_rs_mtime_drift_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).unwrap();

    let restart_in = tmp_dir.join("case_restart_2017-001-00000_lc2020_e080_n30.nc");
    let pft_in = colm_runtime::pft::pft_restart_path(&restart_in).unwrap();
    let bgc_in = colm_runtime::bgc::bgc_time_path(&restart_in).unwrap();
    let urban_in = urban_restart_path(&restart_in).unwrap();
    {
        let mut f = netcdf::create(&restart_in).unwrap();
        f.add_attribute("cdr_checkpoint_id", "gen1").unwrap();
        let mut fp = netcdf::create(&pft_in).unwrap();
        fp.add_attribute("tag", "pft-gen1-payload").unwrap();
        let mut fb = netcdf::create(&bgc_in).unwrap();
        fb.add_attribute("tag", "bgc-gen1").unwrap();
        let mut fu = netcdf::create(&urban_in).unwrap();
        fu.add_attribute("tag", "urban-gen1").unwrap();
    }

    let id = capture_restart_template_identity(&restart_in, true, true, true).unwrap();
    let shifted_time = std::time::SystemTime::now() + std::time::Duration::from_secs(120);

    // 1. Advance ONLY `mtime` on `pft_in` with unchanged inode, size, and content -> allowed.
    {
        let f = std::fs::OpenOptions::new()
            .write(true)
            .open(&pft_in)
            .unwrap();
        f.set_modified(shifted_time).unwrap();
    }
    verify_restart_template_identity(&id, &restart_in, true, true, true).unwrap();

    // 2. Flip 1 byte in-place (same inode, same size, different content) -> rejected.
    {
        let mut f = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&pft_in)
            .unwrap();
        let len = f.metadata().unwrap().len();
        assert!(len > 16);
        let pos = len - 1;
        f.seek(SeekFrom::Start(pos)).unwrap();
        let mut byte = [0u8; 1];
        f.read_exact(&mut byte).unwrap();
        byte[0] ^= 0xFF;
        f.seek(SeekFrom::Start(pos)).unwrap();
        f.write_all(&byte).unwrap();
        f.set_modified(shifted_time + std::time::Duration::from_secs(10))
            .unwrap();
    }
    let err = verify_restart_template_identity(&id, &restart_in, true, true, true).unwrap_err();
    let msg = format!("{err:#}");
    assert!(
        msg.contains("input PFT restart file")
            && msg.contains("changed or was replaced by another checkpoint generation"),
        "unexpected error: {msg}"
    );

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn spmd_rejects_both_local_forcing_downscaling_modes() {
    use colm_runtime::spatial::downscaling::DownscalingSettings;
    for key in [
        "DEF_USE_Forcing_Downscaling",
        "DEF_USE_Forcing_Downscaling_Simple",
    ] {
        let case = colm_namelist::parse(&format!("&nl_colm\n {key} = .true.\n/")).unwrap();
        let enabled = DownscalingSettings::from_case(&case).unwrap().is_some();
        check_spmd_downscaling(1, enabled).unwrap();
        assert!(check_spmd_downscaling(2, enabled)
            .unwrap_err()
            .to_string()
            .contains(key));
    }
    check_spmd_downscaling(2, false).unwrap();
}
