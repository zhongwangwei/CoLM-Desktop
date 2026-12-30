//! 单位换算。
//!
//! **认识的才换，不认识的报错。** 放行一个不认识的单位，模型会拿着量纲
//! 错误的数跑完，而界面上什么都看不出来 —— 那正是这个项目反复要避免的
//! 「跑得完却给出错误结果」。
//!
//! 换算表按 `(from, to)` 精确匹配。温度与气压别名只在相应量纲内归一化。

use anyhow::{bail, Context, Result};

/// `(from, to, scale, offset)`：`out = in * scale + offset`
const TABLE: &[(&str, &str, f64, f64)] = &[
    // 温度
    ("degC", "K", 1.0, 273.15),
    // 气压
    ("hPa", "Pa", 100.0, 0.0),
    ("bar", "Pa", 100000., 0.0),
    ("atm", "Pa", 101325., 0.0),
    // Conventional mmHg, NIST SP 811 Appendix B.8.
    ("mmHg", "Pa", 133.3224, 0.0),
    ("kPa", "Pa", 1000.0, 0.0),
    // 降水：**CoLM 用 `kg/m2/s`**。实测 PLUMBER2 的 90 个站与
    // Urban-PLUMBER 的 21 个站全是它，黄金回归那条直读路径上 CoLM
    // 拿到的也是它。数值上等同 `mm/s`（水的密度 1000 kg/m3，
    // 1 kg/m2 就是 1 mm 水深），但**单位属性要跟直读那条路一致** ——
    // CoLM 不检查单位，标错不报错，只会让人以为转换产物和直读的是两种量。
    ("mm/hr", "kg/m2/s", 1.0 / 3600.0, 0.0),
    ("mm/h", "kg/m2/s", 1.0 / 3600.0, 0.0),
    ("mm/day", "kg/m2/s", 1.0 / 86400.0, 0.0),
    ("mm h-1", "kg/m2/s", 1.0 / 3600.0, 0.0),
    ("mm d-1", "kg/m2/s", 1.0 / 86400.0, 0.0),
    ("mm/s", "kg/m2/s", 1.0, 0.0),
    ("kg m-2 s-1", "kg/m2/s", 1.0, 0.0),
    ("kg m^-2 s^-1", "kg/m2/s", 1.0, 0.0),
    ("kg m**-2 s**-1", "kg/m2/s", 1.0, 0.0),
    // 以 `mm/s` 为目标的几条留着：用户可能明确要一份 mm/s 的产物。
    // 表是精确匹配的，多几条不冲突。
    ("mm/hr", "mm/s", 1.0 / 3600.0, 0.0),
    ("mm/h", "mm/s", 1.0 / 3600.0, 0.0),
    ("mm/day", "mm/s", 1.0 / 86400.0, 0.0),
    // 比湿：无量纲与 g/kg
    ("g/kg", "kg/kg", 0.001, 0.0),
    ("g kg-1", "kg/kg", 0.001, 0.0),
    ("g kg^-1", "kg/kg", 0.001, 0.0),
    ("g kg**-1", "kg/kg", 0.001, 0.0),
    ("kg kg**-1", "kg/kg", 1.0, 0.0),
    ("1", "kg/kg", 1.0, 0.0),
    ("kg kg-1", "kg/kg", 1.0, 0.0),
    ("kg kg^-1", "kg/kg", 1.0, 0.0),
    // CF 常见的空格/指数写法。
    ("m s-1", "m/s", 1.0, 0.0),
    ("m s^-1", "m/s", 1.0, 0.0),
    ("m s**-1", "m/s", 1.0, 0.0),
    ("W m-2", "W/m2", 1.0, 0.0),
    ("W m^-2", "W/m2", 1.0, 0.0),
    ("W m**-2", "W/m2", 1.0, 0.0),
    ("W/m^2", "W/m2", 1.0, 0.0),
    ("W/m²", "W/m2", 1.0, 0.0),
    // 观测评估的规范单位是**纯 ASCII**（`EvaluationVariable::canonical_units`），
    // 这样同名换算走「原样返回」分支、导出文件里也不会混着上标字符。
    // kW/m² 是通量站导出与研究表里最常见的写法：漏掉它会把 0.1 直接当
    // 0.1 W/m² 用 —— 数值差 1000 倍而界面完全看不出来。
    ("kW/m2", "W/m2", 1000.0, 0.0),
    ("kW/m^2", "W/m2", 1000.0, 0.0),
    ("kW/m²", "W/m2", 1000.0, 0.0),
    ("kW m-2", "W/m2", 1000.0, 0.0),
    ("kW m^-2", "W/m2", 1000.0, 0.0),
    ("kW m**-2", "W/m2", 1000.0, 0.0),
    // 碳通量：FLUXNET/PLUMBER2 用 µmol，CF 还常见空格指数写法；
    // 两种希腊 mu（µ U+00B5 micro sign 与 μ U+03BC）在不同导出器里都见过。
    ("µmol/m²/s", "umol/m2/s", 1.0, 0.0),
    ("μmol/m²/s", "umol/m2/s", 1.0, 0.0),
    ("umol/m²/s", "umol/m2/s", 1.0, 0.0),
    ("µmol/m2/s", "umol/m2/s", 1.0, 0.0),
    ("μmol/m2/s", "umol/m2/s", 1.0, 0.0),
    ("umol/m^2/s", "umol/m2/s", 1.0, 0.0),
    ("µmol/m^2/s", "umol/m2/s", 1.0, 0.0),
    ("umol m-2 s-1", "umol/m2/s", 1.0, 0.0),
    ("µmol m-2 s-1", "umol/m2/s", 1.0, 0.0),
    ("umol m^-2 s^-1", "umol/m2/s", 1.0, 0.0),
    ("µmol m^-2 s^-1", "umol/m2/s", 1.0, 0.0),
    ("umol m**-2 s**-1", "umol/m2/s", 1.0, 0.0),
    // 带 CO2 物种前缀的碳通量：FLUXNET-CH4 的 GPP/NEE/Resp 写
    // `umol CO2 m-2 s-1`。规范目标仍是 `umol/m2/s` —— 评估表里
    // GPP/NEE/Resp 本来就定义为 CO2 通量，目标单位物种无关（见
    // colm-hist::obs 的 EvaluationVariable）。缺这几条，AT-Neu 内置
    // 示例的观测评估会整页失败（实测 2026-11-12）。
    ("umol CO2 m-2 s-1", "umol/m2/s", 1.0, 0.0),
    ("µmol CO2 m-2 s-1", "umol/m2/s", 1.0, 0.0),
    ("μmol CO2 m-2 s-1", "umol/m2/s", 1.0, 0.0),
    ("umol CO2 m^-2 s^-1", "umol/m2/s", 1.0, 0.0),
    ("µmol CO2 m^-2 s^-1", "umol/m2/s", 1.0, 0.0),
    ("μmol CO2 m^-2 s^-1", "umol/m2/s", 1.0, 0.0),
    ("umol CO2 m**-2 s**-1", "umol/m2/s", 1.0, 0.0),
    ("umol CO2/m2/s", "umol/m2/s", 1.0, 0.0),
    ("umol CO2/m^2/s", "umol/m2/s", 1.0, 0.0),
    ("umol CO2/m²/s", "umol/m2/s", 1.0, 0.0),
    // 甲烷通量：FLUXNET-CH4 的规范量是 nmol CH4/m²/s，写法定尺标明 CH4。
    // **不收录裸 `nmol m-2 s-1`**：单看单位无法确认摩尔数指的是甲烷，
    // 与「认识才换」的规则一致。
    ("nmol CH₄/m²/s", "nmol CH4/m2/s", 1.0, 0.0),
    ("nmol CH4/m²/s", "nmol CH4/m2/s", 1.0, 0.0),
    ("nmol CH₄/m2/s", "nmol CH4/m2/s", 1.0, 0.0),
    ("nmol CH4/m^2/s", "nmol CH4/m2/s", 1.0, 0.0),
    ("nmol CH₄/m^2/s", "nmol CH4/m2/s", 1.0, 0.0),
    ("nmol CH4 m-2 s-1", "nmol CH4/m2/s", 1.0, 0.0),
    ("nmol CH₄ m-2 s-1", "nmol CH4/m2/s", 1.0, 0.0),
    ("nmol CH4 m^-2 s^-1", "nmol CH4/m2/s", 1.0, 0.0),
    ("nmol CH₄ m^-2 s^-1", "nmol CH4/m2/s", 1.0, 0.0),
];

pub(crate) fn pressure_unit(unit: &str) -> Option<&'static str> {
    match unit.trim() {
        "Pa" | "pa" | "PA" | "帕" | "帕斯卡" => Some("Pa"),
        "hPa" | "hpa" | "HPA" | "HPa" | "mb" | "mbar" | "millibar" | "百帕" | "毫巴" => {
            Some("hPa")
        }
        "kPa" | "kpa" | "KPA" | "KPa" | "千帕" => Some("kPa"),
        "bar" | "巴" => Some("bar"),
        "atm" | "标准大气压" => Some("atm"),
        "mmHg" | "mmhg" | "mm Hg" | "毫米汞柱" => Some("mmHg"),
        _ => None,
    }
}

fn temperature_unit(unit: &str) -> &str {
    match unit.trim() {
        "k" | "K" | "kelvin" | "Kelvin" | "KELVIN" | "开尔文" => "K",
        "C" | "c" | "°C" | "°c" | "℃" | "degC" | "degc" | "celsius" | "Celsius"
        | "degree_Celsius" | "摄氏度" => "degC",
        _ => unit,
    }
}

/// 把 `values` 从 `from` 换算成 `to`。
///
/// `from == to` 时**原样返回**，不做 `* 1.0 + 0.0` —— 那会让
/// 非规格化的浮点值发生变化，而这条管道的地基正是逐位复现。
pub fn convert_units(from: &str, to: &str, values: &[f64]) -> Result<Vec<f64>> {
    convert_units_with_step(from, to, values, None)
}

/// Convert units that may represent an amount accumulated over one source
/// record. Bare `mm`/`kg m-2` are common tower exports; their rate is defined
/// only together with the actual record cadence.
pub fn convert_units_with_step(
    from: &str,
    to: &str,
    values: &[f64],
    step_seconds: Option<f64>,
) -> Result<Vec<f64>> {
    let from = match to {
        "K" => temperature_unit(from),
        "Pa" => pressure_unit(from).unwrap_or(from),
        _ => from,
    };
    if from == to {
        return Ok(values.to_vec());
    }
    if to == "kg/m2/s"
        && matches!(
            from.trim(),
            "mm" | "kg/m2" | "kg m-2" | "kg m^-2" | "kg m**-2"
        )
    {
        let step = step_seconds
            .filter(|step| step.is_finite() && *step > 0.0)
            .context(
                "an interval-accumulated precipitation unit needs a positive source time step",
            )?;
        return Ok(values.iter().map(|value| value / step).collect());
    }
    match TABLE.iter().find(|(f, t, _, _)| *f == from && *t == to) {
        // **恒等换算走原样返回。** `kg/m2/s` 与 `mm/s` 是同一个量的两个
        // 名字，scale=1 offset=0。走乘加会把 `-0.0` 变成 `0.0` ——
        // 名字变了，数不能变。
        Some((_, _, s, o)) if *s == 1.0 && *o == 0.0 => Ok(values.to_vec()),
        Some((_, _, scale, offset)) => Ok(values.iter().map(|v| v * scale + offset).collect()),
        None => bail!(
            "no known conversion from {from:?} to {to:?}; \
             add it to units::TABLE or fix the unit attribute in the source file"
        ),
    }
}

/// Auxiliary humidity can fill gaps in direct Qair, never replace it or be added to it.
pub(crate) fn humidity_fallback_name(
    primary_name: &str,
    primary_units: &str,
    name: &str,
    units: &str,
) -> Result<&'static str> {
    if name.trim().is_empty()
        || name == primary_name
        || humidity_input_kind(primary_name, primary_units) != (false, false)
    {
        bail!(
            "humidity fallback requires direct specific humidity and a separate RH or VPD column"
        );
    }
    convert_units(primary_units, "kg/kg", &[])
        .context("humidity fallback needs specific humidity as the primary variable")?;
    let aux = match humidity_input_kind(name, units) {
        (true, _) => "aux_RH",
        (_, true) => "aux_VPD",
        _ => bail!("humidity fallback {name:?} must contain RH or VPD"),
    };
    humidity_to_specific(name, units, &[], &[], &[])?;
    Ok(aux)
}

/// Convert relative humidity or vapour-pressure deficit to CoLM specific
/// humidity. Temperature and pressure must already be in K and Pa.
pub fn humidity_to_specific(
    source_name: &str,
    source_units: &str,
    values: &[f64],
    temperature: &[f64],
    pressure: &[f64],
) -> Result<Option<Vec<f64>>> {
    if values.len() != temperature.len() || values.len() != pressure.len() {
        bail!("humidity, temperature, and pressure series must have the same length");
    }
    let (relative, deficit) = humidity_input_kind(source_name, source_units);
    if !relative && !deficit {
        return Ok(None);
    }
    let scale = if relative {
        match source_units.trim() {
            "%" | "％" | "百分比" | "percent" | "percentage" => 100.0,
            "1" | "fraction" => 1.0,
            other => bail!("relative humidity unit {other:?} is not % or a 0..1 fraction"),
        }
    } else {
        convert_units(source_units, "Pa", &[1.0])?[0]
    };
    Ok(Some(
        values
            .iter()
            .zip(temperature)
            .zip(pressure)
            .map(|((&raw, temperature), pressure)| {
                if !raw.is_finite() || !temperature.is_finite() || !pressure.is_finite() {
                    return f64::NAN;
                }
                let saturation =
                    611.2 * (17.67 * (temperature - 273.15) / (temperature - 29.65)).exp();
                let vapour = if relative {
                    let humidity = raw / scale;
                    if !(0.0..=1.0).contains(&humidity) {
                        return f64::NAN;
                    }
                    humidity * saturation
                } else {
                    let deficit = raw * scale;
                    // A float32 file rounds the dry limit in source units, before conversion to Pa.
                    if deficit < 0.0
                        || (deficit > saturation * (1.0 + 4.0 * f64::EPSILON)
                            && raw != f64::from((saturation / scale) as f32))
                    {
                        return f64::NAN;
                    }
                    (saturation - deficit).max(0.0)
                };
                let denominator = pressure - (1.0 - 0.622) * vapour;
                if denominator > 0.0 {
                    0.622 * vapour / denominator
                } else {
                    f64::NAN
                }
            })
            .collect(),
    ))
}

pub fn humidity_from_specific(
    source_name: &str,
    source_units: &str,
    values: &[f64],
    temperature: &[f64],
    pressure: &[f64],
) -> Result<Option<Vec<f64>>> {
    if values.len() != temperature.len() || values.len() != pressure.len() {
        bail!("humidity, temperature, and pressure series must have the same length");
    }
    let (relative, deficit) = humidity_input_kind(source_name, source_units);
    if !relative && !deficit {
        return Ok(None);
    }
    let pascals = values
        .iter()
        .zip(temperature)
        .zip(pressure)
        .map(|((humidity, temperature), pressure)| {
            if !humidity.is_finite() || !temperature.is_finite() || !pressure.is_finite() {
                return f64::NAN;
            }
            let vapour = humidity * pressure / (0.622 + (1.0 - 0.622) * humidity);
            let saturation = 611.2 * (17.67 * (temperature - 273.15) / (temperature - 29.65)).exp();
            // Match the tolerance used when accepting repaired specific humidity.
            let saturated_q = 0.622 * saturation / (pressure - 0.378 * saturation);
            let vapour = if vapour > saturation && *humidity <= saturated_q + 1e-12 {
                saturation
            } else {
                vapour
            };
            if relative {
                vapour / saturation
            } else {
                saturation - vapour
            }
        })
        .collect::<Vec<_>>();
    if relative {
        match source_units.trim() {
            "%" | "％" | "百分比" | "percent" | "percentage" => Ok(Some(
                pascals.into_iter().map(|value| value * 100.0).collect(),
            )),
            "1" | "fraction" => Ok(Some(pascals)),
            other => bail!("relative humidity unit {other:?} is not % or a 0..1 fraction"),
        }
    } else {
        Ok(Some(from_canonical("Pa", source_units, &pascals)?))
    }
}

pub fn humidity_source_kind(source_name: &str) -> (bool, bool) {
    humidity_input_kind(source_name, "")
}

/// Return (relative humidity, vapour-pressure deficit) for a column already
/// mapped to humidity. Explicit names take precedence over unit suggestions.
pub fn humidity_input_kind(source_name: &str, source_units: &str) -> (bool, bool) {
    if source_name.contains("相对湿度") {
        return (true, false);
    }
    if source_name.contains("水汽压亏缺") || source_name.contains("饱和水汽压差") {
        return (false, true);
    }
    let name = source_name
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() {
                ch.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect::<String>();
    let compact = name.replace('_', "");
    if source_name.contains("比湿")
        || compact.contains("specifichumidity")
        || compact.starts_with("qair")
        || matches!(compact.as_str(), "q" | "qa" | "qaf" | "qafmds")
        || compact
            .strip_prefix('q')
            .and_then(|s| s.strip_suffix('m'))
            .is_some_and(|h| !h.is_empty() && h.bytes().all(|b| b.is_ascii_digit()))
    {
        return (false, false);
    }
    let relative = compact.contains("relativehumidity")
        || compact
            .strip_prefix("rh")
            .and_then(|s| s.strip_suffix('m'))
            .is_some_and(|h| !h.is_empty() && h.bytes().all(|b| b.is_ascii_digit()))
        || matches!(compact.as_str(), "rh" | "rhf" | "rhfmds")
        || name.starts_with("rh_")
        || name.ends_with("_rh");
    let deficit = name.contains("vpd")
        || compact.contains("vaporpressuredeficit")
        || compact.contains("vapourpressuredeficit");
    if relative || deficit {
        return (relative, deficit);
    }
    match source_units.trim() {
        "%" | "％" | "百分比" | "percent" | "percentage" | "fraction" => (true, false),
        unit if pressure_unit(unit).is_some() => (false, true),
        _ => (false, false),
    }
}

// A dimensionless NetCDF variable can be explicitly designated as 0–1 RH.
// Never accept a change of scale or reinterpret a named specific humidity.
pub(crate) fn source_units_match(index: usize, name: &str, actual: &str, selected: &str) -> bool {
    actual == selected
        || (index == 1 && temperature_unit(actual) == temperature_unit(selected))
        || (matches!(index, 2 | 3)
            && pressure_unit(actual).is_some()
            && pressure_unit(actual) == pressure_unit(selected))
        || (index == 2
            && actual == "1"
            && selected == "fraction"
            && humidity_input_kind(name, selected) == (true, false))
}

/// Fortran reads POINT data without applying scale or offset.
pub(crate) fn direct_point_units(index: usize, name: &str, actual: &str) -> bool {
    let expected = crate::canonical_units(index);
    if index == 2 && humidity_input_kind(name, actual) != (false, false) {
        return false;
    }
    actual.is_empty()
        || source_units_match(index, name, actual, expected)
        || TABLE.iter().any(|&(from, to, scale, offset)| {
            from == actual && to == expected && scale == 1.0 && offset == 0.0
        })
}

/// 把规范槽位单位换回源文件单位。缺测修复发生在格式标准化之前，ERA5-Land
/// donor 用的是规范单位，而中间产物必须仍保持源文件的单位契约。
pub fn from_canonical(canonical: &str, target: &str, values: &[f64]) -> Result<Vec<f64>> {
    from_canonical_with_step(canonical, target, values, None)
}

pub fn from_canonical_with_step(
    canonical: &str,
    target: &str,
    values: &[f64],
    step_seconds: Option<f64>,
) -> Result<Vec<f64>> {
    let target = match canonical {
        "K" => temperature_unit(target),
        "Pa" => pressure_unit(target).unwrap_or(target),
        _ => target,
    };
    if canonical == target {
        return Ok(values.to_vec());
    }
    if canonical == "kg/m2/s"
        && matches!(
            target.trim(),
            "mm" | "kg/m2" | "kg m-2" | "kg m^-2" | "kg m**-2"
        )
    {
        let step = step_seconds
            .filter(|step| step.is_finite() && *step > 0.0)
            .context(
                "an interval-accumulated precipitation unit needs a positive source time step",
            )?;
        return Ok(values.iter().map(|value| value * step).collect());
    }
    match TABLE
        .iter()
        .find(|(f, t, _, _)| *f == target && *t == canonical)
    {
        Some((_, _, scale, offset)) if *scale != 0.0 => {
            Ok(values.iter().map(|v| (v - offset) / scale).collect())
        }
        _ => bail!(
            "no known conversion from canonical {canonical:?} back to source unit {target:?}; \
             fix the source unit before gap repair"
        ),
    }
}

#[cfg(test)]
#[path = "units_tests.rs"]
mod units_tests;
