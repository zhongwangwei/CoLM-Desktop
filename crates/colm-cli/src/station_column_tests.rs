use super::{netcdf_test_guard, probe_columns, station_columns};

#[test]
fn point_probe_reads_in_blocks_and_preserves_missing_rows_and_units() {
    let _guard = netcdf_test_guard();
    let path = std::env::temp_dir().join(format!("colm-station-columns-{}.nc", std::process::id()));
    {
        let mut f = netcdf::create(&path).unwrap();
        f.add_dimension("time", 8193).unwrap();
        f.add_dimension("x", 1).unwrap();
        f.add_dimension("grid", 2).unwrap();
        f.add_variable::<f64>("time", &["time"]).unwrap();
        f.add_variable::<f64>("longitude", &["time"]).unwrap();
        f.add_variable::<f64>("grid_rain", &["time", "grid"])
            .unwrap();
        f.add_variable::<f32>("height", &["x"]).unwrap();
        f.add_variable::<i32>("Tair_gapfill_method", &["time"])
            .unwrap();
        f.add_variable::<i16>("packed", &["time"])
            .unwrap()
            .put_attribute("scale_factor", 0.01f64)
            .unwrap();
        let mut air = f.add_variable::<f32>("TA", &["x", "time"]).unwrap();
        air.set_fill_value(-9999f32).unwrap();
        air.put_attribute("units", "degC").unwrap();
        air.put_attribute("missing_value", vec![-8888f32, -7777f32])
            .unwrap();
        let mut values = vec![2f32; 8193];
        values[..5].copy_from_slice(&[1., -9999., 3., -7777., -8888.]);
        values[8191] = 285.;
        values[8192] = 287.5;
        air.put_values(&values, ..).unwrap();
        let mut rh = f.add_variable::<f64>("RH", &["time"]).unwrap();
        rh.put_value(75f64, 1).unwrap();
        f.close().unwrap();
    }
    let f = netcdf::open(&path).unwrap();
    let (columns, stats) = station_columns(&f).unwrap();
    let fields = probe_columns(&columns, &stats);
    assert_eq!(fields.len(), 2);
    assert_eq!(
        fields[0],
        serde_json::json!({
            "name":"TA", "units":"degC","min":1.0,"max":287.5,"median":2.0,
            "scale_groups":[
                {"slot":1,"unit":"degC","count":8188,"row":1,"value":1.0},
                {"slot":1,"unit":"K","count":2,"row":8192,"value":285.0}
            ],
            "count":8190,"min_row":1,"max_row":8193,"missing":3,"invalid":0,"first_invalid":null,
            "samples":[1.0,null,3.0,null,null]
        })
    );
    assert_eq!(
        fields[1],
        serde_json::json!({
            "name":"RH","units":null,"min":75.0,"max":75.0,"median":75.0,
            "scale_groups":[],
            "count":1,"min_row":2,"max_row":2,"missing":8192,"invalid":0,"first_invalid":null,
            "samples":[null,75.0,null,null,null]
        })
    );
    drop(f);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn humidity_fallback_is_single_and_limited_to_staging() {
    let parse = |args: &[&str]| {
        super::Opts::parse(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap()
    };
    let plain = parse(&[]);
    assert_eq!(plain.humidity_fallback("forcing-convert").unwrap(), None);
    let off = parse(&["--humidity-fallback", "off"]);
    assert_eq!(off.humidity_fallback("forcing-stage").unwrap(), None);
    assert!(off.humidity_fallback("forcing-table-convert").is_err());
    let options = parse(&["--humidity-fallback", "相对湿度:%"]);
    for cmd in ["forcing-stage", "forcing-table-convert"] {
        assert_eq!(
            options.humidity_fallback(cmd).unwrap(),
            Some(("相对湿度", "%"))
        );
    }
    for cmd in ["forcing-convert", "forcing-repair", "forcing-table-probe"] {
        assert!(options.humidity_fallback(cmd).is_err());
    }
    for spec in ["RH", ":fraction", "RH: ", "RH:%:?", "RH:%+VPD", " :%"] {
        let invalid = parse(&["--humidity-fallback", spec]);
        assert!(
            invalid.humidity_fallback("forcing-stage").is_err(),
            "{spec}"
        );
    }
    let duplicate = parse(&["--humidity-fallback", "RH:%", "--humidity-fallback=VPD:kPa"]);
    assert!(duplicate
        .humidity_fallback("forcing-table-convert")
        .is_err());
}
