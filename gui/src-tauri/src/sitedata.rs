//! 从站点身份与经纬度建立标准站点文件，并返回模式感知的运行就绪审计。
//!
//! **走 sidecar 而不是直接调 `colm_srfdata::site`。** GUI 进程里不能有 netcdf
//! （`Cargo.toml` 那条量化过的注释：`colm-srfdata` 7 个、`colm-cli` 9 个
//! netcdf/hdf5 依赖节点，窗口进程该链接的那几层都是 0），所以建站点文件的事
//! 一律交给 `colm-cli site-new` 子进程，与 `forcing.rs` 的 `probe_forcing`
//! 同一条路。

use crate::sidecar::PreparationToken;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// `colm-cli site-new --json 1` 的输出。**字段必须与那边拼的 JSON 一一对应。**
///
/// 两边各声明一次是分层的代价：`colm-cli` 在引擎 workspace、GUI 在另一个，
/// 两者不互相依赖。代价由 `sitedata_tests` 里那条拿真 CLI 输出跑的测试兜住 ——
/// 见 `sites_tests.rs`/`forcing_tests.rs` 上同一句话，这里抄一遍是因为道理
/// 完全一样。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SiteReport {
    pub path: String,
    pub texture: u8,
    pub texture_name: String,
    pub bvic: f64,
    /// 沙 / 粉 / 黏粒的百分比。站点没有自己的土壤剖面时没有意义，值是 (0,0,0)——
    /// `site-new` 造的是只有经纬度的最小文件，从不带土壤剖面。
    pub sand_silt_clay: [f64; 3],
    /// 地类没给就是 `None`（JSON 里是 `null`）—— **这是有意的**，不是缺失。
    /// `colm-case` 立的规矩：地类只在站点文件说得出时才写，说不出就整条不写，
    /// 让 CoLM 走自己的回落路径；写一个猜的值比不写更糟。界面上不该替
    /// `landtype` 塞一个默认值。
    pub landtype: Option<i32>,
    /// 12 个必需字段里，站点文件自己有的那些。`site-new` 造的是只有经纬度的
    /// 最小文件，没有自己的土壤剖面，所以这里恒为空——留着这个字段是因为
    /// `colm-cli` 那边的 `Report` 就是这么分的，界面要能原样显示。
    pub from_site: Vec<String>,
    /// 从 `--rawdata` 栅格抽到的。
    pub from_raster: Vec<String>,
    /// **标称假设，不是这个站点实测的。** 没给 `--rawdata`，或者栅格在这一点
    /// 上也没有数据时，落到这一级——12 个必需字段全从这三个列表里出，
    /// 三者加起来恒为 12。
    pub from_default: Vec<String>,
    /// CoLM 自带查表得到的字段（目前仅 IGBP 冠层高度）。
    pub from_lookup: Vec<String>,
    /// `site-new` 的显式警告（例如 rawdata 目录内容不是 rawdata 根）；旧后端没有就是空。
    #[serde(default)]
    pub warnings: Vec<String>,
    /// 文件本身没有、运行时需要由 rawdata 提供的完整 mksrfdata 契约。
    pub needs_external: Vec<String>,
    pub site_kind: String,
    pub mode: String,
    /// `self_contained` / `ready_with_rawdata` / `blocked`。
    pub readiness: String,
    pub self_contained: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PftComponentReport {
    pub pft_type: u8,
    pub fraction: f64,
    pub name_zh: String,
    pub name_en: String,
}

fn case_site_document(case_dir: &std::path::Path) -> Result<colm_namelist::Document, String> {
    let file = case_dir.join("case.nml");
    let text = std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    colm_namelist::parse(&text).map_err(|e| format!("{}: {e:#}", file.display()))
}

fn case_site_file(
    case_dir: &std::path::Path,
    doc: &colm_namelist::Document,
) -> Result<std::path::PathBuf, String> {
    let Some(colm_namelist::Value::Str(path)) = doc.get("SITE_fsitedata") else {
        return Err("当前算例没有 SITE_fsitedata".into());
    };
    let path = std::path::Path::new(path);
    Ok(if path.is_absolute() {
        path.to_path_buf()
    } else {
        case_dir.join(path)
    })
}

/// 单点算例的站点文件带了哪几套地类分类（IGBP / USGS），用来决定已有算例能切到哪种分类。
#[derive(Debug, Serialize, Deserialize)]
pub struct SiteClassifications {
    pub igbp: bool,
    pub usgs: bool,
    pub crop: bool,
}

#[tauri::command]
pub async fn site_classifications(dir: String) -> Result<SiteClassifications, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let key = std::path::Path::new(&dir).join("case.nml");
        crate::sidecar::site_probe(key, move |probe| {
            let case_dir = std::path::Path::new(&dir);
            let doc = case_site_document(case_dir)?;
            let site = case_site_file(case_dir, &doc)?;
            let json = probe.capture(&["site-classes".into(), site.display().to_string()])?;
            serde_json::from_str(&json)
                .map_err(|e| format!("colm-cli site-classes 的输出解析不了：{e}"))
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

fn pft_site_input(case_dir: &std::path::Path) -> Result<(std::path::PathBuf, Option<i64>), String> {
    let doc = case_site_document(case_dir)?;
    let enabled = |name| matches!(doc.get(name), Some(colm_namelist::Value::Bool(true)));
    if !enabled("DEF_USE_PFT") && !enabled("DEF_USE_PC") {
        return Err("当前算例没有使用 PFT 或 PC 次网格".into());
    }
    let path = case_site_file(case_dir, &doc)?;
    let landtype = match doc.get("SITE_landtype") {
        Some(colm_namelist::Value::Int(value)) if *value >= 0 => Some(*value),
        _ => None,
    };
    Ok((path, landtype))
}

/// Read a case's active PFT composition through the netcdf-owning sidecar.
#[tauri::command]
pub async fn site_pfts(dir: String, kernel_dir: String) -> Result<Vec<PftComponentReport>, String> {
    let (site, landtype) = pft_site_input(std::path::Path::new(&dir))?;
    let kernel = colm_kernel::Kernel::open_manifest(std::path::Path::new(&kernel_dir))
        .map_err(|error| format!("{error:#}"))?;
    let mut args = vec!["site-pfts".to_string(), site.to_string_lossy().to_string()];
    if kernel.manifest.macros.iter().any(|name| name == "CROP") {
        args.extend(["--crop".to_string(), "1".to_string()]);
    }
    if let Some(landtype) = landtype {
        args.extend(["--landtype".to_string(), landtype.to_string()]);
    }
    let json = crate::sidecar::capture_async(args).await?;
    #[derive(Deserialize)]
    struct Raw {
        pft_type: u8,
        fraction: f64,
    }
    let raw: Vec<Raw> = serde_json::from_str(&json)
        .map_err(|e| format!("colm-cli site-pfts 的输出解析不了：{e}"))?;
    raw.into_iter()
        .map(|p| {
            let names = colm_case::pft::pft_name(p.pft_type)
                .ok_or_else(|| format!("PFT {} 超出常量表范围", p.pft_type))?;
            Ok(PftComponentReport {
                pft_type: p.pft_type,
                fraction: p.fraction,
                name_zh: names.zh.to_string(),
                name_en: names.en.to_string(),
            })
        })
        .collect()
}

/// 拼 `colm-cli site-new --json 1` 的参数列表。
///
/// 抽成同步函数是为了不引入 tokio 就能测 —— `#[tauri::command]` 的
/// `async fn` 不好直接测，命令本身只做薄壳（照 `forcing.rs` 的
/// `build_convert_args`）。
fn build_site_new_args(
    out: &str,
    lon: f64,
    lat: f64,
    landtype: Option<i32>,
    rawdata: Option<&str>,
    mode: &str,
    crop: bool,
) -> Vec<String> {
    let mut args = vec![
        "site-new".to_string(),
        "--out".to_string(),
        out.to_string(),
        "--lon".to_string(),
        lon.to_string(),
        "--lat".to_string(),
        lat.to_string(),
    ];
    if let Some(lt) = landtype {
        args.push("--landtype".into());
        args.push(lt.to_string());
    }
    if let Some(r) = rawdata {
        args.push("--rawdata".into());
        args.push(r.to_string());
    }
    if crop {
        args.push("--crop".into());
        args.push("1".into());
    }
    args.push("--mode".into());
    args.push(mode.to_string());
    args.push("--json".into());
    args.push("1".into());
    args
}

/// 从经纬度建立 `site.nc`：先补齐 12 个结构字段，再由 CLI 按当前模式检查
/// 完整 mksrfdata 契约。缺少的科学数据只会列为 rawdata 依赖，不会被编造。
///
/// **地类不给就不传 `--landtype`。** 界面上不该替用户猜——`colm-cli` 那边
/// 已经把这条规矩定死：不给就整条不写，让 CoLM 走自己的回落路径。
/// rawdata 写错时 `site-new` 会静默回落到标称默认值；在进入 CLI 前明确拒绝不存在的目录。
fn validate_rawdata_dir(rawdata: Option<&str>) -> Result<(), String> {
    if let Some(rawdata) = rawdata.map(str::trim).filter(|path| !path.is_empty()) {
        let path = std::path::Path::new(rawdata);
        if !path.is_absolute() || !path.is_dir() {
            return Err(format!(
                "rawdata 目录不存在或不是目录：{rawdata}；请重新选择，或清空该字段明确使用标称默认值 / rawdata directory is missing or not a directory: {rawdata}; choose it again, or clear the field to explicitly use nominal defaults"
            ));
        }
    }
    Ok(())
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn make_site(
    out: String,
    lon: f64,
    lat: f64,
    landtype: Option<i32>,
    rawdata: Option<String>,
    mode: String,
    crop: bool,
    overwrite: Option<bool>,
) -> Result<SiteReport, String> {
    validate_rawdata_dir(rawdata.as_deref())?;
    let mut args = build_site_new_args(&out, lon, lat, landtype, rawdata.as_deref(), &mode, crop);
    if overwrite == Some(true) {
        args.extend(["--overwrite".into(), "1".into()]);
    }
    let json = crate::sidecar::capture_preparation_async(args).await?;
    let report = serde_json::from_str(&json).map_err(|e| {
        // 说清楚是**解析**失败而不是建站点失败 —— 照 `probe_forcing`/`scan_sites`
        // 的措辞，两者的处置完全不同：前者是我们两边的结构体对不上了，
        // 后者是用户给的经纬度或 rawdata 有问题。
        format!("colm-cli site-new 的输出解析不了（两边的字段可能已经对不上）：{e}")
    })?;
    remember_prepared_file(&out, true)?;
    Ok(report)
}

#[derive(Deserialize)]
pub struct StationPublishOptions {
    original_path: Option<String>,
    slots: Vec<crate::forcing::SlotChoice>,
    gap: crate::forcing::GapOptions,
    mode: String,
    crop: bool,
    rawdata: Option<String>,
    landtype: Option<i32>,
    create_site: bool,
    overwrite: bool,
}

// Also detect hard links and case aliases on case-insensitive macOS volumes.
fn same_station_file(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        if a == b {
            return true;
        }
        if let (Ok(a), Ok(b)) = (a.metadata(), b.metadata()) {
            use std::os::unix::fs::MetadataExt;
            return (a.dev(), a.ino()) == (b.dev(), b.ino());
        }
        false
    }
    #[cfg(not(unix))]
    {
        a == b
    }
}

fn protect_station_inputs(path: &Path, inputs: &[PathBuf]) -> Result<(), String> {
    if path.exists() {
        let target = path.canonicalize().map_err(|e| e.to_string())?;
        if inputs
            .iter()
            .any(|source| same_station_file(&target, source))
        {
            return Err(format!(
                "不能覆盖输入文件 / Cannot replace the source file: {}",
                path.display()
            ));
        }
    }
    Ok(())
}

fn station_destination(
    root: &Path,
    id: &str,
    site: bool,
    inputs: &[PathBuf],
    overwrite: bool,
) -> Result<PathBuf, String> {
    if !root.is_absolute()
        || id.is_empty()
        || id.trim() != id
        || id.starts_with('.')
        || id
            .chars()
            .any(|c| c.is_control() || r#"/\:<>|"*?"#.contains(c))
    {
        return Err(
            "输出根目录须为绝对路径，站号必须是有效文件名 / Invalid output root or station ID"
                .into(),
        );
    }
    let (dir, suffix) = if site {
        ("Sitedata", "site")
    } else {
        ("Forcing", "Met")
    };
    let dir = root.join(dir);
    if dir.is_symlink() {
        return Err(format!("输出子目录不能是符号链接：{}", dir.display()));
    }
    let path = dir.join(format!("{id}_{suffix}.nc"));
    if path.symlink_metadata().is_ok() {
        if path.is_symlink() || !path.is_file() {
            return Err(format!("目标必须是普通文件：{}", path.display()));
        }
        protect_station_inputs(&path, inputs)?;
        if !overwrite {
            return Err(format!(
                "{}：{}",
                crate::forcing::EXISTING_PRODUCT,
                path.display()
            ));
        }
    }
    crate::sidecar::refuse_writes_into_running_cases(&[&dir, &path])?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("无法创建 {}：{e}", dir.display()))?;
    Ok(path)
}

fn verify_station_forcing(probe: &crate::forcing::Probe) -> Result<(), String> {
    if probe.steps < 2
        || !probe.step_uniform
        || !(probe.step_seconds > 0. && probe.step_seconds <= 3600.)
    {
        return Err("强迫场需要等间隔时间轴，步长不超过一小时 / Invalid forcing cadence".into());
    }
    if [probe.height_v, probe.height_t, probe.height_q]
        .into_iter()
        .any(|v| !v.is_some_and(|h| h.is_finite() && h > 0.))
    {
        return Err("请补充风速、气温和湿度观测高度 / Missing wind, temperature or humidity measurement height".into());
    }
    if probe.slots.len() != 8
        || probe.slots.iter().any(|s| {
            if s.guessed.is_none() {
                !s.optional
            } else {
                s.units.as_deref() != Some(s.wants.as_str())
            }
        })
    {
        return Err(
            "强迫场缺少必要变量或单位不规范 / Missing forcing fields or noncanonical units".into(),
        );
    }
    Ok(())
}

#[tauri::command]
pub async fn publish_station(
    root: String,
    id: String,
    source: String,
    options: StationPublishOptions,
) -> Result<serde_json::Value, String> {
    let task = PreparationToken::new();
    let root = Path::new(&root);
    let input = Path::new(&source);
    if !input.is_absolute() || !input.is_file() {
        return Err(format!("找不到强迫场文件 / Missing forcing file: {source}"));
    }
    let mut inputs = vec![input.canonicalize().map_err(|e| e.to_string())?];
    if let Some(original) = options.original_path.as_deref() {
        inputs.push(
            Path::new(original)
                .canonicalize()
                .map_err(|e| format!("无法检查原始文件 {original}：{e}"))?,
        );
    }
    if let Some(path) = options.gap.rain_reference.as_deref() {
        let gauge = Path::new(path)
            .canonicalize()
            .map_err(|e| format!("无法检查邻站雨量文件 {path}：{e}"))?;
        if inputs
            .iter()
            .any(|source| same_station_file(&gauge, source))
        {
            return Err("邻站雨量文件与本站输入相同 / Choose a different rain gauge".into());
        }
        inputs.push(gauge);
    }
    if let Some(era5) = options
        .gap
        .era5
        .as_deref()
        .map(Path::new)
        .filter(|p| p.is_file())
    {
        inputs.push(
            era5.canonicalize()
                .map_err(|e| format!("无法检查 ERA5-Land 文件 {}：{e}", era5.display()))?,
        );
    }
    let met = station_destination(root, &id, false, &inputs, options.overwrite)?;
    let site = if options.create_site {
        if options.gap.latitude.is_none() || options.gap.longitude.is_none() {
            return Err("制作站点需要经纬度 / Site coordinates required".into());
        }
        validate_rawdata_dir(options.rawdata.as_deref())?;
        Some(station_destination(
            root,
            &id,
            true,
            &inputs,
            options.overwrite,
        )?)
    } else {
        None
    };
    let stage_name = format!(".colm-publish-{}.nc", crate::station_table::staging_nonce());
    let met_stage = met.with_file_name(&stage_name);
    let site_stage = site.as_ref().map(|p| p.with_file_name(&stage_name));
    let met_path = met_stage.display().to_string();
    if met_stage.symlink_metadata().is_ok()
        || site_stage
            .as_ref()
            .is_some_and(|p| p.symlink_metadata().is_ok())
    {
        return Err("临时文件名冲突，请重试".into());
    }
    let result = async {
        task.check()?;
        let report = crate::forcing::repair_forcing(
            source,
            met_path.clone(),
            options.slots,
            options.gap,
            Some(false),
        )
        .await?;
        task.check()?;
        if report.unresolved != 0 {
            return Err(format!(
                "仍有 {} 个未解决的强迫场缺测值 / Unresolved forcing gaps",
                report.unresolved
            ));
        }
        // The CLI writes to a staging file and only it knows which cache files were read.
        for path in std::iter::once(&met).chain(site.as_ref()) {
            protect_station_inputs(path, &report.era5_inputs)?;
        }
        let probe =
            tauri::async_runtime::spawn_blocking(move || crate::forcing::probe_file(&met_path))
                .await
                .map_err(|e| e.to_string())??;
        task.check()?;
        verify_station_forcing(&probe)?;
        let site_report = if let (Some(path), Some(stage)) = (&site, &site_stage) {
            let mut created = make_site(
                stage.display().to_string(),
                report.longitude,
                report.latitude,
                options.landtype,
                options.rawdata,
                options.mode,
                options.crop,
                Some(false),
            )
            .await?;
            created.path = path.display().to_string();
            install_staged(
                [stage.as_path(), met_stage.as_path()],
                [path.as_path(), met.as_path()],
                options.overwrite,
                task,
            )?;
            Some(created)
        } else {
            install_staged(
                [met_stage.as_path()],
                [met.as_path()],
                options.overwrite,
                task,
            )?;
            None
        };
        Ok(serde_json::json!({"site":site_report,"met":met,"report":report}))
    }
    .await;
    let _ = std::fs::remove_file(&met_stage);
    if let Some(path) = site_stage {
        let _ = std::fs::remove_file(path);
    }
    result
}

#[cfg(test)]
fn install_pair(
    staged: [&std::path::Path; 2],
    final_paths: [&std::path::Path; 2],
) -> Result<(), String> {
    if staged[0] == staged[1] || final_paths[0] == final_paths[1] {
        return Err("站点与强迫场必须使用不同文件".into());
    }
    install_staged(staged, final_paths, true, PreparationToken::new())
}

fn install_staged<const N: usize>(
    staged: [&Path; N],
    final_paths: [&Path; N],
    overwrite: bool,
    task: PreparationToken,
) -> Result<(), String> {
    for (source, destination) in staged.iter().zip(final_paths.iter()) {
        if source
            .symlink_metadata()
            .map_err(|error| format!("无法检查 {}：{error}", source.display()))?
            .file_type()
            .is_symlink()
        {
            return Err(format!("待安装产物不能是符号链接：{}", source.display()));
        }
        if !source.is_file() {
            return Err(format!("待安装产物不存在：{}", source.display()));
        }
        if source == destination {
            return Err("待安装产物不能与目标路径相同".into());
        }
        if destination
            .symlink_metadata()
            .map(|meta| meta.file_type().is_symlink())
            .unwrap_or(false)
        {
            return Err(format!("产物目标不能是符号链接：{}", destination.display()));
        }
        if destination.exists() && !destination.is_file() {
            return Err(format!("产物目标不是文件：{}", destination.display()));
        }
        let source_parent = source
            .parent()
            .ok_or_else(|| format!("待安装产物没有父目录：{}", source.display()))?
            .canonicalize()
            .map_err(|error| format!("无法检查 {}：{error}", source.display()))?;
        let destination_parent = destination
            .parent()
            .ok_or_else(|| format!("产物目标没有父目录：{}", destination.display()))?
            .canonicalize()
            .map_err(|error| format!("无法检查 {}：{error}", destination.display()))?;
        if source_parent != destination_parent {
            return Err(format!(
                "待安装产物必须先写在目标目录中：{}",
                source.display()
            ));
        }
    }

    // Commit the pair as one unit once publication starts, including any rollback.
    task.check()?;
    // A competing writer can create either destination after preflight.
    if !overwrite {
        for index in 0..N {
            if let Err(error) = std::fs::hard_link(staged[index], final_paths[index]) {
                for installed in (0..index).rev() {
                    #[cfg(unix)]
                    if !same_station_file(staged[installed], final_paths[installed]) {
                        continue;
                    }
                    if let Err(rollback) = std::fs::remove_file(final_paths[installed]) {
                        return Err(format!(
                            "安装失败：{error}，无法撤销 {}：{rollback}",
                            final_paths[installed].display()
                        ));
                    }
                }
                let reason = if error.kind() == std::io::ErrorKind::AlreadyExists {
                    crate::forcing::EXISTING_PRODUCT
                } else {
                    "无法安全安装产物，请使用支持硬链接的目录"
                };
                return Err(format!(
                    "{reason}：{} ({error})",
                    final_paths[index].display()
                ));
            }
        }
        return Ok(());
    }
    let backups = final_paths.map(|path| {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        (0..)
            .map(|index| {
                path.with_file_name(format!(
                    ".{name}.colm-backup-{}-{index}",
                    std::process::id()
                ))
            })
            .find(|candidate| !candidate.exists())
            .expect("an unused backup filename")
    });
    let mut preserved = [false; N];
    for index in 0..N {
        if final_paths[index].exists() {
            if let Err(error) = std::fs::rename(final_paths[index], &backups[index]) {
                for previous in (0..index).rev().filter(|previous| preserved[*previous]) {
                    let _ = std::fs::rename(&backups[previous], final_paths[previous]);
                }
                return Err(format!(
                    "无法保留旧产物 {}：{error}",
                    final_paths[index].display()
                ));
            }
            preserved[index] = true;
        }
    }

    for index in 0..N {
        if let Err(error) = std::fs::rename(staged[index], final_paths[index]) {
            let mut rollback_errors = Vec::new();
            for installed in (0..index).rev() {
                if let Err(rollback) = std::fs::rename(final_paths[installed], staged[installed]) {
                    rollback_errors.push(rollback.to_string());
                }
            }
            for previous in (0..N).rev().filter(|previous| preserved[*previous]) {
                if let Err(rollback) = std::fs::rename(&backups[previous], final_paths[previous]) {
                    rollback_errors.push(rollback.to_string());
                }
            }
            return Err(format!(
                "无法安装产物 {}：{error}{}",
                final_paths[index].display(),
                if rollback_errors.is_empty() {
                    String::new()
                } else {
                    format!("；回滚失败：{}", rollback_errors.join("；"))
                }
            ));
        }
    }
    for (index, backup) in backups.iter().enumerate() {
        if preserved[index] {
            let _ = std::fs::remove_file(backup);
        }
    }
    Ok(())
}

// Only successful preparation commands can register a product, and only a native
// folder selection can authorize a dataset. Recent-path preferences are untrusted.
struct PreparedFile {
    path: PathBuf,
    metadata: std::fs::Metadata,
    site: bool,
}

static PREPARED: std::sync::Mutex<[Option<PreparedFile>; 2]> = std::sync::Mutex::new([None, None]);
static DATASET_ROOT: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

pub(crate) fn select_dataset_root(path: Option<&str>) {
    *DATASET_ROOT.lock().unwrap() = path
        .and_then(|p| std::fs::canonicalize(p).ok())
        .filter(|p| p.is_dir());
}

pub(crate) fn remember_prepared_file(path: &str, site: bool) -> Result<(), String> {
    let path = Path::new(path);
    // publish_station owns these temporary files and installs them directly.
    if path
        .file_name()
        .is_some_and(|name| name.to_string_lossy().starts_with(".colm-publish-"))
    {
        return Ok(());
    }
    let metadata = path.symlink_metadata().map_err(|e| e.to_string())?;
    if !metadata.is_file() {
        return Err("前处理产物必须是普通文件".into());
    }
    let path = path.canonicalize().map_err(|e| e.to_string())?;
    let mut products = PREPARED.lock().unwrap();
    let other = &mut products[(!site) as usize];
    if other.as_ref().is_some_and(|previous| previous.path == path) {
        *other = None;
    }
    products[site as usize] = Some(PreparedFile {
        path,
        metadata,
        site,
    });
    Ok(())
}

fn authorized_product(source: &Path, file: &std::fs::File) -> Result<bool, String> {
    let path = source.canonicalize().map_err(|e| e.to_string())?;
    let metadata = file.metadata().map_err(|e| e.to_string())?;
    let products = PREPARED.lock().unwrap();
    let product = products
        .iter()
        .flatten()
        .find(|p| p.path == path)
        .ok_or("请选择本次前处理生成的产物")?;
    let original = &product.metadata;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (original.dev(), original.ino()) != (metadata.dev(), metadata.ino()) {
            return Err("前处理产物已被替换，请重新生成".into());
        }
    }
    if metadata.len() != original.len() || metadata.modified().ok() != original.modified().ok() {
        return Err("前处理产物已修改，请重新生成".into());
    }
    Ok(product.site)
}

fn authorized_destination(
    destination: &Path,
    site: bool,
    source: &Path,
) -> Result<PathBuf, String> {
    let root = DATASET_ROOT
        .lock()
        .unwrap()
        .clone()
        .ok_or("请先选择数据集目录")?;
    let (dir, suffix) = if site {
        ("Sitedata", "_site.nc")
    } else {
        ("Forcing", "_Met.nc")
    };
    let parent = destination.parent().ok_or("无效的产物路径")?;
    if parent.file_name() != Some(std::ffi::OsStr::new(dir))
        || parent.parent().and_then(|p| p.canonicalize().ok()).as_ref() != Some(&root)
    {
        return Err("产物目标必须位于所选数据集目录".into());
    }
    let id = destination
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_suffix(suffix))
        .ok_or("产物文件名与类型不匹配")?;
    let source = source
        .canonicalize()
        .map_err(|e| format!("无法检查待安装产物：{e}"))?;
    station_destination(&root, id, site, &[source], true)
}

/// 单个前处理产物安装到数据集目录（站点模式只产 `Sitedata/<X>_site.nc`，强迫场另一次
/// 转换只产 `Forcing/<X>_Met.nc`，无法总是凑成一对）。复制到目标目录的隐藏临时文件后
/// 原子替换；`overwrite=false` 时目标已存在直接拒绝，由前端确认后重试（D-06 残留）。
#[tauri::command]
pub fn install_prepared_file(
    source: String,
    destination: String,
    overwrite: Option<bool>,
) -> Result<(), String> {
    install_prepared_file_with_link(source, destination, overwrite, |source, destination| {
        std::fs::hard_link(source, destination)
    })
}

fn install_prepared_file_with_link(
    source: String,
    destination: String,
    overwrite: Option<bool>,
    link: impl FnOnce(&std::path::Path, &std::path::Path) -> std::io::Result<()>,
) -> Result<(), String> {
    use std::io::ErrorKind;
    let source = std::path::Path::new(&source);
    let destination = std::path::Path::new(&destination);
    let metadata = source
        .symlink_metadata()
        .map_err(|error| format!("无法检查待安装产物 {}：{error}", source.display()))?;
    if metadata.file_type().is_symlink() {
        return Err(format!("待安装产物不能是符号链接：{}", source.display()));
    }
    if !source.is_file() {
        return Err(format!("待安装产物不存在：{}", source.display()));
    }
    let mut input = std::fs::File::open(source).map_err(|e| e.to_string())?;
    let site = authorized_product(source, &input)?;
    let destination = &authorized_destination(destination, site, source)?;
    if destination.exists() && overwrite != Some(true) {
        return Err(format!(
            "目标文件已存在，未覆盖：{} / destination already exists; overwrite was not confirmed: {}",
            destination.display(),
            destination.display()
        ));
    }
    let parent = destination
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .ok_or_else(|| format!("产物目标没有父目录：{}", destination.display()))?;
    let name = destination
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "prepared.nc".into());
    let staged = parent.join(format!(
        ".{name}.colm-install-{}",
        crate::station_table::staging_nonce()
    ));
    let mut output = std::fs::File::create_new(&staged).map_err(|e| e.to_string())?;
    let copied = std::io::copy(&mut input, &mut output);
    drop(output);
    if let Err(error) = copied {
        let _ = std::fs::remove_file(&staged);
        return Err(format!(
            "无法复制 {} 到 {}：{error}",
            source.display(),
            staged.display()
        ));
    }
    let result = if overwrite == Some(true) {
        std::fs::rename(&staged, destination)
            .map_err(|error| format!("无法替换 {}：{error}", destination.display()))
    } else {
        match link(&staged, destination) {
            Ok(()) => {
                // 目标已指向临时文件的 inode；临时名删掉不影响产物。
                let _ = std::fs::remove_file(&staged);
                Ok(())
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => Err(format!(
                "目标文件已存在，未覆盖：{} / destination already exists; overwrite was not confirmed: {}",
                destination.display(),
                destination.display()
            )),
            // rename 会覆盖检查后才出现的文件；无法原子地禁止覆盖时必须拒绝发布。
            Err(error) => Err(format!(
                "无法安全安装到 {}，未覆盖目标文件：{error} / Cannot install without risking an overwrite at {}; choose a filesystem supporting hard links",
                destination.display(), destination.display()
            )),
        }
    };
    if result.is_err() {
        let _ = std::fs::remove_file(&staged);
    }
    result
}

#[cfg(test)]
#[path = "sitedata_tests.rs"]
mod sitedata_tests;
