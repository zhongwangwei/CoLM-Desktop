use super::*;
use crate::{SoilHydraulicModel, SoilThermalInput, ThermalConductivityScheme, FREEZING_K};

const SOIL_THERMAL: SoilThermalInput = SoilThermalInput {
    gravel_volume_fraction_of_solids: 0.12,
    organic_volume_fraction_of_solids: 0.08,
    sand_volume_fraction_of_solids: 0.42,
    pore_volume_fraction: 0.46,
    gravel_mass_fraction: 0.08,
    sand_mass_fraction: 0.37,
    solid_conductivity_w_m_k: 3.1,
    dry_heat_capacity_j_m3_k: 1.21e6,
    dry_conductivity_w_m_k: 0.24,
    saturated_unfrozen_conductivity_w_m_k: 1.83,
    saturated_frozen_conductivity_w_m_k: 2.72,
    balland_alpha: 0.24,
    balland_beta: 18.1,
    temperature_k: FREEZING_K,
    liquid_volume_fraction: 0.2,
    ice_volume_fraction: 0.0,
};

static SOIL_THERMALS: [SoilThermalInput; 2] = [SOIL_THERMAL, SOIL_THERMAL];

fn input() -> GroundTemperatureInput<'static> {
    GroundTemperatureInput {
        patch_type: 0,
        is_dry_lake: false,
        time_step_seconds: 1800.0,
        surface_temperature_factor: 0.5,
        crank_nicolson_factor: 0.5,
        thermal_conductivity_scheme: ThermalConductivityScheme::Johansen,
        soil_thermal_inputs: &SOIL_THERMALS,
        soil_porosity: &[0.46, 0.46],
        soil_residual_water: &[0.05, 0.05],
        soil_suction_mm: &[-100.0, -100.0],
        soil_hydraulic_model: &[
            SoilHydraulicModel::Campbell { bsw: 4.0 },
            SoilHydraulicModel::Campbell { bsw: 4.0 },
        ],
        snow_layers: 0,
        layer_thickness_m: &[0.1, 0.3],
        node_depth_m: &[0.05, 0.25],
        interface_depth_m: &[0.0, 0.1, 0.4],
        temperature_k: &[FREEZING_K, FREEZING_K],
        liquid_water_kg_m2: &[20.0, 80.0],
        ice_water_kg_m2: &[0.0, 0.0],
        snow_water_equivalent_kg_m2: 0.0,
        snow_depth_m: 0.0,
        snow_cover_fraction: 0.0,
        use_split_soil_snow: false,
        snow_layer_absorption_w_m2: None,
        absorbed_ground_shortwave_w_m2: 0.0,
        absorbed_soil_shortwave_w_m2: 0.0,
        absorbed_snow_shortwave_w_m2: 0.0,
        downward_longwave_w_m2: 5.67e-8 * FREEZING_K.powi(4),
        sensible_ground_w_m2: 0.0,
        sensible_soil_w_m2: 0.0,
        sensible_snow_w_m2: 0.0,
        evaporation_ground_kg_m2_s: 0.0,
        evaporation_soil_kg_m2_s: 0.0,
        evaporation_snow_kg_m2_s: 0.0,
        ground_flux_temperature_derivative_w_m2_k: 0.0,
        vaporization_heat_j_kg: 2.5e6,
        ground_emissivity: 1.0,
        rain_on_ground_kg_m2_s: 0.0,
        snow_on_ground_kg_m2_s: 0.0,
        precipitation_temperature_k: FREEZING_K,
        ground_temperature_k: FREEZING_K,
        soil_surface_temperature_k: FREEZING_K,
        snow_surface_temperature_k: FREEZING_K,
        supercool_water: false,
    }
}

#[test]
fn equilibrium_soil_column_stays_at_its_fortran_surface_balance() {
    colm_numeric::skip_unless_fused!();
    let state = ground_temperature(input()).unwrap();
    assert!(state
        .temperature_k
        .iter()
        .all(|value| (*value - FREEZING_K).abs() < 1.0e-11));
    // With smooth f_ice blending in soil_hcap_cond, zero-ice layers at FREEZING_K
    // use the unfrozen conductivity branch rather than jumping to frozen, shifting
    // the exact-balance corner residual so both layers sit at phase_flag == 0.
    assert_eq!(state.phase_flag, [0, 0]);
    assert_eq!(state.snow_freezing_rate_kg_m2_s, Vec::<f64>::new());
    assert!(state.interface_conductivity_w_m_k[0] > 0.0);
    assert_eq!(state.interface_conductivity_w_m_k[1], 0.0);
}

#[test]
fn surface_energy_can_melt_soil_ice_through_the_shared_phase_kernel() {
    let mut forcing = input();
    forcing.absorbed_ground_shortwave_w_m2 = 500.0;
    forcing.ice_water_kg_m2 = &[5.0, 0.0];
    let state = ground_temperature(forcing).unwrap();
    assert_eq!(state.phase_flag[0], 1);
    assert!(state.thaw_mass_kg_m2[0] > 0.0);
    assert!((state.liquid_water_kg_m2[0] + state.ice_water_kg_m2[0] - 25.0).abs() < 1.0e-12);
}

/// `MOD_Thermal.F90:485-486`：土壤 0.96，一旦有雪水当量或 patch 是湖就抬到 0.97。
///
/// 钉住这三条是为了防止有人把它"简化"成常量 —— 常量在无雪算例里完全正确，
/// 所以只有积雪融化那一步会错，而那种错在能量收支上很难看出来。
#[test]
fn ground_emissivity_follows_snow_water_and_lake_patch_type() {
    assert_eq!(ground_emissivity(0.0, 0), 0.96);
    assert_eq!(ground_emissivity(0.0, 3), 0.97);
    assert_eq!(ground_emissivity(1.0e-9, 0), 0.97);
    assert_eq!(ground_emissivity(31.0, 0), 0.97);
    assert_eq!(ground_emissivity(31.0, 3), 0.97);
}

#[test]
fn snow_soil_interface_uses_exact_series_harmonic_mean() {
    // Deep snow layer (0.20 m -> node at -0.10 m, distance to interface 0.10 m)
    // over thin top soil layer (0.0175 m -> node at +0.00875 m, distance 0.00875 m).
    let mut forcing = input();
    forcing.snow_layers = 1;
    forcing.layer_thickness_m = &[0.20, 0.0175, 0.3];
    forcing.node_depth_m = &[-0.10, 0.00875, 0.1675];
    forcing.interface_depth_m = &[-0.20, 0.0, 0.0175, 0.3175];
    forcing.temperature_k = &[265.0, 270.0, 272.0];
    forcing.liquid_water_kg_m2 = &[0.0, 5.0, 80.0];
    forcing.ice_water_kg_m2 = &[40.0, 0.0, 0.0];
    forcing.snow_water_equivalent_kg_m2 = 40.0;
    forcing.snow_depth_m = 0.20;
    forcing.snow_cover_fraction = 1.0;
    let state = ground_temperature(forcing).unwrap();
    // Compute expected snow thermal conductivity and soil layer 0 conductivity
    let rho = 40.0 / 0.20;
    let k_snow = 0.023 + (7.75e-5 * rho + 1.105e-6 * rho * rho) * (2.290 - 0.023);
    let mut soil0 = SOIL_THERMAL;
    soil0.temperature_k = 270.0;
    soil0.liquid_volume_fraction = 5.0 / (0.0175 * 1000.0);
    soil0.ice_volume_fraction = 0.0;
    let k_soil0 = soil_thermal_properties(soil0, ThermalConductivityScheme::Johansen)
        .unwrap()
        .conductivity_w_m_k;
    let exact_series = k_snow * k_soil0 * (0.00875 - (-0.10)) / (k_snow * 0.00875 + k_soil0 * 0.10);
    // Previously the hack clamped this up to >= 0.5 * k_soil0.
    assert!(exact_series < 0.5 * k_soil0);
    assert!(
        (state.interface_conductivity_w_m_k[0] - exact_series).abs() < 1.0e-12,
        "got {}, expected exact series {}",
        state.interface_conductivity_w_m_k[0],
        exact_series
    );
}

#[test]
fn ground_emissivity_with_satellite_respects_bounds_cap_and_snow_override() {
    assert_eq!(ground_emissivity_with_satellite(0.0, 0, None), 0.96);
    assert_eq!(ground_emissivity_with_satellite(0.0, 0, Some(0.91)), 0.91);
    assert_eq!(ground_emissivity_with_satellite(0.0, 0, Some(0.98)), 0.96);
    assert_eq!(ground_emissivity_with_satellite(0.0, 0, Some(0.5)), 0.96);
    assert_eq!(ground_emissivity_with_satellite(0.0, 0, Some(1.01)), 0.96);
    assert_eq!(
        ground_emissivity_with_satellite(0.0, 0, Some(f64::NAN)),
        0.96
    );
    assert_eq!(ground_emissivity_with_satellite(1.0, 0, Some(0.91)), 0.97);
    assert_eq!(ground_emissivity_with_satellite(0.0, 3, Some(0.91)), 0.97);
}
