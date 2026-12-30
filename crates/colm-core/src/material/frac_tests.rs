use super::*;
use crate::material::{MaterialFamily, ReactionMode, StateOwner};

fn isotope(name: &str, ref_ratio: f64) -> MaterialDescriptor {
    MaterialDescriptor {
        name: name.to_owned(),
        category: "isotope".to_owned(),
        family: MaterialFamily::Isotope,
        state_owner: StateOwner::GenericWater,
        reaction_mode: ReactionMode::None,
        unit_kind: "ratio".to_owned(),
        mol_weight: 20.0,
        ref_ratio,
        init_delta: 0.0,
        init_conc: 0.0,
        precip_default_conc: 0.0,
        vapor_default_conc: 0.0,
        max_dissolved_conc: f64::MAX,
        reactive_decay_rate: 0.0,
        n2o_ef5: 0.0,
        charge: 0,
    }
}

#[test]
fn species_matching_follows_name_patterns_then_ref_ratio() {
    assert_eq!(
        IsotopeSpecies::find(&isotope("H2_18O", 1.0)),
        Some(IsotopeSpecies::O18)
    );
    assert_eq!(
        IsotopeSpecies::find(&isotope("HDO", 1.0)),
        Some(IsotopeSpecies::Hdo)
    );
    assert_eq!(
        IsotopeSpecies::find(&isotope("deuterium", 1.0)),
        Some(IsotopeSpecies::Hdo)
    );
    // `=h2` 是全等匹配：`h2` 命中，`h2x` 不命中，但 `ref_ratio` 接近 RSMOW_D 时仍按比值认出。
    assert_eq!(
        IsotopeSpecies::find(&isotope("h2", 1.0)),
        Some(IsotopeSpecies::Hdo)
    );
    assert_eq!(IsotopeSpecies::find(&isotope("h2x", 1.0)), None);
    assert_eq!(
        IsotopeSpecies::find(&isotope("h2x", 1.6e-4)),
        Some(IsotopeSpecies::Hdo)
    );
    assert_eq!(
        IsotopeSpecies::find(&isotope("iso", 2.0e-3)),
        Some(IsotopeSpecies::O18)
    );
}

#[test]
fn fractionation_needs_switch_isotope_and_registration() {
    let physics = MaterialPhysics {
        fractionation: true,
        ..Default::default()
    };
    assert!(physics.fractionation_active(&isotope("O18", RSMOW_18O)));
    assert!(!physics.fractionation_active(&isotope("unknown", 1.0)));
    assert!(!MaterialPhysics::default().fractionation_active(&isotope("O18", RSMOW_18O)));
}

#[test]
fn equilibrium_alphas_have_textbook_magnitudes_at_20c() {
    // Majoube (1971)：20 °C 时 α(18O) ≈ 1.0098、α(D) ≈ 1.0850。
    let t = 293.15;
    assert!((IsotopeSpecies::O18.alpha_liq_vap(t) - 1.0098).abs() < 2e-4);
    assert!((IsotopeSpecies::Hdo.alpha_liq_vap(t) - 1.0850).abs() < 2e-3);
}

#[test]
fn ice_deposition_alpha_is_continuous_at_both_joins() {
    let o18 = IsotopeSpecies::O18;
    let alpha = |t: f64| {
        ice_deposition_alpha(
            t,
            0.003,
            1.0285,
            o18.alpha_ice_vap(t),
            o18.alpha_ice_vap(273.15),
            o18.alpha_ice_vap(253.15),
        )
    };
    assert!((alpha(273.15 - 1e-9) - alpha(273.15)).abs() < 1e-9);
    assert!((alpha(253.15 + 1e-9) - alpha(253.15)).abs() < 1e-9);
    // 过饱和下有效 α 低于平衡 α。
    assert!(alpha(240.0) < o18.alpha_ice_vap(240.0));
}

#[test]
fn craig_gordon_core_limits() {
    // h = 0：R_E = R_s/(α_eq α_k)。
    let r = craig_gordon_ratio_core(1.0, 0.9, 1.01, 1.02, 0.0, 0.99);
    assert_eq!(r, (1.0 / 1.01) / 1.02);
    // α 非正时原样返回源比值。
    assert_eq!(craig_gordon_ratio_core(1.0, 0.9, 0.0, 1.02, 0.5, 0.99), 1.0);
    // 结果限幅在 ±10·|R_s/α_eq|。
    let capped = craig_gordon_ratio_core(1.0, 0.0, 1.0, 1.0e-6, 0.5, 0.99);
    assert_eq!(capped, 10.0);
}

#[test]
fn rayleigh_freezing_reduces_to_proportional_without_fractionation() {
    let physics = MaterialPhysics::default();
    let material = isotope("O18", RSMOW_18O);
    let loss = physics.rayleigh_freezing_loss(&material, 2.0, 10.0, 3.0, 270.0);
    assert_eq!(loss, 3.0 * (2.0 / 10.0));
    // 全冻：整池转走。
    assert_eq!(
        physics.rayleigh_freezing_loss(&material, 2.0, 10.0, 10.0, 270.0),
        2.0
    );
}

#[test]
fn diffusive_transfer_never_overshoots_equal_ratios() {
    let moved = soil_diffusive_transfer(2.0, 1.0, 5.0, 5.0, 1.0, 1.0, 0.01, 0.01, 1.0e6);
    let equalise = 1.0 / (1.0 / 5.0 + 1.0 / 5.0);
    assert_eq!(moved, equalise);
}

#[test]
fn equilibration_exchange_never_empties_more_than_the_pool() {
    let gain = equilibration_exchange(1.0, 1.0, 0.0, 1.01, 1.0);
    assert_eq!(gain, -1.0);
}

#[test]
fn nss_returns_source_ratio_when_inactive() {
    let physics = MaterialPhysics::default();
    let material = isotope("O18", RSMOW_18O);
    let out = physics.transpiration_nss_ratio(
        &material,
        &NssInput {
            source_ratio: RSMOW_18O,
            vapor_ratio: RSMOW_18O * 0.99,
            temp_k: 290.0,
            relhum: 0.6,
            psrf: 1.0e5,
            transp_water: 0.1,
            deltim: 1800.0,
            leaf_area: 2.0,
            aerodynamic_resistance: 50.0,
            stomatal_resistance: 100.0,
            prev_delta_e: 0.0,
            prev_delta_b: 0.0,
            prev_peclet: 1.0,
            prev_leaf_moles: 0.0,
        },
    );
    assert_eq!(out.trans_ratio, RSMOW_18O);
    assert_eq!(out.new_peclet, 1.0);
    assert_eq!(out.new_leaf_moles, 0.0);
}

/// 上游的 NSS 历史项只读**上一时刻的叶水整体** δb（`prev_w*(δb-δx)`），
/// 不再读蒸发端元 δe、也不乘 Péclet。这条单测用"只改 prev_delta_e"与
/// "只改 prev_delta_b"两种输入把两种写法区分开：改 δe 不应影响结果，改 δb 必须影响。
#[test]
fn nss_memory_reads_the_previous_bulk_leaf_delta_only() {
    let physics = MaterialPhysics {
        fractionation: true,
        ..MaterialPhysics::default()
    };
    let material = isotope("O18", RSMOW_18O);
    let leaf_moles = 2.0 * 0.12 * 55.5;
    let input = |prev_delta_e: f64, prev_delta_b: f64| NssInput {
        source_ratio: RSMOW_18O,
        vapor_ratio: RSMOW_18O * 0.99,
        temp_k: 290.0,
        relhum: 0.6,
        psrf: 1.0e5,
        transp_water: 0.1,
        deltim: 1800.0,
        leaf_area: 2.0,
        aerodynamic_resistance: 50.0,
        stomatal_resistance: 100.0,
        prev_delta_e,
        prev_delta_b,
        prev_peclet: 0.5,
        prev_leaf_moles: leaf_moles,
    };
    let base = physics.transpiration_nss_ratio(&material, &input(-10.0, -10.0));
    let other_e = physics.transpiration_nss_ratio(&material, &input(-50.0, -10.0));
    let other_b = physics.transpiration_nss_ratio(&material, &input(-10.0, -30.0));
    assert_eq!(
        base.new_delta_e, other_e.new_delta_e,
        "the old evaporation end member must not enter the memory term"
    );
    assert_ne!(
        base.new_delta_e, other_b.new_delta_e,
        "the old bulk leaf delta is the memory term"
    );
}

/// 上游对冰→汽（升华）不分馏（`material_craig_gordon_evap_ratio` 的 `from_ice` 提前返回）。
#[test]
fn ice_evaporation_keeps_the_source_ratio() {
    let physics = MaterialPhysics {
        fractionation: true,
        ..MaterialPhysics::default()
    };
    let material = isotope("O18", RSMOW_18O);
    let source = RSMOW_18O * 0.99;
    let from_ice = physics.craig_gordon_evap_ratio(
        &material,
        source,
        RSMOW_18O * 0.995,
        260.0,
        0.9,
        1.02,
        true,
    );
    assert_eq!(from_ice, source);
    let liquid = physics.craig_gordon_evap_ratio(
        &material,
        source,
        RSMOW_18O * 0.995,
        260.0,
        0.9,
        1.02,
        false,
    );
    assert_ne!(liquid, source, "liquid evaporation must still fractionate");
}

/// NSS 历史项 = `prev_w * (prev_delta_b - delta_x)`。`contract(self, mul, add)` 的
/// 第三参是加数：旧写法 `prev_w.contract(prev_bulk_delta, -delta_x)` 实际算成
/// `prev_w*prev_delta_b - delta_x`（少乘了 prev_w），白天一开车叶水 δ 就从 -4‰
/// 跑到 +45‰。这条记录是真实算例里抓到的输入，用 Fortran 公式手算为 de≈-4.256。
#[test]
fn nss_memory_scales_the_whole_delta_difference_by_previous_leaf_water() {
    let physics = MaterialPhysics {
        fractionation: true,
        ..MaterialPhysics::default()
    };
    let material = isotope("O18", 2.0052e-3);
    let out = physics.transpiration_nss_ratio(
        &material,
        &NssInput {
            source_ratio: 1.984_876_793_252_21e-3,
            vapor_ratio: 1.975_121_999_999_999_7e-3,
            temp_k: 2.658_987_711_799_665_6e2,
            relhum: 2.827_466_878_339_320_3e-1,
            psrf: 8.542_131_620_407_943e4,
            transp_water: 2.866_734_528_028_658_2e-5,
            deltim: 1800.0,
            leaf_area: 4.246_168_195_946_219e-3,
            aerodynamic_resistance: 1.988_212_787_811_53e1,
            stomatal_resistance: 3.304_083_960_441_846e4,
            prev_delta_e: -8.360_657_218_608_017,
            prev_delta_b: -8.363_870_481_600_108,
            prev_peclet: 1.0,
            prev_leaf_moles: 2.828_377_818_793_525_7e-2,
        },
    );
    assert!(out.new_delta_e < 0.0, "de ran away: {}", out.new_delta_e);
    assert!(
        (out.new_delta_e + 4.2561914273518795).abs() < 1e-9,
        "de={}",
        out.new_delta_e
    );
    assert!(
        (out.new_delta_b + 4.384_062_252_210_381).abs() < 1e-9,
        "db={}",
        out.new_delta_b
    );
}

#[test]
fn soil_vapor_requires_resolved_air_after_ice_expansion() {
    let diffusivity =
        |ice| soil_vapor_equivalent_diffusivity(10.0, ice, 0.1, 0.45, 270.0, 90_000.0, 1.0, 1.0);
    assert!(diffusivity(30.0) > 0.0);
    assert_eq!(diffusivity(917.0 * 0.1 * (0.35 - 1.0e-9)), 0.0);
    assert_eq!(diffusivity(917.0 * 0.1 * 0.35), 0.0);
}
