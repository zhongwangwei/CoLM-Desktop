//! `colm` 第三段的 Rust 版本：从算例目录跑一个 POINT 窗口。
//!
//! ```text
//! colm-rs <case-dir|case.nml> --land-cover igbp|usgs --restart-out <path> \
//!         [--patch N] [--history-dir <dir>] [--history-stem <stem>] \
//!         [--cdr <cdr.toml>] [--allow-unported-branches]
//! colm-rs <case-dir|case.nml> --land-cover igbp|usgs --case-outputs [--preflight]
//! colm-rs <case-dir|case.nml> --land-cover igbp|usgs --case-outputs --spmd-check \
//!         [--rank I --ranks N]
//! ```
//!
//! `--spmd-check` 是多进程启动期的只读自检：建连、比对分片表、读本 rank 的块拓扑，
//! 不推进模型也不写输出；`--rank/--ranks` 缺省由 `srun`/`mpiexec` 环境给出。
//!
//! `--case-outputs` 是 `colm-cli run --engine rust` 用的形态：重启、history 目录与
//! 前缀都按 Fortran `colm.x` 在算例目录里的落点推出（见 [`CaseOutputs`]），于是下游的
//! `metrics`/`series`/指纹检查不必知道这一段是哪个引擎跑的。`--preflight` 只做
//! 能力检查（空间算例、未移植分支）就退出 —— 让 `colm-cli` 在跑前两段**之前**就能
//! 拒绝 Rust 引擎跑不了的算例，而不是等几分钟预处理之后才失败。
//!
//! **它只覆盖已经移植的那一条链**（`standard_lct` 的规则土壤 patch，无雪与积雪两支），
//! 其余一律报错。这不是保守：第三段的内核里有 PFT/PC/城市/BGC/湖/痕量物等十几条并行
//! 分支，静默挑一条相近的跑完，会得到一份看起来正常、实际上换了物理过程的结果。
//!
//! 三条刻意的接口选择：
//!
//! * **`--land-cover` 必须显式给。** 它来自内核编译期的 `LULC_IGBP`/`LULC_USGS`，
//!   namelist 里的 `DEF_USE_IGBP`/`DEF_USE_USGS` 只是只读镜像且默认两个都是 `.false.`
//!   （`MOD_Namelist.F90:163`），从算例里读不出来。
//! * **`--restart-out` 必须显式给，且必须与输入重启不同一个路径。** 上游续跑文件的
//!   路径由 `idate` 现算（`MOD_Vars_TimeVariables.F90:1123`），而初始化器写出的是带
//!   `_w180_s90` 块后缀的另一套名字；指向同一路径会让"以原文件为底、只换声明改过的
//!   变量"这条写出语义失去底稿。
//! * **不写 history 文件时也照常推进**：history 是旁路，不是状态的一部分。
//! * **`--allow-unported-branches` 默认关。** 算例要的分支里但凡有本仓库没实现的
//!   （VSF、植物水力、植被上的雪 —— 三者在**上游都是默认打开**），默认直接拒绝并
//!   一次列全；这个开关只为诊断性测量而存在，用了就会在 stderr 上打出警告。

use colm_numeric::Contract;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{bail, ensure, Context, Result};
use colm_core::{CalendarTime, LandCoverScheme, StandardLctSnowSoilState};
use colm_namelist::{parse, Document, Value};
use colm_runtime::assembly::{
    assemble_standard_lct_snow_template, assemble_standard_lct_template, restart_has_snow_column,
    EvolvedStepOutput, MonthlyLeafAreaIndex, RestartStateFiles, StandardLctRestartTemplate,
    SurfaceDiagnosticsRow,
};
use colm_runtime::baseflow_optimizer::{BaseflowOptimizer, BaseflowPatchInit};
use colm_runtime::history::HistorySession;
use colm_runtime::physics::land_physics_parameters;
use colm_runtime::{read_point_runtime_config, PatchStepOutput, PointRuntime, PointRuntimeConfig};
use rayon::prelude::*;

fn main() -> ExitCode {
    let _ = rayon::ThreadPoolBuilder::new()
        .stack_size(16 * 1024 * 1024)
        .build_global();
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            // `{:#}` 打出 anyhow 的整条 context 链：这一层最需要的是"哪个文件/
            // 哪个字段"，而不是最外层那句概括。
            eprintln!("colm-rs: {error:#}");
            ExitCode::FAILURE
        }
    }
}

/// `colm-kernel` 的成败判定要求这一行（`Stage::Colm.success_marker()`），与
/// Fortran `colm.x` 的最后一行逐字相同。只在真正写完重启之后打印。
const SUCCESS_MARKER: &str = "CoLM Execution Completed.";

fn run() -> Result<()> {
    if std::env::args().skip(1).collect::<Vec<_>>() == ["--spinup-replay-capability"] {
        println!("COLM_SPINUP_REPLAY_V1");
        return Ok(());
    }
    let arguments = Arguments::parse(std::env::args().skip(1))?;
    let layout = colm_case::Layout::new(&arguments.case_directory);
    let case_nml = layout.case_nml();
    ensure!(
        case_nml.is_file(),
        "{} has no case.nml; point the first argument at a prepared case directory",
        arguments.case_directory.display()
    );
    let name = colm_case::case_name(&case_nml)?;
    install_history_selection(
        &read_document(&case_nml)?,
        &arguments.case_directory,
        arguments.crop,
    )?;
    // 放在预检之前：`--preflight` 也要查出混合配置与模型的问题。
    let hybrid = HybridMode::from_arguments(&arguments)?;
    let _ = HYBRID_FINGERPRINT.set(match &hybrid {
        Some(HybridMode::Apply(hybrid)) => Some(hybrid.fingerprint()?),
        _ => None,
    });
    let cdr_loaded = resolve_cdr_config(&arguments)?;
    if colm_case::is_spatial_case(&case_nml)? {
        ensure!(
            !colm_case::spinup_replay_enabled(&arguments.case_directory)?,
            "spinup replay is supported only for POINT cases"
        );
        return run_spatial(
            &arguments,
            &layout,
            &name,
            &case_nml,
            hybrid.as_ref(),
            cdr_loaded.as_ref(),
        );
    }

    ensure!(
        !arguments.spmd_check,
        "--spmd-check is for spatial cases only"
    );
    ensure!(
        arguments.rank.is_none() && arguments.ranks.is_none(),
        "--rank/--ranks are for spatial multi-process runs only"
    );
    let config = read_point_runtime_config(&case_nml)?;
    let document = read_document(&case_nml)?;
    let mut physics = land_physics_parameters(
        &document,
        arguments.land_cover,
        // 三级优先级已在 `read_point_runtime_config` 里解出来（文件 > forcing namelist
        // > schema 默认）。实测 CN-Cng 是 6/6/6，而 schema 默认是 100/50/50。
        colm_runtime::physics::ObservationHeights {
            wind_m: config.wind_height_m,
            temperature_m: config.temperature_height_m,
            humidity_m: config.humidity_height_m,
            mode: config.observation_height_mode,
        },
    )?;
    // `CROP` 内核：`DEF_USE_CROP` 是宏的只读映射，由 `--crop` 告知。只有它打开时
    // `DEF_USE_FERT`/`DEF_USE_CNSOYFIXN`/`DEF_USE_IRRIGATION` 才生效（`MOD_Namelist.F90` 在 CROP
    // 关闭时把它们强制关掉）。
    // 不置位而直接跑会把作物当成非作物 BGC 静默跑完（第 422 轮实测 36/39 份重启不同）。
    if !arguments.crop {
        physics.irrigation = None;
    }
    if arguments.crop {
        let switches = physics
            .bgc
            .context("CROP kernels need DEF_USE_BGC (the crop state lives in the BGC restarts)")?;
        let switches = colm_core::bgc_driver::BgcSwitches {
            crop: true,
            fert: logical_field(&document, "DEF_USE_FERT")?,
            cnsoyfixn: logical_field(&document, "DEF_USE_CNSOYFIXN")?,
            irrigation: physics.irrigation.is_some(),
            ..switches
        };
        physics.bgc = Some(switches);
    }
    // 本仓库没有实现的分支：**一次列全**，并且默认拒绝。
    //
    // 每一项在上游都是默认打开的，所以"只写了几行"的算例几乎必然会撞上其中一条。
    // 直接跑完不会报错，只会给出另一套物理下的"看起来正常"的数字 —— 这正是本仓库
    // 最忌讳的错。`--allow-unported-branches` 是为**诊断性测量**留的：它把不匹配
    // 显式写进命令行，而不是让它悄悄发生。
    let missing = colm_runtime::physics::unported_branches(&physics);
    if !missing.is_empty() {
        ensure!(
            arguments.allow_unported_branches,
            "this case needs {} branch(es) the Rust runtime does not implement:\n  - {}\n\
             Set the switches above to use the ported path, or pass \
             --allow-unported-branches to run anyway for a labelled diagnostic measurement.",
            missing.len(),
            missing.join("\n  - ")
        );
        eprintln!(
            "colm-rs: WARNING: running {} unported branch(es); results are NOT a faithful \
             reproduction:",
            missing.len()
        );
        for branch in &missing {
            eprintln!("  - {branch}");
        }
    }
    check_monthly_lai(&document, true)?;
    if cdr_loaded.is_some() {
        let _ = colm_runtime::material::MaterialRuntime::from_document_with_cdr(&document, true)?;
    }
    if arguments.preflight {
        println!("colm-rs preflight: ok");
        return Ok(());
    }
    let restarts = restart_files(&layout, &name, &document, &config)?;
    let outputs = arguments
        .outputs
        .resolve(&layout, &name, &document, &config)?;
    ensure!(
        outputs.restart_out != restarts.initial,
        "the evolved restart would overwrite the input restart {}; \
         DEF_simulation_time%end must be after %start",
        restarts.initial.display()
    );
    // 终点续跑文件的目录由写出时再建（`write_evolved_restart`）：中途失败的运行不留空目录，与上游一致。
    if let Some(directory) = &outputs.history_directory {
        std::fs::create_dir_all(directory)
            .with_context(|| format!("cannot create {}", directory.display()))?;
    }
    let restart_read_guard = restarts
        .initial
        .parent()
        .map(prepare_restart_dir_for_read)
        .transpose()?;
    let files = RestartStateFiles {
        constant: restarts.constant.clone(),
        time: restarts.initial.clone(),
    };

    // 多作物单点有多个 patch（每个一种作物、一个 PFT），逐个装配；`--patch` 只跑其中一个。
    let patch_count = colm_init::RestartFile::open(&files.constant)?.dimension("patch")?;
    let patches: Vec<usize> = match arguments.patch {
        Some(patch) => vec![patch],
        None => (0..patch_count).collect(),
    };
    if arguments.hybrid_climate {
        return point_hybrid_climate(
            &config,
            &files.constant,
            patch_count,
            &arguments.case_directory,
        );
    }
    if arguments.hybrid_dry_run {
        let ranges = single_point_pft_ranges(&files.constant, &patches, &physics)?;
        let summary = match &hybrid {
            Some(HybridMode::Apply(hybrid)) => {
                hybrid.summary(&files.constant, &patches, &ranges, &physics, &document)?
            }
            Some(HybridMode::Tap {
                config,
                out,
                case_dir,
            }) => {
                // 空跑加 tap：只抓特征与物理值，不模拟（两步训练的取样）。
                colm_runtime::hybrid::write_tap(
                    config,
                    &files.constant,
                    Some(case_dir),
                    &patches,
                    &ranges,
                    &physics,
                    &document,
                    out,
                )?;
                println!("colm-rs: wrote {}", out.display());
                return Ok(());
            }
            Some(HybridMode::Spec(config)) => colm_runtime::hybrid::feature_summary(
                config,
                &files.constant,
                Some(&arguments.case_directory),
                &patches,
                &ranges,
                &physics,
            )?,
            _ => bail!("--hybrid-dry-run needs --hybrid"),
        };
        println!("{}", serde_json::to_string_pretty(&summary)?);
        return Ok(());
    }
    colm_runtime::hybrid::check_restart(&files.time, hybrid_fingerprint())?;
    let patch_physics = hybrid_patch_physics(
        hybrid.as_ref(),
        &files.constant,
        &patches,
        || single_point_pft_ranges(&files.constant, &patches, &physics),
        &physics,
        &document,
    )?;
    let mut templates = patches
        .iter()
        .zip(patch_physics)
        .map(|(&patch, physics)| {
            assemble_patch(
                &document,
                &layout,
                &name,
                &files,
                physics,
                patch,
                SINGLE_POINT_BLOCK,
                false,
                None,
                None,
                None,
            )
            .with_context(|| format!("cannot assemble patch {patch}"))
        })
        .collect::<Result<Vec<_>>>()?;
    // 网格元里各 patch 的面积份额 `elm_patch%subfrc`：多作物单点是归一化的 `pctcrop`，与 PFT 常数重启的
    // `cropfrac` 同值（`MOD_SingleSrfdata.F90:1493`）。单 patch 为 1。
    if patch_count > 1 {
        let fractions =
            colm_init::RestartFile::open(colm_runtime::pft::pft_restart_path(&files.constant)?)?
                .floats("cropfrac")
                .context("a multi-patch single point is a crop site and needs cropfrac")?
                .to_vec();
        for template in &mut templates {
            template.patch_fraction = *fractions
                .get(template.patch)
                .context("cropfrac is shorter than the patch count")?;
        }
    }
    // 方案 5 的 GIEMS 按 patch 中心取像元（单点：常数重启里的站点坐标）。
    let patch_indices: Vec<usize> = templates.iter().map(|template| template.patch).collect();
    methane_giems(&document, &mut templates, || {
        let constant = colm_init::RestartFile::open(&files.constant)?;
        let (lon, lat) = (constant.floats("patchlonr")?, constant.floats("patchlatr")?);
        patch_indices
            .iter()
            .map(|&patch| -> Result<(f64, f64)> {
                Ok((
                    *lon.get(patch).context("patchlonr is too short")?,
                    *lat.get(patch).context("patchlatr is too short")?,
                ))
            })
            .collect()
    })?;
    // `land_material_init`（`CoLM.F90:339`）：注册材料；有输运材料时读续跑里的材料事务，
    // 读不到（冷启动重启只有空事务）就按水量冷启动。
    // `material_forcing_init`：POINT 不支持材料强迫变量（`MOD_Material_Forcing.F90`）。
    let mut cdr_solute_indices = None;
    let material_runtime = colm_runtime::material::MaterialRuntime::from_document_with_cdr(
        &document,
        cdr_loaded.is_some(),
    )?
    .map(|(mut material, cdr_indices)| -> Result<_> {
        cdr_solute_indices = cdr_indices;
        // 泥沙是河网汇流上的材料，单点内核不编进 `GridRiverLakeFlow`，上游没有它的 provider。
        ensure!(
            !material
                .set
                .materials
                .iter()
                .any(colm_runtime::river::sediment::is_sediment_material),
            "SEDIMENT needs GridRiverLakeFlow, which single-point kernels do not build"
        );
        material.configure_forcing(None)?;
        Ok(std::sync::Arc::new(material))
    })
    .transpose()?;
    let mut point_cdr_runtime = None;
    let mut point_cdr_restored = false;
    if let Some(material) = material_runtime
        .as_ref()
        .filter(|material| material.has_transport())
    {
        let restart = colm_init::RestartFile::open(&files.time)?;
        let seed_cdr_aqueous =
            !colm_runtime::material::land_material_restart_loadable(&restart, &material.set);
        templates = attach_land_materials(material, templates, &restart, patch_count)?;
        if let (Some(loaded), Some(indices)) = (&cdr_loaded, cdr_solute_indices) {
            let cdr_runtime =
                std::sync::Arc::new(colm_runtime::cdr::CdrRuntime::from_loaded(loaded, indices)?);
            templates = attach_land_cdr(
                &cdr_runtime,
                templates,
                Some(&files.time),
                seed_cdr_aqueous,
                400.0e-6,
            )?;
            point_cdr_restored = !seed_cdr_aqueous && templates.iter().any(|t| t.cdr.is_some());
            point_cdr_runtime = Some(cdr_runtime);
        }
    }
    // `read_history_acc_restart`（`CoLM.F90:376`）：先判重启点上的历史窗口是否完整 ——
    // 完整窗口丢弃、首窗口从重启开始，只有不完整窗口才续接；材料历史跟同一判决。
    let sidecar_config = colm_runtime::history_sidecar::SidecarConfig {
        frequency: config.history_frequency,
        urban_run: logical_field(&document, "DEF_URBAN_RUN")?,
        urban_patches: templates
            .iter()
            .filter(|template| template.urban.is_some())
            .count(),
        pft_or_pc: logical_field(&document, "DEF_USE_PFT")?
            || logical_field(&document, "DEF_USE_PC")?,
        bgc: templates[0].physics.bgc.is_some(),
        crop: templates[0]
            .physics
            .bgc
            .is_some_and(|switches| switches.crop),
        river_lake_flow: false,
    };
    let urban_flags = templates
        .iter()
        .map(|template| template.urban.is_some())
        .collect::<Vec<_>>();
    let sidecar_window = colm_runtime::history_sidecar::read_sidecar(
        &restarts.initial,
        &history_sidecar_path(&restarts.initial)?,
        &sidecar_config,
        &urban_flags,
        config.start,
        config.timestep_seconds,
    )?;
    // 材料/CH4 累加器与主机共用同一个窗口判决：窗口被丢弃时不读回它们。
    if sidecar_window.as_ref().is_some_and(|read| read.restored) {
        restore_sidecar_materials(
            &mut templates,
            &history_sidecar_path(&restarts.initial)?,
            patch_count,
            |_, template| template.patch,
        )?;
    }
    // `Opt_Baseflow_init` 无论开不开优化都先建 `ParaOpt/`（`MOD_Opt_Baseflow.F90:40-42`）。
    let para_opt = layout.out().join(&name).join("restart/ParaOpt");
    ensure_dir_nfs_safe(&para_opt)
        .with_context(|| format!("cannot create {}", para_opt.display()))?;
    let baseflow_optimizer = if logical_field(&document, "DEF_Optimize_Baseflow")? {
        // 上游对**所有** patch 一起迭代并整向量写回 `ParaOpt/<case>_baseflow.nc`；`--patch` 只跑其中
        // 一个时照写会把其余 patch 的标定值抹掉，所以只接受整站点。
        ensure!(
            templates.len() == patch_count,
            "DEF_Optimize_Baseflow needs every patch of the site ({patch_count}), but --patch \
             selected {}: upstream rewrites the whole `scale_baseflow` vector",
            templates.len()
        );
        let patches = templates
            .iter()
            .map(|template| BaseflowPatchInit {
                scale: template.baseflow_scale,
                water_table_depth_m: template.snow_state().soil_water.water_table_depth_m,
                patch_type: template.patch_type,
            })
            .collect::<Vec<_>>();
        Some(BaseflowOptimizer::new(
            &patches, para_opt, &name, "w180_s90",
        ))
    } else {
        None
    };
    // 会话从**配置**开（窗口、站点、步长、频率都在里面），要在 `open` 消费掉
    // 配置之前建好 —— 而它自己不带 forcing，所以先后没有别的影响。
    let mut session = history_session(&config, &outputs)?
        .map(|session| session.with_patches(templates.len()))
        .transpose()?;
    // 开材料时另写 `<case>_hist_material_<cdate>.nc`（没有输运材料时只有文件骨架）。
    if let Some(material) = &material_runtime {
        let patch_types = templates
            .iter()
            .map(|template| template.patch_type)
            .collect();
        session = session.map(|session| {
            session.with_material_variables(
                material.set.clone(),
                patch_types,
                methane_core_history(&templates),
            )
        });
    }
    // 续跑重启带着未写完的历史区间时接着累加。
    if let Some(read) = sidecar_window.filter(|read| read.restored) {
        let session = session.as_mut().context(
            "the restart carries an open history window, but this run writes no history",
        )?;
        session.restore(read.windows)?;
    }
    let history_restart = HistoryRestart {
        config: sidecar_config,
        time_step_seconds: config.timestep_seconds,
        window: session.as_ref().map(HistorySession::window_handle),
        material_raw: session.as_ref().map(HistorySession::material_raw_handle),
        urban: urban_flags,
    };
    // 主循环的 `coszen`/`cosazi`/本地时间都读常数重启的 `patchlonr`/`patchlatr`（上游
    // `MOD_Vars_TimeInvariants`），不从度数现算 —— 两者差 1 ULP 时只有读重启才与内核同源。
    let config = {
        let constant = colm_init::RestartFile::open(&files.constant)
            .context("cannot open the constant restart for patchlonr/patchlatr")?;
        let pick = |name: &str| -> Result<f64> {
            constant
                .floats(name)?
                .get(patches[0])
                .copied()
                .with_context(|| format!("the constant restart has no {name} for this patch"))
        };
        PointRuntimeConfig {
            site_radians: Some((pick("patchlonr")?, pick("patchlatr")?)),
            ..config
        }
    };
    let downscaling =
        match colm_runtime::spatial::downscaling::DownscalingSettings::from_case(&document)? {
            Some(settings) => Some(point_downscaling(
                settings,
                &files.constant,
                &patches,
                config.temperature_height_m,
            )?),
            None => None,
        };
    // `run_snow` 写终点续跑时要用终点日期判断历史窗口是否已经完整。
    let run_end = config.end;
    let point_cdr_components =
        if point_cdr_runtime.is_some() && templates.iter().any(|t| t.cdr.is_some()) {
            vec![CdrCheckpointComponent {
                path: restarts.initial.clone(),
                restored: point_cdr_restored,
                checkpoint_id: colm_runtime::cdr_io::read_restart_checkpoint_id(&restarts.initial)?,
                checkpoint_member: colm_runtime::cdr_io::read_restart_checkpoint_member(
                    &restarts.initial,
                )?,
                hist_window_open: colm_runtime::cdr_io::read_restart_cdr_hist_window_open(
                    &restarts.initial,
                )?,
                expected_member: colm_runtime::cdr_io::land_checkpoint_member(&restarts.initial)?,
            }]
        } else {
            Vec::new()
        };
    let mut cdr_history = match (&point_cdr_runtime, &outputs.history_directory) {
        (Some(cdr_rt), Some(hist_dir)) => {
            let mut acc = colm_runtime::cdr_io::CdrHistoryAccumulator::new(
                hist_dir.clone(),
                outputs.history_stem.clone(),
                &config,
                cdr_rt.solute_indices,
                cdr_rt.write_layered_diagnostics,
                None,
            )?;
            if let Some((lon_rad, lat_rad)) = config.site_radians {
                acc = acc.with_patch_coordinates(vec![
                    (lon_rad.to_degrees(), lat_rad.to_degrees());
                    templates.len()
                ]);
            }
            let hist_win_path =
                colm_runtime::cdr_io::cdr_hist_restart_sidecar_path(&restarts.initial)?;
            if let Some(snap) =
                validate_cdr_checkpoint_set(&point_cdr_components, Some(&hist_win_path))?
            {
                acc.restore_window(snap)?;
            }
            Some(acc)
        }
        _ => {
            let _ = validate_cdr_checkpoint_set(&point_cdr_components, None)?;
            None
        }
    };
    let initial_identity = capture_restart_template_identity(
        &restarts.initial,
        templates.iter().any(|t| t.pft.is_some()),
        templates.first().is_some_and(|t| t.bgc.is_some()),
        templates.iter().any(|t| t.urban.is_some()),
    )?;
    // 单进程任一时刻最多只持一把目录锁：启动读取与指纹捕获完毕后立即释放输入读锁，
    // 写出时再短时持输入读锁并校验 `RestartTemplateIdentity`、随即释放后再申请输出写锁，
    // 从根本上消除交叉写出（`dirA <-> dirB`）及同目录平铺布局中的 AB-BA 互锁。
    drop(restart_read_guard);
    let mut runtime = PointRuntime::open(config)?;
    if let Some(downscaling) = downscaling {
        runtime = runtime.with_downscaling(downscaling);
    }
    if let Some(optimizer) = baseflow_optimizer {
        runtime = runtime.with_baseflow_optimizer(optimizer);
    }
    // **一个入口跑到底。** 上游每步无条件先 `newsnow`（`CoLMMAIN.F90:976`）再造打包列，
    // 所以"这一步有没有雪"是状态、不是配置；这里同理 —— 从无雪起步的运行也必须能长雪。
    let summary = run_snow(
        &mut runtime,
        &templates,
        &restarts.initial,
        Some(&initial_identity),
        &outputs.restart_out,
        outputs.periodic.as_ref(),
        session,
        &history_restart,
        run_end,
        cdr_history.as_mut(),
    )?;
    println!(
        "colm-rs: {} step(s) on patch(es) {:?}; wrote {}",
        summary.steps,
        patches,
        outputs.restart_out.display()
    );
    if let Some(files) = summary.history_files {
        println!("colm-rs: {} history file(s)", files);
    }
    println!("{SUCCESS_MARKER}");
    Ok(())
}

/// 单点降尺度：从常数重启读本站点 patch 的 `elvmean` 与地形因子（`sf_lut_patches`）。
fn point_downscaling(
    settings: colm_runtime::spatial::downscaling::DownscalingSettings,
    constant_path: &Path,
    patches: &[usize],
    reference_height_m: f64,
) -> Result<colm_runtime::spatial::downscaling::PointDownscaling> {
    let constant = colm_init::RestartFile::open(constant_path)?;
    let count = constant.dimension("patch")?;
    let patch_types = constant
        .integers("patchtype")?
        .iter()
        .map(|&kind| i32::try_from(kind))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let mask = if constant.contains("patchmask") {
        constant
            .integers("patchmask")?
            .iter()
            .map(|&mask| mask != 0)
            .collect()
    } else {
        vec![true; count]
    };
    let all = colm_runtime::spatial::downscaling::read_block_patches(
        &constant,
        settings.simple,
        &patch_types,
        &mask,
    )?;
    colm_runtime::spatial::downscaling::PointDownscaling::new(
        settings,
        patches.iter().map(|&patch| all[patch].clone()).collect(),
        reference_height_m,
    )
}

fn check_spmd_downscaling(ranks: usize, downscaling: bool) -> Result<()> {
    ensure!(
        ranks <= 1 || !downscaling,
        "multi-process spatial runs do not support DEF_USE_Forcing_Downscaling or DEF_USE_Forcing_Downscaling_Simple yet (forcing grid normalization requires all ranks)"
    );
    Ok(())
}

fn launcher_rank_count() -> Option<usize> {
    ["SLURM_NTASKS", "OMPI_COMM_WORLD_SIZE", "PMI_SIZE"]
        .iter()
        .find_map(|name| std::env::var(name).ok()?.parse::<usize>().ok())
}

/// 只有在显式 `--ranks N`（N>1）或启动器环境 size>1 时才返回 `Some`。
///
/// 单进程路径必须完全不受影响：没有 `srun`/`mpiexec` 环境时这里不解析任何东西。
fn requested_rank_info(arguments: &Arguments) -> Result<Option<colm_spmd::RankInfo>> {
    if let Some(size) = arguments.ranks {
        ensure!(size >= 1, "--ranks must be at least 1");
        if size == 1 {
            ensure!(
                arguments.rank == Some(0),
                "--ranks 1 needs --rank 0 (or omit both)"
            );
            return Ok(None);
        }
        return Ok(Some(colm_spmd::RankInfo::resolve(
            arguments.rank,
            arguments.ranks,
        )?));
    }
    match launcher_rank_count() {
        Some(size) if size > 1 => Ok(Some(colm_spmd::RankInfo::resolve(None, None)?)),
        _ => Ok(None),
    }
}

/// 多进程启动：读块清单、分片、建连并让 root 比对分片表。失败在任何装配之前暴露。
/// 多进程启动用 rendezvous 文件：默认 `out/.colm-spmd/endpoint`，但在 Slurm 下带 job/step 号，
/// 避免上一次 `--spmd-check` 留下的 endpoint 在 root 覆盖之前被 worker 读到（实测 tianhe 两次
/// srun 落在不同节点时，worker 读到旧节点名，连接超时 600 s）。`COLM_SPMD_RENDEZVOUS` 可显式覆盖。
fn spmd_rendezvous_path(out: &Path, env: impl Fn(&str) -> Option<String>) -> PathBuf {
    if let Some(path) = env("COLM_SPMD_RENDEZVOUS").filter(|path| !path.trim().is_empty()) {
        return PathBuf::from(path);
    }
    let mut name = String::from("endpoint");
    if let Some(job) = env("SLURM_JOB_ID").filter(|value| !value.trim().is_empty()) {
        name.push_str("-job");
        name.extend(job.chars().filter(char::is_ascii_alphanumeric));
        if let Some(step) = env("SLURM_STEP_ID")
            .or_else(|| env("SLURM_STEPID"))
            .filter(|value| !value.trim().is_empty())
        {
            name.push_str("-step");
            name.extend(step.chars().filter(char::is_ascii_alphanumeric));
        }
    }
    out.join(".colm-spmd").join(name)
}

/// 多进程启动：rank 数来自 `--rank/--ranks` 或启动器环境；root 写 rendezvous 文件，worker 轮询后
/// 连上，所有 rank 用同一份块清单校验启动计划（见 [`colm_runtime::spmd::SpmdSession`]）。
fn open_spatial_spmd(
    arguments: &Arguments,
    out: &Path,
    year: i64,
) -> Result<Option<colm_runtime::spmd::SpmdSession>> {
    let Some(info) = requested_rank_info(arguments)? else {
        return Ok(None);
    };
    let year = i32::try_from(year).context("DEF_LC_YEAR does not fit an i32")?;
    let landdata = out.join("landdata");
    let rendezvous = spmd_rendezvous_path(out, |name| std::env::var(name).ok());
    let session = colm_runtime::spmd::SpmdSession::open(
        &landdata,
        year,
        Some(info.rank()),
        Some(info.size()),
        &rendezvous,
        None,
    )?;
    Ok(Some(session))
}

/// 空间算例（`GRIDBASED`）：patch 拓扑来自 `landdata`，强迫是网格强迫经面积加权映射到每个 patch。
///
/// 物理与单点完全相同（同一个 `advance_patch`）；history 写成经纬网格（`HistForm = 'Gridded'`），
/// 河湖流走 `GridRiverLakeFlow` 的默认汇流。还没有城市/PFT 的网格 LAI，遇到就拒绝或明说。
///
/// `DEF_USE_LULCC`：运行在每个年末切段，段间按新一年的土地覆盖冷启动、用 SAT 接回旧状态
/// （上游 `LulccDriver`），下一段从合并出来的续跑接着跑。
fn run_spatial(
    arguments: &Arguments,
    layout: &colm_case::Layout,
    name: &str,
    case_nml: &Path,
    hybrid: Option<&HybridMode>,
    cdr: Option<&colm_runtime::cdr::LoadedCdrConfig>,
) -> Result<()> {
    use colm_runtime::spatial::runtime::SpatialRuntimeConfig;
    ensure!(
        arguments.patch.is_none(),
        "--patch selects a patch of a single point; spatial cases run every patch"
    );
    let document = read_document(case_nml)?;
    let config = SpatialRuntimeConfig::read(case_nml)?;
    let mut physics = land_physics_parameters(
        &document,
        arguments.land_cover,
        colm_runtime::physics::ObservationHeights {
            wind_m: config.forcing.height_wind_m,
            temperature_m: config.forcing.height_temperature_m,
            humidity_m: config.forcing.height_humidity_m,
            mode: config.forcing.height_mode,
        },
    )?;
    // `CROP` 内核（与单点同一套开关，见 `run`）。空间的 `CROP_readin` 按网格映射读播种日、施肥图与
    // 灌溉方式（`grid2pset_dominant`）；上游在空间里拒绝播种日覆盖（"only supported in SinglePoint"）。
    if !arguments.crop {
        physics.irrigation = None;
    }
    if arguments.crop {
        let switches = physics
            .bgc
            .context("CROP kernels need DEF_USE_BGC (the crop state lives in the BGC restarts)")?;
        let fert = logical_field(&document, "DEF_USE_FERT")?;
        ensure!(
            real_field(&document, "DEF_TUNING_CROP_PLANTING_DAY")? <= 0.0,
            "Fatal ERROR: crop planting-day override is only supported in SinglePoint (upstream stops too)"
        );
        physics.bgc = Some(colm_core::bgc_driver::BgcSwitches {
            crop: true,
            fert,
            cnsoyfixn: logical_field(&document, "DEF_USE_CNSOYFIXN")?,
            irrigation: physics.irrigation.is_some(),
            ..switches
        });
    }
    ensure!(
        !(arguments.catchment && arguments.unstructured),
        "--catchment and --unstructured name different kernels"
    );
    // GRID/UNSTRUCTURED 内核总是编进 `GridRiverLakeFlow`，它改变了几处收缩形状。CATCHMENT 内核
    // 编进的是 `CatchLateralFlow`：上游强制变饱和流与动态湖（`MOD_Namelist.F90:1879-1884`、
    // `:2445-2459`），柱内不产流。
    physics.river_lake_flow_build = !arguments.catchment;
    if arguments.catchment {
        check_catchment(&document)?;
        physics.catch_lateral = true;
        physics.variably_saturated_flow = true;
        physics.dynamic_lake = true;
    }
    // 单点把 `DEF_TOPMOD_method` 强制为 0；空间构建照 namelist（`MOD_Namelist.F90:1899-1904`）。
    physics.topmodel_method = colm_runtime::physics::topmodel_method(&document)?;
    let missing = colm_runtime::physics::unported_branches(&physics);
    ensure!(
        missing.is_empty() || arguments.allow_unported_branches,
        "this case needs {} branch(es) the Rust runtime does not implement:\n  - {}",
        missing.len(),
        missing.join("\n  - ")
    );
    // GRID 内核总是编进 `GridRiverLakeFlow`：汇流默认路径（单向耦合），其余选项还没移植。
    // 漫滩回馈：上游把产流方案强制成 0；Rust 只接变饱和流、LCT 的那条路径。
    // LULCC 下每个新段会按新 patch 重建 feedback 数组（多进程 LULCC 仍不支持）。
    // `DEF_USE_GridRiverLakeFlow`：GRID 内核的河湖汇流运行时开关（关掉时陆面照常，河道不算）。
    let grid_river = !arguments.catchment && logical_field(&document, "DEF_USE_GridRiverLakeFlow")?;
    let flood_feedback = logical_field(&document, "DEF_GridRiverLake_FloodFeedback")?;
    if flood_feedback {
        ensure!(
            grid_river,
            "Grid flood feedback requires DEF_USE_GridRiverLakeFlow (upstream stops too)"
        );
        ensure!(
            integer_field(&document, "DEF_Runoff_SCHEME")? == 0,
            "Grid flood feedback forces DEF_Runoff_SCHEME = 0 upstream; set it in the namelist"
        );
        ensure!(
            physics.variably_saturated_flow && !physics.use_pft && !physics.urban_run,
            "Grid flood feedback is ported for LCT variably saturated flow only"
        );
    }
    let reservoir_method = integer_field(&document, "DEF_Reservoir_Method")?;
    ensure!(
        (0..=2).contains(&reservoir_method),
        "unsupported reservoir operation method {reservoir_method}"
    );
    // 方法 2 是 H22（Hanazaki et al. 2022，CaMa-Flood PR124 的 legacy LDAMH22），本引擎与
    // 上游同实现：参数表要带 `dam_upreal`（km²），静态量在 `river::reservoir` 里按方法派生。
    // 堤防、分汊、水库与漫滩回馈之间可以任意组合，也都可以与 LULCC 同开（漫滩回馈除外，
    // 上游自己拒绝，见上）。
    // 材料：陆面输运、河湖输运、网格材料强迫、漫滩回馈的材料账、LULCC（SAT）的材料迁移
    // 都已移植。还没接的组合在下面逐条拒绝，免得悄悄丢账。
    let material_set = colm_runtime::material::material_set_from_document(&document)?;
    // CH4 provider：与单点同一条 `soil_step`。空间内核编进了网格河湖，所以 `routing`/`hybrid` 可用；
    // `satellite`（GIEMS）由 `methane_giems` 读入；`only_wetland` 与稻田改的活跃掩膜由 `soil_step`
    // 每步写进 `MethanePatch::history_active`。这里先解析一遍配置，坏配置在入口就停。
    colm_runtime::methane::setup_from_document(&document, grid_river)?;
    // 输运材料跨 LULCC：陆面状态见 `lulcc_land_materials`（SAT/MEC），强迫缓存见 `lulcc_forcing_cache`。
    let methane_material = material_set.as_ref().is_some_and(|set| {
        set.materials
            .iter()
            .any(colm_runtime::methane::is_methane_material)
    });
    ensure!(
        !(methane_material && logical_field(&document, "DEF_USE_LULCC")?),
        "methane with DEF_USE_LULCC: methane needs BGC, and upstream does not support LULCC with \
         BGC (MOD_Namelist stops too)"
    );
    // `MOD_Namelist.F90:1670-1679`：区域单元流域要 GridRiverLakeFlow（空间内核总有）且不能开 LULCC。
    ensure!(
        !(logical_field(&document, "DEF_UnitCatchment_regional")?
            && logical_field(&document, "DEF_USE_LULCC")?),
        "Regional unit catchment requires GridRiverLakeFlow without LULCC (upstream stops too)"
    );
    let lulcc = logical_field(&document, "DEF_USE_LULCC")?;
    if cdr.is_some() {
        ensure!(
            !arguments.catchment,
            "CDR ERW supports GridRiverLakeFlow only (not --catchment)"
        );
        ensure!(!lulcc, "CDR ERW does not support DEF_USE_LULCC yet");
        let _ = colm_runtime::material::MaterialRuntime::from_document_with_cdr(&document, true)?;
        let runoff_scheme = integer_field(&document, "DEF_Runoff_SCHEME")?;
        if physics.variably_saturated_flow && matches!(runoff_scheme, 2 | 3) {
            eprintln!(
                "WARNING: CDR ERW is enabled with DEF_Runoff_SCHEME = {runoff_scheme} under \
                 variably saturated flow (VSF), which produces zero subsurface runoff (rsub = 0) \
                 and strongly suppresses ERW soil alkalinity/DIC leaching. \
                 Recommend DEF_Runoff_SCHEME = 0 (TOPMODEL) or 1 (VIC)."
            );
        }
    }
    let ranks = arguments.ranks.or_else(launcher_rank_count).unwrap_or(1);
    if !arguments.spmd_check {
        check_spmd_downscaling(ranks, config.downscaling.is_some())?;
    }
    if grid_river && !arguments.spmd_check && ranks > 1 {
        // CDR 也会自动挂上六种输运材料。
        let transport = cdr.is_some()
            || material_set
                .as_ref()
                .is_some_and(|set| set.transport_indices().next().is_some());
        let sediment = material_set.as_ref().is_some_and(|set| {
            set.materials
                .iter()
                .any(colm_runtime::river::sediment::is_sediment_material)
        });
        colm_runtime::spatial::runtime::check_spmd_river_support(
            flood_feedback && transport,
            sediment,
            methane_material,
        )?;
    }
    if lulcc {
        check_spatial_lulcc(&document, &config, arguments.land_cover)?;
    }
    check_monthly_lai(&document, false)?;
    if arguments.preflight {
        println!("colm-rs preflight: ok");
        return Ok(());
    }
    let out = layout.out().join(name);
    // 上游 `CoLM.F90`：开了 LULCC 时土地覆盖年份取起始年，不看 `DEF_LC_YEAR`。
    let year = if lulcc {
        i64::from(config.start.year)
    } else {
        integer_field(&document, "DEF_LC_YEAR")?
    };
    if arguments.spmd_check {
        ensure!(
            !lulcc,
            "--spmd-check does not support DEF_USE_LULCC (the block layout changes per year)"
        );
        return run_spmd_check(arguments, &out, year);
    }
    // 多进程：显式 `--ranks N`（N>1）或启动器环境 size>1 才进入；单进程路径不建连、不读块清单。
    let spmd_session = open_spatial_spmd(arguments, &out, year)?;
    let spmd_plan = spmd_session.as_ref().map(|session| session.plan().clone());
    if spmd_plan.is_some() {
        ensure!(
            !arguments.hybrid_climate && !arguments.hybrid_dry_run,
            "--hybrid-climate/--hybrid-dry-run are single-process diagnostics"
        );
        ensure!(
            hybrid.is_none(),
            "multi-process spatial runs do not support --hybrid yet"
        );
    }
    let mut spmd_exchange = match spmd_session {
        Some(session) => {
            let plan = session.plan();
            let patch_offset = plan.local_global_offsets().first().copied().unwrap_or(0);
            let local_patches = plan.local_patch_count();
            let global_patches = plan.inventory().total_patches();
            let comms = session.into_parts().1;
            Some(colm_runtime::spatial::exchange::PatchExchange::new(
                comms,
                patch_offset,
                local_patches,
                global_patches,
            )?)
        }
        None => None,
    };
    if arguments.hybrid_climate {
        return spatial_hybrid_climate(&config, &arguments.case_directory, &out, year, name);
    }
    if arguments.hybrid_dry_run {
        if let Some(HybridMode::Tap { out: tap, .. }) = hybrid {
            spatial_hybrid_summary(
                hybrid,
                &document,
                &arguments.case_directory,
                &out,
                year,
                name,
                &physics,
            )?;
            println!("colm-rs: wrote {}", tap.display());
            return Ok(());
        }
        let summary = spatial_hybrid_summary(
            hybrid,
            &document,
            &arguments.case_directory,
            &out,
            year,
            name,
            &physics,
        )?;
        println!("{}", serde_json::to_string_pretty(&summary)?);
        return Ok(());
    }
    let vector_history =
        arguments.unstructured && logical_field(&document, "DEF_HISTORY_IN_VECTOR")?;
    if spmd_plan.is_some() {
        // 第一版多进程只跑“纯 patch 物理 + 块级重启”。这些全局耦合/输出路径要么还没交换协议，
        // 要么会让逐位对照失去意义，先拒绝而不是静默降级。
        ensure!(
            !lulcc,
            "multi-process spatial runs do not support DEF_USE_LULCC yet (the block layout changes per year)"
        );
        ensure!(
            !arguments.catchment,
            "multi-process spatial runs do not support CatchLateralFlow yet"
        );
        ensure!(
            !vector_history,
            "multi-process spatial runs do not support vector history yet"
        );
        ensure!(
            !logical_field(&document, "DEF_Optimize_Baseflow")?,
            "multi-process spatial runs do not support DEF_Optimize_Baseflow yet"
        );
    }
    let case = SpatialCase {
        layout,
        name,
        document: &document,
        physics: &physics,
        out: &out,
        vector_history,
        catchment: arguments.catchment,
        hybrid,
        cdr,
        spmd: spmd_plan.clone(),
    };
    let restart_root = out.join("restart");
    let scratch = restart_root.join(LULCC_SCRATCH);
    // 多遍预热跨过 LULCC 年末（upstream-bugs 第 50 条，两侧都已修）：上游每轮回卷时把土地覆盖
    // 换回起始年（SAT）。Rust 把每一轮拆成一条段链：前几轮从起点跑到预热终点、换回起始年，
    // 最后一轮从起点跑到运行终点；每轮内都只预热一遍（不再由时钟回卷）。
    let rewinds = if lulcc && spinup_crosses_lulcc(&config) {
        config.spinup_repeats - 1
    } else {
        0
    };
    let mut input = restart_root.clone();
    let mut carried = Carried::default();
    for pass in 0..=rewinds {
        let rewind = pass < rewinds;
        let mut pass_config = config.clone();
        if rewinds > 0 {
            pass_config.spinup_repeats = 1;
            if rewind {
                pass_config.end = config.spinup_until;
            }
        }
        let end = run_spatial_chain(
            &case,
            pass_config,
            year,
            input,
            std::mem::take(&mut carried),
            rewind,
            spmd_exchange.as_mut(),
        )?;
        if !rewind {
            break;
        }
        println!(
            "colm-rs: spinup cycle {} of {} ends; LULCC back to {year}",
            pass + 1,
            config.spinup_repeats
        );
        let target = scratch.join("rewind");
        let Transition {
            baseflow, pairing, ..
        } = lulcc_transition(
            &case,
            LulccYears {
                old: end.year,
                new: year,
                history_frequency: config.history_frequency,
            },
            TransitionTimes {
                old: normalized_day_end(config.spinup_until),
                new: config.start,
                rewind: true,
            },
            &end.directory,
            &target,
            end.river,
            &end.baseflow,
        )?;
        // 预热终点恰在 LULCC 年末时，同一步先换到新一年、再换回起始年：配对按两次复合。
        let pairing = match end.pending_pairing {
            Some(first) => pairing
                .iter()
                .map(|middle| middle.and_then(|m| first.get(m).copied().flatten()))
                .collect(),
            None => pairing,
        };
        carried = Carried {
            baseflow: Some(baseflow),
            optimizer: end.optimizer.map(|optimizer| (optimizer, pairing)),
        };
        input = target;
    }
    if scratch.exists() {
        std::fs::remove_dir_all(&scratch)
            .with_context(|| format!("cannot remove {}", scratch.display()))?;
    }
    if let Some(exchange) = spmd_exchange.as_mut() {
        // 所有 rank 都在这里汇合，root 之后才打成功标记；否则 srun/mpiexec 下 worker 可能
        // 还在写自己块的重启，而 GUI/调度器已经把作业判成完成。
        exchange.comms_mut().barrier()?;
    }
    if spmd_plan.as_ref().is_none_or(|plan| plan.is_root()) {
        println!("{SUCCESS_MARKER}");
    }
    Ok(())
}

/// 跨轮次带着走的东西：LULCC 换年后的 `scale_baseflow` 与优化器（连同配对）。
#[derive(Default)]
struct Carried {
    baseflow: Option<Vec<f64>>,
    optimizer: Option<(BaseflowOptimizer, Vec<Option<usize>>)>,
}

/// 一条段链跑完时的状态。
struct ChainEnd {
    /// 终点的土地覆盖年份。
    year: i64,
    /// 终态续跑所在的目录（其下是 `<date>/`）。
    directory: PathBuf,
    river: Option<SegmentRiverEnd>,
    baseflow: Vec<f64>,
    optimizer: Option<BaseflowOptimizer>,
    /// 终点恰是 LULCC 年末时那次换年的配对：优化器还没按它搬。
    pending_pairing: Option<Vec<Option<usize>>>,
}

/// 预热是否需要外层回卷（upstream-bugs 第 50 条）：多遍预热，且第一遍就过了第一个 LULCC 年末。
fn spinup_crosses_lulcc(config: &colm_runtime::spatial::runtime::SpatialRuntimeConfig) -> bool {
    let until = calendar_key(normalized_day_end(config.spinup_until));
    config.spinup_repeats > 1
        && until > calendar_key(normalized_day_end(config.start))
        && until >= calendar_key(normalized_day_end(lulcc_year_end(config.start)))
}

/// 从 `config.start` 跑到 `config.end`，途中在每个 LULCC 年末切段换年。
///
/// `rewind`：这是多遍预热中要回卷的一轮，终点是预热终点；终态留在临时目录交给回卷换年。
fn run_spatial_chain(
    case: &SpatialCase<'_>,
    config: colm_runtime::spatial::runtime::SpatialRuntimeConfig,
    year: i64,
    input: PathBuf,
    carried: Carried,
    rewind: bool,
    mut exchange: Option<&mut colm_runtime::spatial::exchange::PatchExchange>,
) -> Result<ChainEnd> {
    let lulcc = logical_field(case.document, "DEF_USE_LULCC")?;
    let restart_root = case.out.join("restart");
    let scratch = restart_root.join(LULCC_SCRATCH);
    let run_end = normalized_day_end(config.end);
    let last_end = if rewind {
        SegmentEnd::Rewind
    } else {
        SegmentEnd::Run
    };
    let mut year = year;
    let mut segment = SpatialSegment {
        config: config.clone(),
        year,
        input,
        end: last_end,
        baseflow: carried.baseflow,
        optimizer: carried.optimizer,
    };
    loop {
        // LULCC 在一年最后一步之后做（`isendofyear`），运行在那里切段；2000 年以前只在换入
        // 5 的倍数年时做（见 [`lulcc_year_end`]）。
        let boundary = lulcc
            .then(|| lulcc_year_end(segment.config.start))
            .filter(|boundary| {
                calendar_key(normalized_day_end(*boundary)) <= calendar_key(run_end)
            });
        if let Some(boundary) = boundary {
            segment.config.end = boundary;
            segment.end = SegmentEnd::Lulcc;
        }
        let (river, baseflow, optimizer) =
            run_spatial_segment(case, &segment, exchange.as_deref_mut())?;
        let Some(boundary) = boundary else {
            return Ok(ChainEnd {
                year,
                directory: scratch.join("old"),
                river,
                baseflow,
                optimizer,
                pending_pairing: None,
            });
        };
        let next_start = normalized_day_end(boundary);
        // 合并出来的续跑落在哪：这一步本该写续跑（或运行就停在这里）时写进 `restart/`，
        // 否则放进临时目录，只供下一段起跑。回卷轮的终点不是运行终点。
        let target = if config.restart_frequency != colm_core::RestartFrequency::Never
            || (next_start == run_end && !rewind)
        {
            restart_root.clone()
        } else {
            scratch.join("new")
        };
        let Transition {
            baseflow,
            pairing,
            river,
        } = lulcc_transition(
            case,
            LulccYears {
                old: year,
                new: i64::from(boundary.year) + 1,
                history_frequency: config.history_frequency,
            },
            TransitionTimes {
                old: next_start,
                new: next_start,
                rewind: false,
            },
            &scratch.join("old"),
            &target,
            river,
            &baseflow,
        )?;
        year = i64::from(boundary.year) + 1;
        if next_start == run_end {
            return Ok(ChainEnd {
                year,
                directory: target,
                river,
                baseflow,
                optimizer,
                pending_pairing: Some(pairing),
            });
        }
        // 预热区间按绝对时刻延续到后面的段；已经结束的预热在新段里不再出现。
        let spinup_until =
            if calendar_key(normalized_day_end(config.spinup_until)) > calendar_key(next_start) {
                config.spinup_until
            } else {
                next_start
            };
        segment = SpatialSegment {
            config: colm_runtime::spatial::runtime::SpatialRuntimeConfig {
                start: next_start,
                spinup_until,
                ..config.clone()
            },
            year,
            input: target,
            end: last_end,
            baseflow: Some(baseflow),
            optimizer: optimizer.map(|optimizer| (optimizer, pairing)),
        };
    }
}

/// 空间算例里各段共用的东西。
struct SpatialCase<'a> {
    layout: &'a colm_case::Layout,
    name: &'a str,
    document: &'a Document,
    physics: &'a colm_runtime::assembly::LandPhysicsParameters,
    out: &'a Path,
    /// `HistForm = 'Vector'`：UNSTRUCTURED 内核且 `DEF_HISTORY_IN_VECTOR`。
    vector_history: bool,
    /// CATCHMENT 内核：流域侧向流代替网格河湖汇流。
    catchment: bool,
    /// 混合模型插槽（`--hybrid`）。
    hybrid: Option<&'a HybridMode>,
    /// Carbon CDR / ERW 配置（`cdr.toml` / `--cdr`）。
    cdr: Option<&'a colm_runtime::cdr::LoadedCdrConfig>,
    /// 多进程分片表；`None` 是单进程路径（行为与以前完全相同）。
    spmd: Option<colm_runtime::spmd::SpmdPlan>,
}

/// 空间算例里一个 patch 的块内信息：PFT 区间（`patch_pft_s/e`）与像元
/// （BGC 驱动数据的面积加权映射用）。
#[derive(Clone)]
struct SpatialPatch<'a> {
    pfts: std::ops::Range<usize>,
    pixel: &'a colm_runtime::spatial::mapping::PixelAxes,
    cells: &'a [(i32, i32)],
    shared_fraction: f64,
    /// 本 patch 各 PFT 的像元与 `pctshared`（`landpft`，区间同 `pfts`）。
    pft_cells: &'a [Vec<(i32, i32)>],
    pft_shared: &'a [f64],
}

/// 一段连续的运行（没有 LULCC 时就是整个运行）。
struct SpatialSegment {
    config: colm_runtime::spatial::runtime::SpatialRuntimeConfig,
    /// 这一段的土地覆盖年份（重启文件名里的 `lc<year>`、`landdata` 的年份目录）。
    year: i64,
    /// 起跑重启所在的目录（其下是 `<date>/`）：通常是 `restart/`，LULCC 合并出的临时续跑在别处。
    input: PathBuf,
    /// 这一段怎么结束：运行终点、LULCC 年末，或多遍预热的回卷点。
    end: SegmentEnd,
    /// LULCC 换年后按 SAT 配对重映射过的 `scale_baseflow`（全局 patch 次序）；`None` 时照常读
    /// `ParaOpt/<case>_baseflow.nc`（上游 `Opt_Baseflow_init` 只在启动时读一次）。
    baseflow: Option<Vec<f64>>,
    /// `DEF_Optimize_Baseflow`：上一段的优化器与"新 patch → 配上的旧 patch"（全局次序）。
    optimizer: Option<(BaseflowOptimizer, Vec<Option<usize>>)>,
}

/// 一段的终点。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SegmentEnd {
    /// 运行终点（或本轮预热的终点之外的普通终点）：终态照常写进 `restart/`。
    Run,
    /// LULCC 年末：终态写进临时目录，交给 [`lulcc_transition`] 换到新一年。
    Lulcc,
    /// 多遍预热的回卷点（不在 LULCC 年末）：终态写进临时目录，交给 [`lulcc_transition`] 换回起始年。
    Rewind,
}

/// LULCC 临时文件（`restart/` 下）：旧年份的终态、不该留在 `restart/` 里的合并续跑、冷启动 namelist。
const LULCC_SCRATCH: &str = "lulcc-scratch";

/// 一段跑完时的河道终态：水量、材料与泥沙（后两者按开关有无）。
type SegmentRiverEnd = (
    colm_runtime::river::RiverState,
    Option<colm_runtime::river::material::RiverMaterials>,
    Option<colm_runtime::river::sediment::Sediment>,
);

/// `--spmd-check`：多进程启动期的只读自检。
///
/// 所有 rank 建好连接、比对同一张块分片表，再各自读本 rank 的块拓扑；最后一次 barrier 之后
/// root 打完成行。它不推进模型、不写输出，专门用来先验证“srun/mpiexec 启动 + rank 环境 +
/// rendezvous 文件 + 共享盘上的 landdata”这一层，避免把启动问题误诊成后面的交换问题。
fn run_spmd_check(arguments: &Arguments, out: &Path, year: i64) -> Result<()> {
    use colm_runtime::spatial::topology::SpatialTopology;
    use colm_runtime::spmd::SpmdSession;

    let year = i32::try_from(year).context("DEF_LC_YEAR does not fit an i32")?;
    let landdata = out.join("landdata");
    let rendezvous = spmd_rendezvous_path(out, |name| std::env::var(name).ok());
    let mut session = SpmdSession::open(
        &landdata,
        year,
        arguments.rank,
        arguments.ranks,
        &rendezvous,
        None,
    )?;
    let names = session
        .plan()
        .local_block_names()
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let topology = SpatialTopology::read_selected(&landdata, year, Some(&names))?;
    ensure!(
        topology.patch_count() == session.plan().local_patch_count(),
        "rank {} read {} patches from its blocks but the block plan says {}",
        session.plan().rank(),
        topology.patch_count(),
        session.plan().local_patch_count()
    );
    println!(
        "spmd-check rank {}/{}: {} block(s), {} patch(es), global offsets {:?}",
        session.plan().rank(),
        session.plan().size(),
        names.len(),
        topology.patch_count(),
        session.plan().local_global_offsets()
    );
    session.comms_mut().barrier()?;
    if session.plan().is_root() {
        println!("CoLM SPMD plan check completed.");
    }
    Ok(())
}

/// 跑一段，返回终点的河道状态（LULCC 过渡要接着用）。
fn run_spatial_segment(
    case: &SpatialCase<'_>,
    segment: &SpatialSegment,
    mut exchange: Option<&mut colm_runtime::spatial::exchange::PatchExchange>,
) -> Result<(Option<SegmentRiverEnd>, Vec<f64>, Option<BaseflowOptimizer>)> {
    use colm_runtime::spatial::{
        forcing::GriddedForcing,
        history::{build_history_grid, ElementGroups, HistoryGridConfig, SpatialHistory},
        mapping::AreaWeightedMapping,
        runtime::SpatialRuntime,
        topology::SpatialTopology,
    };
    let SpatialCase {
        layout,
        name,
        document,
        physics,
        out,
        vector_history,
        catchment,
        hybrid,
        ..
    } = *case;
    let spmd = case.spmd.as_ref();
    let config = &segment.config;
    let year = segment.year;
    // 0.1° 全球的启动阶段（读 landdata/restart、装配 5.7M patch、建映射）在 8 节点上
    // 占墙钟不可忽略；用 env 打开逐阶段计时，避免再靠猜。
    let startup_started = std::time::Instant::now();
    let startup_mark = |label: &str| {
        if std::env::var_os("COLM_RS_STARTUP_TIMING").is_some() {
            eprintln!(
                "colm-rs startup [{:8.2} s] {label}",
                startup_started.elapsed().as_secs_f64()
            );
        }
    };
    let landdata = out.join("landdata");
    let year_i32 = i32::try_from(year)?;
    // 多进程只读本 rank 的块；单进程仍读全部块（行为不变）。
    let topology = match spmd {
        Some(plan) => {
            let names = plan
                .local_block_names()
                .into_iter()
                .map(str::to_owned)
                .collect::<Vec<_>>();
            SpatialTopology::read_selected(&landdata, year_i32, Some(&names))?
        }
        None => SpatialTopology::read(&landdata, year_i32)?,
    };
    startup_mark("topology read");
    let start_label = date_label(config.start);
    // 每个分块一份常数重启、一份时间重启；patch 在块内的下标就是它在那两份文件里的行。
    let start_restart_dir = segment.input.join(&start_label);
    let restart_read_guard = prepare_restart_dir_for_read(&start_restart_dir)?;
    let block_files = topology
        .blocks
        .iter()
        .map(|(block, patches)| {
            let files = RestartStateFiles {
                constant: out
                    .join("restart/const")
                    .join(format!("{name}_restart_const_lc{year:04}_{block}.nc")),
                time: segment.input.join(&start_label).join(format!(
                    "{name}_restart_{start_label}_lc{year:04}_{block}.nc"
                )),
            };
            for path in [&files.constant, &files.time] {
                ensure!(
                    path.is_file(),
                    "{} is missing; run mksrfdata and mkinidata for this case first",
                    path.display()
                );
            }
            colm_runtime::hybrid::check_restart(&files.time, hybrid_fingerprint())?;
            let count = colm_init::RestartFile::open(&files.constant)?.dimension("patch")?;
            ensure!(
                count == patches.len(),
                "the constant restart of block {block} has {count} patches but landpatch has {}",
                patches.len()
            );
            Ok(files)
        })
        .collect::<Result<Vec<_>>>()?;
    startup_mark("block restart files checked");
    let patch_count = topology.patch_count();
    let mut templates = Vec::with_capacity(patch_count);
    let mut coordinates = Vec::with_capacity(patch_count);
    let mut patch_mask = Vec::with_capacity(patch_count);
    let mut downscaling_patches = Vec::new();
    // 同一份 namelist、同一套土层：PFT 参数按地类缓存，装配循环结束即关。
    let pft_cache = colm_runtime::pft::PftParameterCache::enable();
    let cached_bgc_pft_constants = if physics.bgc.is_some() {
        Some(std::sync::Arc::new(colm_runtime::bgc::bgc_pft_constants(
            document,
        )?))
    } else {
        None
    };
    for (block_index, ((block, patches), files)) in
        topology.blocks.iter().zip(&block_files).enumerate()
    {
        // `worker_patch` 是全局 patch 下标：单进程时就是块内偏移累加，多进程时来自分片表。
        let block_global_base = match spmd {
            Some(plan) => *plan
                .local_global_offsets()
                .get(block_index)
                .with_context(|| format!("block {block} has no global offset in the SPMD plan"))?,
            None => patches.start,
        };
        // `DEF_USE_PFT`：土壤 patch 的 PFT 区间来自本块的 `landpft`。
        let pft_ranges = if physics.use_pft {
            Some(colm_runtime::pft::spatial_pft_ranges(
                &out.join("landdata"),
                i32::try_from(year)?,
                block,
                physics.land_cover_scheme,
                physics.bgc.is_some_and(|bgc| bgc.crop),
            )?)
        } else {
            None
        };
        // CROP 的 `mg2pft_*` 映射要每个 PFT 的像元。
        let pft_sets = if physics.bgc.is_some_and(|bgc| bgc.crop) {
            Some(colm_runtime::pft::spatial_pft_pixel_sets(
                &out.join("landdata"),
                i32::try_from(year)?,
                block,
            )?)
        } else {
            None
        };
        let block_patches: Vec<usize> = (0..patches.len()).collect();
        let patch_physics = hybrid_patch_physics(
            hybrid,
            &files.constant,
            &block_patches,
            || {
                Ok(match &pft_ranges {
                    Some(ranges) => ranges.clone(),
                    None => vec![0..0; block_patches.len()],
                })
            },
            physics,
            document,
        )?;
        let block_baseflow = read_block_baseflow_scales(layout, name, block, patches.len())?;
        for (patch, physics) in patch_physics.into_iter().enumerate() {
            let local_patch = patches.start + patch;
            let pfts = pft_ranges
                .as_ref()
                .map_or(0..0, |ranges| ranges[patch].clone());
            let pft_cells: &[Vec<(i32, i32)>] = pft_sets
                .as_ref()
                .map_or(&[], |sets| &sets.cells[pfts.clone()]);
            let pft_shared: &[f64] = pft_sets
                .as_ref()
                .map_or(&[], |sets| &sets.shared_fraction[pfts.clone()]);
            let spatial_patch = SpatialPatch {
                pfts,
                pixel: &topology.pixel,
                cells: &topology.cells[local_patch],
                shared_fraction: topology.shared_fraction[local_patch],
                pft_cells,
                pft_shared,
            };
            templates.push(
                assemble_patch(
                    document,
                    layout,
                    name,
                    files,
                    physics.clone(),
                    patch,
                    block,
                    true,
                    Some(spatial_patch),
                    cached_bgc_pft_constants.as_ref(),
                    Some(block_baseflow.as_ref().map_or(1.0, |values| values[patch])),
                )
                .with_context(|| format!("cannot assemble patch {patch} of block {block}"))?,
            );
            let worker_patch = block_global_base + patch;
            if let Some(template) = templates.last_mut() {
                template.worker_patch = worker_patch;
            }
        }
        let constant = colm_init::RestartFile::open_cached(&files.constant)?;
        coordinates.extend(
            constant
                .floats("patchlonr")?
                .iter()
                .copied()
                .zip(constant.floats("patchlatr")?.iter().copied()),
        );
        if constant.contains("patchmask") {
            patch_mask.extend(
                constant
                    .integers("patchmask")?
                    .iter()
                    .map(|&mask| mask != 0),
            );
        } else {
            patch_mask.extend(std::iter::repeat_n(true, patches.len()));
        }
        // 强迫降尺度的地形因子与 `elvmean`（`MOD_Vars_TimeInvariants` 写在常数重启里）。
        if let Some(settings) = config.downscaling {
            let first = templates.len() - patches.len();
            let patch_types = templates[first..]
                .iter()
                .map(|template| template.patch_type)
                .collect::<Vec<_>>();
            downscaling_patches.extend(colm_runtime::spatial::downscaling::read_block_patches(
                &constant,
                settings.simple,
                &patch_types,
                &patch_mask[first..],
            )?);
        }
    }
    drop(pft_cache);
    startup_mark("patch templates assembled");
    // LULCC 之后的段：`scale_baseflow` 用上一段按 SAT 配对搬过来的（upstream-bugs 第 43 条，vendor 已修），
    // 不再按新 patch 编号重读标定文件。
    if let Some(baseflow) = &segment.baseflow {
        ensure!(
            baseflow.len() == templates.len(),
            "the remapped scale_baseflow has {} values for {} patches",
            baseflow.len(),
            templates.len()
        );
        for (template, &scale) in templates.iter_mut().zip(baseflow) {
            template.baseflow_scale = scale;
        }
    }
    let baseflow: Vec<f64> = templates
        .iter()
        .map(|template| template.baseflow_scale)
        .collect();
    methane_wetland_fractions(&mut templates, &topology);
    methane_giems(document, &mut templates, || Ok(coordinates.clone()))?;
    // `land_material_init`：逐块读续跑里的材料事务（或按水量冷启动）。
    // `material_forcing_init`：网格主强迫给出总降水/总比湿的配置。
    let mut material_forcing_config = None;
    let mut cdr_solute_indices = None;
    let material_runtime = colm_runtime::material::MaterialRuntime::from_document_with_cdr(
        document,
        case.cdr.is_some(),
    )?
    .map(|(mut material, cdr_indices)| -> Result<_> {
        cdr_solute_indices = cdr_indices;
        let totals =
            colm_runtime::spatial::material_forcing::MainTotals::from_config(&config.forcing);
        material_forcing_config = Some(material.configure_forcing(Some(&totals))?);
        Ok(std::sync::Arc::new(material))
    })
    .transpose()?;
    let empty_land_material = material_runtime
        .as_ref()
        .filter(|material| !material.has_transport())
        .map(|material| material.aquifer_mixing_water_mm);
    let cdr_runtime = match (case.cdr, cdr_solute_indices) {
        (Some(loaded), Some(indices)) => Some(std::sync::Arc::new(
            colm_runtime::cdr::CdrRuntime::from_loaded(loaded, indices)?,
        )),
        _ => None,
    };
    let mut cdr_checkpoint_components: Vec<CdrCheckpointComponent> = Vec::new();
    if let Some(material) = material_runtime
        .as_ref()
        .filter(|material| material.has_transport())
    {
        let mut attached = Vec::with_capacity(templates.len());
        let mut rest = templates.into_iter();
        for ((_, patches), files) in topology.blocks.iter().zip(&block_files) {
            let block: Vec<_> = rest.by_ref().take(patches.len()).collect();
            let restart = colm_init::RestartFile::open(&files.time)?;
            let seed_cdr_aqueous =
                !colm_runtime::material::land_material_restart_loadable(&restart, &material.set);
            let mut block = attach_land_materials(material, block, &restart, patches.len())?;
            if let Some(cdr_runtime) = &cdr_runtime {
                let has_soil_patch = block.iter().any(|t| t.patch_type == 0);
                block = attach_land_cdr(
                    cdr_runtime,
                    block,
                    Some(&files.time),
                    seed_cdr_aqueous,
                    400.0e-6,
                )?;
                if has_soil_patch {
                    cdr_checkpoint_components.push(CdrCheckpointComponent {
                        path: files.time.clone(),
                        restored: !seed_cdr_aqueous,
                        checkpoint_id: colm_runtime::cdr_io::read_restart_checkpoint_id(
                            &files.time,
                        )?,
                        checkpoint_member: colm_runtime::cdr_io::read_restart_checkpoint_member(
                            &files.time,
                        )?,
                        hist_window_open: colm_runtime::cdr_io::read_restart_cdr_hist_window_open(
                            &files.time,
                        )?,
                        expected_member: colm_runtime::cdr_io::land_checkpoint_member(&files.time)?,
                    });
                }
            }
            attached.extend(block);
        }
        templates = attached;
    }
    let grid = GriddedForcing::open_grid(&config.forcing, config.start)?;
    // Rust 的河道 history 是 root 单文件 writer；PR 512 的 block 分片是 Fortran MPI
    // 路径。这里明确拒绝，避免用户以为设置了 block 就会得到分片文件。
    ensure!(
        !string_field(document, "DEF_HIST_mode")?
            .trim()
            .eq_ignore_ascii_case("block"),
        "DEF_HIST_mode='block' is a Fortran-engine river-history layout; the Rust engine writes one file per record (use DEF_HIST_mode='one' or the Fortran engine)"
    );
    let writes_history = config.history_frequency != colm_hist::schedule::HistoryFrequency::None;
    let mut mapping = if let Some(domain) = config.bilinear {
        AreaWeightedMapping::build_bilinear(
            &grid,
            &topology.pixel,
            &topology.cells,
            &topology.shared_fraction,
            &coordinates,
            domain,
        )?
    } else {
        AreaWeightedMapping::build(
            &grid,
            &topology.pixel,
            &topology.cells,
            &topology.shared_fraction,
        )?
    };
    let cells = mapping
        .parts
        .iter()
        .flatten()
        .map(|part| (part.ilon, part.ilat))
        .collect::<Vec<_>>();
    let mut forcing = GriddedForcing::new(
        config.forcing.clone(),
        grid.clone(),
        cells,
        config.timestep_seconds as i32,
    )?;
    // `DEF_forcing%has_missing_value`：映射去掉起始那条记录里缺测的格子（`set_missing_value`），
    // 足迹全是缺测格的 patch 的 `forcmask_pch` 为假：`CoLMDRIVER` 整步跳过它，汇流与各 history
    // `filter` 都与上它（见 `SpatialRuntime`、`HistorySession::push_masked`）。
    let forcing_mask = match forcing.missing_field(config.start)? {
        Some((missing, field, nlon)) => {
            mapping.set_missing_value(|ilon, ilat| field[ilat * nlon + ilon], missing)
        }
        None => vec![true; coordinates.len()],
    };
    let masked = forcing_mask.iter().filter(|&&active| !active).count();
    if masked > 0 {
        println!(
            "colm-rs: {masked} patch(es) lie entirely on missing forcing cells (forcmask_pch = .false.): {:?}",
            forcing_mask
                .iter()
                .enumerate()
                .filter(|(_, &active)| !active)
                .map(|(patch, _)| (patch, templates[patch].patch_type))
                .collect::<Vec<_>>()
        );
        // 已对齐：BGC（含 CROP）、火灾 `tsoi17` 广播（第 541、542 轮）、LULCC（第 539 轮）、漫滩回馈（第 540 轮）。
    }
    // 静态面积（`landarea` 等）的过滤也与上 `forcmask_pch`，所以 history 网格在掩膜之后建。
    let local_crop_classes = physics.bgc.is_some_and(|bgc| bgc.crop).then(|| {
        templates
            .iter()
            .map(|template| template.land_class)
            .collect::<Vec<_>>()
    });
    // `filter_irrig`：农田 patch 的首个 PFT 是灌溉型作物（`>= npcropmin` 且为偶数）。
    let local_irrigated = physics.irrigation.is_some().then(|| {
        templates
            .iter()
            .map(|template| {
                template.land_class == 12
                    && template
                        .pft
                        .as_ref()
                        .and_then(|pft| pft.initial.parameters.first())
                        .is_some_and(|first| {
                            first.class >= colm_core::bgc_driver::NPCROPMIN && first.class % 2 == 0
                        })
            })
            .collect::<Vec<_>>()
    });
    let mut history_grid: Option<colm_hist::history::HistoryGrid> =
        if writes_history && !vector_history && spmd.is_none() {
            let patch_types = templates
                .iter()
                .map(|template| template.patch_type)
                .collect::<Vec<_>>();
            Some(build_history_grid(
                &HistoryGridConfig::read(document)?,
                &grid,
                &topology,
                &patch_types,
                &patch_mask,
                &forcing_mask,
                local_crop_classes.as_deref(),
                local_irrigated.as_deref(),
            )?)
        } else {
            None
        };
    startup_mark("forcing mapping built");
    let cdr_patch_deg: Option<Vec<(f64, f64)>> = if cdr_runtime.is_some() && writes_history {
        let local_deg: Vec<f64> = coordinates
            .iter()
            .flat_map(|&(lon_r, lat_r)| [lon_r.to_degrees(), lat_r.to_degrees()])
            .collect();
        if let Some(exchange) = exchange.as_deref_mut() {
            let gathered = exchange.gather_bytes(&colm_spmd::encode_f64s(&local_deg))?;
            if exchange.is_root() {
                let raw = gathered.context("root did not receive CDR patch coordinates")?;
                let flat = colm_spmd::decode_f64s(&raw)?;
                Some(
                    flat.chunks_exact(2)
                        .map(|pair| (pair[0], pair[1]))
                        .collect(),
                )
            } else {
                None
            }
        } else {
            Some(
                local_deg
                    .chunks_exact(2)
                    .map(|pair| (pair[0], pair[1]))
                    .collect(),
            )
        }
    } else {
        None
    };
    let mut runtime = SpatialRuntime::new(
        config.clock()?,
        forcing,
        mapping,
        coordinates,
        config.co2_scenario,
        forcing_mask.clone(),
    )?;
    if spmd.is_some_and(|plan| !plan.is_root()) {
        runtime = runtime.with_quiet_progress();
    }
    if let Some(settings) = config.downscaling {
        runtime = runtime.with_downscaling(settings, downscaling_patches)?;
    }
    runtime.apply_mapped_heights(&mut templates)?;
    if let (Some(material), Some(forcing_config)) =
        (material_runtime.as_ref(), material_forcing_config)
    {
        if forcing_config.enabled() {
            let mut forcing = colm_runtime::spatial::material_forcing::GriddedMaterialForcing::new(
                forcing_config,
                &material.set,
                &material.physics,
                patch_count,
                string_field(document, "DEF_Forcing_Interp_Method")?,
                runtime.forcing_config(),
            )?;
            // `material_forcing_read_restart`：续跑读到材料事务时一并读回最近一次有效比值。
            let mut first = 0;
            for ((_, patches), files) in topology.blocks.iter().zip(&block_files) {
                let restart = colm_init::RestartFile::open(&files.time)?;
                let loadable =
                    colm_runtime::material::land_material_restart_loadable(&restart, &material.set);
                if let Some((precip, vapor, reliable)) = colm_runtime::material::read_forcing_cache(
                    &restart,
                    loadable,
                    forcing.config().vars.len(),
                    forcing.identity(),
                )? {
                    forcing.restore(first, &precip, &vapor, reliable.as_deref())?;
                }
                first += patches.len();
            }
            runtime = runtime.with_material_forcing(forcing);
        }
    }
    if segment.end == SegmentEnd::Lulcc {
        runtime = runtime.defer_lai_refresh_at(config.end);
    }
    // 多进程复制河网/全局 history 才需要全局 patch 元数据与全局 topology；河湖关且
    // history=none 的全球 V3 原来仍每 rank 读一遍 12 GB 全局 landdata、再 all-gather
    // 5.7M 的 patch_type/mask，启动白付 20–40 s。这里只在真正有消费者时做。
    let needs_global_metadata = catchment
        || logical_field(document, "DEF_USE_GridRiverLakeFlow")?
        || (writes_history && spmd.is_some());
    let (
        global_patch_types,
        global_patch_mask,
        global_forcing_mask,
        global_crop_classes,
        global_irrigated,
    ) = match exchange.as_deref_mut() {
        Some(exchange) if needs_global_metadata => {
            let local_types = templates
                .iter()
                .map(|template| f64::from(template.patch_type))
                .collect::<Vec<_>>();
            let types = exchange
                .all_gather_f64(&local_types)?
                .into_iter()
                .map(|value| value as i32)
                .collect::<Vec<_>>();
            let mask = exchange.all_gather_bools(&patch_mask)?;
            let forcing = exchange.all_gather_bools(&forcing_mask)?;
            let crop_classes = if let Some(local_crop) = local_crop_classes.as_deref() {
                let local_f64: Vec<f64> = local_crop.iter().map(|&c| c as f64).collect();
                Some(
                    exchange
                        .all_gather_f64(&local_f64)?
                        .into_iter()
                        .map(|v| v as usize)
                        .collect::<Vec<_>>(),
                )
            } else {
                None
            };
            let irrigated = if let Some(local_irr) = local_irrigated.as_deref() {
                Some(exchange.all_gather_bools(local_irr)?)
            } else {
                None
            };
            (
                Some(types),
                Some(mask),
                Some(forcing),
                crop_classes,
                irrigated,
            )
        }
        _ => (None, None, None, None, None),
    };
    // 多进程 history：root 用全局 topology + 全局 patch 元数据建一份全局网格；worker 不建。
    let global_topology = match spmd {
        Some(_) if needs_global_metadata => Some(SpatialTopology::read(&landdata, year_i32)?),
        _ => None,
    };
    if writes_history && !vector_history && spmd.is_some_and(|plan| plan.is_root()) {
        if let (Some(types), Some(mask), Some(forcing), Some(topology_global)) = (
            global_patch_types.as_ref(),
            global_patch_mask.as_ref(),
            global_forcing_mask.as_ref(),
            global_topology.as_ref(),
        ) {
            history_grid = Some(build_history_grid(
                &HistoryGridConfig::read(document)?,
                &grid,
                topology_global,
                types,
                mask,
                forcing,
                global_crop_classes.as_deref(),
                global_irrigated.as_deref(),
            )?);
        }
    }
    let (mut history_grid, river_writer, history_vector, mut runtime) = if catchment {
        let history_grid = history_grid.take().map(std::sync::Arc::new);
        let landdata = out.join("landdata");
        let mesh = PathBuf::from(string_field(document, "DEF_CatchmentMesh_data")?);
        let neighbours = PathBuf::from(string_field(document, "DEF_ElementNeighbour_file")?);
        let runtime_dir = PathBuf::from(string_field(document, "DEF_dir_runtime")?);
        let basin_restart = colm_runtime::catchment::runtime::basin_restart_path(
            &segment.input,
            name,
            &start_label,
            year,
        );
        let catchment = colm_runtime::catchment::runtime::CatchmentRuntime::load(
            &colm_runtime::catchment::runtime::CatchmentSetup {
                landdata: &landdata,
                land_cover_year: i32::try_from(year)?,
                catchment_mesh: &mesh,
                neighbour_file: &neighbours,
                runtime_dir: &runtime_dir,
                estimated_river_depth: logical_field(document, "DEF_USE_EstimatedRiverDepth")?,
                block_names: topology
                    .blocks
                    .iter()
                    .map(|(block, _)| block.clone())
                    .collect(),
                constant_restarts: block_files.iter().map(|f| f.constant.clone()).collect(),
                time_restarts: block_files.iter().map(|f| f.time.clone()).collect(),
                basin_restart: &basin_restart,
                time_step_seconds: config.timestep_seconds,
                reservoir_method: integer_field(document, "DEF_Reservoir_Method")?,
            },
            &templates,
        )?;
        // `lateral_flow_init` 末尾 `write_catch_parameters`。
        catchment.write_parameters(
            &out.join("catch_parameters.nc"),
            &block_files
                .iter()
                .map(|f| f.constant.clone())
                .collect::<Vec<_>>(),
            u8::try_from(integer_field(document, "DEF_REST_CompressLevel")?)
                .context("DEF_REST_CompressLevel must fit 0..=9")?,
        )?;
        let runtime = runtime.with_catchment(catchment)?;
        (history_grid, None, None, runtime)
    } else if !logical_field(document, "DEF_USE_GridRiverLakeFlow")? {
        // 河湖汇流关闭：不建河网、不汇流，history 里也没有河道量与上游掩码。
        let history_grid = history_grid.take().map(std::sync::Arc::new);
        let history_vector = if vector_history && writes_history {
            let groups = ElementGroups::from_topology(&topology)?;
            let mut elements = groups
                .ranges
                .iter()
                .map(|range| (topology.element[range.start], range.clone()))
                .collect::<Vec<_>>();
            elements.sort_by_key(|(id, _)| *id);
            let vector = colm_hist::history::HistoryVector {
                elmindex: elements.iter().map(|(id, _)| *id).collect(),
                elements: elements.into_iter().map(|(_, range)| range).collect(),
                subfrc: groups.fractions.clone(),
                compress_level: colm_runtime::spatial::history::hist_compress_level(document)?,
            };
            Some((std::sync::Arc::new(vector), Vec::new()))
        } else {
            None
        };
        (history_grid, None, history_vector, runtime)
    } else {
        let mut runtime = runtime;
        // 多进程时每个 rank 持有一份全局河网与全局 runoff filter，同步跑同一个 step。
        let river_topology = global_topology.as_ref().unwrap_or(&topology);
        let network = colm_runtime::river::network::RiverNetwork::read_for_routing(
            &unit_catchment_file(document, out, year_i32)?,
            integer_field(document, "DEF_Reservoir_Method")? > 0,
        )?;
        let routing = colm_runtime::river::network::RunoffRouting::build(&network, river_topology)?;
        // `filter_rnof`/`filter_basic`：`patchtype < 99 .and. patchmask .and. forcmask_pch`。
        let runoff_filter = match (
            &global_patch_types,
            &global_patch_mask,
            &global_forcing_mask,
        ) {
            (Some(types), Some(mask), Some(forcing)) => types
                .iter()
                .zip(mask)
                .zip(forcing)
                .map(|((&patch_type, &mask), &active)| patch_type < 99 && mask && active)
                .collect::<Vec<_>>(),
            _ => templates
                .iter()
                .zip(&patch_mask)
                .zip(&forcing_mask)
                .map(|((template, &mask), &active)| template.patch_type < 99 && mask && active)
                .collect::<Vec<_>>(),
        };
        // 网格 history 多一个静态场与 6 个河道量（`MOD_Hist.F90:4749-4790`）。
        let history_grid = history_grid.take().map(|mut grid| {
            grid.statics.push((
                "mask_complete_upstream_regird".to_owned(),
                "Mask of grids with all upstream located in simulation region".to_owned(),
                "100%".to_owned(),
                colm_runtime::river::history::RiverHistoryWriter::upstream_mask_static(
                    &network,
                    &routing,
                    &grid,
                    &runoff_filter,
                ),
            ));
            std::sync::Arc::new(grid)
        });
        let domain = (
            real_field(document, "DEF_domain%edgew")?,
            real_field(document, "DEF_domain%edgee")?,
            real_field(document, "DEF_domain%edges")?,
            real_field(document, "DEF_domain%edgen")?,
        );
        // 上游只在 `FLAT_SPMD` 构建下把 unitcat 旁车截到 `DEF_domain`，grouped 构建写全球；
        // Rust 单进程默认对齐 flat 行为。跨引擎对拍 grouped Fortran 时用
        // `COLM_UNITCAT_HISTORY_WINDOW=global` 打开全球窗口（只影响 unitcat 旁车）。
        let unitcat_global = std::env::var("COLM_UNITCAT_HISTORY_WINDOW")
            .map(|value| value.eq_ignore_ascii_case("global"))
            .unwrap_or(false);
        let river_writer = if vector_history && writes_history {
            Some(
                colm_runtime::river::history::RiverHistoryWriter::new(
                    &network,
                    &routing,
                    None,
                    &runoff_filter,
                    out.join("history"),
                    name,
                )?
                .with_global_unitcat_window(unitcat_global)
                .with_domain(domain),
            )
        } else {
            history_grid
                .as_ref()
                .map(|grid| {
                    colm_runtime::river::history::RiverHistoryWriter::new(
                        &network,
                        &routing,
                        Some(std::sync::Arc::clone(grid)),
                        &runoff_filter,
                        out.join("history"),
                        name,
                    )
                    .map(|writer| {
                        writer
                            .with_global_unitcat_window(unitcat_global)
                            .with_domain(domain)
                    })
                })
                .transpose()?
        };
        // 向量 history（`HistForm = 'Vector'`）：单元按 `elmindex` 递增（`eindex_glb`），每个单元的 patch
        // 区间与 `subfrc` 来自拓扑；河道的静态掩码按 `filter_ucat` 聚合到单元。
        let history_vector = if vector_history && writes_history {
            let groups = ElementGroups::from_topology(&topology)?;
            let mut elements = groups
                .ranges
                .iter()
                .map(|range| (topology.element[range.start], range.clone()))
                .collect::<Vec<_>>();
            elements.sort_by_key(|(id, _)| *id);
            let vector = colm_hist::history::HistoryVector {
                elmindex: elements.iter().map(|(id, _)| *id).collect(),
                elements: elements.into_iter().map(|(_, range)| range).collect(),
                subfrc: groups.fractions.clone(),
                compress_level: colm_runtime::spatial::history::hist_compress_level(document)?,
            };
            let (mask, filter) =
                colm_runtime::river::history::RiverHistoryWriter::upstream_mask_patches(
                    &network,
                    &routing,
                    &runoff_filter,
                );
            let statics = vec![(
                "mask_complete_upstream_regird".to_owned(),
                "Mask of grids with all upstream located in simulation region".to_owned(),
                "100%".to_owned(),
                vector.aggregate(|p| mask[p], |p| filter[p], false),
            )];
            Some((std::sync::Arc::new(vector), statics))
        } else {
            None
        };
        let reservoir = if integer_field(document, "DEF_Reservoir_Method")? > 0 {
            Some(
                colm_runtime::river::reservoir::Reservoir::read_with_regional(
                    &colm_init::gridriver::reservoir_parameter_file(
                        Some(&string_field(document, "DEF_ReservoirPara_file")?),
                        Path::new(&string_field(document, "DEF_UnitCatchment_file")?),
                    ),
                    &network,
                    integer_field(document, "DEF_Reservoir_Method")?,
                    regional_catchment(document, out)?.as_deref(),
                )?,
            )
        } else {
            None
        };
        let levee = if logical_field(document, "DEF_USE_LEVEE")? {
            // 水库表里的单元流域（`lake_type == 2`）上游强制无堤。
            let reservoir_cells = reservoir.as_ref().map_or_else(
                || vec![false; network.len()],
                |r| r.of_catchment.iter().map(Option::is_some).collect(),
            );
            Some(colm_runtime::river::levee::Levee::read(
                &unit_catchment_file(document, out, year_i32)?,
                &network,
                &reservoir_cells,
            )?)
        } else {
            None
        };
        let bifurcation = if logical_field(document, "DEF_USE_BIFURCATION")? {
            Some(colm_runtime::river::bifurcation::Bifurcation::read(
                &unit_catchment_file(document, out, year_i32)?,
                &network,
            )?)
        } else {
            None
        };
        let river_start = river_restart_path(&segment.input, name, &start_label, year);
        let mut river_writer = river_writer;
        if let (Some(writer), Some(reservoir)) = (river_writer.as_mut(), reservoir.as_ref()) {
            writer.reservoir_ids = Some(reservoir.grand_id.clone());
        }
        // unitcat 文件的压缩：逐时间量用 `DEF_HIST_CompressLevel`，静态掩码用 `DEF_REST_CompressLevel`。
        if let Some(writer) = river_writer.as_mut() {
            writer.hist_compress_level =
                colm_runtime::spatial::history::hist_compress_level(document)?;
            writer.rest_compress_level =
                u8::try_from(integer_field(document, "DEF_REST_CompressLevel")?)
                    .context("DEF_REST_CompressLevel must fit 0..=9")?;
        }
        let _river_read_guard = river_start
            .parent()
            .filter(|&p| p != start_restart_dir.as_path())
            .map(prepare_restart_dir_for_read)
            .transpose()?;
        let river_state = colm_runtime::river::restart::read_river_state(
            &river_start,
            &network,
            reservoir.as_ref(),
        )?;
        // `restore_river_history_acc_restart`：陆面旁车的 `hacc_river`（旧 Rust 是
        // `history_river_required`）为 1 时读回河道累加。
        let river_history = {
            let sidecar = history_sidecar_path(&block_files[0].time)?;
            let required = colm_runtime::history_sidecar::sidecar_river_required(
                &sidecar,
                config.history_frequency,
                config.start,
                config.timestep_seconds,
            )?;
            if required {
                let river_file = segment
                    .input
                    .join(&start_label)
                    .join(format!("{name}_restart_hist_{start_label}.nc.river"));
                ensure!(
                    river_file.is_file(),
                    "{} marks an open river-history window, but {} is missing",
                    sidecar.display(),
                    river_file.display()
                );
                Some(colm_runtime::river::restart::read_river_history(
                    &river_file,
                    network.len(),
                    levee.is_some(),
                    bifurcation.as_ref().map(|bif| (bif.paths(), bif.levels)),
                    reservoir.as_ref().map(|r| r.len()),
                )?)
            } else {
                None
            }
        };
        let mut river = colm_runtime::river::RiverModel::new(
            network,
            routing,
            river_state,
            real_field(document, "DEF_GRIDBASED_ROUTING_MAX_DT")?,
            levee,
            bifurcation,
            reservoir,
        )?;
        if let Some(history) = river_history {
            river.history = history;
        }
        river.momentum_dt_limit =
            logical_field(document, "DEF_GRIDBASED_ROUTING_MOMENTUM_DT_LIMIT")?;
        river.storage_dt_limit = logical_field(document, "DEF_GRIDBASED_ROUTING_STORAGE_DT_LIMIT")?;
        // `river_lake_material_init` + `read_material_restart`/`material_init_from_water`
        // （`grid_riverlake_flow_init`）：有输运材料时河道材料与陆面一起开。
        if let Some(material) = material_runtime
            .as_ref()
            .filter(|material| material.has_transport())
        {
            let mut materials = colm_runtime::river::material::RiverMaterials::new(
                material.set.clone(),
                river.network.len(),
            );
            let loaded = colm_runtime::river::restart::read_river_materials(
                &river_start,
                &river.network,
                river.levee.as_ref(),
                &mut materials,
                Some(&river.history),
            )?;
            if !loaded {
                // `is_built_resv_init`：起始年份下已建成的水库。
                let built = (0..river.network.len())
                    .map(|i| {
                        river.reservoir.as_ref().is_some_and(|reservoir| {
                            reservoir.of_catchment[i]
                                .is_some_and(|r| reservoir.is_built(r, config.start.year))
                        })
                    })
                    .collect::<Vec<_>>();
                materials.cold_start(
                    &river.network,
                    river.levee.as_ref(),
                    &river.state,
                    river.reservoir.as_ref(),
                    &built,
                );
            }
            river = river.with_materials(materials)?;
            if let Some(cdr_runtime) = cdr_runtime.as_ref() {
                if cdr_runtime.config.river.enabled {
                    ensure!(
                        cdr_runtime.config.river.background_mode
                            != colm_core::cdr::RiverBackgroundMode::PerturbationPlusBackground,
                        "erw.river.background_mode = 'perturbation_plus_background' is incompatible with online coupled land-river transport; use 'full_solute' with a paired Control run"
                    );
                    river = river
                        .with_cdr(cdr_runtime.config.river.clone(), cdr_runtime.solute_indices)?;
                    if let Some(bg_path) = cdr_runtime.river_background_file.as_deref() {
                        river = river.with_cdr_background(bg_path, !loaded)?;
                    }
                    let cdr_river_sidecar =
                        colm_runtime::cdr_io::cdr_river_restart_sidecar_path(&river_start)?;
                    let main_river_id =
                        colm_runtime::cdr_io::read_restart_checkpoint_id(&river_start)?;
                    let main_river_member =
                        colm_runtime::cdr_io::read_restart_checkpoint_member(&river_start)?;
                    let expected_river_member =
                        colm_runtime::cdr_io::river_checkpoint_member(&river_start)?;
                    if !loaded {
                        ensure!(
                            !cdr_river_sidecar.is_file()
                                && main_river_id.is_none()
                                && main_river_member.is_none(),
                            "river restart {} did not restore CDR river material tracers, refusing to mix cold-started river solutes with existing river CDR checkpoint/sidecar {}",
                            river_start.display(),
                            cdr_river_sidecar.display()
                        );
                    } else {
                        ensure!(
                            cdr_river_sidecar.is_file(),
                            "river restart {} already contains CDR material tracers, but required CDR river sidecar {} is missing",
                            river_start.display(),
                            cdr_river_sidecar.display()
                        );
                        let expected_id = main_river_id.with_context(|| {
                            format!(
                                "river restart {} is missing required cdr_checkpoint_id attribute to verify CDR river sidecar {}",
                                river_start.display(),
                                cdr_river_sidecar.display()
                            )
                        })?;
                        let main_member = main_river_member.as_deref().with_context(|| {
                            format!(
                                "river restart {} is missing required cdr_checkpoint_member attribute to verify CDR river sidecar {}",
                                river_start.display(),
                                cdr_river_sidecar.display()
                            )
                        })?;
                        ensure!(
                            main_member == expected_river_member,
                            "checkpoint member mismatch for river restart {}: expected {expected_river_member}, found {main_member}",
                            river_start.display()
                        );
                        let loaded_cdr =
                            colm_runtime::cdr_io::read_cdr_restart(&cdr_river_sidecar)?;
                        let sidecar_id = loaded_cdr.checkpoint_id.as_deref().with_context(|| {
                            format!(
                                "CDR river sidecar {} is missing required cdr_checkpoint_id attribute",
                                cdr_river_sidecar.display()
                            )
                        })?;
                        ensure!(
                            expected_id == sidecar_id,
                            "checkpoint ID mismatch between river restart {} ({expected_id}) and CDR river sidecar {} ({sidecar_id}); refusing to mix states from different checkpoints",
                            river_start.display(),
                            cdr_river_sidecar.display()
                        );
                        let sidecar_member =
                            loaded_cdr.checkpoint_member.as_deref().with_context(|| {
                                format!(
                                    "CDR river sidecar {} is missing required cdr_checkpoint_member attribute",
                                    cdr_river_sidecar.display()
                                )
                            })?;
                        ensure!(
                            sidecar_member == expected_river_member && sidecar_member == main_member,
                            "checkpoint member mismatch between river restart {} ({main_member}) and CDR river sidecar {} ({sidecar_member}); refusing swapped member state",
                            river_start.display(),
                            cdr_river_sidecar.display()
                        );
                        let (Some(riv_data), Some(cdr_state)) =
                            (loaded_cdr.river, river.cdr.as_mut())
                        else {
                            bail!(
                                "CDR river sidecar {} has no river CDR state even though river restart {} carries CDR material tracers",
                                cdr_river_sidecar.display(),
                                river_start.display()
                            );
                        };
                        ensure!(
                            riv_data.state.river_caco3_bed_mol.len() == river.network.len(),
                            "river CDR sidecar {} has {} cells, expected {}",
                            cdr_river_sidecar.display(),
                            riv_data.state.river_caco3_bed_mol.len(),
                            river.network.len()
                        );
                        cdr_state.state = riv_data.state;
                        cdr_state.air_temp_k = riv_data.air_temp_k;
                        cdr_state.atm_pco2_atm = riv_data.atm_pco2_atm;
                    }
                    cdr_checkpoint_components.push(CdrCheckpointComponent {
                        path: river_start.clone(),
                        restored: loaded,
                        checkpoint_id: colm_runtime::cdr_io::read_restart_checkpoint_id(
                            &river_start,
                        )?,
                        checkpoint_member: colm_runtime::cdr_io::read_restart_checkpoint_member(
                            &river_start,
                        )?,
                        hist_window_open: colm_runtime::cdr_io::read_restart_cdr_hist_window_open(
                            &river_start,
                        )?,
                        expected_member: colm_runtime::cdr_io::river_checkpoint_member(
                            &river_start,
                        )?,
                    });
                }
            }
        }
        // `grid_riverlake_flow_init`：回馈打开时立刻按读回的状态发布一次（Rust 不在 spinup 里汇流）。
        // 上游在河湖材料初始化之后才分配回馈、发布，所以排在材料后面。
        if logical_field(document, "DEF_GridRiverLake_FloodFeedback")? {
            let infiltration_max_mm_day = match document.get("DEF_GridRiverLake_FloodInfiltMax") {
                Some(Value::Real { text }) => text
                    .trim()
                    .trim_end_matches("_r8")
                    .replace(['d', 'D'], "e")
                    .parse::<f64>()
                    .with_context(|| format!("DEF_GridRiverLake_FloodInfiltMax = {text}"))?,
                Some(Value::Int(value)) => *value as f64,
                Some(other) => bail!("DEF_GridRiverLake_FloodInfiltMax must be real, got {other}"),
                // `MOD_Namelist.F90` 的缺省 `5._r8`（mm/day）。
                None => 5.0,
            };
            // `grid_riverlake_flow_init(s_year, …)`：本次运行的起始年份。
            river = river.with_flood_feedback(infiltration_max_mm_day, config.start.year)?;
        }
        river.empty_material_transaction = material_runtime.is_some();
        // CH4 provider 注册了 `publish_flood`/`publish_levee_flood`：每次汇流末把淹没比例推到 patch。
        if material_runtime.as_ref().is_some_and(|material| {
            material
                .set
                .materials
                .iter()
                .any(colm_runtime::methane::is_methane_material)
        }) {
            river = river.with_methane_flood();
        }
        // `grid_sediment_init` + `read_sediment_restart`：`SEDIMENT` provider 材料（河道泥沙）。
        if let Some(set) = material_runtime.as_ref().map(|material| &material.set) {
            if let Some(index) = set
                .materials
                .iter()
                .position(colm_runtime::river::sediment::is_sediment_material)
            {
                let files = colm_runtime::material::param_files_from_document(document)?;
                let param = colm_core::material::descriptor::param_file_for_index(
                    &files,
                    &set.materials,
                    index,
                )?
                .context(
                    "Cannot find sediment parameter file for SEDIMENT in \
                             DEF_SEDIMENT_PARAM_FILE",
                )?;
                let sediment = colm_runtime::river::sediment::Sediment::init(
                    &river.network,
                    &unit_catchment_file(document, out, year_i32)?,
                    &param,
                )?;
                river = river.with_sediment(sediment)?;
                let network = &river.network;
                if let Some(sediment) = river.sediment.as_mut() {
                    sediment.read_restart(&river_start, network)?;
                }
            }
        }
        let global_patches = runoff_filter.len();
        runtime = if spmd.is_some() {
            runtime.with_river_for_spmd(river, runoff_filter, global_patches)?
        } else {
            runtime.with_river(river, runoff_filter)?
        };
        (history_grid, river_writer, history_vector, runtime)
    };
    let rest_compression = u8::try_from(integer_field(document, "DEF_REST_CompressLevel")?)
        .context("DEF_REST_CompressLevel must fit 0..=9")?;
    let para_opt = out.join("restart/ParaOpt");
    ensure_dir_nfs_safe(&para_opt)
        .with_context(|| format!("cannot create {}", para_opt.display()))?;
    if logical_field(document, "DEF_Optimize_Baseflow")? {
        // 上游的 `ParaOpt/<case>_baseflow.nc` 是分块的向量文件；单块时与单点同形，多块还没接。
        ensure!(
            topology.blocks.len() == 1,
            "DEF_Optimize_Baseflow is ported for single-block spatial domains only"
        );
        let patches = templates
            .iter()
            .map(|template| BaseflowPatchInit {
                scale: template.baseflow_scale,
                water_table_depth_m: template.snow_state().soil_water.water_table_depth_m,
                patch_type: template.patch_type,
            })
            .collect::<Vec<_>>();
        // LULCC 之后的段：接着上一段的优化器（状态按 SAT 配对搬到新布局，迭代计数延续）。
        let optimizer = match &segment.optimizer {
            Some((previous, pairing)) => previous.carried_over(pairing, &patches)?,
            // 只支持单块（见上），文件名带该块的后缀（原来写死成单点的 `w180_s90`）。
            None => BaseflowOptimizer::new(&patches, para_opt, name, &topology.blocks[0].0),
        };
        runtime = runtime.with_baseflow_optimizer(optimizer);
    }
    // 网格 history（`HistForm = 'Gridded'`）：会话与单点同一套，写文件时聚合到 `ghist`。
    // 区间跨过重启时的续跑旁车要带河道累加器，还没移植：`write_sidecar` 在那时拒绝。
    let mat_hist_dt = material_transport_enabled(document)?
        .then(|| real_field(document, "DEF_simulation_time%timestep"))
        .transpose()?;
    let active_material_hist = material_runtime.as_ref().filter(|t| {
        t.has_transport()
            || t.set
                .materials
                .iter()
                .any(colm_runtime::methane::is_methane_material)
    });
    let global_methane_core = if let Some(exchange) = exchange.as_deref_mut() {
        let local_mc = methane_core_history(&templates);
        exchange
            .all_gather_bytes(&[u8::from(local_mc)])?
            .iter()
            .any(|&b| b != 0)
    } else {
        methane_core_history(&templates)
    };
    let mut history_writer: Option<SpatialHistory> = None;
    let mut history = if spmd.is_some() {
        if writes_history {
            let mut local_session = colm_runtime::open_history_session(
                config.history_window(),
                colm_runtime::history::point_dimensions(),
                colm_hist::history::HistorySite {
                    latitude_degrees: 0.0,
                    longitude_degrees: 0.0,
                },
                out.join("history"),
                name,
            )?
            .with_patches(patch_count)?
            .with_external_writer();
            if let Some(material) = active_material_hist {
                local_session = local_session.with_material_variables(
                    material.set.clone(),
                    templates
                        .iter()
                        .map(|template| template.patch_type)
                        .collect(),
                    global_methane_core,
                );
            }
            if let Some(plan) = spmd.filter(|plan| plan.is_root()) {
                ensure!(
                    !vector_history,
                    "multi-process vector history is not wired yet"
                );
                let grid = history_grid
                    .take()
                    .context("the root has history enabled but no global history grid")?;
                let global_patches = plan.inventory().total_patches();
                let mut session = colm_runtime::open_history_session(
                    config.history_window(),
                    colm_runtime::history::point_dimensions(),
                    colm_hist::history::HistorySite {
                        latitude_degrees: 0.0,
                        longitude_degrees: 0.0,
                    },
                    out.join("history"),
                    name,
                )?
                .with_patches(global_patches)?
                .with_grid(grid)
                .with_gridded(if river_writer.is_none() {
                    &[]
                } else {
                    &colm_runtime::river::history::GRIDDED_RIVER_VARIABLES
                })
                .with_streaming_if(material_runtime.is_none())
                .with_material_history(mat_hist_dt)?;
                if let Some(material) = active_material_hist {
                    session = session.with_material_variables(
                        material.set.clone(),
                        global_patch_types
                            .clone()
                            .context("SPMD material history requires global patch types")?,
                        global_methane_core,
                    );
                }
                if let Some(forcing) = &global_forcing_mask {
                    if forcing.iter().any(|active| !active) {
                        session.set_forcing_mask(Some(forcing.clone()));
                    }
                }
                history_writer = Some(SpatialHistory {
                    session,
                    river: river_writer,
                    elements: ElementGroups::from_topology(&topology)?,
                    files: Vec::new(),
                    basin: None,
                });
            }
            Some(SpatialHistory {
                session: local_session,
                river: None,
                elements: ElementGroups::from_topology(&topology)?,
                files: Vec::new(),
                basin: None,
            })
        } else {
            None
        }
    } else {
        match history_grid {
            Some(grid) => Some(SpatialHistory {
                session: colm_runtime::open_history_session(
                    config.history_window(),
                    colm_runtime::history::point_dimensions(),
                    colm_hist::history::HistorySite {
                        latitude_degrees: 0.0,
                        longitude_degrees: 0.0,
                    },
                    out.join("history"),
                    name,
                )?
                .with_patches(patch_count)?
                .with_grid(grid)
                .with_gridded(if catchment || river_writer.is_none() {
                    &[]
                } else {
                    &colm_runtime::river::history::GRIDDED_RIVER_VARIABLES
                })
                .with_streaming_if(material_runtime.is_none())
                .with_material_history(
                    material_transport_enabled(document)?
                        .then(|| real_field(document, "DEF_simulation_time%timestep"))
                        .transpose()?,
                )
                .map(|session| {
                    // 有输运材料或 CH4 provider 时写变量（`mt_hist_out` 与
                    // `methane_reactive_history`），否则只有文件骨架。
                    match material_runtime.as_ref().filter(|t| {
                        t.has_transport()
                            || t.set
                                .materials
                                .iter()
                                .any(colm_runtime::methane::is_methane_material)
                    }) {
                        Some(material) => session.with_material_variables(
                            material.set.clone(),
                            templates
                                .iter()
                                .map(|template| template.patch_type)
                                .collect(),
                            methane_core_history(&templates),
                        ),
                        None => session,
                    }
                })?,
                river: river_writer,
                elements: ElementGroups::from_topology(&topology)?,
                files: Vec::new(),
                basin: catchment
                    .then(|| -> Result<_> {
                        Ok(colm_runtime::spatial::history::BasinHistoryTarget {
                            directory: out.join("history"),
                            stem: name.to_owned(),
                            compress_level: colm_runtime::spatial::history::hist_compress_level(
                                document,
                            )?,
                        })
                    })
                    .transpose()?,
            }),
            None => match history_vector {
                Some((vector, statics)) => Some(SpatialHistory {
                    session: colm_runtime::open_history_session(
                        config.history_window(),
                        colm_runtime::history::point_dimensions(),
                        colm_hist::history::HistorySite {
                            latitude_degrees: 0.0,
                            longitude_degrees: 0.0,
                        },
                        out.join("history"),
                        name,
                    )?
                    .with_patches(patch_count)?
                    .with_vector(
                        vector,
                        if river_writer.is_some() {
                            &colm_runtime::river::history::VECTOR_RIVER_VARIABLES
                        } else {
                            &[]
                        },
                        statics,
                    )
                    .map(|session| {
                        // 向量写出（没有窗口变量，所以不调 `with_material_history`）：开了材料就写材料文件（`MOD_Material_Hist` 的 `Vector` 支），
                        // 没有输运材料也没有 CH4 时只有维与坐标。
                        match material_runtime.as_ref() {
                            Some(material) => session.with_material_variables(
                                material.set.clone(),
                                templates
                                    .iter()
                                    .map(|template| template.patch_type)
                                    .collect(),
                                methane_core_history(&templates),
                            ),
                            None => session,
                        }
                    })?,
                    river: river_writer,
                    elements: ElementGroups::from_topology(&topology)?,
                    files: Vec::new(),
                    basin: None,
                }),
                None => None,
            },
        }
    };

    if let Some(history) = history.as_mut() {
        history
            .session
            .set_forcing_mask((masked > 0).then(|| forcing_mask.clone()));
    }
    let periodic = topology
        .blocks
        .iter()
        .map(|(block, _)| PeriodicRestarts {
            directory: out.join("restart"),
            name: name.to_owned(),
            land_cover_year: year,
            block: block.clone(),
        })
        .collect::<Vec<_>>();
    let end_time = normalized_day_end(config.end);
    // 每份续跑文件旁都写历史累加器旁车（`write_history_acc_restart`），空间构建是 schema 2。
    let history_restart = HistoryRestart {
        config: colm_runtime::history_sidecar::SidecarConfig {
            frequency: config.history_frequency,
            urban_run: logical_field(document, "DEF_URBAN_RUN")?,
            urban_patches: templates
                .iter()
                .filter(|template| template.urban.is_some())
                .count(),
            pft_or_pc: logical_field(document, "DEF_USE_PFT")?
                || logical_field(document, "DEF_USE_PC")?,
            // BGC 的累加量（`a_leafc` … `a_*Cap`）也进旁车（第 541 轮）。
            bgc: physics.bgc.is_some(),
            crop: physics.bgc.is_some_and(|switches| switches.crop),
            river_lake_flow: !catchment,
        },
        time_step_seconds: config.timestep_seconds,
        window: history
            .as_ref()
            .map(|history| history.session.window_handle()),
        material_raw: history
            .as_ref()
            .map(|history| history.session.material_raw_handle()),
        urban: templates
            .iter()
            .map(|template| template.urban.is_some())
            .collect(),
    };
    // `read_history_acc_restart`：续跑重启带着未写完的历史区间时接着累加（每块一份旁车，按块拼接）。
    // 重启点上的完整窗口读回即丢弃（`restored = false`），那一块从头开窗；材料历史跟同一判决。
    let mut restored = Vec::with_capacity(patch_count);
    let mut open_window = false;
    let mut window_restored = false;
    for ((_, patches), files) in topology.blocks.iter().zip(&block_files) {
        let sidecar = colm_runtime::history_sidecar::read_sidecar(
            &files.time,
            &history_sidecar_path(&files.time)?,
            &history_restart.config,
            &history_restart.urban[patches.clone()],
            config.start,
            config.timestep_seconds,
        )?;
        let block_restored = sidecar.as_ref().is_some_and(|read| read.restored);
        window_restored |= block_restored;
        match sidecar {
            Some(read) if block_restored => {
                ensure!(
                    read.windows.len() == patches.len(),
                    "the history sidecar of {} holds {} patches for a block of {}",
                    files.time.display(),
                    read.windows.len(),
                    patches.len()
                );
                // 材料部分与主机在同一判决下：完整窗口不读回，否则会续接一个已关闭的窗口。
                restore_sidecar_materials(
                    &mut templates[patches.clone()],
                    &history_sidecar_path(&files.time)?,
                    patches.len(),
                    |position, _| position,
                )?;
                open_window = true;
                restored.extend(read.windows);
            }
            _ => restored.extend(std::iter::repeat_n(
                colm_runtime::history_sidecar::HistoryWindow::default(),
                patches.len(),
            )),
        }
    }
    if open_window {
        history
            .as_mut()
            .context("the restart carries an open history window, but this run writes no history")?
            .session
            .restore(restored)?;
    }
    // `CoLM.F90:452-462`：主机判决为假时，河道与泥沙的材料历史行也要清零重开 —— 它们的
    // 累加器在各自 `read_restart` 里已经读回，完整窗口的那一份必须丢掉，否则分段跑的第一个
    // 窗口会把上一个窗口再算一遍。河道水量旁车读回了（`acctime` 有值）也算"恢复了"，
    // 上游 `hist_acc_window_restored` 在 `river_sums` 读回后置真。
    let river_window_restored = runtime
        .river()
        .is_some_and(|river| river.history.acctime.iter().any(|&value| value > 0.0));
    let any_window_restored = if let Some(exchange) = exchange.as_deref_mut() {
        exchange
            .all_gather_bytes(&[u8::from(window_restored)])?
            .iter()
            .any(|&b| b != 0)
    } else {
        window_restored
    };
    if !(any_window_restored || river_window_restored) {
        if let Some(river) = runtime.river_mut() {
            if let Some(materials) = river.materials.as_mut() {
                materials.drop_hist_window();
            }
            if let Some(sediment) = river.sediment.as_mut() {
                sediment.drop_hist_window();
            }
        }
    }
    let mut states: Vec<StandardLctSnowSoilState> = templates
        .iter_mut()
        .map(StandardLctRestartTemplate::take_snow_state)
        .collect();
    let mut last: Option<Vec<RestartSnapshot>> = None;
    // 复制河网时各 rank 的河道状态相同，但河道重启是一份全局文件：只让 root 写，避免并发写同一路径。
    let write_river_restart = spmd.is_none_or(|plan| plan.is_root());
    // 每步都给 5.7M patch 建两份 Vec 快照（smp/hk，各 715k 个 heap 分配）是 0.1° 全球
    // 跑不快的主因之一：普通步完全用不到快照，只有到期/最后一步要落盘。这里每步只维护
    // 四个“会保持上一步值”的诊断量（`rst`/`rss`/`gs0sun`/`gs0sha`），到期时才建完整快照。
    let mut diagnostics_carry = vec![DiagnosticsCarry::default(); states.len()];
    colm_init::RestartFile::clear_cache();
    startup_mark("runtime assembled");
    // 诊断/对照时可以强制回旧路径（每步完整输出），用于比较 carry 优化前后的字节。
    let force_patch_outputs =
        std::env::var_os("COLM_PATCH_OUTPUTS_REQUIRED").is_some_and(|value| value != "0");
    let patch_outputs_required = force_patch_outputs
        || writes_history
        || runtime.river().is_some()
        || logical_field(document, "DEF_Optimize_Baseflow")?;
    runtime = runtime.with_patch_outputs_required(patch_outputs_required);
    let _ = validate_cdr_checkpoint_set(&cdr_checkpoint_components, None)?;
    let spmd_cdr_agreement = if let Some(exchange) = exchange.as_deref_mut() {
        if cdr_runtime.is_some() {
            Some(sync_validate_cdr_checkpoint_spmd(
                &cdr_checkpoint_components,
                exchange,
            )?)
        } else {
            None
        }
    } else {
        None
    };

    let mut spatial_cdr_history: Option<colm_runtime::cdr_io::CdrHistoryAccumulator> = None;
    let mut local_cdr_history: Option<colm_runtime::cdr_io::CdrHistoryAccumulator> = None;
    let mut global_cdr_history: Option<colm_runtime::cdr_io::CdrHistoryAccumulator> = None;

    if let (Some(cdr_rt), true) = (cdr_runtime.as_ref(), writes_history) {
        if let (Some(plan), Some(exchange)) = (spmd, exchange.as_deref_mut()) {
            let mut local_acc = colm_runtime::cdr_io::CdrHistoryAccumulator::from_window_spec(
                out.join("history"),
                name.to_owned(),
                &config.history_window(),
                cdr_rt.solute_indices,
                cdr_rt.write_layered_diagnostics,
                None,
            )?;
            let mut global_acc = if plan.is_root() {
                let mut g = colm_runtime::cdr_io::CdrHistoryAccumulator::from_window_spec(
                    out.join("history"),
                    name.to_owned(),
                    &config.history_window(),
                    cdr_rt.solute_indices,
                    cdr_rt.write_layered_diagnostics,
                    runtime
                        .river()
                        .and_then(|r| r.cdr.as_ref())
                        .map(|c| &c.state),
                )?;
                if let Some(patch_deg) = cdr_patch_deg.clone() {
                    g = g.with_patch_coordinates(patch_deg);
                }
                if let Some(river) = runtime.river() {
                    let xy: Vec<(i32, i32)> = river
                        .network
                        .x
                        .iter()
                        .copied()
                        .zip(river.network.y.iter().copied())
                        .collect();
                    g = g.with_river_coordinates(xy);
                }
                Some(g)
            } else {
                None
            };

            let (agreed_id, agreed_win_open) = spmd_cdr_agreement
                .as_ref()
                .map(|(id, open)| (id.clone(), *open))
                .unwrap_or((None, None));
            let root_snap_res = if plan.is_root() {
                (|| -> Result<Option<colm_runtime::cdr_io::CdrHistoryWindowSnapshot>> {
                    let Some(first_block) = block_files.first() else {
                        return Ok(None);
                    };
                    let win_path =
                        colm_runtime::cdr_io::cdr_hist_restart_sidecar_path(&first_block.time)?;
                    let snap = colm_runtime::cdr_io::read_cdr_hist_window(&win_path)?;
                    match (agreed_id.as_deref(), agreed_win_open) {
                        (None, _) => {
                            ensure!(
                                !win_path.is_file(),
                                "cold-started CDR run cannot load pre-existing CDR history window sidecar {}",
                                win_path.display()
                            );
                            Ok(None)
                        }
                        (Some(shared_id), Some(true)) => {
                            let snap = snap.with_context(|| {
                                format!(
                                    "CDR checkpoint {shared_id} declared an open history window (cdr_hist_window_open=1), but required sidecar {} is missing or empty",
                                    win_path.display()
                                )
                            })?;
                            ensure!(
                                snap.checkpoint_id.as_deref() == Some(shared_id),
                                "checkpoint ID mismatch between domain checkpoint ({shared_id}) and CDR history window {} ({:?})",
                                win_path.display(),
                                snap.checkpoint_id
                            );
                            Ok(Some(snap))
                        }
                        (Some(shared_id), Some(false)) => {
                            ensure!(
                                !win_path.is_file(),
                                "CDR checkpoint {shared_id} recorded a closed history window (cdr_hist_window_open=0), but stale sidecar {} exists on disk",
                                win_path.display()
                            );
                            Ok(None)
                        }
                        (Some(shared_id), None) => {
                            if let Some(snap) = snap {
                                ensure!(
                                    snap.checkpoint_id.as_deref() == Some(shared_id),
                                    "checkpoint ID mismatch between domain checkpoint ({shared_id}) and CDR history window {} ({:?})",
                                    win_path.display(),
                                    snap.checkpoint_id
                                );
                                Ok(Some(snap))
                            } else {
                                Ok(None)
                            }
                        }
                    }
                })()
            } else {
                Ok(None)
            };
            let bcast_bytes = if plan.is_root() {
                Some(match root_snap_res {
                    Ok(None) => vec![0u8],
                    Ok(Some(ref snap)) => encode_cdr_snap_header(snap),
                    Err(ref e) => {
                        let msg = format!("{e:#}");
                        let mut b = vec![2u8];
                        b.extend_from_slice(msg.as_bytes());
                        b
                    }
                })
            } else {
                None
            };
            let hdr = exchange.comms_mut().broadcast(bcast_bytes.as_deref())?;
            ensure!(!hdr.is_empty(), "empty CDR window broadcast header");
            if hdr[0] == 2 {
                anyhow::bail!("{}", String::from_utf8_lossy(&hdr[1..]));
            }
            if hdr[0] == 1 {
                let provisional = decode_cdr_provisional_header(&hdr[1..])?;
                let scatter_buf: Option<(Vec<u8>, Vec<usize>)> = if plan.is_root() {
                    let snap = root_snap_res
                        .expect("Ok(Some) checked above")
                        .expect("Some snap");
                    if let Some(g) = global_acc.as_mut() {
                        g.restore_river_only_from_snapshot(&snap)?;
                    }
                    let global_payload =
                        colm_runtime::cdr_io::CdrPatchWindowPayload::from_snapshot(&snap);
                    let mut flat = Vec::new();
                    let mut lengths = Vec::with_capacity(plan.size());
                    for r in 0..plan.size() {
                        let range = plan
                            .rank_patch_range(r)
                            .with_context(|| format!("missing SPMD patch range for rank {r}"))?;
                        let bytes = global_payload.slice(range)?.encode()?;
                        lengths.push(bytes.len());
                        flat.extend_from_slice(&bytes);
                    }
                    Some((flat, lengths))
                } else {
                    None
                };
                let local_bytes = exchange.comms_mut().scatter(
                    scatter_buf.as_ref().map(|(b, _)| b.as_slice()),
                    scatter_buf.as_ref().map(|(_, l)| l.as_slice()),
                )?;
                let local_slice =
                    colm_runtime::cdr_io::CdrPatchWindowPayload::decode(&local_bytes)?;
                local_acc.restore_patch_slice(local_slice, provisional)?;
            }
            local_cdr_history = Some(local_acc);
            global_cdr_history = global_acc;
        } else {
            let mut acc = colm_runtime::cdr_io::CdrHistoryAccumulator::from_window_spec(
                out.join("history"),
                name.to_owned(),
                &config.history_window(),
                cdr_rt.solute_indices,
                cdr_rt.write_layered_diagnostics,
                runtime
                    .river()
                    .and_then(|r| r.cdr.as_ref())
                    .map(|c| &c.state),
            )?;
            if let Some(patch_deg) = cdr_patch_deg.clone() {
                acc = acc.with_patch_coordinates(patch_deg);
            }
            if let Some(river) = runtime.river() {
                let xy: Vec<(i32, i32)> = river
                    .network
                    .x
                    .iter()
                    .copied()
                    .zip(river.network.y.iter().copied())
                    .collect();
                acc = acc.with_river_coordinates(xy);
            }
            if let Some(first_block) = block_files.first() {
                let win_path =
                    colm_runtime::cdr_io::cdr_hist_restart_sidecar_path(&first_block.time)?;
                if let Some(snap) =
                    validate_cdr_checkpoint_set(&cdr_checkpoint_components, Some(&win_path))?
                {
                    acc.restore_window(snap)?;
                }
            }
            spatial_cdr_history = Some(acc);
        }
    }
    let block_pairs: Vec<_> = topology.blocks.iter().zip(&block_files).collect();
    let block_identities = block_pairs
        .par_iter()
        .map(|((_, patches), files)| {
            let slice = &templates[patches.clone()];
            capture_restart_template_identity(
                &files.time,
                slice.iter().any(|t| t.pft.is_some()),
                slice.first().is_some_and(|t| t.bgc.is_some()),
                slice.iter().any(|t| t.urban.is_some()),
            )
        })
        .collect::<Result<Vec<_>>>()?;
    drop(restart_read_guard);
    let window_end = clock_style_end(config.end);
    let steps = runtime.run(
        &templates,
        &mut states,
        history.as_mut(),
        history_writer.as_mut(),
        exchange.as_deref_mut(),
        |steps, states, outputs, carries, river, material_cache, lateral, mut step_exchange| {
            for (carry, source) in diagnostics_carry.iter_mut().zip(carries) {
                carry.merge(source);
            }
            let step = steps[0];
            let need_snapshots = step.clock.write_restart || step.clock.end_time == window_end;
            let snapshots = if need_snapshots {
                Some(
                    states
                        .iter()
                        .zip(outputs)
                        .zip(steps)
                        .zip(&diagnostics_carry)
                        .map(|(((state, output), step), carry)| {
                            let Some(output) = output else {
                                return Ok(RestartSnapshot::masked());
                            };
                            let mut snapshot =
                                RestartSnapshot::new(state, *output, step.surface_cosine_zenith)?;
                            snapshot.diagnostics.stomatal_resistance = carry.stomatal_resistance;
                            snapshot.diagnostics.soil_surface_resistance =
                                carry.soil_surface_resistance;
                            snapshot.diagnostics.gs0sun = carry.gs0sun;
                            snapshot.diagnostics.gs0sha = carry.gs0sha;
                            // LULCC 年末那一步没重读 LAI（`defer_lai_refresh_at`）。
                            snapshot.lai_refreshed = step.clock.update_lai
                                && !(segment.end == SegmentEnd::Lulcc
                                    && step.clock.end_time == window_end);
                            Ok(snapshot)
                        })
                        .collect::<Result<Vec<_>>>()?,
                )
            } else {
                None
            };
            if let Some(cdr_hist) = spatial_cdr_history.as_mut() {
                cdr_hist.push_step(
                    step.clock.end_time,
                    config.timestep_seconds,
                    step.clock.is_spinup,
                    &templates,
                    states,
                    river.and_then(|r| r.cdr.as_ref()).map(|c| &c.state),
                )?;
            } else if let (Some(local_cdr), Some(ex)) =
                (local_cdr_history.as_mut(), step_exchange.as_deref_mut())
            {
                local_cdr.accumulate_patches_only(
                    config.timestep_seconds,
                    step.clock.is_spinup,
                    &templates,
                    states,
                )?;
                if let Some(global_cdr) = global_cdr_history.as_mut() {
                    global_cdr.accumulate_river_only(
                        step.clock.is_spinup,
                        river.and_then(|r| r.cdr.as_ref()).map(|c| &c.state),
                    );
                }
                if !step.clock.is_spinup && local_cdr.is_record_due(step.clock.end_time)? {
                    let encoded = local_cdr.export_patch_window().encode()?;
                    let len = u64::try_from(encoded.len()).context("CDR payload size fits u64")?;
                    let mut framed = Vec::with_capacity(8 + encoded.len());
                    framed.extend_from_slice(&len.to_le_bytes());
                    framed.extend_from_slice(&encoded);
                    let gathered = ex.gather_bytes(&framed)?;
                    if ex.is_root() {
                        let gathered =
                            gathered.context("root did not receive CDR history patch gather")?;
                        let parts = decode_cdr_patch_window_gather(&gathered, ex.size())?;
                        let global_payload =
                            colm_runtime::cdr_io::CdrPatchWindowPayload::concat(parts)?;
                        let global_cdr = global_cdr_history
                            .as_mut()
                            .context("root missing global_cdr_history")?;
                        global_cdr.install_patch_window(global_payload)?;
                        let _ = global_cdr.flush_due_records(step.clock.end_time)?;
                    }
                    local_cdr.advance_after_external_flush(step.clock.end_time)?;
                }
            }
            if let Some(snapshots) = &snapshots {
                if step.clock.write_restart && normalized_day_end(step.clock.end_time) != end_time {
                    let river_has_cdr =
                        write_river_restart && river.is_some_and(|r| r.cdr.is_some());
                    let _ = publish_spatial_checkpoint(
                        &SpatialCheckpointContext {
                            spmd,
                            name,
                            year,
                            blocks: &topology.blocks,
                            block_files: &block_files,
                            block_identities: &block_identities,
                            targets: &periodic,
                            end_time: step.clock.end_time,
                            templates: &templates,
                            states,
                            snapshots,
                            history_restart: &history_restart,
                            river,
                            write_river_state: write_river_restart,
                            river_has_cdr,
                            material_cache,
                            empty_land_material,
                            lateral,
                            rest_compression,
                            cdr_stage: cdr_runtime.is_some()
                                || spatial_cdr_history.is_some()
                                || local_cdr_history.is_some(),
                            start_restart_dir: &start_restart_dir,
                            single_cdr_history: spatial_cdr_history.as_ref(),
                            local_cdr_history: local_cdr_history.as_ref(),
                            global_cdr_history: global_cdr_history.as_ref(),
                        },
                        step_exchange.as_deref_mut(),
                    )?;
                }
            }
            if step.clock.end_time == window_end {
                last = snapshots;
            }
            Ok(())
        },
    )?;
    let last = last.context(NO_STEP)?;
    // 停在 LULCC 年末或预热回卷点的一段：终态只是换年的输入，写进临时目录。回卷点上上游照常
    // 按频率写续跑，但最后一轮会在同一时刻写同名文件盖掉它，所以这里不写。
    let finals = if segment.end != SegmentEnd::Run {
        topology
            .blocks
            .iter()
            .map(|(block, _)| PeriodicRestarts {
                directory: out.join("restart").join(LULCC_SCRATCH).join("old"),
                name: name.to_owned(),
                land_cover_year: year,
                block: block.clone(),
            })
            .collect()
    } else {
        periodic
    };
    let final_river_cdr_active = runtime.river().is_some_and(|r| r.cdr.is_some())
        && segment.end == SegmentEnd::Run
        && write_river_restart;
    let written = publish_spatial_checkpoint(
        &SpatialCheckpointContext {
            spmd,
            name,
            year,
            blocks: &topology.blocks,
            block_files: &block_files,
            block_identities: &block_identities,
            targets: &finals,
            end_time: config.end,
            templates: &templates,
            states: &states,
            snapshots: &last,
            history_restart: &history_restart,
            river: runtime.river(),
            write_river_state: write_river_restart && segment.end == SegmentEnd::Run,
            river_has_cdr: final_river_cdr_active,
            material_cache: runtime
                .material_forcing()
                .map(|forcing| forcing.cache())
                .as_ref(),
            empty_land_material,
            lateral: runtime.catchment(),
            rest_compression,
            cdr_stage: cdr_runtime.is_some()
                || spatial_cdr_history.is_some()
                || local_cdr_history.is_some(),
            start_restart_dir: &start_restart_dir,
            single_cdr_history: spatial_cdr_history.as_ref(),
            local_cdr_history: local_cdr_history.as_ref(),
            global_cdr_history: global_cdr_history.as_ref(),
        },
        exchange,
    )?;
    // 逐个列出全部块的重启路径会占满一行，只报个数与目录。多进程时只让 root 打，
    // worker 的日志留给失败诊断。
    if spmd.is_none_or(|plan| plan.is_root()) {
        let restart_dirs: std::collections::BTreeSet<_> =
            written.iter().filter_map(|path| path.parent()).collect();
        println!(
            "colm-rs: {steps} step(s) on {patch_count} spatial patch(es) in {} block(s); wrote {} restart file(s) to {}",
            topology.blocks.len(),
            written.len(),
            restart_dirs
                .iter()
                .map(|dir| dir.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    if segment.end != SegmentEnd::Run {
        // 上游在 LULCC 时 `hist_final` 再 `hist_init`：没写完的区间就丢了。年末之前的区间
        // 都在这一步关上，跨年的区间不会出现；真出现就拒绝，而不是写一条上游没有的记录。
        let open = history_restart.window.as_ref().is_some_and(|window| {
            window
                .lock()
                .expect("history window lock")
                .iter()
                .any(|window| window.steps > 0)
        });
        ensure!(
            !open,
            "a history window stays open across the LULCC year end at {}; the Rust runtime does not carry it over",
            date_label(normalized_day_end(config.end))
        );
    }
    if spmd.is_some() {
        if let Some(writer) = history_writer.as_mut() {
            writer.files.extend(writer.session.finish()?);
            ensure!(
                writer.session.remaining() == 0,
                "the run ended with {} history record(s) still unwritten",
                writer.session.remaining()
            );
            println!("colm-rs: {} history file(s)", writer.files.len());
        }
        if let Some(local) = history.as_mut() {
            ensure!(
                local.session.remaining() == 0,
                "the run ended with {} history record(s) still unwritten on a worker",
                local.session.remaining()
            );
            local.files.extend(local.session.finish()?);
        }
    } else if let Some(mut history) = history {
        history.files.extend(history.session.finish()?);
        ensure!(
            history.session.remaining() == 0,
            "the run ended with {} history record(s) still unwritten",
            history.session.remaining()
        );
        println!("colm-rs: {} history file(s)", history.files.len());
    }
    let river = runtime.river().map(|river| {
        (
            river.state.clone(),
            river.materials.clone(),
            river.sediment.clone(),
        )
    });
    // 优化器在场时 `scale_baseflow` 以它为准（年末结算可能刚改过）。
    let optimizer = runtime.take_baseflow_optimizer();
    let baseflow = optimizer
        .as_ref()
        .map_or(baseflow, BaseflowOptimizer::scales);
    Ok((river, baseflow, optimizer))
}

/// 流域续跑：`<case>_restart_basin_<date>_lc<year>.nc`，以及各块时间重启里非湖 patch 的湖层
/// （动态湖调整对全部 patch 做，`MOD_Catch_LateralFlow.F90:394-414`）。
#[allow(clippy::too_many_arguments)]
fn write_catchment_restarts(
    lateral: &colm_runtime::catchment::runtime::CatchmentRuntime,
    blocks: &[(String, std::ops::Range<usize>)],
    periodic: &[PeriodicRestarts],
    end_time: CalendarTime,
    name: &str,
    year: i64,
    states: &[StandardLctSnowSoilState],
    compression: u8,
) -> Result<()> {
    let label = date_label(normalized_day_end(end_time));
    let directory = &periodic
        .first()
        .context("a spatial run has at least one block")?
        .directory;
    let block_restarts = blocks
        .iter()
        .zip(periodic)
        .map(|((_, range), periodic)| (periodic.path(end_time), range.clone()))
        .collect::<Vec<_>>();
    lateral.write_restarts(
        &colm_runtime::catchment::runtime::basin_restart_path(directory, name, &label, year),
        &block_restarts,
        states,
        compression,
    )
}

/// `DEF_LAI_MONTHLY = .false.`（8 天 MODIS LAI）：运行中的 8 天读取器没有移植——时钟会按 8 天到点，
/// 但 `refresh_monthly_leaf_area_index` 只认月数据，LAI 整个运行停在初值且不报错。PFT/PC 上游会
/// 强制改成 `.true.`，Rust 不替 namelist 改。单点城市上游整段跳过 `LAI_readin`；LAI 反馈由 BGC
/// 叶碳给 LAI，不读文件——这两种不受影响。
fn check_monthly_lai(document: &Document, single: bool) -> Result<()> {
    if logical_field(document, "DEF_LAI_MONTHLY")?
        || logical_field(document, "DEF_USE_LAIFEEDBACK")?
        || (single && logical_field(document, "DEF_URBAN_RUN")?)
    {
        return Ok(());
    }
    bail!(
        "DEF_LAI_MONTHLY = .false. (8-day LAI) is not ported to the Rust runtime: the LAI would stay at \
         its initial value for the whole run; set DEF_LAI_MONTHLY = .true. or run with --engine fortran"
    )
}

/// CATCHMENT 内核（`CatchLateralFlow`）里 Rust 还没有的组合：入口一次拒绝。
fn check_catchment(document: &Document) -> Result<()> {
    ensure!(
        !logical_field(document, "DEF_USE_LULCC")?,
        "catchment lateral flow with DEF_USE_LULCC is not ported"
    );
    ensure!(
        !material_transport_enabled(document)?,
        "catchment lateral flow with material transport is not ported"
    );
    ensure!(
        !logical_field(document, "DEF_URBAN_RUN")?,
        "catchment lateral flow with the urban model is not ported"
    );
    ensure!(
        !logical_field(document, "DEF_HISTORY_IN_VECTOR")?,
        "catchment vector history (DEF_HISTORY_IN_VECTOR) is not ported; use gridded history"
    );
    ensure!(
        !logical_field(document, "DEF_Optimize_Baseflow")?,
        "catchment lateral flow with DEF_Optimize_Baseflow is not ported"
    );
    Ok(())
}

/// Rust 这边 LULCC 只接上游的 SAT 默认路径：LCT、IGBP、不 spinup、2000 年以后。
fn check_spatial_lulcc(
    document: &Document,
    config: &colm_runtime::spatial::runtime::SpatialRuntimeConfig,
    land_cover: LandCoverScheme,
) -> Result<()> {
    ensure!(
        matches!(integer_field(document, "DEF_LULCC_SCHEME")?, 1 | 2),
        "DEF_LULCC_SCHEME must be 1 (same type assignment) or 2 (mass and energy conserving)"
    );
    ensure!(
        land_cover == LandCoverScheme::Igbp,
        "upstream LULCC supports IGBP land cover only"
    );
    // `MOD_Namelist.F90:2272-2276`：`DEF_USE_USGS .or. DEF_USE_BGC` 时上游停机
    // （"LULCC is not supported for LULC_USGS/BGC at present"）。甲烷依赖 BGC，所以也跟着不支持。
    ensure!(
        !logical_field(document, "DEF_USE_BGC")?,
        "LULCC is not supported for BGC upstream (MOD_Namelist stops too)"
    );
    ensure!(
        !(logical_field(document, "DEF_DA_TWS")? || logical_field(document, "DEF_DA_SM")?),
        "LULCC with DataAssimilation is not supported yet (MOD_Namelist stops too)"
    );
    // 城市：SAT 与 MEC 的城市段已移植。材料 + 城市模型上游在 `CoLMDRIVER.F90:89-92` 第一步就停机，
    // Rust 在装配城市 patch 的材料时拒绝（`assembly.rs`），不再单列 LULCC 的拒绝。
    // 上游灌溉只在 `#ifdef CROP` 下按作物物候施水（`CoLMMAIN.F90:849-858`），要 BGC 作物状态；
    // 而 LULCC 与 BGC 上游互斥（见上），所以这个组合在上游走不到有意义的路径。
    ensure!(
        !logical_field(document, "DEF_USE_IRRIGATION")?,
        "DEF_USE_IRRIGATION needs CROP BGC, which upstream refuses together with DEF_USE_LULCC"
    );
    // `scale_baseflow` 与优化器的逐 patch 累加量换年后按 SAT 配对重映射（upstream-bugs 第 43 条，
    // 两侧都已修），见 [`lulcc_transition`] 与 `BaseflowOptimizer::carried_over`。
    // `MOD_Namelist` 在 LULCC 时强制月度 LAI、逐年换 LAI；Rust 不替 namelist 改，直接要求。
    for field in ["DEF_LAI_MONTHLY", "DEF_LAI_CHANGE_YEARLY"] {
        ensure!(
            logical_field(document, field)?,
            "DEF_USE_LULCC forces {field} = .true. upstream; set it in the namelist"
        );
    }
    // 多遍预热跨过 LULCC 年末时，回卷把土地覆盖换回起始年（upstream-bugs 第 50 条，两侧都已修），
    // 见 [`spinup_crosses_lulcc`]。
    // 上游运行期 `lc_year = s_year` 不取整，而 2000 年以前 mksrfdata 只写 `max(1985, 5 年取整)` 的
    // 土地覆盖：起始年不是那样的年份时，上游去读不存在的 landdata 年份。
    ensure!(
        config.start.year >= 2000 || (config.start.year >= 1985 && config.start.year % 5 == 0),
        "DEF_USE_LULCC starting in {} before 2000: upstream loads the land cover of the start year, \
         but mksrfdata writes it only for 1985, 1990, 1995 (and every year from 2000)",
        config.start.year
    );
    Ok(())
}

/// 区域模式下的区域网络文件（水库 `dam_seq` 按它的 `seq_src_index` 换号）；否则 `None`。
fn regional_catchment(document: &Document, out: &Path) -> Result<Option<std::path::PathBuf>> {
    Ok(logical_field(document, "DEF_UnitCatchment_regional")?
        .then(|| colm_init::unitcatchment_regional::regional_file(out)))
}

/// `get_unitcatchment_file`（`share/MOD_Namelist.F90:2884-2895`）：区域模式读 landdata 下裁好的区域网络，
/// 否则读 `DEF_UnitCatchment_file`。区域模式下先核对区域网络属于当前的源网络（`verify_regional_network`）。
fn unit_catchment_file(document: &Document, out: &Path, year: i32) -> Result<std::path::PathBuf> {
    let source = std::path::PathBuf::from(string_field(document, "DEF_UnitCatchment_file")?);
    if !logical_field(document, "DEF_UnitCatchment_regional")? {
        return Ok(source);
    }
    let landdata = out.join("landdata");
    let regional = colm_init::unitcatchment_regional::regional_file(out);
    colm_init::unitcatchment_regional::verify(&regional, &source)?;
    colm_init::unitcatchment_regional::verify_coverage(&landdata, year, &regional, &source)?;
    Ok(regional)
}

/// 主时间重启旁的城市时间重启（`<case>_restart_urban_<date>_…nc`）。
fn lulcc_urban_path(path: &Path) -> Result<std::path::PathBuf> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .context("a restart path has no file name")?;
    ensure!(name.contains("_restart_"), "{name} is not a CoLM restart");
    Ok(path.with_file_name(name.replacen("_restart_", "_restart_urban_", 1)))
}

/// 主常数重启旁的城市常数重启（`<case>_restart_urb_const_lc<year>_…nc`）。
fn lulcc_urban_const_path(path: &Path) -> Result<std::path::PathBuf> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .context("a restart path has no file name")?;
    ensure!(
        name.contains("_restart_const_"),
        "{name} is not a CoLM constant restart"
    );
    Ok(path.with_file_name(name.replacen("_restart_const_", "_restart_urb_const_", 1)))
}

/// 一块里每个 patch 的城市类型（`landurban%settyp`，非城市为 0）与城市单元号（`patch2urban`）。
/// `landurban` 按 landpatch 里城市 patch（`patchtype == 1`）的次序建，所以第 k 个城市 patch
/// 就是第 k 个城市单元。
fn lulcc_urban_layout(
    landdata: &Path,
    year: i64,
    block: &str,
    patch_type: &[i64],
) -> Result<(Vec<i64>, Vec<Option<usize>>)> {
    let path = landdata
        .join("landurban")
        .join(format!("{year:04}"))
        .join(format!("landurban_{block}.nc"));
    let classes = colm_init::RestartFile::open(&path)?
        .integers("settyp")?
        .to_vec();
    let mut class = vec![0; patch_type.len()];
    let mut urban = vec![None; patch_type.len()];
    let mut next = 0;
    for (p, &kind) in patch_type.iter().enumerate() {
        if kind == 1 {
            ensure!(
                next < classes.len(),
                "{} has fewer urban units than block {block} has urban patches",
                path.display()
            );
            class[p] = classes[next];
            urban[p] = Some(next);
            next += 1;
        }
    }
    ensure!(
        next == classes.len(),
        "{} has {} urban units but block {block} has {next} urban patches",
        path.display(),
        classes.len()
    );
    Ok((class, urban))
}

/// `lulcc_inventory_trace`（`MOD_Lulcc_Driver.F90:319-342`）：PFT（非 SOLO）或 FAST_PC 时把
/// `patchtypes == 0` 的各类份额按类号次序加进第 1 类（从 0 起的顺序加法；FAST_PC 下作物两类
/// 改加进 CROPLAND），其余类照抄；LCT 时原样返回。
/// `material_forcing_lulcc_map` 的 `source_class` 求和是同一条加法链，所以两处都用这份。
fn lulcc_inventory_trace(
    raw: Vec<Vec<f64>>,
    merge_soil_classes: bool,
    fast_pc: bool,
) -> Result<Vec<Vec<f64>>> {
    ensure!(
        raw.iter().flatten().all(|v| v.is_finite() && *v >= 0.0),
        "MATERIAL LULCC invalid transfer trace"
    );
    if !merge_soil_classes {
        return Ok(raw);
    }
    use colm_init::lulcc_mec::IGBP_PATCHTYPES;
    const CROPLAND: usize = 12;
    ensure!(
        raw.iter().all(|row| row.len() == IGBP_PATCHTYPES.len() + 1),
        "MATERIAL LULCC transfer trace class count mismatch"
    );
    Ok(raw
        .into_iter()
        .map(|row| {
            let mut mapped = vec![0.0; row.len()];
            mapped[0] = row[0];
            for (c, &value) in row.iter().enumerate().skip(1) {
                // FAST_PC：作物两类（CROPLAND 与 14）各自加进 CROPLAND。
                let dest = if fast_pc && (c == CROPLAND || c == 14) {
                    CROPLAND
                } else if IGBP_PATCHTYPES[c - 1] == 0 {
                    1
                } else {
                    c
                };
                mapped[dest] += value;
            }
            mapped
        })
        .collect())
}

/// MEC 的材料重映射输入：每个新 patch 的来源地类份额（`lccpct_patches(np, 0:N)`）与
/// 新旧两侧 patch 的物理面积（`lulcc_patch_areas`，m²）。
struct MaterialMec {
    lccpct: Vec<Vec<f64>>,
    new_area: Vec<f64>,
    old_area: Vec<f64>,
}

/// `lulcc_patch_areas`：patch 各像元 `FMA(areaquad, 1e6, area)` 从 0 起累加，有共享像元时再乘
/// `pctshared`（不共享时 Rust 存的是 1，乘 1 是恒等）。
fn lulcc_patch_areas(
    topology: &colm_runtime::spatial::topology::SpatialTopology,
    patches: std::ops::Range<usize>,
) -> Vec<f64> {
    use colm_runtime::spatial::grid::areaquad;
    let pixel = &topology.pixel;
    patches
        .map(|p| {
            let area = topology.cells[p].iter().fold(0.0, |area, &(ilon, ilat)| {
                let (x, y) = (ilon as usize - 1, ilat as usize - 1);
                areaquad(
                    pixel.lat_s[y],
                    pixel.lat_n[y],
                    pixel.lon_w[x],
                    pixel.lon_e[x],
                )
                .contract(1.0e6, area)
            });
            area * topology.shared_fraction[p]
        })
        .collect()
}

/// 一个 restart 里的主机水（上游 `mt_lulcc_host_sync` 的 `src_water_2d/3d` 与紧随其后的主机数组）。
///
/// 逐 patch 调一次 NetCDF 会重复解压，这里先把每个变量整段取出来；`soilsnow` 行按
/// `wliq_soisno(maxsnl+1:nl_soil)` 的次序直接对应 [`colm_core::material::SOISNO_LAYERS`]。
struct HostWaterFile {
    row: usize,
    ldew: Vec<f64>,
    ldew_rain: Vec<f64>,
    ldew_snow: Vec<f64>,
    wdsrf: Vec<f64>,
    wetwat: Vec<f64>,
    wa: Vec<f64>,
    tleaf: Vec<f64>,
    scv: Vec<f64>,
    waterstorage: Option<Vec<f64>>,
    wliq: Vec<f64>,
    wice: Vec<f64>,
}

impl HostWaterFile {
    fn open(file: &colm_init::RestartFile) -> Result<Self> {
        use colm_core::material::SOISNO_LAYERS;
        let row = file.dimension("soilsnow")?;
        ensure!(
            row == SOISNO_LAYERS,
            "LULCC host water has {row} soilsnow layers, expected {SOISNO_LAYERS}"
        );
        let wliq = file.floats("wliq_soisno")?.to_vec();
        let wice = file.floats("wice_soisno")?.to_vec();
        ensure!(
            wice.len() == wliq.len() && wliq.len() % row == 0,
            "LULCC host water phases disagree"
        );
        let scalar = |name: &str| -> Result<Vec<f64>> { Ok(file.patch_scalars(name)?.to_vec()) };
        Ok(Self {
            row,
            ldew: scalar("ldew")?,
            ldew_rain: scalar("ldew_rain")?,
            ldew_snow: scalar("ldew_snow")?,
            wdsrf: scalar("wdsrf")?,
            wetwat: scalar("wetwat")?,
            wa: scalar("wa")?,
            tleaf: scalar("tleaf")?,
            scv: scalar("scv")?,
            waterstorage: file
                .contains("waterstorage")
                .then(|| scalar("waterstorage"))
                .transpose()?,
            wliq,
            wice,
        })
    }

    fn patches(&self) -> usize {
        self.ldew.len()
    }

    fn host_water(&self, patch: usize, patch_type: i64) -> colm_init::lulcc_host::HostWater {
        let mut water = colm_init::lulcc_host::HostWater::zeroed();
        water.patch_type = patch_type;
        water.ldew = self.ldew[patch];
        water.ldew_rain = self.ldew_rain[patch];
        water.ldew_snow = self.ldew_snow[patch];
        water.wdsrf = self.wdsrf[patch];
        water.wetwat = self.wetwat[patch];
        water.wa = self.wa[patch];
        water.tleaf = self.tleaf[patch];
        water.waterstorage = self.waterstorage.as_ref().map(|values| values[patch]);
        let start = patch * self.row;
        water.wliq_soisno[..self.row].copy_from_slice(&self.wliq[start..start + self.row]);
        water.wice_soisno[..self.row].copy_from_slice(&self.wice[start..start + self.row]);
        water.with_thin_snow(self.scv[patch].max(0.0))
    }
}

/// 上游 `mt_lulcc_host_sync` 末尾的两行诊断（进程号在这里没有意义：单进程/块内调用）。
fn report_lulcc_host_sync(outcome: &colm_init::lulcc_host::HostFollowOutcome) {
    if outcome.cold_started > 0 {
        println!(
            " MT LULCC: {} new patches without a source patch cold-started from the host water",
            outcome.cold_started
        );
    }
    if outcome.followed > 0 {
        println!(
            " MT LULCC: {} patches with material set to follow host water the host did not carry over by area",
            outcome.followed
        );
    }
}

/// `remap_land_material_lulcc_state`：每个新 patch 先取 `allocate_Material_Vars` 的分配值，再按方案搬旧池。
///
/// * SAT（没有 `lccpct_patches`）：同单元同类型的旧 patch（`fallback_source`，与 SAT 配对相同）整份抄过来。
/// * MEC（`lulcc_inventory_trace` 加新旧面积）：广延量按面积守恒加权 —— 旧 patch `op` 转给新 patch `np`
///   的面积 `w = old_area(op)·target(np,c)/Σ_nq target(nq,c)`，`target(np,c) = new_area(np)·lcc(np,c)/Σ lcc(np,:)`，
///   和 `FMA(w, old, new)` 依旧 patch 次序累加后除以新面积；强度量（叶片 δ、Péclet）用来源面积权重
///   `lcc(np,c)·old_area(op)/Σ_同类 old_area` 加权平均。没有权重时退回同类型的旧 patch，再没有就保持分配值。
///   之后核对每个输运材料的陆面水池质量守恒（`TRC_LULCC_BAL`）。
///
/// 同位素且开了含水层混合（变饱和流、`DEF_MT_AQUIFER_MIXING_WATER_MM > 0`）时，上游另查：
/// 特殊地类不能带参考水量，新建的土壤/湿地 patch 不能没有参考水量，否则停机。
// 按新 patch 下标 `np` 同时索引多张表，照上游的 `DO np` 写。
// 形参逐一对应上游 `remap_land_mt_lulcc_state` 的输入（新/旧侧、主机水、MEC 账与开关），
// 拆成结构体只是换个地方传，不会让数据流更清楚。
#[allow(clippy::needless_range_loop, clippy::too_many_arguments)]
fn lulcc_land_materials(
    set: &colm_core::material::MaterialSet,
    aquifer_mixing: bool,
    new: &colm_init::lulcc::SatSide<'_>,
    new_patch_type: &[i64],
    new_host: &colm_init::RestartFile,
    old: Option<(colm_init::lulcc::SatSide<'_>, &colm_init::RestartFile)>,
    mec: Option<MaterialMec>,
    abort_nbad: i64,
    host_options: colm_init::lulcc_host::HostFollowOptions,
) -> Result<Vec<colm_core::material::PatchMaterialState>> {
    use colm_core::material::{MaterialPools, PatchMaterialState};
    const TINY: f64 = f64::MIN_POSITIVE;
    let nnew = new.patch_class.len();
    let mut states: Vec<PatchMaterialState> = (0..nnew)
        .map(|_| PatchMaterialState::allocated(set))
        .collect();
    // 新 patch 的主机水与"旧主机水按同一套权重搬过来"的源水量；`sourced` 是上游的
    // `patch_has_source`：没有源的新 patch 按主机水冷启动材料。
    let new_host_file = HostWaterFile::open(new_host)?;
    ensure!(
        new_host_file.patches() == nnew,
        "LULCC host water has {} patches, expected {nnew}",
        new_host_file.patches()
    );
    let new_water: Vec<_> = (0..nnew)
        .map(|np| new_host_file.host_water(np, new_patch_type[np]))
        .collect();
    let mut sourced = vec![false; nnew];
    let mut src_water = vec![colm_init::lulcc_host::HostWater::zeroed(); nnew];
    let host_had_old = old.is_some();
    let mut any_reference = false;
    if let Some((old, old_time)) = old {
        let old_states = colm_runtime::material::read_land_material_restart(
            old_time,
            set,
            old.patch_class.len(),
        )?
        .context("the old year's restart has no committed land material state")?;
        any_reference = old_states.iter().any(|state| state.aquifer_ref_water > 0.0);
        let old_host_file = HostWaterFile::open(old_time)?;
        ensure!(
            old_host_file.patches() == old.patch_class.len(),
            "the old year's host water has {} patches, expected {}",
            old_host_file.patches(),
            old.patch_class.len()
        );
        let old_water: Vec<_> = (0..old.patch_class.len())
            .map(|op| old_host_file.host_water(op, 0))
            .collect();
        match mec {
            None => {
                for (n, o) in colm_init::lulcc::match_patches(new, &old)? {
                    states[n].pools.clone_from(&old_states[o].pools);
                    states[n].aquifer_ref_water = old_states[o].aquifer_ref_water;
                    sourced[n] = true;
                    src_water[n] = old_water[o].clone();
                    src_water[n].patch_type = new_patch_type[n];
                }
                // 非 MEC 没有转移份额与面积，上游不记质量账（`sync_area` 全 0）。
                let outcome = colm_init::lulcc_host::follow_host_water(
                    set,
                    &mut states,
                    &new_water,
                    &src_water,
                    &sourced,
                    &[],
                    host_options,
                )?;
                report_lulcc_host_sync(&outcome);
            }
            Some(mec) => {
                lulcc_check_inventory_transfer(new, &old, &mec)?;
                let nold = old.patch_class.len();
                // `remap_land_mt_lulcc_state` 把旧主机水用与材料相同的面积权重搬到新 patch 上。
                let src_remap = |get: &dyn Fn(&colm_init::lulcc_host::HostWater) -> f64,
                                 list: &[(usize, f64)],
                                 denom: f64,
                                 fallback: Option<usize>|
                 -> f64 {
                    if !list.is_empty() {
                        list.iter()
                            .fold(0.0, |v, &(op, w)| w.contract(get(&old_water[op]), v))
                            / denom
                    } else if let Some(op) = fallback {
                        get(&old_water[op])
                    } else {
                        0.0
                    }
                };
                let lcc = |np: usize, c: i64| mec.lccpct[np][c as usize].max(0.0);
                // `lulcc_target_class_area(np, c)`。
                let target = |np: usize, c: i64| -> f64 {
                    let class_sum: f64 = mec.lccpct[np].iter().fold(0.0, |s, &v| s + v.max(0.0));
                    if class_sum <= TINY {
                        0.0
                    } else {
                        mec.new_area[np].max(0.0) * lcc(np, c) / class_sum
                    }
                };
                // `lulcc_source_area_weight(np, op)`。
                let source_weight = |np: usize, op: usize| -> f64 {
                    let w = lcc(np, old.patch_class[op]);
                    if w <= 0.0 {
                        return 0.0;
                    }
                    let class_area = (0..nold)
                        .filter(|&oq| {
                            old.element[oq] == new.element[np]
                                && old.patch_class[oq] == old.patch_class[op]
                        })
                        .fold(0.0, |s, oq| s + mec.old_area[oq].max(0.0));
                    if class_area > TINY {
                        w * mec.old_area[op].max(0.0) / class_area
                    } else {
                        w
                    }
                };
                // `lulcc_mass_transfer_area(np, op)`。
                let transfer = |np: usize, op: usize| -> f64 {
                    let c = old.patch_class[op];
                    let t = target(np, c);
                    if t <= TINY {
                        return 0.0;
                    }
                    let class_target = (0..nnew)
                        .filter(|&nq| new.element[nq] == new.element[np])
                        .fold(0.0, |s, nq| s + target(nq, c));
                    if class_target <= TINY {
                        return 0.0;
                    }
                    mec.old_area[op].max(0.0) * t / class_target
                };
                type Weights = (Vec<(usize, f64)>, f64);
                let weights = |np: usize, intensive: bool| -> Weights {
                    let conserve = !intensive && mec.new_area[np] > TINY;
                    let mut list = Vec::new();
                    let mut wsum = 0.0;
                    for op in 0..nold {
                        if old.element[op] != new.element[np] {
                            continue;
                        }
                        let w = if conserve {
                            transfer(np, op)
                        } else {
                            source_weight(np, op)
                        };
                        if w <= 0.0 {
                            continue;
                        }
                        list.push((op, w));
                        wsum += w;
                    }
                    // `remap_denominator`。
                    let denom = if conserve {
                        mec.new_area[np]
                    } else {
                        wsum.max(TINY)
                    };
                    (list, if wsum > 0.0 { denom } else { 0.0 })
                };
                let fallback = |np: usize| {
                    (0..nold).find(|&op| {
                        old.element[op] == new.element[np]
                            && old.patch_class[op] == new.patch_class[np]
                    })
                };
                type Field = fn(&mut MaterialPools) -> &mut f64;
                const MASS: [Field; 16] = [
                    |p| &mut p.ldew_rain,
                    |p| &mut p.ldew_snow,
                    |p| &mut p.wa,
                    |p| &mut p.aquifer_ref_mass,
                    |p| &mut p.wdsrf,
                    |p| &mut p.wetwat,
                    |p| &mut p.surface_residue,
                    |p| &mut p.subsurface_residue,
                    |p| &mut p.canopy_solid,
                    |p| &mut p.surface_solid,
                    |p| &mut p.subsurface_solid,
                    |p| &mut p.waterstorage_solid,
                    |p| &mut p.waterstorage,
                    |p| &mut p.scv,
                    |p| &mut p.leaf_water_moles,
                    |p| &mut p.leaf_iso_storage,
                ];
                const INTENSIVE: [Field; 3] = [
                    |p| &mut p.leaf_delta_e,
                    |p| &mut p.leaf_delta_b,
                    |p| &mut p.leaf_peclet,
                ];
                type Layers =
                    fn(&mut MaterialPools) -> &mut [f64; colm_core::material::SOISNO_LAYERS];
                const LAYERS: [Layers; 3] = [
                    |p| &mut p.wliq_soisno,
                    |p| &mut p.wice_soisno,
                    |p| &mut p.solid_soisno,
                ];
                let mut old_states = old_states;
                for np in 0..nnew {
                    let (mass_w, mass_denom) = weights(np, false);
                    let (int_w, int_denom) = weights(np, true);
                    let src = fallback(np);
                    sourced[np] = !mass_w.is_empty() || src.is_some();
                    let mut host_src = colm_init::lulcc_host::HostWater::zeroed();
                    host_src.patch_type = new_patch_type[np];
                    host_src.ldew = src_remap(&|h| h.ldew, &mass_w, mass_denom, src);
                    host_src.ldew_rain = src_remap(&|h| h.ldew_rain, &mass_w, mass_denom, src);
                    host_src.ldew_snow = src_remap(&|h| h.ldew_snow, &mass_w, mass_denom, src);
                    host_src.wdsrf = src_remap(&|h| h.wdsrf, &mass_w, mass_denom, src);
                    host_src.wetwat = src_remap(&|h| h.wetwat, &mass_w, mass_denom, src);
                    host_src.wa = src_remap(&|h| h.wa, &mass_w, mass_denom, src);
                    host_src.thin_snow = src_remap(&|h| h.thin_snow, &mass_w, mass_denom, src);
                    host_src.wliq_soisno = std::array::from_fn(|slot| {
                        src_remap(&|h| h.wliq_soisno[slot], &mass_w, mass_denom, src)
                    });
                    host_src.wice_soisno = std::array::from_fn(|slot| {
                        src_remap(&|h| h.wice_soisno[slot], &mass_w, mass_denom, src)
                    });
                    src_water[np] = host_src;
                    // 一个量的重映射：`new = 0`，依旧 patch 次序 `FMA(w, old, new)`，再除分母；
                    // 没有权重时取同类型旧 patch，再没有就保持分配值。
                    let remap = |get: &dyn Fn(&mut PatchMaterialState) -> f64,
                                 list: &[(usize, f64)],
                                 denom: f64,
                                 old_states: &mut Vec<PatchMaterialState>,
                                 current: f64|
                     -> f64 {
                        if !list.is_empty() {
                            list.iter()
                                .fold(0.0, |v, &(op, w)| w.contract(get(&mut old_states[op]), v))
                                / denom
                        } else if let Some(op) = src {
                            get(&mut old_states[op])
                        } else {
                            current
                        }
                    };
                    for itrc in 0..set.len() {
                        for field in MASS {
                            let current = *field(&mut states[np].pools[itrc]);
                            *field(&mut states[np].pools[itrc]) = remap(
                                &|s| *field(&mut s.pools[itrc]),
                                &mass_w,
                                mass_denom,
                                &mut old_states,
                                current,
                            );
                        }
                        for field in INTENSIVE {
                            let current = *field(&mut states[np].pools[itrc]);
                            *field(&mut states[np].pools[itrc]) = remap(
                                &|s| *field(&mut s.pools[itrc]),
                                &int_w,
                                int_denom,
                                &mut old_states,
                                current,
                            );
                        }
                        for layers in LAYERS {
                            for slot in 0..colm_core::material::SOISNO_LAYERS {
                                let current = layers(&mut states[np].pools[itrc])[slot];
                                layers(&mut states[np].pools[itrc])[slot] = remap(
                                    &|s| layers(&mut s.pools[itrc])[slot],
                                    &mass_w,
                                    mass_denom,
                                    &mut old_states,
                                    current,
                                );
                            }
                        }
                    }
                    let current = states[np].aquifer_ref_water;
                    states[np].aquifer_ref_water = remap(
                        &|s| s.aquifer_ref_water,
                        &mass_w,
                        mass_denom,
                        &mut old_states,
                        current,
                    );
                }
                // `mt_lulcc_host_sync`：让材料跟随主机水；质量变化记进 LULCC 账。
                let outcome = colm_init::lulcc_host::follow_host_water(
                    set,
                    &mut states,
                    &new_water,
                    &src_water,
                    &sourced,
                    &mec.new_area,
                    host_options,
                )?;
                report_lulcc_host_sync(&outcome);
                lulcc_check_land_water_mass(
                    set,
                    &old_states,
                    &mec.old_area,
                    &states,
                    &mec.new_area,
                    abort_nbad,
                    &outcome.change,
                )?;
            }
        }
    }
    if !host_had_old {
        let outcome = colm_init::lulcc_host::follow_host_water(
            set,
            &mut states,
            &new_water,
            &src_water,
            &sourced,
            &[],
            host_options,
        )?;
        report_lulcc_host_sync(&outcome);
    }
    let require_reference = aquifer_mixing
        && set
            .materials
            .iter()
            .any(|material| material.uses_land_water_transport() && material.is_isotope());
    if require_reference || any_reference {
        for (state, &patch_type) in states.iter().zip(new_patch_type) {
            let soil_or_wetland = patch_type == 0 || patch_type == 2;
            // Replacing the negated comparison with <= changes NaN handling.
            #[allow(clippy::nonminimal_bool)]
            let reference_allowed = !(state.aquifer_ref_water > 0.0 && !soil_or_wetland);
            ensure!(
                reference_allowed,
                "LULCC cannot transfer isotope aquifer reference to special patch"
            );
            ensure!(
                !(require_reference && state.aquifer_ref_water <= 0.0 && soil_or_wetland),
                "LULCC cannot create soil or wetland isotope aquifer without reference"
            );
        }
    }
    Ok(states)
}

/// `compute_*_lulcc_land_water_mass` + `assert_lulcc_land_water_mass_conserved`：逐输运材料把各陆面
/// 水池按面积求和（`FMA(pool, area, total)`，面积 ≤ tiny 的 patch 不计），前后之差超过
/// `max(1e-8, 1e-10·max(|前|, |后|, 1))` 的材料个数多于 `DEF_MT_LULCC_ABORT_NBAD` 就停。
fn lulcc_check_land_water_mass(
    set: &colm_core::material::MaterialSet,
    old_states: &[colm_core::material::PatchMaterialState],
    old_area: &[f64],
    new_states: &[colm_core::material::PatchMaterialState],
    new_area: &[f64],
    abort_nbad: i64,
    host_change: &[f64],
) -> Result<()> {
    use colm_core::material::{MaterialPools, PatchMaterialState};
    const TINY: f64 = f64::MIN_POSITIVE;
    let total = |states: &[PatchMaterialState], areas: &[f64]| -> Vec<f64> {
        let mut total = vec![0.0; set.len()];
        let scalar: [fn(&MaterialPools) -> f64; 14] = [
            |p| p.ldew_rain,
            |p| p.ldew_snow,
            |p| p.wa,
            |p| p.aquifer_ref_mass,
            |p| p.wdsrf,
            |p| p.wetwat,
            |p| p.surface_residue,
            |p| p.subsurface_residue,
            |p| p.canopy_solid,
            |p| p.surface_solid,
            |p| p.subsurface_solid,
            |p| p.waterstorage_solid,
            |p| p.waterstorage,
            |p| p.scv,
        ];
        let layered: [fn(&MaterialPools) -> &[f64; colm_core::material::SOISNO_LAYERS]; 3] =
            [|p| &p.wliq_soisno, |p| &p.wice_soisno, |p| &p.solid_soisno];
        // 上游的累加次序：ldew_rain, ldew_snow, wliq, wice, wa, aquifer_ref_mass, wdsrf, wetwat,
        // 两种残留, solid_soisno, 四种固相, waterstorage, scv。
        let order: [Result<usize, usize>; 17] = [
            Ok(0),
            Ok(1),
            Err(0),
            Err(1),
            Ok(2),
            Ok(3),
            Ok(4),
            Ok(5),
            Ok(6),
            Ok(7),
            Err(2),
            Ok(8),
            Ok(9),
            Ok(10),
            Ok(11),
            Ok(12),
            Ok(13),
        ];
        for item in order {
            for (state, &area) in states.iter().zip(areas) {
                let area = area.max(0.0);
                if area <= TINY {
                    continue;
                }
                match item {
                    Ok(k) => {
                        for (itrc, material) in set.materials.iter().enumerate() {
                            if material.uses_land_water_transport() {
                                total[itrc] =
                                    scalar[k](&state.pools[itrc]).contract(area, total[itrc]);
                            }
                        }
                    }
                    Err(k) => {
                        for slot in 0..colm_core::material::SOISNO_LAYERS {
                            for (itrc, material) in set.materials.iter().enumerate() {
                                if material.uses_land_water_transport() {
                                    total[itrc] = layered[k](&state.pools[itrc])[slot]
                                        .contract(area, total[itrc]);
                                }
                            }
                        }
                    }
                }
            }
        }
        total
    };
    let before = total(old_states, old_area);
    let after = total(new_states, new_area);
    let mut bad = 0;
    for (itrc, material) in set.materials.iter().enumerate() {
        if !material.uses_land_water_transport() {
            continue;
        }
        // 上游 `assert_lulcc_land_water_mass_conserved(mass_before + host_change, mass_after)`：
        // 跟随主机水有意改变了材料质量，先记进账再判守恒。
        let scale = before[itrc].abs().max(after[itrc].abs()).max(1.0);
        let expected = before[itrc] + host_change[itrc];
        if (after[itrc] - expected).abs() > (1.0e-10 * scale).max(1.0e-8) {
            bad += 1;
        }
    }
    ensure!(
        bad <= abort_nbad,
        "MATERIAL LULCC remap land-water mass conservation failed ({bad} material(s))"
    );
    Ok(())
}

/// `lulcc_check_inventory_transfer`：每个单元的旧/新物理面积一致，且按来源地类，旧 patch 的面积与
/// 新 patch 按转移份额推出的来源面积一致（容差 1e-10）。
// 按类下标 `c` 同时索引 `target` 与 `lccpct` 行，照上游的 `DO` 写。
#[allow(clippy::needless_range_loop)]
fn lulcc_check_inventory_transfer(
    new: &colm_init::lulcc::SatSide<'_>,
    old: &colm_init::lulcc::SatSide<'_>,
    mec: &MaterialMec,
) -> Result<()> {
    const TINY: f64 = f64::MIN_POSITIVE;
    const CLASSES: usize = 18;
    ensure!(
        mec.lccpct.len() == new.patch_class.len()
            && mec.new_area.len() == new.patch_class.len()
            && mec.old_area.len() == old.patch_class.len(),
        "MATERIAL LULCC inventory map shape mismatch"
    );
    ensure!(
        mec.old_area
            .iter()
            .chain(&mec.new_area)
            .all(|a| a.is_finite() && *a >= 0.0)
            && mec
                .lccpct
                .iter()
                .flatten()
                .all(|v| v.is_finite() && *v >= 0.0),
        "MATERIAL LULCC invalid inventory area or transfer trace"
    );
    let elements: std::collections::BTreeSet<i64> =
        old.element.iter().chain(new.element).copied().collect();
    for element in elements {
        let mut source = [0.0f64; CLASSES];
        let mut target = [0.0f64; CLASSES];
        let olds: Vec<usize> = (0..old.element.len())
            .filter(|&p| old.element[p] == element)
            .collect();
        let news: Vec<usize> = (0..new.element.len())
            .filter(|&p| new.element[p] == element)
            .collect();
        ensure!(
            !olds.is_empty() && !news.is_empty(),
            "MATERIAL LULCC element footprint changed"
        );
        for &op in &olds {
            if mec.old_area[op] <= TINY {
                continue;
            }
            source[old.patch_class[op] as usize] += mec.old_area[op];
        }
        for &np in &news {
            if mec.new_area[np] <= TINY {
                continue;
            }
            let rowsum: f64 = mec.lccpct[np].iter().sum();
            ensure!(
                (rowsum - 1.0).abs() <= 1.0e-10,
                "MATERIAL LULCC incomplete source trace"
            );
            for c in 0..CLASSES {
                target[c] += mec.new_area[np] * mec.lccpct[np][c] / rowsum;
            }
        }
        let old_total: f64 = source.iter().sum();
        let new_total: f64 = news.iter().map(|&np| mec.new_area[np]).sum();
        ensure!(
            (old_total - new_total).abs() <= 1.0e-10 * old_total.max(new_total).max(1.0),
            "MATERIAL LULCC element physical footprint changed (element {element}: {old_total} vs {new_total} m2)"
        );
        for c in 0..CLASSES {
            ensure!(
                (source[c] > 0.0) == (target[c] > 0.0)
                    && (source[c] - target[c]).abs() <= 1.0e-10 * source[c].max(target[c]),
                "MATERIAL LULCC source-class physical area mismatch (element {element}, class {c})"
            );
        }
    }
    Ok(())
}

/// `material_forcing_lulcc_map`（IGBP LCT：`source_class` 是恒等映射）。`old`/返回值是 `[patch][species]`
/// 平铺；新 patch 先取默认比值。
///
/// * MEC（有 `lccpct`）：同单元的旧 patch 以 `lcc(np, c_old)·subfrc(op)/Σ_同单元同类 subfrc` 加权；
/// * SAT：新 patch 的类型在旧侧有面积时只取同类旧 patch，否则取同单元全部旧 patch，以 `subfrc` 加权。
///
/// 只有一个来源时直接抄（不经乘除），否则 `Σ w·old / Σ w`；没有来源保持默认比值。
#[allow(clippy::too_many_arguments)]
fn lulcc_forcing_cache(
    old: &[f64],
    default: &[f64],
    new_class: &[i64],
    new_element: &[i64],
    old_class: &[i64],
    old_element: &[i64],
    old_area: &[f64],
    lccpct: Option<&[Vec<f64>]>,
) -> Result<Vec<f64>> {
    const TINY: f64 = f64::MIN_POSITIVE;
    let ns = default.len();
    let (nnew, nold) = (new_class.len(), old_class.len());
    ensure!(
        old.len() == nold * ns && old_area.len() == nold,
        "material forcing LULCC map shape mismatch"
    );
    ensure!(
        old.iter().all(|v| v.is_finite()),
        "material forcing LULCC old cache contains non-finite values"
    );
    let class_area: Vec<f64> = (0..nold)
        .map(|op| {
            (0..nold)
                .filter(|&oq| old_element[oq] == old_element[op] && old_class[oq] == old_class[op])
                .fold(0.0, |s, oq| s + old_area[oq])
        })
        .collect();
    let mut mapped: Vec<f64> = (0..nnew).flat_map(|_| default.iter().copied()).collect();
    for np in 0..nnew {
        let same_class = lccpct.is_none()
            && (0..nold).any(|op| {
                old_element[op] == new_element[np]
                    && old_class[op] == new_class[np]
                    && old_area[op] > TINY
            });
        let mut total = 0.0;
        let mut count = 0;
        let mut source = 0;
        let row = &mut mapped[np * ns..(np + 1) * ns];
        for op in 0..nold {
            if old_element[op] != new_element[np] {
                continue;
            }
            let weight = match lccpct {
                Some(lcc) => {
                    let w = lcc[np][old_class[op] as usize];
                    if w <= 0.0 || class_area[op] <= TINY {
                        continue;
                    }
                    w * old_area[op] / class_area[op]
                }
                None => {
                    if same_class && old_class[op] != new_class[np] {
                        continue;
                    }
                    old_area[op].max(0.0)
                }
            };
            if weight <= 0.0 {
                continue;
            }
            if total == 0.0 {
                row.fill(0.0);
            }
            for k in 0..ns {
                row[k] = weight.contract(old[op * ns + k], row[k]);
            }
            total += weight;
            count += 1;
            source = op;
        }
        if total > 0.0 {
            if count == 1 {
                row.copy_from_slice(&old[source * ns..(source + 1) * ns]);
            } else {
                for value in row.iter_mut() {
                    *value /= total;
                }
            }
        }
    }
    Ok(mapped)
}

/// `init_methane_wetland_fraction_cache`：每个单元里湿地 patch 的面积占土壤 + 湿地 patch 面积的份额，
/// 存进各 patch 的甲烷站点（`wetland_frac_per_patch`）。patch 面积是各像元 `areaquad` 从 0 起相加、
/// 共享时再乘 `pctshared`；单元里没有活跃面积时为 0。
// `max(0).min(1)` 照搬上游 `min(max(…))` 的 NaN 行为，不换成 `clamp`。
#[allow(clippy::manual_clamp)]
fn methane_wetland_fractions(
    templates: &mut [StandardLctRestartTemplate],
    topology: &colm_runtime::spatial::topology::SpatialTopology,
) {
    use colm_runtime::spatial::grid::areaquad;
    let pixel = &topology.pixel;
    let area: Vec<f64> = topology
        .cells
        .iter()
        .zip(&topology.shared_fraction)
        .map(|(cells, &shared)| {
            cells.iter().fold(0.0, |sum, &(ilon, ilat)| {
                let (x, y) = (ilon as usize - 1, ilat as usize - 1);
                sum + areaquad(
                    pixel.lat_s[y],
                    pixel.lat_n[y],
                    pixel.lon_w[x],
                    pixel.lon_e[x],
                )
            }) * shared.max(0.0)
        })
        .collect();
    let mut active = std::collections::HashMap::<i64, f64>::new();
    let mut wetland = std::collections::HashMap::<i64, f64>::new();
    for (p, template) in templates.iter().enumerate() {
        if area[p] <= 0.0 {
            continue;
        }
        let element = topology.element[p];
        if template.patch_type == 0 || template.patch_type == 2 {
            *active.entry(element).or_insert(0.0) += area[p];
        }
        if template.patch_type == 2 {
            *wetland.entry(element).or_insert(0.0) += area[p];
        }
    }
    for (p, template) in templates.iter_mut().enumerate() {
        let element = topology.element[p];
        let fraction = match active.get(&element) {
            Some(&act) if act > 0.0 => (wetland.get(&element).copied().unwrap_or(0.0) / act)
                .max(0.0)
                .min(1.0),
            _ => 0.0,
        };
        if let Some((_, site)) = template.bgc.as_mut().and_then(|bgc| bgc.methane.as_mut()) {
            site.wetland_fraction = fraction;
        }
    }
}

/// `read_methane_giems`：方案 5 时读 `DEF_file_GIEMS`，按每个 patch 的中心 `(patchlonr, patchlatr)`
/// 取最近像元的月序列挂到甲烷静态量上。文件只读一次，所有 patch 一起映射。
fn methane_giems(
    document: &colm_namelist::Document,
    templates: &mut [StandardLctRestartTemplate],
    coordinates: impl FnOnce() -> Result<Vec<(f64, f64)>>,
) -> Result<()> {
    let giems_patches = || {
        templates.iter().any(|template| {
            template
                .bgc
                .as_ref()
                .and_then(|bgc| bgc.methane.as_ref())
                .is_some_and(|(setup, _)| setup.scheme == 5)
        })
    };
    if !giems_patches() {
        return Ok(());
    }
    let path = string_field(document, "DEF_file_GIEMS")?;
    let path = path.trim();
    ensure!(
        !path.is_empty() && path != "null",
        " ***** ERROR: DEF_wetland_finundation_scheme=5 requires DEF_file_GIEMS."
    );
    let coordinates = coordinates()?;
    ensure!(
        coordinates.len() == templates.len(),
        "GIEMS methane input requires coordinates for every worker-local patch."
    );
    let series = colm_runtime::methane::read_giems(path, &coordinates)?;
    for (template, giems) in templates.iter_mut().zip(series) {
        if let Some((_, site)) = template.bgc.as_mut().and_then(|bgc| bgc.methane.as_mut()) {
            site.giems = Some(giems);
        }
    }
    Ok(())
}

/// `start` 之后第一个做 LULCC 的年末。上游的判据（`CoLM.F90:580-581`）看的是**下一年**
/// `jdate(1)`：`>= 2000` 每年换，`> 1985` 时只在下一年是 5 的倍数时换（换入 1990、1995、2000）。
fn lulcc_year_end(start: CalendarTime) -> CalendarTime {
    let mut end = year_end(start);
    while !lulcc_changes_into(end.year + 1) {
        end = year_end(CalendarTime {
            year: end.year + 1,
            julian_day: 1,
            seconds: 0,
        });
    }
    end
}

fn lulcc_changes_into(year: i32) -> bool {
    year >= 2000 || (year > 1985 && year % 5 == 0)
}

/// `start` 所在年份的最后一步的终点，按 CoLM 的写法 `(year, 365|366, 86400)`。
fn year_end(start: CalendarTime) -> CalendarTime {
    CalendarTime {
        year: start.year,
        julian_day: if colm_core::is_leap_year(start.year) {
            366
        } else {
            365
        },
        seconds: 86_400,
    }
}

fn calendar_key(time: CalendarTime) -> (i32, u16, u32) {
    (time.year, time.julian_day, time.seconds)
}

/// 换年两侧的时刻（续跑文件名里的日期）。
struct TransitionTimes {
    /// 旧状态所在的时刻（LULCC 年末或回卷点）。
    old: CalendarTime,
    /// 新状态的时刻：换年时与 `old` 相同，回卷时是运行起点。
    new: CalendarTime,
    /// 多遍预热的回卷（upstream-bugs 第 50 条）：换回起始年，一律 SAT，冷启动不落在 `restart/`。
    rewind: bool,
}

struct LulccYears {
    old: i64,
    new: i64,
    /// 过渡这一步写的历史旁车要记下 history 频率。
    history_frequency: colm_hist::schedule::HistoryFrequency,
}

/// 上游 `LulccDriver`（SAT）在两段之间做的事：
///
/// 1. `LulccInitialize`：按新一年的 landdata 整套冷启动（写新年份的常数重启）。这里调同目录的
///    `mkinidata-rs`，namelist 的起始日期改成新年第一天；它顺带写出的冷时间重启只作合并的底本。
/// 2. `REST_LulccTimeVariables`：同单元同类型的 patch 抄回旧状态，写成新年份的续跑。
/// 3. `grid_riverlake_flow_lulcc`：河道状态照旧，只补 `volwater_ucat`。
fn lulcc_transition(
    case: &SpatialCase<'_>,
    years: LulccYears,
    times: TransitionTimes,
    old_dir: &Path,
    target: &Path,
    river: Option<SegmentRiverEnd>,
    old_baseflow: &[f64],
) -> Result<Transition> {
    use colm_runtime::spatial::topology::SpatialTopology;
    let SpatialCase {
        name,
        document,
        out,
        ..
    } = *case;
    let old_label = date_label(times.old);
    let new_label = date_label(times.new);
    let landdata = out.join("landdata");
    let old_topology = SpatialTopology::read(&landdata, i32::try_from(years.old)?)?;
    let new_topology =
        SpatialTopology::read(&landdata, i32::try_from(years.new)?).with_context(|| {
            format!(
                "DEF_USE_LULCC needs the {} landdata; run mksrfdata with DEF_LC_YEAR = {} first",
                years.new, years.new
            )
        })?;
    let restart_root = out.join("restart");
    let scratch = restart_root.join(LULCC_SCRATCH);
    // 冷启动写在哪：换年写进 `restart/`（新年的日期目录本来就是续跑要落的地方）；回卷的冷启动日期
    // 是运行起点，写进 `restart/` 会盖掉初值，放到临时目录。
    let cold_root = if times.rewind {
        scratch.join("rewind-cold")
    } else {
        restart_root.clone()
    };
    // 1. 新一年的冷启动；回卷时就是起始年在运行起点的冷启动，namelist 原样用。
    let mut cold_document = document.clone();
    let cold_fields = if times.rewind {
        Vec::new()
    } else {
        vec![
            ("DEF_simulation_time%start_year", years.new),
            ("DEF_simulation_time%start_month", 1),
            ("DEF_simulation_time%start_day", 1),
            ("DEF_simulation_time%start_sec", 0),
            ("DEF_LC_YEAR", years.new),
        ]
    };
    for (field, value) in cold_fields {
        if cold_document.get(field).is_some() {
            cold_document.set(field, Value::Int(value))?;
        } else {
            cold_document.insert(field, Value::Int(value), "nl_colm")?;
        }
    }
    std::fs::create_dir_all(&scratch)
        .with_context(|| format!("cannot create {}", scratch.display()))?;
    let namelist = scratch.join(format!("mkinidata_lc{:04}.nml", years.new));
    std::fs::write(&namelist, cold_document.to_string())
        .with_context(|| format!("cannot write {}", namelist.display()))?;
    let executable = sibling_executable("mkinidata-rs")?;
    let output = std::process::Command::new(&executable)
        .arg(&namelist)
        .args(["--land-cover", "igbp"])
        .args(
            times
                .rewind
                .then(|| ["--restart-dir".as_ref(), cold_root.as_os_str()])
                .into_iter()
                .flatten(),
        )
        .output()
        .with_context(|| format!("cannot start {}", executable.display()))?;
    ensure!(
        output.status.success(),
        "the LULCC cold start for {} failed:\n{}{}",
        years.new,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    // 2. SAT，逐块（单元不跨块，按块配对与上游按 worker 配对等价）。
    // 回卷没有从后一年到起始年的转移矩阵（mksrfdata 只写上一年到本年的），一律 SAT。
    let mec = (!times.rewind && integer_field(document, "DEF_LULCC_SCHEME")? == 2)
        .then(|| -> Result<_> {
            Ok(colm_init::lulcc_mec::MecOptions {
                plant_hydraulics: logical_field(document, "DEF_USE_PLANTHYDRAULICS")?,
                ozone_stress: logical_field(document, "DEF_USE_OZONESTRESS")?,
                // `MOD_Namelist` 在 van Genuchten 下强开变饱和流，用生效值。
                variably_saturated_flow: case.physics.variably_saturated_flow,
                vegetation_snow: case.physics.vegetation_snow,
                // 用已按 schema 解析好的值（缺省是 Fortran 字面量 `1.0_r8`）。
                snow_cover_exponent: case.physics.snow_cover_exponent,
                campbell_soil: case.physics.hydraulic_model == colm_core::HydraulicModel::Campbell,
            })
        })
        .transpose()?;
    let options = colm_init::lulcc::SatOptions {
        plant_hydraulics: logical_field(document, "DEF_USE_PLANTHYDRAULICS")?,
        ozone_stress: logical_field(document, "DEF_USE_OZONESTRESS")?,
        irrigation: false,
    };
    let const_path = |year: i64, block: &str| {
        restart_root
            .join("const")
            .join(format!("{name}_restart_const_lc{year:04}_{block}.nc"))
    };
    let time_name = |label: &str, year: i64, block: &str| {
        format!("{name}_restart_{label}_lc{year:04}_{block}.nc")
    };
    let old_time_path = |block: &str| {
        old_dir
            .join(&old_label)
            .join(time_name(&old_label, years.old, block))
    };
    // 过渡这一步的历史区间已关（`run_spatial_segment` 核对过），旁车是空窗口。
    // 新年各块的城市标记（`patchtype == 1`），按块顺序拼接；旁车 `urban` 维按块取。
    let new_urban = new_topology
        .blocks
        .iter()
        .map(|(block, _)| -> Result<Vec<bool>> {
            Ok(colm_init::RestartFile::open(const_path(years.new, block))?
                .integers("patchtype")?
                .iter()
                .map(|&kind| kind == 1)
                .collect())
        })
        .collect::<Result<Vec<_>>>()?
        .concat();
    let history_restart = HistoryRestart {
        config: colm_runtime::history_sidecar::SidecarConfig {
            frequency: years.history_frequency,
            urban_run: logical_field(document, "DEF_URBAN_RUN")?,
            urban_patches: new_urban.iter().filter(|&&is_urban| is_urban).count(),
            pft_or_pc: case.physics.use_pft || case.physics.use_pc,
            bgc: false,
            crop: false,
            river_lake_flow: true,
        },
        // 过渡这一步历史区间已关（`window: None`），步数恒为 0，完整性判据用不到。
        time_step_seconds: 0.0,
        window: None,
        material_raw: None,
        urban: new_urban,
    };
    // 输运材料（`remap_land_material_lulcc_state` 的 SAT 形态，不带转移份额）。
    let land_materials = colm_runtime::material::material_set_from_document(document)?
        .filter(|set| set.transport_indices().next().is_some())
        .map(|set| -> Result<_> {
            Ok((set, real_field(document, "DEF_MT_AQUIFER_MIXING_WATER_MM")?))
        })
        .transpose()?;
    // 材料强迫的"最近有效值"缓存（`material_forcing_lulcc_remap`）：默认比值、相态回填
    // 标志（只有它们的雪记忆按可靠来源加权）与旧侧的 `subfrc`。
    let forcing_defaults = match &land_materials {
        Some(_) => colm_runtime::material::MaterialRuntime::from_document(document)?
            .filter(|runtime| runtime.forcing_specs.iter().any(|specs| !specs.is_empty()))
            .map(|runtime| {
                (
                    runtime.precip_ratio.clone(),
                    runtime.vapor_ratio.clone(),
                    colm_runtime::spatial::material_forcing::phase_fill_flags(
                        &runtime.set,
                        &runtime.forcing_specs,
                    ),
                )
            }),
        None => None,
    };
    let old_subfrc = match forcing_defaults {
        Some(_) => Some(
            colm_runtime::spatial::history::ElementGroups::from_topology(&old_topology)?.fractions,
        ),
        None => None,
    };
    // `(DEF_USE_PFT .and. .not. DEF_SOLO_PFT) .or. DEF_FAST_PC`：份额按土壤 patch（第 1 类）归并。
    // `physics.use_pft` 在 PC 下也为真，这里看 namelist 本身；`MOD_Namelist` 在 PFT/LCT 下把
    // `DEF_FAST_PC` 置假、在 PC 下把 `DEF_SOLO_PFT` 置假，生效值照此推出。
    let use_pc = logical_field(document, "DEF_USE_PC")?;
    let fast_pc = use_pc && logical_field(document, "DEF_FAST_PC")?;
    let merge_soil_classes = (logical_field(document, "DEF_USE_PFT")?
        && !logical_field(document, "DEF_SOLO_PFT")?)
        || fast_pc;
    let mut written = Vec::with_capacity(new_topology.blocks.len());
    // `scale_baseflow` 跟着 SAT 配对走（`REST_LulccTimeVariables`，upstream-bugs 第 43 条 vendor 已修）：
    // 配上的新 patch 取旧值，新出现的取 `Opt_Baseflow_init` 的缺省 1。
    ensure!(
        old_baseflow.len() == old_topology.patch_count(),
        "the old year's scale_baseflow has {} values for {} patches",
        old_baseflow.len(),
        old_topology.patch_count()
    );
    let mut new_baseflow = vec![1.0; new_topology.patch_count()];
    let mut previous = vec![None; new_topology.patch_count()];
    for (block, patches) in &new_topology.blocks {
        let cold_path = cold_root
            .join(&new_label)
            .join(time_name(&new_label, years.new, block));
        let cold = colm_init::RestartFile::open(&cold_path)?;
        // PFT/PC：冷启动同时写了 PFT 时间重启，SAT 再逐 PFT 抄旧值（`REST_LulccTimeVariables`）。
        let use_pft = case.physics.use_pft;
        let use_urban = logical_field(document, "DEF_URBAN_RUN")?;
        let cold_pft_path = colm_runtime::pft::pft_restart_path(&cold_path)?;
        let cold_pft = use_pft
            .then(|| colm_init::RestartFile::open(&cold_pft_path))
            .transpose()?;
        std::fs::remove_file(&cold_path)
            .with_context(|| format!("cannot remove {}", cold_path.display()))?;
        if use_pft {
            std::fs::remove_file(&cold_pft_path)
                .with_context(|| format!("cannot remove {}", cold_pft_path.display()))?;
        }
        // 城市：冷启动同时写了城市时间重启，城市 SAT 以它为底。
        let cold_urban_path = lulcc_urban_path(&cold_path)?;
        let cold_urban = use_urban
            .then(|| colm_init::RestartFile::open(&cold_urban_path))
            .transpose()?;
        if use_urban {
            std::fs::remove_file(&cold_urban_path)
                .with_context(|| format!("cannot remove {}", cold_urban_path.display()))?;
        }
        let mut urban_overrides = Vec::new();
        let new_const = colm_init::RestartFile::open(const_path(years.new, block))?;
        let mut pft_overrides = Vec::new();
        let overrides = match old_topology.blocks.iter().find(|(old, _)| old == block) {
            Some((_, old_patches)) => {
                let old_const = colm_init::RestartFile::open(const_path(years.old, block))?;
                let old_time = colm_init::RestartFile::open(old_time_path(block))?;
                let new_element = &new_topology.element[patches.clone()];
                let old_element = &old_topology.element[old_patches.clone()];
                // 城市：每个 patch 的城市类型与城市单元号（两年各自的 `landurban`）。
                let urban_layouts = if use_urban {
                    Some((
                        lulcc_urban_layout(
                            &landdata,
                            years.new,
                            block,
                            new_const.integers("patchtype")?,
                        )?,
                        lulcc_urban_layout(
                            &landdata,
                            years.old,
                            block,
                            old_const.integers("patchtype")?,
                        )?,
                    ))
                } else {
                    None
                };
                let sat = colm_init::lulcc::same_type_assignment(
                    &colm_init::lulcc::SatSide {
                        time: &cold,
                        patch_class: new_const.integers("patchclass")?,
                        element: new_element,
                        urban_class: urban_layouts.as_ref().map(|(new, _)| new.0.as_slice()),
                    },
                    &colm_init::lulcc::SatSide {
                        time: &old_time,
                        patch_class: old_const.integers("patchclass")?,
                        element: old_element,
                        urban_class: urban_layouts.as_ref().map(|(_, old)| old.0.as_slice()),
                    },
                    options,
                )
                .with_context(|| {
                    format!("cannot carry the {} state of block {block} over", years.old)
                })?;
                for (n, o) in colm_init::lulcc::match_patches(
                    &colm_init::lulcc::SatSide {
                        time: &cold,
                        patch_class: new_const.integers("patchclass")?,
                        element: new_element,
                        urban_class: urban_layouts.as_ref().map(|(new, _)| new.0.as_slice()),
                    },
                    &colm_init::lulcc::SatSide {
                        time: &old_time,
                        patch_class: old_const.integers("patchclass")?,
                        element: old_element,
                        urban_class: urban_layouts.as_ref().map(|(_, old)| old.0.as_slice()),
                    },
                )? {
                    new_baseflow[patches.start + n] = old_baseflow[old_patches.start + o];
                    previous[patches.start + n] = Some(old_patches.start + o);
                }
                let mut sat = sat;
                // PFT 常数与区间留给 MEC 的 PFT 尾段用。
                let mut pft_side = None;
                if let Some(cold_pft) = &cold_pft {
                    let old_pft = colm_init::RestartFile::open(
                        colm_runtime::pft::pft_restart_path(&old_time_path(block))?,
                    )?;
                    let pft_const = |year: i64| -> Result<colm_init::RestartFile> {
                        colm_init::RestartFile::open(colm_runtime::pft::pft_restart_path(
                            &const_path(year, block),
                        )?)
                    };
                    let (new_pft_const, old_pft_const) =
                        (pft_const(years.new)?, pft_const(years.old)?);
                    let ranges = |year: i64| {
                        colm_runtime::pft::spatial_pft_ranges(
                            &landdata,
                            i32::try_from(year)?,
                            block,
                            case.physics.land_cover_scheme,
                            false,
                        )
                    };
                    let (new_ranges, old_ranges) = (ranges(years.new)?, ranges(years.old)?);
                    let (pft_sat, ldew) = colm_init::lulcc::pft_same_type_assignment(
                        &colm_init::lulcc::SatSide {
                            time: &cold,
                            patch_class: new_const.integers("patchclass")?,
                            element: new_element,
                            urban_class: None,
                        },
                        &colm_init::lulcc::SatSide {
                            time: &old_time,
                            patch_class: old_const.integers("patchclass")?,
                            element: old_element,
                            urban_class: None,
                        },
                        &colm_init::lulcc::PftSatSide {
                            time: cold_pft,
                            pft_class: new_pft_const.integers("pftclass")?,
                            ranges: &new_ranges,
                            patch_type: new_const.integers("patchtype")?,
                        },
                        &colm_init::lulcc::PftSatSide {
                            time: &old_pft,
                            pft_class: old_pft_const.integers("pftclass")?,
                            ranges: &old_ranges,
                            patch_type: old_const.integers("patchtype")?,
                        },
                        new_pft_const.floats("pftfrac")?,
                        options,
                    )
                    .with_context(|| {
                        format!(
                            "cannot carry the {} PFT state of block {block} over",
                            years.old
                        )
                    })?;
                    pft_overrides = pft_sat;
                    // `ldew(np) = sum(ldew_p*pftfrac)` 覆盖 patch 级照抄来的那个值。
                    let ldew_override = sat
                        .iter_mut()
                        .find(|o| o.name == "ldew")
                        .context("SAT always overrides ldew")?;
                    for (np, value) in ldew {
                        ldew_override.values[np] = value;
                    }
                    pft_side = Some((new_pft_const, new_ranges));
                }
                // 城市（`:863-979`）：同类型同城市类型的单元抄旧城市状态，再按新年的
                // `froof/fgper` 重组 patch 的 `wliq/wice_soisno` 与 `scv`。
                if let (Some(cold_urban), Some((new_urban, old_urban))) =
                    (&cold_urban, &urban_layouts)
                {
                    let old_urban_time =
                        colm_init::RestartFile::open(lulcc_urban_path(&old_time_path(block))?)?;
                    let pairs = colm_init::lulcc::match_patches(
                        &colm_init::lulcc::SatSide {
                            time: &cold,
                            patch_class: new_const.integers("patchclass")?,
                            element: new_element,
                            urban_class: Some(&new_urban.0),
                        },
                        &colm_init::lulcc::SatSide {
                            time: &old_time,
                            patch_class: old_const.integers("patchclass")?,
                            element: old_element,
                            urban_class: Some(&old_urban.0),
                        },
                    )?;
                    let (urban, targets) = colm_init::lulcc::urban_same_type_assignment(
                        &pairs,
                        &colm_init::lulcc::UrbanSide {
                            time: cold_urban,
                            patch_to_urban: &new_urban.1,
                        },
                        &colm_init::lulcc::UrbanSide {
                            time: &old_urban_time,
                            patch_to_urban: &old_urban.1,
                        },
                    )
                    .with_context(|| {
                        format!(
                            "cannot carry the {} urban state of block {block} over",
                            years.old
                        )
                    })?;
                    let urban_const = colm_init::RestartFile::open(lulcc_urban_const_path(
                        &const_path(years.new, block),
                    )?)?;
                    let patch_row = cold.dimension("soilsnow")?;
                    colm_init::lulcc::recompose_urban_patch_water(
                        &targets,
                        &urban,
                        cold_urban,
                        urban_const.floats("WT_ROOF")?,
                        urban_const.floats("WTROAD_PERV")?,
                        &mut sat,
                        patch_row,
                    )?;
                    urban_overrides = urban;
                }
                // MEC 的城市段要旧城市重启与两侧城市布局。
                let old_urban_time = match &urban_layouts {
                    Some(_) => Some(colm_init::RestartFile::open(lulcc_urban_path(
                        &old_time_path(block),
                    )?)?),
                    None => None,
                };
                let urban_const = match &urban_layouts {
                    Some(_) => Some(colm_init::RestartFile::open(lulcc_urban_const_path(
                        &const_path(years.new, block),
                    )?)?),
                    None => None,
                };
                // MEC（`DEF_LULCC_SCHEME = 2`）：SAT 之后按转移份额混合份额有变化的 patch。
                match mec {
                    Some(mec_options) => {
                        let lccpct =
                            read_lulcc_transfer_trace(&landdata, years.new, block, patches.len())?;
                        let pft = match (&cold_pft, &pft_side) {
                            (Some(cold_pft), Some((new_pft_const, new_ranges))) => {
                                Some(colm_init::lulcc_mec::MecPft {
                                    time: cold_pft,
                                    sat: std::mem::take(&mut pft_overrides),
                                    pft_class: new_pft_const.integers("pftclass")?,
                                    pftfrac: new_pft_const.floats("pftfrac")?,
                                    htop: new_pft_const.floats("htop_p")?,
                                    hbot: new_pft_const.floats("hbot_p")?,
                                    ranges: new_ranges,
                                    merge_soil_classes,
                                    fast_pc,
                                })
                            }
                            _ => None,
                        };
                        let urban =
                            match (&cold_urban, &urban_layouts, &old_urban_time, &urban_const) {
                                (
                                    Some(cold_urban),
                                    Some((new_urban, old_urban)),
                                    Some(old_urban_time),
                                    Some(urban_const),
                                ) => Some(colm_init::lulcc_mec::MecUrban {
                                    new_time: cold_urban,
                                    sat: std::mem::take(&mut urban_overrides),
                                    old_time: old_urban_time,
                                    new_class: &new_urban.0,
                                    new_urban: &new_urban.1,
                                    old_class: &old_urban.0,
                                    old_urban: &old_urban.1,
                                    froof: urban_const.floats("WT_ROOF")?,
                                    fgper: urban_const.floats("WTROAD_PERV")?,
                                }),
                                _ => None,
                            };
                        let result = colm_init::lulcc_mec::mass_energy_conserve(
                            &colm_init::lulcc_mec::MecInputs {
                                new_time: &cold,
                                new_const: &new_const,
                                new_element,
                                old_time: &old_time,
                                old_const: &old_const,
                                old_element,
                                lccpct: &lccpct,
                                pft,
                                urban,
                            },
                            sat,
                            mec_options,
                        )
                        .with_context(|| {
                            format!("cannot conserve mass and energy in block {block}")
                        })?;
                        if cold_pft.is_some() {
                            pft_overrides = result.pft;
                        }
                        if cold_urban.is_some() {
                            urban_overrides = result.urban;
                        }
                        result.patch
                    }
                    None => sat,
                }
            }
            None => Vec::new(),
        };
        let path = target
            .join(&new_label)
            .join(time_name(&new_label, years.new, block));
        std::fs::create_dir_all(path.parent().expect("a restart path has a parent"))?;
        cold.write_with(&path, &overrides)?;
        // 合并后的新一年重启就是 `mt_lulcc_host_sync` 眼里的"主机水"。
        let merged = colm_init::RestartFile::open(&path)?;
        if let Some(cold_pft) = &cold_pft {
            cold_pft.write_with(&colm_runtime::pft::pft_restart_path(&path)?, &pft_overrides)?;
        }
        if let Some(cold_urban) = &cold_urban {
            cold_urban.write_with(&lulcc_urban_path(&path)?, &urban_overrides)?;
        }
        if let Some((set, mixing)) = &land_materials {
            let old = match old_topology.blocks.iter().find(|(old, _)| old == block) {
                Some((_, old_patches)) => Some((
                    colm_init::RestartFile::open(const_path(years.old, block))?,
                    colm_init::RestartFile::open(old_time_path(block))?,
                    old_patches.clone(),
                )),
                None => None,
            };
            let states = lulcc_land_materials(
                set,
                *mixing > 0.0 && case.physics.variably_saturated_flow,
                &colm_init::lulcc::SatSide {
                    time: &cold,
                    patch_class: new_const.integers("patchclass")?,
                    element: &new_topology.element[patches.clone()],
                    urban_class: None,
                },
                new_const.integers("patchtype")?,
                &merged,
                old.as_ref()
                    .map(|(old_const, old_time, old_patches)| -> Result<_> {
                        Ok((
                            colm_init::lulcc::SatSide {
                                time: old_time,
                                patch_class: old_const.integers("patchclass")?,
                                element: &old_topology.element[old_patches.clone()],
                                urban_class: None,
                            },
                            old_time,
                        ))
                    })
                    .transpose()?,
                // MEC：`lulcc_inventory_trace`（IGBP LCT 下就是 `lccpct_patches`）与新旧 patch 的物理面积。
                match (mec.is_some(), old.as_ref()) {
                    (true, Some((_, _, old_patches))) => Some(MaterialMec {
                        lccpct: lulcc_inventory_trace(
                            read_lulcc_transfer_trace(&landdata, years.new, block, patches.len())?,
                            merge_soil_classes,
                            fast_pc,
                        )?,
                        new_area: lulcc_patch_areas(&new_topology, patches.clone()),
                        old_area: lulcc_patch_areas(&old_topology, old_patches.clone()),
                    }),
                    _ => None,
                },
                integer_field(document, "DEF_MT_LULCC_ABORT_NBAD")?,
                colm_init::lulcc_host::HostFollowOptions {
                    vegetation_snow: case.physics.vegetation_snow,
                    cold_start: colm_core::material::MaterialColdStart {
                        variably_saturated_flow: case.physics.variably_saturated_flow,
                        aquifer_mixing_water_mm: *mixing,
                    },
                },
            )
            .with_context(|| format!("cannot carry the materials of block {block} over"))?;
            let cache = match (&forcing_defaults, &old, &old_subfrc) {
                (
                    Some((precip_default, vapor_default, phase_fill)),
                    Some((old_const, old_time, old_patches)),
                    Some(subfrc),
                ) => {
                    let nvars = usize::try_from(
                        old_time
                            .integers("mt_forcing_cache_count")?
                            .first()
                            .copied()
                            .unwrap_or(0),
                    )?;
                    let identity = old_time
                        .integers("mt_forcing_cache_identity")?
                        .iter()
                        .map(|&v| i32::try_from(v))
                        .collect::<Result<Vec<_>, _>>()?;
                    let new_class = new_const.integers("patchclass")?;
                    let old_class = old_const.integers("patchclass")?;
                    // `source_class` 把土壤类并进第 1 类，与库存映射是同一条加法链。
                    let lccpct = match mec {
                        Some(_) => Some(lulcc_inventory_trace(
                            read_lulcc_transfer_trace(&landdata, years.new, block, patches.len())?,
                            merge_soil_classes,
                            fast_pc,
                        )?),
                        None => None,
                    };
                    let remap = |old: &[f64], default: &[f64]| {
                        lulcc_forcing_cache(
                            old,
                            default,
                            new_class,
                            &new_topology.element[patches.clone()],
                            old_class,
                            &old_topology.element[old_patches.clone()],
                            &subfrc[old_patches.clone()],
                            lccpct.as_deref(),
                        )
                    };
                    let precip_old = old_time.floats("mt_forcing_precip_last")?;
                    let vapor_old = old_time.floats("mt_forcing_vapor_last")?;
                    // schema 1 的重启没有 `reliable` 行：当时每个有效记录都进记住值，按可靠处理。
                    let schema = old_time
                        .integers("mt_forcing_cache_schema")
                        .ok()
                        .and_then(|values| values.first().copied())
                        .unwrap_or(1);
                    let reliable_old = if schema >= 2 {
                        old_time.floats("mt_forcing_precip_reliable")?.to_vec()
                    } else {
                        vec![1.0; precip_old.len()]
                    };
                    let ns = precip_default.len();
                    // `mt_forcing_lulcc_remap`：只有可靠记录贡献继承来的雪记忆，
                    // 所以先把降水比值乘上可靠性再按面积映射。
                    let mut precip_scaled = precip_old.to_vec();
                    for (slot, value) in precip_scaled.iter_mut().enumerate() {
                        if phase_fill.get(slot % ns).copied().unwrap_or(false) {
                            *value *= reliable_old[slot];
                        }
                    }
                    let mut precip = remap(&precip_scaled, precip_default)?;
                    let vapor = remap(vapor_old, vapor_default)?;
                    let mut reliable = remap(&reliable_old, &vec![0.0; ns])?;
                    // 按可靠来源面积归一化；没有可靠来源的 patch 回到配置默认值。
                    for np in 0..new_class.len() {
                        for (k, &default) in precip_default.iter().enumerate() {
                            if !phase_fill.get(k).copied().unwrap_or(false) {
                                continue;
                            }
                            let slot = np * ns + k;
                            if reliable[slot] > 0.0 {
                                precip[slot] /= reliable[slot];
                                reliable[slot] = 1.0;
                            } else {
                                precip[slot] = default;
                            }
                        }
                    }
                    for value in reliable.iter_mut() {
                        *value = if *value >= 0.5 { 1.0 } else { 0.0 };
                    }
                    Some((nvars, identity, precip, vapor, reliable))
                }
                _ => None,
            };
            let patch_types = new_const
                .integers("patchtype")?
                .iter()
                .map(|&t| i32::try_from(t))
                .collect::<Result<Vec<_>, _>>()?;
            colm_runtime::material::write_land_material_restart(
                &path,
                set,
                &states.iter().collect::<Vec<_>>(),
                *mixing,
                cache
                    .as_ref()
                    .map(|(nvars, identity, precip, vapor, reliable)| {
                        colm_runtime::material::ForcingCache {
                            nvars: *nvars,
                            nmaterials: set.len(),
                            identity: std::sync::Arc::new(identity.clone()),
                            precip,
                            vapor,
                            reliable,
                        }
                    })
                    .as_ref(),
                &colm_runtime::material::RestartStateCheck {
                    wa: merged.floats("wa")?,
                    patch_types: &patch_types,
                    variably_saturated_flow: case.physics.variably_saturated_flow,
                },
            )?;
        }
        // 过渡这一步的历史区间已关，旁车不带材料部分。
        mark_history_restart_with_river(
            &path,
            &history_restart,
            Some(patches.clone()),
            false,
            None,
            times.new,
        )?;
        written.push(path);
    }
    // 合并续跑不留在 `restart/` 时，冷启动建的日期目录空了就收掉。
    if times.rewind {
        std::fs::remove_dir_all(&cold_root)
            .with_context(|| format!("cannot remove {}", cold_root.display()))?;
    } else if target != restart_root.as_path() {
        let _ = std::fs::remove_dir(restart_root.join(&new_label));
    }
    // 3. 河道：网络不变，状态接着用。
    let river = if let Some((mut state, river_materials, sediment)) = river {
        let network = colm_runtime::river::network::RiverNetwork::read(&unit_catchment_file(
            document,
            out,
            i32::try_from(years.new)?,
        )?)?;
        // `grid_riverlake_flow_lulcc`：河道时变量原样保留（上游 hold/restore），堤内蓄量与分汊
        // 路径状态在各自模块里本就不动；之后重建 `volwater_ucat`（有堤单元流域只补堤外可见那份），
        // 开分汊时上一子步水深取当前水深。漫滩回馈与 LULCC 同开上游自己就拒绝。
        let reservoir = if integer_field(document, "DEF_Reservoir_Method")? > 0 {
            Some(
                colm_runtime::river::reservoir::Reservoir::read_with_regional(
                    &colm_init::gridriver::reservoir_parameter_file(
                        Some(&string_field(document, "DEF_ReservoirPara_file")?),
                        Path::new(&string_field(document, "DEF_UnitCatchment_file")?),
                    ),
                    &network,
                    integer_field(document, "DEF_Reservoir_Method")?,
                    regional_catchment(document, out)?.as_deref(),
                )?,
            )
        } else {
            None
        };
        let levee = if logical_field(document, "DEF_USE_LEVEE")? {
            let reservoir_cells = reservoir.as_ref().map_or_else(
                || vec![false; network.len()],
                |r| r.of_catchment.iter().map(Option::is_some).collect(),
            );
            Some(colm_runtime::river::levee::Levee::read(
                &unit_catchment_file(document, out, i32::try_from(years.new)?)?,
                &network,
                &reservoir_cells,
            )?)
        } else {
            None
        };
        colm_runtime::river::rebuild_volwater(&network, &mut state, levee.as_ref());
        if let Some(bif) = state.bifurcation.as_mut() {
            bif.wdsrf_prev.clone_from(&state.wdsrf);
        }
        let path = river_restart_path(target, name, &new_label, years.new);
        colm_runtime::river::restart::write_river_state(
            &path,
            &network,
            &state,
            reservoir.as_ref().map(|r| r.identity()).as_deref(),
            u8::try_from(integer_field(document, "DEF_REST_CompressLevel")?)
                .context("DEF_REST_CompressLevel must fit 0..=9")?,
        )?;
        // 河道材料：上游在内存里原样留着（`grid_riverlake_flow_lulcc` 不碰），续跑照常提交。
        match river_materials.as_ref() {
            Some(materials) => colm_runtime::river::restart::write_river_materials(
                &path,
                &network,
                &mut materials.clone(),
                u8::try_from(integer_field(document, "DEF_REST_CompressLevel")?)
                    .context("DEF_REST_CompressLevel must fit 0..=9")?,
            )?,
            None if material_transport_enabled(document)? => {
                colm_runtime::river::restart::write_empty_river_materials(&path)?;
            }
            None => {}
        }
        // 泥沙同样留在内存里，LULCC 年末重写的河道续跑带着它（`material_lifecycle_route_write_restart`）。
        if let Some(sediment) = sediment.as_ref() {
            sediment.write_restart(
                &path,
                &network,
                u8::try_from(integer_field(document, "DEF_REST_CompressLevel")?)
                    .context("DEF_REST_CompressLevel must fit 0..=9")?,
            )?;
        }
        written.push(path);
        Some((state, river_materials, sediment))
    } else {
        None
    };
    println!(
        "colm-rs: LULCC {} -> {} ({} -> {} patches); wrote {}",
        years.old,
        years.new,
        old_topology.patch_count(),
        new_topology.patch_count(),
        written
            .iter()
            .map(|path| path.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    );
    Ok(Transition {
        baseflow: new_baseflow,
        pairing: previous,
        river,
    })
}

/// 换年的结果：新布局的 `scale_baseflow`、"新 patch → 配上的旧 patch"（全局次序）与换年后的河道状态。
struct Transition {
    baseflow: Vec<f64>,
    pairing: Vec<Option<usize>>,
    river: Option<SegmentRiverEnd>,
}

/// `LulccTransferTraceReadin`：`landdata/lulcc/<year>/lccpct_patches_lcXX_<block>.nc`，
/// `XX = 00..=17`（IGBP），返回每个新 patch 的 `lccpct[ilc]`。
fn read_lulcc_transfer_trace(
    landdata: &Path,
    year: i64,
    block: &str,
    patches: usize,
) -> Result<Vec<Vec<f64>>> {
    const IGBP_CLASSES: usize = 17;
    let mut lccpct = vec![vec![0.0; IGBP_CLASSES + 1]; patches];
    for ilc in 0..=IGBP_CLASSES {
        let path = landdata
            .join("lulcc")
            .join(format!("{year:04}"))
            .join(format!("lccpct_patches_lc{ilc:02}_{block}.nc"));
        let values = netcdf::open(&path)
            .with_context(|| {
                format!(
                    "cannot open {}; DEF_LULCC_SCHEME = 2 needs the transfer trace from mksrfdata",
                    path.display()
                )
            })?
            .variable("lccpct_patches")
            .with_context(|| format!("{} has no lccpct_patches", path.display()))?
            .get_values::<f64, _>(..)?;
        ensure!(
            values.len() == patches,
            "{} has {} patches for a block of {patches}",
            path.display(),
            values.len()
        );
        for (row, value) in lccpct.iter_mut().zip(values) {
            row[ilc] = value;
        }
    }
    Ok(lccpct)
}

/// 与本程序同目录的另一个 Rust 工具（`colm-cli` 找 sidecar 的同一条规则）。
fn sibling_executable(name: &str) -> Result<PathBuf> {
    let file = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_owned()
    };
    let path = std::env::current_exe()
        .context("cannot locate the running colm-rs executable")?
        .parent()
        .context("colm-rs has no parent directory")?
        .join(file);
    ensure!(
        path.is_file(),
        "{} is missing beside colm-rs; DEF_USE_LULCC runs it for each new land-cover year",
        path.display()
    );
    Ok(path)
}

/// 河道续跑文件（不分块）：`<restart>/<date>/<case>_restart_gridriver_<date>_lc<year>.nc`。
fn river_restart_path(restart: &Path, name: &str, label: &str, year: i64) -> PathBuf {
    restart
        .join(label)
        .join(format!("{name}_restart_gridriver_{label}_lc{year:04}.nc"))
}

/// 每个分块各写一份续跑文件（从本块的时间重启复制结构）和它的历史累加器旁车。
#[allow(clippy::too_many_arguments)]
fn write_block_restarts(
    blocks: &[(String, std::ops::Range<usize>)],
    files: &[RestartStateFiles],
    block_identities: &[RestartTemplateIdentity],
    periodic: &[PeriodicRestarts],
    end_time: CalendarTime,
    templates: &[StandardLctRestartTemplate],
    states: &[StandardLctSnowSoilState],
    snapshots: &[RestartSnapshot],
    history: &HistoryRestart,
    river: Option<&colm_runtime::river::RiverModel>,
    write_river_history: bool,
    material_cache: Option<&colm_runtime::material::ForcingCache<'_>>,
    empty_land_material: Option<f64>,
    cdr_checkpoint: Option<(&str, bool)>,
) -> Result<Vec<PathBuf>> {
    // `river_active`：河道 history 累加器（`acctime_ucat`）有值。
    let river_history = river.map(colm_runtime::river::RiverModel::history_for_restart);
    let river_required =
        river_history.is_some_and(|history| history.acctime.iter().any(|&t| t > 0.0));
    // 上游顺序：河道求和（`.river`）先落盘，各块旁车的 `hacc_complete` 才改成 1
    // （`write_sidecar` → `.river` → `complete_history_acc_restart`）。
    // 窗口已完整时两者都不写：`mark_history_restart_with_river` 已经跳过主旁车，
    // 河道旁车是它的一部分（上游 `save_history_acc_restart` 在写 `write_sidecar` 之前返回）。
    let window_closed = history_window_complete(history, end_time)?;
    if let (Some(summed), true, true, false) = (
        river_history,
        river_required,
        write_river_history,
        window_closed,
    ) {
        // `history_river_acc_file`：陆面旁车的基名（不带块后缀）加 `.river`。
        let label = date_label(normalized_day_end(end_time));
        let base = periodic
            .first()
            .context("a spatial run has at least one block")?
            .directory
            .join(&label)
            .join(format!(
                "{}_restart_hist_{label}.nc.river",
                periodic[0].name
            ));
        colm_runtime::river::restart::write_river_history(&base, summed)?;
    }
    let cdr_meta = templates
        .iter()
        .find_map(|t| t.cdr.as_ref().map(|(rt, _)| rt.restart_metadata()));
    let write_block =
        |((_, patches), files): (&(String, std::ops::Range<usize>), &RestartStateFiles),
         identity: Option<&RestartTemplateIdentity>,
         periodic: &PeriodicRestarts|
         -> Result<PathBuf> {
            let path = periodic.path(end_time);
            write_evolved_restart(
                &templates[patches.clone()],
                &states[patches.clone()],
                &snapshots[patches.clone()],
                &files.time,
                &path,
                identity,
            )?;
            append_material_restart(
                &templates[patches.clone()],
                &states[patches.clone()],
                &path,
                material_cache
                    .map(|cache| cache.block(patches.clone()))
                    .as_ref(),
            )?;
            // 开了材料却没有输运材料（例如只有 CH4 provider）：patch 上不挂材料状态，
            // 上游仍提交一份空的陆面材料事务。
            if let Some(mixing) = empty_land_material {
                colm_init::write_empty_land_material_transaction(&path, mixing)?;
            }
            mark_history_restart_with_river(
                &path,
                history,
                Some(patches.clone()),
                river_required,
                sidecar_materials(&templates[patches.clone()], &states[patches.clone()])?.as_ref(),
                end_time,
            )?;
            if let Some((ckpt_id, hist_open)) = cdr_checkpoint {
                write_land_cdr_restart_if_active(
                    &path,
                    &states[patches.clone()],
                    cdr_meta.as_ref(),
                    ckpt_id,
                    hist_open,
                )?;
            }
            Ok(path)
        };
    // 无限制并行写（每 rank 64 线程）实测比串行更慢；但每 rank 4 个写线程在
    // 1 天算例上把 restart 尾巴从约 133 s 降到 110 s，8 线程又回落。默认 4，
    // 可用 `COLM_RESTART_WRITERS=1` 回到串行。
    let writers = std::env::var("COLM_RESTART_WRITERS")
        .ok()
        .and_then(|text| text.parse::<usize>().ok())
        .filter(|&n| n > 1)
        .unwrap_or(4);
    let written = if writers > 1 {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(writers)
            .thread_name(|i| format!("colm-restart-{i}"))
            .build()
            .context("cannot build the restart writer thread pool")?;
        pool.install(|| {
            blocks
                .par_iter()
                .zip(files.par_iter())
                .enumerate()
                .zip(periodic.par_iter())
                .map(|((idx, (block, files)), periodic)| {
                    write_block((block, files), block_identities.get(idx), periodic)
                })
                .collect::<Result<Vec<_>>>()
        })?
    } else {
        blocks
            .iter()
            .zip(files)
            .enumerate()
            .zip(periodic)
            .map(|((idx, (block, files)), periodic)| {
                write_block((block, files), block_identities.get(idx), periodic)
            })
            .collect::<Result<Vec<_>>>()?
    };
    Ok(written)
}

/// 第 `patch` 个 patch 的模板：主/常数重启、PFT 子网格、BGC 与灌溉、月度 LAI、`scale_baseflow`。
///
/// 多作物单点（`MOD_SingleSrfdata.F90:348`）每个 patch 各装一份；patch 之间除强迫外不共享任何东西。
#[allow(clippy::too_many_arguments)] // 单点与空间共用；分块名与 `spatial` 只决定文件名与 LAI 来源
fn assemble_patch(
    document: &Document,
    layout: &colm_case::Layout,
    name: &str,
    files: &RestartStateFiles,
    physics: colm_runtime::assembly::LandPhysicsParameters,
    patch: usize,
    block: &str,
    spatial: bool,
    spatial_patch: Option<SpatialPatch<'_>>,
    cached_bgc_pft_constants: Option<&std::sync::Arc<colm_core::bgc_driver::BgcPftConstants>>,
    baseflow_scale_override: Option<f64>,
) -> Result<StandardLctRestartTemplate> {
    // 两支装配的**断言**不同（一支要求启动时有雪、另一支要求没有），但返回的是同一个
    // 模板类型；运行时只走通用入口（能长雪的那一支），所以这里按启动时的雪列选断言。
    let has_snow = restart_has_snow_column(files, patch)
        .context("cannot tell whether the initial restart carries an active snow column")?;
    let mut template = if has_snow {
        assemble_standard_lct_snow_template(files, patch, physics)
            .context("cannot assemble the snow-bearing standard LCT template")?
    } else {
        assemble_standard_lct_template(files, patch, physics)
            .context("cannot assemble the snow-free standard LCT template")?
    };
    // 空间算例的 PFT 区间是所在单元的；只有土壤 patch 拥有它，其余 patch 没有 PFT。
    let spatial_patch = spatial_patch.map(|mut patch| {
        if template.patch_type != 0 {
            patch.pfts = 0..0;
        }
        patch
    });
    // `DEF_USE_PFT`：土壤 patch 的 PFT 子网格来自同目录的 `*_restart_pft_*` 两份重启。
    // 只有土壤 patch 有 PFT（`patch_pft_s/e`）；湿地等其余 patch 在 PFT 模式下仍走 patch 级 LAI。
    if template.physics.use_pft && template.patch_type == 0 {
        template = template
            .with_pft(
                &colm_runtime::pft::pft_restart_path(&files.constant)?,
                &colm_runtime::pft::pft_restart_path(&files.time)?,
                document,
                spatial_patch.as_ref().map(|patch| patch.pfts.clone()),
            )
            .context("cannot assemble the PFT subgrid")?;
    }
    // `DEF_USE_BGC`：BGC 状态来自四份 BGC 重启，氮沉降来自 `DEF_dir_runtime/ndep`。
    if let Some(switches) = template.physics.bgc {
        let (mut bgc, irrigation) = assemble_bgc(
            document,
            files,
            patch,
            switches,
            spatial_patch.as_ref(),
            cached_bgc_pft_constants,
        )?;
        // `ch4_reactive_init`：注册了 CH4 材料时，BGC 之后跑甲烷（单点内核没有网格河湖汇流）。
        // 空间内核编进了网格河湖（`routing`/`hybrid` 可用），单点内核没有。
        if let Some(setup) =
            colm_runtime::methane::setup_from_document(document, spatial_patch.is_some())?
        {
            let constant = colm_init::RestartFile::open_cached(&files.constant)?;
            let slpratio = *constant
                .floats("slpratio")?
                .get(patch)
                .context("the constant restart has no slpratio for this patch")?;
            let soil = |name: &str| -> Result<Vec<f64>> {
                bgc.statics
                    .soil
                    .iter()
                    .find(|(field, _)| *field == name)
                    .map(|(_, values)| values.clone())
                    .with_context(|| format!("the BGC statics have no {name}"))
            };
            let site = colm_runtime::methane::site(
                template.patch_type,
                bgc.statics.patchclass,
                bgc.statics.patchlatr,
                slpratio,
                &template.root_fraction,
                &bgc.statics.z_soi,
                &bgc.statics.dz_soi,
                &bgc.statics.zi_soi,
                &soil("bsw")?,
                &soil("porsl")?,
                bgc.initial.constants.organic_max,
                template.physics.wetland_water_capacity_mm,
            )?;
            // `ch4_reactive_read_restart`：时间重启里有甲烷事务就续跑，否则冷启动。
            let time = colm_init::RestartFile::open_cached(&files.time)?;
            match colm_runtime::methane::read_restart(&time, patch, template.patch_type, &setup)
                .with_context(|| {
                    format!("cannot read the methane state of {}", files.time.display())
                })? {
                Some(restarted) => {
                    bgc.initial.methane = Some(Box::new(restarted.patch));
                    bgc.initial.methane_acc = restarted.accumulator;
                }
                None => {
                    let mut cold = colm_core::methane::driver::MethanePatch::cold(&setup.params);
                    // `initialize_methane_lake_soilc_from_surface`：冷启动的湖泊 patch 从常数重启的
                    // `lake_soilc_srf`（mkinidata 按有机质密度算的沉积碳）起步，缺了就停。
                    if template.patch_type == 4 && setup.params.methane.allowlakeprod {
                        let nl = colm_core::methane::physics::NL_SOIL;
                        let srf = constant
                            .layer_column("lake_soilc_srf", patch, nl)
                            .context("lake CH4 initialization requires lake_soilc surface data")?;
                        let invalid = |x: &f64| x.is_nan() || x.abs() >= 0.5e36 || *x < 0.0;
                        ensure!(
                            !srf.iter().any(invalid) && srf.iter().sum::<f64>() > 1.0e-12,
                            "lake CH4 production requires positive finite lake_soilc for every \
                             initialized lake patch"
                        );
                        for (target, value) in cold.lake_soilc.iter_mut().zip(&srf) {
                            *target = value.max(0.0);
                        }
                    }
                    bgc.initial.methane = Some(Box::new(cold));
                }
            }
            bgc.methane = Some((setup, site));
        }
        template = template
            .with_bgc(bgc)
            .context("cannot assemble the BGC state")?;
        // `DEF_USE_IRRIGATION`：时间重启里的灌溉量，叠上 `CROP_readin` 读的灌溉方式（与配水比例）。
        // 需水（`bgc_driver`）与施灌（`CalIrrigationApplicationFluxes`）都只在 `patchtype == 0` 上跑；
        // 其余 patch 只挂冻结的状态（history 照样逐 patch 累加）。
        if let Some(readin) = irrigation {
            let mut state = colm_runtime::irrigation::initial_state(
                &colm_init::RestartFile::open_cached(&files.time)?,
                patch,
                readin,
            )?;
            if let Some(pft) = template.snow_state().energy.pft.as_ref() {
                let fractions: Vec<f64> = pft.parameters.iter().map(|p| p.fraction).collect();
                state.dominant_pft = colm_core::dominant_irrigation_pft(&fractions);
            }
            template = if template.patch_type == 0 {
                template.with_irrigation(state)
            } else {
                template.with_frozen_irrigation(state)
            }
            .context("cannot assemble the irrigation state")?;
        }
    }
    if template.patch_type != 0 {
        template.physics.irrigation = None;
    }
    ensure!(
        template.physics.irrigation.is_none() || template.irrigation.is_some(),
        "DEF_USE_IRRIGATION is verified only on CROP BGC soil patches"
    );
    // `DEF_LAI_MONTHLY` 打开时每月重读 LAI（`CoLM.F90:595-605`）。**不装就等于关门**：
    // 跨月的运行会从第二个月起一直用第一天的叶面积，而且不会报错。
    // 空间算例的逐月 LAI 读 `landdata/LAI/<year>/` 的分块向量（`LAI_readin` 的非单点支）。
    if logical_field(document, "DEF_LAI_MONTHLY")? && spatial {
        let year = |key: &str| -> Result<i32> {
            i32::try_from(integer_field(document, key)?)
                .with_context(|| format!("{key} does not fit an i32"))
        };
        // PFT 土壤 patch：`LAI/SAI_patches` 给 patch、`LAI/SAI_pfts` 给 PFT（`MOD_LAIReadin.F90:192-232`）。
        if template.pft.is_some() {
            template = template.with_pft_grid_monthly_leaf_area_index(
                &layout.out().join(name).join("landdata"),
                block,
                logical_field(document, "DEF_LAI_CHANGE_YEARLY")?,
                year("DEF_LC_YEAR")?,
                (year("DEF_LAI_START_YEAR")?, year("DEF_LAI_END_YEAR")?),
            )?;
        }
        // LAI 反馈（PFT/PC 构建）：`LAI_readin` 只读 `SAI_patches`。
        let feedback = (template.physics.use_pft || template.physics.use_pc)
            && template.physics.bgc.is_some_and(|bgc| bgc.laifeedback);
        // 城市 patch 走 `UrbanLAI_readin`（`CoLM.F90:637`）：树冠 LAI/SAI 按城市单元读。
        let urban_unit = template.urban.as_ref().map(|urban| urban.urban_index);
        template = template.with_monthly_leaf_area_index(if let Some(unit) = urban_unit {
            MonthlyLeafAreaIndex::read_urban_grid(
                layout.out().join(name).join("landdata"),
                block,
                unit,
                logical_field(document, "DEF_LAI_CHANGE_YEARLY")?,
                year("DEF_LC_YEAR")?,
                (year("DEF_LAI_START_YEAR")?, year("DEF_LAI_END_YEAR")?),
            )
        } else {
            MonthlyLeafAreaIndex::read_grid(
                layout.out().join(name).join("landdata"),
                block,
                patch,
                logical_field(document, "DEF_LAI_CHANGE_YEARLY")?,
                year("DEF_LC_YEAR")?,
                (year("DEF_LAI_START_YEAR")?, year("DEF_LAI_END_YEAR")?),
                !feedback,
            )
        });
    }
    if logical_field(document, "DEF_LAI_MONTHLY")? && !spatial {
        let path = layout.out().join(name).join("landdata/srfdata.nc");
        ensure!(
            path.is_file(),
            "{} is missing; run mksrfdata for this case before a DEF_LAI_MONTHLY run",
            path.display()
        );
        let change_yearly = logical_field(document, "DEF_LAI_CHANGE_YEARLY")?;
        let land_cover_year = i32::try_from(integer_field(document, "DEF_LC_YEAR")?)
            .context("DEF_LC_YEAR does not fit an i32")?;
        if template.urban.is_some() {
            // 城市 patch 走 `UrbanLAI_readin`（读 `TREE_LAI`/`TREE_SAI`）。
            let year = |key: &str| -> Result<i32> {
                i32::try_from(integer_field(document, key)?)
                    .with_context(|| format!("{key} does not fit an i32"))
            };
            template = template.with_monthly_leaf_area_index(MonthlyLeafAreaIndex::read_urban(
                &path,
                change_yearly,
                land_cover_year,
                year("DEF_LAI_START_YEAR")?,
                year("DEF_LAI_END_YEAR")?,
            )?);
        } else if template.pft.is_some() {
            // `LAI_readin` 的 PFT 段：逐 PFT 读 `LAI_pfts_monthly`，patch 值取聚合。
            let year = |key: &str| -> Result<i32> {
                i32::try_from(integer_field(document, key)?)
                    .with_context(|| format!("{key} does not fit an i32"))
            };
            template = template.with_pft_monthly_leaf_area_index(
                &path,
                logical_field(document, "USE_SITE_LAI")?,
                change_yearly,
                land_cover_year,
                (year("DEF_LAI_START_YEAR")?, year("DEF_LAI_END_YEAR")?),
            )?;
        } else if logical_field(document, "DEF_URBAN_RUN")? {
            // 城市单点里的非城市 patch：`LAI_readin` 的单点分支被 `.not. DEF_URBAN_RUN`
            // 整个跳过，`tlai`/`tsai` 保持重启值 —— 不装读取器就是这个行为。
        } else {
            template = template.with_monthly_leaf_area_index(MonthlyLeafAreaIndex::read(
                &path,
                logical_field(document, "USE_SITE_LAI")?,
                change_yearly,
                land_cover_year,
            )?);
        }
    }

    // `scale_baseflow`：上游 `Opt_Baseflow_init` 从
    // `DEF_dir_restart/ParaOpt/<case>_baseflow.nc` 读一个长度 `landpatch` 的向量，
    // 文件或变量缺失时取 `defval = 1.`（`MOD_Opt_Baseflow.F90:37-38`）。
    // 它直接乘在 `rsubst`/`rsub` 上，参数标定过的算例差别是物理量级的。
    let baseflow_scale = match baseflow_scale_override {
        Some(scale) => scale,
        None => read_baseflow_scale(layout, name, patch, block)?,
    };
    template = template.with_baseflow_scale(baseflow_scale);
    // `DEF_USE_OZONEDATA` 与 `DEF_USE_SatelliteEmissivity` 共用的定位器：
    // 单点取站点所在格，空间按 patch 的像元面积加权。
    let build_locator = || -> Result<colm_runtime::bgc_step::Locator<'_>> {
        if let Some(spatial) = spatial_patch.as_ref() {
            return Ok(colm_runtime::bgc_step::Locator::Patch {
                pixel: spatial.pixel,
                cells: spatial.cells,
                shared_fraction: spatial.shared_fraction,
            });
        }
        let constant = colm_init::RestartFile::open_cached(&files.constant)?;
        let degrees = |field: &str| -> Result<f64> {
            let radians = *constant.floats(field)?.get(patch).with_context(|| {
                format!("the constant restart has no {field} for patch {patch}")
            })?;
            Ok(radians * 180.0 / std::f64::consts::PI)
        };
        Ok(colm_runtime::bgc_step::Locator::Site {
            latitude_deg: degrees("patchlatr")?,
            longitude_deg: degrees("patchlonr")?,
        })
    };
    // `DEF_USE_OZONEDATA`：`init_ozone_data(sdate)` 读起始那一档，之后每跨 3 小时档换一次。
    if template.physics.ozone.is_some_and(|ozone| ozone.use_data) {
        let locator = build_locator()?;
        if let Some((source, initial)) =
            colm_runtime::ozone::init_ozone_data(document, &template.physics, locator)?
        {
            template = template.with_ozone_source(source, initial)?;
        }
    }
    // `DEF_USE_SNICAR`：`SnowOptics_init`/`SnowAge_init` 读 `DEF_dir_runtime/snicar/` 下的两张表。
    if template.physics.snicar {
        let tables = colm_init::SnicarInitialization::from_document(document)?
            .context("DEF_USE_SNICAR is on but its tables were not loaded")?;
        // `AerosolDepInit`：单点取含站点的那一格，空间按斑块与源格的重叠面积加权。
        let aerosol = if template.physics.aerosol_readin {
            let locator = build_locator()?;
            Some(colm_runtime::aerosol::AerosolSource::open(
                std::path::Path::new(&string_field(document, "DEF_dir_runtime")?),
                locator,
                template.physics.aerosol_climatology,
            )?)
        } else {
            None
        };
        template = template.with_snicar_tables(std::sync::Arc::new(tables), aerosol);
    }
    if template.physics.satellite_emissivity {
        let locator = build_locator()?;
        let source = colm_runtime::emissivity::EmissivitySource::open(
            std::path::Path::new(&string_field(document, "DEF_dir_runtime")?),
            locator,
        )?;
        template = template.with_emissivity_source(source);
    }
    Ok(template)
}

/// `DEF_USE_BGC` 的运行期：BGC 重启、PFT 常数、BGC 用的静态量与氮沉降。
fn assemble_bgc(
    document: &Document,
    files: &RestartStateFiles,
    patch: usize,
    switches: colm_core::bgc_driver::BgcSwitches,
    spatial_patch: Option<&SpatialPatch<'_>>,
    cached_bgc_pft_constants: Option<&std::sync::Arc<colm_core::bgc_driver::BgcPftConstants>>,
) -> Result<(
    colm_runtime::bgc_step::BgcRuntime,
    Option<colm_runtime::irrigation::IrrigationReadin>,
)> {
    // 各份 BGC 重启切出本 patch 与它的 PFT 区间（`colm_runtime::pft::open_patch`）。
    let pft_constant = colm_runtime::pft::pft_restart_path(&files.constant)?;
    let (patches, pfts) = {
        colm_runtime::pft::patch_and_pft_counts(&colm_init::RestartFile::open_cached(
            &pft_constant,
        )?)?
    };
    let pft_time = colm_runtime::pft::pft_restart_path(&files.time)?;
    let mut initial = colm_runtime::bgc::BgcTemplate::read(
        &files.constant,
        &files.time,
        &pft_time,
        patch,
        patches,
        pfts,
        spatial_patch.map(|patch| patch.pfts.clone()),
    )?
    .initial;
    let layers = initial.dims.nl_soil;
    // `MOD_Namelist.F90:1901`：单点构建把 `DEF_TOPMOD_method` 强制为 0。
    let switches = colm_core::bgc_driver::BgcSwitches {
        topmod_method: if spatial_patch.is_some() {
            switches.topmod_method
        } else {
            0
        },
        ..switches
    };
    let statics = colm_runtime::bgc_step::BgcStatics::read(&files.constant, patch, layers)?;
    let runtime_dir = std::path::PathBuf::from(string_field(document, "DEF_dir_runtime")?);
    let degrees = |radians: f64| radians * 180.0 / std::f64::consts::PI;
    // 驱动数据的取值位置：单点取站点所在格，空间按 patch 的像元面积加权（`build_arealweighted`）。
    let locator = match spatial_patch {
        Some(patch) => colm_runtime::bgc_step::Locator::Patch {
            pixel: patch.pixel,
            cells: patch.cells,
            shared_fraction: patch.shared_fraction,
        },
        None => colm_runtime::bgc_step::Locator::Site {
            latitude_deg: degrees(statics.patchlatr),
            longitude_deg: degrees(statics.patchlonr),
        },
    };
    // `CROP_readin`（`CoLM.F90:442`）：启动时覆盖作物的播种日与施肥量（与灌溉方式）。
    let mut irrigation = None;
    if switches.crop {
        let pft_file = match spatial_patch {
            Some(spatial) => colm_init::RestartFile::open_cached(&pft_constant)?
                .select_patch(patch, spatial.pfts.clone())?,
            None => colm_runtime::pft::open_patch(&pft_constant, patch, patches, pfts)?,
        };
        let classes = pft_file
            .integers("pftclass")?
            .iter()
            .map(|&class| i32::try_from(class))
            .collect::<Result<Vec<_>, _>>()?;
        irrigation = colm_runtime::bgc_step::crop_readin(
            &mut initial,
            &classes,
            real_field(document, "DEF_TUNING_CROP_PLANTING_DAY")?,
            switches,
            colm_runtime::bgc_step::CropReadinData {
                runtime_dir: &runtime_dir,
                patch: locator,
                // 空间：每个 PFT 按自己的像元（`landpft` 的 `ipxstt/ipxend/pctshared`）映射；单点同站点。
                pfts: match spatial_patch {
                    Some(spatial) => spatial
                        .pft_cells
                        .iter()
                        .zip(spatial.pft_shared)
                        .map(|(cells, &shared)| colm_runtime::bgc_step::Locator::Patch {
                            pixel: spatial.pixel,
                            cells,
                            shared_fraction: shared,
                        })
                        .collect(),
                    None => vec![locator; classes.len()],
                },
                fert_source: integer_field(document, "DEF_FERT_SOURCE")?,
                irrigation_allocation: i32::try_from(integer_field(
                    document,
                    "DEF_IRRIGATION_ALLOCATION",
                )?)?,
            },
        )?;
    }
    // `DEF_NDEP_FREQUENCY`：1 年度、2 月度；其余值上游 `CoLM_stop`（`CoLM.F90:425-428`）。
    let monthly_ndep = match integer_field(document, "DEF_NDEP_FREQUENCY")? {
        1 => false,
        2 => true,
        other => bail!("DEF_NDEP_FREQUENCY should be only 1-2, got {other} (upstream stops)"),
    };
    let ndep = colm_runtime::bgc_step::NdepSource::open(
        &runtime_dir,
        locator,
        logical_field(document, "DEF_USE_PN")?,
        monthly_ndep,
    )?;
    // `init_ndep_data_*(s_year, …)`、`init_fire_data(s_year)`：namelist 的起始年。上游原来用
    // `sdate(1)`（经过 `adj2end`，00:00 的 1 月 1 日起步算上一年），只有开材料时读 `s_year`；
    // vendor 已解耦成一律读 `s_year`。
    let ndep_start_year =
        i32::try_from(integer_field(document, "DEF_simulation_time%start_year")?)?;
    let month = integer_field(document, "DEF_simulation_time%start_month")?;
    let deltim = real_field(document, "DEF_simulation_time%timestep")?;
    // `init_nitrif_data(ststamp)`：起始时刻（未经 adj2end）所在的月。
    let nitrif = if switches.nitrif {
        Some((
            colm_runtime::bgc_step::NitrifSource::open(&runtime_dir, locator, layers)?,
            u8::try_from(month).context("DEF_simulation_time%start_month is not a month")?,
        ))
    } else {
        None
    };
    // `init_fire_data`：`DEF_dir_runtime/fire/` 的静态场与逐年人口密度、3 小时闪电。
    let fire = if switches.fire {
        Some(colm_runtime::bgc_step::FireSource::open(
            &runtime_dir,
            locator,
        )?)
    } else {
        None
    };
    let pft_constants = match cached_bgc_pft_constants {
        Some(cached) => std::sync::Arc::clone(cached),
        None => std::sync::Arc::new(colm_runtime::bgc::bgc_pft_constants(document)?),
    };
    colm_runtime::bgc_step::BgcRuntime::new(
        initial,
        pft_constants,
        switches,
        statics,
        colm_runtime::bgc_step::BgcDataSources {
            ndep,
            ndep_start_year,
            ndep_start_month: u8::try_from(month)
                .context("DEF_simulation_time%start_month is not a month")?,
            nitrif,
            fire,
        },
        deltim,
    )
    .map(|runtime| (runtime, irrigation))
}

struct RunSummary {
    steps: usize,
    /// `None` 表示这份算例没开 history（`DEF_HIST_FREQ = 'none'`）。
    history_files: Option<usize>,
}

/// 积雪分支：同一个窗口，内核换成 `standard_lct_snow_soil_step`，
/// 续跑写出多带雪段与四个雪标量。
#[allow(clippy::too_many_arguments)]
fn run_snow(
    runtime: &mut PointRuntime,
    templates: &[StandardLctRestartTemplate],
    restart_in: &Path,
    restart_in_identity: Option<&RestartTemplateIdentity>,
    restart_out: &Path,
    periodic: Option<&PeriodicRestarts>,
    session: Option<HistorySession>,
    history_restart: &HistoryRestart,
    run_end: CalendarTime,
    mut cdr_history: Option<&mut colm_runtime::cdr_io::CdrHistoryAccumulator>,
) -> Result<RunSummary> {
    let dt_s = templates
        .first()
        .map_or(1800.0, |template| template.physics.timestep_seconds);
    let cdr_meta = templates
        .iter()
        .find_map(|t| t.cdr.as_ref().map(|(rt, _)| rt.restart_metadata()));
    let mut states: Vec<StandardLctSnowSoilState> = templates
        .iter()
        .map(StandardLctRestartTemplate::snow_state)
        .collect();
    // `smp`/`hk` 与表面诊断量只出现在步输出里（`intent(out)`），而续跑要写它们。
    let mut last: Option<Vec<RestartSnapshot>> = None;
    let mut on_step = |step: colm_runtime::PointRuntimeStep,
                       states: &[StandardLctSnowSoilState],
                       outputs: &[PatchStepOutput<'_>]|
     -> Result<()> {
        let snapshots = states
            .iter()
            .zip(outputs)
            .map(|(state, output)| {
                let mut snapshot =
                    RestartSnapshot::new(state, *output, step.surface_cosine_zenith)?;
                snapshot.lai_refreshed = step.clock.update_lai;
                Ok(snapshot)
            })
            .collect::<Result<Vec<_>>>()?;
        let mut snapshots = snapshots;
        if let Some(previous) = &last {
            for (snapshot, previous) in snapshots.iter_mut().zip(previous) {
                snapshot.diagnostics.carry_forward(&previous.diagnostics);
            }
        }
        if let Some(cdr_hist) = cdr_history.as_deref_mut() {
            cdr_hist.push_step(
                step.clock.end_time,
                dt_s,
                step.clock.is_spinup,
                templates,
                states,
                None,
            )?;
        }
        // `save_to_restart`（`CoLM.F90:664`）：每个 `DEF_WRST_FREQ` 周期末、以及预热期
        // 每年末写一次 `WRITE_TimeVariables`。窗口终点那一次由循环结束后的写出负责。
        if let Some(periodic) = periodic {
            if step.clock.write_restart {
                let path = periodic.path(step.clock.end_time);
                if path != restart_out {
                    write_single_point_checkpoint(
                        templates,
                        states,
                        &snapshots,
                        restart_in,
                        restart_in_identity,
                        &path,
                        history_restart,
                        step.clock.end_time,
                        cdr_meta.as_ref(),
                        cdr_history.as_deref(),
                    )?;
                }
            }
        }
        last = Some(snapshots);
        Ok(())
    };
    let (steps, history_files) = match session {
        Some(mut session) => {
            let outcome = runtime.run_restart_standard_lct_snow_with_history(
                templates,
                &mut states,
                &mut session,
                &mut on_step,
            )?;
            (outcome.steps, Some(outcome.files.len()))
        }
        None => (
            runtime.run_restart_standard_lct_snow(templates, &mut states, &mut on_step)?,
            None,
        ),
    };
    let last = last.context(NO_STEP)?;
    write_single_point_checkpoint(
        templates,
        &states,
        &last,
        restart_in,
        restart_in_identity,
        restart_out,
        history_restart,
        run_end,
        cdr_meta.as_ref(),
        cdr_history.as_deref(),
    )?;
    Ok(RunSummary {
        steps,
        history_files,
    })
}

#[allow(clippy::too_many_arguments)]
fn write_single_point_checkpoint(
    templates: &[StandardLctRestartTemplate],
    states: &[StandardLctSnowSoilState],
    snapshots: &[RestartSnapshot],
    restart_in: &Path,
    restart_in_identity: Option<&RestartTemplateIdentity>,
    restart_out: &Path,
    history_restart: &HistoryRestart,
    end_time: CalendarTime,
    cdr_meta: Option<&colm_runtime::cdr_io::CdrRestartMeta>,
    cdr_history: Option<&colm_runtime::cdr_io::CdrHistoryAccumulator>,
) -> Result<()> {
    let has_soil_cdr = states.iter().any(|s| s.cdr.is_some());
    let hist_snap = cdr_history.and_then(|h| h.snapshot_window());
    let ckpt_id = has_soil_cdr.then(colm_runtime::cdr_io::new_cdr_checkpoint_id);
    let cdr_stage = has_soil_cdr || cdr_history.is_some();
    let final_parent = restart_out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = restart_out
        .file_name()
        .context("single-point restart output path has no filename")?;
    let stage_id = ckpt_id
        .clone()
        .unwrap_or_else(colm_runtime::cdr_io::new_cdr_checkpoint_id);
    let mut stage = StagedCheckpointDir::new(final_parent.join(format!(".cdr-stage-{stage_id}")))?;
    let staged_path = stage.path().join(file_name);
    write_evolved_restart(
        templates,
        states,
        snapshots,
        restart_in,
        &staged_path,
        restart_in_identity,
    )?;
    append_material_restart(templates, states, &staged_path, None)?;
    mark_history_restart(
        &staged_path,
        history_restart,
        sidecar_materials(templates, states)?.as_ref(),
        end_time,
    )?;
    if let Some(id) = ckpt_id.as_deref() {
        write_land_cdr_restart_if_active(&staged_path, states, cdr_meta, id, hist_snap.is_some())?;
    }
    let mut staged_win_path = None;
    if cdr_history.is_some() {
        let win_path = colm_runtime::cdr_io::cdr_hist_restart_sidecar_path(&staged_path)?;
        colm_runtime::cdr_io::write_cdr_hist_window(
            &win_path,
            hist_snap.as_ref(),
            ckpt_id.as_deref(),
        )?;
        staged_win_path = Some(win_path);
    }
    if cdr_stage {
        verify_staged_cdr_checkpoint(
            std::slice::from_ref(&staged_path),
            &[has_soil_cdr],
            None,
            false,
            staged_win_path.as_deref(),
            ckpt_id.as_deref(),
            hist_snap.is_some(),
        )?;
    }
    let mut stale_names = Vec::new();
    if hist_snap.is_none() {
        if let Some(wp) = staged_win_path.as_ref().and_then(|p| p.file_name()) {
            stale_names.push(wp.to_os_string());
        }
    }
    let stage_dir = stage.path().to_path_buf();
    publish_staged_checkpoint_dir(&stage_dir, final_parent, &[staged_path], &stale_names)?;
    let _ = std::fs::remove_dir(&stage_dir);
    stage.disarm();
    Ok(())
}

/// `write_material_restart_all`：有输运材料时把材料事务追加进刚写好的陆面续跑文件。
/// `land_material_init`：给一份续跑文件里的各 patch 挂上材料状态。续跑里的材料事务可用就读
/// （`template.patch` 是该文件里的行，`count` 是行数），否则按水量冷启动。
fn attach_land_materials(
    material: &std::sync::Arc<colm_runtime::material::MaterialRuntime>,
    templates: Vec<StandardLctRestartTemplate>,
    restart: &colm_init::RestartFile,
    count: usize,
) -> Result<Vec<StandardLctRestartTemplate>> {
    // 整块材料重启一次性读入（O(N)），避免在每个 patch 内重复解压整块 NetCDF（O(N²)）。
    let mut restored: Option<Vec<Option<colm_core::material::PatchMaterialState>>> =
        colm_runtime::material::read_land_material_restart(restart, &material.set, count)?
            .map(|states| states.into_iter().map(Some).collect());
    templates
        .into_iter()
        .map(|template| {
            let initial = if let Some(states) = restored.as_mut() {
                let patch = template.patch;
                states
                    .get_mut(patch)
                    .and_then(Option::take)
                    .with_context(|| {
                        format!(
                            "material restart patch {patch} is out of bounds (count={count}) or duplicated"
                        )
                    })?
            } else {
                let state = template.snow_state();
                let wliq = colm_core::material::step::pack_soisno(
                    &state.snow.liquid_water_kg_m2,
                    &state.soil_water.liquid_water_kg_m2,
                );
                let wice = colm_core::material::step::pack_soisno(
                    &state.snow.ice_water_kg_m2,
                    &state.soil_water.ice_water_kg_m2,
                );
                material.cold_start_state(colm_core::material::WaterInventory {
                    patch_type: template.patch_type,
                    ldew_rain: state.energy.leaf.canopy_water.rain_mm,
                    ldew_snow: state.energy.leaf.canopy_water.snow_mm,
                    wliq_soisno: &wliq,
                    wice_soisno: &wice,
                    wa: state.soil_water.aquifer_water_mm,
                    wdsrf: state.soil_water.surface_water_mm,
                    wetwat: state.soil_water.wetland_water_mm,
                    scv: state.snow.water_equivalent_kg_m2,
                    waterstorage: state.irrigation.as_ref().map(|irr| irr.water_storage_mm),
                })?
            };
            template.with_material(std::sync::Arc::clone(material), initial)
        })
        .collect()
}

fn load_land_cdr_sidecar_if_needed(
    restart_path: Option<&Path>,
    has_soil_patch: bool,
    seed_aqueous_pools: bool,
    cdr_runtime: &colm_runtime::cdr::CdrRuntime,
    expected_patches: usize,
) -> Result<Option<Vec<Option<colm_core::cdr::ErwPatchState>>>> {
    if !has_soil_patch {
        return Ok(None);
    }
    let Some(path) = restart_path else {
        return Ok(None);
    };
    let sidecar = colm_runtime::cdr_io::cdr_restart_sidecar_path(path)?;
    let main_checkpoint_id = colm_runtime::cdr_io::read_restart_checkpoint_id(path)?;
    let main_checkpoint_member = colm_runtime::cdr_io::read_restart_checkpoint_member(path)?;
    let expected_member = colm_runtime::cdr_io::land_checkpoint_member(path)?;

    if seed_aqueous_pools {
        ensure!(
            !sidecar.is_file()
                && main_checkpoint_id.is_none()
                && main_checkpoint_member.is_none(),
            "restart {} did not restore CDR aqueous tracers (e.g. material descriptors changed), refusing to mix newly initialized aqueous pools with existing CDR checkpoint/sidecar {}",
            path.display(),
            sidecar.display()
        );
        return Ok(None);
    }

    ensure!(
        sidecar.is_file(),
        "restart {} already contains CDR aqueous tracers, but required CDR sidecar {} is missing",
        path.display(),
        sidecar.display()
    );
    let expected_id = main_checkpoint_id.with_context(|| {
        format!(
            "restart {} is missing required cdr_checkpoint_id attribute to verify CDR sidecar {}",
            path.display(),
            sidecar.display()
        )
    })?;
    let main_member = main_checkpoint_member.as_deref().with_context(|| {
        format!(
            "restart {} is missing required cdr_checkpoint_member attribute to verify CDR sidecar {}",
            path.display(),
            sidecar.display()
        )
    })?;
    ensure!(
        main_member == expected_member,
        "checkpoint member mismatch for land restart {}: expected {expected_member}, found {main_member}; refusing swapped member restart",
        path.display()
    );
    let data = colm_runtime::cdr_io::read_cdr_restart(&sidecar)?;
    let sidecar_id = data.checkpoint_id.as_deref().with_context(|| {
        format!(
            "CDR sidecar {} is missing required cdr_checkpoint_id attribute",
            sidecar.display()
        )
    })?;
    ensure!(
        expected_id == sidecar_id,
        "checkpoint ID mismatch between restart {} ({expected_id}) and CDR sidecar {} ({sidecar_id}); refusing to mix states from different checkpoints",
        path.display(),
        sidecar.display()
    );
    let sidecar_member = data.checkpoint_member.as_deref().with_context(|| {
        format!(
            "CDR sidecar {} is missing required cdr_checkpoint_member attribute",
            sidecar.display()
        )
    })?;
    ensure!(
        sidecar_member == expected_member && sidecar_member == main_member,
        "checkpoint member mismatch between restart {} ({main_member}) and CDR sidecar {} ({sidecar_member}); refusing swapped block sidecar",
        path.display(),
        sidecar.display()
    );
    let meta = data.meta.as_ref().with_context(|| {
        format!(
            "CDR sidecar {} is missing feedstock metadata",
            sidecar.display()
        )
    })?;
    cdr_runtime.validate_restart_meta(meta)?;
    if let Some(land) = &data.land {
        ensure!(
            land.len() == expected_patches,
            "CDR sidecar {} holds {} patches, expected {}",
            sidecar.display(),
            land.len(),
            expected_patches
        );
    } else {
        bail!(
            "CDR sidecar {} has no land ERW state even though restart {} carries CDR aqueous tracers",
            sidecar.display(),
            path.display()
        );
    }
    Ok(data.land)
}

fn attach_land_cdr(
    cdr_runtime: &std::sync::Arc<colm_runtime::cdr::CdrRuntime>,
    mut templates: Vec<StandardLctRestartTemplate>,
    restart_path: Option<&Path>,
    seed_aqueous_pools: bool,
    atm_pco2_atm: f64,
) -> Result<Vec<StandardLctRestartTemplate>> {
    let has_soil_patch = templates.iter().any(|t| t.patch_type == 0);
    if !has_soil_patch {
        return Ok(templates);
    }

    let restored_land = load_land_cdr_sidecar_if_needed(
        restart_path,
        has_soil_patch,
        seed_aqueous_pools,
        cdr_runtime,
        templates.len(),
    )?;

    let expected_bins = cdr_runtime
        .minerals
        .len()
        .saturating_mul(cdr_runtime.psd_template.len());
    if let Some(mut restored_land) = restored_land {
        return templates
            .into_iter()
            .enumerate()
            .map(|(idx, mut template)| {
                if template.patch_type != 0 {
                    return Ok(template);
                }
                let (mat_rt, mat_state) = template
                    .material
                    .take()
                    .context("CDR patch needs attached material state")?;
                let erw_state = restored_land
                    .get_mut(idx)
                    .and_then(Option::take)
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "CDR sidecar omitted soil patch {idx} even though restart holds evolved CDR tracers"
                        )
                    })?;
                for (j, layer) in erw_state.layers.iter().enumerate() {
                    ensure!(
                        layer.bins.len() == expected_bins,
                        "CDR sidecar patch {idx} layer {j} has {} PSD bins, expected {expected_bins}",
                        layer.bins.len()
                    );
                }
                template.material = Some((mat_rt, mat_state));
                template.with_cdr(std::sync::Arc::clone(cdr_runtime), erw_state)
            })
            .collect();
    }

    ensure!(
        seed_aqueous_pools,
        "CDR restart holds evolved CDR tracers without a CDR sidecar"
    );
    let erw_states: Vec<Option<colm_core::cdr::ErwPatchState>> = templates
        .par_iter_mut()
        .map(
            |template| -> Result<Option<colm_core::cdr::ErwPatchState>> {
                if template.patch_type != 0 {
                    return Ok(None);
                }
                let (mat_rt, mut mat_state) = template
                    .material
                    .take()
                    .context("CDR patch needs attached material state")?;
                let res = colm_runtime::cdr::init_patch_cdr_and_seed_material(
                    cdr_runtime,
                    template,
                    &mut mat_state,
                    atm_pco2_atm,
                    seed_aqueous_pools,
                );
                template.material = Some((mat_rt, mat_state));
                Ok(Some(res?))
            },
        )
        .collect::<Result<Vec<_>>>()?;

    templates
        .into_iter()
        .zip(erw_states)
        .map(|(template, erw_state)| match erw_state {
            Some(state) => template.with_cdr(std::sync::Arc::clone(cdr_runtime), state),
            None => Ok(template),
        })
        .collect()
}

struct CdrCheckpointComponent {
    path: PathBuf,
    restored: bool,
    checkpoint_id: Option<String>,
    checkpoint_member: Option<String>,
    hist_window_open: Option<bool>,
    expected_member: String,
}

struct SpatialCheckpointContext<'a> {
    spmd: Option<&'a colm_runtime::spmd::SpmdPlan>,
    name: &'a str,
    year: i64,
    blocks: &'a [(String, std::ops::Range<usize>)],
    block_files: &'a [RestartStateFiles],
    block_identities: &'a [RestartTemplateIdentity],
    targets: &'a [PeriodicRestarts],
    end_time: CalendarTime,
    templates: &'a [StandardLctRestartTemplate],
    states: &'a [StandardLctSnowSoilState],
    snapshots: &'a [RestartSnapshot],
    history_restart: &'a HistoryRestart,
    river: Option<&'a colm_runtime::river::RiverModel>,
    write_river_state: bool,
    river_has_cdr: bool,
    material_cache: Option<&'a colm_runtime::material::ForcingCache<'a>>,
    empty_land_material: Option<f64>,
    lateral: Option<&'a colm_runtime::catchment::runtime::CatchmentRuntime>,
    rest_compression: u8,
    cdr_stage: bool,
    start_restart_dir: &'a Path,
    single_cdr_history: Option<&'a colm_runtime::cdr_io::CdrHistoryAccumulator>,
    local_cdr_history: Option<&'a colm_runtime::cdr_io::CdrHistoryAccumulator>,
    global_cdr_history: Option<&'a colm_runtime::cdr_io::CdrHistoryAccumulator>,
}

fn decode_cdr_patch_window_gather(
    bytes: &[u8],
    ranks: usize,
) -> Result<Vec<colm_runtime::cdr_io::CdrPatchWindowPayload>> {
    let mut pos = 0usize;
    let mut parts = Vec::with_capacity(ranks);
    for _ in 0..ranks {
        ensure!(
            pos + 8 <= bytes.len(),
            "gathered CDR patch window truncated at length header"
        );
        let len = usize::try_from(u64::from_le_bytes(
            bytes[pos..pos + 8].try_into().expect("8 bytes"),
        ))
        .context("CDR patch payload length overflows usize")?;
        pos += 8;
        ensure!(
            pos + len <= bytes.len(),
            "gathered CDR patch window truncated in body"
        );
        parts.push(colm_runtime::cdr_io::CdrPatchWindowPayload::decode(
            &bytes[pos..pos + len],
        )?);
        pos += len;
    }
    ensure!(
        pos == bytes.len(),
        "gathered CDR patch window has {} trailing bytes",
        bytes.len() - pos
    );
    Ok(parts)
}

fn encode_cdr_snap_header(snap: &colm_runtime::cdr_io::CdrHistoryWindowSnapshot) -> Vec<u8> {
    let mut out = vec![1u8];
    if let Some((suffix, label)) = &snap.provisional_record {
        out.push(1u8);
        let sb = suffix.as_bytes();
        out.extend_from_slice(&(sb.len() as u32).to_le_bytes());
        out.extend_from_slice(sb);
        out.extend_from_slice(&label.to_le_bytes());
    } else {
        out.push(0u8);
    }
    out
}

fn decode_cdr_provisional_header(bytes: &[u8]) -> Result<Option<(String, i32)>> {
    ensure!(!bytes.is_empty(), "empty CDR provisional header");
    match bytes[0] {
        0 => Ok(None),
        1 => {
            ensure!(bytes.len() >= 9, "truncated CDR provisional header");
            let slen = u32::from_le_bytes(bytes[1..5].try_into().expect("4 bytes")) as usize;
            ensure!(
                bytes.len() == 9 + slen,
                "malformed CDR provisional header length"
            );
            let suffix = std::str::from_utf8(&bytes[5..5 + slen])
                .context("provisional suffix is not UTF-8")?
                .to_owned();
            let label = i32::from_le_bytes(bytes[5 + slen..9 + slen].try_into().expect("4 bytes"));
            Ok(Some((suffix, label)))
        }
        other => anyhow::bail!("unknown CDR provisional header tag {other}"),
    }
}

fn sync_validate_cdr_checkpoint_spmd(
    components: &[CdrCheckpointComponent],
    exchange: &mut colm_runtime::spatial::exchange::PatchExchange,
) -> Result<(Option<String>, Option<bool>)> {
    let any_restored = components.iter().any(|c| c.restored);
    let all_restored = components.iter().all(|c| c.restored);
    let shared_id = components.first().and_then(|c| c.checkpoint_id.clone());
    let win_open = components.iter().find_map(|c| c.hist_window_open);

    let mut local_buf = vec![
        u8::from(any_restored),
        u8::from(all_restored),
        u8::from(!components.is_empty()),
        match win_open {
            None => 0,
            Some(false) => 1,
            Some(true) => 2,
        },
    ];
    match shared_id.as_deref() {
        Some(id) => {
            let b = id.as_bytes();
            local_buf.extend_from_slice(&(b.len() as u32).to_le_bytes());
            local_buf.extend_from_slice(b);
        }
        None => local_buf.extend_from_slice(&0u32.to_le_bytes()),
    }

    let gathered = exchange.gather_bytes(&local_buf)?;
    let reply = if exchange.is_root() {
        let raw = gathered.context("root missing CDR checkpoint summary gather")?;
        let check: Result<(Option<String>, Option<bool>)> = (|| {
            let mut pos = 0usize;
            let mut global_any_restored = false;
            let mut global_any_cold = false;
            let mut agreed_id: Option<String> = None;
            let mut agreed_open: Option<bool> = None;
            for r in 0..exchange.size() {
                ensure!(pos + 8 <= raw.len(), "CDR checkpoint summary truncated");
                let r_any_res = raw[pos] != 0;
                let r_all_res = raw[pos + 1] != 0;
                let r_has_comp = raw[pos + 2] != 0;
                let r_open = match raw[pos + 3] {
                    0 => None,
                    1 => Some(false),
                    2 => Some(true),
                    other => anyhow::bail!("invalid window_open tag {other}"),
                };
                let id_len =
                    u32::from_le_bytes(raw[pos + 4..pos + 8].try_into().expect("4 bytes")) as usize;
                pos += 8;
                ensure!(pos + id_len <= raw.len(), "CDR checkpoint id truncated");
                let r_id = if id_len > 0 {
                    Some(
                        std::str::from_utf8(&raw[pos..pos + id_len])
                            .context("checkpoint id not UTF-8")?
                            .to_owned(),
                    )
                } else {
                    None
                };
                pos += id_len;
                if r_has_comp {
                    if r_any_res {
                        global_any_restored = true;
                    }
                    if !r_all_res {
                        global_any_cold = true;
                    }
                    if let Some(id) = r_id {
                        if let Some(prev) = agreed_id.as_deref() {
                            ensure!(
                                prev == id,
                                "cross-rank CDR checkpoint ID mismatch (rank {r}: {id} vs {prev})"
                            );
                        } else {
                            agreed_id = Some(id);
                        }
                    }
                    if let Some(open) = r_open {
                        if let Some(prev) = agreed_open {
                            ensure!(
                                prev == open,
                                "cross-rank CDR hist_window_open mismatch (rank {r}: {open} vs {prev})"
                            );
                        } else {
                            agreed_open = Some(open);
                        }
                    }
                }
            }
            ensure!(pos == raw.len(), "CDR checkpoint summary trailing bytes");
            ensure!(
                !(global_any_restored && global_any_cold),
                "cross-rank CDR checkpoint mix: some ranks restored while others cold-started"
            );
            Ok((agreed_id, agreed_open))
        })();
        Some(match check {
            Ok((id, open)) => {
                let mut out = vec![0u8];
                out.push(match open {
                    None => 0,
                    Some(false) => 1,
                    Some(true) => 2,
                });
                match id.as_deref() {
                    Some(s) => {
                        let b = s.as_bytes();
                        out.extend_from_slice(&(b.len() as u32).to_le_bytes());
                        out.extend_from_slice(b);
                    }
                    None => out.extend_from_slice(&0u32.to_le_bytes()),
                }
                out
            }
            Err(e) => {
                let msg = format!("{e:#}");
                let mut out = vec![1u8];
                out.extend_from_slice(msg.as_bytes());
                out
            }
        })
    } else {
        None
    };

    let bcast = exchange.comms_mut().broadcast(reply.as_deref())?;
    ensure!(
        !bcast.is_empty(),
        "empty CDR checkpoint agreement broadcast"
    );
    if bcast[0] != 0 {
        anyhow::bail!("{}", String::from_utf8_lossy(&bcast[1..]));
    }
    ensure!(
        bcast.len() >= 6,
        "truncated CDR checkpoint agreement broadcast"
    );
    let agreed_open = match bcast[1] {
        0 => None,
        1 => Some(false),
        2 => Some(true),
        other => anyhow::bail!("invalid agreed_open tag {other}"),
    };
    let id_len = u32::from_le_bytes(bcast[2..6].try_into().expect("4 bytes")) as usize;
    ensure!(
        bcast.len() == 6 + id_len,
        "malformed CDR checkpoint agreement length"
    );
    let agreed_id = if id_len > 0 {
        Some(
            std::str::from_utf8(&bcast[6..])
                .context("agreed checkpoint id not UTF-8")?
                .to_owned(),
        )
    } else {
        None
    };
    Ok((agreed_id, agreed_open))
}

fn publish_spatial_checkpoint(
    ctx: &SpatialCheckpointContext<'_>,
    mut exchange: Option<&mut colm_runtime::spatial::exchange::PatchExchange>,
) -> Result<Vec<PathBuf>> {
    let local_cdr_active = ctx.states.iter().any(|s| s.cdr.is_some()) || ctx.river_has_cdr;
    let (cdr_hist_snap, cdr_ckpt, hist_window_open) = if let Some(ex) = exchange.as_deref_mut() {
        let local_has_steps = ctx.local_cdr_history.is_some_and(|h| h.has_open_steps())
            || (ex.is_root() && ctx.global_cdr_history.is_some_and(|g| g.has_open_steps()));
        let sync_bytes = [u8::from(local_cdr_active), u8::from(local_has_steps)];
        let gathered_sync = ex.gather_bytes(&sync_bytes)?;
        let (global_active, any_has_steps) = if ex.is_root() {
            let raw = gathered_sync.context("root missing CDR sync flags")?;
            let active = raw.chunks_exact(2).any(|c| c[0] != 0);
            let steps = raw.chunks_exact(2).any(|c| c[1] != 0);
            (active, steps)
        } else {
            (false, false)
        };
        let is_root = ex.is_root();
        let steps_flag = [u8::from(any_has_steps)];
        let bcast_steps = ex
            .comms_mut()
            .broadcast(is_root.then_some(steps_flag.as_slice()))?;
        let need_window_gather =
            ctx.local_cdr_history.is_some() && bcast_steps.first().copied().unwrap_or(0) != 0;
        let gathered_snap = if need_window_gather {
            let local_acc = ctx
                .local_cdr_history
                .context("local_cdr_history missing during SPMD checkpoint")?;
            let encoded = local_acc.export_patch_window().encode()?;
            let len = u64::try_from(encoded.len()).context("CDR payload fits u64")?;
            let mut framed = Vec::with_capacity(8 + encoded.len());
            framed.extend_from_slice(&len.to_le_bytes());
            framed.extend_from_slice(&encoded);
            let gathered = ex.gather_bytes(&framed)?;
            if ex.is_root() {
                let raw = gathered.context("root missing CDR window snapshot gather")?;
                let parts = decode_cdr_patch_window_gather(&raw, ex.size())?;
                let global_payload = colm_runtime::cdr_io::CdrPatchWindowPayload::concat(parts)?;
                ctx.global_cdr_history
                    .context("global_cdr_history missing on root")?
                    .snapshot_window_with_patches(global_payload)?
            } else {
                None
            }
        } else {
            None
        };
        let bcast_ckpt = if ex.is_root() {
            let ckpt = global_active.then(colm_runtime::cdr_io::new_cdr_checkpoint_id);
            let mut buf = Vec::new();
            buf.push(u8::from(gathered_snap.is_some()));
            if let Some(id) = ckpt.as_deref() {
                buf.push(1);
                buf.extend_from_slice(id.as_bytes());
            } else {
                buf.push(0);
            }
            Some(buf)
        } else {
            None
        };
        let ckpt_bytes = ex.comms_mut().broadcast(bcast_ckpt.as_deref())?;
        ensure!(ckpt_bytes.len() >= 2, "truncated CDR checkpoint broadcast");
        let win_open = ckpt_bytes[0] != 0;
        let ckpt_id = if ckpt_bytes[1] != 0 {
            Some(
                std::str::from_utf8(&ckpt_bytes[2..])
                    .context("broadcast checkpoint_id not UTF-8")?
                    .to_owned(),
            )
        } else {
            None
        };
        (gathered_snap, ckpt_id, win_open)
    } else {
        let snap = ctx.single_cdr_history.and_then(|h| h.snapshot_window());
        let ckpt = local_cdr_active.then(colm_runtime::cdr_io::new_cdr_checkpoint_id);
        let win_open = snap.is_some();
        (snap, ckpt, win_open)
    };

    let cdr_ckpt_pair = cdr_ckpt.as_deref().map(|id| (id, hist_window_open));
    let base_dir = ctx
        .targets
        .first()
        .context("a spatial run has at least one block")?
        .directory
        .clone();
    let label = date_label(normalized_day_end(ctx.end_time));
    let stage_id = cdr_ckpt
        .clone()
        .unwrap_or_else(colm_runtime::cdr_io::new_cdr_checkpoint_id);
    let rank_prefix = ctx
        .spmd
        .map_or_else(String::new, |plan| format!("r{}-", plan.rank()));
    let mut stage =
        StagedCheckpointDir::new(base_dir.join(format!(".cdr-stage-{rank_prefix}{stage_id}")))?;
    let staged_root = stage.path().to_path_buf();
    let staged_targets: Vec<PeriodicRestarts> = ctx
        .targets
        .iter()
        .map(|p| PeriodicRestarts {
            directory: staged_root.clone(),
            name: p.name.clone(),
            land_cover_year: p.land_cover_year,
            block: p.block.clone(),
        })
        .collect();
    let staged_land = write_block_restarts(
        ctx.blocks,
        ctx.block_files,
        ctx.block_identities,
        &staged_targets,
        ctx.end_time,
        ctx.templates,
        ctx.states,
        ctx.snapshots,
        ctx.history_restart,
        ctx.river,
        ctx.write_river_state,
        ctx.material_cache,
        ctx.empty_land_material,
        cdr_ckpt_pair,
    )?;
    let mut staged_win_path = None;
    let is_cdr_hist_writer = if let Some(ex) = exchange.as_deref() {
        ex.is_root() && ctx.global_cdr_history.is_some()
    } else {
        ctx.single_cdr_history.is_some()
    };
    if is_cdr_hist_writer {
        if let Some(first_staged) = staged_land.first() {
            let win_path = colm_runtime::cdr_io::cdr_hist_restart_sidecar_path(first_staged)?;
            colm_runtime::cdr_io::write_cdr_hist_window(
                &win_path,
                cdr_hist_snap.as_ref(),
                cdr_ckpt.as_deref(),
            )?;
            staged_win_path = Some(win_path);
        }
    }
    if let Some(lateral) = ctx.lateral {
        write_catchment_restarts(
            lateral,
            ctx.blocks,
            &staged_targets,
            ctx.end_time,
            ctx.name,
            ctx.year,
            ctx.states,
            ctx.rest_compression,
        )?;
    }
    let mut staged_river_path = None;
    if let (Some(river), true) = (ctx.river, ctx.write_river_state) {
        let path = river_restart_path(&staged_root, ctx.name, &label, ctx.year);
        colm_runtime::river::restart::write_river_state(
            &path,
            &river.network,
            &river.state,
            river.reservoir.as_ref().map(|r| r.identity()).as_deref(),
            ctx.rest_compression,
        )?;
        if let Some(materials) = river.materials.as_ref() {
            colm_runtime::river::restart::write_river_materials(
                &path,
                &river.network,
                &mut materials.clone(),
                ctx.rest_compression,
            )?;
        }
        if river.materials.is_none() && river.empty_material_transaction {
            colm_runtime::river::restart::write_empty_river_materials(&path)?;
        }
        if let Some(sediment) = river.sediment.as_ref() {
            sediment.write_restart(&path, &river.network, ctx.rest_compression)?;
        }
        if let Some((ckpt_id, hist_open)) = cdr_ckpt_pair {
            write_river_cdr_restart_if_active(&path, river, ckpt_id, hist_open)?;
        }
        staged_river_path = Some(path);
    }
    if ctx.cdr_stage {
        let land_has_soil: Vec<bool> = ctx
            .blocks
            .iter()
            .map(|(_, patches)| ctx.states[patches.clone()].iter().any(|s| s.cdr.is_some()))
            .collect();
        let river_has_cdr = staged_river_path.is_some() && ctx.river_has_cdr;
        verify_staged_cdr_checkpoint(
            &staged_land,
            &land_has_soil,
            staged_river_path.as_deref(),
            river_has_cdr,
            staged_win_path.as_deref(),
            cdr_ckpt.as_deref(),
            hist_window_open,
        )?;
    }
    let mut staged_mains = staged_land;
    if let Some(rp) = staged_river_path {
        staged_mains.push(rp);
    }
    let mut stale_names = Vec::new();
    if !hist_window_open {
        if let Some(wp) = staged_win_path.as_ref().and_then(|p| p.file_name()) {
            stale_names.push(wp.to_os_string());
        }
    }
    let stage_label_dir = staged_root.join(&label);
    let final_label_dir = base_dir.join(&label);
    ensure!(
        !same_dir_path(&final_label_dir, ctx.start_restart_dir),
        "refusing to overwrite active input restart directory {}",
        ctx.start_restart_dir.display()
    );
    if let Some(ex) = exchange {
        ex.comms_mut().barrier()?;
        for r in 0..ex.size() {
            if ex.rank() == r {
                publish_staged_checkpoint_dir(
                    &stage_label_dir,
                    &final_label_dir,
                    &staged_mains,
                    &stale_names,
                )?;
            }
            ex.comms_mut().barrier()?;
        }
    } else {
        publish_staged_checkpoint_dir(
            &stage_label_dir,
            &final_label_dir,
            &staged_mains,
            &stale_names,
        )?;
    }
    let _ = std::fs::remove_dir(&stage_label_dir);
    let _ = std::fs::remove_dir(&staged_root);
    stage.disarm();
    Ok(ctx
        .targets
        .iter()
        .map(|p| p.path(ctx.end_time))
        .collect::<Vec<_>>())
}

fn validate_cdr_checkpoint_set(
    components: &[CdrCheckpointComponent],
    hist_window_path: Option<&Path>,
) -> Result<Option<colm_runtime::cdr_io::CdrHistoryWindowSnapshot>> {
    if components.is_empty() {
        return match hist_window_path {
            Some(win_path) => colm_runtime::cdr_io::read_cdr_hist_window(win_path),
            None => Ok(None),
        };
    }

    let any_restored = components.iter().any(|c| c.restored);
    let all_restored = components.iter().all(|c| c.restored);
    if any_restored && !all_restored {
        let restored_paths: Vec<String> = components
            .iter()
            .filter(|c| c.restored)
            .map(|c| c.path.display().to_string())
            .collect();
        let cold_paths: Vec<String> = components
            .iter()
            .filter(|c| !c.restored)
            .map(|c| c.path.display().to_string())
            .collect();
        bail!(
            "CDR checkpoint mix across domain components: restored ({}) vs cold-started ({}); refusing partial recovery",
            restored_paths.join(", "),
            cold_paths.join(", ")
        );
    }

    if !all_restored {
        for comp in components {
            ensure!(
                comp.checkpoint_id.is_none() && comp.checkpoint_member.is_none(),
                "cold-started CDR restart {} unexpectedly carries checkpoint attributes (id={:?}, member={:?}); refusing mixed checkpoint state",
                comp.path.display(),
                comp.checkpoint_id,
                comp.checkpoint_member
            );
        }
        if let Some(win_path) = hist_window_path {
            ensure!(
                !win_path.is_file(),
                "cold-started CDR run cannot load pre-existing CDR history window sidecar {}",
                win_path.display()
            );
        }
        return Ok(None);
    }

    let shared_id = components[0].checkpoint_id.as_deref().with_context(|| {
        format!(
            "CDR restart {} is missing required cdr_checkpoint_id attribute",
            components[0].path.display()
        )
    })?;
    let mut seen_members = std::collections::BTreeSet::new();
    for (idx, comp) in components.iter().enumerate() {
        if idx > 0 {
            let comp_id = comp.checkpoint_id.as_deref().with_context(|| {
                format!(
                    "CDR restart {} is missing required cdr_checkpoint_id attribute",
                    comp.path.display()
                )
            })?;
            ensure!(
                comp_id == shared_id,
                "checkpoint ID mismatch across domain components: {} ({shared_id}) vs {} ({comp_id}); refusing to mix checkpoints",
                components[0].path.display(),
                comp.path.display()
            );
        }
        let member = comp.checkpoint_member.as_deref().with_context(|| {
            format!(
                "CDR restart {} is missing required cdr_checkpoint_member attribute",
                comp.path.display()
            )
        })?;
        ensure!(
            member == comp.expected_member,
            "checkpoint member mismatch for {}: expected {}, found {member}; refusing swapped component",
            comp.path.display(),
            comp.expected_member
        );
        ensure!(
            seen_members.insert(member.to_owned()),
            "duplicate CDR checkpoint member identity '{member}' across domain components; refusing aliased component {}",
            comp.path.display()
        );
    }

    let mut expected_window_open: Option<bool> = None;
    for comp in components {
        if let Some(open) = comp.hist_window_open {
            if let Some(prev) = expected_window_open {
                ensure!(
                    prev == open,
                    "CDR open-window state mismatch across checkpoint components ({}): {prev} vs {open}",
                    comp.path.display()
                );
            } else {
                expected_window_open = Some(open);
            }
        }
    }

    let Some(win_path) = hist_window_path else {
        return Ok(None);
    };
    let snap = colm_runtime::cdr_io::read_cdr_hist_window(win_path)?;
    match expected_window_open {
        Some(true) => {
            let snap = snap.with_context(|| {
                format!(
                    "CDR checkpoint {shared_id} declared an open history window (cdr_hist_window_open=1), but required sidecar {} is missing or empty",
                    win_path.display()
                )
            })?;
            ensure!(
                snap.checkpoint_id.as_deref() == Some(shared_id),
                "checkpoint ID mismatch between domain checkpoint ({shared_id}) and CDR history window {} ({:?})",
                win_path.display(),
                snap.checkpoint_id
            );
            Ok(Some(snap))
        }
        Some(false) => {
            ensure!(
                !win_path.is_file(),
                "CDR checkpoint {shared_id} recorded a closed history window (cdr_hist_window_open=0), but stale sidecar {} exists on disk",
                win_path.display()
            );
            Ok(None)
        }
        None => {
            if let Some(snap) = snap {
                ensure!(
                    snap.checkpoint_id.as_deref() == Some(shared_id),
                    "checkpoint ID mismatch between domain checkpoint ({shared_id}) and CDR history window {} ({:?})",
                    win_path.display(),
                    snap.checkpoint_id
                );
                Ok(Some(snap))
            } else {
                Ok(None)
            }
        }
    }
}

struct StagedCheckpointDir(Option<PathBuf>);

impl StagedCheckpointDir {
    fn new(root: PathBuf) -> Result<Self> {
        if root.exists() {
            std::fs::remove_dir_all(&root).with_context(|| {
                format!("cannot clear previous checkpoint stage {}", root.display())
            })?;
        }
        std::fs::create_dir_all(&root)
            .with_context(|| format!("cannot create checkpoint stage {}", root.display()))?;
        Ok(Self(Some(root)))
    }

    fn path(&self) -> &Path {
        self.0.as_deref().expect("checkpoint stage still active")
    }

    fn disarm(&mut self) -> Option<PathBuf> {
        self.0.take()
    }
}

impl Drop for StagedCheckpointDir {
    fn drop(&mut self) {
        if let Some(root) = self.0.take() {
            let _ = std::fs::remove_dir_all(&root);
        }
    }
}

fn verify_staged_cdr_checkpoint(
    staged_land_restarts: &[PathBuf],
    land_has_soil: &[bool],
    staged_river_restart: Option<&Path>,
    river_has_cdr: bool,
    staged_hist_window: Option<&Path>,
    expected_ckpt_id: Option<&str>,
    hist_window_open: bool,
) -> Result<()> {
    ensure!(
        staged_land_restarts.len() == land_has_soil.len(),
        "staged land restart count ({}) != block count ({})",
        staged_land_restarts.len(),
        land_has_soil.len()
    );
    let mut components = Vec::new();
    match expected_ckpt_id {
        Some(expected_id) => {
            for (land_path, &has_soil) in staged_land_restarts.iter().zip(land_has_soil) {
                ensure!(
                    land_path.is_file(),
                    "staged land restart {} is missing",
                    land_path.display()
                );
                let sidecar = colm_runtime::cdr_io::cdr_restart_sidecar_path(land_path)?;
                let main_id = colm_runtime::cdr_io::read_restart_checkpoint_id(land_path)?;
                let main_member = colm_runtime::cdr_io::read_restart_checkpoint_member(land_path)?;
                if has_soil {
                    let expected_member = colm_runtime::cdr_io::land_checkpoint_member(land_path)?;
                    ensure!(
                        sidecar.is_file(),
                        "staged CDR sidecar {} is missing for soil block restart {}",
                        sidecar.display(),
                        land_path.display()
                    );
                    let data = colm_runtime::cdr_io::read_cdr_restart(&sidecar)?;
                    ensure!(
                        data.checkpoint_id.as_deref() == Some(expected_id),
                        "staged sidecar {} has checkpoint_id {:?}, expected {expected_id}",
                        sidecar.display(),
                        data.checkpoint_id
                    );
                    ensure!(
                        data.checkpoint_member.as_deref() == Some(expected_member.as_str()),
                        "staged sidecar {} has checkpoint_member {:?}, expected {expected_member}",
                        sidecar.display(),
                        data.checkpoint_member
                    );
                    ensure!(
                        data.meta.is_some() && data.land.is_some(),
                        "staged sidecar {} is incomplete (missing meta or land payload)",
                        sidecar.display()
                    );
                    let win_open =
                        colm_runtime::cdr_io::read_restart_cdr_hist_window_open(land_path)?;
                    ensure!(
                        win_open == Some(hist_window_open),
                        "staged land restart {} has cdr_hist_window_open={win_open:?}, expected Some({hist_window_open})",
                        land_path.display()
                    );
                    components.push(CdrCheckpointComponent {
                        path: land_path.clone(),
                        restored: true,
                        checkpoint_id: main_id,
                        checkpoint_member: main_member,
                        hist_window_open: win_open,
                        expected_member,
                    });
                } else {
                    ensure!(
                        !sidecar.is_file() && main_id.is_none() && main_member.is_none(),
                        "lake-only staged restart {} unexpectedly carries CDR artifacts",
                        land_path.display()
                    );
                }
            }
            if let Some(riv_path) = staged_river_restart {
                ensure!(
                    riv_path.is_file(),
                    "staged river restart {} is missing",
                    riv_path.display()
                );
                let sidecar = colm_runtime::cdr_io::cdr_river_restart_sidecar_path(riv_path)?;
                let main_id = colm_runtime::cdr_io::read_restart_checkpoint_id(riv_path)?;
                let main_member = colm_runtime::cdr_io::read_restart_checkpoint_member(riv_path)?;
                if river_has_cdr {
                    let expected_member = colm_runtime::cdr_io::river_checkpoint_member(riv_path)?;
                    ensure!(
                        sidecar.is_file(),
                        "staged river CDR sidecar {} is missing",
                        sidecar.display()
                    );
                    let data = colm_runtime::cdr_io::read_cdr_restart(&sidecar)?;
                    ensure!(
                        data.checkpoint_id.as_deref() == Some(expected_id),
                        "staged river sidecar {} has checkpoint_id {:?}, expected {expected_id}",
                        sidecar.display(),
                        data.checkpoint_id
                    );
                    ensure!(
                        data.checkpoint_member.as_deref() == Some(expected_member.as_str()),
                        "staged river sidecar {} has checkpoint_member {:?}, expected {expected_member}",
                        sidecar.display(),
                        data.checkpoint_member
                    );
                    ensure!(
                        data.river.is_some(),
                        "staged river sidecar {} is missing river payload",
                        sidecar.display()
                    );
                    let win_open =
                        colm_runtime::cdr_io::read_restart_cdr_hist_window_open(riv_path)?;
                    ensure!(
                        win_open == Some(hist_window_open),
                        "staged river restart {} has cdr_hist_window_open={win_open:?}, expected Some({hist_window_open})",
                        riv_path.display()
                    );
                    components.push(CdrCheckpointComponent {
                        path: riv_path.to_path_buf(),
                        restored: true,
                        checkpoint_id: main_id,
                        checkpoint_member: main_member,
                        hist_window_open: win_open,
                        expected_member,
                    });
                } else {
                    ensure!(
                        !sidecar.is_file() && main_id.is_none() && main_member.is_none(),
                        "staged river restart {} unexpectedly carries CDR artifacts",
                        riv_path.display()
                    );
                }
            }
            let _ = validate_cdr_checkpoint_set(&components, staged_hist_window)?;
        }
        None => {
            for land_path in staged_land_restarts {
                ensure!(
                    land_path.is_file(),
                    "staged land restart {} is missing",
                    land_path.display()
                );
                let sidecar = colm_runtime::cdr_io::cdr_restart_sidecar_path(land_path)?;
                ensure!(
                    !sidecar.is_file()
                        && colm_runtime::cdr_io::read_restart_checkpoint_id(land_path)?.is_none(),
                    "lake-only staged restart {} unexpectedly carries CDR artifacts",
                    land_path.display()
                );
            }
            if let Some(riv_path) = staged_river_restart {
                ensure!(
                    riv_path.is_file(),
                    "staged river restart {} is missing",
                    riv_path.display()
                );
                let sidecar = colm_runtime::cdr_io::cdr_river_restart_sidecar_path(riv_path)?;
                ensure!(
                    !sidecar.is_file()
                        && colm_runtime::cdr_io::read_restart_checkpoint_id(riv_path)?.is_none(),
                    "staged river restart {} unexpectedly carries CDR artifacts",
                    riv_path.display()
                );
            }
            if let Some(win_path) = staged_hist_window {
                ensure!(
                    !win_path.is_file(),
                    "staged history window {} should not exist without active CDR checkpoint",
                    win_path.display()
                );
            }
        }
    }
    Ok(())
}

const CDR_PUBLISH_TXN_FILE: &str = colm_case::file_lock::CDR_PUBLISH_TXN_FILE;
const CDR_PUBLISH_TXN_TMP: &str = colm_case::file_lock::CDR_PUBLISH_TXN_TMP;
const CDR_PUBLISH_LOCK_FILE: &str = colm_case::file_lock::CDR_PUBLISH_LOCK_FILE;
const CDR_PUBLISH_MIRROR_PREFIX: &str = colm_case::file_lock::CDR_PUBLISH_MIRROR_PREFIX;
const CDR_LEGACY_BACKUP_PREFIX: &str = colm_case::file_lock::CDR_LEGACY_BACKUP_PREFIX;
const CDR_RESTORE_TMP_PREFIX: &str = colm_case::file_lock::CDR_RESTORE_TMP_PREFIX;
const CDR_MIRROR_MARKER_FILE: &str = colm_case::file_lock::CDR_MIRROR_MARKER_FILE;

#[derive(serde::Serialize, serde::Deserialize)]
struct CdrPublishTxn {
    backup_dir: String,
    backed_up_files: Vec<String>,
    published_files: Vec<String>,
}

struct CheckpointReadGuard {
    _lock: std::fs::File,
}

/// Pure-Rust FIPS 180-4 / RFC 6234 SHA-256 (zero external crate dependency and zero `unsafe`)
/// used to verify restart file content when NFSv4.2 delayed commit/delegation return drifts
/// `mtime` while inode and byte length remain identical.
struct Sha256 {
    state: [u32; 8],
    block: [u8; 64],
    block_len: usize,
    total_len: u64,
}

impl Sha256 {
    const K: [u32; 64] = [
        0x428a_2f98,
        0x7137_4491,
        0xb5c0_fbcf,
        0xe9b5_dba5,
        0x3956_c25b,
        0x59f1_11f1,
        0x923f_82a4,
        0xab1c_5ed5,
        0xd807_aa98,
        0x1283_5b01,
        0x2431_85be,
        0x550c_7dc3,
        0x72be_5d74,
        0x80de_b1fe,
        0x9bdc_06a7,
        0xc19b_f174,
        0xe49b_69c1,
        0xefbe_4786,
        0x0fc1_9dc6,
        0x240c_a1cc,
        0x2de9_2c6f,
        0x4a74_84aa,
        0x5cb0_a9dc,
        0x76f9_88da,
        0x983e_5152,
        0xa831_c66d,
        0xb003_27c8,
        0xbf59_7fc7,
        0xc6e0_0bf3,
        0xd5a7_9147,
        0x06ca_6351,
        0x1429_2967,
        0x27b7_0a85,
        0x2e1b_2138,
        0x4d2c_6dfc,
        0x5338_0d13,
        0x650a_7354,
        0x766a_0abb,
        0x81c2_c92e,
        0x9272_2c85,
        0xa2bf_e8a1,
        0xa81a_664b,
        0xc24b_8b70,
        0xc76c_51a3,
        0xd192_e819,
        0xd699_0624,
        0xf40e_3585,
        0x106a_a070,
        0x19a4_c116,
        0x1e37_6c08,
        0x2748_774c,
        0x34b0_bcb5,
        0x391c_0cb3,
        0x4ed8_aa4a,
        0x5b9c_ca4f,
        0x682e_6ff3,
        0x748f_82ee,
        0x78a5_636f,
        0x84c8_7814,
        0x8cc7_0208,
        0x90be_fffa,
        0xa450_6ceb,
        0xbef9_a3f7,
        0xc671_78f2,
    ];

    fn new() -> Self {
        Self {
            state: [
                0x6a09_e667,
                0xbb67_ae85,
                0x3c6e_f372,
                0xa54f_f53a,
                0x510e_527f,
                0x9b05_688c,
                0x1f83_d9ab,
                0x5be0_cd19,
            ],
            block: [0u8; 64],
            block_len: 0,
            total_len: 0,
        }
    }

    fn compress(state: &mut [u32; 8], chunk: &[u8; 64]) {
        let mut w = [0u32; 64];
        for (slot, bytes) in w.iter_mut().take(16).zip(chunk.chunks_exact(4)) {
            *slot = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
        for (&ki, &wi) in Self::K.iter().zip(w.iter()) {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(ki)
                .wrapping_add(wi);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
        state[5] = state[5].wrapping_add(f);
        state[6] = state[6].wrapping_add(g);
        state[7] = state[7].wrapping_add(h);
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        if self.block_len > 0 {
            let take = (64 - self.block_len).min(data.len());
            self.block[self.block_len..self.block_len + take].copy_from_slice(&data[..take]);
            self.block_len += take;
            data = &data[take..];
            if self.block_len == 64 {
                let chunk = self.block;
                Self::compress(&mut self.state, &chunk);
                self.block_len = 0;
            }
        }
        let mut chunks = data.chunks_exact(64);
        for chunk in chunks.by_ref() {
            let arr: &[u8; 64] = chunk.try_into().expect("64-byte chunk");
            Self::compress(&mut self.state, arr);
        }
        let rem = chunks.remainder();
        if !rem.is_empty() {
            self.block[..rem.len()].copy_from_slice(rem);
            self.block_len = rem.len();
        }
    }

    fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.total_len.wrapping_mul(8);
        self.block[self.block_len] = 0x80;
        self.block_len += 1;
        if self.block_len > 56 {
            self.block[self.block_len..64].fill(0);
            let chunk = self.block;
            Self::compress(&mut self.state, &chunk);
            self.block_len = 0;
        }
        self.block[self.block_len..56].fill(0);
        self.block[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let chunk = self.block;
        Self::compress(&mut self.state, &chunk);

        let mut out = [0u8; 32];
        for (slot, word) in out.chunks_exact_mut(4).zip(self.state.iter()) {
            slot.copy_from_slice(&word.to_be_bytes());
        }
        out
    }
}

fn file_sha256(path: &Path) -> Result<[u8; 32]> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)
        .with_context(|| format!("cannot open restart file {} for digest", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .with_context(|| format!("cannot read restart file {} for digest", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize())
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FileStat {
    len: u64,
    modified_ns: Option<i128>,
    #[cfg(unix)]
    dev_ino: (u64, u64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FileIdentity {
    stat: FileStat,
    sha256: [u8; 32],
}

#[derive(Clone, Debug)]
struct RestartTemplateIdentity {
    main_path: PathBuf,
    main_file: FileIdentity,
    main_cdr_checkpoint_id: Option<String>,
    pft: Option<(PathBuf, FileIdentity)>,
    bgc: Option<(PathBuf, FileIdentity)>,
    urban: Option<(PathBuf, FileIdentity)>,
}

fn urban_restart_path(path: &Path) -> Result<PathBuf> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .context("a restart path has no file name")?;
    Ok(path.with_file_name(name.replacen("_restart_", "_restart_urban_", 1)))
}

fn capture_file_stat(path: &Path) -> Result<FileStat> {
    let meta = std::fs::metadata(path)
        .with_context(|| format!("cannot inspect restart file {}", path.display()))?;
    let modified_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .and_then(|d| i128::try_from(d.as_nanos()).ok());
    #[cfg(unix)]
    let dev_ino = {
        use std::os::unix::fs::MetadataExt;
        (meta.dev(), meta.ino())
    };
    Ok(FileStat {
        len: meta.len(),
        modified_ns,
        #[cfg(unix)]
        dev_ino,
    })
}

fn capture_file_identity(path: &Path) -> Result<FileIdentity> {
    let stat = capture_file_stat(path)?;
    let sha256 = file_sha256(path)?;
    Ok(FileIdentity { stat, sha256 })
}

fn verify_file_identity(path: &Path, expected: &FileIdentity, label: Option<&str>) -> Result<()> {
    let actual = capture_file_stat(path)?;
    if actual == expected.stat {
        return Ok(());
    }
    let changed_msg = match label {
        None => format!(
            "input restart file {} changed or was replaced by another checkpoint generation since startup; refusing to mix generations when writing checkpoint",
            path.display()
        ),
        Some(l) => format!(
            "input {l} restart file {} changed or was replaced by another checkpoint generation since startup; refusing to mix generations when writing checkpoint",
            path.display()
        ),
    };
    if actual.len != expected.stat.len {
        bail!("{changed_msg}");
    }
    #[cfg(unix)]
    if actual.dev_ino != expected.stat.dev_ino {
        bail!("{changed_msg}");
    }
    let actual_sha256 = file_sha256(path)?;
    if actual_sha256 == expected.sha256 {
        eprintln!(
            "colm-rs: warning: input {}restart file {} mtime changed ({:?} -> {:?}) with identical inode, size ({} bytes), and SHA-256 digest (likely NFSv4 delayed commit/delegation return); continuing checkpoint write",
            label.map(|l| format!("{l} ")).unwrap_or_default(),
            path.display(),
            expected.stat.modified_ns,
            actual.modified_ns,
            actual.len
        );
        return Ok(());
    }
    bail!("{changed_msg}");
}

fn capture_restart_template_identity(
    main_path: &Path,
    needs_pft: bool,
    needs_bgc: bool,
    needs_urban: bool,
) -> Result<RestartTemplateIdentity> {
    let main_file = capture_file_identity(main_path)?;
    let main_cdr_checkpoint_id = colm_runtime::cdr_io::read_restart_checkpoint_id(main_path)?;
    let capture_sub = |needed: bool, resolve: fn(&Path) -> Result<PathBuf>| -> Result<_> {
        if needed {
            let path = resolve(main_path)?;
            let id = capture_file_identity(&path)?;
            Ok(Some((path, id)))
        } else {
            Ok(None)
        }
    };
    let pft = capture_sub(needs_pft, colm_runtime::pft::pft_restart_path)?;
    let bgc = capture_sub(needs_bgc, colm_runtime::bgc::bgc_time_path)?;
    let urban = capture_sub(needs_urban, urban_restart_path)?;
    Ok(RestartTemplateIdentity {
        main_path: main_path.to_path_buf(),
        main_file,
        main_cdr_checkpoint_id,
        pft,
        bgc,
        urban,
    })
}

fn verify_restart_template_identity(
    expected: &RestartTemplateIdentity,
    main_path: &Path,
    needs_pft: bool,
    needs_bgc: bool,
    needs_urban: bool,
) -> Result<()> {
    ensure!(
        main_path == expected.main_path,
        "input restart path changed from {} to {}",
        expected.main_path.display(),
        main_path.display()
    );
    verify_file_identity(main_path, &expected.main_file, None)?;
    let actual_ckpt_id = colm_runtime::cdr_io::read_restart_checkpoint_id(main_path)?;
    ensure!(
        actual_ckpt_id == expected.main_cdr_checkpoint_id,
        "input restart {} checkpoint id changed from {:?} to {:?} since startup; refusing to mix generations",
        main_path.display(),
        expected.main_cdr_checkpoint_id,
        actual_ckpt_id
    );
    for (label, captured, needed) in [
        ("PFT", &expected.pft, needs_pft),
        ("BGC", &expected.bgc, needs_bgc),
        ("urban", &expected.urban, needs_urban),
    ] {
        if let Some((sub_path, expected_sub)) = captured {
            verify_file_identity(sub_path, expected_sub, Some(label))?;
        } else if needed {
            bail!(
                "template uses {label} subgrid for {}, but startup identity did not capture a {label} restart",
                main_path.display()
            );
        }
    }
    Ok(())
}

fn same_dir_path(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

fn is_read_only_io_err(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        cause
            .downcast_ref::<std::io::Error>()
            .is_some_and(|io_err| {
                matches!(
                    io_err.kind(),
                    std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem
                ) || matches!(io_err.raw_os_error(), Some(1 | 13 | 30))
            })
    })
}

fn is_lock_timeout_err(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        cause
            .downcast_ref::<std::io::Error>()
            .is_some_and(|io_err| io_err.kind() == std::io::ErrorKind::TimedOut)
    })
}

fn verify_clean_readonly_restart_dir(dir: &Path) -> Result<()> {
    for meta_name in [CDR_PUBLISH_TXN_FILE, CDR_PUBLISH_TXN_TMP] {
        let p = dir.join(meta_name);
        if std::fs::symlink_metadata(&p).is_ok() {
            bail!(
                "read-only restart directory {} contains an incomplete checkpoint transaction ({}); cannot recover without write permission",
                dir.display(),
                p.display()
            );
        }
    }
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if entry
            .file_name()
            .to_str()
            .is_some_and(|n| n.starts_with(CDR_LEGACY_BACKUP_PREFIX))
        {
            bail!(
                "found legacy interrupted checkpoint backup {} in read-only restart directory {}; refusing to read without manual recovery",
                entry.path().display(),
                dir.display()
            );
        }
    }
    Ok(())
}

fn dir_needs_checkpoint_recovery_or_sweep(dir: &Path) -> Result<bool> {
    if std::fs::symlink_metadata(dir.join(CDR_PUBLISH_TXN_FILE)).is_ok()
        || std::fs::symlink_metadata(dir.join(CDR_PUBLISH_TXN_TMP)).is_ok()
    {
        return Ok(true);
    }
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_name().to_str().is_some_and(|n| {
            n.starts_with(CDR_LEGACY_BACKUP_PREFIX)
                || n.starts_with(CDR_PUBLISH_MIRROR_PREFIX)
                || n.starts_with(CDR_RESTORE_TMP_PREFIX)
        }) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn prepare_restart_dir_for_read(dir: &Path) -> Result<CheckpointReadGuard> {
    ensure!(
        dir.is_dir(),
        "restart directory {} does not exist; run mksrfdata and mkinidata for this case first",
        dir.display()
    );
    let lock_path = dir.join(CDR_PUBLISH_LOCK_FILE);
    for _ in 0..64 {
        if let Ok(meta) = std::fs::symlink_metadata(&lock_path) {
            ensure!(
                !meta.file_type().is_symlink() && !meta.is_dir(),
                "refusing to lock unsafe checkpoint lock path {}",
                lock_path.display()
            );
        }
        match colm_case::file_lock::shared_readable(&lock_path) {
            Ok(sh_lock) => {
                if !dir_needs_checkpoint_recovery_or_sweep(dir)? {
                    return Ok(CheckpointReadGuard { _lock: sh_lock });
                }
                drop(sh_lock);
                for _ in 0..64 {
                    match try_acquire_checkpoint_publish_lock(
                        dir,
                        std::time::Duration::from_millis(50),
                    ) {
                        Ok(ex_lock) => {
                            let probe_path = dir.join(format!(
                                "{CDR_RESTORE_TMP_PREFIX}probe-{}",
                                colm_runtime::cdr_io::new_cdr_checkpoint_id()
                            ));
                            match std::fs::OpenOptions::new()
                                .write(true)
                                .create_new(true)
                                .open(&probe_path)
                            {
                                Ok(_) => {
                                    let _ = std::fs::remove_file(&probe_path);
                                    let _ = recover_incomplete_checkpoint_publish_locked(dir)?;
                                    drop(ex_lock);
                                    break;
                                }
                                Err(probe_err) => {
                                    let wrapped = anyhow::Error::new(probe_err).context(format!(
                                        "cannot write recovery probe in restart directory {}",
                                        dir.display()
                                    ));
                                    if is_read_only_io_err(&wrapped) {
                                        drop(ex_lock);
                                        let sh_lock =
                                            colm_case::file_lock::shared_readonly(&lock_path)
                                                .with_context(|| {
                                                    format!("cannot lock {}", lock_path.display())
                                                })?;
                                        verify_clean_readonly_restart_dir(dir)?;
                                        return Ok(CheckpointReadGuard { _lock: sh_lock });
                                    }
                                    return Err(wrapped);
                                }
                            }
                        }
                        Err(err) if is_lock_timeout_err(&err) => {
                            // If another rank already recovered and holds LOCK_SH (e.g. at an
                            // SPMD barrier), break back to acquire LOCK_SH immediately; while
                            // the directory is still dirty, stay out of LOCK_SH to avoid
                            // livelocking the rank trying to upgrade to LOCK_EX.
                            if !dir_needs_checkpoint_recovery_or_sweep(dir)? {
                                break;
                            }
                            std::thread::yield_now();
                        }
                        Err(err) => return Err(err),
                    }
                }
            }
            Err(err) if is_read_only_io_err(&err) => match std::fs::symlink_metadata(&lock_path) {
                Ok(meta) => {
                    ensure!(
                        !meta.file_type().is_symlink() && meta.is_file(),
                        "refusing to lock unsafe checkpoint lock path {}",
                        lock_path.display()
                    );
                    let sh_lock = colm_case::file_lock::shared_readonly(&lock_path)
                        .with_context(|| format!("cannot lock {}", lock_path.display()))?;
                    verify_clean_readonly_restart_dir(dir)?;
                    return Ok(CheckpointReadGuard { _lock: sh_lock });
                }
                Err(meta_err) if meta_err.kind() == std::io::ErrorKind::NotFound => {
                    bail!(
                        "cannot acquire checkpoint lock {}: restart directory {} is read-only and {} is missing; refusing to bypass publish lock (pre-create readable {} while writable before mounting or marking read-only)",
                        lock_path.display(),
                        dir.display(),
                        CDR_PUBLISH_LOCK_FILE,
                        CDR_PUBLISH_LOCK_FILE,
                    );
                }
                Err(meta_err) => {
                    return Err(meta_err).with_context(|| {
                        format!("cannot inspect checkpoint lock {}", lock_path.display())
                    });
                }
            },
            Err(err) => return Err(err),
        }
    }
    bail!(
        "restart directory {} kept changing during checkpoint recovery",
        dir.display()
    )
}

fn acquire_checkpoint_publish_lock(dir: &Path) -> Result<std::fs::File> {
    let lock_path = dir.join(CDR_PUBLISH_LOCK_FILE);
    if let Ok(meta) = std::fs::symlink_metadata(&lock_path) {
        ensure!(
            !meta.file_type().is_symlink() && !meta.is_dir(),
            "refusing to lock unsafe checkpoint lock path {}",
            lock_path.display()
        );
    }
    colm_case::file_lock::exclusive_shared_readable(&lock_path)
        .with_context(|| format!("cannot acquire checkpoint lock {}", lock_path.display()))
}

fn try_acquire_checkpoint_publish_lock(
    dir: &Path,
    timeout: std::time::Duration,
) -> Result<std::fs::File> {
    let lock_path = dir.join(CDR_PUBLISH_LOCK_FILE);
    if let Ok(meta) = std::fs::symlink_metadata(&lock_path) {
        ensure!(
            !meta.file_type().is_symlink() && !meta.is_dir(),
            "refusing to lock unsafe checkpoint lock path {}",
            lock_path.display()
        );
    }
    colm_case::file_lock::exclusive_timeout_shared_readable(&lock_path, timeout)
        .with_context(|| format!("cannot acquire checkpoint lock {}", lock_path.display()))
}

fn validate_txn_backup_dir(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty() && !name.contains('/') && !name.contains('\\'),
        "invalid checkpoint txn backup_dir {name:?}: must be a single path component"
    );
    let mut comps = Path::new(name).components();
    ensure!(
        matches!(comps.next(), Some(std::path::Component::Normal(_))) && comps.next().is_none(),
        "invalid checkpoint txn backup_dir {name:?}: path traversal is forbidden"
    );
    ensure!(
        name.starts_with(CDR_PUBLISH_MIRROR_PREFIX),
        "invalid checkpoint txn backup_dir {name:?}: unexpected prefix"
    );
    Ok(())
}

/// Recover a restart directory from an interrupted `publish_staged_checkpoint_dir` transaction
/// (e.g. SIGKILL mid-publish), holding the directory publish lock so concurrent publishers are
/// never rolled back mid-commit.
#[cfg_attr(not(test), allow(dead_code))]
fn recover_incomplete_checkpoint_publish(dir: &Path) -> Result<bool> {
    if !dir.is_dir() {
        return Ok(false);
    }
    let _lock = acquire_checkpoint_publish_lock(dir)?;
    recover_incomplete_checkpoint_publish_locked(dir)
}

fn recover_incomplete_checkpoint_publish_locked(dir: &Path) -> Result<bool> {
    let tmp_path = dir.join(CDR_PUBLISH_TXN_TMP);
    if let Ok(meta) = std::fs::symlink_metadata(&tmp_path) {
        ensure!(
            !meta.file_type().is_symlink(),
            "refusing to follow symlinked checkpoint txn temp file {}",
            tmp_path.display()
        );
        if meta.is_file() {
            let _ = std::fs::remove_file(&tmp_path);
        }
    }
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if entry
            .file_name()
            .to_str()
            .is_some_and(|n| n.starts_with(CDR_RESTORE_TMP_PREFIX))
        {
            let p = entry.path();
            if let Ok(meta) = std::fs::symlink_metadata(&p) {
                if !meta.file_type().is_symlink() && meta.is_file() {
                    let _ = std::fs::remove_file(&p);
                }
            }
        }
    }
    let txn_path = dir.join(CDR_PUBLISH_TXN_FILE);
    let has_txn = match std::fs::symlink_metadata(&txn_path) {
        Ok(meta) => {
            ensure!(
                !meta.file_type().is_symlink() && meta.is_file(),
                "refusing to follow unsafe checkpoint txn path {}",
                txn_path.display()
            );
            true
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => {
            return Err(e)
                .with_context(|| format!("cannot stat checkpoint txn {}", txn_path.display()));
        }
    };
    if has_txn {
        let txn: CdrPublishTxn = serde_json::from_slice(
            &std::fs::read(&txn_path)
                .with_context(|| format!("cannot read checkpoint txn {}", txn_path.display()))?,
        )
        .with_context(|| format!("invalid checkpoint txn JSON {}", txn_path.display()))?;
        validate_txn_backup_dir(&txn.backup_dir)?;
        for name in &txn.backed_up_files {
            colm_case::file_lock::validate_checkpoint_output_name("backed_up_file", name)?;
        }
        for name in &txn.published_files {
            colm_case::file_lock::validate_checkpoint_output_name("published_file", name)?;
        }
        let bak_root = dir.join(&txn.backup_dir);
        if !txn.backed_up_files.is_empty() {
            let bak_root_meta = std::fs::symlink_metadata(&bak_root).with_context(|| {
                format!(
                    "checkpoint mirror directory {} is missing; cannot restore {} backed-up file(s)",
                    bak_root.display(),
                    txn.backed_up_files.len()
                )
            })?;
            ensure!(
                !bak_root_meta.file_type().is_symlink() && bak_root_meta.is_dir(),
                "refusing to restore from unsafe checkpoint mirror directory {}",
                bak_root.display()
            );
            for name in &txn.backed_up_files {
                let bak = bak_root.join(name);
                let bak_meta = bak.symlink_metadata().with_context(|| {
                    format!(
                        "missing backup member {} in {}; refusing to mark incomplete checkpoint recovery successful",
                        bak.display(),
                        bak_root.display()
                    )
                })?;
                ensure!(
                    !bak_meta.file_type().is_symlink() && bak_meta.is_file(),
                    "refusing to restore unsafe checkpoint backup {}",
                    bak.display()
                );
                let orig = dir.join(name);
                if let Ok(orig_meta) = orig.symlink_metadata() {
                    ensure!(
                        !orig_meta.file_type().is_symlink() && !orig_meta.is_dir(),
                        "refusing to overwrite unsafe checkpoint target {}",
                        orig.display()
                    );
                }
            }
        }
        let backed_set: std::collections::BTreeSet<&str> =
            txn.backed_up_files.iter().map(String::as_str).collect();
        for name in &txn.published_files {
            if !backed_set.contains(name.as_str()) {
                let dst = dir.join(name);
                if let Ok(meta) = dst.symlink_metadata() {
                    ensure!(
                        !meta.file_type().is_symlink(),
                        "refusing to remove symlinked checkpoint target {}",
                        dst.display()
                    );
                    if meta.is_file() {
                        std::fs::remove_file(&dst).with_context(|| {
                            format!(
                                "cannot remove uncommitted checkpoint file {}",
                                dst.display()
                            )
                        })?;
                    }
                }
            }
        }
        // Restore non-destructively via a staging temp file in `dir` + rename so even a crash
        // mid-recovery leaves all backup members intact inside `bak_root` for the next retry.
        for (idx, name) in txn.backed_up_files.iter().enumerate() {
            let bak = bak_root.join(name);
            let orig = dir.join(name);
            let tmp = dir.join(format!(
                "{CDR_RESTORE_TMP_PREFIX}{}-{idx}",
                colm_runtime::cdr_io::new_cdr_checkpoint_id()
            ));
            mirror_checkpoint_file(&bak, &tmp).with_context(|| {
                format!(
                    "cannot stage backup restore {} -> {}",
                    bak.display(),
                    tmp.display()
                )
            })?;
            if let Err(e) = std::fs::rename(&tmp, &orig) {
                let _ = std::fs::remove_file(&tmp);
                return Err(e).with_context(|| {
                    format!(
                        "cannot restore checkpoint backup {} -> {}",
                        bak.display(),
                        orig.display()
                    )
                });
            }
        }
        sync_checkpoint_directory(dir)?;
        std::fs::remove_file(&txn_path)
            .with_context(|| format!("cannot remove checkpoint txn {}", txn_path.display()))?;
        sync_checkpoint_directory(dir)?;
        if bak_root
            .symlink_metadata()
            .is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir())
        {
            std::fs::remove_dir_all(&bak_root).with_context(|| {
                format!(
                    "cannot remove checkpoint backup directory {}",
                    bak_root.display()
                )
            })?;
        }
        return Ok(true);
    }

    // No active journal: preserve any legacy `.cdr-backup-*` (which may hold the only copy of an
    // interrupted pre-journal checkpoint) and only sweep `.cdr-mirror-*` non-destructive mirrors.
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if name.starts_with(CDR_LEGACY_BACKUP_PREFIX) {
            bail!(
                "found legacy interrupted checkpoint backup {} without transaction journal; refusing to delete it because it may contain the only copy of the previous checkpoint—restore files manually before resuming",
                path.display()
            );
        }
        if name.starts_with(CDR_PUBLISH_MIRROR_PREFIX)
            && path
                .symlink_metadata()
                .is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir())
        {
            let _ = std::fs::remove_dir_all(&path);
        }
    }
    Ok(false)
}

/// Drain a directory iterator so Linux NFSv4 issues `getdents64` / `READDIRPLUS`
/// instead of only `opendir`/`closedir`, clearing stale negative dentries even when
/// the parent directory's `mtime` has not changed.
fn revalidate_nfs_dir(dir: &Path, target: Option<&std::ffi::OsStr>) {
    if dir.as_os_str().is_empty() {
        return;
    }
    if let Ok(entries) = std::fs::read_dir(dir) {
        for (idx, entry) in entries.flatten().enumerate() {
            if idx < 64 || target.is_some_and(|t| t == entry.file_name().as_os_str()) {
                let _ = entry.file_type();
                let _ = std::fs::symlink_metadata(entry.path());
            }
        }
    }
}

fn ensure_dir_nfs_safe(dir: &Path) -> std::io::Result<()> {
    if std::fs::read_dir(dir).is_ok() {
        return Ok(());
    }
    std::fs::create_dir_all(dir).or_else(|err| retry_nfs_mkdir(dir, err))
}

fn retry_nfs_mkdir(dir: &Path, mut err: std::io::Error) -> std::io::Result<()> {
    use std::io::ErrorKind;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(65);
    let mut backoff = std::time::Duration::from_millis(50);
    let mut attempt: u32 = 0;
    while matches!(
        err.kind(),
        ErrorKind::AlreadyExists | ErrorKind::StaleNetworkFileHandle | ErrorKind::NotFound
    ) {
        if std::fs::symlink_metadata(dir).is_ok_and(|meta| !meta.is_dir()) {
            break;
        }
        if attempt % 4 == 0 {
            if let Some(parent) = dir.parent() {
                if !parent.as_os_str().is_empty() {
                    let probe = parent.join(format!(
                        ".colm-nfs-revalidate-{}-{}",
                        std::process::id(),
                        attempt
                    ));
                    if std::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(&probe)
                        .is_ok()
                    {
                        let _ = std::fs::remove_file(&probe);
                    }
                    if let Some(grandparent) = parent.parent() {
                        if !grandparent.as_os_str().is_empty() && std::fs::read_dir(parent).is_err()
                        {
                            revalidate_nfs_dir(grandparent, parent.file_name());
                        }
                    }
                    revalidate_nfs_dir(parent, dir.file_name());
                }
            }
        }
        if std::fs::read_dir(dir).is_ok() || dir.is_dir() {
            return Ok(());
        }
        // A cached negative entry for a parent can stop mkdir before the leaf was attempted.
        match std::fs::create_dir_all(dir) {
            Ok(()) => return Ok(()),
            Err(next) => err = next,
        }
        if std::time::Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(backoff);
        backoff = (backoff * 2).min(std::time::Duration::from_secs(1));
        attempt = attempt.saturating_add(1);
    }
    Err(err)
}

fn mirror_checkpoint_file(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::hard_link(src, dst).or_else(|_| {
        std::fs::copy(src, dst)?;
        std::fs::OpenOptions::new()
            .write(true)
            .open(dst)?
            .sync_all()
    })
}

fn sync_checkpoint_directory(dir: &Path) -> Result<()> {
    // Windows does not support opening a directory as a regular File to flush it.
    #[cfg(unix)]
    std::fs::File::open(dir)
        .and_then(|f| f.sync_all())
        .with_context(|| format!("cannot sync checkpoint directory {}", dir.display()))?;
    let _ = dir;
    Ok(())
}

fn publish_staged_checkpoint_dir(
    stage_dir: &Path,
    final_dir: &Path,
    staged_mains: &[PathBuf],
    remove_stale_in_final: &[std::ffi::OsString],
) -> Result<()> {
    publish_staged_checkpoint_dir_with_sync(
        stage_dir,
        final_dir,
        staged_mains,
        remove_stale_in_final,
        std::fs::File::sync_all,
    )
}

fn publish_staged_checkpoint_dir_with_sync(
    stage_dir: &Path,
    final_dir: &Path,
    staged_mains: &[PathBuf],
    remove_stale_in_final: &[std::ffi::OsString],
    mut sync_file: impl FnMut(&std::fs::File) -> std::io::Result<()>,
) -> Result<()> {
    ensure_dir_nfs_safe(final_dir).with_context(|| {
        format!(
            "cannot create final restart directory {}",
            final_dir.display()
        )
    })?;
    let _publish_lock = acquire_checkpoint_publish_lock(final_dir)?;
    recover_incomplete_checkpoint_publish_locked(final_dir)?;

    let main_names: std::collections::BTreeSet<std::ffi::OsString> = staged_mains
        .iter()
        .map(|p| {
            p.file_name()
                .map(|n| n.to_os_string())
                .context("staged main restart path has no filename")
        })
        .collect::<Result<_>>()?;
    let mut sidecars = Vec::new();
    let mut mains = Vec::new();
    for entry in std::fs::read_dir(stage_dir).with_context(|| {
        format!(
            "cannot read staged checkpoint directory {}",
            stage_dir.display()
        )
    })? {
        let entry = entry?;
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_dir() {
            continue;
        }
        ensure!(
            kind.is_file(),
            "unsafe staged checkpoint file {}",
            path.display()
        );
        let name = entry.file_name();
        if main_names.contains(&name) {
            mains.push((path, name));
        } else {
            sidecars.push((path, name));
        }
    }
    ensure!(
        mains.len() == main_names.len(),
        "staged checkpoint directory {} is missing one or more verified main restart files",
        stage_dir.display()
    );
    // Publish sidecars/auxiliary restart files before main restart files so an interruption never
    // leaves a main restart file without its matching CDR/material/history sidecar.
    let ordered: Vec<(PathBuf, std::ffi::OsString)> = sidecars.into_iter().chain(mains).collect();

    // Flush staged checkpoint files to NFSv4 backing store before publishing via rename,
    // preventing delayed COMMIT / write-delegation return from shifting mtime after launch.
    for (src, _) in &ordered {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(src)
            .or_else(|_| std::fs::File::open(src))
            .with_context(|| format!("cannot open staged checkpoint file {}", src.display()))?;
        sync_file(&file)
            .with_context(|| format!("cannot sync staged checkpoint file {}", src.display()))?;
    }

    let mut ordered_names = Vec::with_capacity(ordered.len());
    for (_, name) in &ordered {
        let name = name
            .to_str()
            .context("checkpoint filename is not valid UTF-8")?
            .to_owned();
        colm_case::file_lock::validate_checkpoint_output_name("published_file", &name)?;
        ordered_names.push(name);
    }

    let mut backup_names = std::collections::BTreeSet::new();
    for name in &ordered_names {
        backup_names.insert(name.clone());
    }
    for stale in remove_stale_in_final {
        let stale_name = stale
            .to_str()
            .context("stale checkpoint filename is not valid UTF-8")?
            .to_owned();
        colm_case::file_lock::validate_checkpoint_output_name("stale_file", &stale_name)?;
        backup_names.insert(stale_name);
    }

    // Phase A (non-destructive mirror): mirror every pre-existing target via hardlink/copy
    // WITHOUT removing originals from final_dir first, then atomically record the journal.
    let backup_dir_name = format!(
        "{CDR_PUBLISH_MIRROR_PREFIX}{}",
        colm_runtime::cdr_io::new_cdr_checkpoint_id()
    );
    let bak_root = final_dir.join(&backup_dir_name);
    let mut backed_up_files = Vec::new();
    let mut existing_backup_targets = Vec::new();
    for name in backup_names {
        let path = final_dir.join(&name);
        match path.symlink_metadata() {
            Ok(meta) if meta.is_file() => existing_backup_targets.push(name),
            Ok(meta) if meta.is_dir() => continue,
            Ok(_) => bail!("unsafe checkpoint target {}", path.display()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e).with_context(|| format!("cannot stat {}", path.display())),
        }
    }
    if !existing_backup_targets.is_empty() {
        std::fs::create_dir_all(&bak_root).with_context(|| {
            format!(
                "cannot create checkpoint backup directory {}",
                bak_root.display()
            )
        })?;
        std::fs::write(bak_root.join(CDR_MIRROR_MARKER_FILE), b"non-destructive\n").with_context(
            || {
                format!(
                    "cannot write checkpoint mirror marker in {}",
                    bak_root.display()
                )
            },
        )?;
        for name in &existing_backup_targets {
            let orig = final_dir.join(name);
            let bak = bak_root.join(name);
            if let Err(e) = mirror_checkpoint_file(&orig, &bak) {
                let _ = std::fs::remove_dir_all(&bak_root);
                return Err(e).with_context(|| {
                    format!(
                        "cannot mirror existing checkpoint file {} -> {}",
                        orig.display(),
                        bak.display()
                    )
                });
            }
            backed_up_files.push(name.clone());
        }
        sync_checkpoint_directory(&bak_root)?;
    }

    let txn = CdrPublishTxn {
        backup_dir: backup_dir_name,
        backed_up_files,
        published_files: ordered_names.clone(),
    };
    let txn_tmp = final_dir.join(CDR_PUBLISH_TXN_TMP);
    let txn_path = final_dir.join(CDR_PUBLISH_TXN_FILE);
    {
        use std::io::Write;
        let mut f = std::fs::File::create(&txn_tmp)
            .with_context(|| format!("cannot create checkpoint txn {}", txn_tmp.display()))?;
        f.write_all(&serde_json::to_vec(&txn)?)?;
        f.sync_all()?;
    }
    std::fs::rename(&txn_tmp, &txn_path)
        .with_context(|| format!("cannot activate checkpoint txn {}", txn_path.display()))?;
    sync_checkpoint_directory(final_dir)?;

    // Phase B: overwrite/remove files in final_dir; any error recovers from the journal.
    for (src, name) in ordered {
        let dst = final_dir.join(&name);
        if let Err(e) = std::fs::rename(&src, &dst) {
            if let Err(rb_err) = recover_incomplete_checkpoint_publish_locked(final_dir) {
                bail!(
                    "cannot publish staged checkpoint file {} -> {}: {e}; recovery failed: {rb_err:#}",
                    src.display(),
                    dst.display()
                );
            }
            return Err(e).with_context(|| {
                format!(
                    "cannot publish staged checkpoint file {} -> {}",
                    src.display(),
                    dst.display()
                )
            });
        }
    }
    let ordered_set: std::collections::BTreeSet<std::ffi::OsString> =
        ordered_names.iter().map(std::ffi::OsString::from).collect();
    for stale_name in remove_stale_in_final {
        if !ordered_set.contains(stale_name) {
            let stale = final_dir.join(stale_name);
            if stale.is_file() {
                if let Err(e) = std::fs::remove_file(&stale) {
                    if let Err(rb_err) = recover_incomplete_checkpoint_publish_locked(final_dir) {
                        bail!(
                            "cannot remove stale sidecar {}: {e}; recovery failed: {rb_err:#}",
                            stale.display()
                        );
                    }
                    return Err(e).with_context(|| {
                        format!("cannot remove stale sidecar {}", stale.display())
                    });
                }
            }
        }
    }

    // Make replacements durable before dropping the journal, then retire the backup.
    sync_checkpoint_directory(final_dir)?;
    std::fs::remove_file(&txn_path)
        .with_context(|| format!("cannot commit checkpoint txn {}", txn_path.display()))?;
    sync_checkpoint_directory(final_dir)?;
    if bak_root.is_dir() {
        if let Err(e) = std::fs::remove_dir_all(&bak_root) {
            eprintln!(
                "warning: checkpoint committed cleanly, but failed to clean backup {}: {e}",
                bak_root.display()
            );
        }
    }
    Ok(())
}

fn write_land_cdr_restart_if_active(
    restart_path: &Path,
    states: &[StandardLctSnowSoilState],
    meta: Option<&colm_runtime::cdr_io::CdrRestartMeta>,
    checkpoint_id: &str,
    hist_window_open: bool,
) -> Result<bool> {
    if !states.iter().any(|state| state.cdr.is_some()) {
        return Ok(false);
    }
    let land: Vec<Option<colm_core::cdr::ErwPatchState>> = states
        .iter()
        .map(|state| state.cdr.as_deref().cloned())
        .collect();
    let sidecar = colm_runtime::cdr_io::cdr_restart_sidecar_path(restart_path)?;
    let member = colm_runtime::cdr_io::land_checkpoint_member(restart_path)?;
    colm_runtime::cdr_io::write_cdr_restart_with_member(
        &sidecar,
        Some(&land),
        None,
        meta,
        Some(checkpoint_id),
        Some(&member),
    )?;
    colm_runtime::cdr_io::stamp_restart_cdr_checkpoint(
        restart_path,
        checkpoint_id,
        &member,
        hist_window_open,
    )?;
    Ok(true)
}

fn write_river_cdr_restart_if_active(
    river_restart: &Path,
    river: &colm_runtime::river::RiverModel,
    checkpoint_id: &str,
    hist_window_open: bool,
) -> Result<bool> {
    let Some(cdr) = river.cdr.as_ref() else {
        return Ok(false);
    };
    let sidecar = colm_runtime::cdr_io::cdr_river_restart_sidecar_path(river_restart)?;
    let member = colm_runtime::cdr_io::river_checkpoint_member(river_restart)?;
    let riv_restart = colm_runtime::cdr_io::CdrRiverRestartState {
        state: cdr.state.clone(),
        air_temp_k: cdr.air_temp_k.clone(),
        atm_pco2_atm: cdr.atm_pco2_atm,
    };
    colm_runtime::cdr_io::write_cdr_restart_with_member(
        &sidecar,
        None,
        Some(&riv_restart),
        None,
        Some(checkpoint_id),
        Some(&member),
    )?;
    colm_runtime::cdr_io::stamp_restart_cdr_checkpoint(
        river_restart,
        checkpoint_id,
        &member,
        hist_window_open,
    )?;
    Ok(true)
}

fn resolve_cdr_config(arguments: &Arguments) -> Result<Option<colm_runtime::cdr::LoadedCdrConfig>> {
    let path = if let Some(explicit) = &arguments.cdr {
        ensure!(
            explicit.is_file(),
            "--cdr file does not exist: {}",
            explicit.display()
        );
        explicit.clone()
    } else {
        let default_path = arguments.case_directory.join("cdr.toml");
        if !default_path.is_file() {
            return Ok(None);
        }
        default_path
    };
    let loaded = colm_runtime::cdr::load_cdr_config(&path)?;
    if !loaded.config.enabled {
        return Ok(None);
    }
    Ok(Some(loaded))
}

/// CH4 `core` history 要不要累加与写出：模板上有 CH4 provider 时看它的
/// `methane_history_accumulation_mode`（1 = `core`；0 = 不写）。没有 CH4 时这个开关无所谓。
fn methane_core_history(templates: &[StandardLctRestartTemplate]) -> bool {
    templates
        .iter()
        .find_map(|template| template.bgc.as_ref().and_then(|bgc| bgc.methane.as_ref()))
        .is_none_or(|(setup, _)| setup.params.history_accumulation_mode() == 1)
}

fn append_material_restart(
    templates: &[StandardLctRestartTemplate],
    states: &[StandardLctSnowSoilState],
    path: &Path,
    cache: Option<&colm_runtime::material::ForcingCache<'_>>,
) -> Result<()> {
    if let Some((material, _)) = templates
        .first()
        .and_then(|template| template.material.as_ref())
    {
        let tracks = states
            .iter()
            .map(|state| {
                state
                    .material
                    .as_deref()
                    .map(|track| &track.state)
                    .context("every patch of a material run carries material state")
            })
            .collect::<Result<Vec<_>>>()?;
        let wa: Vec<f64> = states
            .iter()
            .map(|state| state.soil_water.aquifer_water_mm)
            .collect();
        let patch_types: Vec<i32> = templates
            .iter()
            .map(|template| template.patch_type)
            .collect();
        colm_runtime::material::write_land_material_restart(
            path,
            &material.set,
            &tracks,
            material.aquifer_mixing_water_mm,
            cache,
            &colm_runtime::material::RestartStateCheck {
                wa: &wa,
                patch_types: &patch_types,
                variably_saturated_flow: material.variably_saturated_flow,
            },
        )?;
    }
    // `material_lifecycle_land_write_restart`：CH4 provider 的状态接在材料事务之后。
    let methane = templates
        .first()
        .and_then(|template| template.bgc.as_ref())
        .and_then(|bgc| bgc.methane.as_ref());
    if let Some((setup, _)) = methane {
        let patches = states
            .iter()
            .map(|state| {
                let bgc = state
                    .bgc
                    .as_deref()
                    .context("a methane patch needs its BGC state")?;
                let patch = bgc
                    .methane
                    .as_deref()
                    .context("a methane patch needs its methane state")?;
                Ok((patch, &bgc.methane_acc))
            })
            .collect::<Result<Vec<_>>>()?;
        colm_runtime::methane::write_restart(path, setup, &patches)?;
    }
    Ok(())
}

/// 写续跑文件时要附带的历史累加器信息（`land_history_restart.inc`）。
struct HistoryRestart {
    config: colm_runtime::history_sidecar::SidecarConfig,
    /// 模型的步长 [s]：与窗口自然长度比较，判断重启点上的窗口是否已经完整。
    time_step_seconds: f64,
    /// 当前历史区间的原始累加状态；没开 history 时为 `None`（恒为空窗口）。
    window:
        Option<std::sync::Arc<std::sync::Mutex<Vec<colm_runtime::history_sidecar::HistoryWindow>>>>,
    /// 运行终点（非自然边界）清零前的材料/CH4 累加器；有值时旁车用它而不是状态里的。
    material_raw: Option<colm_runtime::material_sidecar::RawMaterialsHandle>,
    /// 每个 patch 是不是城市（城市累加器排在旁车的 `urban` 维上），全部分块按装配顺序。
    urban: Vec<bool>,
}

/// 续跑文件 → 同目录的旁车路径。
fn history_sidecar_path(restart: &Path) -> Result<PathBuf> {
    let name = restart
        .file_name()
        .and_then(|name| name.to_str())
        .context("a restart path has no file name")?;
    Ok(restart.with_file_name(colm_runtime::history::history_sidecar_name(name)?))
}

/// 上游每写一份续跑文件，都同时写历史累加器旁车 `<case>_restart_hist_<date>_<block>.nc`
/// （`write_sidecar` → 全部累加器 → `hacc_complete = 1`，标记名与上游一致，Fortran 可直接读），
/// 并在主重启末尾写 Rust-only 的 `history_sidecar_required = 1`（Fortran 忽略它）。区间跨过
/// 重启时旁车带全部已分配的累加器（[`colm_runtime::history_sidecar`]）。
fn mark_history_restart(
    restart: &Path,
    history: &HistoryRestart,
    materials: Option<&colm_runtime::material_sidecar::SidecarMaterials<'_>>,
    date: CalendarTime,
) -> Result<()> {
    mark_history_restart_with_river(restart, history, None, false, materials, date)
}

/// 重启点上的历史窗口是否已经完整（`save_history_acc_restart` 的判据）。
///
/// 完整窗口不写旁车、也不给主重启打 `history_sidecar_required`：上游读回时反正会丢弃它，
/// 而旁车是 patch 分辨率的全部累加器（全球算例数百 MB）。只有真正跨重启的不完整窗口才写。
fn history_window_complete(history: &HistoryRestart, date: CalendarTime) -> Result<bool> {
    let steps = history
        .window
        .as_ref()
        .map(|window| {
            window
                .lock()
                .expect("history window lock")
                .first()
                .map_or(0, |window| window.steps)
        })
        .unwrap_or(0);
    colm_runtime::history_sidecar::window_is_complete(
        history.config.frequency,
        history.time_step_seconds,
        date,
        steps,
    )
}

/// `read_history_acc_restart` 的材料部分：区间跨过重启时，用旁车里的累加器覆盖起跑状态
/// （材料的 `a_mt_*`/`a_water_*` 只在旁车里；CH4 的累加量覆盖续跑文件读回的那份）。
/// `file_patches` 是旁车的 patch 数，`index` 给出模板在旁车里的位置。
fn restore_sidecar_materials(
    templates: &mut [StandardLctRestartTemplate],
    sidecar: &Path,
    file_patches: usize,
    index: impl Fn(usize, &StandardLctRestartTemplate) -> usize,
) -> Result<()> {
    let Some(first) = templates.first() else {
        return Ok(());
    };
    let set = first
        .material
        .as_ref()
        .map(|(material, _)| material.set.clone());
    let setup = first
        .bgc
        .as_ref()
        .and_then(|bgc| bgc.methane.as_ref())
        .map(|(setup, _)| setup.clone());
    if set.is_none() && setup.is_none() {
        return Ok(());
    }
    let restored =
        colm_runtime::material_sidecar::read(sidecar, set.as_ref(), setup.as_ref(), file_patches)?;
    for (position, template) in templates.iter_mut().enumerate() {
        let at = index(position, template);
        if let (Some(accumulators), Some((_, state))) =
            (restored.materials.as_ref(), template.material.as_mut())
        {
            let patch = &accumulators[at];
            state.acc = patch.materials.clone();
            state.water_acc = patch.water.clone();
        }
        if let (Some(accumulators), Some(bgc)) = (restored.methane.as_ref(), template.bgc.as_mut())
        {
            bgc.initial.methane_acc = accumulators[at];
        }
    }
    Ok(())
}

/// 旁车的材料部分（`material_history_write` + 生命周期钩子）要的累加器：有输运材料或 CH4
/// provider 时才有，取自各 patch 状态。
fn sidecar_materials<'a>(
    templates: &'a [StandardLctRestartTemplate],
    states: &[StandardLctSnowSoilState],
) -> Result<Option<colm_runtime::material_sidecar::SidecarMaterials<'a>>> {
    use colm_runtime::material_sidecar::PatchAccumulators;
    let first = templates.first();
    let set = first
        .and_then(|template| template.material.as_ref())
        .map(|(material, _)| &material.set);
    let setup = first
        .and_then(|template| template.bgc.as_ref())
        .and_then(|bgc| bgc.methane.as_ref())
        .map(|(setup, _)| setup);
    if set.is_none() && setup.is_none() {
        return Ok(None);
    }
    let patches = match set {
        Some(_) => states
            .iter()
            .map(|state| {
                state
                    .material
                    .as_deref()
                    .map(|track| PatchAccumulators::of(&track.state))
                    .context("every patch of a material run carries material state")
            })
            .collect::<Result<Vec<_>>>()?,
        None => Vec::new(),
    };
    let methane = match setup {
        Some(setup) => Some((
            setup,
            states
                .iter()
                .map(|state| {
                    state
                        .bgc
                        .as_deref()
                        .map(|bgc| bgc.methane_acc)
                        .context("a methane patch needs its BGC state")
                })
                .collect::<Result<Vec<_>>>()?,
        )),
        None => None,
    };
    Ok(Some(colm_runtime::material_sidecar::SidecarMaterials {
        set,
        patches,
        methane,
    }))
}

/// [`mark_history_restart`]；空间构建另带 `hacc_river`。
/// `block` 是这个续跑文件在全部 patch 里的区间（多分块空间算例）；`None` 为整份窗口。
fn mark_history_restart_with_river(
    restart: &Path,
    history: &HistoryRestart,
    block: Option<std::ops::Range<usize>>,
    river_required: bool,
    materials: Option<&colm_runtime::material_sidecar::SidecarMaterials<'_>>,
    date: CalendarTime,
) -> Result<()> {
    // 重启点已经是一个完整窗口：不写旁车，也不打要求旁车的标记（读回时会被丢弃）。
    if history_window_complete(history, date)? {
        // 主重启是从上一份续跑复制来的，可能带着旧的 `history_sidecar_required`；这次故意
        // 不写旁车，必须把旧标记清零，否则下一次分段跑会要求一份不存在的旁车。
        let mut primary = netcdf::append(restart)
            .with_context(|| format!("cannot reopen {}", restart.display()))?;
        if let Some(mut marker) = primary.variable_mut("history_sidecar_required") {
            let patches = marker
                .dimensions()
                .first()
                .map_or(1, |dimension| dimension.len());
            marker.put_values(&vec![0.0; patches], ..)?;
        }
        primary
            .close()
            .with_context(|| format!("cannot close {}", restart.display()))?;
        return Ok(());
    }
    let mut windows = history
        .window
        .as_ref()
        .map(|window| window.lock().expect("history window lock").clone())
        .unwrap_or_else(|| vec![colm_runtime::history_sidecar::HistoryWindow::default()]);
    if let Some(block) = block.clone() {
        if windows.len() > 1 {
            windows = windows[block].to_vec();
        }
    }
    let patches = colm_init::RestartFile::open(restart)?.dimension("patch")?;
    let sidecar = history_sidecar_path(restart)?;
    let urban = match &block {
        Some(block) if history.urban.len() > 1 => &history.urban[block.clone()],
        _ => &history.urban[..],
    };
    // 上游分两步：`write_sidecar` 先落 `hacc_complete = 0` 与全部累加器，调用方写完
    // `.river` 求和后再把完成标记改成 1。材料部分也是旁车的一部分，必须在完成标记之前写。
    colm_runtime::history_sidecar::write_sidecar_uncommitted(
        &sidecar,
        patches,
        &history.config,
        &windows,
        river_required,
        urban,
    )?;
    // 区间跨过重启（`window_active`）时旁车再带材料部分；运行终点（非自然边界）用清零前的快照。
    if let Some(materials) = materials.filter(|_| windows.first().is_some_and(|w| w.steps > 0)) {
        let raw = history
            .material_raw
            .as_ref()
            .and_then(|raw| raw.lock().expect("material raw lock").clone());
        match raw {
            Some(raw) => {
                let raw = match &block {
                    Some(block) if raw.len() > 1 => raw[block.clone()].to_vec(),
                    _ => raw,
                };
                let patches = match materials.set {
                    Some(_) => raw
                        .iter()
                        .map(|patch| {
                            patch
                                .material
                                .clone()
                                .context("the raw material window lost a patch")
                        })
                        .collect::<Result<_>>()?,
                    None => Vec::new(),
                };
                let methane = match &materials.methane {
                    Some((setup, _)) => Some((
                        *setup,
                        raw.iter()
                            .map(|patch| {
                                patch.methane.context("the raw methane window lost a patch")
                            })
                            .collect::<Result<_>>()?,
                    )),
                    None => None,
                };
                let raw_materials = colm_runtime::material_sidecar::SidecarMaterials {
                    set: materials.set,
                    patches,
                    methane,
                };
                colm_runtime::material_sidecar::write(&sidecar, &raw_materials)?;
            }
            None => colm_runtime::material_sidecar::write(&sidecar, materials)?,
        }
    }
    // `complete_history_acc_restart`：全部内容（含 `.river`）落盘后才认这一窗。
    colm_runtime::history_sidecar::commit_sidecar(&sidecar)?;
    let mut primary =
        netcdf::append(restart).with_context(|| format!("cannot reopen {}", restart.display()))?;
    // 续跑起点本身就是带标记的续跑文件时，写出是从它复制来的，标记已经在了。
    match primary.variable_mut("history_sidecar_required") {
        Some(mut marker) => marker.put_values(&vec![1.0; patches], ..)?,
        None => primary
            .add_variable::<f64>("history_sidecar_required", &["patch"])?
            .put_values(&vec![1.0; patches], ..)?,
    }
    primary
        .close()
        .with_context(|| format!("cannot close {}", restart.display()))?;
    Ok(())
}

/// 续跑里 `rst`/`rss`/`gs0sun`/`gs0sha` 的“保持上一次赋值”状态。
///
/// 上游这几个是 module 时间变量：某一步没赋值时保留上一步的值。以前每步都建完整
/// [`RestartSnapshot`] 再 `carry_forward`，0.1° 全球时每步给 715k patch 各 clone 两条
/// `Vec<f64>`，普通步纯属浪费。这里只留四个 `Option<f64>`，到期写重启时才建快照。
#[derive(Debug, Clone, Copy, Default)]
struct DiagnosticsCarry {
    stomatal_resistance: Option<f64>,
    soil_surface_resistance: Option<f64>,
    gs0sun: Option<f64>,
    gs0sha: Option<f64>,
}

impl DiagnosticsCarry {
    /// 从 runtime 的轻量 carry 合并；普通步不再保留完整 `PatchOutput`。
    fn merge(&mut self, carry: &colm_runtime::PatchOutputCarry) {
        if let Some(value) = carry.stomatal_resistance {
            self.stomatal_resistance = Some(value);
        }
        if let Some(value) = carry.soil_surface_resistance {
            self.soil_surface_resistance = Some(value);
        }
        self.gs0sun = carry.gs0sun.or(self.gs0sun);
        self.gs0sha = carry.gs0sha.or(self.gs0sha);
    }
}

/// 续跑写出要的、状态里没有的那部分步输出。
struct RestartSnapshot {
    matric_potential_mm: Vec<f64>,
    hydraulic_conductivity_mm_s: Vec<f64>,
    diagnostics: SurfaceDiagnosticsRow,
    /// 这一步末尾是否重读了 LAI（见 `EvolvedStepOutput::lai_refreshed`）。
    lai_refreshed: bool,
    /// 被强迫缺测遮蔽、整步跳过的 patch：续跑里只替换 `tlai`/`tsai`，上面三项不用。
    masked: bool,
}

impl RestartSnapshot {
    /// 被强迫缺测遮蔽的 patch：没有步输出，写回时保留起跑重启里的值。
    fn masked() -> Self {
        Self {
            matric_potential_mm: Vec::new(),
            hydraulic_conductivity_mm_s: Vec::new(),
            diagnostics: SurfaceDiagnosticsRow {
                cosine_zenith: f64::NAN,
                wet_snow_fraction: f64::NAN,
                tref: f64::NAN,
                qref: f64::NAN,
                stomatal_resistance: None,
                soil_surface_resistance: None,
                trad: f64::NAN,
                emis: f64::NAN,
                z0m: f64::NAN,
                zol: f64::NAN,
                rib: f64::NAN,
                ustar: f64::NAN,
                qstar: f64::NAN,
                tstar: f64::NAN,
                fm: f64::NAN,
                fh: f64::NAN,
                fq: f64::NAN,
                gs0sun: None,
                gs0sha: None,
            },
            lai_refreshed: false,
            masked: true,
        }
    }

    fn new(
        state: &StandardLctSnowSoilState,
        output: PatchStepOutput<'_>,
        cosine_zenith: f64,
    ) -> Result<Self> {
        Ok(match output {
            PatchStepOutput::Soil(output) => Self {
                matric_potential_mm: output.water.soil.matric_potential_mm.clone(),
                hydraulic_conductivity_mm_s: output.water.soil.hydraulic_conductivity_mm_s.clone(),
                diagnostics: SurfaceDiagnosticsRow::from_lct(&output.energy, cosine_zenith)?,
                lai_refreshed: false,
                masked: false,
            },
            // 冰川分支不调 `soilwater`：`smp`/`hk` 保持重启里的值。
            PatchStepOutput::Glacier(output) => Self {
                matric_potential_mm: state.soil_water.matric_potential_mm.clone(),
                hydraulic_conductivity_mm_s: state.soil_water.hydraulic_conductivity_mm_s.clone(),
                diagnostics: SurfaceDiagnosticsRow::from_glacier(&output.thermal, cosine_zenith),
                lai_refreshed: false,
                masked: false,
            },
            // 湖同样不调 `soilwater`。
            // 城市：透水地面的 `WATER_2014` 已把 `smp`/`hk` 写进状态。
            PatchStepOutput::Urban(output) => Self {
                matric_potential_mm: state.soil_water.matric_potential_mm.clone(),
                hydraulic_conductivity_mm_s: state.soil_water.hydraulic_conductivity_mm_s.clone(),
                diagnostics: SurfaceDiagnosticsRow::from_urban(output, cosine_zenith),
                lai_refreshed: false,
                masked: false,
            },
            PatchStepOutput::Lake(output) => Self {
                matric_potential_mm: state.soil_water.matric_potential_mm.clone(),
                hydraulic_conductivity_mm_s: state.soil_water.hydraulic_conductivity_mm_s.clone(),
                diagnostics: SurfaceDiagnosticsRow::from_lake(&output.thermal, cosine_zenith),
                lai_refreshed: false,
                masked: false,
            },
        })
    }
}

/// 把步末状态写成一份续跑文件（以输入重启为底，只替换推进过的变量）。
///
/// 每个 patch 的模板各出一份覆盖量，再按 `patch`/`pft` 维拼成整变量
/// （[`colm_runtime::multi_patch::merge_overrides`]）。
fn write_evolved_restart(
    templates: &[StandardLctRestartTemplate],
    states: &[StandardLctSnowSoilState],
    snapshots: &[RestartSnapshot],
    restart_in: &Path,
    restart_out: &Path,
    expected_identity: Option<&RestartTemplateIdentity>,
) -> Result<()> {
    ensure!(
        templates.len() == states.len() && templates.len() == snapshots.len(),
        "every written patch needs a template, a state, and a snapshot"
    );
    let in_dir = restart_in.parent().map(|p| {
        if p.as_os_str().is_empty() {
            Path::new(".")
        } else {
            p
        }
    });
    let _input_guard = in_dir.map(prepare_restart_dir_for_read).transpose()?;
    let pft_in = colm_runtime::pft::pft_restart_path(restart_in)?;
    let needs_pft = templates.iter().any(|template| template.pft.is_some());
    let _pft_guard = if needs_pft || expected_identity.is_some_and(|id| id.pft.is_some()) {
        pft_in
            .parent()
            .map(|p| {
                if p.as_os_str().is_empty() {
                    Path::new(".")
                } else {
                    p
                }
            })
            .filter(|p| in_dir.is_none_or(|d| !same_dir_path(p, d)))
            .map(prepare_restart_dir_for_read)
            .transpose()?
    } else {
        None
    };
    if let Some(expected) = expected_identity {
        let needs_bgc = states.first().is_some_and(|s| s.bgc.is_some());
        let needs_urban = templates
            .iter()
            .zip(states)
            .any(|(t, s)| t.urban.is_some() && s.urban.is_some());
        verify_restart_template_identity(expected, restart_in, needs_pft, needs_bgc, needs_urban)?;
    }
    let source = colm_init::RestartFile::open(restart_in)?;
    // 空间算例的第一个 patch 不一定是土壤 patch：只要有一个 patch 带 PFT 就有 PFT 重启。
    let pft_source = needs_pft
        .then(|| colm_init::RestartFile::open(&pft_in))
        .transpose()?;
    let slots = templates
        .iter()
        .map(|template| {
            // 每个 patch 在 PFT 重启里的区间就是装配时用的那一段（单点按 patch 推，空间来自 `landpft`）。
            let pfts = match (&pft_source, template.pft.as_ref()) {
                (Some(_), Some(pft)) => pft.pft_range(),
                _ => 0..0,
            };
            Ok(colm_runtime::multi_patch::PatchSlot {
                patch: template.patch,
                pfts,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let merge = |file: &colm_init::RestartFile, lists: Vec<Vec<colm_init::RestartOverride>>| {
        colm_runtime::multi_patch::merge_overrides(file, &slots, lists)
    };

    // 主重启。`t_grnd` 是雪层合并之后重取的那个（`CoLMMAIN.F90:1452`）。
    let mut lists = Vec::with_capacity(templates.len());
    for ((template, state), snapshot) in templates.iter().zip(states).zip(snapshots) {
        if snapshot.masked {
            lists.push(template.masked_overrides(state)?);
            continue;
        }
        let mut overrides = template.evolved_snow_overrides(
            state,
            EvolvedStepOutput {
                ground_temperature_k: state.surface_temperature_k(),
                matric_potential_mm: &snapshot.matric_potential_mm,
                hydraulic_conductivity_mm_s: &snapshot.hydraulic_conductivity_mm_s,
                diagnostics: snapshot.diagnostics,
                lai_refreshed: snapshot.lai_refreshed,
            },
        )?;
        // `DEF_USE_IRRIGATION`：灌溉量与 `irrig_method_*`（后者是作物汇总写的 patch 量）。
        if let Some(irrigation) = &state.irrigation {
            let diagnostics = state
                .bgc
                .as_ref()
                .context("the irrigation state needs the CROP BGC state")?
                .irrigation_diagnostics;
            overrides.extend(colm_runtime::irrigation::time_overrides(
                irrigation,
                &diagnostics,
                &source,
                template.patch,
            )?);
        }
        lists.push(overrides);
    }
    let overrides = merge(&source, lists)?;
    if let Some(parent) = restart_out.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("cannot create {}", parent.display()))?;
    }
    write_restart(restart_in, restart_out, overrides.as_slice())?;
    colm_runtime::hybrid::mark_restart(restart_out, hybrid_fingerprint())?;

    // PFT 子网格另有一份时间重启（`<case>_restart_pft_<date>_…nc`），与主重启同目录。
    if let Some(pft_source) = &pft_source {
        let mut lists = Vec::with_capacity(templates.len());
        for ((template, state), snapshot) in templates.iter().zip(states).zip(snapshots) {
            // 空间算例的非土壤 patch 没有 PFT（区间为空），不改 PFT 重启。
            if template.pft.is_none() {
                lists.push(Vec::new());
                continue;
            }
            let (Some(pft_template), Some(pft)) = (&template.pft, &state.energy.pft) else {
                anyhow::bail!("patch {} has no PFT subgrid to write back", template.patch);
            };
            let mut overrides = pft_template.overrides(pft);
            // 被遮蔽的 patch：只有起跑时对整列赋值的量 —— `LAI_readin` 的 `tlai_p`/`tsai_p`，
            // 以及 CROP 下 `CROP_readin`（`CoLM.F90:430`）的施肥、播种日与灌溉方式。
            if snapshot.masked {
                overrides.retain(|o| matches!(o.name.as_str(), "tlai_p" | "tsai_p"));
                if let Some(bgc) = &state.bgc {
                    overrides.extend(
                        colm_runtime::bgc::BgcTemplate::overrides(bgc, pft_source)
                            .into_iter()
                            .filter(|o| {
                                matches!(
                                    o.name.as_str(),
                                    "manunitro_p"
                                        | "fertnitro_p"
                                        | "plantdate_p"
                                        | "irrig_method_p"
                                )
                            }),
                    );
                }
                lists.push(overrides);
                continue;
            }
            // `WRITE_PFTimeVariables` 在 BGC 下把 `WRITE_BGCPFTimeVariables` 写进同一份文件。
            if let Some(bgc) = &state.bgc {
                overrides.extend(colm_runtime::bgc::BgcTemplate::overrides(bgc, pft_source));
            }
            if let Some(irrigation) = &state.irrigation {
                overrides.push(colm_runtime::irrigation::pft_override(irrigation));
            }
            lists.push(overrides);
        }
        let overrides = merge(pft_source, lists)?;
        write_restart(
            &pft_in,
            &colm_runtime::pft::pft_restart_path(restart_out)?,
            &overrides,
        )?;
    }
    // BGC 的 patch 级时间变量另有一份（`<case>_restart_bgc_<date>_…nc`）。
    if states.first().is_some_and(|s| s.bgc.is_some()) {
        let bgc_in = colm_runtime::bgc::bgc_time_path(restart_in)?;
        let bgc_source = colm_init::RestartFile::open(&bgc_in)?;
        let lists = states
            .iter()
            .map(|state| {
                let bgc = state
                    .bgc
                    .as_ref()
                    .context("every BGC patch needs its BGC state")?;
                Ok(colm_runtime::bgc::BgcTemplate::overrides(bgc, &bgc_source))
            })
            .collect::<Result<Vec<_>>>()?;
        let overrides = merge(&bgc_source, lists)?;
        write_restart(
            &bgc_in,
            &colm_runtime::bgc::bgc_time_path(restart_out)?,
            &overrides,
        )?;
    }
    // 城市单元另有一份时间重启（`<case>_restart_urban_<date>_…nc`），与主重启同目录。
    // 空间算例一块里有多个城市单元：每个城市 patch 只改自己那一格（`urban_index`），
    // 以第一个的整变量为底，依次把其余单元的那一格拷进去。
    let urban_patches = templates
        .iter()
        .zip(states)
        .zip(snapshots)
        .filter_map(|((template, state), snapshot)| {
            template
                .urban
                .as_ref()
                .zip(state.urban.as_ref())
                .map(|(t, s)| (template, state, t, s, snapshot.masked))
        })
        .collect::<Vec<_>>();
    if !urban_patches.is_empty() {
        let urban_count =
            colm_init::RestartFile::open(&urban_restart_path(restart_in)?)?.dimension("urban")?;
        let mut merged: Option<Vec<colm_init::RestartOverride>> = None;
        for (template, state, urban_template, urban, masked) in urban_patches {
            // `UrbanLAI_readin` 同时写 `urb_lai(u)` 与 `tlai(npatch)`（两者恒等），所以装了城市月度
            // LAI 时 `tree_lai`/`tree_sai` 就是当前的 `tlai`/`tsai`；没装时二者都停在重启值。
            let tree = template
                .monthly_leaf_area_index
                .as_ref()
                .filter(|lai| lai.is_urban())
                .map(|_| {
                    (
                        state.energy.temporal_canopy.leaf_area_index,
                        state.energy.temporal_canopy.stem_area_index,
                    )
                });
            // 被遮蔽的单元整步跳过：本单元那一格保留起跑值（`tree_lai/tree_sai` 除外）。
            let overrides = if masked {
                urban_template.masked_overrides(urban, tree)?
            } else {
                urban_template.overrides(urban, tree)?
            };
            match merged.as_mut() {
                None => merged = Some(overrides),
                Some(merged) => {
                    let unit = urban_template.urban_index;
                    for (into, from) in merged.iter_mut().zip(overrides) {
                        ensure!(into.name == from.name, "urban overrides are not aligned");
                        let width = from.values.len() / urban_count;
                        into.values[unit * width..(unit + 1) * width]
                            .copy_from_slice(&from.values[unit * width..(unit + 1) * width]);
                    }
                }
            }
        }
        write_restart(
            &urban_restart_path(restart_in)?,
            &urban_restart_path(restart_out)?,
            merged.expect("at least one urban patch").as_slice(),
        )?;
    }
    Ok(())
}

/// 周期续跑文件的落点：与窗口终点那份同一套命名，`cdate` 取该步的 `jdate`
/// （步末 `idate` 经 `adj2begin`，即 86400 秒写成次日 0 秒）。
struct PeriodicRestarts {
    directory: PathBuf,
    name: String,
    land_cover_year: i64,
    /// 分块后缀：单点是 `w180_s90`，空间算例是 `e110_n20` 这样的块名。
    block: String,
}

impl PeriodicRestarts {
    fn path(&self, end_time: CalendarTime) -> PathBuf {
        let label = date_label(normalized_day_end(end_time));
        self.directory.join(&label).join(format!(
            "{}_restart_{label}_lc{:04}_{}.nc",
            self.name, self.land_cover_year, self.block
        ))
    }
}

/// 单点算例的分块后缀（`get_filename_block` 对单点给的块名）。
const SINGLE_POINT_BLOCK: &str = "w180_s90";

const NO_STEP: &str = "the window produced no step, so there is no evolved state to write back; \
                       check that DEF_simulation_time%end is after %start";

fn write_restart(
    restart_in: &Path,
    restart_out: &Path,
    overrides: &[colm_init::RestartOverride],
) -> Result<()> {
    colm_init::RestartFile::open(restart_in)
        .with_context(|| format!("cannot open the input restart {}", restart_in.display()))?
        .write_with(restart_out, overrides)
        .with_context(|| {
            format!(
                "cannot write the evolved restart to {}",
                restart_out.display()
            )
        })
}

/// 算例开了 history 就开一个会话，否则返回 `None`（不建目录、不写文件）。
fn history_session(
    config: &PointRuntimeConfig,
    outputs: &ResolvedOutputs,
) -> Result<Option<HistorySession>> {
    let Some(directory) = &outputs.history_directory else {
        return Ok(None);
    };
    // `DEF_HIST_FREQ = 'none'`（声明默认值）：上游 `hist_out` 走 `CASE default`，从不写文件，
    // 但照样累加 —— 续跑旁车要这个窗口，所以仍建一个只累加的会话（空调度）。
    config
        .history_session(directory, outputs.history_stem.clone())
        .map(Some)
}

/// 输出落点的两种来源：命令行逐项给，或按算例目录约定推出。
enum OutputSpec {
    Explicit {
        restart_out: PathBuf,
        history_directory: Option<PathBuf>,
        history_stem: String,
    },
    CaseOutputs,
}

struct ResolvedOutputs {
    restart_out: PathBuf,
    /// 按算例目录约定落盘时才写周期续跑；命令行逐项指定输出时只写终点那一份。
    periodic: Option<PeriodicRestarts>,
    history_directory: Option<PathBuf>,
    history_stem: String,
}

impl OutputSpec {
    /// `CaseOutputs` 照 Fortran `colm.x` 的落点：
    ///
    /// * 重启：`<out>/<case>/restart/<cdate>/<case>_restart_<cdate>_lc<year>_w180_s90.nc`，
    ///   `cdate` 取**窗口终点**（上游在最后一步之后按 `idate` 写续跑文件，
    ///   `MOD_Vars_TimeVariables.F90:1109`）；
    /// * history：`<out>/<case>/history/<case>_hist_*.nc` —— `colm-cli` 的
    ///   `history_files` 只认 `*_hist_*.nc`，前缀必须是算例名，而不是缺省的 `colm-rs`。
    fn resolve(
        &self,
        layout: &colm_case::Layout,
        name: &str,
        document: &Document,
        config: &PointRuntimeConfig,
    ) -> Result<ResolvedOutputs> {
        match self {
            Self::Explicit {
                restart_out,
                history_directory,
                history_stem,
            } => Ok(ResolvedOutputs {
                restart_out: restart_out.clone(),
                periodic: None,
                history_directory: history_directory.clone(),
                history_stem: history_stem.clone(),
            }),
            Self::CaseOutputs => {
                let year = integer_field(document, "DEF_LC_YEAR")?;
                let out = layout.out().join(name);
                let label = date_label(normalized_day_end(config.end));
                Ok(ResolvedOutputs {
                    restart_out: out
                        .join("restart")
                        .join(&label)
                        .join(format!("{name}_restart_{label}_lc{year:04}_w180_s90.nc")),
                    periodic: Some(PeriodicRestarts {
                        directory: out.join("restart"),
                        name: name.to_owned(),
                        land_cover_year: year,
                        block: SINGLE_POINT_BLOCK.to_owned(),
                    }),
                    history_directory: Some(out.join("history")),
                    history_stem: name.to_owned(),
                })
            }
        }
    }
}

/// 算例目录 → 两份输入重启的路径。
///
/// 初始化器写的是**带块后缀**的名字：常数重启
/// `<site>_restart_const_lc<year>_w180_s90.nc`，时间重启
/// `<site>_restart_<cdate>_lc<year>_w180_s90.nc`，其中 `cdate = %04d-%03d-%05d`
/// （年-儒略日-当日秒），与上游 `MOD_Vars_TimeVariables.F90:1109` 的写法一致。
struct RestartFiles {
    constant: PathBuf,
    initial: PathBuf,
}

fn restart_files(
    layout: &colm_case::Layout,
    name: &str,
    document: &Document,
    config: &PointRuntimeConfig,
) -> Result<RestartFiles> {
    let year = integer_field(document, "DEF_LC_YEAR")?;
    let out = layout.out().join(name);
    let label = date_label(config.start);
    let constant = out
        .join("restart/const")
        .join(format!("{name}_restart_const_lc{year:04}_w180_s90.nc"));
    let initial = out
        .join("restart")
        .join(&label)
        .join(format!("{name}_restart_{label}_lc{year:04}_w180_s90.nc"));
    for path in [&constant, &initial] {
        ensure!(
            path.is_file(),
            "{} is missing; run mksrfdata and mkinidata for this case first",
            path.display()
        );
    }
    Ok(RestartFiles { constant, initial })
}

/// `ParaOpt/<case>_baseflow.nc` 里的 `scale_baseflow(patch)`。
///
/// 上游 `ncio_read_vector (file, 'scale_baseflow', landpatch, scale_baseflow, defval = 1.)`
/// （`MOD_Opt_Baseflow.F90:37-38`）：**文件不在、或文件里没有这个变量**，都取 1.0。
/// 本机三个黄金算例都属于前者（内核日志会打 "default value is used"），
/// 所以这道读取对它们没有影响；被标定过的算例则从此与内核一致。
fn read_block_baseflow_scales(
    layout: &colm_case::Layout,
    name: &str,
    block: &str,
    patch_count: usize,
) -> Result<Option<Vec<f64>>> {
    let path = layout
        .out()
        .join(name)
        .join("restart/ParaOpt")
        .join(format!("{name}_baseflow_{block}.nc"));
    if !path.is_file() {
        return Ok(None);
    }
    let file = colm_init::RestartFile::open_cached(&path)?;
    if file.variable_dimensions("scale_baseflow").is_err() {
        return Ok(None);
    }
    let values = file.floats("scale_baseflow")?.to_vec();
    ensure!(
        values.len() >= patch_count,
        "{} carries {} `scale_baseflow` value(s), too few for {patch_count} patch(es)",
        path.display(),
        values.len()
    );
    Ok(Some(values))
}

fn read_baseflow_scale(
    layout: &colm_case::Layout,
    name: &str,
    patch: usize,
    block: &str,
) -> Result<f64> {
    // 文件名与重启同一套块后缀约定：`MOD_Block.F90:641-645` 的
    // `get_filename_block` 把 `_<block>` 插在 `.nc` 之前，单点算例是 `w180_s90`。
    // 写成不带后缀的 `..._baseflow.nc` 内核根本不会读（会打 "not found" 走默认值）。
    let path = layout
        .out()
        .join(name)
        .join("restart/ParaOpt")
        .join(format!("{name}_baseflow_{block}.nc"));
    if !path.is_file() {
        return Ok(1.0);
    }
    let file = colm_init::RestartFile::open(&path)?;
    if file.variable_dimensions("scale_baseflow").is_err() {
        return Ok(1.0);
    }
    let values = file.floats("scale_baseflow")?;
    ensure!(
        patch < values.len(),
        "{} carries {} `scale_baseflow` value(s), too few for patch {patch}",
        path.display(),
        values.len()
    );
    Ok(values[patch])
}

/// 窗口终点写成 `sec = 86400` 时，上游写续跑文件用的 `idate` 已经被 `TICKTIME`
/// 进位成次日 0 秒：实测 1 月 31 日 86400 秒的窗口，`colm.x` 写的是
/// `2008-032-00000`，不是 `2008-031-86400`。两边名字不同，Fortran→Rust 切换后
/// 续跑就找不到文件。
fn normalized_day_end(time: CalendarTime) -> CalendarTime {
    if time.seconds < 86_400 {
        return time;
    }
    let leap = time.year % 4 == 0 && (time.year % 100 != 0 || time.year % 400 == 0);
    let days_in_year = if leap { 366 } else { 365 };
    if time.julian_day >= days_in_year {
        CalendarTime {
            year: time.year + 1,
            julian_day: 1,
            seconds: 0,
        }
    } else {
        CalendarTime {
            julian_day: time.julian_day + 1,
            seconds: 0,
            ..time
        }
    }
}

/// `colm_core::RuntimeClock` 把 `sec = 0` 的窗口终点改写成**前一天 86400 秒**
/// （上游 `adj2end` 的表示），逐 step 的 `clock.end_time` 也用这一种表示。
/// 拿它和原始 `config.end`（sec = 0）比较永远不相等：`DEF_simulation_time%end_sec=0`
/// 的算例会跑完全部步却报 "the window produced no step"，1 天窗口的 MT 算例就是这么
/// 暴露的。把 `config.end` 换成时钟的表示后再比较；写文件用的日期仍走
/// `normalized_day_end`（进位的次日 0 秒）。
fn clock_style_end(time: CalendarTime) -> CalendarTime {
    if time.seconds != 0 {
        return time;
    }
    if time.julian_day > 1 {
        CalendarTime {
            julian_day: time.julian_day - 1,
            seconds: 86_400,
            ..time
        }
    } else {
        // 跨年时要用**上一年**的天数：2004-01-01 的 sec=0 终点落在 2003 年第 365 天，
        // 而 2005-01-01 落在闰年 2004 的第 366 天。
        let previous_year = time.year - 1;
        let previous_leap =
            previous_year % 4 == 0 && (previous_year % 100 != 0 || previous_year % 400 == 0);
        CalendarTime {
            year: previous_year,
            julian_day: if previous_leap { 366 } else { 365 },
            seconds: 86_400,
        }
    }
}

/// `%04d-%03d-%05d`：`MOD_Vars_TimeVariables.F90:1109` 的 `cdate`。
fn date_label(time: CalendarTime) -> String {
    format!(
        "{:04}-{:03}-{:05}",
        time.year, time.julian_day, time.seconds
    )
}

fn read_document(path: &Path) -> Result<Document> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("cannot read case namelist {}", path.display()))?;
    parse(&text).with_context(|| format!("cannot parse case namelist {}", path.display()))
}

/// 闸门 3（`DEF_hist_vars`，`MOD_Namelist.F90:2788-2870`）：开关先取声明默认值，`sync_hist_vars` 把同步到
/// 的置成 `DEF_HIST_vars_out_default`，`DEF_HIST_vars_namelist` 文件存在时读它的 `&nl_colm_history` 覆盖，
/// DiagMatrix 再强制打开一批容量量。Fortran 进程在算例目录里跑，相对路径按算例目录解析。
///
/// FIRE 的五个历史量写的是上一次 `vecacc` 的残留（upstream-bugs 第 26 条），残留取决于前面实际
/// 写了哪个量；开关一旦改变写出集合，这条链就变了 —— 这种组合拒绝。
fn install_history_selection(document: &Document, case_directory: &Path, crop: bool) -> Result<()> {
    let out_default = logical_field(document, "DEF_HIST_vars_out_default")?;
    let file = string_field(document, "DEF_HIST_vars_namelist")?;
    let file = case_directory.join(file.trim());
    let overrides = if file.is_file() {
        history_namelist_overrides(&file)?
    } else {
        Vec::new()
    };
    let bgc = logical_field(document, "DEF_USE_BGC")?;
    // `MOD_Namelist.F90`：FERT/灌溉只在 CROP 内核里生效，其余开关读 namelist 本身。
    let runtime = |condition: &str| -> Result<bool> {
        Ok(match condition {
            "DEF_USE_FERT" | "DEF_USE_IRRIGATION" => crop && logical_field(document, condition)?,
            other => logical_field(document, other)?,
        })
    };
    let diag_matrix = bgc && logical_field(document, "DEF_USE_DiagMatrix")?;
    let resolve = |out_default: bool, overrides: &[(String, bool)]| {
        colm_hist::selection::HistorySelection::resolve(&colm_hist::selection::SelectionInput {
            out_default,
            overrides,
            runtime: &runtime,
            // Rust 运行期不支持 HYPERSPECTRAL/DataAssimilation 内核。
            defined: &|_| false,
            diag_matrix,
        })
    };
    let selection = resolve(out_default, &overrides)?;
    colm_runtime::history::install_selection(selection)
}

/// `&nl_colm_history` 里的 `DEF_hist_vars%X = .true./.false.`（只读第一个这样的组，与 `read(nml=)` 一致）。
fn history_namelist_overrides(path: &Path) -> Result<Vec<(String, bool)>> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("cannot read history namelist {}", path.display()))?;
    let document = parse(&text)
        .with_context(|| format!("cannot parse history namelist {}", path.display()))?;
    let mut inside = false;
    let mut seen = false;
    let mut overrides = Vec::new();
    for item in &document.items {
        match item {
            colm_namelist::document::Item::GroupStart(line) => {
                let name = line
                    .trim()
                    .trim_start_matches('&')
                    .trim()
                    .to_ascii_lowercase();
                inside = !seen && name.starts_with("nl_colm_history");
                seen |= inside;
            }
            colm_namelist::document::Item::GroupEnd(_) => inside = false,
            colm_namelist::document::Item::Entry(entry) if inside => {
                let field = entry.path.to_string();
                let member = field
                    .split_once('%')
                    .filter(|(name, _)| name.eq_ignore_ascii_case("DEF_hist_vars"))
                    .map(|(_, member)| member.to_owned())
                    .with_context(|| {
                        format!(
                            "{} sets {field}, which is not a DEF_hist_vars member",
                            path.display()
                        )
                    })?;
                let Value::Bool(value) = entry.value else {
                    bail!("DEF_hist_vars%{member} must be a logical");
                };
                overrides.push((member, value));
            }
            _ => {}
        }
    }
    ensure!(seen, "{} has no &nl_colm_history group", path.display());
    Ok(overrides)
}

/// `mt_any_enabled`：有没有任何 family 的材料运移在跑。
///
/// 上游 7d2fca93 把单一的 `@@DEF_USE_MATERIAL@@` 拆成四个 family 开关，纯配置层的判定
/// 放在 [`colm_namelist::material::any_enabled`]，这里只是个别名，免得每处都写全路径。
fn material_transport_enabled(document: &Document) -> Result<bool> {
    colm_namelist::material::any_enabled(document)
}

/// 取一个逻辑字段：算例里写了就用算例的，否则用 schema 的声明默认值。
fn logical_field(document: &Document, field: &str) -> Result<bool> {
    if let Some(value) = document.get(field) {
        return match value {
            Value::Bool(value) => Ok(*value),
            other => bail!("{field} must be a logical, got {other:?}"),
        };
    }
    match colm_schema::find(field).map(|field| &field.default) {
        Some(colm_schema::Default::Logical(value)) => Ok(*value),
        _ => bail!("{field} is missing from the case namelist and has no logical default"),
    }
}

/// 取一个整数字段：算例里写了就用算例的，否则用 schema 的声明默认值。
fn integer_field(document: &Document, field: &str) -> Result<i64> {
    if let Some(value) = document.get(field) {
        return match value {
            Value::Int(value) => Ok(*value),
            other => bail!("{field} must be an integer, got {other:?}"),
        };
    }
    match colm_schema::find(field).map(|field| &field.default) {
        Some(colm_schema::Default::Integer(value)) => Ok(*value),
        _ => bail!("{field} is missing from the case namelist and has no integer default"),
    }
}

/// 取一个实数字段：算例里写了就用算例的，否则用 schema 的声明默认值。
fn real_field(document: &Document, field: &str) -> Result<f64> {
    if let Some(value) = document.get(field) {
        return value
            .as_f64()
            .with_context(|| format!("{field} must be a real value, got {value:?}"));
    }
    match colm_schema::find(field).map(|field| &field.default) {
        // Fortran 字面量可能带种类后缀（`0.0_r8`）与 `d` 指数。
        Some(colm_schema::Default::Real(text)) => text
            .split('_')
            .next()
            .unwrap_or(text)
            .replace(['d', 'D'], "e")
            .parse()
            .with_context(|| format!("{field} has an unreadable default {text}")),
        _ => bail!("{field} is missing from the case namelist and has no real default"),
    }
}

/// 取一个字符字段：算例里写了就用算例的，否则用 schema 的声明默认值。
fn string_field(document: &Document, field: &str) -> Result<String> {
    if let Some(value) = document.get(field) {
        return match value {
            Value::Str(value) => Ok(value.clone()),
            other => bail!("{field} must be a character value, got {other:?}"),
        };
    }
    match colm_schema::find(field).map(|field| &field.default) {
        Some(colm_schema::Default::Str(value)) => Ok((*value).to_owned()),
        _ => bail!("{field} is missing from the case namelist and has no character default"),
    }
}

struct Arguments {
    case_directory: PathBuf,
    /// 只跑这一个 patch；缺省跑全部（多作物单点）。
    patch: Option<usize>,
    land_cover: LandCoverScheme,
    outputs: OutputSpec,
    /// 只做能力检查就退出，不读重启、不推进。
    preflight: bool,
    /// 显式允许跑"本仓库没实现的那些分支"。默认关。
    allow_unported_branches: bool,
    /// 内核带 `CROP` 宏（`DEF_USE_CROP` 是它的只读映射，namelist 里没有）。
    crop: bool,
    /// 内核带 `UNSTRUCTURED` 宏：`DEF_HISTORY_IN_VECTOR` 只在它下生效（`MOD_Hist.F90:71-75`）。
    unstructured: bool,
    /// 内核带 `CATCHMENT` 宏（`CatchLateralFlow`，没有 `GridRiverLakeFlow`）。
    catchment: bool,
    /// `--hybrid <hybrid.toml>`：混合模型插槽（docs/design-hybrid.md）。
    hybrid: Option<PathBuf>,
    /// `--cdr <cdr.toml>`：Carbon CDR / ERW 配置（缺省自动探测 `<case-dir>/cdr.toml`）。
    cdr: Option<PathBuf>,
    /// `--hybrid-tap <out.csv>`：只抓取插槽的特征与物理值、不改参数（训练前准备数据）。
    hybrid_tap: Option<PathBuf>,
    /// `--hybrid-dry-run`：加载模型、取特征并推理，打印各插槽的汇总（JSON）后退出，不模拟。
    hybrid_dry_run: bool,
    /// `--hybrid-climate`：在运行时段内累积强迫，写出各 patch 的气候特征（`hybrid_climate/`）后退出。
    hybrid_climate: bool,
    /// `--spmd-check`：多进程启动期自检 —— 建连、比对分片表、读本 rank 的块拓扑，不推进模型。
    /// 用来在真集群上先验证 srun/rendezvous/共享盘，再谈跑模拟。
    spmd_check: bool,
    /// `--rank/--ranks`：显式进程编号；缺省从启动器环境（`SLURM_*` 等）读。
    rank: Option<usize>,
    ranks: Option<usize>,
}

impl Arguments {
    fn parse(arguments: impl Iterator<Item = String>) -> Result<Self> {
        let mut values = arguments.peekable();
        let mut case_directory = None;
        let mut patch = None;
        let mut land_cover = None;
        let mut restart_out = None;
        let mut history_directory = None;
        let mut history_stem = None;
        let mut allow_unported_branches = false;
        let mut case_outputs = false;
        let mut preflight = false;
        let mut crop = false;
        let mut unstructured = false;
        let mut catchment = false;
        let mut hybrid = None;
        let mut cdr = None;
        let mut hybrid_tap = None;
        let mut hybrid_dry_run = false;
        let mut hybrid_climate = false;
        let mut spmd_check = false;
        let mut rank = None;
        let mut ranks = None;
        while let Some(flag) = values.next() {
            let mut value = |name: &str| -> Result<String> {
                values
                    .next()
                    .with_context(|| format!("{name} needs a value"))
            };
            match flag.as_str() {
                "--patch" => {
                    patch = Some(
                        value("--patch")?
                            .parse()
                            .context("--patch must be a nonnegative integer")?,
                    );
                }
                "--land-cover" => {
                    land_cover = Some(match value("--land-cover")?.to_ascii_lowercase().as_str() {
                        "igbp" => LandCoverScheme::Igbp,
                        "usgs" => LandCoverScheme::Usgs,
                        other => bail!("--land-cover must be igbp or usgs, got {other:?}"),
                    });
                }
                "--restart-out" => restart_out = Some(PathBuf::from(value("--restart-out")?)),
                "--history-dir" => {
                    history_directory = Some(PathBuf::from(value("--history-dir")?));
                }
                "--history-stem" => history_stem = Some(value("--history-stem")?),
                "--allow-unported-branches" => allow_unported_branches = true,
                "--case-outputs" => case_outputs = true,
                "--preflight" => preflight = true,
                "--crop" => crop = true,
                "--unstructured" => unstructured = true,
                "--catchment" => catchment = true,
                "--hybrid" => hybrid = Some(PathBuf::from(value("--hybrid")?)),
                "--cdr" => cdr = Some(PathBuf::from(value("--cdr")?)),
                "--hybrid-tap" => hybrid_tap = Some(PathBuf::from(value("--hybrid-tap")?)),
                "--hybrid-dry-run" => hybrid_dry_run = true,
                "--hybrid-climate" => hybrid_climate = true,
                "--spmd-check" => spmd_check = true,
                "--rank" => {
                    rank = Some(
                        value("--rank")?
                            .parse()
                            .context("--rank must be a nonnegative integer")?,
                    );
                }
                "--ranks" => {
                    ranks = Some(
                        value("--ranks")?
                            .parse()
                            .context("--ranks must be a positive integer")?,
                    );
                }
                other if other.starts_with("--") => {
                    bail!("unknown option {other}; the accepted set is documented in this binary's module docs")
                }
                other => {
                    ensure!(
                        case_directory.is_none(),
                        "only one case directory is accepted, got {other:?} after another"
                    );
                    case_directory = Some(PathBuf::from(other));
                }
            }
        }
        let case_directory =
            case_directory.context("a case directory is required as the first argument")?;
        // `colm-kernel` 启动每一段时第一个参数总是 namelist 路径（与 `colm.x` 同一个
        // 调用约定），所以这里也收 `case.nml` 本身，取它所在的目录作算例目录。
        let case_directory = if case_directory.is_file() {
            case_directory
                .parent()
                .map(Path::to_path_buf)
                .context("the case namelist has no parent directory")?
        } else {
            case_directory
        };
        let land_cover = land_cover
            .context("--land-cover is required: the compiled LULC scheme is not in the namelist")?;
        ensure!(
            hybrid_tap.is_none() || hybrid.is_some(),
            "--hybrid-tap needs --hybrid <hybrid.toml> to know which features to record"
        );
        ensure!(
            !hybrid_dry_run || hybrid.is_some(),
            "--hybrid-dry-run needs --hybrid <hybrid.toml>"
        );
        // 一个只在有 `--history-dir` 时才生效的 `--history-stem` 是陷阱：
        // 用户以为改了名字，实际什么都没写。
        if history_directory.is_none() {
            ensure!(
                history_stem.is_none(),
                "--history-stem without --history-dir would be silently ignored"
            );
        }
        ensure!(
            rank.is_some() == ranks.is_some(),
            "--rank and --ranks must be given together"
        );
        if let Some(size) = ranks {
            ensure!(size >= 1, "--ranks must be at least 1");
            if let Some(rank) = rank {
                ensure!(rank < size, "--rank {rank} is outside 0..{size}");
            }
        }
        let outputs = if case_outputs {
            // 两套来源混用时谁说了算不明确，干脆不许。
            ensure!(
                restart_out.is_none() && history_directory.is_none(),
                "--case-outputs derives --restart-out and --history-dir; do not pass them too"
            );
            OutputSpec::CaseOutputs
        } else if preflight || spmd_check {
            // 预检与多进程自检不写任何东西，落点无意义。
            OutputSpec::CaseOutputs
        } else {
            OutputSpec::Explicit {
                restart_out: restart_out.context(
                    "--restart-out is required: the evolved restart has no derivable name \
                     (or pass --case-outputs to use the case directory layout)",
                )?,
                history_directory,
                // 上游 history 文件名的默认前缀是算例名，不是可执行名 —— 但是否写、
                // 写在哪由调用方决定，这里只给一个能认出来的中性名。
                history_stem: history_stem.unwrap_or_else(|| "colm-rs".to_owned()),
            }
        };
        Ok(Self {
            case_directory,
            patch,
            land_cover,
            outputs,
            preflight,
            allow_unported_branches,
            crop,
            unstructured,
            catchment,
            hybrid,
            cdr,
            hybrid_tap,
            hybrid_dry_run,
            hybrid_climate,
            spmd_check,
            rank,
            ranks,
        })
    }
}

/// 本次运行的混合模型指纹（只有加载了模型时才有；抓取模式与纯物理是 `None`）。一个进程只跑
/// 一个算例，在 `run` 里设一次；续跑文件的 `.hybrid` 标记据此写出与检查。
static HYBRID_FINGERPRINT: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();

fn hybrid_fingerprint() -> Option<&'static str> {
    HYBRID_FINGERPRINT
        .get()
        .and_then(|fingerprint| fingerprint.as_deref())
}

/// `--hybrid`/`--hybrid-tap` 的两种用法。
enum HybridMode {
    /// 加载模型，插槽改参数。
    Apply(Box<colm_runtime::hybrid::Hybrid>),
    /// 空跑而配置里有插槽还没有模型：只汇总特征（Study 据此算归一化）。
    Spec(colm_hybrid::HybridConfig),
    /// 只把特征与物理值追加写进 CSV，参数不变（训练前还没有模型也能跑）。
    Tap {
        config: colm_hybrid::HybridConfig,
        out: PathBuf,
        /// 算例目录（`clim_*` 特征从这里读）。
        case_dir: PathBuf,
    },
}

impl HybridMode {
    fn from_arguments(arguments: &Arguments) -> Result<Option<Self>> {
        let Some(path) = &arguments.hybrid else {
            return Ok(None);
        };
        if arguments.hybrid_dry_run && arguments.hybrid_tap.is_none() {
            let spec = colm_hybrid::HybridConfig::load_spec(path)?;
            if spec.slots.iter().any(|slot| slot.model.is_none()) {
                return Ok(Some(Self::Spec(spec)));
            }
        }
        Ok(Some(match &arguments.hybrid_tap {
            Some(out) => Self::Tap {
                config: colm_hybrid::HybridConfig::load_spec(path)?,
                out: out.clone(),
                case_dir: arguments.case_directory.clone(),
            },
            None => Self::Apply(Box::new(
                colm_runtime::hybrid::Hybrid::load(path)?.with_case_dir(&arguments.case_directory),
            )),
        }))
    }
}

/// 各 patch 装配用的物理参数：没有混合设置时都是 `physics`。`pft_ranges` 只在有混合设置时才算
/// （各 patch 在 PFT 常数重启里的 PFT 区间，`pft` 插槽要它）。
fn hybrid_patch_physics(
    hybrid: Option<&HybridMode>,
    constant: &Path,
    patches: &[usize],
    pft_ranges: impl FnOnce() -> Result<Vec<std::ops::Range<usize>>>,
    physics: &colm_runtime::assembly::LandPhysicsParameters,
    document: &Document,
) -> Result<Vec<colm_runtime::assembly::LandPhysicsParameters>> {
    match hybrid {
        None => Ok(vec![physics.clone(); patches.len()]),
        Some(HybridMode::Apply(hybrid)) => {
            hybrid.patch_physics(constant, patches, &pft_ranges()?, physics, document)
        }
        Some(HybridMode::Tap {
            config,
            out,
            case_dir,
        }) => {
            colm_runtime::hybrid::write_tap(
                config,
                constant,
                Some(case_dir),
                patches,
                &pft_ranges()?,
                physics,
                document,
                out,
            )?;
            Ok(vec![physics.clone(); patches.len()])
        }
        Some(HybridMode::Spec(_)) => bail!("a hybrid slot without a model only works in a dry run"),
    }
}

/// 运行时段（不含预热）的逐步时钟：`--hybrid-climate` 按模型步长取强迫，与正式运行看到的一致。
fn climate_clock(
    start: colm_core::CalendarTime,
    end: colm_core::CalendarTime,
    timestep_seconds: f64,
) -> Result<colm_core::RuntimeClock> {
    colm_core::RuntimeClock::new(start, end, start, timestep_seconds, 0)
}

fn climate_period(start: colm_core::CalendarTime, end: colm_core::CalendarTime) -> String {
    format!(
        "{}-{:03}-{:05} to {}-{:03}-{:05}",
        start.year, start.julian_day, start.seconds, end.year, end.julian_day, end.seconds
    )
}

/// 单点的气候特征：站点强迫（与正式运行同一条 `runtime_at_calendar_time`）逐步累积，各 patch 相同。
fn point_hybrid_climate(
    config: &colm_runtime::PointRuntimeConfig,
    constant: &Path,
    patch_count: usize,
    case_dir: &Path,
) -> Result<()> {
    use colm_runtime::hybrid_climate::{ClimateAccumulator, ClimateSample};
    let series = colm_forcing::load_point_forcing_with_options(
        &config.forcing_file,
        config.boundary_layer.as_ref(),
        config.urban_snowfall,
    )?;
    let site_radians = config.site_radians.unwrap_or((
        colm_core::site_radians(config.longitude_degrees),
        colm_core::site_radians(config.latitude_degrees),
    ));
    let mut clock = climate_clock(config.start, config.end, config.timestep_seconds)?;
    let mut climate = ClimateAccumulator::default();
    let mut steps = 0usize;
    while let Some(step) = clock.next_step() {
        let forcing = series.runtime_at_calendar_time(
            step.forcing_time,
            config.greenwich,
            config.longitude_degrees,
            config.latitude_degrees,
            site_radians,
        )?;
        climate.add(ClimateSample {
            month: colm_core::month_day(step.forcing_time)?.0,
            temperature_k: forcing.air_temperature_k,
            specific_humidity: forcing.specific_humidity,
            pressure_pa: forcing.surface_pressure_pa,
            precipitation_kg_m2_s: forcing.convective_precipitation_kg_m2_s
                + forcing.large_scale_precipitation_kg_m2_s,
            shortwave_w_m2: forcing.solar_in_w_m2,
        });
        steps += 1;
    }
    let values = vec![climate.finish()?; patch_count];
    let path = colm_runtime::hybrid_climate::climate_file(case_dir, constant)?;
    colm_runtime::hybrid_climate::write_climate_file(
        &path,
        &values,
        &climate_period(config.start, config.end),
    )?;
    println!(
        "colm-rs: wrote {} ({patch_count} patch(es), {steps} steps)",
        path.display()
    );
    Ok(())
}

/// 空间算例的气候特征：网格强迫逐步读入、按正式运行的面积权重映射到 patch 后累积，按分块写出。
/// 足迹全在缺测格上的 patch（运行时整步跳过）取其余 patch 的平均。
fn spatial_hybrid_climate(
    config: &colm_runtime::spatial::runtime::SpatialRuntimeConfig,
    case_dir: &Path,
    out: &Path,
    year: i64,
    name: &str,
) -> Result<()> {
    use colm_runtime::hybrid_climate::{ClimateAccumulator, ClimateSample};
    use colm_runtime::spatial::{
        forcing::{map_to_patches, GriddedForcing},
        mapping::AreaWeightedMapping,
        topology::SpatialTopology,
    };
    ensure!(
        config.bilinear.is_none(),
        "--hybrid-climate does not support bilinear forcing interpolation yet"
    );
    let topology = SpatialTopology::read(&out.join("landdata"), i32::try_from(year)?)?;
    let grid = GriddedForcing::open_grid(&config.forcing, config.start)?;
    let mut mapping = AreaWeightedMapping::build(
        &grid,
        &topology.pixel,
        &topology.cells,
        &topology.shared_fraction,
    )?;
    let cells = mapping
        .parts
        .iter()
        .flatten()
        .map(|part| (part.ilon, part.ilat))
        .collect::<Vec<_>>();
    let mut forcing = GriddedForcing::new(
        config.forcing.clone(),
        grid,
        cells,
        config.timestep_seconds as i32,
    )?;
    let patch_count = topology.patch_count();
    let active = match forcing.missing_field(config.start)? {
        Some((missing, field, nlon)) => {
            mapping.set_missing_value(|ilon, ilat| field[ilat * nlon + ilon], missing)
        }
        None => vec![true; patch_count],
    };
    let mut climate = vec![ClimateAccumulator::default(); patch_count];
    let mut clock = climate_clock(config.start, config.end, config.timestep_seconds)?;
    let mut steps = 0usize;
    while let Some(step) = clock.next_step() {
        // 气候特征用不到 CO2；给一个常数。
        let cell_forcing = forcing.step(step.forcing_time, 4.0e-4)?;
        let month = colm_core::month_day(step.forcing_time)?.0;
        for ((acc, patch), &on) in climate
            .iter_mut()
            .zip(map_to_patches(&mapping, &forcing, &cell_forcing))
            .zip(&active)
        {
            if on {
                acc.add(ClimateSample {
                    month,
                    temperature_k: patch.t,
                    specific_humidity: patch.q,
                    pressure_pa: patch.psrf,
                    precipitation_kg_m2_s: patch.prc + patch.prl,
                    shortwave_w_m2: patch.solarin,
                });
            }
        }
        steps += 1;
    }
    let finished: Vec<Option<[f64; 5]>> = climate
        .iter()
        .zip(&active)
        .map(|(acc, &on)| on.then(|| acc.finish()).transpose())
        .collect::<Result<_>>()?;
    let live: Vec<&[f64; 5]> = finished.iter().flatten().collect();
    ensure!(
        !live.is_empty(),
        "every patch lies on missing forcing cells"
    );
    let mut fill = [0.0; 5];
    for values in &live {
        for (sum, value) in fill.iter_mut().zip(values.iter()) {
            *sum += value / live.len() as f64;
        }
    }
    let values: Vec<[f64; 5]> = finished.iter().map(|v| v.unwrap_or(fill)).collect();
    let period = climate_period(config.start, config.end);
    for (block, patches) in &topology.blocks {
        let constant = out
            .join("restart/const")
            .join(format!("{name}_restart_const_lc{year:04}_{block}.nc"));
        let path = colm_runtime::hybrid_climate::climate_file(case_dir, &constant)?;
        colm_runtime::hybrid_climate::write_climate_file(&path, &values[patches.clone()], &period)?;
    }
    println!(
        "colm-rs: wrote {} block file(s) under {} ({patch_count} patches, {} on missing forcing, {steps} steps)",
        topology.blocks.len(),
        case_dir.join(colm_runtime::hybrid_climate::CLIMATE_DIR).display(),
        patch_count - live.len()
    );
    Ok(())
}

/// 空间算例的空跑：逐分块按正式运行同样的 patch 与 PFT 区间取特征、推理，合并成一份汇总。
fn spatial_hybrid_summary(
    hybrid: Option<&HybridMode>,
    document: &Document,
    case_dir: &Path,
    out: &Path,
    year: i64,
    name: &str,
    physics: &colm_runtime::assembly::LandPhysicsParameters,
) -> Result<Vec<colm_runtime::hybrid::SlotSummary>> {
    let topology = colm_runtime::spatial::topology::SpatialTopology::read(
        &out.join("landdata"),
        i32::try_from(year)?,
    )?;
    let mut parts = Vec::with_capacity(topology.blocks.len());
    for (block, patches) in &topology.blocks {
        let constant = out
            .join("restart/const")
            .join(format!("{name}_restart_const_lc{year:04}_{block}.nc"));
        ensure!(
            constant.is_file(),
            "{} is missing; run mksrfdata and mkinidata for this case first",
            constant.display()
        );
        let block_patches: Vec<usize> = (0..patches.len()).collect();
        let ranges = if physics.use_pft {
            colm_runtime::pft::spatial_pft_ranges(
                &out.join("landdata"),
                i32::try_from(year)?,
                block,
                physics.land_cover_scheme,
                physics.bgc.is_some_and(|bgc| bgc.crop),
            )?
        } else {
            vec![0..0; block_patches.len()]
        };
        if let Some(HybridMode::Tap { config, out, .. }) = hybrid {
            // 空跑加 tap：逐块追加到同一个 CSV，不汇总。
            colm_runtime::hybrid::write_tap(
                config,
                &constant,
                Some(case_dir),
                &block_patches,
                &ranges,
                physics,
                document,
                out,
            )?;
            continue;
        }
        parts.push(match hybrid {
            Some(HybridMode::Apply(hybrid)) => {
                hybrid.summary(&constant, &block_patches, &ranges, physics, document)?
            }
            Some(HybridMode::Spec(config)) => colm_runtime::hybrid::feature_summary(
                config,
                &constant,
                Some(case_dir),
                &block_patches,
                &ranges,
                physics,
            )?,
            _ => bail!("--hybrid-dry-run needs --hybrid"),
        });
    }
    colm_runtime::hybrid::SlotSummary::merge(&parts)
}

/// 单点各 patch 在 PFT 常数重启里的 PFT 区间（LCT 没有 PFT，都是空区间）。
fn single_point_pft_ranges(
    constant: &Path,
    patches: &[usize],
    physics: &colm_runtime::assembly::LandPhysicsParameters,
) -> Result<Vec<std::ops::Range<usize>>> {
    if !physics.use_pft {
        return Ok(vec![0..0; patches.len()]);
    }
    let pft = colm_init::RestartFile::open(colm_runtime::pft::pft_restart_path(constant)?)?;
    let (patch_count, site_pfts) = colm_runtime::pft::patch_and_pft_counts(&pft)?;
    patches
        .iter()
        .map(|&patch| colm_runtime::pft::patch_pft_range(patch_count, site_pfts, patch))
        .collect()
}

#[cfg(test)]
#[path = "../colm_rs_tests.rs"]
mod colm_rs_tests;
