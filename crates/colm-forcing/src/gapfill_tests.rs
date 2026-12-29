use super::*;

#[test]
fn gap_runs_are_classified_without_touching_observations() {
    let values = [
        1.0,
        f64::NAN,
        f64::NAN,
        4.0,
        f64::NAN,
        f64::NAN,
        f64::NAN,
        f64::NAN,
        9.0,
    ];
    let report = analyze_gaps(&values, 2);
    assert_eq!(report.missing, 6);
    assert_eq!(report.short_missing, 2);
    assert_eq!(report.long_missing, 4);
    assert_eq!(report.longest_gap, 4);
    assert_eq!(report.runs.len(), 2);
}

#[test]
fn repaired_long_gaps_do_not_request_era5_again() {
    let report = RepairSummary {
        era5_inputs: vec![],
        timezone: TimezoneDecision {
            offset_hours: 0.0,
            source: TimezoneSource::FileMetadata,
            confidence: TimezoneConfidence::High,
            conflict: false,
            solar_noon_hour: None,
            solar_noon_std_hours: None,
        },
        latitude: 0.0,
        longitude: 0.0,
        start_utc: 0,
        end_utc: 0,
        humidity_limit: None,
        variables: vec![VariableRepairSummary {
            methods: vec![],
            filled_precip_mm: None,
            slot: 1,
            variable: "Tair".into(),
            missing: 2,
            first_gap: Some(0),
            quality_rejected: 0,
            short_missing: 0,
            long_missing: 2,
            longest_gap: 2,
            interpolated: 0,
            nearby: 0,
            era5_corrected: 2,
            external: 0,
            derived: 0,
            upstream: 0,
            unresolved: 0,
        }],
    };
    assert!(!report.needs_era5());
}

#[test]
fn continuous_short_gap_is_linear_and_long_gap_stays_missing() {
    let mut values = vec![
        0.0,
        f64::NAN,
        f64::NAN,
        3.0,
        f64::NAN,
        f64::NAN,
        f64::NAN,
        7.0,
    ];
    let qc = fill_short_gaps(&mut values, 2, VariableKind::Continuous);
    assert_eq!(&values[..4], &[0.0, 1.0, 2.0, 3.0]);
    assert!(values[4..7].iter().all(|v| v.is_nan()));
    assert_eq!(
        qc,
        vec![
            QC_OBSERVED,
            QC_INTERPOLATED,
            QC_INTERPOLATED,
            QC_OBSERVED,
            QC_UNRESOLVED,
            QC_UNRESOLVED,
            QC_UNRESOLVED,
            QC_OBSERVED
        ]
    );
}

#[test]
fn precipitation_is_not_invented_between_wet_bounds() {
    let mut dry = vec![0.0, f64::NAN, 0.0];
    let dry_qc = fill_short_gaps(&mut dry, 2, VariableKind::Precipitation);
    assert_eq!(dry, vec![0.0, 0.0, 0.0]);
    assert_eq!(dry_qc[1], QC_INTERPOLATED);

    let mut wet = vec![0.0, f64::NAN, 1.0];
    let wet_qc = fill_short_gaps(&mut wet, 2, VariableKind::Precipitation);
    assert!(wet[1].is_nan());
    assert_eq!(wet_qc[1], QC_UNRESOLVED);
}

#[test]
fn basic_qc_turns_only_physically_implausible_observations_into_gaps() {
    let mut temperature = [280.0, 999.0, 180.0, 350.0];
    assert_eq!(apply_basic_qc(&mut temperature, 1, false).unwrap(), 1);
    assert!(temperature[1].is_nan());
    assert_eq!(temperature[0], 280.0);

    let mut scalar_wind = [2.0, -1.0, 101.0];
    assert_eq!(apply_basic_qc(&mut scalar_wind, 6, true).unwrap(), 2);
    assert!(scalar_wind[1..].iter().all(|value| value.is_nan()));

    let mut wind_component = [-50.0, 50.0];
    assert_eq!(apply_basic_qc(&mut wind_component, 6, false).unwrap(), 0);
}

#[test]
fn timezone_prefers_manual_then_metadata_then_longitude() {
    let manual = decide_timezone(Some(9.5), Some("UTC"), Some(120.0)).unwrap();
    assert_eq!(manual.offset_hours, 9.5);
    assert_eq!(manual.source, TimezoneSource::ManualOverride);

    let explicit = decide_timezone(None, Some("UTC+08:00"), Some(0.0)).unwrap();
    assert_eq!(explicit.offset_hours, 8.0);
    assert_eq!(explicit.source, TimezoneSource::FileMetadata);

    let inferred = decide_timezone(None, None, Some(145.0)).unwrap();
    assert_eq!(inferred.offset_hours, 9.75);
    assert_eq!(inferred.source, TimezoneSource::LongitudeInferred);
    assert_eq!(inferred.confidence, TimezoneConfidence::Low);

    let half_hour = decide_timezone(None, None, Some(82.5)).unwrap();
    assert_eq!(half_hour.offset_hours, 5.5);
    assert_eq!(half_hour.source, TimezoneSource::LongitudeInferred);
}

fn synthetic_shortwave(days: usize, peak_hour: f64) -> (Vec<i64>, Vec<f64>) {
    let times = (0..days * 24)
        .map(|index| index as i64 * 3600)
        .collect::<Vec<_>>();
    let shortwave = times
        .iter()
        .map(|time| {
            let hour = time.rem_euclid(86400) as f64 / 3600.0;
            let cosine = ((hour - peak_hour) / 12.0 * std::f64::consts::PI).cos();
            if cosine > 0.0 {
                900.0 * cosine.powi(2)
            } else {
                0.0
            }
        })
        .collect();
    (times, shortwave)
}

#[test]
fn solar_noon_distinguishes_local_clock_from_utc() {
    let (times, local_shortwave) = synthetic_shortwave(12, 12.0);
    let local =
        decide_timezone_with_solar(None, None, Some(116.4), &times, &local_shortwave).unwrap();
    assert_eq!(local.source, TimezoneSource::SolarNoonInferred);
    assert_eq!(local.offset_hours, 8.0);
    assert_eq!(local.confidence, TimezoneConfidence::Medium);
    assert!(!local.conflict);

    let (_, utc_shortwave) = synthetic_shortwave(12, 4.25);
    let utc = decide_timezone_with_solar(None, None, Some(116.4), &times, &utc_shortwave).unwrap();
    assert_eq!(utc.source, TimezoneSource::SolarNoonConfirmedUtc);
    assert_eq!(utc.offset_hours, 0.0);
}

#[test]
fn solar_noon_confirms_at_neu_utc_instead_of_longitude_fallback() {
    let (times, shortwave) = synthetic_shortwave(12, 11.70);
    let decision =
        decide_timezone_with_solar(None, None, Some(11.3175), &times, &shortwave).unwrap();

    assert_eq!(decision.source, TimezoneSource::SolarNoonConfirmedUtc);
    assert_eq!(decision.offset_hours, 0.0);
    assert_eq!(decision.confidence, TimezoneConfidence::Medium);
    assert!((decision.solar_noon_hour.unwrap() - 11.70).abs() < 0.1);
}

#[test]
fn declared_timezone_wins_but_disagreement_is_reported() {
    let (times, local_shortwave) = synthetic_shortwave(12, 12.0);
    let decision =
        decide_timezone_with_solar(None, Some("UTC"), Some(116.4), &times, &local_shortwave)
            .unwrap();
    assert_eq!(decision.source, TimezoneSource::FileMetadata);
    assert_eq!(decision.offset_hours, 0.0);
    assert!(decision.conflict);
    assert_eq!(decision.confidence, TimezoneConfidence::Low);
}

#[test]
fn netcdf_diagnosis_uses_the_selected_shortwave_slot_as_timezone_evidence() {
    let dir = std::env::temp_dir().join("colm-gapfill-solar-file");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("source.nc");
    let (times, shortwave) = synthetic_shortwave(12, 12.0);
    let mut file = netcdf::create(&src).unwrap();
    file.add_dimension("time", times.len()).unwrap();
    let mut time = file.add_variable::<f64>("time", &["time"]).unwrap();
    time.put_attribute("units", "seconds since 2020-01-01 00:00:00")
        .unwrap();
    time.put_values(
        &times.iter().map(|value| *value as f64).collect::<Vec<_>>(),
        ..,
    )
    .unwrap();
    let mut lat = file.add_variable::<f64>("latitude", &[]).unwrap();
    lat.put_value(39.9, ()).unwrap();
    let mut lon = file.add_variable::<f64>("longitude", &[]).unwrap();
    lon.put_value(116.4, ()).unwrap();
    let mut tair = file.add_variable::<f64>("Tair", &["time"]).unwrap();
    tair.put_attribute("units", "K").unwrap();
    tair.put_values(&vec![280.0; times.len()], ..).unwrap();
    let mut sw = file.add_variable::<f64>("SWdown", &["time"]).unwrap();
    sw.put_attribute("units", "W/m2").unwrap();
    sw.put_values(&shortwave, ..).unwrap();
    drop(file);

    let mut plan = repair_plan(None, 1);
    plan.slots.push(RepairSlot {
        index: 7,
        source_name: "SWdown".into(),
        source_units: "W/m2".into(),
        also_add: Vec::new(),
    });
    let diagnosis = diagnose_file(&src, &plan).unwrap();
    assert_eq!(diagnosis.timezone.source, TimezoneSource::SolarNoonInferred);
    assert_eq!(diagnosis.timezone.offset_hours, 8.0);
    for (label, peak) in [("start", 11.5), ("end", 12.5)] {
        let (_, sw) = synthetic_shortwave(12, peak);
        let mut file = netcdf::append(&src).unwrap();
        file.add_attribute("tabular_interval_label", label).unwrap();
        file.variable_mut("SWdown")
            .unwrap()
            .put_values(&sw, ..)
            .unwrap();
        drop(file);
        let timezone = diagnose_file(&src, &plan).unwrap().timezone;
        assert!((timezone.solar_noon_hour.unwrap() - 12.).abs() < 1e-8);
        assert_eq!(timezone.offset_hours, 8.);
    }
}

#[test]
fn nearest_grid_handles_longitude_wrap() {
    let lats = [-37.8, -37.7];
    let lons = [359.8, 0.0, 0.2];
    assert_eq!(
        nearest_grid_point(&lats, &lons, -37.73, -0.1).unwrap(),
        (1, 0)
    );
}

#[test]
fn stale_manual_coordinates_cannot_override_the_forcing_file() {
    let root = std::env::temp_dir().join(format!(
        "colm-gapfill-coordinate-contract-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("point.nc");
    {
        let mut file = netcdf::create(&path).unwrap();
        let mut latitude = file.add_variable::<f64>("latitude", &[]).unwrap();
        latitude.put_value(47.1, ()).unwrap();
        let mut longitude = file.add_variable::<f64>("longitude", &[]).unwrap();
        longitude.put_value(11.3, ()).unwrap();
    }
    let file = netcdf::open(path).unwrap();
    let error = super::site_coordinates(&file, Some(-37.7), Some(145.0)).unwrap_err();
    assert!(format!("{error:#}").contains("conflicts"));
    assert_eq!(
        super::site_coordinates(&file, Some(47.1), Some(11.3)).unwrap(),
        (47.1, 11.3)
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn additive_and_multiplicative_bias_use_only_overlap() {
    let obs = [Some(12.0), Some(14.0), None, Some(18.0)];
    let donor = [10.0, 12.0, 5000.0, 16.0];
    let add = correction(&obs, &donor, CorrectionKind::Additive, 3).unwrap();
    assert!((add.apply(20.0) - 22.0).abs() < 1e-12);

    let obs = [Some(2.0), Some(4.0), None, Some(6.0)];
    let donor = [1.0, 2.0, 9000.0, 3.0];
    let mul = correction(&obs, &donor, CorrectionKind::Multiplicative, 3).unwrap();
    assert!((mul.apply(5.0) - 10.0).abs() < 1e-12);
}

#[test]
fn correction_rejects_too_little_overlap() {
    let obs = [Some(2.0), None];
    let donor = [1.0, 2.0];
    assert!(correction(&obs, &donor, CorrectionKind::Additive, 2).is_err());
}

fn repair_plan(era5: Option<std::path::PathBuf>, short_gap_max: usize) -> RepairPlan {
    RepairPlan {
        adaptive: false,
        rain_reference: None,
        slots: vec![RepairSlot {
            index: 1,
            source_name: "Tair".into(),
            source_units: "K".into(),
            also_add: Vec::new(),
        }],
        short_gap_max,
        manual_utc_offset: None,
        latitude: None,
        longitude: None,
        era5,
        min_overlap: 2,
    }
}

fn write_source(path: &std::path::Path, values: &[f64]) {
    let mut file = netcdf::create(path).unwrap();
    file.add_attribute("time_shown_in", "UTC").unwrap();
    file.add_dimension("time", values.len()).unwrap();
    let mut time = file.add_variable::<f64>("time", &["time"]).unwrap();
    time.put_attribute("units", "seconds since 2008-01-01 00:00:00")
        .unwrap();
    time.put_values(
        &(0..values.len())
            .map(|index| index as f64 * 3600.0)
            .collect::<Vec<_>>(),
        netcdf::Extents::All,
    )
    .unwrap();
    let mut lat = file.add_variable::<f64>("latitude", &[]).unwrap();
    lat.put_values(&[-37.73], netcdf::Extents::All).unwrap();
    let mut lon = file.add_variable::<f64>("longitude", &[]).unwrap();
    lon.put_values(&[145.01], netcdf::Extents::All).unwrap();
    let mut tair = file.add_variable::<f64>("Tair", &["time"]).unwrap();
    tair.set_fill_value(-9999.0).unwrap();
    tair.put_attribute("units", "K").unwrap();
    tair.put_values(values, netcdf::Extents::All).unwrap();
    let mut station_code = file.add_variable::<i32>("station_code", &[]).unwrap();
    station_code
        .put_values(&[42], netcdf::Extents::All)
        .unwrap();
}

#[test]
fn float_repair_rejects_missing_markers_at_storage_precision_before_publishing() {
    let dir = std::env::temp_dir().join(format!("colm-float-marker-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("source.nc");
    let dst = dir.join("repaired.nc");
    write_source(&src, &[280., 281., 282.]);
    {
        let mut file = netcdf::append(&src).unwrap();
        file.variable_mut("Tair")
            .unwrap()
            .put_attribute("missing_value", 281_f64)
            .unwrap();
        let mut ta = file.add_variable::<f32>("TA", &["time"]).unwrap();
        ta.set_fill_value(280_f32).unwrap();
        ta.put_attribute("units", "K").unwrap();
        // The two neighbors average to 280 + half a float32 ulp, which rounds to 280.
        let bits = 280_f32.to_bits();
        ta.put_values(
            &[f32::from_bits(bits - 1), 280., f32::from_bits(bits + 2)],
            ..,
        )
        .unwrap();
    }
    std::fs::write(&dst, b"previous").unwrap();
    let mut plan = repair_plan(None, 1);
    for name in ["Tair", "TA"] {
        plan.slots[0].source_name = name.into();
        let err = repair_file(&src, &dst, &plan).unwrap_err();
        assert!(err.to_string().contains("missing value"), "{err:#}");
        assert_eq!(std::fs::read(&dst).unwrap(), b"previous");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn short_gap_repair_writes_a_new_file_with_qc_and_keeps_source_unchanged() {
    let dir = std::env::temp_dir().join("colm-gapfill-short-file");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("source.nc");
    let dst = dir.join("repaired.nc");
    write_source(&src, &[280.0, -9999.0, 282.0]);

    let summary = repair_file(&src, &dst, &repair_plan(None, 1)).unwrap();
    assert_eq!(summary.variables[0].interpolated, 1);
    assert_eq!(summary.unresolved(), 0);

    let source: Vec<f64> = netcdf::open(&src)
        .unwrap()
        .variable("Tair")
        .unwrap()
        .get_values(netcdf::Extents::All)
        .unwrap();
    assert_eq!(source, vec![280.0, -9999.0, 282.0]);

    let output = netcdf::open(&dst).unwrap();
    assert!(output.variable("Tair_gapfill_method").is_none());
    let repaired: Vec<f64> = output
        .variable("Tair")
        .unwrap()
        .get_values(netcdf::Extents::All)
        .unwrap();
    assert_eq!(repaired, vec![280.0, 281.0, 282.0]);
    let qc: Vec<u8> = output
        .variable("Tair_gapfill_qc")
        .unwrap()
        .get_values(netcdf::Extents::All)
        .unwrap();
    assert_eq!(qc, vec![QC_OBSERVED, QC_INTERPOLATED, QC_OBSERVED]);
    assert_eq!(
        output
            .variable("Tair_gapfill_qc")
            .unwrap()
            .attribute_value("flag_values")
            .unwrap()
            .unwrap(),
        netcdf::AttributeValue::Uchars(vec![0, 1, 2, 3, 4, 5, 6, 9])
    );
    assert!(output.attribute("colm_gapfill_timezone_source").is_some());
    assert_eq!(
        format!("{:?}", output.variable("station_code").unwrap().vartype()),
        "Int(I32)",
        "untouched ancillary variables must retain their netCDF dtype"
    );
}

#[test]
fn float_vpd_repair_survives_rediagnosis_and_conversion_at_dry_limit() {
    let dir = std::env::temp_dir().join(format!("colm-float-vpd-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("source.nc");
    let dst = dir.join("repaired.nc");
    write_source(&src, &[281.; 5]);
    let mut plan = repair_plan(None, 1);
    plan.slots.clear();
    let mut file = netcdf::append(&src).unwrap();
    // At the second gap the interpolated temperature also rounds down on storage.
    let warmer = f32::from_bits(281_f32.to_bits() + 1);
    let dry = 10.613343_f32;
    for (index, name, unit, values) in [
        (1, "TA", "K", [281., 285., 281., f32::NAN, warmer]),
        (2, "VPD", "hPa", [dry, f32::NAN, dry, f32::NAN, 10.613365]),
        (3, "PSurf", "Pa", [101325.; 5]),
    ] {
        let mut var = file.add_variable::<f32>(name, &["time"]).unwrap();
        var.put_attribute("units", unit).unwrap();
        var.put_values(&values, ..).unwrap();
        plan.slots.push(RepairSlot {
            index,
            source_name: name.into(),
            source_units: unit.into(),
            also_add: vec![],
        });
    }
    file.close().unwrap();
    assert_eq!(repair_file(&src, &dst, &plan).unwrap().unresolved(), 0);
    assert_eq!(diagnose_file(&dst, &plan).unwrap().missing(), 0);
    let conversion = crate::convert::Plan {
        slots: ["1=TA:K", "2=VPD:hPa", "3=PSurf:Pa"]
            .map(|spec| crate::parse_slot_spec(spec).unwrap())
            .to_vec(),
        heights: None,
    };
    crate::convert::convert(&dst, &dir.join("published.nc"), &conversion).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn custom_humidity_repair_preserves_selected_fraction_and_marks_only_the_gap() {
    let dir = std::env::temp_dir().join(format!("colm-rh-custom-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("source.nc");
    let dst = dir.join("repaired.nc");
    write_source(&src, &[293.15; 3]);
    let mut plan = repair_plan(None, 1);
    plan.adaptive = true;
    let mut file = netcdf::append(&src).unwrap();
    for (index, name, unit, selected, values) in [
        (2, "Humidity", "1", "fraction", [0.5, f64::NAN, 0.5]),
        (3, "PSurf", "Pa", "Pa", [100000.; 3]),
    ] {
        let mut var = file.add_variable::<f64>(name, &["time"]).unwrap();
        var.put_attribute("units", unit).unwrap();
        var.put_values(&values, ..).unwrap();
        plan.slots.push(RepairSlot {
            index,
            source_name: name.into(),
            source_units: selected.into(),
            also_add: Vec::new(),
        });
    }
    drop(file);
    repair_file(&src, &dst, &plan).unwrap();
    assert_eq!(diagnose_file(&src, &plan).unwrap().missing(), 1);
    assert_eq!(diagnose_file(&dst, &plan).unwrap().missing(), 0);
    let output = netcdf::open(&dst).unwrap();
    let rh = output.variable("Humidity").unwrap();
    assert_eq!(
        variable_string_attribute(&rh, "units").as_deref(),
        Some("fraction")
    );
    assert!((rh.get_value::<f64, _>(1).unwrap() - 0.5).abs() < 1e-12);
    let qc = output
        .variable("Humidity_gapfill_qc")
        .unwrap()
        .get_values::<u8, _>(..)
        .unwrap();
    assert_eq!(qc, [0, 1, 0]);
    drop(output);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn rh_observations_survive_temperature_support_repair() {
    let dir = std::env::temp_dir().join("colm-gapfill-rh-support");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("source.nc");
    let dst = dir.join("repaired.nc");

    let mut file = netcdf::create(&src).unwrap();
    file.add_attribute("time_shown_in", "UTC").unwrap();
    file.add_dimension("time", 3).unwrap();
    let mut time = file.add_variable::<f64>("time", &["time"]).unwrap();
    time.put_attribute("units", "seconds since 2020-01-01 00:00:00")
        .unwrap();
    time.put_values(&[0.0, 3600.0, 7200.0], netcdf::Extents::All)
        .unwrap();
    let mut lat = file.add_variable::<f64>("latitude", &[]).unwrap();
    lat.put_value(47.1, ()).unwrap();
    let mut lon = file.add_variable::<f64>("longitude", &[]).unwrap();
    lon.put_value(11.3, ()).unwrap();
    let mut tair = file.add_variable::<f64>("Tair", &["time"]).unwrap();
    tair.set_fill_value(-9999.0).unwrap();
    tair.put_attribute("units", "K").unwrap();
    tair.put_values(&[280.0, -9999.0, 284.0], netcdf::Extents::All)
        .unwrap();
    let mut ps = file.add_variable::<f64>("PSurf", &["time"]).unwrap();
    ps.put_attribute("units", "Pa").unwrap();
    ps.put_values(&[90000.0, 90000.0, 90000.0], netcdf::Extents::All)
        .unwrap();
    let mut rh = file.add_variable::<f64>("RH", &["time"]).unwrap();
    rh.put_attribute("units", "%").unwrap();
    rh.put_values(&[50.0, 50.0, 50.0], netcdf::Extents::All)
        .unwrap();
    drop(file);

    let mut plan = repair_plan(None, 1);
    plan.slots.push(RepairSlot {
        index: 2,
        source_name: "RH".into(),
        source_units: "%".into(),
        also_add: Vec::new(),
    });
    plan.slots.push(RepairSlot {
        index: 3,
        source_name: "PSurf".into(),
        source_units: "Pa".into(),
        also_add: Vec::new(),
    });

    let diagnosis = diagnose_file(&src, &plan).unwrap();
    assert_eq!(diagnosis.variables[1].missing, 0);
    repair_file(&src, &dst, &plan).unwrap();
    let output = netcdf::open(&dst).unwrap();
    let rh_out: Vec<f64> = output
        .variable("RH")
        .unwrap()
        .get_values(netcdf::Extents::All)
        .unwrap();
    assert_eq!(rh_out, vec![50.0, 50.0, 50.0]);
    let rh_qc: Vec<u8> = output
        .variable("RH_gapfill_qc")
        .unwrap()
        .get_values(netcdf::Extents::All)
        .unwrap();
    assert_eq!(rh_qc, vec![QC_OBSERVED, QC_OBSERVED, QC_OBSERVED]);
}

#[test]
fn short_gap_repair_updates_classic_netcdf3_files() {
    let dir = std::env::temp_dir().join("colm-gapfill-classic-file");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("source.nc");
    let dst = dir.join("repaired.nc");

    let mut file = netcdf::create_with(&src, netcdf::Options::_64BIT_OFFSET).unwrap();
    file.add_attribute("time_shown_in", "UTC").unwrap();
    file.add_dimension("time", 3).unwrap();
    {
        let mut time = file.add_variable::<f64>("time", &["time"]).unwrap();
        time.put_attribute("units", "seconds since 2008-01-01 00:00:00")
            .unwrap();
    }
    file.add_variable::<f64>("latitude", &[]).unwrap();
    file.add_variable::<f64>("longitude", &[]).unwrap();
    {
        let mut tair = file.add_variable::<f64>("Tair", &["time"]).unwrap();
        tair.set_fill_value(-9999.0).unwrap();
        tair.put_attribute("units", "K").unwrap();
    }
    file.enddef().unwrap();
    file.variable_mut("time")
        .unwrap()
        .put_values(&[0.0, 3600.0, 7200.0], netcdf::Extents::All)
        .unwrap();
    file.variable_mut("latitude")
        .unwrap()
        .put_value(-37.73, ())
        .unwrap();
    file.variable_mut("longitude")
        .unwrap()
        .put_value(145.01, ())
        .unwrap();
    file.variable_mut("Tair")
        .unwrap()
        .put_values(&[280.0, -9999.0, 282.0], netcdf::Extents::All)
        .unwrap();
    drop(file);

    repair_file(&src, &dst, &repair_plan(None, 1)).unwrap();
    let output = netcdf::open(&dst).unwrap();
    let repaired: Vec<f64> = output
        .variable("Tair")
        .unwrap()
        .get_values(netcdf::Extents::All)
        .unwrap();
    assert_eq!(repaired, vec![280.0, 281.0, 282.0]);
    let qc: Vec<i16> = output
        .variable("Tair_gapfill_qc")
        .unwrap()
        .get_values(netcdf::Extents::All)
        .unwrap();
    assert_eq!(
        qc,
        vec![
            i16::from(QC_OBSERVED),
            i16::from(QC_INTERPOLATED),
            i16::from(QC_OBSERVED)
        ]
    );
    assert_eq!(
        output
            .variable("Tair_gapfill_qc")
            .unwrap()
            .attribute_value("flag_values")
            .unwrap()
            .unwrap(),
        netcdf::AttributeValue::Shorts(vec![0, 1, 2, 3, 4, 5, 6, 9])
    );
    assert!(output.attribute("colm_gapfill_version").is_some());
}

#[test]
fn failed_observation_qc_is_reported_and_repaired_like_a_gap() {
    let dir = std::env::temp_dir().join("colm-gapfill-qc-file");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("source.nc");
    let dst = dir.join("repaired.nc");
    write_source(&src, &[280.0, 999.0, 282.0]);

    let diagnosis = diagnose_file(&src, &repair_plan(None, 1)).unwrap();
    assert_eq!(diagnosis.variables[0].quality_rejected, 1);
    assert_eq!(diagnosis.missing(), 1);

    let summary = repair_file(&src, &dst, &repair_plan(None, 1)).unwrap();
    assert_eq!(summary.variables[0].quality_rejected, 1);
    assert_eq!(summary.variables[0].interpolated, 1);
    let repaired: Vec<f64> = netcdf::open(&dst)
        .unwrap()
        .variable("Tair")
        .unwrap()
        .get_values(netcdf::Extents::All)
        .unwrap();
    assert_eq!(repaired, vec![280.0, 281.0, 282.0]);
}

#[test]
fn declared_missing_value_is_not_reported_as_a_qc_rejection() {
    let dir = std::env::temp_dir().join("colm-gapfill-missing-value");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("source.nc");
    write_source(&src, &[280.0, -8888.0, 282.0]);
    netcdf::append(&src)
        .unwrap()
        .variable_mut("Tair")
        .unwrap()
        .put_attribute("missing_value", -8888.0_f64)
        .unwrap();

    let diagnosis = diagnose_file(&src, &repair_plan(None, 1)).unwrap();
    assert_eq!(diagnosis.variables[0].missing, 1);
    assert_eq!(diagnosis.variables[0].quality_rejected, 0);
}

#[test]
fn local_timezone_metadata_uses_a_numeric_offset_and_survives_rediagnosis() {
    let dir = std::env::temp_dir().join("colm-gapfill-local-timezone");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("source.nc");
    write_source(&src, &[280.0, 281.0, 282.0]);
    {
        let mut file = netcdf::append(&src).unwrap();
        file.add_attribute("time_shown_in", "local standard time")
            .unwrap();
        file.add_attribute("time_zone", "Australia/Brisbane")
            .unwrap();
        file.add_attribute("local_utc_offset_hours", 10.0_f64)
            .unwrap();
    }
    let report = diagnose_file(&src, &repair_plan(None, 1)).unwrap();
    assert_eq!(report.timezone.offset_hours, 10.0);
    assert_eq!(report.timezone.source, TimezoneSource::FileMetadata);

    let dst = dir.join("repaired.nc");
    let mut plan = repair_plan(None, 1);
    plan.manual_utc_offset = Some(9.5);
    repair_file(&src, &dst, &plan).unwrap();
    let report = diagnose_file(&dst, &repair_plan(None, 1)).unwrap();
    assert_eq!(report.timezone.offset_hours, 9.5);
    assert_eq!(report.timezone.source, TimezoneSource::FileMetadata);
}

fn apply_donor_transform(
    times: &[i64],
    values: &mut [f64],
    units: &str,
    transform: DonorTransform,
    interval_amounts: bool,
) -> Result<()> {
    let cumulative = normalize_donor(times, values, units, transform, interval_amounts)?;
    let merged = times
        .iter()
        .copied()
        .zip(values.iter().map(|&value| (value, cumulative)))
        .collect();
    values.copy_from_slice(&donor_rates(merged).1);
    Ok(())
}

#[test]
fn accumulated_era5_water_and_energy_are_deaccumulated_across_midnight() {
    let times = [23 * 3600, 24 * 3600, 25 * 3600, 26 * 3600];
    let mut water = [0.023, 0.024, 0.001, 0.003];
    apply_donor_transform(
        &times,
        &mut water,
        "m",
        DonorTransform::AccumulatedWater,
        false,
    )
    .unwrap();
    assert!(water[0].is_nan());
    for (got, amount_m) in water[1..].iter().zip([0.001, 0.001, 0.002]) {
        let expected = amount_m * 1000.0 / 3600.0;
        assert!((got - expected).abs() < 1e-12, "{got} != {expected}");
    }

    let mut energy = [82_800.0, 86_400.0, 3_600.0, 10_800.0];
    apply_donor_transform(
        &times,
        &mut energy,
        "J m-2",
        DonorTransform::AccumulatedEnergy,
        false,
    )
    .unwrap();
    assert!(energy[0].is_nan());
    assert_eq!(&energy[1..], &[1.0, 1.0, 2.0]);
}

#[test]
fn timeseries_interval_amounts_are_converted_without_second_deaccumulation() {
    let times = [0, 3600, 7200];
    let mut water = [0.001, 0.002, 0.0];
    apply_donor_transform(
        &times,
        &mut water,
        "m",
        DonorTransform::AccumulatedWater,
        true,
    )
    .unwrap();
    assert_eq!(water, [1.0 / 3600.0, 2.0 / 3600.0, 0.0]);

    let mut rates = [12.0, 0.0, 42.0];
    apply_donor_transform(
        &times,
        &mut rates,
        "W/m2",
        DonorTransform::AccumulatedEnergy,
        false,
    )
    .unwrap();
    assert_eq!(rates, [12., 0., 42.]);
    let mut precip = [3.6, 0., 3.6];
    apply_donor_transform(
        &times,
        &mut precip,
        "mm/h",
        DonorTransform::AccumulatedWater,
        false,
    )
    .unwrap();
    assert_eq!(precip, [0.001, 0., 0.001]);
    let interpolated = sample_donor(&[0, 3600], &[280.0, 282.0], &[1800], false).unwrap();
    assert_eq!(interpolated, [281.0]);

    let held = sample_donor(&[0, 3600], &[10.0, 20.0], &[0, 1800, 3600], true).unwrap();
    assert_eq!(held, [10.0, 20.0, 20.0]);
}

#[test]
fn cds_point_amounts_only_clip_negative_packing_noise() {
    let times = [0, 3600, 7200, 10800];
    for (kind, units, noise, invalid) in [
        (DonorTransform::AccumulatedWater, "m", -1.67e-8, -1e-6),
        (DonorTransform::AccumulatedWater, "mm", -1.67e-5, -1e-3),
        (DonorTransform::AccumulatedEnergy, "J m**-2", -2., -10.),
    ] {
        let mut values = [noise, invalid, -noise, f64::NAN];
        apply_donor_transform(&times, &mut values, units, kind, true).unwrap();
        assert_eq!(values[0], 0., "{units}");
        assert!(values[1].is_nan());
        assert!(values[2] > 0.);
        assert!(values[3].is_nan());
    }
}

#[test]
fn unsupported_cf_calendar_is_rejected() {
    let dir = std::env::temp_dir().join("colm-gapfill-calendar");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("source.nc");
    write_source(&src, &[280.0, 281.0, 282.0]);
    netcdf::append(&src)
        .unwrap()
        .variable_mut("time")
        .unwrap()
        .put_attribute("calendar", "noleap")
        .unwrap();

    let error = diagnose_file(&src, &repair_plan(None, 1))
        .unwrap_err()
        .to_string();
    assert!(error.contains("unsupported CF calendar"), "{error}");
}

#[test]
fn non_finite_time_coordinates_are_rejected() {
    let dir = std::env::temp_dir().join("colm-gapfill-invalid-time");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("source.nc");
    write_source(&src, &[280.0, 281.0, 282.0]);
    netcdf::append(&src)
        .unwrap()
        .variable_mut("time")
        .unwrap()
        .put_value(f64::NAN, 1)
        .unwrap();
    let error = diagnose_file(&src, &repair_plan(None, 1))
        .unwrap_err()
        .to_string();
    assert!(error.contains("non-finite"), "{error}");
}

#[test]
fn donor_fill_rejects_invalid_donors_before_and_after_correction() {
    let mut values = [280.0, f64::NAN];
    let donor = [280.0, 9999.0];
    let months = [1, 1];
    let mut qc = [QC_OBSERVED, QC_UNRESOLVED];
    fill_from_donor(&mut values, &donor, &months, &mut qc, 1, false, 1).unwrap();
    assert!(values[1].is_nan());
    assert_eq!(qc[1], QC_UNRESOLVED);

    let mut values = [280.0, f64::NAN];
    let donor = [9999.0, 281.0];
    let mut qc = [QC_OBSERVED, QC_UNRESOLVED];
    let error = fill_from_donor(&mut values, &donor, &months, &mut qc, 1, false, 1)
        .unwrap_err()
        .to_string();
    assert!(error.contains("overlapping samples"), "{error}");
}

#[test]
fn donor_fill_never_creates_negative_scalar_wind() {
    let mut values = [10.0, f64::NAN];
    let donor = [20.0, 5.0];
    let months = [1, 1];
    let mut qc = [QC_OBSERVED, QC_UNRESOLVED];

    fill_from_donor(&mut values, &donor, &months, &mut qc, 6, true, 1).unwrap();

    assert!(values[1].is_nan());
    assert_eq!(qc[1], QC_UNRESOLVED);
}

#[test]
fn donor_sampling_does_not_bridge_a_missing_era5_interval() {
    let sampled = sample_donor(&[0, 3600, 10_800], &[0.0, 1.0, 3.0], &[7200], false).unwrap();
    assert!(sampled[0].is_nan());
    assert!(sample_donor(&[0, 7200], &[0., 1.], &[3600], true).unwrap()[0].is_nan());
}

#[test]
fn cf_time_units_reject_invalid_calendar_and_clock_values() {
    assert!(parse_cf_time_units("hours since 2020-02-30 00:00:00").is_err());
    assert!(parse_cf_time_units("hours since 2020-01-01 24:00:00").is_err());
    assert!(parse_cf_time_units("hours since 2020-01-01 00:00:00 garbage").is_err());
    assert!(parse_cf_time_units("hours since 2020-01-01 00:00:00+01:00").is_err());
    assert_eq!(
        parse_cf_time_units("hours since 2020-01-01T00:00:00.000Z").unwrap(),
        parse_cf_time_units("hours since 2020-01-01").unwrap()
    );
}

#[test]
fn repair_plan_rejects_ambiguous_or_zero_overlap_inputs_before_io() {
    let missing = std::path::Path::new("does-not-need-to-exist.nc");
    let mut plan = repair_plan(None, 1);
    plan.min_overlap = 0;
    assert!(diagnose_file(missing, &plan)
        .unwrap_err()
        .to_string()
        .contains("at least one"));

    let mut plan = repair_plan(None, 1);
    plan.short_gap_max = i32::MAX as usize + 1;
    assert!(diagnose_file(missing, &plan)
        .unwrap_err()
        .to_string()
        .contains("too large"));

    let mut plan = repair_plan(None, 1);
    plan.slots.push(plan.slots[0].clone());
    assert!(diagnose_file(missing, &plan)
        .unwrap_err()
        .to_string()
        .contains("listed more than once"));

    let mut plan = repair_plan(None, 1);
    let source = plan.slots[0].source_name.clone();
    plan.slots[0].also_add.push(source);
    assert!(diagnose_file(missing, &plan)
        .unwrap_err()
        .to_string()
        .contains("both as its source"));
}

fn write_era5_temperature(
    path: &std::path::Path,
    time_values: &[f64],
    latitude: f64,
    longitude: f64,
    values: &[f64],
) {
    let mut file = netcdf::create(path).unwrap();
    file.add_dimension("valid_time", time_values.len()).unwrap();
    file.add_dimension("latitude", 1).unwrap();
    file.add_dimension("longitude", 1).unwrap();
    let mut time = file
        .add_variable::<f64>("valid_time", &["valid_time"])
        .unwrap();
    time.put_attribute("units", "hours since 2008-01-01 00:00:00")
        .unwrap();
    time.put_values(time_values, netcdf::Extents::All).unwrap();
    let mut lat = file.add_variable::<f64>("latitude", &["latitude"]).unwrap();
    lat.put_values(&[latitude], netcdf::Extents::All).unwrap();
    let mut lon = file
        .add_variable::<f64>("longitude", &["longitude"])
        .unwrap();
    lon.put_values(&[longitude], netcdf::Extents::All).unwrap();
    let mut t2m = file
        .add_variable::<f64>("t2m", &["valid_time", "latitude", "longitude"])
        .unwrap();
    t2m.put_attribute("units", "K").unwrap();
    t2m.put_values(values, netcdf::Extents::All).unwrap();
}

fn write_era5_precip(path: &std::path::Path, file_name_is_timeseries: bool) {
    let mut file = netcdf::create(path).unwrap();
    if !file_name_is_timeseries {
        file.add_attribute("dataset", "reanalysis-era5-land-timeseries")
            .unwrap();
    }
    file.add_dimension("valid_time", 2).unwrap();
    file.add_dimension("latitude", 1).unwrap();
    file.add_dimension("longitude", 1).unwrap();
    let mut time = file
        .add_variable::<f64>("valid_time", &["valid_time"])
        .unwrap();
    time.put_attribute("units", "hours since 2008-01-01 00:00:00")
        .unwrap();
    time.put_values(&[0.0, 1.0], netcdf::Extents::All).unwrap();
    let mut lat = file.add_variable::<f64>("latitude", &["latitude"]).unwrap();
    lat.put_values(&[10.0], netcdf::Extents::All).unwrap();
    let mut lon = file
        .add_variable::<f64>("longitude", &["longitude"])
        .unwrap();
    lon.put_values(&[20.0], netcdf::Extents::All).unwrap();
    let mut tp = file
        .add_variable::<f64>("tp", &["valid_time", "latitude", "longitude"])
        .unwrap();
    tp.put_attribute("units", "m").unwrap();
    tp.put_values(&[0.001, 0.002], netcdf::Extents::All)
        .unwrap();
}

#[test]
fn era5_timeseries_interval_detection_uses_metadata_before_filename() {
    let dir = std::env::temp_dir().join("colm-gapfill-era5-metadata");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    write_era5_precip(&dir.join("renamed-cache.nc"), false);
    let origin = crate::civil::days_from_civil(2008, 1, 1) * 86400;
    let values = Era5Catalog::open(&dir, 10.0, 20.0)
        .unwrap()
        .series(4, false, &[origin, origin + 3600], 10.0, 20.0)
        .unwrap();
    assert_eq!(
        values,
        vec![0.001 * 1000.0 / 3600.0, 0.002 * 1000.0 / 3600.0]
    );
}

#[test]
fn era5_catalog_merges_multiple_month_files_in_time_order() {
    let dir = std::env::temp_dir().join("colm-gapfill-era5-months");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    write_era5_temperature(
        &dir.join("era5land_2008_01.nc"),
        &[0.0, 1.0],
        10.0,
        20.0,
        &[1.0, 2.0],
    );
    write_era5_temperature(
        &dir.join("era5land_2008_02.nc"),
        &[2.0, 3.0],
        10.0,
        20.0,
        &[3.0, 4.0],
    );
    let origin = crate::civil::days_from_civil(2008, 1, 1) * 86400;
    let values = Era5Catalog::open(&dir, 10.0, 20.0)
        .unwrap()
        .series(
            1,
            false,
            &[origin, origin + 3600, origin + 7200, origin + 10800],
            10.0,
            20.0,
        )
        .unwrap();
    assert_eq!(values, vec![1.0, 2.0, 3.0, 4.0]);
}

#[test]
fn era5_cache_root_resolves_the_downloaded_point_directory() {
    let root = std::env::temp_dir().join("colm-gapfill-era5-point-root");
    let _ = std::fs::remove_dir_all(&root);
    let point = root.join(era5_point_cache_name(-37.73, 145.01));
    assert!(point.ends_with("era5land_lat_m37p7_lon_p145p0"));
    std::fs::create_dir_all(&point).unwrap();
    write_era5_temperature(
        &root.join("legacy_other_station.nc"),
        &[0.0, 1.0],
        0.0,
        0.0,
        &[999.0, 999.0],
    );
    write_era5_temperature(
        &point.join("era5land_timeseries_2008.nc"),
        &[0.0, 1.0],
        -37.7,
        145.0,
        &[280.0, 281.0],
    );
    let origin = crate::civil::days_from_civil(2008, 1, 1) * 86400;
    let values = Era5Catalog::open(&root, -37.73, 145.01)
        .unwrap()
        .series(1, false, &[origin, origin + 3600], -37.73, 145.01)
        .unwrap();
    assert_eq!(values, vec![280.0, 281.0]);
}

#[test]
fn era5_cache_for_a_different_grid_point_is_rejected() {
    let dir = std::env::temp_dir().join("colm-gapfill-era5-wrong-grid");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("source.nc");
    write_source(&src, &[281.0, 282.0, -9999.0, -9999.0, 285.0, 286.0]);
    let donor = dir.join("era5.nc");
    write_era5_temperature(
        &donor,
        &[0.0, 1.0, 2.0, 3.0, 4.0, 5.0],
        0.0,
        0.0,
        &[279.0, 280.0, 281.0, 282.0, 283.0, 284.0],
    );
    let error = repair_file(&src, &dir.join("repaired.nc"), &repair_plan(Some(donor), 1))
        .unwrap_err()
        .to_string();
    assert!(error.contains("too far"), "{error}");
}

#[test]
fn a_long_gap_uses_the_nearest_era5_grid_and_overlap_bias() {
    let dir = std::env::temp_dir().join("colm-gapfill-era5-file");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("source.nc");
    let dst = dir.join("repaired.nc");
    let donor = dir.join("era5.nc");
    write_source(&src, &[281.0, 282.0, -9999.0, -9999.0, 285.0, 286.0]);
    {
        let mut file = netcdf::create(&donor).unwrap();
        file.add_dimension("valid_time", 6).unwrap();
        file.add_dimension("latitude", 2).unwrap();
        file.add_dimension("longitude", 2).unwrap();
        let mut time = file
            .add_variable::<f64>("valid_time", &["valid_time"])
            .unwrap();
        time.put_attribute("units", "hours since 2008-01-01 00:00:00")
            .unwrap();
        time.put_values(&[0.0, 1.0, 2.0, 3.0, 4.0, 5.0], netcdf::Extents::All)
            .unwrap();
        let mut lat = file.add_variable::<f64>("latitude", &["latitude"]).unwrap();
        lat.put_values(&[-38.0, -37.7], netcdf::Extents::All)
            .unwrap();
        let mut lon = file
            .add_variable::<f64>("longitude", &["longitude"])
            .unwrap();
        lon.put_values(&[144.9, 145.0], netcdf::Extents::All)
            .unwrap();
        let mut t2m = file
            .add_variable::<f64>("t2m", &["valid_time", "latitude", "longitude"])
            .unwrap();
        t2m.put_attribute("units", "K").unwrap();
        let mut values = Vec::new();
        for time in 0..6 {
            for lat in 0..2 {
                for lon in 0..2 {
                    values.push(279.0 + time as f64 + lat as f64 * 20.0 + lon as f64 * 40.0);
                }
            }
        }
        t2m.put_values(&values, netcdf::Extents::All).unwrap();
    }

    // 最近格点 (lat=1, lon=1) 的 donor 是 339..344；观测是 donor -58。
    let summary = repair_file(&src, &dst, &repair_plan(Some(donor), 1)).unwrap();
    assert_eq!(summary.variables[0].era5_corrected, 2);
    let output = netcdf::open(&dst).unwrap();
    let t = output.variable("Tair").unwrap();
    assert_eq!(
        variable_string_attribute(&t, "gapfill_correction_kind").as_deref(),
        Some("additive")
    );
    assert_eq!(
        variable_string_attribute(&t, "gapfill_correction_monthly").as_deref(),
        Some("1:-58")
    );
    assert_eq!(
        numeric_variable_attribute(&t, "gapfill_correction_global"),
        Some(-58.0)
    );
    assert_eq!(
        numeric_variable_attribute(&t, "gapfill_correction_overlap"),
        Some(4.0)
    );
    let repaired: Vec<f64> = netcdf::open(&dst)
        .unwrap()
        .variable("Tair")
        .unwrap()
        .get_values(netcdf::Extents::All)
        .unwrap();
    assert_eq!(repaired, vec![281.0, 282.0, 283.0, 284.0, 285.0, 286.0]);
}

#[test]
fn installing_repaired_file_keeps_a_retained_recovery_backup() {
    let dir = std::env::temp_dir().join(format!(
        "colm-install-backup-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let destination = dir.join("forcing.nc");
    let temporary = dir.join("prepared.nc");
    let retained = dir.join(format!(".forcing.nc.gapfill-{}.backup", std::process::id()));
    std::fs::write(&destination, b"previous output").unwrap();
    std::fs::write(&temporary, b"new output").unwrap();
    std::fs::write(&retained, b"retained recovery data").unwrap();
    super::install_repaired_file(&temporary, &destination).unwrap();
    assert_eq!(std::fs::read(&destination).unwrap(), b"new output");
    assert_eq!(std::fs::read(&retained).unwrap(), b"retained recovery data");
    assert!(!temporary.exists());
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_failed_repaired_file_install_preserves_previous_output_and_recovery_data() {
    let dir = std::env::temp_dir().join(format!(
        "colm-install-rollback-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let destination = dir.join("forcing.nc");
    let retained = dir.join(format!(".forcing.nc.gapfill-{}.backup", std::process::id()));
    std::fs::write(&destination, b"previous output").unwrap();
    std::fs::write(&retained, b"retained recovery data").unwrap();
    let error = super::install_repaired_file(&dir.join("missing.nc"), &destination).unwrap_err();
    assert!(
        error.to_string().contains("previous file left unchanged"),
        "{error:#}"
    );
    assert_eq!(std::fs::read(&destination).unwrap(), b"previous output");
    assert_eq!(std::fs::read(&retained).unwrap(), b"retained recovery data");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn independent_repaired_file_installs_replace_atomically() {
    let dir = std::env::temp_dir().join(format!(
        "colm-install-concurrent-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let destination = dir.join("forcing.nc");
    std::fs::write(&destination, b"previous").unwrap();
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let workers: Vec<_> = [b"first".as_slice(), b"second".as_slice()]
        .into_iter()
        .enumerate()
        .map(|(i, bytes)| {
            let temp = dir.join(format!("temp-{i}"));
            std::fs::write(&temp, bytes).unwrap();
            let target = destination.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                super::install_repaired_file(&temp, &target)
            })
        })
        .collect();
    for worker in workers {
        worker.join().unwrap().unwrap();
    }
    let value = std::fs::read(&destination).unwrap();
    assert!(value == b"first" || value == b"second");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn gap_repair_rejects_packed_observations_before_writing() {
    let dir = std::env::temp_dir().join("colm-gapfill-packed");
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("source.nc");
    write_source(&src, &[280., -9999., 282.]);
    let mut file = netcdf::append(&src).unwrap();
    file.variable_mut("Tair")
        .unwrap()
        .put_attribute("scale_factor", 0.001)
        .unwrap();
    drop(file);
    let dst = dir.join("existing.nc");
    std::fs::write(&dst, "keep").unwrap();
    let plan = repair_plan(None, 1);
    assert!(diagnose_file(&src, &plan)
        .unwrap_err()
        .to_string()
        .contains("packed"));
    assert!(repair_file(&src, &dst, &plan)
        .unwrap_err()
        .to_string()
        .contains("packed"));
    assert_eq!(std::fs::read_to_string(dst).unwrap(), "keep");
}

#[test]
fn external_forcing_is_explicit_complete_and_distinct_from_station_correction() {
    let dir = std::env::temp_dir().join("colm-gapfill-external");
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("source.nc");
    let donor = dir.join("donor.nc");
    let dst = dir.join("output.nc");
    let plan = repair_plan(Some(donor.clone()), 1);
    write_era5_temperature(&donor, &[0., 1., 2.], -37.7, 145., &[281., 282., 283.]);
    write_source(&src, &[280., -9999., -9999.]);
    assert!(repair_file_with_external(&src, &dst, &plan, &[1])
        .unwrap_err()
        .to_string()
        .contains("entirely missing"));
    write_source(&src, &[-9999.; 4]);
    assert!(repair_file_with_external(&src, &dst, &plan, &[1])
        .unwrap_err()
        .to_string()
        .contains("unresolved"));
    write_source(&src, &[-9999.; 3]);
    assert!(repair_file(&src, &dst, &plan).is_err());
    let report = repair_file_with_external(&src, &dst, &plan, &[1]).unwrap();
    assert!(!report.needs_era5());
    assert_eq!(
        (
            report.variables[0].era5_corrected,
            report.variables[0].external
        ),
        (0, 3)
    );
    let second = dir.join("second.nc");
    repair_file(&dst, &second, &repair_plan(None, 1)).unwrap();
    for path in [dst, second] {
        let out = netcdf::open(path).unwrap();
        let t = out.variable("Tair").unwrap();
        assert_eq!(t.get_values::<f64, _>(..).unwrap(), vec![281., 282., 283.]);
        assert_eq!(
            numeric_variable_attribute(&t, "gapfill_correction_overlap"),
            Some(0.)
        );
        assert_eq!(
            out.variable("Tair_gapfill_qc")
                .unwrap()
                .get_values::<u8, _>(..)
                .unwrap(),
            vec![QC_EXTERNAL; 3]
        );
    }
}

#[test]
fn staged_qair_uses_measured_rh_and_repaired_support_before_interpolation() {
    let dir = std::env::temp_dir().join("colm-gapfill-derived");
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("source.nc");
    let dst = dir.join("output.nc");
    write_source(&src, &[280., -9999., 282., 283.]);
    let mut file = netcdf::append(&src).unwrap();
    for (name, units, values) in [
        ("RH", "%", [40., 80., 80., 40.]),
        ("Psurf", "Pa", [100000., 100000., f64::NAN, 100000.]),
        ("Qair", "kg/kg", [0.003, -9999., -9999., 0.004]),
    ] {
        let mut v = file.add_variable::<f64>(name, &["time"]).unwrap();
        v.put_attribute("units", units).unwrap();
        if name == "Qair" {
            v.set_fill_value(-9999.).unwrap();
            v.put_attribute("tabular_humidity_source", "RH").unwrap();
        }
        v.put_values(&values, ..).unwrap();
    }
    drop(file);
    let mut plan = repair_plan(None, 1);
    for (index, name, units) in [(2, "Qair", "kg/kg"), (3, "Psurf", "Pa")] {
        plan.slots.push(RepairSlot {
            index,
            source_name: name.into(),
            source_units: units.into(),
            also_add: vec![],
        });
    }
    // Adjacent one-step T and P gaps make a two-step Qair gap in staging.
    let diagnosis = diagnose_file(&src, &plan).unwrap();
    assert_eq!(diagnosis.variables[1].derived, 2);
    assert!(!diagnosis.needs_era5());
    let summary = repair_file(&src, &dst, &plan).unwrap();
    assert_eq!(summary.variables[1].derived, 2);
    let out = netcdf::open(&dst).unwrap();
    let expected =
        crate::units::humidity_to_specific("RH", "%", &[80., 80.], &[281., 282.], &[100000.; 2])
            .unwrap()
            .unwrap();
    assert_eq!(
        out.variable("Qair")
            .unwrap()
            .get_values::<f64, _>(..)
            .unwrap(),
        vec![0.003, expected[0], expected[1], 0.004]
    );
    assert_eq!(
        out.variable("Qair_gapfill_qc")
            .unwrap()
            .get_values::<u8, _>(..)
            .unwrap(),
        vec![0, QC_DERIVED, QC_DERIVED, 0]
    );
}

#[test]
fn rain_correction_requires_simultaneous_wet_samples_and_can_fall_back() {
    let mut qc = [0, 0, 0, 9];
    let donor = [0.001, 0., 0., 0.003];
    for wet in [0., 0.001] {
        let mut obs = [0., wet, 0., f64::NAN];
        let err = fill_from_donor(&mut obs, &donor, &[1; 4], &mut qc, 4, false, 3).unwrap_err();
        assert!(err.to_string().contains("simultaneous"), "{err}");
        assert!(obs[3].is_nan());
        assert_eq!(qc[3], QC_UNRESOLVED);
    }
    let mut obs = [0.002, 0., 0., f64::NAN];
    let fit = fill_from_donor(
        &mut obs,
        &[0.001, 0.001, 0., 0.003],
        &[1, 2, 2, 2],
        &mut qc,
        4,
        false,
        2,
    )
    .unwrap();
    assert_eq!(fit.fallback_months, BTreeSet::from([2]));
    assert_eq!(obs[3], 0.003);
}

#[test]
fn monthly_correction_records_fallback_only_where_used() {
    let mut data = [280., f64::NAN, 282., f64::NAN];
    let mut qc = [0, 9, 0, 9];
    let fit = fill_from_donor(
        &mut data,
        &[279., 280., 281., 282.],
        &[1, 1, 1, 2],
        &mut qc,
        1,
        false,
        2,
    )
    .unwrap();
    assert_eq!(fit.fallback_months, BTreeSet::from([2]));
    assert_eq!(data, [280., 281., 282., 283.]);
}

#[test]
fn prior_fills_are_preserved_and_excluded_from_station_overlap() {
    let dir = std::env::temp_dir().join("colm-gapfill-prior-fit");
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("source.nc");
    let dst = dir.join("out.nc");
    let donor = dir.join("donor.nc");
    write_source(&src, &[280., 333., -9999., 283., 310.]);
    let mut file = netcdf::append(&src).unwrap();
    file.add_variable::<u8>("Tair_gapfill_qc", &["time"])
        .unwrap()
        .put_values(
            &[
                QC_OBSERVED,
                QC_INTERPOLATED,
                QC_UNRESOLVED,
                QC_OBSERVED,
                QC_UPSTREAM,
            ],
            ..,
        )
        .unwrap();
    drop(file);
    write_era5_temperature(
        &donor,
        &[0., 1., 2., 3., 4.],
        -37.73,
        145.01,
        &[279., 280., 281., 282., 283.],
    );
    let mut plan = repair_plan(Some(donor), 0);
    assert_eq!(diagnose_file(&src, &plan).unwrap().variables[0].upstream, 1);
    plan.min_overlap = 3;
    assert!(repair_file(&src, &dst, &plan).is_err());
    plan.min_overlap = 2;
    let summary = repair_file(&src, &dst, &plan).unwrap();
    assert_eq!(summary.variables[0].interpolated, 0);
    assert_eq!(summary.variables[0].upstream, 1);
    assert_eq!(summary.variables[0].era5_corrected, 1);
    let file = netcdf::open(&dst).unwrap();
    let t = file.variable("Tair").unwrap();
    assert_eq!(
        numeric_variable_attribute(&t, "gapfill_correction_overlap"),
        Some(2.)
    );
    assert_eq!(
        t.get_values::<f64, _>(..).unwrap(),
        vec![280., 333., 282., 283., 310.]
    );
    let expected = [
        QC_OBSERVED,
        QC_INTERPOLATED,
        QC_ERA5_CORRECTED,
        QC_OBSERVED,
        QC_UPSTREAM,
    ];
    assert_eq!(
        file.variable("Tair_gapfill_qc")
            .unwrap()
            .get_values::<u8, _>(..)
            .unwrap(),
        expected
    );
    drop(file);
    let converted = dir.join("converted.nc");
    crate::convert::convert(
        &dst,
        &converted,
        &crate::convert::Plan {
            slots: vec![crate::convert::SlotPlan {
                index: 1,
                source_name: "Tair".into(),
                source_units: "K".into(),
                also_add: vec![],
            }],
            heights: None,
        },
    )
    .unwrap();
    let output = netcdf::open(&converted).unwrap();
    assert_eq!(
        output
            .variable("Tair_gapfill_qc")
            .unwrap()
            .get_values::<u8, _>(..)
            .unwrap(),
        expected
    );
}

#[test]
fn donor_interval_rates_conserve_water_and_energy_across_target_windows() {
    let times = [0, 3600, 7200, 10800];
    let rates = [0., 3., 0., 0.];
    let three_hour = sample_donor(&times, &rates, &[0, 10800], true).unwrap();
    assert!(three_hour[0].is_nan());
    assert_eq!(three_hour[1], 1.);
    assert_eq!(
        sample_donor(&times, &rates, &[1800, 5400, 9000], true).unwrap(),
        [1.5, 1.5, 0.]
    );
    assert_eq!(sample_donor(&times, &rates, &times, true).unwrap(), rates);
    assert_eq!(
        sample_donor(&times, &rates, &[0, 1800, 3600, 5400], true).unwrap(),
        [0., 3., 3., 0.]
    );
    assert!(sample_donor(&[0, 3600, 10800], &[0., 3., 0.], &[0, 10800], true).unwrap()[1].is_nan());
}

#[test]
fn donor_state_units_are_converted_or_rejected_before_sampling() {
    let dir = std::env::temp_dir().join("colm-gapfill-donor-units");
    std::fs::create_dir_all(&dir).unwrap();
    let donor = dir.join("era5.nc");
    write_era5_temperature(&donor, &[0., 1.], 10., 20., &[10., 12.]);
    let mut f = netcdf::append(&donor).unwrap();
    f.variable_mut("t2m")
        .unwrap()
        .put_attribute("units", "degC")
        .unwrap();
    for (name, units, values) in [
        ("d2m", "degC", [10., 10.]),
        ("sp", "hPa", [1000., 1000.]),
        ("u10", "bogus", [1., 2.]),
    ] {
        let mut var = f
            .add_variable::<f64>(name, &["valid_time", "latitude", "longitude"])
            .unwrap();
        var.put_attribute("units", units).unwrap();
        var.put_values(&values, ..).unwrap();
    }
    drop(f);
    let mut catalog = Era5Catalog::open(&donor, 10., 20.).unwrap();
    let origin = crate::civil::days_from_civil(2008, 1, 1) * 86400;
    let times = [origin, origin + 3600];
    assert_eq!(
        catalog.series(1, false, &times, 10., 20.).unwrap(),
        [283.15, 285.15]
    );
    assert_eq!(
        catalog.series(2, false, &times, 10., 20.).unwrap(),
        [specific_humidity(283.15, 100000.); 2]
    );
    assert!(catalog.series(5, false, &times, 10., 20.).is_err());
    let mut f = netcdf::append(&donor).unwrap();
    let mut q = f
        .add_variable::<f64>("q", &["valid_time", "latitude", "longitude"])
        .unwrap();
    q.put_attribute("units", "bad").unwrap();
    q.put_values(&[0.001, 0.002], ..).unwrap();
    drop(f);
    assert!(catalog.series(2, false, &times, 10., 20.).is_err());

    let mut f = netcdf::append(&donor).unwrap();
    let mut q = f.variable_mut("q").unwrap();
    q.put_attribute("units", "kg/kg").unwrap();
    q.put_values(&[0.001, f64::NAN], ..).unwrap();
    drop(f);
    assert_eq!(
        catalog.series(2, false, &times, 10., 20.).unwrap(),
        [0.001, specific_humidity(283.15, 100000.)]
    );
    // An incomplete fallback must not discard good direct measurements.
    write_era5_temperature(&donor, &[0., 1.], 10., 20., &[283.15; 2]);
    let mut f = netcdf::append(&donor).unwrap();
    let mut q = f
        .add_variable::<f64>("q", &["valid_time", "latitude", "longitude"])
        .unwrap();
    q.put_attribute("units", "kg/kg").unwrap();
    q.put_values(&[0.001, f64::NAN], ..).unwrap();
    drop(f);
    let partial = catalog.series(2, false, &times, 10., 20.).unwrap();
    assert_eq!(partial[0], 0.001);
    assert!(partial[1].is_nan());
}

#[test]
fn shortwave_repairs_respect_interval_midpoint_and_keep_observations() {
    let dir = std::env::temp_dir().join(format!("colm-shortwave-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("source.nc");
    let grid = dir.join("grid.nc");
    let dst = dir.join("out.nc");
    write_era5_temperature(&grid, &[5., 6., 7.], 0., 0., &[290.; 3]);
    {
        let mut f = netcdf::append(&grid).unwrap();
        let mut sw = f
            .add_variable::<f64>("ssrd", &["valid_time", "latitude", "longitude"])
            .unwrap();
        sw.put_attribute("units", "W/m2").unwrap();
        sw.put_values(&[10., 50., 100.], ..).unwrap();
    }
    for (label, hour) in [("start", 4.), ("end", 5.)] {
        write_source(&src, &[290.; 3]);
        {
            let mut f = netcdf::append(&src).unwrap();
            f.add_attribute("tabular_interval_label", label).unwrap();
            for name in ["latitude", "longitude"] {
                f.variable_mut(name).unwrap().put_value(0., ()).unwrap();
            }
            f.variable_mut("time")
                .unwrap()
                .put_values(
                    &[hour * 3600., (hour + 1.) * 3600., (hour + 2.) * 3600.],
                    ..,
                )
                .unwrap();
            let mut sw = f.add_variable::<f64>("SWdown", &["time"]).unwrap();
            sw.put_attribute("units", "W/m2").unwrap();
            sw.put_values(&[10., f64::NAN, 100.], ..).unwrap();
        }
        let mut plan = repair_plan(None, 1);
        plan.slots = vec![RepairSlot {
            index: 7,
            source_name: "SWdown".into(),
            source_units: "W/m2".into(),
            also_add: vec![],
        }];
        for adaptive in [false, true] {
            plan.adaptive = adaptive;
            assert!(!diagnose_file(&src, &plan).unwrap().needs_era5());
            repair_file(&src, &dst, &plan).unwrap();
            let f = netcdf::open(&dst).unwrap();
            assert_eq!(
                variable_values(&f, &dst, "SWdown", 3).unwrap(),
                [10., 0., 100.]
            );
            assert_eq!(
                variable_values(&f, &dst, "SWdown_gapfill_qc", 3).unwrap(),
                [0., 1., 0.]
            );
        }
        plan.era5 = Some(grid.clone());
        // A physically forced zero must not earn the linear model a validation win.
        plan.adaptive = true;
        repair_file(&src, &dst, &plan).unwrap();
        assert_eq!(
            variable_values(
                &netcdf::open(&dst).unwrap(),
                &dst,
                "SWdown_gapfill_method",
                3
            )
            .unwrap(),
            [0., 5., 0.]
        );
        plan.short_gap_max = 0;
        plan.adaptive = false;
        repair_file(&src, &dst, &plan).unwrap();
        assert_eq!(
            variable_values(&netcdf::open(&dst).unwrap(), &dst, "SWdown", 3).unwrap(),
            [10., 0., 100.]
        );
        let mut f = netcdf::append(&src).unwrap();
        f.variable_mut("SWdown")
            .unwrap()
            .put_values(&[f64::NAN; 3], ..)
            .unwrap();
        f.close().unwrap();
        repair_file_with_external(&src, &dst, &plan, &[7]).unwrap();
        let f = netcdf::open(&dst).unwrap();
        assert_eq!(
            variable_values(&f, &dst, "SWdown", 3).unwrap(),
            [0., 0., 100.]
        );
        assert_eq!(
            variable_values(&f, &dst, "SWdown_gapfill_qc", 3).unwrap(),
            [3.; 3]
        );
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn staged_qair_is_recomputed_when_finite_pressure_is_rejected() {
    let dir = std::env::temp_dir().join("colm-gapfill-stale-qair");
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("source.nc");
    let dst = dir.join("out.nc");
    write_source(&src, &[293.15; 3]);
    let mut file = netcdf::append(&src).unwrap();
    let pressure = [100000., 120000., 100000.];
    let humidity =
        crate::units::humidity_to_specific("RH", "%", &[50.; 3], &[293.15; 3], &pressure)
            .unwrap()
            .unwrap();
    for (name, units, values) in [
        ("RH", "%", &[50.; 3][..]),
        ("Psurf", "Pa", &pressure[..]),
        ("Qair", "kg/kg", &humidity[..]),
    ] {
        let mut v = file.add_variable::<f64>(name, &["time"]).unwrap();
        v.put_attribute("units", units).unwrap();
        if name == "Qair" {
            v.put_attribute("tabular_humidity_source", "RH").unwrap();
        }
        v.put_values(values, ..).unwrap();
    }
    file.add_variable::<i32>("Qair_gapfill_method", &["time"])
        .unwrap()
        .put_values(&[0i32, 6, 0], ..)
        .unwrap();
    drop(file);
    let mut plan = repair_plan(None, 1);
    for (index, name, units) in [(2, "Qair", "kg/kg"), (3, "Psurf", "Pa")] {
        plan.slots.push(RepairSlot {
            index,
            source_name: name.into(),
            source_units: units.into(),
            also_add: vec![],
        });
    }
    assert_eq!(diagnose_file(&src, &plan).unwrap().variables[1].derived, 1);
    assert_eq!(
        repair_file(&src, &dst, &plan).unwrap().variables[1].derived,
        1
    );
    let out = netcdf::open(&dst).unwrap();
    assert_eq!(
        out.variable("Qair")
            .unwrap()
            .get_values::<f64, _>(..)
            .unwrap(),
        [humidity[0]; 3]
    );
    assert_eq!(
        out.variable("Qair_gapfill_qc")
            .unwrap()
            .get_values::<u8, _>(..)
            .unwrap(),
        [0, QC_DERIVED, 0]
    );
    assert_eq!(
        out.variable("Qair_gapfill_method")
            .unwrap()
            .get_values::<i32, _>(..)
            .unwrap(),
        [0, 10, 0]
    );
    drop(out);
    // An invalid RH record was explicitly masked upstream. It cannot be
    // resurrected as either a measured value or a support-derived value.
    let mut input = netcdf::append(&src).unwrap();
    input
        .variable_mut("RH")
        .unwrap()
        .put_values(&[50., f64::NAN, 50.], ..)
        .unwrap();
    input
        .add_variable::<i16>("Qair_gapfill_qc", &["time"])
        .unwrap()
        .put_values(&[0i16, 9, 0], ..)
        .unwrap();
    drop(input);
    let result = repair_file(&src, &dst, &plan).unwrap();
    assert_eq!(result.variables[1].derived, 0);
    assert_eq!(result.variables[1].interpolated, 1);
    let out = netcdf::open(&dst).unwrap();
    assert_eq!(
        out.variable("Qair_gapfill_qc")
            .unwrap()
            .get_values::<i16, _>(..)
            .unwrap(),
        [0, 1, 0]
    );
}

#[test]
fn cf_z_is_utc_and_numeric_quarter_hour_offsets_round_trip() {
    let dir = std::env::temp_dir().join("colm-gapfill-zulu");
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("source.nc");
    write_source(&src, &[290., 291.]);
    let mut file = netcdf::append(&src).unwrap();
    file.add_attribute("time_shown_in", "local").unwrap();
    file.variable_mut("time")
        .unwrap()
        .put_attribute("units", "hours since 2008-01-01T00:00:00Z")
        .unwrap();
    drop(file);
    let mut plan = repair_plan(None, 1);
    assert_eq!(
        diagnose_file(&src, &plan).unwrap().timezone.offset_hours,
        0.
    );
    plan.manual_utc_offset = Some(5.25);
    assert_eq!(
        diagnose_file(&src, &plan).unwrap().timezone.offset_hours,
        5.25
    );
    assert_eq!(parse_utc_offset("UTC+5.25").unwrap(), 5.25);
    assert_eq!(parse_utc_offset("UTC+5.75").unwrap(), 5.75);
    assert_eq!(parse_utc_offset("UTC+0530").unwrap(), 5.5);
}

#[test]
fn legacy_era5_accumulations_require_aligned_hours_and_preserve_invalid_differences() {
    for times in [[0, 10800, 21600], [1800, 5400, 9000]] {
        let mut amounts = [0.024, 0.003, 0.006];
        assert!(apply_donor_transform(
            &times,
            &mut amounts,
            "m",
            DonorTransform::AccumulatedWater,
            false
        )
        .is_err());
    }
    let times = [3600, 7200, 10800, 14400];
    let mut water = [0.002, 0.001, 0.001, 0.003];
    apply_donor_transform(
        &times,
        &mut water,
        "m",
        DonorTransform::AccumulatedWater,
        false,
    )
    .unwrap();
    assert!(water[1].is_nan());
    assert_eq!(water[2], 0.);
    let mut energy = [3600., 3599., 7200., 7200. - f64::EPSILON * 7200.];
    apply_donor_transform(
        &times,
        &mut energy,
        "J/m2",
        DonorTransform::AccumulatedEnergy,
        false,
    )
    .unwrap();
    assert!(energy[1].is_nan());
    assert_eq!(energy[3], 0.);
    let mut hourly = [0.001, -0.001, 0., 0.002];
    apply_donor_transform(
        &times,
        &mut hourly,
        "m",
        DonorTransform::AccumulatedWater,
        true,
    )
    .unwrap();
    assert!(hourly[1].is_nan());
}

#[test]
fn declared_numeric_markers_include_vectors_and_byte_and_short_fills() {
    let dir = std::env::temp_dir().join("colm-gapfill-numeric-markers");
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("source.nc");
    let mut file = netcdf::create(&src).unwrap();
    file.add_dimension("time", 4).unwrap();
    macro_rules! series {
        ($kind:ty) => {{
            let mut var = file
                .add_variable::<$kind>(stringify!($kind), &["time"])
                .unwrap();
            var.set_fill_value(10 as $kind).unwrap();
            var.put_attribute("missing_value", vec![11 as $kind, 12 as $kind])
                .unwrap();
            var.put_values(&[10 as $kind, 11 as $kind, 12 as $kind, 13 as $kind], ..)
                .unwrap();
        }};
    }
    series!(i8);
    series!(u8);
    series!(i16);
    series!(u16);
    series!(i32);
    series!(u32);
    series!(i64);
    series!(u64);
    series!(f32);
    series!(f64);
    drop(file);
    let file = netcdf::open(&src).unwrap();
    for v in file.variables() {
        let mut values = v.get_values::<f64, _>(..).unwrap();
        normalize_declared_missing(&file, &v.name(), &mut values);
        assert!(
            values[..3].iter().all(|n| n.is_nan()),
            "{}: {values:?}",
            v.name()
        );
        assert_eq!(values[3], 13.);
    }
}

#[test]
fn start_and_end_labels_sample_the_same_rain_interval() {
    let dir = std::env::temp_dir().join(format!("colm-gap-rain-label-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let donor = dir.join("rain.nc");
    write_era5_precip(&donor, false);
    let mut plan = repair_plan(Some(donor), 1);
    plan.slots = vec![rain_slot()];
    let src = dir.join("source.nc");
    let dst = dir.join("repaired.nc");
    for (label, timestamps) in [("start", [0., 1800.]), ("end", [1800., 3600.])] {
        {
            let mut f = netcdf::create(&src).unwrap();
            f.add_dimension("time", 2).unwrap();
            f.add_attribute("time_shown_in", "UTC").unwrap();
            f.add_attribute("tabular_interval_label", label).unwrap();
            let mut t = f.add_variable::<f64>("time", &["time"]).unwrap();
            t.put_attribute("units", "seconds since 2008-01-01 00:00:00")
                .unwrap();
            t.put_values(&timestamps, ..).unwrap();
            let mut p = f.add_variable::<f64>("Precip", &["time"]).unwrap();
            p.put_attribute("units", "kg/m2/s").unwrap();
            p.put_values(&[f64::NAN; 2], ..).unwrap();
        }
        plan.latitude = Some(10.);
        plan.longitude = Some(20.);
        let report = repair_file_with_external(&src, &dst, &plan, &[4]).unwrap();
        assert_eq!(report.variables[0].filled_precip_mm, Some(2.));
        let file = netcdf::open(&dst).unwrap();
        let p = file
            .variable("Precip")
            .unwrap()
            .get_values::<f64, _>(..)
            .unwrap();
        assert_eq!(p, [2. / 3600.; 2], "{label}");
        assert_eq!(
            file.variable("time")
                .unwrap()
                .get_values::<f64, _>(..)
                .unwrap(),
            timestamps
        );
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn basic_repair_replaces_stale_trace_only_at_new_fills() {
    let dir = std::env::temp_dir().join(format!("colm-basic-trace-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("src.nc");
    let dst = dir.join("dst.nc");
    write_source(&src, &[280., 281., 500., 283.]);
    let mut f = netcdf::append(&src).unwrap();
    f.add_variable::<u8>("Tair_gapfill_qc", &["time"])
        .unwrap()
        .put_values(&[QC_ERA5_CORRECTED, 0, QC_ERA5_CORRECTED, 0], ..)
        .unwrap();
    for (field, value) in [("method", 6i32), ("samples", 120), ("confidence", 3)] {
        f.add_variable::<i32>(&format!("Tair_gapfill_{field}"), &["time"])
            .unwrap()
            .put_values(&[value, 0, value, 0], ..)
            .unwrap();
    }
    drop(f);
    repair_file(&src, &dst, &repair_plan(None, 1)).unwrap();
    let out = netcdf::open(&dst).unwrap();
    for (field, expected) in [
        ("qc", [2, 0, 1, 0]),
        ("method", [6, 0, 1, 0]),
        ("samples", [120, 0, 0, 0]),
        ("confidence", [3, 0, 0, 0]),
    ] {
        let v = out.variable(&format!("Tair_gapfill_{field}")).unwrap();
        assert_eq!(v.get_values::<i32, _>(..).unwrap(), expected, "{field}");
    }
    drop(out);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn adaptive_mdv_preserves_history_and_uses_only_measured_days() {
    let dir = std::env::temp_dir().join(format!("colm-mdv-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("src.nc");
    let dst = dir.join("dst.nc");
    let mut y = (0..24 * 21)
        .map(|i| 280. + (i % 24) as f64)
        .collect::<Vec<_>>();
    let i = 24 * 10 + 5;
    y[i..i + 5].fill(-9999.);
    y[i - 24] = 330.;
    write_source(&src, &y);
    let mut file = netcdf::append(&src).unwrap();
    let mut flags = vec![0u8; y.len()];
    flags[i - 24] = QC_INTERPOLATED;
    file.add_variable::<u8>("Tair_gapfill_qc", &["time"])
        .unwrap()
        .put_values(&flags, ..)
        .unwrap();
    let mut previous = vec![0i32; y.len()];
    previous[i - 24] = 1;
    file.add_variable::<i32>("Tair_gapfill_method", &["time"])
        .unwrap()
        .put_values(&previous, ..)
        .unwrap();
    drop(file);
    let mut plan = repair_plan(None, 3);
    plan.adaptive = true;
    let probe = diagnose_file(&src, &plan).unwrap();
    assert!(!probe.needs_era5());
    assert_eq!(probe.variables[0].short_missing, 5);
    assert_eq!(probe.variables[0].first_gap, Some(i));
    let summary = repair_file(&src, &dst, &plan).unwrap();
    assert_eq!(summary.variables[0].first_gap, Some(i));
    let row = summary.variables[0]
        .methods
        .iter()
        .find(|m| m.method == "mdv")
        .unwrap();
    assert_eq!((row.gap_steps, row.filled, row.rmse), (5, 5, Some(0.)));
    assert!(row.validation >= 10);
    let file = netcdf::open(&dst).unwrap();
    let read = |name: &str| {
        file.variable(name)
            .unwrap()
            .get_values::<i32, _>(..)
            .unwrap()
    };
    assert_eq!(read("Tair_gapfill_method")[i - 24], 1);
    assert_eq!(read("Tair_gapfill_method")[i], 3);
    assert_eq!(read("Tair_gapfill_samples")[i], 13);
    let filled = file
        .variable("Tair")
        .unwrap()
        .get_values::<f64, _>(..)
        .unwrap();
    assert_eq!(filled[i - 24], 330.);
    assert_eq!(&filled[i..i + 5], &[285., 286., 287., 288., 289.]);
    drop(file);
    let repeat = diagnose_file(&dst, &plan).unwrap();
    assert_eq!(repeat.missing(), 0);
    assert_eq!(repeat.variables[0].first_gap, None);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn adaptive_regression_beats_bias_and_rejects_wrong_grid() {
    let dir = std::env::temp_dir().join(format!("colm-reg-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("src.nc");
    let dst = dir.join("dst.nc");
    let era = dir.join("donor.nc");
    let time = (0..480).map(|i| i as f64).collect::<Vec<_>>();
    let donor = (0..480)
        .map(|i| 270. + ((i * 17) % 19) as f64)
        .collect::<Vec<_>>();
    let mut y = donor.iter().map(|v| 2. * v - 260.).collect::<Vec<_>>();
    y[240..246].fill(-9999.);
    write_source(&src, &y);
    write_era5_temperature(&era, &time, -37.73, 145.01, &donor);
    let mut plan = repair_plan(Some(era.clone()), 3);
    plan.adaptive = true;
    plan.min_overlap = 48;
    let summary = repair_file(&src, &dst, &plan).unwrap();
    let rows = &summary.variables[0].methods;
    let row = rows
        .iter()
        .find(|m| m.method == "era5_land_regression")
        .unwrap();
    assert_eq!(row.filled, 6);
    assert!(row.rmse.unwrap() < 1e-9);
    assert!(row.validation >= 36);
    assert!(rows.iter().any(|m| m.method == "era5_land_bias"
        && m.validation == row.validation
        && m.rmse.unwrap() > 1.));
    let out = netcdf::open(&dst).unwrap();
    for (field, expected) in [("method", 6), ("samples", 474), ("confidence", 3)] {
        assert_eq!(
            out.variable(&format!("Tair_gapfill_{field}"))
                .unwrap()
                .get_value::<i32, _>(240)
                .unwrap(),
            expected
        );
    }
    drop(out);
    write_era5_temperature(&era, &time, 19., 10., &donor);
    assert!(repair_file(&src, &dir.join("wrong.nc"), &plan).is_err());
    std::fs::remove_dir_all(dir).unwrap();
}

fn rain_grid(path: &Path, hours: &[f64], metres: &[f64]) {
    write_era5_temperature(path, hours, -37.73, 145.01, &vec![280.; hours.len()]);
    let mut f = netcdf::append(path).unwrap();
    f.add_attribute("dataset", "reanalysis-era5-land-timeseries")
        .unwrap();
    let mut tp = f
        .add_variable::<f64>("tp", &["valid_time", "latitude", "longitude"])
        .unwrap();
    tp.put_attribute("units", "m").unwrap();
    tp.put_values(metres, ..).unwrap();
}

fn add_rain(path: &Path, mm: &[f64]) {
    let mut f = netcdf::append(path).unwrap();
    let mut p = f.add_variable::<f64>("Precip", &["time"]).unwrap();
    p.put_attribute("units", "kg/m2/s").unwrap();
    p.put_values(&mm.iter().map(|v| v / 3600.).collect::<Vec<_>>(), ..)
        .unwrap();
}

fn rain_slot() -> RepairSlot {
    RepairSlot {
        index: 4,
        source_name: "Precip".into(),
        source_units: "kg/m2/s".into(),
        also_add: vec![],
    }
}

#[test]
fn rain_gap_uses_one_complete_ranked_method_when_gauge_drops_out() {
    let dir = std::env::temp_dir().join(format!("colm-rain-window-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("src.nc");
    let gauge = dir.join("gauge.nc");
    let grid = dir.join("grid.nc");
    let dst = dir.join("out.nc");
    let hours = (0..480).map(f64::from).collect::<Vec<_>>();
    // Both series sum to 1 mm in the gap but place the rain in different hours.
    let mut tp = std::array::from_fn::<_, 480, _>(|i| if i % 2 == 0 { 0.0005 } else { 0.0015 });
    tp[240..242].copy_from_slice(&[0., 0.001]);
    rain_grid(&grid, &hours, &tp);
    write_source(&src, &[280.; 480]);
    let mut measured = [1.; 480];
    measured[240..242].fill(f64::NAN);
    add_rain(&src, &measured);
    let mut plan = repair_plan(Some(grid), 3);
    plan.adaptive = true;
    plan.slots = vec![rain_slot()];
    plan.rain_reference = Some(gauge.clone());
    for (last, expected_nearby) in [(0., 2), (f64::NAN, 0)] {
        write_source(&gauge, &[280.; 480]);
        let mut nearby = [1.; 480];
        nearby[241] = last;
        add_rain(&gauge, &nearby);
        let result = repair_file(&src, &dst, &plan).unwrap();
        let rain = &result.variables[0];
        assert!(
            (rain.filled_precip_mm.unwrap() - 1.).abs() < 1e-8,
            "{rain:?}"
        );
        assert_eq!(rain.nearby, expected_nearby);
        let f = netcdf::open(&dst).unwrap();
        let codes = f
            .variable("Precip_gapfill_method")
            .unwrap()
            .get_values::<i32, _>(240..242)
            .unwrap();
        assert_eq!(codes[0], codes[1]);
        assert_eq!(codes[0] == 8, expected_nearby > 0);
        assert_eq!(
            f.attribute("colm_gapfill_rain_reference").is_some(),
            expected_nearby > 0
        );
    }
    // Both methods rank well historically but neither covers both hours now.
    tp[240] = f64::NAN;
    rain_grid(plan.era5.as_deref().unwrap(), &hours, &tp);
    let saved = std::fs::read(&dst).unwrap();
    let error = repair_file(&src, &dst, &plan).unwrap_err().to_string();
    assert!(
        error.contains("mixed rain") && error.contains("241–242"),
        "{error}"
    );
    assert_eq!(std::fs::read(&dst).unwrap(), saved);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn rain_fallback_keeps_wet_steps_on_one_reference_per_gap() {
    let dir = std::env::temp_dir().join(format!("colm-rain-partial-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("source.nc");
    let gauge = dir.join("nearby.nc");
    let grid = dir.join("grid.nc");
    let dst = dir.join("repaired.nc");
    let mut plan = repair_plan(Some(grid.clone()), 3);
    plan.adaptive = true;
    plan.slots = vec![rain_slot()];
    plan.rain_reference = Some(gauge.clone());
    let x = f64::NAN;
    let hours = (0..8).map(f64::from).collect::<Vec<_>>();
    write_source(&src, &[280.; 8]);
    add_rain(&src, &[1., 1., x, x, x, 1., x, 1.]);
    let run = |g: [f64; 3], e: [f64; 3]| {
        write_source(&gauge, &[280.; 8]);
        add_rain(&gauge, &[1., 1., g[0], g[1], g[2], 1., 1., 1.]);
        let mm = [1., 1., e[0], e[1], e[2], 1., x, 1.];
        rain_grid(&grid, &hours, &mm.map(|v| v / 1000.));
        repair_file(&src, &dst, &plan)
    };
    // Only four training steps. The second gap can always use the gauge.
    for (g, e, expected) in [
        ([1., x, x], [1., 1., 1.], [5, 5, 5]),
        ([1., 0., x], [1., x, 1.], [5, 8, 5]),
        ([x, 1., 0.], [0., x, x], [5, 8, 8]),
        ([0., x, 0.], [x, 0., x], [8, 5, 8]),
    ] {
        let report = run(g, e).unwrap();
        assert_eq!(report.unresolved(), 0);
        let f = netcdf::open(&dst).unwrap();
        let method = f
            .variable("Precip_gapfill_method")
            .unwrap()
            .get_values::<i32, _>(..)
            .unwrap();
        assert_eq!(method[2..5], expected);
        assert_eq!(method[6], 8);
    }
    let saved = std::fs::read(&dst).unwrap();
    for (g, e) in [([0.01, x, x], [x, 0.01, 0.]), ([x, 0., 1.], [1., x, x])] {
        let error = run(g, e).unwrap_err().to_string();
        assert!(
            error.contains("3") && error.contains("5") && error.contains("mixed rain"),
            "{error}"
        );
        assert_eq!(std::fs::read(&dst).unwrap(), saved);
    }
    let error = run([1., x, x], [0., 1., 1.]).unwrap_err().to_string();
    assert!(error.contains("disagree"), "{error}");
    assert_eq!(std::fs::read(&dst).unwrap(), saved);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn repair_cannot_replace_the_grid_or_an_alias() {
    let dir = std::env::temp_dir().join(format!("colm-protect-grid-{}", std::process::id()));
    let cache = dir.join("cache");
    std::fs::create_dir_all(&cache).unwrap();
    let source = dir.join("station.nc");
    let grid = cache.join("point.nc");
    let alias = dir.join("alias.nc");
    write_source(&source, &[280.; 4]);
    add_rain(&source, &[1., f64::NAN, 1., 1.]);
    rain_grid(&grid, &[0., 1., 2., 3.], &[0.001; 4]);
    std::fs::hard_link(&grid, &alias).unwrap();
    let saved = std::fs::read(&grid).unwrap();
    for input in [&grid, &cache] {
        let mut plan = repair_plan(Some(input.clone()), 1);
        plan.slots = vec![rain_slot()];
        for dst in [&alias, &grid] {
            let error = repair_file(&source, dst, &plan).unwrap_err().to_string();
            assert!(
                error.contains("ERA5-Land") && error.contains("cannot overwrite"),
                "{error}"
            );
            assert_eq!(std::fs::read(dst).unwrap(), saved);
        }
    }
    // A cache member with only temperature is unrelated to a rain-only repair.
    let other = cache.join("t2m.nc");
    write_era5_temperature(&other, &[0., 1., 2., 3.], -37.73, 145.01, &[280.; 4]);
    let mut plan = repair_plan(Some(cache), 1);
    plan.slots = vec![rain_slot()];
    let report = repair_file(&source, &dir.join("repaired.nc"), &plan).unwrap();
    assert_eq!(report.era5_inputs, [grid.canonicalize().unwrap()]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn rain_interval_month_is_independent_of_label_without_shifting_temperature() {
    let dir = std::env::temp_dir().join(format!("colm-rain-month-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("src.nc");
    let dst = dir.join("out.nc");
    let grid = dir.join("grid.nc");
    // 2008-06-01 00:00 UTC+8. Missing rain belongs to May for both labels.
    let midnight = 152. * 24. - 8.;
    let hours = (0..7)
        .map(|i| midnight - 3. + f64::from(i))
        .collect::<Vec<_>>();
    rain_grid(&grid, &hours, &[0.001; 7]);
    let mut plan = repair_plan(Some(grid), 0);
    plan.slots.push(rain_slot());
    for (label, offset, temperature) in [("start", 0, 281.), ("end", 1, 283.)] {
        write_source(&src, &[281., 281., f64::NAN, 283., 283., 283.]);
        add_rain(&src, &[1., 1., f64::NAN, 3., 3., 3.]);
        {
            let mut f = netcdf::append(&src).unwrap();
            f.add_attribute("tabular_interval_label", label).unwrap();
            let zone = if label == "start" {
                netcdf::AttributeValue::Double(8.)
            } else {
                netcdf::AttributeValue::Longlong(8)
            };
            f.add_attribute("tabular_source_utc_offset_hours", zone)
                .unwrap();
            let times = hours[offset..offset + 6]
                .iter()
                .map(|h| h * 3600.)
                .collect::<Vec<_>>();
            f.variable_mut("time")
                .unwrap()
                .put_values(&times, ..)
                .unwrap();
        }
        for adaptive in [true, false] {
            plan.adaptive = adaptive;
            repair_file(&src, &dst, &plan).unwrap();
            let f = netcdf::open(&dst).unwrap();
            let at_gap = |name| f.variable(name).unwrap().get_value::<f64, _>(2).unwrap();
            assert!(
                (at_gap("Precip") * 3600. - 1.).abs() < 1e-8,
                "{label} {adaptive}: {}",
                at_gap("Precip") * 3600.
            );
            assert_eq!(at_gap("Tair"), temperature);
        }
    }
    let mut f = netcdf::append(&src).unwrap();
    f.add_attribute("tabular_source_utc_offset_hours", vec![8_i64, 9])
        .unwrap();
    f.close().unwrap();
    let error = diagnose_file(&src, &plan).unwrap_err();
    assert!(error.to_string().contains("invalid source UTC offset"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn adaptive_rain_can_select_validated_raw_grid_with_separate_provenance() {
    let dir = std::env::temp_dir().join(format!("colm-rain-raw-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("src.nc");
    let dst = dir.join("dst.nc");
    let donor = dir.join("donor.nc");
    let hours = (0..480).map(f64::from).collect::<Vec<_>>();
    rain_grid(&donor, &hours, &[0.001; 480]);
    write_source(&src, &[280.; 480]);
    let mut rain = [1.; 480];
    rain[1] = 36.; // First January interval, outside the holdouts, skews the fitted ratio.
    rain[240..246].fill(f64::NAN);
    add_rain(&src, &rain);
    let mut plan = repair_plan(Some(donor), 3);
    plan.adaptive = true;
    plan.min_overlap = 48;
    plan.slots = vec![rain_slot()];
    let report = repair_file(&src, &dst, &plan).unwrap();
    let rain = &report.variables[0];
    assert_eq!((rain.external, rain.era5_corrected), (6, 0));
    assert!(!report.needs_era5());
    assert!((rain.filled_precip_mm.unwrap() - 6.).abs() < 1e-10);
    let raw = rain
        .methods
        .iter()
        .find(|m| m.method == "era5_land_raw")
        .unwrap();
    assert_eq!(raw.filled, 6);
    let out = netcdf::open(&dst).unwrap();
    for (field, expected) in [
        ("method", 13),
        ("samples", raw.validation as i32),
        ("confidence", 1),
    ] {
        let var = out.variable(&format!("Precip_gapfill_{field}")).unwrap();
        assert_eq!(var.get_value::<i32, _>(240).unwrap(), expected);
    }
    assert_eq!(
        out.variable("Precip_gapfill_qc")
            .unwrap()
            .get_value::<u8, _>(240)
            .unwrap(),
        QC_EXTERNAL
    );
    assert_eq!(
        out.variable("Precip")
            .unwrap()
            .get_value::<f64, _>(1)
            .unwrap(),
        0.01
    );
    drop(out);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn rain_short_gap_checks_available_era5_and_rejects_unranked_gauge_conflicts() {
    let dir = std::env::temp_dir().join(format!("colm-rain-check-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("src.nc");
    let gauge = dir.join("gauge.nc");
    let donor = dir.join("donor.nc");
    let dst = dir.join("out.nc");
    write_era5_precip(&donor, false);
    for (path, middle) in [(&src, f64::NAN), (&gauge, 0.)] {
        write_source(path, &[280.; 4]);
        let mut f = netcdf::append(path).unwrap();
        f.variable_mut("latitude")
            .unwrap()
            .put_value(10., ())
            .unwrap();
        f.variable_mut("longitude")
            .unwrap()
            .put_value(20., ())
            .unwrap();
        f.variable_mut("time")
            .unwrap()
            .put_values(&[-1800., 0., 1800., 3600.], ..)
            .unwrap();
        let mut v = f.add_variable::<f64>("Precip", &["time"]).unwrap();
        v.put_attribute("units", "kg/m2/s").unwrap();
        v.put_values(&[0.001, 0., middle, 0.], ..).unwrap();
    }
    let mut plan = repair_plan(Some(donor), 1);
    plan.latitude = Some(10.);
    plan.longitude = Some(20.);
    plan.slots = vec![rain_slot()];
    let report = repair_file(&src, &dst, &plan).unwrap();
    assert_eq!(report.variables[0].era5_corrected, 1);
    assert!((report.variables[0].filled_precip_mm.unwrap() - 0.9).abs() < 1e-10);
    let repeat = repair_file(&dst, &dir.join("repeat.nc"), &plan).unwrap();
    assert_eq!(repeat.variables[0].filled_precip_mm, None);
    std::fs::remove_file(&dst).unwrap();
    plan.rain_reference = Some(gauge);
    plan.adaptive = true;
    let error = repair_file(&src, &dst, &plan).unwrap_err();
    assert!(error.to_string().contains("disagree"), "{error}");
    assert!(!dst.exists());
    plan.adaptive = false;
    plan.rain_reference = None;
    plan.era5 = None;
    let dry = repair_file(&src, &dst, &plan).unwrap();
    assert_eq!(dry.variables[0].filled_precip_mm, Some(0.));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn adaptive_nearby_rain_requires_wet_overlap_and_protects_reference() {
    let dir = std::env::temp_dir().join(format!("colm-gauge-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("src.nc");
    let dst = dir.join("dst.nc");
    let gauge = dir.join("reference.nc");
    let make = |path: &std::path::Path, values: &[f64]| {
        write_source(path, &[280.; 5]);
        let mut f = netcdf::append(path).unwrap();
        let mut v = f.add_variable::<f64>("Precip", &["time"]).unwrap();
        v.put_attribute("units", "kg/m2/s").unwrap();
        v.put_values(values, ..).unwrap();
    };
    make(&gauge, &[0., 0.001, 0.003, 0.001, 0.]);
    make(&src, &[0., 0., f64::NAN, 0., 0.]);
    let mut plan = repair_plan(None, 3);
    plan.adaptive = true;
    plan.rain_reference = Some(gauge.clone());
    plan.slots = vec![rain_slot()];
    assert!(diagnose_file(&src, &plan).unwrap().needs_era5());
    assert!(repair_file(&src, &dst, &plan).is_err());
    assert!(!dst.exists());
    make(&src, &[0.001, 0., f64::NAN, 0., 0.]);
    assert!(diagnose_file(&src, &plan).unwrap().needs_era5());
    let err = repair_file(&src, &dst, &plan).unwrap_err();
    assert!(err.to_string().contains("simultaneous rain"), "{err}");
    make(&src, &[0., 0.002, f64::NAN, 0.002, 0.]);
    assert!(repair_file(&src, &gauge, &plan).is_err());
    assert!(!diagnose_file(&src, &plan).unwrap().needs_era5());
    let summary = repair_file(&src, &dst, &plan).unwrap();
    assert_eq!(summary.variables[0].nearby, 1);
    assert_eq!(summary.variables[0].filled_precip_mm, Some(21.6));
    let output = netcdf::open(&dst).unwrap();
    assert_eq!(
        output
            .variable("Precip_gapfill_qc")
            .unwrap()
            .get_value::<u8, _>(2)
            .unwrap(),
        QC_NEARBY
    );
    assert_eq!(
        output
            .variable("Precip")
            .unwrap()
            .get_value::<f64, _>(2)
            .unwrap(),
        0.006
    );
    drop(output);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn nearby_rain_rechecks_intervals_and_retains_used_gauges() {
    let dir = std::env::temp_dir().join(format!("colm-gauge-time-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("station.nc");
    let gauge = dir.join("A.nc");
    let second = dir.join("B.nc");
    let dst = dir.join("first.nc");
    let repeat = dir.join("second.nc");
    let make = |path: &Path, label: &str, offset: f64, rain: [f64; 8]| {
        write_source(path, &[280.; 8]);
        let mut file = netcdf::append(path).unwrap();
        file.add_attribute("tabular_interval_label", label).unwrap();
        let times: [f64; 8] = std::array::from_fn(|i| i as f64 * 3600. + offset);
        file.variable_mut("time")
            .unwrap()
            .put_values(&times, ..)
            .unwrap();
        let mut v = file.add_variable::<f64>("Precip", &["time"]).unwrap();
        v.put_attribute("units", "kg/m2/s").unwrap();
        v.put_values(&rain, ..).unwrap();
    };
    let mut plan = repair_plan(None, 3);
    plan.adaptive = true;
    plan.rain_reference = Some(gauge.clone());
    plan.slots = vec![rain_slot()];
    let input = [0.001, 0., f64::NAN, 0., 0., 0., 0., 0.001];
    let reference = [0.001, 0., 0.002, 0., 0., 0., 0., 0.001];
    for (station, donor, shift, expected) in [
        ("middle", "end", 3600., "interval label"),
        ("start", "middle", 3600., "interval label"),
        ("start", "end", 4500., "align"),
        ("start", "end", 86400., "overlap"),
    ] {
        make(&src, station, 0., input);
        make(&gauge, donor, shift, reference);
        for result in [diagnose_file(&src, &plan), repair_file(&src, &dst, &plan)] {
            let err = result.unwrap_err();
            assert!(err.to_string().contains(expected), "{err}");
        }
        assert!(!dst.exists());
    }
    make(&src, " START ", 0., input);
    make(&gauge, "End", 3600., reference);
    let summary = repair_file(&src, &dst, &plan).unwrap();
    assert_eq!(summary.variables[0].nearby, 1);
    let mut f = netcdf::append(&dst).unwrap();
    assert_eq!(
        f.variable("Precip")
            .unwrap()
            .get_value::<f64, _>(2)
            .unwrap(),
        0.002
    );
    f.variable_mut("Precip")
        .unwrap()
        .put_value(f64::NAN, 5)
        .unwrap();
    drop(f);
    plan.rain_reference = Some(second.clone());
    for (rain, used) in [(f64::NAN, 0), (0.003, 1)] {
        let mut b = reference;
        b[5] = rain;
        make(&second, "start", 0., b);
        let summary = repair_file(&dst, &repeat, &plan).unwrap();
        assert_eq!(summary.variables[0].nearby, used);
        let out = netcdf::open(&repeat).unwrap();
        let names = string_attribute(&out, "colm_gapfill_rain_reference").unwrap();
        assert_eq!(names.lines().next(), Some(gauge.to_str().unwrap()));
        assert_eq!(names.lines().count(), 1 + used);
        assert_eq!(
            names.lines().any(|s| s == second.to_str().unwrap()),
            used == 1
        );
        assert_eq!(
            out.variable("Precip_gapfill_qc")
                .unwrap()
                .get_value::<u8, _>(2)
                .unwrap(),
            QC_NEARBY
        );
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn direct_qair_checks_saturation_only_for_repairs() {
    let dir = std::env::temp_dir().join(format!("colm-cold-qair-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("source.nc");
    let dst = dir.join("dst.nc");
    let mut plan = repair_plan(None, 1);
    for (index, name, units) in [(2, "Qair", "kg/kg"), (3, "Psurf", "Pa")] {
        plan.slots.push(RepairSlot {
            index,
            source_name: name.into(),
            source_units: units.into(),
            also_add: vec![],
        });
    }
    // At -10 C, 0.00170 passes a liquid-water check but CoLM limits it over ice.
    for (t, ends, middle, fallback, needs_donor) in [
        (273.15, 0.01, f64::NAN, false, true),
        (273.15, 0.01, 0.01, false, false),
        (263.15, 0.00170, f64::NAN, false, true),
        (263.15, 0.00170, 0.00170, false, false),
        (263.15, 0.00150, f64::NAN, true, false),
    ] {
        write_source(&src, &[293.15, t, 293.15]);
        let mut f = netcdf::append(&src).unwrap();
        for (name, unit, values) in [
            ("Psurf", "Pa", [100000.; 3]),
            ("Qair", "kg/kg", [ends, middle, ends]),
        ] {
            let mut v = f.add_variable::<f64>(name, &["time"]).unwrap();
            v.put_attribute("units", unit).unwrap();
            v.put_values(&values, ..).unwrap();
        }
        if fallback {
            f.variable_mut("Qair")
                .unwrap()
                .put_attribute("gapfill_humidity_fallback", "aux_RH")
                .unwrap();
            let mut rh = f.add_variable::<f64>("aux_RH", &["time"]).unwrap();
            rh.put_attribute("units", "%").unwrap();
            rh.put_values(&[95.; 3], ..).unwrap();
        }
        drop(f);
        for adaptive in [false, true] {
            plan.adaptive = adaptive;
            let probe = diagnose_file(&src, &plan).unwrap();
            assert_eq!(probe.needs_era5(), needs_donor);
            assert_eq!(probe.humidity_limit.is_some(), middle.is_finite());
            let result = repair_file(&src, &dst, &plan);
            if needs_donor {
                assert!(result.is_err() && !dst.exists());
                if adaptive {
                    let message = result.unwrap_err().to_string();
                    assert!(
                        message.contains("第 2 步") && message.contains("g/kg"),
                        "{message}"
                    );
                }
            } else {
                assert_eq!(result.unwrap().humidity_limit, probe.humidity_limit);
                let f = netcdf::open(&dst).unwrap();
                assert_eq!(variable_values(&f, &dst, "Qair", 3).unwrap(), vec![ends; 3]);
                let flags = variable_values(&f, &dst, "Qair_gapfill_qc", 3).unwrap();
                assert_eq!(flags[1], if fallback { 1. } else { 0. });
                drop(f);
                std::fs::remove_file(&dst).unwrap();
            }
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn repaired_temperature_can_lower_the_point_limit_for_intact_qair() {
    let dir = std::env::temp_dir().join(format!("colm-qair-limit-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("source.nc");
    let dst = dir.join("repaired.nc");
    let mut plan = repair_plan(None, 1);
    plan.manual_utc_offset = Some(8.);
    write_source(&src, &[294.42, -9999., 293.40, 292.]);
    let q = [0.015, 0.01586, 0.015, 0.016];
    let mut f = netcdf::append(&src).unwrap();
    for (index, name, unit, values) in [(2, "Qair", "kg/kg", q), (3, "Psurf", "Pa", [97456.; 4])] {
        let mut v = f.add_variable::<f64>(name, &["time"]).unwrap();
        v.put_attribute("units", unit).unwrap();
        v.put_values(&values, ..).unwrap();
        plan.slots.push(RepairSlot {
            index,
            source_name: name.into(),
            source_units: unit.into(),
            also_add: vec![],
        });
    }
    drop(f);
    let probe = diagnose_file(&src, &plan).unwrap();
    let repaired = repair_file(&src, &dst, &plan).unwrap();
    assert_eq!(probe.humidity_limit, repaired.humidity_limit);
    assert_eq!((repaired.missing(), repaired.unresolved()), (1, 0));
    let limit = repaired.humidity_limit.unwrap();
    assert_eq!((limit.count, limit.first_step), (2, 1));
    assert_eq!(
        limit.first_utc,
        crate::days_from_civil(2008, 1, 1) * 86400 - 7 * 3600
    );
    assert_eq!(limit.qair, q[1]);
    assert!((limit.saturation - 0.0157848).abs() < 1e-7);
    let f = netcdf::open(&dst).unwrap();
    assert_eq!(variable_values(&f, &dst, "Qair", 4).unwrap(), q);
    assert_eq!(
        variable_values(&f, &dst, "Qair_gapfill_qc", 4).unwrap(),
        [0.; 4]
    );
    drop(f);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn adaptive_humidity_excludes_repaired_support_and_supersaturation() {
    let dir = std::env::temp_dir().join(format!("colm-saturation-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("source.nc");
    let mut plan = repair_plan(None, 1);
    plan.adaptive = true;
    for (index, name, units) in [(2, "RH", "%"), (3, "Psurf", "Pa")] {
        plan.slots.push(RepairSlot {
            index,
            source_name: name.into(),
            source_units: units.into(),
            also_add: vec![],
        });
    }
    for (middle, flag, needs_donor) in [
        (273., 0u8, true),
        (300., QC_UPSTREAM, true),
        (300., 0, false),
    ] {
        write_source(&src, &[300., middle, 300.]);
        let mut f = netcdf::append(&src).unwrap();
        f.add_variable::<u8>("Tair_gapfill_qc", &["time"])
            .unwrap()
            .put_values(&[flag, 0, 0], ..)
            .unwrap();
        for (name, unit, values) in [
            ("Psurf", "Pa", [100000.; 3]),
            ("RH", "%", [50., f64::NAN, 50.]),
        ] {
            let mut v = f.add_variable::<f64>(name, &["time"]).unwrap();
            v.put_attribute("units", unit).unwrap();
            v.put_values(&values, ..).unwrap();
        }
        drop(f);
        assert_eq!(
            diagnose_file(&src, &plan).unwrap().needs_era5(),
            needs_donor
        );
        assert_eq!(
            repair_file(&src, &dir.join("dst.nc"), &plan).is_err(),
            needs_donor
        );
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn adaptive_temperature_and_qair_preserve_the_diurnal_cycle_and_current_weather() {
    let dir = std::env::temp_dir().join(format!("colm-anomaly-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("src.nc");
    let dst = dir.join("dst.nc");
    let mut y = (0..24 * 42)
        .map(|i| {
            280. + ((i / 24) * 7 % 11) as f64
                + 6. * ((i % 24) as f64 * std::f64::consts::PI / 12.).sin()
        })
        .collect::<Vec<_>>();
    let i = 24 * 21 + 10;
    let truth = y[i..i + 6].to_vec();
    let mut q: Vec<_> = y.iter().map(|t| (t - 254.) * 0.0001).collect();
    let q_truth = q[i..i + 6].to_vec();
    q[i..i + 6].fill(f64::NAN);
    y[i..i + 6].fill(-9999.);
    write_source(&src, &y);
    let mut plan = repair_plan(None, 3);
    plan.adaptive = true;
    let mut source = netcdf::append(&src).unwrap();
    for (index, name, units, values) in [
        (2, "Qair", "kg/kg", q),
        (3, "Psurf", "Pa", vec![100000.; y.len()]),
    ] {
        let mut v = source.add_variable::<f64>(name, &["time"]).unwrap();
        v.put_attribute("units", units).unwrap();
        v.put_values(&values, ..).unwrap();
        plan.slots.push(RepairSlot {
            index,
            source_name: name.into(),
            source_units: units.into(),
            also_add: vec![],
        });
    }
    drop(source);
    let result = repair_file(&src, &dst, &plan).unwrap();
    let file = netcdf::open(&dst).unwrap();
    for (name, expected) in [("Tair", truth), ("Qair", q_truth)] {
        let rows = &result
            .variables
            .iter()
            .find(|v| v.variable == name)
            .unwrap()
            .methods;
        let adjusted = rows.iter().find(|m| m.method == "mdv_adjusted").unwrap();
        assert_eq!(adjusted.filled, 6);
        let plain = rows.iter().find(|m| m.method == "mdv").unwrap();
        assert!(adjusted.rmse.unwrap() < plain.rmse.unwrap());
        let actual = file
            .variable(name)
            .unwrap()
            .get_values::<f64, _>(i..i + 6)
            .unwrap();
        assert!(actual
            .iter()
            .zip(expected)
            .all(|(a, b)| (a - b).abs() < 1e-9));
        assert_eq!(
            file.variable(&format!("{name}_gapfill_samples"))
                .unwrap()
                .get_value::<i32, _>(i)
                .unwrap(),
            44
        );
    }
    drop(file);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn opted_in_station_humidity_fills_only_missing_qair_before_interpolation() {
    let dir = std::env::temp_dir().join(format!("colm-aux-humidity-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (aux, units, sample, invalid) in [("aux_RH", "%", 80., 110.), ("aux_VPD", "kPa", 1., -0.2)]
    {
        let src = dir.join(format!("{aux}.nc"));
        write_source(
            &src,
            &[293.15, -9999., 293.15, 293.15, 293.15, 293.15, 293.15],
        );
        let mut file = netcdf::append(&src).unwrap();
        for (name, unit, values) in [
            ("Psurf", "Pa", [100000.; 7]),
            (
                "Qair",
                "kg/kg",
                [-9999., 0.006, 0.007, -9999., 0.009, -9999., 0.005],
            ),
            (
                aux,
                units,
                [sample, sample, sample, invalid, sample, sample, sample],
            ),
        ] {
            let mut v = file.add_variable::<f64>(name, &["time"]).unwrap();
            v.put_attribute("units", unit).unwrap();
            if name == "Qair" {
                v.set_fill_value(-9999.).unwrap();
                v.put_attribute("gapfill_humidity_fallback", aux).unwrap();
            }
            v.put_values(&values, ..).unwrap();
        }
        file.add_variable::<u8>(&format!("{aux}_gapfill_qc"), &["time"])
            .unwrap()
            .put_values(&[0u8, 0, 0, 0, 0, 5, 0], ..)
            .unwrap();
        drop(file);
        let mut plan = repair_plan(None, 1);
        for (index, name, unit) in [(2, "Qair", "kg/kg"), (3, "Psurf", "Pa")] {
            plan.slots.push(RepairSlot {
                index,
                source_name: name.into(),
                source_units: unit.into(),
                also_add: vec![],
            });
        }
        for adaptive in [false, true] {
            plan.adaptive = adaptive;
            let dst = dir.join(format!("{aux}-{adaptive}.nc"));
            let diagnosis = diagnose_file(&src, &plan).unwrap();
            let q = &diagnosis.variables[1];
            assert_eq!((q.missing, q.derived, q.long_missing), (3, 1, 0));
            assert!(!diagnosis.needs_era5());
            let report = repair_file(&src, &dst, &plan).unwrap();
            assert_eq!(report.variables[1].derived, 1);
            let f = netcdf::open(&dst).unwrap();
            let q = f
                .variable("Qair")
                .unwrap()
                .get_values::<f64, _>(..)
                .unwrap();
            let computed =
                crate::units::humidity_to_specific(aux, units, &[sample], &[293.15], &[100000.])
                    .unwrap()
                    .unwrap()[0];
            assert_eq!(q[0], computed);
            assert_eq!(
                q[1], 0.006,
                "repairing temperature cannot invalidate measured Qair"
            );
            assert!((q[3] - 0.008).abs() < 1e-12 && (q[5] - 0.007).abs() < 1e-12);
            assert_eq!(
                f.variable("Qair_gapfill_qc")
                    .unwrap()
                    .get_values::<u8, _>(..)
                    .unwrap(),
                [4, 0, 0, 1, 0, 1, 0]
            );
            if adaptive {
                assert_eq!(
                    f.variable("Qair_gapfill_method")
                        .unwrap()
                        .get_values::<i32, _>(..)
                        .unwrap(),
                    [10, 0, 0, 1, 0, 1, 0]
                );
            }
            drop(f);
            assert_eq!(diagnose_file(&dst, &plan).unwrap().variables[1].missing, 0);
        }
        let mut file = netcdf::append(&src).unwrap();
        file.variable_mut("Qair")
            .unwrap()
            .put_attribute("gapfill_humidity_fallback", "Tair")
            .unwrap();
        drop(file);
        assert!(diagnose_file(&src, &plan).is_err());
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn daily_shortwave_uses_daily_means_even_when_midpoint_is_dark() {
    let dir = std::env::temp_dir().join(format!("colm-daily-sw-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("source.nc");
    let dst = dir.join("repaired.nc");
    write_source(&src, &[290.; 3]);
    let mut f = netcdf::append(&src).unwrap();
    f.variable_mut("longitude")
        .unwrap()
        .put_value(170., ())
        .unwrap();
    f.variable_mut("latitude")
        .unwrap()
        .put_value(0., ())
        .unwrap();
    f.variable_mut("time")
        .unwrap()
        .put_values(&[0., 86400., 172800.], ..)
        .unwrap();
    let mut sw = f.add_variable::<f64>("SWdown", &["time"]).unwrap();
    sw.put_attribute("units", "W/m2").unwrap();
    sw.put_values(&[180., f64::NAN, 200.], ..).unwrap();
    drop(f);
    let mut plan = repair_plan(None, 1);
    plan.slots[0] = RepairSlot {
        index: 7,
        source_name: "SWdown".into(),
        source_units: "W/m2".into(),
        also_add: vec![],
    };
    for adaptive in [false, true] {
        plan.adaptive = adaptive;
        repair_file(&src, &dst, &plan).unwrap();
        let f = netcdf::open(&dst).unwrap();
        assert_eq!(
            variable_values(&f, &dst, "SWdown", 3).unwrap(),
            [180., 190., 200.]
        );
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn integer_temperature_repair_preserves_fraction_and_humidity_report() {
    let dir = std::env::temp_dir().join(format!("colm-integer-ta-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("source.nc");
    let dst = dir.join("repaired.nc");
    let mut plan = repair_plan(None, 1);
    plan.latitude = Some(0.);
    plan.longitude = Some(170.);
    let mut f = netcdf::create(&src).unwrap();
    f.add_attribute("time_shown_in", "UTC").unwrap();
    f.add_attribute("site_id", "demo").unwrap();
    f.add_unlimited_dimension("time").unwrap();
    f.add_dimension("station", 1).unwrap();
    let mut ancillary = f
        .add_variable::<i64>("codes", &["time", "station"])
        .unwrap();
    let codes = [1_i64 << 54, (1_i64 << 54) + 1, 42];
    ancillary.put_attribute("scale_factor", 0.5).unwrap();
    ancillary.put_attribute("add_offset", 3.).unwrap();
    ancillary.put_values(&codes, ([0, 0], [3, 1])).unwrap();
    let mut time = f.add_variable::<f64>("time", &["time"]).unwrap();
    time.put_attribute("units", "seconds since 2021-06-01 00:00:00")
        .unwrap();
    time.put_values(&[0., 3600., 7200.], ..).unwrap();
    let mut t = f.add_variable::<i16>("Tair", &["time"]).unwrap();
    t.set_fill_value(-9999_i16).unwrap();
    t.put_attribute("missing_value", -8888_i16).unwrap();
    t.put_attribute("units", "K").unwrap();
    t.put_values(&[290_i16, -9999, 291], ..).unwrap();
    for (index, name, unit, values) in [
        (2, "Qair", "kg/kg", [0.005, 0.0122, 0.005]),
        (3, "Psurf", "Pa", [100000.; 3]),
    ] {
        let mut v = f.add_variable::<f64>(name, &["time"]).unwrap();
        v.put_attribute("units", unit).unwrap();
        v.put_values(&values, ..).unwrap();
        plan.slots.push(RepairSlot {
            index,
            source_name: name.into(),
            source_units: unit.into(),
            also_add: vec![],
        });
    }
    drop(f);
    let report = repair_file(&src, &dst, &plan).unwrap();
    assert_eq!(report.humidity_limit, None);
    assert_eq!(
        diagnose_file(&dst, &plan).unwrap().humidity_limit,
        report.humidity_limit
    );
    let f = netcdf::open(&dst).unwrap();
    assert_eq!(
        variable_values(&f, &dst, "Tair", 3).unwrap(),
        [290., 290.5, 291.]
    );
    assert_eq!(
        variable_values(&f, &dst, "Tair_gapfill_qc", 3).unwrap(),
        [0., 1., 0.]
    );
    assert_eq!(
        f.variable("Tair").unwrap().fill_value::<f64>().unwrap(),
        Some(-9999.)
    );
    assert_eq!(
        f.variable("codes")
            .unwrap()
            .get_values::<i64, _>(..)
            .unwrap(),
        codes
    );
    let ancillary = f.variable("codes").unwrap();
    assert!(ancillary.attribute("_FillValue").is_none());
    assert_eq!(numeric_markers(&ancillary, "scale_factor"), [0.5]);
    assert_eq!(numeric_markers(&ancillary, "add_offset"), [3.]);
    assert_eq!(
        numeric_markers(&f.variable("Tair").unwrap(), "missing_value"),
        [-8888.]
    );
    assert!(f.dimension("time").unwrap().is_unlimited());
    assert_eq!(
        f.attribute("site_id").unwrap().value().unwrap(),
        netcdf::AttributeValue::Str("demo".into())
    );
    drop(f);
    let mut f = netcdf::append(&src).unwrap();
    assert_eq!(
        f.variable("Tair")
            .unwrap()
            .get_values::<i16, _>(..)
            .unwrap(),
        [290, -9999, 291]
    );
    let previous = std::fs::read(&dst).unwrap();
    f.variable_mut("Tair")
        .unwrap()
        .put_values(&[290_i16, -9999, 292], ..)
        .unwrap();
    f.variable_mut("Tair")
        .unwrap()
        .put_attribute("missing_value", 291_i16)
        .unwrap();
    drop(f);
    assert!(repair_file(&src, &dst, &plan)
        .unwrap_err()
        .to_string()
        .contains("missing"));
    assert_eq!(std::fs::read(&dst).unwrap(), previous);
    let mut f = netcdf::append(&src).unwrap();
    f.variable_mut("Tair")
        .unwrap()
        .put_values(&[290_i16, -9999, 293], ..)
        .unwrap();
    f.add_group("other").unwrap();
    drop(f);
    assert!(repair_file(&src, &dst, &plan)
        .unwrap_err()
        .to_string()
        .contains("groups"));
    assert_eq!(std::fs::read(&dst).unwrap(), previous);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn specific_humidity_rejects_invalid_bolton_inputs() {
    for (t, p) in [(0., 101325.), (29.65, 101325.), (300., 100.), (280., 0.)] {
        assert!(specific_humidity(t, p).is_nan());
    }
    assert!(specific_humidity(280., 101325.) > 0.);
}

#[test]
fn era5_manifest_requires_exact_file_membership_and_dataset() {
    let dir = std::env::temp_dir().join("colm-gapfill-manifest-exact");
    std::fs::create_dir_all(&dir).unwrap();
    let manifest = dir.join("manifest.json");
    std::fs::write(&manifest,r#"{"dataset":"reanalysis-era5-land-timeseries","files":["other-data.nc"],"note":"data.nc"}"#).unwrap();
    assert_eq!(era5_manifest_dataset(&dir.join("data.nc")), None);
    assert!(era5_manifest_dataset(&dir.join("other-data.nc")).is_some());
    std::fs::write(&manifest,r#"{"dataset":"reanalysis-era5-land","files":["data.nc"],"note":"reanalysis-era5-land-timeseries"}"#).unwrap();
    assert_eq!(era5_manifest_dataset(&dir.join("data.nc")), None);
}

#[test]
fn legacy_era5_deaccumulates_across_month_files_without_bridging_gaps() {
    let dir = std::env::temp_dir().join("colm-gapfill-era5-cumulative");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for (name, hours, amounts) in [
        ("feb.nc", [744., 745.], [0.024, 0.003]),
        ("jan.nc", [742., 743.], [0.022, 0.023]),
    ] {
        let path = dir.join(name);
        write_era5_precip(&path, true);
        let mut file = netcdf::append(path).unwrap();
        file.variable_mut("valid_time")
            .unwrap()
            .put_values(&hours, ..)
            .unwrap();
        file.variable_mut("tp")
            .unwrap()
            .put_values(&amounts, ..)
            .unwrap();
    }
    let midnight = crate::civil::days_from_civil(2008, 2, 1) * 86400;
    let get = || {
        Era5Catalog::open(&dir, 10., 20.)
            .unwrap()
            .series(4, false, &[midnight, midnight + 3600], 10., 20.)
            .unwrap()
    };
    let rates = get();
    assert!((rates[0] * 3600. - 1.).abs() < 1e-12, "{rates:?}");
    assert!((rates[1] * 3600. - 3.).abs() < 1e-12);
    std::fs::remove_file(dir.join("jan.nc")).unwrap();
    assert!(get()[0].is_nan());
}

#[test]
fn split_component_qc_survives_repair_and_rediagnosis() {
    let dir = std::env::temp_dir().join("colm-gapfill-split-component");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("src.nc");
    let dst = dir.join("out.nc");
    write_source(&src, &[280.; 4]);
    let mut f = netcdf::append(&src).unwrap();
    for name in ["Rainf", "Snowf"] {
        let mut v = f.add_variable::<f64>(name, &["time"]).unwrap();
        v.put_attribute("units", "kg/m2/s").unwrap();
        v.put_values(&[0.; 4], ..).unwrap();
    }
    f.add_variable::<u8>("Snowf_gapfill_qc", &["time"])
        .unwrap()
        .put_values(&[QC_OBSERVED, QC_UNRESOLVED, QC_OBSERVED, QC_UPSTREAM], ..)
        .unwrap();
    drop(f);
    let mut plan = repair_plan(None, 1);
    plan.slots.push(RepairSlot {
        source_name: "Rainf".into(),
        also_add: vec!["Snowf".into()],
        ..rain_slot()
    });
    assert_eq!(diagnose_file(&src, &plan).unwrap().missing(), 1);
    repair_file(&src, &dst, &plan).unwrap();
    assert_eq!(diagnose_file(&dst, &plan).unwrap().missing(), 0);
    let f = netcdf::open(dst).unwrap();
    assert_eq!(
        f.variable("Snowf_gapfill_qc")
            .unwrap()
            .get_values::<u8, _>(..)
            .unwrap(),
        [QC_OBSERVED, QC_INTERPOLATED, QC_OBSERVED, QC_UPSTREAM]
    );
}

#[test]
fn solar_noon_groups_utc_daylight_across_midnight() {
    let (times, mut sw) = synthetic_shortwave(6, 0.2);
    let (_, early) = synthetic_shortwave(6, -0.2);
    for (i, value) in sw.iter_mut().enumerate() {
        if (i + 12) / 24 % 2 == 0 {
            *value = early[i];
        }
    }
    for longitude in [180., -180.] {
        let solar = solar_noon_evidence(&times, &sw, longitude).unwrap();
        assert_eq!(solar.classification, SolarClassification::Utc);
        assert!(circular_hour_distance(solar.observed_noon, 0.) < 0.1);
        assert!(solar.std_noon < 0.3);
    }
}
