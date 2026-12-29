use super::*;

#[test]
fn pft_sum_is_a_fused_chain_from_zero() {
    let terms = [(0.1, 0.6), (0.3, 0.25), (0.7, 0.15)];
    let expected = 0.7f64.contract(0.15, 0.3f64.contract(0.25, 0.1f64.contract(0.6, 0.0)));
    assert_eq!(pft_sum(terms).to_bits(), expected.to_bits());
}

fn column(lai: f64, sai: f64) -> PftColumn {
    PftColumn {
        leaf: LeafTemperatureState {
            leaf_temperature_k: 280.0,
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
        temporal_leaf_area_index: lai,
        temporal_stem_area_index: sai,
        leaf_area_index: lai,
        stem_area_index: sai,
        sunlit_absorption: [[0.3, 0.2], [0.1, 0.05]],
        shaded_absorption: [[0.2, 0.1], [0.05, 0.02]],
        thermal_gap_fraction: 0.4,
        shade_fraction: MISSING,
        direct_extinction: 0.8,
        diffuse_extinction: 0.7,
        reference_temperature_k: 280.0,
        reference_humidity: 0.004,
        stomatal_resistance_s_m: 100.0,
        momentum_roughness_m: 0.1,
        maximum_sunlit_leaf_conductance: 0.0,
        maximum_shaded_leaf_conductance: 0.0,
        sunlit_leaf_area_index: 0.0,
        shaded_leaf_area_index: 0.0,
        assimilation_mol_m2_s: 0.0,
        respiration_mol_m2_s: 0.0,
    }
}

fn parameters(class: i32, fraction: f64) -> PftParameters {
    PftParameters {
        class,
        fraction,
        canopy_top_m: 10.0,
        crown_aspect_ratio: 1.0,
        canopy_bottom_m: 1.0,
        optics: LeafOptics {
            chil: 0.01,
            reflectance: [[0.07, 0.16], [0.35, 0.39]],
            transmittance: [[0.05, 0.001], [0.1, 0.001]],
        },
        biochemistry: crate::ClassConstants::new(crate::LandCoverScheme::Igbp, 1)
            .unwrap()
            .biochemistry(),
        inverse_sqrt_leaf_dimension_m_neg_half: 5.0,
        wue_lambda: 1000.0,
        root_fraction: vec![0.5, 0.5],
        canopy_layer: 1,
        evergreen: false,
        leaf_longevity_years: 1.0,
        crown_m: None,
        plant_hydraulic_traits: crate::ClassConstants::new(crate::LandCoverScheme::Igbp, 1)
            .unwrap()
            .plant_hydraulic_traits(crate::PlantHydraulicOverrides::default()),
    }
}

/// `netsolar` 把无冠层 PFT 的 `ssun_p`/`ssha_p` **持久地**清零，patch 值取聚合。
#[test]
fn bare_pft_absorption_is_cleared_before_the_patch_aggregate() {
    let mut patch = PftPatch::new(
        vec![parameters(0, 0.25), parameters(1, 0.75)],
        vec![column(0.0, 0.0), column(2.0, 0.5)],
        2,
    )
    .unwrap();
    let mut radiation = crate::cold_start_broadband_radiation(
        0,
        crate::SoilReflectance {
            saturated_visible: 0.1,
            dry_visible: 0.2,
            saturated_near_infrared: 0.2,
            dry_near_infrared: 0.4,
        },
        10.0,
        0.1,
        parameters(1, 1.0).optics,
        2.0,
        0.5,
        0.0,
        0.5,
        true,
        false,
        false,
    )
    .unwrap();
    aggregate_pft_absorption(&mut patch, &mut radiation);
    assert_eq!(patch.columns[0].sunlit_absorption, [[0.0; 2]; 2]);
    assert_eq!(
        radiation.sunlit_absorption[0][0].to_bits(),
        0.3f64.contract(0.75, 0.0f64.contract(0.25, 0.0)).to_bits()
    );
}

/// `snowfraction_pftwrap`：`DEF_VEG_SNOW` 下树木按冠层上下界算埋没，其余 PFT 走 `z0m_p`。
#[test]
fn tree_burial_uses_the_canopy_bounds_under_vegetation_snow() {
    let mut patch = PftPatch::new(
        vec![parameters(13, 0.5), parameters(4, 0.5)],
        vec![column(1.0, 0.2), column(3.0, 1.0)],
        2,
    )
    .unwrap();
    let fraction = pft_snow_fraction(&mut patch, 0.01, 100.0, 0.5, 1.0, true).unwrap();
    // 树：(0.5 - 1.0)/(10 - 1) 夹到 0 ⇒ 未被埋。
    assert_eq!(patch.columns[1].vegetation_free_fraction, 1.0);
    // 草：`wt = 0.1*snowdp/z0m_p`，`wt/(1+wt)`。
    let buried = 0.1 * 0.5 / 0.1;
    let buried = buried / (1.0 + buried);
    assert_eq!(patch.columns[0].vegetation_free_fraction, 1.0 - buried);
    assert_eq!(
        fraction.vegetation_free_fraction,
        pft_sum([(1.0 - buried, 0.5), (1.0, 0.5)])
    );
    assert_eq!(fraction.vegetation_snow_fraction, buried.contract(0.5, 0.0));
}

/// PC 的三维段截在第一个作物 PFT 前；关掉 `DEF_PC_CROP_SPLIT` 时全部 PFT 都进三维。
#[test]
fn plant_community_stops_the_three_dimensional_range_at_the_first_crop() {
    let mut patch = PftPatch::new(
        vec![parameters(1, 0.5), parameters(13, 0.3), parameters(15, 0.2)],
        vec![column(2.0, 0.5), column(1.0, 0.2), column(3.0, 0.3)],
        2,
    )
    .unwrap();
    patch.plant_community = true;
    assert_eq!(patch.plant_community_pfts().unwrap(), 2);
    patch.pc_crop_split = false;
    assert_eq!(patch.plant_community_pfts().unwrap(), 3);

    // 作物之后再出现自然 PFT：上游两种冠层都不算它，Rust 拒绝。
    let mut odd = PftPatch::new(
        vec![parameters(15, 0.5), parameters(1, 0.5)],
        vec![column(2.0, 0.5), column(1.0, 0.2)],
        2,
    )
    .unwrap();
    odd.plant_community = true;
    assert!(odd.plant_community_pfts().is_err());
}

/// `DEF_PC_RAD_1D = .true.`：PC 模式下短波反照率全部走一维双流，但自然 PFT 仍保留
/// `ThreeDCanopy_wrap` 计算的 `shade_fraction` 供 `LeafTemperaturePC` 使用。
#[test]
fn pc_rad_1d_uses_two_stream_for_all_pfts_and_preserves_shade_fraction() {
    let make_patch = |pc_rad_1d| {
        let mut p1 = parameters(1, 0.5);
        p1.canopy_layer = 3;
        let mut p2 = parameters(13, 0.3);
        p2.canopy_layer = 1;
        let mut p3 = parameters(15, 0.2);
        p3.canopy_layer = 1;
        let mut patch = PftPatch::new(
            vec![p1, p2, p3],
            vec![column(3.0, 0.5), column(2.0, 0.3), column(2.5, 0.2)],
            2,
        )
        .unwrap();
        patch.plant_community = true;
        patch.pc_crop_split = true;
        patch.pc_rad_1d = pc_rad_1d;
        patch
    };

    let ground = ColdStartGroundAlbedo {
        ground: [[0.10, 0.12], [0.22, 0.25]],
        soil: [[0.10, 0.12], [0.22, 0.25]],
        snow: [[0.80, 0.80], [0.55, 0.55]],
        snow_age: 0.0,
    };
    let cosine_zenith = 0.7;
    let lsai = 0.5 * 3.5 + 0.3 * 2.3 + 0.2 * 2.7;

    let mut rad_3d = ColdStartRadiation {
        albedo: [[0.0; 2]; 2],
        sunlit_absorption: [[0.0; 2]; 2],
        shaded_absorption: [[0.0; 2]; 2],
        soil_absorption: [[0.0; 2]; 2],
        snow_absorption: [[0.0; 2]; 2],
        transmission: None,
        snow_age: 0.0,
        thermal_gap_fraction: 0.5,
        direct_extinction: 0.0,
        diffuse_extinction: 0.0,
    };
    let mut patch_3d = make_patch(false);
    pc_canopy_radiation(
        &mut patch_3d,
        ground,
        cosine_zenith,
        lsai,
        false,
        &mut rad_3d,
    )
    .unwrap();

    let mut rad_1d = rad_3d.clone();
    rad_1d.thermal_gap_fraction = 0.5;
    let mut patch_1d = make_patch(true);
    pc_canopy_radiation(
        &mut patch_1d,
        ground,
        cosine_zenith,
        lsai,
        false,
        &mut rad_1d,
    )
    .unwrap();

    // Compare against pure PFT 1D two-stream aggregation.
    let mut patch_pft = make_patch(false);
    patch_pft.plant_community = false;
    let mut states = Vec::new();
    for (p, c) in patch_pft
        .parameters
        .iter()
        .zip(patch_pft.columns.iter_mut())
    {
        states.push(pft_two_stream(p, c, ground, cosine_zenith, false).unwrap());
    }
    let fracs: Vec<f64> = patch_pft.fractions().collect();
    let expected = aggregate_pft_radiation(&states, &fracs, lsai, Some(&ground)).unwrap();

    assert_eq!(rad_1d.albedo, expected.albedo);
    assert_eq!(rad_1d.sunlit_absorption, expected.sunlit_absorption);
    assert_eq!(rad_1d.shaded_absorption, expected.shaded_absorption);
    // Natural PFTs keep the 3D shade_fraction for LeafTemperaturePC.
    assert_eq!(
        patch_1d.columns[0].shade_fraction,
        patch_3d.columns[0].shade_fraction
    );
    assert_eq!(
        patch_1d.columns[1].shade_fraction,
        patch_3d.columns[1].shade_fraction
    );
    assert!(patch_1d.columns[0].shade_fraction.is_finite());
    // Crop PFT keeps sentinel.
    assert_eq!(patch_1d.columns[2].shade_fraction, MISSING);
    // 1D two-stream differs from 3D on the same optics/state.
    assert_ne!(rad_1d.albedo[1][0], rad_3d.albedo[1][0]);

    // A bare natural PFT skips twostream_mod and retains the 3D extinction.
    for (patch, radiation) in [(&mut patch_1d, &mut rad_1d), (&mut patch_3d, &mut rad_3d)] {
        patch.columns[1] = column(0.0, 0.0);
        pc_canopy_radiation(
            patch,
            ground,
            cosine_zenith,
            lsai - 0.3 * 2.3,
            false,
            radiation,
        )
        .unwrap();
    }
    assert_eq!(
        patch_1d.columns[1].direct_extinction,
        patch_3d.columns[1].direct_extinction
    );
    assert_eq!(
        patch_1d.columns[1].diffuse_extinction,
        patch_3d.columns[1].diffuse_extinction
    );
}
