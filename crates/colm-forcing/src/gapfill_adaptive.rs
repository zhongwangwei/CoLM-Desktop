//! Select a method on artificial gaps of the same length. A validation block
//! is absent from both the station predictors and the calibration sample.
use super::*;

#[derive(Debug, Default, Clone)]
pub struct MethodSummary {
    pub method: &'static str,
    pub gap_steps: usize,
    pub filled: usize,
    pub validation: usize,
    pub mae: Option<f64>,
    pub rmse: Option<f64>,
    pub bias: Option<f64>,
    pub correlation: Option<f64>,
    pub rain: Option<RainValidation>,
}

#[derive(Debug, Default, Clone)]
pub struct RainValidation {
    pub season: Option<&'static str>,
    pub windows: usize,
    pub hits: usize,
    pub misses: usize,
    pub false_alarms: usize,
    pub hit_mae_mm: Option<f64>,
    pub wet_mae_mm: Option<f64>,
    pub amount_mae_mm: Option<f64>,
    pub ranked: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(i32)]
enum Method {
    Linear = 1,
    Dry,
    Mdv,
    Solar,
    Bias,
    Regression,
    Quantile,
    Gauge,
    External,
    Derived,
    ConfirmedDry,
    AdjustedMdv,
    RawRain,
}
use Method::*;

const NAMES: [&str; 14] = [
    "not_applicable",
    "linear",
    "dry_zero",
    "mdv",
    "solar_mdv",
    "era5_land_bias",
    "era5_land_regression",
    "era5_land_wet_quantile",
    "nearby_gauge",
    "external",
    "derived",
    "era5_land_dry",
    "mdv_adjusted",
    "era5_land_raw",
];

impl Method {
    fn requires_validation(self) -> bool {
        matches!(self, Regression | Quantile | AdjustedMdv | RawRain)
    }

    fn qc(self) -> u8 {
        match self {
            Linear | Dry | Mdv | Solar | AdjustedMdv => QC_INTERPOLATED,
            Bias | Regression | Quantile | ConfirmedDry => QC_ERA5_CORRECTED,
            Gauge => QC_NEARBY,
            External | RawRain => QC_EXTERNAL,
            Derived => QC_DERIVED,
        }
    }
}

pub(super) struct Trace {
    pub method: Vec<i32>,
    pub samples: Vec<i32>,
    pub confidence: Vec<i32>,
}

impl Trace {
    pub fn new(n: usize) -> Self {
        Self {
            method: vec![0; n],
            samples: vec![0; n],
            confidence: vec![0; n],
        }
    }

    // A basic rerun updates existing traces without claiming adaptive validation.
    pub fn basic(slot: usize, qc: &[u8]) -> Self {
        let mut trace = Self::new(qc.len());
        for (method, &code) in trace.method.iter_mut().zip(qc) {
            *method = match code {
                QC_INTERPOLATED if slot == 4 => Dry,
                QC_INTERPOLATED => Linear,
                QC_ERA5_CORRECTED => Bias,
                QC_EXTERNAL => External,
                QC_DERIVED => Derived,
                _ => continue,
            } as i32;
        }
        trace
    }

    pub fn fields(&self) -> [(&'static str, &[i32]); 3] {
        [
            ("method", &self.method),
            ("samples", &self.samples),
            ("confidence", &self.confidence),
        ]
    }

    pub fn define(&self, output: &mut netcdf::FileMut, name: &str, dims: &[&str]) -> Result<()> {
        for (field, _) in self.fields() {
            let key = format!("{name}_gapfill_{field}");
            let mut var = if let Some(v) = output.variable_mut(&key) {
                if v.dimensions()
                    .iter()
                    .map(|d| d.name())
                    .ne(dims.iter().copied())
                    || v.vartype()
                        != netcdf::types::NcVariableType::Int(netcdf::types::IntType::I32)
                {
                    bail!("incompatible existing variable {key}");
                }
                v
            } else {
                output.add_variable::<i32>(&key, dims)?
            };
            match field {
                "method" => {
                    var.put_attribute("flag_values", (0..NAMES.len() as i32).collect::<Vec<_>>())?;
                    var.put_attribute("flag_meanings", NAMES.join(" ").as_str())?;
                }
                "confidence" => {
                    var.put_attribute("flag_values", vec![0, 1, 2, 3])?;
                    var.put_attribute("flag_meanings", "not_assessed low medium high")?;
                    var.put_attribute("long_name", "Empirical support class, not a probability")?;
                }
                _ => {
                    var.put_attribute(
                        "long_name",
                        "Station reference samples used for prediction or calibration",
                    )?;
                }
            }
        }
        Ok(())
    }

    pub fn keep_history(&mut self, file: &netcdf::File, name: &str, prior: &[u8]) -> Result<()> {
        let unchanged = self.method.iter().map(|&m| m == 0).collect::<Vec<_>>();
        for (field, dest) in [
            ("method", &mut self.method),
            ("samples", &mut self.samples),
            ("confidence", &mut self.confidence),
        ] {
            if let Some(old) = file.variable(&format!("{name}_gapfill_{field}")) {
                crate::convert::validate_point_series(&old)?;
                let values = old.get_values::<i32, _>(..)?;
                if values.len() != prior.len() {
                    bail!("invalid {name} gapfill trace length");
                }
                for (i, code) in prior.iter().enumerate() {
                    if *code != QC_OBSERVED && *code != QC_UNRESOLVED && unchanged[i] {
                        dest[i] = values[i];
                    }
                }
            }
        }
        Ok(())
    }
}

struct Fit {
    bias: BiasCorrection,
    regression: Option<(f64, f64)>,
    wet: Option<rain::WetQuantiles>,
}

impl Fit {
    fn train(slot: usize, pairs: &[(f64, f64)], min: usize) -> Option<Self> {
        let bias = slot_correction(slot, pairs, min).ok()?;
        let regression = if slot != 4 && slot != 7 && pairs.len() >= 12 {
            let n = pairs.len() as f64;
            let x = pairs.iter().map(|p| p.1).sum::<f64>() / n;
            let y = pairs.iter().map(|p| p.0).sum::<f64>() / n;
            let var = pairs.iter().map(|p| (p.1 - x).powi(2)).sum::<f64>();
            let cov = pairs.iter().map(|p| (p.1 - x) * (p.0 - y)).sum::<f64>();
            let slope = cov / var;
            (slope.is_finite() && slope > 0.).then_some((slope, y - slope * x))
        } else {
            None
        };
        let wet = if slot == 4 {
            rain::WetQuantiles::fit(pairs, min)
        } else {
            None
        };
        Some(Self {
            bias,
            regression,
            wet,
        })
    }
}

struct Series<'a> {
    slot: usize,
    short: usize,
    step: i64,
    range: std::ops::RangeInclusive<f64>,
    sun: Vec<f64>,
    saturation: &'a [f64],
    months: &'a [u32],
    donor: Option<&'a [f64]>,
    gauge: Option<&'a [f64]>,
    min: usize,
}

#[derive(Default)]
struct Models {
    monthly: BTreeMap<u32, Fit>,
    global: Option<Fit>,
    gauge: Option<BiasCorrection>,
    dry_matches: usize,
}

#[derive(Clone, Copy)]
struct Estimate {
    method: Method,
    value: f64,
    n: usize,
}

impl Series<'_> {
    fn models(&self, observed: &[f64]) -> Models {
        let mut models = Models::default();
        if let Some(gauge) = self.gauge {
            let pairs = observed
                .iter()
                .copied()
                .zip(gauge.iter().copied())
                .filter(|(y, x)| y.is_finite() && x.is_finite())
                .collect::<Vec<_>>();
            models.gauge = slot_correction(4, &pairs, self.min).ok();
        }
        if let Some(donor) = self.donor {
            let mut all = Vec::new();
            let mut by_month = BTreeMap::<u32, Vec<_>>::new();
            for (i, &y) in observed.iter().enumerate() {
                let x = donor[i];
                if y.is_finite() && self.range.contains(&x) {
                    all.push((y, x));
                    by_month.entry(self.months[i]).or_default().push((y, x));
                }
            }
            if self.slot == 4 {
                models.dry_matches = all.iter().filter(|&&(y, x)| y == 0. && x == 0.).count();
            }
            models.global = Fit::train(self.slot, &all, self.min);
            for (month, pairs) in by_month {
                if let Some(fit) = Fit::train(self.slot, &pairs, self.min) {
                    models.monthly.insert(month, fit);
                }
            }
        }
        models
    }

    fn diurnal(&self, obs: &[f64], i: usize) -> Option<Estimate> {
        if self.slot == 4 || 86400 % self.step != 0 {
            return None;
        }
        let day = (86400 / self.step) as usize;
        let mut sum = 0.;
        let mut count = 0;
        let mut sides = [false; 2];
        for days in 1..=14 {
            let delta = days * day;
            for (side, j) in [i.checked_sub(delta), i.checked_add(delta)]
                .into_iter()
                .enumerate()
            {
                let Some(j) = j.filter(|&j| j < obs.len() && obs[j].is_finite()) else {
                    continue;
                };
                let mut value = obs[j];
                if !self.sun.is_empty() {
                    // Estimate transmissivity at the same clock time. Near the
                    // horizon avoid amplifying noise by dividing by tiny cosines.
                    if self.sun[i] <= 0. {
                        value = 0.;
                    } else if self.sun[j] < 0.02 {
                        continue;
                    } else {
                        value *= self.sun[i] / self.sun[j];
                    }
                }
                if self.range.contains(&value) {
                    sides[side] = true;
                    sum += value;
                    count += 1;
                }
            }
            if days == 7 && count >= 3 && sides == [true, true] {
                break;
            }
        }
        (count >= 3 && sides == [true, true]).then_some(Estimate {
            method: if !self.sun.is_empty() { Solar } else { Mdv },
            value: sum / count as f64,
            n: count,
        })
    }

    fn pick(
        &self,
        i: usize,
        predictions: &[Estimate],
        preferred: &[Method],
    ) -> Result<Option<Estimate>> {
        if let Some(e) = preferred
            .iter()
            .find_map(|m| predictions.iter().find(|e| e.method == *m))
        {
            return Ok(Some(*e));
        }
        if let (Some(g), Some(x)) = (self.gauge, self.donor) {
            if self.range.contains(&g[i])
                && self.range.contains(&x[i])
                && (g[i] > 0.) != (x[i] > 0.)
            {
                bail!("邻站和 ERA5-Land 在第 {0} 步对有无降水判断不一致，验证依据不足。请核对时间或选择已核实的参考来源。Nearby gauge and ERA5-Land disagree on rain at step {0} without sufficient validation. Check timing or use one verified reference", i + 1);
            }
        }
        Ok(predictions
            .iter()
            .find(|e| !e.method.requires_validation())
            .copied())
    }

    // Dry steps may come from either side. A source that alone can supply a
    // positive estimate at any step must supply all rain in this gap.
    fn use_wet_gauge(
        &self,
        obs: &[f64],
        models: &Models,
        run: &GapRun,
        preferred: &[Method],
    ) -> Result<Option<bool>> {
        if run.len == 1 || self.gauge.is_none() || self.donor.is_none() {
            return Ok(None);
        }
        let mut required = None;
        let mut first_wet = None;
        for i in run.start..run.start + run.len {
            let choices = self.candidates(obs, models, run, i);
            let Some(best) = self.pick(i, &choices, preferred)? else {
                continue;
            };
            if best.value <= 0. {
                continue;
            }
            let gauge = best.method == Gauge;
            first_wet.get_or_insert(gauge);
            if choices.iter().any(|e| {
                e.value > 0.
                    && (e.method == Gauge) != gauge
                    && (!e.method.requires_validation() || preferred.contains(&e.method))
            }) {
                continue;
            }
            if required
                .replace(gauge)
                .is_some_and(|previous| previous != gauge)
            {
                bail!("降水缺口第 {0}–{1} 步需拼接邻站和 ERA5-Land 的非零雨量，可能重复计雨。请核对时区和起止标签，提供覆盖该段降雨的同一参考来源。Cannot combine mixed rain sources across steps {0}–{1}. Check timing and provide one reference covering the rain.", run.start + 1, run.start + run.len);
            }
        }
        Ok(required.or(first_wet))
    }

    fn candidates(&self, obs: &[f64], models: &Models, run: &GapRun, i: usize) -> Vec<Estimate> {
        let mut out = Vec::with_capacity(4);
        let mut add = |method, value: f64, n| {
            if self.range.contains(&value)
                && self
                    .saturation
                    .get(i)
                    .is_none_or(|&max| value <= max + 1e-12)
            {
                out.push(Estimate { method, value, n });
            }
        };
        if let (Some(g), Some(bias)) = (self.gauge, models.gauge) {
            add(Gauge, bias.apply(g[i]), bias.overlap);
        }
        let dark = self.sun.get(i).is_some_and(|&sun| sun <= 0.);
        let mut dark_fallback = false;
        let end = run.start + run.len;
        if run.start > 0 && end < obs.len() {
            let (l, r) = (obs[run.start - 1], obs[end]);
            let fraction = (i - run.start + 1) as f64 / (run.len + 1) as f64;
            if run.len <= self.short && l.is_finite() && r.is_finite() {
                if self.slot != 4 {
                    let v = l + (r - l) * fraction;
                    dark_fallback = dark && v > 0.;
                    if !dark_fallback {
                        add(Linear, v, 2);
                    }
                } else if l == 0.
                    && r == 0.
                    && !self.gauge.is_some_and(|g| g[i] > 0.)
                    && !self.donor.is_some_and(|x| x[i] > 0.)
                {
                    add(Dry, 0., 2);
                }
            }
            if run.len <= (86400 / self.step) as usize {
                // A dry-only overlap cannot calibrate rain intensity. Require
                // independent dry evidence at the gap itself before assigning zero.
                if self.slot == 4
                    && run.len > self.short
                    && l == 0.
                    && r == 0.
                    && models.global.is_none()
                    && models.dry_matches >= self.min
                    && self.donor.is_some_and(|x| x[i] == 0.)
                    && !self.gauge.is_some_and(|g| g[i] > 0.)
                {
                    add(ConfirmedDry, 0., models.dry_matches);
                }
                if let Some(e) = self.diurnal(obs, i) {
                    add(e.method, e.value, e.n);
                    // Adjust the diurnal cycle to measured temperature or Qair at both ends.
                    if matches!(self.slot, 1 | 2)
                        && run.len + 1 < (86400 / self.step) as usize
                        && l.is_finite()
                        && r.is_finite()
                    {
                        if let (Some(a), Some(b)) =
                            (self.diurnal(obs, run.start - 1), self.diurnal(obs, end))
                        {
                            let offset = (l - a.value) * (1. - fraction) + (r - b.value) * fraction;
                            add(AdjustedMdv, e.value + offset, e.n + a.n + b.n + 2);
                        }
                    }
                }
            }
        }
        let fit = models
            .monthly
            .get(&self.months[i])
            .or(models.global.as_ref());
        if let (Some(x), Some(fit)) = (self.donor, fit) {
            if self.range.contains(&x[i]) {
                let n = fit.bias.overlap;
                add(Bias, if dark { 0. } else { fit.bias.apply(x[i]) }, n);
                if self.slot == 4 {
                    add(RawRain, x[i], 0);
                }
                if let Some((slope, intercept)) = fit.regression {
                    add(Regression, slope * x[i] + intercept, n);
                }
                if let Some(wet) = &fit.wet {
                    add(Quantile, wet.predict(x[i]), n);
                }
            }
        }
        // A night-time zero imposed by solar geometry is no evidence for
        // interpolation over competing methods during daylight.
        if dark_fallback && out.is_empty() {
            out.push(Estimate {
                method: Linear,
                value: 0.,
                n: 2,
            });
        }
        out
    }
}

fn scores(method: Method, gap_steps: usize, pairs: &[(f64, f64)]) -> MethodSummary {
    let mut row = MethodSummary {
        method: NAMES[method as usize],
        gap_steps,
        validation: pairs.len(),
        ..Default::default()
    };
    if pairs.is_empty() {
        return row;
    }
    let n = pairs.len() as f64;
    let x = pairs.iter().map(|p| p.0).sum::<f64>() / n;
    let y = pairs.iter().map(|p| p.1).sum::<f64>() / n;
    let mut xx = 0.;
    let mut yy = 0.;
    let mut xy = 0.;
    let mut abs = 0.;
    let mut sq = 0.;
    for &(a, b) in pairs {
        xx += (a - x).powi(2);
        yy += (b - y).powi(2);
        xy += (a - x) * (b - y);
        abs += (a - b).abs();
        sq += (a - b).powi(2);
    }
    row.mae = Some(abs / n);
    row.rmse = Some((sq / n).sqrt());
    row.bias = Some(y - x);
    if xx > 0. && yy > 0. {
        row.correlation = Some((xy / (xx * yy).sqrt()).clamp(-1., 1.));
    }
    row
}

#[derive(Default)]
struct Validation {
    rows: BTreeMap<Method, MethodSummary>,
    preferred: Vec<Method>,
    strong: Vec<Method>,
}

fn season(month: u32) -> &'static str {
    match month {
        3..=5 => "MAM",
        6..=8 => "JJA",
        9..=11 => "SON",
        _ => "DJF",
    }
}

type Rankings = BTreeMap<Option<&'static str>, Validation>;
type Prediction = (f64, Vec<Estimate>);

fn rain_scores(
    pairs: &[(f64, f64)],
    len: usize,
    step: i64,
    season: Option<&'static str>,
) -> RainValidation {
    let mut rain = RainValidation {
        season,
        ..Default::default()
    };
    let mut total = 0.;
    let mut hit_error = 0.;
    let mut wet_error = 0.;
    // The 0.1 mm reporting threshold tolerates roundoff from float32 station rates.
    let wet = |mm: f64| mm >= 0.1 - 1e-7;
    for block in pairs.chunks_exact(len) {
        let obs = block.iter().map(|p| p.0).sum::<f64>() * step as f64;
        let pred = block.iter().map(|p| p.1).sum::<f64>() * step as f64;
        let error = (pred - obs).abs();
        total += error;
        if wet(obs) {
            wet_error += error;
        }
        rain.windows += 1;
        match (wet(obs), wet(pred)) {
            (true, true) => {
                rain.hits += 1;
                hit_error += error;
            }
            (true, false) => rain.misses += 1,
            (false, true) => rain.false_alarms += 1,
            _ => (),
        }
    }
    rain.hit_mae_mm = (rain.hits > 0).then_some(hit_error / rain.hits as f64);
    let wet_count = rain.hits + rain.misses;
    rain.wet_mae_mm = (wet_count > 0).then_some(wet_error / wet_count as f64);
    rain.amount_mae_mm = (rain.windows > 0).then_some(total / rain.windows as f64);
    rain
}

#[test]
fn rain_scores_distinguish_wet_hits_misses_false_alarms_and_trace_amounts() {
    let rates: Vec<_> = [(1., 2.), (0., 1.), (0.1, 0.), (0., 0.01)]
        .into_iter()
        .map(|(a, b)| (a / 1800., b / 1800.))
        .collect();
    let score = rain_scores(&rates, 1, 1800, Some("JJA"));
    assert_eq!(
        (score.windows, score.hits, score.misses, score.false_alarms),
        (4, 1, 1, 1)
    );
    assert_eq!(score.hit_mae_mm, Some(1.));
    assert_eq!(score.wet_mae_mm, Some(0.55));
    assert!((score.amount_mae_mm.unwrap() - 2.11 / 4.).abs() < 1e-10);
    assert_eq!(rain_scores(&rates[1..], 1, 1800, None).hit_mae_mm, None);
}

#[test]
fn rain_ranking_uses_common_whole_windows_and_requires_a_validated_comparison() {
    let series = Series {
        slot: 4,
        short: 1,
        step: 1800,
        range: 0.0..=0.1,
        sun: vec![],
        saturation: &[],
        months: &[],
        donor: None,
        gauge: None,
        min: 3,
    };
    let mut samples = Vec::new();
    for _ in 0..5 {
        for (obs, corrected, raw) in [(1., 0.8, 0.5), (0., 0., 0.5)] {
            samples.push((
                obs / 1800.,
                vec![
                    Estimate {
                        method: Bias,
                        value: corrected / 1800.,
                        n: 48,
                    },
                    Estimate {
                        method: RawRain,
                        value: raw / 1800.,
                        n: 0,
                    },
                ],
            ));
        }
    }
    samples[9].1.pop();
    let compare =
        |s: &[Prediction]| rank(&series, &s.chunks_exact(2).collect::<Vec<_>>(), Some("MAM"));
    let valid = compare(&samples);
    assert_eq!(valid.preferred, [RawRain, Bias]);
    for row in valid.rows.values() {
        assert_eq!(row.validation, 8);
        assert_eq!(row.rain.as_ref().unwrap().windows, 4);
    }
    // Lower overall MAE from predicting dry intervals cannot hide worse wet events.
    let mut dry_dominated = samples.clone();
    for (obs, forecasts) in dry_dominated.iter_mut().take(8).skip(6) {
        *obs = 0.;
        forecasts[0].value = 1. / 1800.;
        forecasts[1].value = 0.;
    }
    dry_dominated[0].1[1].value = 1.5 / 1800.;
    assert_eq!(compare(&dry_dominated).preferred, [Bias]);
    samples[0].1[0].value = 0.;
    samples[2].1[0].value = 0.;
    let insufficient = compare(&samples);
    assert!(insufficient.preferred.is_empty());
    assert!(!insufficient.rows[&RawRain].rain.as_ref().unwrap().ranked);
}

#[test]
fn sparse_rain_seasons_use_the_pooled_ranking() {
    let mut months = [7; 200];
    months[..100].fill(12);
    let mut rain = [0.; 200];
    rain[..100].fill(0.001);
    let series = Series {
        slot: 4,
        short: 1,
        step: 1800,
        range: 0.0..=0.1,
        sun: vec![],
        saturation: &[],
        months: &months,
        donor: Some(&rain),
        gauge: None,
        min: 3,
    };
    let rankings = validate(&series, &rain, 1);
    assert_eq!(rankings[&None].preferred, [Bias, RawRain]);
    assert!(rankings.contains_key(&Some("DJF")));
    assert!(!rankings.contains_key(&Some("JJA")));
    let row = &rankings[&Some("DJF")].rows[&RawRain];
    assert_eq!(row.rain.as_ref().unwrap().season, Some("DJF"));
    assert_eq!(
        row.validation * 2,
        rankings[&None].rows[&RawRain].validation
    );
}

#[test]
fn rain_validation_requires_predicting_rain_in_separate_blocks() {
    // Only the bin edges are wet in the reference, outside every holdout.
    let obs = [0.001; 100];
    let edges: Vec<_> = (0..100)
        .map(|i| if i % 5 == 0 { 0.001 } else { 0. })
        .collect();
    let rank = |donor: &[f64], len| {
        validate(
            &Series {
                slot: 4,
                short: 1,
                step: 1800,
                range: 0.0..=0.1,
                sun: vec![],
                saturation: &[],
                months: &[1; 100],
                donor: Some(donor),
                gauge: None,
                min: 3,
            },
            &obs,
            len,
        )
        .remove(&None)
        .unwrap()
        .preferred
    };
    assert!(rank(&edges, 1).is_empty());
    assert_eq!(rank(&obs, 1), [Bias, RawRain]);
    let mut one_storm = [0.; 100];
    one_storm[..16].fill(0.001);
    assert!(rank(&one_storm, 3).is_empty());
    assert_eq!(rank(&obs, 3), [Bias, RawRain]);
}

#[test]
fn joint_rain_seeks_more_evidence_without_weakening_admission() {
    // The original 32 windows hit only two of these showers.
    let showers: Vec<_> = (0..1000)
        .map(|i| if i % 24 == 0 { 0.001 } else { 0. })
        .collect();
    let compare = |observed: &[f64], gauge: Option<&[f64]>| {
        let series = Series {
            slot: 4,
            short: 3,
            step: 3600,
            range: 0.0..=0.1,
            sun: vec![],
            saturation: &[],
            months: &[1; 1000],
            donor: Some(observed),
            gauge,
            min: 48,
        };
        validate(&series, observed, 1).remove(&None).unwrap()
    };
    let grid = compare(&showers, None);
    assert_eq!(grid.rows[&Bias].validation, 32);
    assert!(grid.preferred.is_empty());
    let joint = compare(&showers, Some(&showers));
    assert_eq!(joint.rows[&Gauge].validation, 128);
    assert!(joint.preferred.contains(&Gauge) && joint.preferred.contains(&Bias));

    let wet = [0.001; 1000];
    assert_eq!(compare(&wet, Some(&wet)).rows[&Gauge].validation, 32);
    let mut isolated = [0.; 1000];
    isolated[25] = 0.001;
    assert!(compare(&isolated, Some(&isolated)).preferred.is_empty());
}

// Use disjoint blocks spread across the record. The training subset is frozen
// before any estimate is made, even for daily analogues and wet-day quantiles.
fn validate(series: &Series, observed: &[f64], len: usize) -> Rankings {
    let periods = if series.slot == 4 {
        series
            .months
            .iter()
            .map(|&m| season(m))
            .collect::<BTreeSet<_>>()
            .len()
    } else {
        1
    };
    let blocks = (32 * periods).min(observed.len() / len / 5);
    let mut rankings = validate_blocks(series, observed, len, blocks, series.slot == 4);
    if series.slot != 4 || series.gauge.is_none() || series.donor.is_none() {
        return rankings;
    }
    // Sparse showers can leave one reference below the three-hit threshold.
    // Retry the pooled comparison only, keeping supported seasonal choices.
    let current = rankings
        .get(&None)
        .map(|v| v.preferred.as_slice())
        .unwrap_or_default();
    if current.contains(&Gauge) && current.contains(&Bias) {
        return rankings;
    }
    let measured = observed.iter().filter(|x| x.is_finite()).count();
    let expanded = (128 * periods).min(measured / len / 5);
    if expanded <= blocks {
        return rankings;
    }
    if let Some(pool) = validate_blocks(series, observed, len, expanded, false)
        .remove(&None)
        .filter(|v| improves_rain_choice(current.first().copied(), v))
    {
        rankings.insert(None, pool);
    }
    rankings
}

fn improves_rain_choice(current: Option<Method>, pool: &Validation) -> bool {
    let Some(&best) = pool.preferred.first() else {
        return false;
    };
    let Some(old) = current else {
        return true;
    };
    // Only compare methods admitted on the same complete windows. Mean rate
    // bias has the same ordering as total bias on this common time span.
    if (best == Gauge) == (old == Gauge) || !pool.preferred.contains(&old) {
        return false;
    }
    let (winner, incumbent) = (&pool.rows[&best], &pool.rows[&old]);
    let (Some(new), Some(previous)) = (&winner.rain, &incumbent.rain) else {
        return false;
    };
    new.wet_mae_mm
        .zip(previous.wet_mae_mm)
        .is_some_and(|(a, b)| a < b)
        && new.misses <= previous.misses
        && new.false_alarms <= previous.false_alarms
        && winner
            .bias
            .zip(incumbent.bias)
            .is_some_and(|(a, b)| a.abs() <= b.abs())
}

#[test]
fn joint_rain_switch_requires_a_wet_gain_without_extra_errors_or_volume_bias() {
    let row = |wet, misses, false_alarms, bias| MethodSummary {
        bias: Some(bias),
        rain: Some(RainValidation {
            wet_mae_mm: Some(wet),
            misses,
            false_alarms,
            ..Default::default()
        }),
        ..Default::default()
    };
    let switch = |candidate| {
        let pool = Validation {
            preferred: vec![Gauge, Bias],
            rows: BTreeMap::from([(Gauge, candidate), (Bias, row(1., 1, 2, 0.2))]),
            ..Default::default()
        };
        assert!(!improves_rain_choice(Some(RawRain), &pool));
        improves_rain_choice(Some(Bias), &pool)
    };
    assert!(switch(row(0.5, 1, 2, -0.2)));
    assert!(!switch(row(1., 0, 0, 0.)));
    assert!(!switch(row(0.5, 2, 0, 0.)));
    assert!(!switch(row(0.5, 0, 3, 0.)));
    assert!(!switch(row(0.5, 0, 0, -0.3)));
}

fn validate_blocks(
    series: &Series,
    observed: &[f64],
    len: usize,
    blocks: usize,
    seasonal: bool,
) -> Rankings {
    let mut train = observed.to_vec();
    let mut runs = Vec::new();
    for bin in 0..blocks {
        let left = bin * observed.len() / blocks;
        let right = (bin + 1) * observed.len() / blocks;
        let span = right - left - len - 1;
        let offset = (bin * 37 + 13) % span;
        // Look for a complete observed interval within the bin. Code 5,
        // previous repairs and QC failures are missing in 'observed'.
        let mut streak = 0;
        let mut first = None;
        let mut start = None;
        for (index, value) in observed[left..right].iter().enumerate() {
            if !value.is_finite() {
                streak = 0;
                continue;
            }
            streak += 1;
            if streak >= len + 2 {
                let candidate = left + index - len;
                first.get_or_insert(candidate);
                if candidate > left + offset {
                    start = Some(candidate);
                    break;
                }
            }
        }
        let start = start.or(first);
        if let Some(start) = start {
            train[start..start + len].fill(f64::NAN);
            runs.push(GapRun { start, len });
        }
    }
    if runs.len() < 2 {
        return Rankings::new();
    }
    let models = series.models(&train);
    let mut results = Vec::new();
    for run in &runs {
        for (i, &truth) in observed.iter().enumerate().skip(run.start).take(run.len) {
            let predictions = series.candidates(&train, &models, run, i);
            results.push((truth, predictions));
        }
    }
    let blocks: Vec<_> = results.chunks_exact(len).collect();
    let mut rankings = Rankings::from([(None, rank(series, &blocks, None))]);
    if seasonal {
        let mut groups = BTreeMap::<_, Vec<_>>::new();
        for (run, block) in runs.iter().zip(blocks) {
            groups
                .entry(season(series.months[run.start]))
                .or_default()
                .push(block);
        }
        for (key, group) in groups {
            if group.len() >= 3 {
                let local = rank(series, &group, Some(key));
                if local.preferred.len() >= 2 {
                    rankings.insert(Some(key), local);
                }
            }
        }
    }
    rankings
}

fn rank(series: &Series, blocks: &[&[Prediction]], season: Option<&'static str>) -> Validation {
    let mut validation = Validation::default();
    let len = blocks[0].len();
    let rain = series.slot == 4;
    let mut counts = BTreeMap::<Method, usize>::new();
    for &block in blocks {
        for (_, predictions) in block {
            for e in predictions {
                *counts.entry(e.method).or_default() += 1;
            }
        }
    }
    // Compare only predictions for the same instants. A candidate that rarely
    // covers the holdout must not win by predicting just the easiest points.
    let eligible = counts
        .iter()
        .filter_map(|(&m, &n)| {
            let coverage = if rain {
                blocks
                    .iter()
                    .filter(|b| b.iter().all(|(_, p)| p.iter().any(|e| e.method == m)))
                    .count()
                    * len
            } else {
                n
            };
            (coverage * 4 >= blocks.len() * len * 3 && !matches!(m, Dry | ConfirmedDry))
                .then_some(m)
        })
        .collect::<Vec<_>>();
    let common = |(_, p): &Prediction| eligible.iter().all(|m| p.iter().any(|e| e.method == *m));
    for &m in counts.keys() {
        let comparable = eligible.contains(&m);
        let mut pairs = Vec::new();
        for &block in blocks {
            let start = pairs.len();
            for prediction in block {
                if comparable && !common(prediction) {
                    continue;
                }
                if let Some(e) = prediction.1.iter().find(|e| e.method == m) {
                    pairs.push((prediction.0, e.value));
                }
            }
            // Never splice partial rain windows into one total.
            if rain && pairs.len() - start != len {
                pairs.truncate(start);
            }
        }
        let mut row = scores(m, len, &pairs);
        let mut ranked = comparable && pairs.len() >= 8.max(len * 2);
        if rain {
            let mut stats = rain_scores(&pairs, len, series.step, season);
            let simultaneous = pairs
                .chunks_exact(len)
                .filter(|w| w.iter().any(|&(obs, pred)| obs > 0. && pred > 0.))
                .count();
            ranked &= stats.windows * 4 >= blocks.len() * 3 && stats.hits >= 3 && simultaneous >= 3;
            stats.ranked = ranked;
            row.rain = Some(stats);
        }
        if ranked {
            validation.preferred.push(m);
            let mean = pairs.iter().map(|x| x.0).sum::<f64>() / pairs.len() as f64;
            let sd = (pairs.iter().map(|x| (x.0 - mean).powi(2)).sum::<f64>() / pairs.len() as f64)
                .sqrt();
            if pairs.len() >= 24.max(6 * len)
                && row.correlation.is_some_and(|r| r >= 0.9)
                && row.rmse.is_some_and(|v| v <= 0.5 * sd)
            {
                validation.strong.push(m);
            }
        }
        validation.rows.insert(m, row);
    }
    // Compare on the same observed wet windows, including misses.
    if rain {
        let baseline = validation
            .rows
            .get(&Bias)
            .and_then(|r| r.rain.as_ref())
            .filter(|r| r.ranked)
            .and_then(|r| r.wet_mae_mm);
        for method in [RawRain, Quantile] {
            if let Some(stats) = validation
                .rows
                .get_mut(&method)
                .and_then(|r| r.rain.as_mut())
            {
                if !stats
                    .wet_mae_mm
                    .zip(baseline)
                    .is_some_and(|(err, base)| err <= base)
                {
                    stats.ranked = false;
                    validation.preferred.retain(|&m| m != method);
                }
            }
        }
    }
    validation.preferred.sort_by(|a, b| {
        let key = |m: &Method| {
            let row = &validation.rows[m];
            (row.rain.as_ref().and_then(|r| r.amount_mae_mm), row.rmse)
        };
        key(a)
            .partial_cmp(&key(b))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    validation
}

pub(super) struct Outcome {
    pub trace: Trace,
    pub methods: Vec<MethodSummary>,
    pub fit: Option<CorrectionFit>,
}

pub(super) struct Clock<'a> {
    pub utc: &'a [i64],
    pub months_with_previous: Vec<u32>,
    pub lat: f64,
    pub lon: f64,
    pub start_label: bool,
}

impl Clock<'_> {
    pub(super) fn months(&self, slot: usize) -> &[u32] {
        if matches!(slot, 4 | 7 | 8) && !self.start_label {
            &self.months_with_previous[..self.utc.len()]
        } else {
            &self.months_with_previous[1..]
        }
    }

    pub(super) fn sun(&self, step: i64) -> Vec<f64> {
        // A midpoint solar angle cannot represent a daily or longer mean.
        if step >= 86400 {
            return Vec::new();
        }
        self.utc
            .iter()
            .map(|&utc| {
                let mid = if self.start_label {
                    utc + step / 2
                } else {
                    utc - step / 2
                };
                let days = mid.div_euclid(86400);
                let year = crate::civil_from_days(days).0;
                let day = (days - crate::days_from_civil(year, 1, 1) + 1) as f64
                    + mid.rem_euclid(86400) as f64 / 86400.;
                colm_core::orbital_cosine_zenith(day, self.lon.to_radians(), self.lat.to_radians())
                    .max(0.)
            })
            .collect()
    }
}

pub(super) fn select(
    local: &mut LocalRepair,
    plan: &RepairPlan,
    slot: usize,
    clock: &Clock,
    donor: Option<&[f64]>,
) -> Result<Outcome> {
    let n = local.values.len();
    let mut trace = Trace::new(n);
    let mut methods = Vec::new();
    let runs = analyze_gaps(&local.values, plan.short_gap_max).runs;
    let mut derived = BTreeMap::<usize, usize>::new();
    for run in &local.gap.runs {
        for i in run.start..run.start + run.len {
            if local.qc[i] == QC_DERIVED {
                trace.method[i] = Derived as i32;
                trace.confidence[i] = 1;
                *derived.entry(run.len).or_default() += 1;
            }
        }
    }
    for (len, count) in derived {
        methods.push(MethodSummary {
            filled: count,
            ..scores(Derived, len, &[])
        });
    }
    if runs.is_empty() {
        return Ok(Outcome {
            trace,
            methods,
            fit: None,
        });
    }
    let step = clock.utc[1] - clock.utc[0];
    let (min, max) = physical_range(slot, local.scalar_wind)?;
    let gauge = if slot == 4 {
        plan.rain_reference
            .as_deref()
            .map(|p| rain::nearby(p, clock.utc, step, clock.start_label))
            .transpose()?
    } else {
        None
    };
    let series = Series {
        slot,
        step,
        short: plan.short_gap_max,
        range: min..=max,
        saturation: &local.saturation,
        sun: if slot == 7 { clock.sun(step) } else { vec![] },
        months: clock.months(slot),
        donor,
        gauge: gauge.as_deref(),
        min: plan.min_overlap,
    };
    let observed = local
        .values
        .iter()
        .enumerate()
        .map(|(i, &v)| if local.measured(i) { v } else { f64::NAN })
        .collect::<Vec<_>>();
    let models = series.models(&observed);
    let mut fallback_months = BTreeSet::new();
    let mut by_len = BTreeMap::new();
    for run in runs {
        let validate_length = by_len.len() < 16 && run.len <= 4096;
        let rankings = by_len.entry(run.len).or_insert_with(|| {
            if validate_length {
                validate(&series, &observed, run.len)
            } else {
                Rankings::new()
            }
        });
        let group = Some(season(series.months[run.start]));
        let key = if rankings.contains_key(&group) {
            group
        } else {
            None
        };
        let ranked = rankings.entry(key).or_default();
        // Rainfall is ranked by whole-window totals. Switching sources mid-storm
        // can count the same shower twice if one series is missing a step.
        let interval = run.start..run.start + run.len;
        let whole = if slot == 4 && run.len > 1 && ranked.preferred.len() > 1 {
            ranked.preferred.iter().find(|&&method| {
                interval.clone().all(|i| {
                    series
                        .candidates(&observed, &models, &run, i)
                        .iter()
                        .any(|e| e.method == method)
                })
            })
        } else {
            None
        };
        let preferred = whole.map_or(ranked.preferred.as_slice(), std::slice::from_ref);
        let use_gauge = if whole.is_none() {
            series.use_wet_gauge(&observed, &models, &run, preferred)?
        } else {
            None
        };
        for i in interval {
            let mut predictions = series.candidates(&observed, &models, &run, i);
            let Some(mut e) = series.pick(i, &predictions, preferred)? else {
                continue;
            };
            if let Some(gauge) = use_gauge.filter(|&g| e.value > 0. && (e.method == Gauge) != g) {
                predictions.retain(|p| p.value > 0. && (p.method == Gauge) == gauge);
                e = series
                    .pick(i, &predictions, preferred)?
                    .context("no consistent precipitation reference")?;
            }
            let row = ranked
                .rows
                .entry(e.method)
                .or_insert_with(|| scores(e.method, run.len, &[]));
            row.filled += 1;
            local.values[i] = e.value;
            local.qc[i] = e.method.qc();
            if e.method.qc() == QC_ERA5_CORRECTED && !models.monthly.contains_key(&series.months[i])
            {
                fallback_months.insert(series.months[i]);
            }
            trace.method[i] = e.method as i32;
            trace.samples[i] = i32::try_from(if e.method == RawRain {
                row.validation
            } else {
                e.n
            })?;
            trace.confidence[i] = if slot == 4 || !ranked.preferred.contains(&e.method) {
                1
            } else if ranked.preferred.len() >= 2 && ranked.strong.contains(&e.method) {
                3
            } else {
                2
            };
        }
    }
    for rankings in by_len.into_values() {
        for ranked in rankings.into_values() {
            if slot != 4 || ranked.rows.values().any(|m| m.filled > 0) {
                methods.extend(ranked.rows.into_values());
            }
        }
    }
    let fit = models
        .global
        .filter(|_| trace.method.contains(&(Bias as i32)))
        .map(|g| CorrectionFit {
            global: g.bias,
            monthly: models
                .monthly
                .into_iter()
                .map(|(m, f)| (m, f.bias))
                .collect(),
            fallback_months,
        });
    Ok(Outcome {
        trace,
        methods,
        fit,
    })
}

pub(super) fn external(qc: &[u8]) -> Outcome {
    let mut trace = Trace::new(qc.len());
    let mut row = scores(External, qc.len(), &[]);
    for (i, &q) in qc.iter().enumerate() {
        if q == QC_EXTERNAL {
            trace.method[i] = External as i32;
            trace.confidence[i] = 1;
            row.filled += 1;
        }
    }
    Outcome {
        trace,
        methods: vec![row],
        fit: None,
    }
}
