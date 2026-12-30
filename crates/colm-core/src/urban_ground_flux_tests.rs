use super::*;

#[test]
fn urban_ground_flux_matches_upstream_similarity_iteration() {
    let state = urban_ground_flux(input()).unwrap();
    // Standalone gfortran run of MOD_Urban_GroundFlux.F90 with input().
    close(state.reference_temperature_k, 2.950_097_957_243_695_5e2);
    close(state.reference_specific_humidity, 6.999_189_516_742_53e-3);
    close(state.momentum_roughness_m, 2e-3);
    close(state.heat_roughness_m, 1.401_928_105_240_368e-3);
    close(state.dimensionless_height, 2.0);
    close(state.friction_velocity_m_s, 7.004_789_936_018_829e-2);
    close(state.moisture_scale, -2.269_636_699_387_979_6e-4);
    close(state.temperature_scale_k, 2.743_145_564_245_130_3);
    close(state.momentum_similarity, 1.827_321_035_593_378_4e1);
    close(state.heat_similarity, 8.367_964_775_089_204);
    close(state.moisture_similarity, 8.367_964_775_089_204);
}

#[test]
fn urban_ground_flux_rejects_no_ground_cover() {
    let mut invalid = input();
    invalid.cover_fraction[0] = 1.0;
    assert!(urban_ground_flux(invalid).is_err());
}

fn input() -> UrbanGroundFluxInput {
    UrbanGroundFluxInput {
        wind_height_m: 30.0,
        temperature_height_m: 2.0,
        humidity_height_m: 2.0,
        reference_specific_humidity: 0.007,
        reference_wind_m_s: 3.2,
        reference_temperature_k: 295.0,
        potential_temperature_k: 294.0,
        virtual_potential_temperature_k: 295.2,
        land_roughness_m: 0.03,
        snow_roughness_m: 0.002,
        impervious_snow_fraction: 0.35,
        impervious_has_snow_layers: false,
        impervious_surface_liquid_water_kg_m2: 0.2,
        impervious_surface_ice_kg_m2: 0.1,
        cover_fraction: [0.12, 0.1, 0.08, 0.4, 0.3, 0.0],
        impervious_temperature_k: 300.0,
        pervious_temperature_k: 297.0,
        impervious_specific_humidity: 0.013,
        pervious_specific_humidity: 0.011,
    }
}

fn close(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() < 5.0e-12,
        "{actual} != {expected}"
    );
}

#[test]
fn sealed_dry_road_has_no_moisture_exchange() {
    let mut road = input();
    road.cover_fraction[3] += road.cover_fraction[4];
    road.cover_fraction[4] = 0.0;
    road.impervious_surface_liquid_water_kg_m2 = 0.0;
    road.impervious_surface_ice_kg_m2 = 0.0;
    let state = urban_ground_flux(road).unwrap();
    close(state.moisture_scale, 0.0);
    close(
        state.reference_specific_humidity,
        road.reference_specific_humidity,
    );
}
