use super::*;

#[test]
fn urban_phase_change_matches_upstream_meltf_urban() {
    let state = urban_phase_change(UrbanPhaseChangeInput {
        time_step_seconds: 1800.0,
        fact_seconds_per_j_m2_k: &[0.0005, 0.0004, 0.0003],
        residual_heat_flux_w_m2: &[5000.0, -2500.0, 8000.0],
        surface_heat_flux_w_m2: 20.0,
        surface_heat_flux_temperature_derivative_w_m2_k: -4.0,
        previous_temperature_k: &[271.0, 274.0, 271.0],
        temperature_k: &[274.0, 271.0, 274.0],
        liquid_water_kg_m2: &[2.0, 1.0, 0.0],
        ice_water_kg_m2: &[10.0, 3.0, 10.0],
        snow_water_equivalent_kg_m2: 0.0,
        snow_depth_m: 0.0,
        snow_layers: 2,
    })
    .unwrap();
    // Standalone gfortran run of MOD_PhaseChange:meltf_urban with these inputs.
    assert_eq!(state.phase_flag, [1, 2, 1]);
    close(
        &state.temperature_k,
        &[FREEZING_K, 273.07413333333335, FREEZING_K],
    );
    close(
        &state.liquid_water_kg_m2,
        &[5.730359712229946, 0.0, 4.316546762589477],
    );
    close(
        &state.ice_water_kg_m2,
        &[6.269640287770054, 4.0, 5.683453237410523],
    );
    assert!(
        (state.snow_melt_rate_kg_m2_s - 0.0020724220623499702).abs() < 5.0e-15,
        "got {}, expected {}",
        state.snow_melt_rate_kg_m2_s,
        0.002072400063347759
    );
    assert!(
        (state.latent_heat_flux_w_m2 - 1306.026666666533).abs() < 5.0e-10,
        "got {}, expected {}",
        state.latent_heat_flux_w_m2,
        1306.007120768228
    );
}

fn close(actual: &[f64], expected: &[f64]) {
    assert_eq!(actual.len(), expected.len());
    for (&actual, &expected) in actual.iter().zip(expected) {
        assert!(
            (actual - expected).abs() < 5.0e-12,
            "{actual} != {expected}"
        );
    }
}

fn run_phase_change(
    temperature_k: &[f64],
    liquid_water_kg_m2: &[f64],
    ice_water_kg_m2: &[f64],
    snow_layers: usize,
    supercool_water: bool,
    surface_heat_flux_w_m2: f64,
) -> PhaseChangeState {
    let fact = vec![0.1; temperature_k.len()];
    let residual = vec![0.0; temperature_k.len()];
    let previous = vec![FREEZING_K; temperature_k.len()];
    phase_change(PhaseChangeInput {
        patch_type: 0,
        is_dry_lake: false,
        time_step_seconds: 3600.0,
        fact_seconds_per_j_m2_k: &fact,
        residual_heat_flux_w_m2: &residual,
        snow_layer_absorption_w_m2: None,
        surface_heat_flux_w_m2,
        soil_heat_flux_w_m2: surface_heat_flux_w_m2,
        snow_heat_flux_w_m2: surface_heat_flux_w_m2,
        snow_cover_fraction: 1.0,
        surface_heat_flux_temperature_derivative_w_m2_k: 0.0,
        previous_temperature_k: &previous,
        temperature_k,
        liquid_water_kg_m2,
        ice_water_kg_m2,
        snow_water_equivalent_kg_m2: 0.0,
        snow_depth_m: 0.0,
        snow_layers,
        split_soil_snow: false,
        supercool_water,
        soil_layer_thickness_m: &[0.1],
        soil_porosity: &[0.4],
        soil_residual_water: &[0.05],
        soil_suction_mm: &[-10.0],
        soil_hydraulic_model: &[SoilHydraulicModel::Campbell { bsw: 4.0 }],
    })
    .unwrap()
}

#[test]
fn melting_explicit_snow_exports_latent_heat_and_preserves_mass() {
    let state = run_phase_change(
        &[FREEZING_K + 1.0, FREEZING_K],
        &[0.0, 20.0],
        &[5.0, 0.0],
        1,
        false,
        100.0,
    );

    let melted = 100.0 * 3600.0 / LATENT_HEAT_FUSION_J_KG;
    assert_eq!(state.phase_flag, [1, 0]);
    assert!((state.thaw_mass_kg_m2[0] - melted).abs() < 1.0e-12);
    assert!((state.ice_water_kg_m2[0] + state.liquid_water_kg_m2[0] - 5.0).abs() < 1.0e-12);
    assert!((state.latent_heat_flux_w_m2 - 100.0).abs() < 1.0e-12);
    assert!((state.snow_melt_rate_kg_m2_s - melted / 3600.0).abs() < 1.0e-15);
}

#[test]
fn freezing_soil_moves_liquid_water_to_ice() {
    let state = run_phase_change(&[FREEZING_K - 2.0], &[10.0], &[0.0], 0, false, -100.0);

    let frozen = 100.0 * 3600.0 / LATENT_HEAT_FUSION_J_KG;
    assert_eq!(state.phase_flag, [2]);
    assert!((state.freeze_mass_kg_m2[0] - frozen).abs() < 1.0e-12);
    assert!((state.liquid_water_kg_m2[0] + state.ice_water_kg_m2[0] - 10.0).abs() < 1.0e-12);
    assert_eq!(state.temperature_k, [FREEZING_K]);
}

#[test]
fn supercool_soil_water_stays_liquid_below_the_cooled_limit() {
    let state = run_phase_change(&[FREEZING_K - 3.0], &[1.0], &[0.0], 0, true, -100.0);

    assert_eq!(state.phase_flag, [0]);
    assert_eq!(state.liquid_water_kg_m2, [1.0]);
    assert_eq!(state.ice_water_kg_m2, [0.0]);
}

#[test]
fn supercool_limit_uses_zero_residual_water_for_van_genuchten() {
    let model = [SoilHydraulicModel::VanGenuchten {
        alpha_vgm: 0.01,
        n_vgm: 1.5,
        l_vgm: 0.5,
        sc_vgm: 0.99,
        fc_vgm: 1.0,
    }];
    let temp = [FREEZING_K - 20.0];
    let fact = [0.1];
    let residual = [0.0];
    let prev = [FREEZING_K - 20.0];
    let liq = [10.0];
    let ice = [0.0];
    let state = phase_change(PhaseChangeInput {
        patch_type: 0,
        is_dry_lake: false,
        time_step_seconds: 1800.0,
        fact_seconds_per_j_m2_k: &fact,
        residual_heat_flux_w_m2: &residual,
        snow_layer_absorption_w_m2: None,
        surface_heat_flux_w_m2: 0.0,
        soil_heat_flux_w_m2: 0.0,
        snow_heat_flux_w_m2: 0.0,
        snow_cover_fraction: 0.0,
        surface_heat_flux_temperature_derivative_w_m2_k: 0.0,
        previous_temperature_k: &prev,
        temperature_k: &temp,
        liquid_water_kg_m2: &liq,
        ice_water_kg_m2: &ice,
        snow_water_equivalent_kg_m2: 0.0,
        snow_depth_m: 0.0,
        snow_layers: 0,
        split_soil_snow: false,
        supercool_water: true,
        soil_layer_thickness_m: &[0.1],
        soil_porosity: &[0.4],
        soil_residual_water: &[0.10],
        soil_suction_mm: &[-10.0],
        soil_hydraulic_model: &model,
    })
    .unwrap();
    // With soil_residual_water = 0.10 and dz = 0.1 m, old code pinned supercool >= 10.0 kg/m2.
    // With vl_r = 0.0, frozen soil at -20 K freezes most of the 10 kg/m2 water.
    assert!(
        state.liquid_water_kg_m2[0] < 9.5 && state.ice_water_kg_m2[0] > 0.5,
        "expected supercooled limit below theta_r, got liq={} ice={}",
        state.liquid_water_kg_m2[0],
        state.ice_water_kg_m2[0]
    );
}

#[test]
fn snicar_absorption_melts_an_internal_snow_layer() {
    let fact = [0.1, 0.1, 0.1];
    let residual = [0.0, 0.0, 0.0];
    let previous = [FREEZING_K; 3];
    let absorption = [0.0, 50.0, 0.0];
    let state = phase_change(PhaseChangeInput {
        patch_type: 0,
        is_dry_lake: false,
        time_step_seconds: 3600.0,
        fact_seconds_per_j_m2_k: &fact,
        residual_heat_flux_w_m2: &residual,
        snow_layer_absorption_w_m2: Some(&absorption),
        surface_heat_flux_w_m2: 0.0,
        soil_heat_flux_w_m2: 0.0,
        snow_heat_flux_w_m2: 0.0,
        snow_cover_fraction: 1.0,
        surface_heat_flux_temperature_derivative_w_m2_k: 0.0,
        previous_temperature_k: &previous,
        temperature_k: &[FREEZING_K, FREEZING_K + 1.0, FREEZING_K],
        liquid_water_kg_m2: &[0.0, 0.0, 20.0],
        ice_water_kg_m2: &[5.0, 5.0, 0.0],
        snow_water_equivalent_kg_m2: 0.0,
        snow_depth_m: 0.0,
        snow_layers: 2,
        split_soil_snow: false,
        supercool_water: false,
        soil_layer_thickness_m: &[0.1],
        soil_porosity: &[0.4],
        soil_residual_water: &[0.05],
        soil_suction_mm: &[-10.0],
        soil_hydraulic_model: &[SoilHydraulicModel::Campbell { bsw: 4.0 }],
    })
    .unwrap();

    assert_eq!(state.phase_flag, [0, 1, 0]);
    assert!((state.thaw_mass_kg_m2[1] - 50.0 * 3600.0 / LATENT_HEAT_FUSION_J_KG).abs() < 1.0e-12);
}

/// `MOD_Thermal.F90:539-540` 的 `htvp`：只有表层"零液态水 + 有冰"时才用升华潜热。
///
/// 四种组合都要钉住，尤其是"有液态水"与"完全干"这两种 —— 写成无条件的
/// `hvap + hfus` 时它们会一起错，而在无雪算例上只有它们会出现，于是错误
/// 永远不会被黄金回归发现（实测冬季窗口正是如此）。
#[test]
fn ground_latent_heat_follows_the_surface_layer_ice_test() {
    let hvap = 2.501e6;
    // 纯冰：升华。
    assert_eq!(
        ground_latent_heat_j_kg(hvap, 0.0, 4.3),
        hvap + LATENT_HEAT_FUSION_J_KG
    );
    // 有液态水：不论有多少冰，都是汽化。
    assert_eq!(ground_latent_heat_j_kg(hvap, 6.0, 4.3), hvap);
    assert_eq!(ground_latent_heat_j_kg(hvap, 1.0e-12, 4.3), hvap);
    // 完全干（无冰无液态水）：边界 `wice > 0` 不成立，仍是汽化。
    assert_eq!(ground_latent_heat_j_kg(hvap, 0.0, 0.0), hvap);
    // 负的液态水（数值噪声）按"零液态水"处理，与上游的 `<= 0.` 一致。
    assert_eq!(
        ground_latent_heat_j_kg(hvap, -1.0e-18, 2.0),
        hvap + LATENT_HEAT_FUSION_J_KG
    );
}
