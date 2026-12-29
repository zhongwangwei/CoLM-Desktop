//! 强迫场缺测诊断与修复。
//!
//! 实现计划与科学边界见 `docs/plan-forcing-gap-repair.md`。

use colm_numeric::Contract;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};

pub const QC_OBSERVED: u8 = 0;
pub const QC_INTERPOLATED: u8 = 1;
pub const QC_ERA5_CORRECTED: u8 = 2;
pub const QC_EXTERNAL: u8 = 3;
pub const QC_DERIVED: u8 = 4;
pub const QC_UPSTREAM: u8 = 5;
pub const QC_NEARBY: u8 = 6;
pub(crate) const QC_MEANINGS: &str = "observed local_fill era5_land_corrected external_uncorrected derived_from_humidity upstream_filled nearby_gauge unresolved";

#[path = "gapfill_adaptive.rs"]
mod adaptive;
#[path = "gapfill_rain.rs"]
mod rain;
pub use adaptive::{MethodSummary, RainValidation};

pub const QC_UNRESOLVED: u8 = 9;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VariableKind {
    Continuous,
    NonNegative,
    Precipitation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GapRun {
    pub start: usize,
    pub len: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GapReport {
    pub missing: usize,
    pub short_missing: usize,
    pub long_missing: usize,
    pub longest_gap: usize,
    pub runs: Vec<GapRun>,
}

pub fn analyze_gaps(values: &[f64], short_gap_max: usize) -> GapReport {
    let mut runs = Vec::new();
    let mut i = 0;
    while i < values.len() {
        if values[i].is_finite() {
            i += 1;
            continue;
        }
        let start = i;
        while i < values.len() && !values[i].is_finite() {
            i += 1;
        }
        runs.push(GapRun {
            start,
            len: i - start,
        });
    }
    let missing = runs.iter().map(|run| run.len).sum();
    let short_missing = runs
        .iter()
        .filter(|run| run.len <= short_gap_max)
        .map(|run| run.len)
        .sum();
    GapReport {
        missing,
        short_missing,
        long_missing: missing - short_missing,
        longest_gap: runs.iter().map(|run| run.len).max().unwrap_or(0),
        runs,
    }
}

/// 填补**有两侧观测约束**的短缺口。边界缺口没有外推依据，始终保留。
/// 降水不做线性插值：只有两侧都为零时，才有足够依据补零。
pub fn fill_short_gaps(values: &mut [f64], short_gap_max: usize, kind: VariableKind) -> Vec<u8> {
    let report = analyze_gaps(values, short_gap_max);
    let mut qc = values
        .iter()
        .map(|value| {
            if value.is_finite() {
                QC_OBSERVED
            } else {
                QC_UNRESOLVED
            }
        })
        .collect::<Vec<_>>();

    for run in report.runs {
        if run.len > short_gap_max || run.start == 0 || run.start + run.len >= values.len() {
            continue;
        }
        let left = values[run.start - 1];
        let right = values[run.start + run.len];
        if !left.is_finite() || !right.is_finite() {
            continue;
        }
        if kind == VariableKind::Precipitation && (left != 0.0 || right != 0.0) {
            continue;
        }
        for j in 0..run.len {
            let fraction = (j + 1) as f64 / (run.len + 1) as f64;
            let mut value = left + (right - left) * fraction;
            if matches!(
                kind,
                VariableKind::NonNegative | VariableKind::Precipitation
            ) {
                value = value.max(0.0);
            }
            values[run.start + j] = value;
            qc[run.start + j] = QC_INTERPOLATED;
        }
    }
    qc
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimezoneSource {
    ManualOverride,
    FileMetadata,
    SolarNoonConfirmedUtc,
    SolarNoonInferred,
    LongitudeInferred,
}

impl TimezoneSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ManualOverride => "manual_override",
            Self::FileMetadata => "file_metadata",
            Self::SolarNoonConfirmedUtc => "solar_noon_confirmed_utc",
            Self::SolarNoonInferred => "solar_noon_inferred_offset",
            Self::LongitudeInferred => "longitude_inferred_offset",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimezoneConfidence {
    High,
    Medium,
    Low,
}

impl TimezoneConfidence {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::High => "high",
            Self::Medium => "medium",
            Self::Low => "low",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimezoneDecision {
    /// Local time = UTC + offset_hours.
    pub offset_hours: f64,
    pub source: TimezoneSource,
    pub confidence: TimezoneConfidence,
    pub conflict: bool,
    pub solar_noon_hour: Option<f64>,
    pub solar_noon_std_hours: Option<f64>,
}

/// 人工值是明确覆盖，因此优先于文件；没有人工值时文件元数据优先，最后才
/// 用经度得到太阳时区近似。后者不是行政时区，调用方必须显示“推断”。
pub fn decide_timezone(
    manual_offset: Option<f64>,
    metadata: Option<&str>,
    longitude: Option<f64>,
) -> Result<TimezoneDecision> {
    decide_timezone_from_evidence(manual_offset, metadata, longitude, None)
}

pub(crate) fn decide_timezone_with_solar(
    manual_offset: Option<f64>,
    metadata: Option<&str>,
    longitude: Option<f64>,
    local_times: &[i64],
    swdown: &[f64],
) -> Result<TimezoneDecision> {
    let solar = longitude.and_then(|value| solar_noon_evidence(local_times, swdown, value));
    decide_timezone_from_evidence(manual_offset, metadata, longitude, solar)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SolarClassification {
    Utc,
    Local,
    Uncertain,
}

#[derive(Debug, Clone, Copy)]
struct SolarNoonEvidence {
    observed_noon: f64,
    std_noon: f64,
    classification: SolarClassification,
    inferred_offset: Option<f64>,
}

fn decide_timezone_from_evidence(
    manual_offset: Option<f64>,
    metadata: Option<&str>,
    longitude: Option<f64>,
    solar: Option<SolarNoonEvidence>,
) -> Result<TimezoneDecision> {
    if let Some(offset_hours) = manual_offset {
        validate_offset(offset_hours)?;
        return Ok(explicit_timezone(
            offset_hours,
            TimezoneSource::ManualOverride,
            solar,
        ));
    }
    if let Some(raw) = metadata.filter(|value| !value.trim().is_empty()) {
        let offset_hours = parse_utc_offset(raw).with_context(|| {
            format!(
                "unsupported forcing timezone metadata {raw:?}; use UTC±HH:MM, or convert an IANA/DST-aware local time axis to UTC before import"
            )
        })?;
        return Ok(explicit_timezone(
            offset_hours,
            TimezoneSource::FileMetadata,
            solar,
        ));
    }
    let lon = longitude.context(
        "forcing timezone is absent and longitude is unavailable; give a UTC offset explicitly",
    )?;
    if !lon.is_finite() || !(-180.0..=180.0).contains(&lon) {
        bail!("longitude {lon} is outside -180..=180 degrees");
    }
    if let Some(solar) = solar {
        let (offset_hours, source, confidence) = match solar.classification {
            SolarClassification::Utc => (
                0.0,
                TimezoneSource::SolarNoonConfirmedUtc,
                TimezoneConfidence::Medium,
            ),
            SolarClassification::Local => (
                solar.inferred_offset.unwrap_or(0.0),
                TimezoneSource::SolarNoonInferred,
                TimezoneConfidence::Medium,
            ),
            SolarClassification::Uncertain => (
                longitude_offset(lon),
                TimezoneSource::LongitudeInferred,
                TimezoneConfidence::Low,
            ),
        };
        return Ok(TimezoneDecision {
            offset_hours,
            source,
            confidence,
            conflict: false,
            solar_noon_hour: Some(solar.observed_noon),
            solar_noon_std_hours: Some(solar.std_noon),
        });
    }
    let offset_hours = longitude_offset(lon);
    Ok(TimezoneDecision {
        offset_hours,
        source: TimezoneSource::LongitudeInferred,
        confidence: TimezoneConfidence::Low,
        conflict: false,
        solar_noon_hour: None,
        solar_noon_std_hours: None,
    })
}

fn explicit_timezone(
    offset_hours: f64,
    source: TimezoneSource,
    solar: Option<SolarNoonEvidence>,
) -> TimezoneDecision {
    let conflict = solar.is_some_and(|evidence| match evidence.classification {
        SolarClassification::Utc => offset_hours.abs() > 1.0,
        SolarClassification::Local => evidence
            .inferred_offset
            .is_some_and(|solar_offset| (solar_offset - offset_hours).abs() > 1.0),
        SolarClassification::Uncertain => false,
    });
    let solar_validates = solar.is_some_and(|evidence| {
        matches!(
            evidence.classification,
            SolarClassification::Utc | SolarClassification::Local
        )
    });
    TimezoneDecision {
        offset_hours,
        source,
        confidence: if conflict {
            TimezoneConfidence::Low
        } else if solar_validates {
            TimezoneConfidence::High
        } else {
            TimezoneConfidence::Medium
        },
        conflict,
        solar_noon_hour: solar.map(|evidence| evidence.observed_noon),
        solar_noon_std_hours: solar.map(|evidence| evidence.std_noon),
    }
}

fn solar_noon_evidence(
    local_times: &[i64],
    swdown: &[f64],
    longitude: f64,
) -> Option<SolarNoonEvidence> {
    if local_times.len() != swdown.len() || local_times.is_empty() {
        return None;
    }
    // Center each day on the radiation-weighted clock angle. UTC daylight
    // at the date line spans midnight, which must not split a single peak.
    let radians = std::f64::consts::TAU / 86400.0;
    let (_, max_sw) = physical_range(7, false).ok()?;
    let valid = |value: f64| value > 0.0 && value <= max_sw;
    let (mut x, mut y) = (0.0, 0.0);
    for (&time, &value) in local_times.iter().zip(swdown) {
        if valid(value) {
            let (sin, cos) = (time.rem_euclid(86400) as f64 * radians).sin_cos();
            x += value * cos;
            y += value * sin;
        }
    }
    let center = y.atan2(x) / radians;
    let mut days = BTreeMap::<i64, Vec<(i64, f64)>>::new();
    for (&time, &value) in local_times.iter().zip(swdown) {
        if valid(value) {
            let day = time
                .checked_add(43200 - center.round() as i64)?
                .div_euclid(86400);
            days.entry(day).or_default().push((time, value));
        }
    }
    let mut eligible = days
        .into_values()
        .filter(|samples| samples.len() >= 10)
        .map(|mut samples| {
            samples.sort_by_key(|sample| sample.0);
            let score = percentile_95(samples.iter().map(|sample| sample.1).collect());
            (score, samples)
        })
        .collect::<Vec<_>>();
    if eligible.len() < 3 {
        return None;
    }
    eligible.sort_by(|a, b| b.0.total_cmp(&a.0));
    let noons = eligible
        .iter()
        .take(5)
        .map(|(_, samples)| {
            let hour = daily_solar_noon(samples);
            let anchor = center / 3600.0;
            anchor + (hour - anchor + 12.0).rem_euclid(24.0) - 12.0
        })
        .collect::<Vec<_>>();
    let observed_noon = noons.iter().sum::<f64>() / noons.len() as f64;
    let std_noon = (noons
        .iter()
        .map(|hour| (hour - observed_noon).powi(2))
        .sum::<f64>()
        / noons.len() as f64)
        .sqrt();
    let observed_noon = observed_noon.rem_euclid(24.0);
    let theoretical_utc_noon = 12.0 - longitude / 15.0;
    let best = nearest_solar_offset(observed_noon, theoretical_utc_noon);
    let classification = if std_noon >= 1.0 || best.residual > 0.75 {
        SolarClassification::Uncertain
    } else if best.offset.abs() < f64::EPSILON && (best.residual <= 0.5 || best.margin >= 0.15) {
        SolarClassification::Utc
    } else if best.offset.abs() >= f64::EPSILON && best.margin >= 0.15 {
        SolarClassification::Local
    } else {
        SolarClassification::Uncertain
    };
    let inferred_offset = (classification == SolarClassification::Local).then_some(best.offset);
    Some(SolarNoonEvidence {
        observed_noon,
        std_noon,
        classification,
        inferred_offset,
    })
}

fn longitude_offset(longitude: f64) -> f64 {
    // ponytail: longitude is only a fixed-offset fallback; explicit metadata or a
    // manual offset remains required for civil-zone exceptions.
    ((longitude / 15.0) * 4.0).round().clamp(-48.0, 56.0) / 4.0
}

#[derive(Debug, Clone, Copy)]
struct SolarOffsetMatch {
    offset: f64,
    residual: f64,
    margin: f64,
}

fn nearest_solar_offset(observed_noon: f64, theoretical_utc_noon: f64) -> SolarOffsetMatch {
    let mut ranked = CIVIL_OFFSETS
        .iter()
        .copied()
        .map(|offset| SolarOffsetMatch {
            offset,
            residual: circular_hour_distance(
                observed_noon,
                (theoretical_utc_noon + offset).rem_euclid(24.0),
            ),
            margin: 0.0,
        })
        .collect::<Vec<_>>();
    ranked.sort_by(|a, b| a.residual.total_cmp(&b.residual));
    let mut best = ranked[0];
    best.margin = ranked
        .get(1)
        .map(|second| second.residual - best.residual)
        .unwrap_or(f64::INFINITY);
    best
}

const CIVIL_OFFSETS: &[f64] = &[
    -12.0, -11.0, -10.0, -9.5, -9.0, -8.0, -7.0, -6.0, -5.0, -4.5, -4.0, -3.5, -3.0, -2.0, -1.0,
    0.0, 1.0, 2.0, 3.0, 3.5, 4.0, 4.5, 5.0, 5.5, 5.75, 6.0, 6.5, 7.0, 8.0, 8.75, 9.0, 9.5, 10.0,
    10.5, 11.0, 12.0, 12.75, 13.0, 13.75, 14.0,
];

fn percentile_95(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    let position = (values.len() - 1) as f64 * 0.95;
    let lower = position.floor() as usize;
    let fraction = position - lower as f64;
    values[lower] + (values[position.ceil() as usize] - values[lower]) * fraction
}

fn daily_solar_noon(samples: &[(i64, f64)]) -> f64 {
    let peak = if samples.len() < 3 {
        samples
            .iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| a.1.total_cmp(&b.1))
            .map(|(index, _)| index)
            .unwrap_or(0)
    } else {
        (0..samples.len())
            .max_by(|&a, &b| smoothed_sample(samples, a).total_cmp(&smoothed_sample(samples, b)))
            .unwrap_or(0)
    };
    let fraction = if peak > 0 && peak + 1 < samples.len() {
        let (y0, y1, y2) = (samples[peak - 1].1, samples[peak].1, samples[peak + 1].1);
        let denominator = y0 - 2.0 * y1 + y2;
        if denominator == 0.0 {
            0.0
        } else {
            (0.5 * (y0 - y2) / denominator).clamp(-1.0, 1.0)
        }
    } else {
        0.0
    };
    let mut hour = samples[peak].0.rem_euclid(86400) as f64 / 3600.0;
    if peak > 0 && peak + 1 < samples.len() {
        hour += fraction * (samples[peak + 1].0 - samples[peak - 1].0) as f64 / 7200.0;
    }
    hour
}

fn smoothed_sample(samples: &[(i64, f64)], index: usize) -> f64 {
    let left = index.checked_sub(1).map_or(0.0, |i| samples[i].1);
    let right = samples.get(index + 1).map_or(0.0, |sample| sample.1);
    (left + samples[index].1 + right) / 3.0
}

fn circular_hour_distance(a: f64, b: f64) -> f64 {
    let distance = (a - b).abs().rem_euclid(24.0);
    distance.min(24.0 - distance)
}

fn validate_offset(offset: f64) -> Result<()> {
    if !offset.is_finite() || !(-12.0..=14.0).contains(&offset) {
        bail!("UTC offset {offset} is outside -12..=14 hours");
    }
    // Civil offsets use whole minutes. Rejecting arbitrary fractions catches input slips
    // while still accepting half/quarter-hour zones.
    if (offset * 60.0 - (offset * 60.0).round()).abs() > 1e-9 {
        bail!("UTC offset {offset} must resolve to whole minutes");
    }
    Ok(())
}

fn parse_utc_offset(raw: &str) -> Result<f64> {
    let mut text = raw.trim().to_ascii_uppercase().replace(' ', "");
    for prefix in ["TIMEZONE=", "TIME_ZONE="] {
        if let Some(rest) = text.strip_prefix(prefix) {
            text = rest.to_string();
        }
    }
    if matches!(text.as_str(), "UTC" | "GMT" | "Z") {
        return Ok(0.0);
    }
    let signed = text
        .strip_prefix("UTC")
        .or_else(|| text.strip_prefix("GMT"))
        .unwrap_or(&text);
    let (sign, number) = match signed.as_bytes().first() {
        Some(b'+') => (1.0, &signed[1..]),
        Some(b'-') => (-1.0, &signed[1..]),
        _ => bail!("timezone must be UTC, GMT, Z, or a signed UTC offset"),
    };
    let (hours, minutes) = match number.split_once(':') {
        Some((h, m)) => (h.parse::<f64>()?, m.parse::<f64>()?),
        None if number.len() == 4 && number.bytes().all(|b| b.is_ascii_digit()) => {
            (number[..2].parse::<f64>()?, number[2..].parse::<f64>()?)
        }
        None => (number.parse::<f64>()?, 0.0),
    };
    if !(0.0..60.0).contains(&minutes) {
        bail!("timezone minute component {minutes} is invalid");
    }
    let offset = sign * (hours + minutes / 60.0);
    validate_offset(offset)?;
    Ok(offset)
}

/// 找到球面经纬网的最近一行、一列。经度距离按 360° 环绕，避免 -0.1°
/// 错配到 0..360 网格的远端。
pub fn nearest_grid_point(
    latitudes: &[f64],
    longitudes: &[f64],
    latitude: f64,
    longitude: f64,
) -> Result<(usize, usize)> {
    if latitudes.is_empty() || longitudes.is_empty() {
        bail!("ERA5-Land latitude/longitude coordinate is empty");
    }
    if !latitude.is_finite() || !(-90.0..=90.0).contains(&latitude) {
        bail!("latitude {latitude} is outside -90..=90 degrees");
    }
    let lat = latitudes
        .iter()
        .enumerate()
        .filter(|(_, value)| value.is_finite())
        .min_by(|(_, a), (_, b)| (**a - latitude).abs().total_cmp(&(**b - latitude).abs()))
        .map(|(index, _)| index)
        .context("ERA5-Land latitude coordinate has no finite value")?;
    let circular = |value: f64| {
        let raw = (value - longitude).abs().rem_euclid(360.0);
        raw.min(360.0 - raw)
    };
    let lon = longitudes
        .iter()
        .enumerate()
        .filter(|(_, value)| value.is_finite())
        .min_by(|(_, a), (_, b)| circular(**a).total_cmp(&circular(**b)))
        .map(|(index, _)| index)
        .context("ERA5-Land longitude coordinate has no finite value")?;
    Ok((lat, lon))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CorrectionKind {
    Additive,
    Multiplicative,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BiasCorrection {
    pub kind: CorrectionKind,
    pub parameter: f64,
    pub overlap: usize,
}

impl BiasCorrection {
    pub fn apply(self, donor: f64) -> f64 {
        match self.kind {
            CorrectionKind::Additive => donor + self.parameter,
            CorrectionKind::Multiplicative => donor * self.parameter,
        }
    }
}

/// 用同时存在的观测与 donor 估计一个透明、可复现的全期订正。文件层会按月
/// 调用它；某月样本不足时再回退到全期订正，不用缺测段本身参与拟合。
pub fn correction(
    observed: &[Option<f64>],
    donor: &[f64],
    kind: CorrectionKind,
    min_overlap: usize,
) -> Result<BiasCorrection> {
    if observed.len() != donor.len() {
        bail!(
            "observation has {} steps but donor has {}",
            observed.len(),
            donor.len()
        );
    }
    let pairs = observed
        .iter()
        .zip(donor)
        .filter_map(|(obs, era)| {
            obs.filter(|v| v.is_finite())
                .zip(era.is_finite().then_some(*era))
        })
        .collect::<Vec<_>>();
    pair_correction(&pairs, kind, min_overlap)
}

fn pair_correction(
    pairs: &[(f64, f64)],
    kind: CorrectionKind,
    min_overlap: usize,
) -> Result<BiasCorrection> {
    if pairs.len() < min_overlap {
        bail!(
            "bias correction needs at least {min_overlap} overlapping samples, found {}",
            pairs.len()
        );
    }
    let parameter = match kind {
        CorrectionKind::Additive => {
            pairs.iter().map(|(obs, era)| obs - era).sum::<f64>() / pairs.len() as f64
        }
        CorrectionKind::Multiplicative => {
            let obs_mean = pairs.iter().map(|(obs, _)| obs).sum::<f64>() / pairs.len() as f64;
            let era_mean = pairs.iter().map(|(_, era)| era).sum::<f64>() / pairs.len() as f64;
            if era_mean.abs() < f64::EPSILON {
                bail!("cannot estimate multiplicative bias because ERA5-Land overlap mean is zero");
            }
            obs_mean / era_mean
        }
    };
    if !parameter.is_finite() {
        bail!("bias correction parameter is not finite");
    }
    Ok(BiasCorrection {
        kind,
        parameter,
        overlap: pairs.len(),
    })
}

#[derive(Debug, Clone)]
pub struct RepairSlot {
    pub index: usize,
    pub source_name: String,
    pub source_units: String,
    pub also_add: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct RepairPlan {
    pub adaptive: bool,
    pub rain_reference: Option<PathBuf>,
    pub slots: Vec<RepairSlot>,
    pub short_gap_max: usize,
    pub manual_utc_offset: Option<f64>,
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    pub era5: Option<PathBuf>,
    pub min_overlap: usize,
}

fn validate_repair_plan(plan: &RepairPlan) -> Result<()> {
    if plan.rain_reference.is_some() && (!plan.adaptive || !plan.slots.iter().any(|s| s.index == 4))
    {
        bail!("a nearby gauge requires adaptive filling of a precipitation series");
    }
    if plan.min_overlap == 0 {
        bail!("minimum ERA5-Land overlap must be at least one sample");
    }
    if i32::try_from(plan.short_gap_max).is_err() {
        bail!("short-gap limit is too large to record in a NetCDF product");
    }
    let mut slots = BTreeSet::new();
    for slot in &plan.slots {
        if !slots.insert(slot.index) {
            bail!(
                "forcing repair slot {} is listed more than once",
                slot.index
            );
        }
        if slot.source_name.trim().is_empty() {
            bail!(
                "forcing repair slot {} has an empty source name",
                slot.index
            );
        }
        if slot.also_add.iter().any(|name| name == &slot.source_name) {
            bail!(
                "slot {} names {:?} both as its source and in also_add",
                slot.index,
                slot.source_name
            );
        }
        let mut additions = BTreeSet::new();
        if slot
            .also_add
            .iter()
            .any(|name| name.trim().is_empty() || !additions.insert(name))
        {
            bail!(
                "forcing repair slot {} has an empty or duplicate also_add variable",
                slot.index
            );
        }
    }
    crate::tabular::validate_wind_slots(
        plan.slots.iter().map(|s| (s.index, s.source_name.as_str())),
    )
}

#[derive(Debug, Clone)]
pub struct VariableRepairSummary {
    pub methods: Vec<MethodSummary>,
    /// New precipitation only, excluding input values and previous repairs.
    pub filled_precip_mm: Option<f64>,
    pub slot: usize,
    pub variable: String,
    pub missing: usize,
    /// First missing or rejected input in this pass, indexed from zero.
    pub first_gap: Option<usize>,
    pub quality_rejected: usize,
    pub short_missing: usize,
    pub long_missing: usize,
    pub longest_gap: usize,
    pub interpolated: usize,
    pub nearby: usize,
    pub era5_corrected: usize,
    pub external: usize,
    pub derived: usize,
    /// Valid upstream fills retained in the series, excluded from donor calibration.
    pub upstream: usize,
    pub unresolved: usize,
}

/// POINT checks saturation after time interpolation. This diagnostic evaluates
/// the station timestamps only, leaving the supplied Qair and QC untouched.
#[derive(Debug, Clone, PartialEq)]
pub struct HumidityLimit {
    pub count: usize,
    pub first_step: usize,
    pub first_utc: i64,
    pub qair: f64,
    pub saturation: f64,
}

#[derive(Debug, Clone)]
pub struct RepairSummary {
    pub timezone: TimezoneDecision,
    pub latitude: f64,
    pub longitude: f64,
    pub start_utc: i64,
    pub end_utc: i64,
    pub humidity_limit: Option<HumidityLimit>,
    pub era5_inputs: Vec<PathBuf>,
    pub variables: Vec<VariableRepairSummary>,
}

impl RepairSummary {
    pub fn missing(&self) -> usize {
        self.variables.iter().map(|variable| variable.missing).sum()
    }

    pub fn unresolved(&self) -> usize {
        self.variables
            .iter()
            .map(|variable| variable.unresolved)
            .sum()
    }

    pub fn needs_era5(&self) -> bool {
        self.variables
            .iter()
            .any(|variable| variable.long_missing > variable.era5_corrected + variable.external)
    }
}

fn ordered_slots(plan: &RepairPlan) -> Vec<&RepairSlot> {
    let mut ordered_slots = plan.slots.iter().collect::<Vec<_>>();
    // Specific humidity derived from RH/VPD needs the repaired T and pressure
    // series when it is converted back to the source representation.
    ordered_slots.sort_by_key(|slot| {
        if slot.index == 2 {
            usize::MAX
        } else {
            slot.index
        }
    });

    ordered_slots
}

#[derive(Default)]
struct HumiditySupport {
    canonical: BTreeMap<usize, Vec<f64>>,
    changed: Vec<bool>,
    not_measured: Vec<bool>,
    limit: Option<HumidityLimit>,
}

impl HumiditySupport {
    fn retain(&mut self, slot: usize, values: Vec<f64>, qc: &[u8], prior: &[u8], utc: &[i64]) {
        if matches!(slot, 1 | 3) {
            self.changed.resize(qc.len(), false);
            self.not_measured.resize(qc.len(), false);
            for (i, &code) in qc.iter().enumerate() {
                self.changed[i] |= code != QC_OBSERVED;
                self.not_measured[i] |= self.changed[i] || prior[i] != QC_OBSERVED;
            }
            self.canonical.insert(slot, values);
        } else if slot == 2 {
            // Even intact Qair can exceed the limit after Tair or Psurf is filled.
            let temperature = &self.canonical[&1];
            let pressure = &self.canonical[&3];
            for (i, &qair) in values.iter().enumerate() {
                let Ok(state) =
                    colm_core::saturation_specific_humidity(temperature[i], pressure[i])
                else {
                    continue; // The probe may still need an external temperature or pressure.
                };
                if qair > state.specific_humidity {
                    let limit = self.limit.get_or_insert(HumidityLimit {
                        count: 0,
                        first_step: i,
                        first_utc: utc[i],
                        qair,
                        saturation: state.specific_humidity,
                    });
                    limit.count += 1;
                }
            }
        }
    }
}

struct LocalRepair {
    values: Vec<f64>,
    qc: Vec<u8>,
    gap: GapReport,
    quality_rejected: usize,
    scalar_wind: bool,
    derived: usize,
    upstream: usize,
    prior: Vec<u8>,
    used_repaired_support: Vec<bool>,
    saturation: Vec<f64>,
}

impl LocalRepair {
    fn measured(&self, i: usize) -> bool {
        self.qc[i] == QC_OBSERVED
            && self.prior[i] == QC_OBSERVED
            && !self.used_repaired_support.get(i).copied().unwrap_or(false)
    }
}

fn mask_prior_qc(file: &netcdf::File, slot: &RepairSlot, values: &mut [f64]) -> Result<Vec<u8>> {
    let steps = values.len();
    let mut prior = vec![QC_OBSERVED; steps];
    for name in std::iter::once(&slot.source_name).chain(&slot.also_add) {
        if let Some(flags) = file.variable(&format!("{name}_gapfill_qc")) {
            crate::convert::validate_point_series(&flags)?;
            let codes = flags.get_values::<u8, _>(..)?;
            if codes.len() != steps {
                bail!("invalid {name} gapfill QC length");
            }
            for (i, code) in codes.into_iter().enumerate() {
                match code {
                    QC_OBSERVED => (),
                    QC_INTERPOLATED | QC_ERA5_CORRECTED | QC_EXTERNAL | QC_DERIVED
                    | QC_UPSTREAM | QC_NEARBY => {
                        if prior[i] == QC_OBSERVED || code == QC_UPSTREAM {
                            prior[i] = code;
                        }
                    }
                    QC_UNRESOLVED => values[i] = f64::NAN,
                    _ => bail!("invalid gap-fill QC code {code} for {name}"),
                }
            }
        }
    }
    Ok(prior)
}

// Diagnosis and repair must try the same support-dependent derivations before
// deciding that a station needs a donor.
fn prepare_local(
    file: &netcdf::File,
    src: &Path,
    plan: &RepairPlan,
    slot: &RepairSlot,
    (steps, step_seconds): (usize, f64),
    support: &HumiditySupport,
    external: bool,
) -> Result<LocalRepair> {
    let mut values = combined_canonical(file, src, slot, &support.canonical, steps, step_seconds)?;
    let humidity = (slot.index == 2)
        .then(|| file.variable(&slot.source_name))
        .flatten();
    let humidity_source = humidity
        .as_ref()
        .and_then(|v| variable_string_attribute(v, "tabular_humidity_source"));
    let fallback = humidity
        .as_ref()
        .and_then(|v| variable_string_attribute(v, "gapfill_humidity_fallback"));
    if let Some(name) = fallback.as_deref() {
        if !matches!(name, "aux_RH" | "aux_VPD")
            || humidity_source.is_some()
            || slot.source_name != "Qair"
            || external
            || !slot.also_add.is_empty()
            || slot.source_units != "kg/kg"
        {
            bail!(
                "invalid humidity fallback {name:?} for {}",
                slot.source_name
            );
        }
    }
    let from_humidity = slot.index == 2
        && (humidity_source.is_some()
            || crate::units::humidity_input_kind(&slot.source_name, &slot.source_units)
                != (false, false));
    if humidity_source.is_some() {
        // A plausible Qair can still be stale when it was calculated using
        // physically impossible (but finite) temperature or pressure.
        for (value, changed) in values.iter_mut().zip(&support.changed) {
            if *changed {
                *value = f64::NAN;
            }
        }
    }
    let prior = mask_prior_qc(file, slot, &mut values)?;
    let scalar_wind = slot.index == 6 && !plan.slots.iter().any(|candidate| candidate.index == 5);
    let quality_rejected = apply_basic_qc(&mut values, slot.index, scalar_wind)?;
    let upstream = prior
        .iter()
        .zip(&values)
        .filter(|(code, value)| **code == QC_UPSTREAM && value.is_finite())
        .count();
    let gap = analyze_gaps(&values, plan.short_gap_max);
    if external && (gap.missing != steps || quality_rejected != 0) {
        bail!(
            "cannot replace {} with external data: the source must be entirely missing",
            slot.source_name
        );
    }
    // POINT limits Qair over ice below freezing. Also keep the water-based RH/VPD conversion valid.
    let saturation: Vec<f64> = if slot.index == 2 && gap.missing > 0 {
        support.canonical[&1]
            .iter()
            .zip(&support.canonical[&3])
            .map(|(&t, &p)| {
                colm_core::saturation_specific_humidity(t, p)
                    .map(|state| state.specific_humidity.min(specific_humidity(t, p)))
                    .unwrap_or(f64::NAN)
            })
            .collect()
    } else {
        vec![]
    };
    // Recompute only missing Qair after its temperature and pressure are repaired.
    let mut derived_indices = Vec::new();
    if slot.index == 2 && gap.missing != 0 {
        // Direct Qair is independent of temperature/pressure, even when a fallback is present.
        if let Some(source) = humidity_source.as_ref().or(fallback.as_ref()) {
            if external
                || slot.source_units != "kg/kg"
                || !slot.also_add.is_empty()
                || (humidity_source.is_some() && !matches!(source.as_str(), "RH" | "VPD"))
            {
                bail!(
                    "invalid tabular humidity source {source} for {}",
                    slot.source_name
                );
            }
            let units = file
                .variable(source)
                .and_then(|v| variable_string_attribute(&v, "units"))
                .with_context(|| {
                    format!("missing tabular humidity variable or units for {source}")
                })?;
            let mut raw = variable_values(file, src, source, steps)?;
            normalize_declared_missing(file, source, &mut raw);
            if file.variable(&format!("{source}_gapfill_qc")).is_some() {
                let flags = variable_values(file, src, &format!("{source}_gapfill_qc"), steps)?;
                for (value, flag) in raw.iter_mut().zip(flags) {
                    if flag != 0. {
                        *value = f64::NAN;
                    }
                }
            }
            let mut derived = crate::units::humidity_to_specific(
                source,
                &units,
                &raw,
                support
                    .canonical
                    .get(&1)
                    .context("humidity derivation needs temperature")?,
                support
                    .canonical
                    .get(&3)
                    .context("humidity derivation needs pressure")?,
            )?
            .context("unsupported tabular humidity source")?;
            apply_basic_qc(&mut derived, 2, false)?;
            for (i, value) in derived.into_iter().enumerate() {
                if !values[i].is_finite() && value.is_finite() && value <= saturation[i] + 1e-12 {
                    values[i] = value;
                    derived_indices.push(i);
                }
            }
        }
    }
    let kind = variable_kind(slot.index)?;
    // Adaptive selection compares all methods against the same untouched observations.
    let limit = if plan.adaptive { 0 } else { plan.short_gap_max };
    let mut qc = fill_short_gaps(&mut values, limit, kind);
    let derived = derived_indices.len();
    for i in derived_indices {
        qc[i] = QC_DERIVED;
    }

    // Leave impossible interpolations open for donor data, including during diagnosis.
    for (i, &max) in saturation.iter().enumerate() {
        if qc[i] == QC_INTERPOLATED && (!max.is_finite() || values[i] > max + 1e-12) {
            values[i] = f64::NAN;
            qc[i] = QC_UNRESOLVED;
        }
    }
    Ok(LocalRepair {
        used_repaired_support: if from_humidity {
            support.not_measured.clone()
        } else {
            vec![]
        },
        saturation,
        values,
        qc,
        gap,
        quality_rejected,
        scalar_wind,
        derived,
        upstream,
        prior,
    })
}

fn repair_clock<'a>(
    file: &netcdf::File,
    src: &Path,
    local: &[i64],
    utc: &'a [i64],
    (lat, lon): (f64, f64),
) -> Result<adaptive::Clock<'a>> {
    // Table staging normalizes the time axis to UTC. Recover local calendar months.
    let offset = numeric_attribute(file, "tabular_source_utc_offset_hours")
        .context(
            "invalid source UTC offset: tabular_source_utc_offset_hours must be a single number",
        )?
        .unwrap_or(0.0);
    if !(-24.0..=24.0).contains(&offset) {
        bail!("invalid source UTC offset");
    }
    let offset = (offset * 3600.).round() as i64;
    // The uniform axis was checked by source_step_seconds. Include the start
    // of the first interval so end-labelled fluxes can use the same calendar.
    let previous = local[0]
        .checked_sub(local[1] - local[0])
        .context("station interval start overflows")?;
    let months_with_previous = std::iter::once(previous)
        .chain(local.iter().copied())
        .map(|t| {
            t.checked_add(offset)
                .map(month_from_unix)
                .context("station month overflows")
        })
        .collect::<Result<_>>()?;
    Ok(adaptive::Clock {
        utc,
        months_with_previous,
        lat,
        lon,
        start_label: interval_start(file, src)?,
    })
}

/// 读取被选槽位并报告缺口，不改文件，也不要求 ERA5-Land 已经下载。
pub fn diagnose_file(src: &Path, plan: &RepairPlan) -> Result<RepairSummary> {
    validate_repair_plan(plan)?;
    if plan
        .rain_reference
        .as_deref()
        .is_some_and(|path| crate::same_existing_file(path, src))
    {
        bail!("nearby rain reference must differ from the source station");
    }
    let file = netcdf::open(src).with_context(|| format!("cannot open {}", src.display()))?;
    let (source_local_times, _) = file_times(&file, "time", 0.0)?;
    let step_seconds = source_step_seconds(&source_local_times)? as f64;
    let steps = source_local_times.len();
    let (latitude, longitude) = site_coordinates(&file, plan.latitude, plan.longitude)?;
    let timezone = file_timezone(&file, src, plan, &source_local_times, longitude, steps)?;
    let offset_seconds = (timezone.offset_hours * 3600.0).round() as i64;
    let source_utc_times = source_local_times
        .iter()
        .map(|time| time - offset_seconds)
        .collect::<Vec<_>>();
    let clock = repair_clock(
        &file,
        src,
        &source_local_times,
        &source_utc_times,
        (latitude, longitude),
    )?;
    let mut variables = Vec::with_capacity(plan.slots.len());
    let mut support = HumiditySupport::default();
    for slot in ordered_slots(plan) {
        let mut local = prepare_local(
            &file,
            src,
            plan,
            slot,
            (steps, step_seconds),
            &support,
            false,
        )?;
        let methods = if plan.adaptive && local.gap.missing > 0 {
            adaptive::select(&mut local, plan, slot.index, &clock, None)?.methods
        } else {
            vec![]
        };
        let LocalRepair {
            values,
            qc,
            gap,
            quality_rejected,
            derived,
            upstream,
            prior,
            ..
        } = local;
        support.retain(slot.index, values, &qc, &prior, &source_utc_times);
        let locally_fillable = qc
            .iter()
            .filter(|value| matches!(**value, QC_INTERPOLATED | QC_NEARBY))
            .count();
        variables.push(VariableRepairSummary {
            methods,
            filled_precip_mm: None,
            slot: slot.index,
            variable: slot.source_name.clone(),
            missing: gap.missing,
            first_gap: gap.runs.first().map(|r| r.start),
            quality_rejected,
            short_missing: locally_fillable,
            long_missing: gap.missing - locally_fillable - derived,
            longest_gap: gap.longest_gap,
            interpolated: 0,
            nearby: 0,
            era5_corrected: 0,
            external: 0,
            derived,
            upstream,
            unresolved: gap.missing,
        });
    }
    variables.sort_by_key(|variable| variable.slot);
    Ok(RepairSummary {
        timezone,
        latitude,
        longitude,
        start_utc: source_local_times[0] - offset_seconds,
        end_utc: source_local_times[steps - 1] - offset_seconds,
        humidity_limit: support.limit,
        era5_inputs: Vec::new(),
        variables,
    })
}

/// 生成新的已修复中间文件。原始文件只读；任何长缺口无法经偏差订正的
/// ERA5-Land donor 解决时，函数在写产物前失败。
pub fn repair_file(src: &Path, dst: &Path, plan: &RepairPlan) -> Result<RepairSummary> {
    repair_file_with_external(src, dst, plan, &[])
}

/// An explicitly selected, entirely absent series can use an uncorrected donor.
/// These values must never be tagged as observations or station-calibrated.
pub fn repair_file_with_external(
    src: &Path,
    dst: &Path,
    plan: &RepairPlan,
    external_slots: &[usize],
) -> Result<RepairSummary> {
    if let Some(path) = &plan.rain_reference {
        if crate::same_existing_file(path, dst) {
            bail!("cannot overwrite the nearby rain reference");
        }
        if external_slots.contains(&4) {
            bail!("nearby rain reference cannot calibrate an entirely external series");
        }
    }
    for index in external_slots {
        if !plan.slots.iter().any(|slot| slot.index == *index) {
            bail!("external forcing slot {index} is not in the repair plan");
        }
    }
    if crate::same_existing_file(src, dst) {
        bail!("gap repair destination must differ from its source");
    }
    if plan
        .era5
        .as_deref()
        .is_some_and(|path| crate::same_existing_file(path, dst))
    {
        bail!("不能覆盖 ERA5-Land 输入文件 / cannot overwrite the ERA5-Land input");
    }
    validate_repair_plan(plan)?;
    if plan
        .rain_reference
        .as_deref()
        .is_some_and(|path| crate::same_existing_file(path, src))
    {
        bail!("nearby rain reference must differ from the source station");
    }
    let file = netcdf::open(src).with_context(|| format!("cannot open {}", src.display()))?;
    let (source_local_times, time_units) = file_times(&file, "time", 0.0)?;
    let steps = source_local_times.len();
    let step_seconds = source_step_seconds(&source_local_times)? as f64;
    let (latitude, longitude) = site_coordinates(&file, plan.latitude, plan.longitude)?;
    let timezone = file_timezone(&file, src, plan, &source_local_times, longitude, steps)?;
    let offset_seconds = (timezone.offset_hours * 3600.0).round() as i64;
    let source_utc_times = source_local_times
        .iter()
        .map(|time| time - offset_seconds)
        .collect::<Vec<_>>();
    let clock = repair_clock(
        &file,
        src,
        &source_local_times,
        &source_utc_times,
        (latitude, longitude),
    )?;
    let mut donor = plan
        .era5
        .as_deref()
        .map(|path| Era5Catalog::open(path, latitude, longitude))
        .transpose()?;
    let mut replacements = BTreeMap::<String, Vec<f64>>::new();
    let mut quality = BTreeMap::new();
    let mut summaries = Vec::with_capacity(plan.slots.len());
    let mut support = HumiditySupport::default();
    for slot in ordered_slots(plan) {
        let external = external_slots.contains(&slot.index);
        if external
            && (!slot.also_add.is_empty()
                || slot.source_units != crate::convert::canonical_units(slot.index))
        {
            bail!(
                "external slot {} needs one placeholder in canonical units",
                slot.index
            );
        }
        let mut local = prepare_local(
            &file,
            src,
            plan,
            slot,
            (steps, step_seconds),
            &support,
            external,
        )?;
        let mut fit = None;
        let mut outcome = None;
        let mut donor_values = None;
        let mut donor_error = None;
        let unresolved = local.qc.contains(&QC_UNRESOLVED);
        let check_dry = slot.index == 4 && local.qc.contains(&QC_INTERPOLATED);
        if let Some(catalog) = donor.as_mut().filter(|_| unresolved || check_dry) {
            // ERA5-Land rates are labelled at the end of each interval. Keep
            // station timestamps unchanged and shift only the rate lookup.
            let ends;
            let targets = if matches!(slot.index, 4 | 7 | 8) && clock.start_label {
                ends = source_utc_times
                    .iter()
                    .map(|time| {
                        time.checked_add(step_seconds as i64)
                            .context("station interval end overflows")
                    })
                    .collect::<Result<Vec<_>>>()?;
                &ends
            } else {
                &source_utc_times
            };
            match catalog.series(slot.index, local.scalar_wind, targets, latitude, longitude) {
                Ok(series) => {
                    // Reopen provisional dry fills where the selected cache indicates rain.
                    if check_dry {
                        for (i, &rate) in series.iter().enumerate() {
                            if local.qc[i] == QC_INTERPOLATED && rate > 0. {
                                local.qc[i] = QC_UNRESOLVED;
                                local.values[i] = f64::NAN;
                            }
                        }
                    }
                    donor_values = Some(series);
                }
                Err(error)
                    if (plan.adaptive || !unresolved)
                        && !external
                        && error.is::<MissingDonorVariable>() =>
                {
                    donor_error = Some(error)
                }
                Err(error) => return Err(error),
            }
        }
        if plan.adaptive && !external && local.gap.missing > 0 {
            outcome = Some(adaptive::select(
                &mut local,
                plan,
                slot.index,
                &clock,
                donor_values.as_deref(),
            )?);
        } else if local.qc.contains(&QC_UNRESOLVED) {
            let mut donor_values = donor_values.with_context(|| {
                format!(
                    "slot {} ({}) still has gaps after local checks. Choose or download an ERA5-Land cache",
                    slot.index, slot.source_name
                )
            })?;
            if external {
                let (low, high) = physical_range(slot.index, local.scalar_wind)?;
                for (index, value) in donor_values.into_iter().enumerate() {
                    if (low..=high).contains(&value) {
                        local.values[index] = value;
                        local.qc[index] = QC_EXTERNAL;
                    }
                }
                if plan.adaptive {
                    outcome = Some(adaptive::external(&local.qc));
                }
            } else {
                for (i, value) in donor_values.iter_mut().enumerate() {
                    if local.qc[i] == QC_OBSERVED && !local.measured(i) {
                        *value = f64::NAN;
                    }
                }
                fit = Some(fill_from_donor(
                    &mut local.values,
                    &donor_values,
                    clock.months(slot.index),
                    &mut local.qc,
                    slot.index,
                    local.scalar_wind,
                    plan.min_overlap,
                )?);
            }
        }
        // Adaptive candidates already enforce darkness. Apply the same interval
        // midpoint rule to basic and external fills, never to observations.
        if slot.index == 7 && (!plan.adaptive || external) && local.gap.missing > 0 {
            for (i, sun) in clock.sun(step_seconds as i64).into_iter().enumerate() {
                if sun <= 0. && local.qc[i] != QC_OBSERVED && local.values[i].is_finite() {
                    local.values[i] = 0.;
                }
            }
        }
        for (i, &limit) in local.saturation.iter().enumerate() {
            if local.qc[i] != QC_OBSERVED && local.values[i] > limit + 1e-12 {
                bail!(
                    "第 {0} 步补出的比湿 {1:.4} g/kg 超过饱和上限 {2:.4} g/kg。请核对该时步的气温、气压和湿度单位。Humidity repair exceeds saturation at step {0} ({1:.4} > {2:.4} g/kg). Check temperature, pressure and humidity units",
                    i + 1, local.values[i] * 1000., limit * 1000.
                );
            }
        }
        let LocalRepair {
            mut values,
            mut qc,
            gap,
            quality_rejected,
            derived,
            upstream,
            prior,
            ..
        } = local;
        let (mut trace, methods) = if let Some(result) = outcome {
            fit = result.fit;
            (Some(result.trace), result.methods)
        } else if gap.missing > 0
            && ["method", "samples", "confidence"].iter().any(|suffix| {
                file.variable(&format!("{}_gapfill_{suffix}", slot.source_name))
                    .is_some()
            })
        {
            (Some(adaptive::Trace::basic(slot.index, &qc)), vec![])
        } else {
            (None, vec![])
        };
        if let Some(trace) = &mut trace {
            trace.keep_history(&file, &slot.source_name, &prior)?;
        }
        let unresolved = qc.iter().filter(|value| **value == QC_UNRESOLVED).count();
        if unresolved > 0 {
            if let Some(err) = donor_error {
                return Err(err).context(format!("cannot repair {}", slot.source_name));
            }
            if let Some((first, &limit)) = local
                .saturation
                .iter()
                .enumerate()
                .find(|(i, _)| qc[*i] == QC_UNRESOLVED)
                .filter(|(_, limit)| limit.is_finite())
            {
                bail!(
                    "比湿（{0}）仍缺 {unresolved} 步。首个缺口在第 {1} 步，饱和上限为 {2:.4} g/kg。请核对该步气温、气压、湿度单位及辅助数据覆盖范围。Slot 2 ({0}) still has {unresolved} unresolved value(s). First at step {1}, saturation limit {2:.4} g/kg. Check temperature, pressure, humidity units and reference coverage",
                    slot.source_name, first + 1, limit * 1000.
                );
            }
            if slot.index == 4 && !external {
                bail!(
                    "slot 4 ({}) still has {unresolved} unresolved precipitation value(s). Check reference coverage, UTC offset and interval labels. Rain correction needs sufficient overlap and simultaneous rain",
                    slot.source_name
                );
            }
            bail!(
                "slot {} ({}) still has {unresolved} unresolved value(s) after repair. Check ERA5-Land coverage, station overlap and QC",
                slot.index,
                slot.source_name
            );
        }

        // 合并槽位的修复值写入主变量，额外相态变量在被修复的时刻置零；
        // 这样后续 forcing-convert 的总和精确等于修复后的槽位值，同时所有原始
        // 完整时刻仍逐位保留。
        let source_values = if slot.index == 2 {
            let temperature = support
                .canonical
                .get(&1)
                .context("humidity repair needs the repaired air-temperature slot")?;
            let pressure = support
                .canonical
                .get(&3)
                .context("humidity repair needs the repaired surface-pressure slot")?;
            match crate::units::humidity_from_specific(
                &slot.source_name,
                &slot.source_units,
                &values,
                temperature,
                pressure,
            )? {
                Some(values) => values,
                None => crate::units::from_canonical_with_step(
                    crate::convert::canonical_units(slot.index),
                    &slot.source_units,
                    &values,
                    Some(step_seconds),
                )?,
            }
        } else {
            crate::units::from_canonical_with_step(
                crate::convert::canonical_units(slot.index),
                &slot.source_units,
                &values,
                Some(step_seconds),
            )?
        };
        if gap.missing > 0 {
            use netcdf::types::{FloatType, NcVariableType};
            let mut primary = variable_values(&file, src, &slot.source_name, steps)?;
            for (index, code) in qc.iter().enumerate() {
                if *code != QC_OBSERVED {
                    primary[index] = source_values[index];
                }
            }
            // Compute humidity against the temperature that the next NetCDF reader will see.
            if slot.index == 1
                && file
                    .variable(&slot.source_name)
                    .is_some_and(|v| v.vartype() == NcVariableType::Float(FloatType::F32))
            {
                for value in &mut primary {
                    *value = f64::from(*value as f32);
                }
                let stored = crate::units::convert_units(&slot.source_units, "K", &primary)?;
                for (index, code) in qc.iter().enumerate() {
                    if *code != QC_OBSERVED {
                        values[index] = stored[index];
                    }
                }
            }
            replacements.insert(slot.source_name.clone(), primary);
            for extra in &slot.also_add {
                let mut extra_values = variable_values(&file, src, extra, steps)?;
                // The total is stored in the primary. A stale unresolved flag on
                // the zeroed component would mask the repaired total on reimport.
                let mut flags = file
                    .variable(&format!("{extra}_gapfill_qc"))
                    .map(|variable| variable.get_values::<u8, _>(..))
                    .transpose()?;
                for (index, code) in qc.iter().enumerate() {
                    if *code != QC_OBSERVED {
                        extra_values[index] = 0.0;
                        if let Some(flags) = &mut flags {
                            flags[index] = *code;
                        }
                    }
                }
                if let Some(qc) = flags {
                    quality.insert(
                        extra.clone(),
                        RepairQuality {
                            qc,
                            fit: None,
                            trace: None,
                            nearby: 0,
                        },
                    );
                }
                replacements.insert(extra.clone(), extra_values);
            }
        }
        let nearby = qc.iter().filter(|v| **v == QC_NEARBY).count();
        let interpolated = qc.iter().filter(|value| **value == QC_INTERPOLATED).count();
        let era5_corrected = qc
            .iter()
            .filter(|value| **value == QC_ERA5_CORRECTED)
            .count();
        let external = qc.iter().filter(|value| **value == QC_EXTERNAL).count();
        let filled_precip_mm = (slot.index == 4 && gap.missing > 0).then(|| {
            gap.runs
                .iter()
                .map(|run| values[run.start..run.start + run.len].iter().sum::<f64>())
                .sum::<f64>()
                * step_seconds
        });
        support.retain(slot.index, values, &qc, &prior, &source_utc_times);
        // Restore previous provenance only after counting and writing new repairs.
        for (code, original) in qc.iter_mut().zip(prior) {
            if *code == QC_OBSERVED {
                *code = original;
            }
        }
        if gap.missing != 0
            || file
                .variable(&format!("{}_gapfill_qc", slot.source_name))
                .is_none()
        {
            quality.insert(
                slot.source_name.clone(),
                RepairQuality {
                    qc,
                    fit,
                    trace,
                    nearby,
                },
            );
        }
        summaries.push(VariableRepairSummary {
            methods,
            filled_precip_mm,
            slot: slot.index,
            variable: slot.source_name.clone(),
            missing: gap.missing,
            first_gap: gap.runs.first().map(|r| r.start),
            quality_rejected,
            short_missing: interpolated + nearby,
            long_missing: era5_corrected + external,
            longest_gap: gap.longest_gap,
            interpolated,
            nearby,
            era5_corrected,
            external,
            derived,
            upstream,
            unresolved,
        });
    }
    summaries.sort_by_key(|summary| summary.slot);

    let era5_inputs = donor
        .as_mut()
        .map(|catalog| {
            std::mem::take(&mut catalog.inputs)
                .into_iter()
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if era5_inputs
        .iter()
        .any(|path| crate::same_existing_file(path, dst))
    {
        bail!("不能覆盖 ERA5-Land 输入文件 / cannot overwrite the ERA5-Land input");
    }
    write_repaired(
        &file,
        dst,
        replacements,
        &quality,
        plan,
        timezone,
        latitude,
        longitude,
        donor
            .as_ref()
            .filter(|_| summaries.iter().any(|v| v.era5_corrected + v.external > 0))
            .map(|catalog| catalog.label.as_str()),
        &time_units,
    )?;
    Ok(RepairSummary {
        timezone,
        latitude,
        longitude,
        start_utc: source_utc_times[0],
        end_utc: source_utc_times[steps - 1],
        humidity_limit: support.limit,
        era5_inputs,
        variables: summaries,
    })
}

fn variable_kind(slot: usize) -> Result<VariableKind> {
    match slot {
        4 => Ok(VariableKind::Precipitation),
        2 | 7 | 8 => Ok(VariableKind::NonNegative),
        1 | 3 | 5 | 6 => Ok(VariableKind::Continuous),
        _ => bail!("unknown CoLM forcing slot {slot}"),
    }
}

/// 将明显超出陆面强迫物理范围的有限值变成缺测，交给同一套短缺口/ERA5 修复。
/// 阈值故意宽松，只剔除不可能或高度可疑的传感器值，不做气候异常检测。
fn apply_basic_qc(values: &mut [f64], slot: usize, scalar_wind: bool) -> Result<usize> {
    let (minimum, maximum) = physical_range(slot, scalar_wind)?;
    let mut rejected = 0;
    for value in values {
        if value.is_finite() && !(minimum..=maximum).contains(value) {
            *value = f64::NAN;
            rejected += 1;
        }
    }
    Ok(rejected)
}

pub(crate) fn physical_range(slot: usize, scalar_wind: bool) -> Result<(f64, f64)> {
    Ok(match slot {
        1 => (180.0, 350.0),        // K
        2 => (0.0, 0.1),            // kg/kg
        3 => (30_000.0, 110_000.0), // Pa
        4 => (0.0, 0.1),            // kg/m2/s = 360 mm/h
        5 => (-100.0, 100.0),       // m/s, eastward component
        6 if scalar_wind => (0.0, 100.0),
        6 => (-100.0, 100.0), // m/s, northward component
        7 => (0.0, 1_800.0),  // W/m2
        8 => (0.0, 800.0),    // W/m2
        _ => bail!("unknown CoLM forcing slot {slot}"),
    })
}

fn slot_correction(slot: usize, pairs: &[(f64, f64)], min: usize) -> Result<BiasCorrection> {
    let kind = match slot {
        4 | 7 | 8 => CorrectionKind::Multiplicative,
        1 | 2 | 3 | 5 | 6 => CorrectionKind::Additive,
        _ => bail!("unknown CoLM forcing slot {slot}"),
    };
    if slot == 4 && pairs.len() >= min && !pairs.iter().any(|&(y, x)| y > 0. && x > 0.) {
        bail!("precipitation correction needs simultaneous rain at the station and reference. Check interval labels, UTC offset and overlap");
    }
    pair_correction(pairs, kind, min)
}

struct RepairQuality {
    nearby: usize,
    trace: Option<adaptive::Trace>,
    qc: Vec<u8>,
    fit: Option<CorrectionFit>,
}

#[derive(Debug)]
struct CorrectionFit {
    global: BiasCorrection,
    monthly: BTreeMap<u32, BiasCorrection>,
    fallback_months: BTreeSet<u32>,
}

fn fill_from_donor(
    values: &mut [f64],
    donor: &[f64],
    months: &[u32],
    qc: &mut [u8],
    slot: usize,
    scalar_wind: bool,
    min_overlap: usize,
) -> Result<CorrectionFit> {
    if values.len() != donor.len() || values.len() != months.len() || values.len() != qc.len() {
        bail!("source, ERA5-Land, month and QC axes have different lengths");
    }
    let (minimum, maximum) = physical_range(slot, scalar_wind)?;
    let valid = |value: f64| value.is_finite() && (minimum..=maximum).contains(&value);
    let mut all = Vec::new();
    let mut monthly = BTreeMap::<u32, Vec<_>>::new();
    for (i, &y) in values.iter().enumerate() {
        let x = donor[i];
        if qc[i] == QC_OBSERVED && valid(y) && valid(x) {
            all.push((y, x));
            monthly.entry(months[i]).or_default().push((y, x));
        }
    }
    let global = slot_correction(slot, &all, min_overlap)?;
    let by_month = monthly
        .into_iter()
        .filter_map(|(month, pairs)| {
            slot_correction(slot, &pairs, min_overlap)
                .ok()
                .map(|fit| (month, fit))
        })
        .collect::<BTreeMap<_, _>>();
    let mut fallback_months = BTreeSet::new();
    for index in 0..values.len() {
        if qc[index] != QC_UNRESOLVED {
            continue;
        }
        let era = donor[index];
        if !valid(era) {
            continue;
        }
        let bias = by_month.get(&months[index]).copied().unwrap_or_else(|| {
            fallback_months.insert(months[index]);
            global
        });
        let value = bias.apply(era);
        if matches!(
            variable_kind(slot)?,
            VariableKind::NonNegative | VariableKind::Precipitation
        ) {
            let value = value.max(0.0);
            if (minimum..=maximum).contains(&value) {
                values[index] = value;
                qc[index] = QC_ERA5_CORRECTED;
            }
        } else if (minimum..=maximum).contains(&value) {
            values[index] = value;
            qc[index] = QC_ERA5_CORRECTED;
        }
    }
    Ok(CorrectionFit {
        global,
        monthly: by_month,
        fallback_months,
    })
}

fn combined_canonical(
    file: &netcdf::File,
    path: &Path,
    slot: &RepairSlot,
    support: &BTreeMap<usize, Vec<f64>>,
    steps: usize,
    step_seconds: f64,
) -> Result<Vec<f64>> {
    let mut values = variable_values(file, path, &slot.source_name, steps)?;
    normalize_declared_missing(file, &slot.source_name, &mut values);
    if let Some(actual) = file
        .variable(&slot.source_name)
        .and_then(|variable| variable_string_attribute(&variable, "units"))
    {
        if !crate::units::source_units_match(
            slot.index,
            &slot.source_name,
            &actual,
            &slot.source_units,
        ) {
            bail!(
                "{} says {} uses unit {:?}, but the repair plan says {:?}; re-probe the file",
                path.display(),
                slot.source_name,
                actual,
                slot.source_units
            );
        }
    }
    let canonical = crate::convert::canonical_units(slot.index);
    let specific = if slot.index == 2 {
        crate::units::humidity_to_specific(
            &slot.source_name,
            &slot.source_units,
            &values,
            support
                .get(&1)
                .context("humidity repair needs the repaired air-temperature slot")?,
            support
                .get(&3)
                .context("humidity repair needs the repaired surface-pressure slot")?,
        )?
    } else {
        None
    };
    let mut values = match specific {
        Some(values) => values,
        None => crate::units::convert_units_with_step(
            &slot.source_units,
            canonical,
            &values,
            Some(step_seconds),
        )?,
    };
    for extra in &slot.also_add {
        let mut add = variable_values(file, path, extra, steps)?;
        normalize_declared_missing(file, extra, &mut add);
        let units = file
            .variable(extra)
            .and_then(|variable| variable_string_attribute(&variable, "units"))
            .with_context(|| {
                format!(
                    "{extra} has no units attribute; cannot safely add it to {}",
                    slot.source_name
                )
            })?;
        let add =
            crate::units::convert_units_with_step(&units, canonical, &add, Some(step_seconds))?;
        for (value, extra_value) in values.iter_mut().zip(add) {
            if value.is_finite() && extra_value.is_finite() {
                *value += extra_value;
            } else {
                *value = f64::NAN;
            }
        }
    }
    Ok(values)
}

fn reject_packed(variable: &netcdf::Variable) -> Result<()> {
    if variable.attribute("scale_factor").is_some() || variable.attribute("add_offset").is_some() {
        bail!(
            "{} is packed (scale_factor/add_offset); unpack it before processing",
            variable.name()
        );
    }
    Ok(())
}

fn variable_values(file: &netcdf::File, path: &Path, name: &str, steps: usize) -> Result<Vec<f64>> {
    let variable = file
        .variable(name)
        .with_context(|| format!("{} has no variable {name}", path.display()))?;
    crate::convert::validate_point_series(&variable)?;
    let values: Vec<f64> = variable
        .get_values(netcdf::Extents::All)
        .with_context(|| format!("cannot read {name} from {}", path.display()))?;
    if values.len() != steps {
        bail!(
            "{} has {} values but the time axis has {steps}; gap repair accepts a point series, not a spatial field",
            name,
            values.len()
        );
    }
    Ok(values)
}

fn numeric_markers(variable: &netcdf::Variable<'_>, name: &str) -> Vec<f64> {
    use netcdf::AttributeValue::*;
    let Some(Ok(attribute)) = variable.attribute_value(name) else {
        return Vec::new();
    };
    match attribute {
        Schar(n) => vec![f64::from(n)],
        Uchar(n) => vec![f64::from(n)],
        Short(n) => vec![f64::from(n)],
        Ushort(n) => vec![f64::from(n)],
        Int(n) => vec![f64::from(n)],
        Uint(n) => vec![f64::from(n)],
        Longlong(n) => vec![n as f64],
        Ulonglong(n) => vec![n as f64],
        Float(n) => vec![f64::from(n)],
        Double(n) => vec![n],
        Schars(v) => v.into_iter().map(f64::from).collect(),
        Uchars(v) => v.into_iter().map(f64::from).collect(),
        Shorts(v) => v.into_iter().map(f64::from).collect(),
        Ushorts(v) => v.into_iter().map(f64::from).collect(),
        Ints(v) => v.into_iter().map(f64::from).collect(),
        Uints(v) => v.into_iter().map(f64::from).collect(),
        Longlongs(v) => v.into_iter().map(|n| n as f64).collect(),
        Ulonglongs(v) => v.into_iter().map(|n| n as f64).collect(),
        Floats(v) => v.into_iter().map(f64::from).collect(),
        Doubles(v) => v,
        Str(_) | Strs(_) => Vec::new(),
    }
}

#[cfg(test)]
fn numeric_variable_attribute(variable: &netcdf::Variable<'_>, name: &str) -> Option<f64> {
    numeric_markers(variable, name).first().copied()
}

pub fn normalize_declared_missing(file: &netcdf::File, name: &str, values: &mut [f64]) {
    let mut markers = Vec::new();
    if let Some(variable) = file.variable(name) {
        markers = numeric_markers(&variable, "_FillValue");
        if markers.is_empty() {
            // Keep implicit floating-point fills. A byte such as 255 can be
            // a real observation unless the source explicitly marks it missing.
            markers.extend(
                variable
                    .fill_value::<f64>()
                    .ok()
                    .flatten()
                    .or_else(|| variable.fill_value::<f32>().ok().flatten().map(f64::from)),
            );
        }
        markers.extend(numeric_markers(&variable, "missing_value"));
    }
    for value in values {
        // Compare in the original numeric scale before unit conversion. A
        // tolerance around zero would erase small, valid precipitation rates.
        if !value.is_finite() || markers.contains(value) {
            *value = f64::NAN;
        }
    }
}

fn source_step_seconds(times: &[i64]) -> Result<i64> {
    let Some((&first, rest)) = times.split_first() else {
        bail!("forcing time axis is empty");
    };
    let Some(second) = rest.first() else {
        bail!("at least two time steps are required for gap repair");
    };
    let step = *second - first;
    if step <= 0 || !times.windows(2).all(|pair| pair[1] - pair[0] == step) {
        bail!(
            "forcing time axis is not strictly uniform; gap repair will not silently resample it"
        );
    }
    Ok(step)
}

fn site_coordinates(
    file: &netcdf::File,
    latitude: Option<f64>,
    longitude: Option<f64>,
) -> Result<(f64, f64)> {
    let file_latitude = scalar_variable(file, &["latitude", "lat", "LATITUDE", "LAT"]);
    let file_longitude = scalar_variable(file, &["longitude", "lon", "LONGITUDE", "LON"]);
    if let (Some(file_value), Some(given)) = (file_latitude, latitude) {
        if (file_value - given).abs() > 1e-4 {
            bail!(
                "given latitude {given} conflicts with forcing-file latitude {file_value}; re-probe the selected station"
            );
        }
    }
    if let (Some(file_value), Some(given)) = (file_longitude, longitude) {
        if (file_value - given).abs() > 1e-4 {
            bail!(
                "given longitude {given} conflicts with forcing-file longitude {file_value}; re-probe the selected station"
            );
        }
    }
    let latitude = file_latitude
        .or(latitude)
        .context("site latitude is absent; give it explicitly")?;
    let longitude = file_longitude
        .or(longitude)
        .context("site longitude is absent; give it explicitly")?;
    if !(-90.0..=90.0).contains(&latitude) {
        bail!("site latitude {latitude} is outside -90..=90");
    }
    if !(-180.0..=180.0).contains(&longitude) {
        bail!("site longitude {longitude} is outside -180..=180");
    }
    Ok((latitude, longitude))
}

fn scalar_variable(file: &netcdf::File, names: &[&str]) -> Option<f64> {
    names.iter().find_map(|name| {
        file.variable(name)
            .and_then(|variable| variable.get_values::<f64, _>(netcdf::Extents::All).ok())
            .and_then(|values| values.first().copied())
            .filter(|value| value.is_finite())
    })
}

fn file_timezone(
    file: &netcdf::File,
    path: &Path,
    plan: &RepairPlan,
    local_times: &[i64],
    longitude: f64,
    steps: usize,
) -> Result<TimezoneDecision> {
    let solar = if let Some(slot) = plan.slots.iter().find(|slot| slot.index == 7) {
        let step = source_step_seconds(local_times)?;
        let mut swdown =
            combined_canonical(file, path, slot, &BTreeMap::new(), steps, step as f64)?;
        mask_prior_qc(file, slot, &mut swdown)?;
        if file.attribute("tabular_interval_label").is_some() {
            let shift = if interval_start(file, path)? {
                step / 2
            } else {
                -step / 2
            };
            let midpoints = local_times
                .iter()
                .map(|time| time + shift)
                .collect::<Vec<_>>();
            solar_noon_evidence(&midpoints, &swdown, longitude)
        } else {
            solar_noon_evidence(local_times, &swdown, longitude)
        }
    } else {
        None
    };
    let metadata = timezone_metadata(file);
    decide_timezone_from_evidence(
        plan.manual_utc_offset,
        metadata.as_deref(),
        Some(longitude),
        solar,
    )
}

fn interval_start(file: &netcdf::File, path: &Path) -> Result<bool> {
    let Some(attribute) = file.attribute("tabular_interval_label") else {
        return Ok(false);
    };
    let label = match attribute.value()? {
        netcdf::AttributeValue::Str(value) => value,
        netcdf::AttributeValue::Strs(mut values) if values.len() == 1 => values.remove(0),
        _ => bail!(
            "{}: 时段标签须为单个字符串。Expected a single interval label: start or end",
            path.display()
        ),
    };
    match label.trim().to_ascii_lowercase().as_str() {
        "start" => Ok(true),
        "end" => Ok(false),
        _ => bail!("{}: 无法识别时段标签 {label:?}，请核对起止时间。Unsupported interval label, use start or end", path.display()),
    }
}

fn string_attribute(file: &netcdf::File, name: &str) -> Option<String> {
    file.attribute(name)
        .and_then(|attribute| match attribute.value() {
            Ok(netcdf::AttributeValue::Str(value)) => Some(value),
            Ok(netcdf::AttributeValue::Strs(values)) => values.into_iter().next(),
            _ => None,
        })
}

fn timezone_metadata(file: &netcdf::File) -> Option<String> {
    if let Some(value) =
        string_attribute(file, "time_shown_in").filter(|value| !is_local_time(value))
    {
        return Some(value);
    }
    for name in [
        "colm_gapfill_timezone_offset_hours",
        "local_utc_offset_hours",
        "utc_offset_hours",
        "utc_offset",
    ] {
        if let Ok(Some(value)) = numeric_attribute(file, name) {
            return Some(format!("UTC{value:+}"));
        }
        if let Some(value) = string_attribute(file, name) {
            return Some(value);
        }
        if let Some(value) = scalar_variable(file, &[name]) {
            return Some(format!("UTC{value:+}"));
        }
    }
    for name in ["timezone_declared", "timezone", "time_zone"] {
        if let Some(value) = string_attribute(file, name).filter(|value| !is_local_time(value)) {
            return Some(value);
        }
    }
    if let Some(time) = file.variable("time") {
        for name in ["timezone", "time_zone"] {
            if let Some(value) = time
                .attribute_value(name)
                .and_then(|value| value.ok())
                .and_then(|value| match value {
                    netcdf::AttributeValue::Str(value) => Some(value),
                    _ => None,
                })
                .filter(|value| !is_local_time(value))
            {
                return Some(value);
            }
        }
        // A CF epoch with a Z suffix explicitly uses UTC. Preserve higher
        // priority manual and per-file offsets, including previous repairs.
        if variable_string_attribute(&time, "units")
            .is_some_and(|units| units.trim_end().ends_with('Z'))
        {
            return Some("UTC".into());
        }
    }
    None
}

fn is_local_time(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "local" | "local time" | "local standard time" | "lst"
    )
}

fn numeric_attribute(file: &netcdf::File, name: &str) -> netcdf::Result<Option<f64>> {
    file.attribute(name)
        .map(|attribute| f64::try_from(attribute.value()?))
        .transpose()
}

fn month_from_unix(seconds: i64) -> u32 {
    let days = seconds.div_euclid(86400);
    crate::civil::civil_from_days(days).1
}

fn file_times(file: &netcdf::File, name: &str, offset_hours: f64) -> Result<(Vec<i64>, String)> {
    let variable = file
        .variable(name)
        .with_context(|| format!("file has no {name} time coordinate"))?;
    if name == "time" {
        crate::convert::validate_point_series(&variable)?;
    } else {
        reject_packed(&variable)?;
    }
    validate_cf_calendar(&variable)?;
    let units = variable
        .attribute("units")
        .context("time coordinate has no units")?
        .value()?;
    let units = match units {
        netcdf::AttributeValue::Str(value) => value,
        netcdf::AttributeValue::Strs(values) => values
            .into_iter()
            .next()
            .context("time units string array is empty")?,
        other => bail!("time units is not a string: {other:?}"),
    };
    let (factor, origin) = parse_cf_time_units(&units)?;
    let offset = (offset_hours * 3600.0).round() as i64;
    let mut values: Vec<f64> = variable.get_values(netcdf::Extents::All)?;
    normalize_declared_missing(file, name, &mut values);
    let times = values
        .into_iter()
        .map(|value| {
            let seconds = value * factor;
            if !seconds.is_finite() || seconds < i64::MIN as f64 || seconds > i64::MAX as f64 {
                bail!("time coordinate contains a non-finite or out-of-range value {value}");
            }
            origin
                .checked_add(seconds.round() as i64)
                .and_then(|time| time.checked_sub(offset))
                .context("time coordinate overflows the supported Unix-second range")
        })
        .collect::<Result<Vec<_>>>()?;
    Ok((times, units))
}

pub(crate) fn validate_cf_calendar(variable: &netcdf::Variable<'_>) -> Result<()> {
    let Some(calendar) = variable.attribute_value("calendar") else {
        return Ok(());
    };
    let calendar = match calendar? {
        netcdf::AttributeValue::Str(value) => value,
        netcdf::AttributeValue::Strs(values) if values.len() == 1 => values[0].clone(),
        other => bail!("CF calendar is not a single string: {other:?}"),
    };
    match calendar.trim().to_ascii_lowercase().as_str() {
        "" | "standard" | "gregorian" | "proleptic_gregorian" => Ok(()),
        other => bail!(
            "unsupported CF calendar {other:?}; convert the time axis to Gregorian/UTC before gap repair"
        ),
    }
}

pub(crate) fn parse_cf_time_units(units: &str) -> Result<(f64, i64)> {
    let (unit, origin) = units
        .split_once(" since ")
        .with_context(|| format!("time units {units:?} has no ' since '"))?;
    let factor = match unit.trim().to_ascii_lowercase().as_str() {
        "seconds" | "second" | "sec" | "s" => 1.0,
        "minutes" | "minute" | "min" => 60.0,
        "hours" | "hour" | "h" => 3600.0,
        "days" | "day" | "d" => 86400.0,
        other => bail!("unsupported time unit {other:?}"),
    };
    let raw = origin.trim();
    let cleaned = raw.strip_suffix('Z').unwrap_or(raw).trim();
    let (date, time) = if cleaned.len() == 10 {
        (cleaned, "00:00:00")
    } else {
        if cleaned
            .as_bytes()
            .get(10)
            .is_none_or(|separator| !matches!(separator, b' ' | b'T'))
        {
            bail!("invalid time origin {cleaned:?}");
        }
        (
            cleaned.get(..10).context("time origin date is not ASCII")?,
            cleaned
                .get(11..)
                .filter(|value| !value.is_empty())
                .context("time origin has no clock")?,
        )
    };
    let mut date_parts = date.split('-');
    let year: i32 = date_parts
        .next()
        .context("time origin has no year")?
        .parse()?;
    let month: u32 = date_parts
        .next()
        .context("time origin has no month")?
        .parse()?;
    let day: u32 = date_parts
        .next()
        .context("time origin has no day")?
        .parse()?;
    if date_parts.next().is_some() {
        bail!("invalid time origin {cleaned:?}");
    }
    let mut time_parts = time.split(':');
    let hour: i64 = time_parts.next().unwrap_or("0").parse()?;
    let minute: i64 = time_parts.next().unwrap_or("0").parse()?;
    let second_text = time_parts.next().unwrap_or("0");
    if time_parts.next().is_some() {
        bail!("invalid time origin {cleaned:?}");
    }
    let (second_text, fraction) = second_text
        .split_once('.')
        .map_or((second_text, None), |(second, fraction)| {
            (second, Some(fraction))
        });
    if fraction.is_some_and(|value| value.is_empty() || !value.bytes().all(|byte| byte == b'0')) {
        bail!("sub-second or suffixed time origin {cleaned:?} is unsupported");
    }
    let second: i64 = second_text.parse()?;
    if !(1..=12).contains(&month)
        || hour > 23
        || minute > 59
        || second > 59
        || hour < 0
        || minute < 0
        || second < 0
    {
        bail!("invalid time origin {cleaned:?}");
    }
    let days = crate::civil::days_from_civil(year, month, day);
    if crate::civil::civil_from_days(days) != (year, month, day) {
        bail!("invalid time origin {cleaned:?}");
    }
    let origin = days
        .checked_mul(86400)
        .and_then(|value| value.checked_add(hour * 3600 + minute * 60 + second))
        .context("time origin overflows the supported Unix-second range")?;
    Ok((factor, origin))
}

#[derive(Debug)]
struct MissingDonorVariable(String);

impl std::fmt::Display for MissingDonorVariable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for MissingDonorVariable {}

struct Era5Catalog {
    files: Vec<PathBuf>,
    inputs: BTreeSet<PathBuf>,
    label: String,
}

impl Era5Catalog {
    fn open(path: &Path, latitude: f64, longitude: f64) -> Result<Self> {
        let mut files = if path.is_dir() {
            let point_cache = path.join(era5_point_cache_name(latitude, longitude));
            if point_cache.is_dir() {
                netcdf_files(&point_cache)?
            } else {
                netcdf_files(path)?
            }
        } else {
            vec![path.to_path_buf()]
        };
        files.sort_by_key(|file| {
            std::fs::metadata(file)
                .and_then(|metadata| metadata.modified())
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH)
        });
        if files.is_empty() {
            bail!("{} contains no ERA5-Land .nc file", path.display());
        }
        Ok(Self {
            files,
            inputs: BTreeSet::new(),
            label: path.display().to_string(),
        })
    }

    fn series(
        &mut self,
        slot: usize,
        scalar_wind: bool,
        target_times: &[i64],
        latitude: f64,
        longitude: f64,
    ) -> Result<Vec<f64>> {
        let mut required = |candidates: &[&str], transform| {
            self.variable_series(candidates, target_times, latitude, longitude, transform)?
                .with_context(|| {
                    MissingDonorVariable(format!(
                        "ERA5-Land cache {} has none of: {}",
                        self.label,
                        candidates.join(", ")
                    ))
                })
        };
        match slot {
            2 => {
                let direct = match required(
                    &["q", "Qair", "specific_humidity"],
                    DonorTransform::State("kg/kg"),
                ) {
                    Ok(q) if q.iter().all(|v| v.is_finite()) => return Ok(q),
                    Ok(q) => Some(q),
                    Err(e) if e.is::<MissingDonorVariable>() => None,
                    Err(e) => return Err(e),
                };
                // Mixed caches can contain a partial q series alongside d2m and sp.
                let fallback = required(
                    &["d2m", "2m_dewpoint_temperature"],
                    DonorTransform::State("K"),
                )
                .and_then(|dewpoint| {
                    self.series(3, false, target_times, latitude, longitude)
                        .map(|pressure| (dewpoint, pressure))
                });
                let (dewpoint, pressure) = match fallback {
                    Ok(pair) => pair,
                    Err(e) if e.is::<MissingDonorVariable>() => return direct.ok_or(e),
                    Err(e) => return Err(e),
                };
                let mut q = direct.unwrap_or_else(|| vec![f64::NAN; target_times.len()]);
                for ((value, td), p) in q.iter_mut().zip(dewpoint).zip(pressure) {
                    if !value.is_finite() {
                        *value = specific_humidity(td, p);
                    }
                }
                Ok(q)
            }
            1 => required(
                &["t2m", "2m_temperature", "Tair"],
                DonorTransform::State("K"),
            ),
            3 => required(
                &["sp", "surface_pressure", "PSurf", "Psurf"],
                DonorTransform::State("Pa"),
            ),
            4 => required(
                &["tp", "total_precipitation", "Precip"],
                DonorTransform::AccumulatedWater,
            ),
            5 => required(
                &["u10", "10m_u_component_of_wind", "Wind_E"],
                DonorTransform::State("m/s"),
            ),
            6 if scalar_wind => {
                let east = self.series(5, false, target_times, latitude, longitude)?;
                let north = self.series(6, false, target_times, latitude, longitude)?;
                Ok(east
                    .into_iter()
                    .zip(north)
                    // 与内核一致：风速是 `sqrt(us*us+vs*vs)`，不是 `hypot`。
                    .map(|(east, north)| east.contract(east, north * north).sqrt())
                    .collect())
            }
            6 => required(
                &["v10", "10m_v_component_of_wind", "Wind_N"],
                DonorTransform::State("m/s"),
            ),
            7 => required(
                &["ssrd", "surface_solar_radiation_downwards", "SWdown"],
                DonorTransform::AccumulatedEnergy,
            ),
            8 => required(
                &["strd", "surface_thermal_radiation_downwards", "LWdown"],
                DonorTransform::AccumulatedEnergy,
            ),
            _ => bail!("unknown CoLM forcing slot {slot}"),
        }
    }

    fn variable_series(
        &mut self,
        candidates: &[&str],
        target_times: &[i64],
        latitude: f64,
        longitude: f64,
        transform: DonorTransform,
    ) -> Result<Option<Vec<f64>>> {
        let mut merged = BTreeMap::new();
        let mut found = false;
        for path in &self.files {
            let file = netcdf::open(path)
                .with_context(|| format!("cannot open ERA5-Land file {}", path.display()))?;
            let Some(name) = candidates
                .iter()
                .find(|candidate| file.variable(candidate).is_some())
            else {
                continue;
            };
            found = true;
            self.inputs.insert(path.canonicalize()?);
            let time_name = if file.variable("valid_time").is_some() {
                "valid_time"
            } else {
                "time"
            };
            let (times, _) = file_times(&file, time_name, 0.0)?;
            let variable = file
                .variable(name)
                .context("ERA5-Land variable disappeared")?;
            let mut values = extract_grid_series(&file, &variable, time_name, latitude, longitude)?;
            if values.len() != times.len() {
                bail!("ERA5-Land {name} time and value axes differ");
            }
            normalize_declared_missing(&file, name, &mut values);
            let units = variable
                .attribute_value("units")
                .and_then(|value| value.ok())
                .and_then(|value| match value {
                    netcdf::AttributeValue::Str(value) => Some(value),
                    netcdf::AttributeValue::Strs(values) => values.into_iter().next(),
                    _ => None,
                })
                .unwrap_or_default();
            let interval_amounts = era5_interval_amounts(path, &file, &variable);
            let cumulative =
                normalize_donor(&times, &mut values, &units, transform, interval_amounts)?;
            for (time, value) in times.into_iter().zip(values) {
                // Files are oldest first. Preserve an older finite sample over a newer gap.
                let sample = merged.entry(time).or_insert((value, cumulative));
                if value.is_finite() {
                    *sample = (value, cumulative);
                }
            }
        }
        if !found {
            return Ok(None);
        }
        let (times, values) = donor_rates(merged);
        sample_donor(
            &times,
            &values,
            target_times,
            !matches!(transform, DonorTransform::State(_)),
        )
        .map(Some)
    }
}

fn netcdf_files(path: &Path) -> Result<Vec<PathBuf>> {
    Ok(std::fs::read_dir(path)
        .with_context(|| format!("cannot read ERA5-Land directory {}", path.display()))?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|entry| {
            entry
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("nc"))
        })
        .collect())
}

fn era5_interval_amounts(
    path: &Path,
    file: &netcdf::File,
    variable: &netcdf::Variable<'_>,
) -> bool {
    for text in [
        string_attribute(file, "dataset"),
        string_attribute(file, "cds_dataset"),
        string_attribute(file, "source"),
        variable_string_attribute(variable, "dataset"),
        variable_string_attribute(variable, "source"),
        era5_manifest_dataset(path),
    ]
    .into_iter()
    .flatten()
    {
        if text.to_ascii_lowercase().contains("era5-land-timeseries") {
            return true;
        }
    }
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with("era5land_timeseries_"))
}

fn variable_string_attribute(variable: &netcdf::Variable<'_>, name: &str) -> Option<String> {
    variable
        .attribute_value(name)
        .and_then(|value| value.ok())
        .and_then(|value| match value {
            netcdf::AttributeValue::Str(value) => Some(value),
            netcdf::AttributeValue::Strs(values) => values.into_iter().next(),
            _ => None,
        })
}

fn era5_manifest_dataset(path: &Path) -> Option<String> {
    let file_name = path.file_name()?.to_str()?;
    for entry in std::fs::read_dir(path.parent()?).ok()?.flatten() {
        let entry_path = entry.path();
        if entry_path
            .extension()
            .is_none_or(|extension| extension != "json")
        {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(entry_path) else {
            continue;
        };
        let Ok(manifest) = serde_json::from_str::<serde_json::Value>(&text) else {
            continue;
        };
        if manifest["dataset"] == "reanalysis-era5-land-timeseries"
            && manifest["files"]
                .as_array()
                .is_some_and(|files| files.iter().any(|name| name == file_name))
        {
            return Some("reanalysis-era5-land-timeseries".into());
        }
    }
    None
}

pub fn era5_point_cache_name(latitude: f64, longitude: f64) -> String {
    let coordinate = |value: f64| {
        format!("{:+.1}", (value * 10.0).round() / 10.0)
            .replace('+', "p")
            .replace('-', "m")
            .replace('.', "p")
    };
    format!(
        "era5land_lat_{}_lon_{}",
        coordinate(latitude),
        coordinate(longitude)
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DonorTransform {
    State(&'static str),
    AccumulatedWater,
    AccumulatedEnergy,
}

fn extract_grid_series(
    file: &netcdf::File,
    variable: &netcdf::Variable,
    time_name: &str,
    latitude: f64,
    longitude: f64,
) -> Result<Vec<f64>> {
    let dims = variable.dimensions();
    let time_dim = dims
        .iter()
        .position(|dimension| dimension.name() == time_name || dimension.name() == "time")
        .with_context(|| {
            format!(
                "ERA5-Land variable {} has no time dimension",
                variable.name()
            )
        })?;
    let lat_name = ["latitude", "lat"]
        .iter()
        .find(|name| file.variable(name).is_some())
        .copied();
    let lon_name = ["longitude", "lon"]
        .iter()
        .find(|name| file.variable(name).is_some())
        .copied();
    reject_packed(variable)?;
    let (lat_index, lon_index) = match (lat_name, lon_name) {
        (Some(lat_name), Some(lon_name)) => {
            let lats: Vec<f64> = file
                .variable(lat_name)
                .unwrap()
                .get_values(netcdf::Extents::All)?;
            let lons: Vec<f64> = file
                .variable(lon_name)
                .unwrap()
                .get_values(netcdf::Extents::All)?;
            let (lat, lon) = nearest_grid_point(&lats, &lons, latitude, longitude)?;
            let lat_distance = (lats[lat] - latitude).abs();
            let raw_lon_distance = (lons[lon] - longitude).abs().rem_euclid(360.0);
            let lon_distance = raw_lon_distance.min(360.0 - raw_lon_distance);
            const MAX_ERA5_GRID_DISTANCE_DEGREES: f64 = 0.15;
            if lat_distance > MAX_ERA5_GRID_DISTANCE_DEGREES
                || lon_distance > MAX_ERA5_GRID_DISTANCE_DEGREES
            {
                bail!(
                    "nearest ERA5-Land grid point ({}, {}) is too far from site ({latitude}, {longitude}); choose/download the corresponding 0.1-degree grid cache",
                    lats[lat],
                    lons[lon]
                );
            }
            for (name, size) in [(lat_name, lats.len()), (lon_name, lons.len())] {
                if dims.iter().find(|d| d.name()==name).map_or(1, |d| d.len())!=size {
                    bail!("ERA5-Land {} has incompatible {name} coordinates",variable.name());
                }
            }
            ((lat_name, lat), (lon_name, lon))
        }
        _ => bail!(
            "ERA5-Land donor {} must include latitude and longitude coordinates so the site grid point can be verified",
            variable.name()
        ),
    };
    // Read only the selected point even when the donor is a whole grid.
    let mut ranges = Vec::with_capacity(dims.len());
    for (axis, dimension) in dims.iter().enumerate() {
        let range = if axis == time_dim {
            0..dimension.len()
        } else if dimension.name() == lat_index.0 {
            lat_index.1..lat_index.1 + 1
        } else if dimension.name() == lon_index.0 {
            lon_index.1..lon_index.1 + 1
        } else if dimension.len() == 1 {
            0..1
        } else {
            bail!(
                "ERA5-Land variable {} has unsupported non-singleton dimension {}={}",
                variable.name(),
                dimension.name(),
                dimension.len()
            );
        };
        ranges.push(range);
    }
    Ok(variable.get_values(netcdf::Extents::from(&ranges[..]))?)
}

/// Convert to canonical units, returning true for daily totals that still need differencing.
fn normalize_donor(
    times: &[i64],
    values: &mut [f64],
    units: &str,
    transform: DonorTransform,
    interval_amounts: bool,
) -> Result<bool> {
    if times.len() != values.len() {
        bail!("ERA5-Land time and value axes differ");
    }
    // A rate needs no previous sample. De-accumulating it would lose the first hour.
    let canonical = match transform {
        DonorTransform::AccumulatedWater => "kg/m2/s",
        DonorTransform::AccumulatedEnergy => "W/m2",
        DonorTransform::State(unit) => {
            let converted = crate::units::convert_units(units.trim(), unit, values)
                .with_context(|| format!("unsupported ERA5-Land unit {units:?} for {unit}"))?;
            values.copy_from_slice(&converted);
            return Ok(false);
        }
    };
    if let Ok(converted) = crate::units::convert_units(units, canonical, values) {
        values.copy_from_slice(&converted);
        return Ok(false);
    }
    let step = source_step_seconds(times)?;
    if !interval_amounts && (step != 3600 || times[0].rem_euclid(3600) != 0) {
        bail!("cumulative ERA5-Land grid amounts require hourly data aligned to UTC hours");
    }
    let scale = match (transform, units.trim()) {
        (DonorTransform::AccumulatedWater, "m") => 1000.0,
        (DonorTransform::AccumulatedWater, "mm" | "kg/m2" | "kg m-2" | "kg m^-2" | "kg m**-2") => {
            1.0
        }
        (
            DonorTransform::AccumulatedEnergy,
            "J/m2" | "J m-2" | "J m^-2" | "J m**-2" | "J/m²" | "J/m^2",
        ) => 1.0,
        _ => bail!("unsupported ERA5-Land unit {units:?} for {canonical}"),
    };
    if interval_amounts {
        // CDS point files can contain tiny negative amounts after GRIB unpacking.
        // Bound the correction in physical units: 0.0001 mm or 0.001 W/m².
        let noise = match transform {
            DonorTransform::AccumulatedWater => 1e-4,
            DonorTransform::AccumulatedEnergy => 1e-3 * step as f64,
            DonorTransform::State(_) => unreachable!(),
        };
        for value in values {
            let amount = *value * scale;
            *value = if amount.is_finite() && amount >= -noise {
                amount.max(0.0) / step as f64
            } else {
                f64::NAN
            };
        }
        return Ok(false);
    }
    for value in values {
        *value *= scale;
    }
    Ok(true)
}

fn donor_rates(merged: BTreeMap<i64, (f64, bool)>) -> (Vec<i64>, Vec<f64>) {
    // At month boundaries the preceding forecast hour lives in another file.
    // Only adjacent cumulative samples can be differenced, never interval rates.
    let mut last = None;
    merged
        .into_iter()
        .map(|(time, (value, cumulative))| {
            let previous = last;
            last = cumulative.then_some((time, value));
            if !cumulative {
                return (time, value);
            }
            let prior = if time.rem_euclid(86400) == 3600 {
                0.0
            } else {
                previous
                    .filter(|(stamp, _)| time.checked_sub(3600) == Some(*stamp))
                    .map_or(f64::NAN, |(_, amount)| amount)
            };
            let amount = value - prior;
            let tolerance = 8.0 * f64::EPSILON * value.abs().max(prior.abs());
            let rate = if amount.is_finite() && prior >= 0.0 && value >= 0.0 && amount >= -tolerance
            {
                amount.max(0.0) / 3600.0
            } else {
                f64::NAN
            };
            (time, rate)
        })
        .unzip()
}

fn sample_donor(
    times: &[i64],
    values: &[f64],
    targets: &[i64],
    interval_rate: bool,
) -> Result<Vec<f64>> {
    if times.len() != values.len() || times.len() < 2 {
        bail!("ERA5-Land series needs matching time/value axes with at least two steps");
    }
    if !times.windows(2).all(|pair| pair[1] > pair[0]) {
        bail!("ERA5-Land time axis is not strictly increasing");
    }
    let cadence = times
        .windows(2)
        .map(|pair| pair[1] - pair[0])
        .min()
        .unwrap_or(1)
        .clamp(1, 3600);
    if interval_rate {
        // ERA5-Land interval values are end-labelled. Integrate (t-step,t]
        // without extending a finite record across a missing donor interval.
        let width = if targets.len() > 1 {
            source_step_seconds(targets)?
        } else {
            cadence
        };
        return Ok(targets
            .iter()
            .map(|&end| {
                let Some(start) = end.checked_sub(width) else {
                    return f64::NAN;
                };
                let mut cursor = start;
                let mut index = times.partition_point(|&t| t <= start);
                let mut integral = 0.;
                while cursor < end {
                    if index == times.len()
                        || times[index].saturating_sub(cursor) > cadence
                        || !values[index].is_finite()
                    {
                        return f64::NAN;
                    }
                    let next = end.min(times[index]);
                    if cursor == start && next == end {
                        return values[index];
                    }
                    integral += values[index] * (next - cursor) as f64;
                    cursor = next;
                    index += 1;
                }
                integral / width as f64
            })
            .collect());
    }
    let mut output = Vec::with_capacity(targets.len());
    for target in targets {
        match times.binary_search(target) {
            Ok(index) => output.push(values[index]),
            Err(right) if right > 0 && right < times.len() => {
                let left = right - 1;
                let left_distance = target - times[left];
                if times[right] - times[left] > cadence {
                    output.push(f64::NAN);
                } else if values[left].is_finite() && values[right].is_finite() {
                    let fraction = left_distance as f64 / (times[right] - times[left]) as f64;
                    output.push(values[left] + (values[right] - values[left]) * fraction);
                } else {
                    output.push(f64::NAN);
                }
            }
            _ => output.push(f64::NAN),
        }
    }
    Ok(output)
}

fn specific_humidity(dewpoint_kelvin: f64, pressure_pa: f64) -> f64 {
    if !dewpoint_kelvin.is_finite()
        || dewpoint_kelvin <= 29.65
        || !pressure_pa.is_finite()
        || pressure_pa <= 0.0
    {
        return f64::NAN;
    }
    let dewpoint_c = dewpoint_kelvin - 273.15;
    let vapor_pressure = 611.2 * ((17.67 * dewpoint_c) / (dewpoint_c + 243.5)).exp();
    let denominator = pressure_pa - 0.378 * vapor_pressure;
    if denominator > 0.0 && denominator.is_finite() {
        0.622 * vapor_pressure / denominator
    } else {
        f64::NAN
    }
}

// NetCDF casts fractional writes into integer variables by truncation. Keep
// the original file layout whenever possible, rebuilding only for promotion.
fn copy_for_repair(
    source: &netcdf::File,
    temp: &Path,
    replacements: &mut BTreeMap<String, Vec<f64>>,
) -> Result<()> {
    use netcdf::types::{FloatType, IntType, NcVariableType};
    let mut promote = BTreeSet::new();
    for (name, values) in replacements.iter() {
        let var = source.variable(name).context("missing repair variable")?;
        let dtype = var.vartype();
        let fill = numeric_markers(&var, "_FillValue");
        let missing = numeric_markers(&var, "missing_value");
        // A valid f64 interpolation can round to a float32 sentinel on write.
        let single = dtype == NcVariableType::Float(FloatType::F32);
        if values.iter().any(|&x| {
            let stored = if single { f64::from(x as f32) } else { x };
            !stored.is_finite() || fill.contains(&stored) || missing.contains(&stored)
        }) {
            bail!("repair of {name} would write a missing value; change the missing marker or storage precision before repair");
        }
        let NcVariableType::Int(kind) = dtype else {
            continue;
        };
        let fractional = values.iter().any(|x| x.fract() != 0.);
        let unsafe_integer = |x: &f64| x.abs() >= (1u64 << 53) as f64;
        if matches!(kind, IntType::I64 | IntType::U64)
            && (values.iter().any(unsafe_integer)
                || (fractional && fill.iter().any(unsafe_integer)))
        {
            bail!("cannot safely preserve 64-bit integers in {name} through floating-point repair");
        }
        if fractional {
            promote.insert(name.clone());
        }
    }
    if promote.is_empty() {
        let src = source.path()?;
        std::fs::copy(&src, temp).with_context(|| {
            format!(
                "cannot copy original forcing {} to temporary repair file {}",
                src.display(),
                temp.display()
            )
        })?;
        return Ok(());
    }
    if source.root().is_some()
        && (source.groups()?.next().is_some() || source.types()?.next().is_some())
    {
        bail!("cannot safely preserve NetCDF groups or user-defined types while promoting integer forcing variables; convert them to floating point before repair");
    }
    let mut output = netcdf::create(temp)?;
    for dim in source.dimensions() {
        output.add_dimension(&dim.name(), if dim.is_unlimited() { 0 } else { dim.len() })?;
    }
    for attr in source.attributes() {
        output.add_attribute(attr.name(), attr.value()?)?;
    }
    for var in source.variables() {
        let name = var.name();
        if !promote.contains(&name) {
            crate::convert::copy_variable(&var, &mut output, &name)?;
            continue;
        }
        let dims: Vec<_> = var.dimensions().iter().map(|d| d.name()).collect();
        let refs: Vec<_> = dims.iter().map(String::as_str).collect();
        let mut target = output.add_variable::<f64>(&name, &refs)?;
        if var.attribute("_FillValue").is_some() {
            let fill = numeric_markers(&var, "_FillValue");
            target.set_fill_value(*fill.first().context("invalid integer _FillValue")?)?;
        }
        crate::convert::copy_non_fill_attributes(&var, &mut target)?;
        let shape: Vec<_> = var.dimensions().iter().map(|d| d.len()).collect();
        let values = replacements
            .remove(&name)
            .context("missing repair values")?;
        target.put_values(&values, (vec![0; shape.len()], shape))?;
    }
    output.close()?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn write_repaired(
    source: &netcdf::File,
    dst: &Path,
    mut replacements: BTreeMap<String, Vec<f64>>,
    quality: &BTreeMap<String, RepairQuality>,
    plan: &RepairPlan,
    timezone: TimezoneDecision,
    latitude: f64,
    longitude: f64,
    era5_source: Option<&str>,
    time_units: &str,
) -> Result<()> {
    crate::convert::ensure_parent(dst)?;
    let file_name = dst
        .file_name()
        .and_then(|name| name.to_str())
        .context("gap repair destination has no filename")?;
    let temp = dst.with_file_name(format!(".{file_name}.gapfill-{}.tmp", std::process::id()));
    let _ = std::fs::remove_file(&temp);
    let result = copy_for_repair(source, &temp, &mut replacements).and_then(|_| {
        update_repaired_file(
            &temp,
            &replacements,
            quality,
            plan,
            timezone,
            latitude,
            longitude,
            era5_source,
            time_units,
        )
    });
    if let Err(error) = result {
        let _ = std::fs::remove_file(&temp);
        return Err(error);
    }
    install_repaired_file(&temp, dst)
}

#[allow(clippy::too_many_arguments)]
fn update_repaired_file(
    path: &Path,
    replacements: &BTreeMap<String, Vec<f64>>,
    quality: &BTreeMap<String, RepairQuality>,
    plan: &RepairPlan,
    timezone: TimezoneDecision,
    latitude: f64,
    longitude: f64,
    era5_source: Option<&str>,
    time_units: &str,
) -> Result<()> {
    let mut output =
        netcdf::append(path).with_context(|| format!("cannot update {}", path.display()))?;

    output.redef()?;
    // Preserve an explicit RH interpretation of an otherwise ambiguous unit "1".
    if let Some(slot) = plan
        .slots
        .iter()
        .find(|s| s.index == 2 && s.source_units == "fraction")
    {
        output
            .variable_mut(&slot.source_name)
            .context("humidity source disappeared")?
            .put_attribute("units", "fraction")?;
    }
    for (name, report) in quality {
        let mut variable = output
            .variable_mut(name)
            .with_context(|| format!("source variable {name} disappeared"))?;
        if let Some(fit) = &report.fit {
            let kind = match fit.global.kind {
                CorrectionKind::Additive => "additive",
                CorrectionKind::Multiplicative => "multiplicative",
            };
            variable.put_attribute("gapfill_correction_kind", kind)?;
            variable.put_attribute("gapfill_correction_global", fit.global.parameter)?;
            variable.put_attribute(
                "gapfill_correction_overlap",
                i32::try_from(fit.global.overlap)?,
            )?;
            let monthly = fit
                .monthly
                .iter()
                .map(|(m, b)| format!("{m}:{}", b.parameter))
                .collect::<Vec<_>>()
                .join(" ");
            variable.put_attribute("gapfill_correction_monthly", monthly)?;
            variable.put_attribute(
                "gapfill_correction_fallback_months",
                fit.fallback_months
                    .iter()
                    .map(u32::to_string)
                    .collect::<Vec<_>>()
                    .join(" "),
            )?;
        } else if report.qc.contains(&QC_EXTERNAL) {
            variable.put_attribute("gapfill_correction_kind", "external_uncorrected")?;
            variable.put_attribute("gapfill_correction_overlap", 0_i32)?;
        }
        variable.put_attribute(
            "gapfill_note",
            "missing or basic-QC-rejected values repaired by CoLM Desktop; see paired *_gapfill_qc",
        )?;
    }
    for name in quality.keys() {
        let dimensions = output
            .variable(name)
            .with_context(|| format!("source variable {name} disappeared"))?
            .dimensions()
            .iter()
            .map(|dimension| dimension.name())
            .collect::<Vec<_>>();
        let refs = dimensions.iter().map(String::as_str).collect::<Vec<_>>();
        if let Some(trace) = &quality[name].trace {
            trace.define(&mut output, name, &refs)?;
        }
        let quality_name = format!("{name}_gapfill_qc");
        let mut variable = match output.variable_mut(&quality_name) {
            Some(variable) => variable,
            None => match output.add_variable::<u8>(&quality_name, &refs) {
                Ok(variable) => variable,
                Err(_) => output.add_variable::<i16>(&quality_name, &refs)?,
            },
        };
        variable.put_attribute("long_name", format!("gap-fill provenance for {name}"))?;
        variable.put_attribute("flag_meanings", QC_MEANINGS)?;
        match variable.vartype() {
            netcdf::types::NcVariableType::Int(netcdf::types::IntType::I16) => {
                variable.put_attribute("flag_values", vec![0i16, 1, 2, 3, 4, 5, 6, 9])?;
            }
            netcdf::types::NcVariableType::Int(netcdf::types::IntType::U8) => {
                variable.put_attribute("flag_values", vec![0u8, 1, 2, 3, 4, 5, 6, 9])?;
            }
            _ => bail!("unsupported gap-fill QC type for {name}"),
        }
    }
    output.add_attribute("colm_gapfill_version", env!("CARGO_PKG_VERSION"))?;
    output.add_attribute(
        "colm_gapfill_observation_qc",
        "canonical-unit inclusive ranges: T 180..350 K; q 0..0.1 kg/kg; P 30000..110000 Pa; precipitation 0..0.1 kg/m2/s; wind components -100..100 m/s (scalar wind 0..100); SW 0..1800 W/m2; LW 0..800 W/m2",
    )?;
    output.add_attribute("colm_gapfill_timezone_offset_hours", timezone.offset_hours)?;
    output.add_attribute("colm_gapfill_timezone_source", timezone.source.as_str())?;
    output.add_attribute(
        "colm_gapfill_timezone_confidence",
        timezone.confidence.as_str(),
    )?;
    output.add_attribute(
        "colm_gapfill_timezone_conflict",
        i32::from(timezone.conflict),
    )?;
    if let Some(hour) = timezone.solar_noon_hour {
        output.add_attribute("colm_gapfill_solar_noon_hour", hour)?;
    }
    if let Some(std) = timezone.solar_noon_std_hours {
        output.add_attribute("colm_gapfill_solar_noon_std_hours", std)?;
    }
    output.add_attribute(
        "time_shown_in",
        if timezone.offset_hours.abs() < 1e-12 {
            "UTC"
        } else {
            "local"
        },
    )?;
    output.add_attribute("colm_gapfill_latitude", latitude)?;
    output.add_attribute("colm_gapfill_longitude", longitude)?;
    output.add_attribute(
        "colm_gapfill_short_gap_max_steps",
        i32::try_from(plan.short_gap_max).expect("repair plan validation bounds short_gap_max"),
    )?;
    output.add_attribute(
        "colm_gapfill_correction",
        if plan.adaptive {"adaptive selection by gap length and held-out RMSE; rain by seasonal or pooled window total MAE, then RMSE; see *_gapfill_method"} else {
        "monthly additive for state variables; monthly multiplicative for precipitation/radiation; global fallback"},
    )?;
    if let Some(rain) = plan
        .slots
        .iter()
        .find(|s| s.index == 4)
        .and_then(|s| quality.get(&s.source_name))
    {
        const SOURCE: &str = "colm_gapfill_rain_reference";
        let total = rain.qc.iter().filter(|&&qc| qc == QC_NEARBY).count();
        if total == 0 && output.attribute(SOURCE).is_some() {
            output.add_attribute(SOURCE, "")?;
        } else if let Some(path) = plan.rain_reference.as_ref().filter(|_| rain.nearby > 0) {
            // The restored QC can include earlier fills made with another station.
            let path = path.to_string_lossy();
            let previous = string_attribute(&output, SOURCE).unwrap_or_default();
            let mut sources: Vec<_> = previous.lines().filter(|_| total > rain.nearby).collect();
            if !sources.contains(&path.as_ref()) {
                sources.push(&path);
            }
            output.add_attribute(SOURCE, sources.join("\n"))?;
        }
    }
    output.add_attribute("colm_gapfill_time_units", time_units)?;
    if era5_source.is_some() || output.attribute("colm_gapfill_era5_source").is_none() {
        output.add_attribute("colm_gapfill_era5_source", era5_source.unwrap_or(""))?;
    }
    output.enddef()?;

    for (name, values) in replacements {
        let mut variable = output
            .variable_mut(name)
            .with_context(|| format!("source variable {name} disappeared"))?;
        variable.put_values(values, netcdf::Extents::All)?;
    }
    for (name, report) in quality {
        if let Some(trace) = &report.trace {
            for (suffix, data) in trace.fields() {
                output
                    .variable_mut(&format!("{name}_gapfill_{suffix}"))
                    .context("gap-fill trace disappeared")?
                    .put_values(data, ..)?;
            }
        }
        let values = &report.qc;
        let quality_name = format!("{name}_gapfill_qc");
        let mut variable = output
            .variable_mut(&quality_name)
            .with_context(|| format!("QC variable {quality_name} disappeared"))?;
        match variable.vartype() {
            netcdf::types::NcVariableType::Int(netcdf::types::IntType::I16) => {
                let values = values
                    .iter()
                    .map(|value| i16::from(*value))
                    .collect::<Vec<_>>();
                variable.put_values(&values, netcdf::Extents::All)?;
            }
            _ => variable.put_values(values, netcdf::Extents::All)?,
        }
    }
    output
        .close()
        .with_context(|| format!("cannot close {}", path.display()))?;
    Ok(())
}

pub(crate) fn install_repaired_file(temp: &Path, dst: &Path) -> Result<()> {
    // Atomic replacement preserves the old output if installation fails, including on Windows.
    std::fs::rename(temp, dst).with_context(|| {
        format!(
            "cannot install repaired file {}; previous file left unchanged",
            dst.display()
        )
    })
}

#[cfg(test)]
#[path = "gapfill_tests.rs"]
mod gapfill_tests;
