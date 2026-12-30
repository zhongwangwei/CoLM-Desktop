use super::*;

fn close(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() < 1.0e-12,
        "got {actual:.17e}, expected {expected:.17e}"
    );
}

fn unstable() -> MoninObukhovInput {
    MoninObukhovInput {
        wind_height_m: 30.0,
        temperature_height_m: 28.0,
        humidity_height_m: 26.0,
        displacement_height_m: 0.0,
        momentum_roughness_m: 0.1,
        heat_roughness_m: 0.01,
        moisture_roughness_m: 0.01,
        obukhov_length_m: -100.0,
        stability_adjusted_wind_m_s: 4.0,
        // 默认算例（`DEF_USE_CBL_HEIGHT = .false.`）的强迫场里没有 `hpbl`。
        boundary_layer_height_m: None,
    }
}

#[test]
fn monin_obukhov_matches_current_fortran_in_unstable_and_stable_air() {
    let unstable_state = monin_obukhov(unstable()).unwrap();
    for (actual, expected) in [
        unstable_state.friction_velocity_m_s,
        unstable_state.heat_at_2m,
        unstable_state.moisture_at_2m,
        unstable_state.momentum_at_10m,
        unstable_state.momentum,
        unstable_state.heat,
        unstable_state.moisture,
    ]
    .into_iter()
    .zip([
        0.3129098830671598,
        5.159_827_204_460_502,
        5.159_827_204_460_502,
        4.333_366_626_521_974,
        5.113_293_272_544_519,
        6.911_964_179_361_94,
        6.879_824_694_003_546,
    ]) {
        close(actual, expected);
    }
    let stable = monin_obukhov(MoninObukhovInput {
        obukhov_length_m: 100.0,
        ..unstable()
    })
    .unwrap();
    close(stable.friction_velocity_m_s, 2.165_491_711_720_943_8e-1);
    close(stable.momentum, 7.388_622_137_595_068);
    close(stable.heat, 1.009_200_492_237_069_5e1);
    close(stable.moisture, 9.884_928_137_342_612);
    close(stable.heat_at_2m, 5.471_864_186_876_311);
    close(stable.moisture_at_2m, 5.471_864_186_876_311);
    close(stable.momentum_at_10m, 5.203_131_980_177_149);
}

#[test]
fn monin_obukhov_preserves_the_upstream_deeply_unstable_literals() {
    let state = monin_obukhov(MoninObukhovInput {
        wind_height_m: 30.0,
        temperature_height_m: 30.0,
        humidity_height_m: 30.0,
        displacement_height_m: 6.0,
        momentum_roughness_m: f77(0.002),
        heat_roughness_m: f77(0.002),
        moisture_roughness_m: f77(0.002),
        obukhov_length_m: -6.601_160_578_823_607,
        stability_adjusted_wind_m_s: 3.238_826_995_252_414,
        boundary_layer_height_m: None,
    })
    .unwrap();
    // Standalone gfortran run of MOD_FrictionVelocity:moninobuk.
    close(state.friction_velocity_m_s, 0.16990714903974613);
    close(state.heat_at_2m, 5.838661225674107);
    close(state.moisture_at_2m, 5.838661225674107);
    close(state.momentum_at_10m, 7.181720483433907);
    close(state.momentum, 7.624934003206092);
    close(state.heat, 6.512109834864207);
    close(state.moisture, 6.512109834864207);
}

#[test]
fn canopy_and_initialization_match_current_fortran() {
    let canopy = canopy_monin_obukhov(CanopyMoninObukhovInput {
        surface: unstable(),
        top_layer_displacement_m: 12.0,
        top_layer_roughness_m: 0.1,
        canopy_top_height_m: 15.0,
    })
    .unwrap();
    close(canopy.momentum_at_canopy_top, 4.634_609_371_675_532);
    close(canopy.heat_at_top_layer, 6.489_008_581_057_643);
    close(canopy.moisture_at_top_layer, 6.489_008_581_057_643);
    close(canopy.canopy_top_heat_similarity, 5.423_261_445_466_404e-1);

    let initial = initialize_monin_obukhov(MoninObukhovInitialInput {
        reference_wind_m_s: 3.0,
        potential_temperature_k: 280.0,
        reference_temperature_k: 280.2,
        virtual_potential_temperature_k: 281.0,
        temperature_difference_k: 2.0,
        humidity_difference_kg_kg: 0.001,
        virtual_temperature_difference_k: 2.2,
        reference_height_m: 30.0,
        momentum_roughness_m: 0.1,
    })
    .unwrap();
    close(initial.stability_adjusted_wind_m_s, 3.0);
    close(initial.obukhov_length_m, 6.0);
}

#[test]
fn large_eddy_profile_matches_current_fortran() {
    let scheme = SurfaceLayerScheme::LargeEddy;
    let hpbl = MoninObukhovInput {
        boundary_layer_height_m: Some(1000.0),
        ..unstable()
    };
    let surface = monin_obukhov_with_scheme(hpbl, scheme).unwrap();
    close(surface.friction_velocity_m_s, 0.3172171571652855);
    close(surface.momentum, 5.0438633720127655);
    close(surface.momentum_at_10m, 4.333_366_626_521_974);
    close(surface.heat, 6.911_964_179_361_94);
    let canopy = canopy_monin_obukhov_with_scheme(
        CanopyMoninObukhovInput {
            surface: hpbl,
            top_layer_displacement_m: 12.0,
            top_layer_roughness_m: 0.1,
            canopy_top_height_m: 15.0,
        },
        scheme,
    )
    .unwrap();
    close(canopy.momentum_at_canopy_top, 4.632162483915262);
    close(
        canopy.surface.friction_velocity_m_s,
        surface.friction_velocity_m_s,
    );
}

/// LES 走的是逐强迫场的 `hpbl`。强迫场里没有它时**必须报错**，
/// 不能退回 `Standard` 或某个常数 —— 那会让 `DEF_USE_CBL_HEIGHT = .true.`
/// 的算例静默按另一套廓线算。
#[test]
fn large_eddy_without_hpbl_is_refused() {
    let error = monin_obukhov_with_scheme(unstable(), SurfaceLayerScheme::LargeEddy)
        .expect_err("the large-eddy scheme cannot run without forc_hpbl");
    assert!(
        error.to_string().contains("forc_hpbl"),
        "the error must name the missing forcing variable: {error}"
    );
}

#[test]
fn diffusivity_preserves_the_below_displacement_zero_branch() {
    assert_eq!(
        monin_obukhov_diffusivity(2.0, -100.0, 0.3, 2.0).unwrap(),
        0.0
    );
    assert!(integrated_monin_obukhov_diffusivity(0.0, 0.01, -100.0, 0.3, 10.0, 2.0).unwrap() > 0.0);
}

/// `rib = grav*zldis*dthv/(thv*um*um)` 的**结合律**：内核 GIMPLE 是
/// `_12 = um*thv; _13 = um*_12` 即 `(thv*um)*um`，写成 `thv*(um*um)`
/// 会先舍入一次平方 —— 实测 `obu` 只有 16188/20000 逐位相同。
///
/// 这条用内核本体（`MOD_FrictionVelocity.F90` 的 `moninobukini`，独立驱动跑
/// 20000 组）给的一组真实数字钉住：输入是第 2 组的原值，期望值
/// `-68.50766570868211`（`0xC051207D985005C8`）。改成 `thv*(um*um)` 会得到
/// `0xC051207D985005C9`，这条测试就会红。
#[test]
fn moninobukini_rib_keeps_the_kernels_association() {
    let state = initialize_monin_obukhov(MoninObukhovInitialInput {
        reference_wind_m_s: 5.166_100_662_720_084,
        potential_temperature_k: 260.131_479_208_157_7,
        reference_temperature_k: 267.688_501_952_429_76,
        virtual_potential_temperature_k: 253.988_832_161_076_8,
        temperature_difference_k: -19.785_434_386_553_24,
        humidity_difference_kg_kg: 0.007_765_202_006_638_078,
        virtual_temperature_difference_k: -3.558_514_298_078_165_4,
        reference_height_m: 14.861_584_123_784_37,
        momentum_roughness_m: 0.849_330_721_267_209_2,
    })
    .unwrap();
    assert_eq!(
        state.stability_adjusted_wind_m_s.to_bits(),
        0x4014_C2CE_6551_3E06,
        "um changed"
    );
    assert_eq!(
        state.obukhov_length_m.to_bits(),
        0xC051_207D_9850_05C8,
        "obu no longer matches moninobukini"
    );
}

#[test]
fn cheng_brutsaert_stable_functions_are_bounded_and_consistent() {
    for z in [0.5_f64, 2.0, 5.0, 50.0] {
        let pm = psi_m_stable(z);
        let ph = psi_h_stable(z);
        let fh = phi_h_stable(z);
        assert!(
            pm < 0.0 && ph < 0.0 && fh > 1.0 && fh < 6.3,
            "z={z}: {pm}, {ph}, {fh}"
        );
        // 验证 phi_h_stable 等于精确导数 1 - z * d(psi_h_stable)/dz。
        let h = 1.0e-6;
        let num_fh = 1.0 - z * (psi_h_stable(z + h) - psi_h_stable(z - h)) / (2.0 * h);
        assert!((fh - num_fh).abs() < 1.0e-6, "z={z}: fh={fh}, num={num_fh}");
    }
    assert_eq!(psi_m_stable(0.0), 0.0);
    assert_eq!(psi_h_stable(0.0), 0.0);
    assert_eq!(phi_h_stable(0.0), 1.0);
    assert!(psi_m_stable(5.0) < psi_m_stable(2.0));
    assert!(psi_h_stable(5.0) < psi_h_stable(2.0));
    let far = phi_h_stable(1.0e4);
    assert!(
        far > 6.2 && far < 6.3,
        "asymptotic CB05 phi_h must approach 6.3, got {far}"
    );
}

#[test]
fn canopy_monin_obukhov_recomputes_2m_diagnostics_above_top_layer() {
    let surface_input = MoninObukhovInput {
        obukhov_length_m: 100.0,
        ..unstable()
    };
    let single = monin_obukhov(surface_input).unwrap();
    let canopy = canopy_monin_obukhov(CanopyMoninObukhovInput {
        surface: surface_input,
        top_layer_displacement_m: 12.0,
        top_layer_roughness_m: 0.5,
        canopy_top_height_m: 15.0,
    })
    .unwrap();
    // displat + z0mt - displa = 12.5 > z0h/z0q = 0.01，因此 2 m 诊断高度必须抬升。
    let expected_h = heat_integral(2.0 + 12.5, surface_input.heat_roughness_m, 100.0);
    let expected_q = heat_integral(2.0 + 12.5, surface_input.moisture_roughness_m, 100.0);
    close(canopy.surface.heat_at_2m, expected_h);
    close(canopy.surface.moisture_at_2m, expected_q);
    assert!(canopy.surface.heat_at_2m > single.heat_at_2m);
    assert!(canopy.surface.moisture_at_2m > single.moisture_at_2m);
}
