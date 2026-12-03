//! Spatial ancillary NetCDF dataset readers for CDR / ERW:
//! - Direct SoilGrids v2 250 m directory reader (`phh2o_*cm_mean_250m.nc`, `cec_*cm_mean_250m.nc`)
//!   with O(1) single-pixel slicing (`[ilat, ilon]`) so multi-gigabyte global tiles need minimal RAM;
//! - Pre-gridded 2D/3D soil pH & CEC NetCDF reader (e.g., `soilgrids_v2_phh2o_cec_0p5deg.nc`) with
//!   overlap-weighted vertical interpolation onto CoLM's 10 soil layers;
//! - Spatially varying ERW application rate map (`rate_t_ha(lat, lon)`);
//! - Spatially varying river background water chemistry (`bg_alk_mol_l`, `bg_dic_mol_l`,
//!   `bg_ca_mol_l`, `bg_mg_mol_l` on `(lat, lon)`, e.g. gridded GLORICH v01).

use std::path::{Path, PathBuf};

use anyhow::{ensure, Context, Result};
use colm_core::cdr::{RiverCdrConfig, SOIL_LAYERS};

/// Sampled vertical initial `(soil_ph_0, cec_molc_m2)` pair over CoLM's 10 soil layers.
pub type SoilProfilePair = (Option<[f64; SOIL_LAYERS]>, Option<[f64; SOIL_LAYERS]>);

use crate::river::network::RiverNetwork;

/// SoilGrids v2 standard 6 soil depth intervals `[top_m, bot_m]` matching `{05,515,1530,3060,60100,100200}cm`.
const SOILGRIDS_HORIZONS: [(&str, f64, f64); 6] = [
    ("05cm", 0.00, 0.05),
    ("515cm", 0.05, 0.15),
    ("1530cm", 0.15, 0.30),
    ("3060cm", 0.30, 0.60),
    ("60100cm", 0.60, 1.00),
    ("100200cm", 1.00, 2.00),
];

/// Cached in-memory gridded variable (2D `[lat, lon]` or 3D `[depth, lat, lon]`) for fast spatial lookup.
#[derive(Debug, Clone, PartialEq)]
struct GriddedField {
    lat: Vec<f64>,
    lon: Vec<f64>,
    lon_monotonic: bool,
    /// Depth intervals `(top_m, bot_m)` per depth slice; length 1 for 2D fields.
    depths_m: Vec<(f64, f64)>,
    /// Flattened `[d * nlat * nlon + j * nlon + i]`, `NaN` for missing/fill.
    values: Vec<f64>,
}

impl GriddedField {
    fn load(path: &Path, candidate_vars: &[&str]) -> Result<Self> {
        let file = netcdf::open(path)
            .with_context(|| format!("cannot open gridded NetCDF {}", path.display()))?;
        let lat = read_coord(&file, &["lat", "latitude", "y"])
            .with_context(|| format!("missing latitude coordinate in {}", path.display()))?;
        let lon = read_coord(&file, &["lon", "longitude", "x"])
            .with_context(|| format!("missing longitude coordinate in {}", path.display()))?;
        let var_name = candidate_vars
            .iter()
            .copied()
            .find(|name| file.variable(name).is_some())
            .with_context(|| {
                format!(
                    "{} has none of candidate variables {:?}",
                    path.display(),
                    candidate_vars
                )
            })?;
        let var = file.variable(var_name).expect("checked above");
        let ndim = var.dimensions().len();
        ensure!(
            ndim == 2 || ndim == 3,
            "{}: variable {var_name} must be 2D or 3D, got {ndim}D",
            path.display()
        );
        let total_len: usize = var.dimensions().iter().map(|d| d.len()).product();
        ensure!(
            total_len <= 40_000_000,
            "{}: gridded field {var_name} has {total_len} elements; use soilgrids_dir for raw 250 m tiles",
            path.display()
        );

        let depths_m = if ndim == 3 {
            let ndep = var.dimensions()[0].len();
            read_depth_intervals(&file, ndep)
        } else {
            vec![(0.0, 2.0)]
        };

        let fill = attr_f64(&var, "_FillValue").or_else(|| attr_f64(&var, "missing_value"));
        let raw = var
            .get_values::<f64, _>(..)
            .with_context(|| format!("cannot read {var_name} from {}", path.display()))?;
        let nlat = lat.len();
        let nlon = lon.len();
        ensure!(
            raw.len() == depths_m.len() * nlat * nlon,
            "{}: {var_name} shape mismatch (len {} != {}*{}*{})",
            path.display(),
            raw.len(),
            depths_m.len(),
            nlat,
            nlon
        );

        let values = raw
            .into_iter()
            .map(|v| {
                if !v.is_finite()
                    || fill.is_some_and(|f| (v - f).abs() <= 1.0e-6 * f.abs().max(1.0))
                {
                    f64::NAN
                } else {
                    v
                }
            })
            .collect();

        let lon_monotonic = is_monotonic(&lon);
        Ok(Self {
            lat,
            lon,
            lon_monotonic,
            depths_m,
            values,
        })
    }

    /// Nearest-neighbor sample across all depth slices at `(lon_deg, lat_deg)`.
    /// Returns `None` outside the grid's spatial bounds.
    fn sample_column(&self, lon_deg: f64, lat_deg: f64) -> Option<Vec<((f64, f64), f64)>> {
        let j = nearest_bounded_lat_index(&self.lat, lat_deg)?;
        let i = nearest_periodic_lon_index(&self.lon, lon_deg, self.lon_monotonic)?;
        let nlat = self.lat.len();
        let nlon = self.lon.len();
        let mut out = Vec::with_capacity(self.depths_m.len());
        let mut any_valid = false;
        for (d, &(top_m, bot_m)) in self.depths_m.iter().enumerate() {
            let val = self.values[d * nlat * nlon + j * nlon + i];
            if val.is_finite() {
                any_valid = true;
            }
            out.push(((top_m, bot_m), val));
        }
        any_valid.then_some(out)
    }

    fn sample_2d(&self, lon_deg: f64, lat_deg: f64) -> Option<f64> {
        let j = nearest_bounded_lat_index(&self.lat, lat_deg)?;
        let i = nearest_periodic_lon_index(&self.lon, lon_deg, self.lon_monotonic)?;
        let v = self.values[j * self.lon.len() + i];
        v.is_finite().then_some(v)
    }
}

/// Handle to one SoilGrids 250 m horizon file (reads coordinates once, reads 1 pixel on demand).
#[derive(Debug, Clone, PartialEq)]
struct SoilGridsTile {
    path: PathBuf,
    top_m: f64,
    bot_m: f64,
    lat: Vec<f64>,
    lon: Vec<f64>,
    lon_monotonic: bool,
    fill: i16,
}

impl SoilGridsTile {
    fn open(path: PathBuf, top_m: f64, bot_m: f64) -> Result<Self> {
        let file = netcdf::open(&path)
            .with_context(|| format!("cannot open SoilGrids tile {}", path.display()))?;
        let lat = read_coord(&file, &["lat", "latitude"])
            .with_context(|| format!("SoilGrids tile {} missing lat", path.display()))?;
        let lon = read_coord(&file, &["lon", "longitude"])
            .with_context(|| format!("SoilGrids tile {} missing lon", path.display()))?;
        let var = file
            .variable("Band1")
            .with_context(|| format!("SoilGrids tile {} missing Band1", path.display()))?;
        let fill = attr_f64(&var, "_FillValue").unwrap_or(-32768.0) as i16;
        let lon_monotonic = is_monotonic(&lon);
        Ok(Self {
            path,
            top_m,
            bot_m,
            lat,
            lon,
            lon_monotonic,
            fill,
        })
    }

    fn sample_pixel(&self, lon_deg: f64, lat_deg: f64) -> Result<Option<f64>> {
        let Some(j) = nearest_bounded_lat_index(&self.lat, lat_deg) else {
            return Ok(None);
        };
        let Some(i) = nearest_periodic_lon_index(&self.lon, lon_deg, self.lon_monotonic) else {
            return Ok(None);
        };
        let file = netcdf::open(&self.path)
            .with_context(|| format!("cannot reopen SoilGrids tile {}", self.path.display()))?;
        let var = file
            .variable("Band1")
            .with_context(|| format!("SoilGrids tile {} missing Band1", self.path.display()))?;
        let val = var.get_values::<i16, _>([j..=j, i..=i]).with_context(|| {
            format!(
                "failed reading pixel [{j},{i}] from {}",
                self.path.display()
            )
        })?;
        let raw = val.first().copied().unwrap_or(self.fill);
        if raw == self.fill || raw < 0 {
            Ok(None)
        } else {
            Ok(Some(f64::from(raw)))
        }
    }
}

/// Spatial soil initial pH & CEC loader supporting pre-gridded NetCDF files and raw 250 m SoilGrids directories.
#[derive(Debug, Clone, PartialEq)]
pub struct SpatialSoilChemReader {
    ph_field: Option<GriddedField>,
    cec_field: Option<GriddedField>,
    ph_tiles: Vec<SoilGridsTile>,
    cec_tiles: Vec<SoilGridsTile>,
}

impl SpatialSoilChemReader {
    /// Load configured spatial soil pH / CEC sources (any combination may be `None`).
    pub fn open(
        soilgrids_dir: Option<&Path>,
        soil_ph_file: Option<&Path>,
        cec_file: Option<&Path>,
    ) -> Result<Option<Self>> {
        if soilgrids_dir.is_none() && soil_ph_file.is_none() && cec_file.is_none() {
            return Ok(None);
        }
        let ph_field = soil_ph_file
            .map(|p| GriddedField::load(p, &["phh2o", "soil_ph", "ph", "Band1"]))
            .transpose()?;
        let cec_field = cec_file
            .map(|p| GriddedField::load(p, &["cec", "cec_mmol_kg", "Band1"]))
            .transpose()?;

        let mut ph_tiles = Vec::new();
        let mut cec_tiles = Vec::new();
        if let Some(dir) = soilgrids_dir {
            ensure!(
                dir.is_dir(),
                "erw.soil.soilgrids_dir does not exist or is not a directory: {}",
                dir.display()
            );
            for (tag, top_m, bot_m) in SOILGRIDS_HORIZONS {
                let ph_path = dir.join(format!("phh2o_{tag}_mean_250m.nc"));
                if ph_path.is_file() {
                    ph_tiles.push(SoilGridsTile::open(ph_path, top_m, bot_m)?);
                }
                let cec_path = dir.join(format!("cec_{tag}_mean_250m.nc"));
                if cec_path.is_file() {
                    cec_tiles.push(SoilGridsTile::open(cec_path, top_m, bot_m)?);
                }
            }
            ensure!(
                !ph_tiles.is_empty() || !cec_tiles.is_empty(),
                "no SoilGrids 250m files (phh2o_*_mean_250m.nc / cec_*_mean_250m.nc) found in {}",
                dir.display()
            );
        }

        Ok(Some(Self {
            ph_field,
            cec_field,
            ph_tiles,
            cec_tiles,
        }))
    }

    /// Sample initial porewater pH `[-]` and CEC `[mol_c m-2]` vertically interpolated onto CoLM's
    /// 10 soil layers at `(lon_deg, lat_deg)`.
    ///
    /// Explicit `soil_ph_file` / `cec_file` take precedence over `soilgrids_dir` when both exist.
    pub fn sample_patch(
        &self,
        lon_deg: f64,
        lat_deg: f64,
        layer_dz_m: &[f64; SOIL_LAYERS],
        bulk_density_kg_m3: &[f64; SOIL_LAYERS],
    ) -> Result<SoilProfilePair> {
        let ph = self.sample_ph_layers(lon_deg, lat_deg, layer_dz_m)?;
        let cec = self.sample_cec_layers(lon_deg, lat_deg, layer_dz_m, bulk_density_kg_m3)?;
        Ok((ph, cec))
    }

    fn sample_ph_layers(
        &self,
        lon_deg: f64,
        lat_deg: f64,
        layer_dz_m: &[f64; SOIL_LAYERS],
    ) -> Result<Option<[f64; SOIL_LAYERS]>> {
        let samples = if let Some(field) = &self.ph_field {
            field.sample_column(lon_deg, lat_deg)
        } else if !self.ph_tiles.is_empty() {
            let mut out = Vec::with_capacity(self.ph_tiles.len());
            for tile in &self.ph_tiles {
                let v = tile.sample_pixel(lon_deg, lat_deg)?.map(|raw| raw * 0.1);
                out.push(((tile.top_m, tile.bot_m), v.unwrap_or(f64::NAN)));
            }
            out.iter().any(|(_, v)| v.is_finite()).then_some(out)
        } else {
            None
        };

        let Some(mut slices) = samples else {
            return Ok(None);
        };
        // Auto-convert integer SoilGrids pH*10 convention if unscaled file was supplied directly.
        for (_, v) in &mut slices {
            if v.is_finite() && *v > 14.0 {
                *v *= 0.1;
            }
            if v.is_finite() {
                *v = v.clamp(2.5, 10.5);
            }
        }
        Ok(interpolate_to_colm_layers(&slices, layer_dz_m))
    }

    fn sample_cec_layers(
        &self,
        lon_deg: f64,
        lat_deg: f64,
        layer_dz_m: &[f64; SOIL_LAYERS],
        bulk_density_kg_m3: &[f64; SOIL_LAYERS],
    ) -> Result<Option<[f64; SOIL_LAYERS]>> {
        let samples = if let Some(field) = &self.cec_field {
            field.sample_column(lon_deg, lat_deg)
        } else if !self.cec_tiles.is_empty() {
            let mut out = Vec::with_capacity(self.cec_tiles.len());
            for tile in &self.cec_tiles {
                let v = tile.sample_pixel(lon_deg, lat_deg)?.unwrap_or(f64::NAN);
                out.push(((tile.top_m, tile.bot_m), v));
            }
            out.iter().any(|(_, v)| v.is_finite()).then_some(out)
        } else {
            None
        };

        let Some(slices) = samples else {
            return Ok(None);
        };
        let Some(cec_mmol_kg) = interpolate_to_colm_layers(&slices, layer_dz_m) else {
            return Ok(None);
        };
        let mut cec_molc_m2 = [0.0_f64; SOIL_LAYERS];
        for j in 0..SOIL_LAYERS {
            // Convert SoilGrids CEC [mmol_c / kg_soil] -> areal capacity [mol_c / m2] per layer.
            cec_molc_m2[j] =
                (cec_mmol_kg[j].max(1.0) * 1.0e-3 * bulk_density_kg_m3[j] * layer_dz_m[j]).max(0.1);
        }
        Ok(Some(cec_molc_m2))
    }
}

/// Spatially varying ERW application rate reader (`rate_t_ha(lat, lon)` `[t ha-1 yr-1]`).
#[derive(Debug, Clone, PartialEq)]
pub struct SpatialApplicationMapReader {
    field: GriddedField,
}

impl SpatialApplicationMapReader {
    pub fn open(path: &Path) -> Result<Self> {
        let field = GriddedField::load(
            path,
            &["rate_t_ha", "erw_rate", "application_rate", "Band1"],
        )?;
        Ok(Self { field })
    }

    /// Sample annual rock application rate `[t ha-1 yr-1]` at `(lon_deg, lat_deg)`.
    /// Missing / fill cells evaluate to `0.0`.
    pub fn sample_rate_t_ha(&self, lon_deg: f64, lat_deg: f64) -> f64 {
        self.field
            .sample_2d(lon_deg, lat_deg)
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(0.0)
    }
}

/// Per-cell background river hydrochemistry `[mol L-1]` sampled for CoLM's river network.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RiverCellBackground {
    pub alk_mol_l: f64,
    pub dic_mol_l: f64,
    pub ca_mol_l: f64,
    pub mg_mol_l: f64,
}

/// Load spatially varying background river chemistry onto all unit catchments of `net`.
pub fn load_river_cell_background(
    path: &Path,
    net: &RiverNetwork,
    defaults: &RiverCdrConfig,
) -> Result<Vec<RiverCellBackground>> {
    let alk = GriddedField::load(path, &["bg_alk_mol_l", "alk_mol_l", "alkalinity"])?;
    let dic = GriddedField::load(path, &["bg_dic_mol_l", "dic_mol_l", "dic"])?;
    let ca = GriddedField::load(path, &["bg_ca_mol_l", "ca_mol_l", "ca"])?;
    let mg = GriddedField::load(path, &["bg_mg_mol_l", "mg_mol_l", "mg"])?;

    ensure!(
        net.nlon > 0 && net.nlat > 0,
        "river network grid dimensions ({}, {}) must be positive",
        net.nlon,
        net.nlat
    );
    let del_lon = 360.0 / net.nlon as f64;
    let del_lat = 180.0 / net.nlat as f64;

    let mut out = Vec::with_capacity(net.len());
    for i in 0..net.len() {
        // CoLM LatLonGrid::define_by_ndims ordering: x is 1-based W->E from -180, y is 1-based N->S from +90.
        let lon_deg = -180.0 + (f64::from(net.x[i]) - 0.5) * del_lon;
        let lat_deg = 90.0 - (f64::from(net.y[i]) - 0.5) * del_lat;
        out.push(RiverCellBackground {
            alk_mol_l: alk
                .sample_2d(lon_deg, lat_deg)
                .filter(|v| *v > 0.0)
                .unwrap_or(defaults.default_bg_alk_mol_l),
            dic_mol_l: dic
                .sample_2d(lon_deg, lat_deg)
                .filter(|v| *v > 0.0)
                .unwrap_or(defaults.default_bg_dic_mol_l),
            ca_mol_l: ca
                .sample_2d(lon_deg, lat_deg)
                .filter(|v| *v > 0.0)
                .unwrap_or(defaults.default_bg_ca_mol_l),
            mg_mol_l: mg
                .sample_2d(lon_deg, lat_deg)
                .filter(|v| *v > 0.0)
                .unwrap_or(defaults.default_bg_mg_mol_l),
        });
    }
    Ok(out)
}

fn interpolate_to_colm_layers(
    slices: &[((f64, f64), f64)],
    layer_dz_m: &[f64; SOIL_LAYERS],
) -> Option<[f64; SOIL_LAYERS]> {
    let valid_slices: Vec<((f64, f64), f64)> = slices
        .iter()
        .copied()
        .filter(|(_, v)| v.is_finite())
        .collect();
    if valid_slices.is_empty() {
        return None;
    }

    let mut out = [0.0_f64; SOIL_LAYERS];
    let mut z_top = 0.0_f64;
    for j in 0..SOIL_LAYERS {
        let z_bot = z_top + layer_dz_m[j].max(1.0e-4);
        let mut w_sum = 0.0_f64;
        let mut val_sum = 0.0_f64;
        for &((h_top, h_bot), v) in &valid_slices {
            let overlap = (z_bot.min(h_bot) - z_top.max(h_top)).max(0.0);
            if overlap > 0.0 {
                w_sum += overlap;
                val_sum += overlap * v;
            }
        }
        out[j] = if w_sum > 0.0 {
            val_sum / w_sum
        } else {
            // CoLM deeper soil layers (2.0..3.43 m) extend beyond SoilGrids 2.0 m: use deepest horizon.
            valid_slices
                .last()
                .map(|(_, v)| *v)
                .unwrap_or(valid_slices[0].1)
        };
        z_top = z_bot;
    }
    Some(out)
}

fn read_coord(file: &netcdf::File, candidates: &[&str]) -> Result<Vec<f64>> {
    let name = candidates
        .iter()
        .copied()
        .find(|n| file.variable(n).is_some())
        .with_context(|| format!("none of coordinate variables {candidates:?} found"))?;
    let vals = file
        .variable(name)
        .expect("checked above")
        .get_values::<f64, _>(..)?;
    ensure!(!vals.is_empty(), "coordinate {name} is empty");
    Ok(vals)
}

fn read_depth_intervals(file: &netcdf::File, ndep: usize) -> Vec<(f64, f64)> {
    if let (Some(top_v), Some(bot_v)) =
        (file.variable("depth_top_cm"), file.variable("depth_bot_cm"))
    {
        if let (Ok(tops), Ok(bots)) = (
            top_v.get_values::<f64, _>(..),
            bot_v.get_values::<f64, _>(..),
        ) {
            if tops.len() == ndep && bots.len() == ndep {
                return tops
                    .into_iter()
                    .zip(bots)
                    .map(|(t, b)| (t * 0.01, b * 0.01))
                    .collect();
            }
        }
    }
    if ndep == SOILGRIDS_HORIZONS.len() {
        return SOILGRIDS_HORIZONS
            .iter()
            .map(|(_, t, b)| (*t, *b))
            .collect();
    }
    (0..ndep)
        .map(|d| {
            let dz = 2.0 / ndep as f64;
            (d as f64 * dz, (d + 1) as f64 * dz)
        })
        .collect()
}

fn attr_f64(var: &netcdf::Variable, name: &str) -> Option<f64> {
    match var.attribute(name)?.value().ok()? {
        netcdf::AttributeValue::Double(v) => Some(v),
        netcdf::AttributeValue::Float(v) => Some(f64::from(v)),
        netcdf::AttributeValue::Int(v) => Some(f64::from(v)),
        netcdf::AttributeValue::Short(v) => Some(f64::from(v)),
        netcdf::AttributeValue::Longlong(v) => Some(v as f64),
        netcdf::AttributeValue::Uchar(v) => Some(f64::from(v)),
        netcdf::AttributeValue::Ushort(v) => Some(f64::from(v)),
        netcdf::AttributeValue::Uint(v) => Some(f64::from(v)),
        netcdf::AttributeValue::Ulonglong(v) => Some(v as f64),
        netcdf::AttributeValue::Schar(v) => Some(f64::from(v)),
        _ => None,
    }
}

fn is_monotonic(axis: &[f64]) -> bool {
    axis.windows(2).all(|w| w[1] >= w[0]) || axis.windows(2).all(|w| w[1] <= w[0])
}

fn angular_diff_deg(a: f64, b: f64) -> f64 {
    ((a - b + 180.0).rem_euclid(360.0) - 180.0).abs()
}

fn local_half_step_linear(axis: &[f64], idx: usize) -> f64 {
    if axis.len() < 2 {
        return 0.5;
    }
    let left = (idx > 0).then(|| (axis[idx] - axis[idx - 1]).abs());
    let right = (idx + 1 < axis.len()).then(|| (axis[idx + 1] - axis[idx]).abs());
    let span = match (left, right) {
        (Some(l), Some(r)) => l.max(r),
        (Some(l), None) => l,
        (None, Some(r)) => r,
        (None, None) => 1.0,
    };
    0.5 * span.max(1.0e-9)
}

fn local_half_step_angular(axis: &[f64], idx: usize) -> f64 {
    if axis.len() < 2 {
        return 0.5;
    }
    let left = (idx > 0).then(|| angular_diff_deg(axis[idx], axis[idx - 1]));
    let right = (idx + 1 < axis.len()).then(|| angular_diff_deg(axis[idx + 1], axis[idx]));
    let span = match (left, right) {
        (Some(l), Some(r)) => l.max(r),
        (Some(l), None) => l,
        (None, Some(r)) => r,
        (None, None) => 1.0,
    };
    0.5 * span.max(1.0e-9)
}

fn nearest_bounded_lat_index(axis: &[f64], lat_deg: f64) -> Option<usize> {
    let idx = nearest_index(axis, lat_deg)?;
    let dist = (axis[idx] - lat_deg).abs();
    let half_step = local_half_step_linear(axis, idx);
    (dist <= half_step + 1.0e-9).then_some(idx)
}

fn nearest_periodic_lon_index(axis: &[f64], lon_deg: f64, monotonic: bool) -> Option<usize> {
    if axis.is_empty() || !lon_deg.is_finite() {
        return None;
    }
    let best_i = if monotonic {
        let base = lon_deg.rem_euclid(360.0);
        let mut best: Option<(usize, f64)> = None;
        for shift in [-360.0, 0.0, 360.0] {
            if let Some(cand) = nearest_index(axis, base + shift) {
                let d = angular_diff_deg(axis[cand], lon_deg);
                if best.is_none_or(|(_, bd)| d < bd) {
                    best = Some((cand, d));
                }
            }
        }
        best?.0
    } else {
        axis.iter()
            .enumerate()
            .filter(|(_, x)| x.is_finite())
            .min_by(|(_, a), (_, b)| {
                angular_diff_deg(**a, lon_deg).total_cmp(&angular_diff_deg(**b, lon_deg))
            })?
            .0
    };
    let dist = angular_diff_deg(axis[best_i], lon_deg);
    let half_step = local_half_step_angular(axis, best_i);
    (dist <= half_step + 1.0e-9).then_some(best_i)
}

fn nearest_index(axis: &[f64], target: f64) -> Option<usize> {
    if axis.is_empty() || !target.is_finite() {
        return None;
    }
    let len = axis.len();
    if len == 1 {
        return Some(0);
    }
    let ascending = axis[len - 1] >= axis[0];
    let pos = if ascending {
        axis.partition_point(|&x| x < target)
    } else {
        axis.partition_point(|&x| x > target)
    };
    if pos == 0 {
        Some(0)
    } else if pos >= len {
        Some(len - 1)
    } else {
        let d0 = (axis[pos - 1] - target).abs();
        let d1 = (axis[pos] - target).abs();
        Some(if d0 <= d1 { pos - 1 } else { pos })
    }
}
