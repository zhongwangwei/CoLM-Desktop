//! Static validation for `colm/v1` YAML configurations.

use std::collections::BTreeSet;
use std::path::Path;

use anyhow::{bail, Result};
use colm_case::forcing_templates::FORCING_TEMPLATES;
use serde::Serialize;

use crate::merge::LoadedConfig;
use crate::render::render_cdr_toml;
use crate::schema::{CaseKind, ColmConfig, DomainBounds, SegmentMode, SpinupMode, API_VERSION};

#[derive(Debug, Clone, Serialize)]
pub struct ValidationSummary {
    pub name: String,
    pub kind: String,
    pub spinup_mode: String,
    pub run_start: String,
    pub run_end: String,
    pub experiments: Vec<String>,
    pub target: String,
    pub remote_host: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ValidationReport {
    pub ok: bool,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
    pub summary: ValidationSummary,
}

#[derive(Debug, Clone, Copy)]
pub struct SimpleDate {
    pub year: i32,
    pub month: u32,
    pub day: u32,
}

impl SimpleDate {
    pub fn parse(text: &str) -> Result<Self> {
        let s = text.trim();
        let parts: Vec<&str> = s.split('-').collect();
        if parts.len() != 3 {
            bail!("date must be YYYY-MM-DD, got {text:?}");
        }
        let year: i32 = parts[0]
            .parse()
            .map_err(|_| anyhow::anyhow!("invalid year in date {text:?}"))?;
        let month: u32 = parts[1]
            .parse()
            .map_err(|_| anyhow::anyhow!("invalid month in date {text:?}"))?;
        let day: u32 = parts[2]
            .parse()
            .map_err(|_| anyhow::anyhow!("invalid day in date {text:?}"))?;
        if !(1..=12).contains(&month) {
            bail!("month out of range 1..=12 in date {text:?}");
        }
        let max_day = days_in_month(year, month);
        if !(1..=max_day).contains(&day) {
            bail!("day out of range 1..={max_day} in date {text:?}");
        }
        Ok(Self { year, month, day })
    }

    // mkinidata labels 86400 as midnight of the following day.
    pub(crate) fn restart_time(self, seconds: u32) -> Result<(i32, u32, u32)> {
        if seconds > 86_400 {
            bail!("seconds must be in 0..=86400");
        }
        let day = self.day
            + (1..self.month)
                .map(|m| days_in_month(self.year, m))
                .sum::<u32>();
        if seconds == 86_400 && (self.month, self.day) == (12, 31) {
            let year = self
                .year
                .checked_add(1)
                .ok_or_else(|| anyhow::anyhow!("year overflow"))?;
            return Ok((year, 1, 0));
        }
        Ok((self.year, day + seconds / 86_400, seconds % 86_400))
    }

    pub fn as_tuple(self) -> (i32, u32, u32) {
        (self.year, self.month, self.day)
    }
}

fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 30,
    }
}

pub(crate) fn validate_experiment_ids(cfg: &ColmConfig, errors: &mut Vec<String>) {
    let shared = cfg
        .time
        .spinup
        .as_ref()
        .is_some_and(|s| s.mode == SpinupMode::SharedPrefix);
    let mut seen_exp = BTreeSet::new();
    for exp in &cfg.experiments {
        if let Err(err) = colm_case::validate_case_name(&exp.id) {
            errors.push(format!("experiment id {:?} is invalid: {err}", exp.id));
        }
        if !seen_exp.insert(exp.id.clone()) {
            errors.push(format!("duplicate experiment id {:?}", exp.id));
        }
        if shared && exp.id.eq_ignore_ascii_case("spinup") {
            errors.push("experiment id spinup conflicts with the shared pre-run directory".into());
        }
    }
}

// Match render_case_nml: tuning overrides typed settings, then explicit
// namelist entries win. Fortran keys are case insensitive.
fn effective_value(
    cfg: &ColmConfig,
    key: &str,
    fallback: impl Into<serde_json::Value>,
) -> serde_json::Value {
    cfg.modules
        .tuning
        .iter()
        .chain(&cfg.case.namelist_overrides)
        .rev()
        .find(|(name, _)| name.eq_ignore_ascii_case(key))
        .map_or_else(|| fallback.into(), |(_, value)| value.clone())
}

/// Effective output directory and restart prefix after namelist overrides.
pub fn effective_case_name(cfg: &ColmConfig) -> Result<String> {
    let value = effective_value(cfg, "DEF_CASE_NAME", cfg.name.as_str());
    let name = value
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("DEF_CASE_NAME must be a string"))?;
    colm_case::validate_case_name(name)?;
    Ok(name.to_owned())
}

pub(crate) fn grid_river_enabled(cfg: &ColmConfig) -> Result<bool> {
    if !matches!(cfg.case.kind, CaseKind::LatLon | CaseKind::Unstructured) {
        return Ok(false);
    }
    // GRID defaults to river routing even if the namelist omits the switch.
    let enabled = cfg
        .case
        .physics
        .riverlake
        .as_ref()
        .is_none_or(|r| r.enabled);
    effective_value(cfg, "DEF_USE_GridRiverLakeFlow", enabled)
        .as_bool()
        .ok_or_else(|| anyhow::anyhow!("DEF_USE_GridRiverLakeFlow must be logical"))
}

// A branch reuses the prefix's land data and restart instead of preparing its own.
pub(crate) fn validate_shared_topology(base: &ColmConfig, branch: &ColmConfig) -> Result<()> {
    if base.execution.target != branch.execution.target
        || base.execution.host != branch.execution.host
    {
        bail!("all experiments in a project must use the same execution.target and execution.host");
    }
    if base.execution.target.is_scheduler()
        && (base.execution.bin_dir != branch.execution.bin_dir
            || serde_json::to_value(&base.execution.resources)?
                != serde_json::to_value(&branch.execution.resources)?)
    {
        bail!("scheduled experiments must share execution.bin_dir and execution.resources");
    }
    if base.time.spinup.as_ref().map(|s| s.mode) != Some(SpinupMode::SharedPrefix) {
        return Ok(());
    }
    if effective_case_name(base)? != effective_case_name(branch)? {
        bail!("shared_prefix requires identical DEF_CASE_NAME across experiments because restart filenames include it");
    }
    // These settings also choose the preparation flags and desktop model mode.
    let case = &base.case;
    let other = &branch.case;
    for (field, same) in [
        ("kind", case.kind == other.kind),
        ("land_cover", case.land_cover == other.land_cover),
        ("subgrid", case.subgrid == other.subgrid),
        ("physics.crop", case.physics.crop == other.physics.crop),
        ("physics.urban", case.physics.urban == other.physics.urban),
        (
            "physics.lateral_flow",
            case.physics.lateral_flow == other.physics.lateral_flow,
        ),
    ] {
        if !same {
            bail!("shared_prefix requires identical case.{field} across experiments");
        }
    }
    // Use the renderer's actual precedence, paths and geometric defaults, including
    // case-insensitive overrides from modules.tuning and case.namelist_overrides.
    let rendered = |cfg: &ColmConfig| {
        let run = &cfg.time.run;
        colm_namelist::parse(&crate::render_case_nml(
            cfg,
            Path::new("."),
            &run.start,
            &run.end,
            false,
            false,
        )?)
    };
    let prefix = rendered(base)?;
    let target = rendered(branch)?;
    use crate::schema::SubgridKind;
    use colm_namelist::Value;
    for doc in [&prefix, &target] {
        for (key, expected) in [
            ("DEF_USE_CROP", case.physics.crop),
            ("DEF_URBAN_RUN", case.physics.urban),
            ("DEF_USE_CatchLateralFlow", case.physics.lateral_flow),
            ("DEF_USE_LCT", case.subgrid == SubgridKind::Lct),
            ("DEF_USE_PFT", case.subgrid == SubgridKind::Pft),
            ("DEF_USE_PC", case.subgrid == SubgridKind::Pc),
        ] {
            if doc
                .get(key)
                .is_some_and(|value| value != &Value::Bool(expected))
            {
                bail!("shared_prefix: {key} conflicts with the case preparation settings");
            }
        }
        if !matches!(doc.get("DEF_SUBGRID_SCHEME"), Some(Value::Str(s)) if s.eq_ignore_ascii_case(case.subgrid.fortran_label()))
        {
            bail!("shared_prefix: DEF_SUBGRID_SCHEME conflicts with case.subgrid");
        }
    }
    for (key, default) in [
        ("DEF_LC_YEAR", Some(Value::Int(2005))),
        ("DEF_USE_LULCC", Some(Value::Bool(false))),
        ("DEF_USE_USGS", Some(Value::Bool(false))),
        ("DEF_USE_IGBP", Some(Value::Bool(false))),
        ("DEF_USE_BGC", Some(Value::Bool(false))),
        ("DEF_domain", None),
        ("DEF_domain%edges", Some(Value::Int(-90))),
        ("DEF_domain%edgen", Some(Value::Int(90))),
        ("DEF_domain%edgew", Some(Value::Int(-180))),
        ("DEF_domain%edgee", Some(Value::Int(180))),
        ("DEF_nx_blocks", None),
        ("DEF_ny_blocks", None),
        ("DEF_BlockInfoFile", None),
        ("DEF_AverageElementSize", None),
        ("DEF_GRIDBASED_lon_res", None),
        ("DEF_GRIDBASED_lat_res", None),
        ("DEF_file_mesh", None),
        ("DEF_file_mesh_filter", None),
        ("DEF_CatchmentMesh_data", None),
        ("DEF_ElementNeighbour_file", None),
        ("SITE_fsitedata", None),
        ("SITE_landtype", None),
        ("USE_SITE_landtype", Some(Value::Bool(false))),
        ("SITE_lon_location", None),
        ("SITE_lat_location", None),
    ] {
        let a = prefix.get(key).or(default.as_ref());
        let b = target.get(key).or(default.as_ref());
        let same_number = a
            .and_then(Value::as_f64)
            .is_some_and(|x| Some(x) == b.and_then(Value::as_f64));
        if a != b && !same_number {
            bail!("shared_prefix requires identical {key} across experiments");
        }
    }
    let river_inputs = |cfg: &ColmConfig| {
        let river = cfg.case.physics.riverlake.as_ref();
        (
            effective_value(
                cfg,
                "DEF_UnitCatchment_regional",
                river.and_then(|r| r.regional).unwrap_or(false),
            ),
            effective_value(
                cfg,
                "DEF_UnitCatchment_file",
                river.and_then(|r| r.file.as_deref()).unwrap_or("null"),
            ),
        )
    };
    let enabled = grid_river_enabled(base)?;
    if enabled != grid_river_enabled(branch)?
        || (enabled && river_inputs(base) != river_inputs(branch))
    {
        bail!("shared_prefix requires identical case.physics.riverlake across experiments");
    }
    Ok(())
}

/// Validate a loaded YAML configuration. When `check_paths` is true and `execution.host` is unset,
/// referenced input files and directories are verified to exist locally.
pub fn validate_config(loaded: &LoadedConfig, check_paths: bool) -> ValidationReport {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    let cfg = &loaded.config;

    validate_single(cfg, &mut errors, &mut warnings);

    let do_path_check = check_paths && cfg.execution.host.is_none();
    if check_paths && cfg.execution.host.is_some() {
        warnings.push(format!(
            "skipping local path checks because execution.host={:?} is remote",
            cfg.execution.host.as_deref().unwrap_or_default()
        ));
    }
    if do_path_check {
        validate_paths(cfg, &mut errors, &mut warnings);
    }

    validate_experiment_ids(cfg, &mut errors);
    for exp in &cfg.experiments {
        match loaded.materialize_overrides(&exp.overrides) {
            Ok((_raw, exp_cfg)) => {
                let mut exp_errors = Vec::new();
                let mut exp_warnings = Vec::new();
                validate_single(&exp_cfg, &mut exp_errors, &mut exp_warnings);
                if check_paths && exp_cfg.execution.host.is_none() {
                    validate_paths(&exp_cfg, &mut exp_errors, &mut exp_warnings);
                }
                if let Err(err) = validate_shared_topology(cfg, &exp_cfg) {
                    exp_errors.push(err.to_string());
                }
                for w in exp_warnings {
                    warnings.push(format!("experiment {:?}: {w}", exp.id));
                }
                for e in exp_errors {
                    errors.push(format!("experiment {:?}: {e}", exp.id));
                }
            }
            Err(err) => {
                errors.push(format!("experiment {:?} overrides failed: {err:#}", exp.id));
            }
        }
    }

    let spinup_mode = match cfg.time.spinup.as_ref().map(|s| s.mode).unwrap_or_default() {
        SpinupMode::Off => "off",
        SpinupMode::Inline => "inline",
        SpinupMode::SharedPrefix => "shared_prefix",
    };

    ValidationReport {
        ok: errors.is_empty(),
        errors,
        warnings,
        summary: ValidationSummary {
            name: cfg.name.clone(),
            kind: cfg.case.kind.as_str().to_owned(),
            spinup_mode: spinup_mode.to_owned(),
            run_start: cfg.time.run.start.clone(),
            run_end: cfg.time.run.end.clone(),
            experiments: cfg.experiments.iter().map(|e| e.id.clone()).collect(),
            target: cfg.execution.target.as_str().to_owned(),
            remote_host: cfg.execution.host.clone(),
        },
    }
}

/// Returns true when inline spin-up consumes the entire simulation window.
pub(crate) fn validate_time(cfg: &ColmConfig) -> Result<bool> {
    use anyhow::Context;
    let run = &cfg.time.run;
    let start = SimpleDate::parse(&run.start).context("time.run.start")?;
    let end = SimpleDate::parse(&run.end).context("time.run.end")?;
    let first = start
        .restart_time(run.start_sec.unwrap_or(0))
        .context("time.run.start_sec")?;
    let last = end
        .restart_time(run.end_sec.unwrap_or(86_400))
        .context("time.run.end_sec")?;
    if first >= last {
        bail!("time.run.start must be strictly before time.run.end (including seconds)");
    }
    let Some(sp) = &cfg.time.spinup else {
        return Ok(false);
    };
    match sp.mode {
        SpinupMode::Off => {}
        SpinupMode::Inline => {
            if cfg.time.segment == SegmentMode::Yearly {
                bail!("time.spinup.mode: inline cannot be repeated across yearly segments. Use time.segment: none to preserve inline spinup, or configure a separate shared_prefix period");
            }
            if sp.years.unwrap_or(0) == 0 || sp.repeat.unwrap_or(0) == 0 {
                bail!("time.spinup.mode=inline requires positive years and repeat");
            }
            let (year, month, day, seconds) = colm_case::spinup_cutoff(
                (
                    start.year,
                    start.month,
                    start.day,
                    run.start_sec.unwrap_or(0),
                ),
                colm_case::Spinup {
                    years: sp.years.unwrap_or(0),
                    repeat: sp.repeat.unwrap_or(0),
                },
            )?;
            return Ok((SimpleDate { year, month, day }).restart_time(seconds)? >= last);
        }
        SpinupMode::SharedPrefix => {
            let ss = SimpleDate::parse(
                sp.start
                    .as_deref()
                    .context("time.spinup.start is required for shared_prefix mode")?,
            )
            .context("time.spinup.start")?;
            let se = SimpleDate::parse(
                sp.end
                    .as_deref()
                    .context("time.spinup.end is required for shared_prefix mode")?,
            )
            .context("time.spinup.end")?;
            if ss.as_tuple() > se.as_tuple() {
                bail!("time.spinup.start must not be after time.spinup.end");
            }
            // Both local and scheduled branches copy the YYYY-001-00000 restart.
            if se.restart_time(86_400)? != first || first != (start.year, 1, 0) {
                bail!("shared_prefix requires time.spinup.end on December 31 and time.run.start on the following January 1 with time.run.start_sec: 0");
            }
        }
    }
    Ok(false)
}

pub(crate) fn validate_history_vars(cfg: &ColmConfig) -> Result<()> {
    let mut seen = BTreeSet::new();
    for name in &cfg.case.output.hist_vars {
        let key = format!("DEF_hist_vars%{name}");
        if !colm_case::parameters::find(&key).is_some_and(|p| p.raw_key.eq_ignore_ascii_case(&key))
        {
            bail!("case.output.hist_vars: unknown history switch {name:?}");
        }
        if !seen.insert(name.to_ascii_lowercase()) {
            bail!("case.output.hist_vars: duplicate history switch {name:?}");
        }
    }
    if !seen.is_empty() {
        for key in cfg
            .case
            .namelist_overrides
            .keys()
            .chain(cfg.modules.tuning.keys())
        {
            if key.eq_ignore_ascii_case("DEF_HIST_vars_namelist")
                || key.eq_ignore_ascii_case("DEF_HIST_vars_out_default")
            {
                bail!("case.output.hist_vars conflicts with override {key}");
            }
        }
    }
    Ok(())
}

pub(crate) fn validate_scheduler_fields(cfg: &ColmConfig, root: &str) -> Result<()> {
    if let Some(host) = &cfg.execution.host {
        if host.is_empty()
            || host.starts_with('-')
            || host.contains([':', '/', '\\'])
            || host.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            bail!("execution.host must be an SSH alias or user@host");
        }
    }
    if !cfg.execution.target.is_scheduler() {
        return Ok(());
    }
    if cfg.execution.engine == crate::EngineKind::Fortran
        || cfg.execution.preprocessors == crate::EngineKind::Fortran
    {
        bail!("scheduler targets support only execution.engine: rust and execution.preprocessors: rust");
    }
    if root.chars().any(char::is_control) {
        bail!("scheduler output path must not contain control characters");
    }
    // PBS parses commas in -v CASE_DIR=...,YEAR=... even after shell quoting.
    if cfg.execution.target == crate::ExecutionTarget::Pbs
        && (root.contains(',')
            || cfg.name.contains(',')
            || cfg.experiments.iter().any(|exp| exp.id.contains(',')))
    {
        bail!("PBS case paths cannot contain commas in the root, case name or experiment ID");
    }
    let Some(res) = &cfg.execution.resources else {
        return Ok(());
    };
    for (field, value) in [
        ("partition", &res.partition),
        ("account", &res.account),
        ("time", &res.time),
        ("mem", &res.mem),
        ("exclude", &res.exclude),
    ] {
        if value
            .as_ref()
            .is_some_and(|s| s.is_empty() || s.chars().any(|c| c.is_control() || c.is_whitespace()))
        {
            bail!("execution.resources.{field} must be a single non-empty token");
        }
    }
    for directive in &res.directives {
        if !directive.starts_with('-') || directive.chars().any(char::is_control) {
            bail!("execution.resources.directives must be single lines starting with '-'");
        }
    }
    for (key, value) in &res.env {
        if key.is_empty()
            || key.starts_with(|c: char| c.is_ascii_digit())
            || !key.chars().all(|c| c == '_' || c.is_ascii_alphanumeric())
        {
            bail!("invalid execution.resources.env variable name {key:?}");
        }
        if value.contains('\0') {
            bail!("execution.resources.env values cannot contain NUL");
        }
    }
    Ok(())
}

pub(crate) fn validate_hybrid_ranks(cfg: &ColmConfig) -> Result<()> {
    if cfg.case.kind.is_spatial()
        && cfg.modules.hybrid.is_some()
        && cfg.execution.target.is_scheduler()
        && cfg
            .execution
            .resources
            .as_ref()
            .is_some_and(|r| r.nodes.unwrap_or(1) > 1 || r.ntasks_per_node.unwrap_or(1) > 1)
    {
        bail!("modules.hybrid requires a single rank for spatial scheduler runs");
    }
    Ok(())
}

pub(crate) fn validate_evaluation(cfg: &ColmConfig) -> Result<()> {
    if let Some(eval) = &cfg.evaluation {
        eval.metrics_args(&eval.obs, &cfg.time.run)?;
    }
    Ok(())
}

fn validate_single(cfg: &ColmConfig, errors: &mut Vec<String>, warnings: &mut Vec<String>) {
    if let Err(err) = validate_history_vars(cfg) {
        errors.push(err.to_string());
    }
    if cfg.api_version != API_VERSION {
        errors.push(format!(
            "unsupported api_version {:?}; expected {:?}",
            cfg.api_version, API_VERSION
        ));
    }
    if let Err(err) = colm_case::validate_case_name(&cfg.name) {
        errors.push(format!("invalid case name {:?}: {err}", cfg.name));
    }
    if let Err(err) = effective_case_name(cfg) {
        errors.push(format!("invalid DEF_CASE_NAME: {err}"));
    }
    if let Err(err) = crate::render::case_hybrid(cfg) {
        errors.push(format!("modules.hybrid: {err:#}"));
    }
    if cfg.paths.root.trim().is_empty() {
        errors.push("paths.root must not be empty".to_owned());
    }

    // Strict case.kind <-> geometry sub-block validation.
    let c = &cfg.case;
    match c.kind {
        CaseKind::LatLon => {
            if c.single_point.is_some() {
                errors
                    .push("case.single_point must not be set when case.kind is latlon".to_owned());
            }
            if c.unstructured.is_some() {
                errors
                    .push("case.unstructured must not be set when case.kind is latlon".to_owned());
            }
            if c.catchment.is_some() {
                errors.push("case.catchment must not be set when case.kind is latlon".to_owned());
            }
            match &c.latlon {
                None => errors
                    .push("case.latlon section is required when case.kind is latlon".to_owned()),
                Some(ll) => {
                    validate_domain("case.latlon.domain", &ll.domain, errors);
                    if !ll.resolution.dlon.is_finite() || ll.resolution.dlon <= 0.0 {
                        errors.push("case.latlon.resolution.dlon must be positive".to_owned());
                    }
                    if !ll.resolution.dlat.is_finite() || ll.resolution.dlat <= 0.0 {
                        errors.push("case.latlon.resolution.dlat must be positive".to_owned());
                    }
                    if let Some(b) = ll.blocks {
                        if b.nx == 0 || b.ny == 0 {
                            errors.push("case.latlon.blocks.nx and ny must be >= 1".to_owned());
                        }
                    }
                }
            }
        }
        CaseKind::SinglePoint => {
            if c.latlon.is_some() {
                errors
                    .push("case.latlon must not be set when case.kind is single_point".to_owned());
            }
            if c.unstructured.is_some() {
                errors.push(
                    "case.unstructured must not be set when case.kind is single_point".to_owned(),
                );
            }
            if c.catchment.is_some() {
                errors.push(
                    "case.catchment must not be set when case.kind is single_point".to_owned(),
                );
            }
            match &c.single_point {
                None => errors.push(
                    "case.single_point section is required when case.kind is single_point"
                        .to_owned(),
                ),
                Some(sp) => {
                    let has_site_file = sp
                        .site_file
                        .as_deref()
                        .is_some_and(|s| !s.trim().is_empty());
                    let has_coords = sp.lon.is_some() && sp.lat.is_some();
                    if !has_site_file && !has_coords {
                        errors.push(
                            "case.single_point requires either site_file or both lon and lat"
                                .to_owned(),
                        );
                    }
                    if let Some(lon) = sp.lon {
                        if !lon.is_finite() || !(-180.0..=360.0).contains(&lon) {
                            errors.push(format!("case.single_point.lon out of range: {lon}"));
                        }
                    }
                    if let Some(lat) = sp.lat {
                        if !lat.is_finite() || !(-90.0..=90.0).contains(&lat) {
                            errors.push(format!("case.single_point.lat out of range: {lat}"));
                        }
                    }
                }
            }
        }
        CaseKind::Unstructured => {
            if c.latlon.is_some() {
                errors
                    .push("case.latlon must not be set when case.kind is unstructured".to_owned());
            }
            if c.single_point.is_some() {
                errors.push(
                    "case.single_point must not be set when case.kind is unstructured".to_owned(),
                );
            }
            if c.catchment.is_some() {
                errors.push(
                    "case.catchment must not be set when case.kind is unstructured".to_owned(),
                );
            }
            match &c.unstructured {
                None => errors.push(
                    "case.unstructured section is required when case.kind is unstructured"
                        .to_owned(),
                ),
                Some(un) => {
                    if un.mesh_file.trim().is_empty() {
                        errors.push("case.unstructured.mesh_file must not be empty".to_owned());
                    }
                    if let Some(dom) = &un.domain {
                        validate_domain("case.unstructured.domain", dom, errors);
                    }
                    if let Some(res) = &un.hist_resolution {
                        if !res.dlon.is_finite()
                            || res.dlon <= 0.0
                            || !res.dlat.is_finite()
                            || res.dlat <= 0.0
                        {
                            errors.push(
                                "case.unstructured.hist_resolution dlon/dlat must be positive"
                                    .to_owned(),
                            );
                        }
                    }
                    if let Some(b) = un.blocks {
                        if b.nx == 0 || b.ny == 0 {
                            errors
                                .push("case.unstructured.blocks.nx and ny must be >= 1".to_owned());
                        }
                    }
                }
            }
        }
        CaseKind::Catchment => {
            if c.latlon.is_some() {
                errors.push("case.latlon must not be set when case.kind is catchment".to_owned());
            }
            if c.single_point.is_some() {
                errors.push(
                    "case.single_point must not be set when case.kind is catchment".to_owned(),
                );
            }
            if c.unstructured.is_some() {
                errors.push(
                    "case.unstructured must not be set when case.kind is catchment".to_owned(),
                );
            }
            match &c.catchment {
                None => errors.push(
                    "case.catchment section is required when case.kind is catchment".to_owned(),
                ),
                Some(cat) => {
                    if cat.mesh_file.trim().is_empty() {
                        errors.push("case.catchment.mesh_file must not be empty".to_owned());
                    }
                    if let Some(dom) = &cat.domain {
                        validate_domain("case.catchment.domain", dom, errors);
                    }
                    if let Some(b) = cat.blocks {
                        if b.nx == 0 || b.ny == 0 {
                            errors.push("case.catchment.blocks.nx and ny must be >= 1".to_owned());
                        }
                    }
                }
            }
        }
    }

    if let Some(scheme) = c.physics.runoff_scheme {
        if !(0..=3).contains(&scheme) {
            errors.push(format!(
                "case.physics.runoff_scheme must be in 0..=3, got {scheme}"
            ));
        }
    }
    if let Some(method) = c.physics.topmodel_method {
        if !(0..=2).contains(&method) {
            errors.push(format!(
                "case.physics.topmodel_method must be in 0..=2, got {method}"
            ));
        }
    }

    // Forcing checks.
    match &cfg.forcing {
        None => {
            if cfg.case.kind.is_spatial() {
                errors.push(format!(
                    "forcing section is required for spatial case.kind={}",
                    cfg.case.kind.as_str()
                ));
            }
        }
        Some(f) => {
            let has_preset = f.preset.as_deref().is_some_and(|s| !s.trim().is_empty());
            let has_file = f.file.as_deref().is_some_and(|s| !s.trim().is_empty());
            let has_custom = f.custom.is_some();
            let count = usize::from(has_preset) + usize::from(has_file) + usize::from(has_custom);
            if count > 1 {
                errors.push(
                    "forcing.preset, forcing.file, and forcing.custom are mutually exclusive"
                        .to_owned(),
                );
            } else if count == 0 && cfg.case.kind.is_spatial() {
                errors.push(
                    "forcing requires one of preset, file, or custom for spatial cases".to_owned(),
                );
            }
            if let Some(custom) = &f.custom {
                if custom.dataset.trim().is_empty() {
                    errors.push("forcing.custom.dataset must not be empty".to_owned());
                }
                if custom.dir.trim().is_empty() {
                    errors.push("forcing.custom.dir must not be empty".to_owned());
                }
                if custom.startyr > custom.endyr {
                    errors.push("forcing.custom.startyr must not exceed endyr".to_owned());
                }
                if !(1..=12).contains(&custom.startmo) || !(1..=12).contains(&custom.endmo) {
                    errors.push("forcing.custom startmo/endmo must be within 1..=12".to_owned());
                }
                let expected = custom.nvar.unwrap_or(custom.vname.len());
                if expected == 0 {
                    errors.push("forcing.custom.vname must not be empty".to_owned());
                } else {
                    if custom.vname.len() != expected {
                        errors.push(format!(
                            "forcing.custom.vname length ({}) != expected nvar ({expected})",
                            custom.vname.len()
                        ));
                    }
                    if custom.fprefix.len() != expected {
                        errors.push(format!(
                            "forcing.custom.fprefix length ({}) != expected nvar ({expected})",
                            custom.fprefix.len()
                        ));
                    }
                    if custom.dtime.len() != expected {
                        errors.push(format!(
                            "forcing.custom.dtime length ({}) != expected nvar ({expected})",
                            custom.dtime.len()
                        ));
                    }
                    if !custom.offset.is_empty() && custom.offset.len() != expected {
                        errors.push(format!(
                            "forcing.custom.offset length ({}) != expected nvar ({expected})",
                            custom.offset.len()
                        ));
                    }
                    if custom.timelog.len() != expected {
                        errors.push(format!(
                            "forcing.custom.timelog length ({}) != expected nvar ({expected})",
                            custom.timelog.len()
                        ));
                    }
                    if custom.tintalgo.len() != expected {
                        errors.push(format!(
                            "forcing.custom.tintalgo length ({}) != expected nvar ({expected})",
                            custom.tintalgo.len()
                        ));
                    }
                }
            }
            if let Some(preset) = f.preset.as_deref().filter(|s| !s.trim().is_empty()) {
                let known = FORCING_TEMPLATES
                    .iter()
                    .any(|(name, _)| name.eq_ignore_ascii_case(preset.trim()));
                if !known {
                    let list = FORCING_TEMPLATES
                        .iter()
                        .map(|(n, _)| *n)
                        .collect::<Vec<_>>()
                        .join(", ");
                    errors.push(format!(
                        "unknown forcing.preset {preset:?}; known presets: {list}"
                    ));
                }
                if f.dir.as_deref().is_none_or(|s| s.trim().is_empty()) {
                    errors.push(
                        "forcing.dir is required when forcing.preset is specified".to_owned(),
                    );
                }
            }
        }
    }

    // Time window & spin-up checks.
    if let Some(dt) = cfg.time.timestep_s {
        if !dt.is_finite() || dt <= 0.0 {
            errors.push(format!("time.timestep_s must be positive, got {dt}"));
        }
    }
    match validate_time(cfg) {
        Err(err) => errors.push(format!("{err:#}")),
        Ok(true)
            if cfg
                .case
                .output
                .hist_freq
                .as_deref()
                .is_none_or(|f| !f.eq_ignore_ascii_case("none")) =>
        {
            warnings.push(
                "inline spinup covers the entire run; no history records will be written"
                    .to_owned(),
            );
        }
        _ => {}
    }

    // CDR module validation.
    if let Some(cdr) = &cfg.modules.cdr {
        if let Err(err) = render_cdr_toml(cdr) {
            errors.push(format!(
                "modules.cdr cannot be rendered to cdr.toml: {err:#}"
            ));
        }
    }

    if let Err(err) = validate_evaluation(cfg) {
        errors.push(format!("{err:#}"));
    }
    // Execution & resources validation.
    if let Err(err) = validate_scheduler_fields(cfg, &cfg.paths.root) {
        errors.push(err.to_string());
    }
    if let Err(err) = validate_hybrid_ranks(cfg) {
        errors.push(err.to_string());
    }
    if let Some(res) = &cfg.execution.resources {
        if let Some(0) = res.nodes {
            errors.push("execution.resources.nodes must be >= 1".to_owned());
        }
        if let Some(0) = res.ntasks_per_node {
            errors.push("execution.resources.ntasks_per_node must be >= 1".to_owned());
        }
        if let Some(0) = res.cpus_per_task {
            errors.push("execution.resources.cpus_per_task must be >= 1".to_owned());
        }
        if let Some(wall) = res.time.as_deref().filter(|s| !s.trim().is_empty()) {
            if let Err(err) = colm_remote::sched::parse_walltime(wall) {
                errors.push(format!("execution.resources.time invalid: {err}"));
            }
        }
    }
}

fn validate_domain(label: &str, d: &DomainBounds, errors: &mut Vec<String>) {
    if !d.south.is_finite()
        || !d.north.is_finite()
        || d.south < -90.0
        || d.north > 90.0
        || d.south >= d.north
    {
        errors.push(format!(
            "{label} latitude bounds invalid (need -90 <= south < north <= 90, got south={} north={})",
            d.south, d.north
        ));
    }
    if !d.west.is_finite()
        || !d.east.is_finite()
        || d.west < -180.0
        || d.east > 360.0
        || d.west >= d.east
    {
        errors.push(format!(
            "{label} longitude bounds invalid (need -180 <= west < east <= 360, got west={} east={})",
            d.west, d.east
        ));
    }
}

fn validate_paths(cfg: &ColmConfig, errors: &mut Vec<String>, warnings: &mut Vec<String>) {
    let check_file = |label: &str, p: &str, errors: &mut Vec<String>| {
        if !p.trim().is_empty() && !Path::new(p).exists() {
            errors.push(format!("{label} does not exist: {p}"));
        }
    };
    let physics = &cfg.case.physics;
    for (name, path) in [
        ("case.physics.soil_init", physics.soil_init.as_deref()),
        (
            "case.physics.bgc.cn_init",
            physics.bgc.as_ref().and_then(|bgc| bgc.cn_init.as_deref()),
        ),
        (
            "case.physics.riverlake.file",
            physics
                .riverlake
                .as_ref()
                .and_then(|river| river.file.as_deref()),
        ),
    ] {
        if let Some(path) = path {
            check_file(name, path, errors);
        }
    }
    if let Some(slots) = cfg
        .modules
        .hybrid
        .as_ref()
        .and_then(|h| h["slot"].as_array())
    {
        for slot in slots {
            for field in ["model", "normalize"] {
                if let Some(path) = slot[field].as_str() {
                    check_file(&format!("modules.hybrid.slot.{field}"), path, errors);
                }
            }
        }
    }
    if let Some(raw) = &cfg.paths.rawdata {
        check_file("paths.rawdata", raw, errors);
    }
    if let Some(rt) = &cfg.paths.runtime {
        check_file("paths.runtime", rt, errors);
    }
    if let Some(sp) = &cfg.case.single_point {
        if let Some(f) = &sp.site_file {
            check_file("case.single_point.site_file", f, errors);
        }
        if let Some(f) = &sp.met_file {
            check_file("case.single_point.met_file", f, errors);
        }
    }
    if let Some(ll) = &cfg.case.latlon {
        if let Some(f) = ll.mesh_file.as_deref().filter(|s| !s.trim().is_empty()) {
            check_file("case.latlon.mesh_file", f, errors);
        }
    }
    if let Some(un) = &cfg.case.unstructured {
        check_file("case.unstructured.mesh_file", &un.mesh_file, errors);
    }
    if let Some(cat) = &cfg.case.catchment {
        check_file("case.catchment.mesh_file", &cat.mesh_file, errors);
        if let Some(n) = cat
            .neighbour_file
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            check_file("case.catchment.neighbour_file", n, errors);
        }
    }
    if let Some(f) = &cfg.forcing {
        if let Some(d) = f.dir.as_deref().filter(|s| !s.trim().is_empty()) {
            if !Path::new(d).exists() {
                errors.push(format!("forcing.dir does not exist: {d}"));
            }
        }
        if let Some(file) = f.file.as_deref().filter(|s| !s.trim().is_empty()) {
            check_file("forcing.file", file, errors);
        }
        if let Some(custom) = &f.custom {
            check_file("forcing.custom.dir", &custom.dir, errors);
        }
    }
    if let Some(eval) = &cfg.evaluation {
        if !Path::new(&eval.obs).exists() {
            warnings.push(format!("evaluation.obs does not exist yet: {}", eval.obs));
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{parse_config_str, validate_config};

    const SHARED: &str = r#"
api_version: colm/v1
name: shared
paths: {root: runs}
case:
  kind: unstructured
  unstructured: {mesh_file: mesh.nc}
forcing: {preset: CMFDv2, dir: met}
time:
  spinup: {mode: shared_prefix, start: 2014-01-01, end: 2014-12-31}
  run: {start: 2015-01-01, end: 2016-12-31}
"#;

    #[test]
    fn shared_prefix_checks_the_final_namelist_before_reusing_land_data() {
        for change in [
            "case.namelist_overrides.DEF_file_mesh: other.nc",
            "case.namelist_overrides.def_use_crop: true",
            "case.namelist_overrides.DEF_USE_CatchLateralFlow: true",
            "modules.tuning.DEF_URBAN_RUN: true",
            "modules.tuning.DEF_LC_YEAR: 2020",
            "modules.tuning.DEF_USE_PC: true",
            "modules.tuning.DEF_SUBGRID_SCHEME: PFT",
            "modules.tuning.DEF_nx_blocks: 12",
            "case.namelist_overrides.DEF_domain%edgen: 51",
            "case.namelist_overrides.DEF_USE_USGS: true",
        ] {
            let yaml = format!("{SHARED}\nexperiments: [{{id: branch, overrides: {{{change}}}}}]");
            let loaded = parse_config_str(&yaml).unwrap();
            let report = validate_config(&loaded, false);
            assert!(
                report
                    .errors
                    .iter()
                    .any(|e| e.contains("shared_prefix") && e.contains("branch")),
                "{change}: {:?}",
                report.errors
            );
        }
    }

    #[test]
    fn shared_prefix_accepts_equivalent_overrides_and_independent_history_options() {
        let loaded = parse_config_str(&format!(
            "{SHARED}
experiments:
  - id: branch
    overrides:
      modules.tuning.DEF_FILE_MESH: other.nc
      case.namelist_overrides.def_file_mesh: mesh.nc
      modules.tuning.def_nx_blocks: 36
      modules.tuning.DEF_LC_YEAR: 2005
      modules.tuning.DEF_domain%edgee: 180.0
      case.namelist_overrides.DEF_USE_CROP: false
      case.namelist_overrides.DEF_HIST_lon_res: 1.0
"
        ))
        .unwrap();
        let report = validate_config(&loaded, false);
        assert!(report.ok, "{:?}", report.errors);
    }
}
