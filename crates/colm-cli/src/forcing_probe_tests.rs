use super::present;

#[test]
fn probe_never_serializes_non_finite_heights() {
    assert_eq!(present(f64::NAN), None);
    assert_eq!(present(f64::INFINITY), None);
    assert_eq!(present(10.0), Some(10.0));
}

#[test]
fn partial_forcing_mappings_preserve_vector_wind_and_split_precipitation() {
    let _guard = super::netcdf_test_guard();
    let dir = std::env::temp_dir().join(format!("colm-partial-slots-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("source.nc");
    let dst = dir.join("out.nc");
    {
        let mut file = netcdf::create(&src).unwrap();
        file.add_dimension("time", 3).unwrap();
        file.add_attribute("time_shown_in", "UTC").unwrap();
        for (name, units, data) in [
            (
                "time",
                "seconds since 2008-01-01 00:00:00",
                [0., 1800., 3600.],
            ),
            ("Tair", "K", [290.; 3]),
            ("Qair", "kg/kg", [0.005; 3]),
            ("Psurf", "Pa", [100000.; 3]),
            ("Rainf", "kg/m2/s", [0.; 3]),
            ("Snowf", "kg/m2/s", [1e-5; 3]),
            ("Wind_E", "m/s", [3.; 3]),
            ("Wind_N", "m/s", [2., -2., 2.]),
            ("Wind", "m/s", [3.; 3]),
            ("spd_10m", "m/s", [4.; 3]),
            ("SWdown", "W/m2", [0.; 3]),
            ("LWdown", "W/m2", [300.; 3]),
        ] {
            let mut var = file.add_variable::<f64>(name, &["time"]).unwrap();
            var.put_attribute("units", units).unwrap();
            var.put_values(&data, ..).unwrap();
        }
    }
    let opts = |slot: &str| {
        super::Opts::parse(&[
            "--slot".into(),
            slot.into(),
            "--lat".into(),
            "35".into(),
            "--lon".into(),
            "110".into(),
        ])
        .unwrap()
    };
    let plan = super::forcing_repair_plan(&src, &opts("1=Tair:K")).unwrap();
    colm_forcing::repair_file(&src, &dst, &plan).unwrap();
    {
        let file = netcdf::open(&dst).unwrap();
        assert_eq!(
            file.variable("Wind_N")
                .unwrap()
                .get_values::<f64, _>(..)
                .unwrap(),
            [2., -2., 2.]
        );
        assert_eq!(
            file.variable("Wind_N_gapfill_qc")
                .unwrap()
                .get_values::<u8, _>(..)
                .unwrap(),
            [0; 3]
        );
        assert_eq!(
            file.variable("Rainf")
                .unwrap()
                .get_values::<f64, _>(..)
                .unwrap(),
            [0.; 3]
        );
    }
    let converted = dir.join("converted.nc");
    super::cmd_forcing_convert(&dst, &converted, &opts("1=Tair:K"), false, None).unwrap();
    let series = colm_forcing::load_point_forcing(&converted).unwrap();
    assert!(series.wind_is_vector());
    assert_eq!(series.frame(1).unwrap().precipitation_kg_m2_s, 1e-5);
    // Re-select scalar speed from a file that already has vector wind and its QC.
    for (selection, expected) in [("6=spd_10m:m/s", 4.), ("6=Wind:m/s", 3.)] {
        let options = opts(selection);
        let scalar = super::forcing_repair_plan(&dst, &options).unwrap();
        assert!(!scalar.slots.iter().any(|slot| slot.index == 5));
        let repaired = dir.join("scalar.nc");
        colm_forcing::repair_file(&dst, &repaired, &scalar).unwrap();
        super::cmd_forcing_convert(&repaired, &converted, &options, false, None).unwrap();
        let series = colm_forcing::load_point_forcing(&converted).unwrap();
        assert!(!series.wind_is_vector());
        assert_eq!(
            series.frame(1).unwrap().northward_or_scalar_wind_m_s,
            expected
        );
        let file = netcdf::open(&converted).unwrap();
        assert!(!file.variables().any(|var| var.name().starts_with("Wind_E")));
        assert!(file.variable("Wind_N_gapfill_qc").is_some());
    }
    std::fs::remove_dir_all(dir).unwrap();
}
