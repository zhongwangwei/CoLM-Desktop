use super::*;
use crate::spatial_grid::GridBounds;

fn one_degree_grid() -> LatLonGrid {
    LatLonGrid::define_by_center(&[23.5, 24.5], &[113.5, 114.5], None).unwrap()
}

fn half_degree_pixels() -> PixelAxes {
    PixelAxes {
        lon_w: vec![113.0, 113.5, 114.0, 114.5],
        lon_e: vec![113.5, 114.0, 114.5, 115.0],
        lat_s: vec![23.0, 23.5, 24.0, 24.5],
        lat_n: vec![23.5, 24.0, 24.5, 25.0],
    }
}

/// 一个像元落在一个格子里：一份，面积就是像元面积；跨格子的 set 按 `(ilat, ilon)` 排序。
#[test]
fn parts_are_sorted_by_latitude_then_longitude() {
    let grid = one_degree_grid();
    let pixel = half_degree_pixels();
    let mapping = AreaWeightedMapping::build(
        &grid,
        &pixel,
        &[vec![(1, 1)], vec![(4, 4), (1, 1), (3, 1)]],
        &[1.0, 1.0],
    )
    .unwrap();
    assert_eq!(mapping.parts[0].len(), 1);
    assert_eq!((mapping.parts[0][0].ilon, mapping.parts[0][0].ilat), (0, 0));
    assert_eq!(mapping.parts[0][0].area, areaquad(23.0, 23.5, 113.0, 113.5));
    let order = mapping.parts[1]
        .iter()
        .map(|part| (part.ilat, part.ilon))
        .collect::<Vec<_>>();
    assert_eq!(order, vec![(0, 0), (0, 1), (1, 1)]);
    let total = mapping.parts[1].iter().fold(0.0, |sum, p| sum + p.area);
    assert_eq!(mapping.area[1], total);
    // 常数场映射后仍是那个常数。
    let value = mapping.grid_to_set(1, |_, _| 280.0);
    assert!((value - 280.0).abs() < 1.0e-12);
}

/// `set_missing_value`：缺测格的份面积清零、面积和重算；全落在缺测格上的 set 掩掉。
#[test]
fn missing_cells_drop_out_of_the_mapping() {
    let grid = one_degree_grid();
    let pixel = half_degree_pixels();
    let mut mapping = AreaWeightedMapping::build(
        &grid,
        &pixel,
        &[vec![(1, 1), (3, 1)], vec![(1, 1)]],
        &[1.0, 1.0],
    )
    .unwrap();
    let mut nan_map = mapping.clone();
    assert_eq!(
        nan_map.set_missing_value(|x, _| if x == 0 { f64::NAN } else { 1.0 }, f64::NAN,),
        vec![true, false]
    );
    // 格子 (ilon 0, ilat 0) 缺测。
    let mask = mapping.set_missing_value(
        |ilon, ilat| if (ilon, ilat) == (0, 0) { -9999.0 } else { 1.0 },
        -9999.0,
    );
    assert_eq!(mask, vec![true, false]);
    assert_eq!(mapping.area[1], 0.0);
    assert_eq!(mapping.area[0], areaquad(23.0, 23.5, 114.0, 114.5));
    // `round(7·a)/a`：FMA 链下常数场映射回来差 1 ulp 以内。
    assert!((mapping.grid_to_set(0, |_, _| 7.0) - 7.0).abs() < 1.0e-14);
}

/// `build_bilinear`：四份依次是西北、东北、西南、东南，份面积 = set 面积 × 两向权重；
/// 中心正好在四个格心正中时四份平分；区域网格上落在格心带之外时取最近的一列、份不合并。
#[test]
fn bilinear_parts_split_the_set_area_by_great_circle_weights() {
    let pixel = half_degree_pixels();
    let rad = |deg: f64| deg.to_radians();
    let global = LatLonGrid::define_by_res(1.0, 1.0).unwrap();
    let mapping = AreaWeightedMapping::build_bilinear(
        &global,
        &pixel,
        &[vec![(2, 2), (3, 2), (2, 3), (3, 3)]],
        &[1.0],
        &[(rad(114.0), rad(24.0))],
        GridBounds {
            south: -90.0,
            north: 90.0,
            west: -180.0,
            east: 180.0,
        },
    )
    .unwrap();
    let parts = &mapping.parts[0];
    assert_eq!(parts.len(), 4);
    // 北两份同行、西两份同列；北行的纬度更高。
    assert_eq!(
        (parts[0].ilat, parts[2].ilon),
        (parts[1].ilat, parts[0].ilon)
    );
    assert!(global.rlat[parts[0].ilat] > global.rlat[parts[2].ilat]);
    for part in parts {
        assert!(
            (part.area / mapping.area[0] - 0.25).abs() < 1.0e-9,
            "{part:?}"
        );
    }
    // 区域网格西边界外的 set：两侧都取最近的那一列，东份面积为 0。
    let regional = LatLonGrid {
        lat_s: vec![23.0, 24.0],
        lat_n: vec![24.0, 25.0],
        lon_w: vec![113.0, 114.0],
        lon_e: vec![114.0, 115.0],
        yinc: 1,
        rlon: vec![rad(113.5), rad(114.5)],
        rlat: vec![rad(23.5), rad(24.5)],
    };
    let edge = AreaWeightedMapping::build_bilinear(
        &regional,
        &pixel,
        &[vec![(1, 2)]],
        &[1.0],
        &[(rad(113.25), rad(24.0))],
        GridBounds {
            south: 23.0,
            north: 25.0,
            west: 113.0,
            east: 115.0,
        },
    )
    .unwrap();
    let parts = &edge.parts[0];
    assert_eq!(parts[0].ilon, parts[1].ilon);
    assert_eq!(parts[1].area, 0.0);
    assert!((edge.grid_to_set(0, |_, _| 280.0) - 280.0).abs() < 1.0e-12);
}

/// 区域边缘：外侧那一行/列不在 `DEF_domain` 的块覆盖里时只用覆盖内的一侧（upstream-bugs 第 42 条）。
#[test]
fn bilinear_neighbours_outside_the_domain_blocks_collapse_to_the_covered_side() {
    let pixel = half_degree_pixels();
    let rad = |deg: f64| deg.to_radians();
    let global = LatLonGrid::define_by_res(1.0, 1.0).unwrap();
    // 区域 [114, 115] × [24, 25]：中心 (113.75, 23.75) 夹在格心 113.5/114.5 与 23.5/24.5 之间，
    // 西列（格心 113.5）与南行（格心 23.5）都在区域外。
    let mapping = AreaWeightedMapping::build_bilinear(
        &global,
        &pixel,
        &[vec![(2, 2)]],
        &[1.0],
        &[(rad(113.75), rad(23.75))],
        GridBounds {
            south: 24.0,
            north: 25.0,
            west: 114.0,
            east: 115.0,
        },
    )
    .unwrap();
    let parts = &mapping.parts[0];
    assert_eq!(parts[0].ilon, parts[1].ilon);
    assert_eq!(parts[0].ilat, parts[2].ilat);
    let (rows, columns) = global
        .domain_window(GridBounds {
            south: 24.0,
            north: 25.0,
            west: 114.0,
            east: 115.0,
        })
        .unwrap();
    for part in parts {
        assert!(
            rows.contains(&part.ilat) && columns.contains(&part.ilon),
            "{part:?}"
        );
    }
    assert_eq!(parts[0].area, mapping.area[0]);
}

/// `arclen` 的 `sin`/`cos` 不能被 LLVM 并成 `__sincos_stret`：g1fbil 第 17 个 patch 的东西向距离
/// （两点同纬、`tmp` 贴近 1，`acos` 放大 sin 的 1 ULP）。期望值取自 latlon 内核
/// （gfortran `-O2 -fdefault-real-8 -fdefault-double-8`，`cexp` 版 sin/cos）打印的 `distw/diste` 与
/// `wwgt/ewgt`；`__sincos_stret` 版给出的是 `0x401879262E550F0E` 与 `0x3FEAD49F52B768C0`。
/// 期望位型来自 macOS libm，所以只在 macOS 上断言。
#[cfg(target_os = "macos")]
#[test]
fn arclen_matches_gfortran_bits_for_same_latitude_distances() {
    // `black_box`：别让 LLVM 在编译期把常量参数折叠掉（那样走的不是运行时 libm）。
    let rlon = std::hint::black_box(f64::from_bits(0x3FFF_BF3B_92B9_1D8E));
    let rlat = std::hint::black_box(f64::from_bits(0x3FDB_A11C_D899_FDCE));
    let lonw = std::hint::black_box(113.625 / 180.0 * std::f64::consts::PI);
    let lone = std::hint::black_box(114.0 / 180.0 * std::f64::consts::PI);
    let distw = arclen(rlat, rlon, rlat, lonw);
    let diste = arclen(rlat, rlon, rlat, lone);
    assert_eq!(distw.to_bits(), 0x4018_7926_2E48_6783);
    assert_eq!(diste.to_bits(), 0x403F_C160_8760_4909);
    assert_eq!((diste / (distw + diste)).to_bits(), 0x3FEA_D49F_52B9_9131);
    assert_eq!((distw / (distw + diste)).to_bits(), 0x3FC4_AD82_B519_BB3B);
}

#[test]
fn single_patch_small_batch_mapping_matches_bulk_precomputed_bits() {
    let lat_centers = [-60.0, -20.0, 20.0, 60.0];
    let lon_centers = [-135.0, -45.0, 45.0, 135.0];
    let grid = LatLonGrid::define_by_center(&lat_centers, &lon_centers, None).unwrap();

    // 100 x 200 synthetic pixel grid: 1-pixel query takes the small-batch path (2 < 300),
    // while querying 200 pixels takes the bulk precomputed path (400 >= 300).
    let nlat = 100usize;
    let nlon = 200usize;
    let dlat = 160.0 / nlat as f64;
    let dlon = 360.0 / nlon as f64;
    let pixel = PixelAxes {
        lat_s: (0..nlat).map(|j| -80.0 + j as f64 * dlat).collect(),
        lat_n: (0..nlat).map(|j| -80.0 + (j + 1) as f64 * dlat).collect(),
        lon_w: (0..nlon).map(|i| -180.0 + i as f64 * dlon).collect(),
        lon_e: (0..nlon).map(|i| -180.0 + (i + 1) as f64 * dlon).collect(),
    };

    let target = vec![(37, 42), (38, 42), (37, 43)];
    let fast =
        AreaWeightedMapping::build(&grid, &pixel, std::slice::from_ref(&target), &[0.65]).unwrap();

    let mut bulk_cells = vec![target];
    bulk_cells.push((1..=nlon as i32).map(|i| (i, 1)).collect());
    let bulk = AreaWeightedMapping::build(&grid, &pixel, &bulk_cells, &[0.65, 1.0]).unwrap();

    assert_eq!(fast.parts[0], bulk.parts[0]);
    assert_eq!(fast.area[0].to_bits(), bulk.area[0].to_bits());
}
