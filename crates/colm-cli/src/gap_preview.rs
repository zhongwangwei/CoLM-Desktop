//! Read one small window, without loading a whole station history into the GUI.
use std::path::Path;

use anyhow::{ensure, Context, Result};
use netcdf::Extent;
use serde_json::{json, Value};

pub(crate) fn show(path: &Path, variable: &str, focus: Option<usize>) -> Result<()> {
    println!("{}", preview(path, variable, focus)?);
    Ok(())
}

fn preview(path: &Path, name: &str, focus: Option<usize>) -> Result<Value> {
    const WINDOW: usize = 96;
    const BLOCK: usize = 8192;
    ensure!(
        !name.is_empty() && !name.contains(['/', '\0']),
        "invalid variable name"
    );
    let file = netcdf::open(path)?;
    let time = file.variable("time").context("missing time")?;
    let values = file
        .variable(name)
        .with_context(|| format!("missing {name}"))?;
    let flags = file
        .variable(&format!("{name}_gapfill_qc"))
        .with_context(|| format!("missing {name}_gapfill_qc"))?;
    ensure!(
        time.dimensions().len() == 1 && time.len() > 0,
        "expected a point time axis"
    );
    let axis = time.dimensions()[0].name();
    let steps = time.len();
    ensure!(focus.is_none_or(|i| i < steps), "focus outside time axis");
    let method = file.variable(&format!("{name}_gapfill_method"));
    let confidence = file.variable(&format!("{name}_gapfill_confidence"));
    for var in [&values, &flags]
        .into_iter()
        .chain(&method)
        .chain(&confidence)
    {
        let dims = var.dimensions();
        ensure!(
            dims.iter().filter(|dim| dim.name() == axis).count() == 1
                && dims
                    .iter()
                    .all(|dim| dim.len() == if dim.name() == axis { steps } else { 1 }),
            "{} is not a point series on the time axis",
            var.name()
        );
    }
    let slice = |v: &netcdf::Variable<'_>, range: std::ops::Range<usize>| {
        v.dimensions()
            .iter()
            .map(|d| {
                if d.name() == axis {
                    Extent::from(range.clone())
                } else {
                    Extent::Index(0)
                }
            })
            .collect::<Vec<_>>()
    };
    let block =
        |i: usize| flags.get_values::<u8, _>(slice(&flags, i..steps.min(i.saturating_add(BLOCK))));
    let focus = if let Some(i) = focus {
        i
    } else {
        // Prefer a current repair over values already filled in the source.
        let mut first = None;
        for i in (0..steps).step_by(BLOCK) {
            let qc = block(i)?;
            if let Some(j) = qc.iter().position(|&f| f != 0 && f != 5) {
                first = Some(i + j);
                break;
            }
            if first.is_none() {
                first = qc.iter().position(|&f| f == 5).map(|j| i + j);
            }
        }
        first.unwrap_or(0)
    };
    let (mut prev_gap, mut next_gap, mut gap_start, mut gap_end) = (None, None, None, None);
    let mut previous = 0;
    // Keep one run across block boundaries, even when the method changes mid-gap.
    'blocks: for i in (0..steps).step_by(BLOCK) {
        for (j, flag) in block(i)?.into_iter().enumerate() {
            let kind = match flag {
                1..=4 | 6 => 1,
                0 | 5 | 9 => flag,
                _ => anyhow::bail!("unknown gap-fill flag"),
            };
            if kind == previous {
                continue;
            }
            let step = i + j;
            previous = kind;
            if step > focus {
                if gap_start.is_some() && gap_end.is_none() {
                    gap_end = Some(step);
                }
                if kind != 0 {
                    next_gap = Some(step);
                    break 'blocks;
                }
            } else {
                if gap_start.is_some() {
                    prev_gap = gap_start;
                }
                gap_start = (kind != 0).then_some(step);
            }
        }
    }
    if gap_start.is_some() && gap_end.is_none() {
        gap_end = Some(steps);
    }
    let start = focus
        .saturating_sub(WINDOW / 2)
        .min(steps.saturating_sub(WINDOW));
    let range = start..start + steps.min(WINDOW);
    let qc = flags.get_values::<u8, _>(slice(&flags, range.clone()))?;
    let data = values.get_values::<f64, _>(slice(&values, range.clone()))?;
    let trace = |var: netcdf::Variable<'_>| var.get_values::<i32, _>(slice(&var, range.clone()));
    let method = method.map(trace).transpose()?;
    let confidence = confidence.map(trace).transpose()?;
    let times = time.get_values::<f64, _>(range)?;
    ensure!(
        qc.iter().all(|&f| matches!(f, 0..=6 | 9)),
        "unknown gap-fill flag"
    );
    ensure!(
        times.iter().all(|t| t.is_finite()),
        "invalid time in preview"
    );
    Ok(json!({
        "variable": name, "units": super::variable_units(&file, name).unwrap_or_default(),
        "time_units": super::variable_units(&file, "time").unwrap_or_default(),
        "focus": focus, "prev_gap": prev_gap, "next_gap": next_gap,
        "gap_start": gap_start, "gap_end": gap_end, "method": method, "confidence": confidence,
        "times": times, "values": data, "qc": qc, "start": start, "steps": steps
    }))
}

#[cfg(test)]
mod tests {
    #[test]
    fn preview_reads_a_point_window_across_a_block_boundary() {
        let _guard = crate::netcdf_test_guard();
        let path = std::env::temp_dir().join(format!("colm-gap-preview-{}.nc", std::process::id()));
        let n = 8448;
        {
            let mut file = netcdf::create(&path).unwrap();
            file.add_dimension("time", n).unwrap();
            file.add_dimension("site", 1).unwrap();
            let time: Vec<_> = (0..n).map(|i| i as f64).collect();
            file.add_variable::<f64>("time", &["time"])
                .unwrap()
                .put_values(&time, ..)
                .unwrap();
            file.add_variable::<f64>("Qair", &["site", "time"])
                .unwrap()
                .put_values(&time, ..)
                .unwrap();
            let mut qc = vec![0i16; n];
            qc[1] = 5;
            qc[8191..8370].fill(6);
            qc[8193] = 3;
            qc[8370] = 9;
            qc[n - 1] = 1;
            for (name, value) in [("Qair_gapfill_method", 13), ("Qair_gapfill_confidence", 1)] {
                file.add_variable::<i32>(name, &["time"])
                    .unwrap()
                    .put_value(value, 8193)
                    .unwrap();
            }
            file.add_variable::<i16>("Qair_gapfill_qc", &["site", "time"])
                .unwrap()
                .put_values(&qc, ..)
                .unwrap();
        }
        let result = super::preview(&path, "Qair", None).unwrap();
        assert_eq!(result["focus"], 8191);
        assert_eq!(result["gap_start"], 8191);
        assert_eq!(result["gap_end"], 8370);
        assert_eq!(result["prev_gap"], 1);
        assert_eq!(result["next_gap"], 8370);
        assert_eq!(result["qc"].as_array().unwrap().len(), 96);
        assert_eq!(result["qc"][48], 6);
        assert_eq!(result["times"][50], 8193.0);
        assert_eq!(result["values"][50], 8193.0);
        assert_eq!(result["method"][50], 13);
        assert_eq!(result["confidence"][50], 1);
        let mid = super::preview(&path, "Qair", Some(8320)).unwrap();
        assert_eq!(mid["prev_gap"], 1);
        assert_eq!(mid["gap_start"], 8191);
        assert_eq!(mid["next_gap"], 8370);
        let valid = super::preview(&path, "Qair", Some(8371)).unwrap();
        assert!(valid["gap_start"].is_null() && valid["gap_end"].is_null());
        assert_eq!(valid["prev_gap"], 8370);
        assert_eq!(valid["next_gap"], n - 1);
        let last = super::preview(&path, "Qair", Some(n - 1)).unwrap();
        assert_eq!(last["gap_end"], n);
        assert!(last["next_gap"].is_null());
        assert!(super::preview(&path, "invalid", None).is_err());
        assert!(super::preview(&path, "Qair", Some(n)).is_err());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn old_file_without_traces_can_show_upstream_or_only_valid_steps() {
        let _guard = crate::netcdf_test_guard();
        let path = std::env::temp_dir().join(format!("colm-gap-old-{}.nc", std::process::id()));
        {
            let mut f = netcdf::create(&path).unwrap();
            f.add_dimension("time", 3).unwrap();
            for key in ["time", "Tair", "Qair"] {
                f.add_variable::<f64>(key, &["time"])
                    .unwrap()
                    .put_values(&[1., 2., 3.], ..)
                    .unwrap();
            }
            for (key, flags) in [("Tair", [0u8; 3]), ("Qair", [5, 0, 5])] {
                f.add_variable::<u8>(&format!("{key}_gapfill_qc"), &["time"])
                    .unwrap()
                    .put_values(&flags, ..)
                    .unwrap();
            }
        }
        let valid = super::preview(&path, "Tair", None).unwrap();
        assert!(valid["gap_start"].is_null() && valid["next_gap"].is_null());
        let upstream = super::preview(&path, "Qair", None).unwrap();
        assert!(upstream["method"].is_null() && upstream["confidence"].is_null());
        assert_eq!(upstream["gap_start"], 0);
        assert_eq!(upstream["gap_end"], 1);
        assert_eq!(upstream["next_gap"], 2);
        std::fs::remove_file(path).unwrap();
    }
}
