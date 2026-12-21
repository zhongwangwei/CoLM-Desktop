use super::*;

/// 写一个 2×2 网格、`months` 个月的文件：值 = 1000*变量序号 + 100*月序号 + 10*纬 + 经。
fn write_file(root: &Path, name: &str, months: usize) {
    let dir = root.join("aerosol");
    std::fs::create_dir_all(&dir).unwrap();
    let mut file = netcdf::create(dir.join(name)).unwrap();
    file.add_dimension("time", months).unwrap();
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
    for (index, variable) in AEROSOL_VARIABLES.iter().enumerate() {
        let mut values = Vec::new();
        for month in 0..months {
            for lat in 0..2 {
                for lon in 0..2 {
                    values.push((1000 * index + 100 * month + 10 * lat + lon) as f32);
                }
            }
        }
        file.add_variable::<f32>(variable, &["time", "lat", "lon"])
            .unwrap()
            .put_values(&values, ..)
            .unwrap();
    }
}

#[test]
fn deposition_reads_the_site_cell_and_the_calendar_month() {
    let root = std::env::temp_dir().join(format!("colm-aerosol-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    write_file(
        &root,
        "aerosoldep_monthly_2000_mean_0.9x1.25_c090529.nc",
        12,
    );
    write_file(
        &root,
        "aerosoldep_monthly_1849-2001_0.9x1.25_c090529.nc",
        36,
    );
    // 北纬 30°、东经 300°：纬度第 1 格、经度第 1 格。
    let climatology = AerosolSource::open(
        &root,
        crate::bgc_step::Locator::Site {
            latitude_deg: 30.0,
            longitude_deg: 300.0,
        },
        true,
    )
    .unwrap();
    let values = climatology.deposition(2010, 3).unwrap();
    assert_eq!(values[0], 200.0 + 11.0);
    assert_eq!(values[13], 13000.0 + 200.0 + 11.0);
    // 逐年文件：`itime = (year-1849)*12 + month`，年份夹在 1849..=2001（这里文件只有 3 年，取 1850 年 2 月）。
    let history = AerosolSource::open(
        &root,
        crate::bgc_step::Locator::Site {
            latitude_deg: -30.0,
            longitude_deg: 80.0,
        },
        false,
    )
    .unwrap();
    assert_eq!(history.deposition(1850, 2).unwrap()[1], 1000.0 + 1300.0);
    assert_eq!(history.deposition(1800, 1).unwrap()[1], 1000.0);
    assert!(history.deposition(1850, 13).is_err());
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn spatial_patch_deposition_is_area_weighted_across_source_cells() {
    use crate::bgc_step::Locator;
    use crate::spatial::grid::areaquad;
    use crate::spatial::mapping::PixelAxes;

    let root = std::env::temp_dir().join(format!("colm-aerosol-spatial-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    write_file(
        &root,
        "aerosoldep_monthly_2000_mean_0.9x1.25_c090529.nc",
        12,
    );

    // 源网格 lat=[-45, 45] (分界 0°)，lon=[90, 270] (分界 180°)。
    // 构造跨赤道 (0°) 的两像素斑块：
    //   pixel 1: lat [-30, 0], lon [90, 120] -> 落在 (ilat=0, ilon=0)
    //   pixel 2: lat [0, 10],  lon [90, 120] -> 落在 (ilat=1, ilon=0)
    // 按球面面积加权，应显著偏向南半格 (lat=0, 数值较小)，与质心取单格不同。
    let pixel = PixelAxes {
        lon_w: vec![90.0],
        lon_e: vec![120.0],
        lat_s: vec![-30.0, 0.0],
        lat_n: vec![0.0, 10.0],
    };
    let patch_a = AerosolSource::open(
        &root,
        Locator::Patch {
            pixel: &pixel,
            cells: &[(1, 1), (1, 2)],
            shared_fraction: 1.0,
        },
        true,
    )
    .unwrap();
    let patch_b = AerosolSource::open(
        &root,
        Locator::Patch {
            pixel: &pixel,
            cells: &[(1, 1), (1, 2)],
            shared_fraction: 1.0,
        },
        true,
    )
    .unwrap();
    let got_a = patch_a.deposition(2010, 3).unwrap();
    let got_b = patch_b.deposition(2010, 3).unwrap();
    assert_eq!(got_a, got_b);

    let area_south = areaquad(-30.0, 0.0, 90.0, 120.0);
    let area_north = areaquad(0.0, 10.0, 90.0, 120.0);
    let total_area = area_south + area_north;
    let month_idx = 2.0; // month 3 -> 0-based index 2
    for (var_idx, &got) in got_a.iter().enumerate() {
        let v_south = 1000.0 * var_idx as f64 + 100.0 * month_idx + 0.0;
        let v_north = 1000.0 * var_idx as f64 + 100.0 * month_idx + 10.0;
        let expected = (v_south * area_south + v_north * area_north) / total_area;
        assert!(
            (got - expected).abs() < 1.0e-10,
            "var {var_idx}: got={got}, expected={expected}"
        );
        // 必须与只取南侧单格 (v_south) 或北侧单格 (v_north) 明显不同。
        assert!((got - v_south).abs() > 1.0);
        assert!((got - v_north).abs() > 1.0);
    }

    // 确认单点模式取单格与面积加权结果不同。
    let site_south = AerosolSource::open(
        &root,
        Locator::Site {
            latitude_deg: -10.0,
            longitude_deg: 105.0,
        },
        true,
    )
    .unwrap();
    assert!((site_south.deposition(2010, 3).unwrap()[0] - got_a[0]).abs() > 1.0);

    std::fs::remove_dir_all(&root).unwrap();
}
