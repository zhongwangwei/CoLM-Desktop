//! Runtime orchestration and `cdr.toml` loader for Carbon Dioxide Removal (ERW).
//!
//! Responsibilities:
//! - Deserialize and validate `cdr.toml` + optional PSD CSV curves into
//!   [`colm_core::cdr::CdrConfig`].
//! - Manage rock application schedules against CoLM's `[year, doy, sec]` calendar.
//! - Bridge CoLM soil state (`StandardLctRestartTemplate`, `StandardLctSnowSoilState`,
//!   `PatchMaterialTrack`, optional `BgcState`) to [`colm_core::cdr::soil_step`].

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{bail, ensure, Context, Result};
use colm_core::bgc_state::BgcState;
use colm_core::cdr::{
    build_default_psd, parse_psd_csv_str, soil_step, solve_soil_pco2_profile, ApplicationMode,
    AqueousLayerPools, BgcCdrConfig, BufferMode, CdrConfig, ErwApplicationConfig,
    ErwFeedstockConfig, ErwPatchState, ErwSoilConfig, ErwStepFluxes, MineralSpec,
    RiverBackgroundMode, RiverCdrConfig, SoilColumnForcing, SoilLayerForcing, SoilTextureClass,
    WettingMode, CDR_SOLUTE_NAMES, SOIL_LAYERS,
};
use colm_core::material::{soisno_slot, PatchMaterialState};
use colm_core::{LandCoverScheme, SoilField, StandardLctSnowSoilState};
use serde::Deserialize;

use crate::assembly::StandardLctRestartTemplate;
use crate::cdr_data::{SpatialApplicationMapReader, SpatialSoilChemReader};

const SECONDS_PER_YEAR: f64 = 365.0 * 86_400.0;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct CdrTomlFile {
    cdr: CdrHeaderToml,
    erw: ErwSectionToml,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct CdrHeaderToml {
    enabled: bool,
    pathways: Vec<String>,
}

impl Default for CdrHeaderToml {
    fn default() -> Self {
        Self {
            enabled: false,
            pathways: vec!["erw".to_owned()],
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ErwSectionToml {
    feedstock: ErwFeedstockToml,
    application: ErwApplicationToml,
    soil: ErwSoilToml,
    bgc_coupling: ErwBgcToml,
    river: ErwRiverToml,
    output: ErwOutputToml,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ErwFeedstockToml {
    preset: Option<String>,
    mineral_fractions: BTreeMap<String, f64>,
    psd_csv: Option<PathBuf>,
    p80_um: f64,
    n_bins: usize,
    fractal_dim: f64,
    field_factor: f64,
}

impl Default for ErwFeedstockToml {
    fn default() -> Self {
        let d = ErwFeedstockConfig::default();
        Self {
            // Leave unset here so specifying only `mineral_fractions` does not collide with
            // the default preset; `parse_cdr_toml` supplies the default preset only if both are empty.
            preset: None,
            mineral_fractions: BTreeMap::new(),
            psd_csv: None,
            p80_um: d.p80_um,
            n_bins: d.n_bins,
            fractal_dim: d.fractal_dim,
            field_factor: d.field_factor,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ErwApplicationToml {
    mode: String,
    rate_t_ha: f64,
    tillage_depth_m: f64,
    apply_day_of_year: u16,
    schedule: Vec<(u16, f64)>,
    years: Vec<i32>,
    cropland_only: bool,
    allowed_landtypes: Vec<i32>,
    max_initial_ph: Option<f64>,
    application_map_file: Option<PathBuf>,
}

impl Default for ErwApplicationToml {
    fn default() -> Self {
        let d = ErwApplicationConfig::default();
        Self {
            mode: "annual".to_owned(),
            rate_t_ha: d.rate_t_ha,
            tillage_depth_m: d.tillage_depth_m,
            apply_day_of_year: d.apply_day_of_year,
            schedule: d.schedule,
            years: Vec::new(),
            cropland_only: d.cropland_only,
            allowed_landtypes: d.allowed_landtypes,
            max_initial_ph: d.max_initial_ph,
            application_map_file: None,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ErwSoilToml {
    buffer_mode: String,
    appelo_alpha: f64,
    default_soil_ph: f64,
    default_texture: String,
    wetting_mode: String,
    pore_mixing_alpha: f64,
    moisture_exponent: f64,
    enable_biotic_enhancement: bool,
    enable_al_inhibition: bool,
    enable_secondary_amsi: bool,
    lab_ph_water_ratio: f64,
    lab_ph_cacl2_mol_l: f64,
    enable_crop_organic_acid: bool,
    nitrification_acid_stoich: f64,
    calcite_fast_eq: bool,
    al_cap_mol_l: f64,
    soilgrids_dir: Option<PathBuf>,
    soil_ph_file: Option<PathBuf>,
    cec_file: Option<PathBuf>,
}

impl Default for ErwSoilToml {
    fn default() -> Self {
        let d = ErwSoilConfig::default();
        Self {
            buffer_mode: "cec_appelo".to_owned(),
            appelo_alpha: d.appelo_alpha,
            default_soil_ph: d.default_soil_ph,
            default_texture: "loam".to_owned(),
            wetting_mode: "pore_scale".to_owned(),
            pore_mixing_alpha: d.pore_mixing_alpha,
            moisture_exponent: d.moisture_exponent,
            enable_biotic_enhancement: d.enable_biotic_enhancement,
            enable_al_inhibition: d.enable_al_inhibition,
            enable_secondary_amsi: d.enable_secondary_amsi,
            lab_ph_water_ratio: d.lab_ph_water_ratio,
            lab_ph_cacl2_mol_l: d.lab_ph_cacl2_mol_l,
            enable_crop_organic_acid: d.enable_crop_organic_acid,
            nitrification_acid_stoich: d.nitrification_acid_stoich,
            calcite_fast_eq: d.calcite_fast_eq,
            al_cap_mol_l: d.al_cap_mol_l,
            soilgrids_dir: None,
            soil_ph_file: None,
            cec_file: None,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ErwBgcToml {
    enable_n_ph_coupling: bool,
    enable_val_martin_gross_nmin: bool,
    no_frozen_nitrif_denitrif: bool,
    crop_ph_floor: bool,
    denit_ph_cropland_only: bool,
    enable_soc_ph_scaling: bool,
    soc_ph_50_lo: f64,
    soc_ph_50_hi: f64,
    soc_ph_slope: f64,
    soc_ph_bounds: [f64; 2],
    enable_soc_ca_stabilization: bool,
    soc_ca_alpha_stab: f64,
    soc_ca_half_sat_mol_l: f64,
    p_fert_gain_max: f64,
}

impl Default for ErwBgcToml {
    fn default() -> Self {
        let d = BgcCdrConfig::default();
        Self {
            enable_n_ph_coupling: d.enable_n_ph_coupling,
            enable_val_martin_gross_nmin: d.enable_val_martin_gross_nmin,
            no_frozen_nitrif_denitrif: d.no_frozen_nitrif_denitrif,
            crop_ph_floor: d.crop_ph_floor,
            denit_ph_cropland_only: d.denit_ph_cropland_only,
            enable_soc_ph_scaling: d.enable_soc_ph_scaling,
            soc_ph_50_lo: d.soc_ph_50_lo,
            soc_ph_50_hi: d.soc_ph_50_hi,
            soc_ph_slope: d.soc_ph_slope,
            soc_ph_bounds: [d.soc_ph_bounds.0, d.soc_ph_bounds.1],
            enable_soc_ca_stabilization: d.enable_soc_ca_stabilization,
            soc_ca_alpha_stab: d.soc_ca_alpha_stab,
            soc_ca_half_sat_mol_l: d.soc_ca_half_sat_mol_l,
            p_fert_gain_max: d.p_fert_gain_max,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ErwRiverToml {
    enabled: bool,
    background_mode: String,
    default_bg_alk_mol_l: f64,
    default_bg_dic_mol_l: f64,
    default_bg_ca_mol_l: f64,
    default_bg_mg_mol_l: f64,
    enable_degassing: bool,
    allow_river_ingassing: bool,
    enable_calcite_precip: bool,
    omega_crit: f64,
    k_calcite_mol_m2_s: f64,
    n_calcite: f64,
    ocean_salinity_psu: f64,
    ocean_temp_c: f64,
    background_file: Option<PathBuf>,
}

impl Default for ErwRiverToml {
    fn default() -> Self {
        let d = RiverCdrConfig::default();
        Self {
            enabled: d.enabled,
            background_mode: "full_solute".to_owned(),
            default_bg_alk_mol_l: d.default_bg_alk_mol_l,
            default_bg_dic_mol_l: d.default_bg_dic_mol_l,
            default_bg_ca_mol_l: d.default_bg_ca_mol_l,
            default_bg_mg_mol_l: d.default_bg_mg_mol_l,
            enable_degassing: d.enable_degassing,
            allow_river_ingassing: d.allow_river_ingassing,
            enable_calcite_precip: d.enable_calcite_precip,
            omega_crit: d.omega_crit,
            k_calcite_mol_m2_s: d.k_calcite_mol_m2_s,
            n_calcite: d.n_calcite,
            ocean_salinity_psu: d.ocean_salinity_psu,
            ocean_temp_c: d.ocean_temp_c,
            background_file: None,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ErwOutputToml {
    write_layered_diagnostics: bool,
}

impl Default for ErwOutputToml {
    fn default() -> Self {
        Self {
            write_layered_diagnostics: true,
        }
    }
}

/// Validated `cdr.toml` payload resolved against its on-disk location.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedCdrConfig {
    pub path: PathBuf,
    pub config: CdrConfig,
    pub psd_csv: Option<PathBuf>,
    pub soilgrids_dir: Option<PathBuf>,
    pub soil_ph_file: Option<PathBuf>,
    pub cec_file: Option<PathBuf>,
    pub application_map_file: Option<PathBuf>,
    pub river_background_file: Option<PathBuf>,
    pub continuous_application: bool,
    pub application_years: Vec<i32>,
    pub write_layered_diagnostics: bool,
}

fn parse_application_mode(raw: &str) -> Result<(ApplicationMode, bool)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "once" | "single" => Ok((ApplicationMode::Once, false)),
        "annual" | "annual_spring" => Ok((ApplicationMode::Annual, false)),
        "schedule" => Ok((ApplicationMode::Schedule, false)),
        "continuous" => Ok((ApplicationMode::Annual, true)),
        other => bail!(
            "unsupported erw.application.mode {other:?}; expected once|annual|schedule|continuous"
        ),
    }
}

fn parse_buffer_mode(raw: &str) -> Result<BufferMode> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "cec_appelo" | "appelo" => Ok(BufferMode::CecAppelo),
        "cec_gaines_thomas" | "gaines_thomas" => Ok(BufferMode::CecGainesThomas),
        "beerling_logistic" | "logistic" => Ok(BufferMode::BeerlingLogistic),
        other => bail!(
            "unsupported erw.soil.buffer_mode {other:?}; \
             expected cec_appelo|cec_gaines_thomas|beerling_logistic"
        ),
    }
}

fn parse_wetting_mode(raw: &str) -> Result<WettingMode> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "pore_scale" | "pore_scale_anand" | "anand" => Ok(WettingMode::PoreScaleAnand),
        "power_law" => Ok(WettingMode::PowerLaw),
        other => {
            bail!("unsupported erw.soil.wetting_mode {other:?}; expected pore_scale|power_law")
        }
    }
}

fn parse_texture_class(raw: &str) -> Result<SoilTextureClass> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "sand" => Ok(SoilTextureClass::Sand),
        "loam" => Ok(SoilTextureClass::Loam),
        "clay" => Ok(SoilTextureClass::Clay),
        other => bail!("unsupported erw.soil.default_texture {other:?}; expected sand|loam|clay"),
    }
}

fn parse_river_background_mode(raw: &str) -> Result<RiverBackgroundMode> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "perturbation_plus_background" => Ok(RiverBackgroundMode::PerturbationPlusBackground),
        "full_solute" => Ok(RiverBackgroundMode::FullSolute),
        other => bail!(
            "unsupported erw.river.background_mode {other:?}; \
             expected perturbation_plus_background|full_solute"
        ),
    }
}

/// Parse `cdr.toml` text into a validated [`LoadedCdrConfig`].
pub fn parse_cdr_toml(
    source: &str,
    base_dir: Option<&Path>,
    path: PathBuf,
) -> Result<LoadedCdrConfig> {
    let parsed: CdrTomlFile = toml::from_str(source)
        .with_context(|| format!("invalid CDR config in {}", path.display()))?;

    ensure!(
        !parsed.cdr.pathways.is_empty(),
        "{}: [cdr].pathways cannot be empty",
        path.display()
    );
    for pathway in &parsed.cdr.pathways {
        ensure!(
            pathway.trim().eq_ignore_ascii_case("erw"),
            "{}: unsupported pathway {:?} (only \"erw\" is implemented)",
            path.display(),
            pathway
        );
    }

    let mineral_fractions: Vec<(String, f64)> =
        parsed.erw.feedstock.mineral_fractions.into_iter().collect();
    let mut preset = parsed.erw.feedstock.preset.map(|raw| {
        raw.trim()
            .strip_prefix("preset:")
            .unwrap_or(raw.trim())
            .to_owned()
    });
    if preset.is_none() && mineral_fractions.is_empty() {
        preset = ErwFeedstockConfig::default().preset;
    }
    let (app_mode, continuous_application) = parse_application_mode(&parsed.erw.application.mode)?;

    let resolve_opt = |opt: Option<PathBuf>| -> Option<PathBuf> {
        opt.map(|raw| {
            let rel = expand_tilde(raw);
            if rel.is_relative() {
                base_dir.map_or(rel.clone(), |dir| dir.join(&rel))
            } else {
                rel
            }
        })
    };
    let psd_csv = resolve_opt(parsed.erw.feedstock.psd_csv);
    let soilgrids_dir = resolve_opt(parsed.erw.soil.soilgrids_dir);
    let soil_ph_file = resolve_opt(parsed.erw.soil.soil_ph_file);
    let cec_file = resolve_opt(parsed.erw.soil.cec_file);
    let application_map_file = resolve_opt(parsed.erw.application.application_map_file);
    let river_background_file = resolve_opt(parsed.erw.river.background_file);

    let config = CdrConfig {
        enabled: parsed.cdr.enabled,
        feedstock: ErwFeedstockConfig {
            preset,
            mineral_fractions,
            p80_um: parsed.erw.feedstock.p80_um,
            n_bins: parsed.erw.feedstock.n_bins,
            fractal_dim: parsed.erw.feedstock.fractal_dim,
            field_factor: parsed.erw.feedstock.field_factor,
        },
        application: ErwApplicationConfig {
            mode: app_mode,
            rate_t_ha: parsed.erw.application.rate_t_ha,
            tillage_depth_m: parsed.erw.application.tillage_depth_m,
            apply_day_of_year: parsed.erw.application.apply_day_of_year,
            schedule: parsed.erw.application.schedule,
            cropland_only: parsed.erw.application.cropland_only,
            allowed_landtypes: parsed.erw.application.allowed_landtypes,
            max_initial_ph: parsed.erw.application.max_initial_ph,
        },
        soil: ErwSoilConfig {
            buffer_mode: parse_buffer_mode(&parsed.erw.soil.buffer_mode)?,
            appelo_alpha: parsed.erw.soil.appelo_alpha,
            default_soil_ph: parsed.erw.soil.default_soil_ph,
            default_texture: parse_texture_class(&parsed.erw.soil.default_texture)?,
            wetting_mode: parse_wetting_mode(&parsed.erw.soil.wetting_mode)?,
            pore_mixing_alpha: parsed.erw.soil.pore_mixing_alpha,
            moisture_exponent: parsed.erw.soil.moisture_exponent,
            enable_biotic_enhancement: parsed.erw.soil.enable_biotic_enhancement,
            enable_al_inhibition: parsed.erw.soil.enable_al_inhibition,
            enable_secondary_amsi: parsed.erw.soil.enable_secondary_amsi,
            lab_ph_water_ratio: parsed.erw.soil.lab_ph_water_ratio,
            lab_ph_cacl2_mol_l: parsed.erw.soil.lab_ph_cacl2_mol_l,
            enable_crop_organic_acid: parsed.erw.soil.enable_crop_organic_acid,
            nitrification_acid_stoich: parsed.erw.soil.nitrification_acid_stoich,
            calcite_fast_eq: parsed.erw.soil.calcite_fast_eq,
            al_cap_mol_l: parsed.erw.soil.al_cap_mol_l,
        },
        bgc_coupling: BgcCdrConfig {
            enable_n_ph_coupling: parsed.erw.bgc_coupling.enable_n_ph_coupling,
            enable_val_martin_gross_nmin: parsed.erw.bgc_coupling.enable_val_martin_gross_nmin,
            no_frozen_nitrif_denitrif: parsed.erw.bgc_coupling.no_frozen_nitrif_denitrif,
            crop_ph_floor: parsed.erw.bgc_coupling.crop_ph_floor,
            denit_ph_cropland_only: parsed.erw.bgc_coupling.denit_ph_cropland_only,
            enable_soc_ph_scaling: parsed.erw.bgc_coupling.enable_soc_ph_scaling,
            soc_ph_50_lo: parsed.erw.bgc_coupling.soc_ph_50_lo,
            soc_ph_50_hi: parsed.erw.bgc_coupling.soc_ph_50_hi,
            soc_ph_slope: parsed.erw.bgc_coupling.soc_ph_slope,
            soc_ph_bounds: (
                parsed.erw.bgc_coupling.soc_ph_bounds[0],
                parsed.erw.bgc_coupling.soc_ph_bounds[1],
            ),
            enable_soc_ca_stabilization: parsed.erw.bgc_coupling.enable_soc_ca_stabilization,
            soc_ca_alpha_stab: parsed.erw.bgc_coupling.soc_ca_alpha_stab,
            soc_ca_half_sat_mol_l: parsed.erw.bgc_coupling.soc_ca_half_sat_mol_l,
            p_fert_gain_max: parsed.erw.bgc_coupling.p_fert_gain_max,
        },
        river: RiverCdrConfig {
            enabled: parsed.erw.river.enabled,
            background_mode: parse_river_background_mode(&parsed.erw.river.background_mode)?,
            default_bg_alk_mol_l: parsed.erw.river.default_bg_alk_mol_l,
            default_bg_dic_mol_l: parsed.erw.river.default_bg_dic_mol_l,
            default_bg_ca_mol_l: parsed.erw.river.default_bg_ca_mol_l,
            default_bg_mg_mol_l: parsed.erw.river.default_bg_mg_mol_l,
            enable_degassing: parsed.erw.river.enable_degassing,
            allow_river_ingassing: parsed.erw.river.allow_river_ingassing,
            enable_calcite_precip: parsed.erw.river.enable_calcite_precip,
            omega_crit: parsed.erw.river.omega_crit,
            k_calcite_mol_m2_s: parsed.erw.river.k_calcite_mol_m2_s,
            n_calcite: parsed.erw.river.n_calcite,
            ocean_salinity_psu: parsed.erw.river.ocean_salinity_psu,
            ocean_temp_c: parsed.erw.river.ocean_temp_c,
        },
    };
    config
        .validate()
        .with_context(|| format!("invalid CDR physics configuration in {}", path.display()))?;
    ensure!(
        !(config.enabled
            && config.river.enabled
            && config.river.background_mode == RiverBackgroundMode::PerturbationPlusBackground),
        "{}: erw.river.background_mode = 'perturbation_plus_background' is not supported in online coupled land-river runs because land runoff carries full non-negative solutes; use background_mode = 'full_solute' and subtract a paired zero-rock Control run (`colm-cli cdr-clone-control`)",
        path.display()
    );

    Ok(LoadedCdrConfig {
        path,
        config,
        psd_csv,
        soilgrids_dir,
        soil_ph_file,
        cec_file,
        application_map_file,
        river_background_file,
        continuous_application,
        application_years: parsed.erw.application.years,
        write_layered_diagnostics: parsed.erw.output.write_layered_diagnostics,
    })
}

fn expand_tilde(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) else {
        return path;
    };
    if text == "~" {
        return PathBuf::from(home);
    }
    if let Some(rest) = text.strip_prefix("~/").or_else(|| text.strip_prefix("~\\")) {
        return PathBuf::from(home).join(rest);
    }
    path
}

/// Read and validate `cdr.toml` from disk.
pub fn load_cdr_config(path: &Path) -> Result<LoadedCdrConfig> {
    let source =
        std::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
    parse_cdr_toml(&source, path.parent(), path.to_path_buf())
}

/// Parse a 2-column PSD CSV (`diameter_um,mass_fraction` or `radius_m,mass_fraction`)
/// and normalize bin mass fractions to sum to `1.0`.
pub fn parse_psd_csv(path: &Path) -> Result<Vec<(f64, f64)>> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
    parse_psd_csv_str(&text, &path.display().to_string())
}

/// Shared runtime configuration for all soil patches using CDR/ERW.
#[derive(Debug, Clone, PartialEq)]
pub struct CdrRuntime {
    pub config: CdrConfig,
    pub minerals: Vec<(MineralSpec, f64)>,
    pub psd_template: Vec<(f64, f64)>,
    /// Indices of `[CDR_CA, CDR_MG, CDR_NAK, CDR_ACID, CDR_DIC, CDR_SI]` inside `MaterialSet`.
    pub solute_indices: [usize; 6],
    pub continuous_application: bool,
    pub application_years: Vec<i32>,
    pub write_layered_diagnostics: bool,
    pub soil_chem: Option<std::sync::Arc<SpatialSoilChemReader>>,
    pub app_map: Option<std::sync::Arc<SpatialApplicationMapReader>>,
    pub river_background_file: Option<PathBuf>,
}

impl CdrRuntime {
    /// Build shared [`CdrRuntime`] from a validated [`LoadedCdrConfig`] and mounted `MaterialSet` indices.
    pub fn from_loaded(loaded: &LoadedCdrConfig, solute_indices: [usize; 6]) -> Result<Self> {
        let minerals = loaded.config.resolve_minerals()?;
        let psd_template = match &loaded.psd_csv {
            Some(path) => parse_psd_csv(path)?,
            None => build_default_psd(
                loaded.config.feedstock.p80_um,
                loaded.config.feedstock.n_bins,
            )?,
        };
        let soil_chem = SpatialSoilChemReader::open(
            loaded.soilgrids_dir.as_deref(),
            loaded.soil_ph_file.as_deref(),
            loaded.cec_file.as_deref(),
        )?
        .map(std::sync::Arc::new);
        let app_map = loaded
            .application_map_file
            .as_deref()
            .map(SpatialApplicationMapReader::open)
            .transpose()?
            .map(std::sync::Arc::new);
        let mut config = loaded.config.clone();
        config.feedstock.n_bins = psd_template.len();
        Ok(Self {
            config,
            minerals,
            psd_template,
            solute_indices,
            continuous_application: loaded.continuous_application,
            application_years: loaded.application_years.clone(),
            write_layered_diagnostics: loaded.write_layered_diagnostics,
            soil_chem,
            app_map,
            river_background_file: loaded.river_background_file.clone(),
        })
    }

    /// Build ordered mineralogy & PSD signature persisted alongside CDR land restarts.
    pub fn restart_metadata(&self) -> crate::cdr_io::CdrRestartMeta {
        crate::cdr_io::CdrRestartMeta {
            mineral_names: self
                .minerals
                .iter()
                .map(|(spec, _)| spec.name.clone())
                .collect(),
            n_bins: self.psd_template.len(),
            psd_radii_m: self.psd_template.iter().map(|&(r, _)| r).collect(),
            psd_fractions: self.psd_template.iter().map(|&(_, f)| f).collect(),
        }
    }

    /// Verify that a loaded CDR restart sidecar matches this run's feedstock mineralogy & PSD bins.
    pub fn validate_restart_meta(&self, meta: &crate::cdr_io::CdrRestartMeta) -> Result<()> {
        let expected = self.restart_metadata();
        ensure!(
            meta.mineral_names == expected.mineral_names,
            "CDR restart feedstock mineralogy {:?} does not match current configuration {:?}",
            meta.mineral_names,
            expected.mineral_names
        );
        ensure!(
            meta.n_bins == expected.n_bins,
            "CDR restart PSD bin count {} does not match current configuration {}",
            meta.n_bins,
            expected.n_bins
        );
        ensure!(
            meta.psd_radii_m.len() == expected.psd_radii_m.len()
                && meta.psd_fractions.len() == expected.psd_fractions.len(),
            "CDR restart PSD template length mismatch"
        );
        for (i, (&got_r, &exp_r)) in meta
            .psd_radii_m
            .iter()
            .zip(&expected.psd_radii_m)
            .enumerate()
        {
            ensure!(
                (got_r - exp_r).abs() <= 1.0e-12 * exp_r.abs().max(1.0),
                "CDR restart PSD bin {i} radius {got_r} m does not match current {exp_r} m"
            );
        }
        for (i, (&got_f, &exp_f)) in meta
            .psd_fractions
            .iter()
            .zip(&expected.psd_fractions)
            .enumerate()
        {
            ensure!(
                (got_f - exp_f).abs() <= 1.0e-12,
                "CDR restart PSD bin {i} mass fraction {got_f} does not match current {exp_f}"
            );
        }
        Ok(())
    }

    /// Rock feedstock dose (`kg m-2`) to apply on the current timestep.
    pub fn rock_application_kg_m2(
        &self,
        idate: [i32; 3],
        dt_s: f64,
        applied_cum_kg_m2: f64,
    ) -> f64 {
        self.rock_application_kg_m2_with_rate(
            idate,
            dt_s,
            applied_cum_kg_m2,
            self.config.application.rate_t_ha,
        )
    }

    /// Rock feedstock dose (`kg m-2`) for one patch, allowing spatial map override `[t ha-1 yr-1]`.
    pub fn rock_application_kg_m2_with_rate(
        &self,
        idate: [i32; 3],
        dt_s: f64,
        applied_cum_kg_m2: f64,
        annual_rate_t_ha: f64,
    ) -> f64 {
        let [year, doy, sec] = idate;
        if !self.application_years.is_empty() && !self.application_years.contains(&year) {
            return 0.0;
        }
        let rate_kg_m2 = annual_rate_t_ha.max(0.0) * 0.1;
        if self.continuous_application {
            return rate_kg_m2 * (dt_s / SECONDS_PER_YEAR);
        }
        let is_first_step_of_day = sec > 0 && (sec as f64) <= dt_s + 1.0e-6;
        if !is_first_step_of_day {
            return 0.0;
        }
        match self.config.application.mode {
            ApplicationMode::Once => {
                if applied_cum_kg_m2 <= 0.0
                    && doy == i32::from(self.config.application.apply_day_of_year)
                {
                    rate_kg_m2
                } else {
                    0.0
                }
            }
            ApplicationMode::Annual => {
                if doy == i32::from(self.config.application.apply_day_of_year) {
                    rate_kg_m2
                } else {
                    0.0
                }
            }
            ApplicationMode::Schedule => self
                .config
                .application
                .schedule
                .iter()
                .filter(|&&(sched_doy, _)| doy == i32::from(sched_doy))
                .map(|&(_, rate_t_ha)| rate_t_ha.max(0.0) * 0.1)
                .sum(),
        }
    }

    /// Determine whether a land patch satisfies `cropland_only`, `allowed_landtypes`, and
    /// `max_initial_ph` eligibility criteria for rock application.
    pub fn patch_eligible_for_application(
        &self,
        template: &StandardLctRestartTemplate,
        pft: Option<&colm_core::PftPatch>,
        erw_state: &ErwPatchState,
    ) -> bool {
        if self.config.application.cropland_only && !is_cropland_patch(template, pft) {
            return false;
        }
        if !self.config.application.allowed_landtypes.is_empty()
            && !self
                .config
                .application
                .allowed_landtypes
                .contains(&(template.land_class as i32))
        {
            return false;
        }
        if let Some(max_ph) = self.config.application.max_initial_ph {
            if erw_state.baseline_soil_ph_pw[0] > max_ph {
                return false;
            }
        }
        true
    }
}

/// Fraction of the patch area occupied by cropland (`0.0..=1.0`).
///
/// In PFT/PC subgrid mode (`pft.is_some()`), all natural vegetation and crops share
/// `land_class = 1` on the soil patch, so cropland coverage is summed from crop PFTs
/// (`pftclass >= 15`). In LCT mode, cropland patches are identified by `land_class`.
fn cropland_application_fraction(
    template: &StandardLctRestartTemplate,
    pft: Option<&colm_core::PftPatch>,
) -> f64 {
    if template.patch_type != 0 {
        return 0.0;
    }
    if let Some(pft) = pft {
        return pft
            .parameters
            .iter()
            .filter(|p| p.class >= 15 && p.fraction.is_finite() && p.fraction > 0.0)
            .map(|p| p.fraction)
            .sum::<f64>()
            .clamp(0.0, 1.0);
    }
    match template.physics.land_cover_scheme {
        LandCoverScheme::Igbp => {
            if matches!(template.land_class, 12 | 14) {
                1.0
            } else {
                0.0
            }
        }
        LandCoverScheme::Usgs => {
            if matches!(template.land_class, 2..=6) {
                1.0
            } else {
                0.0
            }
        }
    }
}

fn is_cropland_patch(
    template: &StandardLctRestartTemplate,
    pft: Option<&colm_core::PftPatch>,
) -> bool {
    cropland_application_fraction(template, pft) > 0.0
}

#[inline]
fn valid_positive(val: Option<f64>, fallback: f64) -> f64 {
    match val {
        Some(v) if v.is_finite() && v > 0.0 && v > -1.0e20 => v,
        _ => fallback,
    }
}

#[inline]
fn to_pct(raw: Option<f64>, fallback_pct: f64) -> f64 {
    match raw {
        Some(v) if v.is_finite() && v >= 0.0 && v > -1.0e20 => {
            if v <= 1.0 {
                (v * 100.0).clamp(0.0, 100.0)
            } else {
                v.clamp(0.0, 100.0)
            }
        }
        _ => fallback_pct,
    }
}

/// Extract 10-layer [`SoilColumnForcing`] from CoLM's patch template + current dynamic states.
#[allow(clippy::too_many_arguments)]
pub fn build_soil_column_forcing(
    runtime: &CdrRuntime,
    template: &StandardLctRestartTemplate,
    temp_k: &[f64],
    wliq_kg_m2: &[f64],
    wice_kg_m2: &[f64],
    bgc: Option<&BgcState>,
    dt_s: f64,
    atm_pco2_atm: f64,
    rock_apply_kg_m2: f64,
) -> SoilColumnForcing {
    let geom = template.cdr_soil_geometry();
    let has_soil = template.soil.patches > 0;
    let soil_field = |field: SoilField, layer: usize| -> Option<f64> {
        (has_soil && layer < template.soil.layers).then(|| template.soil.get(field, layer, 0))
    };
    let mut clay_top = 0.0_f64;
    let mut sand_top = 0.0_f64;
    let mut weight_top = 0.0_f64;
    let mut z_top = 0.0_f64;

    let mut layers: [SoilLayerForcing; SOIL_LAYERS] = [SoilLayerForcing {
        dz_m: 0.05,
        temp_k: 288.15,
        wliq_kg_m2: 10.0,
        wice_kg_m2: 0.0,
        theta_sat: 0.45,
        bsw: 5.0,
        psi_s_cm: 30.0,
        bulk_density_kg_m3: 1300.0,
        clay_pct: 25.0,
        sand_pct: 35.0,
        om_density_kg_m3: 20.0,
        co2_resp_mol_m3_s: 2.0e-6,
        f_nit_g_m3_s: 0.0,
    }; SOIL_LAYERS];

    for (j, slot) in layers.iter_mut().enumerate() {
        let dz_m = valid_positive(geom.layer_thickness_m.get(j).copied(), 0.1);
        let t_k = valid_positive(temp_k.get(j).copied(), 288.15);
        let wliq = wliq_kg_m2
            .get(j)
            .copied()
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or(0.0);
        let wice = wice_kg_m2
            .get(j)
            .copied()
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or(0.0);
        let theta_sat = valid_positive(geom.porosity.get(j).copied(), 0.45).clamp(0.1, 0.9);
        let bsw = valid_positive(geom.clapp_hornberger_b.get(j).copied(), 5.0).clamp(1.0, 20.0);
        let psi_s_cm = geom
            .suction_mm
            .get(j)
            .copied()
            .filter(|v| v.is_finite() && *v > -1.0e20 && *v != 0.0)
            .map(|mm| (mm.abs() * 0.1).clamp(1.0, 1000.0))
            .unwrap_or(30.0);

        let bd_sidecar = template
            .sidecar_statics
            .bulk_density
            .as_ref()
            .and_then(|v| v.get(j).copied())
            .filter(|v| v.is_finite() && *v > 0.0 && *v > -1.0e20);
        let bd_soil = soil_field(SoilField::BulkDensity, j)
            .filter(|v| v.is_finite() && *v > 0.0 && *v > -1.0e20);
        let bulk_density_kg_m3 = bd_soil
            .or(bd_sidecar)
            .unwrap_or(1300.0)
            .clamp(400.0, 2200.0);

        let om_sidecar = template
            .sidecar_statics
            .organic_matter_density
            .as_ref()
            .and_then(|v| v.get(j).copied())
            .filter(|v| v.is_finite() && *v >= 0.0 && *v > -1.0e20);
        let om_soil = soil_field(SoilField::OmDensity, j)
            .filter(|v| v.is_finite() && *v >= 0.0 && *v > -1.0e20);
        let om_density_kg_m3 = om_soil.or(om_sidecar).unwrap_or(15.0).clamp(0.0, 500.0);

        let clay_pct = to_pct(soil_field(SoilField::WfClay, j), 25.0);
        let sand_pct = to_pct(soil_field(SoilField::WfSand, j), 35.0);

        let z_mid = z_top + 0.5 * dz_m;
        let z_bot = z_top + dz_m;
        let overlap30 = (z_bot.min(0.30) - z_top).max(0.0);
        if overlap30 > 0.0 {
            clay_top += clay_pct * overlap30;
            sand_top += sand_pct * overlap30;
            weight_top += overlap30;
        }
        z_top = z_bot;

        let co2_resp_mol_m3_s = bgc
            .and_then(|b| b.patch_flux.phr_vr.get(j).copied())
            .filter(|v| v.is_finite() && *v > 0.0)
            .map(|gc_m3_s| gc_m3_s / 12.011)
            .unwrap_or_else(|| {
                // Mild Q10 background respiration when running without BGC so soil pCO2 remains realistic.
                2.0e-6 * 2.0_f64.powf((t_k - 293.15) / 10.0) * (-z_mid / 0.35).exp()
            });

        let f_nit_g_m3_s = bgc
            .and_then(|b| b.patch_flux.f_nit_vr.get(j).copied())
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(0.0);

        *slot = SoilLayerForcing {
            dz_m,
            temp_k: t_k,
            wliq_kg_m2: wliq,
            wice_kg_m2: wice,
            theta_sat,
            bsw,
            psi_s_cm,
            bulk_density_kg_m3,
            clay_pct,
            sand_pct,
            om_density_kg_m3,
            co2_resp_mol_m3_s,
            f_nit_g_m3_s,
        };
    }

    let texture_class = if weight_top > 0.0 {
        SoilTextureClass::from_sand_clay_pct(sand_top / weight_top, clay_top / weight_top)
    } else {
        runtime.config.soil.default_texture
    };

    let npp_gc_m2_yr = bgc
        .and_then(|b| {
            let (sum, count) = b
                .pft
                .annsum_npp_p
                .iter()
                .copied()
                .filter(|v| v.is_finite() && *v > 0.0 && *v > -1.0e20)
                .fold((0.0_f64, 0usize), |(s, c), v| (s + v, c + 1));
            if count > 0 {
                Some(sum / count as f64)
            } else {
                None
            }
        })
        .unwrap_or(600.0);

    let is_woody = matches!(template.land_class, 1..=5);

    SoilColumnForcing {
        dt_s,
        atm_pco2_atm: atm_pco2_atm.max(1.0e-5),
        npp_gc_m2_yr,
        is_woody,
        rock_apply_kg_m2,
        texture_class,
        layers,
    }
}

/// Cold-start patch ERW state and optionally seed initial conservative aqueous pools into
/// `PatchMaterialState` for the six `CDR_*` solutes.
pub fn init_patch_cdr_and_seed_material(
    runtime: &CdrRuntime,
    template: &StandardLctRestartTemplate,
    material_state: &mut PatchMaterialState,
    atm_pco2_atm: f64,
    seed_aqueous_pools: bool,
) -> Result<ErwPatchState> {
    let snow_state = template.snow_state();
    let forcing = build_soil_column_forcing(
        runtime,
        template,
        &snow_state.soil_temperature_k,
        &snow_state.soil_water.liquid_water_kg_m2,
        &snow_state.soil_water.ice_water_kg_m2,
        snow_state.bgc.as_deref(),
        template.physics.timestep_seconds,
        atm_pco2_atm,
        0.0,
    );
    let (spatial_ph, spatial_cec) = if let Some(reader) = &runtime.soil_chem {
        let dz_m: [f64; SOIL_LAYERS] = std::array::from_fn(|j| forcing.layers[j].dz_m);
        let bd_kg_m3: [f64; SOIL_LAYERS] =
            std::array::from_fn(|j| forcing.layers[j].bulk_density_kg_m3);
        reader.sample_patch(
            template.longitude_deg,
            template.latitude_deg,
            &dz_m,
            &bd_kg_m3,
        )?
    } else {
        (None, None)
    };
    let soil_ph_0 = spatial_ph.unwrap_or([runtime.config.soil.default_soil_ph; SOIL_LAYERS]);
    let pco2_0 = solve_soil_pco2_profile(
        &forcing.layers,
        forcing.atm_pco2_atm,
        Some(forcing.npp_gc_m2_yr),
    );
    let (erw_state, aqueous) = ErwPatchState::initialize_cold_start_with_cec(
        &runtime.config,
        runtime.minerals.len(),
        &soil_ph_0,
        &pco2_0,
        &forcing,
        spatial_cec.as_ref(),
    )?;

    if seed_aqueous_pools {
        for (j, aq_layer) in aqueous.iter().enumerate() {
            let slot = soisno_slot((j + 1) as i32);
            let arr = aq_layer.to_array();
            for (k, &itrc) in runtime.solute_indices.iter().enumerate() {
                if let Some(pool) = material_state.pools.get_mut(itrc) {
                    pool.wliq_soisno[slot] = arr[k].max(0.0);
                }
            }
        }
    }

    Ok(erw_state)
}

/// Advance 10-layer soil ERW chemistry on `state` after hydrology and BGC for one timestep,
/// exchanging aqueous tracer inventories directly with `state.material`.
pub fn step_patch_cdr(
    runtime: &CdrRuntime,
    template: &StandardLctRestartTemplate,
    state: &mut StandardLctSnowSoilState,
    idate: [i32; 3],
    dt_s: f64,
    atm_pco2_atm: f64,
) -> Result<ErwStepFluxes> {
    ensure!(
        template.patch_type == 0,
        "CDR ERW step called on non-soil patchtype {}",
        template.patch_type
    );
    let erw_state = state
        .cdr
        .as_deref_mut()
        .context("CDR patch state missing on soil patch")?;
    let track = state
        .material
        .as_deref_mut()
        .context("material track missing on CDR soil patch")?;

    let mut aqueous = [AqueousLayerPools::default(); SOIL_LAYERS];
    for (j, aq_layer) in aqueous.iter_mut().enumerate() {
        let slot = soisno_slot((j + 1) as i32);
        let mut arr = [0.0_f64; 6];
        for (k, &itrc) in runtime.solute_indices.iter().enumerate() {
            ensure!(
                itrc < track.state.pools.len(),
                "CDR solute index {itrc} ({}) out of material pool bounds {}",
                CDR_SOLUTE_NAMES[k],
                track.state.pools.len()
            );
            arr[k] = track.state.pools[itrc].wliq_soisno[slot].max(0.0);
        }
        *aq_layer = AqueousLayerPools::from_array(arr);
    }

    let pft_ref = state.energy.pft.as_deref();
    let rock_apply_kg_m2 = if runtime.patch_eligible_for_application(template, pft_ref, erw_state) {
        let base_rate_t_ha = match &runtime.app_map {
            Some(map) => map.sample_rate_t_ha(template.longitude_deg, template.latitude_deg),
            None => runtime.config.application.rate_t_ha,
        };
        let dose_kg_m2 = runtime.rock_application_kg_m2_with_rate(
            idate,
            dt_s,
            erw_state.applied_rock_cum_kg_m2,
            base_rate_t_ha,
        );
        // Schedule supplies its own rates, so weight the selected dose by cropped area.
        if runtime.config.application.cropland_only && pft_ref.is_some() {
            dose_kg_m2 * cropland_application_fraction(template, pft_ref)
        } else {
            dose_kg_m2
        }
    } else {
        0.0
    };

    let forcing = build_soil_column_forcing(
        runtime,
        template,
        &state.soil_temperature_k,
        &state.soil_water.liquid_water_kg_m2,
        &state.soil_water.ice_water_kg_m2,
        state.bgc.as_deref(),
        dt_s,
        atm_pco2_atm,
        rock_apply_kg_m2,
    );

    let fluxes = soil_step(
        erw_state,
        &mut aqueous,
        &runtime.config,
        &runtime.minerals,
        &runtime.psd_template,
        &forcing,
    )?;

    for (j, aq_layer) in aqueous.iter().enumerate() {
        let slot = soisno_slot((j + 1) as i32);
        let arr = aq_layer.to_array();
        for (k, &itrc) in runtime.solute_indices.iter().enumerate() {
            track.state.pools[itrc].wliq_soisno[slot] = arr[k].max(0.0);
        }
    }

    Ok(fluxes)
}

/// Snapshot layer porewater pH and aqueous `[Ca2+ + Mg2+]` `[mol L-1]` for BGC–CDR coupling.
pub fn extract_bgc_cdr_arrays(
    runtime: &CdrRuntime,
    erw_state: &ErwPatchState,
    material: Option<&colm_core::material::step::PatchMaterialTrack>,
    wliq_kg_m2: &[f64],
) -> ([f64; SOIL_LAYERS], [f64; SOIL_LAYERS]) {
    let mut soil_ph = [runtime.config.soil.default_soil_ph; SOIL_LAYERS];
    let mut divalent_mol_l = [0.0_f64; SOIL_LAYERS];
    let ca_idx = runtime.solute_indices[0];
    let mg_idx = runtime.solute_indices[1];
    for j in 0..SOIL_LAYERS {
        soil_ph[j] = erw_state
            .layers
            .get(j)
            .map(|l| l.soil_ph_pw)
            .unwrap_or(runtime.config.soil.default_soil_ph);
        let wliq = wliq_kg_m2.get(j).copied().unwrap_or(0.0);
        divalent_mol_l[j] = if wliq > 1.0e-6 {
            if let Some(track) = material {
                let slot = soisno_slot((j + 1) as i32);
                let ca = track
                    .state
                    .pools
                    .get(ca_idx)
                    .map(|p| p.wliq_soisno[slot].max(0.0))
                    .unwrap_or(0.0);
                let mg = track
                    .state
                    .pools
                    .get(mg_idx)
                    .map(|p| p.wliq_soisno[slot].max(0.0))
                    .unwrap_or(0.0);
                ((ca + mg) / wliq).clamp(0.0, 1.0)
            } else {
                erw_state.baseline_divalent_mol_l[j]
            }
        } else {
            erw_state.baseline_divalent_mol_l[j]
        };
    }
    (soil_ph, divalent_mol_l)
}

#[cfg(test)]
#[path = "cdr_tests.rs"]
mod cdr_tests;
