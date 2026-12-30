//! 10-layer soil Enhanced Rock Weathering (ERW) physical-chemical kernel.
//!
//! Combines:
//! - Discrete PSD shrinking-core dissolution with fractal roughness (Beerling et al., 2025);
//! - Closed-form Campbell/Clapp–Hornberger pore-scale wetting (Anand et al., 2026 / SMEW);
//! - Nested strictly-monotone Appelo (1994) variable-charge CEC + Al hydrolysis + open carbonate
//!   equilibrium (SCEPTER v1.0 / SMEW) plus SMEW 3-texture Gaines–Thomas & Beerling logistic modes;
//! - *In silico* laboratory `1:1 H2O` / `CaCl2` bulk soil pH separation (`soil_ph_pw` vs `soil_ph_lab`);
//! - Secondary calcite (`soil_sic`) and amorphous silica (`soil_amsi`) mass-conserving sinks.

use anyhow::{ensure, Result};

use super::carbonate::{
    al_hydrolysis_speciation, al_hydrolysis_speciation_fast, davies_gamma, kh_co2,
    ksp_amorphous_silica, ksp_calcite, ksp_gibbsite, mixed_carbonate_constants, open_system_ta,
    solve_open, CarbonateInput,
};
use super::config::{
    AffinityLaw, BufferMode, CdrConfig, MineralSpec, SoilTextureClass, WettingMode,
};
use super::{
    GAS_CONSTANT_KJ_MOL_K, GAS_CONSTANT_M3_ATM_MOL_K, SOIL_LAYERS, TEMP_REF_K, WATER_DENSITY_KG_M3,
};

const MPA_TO_CM_H2O: f64 = 10_197.162_13;
const FRACTAL_ALPHA_M: f64 = 1.0e-10;
const TAU_CACO3_DISS_S: f64 = 30.0 * 86_400.0;
const R_CACO3_PRECIP_MOL_M3_S: f64 = (3.0e7 * 1.0e-9 * 1.0e6 / 86_400.0) / 86_400.0; // ~4.019e-6 mol m-3 s-1 (SMEW/Kirk)
const AL_INHIBIT_K_MOL_L: f64 = 1.445_439_770_745_928e-5; // 10^(-4.84) mol L-1 (SCEPTER)

/// Conservative non-negative ERW aqueous pools for one soil layer (`[mol m-2]` or `[mol_c m-2]`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct AqueousLayerPools {
    /// Dissolved `Ca2+` (`CDR_CA`, `mol m-2`).
    pub ca_mol_m2: f64,
    /// Dissolved `Mg2+` (`CDR_MG`, `mol m-2`).
    pub mg_mol_m2: f64,
    /// Dissolved monovalent `Na+ + K+` (`CDR_NAK`, `mol_c m-2`).
    pub nak_mol_m2: f64,
    /// Strong-acid anion charge equivalence (`CDR_ACID`, `mol_c m-2`).
    pub acid_mol_m2: f64,
    /// Dissolved inorganic carbon (`CDR_DIC`, `mol C m-2`).
    pub dic_mol_m2: f64,
    /// Dissolved silicic acid `H4SiO4` (`CDR_SI`, `mol Si m-2`).
    pub si_mol_m2: f64,
}

impl AqueousLayerPools {
    /// Construct directly from CoLM's 6 `MaterialPools` solute slots.
    pub fn from_array(a: [f64; 6]) -> Self {
        Self {
            ca_mol_m2: a[0].max(0.0),
            mg_mol_m2: a[1].max(0.0),
            nak_mol_m2: a[2].max(0.0),
            acid_mol_m2: a[3].max(0.0),
            dic_mol_m2: a[4].max(0.0),
            si_mol_m2: a[5].max(0.0),
        }
    }

    /// Export back to CoLM's 6 solute slots (all clamped `>= 0.0`).
    pub fn to_array(&self) -> [f64; 6] {
        [
            self.ca_mol_m2.max(0.0),
            self.mg_mol_m2.max(0.0),
            self.nak_mol_m2.max(0.0),
            self.acid_mol_m2.max(0.0),
            self.dic_mol_m2.max(0.0),
            self.si_mol_m2.max(0.0),
        ]
    }

    /// Conservative total alkalinity `TA = (2*Ca + 2*Mg + NaK - ACID) / wliq` `[mol_c L-1]`.
    #[inline]
    pub fn ta_mol_l(&self, wliq_kg_m2: f64) -> f64 {
        let w = wliq_kg_m2.max(1.0e-9);
        (2.0 * self.ca_mol_m2 + 2.0 * self.mg_mol_m2 + self.nak_mol_m2 - self.acid_mol_m2) / w
    }

    /// Estimate aqueous ionic strength `[mol L-1]` clamped to `[0, 0.5]`.
    #[inline]
    pub fn ionic_strength(&self, wliq_kg_m2: f64, hco3_mol_l: f64, co3_mol_l: f64) -> f64 {
        let w = wliq_kg_m2.max(1.0e-9);
        let ca = self.ca_mol_m2 / w;
        let mg = self.mg_mol_m2 / w;
        let nak = self.nak_mol_m2 / w;
        let acid = self.acid_mol_m2 / w;
        (0.5 * (4.0 * ca + 4.0 * mg + nak + acid + hco3_mol_l + 4.0 * co3_mol_l)).clamp(0.0, 0.5)
    }
}

/// Grain state for one `(layer, mineral, size_bin)`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PsdBinState {
    pub radius_m: f64,
    pub count_per_m2: f64,
    pub mass_kg_m2: f64,
}

/// Prognostic + diagnostic ERW state for a single soil layer.
#[derive(Debug, Clone, PartialEq)]
pub struct ErwLayerState {
    /// In-situ porewater pH `[-]` (drives kinetics and BGC coupling).
    pub soil_ph_pw: f64,
    /// Diagnostic *in silico* 1:1 H2O / CaCl2 laboratory soil pH `[-]` (SCEPTER v1.0).
    pub soil_ph_lab: f64,
    /// Soil pore-air `pCO2` `[atm]`.
    pub pco2_atm: f64,
    /// Reference cation-exchange capacity `[mol_c m-2]`.
    pub cec_molc_m2: f64,
    /// Appelo (1994) variable-charge parameter (`default 3.4`).
    pub appelo_alpha: f64,
    pub exch_ca_molc_m2: f64,
    pub exch_mg_molc_m2: f64,
    pub exch_nak_molc_m2: f64,
    pub exch_al_molc_m2: f64,
    pub exch_h_molc_m2: f64,
    /// Secondary/residual soil calcite `[mol C m-2]`.
    pub soil_sic_mol_m2: f64,
    /// Secondary amorphous silica sink `[mol Si m-2]`.
    pub soil_amsi_mol_m2: f64,
    /// Beerling logistic mode reference offset calibrated at cold start.
    pub beerling_ta_offset_mol_l: f64,
    /// Flattened `(n_minerals * n_bins)` grain states.
    pub bins: Vec<PsdBinState>,
}

impl ErwLayerState {
    /// Total mass of undissolved rock in this layer `[kg m-2]`.
    pub fn total_rock_mass_kg_m2(&self) -> f64 {
        self.bins.iter().map(|b| b.mass_kg_m2).sum()
    }
}

/// Patch-level ERW column state over 10 soil layers.
#[derive(Debug, Clone, PartialEq)]
pub struct ErwPatchState {
    pub layers: Vec<ErwLayerState>,
    pub applied_rock_cum_kg_m2: f64,
    pub dissolved_rock_cum_kg_m2: f64,
    pub cdr_soil_cum_mol_m2: f64,
    /// Cold-start in-situ porewater pH per soil layer (baseline for C-ROCK SOC pH scaling).
    pub baseline_soil_ph_pw: [f64; SOIL_LAYERS],
    /// Cold-start aqueous `[Ca2+ + Mg2+]` `[mol L-1]` per soil layer (baseline for MAOM stabilization).
    pub baseline_divalent_mol_l: [f64; SOIL_LAYERS],
    /// Cold-start column-mean background aqueous solute concentrations `[mol L-1]` for
    /// `[CDR_CA, CDR_MG, CDR_NAK, CDR_ACID, CDR_DIC, CDR_SI]`, used to isolate ERW perturbations.
    pub baseline_aq_conc_mol_l: [f64; 6],
    /// Most recent BGC–CDR coupling diagnostics (Val Martin N-cycle + C-ROCK SOC scalars).
    pub last_bgc_diag: super::BgcCdrDiagnostics,
    /// Most recent ERW step dissolution/precipitation/carbonation fluxes.
    pub last_fluxes: ErwStepFluxes,
}

/// Single-step soil ERW diagnostic fluxes and conservation residuals.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ErwStepFluxes {
    pub dissolution_kg_m2_s: f64,
    pub cdr_soil_mol_m2_s: f64,
    pub sic_precip_mol_m2_s: f64,
    pub amsi_precip_mol_m2_s: f64,
    pub nitrif_acid_molc_m2_s: f64,
    pub mass_balance_err_kg_m2: f64,
    pub cation_balance_err_molc_m2: f64,
}

/// Hydrometeorological & biogeochemical inputs for a single soil layer in one timestep.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SoilLayerForcing {
    pub dz_m: f64,
    pub temp_k: f64,
    pub wliq_kg_m2: f64,
    pub wice_kg_m2: f64,
    pub theta_sat: f64,
    /// Clapp–Hornberger exponent `b` (`bsw`).
    pub bsw: f64,
    /// Saturated matric suction magnitude `|psi_s|` `[cm H2O]`.
    pub psi_s_cm: f64,
    pub bulk_density_kg_m3: f64,
    pub clay_pct: f64,
    pub sand_pct: f64,
    pub om_density_kg_m3: f64,
    /// Combined heterotrophic + root CO2 respiration source `[mol C m-3 s-1]`.
    pub co2_resp_mol_m3_s: f64,
    /// BGC actual nitrification flux `[g N m-3 s-1]`.
    pub f_nit_g_m3_s: f64,
}

/// Full soil-column forcing for one `soil_step` call.
#[derive(Debug, Clone, PartialEq)]
pub struct SoilColumnForcing {
    pub dt_s: f64,
    pub atm_pco2_atm: f64,
    pub npp_gc_m2_yr: f64,
    pub is_woody: bool,
    pub rock_apply_kg_m2: f64,
    pub texture_class: SoilTextureClass,
    pub layers: [SoilLayerForcing; SOIL_LAYERS],
}

#[derive(Debug, Clone, Copy)]
struct ProtonSelectivity {
    log10_k_ca_h: f64,
    log10_k_mg_h: f64,
    log10_k_nak_h: f64,
    log10_k_al_h: f64,
    alpha: f64,
}

impl ProtonSelectivity {
    fn from_config(config: &CdrConfig, texture: SoilTextureClass) -> Self {
        match config.soil.buffer_mode {
            BufferMode::CecAppelo => Self {
                log10_k_ca_h: -10.47,
                log10_k_mg_h: -10.786,
                log10_k_nak_h: -5.40,
                log10_k_al_h: -16.47,
                alpha: config.soil.appelo_alpha,
            },
            BufferMode::CecGainesThomas | BufferMode::BeerlingLogistic => {
                // Convert SMEW 3-texture K_Ca_* constants (`constants.py:446-493`) to M_i/H basis.
                let (k_ca_mg, k_ca_k, k_ca_na, k_ca_al, k_ca_h) = match texture {
                    SoilTextureClass::Sand => (
                        10.0_f64.powf(0.56),
                        10.0_f64.powf(-1.16),
                        10.0_f64.powf(0.75),
                        10.0_f64.powf(-1.7),
                        10.0_f64.powf(-5.0),
                    ),
                    SoilTextureClass::Loam => (
                        10.0_f64.powf(0.1),
                        10.0_f64.powf(-2.0),
                        10.0_f64.powf(0.38),
                        10.0_f64.powf(-0.86),
                        10.0_f64.powf(-5.4),
                    ),
                    SoilTextureClass::Clay => (
                        10.0_f64.powf(0.39),
                        10.0_f64.powf(-2.42),
                        10.0_f64.powf(0.774),
                        10.0_f64.powf(-0.2),
                        10.0_f64.powf(-6.67),
                    ),
                };
                let k_ca_h_prot = k_ca_h;
                let k_mg_h = k_ca_h / k_ca_mg;
                let k_k_h = (k_ca_h / k_ca_k).sqrt();
                let k_na_h = (k_ca_h / k_ca_na).sqrt();
                let k_nak_h = (k_k_h * k_na_h).sqrt();
                let k_al_h = (k_ca_h.powi(3) / k_ca_al).sqrt();
                Self {
                    log10_k_ca_h: k_ca_h_prot.log10(),
                    log10_k_mg_h: k_mg_h.log10(),
                    log10_k_nak_h: k_nak_h.log10(),
                    log10_k_al_h: k_al_h.log10(),
                    alpha: 0.0,
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct ExchangeSolveOutput {
    ph: f64,
    dic_mol_l: f64,
    omega_calcite: f64,
    aq_ca_mol_l: f64,
    aq_mg_mol_l: f64,
    aq_nak_mol_l: f64,
    exch_ca_molc_m2: f64,
    exch_mg_molc_m2: f64,
    exch_nak_molc_m2: f64,
    exch_al_molc_m2: f64,
    exch_h_molc_m2: f64,
}

/// Compute default layer CEC `[mol_c m-2]` from CoLM clay (`0..100%`) and organic matter density
/// using SCEPTER v1.0 phase weights (`16.2 / 70 cmol_c/kg` clay + `330 cmol_c/kg` OM).
pub fn estimate_layer_cec_molc_m2(layer: &SoilLayerForcing) -> f64 {
    let om_mass_kg_m2 = layer.om_density_kg_m3.max(0.0) * layer.dz_m;
    let mineral_soil_kg_m2 = (layer.bulk_density_kg_m3 * layer.dz_m - om_mass_kg_m2).max(0.0);
    let clay_mass_kg_m2 = mineral_soil_kg_m2 * (layer.clay_pct.clamp(0.0, 100.0) / 100.0);
    // Blend 1:1 (16.2 cmol/kg) and 2:1 (70 cmol/kg) clay -> ~45 cmol_c/kg = 0.45 mol_c/kg.
    let cec_clay = 0.45 * clay_mass_kg_m2;
    let cec_om = 3.30 * om_mass_kg_m2;
    (cec_clay + cec_om).max(0.10 * layer.dz_m)
}

/// Solve 1D steady CO2 diffusion across 10 soil layers (`atm` at surface, zero flux at bottom).
pub fn solve_soil_pco2_profile(
    layers: &[SoilLayerForcing; SOIL_LAYERS],
    atm_pco2_atm: f64,
    fallback_npp_gc_m2_yr: Option<f64>,
) -> [f64; SOIL_LAYERS] {
    let pco2_top = atm_pco2_atm.max(1.0e-6);
    let total_resp: f64 = layers.iter().map(|l| l.co2_resp_mol_m3_s.max(0.0)).sum();

    if total_resp <= 0.0 {
        if let Some(npp) = fallback_npp_gc_m2_yr {
            let mut out = [pco2_top; SOIL_LAYERS];
            let z_star = (10.1 + 0.026 * npp.max(0.0)) / 100.0;
            let amp = (0.015 * (npp.max(0.0) / 500.0).min(2.5)).max(1.0e-4);
            let mut z_top = 0.0;
            for (j, layer) in layers.iter().enumerate() {
                let zc = z_top + 0.5 * layer.dz_m;
                out[j] = (pco2_top + amp * (1.0 - (-zc / z_star.max(0.05)).exp())).min(0.25);
                z_top += layer.dz_m;
            }
            return out;
        }
        return [pco2_top; SOIL_LAYERS];
    }

    let mut dg = [0.0_f64; SOIL_LAYERS];
    for (j, l) in layers.iter().enumerate() {
        let theta_sat = l.theta_sat.clamp(0.05, 0.95);
        let water_vol =
            (l.wliq_kg_m2 / WATER_DENSITY_KG_M3 + l.wice_kg_m2 / 917.0) / l.dz_m.max(1.0e-4);
        let sat = (water_vol / theta_sat).clamp(0.0, 0.98);
        let d0 = 1.381e-5 * (l.temp_k.clamp(220.0, 340.0) / 273.15).powf(1.81);
        dg[j] =
            (d0 * (1.0 - sat).max(0.02).powf(10.0 / 3.0) * theta_sat.powf(4.0 / 3.0)).max(1.0e-10);
    }

    let k_top = dg[0] / (0.5 * layers[0].dz_m.max(1.0e-4));
    let c_top = pco2_top / (GAS_CONSTANT_M3_ATM_MOL_K * layers[0].temp_k.clamp(220.0, 340.0));

    let mut a = [0.0_f64; SOIL_LAYERS];
    let mut b = [0.0_f64; SOIL_LAYERS];
    let mut c = [0.0_f64; SOIL_LAYERS];
    let mut rhs = [0.0_f64; SOIL_LAYERS];

    for j in 0..SOIL_LAYERS {
        let k_up = if j == 0 {
            k_top
        } else {
            2.0 / (layers[j - 1].dz_m / dg[j - 1] + layers[j].dz_m / dg[j])
        };
        let k_dn = if j + 1 < SOIL_LAYERS {
            2.0 / (layers[j].dz_m / dg[j] + layers[j + 1].dz_m / dg[j + 1])
        } else {
            0.0
        };
        if j > 0 {
            a[j] = -k_up;
        }
        b[j] = k_up + k_dn;
        if j + 1 < SOIL_LAYERS {
            c[j] = -k_dn;
        }
        rhs[j] = layers[j].co2_resp_mol_m3_s.max(0.0) * layers[j].dz_m;
        if j == 0 {
            rhs[j] += k_top * c_top;
        }
    }

    // Thomas tridiagonal forward sweep & back substitution.
    for j in 1..SOIL_LAYERS {
        let w = a[j] / b[j - 1];
        b[j] -= w * c[j - 1];
        rhs[j] -= w * rhs[j - 1];
    }
    let mut conc = [0.0_f64; SOIL_LAYERS];
    conc[SOIL_LAYERS - 1] = rhs[SOIL_LAYERS - 1] / b[SOIL_LAYERS - 1];
    for j in (0..SOIL_LAYERS - 1).rev() {
        conc[j] = (rhs[j] - c[j] * conc[j + 1]) / b[j];
    }

    let mut out = [pco2_top; SOIL_LAYERS];
    for j in 0..SOIL_LAYERS {
        let p = conc[j] * GAS_CONSTANT_M3_ATM_MOL_K * layers[j].temp_k.clamp(220.0, 340.0);
        out[j] = p.clamp(pco2_top, 0.25);
    }
    out
}

/// Analytical Campbell/Clapp–Hornberger pore-scale surface wetting factor (SMEW `_wet_f_Anand`).
///
/// Maps pore saturation `sat` in `[0, 1]` to wetted rock surface fraction `wet_f` in `[0, 1]`
/// without constructing a discretized pore grid.
pub fn pore_scale_wetting_factor(
    sat: f64,
    bsw: f64,
    psi_s_cm: f64,
    bin_diameters_m: &[f64],
    bin_area_weights: &[f64],
    mix_alpha: f64,
) -> f64 {
    let s = sat.clamp(0.0, 1.0);
    if s <= 0.0 || bin_diameters_m.is_empty() || bin_diameters_m.len() != bin_area_weights.len() {
        return 0.0;
    }
    if s >= 1.0 {
        return 1.0;
    }

    let b = bsw.max(0.5);
    let inv_b = 1.0 / b;
    let h_min = psi_s_cm.abs().clamp(0.1, 1.0e5);
    let h_max = (10.0 * MPA_TO_CM_H2O).max(h_min * 1.1);
    let d_max_pore = 2.0 * (0.149 / h_min) * 1.0e-2;
    let d_min_pore = 2.0 * (0.149 / h_max) * 1.0e-2;

    let cdf_term = d_min_pore.powf(inv_b) + s * (d_max_pore.powf(inv_b) - d_min_pore.powf(inv_b));
    let d_w = cdf_term.max(0.0).powf(b);

    let alpha = mix_alpha.clamp(1.0e-4, 1.0);
    let d_max_rock = bin_diameters_m
        .iter()
        .copied()
        .filter(|d| *d > 0.0)
        .fold(0.0_f64, f64::max);
    if d_max_rock <= 0.0 {
        return 0.0;
    }

    let mut pairs: Vec<(f64, f64)> = bin_diameters_m
        .iter()
        .zip(bin_area_weights.iter())
        .filter(|(d, w)| **d > 0.0 && **w > 0.0)
        .map(|(d, w)| (alpha * (*d) + (1.0 - alpha) * d_max_rock, *w))
        .collect();
    if pairs.is_empty() {
        return 0.0;
    }
    pairs.sort_by(|x, y| x.0.total_cmp(&y.0));

    let total_w: f64 = pairs.iter().map(|(_, w)| *w).sum();
    if total_w <= 0.0 {
        return 0.0;
    }

    // Merge identical effective diameters.
    let mut uniq_d: Vec<f64> = Vec::with_capacity(pairs.len());
    let mut uniq_w: Vec<f64> = Vec::with_capacity(pairs.len());
    for (d, w) in pairs {
        if let Some(&last_d) = uniq_d.last() {
            if (d - last_d).abs() <= 1.0e-12 * last_d.max(1.0e-9) {
                *uniq_w.last_mut().unwrap() += w / total_w;
                continue;
            }
        }
        uniq_d.push(d);
        uniq_w.push(w / total_w);
    }

    let k = uniq_d.len();
    if k == 1 {
        let d0 = uniq_d[0];
        let lo = 0.95 * d0;
        let hi = 1.05 * d0;
        return ((d_w - lo) / (hi - lo)).clamp(0.0, 1.0);
    }

    let mut edges = Vec::with_capacity(k + 1);
    edges.push((uniq_d[0] - 0.5 * (uniq_d[1] - uniq_d[0])).max(0.5 * uniq_d[0]));
    for i in 1..k {
        edges.push(0.5 * (uniq_d[i - 1] + uniq_d[i]));
    }
    edges.push(uniq_d[k - 1] + 0.5 * (uniq_d[k - 1] - uniq_d[k - 2]));

    if d_w <= edges[0] {
        return 0.0;
    }
    if d_w >= edges[k] {
        return 1.0;
    }

    let mut cum = 0.0;
    for i in 0..k {
        let next_cum = (cum + uniq_w[i]).min(1.0);
        if d_w <= edges[i + 1] {
            let frac = (d_w - edges[i]) / (edges[i + 1] - edges[i]).max(1.0e-15);
            return (cum + frac * (next_cum - cum)).clamp(0.0, 1.0);
        }
        cum = next_cum;
    }
    1.0
}

/// Exact analytical shrinking-sphere update with fractal roughness `(r / alpha)^fd` (Beerling `fd15.m`).
///
/// Returns strictly non-negative mass dissolved `[kg m-2]`.
pub fn shrink_psd_bin(
    bin: &mut PsdBinState,
    radial_rate_m_s: f64,
    dt_s: f64,
    density_kg_m3: f64,
    fractal_dim: f64,
) -> f64 {
    if bin.mass_kg_m2 <= 0.0
        || bin.radius_m <= 0.0
        || bin.count_per_m2 <= 0.0
        || radial_rate_m_s <= 0.0
        || dt_s <= 0.0
    {
        return 0.0;
    }

    let fd = fractal_dim.clamp(0.0, 0.99);
    let r_old = bin.radius_m;
    let w_eff = radial_rate_m_s * (1.0 / FRACTAL_ALPHA_M).powf(fd);
    let one_minus_fd = 1.0 - fd;
    let term = r_old.powf(one_minus_fd) - one_minus_fd * w_eff * dt_s;
    let r_new = if term <= 0.0 {
        0.0
    } else {
        term.powf(1.0 / one_minus_fd).min(r_old)
    };

    let factor = (4.0 / 3.0) * std::f64::consts::PI * density_kg_m3 * bin.count_per_m2;
    let new_mass = if r_new <= 0.0 {
        0.0
    } else {
        (factor * r_new.powi(3)).min(bin.mass_kg_m2)
    };
    let delta_mass = (bin.mass_kg_m2 - new_mass).max(0.0);
    bin.radius_m = r_new;
    bin.mass_kg_m2 = new_mass;
    delta_mass
}

/// Compute thermodynamic saturation ratio `Omega = IAP / K_eq(T)` in `[0, 1]` for dissolution affinity.
#[allow(clippy::too_many_arguments)]
pub fn mineral_omega(
    spec: &MineralSpec,
    ca_mol_l: f64,
    mg_mol_l: f64,
    nak_mol_l: f64,
    si_mol_l: f64,
    h_act: f64,
    co3_mol_l: f64,
    temp_k: f64,
    ionic_strength: f64,
    al_cap_mol_l: f64,
) -> f64 {
    let tk = temp_k.clamp(250.0, 350.0);
    let h = h_act.max(1.0e-14);
    let g1 = davies_gamma(1, ionic_strength, tk);
    let g2 = davies_gamma(2, ionic_strength, tk);
    let a_ca = g2 * ca_mol_l.max(0.0);
    let a_mg = g2 * mg_mol_l.max(0.0);
    let a_nak = g1 * nak_mol_l.max(0.0);
    let si = si_mol_l.max(0.0);

    let keq_t = 10.0_f64.powf(spec.log10_keq_298)
        * ((-spec.delta_h_eq_kj_mol / GAS_CONSTANT_KJ_MOL_K) * (1.0 / tk - 1.0 / TEMP_REF_K)).exp();

    let raw = match spec.affinity_law {
        AffinityLaw::None => 0.0,
        AffinityLaw::Calcite => (a_ca * (g2 * co3_mol_l.max(0.0))) / ksp_calcite(tk),
        AffinityLaw::SilicaLimited => si / ksp_amorphous_silica(tk),
        AffinityLaw::Quartz => si / keq_t.max(1.0e-30),
        AffinityLaw::Wollastonite => (a_ca.sqrt() * si.sqrt()) / (h * keq_t.max(1.0e-30)),
        AffinityLaw::Olivine => (a_mg.sqrt() * si.powf(0.25)) / (h * keq_t.max(1.0e-30)),
        AffinityLaw::Diopside => {
            (a_ca.powf(0.25) * a_mg.powf(0.25) * si.sqrt()) / (h * keq_t.max(1.0e-30))
        }
        AffinityLaw::Anorthite => a_ca.sqrt() / (h * keq_t.max(1.0e-30)),
        AffinityLaw::Albite | AffinityLaw::Kfeldspar => {
            let al_spec = al_hydrolysis_speciation(h, tk, ionic_strength, al_cap_mol_l);
            let g3 = davies_gamma(3, ionic_strength, tk);
            let a_al3 = g3 * al_spec.al3_mol_l;
            (a_nak * a_al3 * si.powi(3)) / (h.powi(4) * keq_t.max(1.0e-30))
        }
    };
    raw.clamp(0.0, 1.0)
}

/// Compute radial mineral dissolution rate `w` `[m s-1]` (without PSD fractal roughness).
#[allow(clippy::too_many_arguments)]
pub fn mineral_dissolution_rate_m_s(
    spec: &MineralSpec,
    temp_k: f64,
    h_act: f64,
    pco2_atm: f64,
    wetting_factor: f64,
    omega: f64,
    al3_mol_l: f64,
    field_factor: f64,
    biotic_enhancement: f64,
    enable_al_inhibition: bool,
) -> f64 {
    if temp_k <= 273.15 || wetting_factor <= 0.0 || omega >= 1.0 {
        return 0.0;
    }

    let h = h_act.max(1.0e-14);
    let inv_t_diff = 1.0 / temp_k - 1.0 / TEMP_REF_K;

    let k_acid = 10.0_f64.powf(spec.log10_k_acid)
        * (-spec.ea_acid_kj_mol / GAS_CONSTANT_KJ_MOL_K * inv_t_diff).exp()
        * h.powf(spec.n_acid);
    let k_neut = 10.0_f64.powf(spec.log10_k_neut)
        * (-spec.ea_neut_kj_mol / GAS_CONSTANT_KJ_MOL_K * inv_t_diff).exp();
    let k_base = match spec.log10_k_base {
        Some(logk) => {
            10.0_f64.powf(logk)
                * (-spec.ea_base_kj_mol / GAS_CONSTANT_KJ_MOL_K * inv_t_diff).exp()
                * h.powf(spec.n_base)
        }
        None => 0.0,
    };
    let k_co2 = match spec.log10_k_co2 {
        Some(logk) => {
            10.0_f64.powf(logk)
                * (-spec.ea_co2_kj_mol / GAS_CONSTANT_KJ_MOL_K * inv_t_diff).exp()
                * pco2_atm.max(0.0).powf(spec.n_co2)
        }
        None => 0.0,
    };

    let mut mol_flux = (k_acid + k_neut + k_base + k_co2) * (1.0 - omega);
    if enable_al_inhibition && spec.stoich_al > 0.0 {
        mol_flux *= AL_INHIBIT_K_MOL_L / (AL_INHIBIT_K_MOL_L + al3_mol_l.max(0.0));
    }

    let molar_vol_m3_mol = (spec.molar_mass_g_mol * 1.0e-3) / spec.density_kg_m3;
    (mol_flux * molar_vol_m3_mol * field_factor * biotic_enhancement * wetting_factor).max(0.0)
}

fn biotic_npp_factor(npp_gc_m2_yr: f64, is_woody: bool) -> f64 {
    let npp_norm = (npp_gc_m2_yr / 1000.0).clamp(0.0, 1.0);
    if is_woody {
        0.065_905_9 * (18.0 * npp_norm).powf(1.48934) + 1.0
    } else {
        0.140_386 * (3.0 * npp_norm).powf(3.54559) + 1.0
    }
}

/// Evaluate inner Appelo / Gaines–Thomas cation partitioning for fixed `(h_act, wliq_kg_m2, gamma)`.
/// Precomputes constants `(c_ca_base, c_mg_base, c_nak_base, al_term)` across outer pH iterations
/// and uses safeguarded Newton-Raphson with exact analytical derivative.
#[allow(clippy::too_many_arguments)]
fn solve_inner_fh_partition_fast(
    h_act: f64,
    wliq: f64,
    cec_molc_m2: f64,
    tot_ca_mol: f64,
    tot_mg_mol: f64,
    tot_nak_mol: f64,
    c_ca_base: f64,
    c_mg_base: f64,
    c_nak_base: f64,
    al_term: f64,
    alpha: f64,
    fh_guess: f64,
) -> (f64, f64, f64, f64, f64, f64, f64, f64, f64) {
    let constant_charge = alpha >= 50.0 || alpha <= 0.0;
    let alpha_ln10 = alpha * std::f64::consts::LN_10;
    let h_safe = h_act.max(1.0e-14);
    let inv_h_safe = 1.0 / h_safe;
    let half_cec = 0.5 * cec_molc_m2;

    let eval_site = |fh: f64| -> (f64, f64, f64, f64, f64, f64, f64, f64, f64) {
        let fh_clamped = fh.clamp(1.0e-12, 1.0);
        let gamma_s = if constant_charge {
            1.0
        } else {
            (alpha_ln10 * fh_clamped).exp()
        };
        let ratio = (fh_clamped * gamma_s) * inv_h_safe;
        let r2 = ratio * ratio;
        let r3 = r2 * ratio;

        // m_i = N_i / (W + (Q_cec / z_i) * K_{i/H} * gamma_i * ratio^{z_i})
        let c_ca = c_ca_base * r2;
        let c_mg = c_mg_base * r2;
        let c_nak = c_nak_base * ratio;

        let denom_ca = wliq + half_cec * c_ca;
        let denom_mg = wliq + half_cec * c_mg;
        let denom_nak = wliq + cec_molc_m2 * c_nak;

        let aq_ca = (tot_ca_mol / denom_ca).max(0.0);
        let aq_mg = (tot_mg_mol / denom_mg).max(0.0);
        let aq_nak = (tot_nak_mol / denom_nak).max(0.0);

        let f_ca = c_ca * aq_ca;
        let f_mg = c_mg * aq_mg;
        let f_nak = c_nak * aq_nak;
        let f_al = al_term * r3;
        // SCEPTER v1.0 (`scepter.f90:19869`) runs `beta_ON = .false.` (`beta = 1.0`),
        // keeping Appelo's `gamma = 10^(alpha * f_H)` while enforcing `sum = f_H + sum f_i = 1`.
        let res = (fh_clamped + f_ca + f_mg + f_nak + f_al) - 1.0;

        let dr_dfh = if constant_charge {
            inv_h_safe
        } else {
            ratio * (1.0 / fh_clamped + alpha_ln10)
        };
        let df_ca_dr = (2.0 * c_ca_base * ratio * aq_ca) * (wliq / denom_ca);
        let df_mg_dr = (2.0 * c_mg_base * ratio * aq_mg) * (wliq / denom_mg);
        let df_nak_dr = (c_nak_base * aq_nak) * (wliq / denom_nak);
        let df_al_dr = 3.0 * al_term * r2;
        let df_dfh = 1.0 + (df_ca_dr + df_mg_dr + df_nak_dr + df_al_dr) * dr_dfh;

        (res, df_dfh, aq_ca, aq_mg, aq_nak, f_ca, f_mg, f_nak, f_al)
    };

    let mut lo = 1.0e-11_f64;
    let mut hi = 1.0_f64;
    let lo_eval = eval_site(lo);
    let final_eval = if lo_eval.0 >= 0.0 {
        (lo, lo_eval)
    } else {
        let mut x = fh_guess.clamp(lo * 1.01, hi * 0.99);
        let mut out = eval_site(x);
        for iter in 0..56 {
            let res = out.0;
            let df = out.1;
            if res.abs() < 1.0e-13 {
                break;
            }
            if res < 0.0 {
                lo = lo.max(x);
            } else {
                hi = hi.min(x);
            }
            if (hi - lo) < 1.0e-12 {
                x = 0.5 * (lo + hi);
                out = eval_site(x);
                break;
            }
            let margin = 1.0e-14 * (hi - lo);
            let next_x = if iter % 6 != 5 && df > 0.0 && df.is_finite() {
                let cand = x - res / df;
                if cand > lo + margin && cand < hi - margin {
                    cand
                } else {
                    0.5 * (lo + hi)
                }
            } else {
                0.5 * (lo + hi)
            };
            x = next_x;
            out = eval_site(x);
        }
        (x, out)
    };

    let (fh_star, (_, _, aq_ca, aq_mg, aq_nak, f_ca, f_mg, f_nak, f_al)) = final_eval;
    let f_h_eq = (1.0 - f_ca - f_mg - f_nak - f_al).max(0.0);
    (
        fh_star, aq_ca, aq_mg, aq_nak, f_ca, f_mg, f_nak, f_al, f_h_eq,
    )
}

/// Nested strictly-monotone 1D solver unifying `CecAppelo`, `CecGainesThomas`, and `BeerlingLogistic`.
#[allow(clippy::too_many_arguments)]
pub fn solve_layer_cec_carbonate(
    config: &CdrConfig,
    texture: SoilTextureClass,
    cec_molc_m2: f64,
    tot_ca_mol: f64,
    tot_mg_mol: f64,
    tot_nak_mol: f64,
    tot_acid_molc: f64,
    wliq_kg_m2: f64,
    temp_k: f64,
    pco2_atm: f64,
    beerling_ta_offset_mol_l: f64,
) -> (f64, f64, f64, f64, f64, f64, f64, f64, f64, f64, f64) {
    let out = solve_layer_cec_inner(
        config,
        texture,
        cec_molc_m2,
        tot_ca_mol,
        tot_mg_mol,
        tot_nak_mol,
        tot_acid_molc,
        wliq_kg_m2,
        temp_k,
        pco2_atm,
        beerling_ta_offset_mol_l,
        6.0,
    );
    (
        out.ph,
        out.dic_mol_l,
        out.omega_calcite,
        out.aq_ca_mol_l,
        out.aq_mg_mol_l,
        out.aq_nak_mol_l,
        out.exch_ca_molc_m2,
        out.exch_mg_molc_m2,
        out.exch_nak_molc_m2,
        out.exch_al_molc_m2,
        out.exch_h_molc_m2,
    )
}

#[allow(clippy::too_many_arguments)]
fn solve_layer_cec_inner(
    config: &CdrConfig,
    texture: SoilTextureClass,
    cec_molc_m2: f64,
    tot_ca_mol: f64,
    tot_mg_mol: f64,
    tot_nak_mol: f64,
    tot_acid_molc: f64,
    wliq_kg_m2: f64,
    temp_k: f64,
    pco2_atm: f64,
    beerling_ta_offset_mol_l: f64,
    ph_hint: f64,
) -> ExchangeSolveOutput {
    solve_layer_cec_inner_with_is_hint(
        config,
        texture,
        cec_molc_m2,
        tot_ca_mol,
        tot_mg_mol,
        tot_nak_mol,
        tot_acid_molc,
        wliq_kg_m2,
        temp_k,
        pco2_atm,
        beerling_ta_offset_mol_l,
        ph_hint,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn solve_layer_cec_inner_with_is_hint(
    config: &CdrConfig,
    texture: SoilTextureClass,
    cec_molc_m2: f64,
    tot_ca_mol: f64,
    tot_mg_mol: f64,
    tot_nak_mol: f64,
    tot_acid_molc: f64,
    wliq_kg_m2: f64,
    temp_k: f64,
    pco2_atm: f64,
    beerling_ta_offset_mol_l: f64,
    ph_hint: f64,
    is_hint: Option<f64>,
) -> ExchangeSolveOutput {
    let wliq = wliq_kg_m2.max(1.0e-7);
    let tk = temp_k.clamp(250.0, 350.0);
    let pco2 = pco2_atm.max(1.0e-12);
    let acid_conc = tot_acid_molc.max(0.0) / wliq;

    if config.soil.buffer_mode == BufferMode::BeerlingLogistic {
        let ca = tot_ca_mol.max(0.0) / wliq;
        let mg = tot_mg_mol.max(0.0) / wliq;
        let nak = tot_nak_mol.max(0.0) / wliq;
        let ta = 2.0 * ca + 2.0 * mg + nak - acid_conc;
        let ta_buf = ta - beerling_ta_offset_mol_l;
        let ph_max = solve_open(
            CarbonateInput {
                temp_k: tk,
                ta_mol_l: 0.1,
                ca_mol_l: ca,
                ionic_strength: 0.1,
            },
            pco2,
        )
        .ph;
        let ph_min = 1.0;
        let ph = ph_min + (ph_max - ph_min) / (1.0 + (ta_buf / -0.0266).exp());
        // Buffer charge accounts for the difference between total and carbonate alkalinity.
        let ionic_strength = (2.0 * ca + 2.0 * mg + 0.5 * (nak + acid_conc)).clamp(0.0, 0.5);
        let (k1p, k2p, _, _, g2) = mixed_carbonate_constants(tk, ionic_strength);
        let h = 10.0_f64.powf(-ph);
        let co2 = kh_co2(tk) * pco2;
        let hco3 = co2 * k1p / h;
        let co3 = hco3 * k2p / h;
        return ExchangeSolveOutput {
            ph,
            dic_mol_l: co2 + hco3 + co3,
            omega_calcite: g2 * g2 * ca * co3 / ksp_calcite(tk),
            aq_ca_mol_l: ca,
            aq_mg_mol_l: mg,
            aq_nak_mol_l: nak,
            exch_ca_molc_m2: 0.0,
            exch_mg_molc_m2: 0.0,
            exch_nak_molc_m2: 0.0,
            exch_al_molc_m2: 0.0,
            exch_h_molc_m2: 0.0,
        };
    }

    let sel = ProtonSelectivity::from_config(config, texture);
    let kh = kh_co2(tk);
    let co2_aq = kh * pco2;
    let ksp_gb = ksp_gibbsite(tk);

    let k_ca = (sel.log10_k_ca_h * std::f64::consts::LN_10).exp();
    let k_mg = (sel.log10_k_mg_h * std::f64::consts::LN_10).exp();
    let k_nak = (sel.log10_k_nak_h * std::f64::consts::LN_10).exp();
    let k_al = (sel.log10_k_al_h * std::f64::consts::LN_10).exp();

    // Fixed-point ionic-strength iterations for self-consistent Davies activity coefficients.
    let mut ionic_strength = match is_hint {
        Some(h) if h.is_finite() => h.clamp(1.0e-5, 0.5),
        _ => {
            let cap = if cec_molc_m2 > 0.0 { 0.002 } else { 0.02 };
            (0.5 * ((4.0 * (tot_ca_mol / wliq) + 4.0 * (tot_mg_mol / wliq) + (tot_nak_mol / wliq))
                .min(cap)
                + acid_conc))
                .clamp(1.0e-5, 0.5)
        }
    };

    let mut ph_root = if ph_hint.is_finite() {
        ph_hint.clamp(2.0, 12.0)
    } else {
        7.0
    };
    let mut fh_guess = 0.5_f64;
    let mut last_g2 = davies_gamma(2, ionic_strength, tk);
    let mut last_k1p = 0.0_f64;
    let mut last_k2p = 0.0_f64;
    let mut last_part = (0.5, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);

    for _is_iter in 0..5 {
        let (k1p, k2p, kwp, g1, g2) = mixed_carbonate_constants(tk, ionic_strength);
        let g3 = davies_gamma(3, ionic_strength, tk).max(1.0e-6);
        let ksp_gb_over_g3 = ksp_gb / g3;
        let c_ca_base = k_ca * g2;
        let c_mg_base = k_mg * g2;
        let c_nak_base = k_nak * g1;
        let c_al_base = k_al * g3;

        let mut eval_outer = |ph: f64| {
            let h = (-ph * std::f64::consts::LN_10).exp();
            let al_spec =
                al_hydrolysis_speciation_fast(h, ksp_gb_over_g3, config.soil.al_cap_mol_l);
            let part = solve_inner_fh_partition_fast(
                h,
                wliq,
                cec_molc_m2,
                tot_ca_mol,
                tot_mg_mol,
                tot_nak_mol,
                c_ca_base,
                c_mg_base,
                c_nak_base,
                c_al_base * al_spec.al3_mol_l,
                sel.alpha,
                fh_guess,
            );
            fh_guess = part.0;
            let ta_ion = 2.0 * part.1 + 2.0 * part.2 + part.3 + al_spec.al_charge_eq_l - acid_conc;
            let ta_carb = open_system_ta(h, co2_aq, k1p, k2p, kwp, g1);
            (ta_carb - ta_ion, h, part)
        };

        let center = ph_root.clamp(2.0, 12.0);
        let eval_c = eval_outer(center);

        let (solved_ph, h_at_root, part_at_root) = if eval_c.0.abs() < 1.0e-14 {
            (center, eval_c.1, eval_c.2)
        } else {
            let dir = if eval_c.0 < 0.0 { 1.0 } else { -1.0 };
            let mut prev_ph = center;
            let mut prev_eval = eval_c;
            let mut bracket: Option<(f64, f64, f64, f64)> = None;
            let mut pinned = None;
            for &step in &[0.02, 0.08, 0.32, 1.28, 10.0] {
                let probe = (center + dir * step).clamp(2.0, 12.0);
                if (probe - prev_ph).abs() < 1.0e-12 {
                    pinned = Some((prev_ph, prev_eval.1, prev_eval.2));
                    break;
                }
                let eval_p = eval_outer(probe);
                if eval_p.0.abs() < 1.0e-14 {
                    pinned = Some((probe, eval_p.1, eval_p.2));
                    break;
                }
                if (eval_p.0 < 0.0) != (prev_eval.0 < 0.0) {
                    bracket = Some(if dir > 0.0 {
                        (prev_ph, prev_eval.0, probe, eval_p.0)
                    } else {
                        (probe, eval_p.0, prev_ph, prev_eval.0)
                    });
                    break;
                }
                prev_ph = probe;
                prev_eval = eval_p;
                if probe <= 2.0 || probe >= 12.0 {
                    pinned = Some((probe, eval_p.1, eval_p.2));
                    break;
                }
            }
            if let Some((ph, h, part)) = pinned {
                (ph, h, part)
            } else if let Some((mut lo, mut f_lo, mut hi, mut f_hi)) = bracket {
                let mut cur_ph = 0.5 * (lo + hi);
                let mut cur_h = (-cur_ph * std::f64::consts::LN_10).exp();
                let mut cur_part = eval_c.2;
                for iter in 0..56 {
                    let span = hi - lo;
                    let mid = if iter % 4 != 3 && (f_hi - f_lo) > 1.0e-30 {
                        let sec = lo - f_lo * span / (f_hi - f_lo);
                        let guard = 0.05 * span;
                        sec.clamp(lo + guard, hi - guard)
                    } else {
                        0.5 * (lo + hi)
                    };
                    let eval_m = eval_outer(mid);
                    cur_ph = mid;
                    cur_h = eval_m.1;
                    cur_part = eval_m.2;
                    if eval_m.0.abs() < 1.0e-14 || span < 1.0e-10 {
                        break;
                    }
                    if eval_m.0 < 0.0 {
                        lo = mid;
                        f_lo = eval_m.0;
                    } else {
                        hi = mid;
                        f_hi = eval_m.0;
                    }
                }
                (cur_ph, cur_h, cur_part)
            } else {
                (center, eval_c.1, eval_c.2)
            }
        };

        ph_root = solved_ph;
        last_g2 = g2;
        last_k1p = k1p;
        last_k2p = k2p;
        last_part = part_at_root;

        let (_, aq_ca, aq_mg, aq_nak, ..) = part_at_root;
        let hco3 = co2_aq * (k1p / h_at_root);
        let co3 = co2_aq * (k1p * k2p / (h_at_root * h_at_root));
        let al_spec =
            al_hydrolysis_speciation_fast(h_at_root, ksp_gb_over_g3, config.soil.al_cap_mol_l);
        let new_is = (0.5
            * (4.0 * aq_ca
                + 4.0 * aq_mg
                + aq_nak
                + acid_conc
                + hco3
                + 4.0 * co3
                + 9.0 * al_spec.al3_mol_l))
            .clamp(1.0e-5, 0.5);
        let converged = (new_is - ionic_strength).abs() < 1.0e-8;
        ionic_strength = new_is;
        if converged {
            break;
        }
    }

    let h = (-ph_root * std::f64::consts::LN_10).exp();
    let (_, aq_ca, aq_mg, aq_nak, f_ca, f_mg, f_nak, f_al, f_h) = last_part;
    let hco3 = co2_aq * (last_k1p / h);
    let co3 = co2_aq * (last_k1p * last_k2p / (h * h));
    let dic_mol_l = co2_aq + hco3 + co3;
    let omega_calcite = (last_g2 * aq_ca) * (last_g2 * co3) / ksp_calcite(tk);

    ExchangeSolveOutput {
        ph: ph_root,
        dic_mol_l,
        omega_calcite,
        aq_ca_mol_l: aq_ca,
        aq_mg_mol_l: aq_mg,
        aq_nak_mol_l: aq_nak,
        exch_ca_molc_m2: f_ca * cec_molc_m2,
        exch_mg_molc_m2: f_mg * cec_molc_m2,
        exch_nak_molc_m2: f_nak * cec_molc_m2,
        exch_al_molc_m2: f_al * cec_molc_m2,
        exch_h_molc_m2: f_h * cec_molc_m2,
    }
}

/// *In silico* laboratory 1:1 H2O (or optional `0.01 M CaCl2`) extraction soil pH (`soil_ph_lab`).
///
/// Mirrors SCEPTER `get_soilpH_time.py` in `O(1)` per layer using conserved aqueous+exchangeable pools
/// diluted to laboratory water `W_lab = water_ratio * rho_b * dz` at 25 °C and atmospheric `pCO2`.
pub fn compute_lab_soil_ph(
    config: &CdrConfig,
    texture: SoilTextureClass,
    layer_state: &ErwLayerState,
    aqueous: &AqueousLayerPools,
    layer_forcing: &SoilLayerForcing,
    atm_pco2_atm: f64,
) -> f64 {
    let w_lab = (config.soil.lab_ph_water_ratio
        * layer_forcing.bulk_density_kg_m3.max(100.0)
        * layer_forcing.dz_m.max(1.0e-4))
    .max(1.0e-3);
    let tot_ca = aqueous.ca_mol_m2
        + 0.5 * layer_state.exch_ca_molc_m2
        + config.soil.lab_ph_cacl2_mol_l.max(0.0) * w_lab;
    let tot_mg = aqueous.mg_mol_m2 + 0.5 * layer_state.exch_mg_molc_m2;
    let tot_nak = aqueous.nak_mol_m2 + layer_state.exch_nak_molc_m2;
    let tot_acid = aqueous.acid_mol_m2 + 2.0 * config.soil.lab_ph_cacl2_mol_l.max(0.0) * w_lab;

    solve_layer_cec_inner(
        config,
        texture,
        layer_state.cec_molc_m2,
        tot_ca,
        tot_mg,
        tot_nak,
        tot_acid,
        w_lab,
        TEMP_REF_K,
        atm_pco2_atm.max(1.0e-6),
        layer_state.beerling_ta_offset_mol_l,
        layer_state.soil_ph_lab,
    )
    .ph
}

impl ErwPatchState {
    /// Cold-start calibration from target initial `soil_ph_0[j]`, guaranteeing Control steady state.
    pub fn initialize_cold_start(
        config: &CdrConfig,
        n_minerals: usize,
        soil_ph_0: &[f64; SOIL_LAYERS],
        pco2_0: &[f64; SOIL_LAYERS],
        forcing: &SoilColumnForcing,
    ) -> Result<(Self, [AqueousLayerPools; SOIL_LAYERS])> {
        Self::initialize_cold_start_with_cec(config, n_minerals, soil_ph_0, pco2_0, forcing, None)
    }

    /// Cold-start calibration with optional spatially measured per-layer CEC overrides
    /// `[mol_c m-2]` (e.g., interpolated from SoilGrids v2 `cec * bdod * dz`).
    pub fn initialize_cold_start_with_cec(
        config: &CdrConfig,
        n_minerals: usize,
        soil_ph_0: &[f64; SOIL_LAYERS],
        pco2_0: &[f64; SOIL_LAYERS],
        forcing: &SoilColumnForcing,
        cec_override_molc_m2: Option<&[f64; SOIL_LAYERS]>,
    ) -> Result<(Self, [AqueousLayerPools; SOIL_LAYERS])> {
        ensure!(n_minerals >= 1, "n_minerals must be >= 1");
        let n_bins_total = n_minerals * config.feedstock.n_bins;

        let mut layers = Vec::with_capacity(SOIL_LAYERS);
        let mut aqueous = [AqueousLayerPools::default(); SOIL_LAYERS];
        let mut baseline_soil_ph_pw = [config.soil.default_soil_ph; SOIL_LAYERS];
        let mut baseline_divalent_mol_l = [0.0_f64; SOIL_LAYERS];
        let mut eq_conc = [[0.0_f64; 6]; SOIL_LAYERS];
        let mut wliq_eq_layers = [0.1_f64; SOIL_LAYERS];

        for j in 0..SOIL_LAYERS {
            let lf = &forcing.layers[j];
            let wliq_eq = lf.wliq_kg_m2.max(0.1);
            let wliq_actual = if lf.wliq_kg_m2 > 1.0e-6 {
                lf.wliq_kg_m2
            } else {
                0.0
            };
            wliq_eq_layers[j] = wliq_eq;
            let tk = lf.temp_k.clamp(250.0, 350.0);
            let cec = cec_override_molc_m2
                .and_then(|ov| ov.get(j).copied())
                .filter(|v| v.is_finite() && *v > 0.0)
                .unwrap_or_else(|| estimate_layer_cec_molc_m2(lf));
            let ph0 = soil_ph_0[j].clamp(2.5, 10.5);
            let h0 = 10.0_f64.powf(-ph0);
            let sel = ProtonSelectivity::from_config(config, forcing.texture_class);

            // Background porewater cation guess (raised if alkaline TA requires more Ca).
            let mut aq_ca = 5.0e-4_f64;
            let aq_mg = 2.0e-4_f64;
            let aq_nak = 3.0e-4_f64;

            // Converge background ionic strength self-consistently so cold start is an exact fixed point.
            let mut is0 = 2.5e-3_f64;
            let mut aq_acid = 0.0_f64;
            let mut ta_carb_0 = 0.0_f64;
            for _ in 0..5 {
                let (k1p, k2p, kwp, g1, _) = mixed_carbonate_constants(tk, is0);
                let co2_aq = kh_co2(tk) * pco2_0[j].max(1.0e-6);
                ta_carb_0 = open_system_ta(h0, co2_aq, k1p, k2p, kwp, g1);
                let al_spec_0 = al_hydrolysis_speciation(h0, tk, is0, config.soil.al_cap_mol_l);
                let min_ca = (0.5
                    * (ta_carb_0 - al_spec_0.al_charge_eq_l - 2.0 * aq_mg - aq_nak + 1.0e-5))
                    .max(5.0e-4);
                aq_ca = aq_ca.max(min_ca);
                aq_acid = (2.0 * aq_ca + 2.0 * aq_mg + aq_nak + al_spec_0.al_charge_eq_l
                    - ta_carb_0)
                    .max(0.0);
                let hco3_0 = co2_aq * (k1p / h0);
                let co3_0 = co2_aq * (k1p * k2p / (h0 * h0));
                is0 = (0.5
                    * (4.0 * aq_ca
                        + 4.0 * aq_mg
                        + aq_nak
                        + aq_acid
                        + hco3_0
                        + 4.0 * co3_0
                        + 9.0 * al_spec_0.al3_mol_l))
                    .clamp(1.0e-5, 0.5);
            }

            // Solve exchangeable occupancies at fixed aqueous base cation concentrations (so N_i = W*m_i + exch_i/z_i).
            let k_ca = 10.0_f64.powf(sel.log10_k_ca_h);
            let k_mg = 10.0_f64.powf(sel.log10_k_mg_h);
            let k_nak = 10.0_f64.powf(sel.log10_k_nak_h);
            let k_al = 10.0_f64.powf(sel.log10_k_al_h);
            let cg1 = davies_gamma(1, is0, tk);
            let cg2 = davies_gamma(2, is0, tk);
            let cg3 = davies_gamma(3, is0, tk);
            let a_al3 =
                cg3 * al_hydrolysis_speciation(h0, tk, is0, config.soil.al_cap_mol_l).al3_mol_l;
            let const_chg = sel.alpha >= 50.0 || sel.alpha <= 0.0;

            let eval_site_fixed_aq = |fh: f64| -> (f64, f64, f64, f64, f64) {
                let gs = if const_chg {
                    1.0
                } else {
                    10.0_f64.powf(sel.alpha * fh)
                };
                let r = (fh * gs) / h0;
                let f_ca = k_ca * cg2 * aq_ca * r * r;
                let f_mg = k_mg * cg2 * aq_mg * r * r;
                let f_nak = k_nak * cg1 * aq_nak * r;
                let f_al = k_al * a_al3 * r * r * r;
                (
                    fh + f_ca + f_mg + f_nak + f_al - 1.0,
                    f_ca,
                    f_mg,
                    f_nak,
                    f_al,
                )
            };

            let mut lo = 1.0e-11_f64;
            let mut hi = 1.0_f64;
            let mut fh0 = 0.5;
            if eval_site_fixed_aq(lo).0 >= 0.0 {
                fh0 = lo;
            } else {
                for _ in 0..64 {
                    let mid = 0.5 * (lo + hi);
                    let f = eval_site_fixed_aq(mid).0;
                    if f.abs() < 1.0e-13 || (hi - lo) < 1.0e-12 {
                        fh0 = mid;
                        break;
                    }
                    if f < 0.0 {
                        lo = mid;
                    } else {
                        hi = mid;
                    }
                    fh0 = 0.5 * (lo + hi);
                }
            }
            let (_, f_ca, f_mg, f_nak, f_al) = eval_site_fixed_aq(fh0);
            let f_h = (1.0 - f_ca - f_mg - f_nak - f_al).max(0.0);

            let (exch_ca, exch_mg, exch_nak, exch_al, exch_h, ta_offset) =
                if config.soil.buffer_mode == BufferMode::BeerlingLogistic {
                    let ph_max = solve_open(
                        CarbonateInput {
                            temp_k: tk,
                            ta_mol_l: 0.1,
                            ca_mol_l: aq_ca,
                            ionic_strength: 0.1,
                        },
                        pco2_0[j],
                    )
                    .ph;
                    let ratio = ((ph0 - 1.0) / (ph_max - 1.0).max(0.1)).clamp(0.01, 0.99);
                    let ta_buf_0 = -0.0266 * (1.0 / ratio - 1.0).ln();
                    let ta0 = 2.0 * aq_ca + 2.0 * aq_mg + aq_nak - aq_acid;
                    (0.0, 0.0, 0.0, 0.0, 0.0, ta0 - ta_buf_0)
                } else {
                    (
                        f_ca * cec,
                        f_mg * cec,
                        f_nak * cec,
                        f_al * cec,
                        f_h * cec,
                        0.0,
                    )
                };

            let carb = solve_open(
                CarbonateInput {
                    temp_k: tk,
                    ta_mol_l: ta_carb_0,
                    ca_mol_l: aq_ca,
                    ionic_strength: is0,
                },
                pco2_0[j],
            );

            let eq_aq = AqueousLayerPools {
                ca_mol_m2: aq_ca * wliq_eq,
                mg_mol_m2: aq_mg * wliq_eq,
                nak_mol_m2: aq_nak * wliq_eq,
                acid_mol_m2: aq_acid * wliq_eq,
                dic_mol_m2: carb.dic_mol_l * wliq_eq,
                si_mol_m2: 1.0e-5 * wliq_eq,
            };

            let mut layer_state = ErwLayerState {
                soil_ph_pw: ph0,
                soil_ph_lab: ph0,
                pco2_atm: pco2_0[j],
                cec_molc_m2: cec,
                appelo_alpha: config.soil.appelo_alpha,
                exch_ca_molc_m2: exch_ca,
                exch_mg_molc_m2: exch_mg,
                exch_nak_molc_m2: exch_nak,
                exch_al_molc_m2: exch_al,
                exch_h_molc_m2: exch_h,
                soil_sic_mol_m2: 0.0,
                soil_amsi_mol_m2: 0.0,
                beerling_ta_offset_mol_l: ta_offset,
                bins: vec![PsdBinState::default(); n_bins_total],
            };

            // Re-solve once for exact fixed-point initialization and compute baseline lab pH.
            let eq = solve_layer_cec_inner(
                config,
                forcing.texture_class,
                layer_state.cec_molc_m2,
                eq_aq.ca_mol_m2 + 0.5 * layer_state.exch_ca_molc_m2,
                eq_aq.mg_mol_m2 + 0.5 * layer_state.exch_mg_molc_m2,
                eq_aq.nak_mol_m2 + layer_state.exch_nak_molc_m2,
                eq_aq.acid_mol_m2,
                wliq_eq,
                tk,
                pco2_0[j],
                layer_state.beerling_ta_offset_mol_l,
                ph0,
            );
            eq_conc[j] = [
                eq.aq_ca_mol_l,
                eq.aq_mg_mol_l,
                eq.aq_nak_mol_l,
                aq_acid,
                eq.dic_mol_l,
                1.0e-5,
            ];
            aqueous[j] = if wliq_actual > 0.0 {
                AqueousLayerPools {
                    ca_mol_m2: eq.aq_ca_mol_l * wliq_actual,
                    mg_mol_m2: eq.aq_mg_mol_l * wliq_actual,
                    nak_mol_m2: eq.aq_nak_mol_l * wliq_actual,
                    acid_mol_m2: aq_acid * wliq_actual,
                    dic_mol_m2: eq.dic_mol_l * wliq_actual,
                    si_mol_m2: 1.0e-5 * wliq_actual,
                }
            } else {
                AqueousLayerPools::default()
            };
            layer_state.exch_ca_molc_m2 = eq.exch_ca_molc_m2;
            layer_state.exch_mg_molc_m2 = eq.exch_mg_molc_m2;
            layer_state.exch_nak_molc_m2 = eq.exch_nak_molc_m2;
            layer_state.exch_al_molc_m2 = eq.exch_al_molc_m2;
            layer_state.exch_h_molc_m2 = eq.exch_h_molc_m2;
            layer_state.soil_ph_pw = eq.ph;
            baseline_soil_ph_pw[j] = eq.ph;
            baseline_divalent_mol_l[j] = (eq.aq_ca_mol_l + eq.aq_mg_mol_l).max(0.0);
            layer_state.soil_ph_lab = compute_lab_soil_ph(
                config,
                forcing.texture_class,
                &layer_state,
                &aqueous[j],
                lf,
                forcing.atm_pco2_atm,
            );

            layers.push(layer_state);
        }

        let mut wliq_actual_total = 0.0_f64;
        let mut solute_actual_total = [0.0_f64; 6];
        for (j, aq) in aqueous.iter().enumerate() {
            let wliq_actual = forcing.layers[j].wliq_kg_m2;
            if wliq_actual > 1.0e-6 {
                wliq_actual_total += wliq_actual;
                let arr = aq.to_array();
                for k in 0..6 {
                    solute_actual_total[k] += arr[k].max(0.0);
                }
            }
        }
        let baseline_aq_conc_mol_l = if wliq_actual_total > 1.0e-6 {
            std::array::from_fn(|k| solute_actual_total[k] / wliq_actual_total)
        } else {
            let w_eq_sum: f64 = wliq_eq_layers.iter().sum();
            std::array::from_fn(|k| {
                let weighted: f64 = (0..SOIL_LAYERS)
                    .map(|j| eq_conc[j][k].max(0.0) * wliq_eq_layers[j])
                    .sum();
                weighted / w_eq_sum.max(1.0e-6)
            })
        };

        Ok((
            Self {
                layers,
                applied_rock_cum_kg_m2: 0.0,
                dissolved_rock_cum_kg_m2: 0.0,
                cdr_soil_cum_mol_m2: 0.0,
                baseline_soil_ph_pw,
                baseline_divalent_mol_l,
                baseline_aq_conc_mol_l,
                last_bgc_diag: super::BgcCdrDiagnostics::new(SOIL_LAYERS),
                last_fluxes: ErwStepFluxes::default(),
            },
            aqueous,
        ))
    }
}

/// Apply basalt feedstock (`kg m-2`) uniformly across `[0, tillage_depth_m]` into layer PSD bins.
pub fn apply_rock_to_column(
    state: &mut ErwPatchState,
    layer_dz: &[f64; SOIL_LAYERS],
    tillage_depth_m: f64,
    rate_kg_m2: f64,
    minerals: &[(MineralSpec, f64)],
    psd_template: &[(f64, f64)],
) {
    if rate_kg_m2 <= 0.0 || tillage_depth_m <= 0.0 {
        return;
    }
    let n_bins = psd_template.len();
    let mut z_top = 0.0;
    for (j, layer) in state.layers.iter_mut().enumerate() {
        let z_bot = z_top + layer_dz[j];
        let overlap = (z_bot.min(tillage_depth_m) - z_top).max(0.0);
        z_top = z_bot;
        if overlap <= 0.0 {
            continue;
        }
        let layer_rock_kg = rate_kg_m2 * (overlap / tillage_depth_m);
        for (m_idx, (spec, min_frac)) in minerals.iter().enumerate() {
            for (b_idx, &(r0, bin_frac)) in psd_template.iter().enumerate() {
                let dm = layer_rock_kg * min_frac * bin_frac;
                if dm <= 0.0 || r0 <= 0.0 {
                    continue;
                }
                let idx = m_idx * n_bins + b_idx;
                let bin = &mut layer.bins[idx];
                let d_count =
                    dm / ((4.0 / 3.0) * std::f64::consts::PI * r0.powi(3) * spec.density_kg_m3);
                if bin.mass_kg_m2 <= 0.0 || bin.count_per_m2 <= 0.0 {
                    bin.radius_m = r0;
                    bin.count_per_m2 = d_count;
                    bin.mass_kg_m2 = dm;
                } else {
                    // Volume-conserving merge when re-applying over residual grains.
                    let new_mass = bin.mass_kg_m2 + dm;
                    let new_count = bin.count_per_m2 + d_count;
                    let r_eq = (new_mass
                        / ((4.0 / 3.0) * std::f64::consts::PI * spec.density_kg_m3 * new_count))
                        .cbrt();
                    bin.radius_m = r_eq;
                    bin.count_per_m2 = new_count;
                    bin.mass_kg_m2 = new_mass;
                }
            }
        }
    }
    state.applied_rock_cum_kg_m2 += rate_kg_m2;
}

/// Advance 10-layer soil ERW chemistry by one physical timestep (`forcing.dt_s`).
pub fn soil_step(
    state: &mut ErwPatchState,
    aqueous: &mut [AqueousLayerPools; SOIL_LAYERS],
    config: &CdrConfig,
    minerals: &[(MineralSpec, f64)],
    psd_template: &[(f64, f64)],
    forcing: &SoilColumnForcing,
) -> Result<ErwStepFluxes> {
    ensure!(
        state.layers.len() == SOIL_LAYERS,
        "expected {SOIL_LAYERS} soil layers"
    );
    ensure!(forcing.dt_s > 0.0, "dt_s must be positive");
    let expected_bins = minerals.len().saturating_mul(psd_template.len());
    for (j, layer) in state.layers.iter().enumerate() {
        ensure!(
            layer.bins.len() == expected_bins,
            "ERW layer {j} has {} PSD bins, expected {} minerals x {} bins = {expected_bins}",
            layer.bins.len(),
            minerals.len(),
            psd_template.len()
        );
    }

    let layer_dz: [f64; SOIL_LAYERS] = std::array::from_fn(|j| forcing.layers[j].dz_m);
    if forcing.rock_apply_kg_m2 > 0.0 {
        apply_rock_to_column(
            state,
            &layer_dz,
            config.application.tillage_depth_m,
            forcing.rock_apply_kg_m2,
            minerals,
            psd_template,
        );
    }

    let pco2_profile = solve_soil_pco2_profile(
        &forcing.layers,
        forcing.atm_pco2_atm,
        Some(forcing.npp_gc_m2_yr),
    );
    let e_bio = if config.soil.enable_biotic_enhancement {
        biotic_npp_factor(forcing.npp_gc_m2_yr, forcing.is_woody)
    } else {
        1.0
    };

    let n_bins = psd_template.len();

    let mut total_diss_kg = 0.0;
    let mut total_sic_precip_mol = 0.0;
    let mut total_amsi_precip_mol = 0.0;
    let mut total_nitrif_acid_molc = 0.0;
    let mut total_cdr_mol = 0.0;
    let mut total_mass_err = 0.0;
    let mut total_cation_err_eq = 0.0;

    for j in 0..SOIL_LAYERS {
        let lf = &forcing.layers[j];
        let ls = &mut state.layers[j];
        let aq = &mut aqueous[j];
        ls.pco2_atm = pco2_profile[j];

        let mass_start = ls.total_rock_mass_kg_m2();
        let dic_start = aq.dic_mol_m2;
        let sic_start = ls.soil_sic_mol_m2;
        let eq_cations_start = (2.0 * aq.ca_mol_m2 + ls.exch_ca_molc_m2)
            + (2.0 * aq.mg_mol_m2 + ls.exch_mg_molc_m2)
            + (aq.nak_mol_m2 + ls.exch_nak_molc_m2);

        let wliq = lf.wliq_kg_m2;
        let frozen = lf.temp_k <= 273.15 || wliq <= 1.0e-6;
        if frozen {
            ls.soil_ph_lab = compute_lab_soil_ph(
                config,
                forcing.texture_class,
                ls,
                aq,
                lf,
                forcing.atm_pco2_atm,
            );
            continue;
        }

        let sat = ((wliq / WATER_DENSITY_KG_M3) / (lf.theta_sat.max(0.05) * lf.dz_m.max(1.0e-4)))
            .clamp(0.0, 1.0);

        let nit_acid_layer_molc = config.soil.nitrification_acid_stoich
            * (lf.f_nit_g_m3_s.max(0.0) * lf.dz_m * forcing.dt_s / 14.0067);
        total_nitrif_acid_molc += nit_acid_layer_molc;

        // Fast path when no undissolved feedstock grains remain in this layer:
        // skip substep probing, wetting factor, and all mineral dissolution loops.
        let has_rock = ls
            .bins
            .iter()
            .any(|b| b.mass_kg_m2 > 0.0 && b.radius_m > 0.0 && b.count_per_m2 > 0.0);
        let n_substeps = if has_rock {
            compute_substeps(ls, config, minerals, n_bins, lf, sat, e_bio, forcing.dt_s)
        } else {
            1
        };
        let dt_sub = forcing.dt_s / n_substeps as f64;
        let acid_sub = nit_acid_layer_molc / n_substeps as f64;

        let mut diss_mass_layer = 0.0;
        let mut diss_calcite_moles_layer = 0.0;
        let mut diss_eq_cations_layer = 0.0;
        let mut amsi_net_layer = 0.0;

        for _sub in 0..n_substeps {
            aq.acid_mol_m2 += acid_sub;

            if has_rock {
                // Collect wetted fraction for active grains in this layer.
                let wet_f = match config.soil.wetting_mode {
                    WettingMode::PowerLaw => sat.powf(config.soil.moisture_exponent),
                    WettingMode::PoreScaleAnand => {
                        if ls.bins.len() <= 128 {
                            let mut diams_buf = [0.0_f64; 128];
                            let mut area_w_buf = [0.0_f64; 128];
                            let mut count = 0usize;
                            for b in &ls.bins {
                                if b.mass_kg_m2 > 0.0 && b.radius_m > 0.0 && b.count_per_m2 > 0.0 {
                                    let d = 2.0 * b.radius_m;
                                    diams_buf[count] = d;
                                    area_w_buf[count] = b.count_per_m2 * d * d;
                                    count += 1;
                                }
                            }
                            pore_scale_wetting_factor(
                                sat,
                                lf.bsw,
                                lf.psi_s_cm,
                                &diams_buf[..count],
                                &area_w_buf[..count],
                                config.soil.pore_mixing_alpha,
                            )
                        } else {
                            let mut diams = Vec::with_capacity(ls.bins.len());
                            let mut area_w = Vec::with_capacity(ls.bins.len());
                            for b in &ls.bins {
                                if b.mass_kg_m2 > 0.0 && b.radius_m > 0.0 && b.count_per_m2 > 0.0 {
                                    let d = 2.0 * b.radius_m;
                                    diams.push(d);
                                    area_w.push(b.count_per_m2 * d * d);
                                }
                            }
                            pore_scale_wetting_factor(
                                sat,
                                lf.bsw,
                                lf.psi_s_cm,
                                &diams,
                                &area_w,
                                config.soil.pore_mixing_alpha,
                            )
                        }
                    }
                };

                let ca_l = aq.ca_mol_m2 / wliq;
                let mg_l = aq.mg_mol_m2 / wliq;
                let nak_l = aq.nak_mol_m2 / wliq;
                let si_l = aq.si_mol_m2 / wliq;
                let h_act = (-ls.soil_ph_pw * std::f64::consts::LN_10).exp();
                let is_est = aq.ionic_strength(wliq, ca_l + mg_l, 0.0);
                let k1_k2 = mixed_carbonate_constants(lf.temp_k, is_est);
                let co2_aq = kh_co2(lf.temp_k) * ls.pco2_atm;
                let co3_l = co2_aq * (k1_k2.0 * k1_k2.1 / (h_act * h_act));
                let al3_l =
                    al_hydrolysis_speciation(h_act, lf.temp_k, is_est, config.soil.al_cap_mol_l)
                        .al3_mol_l;

                for (m_idx, (spec, _)) in minerals.iter().enumerate() {
                    let omega = mineral_omega(
                        spec,
                        ca_l,
                        mg_l,
                        nak_l,
                        si_l,
                        h_act,
                        co3_l,
                        lf.temp_k,
                        is_est,
                        config.soil.al_cap_mol_l,
                    );
                    let rate = mineral_dissolution_rate_m_s(
                        spec,
                        lf.temp_k,
                        h_act,
                        ls.pco2_atm,
                        wet_f,
                        omega,
                        al3_l,
                        config.feedstock.field_factor,
                        e_bio,
                        config.soil.enable_al_inhibition,
                    );
                    if rate <= 0.0 {
                        continue;
                    }
                    let mut m_diss_kg = 0.0;
                    for b_idx in 0..n_bins {
                        let bin = &mut ls.bins[m_idx * n_bins + b_idx];
                        m_diss_kg += shrink_psd_bin(
                            bin,
                            rate,
                            dt_sub,
                            spec.density_kg_m3,
                            config.feedstock.fractal_dim,
                        );
                    }
                    if m_diss_kg > 0.0 {
                        diss_mass_layer += m_diss_kg;
                        let mols = (m_diss_kg * 1.0e3) / spec.molar_mass_g_mol;
                        aq.ca_mol_m2 += mols * spec.stoich_ca;
                        aq.mg_mol_m2 += mols * spec.stoich_mg;
                        aq.nak_mol_m2 += mols * spec.stoich_nak;
                        aq.si_mol_m2 += mols * spec.stoich_si;
                        aq.dic_mol_m2 += mols * spec.stoich_c;
                        if spec.name.eq_ignore_ascii_case("Calcite") {
                            diss_calcite_moles_layer += mols * spec.stoich_c;
                        }
                        diss_eq_cations_layer +=
                            mols * (2.0 * spec.stoich_ca + 2.0 * spec.stoich_mg + spec.stoich_nak);
                    }
                }
            }

            // Equilibrate CEC + open carbonate.
            let is_hint = aq.ionic_strength(wliq, (aq.ca_mol_m2 + aq.mg_mol_m2) / wliq, 0.0);
            let mut eq = solve_layer_cec_inner_with_is_hint(
                config,
                forcing.texture_class,
                ls.cec_molc_m2,
                aq.ca_mol_m2 + 0.5 * ls.exch_ca_molc_m2,
                aq.mg_mol_m2 + 0.5 * ls.exch_mg_molc_m2,
                aq.nak_mol_m2 + ls.exch_nak_molc_m2,
                aq.acid_mol_m2,
                wliq,
                lf.temp_k,
                ls.pco2_atm,
                ls.beerling_ta_offset_mol_l,
                ls.soil_ph_pw,
                Some(is_hint),
            );
            // Positive transfer precipitates SIC. A negative one re-dissolves it.
            let avail = eq.aq_ca_mol_l.min(eq.dic_mol_l) * wliq;
            let transfer = if eq.omega_calcite > 1.0 {
                if config.soil.calcite_fast_eq {
                    0.5 * avail * (1.0 - eq.omega_calcite.recip())
                } else {
                    (R_CACO3_PRECIP_MOL_M3_S
                        * (wliq / WATER_DENSITY_KG_M3)
                        * (eq.omega_calcite - 1.0)
                        * dt_sub)
                        .min(avail)
                }
            } else {
                -(sat * ls.soil_sic_mol_m2 * (1.0 - eq.omega_calcite) * dt_sub / TAU_CACO3_DISS_S)
                    .min(ls.soil_sic_mol_m2)
            };
            if transfer != 0.0 {
                let trial = |amount: f64| {
                    let ca = eq.aq_ca_mol_l * wliq - amount;
                    let mg = eq.aq_mg_mol_l * wliq;
                    let ions = AqueousLayerPools {
                        ca_mol_m2: ca,
                        mg_mol_m2: mg,
                        nak_mol_m2: eq.aq_nak_mol_l * wliq,
                        ..*aq
                    };
                    solve_layer_cec_inner_with_is_hint(
                        config,
                        forcing.texture_class,
                        ls.cec_molc_m2,
                        ca + 0.5 * eq.exch_ca_molc_m2,
                        mg + 0.5 * eq.exch_mg_molc_m2,
                        ions.nak_mol_m2 + eq.exch_nak_molc_m2,
                        aq.acid_mol_m2,
                        wliq,
                        lf.temp_k,
                        ls.pco2_atm,
                        ls.beerling_ta_offset_mol_l,
                        eq.ph,
                        Some(ions.ionic_strength(wliq, (ca + mg) / wliq, 0.0)),
                    )
                };
                // Only bracket the equilibrium boundary if the kinetic step crosses it.
                let mut candidate = trial(transfer);
                let mut amount = transfer;
                if (candidate.omega_calcite - 1.0) * transfer < 0.0 {
                    let mut high = transfer;
                    amount = 0.0;
                    candidate = eq;
                    for _ in 0..24 {
                        let mid = 0.5 * (amount + high);
                        let probe = trial(mid);
                        if (probe.omega_calcite - 1.0) * transfer >= 0.0 {
                            amount = mid;
                            candidate = probe;
                        } else {
                            high = mid;
                        }
                    }
                }
                ls.soil_sic_mol_m2 += amount;
                eq = candidate;
            }
            aq.ca_mol_m2 = eq.aq_ca_mol_l * wliq;
            aq.mg_mol_m2 = eq.aq_mg_mol_l * wliq;
            aq.nak_mol_m2 = eq.aq_nak_mol_l * wliq;
            aq.dic_mol_m2 = eq.dic_mol_l * wliq;
            ls.exch_ca_molc_m2 = eq.exch_ca_molc_m2;
            ls.exch_mg_molc_m2 = eq.exch_mg_molc_m2;
            ls.exch_nak_molc_m2 = eq.exch_nak_molc_m2;
            ls.exch_al_molc_m2 = eq.exch_al_molc_m2;
            ls.exch_h_molc_m2 = eq.exch_h_molc_m2;
            ls.soil_ph_pw = eq.ph;

            // Secondary amorphous silica sink (`soil_amsi_mol_m2`).
            if config.soil.enable_secondary_amsi {
                let k_amsi_eq = ksp_amorphous_silica(lf.temp_k);
                let si_conc = aq.si_mol_m2 / wliq;
                let omega_amsi = si_conc / k_amsi_eq;
                let k_amsi_kin = 10.0_f64.powf(-12.23)
                    * (-74.5 / GAS_CONSTANT_KJ_MOL_K * (1.0 / lf.temp_k - 1.0 / TEMP_REF_K)).exp();
                let area_eff = 1.0e5 * lf.dz_m;
                if omega_amsi > 1.0 {
                    let excess_si = (aq.si_mol_m2 - k_amsi_eq * wliq).max(0.0);
                    let d_amsi =
                        (k_amsi_kin * area_eff * (omega_amsi - 1.0) * dt_sub).min(excess_si);
                    aq.si_mol_m2 -= d_amsi;
                    ls.soil_amsi_mol_m2 += d_amsi;
                    amsi_net_layer += d_amsi;
                } else if omega_amsi < 1.0 && ls.soil_amsi_mol_m2 > 0.0 {
                    let deficit_si = (k_amsi_eq * wliq - aq.si_mol_m2).max(0.0);
                    let d_diss = (k_amsi_kin * area_eff * (1.0 - omega_amsi) * dt_sub)
                        .min(ls.soil_amsi_mol_m2)
                        .min(deficit_si);
                    ls.soil_amsi_mol_m2 -= d_diss;
                    aq.si_mol_m2 += d_diss;
                    amsi_net_layer -= d_diss;
                }
            }
        }

        // Update diagnostic 1:1 H2O / CaCl2 laboratory pH after chemistry step.
        ls.soil_ph_lab = compute_lab_soil_ph(
            config,
            forcing.texture_class,
            ls,
            aq,
            lf,
            forcing.atm_pco2_atm,
        );

        let mass_end = ls.total_rock_mass_kg_m2();
        let delta_sic = ls.soil_sic_mol_m2 - sic_start;
        let delta_dic = aq.dic_mol_m2 - dic_start;
        let eq_cations_end = (2.0 * aq.ca_mol_m2 + ls.exch_ca_molc_m2)
            + (2.0 * aq.mg_mol_m2 + ls.exch_mg_molc_m2)
            + (aq.nak_mol_m2 + ls.exch_nak_molc_m2);

        total_diss_kg += diss_mass_layer;
        total_sic_precip_mol += delta_sic;
        total_amsi_precip_mol += amsi_net_layer;
        total_cdr_mol += delta_dic + delta_sic - diss_calcite_moles_layer;
        total_mass_err += (mass_end - mass_start + diss_mass_layer).abs();
        total_cation_err_eq +=
            ((eq_cations_end - eq_cations_start) - diss_eq_cations_layer + 2.0 * delta_sic).abs();
    }

    state.dissolved_rock_cum_kg_m2 += total_diss_kg;
    state.cdr_soil_cum_mol_m2 += total_cdr_mol;

    let fluxes = ErwStepFluxes {
        dissolution_kg_m2_s: total_diss_kg / forcing.dt_s,
        cdr_soil_mol_m2_s: total_cdr_mol / forcing.dt_s,
        sic_precip_mol_m2_s: total_sic_precip_mol / forcing.dt_s,
        amsi_precip_mol_m2_s: total_amsi_precip_mol / forcing.dt_s,
        nitrif_acid_molc_m2_s: total_nitrif_acid_molc / forcing.dt_s,
        mass_balance_err_kg_m2: total_mass_err,
        cation_balance_err_molc_m2: total_cation_err_eq,
    };
    state.last_fluxes = fluxes.clone();

    Ok(fluxes)
}

#[allow(clippy::too_many_arguments)]
fn compute_substeps(
    ls: &ErwLayerState,
    config: &CdrConfig,
    minerals: &[(MineralSpec, f64)],
    n_bins: usize,
    lf: &SoilLayerForcing,
    sat: f64,
    e_bio: f64,
    dt_s: f64,
) -> usize {
    let h_act = 10.0_f64.powf(-ls.soil_ph_pw);
    let mut max_frac_loss = 0.0_f64;

    for (m_idx, (spec, _)) in minerals.iter().enumerate() {
        let rate = mineral_dissolution_rate_m_s(
            spec,
            lf.temp_k,
            h_act,
            ls.pco2_atm,
            sat.max(0.1),
            0.0,
            0.0,
            config.feedstock.field_factor,
            e_bio,
            false,
        );
        if rate <= 0.0 {
            continue;
        }
        let w_eff = rate * (1.0 / FRACTAL_ALPHA_M).powf(config.feedstock.fractal_dim);
        for b_idx in 0..n_bins {
            let bin = &ls.bins[m_idx * n_bins + b_idx];
            if bin.mass_kg_m2 <= 0.0 || bin.radius_m <= 0.0 {
                continue;
            }
            let r_shrink = w_eff * (bin.radius_m).powf(config.feedstock.fractal_dim) * dt_s;
            let frac = 1.0 - (1.0 - (r_shrink / bin.radius_m).min(1.0)).powi(3);
            max_frac_loss = max_frac_loss.max(frac);
        }
    }
    if max_frac_loss > 0.25 {
        let n = (max_frac_loss / 0.25).ceil() as usize;
        n.clamp(2, 16)
    } else {
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cdr::config::build_default_psd;

    fn test_soil_column() -> SoilColumnForcing {
        let dz = [
            0.0175, 0.0276, 0.0455, 0.0750, 0.1236, 0.2038, 0.3360, 0.5539, 0.9133, 1.1370,
        ];
        let layers = std::array::from_fn(|j| SoilLayerForcing {
            dz_m: dz[j],
            temp_k: 293.15,
            wliq_kg_m2: 0.25 * dz[j] * 1000.0,
            wice_kg_m2: 0.0,
            theta_sat: 0.45,
            bsw: 5.39,
            psi_s_cm: 35.6,
            bulk_density_kg_m3: 1350.0,
            clay_pct: 25.0,
            sand_pct: 35.0,
            om_density_kg_m3: if j < 3 { 25.0 } else { 5.0 },
            co2_resp_mol_m3_s: if j < 4 { 3.0e-6 } else { 5.0e-7 },
            f_nit_g_m3_s: 0.0,
        });
        SoilColumnForcing {
            dt_s: 86_400.0,
            atm_pco2_atm: 415.0e-6,
            npp_gc_m2_yr: 600.0,
            is_woody: false,
            rock_apply_kg_m2: 0.0,
            texture_class: SoilTextureClass::Loam,
            layers,
        }
    }

    #[test]
    fn shrink_psd_bin_is_step_invariant_and_matches_rk4() {
        let r0: f64 = 25.0e-6;
        let rho = 2710.0;
        let fd = 0.33;
        let rate = 1.0e-15; // m/s before fractal scaling
        let dt_year = 365.0 * 86_400.0;
        let m0 = (4.0 / 3.0) * std::f64::consts::PI * r0.powi(3) * rho * 1.0e9;

        let mut single = PsdBinState {
            radius_m: r0,
            count_per_m2: 1.0e9,
            mass_kg_m2: m0,
        };
        let mut daily = single;

        let dm_single = shrink_psd_bin(&mut single, rate, dt_year, rho, fd);
        let mut dm_daily = 0.0;
        for _ in 0..365 {
            dm_daily += shrink_psd_bin(&mut daily, rate, 86_400.0, rho, fd);
        }
        assert!((single.radius_m - daily.radius_m).abs() < 1.0e-12);
        assert!((dm_single - dm_daily).abs() < 1.0e-12 * m0);

        // Compare against high-order RK4 ODE integration of dr/dt = -rate * (r/alpha)^fd.
        let mut r_rk4 = r0;
        let n_rk = 2000;
        let h = dt_year / n_rk as f64;
        let drdt = |r: f64| -> f64 { -rate * (r.max(0.0) / FRACTAL_ALPHA_M).powf(fd) };
        for _ in 0..n_rk {
            let k1 = drdt(r_rk4);
            let k2 = drdt(r_rk4 + 0.5 * h * k1);
            let k3 = drdt(r_rk4 + 0.5 * h * k2);
            let k4 = drdt(r_rk4 + h * k3);
            r_rk4 = (r_rk4 + (h / 6.0) * (k1 + 2.0 * k2 + 2.0 * k3 + k4)).max(0.0);
        }
        assert!(
            (single.radius_m - r_rk4).abs() / r0 < 1.0e-6,
            "analytic={} rk4={}",
            single.radius_m,
            r_rk4
        );

        // Full exhaustion clamp check
        let mut tiny = PsdBinState {
            radius_m: 1.0e-7,
            count_per_m2: 1.0e12,
            mass_kg_m2: (4.0 / 3.0) * std::f64::consts::PI * (1.0e-7_f64).powi(3) * rho * 1.0e12,
        };
        let orig_mass = tiny.mass_kg_m2;
        let dm_ex = shrink_psd_bin(&mut tiny, 1.0e-6, 86_400.0, rho, fd);
        assert_eq!(tiny.radius_m, 0.0);
        assert_eq!(tiny.mass_kg_m2, 0.0);
        assert!((dm_ex - orig_mass).abs() < 1.0e-15);
    }

    #[test]
    fn pore_scale_wetting_is_monotone_and_below_linear_in_unsaturated_loam() {
        let psd = build_default_psd(100.0, 8).unwrap();
        let diams: Vec<f64> = psd.iter().map(|(r, _)| 2.0 * r).collect();
        let weights: Vec<f64> = psd.iter().map(|(r, f)| f / r).collect();

        let mut prev = 0.0;
        for step in 0..=10 {
            let s = step as f64 / 10.0;
            let wf = pore_scale_wetting_factor(s, 5.39, 35.6, &diams, &weights, 1.0);
            assert!(wf >= prev - 1.0e-12, "non-monotone at s={s}: {wf} < {prev}");
            assert!((0.0..=1.0).contains(&wf));
            prev = wf;
        }
        let wf_mid = pore_scale_wetting_factor(0.5, 5.39, 35.6, &diams, &weights, 1.0);
        assert!(
            wf_mid > 0.0 && wf_mid < 0.5,
            "expected 0 < wf(0.5) < 0.5, got {wf_mid}"
        );

        // Coarse sandy soil (d_max_pore ~ 246 um): ideal mixing wets smaller grains more than partial mixing.
        let wf_sand_ideal = pore_scale_wetting_factor(0.7, 4.05, 12.1, &diams, &weights, 1.0);
        let wf_sand_seg = pore_scale_wetting_factor(0.7, 4.05, 12.1, &diams, &weights, 0.7);
        assert!(
            wf_sand_ideal > wf_sand_seg,
            "ideal mix ({wf_sand_ideal}) should exceed segregated mix ({wf_sand_seg})"
        );
    }

    #[test]
    fn soil_pco2_profile_increases_with_depth_and_recovers_atm_when_zero() {
        let mut col = test_soil_column();
        let pco2 = solve_soil_pco2_profile(&col.layers, col.atm_pco2_atm, None);
        assert!(pco2[0] > col.atm_pco2_atm);
        for j in 1..SOIL_LAYERS {
            assert!(pco2[j] >= pco2[j - 1] - 1.0e-9);
        }

        for l in &mut col.layers {
            l.co2_resp_mol_m3_s = 0.0;
        }
        let pco2_zero = solve_soil_pco2_profile(&col.layers, col.atm_pco2_atm, None);
        for &p in &pco2_zero {
            assert!((p - col.atm_pco2_atm).abs() < 1.0e-10);
        }
    }

    #[test]
    fn control_run_stays_at_steady_state_and_lab_ph_exhibits_expected_offsets() {
        let cfg = CdrConfig::default();
        let minerals = cfg.resolve_minerals().unwrap();
        let psd = build_default_psd(cfg.feedstock.p80_um, cfg.feedstock.n_bins).unwrap();
        let col = test_soil_column();
        let pco2_0 = solve_soil_pco2_profile(&col.layers, col.atm_pco2_atm, None);
        let ph_0 = [5.6; SOIL_LAYERS];

        let (mut state, mut aq) =
            ErwPatchState::initialize_cold_start(&cfg, minerals.len(), &ph_0, &pco2_0, &col)
                .unwrap();
        assert!((state.layers[0].soil_ph_pw - 5.6).abs() < 1.0e-5);

        // Lab 1:1 H2O pH should exceed elevated-pCO2 in-situ pH_pw.
        let ph_pw_2 = state.layers[2].soil_ph_pw;
        let ph_lab_h2o_2 = state.layers[2].soil_ph_lab;
        assert!(
            ph_lab_h2o_2 > ph_pw_2 + 0.05 && ph_lab_h2o_2 < ph_pw_2 + 1.5,
            "ph_pw={ph_pw_2} ph_lab_h2o={ph_lab_h2o_2}"
        );

        // 0.01 M CaCl2 lab pH should be lower than 1:1 H2O lab pH due to Ca2+ displacing H+/Al.
        let mut cfg_cacl2 = cfg.clone();
        cfg_cacl2.soil.lab_ph_cacl2_mol_l = 0.01;
        let ph_lab_cacl2_2 = compute_lab_soil_ph(
            &cfg_cacl2,
            col.texture_class,
            &state.layers[2],
            &aq[2],
            &col.layers[2],
            col.atm_pco2_atm,
        );
        assert!(
            ph_lab_cacl2_2 < ph_lab_h2o_2 - 0.1,
            "expected 0.01 M CaCl2 pH ({ph_lab_cacl2_2}) < 1:1 H2O pH ({ph_lab_h2o_2})"
        );

        // Run 10 Control days with zero rock & zero acid: pH stays constant.
        for _ in 0..10 {
            let fluxes = soil_step(&mut state, &mut aq, &cfg, &minerals, &psd, &col).unwrap();
            assert!(fluxes.dissolution_kg_m2_s == 0.0);
        }
        assert!((state.layers[0].soil_ph_pw - 5.6).abs() < 1.0e-4);
    }

    #[test]
    fn appelo_cec_buffers_alkalinity_and_retains_exchangeable_ca() {
        let mut cfg = CdrConfig::default();
        cfg.soil.buffer_mode = BufferMode::CecAppelo;
        cfg.soil.appelo_alpha = 3.4;

        let col = test_soil_column();
        let pco2_0 = solve_soil_pco2_profile(&col.layers, col.atm_pco2_atm, None);
        let ph_0 = [4.3; SOIL_LAYERS];

        let (st_hi_cec, mut aq_hi) =
            ErwPatchState::initialize_cold_start(&cfg, 1, &ph_0, &pco2_0, &col).unwrap();
        let lf = &col.layers[2];

        // Compare high-OM soil CEC vs low-CEC control under identical Ca alkalinity pulse.
        let low_cec = 0.05;
        let pulse = 0.4; // mol Ca / m2 = 0.8 mol_c / m2
        aq_hi[2].ca_mol_m2 += pulse;

        let res_hi = solve_layer_cec_carbonate(
            &cfg,
            col.texture_class,
            st_hi_cec.layers[2].cec_molc_m2,
            aq_hi[2].ca_mol_m2 + 0.5 * st_hi_cec.layers[2].exch_ca_molc_m2,
            aq_hi[2].mg_mol_m2 + 0.5 * st_hi_cec.layers[2].exch_mg_molc_m2,
            aq_hi[2].nak_mol_m2 + st_hi_cec.layers[2].exch_nak_molc_m2,
            aq_hi[2].acid_mol_m2,
            lf.wliq_kg_m2,
            lf.temp_k,
            pco2_0[2],
            0.0,
        );

        let scale = low_cec / st_hi_cec.layers[2].cec_molc_m2;
        let aq_ca_base = aq_hi[2].ca_mol_m2 - pulse;
        let aq_mg_base = aq_hi[2].mg_mol_m2;
        let aq_nak_base = aq_hi[2].nak_mol_m2;
        let res_lo = solve_layer_cec_carbonate(
            &cfg,
            col.texture_class,
            low_cec,
            aq_ca_base + pulse + 0.5 * st_hi_cec.layers[2].exch_ca_molc_m2 * scale,
            aq_mg_base + 0.5 * st_hi_cec.layers[2].exch_mg_molc_m2 * scale,
            aq_nak_base + st_hi_cec.layers[2].exch_nak_molc_m2 * scale,
            aq_hi[2].acid_mol_m2,
            lf.wliq_kg_m2,
            lf.temp_k,
            pco2_0[2],
            0.0,
        );

        assert!(
            res_hi.0 > 4.3 && res_hi.0 < res_lo.0,
            "high-CEC Appelo buffering should temper pH rise: hi={} lo={}",
            res_hi.0,
            res_lo.0
        );
        // Exchangeable Ca2+ rises while exchangeable H+ desorbs.
        assert!(res_hi.6 > st_hi_cec.layers[2].exch_ca_molc_m2);
        assert!(res_hi.10 < st_hi_cec.layers[2].exch_h_molc_m2);
    }

    #[test]
    fn full_erw_column_conserves_mass_and_cations_across_all_buffer_modes() {
        for mode in [
            BufferMode::CecAppelo,
            BufferMode::CecGainesThomas,
            BufferMode::BeerlingLogistic,
        ] {
            for preset in ["Blue_Ridge_2_CaCO3", "US_Basalt_Avg"] {
                let mut cfg = CdrConfig {
                    enabled: true,
                    ..Default::default()
                };
                cfg.soil.buffer_mode = mode;
                cfg.feedstock.preset = Some(preset.to_string());
                cfg.feedstock.field_factor = 1.0;

                let minerals = cfg.resolve_minerals().unwrap();
                let psd = build_default_psd(cfg.feedstock.p80_um, cfg.feedstock.n_bins).unwrap();
                let mut col = test_soil_column();
                let pco2_0 = solve_soil_pco2_profile(&col.layers, col.atm_pco2_atm, None);
                let ph_0 = [5.4; SOIL_LAYERS];

                let (mut state, mut aq) = ErwPatchState::initialize_cold_start(
                    &cfg,
                    minerals.len(),
                    &ph_0,
                    &pco2_0,
                    &col,
                )
                .unwrap();

                // Apply 50 t/ha = 5.0 kg/m2 on day 0 and run 30 daily steps.
                for day in 0..30 {
                    col.rock_apply_kg_m2 = if day == 0 { 5.0 } else { 0.0 };
                    let fluxes =
                        soil_step(&mut state, &mut aq, &cfg, &minerals, &psd, &col).unwrap();
                    assert!(
                        fluxes.mass_balance_err_kg_m2 < 1.0e-12,
                        "{mode:?}/{preset} mass err={}",
                        fluxes.mass_balance_err_kg_m2
                    );
                    assert!(
                        fluxes.cation_balance_err_molc_m2 < 1.0e-10,
                        "{mode:?}/{preset} cation err={}",
                        fluxes.cation_balance_err_molc_m2
                    );
                    for layer_aq in &aq {
                        for v in layer_aq.to_array() {
                            assert!(v >= 0.0 && v.is_finite());
                        }
                    }
                }

                assert!(
                    state.dissolved_rock_cum_kg_m2 > 0.0,
                    "{mode:?}/{preset} expected dissolution > 0"
                );
                assert!(
                    state.layers[0].soil_ph_pw > 5.4,
                    "{mode:?}/{preset} expected pH rise from 5.4, got {}",
                    state.layers[0].soil_ph_pw
                );
                if preset == "US_Basalt_Avg" {
                    assert!(
                        state.cdr_soil_cum_mol_m2 > 0.0,
                        "{mode:?}/{preset} expected pure-silicate net soil CDR > 0, got {}",
                        state.cdr_soil_cum_mol_m2
                    );
                } else {
                    assert!(state.cdr_soil_cum_mol_m2.is_finite());
                }
            }
        }
    }

    #[test]
    fn logistic_carbonate_uses_buffered_ph() {
        let mut cfg = CdrConfig::default();
        cfg.soil.buffer_mode = BufferMode::BeerlingLogistic;
        let eq = solve_layer_cec_inner(
            &cfg,
            test_soil_column().texture_class,
            0.,
            0.001,
            0.,
            0.,
            0.,
            1.,
            298.15,
            0.004,
            0.002,
            f64::NAN,
        );
        let h = 10.0_f64.powf(-eq.ph);
        let (k1, k2, _, _, g2) = mixed_carbonate_constants(298.15, 0.002);
        let co2 = kh_co2(298.15) * 0.004;
        let co3 = co2 * k1 * k2 / h.powi(2);
        assert!((eq.dic_mol_l - co2 * (1. + k1 / h) - co3).abs() < 1e-12);
        assert!((eq.omega_calcite - g2 * g2 * 0.001 * co3 / ksp_calcite(298.15)).abs() < 1e-12);
    }

    #[test]
    fn secondary_calcite_and_amsi_conserve_stoichiometry() {
        let mut cfg = CdrConfig {
            enabled: true,
            ..Default::default()
        };
        cfg.soil.buffer_mode = BufferMode::CecAppelo;
        cfg.soil.calcite_fast_eq = true;
        cfg.soil.enable_secondary_amsi = true;
        cfg.feedstock.preset = Some("US_Basalt_Avg".to_string());

        let minerals = cfg.resolve_minerals().unwrap();
        let psd = build_default_psd(cfg.feedstock.p80_um, cfg.feedstock.n_bins).unwrap();
        let col = test_soil_column();
        let pco2_0 = solve_soil_pco2_profile(&col.layers, col.atm_pco2_atm, None);
        let ph_0 = [8.2; SOIL_LAYERS];

        let (mut state, mut aq) =
            ErwPatchState::initialize_cold_start(&cfg, minerals.len(), &ph_0, &pco2_0, &col)
                .unwrap();

        // Inject supersaturated Ca + DIC + excess Si into layer 0.
        aq[0].ca_mol_m2 += 0.08;
        aq[0].dic_mol_m2 += 0.04;
        aq[0].si_mol_m2 += 0.25;
        let si_before = aq[0].si_mol_m2;
        let mut kinetic = cfg.clone();
        kinetic.soil.calcite_fast_eq = false;
        let mut dry = col.clone();
        dry.layers[0].wliq_kg_m2 = 0.25;
        let mut dry_state = state.clone();
        let mut dissolved = aq;
        let check = soil_step(
            &mut dry_state,
            &mut dissolved,
            &kinetic,
            &minerals,
            &psd,
            &dry,
        )
        .unwrap();
        assert!(check.cation_balance_err_molc_m2.abs() < 1e-10);
        assert!(dry_state.layers[0].soil_sic_mol_m2 > 0.0);
        assert!(dissolved[0].ca_mol_m2 > 1e-9);

        let fluxes = soil_step(&mut state, &mut aq, &cfg, &minerals, &psd, &col).unwrap();
        assert!(fluxes.cation_balance_err_molc_m2 < 1.0e-10);
        assert!(
            state.layers[0].soil_sic_mol_m2 > 0.0,
            "expected calcite precipitation at pH 8.2"
        );
        assert!(
            state.layers[0].soil_amsi_mol_m2 > 0.0,
            "expected secondary amorphous silica precipitation"
        );
        // Si mass conservation: remaining dissolved + precipitated amsi == initial (plus trace mineral diss).
        assert!((aq[0].si_mol_m2 + state.layers[0].soil_amsi_mol_m2 - si_before).abs() < 1.0e-3);
    }

    #[test]
    fn cold_start_frozen_soil_has_zero_aqueous_pools_and_valid_cec_and_baseline() {
        let mut cfg = CdrConfig {
            enabled: true,
            ..Default::default()
        };
        cfg.soil.buffer_mode = BufferMode::CecAppelo;
        cfg.feedstock.preset = Some("US_Basalt_Avg".to_string());
        let minerals = cfg.resolve_minerals().unwrap();

        let mut col = test_soil_column();
        for lf in &mut col.layers {
            lf.temp_k = 258.0;
            lf.wliq_kg_m2 = 0.0;
            lf.wice_kg_m2 = 20.0;
        }
        let pco2_0 = solve_soil_pco2_profile(&col.layers, col.atm_pco2_atm, None);
        let ph_0 = [7.8; SOIL_LAYERS];

        let (state, aq) =
            ErwPatchState::initialize_cold_start(&cfg, minerals.len(), &ph_0, &pco2_0, &col)
                .unwrap();

        for layer_aq in &aq {
            for &val in &layer_aq.to_array() {
                assert_eq!(val, 0.0);
            }
        }
        for ls in &state.layers {
            assert!(ls.exch_ca_molc_m2 > 0.0);
            assert!(
                (ls.soil_ph_pw - 7.8).abs() < 0.05,
                "soil_ph_pw={}",
                ls.soil_ph_pw
            );
        }
        let base_dic = state.baseline_aq_conc_mol_l[4];
        assert!(base_dic.is_finite() && base_dic > 0.0 && base_dic < 1.0);
    }

    #[test]
    fn cec_solver_fast_newton_matches_reference_tolerance_and_is_hint_invariant() {
        for mode in [BufferMode::CecAppelo, BufferMode::CecGainesThomas] {
            let mut cfg = CdrConfig {
                enabled: true,
                ..Default::default()
            };
            cfg.soil.buffer_mode = mode;

            let cases = [
                (
                    SoilTextureClass::Sand,
                    0.25,
                    0.08,
                    0.03,
                    0.02,
                    0.04,
                    15.0,
                    285.0,
                    1.5e-3,
                ),
                (
                    SoilTextureClass::Loam,
                    0.60,
                    0.28,
                    0.09,
                    0.04,
                    0.01,
                    25.0,
                    293.15,
                    3.0e-3,
                ),
                (
                    SoilTextureClass::Clay,
                    1.10,
                    0.62,
                    0.18,
                    0.06,
                    0.00,
                    35.0,
                    300.0,
                    6.0e-3,
                ),
            ];
            for (tex, cec, tot_ca, tot_mg, tot_nak, tot_acid, wliq, tk, pco2) in cases {
                let reference = solve_layer_cec_inner(
                    &cfg, tex, cec, tot_ca, tot_mg, tot_nak, tot_acid, wliq, tk, pco2, 0.0, 6.0,
                );
                for hint in [3.0, 6.0, 9.5] {
                    let solved = solve_layer_cec_inner(
                        &cfg, tex, cec, tot_ca, tot_mg, tot_nak, tot_acid, wliq, tk, pco2, 0.0,
                        hint,
                    );
                    assert!(
                        (solved.ph - reference.ph).abs() < 1.0e-9,
                        "{mode:?} hint={hint} ph={} ref={}",
                        solved.ph,
                        reference.ph
                    );
                    assert!((solved.aq_ca_mol_l - reference.aq_ca_mol_l).abs() < 1.0e-11);
                    assert!((solved.aq_mg_mol_l - reference.aq_mg_mol_l).abs() < 1.0e-11);
                    assert!((solved.aq_nak_mol_l - reference.aq_nak_mol_l).abs() < 1.0e-11);
                    assert!((solved.exch_ca_molc_m2 - reference.exch_ca_molc_m2).abs() < 1.0e-11);
                    assert!((solved.exch_mg_molc_m2 - reference.exch_mg_molc_m2).abs() < 1.0e-11);
                    assert!((solved.exch_nak_molc_m2 - reference.exch_nak_molc_m2).abs() < 1.0e-11);
                    assert!((solved.exch_h_molc_m2 - reference.exch_h_molc_m2).abs() < 1.0e-11);
                }
            }
        }
    }

    #[test]
    fn soil_step_zero_rock_and_frozen_ph_lab_are_consistent() {
        let mut cfg = CdrConfig {
            enabled: true,
            ..Default::default()
        };
        cfg.soil.buffer_mode = BufferMode::CecAppelo;
        cfg.soil.wetting_mode = WettingMode::PoreScaleAnand;
        cfg.feedstock.preset = Some("US_Basalt_Avg".to_string());
        let minerals = cfg.resolve_minerals().unwrap();
        let psd = build_default_psd(cfg.feedstock.p80_um, cfg.feedstock.n_bins).unwrap();
        let mut col = test_soil_column();
        // Layer 0 frozen, layers 1.. unfrozen with zero applied rock.
        col.layers[0].temp_k = 265.0;
        col.layers[0].wliq_kg_m2 = 0.0;
        col.layers[0].wice_kg_m2 = 15.0;
        let pco2_0 = solve_soil_pco2_profile(&col.layers, col.atm_pco2_atm, None);
        let ph_0 = [6.2; SOIL_LAYERS];
        let (mut state, mut aq) =
            ErwPatchState::initialize_cold_start(&cfg, minerals.len(), &ph_0, &pco2_0, &col)
                .unwrap();

        let fluxes = soil_step(&mut state, &mut aq, &cfg, &minerals, &psd, &col).unwrap();
        assert_eq!(fluxes.dissolution_kg_m2_s, 0.0);
        assert!(state.layers[0].soil_ph_lab.is_finite());
        assert!((state.layers[1].soil_ph_pw - ph_0[1]).abs() < 1.0e-6);
    }
}
