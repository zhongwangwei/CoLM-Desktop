use super::*;
use crate::spatial::mapping::PixelAxes;

fn write_emissivity_month(root: &Path, month: u8, values: &[u16; 4]) {
    let dir = root.join("emissivity");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!(
        "CAM5K30BBECLIM_bbe_climatology_{month:02}Month_V003.nc"
    ));
    let mut file = netcdf::create(&path).unwrap();
    file.add_dimension("latitude", 2).unwrap();
    file.add_dimension("longitude", 2).unwrap();
    file.add_variable::<f64>("latitude", &["latitude"])
        .unwrap()
        .put_values(&[10.0, 20.0], ..)
        .unwrap();
    file.add_variable::<f64>("longitude", &["longitude"])
        .unwrap()
        .put_values(&[100.0, 110.0], ..)
        .unwrap();
    file.add_variable::<u16>("bbe_lw_clim_mean", &["latitude", "longitude"])
        .unwrap()
        .put_values(values, ..)
        .unwrap();
}

#[test]
fn emissivity_reads_monthly_packed_data_replaces_fill_values_and_caches() {
    let root = std::env::temp_dir().join(format!("colm-emissivity-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);

    // 2x2 grid:
    // (lat=10, lon=100) = 910  -> 0.910
    // (lat=10, lon=110) = 9999 -> water fill -> 960 -> 0.960
    // (lat=20, lon=100) = 400  -> out of [500, 1000] -> 960 -> 0.960
    // (lat=20, lon=110) = 980  -> 0.980
    write_emissivity_month(&root, 1, &[910, 9999, 400, 980]);
    write_emissivity_month(&root, 2, &[925, 9999, 9999, 9999]);

    let site = EmissivitySource::open(
        &root,
        Locator::Site {
            latitude_deg: 10.0,
            longitude_deg: 100.0,
        },
    )
    .unwrap();
    assert!((site.emissivity(1).unwrap() - 0.910).abs() < 1.0e-12);
    // Out-of-range packed value falls back to 0.96.
    let invalid_site = EmissivitySource::open(
        &root,
        Locator::Site {
            latitude_deg: 20.0,
            longitude_deg: 100.0,
        },
    )
    .unwrap();
    assert!((invalid_site.emissivity(1).unwrap() - 0.960).abs() < 1.0e-12);

    // Month switch updates the cached value.
    assert!((site.emissivity(2).unwrap() - 0.925).abs() < 1.0e-12);
    // Cached month 2 stays readable even if month 2 file were removed.
    std::fs::remove_file(EmissivitySource::file(&root, 2)).unwrap();
    assert!((site.emissivity(2).unwrap() - 0.925).abs() < 1.0e-12);

    // Coastal areal-weighted patch spanning (10,100)=0.910 and (10,110)=9999->0.960 equally.
    let pixel = PixelAxes {
        lon_w: vec![100.0, 105.0],
        lon_e: vec![105.0, 110.0],
        lat_s: vec![9.0],
        lat_n: vec![11.0],
    };
    let cells = vec![(1, 1), (2, 1)];
    let coastal = EmissivitySource::open(
        &root,
        Locator::Patch {
            pixel: &pixel,
            cells: &cells,
            shared_fraction: 1.0,
        },
    )
    .unwrap();
    let expected = 0.5 * (0.910 + 0.960);
    assert!((coastal.emissivity(1).unwrap() - expected).abs() < 1.0e-12);

    assert!(site.emissivity(0).is_err());
    assert!(site.emissivity(13).is_err());

    std::fs::remove_dir_all(&root).unwrap();
}
