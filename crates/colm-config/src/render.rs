//! Deterministic rendering from `colm/v1` YAML to standard CoLM files (`case.nml`, `forcing.nml`,
//! `cdr.toml`, `hybrid.toml`, `study.json`, and SLURM/PBS/LSF orchestration scripts).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use colm_case::forcing_templates::{render_forcing_namelist, FORCING_TEMPLATES};
use serde::Serialize;
use serde_json::Value as JsonValue;

use crate::merge::LoadedConfig;
use crate::schema::{CaseKind, ColmConfig, SegmentMode, SpinupMode};
use crate::validate::SimpleDate;

#[derive(Debug, Clone, Serialize)]
pub struct RenderedCase {
    pub role: String,
    pub dir: PathBuf,
    pub files: Vec<PathBuf>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RenderResult {
    pub root: PathBuf,
    pub cases: Vec<RenderedCase>,
    pub scripts: Vec<PathBuf>,
    pub submit_script: Option<PathBuf>,
    pub study_file: Option<PathBuf>,
}

/// Render a validated [`LoadedConfig`] into concrete CoLM case directories and optional scripts.
pub fn render_project(loaded: &LoadedConfig, out_override: Option<&Path>) -> Result<RenderResult> {
    let cfg = &loaded.config;
    let root = if let Some(override_dir) = out_override {
        override_dir.to_path_buf()
    } else {
        let candidate = PathBuf::from(&cfg.paths.root);
        if candidate.is_relative() {
            match loaded
                .source_path
                .as_deref()
                .and_then(Path::parent)
                .filter(|p| !p.as_os_str().is_empty())
            {
                Some(base_dir) => base_dir.join(candidate),
                None => candidate,
            }
        } else {
            candidate
        }
    };
    let root_str = root.to_string_lossy().to_string();

    let mut cases = Vec::new();
    let mut scripts = Vec::new();
    let mut submit_script = None;

    let spinup_mode = cfg.time.spinup.as_ref().map(|s| s.mode).unwrap_or_default();
    let has_shared_spinup = spinup_mode == SpinupMode::SharedPrefix;
    let spinup_dir_name = format!("{}_spinup", cfg.name);
    let spinup_case_dir = root.join("cases").join(&spinup_dir_name);

    // 1. Optional shared no-perturbation spin-up prefix case.
    let mut spinup_years: Vec<i32> = Vec::new();
    if has_shared_spinup {
        let sp = cfg
            .time
            .spinup
            .as_ref()
            .context("shared_prefix spinup requires time.spinup section")?;
        let start_s = sp.start.as_deref().context("missing time.spinup.start")?;
        let end_s = sp.end.as_deref().context("missing time.spinup.end")?;
        let s_date = SimpleDate::parse(start_s)?;
        let e_date = SimpleDate::parse(end_s)?;
        spinup_years = (s_date.year..=e_date.year).collect();
        let mut spinup_cfg = cfg.clone();
        spinup_cfg.modules.cdr = spinup_cfg.modules.cdr.as_ref().map(zero_cdr_application);
        let rendered = write_case_dir(
            &spinup_cfg,
            &spinup_case_dir,
            "spinup",
            start_s,
            end_s,
            true,
            true,
        )?;
        cases.push(rendered);
    }

    // 2. Main case or branched experiments.
    let run_s_date = SimpleDate::parse(&cfg.time.run.start)?;
    let run_e_date = SimpleDate::parse(&cfg.time.run.end)?;
    let run_years: Vec<i32> = (run_s_date.year..=run_e_date.year).collect();

    let mut exp_entries: Vec<(String, PathBuf, ColmConfig)> = Vec::new();
    if cfg.experiments.is_empty() {
        let dir = root.join("cases").join(&cfg.name);
        let rendered = write_case_dir(
            cfg,
            &dir,
            &cfg.name,
            &cfg.time.run.start,
            &cfg.time.run.end,
            !has_shared_spinup,
            false,
        )?;
        exp_entries.push((cfg.name.clone(), dir, cfg.clone()));
        cases.push(rendered);
    } else {
        for exp in &cfg.experiments {
            let (_, exp_cfg) = loaded.materialize_overrides(&exp.overrides)?;
            let dir = root.join("cases").join(format!("{}_{}", cfg.name, exp.id));
            let rendered = write_case_dir(
                &exp_cfg,
                &dir,
                &exp.id,
                &exp_cfg.time.run.start,
                &exp_cfg.time.run.end,
                !has_shared_spinup,
                false,
            )?;
            exp_entries.push((exp.id.clone(), dir, exp_cfg));
            cases.push(rendered);
        }
    }

    // 3. Optional study.json.
    let study_file = if let Some(study) = &cfg.study {
        let path = root.join("study.json");
        std::fs::create_dir_all(&root)?;
        std::fs::write(&path, serde_json::to_string_pretty(study)?)?;
        Some(path)
    } else {
        None
    };

    // 4. Optional scheduler scripts (SLURM / PBS / LSF).
    if cfg.execution.target.is_scheduler() {
        let scripts_dir = root.join("scripts");
        std::fs::create_dir_all(&scripts_dir)?;
        std::fs::create_dir_all(root.join("logs"))?;

        let prep_cases: Vec<PathBuf> = if has_shared_spinup {
            vec![spinup_case_dir.clone()]
        } else {
            exp_entries.iter().map(|(_, d, _)| d.clone()).collect()
        };

        let ext = script_ext(cfg.execution.target);
        let prep_path = scripts_dir.join(format!("prep.{ext}"));
        std::fs::write(&prep_path, render_prep_script(cfg, &root_str, &prep_cases))?;
        scripts.push(prep_path);

        let seg_path = scripts_dir.join(format!("run_segment.{ext}"));
        std::fs::write(&seg_path, render_segment_script(cfg, &root_str))?;
        scripts.push(seg_path);

        if has_shared_spinup {
            let branch_year = run_s_date.year;
            let branch_path = scripts_dir.join(format!("branch_from_spinup.{ext}"));
            let targets: Vec<PathBuf> = exp_entries.iter().map(|(_, d, _)| d.clone()).collect();
            std::fs::write(
                &branch_path,
                render_branch_script(cfg, &root_str, &spinup_case_dir, &targets, branch_year),
            )?;
            scripts.push(branch_path);
        }

        let submit_path = scripts_dir.join("submit_all.sh");
        let exp_names: Vec<(String, PathBuf)> = exp_entries
            .iter()
            .map(|(id, d, _)| (id.clone(), d.clone()))
            .collect();
        std::fs::write(
            &submit_path,
            render_submit_script(
                cfg,
                &root_str,
                &spinup_case_dir,
                has_shared_spinup,
                &spinup_years,
                &exp_names,
                &run_years,
            ),
        )?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&submit_path)?.permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&submit_path, perms)?;
        }
        scripts.push(submit_path.clone());
        submit_script = Some(submit_path);
    }

    Ok(RenderResult {
        root,
        cases,
        scripts,
        submit_script,
        study_file,
    })
}

fn write_case_dir(
    cfg: &ColmConfig,
    case_dir: &Path,
    role: &str,
    start_ymd: &str,
    end_ymd: &str,
    allow_inline_spinup: bool,
    is_spinup_prefix: bool,
) -> Result<RenderedCase> {
    std::fs::create_dir_all(case_dir)
        .with_context(|| format!("cannot create case dir {}", case_dir.display()))?;
    let mut files = Vec::new();

    // forcing.nml
    let forcing_path = case_dir.join("forcing.nml");
    if let Some(forcing_text) = render_forcing_nml(cfg)? {
        std::fs::write(&forcing_path, forcing_text)?;
        files.push(forcing_path);
    }

    // case.nml (and case_<YEAR>.nml when segment == yearly)
    if cfg.time.segment == SegmentMode::Yearly {
        let s = SimpleDate::parse(start_ymd)?;
        let e = SimpleDate::parse(end_ymd)?;
        let mut first_year_text = None;
        for y in s.year..=e.year {
            let ys = if y == s.year {
                start_ymd.to_owned()
            } else {
                format!("{y:04}-01-01")
            };
            let ye = if y == e.year {
                end_ymd.to_owned()
            } else {
                format!("{y:04}-12-31")
            };
            let text = render_case_nml(cfg, case_dir, &ys, &ye, false, is_spinup_prefix)?;
            let yp = case_dir.join(format!("case_{y:04}.nml"));
            std::fs::write(&yp, &text)?;
            files.push(yp);
            if first_year_text.is_none() {
                first_year_text = Some(text);
            }
        }
        let main_nml = case_dir.join("case.nml");
        if let Some(t) = first_year_text {
            std::fs::write(&main_nml, t)?;
            files.push(main_nml);
        }
    } else {
        let text = render_case_nml(
            cfg,
            case_dir,
            start_ymd,
            end_ymd,
            allow_inline_spinup,
            is_spinup_prefix,
        )?;
        let main_nml = case_dir.join("case.nml");
        std::fs::write(&main_nml, text)?;
        files.push(main_nml);
    }

    // cdr.toml
    if let Some(cdr) = &cfg.modules.cdr {
        let cdr_text = render_cdr_toml(cdr)?;
        let cdr_path = case_dir.join("cdr.toml");
        std::fs::write(&cdr_path, cdr_text)?;
        files.push(cdr_path);
    }

    // hybrid.toml
    if let Some(hybrid) = &cfg.modules.hybrid {
        let hybrid_text = render_hybrid_toml(hybrid)?;
        let hybrid_path = case_dir.join("hybrid.toml");
        std::fs::write(&hybrid_path, hybrid_text)?;
        files.push(hybrid_path);
    }

    // .colm-desktop.json so GUI openCase preserves land_cover (USGS/IGBP), engine, crop, run_host.
    let meta_path = case_dir.join(".colm-desktop.json");
    let base_mode = match cfg.case.subgrid {
        crate::schema::SubgridKind::Pft => "pft",
        crate::schema::SubgridKind::Pc => "pc",
        crate::schema::SubgridKind::Lct => match cfg.case.land_cover {
            crate::schema::LandCoverKind::Igbp => "igbp",
            crate::schema::LandCoverKind::Usgs => "usgs",
        },
    };
    let mode = if cfg.case.physics.urban {
        format!("urban-{base_mode}")
    } else {
        base_mode.to_owned()
    };
    let mut meta = serde_json::Map::new();
    meta.insert("mode".to_owned(), JsonValue::String(mode));
    meta.insert(
        "engine".to_owned(),
        JsonValue::String(cfg.execution.engine.as_str().to_owned()),
    );
    if cfg.case.physics.crop {
        meta.insert("crop".to_owned(), JsonValue::Bool(true));
    }
    if let Some(host) = cfg
        .execution
        .host
        .as_deref()
        .filter(|h| !h.trim().is_empty())
    {
        meta.insert("run_host".to_owned(), JsonValue::String(host.to_owned()));
    }
    if let Some(eval) = &cfg.evaluation {
        if !eval.obs.trim().is_empty() {
            meta.insert("obs_file".to_owned(), JsonValue::String(eval.obs.clone()));
        }
    }
    std::fs::write(&meta_path, serde_json::to_string_pretty(&meta)?)?;
    files.push(meta_path);

    Ok(RenderedCase {
        role: role.to_owned(),
        dir: case_dir.to_path_buf(),
        files,
    })
}

/// Render `&nl_colm ... /` namelist text for a single simulation window.
pub fn render_case_nml(
    cfg: &ColmConfig,
    case_dir: &Path,
    start_ymd: &str,
    end_ymd: &str,
    allow_inline_spinup: bool,
    _is_spinup_prefix: bool,
) -> Result<String> {
    let s = SimpleDate::parse(start_ymd)?;
    let e = SimpleDate::parse(end_ymd)?;
    let out_dir = ensure_trailing_slash(&case_dir.join("out").to_string_lossy());
    let forcing_nml = case_dir.join("forcing.nml").to_string_lossy().to_string();

    let mut entries: Vec<(String, String)> = Vec::new();
    let mut push = |k: &str, v: String| {
        if let Some(slot) = entries
            .iter_mut()
            .find(|(key, _)| key.eq_ignore_ascii_case(k))
        {
            slot.1 = v;
        } else {
            entries.push((k.to_owned(), v));
        }
    };

    push("DEF_CASE_NAME", nml_str(&cfg.name));

    match cfg.case.kind {
        CaseKind::LatLon => {
            let ll = cfg
                .case
                .latlon
                .as_ref()
                .context("case.latlon missing for kind=latlon")?;
            push("DEF_domain%edges", nml_real(ll.domain.south));
            push("DEF_domain%edgen", nml_real(ll.domain.north));
            push("DEF_domain%edgew", nml_real(ll.domain.west));
            push("DEF_domain%edgee", nml_real(ll.domain.east));
            let blocks = ll
                .blocks
                .unwrap_or(crate::schema::Blocks { nx: 36, ny: 18 });
            push("DEF_nx_blocks", blocks.nx.to_string());
            push("DEF_ny_blocks", blocks.ny.to_string());
            push("DEF_GRIDBASED_lon_res", nml_real(ll.resolution.dlon));
            push("DEF_GRIDBASED_lat_res", nml_real(ll.resolution.dlat));
            push("DEF_HIST_lon_res", nml_real(ll.resolution.dlon));
            push("DEF_HIST_lat_res", nml_real(ll.resolution.dlat));
            if let Some(mesh) = ll.mesh_file.as_deref().filter(|m| !m.trim().is_empty()) {
                push("DEF_file_mesh", nml_str(mesh));
            }
        }
        CaseKind::SinglePoint => {
            let sp = cfg
                .case
                .single_point
                .as_ref()
                .context("case.single_point missing for kind=single_point")?;
            if let Some(site) = sp.site_file.as_deref().filter(|m| !m.trim().is_empty()) {
                push("SITE_fsitedata", nml_str(site));
            }
            if let Some(lon) = sp.lon {
                push("SITE_lon_location", nml_real(lon));
            }
            if let Some(lat) = sp.lat {
                push("SITE_lat_location", nml_real(lat));
            }
            if let Some(lt) = sp.landtype {
                push("SITE_landtype", lt.to_string());
            }
        }
        CaseKind::Unstructured => {
            let un = cfg
                .case
                .unstructured
                .as_ref()
                .context("case.unstructured missing for kind=unstructured")?;
            push("DEF_file_mesh", nml_str(&un.mesh_file));
            if let Some(dom) = &un.domain {
                push("DEF_domain%edges", nml_real(dom.south));
                push("DEF_domain%edgen", nml_real(dom.north));
                push("DEF_domain%edgew", nml_real(dom.west));
                push("DEF_domain%edgee", nml_real(dom.east));
            }
            let blocks = un
                .blocks
                .unwrap_or(crate::schema::Blocks { nx: 36, ny: 18 });
            push("DEF_nx_blocks", blocks.nx.to_string());
            push("DEF_ny_blocks", blocks.ny.to_string());
            if let Some(hr) = &un.hist_resolution {
                push("DEF_HIST_lon_res", nml_real(hr.dlon));
                push("DEF_HIST_lat_res", nml_real(hr.dlat));
            }
        }
        CaseKind::Catchment => {
            let cat = cfg
                .case
                .catchment
                .as_ref()
                .context("case.catchment missing for kind=catchment")?;
            push("DEF_CatchmentMesh_data", nml_str(&cat.mesh_file));
            let neighbour = cat
                .neighbour_file
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&cat.mesh_file);
            push("DEF_ElementNeighbour_file", nml_str(neighbour));
            if let Some(dom) = &cat.domain {
                push("DEF_domain%edges", nml_real(dom.south));
                push("DEF_domain%edgen", nml_real(dom.north));
                push("DEF_domain%edgew", nml_real(dom.west));
                push("DEF_domain%edgee", nml_real(dom.east));
            }
            let blocks = cat
                .blocks
                .unwrap_or(crate::schema::Blocks { nx: 36, ny: 18 });
            push("DEF_nx_blocks", blocks.nx.to_string());
            push("DEF_ny_blocks", blocks.ny.to_string());
        }
    }

    push(
        "DEF_simulation_time%greenwich",
        nml_bool(cfg.time.greenwich.unwrap_or(true)),
    );
    push("DEF_simulation_time%start_year", s.year.to_string());
    push("DEF_simulation_time%start_month", s.month.to_string());
    push("DEF_simulation_time%start_day", s.day.to_string());
    push(
        "DEF_simulation_time%start_sec",
        cfg.time.run.start_sec.unwrap_or(0).to_string(),
    );
    push("DEF_simulation_time%end_year", e.year.to_string());
    push("DEF_simulation_time%end_month", e.month.to_string());
    push("DEF_simulation_time%end_day", e.day.to_string());
    push(
        "DEF_simulation_time%end_sec",
        cfg.time.run.end_sec.unwrap_or(86400).to_string(),
    );
    let (sp_year, sp_repeat) = if allow_inline_spinup {
        match cfg.time.spinup.as_ref() {
            Some(sp) if sp.mode == SpinupMode::Inline => (
                s.year + sp.years.unwrap_or(0) as i32,
                sp.repeat.unwrap_or(0),
            ),
            _ => (0, 0),
        }
    } else {
        (0, 0)
    };
    push("DEF_simulation_time%spinup_year", sp_year.to_string());
    push("DEF_simulation_time%spinup_repeat", sp_repeat.to_string());
    push(
        "DEF_simulation_time%timestep",
        nml_real(cfg.time.timestep_s.unwrap_or(1800.0)),
    );

    if let Some(raw) = &cfg.paths.rawdata {
        push("DEF_dir_rawdata", nml_str(&ensure_trailing_slash(raw)));
    }
    if let Some(rt) = &cfg.paths.runtime {
        push("DEF_dir_runtime", nml_str(&ensure_trailing_slash(rt)));
    }
    push("DEF_dir_output", nml_str(&out_dir));
    if has_forcing(cfg) {
        push("DEF_forcing_namelist", nml_str(&forcing_nml));
    }

    // Subgrid scheme.
    match cfg.case.subgrid {
        crate::schema::SubgridKind::Lct => {
            push("DEF_USE_LCT", nml_bool(true));
            push("DEF_USE_PFT", nml_bool(false));
            push("DEF_USE_PC", nml_bool(false));
        }
        crate::schema::SubgridKind::Pft => {
            push("DEF_USE_LCT", nml_bool(false));
            push("DEF_USE_PFT", nml_bool(true));
            push("DEF_USE_PC", nml_bool(false));
        }
        crate::schema::SubgridKind::Pc => {
            push("DEF_USE_LCT", nml_bool(false));
            push("DEF_USE_PFT", nml_bool(false));
            push("DEF_USE_PC", nml_bool(true));
        }
    }
    push(
        "DEF_SUBGRID_SCHEME",
        nml_str(cfg.case.subgrid.fortran_label()),
    );

    // Physics switches.
    let phys = &cfg.case.physics;
    let has_override = |key: &str| {
        cfg.case
            .namelist_overrides
            .keys()
            .any(|k| k.eq_ignore_ascii_case(key))
    };
    if !phys.lateral_flow {
        let runoff_scheme = phys.runoff_scheme.unwrap_or(0);
        if !has_override("DEF_Runoff_SCHEME") {
            push("DEF_Runoff_SCHEME", runoff_scheme.to_string());
        }
        if runoff_scheme == 0 && !has_override("DEF_TOPMOD_method") {
            push(
                "DEF_TOPMOD_method",
                phys.topmodel_method.unwrap_or(0).to_string(),
            );
        }
    }
    if let Some(bgc) = &phys.bgc {
        push("DEF_USE_BGC", nml_bool(bgc.enabled));
        if let Some(v) = bgc.nitrif {
            push("DEF_USE_NITRIF", nml_bool(v));
        }
        if let Some(v) = bgc.fert {
            push("DEF_USE_FERT", nml_bool(v));
        }
        if let Some(v) = bgc.cn_soy_fix_n {
            push("DEF_USE_CNSOYFIXN", nml_bool(v));
        }
        if let Some(p) = &bgc.cn_init {
            push("DEF_USE_CN_INIT", nml_bool(true));
            push("DEF_file_cn_init", nml_str(p));
        }
    }
    if let Some(soil_init) = &phys.soil_init {
        push("DEF_USE_SoilInit", nml_bool(true));
        push("DEF_file_SoilInit", nml_str(soil_init));
    }
    if let Some(riv) = &phys.riverlake {
        push("DEF_USE_GridRiverLakeFlow", nml_bool(riv.enabled));
        if let Some(r) = riv.regional {
            push("DEF_UnitCatchment_regional", nml_bool(r));
        }
        if let Some(f) = &riv.file {
            push("DEF_UnitCatchment_file", nml_str(f));
        }
    }
    if phys.urban {
        push("DEF_URBAN_RUN", nml_bool(true));
    }
    if phys.crop {
        push("DEF_USE_CROP", nml_bool(true));
    }
    if phys.lateral_flow {
        push("DEF_USE_CatchLateralFlow", nml_bool(true));
    }

    // Land cover & LAI.
    if let Some(y) = cfg.case.land_cover_year {
        push("DEF_LC_YEAR", y.to_string());
    }
    if let Some(lai) = &cfg.case.lai {
        if let Some(v) = lai.monthly {
            push("DEF_LAI_MONTHLY", nml_bool(v));
        }
        if let Some(v) = lai.change_yearly {
            push("DEF_LAI_CHANGE_YEARLY", nml_bool(v));
        }
        if let Some(v) = lai.start_year {
            push("DEF_LAI_START_YEAR", v.to_string());
        }
        if let Some(v) = lai.end_year {
            push("DEF_LAI_END_YEAR", v.to_string());
        }
    }

    // Output controls.
    let out = &cfg.case.output;
    if let Some(v) = &out.restart_freq {
        push("DEF_WRST_FREQ", nml_str(&v.to_ascii_uppercase()));
    }
    if let Some(v) = &out.hist_freq {
        push("DEF_HIST_FREQ", nml_str(&v.to_ascii_uppercase()));
    }
    if let Some(v) = &out.hist_groupby {
        push("DEF_HIST_groupby", nml_str(&v.to_ascii_uppercase()));
    }
    if let Some(v) = &out.hist_mode {
        push("DEF_HIST_mode", nml_str(&v.to_ascii_lowercase()));
    }
    if let Some(v) = out.compress_level {
        push("DEF_REST_CompressLevel", v.to_string());
        push("DEF_HIST_CompressLevel", v.to_string());
    }
    if let Some(v) = out.hist_write_back {
        push("DEF_HIST_WriteBack", nml_bool(v));
    }
    if let Some(v) = out.hist_vars_out_default {
        push("DEF_hist_vars_out_default", nml_bool(v));
    }

    // Tuning & explicit namelist escape hatch.
    for (k, v) in &cfg.modules.tuning {
        push(k, json_to_nml(v)?);
    }
    for (k, v) in &cfg.case.namelist_overrides {
        push(k, json_to_nml(v)?);
    }

    let mut buf = String::from("&nl_colm\n\n");
    for (k, v) in entries {
        buf.push_str(&format!("   {k} = {v}\n"));
    }
    buf.push_str("\n/\n");
    Ok(buf)
}

fn has_forcing(cfg: &ColmConfig) -> bool {
    cfg.forcing.is_some()
        || (cfg.case.kind == CaseKind::SinglePoint
            && cfg
                .case
                .single_point
                .as_ref()
                .and_then(|s| s.met_file.as_deref())
                .is_some_and(|s| !s.trim().is_empty()))
}

/// Zero out all ERW rock application fields for a shared no-perturbation spin-up prefix.
fn zero_cdr_application(cdr: &JsonValue) -> JsonValue {
    let mut out = cdr.clone();
    if let Some(app) = out
        .get_mut("erw")
        .and_then(JsonValue::as_object_mut)
        .and_then(|erw| erw.get_mut("application"))
        .and_then(JsonValue::as_object_mut)
    {
        app.insert("rate_t_ha".to_owned(), JsonValue::from(0.0));
        app.remove("application_map_file");
        app.remove("schedule");
        app.remove("years");
        if app
            .get("mode")
            .and_then(JsonValue::as_str)
            .is_some_and(|m| m.eq_ignore_ascii_case("schedule"))
        {
            app.insert("mode".to_owned(), JsonValue::String("annual".to_owned()));
        }
    }
    out
}

/// Render `forcing.nml` from a preset template, custom forcing block, external file path,
/// or single-point `case.single_point.met_file`.
pub fn render_forcing_nml(cfg: &ColmConfig) -> Result<Option<String>> {
    let Some(f) = &cfg.forcing else {
        if cfg.case.kind == CaseKind::SinglePoint {
            if let Some(met) = cfg
                .case
                .single_point
                .as_ref()
                .and_then(|s| s.met_file.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Ok(Some(render_single_point_forcing_nml(cfg, met)?));
            }
        }
        return Ok(None);
    };
    let mut text = if let Some(preset) = f.preset.as_deref().filter(|s| !s.trim().is_empty()) {
        let canonical = FORCING_TEMPLATES
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(preset.trim()))
            .map(|(name, _)| *name)
            .ok_or_else(|| anyhow::anyhow!("unknown forcing preset {preset:?}"))?;
        let dir = f
            .dir
            .as_deref()
            .context("forcing.dir required with forcing.preset")?;
        render_forcing_namelist(canonical, dir)?
    } else if let Some(custom) = &f.custom {
        render_custom_forcing_nml(custom)
    } else if let Some(file) = f.file.as_deref().filter(|s| !s.trim().is_empty()) {
        std::fs::read_to_string(file).with_context(|| format!("cannot read forcing.file {file}"))?
    } else {
        return Ok(None);
    };

    if let Some(regional) = f.regional {
        text = replace_nml_key(&text, "DEF_forcing%regional", &nml_bool(regional));
    }
    for (k, v) in &f.overrides {
        let rendered = json_to_nml(v)?;
        text = replace_nml_key(&text, k, &rendered);
    }
    Ok(Some(text))
}

fn render_single_point_forcing_nml(cfg: &ColmConfig, met_file: &str) -> Result<String> {
    let p = Path::new(met_file);
    let file_name = p
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .with_context(|| format!("invalid case.single_point.met_file {met_file:?}"))?;
    let dir_raw = p
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .map(|d| d.to_string_lossy().into_owned())
        .unwrap_or_else(|| ".".to_owned());
    let start_s = match cfg.time.spinup.as_ref() {
        Some(sp) if sp.mode == SpinupMode::SharedPrefix => {
            sp.start.as_deref().unwrap_or(&cfg.time.run.start)
        }
        _ => &cfg.time.run.start,
    };
    let s = SimpleDate::parse(start_s)?;
    let e = SimpleDate::parse(&cfg.time.run.end)?;
    Ok(format!(
        "&nl_colm_forcing\n\
         \n\
         \x20  DEF_dir_forcing              = {dir}\n\
         \x20  DEF_forcing%dataset          = 'POINT'\n\
         \x20  DEF_forcing%solarin_all_band = .true.\n\
         \x20  DEF_forcing%HEIGHT_V         = 10.\n\
         \x20  DEF_forcing%HEIGHT_T         = 10.\n\
         \x20  DEF_forcing%HEIGHT_Q         = 10.\n\
         \x20  DEF_forcing%NVAR             = 8\n\
         \x20  DEF_forcing%startyr          = {sy}\n\
         \x20  DEF_forcing%startmo          = {sm}\n\
         \x20  DEF_forcing%endyr            = {ey}\n\
         \x20  DEF_forcing%endmo            = {em}\n\
         \x20  DEF_forcing%fprefix(1)       = {file}\n\
         \x20  DEF_forcing%vname            = 'Tair' 'Qair' 'Psurf' 'Precip' 'NULL' 'Wind' 'SWdown' 'LWdown'\n\
         \x20  DEF_forcing%tintalgo         = 'linear' 'linear' 'linear' 'nearest' 'NULL' 'linear' 'coszen' 'linear'\n\
         /\n",
        dir = nml_str(&ensure_trailing_slash(&dir_raw)),
        sy = s.year,
        sm = s.month,
        ey = e.year,
        em = e.month,
        file = nml_str(file_name),
    ))
}

fn render_custom_forcing_nml(c: &crate::schema::CustomForcingConfig) -> String {
    let nvar = c.nvar.unwrap_or(c.vname.len());
    let offsets = if c.offset.is_empty() {
        vec![0; nvar]
    } else {
        c.offset.clone()
    };
    let mut lines = vec![
        "&nl_colm_forcing".to_owned(),
        String::new(),
        format!(
            "   DEF_dir_forcing  = {}",
            nml_str(&ensure_trailing_slash(&c.dir))
        ),
        format!("   DEF_forcing%dataset = {}", nml_str(&c.dataset)),
        format!(
            "   DEF_forcing%solarin_all_band = {}",
            nml_bool(c.solarin_all_band.unwrap_or(true))
        ),
        format!(
            "   DEF_forcing%HEIGHT_V = {}",
            nml_real(c.height_v.unwrap_or(50.0))
        ),
        format!(
            "   DEF_forcing%HEIGHT_T = {}",
            nml_real(c.height_t.unwrap_or(40.0))
        ),
        format!(
            "   DEF_forcing%HEIGHT_Q = {}",
            nml_real(c.height_q.unwrap_or(40.0))
        ),
        format!(
            "   DEF_forcing%regional = {}",
            nml_bool(c.regional.unwrap_or(false))
        ),
    ];
    if let Some([s, n, w, e]) = c.regbnd {
        lines.push(format!(
            "   DEF_forcing%regbnd = {} {} {} {}",
            nml_real(s),
            nml_real(n),
            nml_real(w),
            nml_real(e)
        ));
    }
    lines.push(format!("   DEF_forcing%NVAR = {nvar}"));
    lines.push(format!("   DEF_forcing%startyr = {}", c.startyr));
    lines.push(format!("   DEF_forcing%startmo = {}", c.startmo));
    lines.push(format!("   DEF_forcing%endyr = {}", c.endyr));
    lines.push(format!("   DEF_forcing%endmo = {}", c.endmo));
    lines.push(format!(
        "   DEF_forcing%dtime = {}",
        c.dtime
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(" ")
    ));
    lines.push(format!(
        "   DEF_forcing%offset = {}",
        offsets
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(" ")
    ));
    lines.push("   DEF_forcing%nlands = 1".to_owned());
    lines.push(format!(
        "   DEF_forcing%leapyear = {}",
        nml_bool(c.leapyear.unwrap_or(true))
    ));
    lines.push(format!(
        "   DEF_forcing%latname = {}",
        nml_str(c.latname.as_deref().unwrap_or("lat"))
    ));
    lines.push(format!(
        "   DEF_forcing%lonname = {}",
        nml_str(c.lonname.as_deref().unwrap_or("lon"))
    ));
    lines.push(format!(
        "   DEF_forcing%groupby = {}",
        nml_str(c.groupby.as_deref().unwrap_or("month"))
    ));
    for (i, pref) in c.fprefix.iter().enumerate() {
        lines.push(format!(
            "   DEF_forcing%fprefix({}) = {}",
            i + 1,
            nml_str(pref)
        ));
    }
    let quote_list = |xs: &[String]| xs.iter().map(|s| nml_str(s)).collect::<Vec<_>>().join(" ");
    lines.push(format!("   DEF_forcing%vname = {}", quote_list(&c.vname)));
    lines.push(format!(
        "   DEF_forcing%timelog = {}",
        quote_list(&c.timelog)
    ));
    lines.push(format!(
        "   DEF_forcing%tintalgo = {}",
        quote_list(&c.tintalgo)
    ));
    lines.push(String::new());
    lines.push("/".to_owned());
    lines.push(String::new());
    lines.join("\n")
}

fn script_ext(target: crate::schema::ExecutionTarget) -> &'static str {
    match target {
        crate::schema::ExecutionTarget::Pbs => "pbs",
        crate::schema::ExecutionTarget::Lsf => "lsf",
        _ => "sbatch",
    }
}

fn replace_nml_key(text: &str, key: &str, value: &str) -> String {
    let mut found = false;
    let mut out = String::with_capacity(text.len() + 64);
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if !trimmed.starts_with('!') {
            if let Some((lhs, _)) = trimmed.split_once('=') {
                if lhs.trim().eq_ignore_ascii_case(key) {
                    let indent = &line[..line.len() - trimmed.len()];
                    out.push_str(&format!("{indent}{key} = {value}\n"));
                    found = true;
                    continue;
                }
            }
        }
        if trimmed == "/" && !found {
            out.push_str(&format!("   {key} = {value}\n"));
            found = true;
        }
        out.push_str(line);
    }
    out
}

/// Convert `modules.cdr` JSON/YAML tree into canonical `cdr.toml`.
/// Top-level scalar/array keys (e.g. `enabled`, `pathways`) are placed under `[cdr]`
/// unless an explicit `cdr` sub-table is already present.
pub fn render_cdr_toml(value: &JsonValue) -> Result<String> {
    let obj = value
        .as_object()
        .context("modules.cdr must be a YAML mapping")?;
    let mut root = toml::map::Map::new();
    let mut cdr_header = match obj.get("cdr") {
        Some(existing) => match json_to_toml(existing)? {
            toml::Value::Table(t) => t,
            _ => bail!("modules.cdr.cdr must be a mapping"),
        },
        None => toml::map::Map::new(),
    };
    for (k, v) in obj {
        if k == "cdr" {
            continue;
        }
        if v.is_object() {
            root.insert(k.clone(), json_to_toml(v)?);
        } else {
            cdr_header.insert(k.clone(), json_to_toml(v)?);
        }
    }
    if !cdr_header.is_empty() {
        root.insert("cdr".to_owned(), toml::Value::Table(cdr_header));
    }
    let text = toml::to_string_pretty(&toml::Value::Table(root))
        .context("cannot serialize modules.cdr to TOML")?;
    let _check: toml::Value = toml::from_str(&text)?;
    Ok(text)
}

pub fn render_hybrid_toml(value: &JsonValue) -> Result<String> {
    let tv = json_to_toml(value)?;
    toml::to_string_pretty(&tv).context("cannot serialize modules.hybrid to TOML")
}

fn json_to_toml(value: &JsonValue) -> Result<toml::Value> {
    Ok(match value {
        JsonValue::Null => bail!("TOML does not support null values"),
        JsonValue::Bool(b) => toml::Value::Boolean(*b),
        JsonValue::Number(n) => {
            if let Some(i) = n.as_i64() {
                toml::Value::Integer(i)
            } else if let Some(f) = n.as_f64() {
                toml::Value::Float(f)
            } else {
                bail!("unsupported number {n}")
            }
        }
        JsonValue::String(s) => toml::Value::String(s.clone()),
        JsonValue::Array(items) => {
            toml::Value::Array(items.iter().map(json_to_toml).collect::<Result<Vec<_>>>()?)
        }
        JsonValue::Object(map) => {
            let mut t = toml::map::Map::new();
            for (k, v) in map {
                t.insert(k.clone(), json_to_toml(v)?);
            }
            toml::Value::Table(t)
        }
    })
}

fn json_to_nml(value: &JsonValue) -> Result<String> {
    Ok(match value {
        JsonValue::Bool(b) => nml_bool(*b),
        JsonValue::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(f) = n.as_f64() {
                nml_real(f)
            } else {
                bail!("unsupported namelist number {n}")
            }
        }
        JsonValue::String(s) => nml_str(s),
        JsonValue::Array(items) => items
            .iter()
            .map(json_to_nml)
            .collect::<Result<Vec<_>>>()?
            .join(" "),
        JsonValue::Null | JsonValue::Object(_) => {
            bail!("namelist value must be scalar or array, got {value}")
        }
    })
}

fn nml_bool(v: bool) -> String {
    if v {
        ".true.".to_owned()
    } else {
        ".false.".to_owned()
    }
}

fn nml_str(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

fn nml_real(x: f64) -> String {
    let s = format!("{x}");
    if s.contains('.') || s.contains('e') || s.contains('E') {
        s
    } else {
        format!("{s}.")
    }
}

fn ensure_trailing_slash(s: &str) -> String {
    if s.ends_with('/') || s.ends_with('\\') {
        s.to_owned()
    } else {
        format!("{s}/")
    }
}

fn scheduler_header(cfg: &ColmConfig, job_name: &str, root: &str, single_node: bool) -> String {
    let res = cfg.execution.resources.as_ref();
    let mut lines = vec!["#!/bin/bash".to_owned()];
    match cfg.execution.target {
        crate::schema::ExecutionTarget::Slurm => {
            lines.push(format!("#SBATCH --job-name={job_name}"));
            if let Some(p) = res.and_then(|r| r.partition.as_deref()) {
                lines.push(format!("#SBATCH --partition={p}"));
            }
            if let Some(a) = res.and_then(|r| r.account.as_deref()) {
                lines.push(format!("#SBATCH --account={a}"));
            }
            lines.push(format!("#SBATCH --chdir={root}"));
            let nodes = if single_node {
                1
            } else {
                res.and_then(|r| r.nodes).unwrap_or(1)
            };
            lines.push(format!("#SBATCH --nodes={nodes}"));
            lines.push(format!(
                "#SBATCH --ntasks-per-node={}",
                if single_node {
                    1
                } else {
                    res.and_then(|r| r.ntasks_per_node).unwrap_or(1)
                }
            ));
            if let Some(c) = res.and_then(|r| r.cpus_per_task) {
                lines.push(format!("#SBATCH --cpus-per-task={c}"));
            }
            if let Some(m) = res.and_then(|r| r.mem.as_deref()) {
                lines.push(format!("#SBATCH --mem={m}"));
            }
            if let Some(t) = res.and_then(|r| r.time.as_deref()) {
                lines.push(format!("#SBATCH --time={t}"));
            }
            if let Some(ex) = res.and_then(|r| r.exclude.as_deref()) {
                lines.push(format!("#SBATCH --exclude={ex}"));
            }
            lines.push(format!("#SBATCH --output={root}/logs/{job_name}_%j.out"));
            lines.push(format!("#SBATCH --error={root}/logs/{job_name}_%j.err"));
            if let Some(r) = res {
                for d in &r.directives {
                    lines.push(format!("#SBATCH {d}"));
                }
            }
        }
        crate::schema::ExecutionTarget::Pbs => {
            lines.push(format!("#PBS -N {job_name}"));
            if let Some(p) = res.and_then(|r| r.partition.as_deref()) {
                lines.push(format!("#PBS -q {p}"));
            }
            let nodes = if single_node {
                1
            } else {
                res.and_then(|r| r.nodes).unwrap_or(1)
            };
            let cpus = res.and_then(|r| r.cpus_per_task).unwrap_or(1);
            lines.push(format!("#PBS -l select={nodes}:ncpus={cpus}"));
            if let Some(t) = res.and_then(|r| r.time.as_deref()) {
                lines.push(format!("#PBS -l walltime={t}"));
            }
        }
        crate::schema::ExecutionTarget::Lsf => {
            lines.push(format!("#BSUB -J {job_name}"));
            if let Some(p) = res.and_then(|r| r.partition.as_deref()) {
                lines.push(format!("#BSUB -q {p}"));
            }
            let cpus = res.and_then(|r| r.cpus_per_task).unwrap_or(1);
            lines.push(format!("#BSUB -n {cpus}"));
        }
        _ => {}
    }
    lines.push(String::new());
    lines.push("set -euo pipefail".to_owned());
    let mut envs: BTreeMap<String, String> = BTreeMap::new();
    envs.insert("HDF5_USE_FILE_LOCKING".to_owned(), "FALSE".to_owned());
    if let Some(r) = res {
        for (k, v) in &r.env {
            envs.insert(k.clone(), v.clone());
        }
        if let Some(es) = &r.env_script {
            lines.push(es.trim_end().to_owned());
        }
    }
    for (k, v) in envs {
        lines.push(format!("export {k}=\"{v}\""));
    }
    let fallback_cpus = res.and_then(|r| r.cpus_per_task).unwrap_or(64);
    match cfg.execution.target {
        crate::schema::ExecutionTarget::Pbs => {
            lines.push(format!(
                "export RAYON_NUM_THREADS=\"${{NCPUS:-${{PBS_NP:-{fallback_cpus}}}}}\""
            ));
        }
        crate::schema::ExecutionTarget::Lsf => {
            lines.push(format!(
                "export RAYON_NUM_THREADS=\"${{LSB_DJOB_NUMPROC:-{fallback_cpus}}}\""
            ));
        }
        _ => {
            lines.push(format!(
                "export RAYON_NUM_THREADS=\"${{SLURM_CPUS_PER_TASK:-{fallback_cpus}}}\""
            ));
        }
    }
    lines.join("\n")
}

fn bin_dir(cfg: &ColmConfig, root: &str) -> String {
    cfg.execution
        .bin_dir
        .clone()
        .unwrap_or_else(|| format!("{root}/bin"))
}

fn render_prep_script(cfg: &ColmConfig, root: &str, prep_cases: &[PathBuf]) -> String {
    let hdr = scheduler_header(cfg, &format!("{}_prep", cfg.name), root, true);
    let bin = bin_dir(cfg, root);
    let lc = cfg.case.land_cover.as_str();
    let sg = cfg.case.subgrid.as_str();
    let river_flag = if cfg
        .case
        .physics
        .riverlake
        .as_ref()
        .is_some_and(|r| r.enabled)
    {
        " --grid-river"
    } else {
        ""
    };
    let lateral_flag = if cfg.case.physics.lateral_flow && cfg.case.kind.is_spatial() {
        " --catch-lateral"
    } else {
        ""
    };
    let crop_flag = if cfg.case.physics.crop { " --crop" } else { "" };
    let grid_kind_flag = match cfg.case.kind {
        CaseKind::LatLon => " --grid-kind latlon",
        CaseKind::Unstructured => " --grid-kind unstructured",
        CaseKind::Catchment => " --grid-kind catchment",
        CaseKind::SinglePoint => "",
    };
    let case_list = prep_cases
        .iter()
        .map(|p| format!("\"{}\"", p.display()))
        .collect::<Vec<_>>()
        .join(" ");
    format!(
        r#"{hdr}

BIN="{bin}"
for CASE_DIR in {case_list}; do
  CDR_ARGS=()
  if [ -f "$CASE_DIR/cdr.toml" ]; then
    CDR_ARGS=(--cdr "$CASE_DIR/cdr.toml")
  fi
  echo "[$(date)] Running mksrfdata-rs for $CASE_DIR..."
  "$BIN/mksrfdata-rs" "$CASE_DIR/case.nml" --land-cover {lc} --subgrid {sg}{grid_kind_flag}{crop_flag}
  echo "[$(date)] Running mkinidata-rs for $CASE_DIR..."
  "$BIN/mkinidata-rs" "$CASE_DIR/case.nml" --land-cover {lc} --subgrid {sg}{river_flag}{lateral_flag}{crop_flag}
  echo "[$(date)] Running preflight for $CASE_DIR..."
  "$BIN/colm-rs" "$CASE_DIR" --land-cover {lc} --case-outputs "${{CDR_ARGS[@]}}" --preflight
done
"#
    )
}

fn render_segment_script(cfg: &ColmConfig, root: &str) -> String {
    let hdr = scheduler_header(cfg, &format!("{}_seg", cfg.name), root, false);
    let bin = bin_dir(cfg, root);
    let lc = cfg.case.land_cover.as_str();
    let case_name = &cfg.name;
    let res = cfg.execution.resources.as_ref();
    let total_ranks =
        res.and_then(|r| r.nodes).unwrap_or(1) * res.and_then(|r| r.ntasks_per_node).unwrap_or(1);
    let launcher = match cfg.execution.target {
        crate::schema::ExecutionTarget::Slurm => {
            format!("srun \"$BIN/colm-rs\" \"$CASE_DIR\" --land-cover {lc} --case-outputs \"${{CDR_ARGS[@]}}\"")
        }
        crate::schema::ExecutionTarget::Pbs | crate::schema::ExecutionTarget::Lsf
            if total_ranks > 1 =>
        {
            format!("mpirun \"$BIN/colm-rs\" \"$CASE_DIR\" --land-cover {lc} --case-outputs \"${{CDR_ARGS[@]}}\"")
        }
        _ => {
            format!("\"$BIN/colm-rs\" \"$CASE_DIR\" --land-cover {lc} --case-outputs \"${{CDR_ARGS[@]}}\"")
        }
    };
    format!(
        r#"{hdr}

CASE_DIR="${{1:-${{CASE_DIR:-}}}}"
YEAR="${{2:-${{YEAR:-}}}}"
if [ -z "$CASE_DIR" ]; then
  echo "Usage: $0 <CASE_DIR> [YEAR|all]" >&2
  exit 2
fi
BIN="{bin}"
OUT="$CASE_DIR/out/{case_name}"
CDR_ARGS=()
if [ -f "$CASE_DIR/cdr.toml" ]; then
  CDR_ARGS=(--cdr "$CASE_DIR/cdr.toml")
fi

mkdir -p "$OUT/history" "$OUT/.colm-spmd"
rm -f "$OUT/.colm-spmd"/endpoint-*

if [ -n "$YEAR" ] && [ "$YEAR" != "all" ]; then
  NEXT_YEAR=$((YEAR + 1))
  test -f "$CASE_DIR/case_${{YEAR}}.nml"
  test -d "$OUT/restart/${{YEAR}}-001-00000"
  mkdir -p "$OUT/restart/${{NEXT_YEAR}}-001-00000"
  cp -f "$CASE_DIR/case_${{YEAR}}.nml" "$CASE_DIR/case.nml"
  echo "[$(date)] Starting $CASE_DIR year=$YEAR on nodes=${{SLURM_JOB_NODELIST:-${{PBS_NODEFILE:-local}}}}"
  {launcher}
  if [ -f "$CASE_DIR/case_${{NEXT_YEAR}}.nml" ]; then
    test -d "$OUT/restart/${{NEXT_YEAR}}-001-00000"
  fi
  echo "[$(date)] Finished $CASE_DIR year=$YEAR"
else
  test -f "$CASE_DIR/case.nml"
  echo "[$(date)] Starting $CASE_DIR (full run) on nodes=${{SLURM_JOB_NODELIST:-${{PBS_NODEFILE:-local}}}}"
  {launcher}
  echo "[$(date)] Finished $CASE_DIR"
fi
"#
    )
}

fn render_branch_script(
    cfg: &ColmConfig,
    root: &str,
    spinup_case: &Path,
    targets: &[PathBuf],
    branch_year: i32,
) -> String {
    let hdr = scheduler_header(cfg, &format!("{}_branch", cfg.name), root, true);
    let bin = bin_dir(cfg, root);
    let lc = cfg.case.land_cover.as_str();
    let case_name = &cfg.name;
    let target_list = targets
        .iter()
        .map(|p| format!("\"{}\"", p.display()))
        .collect::<Vec<_>>()
        .join(" ");
    format!(
        r#"{hdr}

BIN="{bin}"
SPINUP_OUT="{}/out/{case_name}"
SRC_RST="$SPINUP_OUT/restart/{branch_year:04}-001-00000"
test -d "$SRC_RST"

for TARGET_CASE in {target_list}; do
  TARGET_OUT="$TARGET_CASE/out/{case_name}"
  TARGET_RST="$TARGET_OUT/restart/{branch_year:04}-001-00000"
  BACKUP_RST="${{TARGET_RST}}.cold_backup"
  mkdir -p "$TARGET_OUT/restart" "$TARGET_OUT/history" "$TARGET_OUT/.colm-spmd"
  ln -sfn "$SPINUP_OUT/landdata" "$TARGET_OUT/landdata"
  if [ -d "$SPINUP_OUT/riverlake" ] && [ ! -e "$TARGET_OUT/riverlake" ]; then
    cp -a "$SPINUP_OUT/riverlake" "$TARGET_OUT/riverlake"
  fi
  if [ -d "$SPINUP_OUT/restart/const" ] && [ ! -e "$TARGET_OUT/restart/const" ]; then
    cp -a "$SPINUP_OUT/restart/const" "$TARGET_OUT/restart/const"
  fi
  if [ -d "$TARGET_RST" ]; then
    if [ ! -d "$BACKUP_RST" ]; then mv "$TARGET_RST" "$BACKUP_RST"; else rm -rf "$TARGET_RST"; fi
  fi
  cp -a "$SRC_RST" "$TARGET_RST"
  rm -rf "$TARGET_OUT/history/"*
  rm -f "$TARGET_OUT/.colm-spmd/"endpoint-*
  if [ -f "$TARGET_CASE/case_{branch_year:04}.nml" ]; then
    cp -f "$TARGET_CASE/case_{branch_year:04}.nml" "$TARGET_CASE/case.nml"
  fi
  CDR_ARGS=()
  if [ -f "$TARGET_CASE/cdr.toml" ]; then
    CDR_ARGS=(--cdr "$TARGET_CASE/cdr.toml")
  fi
  "$BIN/colm-rs" "$TARGET_CASE" --land-cover {lc} --case-outputs "${{CDR_ARGS[@]}}" --preflight
done
echo "[$(date)] Branch completed cleanly"
"#,
        spinup_case.display()
    )
}

fn render_submit_script(
    cfg: &ColmConfig,
    root: &str,
    spinup_case: &Path,
    has_shared_spinup: bool,
    spinup_years: &[i32],
    experiments: &[(String, PathBuf)],
    run_years: &[i32],
) -> String {
    let target = cfg.execution.target;
    let ext = script_ext(target);
    let submit_simple = |script: &str, dep: Option<&str>, name: Option<&str>| -> String {
        match target {
            crate::schema::ExecutionTarget::Pbs => {
                let d = dep
                    .map(|p| format!(" -W depend=afterok:{p}"))
                    .unwrap_or_default();
                let n = name.map(|nm| format!(" -N {nm}")).unwrap_or_default();
                format!("qsub{d}{n} {script}")
            }
            crate::schema::ExecutionTarget::Lsf => {
                let d = dep
                    .map(|p| format!(" -w \"done({p})\""))
                    .unwrap_or_default();
                let n = name.map(|nm| format!(" -J {nm}")).unwrap_or_default();
                format!("bsub{d}{n} < {script} | sed -n 's/.*<\\([0-9][0-9]*\\)>.*/\\1/p'")
            }
            _ => {
                let d = dep
                    .map(|p| format!(" --dependency=afterok:{p}"))
                    .unwrap_or_default();
                let n = name
                    .map(|nm| {
                        format!(
                            " --job-name=\"{nm}\" --output=\"$ROOT/logs/{nm}_%j.out\" --error=\"$ROOT/logs/{nm}_%j.err\""
                        )
                    })
                    .unwrap_or_default();
                format!("sbatch --parsable{d}{n} {script}")
            }
        }
    };
    let submit_seg = |dep: &str, name: &str, case_dir: &Path, year_arg: &str| -> String {
        let dir_s = case_dir.display();
        match target {
            crate::schema::ExecutionTarget::Pbs => format!(
                "qsub -W depend=afterok:{dep} -N \"{name}\" -v CASE_DIR=\"{dir_s}\",YEAR=\"{year_arg}\" \"$ROOT/scripts/run_segment.{ext}\""
            ),
            crate::schema::ExecutionTarget::Lsf => format!(
                "bsub -w \"done({dep})\" -J \"{name}\" -o \"$ROOT/logs/{name}_%J.out\" -e \"$ROOT/logs/{name}_%J.err\" bash \"$ROOT/scripts/run_segment.{ext}\" \"{dir_s}\" \"{year_arg}\" | sed -n 's/.*<\\([0-9][0-9]*\\)>.*/\\1/p'"
            ),
            _ => format!(
                "sbatch --parsable --dependency=afterok:{dep} --job-name=\"{name}\" --output=\"$ROOT/logs/{name}_%j.out\" --error=\"$ROOT/logs/{name}_%j.err\" \"$ROOT/scripts/run_segment.{ext}\" \"{dir_s}\" \"{year_arg}\""
            ),
        }
    };

    let mut lines = vec![
        "#!/bin/bash".to_owned(),
        "set -euo pipefail".to_owned(),
        format!("ROOT=\"{root}\""),
        format!(
            "PREP_ID=$({})",
            submit_simple(&format!("\"$ROOT/scripts/prep.{ext}\""), None, None)
        ),
        "echo \"PREP=$PREP_ID\"".to_owned(),
        "BRANCH_DEP=\"$PREP_ID\"".to_owned(),
    ];
    let yearly = cfg.time.segment == SegmentMode::Yearly;
    if has_shared_spinup {
        lines.push("PREV=\"$PREP_ID\"".to_owned());
        if yearly {
            for y in spinup_years {
                let name = format!("spinup_y{y}");
                let y_str = y.to_string();
                lines.push(format!(
                    "JID=$({})",
                    submit_seg("$PREV", &name, spinup_case, &y_str)
                ));
                lines.push(format!("echo \"SPINUP_{y}=$JID\""));
                lines.push("PREV=\"$JID\"".to_owned());
            }
        } else {
            lines.push(format!(
                "JID=$({})",
                submit_seg("$PREV", "spinup_all", spinup_case, "all")
            ));
            lines.push("echo \"SPINUP_ALL=$JID\"".to_owned());
            lines.push("PREV=\"$JID\"".to_owned());
        }
        lines.push(format!(
            "BR_ID=$({})",
            submit_simple(
                &format!("\"$ROOT/scripts/branch_from_spinup.{ext}\""),
                Some("$PREV"),
                None
            )
        ));
        lines.push("echo \"BRANCH=$BR_ID\"".to_owned());
        lines.push("BRANCH_DEP=\"$BR_ID\"".to_owned());
    }
    for (id, dir) in experiments {
        lines.push("PREV=\"$BRANCH_DEP\"".to_owned());
        if yearly {
            for y in run_years {
                let name = format!("{id}_y{y}");
                let y_str = y.to_string();
                lines.push(format!(
                    "JID=$({})",
                    submit_seg("$PREV", &name, dir, &y_str)
                ));
                lines.push(format!("echo \"{id}_{y}=$JID\""));
                lines.push("PREV=\"$JID\"".to_owned());
            }
        } else {
            let name = format!("{id}_all");
            lines.push(format!("JID=$({})", submit_seg("$PREV", &name, dir, "all")));
            lines.push(format!("echo \"{id}_ALL=$JID\""));
            lines.push("PREV=\"$JID\"".to_owned());
        }
    }
    lines.push(String::new());
    lines.join("\n")
}
