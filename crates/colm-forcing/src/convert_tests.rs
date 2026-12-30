//! 转换管道的测试。
//!
//! **这一组测试的地位与别处不同**：转换器改的是数值，而数值错了
//! 模型照样跑得完 —— 所以每一条都要断言具体的数，不能只断言「没报错」。

use std::path::PathBuf;

/// 造一个最小的强迫场文件：一个变量、三个时刻。
///
/// 不用真实的 PLUMBER2 文件（15 MB，且测试要能离线跑），但**维度与属性
/// 的形状照抄它** —— 转换器读的正是这些。
fn tiny_met(dir: &std::path::Path, var: &str, values: &[f64]) -> PathBuf {
    let p = dir.join("tiny_Met.nc");
    let mut f = netcdf::create(&p).expect("create");
    f.add_dimension("time", values.len()).expect("dim");
    let mut t = f.add_variable::<f64>("time", &["time"]).expect("time var");
    t.put_attribute("units", "seconds since 2008-01-01 00:00:00")
        .expect("units");
    let secs: Vec<f64> = (0..values.len()).map(|i| (i as f64) * 1800.0).collect();
    t.put_values(&secs, netcdf::Extents::All).expect("put time");
    let mut v = f.add_variable::<f64>(var, &["time"]).expect("var");
    v.put_values(values, netcdf::Extents::All)
        .expect("put values");
    p
}

#[test]
fn an_identity_conversion_reproduces_every_value_bit_for_bit() {
    let dir = std::env::temp_dir().join("colm-convert-identity");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    // 刻意用一组**不能被二进制精确表示**的值 —— 若管道中途做了
    // 十进制往返（比如经过字符串），这里会差最后一位。
    let vals = [1.8337343205163141, 273.15, 0.1 + 0.2];
    let src = tiny_met(&dir, "Tair", &vals);
    let dst = dir.join("out_Met.nc");

    super::identity(&src, &dst).expect("identity conversion");

    let f = netcdf::open(&dst).unwrap();
    let got: Vec<f64> = f
        .variable("Tair")
        .unwrap()
        .get_values(netcdf::Extents::All)
        .unwrap();
    assert_eq!(got, vals, "恒等转换必须逐位复现，差一个 ULP 都算失败");
}

#[test]
fn identity_conversion_cannot_truncate_its_source() {
    let dir = std::env::temp_dir().join("colm-convert-identity-alias");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let src = tiny_met(&dir, "Tair", &[280.0, 281.0]);
    let before = std::fs::read(&src).unwrap();

    assert!(super::identity(&src, &dir.join(".").join("tiny_Met.nc")).is_err());
    assert_eq!(std::fs::read(&src).unwrap(), before);
}

#[test]
fn a_renamed_and_rescaled_variable_lands_in_the_slot_with_the_canonical_name() {
    let dir = std::env::temp_dir().join("colm-convert-rename");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    // 用户的文件：变量叫 TA_F，单位是摄氏度
    let p = dir.join("user_Met.nc");
    {
        let mut f = netcdf::create(&p).unwrap();
        f.add_dimension("time", 2).unwrap();
        let mut t = f.add_variable::<f64>("time", &["time"]).unwrap();
        t.put_attribute("units", "seconds since 2008-01-01 00:00:00")
            .unwrap();
        t.put_values(&[0.0, 1800.0], netcdf::Extents::All).unwrap();
        let mut v = f.add_variable::<f64>("TA_F", &["time"]).unwrap();
        v.put_attribute("units", "degC").unwrap();
        v.put_values(&[0.0, 25.0], netcdf::Extents::All).unwrap();
    }

    let dst = dir.join("out_Met.nc");
    let plan = super::Plan {
        slots: vec![super::SlotPlan {
            index: 1,
            source_name: "TA_F".into(),
            source_units: "degC".into(),
            also_add: Vec::new(),
        }],
        heights: None,
    };
    super::convert(&p, &dst, &plan).expect("convert");

    let f = netcdf::open(&dst).unwrap();
    // 落地时用的是**规范名**（槽位的第一个候选名），不是用户的名字
    let got: Vec<f64> = f
        .variable("Tair")
        .unwrap()
        .get_values(netcdf::Extents::All)
        .unwrap();
    assert_eq!(got, vec![273.15, 298.15]);

    // **换算过的要标出来** —— 否则读文件的人以为那就是源数据里的值
    let note = f
        .variable("Tair")
        .unwrap()
        .attribute("source")
        .and_then(|a| a.value().ok());
    let note = match note {
        Some(netcdf::AttributeValue::Str(s)) => s,
        other => panic!("Tair 应当带一条 source 属性，得到 {other:?}"),
    };
    assert!(note.contains("TA_F"), "要说出原变量名：{note}");
    assert!(note.contains("degC"), "要说出原单位：{note}");
}

#[test]
fn conversion_preserves_global_timezone_and_gapfill_provenance() {
    let dir = std::env::temp_dir().join("colm-convert-global-attrs");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("source.nc");
    {
        let mut file = netcdf::create(&src).unwrap();
        file.add_attribute("time_shown_in", "UTC").unwrap();
        file.add_attribute("colm_gapfill_timezone_source", "manual_override")
            .unwrap();
        file.add_dimension("time", 2).unwrap();
        let mut time = file.add_variable::<f64>("time", &["time"]).unwrap();
        time.put_attribute("units", "seconds since 2008-01-01 00:00:00")
            .unwrap();
        time.put_values(&[0.0, 3600.0], netcdf::Extents::All)
            .unwrap();
        let mut tair = file.add_variable::<f64>("TA_F", &["time"]).unwrap();
        tair.put_attribute("units", "K").unwrap();
        tair.put_values(&[280.0, 281.0], netcdf::Extents::All)
            .unwrap();
        let mut qc = file
            .add_variable::<u8>("TA_F_gapfill_qc", &["time"])
            .unwrap();
        qc.put_attribute("flag_meanings", "observed interpolated")
            .unwrap();
        qc.put_values(&[0, 1], netcdf::Extents::All).unwrap();
        for field in ["method", "samples", "confidence"] {
            let mut trace = file
                .add_variable::<i32>(&format!("TA_F_gapfill_{field}"), &["time"])
                .unwrap();
            trace.put_attribute("long_name", field).unwrap();
            trace.put_values(&[0i32, 1], ..).unwrap();
        }
    }
    let dst = dir.join("converted.nc");
    let plan = super::Plan {
        slots: vec![super::SlotPlan {
            index: 1,
            source_name: "TA_F".into(),
            source_units: "K".into(),
            also_add: Vec::new(),
        }],
        heights: None,
    };
    super::convert(&src, &dst, &plan).unwrap();
    let stage = dir.join("stage.nc");
    super::stage_for_repair(&src, &stage, &plan).unwrap();
    for path in [&stage, &dst] {
        let file = netcdf::open(path).unwrap();
        let forcing = file.variable("Tair").unwrap();
        for field in ["method", "samples", "confidence"] {
            assert!(file.variable(&format!("TA_F_gapfill_{field}")).is_none());
            let trace = file.variable(&format!("Tair_gapfill_{field}")).unwrap();
            assert!(trace
                .dimensions()
                .iter()
                .map(|d| d.name())
                .eq(forcing.dimensions().iter().map(|d| d.name())));
            assert_eq!(trace.get_values::<i32, _>(..).unwrap(), [0, 1]);
            assert_eq!(
                super::string_attribute(&trace, "long_name")
                    .unwrap()
                    .as_deref(),
                Some(field)
            );
        }
    }
    {
        let mut file = netcdf::append(&src).unwrap();
        file.add_variable::<i32>("Tair_gapfill_method", &["time"])
            .unwrap();
    }
    let err = super::convert(&src, &dst, &plan).unwrap_err();
    assert!(err.to_string().contains("unrelated Tair_gapfill_method"));
    let output = netcdf::open(dst).unwrap();
    for name in ["time_shown_in", "colm_gapfill_timezone_source"] {
        assert!(
            output.attribute(name).is_some(),
            "global attribute {name} was lost"
        );
    }
    assert!(output.variable("TA_F_gapfill_qc").is_none());
    let flags = output.variable("Tair_gapfill_qc").unwrap();
    assert_eq!(flags.get_values::<u8, _>(..).unwrap(), [0, 1]);
    assert!(flags.attribute("flag_meanings").is_some());
    assert_eq!(
        format!(
            "{:?}",
            output.variable("Tair_gapfill_qc").unwrap().vartype()
        ),
        "Int(U8)",
        "gap-fill provenance must remain an integer flag variable"
    );
}

#[test]
fn two_sources_sum_into_one_slot_and_both_survive_in_the_output() {
    let dir = std::env::temp_dir().join("colm-convert-sum");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let p = dir.join("split_Met.nc");
    {
        let mut f = netcdf::create(&p).unwrap();
        f.add_dimension("time", 3).unwrap();
        let mut t = f.add_variable::<f64>("time", &["time"]).unwrap();
        t.put_attribute("units", "seconds since 2008-01-01 00:00:00")
            .unwrap();
        t.put_values(&[0.0, 1800.0, 3600.0], netcdf::Extents::All)
            .unwrap();
        for (n, vals) in [("Rainf", [1.0, 0.0, 2.0]), ("Snowf", [0.0, 3.0, 0.5])] {
            let mut v = f.add_variable::<f64>(n, &["time"]).unwrap();
            v.put_attribute("units", "kg/m2/s").unwrap();
            v.put_values(&vals, netcdf::Extents::All).unwrap();
        }
    }

    let dst = dir.join("out_Met.nc");
    let plan = super::Plan {
        slots: vec![super::SlotPlan {
            index: 4,
            source_name: "Rainf".into(),
            source_units: "kg/m2/s".into(),
            also_add: vec!["Snowf".into()],
        }],
        heights: None,
    };
    super::convert(&p, &dst, &plan).expect("convert");

    let f = netcdf::open(&dst).unwrap();

    // 合成的总降水进第 4 槽的规范名。1+0、0+3、2+0.5 都是二进制精确的，
    // 所以这里比得起字面量。
    let precip: Vec<f64> = f
        .variable("Precip")
        .unwrap()
        .get_values(netcdf::Extents::All)
        .unwrap();
    assert_eq!(precip, vec![1.0, 3.0, 2.5], "总降水应当是两者之和");

    // **两个源变量都要还在** —— 转换可以增加信息，不能减少信息
    let rain: Vec<f64> = f
        .variable("Rainf")
        .expect("Rainf 必须保留在产物里")
        .get_values(netcdf::Extents::All)
        .unwrap();
    let snow: Vec<f64> = f
        .variable("Snowf")
        .expect("Snowf 必须保留在产物里")
        .get_values(netcdf::Extents::All)
        .unwrap();
    assert_eq!(rain, vec![1.0, 0.0, 2.0]);
    assert_eq!(snow, vec![0.0, 3.0, 0.5]);

    // source 属性要说出它是合成的，以及 CoLM 会重新判相态
    let note = match f
        .variable("Precip")
        .unwrap()
        .attribute("source")
        .and_then(|a| a.value().ok())
    {
        Some(netcdf::AttributeValue::Str(s)) => s,
        other => panic!("Precip 应当带 source 属性，得到 {other:?}"),
    };
    assert!(note.contains("Rainf"), "要说出来源：{note}");
    assert!(note.contains("Snowf"), "要说出来源：{note}");
}

#[test]
fn a_kept_source_variable_does_not_lose_its_fill_value() {
    // **「转换可以增加信息，不能减少信息」也管属性。** `_FillValue` 是
    // `Float` 不是 `Str`，只搬字符串属性会把它丢在源文件里 —— 产物的
    // 读者就不知道哪个数代表缺测了。
    let dir = std::env::temp_dir().join("colm-convert-fill");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let p = dir.join("fill_Met.nc");
    {
        let mut f = netcdf::create(&p).unwrap();
        f.add_dimension("time", 2).unwrap();
        let mut time = f.add_variable::<f64>("time", &["time"]).unwrap();
        time.put_values(&[0.0, 1800.0], ..).unwrap();
        for (n, vals) in [("Rainf", [1.0, 2.0]), ("Snowf", [0.5, 0.25])] {
            let mut v = f.add_variable::<f64>(n, &["time"]).unwrap();
            v.put_attribute("units", "kg/m2/s").unwrap();
            v.put_attribute("_FillValue", -999.0_f64).unwrap();
            v.put_attribute("long_name", "rate").unwrap();
            v.put_values(&vals, netcdf::Extents::All).unwrap();
        }
    }

    let dst = dir.join("out_Met.nc");
    let plan = super::Plan {
        slots: vec![super::SlotPlan {
            index: 4,
            source_name: "Rainf".into(),
            source_units: "kg/m2/s".into(),
            also_add: vec!["Snowf".into()],
        }],
        heights: None,
    };
    super::convert(&p, &dst, &plan).expect("convert");

    let f = netcdf::open(&dst).unwrap();
    for n in ["Rainf", "Snowf"] {
        let v = f.variable(n).expect("源变量该保留");
        let fill = v
            .attribute_value("_FillValue")
            .and_then(|r| r.ok())
            .unwrap_or_else(|| panic!("{n} 丢了 _FillValue"));
        assert!(
            matches!(fill, netcdf::AttributeValue::Double(x) if x == -999.0),
            "{n} 的 _FillValue 应当原样保留，得到 {fill:?}"
        );
        // 字符串属性本来就搬得过去，一并守住别回退。
        assert!(v.attribute("long_name").is_some(), "{n} 丢了 long_name");
    }
}

#[test]
fn variables_the_slots_do_not_consume_are_carried_over() {
    // **CoLM 读的不止那八个槽位。** `reference_height_v/t/q` 是标量，
    // 不属于任何槽位，但 `met::summarize` 要读它们来填 forcing.nml 的
    // `DEF_forcing%HEIGHT_*`。转换时丢掉，它们就回落成 NaN 写进 namelist，
    // 而 CoLMDEBUG 内核的 RangeCheck 会直接 SIGILL —— 报出来的是
    // 「内核编进了 CoLMDEBUG」，看不出问题在强迫场少了三个标量。
    //
    // 规矩还是那条：**转换可以增加信息，不能减少信息。**
    let dir = std::env::temp_dir().join("colm-convert-carry");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let p = dir.join("carry_Met.nc");
    {
        let mut f = netcdf::create(&p).unwrap();
        f.add_dimension("time", 2).unwrap();
        f.add_dimension("x", 1).unwrap();
        let mut t = f.add_variable::<f64>("time", &["time"]).unwrap();
        t.put_attribute("units", "seconds since 2008-01-01 00:00:00")
            .unwrap();
        t.put_values(&[0.0, 1800.0], netcdf::Extents::All).unwrap();
        // 用户的名字，会被槽位消费掉
        let mut v = f.add_variable::<f64>("TA_F", &["time"]).unwrap();
        v.put_attribute("units", "K").unwrap();
        v.put_values(&[273.15, 274.15], netcdf::Extents::All)
            .unwrap();
        // 标量：不属于任何槽位，必须原样过去
        let mut h = f.add_variable::<f64>("reference_height_t", &[]).unwrap();
        h.put_attribute("units", "m").unwrap();
        h.put_values(&[6.0], netcdf::Extents::All).unwrap();
        // 一维辅助变量，同样不该丢
        let mut lat = f.add_variable::<f64>("latitude", &["x"]).unwrap();
        lat.put_values(&[44.5933], netcdf::Extents::All).unwrap();
    }

    let dst = dir.join("out_Met.nc");
    let plan = super::Plan {
        slots: vec![super::SlotPlan {
            index: 1,
            source_name: "TA_F".into(),
            source_units: "K".into(),
            also_add: Vec::new(),
        }],
        heights: None,
    };
    super::convert(&p, &dst, &plan).expect("convert");

    let f = netcdf::open(&dst).unwrap();
    let h: Vec<f64> = f
        .variable("reference_height_t")
        .expect("标量 reference_height_t 必须搬过去")
        .get_values(netcdf::Extents::All)
        .unwrap();
    assert_eq!(h, vec![6.0]);
    let lat: Vec<f64> = f
        .variable("latitude")
        .expect("latitude 必须搬过去")
        .get_values(netcdf::Extents::All)
        .unwrap();
    assert_eq!(lat, vec![44.5933]);

    // **被槽位消费掉的不重复搬。** `TA_F` 已经变成规范名 `Tair` 了，
    // 再留一份原名只会让人分不清哪个是准的。
    assert!(f.variable("Tair").is_some(), "槽位落地用规范名");
    assert!(
        f.variable("TA_F").is_none(),
        "TA_F 已经被槽位消费，不该再留一份"
    );
}

#[test]
fn conversion_refuses_a_stale_unit_from_the_plan() {
    let dir = std::env::temp_dir().join("colm-convert-unit-contract");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let src = tiny_met(&dir, "TA_F", &[0.0, 1.0]);
    {
        let mut file = netcdf::append(&src).unwrap();
        file.variable_mut("TA_F")
            .unwrap()
            .put_attribute("units", "degC")
            .unwrap();
    }
    let dst = dir.join("out.nc");
    let error = super::convert(
        &src,
        &dst,
        &super::Plan {
            slots: vec![super::SlotPlan {
                index: 1,
                source_name: "TA_F".into(),
                source_units: "K".into(),
                also_add: Vec::new(),
            }],
            heights: None,
        },
    )
    .unwrap_err();
    assert!(format!("{error:#}").contains("re-probe"));
}

#[test]
fn split_precipitation_is_converted_per_source_before_summing() {
    let dir = std::env::temp_dir().join("colm-convert-mixed-units");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let src = tiny_met(&dir, "Rainf", &[1.0, 1.0]);
    {
        let mut file = netcdf::append(&src).unwrap();
        file.variable_mut("Rainf")
            .unwrap()
            .put_attribute("units", "kg/m2/s")
            .unwrap();
        let mut snow = file.add_variable::<f64>("Snowf", &["time"]).unwrap();
        snow.put_attribute("units", "mm/hr").unwrap();
        snow.put_values(&[3600.0, 1800.0], netcdf::Extents::All)
            .unwrap();
    }
    let dst = dir.join("out.nc");
    super::convert(
        &src,
        &dst,
        &super::Plan {
            slots: vec![super::SlotPlan {
                index: 4,
                source_name: "Rainf".into(),
                source_units: "kg/m2/s".into(),
                also_add: vec!["Snowf".into()],
            }],
            heights: None,
        },
    )
    .unwrap();
    let output = netcdf::open(dst).unwrap();
    let values: Vec<f64> = output
        .variable("Precip")
        .unwrap()
        .get_values(netcdf::Extents::All)
        .unwrap();
    assert_eq!(values, vec![2.0, 1.5]);
}

#[test]
fn interval_precipitation_uses_the_file_cadence() {
    let dir = std::env::temp_dir().join("colm-convert-interval-units");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let src = tiny_met(&dir, "Rain", &[1.8, 3.6]);
    {
        let mut file = netcdf::append(&src).unwrap();
        file.variable_mut("Rain")
            .unwrap()
            .put_attribute("units", "mm")
            .unwrap();
    }
    let dst = dir.join("out.nc");
    super::convert(
        &src,
        &dst,
        &super::Plan {
            slots: vec![super::SlotPlan {
                index: 4,
                source_name: "Rain".into(),
                source_units: "mm".into(),
                also_add: Vec::new(),
            }],
            heights: None,
        },
    )
    .unwrap();
    let output = netcdf::open(dst).unwrap();
    let values: Vec<f64> = output
        .variable("Precip")
        .unwrap()
        .get_values(netcdf::Extents::All)
        .unwrap();
    assert!((values[0] - 0.001).abs() < 1e-12);
    assert!((values[1] - 0.002).abs() < 1e-12);
}

#[test]
fn ancillary_integer_variables_keep_their_netcdf_type() {
    let dir = std::env::temp_dir().join("colm-convert-ancillary-type");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let src = tiny_met(&dir, "TA_F", &[280.0, 281.0]);
    {
        let mut file = netcdf::append(&src).unwrap();
        file.variable_mut("TA_F")
            .unwrap()
            .put_attribute("units", "K")
            .unwrap();
        let mut qc = file.add_variable::<i16>("station_qc", &["time"]).unwrap();
        qc.put_values(&[0, 2], netcdf::Extents::All).unwrap();
    }
    let dst = dir.join("out.nc");
    super::convert(
        &src,
        &dst,
        &super::Plan {
            slots: vec![super::SlotPlan {
                index: 1,
                source_name: "TA_F".into(),
                source_units: "K".into(),
                also_add: Vec::new(),
            }],
            heights: None,
        },
    )
    .unwrap();
    let output = netcdf::open(dst).unwrap();
    assert_eq!(
        output.variable("station_qc").unwrap().vartype(),
        netcdf::types::NcVariableType::Int(netcdf::types::IntType::I16)
    );
}

#[test]
fn measurement_heights_must_be_positive() {
    assert!(super::parse_heights("10,2,0").is_err());
    assert!(super::parse_heights("10,-2,2").is_err());
    assert!(super::parse_heights("10,2,NaN").is_err());
}

#[test]
fn relative_humidity_can_supply_the_specific_humidity_slot() {
    let dir = std::env::temp_dir().join("colm-convert-relative-humidity");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let src = tiny_met(&dir, "Tair", &[293.15, 293.15]);
    {
        let mut file = netcdf::append(&src).unwrap();
        file.variable_mut("Tair")
            .unwrap()
            .put_attribute("units", "K")
            .unwrap();
        let mut rh = file.add_variable::<f64>("RH", &["time"]).unwrap();
        rh.put_attribute("units", "%").unwrap();
        rh.put_values(&[50.0, 60.0], netcdf::Extents::All).unwrap();
        let mut pressure = file.add_variable::<f64>("Psurf", &["time"]).unwrap();
        pressure.put_attribute("units", "Pa").unwrap();
        pressure
            .put_values(&[100_000.0, 100_000.0], netcdf::Extents::All)
            .unwrap();
    }
    let slots = [(1, "Tair", "K"), (2, "RH", "%"), (3, "Psurf", "Pa")]
        .into_iter()
        .map(|(index, name, units)| super::SlotPlan {
            index,
            source_name: name.into(),
            source_units: units.into(),
            also_add: Vec::new(),
        })
        .collect();
    let dst = dir.join("out.nc");
    super::convert(
        &src,
        &dst,
        &super::Plan {
            slots,
            heights: None,
        },
    )
    .unwrap();
    let output = netcdf::open(dst).unwrap();
    let humidity: Vec<f64> = output.variable("Qair").unwrap().get_values(..).unwrap();
    assert!(humidity[0] > 0.0 && humidity[0] < humidity[1]);
}

#[test]
fn invalid_derived_humidity_is_not_written_as_nan() {
    let dir = std::env::temp_dir().join("colm-convert-invalid-relative-humidity");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let src = tiny_met(&dir, "Tair", &[293.15, 293.15]);
    {
        let mut file = netcdf::append(&src).unwrap();
        file.variable_mut("Tair")
            .unwrap()
            .put_attribute("units", "K")
            .unwrap();
        let mut rh = file.add_variable::<f64>("RH", &["time"]).unwrap();
        rh.put_attribute("units", "%").unwrap();
        rh.put_values(&[150.0, 50.0], ..).unwrap();
        let mut pressure = file.add_variable::<f64>("Psurf", &["time"]).unwrap();
        pressure.put_attribute("units", "Pa").unwrap();
        pressure.put_values(&[100_000.0, 100_000.0], ..).unwrap();
    }
    let slots = [(1, "Tair", "K"), (2, "RH", "%"), (3, "Psurf", "Pa")]
        .into_iter()
        .map(|(index, name, units)| super::SlotPlan {
            index,
            source_name: name.into(),
            source_units: units.into(),
            also_add: Vec::new(),
        })
        .collect();
    let dst = dir.join("out.nc");
    let error = super::convert(
        &src,
        &dst,
        &super::Plan {
            slots,
            heights: None,
        },
    )
    .unwrap_err();
    assert!(format!("{error:#}").contains("non-finite"));
    assert!(
        !dst.exists(),
        "failed conversion must not leave a partial product"
    );
}

#[test]
fn declared_fill_values_must_be_repaired_before_conversion() {
    let dir = std::env::temp_dir().join("colm-convert-declared-fill");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let src = tiny_met(&dir, "TA", &[280.0, -9999.0]);
    {
        let mut file = netcdf::append(&src).unwrap();
        let mut variable = file.variable_mut("TA").unwrap();
        variable.put_attribute("units", "K").unwrap();
        variable
            .put_attribute("missing_value", -9999.0_f64)
            .unwrap();
    }
    let dst = dir.join("out.nc");
    let error = super::convert(
        &src,
        &dst,
        &super::Plan {
            slots: vec![super::SlotPlan {
                index: 1,
                source_name: "TA".into(),
                source_units: "K".into(),
                also_add: Vec::new(),
            }],
            heights: None,
        },
    )
    .unwrap_err();
    assert!(format!("{error:#}").contains("non-finite"), "{error:#}");
    assert!(!dst.exists());
}

#[test]
fn heights_given_by_hand_land_in_the_product() {
    // Urban-PLUMBER 的 21 个站都没有 reference_height_*，而 CoLM 要它们。
    // 界面上让人填，填了就要写进产物 —— **产物必须自包含**，不能只写
    // 进这一次的 forcing.nml，否则下次拿这份文件重建算例又是 NaN，
    // 而 NaN 的下场是 SIGILL。
    let dir = std::env::temp_dir().join("colm-convert-heights");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let p = dir.join("noheight_Met.nc");
    {
        let mut f = netcdf::create(&p).unwrap();
        f.add_dimension("time", 2).unwrap();
        let mut t = f.add_variable::<f64>("time", &["time"]).unwrap();
        t.put_attribute("units", "seconds since 2008-01-01 00:00:00")
            .unwrap();
        t.put_values(&[0.0, 1800.0], netcdf::Extents::All).unwrap();
        let mut v = f.add_variable::<f64>("Tair", &["time"]).unwrap();
        v.put_attribute("units", "K").unwrap();
        v.put_values(&[273.15, 274.15], netcdf::Extents::All)
            .unwrap();
    }

    let dst = dir.join("out_Met.nc");
    let plan = super::Plan {
        slots: vec![super::SlotPlan {
            index: 1,
            source_name: "Tair".into(),
            source_units: "K".into(),
            also_add: Vec::new(),
        }],
        heights: Some(super::Heights {
            v: 48.05,
            t: 48.05,
            q: 48.05,
        }),
    };
    super::convert(&p, &dst, &plan).expect("convert");

    let f = netcdf::open(&dst).unwrap();
    for (name, want) in [
        ("reference_height_v", 48.05),
        ("reference_height_t", 48.05),
        ("reference_height_q", 48.05),
    ] {
        let got: Vec<f64> = f
            .variable(name)
            .unwrap_or_else(|| panic!("{name} 该被写进产物"))
            .get_values(netcdf::Extents::All)
            .unwrap();
        assert_eq!(got, vec![want]);
    }
}

#[test]
fn heights_already_in_the_source_are_not_overwritten() {
    // **源文件说了的，界面不该覆盖。** PLUMBER2 的 90 个站都带着这三个
    // 标量，转换时原样搬（`191fea7` 那条规则），手填只在源文件没有时用。
    // 反过来会让「量出来的」被「填进去的」悄悄换掉。
    let dir = std::env::temp_dir().join("colm-convert-heights-keep");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let p = dir.join("hasheight_Met.nc");
    {
        let mut f = netcdf::create(&p).unwrap();
        f.add_dimension("time", 2).unwrap();
        let mut t = f.add_variable::<f64>("time", &["time"]).unwrap();
        t.put_attribute("units", "seconds since 2008-01-01 00:00:00")
            .unwrap();
        t.put_values(&[0.0, 1800.0], netcdf::Extents::All).unwrap();
        let mut v = f.add_variable::<f64>("Tair", &["time"]).unwrap();
        v.put_attribute("units", "K").unwrap();
        v.put_values(&[273.15, 274.15], netcdf::Extents::All)
            .unwrap();
        // 源文件量出来的高度：6.0
        let mut h = f.add_variable::<f64>("reference_height_t", &[]).unwrap();
        h.put_attribute("units", "m").unwrap();
        h.put_values(&[6.0], netcdf::Extents::All).unwrap();
    }

    let dst = dir.join("out_Met.nc");
    let plan = super::Plan {
        slots: vec![super::SlotPlan {
            index: 1,
            source_name: "Tair".into(),
            source_units: "K".into(),
            also_add: Vec::new(),
        }],
        // 界面填了 99，但源文件已经有 reference_height_t —— 不该被覆盖。
        heights: Some(super::Heights {
            v: 99.0,
            t: 99.0,
            q: 99.0,
        }),
    };
    super::convert(&p, &dst, &plan).expect("convert");

    let f = netcdf::open(&dst).unwrap();
    let got: Vec<f64> = f
        .variable("reference_height_t")
        .expect("源文件带着的要保留")
        .get_values(netcdf::Extents::All)
        .unwrap();
    assert_eq!(got, vec![6.0], "源文件量出来的高度不该被界面填的覆盖");
}

// parse_slot_spec / parse_heights 本来在 forcing-convert.rs 里各写一份。
// colm-cli 的 forcing-convert 子命令要同一套解析，所以抽出来共用——
// 放在这里而不是 slots_tests.rs：`SlotPlan`/`Heights` 是 convert.rs 里
// 的类型，让 slots.rs 反过来 `use crate::convert::SlotPlan` 会让本来
// 单向的依赖（convert -> slots）变成互相依赖，所以解析函数留在
// convert.rs，测试跟着放这里。

#[test]
fn a_slot_spec_parses_into_a_plan_entry() {
    let p = super::parse_slot_spec("4=Rainf:kg/m2/s+Snowf").expect("解析");
    assert_eq!(p.index, 4);
    assert_eq!(p.source_name, "Rainf");
    assert_eq!(p.source_units, "kg/m2/s");
    assert_eq!(p.also_add, vec!["Snowf".to_string()]);
}

#[test]
fn a_slot_spec_without_a_plus_has_nothing_to_add() {
    let p = super::parse_slot_spec("1=TA_F:degC").expect("解析");
    assert_eq!(p.index, 1);
    assert!(p.also_add.is_empty());
}

#[test]
fn slot_spec_rejects_empty_or_duplicate_also_add_entries() {
    for bad in [
        "4=Rainf:kg/m2/s+",
        "4=Rainf:kg/m2/s+Snowf+Snowf",
        "4=Snowf:kg/m2/s+Snowf",
    ] {
        let err = super::parse_slot_spec(bad).unwrap_err();
        let text = format!("{err:#}");
        assert!(
            text.contains("also_add") || text.contains("twice"),
            "{bad:?}: {text}"
        );
    }
}

#[test]
fn a_malformed_slot_spec_says_what_it_wanted() {
    // **报错要说出正确的形状**，不能只说「格式错误」——
    // 用户下一步要用的正是那个形状。
    for bad in ["4", "4=Rainf", "x=Rainf:mm/s"] {
        let e = super::parse_slot_spec(bad).unwrap_err().to_string();
        assert!(
            e.contains("N=name:units"),
            "{bad:?} 的报错要给出形状，得到：{e}"
        );
    }
}

#[test]
fn heights_parse_in_order() {
    let h = super::parse_heights("48.05,48.05,48.05").expect("解析");
    assert_eq!((h.v, h.t, h.q), (48.05, 48.05, 48.05));
}

#[test]
fn a_malformed_height_spec_says_what_it_wanted() {
    let e = super::parse_heights("1,2").unwrap_err().to_string();
    assert!(
        e.contains("three"),
        "数量不对的报错要说清楚要三个数，得到：{e}"
    );
}

#[test]
fn a_product_directory_that_does_not_exist_yet_is_created() {
    // **产物目录不存在时建出来，而不是报错。**
    //
    // 界面给的默认产物目录是 `~/CoLM-forcing`，第一次用必然不存在 ——
    // 而 `netcdf::create` 只建文件不建目录，于是「不用打字直接点转换」
    // 这条路径直接撞 `No such file or directory`。
    //
    // 真机验收才发现的：单测一直往 `std::env::temp_dir()` 写，那个目录
    // 永远存在。**测试用的路径太顺，就测不到路径本身的问题。**
    let root = std::env::temp_dir().join("colm-convert-mkdir");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();

    let p = root.join("src_Met.nc");
    {
        let mut f = netcdf::create(&p).unwrap();
        f.add_dimension("time", 2).unwrap();
        let mut t = f.add_variable::<f64>("time", &["time"]).unwrap();
        t.put_attribute("units", "seconds since 2008-01-01 00:00:00")
            .unwrap();
        t.put_values(&[0.0, 1800.0], netcdf::Extents::All).unwrap();
        let mut v = f.add_variable::<f64>("Tair", &["time"]).unwrap();
        v.put_attribute("units", "K").unwrap();
        v.put_values(&[273.15, 274.15], netcdf::Extents::All)
            .unwrap();
    }

    // 两层都不存在 —— 用户可能填一个从没建过的路径。
    let dst = root.join("never/made/out_Met.nc");
    let plan = super::Plan {
        slots: vec![super::SlotPlan {
            index: 1,
            source_name: "Tair".into(),
            source_units: "K".into(),
            also_add: Vec::new(),
        }],
        heights: None,
    };
    super::convert(&p, &dst, &plan).expect("产物目录该被建出来");
    assert!(dst.exists(), "产物没写出来");
}

#[test]
fn a_variable_listed_both_as_source_and_in_also_add_is_refused() {
    // **后端要独立拦住这个，不能只靠界面。**
    //
    // 界面上修过一次（`5d42291`：主变量换成原来的额外变量时清掉它），
    // 但那是唯一的防线 —— 而它防的正是界面自己的 bug。真机验收实测：
    // 拿修复前会产生的那份 payload（`4=Snowf:kg/m2/s+Snowf`）跑后端，
    // **Precip = 2× Snowf 精确，退出码 0，一句警告都没有**。
    //
    // 降水翻倍，模型跑得完，曲线照样是曲线。
    let dir = std::env::temp_dir().join("colm-convert-dup");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let p = dir.join("dup_Met.nc");
    {
        let mut f = netcdf::create(&p).unwrap();
        f.add_dimension("time", 2).unwrap();
        let mut t = f.add_variable::<f64>("time", &["time"]).unwrap();
        t.put_attribute("units", "seconds since 2008-01-01 00:00:00")
            .unwrap();
        t.put_values(&[0.0, 1800.0], netcdf::Extents::All).unwrap();
        let mut v = f.add_variable::<f64>("Snowf", &["time"]).unwrap();
        v.put_attribute("units", "kg/m2/s").unwrap();
        v.put_values(&[1.0, 2.0], netcdf::Extents::All).unwrap();
    }

    let plan = super::Plan {
        slots: vec![super::SlotPlan {
            index: 4,
            source_name: "Snowf".into(),
            source_units: "kg/m2/s".into(),
            also_add: vec!["Snowf".into()],
        }],
        heights: None,
    };
    let e = super::convert(&p, &dir.join("out.nc"), &plan).unwrap_err();
    let m = e.to_string();
    assert!(m.contains("Snowf"), "报错要点名那个变量：{m}");
    assert!(m.contains("twice"), "要说清楚后果是加了两次：{m}");
}

#[test]
fn programmatic_also_add_duplicates_are_refused_before_summing() {
    let dir = std::env::temp_dir().join("colm-convert-dup-extra");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let p = dir.join("dup_extra_Met.nc");
    {
        let mut f = netcdf::create(&p).unwrap();
        f.add_dimension("time", 2).unwrap();
        let mut t = f.add_variable::<f64>("time", &["time"]).unwrap();
        t.put_attribute("units", "seconds since 2008-01-01 00:00:00")
            .unwrap();
        t.put_values(&[0.0, 1800.0], netcdf::Extents::All).unwrap();
        for name in ["Rainf", "Snowf"] {
            let mut v = f.add_variable::<f64>(name, &["time"]).unwrap();
            v.put_attribute("units", "kg/m2/s").unwrap();
            v.put_values(&[1.0, 2.0], netcdf::Extents::All).unwrap();
        }
    }

    let plan = super::Plan {
        slots: vec![super::SlotPlan {
            index: 4,
            source_name: "Rainf".into(),
            source_units: "kg/m2/s".into(),
            also_add: vec!["Snowf".into(), "Snowf".into()],
        }],
        heights: None,
    };
    let e = super::convert(&p, &dir.join("out.nc"), &plan).unwrap_err();
    assert!(format!("{e:#}").contains("more than once"), "{e:#}");
}

#[test]
fn identity_failure_preserves_destination_and_hardlinks_preserve_source() {
    let dir = std::env::temp_dir().join(format!("colm-identity-safety-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let source = dir.join("source");
    let dest = dir.join("dest");
    std::fs::write(&source, b"original").unwrap();
    std::fs::hard_link(&source, &dest).unwrap();
    let _ = super::identity(&source, &dest);
    assert_eq!(std::fs::read(&source).unwrap(), b"original");
    assert_eq!(std::fs::read(&dest).unwrap(), b"original");
    assert!(super::identity(&dir.join("missing"), &dest).is_err());
    assert_eq!(std::fs::read(&dest).unwrap(), b"original");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
    std::fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
#[test]
fn identity_copy_preserves_private_source_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("colm-identity-private-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let source = dir.join("source");
    let output = dir.join("output");
    std::fs::write(&source, b"private forcing").unwrap();
    std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o600)).unwrap();
    super::identity(&source, &output).unwrap();
    assert_eq!(
        std::fs::metadata(output).unwrap().permissions().mode() & 0o777,
        0o600
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn conversion_checks_station_dimensions_and_packing_before_flattening() {
    let dir = std::env::temp_dir().join("colm-convert-shape");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let src = tiny_met(&dir, "TA", &[280.0, 281.0]);
    {
        let mut file = netcdf::append(&src).unwrap();
        file.add_dimension("station", 2).unwrap();
        file.add_dimension("point", 1).unwrap();
        file.add_variable::<f64>("wrong_axis", &["station"])
            .unwrap();
        file.add_variable::<f64>("grid", &["time", "station"])
            .unwrap();
        file.add_variable::<i16>("packed", &["time"])
            .unwrap()
            .put_attribute("scale_factor", 0.1)
            .unwrap();
        file.add_variable::<f64>("single", &["point", "time"])
            .unwrap()
            .put_values(&[280.0, 281.0], netcdf::Extents::All)
            .unwrap();
    }
    let dst = dir.join("out.nc");
    let run = |name: &str| {
        super::convert(
            &src,
            &dst,
            &super::Plan {
                slots: vec![super::parse_slot_spec(&format!("1={name}:K")).unwrap()],
                heights: None,
            },
        )
    };
    for name in ["wrong_axis", "grid", "packed"] {
        assert!(run(name).unwrap_err().to_string().contains(name));
        assert!(!dst.exists());
    }
    run("single").unwrap();
    {
        let mut file = netcdf::append(&src).unwrap();
        file.variable_mut("time")
            .unwrap()
            .put_attribute("add_offset", 1.0)
            .unwrap();
    }
    assert!(run("single")
        .unwrap_err()
        .to_string()
        .contains("time is packed"));
}

#[test]
fn selecting_only_wind_n_cannot_discard_the_eastward_component() {
    let dir = std::env::temp_dir().join(format!("colm-wind-pair-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = tiny_met(&dir, "Wind_N", &[4.0, 4.0]);
    let dst = dir.join("out.nc");
    let plan = super::Plan {
        slots: vec![super::parse_slot_spec("6=Wind_N:m/s").unwrap()],
        heights: None,
    };
    super::convert(&src, &dst, &plan).unwrap();
    let before = std::fs::read(&dst).unwrap();
    {
        let mut file = netcdf::append(&src).unwrap();
        file.add_variable::<f64>("Wind_E", &["time"])
            .unwrap()
            .put_values(&[3.0, 3.0], ..)
            .unwrap();
    }
    assert!(super::convert(&src, &dst, &plan)
        .unwrap_err()
        .to_string()
        .contains("Wind_N"));
    assert_eq!(std::fs::read(&dst).unwrap(), before);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn scalar_wind_cannot_be_mistaken_for_a_component() {
    let dir = std::env::temp_dir().join("colm-convert-scalar-wind");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let src = tiny_met(&dir, "WS", &[-1.0, 2.0]);
    let dst = dir.join("out.nc");
    let plan = super::Plan {
        slots: vec![super::parse_slot_spec("6=WS:m/s").unwrap()],
        heights: None,
    };
    assert!(super::convert(&src, &dst, &plan)
        .unwrap_err()
        .to_string()
        .contains("negative scalar"));
    {
        let mut file = netcdf::append(&src).unwrap();
        file.variable_mut("WS")
            .unwrap()
            .put_values(&[1.0, 2.0], ..)
            .unwrap();
    }
    super::convert(&src, &dst, &plan).unwrap();
    {
        let output = netcdf::open(&dst).unwrap();
        assert_eq!(
            output
                .variable("Wind_N")
                .unwrap()
                .get_values::<f64, _>(..)
                .unwrap(),
            [1.0, 2.0]
        );
        assert!(output.variable("Wind_E").is_none());
    }
    {
        let mut file = netcdf::append(&src).unwrap();
        file.add_variable::<f64>("Wind_E", &["time"]).unwrap();
        file.add_variable::<u8>("Wind_E_gapfill_qc", &["time"])
            .unwrap();
        file.add_variable::<i32>("Wind_E_gapfill_method", &["time"])
            .unwrap();
        file.add_variable::<u8>("Wind_N_gapfill_qc", &["time"])
            .unwrap();
        for name in [
            "eastward_wind",
            "northward_wind",
            "northward_wind_gapfill_qc",
            "northward_wind_gapfill_method",
            "northward_wind_gapfill_samples",
            "northward_wind_gapfill_confidence",
            "northward_wind_height",
        ] {
            file.add_variable::<f64>(name, &["time"]).unwrap();
        }
    }
    super::convert(&src, &dst, &plan).unwrap();
    let output = netcdf::open(&dst).unwrap();
    assert!(!output.variables().any(|v| v.name().starts_with("Wind_E")));
    assert!(output.variable("Wind_N_gapfill_qc").is_none());
    assert!(output.variable("eastward_wind").is_none());
    assert!(output.variable("northward_wind").is_none());
    assert!(!output
        .variables()
        .any(|v| v.name().starts_with("northward_wind_gapfill_")));
    assert!(output.variable("northward_wind_height").is_some());
}

#[test]
fn station_stage_preserves_missing_and_humidity_until_repair() {
    let dir = std::env::temp_dir().join(format!("colm-stage-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = tiny_met(&dir, "TA", &[20., -9999., 22.]);
    {
        let mut f = netcdf::append(&src).unwrap();
        f.add_attribute("time_shown_in", "UTC").unwrap();
        let mut t = f.variable_mut("time").unwrap();
        t.put_attribute("units", "hours since 2024-02-29 00:00:00")
            .unwrap();
        t.put_values(&[0., 0.5, 1.], ..).unwrap();
        let mut v = f.variable_mut("TA").unwrap();
        v.put_attribute("missing_value", -9999.0).unwrap();
        v.put_attribute("units", "degC").unwrap();
        for (name, units, values) in [("RH_F", "%", [50., 80., 50.]), ("PA", "kPa", [100.; 3])] {
            let mut v = f.add_variable::<f64>(name, &["time"]).unwrap();
            v.put_attribute("units", units).unwrap();
            v.put_values(&values, ..).unwrap();
        }
    }
    let before = std::fs::read(&src).unwrap();
    let plan = super::Plan {
        slots: [(1, "TA", "degC"), (2, "RH_F", "%"), (3, "PA", "kPa")]
            .into_iter()
            .map(|(index, name, units)| super::SlotPlan {
                index,
                source_name: name.into(),
                source_units: units.into(),
                also_add: vec![],
            })
            .collect(),
        heights: None,
    };
    let staged = dir.join("staged.nc");
    let dst = dir.join("repaired.nc");
    assert!(super::convert(&src, &staged, &plan).is_err());
    assert_eq!(crate::summarize(&src).unwrap().step_seconds, 1800.);
    super::stage_for_repair(&src, &staged, &plan).unwrap();
    assert!(crate::summarize(&staged)
        .unwrap()
        .time_units
        .starts_with("seconds since "));
    let repair = crate::RepairPlan {
        slots: (1..=3)
            .map(|index| crate::RepairSlot {
                index,
                source_name: crate::SLOTS[index - 1].candidates[0].into(),
                source_units: super::canonical_units(index).into(),
                also_add: vec![],
            })
            .collect(),
        short_gap_max: 1,
        manual_utc_offset: None,
        latitude: Some(30.),
        longitude: Some(120.),
        era5: None,
        adaptive: false,
        rain_reference: None,
        min_overlap: 1,
    };
    let report = crate::repair_file(&staged, &dst, &repair).unwrap();
    assert_eq!(report.unresolved(), 0);
    let file = netcdf::open(&dst).unwrap();
    let values = |name| {
        file.variable(name)
            .unwrap()
            .get_values::<f64, _>(..)
            .unwrap()
    };
    assert_eq!(values("Tair"), [293.15, 294.15, 295.15]);
    assert_eq!(values("Tair_gapfill_qc"), [0., 1., 0.]);
    assert_eq!(values("Qair_gapfill_qc"), [0., 4., 0.]);
    assert!((0.012..0.013).contains(&values("Qair")[1]));
    assert_eq!(file.variable("Tair").unwrap().dimensions().len(), 3);
    assert_eq!(std::fs::read(&src).unwrap(), before);
    drop(file);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn station_stage_masks_rejected_values_and_merges_source_quality() {
    let dir = std::env::temp_dir().join(format!("colm-rejected-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = tiny_met(&dir, "Rainf", &[0., 0., 0.]);
    {
        let mut f = netcdf::append(&src).unwrap();
        let mut snow = f.add_variable::<f64>("Snowf", &["time"]).unwrap();
        snow.put_attribute("units", "mm").unwrap();
        snow.put_values(&[0., 0.4, 0.], ..).unwrap();
        let mut flag = f
            .add_variable::<i16>("Snowf_gapfill_qc", &["time"])
            .unwrap();
        flag.put_values(&[5, 9, 0], ..).unwrap();
    }
    let dst = dir.join("stage.nc");
    let plan = super::Plan {
        slots: vec![super::SlotPlan {
            index: 4,
            source_name: "Rainf".into(),
            source_units: "mm".into(),
            also_add: vec!["Snowf".into()],
        }],
        heights: None,
    };
    super::stage_for_repair(&src, &dst, &plan).unwrap();
    let staged = netcdf::open(&dst).unwrap();
    let flags = staged
        .variable("Precip_gapfill_qc")
        .unwrap()
        .get_values::<u8, _>(..)
        .unwrap();
    assert_eq!(flags, [5, 9, 0]);
    assert!(staged
        .variable("Precip")
        .unwrap()
        .get_values::<f64, _>(..)
        .unwrap()[1]
        .is_nan());
    drop(staged);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn staging_custom_humidity_distinguishes_fraction_from_dimensionless_specific_humidity() {
    let dir = std::env::temp_dir().join(format!("colm-stage-custom-rh-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = tiny_met(&dir, "Tair", &[293.15; 3]);
    let dst = dir.join("staged.nc");
    {
        let mut f = netcdf::append(&src).unwrap();
        for (name, unit, values) in [
            ("Humidity", "1", [0.05, 0.06, 0.07]),
            ("Psurf", "Pa", [100000.; 3]),
        ] {
            let mut v = f.add_variable::<f64>(name, &["time"]).unwrap();
            v.put_attribute("units", unit).unwrap();
            v.put_values(&values, ..).unwrap();
        }
        f.add_variable::<u8>("Humidity_gapfill_qc", &["time"])
            .unwrap()
            .put_values(&[0u8, 5, 9], ..)
            .unwrap();
    }
    let mut plan = super::Plan {
        slots: [(1, "Tair", "K"), (2, "Humidity", "1"), (3, "Psurf", "Pa")]
            .into_iter()
            .map(|(index, name, units)| super::SlotPlan {
                index,
                source_name: name.into(),
                source_units: units.into(),
                also_add: vec![],
            })
            .collect(),
        heights: None,
    };
    super::stage_for_repair(&src, &dst, &plan).unwrap();
    {
        let file = netcdf::open(&dst).unwrap();
        assert!(file.variable("RH").is_none());
        assert_eq!(
            file.variable("Qair")
                .unwrap()
                .get_values::<f64, _>(..)
                .unwrap()[0],
            0.05
        );
    }
    let dst = dir.join("selected.nc");
    plan.slots[1].source_units = "%".into();
    assert!(super::stage_for_repair(&src, &dst, &plan).is_err());
    plan.slots[1].source_units = "fraction".into();
    super::stage_for_repair(&src, &dst, &plan).unwrap();
    let file = netcdf::open(&dst).unwrap();
    let q = file
        .variable("Qair")
        .unwrap()
        .get_values::<f64, _>(..)
        .unwrap();
    let rh = file
        .variable("RH")
        .unwrap()
        .get_values::<f64, _>(..)
        .unwrap();
    assert_eq!(rh[0], 0.05);
    assert!(rh[1].is_nan() && q[1].is_finite());
    assert_eq!(
        file.variable("RH_gapfill_qc")
            .unwrap()
            .get_values::<u8, _>(..)
            .unwrap(),
        [0, 5, 9]
    );
    assert!(rh[2].is_nan() && q[2].is_nan());
    assert!((q[0] - 0.000727).abs() < 1e-6);
    assert_eq!(
        file.variable("Qair_gapfill_qc")
            .unwrap()
            .get_values::<u8, _>(..)
            .unwrap(),
        [0, 5, 9]
    );
    drop(file);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn point_humidity_fallback_masks_upstream_and_survives_restaging() {
    let dir = std::env::temp_dir().join(format!("colm-humidity-fallback-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = tiny_met(&dir, "Qair", &[0.01, f64::NAN, 0.008]);
    {
        let mut f = netcdf::append(&src).unwrap();
        let mut v = f.add_variable::<f64>("tower_rh", &["time"]).unwrap();
        v.put_attribute("units", "%").unwrap();
        v.put_values(&[50., 72., 65.], ..).unwrap();
        f.add_variable::<u8>("tower_rh_gapfill_qc", &["time"])
            .unwrap()
            .put_values(&[5u8, 0, 9], ..)
            .unwrap();
        let mut packed = f.add_variable::<i16>("RH", &["time"]).unwrap();
        packed.put_attribute("scale_factor", 0.01).unwrap();
        f.add_variable::<f64>("VPD_F", &["time"])
            .unwrap()
            .put_values(&[1., 2., 3.], ..)
            .unwrap();
        f.add_variable::<i16>("VPD_F_QC", &["time"])
            .unwrap()
            .put_values(&[1i16, 0, 2], ..)
            .unwrap();
    }
    let plan = super::Plan {
        slots: vec![super::SlotPlan {
            index: 2,
            source_name: "Qair".into(),
            source_units: "kg/kg".into(),
            also_add: vec![],
        }],
        heights: None,
    };
    let dst = dir.join("stage.nc");
    let stage = |name: &str, units: &str| {
        super::stage_for_repair_with_fallback(&src, &dst, &plan, Some((name, units)))
    };
    for (name, unit) in [
        ("time", "%"),
        ("Qair", "%"),
        ("tower_rh", "fraction"),
        ("RH", "%"),
    ] {
        assert!(stage(name, unit).is_err());
        assert!(!dst.exists());
    }
    let vpd = dir.join("vpd.nc");
    super::stage_for_repair_with_fallback(&src, &vpd, &plan, Some(("VPD_F", "hPa"))).unwrap();
    let data = netcdf::open(&vpd)
        .unwrap()
        .variable("aux_VPD")
        .unwrap()
        .get_values::<f64, _>(..)
        .unwrap();
    assert!(data[0].is_nan() && data[2].is_nan());
    assert_eq!(data[1], 2.);
    stage("tower_rh", "%").unwrap();
    let next = dir.join("next.nc");
    super::stage_for_repair(&dst, &next, &plan).unwrap();
    let file = netcdf::open(&next).unwrap();
    let q = file.variable("Qair").unwrap();
    assert_eq!(
        super::string_attribute(&q, "gapfill_humidity_fallback")
            .unwrap()
            .as_deref(),
        Some("aux_RH")
    );
    assert!(q.attribute("tabular_humidity_source").is_none());
    let x = q.get_values::<f64, _>(..).unwrap();
    assert_eq!([x[0], x[2]], [0.01, 0.008]);
    assert!(x[1].is_nan());
    let aux = file.variable("aux_RH").unwrap();
    assert_eq!(
        super::string_attribute(&aux, "source").unwrap().as_deref(),
        Some("tower_rh")
    );
    let rh = aux.get_values::<f64, _>(..).unwrap();
    assert!(rh[0].is_nan() && rh[2].is_nan());
    assert_eq!(rh[1], 72.);
    assert_eq!(
        file.variable("tower_rh")
            .unwrap()
            .get_values::<f64, _>(..)
            .unwrap(),
        [50., 72., 65.]
    );
    drop(file);
    assert!(super::stage_for_repair_with_fallback(
        &dst,
        &dir.join("duplicate.nc"),
        &plan,
        Some(("tower_rh", "%"))
    )
    .is_err());
    for (input, name, unit, origin, expected) in [
        (&dst, "aux_RH", "%", "tower_rh", 72.),
        (&vpd, "aux_VPD", "hPa", "VPD_F", 2.),
    ] {
        let off = dir.join(format!("off-{name}.nc"));
        super::stage_for_station_import(input, &off, &plan, None).unwrap();
        let f = netcdf::open(&off).unwrap();
        let q = f.variable("Qair").unwrap();
        assert!(q.attribute("gapfill_humidity_fallback").is_none());
        assert!(q.get_values::<f64, _>(..).unwrap()[1].is_nan());
        assert!(f.variable(name).is_some());
        drop(f);

        let on = dir.join(format!("on-{name}.nc"));
        assert!(super::stage_for_station_import(input, &on, &plan, Some((name, "kg/kg"))).is_err());
        assert!(!on.exists());
        super::stage_for_station_import(input, &on, &plan, Some((name, unit))).unwrap();
        let f = netcdf::open(&on).unwrap();
        assert_eq!(
            super::string_attribute(&f.variable("Qair").unwrap(), "gapfill_humidity_fallback")
                .unwrap()
                .as_deref(),
            Some(name)
        );
        let aux = f.variable(name).unwrap();
        assert_eq!(
            super::string_attribute(&aux, "source").unwrap().as_deref(),
            Some(origin)
        );
        let values = aux.get_values::<f64, _>(..).unwrap();
        assert!(values[0].is_nan() && values[2].is_nan());
        assert_eq!(values[1], expected);
        assert!(super::stage_for_station_import(input, &on, &plan, None).is_err());
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn station_stage_tracks_fullset_and_paired_humidity_quality() {
    let dir = std::env::temp_dir().join(format!("colm-fullset-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = tiny_met(&dir, "TA_F", &[293.15; 3]);
    {
        let mut f = netcdf::append(&src).unwrap();
        f.variable_mut("TA_F")
            .unwrap()
            .put_attribute("units", "K")
            .unwrap();
        for (name, units, value) in [
            ("VPD_F", "hPa", 7.),
            ("PA_F", "hPa", 1000.),
            ("Wind", "m/s", 2.),
        ] {
            let mut v = f.add_variable::<f64>(name, &["time"]).unwrap();
            v.put_attribute("units", units).unwrap();
            v.put_values(&[value; 3], ..).unwrap();
        }
        for (name, flags) in [
            ("TA_F_QC", [0, 1, 0]),
            ("VPD_F_QC", [2, 0, 0]),
            ("PA_F_QC", [0, 0, 2]),
            ("Wind_QC", [8; 3]),
        ] {
            f.add_variable::<i32>(name, &["time"])
                .unwrap()
                .put_values(&flags, ..)
                .unwrap();
        }
    }
    let mut plan = super::Plan {
        slots: [
            (1, "TA_F", "K"),
            (2, "VPD_F", "hPa"),
            (3, "PA_F", "hPa"),
            (6, "Wind", "m/s"),
        ]
        .into_iter()
        .map(|(index, name, units)| super::SlotPlan {
            index,
            source_name: name.into(),
            source_units: units.into(),
            also_add: vec![],
        })
        .collect(),
        heights: None,
    };
    let dst = dir.join("stage.nc");
    let check = |plan: &super::Plan, pressure, humidity| {
        super::stage_for_repair(&src, &dst, plan).unwrap();
        let staged = netcdf::open(&dst).unwrap();
        let flags = |name: &str| {
            staged
                .variable(name)
                .unwrap()
                .get_values::<u8, _>(..)
                .unwrap()
        };
        assert_eq!(flags("Tair_gapfill_qc"), [0, 5, 0]);
        assert_eq!(flags("Psurf_gapfill_qc"), pressure);
        assert_eq!(flags("Qair_gapfill_qc"), humidity);
        assert_eq!(flags("VPD_gapfill_qc"), [5, 0, 0]);
        let vpd = staged
            .variable("VPD")
            .unwrap()
            .get_values::<f64, _>(..)
            .unwrap();
        assert!(vpd[0].is_nan());
        assert!(vpd[1].is_finite() && vpd[2].is_finite());
        assert!(staged.variable("Wind_gapfill_qc").is_none());
        drop(staged);
        std::fs::remove_file(&dst).unwrap();
    };
    check(&plan, [0, 0, 5], [5, 4, 4]);
    {
        let mut f = netcdf::append(&src).unwrap();
        for (name, flags) in [
            ("TA_F_gapfill_qc", [0, 5, 0]),
            ("VPD_F_gapfill_qc", [5, 0, 0]),
            ("PA_F_gapfill_qc", [0; 3]),
        ] {
            f.add_variable::<i32>(name, &["time"])
                .unwrap()
                .put_values(&flags, ..)
                .unwrap();
        }
    }
    check(&plan, [0; 3], [5, 4, 0]);
    plan.slots[0].source_units = "k".into();
    plan.slots[2].source_units = "mbar".into();
    check(&plan, [0; 3], [5, 4, 0]);
    plan.slots[2].source_units = "kPa".into();
    assert!(super::stage_for_repair(&src, &dst, &plan).is_err());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn station_stage_limits_fullset_flags_to_known_codes_and_cadences() {
    let dir = std::env::temp_dir().join(format!("colm-fullset-cadence-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = tiny_met(&dir, "Rainf", &[0.; 3]);
    {
        let mut f = netcdf::append(&src).unwrap();
        let mut extra = f.add_variable::<f64>("P_F", &["time"]).unwrap();
        extra.put_attribute("units", "mm").unwrap();
        extra.put_attribute("missing_value", -99.).unwrap();
        extra.put_values(&[0., 0.5, -99.], ..).unwrap();
        let mut flags = f.add_variable::<i32>("P_F_QC", &["time"]).unwrap();
        flags.put_attribute("missing_value", -99).unwrap();
        flags.put_values(&[0, 2, -99], ..).unwrap();
    }
    let dst = dir.join("stage.nc");
    let plan = super::Plan {
        slots: vec![super::SlotPlan {
            index: 4,
            source_name: "Rainf".into(),
            source_units: "mm".into(),
            also_add: vec!["P_F".into()],
        }],
        heights: None,
    };
    super::stage_for_repair(&src, &dst, &plan).unwrap();
    let staged = netcdf::open(&dst).unwrap();
    assert_eq!(
        staged
            .variable("Precip_gapfill_qc")
            .unwrap()
            .get_values::<u8, _>(..)
            .unwrap(),
        [0, 5, 9]
    );
    drop(staged);
    std::fs::remove_file(&dst).unwrap();
    {
        let mut f = netcdf::append(&src).unwrap();
        f.variable_mut("P_F_QC")
            .unwrap()
            .put_values(&[1, 2, -99], ..)
            .unwrap();
    }
    let err = super::stage_for_repair(&src, &dst, &plan).unwrap_err();
    assert!(err
        .to_string()
        .contains("invalid gap-fill QC code 1 for P_F"));
    {
        let mut f = netcdf::append(&src).unwrap();
        f.variable_mut("time")
            .unwrap()
            .put_values(&[0., 900., 1800.], ..)
            .unwrap();
    }
    super::stage_for_repair(&src, &dst, &plan).unwrap();
    assert!(netcdf::open(&dst)
        .unwrap()
        .variable("Precip_gapfill_qc")
        .is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn unsupported_calendar_is_rejected_in_probe_and_publish() {
    let dir = std::env::temp_dir().join("colm-convert-calendar");
    std::fs::create_dir_all(&dir).unwrap();
    let src = tiny_met(&dir, "Tair", &[280., 281.]);
    let plan = super::Plan {
        slots: vec![super::SlotPlan {
            index: 1,
            source_name: "Tair".into(),
            source_units: "K".into(),
            also_add: vec![],
        }],
        heights: None,
    };
    for calendar in ["noleap", "365_day", "360_day"] {
        netcdf::append(&src)
            .unwrap()
            .variable_mut("time")
            .unwrap()
            .put_attribute("calendar", calendar)
            .unwrap();
        assert!(crate::met::summarize(&src)
            .unwrap_err()
            .to_string()
            .contains("unsupported CF calendar"));
        assert!(super::convert(&src, &dir.join("out.nc"), &plan)
            .unwrap_err()
            .to_string()
            .contains("unsupported CF calendar"));
    }
}
