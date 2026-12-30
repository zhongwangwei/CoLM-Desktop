//! Pure-Rust CDR/ERW configuration structs, validation, and 19-mineral database.
//!
//! No `serde`/`toml` dependency lives here so `colm-core` stays a pure physical
//! kernel; `colm-runtime` deserializes `cdr.toml` into these validated types.

use anyhow::{bail, ensure, Result};

/// Maximum number of minerals allowed in a single feedstock mixture.
pub const MAX_ERW_MINERALS: usize = 16;

/// Default number of log-spaced particle size distribution (PSD) bins.
pub const DEFAULT_PSD_BINS: usize = 8;

/// Soil pH buffering & cation-exchange solver mode (`[erw.soil].buffer_mode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BufferMode {
    /// SCEPTER v1.0 variable-charge Appelo (1994) proton exchange + Al hydrolysis + open carbonate.
    CecAppelo,
    /// SMEW 3-texture constant-charge Gaines–Thomas exchange + open carbonate.
    CecGainesThomas,
    /// Legacy Beerling logistic curve + Ca saturation cap (for Energy Farm 1D comparison).
    BeerlingLogistic,
}

/// Moisture scaling mode for mineral dissolution (`[erw.soil].wetting_mode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WettingMode {
    /// Analytical Campbell/Clapp–Hornberger pore-scale wetting (SMEW `_wet_f_Anand` / Anand et al., 2026).
    PoreScaleAnand,
    /// Simple saturation power law `s^beta_theta`.
    PowerLaw,
}

/// Coarse USDA texture class used by SMEW Gaines–Thomas selectivity lookup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SoilTextureClass {
    Sand,
    Loam,
    Clay,
}

impl SoilTextureClass {
    /// Map CoLM sand/clay percentage (`0..100`) to SMEW's three Gaines–Thomas texture groups.
    pub fn from_sand_clay_pct(sand_pct: f64, clay_pct: f64) -> Self {
        if clay_pct >= 30.0 {
            Self::Clay
        } else if sand_pct >= 55.0 && clay_pct < 20.0 {
            Self::Sand
        } else {
            Self::Loam
        }
    }
}

/// Rock application schedule mode (`[erw.application].mode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplicationMode {
    Once,
    Annual,
    Schedule,
}

/// River background water chemistry mode (`[erw.river].background_mode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RiverBackgroundMode {
    PerturbationPlusBackground,
    FullSolute,
}

/// Thermodynamic saturation affinity law `Omega = IAP / K_eq(T)` for mineral dissolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AffinityLaw {
    Wollastonite,
    Olivine,
    Diopside,
    Anorthite,
    Albite,
    Kfeldspar,
    Quartz,
    Calcite,
    SilicaLimited,
    None,
}

/// Built-in or custom mineral thermodynamic & stoichiometric specification.
#[derive(Debug, Clone, PartialEq)]
pub struct MineralSpec {
    pub name: String,
    pub molar_mass_g_mol: f64,
    pub density_kg_m3: f64,
    pub stoich_ca: f64,
    pub stoich_mg: f64,
    /// Sum of monovalent base cations (`Na + K`), `mol_c / mol`.
    pub stoich_nak: f64,
    pub stoich_al: f64,
    pub stoich_si: f64,
    /// Non-zero only for carbonate minerals (e.g., `Calcite = 1.0`).
    pub stoich_c: f64,
    /// Reserved phosphorus stoichiometry (e.g., `Apatite = 3.0`).
    pub stoich_p: f64,
    pub log10_k_acid: f64,
    pub ea_acid_kj_mol: f64,
    pub n_acid: f64,
    pub log10_k_neut: f64,
    pub ea_neut_kj_mol: f64,
    pub log10_k_base: Option<f64>,
    pub ea_base_kj_mol: f64,
    /// Reaction order wrt `a_H+` for base mechanism (must be `<= 0`).
    pub n_base: f64,
    /// Optional `pCO2` carbonate dissolution mechanism (Palandri & Kharaka 2004).
    pub log10_k_co2: Option<f64>,
    pub ea_co2_kj_mol: f64,
    pub n_co2: f64,
    pub log10_keq_298: f64,
    pub delta_h_eq_kj_mol: f64,
    pub affinity_law: AffinityLaw,
}

impl MineralSpec {
    /// Validate physical signs and kinetic exponents (`n_base <= 0` when base path is active).
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.molar_mass_g_mol > 0.0 && self.molar_mass_g_mol.is_finite(),
            "mineral '{}' must have positive finite molar mass",
            self.name
        );
        ensure!(
            self.density_kg_m3 > 0.0 && self.density_kg_m3.is_finite(),
            "mineral '{}' must have positive finite density",
            self.name
        );
        if self.log10_k_base.is_some() {
            ensure!(
                self.n_base <= 0.0 && self.n_base.is_finite(),
                "mineral '{}' has positive n_base={} on a_H+; base path requires n_base <= 0",
                self.name,
                self.n_base
            );
        }
        Ok(())
    }
}

/// Complete validated 19-mineral database (15 US basalt minerals + Calcite + 3 Blue Ridge minerals).
///
/// Plagioclase `n_base` signs are corrected to `-0.572` (fixing the `+0.572` sign typo in
/// Beerling `mineral_parameters4_USA.csv` L12-16) and `Calcite` uses Palandri & Kharaka (2004) /
/// SCEPTER parameters rather than the `-10.0` placeholder.
pub fn builtin_minerals() -> Vec<MineralSpec> {
    vec![
        MineralSpec {
            name: "Wollastonite".to_string(),
            molar_mass_g_mol: 116.160,
            density_kg_m3: 2850.0,
            stoich_ca: 1.0,
            stoich_mg: 0.0,
            stoich_nak: 0.0,
            stoich_al: 0.0,
            stoich_si: 1.0,
            stoich_c: 0.0,
            stoich_p: 0.0,
            log10_k_acid: -5.37,
            ea_acid_kj_mol: 54.7,
            n_acid: 0.400,
            log10_k_neut: -8.88,
            ea_neut_kj_mol: 54.7,
            log10_k_base: None,
            ea_base_kj_mol: 0.0,
            n_base: 0.0,
            log10_k_co2: None,
            ea_co2_kj_mol: 0.0,
            n_co2: 0.0,
            log10_keq_298: 6.82,
            delta_h_eq_kj_mol: -43.3,
            affinity_law: AffinityLaw::Wollastonite,
        },
        MineralSpec {
            name: "Olivine".to_string(),
            molar_mass_g_mol: 153.307,
            density_kg_m3: 3820.0,
            stoich_ca: 0.0,
            stoich_mg: 1.6,
            stoich_nak: 0.0,
            stoich_al: 0.0,
            stoich_si: 1.0,
            stoich_c: 0.0,
            stoich_p: 0.0,
            log10_k_acid: -6.85,
            ea_acid_kj_mol: 67.2,
            n_acid: 0.470,
            log10_k_neut: -10.64,
            ea_neut_kj_mol: 79.0,
            log10_k_base: None,
            ea_base_kj_mol: 0.0,
            n_base: 0.0,
            log10_k_co2: None,
            ea_co2_kj_mol: 0.0,
            n_co2: 0.0,
            log10_keq_298: 7.11,
            delta_h_eq_kj_mol: -52.1,
            affinity_law: AffinityLaw::Olivine,
        },
        MineralSpec {
            name: "Diopside".to_string(),
            molar_mass_g_mol: 216.550,
            density_kg_m3: 3200.0,
            stoich_ca: 1.0,
            stoich_mg: 1.0,
            stoich_nak: 0.0,
            stoich_al: 0.0,
            stoich_si: 2.0,
            stoich_c: 0.0,
            stoich_p: 0.0,
            log10_k_acid: -6.36,
            ea_acid_kj_mol: 96.1,
            n_acid: 0.710,
            log10_k_neut: -11.11,
            ea_neut_kj_mol: 40.6,
            log10_k_base: None,
            ea_base_kj_mol: 0.0,
            n_base: 0.0,
            log10_k_co2: None,
            ea_co2_kj_mol: 0.0,
            n_co2: 0.0,
            log10_keq_298: 5.30,
            delta_h_eq_kj_mol: -33.7,
            affinity_law: AffinityLaw::Diopside,
        },
        MineralSpec {
            name: "Enstatite".to_string(),
            molar_mass_g_mol: 100.387,
            density_kg_m3: 3350.0,
            stoich_ca: 0.0,
            stoich_mg: 1.0,
            stoich_nak: 0.0,
            stoich_al: 0.0,
            stoich_si: 1.0,
            stoich_c: 0.0,
            stoich_p: 0.0,
            log10_k_acid: -9.02,
            ea_acid_kj_mol: 80.0,
            n_acid: 0.600,
            log10_k_neut: -12.72,
            ea_neut_kj_mol: 80.0,
            log10_k_base: None,
            ea_base_kj_mol: 0.0,
            n_base: 0.0,
            log10_k_co2: None,
            ea_co2_kj_mol: 0.0,
            n_co2: 0.0,
            log10_keq_298: -2.71,
            delta_h_eq_kj_mol: 13.97,
            affinity_law: AffinityLaw::None,
        },
        MineralSpec {
            name: "Anorthite".to_string(),
            molar_mass_g_mol: 277.394,
            density_kg_m3: 2760.0,
            stoich_ca: 0.95,
            stoich_mg: 0.0,
            stoich_nak: 0.05,
            stoich_al: 1.95,
            stoich_si: 2.05,
            stoich_c: 0.0,
            stoich_p: 0.0,
            log10_k_acid: -3.50,
            ea_acid_kj_mol: 16.6,
            n_acid: 1.411,
            log10_k_neut: -9.12,
            ea_neut_kj_mol: 17.8,
            log10_k_base: Some(-15.60),
            ea_base_kj_mol: 71.0,
            n_base: -0.572,
            log10_k_co2: None,
            ea_co2_kj_mol: 0.0,
            n_co2: 0.0,
            log10_keq_298: 9.83,
            delta_h_eq_kj_mol: -36.6,
            affinity_law: AffinityLaw::Anorthite,
        },
        MineralSpec {
            name: "Bytownite".to_string(),
            molar_mass_g_mol: 275.004,
            density_kg_m3: 2740.0,
            stoich_ca: 0.8,
            stoich_mg: 0.0,
            stoich_nak: 0.2,
            stoich_al: 1.8,
            stoich_si: 2.2,
            stoich_c: 0.0,
            stoich_p: 0.0,
            log10_k_acid: -5.85,
            ea_acid_kj_mol: 29.3,
            n_acid: 1.018,
            log10_k_neut: -9.82,
            ea_neut_kj_mol: 31.5,
            log10_k_base: Some(-15.60),
            ea_base_kj_mol: 71.0,
            n_base: -0.572,
            log10_k_co2: None,
            ea_co2_kj_mol: 0.0,
            n_co2: 0.0,
            log10_keq_298: -2.71,
            delta_h_eq_kj_mol: 13.97,
            affinity_law: AffinityLaw::None,
        },
        MineralSpec {
            name: "Labradorite".to_string(),
            molar_mass_g_mol: 271.816,
            density_kg_m3: 2710.0,
            stoich_ca: 0.6,
            stoich_mg: 0.0,
            stoich_nak: 0.4,
            stoich_al: 1.6,
            stoich_si: 2.4,
            stoich_c: 0.0,
            stoich_p: 0.0,
            log10_k_acid: -7.87,
            ea_acid_kj_mol: 42.1,
            n_acid: 0.626,
            log10_k_neut: -10.91,
            ea_neut_kj_mol: 45.2,
            log10_k_base: Some(-15.60),
            ea_base_kj_mol: 71.0,
            n_base: -0.572,
            log10_k_co2: None,
            ea_co2_kj_mol: 0.0,
            n_co2: 0.0,
            log10_keq_298: -2.71,
            delta_h_eq_kj_mol: 13.97,
            affinity_law: AffinityLaw::None,
        },
        MineralSpec {
            name: "Andesine".to_string(),
            molar_mass_g_mol: 268.628,
            density_kg_m3: 2690.0,
            stoich_ca: 0.4,
            stoich_mg: 0.0,
            stoich_nak: 0.6,
            stoich_al: 1.4,
            stoich_si: 2.6,
            stoich_c: 0.0,
            stoich_p: 0.0,
            log10_k_acid: -8.88,
            ea_acid_kj_mol: 53.5,
            n_acid: 0.541,
            log10_k_neut: -11.47,
            ea_neut_kj_mol: 57.4,
            log10_k_base: Some(-15.60),
            ea_base_kj_mol: 71.0,
            n_base: -0.572,
            log10_k_co2: None,
            ea_co2_kj_mol: 0.0,
            n_co2: 0.0,
            log10_keq_298: -2.71,
            delta_h_eq_kj_mol: 13.97,
            affinity_law: AffinityLaw::None,
        },
        MineralSpec {
            name: "Oligoclase".to_string(),
            molar_mass_g_mol: 265.440,
            density_kg_m3: 2650.0,
            stoich_ca: 0.2,
            stoich_mg: 0.0,
            stoich_nak: 0.8,
            stoich_al: 1.2,
            stoich_si: 2.8,
            stoich_c: 0.0,
            stoich_p: 0.0,
            log10_k_acid: -9.67,
            ea_acid_kj_mol: 65.0,
            n_acid: 0.457,
            log10_k_neut: -11.84,
            ea_neut_kj_mol: 69.8,
            log10_k_base: Some(-15.60),
            ea_base_kj_mol: 71.0,
            n_base: -0.572,
            log10_k_co2: None,
            ea_co2_kj_mol: 0.0,
            n_co2: 0.0,
            log10_keq_298: -2.71,
            delta_h_eq_kj_mol: 13.97,
            affinity_law: AffinityLaw::None,
        },
        MineralSpec {
            name: "Albite".to_string(),
            molar_mass_g_mol: 262.223,
            density_kg_m3: 2620.0,
            stoich_ca: 0.0,
            stoich_mg: 0.0,
            stoich_nak: 1.0,
            stoich_al: 1.0,
            stoich_si: 3.0,
            stoich_c: 0.0,
            stoich_p: 0.0,
            log10_k_acid: -10.16,
            ea_acid_kj_mol: 65.0,
            n_acid: 0.457,
            log10_k_neut: -12.56,
            ea_neut_kj_mol: 69.8,
            log10_k_base: Some(-15.60),
            ea_base_kj_mol: 71.0,
            n_base: -0.572,
            log10_k_co2: None,
            ea_co2_kj_mol: 0.0,
            n_co2: 0.0,
            // USGS PHREEQC llnl.dat, Albite + 4 H+ (free Al3+, SiO2(aq)).
            log10_keq_298: 2.7645,
            delta_h_eq_kj_mol: -51.8523,
            affinity_law: AffinityLaw::Albite,
        },
        MineralSpec {
            name: "Kfeldspar".to_string(),
            molar_mass_g_mol: 278.331,
            density_kg_m3: 2560.0,
            stoich_ca: 0.0,
            stoich_mg: 0.0,
            stoich_nak: 1.0,
            stoich_al: 1.0,
            stoich_si: 3.0,
            stoich_c: 0.0,
            stoich_p: 0.0,
            log10_k_acid: -10.06,
            ea_acid_kj_mol: 51.7,
            n_acid: 0.500,
            log10_k_neut: -12.41,
            ea_neut_kj_mol: 38.0,
            log10_k_base: Some(-21.20),
            ea_base_kj_mol: 94.1,
            n_base: -0.820,
            log10_k_co2: None,
            ea_co2_kj_mol: 0.0,
            n_co2: 0.0,
            log10_keq_298: -0.022,
            delta_h_eq_kj_mol: -49.93,
            affinity_law: AffinityLaw::Kfeldspar,
        },
        MineralSpec {
            name: "Quartz".to_string(),
            molar_mass_g_mol: 60.083,
            density_kg_m3: 2650.0,
            stoich_ca: 0.0,
            stoich_mg: 0.0,
            stoich_nak: 0.0,
            stoich_al: 0.0,
            stoich_si: 1.0,
            stoich_c: 0.0,
            stoich_p: 0.0,
            log10_k_acid: -11.36,
            ea_acid_kj_mol: 87.7,
            n_acid: 0.309,
            log10_k_neut: -13.34,
            ea_neut_kj_mol: 90.1,
            log10_k_base: Some(-16.29),
            ea_base_kj_mol: 87.7,
            n_base: -0.500,
            log10_k_co2: None,
            ea_co2_kj_mol: 0.0,
            n_co2: 0.0,
            log10_keq_298: -3.98,
            delta_h_eq_kj_mol: 25.06,
            affinity_law: AffinityLaw::Quartz,
        },
        MineralSpec {
            name: "Apatite".to_string(),
            molar_mass_g_mol: 502.311,
            density_kg_m3: 3175.0,
            stoich_ca: 5.0,
            stoich_mg: 0.0,
            stoich_nak: 0.0,
            stoich_al: 0.0,
            stoich_si: 0.0,
            stoich_c: 0.0,
            stoich_p: 3.0,
            log10_k_acid: -4.29,
            ea_acid_kj_mol: 250.0,
            n_acid: 0.171,
            log10_k_neut: -6.00,
            ea_neut_kj_mol: 250.0,
            log10_k_base: None,
            ea_base_kj_mol: 0.0,
            n_base: 0.0,
            log10_k_co2: None,
            ea_co2_kj_mol: 0.0,
            n_co2: 0.0,
            log10_keq_298: 0.0,
            delta_h_eq_kj_mol: 0.0,
            affinity_law: AffinityLaw::None,
        },
        MineralSpec {
            name: "Ilmenite".to_string(),
            molar_mass_g_mol: 151.709,
            density_kg_m3: 4700.0,
            stoich_ca: 0.0,
            stoich_mg: 0.0,
            stoich_nak: 0.0,
            stoich_al: 0.0,
            stoich_si: 0.0,
            stoich_c: 0.0,
            stoich_p: 0.0,
            log10_k_acid: -8.35,
            ea_acid_kj_mol: 37.9,
            n_acid: 0.421,
            log10_k_neut: -11.16,
            ea_neut_kj_mol: 37.9,
            log10_k_base: None,
            ea_base_kj_mol: 0.0,
            n_base: 0.0,
            log10_k_co2: None,
            ea_co2_kj_mol: 0.0,
            n_co2: 0.0,
            log10_keq_298: 0.0,
            delta_h_eq_kj_mol: 0.0,
            affinity_law: AffinityLaw::None,
        },
        MineralSpec {
            name: "Magnetite".to_string(),
            molar_mass_g_mol: 231.531,
            density_kg_m3: 5180.0,
            stoich_ca: 0.0,
            stoich_mg: 0.0,
            stoich_nak: 0.0,
            stoich_al: 0.0,
            stoich_si: 0.0,
            stoich_c: 0.0,
            stoich_p: 0.0,
            log10_k_acid: -8.59,
            ea_acid_kj_mol: 18.6,
            n_acid: 0.279,
            log10_k_neut: -10.78,
            ea_neut_kj_mol: 18.6,
            log10_k_base: None,
            ea_base_kj_mol: 0.0,
            n_base: 0.0,
            log10_k_co2: None,
            ea_co2_kj_mol: 0.0,
            n_co2: 0.0,
            log10_keq_298: 0.0,
            delta_h_eq_kj_mol: 0.0,
            affinity_law: AffinityLaw::None,
        },
        MineralSpec {
            name: "Calcite".to_string(),
            molar_mass_g_mol: 100.086,
            density_kg_m3: 2710.0,
            stoich_ca: 1.0,
            stoich_mg: 0.0,
            stoich_nak: 0.0,
            stoich_al: 0.0,
            stoich_si: 0.0,
            stoich_c: 1.0,
            stoich_p: 0.0,
            log10_k_acid: -0.30,
            ea_acid_kj_mol: 14.4,
            n_acid: 1.0,
            log10_k_neut: -5.81,
            ea_neut_kj_mol: 23.5,
            log10_k_base: None,
            ea_base_kj_mol: 0.0,
            n_base: 0.0,
            log10_k_co2: Some(-3.48),
            ea_co2_kj_mol: 35.4,
            n_co2: 1.0,
            log10_keq_298: -8.48,
            delta_h_eq_kj_mol: -8.03,
            affinity_law: AffinityLaw::Calcite,
        },
        // Blue Ridge Energy Farm minerals (`mineral_parameters_Blue_Ridge_2_CaCO3.csv`)
        MineralSpec {
            name: "Clinochlore".to_string(),
            molar_mass_g_mol: 614.08,
            density_kg_m3: 2650.0,
            stoich_ca: 0.0,
            stoich_mg: 3.15,
            stoich_nak: 0.0,
            stoich_al: 2.0,
            stoich_si: 3.0,
            stoich_c: 0.0,
            stoich_p: 0.0,
            log10_k_acid: -11.11,
            ea_acid_kj_mol: 88.0,
            n_acid: 0.5,
            log10_k_neut: -12.52,
            ea_neut_kj_mol: 88.0,
            log10_k_base: None,
            ea_base_kj_mol: 0.0,
            n_base: 0.0,
            log10_k_co2: None,
            ea_co2_kj_mol: 0.0,
            n_co2: 0.0,
            log10_keq_298: -2.71,
            delta_h_eq_kj_mol: 13.97,
            affinity_law: AffinityLaw::None,
        },
        MineralSpec {
            name: "Epidote".to_string(),
            molar_mass_g_mol: 458.85,
            density_kg_m3: 3450.0,
            stoich_ca: 2.0,
            stoich_mg: 0.0,
            stoich_nak: 0.0,
            stoich_al: 2.84,
            stoich_si: 3.0,
            stoich_c: 0.0,
            stoich_p: 0.0,
            log10_k_acid: -10.60,
            ea_acid_kj_mol: 71.1,
            n_acid: 0.34,
            log10_k_neut: -11.99,
            ea_neut_kj_mol: 70.7,
            log10_k_base: Some(-17.33),
            ea_base_kj_mol: 79.1,
            n_base: -0.22,
            log10_k_co2: None,
            ea_co2_kj_mol: 0.0,
            n_co2: 0.0,
            log10_keq_298: -2.71,
            delta_h_eq_kj_mol: 13.97,
            affinity_law: AffinityLaw::None,
        },
        MineralSpec {
            name: "Tremolite".to_string(),
            molar_mass_g_mol: 851.81,
            density_kg_m3: 3010.0,
            stoich_ca: 2.0,
            stoich_mg: 3.75,
            stoich_nak: 0.0,
            stoich_al: 0.0,
            stoich_si: 8.0,
            stoich_c: 0.0,
            stoich_p: 0.0,
            log10_k_acid: -8.40,
            ea_acid_kj_mol: 18.9,
            n_acid: 0.70,
            log10_k_neut: -10.60,
            ea_neut_kj_mol: 94.4,
            log10_k_base: None,
            ea_base_kj_mol: 0.0,
            n_base: 0.0,
            log10_k_co2: None,
            ea_co2_kj_mol: 0.0,
            n_co2: 0.0,
            log10_keq_298: -2.71,
            delta_h_eq_kj_mol: 13.97,
            affinity_law: AffinityLaw::None,
        },
    ]
}

/// Look up a built-in mineral case-insensitively.
pub fn find_mineral(name: &str) -> Option<MineralSpec> {
    builtin_minerals()
        .into_iter()
        .find(|m| m.name.eq_ignore_ascii_case(name.trim()))
}

/// Resolve a named basalt feedstock preset into normalized `(MineralSpec, mass_fraction)` pairs.
pub fn resolve_basalt_preset(name: &str) -> Result<Vec<(MineralSpec, f64)>> {
    let raw: &[(&str, f64)] = match name.trim() {
        "Blue_Ridge_2_CaCO3" => &[
            ("Albite", 18.0),
            ("Clinochlore", 34.0),
            ("Epidote", 23.0),
            ("Tremolite", 12.0),
            ("Quartz", 8.3238),
            ("Calcite", 2.5),
        ],
        "Blue_Ridge_2" => &[
            ("Albite", 20.0879),
            ("Clinochlore", 30.5596),
            ("Epidote", 26.2995),
            ("Tremolite", 14.7293),
            ("Quartz", 8.3238),
        ],
        "Minnesota_1" => &[
            ("Quartz", 0.67910551),
            ("Diopside", 6.349351139),
            ("Enstatite", 13.51026476),
            ("Kfeldspar", 2.887052785),
            ("Ilmenite", 2.806221591),
            ("Olivine", 8.479226321),
            ("Magnetite", 7.880023513),
            ("Apatite", 0.383455114),
            ("Bytownite", 57.02529927),
        ],
        "New_Jersey_1" => &[
            ("Quartz", 3.968976113),
            ("Diopside", 19.82982838),
            ("Enstatite", 19.54456376),
            ("Kfeldspar", 3.491361437),
            ("Ilmenite", 1.985781676),
            ("Olivine", 0.476318908),
            ("Magnetite", 4.703166221),
            ("Apatite", 0.308056324),
            ("Bytownite", 45.69194718),
        ],
        "Oregon_1" => &[
            ("Quartz", 1.408533046),
            ("Diopside", 14.85127819),
            ("Enstatite", 13.85656333),
            ("Kfeldspar", 3.256656024),
            ("Ilmenite", 2.689118745),
            ("Olivine", 4.070859532),
            ("Magnetite", 5.761546391),
            ("Apatite", 0.568456957),
            ("Bytownite", 52.68059022),
            ("Anorthite", 0.856397565),
        ],
        "US_Basalt_Avg" => &[
            ("Labradorite", 0.40),
            ("Diopside", 0.20),
            ("Enstatite", 0.12),
            ("Olivine", 0.10),
            ("Kfeldspar", 0.05),
            ("Magnetite", 0.05),
            ("Ilmenite", 0.03),
            ("Quartz", 0.04),
            ("Apatite", 0.01),
        ],
        other => bail!("unknown ERW basalt preset '{other}'"),
    };

    normalize_mineral_fractions(raw)
}

fn normalize_mineral_fractions(raw: &[(&str, f64)]) -> Result<Vec<(MineralSpec, f64)>> {
    ensure!(!raw.is_empty(), "feedstock mineral list cannot be empty");
    ensure!(
        raw.len() <= MAX_ERW_MINERALS,
        "feedstock mineral count {} exceeds MAX_ERW_MINERALS={MAX_ERW_MINERALS}",
        raw.len()
    );
    let mut items = Vec::with_capacity(raw.len());
    let mut sum = 0.0;
    for &(name, weight) in raw {
        ensure!(
            weight > 0.0 && weight.is_finite(),
            "mineral '{name}' mass weight must be positive and finite, got {weight}"
        );
        let spec = find_mineral(name)
            .ok_or_else(|| anyhow::anyhow!("unknown built-in mineral '{name}'"))?;
        spec.validate()?;
        sum += weight;
        items.push((spec, weight));
    }
    for (_, frac) in &mut items {
        *frac /= sum;
    }
    Ok(items)
}

/// Build default log-spaced `(radius_m, mass_fraction)` bins from `p80_um` (`d80`).
///
/// Uses a log-normal density (`sigma_ln = 0.85`, median `d50 = d80 * exp(-0.84162123 * sigma_ln)`)
/// over log-diameter bins spanning `[0.02 * d80, 2.5 * d80]` clamped to `[1e-6, 1e-2]` m.
pub fn build_default_psd(p80_um: f64, n_bins: usize) -> Result<Vec<(f64, f64)>> {
    ensure!(
        p80_um > 0.0 && p80_um.is_finite(),
        "p80_um must be positive and finite, got {p80_um}"
    );
    ensure!(n_bins >= 1, "n_bins must be >= 1, got {n_bins}");

    let d80_m = p80_um * 1.0e-6;
    if n_bins == 1 {
        return Ok(vec![((0.5 * d80_m).clamp(0.5e-6, 5.0e-3), 1.0)]);
    }

    let sigma_ln = 0.85;
    let z80 = 0.841_621_23;
    let ln_d50 = (d80_m).ln() - z80 * sigma_ln;
    let d_min = (0.02 * d80_m).clamp(1.0e-6, 5.0e-3);
    let d_max = (2.5 * d80_m).clamp(d_min * 1.5, 1.0e-2);
    let ln_min = d_min.ln();
    let ln_max = d_max.ln();
    let d_ln = (ln_max - ln_min) / n_bins as f64;

    let mut bins = Vec::with_capacity(n_bins);
    let mut total_w = 0.0;
    for b in 0..n_bins {
        let ln_mid = ln_min + (b as f64 + 0.5) * d_ln;
        let z = (ln_mid - ln_d50) / sigma_ln;
        let w = (-0.5 * z * z).exp();
        let radius_m = 0.5 * ln_mid.exp();
        total_w += w;
        bins.push((radius_m, w));
    }
    for (_, frac) in &mut bins {
        *frac /= total_w;
    }
    Ok(bins)
}

/// Parse 2-column PSD CSV text (`diameter_um,mass_fraction` or `radius_m,mass_fraction`)
/// and normalize bin mass fractions to sum to `1.0`.
pub fn parse_psd_csv_str(text: &str, source_label: &str) -> Result<Vec<(f64, f64)>> {
    let mut is_radius_m = false;
    let mut saw_first_record = false;
    let mut bins = Vec::new();
    for (line_no, raw_line) in text.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = line.split(',').map(str::trim).collect();
        ensure!(
            cols.len() >= 2,
            "{}:{}: expected at least 2 CSV columns, got {}",
            source_label,
            line_no + 1,
            cols.len()
        );
        let parsed_first = cols[0].parse::<f64>();
        let parsed_frac = cols[1].parse::<f64>();
        if let (Ok(first), Ok(frac)) = (&parsed_first, &parsed_frac) {
            let (first, frac) = (*first, *frac);
            saw_first_record = true;
            ensure!(
                first.is_finite() && first > 0.0,
                "{}:{}: particle size must be positive finite, got {first}",
                source_label,
                line_no + 1
            );
            ensure!(
                frac.is_finite() && frac >= 0.0,
                "{}:{}: mass fraction must be non-negative finite, got {frac}",
                source_label,
                line_no + 1
            );
            let radius_m = if is_radius_m { first } else { 0.5e-6 * first };
            if frac > 0.0 {
                bins.push((radius_m, frac));
            }
        } else if !saw_first_record
            && parsed_first.is_err()
            && parsed_frac.is_err()
            && !cols[0].is_empty()
            && !cols[1].is_empty()
        {
            // Only the very first non-empty non-comment row may be a non-numeric CSV header.
            saw_first_record = true;
            let h0 = cols[0].to_ascii_lowercase();
            is_radius_m = h0.contains("radius");
        } else {
            bail!(
                "{}:{}: cannot parse numeric PSD row {raw_line:?}",
                source_label,
                line_no + 1
            );
        }
    }
    ensure!(
        !bins.is_empty(),
        "{}: PSD CSV contained no positive-weight bins",
        source_label
    );
    let total: f64 = bins.iter().map(|(_, w)| *w).sum();
    ensure!(
        total > 0.0,
        "{}: PSD CSV total mass fraction must be > 0",
        source_label
    );
    for (_, w) in &mut bins {
        *w /= total;
    }
    Ok(bins)
}

#[derive(Debug, Clone, PartialEq)]
pub struct ErwFeedstockConfig {
    pub preset: Option<String>,
    pub mineral_fractions: Vec<(String, f64)>,
    pub p80_um: f64,
    pub n_bins: usize,
    pub fractal_dim: f64,
    pub field_factor: f64,
}

impl Default for ErwFeedstockConfig {
    fn default() -> Self {
        Self {
            preset: Some("Blue_Ridge_2_CaCO3".to_string()),
            mineral_fractions: Vec::new(),
            p80_um: 100.0,
            n_bins: DEFAULT_PSD_BINS,
            fractal_dim: 0.33,
            field_factor: 0.33,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ErwApplicationConfig {
    pub mode: ApplicationMode,
    pub rate_t_ha: f64,
    pub tillage_depth_m: f64,
    pub apply_day_of_year: u16,
    /// Optional explicit schedule `(day_of_year, rate_t_ha)` pairs when `mode == Schedule`.
    pub schedule: Vec<(u16, f64)>,
    /// When `true`, restrict ERW rock application to cropland patches (IGBP 12/14 or USGS 2..=6).
    pub cropland_only: bool,
    /// Optional explicit allowlist of CoLM `patchclass` IDs eligible for ERW rock application.
    pub allowed_landtypes: Vec<i32>,
    /// Optional maximum cold-start topsoil porewater pH threshold above which ERW is skipped.
    pub max_initial_ph: Option<f64>,
}

impl Default for ErwApplicationConfig {
    fn default() -> Self {
        Self {
            mode: ApplicationMode::Annual,
            rate_t_ha: 40.0,
            tillage_depth_m: 0.15,
            apply_day_of_year: 120,
            schedule: Vec::new(),
            cropland_only: false,
            allowed_landtypes: Vec::new(),
            max_initial_ph: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ErwSoilConfig {
    pub buffer_mode: BufferMode,
    pub appelo_alpha: f64,
    pub default_soil_ph: f64,
    pub default_texture: SoilTextureClass,
    pub wetting_mode: WettingMode,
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
}

impl Default for ErwSoilConfig {
    fn default() -> Self {
        Self {
            buffer_mode: BufferMode::CecAppelo,
            appelo_alpha: 3.4,
            default_soil_ph: 6.0,
            default_texture: SoilTextureClass::Loam,
            wetting_mode: WettingMode::PoreScaleAnand,
            pore_mixing_alpha: 1.0,
            moisture_exponent: 1.0,
            enable_biotic_enhancement: false,
            enable_al_inhibition: false,
            enable_secondary_amsi: true,
            lab_ph_water_ratio: 1.0,
            lab_ph_cacl2_mol_l: 0.0,
            enable_crop_organic_acid: false,
            nitrification_acid_stoich: 1.0,
            calcite_fast_eq: false,
            al_cap_mol_l: 1.0e-3,
        }
    }
}

/// BGC–CDR coupling parameters (`[erw.bgc_coupling]` in `cdr.toml`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BgcCdrConfig {
    pub enable_n_ph_coupling: bool,
    pub enable_val_martin_gross_nmin: bool,
    pub no_frozen_nitrif_denitrif: bool,
    pub crop_ph_floor: bool,
    pub denit_ph_cropland_only: bool,
    pub enable_soc_ph_scaling: bool,
    pub soc_ph_50_lo: f64,
    pub soc_ph_50_hi: f64,
    pub soc_ph_slope: f64,
    pub soc_ph_bounds: (f64, f64),
    pub enable_soc_ca_stabilization: bool,
    pub soc_ca_alpha_stab: f64,
    pub soc_ca_half_sat_mol_l: f64,
    pub p_fert_gain_max: f64,
}

impl Default for BgcCdrConfig {
    fn default() -> Self {
        Self {
            enable_n_ph_coupling: true,
            enable_val_martin_gross_nmin: true,
            no_frozen_nitrif_denitrif: true,
            crop_ph_floor: true,
            denit_ph_cropland_only: true,
            enable_soc_ph_scaling: true,
            soc_ph_50_lo: 4.8,
            soc_ph_50_hi: 8.5,
            soc_ph_slope: 1.5,
            soc_ph_bounds: (0.5, 1.5),
            enable_soc_ca_stabilization: true,
            soc_ca_alpha_stab: 0.15,
            soc_ca_half_sat_mol_l: 2.0e-3,
            p_fert_gain_max: 0.0,
        }
    }
}

/// Grid river-lake ERW configuration (`[erw.river]` in `cdr.toml`).
#[derive(Debug, Clone, PartialEq)]
pub struct RiverCdrConfig {
    pub enabled: bool,
    pub background_mode: RiverBackgroundMode,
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
}

impl Default for RiverCdrConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            background_mode: RiverBackgroundMode::FullSolute,
            default_bg_alk_mol_l: 1.2e-3,
            default_bg_dic_mol_l: 1.3e-3,
            default_bg_ca_mol_l: 4.5e-4,
            default_bg_mg_mol_l: 1.5e-4,
            enable_degassing: true,
            allow_river_ingassing: false,
            enable_calcite_precip: true,
            omega_crit: 5.0,
            k_calcite_mol_m2_s: 1.0e-7,
            n_calcite: 1.7,
            ocean_salinity_psu: 35.0,
            ocean_temp_c: 17.0,
        }
    }
}

/// Top-level CDR/ERW configuration.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CdrConfig {
    pub enabled: bool,
    pub feedstock: ErwFeedstockConfig,
    pub application: ErwApplicationConfig,
    pub soil: ErwSoilConfig,
    pub bgc_coupling: BgcCdrConfig,
    pub river: RiverCdrConfig,
}

impl CdrConfig {
    /// Resolve feedstock mineralogy to validated, normalized `(MineralSpec, fraction)` pairs.
    pub fn resolve_minerals(&self) -> Result<Vec<(MineralSpec, f64)>> {
        let has_preset = self
            .feedstock
            .preset
            .as_deref()
            .is_some_and(|p| !p.trim().is_empty());
        let has_custom = self
            .feedstock
            .mineral_fractions
            .iter()
            .any(|(_, f)| *f > 0.0);
        ensure!(
            !(has_preset && has_custom),
            "erw.feedstock.preset and erw.feedstock.mineral_fractions are mutually exclusive; specify only one"
        );
        if !self.feedstock.mineral_fractions.is_empty() {
            let borrowed: Vec<(&str, f64)> = self
                .feedstock
                .mineral_fractions
                .iter()
                .map(|(n, f)| (n.as_str(), *f))
                .collect();
            return normalize_mineral_fractions(&borrowed);
        }
        if let Some(preset) = &self.feedstock.preset {
            return resolve_basalt_preset(preset);
        }
        bail!("either feedstock.preset or feedstock.mineral_fractions must be provided");
    }

    /// Validate all numerical parameters and cross-field constraints.
    pub fn validate(&self) -> Result<()> {
        let _ = self.resolve_minerals()?;
        let bgc = &self.bgc_coupling;
        let river = &self.river;
        for (name, value) in [
            ("al_cap_mol_l", self.soil.al_cap_mol_l),
            ("p_fert_gain_max", bgc.p_fert_gain_max),
            ("river.default_bg_alk_mol_l", river.default_bg_alk_mol_l),
            ("river.default_bg_dic_mol_l", river.default_bg_dic_mol_l),
            ("river.default_bg_ca_mol_l", river.default_bg_ca_mol_l),
            ("river.default_bg_mg_mol_l", river.default_bg_mg_mol_l),
            ("river.k_calcite_mol_m2_s", river.k_calcite_mol_m2_s),
            ("river.ocean_salinity_psu", river.ocean_salinity_psu),
        ] {
            ensure!(
                value.is_finite() && value >= 0.0,
                "{name} must be finite and nonnegative"
            );
        }
        for (name, value) in [
            ("soc_ph_slope", bgc.soc_ph_slope),
            ("soc_ca_half_sat_mol_l", bgc.soc_ca_half_sat_mol_l),
            ("river.n_calcite", river.n_calcite),
        ] {
            ensure!(
                value.is_finite() && value > 0.0,
                "{name} must be finite and positive"
            );
        }
        ensure!(
            (0.0..=14.0).contains(&bgc.soc_ph_50_lo)
                && (bgc.soc_ph_50_lo..=14.0).contains(&bgc.soc_ph_50_hi)
                && bgc.soc_ph_bounds.1.is_finite(),
            "invalid SOC pH limits"
        );
        ensure!(
            river.ocean_temp_c.is_finite(),
            "river.ocean_temp_c must be finite"
        );
        ensure!(
            !self.soil.enable_crop_organic_acid,
            "erw.soil.enable_crop_organic_acid is not yet implemented in the soil reaction kernel; set it to false"
        );
        let _ = build_default_psd(self.feedstock.p80_um, self.feedstock.n_bins)?;
        ensure!(
            self.feedstock.fractal_dim >= 0.0 && self.feedstock.fractal_dim < 1.0,
            "fractal_dim must be in [0, 1), got {}",
            self.feedstock.fractal_dim
        );
        ensure!(
            self.feedstock.field_factor >= 0.0 && self.feedstock.field_factor <= 10.0,
            "field_factor must be in [0, 10], got {}",
            self.feedstock.field_factor
        );
        ensure!(
            self.application.rate_t_ha >= 0.0 && self.application.rate_t_ha.is_finite(),
            "rate_t_ha must be >= 0, got {}",
            self.application.rate_t_ha
        );
        if self.application.mode == ApplicationMode::Schedule {
            ensure!(
                !self.application.schedule.is_empty(),
                "application.mode='schedule' requires at least one (day_of_year, rate_t_ha) entry"
            );
        }
        for &(doy, rate) in &self.application.schedule {
            ensure!(
                (1..=366).contains(&doy),
                "application.schedule day_of_year must be in 1..=366, got {doy}"
            );
            ensure!(
                rate.is_finite() && rate >= 0.0,
                "application.schedule rate_t_ha must be finite >= 0, got {rate}"
            );
        }
        ensure!(
            self.application.tillage_depth_m > 0.0 && self.application.tillage_depth_m <= 2.0,
            "tillage_depth_m must be in (0, 2.0], got {}",
            self.application.tillage_depth_m
        );
        if let Some(max_ph) = self.application.max_initial_ph {
            ensure!(
                (2.5..=10.5).contains(&max_ph),
                "application.max_initial_ph must be in [2.5, 10.5], got {max_ph}"
            );
        }
        ensure!(
            self.soil.default_soil_ph >= 2.5 && self.soil.default_soil_ph <= 10.5,
            "default_soil_ph must be in [2.5, 10.5], got {}",
            self.soil.default_soil_ph
        );
        ensure!(
            self.soil.appelo_alpha >= 0.0 && self.soil.appelo_alpha.is_finite(),
            "appelo_alpha must be >= 0, got {}",
            self.soil.appelo_alpha
        );
        ensure!(
            self.soil.pore_mixing_alpha > 0.0 && self.soil.pore_mixing_alpha <= 1.0,
            "pore_mixing_alpha must be in (0, 1], got {}",
            self.soil.pore_mixing_alpha
        );
        ensure!(
            self.soil.moisture_exponent >= 0.0 && self.soil.moisture_exponent.is_finite(),
            "moisture_exponent must be >= 0, got {}",
            self.soil.moisture_exponent
        );
        ensure!(
            self.soil.lab_ph_water_ratio.is_finite()
                && self.soil.lab_ph_water_ratio > 0.0
                && self.soil.lab_ph_cacl2_mol_l.is_finite()
                && self.soil.lab_ph_cacl2_mol_l >= 0.0,
            "lab soil pH parameters invalid: water_ratio={}, cacl2={}",
            self.soil.lab_ph_water_ratio,
            self.soil.lab_ph_cacl2_mol_l
        );
        ensure!(
            (0.0..=2.0).contains(&self.soil.nitrification_acid_stoich),
            "nitrification_acid_stoich must be in [0, 2], got {}",
            self.soil.nitrification_acid_stoich
        );
        ensure!(
            self.bgc_coupling.soc_ph_bounds.0 > 0.0
                && self.bgc_coupling.soc_ph_bounds.0 <= self.bgc_coupling.soc_ph_bounds.1,
            "invalid soc_ph_bounds {:?}",
            self.bgc_coupling.soc_ph_bounds
        );
        ensure!(
            (0.0..=1.0).contains(&self.bgc_coupling.soc_ca_alpha_stab),
            "soc_ca_alpha_stab must be in [0, 1], got {}",
            self.bgc_coupling.soc_ca_alpha_stab
        );
        ensure!(
            self.river.omega_crit.is_finite() && self.river.omega_crit >= 1.0,
            "river.omega_crit must be >= 1.0, got {}",
            self.river.omega_crit
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_mineral_database_is_valid_and_fixes_plagioclase_sign_and_calcite() {
        let mins = builtin_minerals();
        assert_eq!(mins.len(), 19);
        for m in &mins {
            m.validate().expect("builtin mineral must validate");
        }
        for plag in [
            "Anorthite",
            "Bytownite",
            "Labradorite",
            "Andesine",
            "Oligoclase",
            "Albite",
        ] {
            let m = find_mineral(plag).expect("plagioclase present");
            assert!(
                (m.n_base - (-0.572)).abs() < 1e-12,
                "{plag} n_base mismatch: {}",
                m.n_base
            );
        }
        let calcite = find_mineral("Calcite").expect("Calcite present");
        assert!((calcite.log10_k_acid - (-0.30)).abs() < 1e-12);
        assert!((calcite.log10_k_neut - (-5.81)).abs() < 1e-12);
        assert_eq!(calcite.log10_k_co2, Some(-3.48));
    }

    #[test]
    fn basalt_presets_resolve_and_normalize_to_one() {
        for preset in [
            "Blue_Ridge_2_CaCO3",
            "Blue_Ridge_2",
            "Minnesota_1",
            "New_Jersey_1",
            "Oregon_1",
            "US_Basalt_Avg",
        ] {
            let mins = resolve_basalt_preset(preset).expect("preset must resolve");
            let sum: f64 = mins.iter().map(|(_, f)| *f).sum();
            assert!((sum - 1.0).abs() < 1e-12, "{preset} sum={sum}");
        }
    }

    #[test]
    fn default_psd_normalizes_and_tracks_p80() {
        let bins = build_default_psd(100.0, 8).expect("valid PSD");
        assert_eq!(bins.len(), 8);
        let sum: f64 = bins.iter().map(|(_, f)| *f).sum();
        assert!((sum - 1.0).abs() < 1e-12);
        let mass_below_d80: f64 = bins
            .iter()
            .filter(|(r, _)| 2.0 * r <= 120.0e-6)
            .map(|(_, f)| *f)
            .sum();
        assert!(mass_below_d80 > 0.65 && mass_below_d80 < 0.95);
    }

    #[test]
    fn invalid_configs_are_rejected() {
        let mut invalid = CdrConfig::default();
        invalid.soil.al_cap_mol_l = -1.0;
        assert!(invalid.validate().is_err());
        invalid.soil.al_cap_mol_l = 0.0;
        invalid.river.k_calcite_mol_m2_s = f64::NAN;
        assert!(invalid.validate().is_err());
        let albite = find_mineral("Albite").unwrap();
        assert_eq!(albite.log10_keq_298, 2.7645);
        let mut cfg = CdrConfig::default();
        assert!(cfg.validate().is_ok());

        cfg.soil.pore_mixing_alpha = 0.0;
        assert!(cfg.validate().is_err());

        cfg.soil.pore_mixing_alpha = 0.5;
        cfg.feedstock.fractal_dim = 1.0;
        assert!(cfg.validate().is_err());

        cfg.feedstock.fractal_dim = 0.33;
        cfg.feedstock.mineral_fractions = vec![("Albite".to_string(), 1.0)];
        assert!(
            cfg.validate().is_err(),
            "preset + mineral_fractions must conflict"
        );

        cfg.feedstock.preset = None;
        assert!(cfg.validate().is_ok());

        cfg.feedstock.mineral_fractions = vec![("UnknownRock".to_string(), 1.0)];
        assert!(cfg.validate().is_err());

        cfg.feedstock.preset = Some("Blue_Ridge_2_CaCO3".to_string());
        cfg.feedstock.mineral_fractions.clear();
        cfg.soil.enable_crop_organic_acid = true;
        assert!(
            cfg.validate().is_err(),
            "unimplemented enable_crop_organic_acid must be rejected"
        );
        cfg.soil.enable_crop_organic_acid = false;

        assert!(parse_psd_csv_str("diameter_um,mass_fraction\n10,0.2\n50,0.8\n", "ok.csv").is_ok());
        assert!(
            parse_psd_csv_str("diameter_um,mass_fraction\n10,0.2\nbad,0.8\n", "bad.csv").is_err()
        );
        assert!(
            parse_psd_csv_str(
                "diameter_um,mass_fraction\nbad,row\n10,1.0\n",
                "bad_pre.csv"
            )
            .is_err(),
            "malformed row immediately after header must be rejected"
        );
        assert!(
            parse_psd_csv_str(
                "diameter_um,mass_fraction\n5,0.0\nbad,0.5\n10,1.0\n",
                "bad_after_zero.csv"
            )
            .is_err(),
            "malformed row before first positive bin must be rejected"
        );
        assert!(
            parse_psd_csv_str("garbage,0.5\n10,1.0\n", "bad_line1.csv").is_err(),
            "malformed non-header first row must be rejected"
        );
        assert_eq!(
            RiverCdrConfig::default().background_mode,
            RiverBackgroundMode::FullSolute
        );

        let mut bad_min = find_mineral("Albite").unwrap();
        bad_min.n_base = 0.572;
        assert!(bad_min.validate().is_err());

        let mut sched_cfg = CdrConfig::default();
        sched_cfg.application.mode = ApplicationMode::Schedule;
        sched_cfg.application.schedule = Vec::new();
        assert!(sched_cfg.validate().is_err());

        sched_cfg.application.schedule = vec![(0, 25.0)];
        assert!(sched_cfg.validate().is_err());

        sched_cfg.application.schedule = vec![(115, -1.0)];
        assert!(sched_cfg.validate().is_err());

        sched_cfg.application.schedule = vec![(115, 25.0), (280, 25.0)];
        assert!(sched_cfg.validate().is_ok());
    }
}
