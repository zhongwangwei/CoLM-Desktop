use std::path::{Path, PathBuf};

use super::*;

fn point_file(dir: &Path, vector_wind: bool) -> PathBuf {
    let path = dir.join("point.nc");
    let mut file = netcdf::create(&path).unwrap();
    file.add_dimension("time", 2).unwrap();
    file.add_dimension("y", 1).unwrap();
    file.add_dimension("x", 1).unwrap();
    let mut time = file.add_variable::<f64>("time", &["time"]).unwrap();
    time.put_attribute("units", "seconds since 2008-01-01 00:00:00")
        .unwrap();
    time.put_values(&[0.0, 1800.0], netcdf::Extents::All)
        .unwrap();
    for name in [
        "reference_height_v",
        "reference_height_t",
        "reference_height_q",
    ] {
        let mut height = file.add_variable::<f64>(name, &[]).unwrap();
        height.put_values(&[10.0], netcdf::Extents::All).unwrap();
    }
    put(&mut file, "Tair", "degC", &[0.0, 1.0]);
    put(&mut file, "Qair", "g/kg", &[5.0, 6.0]);
    put(&mut file, "Psurf", "hPa", &[1000.0, 1001.0]);
    put(&mut file, "Precip", "mm/hr", &[3.6, 0.0]);
    if vector_wind {
        put(&mut file, "Wind_E", "m s-1", &[1.0, 2.0]);
        put(&mut file, "Wind_N", "m s-1", &[3.0, 4.0]);
    } else {
        put(&mut file, "Wind", "m s-1", &[3.0, 4.0]);
    }
    put(&mut file, "SWdown", "W m-2", &[100.0, 200.0]);
    put(&mut file, "LWdown", "W m-2", &[300.0, 400.0]);
    path
}

fn put(file: &mut netcdf::FileMut, name: &str, units: &str, values: &[f64]) {
    let mut variable = file.add_variable::<f64>(name, &["time", "y", "x"]).unwrap();
    variable.put_attribute("units", units).unwrap();
    variable.put_values(values, netcdf::Extents::All).unwrap();
}

fn temp_dir(label: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("colm-point-{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    path
}

#[test]
fn point_loader_canonicalizes_a_scalar_wind_series_once() {
    let dir = temp_dir("scalar");
    let series = load_point_forcing(point_file(&dir, false)).unwrap();
    assert_eq!(series.len(), 2);
    assert!(!series.wind_is_vector());
    assert_eq!(
        series.frame(0).unwrap(),
        PointForcingFrame {
            time_seconds: 0.0,
            air_temperature_k: 273.15,
            // 原始记录原样保存（`Qair = 5 g/kg`，过饱和）；`metpreprocess` 的 POINT 分支
            // 只夹插值之后的值（见下一个测试）。
            specific_humidity: 0.005,
            surface_pressure_pa: 100_000.0,
            precipitation_kg_m2_s: 0.001,
            eastward_wind_m_s: 0.0,
            northward_or_scalar_wind_m_s: 3.0,
            downward_shortwave_w_m2: 100.0,
            downward_longwave_w_m2: 300.0,
            boundary_layer_height_m: None,
        }
    );
    assert!(series.frame(2).is_err());
}

/// POINT 数据集上把比湿夹到饱和值 —— 上游 `metpreprocess` 的**唯一**动作。
///
/// `MOD_UserSpecifiedForcing.F90:731-736`：
///
/// ```fortran
/// IF (trim(DEF_forcing%dataset) == 'POINT') THEN
///    CALL qsadv(T, P, es, esdT, qsat_tmp, dqsat_tmpdT)
///    IF (qsat_tmp < q) q = qsat_tmp
/// ENDIF
/// ```
///
/// 以前漏了这一条，`f_xy_q`（tier0，逐位）在 `US-NR1-snow` 上 150/360 条
/// 差到 4.67%，而叶温/冠层水/雪深的整条残差链就是从这里起步的。
/// 夹具的温度与压力恰好落在饱和线两侧，所以这个测试同时守住"夹"与"不夹"。
#[test]
fn point_sampling_clamps_supersaturated_humidity_like_metpreprocess() {
    let dir = temp_dir("qclamp");
    let path = point_file(&dir, false);
    let saturation = |t: f64, p: f64| {
        colm_core::saturation_specific_humidity(t, p)
            .unwrap()
            .specific_humidity
    };
    assert!(
        saturation(273.15, 100_000.0) < 0.005,
        "the fixture must start supersaturated"
    );
    let series = load_point_forcing(&path).unwrap();
    // 原始记录不夹（上游 `forc_disk` 原样存）。
    assert_eq!(series.frame(0).unwrap().specific_humidity, 0.005);
    // 落在记录上：夹到该记录温压下的饱和值。
    let first = series.frame(0).unwrap().time_seconds;
    let second = series.frame(1).unwrap().time_seconds;
    assert_eq!(
        series.sample_at_seconds(first).unwrap().specific_humidity,
        saturation(273.15, 100_000.0)
    );
    // 两条记录正中：先插值 T、P、q，再按插值后的 T、P 夹，不是夹完再插。
    let mid = series.sample_at_seconds(0.5 * (first + second)).unwrap();
    assert_eq!(
        mid.specific_humidity,
        saturation(mid.air_temperature_k, mid.surface_pressure_pa)
    );

    // 干燥的记录原样通过：夹是 `min`，不是替换。
    {
        let mut file = netcdf::append(&path).unwrap();
        let mut humidity = file.variable_mut("Qair").unwrap();
        humidity
            .put_values(&[0.5, 0.6], netcdf::Extents::All)
            .unwrap();
    }
    let dry = load_point_forcing(&path).unwrap();
    assert_eq!(
        dry.sample_at_seconds(first).unwrap().specific_humidity,
        0.0005
    );
}

/// `forc_hpbl` 是上游在 `DEF_USE_CBL_HEIGHT` 下追加的第 9 个强迫变量。
/// 有就逐点读进来（线性插值），没有就是 `None` —— 不能报错，那会让默认算例跑不了。
#[test]
fn point_loader_reads_hpbl_only_when_the_file_has_it() {
    let dir = temp_dir("hpbl");
    let without = load_point_forcing(point_file(&dir, false)).unwrap();
    assert_eq!(without.frame(0).unwrap().boundary_layer_height_m, None);

    let dir = temp_dir("hpbl-present");
    let path = point_file(&dir, false);
    {
        let mut file = netcdf::append(&path).unwrap();
        put(&mut file, "blh", "m", &[1000.0, 2000.0]);
    }
    let series = load_point_forcing(&path).unwrap();
    assert_eq!(
        series.frame(0).unwrap().boundary_layer_height_m,
        Some(1000.0)
    );
    assert_eq!(
        series
            .sample_at_seconds(900.0)
            .unwrap()
            .boundary_layer_height_m,
        Some(1500.0)
    );
}

#[test]
fn point_sampler_uses_fortran_linear_and_nearest_rules() {
    let dir = temp_dir("sample");
    let series = load_point_forcing(point_file(&dir, false)).unwrap();
    let midpoint = series.sample_at_seconds(900.0).unwrap();
    assert_eq!(midpoint.air_temperature_k, 273.65);
    assert_eq!(midpoint.precipitation_kg_m2_s, 0.001);
    assert_eq!(midpoint.downward_shortwave_w_m2, 150.0);
    let above_midpoint = series.sample_at_seconds(901.0).unwrap();
    assert_eq!(above_midpoint.precipitation_kg_m2_s, 0.0);
    assert!(series.sample_at_seconds(-1.0).is_err());
    assert!(series.sample_at_seconds(1801.0).is_err());
}

#[test]
fn point_runtime_adapter_uses_the_shared_core_forcing_path() {
    let dir = temp_dir("runtime");
    let series = load_point_forcing(point_file(&dir, false)).unwrap();
    let forcing = series
        .runtime_at_seconds(900.0, 80.5, 0.0, 0.7, 0.0, 0.7)
        .unwrap();
    assert_eq!(forcing.air_temperature_k, 273.65);
    assert_eq!(forcing.convective_precipitation_kg_m2_s, 0.001 / 3.0);
    assert_eq!(forcing.large_scale_precipitation_kg_m2_s, 0.001 * 2.0 / 3.0);
    // 上游写的是 `sca = 1/sqrt(2.0_r8)`（乘一个折叠好的倒数常量），不是除法。
    assert_eq!(forcing.eastward_wind_m_s, 3.5 * (1.0 / 2.0_f64.sqrt()));
    assert_eq!(forcing.eastward_wind_m_s, forcing.northward_wind_m_s);
}

#[test]
fn point_runtime_adapter_accepts_the_shared_model_clock_timestamp() {
    let dir = temp_dir("calendar-runtime");
    let series = load_point_forcing(point_file(&dir, false)).unwrap();
    let forcing = series
        .runtime_at_calendar_time(
            colm_core::CalendarTime {
                year: 2008,
                julian_day: 1,
                seconds: 900,
            },
            true,
            0.0,
            0.7,
            (colm_core::site_radians(0.0), colm_core::site_radians(0.7)),
        )
        .unwrap();
    assert_eq!(forcing.air_temperature_k, 273.65);
    assert_eq!(forcing.convective_precipitation_kg_m2_s, 0.001 / 3.0);
    assert!(series
        .runtime_at_calendar_time(
            colm_core::CalendarTime {
                year: 2008,
                julian_day: 2,
                seconds: 0,
            },
            true,
            0.0,
            0.7,
            (colm_core::site_radians(0.0), colm_core::site_radians(0.7)),
        )
        .is_err());
}

#[test]
fn point_loader_keeps_vector_wind_components_separate() {
    let dir = temp_dir("vector");
    let series = load_point_forcing(point_file(&dir, true)).unwrap();
    assert!(series.wind_is_vector());
    let frame = series.frame(1).unwrap();
    assert_eq!(frame.eastward_wind_m_s, 2.0);
    assert_eq!(frame.northward_or_scalar_wind_m_s, 4.0);
}

#[test]
fn point_loader_accepts_the_repository_cn_cng_float32_contract() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/Forcing/CN-Cng_2008-2009_FLUXNET2015_Met.nc");
    let series = load_point_forcing(path).unwrap();
    assert_eq!(series.len(), 35_089);
    assert!(!series.wind_is_vector());
    assert!(frame_values(series.frame(0).unwrap())
        .iter()
        .all(|value| value.is_finite()));
}

fn boundary_layer_file(dir: &Path, times: &[f64], heights: &[f64]) -> PathBuf {
    let path = dir.join("blh.nc");
    let mut file = netcdf::create(&path).unwrap();
    file.add_dimension("time", times.len()).unwrap();
    file.add_dimension("y", 1).unwrap();
    file.add_dimension("x", 1).unwrap();
    let mut time = file.add_variable::<f64>("time", &["time"]).unwrap();
    time.put_attribute("units", "seconds since 2008-01-01 00:00:00")
        .unwrap();
    time.put_values(times, netcdf::Extents::All).unwrap();
    put(&mut file, "blh", "m", heights);
    path
}

/// `DEF_USE_CBL_HEIGHT` 的 POINT 第 9 个变量来自单独文件（`CBL_fprefix`），按主文件的记录下标读，
/// 再按 `CBL_tintalgo` 插值。
#[test]
fn boundary_layer_height_comes_from_its_own_file() {
    let dir = temp_dir("cbl");
    let main = point_file(&dir, false);
    let source = BoundaryLayerSource {
        path: boundary_layer_file(&dir, &[0.0, 1800.0], &[400.0, 800.0]),
        vname: "blh".into(),
        nearest: false,
    };
    let series = load_point_forcing_with_boundary_layer(&main, Some(&source)).unwrap();
    assert_eq!(
        series.frame(1).unwrap().boundary_layer_height_m,
        Some(800.0)
    );
    // 线性：600 s 处下界权重 2/3。
    let linear = series.sample_at_seconds(600.0).unwrap();
    assert!(
        (linear.boundary_layer_height_m.unwrap() - (400.0 * (2.0 / 3.0) + 800.0 / 3.0)).abs()
            < 1e-9
    );
    // nearest：上游 `dtLB <= dtUB` 取下界。
    let nearest = BoundaryLayerSource {
        nearest: true,
        ..source.clone()
    };
    let series = load_point_forcing_with_boundary_layer(&main, Some(&nearest)).unwrap();
    assert_eq!(
        series
            .sample_at_seconds(600.0)
            .unwrap()
            .boundary_layer_height_m,
        Some(400.0)
    );
    assert_eq!(
        series
            .sample_at_seconds(1200.0)
            .unwrap()
            .boundary_layer_height_m,
        Some(800.0)
    );

    // 时间轴对不上：报错，不按下标硬配。
    let shifted = BoundaryLayerSource {
        path: boundary_layer_file(&dir, &[900.0, 2700.0], &[400.0, 800.0]),
        ..source
    };
    let error = load_point_forcing_with_boundary_layer(&main, Some(&shifted)).unwrap_err();
    assert!(format!("{error:#}").contains("time axis"), "{error:#}");
}

fn urban_point_file(dir: &Path, snowfall: bool) -> PathBuf {
    let path = dir.join("point.nc");
    let mut file = netcdf::create(&path).unwrap();
    file.add_dimension("time", 2).unwrap();
    file.add_dimension("y", 1).unwrap();
    file.add_dimension("x", 1).unwrap();
    let mut time = file.add_variable::<f64>("time", &["time"]).unwrap();
    time.put_attribute("units", "seconds since 2008-01-01 00:00:00")
        .unwrap();
    time.put_values(&[0.0, 1800.0], netcdf::Extents::All)
        .unwrap();
    put(&mut file, "Tair", "K", &[270.0, 271.0]);
    put(&mut file, "Qair", "kg/kg", &[0.003, 0.003]);
    put(&mut file, "PSurf", "Pa", &[100000.0, 100000.0]);
    put(&mut file, "Rainf", "kg/m2/s", &[0.0, 1.0e-5]);
    if snowfall {
        put(
            &mut file,
            "Snowf",
            "kg/m2/s",
            &[3.286784533429454e-08, 2.0e-6],
        );
    }
    put(&mut file, "Wind_E", "m/s", &[1.0, 1.0]);
    put(&mut file, "Wind_N", "m/s", &[1.0, 1.0]);
    put(&mut file, "SWdown", "W/m2", &[0.0, 10.0]);
    put(&mut file, "LWdown", "W/m2", &[300.0, 300.0]);
    path
}

#[test]
fn fortran_point_checks_required_fields_and_scalar_or_paired_wind() {
    let path = urban_point_file(&temp_dir("direct-mapping"), false);
    {
        let mut file = netcdf::append(&path).unwrap();
        put(&mut file, "Wind", "m/s", &[2., 2.]);
    }
    let file = netcdf::open(&path).unwrap();
    let names = [
        "Tair", "Qair", "PSurf", "Rainf", "Wind_E", "Wind_N", "SWdown", "LWdown",
    ];
    validate_fortran_mapping(&file, names).unwrap();
    for i in [0, 1, 2, 3, 6, 7] {
        let mut missing = names;
        missing[i] = "NULL";
        assert!(
            validate_fortran_mapping(&file, missing).is_err(),
            "slot {}",
            i + 1
        );
    }
    for wind in [
        ["NULL", "NULL"],
        ["Wind_N", "Wind_N"],
        ["NULL", "Wind_N"],
        ["Wind_E", "NULL"],
        ["Wind_E", "Wind"],
    ] {
        let mut invalid = names;
        invalid[4..6].copy_from_slice(&wind);
        assert!(
            validate_fortran_mapping(&file, invalid).is_err(),
            "{wind:?}"
        );
    }
    for wind in [["NULL", "Wind"], ["Wind", "NULL"]] {
        let mut scalar = names;
        scalar[4..6].copy_from_slice(&wind);
        validate_fortran_mapping(&file, scalar).unwrap();
    }
}

#[test]
fn fortran_point_requires_direct_units_while_rust_converts() {
    let path = urban_point_file(&temp_dir("direct-units"), true);
    let summary = summarize(&path).unwrap();
    let (mut slots, _) = resolve(&summary.variables);
    {
        let mut file = netcdf::append(&path).unwrap();
        put(&mut file, "RH", "1", &[0.5, 0.5]);
        put(&mut file, "VPD_F", "hPa", &[2., 2.]);
        put(&mut file, "specific_humidity", "kg kg-1", &[0.002, 0.002]);
    }
    let file = netcdf::open(&path).unwrap();
    validate_fortran_units(&file, &slots).unwrap();
    for name in ["RH", "VPD_F"] {
        slots.vname[1] = Some(name);
        let err = validate_fortran_units(&file, &slots).unwrap_err();
        assert!(err.to_string().contains(name));
    }
    slots.vname[1] = Some("specific_humidity");
    validate_fortran_units(&file, &slots).unwrap();
    let noncanonical = point_file(&temp_dir("convert-units"), true);
    let (slots, _) = resolve(&summarize(&noncanonical).unwrap().variables);
    let err = validate_fortran_units(&netcdf::open(&noncanonical).unwrap(), &slots).unwrap_err();
    assert!(err.to_string().contains("degC"));
    load_point_forcing(&noncanonical).unwrap();
}

#[test]
fn point_combines_split_precipitation_only_when_needed() {
    let path = urban_point_file(&temp_dir("urban-snow"), true);
    let missing = urban_point_file(&temp_dir("urban-snow-missing"), false);
    for urban in [false, true] {
        let series = load_point_forcing_with_options(&path, None, urban).unwrap();
        assert_eq!(
            series.frame(0).unwrap().precipitation_kg_m2_s,
            3.286784533429454e-08
        );
        assert_eq!(
            series.frame(1).unwrap().precipitation_kg_m2_s,
            1.0e-5 + 2.0e-6
        );
        let rain = load_point_forcing_with_options(&missing, None, urban).unwrap();
        assert_eq!(rain.frame(1).unwrap().precipitation_kg_m2_s, 1.0e-5);
    }
    {
        let mut file = netcdf::append(&path).unwrap();
        put(&mut file, "Precip", "kg/m2/s", &[1.0e-5, 2.0e-5]);
    }
    assert_eq!(
        load_point_forcing(&path)
            .unwrap()
            .frame(0)
            .unwrap()
            .precipitation_kg_m2_s,
        1.0e-5
    );
}

#[test]
fn point_decodes_packed_values_after_masking_and_before_unit_conversion() {
    let path = point_file(&temp_dir("packed"), false);
    {
        let mut file = netcdf::append(&path).unwrap();
        let mut temp = file.variable_mut("Tair").unwrap();
        temp.put_attribute("scale_factor", 0.1_f64).unwrap();
        temp.put_attribute("add_offset", 16.85_f64).unwrap();
        temp.put_attribute("missing_value", 16.85_f64).unwrap();
        let mut time = file.variable_mut("time").unwrap();
        time.put_attribute("scale_factor", 2_f32).unwrap();
        let mut height = file.variable_mut("reference_height_v").unwrap();
        height.put_attribute("add_offset", 1_i16).unwrap();
        let mut blh = file.add_variable::<i16>("blh", &["time"]).unwrap();
        blh.put_attribute("scale_factor", 0.1_f64).unwrap();
        blh.put_attribute("add_offset", 260_f64).unwrap();
        blh.put_values(&[300_i16, 310], ..).unwrap();
    }
    let series = load_point_forcing(&path).unwrap();
    let first = series.frame(0).unwrap();
    assert_eq!(first.boundary_layer_height_m, Some(290.0));
    assert_eq!(first.air_temperature_k, 290.0);
    assert_eq!(series.summary().step_seconds, 3600.);
    assert_eq!(series.frame(1).unwrap().time_seconds, 3600.);
    assert_eq!(series.summary().height_v, 11.);
    assert_eq!(observation_heights(&path).unwrap().wind_m, Some(11.));
    {
        let mut file = netcdf::append(&path).unwrap();
        file.variable_mut("blh")
            .unwrap()
            .put_attribute("missing_value", 300_i16)
            .unwrap();
    }
    assert!(load_point_forcing(&path)
        .unwrap_err()
        .to_string()
        .contains("missing"));
}

#[test]
fn boundary_layer_compares_absolute_time_and_calendar() {
    let dir = temp_dir("cbl-origin");
    let main = point_file(&dir, false);
    let source = BoundaryLayerSource {
        path: boundary_layer_file(&dir, &[0., 1800.], &[400., 800.]),
        vname: "blh".into(),
        nearest: false,
    };
    let set_axis = |units: &str, calendar: &str, times: &[f64]| {
        let mut file = netcdf::append(&source.path).unwrap();
        let mut axis = file.variable_mut("time").unwrap();
        axis.put_attribute("units", units).unwrap();
        axis.put_attribute("calendar", calendar).unwrap();
        axis.put_values(times, ..).unwrap();
    };
    set_axis("seconds since 2009-01-01", "gregorian", &[0., 1800.]);
    assert!(load_point_forcing_with_boundary_layer(&main, Some(&source)).is_err());
    set_axis("seconds since 2008-01-01", "360_day", &[0., 1800.]);
    assert!(load_point_forcing_with_boundary_layer(&main, Some(&source)).is_err());
    set_axis("minutes since 2007-12-31 23:00:00", "standard", &[60., 90.]);
    load_point_forcing_with_boundary_layer(&main, Some(&source)).unwrap();
}

#[test]
fn point_rejects_zero_scale_factor() {
    let main = point_file(&temp_dir("zero-scale"), false);
    netcdf::append(&main)
        .unwrap()
        .variable_mut("Tair")
        .unwrap()
        .put_attribute("scale_factor", -0.0)
        .unwrap();
    assert!(format!("{:#}", load_point_forcing(&main).unwrap_err()).contains("scale_factor"));
}

#[test]
fn point_observation_heights_use_tower_height_only_for_missing_components() {
    let dir = temp_dir("tower-height");
    let path = dir.join("tower.nc");
    {
        let mut file = netcdf::create(&path).unwrap();
        file.add_variable::<f64>("measurement_height_above_ground", &[])
            .unwrap()
            .put_value(37.5, ())
            .unwrap();
    }
    let mut expected = ObservationHeights {
        wind_m: Some(37.5),
        temperature_m: Some(37.5),
        humidity_m: Some(37.5),
    };
    assert_eq!(observation_heights(&path).unwrap(), expected);
    {
        let mut file = netcdf::append(&path).unwrap();
        file.add_variable::<f64>("reference_height_t", &[])
            .unwrap()
            .put_value(2.0, ())
            .unwrap();
    }
    expected.temperature_m = Some(2.0);
    assert_eq!(observation_heights(&path).unwrap(), expected);
    {
        let mut file = netcdf::append(&path).unwrap();
        for name in ["reference_height_v", "reference_height_q"] {
            file.add_variable::<f64>(name, &[])
                .unwrap()
                .put_value(37.5, ())
                .unwrap();
        }
        file.variable_mut("measurement_height_above_ground")
            .unwrap()
            .put_value(-9999., ())
            .unwrap();
    }
    assert_eq!(observation_heights(&path).unwrap(), expected);
    std::fs::remove_dir_all(dir).unwrap();
}
