//! 邻站只提供同时段的观测。再分析降水分别校准发生频率和湿时段强度。
use super::*;

pub(super) fn nearby(
    path: &Path,
    targets: &[i64],
    step: i64,
    start_label: bool,
) -> Result<Vec<f64>> {
    let file = netcdf::open(path)
        .with_context(|| format!("cannot open nearby station {}", path.display()))?;
    if timezone_metadata(&file)
        .as_deref()
        .and_then(|tz| parse_utc_offset(tz).ok())
        != Some(0.0)
        || string_attribute(&file, "time_shown_in").is_some_and(|tz| is_local_time(&tz))
    {
        bail!("nearby station must explicitly declare UTC; convert its time axis to UTC first");
    }
    let (times, _) = file_times(&file, "time", 0.0)?;
    if step <= 0
        || times.len() < 2
        || times
            .windows(2)
            .any(|t| t[1].checked_sub(t[0]) != Some(step))
    {
        bail!("nearby station must have a uniform {step}-second time step matching the target");
    }
    let nearby_start = interval_start(&file, path)?;
    // A phase offset would make every lookup miss and allow a dry short-gap fill.
    let shift = (i64::from(start_label) - i64::from(nearby_start)) * step;
    if let (Some(&first), Some(&last)) = (targets.first(), targets.last()) {
        if first.rem_euclid(step) != times[0].rem_euclid(step) {
            bail!("本站和邻站的记录时刻未对齐，请核对时区和采样时间。Nearby station intervals do not align with the target ({step} s)");
        }
        if last.saturating_add(shift) < times[0]
            || first.saturating_add(shift) > times[times.len() - 1]
        {
            bail!("本站和邻站没有共同观测时段，请核对日期和时段起止标签。No overlapping intervals with the nearby station");
        }
    }
    let precip = file
        .variable("Precip")
        .context("nearby station needs a Precip series in kg/m2/s")?;
    let units =
        variable_string_attribute(&precip, "units").context("nearby Precip has no units")?;
    if !matches!(
        units.trim(),
        "kg/m2/s" | "kg m-2 s-1" | "kg m^-2 s^-1" | "kg m**-2 s**-1"
    ) {
        bail!("nearby Precip must be in kg/m2/s, found {units:?}");
    }
    let mut values = variable_values(&file, path, "Precip", times.len())?;
    normalize_declared_missing(&file, "Precip", &mut values);
    apply_basic_qc(&mut values, 4, false)?;
    let qc = "Precip_gapfill_qc";
    if file.variable(qc).is_some() {
        let mut flags = variable_values(&file, path, qc, times.len())?;
        normalize_declared_missing(&file, qc, &mut flags);
        for (value, flag) in values.iter_mut().zip(flags) {
            if flag != f64::from(QC_OBSERVED) {
                *value = f64::NAN;
            }
        }
    }

    // Translate target labels to the donor convention before exact UTC lookup.
    targets
        .iter()
        .map(|time| {
            let label = time
                .checked_add(shift)
                .context("nearby station interval overflows")?;
            Ok(times.binary_search(&label).map_or(f64::NAN, |i| values[i]))
        })
        .collect()
}

pub(super) struct WetQuantiles {
    dry_cutoff: f64,
    wet_donor: Vec<f64>,
    wet_measured: Vec<f64>,
}

impl WetQuantiles {
    pub(super) fn fit(pairs: &[(f64, f64)], min_overlap: usize) -> Option<Self> {
        if pairs.len() < min_overlap {
            return None;
        }
        let mut wet_measured = Vec::new();
        let mut wet_donor = Vec::new();
        for &(measured, donor) in pairs {
            if measured > 0.0 {
                wet_measured.push(measured);
            }
            if donor > 0.0 {
                wet_donor.push(donor);
            }
        }
        wet_measured.sort_unstable_by(f64::total_cmp);
        wet_donor.sort_unstable_by(f64::total_cmp);
        // Remove excess drizzle, keeping tied rates together. A donor with
        // too few wet periods cannot supply rain at genuinely dry timestamps.
        let excess = wet_donor.len().saturating_sub(wet_measured.len());
        let dry_cutoff = if excess == 0 {
            0.0
        } else {
            wet_donor[excess - 1]
        };
        wet_donor.retain(|&rate| rate > dry_cutoff);
        // After trimming, the donor has at most as many wet samples as the station.
        if wet_donor.len() < 10
            || wet_donor.first() == wet_donor.last()
            || wet_measured.first() == wet_measured.last()
        {
            return None;
        }
        Some(Self {
            dry_cutoff,
            wet_donor,
            wet_measured,
        })
    }

    pub(super) fn predict(&self, donor: f64) -> f64 {
        if !donor.is_finite() || donor < 0.0 {
            return f64::NAN;
        }
        if donor <= self.dry_cutoff {
            return 0.0;
        }
        // Never repeat the station maximum for out-of-range storm intensities.
        let lo = self.wet_donor.partition_point(|&x| x < donor);
        if lo == self.wet_donor.len() {
            return f64::NAN;
        }
        let hi = self.wet_donor.partition_point(|&x| x <= donor);
        let rank = ((lo + hi) as f64 - 1.0) / 2.0;
        let q = (rank / (self.wet_donor.len() - 1) as f64).clamp(0.0, 1.0);
        let index = q * (self.wet_measured.len() - 1) as f64;
        let lower = self.wet_measured[index.floor() as usize];
        let upper = self.wet_measured[index.ceil() as usize];
        lower + index.fract() * (upper - lower)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wet_frequency_and_intensity_are_calibrated_separately() {
        let pairs = (1..=15)
            .map(|i| ((i - 5).max(0) as f64 / 1000.0, i as f64 / 10000.0))
            .collect::<Vec<_>>();
        let fit = WetQuantiles::fit(&pairs, 15).unwrap();
        assert!(WetQuantiles::fit(&pairs, 16).is_none());
        assert!(WetQuantiles::fit(&pairs[..14], 1).is_none());
        assert_eq!(fit.predict(0.0), 0.0);
        assert_eq!(fit.predict(0.0005), 0.0);
        assert_eq!(fit.predict(0.0006), 0.001);
        assert_eq!(fit.predict(0.001), 0.005);
        assert_eq!(fit.predict(0.0015), 0.01);
        assert!(fit.predict(0.04).is_nan());
        assert!(fit.predict(f64::NAN).is_nan());
    }

    #[test]
    fn wet_mapping_rejects_constant_rates_and_does_not_create_wet_periods() {
        let mut pairs = (1..=15)
            .map(|i| (i as f64 / 1000.0, 0.001))
            .collect::<Vec<_>>();
        assert!(WetQuantiles::fit(&pairs, 10).is_none());
        for (i, pair) in pairs.iter_mut().enumerate() {
            pair.1 = i.saturating_sub(4) as f64 / 1000.0;
        }
        let fit = WetQuantiles::fit(&pairs, 10).unwrap();
        assert_eq!(fit.predict(0.0), 0.0);
        for pair in &mut pairs {
            pair.0 = 0.001;
        }
        assert!(WetQuantiles::fit(&pairs, 10).is_none());
    }

    #[test]
    fn nearby_matches_intervals_and_uses_only_valid_observations() {
        let path = std::env::temp_dir().join(format!("colm-nearby-rain-{}.nc", std::process::id()));
        {
            let mut file = netcdf::create(&path).unwrap();
            file.add_attribute("time_shown_in", "UTC").unwrap();
            file.add_attribute("tabular_interval_label", "start")
                .unwrap();
            file.add_dimension("time", 5).unwrap();
            let mut time = file.add_variable::<i32>("time", &["time"]).unwrap();
            time.put_attribute("units", "hours since 1970-01-01")
                .unwrap();
            time.put_values(&[0, 1, 2, 3, 4], ..).unwrap();
            let mut rain = file.add_variable::<f64>("Precip", &["time"]).unwrap();
            rain.put_attribute("units", "kg/m2/s").unwrap();
            rain.put_attribute("missing_value", 0.002).unwrap();
            rain.put_values(&[0.001, 0.002, 0.003, 0.2, 0.0], ..)
                .unwrap();
            file.add_variable::<u8>("Precip_gapfill_qc", &["time"])
                .unwrap()
                .put_values(&[0u8, 0, 5, 0, 0], ..)
                .unwrap();
        }
        let result = nearby(
            &path,
            &[0, 3600, 7200, 10800, 14400, 18000, 18001],
            3600,
            false,
        )
        .unwrap();
        assert!(result[0].is_nan() && result[6].is_nan());
        assert_eq!(result[1], 0.001);
        assert!(result[2..5].iter().all(|value| value.is_nan()));
        assert_eq!(result[5], 0.0);
        assert_eq!(nearby(&path, &[0], 3600, true).unwrap(), [0.001]);
        assert!(nearby(&path, &[0], 1800, true).is_err());
        {
            let mut file = netcdf::append(&path).unwrap();
            file.add_attribute("time_shown_in", "UTC+08:00").unwrap();
        }
        assert!(nearby(&path, &[0], 3600, true)
            .unwrap_err()
            .to_string()
            .contains("UTC"));
        {
            let mut file = netcdf::append(&path).unwrap();
            file.add_attribute("time_shown_in", "UTC").unwrap();
            file.variable_mut("Precip")
                .unwrap()
                .put_attribute("units", "mm")
                .unwrap();
        }
        assert!(nearby(&path, &[0], 3600, true)
            .unwrap_err()
            .to_string()
            .contains("kg/m2/s"));
        {
            let mut file = netcdf::append(&path).unwrap();
            let mut rain = file.variable_mut("Precip").unwrap();
            rain.put_attribute("units", "kg/m2/s").unwrap();
            rain.put_attribute("scale_factor", 0.1).unwrap();
        }
        assert!(nearby(&path, &[0], 3600, true)
            .unwrap_err()
            .to_string()
            .contains("packed"));
        std::fs::remove_file(path).unwrap();
    }
}
