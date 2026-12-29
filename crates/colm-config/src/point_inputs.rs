//! Resolve file-backed POINT defaults before writing any case. NetCDF stays in colm-cli.
use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{apply_overrides, CaseKind, ColmConfig, LoadedConfig, SpinupMode};

#[derive(Serialize, Deserialize)]
pub struct PointInputs {
    pub coordinates: Option<(f64, f64)>,
    pub variables: Option<[String; 8]>,
}

/// Inspect each effective local input before rendering. The original YAML stays
/// untouched so an experiment changing site_file never inherits inferred coordinates.
pub fn prepare_point_inputs(
    loaded: &mut LoadedConfig,
    inspect: impl Fn(Option<&str>, Option<&str>) -> Result<PointInputs, String>,
) -> Result<()> {
    let defaults = |cfg: &ColmConfig| -> Result<BTreeMap<String, Value>> {
        let mut patch = BTreeMap::new();
        if cfg.case.kind != CaseKind::SinglePoint || cfg.execution.host.is_some() {
            return Ok(patch);
        }
        let sp = cfg
            .case
            .single_point
            .as_ref()
            .context("missing case.single_point")?;
        let local = |path: Option<&str>| {
            path.filter(|s| Path::new(s).is_file())
                .map(|s| super::input_path(cfg, s))
                .transpose()
        };
        let site = local(
            sp.site_file
                .as_deref()
                .filter(|_| sp.lon.is_none() || sp.lat.is_none()),
        )?;
        let explicit_forcing = cfg.forcing.as_ref().is_some_and(|f| {
            f.custom.is_some()
                || f.preset.as_deref().is_some_and(|p| !p.trim().is_empty())
                || f.file.as_deref().is_some_and(|p| !p.trim().is_empty())
                || f.overrides
                    .keys()
                    .any(|key| key.eq_ignore_ascii_case("DEF_forcing%vname"))
        });
        let met = local(super::point_met_file(cfg).filter(|_| !explicit_forcing))?;
        if site.is_none() && met.is_none() {
            return Ok(patch);
        }
        let inputs = inspect(site.as_deref(), met.as_deref()).map_err(anyhow::Error::msg)?;
        if site.is_some() {
            let (lon, lat) = inputs
                .coordinates
                .context("missing POINT site coordinates")?;
            if sp.lon.is_none() {
                patch.insert("case.single_point.lon".into(), lon.into());
            }
            if sp.lat.is_none() {
                patch.insert("case.single_point.lat".into(), lat.into());
            }
        }
        if met.is_some() {
            let names = inputs
                .variables
                .context("missing POINT forcing variables")?;
            patch.insert("forcing.overrides.DEF_forcing%vname".into(), names.into());
        }
        Ok(patch)
    };

    let cfg = &loaded.config;
    if cfg.experiments.is_empty()
        || cfg
            .time
            .spinup
            .as_ref()
            .is_some_and(|s| s.mode == SpinupMode::SharedPrefix)
    {
        let patch = defaults(cfg)?;
        if !patch.is_empty() {
            loaded.config =
                serde_json::from_value(apply_overrides(&serde_json::to_value(cfg)?, &patch)?)?;
        }
    }
    for index in 0..loaded.config.experiments.len() {
        let exp = &loaded.config.experiments[index];
        let (_, cfg) = loaded.materialize_overrides(&exp.overrides)?;
        let patch = defaults(&cfg).with_context(|| format!("experiment {:?}", exp.id))?;
        loaded.config.experiments[index].overrides.extend(patch);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{init_template, parse_config_str, render_forcing_nml, validate_config};

    #[test]
    fn template_leaves_a_full_production_year_and_warns_if_removed() {
        let mut loaded = parse_config_str(&init_template(CaseKind::SinglePoint)).unwrap();
        assert_eq!(loaded.config.time.run.start, "2010-01-01");
        assert_eq!(loaded.config.time.run.end, "2011-12-31");
        assert!(validate_config(&loaded, false).warnings.is_empty());
        loaded.config.time.run.start = "2011-01-01".into();
        let report = validate_config(&loaded, false);
        assert!(report.ok && report.warnings.iter().any(|s| s.contains("no history")));
        loaded.config.time.run.end = "2012-01-01".into();
        loaded.config.time.run.end_sec = Some(1800);
        assert!(validate_config(&loaded, false).warnings.is_empty());
    }

    #[test]
    fn point_experiments_use_their_own_files_and_keep_explicit_values() {
        let file = std::path::absolute("Cargo.toml").unwrap();
        let file = file.to_string_lossy();
        let yaml = format!(
            r#"
api_version: colm/v1
name: test
paths: {{ root: ./run }}
case:
  kind: single_point
  single_point: {{ site_file: '{file}', met_file: '{file}', lon: 12 }}
time:
  run: {{ start: 2010-01-01, end: 2011-12-31 }}
experiments:
  - id: vector
    overrides: {{}}
  - id: explicit
    overrides:
      case.single_point.lat: 10
      forcing.overrides.DEF_forcing%vname: [Tair, Qair, Psurf, Precip, 'NULL', Wind, SWdown, LWdown]
"#
        );
        let mut loaded = parse_config_str(&yaml).unwrap();
        prepare_point_inputs(&mut loaded, |site, met| {
            assert_eq!(site, Some(file.as_ref()));
            assert_eq!(met, Some(file.as_ref()));
            Ok(PointInputs {
                coordinates: Some((20., 21.)),
                variables: Some(
                    [
                        "Tair", "Qair", "Psurf", "Rainf", "Wind_E", "Wind_N", "SWdown", "LWdown",
                    ]
                    .map(str::to_string),
                ),
            })
        })
        .unwrap();
        for exp in &loaded.config.experiments {
            let (_, cfg) = loaded.materialize_overrides(&exp.overrides).unwrap();
            let sp = cfg.case.single_point.as_ref().unwrap();
            assert_eq!(sp.lon, Some(12.));
            let nml = render_forcing_nml(&cfg).unwrap().unwrap();
            if exp.id == "vector" {
                assert_eq!(sp.lat, Some(21.));
                assert!(nml.contains("'Rainf' 'Wind_E' 'Wind_N'"));
                assert!(nml.contains("'nearest' 'linear' 'linear' 'coszen'"));
            } else {
                assert_eq!(sp.lat, Some(10.));
                assert!(nml.contains("'Precip' 'NULL' 'Wind'"));
            }
        }
        loaded.config.execution.host = Some("remote".into());
        loaded.config.experiments.clear();
        prepare_point_inputs(&mut loaded, |_, _| panic!("remote files are not local")).unwrap();
    }
}
