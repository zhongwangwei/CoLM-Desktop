//! NetCDF sidecar restart serialization and companion diagnostic history output for CDR / ERW.
//!
//! Keeps all standard CoLM restart files, history files, and history sidecars bitwise untouched
//! when CDR is inactive, while providing:
//! - Independent NetCDF restart sidecars (`<case>_cdr_restart_<stamp>_<block>.nc` for land and
//!   `<case>_cdr_restart_gridriver_<stamp>_lc<year>.nc` for river) with exact bitwise `f64`
//!   round-tripping of prognostic ERW soil, PSD bin, BGC coupling, and river CDR states;
//! - Companion NetCDF history files (`<case>_cdr_hist_<suffix>.nc`) emitting all 18 CDR
//!   diagnostics (`CDR_SOIL_*`, `CDR_DISS_RATE`, `CDR_NET_SOIL_CO2`, `CDR_LEACH_*`,
//!   `CDR_NOX_FLUX`, `CDR_NH3_FRAC`, `CDR_RIV_*`, `CDR_OCEAN_*`) aligned to CoLM's
//!   `ScheduledRecord` cadence.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use anyhow::{ensure, Context, Result};
use colm_core::cdr::{
    BgcCdrDiagnostics, ErwLayerState, ErwPatchState, ErwStepFluxes, PsdBinState, RiverCdrState,
    SOIL_LAYERS,
};
use colm_core::{is_leap_year, CalendarTime, StandardLctSnowSoilState};
use colm_hist::schedule::{
    schedule_records, tick_seconds, HistoryFrequency, ScheduledRecord, SimulationWindow,
};

use crate::assembly::StandardLctRestartTemplate;
use crate::{HistoryWindowSpec, PointRuntimeConfig};

/// NetCDF CDR restart sidecar schema version (`docs/design-cdr.md` §8.2).
pub const CDR_RESTART_SCHEMA_VERSION: i32 = 2;

/// CF fill value for unpopulated CDR history slots.
const CDR_FILL_VALUE: f64 = colm_core::MISSING;

/// Global NetCDF attribute binding main land/river restarts to their CDR sidecars.
pub const CDR_CHECKPOINT_ID_ATTR: &str = "cdr_checkpoint_id";

/// Global NetCDF attribute binding each restart and sidecar to its specific domain member.
pub const CDR_CHECKPOINT_MEMBER_ATTR: &str = "cdr_checkpoint_member";

/// Global NetCDF attribute recording whether an open CDR history window sidecar was written.
pub const CDR_HIST_WINDOW_OPEN_ATTR: &str = "cdr_hist_window_open";

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Generate a unique checkpoint identifier shared between a main restart and its CDR sidecars.
pub fn new_cdr_checkpoint_id() -> String {
    let nanos = SystemTime::UNIX_EPOCH
        .elapsed()
        .map_or(0_u128, |d| d.as_nanos());
    let pid = std::process::id();
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{nanos:016x}-{pid:08x}-{seq:08x}")
}

/// Derive canonical per-member checkpoint identity for a land restart file.
pub fn land_checkpoint_member(restart_path: &Path) -> Result<String> {
    let name = restart_path
        .file_name()
        .and_then(|n| n.to_str())
        .context("land restart path has no valid UTF-8 filename")?;
    Ok(format!("land:{name}"))
}

/// Derive canonical per-member checkpoint identity for a river restart file.
pub fn river_checkpoint_member(river_restart: &Path) -> Result<String> {
    let name = river_restart
        .file_name()
        .and_then(|n| n.to_str())
        .context("river restart path has no valid UTF-8 filename")?;
    Ok(format!("river:{name}"))
}

/// Stamp `cdr_checkpoint_id` onto a finalized main land or river NetCDF restart file.
pub fn stamp_restart_checkpoint_id(restart_path: &Path, checkpoint_id: &str) -> Result<()> {
    let mut file = netcdf::append(restart_path).with_context(|| {
        format!(
            "cannot open restart {} to stamp {CDR_CHECKPOINT_ID_ATTR}",
            restart_path.display()
        )
    })?;
    file.add_attribute(CDR_CHECKPOINT_ID_ATTR, checkpoint_id)
        .with_context(|| {
            format!(
                "cannot stamp {CDR_CHECKPOINT_ID_ATTR} onto {}",
                restart_path.display()
            )
        })?;
    file.close().with_context(|| {
        format!(
            "cannot close restart {} after stamping {CDR_CHECKPOINT_ID_ATTR}",
            restart_path.display()
        )
    })?;
    Ok(())
}

/// Stamp `cdr_checkpoint_id`, `cdr_checkpoint_member`, and `cdr_hist_window_open` onto a
/// finalized main restart file.
pub fn stamp_restart_cdr_checkpoint(
    restart_path: &Path,
    checkpoint_id: &str,
    checkpoint_member: &str,
    hist_window_open: bool,
) -> Result<()> {
    let mut file = netcdf::append(restart_path).with_context(|| {
        format!(
            "cannot open restart {} to stamp {CDR_CHECKPOINT_ID_ATTR}",
            restart_path.display()
        )
    })?;
    file.add_attribute(CDR_CHECKPOINT_ID_ATTR, checkpoint_id)
        .with_context(|| {
            format!(
                "cannot stamp {CDR_CHECKPOINT_ID_ATTR} onto {}",
                restart_path.display()
            )
        })?;
    file.add_attribute(CDR_CHECKPOINT_MEMBER_ATTR, checkpoint_member)
        .with_context(|| {
            format!(
                "cannot stamp {CDR_CHECKPOINT_MEMBER_ATTR} onto {}",
                restart_path.display()
            )
        })?;
    file.add_attribute(CDR_HIST_WINDOW_OPEN_ATTR, i32::from(hist_window_open))
        .with_context(|| {
            format!(
                "cannot stamp {CDR_HIST_WINDOW_OPEN_ATTR} onto {}",
                restart_path.display()
            )
        })?;
    file.close().with_context(|| {
        format!(
            "cannot close restart {} after stamping CDR checkpoint attributes",
            restart_path.display()
        )
    })?;
    Ok(())
}

/// Read `cdr_checkpoint_id` global attribute from a main restart or CDR sidecar NetCDF file.
pub fn read_restart_checkpoint_id(path: &Path) -> Result<Option<String>> {
    let file =
        netcdf::open(path).with_context(|| format!("cannot open restart {}", path.display()))?;
    read_checkpoint_id_attr(&file, path)
}

/// Read `cdr_checkpoint_member` global attribute from a main restart or CDR sidecar NetCDF file.
pub fn read_restart_checkpoint_member(path: &Path) -> Result<Option<String>> {
    let file =
        netcdf::open(path).with_context(|| format!("cannot open restart {}", path.display()))?;
    read_checkpoint_member_attr(&file, path)
}

fn read_checkpoint_member_attr(file: &netcdf::File, path: &Path) -> Result<Option<String>> {
    let Some(attr) = file.attribute(CDR_CHECKPOINT_MEMBER_ATTR) else {
        return Ok(None);
    };
    match attr.value()? {
        netcdf::AttributeValue::Str(s) => Ok((!s.trim().is_empty()).then_some(s)),
        other => anyhow::bail!(
            "unexpected {CDR_CHECKPOINT_MEMBER_ATTR} attribute type in {}: {other:?}",
            path.display()
        ),
    }
}

/// Read `cdr_hist_window_open` global attribute from a main restart file (`None` on legacy files).
pub fn read_restart_cdr_hist_window_open(path: &Path) -> Result<Option<bool>> {
    let file =
        netcdf::open(path).with_context(|| format!("cannot open restart {}", path.display()))?;
    let Some(attr) = file.attribute(CDR_HIST_WINDOW_OPEN_ATTR) else {
        return Ok(None);
    };
    match attr.value()? {
        netcdf::AttributeValue::Int(v) => Ok(Some(v != 0)),
        netcdf::AttributeValue::Short(v) => Ok(Some(v != 0)),
        netcdf::AttributeValue::Longlong(v) => Ok(Some(v != 0)),
        netcdf::AttributeValue::Schar(v) => Ok(Some(v != 0)),
        netcdf::AttributeValue::Uchar(v) => Ok(Some(v != 0)),
        netcdf::AttributeValue::Uint(v) => Ok(Some(v != 0)),
        other => anyhow::bail!(
            "unexpected {CDR_HIST_WINDOW_OPEN_ATTR} attribute type in {}: {other:?}",
            path.display()
        ),
    }
}

fn read_checkpoint_id_attr(file: &netcdf::File, path: &Path) -> Result<Option<String>> {
    let Some(attr) = file.attribute(CDR_CHECKPOINT_ID_ATTR) else {
        return Ok(None);
    };
    match attr.value()? {
        netcdf::AttributeValue::Str(s) => Ok((!s.trim().is_empty()).then_some(s)),
        other => anyhow::bail!(
            "unexpected {CDR_CHECKPOINT_ID_ATTR} attribute type in {}: {other:?}",
            path.display()
        ),
    }
}

fn atomic_temp_path(target: &Path, tag: &str) -> PathBuf {
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let base = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("cdr_tmp");
    target.with_file_name(format!(".{base}.{tag}.{pid}.{seq}.tmp"))
}

/// Ordered feedstock & PSD metadata serialized inside CDR land restart sidecars to prevent
/// silent mineral/bin-count mismatches when resuming.
#[derive(Debug, Clone, PartialEq)]
pub struct CdrRestartMeta {
    pub mineral_names: Vec<String>,
    pub n_bins: usize,
    pub psd_radii_m: Vec<f64>,
    pub psd_fractions: Vec<f64>,
}

/// Companion river CDR state serialized into river restart sidecars.
#[derive(Debug, Clone, PartialEq)]
pub struct CdrRiverRestartState {
    pub state: RiverCdrState,
    pub air_temp_k: Vec<f64>,
    pub atm_pco2_atm: f64,
}

/// Complete deserialized contents of a CDR NetCDF restart sidecar.
#[derive(Debug, Clone, PartialEq)]
pub struct CdrRestartData {
    pub land: Option<Vec<Option<ErwPatchState>>>,
    pub river: Option<CdrRiverRestartState>,
    pub meta: Option<CdrRestartMeta>,
    pub checkpoint_id: Option<String>,
    pub checkpoint_member: Option<String>,
}

/// Partial open-window accumulator snapshot persisted beside periodic/final restarts so
/// interrupted months/days resume without losing or skewing buffered CDR diagnostics.
#[derive(Debug, Clone, PartialEq)]
pub struct CdrHistoryWindowSnapshot {
    pub steps: usize,
    pub elapsed_s: f64,
    pub n_patches: usize,
    pub active_patch_mask: Vec<bool>,
    pub soil_ph_pw: Vec<f64>,
    pub soil_ph_lab: Vec<f64>,
    pub soil_pco2: Vec<f64>,
    pub rock_mass: Vec<f64>,
    pub applied_rock_cum: Vec<f64>,
    pub soil_sic: Vec<f64>,
    pub soil_amsi: Vec<f64>,
    pub nox_flux_layer: Vec<f64>,
    pub nox_flux_col: Vec<f64>,
    pub nh3_frac: Vec<f64>,
    pub diss_rate: Vec<f64>,
    pub net_soil_co2: Vec<f64>,
    pub leach_ta: Vec<f64>,
    pub leach_dic: Vec<f64>,
    pub n_river_cells: usize,
    pub riv_steps: usize,
    pub riv_ph: Vec<f64>,
    pub riv_omega_cal: Vec<f64>,
    pub riv_baseline_set: bool,
    pub base_degas_cum: f64,
    pub base_precip_cum: f64,
    pub base_ocean_ta_cum: f64,
    pub base_ocean_cdr_cum: f64,
    pub cur_degas_cum: f64,
    pub cur_precip_cum: f64,
    pub cur_ocean_ta_cum: f64,
    pub cur_ocean_cdr_cum: f64,
    pub provisional_record: Option<(String, i32)>,
    pub checkpoint_id: Option<String>,
}

/// Borrowed per-patch snapshot consumed by [`CdrHistoryAccumulator::push_snapshots`].
#[derive(Debug, Clone, Copy)]
pub struct CdrPatchHistorySnapshot<'a> {
    pub soil_dz_m: [f64; SOIL_LAYERS],
    pub erw: Option<&'a ErwPatchState>,
    pub material_step: Option<&'a [colm_core::material::MaterialStep]>,
}

/// Derive the land CDR restart sidecar path from a standard CoLM land restart path.
///
/// Converts `<case>_restart_<stamp>_<block>.nc` to `<case>_cdr_restart_<stamp>_<block>.nc`.
/// If the filename does not contain `_restart_`, falls back to `<stem>_cdr_restart.nc`.
pub fn cdr_restart_sidecar_path(restart: &Path) -> Result<PathBuf> {
    let name = restart
        .file_name()
        .and_then(|n| n.to_str())
        .context("CDR restart path has no valid UTF-8 filename")?;
    let sidecar_name = if name.contains("_restart_") {
        name.replacen("_restart_", "_cdr_restart_", 1)
    } else if let Some(stem) = name.strip_suffix(".nc") {
        format!("{stem}_cdr_restart.nc")
    } else {
        format!("{name}_cdr_restart.nc")
    };
    Ok(restart.with_file_name(sidecar_name))
}

/// Derive the river CDR restart sidecar path from a standard CoLM grid river restart path.
///
/// Converts `<case>_restart_gridriver_<stamp>_lc<year>.nc` to
/// `<case>_cdr_restart_gridriver_<stamp>_lc<year>.nc`.
pub fn cdr_river_restart_sidecar_path(river_restart: &Path) -> Result<PathBuf> {
    let name = river_restart
        .file_name()
        .and_then(|n| n.to_str())
        .context("river CDR restart path has no valid UTF-8 filename")?;
    let sidecar_name = if name.contains("_restart_gridriver_") {
        name.replacen("_restart_gridriver_", "_cdr_restart_gridriver_", 1)
    } else if name.contains("_restart_") {
        name.replacen("_restart_", "_cdr_restart_gridriver_", 1)
    } else if let Some(stem) = name.strip_suffix(".nc") {
        format!("{stem}_cdr_restart_gridriver.nc")
    } else {
        format!("{name}_cdr_restart_gridriver.nc")
    };
    Ok(river_restart.with_file_name(sidecar_name))
}

/// Companion CDR history file path (`<dir>/<stem>_cdr_hist_<suffix>.nc`).
pub fn cdr_history_path(directory: &Path, stem: &str, suffix: &str) -> PathBuf {
    directory.join(format!("{stem}_cdr_hist_{suffix}.nc"))
}

/// Derive the open CDR history accumulator restart sidecar path from a standard land restart path.
pub fn cdr_hist_restart_sidecar_path(restart: &Path) -> Result<PathBuf> {
    let name = restart
        .file_name()
        .and_then(|n| n.to_str())
        .context("CDR history restart path has no valid UTF-8 filename")?;
    let sidecar_name = if name.contains("_restart_") {
        name.replacen("_restart_", "_cdr_hist_restart_", 1)
    } else if let Some(stem) = name.strip_suffix(".nc") {
        format!("{stem}_cdr_hist_restart.nc")
    } else {
        format!("{name}_cdr_hist_restart.nc")
    };
    Ok(restart.with_file_name(sidecar_name))
}

/// Write an independent CDR NetCDF restart sidecar containing land and/or river ERW state
/// atomically via a temporary sibling file and optional shared `checkpoint_id`.
///
/// Never creates 0-length NetCDF dimensions (since NetCDF interprets dimension size 0 as
/// unlimited). All floating-point fields are written verbatim as IEEE-754 `f64` for bitwise
/// restart reproducibility.
pub fn write_cdr_restart(
    path: &Path,
    land: Option<&[Option<ErwPatchState>]>,
    river: Option<&CdrRiverRestartState>,
    meta: Option<&CdrRestartMeta>,
    checkpoint_id: Option<&str>,
) -> Result<()> {
    write_cdr_restart_with_member(path, land, river, meta, checkpoint_id, None)
}

/// Write an independent CDR NetCDF restart sidecar atomically with optional shared `checkpoint_id`
/// and per-member `checkpoint_member` identity.
pub fn write_cdr_restart_with_member(
    path: &Path,
    land: Option<&[Option<ErwPatchState>]>,
    river: Option<&CdrRiverRestartState>,
    meta: Option<&CdrRestartMeta>,
    checkpoint_id: Option<&str>,
    checkpoint_member: Option<&str>,
) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("cannot create {}", parent.display()))?;
        }
    }
    let tmp_path = atomic_temp_path(path, "cdr_restart");
    let res = (|| -> Result<()> {
        let mut file = netcdf::create(&tmp_path)
            .with_context(|| format!("cannot create CDR restart {}", tmp_path.display()))?;
        file.add_attribute("cdr_restart_schema_version", CDR_RESTART_SCHEMA_VERSION)?;
        if let Some(id) = checkpoint_id {
            file.add_attribute(CDR_CHECKPOINT_ID_ATTR, id)?;
        }
        if let Some(member) = checkpoint_member {
            file.add_attribute(CDR_CHECKPOINT_MEMBER_ATTR, member)?;
        }

        let write_land = land.is_some_and(|patches| !patches.is_empty());
        let write_river = river.is_some();
        file.add_variable::<i32>("has_land", &[])?
            .put_values(&[i32::from(write_land)], ..)?;
        file.add_variable::<i32>("has_river", &[])?
            .put_values(&[i32::from(write_river)], ..)?;

        if let Some(m) = meta {
            file.add_attribute("cdr_mineral_names", m.mineral_names.join(","))?;
            file.add_variable::<i32>("cdr_n_bins", &[])?.put_values(
                &[i32::try_from(m.n_bins).context("cdr_n_bins overflow")?],
                ..,
            )?;
            if !m.psd_radii_m.is_empty() {
                file.add_dimension("cdr_psd_bin", m.psd_radii_m.len())?;
                file.add_variable::<f64>("psd_template_radius_m", &["cdr_psd_bin"])?
                    .put_values(&m.psd_radii_m, ..)?;
                file.add_variable::<f64>("psd_template_fraction", &["cdr_psd_bin"])?
                    .put_values(&m.psd_fractions, ..)?;
            }
        }

        if let Some(patches) = land.filter(|p| !p.is_empty()) {
            write_land_restart_section(&mut file, patches)?;
        }
        if let Some(riv) = river {
            write_river_restart_section(&mut file, riv)?;
        }

        file.close()
            .with_context(|| format!("cannot close CDR restart {}", tmp_path.display()))?;
        std::fs::rename(&tmp_path, path)
            .with_context(|| format!("cannot replace CDR restart {}", path.display()))?;
        Ok(())
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp_path);
    }
    res
}

/// Read a CDR NetCDF restart sidecar written by [`write_cdr_restart`].
pub fn read_cdr_restart(path: &Path) -> Result<CdrRestartData> {
    let file = netcdf::open(path)
        .with_context(|| format!("cannot open CDR restart {}", path.display()))?;
    let schema = file
        .attribute("cdr_restart_schema_version")
        .context("CDR restart missing cdr_restart_schema_version attribute")?
        .value()?;
    let version = match schema {
        netcdf::AttributeValue::Int(v) => v,
        other => anyhow::bail!("unexpected cdr_restart_schema_version attribute type: {other:?}"),
    };
    ensure!(
        version == CDR_RESTART_SCHEMA_VERSION,
        "unsupported CDR restart schema version {version} in {} (expected {CDR_RESTART_SCHEMA_VERSION}; v1 sidecars lack feedstock/PSD identity metadata and cannot be safely resumed)",
        path.display()
    );
    let checkpoint_id = read_checkpoint_id_attr(&file, path)?;
    let checkpoint_member = read_checkpoint_member_attr(&file, path)?;

    let has_land = read_scalar_i32(&file, "has_land")? != 0;
    let has_river = read_scalar_i32(&file, "has_river")? != 0;

    let meta = if file.variable("cdr_n_bins").is_some() {
        let n_bins = usize::try_from(read_scalar_i32(&file, "cdr_n_bins")?)
            .context("negative cdr_n_bins in CDR restart")?;
        let names_str = match file
            .attribute("cdr_mineral_names")
            .context("CDR restart missing cdr_mineral_names attribute")?
            .value()?
        {
            netcdf::AttributeValue::Str(s) => s,
            other => anyhow::bail!("unexpected cdr_mineral_names type: {other:?}"),
        };
        let mineral_names: Vec<String> = if names_str.is_empty() {
            Vec::new()
        } else {
            names_str.split(',').map(str::to_owned).collect()
        };
        let (psd_radii_m, psd_fractions) =
            if n_bins > 0 && file.variable("psd_template_radius_m").is_some() {
                (
                    read_vec_f64(&file, "psd_template_radius_m", n_bins)?,
                    read_vec_f64(&file, "psd_template_fraction", n_bins)?,
                )
            } else {
                (Vec::new(), Vec::new())
            };
        Some(CdrRestartMeta {
            mineral_names,
            n_bins,
            psd_radii_m,
            psd_fractions,
        })
    } else {
        None
    };

    let land = if has_land {
        ensure!(
            meta.is_some(),
            "CDR restart {} (v{version}) is missing required feedstock/PSD metadata",
            path.display()
        );
        Some(read_land_restart_section(&file)?)
    } else {
        None
    };
    let river = if has_river {
        Some(read_river_restart_section(&file)?)
    } else {
        None
    };

    Ok(CdrRestartData {
        land,
        river,
        meta,
        checkpoint_id,
        checkpoint_member,
    })
}

fn write_land_restart_section(
    file: &mut netcdf::FileMut,
    patches: &[Option<ErwPatchState>],
) -> Result<()> {
    let n_patches = patches.len();
    let bins_per_layer = patches
        .iter()
        .flatten()
        .next()
        .and_then(|st| st.layers.first())
        .map_or(0, |layer| layer.bins.len());

    for patch in patches.iter().flatten() {
        ensure!(
            patch.layers.len() == SOIL_LAYERS,
            "CDR restart land patch has {} layers, expected {SOIL_LAYERS}",
            patch.layers.len()
        );
        for layer in &patch.layers {
            ensure!(
                layer.bins.len() == bins_per_layer,
                "CDR restart inhomogeneous PSD bin count {} vs {bins_per_layer}",
                layer.bins.len()
            );
        }
    }

    file.add_dimension("patch", n_patches)?;
    file.add_dimension("soil_layer", SOIL_LAYERS)?;
    file.add_variable::<i32>("bins_per_layer", &[])?
        .put_values(
            &[i32::try_from(bins_per_layer).context("bins_per_layer overflow")?],
            ..,
        )?;

    let patch_active: Vec<i32> = patches.iter().map(|p| i32::from(p.is_some())).collect();
    file.add_variable::<i32>("patch_active", &["patch"])?
        .put_values(&patch_active, ..)?;

    let mut applied = vec![0.0_f64; n_patches];
    let mut dissolved = vec![0.0_f64; n_patches];
    let mut cdr_cum = vec![0.0_f64; n_patches];
    let mut flux_diss = vec![0.0_f64; n_patches];
    let mut flux_cdr = vec![0.0_f64; n_patches];
    let mut flux_sic = vec![0.0_f64; n_patches];
    let mut flux_amsi = vec![0.0_f64; n_patches];
    let mut flux_nit = vec![0.0_f64; n_patches];
    let mut flux_merr = vec![0.0_f64; n_patches];
    let mut flux_cerr = vec![0.0_f64; n_patches];
    let mut base_aq = vec![0.0_f64; n_patches * 6];

    let pl = n_patches * SOIL_LAYERS;
    let mut base_ph = vec![0.0_f64; pl];
    let mut base_div = vec![0.0_f64; pl];
    let mut ph_pw = vec![0.0_f64; pl];
    let mut ph_lab = vec![0.0_f64; pl];
    let mut pco2 = vec![0.0_f64; pl];
    let mut cec = vec![0.0_f64; pl];
    let mut appelo = vec![0.0_f64; pl];
    let mut exch_ca = vec![0.0_f64; pl];
    let mut exch_mg = vec![0.0_f64; pl];
    let mut exch_nak = vec![0.0_f64; pl];
    let mut exch_al = vec![0.0_f64; pl];
    let mut exch_h = vec![0.0_f64; pl];
    let mut soil_sic = vec![0.0_f64; pl];
    let mut soil_amsi = vec![0.0_f64; pl];
    let mut beerling_ta = vec![0.0_f64; pl];

    let mut bgc_knitr = vec![1.0_f64; pl];
    let mut bgc_denit = vec![1.0_f64; pl];
    let mut bgc_n2n2o = vec![1.0_f64; pl];
    let mut bgc_nox_rat = vec![0.0_f64; pl];
    let mut bgc_fnox = vec![0.0_f64; pl];
    let mut bgc_nh3 = vec![0.0_f64; pl];
    let mut bgc_dph = vec![1.0_f64; pl];
    let mut bgc_dca = vec![1.0_f64; pl];

    let plb = pl * bins_per_layer;
    let mut bin_radius = vec![0.0_f64; plb];
    let mut bin_count = vec![0.0_f64; plb];
    let mut bin_mass = vec![0.0_f64; plb];

    for (p_idx, maybe_patch) in patches.iter().enumerate() {
        let Some(patch) = maybe_patch else {
            continue;
        };
        applied[p_idx] = patch.applied_rock_cum_kg_m2;
        dissolved[p_idx] = patch.dissolved_rock_cum_kg_m2;
        cdr_cum[p_idx] = patch.cdr_soil_cum_mol_m2;
        flux_diss[p_idx] = patch.last_fluxes.dissolution_kg_m2_s;
        flux_cdr[p_idx] = patch.last_fluxes.cdr_soil_mol_m2_s;
        flux_sic[p_idx] = patch.last_fluxes.sic_precip_mol_m2_s;
        flux_amsi[p_idx] = patch.last_fluxes.amsi_precip_mol_m2_s;
        flux_nit[p_idx] = patch.last_fluxes.nitrif_acid_molc_m2_s;
        flux_merr[p_idx] = patch.last_fluxes.mass_balance_err_kg_m2;
        flux_cerr[p_idx] = patch.last_fluxes.cation_balance_err_molc_m2;
        base_aq[p_idx * 6..(p_idx + 1) * 6].copy_from_slice(&patch.baseline_aq_conc_mol_l);

        for j in 0..SOIL_LAYERS {
            let slot = p_idx * SOIL_LAYERS + j;
            base_ph[slot] = patch.baseline_soil_ph_pw[j];
            base_div[slot] = patch.baseline_divalent_mol_l[j];

            let layer = &patch.layers[j];
            ph_pw[slot] = layer.soil_ph_pw;
            ph_lab[slot] = layer.soil_ph_lab;
            pco2[slot] = layer.pco2_atm;
            cec[slot] = layer.cec_molc_m2;
            appelo[slot] = layer.appelo_alpha;
            exch_ca[slot] = layer.exch_ca_molc_m2;
            exch_mg[slot] = layer.exch_mg_molc_m2;
            exch_nak[slot] = layer.exch_nak_molc_m2;
            exch_al[slot] = layer.exch_al_molc_m2;
            exch_h[slot] = layer.exch_h_molc_m2;
            soil_sic[slot] = layer.soil_sic_mol_m2;
            soil_amsi[slot] = layer.soil_amsi_mol_m2;
            beerling_ta[slot] = layer.beerling_ta_offset_mol_l;

            let diag = &patch.last_bgc_diag;
            bgc_knitr[slot] = diag.k_nitr_ph_vr.get(j).copied().unwrap_or(1.0);
            bgc_denit[slot] = diag.fr_ph_denit_vr.get(j).copied().unwrap_or(1.0);
            bgc_n2n2o[slot] = diag.fr_ph_n2_n2o_vr.get(j).copied().unwrap_or(1.0);
            bgc_nox_rat[slot] = diag.nox_n2o_ratio_vr.get(j).copied().unwrap_or(0.0);
            bgc_fnox[slot] = diag.f_nox_vr.get(j).copied().unwrap_or(0.0);
            bgc_nh3[slot] = diag.nh3_volat_frac_vr.get(j).copied().unwrap_or(0.0);
            bgc_dph[slot] = diag.decomp_ph_scalar_vr.get(j).copied().unwrap_or(1.0);
            bgc_dca[slot] = diag.decomp_ca_stab_scalar_vr.get(j).copied().unwrap_or(1.0);

            for (b_idx, bin) in layer.bins.iter().enumerate() {
                let b_slot = slot * bins_per_layer + b_idx;
                bin_radius[b_slot] = bin.radius_m;
                bin_count[b_slot] = bin.count_per_m2;
                bin_mass[b_slot] = bin.mass_kg_m2;
            }
        }
    }

    file.add_dimension("cdr_solute", 6)?;
    file.add_variable::<f64>("baseline_aq_conc_mol_l", &["patch", "cdr_solute"])?
        .put_values(&base_aq, ..)?;

    for (name, data) in [
        ("applied_rock_cum_kg_m2", &applied),
        ("dissolved_rock_cum_kg_m2", &dissolved),
        ("cdr_soil_cum_mol_m2", &cdr_cum),
        ("last_flux_dissolution_kg_m2_s", &flux_diss),
        ("last_flux_cdr_soil_mol_m2_s", &flux_cdr),
        ("last_flux_sic_precip_mol_m2_s", &flux_sic),
        ("last_flux_amsi_precip_mol_m2_s", &flux_amsi),
        ("last_flux_nitrif_acid_molc_m2_s", &flux_nit),
        ("last_flux_mass_balance_err_kg_m2", &flux_merr),
        ("last_flux_cation_balance_err_molc_m2", &flux_cerr),
    ] {
        file.add_variable::<f64>(name, &["patch"])?
            .put_values(data, ..)?;
    }

    for (name, data) in [
        ("baseline_soil_ph_pw", &base_ph),
        ("baseline_divalent_mol_l", &base_div),
        ("soil_ph_pw", &ph_pw),
        ("soil_ph_lab", &ph_lab),
        ("pco2_atm", &pco2),
        ("cec_molc_m2", &cec),
        ("appelo_alpha", &appelo),
        ("exch_ca_molc_m2", &exch_ca),
        ("exch_mg_molc_m2", &exch_mg),
        ("exch_nak_molc_m2", &exch_nak),
        ("exch_al_molc_m2", &exch_al),
        ("exch_h_molc_m2", &exch_h),
        ("soil_sic_mol_m2", &soil_sic),
        ("soil_amsi_mol_m2", &soil_amsi),
        ("beerling_ta_offset_mol_l", &beerling_ta),
        ("bgc_k_nitr_ph_vr", &bgc_knitr),
        ("bgc_fr_ph_denit_vr", &bgc_denit),
        ("bgc_fr_ph_n2_n2o_vr", &bgc_n2n2o),
        ("bgc_nox_n2o_ratio_vr", &bgc_nox_rat),
        ("bgc_f_nox_vr", &bgc_fnox),
        ("bgc_nh3_volat_frac_vr", &bgc_nh3),
        ("bgc_decomp_ph_scalar_vr", &bgc_dph),
        ("bgc_decomp_ca_stab_scalar_vr", &bgc_dca),
    ] {
        file.add_variable::<f64>(name, &["patch", "soil_layer"])?
            .put_values(data, ..)?;
    }

    if bins_per_layer > 0 {
        file.add_dimension("psd_bin_total", bins_per_layer)?;
        for (name, data) in [
            ("bin_radius_m", &bin_radius),
            ("bin_count_per_m2", &bin_count),
            ("bin_mass_kg_m2", &bin_mass),
        ] {
            file.add_variable::<f64>(name, &["patch", "soil_layer", "psd_bin_total"])?
                .put_values(data, ..)?;
        }
    }
    Ok(())
}

fn read_land_restart_section(file: &netcdf::File) -> Result<Vec<Option<ErwPatchState>>> {
    let n_patches = file
        .dimension("patch")
        .context("CDR land restart missing patch dimension")?
        .len();
    let n_layers = file
        .dimension("soil_layer")
        .context("CDR land restart missing soil_layer dimension")?
        .len();
    ensure!(
        n_layers == SOIL_LAYERS,
        "CDR land restart soil_layer={n_layers}, expected {SOIL_LAYERS}"
    );
    let bins_per_layer = usize::try_from(read_scalar_i32(file, "bins_per_layer")?)
        .context("negative bins_per_layer in CDR restart")?;

    let patch_active = read_vec_i32(file, "patch_active", n_patches)?;
    let applied = read_vec_f64(file, "applied_rock_cum_kg_m2", n_patches)?;
    let dissolved = read_vec_f64(file, "dissolved_rock_cum_kg_m2", n_patches)?;
    let cdr_cum = read_vec_f64(file, "cdr_soil_cum_mol_m2", n_patches)?;
    let flux_diss = read_vec_f64(file, "last_flux_dissolution_kg_m2_s", n_patches)?;
    let flux_cdr = read_vec_f64(file, "last_flux_cdr_soil_mol_m2_s", n_patches)?;
    let flux_sic = read_vec_f64(file, "last_flux_sic_precip_mol_m2_s", n_patches)?;
    let flux_amsi = read_vec_f64(file, "last_flux_amsi_precip_mol_m2_s", n_patches)?;
    let flux_nit = read_vec_f64(file, "last_flux_nitrif_acid_molc_m2_s", n_patches)?;
    let flux_merr = read_vec_f64(file, "last_flux_mass_balance_err_kg_m2", n_patches)?;
    let flux_cerr = read_vec_f64(file, "last_flux_cation_balance_err_molc_m2", n_patches)?;

    let base_aq = if file.variable("baseline_aq_conc_mol_l").is_some() {
        read_vec_f64(file, "baseline_aq_conc_mol_l", n_patches * 6)?
    } else {
        vec![0.0_f64; n_patches * 6]
    };
    let pl = n_patches * SOIL_LAYERS;
    let base_ph = read_vec_f64(file, "baseline_soil_ph_pw", pl)?;
    let base_div = read_vec_f64(file, "baseline_divalent_mol_l", pl)?;
    let ph_pw = read_vec_f64(file, "soil_ph_pw", pl)?;
    let ph_lab = read_vec_f64(file, "soil_ph_lab", pl)?;
    let pco2 = read_vec_f64(file, "pco2_atm", pl)?;
    let cec = read_vec_f64(file, "cec_molc_m2", pl)?;
    let appelo = read_vec_f64(file, "appelo_alpha", pl)?;
    let exch_ca = read_vec_f64(file, "exch_ca_molc_m2", pl)?;
    let exch_mg = read_vec_f64(file, "exch_mg_molc_m2", pl)?;
    let exch_nak = read_vec_f64(file, "exch_nak_molc_m2", pl)?;
    let exch_al = read_vec_f64(file, "exch_al_molc_m2", pl)?;
    let exch_h = read_vec_f64(file, "exch_h_molc_m2", pl)?;
    let soil_sic = read_vec_f64(file, "soil_sic_mol_m2", pl)?;
    let soil_amsi = read_vec_f64(file, "soil_amsi_mol_m2", pl)?;
    let beerling_ta = read_vec_f64(file, "beerling_ta_offset_mol_l", pl)?;

    let bgc_knitr = read_vec_f64(file, "bgc_k_nitr_ph_vr", pl)?;
    let bgc_denit = read_vec_f64(file, "bgc_fr_ph_denit_vr", pl)?;
    let bgc_n2n2o = read_vec_f64(file, "bgc_fr_ph_n2_n2o_vr", pl)?;
    let bgc_nox_rat = read_vec_f64(file, "bgc_nox_n2o_ratio_vr", pl)?;
    let bgc_fnox = read_vec_f64(file, "bgc_f_nox_vr", pl)?;
    let bgc_nh3 = read_vec_f64(file, "bgc_nh3_volat_frac_vr", pl)?;
    let bgc_dph = read_vec_f64(file, "bgc_decomp_ph_scalar_vr", pl)?;
    let bgc_dca = read_vec_f64(file, "bgc_decomp_ca_stab_scalar_vr", pl)?;

    let (bin_radius, bin_count, bin_mass) = if bins_per_layer > 0 {
        let plb = pl * bins_per_layer;
        (
            read_vec_f64(file, "bin_radius_m", plb)?,
            read_vec_f64(file, "bin_count_per_m2", plb)?,
            read_vec_f64(file, "bin_mass_kg_m2", plb)?,
        )
    } else {
        (Vec::new(), Vec::new(), Vec::new())
    };

    let mut out = Vec::with_capacity(n_patches);
    for p_idx in 0..n_patches {
        if patch_active[p_idx] == 0 {
            out.push(None);
            continue;
        }
        let mut layers = Vec::with_capacity(SOIL_LAYERS);
        let mut baseline_soil_ph_pw = [0.0_f64; SOIL_LAYERS];
        let mut baseline_divalent_mol_l = [0.0_f64; SOIL_LAYERS];
        let mut diag = BgcCdrDiagnostics::new(SOIL_LAYERS);

        for j in 0..SOIL_LAYERS {
            let slot = p_idx * SOIL_LAYERS + j;
            baseline_soil_ph_pw[j] = base_ph[slot];
            baseline_divalent_mol_l[j] = base_div[slot];

            diag.k_nitr_ph_vr[j] = bgc_knitr[slot];
            diag.fr_ph_denit_vr[j] = bgc_denit[slot];
            diag.fr_ph_n2_n2o_vr[j] = bgc_n2n2o[slot];
            diag.nox_n2o_ratio_vr[j] = bgc_nox_rat[slot];
            diag.f_nox_vr[j] = bgc_fnox[slot];
            diag.nh3_volat_frac_vr[j] = bgc_nh3[slot];
            diag.decomp_ph_scalar_vr[j] = bgc_dph[slot];
            diag.decomp_ca_stab_scalar_vr[j] = bgc_dca[slot];

            let mut bins = Vec::with_capacity(bins_per_layer);
            for b_idx in 0..bins_per_layer {
                let b_slot = slot * bins_per_layer + b_idx;
                bins.push(PsdBinState {
                    radius_m: bin_radius[b_slot],
                    count_per_m2: bin_count[b_slot],
                    mass_kg_m2: bin_mass[b_slot],
                });
            }

            layers.push(ErwLayerState {
                soil_ph_pw: ph_pw[slot],
                soil_ph_lab: ph_lab[slot],
                pco2_atm: pco2[slot],
                cec_molc_m2: cec[slot],
                appelo_alpha: appelo[slot],
                exch_ca_molc_m2: exch_ca[slot],
                exch_mg_molc_m2: exch_mg[slot],
                exch_nak_molc_m2: exch_nak[slot],
                exch_al_molc_m2: exch_al[slot],
                exch_h_molc_m2: exch_h[slot],
                soil_sic_mol_m2: soil_sic[slot],
                soil_amsi_mol_m2: soil_amsi[slot],
                beerling_ta_offset_mol_l: beerling_ta[slot],
                bins,
            });
        }

        let mut baseline_aq_conc_mol_l = [0.0_f64; 6];
        baseline_aq_conc_mol_l.copy_from_slice(&base_aq[p_idx * 6..(p_idx + 1) * 6]);

        out.push(Some(ErwPatchState {
            layers,
            applied_rock_cum_kg_m2: applied[p_idx],
            dissolved_rock_cum_kg_m2: dissolved[p_idx],
            cdr_soil_cum_mol_m2: cdr_cum[p_idx],
            baseline_soil_ph_pw,
            baseline_divalent_mol_l,
            baseline_aq_conc_mol_l,
            last_bgc_diag: diag,
            last_fluxes: ErwStepFluxes {
                dissolution_kg_m2_s: flux_diss[p_idx],
                cdr_soil_mol_m2_s: flux_cdr[p_idx],
                sic_precip_mol_m2_s: flux_sic[p_idx],
                amsi_precip_mol_m2_s: flux_amsi[p_idx],
                nitrif_acid_molc_m2_s: flux_nit[p_idx],
                mass_balance_err_kg_m2: flux_merr[p_idx],
                cation_balance_err_molc_m2: flux_cerr[p_idx],
            },
        }));
    }
    Ok(out)
}

fn write_river_restart_section(
    file: &mut netcdf::FileMut,
    riv: &CdrRiverRestartState,
) -> Result<()> {
    let st = &riv.state;
    let n_cells = st.river_caco3_bed_mol.len();
    ensure!(
        st.last_ph.len() == n_cells
            && st.last_omega_calcite.len() == n_cells
            && st.last_pco2_atm.len() == n_cells
            && riv.air_temp_k.len() == n_cells,
        "CDR river restart vector lengths disagree"
    );

    file.add_variable::<i32>("river_ncell", &[])?.put_values(
        &[i32::try_from(n_cells).context("river_ncell overflow")?],
        ..,
    )?;
    for (name, value) in [
        ("river_degas_cum_mol_c", st.degas_cum_mol_c),
        ("river_precip_cum_mol_c", st.precip_cum_mol_c),
        (
            "river_ocean_export_ta_cum_molc",
            st.ocean_export_ta_cum_molc,
        ),
        (
            "river_ocean_export_dic_cum_mol",
            st.ocean_export_dic_cum_mol,
        ),
        ("river_ocean_export_ca_cum_mol", st.ocean_export_ca_cum_mol),
        ("river_ocean_export_mg_cum_mol", st.ocean_export_mg_cum_mol),
        ("river_ocean_cdr_cum_mol_c", st.ocean_cdr_cum_mol_c),
        ("river_inland_sink_ta_cum_molc", st.inland_sink_ta_cum_molc),
        ("river_inland_sink_dic_cum_mol", st.inland_sink_dic_cum_mol),
        ("river_inland_sink_ca_cum_mol", st.inland_sink_ca_cum_mol),
        ("river_inland_sink_mg_cum_mol", st.inland_sink_mg_cum_mol),
        ("river_active_vol_s", st.active_vol_s),
        ("river_atm_pco2_atm", riv.atm_pco2_atm),
    ] {
        file.add_variable::<f64>(name, &[])?
            .put_values(&[value], ..)?;
    }

    file.add_dimension("omega_tier", st.omega_exceed_vol_s.len())?;
    file.add_variable::<f64>("river_omega_exceed_vol_s", &["omega_tier"])?
        .put_values(&st.omega_exceed_vol_s, ..)?;

    if n_cells > 0 {
        file.add_dimension("river_cell", n_cells)?;
        for (name, data) in [
            ("river_caco3_bed_mol", &st.river_caco3_bed_mol),
            ("river_last_ph", &st.last_ph),
            ("river_last_omega_calcite", &st.last_omega_calcite),
            ("river_last_pco2_atm", &st.last_pco2_atm),
            ("river_air_temp_k", &riv.air_temp_k),
        ] {
            file.add_variable::<f64>(name, &["river_cell"])?
                .put_values(data, ..)?;
        }
    }
    Ok(())
}

fn read_river_restart_section(file: &netcdf::File) -> Result<CdrRiverRestartState> {
    let n_cells = usize::try_from(read_scalar_i32(file, "river_ncell")?)
        .context("negative river_ncell in CDR restart")?;
    let omega_slice = read_vec_f64(file, "river_omega_exceed_vol_s", 6)?;
    let mut omega_exceed_vol_s = [0.0_f64; 6];
    omega_exceed_vol_s.copy_from_slice(&omega_slice);

    let (river_caco3_bed_mol, last_ph, last_omega_calcite, last_pco2_atm, air_temp_k) =
        if n_cells > 0 {
            (
                read_vec_f64(file, "river_caco3_bed_mol", n_cells)?,
                read_vec_f64(file, "river_last_ph", n_cells)?,
                read_vec_f64(file, "river_last_omega_calcite", n_cells)?,
                read_vec_f64(file, "river_last_pco2_atm", n_cells)?,
                read_vec_f64(file, "river_air_temp_k", n_cells)?,
            )
        } else {
            (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new())
        };

    Ok(CdrRiverRestartState {
        state: RiverCdrState {
            river_caco3_bed_mol,
            last_ph,
            last_omega_calcite,
            last_pco2_atm,
            degas_cum_mol_c: read_scalar_f64(file, "river_degas_cum_mol_c")?,
            precip_cum_mol_c: read_scalar_f64(file, "river_precip_cum_mol_c")?,
            ocean_export_ta_cum_molc: read_scalar_f64(file, "river_ocean_export_ta_cum_molc")?,
            ocean_export_dic_cum_mol: read_scalar_f64(file, "river_ocean_export_dic_cum_mol")?,
            ocean_export_ca_cum_mol: read_scalar_f64(file, "river_ocean_export_ca_cum_mol")?,
            ocean_export_mg_cum_mol: read_scalar_f64(file, "river_ocean_export_mg_cum_mol")?,
            ocean_cdr_cum_mol_c: read_scalar_f64(file, "river_ocean_cdr_cum_mol_c")?,
            inland_sink_ta_cum_molc: read_scalar_f64(file, "river_inland_sink_ta_cum_molc")?,
            inland_sink_dic_cum_mol: read_scalar_f64(file, "river_inland_sink_dic_cum_mol")?,
            inland_sink_ca_cum_mol: read_scalar_f64(file, "river_inland_sink_ca_cum_mol")?,
            inland_sink_mg_cum_mol: read_scalar_f64(file, "river_inland_sink_mg_cum_mol")?,
            omega_exceed_vol_s,
            active_vol_s: read_scalar_f64(file, "river_active_vol_s")?,
        },
        air_temp_k,
        atm_pco2_atm: read_scalar_f64(file, "river_atm_pco2_atm")?,
    })
}

fn read_scalar_i32(file: &netcdf::File, name: &str) -> Result<i32> {
    file.variable(name)
        .with_context(|| format!("CDR restart missing variable {name}"))?
        .get_values::<i32, _>(..)?
        .into_iter()
        .next()
        .with_context(|| format!("CDR restart variable {name} is empty"))
}

fn read_scalar_f64(file: &netcdf::File, name: &str) -> Result<f64> {
    file.variable(name)
        .with_context(|| format!("CDR restart missing variable {name}"))?
        .get_values::<f64, _>(..)?
        .into_iter()
        .next()
        .with_context(|| format!("CDR restart variable {name} is empty"))
}

fn read_vec_i32(file: &netcdf::File, name: &str, expected: usize) -> Result<Vec<i32>> {
    let values = file
        .variable(name)
        .with_context(|| format!("CDR restart missing variable {name}"))?
        .get_values::<i32, _>(..)?;
    ensure!(
        values.len() == expected,
        "CDR restart {name} length {} != expected {expected}",
        values.len()
    );
    Ok(values)
}

fn read_vec_f64(file: &netcdf::File, name: &str, expected: usize) -> Result<Vec<f64>> {
    let values = file
        .variable(name)
        .with_context(|| format!("CDR restart missing variable {name}"))?
        .get_values::<f64, _>(..)?;
    ensure!(
        values.len() == expected,
        "CDR restart {name} length {} != expected {expected}",
        values.len()
    );
    Ok(values)
}

/// Companion NetCDF CDR diagnostic history accumulator & writer.
///
/// Follows the same post-spinup `ScheduledRecord` schedule as `colm-hist`, producing independent
/// `<case>_cdr_hist_<suffix>.nc` files containing all 18 `CDR_*` diagnostics specified in
/// `docs/design-cdr.md` §8.3.
#[derive(Debug, Clone)]
pub struct CdrHistoryAccumulator {
    directory: PathBuf,
    stem: String,
    records: Vec<ScheduledRecord>,
    cursor: usize,
    write_layered_diagnostics: bool,
    solute_indices: [usize; 6],

    steps: usize,
    elapsed_s: f64,
    n_patches: usize,
    active_patch_mask: Vec<bool>,

    // [patch * SOIL_LAYERS + j] accumulators
    soil_ph_pw: Vec<f64>,
    soil_ph_lab: Vec<f64>,
    soil_pco2: Vec<f64>,
    rock_mass: Vec<f64>,
    applied_rock_cum: Vec<f64>,
    soil_sic: Vec<f64>,
    soil_amsi: Vec<f64>,
    nox_flux_layer: Vec<f64>,
    nox_flux_col: Vec<f64>,
    nh3_frac: Vec<f64>,

    // [patch] accumulators
    diss_rate: Vec<f64>,
    net_soil_co2: Vec<f64>,
    leach_ta: Vec<f64>,
    leach_dic: Vec<f64>,

    // River accumulators
    n_river_cells: usize,
    riv_steps: usize,
    riv_ph: Vec<f64>,
    riv_omega_cal: Vec<f64>,
    riv_baseline_set: bool,
    base_degas_cum: f64,
    base_precip_cum: f64,
    base_ocean_ta_cum: f64,
    base_ocean_cdr_cum: f64,
    cur_degas_cum: f64,
    cur_precip_cum: f64,
    cur_ocean_ta_cum: f64,
    cur_ocean_cdr_cum: f64,
    provisional_record: Option<(String, i32)>,
    river_enabled: bool,
    patch_lon_lat_deg: Option<Vec<(f64, f64)>>,
    river_xy: Option<Vec<(i32, i32)>>,
}

impl CdrHistoryAccumulator {
    /// Construct a companion CDR history accumulator aligned with `PointRuntimeConfig` and
    /// CoLM's `DEF_HIST_FREQ` / `DEF_HIST_groupby` schedule.
    pub fn new(
        directory: PathBuf,
        stem: String,
        config: &PointRuntimeConfig,
        solute_indices: [usize; 6],
        write_layered_diagnostics: bool,
        initial_river: Option<&RiverCdrState>,
    ) -> Result<Self> {
        let spec = HistoryWindowSpec {
            start: config.start,
            spinup_until: config.spinup_until,
            end: config.end,
            timestep_seconds: config.timestep_seconds,
            frequency: config.history_frequency,
            grouping: config.history_grouping,
        };
        Self::from_window_spec(
            directory,
            stem,
            &spec,
            solute_indices,
            write_layered_diagnostics,
            initial_river,
        )
    }

    /// Construct a companion CDR history accumulator from a spatial/point [`HistoryWindowSpec`].
    pub fn from_window_spec(
        directory: PathBuf,
        stem: String,
        spec: &HistoryWindowSpec,
        solute_indices: [usize; 6],
        write_layered_diagnostics: bool,
        initial_river: Option<&RiverCdrState>,
    ) -> Result<Self> {
        let history_start = if (spec.start.year, spec.start.julian_day, spec.start.seconds)
            < (
                spec.spinup_until.year,
                spec.spinup_until.julian_day,
                spec.spinup_until.seconds,
            ) {
            begin_style_time(spec.spinup_until)
        } else {
            spec.start
        };
        let all_spinup = (
            history_start.year,
            history_start.julian_day,
            history_start.seconds,
        ) >= (spec.end.year, spec.end.julian_day, spec.end.seconds);
        let records = if all_spinup || spec.frequency == HistoryFrequency::None {
            Vec::new()
        } else {
            let window = SimulationWindow {
                start_year: history_start.year,
                start_julian_day: i32::from(history_start.julian_day),
                start_seconds: i32::try_from(history_start.seconds)
                    .context("start seconds do not fit i32")?,
                end_year: spec.end.year,
                end_julian_day: i32::from(spec.end.julian_day),
                end_seconds: i32::try_from(spec.end.seconds)
                    .context("end seconds do not fit i32")?,
                timestep_seconds: spec.timestep_seconds.round() as i32,
            };
            schedule_records(window, spec.frequency, spec.grouping)?
        };
        Ok(Self::new_with_records(
            directory,
            stem,
            records,
            solute_indices,
            write_layered_diagnostics,
            initial_river,
        ))
    }

    /// Construct with an explicit schedule (used directly by unit tests and custom runners).
    pub fn new_with_records(
        directory: PathBuf,
        stem: String,
        records: Vec<ScheduledRecord>,
        solute_indices: [usize; 6],
        write_layered_diagnostics: bool,
        initial_river: Option<&RiverCdrState>,
    ) -> Self {
        let mut acc = Self {
            directory,
            stem,
            records,
            cursor: 0,
            write_layered_diagnostics,
            solute_indices,
            steps: 0,
            elapsed_s: 0.0,
            n_patches: 0,
            active_patch_mask: Vec::new(),
            soil_ph_pw: Vec::new(),
            soil_ph_lab: Vec::new(),
            soil_pco2: Vec::new(),
            rock_mass: Vec::new(),
            applied_rock_cum: Vec::new(),
            soil_sic: Vec::new(),
            soil_amsi: Vec::new(),
            nox_flux_layer: Vec::new(),
            nox_flux_col: Vec::new(),
            nh3_frac: Vec::new(),
            diss_rate: Vec::new(),
            net_soil_co2: Vec::new(),
            leach_ta: Vec::new(),
            leach_dic: Vec::new(),
            n_river_cells: 0,
            riv_steps: 0,
            riv_ph: Vec::new(),
            riv_omega_cal: Vec::new(),
            riv_baseline_set: false,
            base_degas_cum: 0.0,
            base_precip_cum: 0.0,
            base_ocean_ta_cum: 0.0,
            base_ocean_cdr_cum: 0.0,
            cur_degas_cum: 0.0,
            cur_precip_cum: 0.0,
            cur_ocean_ta_cum: 0.0,
            cur_ocean_cdr_cum: 0.0,
            provisional_record: None,
            river_enabled: initial_river.is_some(),
            patch_lon_lat_deg: None,
            river_xy: None,
        };
        if let Some(riv) = initial_river {
            acc.init_river_baseline(riv);
        }
        acc
    }

    /// Attach geographic coordinates (longitude, latitude in degrees) per patch so companion CDR
    /// history files record site/grid identity (`CDR_PATCH_LON`, `CDR_PATCH_LAT`).
    pub fn with_patch_coordinates(mut self, coords_deg: Vec<(f64, f64)>) -> Self {
        if !coords_deg.is_empty() {
            self.patch_lon_lat_deg = Some(coords_deg);
        }
        self
    }

    /// Attach grid cell `(x, y)` coordinates per river cell so companion CDR history files record
    /// river network identity (`CDR_RIVER_X`, `CDR_RIVER_Y`).
    pub fn with_river_coordinates(mut self, xy: Vec<(i32, i32)>) -> Self {
        if !xy.is_empty() {
            self.river_xy = Some(xy);
        }
        self
    }

    fn init_river_baseline(&mut self, riv: &RiverCdrState) {
        self.n_river_cells = riv.last_ph.len();
        self.riv_ph.resize(self.n_river_cells, 0.0);
        self.riv_omega_cal.resize(self.n_river_cells, 0.0);
        self.base_degas_cum = riv.degas_cum_mol_c;
        self.base_precip_cum = riv.precip_cum_mol_c;
        self.base_ocean_ta_cum = riv.ocean_export_ta_cum_molc;
        self.base_ocean_cdr_cum = riv.ocean_cdr_cum_mol_c;
        self.cur_degas_cum = riv.degas_cum_mol_c;
        self.cur_precip_cum = riv.precip_cum_mol_c;
        self.cur_ocean_ta_cum = riv.ocean_export_ta_cum_molc;
        self.cur_ocean_cdr_cum = riv.ocean_cdr_cum_mol_c;
        self.riv_baseline_set = true;
    }

    fn ensure_patch_capacity(&mut self, patches: &[CdrPatchHistorySnapshot<'_>]) {
        let n_patches = patches.len();
        if self.n_patches != n_patches {
            self.n_patches = n_patches;
            let pl = n_patches * SOIL_LAYERS;
            self.active_patch_mask = patches.iter().map(|p| p.erw.is_some()).collect();
            self.soil_ph_pw.resize(pl, 0.0);
            self.soil_ph_lab.resize(pl, 0.0);
            self.soil_pco2.resize(pl, 0.0);
            self.rock_mass.resize(pl, 0.0);
            self.applied_rock_cum.resize(n_patches, 0.0);
            self.soil_sic.resize(pl, 0.0);
            self.soil_amsi.resize(pl, 0.0);
            self.nox_flux_layer.resize(pl, 0.0);
            self.nh3_frac.resize(pl, 0.0);
            self.nox_flux_col.resize(n_patches, 0.0);
            self.diss_rate.resize(n_patches, 0.0);
            self.net_soil_co2.resize(n_patches, 0.0);
            self.leach_ta.resize(n_patches, 0.0);
            self.leach_dic.resize(n_patches, 0.0);
        } else {
            for (i, patch) in patches.iter().enumerate() {
                if patch.erw.is_some() {
                    self.active_patch_mask[i] = true;
                }
            }
        }
    }

    /// Accumulate one simulation step from CoLM runtime templates/states and flush a companion
    /// NetCDF record when a scheduled boundary is reached. Returns `Some(path)` on write.
    pub fn push_step(
        &mut self,
        end_time: CalendarTime,
        dt_s: f64,
        is_spinup: bool,
        templates: &[StandardLctRestartTemplate],
        states: &[StandardLctSnowSoilState],
        river: Option<&RiverCdrState>,
    ) -> Result<Option<PathBuf>> {
        if self.cursor >= self.records.len() {
            return Ok(None);
        }
        ensure!(
            templates.len() == states.len(),
            "CDR history template count {} != state count {}",
            templates.len(),
            states.len()
        );
        let patches: Vec<CdrPatchHistorySnapshot<'_>> = templates
            .iter()
            .zip(states)
            .map(|(template, state)| {
                let geom = template.cdr_soil_geometry();
                CdrPatchHistorySnapshot {
                    soil_dz_m: std::array::from_fn(|j| {
                        geom.layer_thickness_m.get(j).copied().unwrap_or(0.0)
                    }),
                    erw: state.cdr.as_deref(),
                    material_step: state
                        .material
                        .as_deref()
                        .map(|track| track.state.step.as_slice()),
                }
            })
            .collect();
        self.push_snapshots(end_time, dt_s, is_spinup, &patches, river)
    }

    /// Accumulate one simulation step from borrowed per-patch snapshots and flush a companion
    /// NetCDF record when a scheduled boundary is reached. Returns `Some(path)` on write.
    pub fn push_snapshots(
        &mut self,
        end_time: CalendarTime,
        dt_s: f64,
        is_spinup: bool,
        patches: &[CdrPatchHistorySnapshot<'_>],
        river: Option<&RiverCdrState>,
    ) -> Result<Option<PathBuf>> {
        if self.cursor >= self.records.len() {
            return Ok(None);
        }
        if is_spinup {
            if let Some(riv) = river {
                self.init_river_baseline(riv);
            }
            return Ok(None);
        }

        self.ensure_patch_capacity(patches);
        self.steps += 1;
        self.elapsed_s += dt_s.max(1.0e-12);

        let dt_inv = 1.0 / dt_s.max(1.0e-12);
        let [idx_ca, idx_mg, idx_nak, idx_acid, idx_dic, _] = self.solute_indices;

        for (p_idx, patch) in patches.iter().enumerate() {
            let Some(erw) = patch.erw else {
                continue;
            };
            self.diss_rate[p_idx] += erw.last_fluxes.dissolution_kg_m2_s;
            self.net_soil_co2[p_idx] += erw.last_fluxes.cdr_soil_mol_m2_s;
            self.applied_rock_cum[p_idx] = erw.applied_rock_cum_kg_m2;

            if let Some(step_slots) = patch.material_step {
                let r_ca = step_slots[idx_ca].rnof_step;
                let r_mg = step_slots[idx_mg].rnof_step;
                let r_nak = step_slots[idx_nak].rnof_step;
                let r_acid = step_slots[idx_acid].rnof_step;
                let r_dic = step_slots[idx_dic].rnof_step;
                let ta_step = 2.0 * r_ca + 2.0 * r_mg + r_nak - r_acid;
                self.leach_ta[p_idx] += ta_step * dt_inv;
                self.leach_dic[p_idx] += r_dic * dt_inv;
            }

            let mut nox_col = 0.0_f64;
            for j in 0..SOIL_LAYERS {
                let slot = p_idx * SOIL_LAYERS + j;
                let layer = &erw.layers[j];
                let dz = patch.soil_dz_m[j];
                let f_nox = erw.last_bgc_diag.f_nox_vr.get(j).copied().unwrap_or(0.0);
                let nh3 = erw
                    .last_bgc_diag
                    .nh3_volat_frac_vr
                    .get(j)
                    .copied()
                    .unwrap_or(0.0);

                self.soil_ph_pw[slot] += layer.soil_ph_pw;
                self.soil_ph_lab[slot] += layer.soil_ph_lab;
                self.soil_pco2[slot] += layer.pco2_atm;
                // Record end-of-window instantaneous undissolved feedstock stock (not window mean).
                self.rock_mass[slot] = layer.total_rock_mass_kg_m2();
                self.soil_sic[slot] += layer.soil_sic_mol_m2;
                self.soil_amsi[slot] += layer.soil_amsi_mol_m2;
                self.nox_flux_layer[slot] += f_nox;
                self.nh3_frac[slot] += nh3;
                nox_col += f_nox * dz;
            }
            self.nox_flux_col[p_idx] += nox_col;
        }

        if let Some(riv) = river {
            self.river_enabled = true;
            if !self.riv_baseline_set {
                self.init_river_baseline(riv);
            }
            let nc = riv.last_ph.len();
            if self.n_river_cells != nc {
                self.n_river_cells = nc;
                self.riv_ph.resize(nc, 0.0);
                self.riv_omega_cal.resize(nc, 0.0);
            }
            self.riv_steps += 1;
            for i in 0..nc {
                self.riv_ph[i] += riv.last_ph[i];
                self.riv_omega_cal[i] += riv.last_omega_calcite[i];
            }
            self.cur_degas_cum = riv.degas_cum_mol_c;
            self.cur_precip_cum = riv.precip_cum_mol_c;
            self.cur_ocean_ta_cum = riv.ocean_export_ta_cum_molc;
            self.cur_ocean_cdr_cum = riv.ocean_cdr_cum_mol_c;
        }

        let current_tick = tick_seconds(
            end_time.year,
            i32::from(end_time.julian_day),
            i32::try_from(end_time.seconds).context("end_time seconds overflow")?,
        )?;
        let mut written_path = None;
        while self.cursor < self.records.len()
            && current_tick >= self.records[self.cursor].write_at_tick
        {
            let record = self.records[self.cursor].clone();
            let prev_provisional = self.provisional_record.clone();
            let target_path = cdr_history_path(&self.directory, &self.stem, &record.suffix);
            let plan = self.plan_history_pruning(&record, prev_provisional.as_ref())?;
            let path = self.write_record_atomic(
                &record,
                &target_path,
                &plan.target_drop_indices,
                plan.target_existing_len,
            )?;
            for (fp, drop_indices) in &plan.other_drops {
                remove_history_time_slices(fp, drop_indices)?;
            }
            written_path = Some(path);
            if record.natural_boundary {
                self.provisional_record = None;
                self.reset_window();
            } else {
                // Keep partial open window & provisional timestamp so an interrupted segment resumes
                // and replaces this temporary slice once the full boundary completes.
                let prov_label =
                    i32::try_from(record.label_minutes).context("label_minutes overflow")?;
                self.provisional_record = Some((record.suffix.clone(), prov_label));
            }
            self.cursor += 1;
        }
        Ok(written_path)
    }

    /// Read-only scan across `<stem>_cdr_hist_*.nc` files to identify existing slices whose TRUE
    /// accumulation bounds `[*, existing_end_s]` conflict with the newly accumulated window
    /// `[true_start_s, true_end_s]` or match `prev_provisional`. Performs no filesystem mutations so
    /// existing records survive intact if writing the staged target file fails.
    fn plan_history_pruning(
        &self,
        record: &ScheduledRecord,
        prev_provisional: Option<&(String, i32)>,
    ) -> Result<HistoryPrunePlan> {
        let target_path = cdr_history_path(&self.directory, &self.stem, &record.suffix);
        let mut plan = HistoryPrunePlan::default();
        if !self.directory.is_dir() {
            return Ok(plan);
        }
        let new_label = i32::try_from(record.label_minutes).context("label_minutes overflow")?;
        let true_end_s = record.write_at_tick as f64;
        let true_start_s = true_end_s - self.elapsed_s.max(1.0e-12);
        let prefix = format!("{}_cdr_hist_", self.stem);

        let mut hist_files: Vec<PathBuf> = std::fs::read_dir(&self.directory)
            .with_context(|| format!("cannot list {}", self.directory.display()))?
            .filter_map(|entry| entry.ok().map(|e| e.path()))
            .filter(|p| {
                p.is_file()
                    && p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with(&prefix) && n.ends_with(".nc"))
            })
            .collect();
        hist_files.sort();

        for fp in hist_files {
            let Some(file_name) = fp.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let suffix = &file_name[prefix.len()..file_name.len() - 3];
            let (existing_times, existing_win_ends) = {
                let file = netcdf::open(&fp)
                    .with_context(|| format!("cannot open CDR history {}", fp.display()))?;
                let Some(time_var) = file.variable("time") else {
                    continue;
                };
                let times = time_var.get_values::<i32, _>(..)?;
                let win_ends = file
                    .variable("CDR_WINDOW_END_SECONDS")
                    .and_then(|v| v.get_values::<f64, _>(..).ok());
                (times, win_ends)
            };
            let drop_indices: Vec<usize> = existing_times
                .iter()
                .enumerate()
                .filter_map(|(idx, &existing_label)| {
                    let true_end = existing_win_ends
                        .as_ref()
                        .and_then(|vals| vals.get(idx).copied())
                        .filter(|v| is_valid_history_scalar(*v));
                    let existing_end_s =
                        true_end.unwrap_or_else(|| f64::from(existing_label) * 60.0);
                    let overlaps_or_after_window_start = existing_end_s > true_start_s + 1.0e-3;
                    let legacy_same_timestamp = true_end.is_none() && existing_label == new_label;
                    let matches_provisional = prev_provisional
                        .is_some_and(|(s, lbl)| s == suffix && *lbl == existing_label);
                    (overlaps_or_after_window_start || legacy_same_timestamp || matches_provisional)
                        .then_some(idx)
                })
                .collect();
            if fp == target_path {
                plan.target_existing_len = existing_times.len();
                plan.target_drop_indices = drop_indices;
            } else if !drop_indices.is_empty() {
                plan.other_drops.push((fp, drop_indices));
            }
        }
        Ok(plan)
    }

    /// Snapshot any currently buffered partial history window so an interrupted run can
    /// resume mid-interval with bitwise-identical window averages and durations.
    pub fn snapshot_window(&self) -> Option<CdrHistoryWindowSnapshot> {
        if self.steps == 0 && self.riv_steps == 0 {
            return None;
        }
        Some(CdrHistoryWindowSnapshot {
            steps: self.steps,
            elapsed_s: self.elapsed_s,
            n_patches: self.n_patches,
            active_patch_mask: self.active_patch_mask.clone(),
            soil_ph_pw: self.soil_ph_pw.clone(),
            soil_ph_lab: self.soil_ph_lab.clone(),
            soil_pco2: self.soil_pco2.clone(),
            rock_mass: self.rock_mass.clone(),
            applied_rock_cum: self.applied_rock_cum.clone(),
            soil_sic: self.soil_sic.clone(),
            soil_amsi: self.soil_amsi.clone(),
            nox_flux_layer: self.nox_flux_layer.clone(),
            nox_flux_col: self.nox_flux_col.clone(),
            nh3_frac: self.nh3_frac.clone(),
            diss_rate: self.diss_rate.clone(),
            net_soil_co2: self.net_soil_co2.clone(),
            leach_ta: self.leach_ta.clone(),
            leach_dic: self.leach_dic.clone(),
            n_river_cells: self.n_river_cells,
            riv_steps: self.riv_steps,
            riv_ph: self.riv_ph.clone(),
            riv_omega_cal: self.riv_omega_cal.clone(),
            riv_baseline_set: self.riv_baseline_set,
            base_degas_cum: self.base_degas_cum,
            base_precip_cum: self.base_precip_cum,
            base_ocean_ta_cum: self.base_ocean_ta_cum,
            base_ocean_cdr_cum: self.base_ocean_cdr_cum,
            cur_degas_cum: self.cur_degas_cum,
            cur_precip_cum: self.cur_precip_cum,
            cur_ocean_ta_cum: self.cur_ocean_ta_cum,
            cur_ocean_cdr_cum: self.cur_ocean_cdr_cum,
            provisional_record: self.provisional_record.clone(),
            checkpoint_id: None,
        })
    }

    /// Restore a partial open-window accumulator snapshot saved at the last checkpoint.
    pub fn restore_window(&mut self, snap: CdrHistoryWindowSnapshot) -> Result<()> {
        let pl = snap.n_patches * SOIL_LAYERS;
        ensure!(
            snap.active_patch_mask.len() == snap.n_patches
                && snap.diss_rate.len() == snap.n_patches
                && snap.applied_rock_cum.len() == snap.n_patches
                && snap.soil_ph_pw.len() == pl,
            "CDR history window snapshot land dimensions are inconsistent"
        );
        ensure!(
            snap.riv_ph.len() == snap.n_river_cells
                && snap.riv_omega_cal.len() == snap.n_river_cells,
            "CDR history window snapshot river dimensions are inconsistent"
        );
        self.steps = snap.steps;
        self.elapsed_s = snap.elapsed_s;
        self.n_patches = snap.n_patches;
        self.active_patch_mask = snap.active_patch_mask;
        self.soil_ph_pw = snap.soil_ph_pw;
        self.soil_ph_lab = snap.soil_ph_lab;
        self.soil_pco2 = snap.soil_pco2;
        self.rock_mass = snap.rock_mass;
        self.applied_rock_cum = snap.applied_rock_cum;
        self.soil_sic = snap.soil_sic;
        self.soil_amsi = snap.soil_amsi;
        self.nox_flux_layer = snap.nox_flux_layer;
        self.nox_flux_col = snap.nox_flux_col;
        self.nh3_frac = snap.nh3_frac;
        self.diss_rate = snap.diss_rate;
        self.net_soil_co2 = snap.net_soil_co2;
        self.leach_ta = snap.leach_ta;
        self.leach_dic = snap.leach_dic;
        if self.river_enabled {
            self.n_river_cells = snap.n_river_cells;
            self.riv_steps = snap.riv_steps;
            self.riv_ph = snap.riv_ph;
            self.riv_omega_cal = snap.riv_omega_cal;
            self.riv_baseline_set = snap.riv_baseline_set;
            self.base_degas_cum = snap.base_degas_cum;
            self.base_precip_cum = snap.base_precip_cum;
            self.base_ocean_ta_cum = snap.base_ocean_ta_cum;
            self.base_ocean_cdr_cum = snap.base_ocean_cdr_cum;
            self.cur_degas_cum = snap.cur_degas_cum;
            self.cur_precip_cum = snap.cur_precip_cum;
            self.cur_ocean_ta_cum = snap.cur_ocean_ta_cum;
            self.cur_ocean_cdr_cum = snap.cur_ocean_cdr_cum;
        } else {
            // Plan A: refusing to discard real river fluxes already accumulated in an open
            // history window while still clearing any zero-step boundary river placeholders.
            ensure!(
                snap.riv_steps == 0,
                "cannot disable river CDR mid-history-window while checkpoint carries {} accumulated river step(s); resume to a history window boundary before disabling erw.river.enabled so recorded river fluxes are not lost",
                snap.riv_steps
            );
            self.n_river_cells = 0;
            self.riv_steps = 0;
            self.riv_ph.clear();
            self.riv_omega_cal.clear();
            self.riv_baseline_set = false;
            self.base_degas_cum = 0.0;
            self.base_precip_cum = 0.0;
            self.base_ocean_ta_cum = 0.0;
            self.base_ocean_cdr_cum = 0.0;
            self.cur_degas_cum = 0.0;
            self.cur_precip_cum = 0.0;
            self.cur_ocean_ta_cum = 0.0;
            self.cur_ocean_cdr_cum = 0.0;
        }
        self.provisional_record = snap.provisional_record;
        Ok(())
    }

    fn write_record_atomic(
        &self,
        record: &ScheduledRecord,
        path: &Path,
        target_drop_indices: &[usize],
        target_existing_len: usize,
    ) -> Result<PathBuf> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("cannot create {}", parent.display()))?;
            }
        }
        let kept_indices: Vec<usize> = (0..target_existing_len)
            .filter(|idx| !target_drop_indices.contains(idx))
            .collect();
        let tmp_path = atomic_temp_path(path, "cdr_hist");
        let write_result = (|| -> Result<()> {
            let mut overwrite_slot = None;
            let create_new =
                if !path.is_file() || (target_existing_len > 0 && kept_indices.is_empty()) {
                    true
                } else if target_drop_indices.is_empty() {
                    std::fs::copy(path, &tmp_path).with_context(|| {
                        format!("cannot stage copy of CDR history {}", path.display())
                    })?;
                    false
                } else if target_drop_indices.len() == 1
                    && target_drop_indices[0] + 1 == target_existing_len
                {
                    std::fs::copy(path, &tmp_path).with_context(|| {
                        format!("cannot stage copy of CDR history {}", path.display())
                    })?;
                    overwrite_slot = Some(target_drop_indices[0]);
                    false
                } else {
                    write_trimmed_history_file(path, &tmp_path, &kept_indices)?;
                    false
                };

            self.write_record_into_file(record, &tmp_path, create_new, overwrite_slot)?;
            std::fs::rename(&tmp_path, path)
                .with_context(|| format!("cannot replace CDR history {}", path.display()))?;
            Ok(())
        })();
        if write_result.is_err() {
            let _ = std::fs::remove_file(&tmp_path);
        }
        write_result.map(|()| path.to_path_buf())
    }

    fn write_record_into_file(
        &self,
        record: &ScheduledRecord,
        path: &Path,
        create_new: bool,
        overwrite_slot: Option<usize>,
    ) -> Result<()> {
        let n_inv = 1.0 / (self.steps.max(1) as f64);
        let has_land = self.n_patches > 0;
        let has_river = self.riv_steps > 0;

        let mut file = if create_new {
            let mut file = netcdf::create(path)
                .with_context(|| format!("cannot create CDR history {}", path.display()))?;
            file.add_unlimited_dimension("time")?;
            let mut time_var = file.add_variable::<i32>("time", &["time"])?;
            time_var.put_attribute("long_name", "time")?;
            time_var.put_attribute("units", "minutes since 1900-1-1 0:0:0")?;

            if has_land {
                file.add_dimension("patch", self.n_patches)?;
                if self.write_layered_diagnostics {
                    file.add_dimension("soil_layer", SOIL_LAYERS)?;
                }
            }
            if has_river && self.n_river_cells > 0 {
                file.add_dimension("river_cell", self.n_river_cells)?;
            }
            file
        } else {
            let mut file = netcdf::append(path)
                .with_context(|| format!("cannot append CDR history {}", path.display()))?;
            if has_land && file.dimension("patch").is_none() {
                file.add_dimension("patch", self.n_patches)?;
            }
            if has_land && self.write_layered_diagnostics && file.dimension("soil_layer").is_none()
            {
                file.add_dimension("soil_layer", SOIL_LAYERS)?;
            }
            if has_river && self.n_river_cells > 0 && file.dimension("river_cell").is_none() {
                file.add_dimension("river_cell", self.n_river_cells)?;
            }
            file
        };

        let label = i32::try_from(record.label_minutes).context("label_minutes overflow")?;
        let t = if create_new {
            0
        } else {
            let existing_times = file
                .variable("time")
                .context("CDR history time variable missing")?
                .get_values::<i32, _>(..)?;
            overwrite_slot
                .filter(|&slot| slot < existing_times.len())
                .unwrap_or(existing_times.len())
        };

        file.variable_mut("time")
            .context("CDR history time variable missing")?
            .put_values(&[label], t..t + 1)?;

        let true_end_s = record.write_at_tick as f64;
        let true_start_s = true_end_s - self.elapsed_s.max(1.0e-12);
        write_time_slice_1d(
            &mut file,
            "CDR_INTERVAL_SECONDS",
            "accumulated duration of CDR history record",
            "s",
            t,
            self.elapsed_s,
        )?;
        write_time_slice_1d(
            &mut file,
            "CDR_WINDOW_START_SECONDS",
            "true accumulation interval start time",
            "seconds since 1900-1-1 0:0:0",
            t,
            true_start_s,
        )?;
        write_time_slice_1d(
            &mut file,
            "CDR_WINDOW_END_SECONDS",
            "true accumulation interval end time",
            "seconds since 1900-1-1 0:0:0",
            t,
            true_end_s,
        )?;

        if has_land {
            if let Some(coords) = self
                .patch_lon_lat_deg
                .as_ref()
                .filter(|c| c.len() == self.n_patches)
            {
                if file.variable("CDR_PATCH_LON").is_none() {
                    let mut v = file.add_variable::<f64>("CDR_PATCH_LON", &["patch"])?;
                    v.put_attribute("long_name", "patch longitude")?;
                    v.put_attribute("units", "degrees_east")?;
                    let lons: Vec<f64> = coords.iter().map(|c| c.0).collect();
                    v.put_values(&lons, ..)?;
                }
                if file.variable("CDR_PATCH_LAT").is_none() {
                    let mut v = file.add_variable::<f64>("CDR_PATCH_LAT", &["patch"])?;
                    v.put_attribute("long_name", "patch latitude")?;
                    v.put_attribute("units", "degrees_north")?;
                    let lats: Vec<f64> = coords.iter().map(|c| c.1).collect();
                    v.put_values(&lats, ..)?;
                }
            }
            self.write_land_history_record(&mut file, t, create_new, n_inv)?;
        } else {
            fill_existing_vars_at_slot(
                &mut file,
                t,
                &[
                    "CDR_DISS_RATE",
                    "CDR_NET_SOIL_CO2",
                    "CDR_LEACH_TA",
                    "CDR_LEACH_DIC",
                    "CDR_APPLIED_ROCK_CUM",
                    "CDR_SOIL_PH_PW",
                    "CDR_SOIL_PH_LAB",
                    "CDR_SOIL_PCO2",
                    "CDR_ROCK_MASS",
                    "CDR_SOIL_SIC",
                    "CDR_SOIL_AMSI",
                    "CDR_NOX_FLUX",
                    "CDR_NH3_FRAC",
                ],
            )?;
        }
        if has_river {
            if let Some(xy) = self
                .river_xy
                .as_ref()
                .filter(|c| c.len() == self.n_river_cells && self.n_river_cells > 0)
            {
                if file.variable("CDR_RIVER_X").is_none() {
                    let mut v = file.add_variable::<i32>("CDR_RIVER_X", &["river_cell"])?;
                    v.put_attribute("long_name", "river cell grid x index")?;
                    let xs: Vec<i32> = xy.iter().map(|c| c.0).collect();
                    v.put_values(&xs, ..)?;
                }
                if file.variable("CDR_RIVER_Y").is_none() {
                    let mut v = file.add_variable::<i32>("CDR_RIVER_Y", &["river_cell"])?;
                    v.put_attribute("long_name", "river cell grid y index")?;
                    let ys: Vec<i32> = xy.iter().map(|c| c.1).collect();
                    v.put_values(&ys, ..)?;
                }
            }
            self.write_river_history_record(&mut file, t, create_new)?;
        } else {
            fill_existing_vars_at_slot(
                &mut file,
                t,
                &[
                    "CDR_RIV_DEGAS_CO2",
                    "CDR_RIV_CACO3_PRECIP",
                    "CDR_OCEAN_EXPORT_TA",
                    "CDR_OCEAN_NET_CDR",
                    "CDR_RIV_PH",
                    "CDR_RIV_OMEGA_CAL",
                ],
            )?;
        }

        file.close()
            .with_context(|| format!("cannot close CDR history {}", path.display()))?;
        Ok(())
    }

    fn write_land_history_record(
        &self,
        file: &mut netcdf::FileMut,
        t: usize,
        first: bool,
        n_inv: f64,
    ) -> Result<()> {
        let np = self.n_patches;
        let active_scalar = |buf: &[f64]| -> Vec<f64> {
            (0..np)
                .map(|p| {
                    if self.active_patch_mask[p] {
                        buf[p] * n_inv
                    } else {
                        CDR_FILL_VALUE
                    }
                })
                .collect()
        };
        let active_instant_scalar = |buf: &[f64]| -> Vec<f64> {
            (0..np)
                .map(|p| {
                    if self.active_patch_mask[p] {
                        buf[p]
                    } else {
                        CDR_FILL_VALUE
                    }
                })
                .collect()
        };

        let diss_rate = active_scalar(&self.diss_rate);
        let net_soil_co2 = active_scalar(&self.net_soil_co2);
        let leach_ta = active_scalar(&self.leach_ta);
        let leach_dic = active_scalar(&self.leach_dic);
        let applied_rock_cum = active_instant_scalar(&self.applied_rock_cum);

        for (name, long_name, units, values) in [
            (
                "CDR_DISS_RATE",
                "mean mineral feedstock dissolution rate",
                "kg m-2 s-1",
                diss_rate,
            ),
            (
                "CDR_NET_SOIL_CO2",
                "mean net soil CO2 drawdown rate",
                "mol C m-2 s-1",
                net_soil_co2,
            ),
            (
                "CDR_LEACH_TA",
                "mean soil drainage alkalinity export flux",
                "mol_c m-2 s-1",
                leach_ta,
            ),
            (
                "CDR_LEACH_DIC",
                "mean soil drainage DIC export flux",
                "mol C m-2 s-1",
                leach_dic,
            ),
            (
                "CDR_APPLIED_ROCK_CUM",
                "cumulative applied mineral feedstock mass",
                "kg m-2",
                applied_rock_cum,
            ),
        ] {
            write_time_slice_2d(
                file,
                name,
                &["time", "patch"],
                long_name,
                units,
                t,
                first,
                &values,
            )?;
        }

        if self.write_layered_diagnostics {
            let active_layered = |buf: &[f64], scale: f64| -> Vec<f64> {
                let mut out = vec![CDR_FILL_VALUE; np * SOIL_LAYERS];
                for p in 0..np {
                    if !self.active_patch_mask[p] {
                        continue;
                    }
                    for j in 0..SOIL_LAYERS {
                        let slot = p * SOIL_LAYERS + j;
                        out[slot] = buf[slot] * scale;
                    }
                }
                out
            };

            let ph_pw = active_layered(&self.soil_ph_pw, n_inv);
            let ph_lab = active_layered(&self.soil_ph_lab, n_inv);
            let pco2 = active_layered(&self.soil_pco2, n_inv);
            let rock = active_layered(&self.rock_mass, 1.0);
            let sic = active_layered(&self.soil_sic, n_inv);
            let amsi = active_layered(&self.soil_amsi, n_inv);
            let nox = active_layered(&self.nox_flux_layer, n_inv);
            let nh3 = active_layered(&self.nh3_frac, n_inv);

            for (name, long_name, units, values) in [
                ("CDR_SOIL_PH_PW", "in-situ soil porewater pH", "1", ph_pw),
                (
                    "CDR_SOIL_PH_LAB",
                    "diagnostic 1:1 H2O/CaCl2 soil pH",
                    "1",
                    ph_lab,
                ),
                (
                    "CDR_SOIL_PCO2",
                    "soil pore-air CO2 partial pressure",
                    "atm",
                    pco2,
                ),
                (
                    "CDR_ROCK_MASS",
                    "end-of-window undissolved feedstock rock mass",
                    "kg m-2",
                    rock,
                ),
                (
                    "CDR_SOIL_SIC",
                    "secondary/residual soil inorganic carbon",
                    "mol C m-2",
                    sic,
                ),
                (
                    "CDR_SOIL_AMSI",
                    "secondary soil amorphous silica",
                    "mol Si m-2",
                    amsi,
                ),
                (
                    "CDR_NOX_FLUX",
                    "BGC-coupled soil NOx emission rate",
                    "g N m-3 s-1",
                    nox,
                ),
                (
                    "CDR_NH3_FRAC",
                    "free NH3/(NH3+NH4+) volatilization fraction",
                    "1",
                    nh3,
                ),
            ] {
                write_time_slice_3d(
                    file,
                    name,
                    &["time", "patch", "soil_layer"],
                    long_name,
                    units,
                    t,
                    first,
                    &values,
                )?;
            }
        } else {
            let surface_or_sum = |buf: &[f64], sum: bool, scale: f64| -> Vec<f64> {
                (0..np)
                    .map(|p| {
                        if !self.active_patch_mask[p] {
                            return CDR_FILL_VALUE;
                        }
                        if sum {
                            let acc: f64 = (0..SOIL_LAYERS).map(|j| buf[p * SOIL_LAYERS + j]).sum();
                            acc * scale
                        } else {
                            buf[p * SOIL_LAYERS] * scale
                        }
                    })
                    .collect()
            };

            let ph_pw = surface_or_sum(&self.soil_ph_pw, false, n_inv);
            let ph_lab = surface_or_sum(&self.soil_ph_lab, false, n_inv);
            let pco2 = surface_or_sum(&self.soil_pco2, false, n_inv);
            let rock = surface_or_sum(&self.rock_mass, true, 1.0);
            let sic = surface_or_sum(&self.soil_sic, true, n_inv);
            let amsi = surface_or_sum(&self.soil_amsi, true, n_inv);
            let nox = active_scalar(&self.nox_flux_col);
            let nh3 = surface_or_sum(&self.nh3_frac, false, n_inv);

            for (name, long_name, units, values) in [
                (
                    "CDR_SOIL_PH_PW",
                    "surface-layer in-situ soil porewater pH",
                    "1",
                    ph_pw,
                ),
                (
                    "CDR_SOIL_PH_LAB",
                    "surface-layer diagnostic 1:1 H2O/CaCl2 soil pH",
                    "1",
                    ph_lab,
                ),
                (
                    "CDR_SOIL_PCO2",
                    "surface-layer soil pore-air pCO2",
                    "atm",
                    pco2,
                ),
                (
                    "CDR_ROCK_MASS",
                    "column total end-of-window undissolved feedstock rock mass",
                    "kg m-2",
                    rock,
                ),
                (
                    "CDR_SOIL_SIC",
                    "column total secondary soil inorganic carbon",
                    "mol C m-2",
                    sic,
                ),
                (
                    "CDR_SOIL_AMSI",
                    "column total secondary amorphous silica",
                    "mol Si m-2",
                    amsi,
                ),
                (
                    "CDR_NOX_FLUX",
                    "column-integrated BGC-coupled NOx flux",
                    "g N m-2 s-1",
                    nox,
                ),
                (
                    "CDR_NH3_FRAC",
                    "surface-layer NH3 volatilization fraction",
                    "1",
                    nh3,
                ),
            ] {
                write_time_slice_2d(
                    file,
                    name,
                    &["time", "patch"],
                    long_name,
                    units,
                    t,
                    first,
                    &values,
                )?;
            }
        }
        Ok(())
    }

    fn write_river_history_record(
        &self,
        file: &mut netcdf::FileMut,
        t: usize,
        _first: bool,
    ) -> Result<()> {
        let elapsed_inv = 1.0 / self.elapsed_s.max(1.0e-12);
        let degas_rate = (self.cur_degas_cum - self.base_degas_cum) * elapsed_inv;
        let precip_rate = (self.cur_precip_cum - self.base_precip_cum) * elapsed_inv;
        let ocean_ta_rate = (self.cur_ocean_ta_cum - self.base_ocean_ta_cum) * elapsed_inv;
        let ocean_cdr_rate = (self.cur_ocean_cdr_cum - self.base_ocean_cdr_cum) * elapsed_inv;

        for (name, long_name, units, val) in [
            (
                "CDR_RIV_DEGAS_CO2",
                "mean grid river CO2 degassing flux",
                "mol C s-1",
                degas_rate,
            ),
            (
                "CDR_RIV_CACO3_PRECIP",
                "mean grid river secondary CaCO3 precipitation flux",
                "mol C s-1",
                precip_rate,
            ),
            (
                "CDR_OCEAN_EXPORT_TA",
                "mean river-mouth alkalinity export flux to ocean",
                "mol_c s-1",
                ocean_ta_rate,
            ),
            (
                "CDR_OCEAN_NET_CDR",
                "mean net ocean-captured CDR flux",
                "mol C s-1",
                ocean_cdr_rate,
            ),
        ] {
            write_time_slice_1d(file, name, long_name, units, t, val)?;
        }

        if self.n_river_cells > 0 {
            let rn_inv = 1.0 / (self.riv_steps.max(1) as f64);
            let riv_ph: Vec<f64> = self.riv_ph.iter().map(|v| *v * rn_inv).collect();
            let riv_omega: Vec<f64> = self.riv_omega_cal.iter().map(|v| *v * rn_inv).collect();

            for (name, long_name, units, values) in [
                ("CDR_RIV_PH", "mean river channel water pH", "1", riv_ph),
                (
                    "CDR_RIV_OMEGA_CAL",
                    "mean river channel calcite saturation state Omega",
                    "1",
                    riv_omega,
                ),
            ] {
                write_time_slice_2d(
                    file,
                    name,
                    &["time", "river_cell"],
                    long_name,
                    units,
                    t,
                    false,
                    &values,
                )?;
            }
        }
        Ok(())
    }

    fn reset_window(&mut self) {
        self.steps = 0;
        self.elapsed_s = 0.0;
        self.soil_ph_pw.fill(0.0);
        self.soil_ph_lab.fill(0.0);
        self.soil_pco2.fill(0.0);
        self.rock_mass.fill(0.0);
        self.soil_sic.fill(0.0);
        self.soil_amsi.fill(0.0);
        self.nox_flux_layer.fill(0.0);
        self.nox_flux_col.fill(0.0);
        self.nh3_frac.fill(0.0);
        self.diss_rate.fill(0.0);
        self.net_soil_co2.fill(0.0);
        self.leach_ta.fill(0.0);
        self.leach_dic.fill(0.0);
        self.riv_steps = 0;
        self.riv_ph.fill(0.0);
        self.riv_omega_cal.fill(0.0);
        self.base_degas_cum = self.cur_degas_cum;
        self.base_precip_cum = self.cur_precip_cum;
        self.base_ocean_ta_cum = self.cur_ocean_ta_cum;
        self.base_ocean_cdr_cum = self.cur_ocean_cdr_cum;
    }
}

/// Serialize a partial [`CdrHistoryWindowSnapshot`] sidecar atomically alongside a restart checkpoint.
pub fn write_cdr_hist_window(
    path: &Path,
    snap: Option<&CdrHistoryWindowSnapshot>,
    checkpoint_id: Option<&str>,
) -> Result<()> {
    let Some(snap) = snap else {
        if path.is_file() {
            let _ = std::fs::remove_file(path);
        }
        return Ok(());
    };
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("cannot create {}", parent.display()))?;
        }
    }
    let tmp_path = atomic_temp_path(path, "cdr_hist_win");
    let res = (|| -> Result<()> {
        let mut file = netcdf::create(&tmp_path)
            .with_context(|| format!("cannot create CDR history restart {}", tmp_path.display()))?;
        file.add_attribute("cdr_hist_restart_schema_version", 2_i32)?;
        if let Some(id) = checkpoint_id {
            file.add_attribute(CDR_CHECKPOINT_ID_ATTR, id)?;
        }
        if let Some((suffix, label)) = &snap.provisional_record {
            file.add_attribute("provisional_suffix", suffix.as_str())?;
            file.add_attribute("provisional_label_minutes", *label)?;
        }
        file.add_variable::<i64>("steps", &[])?
            .put_values(&[i64::try_from(snap.steps)?], ..)?;
        file.add_variable::<f64>("elapsed_s", &[])?
            .put_values(&[snap.elapsed_s], ..)?;
        file.add_variable::<i64>("n_patches", &[])?
            .put_values(&[i64::try_from(snap.n_patches)?], ..)?;
        file.add_variable::<i64>("n_river_cells", &[])?
            .put_values(&[i64::try_from(snap.n_river_cells)?], ..)?;
        file.add_variable::<i64>("riv_steps", &[])?
            .put_values(&[i64::try_from(snap.riv_steps)?], ..)?;
        file.add_variable::<i32>("riv_baseline_set", &[])?
            .put_values(&[i32::from(snap.riv_baseline_set)], ..)?;

        for (name, val) in [
            ("base_degas_cum", snap.base_degas_cum),
            ("base_precip_cum", snap.base_precip_cum),
            ("base_ocean_ta_cum", snap.base_ocean_ta_cum),
            ("base_ocean_cdr_cum", snap.base_ocean_cdr_cum),
            ("cur_degas_cum", snap.cur_degas_cum),
            ("cur_precip_cum", snap.cur_precip_cum),
            ("cur_ocean_ta_cum", snap.cur_ocean_ta_cum),
            ("cur_ocean_cdr_cum", snap.cur_ocean_cdr_cum),
        ] {
            file.add_variable::<f64>(name, &[])?
                .put_values(&[val], ..)?;
        }

        if snap.n_patches > 0 {
            file.add_dimension("patch", snap.n_patches)?;
            file.add_dimension("soil_layer", SOIL_LAYERS)?;
            let mask: Vec<i32> = snap
                .active_patch_mask
                .iter()
                .map(|&b| i32::from(b))
                .collect();
            file.add_variable::<i32>("active_patch_mask", &["patch"])?
                .put_values(&mask, ..)?;
            for (name, data) in [
                ("applied_rock_cum", &snap.applied_rock_cum),
                ("nox_flux_col", &snap.nox_flux_col),
                ("diss_rate", &snap.diss_rate),
                ("net_soil_co2", &snap.net_soil_co2),
                ("leach_ta", &snap.leach_ta),
                ("leach_dic", &snap.leach_dic),
            ] {
                file.add_variable::<f64>(name, &["patch"])?
                    .put_values(data, ..)?;
            }
            for (name, data) in [
                ("soil_ph_pw", &snap.soil_ph_pw),
                ("soil_ph_lab", &snap.soil_ph_lab),
                ("soil_pco2", &snap.soil_pco2),
                ("rock_mass", &snap.rock_mass),
                ("soil_sic", &snap.soil_sic),
                ("soil_amsi", &snap.soil_amsi),
                ("nox_flux_layer", &snap.nox_flux_layer),
                ("nh3_frac", &snap.nh3_frac),
            ] {
                file.add_variable::<f64>(name, &["patch", "soil_layer"])?
                    .put_values(data, ..)?;
            }
        }
        if snap.n_river_cells > 0 {
            file.add_dimension("river_cell", snap.n_river_cells)?;
            file.add_variable::<f64>("riv_ph", &["river_cell"])?
                .put_values(&snap.riv_ph, ..)?;
            file.add_variable::<f64>("riv_omega_cal", &["river_cell"])?
                .put_values(&snap.riv_omega_cal, ..)?;
        }
        file.close()
            .with_context(|| format!("cannot close CDR history restart {}", tmp_path.display()))?;
        std::fs::rename(&tmp_path, path)
            .with_context(|| format!("cannot replace CDR history restart {}", path.display()))?;
        Ok(())
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp_path);
    }
    res
}

/// Load a partial [`CdrHistoryWindowSnapshot`] sidecar if present on disk.
pub fn read_cdr_hist_window(path: &Path) -> Result<Option<CdrHistoryWindowSnapshot>> {
    if !path.is_file() {
        return Ok(None);
    }
    let file = netcdf::open(path)
        .with_context(|| format!("cannot open CDR history restart {}", path.display()))?;
    let read_i64 = |name: &str| -> Result<usize> {
        let v = file
            .variable(name)
            .with_context(|| format!("missing {name} in {}", path.display()))?
            .get_values::<i64, _>(..)?
            .into_iter()
            .next()
            .with_context(|| format!("empty {name}"))?;
        usize::try_from(v).with_context(|| format!("negative {name}"))
    };
    let steps = read_i64("steps")?;
    let riv_steps = read_i64("riv_steps")?;
    if steps == 0 && riv_steps == 0 {
        return Ok(None);
    }
    let n_patches = read_i64("n_patches")?;
    let n_river_cells = read_i64("n_river_cells")?;
    let elapsed_s = read_scalar_f64(&file, "elapsed_s")?;
    let riv_baseline_set = read_scalar_i32(&file, "riv_baseline_set")? != 0;

    let pl = n_patches * SOIL_LAYERS;
    let active_patch_mask = if n_patches > 0 {
        read_vec_i32(&file, "active_patch_mask", n_patches)?
            .into_iter()
            .map(|v| v != 0)
            .collect()
    } else {
        Vec::new()
    };
    let v_p = |name: &str| -> Result<Vec<f64>> {
        if n_patches == 0 {
            Ok(Vec::new())
        } else {
            read_vec_f64(&file, name, n_patches)
        }
    };
    let v_pl = |name: &str| -> Result<Vec<f64>> {
        if pl == 0 {
            Ok(Vec::new())
        } else {
            read_vec_f64(&file, name, pl)
        }
    };
    let v_r = |name: &str| -> Result<Vec<f64>> {
        if n_river_cells == 0 {
            Ok(Vec::new())
        } else {
            read_vec_f64(&file, name, n_river_cells)
        }
    };

    let provisional_record = match (
        file.attribute("provisional_suffix")
            .and_then(|a| a.value().ok()),
        file.attribute("provisional_label_minutes")
            .and_then(|a| a.value().ok()),
    ) {
        (Some(netcdf::AttributeValue::Str(s)), Some(netcdf::AttributeValue::Int(lbl))) => {
            Some((s, lbl))
        }
        _ => None,
    };
    let applied_rock_cum = if n_patches > 0 && file.variable("applied_rock_cum").is_some() {
        v_p("applied_rock_cum")?
    } else {
        vec![0.0; n_patches]
    };

    Ok(Some(CdrHistoryWindowSnapshot {
        steps,
        elapsed_s,
        n_patches,
        active_patch_mask,
        soil_ph_pw: v_pl("soil_ph_pw")?,
        soil_ph_lab: v_pl("soil_ph_lab")?,
        soil_pco2: v_pl("soil_pco2")?,
        rock_mass: v_pl("rock_mass")?,
        applied_rock_cum,
        soil_sic: v_pl("soil_sic")?,
        soil_amsi: v_pl("soil_amsi")?,
        nox_flux_layer: v_pl("nox_flux_layer")?,
        nox_flux_col: v_p("nox_flux_col")?,
        nh3_frac: v_pl("nh3_frac")?,
        diss_rate: v_p("diss_rate")?,
        net_soil_co2: v_p("net_soil_co2")?,
        leach_ta: v_p("leach_ta")?,
        leach_dic: v_p("leach_dic")?,
        n_river_cells,
        riv_steps,
        riv_ph: v_r("riv_ph")?,
        riv_omega_cal: v_r("riv_omega_cal")?,
        riv_baseline_set,
        base_degas_cum: read_scalar_f64(&file, "base_degas_cum")?,
        base_precip_cum: read_scalar_f64(&file, "base_precip_cum")?,
        base_ocean_ta_cum: read_scalar_f64(&file, "base_ocean_ta_cum")?,
        base_ocean_cdr_cum: read_scalar_f64(&file, "base_ocean_cdr_cum")?,
        cur_degas_cum: read_scalar_f64(&file, "cur_degas_cum")?,
        cur_precip_cum: read_scalar_f64(&file, "cur_precip_cum")?,
        cur_ocean_ta_cum: read_scalar_f64(&file, "cur_ocean_ta_cum")?,
        cur_ocean_cdr_cum: read_scalar_f64(&file, "cur_ocean_cdr_cum")?,
        provisional_record,
        checkpoint_id: read_checkpoint_id_attr(&file, path)?,
    }))
}

fn write_time_slice_1d(
    file: &mut netcdf::FileMut,
    name: &str,
    long_name: &str,
    units: &str,
    t: usize,
    value: f64,
) -> Result<()> {
    if file.variable(name).is_none() {
        let mut var = file.add_variable::<f64>(name, &["time"])?;
        var.put_attribute("long_name", long_name)?;
        var.put_attribute("units", units)?;
        var.put_attribute("_FillValue", CDR_FILL_VALUE)?;
        if t > 0 {
            let fill_vals = vec![CDR_FILL_VALUE; t];
            var.put_values(&fill_vals, 0..t)?;
        }
    }
    file.variable_mut(name)
        .with_context(|| format!("CDR history missing {name}"))?
        .put_values(&[value], t..t + 1)?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn write_time_slice_2d(
    file: &mut netcdf::FileMut,
    name: &str,
    dims: &[&str],
    long_name: &str,
    units: &str,
    t: usize,
    _first: bool,
    values: &[f64],
) -> Result<()> {
    if file.variable(name).is_none() {
        let mut var = file.add_variable::<f64>(name, dims)?;
        var.put_attribute("long_name", long_name)?;
        var.put_attribute("units", units)?;
        var.put_attribute("_FillValue", CDR_FILL_VALUE)?;
        if t > 0 && !values.is_empty() {
            let fill_rows = vec![CDR_FILL_VALUE; t * values.len()];
            var.put_values(&fill_rows, (0..t, ..))?;
        }
    }
    file.variable_mut(name)
        .with_context(|| format!("CDR history missing {name}"))?
        .put_values(values, (t..t + 1, ..))?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn write_time_slice_3d(
    file: &mut netcdf::FileMut,
    name: &str,
    dims: &[&str],
    long_name: &str,
    units: &str,
    t: usize,
    _first: bool,
    values: &[f64],
) -> Result<()> {
    if file.variable(name).is_none() {
        let mut var = file.add_variable::<f64>(name, dims)?;
        var.put_attribute("long_name", long_name)?;
        var.put_attribute("units", units)?;
        var.put_attribute("_FillValue", CDR_FILL_VALUE)?;
        if t > 0 && !values.is_empty() {
            let fill_rows = vec![CDR_FILL_VALUE; t * values.len()];
            var.put_values(&fill_rows, (0..t, .., ..))?;
        }
    }
    file.variable_mut(name)
        .with_context(|| format!("CDR history missing {name}"))?
        .put_values(values, (t..t + 1, .., ..))?;
    Ok(())
}

#[derive(Default)]
struct HistoryPrunePlan {
    target_drop_indices: Vec<usize>,
    target_existing_len: usize,
    other_drops: Vec<(PathBuf, Vec<usize>)>,
}

fn is_valid_history_scalar(v: f64) -> bool {
    v.is_finite() && (v - CDR_FILL_VALUE).abs() > 1.0e20 && v.abs() < 1.0e30
}

enum CopiedVarData {
    I32(Vec<i32>),
    F64(Vec<f64>),
}

struct CopiedVar {
    name: String,
    dims: Vec<String>,
    attrs: Vec<(String, netcdf::AttributeValue)>,
    has_time_dim: bool,
    data: CopiedVarData,
}

/// Remove the specified time-slice indices from `path` (deleting the NetCDF file when no
/// remaining slices exist, or atomically rewriting the remaining slices).
fn remove_history_time_slices(path: &Path, drop_indices: &[usize]) -> Result<()> {
    if !path.is_file() || drop_indices.is_empty() {
        return Ok(());
    }
    let existing_len = {
        let file = netcdf::open(path)
            .with_context(|| format!("cannot open CDR history {}", path.display()))?;
        let Some(time_var) = file.variable("time") else {
            return Ok(());
        };
        time_var.len()
    };
    let kept_indices: Vec<usize> = (0..existing_len)
        .filter(|idx| !drop_indices.contains(idx))
        .collect();
    if kept_indices.len() == existing_len {
        return Ok(());
    }
    if kept_indices.is_empty() {
        std::fs::remove_file(path)
            .with_context(|| format!("cannot remove stale CDR history {}", path.display()))?;
        return Ok(());
    }

    let tmp_path = atomic_temp_path(path, "trim");
    let rewrite = (|| -> Result<()> {
        write_trimmed_history_file(path, &tmp_path, &kept_indices)?;
        std::fs::rename(&tmp_path, path)
            .with_context(|| format!("cannot replace CDR history {}", path.display()))?;
        Ok(())
    })();
    if rewrite.is_err() {
        let _ = std::fs::remove_file(&tmp_path);
    }
    rewrite
}

fn write_trimmed_history_file(
    src_path: &Path,
    dst_path: &Path,
    kept_indices: &[usize],
) -> Result<()> {
    let file = netcdf::open(src_path)
        .with_context(|| format!("cannot open CDR history {}", src_path.display()))?;
    let kept_len = kept_indices.len();

    let mut global_attrs = Vec::new();
    for attr in file.attributes() {
        global_attrs.push((attr.name().to_owned(), attr.value()?));
    }
    let mut non_time_dims = Vec::new();
    for dim in file.dimensions() {
        if dim.name() != "time" {
            non_time_dims.push((dim.name().to_owned(), dim.len()));
        }
    }
    let mut copied_vars = Vec::new();
    for var in file.variables() {
        let name = var.name();
        let dims: Vec<String> = var
            .dimensions()
            .iter()
            .map(|d| d.name().to_owned())
            .collect();
        let has_time_dim = dims.first().is_some_and(|d| d == "time");
        let mut attrs = Vec::new();
        for attr in var.attributes() {
            attrs.push((attr.name().to_owned(), attr.value()?));
        }
        let is_int = matches!(var.vartype(), netcdf::types::NcVariableType::Int(_));
        let data = if !has_time_dim {
            if is_int {
                CopiedVarData::I32(var.get_values::<i32, _>(..)?)
            } else {
                CopiedVarData::F64(var.get_values::<f64, _>(..)?)
            }
        } else {
            let stride = var
                .dimensions()
                .iter()
                .skip(1)
                .map(|d| d.len())
                .product::<usize>()
                .max(1);
            if is_int {
                let raw = var.get_values::<i32, _>(..)?;
                let mut filtered = Vec::with_capacity(kept_len * stride);
                for &idx in kept_indices {
                    let start = idx * stride;
                    let end = start + stride;
                    ensure!(
                        end <= raw.len(),
                        "CDR history variable {name} in {} shorter than expected time extent",
                        src_path.display()
                    );
                    filtered.extend_from_slice(&raw[start..end]);
                }
                CopiedVarData::I32(filtered)
            } else {
                let raw = var.get_values::<f64, _>(..)?;
                let mut filtered = Vec::with_capacity(kept_len * stride);
                for &idx in kept_indices {
                    let start = idx * stride;
                    let end = start + stride;
                    ensure!(
                        end <= raw.len(),
                        "CDR history variable {name} in {} shorter than expected time extent",
                        src_path.display()
                    );
                    filtered.extend_from_slice(&raw[start..end]);
                }
                CopiedVarData::F64(filtered)
            }
        };
        copied_vars.push(CopiedVar {
            name,
            dims,
            attrs,
            has_time_dim,
            data,
        });
    }
    drop(file);

    let mut out = netcdf::create(dst_path)
        .with_context(|| format!("cannot create temporary CDR history {}", dst_path.display()))?;
    for (name, val) in global_attrs {
        out.add_attribute(name.as_str(), val)?;
    }
    out.add_unlimited_dimension("time")?;
    for (name, len) in &non_time_dims {
        out.add_dimension(name, *len)?;
    }
    for var_spec in &copied_vars {
        let dim_refs: Vec<&str> = var_spec.dims.iter().map(String::as_str).collect();
        match &var_spec.data {
            CopiedVarData::I32(vals) => {
                let mut v = out.add_variable::<i32>(&var_spec.name, &dim_refs)?;
                for (aname, aval) in &var_spec.attrs {
                    v.put_attribute(aname.as_str(), aval.clone())?;
                }
                if !var_spec.has_time_dim {
                    v.put_values(vals, ..)?;
                } else {
                    match dim_refs.len() {
                        1 => v.put_values(vals, 0..kept_len)?,
                        other => anyhow::bail!(
                            "unsupported CDR integer history variable rank {other} for {}",
                            var_spec.name
                        ),
                    }
                }
            }
            CopiedVarData::F64(vals) => {
                let mut v = out.add_variable::<f64>(&var_spec.name, &dim_refs)?;
                for (aname, aval) in &var_spec.attrs {
                    v.put_attribute(aname.as_str(), aval.clone())?;
                }
                if !var_spec.has_time_dim {
                    v.put_values(vals, ..)?;
                } else {
                    match dim_refs.len() {
                        1 => v.put_values(vals, 0..kept_len)?,
                        2 => v.put_values(vals, (0..kept_len, ..))?,
                        3 => v.put_values(vals, (0..kept_len, .., ..))?,
                        other => anyhow::bail!(
                            "unsupported CDR history variable rank {other} for {}",
                            var_spec.name
                        ),
                    }
                }
            }
        }
    }
    out.close()
        .with_context(|| format!("cannot close temporary CDR history {}", dst_path.display()))?;
    Ok(())
}

fn fill_existing_vars_at_slot(file: &mut netcdf::FileMut, t: usize, names: &[&str]) -> Result<()> {
    for &name in names {
        let Some(mut var) = file.variable_mut(name) else {
            continue;
        };
        let dims: Vec<usize> = var.dimensions().iter().map(|d| d.len()).collect();
        match dims.len() {
            1 => {
                var.put_values(&[CDR_FILL_VALUE], t..t + 1)?;
            }
            2 => {
                let fill = vec![CDR_FILL_VALUE; dims[1]];
                var.put_values(&fill, (t..t + 1, ..))?;
            }
            3 => {
                let fill = vec![CDR_FILL_VALUE; dims[1] * dims[2]];
                var.put_values(&fill, (t..t + 1, .., ..))?;
            }
            rank => {
                anyhow::bail!("unsupported CDR history variable rank {rank} for {name}");
            }
        }
    }
    Ok(())
}

fn begin_style_time(time: CalendarTime) -> CalendarTime {
    if time.seconds < 86_400 {
        return time;
    }
    let days = if is_leap_year(time.year) { 366 } else { 365 };
    if time.julian_day < days {
        CalendarTime {
            year: time.year,
            julian_day: time.julian_day + 1,
            seconds: 0,
        }
    } else {
        CalendarTime {
            year: time.year + 1,
            julian_day: 1,
            seconds: 0,
        }
    }
}
