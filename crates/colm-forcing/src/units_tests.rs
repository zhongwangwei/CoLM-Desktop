//! 单位换算的测试。
//!
//! **换算是这条管道里最容易出错、也最难发现的一环** —— 温度差 273.15、
//! 降水差 3600 倍，跑出来的结果都还在「看着像那么回事」的范围内。

#[test]
fn celsius_becomes_kelvin() {
    // **这里不能用 `assert_eq!` 比字面量。** `-40.0 + 273.15` 与直接写
    // 下的字面量 `233.15` 差 1 ULP —— `273.15` 的最近 f64 比真值小，
    // `233.15` 的最近 f64 比真值大，两边独立舍入的方向不一致，加法
    // 补不平这个缝。这正是模块文档说的「最容易出错、也最难发现」：
    // 换算公式本身没错，逐位比较字面量却会撞上二进制小数的老问题。
    let v = super::convert_units("degC", "K", &[0.0, 25.0, -40.0]).unwrap();
    let want = [273.15, 298.15, 233.15];
    for (got, want) in v.iter().zip(want.iter()) {
        assert!((got - want).abs() < 1e-9, "got {got}, want {want}");
    }
}

#[test]
fn an_already_correct_unit_is_returned_untouched() {
    // **不是「换算成自己」，是原样返回。** 乘 1.0 再加 0.0 会让
    // 非规格化的浮点值发生变化，而这条管道的地基正是逐位复现。
    let vals = [1.8337343205163141, 0.1 + 0.2];
    let v = super::convert_units("K", "K", &vals).unwrap();
    assert_eq!(v, vals.to_vec());
}

#[test]
fn hourly_accumulated_precipitation_becomes_a_rate() {
    // mm/hr → mm/s（CoLM 要的是率）
    let v = super::convert_units("mm/hr", "mm/s", &[3.6]).unwrap();
    assert!((v[0] - 0.001).abs() < 1e-12, "got {}", v[0]);
}

#[test]
fn an_unknown_pair_is_refused_rather_than_silently_passed_through() {
    // **拒绝比放行安全。** 放行一个不认识的单位，模型会拿着量纲错误的
    // 数跑完，而界面上什么都看不出来。
    let e = super::convert_units("furlongs", "K", &[1.0]).unwrap_err();
    assert!(
        e.to_string().contains("furlongs"),
        "报错要点名那个单位：{e}"
    );
}

#[test]
fn a_rename_only_conversion_does_not_touch_the_numbers() {
    // `kg/m2/s` 与 `mm/s` 是同一个量的两个名字（水的密度 1000 kg/m3，
    // 1 kg/m2 就是 1 mm 水深）。**改名不该动数** —— 走 `* 1.0 + 0.0`
    // 会把 `-0.0` 变成 `0.0`，而这条管道的地基是逐位复现。
    let vals = [1.8337343205163141, 0.1 + 0.2, -0.0];
    let v = super::convert_units("mm/s", "kg/m2/s", &vals).unwrap();
    assert_eq!(v, vals.to_vec());
    // `assert_eq!` 认为 -0.0 == 0.0，所以符号位要单独验。
    assert!(v[2].is_sign_negative(), "-0.0 的符号位不该丢：{}", v[2]);
}

#[test]
fn accumulated_precipitation_becomes_the_rate_colm_reads() {
    // **目标是 `kg/m2/s` 而不是 `mm/s`** —— PLUMBER2 的 `Precip` 就是它
    // （实测 90 个站全是），黄金回归那条直读路径上 CoLM 拿到的也是它。
    // 转换产物标成别的，同一个模型就要认两套单位。
    let v = super::convert_units("mm/hr", "kg/m2/s", &[3.6]).unwrap();
    assert!((v[0] - 0.001).abs() < 1e-12, "got {}", v[0]);
}

#[test]
fn common_cf_unit_spellings_convert_without_changing_values() {
    for (from, to) in [
        ("kg m-2 s-1", "kg/m2/s"),
        ("kg kg-1", "kg/kg"),
        ("m s-1", "m/s"),
        ("W m-2", "W/m2"),
    ] {
        assert_eq!(super::convert_units(from, to, &[1.25]).unwrap(), [1.25]);
        assert_eq!(super::from_canonical(to, from, &[1.25]).unwrap(), [1.25]);
    }
}

#[test]
fn interval_accumulated_precipitation_uses_the_actual_time_step() {
    let half_hour = super::convert_units_with_step("mm", "kg/m2/s", &[1.8], Some(1800.0)).unwrap();
    assert!((half_hour[0] - 0.001).abs() < 1e-12);
    let hourly = super::convert_units_with_step("kg m-2", "kg/m2/s", &[3.6], Some(3600.0)).unwrap();
    assert!((hourly[0] - 0.001).abs() < 1e-12);
}

#[test]
fn interval_accumulation_without_a_time_step_is_refused() {
    let error = super::convert_units_with_step("mm", "kg/m2/s", &[1.0], None).unwrap_err();
    assert!(format!("{error:#}").contains("time step"));
}

#[test]
fn canonical_rate_converts_back_to_an_interval_amount() {
    let got =
        super::from_canonical_with_step("kg/m2/s", "mm", &[1.0 / 1800.0], Some(1800.0)).unwrap();
    assert_eq!(got, vec![1.0]);
}

#[test]
fn relative_humidity_and_vpd_become_specific_humidity() {
    let temperature = [293.15];
    let pressure = [100_000.0];
    let from_rh = super::humidity_to_specific("RH", "%", &[50.0], &temperature, &pressure)
        .unwrap()
        .unwrap();
    let saturation = 611.2_f64 * (17.67_f64 * 20.0 / (293.15_f64 - 29.65)).exp();
    let deficit_kpa = saturation / 2000.0;
    let from_vpd =
        super::humidity_to_specific("VPD", "kPa", &[deficit_kpa], &temperature, &pressure)
            .unwrap()
            .unwrap();
    assert!((from_rh[0] - from_vpd[0]).abs() < 1e-12);
    assert!(from_rh[0] > 0.0 && from_rh[0] < 0.02);
    let round_trip = super::humidity_from_specific("RH", "%", &from_rh, &temperature, &pressure)
        .unwrap()
        .unwrap();
    assert!((round_trip[0] - 50.0).abs() < 1e-10);
}

#[test]
fn humidity_names_accept_common_spacing_and_british_spelling() {
    let temperature = [293.15];
    let pressure = [100_000.0];
    assert!(super::humidity_to_specific(
        "relative humidity",
        "%",
        &[50.0],
        &temperature,
        &pressure,
    )
    .unwrap()
    .is_some());
    assert!(super::humidity_to_specific(
        "vapour-pressure-deficit",
        "kPa",
        &[1.0],
        &temperature,
        &pressure,
    )
    .unwrap()
    .is_some());
}

#[test]
fn observation_flux_aliases_are_renames_not_rescales() {
    // 观测评估的规范单位是 ASCII 写法。上标/空格/希腊字母只是同一个量的
    // 不同名字，**改名不许动数**（同 `mm/s` → `kg/m2/s` 的理由）。
    let values = [1.8337343205163141, -0.0];
    for (from, to) in [
        ("W/m^2", "W/m2"),
        ("W/m²", "W/m2"),
        ("µmol/m²/s", "umol/m2/s"),
        ("μmol/m²/s", "umol/m2/s"),
        ("umol m-2 s-1", "umol/m2/s"),
        ("µmol m^-2 s^-1", "umol/m2/s"),
        // FLUXNET-CH4 的 GPP/NEE/Resp 带 CO2 物种前缀；目标仍是物种无关的规范单位。
        ("umol CO2 m-2 s-1", "umol/m2/s"),
        ("µmol CO2 m-2 s-1", "umol/m2/s"),
        ("μmol CO2 m^-2 s^-1", "umol/m2/s"),
        ("umol CO2/m²/s", "umol/m2/s"),
        ("nmol CH4/m²/s", "nmol CH4/m2/s"),
        ("nmol CH₄ m-2 s-1", "nmol CH4/m2/s"),
    ] {
        let got = super::convert_units(from, to, &values).unwrap();
        assert_eq!(got, values.to_vec(), "{from} -> {to}");
        assert!(
            got[1].is_sign_negative(),
            "{from} -> {to} 丢了 -0.0 的符号位"
        );
        // 反向换算也必须能找到，否则缺测修复/回写会无路可走。
        assert_eq!(super::from_canonical(to, from, &values).unwrap(), values);
    }
}

#[test]
fn kilowatt_flux_is_rescaled_to_watts() {
    // Qle [kW/m2] 的 0.1 是 100 W/m²，不是 0.1 W/m²。漏掉这条，
    // 指标会差 1000 倍而界面完全正常。
    let got = super::convert_units("kW/m2", "W/m2", &[0.1, -0.0]).unwrap();
    assert!((got[0] - 100.0).abs() < 1e-12, "got {}", got[0]);
    assert_eq!(got[1], 0.0);
    let back = super::from_canonical("W/m2", "kW/m2", &[100.0]).unwrap();
    assert!((back[0] - 0.1).abs() < 1e-12, "got {}", back[0]);
    for alias in ["kW/m^2", "kW/m²", "kW m-2", "kW m^-2", "kW m**-2"] {
        let got = super::convert_units(alias, "W/m2", &[1.0]).unwrap();
        assert_eq!(got, vec![1000.0], "{alias}");
    }
}

#[test]
fn co2_species_prefix_from_fluxnet_ch4_is_a_rename() {
    // 实测缺陷（2026-11-12）：内置 AT-Neu 观测文件的 GPP/NEE 写
    // `umol CO2 m-2 s-1`，表里只有裸 `umol m-2 s-1`，结果页整页观测评估失败。
    // CO2 前缀的摩尔数确定是 CO2，而评估表里 GPP/NEE/Resp 的规范目标
    // `umol/m2/s` 本来就物种无关，所以这是改名、不是换算。
    let values = [1.8337343205163141, -0.0];
    for from in [
        "umol CO2 m-2 s-1",
        "µmol CO2 m-2 s-1",
        "μmol CO2 m-2 s-1",
        "umol CO2 m^-2 s^-1",
        "umol CO2 m**-2 s**-1",
        "umol CO2/m2/s",
    ] {
        let got = super::convert_units(from, "umol/m2/s", &values).unwrap();
        assert_eq!(got, values.to_vec(), "{from} 改名不该动数");
        assert!(got[1].is_sign_negative(), "{from} 丢了 -0.0 的符号位");
        assert_eq!(
            super::from_canonical("umol/m2/s", from, &values).unwrap(),
            values,
            "{from} 缺反向换算，缺测修复会无路可走"
        );
    }
}

#[test]
fn molar_units_of_different_species_do_not_convert() {
    // µmol 与 nmol 的摩尔数不是同一种物质，绝不能互相换算；
    // 也不接受裸 `nmol m-2 s-1`（无法确认是甲烷）。
    for (from, to) in [
        ("umol/m2/s", "nmol CH4/m2/s"),
        ("nmol CH4/m2/s", "umol/m2/s"),
        ("nmol m-2 s-1", "nmol CH4/m2/s"),
        ("umol CO2 m-2 s-1", "nmol CH4/m2/s"),
        ("umol CO2 m-2 s-1", "nmol/m2/s"),
    ] {
        assert!(
            super::convert_units(from, to, &[1.0]).is_err(),
            "{from} -> {to} 不该有换算"
        );
    }
}

#[test]
fn compact_rh_aliases_are_not_treated_as_specific_humidity() {
    for name in ["RHF", "rhfmds", "RH_F_MDS", "相对湿度"] {
        let q = super::humidity_to_specific(name, "1", &[0.05], &[293.15], &[100000.])
            .unwrap()
            .unwrap();
        assert!((q[0] - 0.000727).abs() < 0.000001);
    }
}

#[test]
fn custom_humidity_units_round_trip_without_reinterpreting_named_columns() {
    let t = [293.15];
    let p = [100000.];
    let expected = super::humidity_to_specific("RH", "%", &[50.], &t, &p)
        .unwrap()
        .unwrap()[0];
    let deficit = 0.5 * 611.2 * (17.67_f64 * 20. / (293.15 - 29.65)).exp();
    for (name, unit, value) in [
        ("Humidity", "%", 50.),
        ("sensor", "percentage", 50.),
        ("sensor", "fraction", 0.5),
        ("RH2m", "1", 0.5),
        ("RH_2m", "1", 0.5),
        ("sensor", "Pa", deficit),
        ("sensor", "hPa", deficit / 100.),
        ("sensor", "kPa", deficit / 1000.),
    ] {
        let q = super::humidity_to_specific(name, unit, &[value], &t, &p)
            .unwrap()
            .unwrap();
        assert!((q[0] - expected).abs() < 1e-12, "{name} [{unit}]");
        let back = super::humidity_from_specific(name, unit, &q, &t, &p)
            .unwrap()
            .unwrap();
        assert!((back[0] - value).abs() < 1e-10);
    }
    for (name, unit) in [
        ("Humidity", "1"),
        ("sensor", "g/kg"),
        ("Qair", "%"),
        ("QA_F", "hPa"),
        ("比湿", "fraction"),
        ("specific_humidity", "Pa"),
    ] {
        assert!(
            super::humidity_to_specific(name, unit, &[0.1], &t, &p)
                .unwrap()
                .is_none(),
            "{name} [{unit}]"
        );
    }
    for (name, unit) in [("RH", "kPa"), ("RH", "kg/kg"), ("VPD", "%")] {
        assert!(super::humidity_to_specific(name, unit, &[0.1], &t, &p).is_err());
    }
}

#[test]
fn station_temperature_aliases_round_trip_without_loosening_other_units() {
    for unit in ["k", "K", "kelvin", "Kelvin", "开尔文"] {
        assert_eq!(
            super::convert_units(unit, "K", &[293.15]).unwrap(),
            [293.15]
        );
        assert_eq!(
            super::from_canonical("K", unit, &[293.15]).unwrap(),
            [293.15]
        );
        assert!(super::source_units_match(1, "Tair", unit, "K"));
        assert!(!super::source_units_match(1, "Tair", unit, "degC"));
        assert!(super::convert_units(unit, "Pa", &[293.15]).is_err());
    }
    for unit in ["°C", "℃", "degC", "c", "C", "摄氏度"] {
        assert_eq!(super::convert_units(unit, "K", &[20.]).unwrap(), [293.15]);
        assert!(super::source_units_match(1, "Tair", unit, "degC"));
    }
}

#[test]
fn station_pressure_scales_apply_to_import_and_repair() {
    for (unit, value) in [
        ("pa", 101325.),
        ("hpa", 1013.25),
        ("百帕", 1013.25),
        ("mb", 1013.25),
        ("mbar", 1013.25),
        ("毫巴", 1013.25),
        ("KPa", 101.325),
        ("千帕", 101.325),
        ("bar", 1.01325),
        ("atm", 1.),
        ("mmHg", 760.),
    ] {
        let pa = super::convert_units(unit, "Pa", &[value]).unwrap();
        assert!((pa[0] - 101325.).abs() < 0.03, "{unit} {:?}", pa);
        assert!((super::from_canonical("Pa", unit, &pa).unwrap()[0] - value).abs() < 1e-8);
    }
    assert!(super::source_units_match(3, "PA", "mbar", "hPa"));
    assert!(!super::source_units_match(3, "PA", "hPa", "kPa"));
    assert!(super::convert_units("MPa", "Pa", &[1.]).is_err());
}

#[test]
fn humidity_fallback_rejects_a_second_specific_series_or_incompatible_scale() {
    for (name, unit, aux) in [
        ("RH", "1", "aux_RH"),
        ("Humidity", "%", "aux_RH"),
        ("VPD", "kPa", "aux_VPD"),
        ("probe", "fraction", "aux_RH"),
    ] {
        assert_eq!(
            super::humidity_fallback_name("Qair", "g/kg", name, unit).unwrap(),
            aux
        );
    }
    for (primary, punit, name, unit) in [
        ("RH", "%", "VPD", "Pa"),
        ("Qair", "%", "RH", "%"),
        ("Qair", "kg/kg", "Q", "%"),
        ("Qair", "kg/kg", "RH", "kg/kg"),
        ("Qair", "kg/kg", "VPD", "%"),
        ("H", "1", "H", "fraction"),
    ] {
        assert!(super::humidity_fallback_name(primary, punit, name, unit).is_err());
    }
}

#[test]
fn dry_vpd_accepts_only_the_rounded_single_precision_limit() {
    let t = [285.];
    let p = [101325.];
    for unit in ["Pa", "hPa", "kPa"] {
        let limit = super::humidity_from_specific("VPD", unit, &[0.], &t, &p)
            .unwrap()
            .unwrap()[0];
        let dry = limit as f32;
        let read = |vpd| {
            super::humidity_to_specific("VPD", unit, &[vpd], &t, &p)
                .unwrap()
                .unwrap()[0]
        };
        assert!(read(f64::from(dry)).is_finite());
        assert!(read(f64::from(f32::from_bits(dry.to_bits() + 1))).is_nan());
        assert!(read(limit * (1.0 + 1e-10)).is_nan());
    }
}

#[test]
fn humidity_round_trips_at_saturation_and_dry_limits() {
    for t in 274..=305 {
        let temperature = [f64::from(t)];
        let pressure = [101325.0];
        let saturated = super::humidity_to_specific("RH", "%", &[100.], &temperature, &pressure)
            .unwrap()
            .unwrap()[0];
        for (name, unit) in [("RH", "%"), ("VPD", "hPa"), ("VPD", "kPa")] {
            for q in [0.0, saturated, saturated + 5e-13] {
                let written =
                    super::humidity_from_specific(name, unit, &[q], &temperature, &pressure)
                        .unwrap()
                        .unwrap();
                let read =
                    super::humidity_to_specific(name, unit, &written, &temperature, &pressure)
                        .unwrap()
                        .unwrap();
                assert!((read[0] - q).abs() < 1e-12, "{name} {unit} {t} {written:?}");
            }
        }
    }
    assert!(
        super::humidity_to_specific("VPD", "Pa", &[2000.], &[285.], &[101325.])
            .unwrap()
            .unwrap()[0]
            .is_nan()
    );
}
