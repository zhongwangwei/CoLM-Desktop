//! Static validation for `colm/v1` YAML configurations.

use std::collections::BTreeSet;
use std::path::Path;

use anyhow::{bail, Result};
use colm_case::forcing_templates::FORCING_TEMPLATES;
use serde::Serialize;

use crate::merge::LoadedConfig;
use crate::render::render_cdr_toml;
use crate::schema::{CaseKind, ColmConfig, DomainBounds, SpinupMode, API_VERSION};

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

    let mut seen_exp = BTreeSet::new();
    for exp in &cfg.experiments {
        if let Err(err) = colm_case::validate_case_name(&exp.id) {
            errors.push(format!("experiment id {:?} is invalid: {err}", exp.id));
        }
        if !seen_exp.insert(exp.id.clone()) {
            errors.push(format!("duplicate experiment id {:?}", exp.id));
        }
        match loaded.materialize_overrides(&exp.overrides) {
            Ok((_raw, exp_cfg)) => {
                let mut exp_errors = Vec::new();
                let mut exp_warnings = Vec::new();
                validate_single(&exp_cfg, &mut exp_errors, &mut exp_warnings);
                for e in exp_errors {
                    errors.push(format!("experiment {:?}: {e}", exp.id));
                }
                for w in exp_warnings {
                    warnings.push(format!("experiment {:?}: {w}", exp.id));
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

fn validate_single(cfg: &ColmConfig, errors: &mut Vec<String>, warnings: &mut Vec<String>) {
    if cfg.api_version != API_VERSION {
        errors.push(format!(
            "unsupported api_version {:?}; expected {:?}",
            cfg.api_version, API_VERSION
        ));
    }
    if let Err(err) = colm_case::validate_case_name(&cfg.name) {
        errors.push(format!("invalid case name {:?}: {err}", cfg.name));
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
    let run_start = match SimpleDate::parse(&cfg.time.run.start) {
        Ok(d) => Some(d),
        Err(e) => {
            errors.push(format!("time.run.start: {e}"));
            None
        }
    };
    let run_end = match SimpleDate::parse(&cfg.time.run.end) {
        Ok(d) => Some(d),
        Err(e) => {
            errors.push(format!("time.run.end: {e}"));
            None
        }
    };
    if let (Some(s), Some(e)) = (run_start, run_end) {
        if s.as_tuple() > e.as_tuple() {
            errors.push(format!(
                "time.run.start ({}) must not be after time.run.end ({})",
                cfg.time.run.start, cfg.time.run.end
            ));
        }
    }
    if let Some(sp) = &cfg.time.spinup {
        match sp.mode {
            SpinupMode::Off => {}
            SpinupMode::Inline => {
                let y = sp.years.unwrap_or(0);
                let r = sp.repeat.unwrap_or(0);
                if y == 0 || r == 0 {
                    errors.push(
                        "time.spinup.mode=inline requires positive years and repeat".to_owned(),
                    );
                }
            }
            SpinupMode::SharedPrefix => {
                let sp_start = sp
                    .start
                    .as_deref()
                    .ok_or_else(|| {
                        "time.spinup.start is required for shared_prefix mode".to_owned()
                    })
                    .and_then(|s| {
                        SimpleDate::parse(s).map_err(|e| format!("time.spinup.start: {e}"))
                    });
                let sp_end = sp
                    .end
                    .as_deref()
                    .ok_or_else(|| "time.spinup.end is required for shared_prefix mode".to_owned())
                    .and_then(|s| {
                        SimpleDate::parse(s).map_err(|e| format!("time.spinup.end: {e}"))
                    });
                match (sp_start, sp_end) {
                    (Ok(ss), Ok(se)) => {
                        if ss.as_tuple() > se.as_tuple() {
                            errors.push(
                                "time.spinup.start must not be after time.spinup.end".to_owned(),
                            );
                        }
                        if let Some(rs) = run_start {
                            if se.as_tuple() >= rs.as_tuple() {
                                errors.push(
                                    "time.spinup.end must be strictly before time.run.start"
                                        .to_owned(),
                                );
                            } else if se.month == 12
                                && se.day == 31
                                && (rs.year != se.year + 1 || rs.month != 1 || rs.day != 1)
                            {
                                warnings.push(format!(
                                    "time.spinup.end ({}) and time.run.start ({}) are not contiguous",
                                    sp.end.as_deref().unwrap_or_default(),
                                    cfg.time.run.start
                                ));
                            }
                        }
                    }
                    (ss, se) => {
                        if let Err(e) = ss {
                            errors.push(e);
                        }
                        if let Err(e) = se {
                            errors.push(e);
                        }
                    }
                }
            }
        }
    }

    // CDR module validation.
    if let Some(cdr) = &cfg.modules.cdr {
        if let Err(err) = render_cdr_toml(cdr) {
            errors.push(format!(
                "modules.cdr cannot be rendered to cdr.toml: {err:#}"
            ));
        }
    }

    // Execution & resources validation.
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
