//! 用 **整场统计判据**（`docs/design.md` §8.1 的 Tier 3）判一份 history。
//!
//! ```text
//! tier3-check <history.nc> --observation <obs.nc> [--tolerances oracle/tolerances.toml]
//! ```
//!
//! 预热小时数与两条 R² 下限都从 `[tier3.baselines]` 读，命令行上不给 ——
//! n 随预热变，两边分开写迟早对不上。基线里还写着它对哪些 history 文件名
//! 成立；不沾边的文件直接报"不在作用域内"并以 0 退出，而不是拿湿季的
//! 0.999/0.85 去卡冬季窗口、再报一个假的回归。
//!
//! 为什么需要它：`oracle/tests/metrics.rs` 把 §2.8/§2.8b 那六行指标钉在**黄金
//! 文件**上 —— 它证明的是"Fortran 产出与观测吻合"，也就是基线本身没写错。
//! 而"Rust 产出是否也落在同一条基线上"从来没有被测过：湿季窗口此前连跑都跑不
//! 起来，干季窗口虽然有 Rust 输出，却只与黄金逐变量比过。
//!
//! 逐变量比与整场统计是**互相独立**的两把尺子。实测 `CN-Cng`（干季）逐变量
//! tier2 有 38 条超容差，而它的 `f_rnet` 与观测的 R² 是 0.990 —— 一个忠实移植
//! 的舍入残差不影响统计等价，反过来统计等价也盖不住一条抄错的公式。
//!
//! 三条刻意的接口选择：
//!
//! * **观测文件必须显式给。** 与 `golden-run` 对 `PLUMBER2_ROOT` 的态度一致：
//!   第三方数据不入库，路径就不能是隐含约定。
//! * **判定阈值与作用域只从 `tolerances.toml` 的 `[tier3.baselines]` 读。**
//!   内联这两个数会让"基线"分裂成两份，而 `metrics.rs` 用的正是同一份来源。
//!
//! 退出码：落在作用域内且任一条基线不达标即非零；不在作用域内一律 0。

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{bail, ensure, Context, Result};
use colm_hist::metric::compute;
use colm_hist::obs::{read_1d, time_units};
use colm_hist::pair::{pair, Series};
use colm_hist::time::model_seconds_from_units;
use oracle::tolerances::Tolerances;

/// 观测变量名 → history 变量名。与 `metrics.rs` 的六行表同源。
const ROWS: [(&str, &str); 3] = [("Rnet", "f_rnet"), ("Qh", "f_fsena"), ("Qle", "f_lfevpa")];

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("tier3-check: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn meets_baseline(r2: f64, minimum: f64) -> bool {
    (0.0..=1.0).contains(&minimum) && r2.is_finite() && r2 >= minimum
}

#[test]
fn undefined_correlation_cannot_pass_a_baseline() {
    assert!(!meets_baseline(f64::NAN, 0.5));
    assert!(!meets_baseline(f64::INFINITY, 0.5));
    assert!(meets_baseline(0.5, 0.5));
    assert!(!meets_baseline(0.5, f64::NEG_INFINITY));
}

fn history_step(seconds: &[f64]) -> Result<f64> {
    ensure!(
        seconds.len() >= 2,
        "history needs at least two time records"
    );
    for pair in seconds.windows(2) {
        let step = pair[1] - pair[0];
        ensure!(
            step.is_finite() && step > 0.0,
            "history time must be finite and strictly increasing"
        );
    }
    Ok(seconds[1] - seconds[0])
}

#[test]
fn later_invalid_time_records_cannot_pass_the_axis_check() {
    for invalid in [1.0, 0.0, f64::NAN, f64::INFINITY] {
        assert!(history_step(&[0.0, 1.0, invalid]).is_err());
    }
    assert_eq!(history_step(&[0.0, 1800.0]).unwrap(), 1800.0);
}

fn run() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let history =
        PathBuf::from(args.next().context(
            "usage: tier3-check <history.nc> --observation <obs.nc> [--tolerances <path>]",
        )?);
    let mut observation: Option<PathBuf> = None;
    let mut tolerances_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tolerances.toml");
    while let Some(a) = args.next() {
        match a.as_str() {
            "--observation" => {
                observation = Some(PathBuf::from(
                    args.next().context("--observation needs a path")?,
                ))
            }
            "--tolerances" => {
                tolerances_path = PathBuf::from(args.next().context("--tolerances needs a path")?)
            }
            other => bail!("unknown argument: {other}"),
        }
    }
    let observation = observation.context("--observation is required")?;

    let baselines = Tolerances::load(&tolerances_path)?.tier3_baselines()?;
    if !baselines.covers(&history) {
        println!(
            "  {} is not covered by [tier3.baselines] (which names {:?}); nothing to judge",
            history.display(),
            baselines.history_suffixes
        );
        return Ok(());
    }
    let spinup_hours = baselines.spinup_hours;
    let obs_units = time_units(&observation)?;
    let o_t = read_1d(&observation, "time").context("observation time")?;
    let m_t = read_1d(&history, "time").context("history time")?;
    // 观测的时间原点写在它自己的 `units` 里，不一定是元旦（实测 AU-Preston 是
    // 从 03:30 起）。用年份硬推会把两条序列整体错开，而错开之后 R² 只会更低，
    // 于是错的那一方反而"看起来更保守" —— 所以这里必须解析 units。
    let m_sec = model_seconds_from_units(&m_t, &obs_units).with_context(|| {
        format!(
            "cannot understand the observation time units {obs_units:?}; \
             the model axis is minutes since 1900 and needs a `seconds since ...` origin"
        )
    })?;
    let step_seconds = history_step(&m_sec)?;
    ensure!(
        o_t.iter().all(|t| t.is_finite()),
        "observation time contains non-finite labels"
    );
    // Use elapsed time even when a history record is missing.
    let spinup_steps = m_sec.partition_point(|time| time - m_sec[0] < spinup_hours * 3600.0);

    println!(
        "  window: {} -> {} ({} steps, first interval {} s), spin-up {} h = {} steps",
        m_t.first().copied().unwrap_or_default(),
        m_t.last().copied().unwrap_or_default(),
        m_t.len(),
        step_seconds,
        spinup_hours,
        spinup_steps
    );

    let mut worst: Vec<String> = Vec::new();
    for (obs_name, model_name) in ROWS {
        let o_v = read_1d(&observation, obs_name).context("observation values")?;
        let o_q = read_1d(&observation, &format!("{obs_name}_qc")).context("observation qc")?;
        let m_v = read_1d(&history, model_name)
            .with_context(|| format!("{model_name} is missing from {}", history.display()))?;
        ensure!(
            m_v.len() == m_sec.len(),
            "{model_name}: {} values for {} history times",
            m_v.len(),
            m_sec.len()
        );
        ensure!(
            o_v.len() == o_t.len() && o_q.len() == o_t.len(),
            "{obs_name}: {} values and {} QC flags for {} observation times",
            o_v.len(),
            o_q.len(),
            o_t.len()
        );
        let series = Series {
            seconds: &o_t,
            values: &o_v,
            qc: &o_q,
        };
        let metrics = compute(&pair(&m_sec, &m_v, &series, spinup_steps))
            .with_context(|| format!("{obs_name}: fewer than two paired samples"))?;
        let limit = match obs_name {
            "Rnet" => Some(baselines.rnet_r2_min),
            "Qle" => Some(baselines.qle_r2_min),
            _ => None,
        };
        let verdict = match limit {
            None => "no baseline",
            Some(minimum) if meets_baseline(metrics.r2, minimum) => "ok",
            Some(minimum) => {
                worst.push(format!(
                    "{obs_name} R2 {:.6} does not meet {minimum}",
                    metrics.r2
                ));
                "BELOW BASELINE"
            }
        };
        println!(
            "  {obs_name:>4} <- {model_name:<12} n={:3} RMSE={:8.2} bias={:+8.2} R2={:.4} KGE={:+7.3}  {}",
            metrics.n, metrics.rmse, metrics.bias, metrics.r2, metrics.kge, verdict
        );
        if metrics.beta_warning.is_some() {
            println!("       beta warning: the observation mean is near zero, KGE's beta term is not usable");
        }
    }
    if !worst.is_empty() {
        bail!("tier3 baselines not met: {}", worst.join("; "));
    }
    Ok(())
}
