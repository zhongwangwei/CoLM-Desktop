//! Native common static-restart entry point for a complete single-point surface.
//!
//! `mkinidata-rs case.nml` follows CoLM's case-directory convention.  The explicit
//! form is retained for a caller that needs a nonstandard surface or restart location.

use std::path::{Path, PathBuf};

use anyhow::{bail, ensure, Context, Result};
use colm_case::{is_default, is_spatial_case};
use colm_init::shard::{block_shards, resolve_rank};
use colm_init::spatial_static::{resolve_vic_parameter_file, VicParameterSource};
use colm_init::{
    single_point_cold_start_run_from_namelist_with_subgrid, write_data_assimilation_restart,
    write_gridriver_cold_restart, write_single_point_cold_time_restarts,
    write_single_point_constant_restart, write_single_point_constant_restarts,
    write_single_point_hyperspectral_cold_time_restarts,
    write_single_point_hyperspectral_constant_restarts, write_spatial_lct_cold_time_restart,
    write_spatial_lct_constant_restart, write_spatial_pft_cold_time_restarts,
    write_spatial_pft_constant_restarts, write_spatial_urban_cold_time_restarts,
    write_spatial_urban_constant_restarts, GridRiverColdStartConfig, HydraulicModel, LaiFrequency,
    LandCoverScheme, RestartDate, RestartTuning, SinglePointHyperspectralConfig,
    SinglePointStaticConfig, SinglePointSubgrid, SnicarInitialization, SpatialLctStaticConfig,
    SpatialLctTimeConfig, SpatialObservedInitializationPaths, SpatialPftStaticConfig,
    SpatialPftSubgrid, SpatialPftTimeConfig, SpatialUrbanStaticConfig, SpatialUrbanTimeConfig,
    UrbanConfig,
};
use colm_namelist::{parse, Value};
use colm_spmd::RankInfo;
use colm_srfdata::site::SurfaceSubgrid;

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let first = required(&mut args, "case namelist, surface, or spatial-lct")?;
    // 启动器环境里的 rank 信息只对算例 namelist 形式生效：显式 `spatial-lct`/`spatial-pft`
    // 子命令每块都要传 `--block`，多进程下会重复写同一批文件，直接拒绝。
    let launcher = resolve_rank(None, None)?;
    if first.as_os_str() == "spatial-lct" {
        ensure_single_process_subcommand(launcher, "spatial-lct")?;
        run_spatial_lct(args)?;
    } else if first.as_os_str() == "spatial-pft" {
        ensure_single_process_subcommand(launcher, "spatial-pft")?;
        run_spatial_pft(args)?;
    } else if first
        .extension()
        .is_some_and(|extension| extension == "nml")
    {
        run_namelist(first, args, launcher)?;
    } else {
        ensure_single_process_subcommand(launcher, "the explicit single-point form")?;
        run_explicit(first, args)?;
    }
    report_written();
    // Match the marker expected from upstream MKINIDATA.F90 by the stage runner.
    println!("CoLM Initialization Execution Completed");
    Ok(())
}

/// 显式子命令没有按块分片逻辑，多进程只支持算例 namelist 形式。
fn ensure_single_process_subcommand(rank: Option<RankInfo>, what: &str) -> Result<()> {
    if let Some(rank) = rank {
        ensure!(
            rank.size() == 1,
            "{what} does not support multi-process; run `mkinidata-rs <case.nml>` so blocks can be sharded"
        );
    }
    Ok(())
}

/// 写出的重启文件。跑完按目录汇总成一行：空间算例逐块逐个列路径有几十行，看不出这一段做了什么。
static WRITTEN: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

fn wrote(path: impl AsRef<Path>) {
    WRITTEN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(path.as_ref().to_path_buf());
}

fn restart_time_dir(restart_root: &Path, date: RestartDate) -> PathBuf {
    restart_root.join(format!(
        "{:04}-{:03}-{:05}",
        date.year, date.julian_day, date.seconds
    ))
}

fn lock_clean_restart_time_dir_exclusive(dir: &Path) -> Result<std::fs::File> {
    let lock = colm_case::file_lock::lock_checkpoint_dir_exclusive(dir)?;
    colm_case::file_lock::ensure_clean_checkpoint_dir_for_init(dir)?;
    Ok(lock)
}

struct StagedInitDir(Option<PathBuf>);

impl StagedInitDir {
    fn new(final_restart: &Path, rank: RankInfo) -> Result<Self> {
        static STAGE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        std::fs::create_dir_all(final_restart)
            .with_context(|| format!("cannot create {}", final_restart.display()))?;
        let nanos = std::time::SystemTime::UNIX_EPOCH
            .elapsed()
            .map_or(0_u128, |d| d.as_nanos());
        let seq = STAGE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let root = final_restart.join(format!(
            ".mkinidata-stage-r{}-{}-{nanos:016x}-{seq}",
            rank.rank(),
            std::process::id(),
        ));
        std::fs::create_dir_all(&root)
            .with_context(|| format!("cannot create init staging {}", root.display()))?;
        Ok(Self(Some(root)))
    }

    fn path(&self) -> &Path {
        self.0.as_deref().expect("init stage still active")
    }
}

impl Drop for StagedInitDir {
    fn drop(&mut self) {
        if let Some(root) = self.0.take() {
            let _ = std::fs::remove_dir_all(&root);
        }
    }
}

fn collect_staged_init_files(dir: &Path) -> Result<Vec<(PathBuf, std::ffi::OsString)>> {
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir)
        .with_context(|| format!("cannot read init staging directory {}", dir.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        if path.is_file() {
            let name = entry.file_name();
            let name_str = name
                .to_str()
                .context("staged init filename is not valid UTF-8")?;
            colm_case::file_lock::validate_checkpoint_output_name("init_restart_file", name_str)?;
            files.push((path, name));
        }
    }
    Ok(files)
}

fn check_safe_init_target(dst: &Path) -> Result<()> {
    if let Ok(meta) = std::fs::symlink_metadata(dst) {
        ensure!(
            !meta.file_type().is_symlink() && !meta.is_dir(),
            "refusing to overwrite unsafe init target {}",
            dst.display()
        );
    }
    Ok(())
}

fn rename_staged_files_into(
    files: &[(PathBuf, std::ffi::OsString)],
    dest_dir: &Path,
) -> Result<()> {
    for (src, name) in files {
        let dst = dest_dir.join(name);
        check_safe_init_target(&dst)?;
        std::fs::rename(src, &dst)
            .with_context(|| format!("cannot publish {} -> {}", src.display(), dst.display()))?;
    }
    Ok(())
}

fn publish_staged_file(src: &Path, dst: &Path) -> Result<()> {
    if let Some(parent) = dst.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("cannot create {}", parent.display()))?;
    }
    check_safe_init_target(dst)?;
    match std::fs::rename(src, dst) {
        Ok(()) => Ok(()),
        #[cfg(unix)]
        Err(rename_err) if matches!(rename_err.raw_os_error(), Some(18)) => {
            copy_and_replace_staged_file(src, dst)
        }
        #[cfg(windows)]
        Err(rename_err) if matches!(rename_err.raw_os_error(), Some(17)) => {
            copy_and_replace_staged_file(src, dst)
        }
        Err(rename_err) => Err(rename_err)
            .with_context(|| format!("cannot publish {} -> {}", src.display(), dst.display())),
    }
}

fn copy_and_replace_staged_file(src: &Path, dst: &Path) -> Result<()> {
    let tmp = dst.with_extension(format!("nc.tmp-{}", std::process::id()));
    std::fs::copy(src, &tmp)
        .with_context(|| format!("cannot copy {} -> {}", src.display(), tmp.display()))?;
    if let Err(err) = std::fs::rename(&tmp, dst) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err)
            .with_context(|| format!("cannot publish {} -> {}", src.display(), dst.display()));
    }
    let _ = std::fs::remove_file(src);
    Ok(())
}

fn publish_staged_init_restart_dir(
    stage_root: &Path,
    final_restart: &Path,
    date: RestartDate,
    staged_regional: Option<(&Path, &Path)>,
) -> Result<()> {
    let time_label = format!(
        "{:04}-{:03}-{:05}",
        date.year, date.julian_day, date.seconds
    );
    let const_files = collect_staged_init_files(&stage_root.join("const"))?;
    let time_files = collect_staged_init_files(&stage_root.join(&time_label))?;
    let final_const = final_restart.join("const");
    let final_time = restart_time_dir(final_restart, date);
    let _lock = lock_clean_restart_time_dir_exclusive(&final_time)?;
    for (_, name) in &const_files {
        check_safe_init_target(&final_const.join(name))?;
    }
    for (_, name) in &time_files {
        check_safe_init_target(&final_time.join(name))?;
    }
    if let Some((_, dst_regional)) = staged_regional {
        check_safe_init_target(dst_regional)?;
    }
    if !const_files.is_empty() {
        std::fs::create_dir_all(&final_const)
            .with_context(|| format!("cannot create {}", final_const.display()))?;
        rename_staged_files_into(&const_files, &final_const)?;
    }
    rename_staged_files_into(&time_files, &final_time)?;
    if let Some((src_regional, dst_regional)) = staged_regional {
        publish_staged_file(src_regional, dst_regional)?;
    }
    Ok(())
}

fn remap_written_paths(stage_root: &Path, final_restart: &Path) {
    let mut written = WRITTEN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for path in written.iter_mut() {
        if let Ok(rel) = path.strip_prefix(stage_root) {
            *path = final_restart.join(rel);
        }
    }
}

/// `wrote 20 file(s) under <restart>: const (12), 2003-032-00000 (8)`
fn report_written() {
    let files: std::collections::BTreeSet<PathBuf> = std::mem::take(
        &mut *WRITTEN
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    )
    .into_iter()
    .collect();
    if files.is_empty() {
        return;
    }
    let mut by_dir: std::collections::BTreeMap<PathBuf, usize> = std::collections::BTreeMap::new();
    for file in &files {
        *by_dir
            .entry(file.parent().map(Path::to_path_buf).unwrap_or_default())
            .or_default() += 1;
    }
    // 各目录的公共上级。
    let mut root = by_dir.keys().next().cloned().unwrap_or_default();
    for dir in by_dir.keys() {
        while !dir.starts_with(&root) {
            if !root.pop() {
                break;
            }
        }
    }
    let parts: Vec<String> = by_dir
        .iter()
        .map(|(dir, count)| {
            let name = dir.strip_prefix(&root).unwrap_or(dir).display().to_string();
            format!(
                "{} ({count})",
                if name.is_empty() { ".".into() } else { name }
            )
        })
        .collect();
    println!(
        "wrote {} file(s) under {}: {}",
        files.len(),
        root.display(),
        parts.join(", ")
    );
}

fn run_namelist(
    namelist: PathBuf,
    mut args: impl Iterator<Item = String>,
    launcher: Option<RankInfo>,
) -> Result<()> {
    let mut land_cover = None;
    let mut rank = None;
    let mut ranks = None;
    let mut block = None;
    let mut grid_river = false;
    let mut catch_lateral = false;
    let mut data_assimilation = false;
    let mut crop = false;
    let mut subgrid = None;
    let mut restart_dir = None;
    let mut high_resolution = HighResolutionOptions::default();
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--rank" => {
                rank = Some(
                    args.next()
                        .context("--rank needs a zero-based process index")?
                        .parse()
                        .context("--rank must be a non-negative integer")?,
                );
            }
            "--ranks" => {
                ranks = Some(
                    args.next()
                        .context("--ranks needs the process count")?
                        .parse()
                        .context("--ranks must be a positive integer")?,
                );
            }
            "--land-cover" => {
                land_cover = Some(parse_land_cover(
                    &args.next().context("--land-cover needs igbp or usgs")?,
                )?);
            }
            "--block" => block = Some(args.next().context("--block needs a CoLM block label")?),
            // 空间冷启动写到别处（`colm-rs` 预热回卷时的 LULCC 冷启动用，不能盖掉 `restart/` 里的初值）。
            "--restart-dir" => {
                restart_dir = Some(PathBuf::from(
                    args.next().context("--restart-dir needs a directory")?,
                ));
            }
            "--grid-river" => grid_river = true,
            "--catch-lateral" => catch_lateral = true,
            "--data-assimilation" => data_assimilation = true,
            // `CROP` 内核宏（`DEF_USE_CROP` 的来源）；单点从地表文件的作物份额自行判断，用不到它。
            "--crop" => crop = true,
            "--subgrid" => {
                subgrid = Some(parse_subgrid(
                    &args.next().context("--subgrid needs lct, pft, or pc")?,
                )?)
            }
            "--hyperspectral" => high_resolution.enabled = true,
            "--highres-leaf-optics" => {
                high_resolution.leaf_optics =
                    Some(required(&mut args, "high-resolution leaf optics")?)
            }
            "--highres-water-optics" => {
                high_resolution.water_optics =
                    Some(required(&mut args, "high-resolution water optics")?)
            }
            "--highres-radiation" => {
                high_resolution.radiation =
                    Some(required(&mut args, "high-resolution radiation table")?)
            }
            "--highres-urban-albedo" => {
                high_resolution.urban_albedo =
                    Some(required(&mut args, "high-resolution urban albedo")?)
            }
            value => bail!("unknown mkinidata-rs option {value}"),
        }
    }
    ensure!(
        high_resolution.enabled
            || (high_resolution.leaf_optics.is_none()
                && high_resolution.water_optics.is_none()
                && high_resolution.radiation.is_none()
                && high_resolution.urban_albedo.is_none()),
        "--highres-leaf-optics, --highres-water-optics, --highres-radiation, and --highres-urban-albedo require --hyperspectral"
    );
    // 显式参数优先；都没给时用启动器环境（srun/mpiexec 提供），与 Rust 运行时同一套解析。
    let rank = if rank.is_none() && ranks.is_none() {
        launcher
    } else {
        resolve_rank(rank, ranks)?
    };
    let data_assimilation_ensembles = data_assimilation
        .then(|| namelist_data_assimilation_ensembles(&namelist))
        .transpose()?;
    if is_spatial_case(&namelist)? {
        return run_spatial_namelist(SpatialNamelistInvocation {
            namelist: &namelist,
            land_cover,
            block_override: block.as_deref(),
            high_resolution: &high_resolution,
            grid_river,
            catch_lateral,
            data_assimilation_ensembles,
            subgrid_fallback: subgrid,
            crop,
            restart_dir,
            rank,
        });
    }
    ensure!(
        restart_dir.is_none(),
        "--restart-dir applies to spatial cases only"
    );
    ensure!(
        rank.is_none_or(|rank| rank.size() == 1),
        "multi-process mkinidata is for spatial cases only"
    );
    ensure!(
        !grid_river && !catch_lateral,
        "--grid-river and --catch-lateral require a spatial case because routing kernels are not SinglePoint kernels"
    );
    let run = single_point_cold_start_run_from_namelist_with_subgrid(
        &namelist,
        land_cover,
        block.as_deref(),
        subgrid.map(single_point_subgrid),
    )?;
    let urban_albedo = if high_resolution.enabled {
        Some(high_resolution.urban_albedo.as_deref().context(
            "HYPERSPECTRAL cold start needs --highres-urban-albedo because upstream mkinidata always reads DEF_HighResUrban_albedo",
        )?)
    } else {
        None
    };
    let document = parse(&std::fs::read_to_string(&run.namelist)?)?;
    let _time_dir_lock = run
        .static_run
        .surface
        .is_file()
        .then(|| {
            lock_clean_restart_time_dir_exclusive(&restart_time_dir(
                &run.static_run.restart_dir,
                run.date,
            ))
        })
        .transpose()?;
    let files = if high_resolution.enabled {
        write_single_point_hyperspectral_constant_restarts(&run)?
    } else {
        write_single_point_constant_restarts(&run)?
    };
    let time = if high_resolution.enabled {
        write_single_point_hyperspectral_cold_time_restarts(
            &run,
            SinglePointHyperspectralConfig {
                leaf_optics: high_resolution.leaf_optics.as_deref(),
                water_optics: high_resolution.water_optics.as_deref(),
                radiation: high_resolution.radiation.as_deref(),
                urban_albedo: urban_albedo.expect("validated when hyperspectral is enabled"),
            },
        )?
    } else {
        write_single_point_cold_time_restarts(&run)?
    };
    let da = data_assimilation_ensembles
        .map(|members| {
            write_data_assimilation_restart(
                &time.common.block,
                members,
                run.static_run.compression_level,
            )
        })
        .transpose()?;
    wrote(&files.common.constants);
    wrote(&files.common.block);
    if let Some(path) = files.pft {
        wrote(&path);
    }
    if let Some(files) = files.bgc {
        wrote(&files.constants);
        wrote(&files.block);
    }
    if let Some(path) = files.urban {
        wrote(&path);
    }
    // 任一 family 打开（`mt_any_enabled`）：时间重启带空材料事务（mkinidata 不注册材料）。
    if colm_namelist::material::any_enabled(&document)? {
        colm_init::write_empty_land_material_transaction(
            &time.common.block,
            namelist_f64(&document, "DEF_MT_AQUIFER_MIXING_WATER_MM", -1.0)?,
        )?;
    }
    wrote(&time.common.block);
    if let Some(file) = da {
        wrote(&file.path);
    }
    if let Some(path) = time.pft {
        wrote(&path);
    }
    if let Some(file) = time.bgc {
        wrote(&file.block);
    }
    if let Some(path) = time.urban {
        wrote(&path);
    }
    Ok(())
}

#[derive(Debug, Clone, Default)]
struct HighResolutionOptions {
    enabled: bool,
    leaf_optics: Option<PathBuf>,
    water_optics: Option<PathBuf>,
    radiation: Option<PathBuf>,
    urban_albedo: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SpatialSubgrid {
    Lct,
    Urban,
    Pft,
    Pc,
}

#[derive(Debug, Clone)]
struct SpatialUrbanRun {
    geometry: UrbanConfig,
    runtime_dir: Option<PathBuf>,
    lucy_enabled: bool,
}

#[derive(Debug, Clone)]
struct SpatialNamelistRun {
    urban_only: bool,
    compression_level: u8,
    landdata: PathBuf,
    restart: PathBuf,
    case_name: String,
    land_cover_year: i32,
    date: RestartDate,
    lai_year: i32,
    lai_frequency: LaiFrequency,
    hydraulic_model: HydraulicModel,
    subgrid: SpatialSubgrid,
    urban: Option<SpatialUrbanRun>,
    use_bedrock: bool,
    use_topmodel: bool,
    use_soil_texture: bool,
    topmodel_method: i32,
    vic_parameter_file: Option<PathBuf>,
    vic_grid_file: Option<PathBuf>,
    use_simple_terrain: bool,
    use_regular_terrain: bool,
    /// `DEF_Interception_scheme == 8`：常数重启带树冠结构 `ncd/ncw/bcw`。
    canopy_structure: bool,
    greenwich: bool,
    dynamic_lake: bool,
    plant_hydraulics: bool,
    ozone_stress: bool,
    variably_saturated_flow: bool,
    supercool_water: bool,
    vegetation_snow: bool,
    snow_cover_exponent: f64,
    observations: SpatialObservedInitializationPaths,
    tuning: RestartTuning,
    /// LCT（含城市）的 `DEF_LC_X(lc)`：先按 24 格读，地类方案定了再查是否越界。
    land_classes: colm_core::LandClassOverrideTable,
    snicar: Option<SnicarInitialization>,
    /// 任一 family 打开（`mt_any_enabled`）：`Some(DEF_MT_AQUIFER_MIXING_WATER_MM)`，时间重启带空材料事务。
    material_mixing_water_mm: Option<f64>,
}

/// 空间冷启动的调用开关。参数已到 clippy 的 7 个上限，聚成一个结构体而不是
/// 加 `#[allow(clippy::too_many_arguments)]` —— 后面再加空间开关时不必再动签名。
struct SpatialNamelistInvocation<'a> {
    namelist: &'a Path,
    land_cover: Option<LandCoverScheme>,
    block_override: Option<&'a str>,
    high_resolution: &'a HighResolutionOptions,
    grid_river: bool,
    catch_lateral: bool,
    data_assimilation_ensembles: Option<usize>,
    /// 旧 namelist 没写 `DEF_USE_LCT/PFT/PC` 时用的内核 subgrid。
    subgrid_fallback: Option<SurfaceSubgrid>,
    /// `CROP` 内核宏。
    crop: bool,
    /// `--restart-dir`：替换 `<DEF_dir_output>/<case>/restart`。
    restart_dir: Option<PathBuf>,
    /// 多进程启动器给的 rank/size；`None`/size=1 时完全走原来的单进程路径。
    rank: Option<RankInfo>,
}

fn run_spatial_namelist(invocation: SpatialNamelistInvocation<'_>) -> Result<()> {
    let SpatialNamelistInvocation {
        namelist,
        land_cover,
        block_override,
        high_resolution,
        grid_river,
        catch_lateral,
        data_assimilation_ensembles,
        subgrid_fallback,
        crop,
        restart_dir,
        rank,
    } = invocation;
    let mut run = spatial_namelist_run_with_subgrid(namelist, subgrid_fallback)?;
    if let Some(restart_dir) = restart_dir {
        run.restart = restart_dir;
    }
    ensure!(
        !high_resolution.enabled || matches!(run.subgrid, SpatialSubgrid::Pft | SpatialSubgrid::Pc),
        "--hyperspectral is currently supported only by spatial PFT/PC cold starts"
    );
    if catch_lateral {
        run.use_soil_texture = true;
        run.variably_saturated_flow = true;
        run.dynamic_lake = true;
    }
    // 块清单与分片只算一次：三种 subgrid 都按同一套“连续块区间”分工，保证 1 vs N
    // rank 写出的块文件逐字节相同（块内内容与谁写无关）。
    let blocks = spatial_blocks(&run, block_override)?;
    let blocks = match rank {
        Some(rank) => {
            ensure!(
                block_override.is_none(),
                "--block selects one block for a manual invocation and cannot be combined with multi-process sharding"
            );
            let shard = block_shards(&blocks, rank)?;
            println!(
                "mkinidata rank {}/{}: {} of {} block(s)",
                rank.rank(),
                rank.size(),
                shard.len(),
                blocks.len()
            );
            shard
        }
        None => blocks,
    };
    let is_root = rank.is_none_or(|rank| rank.is_root());
    let land_cover = match run.subgrid {
        SpatialSubgrid::Lct => {
            let lc = land_cover.context(
                "spatial LCT case needs --land-cover igbp or usgs because a landpatch block stores only its selected class table",
            )?;
            ensure_land_classes_fit(&run, lc)?;
            Some(lc)
        }
        SpatialSubgrid::Urban => {
            let lc = land_cover.unwrap_or(LandCoverScheme::Igbp);
            ensure!(
                lc == LandCoverScheme::Igbp,
                "spatial urban cold starts always use the IGBP parent land-cover table"
            );
            ensure_land_classes_fit(&run, lc)?;
            Some(lc)
        }
        SpatialSubgrid::Pft | SpatialSubgrid::Pc => land_cover,
    };
    ensure!(
        !(catch_lateral && rank.is_some_and(|r| r.size() > 1)),
        "--catch-lateral does not support multi-process sharding; run single-process"
    );

    let write_outputs = |target_run: &SpatialNamelistRun,
                         regional_stage_root: Option<&Path>|
     -> Result<Option<StagedRegionalNetwork>> {
        match target_run.subgrid {
            SpatialSubgrid::Lct => {
                let lc = land_cover.expect("validated above for spatial LCT");
                for block in &blocks {
                    write_spatial_lct_namelist_block(
                        target_run,
                        lc,
                        block,
                        data_assimilation_ensembles,
                    )?;
                }
            }
            SpatialSubgrid::Pft | SpatialSubgrid::Pc => {
                for (index, block) in blocks.iter().enumerate() {
                    write_spatial_pft_namelist_block(
                        namelist,
                        target_run,
                        block,
                        high_resolution,
                        data_assimilation_ensembles,
                        crop,
                        is_root && index == 0,
                    )?;
                }
            }
            SpatialSubgrid::Urban => {
                let urban = target_run
                    .urban
                    .as_ref()
                    .expect("urban subgrid has controls");
                for block in &blocks {
                    write_spatial_urban_namelist_block(
                        target_run,
                        urban,
                        block,
                        data_assimilation_ensembles,
                    )?;
                }
            }
        }
        // PFT/PC writes both common and BGC shared constants on the first root block.
        if is_root
            && (blocks.is_empty()
                || !matches!(target_run.subgrid, SpatialSubgrid::Pft | SpatialSubgrid::Pc))
        {
            let path = colm_init::write_shared_constant_restart(
                &target_run.restart,
                &target_run.case_name,
                target_run.land_cover_year,
                target_run.tuning,
            )?;
            wrote(&path);
        }
        let mut staged_regional = None;
        if grid_river && is_root {
            let output =
                write_gridriver_namelist_restart_staged(namelist, target_run, regional_stage_root)?;
            wrote(&output.restart_path);
            staged_regional = output.staged_regional;
        }
        if catch_lateral && is_root {
            let path = write_catch_lateral_namelist_restart(namelist, target_run)?;
            wrote(&path);
        }
        Ok(staged_regional)
    };

    if let Some(rank) = rank.filter(|r| r.size() > 1) {
        let stage = StagedInitDir::new(&run.restart, rank)?;
        let mut staged_run = run.clone();
        staged_run.restart = stage.path().to_path_buf();
        let staged_regional = write_outputs(&staged_run, Some(stage.path()))?;
        publish_staged_init_restart_dir(
            stage.path(),
            &run.restart,
            run.date,
            staged_regional
                .as_ref()
                .map(|r| (r.staged_file.as_path(), r.final_file.as_path())),
        )?;
        if let Some(reg) = staged_regional {
            println!(
                "Regional unit-catchment network: {} unit catchments in {} river systems, written to {}",
                reg.kept,
                reg.systems,
                reg.final_file.display()
            );
        }
        remap_written_paths(stage.path(), &run.restart);
    } else {
        let _time_dir_lock =
            lock_clean_restart_time_dir_exclusive(&restart_time_dir(&run.restart, run.date))?;
        let _ = write_outputs(&run, None)?;
    }
    Ok(())
}

struct StagedRegionalNetwork {
    staged_file: PathBuf,
    final_file: PathBuf,
    kept: usize,
    systems: usize,
}

struct GridRiverInitOutput {
    restart_path: PathBuf,
    staged_regional: Option<StagedRegionalNetwork>,
}

#[cfg(test)]
fn write_gridriver_namelist_restart(namelist: &Path, run: &SpatialNamelistRun) -> Result<PathBuf> {
    Ok(write_gridriver_namelist_restart_staged(namelist, run, None)?.restart_path)
}

fn write_gridriver_namelist_restart_staged(
    namelist: &Path,
    run: &SpatialNamelistRun,
    regional_stage_root: Option<&Path>,
) -> Result<GridRiverInitOutput> {
    let text = std::fs::read_to_string(namelist)
        .with_context(|| format!("cannot read case namelist {}", namelist.display()))?;
    let document = parse(&text)
        .with_context(|| format!("cannot parse case namelist {}", namelist.display()))?;
    let source_catchment = PathBuf::from(required_string(&document, "DEF_UnitCatchment_file")?);
    let reservoir_method = namelist_i32(&document, "DEF_Reservoir_Method", 0)?;
    // 上游 `MOD_Initialize.F90:1744` 对 `DEF_Reservoir_Method > 0` 都写 `volresv`；
    // 冷启动量在 `colm_init::gridriver` 里按方案取 `volresv_normal`（方法 2 = 0.5·ConVol）。
    let reservoir_parameters = if reservoir_method > 0 {
        Some(colm_init::gridriver::reservoir_parameter_file(
            optional_string(&document, "DEF_ReservoirPara_file")?.as_deref(),
            &source_catchment,
        ))
    } else {
        None
    };
    // `DEF_UnitCatchment_regional`：上游在 mksrfdata 里由 landpatch 裁出区域网络
    // （`unitcatchment_regional_build`），之后各处读的都是它（`get_unitcatchment_file`）。
    // Rust 的 mksrfdata 拿不到面积映射，在这里生成（第 547 轮）。
    let regional = namelist_bool(&document, "DEF_UnitCatchment_regional", false)?;
    let (unit_catchment, staged_regional) = if regional {
        // 上游写在 `<DEF_dir_output>/<case>/riverlake/` 下，不是 `landdata/` 下
        // （见 `regional_file` 的注释）。多进程分片时先写私有暂存目录，通过 `LOCK_EX` + 脏检查后再发布。
        let case_dir = run
            .landdata
            .parent()
            .context("landdata has no case directory")?;
        let final_file = colm_init::unitcatchment_regional::regional_file(case_dir);
        let bifurcation = namelist_bool(&document, "DEF_USE_BIFURCATION", false)?;
        let merge_existing = namelist_bool(&document, "DEF_USE_LULCC", false)?;
        if let Some(stage_case_dir) = regional_stage_root {
            let staged_file = colm_init::unitcatchment_regional::regional_file(stage_case_dir);
            if merge_existing && final_file.is_file() {
                if let Some(parent) = staged_file.parent() {
                    std::fs::create_dir_all(parent)
                        .with_context(|| format!("cannot create {}", parent.display()))?;
                }
                std::fs::copy(&final_file, &staged_file).with_context(|| {
                    format!(
                        "cannot stage existing regional network {} -> {}",
                        final_file.display(),
                        staged_file.display()
                    )
                })?;
            }
            let (kept, systems) = colm_init::unitcatchment_regional::build(
                &source_catchment,
                stage_case_dir,
                &run.landdata,
                run.land_cover_year,
                bifurcation,
                merge_existing,
            )?;
            let staged_info = StagedRegionalNetwork {
                staged_file: staged_file.clone(),
                final_file,
                kept,
                systems,
            };
            (staged_file, Some(staged_info))
        } else {
            let (kept, systems) = colm_init::unitcatchment_regional::build(
                &source_catchment,
                case_dir,
                &run.landdata,
                run.land_cover_year,
                bifurcation,
                merge_existing,
            )?;
            println!(
                "Regional unit-catchment network: {kept} unit catchments in {systems} river systems, written to {}",
                final_file.display()
            );
            (final_file, None)
        }
    } else {
        (source_catchment, None)
    };
    let file = write_gridriver_cold_restart(GridRiverColdStartConfig {
        compression_level: run.compression_level,
        unit_catchment: &unit_catchment,
        restart_dir: &run.restart,
        case_name: &run.case_name,
        land_cover_year: run.land_cover_year,
        date: run.date,
        bifurcation: namelist_bool(&document, "DEF_USE_BIFURCATION", false)?,
        levee: namelist_bool(&document, "DEF_USE_LEVEE", false)?,
        reservoir_method,
        reservoir_parameters: reservoir_parameters.as_deref(),
        regional: regional.then_some(unit_catchment.as_path()),
    })?;
    Ok(GridRiverInitOutput {
        restart_path: file.path,
        staged_regional,
    })
}

fn write_catch_lateral_namelist_restart(
    namelist: &Path,
    run: &SpatialNamelistRun,
) -> Result<PathBuf> {
    let text = std::fs::read_to_string(namelist)
        .with_context(|| format!("cannot read case namelist {}", namelist.display()))?;
    let document = parse(&text)
        .with_context(|| format!("cannot parse case namelist {}", namelist.display()))?;
    let catchment_mesh = PathBuf::from(required_string(&document, "DEF_CatchmentMesh_data")?);
    let neighbour_file = PathBuf::from(required_string(&document, "DEF_ElementNeighbour_file")?);
    // `build_basin_network` 总要读 `DEF_dir_runtime/HydroLAKES_Reservoir.nc`。
    let runtime_dir = PathBuf::from(required_string(&document, "DEF_dir_runtime")?);
    let estimated_river_depth = namelist_bool(&document, "DEF_USE_EstimatedRiverDepth", true)?;
    let date = format!(
        "{:04}-{:03}-{:05}",
        run.date.year, run.date.julian_day, run.date.seconds
    );
    colm_init::catch_network::write_catch_cold_restart(
        colm_init::catch_network::CatchColdStartConfig {
            landdata: &run.landdata,
            restart_dir: &run.restart,
            case_name: &run.case_name,
            land_cover_year: run.land_cover_year,
            date: &date,
            catchment_mesh: &catchment_mesh,
            neighbour_file: &neighbour_file,
            runtime_dir: &runtime_dir,
            estimated_river_depth,
            compression_level: run.compression_level,
        },
    )
}

/// IGBP 只有 17 类：写到第 18–24 格的覆盖 Fortran 会悄悄不用，这里报错。
fn ensure_land_classes_fit(run: &SpatialNamelistRun, land_cover: LandCoverScheme) -> Result<()> {
    let classes = colm_core::land_cover_classes(land_cover);
    if let Some(class) = run.land_classes.classes().find(|class| *class > classes) {
        bail!(
            "DEF_LC_*({class}) is outside 1..={classes} for the {land_cover:?} land-cover scheme"
        );
    }
    Ok(())
}

fn write_spatial_urban_namelist_block(
    run: &SpatialNamelistRun,
    urban: &SpatialUrbanRun,
    block: &str,
    data_assimilation_ensembles: Option<usize>,
) -> Result<()> {
    let mut static_config = SpatialLctStaticConfig::new(
        &run.landdata,
        &run.restart,
        &run.case_name,
        run.land_cover_year,
        block,
        LandCoverScheme::Igbp,
        run.hydraulic_model,
    );
    static_config.write_shared_constants = false;
    static_config.compression_level = run.compression_level;
    static_config.urban_only = run.urban_only;
    static_config.tuning = run.tuning;
    static_config.land_classes = &run.land_classes;
    static_config.use_bedrock = run.use_bedrock;
    static_config.use_topmodel = run.use_topmodel;
    static_config.use_soil_texture = run.use_soil_texture;
    static_config.topmodel_method = run.topmodel_method;
    static_config.vic_parameters = spatial_run_vic_source(run);
    static_config.use_simple_terrain = run.use_simple_terrain;
    static_config.use_regular_terrain = run.use_regular_terrain;
    static_config.canopy_structure = run.canopy_structure;
    let files = write_spatial_urban_constant_restarts(SpatialUrbanStaticConfig {
        common: static_config,
        runtime_dir: urban.runtime_dir.as_deref(),
        geometry: urban.geometry,
        lucy_enabled: urban.lucy_enabled,
    })?;
    let mut time = SpatialLctTimeConfig::new(
        &run.landdata,
        &run.restart,
        &run.case_name,
        run.land_cover_year,
        block,
        LandCoverScheme::Igbp,
        run.hydraulic_model,
        run.date,
    );
    time.compression_level = run.compression_level;
    time.tuning = run.tuning;
    time.land_classes = &run.land_classes;
    time.lai_year = run.lai_year;
    time.lai_frequency = run.lai_frequency;
    time.greenwich = run.greenwich;
    time.dynamic_lake = run.dynamic_lake;
    time.plant_hydraulics = run.plant_hydraulics;
    time.ozone_stress = run.ozone_stress;
    time.variably_saturated_flow = run.variably_saturated_flow;
    time.supercool_water = run.supercool_water;
    time.vegetation_snow = run.vegetation_snow;
    time.snow_cover_exponent = run.snow_cover_exponent;
    time.snicar = run.snicar.as_ref();
    time.observations = run.observations.borrow();
    let time = write_spatial_urban_cold_time_restarts(SpatialUrbanTimeConfig {
        common: time,
        geometry: urban.geometry,
        runtime_dir: urban.runtime_dir.as_deref(),
        lucy_enabled: urban.lucy_enabled,
    })?;
    let da = data_assimilation_ensembles
        .map(|members| {
            write_data_assimilation_restart(&time.common.block, members, run.compression_level)
        })
        .transpose()?;
    wrote(&files.common.block);
    if let Some(path) = files.urban {
        wrote(&path);
    }
    if let Some(mixing) = run.material_mixing_water_mm {
        colm_init::write_empty_land_material_transaction(&time.common.block, mixing)?;
    }
    wrote(&time.common.block);
    if let Some(file) = da {
        wrote(&file.path);
    }
    if let Some(path) = time.urban {
        wrote(&path);
    }
    Ok(())
}

fn spatial_blocks(run: &SpatialNamelistRun, block_override: Option<&str>) -> Result<Vec<String>> {
    match block_override {
        Some(block) => {
            ensure!(!block.is_empty(), "CoLM block label must not be empty");
            Ok(vec![block.to_owned()])
        }
        None => discover_blocks(&run.landdata, run.land_cover_year),
    }
}

fn write_spatial_lct_namelist_block(
    run: &SpatialNamelistRun,
    land_cover: LandCoverScheme,
    block: &str,
    data_assimilation_ensembles: Option<usize>,
) -> Result<()> {
    let mut static_config = SpatialLctStaticConfig::new(
        &run.landdata,
        &run.restart,
        &run.case_name,
        run.land_cover_year,
        block,
        land_cover,
        run.hydraulic_model,
    );
    static_config.write_shared_constants = false;
    static_config.compression_level = run.compression_level;
    static_config.urban_only = run.urban_only;
    static_config.tuning = run.tuning;
    static_config.land_classes = &run.land_classes;
    static_config.use_bedrock = run.use_bedrock;
    static_config.use_topmodel = run.use_topmodel;
    static_config.use_soil_texture = run.use_soil_texture;
    static_config.topmodel_method = run.topmodel_method;
    static_config.vic_parameters = spatial_run_vic_source(run);
    static_config.use_simple_terrain = run.use_simple_terrain;
    static_config.use_regular_terrain = run.use_regular_terrain;
    static_config.canopy_structure = run.canopy_structure;
    let files = write_spatial_lct_constant_restart(static_config)?;
    let mut time = SpatialLctTimeConfig::new(
        &run.landdata,
        &run.restart,
        &run.case_name,
        run.land_cover_year,
        block,
        land_cover,
        run.hydraulic_model,
        run.date,
    );
    time.compression_level = run.compression_level;
    time.tuning = run.tuning;
    time.land_classes = &run.land_classes;
    time.lai_year = run.lai_year;
    time.lai_frequency = run.lai_frequency;
    time.greenwich = run.greenwich;
    time.dynamic_lake = run.dynamic_lake;
    time.plant_hydraulics = run.plant_hydraulics;
    time.ozone_stress = run.ozone_stress;
    time.variably_saturated_flow = run.variably_saturated_flow;
    time.supercool_water = run.supercool_water;
    time.vegetation_snow = run.vegetation_snow;
    time.snow_cover_exponent = run.snow_cover_exponent;
    time.snicar = run.snicar.as_ref();
    time.observations = run.observations.borrow();
    let time = write_spatial_lct_cold_time_restart(time)?;
    let da = data_assimilation_ensembles
        .map(|members| write_data_assimilation_restart(&time.block, members, run.compression_level))
        .transpose()?;
    wrote(&files.block);
    if let Some(mixing) = run.material_mixing_water_mm {
        colm_init::write_empty_land_material_transaction(&time.block, mixing)?;
    }
    wrote(&time.block);
    if let Some(file) = da {
        wrote(&file.path);
    }
    Ok(())
}

fn write_spatial_pft_namelist_block(
    namelist: &Path,
    run: &SpatialNamelistRun,
    block: &str,
    high_resolution: &HighResolutionOptions,
    data_assimilation_ensembles: Option<usize>,
    crop: bool,
    write_shared_constants: bool,
) -> Result<()> {
    let mut static_config = SpatialPftStaticConfig::new(
        namelist,
        &run.landdata,
        &run.restart,
        &run.case_name,
        run.land_cover_year,
        block,
    );
    static_config.write_shared_constants = write_shared_constants;
    static_config.crop = crop;
    static_config.subgrid_fallback = Some(match run.subgrid {
        SpatialSubgrid::Pft => SpatialPftSubgrid::Pft,
        SpatialSubgrid::Pc => SpatialPftSubgrid::Pc,
        _ => unreachable!("PFT writer selected only for PFT/PC cases"),
    });
    static_config.force_soil_texture = run.use_soil_texture;
    let files = write_spatial_pft_constant_restarts(
        static_config,
        run.use_bedrock,
        high_resolution.enabled,
    )?;
    let mut time = SpatialPftTimeConfig::new(static_config, run.date);
    time.tuning = run.tuning;
    time.lai_year = run.lai_year;
    time.greenwich = run.greenwich;
    time.dynamic_lake = run.dynamic_lake;
    time.plant_hydraulics = run.plant_hydraulics;
    time.ozone_stress = run.ozone_stress;
    time.variably_saturated_flow = run.variably_saturated_flow;
    time.supercool_water = run.supercool_water;
    time.vegetation_snow = run.vegetation_snow;
    time.snow_cover_exponent = run.snow_cover_exponent;
    time.snicar = run.snicar.as_ref();
    time.use_hyperspectral = high_resolution.enabled;
    time.high_resolution_leaf_optics = high_resolution.leaf_optics.as_deref();
    time.high_resolution_water_optics = high_resolution.water_optics.as_deref();
    time.high_resolution_radiation = high_resolution.radiation.as_deref();
    time.high_resolution_urban_albedo = high_resolution.urban_albedo.as_deref();
    let time = write_spatial_pft_cold_time_restarts(time)?;
    let da = data_assimilation_ensembles
        .map(|members| {
            write_data_assimilation_restart(&time.common.block, members, run.compression_level)
        })
        .transpose()?;
    if write_shared_constants {
        wrote(&files.common.constants);
    }
    wrote(&files.common.block);
    if let Some(path) = files.pft {
        wrote(&path);
    }
    if let Some(files) = files.bgc {
        if write_shared_constants {
            wrote(&files.constants);
        }
        wrote(&files.block);
    }
    if let Some(mixing) = run.material_mixing_water_mm {
        colm_init::write_empty_land_material_transaction(&time.common.block, mixing)?;
    }
    wrote(&time.common.block);
    if let Some(file) = da {
        wrote(&file.path);
    }
    if let Some(path) = time.pft {
        wrote(&path);
    }
    if let Some(files) = time.bgc {
        wrote(&files.block);
    }
    Ok(())
}

/// 只给测试用的便捷包装：生产路径总是显式传 subgrid 回退（namelist 已声明
/// DEF_USE_LCT/PFT/PC 时该值为 None）。
#[cfg(test)]
fn spatial_namelist_run(namelist: &Path) -> Result<SpatialNamelistRun> {
    spatial_namelist_run_with_subgrid(namelist, None)
}

fn spatial_namelist_run_with_subgrid(
    namelist: &Path,
    subgrid_fallback: Option<SurfaceSubgrid>,
) -> Result<SpatialNamelistRun> {
    let text = std::fs::read_to_string(namelist)
        .with_context(|| format!("cannot read case namelist {}", namelist.display()))?;
    let document = parse(&text)
        .with_context(|| format!("cannot parse case namelist {}", namelist.display()))?;
    let snicar = SnicarInitialization::from_document(&document)?;
    let lai_monthly = namelist_bool(&document, "DEF_LAI_MONTHLY", true)?;
    let use_regular_terrain = namelist_bool(&document, "DEF_USE_Forcing_Downscaling", false)?;
    let use_simple_terrain = namelist_bool(&document, "DEF_USE_Forcing_Downscaling_Simple", false)?;
    ensure!(
        !use_regular_terrain || !use_simple_terrain,
        "DEF_USE_Forcing_Downscaling and DEF_USE_Forcing_Downscaling_Simple are mutually exclusive"
    );
    let lulcc = namelist_bool(&document, "DEF_USE_LULCC", false)?;
    let selected = colm_srfdata::site::surface_subgrid_from_document(&document, subgrid_fallback)?;
    let lct = selected == SurfaceSubgrid::Lct;
    // MOD_Namelist forces PFT/PC and LULCC to monthly.  Plain LCT retains
    // the 8-day forcing selected by the case namelist.
    let lai_frequency = if !lai_monthly && lct && !lulcc {
        LaiFrequency::EightDay
    } else {
        LaiFrequency::Monthly
    };
    let urban_enabled = namelist_bool(&document, "DEF_URBAN_RUN", false)?;
    let urban = if urban_enabled {
        ensure!(lct, "spatial urban cold starts require DEF_USE_LCT=.true.");
        ensure!(
            !namelist_bool(&document, "DEF_USE_CROP", false)?,
            "spatial urban cold starts are incompatible with DEF_USE_CROP"
        );
        ensure!(
            matches!(namelist_i32(&document, "DEF_URBAN_type_scheme", 1)?, 1 | 2),
            "DEF_URBAN_type_scheme must be 1 (NCAR) or 2 (LCZ)"
        );
        let lucy_enabled = namelist_bool(&document, "DEF_URBAN_LUCY", true)?;
        Some(SpatialUrbanRun {
            geometry: UrbanConfig {
                water_enabled: namelist_bool(&document, "DEF_URBAN_WATER", true)?,
                trees_enabled: namelist_bool(&document, "DEF_URBAN_TREE", true)?,
                building_energy_model: namelist_bool(&document, "DEF_URBAN_BEM", true)?,
            },
            runtime_dir: lucy_enabled
                .then(|| required_string(&document, "DEF_dir_runtime"))
                .transpose()?
                .map(PathBuf::from),
            lucy_enabled,
        })
    } else {
        None
    };
    let subgrid = if lct {
        ensure!(
            !namelist_bool(&document, "DEF_USE_BGC", false)?,
            "spatial BGC cold starts require DEF_USE_PFT or DEF_USE_PC"
        );
        if urban.is_some() {
            SpatialSubgrid::Urban
        } else {
            SpatialSubgrid::Lct
        }
    } else if selected == SurfaceSubgrid::Pft {
        SpatialSubgrid::Pft
    } else {
        SpatialSubgrid::Pc
    };
    let case_name = required_string(&document, "DEF_CASE_NAME")?;
    let output = PathBuf::from(required_string(&document, "DEF_dir_output")?);
    let simulation_year = namelist_i32(&document, "DEF_simulation_time%start_year", 2000)?;
    let date = restart_date(
        simulation_year,
        namelist_i32(&document, "DEF_simulation_time%start_month", 1)?,
        namelist_i32(&document, "DEF_simulation_time%start_day", 1)?,
        namelist_i32(&document, "DEF_simulation_time%start_sec", 0)?,
    )?;
    let land_cover_year = if lulcc {
        simulation_year
    } else {
        namelist_i32(&document, "DEF_LC_YEAR", 2005)?
    };
    ensure!(land_cover_year >= 0, "DEF_LC_YEAR must be non-negative");
    let lai_start_year = namelist_i32(&document, "DEF_LAI_START_YEAR", 2000)?;
    let lai_end_year = namelist_i32(&document, "DEF_LAI_END_YEAR", 2020)?;
    ensure!(
        lai_start_year <= lai_end_year,
        "DEF_LAI_START_YEAR must not exceed DEF_LAI_END_YEAR"
    );
    // MOD_LAIReadin clamps either selected year, including fixed monthly LAI.
    let lai_year = if lai_frequency == LaiFrequency::EightDay
        || namelist_bool(&document, "DEF_LAI_CHANGE_YEARLY", true)?
    {
        simulation_year
    } else {
        land_cover_year
    }
    .clamp(lai_start_year, lai_end_year);
    let hydraulic_model = if namelist_bool(&document, "DEF_USE_Campbell_SOIL_MODEL", false)? {
        HydraulicModel::Campbell
    } else {
        HydraulicModel::VanGenuchten
    };
    let requested_dynamic_lake = namelist_bool(&document, "DEF_USE_Dynamic_Lake", false)?;
    let runoff_scheme = namelist_i32(&document, "DEF_Runoff_SCHEME", 3)?;
    let configured_catch_lateral = namelist_path_is_set(&document, "DEF_CatchmentMesh_data")?;
    let variably_saturated_flow = namelist_bool(&document, "DEF_USE_VariablySaturatedFlow", true)?
        || hydraulic_model == HydraulicModel::VanGenuchten
        || configured_catch_lateral;
    let dynamic_lake = if configured_catch_lateral {
        true
    } else {
        requested_dynamic_lake && variably_saturated_flow
    };

    Ok(SpatialNamelistRun {
        urban_only: namelist_bool(&document, "DEF_URBAN_ONLY", false)?,
        compression_level: colm_init::restart::restart_compression_level(&document)?,
        landdata: output.join(&case_name).join("landdata"),
        restart: output.join(&case_name).join("restart"),
        case_name,
        land_cover_year,
        date,
        lai_year,
        lai_frequency,
        hydraulic_model,
        subgrid,
        urban,
        use_bedrock: namelist_bool(&document, "DEF_USE_BEDROCK", false)?,
        use_topmodel: runoff_scheme == 0,
        use_soil_texture: runoff_scheme == 3 || configured_catch_lateral,
        topmodel_method: namelist_i32(&document, "DEF_TOPMOD_method", 0)?,
        vic_parameter_file: if runoff_scheme == 1
            && !namelist_bool(&document, "DEF_VIC_OPT", false)?
        {
            Some(resolve_vic_parameter_file(&document, false)?)
        } else {
            None
        },
        vic_grid_file: if runoff_scheme == 1 && namelist_bool(&document, "DEF_VIC_OPT", false)? {
            Some(resolve_vic_parameter_file(&document, true)?)
        } else {
            None
        },
        use_simple_terrain,
        use_regular_terrain,
        canopy_structure: namelist_i32(&document, "DEF_Interception_scheme", 1)? == 8,
        greenwich: namelist_bool(&document, "DEF_simulation_time%greenwich", true)?,
        dynamic_lake,
        // 开城市模型时上游把这两个强制关掉（`MOD_Namelist.F90`）。
        plant_hydraulics: namelist_bool(&document, "DEF_USE_PLANTHYDRAULICS", true)?
            && !urban_enabled,
        ozone_stress: namelist_bool(&document, "DEF_USE_OZONESTRESS", false)? && !urban_enabled,
        variably_saturated_flow,
        supercool_water: namelist_bool(&document, "DEF_USE_SUPERCOOL_WATER", true)?
            && !urban_enabled,
        vegetation_snow: namelist_bool(&document, "DEF_VEG_SNOW", true)?,
        snow_cover_exponent: namelist_f64(&document, "DEF_TUNING_SNOW_COVER_EXPONENT", 1.0)?,
        observations: SpatialObservedInitializationPaths::from_document(&document)?,
        tuning: RestartTuning::from_document(&document)?,
        // PFT/PC 下上游不用这张表（`apply_lc_overrides` 只在 `DEF_USE_LCT` 时生效），也就不去读、不报错。
        land_classes: if lct {
            colm_init::land_class::land_class_overrides(
                &document,
                colm_init::land_class::LC_OVERRIDE_SLOTS,
            )?
            .0
        } else {
            colm_core::LandClassOverrideTable::new()
        },
        snicar,
        material_mixing_water_mm: if colm_namelist::material::any_enabled(&document)? {
            Some(namelist_f64(
                &document,
                "DEF_MT_AQUIFER_MIXING_WATER_MM",
                -1.0,
            )?)
        } else {
            None
        },
    })
}

fn discover_blocks(landdata: &Path, year: i32) -> Result<Vec<String>> {
    let directory = landdata.join("landpatch").join(format!("{year:04}"));
    let entries = std::fs::read_dir(&directory).with_context(|| {
        format!(
            "cannot read spatial landpatch directory {}",
            directory.display()
        )
    })?;
    let mut blocks = Vec::new();
    for entry in entries {
        let entry = entry.with_context(|| format!("cannot enumerate {}", directory.display()))?;
        if !entry
            .file_type()
            .with_context(|| format!("cannot inspect {}", entry.path().display()))?
            .is_file()
        {
            continue;
        }
        let name = entry
            .file_name()
            .into_string()
            .map_err(|name| anyhow::anyhow!("non-UTF-8 filename in {}", name.to_string_lossy()))?;
        if let Some(label) = name
            .strip_prefix("landpatch_")
            .and_then(|name| name.strip_suffix(".nc"))
            .filter(|label| !label.is_empty())
        {
            blocks.push(label.to_owned());
        }
    }
    blocks.sort();
    blocks.dedup();
    ensure!(
        !blocks.is_empty(),
        "no landpatch_<block>.nc files exist in {}",
        directory.display()
    );
    Ok(blocks)
}

fn spatial_run_vic_source(run: &SpatialNamelistRun) -> VicParameterSource<'_> {
    if run.vic_grid_file.is_some() {
        VicParameterSource::GridFile(run.vic_grid_file.as_deref().unwrap())
    } else if run.vic_parameter_file.is_some() {
        VicParameterSource::ScalarFile(run.vic_parameter_file.as_deref().unwrap())
    } else {
        VicParameterSource::None
    }
}

fn namelist_path_is_set(document: &colm_namelist::Document, field: &str) -> Result<bool> {
    match document.get(field) {
        None => Ok(false),
        Some(Value::Str(value)) => {
            let value = value.trim();
            Ok(!value.is_empty()
                && !value.eq_ignore_ascii_case("null")
                && is_default(field, &Value::Str(value.into())) != Some(true))
        }
        Some(_) => bail!("{field} must be a character value"),
    }
}

fn optional_string(document: &colm_namelist::Document, field: &str) -> Result<Option<String>> {
    match document.get(field) {
        Some(Value::Str(value)) => Ok(Some(value.to_owned())),
        None => Ok(None),
        Some(_) => bail!("{field} must be a character value"),
    }
}

fn required_string(document: &colm_namelist::Document, field: &str) -> Result<String> {
    match document.get(field) {
        Some(Value::Str(value)) if !value.trim().is_empty() => Ok(value.to_owned()),
        Some(Value::Str(_)) | None => bail!("case namelist is missing required field {field}"),
        Some(_) => bail!("{field} must be a character value"),
    }
}

fn namelist_bool(document: &colm_namelist::Document, field: &str, default: bool) -> Result<bool> {
    match document.get(field) {
        None => Ok(default),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => bail!("{field} must be a logical value"),
    }
}

fn namelist_i32(document: &colm_namelist::Document, field: &str, default: i32) -> Result<i32> {
    match document.get(field) {
        None => Ok(default),
        Some(Value::Int(value)) => i32::try_from(*value)
            .with_context(|| format!("{field} is outside CoLM's integer range")),
        Some(_) => bail!("{field} must be an integer value"),
    }
}

fn namelist_data_assimilation_ensembles(namelist: &Path) -> Result<usize> {
    let text = std::fs::read_to_string(namelist)
        .with_context(|| format!("cannot read case namelist {}", namelist.display()))?;
    let document = parse(&text)
        .with_context(|| format!("cannot parse case namelist {}", namelist.display()))?;
    let members = namelist_i32(&document, "DEF_DA_ENS_NUM", 20)?;
    ensure!(members > 0, "DEF_DA_ENS_NUM must be positive");
    Ok(members as usize)
}

fn namelist_f64(document: &colm_namelist::Document, field: &str, default: f64) -> Result<f64> {
    match document.get(field) {
        None => Ok(default),
        Some(Value::Real { text }) => {
            let value: f64 = text
                .replace(['d', 'D'], "e")
                .parse()
                .with_context(|| format!("{field} must be a finite real value"))?;
            ensure!(value.is_finite(), "{field} must be a finite real value");
            Ok(value)
        }
        Some(Value::Int(value)) => Ok(*value as f64),
        Some(_) => bail!("{field} must be a real value"),
    }
}

fn restart_date(year: i32, month: i32, day: i32, seconds: i32) -> Result<RestartDate> {
    ensure!((1..=12).contains(&month), "start month must be in 1..=12");
    ensure!(
        (0..=86_400).contains(&seconds),
        "DEF_simulation_time%start_sec must be in 0..=86400"
    );
    let lengths = colm_init::month_lengths(year);
    let days = lengths[(month - 1) as usize];
    ensure!(
        (1..=days).contains(&day),
        "start day is outside its calendar month"
    );
    let mut date = RestartDate {
        year,
        julian_day: (lengths[..(month - 1) as usize].iter().sum::<i32>() + day) as u16,
        seconds: seconds as u32,
    };
    if date.seconds == 86_400 {
        date.seconds = 0;
        date.julian_day += 1;
        let maximum = if colm_init::is_leap_year(date.year) {
            366
        } else {
            365
        };
        if i32::from(date.julian_day) > maximum {
            date.year += 1;
            date.julian_day = 1;
        }
    }
    Ok(date)
}

fn run_explicit(surface: PathBuf, mut args: impl Iterator<Item = String>) -> Result<()> {
    let restart = required(&mut args, "restart directory")?;
    let case_name = args.next().context(USAGE)?;
    let land_cover_year = args
        .next()
        .context("missing land-cover year")?
        .parse()
        .context("land-cover year must be an integer")?;
    let block = args.next().context("missing CoLM block label")?;
    let land_cover = parse_land_cover(&args.next().context("missing land-cover scheme")?)?;
    let hydraulic_model = parse_hydraulic_model(args.next().as_deref())?;
    let mut compression_level = 1;
    let mut urban_only = false;
    let mut topmodel = false;
    let mut topmodel_method = 0;
    let mut vic_scalar_path = None;
    let mut vic_grid_path = None;
    while let Some(value) = args.next() {
        match value.as_str() {
            "--rest-compress-level" => compression_level = parse_restart_compression(args.next())?,
            "--urban-only" => urban_only = true,
            "--topmodel" => topmodel = true,
            "--topmodel-method" => {
                topmodel = true;
                topmodel_method = args
                    .next()
                    .context("--topmodel-method needs 0 for single-point")?
                    .parse()
                    .context("--topmodel-method must be an integer")?;
            }
            "--vic-params" => {
                vic_scalar_path = Some(PathBuf::from(
                    args.next().context("--vic-params needs a text file")?,
                ))
            }
            "--vic-grid" => {
                vic_grid_path = Some(PathBuf::from(
                    args.next().context("--vic-grid needs a NetCDF file")?,
                ))
            }
            _ => bail!("unexpected argument {value}"),
        }
    }
    ensure!(
        vic_scalar_path.is_none() || vic_grid_path.is_none(),
        "--vic-params and --vic-grid are mutually exclusive"
    );
    let mut config = SinglePointStaticConfig::new(
        &case_name,
        land_cover_year,
        &block,
        land_cover,
        hydraulic_model,
    );
    config.compression_level = compression_level;
    config.urban_only = urban_only;
    config.use_topmodel = topmodel;
    config.use_soil_texture = !topmodel && vic_scalar_path.is_none() && vic_grid_path.is_none();
    config.topmodel_method = topmodel_method;
    config.vic_parameters = vic_grid_path
        .as_deref()
        .map(VicParameterSource::GridFile)
        .or_else(|| {
            vic_scalar_path
                .as_deref()
                .map(VicParameterSource::ScalarFile)
        })
        .unwrap_or(VicParameterSource::None);

    let files = write_single_point_constant_restart(surface, restart, config)?;
    wrote(&files.constants);
    wrote(&files.block);
    Ok(())
}

fn run_spatial_lct(mut args: impl Iterator<Item = String>) -> Result<()> {
    let landdata = required(&mut args, "landdata directory")?;
    let restart = required(&mut args, "restart directory")?;
    let case_name = args.next().context("missing case name")?;
    let land_cover_year = args
        .next()
        .context("missing land-cover year")?
        .parse()
        .context("land-cover year must be an integer")?;
    let block = args.next().context("missing CoLM block label")?;
    let land_cover = parse_land_cover(&args.next().context("missing land-cover scheme")?)?;
    let hydraulic_model = parse_hydraulic_model(args.next().as_deref())?;
    let mut config = SpatialLctStaticConfig::new(
        &landdata,
        &restart,
        &case_name,
        land_cover_year,
        &block,
        land_cover,
        hydraulic_model,
    );
    let mut cold_time = None;
    let mut lai_year = land_cover_year;
    let mut eight_day_lai = false;
    let mut greenwich = false;
    let mut dynamic_lake = false;
    let mut plant_hydraulics = true;
    let mut ozone_stress = false;
    let mut variably_saturated_flow = false;
    let mut vegetation_snow = true;
    let mut vic_scalar_path = None;
    let mut vic_grid_path = None;
    while let Some(value) = args.next() {
        match value.as_str() {
            "--rest-compress-level" => {
                config.compression_level = parse_restart_compression(args.next())?
            }
            "--urban-only" => config.urban_only = true,
            "--bedrock" => config.use_bedrock = true,
            "--hyperspectral" => config.use_hyperspectral = true,
            "--topmodel" => config.use_topmodel = true,
            "--topmodel-method" => {
                config.use_topmodel = true;
                config.topmodel_method = args
                    .next()
                    .context("--topmodel-method needs 0, 1, or 2")?
                    .parse()
                    .context("--topmodel-method must be an integer")?;
            }
            "--vic-params" => {
                vic_scalar_path = Some(PathBuf::from(
                    args.next().context("--vic-params needs a text file")?,
                ));
            }
            "--vic-grid" => {
                vic_grid_path = Some(PathBuf::from(
                    args.next().context("--vic-grid needs a NetCDF file")?,
                ));
            }
            "--simple-terrain" => config.use_simple_terrain = true,
            "--regular-terrain" => config.use_regular_terrain = true,
            "--canopy-structure" => config.canopy_structure = true,
            "--cold-time" => {
                cold_time = Some(parse_restart_date(
                    &args.next().context("--cold-time needs YYYY-JJJ-SSSSS")?,
                )?)
            }
            "--lai-year" => {
                lai_year = args
                    .next()
                    .context("--lai-year needs a year")?
                    .parse()
                    .context("--lai-year must be an integer")?
            }
            "--lai-8day" => eight_day_lai = true,
            "--greenwich" => greenwich = true,
            "--dynamic-lake" => dynamic_lake = true,
            "--no-plant-hydraulics" => plant_hydraulics = false,
            "--ozone-stress" => ozone_stress = true,
            "--variably-saturated-flow" => variably_saturated_flow = true,
            "--no-vegetation-snow" => vegetation_snow = false,
            _ => bail!("unexpected argument {value}"),
        }
    }
    ensure!(
        vic_scalar_path.is_none() || vic_grid_path.is_none(),
        "--vic-params and --vic-grid are mutually exclusive"
    );
    if config.use_topmodel || vic_scalar_path.is_some() || vic_grid_path.is_some() {
        config.use_soil_texture = false;
    }
    config.vic_parameters = vic_grid_path
        .as_deref()
        .map(VicParameterSource::GridFile)
        .or_else(|| {
            vic_scalar_path
                .as_deref()
                .map(VicParameterSource::ScalarFile)
        })
        .unwrap_or(VicParameterSource::None);
    if config.use_hyperspectral && cold_time.is_some() {
        bail!(
            "spatial-lct hyperspectral cold time is unavailable: upstream has no supported LCT class-to-spectral-optics mapping; Rust refuses to write an unverified restart"
        );
    }
    let _time_dir_lock = cold_time
        .filter(|_| landdata.is_dir())
        .map(|date| lock_clean_restart_time_dir_exclusive(&restart_time_dir(&restart, date)))
        .transpose()?;
    let files = write_spatial_lct_constant_restart(config)?;
    wrote(&files.constants);
    wrote(&files.block);
    if let Some(date) = cold_time {
        let mut time = SpatialLctTimeConfig::new(
            &landdata,
            &restart,
            &case_name,
            land_cover_year,
            &block,
            land_cover,
            hydraulic_model,
            date,
        );
        time.compression_level = config.compression_level;
        time.lai_year = lai_year;
        time.lai_frequency = if eight_day_lai {
            LaiFrequency::EightDay
        } else {
            LaiFrequency::Monthly
        };
        time.greenwich = greenwich;
        time.dynamic_lake = dynamic_lake;
        time.plant_hydraulics = plant_hydraulics;
        time.ozone_stress = ozone_stress;
        time.variably_saturated_flow = variably_saturated_flow;
        time.vegetation_snow = vegetation_snow;
        let file = write_spatial_lct_cold_time_restart(time)?;
        wrote(&file.block);
    }
    Ok(())
}

fn run_spatial_pft(mut args: impl Iterator<Item = String>) -> Result<()> {
    let namelist = required(&mut args, "case namelist")?;
    let landdata = required(&mut args, "landdata directory")?;
    let restart = required(&mut args, "restart directory")?;
    let case_name = args.next().context("missing case name")?;
    let land_cover_year = args
        .next()
        .context("missing land-cover year")?
        .parse()
        .context("land-cover year must be an integer")?;
    let block = args.next().context("missing CoLM block label")?;
    let mut use_bedrock = false;
    let mut use_hyperspectral = false;
    let mut cold_time = None;
    let mut lai_year = land_cover_year;
    let mut greenwich = false;
    let mut dynamic_lake = false;
    let mut plant_hydraulics = true;
    let mut ozone_stress = false;
    let mut variably_saturated_flow = false;
    let mut vegetation_snow = true;
    let mut high_resolution_leaf_optics = None;
    let mut high_resolution_water_optics = None;
    let mut high_resolution_radiation = None;
    let mut high_resolution_urban_albedo = None;
    while let Some(value) = args.next() {
        match value.as_str() {
            "--bedrock" => use_bedrock = true,
            "--hyperspectral" => use_hyperspectral = true,
            "--cold-time" => {
                cold_time = Some(parse_restart_date(
                    &args.next().context("--cold-time needs YYYY-JJJ-SSSSS")?,
                )?)
            }
            "--lai-year" => {
                lai_year = args
                    .next()
                    .context("--lai-year needs a year")?
                    .parse()
                    .context("--lai-year must be an integer")?
            }
            "--greenwich" => greenwich = true,
            "--dynamic-lake" => dynamic_lake = true,
            "--no-plant-hydraulics" => plant_hydraulics = false,
            "--ozone-stress" => ozone_stress = true,
            "--variably-saturated-flow" => variably_saturated_flow = true,
            "--no-vegetation-snow" => vegetation_snow = false,
            "--highres-leaf-optics" => {
                high_resolution_leaf_optics =
                    Some(required(&mut args, "high-resolution leaf optics")?)
            }
            "--highres-water-optics" => {
                high_resolution_water_optics =
                    Some(required(&mut args, "high-resolution water optics")?)
            }
            "--highres-radiation" => {
                high_resolution_radiation =
                    Some(required(&mut args, "high-resolution radiation table")?)
            }
            "--highres-urban-albedo" => {
                high_resolution_urban_albedo =
                    Some(required(&mut args, "high-resolution urban albedo")?)
            }
            _ => bail!("unexpected argument {value}"),
        }
    }
    ensure!(
        use_hyperspectral
            || (high_resolution_leaf_optics.is_none()
                && high_resolution_water_optics.is_none()
                && high_resolution_radiation.is_none()
                && high_resolution_urban_albedo.is_none()),
        "--highres-leaf-optics, --highres-water-optics, --highres-radiation, and --highres-urban-albedo require --hyperspectral"
    );
    let document = parse(&std::fs::read_to_string(&namelist)?)?;
    let snicar = cold_time
        .is_some()
        .then(|| SnicarInitialization::from_document(&document))
        .transpose()?
        .flatten();
    let _time_dir_lock = cold_time
        .filter(|_| landdata.is_dir())
        .map(|date| lock_clean_restart_time_dir_exclusive(&restart_time_dir(&restart, date)))
        .transpose()?;
    let static_config = SpatialPftStaticConfig::new(
        &namelist,
        &landdata,
        &restart,
        &case_name,
        land_cover_year,
        &block,
    );
    let files = write_spatial_pft_constant_restarts(static_config, use_bedrock, use_hyperspectral)?;
    wrote(&files.common.constants);
    wrote(&files.common.block);
    if let Some(path) = files.pft {
        wrote(&path);
    }
    if let Some(bgc) = files.bgc {
        wrote(&bgc.constants);
        wrote(&bgc.block);
    }
    if let Some(date) = cold_time {
        let mut time = SpatialPftTimeConfig::new(static_config, date);
        time.snicar = snicar.as_ref();
        time.tuning = RestartTuning::from_document(&document)?;
        time.lai_year = lai_year;
        time.greenwich = greenwich;
        time.dynamic_lake = dynamic_lake;
        time.plant_hydraulics = plant_hydraulics;
        time.ozone_stress = ozone_stress;
        time.variably_saturated_flow = variably_saturated_flow;
        time.vegetation_snow = vegetation_snow;
        time.use_hyperspectral = use_hyperspectral;
        time.high_resolution_leaf_optics = high_resolution_leaf_optics.as_deref();
        time.high_resolution_water_optics = high_resolution_water_optics.as_deref();
        time.high_resolution_radiation = high_resolution_radiation.as_deref();
        time.high_resolution_urban_albedo = high_resolution_urban_albedo.as_deref();
        let output = write_spatial_pft_cold_time_restarts(time)?;
        wrote(&output.common.block);
        if let Some(path) = output.pft {
            wrote(&path);
        }
        if let Some(bgc) = output.bgc {
            wrote(&bgc.block);
        }
    }
    Ok(())
}

fn parse_restart_compression(value: Option<String>) -> Result<u8> {
    let level = value
        .context("--rest-compress-level needs an integer in 0..=9")?
        .parse()
        .context("--rest-compress-level must be an integer in 0..=9")?;
    colm_init::restart::validate_restart_compression(level)?;
    Ok(level)
}

fn parse_hydraulic_model(value: Option<&str>) -> Result<HydraulicModel> {
    match value {
        Some("campbell") => Ok(HydraulicModel::Campbell),
        Some("vg") => Ok(HydraulicModel::VanGenuchten),
        Some(value) => bail!("hydraulic model must be campbell or vg, got {value}"),
        None => bail!("missing hydraulic model"),
    }
}

const USAGE: &str = "usage: mkinidata-rs <case.nml> [--subgrid lct|pft|pc] [--land-cover igbp|usgs] [--block label] [--grid-river] [--catch-lateral] [--data-assimilation] [--hyperspectral --highres-urban-albedo PATH --highres-radiation PATH [--highres-leaf-optics PATH] [--highres-water-optics PATH]] (spatial cases discover every landpatch block unless --block is supplied)\n       mkinidata-rs <srfdata.nc> <restart-dir> <case> <lc-year> <block> <igbp|usgs> <campbell|vg> [--urban-only]\n       mkinidata-rs spatial-lct <landdata-dir> <restart-dir> <case> <lc-year> <block> <igbp|usgs> <campbell|vg> [--urban-only] [--bedrock] [--hyperspectral (static only)] [--topmodel] [--simple-terrain|--regular-terrain] [--canopy-structure] [--cold-time YYYY-JJJ-SSSSS] [--lai-year YYYY] [--lai-8day] [--greenwich] [--dynamic-lake] [--no-plant-hydraulics] [--ozone-stress] [--variably-saturated-flow] [--no-vegetation-snow]\n       mkinidata-rs spatial-pft <case.nml> <landdata-dir> <restart-dir> <case> <lc-year> <block> [--bedrock] [--hyperspectral --highres-urban-albedo PATH --highres-radiation PATH [--highres-leaf-optics PATH] [--highres-water-optics PATH]] [--cold-time YYYY-JJJ-SSSSS] [--lai-year YYYY] [--greenwich] [--dynamic-lake] [--no-plant-hydraulics] [--ozone-stress] [--variably-saturated-flow] [--no-vegetation-snow]";

fn parse_restart_date(value: &str) -> Result<RestartDate> {
    let mut fields = value.split('-');
    let year = fields
        .next()
        .context("cold restart date is missing year")?
        .parse()
        .context("cold restart year must be an integer")?;
    let julian_day = fields
        .next()
        .context("cold restart date is missing Julian day")?
        .parse()
        .context("cold restart Julian day must be an integer")?;
    let seconds = fields
        .next()
        .context("cold restart date is missing seconds")?
        .parse()
        .context("cold restart seconds must be an integer")?;
    if fields.next().is_some() {
        bail!("cold restart date must be YYYY-JJJ-SSSSS");
    }
    Ok(RestartDate {
        year,
        julian_day,
        seconds,
    })
}

fn parse_land_cover(value: &str) -> Result<LandCoverScheme> {
    match value {
        "igbp" => Ok(LandCoverScheme::Igbp),
        "usgs" => Ok(LandCoverScheme::Usgs),
        value => bail!("land-cover scheme must be igbp or usgs, got {value}"),
    }
}

fn parse_subgrid(value: &str) -> Result<SurfaceSubgrid> {
    match value {
        "lct" => Ok(SurfaceSubgrid::Lct),
        "pft" => Ok(SurfaceSubgrid::Pft),
        "pc" => Ok(SurfaceSubgrid::Pc),
        _ => bail!("--subgrid must be lct, pft, or pc"),
    }
}

fn single_point_subgrid(subgrid: SurfaceSubgrid) -> SinglePointSubgrid {
    match subgrid {
        SurfaceSubgrid::Lct => SinglePointSubgrid::Lct,
        SurfaceSubgrid::Pft => SinglePointSubgrid::Pft,
        SurfaceSubgrid::Pc => SinglePointSubgrid::Pc,
    }
}

fn required(args: &mut impl Iterator<Item = String>, field: &str) -> Result<PathBuf> {
    args.next()
        .map(PathBuf::from)
        .with_context(|| format!("missing {field}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spatial_urban_only_is_strict_for_every_subgrid_without_requiring_urban_run() {
        let root = std::env::temp_dir().join(format!(
            "colm-init-spatial-urban-only-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let case = root.join("case.nml");
        for mode in ["LCT", "PFT", "PC"] {
            for (setting, expected) in [
                ("", Some(false)),
                ("=.false.", Some(false)),
                ("=.true.", Some(true)),
                ("=1", None),
                ("='true'", None),
            ] {
                let field = if setting.is_empty() {
                    String::new()
                } else {
                    format!("DEF_URBAN_ONLY{setting}")
                };
                std::fs::write(&case, format!("&nl_colm\nDEF_CASE_NAME='site'\nDEF_dir_output='{}'\nDEF_USE_LCT={}\nDEF_USE_PFT={}\nDEF_USE_PC={}\n{field}\n/\n", root.join("out").display(), if mode=="LCT" { ".true." } else { ".false." }, if mode=="PFT" { ".true." } else { ".false." }, if mode=="PC" { ".true." } else { ".false." })).unwrap();
                let run = spatial_namelist_run(&case);
                if let Some(expected) = expected {
                    assert_eq!(run.unwrap().urban_only, expected);
                } else {
                    assert!(run.unwrap_err().to_string().contains("DEF_URBAN_ONLY"));
                }
                assert!(!root.join("out").exists());
            }
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn restart_compression_is_strict_and_shared_by_single_point_and_spatial_cases() {
        let root = std::env::temp_dir().join(format!(
            "colm-init-compression-options-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let namelist = root.join("case.nml");
        for (setting, expected) in [
            ("", Some(1)),
            ("=0", Some(0)),
            ("=3", Some(3)),
            ("=9", Some(9)),
            ("=-1", None),
            ("=10", None),
            ("=1.5", None),
            ("='3'", None),
            ("=.true.", None),
        ] {
            let setting = if setting.is_empty() {
                String::new()
            } else {
                format!("DEF_REST_CompressLevel{setting}")
            };
            std::fs::write(
                &namelist,
                format!(
                    "&nl_colm\n DEF_CASE_NAME='site'\n DEF_dir_output='{}'\n {setting}\n/\n",
                    root.join("out").display()
                ),
            )
            .unwrap();
            let single = colm_init::single_point::single_point_static_run_from_namelist(
                &namelist,
                Some(LandCoverScheme::Igbp),
                None,
            )
            .map(|run| run.compression_level);
            let spatial = spatial_namelist_run(&namelist).map(|run| run.compression_level);
            for result in [single, spatial] {
                if let Some(expected) = expected {
                    assert_eq!(result.unwrap(), expected, "{setting}");
                } else {
                    assert!(
                        result
                            .unwrap_err()
                            .to_string()
                            .contains("DEF_REST_CompressLevel"),
                        "{setting}"
                    );
                }
            }
            assert!(!root.join("out").exists());
        }
        for (value, expected) in [
            ("0", Some(0)),
            ("4", Some(4)),
            ("9", Some(9)),
            ("10", None),
            ("-1", None),
            ("4.0", None),
        ] {
            let result = parse_restart_compression(Some(value.to_owned()));
            if let Some(expected) = expected {
                assert_eq!(result.unwrap(), expected);
            } else {
                assert!(result.is_err());
            }
        }
        assert!(parse_restart_compression(None).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn data_assimilation_ensemble_count_uses_upstream_default_and_rejects_zero() {
        let root = std::env::temp_dir().join(format!(
            "colm-init-da-count-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let namelist = root.join("case.nml");
        std::fs::write(&namelist, "&nl_colm\n/\n").unwrap();
        assert_eq!(namelist_data_assimilation_ensembles(&namelist).unwrap(), 20);
        std::fs::write(&namelist, "&nl_colm\nDEF_DA_ENS_NUM=0\n/\n").unwrap();
        assert!(namelist_data_assimilation_ensembles(&namelist).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn cold_time_parser_preserves_the_colm_restart_label() {
        assert_eq!(
            parse_restart_date("2005-001-00000").unwrap(),
            RestartDate {
                year: 2005,
                julian_day: 1,
                seconds: 0,
            }
        );
        assert!(parse_restart_date("2005-001").is_err());
        assert!(parse_restart_date("2005-001-00000-extra").is_err());
    }

    #[test]
    fn direct_runoff_cli_rejects_conflicting_vic_sources_before_inputs() {
        let err = run_explicit(
            PathBuf::from("missing-srfdata.nc"),
            [
                "restart",
                "case",
                "2005",
                "w180_s90",
                "igbp",
                "vg",
                "--vic-params",
                "vic.txt",
                "--vic-grid",
                "vic.nc",
            ]
            .into_iter()
            .map(str::to_owned),
        )
        .expect_err("conflicting direct VIC sources must fail before file I/O");
        assert!(err.to_string().contains("mutually exclusive"), "{err}");
    }

    #[test]
    fn spatial_lct_runoff_cli_rejects_conflicting_vic_sources_and_bad_topmod_before_outputs() {
        let err = run_spatial_lct(
            [
                "landdata",
                "restart",
                "case",
                "2005",
                "w180_s90",
                "igbp",
                "vg",
                "--vic-params",
                "vic.txt",
                "--vic-grid",
                "vic.nc",
            ]
            .into_iter()
            .map(str::to_owned),
        )
        .expect_err("conflicting spatial VIC sources must fail before file I/O");
        assert!(err.to_string().contains("mutually exclusive"), "{err}");

        let root =
            std::env::temp_dir().join(format!("colm-init-bad-topmod-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let restart = root.join("restart");
        let err = run_spatial_lct(
            [
                root.join("landdata").to_string_lossy().into_owned(),
                restart.to_string_lossy().into_owned(),
                "case".to_owned(),
                "2005".to_owned(),
                "w180_s90".to_owned(),
                "igbp".to_owned(),
                "vg".to_owned(),
                "--topmodel-method".to_owned(),
                "9".to_owned(),
            ]
            .into_iter(),
        )
        .expect_err("invalid TOPMOD method must fail before writing restart files");
        assert!(err.to_string().contains("DEF_TOPMOD_method"), "{err}");
        assert!(!restart.exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn spatial_case_requires_vic_source_for_runoff_scheme_one_and_derives_runtime_paths() {
        let root = std::env::temp_dir().join(format!(
            "colm-init-spatial-vic-paths-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let namelist = root.join("case.nml");
        std::fs::write(
            &namelist,
            format!(
                "&nl_colm\n DEF_CASE_NAME='case'\n DEF_dir_output='{}'\n DEF_Runoff_SCHEME=1\n /\n",
                root.display()
            ),
        )
        .unwrap();
        let error = spatial_namelist_run(&namelist).unwrap_err();
        assert!(error.to_string().contains("DEF_file_VIC_para"), "{error}");

        let runtime = root.join("runtime");
        std::fs::write(
            &namelist,
            format!(
                "&nl_colm\n DEF_CASE_NAME='case'\n DEF_dir_output='{}'\n DEF_dir_runtime='{}'\n DEF_Runoff_SCHEME=1\n DEF_VIC_OPT=.false.\n /\n",
                root.display(),
                runtime.display()
            ),
        )
        .unwrap();
        let run = spatial_namelist_run(&namelist).unwrap();
        assert_eq!(
            run.vic_parameter_file,
            Some(runtime.join("vic/vic_para.txt"))
        );
        assert_eq!(run.vic_grid_file, None);

        std::fs::write(
            &namelist,
            format!(
                "&nl_colm\n DEF_CASE_NAME='case'\n DEF_dir_output='{}'\n DEF_dir_runtime='{}'\n DEF_Runoff_SCHEME=1\n DEF_VIC_OPT=.true.\n /\n",
                root.display(),
                runtime.display()
            ),
        )
        .unwrap();
        let run = spatial_namelist_run(&namelist).unwrap();
        // 上游 `trim(DEF_dir_runtime)//'vic/vic_para.nc'` 少一个斜杠，照抄。
        assert_eq!(
            run.vic_grid_file,
            Some(PathBuf::from(format!(
                "{}vic/vic_para.nc",
                runtime.display()
            )))
        );
        assert_eq!(run.vic_parameter_file, None);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn spatial_case_namelist_derives_all_cold_start_controls() {
        let root =
            std::env::temp_dir().join(format!("colm-init-spatial-case-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let soil = root.join("soilstate.nc");
        let snow = root.join("snowstate.nc");
        let water_table = root.join("wtd.nc");
        for path in [&soil, &snow, &water_table] {
            std::fs::write(path, []).unwrap();
        }
        let namelist = root.join("case.nml");
        std::fs::write(
            &namelist,
            format!(
                "&nl_colm
 DEF_CASE_NAME='case'
 DEF_dir_output='{}'
 DEF_file_mesh='mesh.nc'
 DEF_USE_LCT=.false.
 DEF_USE_PFT=.true.
 DEF_LC_YEAR=2005
 DEF_simulation_time%start_year=2008
 DEF_simulation_time%start_month=2
 DEF_simulation_time%start_day=29
 DEF_simulation_time%start_sec=0
 DEF_LAI_START_YEAR=2000
 DEF_LAI_END_YEAR=2007
 DEF_USE_Campbell_SOIL_MODEL=.true.
 DEF_USE_BEDROCK=.true.
 DEF_Runoff_SCHEME=0
 DEF_USE_Forcing_Downscaling_Simple=.true.
 DEF_simulation_time%greenwich=.false.
 DEF_USE_Dynamic_Lake=.true.
 DEF_USE_PLANTHYDRAULICS=.false.
 DEF_USE_OZONESTRESS=.false.
 DEF_USE_VariablySaturatedFlow=.false.
 DEF_VEG_SNOW=.false.
 DEF_TUNING_ZLND=.025
 DEF_TUNING_CAPR=.42
 DEF_TUNING_SNOW_COVER_EXPONENT=.75
 DEF_USE_SoilInit=.true.
 DEF_file_SoilInit='{}'
 DEF_USE_SnowInit=.true.
 DEF_file_SnowInit='{}'
 DEF_USE_WaterTableInit=.true.
 DEF_file_WaterTable='{}'
/
",
                root.display(),
                soil.display(),
                snow.display(),
                water_table.display(),
            ),
        )
        .unwrap();

        let run = spatial_namelist_run(&namelist).unwrap();

        assert_eq!(run.landdata, root.join("case/landdata"));
        assert_eq!(run.restart, root.join("case/restart"));
        assert_eq!(run.land_cover_year, 2005);
        assert_eq!(run.lai_year, 2007);
        assert_eq!(run.lai_frequency, LaiFrequency::Monthly);
        assert_eq!(
            run.date,
            RestartDate {
                year: 2008,
                julian_day: 60,
                seconds: 0,
            }
        );
        assert_eq!(run.hydraulic_model, HydraulicModel::Campbell);
        assert_eq!(run.subgrid, SpatialSubgrid::Pft);
        assert!(run.use_bedrock);
        assert!(run.use_topmodel);
        assert_eq!(run.topmodel_method, 0);
        assert!(run.use_simple_terrain);
        assert!(!run.greenwich);
        assert!(!run.dynamic_lake); // Non-Catchment requires variably saturated flow.
        assert!(!run.plant_hydraulics);
        assert!(!run.ozone_stress);
        assert!(!run.variably_saturated_flow);
        assert!(!run.vegetation_snow);
        assert_eq!(run.snow_cover_exponent, 0.75);
        assert_eq!(run.tuning.zlnd, 0.025);
        assert_eq!(run.tuning.capr, 0.42);
        assert_eq!(run.observations.soil, Some(soil));
        assert_eq!(run.observations.snow, Some(snow));
        assert_eq!(run.observations.water_table, Some(water_table));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn parse_subgrid_accepts_only_the_three_upstream_names() {
        assert_eq!(parse_subgrid("lct").unwrap(), SurfaceSubgrid::Lct);
        assert_eq!(parse_subgrid("pft").unwrap(), SurfaceSubgrid::Pft);
        assert_eq!(parse_subgrid("pc").unwrap(), SurfaceSubgrid::Pc);
        let error = parse_subgrid("PC").unwrap_err();
        assert!(error.to_string().contains("lct, pft, or pc"), "{error}");
    }

    /// 旧 namelist 缺 `DEF_USE_LCT/PFT/PC` 时，dispatch 用调用方给的内核回退；
    /// 没有回退时保持旧默认 LCT（上游 `DEF_USE_LCT = .true.`）。namelist 一旦
    /// 声明，回退必须让位 —— 否则算例自己的选择会被内核盖掉。
    #[test]
    fn silent_spatial_namelist_carries_the_legacy_kernel_subgrid() {
        let root =
            std::env::temp_dir().join(format!("colm-init-legacy-subgrid-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let namelist = root.join("case.nml");
        let minimal = |extra: &str| {
            format!(
                "&nl_colm
 DEF_CASE_NAME='case'
 DEF_dir_output='{}'
 DEF_dir_runtime='{}'
 DEF_Runoff_SCHEME=1
 DEF_VIC_OPT=.false.
{extra} /
",
                root.display(),
                root.join("runtime").display()
            )
        };

        std::fs::write(&namelist, minimal("")).unwrap();
        assert_eq!(
            spatial_namelist_run_with_subgrid(&namelist, Some(SurfaceSubgrid::Pc))
                .unwrap()
                .subgrid,
            SpatialSubgrid::Pc
        );
        assert_eq!(
            spatial_namelist_run_with_subgrid(&namelist, None)
                .unwrap()
                .subgrid,
            SpatialSubgrid::Lct
        );

        std::fs::write(&namelist, minimal(" DEF_USE_PFT=.true.\n")).unwrap();
        assert_eq!(
            spatial_namelist_run_with_subgrid(&namelist, Some(SurfaceSubgrid::Pc))
                .unwrap()
                .subgrid,
            SpatialSubgrid::Pft
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn spatial_case_soil_texture_gate_tracks_runoff_scheme_and_catchment_path() {
        let root =
            std::env::temp_dir().join(format!("colm-init-soiltexture-gate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let namelist = root.join("case.nml");
        for (scheme, expected) in [(0, false), (1, false), (2, false), (3, true)] {
            let extra = if scheme == 1 {
                format!(
                    " DEF_dir_runtime='{}'
",
                    root.join("runtime").display()
                )
            } else {
                String::new()
            };
            std::fs::write(
                &namelist,
                format!(
                    "&nl_colm
 DEF_CASE_NAME='case'
 DEF_dir_output='{}'
 DEF_Runoff_SCHEME={scheme}
{extra}/
",
                    root.display()
                ),
            )
            .unwrap();
            let run = spatial_namelist_run(&namelist).unwrap();
            assert_eq!(run.use_soil_texture, expected, "scheme {scheme}");
        }

        std::fs::write(
            &namelist,
            format!(
                "&nl_colm
 DEF_CASE_NAME='case'
 DEF_dir_output='{}'
 DEF_Runoff_SCHEME=0
 DEF_CatchmentMesh_data='catch.nc'
/
",
                root.display()
            ),
        )
        .unwrap();
        let run = spatial_namelist_run(&namelist).unwrap();
        assert!(run.use_soil_texture);

        std::fs::write(
            &namelist,
            format!(
                "&nl_colm
 DEF_CASE_NAME='case'
 DEF_dir_output='{}'
 DEF_Runoff_SCHEME=0
 DEF_CatchmentMesh_data=123
/
",
                root.display()
            ),
        )
        .unwrap();
        let err = spatial_namelist_run(&namelist).unwrap_err();
        assert!(err.to_string().contains("DEF_CatchmentMesh_data"), "{err}");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn catchment_namelist_forces_dynamic_lake_even_when_disabled() {
        let root =
            std::env::temp_dir().join(format!("colm-init-catch-dynamic-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let namelist = root.join("case.nml");
        std::fs::write(
            &namelist,
            format!(
                "&nl_colm\n DEF_CASE_NAME='catch'\n DEF_dir_output='{}'\n DEF_CatchmentMesh_data='catchment.nc'\n DEF_USE_LCT=.true.\n DEF_USE_PFT=.false.\n DEF_USE_PC=.false.\n DEF_USE_Dynamic_Lake=.false.\n DEF_USE_Campbell_SOIL_MODEL=.true.\n DEF_USE_VariablySaturatedFlow=.false.\n/\n",
                root.display()
            ),
        )
        .unwrap();

        let run = spatial_namelist_run(&namelist).unwrap();

        assert!(run.dynamic_lake);
        assert!(run.variably_saturated_flow);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn catchment_namelist_rejects_malformed_dynamic_lake_flag() {
        let root = std::env::temp_dir().join(format!(
            "colm-init-catch-dynamic-bad-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let namelist = root.join("case.nml");
        std::fs::write(
            &namelist,
            format!(
                "&nl_colm
 DEF_CASE_NAME='catch'
 DEF_dir_output='{}'
 DEF_CatchmentMesh_data='catchment.nc'
 DEF_USE_LCT=.true.
 DEF_USE_PFT=.false.
 DEF_USE_PC=.false.
 DEF_USE_Dynamic_Lake='bad'
/
",
                root.display()
            ),
        )
        .unwrap();

        let error = spatial_namelist_run(&namelist).unwrap_err();

        assert!(error.to_string().contains("DEF_USE_Dynamic_Lake"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn noncatchment_namelist_disables_dynamic_lake_without_vsf() {
        let root =
            std::env::temp_dir().join(format!("colm-init-noncatch-dynamic-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let namelist = root.join("case.nml");
        std::fs::write(
            &namelist,
            format!(
                "&nl_colm\n DEF_CASE_NAME='mesh'\n DEF_dir_output='{}'\n DEF_file_mesh='mesh.nc'\n DEF_USE_LCT=.true.\n DEF_USE_PFT=.false.\n DEF_USE_PC=.false.\n DEF_USE_Dynamic_Lake=.true.\n DEF_USE_Campbell_SOIL_MODEL=.true.\n DEF_USE_VariablySaturatedFlow=.false.\n/\n",
                root.display()
            ),
        )
        .unwrap();

        let run = spatial_namelist_run(&namelist).unwrap();

        assert!(!run.dynamic_lake);
        assert!(!run.variably_saturated_flow);
        let vg = std::fs::read_to_string(&namelist).unwrap().replace(
            "DEF_USE_Campbell_SOIL_MODEL=.true.",
            "DEF_USE_Campbell_SOIL_MODEL=.false.",
        );
        std::fs::write(&namelist, vg).unwrap();
        let run = spatial_namelist_run(&namelist).unwrap();
        assert!(run.variably_saturated_flow && run.dynamic_lake);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn gridriver_namelist_restart_uses_the_case_unit_catchment_file() {
        let root =
            std::env::temp_dir().join(format!("colm-init-gridriver-case-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let unit_catchment = root.join("unitcatchment.nc");
        let mut file = netcdf::create(&unit_catchment).unwrap();
        file.add_dimension("ucatch", 1).unwrap();
        for (name, value) in [("seq_x", 3), ("seq_y", 5), ("seq_next", 0)] {
            file.add_variable::<i32>(name, &["ucatch"])
                .unwrap()
                .put_values(&[value], ..)
                .unwrap();
        }
        file.add_variable::<f64>("topo_rivhgt", &["ucatch"])
            .unwrap()
            .put_values(&[2.5], ..)
            .unwrap();
        file.close().unwrap();
        let reservoir = root.join("reservoir.nc");
        let mut file = netcdf::create(&reservoir).unwrap();
        file.add_dimension("dam", 1).unwrap();
        for (name, value) in [("dam_GRAND_ID", 10), ("dam_seq", 1), ("dam_year", 2000)] {
            file.add_variable::<i32>(name, &["dam"])
                .unwrap()
                .put_values(&[value], ..)
                .unwrap();
        }
        for (name, value) in [
            ("dam_TotalVol_mcm", 4.0),
            ("dam_ConVol_mcm", 5.0),
            ("dam_Qn", 1.0),
            ("dam_Qf", 3.0),
        ] {
            file.add_variable::<f64>(name, &["dam"])
                .unwrap()
                .put_values(&[value], ..)
                .unwrap();
        }
        file.close().unwrap();
        let namelist = root.join("case.nml");
        std::fs::write(
            &namelist,
            format!(
                "&nl_colm\n DEF_CASE_NAME='river'\n DEF_dir_output='{}'\n DEF_file_mesh='mesh.nc'\n DEF_USE_LCT=.true.\n DEF_USE_PFT=.false.\n DEF_USE_PC=.false.\n DEF_USE_ISOTOPE=.true.\n DEF_LC_YEAR=2005\n DEF_UnitCatchment_file='{}'\n DEF_USE_LEVEE=.true.\n DEF_Reservoir_Method=1\n DEF_ReservoirPara_file='{}'\n DEF_simulation_time%start_year=2008\n DEF_simulation_time%start_month=2\n DEF_simulation_time%start_day=29\n/\n",
                root.display(),
                unit_catchment.display(),
                reservoir.display(),
            ),
        )
        .unwrap();

        let restart =
            write_gridriver_namelist_restart(&namelist, &spatial_namelist_run(&namelist).unwrap())
                .unwrap();

        assert_eq!(
            restart,
            root.join(
                "river/restart/2008-060-00000/river_restart_gridriver_2008-060-00000_lc2005.nc"
            )
        );
        let file = netcdf::open(&restart).unwrap();
        assert_eq!(
            file.variable("wdsrf_ucat")
                .unwrap()
                .get_values::<f64, _>(..)
                .unwrap(),
            [2.5]
        );
        assert_eq!(
            file.variable("levsto")
                .unwrap()
                .get_values::<f64, _>(..)
                .unwrap(),
            [0.0]
        );
        assert_eq!(
            file.variable("volresv")
                .unwrap()
                .get_values::<f64, _>(..)
                .unwrap(),
            [2.8e6]
        );
        assert!(file.variable("mt_river_restart_complete").is_none());
        drop(file);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn spatial_case_clamps_monthly_and_eight_day_lai_years() {
        let root = std::env::temp_dir().join(format!("colm-init-lai-year-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let namelist = root.join("case.nml");
        for (mode, monthly, lulcc, lc_year, expected) in [
            ("LCT", false, false, 2001, 2006),
            ("LCT", true, false, 2001, 2001),
            ("LCT", true, false, 1995, 2000),
            ("LCT", true, false, 2010, 2006),
            ("PFT", true, false, 1995, 2000),
            ("PC", true, false, 2010, 2006),
            ("PFT", true, true, 2001, 2006),
        ] {
            std::fs::write(
                &namelist,
                format!(
                    "&nl_colm
 DEF_CASE_NAME='case'
 DEF_dir_output='{}'
 DEF_file_mesh='mesh.nc'
 DEF_USE_LCT=.{}.
 DEF_USE_PFT=.{}.
 DEF_USE_PC=.{}.
 DEF_USE_LULCC=.{lulcc}.
 DEF_LAI_MONTHLY=.{monthly}.
 DEF_LAI_CHANGE_YEARLY=.false.
 DEF_LC_YEAR={lc_year}
 DEF_simulation_time%start_year=2007
 DEF_LAI_START_YEAR=2000
 DEF_LAI_END_YEAR=2006
/
",
                    root.display(),
                    mode == "LCT",
                    mode == "PFT",
                    mode == "PC",
                ),
            )
            .unwrap();
            let run = spatial_namelist_run(&namelist).unwrap();
            assert_eq!(run.land_cover_year, if lulcc { 2007 } else { lc_year });
            assert_eq!(
                run.lai_year, expected,
                "{mode} monthly={monthly} lulcc={lulcc} lc={lc_year}"
            );
            assert_eq!(
                run.lai_frequency,
                if monthly {
                    LaiFrequency::Monthly
                } else {
                    LaiFrequency::EightDay
                }
            );
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn spatial_case_namelist_enables_regular_terrain() {
        let root =
            std::env::temp_dir().join(format!("colm-init-regular-terrain-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let namelist = root.join("case.nml");
        std::fs::write(
            &namelist,
            format!(
                "&nl_colm
 DEF_CASE_NAME='case'
 DEF_dir_output='{}'
 DEF_file_mesh='mesh.nc'
 DEF_USE_LCT=.true.
 DEF_USE_Forcing_Downscaling=.true.
/
",
                root.display()
            ),
        )
        .unwrap();
        let run = spatial_namelist_run(&namelist).unwrap();
        assert!(run.use_regular_terrain);
        assert!(!run.use_simple_terrain);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn spatial_case_namelist_routes_before_single_point_surface_lookup() {
        let root =
            std::env::temp_dir().join(format!("colm-init-spatial-route-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let namelist = root.join("case.nml");
        std::fs::write(
            &namelist,
            format!(
                "&nl_colm
 DEF_CASE_NAME='case'
 DEF_dir_output='{}'
 DEF_file_mesh='mesh.nc'
 DEF_USE_LCT=.false.
 DEF_USE_PFT=.true.
/
",
                root.display()
            ),
        )
        .unwrap();

        let error = run_namelist(
            namelist,
            [
                "--hyperspectral".to_owned(),
                "--highres-leaf-optics".to_owned(),
                "leaf.nc".to_owned(),
                "--highres-water-optics".to_owned(),
                "water.txt".to_owned(),
                "--highres-radiation".to_owned(),
                "radiation.nc".to_owned(),
            ]
            .into_iter(),
            None,
        )
        .unwrap_err();

        assert!(error
            .to_string()
            .contains("cannot read spatial landpatch directory"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn spatial_lulcc_case_reaches_block_discovery() {
        let root =
            std::env::temp_dir().join(format!("colm-init-spatial-lulcc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let namelist = root.join("case.nml");
        std::fs::write(
            &namelist,
            format!(
                "&nl_colm
 DEF_CASE_NAME='case'
 DEF_dir_output='{}'
 DEF_file_mesh='mesh.nc'
 DEF_USE_LCT=.true.
 DEF_USE_PFT=.false.
 DEF_USE_PC=.false.
 DEF_USE_LULCC=.true.
/
",
                root.display()
            ),
        )
        .unwrap();

        let error = run_spatial_namelist(SpatialNamelistInvocation {
            namelist: &namelist,
            land_cover: Some(LandCoverScheme::Igbp),
            block_override: None,
            high_resolution: &HighResolutionOptions::default(),
            grid_river: false,
            catch_lateral: false,
            data_assimilation_ensembles: None,
            subgrid_fallback: None,
            crop: false,
            restart_dir: None,
            rank: None,
        })
        .unwrap_err();

        assert!(error
            .to_string()
            .contains("cannot read spatial landpatch directory"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn spatial_usgs_case_reaches_block_discovery() {
        let root =
            std::env::temp_dir().join(format!("colm-init-spatial-usgs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let namelist = root.join("case.nml");
        std::fs::write(
            &namelist,
            format!(
                "&nl_colm
 DEF_CASE_NAME='case'
 DEF_dir_output='{}'
 DEF_file_mesh='mesh.nc'
 DEF_USE_LCT=.true.
 DEF_USE_PFT=.false.
 DEF_USE_PC=.false.
/
",
                root.display()
            ),
        )
        .unwrap();

        let error = run_spatial_namelist(SpatialNamelistInvocation {
            namelist: &namelist,
            land_cover: Some(LandCoverScheme::Usgs),
            block_override: None,
            high_resolution: &HighResolutionOptions::default(),
            grid_river: false,
            catch_lateral: false,
            data_assimilation_ensembles: None,
            subgrid_fallback: None,
            crop: false,
            restart_dir: None,
            rank: None,
        })
        .unwrap_err();

        assert!(error
            .to_string()
            .contains("cannot read spatial landpatch directory"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn spatial_ncar_urban_case_selects_the_igbp_restart_path() {
        let root =
            std::env::temp_dir().join(format!("colm-init-spatial-urban-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let namelist = root.join("case.nml");
        std::fs::write(
            &namelist,
            format!(
                "&nl_colm\n DEF_CASE_NAME='case'\n DEF_dir_output='{}'\n DEF_file_mesh='mesh.nc'\n DEF_USE_LCT=.true.\n DEF_USE_PFT=.false.\n DEF_USE_PC=.false.\n DEF_URBAN_RUN=.true.\n DEF_URBAN_type_scheme=1\n DEF_URBAN_LUCY=.false.\n DEF_URBAN_WATER=.false.\n DEF_URBAN_TREE=.false.\n DEF_URBAN_BEM=.false.\n/\n",
                root.display()
            ),
        )
        .unwrap();

        let run = spatial_namelist_run(&namelist).unwrap();

        assert_eq!(run.subgrid, SpatialSubgrid::Urban);
        let urban = run.urban.unwrap();
        assert!(!urban.lucy_enabled);
        assert!(!urban.geometry.water_enabled);
        assert!(!urban.geometry.trees_enabled);
        assert!(!urban.geometry.building_energy_model);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn spatial_case_discovers_only_landpatch_block_files() {
        let root =
            std::env::temp_dir().join(format!("colm-init-spatial-blocks-{}", std::process::id()));
        let directory = root.join("landpatch/2005");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&directory).unwrap();
        for file in [
            "landpatch_w180_s90.nc",
            "landpatch_e000_s90.nc",
            "landelm_w180_s90.nc",
            "landpatch_w180_s90.txt",
        ] {
            std::fs::write(directory.join(file), "").unwrap();
        }

        assert_eq!(
            discover_blocks(&root, 2005).unwrap(),
            ["e000_s90", "w180_s90"]
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(test)]
mod lct_hyperspectral_tests {
    use super::*;

    #[test]
    fn lct_hyperspectral_cold_time_fails_before_writing_an_unverified_restart() {
        let error = run_spatial_lct(
            [
                "missing-landdata",
                "missing-restart",
                "case",
                "2000",
                "w180_s90",
                "igbp",
                "campbell",
                "--hyperspectral",
                "--cold-time",
                "2000-001-0",
            ]
            .into_iter()
            .map(str::to_owned),
        )
        .unwrap_err();
        assert!(error
            .to_string()
            .contains("class-to-spectral-optics mapping"));
    }
}

#[cfg(test)]
mod checkpoint_lock_tests {
    use super::*;

    #[test]
    fn lock_clean_restart_time_dir_exclusive_enforces_lock_ex_and_rejects_dirty_txns() {
        let root = std::env::temp_dir().join(format!("colm-init-lock-init-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let date = RestartDate {
            year: 2008,
            julian_day: 1,
            seconds: 0,
        };
        let time_dir = restart_time_dir(&root.join("restart"), date);
        assert_eq!(time_dir, root.join("restart/2008-001-00000"));
        let lock_file = time_dir.join(colm_case::file_lock::CDR_PUBLISH_LOCK_FILE);

        // 1. Acquires LOCK_EX before writing, blocking concurrent readers/writers.
        let single_guard = lock_clean_restart_time_dir_exclusive(&time_dir).unwrap();
        assert!(lock_file.is_file());
        let blocked = colm_case::file_lock::exclusive_timeout_shared_readable(
            &lock_file,
            std::time::Duration::from_millis(40),
        )
        .unwrap_err();
        assert_eq!(
            blocked.downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::TimedOut
        );
        drop(single_guard);

        // 2. Rejects unsafe `.cdr-publish.lock` directory BEFORE writing restarts.
        let bad_dir = restart_time_dir(&root.join("bad_restart"), date);
        std::fs::create_dir_all(bad_dir.join(colm_case::file_lock::CDR_PUBLISH_LOCK_FILE)).unwrap();
        assert!(format!(
            "{:#}",
            lock_clean_restart_time_dir_exclusive(&bad_dir).unwrap_err()
        )
        .contains("unsafe checkpoint lock path"));

        // 3. Rejects unrecovered `.cdr-publish-txn.json` / `.cdr-backup-*` / `.cdr-mirror-*`.
        let dirty_txn = time_dir.join(colm_case::file_lock::CDR_PUBLISH_TXN_FILE);
        std::fs::write(&dirty_txn, b"{}").unwrap();
        let txn_err = lock_clean_restart_time_dir_exclusive(&time_dir).unwrap_err();
        assert!(
            format!("{txn_err:#}").contains("incomplete checkpoint transaction"),
            "got: {txn_err:#}"
        );
        std::fs::remove_file(&dirty_txn).unwrap();

        let dirty_backup = time_dir.join(".cdr-backup-1");
        std::fs::create_dir_all(&dirty_backup).unwrap();
        let bak_err = lock_clean_restart_time_dir_exclusive(&time_dir).unwrap_err();
        assert!(
            format!("{bak_err:#}").contains("unrecovered checkpoint artifact"),
            "got: {bak_err:#}"
        );
        std::fs::remove_dir_all(&dirty_backup).unwrap();

        let dirty_mirror = time_dir.join(".cdr-mirror-1");
        std::fs::create_dir_all(&dirty_mirror).unwrap();
        let mir_err = lock_clean_restart_time_dir_exclusive(&time_dir).unwrap_err();
        assert!(
            format!("{mir_err:#}").contains("unrecovered checkpoint artifact"),
            "got: {mir_err:#}"
        );

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn publish_staged_init_restart_dir_blocks_on_reader_lock_sh_and_rejects_dirty_or_reserved() {
        let root = std::env::temp_dir().join(format!("colm-init-stage-pub-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let final_restart = root.join("restart");
        let date = RestartDate {
            year: 2008,
            julian_day: 1,
            seconds: 0,
        };
        let final_time = restart_time_dir(&final_restart, date);
        std::fs::create_dir_all(&final_time).unwrap();
        std::fs::write(final_time.join("case_restart_2008-001-00000_b0.nc"), b"old").unwrap();
        let lock_file = final_time.join(colm_case::file_lock::CDR_PUBLISH_LOCK_FILE);
        let reader_guard = colm_case::file_lock::shared_readable(&lock_file).unwrap();

        // Prepare staged files from a sharded rank.
        let rank = RankInfo::resolve(Some(0), Some(2)).unwrap();
        let stage = StagedInitDir::new(&final_restart, rank).unwrap();
        let stage_const = stage.path().join("const");
        let stage_time = restart_time_dir(stage.path(), date);
        std::fs::create_dir_all(&stage_const).unwrap();
        std::fs::create_dir_all(&stage_time).unwrap();
        std::fs::write(stage_const.join("case_restart_const_lc2005.nc"), b"const").unwrap();
        std::fs::write(stage_time.join("case_restart_2008-001-00000_b0.nc"), b"new").unwrap();

        let published = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let published_bg = published.clone();
        let stage_path = stage.path().to_path_buf();
        let final_bg = final_restart.clone();
        let handle = std::thread::spawn(move || {
            publish_staged_init_restart_dir(&stage_path, &final_bg, date, None).unwrap();
            published_bg.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        std::thread::sleep(std::time::Duration::from_millis(80));
        assert!(
            !published.load(std::sync::atomic::Ordering::SeqCst),
            "staged init publish must wait for LOCK_SH reader instead of overwriting under LOCK_SH"
        );
        assert_eq!(
            std::fs::read(final_time.join("case_restart_2008-001-00000_b0.nc")).unwrap(),
            b"old"
        );
        drop(reader_guard);
        handle.join().unwrap();
        assert!(published.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(
            std::fs::read(final_restart.join("const/case_restart_const_lc2005.nc")).unwrap(),
            b"const"
        );
        assert_eq!(
            std::fs::read(final_time.join("case_restart_2008-001-00000_b0.nc")).unwrap(),
            b"new"
        );
        drop(stage);

        // Dirty txn prevents publishing both restart files and staged regional river network.
        let stage_dirty = StagedInitDir::new(&final_restart, rank).unwrap();
        let stage_dirty_time = restart_time_dir(stage_dirty.path(), date);
        std::fs::create_dir_all(&stage_dirty_time).unwrap();
        std::fs::write(
            stage_dirty_time.join("case_restart_2008-001-00000_b0.nc"),
            b"should-not-overwrite",
        )
        .unwrap();
        let staged_regional = colm_init::unitcatchment_regional::regional_file(stage_dirty.path());
        std::fs::create_dir_all(staged_regional.parent().unwrap()).unwrap();
        std::fs::write(&staged_regional, b"new-regional").unwrap();
        let final_regional = colm_init::unitcatchment_regional::regional_file(&root);
        std::fs::create_dir_all(final_regional.parent().unwrap()).unwrap();
        std::fs::write(&final_regional, b"keep-old-regional").unwrap();
        std::fs::write(
            final_time.join(colm_case::file_lock::CDR_PUBLISH_TXN_FILE),
            b"{}",
        )
        .unwrap();
        let dirty_err = publish_staged_init_restart_dir(
            stage_dirty.path(),
            &final_restart,
            date,
            Some((&staged_regional, &final_regional)),
        )
        .unwrap_err();
        assert!(
            format!("{dirty_err:#}").contains("incomplete checkpoint transaction"),
            "got: {dirty_err:#}"
        );
        assert_eq!(
            std::fs::read(final_time.join("case_restart_2008-001-00000_b0.nc")).unwrap(),
            b"new"
        );
        assert_eq!(
            std::fs::read(&final_regional).unwrap(),
            b"keep-old-regional"
        );
        drop(stage_dirty);
        std::fs::remove_file(final_time.join(colm_case::file_lock::CDR_PUBLISH_TXN_FILE)).unwrap();

        // Clean publish moves staged regional network into final case dir under LOCK_EX.
        let stage_reg_ok = StagedInitDir::new(&final_restart, rank).unwrap();
        let staged_reg_ok = colm_init::unitcatchment_regional::regional_file(stage_reg_ok.path());
        std::fs::create_dir_all(staged_reg_ok.parent().unwrap()).unwrap();
        std::fs::write(&staged_reg_ok, b"published-regional").unwrap();
        publish_staged_init_restart_dir(
            stage_reg_ok.path(),
            &final_restart,
            date,
            Some((&staged_reg_ok, &final_regional)),
        )
        .unwrap();
        assert_eq!(
            std::fs::read(&final_regional).unwrap(),
            b"published-regional"
        );
        drop(stage_reg_ok);

        // Failure while publishing restart files must NOT overwrite final_regional beforehand.
        let stage_fail = StagedInitDir::new(&final_restart, rank).unwrap();
        let stage_fail_time = restart_time_dir(stage_fail.path(), date);
        std::fs::create_dir_all(&stage_fail_time).unwrap();
        std::fs::write(
            stage_fail_time.join("case_restart_2008-001-00000_dir_conflict.nc"),
            b"new-restart",
        )
        .unwrap();
        std::fs::create_dir_all(final_time.join("case_restart_2008-001-00000_dir_conflict.nc"))
            .unwrap();
        let staged_reg_fail = colm_init::unitcatchment_regional::regional_file(stage_fail.path());
        std::fs::create_dir_all(staged_reg_fail.parent().unwrap()).unwrap();
        std::fs::write(&staged_reg_fail, b"should-not-publish-regional").unwrap();
        let fail_err = publish_staged_init_restart_dir(
            stage_fail.path(),
            &final_restart,
            date,
            Some((&staged_reg_fail, &final_regional)),
        )
        .unwrap_err();
        assert!(
            format!("{fail_err:#}").contains("unsafe init target"),
            "got: {fail_err:#}"
        );
        assert_eq!(
            std::fs::read(&final_regional).unwrap(),
            b"published-regional"
        );
        drop(stage_fail);

        // Reserved metadata filename (including uppercase variants) in staged output is rejected.
        let stage_bad = StagedInitDir::new(&final_restart, rank).unwrap();
        let stage_bad_time = restart_time_dir(stage_bad.path(), date);
        std::fs::create_dir_all(&stage_bad_time).unwrap();
        std::fs::write(stage_bad_time.join(".CDR-RESTORE-TMP-bad.nc"), b"bad").unwrap();
        let bad_err = publish_staged_init_restart_dir(stage_bad.path(), &final_restart, date, None)
            .unwrap_err();
        assert!(
            format!("{bad_err:#}").contains("reserved checkpoint metadata"),
            "got: {bad_err:#}"
        );

        std::fs::remove_dir_all(&root).unwrap();
    }
}
