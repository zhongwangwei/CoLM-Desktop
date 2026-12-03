//! BGC–CDR bidirectional coupling equations and diagnostics.
//!
//! Pure-Rust kernels linking dynamic layered ERW porewater pH (`soil_ph_pw`) and divalent base
//! cations (`[Ca2+ + Mg2+]`) into CoLM's BGC nitrogen (`N2O`/`NOx`/`NH3`, Val Martin et al., 2023)
//! and organic carbon decomposition (C-ROCK pH scaling + divalent cation MAOM stabilization)
//! stages.

use std::f64::consts::PI;

use super::config::BgcCdrConfig;
use super::SOIL_LAYERS;

/// Compiled constant `0.56 + atan(pi * 0.45 * (6.5 - 5.0)) / pi` from CoLM baseline BGC (`pH = 6.5`).
pub const BASELINE_NITRIF_PH_FACTOR: f64 = 0.919_737_954_572_236_2;

/// Layer-resolved BGC–CDR diagnostics written by BGC kernels when CDR coupling is active.
#[derive(Debug, Clone, PartialEq)]
pub struct BgcCdrDiagnostics {
    /// Nitrification pH rate scalar `k_nitr_ph[-]` per soil layer.
    pub k_nitr_ph_vr: Vec<f64>,
    /// Denitrification pH rate scalar `fr_ph_denit[-]` per soil layer.
    pub fr_ph_denit_vr: Vec<f64>,
    /// Denitrification `N2:N2O` pH scalar `fr_ph[-]` per soil layer.
    pub fr_ph_n2_n2o_vr: Vec<f64>,
    /// Diagnostic Parton et al. (2001) `NOx:N2O` ratio `[-]` per soil layer.
    pub nox_n2o_ratio_vr: Vec<f64>,
    /// Diagnostic `NOx` emission flux `[g N m-3 s-1]` per soil layer (`nox_n2o_ratio * (f_n2o_nit + f_n2o_denit)`).
    pub f_nox_vr: Vec<f64>,
    /// Diagnostic free `NH3 / (NH3 + NH4+)` volatilization potential fraction `[-]` per soil layer.
    pub nh3_volat_frac_vr: Vec<f64>,
    /// C-ROCK SOC decomposition pH scalar `f_pH_decomp[-]` per soil layer.
    pub decomp_ph_scalar_vr: Vec<f64>,
    /// C-ROCK divalent cation MAOM stabilization scalar `f_Ca_stab[-]` per soil layer.
    pub decomp_ca_stab_scalar_vr: Vec<f64>,
}

impl BgcCdrDiagnostics {
    /// Allocate neutral diagnostics for `nl_soil` soil layers.
    pub fn new(nl_soil: usize) -> Self {
        Self {
            k_nitr_ph_vr: vec![1.0; nl_soil],
            fr_ph_denit_vr: vec![1.0; nl_soil],
            fr_ph_n2_n2o_vr: vec![1.0; nl_soil],
            nox_n2o_ratio_vr: vec![0.0; nl_soil],
            f_nox_vr: vec![0.0; nl_soil],
            nh3_volat_frac_vr: vec![0.0; nl_soil],
            decomp_ph_scalar_vr: vec![1.0; nl_soil],
            decomp_ca_stab_scalar_vr: vec![1.0; nl_soil],
        }
    }

    /// Resize all diagnostic vectors to at least `nl` layers, preserving neutral defaults for new slots.
    pub fn ensure_len(&mut self, nl: usize) {
        if self.k_nitr_ph_vr.len() != nl {
            self.k_nitr_ph_vr.resize(nl, 1.0);
            self.fr_ph_denit_vr.resize(nl, 1.0);
            self.fr_ph_n2_n2o_vr.resize(nl, 1.0);
            self.nox_n2o_ratio_vr.resize(nl, 0.0);
            self.f_nox_vr.resize(nl, 0.0);
            self.nh3_volat_frac_vr.resize(nl, 0.0);
            self.decomp_ph_scalar_vr.resize(nl, 1.0);
            self.decomp_ca_stab_scalar_vr.resize(nl, 1.0);
        }
    }
}

impl Default for BgcCdrDiagnostics {
    fn default() -> Self {
        Self::new(SOIL_LAYERS)
    }
}

/// Read/write bridge passed into `BgcStep.cdr` during coupled ERW–BGC timesteps.
pub struct BgcCdrCoupling<'a> {
    pub config: BgcCdrConfig,
    pub is_cropland: bool,
    pub soil_ph: &'a [f64],
    pub baseline_soil_ph: &'a [f64],
    pub divalent_mol_l: &'a [f64],
    pub baseline_divalent_mol_l: &'a [f64],
    pub diag: &'a mut BgcCdrDiagnostics,
}

/// Apply optional cropland pH floor (`>= 5.0`) and safe `[3.5, 9.5]` clamp for Val Martin N-cycle coupling.
#[inline]
pub fn effective_n_cycle_ph(raw_ph: f64, is_cropland: bool, crop_ph_floor: bool) -> f64 {
    let ph = if crop_ph_floor && is_cropland {
        raw_ph.max(5.0)
    } else {
        raw_ph
    };
    ph.clamp(3.5, 9.5)
}

/// Val Martin et al. (2023) nitrification pH scalar (`SoilBiogeochemNitrifDenitrifMod.F90:481`).
#[inline]
pub fn nitrif_ph_factor(ph: f64) -> f64 {
    0.56 + (PI * 0.45 * (ph - 5.0)).atan() / PI
}

/// Val Martin et al. (2023) piecewise denitrification rate pH scalar (`SoilBiogeochemNitrifDenitrifMod.F90:539-555`).
#[inline]
pub fn denit_ph_rate_factor(ph: f64) -> f64 {
    if ph <= 4.0 {
        0.001
    } else if ph < 7.0 {
        (0.001 + (ph - 4.0) / 3.0).min(1.0)
    } else {
        1.0
    }
}

/// Val Martin et al. (2023) exponential `N2:N2O` denitrification ratio pH scalar (`SoilBiogeochemNitrifDenitrifMod.F90:580-590`).
#[inline]
pub fn denit_ph_n2_n2o_factor(ph: f64) -> f64 {
    0.0016 * (1.006 * ph).exp()
}

/// Parton et al. (2001) / Val Martin et al. (2023) `NOx:N2O` emission ratio (`SoilBiogeochemNitrifDenitrifMod.F90:604-609`).
#[inline]
pub fn nox_n2o_ratio(vol_liq: f64, porsl: f64) -> f64 {
    let afps = 1.0 - (vol_liq / porsl.max(1.0e-6)).clamp(0.0, 1.0);
    let dr = 0.209 * afps.powf(4.0 / 3.0);
    (15.2 + (35.5 / PI) * (0.68 * PI * (10.0 * dr - 1.86)).atan()).max(0.0)
}

/// Emerson et al. (1975) free `NH3 / (NH3 + NH4+)` diagnostic fraction as a function of pH and temperature `[K]`.
#[inline]
pub fn nh3_free_fraction(ph: f64, temp_k: f64) -> f64 {
    let pka = 0.09018 + 2729.92 / temp_k.clamp(250.0, 350.0);
    1.0 / (1.0 + 10.0_f64.powf(pka - ph))
}

#[inline]
fn soc_ph_response_raw(ph: f64, ph_50_lo: f64, ph_50_hi: f64, slope: f64) -> f64 {
    let lo = 1.0 / (1.0 + (-slope * (ph - ph_50_lo)).exp());
    let hi = 1.0 / (1.0 + (slope * (ph - ph_50_hi)).exp());
    lo * hi
}

/// C-ROCK baseline-normalized microbial SOC decomposition pH scalar (`[soc_ph_bounds.0, soc_ph_bounds.1]`).
///
/// Uses un-floored porewater pH (clamped to `[3.5, 9.5]`) so liming acidic croplands captures
/// microbial pH relief relative to baseline `baseline_ph`.
#[inline]
pub fn soc_ph_decomp_scalar(ph: f64, baseline_ph: f64, cfg: &BgcCdrConfig) -> f64 {
    let g_now = soc_ph_response_raw(
        ph.clamp(3.5, 9.5),
        cfg.soc_ph_50_lo,
        cfg.soc_ph_50_hi,
        cfg.soc_ph_slope,
    );
    let g_base = soc_ph_response_raw(
        baseline_ph.clamp(3.5, 9.5),
        cfg.soc_ph_50_lo,
        cfg.soc_ph_50_hi,
        cfg.soc_ph_slope,
    )
    .max(1.0e-12);
    (g_now / g_base).clamp(cfg.soc_ph_bounds.0, cfg.soc_ph_bounds.1)
}

/// C-ROCK divalent cation (`Ca2+ + Mg2+`) mineral-associated organic matter (MAOM) stabilization scalar.
#[inline]
pub fn soc_ca_stabilization_scalar(
    divalent_mol_l: f64,
    baseline_divalent_mol_l: f64,
    cfg: &BgcCdrConfig,
) -> f64 {
    let d_div = (divalent_mol_l - baseline_divalent_mol_l).max(0.0);
    let k = cfg.soc_ca_half_sat_mol_l.max(1.0e-12);
    (1.0 - cfg.soc_ca_alpha_stab * (d_div / (k + d_div))).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bgc_c_state_update::c_state_update1;
    use crate::bgc_driver::{run_stage, BgcPftConstants, BgcPhysics, BgcStep, BgcSwitches};
    use crate::bgc_n_state_update::{n_state_update1, n_state_update3};
    use crate::bgc_soil_n_state_update::soil_biogeochem_n_state_update1;
    use crate::bgc_state::{BgcDims, BgcState};
    use crate::colm_soil_grid;

    #[test]
    fn val_martin_analytical_factors_match_clm5_equations() {
        // Baseline pH 6.5 reproduces compiled CoLM constant PH_FACTOR
        let k65 = nitrif_ph_factor(6.5);
        assert!(
            (k65 - BASELINE_NITRIF_PH_FACTOR).abs() < 1.0e-14,
            "k_nitr_ph(6.5) = {k65}, expected {BASELINE_NITRIF_PH_FACTOR}"
        );
        assert!(nitrif_ph_factor(5.0) < nitrif_ph_factor(6.5));
        assert!(nitrif_ph_factor(6.5) < nitrif_ph_factor(8.0));

        // Piecewise denitrification rate pH scalar
        assert!((denit_ph_rate_factor(3.5) - 0.001).abs() < 1.0e-15);
        assert!((denit_ph_rate_factor(4.0) - 0.001).abs() < 1.0e-15);
        assert!((denit_ph_rate_factor(5.5) - (0.001 + 0.5)).abs() < 1.0e-15);
        assert!((denit_ph_rate_factor(7.0) - 1.0).abs() < 1.0e-15);
        assert!((denit_ph_rate_factor(8.5) - 1.0).abs() < 1.0e-15);

        // Exponential N2:N2O ratio scalar rises ~4.52x from pH 5.5 -> 7.0
        let f55 = denit_ph_n2_n2o_factor(5.5);
        let f70 = denit_ph_n2_n2o_factor(7.0);
        let ratio = f70 / f55;
        assert!(
            (ratio - (1.006 * 1.5_f64).exp()).abs() < 1.0e-12 && ratio > 4.4 && ratio < 4.6,
            "unexpected pH 5.5->7.0 N2:N2O ratio factor {ratio}"
        );

        // NOx:N2O rises with air-filled pore space (drier soil -> more NOx relative to N2O)
        let wet_nox = nox_n2o_ratio(0.42, 0.45);
        let dry_nox = nox_n2o_ratio(0.15, 0.45);
        assert!(wet_nox >= 0.0 && dry_nox > wet_nox);

        // NH3 free fraction ~0.5 at pKa (~9.25 at 298.15 K), tiny at pH 7.0
        let f_nh3_7 = nh3_free_fraction(7.0, 298.15);
        let f_nh3_85 = nh3_free_fraction(8.5, 298.15);
        assert!(f_nh3_7 > 0.0 && f_nh3_7 < 0.01);
        assert!(f_nh3_85 > f_nh3_7 * 20.0 && f_nh3_85 < 0.25);

        // C-ROCK SOC scalars
        let cfg = BgcCdrConfig::default();
        assert!((soc_ph_decomp_scalar(5.2, 5.2, &cfg) - 1.0).abs() < 1.0e-15);
        let limed = soc_ph_decomp_scalar(6.5, 4.5, &cfg);
        assert!(limed > 1.1 && limed <= cfg.soc_ph_bounds.1);

        assert!((soc_ca_stabilization_scalar(1.0e-3, 1.0e-3, &cfg) - 1.0).abs() < 1.0e-15);
        assert!((soc_ca_stabilization_scalar(5.0e-4, 1.0e-3, &cfg) - 1.0).abs() < 1.0e-15);
        let half_sat =
            soc_ca_stabilization_scalar(1.0e-3 + cfg.soc_ca_half_sat_mol_l, 1.0e-3, &cfg);
        assert!((half_sat - (1.0 - 0.5 * cfg.soc_ca_alpha_stab)).abs() < 1.0e-14);
    }

    fn make_soil_bgc_fixture(is_cropland: bool) -> (BgcState, BgcPhysics, BgcPftConstants) {
        let dims = BgcDims::default();
        let nl = dims.nl_soil;
        let full = dims.nl_soil_full;
        let mut s = BgcState::new(1, dims);

        // Populate cascade pool indices & physical constants matching CoLM BGC45.
        let c = &mut s.constants;
        c.i_met_lit = 1;
        c.i_cel_lit = 2;
        c.i_lig_lit = 3;
        c.i_cwd = 4;
        c.i_soil1 = 5;
        c.i_soil2 = 6;
        c.i_soil3 = 7;
        c.i_atm = 0;
        c.Q10 = 1.5;
        c.froz_q10 = 1.5;
        c.tau_l1 = 1.0 / 12.0;
        c.tau_l2_l3 = 0.25;
        c.tau_s1 = 0.5;
        c.tau_s2 = 5.0;
        c.tau_s3 = 100.0;
        c.tau_cwd = 1.0;
        c.nitrif_n2o_loss_frac = 0.02;
        c.dnp = 0.01;
        c.bdnr = 0.5;
        c.compet_plant_no3 = 1.0;
        c.compet_plant_nh4 = 1.0;
        c.compet_decomp_no3 = 1.0;
        c.compet_decomp_nh4 = 1.0;
        c.compet_denit = 1.0;
        c.compet_nit = 1.0;
        c.surface_tension_water = 0.0728;
        c.rij_kro_a = 1.5e-10;
        c.rij_kro_alpha = 1.26;
        c.rij_kro_beta = 0.6;
        c.rij_kro_gamma = 0.6;
        c.rij_kro_delta = 0.85;
        c.organic_max = 130.0;
        c.d_con_g21 = 0.1759;
        c.d_con_g22 = 0.00117;
        c.d_con_w21 = 1.172;
        c.d_con_w22 = 0.03443;
        c.d_con_w23 = 0.0005048;
        c.denit_resp_coef = 0.15;
        c.denit_resp_exp = 0.5;
        c.denit_nitrate_coef = 0.25;
        c.denit_nitrate_exp = 0.6;
        c.k_nitr_max = 1.157_407_4e-6; // 0.1 day-1

        // 7 pools: 1..3 litter, 4 CWD, 5..7 SOM
        s.invariants.is_litter = vec![true, true, true, false, false, false, false];
        s.invariants.is_cwd = vec![false, false, false, true, false, false, false];
        s.invariants.is_soil = vec![false, false, false, false, true, true, true];
        s.invariants.floating_cn_ratio = vec![true, true, true, true, false, false, false];
        s.invariants.initial_cn_ratio = vec![40.0, 60.0, 80.0, 200.0, 12.0, 12.0, 10.0];

        // 10 standard transitions
        let transitions = [
            (1, 5, 0.55, 1.0),  // met -> s1
            (2, 5, 0.45, 1.0),  // cel -> s1
            (3, 6, 0.29, 1.0),  // lig -> s2
            (5, 6, 0.28, 0.72), // s1 -> s2
            (4, 2, 0.0, 0.76),  // cwd -> cel
            (4, 3, 0.0, 0.24),  // cwd -> lig
            (5, 7, 0.28, 0.28), // s1 -> s3
            (6, 5, 0.55, 0.93), // s2 -> s1
            (6, 7, 0.55, 0.07), // s2 -> s3
            (7, 5, 0.55, 1.0),  // s3 -> s1
        ];
        for (k, &(d, r, rf, pf)) in transitions.iter().enumerate() {
            s.invariants.donor_pool[k] = d;
            s.invariants.receiver_pool[k] = r;
            for j in 0..nl {
                s.invariants.rf_decomp[j + nl * k] = rf;
                s.invariants.pathfrac_decomp[j + nl * k] = pf;
            }
        }

        // Zero state/flux arrays so balance sums never touch spval sentinels.
        s.patch.decomp_cpools_vr.fill(0.0);
        s.patch.decomp_npools_vr.fill(0.0);
        s.patch.cn_decomp_pools.fill(12.0);
        s.patch.smin_nh4_vr.fill(0.0);
        s.patch.smin_no3_vr.fill(0.0);
        s.patch.sminn_vr.fill(0.0);
        s.patch.to2_decomp_depth_unsat.fill(0.0);
        s.patch.tconc_o2_unsat.fill(0.0);
        s.patch.ndep_prof.fill(0.0);
        s.patch.nfixation_prof.fill(0.0);
        s.patch.ctrunc_vr.fill(0.0);
        s.patch.ntrunc_vr.fill(0.0);
        s.patch_flux.decomp_cpools_sourcesink.fill(0.0);
        s.patch_flux.decomp_npools_sourcesink.fill(0.0);
        s.patch_flux.decomp_hr_vr.fill(0.0);
        s.patch_flux.decomp_ctransfer_vr.fill(0.0);
        s.patch_flux.decomp_ntransfer_vr.fill(0.0);
        s.patch_flux.decomp_sminn_flux_vr.fill(0.0);
        s.patch_flux.sminn_to_denit_decomp_vr.fill(0.0);
        s.patch_flux.phenology_to_met_c.fill(0.0);
        s.patch_flux.phenology_to_cel_c.fill(0.0);
        s.patch_flux.phenology_to_lig_c.fill(0.0);
        s.patch_flux.phenology_to_met_n.fill(0.0);
        s.patch_flux.phenology_to_cel_n.fill(0.0);
        s.patch_flux.phenology_to_lig_n.fill(0.0);
        s.patch_flux.phr_vr.fill(0.0);
        s.patch_flux.net_nmin_vr.fill(0.0);
        s.patch_flux.gross_nmin_vr.fill(0.0);
        s.patch_flux.net_nmin[0] = 0.0;
        s.patch_flux.gross_nmin[0] = 0.0;
        s.pft_flux.plant_ndemand_p.fill(0.0);
        s.patch_flux.plant_ndemand[0] = 0.0;
        s.patch_flux.sminn_to_plant[0] = 0.0;
        s.patch_flux.ndep_to_sminn[0] = 0.0;
        s.patch_flux.nfix_to_sminn[0] = 0.0;
        s.patch_flux.fert_to_sminn[0] = 0.0;
        s.patch_flux.soyfixn_to_sminn[0] = 0.0;
        s.patch_flux.supplement_to_sminn_vr.fill(0.0);
        s.patch_flux.sminn_to_denit_excess_vr.fill(0.0);
        s.patch_flux.actual_immob_vr.fill(0.0);
        s.patch_flux.actual_immob_nh4_vr.fill(0.0);
        s.patch_flux.actual_immob_no3_vr.fill(0.0);
        s.patch_flux.smin_nh4_to_plant_vr.fill(0.0);
        s.patch_flux.smin_no3_to_plant_vr.fill(0.0);
        s.patch_flux.sminn_to_plant_vr.fill(0.0);
        s.patch_flux.f_nit_vr.fill(0.0);
        s.patch_flux.f_denit_vr.fill(0.0);
        s.patch_flux.f_n2o_nit_vr.fill(0.0);
        s.patch_flux.f_n2o_denit_vr.fill(0.0);
        s.patch_flux.smin_nh4_leached_vr.fill(0.0);
        s.patch_flux.smin_no3_leached_vr.fill(0.0);
        s.patch_flux.smin_no3_runoff_vr.fill(0.0);

        let grid = colm_soil_grid(nl).unwrap();
        let init_c = [150.0, 200.0, 120.0, 50.0, 250.0, 2200.0, 1800.0];
        let init_cn = [35.0, 55.0, 75.0, 180.0, 12.0, 12.0, 10.0];
        for j in 0..nl {
            let depth_att = (-grid.node_depth_m[j] * 1.5).exp();
            for l in 0..7 {
                let c_val = init_c[l] * depth_att;
                s.patch.decomp_cpools_vr[j + full * l] = c_val;
                s.patch.decomp_npools_vr[j + full * l] = c_val / init_cn[l];
            }
            s.patch.smin_nh4_vr[j] = 12.0 * depth_att;
            s.patch.smin_no3_vr[j] = 18.0 * depth_att;
            s.patch.sminn_vr[j] = s.patch.smin_nh4_vr[j] + s.patch.smin_no3_vr[j];
            s.patch.to2_decomp_depth_unsat[j] = 4.0e-5 * depth_att + 1.0e-7;
            s.patch.tconc_o2_unsat[j] = 6.5;
            s.patch.ndep_prof[j] = if j == 0 {
                1.0 / grid.thickness_m[0]
            } else {
                0.0
            };
            s.patch.nfixation_prof[j] = s.patch.ndep_prof[j];
        }

        let p = BgcPhysics {
            idate: [2020, 180, 43_200],
            pftclass: vec![if is_cropland { 17 } else { 13 }],
            patchclass: if is_cropland { 12 } else { 1 },
            deltim: 1800.0,
            smpmax_hr: -2.55,
            smpmin_hr: -1.0e8,
            z_soi: grid.node_depth_m,
            dz_soi: grid.thickness_m.clone(),
            zi_soi: grid.interface_depth_m[1..].to_vec(),
            pftfrac: vec![1.0],
            porsl: vec![0.45; nl],
            wfc: vec![0.30; nl],
            bsw: vec![5.5; nl],
            BD_all: vec![1300.0; nl],
            OM_density: vec![30.0; nl],
            t_soisno: vec![295.15; nl],
            smp: vec![-20_000.0; nl],
            wliq_soisno: grid.thickness_m.iter().map(|dz| dz * 310.0).collect(),
            wice_soisno: vec![0.0; nl],
            ..BgcPhysics::default()
        };
        let pft = BgcPftConstants {
            woody: vec![0.0; 80],
            ..BgcPftConstants::default()
        };

        (s, p, pft)
    }

    fn run_soil_cn_step(
        s: &mut BgcState,
        p: &mut BgcPhysics,
        pft: &BgcPftConstants,
        cdr: Option<BgcCdrCoupling<'_>>,
    ) {
        let sw = BgcSwitches {
            crop: p.pftclass[0] >= crate::bgc_driver::NPCROPMIN,
            nitrif: true,
            ..BgcSwitches::default()
        };
        let mut step = BgcStep {
            state: s,
            physics: p,
            pft,
            switches: sw,
            irrigation: None,
            cdr,
        };
        run_stage("decomp_rate_constants_bgc", &mut step).unwrap();
        run_stage("SoilBiogeochemPotential", &mut step).unwrap();
        run_stage("SoilBiogeochemNitrifDenitrif", &mut step).unwrap();
        run_stage("SoilBiogeochemCompetition", &mut step).unwrap();
        run_stage("SoilBiogeochemDecomp", &mut step).unwrap();
    }

    #[test]
    fn cdr_disabled_and_neutral_coupling_are_bitwise_identical_to_baseline() {
        let (mut s_none, mut p_none, pft) = make_soil_bgc_fixture(true);
        let (mut s_off, mut p_off, _) = make_soil_bgc_fixture(true);

        run_soil_cn_step(&mut s_none, &mut p_none, &pft, None);

        let ph = [6.5; SOIL_LAYERS];
        let div = [1.0e-3; SOIL_LAYERS];
        let mut diag = BgcCdrDiagnostics::new(SOIL_LAYERS);
        let cfg = BgcCdrConfig {
            enable_n_ph_coupling: false,
            enable_soc_ph_scaling: false,
            enable_soc_ca_stabilization: false,
            ..BgcCdrConfig::default()
        };
        let coupling = BgcCdrCoupling {
            config: cfg,
            is_cropland: true,
            soil_ph: &ph,
            baseline_soil_ph: &ph,
            divalent_mol_l: &div,
            baseline_divalent_mol_l: &div,
            diag: &mut diag,
        };
        run_soil_cn_step(&mut s_off, &mut p_off, &pft, Some(coupling));

        for (a, b) in s_none
            .patch
            .decomp_k
            .iter()
            .zip(s_off.patch.decomp_k.iter())
        {
            assert_eq!(a.to_bits(), b.to_bits());
        }
        for (a, b) in s_none
            .patch_flux
            .pot_f_nit_vr
            .iter()
            .zip(s_off.patch_flux.pot_f_nit_vr.iter())
        {
            assert_eq!(a.to_bits(), b.to_bits());
        }
        for (a, b) in s_none
            .patch_flux
            .pot_f_denit_vr
            .iter()
            .zip(s_off.patch_flux.pot_f_denit_vr.iter())
        {
            assert_eq!(a.to_bits(), b.to_bits());
        }
        for (a, b) in s_none
            .patch_flux
            .n2_n2o_ratio_denit_vr
            .iter()
            .zip(s_off.patch_flux.n2_n2o_ratio_denit_vr.iter())
        {
            assert_eq!(a.to_bits(), b.to_bits());
        }
        for (a, b) in s_none
            .patch_flux
            .f_n2o_denit_vr
            .iter()
            .zip(s_off.patch_flux.f_n2o_denit_vr.iter())
        {
            assert_eq!(a.to_bits(), b.to_bits());
        }
        assert!(diag.f_nox_vr[0] > 0.0);
        assert!(diag.nh3_volat_frac_vr[0] > 0.0);
    }

    #[test]
    fn val_martin_cropland_ph_mitigates_n2o_and_preserves_n_balance() {
        let (mut s_lo, mut p_lo, pft) = make_soil_bgc_fixture(true);
        let (mut s_hi, mut p_hi, _) = make_soil_bgc_fixture(true);
        // Freeze bottom layer (j = 9) to verify frozen nitrif/denit cutoff.
        p_hi.t_soisno[9] = 270.0;
        p_lo.t_soisno[9] = 270.0;

        let ph_lo = [5.5; SOIL_LAYERS];
        let ph_hi = [7.0; SOIL_LAYERS];
        let div = [1.0e-3; SOIL_LAYERS];
        let cfg = BgcCdrConfig {
            enable_n_ph_coupling: true,
            enable_soc_ph_scaling: false,
            enable_soc_ca_stabilization: false,
            ..BgcCdrConfig::default()
        };

        let mut diag_lo = BgcCdrDiagnostics::new(SOIL_LAYERS);
        let c_lo = BgcCdrCoupling {
            config: cfg,
            is_cropland: true,
            soil_ph: &ph_lo,
            baseline_soil_ph: &ph_lo,
            divalent_mol_l: &div,
            baseline_divalent_mol_l: &div,
            diag: &mut diag_lo,
        };
        run_soil_cn_step(&mut s_lo, &mut p_lo, &pft, Some(c_lo));

        let mut diag_hi = BgcCdrDiagnostics::new(SOIL_LAYERS);
        let c_hi = BgcCdrCoupling {
            config: cfg,
            is_cropland: true,
            soil_ph: &ph_hi,
            baseline_soil_ph: &ph_lo,
            divalent_mol_l: &div,
            baseline_divalent_mol_l: &div,
            diag: &mut diag_hi,
        };
        run_soil_cn_step(&mut s_hi, &mut p_hi, &pft, Some(c_hi));

        // 1. N2:N2O ratio rises ~4.5x from pH 5.5 -> 7.0, reducing denitrification N2O emission
        let r_lo = s_lo.patch_flux.n2_n2o_ratio_denit_vr[0];
        let r_hi = s_hi.patch_flux.n2_n2o_ratio_denit_vr[0];
        assert!(
            (r_hi / r_lo - (1.006 * 1.5_f64).exp()).abs() < 1.0e-9,
            "expected ~4.52x N2:N2O ratio jump, got {:.4} (lo={r_lo:.4}, hi={r_hi:.4})",
            r_hi / r_lo
        );
        assert!(
            s_hi.patch_flux.f_n2o_denit_vr[0] > 0.0
                && s_hi.patch_flux.f_n2o_denit_vr[0] < 0.70 * s_lo.patch_flux.f_n2o_denit_vr[0],
            "denitrification N2O should drop substantially at pH 7.0 vs 5.5: lo={}, hi={}",
            s_lo.patch_flux.f_n2o_denit_vr[0],
            s_hi.patch_flux.f_n2o_denit_vr[0]
        );
        let frac_lo = s_lo.patch_flux.f_n2o_denit_vr[0] / s_lo.patch_flux.f_denit_vr[0];
        let frac_hi = s_hi.patch_flux.f_n2o_denit_vr[0] / s_hi.patch_flux.f_denit_vr[0];
        assert!(
            frac_hi < 0.5 * frac_lo,
            "N2O/(N2+N2O) denitrification yield should drop >2x from pH 5.5 ({frac_lo:.4}) to 7.0 ({frac_hi:.4})"
        );
        // 2. Frozen gate shuts off layer 9
        assert_eq!(s_hi.patch_flux.pot_f_nit_vr[9], 0.0);
        assert_eq!(s_hi.patch_flux.pot_f_denit_vr[9], 0.0);
        // 3. NOx and NH3 diagnostics populated and scale monotonically with pH for NH3
        assert!(diag_hi.f_nox_vr[0] > 0.0);
        assert!(diag_hi.nh3_volat_frac_vr[0] > diag_lo.nh3_volat_frac_vr[0]);

        // 4. Cropland-only denit pH flag leaves grassland fr_ph_denit/fr_ph_n2_n2o at 1.0
        let (mut s_grass, mut p_grass, _) = make_soil_bgc_fixture(false);
        let mut diag_grass = BgcCdrDiagnostics::new(SOIL_LAYERS);
        let c_grass = BgcCdrCoupling {
            config: cfg,
            is_cropland: false,
            soil_ph: &ph_hi,
            baseline_soil_ph: &ph_lo,
            divalent_mol_l: &div,
            baseline_divalent_mol_l: &div,
            diag: &mut diag_grass,
        };
        run_soil_cn_step(&mut s_grass, &mut p_grass, &pft, Some(c_grass));
        assert_eq!(diag_grass.fr_ph_denit_vr[0], 1.0);
        assert_eq!(diag_grass.fr_ph_n2_n2o_vr[0], 1.0);

        // 5. Verify exact mineral + organic soil N mass balance through SoilBiogeochemNStateUpdate1
        let sw = BgcSwitches {
            crop: true,
            nitrif: true,
            ..BgcSwitches::default()
        };
        let n_before: f64 = (0..s_hi.dims.nl_soil)
            .map(|j| {
                let smin = s_hi.patch.smin_nh4_vr[j] + s_hi.patch.smin_no3_vr[j];
                let org: f64 = (0..s_hi.dims.ndecomp_pools)
                    .map(|l| s_hi.patch.decomp_npools_vr[j + s_hi.dims.nl_soil_full * l])
                    .sum();
                (smin + org) * p_hi.dz_soi[j]
            })
            .sum();
        n_state_update1(&mut s_hi, &p_hi, &pft, sw);
        soil_biogeochem_n_state_update1(&mut s_hi, &p_hi, &pft, sw);
        // Apply decomp_npools_sourcesink update done inside n_state_update3 / soil update
        for l in 0..s_hi.dims.ndecomp_pools {
            for j in 0..s_hi.dims.nl_soil {
                s_hi.patch.decomp_npools_vr[j + s_hi.dims.nl_soil_full * l] +=
                    s_hi.patch_flux.decomp_npools_sourcesink[j + s_hi.dims.nl_soil_full * l];
            }
        }
        let n_after: f64 = (0..s_hi.dims.nl_soil)
            .map(|j| {
                let smin = s_hi.patch.smin_nh4_vr[j] + s_hi.patch.smin_no3_vr[j];
                let org: f64 = (0..s_hi.dims.ndecomp_pools)
                    .map(|l| s_hi.patch.decomp_npools_vr[j + s_hi.dims.nl_soil_full * l])
                    .sum();
                (smin + org) * p_hi.dz_soi[j]
            })
            .sum();
        let n_out_gaseous: f64 = (0..s_hi.dims.nl_soil)
            .map(|j| {
                (s_hi.patch_flux.f_denit_vr[j] + s_hi.patch_flux.f_n2o_nit_vr[j])
                    * p_hi.deltim
                    * p_hi.dz_soi[j]
            })
            .sum();
        n_state_update3(&mut s_hi, &p_hi, &pft, sw);
        assert!(
            ((n_after - n_before) + n_out_gaseous).abs() < 1.0e-12,
            "N mass balance residual = {}",
            (n_after - n_before) + n_out_gaseous
        );
    }

    #[test]
    fn crock_ph_and_ca_attribution_are_separable_and_conserve_c() {
        let base_ph = [4.5; SOIL_LAYERS];
        let limed_ph = [6.5; SOIL_LAYERS];
        let base_div = [1.0e-3; SOIL_LAYERS];
        let high_div = [1.1e-2; SOIL_LAYERS];

        // (a) Baseline
        let (mut s_a, mut p_a, pft) = make_soil_bgc_fixture(true);
        let mut d_a = BgcCdrDiagnostics::new(SOIL_LAYERS);
        let cfg_a = BgcCdrConfig {
            enable_n_ph_coupling: false,
            ..BgcCdrConfig::default()
        };
        run_soil_cn_step(
            &mut s_a,
            &mut p_a,
            &pft,
            Some(BgcCdrCoupling {
                config: cfg_a,
                is_cropland: true,
                soil_ph: &base_ph,
                baseline_soil_ph: &base_ph,
                divalent_mol_l: &base_div,
                baseline_divalent_mol_l: &base_div,
                diag: &mut d_a,
            }),
        );

        // (b) pH-only liming (4.5 -> 6.5)
        let (mut s_b, mut p_b, _) = make_soil_bgc_fixture(true);
        let mut d_b = BgcCdrDiagnostics::new(SOIL_LAYERS);
        let cfg_b = BgcCdrConfig {
            enable_n_ph_coupling: false,
            enable_soc_ph_scaling: true,
            enable_soc_ca_stabilization: false,
            ..BgcCdrConfig::default()
        };
        run_soil_cn_step(
            &mut s_b,
            &mut p_b,
            &pft,
            Some(BgcCdrCoupling {
                config: cfg_b,
                is_cropland: true,
                soil_ph: &limed_ph,
                baseline_soil_ph: &base_ph,
                divalent_mol_l: &base_div,
                baseline_divalent_mol_l: &base_div,
                diag: &mut d_b,
            }),
        );

        // (c) Ca-only stabilization (+10 mmol/L divalent)
        let (mut s_c, mut p_c, _) = make_soil_bgc_fixture(true);
        let mut d_c = BgcCdrDiagnostics::new(SOIL_LAYERS);
        let cfg_c = BgcCdrConfig {
            enable_n_ph_coupling: false,
            enable_soc_ph_scaling: false,
            enable_soc_ca_stabilization: true,
            ..BgcCdrConfig::default()
        };
        run_soil_cn_step(
            &mut s_c,
            &mut p_c,
            &pft,
            Some(BgcCdrCoupling {
                config: cfg_c,
                is_cropland: true,
                soil_ph: &base_ph,
                baseline_soil_ph: &base_ph,
                divalent_mol_l: &high_div,
                baseline_divalent_mol_l: &base_div,
                diag: &mut d_c,
            }),
        );

        // (d) Combined C-ROCK
        let (mut s_d, mut p_d, _) = make_soil_bgc_fixture(true);
        let mut d_d = BgcCdrDiagnostics::new(SOIL_LAYERS);
        let cfg_d = BgcCdrConfig {
            enable_n_ph_coupling: true,
            enable_soc_ph_scaling: true,
            enable_soc_ca_stabilization: true,
            ..BgcCdrConfig::default()
        };
        run_soil_cn_step(
            &mut s_d,
            &mut p_d,
            &pft,
            Some(BgcCdrCoupling {
                config: cfg_d,
                is_cropland: true,
                soil_ph: &limed_ph,
                baseline_soil_ph: &base_ph,
                divalent_mol_l: &high_div,
                baseline_divalent_mol_l: &base_div,
                diag: &mut d_d,
            }),
        );

        let full = s_a.dims.nl_soil_full;
        // (b) accelerates ALL 7 pools equally vs (a)
        assert!(d_b.decomp_ph_scalar_vr[0] > 1.2);
        for l in 0..7 {
            let ratio = s_b.patch.decomp_k[full * l] / s_a.patch.decomp_k[full * l];
            assert!((ratio - d_b.decomp_ph_scalar_vr[0]).abs() < 1.0e-12);
        }
        // (c) leaves pools 0..=4 (met, cel, lig, cwd, soil1) BIT-IDENTICAL to (a),
        //     and reduces ONLY soil2 (l=5) and soil3 (l=6) by ~12.5%
        for l in 0..5 {
            assert_eq!(
                s_c.patch.decomp_k[full * l].to_bits(),
                s_a.patch.decomp_k[full * l].to_bits()
            );
        }
        let expected_fca = 1.0 - 0.15 * (0.01 / 0.012);
        assert!((d_c.decomp_ca_stab_scalar_vr[0] - expected_fca).abs() < 1.0e-12);
        for l in 5..7 {
            let ratio = s_c.patch.decomp_k[full * l] / s_a.patch.decomp_k[full * l];
            assert!((ratio - expected_fca).abs() < 1.0e-12);
        }
        // (d) equals (b) * f_ca on MAOM pools and equals (b) on labile/litter pools
        for l in 0..5 {
            assert!((s_d.patch.decomp_k[full * l] - s_b.patch.decomp_k[full * l]).abs() < 1.0e-18);
        }
        for l in 5..7 {
            assert!(
                (s_d.patch.decomp_k[full * l] - s_b.patch.decomp_k[full * l] * expected_fca).abs()
                    < 1.0e-18
            );
        }

        // Verify exact C mass conservation across CStateUpdate1 for combined C-ROCK run
        let sw = BgcSwitches {
            crop: true,
            nitrif: true,
            ..BgcSwitches::default()
        };
        let c_before: f64 = (0..s_d.dims.nl_soil)
            .map(|j| {
                let pool_sum: f64 = (0..s_d.dims.ndecomp_pools)
                    .map(|l| s_d.patch.decomp_cpools_vr[j + full * l])
                    .sum();
                pool_sum * p_d.dz_soi[j]
            })
            .sum();
        c_state_update1(&mut s_d, &p_d, &pft, sw);
        for l in 0..s_d.dims.ndecomp_pools {
            for j in 0..s_d.dims.nl_soil {
                s_d.patch.decomp_cpools_vr[j + full * l] +=
                    s_d.patch_flux.decomp_cpools_sourcesink[j + full * l];
            }
        }
        let c_after: f64 = (0..s_d.dims.nl_soil)
            .map(|j| {
                let pool_sum: f64 = (0..s_d.dims.ndecomp_pools)
                    .map(|l| s_d.patch.decomp_cpools_vr[j + full * l])
                    .sum();
                pool_sum * p_d.dz_soi[j]
            })
            .sum();
        let hr_loss: f64 = (0..s_d.dims.ndecomp_transitions)
            .flat_map(|k| {
                let dz = &p_d.dz_soi;
                let hr = &s_d.patch_flux.decomp_hr_vr;
                let dt = p_d.deltim;
                (0..s_d.dims.nl_soil).map(move |j| hr[j + full * k] * dt * dz[j])
            })
            .sum();
        assert!(
            ((c_after - c_before) + hr_loss).abs() < 1.0e-10,
            "C mass balance residual = {}",
            (c_after - c_before) + hr_loss
        );
    }
}
