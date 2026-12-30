use super::*;

/// 单层时 `taf = FMA(wah, thm, wgh*tg) + wlhl`（`MOD_LeafTemperaturePC.F90:1380`），
/// 且 `fact = facq = 1`。
#[test]
fn single_layer_canopy_air_uses_the_fused_air_term() {
    let (wah, wgh, waq, wgq) = (
        [0.3, 0.0, 0.0],
        [0.5, 0.0, 0.0],
        [0.2, 0.0, 0.0],
        [0.6, 0.0, 0.0],
    );
    let (wlhl, wlql) = ([55.0, 0.0, 0.0], [0.0007, 0.0, 0.0]);
    let (mut taf, mut qaf, mut fact, mut facq) = ([0.0; 3], [0.0; 3], 0.0, 0.0);
    solve_canopy_air(
        1, 0, 0, 281.0, 279.0, 0.004, 0.005, &wah, &wgh, &waq, &wgq, &wlhl, &wlql, &mut taf,
        &mut qaf, &mut fact, &mut facq,
    );
    assert_eq!(taf[0], 0.3f64.contract(281.0, 0.5 * 279.0) + 55.0);
    assert_eq!(qaf[0], 0.2f64.contract(0.004, 0.6 * 0.005) + 0.0007);
    assert_eq!((fact, facq), (1.0, 1.0));
}

/// 叶面凝结在冰点以下记进冠层雪，`ldew = ldew_rain + ldew_snow`（`:1917-1932`）。
#[test]
fn frost_on_a_cold_canopy_adds_to_the_snow_pool() {
    let mut water = CanopyWater {
        total_mm: 0.1,
        rain_mm: 0.0,
        snow_mm: 0.1,
    };
    let (mut fwet_snow, mut tl) = (0.0, 260.0);
    update_pc_canopy_water(
        &mut water,
        &mut fwet_snow,
        &mut tl,
        -1.0e-5,
        2.0,
        1800.0,
        true,
    );
    assert_eq!(water.snow_mm, 1800.0f64.contract(1.0e-5, 0.1));
    assert_eq!(water.rain_mm, 0.0);
    assert_eq!(water.total_mm, water.rain_mm + water.snow_mm);
    assert!(fwet_snow > 0.0 && fwet_snow <= 1.0);
    assert_eq!(tl, 260.0);
}

fn pc_sample_input(
    htop: f64,
    mode: crate::ObservationHeightMode,
    h: f64,
) -> LeafTemperatureInput<'static> {
    LeafTemperatureInput {
        time_step_seconds: 1800.0,
        colm2024: None,
        maximum_dew_mm: 0.1,
        leaf_area_index: 2.0,
        stem_area_index: 0.5,
        canopy_top_height_m: htop,
        inverse_sqrt_leaf_dimension_m_neg_half: 10.0,
        biochemistry: crate::ClassConstants::new(crate::LandCoverScheme::Igbp, 1)
            .unwrap()
            .biochemistry(),
        soil_water_stress_sunlit: 0.7,
        soil_water_stress_shaded: 0.7,
        wue_lambda: 2.0,
        direct_extinction: 0.5,
        diffuse_extinction: 0.7,
        wind_height_m: h,
        temperature_height_m: h,
        humidity_height_m: h,
        eastward_wind_m_s: 2.5,
        northward_wind_m_s: 0.8,
        reference_air_temperature_k: 292.0,
        potential_temperature_k: 292.0,
        virtual_potential_temperature_k: 293.0,
        reference_specific_humidity: 0.008,
        surface_pressure_pa: 101_325.0,
        air_density_kg_m3: 1.2,
        sunlit_absorbed_par_w_m2: 200.0,
        shaded_absorbed_par_w_m2: 50.0,
        canopy_absorbed_solar_w_m2: 180.0,
        atmospheric_longwave_w_m2: 340.0,
        sunlit_fraction: 0.5,
        canopy_longwave_gap_fraction: 0.2,
        oxygen_partial_pressure_pa: 21_200.0,
        atmospheric_co2_pa: 40.0,
        soil_roughness_m: 0.01,
        snow_roughness_m: 0.0024,
        boundary_layer_height_m: None,
        snow_cover_fraction: 0.0,
        ground_obukhov_length_m: -100.0,
        transpiration_limit_kg_m2_s: 1.0e-3,
        ground_temperature_k: 291.0,
        soil_surface_temperature_k: 291.0,
        snow_surface_temperature_k: 270.0,
        ground_specific_humidity: 0.007,
        soil_specific_humidity: 0.007,
        snow_specific_humidity: 0.004,
        ground_humidity_temperature_slope_k: 4.0e-4,
        soil_surface_resistance_s_m: 100.0,
        ground_emissivity: 0.96,
        precipitation_temperature_k: 292.0,
        intercepted_rain_kg_m2_s: 0.0,
        intercepted_snow_kg_m2_s: 0.0,
        ground_latent_heat_j_kg: 2.5104e6,
        plant_hydraulics: None,
        ozone: None,
        options: crate::LeafTemperatureOptions {
            observation_height_mode: mode,
            vegetation_snow: false,
            ..Default::default()
        },
    }
}

fn pc_sample_pft(htop: f64) -> (PftParameters, PftColumn, PcPftDrive) {
    let class = crate::ClassConstants::new(crate::LandCoverScheme::Igbp, 1).unwrap();
    let params = PftParameters {
        class: 1,
        fraction: 1.0,
        canopy_top_m: htop,
        crown_aspect_ratio: 1.0,
        canopy_bottom_m: 1.0,
        optics: crate::LeafOptics {
            chil: 0.01,
            reflectance: [[0.07, 0.16], [0.35, 0.39]],
            transmittance: [[0.05, 0.001], [0.1, 0.001]],
        },
        biochemistry: class.biochemistry(),
        inverse_sqrt_leaf_dimension_m_neg_half: 10.0,
        wue_lambda: 2.0,
        root_fraction: vec![0.5, 0.5],
        canopy_layer: 1,
        evergreen: true,
        leaf_longevity_years: 2.0,
        crown_m: None,
        plant_hydraulic_traits: class
            .plant_hydraulic_traits(crate::PlantHydraulicOverrides::default()),
    };
    let col = PftColumn {
        leaf: crate::LeafTemperatureState {
            leaf_temperature_k: 290.0,
            canopy_water: CanopyWater {
                total_mm: 0.0,
                rain_mm: 0.0,
                snow_mm: 0.0,
            },
            plant_hydraulics: None,
            ozone: None,
        },
        wet_snow_fraction: 0.0,
        vegetation_free_fraction: 1.0,
        temporal_leaf_area_index: 2.0,
        temporal_stem_area_index: 0.5,
        leaf_area_index: 2.0,
        stem_area_index: 0.5,
        sunlit_absorption: [[0.3, 0.2], [0.1, 0.05]],
        shaded_absorption: [[0.2, 0.1], [0.05, 0.02]],
        thermal_gap_fraction: 0.2,
        shade_fraction: 0.8,
        direct_extinction: 0.5,
        diffuse_extinction: 0.7,
        reference_temperature_k: 292.0,
        reference_humidity: 0.008,
        stomatal_resistance_s_m: 100.0,
        momentum_roughness_m: 0.1,
        maximum_sunlit_leaf_conductance: 0.0,
        maximum_shaded_leaf_conductance: 0.0,
        sunlit_leaf_area_index: 1.0,
        shaded_leaf_area_index: 1.0,
        assimilation_mol_m2_s: 0.0,
        respiration_mol_m2_s: 0.0,
    };
    let drive = PcPftDrive {
        canopy_layer: 1,
        fcover: 1.0,
        par_sunlit_w_m2: 200.0,
        par_shaded_w_m2: 50.0,
        sunlit_fraction: 0.5,
        absorbed_solar_w_m2: 180.0,
        retained_rain_kg_m2_s: 0.0,
        retained_snow_kg_m2_s: 0.0,
        maximum_transpiration_kg_m2_s: 5.0e-5,
        soil_water_stress: 0.65,
    };
    (params, col, drive)
}

#[test]
fn pc_preserves_eroot_inputs_always_on_clai_and_tl_old_storage() {
    let htop = 15.0;
    let (params, col0, drive) = pc_sample_pft(htop);
    let mut cols = [col0];
    let tl_old = cols[0].leaf.leaf_temperature_k;
    let leaf = pc_sample_input(htop, crate::ObservationHeightMode::Absolute, 30.0);
    let (_patch, fluxes) =
        leaf_temperature_pc(leaf, 292.0, 0.01, 0.3, &[params], &mut cols, &[drive])
            .unwrap()
            .expect("vegetated PC canopy solves");
    assert_eq!(fluxes[0].rstfacsun, 0.65);
    assert_eq!(fluxes[0].rstfacsha, 0.65);
    assert!(
        fluxes[0].etr > 0.0 && fluxes[0].etr <= drive.maximum_transpiration_kg_m2_s,
        "PC non-PHS transpiration must use eroot limit instead of 0: {}",
        fluxes[0].etr
    );
    assert!(fluxes[0].etrsun > 0.0 && fluxes[0].etrsha > 0.0);
    assert!((fluxes[0].etrsun + fluxes[0].etrsha - fluxes[0].etr).abs() < 1.0e-15);
    let expected_clai = 0.2 * (2.0 + 0.5) * WATER_HEAT_CAPACITY_J_KG_K;
    let expected_dheatl =
        expected_clai / leaf.time_step_seconds * (cols[0].leaf.leaf_temperature_k - tl_old);
    assert!(fluxes[0].dheatl.abs() > 0.1);
    assert!((fluxes[0].dheatl - expected_dheatl).abs() < 1.0e-12);
}

#[test]
fn pc_relative_height_and_rsl_cap_match_fortran_contract() {
    let htop = 20.0;
    let (params, col_base, drive) = pc_sample_pft(htop);
    let roughness = canopy_roughness(2.5, htop, 1.0).unwrap();

    // 相对高度护栏：displa + rel_h 与 htop + 1.0 取大。
    for rel_h in [2.0_f64, 15.0] {
        let expected_h = (roughness.displacement_height_m + rel_h).max(htop + 1.0);
        let mut cols_rel = [col_base];
        let mut cols_abs = [col_base];
        let (rel, _) = leaf_temperature_pc(
            pc_sample_input(htop, crate::ObservationHeightMode::RelativeToCanopy, rel_h),
            292.0,
            0.01,
            0.3,
            std::slice::from_ref(&params),
            &mut cols_rel,
            &[drive],
        )
        .unwrap()
        .unwrap();
        let (abs, _) = leaf_temperature_pc(
            pc_sample_input(htop, crate::ObservationHeightMode::Absolute, expected_h),
            292.0,
            0.01,
            0.3,
            std::slice::from_ref(&params),
            &mut cols_abs,
            &[drive],
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            cols_rel[0].leaf.leaf_temperature_k,
            cols_abs[0].leaf.leaf_temperature_k
        );
        assert_eq!(rel.tref, abs.tref);
        assert_eq!(rel.zol, abs.zol);
    }

    // 强稳定粗糙林冠下：zeta 被限制在 zeta_max < 1.5，且 2 m 温湿度不越界。
    let mut stable_leaf = pc_sample_input(htop, crate::ObservationHeightMode::Absolute, 30.0);
    stable_leaf.eastward_wind_m_s = 0.5;
    stable_leaf.northward_wind_m_s = 0.2;
    stable_leaf.reference_air_temperature_k = 285.0;
    stable_leaf.potential_temperature_k = 285.0;
    stable_leaf.virtual_potential_temperature_k = 286.0;
    stable_leaf.ground_temperature_k = 265.0;
    stable_leaf.soil_surface_temperature_k = 265.0;
    stable_leaf.reference_specific_humidity = 0.006;
    stable_leaf.ground_specific_humidity = 0.002;
    stable_leaf.soil_specific_humidity = 0.002;
    stable_leaf.canopy_absorbed_solar_w_m2 = 0.0;
    stable_leaf.sunlit_absorbed_par_w_m2 = 0.0;
    stable_leaf.shaded_absorbed_par_w_m2 = 0.0;
    stable_leaf.atmospheric_longwave_w_m2 = 200.0;
    let mut stable_col = col_base;
    stable_col.leaf.leaf_temperature_k = 268.0;
    let mut stable_drive = drive;
    stable_drive.absorbed_solar_w_m2 = 0.0;
    stable_drive.par_sunlit_w_m2 = 0.0;
    stable_drive.par_shaded_w_m2 = 0.0;
    let (patch, _) = leaf_temperature_pc(
        stable_leaf,
        285.0,
        0.01,
        0.1,
        &[params],
        &mut [stable_col],
        &[stable_drive],
    )
    .unwrap()
    .unwrap();
    let zeta_max =
        1.0 + 4.0 * (-(((patch.z0m - stable_leaf.soil_roughness_m).max(0.0) / 0.15).powi(2))).exp();
    assert!(zeta_max < 1.5, "got zeta_max={zeta_max}");
    assert!(
        patch.zol > 0.0 && patch.zol <= zeta_max + 1.0e-12,
        "zol={} > {zeta_max}",
        patch.zol
    );
    assert!(patch.tref <= stable_leaf.reference_air_temperature_k);
    assert!(
        patch.tref
            >= stable_leaf
                .ground_temperature_k
                .min(stable_col.leaf.leaf_temperature_k)
    );
    assert!(patch.qref <= stable_leaf.reference_specific_humidity);
    assert!(patch.qref >= stable_leaf.ground_specific_humidity);
}

#[test]
fn pc_non_phs_enforces_transpiration_cap_and_splits_sun_sha() {
    let htop = 15.0;
    let (params, col, mut drive) = pc_sample_pft(htop);
    let leaf = pc_sample_input(htop, crate::ObservationHeightMode::Absolute, 30.0);

    // 第一个上限仅在最后一次叶温线性修正后被突破，旧代码超出约 6.44e-12 kg m⁻² s⁻¹。
    for limit in [3.114_472_911_612_599_4e-5, 0.0] {
        drive.maximum_transpiration_kg_m2_s = limit;
        let (patch, fluxes) = leaf_temperature_pc(
            leaf,
            292.0,
            0.01,
            0.3,
            std::slice::from_ref(&params),
            &mut [col],
            &[drive],
        )
        .unwrap()
        .unwrap();
        let f = &fluxes[0];
        assert_eq!(f.etr, limit);
        assert_eq!(f.fevpl, f.etr); // 干冠层无截留水蒸发。
        if limit > 0.0 {
            assert!(f.etrsun > f.etrsha && f.etrsha > 0.0);
            assert!((f.etrsun + f.etrsha - f.etr).abs() < 1.0e-15);
        } else {
            assert_eq!((f.etrsun, f.etrsha), (0.0, 0.0));
        }

        // 单 PFT、无降水时，冠层净辐射应等于感热、潜热和热储变化之和。
        let ground_longwave = leaf.ground_emissivity
            * (patch.dlrad - STEFAN_BOLTZMANN * fourth(leaf.ground_temperature_k));
        let net_radiation = drive.absorbed_solar_w_m2 + leaf.atmospheric_longwave_w_m2
            - patch.ulrad
            - ground_longwave;
        let energy = f.fsenl + LATENT_HEAT_VAPORIZATION_J_KG * f.fevpl + f.dheatl;
        assert!((net_radiation - energy).abs() < 1.0e-9);
    }
}
