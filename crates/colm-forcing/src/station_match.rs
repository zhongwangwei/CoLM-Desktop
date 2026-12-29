//! Suggestions only. The importer always uses the selected column and source unit.
use super::*;
use crate::units::{convert_units_with_step, humidity_input_kind};

#[derive(Debug, Clone, PartialEq)]
pub struct ScaleGroup {
    pub slot: usize,
    pub unit: &'static str,
    pub count: usize,
    pub row: usize,
    pub value: f64,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ColumnStats {
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub median: Option<f64>,
    pub count: usize,
    pub samples: Vec<Option<f64>>,
    pub min_row: Option<usize>,
    pub max_row: Option<usize>,
    pub missing: usize,
    pub invalid: usize,
    pub first_invalid: Option<usize>,
    pub scale_groups: Vec<ScaleGroup>,
}

#[derive(Default)]
pub struct ColumnScan {
    stats: ColumnStats,
    sample: Vec<f64>,
}

impl ColumnScan {
    // Positions count input records (one-based), before grouping or sorting sites.
    pub fn push(&mut self, value: Option<f64>) {
        let s = &mut self.stats;
        let row = s.count + s.missing + s.invalid + 1;
        if row <= 5 {
            s.samples.push(value.filter(|v| v.is_finite()));
        }
        let Some(v) = value else {
            s.invalid += 1;
            s.first_invalid.get_or_insert(row);
            return;
        };
        if !v.is_finite() {
            s.missing += 1;
            return;
        }
        if s.min.is_none_or(|min| v < min) {
            s.min = Some(v);
            s.min_row = Some(row);
        }
        if s.max.is_none_or(|max| v > max) {
            s.max = Some(v);
            s.max_row = Some(row);
        }
        s.count += 1;
        // A custom column may be mapped to any slot after probing.
        for (slot, unit) in [
            (1, temperature_by_range(v)),
            (2, specific_by_range(v)),
            (
                3,
                match v {
                    0.296..=1.1 => Some("bar/atm"),
                    225.0..=1100.0 => Some("hPa/mmHg"),
                    _ => pressure_by_range(v),
                },
            ),
        ] {
            let Some(unit) = unit else { continue };
            if let Some(group) = s.scale_groups.iter_mut().find(|g| g.unit == unit) {
                group.count += 1;
            } else {
                s.scale_groups.push(ScaleGroup {
                    slot,
                    unit,
                    count: 1,
                    row,
                    value: v,
                });
            }
        }
        if self.sample.len() < 4096 {
            self.sample.push(v);
        }
    }

    pub fn finish(mut self) -> ColumnStats {
        let n = self.sample.len();
        if n > 0 {
            self.sample.sort_unstable_by(f64::total_cmp);
            self.stats.median = Some(self.sample[(n - 1) / 2] * 0.5 + self.sample[n / 2] * 0.5);
        }
        // Isolated extremes already have their own row and value in the preview.
        let mut repeated = [0; 4];
        for group in &self.stats.scale_groups {
            if group.count >= 2 {
                repeated[group.slot] += 1;
            }
        }
        self.stats.scale_groups.retain(|g| repeated[g.slot] >= 2);
        self.stats
    }
}

impl ColumnStats {
    pub fn from_values(values: impl Iterator<Item = f64>) -> Self {
        let mut scan = ColumnScan::default();
        values.for_each(|v| scan.push(Some(v)));
        scan.finish()
    }
}

fn temperature_by_range(value: f64) -> Option<&'static str> {
    match value {
        180.0..=350.0 => Some("K"),
        -90.0..=65.0 => Some("degC"),
        _ => None,
    }
}

fn specific_by_range(value: f64) -> Option<&'static str> {
    match value {
        v if v > 0. && v <= 0.1 => Some("kg/kg"),
        1.0..=50.0 => Some("g/kg"),
        _ => None,
    }
}

fn pressure_by_range(value: f64) -> Option<&'static str> {
    match value {
        30000.0..=110000.0 => Some("Pa"),
        300.0..=1100.0 => Some("hPa"),
        30.0..=110.0 => Some("kPa"),
        _ => None,
    }
}

fn range_unit(slot: usize, name: &str, stats: &ColumnStats) -> Option<&'static str> {
    if !matches!(slot, 1..=3) && stats.count < 3 {
        return None;
    }
    let v = stats.median?;
    match slot {
        1 => temperature_by_range(v),
        2 if matches!(
            name,
            "humidity" | "湿度" | "rh" | "relativehumidity" | "相对湿度"
        ) && v > 1.
            && v <= 100. =>
        {
            Some("%")
        }
        2 if matches!(name, "rh" | "relativehumidity" | "相对湿度")
            && v > 0.
            && stats.max? <= 1. =>
        {
            Some("fraction")
        }
        2 if matches!(
            name,
            "qair" | "q" | "qa" | "qaf" | "qafmds" | "比湿" | "specifichumidity"
        ) =>
        {
            specific_by_range(v)
        }
        3 => pressure_by_range(v),
        7 | 8 if stats.max? > 10. && stats.max? <= 1800. => Some("W/m2"),
        _ => None,
    }
}

// Accept explicit instrument heights, never infer them from a network's sensor ID.
fn instrument(name: &str) -> (String, Option<f64>) {
    let lower = name.trim().to_lowercase();
    if let Some(stem) = lower.strip_suffix('m') {
        let base = stem.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
        if let Ok(h) = stem[base.len()..].parse::<f64>() {
            let b = normalize(base);
            if (0.01..=300.).contains(&h)
                && matches!(
                    b.as_str(),
                    "t" | "ta"
                        | "tair"
                        | "airtemperature"
                        | "rh"
                        | "q"
                        | "qair"
                        | "vpd"
                        | "ws"
                        | "wspd"
                        | "windspeed"
                        | "wind"
                        | "气温"
                        | "相对湿度"
                        | "风速"
                        | "比湿"
                )
            {
                return (if b == "t" { "ta".into() } else { b }, Some(h));
            }
        }
    }
    let key = normalize(name);
    let height = match key.as_str() {
        "2米气温" => Some(2.),
        "u10" | "v10" => Some(10.),
        _ => None,
    };
    (key, height)
}

fn unit_warning(
    slot: usize,
    name: &str,
    units: &str,
    stats: &ColumnStats,
    scalar: bool,
) -> Option<&'static str> {
    let mut range = crate::gapfill::physical_range(slot, scalar).ok()?;
    let mut target = canonical_units(slot);
    if slot == 2 {
        match humidity_input_kind(name, units) {
            (true, _) => {
                range = match units {
                    "%" | "％" | "百分比" | "percent" | "percentage" => (0., 100.),
                    "1" | "fraction" => (0., 1.),
                    _ => return Some("unsupported"),
                };
                target = units;
            }
            (_, true) => {
                target = "Pa";
                range = (0., 30000.);
            }
            _ => {}
        }
    }
    let values = [stats.min.unwrap_or(f64::NAN), stats.max.unwrap_or(f64::NAN)];
    // Accumulations have no rate until each station's time step is known.
    let Ok(v) = convert_units_with_step(units, target, &values, Some(3600.)) else {
        return Some("unsupported");
    };
    (v[0] < range.0 || v[1] > range.1).then_some("range")
}

pub fn guess_slots(columns: &[TabularColumn], stats: &[ColumnStats]) -> Vec<TabularSlotGuess> {
    let keys = columns
        .iter()
        .map(|c| instrument(&c.name))
        .collect::<Vec<_>>();
    let aliases = |names: &[&str]| names.iter().map(|n| normalize(n)).collect::<Vec<_>>();
    let present = |names: &[&str]| {
        aliases(names)
            .iter()
            .any(|a| keys.iter().any(|k| a == &k.0))
    };
    let vector = present(EAST_WIND) && present(NORTH_WIND);
    SLOTS
        .iter()
        .map(|slot| {
            let index = slot.index;
            let mut names = aliases(match index {
                5 if vector => EAST_WIND,
                6 if vector => NORTH_WIND,
                6 => SCALAR_WIND,
                _ => slot_aliases(index),
            });
            if index == 6 && !vector {
                names.push("windn".into());
            }
            let mut candidates = Vec::new();
            for (i, (key, _)) in keys.iter().enumerate() {
                let declared = columns[i].units.as_deref();
                let rank = if key == "p" {
                    let pressure = match declared {
                        Some(u) => crate::units::pressure_unit(u).is_some(),
                        None => stats
                            .get(i)
                            .and_then(|s| s.median)
                            .and_then(pressure_by_range)
                            .is_some(),
                    };
                    if index != if pressure { 3 } else { 4 } {
                        continue;
                    }
                    names.len()
                } else if let Some(rank) = names.iter().position(|a| a == key) {
                    rank
                } else {
                    continue;
                };
                let empty = ColumnStats::default();
                let sample = stats.get(i).unwrap_or(&empty);
                let warning = declared
                    .and_then(|u| unit_warning(index, &columns[i].name, u, sample, !vector));
                // A usable measured Qair is preferable to deriving it from RH or VPD.
                let derived = index == 2
                    && (humidity_input_kind(&columns[i].name, declared.unwrap_or(""))
                        != (false, false)
                        || (matches!(key.as_str(), "humidity" | "湿度") && declared.is_none()));
                candidates.push((
                    warning == Some("unsupported"),
                    sample.count == 0,
                    derived,
                    rank,
                    i,
                ));
            }
            let mut review = Vec::new();
            if candidates.len() > 1 {
                review.push("multiple".to_owned());
            }
            let chosen = candidates.into_iter().min().map(|x| x.4);
            let mut units_inferred = false;
            let mut units = None;
            let mut height = None;
            let column = chosen.map(|i| {
                let c = &columns[i];
                let empty = ColumnStats::default();
                let sample = stats.get(i).unwrap_or(&empty);
                let (key, h) = &keys[i];
                height = *h;
                units = c.units.clone();
                if key == "p" {
                    review.push("pressure".into());
                }
                if matches!(key.as_str(), "humidity" | "湿度") {
                    review.push("humidity".into());
                }
                if sample.count == 0 {
                    review.push("empty".into());
                }
                if units.is_none() {
                    units = inferred_units(&c.name);
                    let by_range = range_unit(index, key, sample);
                    if matches!(index, 1 | 3)
                        && by_range.is_some()
                        && units.is_some()
                        && by_range != units.as_deref()
                    {
                        // A network-style column can already have been converted.
                        review.push("name_conflict".into());
                        units = None;
                    }
                    if units.is_some() {
                        review.push("unit_name".into());
                    } else if let Some(unit) = by_range {
                        units = Some(unit.into());
                        review.push("unit_range".into());
                    }
                    units_inferred = units.is_some();
                    if index == 3 && sample.median.is_some_and(|v| (300.0..=825.1).contains(&v)) {
                        review.push("pressure_scale".into());
                    }
                }
                if let Some(u) = units.as_deref() {
                    if let Some(reason) = unit_warning(index, &c.name, u, sample, !vector) {
                        review.push(reason.into());
                    }
                    if index == 4 && matches!(u, "mm" | "kg/m2" | "kg m-2" | "kg m^-2" | "kg m**-2")
                    {
                        review.push("interval".into());
                    }
                }
                c.name.clone()
            });
            TabularSlotGuess {
                index,
                meaning: slot.meaning,
                optional: slot.optional,
                column,
                units,
                units_inferred,
                wants: canonical_units(index),
                review,
                height,
            }
        })
        .collect()
}

// Only flag shortwave at night when the file supplies a location and an explicit clock.
pub(super) fn check_sun(
    table: &Table,
    site: &TabularSiteProbe,
    time: Option<&str>,
    offset: Option<&str>,
    slots: &mut [TabularSlotGuess],
) {
    let (Some(lat), Some(lon), Some(time)) = (site.latitude, site.longitude, time) else {
        return;
    };
    let Some(sw) = slots.iter_mut().find(|s| s.index == 7) else {
        return;
    };
    let (Some(name), Some(unit)) = (sw.column.as_deref(), sw.units.as_deref()) else {
        return;
    };
    let (Ok(t), Ok(v)) = (column_index(table, time), column_index(table, name)) else {
        return;
    };
    let zone = offset.and_then(|n| column_index(table, n).ok());
    let mut nights = 0;
    let mut bright = 0;
    for row in table.rows.iter().take(4096) {
        let Ok(stamp) = parse_timestamp(&row.cells[t]) else {
            continue;
        };
        let Some(offset) = stamp
            .offset_seconds
            .or_else(|| zone.and_then(|i| parse_offset_cell(row, i).ok().flatten()))
        else {
            continue;
        };
        let utc = stamp.local_seconds - offset;
        let day = utc.div_euclid(86400);
        let year = crate::civil_from_days(day).0;
        let date = (day - crate::days_from_civil(year, 1, 1) + 1) as f64
            + utc.rem_euclid(86400) as f64 / 86400.;
        if colm_core::orbital_cosine_zenith(date, lon.to_radians(), lat.to_radians()) >= -0.25 {
            continue;
        }
        let Ok(value) = parse_value(row, v, "shortwave") else {
            continue;
        };
        if !value.is_finite() {
            continue;
        }
        let Ok(w) = convert_units_with_step(unit, "W/m2", &[value], None) else {
            return;
        };
        nights += 1;
        if w[0] > 20. {
            bright += 1;
        }
    }
    if nights >= 4 && bright * 2 >= nights {
        sw.review.push("night".into());
    }
}
