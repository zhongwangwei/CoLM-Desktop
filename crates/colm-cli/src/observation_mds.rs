//! Optional analysis products. Only the original source series can supply donors.
use super::{find_column, norm, parse_value, EvaluationVariable, Result, Row, Table, FILL};

const DAY: i64 = 86_400;
type Weather = [f64; 3];

pub(super) fn supports(name: &str) -> bool {
    matches!(name, "Qh" | "Qle" | "NEE")
}

pub(super) fn raw(name: &str) -> bool {
    matches!(
        norm(name).as_str(),
        "h" | "le"
            | "nee"
            | "qh"
            | "qle"
            | "感热"
            | "潜热"
            | "感热通量"
            | "潜热通量"
            | "净生态系统交换"
    )
}

pub(super) fn drivers(
    table: &Table,
    rows: &[(i64, &Row)],
    warnings: &mut Vec<String>,
) -> Result<Vec<Weather>> {
    // NaN fails similarity comparisons, including when a donor and target both lack a driver.
    let mut result = vec![[f64::NAN; 3]; rows.len()];
    for (slot, (base, standard, canonical)) in [
        ("SW_IN", "W/m2", "W/m2"),
        ("TA", "degC", "K"),
        ("VPD", "hPa", "Pa"),
    ]
    .into_iter()
    .enumerate()
    {
        let Some(i) = find_column(
            table,
            &[base, &format!("{base}_F"), &format!("{base}_F_MDS")],
        ) else {
            continue;
        };
        let column = &table.columns[i];
        let name = &column.name;
        let qc = super::source_qc(table, name);
        let upstream = norm(name) != norm(base);
        if upstream && qc.is_none() {
            warnings.push(format!("通量补缺忽略无来源 QC 的 {name}"));
            continue;
        }
        let units = match column.units.as_deref() {
            Some(units) => units,
            None if upstream => {
                warnings.push(format!(
                    "通量补缺按 FLUXNET 规范假定 {name} 单位为 {standard}"
                ));
                standard
            }
            None => {
                warnings.push(format!("通量补缺忽略未声明单位的 {name}"));
                continue;
            }
        };
        let values = rows
            .iter()
            .map(|(_, row)| {
                if let Some(q) = qc {
                    if parse_value(table, row, q, true)? != 0.0 {
                        return Ok(f64::NAN);
                    }
                }
                let v = parse_value(table, row, i, false)?;
                Ok(if v == FILL { f64::NAN } else { v })
            })
            .collect::<Result<Vec<_>>>()?;
        let Ok(converted) = colm_forcing::units::convert_units(units, canonical, &values) else {
            warnings.push(format!("通量补缺忽略单位不支持的 {name} [{units}]"));
            continue;
        };
        for (weather, value) in result.iter_mut().zip(converted) {
            weather[slot] = value;
        }
    }
    Ok(result)
}

struct Series<'a> {
    times: &'a [i64],
    weather: &'a [Weather],
    values: &'a [f64],
    donors: Vec<usize>,
}

impl Series<'_> {
    fn estimate(&self, i: usize, excluded_day: Option<i64>) -> Option<(f64, u8, u32)> {
        let t = self.times[i];
        let [sw, ta, vpd] = self.weather[i];
        let start = self
            .donors
            .partition_point(|&j| self.times[j] < t - 14 * DAY);
        let end = self
            .donors
            .partition_point(|&j| self.times[j] <= t + 14 * DAY);
        let mut pools = [(0., 0u32); 6];
        for &j in &self.donors[start..end] {
            if excluded_day == Some(self.times[j].div_euclid(DAY)) {
                continue;
            }
            let dt = (self.times[j] - t).abs();
            let [s, a, v] = self.weather[j];
            let radiation = (s - sw).abs() <= sw.clamp(20., 50.);
            let full = radiation && (a - ta).abs() <= 2.5 && (v - vpd).abs() <= 500.;
            let same_time = dt % DAY == 0;
            for (k, matched) in [full, radiation, same_time].into_iter().enumerate() {
                if matched {
                    let pool = &mut pools[2 * k + usize::from(dt > 7 * DAY)];
                    pool.0 += self.values[j];
                    pool.1 += 1;
                }
            }
        }
        for (k, pair) in pools.chunks_exact(2).enumerate() {
            let (mut sum, mut count) = (0., 0);
            for &(subtotal, n) in pair {
                sum += subtotal;
                count += n;
                if count >= 2 && sum.is_finite() {
                    return Some((sum / f64::from(count), k as u8 + 1, count));
                }
            }
        }
        None
    }

    fn holdout(&self) -> String {
        let Some(&middle) = self.donors.get(self.donors.len() / 2) else {
            return String::new();
        };
        let day = self.times[middle].div_euclid(DAY);
        let mut total = 0;
        let mut n = 0;
        let mut error = 0.;
        for &i in &self.donors {
            if self.times[i].div_euclid(DAY) == day {
                total += 1;
                if let Some((prediction, _, _)) = self.estimate(i, Some(day)) {
                    n += 1;
                    error += (prediction - self.values[i]).abs();
                }
            }
        }
        if n > 0 {
            format!(
                "，整日留出验证 {n}/{total}，MAE {:.3}",
                error / f64::from(n)
            )
        } else {
            format!("，整日留出验证 0/{total}，样本不足")
        }
    }
}

pub(super) fn write(
    file: &mut netcdf::FileMut,
    eval: &EvaluationVariable,
    times: &[i64],
    weather: &[Weather],
    values: &[f64],
    qc: &[f64],
) -> Result<String> {
    let name = eval.observation;
    let measured = |i: usize| qc[i] == 0. && values[i] != FILL && values[i].is_finite();
    let series = Series {
        times,
        weather,
        values,
        donors: (0..times.len()).filter(|&i| measured(i)).collect(),
    };
    let mut filled = Vec::with_capacity(times.len());
    let mut methods = Vec::with_capacity(times.len());
    let mut samples = Vec::with_capacity(times.len());
    let mut confidence = Vec::with_capacity(times.len());
    let mut counts = [0; 5];
    for (i, &value) in values.iter().enumerate() {
        let (v, method, n) = if measured(i) {
            (value, 0, 0)
        } else {
            series.estimate(i, None).unwrap_or((FILL, 4, 0))
        };
        counts[method as usize] += 1;
        filled.push(v);
        methods.push(method);
        samples.push(n);
        confidence.push(4 - method);
    }
    let mut var = file.add_variable::<f64>(&format!("{name}_filled"), &["time"])?;
    var.set_fill_value(FILL)?;
    var.put_attribute("units", eval.canonical_units)?;
    var.put_attribute("long_name", "Analysis only, excluded from evaluation. MDS-style LUT then same-clock MDV, +/-7 then +/-14 days, minimum 2 donors")?;
    var.put_values(&filled, ..)?;
    let mut method = file.add_variable::<u8>(&format!("{name}_fill_method"), &["time"])?;
    method.put_attribute("flag_values", vec![0u8, 1, 2, 3, 4])?;
    method.put_attribute(
        "flag_meanings",
        "original mds_sw_ta_vpd mds_sw mdv unresolved",
    )?;
    method.put_values(&methods, ..)?;
    file.add_variable::<u32>(&format!("{name}_fill_samples"), &["time"])?
        .put_values(&samples, ..)?;
    let mut rank = file.add_variable::<u8>(&format!("{name}_fill_confidence"), &["time"])?;
    rank.put_attribute(
        "long_name",
        "Ordinal method rank, not probability: 0 unresolved, 1 MDV, 2 SW, 3 SW+TA+VPD, 4 original",
    )?;
    rank.put_values(&confidence, ..)?;
    Ok(format!(
        "{name}_filled 仅供分析，未参与验证指标。MDS {}，仅短波 {}，MDV {}，未补 {}{}（{}）",
        counts[1],
        counts[2],
        counts[3],
        counts[4],
        series.holdout(),
        eval.canonical_units
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observation_table::{convert_checked, ConvertOptions};
    use std::fs;

    #[test]
    fn whole_day_holdout_excludes_neighbours_and_mdv_uses_clock_and_window() {
        let times = [0, DAY, DAY + 1, 10 * DAY, 16 * DAY];
        let mut series = Series {
            times: &times,
            weather: &[[200., 285., 600.]; 5],
            values: &[1., 100., 200., 3., 900.],
            donors: vec![0, 1, 2, 3, 4],
        };
        assert_eq!(series.estimate(1, Some(1)), Some((2., 1, 2)));
        assert!(series.holdout().contains("2/2，MAE 148.000"));
        series.weather = &[[f64::NAN; 3]; 5];
        assert_eq!(series.estimate(1, Some(1)), Some((2., 3, 2)));
        assert_eq!(series.estimate(2, Some(1)), None);
    }

    #[test]
    fn converts_fluxes_separately_with_original_qc_and_driver_units() {
        let _guard = crate::netcdf_test_guard();
        let dir = std::env::temp_dir().join(format!("colm_obs_mds_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let src = dir.join("input.csv");
        fs::write(
            &src,
            "time,H_F_MDS,H_F_MDS_QC,LE,NEE,SW_IN [kW/m2],TA [degC],VPD [kPa],VPD_QC\n\
          202407010800,10,0,1,-1,0.2,20,1,0\n\
          202407020800,999,1,,,0.2,21,1,0\n\
          202407030830,30,0,3,-3,0.21,22,1.4,0\n\
          202407040830,,0,,,0.2,21,1,1\n\
          202407050830,80,0,8,-8,0.7,21,1,0\n\
          202408050830,,0,,,0.2,21,1,0\n",
        )
        .unwrap();
        let mut options = ConvertOptions {
            time_column: "time".into(),
            site_column: None,
            site_name: None,
            utc_offset: None,
            utc_offset_column: None,
            variables: vec![],
            flux_gapfill: false,
        };
        let original = convert_checked(&src, &dir, &options, true).unwrap();
        assert!(netcdf::open(&original[0].path)
            .unwrap()
            .variable("Qh_filled")
            .is_none());
        options.flux_gapfill = true;
        let out = convert_checked(&src, &dir, &options, true).unwrap();
        assert_eq!(out[0].variables, original[0].variables);
        assert!(out[0].warnings.iter().any(|s| s.contains("假定原始列")));
        let file = netcdf::open(&out[0].path).unwrap();
        let read = |name: &str| {
            file.variable(name)
                .unwrap()
                .get_values::<f64, _>(..)
                .unwrap()
        };
        assert_eq!(read("Qh"), [10., 999., 30., FILL, 80., FILL]);
        assert_eq!(read("Qh_qc"), [0., 1., 0., 0., 0., 0.]);
        assert_eq!(read("Qh_filled"), [10., 20., 30., 20., 80., FILL]);
        assert_eq!(read("Qh_fill_method"), [0., 1., 0., 2., 0., 4.]);
        assert_eq!(read("Qh_fill_samples"), [0., 2., 0., 2., 0., 0.]);
        assert_eq!(read("Qh_fill_confidence"), [4., 3., 4., 2., 4., 0.]);
        assert_eq!(read("Qle_filled")[1], 2.);
        assert_eq!(read("NEE_filled")[1], -2.);
        drop(file);
        fs::write(&src, "time,H,H_QC\n202407010000,10,0\n202407020000,999,1\n").unwrap();
        options
            .variables
            .push(crate::observation_table::VariableChoice {
                name: "Qh".into(),
                column: "H".into(),
                qc_column: None,
            });
        let skipped = convert_checked(&src, &dir, &options, true).unwrap();
        assert!(skipped[0]
            .warnings
            .iter()
            .any(|s| s.contains("未映射已有来源 QC")));
        assert!(netcdf::open(&skipped[0].path)
            .unwrap()
            .variable("Qh_filled")
            .is_none());
        fs::remove_dir_all(dir).unwrap();
    }
}
