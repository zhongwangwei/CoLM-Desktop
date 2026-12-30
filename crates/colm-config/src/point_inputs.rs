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
    inspect: impl Fn(
        Option<&str>,
        Option<&str>,
        crate::EngineKind,
        Option<&[String; 8]>,
    ) -> Result<PointInputs, String>,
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
                || f.overrides.keys().any(|key| {
                    key.split('(')
                        .next()
                        .is_some_and(|k| k.trim().eq_ignore_ascii_case("DEF_forcing%vname"))
                })
        });
        // Use the rendered file so directory, prefix, dataset and variable overrides
        // all take effect before checking the direct Fortran reader.
        let mut mapping = None;
        let met = if cfg.execution.engine == crate::EngineKind::Fortran && cfg.forcing.is_some() {
            let text = super::render_forcing_nml(cfg)?.context("missing POINT forcing")?;
            let doc = colm_namelist::parse(&text)?;
            let met = local(crate::export::extract_point_met_file(&doc).as_deref())?;
            if explicit_forcing && met.is_some() {
                let names = crate::export::point_strings::<8>(&doc, "DEF_forcing%vname")
                    .context("POINT requires eight DEF_forcing%vname entries")?;
                mapping = Some(names.map(str::to_owned));
            }
            met
        } else {
            local(super::point_met_file(cfg).filter(|_| !explicit_forcing))?
        };
        if site.is_none() && met.is_none() {
            return Ok(patch);
        }
        let inputs = inspect(
            site.as_deref(),
            met.as_deref(),
            cfg.execution.engine,
            mapping.as_ref(),
        )
        .map_err(anyhow::Error::msg)?;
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
        if met.is_some() && !explicit_forcing {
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
    fn point_file_uses_the_last_assignment_to_the_first_prefix() {
        for assignments in [
            "DEF_forcing%fprefix(1) = 'unused.nc'\nDEF_forcing%fprefix = 'used.nc' 'other.nc'",
            "DEF_forcing%fprefix = 'unused.nc'\nDEF_forcing%fprefix(1) = 'used.nc'",
        ] {
            let text = format!("&nl_colm_forcing\nDEF_dir_forcing = 'dir/'\nDEF_forcing%dataset = 'POINT'\n{assignments}\n/");
            let doc = colm_namelist::parse(&text).unwrap();
            assert_eq!(
                crate::export::extract_point_met_file(&doc).as_deref(),
                Some("dir/used.nc")
            );
        }
    }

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
    fn point_interpolation_uses_effective_indexed_wind_names_and_honors_overrides() {
        let mut cfg = parse_config_str(
            r#"
api_version: colm/v1
name: wind
paths: {root: ./run}
case:
  kind: single_point
  single_point: {met_file: met.nc}
time: {run: {start: 2010-01-01, end: 2011-12-31}}
execution: {engine: fortran}
forcing:
  overrides:
    DEF_forcing%vname(3): PSurf
    DEF_forcing%vname(4): Rainf
    DEF_forcing%vname(5): Wind_E
    DEF_forcing%vname(6): Wind_N
"#,
        )
        .unwrap()
        .config;
        let tints = |cfg: &ColmConfig| {
            let text = render_forcing_nml(cfg).unwrap().unwrap();
            let doc = colm_namelist::parse(&text).unwrap();
            crate::export::point_strings::<8>(&doc, "DEF_forcing%tintalgo")
                .unwrap()
                .map(str::to_owned)
        };
        assert_eq!(&tints(&cfg)[4..6], ["linear", "linear"]);
        cfg.forcing
            .as_mut()
            .unwrap()
            .overrides
            .insert("DEF_forcing%tintalgo(5)".into(), "nearest".into());
        assert_eq!(&tints(&cfg)[4..6], ["nearest", "linear"]);
        let overrides = &mut cfg.forcing.as_mut().unwrap().overrides;
        overrides.remove("DEF_forcing%tintalgo(5)");
        overrides.insert("DEF_forcing%vname(5)".into(), "NULL".into());
        overrides.insert("DEF_forcing%vname(6)".into(), "Wind".into());
        assert_eq!(&tints(&cfg)[4..6], ["NULL", "linear"]);
        let overrides = &mut cfg.forcing.as_mut().unwrap().overrides;
        overrides.insert("DEF_forcing%vname(5)".into(), "Wind".into());
        overrides.insert("DEF_forcing%vname(6)".into(), "NULL".into());
        assert_eq!(&tints(&cfg)[4..6], ["linear", "NULL"]);
        cfg.forcing.as_mut().unwrap().overrides.insert(
            "DEF_FORCING%TINTALGO".into(),
            serde_json::json!([
                "linear", "linear", "linear", "nearest", "nearest", "NULL", "coszen", "linear"
            ]),
        );
        assert_eq!(&tints(&cfg)[4..6], ["nearest", "NULL"]);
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
    overrides: {{ execution.engine: fortran }}
  - id: explicit
    overrides:
      case.single_point.lat: 10
      forcing.overrides.DEF_forcing%vname: [Tair, Qair, Psurf, Precip, 'NULL', Wind, SWdown, LWdown]
"#
        );
        let mut loaded = parse_config_str(&yaml).unwrap();
        prepare_point_inputs(&mut loaded, |site, met, engine, mapping| {
            assert!(mapping.is_none());
            assert_eq!(engine, crate::EngineKind::Fortran);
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
        prepare_point_inputs(&mut loaded, |_, _, _, _| {
            panic!("remote files are not local")
        })
        .unwrap();
    }
}
