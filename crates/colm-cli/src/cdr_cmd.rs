//! CLI subcommands backing CoLM-Desktop CDR / ERW configuration, PSD preview,
//! paired Control case cloning, and companion carbon-ledger history summaries.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{bail, ensure, Context, Result};
use colm_core::cdr::{
    build_default_psd, builtin_minerals, parse_psd_csv_str, resolve_basalt_preset, ApplicationMode,
    BgcCdrConfig, BufferMode, CdrConfig, ErwApplicationConfig, ErwFeedstockConfig, ErwSoilConfig,
    RiverBackgroundMode, RiverCdrConfig, SoilTextureClass, WettingMode,
};
use serde::{Deserialize, Serialize};

use crate::{Layout, Opts};

const PRESET_NAMES: [&str; 6] = [
    "Blue_Ridge_2_CaCO3",
    "Blue_Ridge_2",
    "Minnesota_1",
    "New_Jersey_1",
    "Oregon_1",
    "US_Basalt_Avg",
];

pub fn dispatch(cmd: &str, opts: &Opts) -> Result<()> {
    match cmd {
        "cdr-config-get" => cmd_config_get(&opts.positional_case()?),
        "cdr-config-set" => {
            let case = opts.positional_case()?;
            let json = if let Some(path) = opts.get("--json-file") {
                std::fs::read_to_string(&path)
                    .with_context(|| format!("cannot read --json-file {path}"))?
            } else {
                opts.need_str("--json")?
            };
            cmd_config_set(&case, &json)
        }
        "cdr-psd-preview" => cmd_psd_preview(
            opts.get("--csv").as_deref().map(Path::new),
            opts.get("--case-dir").as_deref().map(Path::new),
            opts.get("--p80")
                .map(|v| v.parse::<f64>().context("--p80 must be numeric"))
                .transpose()?
                .unwrap_or(100.0),
            opts.get("--n-bins")
                .map(|v| v.parse::<usize>().context("--n-bins must be integer"))
                .transpose()?
                .unwrap_or(8),
        ),
        "cdr-clone-control" => {
            let src = opts.positional_case()?;
            let dest = opts.need("--dest")?;
            cmd_clone_control(&src, &dest)
        }
        "cdr-summary" => cmd_summary(
            &opts.positional_case()?,
            opts.get("--control").as_deref().map(Path::new),
        ),
        other => bail!("unknown CDR subcommand {other}"),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CdrUiConfig {
    pub enabled: bool,
    pub pathways: Vec<String>,
    pub preset: Option<String>,
    pub mineral_fractions: BTreeMap<String, f64>,
    pub psd_csv: Option<String>,
    pub p80_um: f64,
    pub n_bins: usize,
    pub fractal_dim: f64,
    pub field_factor: f64,

    pub application_mode: String,
    pub rate_t_ha: f64,
    pub tillage_depth_m: f64,
    pub apply_day_of_year: u16,
    pub schedule: Vec<(u16, f64)>,
    pub years: Vec<i32>,
    pub cropland_only: bool,
    pub allowed_landtypes: Vec<i32>,
    pub max_initial_ph: Option<f64>,
    pub application_map_file: Option<String>,

    pub buffer_mode: String,
    pub appelo_alpha: f64,
    pub default_soil_ph: f64,
    pub default_texture: String,
    pub wetting_mode: String,
    pub pore_mixing_alpha: f64,
    pub moisture_exponent: f64,
    pub enable_biotic_enhancement: bool,
    pub enable_al_inhibition: bool,
    pub enable_secondary_amsi: bool,
    pub lab_ph_water_ratio: f64,
    pub lab_ph_cacl2_mol_l: f64,
    pub enable_crop_organic_acid: bool,
    pub nitrification_acid_stoich: f64,
    pub calcite_fast_eq: bool,
    pub al_cap_mol_l: f64,
    pub soilgrids_dir: Option<String>,
    pub soil_ph_file: Option<String>,
    pub cec_file: Option<String>,

    pub enable_n_ph_coupling: bool,
    pub enable_val_martin_gross_nmin: bool,
    pub no_frozen_nitrif_denitrif: bool,
    pub crop_ph_floor: bool,
    pub denit_ph_cropland_only: bool,
    pub enable_soc_ph_scaling: bool,
    pub soc_ph_50_lo: f64,
    pub soc_ph_50_hi: f64,
    pub soc_ph_slope: f64,
    pub soc_ph_bounds: [f64; 2],
    pub enable_soc_ca_stabilization: bool,
    pub soc_ca_alpha_stab: f64,
    pub soc_ca_half_sat_mol_l: f64,
    pub p_fert_gain_max: f64,

    pub river_enabled: bool,
    pub background_mode: String,
    pub default_bg_alk_mol_l: f64,
    pub default_bg_dic_mol_l: f64,
    pub default_bg_ca_mol_l: f64,
    pub default_bg_mg_mol_l: f64,
    pub enable_degassing: bool,
    pub allow_river_ingassing: bool,
    pub enable_calcite_precip: bool,
    pub omega_crit: f64,
    pub k_calcite_mol_m2_s: f64,
    pub n_calcite: f64,
    pub ocean_salinity_psu: f64,
    pub ocean_temp_c: f64,
    pub background_file: Option<String>,

    pub write_layered_diagnostics: bool,
}

impl Default for CdrUiConfig {
    fn default() -> Self {
        let d = CdrConfig::default();
        let b = BgcCdrConfig::default();
        let r = RiverCdrConfig::default();
        Self {
            enabled: false,
            pathways: vec!["erw".to_owned()],
            preset: Some("Blue_Ridge_2_CaCO3".to_owned()),
            mineral_fractions: BTreeMap::new(),
            psd_csv: None,
            p80_um: d.feedstock.p80_um,
            n_bins: d.feedstock.n_bins,
            fractal_dim: d.feedstock.fractal_dim,
            field_factor: d.feedstock.field_factor,
            application_mode: "annual".to_owned(),
            rate_t_ha: d.application.rate_t_ha,
            tillage_depth_m: d.application.tillage_depth_m,
            apply_day_of_year: d.application.apply_day_of_year,
            schedule: d.application.schedule,
            years: Vec::new(),
            cropland_only: d.application.cropland_only,
            allowed_landtypes: d.application.allowed_landtypes,
            max_initial_ph: d.application.max_initial_ph,
            application_map_file: None,
            buffer_mode: "cec_appelo".to_owned(),
            appelo_alpha: d.soil.appelo_alpha,
            default_soil_ph: d.soil.default_soil_ph,
            default_texture: "loam".to_owned(),
            wetting_mode: "pore_scale".to_owned(),
            pore_mixing_alpha: d.soil.pore_mixing_alpha,
            moisture_exponent: d.soil.moisture_exponent,
            enable_biotic_enhancement: d.soil.enable_biotic_enhancement,
            enable_al_inhibition: d.soil.enable_al_inhibition,
            enable_secondary_amsi: d.soil.enable_secondary_amsi,
            lab_ph_water_ratio: d.soil.lab_ph_water_ratio,
            lab_ph_cacl2_mol_l: d.soil.lab_ph_cacl2_mol_l,
            enable_crop_organic_acid: d.soil.enable_crop_organic_acid,
            nitrification_acid_stoich: d.soil.nitrification_acid_stoich,
            calcite_fast_eq: d.soil.calcite_fast_eq,
            al_cap_mol_l: d.soil.al_cap_mol_l,
            soilgrids_dir: None,
            soil_ph_file: None,
            cec_file: None,
            enable_n_ph_coupling: b.enable_n_ph_coupling,
            enable_val_martin_gross_nmin: b.enable_val_martin_gross_nmin,
            no_frozen_nitrif_denitrif: b.no_frozen_nitrif_denitrif,
            crop_ph_floor: b.crop_ph_floor,
            denit_ph_cropland_only: b.denit_ph_cropland_only,
            enable_soc_ph_scaling: b.enable_soc_ph_scaling,
            soc_ph_50_lo: b.soc_ph_50_lo,
            soc_ph_50_hi: b.soc_ph_50_hi,
            soc_ph_slope: b.soc_ph_slope,
            soc_ph_bounds: [b.soc_ph_bounds.0, b.soc_ph_bounds.1],
            enable_soc_ca_stabilization: b.enable_soc_ca_stabilization,
            soc_ca_alpha_stab: b.soc_ca_alpha_stab,
            soc_ca_half_sat_mol_l: b.soc_ca_half_sat_mol_l,
            p_fert_gain_max: b.p_fert_gain_max,
            river_enabled: r.enabled,
            background_mode: "full_solute".to_owned(),
            default_bg_alk_mol_l: r.default_bg_alk_mol_l,
            default_bg_dic_mol_l: r.default_bg_dic_mol_l,
            default_bg_ca_mol_l: r.default_bg_ca_mol_l,
            default_bg_mg_mol_l: r.default_bg_mg_mol_l,
            enable_degassing: r.enable_degassing,
            allow_river_ingassing: r.allow_river_ingassing,
            enable_calcite_precip: r.enable_calcite_precip,
            omega_crit: r.omega_crit,
            k_calcite_mol_m2_s: r.k_calcite_mol_m2_s,
            n_calcite: r.n_calcite,
            ocean_salinity_psu: r.ocean_salinity_psu,
            ocean_temp_c: r.ocean_temp_c,
            background_file: None,
            write_layered_diagnostics: true,
        }
    }
}

impl CdrUiConfig {
    fn to_core_config(&self) -> Result<CdrConfig> {
        ensure!(
            !self.pathways.is_empty()
                && self.pathways.iter().all(|p| p.eq_ignore_ascii_case("erw")),
            "pathways must contain \"erw\""
        );
        let app_mode = match self.application_mode.trim().to_ascii_lowercase().as_str() {
            "once" | "single" => ApplicationMode::Once,
            "annual" | "annual_spring" | "continuous" => ApplicationMode::Annual,
            "schedule" => ApplicationMode::Schedule,
            other => bail!("unsupported application_mode {other:?}"),
        };
        let buffer_mode = match self.buffer_mode.trim().to_ascii_lowercase().as_str() {
            "cec_appelo" | "appelo" => BufferMode::CecAppelo,
            "cec_gaines_thomas" | "gaines_thomas" => BufferMode::CecGainesThomas,
            "beerling_logistic" | "logistic" => BufferMode::BeerlingLogistic,
            other => bail!("unsupported buffer_mode {other:?}"),
        };
        let wetting_mode = match self.wetting_mode.trim().to_ascii_lowercase().as_str() {
            "pore_scale" | "pore_scale_anand" | "anand" => WettingMode::PoreScaleAnand,
            "power_law" => WettingMode::PowerLaw,
            other => bail!("unsupported wetting_mode {other:?}"),
        };
        let default_texture = match self.default_texture.trim().to_ascii_lowercase().as_str() {
            "sand" => SoilTextureClass::Sand,
            "loam" => SoilTextureClass::Loam,
            "clay" => SoilTextureClass::Clay,
            other => bail!("unsupported default_texture {other:?}"),
        };
        let background_mode = match self.background_mode.trim().to_ascii_lowercase().as_str() {
            "perturbation_plus_background" => RiverBackgroundMode::PerturbationPlusBackground,
            "full_solute" => RiverBackgroundMode::FullSolute,
            other => bail!("unsupported background_mode {other:?}"),
        };
        let preset = self
            .preset
            .as_ref()
            .map(|p| {
                p.trim()
                    .strip_prefix("preset:")
                    .unwrap_or(p.trim())
                    .to_owned()
            })
            .filter(|s| !s.is_empty());
        let mineral_fractions: Vec<(String, f64)> = self
            .mineral_fractions
            .iter()
            .filter(|(_, v)| **v > 0.0)
            .map(|(k, v)| (k.clone(), *v))
            .collect();
        let cfg = CdrConfig {
            enabled: self.enabled,
            feedstock: ErwFeedstockConfig {
                preset,
                mineral_fractions,
                p80_um: self.p80_um,
                n_bins: self.n_bins,
                fractal_dim: self.fractal_dim,
                field_factor: self.field_factor,
            },
            application: ErwApplicationConfig {
                mode: app_mode,
                rate_t_ha: self.rate_t_ha,
                tillage_depth_m: self.tillage_depth_m,
                apply_day_of_year: self.apply_day_of_year,
                schedule: self.schedule.clone(),
                cropland_only: self.cropland_only,
                allowed_landtypes: self.allowed_landtypes.clone(),
                max_initial_ph: self.max_initial_ph,
            },
            soil: ErwSoilConfig {
                buffer_mode,
                appelo_alpha: self.appelo_alpha,
                default_soil_ph: self.default_soil_ph,
                default_texture,
                wetting_mode,
                pore_mixing_alpha: self.pore_mixing_alpha,
                moisture_exponent: self.moisture_exponent,
                enable_biotic_enhancement: self.enable_biotic_enhancement,
                enable_al_inhibition: self.enable_al_inhibition,
                enable_secondary_amsi: self.enable_secondary_amsi,
                lab_ph_water_ratio: self.lab_ph_water_ratio,
                lab_ph_cacl2_mol_l: self.lab_ph_cacl2_mol_l,
                enable_crop_organic_acid: self.enable_crop_organic_acid,
                nitrification_acid_stoich: self.nitrification_acid_stoich,
                calcite_fast_eq: self.calcite_fast_eq,
                al_cap_mol_l: self.al_cap_mol_l,
            },
            bgc_coupling: BgcCdrConfig {
                enable_n_ph_coupling: self.enable_n_ph_coupling,
                enable_val_martin_gross_nmin: self.enable_val_martin_gross_nmin,
                no_frozen_nitrif_denitrif: self.no_frozen_nitrif_denitrif,
                crop_ph_floor: self.crop_ph_floor,
                denit_ph_cropland_only: self.denit_ph_cropland_only,
                enable_soc_ph_scaling: self.enable_soc_ph_scaling,
                soc_ph_50_lo: self.soc_ph_50_lo,
                soc_ph_50_hi: self.soc_ph_50_hi,
                soc_ph_slope: self.soc_ph_slope,
                soc_ph_bounds: (self.soc_ph_bounds[0], self.soc_ph_bounds[1]),
                enable_soc_ca_stabilization: self.enable_soc_ca_stabilization,
                soc_ca_alpha_stab: self.soc_ca_alpha_stab,
                soc_ca_half_sat_mol_l: self.soc_ca_half_sat_mol_l,
                p_fert_gain_max: self.p_fert_gain_max,
            },
            river: RiverCdrConfig {
                enabled: self.river_enabled,
                background_mode,
                default_bg_alk_mol_l: self.default_bg_alk_mol_l,
                default_bg_dic_mol_l: self.default_bg_dic_mol_l,
                default_bg_ca_mol_l: self.default_bg_ca_mol_l,
                default_bg_mg_mol_l: self.default_bg_mg_mol_l,
                enable_degassing: self.enable_degassing,
                allow_river_ingassing: self.allow_river_ingassing,
                enable_calcite_precip: self.enable_calcite_precip,
                omega_crit: self.omega_crit,
                k_calcite_mol_m2_s: self.k_calcite_mol_m2_s,
                n_calcite: self.n_calcite,
                ocean_salinity_psu: self.ocean_salinity_psu,
                ocean_temp_c: self.ocean_temp_c,
            },
        };
        cfg.validate()?;
        ensure!(
            !(cfg.enabled
                && cfg.river.enabled
                && cfg.river.background_mode == RiverBackgroundMode::PerturbationPlusBackground),
            "erw.river.background_mode = 'perturbation_plus_background' is not supported for online coupled land-river runs; use 'full_solute' and compare against a paired zero-rock Control run"
        );
        Ok(cfg)
    }

    fn from_toml_str(text: &str) -> Result<Self> {
        let val: toml::Value = toml::from_str(text).context("invalid cdr.toml syntax")?;
        let mut out = Self::default();
        if let Some(cdr) = val.get("cdr") {
            if let Some(b) = cdr.get("enabled").and_then(toml::Value::as_bool) {
                out.enabled = b;
            }
            if let Some(arr) = cdr.get("pathways").and_then(toml::Value::as_array) {
                out.pathways = arr
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect();
            }
        }
        let erw = val.get("erw");
        if let Some(fs) = erw.and_then(|e| e.get("feedstock")) {
            if fs.get("preset").is_some() {
                out.preset = fs.get("preset").and_then(toml::Value::as_str).map(|s| {
                    s.trim()
                        .strip_prefix("preset:")
                        .unwrap_or(s.trim())
                        .to_owned()
                });
            }
            if let Some(tbl) = fs.get("mineral_fractions").and_then(toml::Value::as_table) {
                out.mineral_fractions = tbl
                    .iter()
                    .filter_map(|(k, v)| {
                        v.as_float()
                            .or_else(|| v.as_integer().map(|i| i as f64))
                            .map(|f| (k.clone(), f))
                    })
                    .collect();
                if !out.mineral_fractions.is_empty() && fs.get("preset").is_none() {
                    out.preset = None;
                }
            }
            if let Some(s) = fs.get("psd_csv").and_then(toml::Value::as_str) {
                out.psd_csv = Some(s.to_owned());
            }
            get_f64(fs, "p80_um", &mut out.p80_um);
            if let Some(n) = fs.get("n_bins").and_then(toml::Value::as_integer) {
                out.n_bins = n.max(1) as usize;
            }
            get_f64(fs, "fractal_dim", &mut out.fractal_dim);
            get_f64(fs, "field_factor", &mut out.field_factor);
        }
        if let Some(app) = erw.and_then(|e| e.get("application")) {
            if let Some(s) = app.get("mode").and_then(toml::Value::as_str) {
                out.application_mode = s.to_owned();
            }
            get_f64(app, "rate_t_ha", &mut out.rate_t_ha);
            get_f64(app, "tillage_depth_m", &mut out.tillage_depth_m);
            if let Some(doy) = app
                .get("apply_day_of_year")
                .and_then(toml::Value::as_integer)
            {
                out.apply_day_of_year = doy.clamp(1, 366) as u16;
            }
            if let Some(arr) = app.get("years").and_then(toml::Value::as_array) {
                out.years = arr
                    .iter()
                    .filter_map(toml::Value::as_integer)
                    .map(|i| i as i32)
                    .collect();
            }
            if let Some(arr) = app.get("schedule").and_then(toml::Value::as_array) {
                let mut pairs = Vec::new();
                for item in arr {
                    if let Some(pair) = item.as_array() {
                        if pair.len() == 2 {
                            if let (Some(doy), Some(rate)) =
                                (pair[0].as_integer(), as_num(&pair[1]))
                            {
                                if (1..=366).contains(&doy) && rate.is_finite() && rate >= 0.0 {
                                    pairs.push((doy as u16, rate));
                                }
                            }
                        }
                    }
                }
                if !pairs.is_empty() {
                    out.schedule = pairs;
                }
            }
            get_bool(app, "cropland_only", &mut out.cropland_only);
            if let Some(arr) = app.get("allowed_landtypes").and_then(toml::Value::as_array) {
                out.allowed_landtypes = arr
                    .iter()
                    .filter_map(toml::Value::as_integer)
                    .map(|i| i as i32)
                    .collect();
            }
            if let Some(v) = app.get("max_initial_ph").and_then(as_num) {
                out.max_initial_ph = Some(v);
            }
            if let Some(s) = app
                .get("application_map_file")
                .and_then(toml::Value::as_str)
            {
                out.application_map_file = Some(s.to_owned());
            }
        }
        if let Some(soil) = erw.and_then(|e| e.get("soil")) {
            if let Some(s) = soil.get("buffer_mode").and_then(toml::Value::as_str) {
                out.buffer_mode = s.to_owned();
            }
            get_f64(soil, "appelo_alpha", &mut out.appelo_alpha);
            get_f64(soil, "default_soil_ph", &mut out.default_soil_ph);
            if let Some(s) = soil.get("default_texture").and_then(toml::Value::as_str) {
                out.default_texture = s.to_owned();
            }
            if let Some(s) = soil.get("wetting_mode").and_then(toml::Value::as_str) {
                out.wetting_mode = s.to_owned();
            }
            get_f64(soil, "pore_mixing_alpha", &mut out.pore_mixing_alpha);
            get_f64(soil, "moisture_exponent", &mut out.moisture_exponent);
            get_bool(
                soil,
                "enable_biotic_enhancement",
                &mut out.enable_biotic_enhancement,
            );
            get_bool(soil, "enable_al_inhibition", &mut out.enable_al_inhibition);
            get_bool(
                soil,
                "enable_secondary_amsi",
                &mut out.enable_secondary_amsi,
            );
            get_f64(soil, "lab_ph_water_ratio", &mut out.lab_ph_water_ratio);
            get_f64(soil, "lab_ph_cacl2_mol_l", &mut out.lab_ph_cacl2_mol_l);
            get_bool(
                soil,
                "enable_crop_organic_acid",
                &mut out.enable_crop_organic_acid,
            );
            get_f64(
                soil,
                "nitrification_acid_stoich",
                &mut out.nitrification_acid_stoich,
            );
            get_bool(soil, "calcite_fast_eq", &mut out.calcite_fast_eq);
            get_f64(soil, "al_cap_mol_l", &mut out.al_cap_mol_l);
            if let Some(s) = soil.get("soilgrids_dir").and_then(toml::Value::as_str) {
                out.soilgrids_dir = Some(s.to_owned());
            }
            if let Some(s) = soil.get("soil_ph_file").and_then(toml::Value::as_str) {
                out.soil_ph_file = Some(s.to_owned());
            }
            if let Some(s) = soil.get("cec_file").and_then(toml::Value::as_str) {
                out.cec_file = Some(s.to_owned());
            }
        }
        if let Some(bgc) = erw.and_then(|e| e.get("bgc_coupling")) {
            get_bool(bgc, "enable_n_ph_coupling", &mut out.enable_n_ph_coupling);
            get_bool(
                bgc,
                "enable_val_martin_gross_nmin",
                &mut out.enable_val_martin_gross_nmin,
            );
            get_bool(
                bgc,
                "no_frozen_nitrif_denitrif",
                &mut out.no_frozen_nitrif_denitrif,
            );
            get_bool(bgc, "crop_ph_floor", &mut out.crop_ph_floor);
            get_bool(
                bgc,
                "denit_ph_cropland_only",
                &mut out.denit_ph_cropland_only,
            );
            get_bool(bgc, "enable_soc_ph_scaling", &mut out.enable_soc_ph_scaling);
            get_f64(bgc, "soc_ph_50_lo", &mut out.soc_ph_50_lo);
            get_f64(bgc, "soc_ph_50_hi", &mut out.soc_ph_50_hi);
            get_f64(bgc, "soc_ph_slope", &mut out.soc_ph_slope);
            if let Some(arr) = bgc.get("soc_ph_bounds").and_then(toml::Value::as_array) {
                if arr.len() == 2 {
                    if let (Some(a), Some(b)) = (as_num(&arr[0]), as_num(&arr[1])) {
                        out.soc_ph_bounds = [a, b];
                    }
                }
            }
            get_bool(
                bgc,
                "enable_soc_ca_stabilization",
                &mut out.enable_soc_ca_stabilization,
            );
            get_f64(bgc, "soc_ca_alpha_stab", &mut out.soc_ca_alpha_stab);
            get_f64(bgc, "soc_ca_half_sat_mol_l", &mut out.soc_ca_half_sat_mol_l);
            get_f64(bgc, "p_fert_gain_max", &mut out.p_fert_gain_max);
        }
        if let Some(riv) = erw.and_then(|e| e.get("river")) {
            get_bool(riv, "enabled", &mut out.river_enabled);
            if let Some(s) = riv.get("background_mode").and_then(toml::Value::as_str) {
                out.background_mode = s.to_owned();
            }
            get_f64(riv, "default_bg_alk_mol_l", &mut out.default_bg_alk_mol_l);
            get_f64(riv, "default_bg_dic_mol_l", &mut out.default_bg_dic_mol_l);
            get_f64(riv, "default_bg_ca_mol_l", &mut out.default_bg_ca_mol_l);
            get_f64(riv, "default_bg_mg_mol_l", &mut out.default_bg_mg_mol_l);
            get_bool(riv, "enable_degassing", &mut out.enable_degassing);
            get_bool(riv, "allow_river_ingassing", &mut out.allow_river_ingassing);
            get_bool(riv, "enable_calcite_precip", &mut out.enable_calcite_precip);
            get_f64(riv, "omega_crit", &mut out.omega_crit);
            get_f64(riv, "k_calcite_mol_m2_s", &mut out.k_calcite_mol_m2_s);
            get_f64(riv, "n_calcite", &mut out.n_calcite);
            get_f64(riv, "ocean_salinity_psu", &mut out.ocean_salinity_psu);
            get_f64(riv, "ocean_temp_c", &mut out.ocean_temp_c);
            if let Some(s) = riv.get("background_file").and_then(toml::Value::as_str) {
                out.background_file = Some(s.to_owned());
            }
        }
        if let Some(output) = erw.and_then(|e| e.get("output")) {
            get_bool(
                output,
                "write_layered_diagnostics",
                &mut out.write_layered_diagnostics,
            );
        }
        Ok(out)
    }

    fn to_toml_string(&self) -> Result<String> {
        let mut feedstock = toml::map::Map::new();
        if let Some(preset) = self.preset.as_deref().filter(|s| !s.is_empty()) {
            feedstock.insert(
                "preset".into(),
                toml::Value::String(format!(
                    "preset:{}",
                    preset.strip_prefix("preset:").unwrap_or(preset)
                )),
            );
        }
        if !self.mineral_fractions.is_empty() {
            let mut mins = toml::map::Map::new();
            for (k, v) in &self.mineral_fractions {
                mins.insert(k.clone(), toml::Value::Float(*v));
            }
            feedstock.insert("mineral_fractions".into(), toml::Value::Table(mins));
        }
        if let Some(csv) = self.psd_csv.as_deref().filter(|s| !s.trim().is_empty()) {
            feedstock.insert("psd_csv".into(), toml::Value::String(csv.trim().to_owned()));
        }
        feedstock.insert("p80_um".into(), toml::Value::Float(self.p80_um));
        feedstock.insert("n_bins".into(), toml::Value::Integer(self.n_bins as i64));
        feedstock.insert("fractal_dim".into(), toml::Value::Float(self.fractal_dim));
        feedstock.insert("field_factor".into(), toml::Value::Float(self.field_factor));

        let mut app = toml::map::Map::new();
        app.insert(
            "mode".into(),
            toml::Value::String(self.application_mode.clone()),
        );
        app.insert("rate_t_ha".into(), toml::Value::Float(self.rate_t_ha));
        app.insert(
            "tillage_depth_m".into(),
            toml::Value::Float(self.tillage_depth_m),
        );
        app.insert(
            "apply_day_of_year".into(),
            toml::Value::Integer(i64::from(self.apply_day_of_year)),
        );
        if !self.years.is_empty() {
            app.insert(
                "years".into(),
                toml::Value::Array(
                    self.years
                        .iter()
                        .map(|&y| toml::Value::Integer(i64::from(y)))
                        .collect(),
                ),
            );
        }
        if !self.schedule.is_empty() {
            app.insert(
                "schedule".into(),
                toml::Value::Array(
                    self.schedule
                        .iter()
                        .map(|&(doy, rate)| {
                            toml::Value::Array(vec![
                                toml::Value::Integer(i64::from(doy)),
                                toml::Value::Float(rate),
                            ])
                        })
                        .collect(),
                ),
            );
        }
        app.insert(
            "cropland_only".into(),
            toml::Value::Boolean(self.cropland_only),
        );
        if !self.allowed_landtypes.is_empty() {
            app.insert(
                "allowed_landtypes".into(),
                toml::Value::Array(
                    self.allowed_landtypes
                        .iter()
                        .map(|&l| toml::Value::Integer(i64::from(l)))
                        .collect(),
                ),
            );
        }
        if let Some(max_ph) = self.max_initial_ph {
            app.insert("max_initial_ph".into(), toml::Value::Float(max_ph));
        }
        if let Some(map_file) = self
            .application_map_file
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            app.insert(
                "application_map_file".into(),
                toml::Value::String(map_file.trim().to_owned()),
            );
        }

        let mut soil = toml::map::Map::new();
        soil.insert(
            "buffer_mode".into(),
            toml::Value::String(self.buffer_mode.clone()),
        );
        soil.insert("appelo_alpha".into(), toml::Value::Float(self.appelo_alpha));
        soil.insert(
            "default_soil_ph".into(),
            toml::Value::Float(self.default_soil_ph),
        );
        soil.insert(
            "default_texture".into(),
            toml::Value::String(self.default_texture.clone()),
        );
        soil.insert(
            "wetting_mode".into(),
            toml::Value::String(self.wetting_mode.clone()),
        );
        soil.insert(
            "pore_mixing_alpha".into(),
            toml::Value::Float(self.pore_mixing_alpha),
        );
        soil.insert(
            "moisture_exponent".into(),
            toml::Value::Float(self.moisture_exponent),
        );
        soil.insert(
            "enable_biotic_enhancement".into(),
            toml::Value::Boolean(self.enable_biotic_enhancement),
        );
        soil.insert(
            "enable_al_inhibition".into(),
            toml::Value::Boolean(self.enable_al_inhibition),
        );
        soil.insert(
            "enable_secondary_amsi".into(),
            toml::Value::Boolean(self.enable_secondary_amsi),
        );
        soil.insert(
            "lab_ph_water_ratio".into(),
            toml::Value::Float(self.lab_ph_water_ratio),
        );
        soil.insert(
            "lab_ph_cacl2_mol_l".into(),
            toml::Value::Float(self.lab_ph_cacl2_mol_l),
        );
        soil.insert(
            "enable_crop_organic_acid".into(),
            toml::Value::Boolean(self.enable_crop_organic_acid),
        );
        soil.insert(
            "nitrification_acid_stoich".into(),
            toml::Value::Float(self.nitrification_acid_stoich),
        );
        soil.insert(
            "calcite_fast_eq".into(),
            toml::Value::Boolean(self.calcite_fast_eq),
        );
        soil.insert("al_cap_mol_l".into(), toml::Value::Float(self.al_cap_mol_l));
        if let Some(dir) = self
            .soilgrids_dir
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            soil.insert(
                "soilgrids_dir".into(),
                toml::Value::String(dir.trim().to_owned()),
            );
        }
        if let Some(f) = self
            .soil_ph_file
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            soil.insert(
                "soil_ph_file".into(),
                toml::Value::String(f.trim().to_owned()),
            );
        }
        if let Some(f) = self.cec_file.as_deref().filter(|s| !s.trim().is_empty()) {
            soil.insert("cec_file".into(), toml::Value::String(f.trim().to_owned()));
        }

        let mut bgc = toml::map::Map::new();
        bgc.insert(
            "enable_n_ph_coupling".into(),
            toml::Value::Boolean(self.enable_n_ph_coupling),
        );
        bgc.insert(
            "enable_val_martin_gross_nmin".into(),
            toml::Value::Boolean(self.enable_val_martin_gross_nmin),
        );
        bgc.insert(
            "no_frozen_nitrif_denitrif".into(),
            toml::Value::Boolean(self.no_frozen_nitrif_denitrif),
        );
        bgc.insert(
            "crop_ph_floor".into(),
            toml::Value::Boolean(self.crop_ph_floor),
        );
        bgc.insert(
            "denit_ph_cropland_only".into(),
            toml::Value::Boolean(self.denit_ph_cropland_only),
        );
        bgc.insert(
            "enable_soc_ph_scaling".into(),
            toml::Value::Boolean(self.enable_soc_ph_scaling),
        );
        bgc.insert("soc_ph_50_lo".into(), toml::Value::Float(self.soc_ph_50_lo));
        bgc.insert("soc_ph_50_hi".into(), toml::Value::Float(self.soc_ph_50_hi));
        bgc.insert("soc_ph_slope".into(), toml::Value::Float(self.soc_ph_slope));
        bgc.insert(
            "soc_ph_bounds".into(),
            toml::Value::Array(vec![
                toml::Value::Float(self.soc_ph_bounds[0]),
                toml::Value::Float(self.soc_ph_bounds[1]),
            ]),
        );
        bgc.insert(
            "enable_soc_ca_stabilization".into(),
            toml::Value::Boolean(self.enable_soc_ca_stabilization),
        );
        bgc.insert(
            "soc_ca_alpha_stab".into(),
            toml::Value::Float(self.soc_ca_alpha_stab),
        );
        bgc.insert(
            "soc_ca_half_sat_mol_l".into(),
            toml::Value::Float(self.soc_ca_half_sat_mol_l),
        );
        bgc.insert(
            "p_fert_gain_max".into(),
            toml::Value::Float(self.p_fert_gain_max),
        );

        let mut riv = toml::map::Map::new();
        riv.insert("enabled".into(), toml::Value::Boolean(self.river_enabled));
        riv.insert(
            "background_mode".into(),
            toml::Value::String(self.background_mode.clone()),
        );
        riv.insert(
            "default_bg_alk_mol_l".into(),
            toml::Value::Float(self.default_bg_alk_mol_l),
        );
        riv.insert(
            "default_bg_dic_mol_l".into(),
            toml::Value::Float(self.default_bg_dic_mol_l),
        );
        riv.insert(
            "default_bg_ca_mol_l".into(),
            toml::Value::Float(self.default_bg_ca_mol_l),
        );
        riv.insert(
            "default_bg_mg_mol_l".into(),
            toml::Value::Float(self.default_bg_mg_mol_l),
        );
        riv.insert(
            "enable_degassing".into(),
            toml::Value::Boolean(self.enable_degassing),
        );
        riv.insert(
            "allow_river_ingassing".into(),
            toml::Value::Boolean(self.allow_river_ingassing),
        );
        riv.insert(
            "enable_calcite_precip".into(),
            toml::Value::Boolean(self.enable_calcite_precip),
        );
        riv.insert("omega_crit".into(), toml::Value::Float(self.omega_crit));
        riv.insert(
            "k_calcite_mol_m2_s".into(),
            toml::Value::Float(self.k_calcite_mol_m2_s),
        );
        riv.insert("n_calcite".into(), toml::Value::Float(self.n_calcite));
        riv.insert(
            "ocean_salinity_psu".into(),
            toml::Value::Float(self.ocean_salinity_psu),
        );
        riv.insert("ocean_temp_c".into(), toml::Value::Float(self.ocean_temp_c));
        if let Some(bgf) = self
            .background_file
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            riv.insert(
                "background_file".into(),
                toml::Value::String(bgf.trim().to_owned()),
            );
        }

        let mut output = toml::map::Map::new();
        output.insert(
            "write_layered_diagnostics".into(),
            toml::Value::Boolean(self.write_layered_diagnostics),
        );

        let mut erw = toml::map::Map::new();
        erw.insert("feedstock".into(), toml::Value::Table(feedstock));
        erw.insert("application".into(), toml::Value::Table(app));
        erw.insert("soil".into(), toml::Value::Table(soil));
        erw.insert("bgc_coupling".into(), toml::Value::Table(bgc));
        erw.insert("river".into(), toml::Value::Table(riv));
        erw.insert("output".into(), toml::Value::Table(output));

        let mut cdr = toml::map::Map::new();
        cdr.insert("enabled".into(), toml::Value::Boolean(self.enabled));
        cdr.insert(
            "pathways".into(),
            toml::Value::Array(
                self.pathways
                    .iter()
                    .map(|s| toml::Value::String(s.clone()))
                    .collect(),
            ),
        );

        let mut root = toml::map::Map::new();
        root.insert("cdr".into(), toml::Value::Table(cdr));
        root.insert("erw".into(), toml::Value::Table(erw));
        toml::to_string_pretty(&toml::Value::Table(root)).context("cannot format cdr.toml")
    }
}

fn as_num(v: &toml::Value) -> Option<f64> {
    v.as_float().or_else(|| v.as_integer().map(|i| i as f64))
}

fn get_f64(tbl: &toml::Value, key: &str, dst: &mut f64) {
    if let Some(v) = tbl.get(key).and_then(as_num) {
        *dst = v;
    }
}

fn get_bool(tbl: &toml::Value, key: &str, dst: &mut bool) {
    if let Some(v) = tbl.get(key).and_then(toml::Value::as_bool) {
        *dst = v;
    }
}

fn preset_catalog_json() -> serde_json::Value {
    let mut presets = serde_json::Map::new();
    for name in PRESET_NAMES {
        if let Ok(mins) = resolve_basalt_preset(name) {
            let entries: Vec<_> = mins
                .into_iter()
                .map(|(spec, frac)| {
                    serde_json::json!({
                        "mineral": spec.name,
                        "fraction": frac,
                    })
                })
                .collect();
            presets.insert(name.to_owned(), serde_json::Value::Array(entries));
        }
    }
    serde_json::Value::Object(presets)
}

fn cmd_config_get(case: &Path) -> Result<()> {
    let layout = Layout::new(case);
    let cdr_path = case.join("cdr.toml");
    let exists = cdr_path.is_file();
    let raw_toml = if exists {
        Some(
            std::fs::read_to_string(&cdr_path)
                .with_context(|| format!("cannot read {}", cdr_path.display()))?,
        )
    } else {
        None
    };

    let mut validation_error: Option<String> = None;
    let config = match &raw_toml {
        Some(text) => match CdrUiConfig::from_toml_str(text) {
            Ok(cfg) => {
                if let Err(err) = cfg.to_core_config() {
                    validation_error = Some(format!("{err:#}"));
                }
                cfg
            }
            Err(err) => {
                validation_error = Some(format!("{err:#}"));
                CdrUiConfig::default()
            }
        },
        None => CdrUiConfig::default(),
    };

    let mut is_spatial = false;
    let mut has_bgc = false;
    let mut has_river = false;
    let mut has_vsf = false;
    if layout.case_nml().is_file() {
        is_spatial = colm_case::is_spatial_case(&layout.case_nml()).unwrap_or(false);
        if let Ok(text) = std::fs::read_to_string(layout.case_nml()) {
            if let Ok(doc) = colm_namelist::parse(&text) {
                let is_true = |key: &str| {
                    doc.get(key)
                        .is_some_and(|v| matches!(v, colm_namelist::Value::Bool(true)))
                };
                has_bgc = is_true("DEF_USE_BGC");
                has_river = is_spatial && is_true("DEF_USE_GridRiverLakeFlow");
                has_vsf = is_true("DEF_USE_VariablySaturatedFlow");
            }
        }
    }

    let minerals: Vec<String> = builtin_minerals().into_iter().map(|m| m.name).collect();
    let default_data_dir = dirs_cdr_data_hint();

    let payload = serde_json::json!({
        "exists": exists,
        "enabled": config.enabled,
        "path": cdr_path.display().to_string(),
        "raw_toml": raw_toml,
        "config": config,
        "presets": preset_catalog_json(),
        "minerals": minerals,
        "validation_error": validation_error,
        "default_data_dir": default_data_dir,
        "compatibility": {
            "engine_requires_rust": true,
            "is_spatial": is_spatial,
            "has_bgc": has_bgc,
            "has_river": has_river,
            "has_vsf": has_vsf,
        }
    });
    println!("{}", serde_json::to_string(&payload)?);
    Ok(())
}

fn dirs_cdr_data_hint() -> Option<String> {
    std::env::var_os("HOME").and_then(|home| {
        let dir = PathBuf::from(home).join(".colm-desktop").join("cdr-data");
        dir.is_dir().then(|| dir.display().to_string())
    })
}

fn cmd_config_set(case: &Path, json: &str) -> Result<()> {
    let config: CdrUiConfig =
        serde_json::from_str(json).context("invalid CDR configuration JSON payload")?;
    let _ = config.to_core_config()?;
    let toml_text = config.to_toml_string()?;
    let cdr_path = case.join("cdr.toml");
    let tmp = case.join("cdr.toml.tmp");
    std::fs::write(&tmp, &toml_text).with_context(|| format!("cannot write {}", tmp.display()))?;
    std::fs::rename(&tmp, &cdr_path)
        .with_context(|| format!("cannot replace {}", cdr_path.display()))?;
    println!(
        "{}",
        serde_json::to_string(&serde_json::json!({
            "ok": true,
            "path": cdr_path.display().to_string(),
            "raw_toml": toml_text,
        }))?
    );
    Ok(())
}

fn expand_tilde_path(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) else {
        return path.to_path_buf();
    };
    if text == "~" {
        return PathBuf::from(home);
    }
    if let Some(rest) = text.strip_prefix("~/").or_else(|| text.strip_prefix("~\\")) {
        return PathBuf::from(home).join(rest);
    }
    path.to_path_buf()
}

fn cmd_psd_preview(
    csv: Option<&Path>,
    case_dir: Option<&Path>,
    p80_um: f64,
    n_bins: usize,
) -> Result<()> {
    let raw_bins: Vec<(f64, f64)> = if let Some(raw_path) = csv {
        let expanded = expand_tilde_path(raw_path);
        let path = if expanded.is_relative() {
            case_dir.map_or_else(|| expanded.clone(), |dir| dir.join(&expanded))
        } else {
            expanded
        };
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("cannot read PSD CSV {}", path.display()))?;
        parse_psd_csv_str(&text, &path.display().to_string())?
    } else {
        build_default_psd(p80_um, n_bins)?
    };

    let mut sorted = raw_bins;
    sorted.sort_by(|a, b| a.0.total_cmp(&b.0));

    let mut cum = 0.0_f64;
    let mut d50 = 2.0 * sorted[0].0 * 1.0e6;
    let mut d80 = d50;
    let mut set_d50 = false;
    let mut set_d80 = false;
    let mut bins = Vec::with_capacity(sorted.len());
    for (radius_m, frac) in sorted {
        let diam_um = 2.0 * radius_m * 1.0e6;
        cum += frac;
        if !set_d50 && cum >= 0.50 {
            d50 = diam_um;
            set_d50 = true;
        }
        if !set_d80 && cum >= 0.80 {
            d80 = diam_um;
            set_d80 = true;
        }
        bins.push(serde_json::json!({
            "diameter_um": diam_um,
            "radius_m": radius_m,
            "mass_fraction": frac,
            "cumulative_pct": (cum * 100.0).min(100.0),
        }));
    }

    println!(
        "{}",
        serde_json::to_string(&serde_json::json!({
            "bins": bins,
            "d50_um": d50,
            "p80_um": d80,
        }))?
    );
    Ok(())
}

fn clone_relative_asset_or_canonicalize(
    src: &Path,
    canonical_src: &Path,
    dest: &Path,
    raw: &str,
) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed == "~"
        || trimmed.starts_with("~/")
        || trimmed.starts_with("~\\")
    {
        return Ok(trimmed.to_owned());
    }
    let rel = Path::new(trimmed);
    if rel.is_absolute() {
        return Ok(trimmed.to_owned());
    }
    let joined = src.join(rel);
    if !joined.exists() {
        return Ok(trimmed.to_owned());
    }
    let meta = std::fs::symlink_metadata(&joined)?;
    let safe_normal = rel
        .components()
        .all(|c| matches!(c, std::path::Component::Normal(_)));
    let canonical_target = joined.canonicalize()?;
    if safe_normal && meta.is_file() && canonical_target.starts_with(canonical_src) {
        let dest_asset = dest.join(rel);
        if let Some(parent) = dest_asset.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(&joined, &dest_asset)?;
        Ok(rel.to_string_lossy().replace('\\', "/"))
    } else {
        Ok(canonical_target.to_string_lossy().into_owned())
    }
}

fn clone_namelist_asset(
    raw_path: &str,
    src: &Path,
    canonical_src: &Path,
    dest: &Path,
    canonical_dest: &Path,
    keep_relative_if_inside: bool,
) -> Result<String> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("null")
        || trimmed == "~"
        || trimmed.starts_with("~/")
        || trimmed.starts_with("~\\")
    {
        return Ok(trimmed.to_owned());
    }
    let rel = Path::new(trimmed);
    let candidate = if rel.is_absolute() {
        rel.to_path_buf()
    } else {
        src.join(rel)
    };
    if !candidate.exists() {
        return Ok(raw_path.to_owned());
    }
    let canonical_target = candidate.canonicalize()?;
    if canonical_target.starts_with(canonical_src)
        && std::fs::symlink_metadata(&candidate)?.is_file()
    {
        if let Ok(rel_in_src) = canonical_target.strip_prefix(canonical_src) {
            if !rel_in_src.as_os_str().is_empty() {
                let dest_asset = dest.join(rel_in_src);
                if let Some(parent) = dest_asset.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                if !dest_asset.exists() {
                    std::fs::copy(&canonical_target, &dest_asset)?;
                }
                if keep_relative_if_inside {
                    return Ok(rel_in_src.to_string_lossy().replace('\\', "/"));
                }
                return Ok(canonical_dest
                    .join(rel_in_src)
                    .to_string_lossy()
                    .replace('\\', "/"));
            }
        }
    }
    if !rel.is_absolute() {
        Ok(canonical_target.to_string_lossy().replace('\\', "/"))
    } else {
        Ok(raw_path.to_owned())
    }
}

fn rewrite_cloned_namelist_paths(
    text: &str,
    src: &Path,
    canonical_src: &Path,
    dest: &Path,
    canonical_dest: &Path,
) -> Result<String> {
    let mut doc = colm_namelist::parse(text)?;
    for key in doc.paths() {
        let lower = key.to_ascii_lowercase();
        if lower == "def_case_name" || lower == "def_dir_output" {
            continue;
        }
        if lower == "def_solute_param_files" {
            let Some(colm_namelist::Value::Str(raw)) = doc.get(&key) else {
                continue;
            };
            let rewritten =
                colm_namelist::material_files::rewrite_param_files(raw, |entry_path| {
                    clone_namelist_asset(entry_path, src, canonical_src, dest, canonical_dest, true)
                })?;
            if rewritten != *raw {
                doc.set(&key, colm_namelist::Value::Str(rewritten))?;
            }
            continue;
        }
        let is_param_file = colm_namelist::material::PARAM_FILE_FIELDS
            .iter()
            .any(|field| key.eq_ignore_ascii_case(field));
        let path_field = is_param_file
            || lower.contains("file")
            || lower.contains("namelist")
            || lower.contains("dir")
            || lower.contains("path")
            || lower.ends_with("_data")
            || lower == "site_fsitedata";
        if !path_field {
            continue;
        }
        let Some(colm_namelist::Value::Str(raw)) = doc.get(&key) else {
            continue;
        };
        let trimmed = raw.trim();
        if trimmed.is_empty()
            || trimmed.eq_ignore_ascii_case("null")
            || trimmed.contains([',', ';'])
        {
            continue;
        }
        let updated = clone_namelist_asset(
            trimmed,
            src,
            canonical_src,
            dest,
            canonical_dest,
            is_param_file,
        )?;
        if updated != *raw {
            doc.set(&key, colm_namelist::Value::Str(updated))?;
        }
    }
    Ok(doc.to_string())
}

fn cmd_clone_control(src: &Path, dest: &Path) -> Result<()> {
    let layout = Layout::new(src);
    ensure!(
        layout.case_nml().is_file(),
        "source directory is missing case.nml: {}",
        src.display()
    );
    ensure!(
        !dest.exists(),
        "destination Control case directory already exists: {}",
        dest.display()
    );
    let src_name = colm_case::case_name(&layout.case_nml())?;
    let dest_name = format!("{src_name}_control");

    std::fs::create_dir_all(dest).with_context(|| format!("cannot create {}", dest.display()))?;
    let canonical_src = src.canonicalize().unwrap_or_else(|_| src.to_path_buf());
    let canonical_dest = std::fs::canonicalize(dest).unwrap_or_else(|_| dest.to_path_buf());

    let entries =
        std::fs::read_dir(src).with_context(|| format!("cannot list {}", src.display()))?;
    for entry in entries {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if !file_type.is_file() {
            continue;
        }
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if matches!(
            name_str.as_ref(),
            "cdr.toml" | "stages.json" | ".colm-study-sample.sha256"
        ) || name_str.ends_with(".log")
        {
            continue;
        }
        let ext_ok =
            name_str.ends_with(".nml") || name_str.ends_with(".csv") || name_str.ends_with(".toml");
        if !ext_ok {
            continue;
        }
        let src_file = entry.path();
        let dst_file = dest.join(&name);
        if name_str == "case.nml" {
            let mut text = std::fs::read_to_string(&src_file)?;
            let mut doc = colm_namelist::parse(&text)?;
            let new_out = canonical_dest.join("out").display().to_string();
            text = doc.replace_or_set_character("DEF_CASE_NAME", &dest_name, &text);
            text = doc.replace_or_set_character("DEF_dir_output", &new_out, &text);
            text =
                rewrite_cloned_namelist_paths(&text, src, &canonical_src, dest, &canonical_dest)?;
            std::fs::write(&dst_file, text)?;
        } else if name_str.ends_with(".nml") {
            let raw_text = std::fs::read_to_string(&src_file)?;
            let rewritten = rewrite_cloned_namelist_paths(
                &raw_text,
                src,
                &canonical_src,
                dest,
                &canonical_dest,
            )?;
            std::fs::write(&dst_file, rewritten)?;
        } else {
            std::fs::copy(&src_file, &dst_file)?;
        }
    }

    // Preserve GUI desktop metadata (e.g., crop toggle & engine) without carrying over server-host
    // bindings so cloned Control cases keep identical physical/crop configurations. Never fall back
    // to mutable `source_case/.colm-desktop.json` when cloning from a frozen `runs/<op>` snapshot.
    let meta_src = {
        let local_meta = src.join(".colm-desktop.json");
        if local_meta.is_file() {
            Some(local_meta)
        } else {
            let run_manifest = src.join(colm_model::RUN_MANIFEST);
            if run_manifest.is_file() {
                let run: colm_model::MaterializedRun = serde_json::from_slice(
                    &std::fs::read(&run_manifest)
                        .with_context(|| format!("cannot read {}", run_manifest.display()))?,
                )
                .with_context(|| format!("invalid JSON in {}", run_manifest.display()))?;
                ensure!(
                    !run.inputs.contains_key(".colm-desktop.json"),
                    "run snapshot {} recorded .colm-desktop.json in inputs, but the frozen metadata file is missing",
                    src.display()
                );
                None
            } else {
                None
            }
        }
    };
    if let Some(meta_src) = meta_src {
        let raw_meta = std::fs::read_to_string(&meta_src)
            .with_context(|| format!("cannot read {}", meta_src.display()))?;
        let mut meta_val: serde_json::Value = serde_json::from_str(&raw_meta)
            .with_context(|| format!("invalid JSON in {}", meta_src.display()))?;
        if let Some(obj) = meta_val.as_object_mut() {
            obj.remove("remote_directory");
            obj.remove("run_host");
        }
        std::fs::write(
            dest.join(".colm-desktop.json"),
            serde_json::to_string_pretty(&meta_val)?,
        )?;
    }

    let src_hybrid_climate = src.join("hybrid_climate");
    if src_hybrid_climate.is_dir() {
        let dst_hybrid_climate = dest.join("hybrid_climate");
        std::fs::create_dir_all(&dst_hybrid_climate)?;
        for item in std::fs::read_dir(&src_hybrid_climate)? {
            let item = item?;
            ensure!(
                item.file_type()?.is_file(),
                "hybrid_climate entry must be a regular file: {}",
                item.path().display()
            );
            std::fs::copy(item.path(), dst_hybrid_climate.join(item.file_name()))?;
        }
    }

    // Preserve model revision bindings (`model-binding.json`) and case override sidecars
    // (`case-data.json`), updating case-specific SHA/paths to match the cloned Control `case.nml`.
    clone_model_sidecars(src, dest, &canonical_dest)?;

    // Write Control cdr.toml keeping identical feedstock/soil/BGC/river chemistry & diagnostics
    // while zeroing all rock application sources for exact subtractable ERW - Control baselines.
    let cdr_src = src.join("cdr.toml");
    let mut ctrl_cfg = if cdr_src.is_file() {
        CdrUiConfig::from_toml_str(&std::fs::read_to_string(&cdr_src)?)?
    } else {
        CdrUiConfig::default()
    };
    for field in [
        &mut ctrl_cfg.psd_csv,
        &mut ctrl_cfg.soilgrids_dir,
        &mut ctrl_cfg.soil_ph_file,
        &mut ctrl_cfg.cec_file,
        &mut ctrl_cfg.background_file,
    ] {
        if let Some(raw) = field.take() {
            let resolved = clone_relative_asset_or_canonicalize(src, &canonical_src, dest, &raw)?;
            if !resolved.is_empty() {
                *field = Some(resolved);
            }
        }
    }
    ctrl_cfg.enabled = true;
    ctrl_cfg.rate_t_ha = 0.0;
    ctrl_cfg.schedule.clear();
    if ctrl_cfg.application_mode.eq_ignore_ascii_case("schedule") {
        ctrl_cfg.application_mode = "annual".to_owned();
    }
    ctrl_cfg.application_map_file = None;
    let _ = ctrl_cfg.to_core_config()?;
    std::fs::write(dest.join("cdr.toml"), ctrl_cfg.to_toml_string()?)?;

    println!(
        "{}",
        serde_json::to_string(&serde_json::json!({
            "ok": true,
            "control_dir": dest.display().to_string(),
            "case_name": dest_name,
        }))?
    );
    Ok(())
}

fn clone_model_sidecars(src: &Path, dest: &Path, canonical_dest: &Path) -> Result<()> {
    use sha2::Digest;

    let src_binding_path = src.join(colm_model::BINDING_FILE);
    let src_data_path = src.join(colm_model::CASE_DATA_FILE);
    let src_run_path = src.join(colm_model::RUN_MANIFEST);

    if !src_binding_path.is_file() && !src_data_path.is_file() && !src_run_path.is_file() {
        return Ok(());
    }

    let dest_case_bytes = std::fs::read(dest.join("case.nml"))
        .context("cannot read cloned case.nml for model sidecar sync")?;
    let dest_case_sha256 = format!("{:x}", sha2::Sha256::digest(&dest_case_bytes));
    let dest_doc = colm_namelist::parse(std::str::from_utf8(&dest_case_bytes)?)?;
    let mut fields = BTreeMap::new();
    let mut model_fields = Vec::new();
    for key in dest_doc.paths() {
        if colm_model::is_model_field(&key) {
            model_fields.push(key);
        } else if let Some(val) = dest_doc.get(&key) {
            fields.insert(key, val.to_string());
        }
    }

    let src_data: Option<colm_model::CaseData> = if src_data_path.is_file() {
        let data: colm_model::CaseData = serde_json::from_slice(
            &std::fs::read(&src_data_path)
                .with_context(|| format!("cannot read {}", src_data_path.display()))?,
        )
        .with_context(|| format!("invalid JSON in {}", src_data_path.display()))?;
        ensure!(
            data.schema == colm_model::SCHEMA,
            "unsupported case-data schema {} in {}",
            data.schema,
            src_data_path.display()
        );
        Some(data)
    } else {
        None
    };

    if src_binding_path.is_file() {
        let binding: colm_model::CaseBinding = serde_json::from_slice(
            &std::fs::read(&src_binding_path)
                .with_context(|| format!("cannot read {}", src_binding_path.display()))?,
        )
        .with_context(|| format!("invalid JSON in {}", src_binding_path.display()))?;
        ensure!(
            binding.schema == colm_model::SCHEMA,
            "unsupported model-binding schema {} in {}",
            binding.schema,
            src_binding_path.display()
        );
        let data = src_data.as_ref().with_context(|| {
            format!(
                "source case {} has {} without matching {}",
                src.display(),
                colm_model::BINDING_FILE,
                colm_model::CASE_DATA_FILE
            )
        })?;
        ensure!(
            data.original_case_sha256 == binding.original_case_sha256,
            "source model-binding.json and case-data.json disagree in {}",
            src.display()
        );

        let dest_binding = colm_model::CaseBinding {
            schema: colm_model::SCHEMA,
            version: binding.version,
            original_case_sha256: dest_case_sha256.clone(),
            migrated_unix: binding.migrated_unix,
            model_fields,
        };
        std::fs::write(
            dest.join(colm_model::BINDING_FILE),
            serde_json::to_vec_pretty(&dest_binding)?,
        )?;
        let dest_data = colm_model::CaseData {
            schema: colm_model::SCHEMA,
            source_case: canonical_dest.to_path_buf(),
            original_case_sha256: dest_case_sha256,
            fields,
            process_file_bindings: data.process_file_bindings.clone(),
            case_field_edits: data.case_field_edits.clone(),
        };
        std::fs::write(
            dest.join(colm_model::CASE_DATA_FILE),
            serde_json::to_vec_pretty(&dest_data)?,
        )?;
        return Ok(());
    }

    if let Some(data) = src_data.as_ref() {
        let dest_data = colm_model::CaseData {
            schema: colm_model::SCHEMA,
            source_case: canonical_dest.to_path_buf(),
            original_case_sha256: dest_case_sha256.clone(),
            fields: fields.clone(),
            process_file_bindings: data.process_file_bindings.clone(),
            case_field_edits: data.case_field_edits.clone(),
        };
        std::fs::write(
            dest.join(colm_model::CASE_DATA_FILE),
            serde_json::to_vec_pretty(&dest_data)?,
        )?;
    }

    if src_run_path.is_file() {
        let run: colm_model::MaterializedRun = serde_json::from_slice(
            &std::fs::read(&src_run_path)
                .with_context(|| format!("cannot read {}", src_run_path.display()))?,
        )
        .with_context(|| format!("invalid JSON in {}", src_run_path.display()))?;
        ensure!(
            run.schema == colm_model::SCHEMA,
            "unsupported model-run schema {} in {}",
            run.schema,
            src_run_path.display()
        );
        if !dest.join(colm_model::CASE_DATA_FILE).exists() {
            let dest_data = colm_model::CaseData {
                schema: colm_model::SCHEMA,
                source_case: canonical_dest.to_path_buf(),
                original_case_sha256: dest_case_sha256.clone(),
                fields,
                process_file_bindings: BTreeMap::new(),
                case_field_edits: BTreeMap::new(),
            };
            std::fs::write(
                dest.join(colm_model::CASE_DATA_FILE),
                serde_json::to_vec_pretty(&dest_data)?,
            )?;
        }
        let migrated_unix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let dest_binding = colm_model::CaseBinding {
            schema: colm_model::SCHEMA,
            version: run.version,
            original_case_sha256: dest_case_sha256,
            migrated_unix,
            model_fields,
        };
        std::fs::write(
            dest.join(colm_model::BINDING_FILE),
            serde_json::to_vec_pretty(&dest_binding)?,
        )?;
    }

    Ok(())
}

/// Extension trait on `colm_namelist::Document` to rewrite scalar character namelist entries safely.
trait CaseTextEdit {
    fn replace_or_set_character(&mut self, key: &str, value: &str, original: &str) -> String;
}

impl CaseTextEdit for colm_namelist::Document {
    fn replace_or_set_character(&mut self, key: &str, value: &str, original: &str) -> String {
        let target_lower = key.to_ascii_lowercase();
        let mut out_lines = Vec::new();
        let mut replaced = false;
        for line in original.lines() {
            let trimmed = line.trim_start();
            if !trimmed.starts_with('!') && !trimmed.starts_with('#') {
                if let Some((lhs, _)) = trimmed.split_once('=') {
                    if lhs.trim().to_ascii_lowercase() == target_lower {
                        let indent_len = line.len() - trimmed.len();
                        let indent = &line[..indent_len];
                        out_lines.push(format!("{indent}{key} = '{value}'"));
                        replaced = true;
                        continue;
                    }
                }
            }
            out_lines.push(line.to_owned());
        }
        if !replaced {
            let mut result = Vec::with_capacity(out_lines.len() + 1);
            let mut inserted = false;
            for line in out_lines {
                if !inserted && line.trim() == "/" {
                    result.push(format!("  {key} = '{value}'"));
                    inserted = true;
                }
                result.push(line);
            }
            return result.join("\n") + "\n";
        }
        out_lines.join("\n") + "\n"
    }
}

fn resolve_summary_out_dir(case: &Path, layout: &Layout) -> PathBuf {
    if let Ok(text) = std::fs::read_to_string(layout.case_nml()) {
        if let Ok(doc) = colm_namelist::parse(&text) {
            if let Some(colm_namelist::Value::Str(raw)) = doc.get("DEF_dir_output") {
                let trimmed = raw.trim();
                if !trimmed.is_empty() {
                    let p = Path::new(trimmed);
                    return if p.is_absolute() {
                        p.to_path_buf()
                    } else {
                        case.join(p)
                    };
                }
            }
        }
    }
    layout.out()
}

fn cmd_summary(case: &Path, control: Option<&Path>) -> Result<()> {
    let payload = build_summary_with_control(case, control)?;
    println!("{}", serde_json::to_string(&payload)?);
    Ok(())
}

#[cfg(test)]
fn build_summary_json(case: &Path) -> Result<serde_json::Value> {
    build_summary_with_control(case, None)
}

struct MetricValidityMasks {
    diss_rate: Vec<[u8; 32]>,
    net_soil_co2: Vec<[u8; 32]>,
    leach_ta: Vec<[u8; 32]>,
    leach_dic: Vec<[u8; 32]>,
    applied_rock_cum: Vec<[u8; 32]>,
    rock_mass: Vec<[u8; 32]>,
    ph_pw: Vec<[u8; 32]>,
    ph_lab: Vec<[u8; 32]>,
    nox_flux: Vec<[u8; 32]>,
    nh3_frac: Vec<[u8; 32]>,
    riv_degas: Vec<[u8; 32]>,
    riv_precip: Vec<[u8; 32]>,
    ocean_ta: Vec<[u8; 32]>,
    ocean_cdr: Vec<[u8; 32]>,
    riv_ph: Vec<[u8; 32]>,
    riv_omega_cal: Vec<[u8; 32]>,
}

struct SingleSummaryResult {
    json: serde_json::Value,
    available: bool,
    has_river: bool,
    n_patches: usize,
    n_river_cells: usize,
    time_unix: Vec<i64>,
    step_dt: Vec<f64>,
    win_start_s: Vec<Option<f64>>,
    win_end_s: Vec<Option<f64>>,
    patch_lon_deg: Option<Vec<f64>>,
    patch_lat_deg: Option<Vec<f64>>,
    river_xy: Option<Vec<(i32, i32)>>,
    validity: MetricValidityMasks,
}

fn build_summary_with_control(case: &Path, control: Option<&Path>) -> Result<serde_json::Value> {
    let treat_res = build_single_summary(case)?;
    let mut treat = treat_res.json.clone();
    let Some(ctrl_dir) = control else {
        return Ok(treat);
    };
    ensure!(
        treat_res.available,
        "treatment case has no CDR history (_cdr_hist_*.nc) to difference against Control"
    );
    let ctrl_res = build_single_summary(ctrl_dir)?;
    ensure!(
        ctrl_res.available,
        "Control case {} has no CDR history (_cdr_hist_*.nc) to difference against",
        ctrl_dir.display()
    );
    let ctrl = ctrl_res.json.clone();
    let ctrl_applied = ctrl["kpis"]["applied_rock_t_ha"].as_f64().unwrap_or(0.0);
    ensure!(
        ctrl_applied <= 1.0e-6,
        "Control case {} has applied_rock_t_ha = {ctrl_applied:.4} (> 0); expected a zero-rock Control baseline",
        ctrl_dir.display()
    );
    let treat_has_river = treat_res.has_river;
    let ctrl_has_river = ctrl_res.has_river;
    ensure!(
        treat_has_river == ctrl_has_river,
        "Treatment has_river ({treat_has_river}) does not match Control has_river ({ctrl_has_river})"
    );
    validate_paired_case_compatibility(case, ctrl_dir, &treat_res, &ctrl_res)?;

    let tk = treat["kpis"]
        .as_object()
        .context("treatment kpis must be a JSON object")?
        .clone();
    let ck = ctrl["kpis"]
        .as_object()
        .context("control kpis must be a JSON object")?;
    let diff = |field: &str| -> f64 {
        tk.get(field)
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(0.0)
            - ck.get(field)
                .and_then(serde_json::Value::as_f64)
                .unwrap_or(0.0)
    };
    let applied_rock = tk
        .get("applied_rock_t_ha")
        .and_then(serde_json::Value::as_f64)
        .unwrap_or(0.0);
    let net_soil_delta = diff("net_soil_co2_t_ha");
    let leach_ta_delta = diff("leach_ta_kmol_ha");
    let leach_dic_delta = diff("leach_dic_t_co2_ha");
    let river_degas_delta = diff("river_degas_t_co2");
    let river_precip_delta = diff("river_precip_t_co2");
    let gross_ocean = tk
        .get("ocean_net_cdr_t_co2")
        .and_then(serde_json::Value::as_f64)
        .unwrap_or(0.0);
    let ctrl_ocean = ck
        .get("ocean_net_cdr_t_co2")
        .and_then(serde_json::Value::as_f64)
        .unwrap_or(0.0);
    let net_ocean_delta = gross_ocean - ctrl_ocean;
    let capture_ratio = if applied_rock > 0.0 {
        net_soil_delta / applied_rock
    } else {
        0.0
    };
    let opt_diff = |field: &str| -> Option<f64> {
        match (
            tk.get(field).and_then(serde_json::Value::as_f64),
            ck.get(field).and_then(serde_json::Value::as_f64),
        ) {
            (Some(a), Some(b)) => Some(a - b),
            _ => None,
        }
    };
    let d_ph_pw = opt_diff("latest_ph_pw");
    let d_ph_lab = opt_diff("latest_ph_lab");

    if let Some(obj) = treat.as_object_mut() {
        obj.insert("paired_control".into(), serde_json::Value::Bool(true));
        obj.insert(
            "control_dir".into(),
            serde_json::Value::String(ctrl_dir.display().to_string()),
        );
        obj.insert(
            "river_accounting_mode".into(),
            serde_json::Value::String(
                if treat_has_river {
                    "net_erw_delta"
                } else {
                    "soil_only_delta"
                }
                .to_owned(),
            ),
        );
        let mut next_kpis = tk;
        next_kpis.insert(
            "net_soil_co2_t_ha".into(),
            serde_json::json!(net_soil_delta),
        );
        next_kpis.insert("leach_ta_kmol_ha".into(), serde_json::json!(leach_ta_delta));
        next_kpis.insert(
            "leach_dic_t_co2_ha".into(),
            serde_json::json!(leach_dic_delta),
        );
        next_kpis.insert(
            "river_degas_t_co2".into(),
            serde_json::json!(river_degas_delta),
        );
        next_kpis.insert(
            "river_precip_t_co2".into(),
            serde_json::json!(river_precip_delta),
        );
        next_kpis.insert(
            "ocean_net_cdr_t_co2".into(),
            serde_json::json!(net_ocean_delta),
        );
        next_kpis.insert(
            "gross_ocean_alk_cdr_t_co2".into(),
            serde_json::json!(gross_ocean),
        );
        next_kpis.insert(
            "control_ocean_alk_cdr_t_co2".into(),
            serde_json::json!(ctrl_ocean),
        );
        next_kpis.insert(
            "capture_ratio_tco2_per_trock".into(),
            serde_json::json!(capture_ratio),
        );
        if let Some(d_pw) = d_ph_pw {
            next_kpis.insert("delta_ph_pw".into(), serde_json::json!(d_pw));
        }
        if let Some(d_lab) = d_ph_lab {
            next_kpis.insert("delta_ph_lab".into(), serde_json::json!(d_lab));
        }
        obj.insert("kpis".into(), serde_json::Value::Object(next_kpis));
    }
    Ok(treat)
}

fn empty_single_summary() -> SingleSummaryResult {
    SingleSummaryResult {
        json: serde_json::json!({ "available": false }),
        available: false,
        has_river: false,
        n_patches: 0,
        n_river_cells: 0,
        time_unix: Vec::new(),
        step_dt: Vec::new(),
        win_start_s: Vec::new(),
        win_end_s: Vec::new(),
        patch_lon_deg: None,
        patch_lat_deg: None,
        river_xy: None,
        validity: MetricValidityMasks {
            diss_rate: Vec::new(),
            net_soil_co2: Vec::new(),
            leach_ta: Vec::new(),
            leach_dic: Vec::new(),
            applied_rock_cum: Vec::new(),
            rock_mass: Vec::new(),
            ph_pw: Vec::new(),
            ph_lab: Vec::new(),
            nox_flux: Vec::new(),
            nh3_frac: Vec::new(),
            riv_degas: Vec::new(),
            riv_precip: Vec::new(),
            ocean_ta: Vec::new(),
            ocean_cdr: Vec::new(),
            riv_ph: Vec::new(),
            riv_omega_cal: Vec::new(),
        },
    }
}

fn validate_paired_case_compatibility(
    treat_dir: &Path,
    ctrl_dir: &Path,
    treat: &SingleSummaryResult,
    ctrl: &SingleSummaryResult,
) -> Result<()> {
    ensure!(
        treat.n_patches == ctrl.n_patches,
        "Treatment patch count ({}) does not match Control patch count ({})",
        treat.n_patches,
        ctrl.n_patches
    );
    ensure!(
        treat.n_river_cells == ctrl.n_river_cells,
        "Treatment river_cell count ({}) does not match Control river_cell count ({})",
        treat.n_river_cells,
        ctrl.n_river_cells
    );
    ensure!(
        treat.time_unix.len() == ctrl.time_unix.len(),
        "Treatment CDR history record count ({}) does not match Control ({}); both runs must cover identical periods",
        treat.time_unix.len(),
        ctrl.time_unix.len()
    );

    match (
        &treat.patch_lon_deg,
        &ctrl.patch_lon_deg,
        &treat.patch_lat_deg,
        &ctrl.patch_lat_deg,
    ) {
        (Some(tlon), Some(clon), Some(tlat), Some(clat)) => {
            ensure!(
                tlon.len() == clon.len() && tlat.len() == clat.len() && tlon.len() == tlat.len(),
                "Treatment patch coordinate count ({}) does not match Control ({})",
                tlon.len(),
                clon.len()
            );
            for (i, ((&lo1, &lo2), (&la1, &la2))) in
                tlon.iter().zip(clon).zip(tlat.iter().zip(clat)).enumerate()
            {
                ensure!(
                    (lo1 - lo2).abs() <= 1.0e-5 && (la1 - la2).abs() <= 1.0e-5,
                    "Treatment patch {i} coordinates ({lo1:.5}, {la1:.5}) do not match Control ({lo2:.5}, {la2:.5})"
                );
            }
        }
        (None, None, None, None) => {}
        _ => {
            bail!("Treatment and Control disagree on recorded CDR_PATCH_LON/LAT site coordinates");
        }
    }

    match (&treat.river_xy, &ctrl.river_xy) {
        (Some(txy), Some(cxy)) => {
            ensure!(
                txy == cxy,
                "Treatment river network coordinates do not match Control"
            );
        }
        (None, None) => {}
        _ => {
            bail!("Treatment and Control disagree on recorded CDR_RIVER_X/Y network coordinates");
        }
    }

    for i in 0..treat.time_unix.len() {
        ensure!(
            treat.time_unix[i] == ctrl.time_unix[i],
            "Treatment CDR history timestamp ({}) at record {i} does not match Control ({})",
            treat.time_unix[i],
            ctrl.time_unix[i]
        );
        let tol = (treat.step_dt[i].min(ctrl.step_dt[i]) * 1.0e-3).clamp(1.0e-6, 1.0);
        ensure!(
            (treat.step_dt[i] - ctrl.step_dt[i]).abs() <= tol,
            "Treatment CDR history duration ({} s) at record {i} does not match Control ({} s)",
            treat.step_dt[i],
            ctrl.step_dt[i]
        );
        match (
            (treat.win_start_s[i], treat.win_end_s[i]),
            (ctrl.win_start_s[i], ctrl.win_end_s[i]),
        ) {
            ((Some(ts), Some(te)), (Some(cs), Some(ce))) => {
                ensure!(
                    (ts - cs).abs() <= tol && (te - ce).abs() <= tol,
                    "Treatment window bounds [{ts}, {te}] at record {i} do not match Control [{cs}, {ce}]"
                );
            }
            ((None, None), (None, None)) => {}
            _ => {
                bail!(
                    "Treatment and Control disagree on true accumulation window metadata at record {i}"
                );
            }
        }
        for (metric_name, t_mask, c_mask) in [
            (
                "CDR_DISS_RATE",
                &treat.validity.diss_rate[i],
                &ctrl.validity.diss_rate[i],
            ),
            (
                "CDR_NET_SOIL_CO2",
                &treat.validity.net_soil_co2[i],
                &ctrl.validity.net_soil_co2[i],
            ),
            (
                "CDR_LEACH_TA",
                &treat.validity.leach_ta[i],
                &ctrl.validity.leach_ta[i],
            ),
            (
                "CDR_LEACH_DIC",
                &treat.validity.leach_dic[i],
                &ctrl.validity.leach_dic[i],
            ),
            (
                "CDR_APPLIED_ROCK_CUM",
                &treat.validity.applied_rock_cum[i],
                &ctrl.validity.applied_rock_cum[i],
            ),
            (
                "CDR_ROCK_MASS",
                &treat.validity.rock_mass[i],
                &ctrl.validity.rock_mass[i],
            ),
            (
                "CDR_SOIL_PH_PW",
                &treat.validity.ph_pw[i],
                &ctrl.validity.ph_pw[i],
            ),
            (
                "CDR_SOIL_PH_LAB",
                &treat.validity.ph_lab[i],
                &ctrl.validity.ph_lab[i],
            ),
            (
                "CDR_NOX_FLUX",
                &treat.validity.nox_flux[i],
                &ctrl.validity.nox_flux[i],
            ),
            (
                "CDR_NH3_FRAC",
                &treat.validity.nh3_frac[i],
                &ctrl.validity.nh3_frac[i],
            ),
            (
                "CDR_RIV_DEGAS_CO2",
                &treat.validity.riv_degas[i],
                &ctrl.validity.riv_degas[i],
            ),
            (
                "CDR_RIV_CACO3_PRECIP",
                &treat.validity.riv_precip[i],
                &ctrl.validity.riv_precip[i],
            ),
            (
                "CDR_OCEAN_EXPORT_TA",
                &treat.validity.ocean_ta[i],
                &ctrl.validity.ocean_ta[i],
            ),
            (
                "CDR_OCEAN_NET_CDR",
                &treat.validity.ocean_cdr[i],
                &ctrl.validity.ocean_cdr[i],
            ),
            (
                "CDR_RIV_PH",
                &treat.validity.riv_ph[i],
                &ctrl.validity.riv_ph[i],
            ),
            (
                "CDR_RIV_OMEGA_CAL",
                &treat.validity.riv_omega_cal[i],
                &ctrl.validity.riv_omega_cal[i],
            ),
        ] {
            ensure!(
                t_mask == c_mask,
                "Treatment cell validity mask for {metric_name} at record {i} does not match Control; refusing asymmetric or mismatched-grid fill differencing"
            );
        }
    }

    validate_paired_case_configs(treat_dir, ctrl_dir)?;
    Ok(())
}

fn validate_paired_case_configs(treat_dir: &Path, ctrl_dir: &Path) -> Result<()> {
    let t_doc = colm_namelist::parse(
        &std::fs::read_to_string(treat_dir.join("case.nml"))
            .with_context(|| format!("cannot read {}/case.nml", treat_dir.display()))?,
    )?;
    let c_doc = colm_namelist::parse(
        &std::fs::read_to_string(ctrl_dir.join("case.nml"))
            .with_context(|| format!("cannot read {}/case.nml", ctrl_dir.display()))?,
    )?;

    compare_namelist_docs("case.nml", &t_doc, treat_dir, &c_doc, ctrl_dir)?;

    let resolve_opt_nml =
        |dir: &Path, doc: &colm_namelist::Document| -> Result<Option<colm_namelist::Document>> {
            let Some(colm_namelist::Value::Str(raw)) = doc.get("DEF_forcing_namelist") else {
                return Ok(None);
            };
            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("null") {
                return Ok(None);
            }
            let p = Path::new(trimmed);
            let full = if p.is_absolute() {
                p.to_path_buf()
            } else {
                dir.join(p)
            };
            let content = std::fs::read_to_string(&full).with_context(|| {
                format!(
                    "cannot read referenced DEF_forcing_namelist {}",
                    full.display()
                )
            })?;
            Ok(Some(colm_namelist::parse(&content)?))
        };
    match (
        resolve_opt_nml(treat_dir, &t_doc)?,
        resolve_opt_nml(ctrl_dir, &c_doc)?,
    ) {
        (Some(tf), Some(cf)) => {
            compare_namelist_docs("forcing namelist", &tf, treat_dir, &cf, ctrl_dir)?;
        }
        (None, None) => {}
        _ => bail!("Treatment and Control disagree on DEF_forcing_namelist"),
    }

    // Compare desktop metadata (`crop` / `engine`).
    let read_meta = |dir: &Path| -> Result<(bool, Option<String>)> {
        let p = dir.join(".colm-desktop.json");
        if !p.is_file() {
            return Ok((false, None));
        }
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&p)?)?;
        let crop = v
            .get("crop")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let engine = v
            .get("engine")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        Ok((crop, engine))
    };
    let (t_crop, t_eng) = read_meta(treat_dir)?;
    let (c_crop, c_eng) = read_meta(ctrl_dir)?;
    ensure!(
        t_crop == c_crop,
        "Treatment crop mode ({t_crop}) does not match Control ({c_crop})"
    );
    if t_eng.is_some() && c_eng.is_some() {
        ensure!(
            t_eng == c_eng,
            "Treatment engine ({t_eng:?}) does not match Control ({c_eng:?})"
        );
    }

    // Compare pinned model revision identity if model sidecars exist.
    let read_model_ver = |dir: &Path| -> Result<(Option<colm_model::VersionRef>, Option<String>)> {
        let run_p = dir.join(colm_model::RUN_MANIFEST);
        if run_p.is_file() {
            let run: colm_model::MaterializedRun = serde_json::from_slice(&std::fs::read(&run_p)?)?;
            return Ok((Some(run.version), Some(run.revision_fingerprint)));
        }
        let bind_p = dir.join(colm_model::BINDING_FILE);
        if bind_p.is_file() {
            let b: colm_model::CaseBinding = serde_json::from_slice(&std::fs::read(&bind_p)?)?;
            return Ok((Some(b.version), None));
        }
        Ok((None, None))
    };
    let (t_ver, t_fp) = read_model_ver(treat_dir)?;
    let (c_ver, c_fp) = read_model_ver(ctrl_dir)?;
    if t_ver.is_some() || c_ver.is_some() {
        ensure!(
            t_ver == c_ver,
            "Treatment model revision ({t_ver:?}) does not match Control ({c_ver:?})"
        );
        if let (Some(tfp), Some(cfp)) = (t_fp, c_fp) {
            ensure!(
                tfp == cfp,
                "Treatment revision fingerprint ({tfp}) does not match Control ({cfp})"
            );
        }
    }

    compare_case_data_overrides(treat_dir, ctrl_dir)?;

    // Compare cdr.toml scientific configuration (excluding application rates/schedules/feedstock).
    let t_cdr_path = treat_dir.join("cdr.toml");
    let c_cdr_path = ctrl_dir.join("cdr.toml");
    if t_cdr_path.is_file() && c_cdr_path.is_file() {
        let t_cfg = CdrUiConfig::from_toml_str(&std::fs::read_to_string(&t_cdr_path)?)?;
        let c_cfg = CdrUiConfig::from_toml_str(&std::fs::read_to_string(&c_cdr_path)?)?;
        ensure!(
            t_cfg.enabled && c_cfg.enabled,
            "both Treatment and Control cdr.toml must have enabled = true (Treatment={}, Control={})",
            t_cfg.enabled,
            c_cfg.enabled
        );
        compare_cdr_science_config(&t_cfg, treat_dir, &c_cfg, ctrl_dir)?;
    }

    Ok(())
}

fn compare_case_data_overrides(treat_dir: &Path, ctrl_dir: &Path) -> Result<()> {
    let read_data = |dir: &Path| -> Result<Option<colm_model::CaseData>> {
        let p = dir.join(colm_model::CASE_DATA_FILE);
        if !p.is_file() {
            return Ok(None);
        }
        Ok(Some(serde_json::from_slice(&std::fs::read(&p)?)?))
    };
    let (Some(td), Some(cd)) = (read_data(treat_dir)?, read_data(ctrl_dir)?) else {
        return Ok(());
    };
    ensure!(
        td.process_file_bindings.len() == cd.process_file_bindings.len(),
        "Treatment process_file_bindings count does not match Control"
    );
    for (k, tv) in &td.process_file_bindings {
        let cv = cd.process_file_bindings.get(k).with_context(|| {
            format!("process_file_bindings key {k} is in Treatment but missing in Control")
        })?;
        ensure!(
            canonical_path_or_digest(treat_dir, tv)? == canonical_path_or_digest(ctrl_dir, cv)?,
            "Treatment process_file_binding {k} does not match Control"
        );
    }
    ensure!(
        td.case_field_edits == cd.case_field_edits,
        "Treatment case_field_edits ({:?}) do not match Control ({:?})",
        td.case_field_edits,
        cd.case_field_edits
    );
    Ok(())
}

fn is_path_like_namelist_key(key_lower: &str) -> bool {
    key_lower == "def_solute_param_files"
        || key_lower.contains("file")
        || key_lower.contains("dir")
        || key_lower.contains("path")
        || key_lower.ends_with("_data")
        || key_lower == "site_fsitedata"
}

fn dir_contents_digest(root: &Path) -> Result<String> {
    use sha2::Digest;

    let canon_root = std::fs::canonicalize(root)
        .with_context(|| format!("cannot canonicalize directory {}", root.display()))?;
    let initial_ancestors = std::collections::BTreeSet::from([canon_root.clone()]);

    let mut stack = vec![(String::new(), canon_root, initial_ancestors)];
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    while let Some((rel_prefix, cur_dir, ancestors)) = stack.pop() {
        for entry in std::fs::read_dir(&cur_dir)
            .with_context(|| format!("cannot list directory {}", cur_dir.display()))?
        {
            let entry = entry?;
            let path = entry.path();
            let file_name = entry.file_name().to_string_lossy().into_owned();
            let rel = if rel_prefix.is_empty() {
                file_name
            } else {
                format!("{rel_prefix}/{file_name}")
            };
            let meta = std::fs::symlink_metadata(&path)?;
            if meta.file_type().is_symlink() {
                let target = std::fs::canonicalize(&path).with_context(|| {
                    format!(
                        "broken or unreadable symlink inside input directory: {}",
                        path.display()
                    )
                })?;
                if target.is_dir() {
                    ensure!(
                        !ancestors.contains(&target),
                        "symlink cycle detected inside input directory at {}",
                        path.display()
                    );
                    let mut next_ancestors = ancestors.clone();
                    next_ancestors.insert(target.clone());
                    stack.push((rel, target, next_ancestors));
                } else if target.is_file() {
                    files.push((rel, target));
                } else {
                    bail!(
                        "unsupported symlink target inside input directory: {}",
                        path.display()
                    );
                }
            } else if meta.is_dir() {
                let canon_sub = std::fs::canonicalize(&path)?;
                if !ancestors.contains(&canon_sub) {
                    let mut next_ancestors = ancestors.clone();
                    next_ancestors.insert(canon_sub.clone());
                    stack.push((rel, canon_sub, next_ancestors));
                }
            } else if meta.is_file() {
                files.push((rel, path));
            }
        }
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut hasher = sha2::Sha256::new();
    for (rel, path) in files {
        hasher.update(rel.as_bytes());
        let bytes =
            std::fs::read(&path).with_context(|| format!("cannot read {}", path.display()))?;
        hasher.update(b":file:");
        hasher.update((bytes.len() as u64).to_le_bytes());
        hasher.update(&bytes);
    }
    Ok(format!("sha256-dir:{:x}", hasher.finalize()))
}

fn canonical_path_or_digest(dir: &Path, raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("null") {
        return Ok(String::new());
    }
    let expanded = expand_tilde_path(Path::new(trimmed));
    let is_rel = expanded.is_relative();
    let p = if is_rel {
        dir.join(&expanded)
    } else {
        expanded
    };
    let canon_dir = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    if p.is_file() {
        use sha2::Digest;
        if let Ok(canon) = p.canonicalize() {
            if is_rel || canon.starts_with(&canon_dir) {
                let bytes = std::fs::read(&canon)?;
                return Ok(format!("sha256:{:x}", sha2::Sha256::digest(&bytes)));
            }
            return Ok(canon.to_string_lossy().into_owned());
        }
    } else if p.is_dir() {
        if let Ok(canon) = p.canonicalize() {
            if is_rel || canon.starts_with(&canon_dir) {
                return dir_contents_digest(&canon);
            }
            return Ok(canon.to_string_lossy().into_owned());
        }
    }
    if is_rel {
        return Ok(format!("missing-rel:{}:{}", canon_dir.display(), trimmed));
    }
    Ok(trimmed.to_owned())
}

fn compare_namelist_docs(
    label: &str,
    t_doc: &colm_namelist::Document,
    t_dir: &Path,
    c_doc: &colm_namelist::Document,
    c_dir: &Path,
) -> Result<()> {
    let ignored = |k: &str| {
        let low = k.to_ascii_lowercase();
        matches!(
            low.as_str(),
            "def_case_name"
                | "def_dir_output"
                | "def_dir_history"
                | "def_dir_restart"
                | "def_dir_landdata"
                | "def_hist_vars_namelist"
                | "def_forcing_namelist"
        )
    };
    let normalize_keys =
        |doc: &colm_namelist::Document| -> BTreeMap<String, (String, colm_namelist::Value)> {
            let mut out = BTreeMap::new();
            for key in doc.paths() {
                if ignored(&key) {
                    continue;
                }
                if let Some(val) = doc.get(&key) {
                    out.insert(key.to_ascii_lowercase(), (key, val.clone()));
                }
            }
            out
        };
    let t_map = normalize_keys(t_doc);
    let c_map = normalize_keys(c_doc);
    let all_keys: std::collections::BTreeSet<&String> = t_map.keys().chain(c_map.keys()).collect();
    for k_low in all_keys {
        let (t_orig, t_val) = t_map.get(k_low).with_context(|| {
            format!("{label} setting {k_low} is present in Control but missing in Treatment")
        })?;
        let (_, c_val) = c_map.get(k_low).with_context(|| {
            format!("{label} setting {t_orig} is present in Treatment but missing in Control")
        })?;
        ensure!(
            namelist_values_match(k_low, t_val, t_dir, c_val, c_dir)?,
            "Treatment {label} setting {t_orig} ({t_val}) does not match Control ({c_val})"
        );
    }
    Ok(())
}

fn namelist_values_match(
    key_lower: &str,
    t_val: &colm_namelist::Value,
    t_dir: &Path,
    c_val: &colm_namelist::Value,
    c_dir: &Path,
) -> Result<bool> {
    if key_lower == "def_solute_param_files" {
        if let (colm_namelist::Value::Str(ts), colm_namelist::Value::Str(cs)) = (t_val, c_val) {
            let norm = |s: &str, dir: &Path| -> Result<String> {
                colm_namelist::material_files::rewrite_param_files(s, |p| {
                    canonical_path_or_digest(dir, p)
                })
            };
            return Ok(norm(ts, t_dir)? == norm(cs, c_dir)?);
        }
        return Ok(t_val == c_val);
    }
    match (t_val, c_val) {
        (colm_namelist::Value::Real { text: a }, colm_namelist::Value::Real { text: b }) => {
            let parse_r = |s: &str| {
                s.trim()
                    .trim_end_matches("_r8")
                    .replace(['d', 'D'], "e")
                    .parse::<f64>()
            };
            if let (Ok(fa), Ok(fb)) = (parse_r(a), parse_r(b)) {
                return Ok((fa - fb).abs() <= 1.0e-12 * fa.abs().max(fb.abs()).max(1.0));
            }
            Ok(a.trim() == b.trim())
        }
        (colm_namelist::Value::Str(a), colm_namelist::Value::Str(b)) => {
            if is_path_like_namelist_key(key_lower) {
                return Ok(
                    canonical_path_or_digest(t_dir, a)? == canonical_path_or_digest(c_dir, b)?
                );
            }
            Ok(a.trim() == b.trim())
        }
        _ => Ok(t_val == c_val),
    }
}

fn compare_cdr_science_config(
    t: &CdrUiConfig,
    t_dir: &Path,
    c: &CdrUiConfig,
    c_dir: &Path,
) -> Result<()> {
    let opt_norm = |dir: &Path, val: &Option<String>| -> Result<Option<String>> {
        val.as_deref()
            .map(|s| canonical_path_or_digest(dir, s))
            .transpose()
    };
    let approx = |a: f64, b: f64| (a - b).abs() <= 1.0e-9 * a.abs().max(b.abs()).max(1.0);
    ensure!(
        t.pathways == c.pathways,
        "cdr.toml pathways mismatch between Treatment and Control"
    );
    ensure!(
        approx(t.tillage_depth_m, c.tillage_depth_m),
        "cdr.toml tillage_depth_m mismatch between Treatment and Control"
    );
    ensure!(
        t.cropland_only == c.cropland_only,
        "cdr.toml cropland_only mismatch between Treatment and Control"
    );
    ensure!(
        t.allowed_landtypes == c.allowed_landtypes,
        "cdr.toml allowed_landtypes mismatch between Treatment and Control"
    );
    ensure!(
        t.max_initial_ph == c.max_initial_ph,
        "cdr.toml max_initial_ph mismatch between Treatment and Control"
    );

    // Soil chemistry
    ensure!(
        t.buffer_mode == c.buffer_mode,
        "cdr.toml buffer_mode mismatch between Treatment and Control"
    );
    ensure!(
        approx(t.appelo_alpha, c.appelo_alpha),
        "cdr.toml appelo_alpha mismatch between Treatment and Control"
    );
    ensure!(
        approx(t.default_soil_ph, c.default_soil_ph),
        "cdr.toml default_soil_ph mismatch between Treatment and Control"
    );
    ensure!(
        t.default_texture == c.default_texture,
        "cdr.toml default_texture mismatch between Treatment and Control"
    );
    ensure!(
        t.wetting_mode == c.wetting_mode,
        "cdr.toml wetting_mode mismatch between Treatment and Control"
    );
    ensure!(
        approx(t.pore_mixing_alpha, c.pore_mixing_alpha),
        "cdr.toml pore_mixing_alpha mismatch between Treatment and Control"
    );
    ensure!(
        approx(t.moisture_exponent, c.moisture_exponent),
        "cdr.toml moisture_exponent mismatch between Treatment and Control"
    );
    ensure!(
        t.enable_biotic_enhancement == c.enable_biotic_enhancement,
        "cdr.toml enable_biotic_enhancement mismatch between Treatment and Control"
    );
    ensure!(
        t.enable_al_inhibition == c.enable_al_inhibition,
        "cdr.toml enable_al_inhibition mismatch between Treatment and Control"
    );
    ensure!(
        t.enable_secondary_amsi == c.enable_secondary_amsi,
        "cdr.toml enable_secondary_amsi mismatch between Treatment and Control"
    );
    ensure!(
        approx(t.lab_ph_water_ratio, c.lab_ph_water_ratio),
        "cdr.toml lab_ph_water_ratio mismatch between Treatment and Control"
    );
    ensure!(
        approx(t.lab_ph_cacl2_mol_l, c.lab_ph_cacl2_mol_l),
        "cdr.toml lab_ph_cacl2_mol_l mismatch between Treatment and Control"
    );
    ensure!(
        t.enable_crop_organic_acid == c.enable_crop_organic_acid,
        "cdr.toml enable_crop_organic_acid mismatch between Treatment and Control"
    );
    ensure!(
        approx(t.nitrification_acid_stoich, c.nitrification_acid_stoich),
        "cdr.toml nitrification_acid_stoich mismatch between Treatment and Control"
    );
    ensure!(
        t.calcite_fast_eq == c.calcite_fast_eq,
        "cdr.toml calcite_fast_eq mismatch between Treatment and Control"
    );
    ensure!(
        approx(t.al_cap_mol_l, c.al_cap_mol_l),
        "cdr.toml al_cap_mol_l mismatch between Treatment and Control"
    );
    ensure!(
        opt_norm(t_dir, &t.soilgrids_dir)? == opt_norm(c_dir, &c.soilgrids_dir)?,
        "cdr.toml soilgrids_dir mismatch between Treatment and Control"
    );
    ensure!(
        opt_norm(t_dir, &t.soil_ph_file)? == opt_norm(c_dir, &c.soil_ph_file)?,
        "cdr.toml soil_ph_file mismatch between Treatment and Control"
    );
    ensure!(
        opt_norm(t_dir, &t.cec_file)? == opt_norm(c_dir, &c.cec_file)?,
        "cdr.toml cec_file mismatch between Treatment and Control"
    );

    // BGC coupling
    ensure!(
        t.enable_n_ph_coupling == c.enable_n_ph_coupling,
        "cdr.toml enable_n_ph_coupling mismatch between Treatment and Control"
    );
    ensure!(
        t.enable_val_martin_gross_nmin == c.enable_val_martin_gross_nmin,
        "cdr.toml enable_val_martin_gross_nmin mismatch between Treatment and Control"
    );
    ensure!(
        t.no_frozen_nitrif_denitrif == c.no_frozen_nitrif_denitrif,
        "cdr.toml no_frozen_nitrif_denitrif mismatch between Treatment and Control"
    );
    ensure!(
        t.crop_ph_floor == c.crop_ph_floor,
        "cdr.toml crop_ph_floor mismatch between Treatment and Control"
    );
    ensure!(
        t.denit_ph_cropland_only == c.denit_ph_cropland_only,
        "cdr.toml denit_ph_cropland_only mismatch between Treatment and Control"
    );
    ensure!(
        t.enable_soc_ph_scaling == c.enable_soc_ph_scaling,
        "cdr.toml enable_soc_ph_scaling mismatch between Treatment and Control"
    );
    ensure!(
        approx(t.soc_ph_50_lo, c.soc_ph_50_lo),
        "cdr.toml soc_ph_50_lo mismatch between Treatment and Control"
    );
    ensure!(
        approx(t.soc_ph_50_hi, c.soc_ph_50_hi),
        "cdr.toml soc_ph_50_hi mismatch between Treatment and Control"
    );
    ensure!(
        approx(t.soc_ph_slope, c.soc_ph_slope),
        "cdr.toml soc_ph_slope mismatch between Treatment and Control"
    );
    ensure!(
        approx(t.soc_ph_bounds[0], c.soc_ph_bounds[0])
            && approx(t.soc_ph_bounds[1], c.soc_ph_bounds[1]),
        "cdr.toml soc_ph_bounds mismatch between Treatment and Control"
    );
    ensure!(
        t.enable_soc_ca_stabilization == c.enable_soc_ca_stabilization,
        "cdr.toml enable_soc_ca_stabilization mismatch between Treatment and Control"
    );
    ensure!(
        approx(t.soc_ca_alpha_stab, c.soc_ca_alpha_stab),
        "cdr.toml soc_ca_alpha_stab mismatch between Treatment and Control"
    );
    ensure!(
        approx(t.soc_ca_half_sat_mol_l, c.soc_ca_half_sat_mol_l),
        "cdr.toml soc_ca_half_sat_mol_l mismatch between Treatment and Control"
    );
    ensure!(
        approx(t.p_fert_gain_max, c.p_fert_gain_max),
        "cdr.toml p_fert_gain_max mismatch between Treatment and Control"
    );

    // River chemistry & diagnostics
    ensure!(
        t.river_enabled == c.river_enabled,
        "cdr.toml river.enabled mismatch between Treatment and Control"
    );
    ensure!(
        t.background_mode == c.background_mode,
        "cdr.toml river.background_mode mismatch between Treatment and Control"
    );
    ensure!(
        approx(t.default_bg_alk_mol_l, c.default_bg_alk_mol_l),
        "cdr.toml river.default_bg_alk_mol_l mismatch between Treatment and Control"
    );
    ensure!(
        approx(t.default_bg_dic_mol_l, c.default_bg_dic_mol_l),
        "cdr.toml river.default_bg_dic_mol_l mismatch between Treatment and Control"
    );
    ensure!(
        approx(t.default_bg_ca_mol_l, c.default_bg_ca_mol_l),
        "cdr.toml river.default_bg_ca_mol_l mismatch between Treatment and Control"
    );
    ensure!(
        approx(t.default_bg_mg_mol_l, c.default_bg_mg_mol_l),
        "cdr.toml river.default_bg_mg_mol_l mismatch between Treatment and Control"
    );
    ensure!(
        t.enable_degassing == c.enable_degassing,
        "cdr.toml river.enable_degassing mismatch between Treatment and Control"
    );
    ensure!(
        t.allow_river_ingassing == c.allow_river_ingassing,
        "cdr.toml river.allow_river_ingassing mismatch between Treatment and Control"
    );
    ensure!(
        t.enable_calcite_precip == c.enable_calcite_precip,
        "cdr.toml river.enable_calcite_precip mismatch between Treatment and Control"
    );
    ensure!(
        approx(t.omega_crit, c.omega_crit),
        "cdr.toml river.omega_crit mismatch between Treatment and Control"
    );
    ensure!(
        approx(t.k_calcite_mol_m2_s, c.k_calcite_mol_m2_s),
        "cdr.toml river.k_calcite_mol_m2_s mismatch between Treatment and Control"
    );
    ensure!(
        approx(t.n_calcite, c.n_calcite),
        "cdr.toml river.n_calcite mismatch between Treatment and Control"
    );
    ensure!(
        approx(t.ocean_salinity_psu, c.ocean_salinity_psu),
        "cdr.toml river.ocean_salinity_psu mismatch between Treatment and Control"
    );
    ensure!(
        approx(t.ocean_temp_c, c.ocean_temp_c),
        "cdr.toml river.ocean_temp_c mismatch between Treatment and Control"
    );
    ensure!(
        opt_norm(t_dir, &t.background_file)? == opt_norm(c_dir, &c.background_file)?,
        "cdr.toml river.background_file mismatch between Treatment and Control"
    );
    ensure!(
        t.write_layered_diagnostics == c.write_layered_diagnostics,
        "cdr.toml output.write_layered_diagnostics mismatch between Treatment and Control"
    );
    Ok(())
}

fn build_single_summary(case: &Path) -> Result<SingleSummaryResult> {
    let layout = Layout::new(case);
    let name = colm_case::case_name(&layout.case_nml())?;
    let hist_dir = resolve_summary_out_dir(case, &layout)
        .join(&name)
        .join("history");
    if !hist_dir.is_dir() {
        return Ok(empty_single_summary());
    }

    let cdr_prefix = format!("{name}_cdr_hist_");
    let mut cdr_files: Vec<PathBuf> = std::fs::read_dir(&hist_dir)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(&cdr_prefix) && n.ends_with(".nc"))
        })
        .collect();
    if cdr_files.is_empty() {
        return Ok(empty_single_summary());
    }
    cdr_files.sort();

    struct HistoryRecordRow {
        time_unix: i64,
        time_s_1900: f64,
        interval_raw: f64,
        win_start_raw: f64,
        win_end_raw: f64,
        ph_pw_mean: f64,
        ph_lab_mean: f64,
        rock_mass_t_ha: f64,
        applied_rock_cum_t_ha: f64,
        diss_rate: f64,
        net_soil_co2_rate: f64,
        leach_ta_rate: f64,
        leach_dic_rate: f64,
        nox_flux: f64,
        nh3_frac: f64,
        ph_pw_layers: [f64; 10],
        ph_lab_layers: [f64; 10],
        riv_degas_rate: f64,
        riv_precip_rate: f64,
        ocean_ta_rate: f64,
        ocean_cdr_rate: f64,
        mask_diss_rate: [u8; 32],
        mask_net_soil_co2: [u8; 32],
        mask_leach_ta: [u8; 32],
        mask_leach_dic: [u8; 32],
        mask_applied_rock_cum: [u8; 32],
        mask_rock_mass: [u8; 32],
        mask_ph_pw: [u8; 32],
        mask_ph_lab: [u8; 32],
        mask_nox_flux: [u8; 32],
        mask_nh3_frac: [u8; 32],
        mask_riv_degas: [u8; 32],
        mask_riv_precip: [u8; 32],
        mask_ocean_ta: [u8; 32],
        mask_ocean_cdr: [u8; 32],
        mask_riv_ph: [u8; 32],
        mask_riv_omega_cal: [u8; 32],
    }

    let mut patch_lon_deg: Option<Vec<f64>> = None;
    let mut patch_lat_deg: Option<Vec<f64>> = None;
    let mut river_xy: Option<Vec<(i32, i32)>> = None;
    let mut has_river = false;
    let mut max_omega_calcite = 0.0_f64;
    let mut layered = false;
    let mut expected_patches: Option<usize> = None;
    let mut expected_river_cells: Option<usize> = None;
    let mut rows = Vec::<HistoryRecordRow>::new();

    for fp in &cdr_files {
        let file = netcdf::open(fp).with_context(|| format!("cannot open {}", fp.display()))?;
        let t_var = file.variable("time").context("CDR history missing time")?;
        let t_vals = t_var.get_values::<f64, _>(..)?;
        let nt = t_vals.len();
        if nt == 0 {
            continue;
        }
        let file_time_unix = colm_hist::time::unix_seconds(&t_vals);
        let read_opt_1d = |var_name: &str| -> Result<Vec<f64>> {
            if file.variable(var_name).is_some() {
                let vals = read_file_1d(&file, fp, var_name)?;
                if vals.len() == nt {
                    return Ok(vals);
                }
            }
            Ok(vec![f64::NAN; nt])
        };
        let file_interval = read_opt_1d("CDR_INTERVAL_SECONDS")?;
        let file_win_start = read_opt_1d("CDR_WINDOW_START_SECONDS")?;
        let file_win_end = read_opt_1d("CDR_WINDOW_END_SECONDS")?;
        for t in 0..nt {
            let s_ok = is_valid(file_win_start[t]);
            let e_ok = is_valid(file_win_end[t]);
            ensure!(
                s_ok == e_ok,
                "CDR history file {} record {t} has partial CDR_WINDOW_START_SECONDS/CDR_WINDOW_END_SECONDS metadata",
                fp.display()
            );
            if s_ok && e_ok {
                ensure!(
                    file_win_end[t] > file_win_start[t],
                    "CDR history file {} record {t} has non-positive accumulation window [{}, {}]",
                    fp.display(),
                    file_win_start[t],
                    file_win_end[t]
                );
            }
        }
        for idx in 1..nt {
            if is_valid(file_win_end[idx - 1]) && is_valid(file_win_start[idx]) {
                ensure!(
                    file_win_start[idx] >= file_win_end[idx - 1] - 1.0e-3,
                    "CDR history file {} contains overlapping or out-of-order accumulation windows ([{}, {}] after [{}, {}])",
                    fp.display(),
                    file_win_start[idx],
                    file_win_end[idx],
                    file_win_start[idx - 1],
                    file_win_end[idx - 1]
                );
            } else {
                ensure!(
                    t_vals[idx] > t_vals[idx - 1],
                    "CDR history file {} contains duplicate or out-of-order timestamp ({} <= {})",
                    fp.display(),
                    file_time_unix[idx],
                    file_time_unix[idx - 1]
                );
            }
        }

        if let (Some(lon_v), Some(lat_v)) = (
            file.variable("CDR_PATCH_LON"),
            file.variable("CDR_PATCH_LAT"),
        ) {
            let lons = lon_v.get_values::<f64, _>(..)?;
            let lats = lat_v.get_values::<f64, _>(..)?;
            if let (Some(prev_lo), Some(prev_la)) = (&patch_lon_deg, &patch_lat_deg) {
                ensure!(
                    prev_lo == &lons && prev_la == &lats,
                    "CDR history patch coordinates changed mid-run in {}",
                    fp.display()
                );
            } else {
                patch_lon_deg = Some(lons);
                patch_lat_deg = Some(lats);
            }
        }
        if let (Some(rx_v), Some(ry_v)) =
            (file.variable("CDR_RIVER_X"), file.variable("CDR_RIVER_Y"))
        {
            let xs = rx_v.get_values::<i32, _>(..)?;
            let ys = ry_v.get_values::<i32, _>(..)?;
            let xy: Vec<(i32, i32)> = xs.into_iter().zip(ys).collect();
            if let Some(prev_xy) = &river_xy {
                ensure!(
                    prev_xy == &xy,
                    "CDR history river coordinates changed mid-run in {}",
                    fp.display()
                );
            } else {
                river_xy = Some(xy);
            }
        }

        let ph_var = file
            .variable("CDR_SOIL_PH_PW")
            .context("missing CDR_SOIL_PH_PW")?;
        let dims = ph_var.dimensions();
        let file_layered = dims.len() == 3;
        layered |= file_layered;

        let n_patch = file.dimension("patch").map_or(1, |d| d.len()).max(1);
        if let Some(prev) = expected_patches {
            ensure!(
                prev == n_patch,
                "CDR history patch dimension mismatch across files: {prev} vs {n_patch} in {}",
                fp.display()
            );
        } else {
            expected_patches = Some(n_patch);
        }
        let n_layer = if file_layered {
            file.dimension("soil_layer").map_or(10, |d| d.len())
        } else {
            1
        };
        let soil_dz: Option<Vec<f64>> = (n_layer >= 2)
            .then(|| {
                colm_core::colm_soil_grid(n_layer)
                    .ok()
                    .map(|g| g.thickness_m)
            })
            .flatten();

        type PatchMeanOut = (Vec<f64>, Vec<[u8; 32]>, Option<Vec<Vec<f64>>>);
        let read_patch_mean =
            |var_name: &str, sum_layers: bool, weights: Option<&[f64]>| -> Result<PatchMeanOut> {
                let var = file
                    .variable(var_name)
                    .with_context(|| format!("missing {var_name} in {}", fp.display()))?;
                let vdims = var.dimensions().len();
                let raw = var.get_values::<f64, _>(..)?;
                let nl = if vdims == 3 { n_layer } else { 1 };
                let mut series = Vec::with_capacity(nt);
                let mut mask_hashes = Vec::with_capacity(nt);
                let mut layer_series = (nl > 1).then(|| vec![Vec::with_capacity(nt); nl]);

                for t in 0..nt {
                    let mut acc = 0.0;
                    let mut cnt = 0usize;
                    for p in 0..n_patch {
                        if nl == 1 {
                            let v = raw[t * n_patch + p];
                            if is_valid(v) {
                                acc += v;
                                cnt += 1;
                            }
                        } else if sum_layers {
                            let mut p_sum = 0.0;
                            let mut p_ok = false;
                            for l in 0..nl {
                                let v = raw[(t * n_patch + p) * nl + l];
                                if is_valid(v) {
                                    let w =
                                        weights.and_then(|arr| arr.get(l).copied()).unwrap_or(1.0);
                                    p_sum += v * w;
                                    p_ok = true;
                                }
                            }
                            if p_ok {
                                acc += p_sum;
                                cnt += 1;
                            }
                        } else {
                            let v0 = raw[(t * n_patch + p) * nl];
                            if is_valid(v0) {
                                acc += v0;
                                cnt += 1;
                            }
                        }
                    }
                    let stride = n_patch * nl;
                    let bits = raw[t * stride..(t + 1) * stride]
                        .iter()
                        .map(|&v| is_valid(v));
                    let hash = if nl == 1 {
                        hash_validity_bits(&[n_patch], bits)
                    } else {
                        hash_validity_bits(&[n_patch, nl], bits)
                    };
                    mask_hashes.push(hash);
                    series.push(if cnt > 0 { acc / cnt as f64 } else { f64::NAN });
                    if let Some(ls) = layer_series.as_mut() {
                        for l in 0..nl {
                            let mut l_acc = 0.0;
                            let mut l_cnt = 0usize;
                            for p in 0..n_patch {
                                let v = raw[(t * n_patch + p) * nl + l];
                                if is_valid(v) {
                                    l_acc += v;
                                    l_cnt += 1;
                                }
                            }
                            ls[l].push(if l_cnt > 0 {
                                l_acc / l_cnt as f64
                            } else {
                                f64::NAN
                            });
                        }
                    }
                }
                Ok((series, mask_hashes, layer_series))
            };

        let nox_is_volumetric = file
            .variable("CDR_NOX_FLUX")
            .and_then(|v| v.attribute("units")?.value().ok())
            .is_some_and(
                |attr| matches!(attr, netcdf::AttributeValue::Str(ref u) if u.contains("m-3")),
            );

        let (pw, m_pw, pw_l) = read_patch_mean("CDR_SOIL_PH_PW", false, None)?;
        let (lab, m_lab, lab_l) = read_patch_mean("CDR_SOIL_PH_LAB", false, None)?;
        let (rock, m_rock, _) = read_patch_mean("CDR_ROCK_MASS", true, None)?;
        let (diss, m_diss, _) = read_patch_mean("CDR_DISS_RATE", false, None)?;
        let (nco2, m_nco2, _) = read_patch_mean("CDR_NET_SOIL_CO2", false, None)?;
        let (lta, m_lta, _) = read_patch_mean("CDR_LEACH_TA", false, None)?;
        let (ldic, m_ldic, _) = read_patch_mean("CDR_LEACH_DIC", false, None)?;
        let (nox, m_nox, _) = read_patch_mean(
            "CDR_NOX_FLUX",
            true,
            if nox_is_volumetric {
                soil_dz.as_deref()
            } else {
                None
            },
        )?;
        let (nh3, m_nh3, _) = read_patch_mean("CDR_NH3_FRAC", false, None)?;

        let (file_applied, m_applied) = if file.variable("CDR_APPLIED_ROCK_CUM").is_some() {
            let (applied, m_applied, _) = read_patch_mean("CDR_APPLIED_ROCK_CUM", false, None)?;
            (applied.into_iter().map(|v| v * 10.0).collect(), m_applied)
        } else {
            (vec![f64::NAN; nt], vec![absent_validity_hash(); nt])
        };

        let file_has_river = file.variable("CDR_OCEAN_NET_CDR").is_some();
        let (file_riv_degas, file_riv_precip, file_ocean_ta, file_ocean_cdr, m_riv_ph, m_riv_omega) =
            if file_has_river {
                has_river = true;
                let file_riv_cells = file.dimension("river_cell").map_or(0, |d| d.len());
                if let Some(prev) = expected_river_cells {
                    ensure!(
                        prev == file_riv_cells,
                        "CDR history river_cell dimension mismatch across files: {prev} vs {file_riv_cells} in {}",
                        fp.display()
                    );
                } else {
                    expected_river_cells = Some(file_riv_cells);
                }
                let degas = read_file_1d(&file, fp, "CDR_RIV_DEGAS_CO2")?;
                let precip = read_file_1d(&file, fp, "CDR_RIV_CACO3_PRECIP")?;
                let ota = read_file_1d(&file, fp, "CDR_OCEAN_EXPORT_TA")?;
                let ocdr = read_file_1d(&file, fp, "CDR_OCEAN_NET_CDR")?;
                let rph = read_river_cell_mask_hashes(&file, "CDR_RIV_PH", nt, file_riv_cells)?;
                let romega =
                    read_river_cell_mask_hashes(&file, "CDR_RIV_OMEGA_CAL", nt, file_riv_cells)?;
                if let Some(omega_v) = file.variable("CDR_RIV_OMEGA_CAL") {
                    for val in omega_v.get_values::<f64, _>(..)? {
                        if is_valid(val) {
                            max_omega_calcite = max_omega_calcite.max(val);
                        }
                    }
                }
                (degas, precip, ota, ocdr, rph, romega)
            } else {
                (
                    vec![f64::NAN; nt],
                    vec![f64::NAN; nt],
                    vec![f64::NAN; nt],
                    vec![f64::NAN; nt],
                    vec![absent_validity_hash(); nt],
                    vec![absent_validity_hash(); nt],
                )
            };

        for t in 0..nt {
            let mut pw_l_t = [f64::NAN; 10];
            if let Some(ls) = &pw_l {
                for (j, col) in ls.iter().enumerate().take(10) {
                    pw_l_t[j] = col[t];
                }
            }
            let mut lab_l_t = [f64::NAN; 10];
            if let Some(ls) = &lab_l {
                for (j, col) in ls.iter().enumerate().take(10) {
                    lab_l_t[j] = col[t];
                }
            }
            let rdeg = file_riv_degas[t];
            let rpre = file_riv_precip[t];
            let ota = file_ocean_ta[t];
            let ocdr = file_ocean_cdr[t];
            rows.push(HistoryRecordRow {
                time_unix: file_time_unix[t],
                time_s_1900: t_vals[t] * 60.0,
                interval_raw: file_interval[t],
                win_start_raw: file_win_start[t],
                win_end_raw: file_win_end[t],
                ph_pw_mean: pw[t],
                ph_lab_mean: lab[t],
                rock_mass_t_ha: rock[t] * 10.0, // kg m-2 -> t ha-1
                applied_rock_cum_t_ha: file_applied[t],
                diss_rate: diss[t],
                net_soil_co2_rate: nco2[t],
                leach_ta_rate: lta[t],
                leach_dic_rate: ldic[t],
                nox_flux: nox[t],
                nh3_frac: nh3[t],
                ph_pw_layers: pw_l_t,
                ph_lab_layers: lab_l_t,
                riv_degas_rate: rdeg,
                riv_precip_rate: rpre,
                ocean_ta_rate: ota,
                ocean_cdr_rate: ocdr,
                mask_diss_rate: m_diss[t],
                mask_net_soil_co2: m_nco2[t],
                mask_leach_ta: m_lta[t],
                mask_leach_dic: m_ldic[t],
                mask_applied_rock_cum: m_applied[t],
                mask_rock_mass: m_rock[t],
                mask_ph_pw: m_pw[t],
                mask_ph_lab: m_lab[t],
                mask_nox_flux: m_nox[t],
                mask_nh3_frac: m_nh3[t],
                mask_riv_degas: scalar_validity_hash(file_has_river && rdeg.is_finite()),
                mask_riv_precip: scalar_validity_hash(file_has_river && rpre.is_finite()),
                mask_ocean_ta: scalar_validity_hash(file_has_river && ota.is_finite()),
                mask_ocean_cdr: scalar_validity_hash(file_has_river && ocdr.is_finite()),
                mask_riv_ph: m_riv_ph[t],
                mask_riv_omega_cal: m_riv_omega[t],
            });
        }
    }

    if rows.is_empty() {
        return Ok(empty_single_summary());
    }

    let has_windowed = rows
        .iter()
        .any(|r| is_valid(r.win_start_raw) && is_valid(r.win_end_raw));
    let has_legacy = rows
        .iter()
        .any(|r| !is_valid(r.win_start_raw) || !is_valid(r.win_end_raw));
    ensure!(
        !(has_windowed && has_legacy),
        "CDR history mixes legacy records (missing CDR_WINDOW_START_SECONDS/CDR_WINDOW_END_SECONDS) with windowed records; refusing to order or integrate ambiguous mixed-format history"
    );

    let row_sort_key = |r: &HistoryRecordRow| -> (f64, f64, f64) {
        if has_windowed {
            (r.win_start_raw, r.win_end_raw, r.time_s_1900)
        } else {
            let start_1900 = if is_valid(r.interval_raw) && r.interval_raw > 0.0 {
                r.time_s_1900 - r.interval_raw
            } else {
                r.time_s_1900
            };
            (start_1900, r.time_s_1900, r.time_s_1900)
        }
    };
    rows.sort_by(|a, b| {
        let ka = row_sort_key(a);
        let kb = row_sort_key(b);
        ka.0.total_cmp(&kb.0)
            .then_with(|| ka.1.total_cmp(&kb.1))
            .then_with(|| ka.2.total_cmp(&kb.2))
    });

    // Use exact recorded `CDR_INTERVAL_SECONDS` when available; fall back to exact window width
    // or adjacent 1900-epoch timestamp differences (or 86400 s for single-record legacy files).
    if !has_windowed && rows.len() >= 2 && cdr_files.len() > 1 {
        for (i, row) in rows.iter().enumerate() {
            ensure!(
                is_valid(row.interval_raw) && row.interval_raw > 0.0,
                "legacy CDR history across multiple files requires valid positive CDR_INTERVAL_SECONDS on record {i}; migrate to windowed history (CDR_WINDOW_START_SECONDS/CDR_WINDOW_END_SECONDS) or re-run"
            );
        }
    }
    let mut step_dt = vec![0.0_f64; rows.len()];
    for i in 0..rows.len() {
        let recorded = rows[i].interval_raw;
        if is_valid(recorded) && recorded > 0.0 {
            step_dt[i] = recorded;
        } else if has_windowed {
            step_dt[i] = (rows[i].win_end_raw - rows[i].win_start_raw).max(1.0e-6);
        } else if rows.len() >= 2 {
            step_dt[i] = if i == 0 {
                (rows[1].time_s_1900 - rows[0].time_s_1900).max(1.0)
            } else {
                (rows[i].time_s_1900 - rows[i - 1].time_s_1900).max(1.0)
            };
        } else {
            step_dt[i] = 86_400.0;
        }
    }

    let tol = 1.0e-3;
    for i in 0..rows.len() {
        if has_windowed {
            let s = rows[i].win_start_raw;
            let e = rows[i].win_end_raw;
            ensure!(
                e > s,
                "CDR history record {i} has non-positive accumulation window [{s}, {e}]"
            );
            if i > 0 {
                let prev_e = rows[i - 1].win_end_raw;
                ensure!(
                    s >= prev_e - tol,
                    "CDR history contains overlapping time intervals (record {} starts at {} before previous record ended at {}); refusing to double-count carbon ledger",
                    i,
                    s,
                    prev_e
                );
            }
        } else if i > 0 {
            ensure!(
                rows[i].time_s_1900 > rows[i - 1].time_s_1900,
                "CDR history contains duplicate or out-of-order timestamp ({} <= {}); remove stale/overlapping _cdr_hist_*.nc records",
                rows[i].time_unix,
                rows[i - 1].time_unix
            );
            let cur_start_s = rows[i].time_s_1900 - step_dt[i];
            let prev_end_s = rows[i - 1].time_s_1900;
            ensure!(
                cur_start_s >= prev_end_s - tol,
                "CDR history contains overlapping time intervals (record {} starts at {} before previous record ended at {}); refusing to double-count carbon ledger",
                i,
                cur_start_s,
                prev_end_s
            );
        }
    }

    if !has_windowed && rows.len() >= 2 {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        enum LegacyCadence {
            Yearly,
            Monthly,
            Daily,
            Hourly,
            Fixed(i64),
        }

        let civil_from_seconds_1900 = |sec_1900: i64| -> (i32, u32, u32, i64) {
            let days_1900 = sec_1900.div_euclid(86_400);
            let rem_s = sec_1900.rem_euclid(86_400);
            let z = days_1900 - 25_567 + 719_468;
            let era = z.div_euclid(146_097);
            let doe = (z - era * 146_097) as u64;
            let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
            let y = yoe as i64 + era * 400;
            let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
            let mp = (5 * doy + 2) / 153;
            let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
            let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
            let year = (y + i64::from(m <= 2)) as i32;
            (year, m, d, rem_s)
        };

        let classify_legacy_cadence = |idx: usize,
                                       time_s_1900: f64,
                                       dt_s: f64|
         -> Result<(LegacyCadence, Option<(i64, i64)>)> {
            ensure!(
                dt_s.is_finite() && dt_s > 0.0,
                "legacy CDR history record {idx} has non-positive interval {dt_s}"
            );
            if (dt_s - 365.0 * 86_400.0).abs() <= 1.0 || (dt_s - 366.0 * 86_400.0).abs() <= 1.0 {
                let end_s = (time_s_1900 + 262_800.0 * 60.0).round() as i64;
                let start_s = end_s - dt_s.round() as i64;
                let (ye, me, de, se) = civil_from_seconds_1900(end_s);
                let (ys, ms, ds, ss) = civil_from_seconds_1900(start_s);
                ensure!(
                        (me, de, se) == (1, 1, 0)
                            && (ms, ds, ss) == (1, 1, 0)
                            && ys + 1 == ye,
                        "legacy CDR history record {idx} has yearly duration ({dt_s} s) without valid YEARLY calendar boundaries"
                    );
                return Ok((LegacyCadence::Yearly, Some((start_s, end_s))));
            }
            if [28.0, 29.0, 30.0, 31.0]
                .iter()
                .any(|&d| (dt_s - d * 86_400.0).abs() <= 1.0)
            {
                let end_s = (time_s_1900 + 21_600.0 * 60.0).round() as i64;
                let start_s = end_s - dt_s.round() as i64;
                let (ye, me, de, se) = civil_from_seconds_1900(end_s);
                let (ys, ms, ds, ss) = civil_from_seconds_1900(start_s);
                let expected_prev = if me == 1 { (ye - 1, 12) } else { (ye, me - 1) };
                ensure!(
                        (de, se) == (1, 0)
                            && (ds, ss) == (1, 0)
                            && (ys, ms) == expected_prev,
                        "legacy CDR history record {idx} has monthly duration ({dt_s} s) without valid MONTHLY calendar boundaries"
                    );
                return Ok((LegacyCadence::Monthly, Some((start_s, end_s))));
            }
            if (dt_s - 86_400.0).abs() <= 1.0 {
                return Ok((LegacyCadence::Daily, None));
            }
            if (dt_s - 3_600.0).abs() <= 1.0 {
                return Ok((LegacyCadence::Hourly, None));
            }
            Ok((LegacyCadence::Fixed((dt_s * 1000.0).round() as i64), None))
        };

        let mut cadences = Vec::with_capacity(rows.len());
        for (i, row) in rows.iter().enumerate() {
            cadences.push(classify_legacy_cadence(i, row.time_s_1900, step_dt[i])?);
        }
        let expected_cadence = cadences[0].0;
        for (i, &(cadence, bounds)) in cadences.iter().enumerate().skip(1) {
            ensure!(
                cadence == expected_cadence,
                "legacy CDR history mixes output cadences ({expected_cadence:?} at record 0 vs {cadence:?} at record {i}); strict single-cadence legacy compatibility refuses to mix cadences without CDR_WINDOW_START_SECONDS/CDR_WINDOW_END_SECONDS"
            );
            if let (Some((_, prev_end)), Some((cur_start, _))) = (cadences[i - 1].1, bounds) {
                ensure!(
                    cur_start >= prev_end,
                    "legacy CDR history contains overlapping calendar intervals (record {i} starts at {cur_start} before previous ended at {prev_end})"
                );
            } else {
                let delta_s = rows[i].time_s_1900 - rows[i - 1].time_s_1900;
                let grid = match expected_cadence {
                    LegacyCadence::Daily => 86_400.0,
                    LegacyCadence::Hourly => 3_600.0,
                    _ => step_dt[i],
                };
                let rem = delta_s.rem_euclid(grid);
                ensure!(
                    rem <= 1.0 || (grid - rem) <= 1.0,
                    "legacy CDR history has misaligned cadence phase between records {} and {} (delta={delta_s} s not aligned to {grid} s grid); refusing to integrate ambiguous legacy history without CDR_WINDOW_START_SECONDS/CDR_WINDOW_END_SECONDS",
                    i - 1,
                    i
                );
            }
        }
    }

    let n_rows = rows.len();
    let mut time_unix = Vec::with_capacity(n_rows);
    let mut win_start_s = Vec::with_capacity(n_rows);
    let mut win_end_s = Vec::with_capacity(n_rows);
    let mut ph_pw_mean = Vec::with_capacity(n_rows);
    let mut ph_lab_mean = Vec::with_capacity(n_rows);
    let mut rock_mass_t_ha = Vec::with_capacity(n_rows);
    let mut applied_rock_cum_t_ha = Vec::with_capacity(n_rows);
    let mut diss_rate = Vec::with_capacity(n_rows);
    let mut net_soil_co2_rate = Vec::with_capacity(n_rows);
    let mut leach_ta_rate = Vec::with_capacity(n_rows);
    let mut leach_dic_rate = Vec::with_capacity(n_rows);
    let mut nox_flux = Vec::with_capacity(n_rows);
    let mut nh3_frac = Vec::with_capacity(n_rows);
    let mut ph_pw_layers: Vec<Vec<f64>> = (0..10).map(|_| Vec::with_capacity(n_rows)).collect();
    let mut ph_lab_layers: Vec<Vec<f64>> = (0..10).map(|_| Vec::with_capacity(n_rows)).collect();
    let mut riv_degas_rate = Vec::with_capacity(n_rows);
    let mut riv_precip_rate = Vec::with_capacity(n_rows);
    let mut ocean_ta_rate = Vec::with_capacity(n_rows);
    let mut ocean_cdr_rate = Vec::with_capacity(n_rows);
    let mut validity = MetricValidityMasks {
        diss_rate: Vec::with_capacity(n_rows),
        net_soil_co2: Vec::with_capacity(n_rows),
        leach_ta: Vec::with_capacity(n_rows),
        leach_dic: Vec::with_capacity(n_rows),
        applied_rock_cum: Vec::with_capacity(n_rows),
        rock_mass: Vec::with_capacity(n_rows),
        ph_pw: Vec::with_capacity(n_rows),
        ph_lab: Vec::with_capacity(n_rows),
        nox_flux: Vec::with_capacity(n_rows),
        nh3_frac: Vec::with_capacity(n_rows),
        riv_degas: Vec::with_capacity(n_rows),
        riv_precip: Vec::with_capacity(n_rows),
        ocean_ta: Vec::with_capacity(n_rows),
        ocean_cdr: Vec::with_capacity(n_rows),
        riv_ph: Vec::with_capacity(n_rows),
        riv_omega_cal: Vec::with_capacity(n_rows),
    };

    for row in rows {
        time_unix.push(row.time_unix);
        win_start_s.push(is_valid(row.win_start_raw).then_some(row.win_start_raw));
        win_end_s.push(is_valid(row.win_end_raw).then_some(row.win_end_raw));
        ph_pw_mean.push(row.ph_pw_mean);
        ph_lab_mean.push(row.ph_lab_mean);
        rock_mass_t_ha.push(row.rock_mass_t_ha);
        applied_rock_cum_t_ha.push(row.applied_rock_cum_t_ha);
        diss_rate.push(row.diss_rate);
        net_soil_co2_rate.push(row.net_soil_co2_rate);
        leach_ta_rate.push(row.leach_ta_rate);
        leach_dic_rate.push(row.leach_dic_rate);
        nox_flux.push(row.nox_flux);
        nh3_frac.push(row.nh3_frac);
        for j in 0..10 {
            ph_pw_layers[j].push(row.ph_pw_layers[j]);
            ph_lab_layers[j].push(row.ph_lab_layers[j]);
        }
        riv_degas_rate.push(row.riv_degas_rate);
        riv_precip_rate.push(row.riv_precip_rate);
        ocean_ta_rate.push(row.ocean_ta_rate);
        ocean_cdr_rate.push(row.ocean_cdr_rate);
        validity.diss_rate.push(row.mask_diss_rate);
        validity.net_soil_co2.push(row.mask_net_soil_co2);
        validity.leach_ta.push(row.mask_leach_ta);
        validity.leach_dic.push(row.mask_leach_dic);
        validity.applied_rock_cum.push(row.mask_applied_rock_cum);
        validity.rock_mass.push(row.mask_rock_mass);
        validity.ph_pw.push(row.mask_ph_pw);
        validity.ph_lab.push(row.mask_ph_lab);
        validity.nox_flux.push(row.mask_nox_flux);
        validity.nh3_frac.push(row.mask_nh3_frac);
        validity.riv_degas.push(row.mask_riv_degas);
        validity.riv_precip.push(row.mask_riv_precip);
        validity.ocean_ta.push(row.mask_ocean_ta);
        validity.ocean_cdr.push(row.mask_ocean_cdr);
        validity.riv_ph.push(row.mask_riv_ph);
        validity.riv_omega_cal.push(row.mask_riv_omega_cal);
    }

    // Integrate rates: dissolution_kg_m2_s * 10 = t ha-1 s-1; mol C m-2 s-1 * 44.01e-3 * 10 = t CO2 ha-1 s-1.
    let mol_c_m2_to_t_co2_ha = 44.01e-3 * 10.0;
    let mol_c_to_t_co2 = 44.01e-6;
    let mut dissolved_rock_t_ha = 0.0_f64;
    let mut net_soil_co2_t_ha = 0.0_f64;
    let mut leach_dic_t_co2_ha = 0.0_f64;
    let mut leach_ta_kmol_ha = 0.0_f64;
    for i in 0..time_unix.len() {
        let dt = step_dt[i];
        if diss_rate[i].is_finite() {
            dissolved_rock_t_ha += diss_rate[i] * 10.0 * dt;
        }
        if net_soil_co2_rate[i].is_finite() {
            net_soil_co2_t_ha += net_soil_co2_rate[i] * mol_c_m2_to_t_co2_ha * dt;
        }
        if leach_dic_rate[i].is_finite() {
            leach_dic_t_co2_ha += leach_dic_rate[i] * mol_c_m2_to_t_co2_ha * dt;
        }
        if leach_ta_rate[i].is_finite() {
            leach_ta_kmol_ha += leach_ta_rate[i] * 10.0 * dt;
        }
    }

    let latest_applied_cum = applied_rock_cum_t_ha
        .iter()
        .rev()
        .copied()
        .find(|v| v.is_finite());
    let final_rock_t_ha = rock_mass_t_ha
        .iter()
        .rev()
        .copied()
        .find(|v| v.is_finite())
        .unwrap_or(0.0);
    let max_rock_seen = rock_mass_t_ha
        .iter()
        .copied()
        .filter(|v| v.is_finite())
        .fold(0.0_f64, f64::max);
    let applied_rock_t_ha = latest_applied_cum
        .unwrap_or_else(|| (dissolved_rock_t_ha + final_rock_t_ha).max(max_rock_seen));
    let dissolved_pct = if applied_rock_t_ha > 0.0 {
        (100.0 * dissolved_rock_t_ha / applied_rock_t_ha).clamp(0.0, 100.0)
    } else {
        0.0
    };

    let mut river_degas_t_co2 = 0.0_f64;
    let mut river_precip_t_co2 = 0.0_f64;
    let mut ocean_net_cdr_t_co2 = 0.0_f64;
    if has_river {
        for i in 0..time_unix.len().min(ocean_cdr_rate.len()) {
            let dt = step_dt[i];
            if riv_degas_rate[i].is_finite() {
                river_degas_t_co2 += riv_degas_rate[i] * mol_c_to_t_co2 * dt;
            }
            if riv_precip_rate[i].is_finite() {
                river_precip_t_co2 += riv_precip_rate[i] * mol_c_to_t_co2 * dt;
            }
            if ocean_cdr_rate[i].is_finite() {
                ocean_net_cdr_t_co2 += ocean_cdr_rate[i] * mol_c_to_t_co2 * dt;
            }
        }
    }

    let mean_valid = |vals: &[f64]| -> f64 {
        let mut s = 0.0;
        let mut n = 0usize;
        for &v in vals {
            if v.is_finite() {
                s += v;
                n += 1;
            }
        }
        if n > 0 {
            s / n as f64
        } else {
            0.0
        }
    };

    let capture_ratio = if applied_rock_t_ha > 0.0 {
        net_soil_co2_t_ha / applied_rock_t_ha
    } else {
        0.0
    };

    let opt_vec = |vals: &[f64]| -> Vec<Option<f64>> {
        vals.iter().map(|&v| v.is_finite().then_some(v)).collect()
    };

    let json = serde_json::json!({
        "available": true,
        "paired_control": false,
        "river_accounting_mode": if has_river { "gross_total" } else { "soil_only" },
        "files": cdr_files.len(),
        "layered": layered,
        "has_river": has_river,
        "kpis": {
            "applied_rock_t_ha": applied_rock_t_ha,
            "dissolved_rock_t_ha": dissolved_rock_t_ha,
            "dissolved_pct": dissolved_pct,
            "net_soil_co2_t_ha": net_soil_co2_t_ha,
            "leach_ta_kmol_ha": leach_ta_kmol_ha,
            "leach_dic_t_co2_ha": leach_dic_t_co2_ha,
            "river_degas_t_co2": river_degas_t_co2,
            "river_precip_t_co2": river_precip_t_co2,
            "ocean_net_cdr_t_co2": ocean_net_cdr_t_co2,
            "gross_ocean_alk_cdr_t_co2": ocean_net_cdr_t_co2,
            "capture_ratio_tco2_per_trock": capture_ratio,
            "max_omega_calcite": max_omega_calcite,
            "mean_nox_flux": mean_valid(&nox_flux),
            "mean_nh3_frac": mean_valid(&nh3_frac),
            "latest_ph_pw": ph_pw_mean.iter().rev().copied().find(|v| v.is_finite()),
            "latest_ph_lab": ph_lab_mean.iter().rev().copied().find(|v| v.is_finite()),
        },
        "series": {
            "time": time_unix,
            "ph_pw": opt_vec(&ph_pw_mean),
            "ph_lab": opt_vec(&ph_lab_mean),
            "rock_mass_t_ha": opt_vec(&rock_mass_t_ha),
            "net_soil_co2_rate": opt_vec(&net_soil_co2_rate),
            "nox_flux": opt_vec(&nox_flux),
            "nh3_frac": opt_vec(&nh3_frac),
            "ph_pw_layers": if layered { Some(ph_pw_layers.iter().map(|v| opt_vec(v)).collect::<Vec<_>>()) } else { None },
            "ph_lab_layers": if layered { Some(ph_lab_layers.iter().map(|v| opt_vec(v)).collect::<Vec<_>>()) } else { None },
        }
    });
    Ok(SingleSummaryResult {
        json,
        available: true,
        has_river,
        n_patches: expected_patches.unwrap_or(1),
        n_river_cells: expected_river_cells.unwrap_or(0),
        time_unix,
        step_dt,
        win_start_s,
        win_end_s,
        patch_lon_deg,
        patch_lat_deg,
        river_xy,
        validity,
    })
}

fn is_valid(v: f64) -> bool {
    v.is_finite() && (v - colm_core::MISSING).abs() > 1.0e20 && v.abs() < 1.0e30
}

fn hash_validity_bits(dims: &[usize], bits: impl Iterator<Item = bool>) -> [u8; 32] {
    use sha2::Digest;
    let mut hasher = sha2::Sha256::new();
    hasher.update(b"MASK");
    hasher.update((dims.len() as u64).to_le_bytes());
    for &d in dims {
        hasher.update((d as u64).to_le_bytes());
    }
    let mut byte = 0u8;
    let mut bit_idx = 0u8;
    for ok in bits {
        if ok {
            byte |= 1u8 << bit_idx;
        }
        bit_idx += 1;
        if bit_idx == 8 {
            hasher.update([byte]);
            byte = 0;
            bit_idx = 0;
        }
    }
    if bit_idx > 0 {
        hasher.update([byte]);
    }
    hasher.finalize().into()
}

fn absent_validity_hash() -> [u8; 32] {
    use sha2::Digest;
    let mut hasher = sha2::Sha256::new();
    hasher.update(b"ABSENT");
    hasher.finalize().into()
}

fn scalar_validity_hash(ok: bool) -> [u8; 32] {
    use sha2::Digest;
    let mut hasher = sha2::Sha256::new();
    hasher.update(b"SCALAR");
    hasher.update([u8::from(ok)]);
    hasher.finalize().into()
}

fn read_river_cell_mask_hashes(
    file: &netcdf::File,
    var_name: &str,
    nt: usize,
    n_riv_cells: usize,
) -> Result<Vec<[u8; 32]>> {
    if n_riv_cells == 0 {
        return Ok(vec![absent_validity_hash(); nt]);
    }
    let Some(var) = file.variable(var_name) else {
        return Ok(vec![absent_validity_hash(); nt]);
    };
    let raw = var.get_values::<f64, _>(..)?;
    let mut masks = Vec::with_capacity(nt);
    for t in 0..nt {
        let bits = (0..n_riv_cells)
            .map(|c| is_valid(raw.get(t * n_riv_cells + c).copied().unwrap_or(f64::NAN)));
        masks.push(hash_validity_bits(&[n_riv_cells], bits));
    }
    Ok(masks)
}

fn nc_attr_f64(var: &netcdf::Variable, name: &str) -> Option<f64> {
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

fn read_file_1d(file: &netcdf::File, path: &Path, var_name: &str) -> Result<Vec<f64>> {
    let var = file
        .variable(var_name)
        .with_context(|| format!("missing {var_name} in {}", path.display()))?;
    let fill = nc_attr_f64(&var, "_FillValue").or_else(|| nc_attr_f64(&var, "missing_value"));
    let raw = var.get_values::<f64, _>(..)?;
    Ok(raw
        .into_iter()
        .map(|v| {
            if !is_valid(v) || fill.is_some_and(|f| (v - f).abs() <= 1.0e-6 * f.abs().max(1.0)) {
                f64::NAN
            } else {
                v
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cdr_ui_config_roundtrips_toml_and_validates() {
        let cfg = CdrUiConfig {
            enabled: true,
            rate_t_ha: 50.0,
            cropland_only: true,
            max_initial_ph: Some(6.8),
            soilgrids_dir: Some("/shr04/Datasets/Ancillary/soil/v2/reprojection/nc/250m".into()),
            background_file: Some("/tmp/glorich.nc".into()),
            ..Default::default()
        };

        let toml_text = cfg.to_toml_string().unwrap();
        let back = CdrUiConfig::from_toml_str(&toml_text).unwrap();
        assert!(back.enabled);
        assert_eq!(back.rate_t_ha, 50.0);
        assert!(back.cropland_only);
        assert_eq!(back.max_initial_ph, Some(6.8));
        assert_eq!(back.soilgrids_dir, cfg.soilgrids_dir);
        assert_eq!(back.background_file, cfg.background_file);
        back.to_core_config().unwrap();
    }

    #[test]
    fn cdr_psd_preview_parses_bundled_energy_farm_csv() {
        let csv_path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/Cdr/energy_farm_psd.csv");
        cmd_psd_preview(Some(&csv_path), None, 100.0, 8).unwrap();
    }

    #[test]
    fn cdr_psd_preview_resolves_relative_csv_against_case_dir() {
        let dir = std::env::temp_dir().join(format!("colm_cli_psd_rel_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("local_psd.csv"),
            "diameter_um,mass_fraction\n10,0.25\n80,0.75\n",
        )
        .unwrap();

        cmd_psd_preview(Some(Path::new("local_psd.csv")), Some(&dir), 100.0, 8).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cdr_psd_preview_rejects_malformed_midfile_rows_like_runtime() {
        let dir = std::env::temp_dir().join(format!("colm_cli_psd_bad_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let bad_csv = dir.join("bad_psd.csv");
        std::fs::write(
            &bad_csv,
            "diameter_um,mass_fraction\n10,0.4\nnot_a_number,0.6\n",
        )
        .unwrap();
        assert!(cmd_psd_preview(Some(&bad_csv), None, 100.0, 8).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cdr_clone_control_creates_zero_rock_enabled_baseline_with_canonical_output() {
        let dir = std::env::temp_dir().join(format!("colm_cli_clone_ctrl_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let src = dir.join("erw_case");
        let dst = dir.join("ctrl_case");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(
            src.join("case.nml"),
            "&nl_colm\n  DEF_CASE_NAME = 'us_ne3'\n  DEF_dir_output = '/tmp/out'\n/\n",
        )
        .unwrap();
        let cfg = CdrUiConfig {
            enabled: true,
            rate_t_ha: 50.0,
            application_mode: "schedule".to_owned(),
            schedule: vec![(120, 25.0), (240, 25.0)],
            application_map_file: Some("/tmp/erw_map.nc".to_owned()),
            ..Default::default()
        };
        std::fs::write(src.join("cdr.toml"), cfg.to_toml_string().unwrap()).unwrap();

        let rel_dst = std::env::current_dir()
            .ok()
            .map(|cwd| {
                let mut rel = PathBuf::new();
                for c in cwd.components() {
                    if matches!(c, std::path::Component::Normal(_)) {
                        rel.push("..");
                    }
                }
                for c in dst.components() {
                    if let std::path::Component::Normal(seg) = c {
                        rel.push(seg);
                    }
                }
                rel
            })
            .unwrap_or_else(|| dst.clone());

        cmd_clone_control(&src, &rel_dst).unwrap();

        let dst_nml = std::fs::read_to_string(dst.join("case.nml")).unwrap();
        assert!(dst_nml.contains("DEF_CASE_NAME = 'us_ne3_control'"));
        let doc = colm_namelist::parse(&dst_nml).unwrap();
        let out_val = match doc.get("DEF_dir_output") {
            Some(colm_namelist::Value::Str(s)) => s.clone(),
            other => panic!("unexpected DEF_dir_output: {other:?}"),
        };
        let expected_out = std::fs::canonicalize(&dst).unwrap().join("out");
        assert!(
            Path::new(&out_val).is_absolute(),
            "expected absolute DEF_dir_output, got {out_val}"
        );
        assert_eq!(PathBuf::from(&out_val), expected_out);

        let dst_cdr =
            CdrUiConfig::from_toml_str(&std::fs::read_to_string(dst.join("cdr.toml")).unwrap())
                .unwrap();
        assert!(dst_cdr.enabled, "paired Control keeps chemistry/BGC active");
        assert_eq!(dst_cdr.rate_t_ha, 0.0);
        assert!(dst_cdr.schedule.is_empty());
        assert!(dst_cdr.application_map_file.is_none());
        assert_eq!(dst_cdr.application_mode, "annual");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cdr_summary_aligns_river_series_when_earlier_file_omits_river_vars() {
        let _guard = crate::netcdf_test_guard();
        let dir =
            std::env::temp_dir().join(format!("colm_cli_cdr_riv_align_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let hist_dir = dir.join("out").join("demo").join("history");
        std::fs::create_dir_all(&hist_dir).unwrap();
        std::fs::write(
            dir.join("case.nml"),
            "&nl_colm\n  DEF_CASE_NAME = 'demo'\n  DEF_dir_output = 'out'\n/\n",
        )
        .unwrap();

        let write_base_vars = |file: &mut netcdf::FileMut,
                               times: &[f64],
                               dts: &[f64],
                               starts: &[f64],
                               ends: &[f64]| {
            file.add_dimension("time", times.len()).unwrap();
            file.add_dimension("patch", 1).unwrap();
            file.add_variable::<f64>("time", &["time"])
                .unwrap()
                .put_values(times, ..)
                .unwrap();
            file.add_variable::<f64>("CDR_INTERVAL_SECONDS", &["time"])
                .unwrap()
                .put_values(dts, ..)
                .unwrap();
            file.add_variable::<f64>("CDR_WINDOW_START_SECONDS", &["time"])
                .unwrap()
                .put_values(starts, ..)
                .unwrap();
            file.add_variable::<f64>("CDR_WINDOW_END_SECONDS", &["time"])
                .unwrap()
                .put_values(ends, ..)
                .unwrap();
            for name in [
                "CDR_SOIL_PH_PW",
                "CDR_SOIL_PH_LAB",
                "CDR_ROCK_MASS",
                "CDR_DISS_RATE",
                "CDR_NET_SOIL_CO2",
                "CDR_LEACH_TA",
                "CDR_LEACH_DIC",
                "CDR_NOX_FLUX",
                "CDR_NH3_FRAC",
            ] {
                let vals = vec![1.0_f64; times.len()];
                file.add_variable::<f64>(name, &["time", "patch"])
                    .unwrap()
                    .put_values(&vals, ..)
                    .unwrap();
            }
        };

        // File 1: 10-day spacing (14400 min = 864000 s), no river variables.
        {
            let mut f1 = netcdf::create(hist_dir.join("demo_cdr_hist_2025-01.nc")).unwrap();
            write_base_vars(
                &mut f1,
                &[56_802_240.0, 56_816_640.0],
                &[864_000.0, 864_000.0],
                &[56_802_240.0 * 60.0 - 864_000.0, 56_802_240.0 * 60.0],
                &[56_802_240.0 * 60.0, 56_816_640.0 * 60.0],
            );
        }
        // File 2: 10-day followed by 1-day spacing, WITH river variables.
        let dt_file2_first = (56_831_040.0 - 56_816_640.0) * 60.0; // 10 days to step[2]
        let dt_file2_second = (56_832_480.0 - 56_831_040.0) * 60.0; // 1 day to step[3]
        {
            let mut f2 = netcdf::create(hist_dir.join("demo_cdr_hist_2025-02.nc")).unwrap();
            write_base_vars(
                &mut f2,
                &[56_831_040.0, 56_832_480.0],
                &[dt_file2_first, dt_file2_second],
                &[56_816_640.0 * 60.0, 56_831_040.0 * 60.0],
                &[56_831_040.0 * 60.0, 56_832_480.0 * 60.0],
            );
            for name in [
                "CDR_RIV_DEGAS_CO2",
                "CDR_RIV_CACO3_PRECIP",
                "CDR_OCEAN_EXPORT_TA",
                "CDR_OCEAN_NET_CDR",
            ] {
                f2.add_variable::<f64>(name, &["time"])
                    .unwrap()
                    .put_values(&[1.0_f64, 1.0_f64], ..)
                    .unwrap();
            }
        }

        let summary = build_summary_json(&dir).unwrap();
        let ocean_cdr = summary["kpis"]["ocean_net_cdr_t_co2"].as_f64().unwrap();
        let expected = 44.01e-6 * (dt_file2_first + dt_file2_second);
        assert!(
            (ocean_cdr - expected).abs() < 1.0e-12,
            "expected aligned river integral {expected}, got {ocean_cdr}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cdr_ui_config_rejects_simultaneous_preset_and_custom_fractions_and_roundtrips_schedule() {
        let mut stale = BTreeMap::new();
        stale.insert("NonexistentMineral".to_owned(), 1.0);
        let conflict = CdrUiConfig {
            enabled: true,
            preset: Some("Blue_Ridge_2_CaCO3".to_owned()),
            mineral_fractions: stale,
            ..Default::default()
        };
        assert!(
            conflict.to_core_config().is_err(),
            "preset + custom fractions must fail validation"
        );

        let cfg = CdrUiConfig {
            enabled: true,
            preset: Some("Blue_Ridge_2_CaCO3".to_owned()),
            mineral_fractions: BTreeMap::new(),
            application_mode: "schedule".to_owned(),
            schedule: vec![(115, 25.0), (280, 25.0)],
            ..Default::default()
        };
        let core_cfg = cfg.to_core_config().unwrap();
        assert_eq!(core_cfg.application.mode, ApplicationMode::Schedule);
        assert_eq!(
            core_cfg.application.schedule,
            vec![(115, 25.0), (280, 25.0)]
        );

        let toml_text = cfg.to_toml_string().unwrap();
        let back = CdrUiConfig::from_toml_str(&toml_text).unwrap();
        assert_eq!(back.application_mode, "schedule");
        assert_eq!(back.schedule, vec![(115, 25.0), (280, 25.0)]);
    }

    #[test]
    fn cdr_summary_uses_exact_interval_seconds_for_single_subdaily_record_and_handles_cdr_suffix() {
        let _guard = crate::netcdf_test_guard();
        let dir = std::env::temp_dir().join(format!("colm_cli_cdr_dt_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let hist_dir = dir.join("out").join("demo_cdr").join("history");
        std::fs::create_dir_all(&hist_dir).unwrap();
        std::fs::write(
            dir.join("case.nml"),
            "&nl_colm\n  DEF_CASE_NAME = 'demo_cdr'\n  DEF_dir_output = 'out'\n/\n",
        )
        .unwrap();

        // Main history file ending in `_cdr_hist_` due to case name `demo_cdr` must be ignored by `cdr-summary`.
        {
            let mut main = netcdf::create(hist_dir.join("demo_cdr_hist_2025-01.nc")).unwrap();
            main.add_dimension("time", 1).unwrap();
            main.add_dimension("patch", 1).unwrap();
            main.add_variable::<f64>("time", &["time"])
                .unwrap()
                .put_values(&[56_802_240.0], ..)
                .unwrap();
            main.add_variable::<f64>("f_fsena", &["time", "patch"])
                .unwrap()
                .put_values(&[10.0], ..)
                .unwrap();
        }
        // Single 30-min (1800 s) CDR history record: 1e-7 kg m-2 s-1 * 10 * 1800 s = 0.0018 t/ha.
        {
            let mut cdr = netcdf::create(hist_dir.join("demo_cdr_cdr_hist_2025-01.nc")).unwrap();
            cdr.add_dimension("time", 1).unwrap();
            cdr.add_dimension("patch", 1).unwrap();
            cdr.add_variable::<f64>("time", &["time"])
                .unwrap()
                .put_values(&[56_802_240.0], ..)
                .unwrap();
            cdr.add_variable::<f64>("CDR_INTERVAL_SECONDS", &["time"])
                .unwrap()
                .put_values(&[1800.0], ..)
                .unwrap();
            for (name, val) in [
                ("CDR_SOIL_PH_PW", 6.2),
                ("CDR_SOIL_PH_LAB", 6.0),
                ("CDR_ROCK_MASS", 0.5),
                ("CDR_DISS_RATE", 1.0e-7),
                ("CDR_NET_SOIL_CO2", 2.0e-7),
                ("CDR_LEACH_TA", 5.0e-8),
                ("CDR_LEACH_DIC", 4.0e-8),
                ("CDR_NOX_FLUX", 1.0e-7),
                ("CDR_NH3_FRAC", 0.02),
            ] {
                cdr.add_variable::<f64>(name, &["time", "patch"])
                    .unwrap()
                    .put_values(&[val], ..)
                    .unwrap();
            }
        }

        let summary = build_summary_json(&dir).unwrap();
        let dissolved = summary["kpis"]["dissolved_rock_t_ha"].as_f64().unwrap();
        assert!(
            (dissolved - 0.0018).abs() < 1.0e-12,
            "expected 0.0018 t/ha from 1800 s interval, got {dissolved}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cdr_summary_depth_integrates_layered_volumetric_nox_flux_and_honors_def_dir_output() {
        let _guard = crate::netcdf_test_guard();
        let dir = std::env::temp_dir().join(format!("colm_cli_cdr_summary_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let custom_out = dir.join("custom_out");
        let hist_dir = custom_out.join("demo").join("history");
        std::fs::create_dir_all(&hist_dir).unwrap();
        std::fs::write(
            dir.join("case.nml"),
            format!(
                "&nl_colm\n  DEF_CASE_NAME = 'demo'\n  DEF_dir_output = '{}'\n/\n",
                custom_out.display()
            ),
        )
        .unwrap();

        let grid = colm_core::colm_soil_grid(10).unwrap();
        let dz_sum: f64 = grid.thickness_m.iter().sum();

        let nc_path = hist_dir.join("demo_cdr_hist_2025-01.nc");
        {
            let mut file = netcdf::create(&nc_path).unwrap();
            file.add_dimension("time", 2).unwrap();
            file.add_dimension("patch", 1).unwrap();
            file.add_dimension("soil_layer", 10).unwrap();
            file.add_variable::<f64>("time", &["time"])
                .unwrap()
                .put_values(&[56_802_240.0, 56_803_680.0], ..)
                .unwrap();

            for (name, val) in [
                ("CDR_DISS_RATE", 1.0e-7),
                ("CDR_NET_SOIL_CO2", 2.0e-7),
                ("CDR_LEACH_TA", 5.0e-8),
                ("CDR_LEACH_DIC", 4.0e-8),
            ] {
                file.add_variable::<f64>(name, &["time", "patch"])
                    .unwrap()
                    .put_values(&[val, val], ..)
                    .unwrap();
            }

            let ones_20 = [1.0_f64; 20];
            for (name, val, units) in [
                ("CDR_SOIL_PH_PW", 6.3, "1"),
                ("CDR_SOIL_PH_LAB", 6.1, "1"),
                ("CDR_SOIL_PCO2", 0.004, "atm"),
                ("CDR_ROCK_MASS", 0.5, "kg m-2"),
                ("CDR_SOIL_SIC", 0.01, "mol C m-2"),
                ("CDR_SOIL_AMSI", 0.02, "mol Si m-2"),
                ("CDR_NOX_FLUX", 1.0e-6, "g N m-3 s-1"),
                ("CDR_NH3_FRAC", 0.03, "1"),
            ] {
                let mut v = file
                    .add_variable::<f64>(name, &["time", "patch", "soil_layer"])
                    .unwrap();
                v.put_attribute("units", units).unwrap();
                let vals: Vec<f64> = ones_20.iter().map(|x| x * val).collect();
                v.put_values(&vals, ..).unwrap();
            }
        }

        // Verify resolve_summary_out_dir + volumetric integration math directly
        let layout = Layout::new(&dir);
        assert_eq!(resolve_summary_out_dir(&dir, &layout), custom_out);
        let summary = build_summary_json(&dir).unwrap();
        let mean_nox = summary["kpis"]["mean_nox_flux"].as_f64().unwrap();
        assert!(
            (mean_nox - 1.0e-6 * dz_sum).abs() < 1.0e-12,
            "expected volumetric NOx ({}) * total thickness ({}), got {}",
            1.0e-6,
            dz_sum,
            mean_nox
        );
        cmd_summary(&dir, None).unwrap();

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cdr_summary_filters_netcdf_fill_in_interval_seconds_and_prefers_applied_rock_cum() {
        let dir = std::env::temp_dir().join(format!("colm_cdr_fill_cum_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let hist_dir = dir.join("out/demo/history");
        std::fs::create_dir_all(&hist_dir).unwrap();
        std::fs::write(
            dir.join("case.nml"),
            "&nl_colm\n  DEF_CASE_NAME = 'demo'\n/\n",
        )
        .unwrap();

        let nc_path = hist_dir.join("demo_cdr_hist_2025-01.nc");
        {
            let mut f = netcdf::create(&nc_path).unwrap();
            f.add_unlimited_dimension("time").unwrap();
            f.add_dimension("patch", 1).unwrap();
            f.add_variable::<i32>("time", &["time"])
                .unwrap()
                .put_values(&[1000_i32, 1030_i32], ..)
                .unwrap();
            // Simulate legacy row 0 getting NC_FILL_DOUBLE (9.969209968386869e+36) when row 1 added CDR_INTERVAL_SECONDS!
            let nc_fill_double: f64 = 9.969209968386869e+36;
            f.add_variable::<f64>("CDR_INTERVAL_SECONDS", &["time"])
                .unwrap()
                .put_values(&[nc_fill_double, 1800.0], ..)
                .unwrap();
            // Two 1800s records at 1.0e-7 kg/m2/s = 0.0036 t/ha dissolved (NOT 9.97e30 t/ha!)
            f.add_variable::<f64>("CDR_DISS_RATE", &["time", "patch"])
                .unwrap()
                .put_values(&[1.0e-7, 1.0e-7], ..)
                .unwrap();
            f.add_variable::<f64>("CDR_APPLIED_ROCK_CUM", &["time", "patch"])
                .unwrap()
                .put_values(&[10.0, 10.0], ..)
                .unwrap();
            for (name, vals) in [
                ("CDR_SOIL_PH_PW", [6.1, 6.2]),
                ("CDR_SOIL_PH_LAB", [6.0, 6.0]),
                ("CDR_ROCK_MASS", [5.0, 0.0]),
                ("CDR_NET_SOIL_CO2", [0.0, 0.0]),
                ("CDR_LEACH_TA", [0.0, 0.0]),
                ("CDR_LEACH_DIC", [0.0, 0.0]),
                ("CDR_NOX_FLUX", [0.0, 0.0]),
                ("CDR_NH3_FRAC", [0.0, 0.0]),
            ] {
                f.add_variable::<f64>(name, &["time", "patch"])
                    .unwrap()
                    .put_values(&vals, ..)
                    .unwrap();
            }
        }
        let s = build_summary_json(&dir).unwrap();
        let diss = s["kpis"]["dissolved_rock_t_ha"].as_f64().unwrap();
        assert!((diss - 0.0036).abs() < 1.0e-9, "dissolved_rock_t_ha={diss}");
        let applied = s["kpis"]["applied_rock_t_ha"].as_f64().unwrap();
        assert!(
            (applied - 100.0).abs() < 1.0e-9,
            "applied_rock_t_ha={applied}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cdr_clone_control_copies_relative_subdirectory_assets_and_canonicalizes_parent_refs() {
        let tmp = std::env::temp_dir().join(format!("colm_cdr_clone_rel_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let src = tmp.join("erw_case");
        let dest = tmp.join("ctrl_case");
        std::fs::create_dir_all(src.join("inputs")).unwrap();
        std::fs::write(
            src.join("case.nml"),
            "&nl_colm\n  DEF_CASE_NAME = 'field'\n/\n",
        )
        .unwrap();
        std::fs::write(
            src.join("inputs/psd.csv"),
            "diameter_um,mass_fraction\n10,1.0\n",
        )
        .unwrap();
        std::fs::write(src.join("inputs/soil.nc"), b"dummy-nc").unwrap();
        std::fs::write(tmp.join("shared_bg.nc"), b"dummy-bg").unwrap();
        std::fs::write(
            src.join("cdr.toml"),
            "[cdr]\nenabled = true\n[erw.feedstock]\npsd_csv = \"inputs/psd.csv\"\n[erw.application]\nrate_t_ha = 50.0\n[erw.soil]\nsoil_ph_file = \"inputs/soil.nc\"\n[erw.river]\nbackground_file = \"../shared_bg.nc\"\n",
        )
        .unwrap();

        cmd_clone_control(&src, &dest).unwrap();
        assert!(dest.join("inputs/psd.csv").is_file());
        assert!(dest.join("inputs/soil.nc").is_file());
        let loaded =
            CdrUiConfig::from_toml_str(&std::fs::read_to_string(dest.join("cdr.toml")).unwrap())
                .unwrap();
        assert_eq!(loaded.psd_csv.as_deref(), Some("inputs/psd.csv"));
        assert_eq!(loaded.soil_ph_file.as_deref(), Some("inputs/soil.nc"));
        let expected_bg = tmp
            .join("shared_bg.nc")
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert_eq!(
            loaded.background_file.as_deref(),
            Some(expected_bg.as_str())
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn cdr_summary_paired_control_reports_exact_net_erw_delta_and_rejects_nonzero_control() {
        let _guard = crate::netcdf_test_guard();
        let tmp = std::env::temp_dir().join(format!("colm_cdr_paired_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);

        let write_case = |sub: &str, applied_cum: f64, diss: f64, soil_co2: f64, ocean_cdr: f64| {
            let dir = tmp.join(sub);
            let hist_dir = dir.join("out").join("demo").join("history");
            std::fs::create_dir_all(&hist_dir).unwrap();
            std::fs::write(
                dir.join("case.nml"),
                "&nl_colm\n  DEF_CASE_NAME = 'demo'\n  DEF_dir_output = 'out'\n/\n",
            )
            .unwrap();
            let mut f = netcdf::create(hist_dir.join("demo_cdr_hist_2025-01.nc")).unwrap();
            f.add_unlimited_dimension("time").unwrap();
            f.add_dimension("patch", 1).unwrap();
            f.add_variable::<i32>("time", &["time"])
                .unwrap()
                .put_values(&[1440_i32], ..)
                .unwrap();
            f.add_variable::<f64>("CDR_INTERVAL_SECONDS", &["time"])
                .unwrap()
                .put_values(&[86_400.0], ..)
                .unwrap();
            f.add_variable::<f64>("CDR_APPLIED_ROCK_CUM", &["time", "patch"])
                .unwrap()
                .put_values(&[applied_cum], ..)
                .unwrap();
            for (name, val) in [
                ("CDR_SOIL_PH_PW", 6.2),
                ("CDR_SOIL_PH_LAB", 6.0),
                ("CDR_ROCK_MASS", (applied_cum - diss * 86_400.0).max(0.0)),
                ("CDR_DISS_RATE", diss),
                ("CDR_NET_SOIL_CO2", soil_co2),
                ("CDR_LEACH_TA", 2.0 * diss),
                ("CDR_LEACH_DIC", soil_co2),
                ("CDR_NOX_FLUX", 1.0e-8),
                ("CDR_NH3_FRAC", 0.01),
            ] {
                f.add_variable::<f64>(name, &["time", "patch"])
                    .unwrap()
                    .put_values(&[val], ..)
                    .unwrap();
            }
            for (name, val) in [
                ("CDR_RIV_DEGAS_CO2", 0.5),
                ("CDR_RIV_CACO3_PRECIP", 0.25),
                ("CDR_OCEAN_EXPORT_TA", ocean_cdr * 1.2),
                ("CDR_OCEAN_NET_CDR", ocean_cdr),
            ] {
                f.add_variable::<f64>(name, &["time"])
                    .unwrap()
                    .put_values(&[val], ..)
                    .unwrap();
            }
            dir
        };

        let treat_dir = write_case("treat", 4.0, 1.0e-7, 2.0e-7, 100.0);
        let ctrl_dir = write_case("ctrl", 0.0, 0.0, 5.0e-8, 30.0);
        let bad_ctrl_dir = write_case("bad_ctrl", 1.0, 1.0e-8, 5.0e-8, 30.0);

        let single = build_summary_with_control(&treat_dir, None).unwrap();
        assert_eq!(single["paired_control"], serde_json::json!(false));
        assert_eq!(
            single["river_accounting_mode"],
            serde_json::json!("gross_total")
        );

        let paired = build_summary_with_control(&treat_dir, Some(&ctrl_dir)).unwrap();
        assert_eq!(paired["paired_control"], serde_json::json!(true));
        assert_eq!(
            paired["river_accounting_mode"],
            serde_json::json!("net_erw_delta")
        );

        let mol_c_to_t_co2 = 44.01e-6;
        let expected_gross = 100.0 * mol_c_to_t_co2 * 86_400.0;
        let expected_ctrl = 30.0 * mol_c_to_t_co2 * 86_400.0;
        let expected_net = expected_gross - expected_ctrl;
        let net_ocean = paired["kpis"]["ocean_net_cdr_t_co2"].as_f64().unwrap();
        assert!((net_ocean - expected_net).abs() < 1.0e-9);
        assert!(
            (paired["kpis"]["gross_ocean_alk_cdr_t_co2"]
                .as_f64()
                .unwrap()
                - expected_gross)
                .abs()
                < 1.0e-9
        );
        assert!(
            (paired["kpis"]["control_ocean_alk_cdr_t_co2"]
                .as_f64()
                .unwrap()
                - expected_ctrl)
                .abs()
                < 1.0e-9
        );

        let err = build_summary_with_control(&treat_dir, Some(&bad_ctrl_dir)).unwrap_err();
        assert!(err.to_string().contains("applied_rock_t_ha"));

        let pert_cfg = CdrUiConfig {
            enabled: true,
            river_enabled: true,
            background_mode: "perturbation_plus_background".to_owned(),
            ..Default::default()
        };
        assert!(pert_cfg.to_core_config().is_err());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn cdr_clone_control_preserves_crop_metadata_and_copies_solute_param_files() {
        let tmp = std::env::temp_dir().join(format!("colm_cdr_clone_crop_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let src = tmp.join("erw_crop");
        let dest = tmp.join("ctrl_crop");
        std::fs::create_dir_all(src.join("process")).unwrap();
        std::fs::write(src.join("process/no3.nml"), "&no3\n decay = 0.01\n/\n").unwrap();
        std::fs::write(tmp.join("shared_cl.nml"), "&cl\n kd = 0.0\n/\n").unwrap();
        std::fs::write(
            src.join("case.nml"),
            "&nl_colm\n  DEF_CASE_NAME = 'crop_erw'\n  DEF_SOLUTE_PARAM_FILES = 'NO3:process/no3.nml; null; Cl:../shared_cl.nml'\n/\n",
        )
        .unwrap();
        std::fs::write(
            src.join(".colm-desktop.json"),
            r#"{"crop":true,"engine":"rust","remote_directory":"/srv/old","run_host":"cluster"}"#,
        )
        .unwrap();
        std::fs::write(
            src.join("cdr.toml"),
            "[cdr]\nenabled = true\n[erw.application]\nrate_t_ha = 40.0\n",
        )
        .unwrap();

        cmd_clone_control(&src, &dest).unwrap();

        assert!(dest.join("process/no3.nml").is_file());
        let cloned_no3 = std::fs::read_to_string(dest.join("process/no3.nml")).unwrap();
        assert!(cloned_no3.contains("decay = 0.01"));

        let cloned_meta: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(dest.join(".colm-desktop.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(cloned_meta["crop"], serde_json::json!(true));
        assert_eq!(cloned_meta["engine"], serde_json::json!("rust"));
        assert!(cloned_meta.get("remote_directory").is_none());
        assert!(cloned_meta.get("run_host").is_none());

        let doc =
            colm_namelist::parse(&std::fs::read_to_string(dest.join("case.nml")).unwrap()).unwrap();
        let Some(colm_namelist::Value::Str(solute_files)) = doc.get("DEF_SOLUTE_PARAM_FILES")
        else {
            panic!("missing DEF_SOLUTE_PARAM_FILES");
        };
        let canonical_shared = tmp
            .join("shared_cl.nml")
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        assert_eq!(
            solute_files,
            &format!("NO3:process/no3.nml,null,Cl:{canonical_shared}")
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn cdr_summary_rejects_mismatched_control_periods_domains_and_overlapping_history() {
        let _guard = crate::netcdf_test_guard();
        let tmp =
            std::env::temp_dir().join(format!("colm_cdr_pair_mismatch_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);

        let write_hist = |sub: &str,
                          applied: f64,
                          times: &[i32],
                          intervals: &[f64],
                          n_patch: usize,
                          diss_valid: bool| {
            let dir = tmp.join(sub);
            let hist_dir = dir.join("out").join("demo").join("history");
            std::fs::create_dir_all(&hist_dir).unwrap();
            std::fs::write(
                dir.join("case.nml"),
                "&nl_colm\n  DEF_CASE_NAME = 'demo'\n  DEF_dir_output = 'out'\n/\n",
            )
            .unwrap();
            let mut f = netcdf::create(hist_dir.join("demo_cdr_hist_2025-01.nc")).unwrap();
            f.add_unlimited_dimension("time").unwrap();
            f.add_dimension("patch", n_patch).unwrap();
            f.add_variable::<i32>("time", &["time"])
                .unwrap()
                .put_values(times, ..)
                .unwrap();
            f.add_variable::<f64>("CDR_INTERVAL_SECONDS", &["time"])
                .unwrap()
                .put_values(intervals, ..)
                .unwrap();
            let nt = times.len();
            let total = nt * n_patch;
            f.add_variable::<f64>("CDR_APPLIED_ROCK_CUM", &["time", "patch"])
                .unwrap()
                .put_values(&vec![applied; total], ..)
                .unwrap();
            let diss_val = if diss_valid {
                1.0e-7
            } else {
                colm_core::MISSING
            };
            f.add_variable::<f64>("CDR_DISS_RATE", &["time", "patch"])
                .unwrap()
                .put_values(
                    &vec![
                        if applied > 0.0 && diss_valid {
                            1.0e-7
                        } else if diss_valid {
                            0.0
                        } else {
                            diss_val
                        };
                        total
                    ],
                    ..,
                )
                .unwrap();
            for (name, val) in [
                ("CDR_SOIL_PH_PW", 6.2),
                ("CDR_SOIL_PH_LAB", 6.0),
                ("CDR_ROCK_MASS", applied),
                ("CDR_NET_SOIL_CO2", 2.0e-7),
                ("CDR_LEACH_TA", 0.0),
                ("CDR_LEACH_DIC", 0.0),
                ("CDR_NOX_FLUX", 0.0),
                ("CDR_NH3_FRAC", 0.0),
            ] {
                f.add_variable::<f64>(name, &["time", "patch"])
                    .unwrap()
                    .put_values(&vec![val; total], ..)
                    .unwrap();
            }
            dir
        };

        // Day 1 Treatment vs 2-day Control -> rejected
        let treat_1d = write_hist("treat_1d", 4.0, &[1440], &[86_400.0], 1, true);
        let ctrl_2d = write_hist(
            "ctrl_2d",
            0.0,
            &[1440, 2880],
            &[86_400.0, 86_400.0],
            1,
            true,
        );
        assert!(format!(
            "{:#}",
            build_summary_with_control(&treat_1d, Some(&ctrl_2d)).unwrap_err()
        )
        .contains("record count"));

        // Shifted timestamps (Day 1 vs Day 2) -> rejected
        let ctrl_shifted = write_hist("ctrl_shifted", 0.0, &[2880], &[86_400.0], 1, true);
        assert!(format!(
            "{:#}",
            build_summary_with_control(&treat_1d, Some(&ctrl_shifted)).unwrap_err()
        )
        .contains("timestamp"));

        // Different interval durations (86400 s vs 3600 s) -> rejected
        let ctrl_1h = write_hist("ctrl_1h", 0.0, &[1440], &[3600.0], 1, true);
        assert!(format!(
            "{:#}",
            build_summary_with_control(&treat_1d, Some(&ctrl_1h)).unwrap_err()
        )
        .contains("duration"));

        // Different domain patch counts (1 vs 2) -> rejected
        let ctrl_2p = write_hist("ctrl_2p", 0.0, &[1440], &[86_400.0], 2, true);
        assert!(format!(
            "{:#}",
            build_summary_with_control(&treat_1d, Some(&ctrl_2p)).unwrap_err()
        )
        .contains("patch count"));

        // Different valid-record mask (Treatment valid, Control _FillValue) -> rejected
        let ctrl_invalid = write_hist("ctrl_invalid", 0.0, &[1440], &[86_400.0], 1, false);
        assert!(format!(
            "{:#}",
            build_summary_with_control(&treat_1d, Some(&ctrl_invalid)).unwrap_err()
        )
        .contains("validity"));

        // Overlapping history intervals inside one run ([0..1440] followed by [0..2880]) -> rejected
        let overlap_dir = write_hist(
            "overlap",
            4.0,
            &[1440, 2880],
            &[86_400.0, 172_800.0],
            1,
            true,
        );
        assert!(
            format!("{:#}", build_summary_json(&overlap_dir).unwrap_err())
                .contains("overlapping time intervals")
        );

        // Duplicate timestamps -> rejected
        let dup_dir = write_hist("dup", 4.0, &[1440, 1440], &[86_400.0, 86_400.0], 1, true);
        assert!(format!("{:#}", build_summary_json(&dup_dir).unwrap_err()).contains("duplicate"));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn cdr_clone_control_preserves_custom_model_binding_and_case_data_overrides() {
        let tmp =
            std::env::temp_dir().join(format!("colm_cdr_clone_binding_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let reg_dir = tmp.join("registry");
        let src = tmp.join("treat_case");
        let dest = tmp.join("ctrl_case");
        let run_dir = tmp.join("ctrl_run");
        std::fs::create_dir_all(&src).unwrap();

        let code = colm_model::CodeRef {
            kind: colm_model::CodeKind::Official,
            workspace: None,
            commit: None,
            source_sha256: "a".repeat(64),
        };
        let registry = colm_model::Registry::open(&reg_dir).unwrap();
        let official = registry.install_official(code.clone()).unwrap();
        // Create a custom frozen model version overriding `DEF_LAI_CHANGE` (model field).
        let custom_draft = colm_model::ModelDraft {
            code_editable: None,
            id: "custom-erw-model".into(),
            name: "Custom ERW Physics".into(),
            note: "test".into(),
            parent: official.version,
            code: code.clone(),
            overlay: colm_model::Overlay {
                physics: BTreeMap::from([("DEF_TUNING_CSOILC".into(), "0.006".into())]),
                legacy_case_overrides: BTreeMap::from([(
                    "DEF_MT_AQUIFER_MIXING_WATER_MM".into(),
                    "2500.0".into(),
                )]),
                ..Default::default()
            },
            applicability: colm_model::Applicability::default(),
            generation: 0,
            derived_from: None,
            created_unix: 1,
        };
        registry.create_draft(custom_draft).unwrap();
        let custom_rev = registry.freeze("custom-erw-model", &tmp).unwrap();

        std::fs::write(
            src.join("case.nml"),
            "&nl_colm\n  DEF_CASE_NAME = 'treat_case'\n  DEF_simulation_time%timestep = 1800.\n/\n",
        )
        .unwrap();
        std::fs::write(
            src.join("cdr.toml"),
            "[cdr]\nenabled = true\n[erw.application]\nrate_t_ha = 35.0\n",
        )
        .unwrap();

        let src_binding = registry
            .migrate_case_to(&src, code.clone(), Some(custom_rev.version.clone()))
            .unwrap();
        assert_eq!(src_binding.version, custom_rev.version);

        // Mark legacy case override as explicitly Removed in case-data.json and verify it survives cloning.
        let mut src_data: colm_model::CaseData =
            serde_json::from_slice(&std::fs::read(src.join(colm_model::CASE_DATA_FILE)).unwrap())
                .unwrap();
        src_data.case_field_edits.insert(
            "DEF_MT_AQUIFER_MIXING_WATER_MM".into(),
            colm_model::CaseFieldEdit::Removed,
        );
        std::fs::write(
            src.join(colm_model::CASE_DATA_FILE),
            serde_json::to_vec_pretty(&src_data).unwrap(),
        )
        .unwrap();

        cmd_clone_control(&src, &dest).unwrap();

        let dest_binding: colm_model::CaseBinding =
            serde_json::from_slice(&std::fs::read(dest.join(colm_model::BINDING_FILE)).unwrap())
                .unwrap();
        assert_eq!(dest_binding.version, custom_rev.version);

        let dest_data: colm_model::CaseData =
            serde_json::from_slice(&std::fs::read(dest.join(colm_model::CASE_DATA_FILE)).unwrap())
                .unwrap();
        assert_eq!(
            dest_data.original_case_sha256,
            dest_binding.original_case_sha256
        );
        assert_eq!(
            dest_data
                .case_field_edits
                .get("DEF_MT_AQUIFER_MIXING_WATER_MM"),
            Some(&colm_model::CaseFieldEdit::Removed)
        );

        // Migrate & materialize via colm_model::Registry using the cloned binding cleanly!
        let verified_binding = registry.migrate_case(&dest, code).unwrap();
        assert_eq!(verified_binding.version, custom_rev.version);
        registry
            .materialize_run(&verified_binding.version, &dest, &run_dir, "op-ctrl-clone")
            .unwrap();
        let mat_doc =
            colm_namelist::parse(&std::fs::read_to_string(run_dir.join("case.nml")).unwrap())
                .unwrap();
        assert_eq!(
            mat_doc.get("DEF_TUNING_CSOILC"),
            Some(&colm_namelist::Value::Real {
                text: "0.006".into()
            }),
            "cloned Control must inherit the exact frozen custom model override"
        );
        assert!(
            mat_doc.get("DEF_MT_AQUIFER_MIXING_WATER_MM").is_none(),
            "cloned Control must honor case-data.json Removed edit instead of reverting to legacy override"
        );
        let ctrl_cdr =
            CdrUiConfig::from_toml_str(&std::fs::read_to_string(run_dir.join("cdr.toml")).unwrap())
                .unwrap();
        assert_eq!(ctrl_cdr.rate_t_ha, 0.0);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn cdr_summary_rejects_different_sites_configs_and_asymmetric_missing_metrics() {
        let _guard = crate::netcdf_test_guard();
        let tmp = std::env::temp_dir().join(format!("colm_cdr_site_compat_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);

        let write_full_case = |sub: &str,
                               lon: f64,
                               crop: bool,
                               initial_ph: f64,
                               applied: f64,
                               riv_degas: f64,
                               ocean_cdr: f64| {
            let dir = tmp.join(sub);
            let hist_dir = dir.join("out").join("demo").join("history");
            std::fs::create_dir_all(&hist_dir).unwrap();
            std::fs::write(
                dir.join("case.nml"),
                format!(
                    "&nl_colm\n  DEF_CASE_NAME = 'demo'\n  DEF_dir_output = 'out'\n  SITE_lon_location = {lon}\n/\n"
                ),
            )
            .unwrap();
            std::fs::write(
                dir.join(".colm-desktop.json"),
                format!(r#"{{"crop":{crop},"engine":"rust"}}"#),
            )
            .unwrap();
            std::fs::write(
                dir.join("cdr.toml"),
                format!(
                    "[cdr]\nenabled = true\n[erw.soil]\ndefault_soil_ph = {initial_ph}\n[erw.application]\nrate_t_ha = {}\n[erw.river]\nenabled = true\n",
                    applied * 10.0
                ),
            )
            .unwrap();
            let mut f = netcdf::create(hist_dir.join("demo_cdr_hist_2025-01.nc")).unwrap();
            f.add_unlimited_dimension("time").unwrap();
            f.add_dimension("patch", 1).unwrap();
            f.add_variable::<f64>("CDR_PATCH_LON", &["patch"])
                .unwrap()
                .put_values(&[lon], ..)
                .unwrap();
            f.add_variable::<f64>("CDR_PATCH_LAT", &["patch"])
                .unwrap()
                .put_values(&[40.0], ..)
                .unwrap();
            f.add_variable::<i32>("time", &["time"])
                .unwrap()
                .put_values(&[1440], ..)
                .unwrap();
            f.add_variable::<f64>("CDR_INTERVAL_SECONDS", &["time"])
                .unwrap()
                .put_values(&[86_400.0], ..)
                .unwrap();
            f.add_variable::<f64>("CDR_APPLIED_ROCK_CUM", &["time", "patch"])
                .unwrap()
                .put_values(&[applied], ..)
                .unwrap();
            for (name, val) in [
                ("CDR_SOIL_PH_PW", 6.2),
                ("CDR_SOIL_PH_LAB", 6.0),
                ("CDR_ROCK_MASS", applied),
                ("CDR_DISS_RATE", if applied > 0.0 { 1.0e-7 } else { 0.0 }),
                ("CDR_NET_SOIL_CO2", 2.0e-7),
                ("CDR_LEACH_TA", 0.0),
                ("CDR_LEACH_DIC", 0.0),
                ("CDR_NOX_FLUX", 0.0),
                ("CDR_NH3_FRAC", 0.0),
            ] {
                f.add_variable::<f64>(name, &["time", "patch"])
                    .unwrap()
                    .put_values(&[val], ..)
                    .unwrap();
            }
            for (name, val) in [
                ("CDR_RIV_DEGAS_CO2", riv_degas),
                ("CDR_RIV_CACO3_PRECIP", 0.25),
                ("CDR_OCEAN_EXPORT_TA", 50.0),
                ("CDR_OCEAN_NET_CDR", ocean_cdr),
            ] {
                f.add_variable::<f64>(name, &["time"])
                    .unwrap()
                    .put_values(&[val], ..)
                    .unwrap();
            }
            dir
        };

        let treat_a = write_full_case("treat_a", -88.2, false, 6.0, 4.0, 0.5, 40.0);
        let ctrl_a = write_full_case("ctrl_a", -88.2, false, 6.0, 0.0, 0.2, 20.0);
        assert!(build_summary_with_control(&treat_a, Some(&ctrl_a)).is_ok());

        // 1. Different site coordinates despite identical patch=1 and identical timestamps -> rejected!
        let ctrl_site_b = write_full_case("ctrl_b", -95.0, false, 6.0, 0.0, 0.2, 20.0);
        let err_site = build_summary_with_control(&treat_a, Some(&ctrl_site_b)).unwrap_err();
        assert!(format!("{err_site:#}").contains("coordinates"));

        // 2. Different crop metadata -> rejected!
        let ctrl_crop = write_full_case("ctrl_crop", -88.2, true, 6.0, 0.0, 0.2, 20.0);
        let err_crop = build_summary_with_control(&treat_a, Some(&ctrl_crop)).unwrap_err();
        assert!(format!("{err_crop:#}").contains("crop"));

        // 3. Different soil chemistry config in cdr.toml -> rejected!
        let ctrl_ph = write_full_case("ctrl_ph", -88.2, false, 7.5, 0.0, 0.2, 20.0);
        let err_ph = build_summary_with_control(&treat_a, Some(&ctrl_ph)).unwrap_err();
        assert!(format!("{err_ph:#}").contains("default_soil_ph"));

        // 4. Asymmetric missing river metrics (Treatment missing degas, Control missing ocean export) -> rejected!
        let treat_no_degas =
            write_full_case("treat_nd", -88.2, false, 6.0, 4.0, colm_core::MISSING, 40.0);
        let ctrl_no_ocean =
            write_full_case("ctrl_no", -88.2, false, 6.0, 0.0, 0.2, colm_core::MISSING);
        let err_asym =
            build_summary_with_control(&treat_no_degas, Some(&ctrl_no_ocean)).unwrap_err();
        assert!(format!("{err_asym:#}").contains("validity"));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn cdr_summary_rejects_mismatched_valid_patch_masks_and_identical_relative_paths_with_different_contents(
    ) {
        let tmp = std::env::temp_dir().join(format!("colm_cdr_grid_rel_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);

        let write_two_patch_case = |sub: &str,
                                    solute_body: &str,
                                    soilgrid_tile_body: &str,
                                    applied: f64,
                                    diss_pair: [f64; 2]| {
            let dir = tmp.join(sub);
            let hist_dir = dir.join("out").join("demo").join("history");
            let inputs_dir = dir.join("inputs");
            let sg_dir = inputs_dir.join("sg");
            std::fs::create_dir_all(&hist_dir).unwrap();
            std::fs::create_dir_all(&sg_dir).unwrap();
            std::fs::write(inputs_dir.join("solute.nml"), solute_body).unwrap();
            std::fs::write(sg_dir.join("tile_01.txt"), soilgrid_tile_body).unwrap();
            std::fs::write(
                dir.join("case.nml"),
                "&nl_colm\n  DEF_CASE_NAME = 'demo'\n  DEF_dir_output = 'out'\n  DEF_solute_param_files = 'inputs/solute.nml'\n/\n",
            )
            .unwrap();
            std::fs::write(
                dir.join("cdr.toml"),
                format!(
                    "[cdr]\nenabled = true\n[erw.soil]\nsource = \"soilgrids\"\nsoilgrids_dir = \"inputs/sg\"\n[erw.application]\nrate_t_ha = {}\n",
                    applied * 10.0
                ),
            )
            .unwrap();

            let mut f = netcdf::create(hist_dir.join("demo_cdr_hist_2025-01.nc")).unwrap();
            f.add_unlimited_dimension("time").unwrap();
            f.add_dimension("patch", 2).unwrap();
            f.add_variable::<f64>("CDR_PATCH_LON", &["patch"])
                .unwrap()
                .put_values(&[-88.2, -88.1], ..)
                .unwrap();
            f.add_variable::<f64>("CDR_PATCH_LAT", &["patch"])
                .unwrap()
                .put_values(&[40.0, 40.1], ..)
                .unwrap();
            f.add_variable::<i32>("time", &["time"])
                .unwrap()
                .put_values(&[1440], ..)
                .unwrap();
            f.add_variable::<f64>("CDR_INTERVAL_SECONDS", &["time"])
                .unwrap()
                .put_values(&[86_400.0], ..)
                .unwrap();
            f.add_variable::<f64>("CDR_APPLIED_ROCK_CUM", &["time", "patch"])
                .unwrap()
                .put_values(&[applied, applied], ..)
                .unwrap();
            f.add_variable::<f64>("CDR_DISS_RATE", &["time", "patch"])
                .unwrap()
                .put_values(&diss_pair, ..)
                .unwrap();
            for name in [
                "CDR_SOIL_PH_PW",
                "CDR_SOIL_PH_LAB",
                "CDR_ROCK_MASS",
                "CDR_NET_SOIL_CO2",
                "CDR_LEACH_TA",
                "CDR_LEACH_DIC",
                "CDR_NOX_FLUX",
                "CDR_NH3_FRAC",
            ] {
                f.add_variable::<f64>(name, &["time", "patch"])
                    .unwrap()
                    .put_values(&[1.0, 1.0], ..)
                    .unwrap();
            }
            dir
        };

        // Baseline valid 2-patch pair.
        let treat_ok = write_two_patch_case("treat_ok", "ph_min = 4.0", "clay=25", 4.0, [0.1, 0.2]);
        let ctrl_ok = write_two_patch_case("ctrl_ok", "ph_min = 4.0", "clay=25", 0.0, [0.0, 0.0]);
        assert!(build_summary_with_control(&treat_ok, Some(&ctrl_ok)).is_ok());

        // 1. Different valid grid subsets (patch 1 fill in Treatment vs both valid in Control) -> rejected!
        let treat_half = write_two_patch_case(
            "treat_half",
            "ph_min = 4.0",
            "clay=25",
            4.0,
            [0.1, colm_core::MISSING],
        );
        let err_grid = build_summary_with_control(&treat_half, Some(&ctrl_ok)).unwrap_err();
        assert!(format!("{err_grid:#}").contains("validity mask"));

        // 2. Same relative `DEF_solute_param_files` string `'inputs/solute.nml'` but different file contents -> rejected!
        let ctrl_diff_sol =
            write_two_patch_case("ctrl_diff_sol", "ph_min = 6.5", "clay=25", 0.0, [0.0, 0.0]);
        let err_sol = build_summary_with_control(&treat_ok, Some(&ctrl_diff_sol)).unwrap_err();
        assert!(format!("{err_sol:#}").contains("DEF_solute_param_files"));

        // 3. Same relative `soilgrids_dir` string `"inputs/sg"` but different directory contents -> rejected!
        let ctrl_diff_sg =
            write_two_patch_case("ctrl_diff_sg", "ph_min = 4.0", "clay=90", 0.0, [0.0, 0.0]);
        let err_sg = build_summary_with_control(&treat_ok, Some(&ctrl_diff_sg)).unwrap_err();
        assert!(format!("{err_sg:#}").contains("soilgrids_dir"));

        // 4. Symlink inside `inputs/sg` pointing to different external target contents -> rejected!
        #[cfg(unix)]
        {
            let ext_a = tmp.join("ext_a.txt");
            let ext_b = tmp.join("ext_b.txt");
            std::fs::write(&ext_a, "sand=40").unwrap();
            std::fs::write(&ext_b, "sand=75").unwrap();
            let treat_sym =
                write_two_patch_case("treat_sym", "ph_min = 4.0", "clay=25", 4.0, [0.1, 0.2]);
            let ctrl_sym =
                write_two_patch_case("ctrl_sym", "ph_min = 4.0", "clay=25", 0.0, [0.0, 0.0]);
            std::os::unix::fs::symlink(
                &ext_a,
                treat_sym.join("inputs").join("sg").join("sand_link.txt"),
            )
            .unwrap();
            std::os::unix::fs::symlink(
                &ext_b,
                ctrl_sym.join("inputs").join("sg").join("sand_link.txt"),
            )
            .unwrap();
            let err_sym = build_summary_with_control(&treat_sym, Some(&ctrl_sym)).unwrap_err();
            assert!(format!("{err_sym:#}").contains("soilgrids_dir"));

            // Broken symlink inside `inputs/sg` -> explicit error instead of silent ignore.
            let treat_broken =
                write_two_patch_case("treat_broken", "ph_min = 4.0", "clay=25", 4.0, [0.1, 0.2]);
            std::os::unix::fs::symlink(
                tmp.join("does_not_exist.txt"),
                treat_broken.join("inputs").join("sg").join("broken.txt"),
            )
            .unwrap();
            assert!(build_summary_with_control(&treat_broken, Some(&ctrl_ok)).is_err());
        }

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn cdr_summary_orders_switched_grouping_filenames_chronologically_without_false_overlap() {
        let tmp = std::env::temp_dir().join(format!("colm_cdr_chrono_sort_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let hist_dir = tmp.join("out").join("demo").join("history");
        std::fs::create_dir_all(&hist_dir).unwrap();
        std::fs::write(
            tmp.join("case.nml"),
            "&nl_colm\n  DEF_CASE_NAME = 'demo'\n  DEF_dir_output = 'out'\n/\n",
        )
        .unwrap();

        // Notice lexicographically `demo_cdr_hist_2020-02.nc` sorts BEFORE `demo_cdr_hist_2020.nc`
        // (`'-'` ASCII 45 < `'.'` ASCII 46), AND switching grouping back and forth places day 1
        // and day 3 in `2020.nc` while day 2 is in `2020-02.nc`.
        let write_records = |fname: &str, recs: &[(i32, f64, f64, f64)]| {
            let mut f = netcdf::create(hist_dir.join(fname)).unwrap();
            f.add_unlimited_dimension("time").unwrap();
            f.add_dimension("patch", 1).unwrap();
            let mins: Vec<i32> = recs.iter().map(|r| r.0).collect();
            let starts: Vec<f64> = recs.iter().map(|r| r.1).collect();
            let ends: Vec<f64> = recs.iter().map(|r| r.2).collect();
            let diss: Vec<f64> = recs.iter().map(|r| r.3).collect();
            let dts = vec![86_400.0; recs.len()];
            let ones = vec![1.0; recs.len()];
            f.add_variable::<i32>("time", &["time"])
                .unwrap()
                .put_values(&mins, ..)
                .unwrap();
            f.add_variable::<f64>("CDR_INTERVAL_SECONDS", &["time"])
                .unwrap()
                .put_values(&dts, ..)
                .unwrap();
            f.add_variable::<f64>("CDR_WINDOW_START_SECONDS", &["time"])
                .unwrap()
                .put_values(&starts, ..)
                .unwrap();
            f.add_variable::<f64>("CDR_WINDOW_END_SECONDS", &["time"])
                .unwrap()
                .put_values(&ends, ..)
                .unwrap();
            f.add_variable::<f64>("CDR_APPLIED_ROCK_CUM", &["time", "patch"])
                .unwrap()
                .put_values(&ones, ..)
                .unwrap();
            f.add_variable::<f64>("CDR_DISS_RATE", &["time", "patch"])
                .unwrap()
                .put_values(&diss, ..)
                .unwrap();
            for (name, val) in [
                ("CDR_SOIL_PH_PW", 6.2),
                ("CDR_SOIL_PH_LAB", 6.0),
                ("CDR_ROCK_MASS", 0.9),
                ("CDR_NET_SOIL_CO2", 0.0),
                ("CDR_LEACH_TA", 0.0),
                ("CDR_LEACH_DIC", 0.0),
                ("CDR_NOX_FLUX", 0.0),
                ("CDR_NH3_FRAC", 0.0),
            ] {
                let vals = vec![val; recs.len()];
                f.add_variable::<f64>(name, &["time", "patch"])
                    .unwrap()
                    .put_values(&vals, ..)
                    .unwrap();
            }
        };

        write_records(
            "demo_cdr_hist_2020.nc",
            &[
                (1440, 0.0, 86_400.0, 1.0e-7),
                (4320, 172_800.0, 259_200.0, 1.0e-7),
            ],
        );
        write_records(
            "demo_cdr_hist_2020-02.nc",
            &[(2880, 86_400.0, 172_800.0, 1.0e-7)],
        );

        let summary = build_summary_json(&tmp).unwrap();
        assert_eq!(summary["available"], true);
        assert_eq!(summary["files"], 2);
        assert_eq!(summary["series"]["time"].as_array().unwrap().len(), 3);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn cdr_clone_control_from_run_snapshot_preserves_frozen_crop_and_model_after_source_edits() {
        let tmp = std::env::temp_dir().join(format!("colm_cdr_clone_snap_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let src = tmp.join("site_a");
        let run_dir = src.join("runs").join("op-snap-1");
        std::fs::create_dir_all(&run_dir).unwrap();

        // Source case was later edited to crop=true, whereas the run snapshot `runs/op-snap-1`
        // froze crop=false at materialization time.
        std::fs::write(
            src.join(".colm-desktop.json"),
            r#"{"crop":true,"engine":"rust"}"#,
        )
        .unwrap();
        std::fs::write(
            run_dir.join(".colm-desktop.json"),
            r#"{"crop":false,"engine":"rust"}"#,
        )
        .unwrap();
        std::fs::write(
            run_dir.join("case.nml"),
            "&nl_colm\n  DEF_CASE_NAME = 'site_a'\n  DEF_dir_output = 'out'\n  SITE_lon_location = -88.2\n/\n",
        )
        .unwrap();
        std::fs::write(
            run_dir.join("cdr.toml"),
            "[cdr]\nenabled = true\n[erw.soil]\ndefault_soil_ph = 5.8\n[erw.application]\nrate_t_ha = 50.0\n",
        )
        .unwrap();
        let mut run_manifest = colm_model::MaterializedRun {
            schema: colm_model::SCHEMA,
            operation_id: "op-snap-1".into(),
            source_case: src.clone(),
            run_case: run_dir.clone(),
            version: colm_model::VersionRef {
                id: "official".into(),
                revision: 1,
            },
            code: colm_model::CodeRef {
                kind: colm_model::CodeKind::Official,
                workspace: None,
                commit: None,
                source_sha256: "0".repeat(64),
            },
            case_sha256: "1".repeat(64),
            effective_nml_sha256: "2".repeat(64),
            overlay_sha256: "3".repeat(64),
            revision_fingerprint: "fp-snap-1".into(),
            artifact_paths: Vec::new(),
            inputs: BTreeMap::from([(".colm-desktop.json".into(), "4".repeat(64))]),
        };
        std::fs::write(
            run_dir.join(colm_model::RUN_MANIFEST),
            serde_json::to_vec_pretty(&run_manifest).unwrap(),
        )
        .unwrap();

        let dest = tmp.join("site_a_control");
        cmd_clone_control(&run_dir, &dest).unwrap();

        let meta: serde_json::Value =
            serde_json::from_slice(&std::fs::read(dest.join(".colm-desktop.json")).unwrap())
                .unwrap();
        assert_eq!(meta["crop"], false);
        assert!(dest.join(colm_model::BINDING_FILE).is_file());
        let binding: colm_model::CaseBinding =
            serde_json::from_slice(&std::fs::read(dest.join(colm_model::BINDING_FILE)).unwrap())
                .unwrap();
        assert_eq!(
            binding.version,
            colm_model::VersionRef {
                id: "official".into(),
                revision: 1,
            }
        );
        let ctrl_cdr =
            CdrUiConfig::from_toml_str(&std::fs::read_to_string(dest.join("cdr.toml")).unwrap())
                .unwrap();
        assert!((ctrl_cdr.default_soil_ph - 5.8).abs() < 1.0e-12);
        assert_eq!(ctrl_cdr.rate_t_ha, 0.0);

        // If a frozen `.colm-desktop.json` listed in `inputs` is missing, fail instead of reading
        // mutable `source_case/.colm-desktop.json`.
        std::fs::remove_file(run_dir.join(".colm-desktop.json")).unwrap();
        let dest_missing = tmp.join("site_a_control_missing");
        assert!(cmd_clone_control(&run_dir, &dest_missing).is_err());

        // If `.colm-desktop.json` was NOT part of the frozen snapshot `inputs`, do not pull
        // `source_case/.colm-desktop.json` either.
        run_manifest.inputs.clear();
        std::fs::write(
            run_dir.join(colm_model::RUN_MANIFEST),
            serde_json::to_vec_pretty(&run_manifest).unwrap(),
        )
        .unwrap();
        let dest_no_meta = tmp.join("site_a_control_no_meta");
        cmd_clone_control(&run_dir, &dest_no_meta).unwrap();
        assert!(!dest_no_meta.join(".colm-desktop.json").exists());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn cdr_summary_rejects_mixed_legacy_and_windowed_history_formats() {
        let tmp = std::env::temp_dir().join(format!("colm_cdr_mixed_epoch_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);

        type MixedHistRec = (i32, f64, Option<(f64, f64)>);
        let write_hist_file = |case_dir: &Path, fname: &str, recs: &[MixedHistRec]| {
            let hist_dir = case_dir.join("out").join("demo").join("history");
            std::fs::create_dir_all(&hist_dir).unwrap();
            std::fs::write(
                case_dir.join("case.nml"),
                "&nl_colm\n  DEF_CASE_NAME = 'demo'\n  DEF_dir_output = 'out'\n/\n",
            )
            .unwrap();
            let mut f = netcdf::create(hist_dir.join(fname)).unwrap();
            f.add_unlimited_dimension("time").unwrap();
            f.add_dimension("patch", 1).unwrap();
            let mins: Vec<i32> = recs.iter().map(|r| r.0).collect();
            let dts: Vec<f64> = recs.iter().map(|r| r.1).collect();
            let ones = vec![1.0; recs.len()];
            f.add_variable::<i32>("time", &["time"])
                .unwrap()
                .put_values(&mins, ..)
                .unwrap();
            f.add_variable::<f64>("CDR_INTERVAL_SECONDS", &["time"])
                .unwrap()
                .put_values(&dts, ..)
                .unwrap();
            if recs.iter().all(|r| r.2.is_some()) {
                let starts: Vec<f64> = recs.iter().map(|r| r.2.unwrap().0).collect();
                let ends: Vec<f64> = recs.iter().map(|r| r.2.unwrap().1).collect();
                f.add_variable::<f64>("CDR_WINDOW_START_SECONDS", &["time"])
                    .unwrap()
                    .put_values(&starts, ..)
                    .unwrap();
                f.add_variable::<f64>("CDR_WINDOW_END_SECONDS", &["time"])
                    .unwrap()
                    .put_values(&ends, ..)
                    .unwrap();
            }
            f.add_variable::<f64>("CDR_APPLIED_ROCK_CUM", &["time", "patch"])
                .unwrap()
                .put_values(&ones, ..)
                .unwrap();
            for (name, val) in [
                ("CDR_SOIL_PH_PW", 6.2),
                ("CDR_SOIL_PH_LAB", 6.0),
                ("CDR_ROCK_MASS", 0.9),
                ("CDR_DISS_RATE", 1.0e-7),
                ("CDR_NET_SOIL_CO2", 0.0),
                ("CDR_LEACH_TA", 0.0),
                ("CDR_LEACH_DIC", 0.0),
                ("CDR_NOX_FLUX", 0.0),
                ("CDR_NH3_FRAC", 0.0),
            ] {
                let vals = vec![val; recs.len()];
                f.add_variable::<f64>(name, &["time", "patch"])
                    .unwrap()
                    .put_values(&vals, ..)
                    .unwrap();
            }
        };

        // 2020-01-01 00:00 in seconds since 1900-01-01 = 63,113,760 min * 60 = 3,786,825,600 s.
        let jan1_00_min = 63_113_760_i32;
        let jan1_00_s = f64::from(jan1_00_min) * 60.0;
        let day_s = 86_400.0;

        // 1. Legacy file + windowed file -> refused cleanly rather than guessing label shifts.
        let mix_fwd = tmp.join("mix_fwd");
        write_hist_file(
            &mix_fwd,
            "demo_cdr_hist_2020-01.nc",
            &[(jan1_00_min + 720, day_s, None)],
        );
        write_hist_file(
            &mix_fwd,
            "demo_cdr_hist_2020-01-02.nc",
            &[(
                jan1_00_min + 1440 + 720,
                day_s,
                Some((jan1_00_s + day_s, jan1_00_s + 2.0 * day_s)),
            )],
        );
        let fwd_err = build_summary_json(&mix_fwd).unwrap_err();
        assert!(
            format!("{fwd_err:#}").contains("mixes legacy records"),
            "got: {fwd_err:#}"
        );

        // 2. Windowed file + legacy 7200s TIMESTEP file (overlapping) -> ALSO refused cleanly!
        let mix_rev = tmp.join("mix_rev");
        write_hist_file(
            &mix_rev,
            "demo_cdr_hist_2020-01-01.nc",
            &[(
                jan1_00_min + 30,
                3600.0,
                Some((jan1_00_s, jan1_00_s + 3600.0)),
            )],
        );
        write_hist_file(
            &mix_rev,
            "demo_cdr_hist_2020-01-01b.nc",
            &[(jan1_00_min + 120, 7200.0, None)],
        );
        let rev_err = build_summary_json(&mix_rev).unwrap_err();
        assert!(
            format!("{rev_err:#}").contains("mixes legacy records"),
            "got: {rev_err:#}"
        );

        // 3. Pure legacy multi-file history still works normally.
        let pure_legacy = tmp.join("pure_legacy");
        write_hist_file(
            &pure_legacy,
            "demo_cdr_hist_2020-01-01.nc",
            &[(jan1_00_min + 720, day_s, None)],
        );
        write_hist_file(
            &pure_legacy,
            "demo_cdr_hist_2020-01-02.nc",
            &[(jan1_00_min + 1440 + 720, day_s, None)],
        );
        let leg_res = build_single_summary(&pure_legacy).unwrap();
        assert_eq!(leg_res.time_unix.len(), 2);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn cdr_summary_accepts_subminute_second_level_history_records_and_rejects_subsecond_overlap() {
        let tmp = std::env::temp_dir().join(format!("colm_cdr_submin_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);

        let write_submin = |case_dir: &Path, second_start_offset: f64| {
            let hist_dir = case_dir.join("out").join("demo").join("history");
            std::fs::create_dir_all(&hist_dir).unwrap();
            std::fs::write(
                case_dir.join("case.nml"),
                "&nl_colm\n  DEF_CASE_NAME = 'demo'\n  DEF_dir_output = 'out'\n/\n",
            )
            .unwrap();
            let mut f = netcdf::create(hist_dir.join("demo_cdr_hist_2020-01.nc")).unwrap();
            f.add_unlimited_dimension("time").unwrap();
            f.add_dimension("patch", 1).unwrap();

            // Two 30 s TIMESTEP records falling within the same truncated minute `63_113_760`.
            let min_same = 63_113_760_i32;
            let s0 = f64::from(min_same) * 60.0;
            f.add_variable::<i32>("time", &["time"])
                .unwrap()
                .put_values(&[min_same, min_same], ..)
                .unwrap();
            f.add_variable::<f64>("CDR_INTERVAL_SECONDS", &["time"])
                .unwrap()
                .put_values(&[30.0, 30.0], ..)
                .unwrap();
            f.add_variable::<f64>("CDR_WINDOW_START_SECONDS", &["time"])
                .unwrap()
                .put_values(&[s0, s0 + second_start_offset], ..)
                .unwrap();
            f.add_variable::<f64>("CDR_WINDOW_END_SECONDS", &["time"])
                .unwrap()
                .put_values(&[s0 + 30.0, s0 + second_start_offset + 30.0], ..)
                .unwrap();
            f.add_variable::<f64>("CDR_APPLIED_ROCK_CUM", &["time", "patch"])
                .unwrap()
                .put_values(&[1.0, 1.0], ..)
                .unwrap();
            for (name, val) in [
                ("CDR_SOIL_PH_PW", 6.2),
                ("CDR_SOIL_PH_LAB", 6.0),
                ("CDR_ROCK_MASS", 0.9),
                ("CDR_DISS_RATE", 1.0e-7),
                ("CDR_NET_SOIL_CO2", 0.0),
                ("CDR_LEACH_TA", 0.0),
                ("CDR_LEACH_DIC", 0.0),
                ("CDR_NOX_FLUX", 0.0),
                ("CDR_NH3_FRAC", 0.0),
            ] {
                f.add_variable::<f64>(name, &["time", "patch"])
                    .unwrap()
                    .put_values(&[val, val], ..)
                    .unwrap();
            }
        };

        let ok_dir = tmp.join("ok_submin");
        write_submin(&ok_dir, 30.0);
        let summary = build_summary_json(&ok_dir).unwrap();
        assert_eq!(summary["available"], true);
        assert_eq!(summary["series"]["time"].as_array().unwrap().len(), 2);
        assert!(
            (summary["kpis"]["dissolved_rock_t_ha"].as_f64().unwrap() - 1.0e-7 * 10.0 * 60.0).abs()
                < 1.0e-12
        );

        let bad_dir = tmp.join("bad_subsec_overlap");
        write_submin(&bad_dir, 29.5);
        let err = build_summary_json(&bad_dir).unwrap_err();
        assert!(format!("{err:#}").contains("overlapping"), "got: {err:#}");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn cdr_summary_enforces_strict_single_cadence_for_legacy_history_and_rejects_overlap() {
        let _guard = crate::netcdf_test_guard();
        let tmp = std::env::temp_dir().join(format!("colm_cdr_leg_cadence_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);

        let write_legacy_file = |case_dir: &Path, fname: &str, recs: &[(i32, Option<f64>)]| {
            let hist_dir = case_dir.join("out").join("demo").join("history");
            std::fs::create_dir_all(&hist_dir).unwrap();
            std::fs::write(
                case_dir.join("case.nml"),
                "&nl_colm\n  DEF_CASE_NAME = 'demo'\n  DEF_dir_output = 'out'\n/\n",
            )
            .unwrap();
            let mut f = netcdf::create(hist_dir.join(fname)).unwrap();
            f.add_unlimited_dimension("time").unwrap();
            f.add_dimension("patch", 1).unwrap();
            let mins: Vec<i32> = recs.iter().map(|r| r.0).collect();
            let ones = vec![1.0; recs.len()];
            f.add_variable::<i32>("time", &["time"])
                .unwrap()
                .put_values(&mins, ..)
                .unwrap();
            if recs.iter().all(|r| r.1.is_some()) {
                let dts: Vec<f64> = recs.iter().map(|r| r.1.unwrap()).collect();
                f.add_variable::<f64>("CDR_INTERVAL_SECONDS", &["time"])
                    .unwrap()
                    .put_values(&dts, ..)
                    .unwrap();
            }
            f.add_variable::<f64>("CDR_APPLIED_ROCK_CUM", &["time", "patch"])
                .unwrap()
                .put_values(&ones, ..)
                .unwrap();
            for (name, val) in [
                ("CDR_SOIL_PH_PW", 6.2),
                ("CDR_SOIL_PH_LAB", 6.0),
                ("CDR_ROCK_MASS", 1.0),
                ("CDR_DISS_RATE", 1.0e-7),
                ("CDR_NET_SOIL_CO2", 0.0),
                ("CDR_LEACH_TA", 0.0),
                ("CDR_LEACH_DIC", 0.0),
                ("CDR_NOX_FLUX", 0.0),
                ("CDR_NH3_FRAC", 0.0),
            ] {
                let vals = vec![val; recs.len()];
                f.add_variable::<f64>(name, &["time", "patch"])
                    .unwrap()
                    .put_values(&vals, ..)
                    .unwrap();
            }
        };

        // 2024-01-01 00:00 in minutes since 1900-01-01 (2024 is leap year):
        let jan1_min = colm_hist::schedule::tick_seconds(2024, 1, 0).unwrap() / 60;
        let jan1_min = i32::try_from(jan1_min).unwrap();
        let monthly_shift = 21_600_i32;
        let daily_shift = 720_i32;
        let hourly_shift = 30_i32;

        // 1. All-legacy Monthly Jan (31d, ends 2024-02-01, label 2024-01-17) + Daily Jan 20 (ends Jan 21) -> REJECTED!
        let mix_mon_day = tmp.join("mix_mon_day");
        let feb1_label = jan1_min + 31 * 1440 - monthly_shift;
        let jan21_daily_label = jan1_min + 21 * 1440 - daily_shift;
        write_legacy_file(
            &mix_mon_day,
            "demo_cdr_hist_2024-01.nc",
            &[(feb1_label, Some(31.0 * 86_400.0))],
        );
        write_legacy_file(
            &mix_mon_day,
            "demo_cdr_hist_2024-01-20.nc",
            &[(jan21_daily_label, Some(86_400.0))],
        );
        let err_md = build_summary_json(&mix_mon_day).unwrap_err();
        assert!(
            format!("{err_md:#}").contains("mixes output cadences"),
            "got: {err_md:#}"
        );

        // 2. All-legacy Daily Jan 1 + Hourly Jan 1 18:00 -> REJECTED!
        let mix_day_hr = tmp.join("mix_day_hr");
        write_legacy_file(
            &mix_day_hr,
            "demo_cdr_hist_2024-01-01a.nc",
            &[(jan1_min + 1440 - daily_shift, Some(86_400.0))],
        );
        write_legacy_file(
            &mix_day_hr,
            "demo_cdr_hist_2024-01-01b.nc",
            &[(jan1_min + 18 * 60 - hourly_shift, Some(3_600.0))],
        );
        let err_dh = build_summary_json(&mix_day_hr).unwrap_err();
        assert!(
            format!("{err_dh:#}").contains("mixes output cadences"),
            "got: {err_dh:#}"
        );

        // 3. Phase-mismatched 86400s TIMESTEP after DAILY (DAILY 12:00 vs TIMESTEP 18:00 -> 18h overlap) -> REJECTED!
        let phase_bad = tmp.join("phase_bad");
        write_legacy_file(
            &phase_bad,
            "demo_cdr_hist_2024-01-01.nc",
            &[(jan1_min + 1440 - daily_shift, Some(86_400.0))],
        );
        write_legacy_file(
            &phase_bad,
            "demo_cdr_hist_2024-01-02.nc",
            &[(jan1_min + 2 * 1440 - 360, Some(86_400.0))],
        );
        let err_phase = build_summary_json(&phase_bad).unwrap_err();
        assert!(
            format!("{err_phase:#}").contains("misaligned cadence phase"),
            "got: {err_phase:#}"
        );

        // 4. Apr 2024 MONTHLY (30d) + 30d non-calendar TIMESTEP -> REJECTED!
        let apr_end_min =
            i32::try_from(colm_hist::schedule::tick_seconds(2024, 122, 0).unwrap() / 60).unwrap(); // May 1 in leap 2024 (doy 31+29+31+30+1=122)
        let fake_mon = tmp.join("fake_mon");
        write_legacy_file(
            &fake_mon,
            "demo_cdr_hist_2024-04.nc",
            &[(apr_end_min - monthly_shift, Some(30.0 * 86_400.0))],
        );
        write_legacy_file(
            &fake_mon,
            "demo_cdr_hist_2024-05.nc",
            &[(
                apr_end_min + 30 * 1440 - monthly_shift,
                Some(30.0 * 86_400.0),
            )],
        );
        let err_fake_mon = build_summary_json(&fake_mon).unwrap_err();
        assert!(
            format!("{err_fake_mon:#}").contains("MONTHLY calendar boundaries"),
            "got: {err_fake_mon:#}"
        );

        // 5. Multi-file all-legacy missing `CDR_INTERVAL_SECONDS` -> REJECTED!
        let no_interval = tmp.join("no_interval");
        write_legacy_file(
            &no_interval,
            "demo_cdr_hist_2024-01-01.nc",
            &[(jan1_min + 1440 - daily_shift, None)],
        );
        write_legacy_file(
            &no_interval,
            "demo_cdr_hist_2024-01-02.nc",
            &[(jan1_min + 2 * 1440 - daily_shift, None)],
        );
        let err_noint = build_summary_json(&no_interval).unwrap_err();
        assert!(
            format!("{err_noint:#}").contains("CDR_INTERVAL_SECONDS"),
            "got: {err_noint:#}"
        );

        // 6. Valid pure single-cadence legacy Monthly (2024-01 31d + 2024-02 29d) & Yearly (2024 366d + 2025 365d) -> PASS!
        let ok_monthly = tmp.join("ok_monthly");
        let mar1_label = jan1_min + (31 + 29) * 1440 - monthly_shift;
        write_legacy_file(
            &ok_monthly,
            "demo_cdr_hist_2024-01.nc",
            &[(feb1_label, Some(31.0 * 86_400.0))],
        );
        write_legacy_file(
            &ok_monthly,
            "demo_cdr_hist_2024-02.nc",
            &[(mar1_label, Some(29.0 * 86_400.0))],
        );
        let res_mon = build_single_summary(&ok_monthly).unwrap();
        assert_eq!(res_mon.time_unix.len(), 2);

        let ok_yearly = tmp.join("ok_yearly");
        let yearly_shift = 262_800_i32;
        let y2025_jan1 =
            i32::try_from(colm_hist::schedule::tick_seconds(2025, 1, 0).unwrap() / 60).unwrap();
        let y2026_jan1 =
            i32::try_from(colm_hist::schedule::tick_seconds(2026, 1, 0).unwrap() / 60).unwrap();
        write_legacy_file(
            &ok_yearly,
            "demo_cdr_hist_2024.nc",
            &[(y2025_jan1 - yearly_shift, Some(366.0 * 86_400.0))],
        );
        write_legacy_file(
            &ok_yearly,
            "demo_cdr_hist_2025.nc",
            &[(y2026_jan1 - yearly_shift, Some(365.0 * 86_400.0))],
        );
        let res_yr = build_single_summary(&ok_yearly).unwrap();
        assert_eq!(res_yr.time_unix.len(), 2);

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
