//! 读强迫场文件的元数据。
//!
//! 只读元数据与时间轴，不读那几十万步的场数据 —— 最大的文件有 333121 个
//! 时间步，而这一层要的只是「起点、步长、步数、三个高度、有哪些变量」。
//!
//! 时间轴要全读一遍，因为「步长是否均匀」只能这样确认，而不均匀的步长会让
//! CoLM 取到错误的时刻却不报错。实测 90 个文件都是均匀的。

use std::path::Path;

use anyhow::{bail, Context, Result};

use crate::check::MetSummary;
use crate::civil::Stamp;

/// NetCDF returns the stored numbers. Missing markers live in that scale,
/// before the CF linear transform and any conversion of physical units.
pub(crate) fn point_values(file: &netcdf::File, variable: &netcdf::Variable) -> Result<Vec<f64>> {
    let name = variable.name();
    let mut values = variable.get_values::<f64, _>(..)?;
    crate::gapfill::normalize_declared_missing(file, &name, &mut values);
    let coefficient = |key: &str, default| -> Result<f64> {
        let Some(attr) = variable.attribute_value(key) else {
            return Ok(default);
        };
        let number = f64::try_from(attr?)
            .with_context(|| format!("{name}: {key} must be a single number"))?;
        if !number.is_finite() {
            bail!("{name}: {key} must be finite");
        }
        Ok(number)
    };
    let scale = coefficient("scale_factor", 1.)?;
    if scale == 0. {
        bail!("{name}: scale_factor must be nonzero");
    }
    let offset = coefficient("add_offset", 0.)?;
    if scale != 1. || offset != 0. {
        for value in &mut values {
            *value = *value * scale + offset;
        }
    }
    Ok(values)
}

/// 读一个 PLUMBER2 强迫场文件的元数据。
pub fn summarize(file: &Path) -> Result<MetSummary> {
    let f = netcdf::open(file).with_context(|| format!("cannot open {}", file.display()))?;

    let time = f
        .variable("time")
        .with_context(|| format!("no time variable in {}", file.display()))?;
    crate::gapfill::validate_cf_calendar(&time)?;
    let units = time
        .attribute("units")
        .context("time has no units attribute")?
        .value()?;
    // NC_CHAR 与 NC_STRING 是两个变体。实测 PLUMBER2 的文件用的是前者
    // （HDF5 层面 |S33，正好是 "seconds since YYYY-MM-DD HH:MM:SS" 的长度），
    // 但那个语料是被 ncatted 预处理过的，别人的文件未必如此 —— 两种都接。
    let time_units = match units {
        netcdf::AttributeValue::Str(s) => s,
        netcdf::AttributeValue::Strs(v) => v
            .into_iter()
            .next()
            .context("time units attribute is an empty string array")?,
        other => bail!("time units is not a string: {other:?}"),
    };

    let mut t = point_values(&f, &time)?;
    if t.is_empty() {
        bail!("{} has an empty time axis", file.display());
    }
    if let Some(index) = t.iter().position(|value| !value.is_finite()) {
        bail!(
            "{} time has a non-finite value at index {index}",
            file.display()
        );
    }
    unix_seconds(&time_units, &mut t)?;
    let step_seconds = if t.len() > 1 { t[1] - t[0] } else { 0.0 };
    let step_uniform = t
        .windows(2)
        .all(|w| (w[1] - w[0] - step_seconds).abs() < 1e-6);

    let scalar = |n: &str| -> Result<Option<f64>> {
        let Some(v) = f.variable(n) else {
            return Ok(None);
        };
        Ok(point_values(&f, &v)?.first().copied())
    };

    let variables: Vec<String> = f.variables().map(|v| v.name()).collect();

    // 全局属性 `time_shown_in`。Urban-PLUMBER 写 "UTC"，PLUMBER2 没有这一项。
    let time_shown_in = f.attribute("time_shown_in").and_then(|a| match a.value() {
        Ok(netcdf::AttributeValue::Str(s)) => Some(s),
        Ok(netcdf::AttributeValue::Strs(v)) => v.into_iter().next(),
        _ => None,
    });

    // Urban-PLUMBER publishes one tower measurement height instead of the
    // three PLUMBER2 reference_height_* scalars. It is the observation level
    // for wind, temperature, and humidity, so use it only for missing values;
    // source-specific reference heights still win.
    let measurement_height = scalar("measurement_height_above_ground")?;

    let start = Stamp {
        year: 1970,
        month: 1,
        day: 1,
        hour: 0,
        minute: 0,
        second: 0,
    }
    .plus_seconds(t[0] as i64);
    Ok(MetSummary {
        start,
        time_units,
        steps: t.len(),
        step_seconds,
        step_uniform,
        height_v: scalar("reference_height_v")?
            .or(measurement_height)
            .unwrap_or(f64::NAN),
        height_t: scalar("reference_height_t")?
            .or(measurement_height)
            .unwrap_or(f64::NAN),
        height_q: scalar("reference_height_q")?
            .or(measurement_height)
            .unwrap_or(f64::NAN),
        variables,
        time_shown_in,
    })
}

/// The probe accepts CF units for import. Direct model input still needs
/// the fixed `seconds since ...` format checked by check_series.
pub(crate) fn unix_seconds(units: &str, times: &mut [f64]) -> Result<()> {
    let (factor, origin) = crate::gapfill::parse_cf_time_units(units)?;
    let first = crate::days_from_civil(1, 1, 1) as f64 * 86400.;
    let end = crate::days_from_civil(10000, 1, 1) as f64 * 86400.;
    for value in times {
        let seconds = *value * factor;
        if (seconds - seconds.round()).abs() > 1e-6 {
            bail!("time offset {value} in {units:?} is not a whole second");
        }
        *value = origin as f64 + seconds.round();
        if !(first..end).contains(value) {
            bail!("forcing time is outside years 1..9999");
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "met_tests.rs"]
mod met_tests;
