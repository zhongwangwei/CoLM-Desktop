//! Reverse-export an existing CoLM case directory (`case.nml` + optional `forcing.nml`,
//! `cdr.toml`, `hybrid.toml`) into a clean `colm/v1` YAML configuration.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result};
use colm_case::forcing_templates::FORCING_TEMPLATES;
use colm_namelist::Value as NmlValue;
use serde_json::Value as JsonValue;

use crate::schema::{
    BgcConfig, Blocks, CaseConfig, CaseKind, CatchmentConfig, ColmConfig, DomainBounds,
    ExecutionConfig, ForcingConfig, LaiConfig, LandCoverKind, LatLonConfig, ModulesConfig,
    OutputConfig, PathsConfig, PhysicsConfig, Resolution, RiverLakeConfig, SinglePointConfig,
    SpinupConfig, SpinupMode, SubgridKind, TimeConfig, TimeRange, UnstructuredConfig, API_VERSION,
};

/// Export an existing CoLM case directory into valid `colm/v1` YAML text.
pub fn export_case(case_dir: &Path) -> Result<String> {
    let case_nml_path = case_dir.join("case.nml");
    let text = std::fs::read_to_string(&case_nml_path)
        .with_context(|| format!("cannot read {}", case_nml_path.display()))?;
    let doc = colm_namelist::parse(&text)
        .with_context(|| format!("cannot parse {}", case_nml_path.display()))?;

    let mut consumed: Vec<String> = Vec::new();
    let get_str = |k: &str, used: &mut Vec<String>| -> Option<String> {
        let v = match doc.get(k)? {
            NmlValue::Str(s) => s.clone(),
            _ => return None,
        };
        used.push(k.to_ascii_lowercase());
        Some(v)
    };
    let get_i64 = |k: &str, used: &mut Vec<String>| -> Option<i64> {
        let v = match doc.get(k)? {
            NmlValue::Int(i) => *i,
            _ => return None,
        };
        used.push(k.to_ascii_lowercase());
        Some(v)
    };
    let get_f64 = |k: &str, used: &mut Vec<String>| -> Option<f64> {
        let v = doc.get(k)?.as_f64()?;
        used.push(k.to_ascii_lowercase());
        Some(v)
    };
    let get_bool = |k: &str, used: &mut Vec<String>| -> Option<bool> {
        let v = match doc.get(k)? {
            NmlValue::Bool(b) => *b,
            _ => return None,
        };
        used.push(k.to_ascii_lowercase());
        Some(v)
    };

    let name = get_str("DEF_CASE_NAME", &mut consumed).unwrap_or_else(|| {
        case_dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("exported_case")
            .to_owned()
    });

    let rawdata = get_str("DEF_dir_rawdata", &mut consumed);
    let runtime = get_str("DEF_dir_runtime", &mut consumed);
    let _ = get_str("DEF_dir_output", &mut consumed);
    let root = if case_dir
        .parent()
        .and_then(Path::file_name)
        .is_some_and(|n| n == "cases")
    {
        case_dir
            .parent()
            .and_then(Path::parent)
            .filter(|p| !p.as_os_str().is_empty())
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|| case_dir.to_string_lossy().to_string())
    } else {
        case_dir.to_string_lossy().to_string()
    };

    // Infer CaseKind.
    let has_site = doc.get("SITE_fsitedata").is_some() || doc.get("SITE_lon_location").is_some();
    let has_catchment = doc.get("DEF_CatchmentMesh_data").is_some();
    let has_mesh = doc.get("DEF_file_mesh").is_some();
    let has_grid_res = doc.get("DEF_GRIDBASED_lon_res").is_some();

    let kind = if has_site {
        CaseKind::SinglePoint
    } else if has_catchment {
        CaseKind::Catchment
    } else if has_mesh && !has_grid_res {
        CaseKind::Unstructured
    } else {
        CaseKind::LatLon
    };

    let domain = match (
        get_f64("DEF_domain%edges", &mut consumed),
        get_f64("DEF_domain%edgen", &mut consumed),
        get_f64("DEF_domain%edgew", &mut consumed),
        get_f64("DEF_domain%edgee", &mut consumed),
    ) {
        (Some(south), Some(north), Some(west), Some(east)) => Some(DomainBounds {
            south,
            north,
            west,
            east,
        }),
        _ => None,
    };
    let blocks = match (
        get_i64("DEF_nx_blocks", &mut consumed),
        get_i64("DEF_ny_blocks", &mut consumed),
    ) {
        (Some(nx), Some(ny)) if nx > 0 && ny > 0 => Some(Blocks {
            nx: nx as u32,
            ny: ny as u32,
        }),
        _ => None,
    };

    let (mut latlon, mut single_point, mut unstructured, mut catchment) = (None, None, None, None);
    match kind {
        CaseKind::LatLon => {
            let dlon = get_f64("DEF_GRIDBASED_lon_res", &mut consumed).unwrap_or(0.5);
            let dlat = get_f64("DEF_GRIDBASED_lat_res", &mut consumed).unwrap_or(0.5);
            let mesh_file = get_str("DEF_file_mesh", &mut consumed).filter(|s| !s.is_empty());
            for (key, resolution) in [("DEF_HIST_lon_res", dlon), ("DEF_HIST_lat_res", dlat)] {
                if doc.get(key).and_then(NmlValue::as_f64) == Some(resolution) {
                    consumed.push(key.to_ascii_lowercase());
                }
            }
            latlon = Some(LatLonConfig {
                domain: domain.unwrap_or(DomainBounds {
                    south: -90.0,
                    north: 90.0,
                    west: -180.0,
                    east: 180.0,
                }),
                resolution: Resolution { dlon, dlat },
                blocks,
                mesh_file,
            });
        }
        CaseKind::SinglePoint => {
            single_point = Some(SinglePointConfig {
                site_file: get_str("SITE_fsitedata", &mut consumed),
                lon: get_f64("SITE_lon_location", &mut consumed),
                lat: get_f64("SITE_lat_location", &mut consumed),
                landtype: get_i64("SITE_landtype", &mut consumed).map(|v| v as i32),
                met_file: None,
            });
        }
        CaseKind::Unstructured => {
            let mesh_file = get_str("DEF_file_mesh", &mut consumed).unwrap_or_default();
            let hist_res = match (
                get_f64("DEF_HIST_lon_res", &mut consumed),
                get_f64("DEF_HIST_lat_res", &mut consumed),
            ) {
                (Some(dlon), Some(dlat)) => Some(Resolution { dlon, dlat }),
                _ => None,
            };
            unstructured = Some(UnstructuredConfig {
                mesh_file,
                domain,
                blocks,
                hist_resolution: hist_res,
            });
        }
        CaseKind::Catchment => {
            let mesh_file = get_str("DEF_CatchmentMesh_data", &mut consumed).unwrap_or_default();
            let neighbour_file = get_str("DEF_ElementNeighbour_file", &mut consumed);
            catchment = Some(CatchmentConfig {
                mesh_file,
                neighbour_file,
                domain,
                blocks,
            });
        }
    }

    let subgrid = if get_bool("DEF_USE_PFT", &mut consumed) == Some(true) {
        SubgridKind::Pft
    } else if get_bool("DEF_USE_PC", &mut consumed) == Some(true) {
        SubgridKind::Pc
    } else {
        SubgridKind::Lct
    };
    consumed.push("def_use_lct".to_owned());
    consumed.push("def_subgrid_scheme".to_owned());

    let sy = get_i64("DEF_simulation_time%start_year", &mut consumed).unwrap_or(2000) as i32;
    let sm = get_i64("DEF_simulation_time%start_month", &mut consumed).unwrap_or(1) as u32;
    let sd = get_i64("DEF_simulation_time%start_day", &mut consumed).unwrap_or(1) as u32;
    let ss = get_i64("DEF_simulation_time%start_sec", &mut consumed).map(|v| v as u32);
    let ey = get_i64("DEF_simulation_time%end_year", &mut consumed).unwrap_or(sy as i64) as i32;
    let em = get_i64("DEF_simulation_time%end_month", &mut consumed).unwrap_or(12) as u32;
    let ed = get_i64("DEF_simulation_time%end_day", &mut consumed).unwrap_or(31) as u32;
    let es = get_i64("DEF_simulation_time%end_sec", &mut consumed).map(|v| v as u32);
    let greenwich = get_bool("DEF_simulation_time%greenwich", &mut consumed);
    let timestep_s = get_f64("DEF_simulation_time%timestep", &mut consumed);
    let sp_year =
        i32::try_from(get_i64("DEF_simulation_time%spinup_year", &mut consumed).unwrap_or(0))?;
    let sp_repeat = get_i64("DEF_simulation_time%spinup_repeat", &mut consumed)
        .unwrap_or(i64::from(sp_year > 0));
    let start = (sy, sm, sd, ss.unwrap_or(0));
    let mut sp = colm_case::Spinup {
        years: sp_year.saturating_sub(sy).max(0) as u32,
        repeat: u32::try_from(sp_repeat)?,
    };
    // A Feb 29 start can have a valid explicit cutoff but no whole-year anniversary.
    if (sm, sd) == (2, 29) && colm_case::spinup_cutoff(start, sp).is_err() {
        sp = colm_case::Spinup::OFF;
    }
    let spinup = Some(SpinupConfig {
        mode: if sp.is_on() {
            SpinupMode::Inline
        } else {
            SpinupMode::Off
        },
        start: None,
        end: None,
        years: sp.is_on().then_some(sp.years),
        repeat: sp.is_on().then_some(sp.repeat),
    });
    // Preserve only differences from the renderer, including same-year cutoffs.
    // Omitted month/day/second use the Fortran defaults, not the run's start.
    let mut namelist_overrides = BTreeMap::new();
    for (key, derived) in colm_case::spinup_fields(start, sp)? {
        let actual = match key.as_str() {
            "DEF_simulation_time%spinup_year" => i64::from(sp_year),
            "DEF_simulation_time%spinup_repeat" => sp_repeat,
            _ => get_i64(&key, &mut consumed).unwrap_or(if key.ends_with("_sec") { 0 } else { 1 }),
        };
        if derived != NmlValue::Int(actual) {
            namelist_overrides.insert(key, JsonValue::from(actual));
        }
    }

    // A typed filename implicitly enables initialization. Keep disabled pairs in overrides.
    let init_file = |flag: &str, file: &str, used: &mut Vec<String>| {
        if !matches!(doc.get(flag), Some(NmlValue::Bool(true))) {
            return None;
        }
        let path = get_str(file, used)?;
        used.push(flag.to_ascii_lowercase());
        Some(path)
    };
    let bgc = get_bool("DEF_USE_BGC", &mut consumed).map(|enabled| BgcConfig {
        enabled,
        nitrif: get_bool("DEF_USE_NITRIF", &mut consumed),
        fert: get_bool("DEF_USE_FERT", &mut consumed),
        cn_soy_fix_n: get_bool("DEF_USE_CNSOYFIXN", &mut consumed),
        cn_init: init_file("DEF_USE_CN_INIT", "DEF_file_cn_init", &mut consumed),
    });
    let soil_init = init_file("DEF_USE_SoilInit", "DEF_file_SoilInit", &mut consumed);

    let riverlake =
        get_bool("DEF_USE_GridRiverLakeFlow", &mut consumed).map(|enabled| RiverLakeConfig {
            enabled,
            regional: get_bool("DEF_UnitCatchment_regional", &mut consumed),
            file: get_str("DEF_UnitCatchment_file", &mut consumed),
        });

    let runoff_scheme = get_i64("DEF_Runoff_SCHEME", &mut consumed).map(|v| v as i32);
    let topmodel_method = get_i64("DEF_TOPMOD_method", &mut consumed).map(|v| v as i32);
    let physics = PhysicsConfig {
        runoff_scheme,
        topmodel_method,
        bgc,
        soil_init,
        riverlake,
        urban: get_bool("DEF_URBAN_RUN", &mut consumed).unwrap_or(false),
        crop: get_bool("DEF_USE_CROP", &mut consumed).unwrap_or(false),
        lateral_flow: get_bool("DEF_USE_CatchLateralFlow", &mut consumed).unwrap_or(false),
    };

    let land_cover_year = get_i64("DEF_LC_YEAR", &mut consumed).map(|v| v as i32);
    let lai_monthly = get_bool("DEF_LAI_MONTHLY", &mut consumed);
    let lai_yearly = get_bool("DEF_LAI_CHANGE_YEARLY", &mut consumed);
    let lai_start = get_i64("DEF_LAI_START_YEAR", &mut consumed).map(|v| v as i32);
    let lai_end = get_i64("DEF_LAI_END_YEAR", &mut consumed).map(|v| v as i32);
    let lai = if lai_monthly.is_some()
        || lai_yearly.is_some()
        || lai_start.is_some()
        || lai_end.is_some()
    {
        Some(LaiConfig {
            monthly: lai_monthly,
            change_yearly: lai_yearly,
            start_year: lai_start,
            end_year: lai_end,
        })
    } else {
        None
    };

    let hist_vars_out_default = get_bool("DEF_hist_vars_out_default", &mut consumed);
    let mut hist_vars = Vec::new();
    if hist_vars_out_default == Some(false)
        && matches!(doc.get("DEF_HIST_vars_namelist"), Some(NmlValue::Str(s)) if s == "history.nml")
    {
        // Keep external or mixed on/off history files as namelist overrides.
        let path = case_dir.join("history.nml");
        if path.is_file() {
            let history = colm_namelist::parse(&std::fs::read_to_string(path)?)?;
            let mut seen = std::collections::BTreeSet::new();
            let keys: Vec<_> = history
                .paths()
                .into_iter()
                .filter(|k| seen.insert(k.to_ascii_lowercase()))
                .collect();
            if !keys.is_empty()
                && keys.iter().all(|key| {
                    key.get(.."DEF_hist_vars%".len())
                        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("DEF_hist_vars%"))
                        && matches!(history.get(key), Some(NmlValue::Bool(true)))
                })
            {
                hist_vars = keys
                    .iter()
                    .map(|key| key["DEF_hist_vars%".len()..].to_owned())
                    .collect();
                consumed.push("def_hist_vars_namelist".to_owned());
            }
        }
    }
    let output = OutputConfig {
        hist_freq: get_str("DEF_HIST_FREQ", &mut consumed).map(|s| s.to_ascii_lowercase()),
        hist_groupby: get_str("DEF_HIST_groupby", &mut consumed).map(|s| s.to_ascii_lowercase()),
        hist_mode: get_str("DEF_HIST_mode", &mut consumed).map(|s| s.to_ascii_lowercase()),
        restart_freq: get_str("DEF_WRST_FREQ", &mut consumed).map(|s| s.to_ascii_lowercase()),
        compress_level: get_i64("DEF_HIST_CompressLevel", &mut consumed).map(|v| v as u32),
        hist_write_back: get_bool("DEF_HIST_WriteBack", &mut consumed),
        hist_vars_out_default,
        hist_vars,
    };
    if matches!(doc.get("DEF_REST_CompressLevel"), Some(NmlValue::Int(level)) if output.compress_level.map(i64::from) == Some(*level))
    {
        consumed.push("def_rest_compresslevel".to_owned());
    }

    let meta: Option<JsonValue> = std::fs::read_to_string(case_dir.join(".colm-desktop.json"))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok());
    let staged = meta
        .as_ref()
        .and_then(|v| v.get("run_host"))
        .and_then(JsonValue::as_str)
        .is_some();
    let local_forcing = case_dir.join("forcing.nml");
    let forcing_nml_path = get_str("DEF_forcing_namelist", &mut consumed)
        .map(|path| {
            // Remote scripts refer to the deployed path. Export from the staged copy.
            if staged && Path::new(&path).ends_with("forcing.nml") && local_forcing.is_file() {
                local_forcing.clone()
            } else {
                case_dir.join(path)
            }
        })
        .or_else(|| local_forcing.is_file().then_some(local_forcing));
    let land_cover = meta
        .as_ref()
        .and_then(read_land_cover_from_desktop_meta)
        .unwrap_or(LandCoverKind::Igbp);

    // Preserve any unmapped namelist keys losslessly.
    for k in doc.paths() {
        if consumed.iter().any(|c| c.eq_ignore_ascii_case(&k)) {
            continue;
        }
        if let Some(v) = doc.get(&k) {
            namelist_overrides.insert(k, nml_to_json(v));
        }
    }

    // Optional CDR & Hybrid sidecars.
    let cdr = {
        let p = case_dir.join("cdr.toml");
        if p.is_file() {
            let s = std::fs::read_to_string(&p)?;
            let tv: toml::Value = toml::from_str(&s)?;
            Some(serde_json::to_value(tv)?)
        } else {
            None
        }
    };
    let hybrid = {
        let p = case_dir.join("hybrid.toml");
        if p.is_file() {
            let s = std::fs::read_to_string(&p)?;
            let tv: toml::Value = toml::from_str(&s)?;
            Some(serde_json::to_value(tv)?)
        } else {
            None
        }
    };

    let mut cfg = ColmConfig {
        api_version: API_VERSION.to_owned(),
        name,
        extends: None,
        paths: PathsConfig {
            root,
            rawdata,
            runtime,
        },
        case: CaseConfig {
            kind,
            latlon,
            single_point,
            unstructured,
            catchment,
            land_cover,
            subgrid,
            land_cover_year,
            lai,
            physics,
            output,
            namelist_overrides,
        },
        forcing: None,
        time: TimeConfig {
            greenwich,
            timestep_s,
            spinup,
            run: TimeRange {
                start: format!("{sy:04}-{sm:02}-{sd:02}"),
                end: format!("{ey:04}-{em:02}-{ed:02}"),
                start_sec: ss,
                end_sec: es,
            },
            segment: crate::schema::SegmentMode::None,
        },
        modules: ModulesConfig {
            cdr,
            hybrid,
            tuning: BTreeMap::new(),
        },
        experiments: Vec::new(),
        execution: ExecutionConfig::default(),
        study: None,
        evaluation: None,
        postprocess: None,
    };

    if let Some(path) = forcing_nml_path {
        if let Some(warning) = export_forcing(&path, &mut cfg)? {
            // Preserve the external reference for Fortran syntax the parser cannot represent.
            let warning = warning.replace(['\r', '\n'], " ");
            return Ok(format!("# WARNING: {warning}\n{}", cfg.to_yaml()?));
        }
    }
    cfg.to_yaml().context("cannot serialize exported CoLM YAML")
}

fn read_land_cover_from_desktop_meta(val: &JsonValue) -> Option<LandCoverKind> {
    let mode = val.get("mode")?.as_str()?.trim().to_ascii_lowercase();
    if mode == "usgs" || mode.ends_with("-usgs") {
        Some(LandCoverKind::Usgs)
    } else {
        Some(LandCoverKind::Igbp)
    }
}

// Fortran applies whole-array and indexed assignments in document order.
pub(crate) fn point_strings<'a, const N: usize>(
    doc: &'a colm_namelist::Document,
    field: &str,
) -> Option<[&'a str; N]> {
    use colm_namelist::{document::Item, Segment, Value};
    let key = colm_namelist::Path::parse(field).ok()?;
    let mut names = [""; N];
    for item in &doc.items {
        let Item::Entry(entry) = item else { continue };
        let start = match entry.path.segments.strip_prefix(key.segments.as_slice()) {
            Some([]) => 0,
            Some([Segment::Index(i)]) => i.checked_sub(1)?,
            _ => continue,
        };
        let values = match &entry.value {
            Value::List(values) => values.as_slice(),
            value => std::slice::from_ref(value),
        };
        for (slot, value) in names.iter_mut().skip(start).zip(values) {
            let Value::Str(name) = value else {
                return None;
            };
            *slot = name.trim();
        }
    }
    (!names.contains(&"")).then_some(names)
}

pub(crate) fn extract_point_met_file(fdoc: &colm_namelist::Document) -> Option<String> {
    let dataset = match fdoc.get("DEF_forcing%dataset") {
        Some(NmlValue::Str(s)) => s.trim(),
        _ => return None,
    };
    if !dataset.eq_ignore_ascii_case("POINT") {
        return None;
    }
    let dir = match fdoc.get("DEF_dir_forcing") {
        Some(NmlValue::Str(s)) => s.trim(),
        _ => return None,
    };
    let [fname] = point_strings(fdoc, "DEF_forcing%fprefix")?;
    let joined = if dir.is_empty() {
        fname.to_owned()
    } else if dir.ends_with('/') || dir.ends_with('\\') {
        format!("{dir}{fname}")
    } else {
        format!("{dir}/{fname}")
    };
    Some(joined)
}

fn export_forcing(path: &Path, cfg: &mut ColmConfig) -> Result<Option<String>> {
    let fallback = ForcingConfig {
        file: Some(path.to_string_lossy().into_owned()),
        ..Default::default()
    };
    if !path.is_file() {
        cfg.forcing = Some(fallback);
        return Ok(None);
    }
    let text = std::fs::read_to_string(path)?;
    let actual = match colm_namelist::parse(&text) {
        Ok(doc) => doc,
        Err(error) => {
            cfg.forcing = Some(fallback);
            return Ok(Some(format!(
                "Cannot parse {} ({error:#}). Check forcing.file before running.",
                path.display()
            )));
        }
    };
    if let (Some(sp), Some(met)) = (
        cfg.case.single_point.as_mut(),
        extract_point_met_file(&actual),
    ) {
        sp.met_file = Some(met);
    } else if let (Some(NmlValue::Str(dataset)), Some(NmlValue::Str(dir))) = (
        actual.get("DEF_forcing%dataset"),
        actual.get("DEF_dir_forcing"),
    ) {
        if let Some((name, _)) = FORCING_TEMPLATES
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(dataset))
        {
            cfg.forcing = Some(ForcingConfig {
                preset: Some((*name).to_owned()),
                dir: Some(dir.clone()),
                ..Default::default()
            });
        }
    }
    // Compare against the same defaults used for rendering, including POINT.
    let Some(base) = crate::render::render_forcing_nml(cfg)? else {
        cfg.forcing = Some(fallback);
        return Ok(None);
    };
    let defaults = colm_namelist::parse(&base)?;
    for key in actual.paths() {
        let Some(value) = actual.get(&key) else {
            continue;
        };
        match (key.to_ascii_lowercase().as_str(), value) {
            ("def_dir_forcing" | "def_forcing%dataset", _) => continue,
            ("def_forcing%regional", NmlValue::Bool(flag)) => {
                cfg.forcing.get_or_insert_default().regional = Some(*flag);
            }
            _ => {
                let json = nml_to_json(value);
                if !defaults.get(&key).is_some_and(|v| nml_to_json(v) == json) {
                    cfg.forcing
                        .get_or_insert_default()
                        .overrides
                        .insert(key, json);
                }
            }
        }
    }
    Ok(None)
}

fn nml_to_json(v: &NmlValue) -> JsonValue {
    match v {
        NmlValue::Bool(b) => JsonValue::Bool(*b),
        NmlValue::Int(i) => JsonValue::from(*i),
        NmlValue::Real { text } => v
            .as_f64()
            .and_then(serde_json::Number::from_f64)
            .map(JsonValue::Number)
            .unwrap_or_else(|| JsonValue::String(text.clone())),
        NmlValue::Str(s) => JsonValue::String(s.clone()),
        NmlValue::List(items) => JsonValue::Array(items.iter().map(nml_to_json).collect()),
    }
}
