//! Shared deterministic carbonate, Al hydrolysis, and ocean-capture chemistry.
//!
//! Used identically by the 10-layer soil ERW module and the grid river-lake
//! chemistry module so equilibrium constants and activity corrections never diverge.

use super::{GAS_CONSTANT_KJ_MOL_K, TEMP_REF_K};

const PH_MIN: f64 = 2.0;
const PH_MAX: f64 = 12.0;
const MAX_ITER: usize = 64;

/// Inputs to [`solve_closed`] and [`solve_open`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CarbonateInput {
    pub temp_k: f64,
    /// Total alkalinity `[mol_c L-1]`; may be negative in acidic waters.
    pub ta_mol_l: f64,
    /// Dissolved `Ca2+` concentration `[mol L-1]`.
    pub ca_mol_l: f64,
    /// Estimated ionic strength `[mol L-1]`.
    pub ionic_strength: f64,
}

/// Equilibrium carbonate speciation output.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CarbonateState {
    pub ph: f64,
    /// Proton activity `a_H+ = 10^-pH` `[mol L-1]`.
    pub h_act: f64,
    pub dic_mol_l: f64,
    pub co2_aq_mol_l: f64,
    pub hco3_mol_l: f64,
    pub co3_mol_l: f64,
    pub pco2_atm: f64,
    pub omega_calcite: f64,
}

/// Dissolved aluminum hydrolysis speciation bounded by gibbsite solubility.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct AlSpeciation {
    pub al3_mol_l: f64,
    pub al_oh_mol_l: f64,
    pub al_oh2_mol_l: f64,
    pub al_oh3_mol_l: f64,
    pub al_oh4_mol_l: f64,
    pub al_total_mol_l: f64,
    /// Net positive charge equivalent `[mol_c L-1]` = `3*Al3+ + 2*AlOH2+ + Al(OH)2+ - Al(OH)4-`.
    pub al_charge_eq_l: f64,
}

/// Ion product of water `K_w(T)` in freshwater (Millero, 1995).
#[inline]
pub fn kw_water(temp_k: f64) -> f64 {
    let tk = temp_k.clamp(250.0, 350.0);
    (148.96502 - 13847.26 / tk - 23.6521 * tk.ln()).exp()
}

/// Henry's law constant `K_H(T)` for CO2 in freshwater `[mol L-1 atm-1]` (Weiss, 1974).
#[inline]
pub fn kh_co2(temp_k: f64) -> f64 {
    let tk = temp_k.clamp(250.0, 350.0);
    let t100 = tk / 100.0;
    (-58.0931 + 90.5069 * (100.0 / tk) + 22.2940 * t100.ln()).exp()
}

/// First and second carbonic acid dissociation constants `(K_1, K_2)` in freshwater
/// (Millero et al., 2006 / `seacarb` `k1k2="m06"` at `S = 0`).
#[inline]
pub fn k1_k2_carbonic(temp_k: f64) -> (f64, f64) {
    let tk = temp_k.clamp(250.0, 350.0);
    let ln_t = tk.ln();
    let pk1 = 6320.813 / tk + 19.568224 * ln_t - 126.34048;
    let pk2 = 5143.692 / tk + 14.613358 * ln_t - 90.18333;
    (10.0_f64.powf(-pk1), 10.0_f64.powf(-pk2))
}

/// Calcite thermodynamic solubility product `K_sp,calcite(T)` (Plummer & Busenberg, 1982).
#[inline]
pub fn ksp_calcite(temp_k: f64) -> f64 {
    let tk = temp_k.clamp(250.0, 350.0);
    let log10_ksp = -171.9065 - 0.077993 * tk + 2839.319 / tk + 71.595 * tk.log10();
    10.0_f64.powf(log10_ksp)
}

/// Amorphous silica (`amsi`) solubility product `K_sp,amsi(T)` (`SiO2 + 2 H2O = H4SiO4`).
///
/// SCEPTER `scepter.f90:11362-11368` (`log10 K_298 = -2.71`, `dH = 13.97 kJ mol-1`).
#[inline]
pub fn ksp_amorphous_silica(temp_k: f64) -> f64 {
    let tk = temp_k.clamp(250.0, 350.0);
    let delta_h = 13.974_56;
    let factor = (-delta_h / GAS_CONSTANT_KJ_MOL_K) * (1.0 / tk - 1.0 / TEMP_REF_K);
    10.0_f64.powf(-2.71) * factor.exp()
}

/// Gibbsite (`gb`) solubility product `K_sp,gb(T)` (`Al(OH)3 + 3 H+ = Al3+ + 3 H2O`).
///
/// SCEPTER `scepter.f90:11355-11361` (`log10 K_298 = 8.11`, `dH = -95.40 kJ mol-1`).
#[inline]
pub fn ksp_gibbsite(temp_k: f64) -> f64 {
    let tk = temp_k.clamp(250.0, 350.0);
    let delta_h = -95.3952;
    let factor = (-delta_h / GAS_CONSTANT_KJ_MOL_K) * (1.0 / tk - 1.0 / TEMP_REF_K);
    10.0_f64.powf(8.11) * factor.exp()
}

/// Davies activity coefficient `gamma_z(I, T)` for ion valence `charge`, clamped to `I <= 0.5 mol L-1`.
#[inline]
pub fn davies_gamma(charge: i32, ionic_strength: f64, temp_k: f64) -> f64 {
    if charge == 0 {
        return 1.0;
    }
    let i_eff = ionic_strength.clamp(0.0, 0.5);
    if i_eff <= 0.0 {
        return 1.0;
    }
    let tc = (temp_k - 273.15).clamp(-10.0, 60.0);
    let a = 0.4918 + 6.6e-4 * tc + 4.9e-6 * tc * tc;
    let sqrt_i = i_eff.sqrt();
    let z2 = (charge * charge) as f64;
    let log10_gamma = -a * z2 * (sqrt_i / (1.0 + sqrt_i) - 0.3 * i_eff);
    10.0_f64.powf(log10_gamma)
}

/// Aluminum hydrolysis speciation (`Al3+`, `AlOH2+`, `Al(OH)2+`, `Al(OH)3`, `Al(OH)4-`)
/// using gibbsite solubility upper bound and SMEW hydrolysis pKs (`5.0, 5.1, 6.7, 6.2`).
pub fn al_hydrolysis_speciation(
    h_act: f64,
    temp_k: f64,
    ionic_strength: f64,
    al_cap_mol_l: f64,
) -> AlSpeciation {
    let h = h_act.max(1.0e-14);
    let gamma3 = davies_gamma(3, ionic_strength, temp_k).max(1.0e-6);
    let ksp_gb = ksp_gibbsite(temp_k);
    // Avoid overflow at very low pH by capping strictly at al_cap_mol_l.
    let al3_raw = (ksp_gb * h * h * h) / gamma3;
    let al3 = al3_raw.clamp(0.0, al_cap_mol_l.max(0.0));

    let k1 = 10.0_f64.powf(-5.0);
    let k2 = 10.0_f64.powf(-5.1);
    let k3 = 10.0_f64.powf(-6.7);
    let k4 = 10.0_f64.powf(-6.2);

    let r1 = k1 / h;
    let r2 = r1 * (k2 / h);
    let r3 = r2 * (k3 / h);
    let r4 = r3 * (k4 / h);

    let al_oh = (al3 * r1).min(al_cap_mol_l);
    let al_oh2 = (al3 * r2).min(al_cap_mol_l);
    let al_oh3 = (al3 * r3).min(al_cap_mol_l);
    let al_oh4 = (al3 * r4).min(al_cap_mol_l);

    let al_total = al3 + al_oh + al_oh2 + al_oh3 + al_oh4;
    let al_charge_eq_l = 3.0 * al3 + 2.0 * al_oh + al_oh2 - al_oh4;

    AlSpeciation {
        al3_mol_l: al3,
        al_oh_mol_l: al_oh,
        al_oh2_mol_l: al_oh2,
        al_oh3_mol_l: al_oh3,
        al_oh4_mol_l: al_oh4,
        al_total_mol_l: al_total,
        al_charge_eq_l,
    }
}

/// Apparent mixed dissociation constants `(k1p, k2p, kwp, gamma1, gamma2)`.
#[inline]
pub(crate) fn mixed_carbonate_constants(
    temp_k: f64,
    ionic_strength: f64,
) -> (f64, f64, f64, f64, f64) {
    let (k1, k2) = k1_k2_carbonic(temp_k);
    let kw = kw_water(temp_k);
    let g1 = davies_gamma(1, ionic_strength, temp_k);
    let g2 = davies_gamma(2, ionic_strength, temp_k);
    (k1 / g1, k2 * g1 / g2, kw / g1, g1, g2)
}

/// Evaluate carbonate alkalinity `(HCO3- + 2*CO3^2- + OH- - H+)` in an open system
/// given `h_act = 10^-pH`, `[CO2*]`, and mixed constants.
#[inline]
pub(crate) fn open_system_ta(
    h_act: f64,
    co2_aq: f64,
    k1p: f64,
    k2p: f64,
    kwp: f64,
    gamma1: f64,
) -> f64 {
    co2_aq * (k1p / h_act + 2.0 * k1p * k2p / (h_act * h_act)) + kwp / h_act - h_act / gamma1
}

/// Solve closed carbonate equilibrium given total alkalinity `ta_mol_l` and `dic_mol_l`.
///
/// Uses monotone safeguarded Newton–Raphson + bisection over `pH in [2.0, 12.0]`.
pub fn solve_closed(input: CarbonateInput, dic_mol_l: f64) -> CarbonateState {
    let dic = dic_mol_l.max(0.0);
    let (k1p, k2p, kwp, g1, g2) = mixed_carbonate_constants(input.temp_k, input.ionic_strength);
    let kh = kh_co2(input.temp_k);
    let ksp_cal = ksp_calcite(input.temp_k);
    let ln10 = std::f64::consts::LN_10;

    let eval = |ph: f64| -> (f64, f64) {
        let h = 10.0_f64.powf(-ph);
        let d = h * h + k1p * h + k1p * k2p;
        let alpha1 = k1p * h / d;
        let alpha2 = k1p * k2p / d;
        let f = dic * (alpha1 + 2.0 * alpha2) + kwp / h - h / g1 - input.ta_mol_l;
        let d_frac_dh_neg = (k1p * h * h + 4.0 * k1p * k2p * h + k1p * k1p * k2p) / (d * d);
        let df_dph = ln10 * h * (dic * d_frac_dh_neg + kwp / (h * h) + 1.0 / g1);
        (f, df_dph)
    };

    let ph = solve_monotone_ph(eval);
    let h = 10.0_f64.powf(-ph);
    let d = h * h + k1p * h + k1p * k2p;
    let co2_aq = dic * (h * h / d);
    let hco3 = dic * (k1p * h / d);
    let co3 = dic * (k1p * k2p / d);
    let pco2_atm = co2_aq / kh;
    let omega_calcite = (g2 * input.ca_mol_l.max(0.0)) * (g2 * co3) / ksp_cal;

    CarbonateState {
        ph,
        h_act: h,
        dic_mol_l: dic,
        co2_aq_mol_l: co2_aq,
        hco3_mol_l: hco3,
        co3_mol_l: co3,
        pco2_atm,
        omega_calcite,
    }
}

/// Solve open carbonate equilibrium given total alkalinity `ta_mol_l` and soil/air `pco2_atm`.
///
/// Uses monotone safeguarded Newton–Raphson + bisection over `pH in [2.0, 12.0]`.
pub fn solve_open(input: CarbonateInput, pco2_atm: f64) -> CarbonateState {
    let pco2 = pco2_atm.max(1.0e-12);
    let (k1p, k2p, kwp, g1, g2) = mixed_carbonate_constants(input.temp_k, input.ionic_strength);
    let kh = kh_co2(input.temp_k);
    let ksp_cal = ksp_calcite(input.temp_k);
    let co2_aq = kh * pco2;
    let ln10 = std::f64::consts::LN_10;

    let eval = |ph: f64| -> (f64, f64) {
        let h = 10.0_f64.powf(-ph);
        let f = open_system_ta(h, co2_aq, k1p, k2p, kwp, g1) - input.ta_mol_l;
        let df_dph = ln10 * (co2_aq * (k1p / h + 4.0 * k1p * k2p / (h * h)) + kwp / h + h / g1);
        (f, df_dph)
    };

    let ph = solve_monotone_ph(eval);
    let h = 10.0_f64.powf(-ph);
    let hco3 = co2_aq * (k1p / h);
    let co3 = co2_aq * (k1p * k2p / (h * h));
    let dic = co2_aq + hco3 + co3;
    let omega_calcite = (g2 * input.ca_mol_l.max(0.0)) * (g2 * co3) / ksp_cal;

    CarbonateState {
        ph,
        h_act: h,
        dic_mol_l: dic,
        co2_aq_mol_l: co2_aq,
        hco3_mol_l: hco3,
        co3_mol_l: co3,
        pco2_atm: pco2,
        omega_calcite,
    }
}

fn solve_monotone_ph<F>(eval: F) -> f64
where
    F: Fn(f64) -> (f64, f64),
{
    let mut lo = PH_MIN;
    let mut hi = PH_MAX;
    let (f_lo, _) = eval(lo);
    if f_lo >= 0.0 {
        return lo;
    }
    let (f_hi, _) = eval(hi);
    if f_hi <= 0.0 {
        return hi;
    }

    let mut ph = 7.0;
    for _ in 0..MAX_ITER {
        let (f, df) = eval(ph);
        if f.abs() < 1.0e-15 || (hi - lo) < 1.0e-11 {
            return ph;
        }
        if f < 0.0 {
            lo = ph;
        } else {
            hi = ph;
        }
        let next = if df.is_finite() && df > 0.0 {
            let cand = ph - f / df;
            if cand > lo && cand < hi {
                cand
            } else {
                0.5 * (lo + hi)
            }
        } else {
            0.5 * (lo + hi)
        };
        if (next - ph).abs() < 1.0e-11 {
            return next;
        }
        ph = next;
    }
    0.5 * (lo + hi)
}

/// Ocean CO2 capture efficiency `eta` per mol alkalinity exported to ocean
/// (Renforth & Henderson, 2017 / Beerling `neta.m`).
pub fn ocean_capture_efficiency(pco2_ppm: f64, salinity_psu: f64, temp_c: f64) -> f64 {
    let pco2 = pco2_ppm.max(50.0);
    let s = salinity_psu.clamp(0.0, 42.0);
    let tc = temp_c.clamp(-2.0, 35.0);
    let eta = (10.0_f64.powf(-3.009) * s + 10.0_f64.powf(-1.519)) * pco2.ln()
        - 10.0_f64.powf(-2.1) * s
        - pco2 * tc * (10.0_f64.powf(-7.501) * s - 10.0_f64.powf(-5.598))
        - 10.0_f64.powf(-2.337) * tc
        + 10.0_f64.powf(-0.102);
    eta.clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn freshwater_thermodynamic_constants_match_25c_standards() {
        let t = 298.15;
        let pkw = -kw_water(t).log10();
        assert!((pkw - 14.0).abs() < 0.01, "pKw={pkw}");

        let kh = kh_co2(t);
        assert!((kh - 0.0339).abs() < 0.001, "Kh={kh}");

        let (k1, k2) = k1_k2_carbonic(t);
        assert!((-k1.log10() - 6.352).abs() < 0.01, "pK1={}", -k1.log10());
        assert!((-k2.log10() - 10.329).abs() < 0.01, "pK2={}", -k2.log10());

        let log_ksp = ksp_calcite(t).log10();
        assert!((log_ksp - (-8.48)).abs() < 0.01, "logKsp={log_ksp}");
    }

    #[test]
    fn rainwater_and_negative_ta_give_physical_ph() {
        let rain = solve_open(
            CarbonateInput {
                temp_k: 298.15,
                ta_mol_l: 0.0,
                ca_mol_l: 0.0,
                ionic_strength: 0.0,
            },
            400.0e-6,
        );
        assert!(
            (rain.ph - 5.62).abs() < 0.05,
            "rainwater pH={}, expected ~5.62",
            rain.ph
        );

        let acid = solve_open(
            CarbonateInput {
                temp_k: 298.15,
                ta_mol_l: -1.0e-3,
                ca_mol_l: 0.0,
                ionic_strength: 1.0e-3,
            },
            400.0e-6,
        );
        assert!(
            (acid.ph - 3.02).abs() < 0.05,
            "acid pH={}, expected ~3.02",
            acid.ph
        );
    }

    #[test]
    fn open_closed_roundtrip_matches_across_ta_pco2_grid() {
        for &temp_k in &[278.15, 298.15, 308.15] {
            for &ta in &[-2.0e-3, 0.0, 2.0e-4, 2.0e-3, 1.0e-2] {
                for &pco2 in &[400.0e-6, 4000.0e-6, 20000.0e-6] {
                    let inp = CarbonateInput {
                        temp_k,
                        ta_mol_l: ta,
                        ca_mol_l: 1.0e-3,
                        ionic_strength: 5.0e-3,
                    };
                    let open = solve_open(inp, pco2);
                    let closed = solve_closed(inp, open.dic_mol_l);
                    assert!(
                        (open.ph - closed.ph).abs() < 1.0e-9,
                        "T={temp_k} TA={ta} pCO2={pco2}: open={} closed={}",
                        open.ph,
                        closed.ph
                    );
                    assert!((open.co3_mol_l - closed.co3_mol_l).abs() < 1.0e-11);
                }
            }
        }
    }

    #[test]
    fn calcite_omega_and_ocean_capture_behave_as_expected() {
        let super_sat = solve_closed(
            CarbonateInput {
                temp_k: 298.15,
                ta_mol_l: 4.0e-3,
                ca_mol_l: 2.5e-3,
                ionic_strength: 1.0e-2,
            },
            3.8e-3,
        );
        assert!(
            super_sat.omega_calcite > 1.0,
            "expected supersaturation, got {}",
            super_sat.omega_calcite
        );

        let eta = ocean_capture_efficiency(415.0, 35.0, 17.0);
        assert!(eta > 0.80 && eta < 0.90, "eta={eta}");
    }
}
