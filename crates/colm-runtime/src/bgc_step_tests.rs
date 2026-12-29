use super::*;

#[test]
fn ph_coupling_includes_generic_and_specific_crops() {
    for crop in [15, 16, 17] {
        assert!(is_cropland_for_ph(&[1, crop], 1));
    }
    assert!(!is_cropland_for_ph(&[1, 14], 1));
    assert!(is_cropland_for_ph(&[1], 12));
    assert!(is_cropland_for_ph(&[1], 14));
}

/// `define_by_center` 的格子边界是相邻中心的中点：取包含站点的那一格；经度按 360° 周期，
/// 站点经度可以是负的。
#[test]
fn the_containing_source_cell_is_the_nearest_center() {
    let lat = [-90.0, -88.10526315789474, -86.21052631578948];
    assert_eq!(containing_cell(&lat, -89.5, false).unwrap(), 0);
    assert_eq!(containing_cell(&lat, -87.5, false).unwrap(), 1);
    let lon: Vec<f64> = (0..144).map(|k| f64::from(k) * 2.5).collect();
    assert_eq!(containing_cell(&lon, 11.3175, true).unwrap(), 5);
    assert_eq!(containing_cell(&lon, -1.0, true).unwrap(), 0);
    assert_eq!(containing_cell(&lon, 358.9, true).unwrap(), 0);
}

/// `itstamp + int(-deltim)`：跨日、跨年回退。
#[test]
fn the_previous_step_start_crosses_day_and_year() {
    let time = |year, julian_day, seconds| colm_core::calendar::CalendarTime {
        year,
        julian_day,
        seconds,
    };
    assert_eq!(
        previous_step_start(time(2010, 32, 1800), 1800.0),
        time(2010, 32, 0)
    );
    assert_eq!(
        previous_step_start(time(2010, 32, 0), 1800.0),
        time(2010, 31, 84600)
    );
    assert_eq!(
        previous_step_start(time(2013, 1, 0), 1800.0),
        time(2012, 366, 84600)
    );
}

/// `CROP_readin` 的快速路径：作物类别取播种日，其余 −99999999；施肥量清零。
#[test]
fn crop_readin_sets_planting_dates_and_clears_fertilizer() {
    let mut state = BgcState::new(3, colm_core::bgc_state::BgcDims::default());
    state.pft.manunitro_p.fill(2.0);
    let switches = BgcSwitches {
        crop: true,
        ..BgcSwitches::default()
    };
    let unused = std::path::PathBuf::from("/nonexistent");
    crop_readin(&mut state, &[1, 17, 78], 120.0, switches, data(&unused, 3)).unwrap();
    assert_eq!(state.pft.plantdate_p, vec![-99_999_999.0, 120.0, 120.0]);
    assert_eq!(state.pft.manunitro_p, vec![0.0; 3]);
    assert_eq!(state.pft.fertnitro_p, vec![0.0; 3]);
}

fn data(dir: &std::path::Path, pfts: usize) -> CropReadinData<'_> {
    let site = Locator::Site {
        latitude_deg: 10.0,
        longitude_deg: 100.0,
    };
    CropReadinData {
        runtime_dir: dir,
        patch: site,
        pfts: vec![site; pfts],
        fert_source: 1,
        irrigation_allocation: 1,
    }
}

/// 读数据的一支：`pdrice2` 截断取整，缺测（`pdrice2` 的 `missing_value`，也用于施肥来源 1）的种植日为
/// −99999999、施肥为 0，非作物 PFT 的施肥保持 −99999999。灌溉方式按自己的 `cft` 维取作物 PFT 的值
/// （负值与非作物为 −99999999）。
#[test]
fn crop_readin_reads_planting_and_fertilizer_maps() {
    let dir = std::env::temp_dir().join(format!("colm-crop-readin-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("crop")).unwrap();
    let write = |name: &str, variables: &[(&str, bool, f64)]| {
        let mut file = netcdf::create(dir.join("crop").join(name)).unwrap();
        file.add_dimension("lat", 2).unwrap();
        file.add_dimension("lon", 2).unwrap();
        file.add_dimension("time", 1).unwrap();
        file.add_variable::<f64>("lat", &["lat"])
            .unwrap()
            .put_values(&[-45.0, 45.0], ..)
            .unwrap();
        file.add_variable::<f64>("lon", &["lon"])
            .unwrap()
            .put_values(&[90.0, 270.0], ..)
            .unwrap();
        for &(variable, timed, value) in variables {
            let dims: &[&str] = if timed {
                &["time", "lat", "lon"]
            } else {
                &["lat", "lon"]
            };
            let mut v = file.add_variable::<f64>(variable, dims).unwrap();
            v.put_attribute("missing_value", -9999.0).unwrap();
            v.put_values(&[value; 4], ..).unwrap();
        }
    };
    write(
        "plantdt-colm-64cfts-rice2_fillcoast.nc",
        &[
            ("pdrice2", false, 214.7),
            ("PLANTDATE_CFT_17", true, 209.25),
            ("PLANTDATE_CFT_23", true, -9999.0),
        ],
    );
    write(
        "fertnitro_fillcoast.nc",
        &[
            ("CONST_FERTNITRO_CFT_17", true, 7.125),
            ("CONST_FERTNITRO_CFT_23", true, -9999.0),
        ],
    );
    let mut state = BgcState::new(3, colm_core::bgc_state::BgcDims::default());
    let fert = BgcSwitches {
        crop: true,
        fert: true,
        ..BgcSwitches::default()
    };
    crop_readin(&mut state, &[17, 23, 1], 0.0, fert, data(&dir, 3)).unwrap();
    assert_eq!(state.patch.pdrice2[0], 214.0);
    assert_eq!(
        state.pft.plantdate_p,
        vec![209.25, -99_999_999.0, -99_999_999.0]
    );
    assert_eq!(state.pft.fertnitro_p, vec![7.125, 0.0, -99_999_999.0]);
    assert_eq!(state.pft.manunitro_p, vec![0.0; 3]);
    {
        let mut file =
            netcdf::create(dir.join("crop/surfdata_irrigation_method_96x144.nc")).unwrap();
        file.add_dimension("cft", 64).unwrap();
        file.add_dimension("lat", 2).unwrap();
        file.add_dimension("lon", 2).unwrap();
        file.add_variable::<f64>("lat", &["lat"])
            .unwrap()
            .put_values(&[-45.0, 45.0], ..)
            .unwrap();
        file.add_variable::<f64>("lon", &["lon"])
            .unwrap()
            .put_values(&[90.0, 270.0], ..)
            .unwrap();
        // 类别 17 → 下标 2（漫灌），类别 23 → 下标 8（负值）。
        let values: Vec<i32> = (0..64)
            .flat_map(|c| {
                [if c == 2 {
                    3
                } else if c == 8 {
                    -1
                } else {
                    1
                }; 4]
            })
            .collect();
        file.add_variable::<i32>("irrigation_method", &["cft", "lat", "lon"])
            .unwrap()
            .put_values(&values, ..)
            .unwrap();
    }
    let irrigation = BgcSwitches {
        irrigation: true,
        ..fert
    };
    let readin = crop_readin(&mut state, &[17, 23, 1], 0.0, irrigation, data(&dir, 3))
        .unwrap()
        .unwrap();
    assert_eq!(readin.methods, vec![3, -99_999_999, -99_999_999]);
    assert_eq!(readin.allocation, None);
    let _ = std::fs::remove_dir_all(&dir);
}

/// `update_lightning_data`：步首/步末跨 3 小时档才换档；步末按上游 `addsec` 取（23:30 起步的步末是
/// "当天 86400 秒"，与步首同档、不换），一天的第一步读当天第一档。
#[test]
fn the_lightning_record_follows_the_three_hour_bins() {
    let time = |julian_day, seconds| colm_core::calendar::CalendarTime {
        year: 2010,
        julian_day,
        seconds,
    };
    // 00:00 起步：步首算上一档（边界上减 1），步末落第 1 档 → 读第 1 档。
    assert_eq!(lightning_record_due(time(1, 0), 1800.0).unwrap(), Some(1));
    // 档内：不换。
    assert_eq!(lightning_record_due(time(1, 1800), 1800.0).unwrap(), None);
    // 03:00 起步：进入第 2 档。
    assert_eq!(
        lightning_record_due(time(1, 10800), 1800.0).unwrap(),
        Some(2)
    );
    // 23:30 起步：步末是第 1 天 86400 秒，仍在第 8 档，不换。
    assert_eq!(lightning_record_due(time(1, 84600), 1800.0).unwrap(), None);
    // 第二天 00:00 起步：读第 9 档。
    assert_eq!(lightning_record_due(time(2, 0), 1800.0).unwrap(), Some(9));
    // 闰年最后一天不超过 2920。
    let leap = colm_core::calendar::CalendarTime {
        year: 2012,
        julian_day: 366,
        seconds: 0,
    };
    assert_eq!(lightning_record_due(leap, 1800.0).unwrap(), Some(2920));
}

/// 月度氮沉降的换档判据：步末按 `adj2begin` 写（86400 秒进位到次日 0 秒，跨年亦然）后与步首比年月。
#[test]
fn the_monthly_ndep_switch_uses_the_begin_form_of_the_step_end() {
    let time = |year, julian_day, seconds| colm_core::calendar::CalendarTime {
        year,
        julian_day,
        seconds,
    };
    assert_eq!(
        step_end_begin_form([2010, 31, 86_400]).unwrap(),
        time(2010, 32, 0)
    );
    assert_eq!(
        step_end_begin_form([2010, 365, 86_400]).unwrap(),
        time(2011, 1, 0)
    );
    assert_eq!(
        step_end_begin_form([2012, 365, 86_400]).unwrap(),
        time(2012, 366, 0)
    );
    assert_eq!(year_month(time(2010, 32, 0)).unwrap(), (2010, 2));
    assert_eq!(year_month(time(2010, 31, 82_800)).unwrap(), (2010, 1));
}

/// `grid2pset_dominant`：取面积最大的那一份（并列取第一个），面积和不为正时没有值（上游 −9999）。
#[test]
fn the_dominant_value_follows_the_largest_part() {
    let grid = |lat: usize, lon: usize| Ok((lat * 10 + lon) as f64);
    let parts = Footprint::Parts {
        parts: vec![(0, 1, 2.0), (1, 0, 3.0), (1, 1, 3.0), (2, 2, 0.5)],
        area: 8.5,
    };
    assert_eq!(parts.dominant(grid).unwrap(), Some(10.0));
    let empty = Footprint::Parts {
        parts: vec![(0, 0, 0.0)],
        area: 0.0,
    };
    assert_eq!(empty.dominant(grid).unwrap(), None);
    assert_eq!(Footprint::Cell(3, 4).dominant(grid).unwrap(), Some(34.0));
}

#[test]
fn replay_lightning_stays_in_the_climatology_on_leap_december_31() {
    let time = |julian_day, seconds| colm_core::calendar::CalendarTime {
        year: 2008,
        julian_day,
        seconds,
    };
    assert_eq!(replay_lightning_record(time(1, 0)), 1);
    assert_eq!(replay_lightning_record(time(1, 10800)), 2);
    assert_eq!(replay_lightning_record(time(365, 84600)), 2920);
    assert_eq!(replay_lightning_record(time(366, 0)), 2920);
    assert_eq!(replay_lightning_record(time(366, 84600)), 2920);
}

#[test]
fn fill_physics_overwrites_dirty_pooled_instance_completely() {
    use crate::assembly::{
        assemble_standard_lct_snow_template, LandPhysicsParameters, RestartStateFiles,
        StandardLctRunoffScheme, StandardLctStepBinding,
    };
    use colm_core::bgc_state::BgcDims;
    use colm_core::{
        prepare_runtime_forcing, CanopyWater, ClassConstants, HydraulicModel, LandCoverScheme,
        LeafOptics, LeafTemperatureState, ObservationHeightMode, PftColumn, PftParameters,
        PftPatch, PlantHydraulicOverrides, PlantHydraulicParameters, PrecipitationPhaseScheme,
        RootFractionScheme, RuntimeForcingInput, StomataOptions, SurfaceLayerScheme,
        ThermalConductivityScheme,
    };
    use colm_init::fixtures::{SyntheticRestart, SyntheticSnow};

    let root = std::env::temp_dir().join(format!("colm-bgc-fill-physics-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let fixture = SyntheticRestart::write_with_snow(
        root.join("restart"),
        SyntheticSnow {
            depth_m: 0.15,
            water_equivalent_kg_m2: 45.0,
            ground_snow_fraction: 1.0,
            temperature_k: 268.0,
        },
    )
    .unwrap();
    let phys_params = LandPhysicsParameters {
        use_pft: false,
        use_pc: false,
        bgc: None,
        irrigation: None,
        land_class_overrides: colm_core::LandClassOverrideTable::new(),
        pft_overrides: Vec::new(),
        soil_stress: None,
        dynamic_wetland: false,
        dynamic_lake: false,
        snicar: false,
        aerosol_readin: false,
        aerosol_climatology: false,
        satellite_emissivity: false,
        hydraulic_model: HydraulicModel::VanGenuchten,
        variably_saturated_flow: false,
        plant_hydraulics: false,
        urban_run: false,
        river_lake_flow_build: false,
        catch_lateral: false,
        plant_hydraulic_parameters: PlantHydraulicParameters::default(),
        plant_hydraulic_overrides: colm_core::PlantHydraulicOverrideTable::new(),
        ozone: None,
        vegetation_snow: false,
        split_soil_snow: false,
        interception_scheme: colm_core::InterceptionScheme::CoLM2014,
        land_cover_scheme: LandCoverScheme::Igbp,
        root_fraction_scheme: RootFractionScheme::SchenkJackson,
        timestep_seconds: 1800.0,
        precipitation_scheme: PrecipitationPhaseScheme::AirTemperature,
        surface_resistance_scheme: 1,
        stress_scheme: 1,
        surface_layer_scheme: SurfaceLayerScheme::Standard,
        thermal_conductivity_scheme: ThermalConductivityScheme::Johansen,
        observation_height_mode: ObservationHeightMode::Absolute,
        stomata: StomataOptions {
            use_medlyn: true,
            use_wue: false,
            medlyn_g1_override: None,
            medlyn_g0_override: None,
            wue_lambda_override: None,
            ball_berry_slope_override: None,
            ball_berry_intercept_override: None,
        },
        soil_ice_impedance: 6.0,
        snow_irreducible_saturation: 0.033,
        impermeable_porosity: 0.05,
        ponding_limit_mm: 5.0,
        wetland_water_capacity_mm: 200.0,
        minimum_soil_potential_mm: -1.0e8,
        maximum_dew_mm: 0.1,
        maximum_transpiration_mm_s: 0.001,
        surface_temperature_factor: 0.5,
        crank_nicolson_factor: 0.5,
        soil_roughness_m: 0.01,
        snow_cover_exponent: 1.0,
        supercool_water: true,
        snow_roughness_m: 0.0024,
        wind_height_m: 30.0,
        temperature_height_m: 30.0,
        humidity_height_m: 30.0,
        vaporization_heat_j_kg: 2.5104e6,
        sprinkler_irrigation_kg_m2_s: 0.0,
        runoff_scheme: StandardLctRunoffScheme::Topmodel,
        topmodel_decay_tuning: 0.1,
        topmodel_method: 0,
    };
    let template = assemble_standard_lct_snow_template(
        &RestartStateFiles {
            constant: fixture.constant.block.clone(),
            time: fixture.time.block.clone(),
        },
        1,
        phys_params,
    )
    .unwrap();
    let forcing = prepare_runtime_forcing(RuntimeForcingInput {
        air_temperature_k: 290.0,
        specific_humidity: 0.008,
        surface_pressure_pa: 101_325.0,
        precipitation_kg_m2_s: 1.0e-4,
        eastward_wind_m_s: 3.0,
        northward_or_scalar_wind_m_s: 1.0,
        wind_is_vector: true,
        downward_shortwave_w_m2: 450.0,
        downward_longwave_w_m2: 350.0,
        calendar_day: 172.5,
        longitude_radians: 0.0,
        latitude_radians: 0.5,
        grid_longitude_radians: 0.5,
        grid_latitude_radians: 0.5,
        boundary_layer_height_m: None,
    })
    .unwrap();
    let binding = StandardLctStepBinding {
        forcing,
        seconds_of_day: 43_200,
        greenwich_time: false,
        longitude_radians: 0.0,
        co2_volume_fraction: 385.04e-6,
        partial_pressures_pa: None,
        flood: None,
        material_ratios: None,
        flood_material: None,
    };
    let mut state = template.snow_state();
    let output =
        colm_core::standard_lct_snow_soil_step(template.snow_input(&binding), &mut state).unwrap();

    let nl = 10;
    let mk_col = |lai: f64| PftColumn {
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
        temporal_stem_area_index: 0.2,
        leaf_area_index: lai,
        stem_area_index: 0.2,
        sunlit_absorption: [[0.3, 0.2], [0.1, 0.05]],
        shaded_absorption: [[0.2, 0.1], [0.05, 0.02]],
        thermal_gap_fraction: 0.4,
        shade_fraction: MISSING,
        direct_extinction: 0.8,
        diffuse_extinction: 0.7,
        reference_temperature_k: 282.0,
        reference_humidity: 0.004,
        stomatal_resistance_s_m: 100.0,
        momentum_roughness_m: 0.1,
        maximum_sunlit_leaf_conductance: 0.0,
        maximum_shaded_leaf_conductance: 0.0,
        sunlit_leaf_area_index: 0.5 * lai,
        shaded_leaf_area_index: 0.5 * lai,
        assimilation_mol_m2_s: 1.0e-5,
        respiration_mol_m2_s: 2.0e-6,
    };
    let mk_param = |class: i32, fraction: f64| PftParameters {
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
        biochemistry: ClassConstants::new(LandCoverScheme::Igbp, 1)
            .unwrap()
            .biochemistry(),
        inverse_sqrt_leaf_dimension_m_neg_half: 5.0,
        wue_lambda: 1000.0,
        root_fraction: vec![0.1; nl],
        canopy_layer: 1,
        evergreen: false,
        leaf_longevity_years: 1.0,
        crown_m: None,
        plant_hydraulic_traits: ClassConstants::new(LandCoverScheme::Igbp, 1)
            .unwrap()
            .plant_hydraulic_traits(PlantHydraulicOverrides::default()),
    };
    state.energy.pft = Some(Box::new(
        PftPatch::new(
            vec![mk_param(1, 0.6), mk_param(13, 0.4)],
            vec![mk_col(2.0), mk_col(1.0)],
            nl,
        )
        .unwrap(),
    ));

    let dims = BgcDims {
        nl_soil: nl,
        ..BgcDims::default()
    };
    let mut initial = BgcState::new(2, dims);
    initial.lai_diagnostics.fill(1.25);
    initial.irrigation_diagnostics.fill(2.0);
    let runtime = BgcRuntime {
        initial,
        pft: std::sync::Arc::new(BgcPftConstants::default()),
        switches: BgcSwitches {
            laifeedback: true,
            crop: true,
            variably_saturated: true,
            ..BgcSwitches::default()
        },
        statics: BgcStatics {
            patchclass: 1,
            patchlatr: 0.5,
            patchlonr: 1.8,
            smpmax_hr: -1.0,
            smpmin_hr: -1.0e5,
            z_soi: vec![0.01; nl],
            dz_soi: vec![0.02; nl],
            zi_soi: vec![0.02; nl],
            soil: vec![("porsl", vec![0.45; nl]), ("BD_all", vec![1.2; nl])],
            topmodel: [0.3, 1.0, 7.0, 1.1, 1.2, 1.3],
        },
        ndep: NdepSource {
            path: std::path::PathBuf::new(),
            footprint: Footprint::Cell(0, 0),
            punctuated: false,
            monthly: false,
        },
        nitrif: None,
        fire: None,
        ndep_start_year: 2016,
        deltim: 1800.0,
        irrigation: None,
        methane: None,
        patch_type: 0,
        trace: Mutex::new(None),
    };

    // Dirty buffer mimicking a previous patch with completely different vector lengths and values.
    let mut pooled = BgcPhysics {
        idate: [1999, 99, 999],
        pftclass: vec![99; 7],
        patchclass: 99,
        z_soi: vec![99.0; 15],
        dz_soi: vec![99.0; 15],
        zi_soi: vec![99.0; 15],
        pftfrac: vec![99.0; 7],
        rootfr_p: vec![99.0; 70],
        tsai_p: vec![99.0; 7],
        tlai_p: vec![99.0; 7],
        lai_p: vec![99.0; 7],
        laisun_p: vec![99.0; 7],
        laisha_p: vec![99.0; 7],
        sigf_p: vec![99.0; 7],
        tref_p: vec![99.0; 7],
        assim_p: vec![99.0; 7],
        respc_p: vec![99.0; 7],
        psi0: vec![99.0; 15],
        irrig_method_p: vec![99.0; 7],
        irrig_method_corn: vec![99.0; 5],
        ..BgcPhysics::default()
    };

    let mut prev = runtime.initial.clone();
    prev.lai_diagnostics[0] = 3.5;
    prev.irrigation_diagnostics[2] = 4.0;

    runtime
        .fill_physics(
            &mut pooled,
            [2016, 1, 1800],
            1800.0,
            &forcing,
            &state,
            &output,
            &prev,
        )
        .unwrap();
    let reference = runtime
        .physics([2016, 1, 1800], 1800.0, &forcing, &state, &output, &prev)
        .unwrap();

    assert_eq!(pooled, reference);
    assert_eq!(pooled.porsl, vec![0.45; nl]);
    assert_eq!(pooled.psi0, vec![MISSING; nl]);
    assert_eq!(pooled.BD_all, vec![1.2; nl]);
    assert_eq!(pooled.lai_enftemp, vec![3.5]);
    assert_eq!(pooled.irrig_method_wwheat, vec![4.0]);

    let _ = std::fs::remove_dir_all(&root);
}
