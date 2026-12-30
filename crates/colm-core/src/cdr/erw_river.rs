//! 1-D grid river-lake ERW chemistry, gas exchange, secondary calcite precipitation,
//! and ocean-export vs. inland-sink carbon accounting.
//!
//! Pure-Rust physics kernel operating strictly in SI moles (`[mol]` / `[mol_c]`):
//! - Raymond et al. (2012) `k600` hydraulic gas transfer velocity + Millero / Weiss
//!   carbonate CO2 degassing (and optional ERW-attributable ingassing) with adaptive
//!   16-way substepping;
//! - Kinetic secondary `CaCO3` precipitation above `omega_crit` with saturation-floor
//!   bisection guard and `EW_into_river.R`-aligned `Omega_calcite` risk monitoring;
//! - Separation of `RIVER_MOUTH` ocean export (`CDR_ocean = eta * TA_export`) from
//!   endorheic `INLAND_DEPRESSION` sinks.

use anyhow::{ensure, Result};

use super::carbonate::{
    ocean_capture_efficiency, solve_closed, solve_closed_thermo, solve_open_thermo, CarbonateInput,
    CarbonateState, CarbonateThermo,
};
use super::config::{RiverBackgroundMode, RiverCdrConfig};

/// Minimum visible/protected water volume `[m3]` below which river chemistry skips dry cells
/// (matches `river::material::V_DRY_OFF`).
pub const RIVER_V_DRY_OFF_M3: f64 = 1.0e-6;

/// `Omega_calcite` monitoring thresholds aligned with Beerling et al. (2025) `EW_into_river.R`.
pub const OMEGA_RISK_THRESHOLDS: [f64; 6] = [1.0, 5.0, 10.0, 15.0, 20.0, 25.0];

/// Maximum internal chemistry substeps per routing interval when degassing/precip fraction > 10%.
pub const MAX_RIVER_SUBSTEPS: usize = 16;

const LITERS_PER_M3: f64 = 1000.0;

/// Conservative non-negative ERW river solute pools `[mol]` or `[mol_c]` in one cell pool
/// (visible channel/floodplain or levee-protected storage).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RiverAqueousPools {
    /// Dissolved `Ca2+` (`CDR_CA`, `mol`).
    pub ca_mol: f64,
    /// Dissolved `Mg2+` (`CDR_MG`, `mol`).
    pub mg_mol: f64,
    /// Dissolved `Na+ + K+` (`CDR_NAK`, `mol_c`).
    pub nak_mol: f64,
    /// Strong-acid anion charge (`CDR_ACID`, `mol_c`).
    pub acid_mol: f64,
    /// Dissolved inorganic carbon (`CDR_DIC`, `mol C`).
    pub dic_mol: f64,
    /// Dissolved silicic acid (`CDR_SI`, `mol Si`).
    pub si_mol: f64,
}

impl RiverAqueousPools {
    /// Construct from ordered 6-solute `[CDR_CA, CDR_MG, CDR_NAK, CDR_ACID, CDR_DIC, CDR_SI]` array `[mol]`.
    #[inline]
    pub fn from_array(a: [f64; 6]) -> Self {
        Self {
            ca_mol: a[0].max(0.0),
            mg_mol: a[1].max(0.0),
            nak_mol: a[2].max(0.0),
            acid_mol: a[3].max(0.0),
            dic_mol: a[4].max(0.0),
            si_mol: a[5].max(0.0),
        }
    }

    /// Export back to ordered 6-solute array (all entries non-negative `[mol]`).
    #[inline]
    pub fn to_array(&self) -> [f64; 6] {
        [
            self.ca_mol.max(0.0),
            self.mg_mol.max(0.0),
            self.nak_mol.max(0.0),
            self.acid_mol.max(0.0),
            self.dic_mol.max(0.0),
            self.si_mol.max(0.0),
        ]
    }

    /// Net ERW total alkalinity `2*Ca + 2*Mg + NaK - ACID` `[mol_c]`.
    #[inline]
    pub fn ta_molc(&self) -> f64 {
        2.0 * self.ca_mol + 2.0 * self.mg_mol + self.nak_mol - self.acid_mol
    }
}

/// Hydraulic, thermal, and background hydrochemical forcing for one unit-catchment river cell.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RiverCellForcing {
    pub visible_vol_m3: f64,
    pub protected_vol_m3: f64,
    pub depth_m: f64,
    pub surface_area_m2: f64,
    pub velocity_m_s: f64,
    pub slope: f64,
    pub temp_k: f64,
    pub atm_pco2_atm: f64,
    pub bg_alk_mol_l: f64,
    pub bg_dic_mol_l: f64,
    pub bg_ca_mol_l: f64,
    pub bg_mg_mol_l: f64,
}

impl Default for RiverCellForcing {
    fn default() -> Self {
        Self::from_config_defaults(&RiverCdrConfig::default())
    }
}

impl RiverCellForcing {
    /// Initialize background water chemistry fields from `RiverCdrConfig` defaults.
    pub fn from_config_defaults(config: &RiverCdrConfig) -> Self {
        Self {
            visible_vol_m3: 0.0,
            protected_vol_m3: 0.0,
            depth_m: 1.0,
            surface_area_m2: 1.0e4,
            velocity_m_s: 0.5,
            slope: 1.0e-4,
            temp_k: 288.15,
            atm_pco2_atm: 400.0e-6,
            bg_alk_mol_l: config.default_bg_alk_mol_l,
            bg_dic_mol_l: config.default_bg_dic_mol_l,
            bg_ca_mol_l: config.default_bg_ca_mol_l,
            bg_mg_mol_l: config.default_bg_mg_mol_l,
        }
    }
}

/// Per-cell diagnostic and reaction output from [`river_cell_step`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RiverCellStepResult {
    pub ph: f64,
    pub omega_calcite: f64,
    pub pco2_atm: f64,
    /// Net CO2 evaded to the atmosphere `[mol C]` (negative if atmospheric ingassing occurred).
    pub degas_mol_c: f64,
    /// Secondary `CaCO3` precipitated across visible + protected water `[mol C]`.
    pub precip_mol_c: f64,
    pub substeps_used: usize,
    pub active: bool,
}

impl Default for RiverCellStepResult {
    fn default() -> Self {
        Self {
            ph: 7.0,
            omega_calcite: 0.0,
            pco2_atm: 400.0e-6,
            degas_mol_c: 0.0,
            precip_mol_c: 0.0,
            substeps_used: 0,
            active: false,
        }
    }
}

/// Network-wide summary of one [`river_step`] execution.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RiverStepSummary {
    pub degas_mol_c: f64,
    pub precip_mol_c: f64,
    pub active_cells: usize,
    pub max_omega_calcite: f64,
    pub max_substeps_used: usize,
    /// Volume `[m3]` of active visible water exceeding `[1, 5, 10, 15, 20, 25]` `Omega_calcite`.
    pub omega_exceed_vol_m3: [f64; 6],
    pub active_vol_m3: f64,
}

/// Persistent grid river-lake ERW biogeochemical state across routing cycles.
#[derive(Debug, Clone, PartialEq)]
pub struct RiverCdrState {
    pub river_caco3_bed_mol: Vec<f64>,
    pub last_ph: Vec<f64>,
    pub last_omega_calcite: Vec<f64>,
    pub last_pco2_atm: Vec<f64>,
    pub degas_cum_mol_c: f64,
    pub precip_cum_mol_c: f64,
    pub ocean_export_ta_cum_molc: f64,
    pub ocean_export_dic_cum_mol: f64,
    pub ocean_export_ca_cum_mol: f64,
    pub ocean_export_mg_cum_mol: f64,
    pub ocean_cdr_cum_mol_c: f64,
    pub inland_sink_ta_cum_molc: f64,
    pub inland_sink_dic_cum_mol: f64,
    pub inland_sink_ca_cum_mol: f64,
    pub inland_sink_mg_cum_mol: f64,
    /// Cumulative active-water volume*time `[m3 s]` exceeding `[1, 5, 10, 15, 20, 25]` `Omega_calcite`.
    pub omega_exceed_vol_s: [f64; 6],
    /// Cumulative active-water volume*time `[m3 s]`.
    pub active_vol_s: f64,
}

impl RiverCdrState {
    /// Allocate cold-start river CDR state for `ncell` unit catchments.
    pub fn new(ncell: usize) -> Self {
        Self {
            river_caco3_bed_mol: vec![0.0; ncell],
            last_ph: vec![7.0; ncell],
            last_omega_calcite: vec![0.0; ncell],
            last_pco2_atm: vec![400.0e-6; ncell],
            degas_cum_mol_c: 0.0,
            precip_cum_mol_c: 0.0,
            ocean_export_ta_cum_molc: 0.0,
            ocean_export_dic_cum_mol: 0.0,
            ocean_export_ca_cum_mol: 0.0,
            ocean_export_mg_cum_mol: 0.0,
            ocean_cdr_cum_mol_c: 0.0,
            inland_sink_ta_cum_molc: 0.0,
            inland_sink_dic_cum_mol: 0.0,
            inland_sink_ca_cum_mol: 0.0,
            inland_sink_mg_cum_mol: 0.0,
            omega_exceed_vol_s: [0.0; 6],
            active_vol_s: 0.0,
        }
    }

    /// Volume-time weighted fraction of active river water exceeding each [`OMEGA_RISK_THRESHOLDS`] tier.
    pub fn omega_exceedance_fractions(&self) -> [f64; 6] {
        if self.active_vol_s <= 0.0 {
            return [0.0; 6];
        }
        self.omega_exceed_vol_s
            .map(|vs| (vs / self.active_vol_s).clamp(0.0, 1.0))
    }
}

/// Mohseni bounded linear regression converting mapped surface air temperature `[K]` to river water `[K]`.
#[inline]
pub fn river_temp_k_from_air_k(air_temp_k: f64) -> f64 {
    let air_c = if air_temp_k.is_finite() {
        air_temp_k - 273.15
    } else {
        15.0
    };
    (0.85 * air_c + 1.5).clamp(0.5, 35.0) + 273.15
}

/// Freshwater Schmidt number for CO2 as a function of water temperature `[degC]`.
#[inline]
pub fn schmidt_co2_freshwater(temp_c: f64) -> f64 {
    let tc = temp_c.clamp(0.5, 35.0);
    (1911.1 - 118.11 * tc + 3.4527 * tc * tc - 0.04132 * tc * tc * tc).max(100.0)
}

/// River gas transfer velocity `k_CO2` `[m s-1]` via Raymond et al. (2012, Eq. 5).
#[inline]
pub fn gas_transfer_velocity_co2_m_s(velocity_m_s: f64, slope: f64, temp_k: f64) -> f64 {
    let k600_m_d = (2841.0 * velocity_m_s.abs() * slope.max(1.0e-5) + 2.02).clamp(0.5, 50.0);
    let sc = schmidt_co2_freshwater(temp_k - 273.15);
    (k600_m_d / 86_400.0) * (sc / 600.0).powf(-0.5)
}

#[inline]
fn river_carbonate_inputs(
    config: &RiverCdrConfig,
    forcing: &RiverCellForcing,
    vol_m3: f64,
    pools: &RiverAqueousPools,
) -> (CarbonateInput, f64, f64, f64) {
    let vol_l = (vol_m3 * LITERS_PER_M3).max(1.0e-6);
    let (ta_tot, dic_tot, ca_tot, ionic_strength) = match config.background_mode {
        RiverBackgroundMode::PerturbationPlusBackground => {
            // Preserve signed perturbations relative to static background so negative Ca/Mg deltas
            // and positive acid fluxes combine without single-sided clamping distortion.
            let d_ca = pools.ca_mol / vol_l;
            let d_mg = pools.mg_mol / vol_l;
            let d_nak = pools.nak_mol / vol_l;
            let d_acid = pools.acid_mol / vol_l;
            let d_dic = pools.dic_mol / vol_l;
            let d_ta = 2.0 * d_ca + 2.0 * d_mg + d_nak - d_acid;
            let ta_tot = forcing.bg_alk_mol_l.max(0.0) + d_ta;
            let dic_tot = (forcing.bg_dic_mol_l.max(0.0) + d_dic).max(0.0);
            let ca_tot = (forcing.bg_ca_mol_l.max(0.0) + d_ca).max(0.0);
            let mg_tot = (forcing.bg_mg_mol_l.max(0.0) + d_mg).max(0.0);
            let i_str = (0.5
                * (4.0 * ca_tot
                    + 4.0 * mg_tot
                    + d_nak.abs()
                    + d_acid.abs()
                    + ta_tot.abs()
                    + dic_tot))
                .clamp(1.0e-5, 0.5);
            (ta_tot, dic_tot, ca_tot, i_str)
        }
        RiverBackgroundMode::FullSolute => {
            let ca = pools.ca_mol.max(0.0) / vol_l;
            let mg = pools.mg_mol.max(0.0) / vol_l;
            let nak = pools.nak_mol.max(0.0) / vol_l;
            let acid = pools.acid_mol.max(0.0) / vol_l;
            let dic = pools.dic_mol.max(0.0) / vol_l;
            let ta = 2.0 * ca + 2.0 * mg + nak - acid;
            let i_str =
                (0.5 * (4.0 * ca + 4.0 * mg + nak + acid + ta.abs() + dic)).clamp(1.0e-5, 0.5);
            (ta, dic, ca, i_str)
        }
    };
    let input = CarbonateInput {
        temp_k: forcing.temp_k.clamp(273.15, 313.15),
        ta_mol_l: ta_tot,
        ca_mol_l: ca_tot,
        ionic_strength,
    };
    (input, dic_tot, ta_tot, ca_tot)
}

/// Compute river water closed-system carbonate equilibrium from pool moles and `RiverBackgroundMode`.
pub fn evaluate_river_carbonate(
    config: &RiverCdrConfig,
    forcing: &RiverCellForcing,
    vol_m3: f64,
    pools: &RiverAqueousPools,
) -> (CarbonateState, f64, f64) {
    let (input, dic_tot, ta_tot, ca_tot) = river_carbonate_inputs(config, forcing, vol_m3, pools);
    let carb = solve_closed(input, dic_tot);
    (carb, ta_tot, ca_tot)
}

#[inline]
fn evaluate_river_carbonate_fast(
    config: &RiverCdrConfig,
    forcing: &RiverCellForcing,
    thermo: &CarbonateThermo,
    vol_m3: f64,
    pools: &RiverAqueousPools,
    ph_hint: f64,
) -> (CarbonateState, f64, f64) {
    let (input, dic_tot, ta_tot, ca_tot) = river_carbonate_inputs(config, forcing, vol_m3, pools);
    let carb = solve_closed_thermo(thermo, input, dic_tot, ph_hint);
    (carb, ta_tot, ca_tot)
}

/// Calcite precipitation rate clamped cleanly to aqueous pool availability and `omega_crit` floor.
#[allow(clippy::too_many_arguments)]
fn step_calcite_precip_fast(
    config: &RiverCdrConfig,
    forcing: &RiverCellForcing,
    thermo: &CarbonateThermo,
    vol_m3: f64,
    area_m2: f64,
    dt_s: f64,
    pools: &mut RiverAqueousPools,
    already_eval: Option<(CarbonateState, f64, f64)>,
    ph_hint: f64,
) -> (f64, f64) {
    if !config.enable_calcite_precip || vol_m3 <= RIVER_V_DRY_OFF_M3 || dt_s <= 0.0 {
        return (0.0, ph_hint);
    }
    let (carb, _, _) = match already_eval {
        Some(cached) => cached,
        None => evaluate_river_carbonate_fast(config, forcing, thermo, vol_m3, pools, ph_hint),
    };
    if carb.omega_calcite <= config.omega_crit {
        return (0.0, carb.ph);
    }
    let raw_precip = config.k_calcite_mol_m2_s
        * area_m2.max(0.0)
        * (carb.omega_calcite - config.omega_crit)
            .max(0.0)
            .powf(config.n_calcite)
        * dt_s;
    let max_pool = pools.ca_mol.min(pools.dic_mol).max(0.0);
    let cand = raw_precip.min(max_pool);
    if cand <= 0.0 {
        return (0.0, carb.ph);
    }

    let omega_after = |precip: f64| -> f64 {
        let mut test = *pools;
        test.ca_mol = (test.ca_mol - precip).max(0.0);
        test.dic_mol = (test.dic_mol - precip).max(0.0);
        evaluate_river_carbonate_fast(config, forcing, thermo, vol_m3, &test, carb.ph)
            .0
            .omega_calcite
    };

    let precip = if omega_after(cand) >= config.omega_crit {
        cand
    } else {
        let mut lo = 0.0_f64;
        let mut hi = cand;
        for _ in 0..24 {
            let mid = 0.5 * (lo + hi);
            if omega_after(mid) >= config.omega_crit {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        lo
    };

    pools.ca_mol = (pools.ca_mol - precip).max(0.0);
    pools.dic_mol = (pools.dic_mol - precip).max(0.0);
    (precip, carb.ph)
}

/// Advance carbonate chemistry, CO2 gas exchange, and calcite precipitation on one river cell.
pub fn river_cell_step(
    config: &RiverCdrConfig,
    forcing: &RiverCellForcing,
    dt_s: f64,
    visible: &mut RiverAqueousPools,
    protected: Option<&mut RiverAqueousPools>,
) -> RiverCellStepResult {
    let vis_wet = forcing.visible_vol_m3 > RIVER_V_DRY_OFF_M3;
    if !config.enabled || dt_s <= 0.0 {
        if vis_wet {
            let (carb, _, _) =
                evaluate_river_carbonate(config, forcing, forcing.visible_vol_m3, visible);
            return RiverCellStepResult {
                ph: carb.ph,
                omega_calcite: carb.omega_calcite,
                pco2_atm: carb.pco2_atm,
                degas_mol_c: 0.0,
                precip_mol_c: 0.0,
                substeps_used: 0,
                active: true,
            };
        }
        return RiverCellStepResult {
            pco2_atm: forcing.atm_pco2_atm.max(1.0e-6),
            ..RiverCellStepResult::default()
        };
    }

    let mut degas_total = 0.0_f64;
    let mut precip_total = 0.0_f64;
    let mut substeps_used = 0_usize;
    let mut last_carb = None;
    let tk = forcing.temp_k.clamp(273.15, 313.15);
    let thermo = CarbonateThermo::from_temp(tk);

    if vis_wet {
        let vol_m3 = forcing.visible_vol_m3;
        let vol_l = vol_m3 * LITERS_PER_M3;
        let area_surf = forcing.surface_area_m2.max(1.0);
        let atm_pco2 = forcing.atm_pco2_atm.max(1.0e-6);
        // The transported inventory in perturbation mode excludes natural background flux.
        let co2_eq = match config.background_mode {
            RiverBackgroundMode::FullSolute => thermo.kh * atm_pco2,
            RiverBackgroundMode::PerturbationPlusBackground => {
                evaluate_river_carbonate_fast(
                    config,
                    forcing,
                    &thermo,
                    vol_m3,
                    &RiverAqueousPools::default(),
                    7.0,
                )
                .0
                .co2_aq_mol_l
            }
        };
        let k_co2 = gas_transfer_velocity_co2_m_s(forcing.velocity_m_s, forcing.slope, tk);

        let (carb0, ta0, ca0) =
            evaluate_river_carbonate_fast(config, forcing, &thermo, vol_m3, visible, 7.0);
        let bg_open_dic = if config.background_mode
            == RiverBackgroundMode::PerturbationPlusBackground
            && config.allow_river_ingassing
        {
            let bg_i = (0.5
                * (4.0 * forcing.bg_ca_mol_l.max(0.0)
                    + 4.0 * forcing.bg_mg_mol_l.max(0.0)
                    + forcing.bg_alk_mol_l.abs()
                    + forcing.bg_dic_mol_l.max(0.0)))
            .clamp(1.0e-5, 0.5);
            Some(
                solve_open_thermo(
                    &thermo,
                    CarbonateInput {
                        temp_k: tk,
                        ta_mol_l: forcing.bg_alk_mol_l.max(0.0),
                        ca_mol_l: forcing.bg_ca_mol_l.max(0.0),
                        ionic_strength: bg_i,
                    },
                    atm_pco2,
                    carb0.ph,
                )
                .dic_mol_l,
            )
        } else {
            None
        };

        // Adaptive substepping guard when combined single-step DIC turnover exceeds 10%.
        let exch_full = 1.0 - (-(k_co2 * area_surf / vol_m3) * dt_s).exp();
        let est_degas = if config.enable_degassing {
            (vol_l * (carb0.co2_aq_mol_l - co2_eq) * exch_full).abs()
        } else {
            0.0
        };
        let est_precip = if config.enable_calcite_precip && carb0.omega_calcite > config.omega_crit
        {
            config.k_calcite_mol_m2_s
                * area_surf
                * (carb0.omega_calcite - config.omega_crit).powf(config.n_calcite)
                * dt_s
        } else {
            0.0
        };
        let dic_tot_mol = (carb0.dic_mol_l * vol_l).max(1.0e-12);
        let turnover_ratio = (est_degas + est_precip) / dic_tot_mol;
        let n_sub = ((turnover_ratio / 0.10).ceil() as usize).clamp(1, MAX_RIVER_SUBSTEPS);
        substeps_used = n_sub;
        let dt_sub = dt_s / (n_sub as f64);
        let exch_sub = 1.0 - (-(k_co2 * area_surf / vol_m3) * dt_sub).exp();

        let mut ph_hint = carb0.ph;
        let mut last_sub_carb = carb0;
        let mut last_sub_modified = false;
        for sub in 0..n_sub {
            let (carb, ta_tot, ca_tot) = if sub == 0 {
                (carb0, ta0, ca0)
            } else {
                evaluate_river_carbonate_fast(config, forcing, &thermo, vol_m3, visible, ph_hint)
            };
            ph_hint = carb.ph;
            last_sub_carb = carb;
            let mut modified_in_sub = false;
            if config.enable_degassing {
                let raw_degas = vol_l * (carb.co2_aq_mol_l - co2_eq) * exch_sub;
                if raw_degas > 0.0 {
                    let degas = raw_degas.min(visible.dic_mol.max(0.0));
                    if degas > 0.0 {
                        visible.dic_mol = (visible.dic_mol - degas).max(0.0);
                        degas_total += degas;
                        modified_in_sub = true;
                    }
                } else if raw_degas < 0.0 && config.allow_river_ingassing {
                    let max_ingas = match bg_open_dic {
                        Some(bg_dic_eq) => {
                            let bg_i = (0.5
                                * (4.0 * ca_tot
                                    + 4.0 * forcing.bg_mg_mol_l.max(0.0)
                                    + ta_tot.abs()
                                    + carb.dic_mol_l))
                                .clamp(1.0e-5, 0.5);
                            let tot_dic_eq = solve_open_thermo(
                                &thermo,
                                CarbonateInput {
                                    temp_k: tk,
                                    ta_mol_l: ta_tot,
                                    ca_mol_l: ca_tot,
                                    ionic_strength: bg_i,
                                },
                                atm_pco2,
                                ph_hint,
                            )
                            .dic_mol_l;
                            let d_dic = visible.dic_mol.max(0.0) / vol_l;
                            ((tot_dic_eq - bg_dic_eq - d_dic).max(0.0)) * vol_l
                        }
                        None => f64::INFINITY,
                    };
                    let ingas = (-raw_degas).min(max_ingas);
                    if ingas > 0.0 {
                        visible.dic_mol += ingas;
                        degas_total -= ingas;
                        modified_in_sub = true;
                    }
                }
            }
            let (precip, precip_ph) = step_calcite_precip_fast(
                config,
                forcing,
                &thermo,
                vol_m3,
                area_surf,
                dt_sub,
                visible,
                (!modified_in_sub).then_some((carb, ta_tot, ca_tot)),
                ph_hint,
            );
            if precip > 0.0 {
                precip_total += precip;
                ph_hint = precip_ph;
                modified_in_sub = true;
            }
            last_sub_modified = modified_in_sub;
        }
        let carb_end = if !last_sub_modified {
            last_sub_carb
        } else {
            evaluate_river_carbonate_fast(config, forcing, &thermo, vol_m3, visible, ph_hint).0
        };
        last_carb = Some(carb_end);
    }

    // Levee-protected storage: quiescent pool undergoes secondary CaCO3 equilibration without k600 degassing.
    if let Some(prot) = protected {
        if forcing.protected_vol_m3 > RIVER_V_DRY_OFF_M3 {
            let prot_area = (forcing.protected_vol_m3 / forcing.depth_m.max(0.25))
                .min(forcing.surface_area_m2.max(1.0));
            let (precip, _) = step_calcite_precip_fast(
                config,
                forcing,
                &thermo,
                forcing.protected_vol_m3,
                prot_area,
                dt_s,
                prot,
                None,
                7.0,
            );
            precip_total += precip;
        }
    }

    match last_carb {
        Some(carb) => RiverCellStepResult {
            ph: carb.ph,
            omega_calcite: carb.omega_calcite,
            pco2_atm: carb.pco2_atm,
            degas_mol_c: degas_total,
            precip_mol_c: precip_total,
            substeps_used,
            active: true,
        },
        None => RiverCellStepResult {
            ph: 7.0,
            omega_calcite: 0.0,
            pco2_atm: forcing.atm_pco2_atm.max(1.0e-6),
            degas_mol_c: degas_total,
            precip_mol_c: precip_total,
            substeps_used: 0,
            active: false,
        },
    }
}

/// Update persistent `RiverCdrState` metrics from one cell's step outcome and volume.
pub fn accumulate_cell_cdr_state(
    state: &mut RiverCdrState,
    summary: &mut RiverStepSummary,
    cell_idx: usize,
    visible_vol_m3: f64,
    dt_s: f64,
    out: &RiverCellStepResult,
) {
    state.river_caco3_bed_mol[cell_idx] += out.precip_mol_c;
    state.last_ph[cell_idx] = out.ph;
    state.last_omega_calcite[cell_idx] = out.omega_calcite;
    state.last_pco2_atm[cell_idx] = out.pco2_atm;
    state.degas_cum_mol_c += out.degas_mol_c;
    state.precip_cum_mol_c += out.precip_mol_c;

    summary.degas_mol_c += out.degas_mol_c;
    summary.precip_mol_c += out.precip_mol_c;
    summary.max_substeps_used = summary.max_substeps_used.max(out.substeps_used);

    if out.active {
        summary.active_cells += 1;
        summary.max_omega_calcite = summary.max_omega_calcite.max(out.omega_calcite);
        let vol = visible_vol_m3.max(0.0);
        summary.active_vol_m3 += vol;
        state.active_vol_s += vol * dt_s;
        for (k, &thresh) in OMEGA_RISK_THRESHOLDS.iter().enumerate() {
            if out.omega_calcite > thresh {
                summary.omega_exceed_vol_m3[k] += vol;
                state.omega_exceed_vol_s[k] += vol * dt_s;
            }
        }
    }
}

/// Advance all river cells in a routing cycle and accumulate network-wide diagnostics.
pub fn river_step(
    state: &mut RiverCdrState,
    config: &RiverCdrConfig,
    forcings: &[RiverCellForcing],
    dt_s: f64,
    visible: &mut [RiverAqueousPools],
    mut protected: Option<&mut [RiverAqueousPools]>,
) -> Result<RiverStepSummary> {
    let n = state.river_caco3_bed_mol.len();
    ensure!(
        forcings.len() == n && visible.len() == n,
        "river_step vector lengths disagree: state={n}, forcings={}, visible={}",
        forcings.len(),
        visible.len()
    );
    if let Some(prot) = protected.as_ref() {
        ensure!(
            prot.len() == n,
            "protected pool length {} != network length {n}",
            prot.len()
        );
    }

    let mut summary = RiverStepSummary::default();
    for i in 0..n {
        let prot_cell = protected.as_deref_mut().map(|slice| &mut slice[i]);
        let res = river_cell_step(config, &forcings[i], dt_s, &mut visible[i], prot_cell);
        accumulate_cell_cdr_state(
            state,
            &mut summary,
            i,
            forcings[i].visible_vol_m3,
            dt_s,
            &res,
        );
    }
    Ok(summary)
}

/// Record routed terminal exports (`mol`) at `RIVER_MOUTH` vs. `INLAND_DEPRESSION` cells
/// and update Renforth & Henderson long-term ocean carbon sequestration (`CDR_ocean`).
pub fn record_terminal_exports(
    state: &mut RiverCdrState,
    config: &RiverCdrConfig,
    atm_pco2_atm: f64,
    ocean_export_mol: [f64; 6],
    inland_sink_mol: [f64; 6],
) {
    let oc = RiverAqueousPools::from_array(ocean_export_mol);
    let inl = RiverAqueousPools::from_array(inland_sink_mol);
    let ocean_ta = oc.ta_molc();
    let inland_ta = inl.ta_molc();

    state.ocean_export_ta_cum_molc += ocean_ta;
    state.ocean_export_dic_cum_mol += oc.dic_mol;
    state.ocean_export_ca_cum_mol += oc.ca_mol;
    state.ocean_export_mg_cum_mol += oc.mg_mol;

    state.inland_sink_ta_cum_molc += inland_ta;
    state.inland_sink_dic_cum_mol += inl.dic_mol;
    state.inland_sink_ca_cum_mol += inl.ca_mol;
    state.inland_sink_mg_cum_mol += inl.mg_mol;

    let eta = ocean_capture_efficiency(
        atm_pco2_atm.max(50.0e-6) * 1.0e6,
        config.ocean_salinity_psu,
        config.ocean_temp_c,
    );
    state.ocean_cdr_cum_mol_c += eta * ocean_ta;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raymond_k600_schmidt_and_mohseni_temp_match_standards() {
        let sc20 = schmidt_co2_freshwater(20.0);
        assert!((sc20 - 599.4).abs() < 2.0, "Sc(20 C) = {sc20}");

        let k_low = gas_transfer_velocity_co2_m_s(0.0, 0.0, 293.15);
        let k_mid = gas_transfer_velocity_co2_m_s(1.0, 1.0e-3, 293.15);
        let k_cap = gas_transfer_velocity_co2_m_s(10.0, 0.05, 293.15);
        assert!((k_low * 86_400.0 - 2.02).abs() < 0.05);
        assert!((k_mid * 86_400.0 - (2.841 + 2.02)).abs() < 0.15);
        assert!((k_cap * 86_400.0 - 50.0).abs() < 0.5);

        assert!((river_temp_k_from_air_k(240.0) - 273.65).abs() < 1.0e-9);
        assert!((river_temp_k_from_air_k(330.0) - 308.15).abs() < 1.0e-9);
        assert!((river_temp_k_from_air_k(293.15) - (273.15 + 18.5)).abs() < 1.0e-9);
    }

    #[test]
    fn river_degassing_conserves_ta_and_reduces_pco2_with_adaptive_substeps() {
        let cfg = RiverCdrConfig {
            background_mode: RiverBackgroundMode::FullSolute,
            enable_degassing: true,
            allow_river_ingassing: false,
            enable_calcite_precip: false,
            ..RiverCdrConfig::default()
        };
        // Shallow fast headwater stream: 1e4 m3 over 2e4 m2 (D=0.5m), U=1.5 m/s, S=2e-3 -> fast k600
        let forcing = RiverCellForcing {
            visible_vol_m3: 4.0e3,
            protected_vol_m3: 0.0,
            depth_m: 0.2,
            surface_area_m2: 2.0e4,
            velocity_m_s: 2.0,
            slope: 4.0e-3,
            temp_k: 293.15,
            atm_pco2_atm: 400.0e-6,
            ..RiverCellForcing::default()
        };
        let vol_l = forcing.visible_vol_m3 * 1000.0;
        // Soil-charged high-pCO2 water: TA = 2.0 mmol/L (1.0 mmol/L Ca), DIC = 2.8 mmol/L -> strong degassing
        let mut vis = RiverAqueousPools {
            ca_mol: 1.0e-3 * vol_l,
            mg_mol: 0.0,
            nak_mol: 0.0,
            acid_mol: 0.0,
            dic_mol: 2.8e-3 * vol_l,
            si_mol: 0.0,
        };
        let dic_before = vis.dic_mol;
        let ta_before = vis.ta_molc();
        let (carb_before, _, _) =
            evaluate_river_carbonate(&cfg, &forcing, forcing.visible_vol_m3, &vis);
        assert!(carb_before.pco2_atm > 5000.0e-6);

        let res = river_cell_step(&cfg, &forcing, 7200.0, &mut vis, None);
        assert!(res.active);
        assert!(res.degas_mol_c > 0.0);
        assert_eq!(res.precip_mol_c, 0.0);
        assert!(res.pco2_atm < carb_before.pco2_atm);
        assert!(res.ph > carb_before.ph);
        assert!(
            res.substeps_used >= 2,
            "expected adaptive substeps > 1, got {}",
            res.substeps_used
        );
        assert!((vis.ta_molc() - ta_before).abs() < 1.0e-12);
        assert!(((dic_before - vis.dic_mol) - res.degas_mol_c).abs() < 1.0e-9);
    }

    #[test]
    fn calcite_precip_triggers_above_omega_crit_respects_floor_and_conserves_ca_c_ta() {
        let mut cfg = RiverCdrConfig {
            background_mode: RiverBackgroundMode::FullSolute,
            enable_degassing: false,
            enable_calcite_precip: true,
            omega_crit: 5.0,
            k_calcite_mol_m2_s: 1.0e-5, // rapid test rate to exercise omega_crit floor bisection
            ..RiverCdrConfig::default()
        };
        let forcing = RiverCellForcing {
            visible_vol_m3: 1.0e4,
            surface_area_m2: 1.0e4,
            temp_k: 298.15,
            atm_pco2_atm: 400.0e-6,
            ..RiverCellForcing::default()
        };
        let vol_l = forcing.visible_vol_m3 * 1000.0;
        // High Ca (4 mmol/L) and TA/DIC (~5.5 mmol/L, 5.2 mmol/L) -> Omega > 15
        let mut vis = RiverAqueousPools {
            ca_mol: 4.0e-3 * vol_l,
            mg_mol: 0.5e-3 * vol_l,
            nak_mol: 0.2e-3 * vol_l,
            acid_mol: 3.7e-3 * vol_l, // net TA = 2*4 + 2*0.5 + 0.2 - 3.7 = 5.5 mmol/L
            dic_mol: 5.2e-3 * vol_l,
            si_mol: 0.1e-3 * vol_l,
        };
        let ca0 = vis.ca_mol;
        let dic0 = vis.dic_mol;
        let ta0 = vis.ta_molc();
        let mg0_bits = vis.mg_mol.to_bits();

        let (carb0, _, _) = evaluate_river_carbonate(&cfg, &forcing, forcing.visible_vol_m3, &vis);
        assert!(
            carb0.omega_calcite > 10.0,
            "Omega0 = {}",
            carb0.omega_calcite
        );

        let res = river_cell_step(&cfg, &forcing, 86_400.0, &mut vis, None);
        assert!(res.precip_mol_c > 0.0);
        assert!(
            res.omega_calcite >= cfg.omega_crit - 1.0e-6,
            "Omega dropped below omega_crit: {}",
            res.omega_calcite
        );
        assert!(((ca0 - vis.ca_mol) - res.precip_mol_c).abs() < 1.0e-9);
        assert!(((dic0 - vis.dic_mol) - res.precip_mol_c).abs() < 1.0e-9);
        assert!(((ta0 - vis.ta_molc()) - 2.0 * res.precip_mol_c).abs() < 1.0e-9);
        assert_eq!(vis.mg_mol.to_bits(), mg0_bits);

        // Undersaturated cell (Omega < omega_crit) precipitates exactly 0.0
        cfg.omega_crit = 100.0;
        let res_under = river_cell_step(&cfg, &forcing, 86_400.0, &mut vis, None);
        assert_eq!(res_under.precip_mol_c, 0.0);
    }

    #[test]
    fn perturbation_mode_control_run_has_exact_zero_reaction_and_matches_ew_into_river_mixing() {
        let cfg = RiverCdrConfig {
            background_mode: RiverBackgroundMode::PerturbationPlusBackground,
            allow_river_ingassing: true,
            ..RiverCdrConfig::default()
        };
        let mut forcing = RiverCellForcing {
            visible_vol_m3: 5.0e4,
            surface_area_m2: 2.5e4,
            velocity_m_s: 0.8,
            slope: 5.0e-4,
            temp_k: 293.15,
            atm_pco2_atm: 400.0e-6,
            bg_alk_mol_l: 2.0e-3,
            bg_dic_mol_l: 2.05e-3,
            bg_ca_mol_l: 1.0e-3,
            bg_mg_mol_l: 3.0e-4,
            ..RiverCellForcing::default()
        };

        // 1. Control zero-rock cell stays strictly 0.0 even with allow_river_ingassing = true
        let mut ctrl = RiverAqueousPools::default();
        let ctrl_res = river_cell_step(&cfg, &forcing, 3600.0, &mut ctrl, None);
        assert_eq!(ctrl_res.degas_mol_c, 0.0);
        assert_eq!(ctrl_res.precip_mol_c, 0.0);
        assert_eq!(ctrl, RiverAqueousPools::default());

        let mut natural = forcing;
        natural.bg_dic_mol_l = 0.005;
        let mut excess = RiverAqueousPools {
            dic_mol: 1.,
            ..Default::default()
        };
        let flux = river_cell_step(&cfg, &natural, 3600., &mut excess, None);
        assert!(flux.degas_mol_c > 0.0 && flux.degas_mol_c < 1.0, "{flux:?}");
        assert!((excess.dic_mol + flux.degas_mol_c - 1.0).abs() < 1e-10);

        // 2. EW_into_river.R mixing check: add +0.5, +1.0, +2.0 mmol/L Ca2+ & 2*HCO3- (TA = DIC = 2*Ca_add)
        let vol_l = forcing.visible_vol_m3 * 1000.0;
        let mut omegas = Vec::new();
        for &d_ca in &[0.0, 0.5e-3, 1.0e-3, 2.0e-3] {
            let pools = RiverAqueousPools {
                ca_mol: d_ca * vol_l,
                dic_mol: 2.0 * d_ca * vol_l,
                ..RiverAqueousPools::default()
            };
            let (carb, _, _) =
                evaluate_river_carbonate(&cfg, &forcing, forcing.visible_vol_m3, &pools);
            omegas.push(carb.omega_calcite);
        }
        assert!(omegas.windows(2).all(|w| w[1] > w[0]));

        // Run a 3-cell river_step and check OMEGA_RISK_THRESHOLDS accumulation
        forcing.visible_vol_m3 = 2.0e4;
        let vol_l2 = forcing.visible_vol_m3 * 1000.0;
        let mut state = RiverCdrState::new(3);
        let forcings = [forcing; 3];
        let mut vis = [
            RiverAqueousPools {
                ca_mol: 2.0e-3 * vol_l2,
                dic_mol: 3.6e-3 * vol_l2,
                ..Default::default()
            },
            RiverAqueousPools {
                ca_mol: 1.0e-3 * vol_l2,
                dic_mol: 2.0e-3 * vol_l2,
                ..Default::default()
            },
            RiverAqueousPools::default(),
        ];
        let sum = river_step(&mut state, &cfg, &forcings, 3600.0, &mut vis, None).unwrap();
        assert_eq!(sum.active_cells, 3);
        assert!(sum.max_omega_calcite > OMEGA_RISK_THRESHOLDS[1]);
        let fracs = state.omega_exceedance_fractions();
        assert!(fracs[0] >= fracs[1] && fracs[1] >= fracs[2] && fracs[5] <= fracs[4]);
    }

    #[test]
    fn terminal_export_separates_ocean_cdr_from_inland_depression() {
        let cfg = RiverCdrConfig::default();
        let mut state = RiverCdrState::new(2);
        // Ocean mouth receives 100 mol Ca + 50 mol Mg -> TA = 300 mol_c; inland receives 80 mol Ca -> TA = 160 mol_c
        let ocean = [100.0, 50.0, 0.0, 0.0, 290.0, 40.0];
        let inland = [80.0, 0.0, 0.0, 0.0, 150.0, 10.0];
        record_terminal_exports(&mut state, &cfg, 400.0e-6, ocean, inland);

        assert!((state.ocean_export_ta_cum_molc - 300.0).abs() < 1.0e-12);
        assert!((state.inland_sink_ta_cum_molc - 160.0).abs() < 1.0e-12);
        let eta = ocean_capture_efficiency(400.0, cfg.ocean_salinity_psu, cfg.ocean_temp_c);
        assert!((0.75..=0.90).contains(&eta), "eta = {eta}");
        assert!((state.ocean_cdr_cum_mol_c - eta * 300.0).abs() < 1.0e-10);
    }

    #[test]
    fn perturbation_mode_preserves_signed_ta_delta_for_negative_divalent_and_positive_acid() {
        let cfg = RiverCdrConfig {
            background_mode: RiverBackgroundMode::PerturbationPlusBackground,
            ..Default::default()
        };
        let forcing = RiverCellForcing {
            visible_vol_m3: 1.0, // 1000 L
            bg_alk_mol_l: 5.0e-3,
            bg_dic_mol_l: 5.0e-3,
            bg_ca_mol_l: 2.0e-3,
            bg_mg_mol_l: 0.5e-3,
            ..Default::default()
        };
        let pools = RiverAqueousPools {
            ca_mol: -1.0,
            acid_mol: 1.0,
            ..Default::default()
        };
        let (_, ta_tot, ca_tot) =
            evaluate_river_carbonate(&cfg, &forcing, forcing.visible_vol_m3, &pools);
        // d_TA = 2*(-1) - 1 = -3 mol over 1000 L = -3e-3 mol/L -> ta_tot = 2e-3 mol/L
        assert!((ta_tot - 2.0e-3).abs() < 1.0e-12, "ta_tot={ta_tot}");
        assert!((ca_tot - 1.0e-3).abs() < 1.0e-12, "ca_tot={ca_tot}");
    }
}
