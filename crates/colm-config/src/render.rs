//! Deterministic rendering from `colm/v1` YAML to standard CoLM files (`case.nml`, `forcing.nml`,
//! `cdr.toml`, `hybrid.toml`, `study.json`, and SLURM/PBS/LSF orchestration scripts).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{bail, ensure, Context, Result};
use colm_case::forcing_templates::{render_forcing_namelist, FORCING_TEMPLATES};
use serde::Serialize;
use serde_json::Value as JsonValue;

use crate::merge::LoadedConfig;
use crate::schema::{
    CaseKind, ColmConfig, EvaluationConfig, ExecutionConfig, SegmentMode, SpinupMode, TimeRange,
};
use crate::validate::SimpleDate;

#[derive(Debug, Clone, Serialize)]
pub struct RenderedCase {
    pub role: String,
    pub is_spinup_prefix: bool,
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

/// Local write targets in rendering order, including any shared spin-up prefix.
pub fn case_directories(
    loaded: &LoadedConfig,
    out_override: Option<&Path>,
) -> Result<Vec<PathBuf>> {
    Ok(project_paths(loaded, out_override)?.1)
}

fn project_paths(
    loaded: &LoadedConfig,
    out_override: Option<&Path>,
) -> Result<(PathBuf, Vec<PathBuf>)> {
    let cfg = &loaded.config;
    colm_case::validate_case_name(&cfg.name)?;
    let mut errors = Vec::new();
    crate::validate::validate_experiment_ids(cfg, &mut errors);
    if !errors.is_empty() {
        bail!("{}", errors.join("\n"));
    }
    let yaml_dir = loaded
        .source_path
        .as_deref()
        .and_then(Path::parent)
        .unwrap_or(Path::new("."));
    let root = std::path::absolute(out_override.unwrap_or(&yaml_dir.join(&cfg.paths.root)))?;
    let cases = root.join("cases");
    let mut dirs = Vec::new();
    if cfg
        .time
        .spinup
        .as_ref()
        .is_some_and(|sp| sp.mode == SpinupMode::SharedPrefix)
    {
        dirs.push(cases.join(format!("{}_spinup", cfg.name)));
    }
    if cfg.experiments.is_empty() {
        dirs.push(cases.join(&cfg.name));
    } else {
        dirs.extend(
            cfg.experiments
                .iter()
                .map(|exp| cases.join(format!("{}_{}", cfg.name, exp.id))),
        );
    }
    Ok((root, dirs))
}

/// Render a validated [`LoadedConfig`] into concrete CoLM case directories and optional scripts.
pub fn render_project(loaded: &LoadedConfig, out_override: Option<&Path>) -> Result<RenderResult> {
    render_project_with_workspace(loaded, out_override, None)
}

pub fn render_project_with_workspace(
    loaded: &LoadedConfig,
    out_override: Option<&Path>,
    workspace_root: Option<&str>,
) -> Result<RenderResult> {
    let cfg = &loaded.config;
    let (root, dirs) = project_paths(loaded, out_override)?;
    for path in std::iter::once(&root.join("cases")).chain(&dirs) {
        ensure!(
            !path.is_symlink(),
            "refusing linked case directory {}",
            path.display()
        );
    }
    for dir in &dirs {
        for file in ["cdr.toml", "hybrid.toml"] {
            check_generated_module(&dir.join(file))?;
        }
    }
    // A remote --out is only the upload source. The scheduler sees paths.root.
    let exec_root = if cfg.execution.host.is_some() {
        &cfg.paths.root
    } else {
        root.to_str().context("output directory is not UTF-8")?
    };

    crate::validate::validate_scheduler_fields(cfg, exec_root)?;
    crate::validate::effective_case_name(cfg)?;
    case_hybrid(cfg)?;
    crate::validate::validate_evaluation(cfg)?;
    let mut experiments = Vec::with_capacity(cfg.experiments.len());
    for exp in &cfg.experiments {
        let (_, mut effective) = loaded.materialize_overrides(&exp.overrides)?;
        crate::validate::validate_scheduler_fields(&effective, exec_root)?;
        crate::validate::effective_case_name(&effective)?;
        case_hybrid(&effective)?;
        crate::validate::validate_shared_topology(cfg, &effective)
            .with_context(|| format!("experiment {:?}", exp.id))?;
        crate::validate::validate_evaluation(&effective)
            .with_context(|| format!("experiment {:?}", exp.id))?;
        // Avoid retaining a copy of the entire experiment list for every case.
        effective.experiments = Vec::new();
        experiments.push((&exp.id, effective));
    }
    let mut study = cfg.study.clone();
    if let Some(spec) = &mut study {
        let fields = spec.as_object_mut().context("study must be a mapping")?;
        if fields.get("kernel_dir").is_none_or(JsonValue::is_null) {
            if let Some(kernel) = cfg
                .execution
                .kernel_dir
                .as_deref()
                .filter(|k| !k.trim().is_empty())
            {
                fields.insert("kernel_dir".into(), input_path(cfg, kernel)?.into());
            }
        }
        if cfg.execution.target.is_scheduler() {
            fields
                .get("kernel_dir")
                .and_then(JsonValue::as_str)
                .filter(|s| !s.trim().is_empty())
                .context(
                    "scheduled study requires study.kernel_dir, execution.kernel_dir or --kernel",
                )?;
        }
    }

    let mut cases = Vec::new();
    let mut scripts = Vec::new();
    let mut submit_script = None;

    let spinup_mode = cfg.time.spinup.as_ref().map(|s| s.mode).unwrap_or_default();
    let has_shared_spinup = spinup_mode == SpinupMode::SharedPrefix;
    let targets = &dirs[usize::from(has_shared_spinup)..];

    // 1. Optional shared no-perturbation spin-up prefix case.
    let mut spinup_plan = None;
    if has_shared_spinup {
        let sp = cfg
            .time
            .spinup
            .as_ref()
            .context("shared_prefix spinup requires time.spinup section")?;
        let start_s = sp.start.as_deref().context("missing time.spinup.start")?;
        let end_s = sp.end.as_deref().context("missing time.spinup.end")?;
        let mut spinup_cfg = cfg.clone();
        if let Some(cdr) = &mut spinup_cfg.modules.cdr {
            zero_cdr_application(cdr)?;
        }
        let (rendered, plan) =
            write_case_dir(&spinup_cfg, &dirs[0], "spinup", start_s, end_s, true, true)?;
        spinup_plan = Some(plan);
        cases.push(rendered);
    }

    // 2. Main case or branched experiments.
    let mut exp_entries = Vec::new();
    if cfg.experiments.is_empty() {
        let (rendered, plan) = write_case_dir(
            cfg,
            &targets[0],
            &cfg.name,
            &cfg.time.run.start,
            &cfg.time.run.end,
            !has_shared_spinup,
            false,
        )?;
        exp_entries.push(plan);
        cases.push(rendered);
    } else {
        for ((id, exp_cfg), dir) in experiments.into_iter().zip(targets) {
            let (rendered, plan) = write_case_dir(
                &exp_cfg,
                dir,
                id,
                &exp_cfg.time.run.start,
                &exp_cfg.time.run.end,
                !has_shared_spinup,
                false,
            )?;
            exp_entries.push(plan);
            cases.push(rendered);
        }
    }

    // 3. Optional study.json.
    let study_file = if let Some(study) = &study {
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

        let prep_cases: Vec<PathBuf> = if let Some(plan) = &spinup_plan {
            vec![plan.dir.clone()]
        } else {
            exp_entries.iter().map(|plan| plan.dir.clone()).collect()
        };

        let runtime_setup = render_runtime_setup(spinup_plan.iter().chain(&exp_entries));
        let ext = script_ext(cfg.execution.target);
        let prep_path = scripts_dir.join(format!("prep.{ext}"));
        std::fs::write(
            &prep_path,
            render_prep_script(cfg, exec_root, &prep_cases, &runtime_setup)?,
        )?;
        scripts.push(prep_path);

        let seg_path = scripts_dir.join(format!("run_segment.{ext}"));
        std::fs::write(
            &seg_path,
            render_segment_script(cfg, exec_root, &runtime_setup)?,
        )?;
        scripts.push(seg_path);

        if let Some(plan) = &spinup_plan {
            let branch_year = SimpleDate::parse(&cfg.time.run.start)?.year;
            let branch_path = scripts_dir.join(format!("branch_from_spinup.{ext}"));
            let targets: Vec<PathBuf> = exp_entries.iter().map(|plan| plan.dir.clone()).collect();
            std::fs::write(
                &branch_path,
                render_branch_script(
                    cfg,
                    exec_root,
                    &plan.dir,
                    &targets,
                    branch_year,
                    &runtime_setup,
                )?,
            )?;
            scripts.push(branch_path);
        }

        let finish = study.is_some() || exp_entries.iter().any(|plan| !plan.metrics.is_empty());
        if finish {
            let path = scripts_dir.join(format!("finish.{ext}"));
            std::fs::write(
                &path,
                render_finish_script(cfg, exec_root, &exp_entries, workspace_root)?,
            )?;
            scripts.push(path);
        }

        let submit_path = scripts_dir.join("submit_all.sh");
        std::fs::write(
            &submit_path,
            render_submit_script(cfg, exec_root, spinup_plan.as_ref(), &exp_entries, finish),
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

// Keep the submitted years and restart checks tied to this render, even if
// older case_YYYY.nml files remain in the output directory.
struct SegmentPlan {
    case_name: String,
    id: String,
    dir: PathBuf,
    years: Option<std::ops::RangeInclusive<i32>>,
    start_label: String,
    land_cover: &'static str,
    surface_flags: String,
    init_flags: String,
    model_flags: String,
    metrics: Vec<String>,
    modules: &'static str,
}

// A module left in the case directory is automatically loaded on the next local run.
// Limit replacement and removal to unmodified files produced by this renderer.
const GENERATED_MODULE: &str = "# colm-config generated sha256=";

fn check_generated_module(path: &Path) -> Result<()> {
    let metadata = match path.symlink_metadata() {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err).with_context(|| format!("cannot inspect {}", path.display())),
    };
    if metadata.is_file() {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("cannot read {}", path.display()))?;
        if let Some((digest, body)) = text
            .strip_prefix(GENERATED_MODULE)
            .and_then(|s| s.split_once('\n'))
        {
            if digest == colm_remote::workspace::sha256(body.as_bytes()) {
                return Ok(());
            }
        }
    }
    bail!("{} is not an unmodified generated module. Move it aside or use a different output directory before rendering", path.display())
}

fn write_case_dir(
    cfg: &ColmConfig,
    case_dir: &Path,
    role: &str,
    start_ymd: &str,
    end_ymd: &str,
    allow_inline_spinup: bool,
    is_spinup_prefix: bool,
) -> Result<(RenderedCase, SegmentPlan)> {
    crate::validate::validate_time(cfg)?;
    crate::validate::validate_hybrid_ranks(cfg)?;
    let s = SimpleDate::parse(start_ymd)?;
    let e = SimpleDate::parse(end_ymd)?;
    let (start_sec, end_sec) = window_seconds(cfg, start_ymd, end_ymd, is_spinup_prefix);
    let (year, day, sec) = s.restart_time(start_sec)?;
    // A window ending at midnight on January 1 has no steps in that year.
    let last_year = e.year - i32::from((e.month, e.day, end_sec) == (1, 1, 0));
    let crop = if cfg.case.physics.crop { " --crop" } else { "" };
    let prep_flags = format!("--subgrid {}{crop}", cfg.case.subgrid.as_str());
    let mut surface_flags = prep_flags.clone();
    if cfg.case.kind.is_spatial() {
        surface_flags.push_str(" --grid-kind ");
        surface_flags.push_str(cfg.case.kind.as_str());
    }
    let mut init_flags = prep_flags;
    if crate::validate::grid_river_enabled(cfg)? {
        init_flags.push_str(" --grid-river");
    }
    if cfg.case.physics.lateral_flow && cfg.case.kind.is_spatial() {
        init_flags.push_str(" --catch-lateral");
    }
    let plan = SegmentPlan {
        case_name: crate::validate::effective_case_name(cfg)?,
        id: role.to_owned(),
        dir: if cfg.execution.host.is_some() {
            let name = case_dir
                .file_name()
                .context("missing case directory name")?;
            PathBuf::from(format!(
                "{}/cases/{}",
                cfg.paths.root.trim_end_matches('/'),
                name.to_string_lossy()
            ))
        } else {
            case_dir.to_path_buf()
        },
        years: (cfg.time.segment == SegmentMode::Yearly).then_some(year..=last_year),
        start_label: format!("{year:04}-{day:03}-{sec:05}"),
        metrics: match &cfg.evaluation {
            Some(eval) if cfg.execution.target.is_scheduler() && !is_spinup_prefix => {
                eval.metrics_args(&input_path(cfg, &eval.obs)?, &cfg.time.run)?
            }
            _ => Vec::new(),
        },
        land_cover: cfg.case.land_cover.as_str(),
        surface_flags,
        init_flags,
        model_flags: format!(
            "{crop}{}",
            match cfg.case.kind {
                CaseKind::Catchment => " --catchment",
                CaseKind::Unstructured => " --unstructured",
                CaseKind::LatLon | CaseKind::SinglePoint => "",
            }
        ),
        modules: match (cfg.modules.cdr.is_some(), cfg.modules.hybrid.is_some()) {
            (true, true) => "cdr hybrid",
            (true, false) => "cdr",
            (false, true) => "hybrid",
            (false, false) => "",
        },
    };
    crate::validate::validate_history_vars(cfg)?;
    std::fs::create_dir_all(case_dir)
        .with_context(|| format!("cannot create case dir {}", case_dir.display()))?;
    let mut files = Vec::new();

    // forcing.nml
    let forcing_path = case_dir.join("forcing.nml");
    if let Some(forcing_text) = render_forcing_nml(cfg)? {
        std::fs::write(&forcing_path, forcing_text)?;
        files.push(forcing_path);
    }

    if !cfg.case.output.hist_vars.is_empty() {
        let mut text = String::from("&nl_colm_history\n");
        for name in &cfg.case.output.hist_vars {
            text.push_str(&format!("   DEF_hist_vars%{name} = .true.\n"));
        }
        text.push_str("/\n");
        let path = case_dir.join("history.nml");
        std::fs::write(&path, text)?;
        files.push(path);
    }

    // case.nml (and case_<YEAR>.nml when segment == yearly)
    if let Some(years) = &plan.years {
        let mut first_year_text = None;
        for y in years.clone() {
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
            let text = render_case_nml(cfg, &plan.dir, &ys, &ye, false, is_spinup_prefix)?;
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
            &plan.dir,
            start_ymd,
            end_ymd,
            allow_inline_spinup,
            is_spinup_prefix,
        )?;
        let main_nml = case_dir.join("case.nml");
        std::fs::write(&main_nml, text)?;
        files.push(main_nml);
    }

    for (name, module) in [
        (
            "cdr.toml",
            cfg.modules.cdr.as_ref().map(render_cdr_toml).transpose()?,
        ),
        ("hybrid.toml", case_hybrid(cfg)?),
    ] {
        let path = case_dir.join(name);
        if let Some(body) = module {
            let digest = colm_remote::workspace::sha256(body.as_bytes());
            std::fs::write(&path, format!("{GENERATED_MODULE}{digest}\n{body}"))?;
            files.push(path);
        } else if path.try_exists()? {
            std::fs::remove_file(&path)
                .with_context(|| format!("cannot retire {}", path.display()))?;
        }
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
            meta.insert(
                "obs_file".to_owned(),
                JsonValue::String(input_path(cfg, &eval.obs)?),
            );
        }
    }
    std::fs::write(&meta_path, serde_json::to_string_pretty(&meta)?)?;
    files.push(meta_path);

    Ok((
        RenderedCase {
            role: role.to_owned(),
            is_spinup_prefix,
            dir: case_dir.to_path_buf(),
            files,
        },
        plan,
    ))
}

// Local input paths are checked relative to the invoking directory, before the model changes cwd.
fn input_path(cfg: &ColmConfig, path: &str) -> Result<String> {
    if cfg.execution.host.is_some() || Path::new(path).has_root() {
        return Ok(path.to_owned());
    }
    Ok(std::path::absolute(path)?.to_string_lossy().into_owned())
}

fn window_seconds(cfg: &ColmConfig, start: &str, end: &str, prefix: bool) -> (u32, u32) {
    let run = &cfg.time.run;
    let first = if !prefix && start == run.start {
        run.start_sec.unwrap_or(0)
    } else {
        0
    };
    let last = if !prefix && end == run.end {
        run.end_sec.unwrap_or(86_400)
    } else {
        86_400
    };
    (first, last)
}

/// Render `&nl_colm ... /` namelist text for a single simulation window.
pub fn render_case_nml(
    cfg: &ColmConfig,
    case_dir: &Path,
    start_ymd: &str,
    end_ymd: &str,
    allow_inline_spinup: bool,
    is_spinup_prefix: bool,
) -> Result<String> {
    let s = SimpleDate::parse(start_ymd)?;
    let e = SimpleDate::parse(end_ymd)?;
    let (start_sec, end_sec) = window_seconds(cfg, start_ymd, end_ymd, is_spinup_prefix);
    let case_file = |name: &str| {
        if cfg.execution.host.is_some() {
            format!("{}/{name}", case_dir.display())
        } else {
            case_dir.join(name).to_string_lossy().into_owned()
        }
    };
    let out_dir = ensure_trailing_slash(&case_file("out"));
    let forcing_nml = case_file("forcing.nml");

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
                push("DEF_file_mesh", nml_str(&input_path(cfg, mesh)?));
            }
        }
        CaseKind::SinglePoint => {
            let sp = cfg
                .case
                .single_point
                .as_ref()
                .context("case.single_point missing for kind=single_point")?;
            if let Some(site) = sp.site_file.as_deref().filter(|m| !m.trim().is_empty()) {
                push("SITE_fsitedata", nml_str(&input_path(cfg, site)?));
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
            push("DEF_file_mesh", nml_str(&input_path(cfg, &un.mesh_file)?));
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
            push(
                "DEF_CatchmentMesh_data",
                nml_str(&input_path(cfg, &cat.mesh_file)?),
            );
            let neighbour = cat
                .neighbour_file
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&cat.mesh_file);
            push(
                "DEF_ElementNeighbour_file",
                nml_str(&input_path(cfg, neighbour)?),
            );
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
    push("DEF_simulation_time%start_sec", start_sec.to_string());
    push("DEF_simulation_time%end_year", e.year.to_string());
    push("DEF_simulation_time%end_month", e.month.to_string());
    push("DEF_simulation_time%end_day", e.day.to_string());
    push("DEF_simulation_time%end_sec", end_sec.to_string());
    let spinup = cfg
        .time
        .spinup
        .as_ref()
        .filter(|sp| allow_inline_spinup && sp.mode == SpinupMode::Inline)
        .map_or(colm_case::Spinup::OFF, |sp| colm_case::Spinup {
            years: sp.years.unwrap_or(0),
            repeat: sp.repeat.unwrap_or(0),
        });
    let start = (s.year, s.month, s.day, start_sec);
    for (key, value) in colm_case::spinup_fields(start, spinup)? {
        push(&key, value.to_string());
    }
    push(
        "DEF_simulation_time%timestep",
        nml_real(cfg.time.timestep_s.unwrap_or(1800.0)),
    );

    if let Some(raw) = &cfg.paths.rawdata {
        push(
            "DEF_dir_rawdata",
            nml_str(&ensure_trailing_slash(&input_path(cfg, raw)?)),
        );
    }
    if let Some(rt) = &cfg.paths.runtime {
        push(
            "DEF_dir_runtime",
            nml_str(&ensure_trailing_slash(&input_path(cfg, rt)?)),
        );
    }
    push("DEF_dir_output", nml_str(&out_dir));
    if cfg.forcing.is_some() || point_met_file(cfg).is_some() {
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
            push("DEF_file_cn_init", nml_str(&input_path(cfg, p)?));
        }
    }
    if let Some(soil_init) = &phys.soil_init {
        push("DEF_USE_SoilInit", nml_bool(true));
        push("DEF_file_SoilInit", nml_str(&input_path(cfg, soil_init)?));
    }
    if let Some(riv) = &phys.riverlake {
        push("DEF_USE_GridRiverLakeFlow", nml_bool(riv.enabled));
        if let Some(r) = riv.regional {
            push("DEF_UnitCatchment_regional", nml_bool(r));
        }
        if let Some(f) = &riv.file {
            push("DEF_UnitCatchment_file", nml_str(&input_path(cfg, f)?));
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
    if !out.hist_vars.is_empty() {
        push("DEF_HIST_vars_namelist", nml_str("history.nml"));
        push("DEF_HIST_vars_out_default", nml_bool(false));
    } else if let Some(v) = out.hist_vars_out_default {
        push("DEF_hist_vars_out_default", nml_bool(v));
    }

    // Tuning & explicit namelist escape hatch.
    for (key, value) in cfg
        .modules
        .tuning
        .iter()
        .chain(&cfg.case.namelist_overrides)
    {
        let path = value.as_str().filter(|p| {
            !p.trim().is_empty()
                && [
                    "DEF_file_mesh",
                    "DEF_CatchmentMesh_data",
                    "DEF_ElementNeighbour_file",
                    "SITE_fsitedata",
                    "DEF_dir_rawdata",
                    "DEF_dir_runtime",
                    "DEF_UnitCatchment_file",
                ]
                .iter()
                .any(|field| key.eq_ignore_ascii_case(field))
        });
        if let Some(path) = path {
            push(key, nml_str(&input_path(cfg, path)?));
        } else {
            push(key, json_to_nml(value)?);
        }
    }

    let mut buf = String::from("&nl_colm\n\n");
    for (k, v) in entries {
        buf.push_str(&format!("   {k} = {v}\n"));
    }
    buf.push_str("\n/\n");
    Ok(buf)
}

#[path = "point_inputs.rs"]
mod point_inputs;
pub use point_inputs::{prepare_point_inputs, PointInputs};

fn point_met_file(cfg: &ColmConfig) -> Option<&str> {
    if cfg.case.kind != CaseKind::SinglePoint {
        return None;
    }
    cfg.case
        .single_point
        .as_ref()?
        .met_file
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Zero out all ERW rock application fields for a shared no-perturbation spin-up prefix.
fn zero_cdr_application(cdr: &mut JsonValue) -> Result<()> {
    let mut value = cdr;
    for key in ["erw", "application"] {
        value = value
            .as_object_mut()
            .context("modules.cdr and erw must be mappings")?
            .entry(key)
            .or_insert_with(|| serde_json::json!({}));
    }
    let app = value
        .as_object_mut()
        .context("modules.cdr.erw.application must be a mapping")?;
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
    Ok(())
}

/// Render `forcing.nml` from a preset template, custom forcing block, external file path,
/// or single-point `case.single_point.met_file`.
pub fn render_forcing_nml(cfg: &ColmConfig) -> Result<Option<String>> {
    let defaults = crate::schema::ForcingConfig::default();
    let f = cfg.forcing.as_ref().unwrap_or(&defaults);
    let mut generated_point = false;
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
        render_forcing_namelist(canonical, &input_path(cfg, dir)?)?
    } else if let Some(custom) = &f.custom {
        let mut custom = custom.clone();
        custom.dir = input_path(cfg, &custom.dir)?;
        render_custom_forcing_nml(&custom)
    } else if let Some(file) = f.file.as_deref().filter(|s| !s.trim().is_empty()) {
        std::fs::read_to_string(file).with_context(|| format!("cannot read forcing.file {file}"))?
    } else if let Some(met) = point_met_file(cfg) {
        generated_point = true;
        render_single_point_forcing_nml(cfg, &input_path(cfg, met)?)?
    } else if cfg.forcing.is_some() {
        bail!("forcing requires a preset, file, custom dataset, or case.single_point.met_file")
    } else {
        return Ok(None);
    };

    if let Some(regional) = f.regional {
        text = replace_nml_key(&text, "DEF_forcing%regional", &nml_bool(regional))?;
    }
    for (k, v) in &f.overrides {
        let rendered = json_to_nml(v)?;
        text = replace_nml_key(&text, k, &rendered)?;
    }
    if generated_point
        && !f
            .overrides
            .keys()
            .any(|key| key.eq_ignore_ascii_case("DEF_forcing%tintalgo"))
    {
        let doc = colm_namelist::parse(&text)?;
        let names = crate::export::point_strings::<8>(&doc, "DEF_forcing%vname")
            .context("POINT requires eight DEF_forcing%vname entries")?;
        let tint = |name: &str| if name == "NULL" { "NULL" } else { "linear" };
        // Keep the defaults before any indexed tintalgo overrides.
        text = replace_nml_key(
            &text,
            "DEF_forcing%tintalgo",
            &format!(
                "'linear' 'linear' 'linear' 'nearest' '{}' '{}' 'coszen' 'linear'",
                tint(names[4]),
                tint(names[5])
            ),
        )?;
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
         \x20  DEF_forcing%tintalgo         = 'NULL'\n\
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

fn replace_nml_key(text: &str, key: &str, value: &str) -> Result<String> {
    let mut doc = colm_namelist::parse(text)?;
    let parsed = colm_namelist::parse(&format!("&nl_colm_forcing\n{key} = {value}\n/\n"))?;
    let value = parsed
        .get(key)
        .with_context(|| format!("invalid forcing override {key}"))?
        .clone();
    doc.insert(key, value, "nl_colm_forcing")?;
    Ok(doc.to_string())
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

pub(crate) fn case_hybrid(cfg: &ColmConfig) -> Result<Option<String>> {
    let Some(mut hybrid) = cfg.modules.hybrid.clone() else {
        return Ok(None);
    };
    let slots = hybrid
        .get_mut("slot")
        .and_then(JsonValue::as_array_mut)
        .filter(|slots| !slots.is_empty())
        .context("modules.hybrid requires a nonempty slot array")?;
    let mut names = std::collections::BTreeSet::new();
    for slot in slots {
        let name = slot["name"]
            .as_str()
            .filter(|name| !name.trim().is_empty())
            .context("modules.hybrid.slot requires name")?
            .to_owned();
        if !names.insert(name.clone()) {
            bail!("duplicate modules.hybrid slot {name}");
        }
        if !matches!(
            slot["kind"].as_str(),
            Some("param" | "process" | "correction")
        ) || !slot["features"]
            .as_array()
            .is_some_and(|a| !a.is_empty() && a.iter().all(JsonValue::is_string))
            || !slot["outputs"]
                .as_array()
                .is_some_and(|a| !a.is_empty() && a.iter().all(|o| o["name"].is_string()))
            || !slot["sha256"]
                .as_str()
                .is_some_and(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            bail!(
                "modules.hybrid slot {name} requires kind, features, outputs and a SHA-256 digest"
            );
        }
        for field in ["model", "normalize"] {
            if field == "normalize" && slot.get(field).is_none() {
                continue;
            }
            let path = slot[field]
                .as_str()
                .filter(|path| !path.trim().is_empty())
                .with_context(|| format!("modules.hybrid slot {name} needs a {field} path"))?;
            slot[field] = input_path(cfg, path)?.into();
        }
    }
    Ok(Some(render_hybrid_toml(&hybrid)?))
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

// Scheduler resources use whole GiB. Round smaller units up to avoid under-allocation.
fn memory_gb(text: &str) -> Result<u32> {
    let lower = text.trim().to_ascii_lowercase();
    let raw = lower.strip_suffix('b').unwrap_or(&lower);
    let (digits, unit) = raw.split_at(raw.find(|c: char| !c.is_ascii_digit()).unwrap_or(raw.len()));
    let amount: u32 = digits.parse().context("invalid execution.resources.mem")?;
    anyhow::ensure!(amount > 0, "execution.resources.mem must be positive");
    match unit {
        "k" => Ok(amount.div_ceil(1024 * 1024)),
        "" | "m" => Ok(amount.div_ceil(1024)),
        "g" => Ok(amount),
        "t" => amount
            .checked_mul(1024)
            .context("execution.resources.mem too large"),
        _ => bail!("invalid execution.resources.mem: {text}"),
    }
}

// Escape data inserted into an existing double-quoted Bash word.
fn shell_data(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('$', "\\$")
        .replace('`', "\\`")
}

fn scheduler_word(value: &str) -> String {
    if value.contains(char::is_whitespace) || value.contains(['"', '\'', '\\']) {
        format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        value.to_owned()
    }
}

fn scheduler_header(
    cfg: &ColmConfig,
    job_name: &str,
    root: &str,
    single_node: bool,
) -> Result<String> {
    let res = cfg.execution.resources.as_ref();
    let mut lines = vec!["#!/bin/bash".to_owned()];
    match cfg.execution.target {
        crate::schema::ExecutionTarget::Slurm => {
            lines.push(format!("#SBATCH --job-name={}", scheduler_word(job_name)));
            if let Some(p) = res.and_then(|r| r.partition.as_deref()) {
                lines.push(format!("#SBATCH --partition={p}"));
            }
            if let Some(a) = res.and_then(|r| r.account.as_deref()) {
                lines.push(format!("#SBATCH --account={a}"));
            }
            lines.push(format!("#SBATCH --chdir={}", scheduler_word(root)));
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
            lines.push(format!(
                "#SBATCH --output={}",
                scheduler_word(&format!("{root}/logs/{job_name}_%j.out"))
            ));
            lines.push(format!(
                "#SBATCH --error={}",
                scheduler_word(&format!("{root}/logs/{job_name}_%j.err"))
            ));
            if let Some(r) = res {
                for d in &r.directives {
                    lines.push(format!("#SBATCH {d}"));
                }
            }
        }
        target @ (crate::schema::ExecutionTarget::Pbs | crate::schema::ExecutionTarget::Lsf) => {
            let layout = res.filter(|_| !single_node);
            let nodes = layout.and_then(|r| r.nodes).unwrap_or(1);
            let per_node = layout.and_then(|r| r.ntasks_per_node).unwrap_or(1);
            let resources = colm_remote::sched::Resources {
                cpus: res.and_then(|r| r.cpus_per_task).unwrap_or(1),
                ranks: nodes
                    .checked_mul(per_node)
                    .context("MPI rank count overflow")?,
                nodes,
                memory_gb: res
                    .and_then(|r| r.mem.as_deref())
                    .map(memory_gb)
                    .transpose()?,
                walltime: res.and_then(|r| r.time.clone()),
                partition: res.and_then(|r| r.partition.clone()),
                account: res.and_then(|r| r.account.clone()),
                directives: res.map(|r| r.directives.clone()).unwrap_or_default(),
                ..Default::default()
            };
            lines.extend(colm_remote::sched::directives(
                colm_remote::sched::Scheduler::parse(target.as_str())?,
                &scheduler_word(job_name),
                &scheduler_word(&format!("{root}/logs/{job_name}.log")),
                &resources,
            )?);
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
        lines.push(format!("export {k}=\"{}\"", shell_data(&v)));
    }
    let fallback_cpus = res.and_then(|r| r.cpus_per_task).unwrap_or(64);
    let multi_rank = !single_node
        && res.is_some_and(|r| r.nodes.unwrap_or(1) > 1 || r.ntasks_per_node.unwrap_or(1) > 1);
    match cfg.execution.target {
        crate::schema::ExecutionTarget::Pbs | crate::schema::ExecutionTarget::Lsf if multi_rank => {
            let threads = res.and_then(|r| r.cpus_per_task).unwrap_or(1);
            lines.push(format!("export RAYON_NUM_THREADS={threads}"));
        }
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
    Ok(lines.join("\n"))
}

fn bin_dir(cfg: &ColmConfig, root: &str) -> String {
    cfg.execution
        .bin_dir
        .clone()
        .unwrap_or_else(|| format!("{root}/bin"))
}

// Use the same per-case arguments in preparation, branch preflight and every segment.
// A remote upload may leave module files from a previous render in the target directory.
fn render_runtime_setup<'a>(plans: impl Iterator<Item = &'a SegmentPlan>) -> String {
    let mut schedules = String::new();
    for plan in plans {
        let name =
            colm_remote::ssh::quote(&plan.dir.file_name().unwrap_or_default().to_string_lossy());
        let years = match &plan.years {
            Some(years) => format!(
                "FIRST_YEAR={:04}; LAST_YEAR={:04}; FIRST_LABEL={}",
                years.start(),
                years.end(),
                plan.start_label
            ),
            None => "FIRST_YEAR=''".to_owned(),
        };
        schedules.push_str(&format!(
            "  {name}) LAND_COVER={}; SRF_ARGS=({}); INI_ARGS=({}); RUN_ARGS=(--case-outputs{}); EXPECTED_MODULES='{}'; CASE_NAME={}; {years} ;;\n",
            plan.land_cover, plan.surface_flags, plan.init_flags, plan.model_flags, plan.modules, colm_remote::ssh::quote(&plan.case_name),
        ));
    }
    format!(
        r#"CASE_BASE="${{CASE_DIR%/}}"
case "${{CASE_BASE##*/}}" in
{schedules}  *) echo "Unknown case: $CASE_DIR" >&2; exit 2 ;;
esac
reject_links() {{
  local path
  for path in "$@"; do
    if [ -L "$path" ]; then echo "Refusing linked output path: $path" >&2; exit 1; fi
  done
}}
OUT="$CASE_BASE/out/$CASE_NAME"
reject_links "${{CASE_BASE%/*}}" "$CASE_BASE" "$CASE_BASE/case.nml" "$CASE_BASE/out" "$OUT" "$OUT/history" "$OUT/restart" "$OUT/.colm-spmd"
FOUND_MODULES=""
if [ -f "$CASE_DIR/cdr.toml" ]; then
  FOUND_MODULES=cdr
  RUN_ARGS+=(--cdr "$CASE_DIR/cdr.toml")
fi
if [ -f "$CASE_DIR/hybrid.toml" ]; then
  FOUND_MODULES="${{FOUND_MODULES:+cdr }}hybrid"
  RUN_ARGS+=(--hybrid "$CASE_DIR/hybrid.toml")
fi
if [ "$FOUND_MODULES" != "$EXPECTED_MODULES" ]; then
  echo "Module mismatch in $CASE_DIR: expected [$EXPECTED_MODULES], found [$FOUND_MODULES]" >&2
  exit 1
fi"#
    )
}

fn render_prep_script(
    cfg: &ColmConfig,
    root: &str,
    prep_cases: &[PathBuf],
    runtime_setup: &str,
) -> Result<String> {
    let hdr = scheduler_header(cfg, &format!("{}_prep", cfg.name), root, true)?;
    let bin = shell_data(&bin_dir(cfg, root));
    let case_list = prep_cases
        .iter()
        .map(|p| format!("\"{}\"", shell_data(&p.to_string_lossy())))
        .collect::<Vec<_>>()
        .join(" ");
    Ok(format!(
        r#"{hdr}

BIN="{bin}"
for CASE_DIR in {case_list}; do
{runtime_setup}
  echo "[$(date)] Running mksrfdata-rs for $CASE_DIR..."
  "$BIN/mksrfdata-rs" "$CASE_DIR/case.nml" --land-cover "$LAND_COVER" "${{SRF_ARGS[@]}}"
  echo "[$(date)] Running mkinidata-rs for $CASE_DIR..."
  "$BIN/mkinidata-rs" "$CASE_DIR/case.nml" --land-cover "$LAND_COVER" "${{INI_ARGS[@]}}"
  echo "[$(date)] Running preflight for $CASE_DIR..."
  "$BIN/colm-rs" "$CASE_DIR" --land-cover "$LAND_COVER" "${{RUN_ARGS[@]}}" --preflight
done
"#
    ))
}

const REQUIRE_RESTART: &str = r#"require_restart() {
  local file
  for file in "$1"/"$2"_restart_"${1##*/}"_lc*.nc; do
    if [ -f "$file" ] && [ -s "$file" ]; then return 0; fi
  done
  echo "Missing non-empty restart file for $2 in $1" >&2
  return 1
}"#;

fn render_segment_script(cfg: &ColmConfig, root: &str, runtime_setup: &str) -> Result<String> {
    let hdr = scheduler_header(cfg, &format!("{}_seg", cfg.name), root, false)?;
    let bin = shell_data(&bin_dir(cfg, root));
    let res = cfg.execution.resources.as_ref();
    let total_ranks = u64::from(res.and_then(|r| r.nodes).unwrap_or(1))
        * u64::from(res.and_then(|r| r.ntasks_per_node).unwrap_or(1));
    let launcher = match cfg.execution.target {
        crate::schema::ExecutionTarget::Slurm => "srun ".to_owned(),
        crate::schema::ExecutionTarget::Pbs | crate::schema::ExecutionTarget::Lsf
            if total_ranks > 1 =>
        {
            format!("mpirun -np {total_ranks} ")
        }
        _ => String::new(),
    };
    let command = format!(
        r#"{launcher}"$BIN/colm-rs" "$CASE_DIR" --land-cover "$LAND_COVER" "${{RUN_ARGS[@]}}""#
    );
    Ok(format!(
        r#"{hdr}

{REQUIRE_RESTART}

CASE_DIR="${{1:-${{CASE_DIR:-}}}}"
YEAR="${{2:-${{YEAR:-}}}}"
if [ -z "$CASE_DIR" ]; then
  echo "Usage: $0 <CASE_DIR> [YEAR|all]" >&2
  exit 2
fi
BIN="{bin}"
{runtime_setup}

mkdir -p "$OUT/history" "$OUT/.colm-spmd"
rm -f "$OUT/.colm-spmd"/endpoint-*

if [ -n "$YEAR" ] && [ "$YEAR" != "all" ]; then
  [ -n "$FIRST_YEAR" ] || {{ echo "Not a yearly case: $CASE_DIR" >&2; exit 2; }}
  [[ "$YEAR" =~ ^[0-9]{{4,}}$ ]] && [ "$YEAR" -ge "$FIRST_YEAR" ] && [ "$YEAR" -le "$LAST_YEAR" ] || exit 2
  NEXT_YEAR=$(printf '%04d' "$((10#$YEAR + 1))")
  test -f "$CASE_DIR/case_${{YEAR}}.nml"
  START_LABEL="${{YEAR}}-001-00000"
  if [ "$YEAR" = "$FIRST_YEAR" ]; then START_LABEL="$FIRST_LABEL"; fi
  require_restart "$OUT/restart/$START_LABEL" "$CASE_NAME"
  if [ "$YEAR" -lt "$LAST_YEAR" ] && [ -f "$CASE_DIR/case_${{NEXT_YEAR}}.nml" ]; then
    mkdir -p "$OUT/restart/${{NEXT_YEAR}}-001-00000"
  fi
  cp -f "$CASE_DIR/case_${{YEAR}}.nml" "$CASE_DIR/case.nml"
  echo "[$(date)] Starting $CASE_DIR year=$YEAR on nodes=${{SLURM_JOB_NODELIST:-${{PBS_NODEFILE:-local}}}}"
  {command}
  if [ "$YEAR" -lt "$LAST_YEAR" ]; then
    require_restart "$OUT/restart/${{NEXT_YEAR}}-001-00000" "$CASE_NAME"
  fi
  echo "[$(date)] Finished $CASE_DIR year=$YEAR"
else
  test -f "$CASE_DIR/case.nml"
  echo "[$(date)] Starting $CASE_DIR (full run) on nodes=${{SLURM_JOB_NODELIST:-${{PBS_NODEFILE:-local}}}}"
  {command}
  echo "[$(date)] Finished $CASE_DIR"
fi
"#
    ))
}

fn render_branch_script(
    cfg: &ColmConfig,
    root: &str,
    spinup_case: &Path,
    targets: &[PathBuf],
    branch_year: i32,
    runtime_setup: &str,
) -> Result<String> {
    let hdr = scheduler_header(cfg, &format!("{}_branch", cfg.name), root, true)?;
    let bin = shell_data(&bin_dir(cfg, root));
    let case_name = shell_data(&crate::validate::effective_case_name(cfg)?);
    let target_list = targets
        .iter()
        .map(|p| format!("\"{}\"", shell_data(&p.to_string_lossy())))
        .collect::<Vec<_>>()
        .join(" ");
    Ok(format!(
        r#"{hdr}

BIN="{bin}"
SPINUP_OUT="{}/out/{case_name}"
SRC_RST="$SPINUP_OUT/restart/{branch_year:04}-001-00000"
{REQUIRE_RESTART}
require_restart "$SRC_RST" "{case_name}"

for CASE_DIR in {target_list}; do
{runtime_setup}
  TARGET_OUT="$OUT"
  TARGET_RST="$TARGET_OUT/restart/{branch_year:04}-001-00000"
  BACKUP_RST="${{TARGET_RST}}.cold_backup"
  reject_links "$TARGET_RST" "$BACKUP_RST" "$TARGET_OUT/restart/const" "$TARGET_OUT/riverlake"
  if [ -n "$FIRST_YEAR" ]; then
    cp -f "$CASE_DIR/case_${{FIRST_YEAR}}.nml" "$CASE_DIR/case.nml"
  fi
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
  "$BIN/colm-rs" "$CASE_DIR" --land-cover "$LAND_COVER" "${{RUN_ARGS[@]}}" --preflight
done
echo "[$(date)] Branch completed cleanly"
"#,
        shell_data(&spinup_case.to_string_lossy())
    ))
}

impl EvaluationConfig {
    pub fn metrics_args(&self, obs: &str, run: &TimeRange) -> Result<Vec<String>> {
        colm_hist::obs::validate_pair_vars(&self.vars).context("evaluation.vars")?;
        if self.min_coverage.is_some_and(|v| !(0.0..=1.0).contains(&v)) {
            bail!("evaluation.min_coverage must be within 0..=1");
        }
        let mut args = vec!["--obs".into(), obs.to_owned()];
        if self.corrected {
            args.extend(["--corrected".into(), "1".into()]);
        }
        if let Some(freq) = &self.history_freq {
            args.extend(["--history-freq".into(), freq.clone()]);
        }
        for var in &self.vars {
            args.extend(["--pairs-var".into(), var.clone()]);
        }
        if let Some(coverage) = self.min_coverage {
            args.extend(["--min-coverage".into(), coverage.to_string()]);
        }
        // metrics --spinup counts records, so use an absolute civil cutoff for whole years.
        if let Some(years) = self.spinup_skip_years.filter(|&years| years > 0) {
            let start = SimpleDate::parse(&run.start)?;
            let (year, month, day, sec) = colm_case::spinup_cutoff(
                (
                    start.year,
                    start.month,
                    start.day,
                    run.start_sec.unwrap_or(0),
                ),
                colm_case::Spinup { years, repeat: 1 },
            )
            .context("evaluation.spinup_skip_years")?;
            let (year, doy, sec) = SimpleDate { year, month, day }.restart_time(sec)?;
            anyhow::ensure!(
                (1..=9999).contains(&year),
                "evaluation.spinup_skip_years yields calendar year {year} outside 1..=9999"
            );
            let end = SimpleDate::parse(&run.end)?.restart_time(run.end_sec.unwrap_or(86_400))?;
            anyhow::ensure!(
                (year, doy, sec) < end,
                "evaluation.spinup_skip_years leaves no time to evaluate before time.run.end"
            );
            let days_before = |year: i32| {
                let y = i64::from(year) - 1;
                365 * y + y / 4 - y / 100 + y / 400
            };
            let days = days_before(year) - days_before(1970) + i64::from(doy) - 1;
            args.extend([
                "--from".into(),
                (days * 86_400 + i64::from(sec)).to_string(),
            ]);
        }
        Ok(args)
    }
}

impl ExecutionConfig {
    pub fn run_args(&self, workspace_root: Option<&str>) -> Vec<String> {
        let mut args = vec![
            "--engine".into(),
            self.engine.as_str().into(),
            "--preprocessors".into(),
            self.preprocessors.as_str().into(),
            "--stream".into(),
            "1".into(),
        ];
        if let Some(version) = self
            .model_version
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty() && !v.eq_ignore_ascii_case("official"))
        {
            args.extend(["--model-version".into(), version.to_owned()]);
            if let Some(root) = workspace_root {
                args.extend(["--workspace-root".into(), root.to_owned()]);
            }
        }
        args
    }
}

fn render_finish_script(
    cfg: &ColmConfig,
    root: &str,
    experiments: &[SegmentPlan],
    workspace_root: Option<&str>,
) -> Result<String> {
    use colm_remote::ssh::quote;
    let mut lines = vec![
        scheduler_header(cfg, &format!("{}_finish", cfg.name), root, true)?,
        format!("ROOT={}", quote(root)),
        format!("CLI={}", quote(&format!("{}/colm-cli", bin_dir(cfg, root)))),
    ];
    let shell_args = |args: &[String]| args.iter().map(|v| quote(v)).collect::<Vec<_>>().join(" ");
    for plan in experiments.iter().filter(|p| !p.metrics.is_empty()) {
        lines.push(format!(
            r#""$CLI" metrics {} {}"#,
            quote(&plan.dir.to_string_lossy()),
            shell_args(&plan.metrics)
        ));
    }
    if cfg.study.is_some() {
        // study-run reads the resolved kernel frozen by study-create from study.json.
        let workspace = workspace_root.map(|s| input_path(cfg, s)).transpose()?;
        let args = cfg.execution.run_args(workspace.as_deref());
        lines
            .push(r#"STUDY=$("$CLI" study-create "$ROOT/cases" --spec "$ROOT/study.json")"#.into());
        lines.push(r#"test -n "$STUDY" || { echo "study-create returned an empty study directory" >&2; exit 1; }"#.into());
        lines.push(format!(
            r#""$CLI" study-run "$STUDY" {}"#,
            shell_args(&args)
        ));
    }
    lines.push(String::new());
    Ok(lines.join("\n"))
}

fn render_submit_script(
    cfg: &ColmConfig,
    root: &str,
    spinup_plan: Option<&SegmentPlan>,
    experiments: &[SegmentPlan],
    finish: bool,
) -> String {
    let target = cfg.execution.target;
    let ext = script_ext(target);
    let submit_simple = |name: &str, dependencies: &[String]| -> String {
        use crate::schema::ExecutionTarget;
        let script = format!(r#""$ROOT/scripts/{name}.{ext}""#);
        let dep = if dependencies.is_empty() {
            String::new()
        } else {
            match target {
                ExecutionTarget::Lsf => {
                    let done = dependencies
                        .iter()
                        .map(|id| format!("done({id})"))
                        .collect::<Vec<_>>()
                        .join(" && ");
                    format!(r#" -w "{done}""#)
                }
                ExecutionTarget::Pbs => {
                    format!(r#" -W depend=afterok:"{}""#, dependencies.join(":"))
                }
                _ => format!(r#" --dependency=afterok:"{}""#, dependencies.join(":")),
            }
        };
        match target {
            ExecutionTarget::Pbs => format!("qsub{dep} {script}"),
            ExecutionTarget::Lsf => {
                format!(r"bsub{dep} < {script} | sed -n 's/.*<\([0-9][0-9]*\)>.*/\1/p'")
            }
            _ => format!("sbatch --parsable{dep} {script}"),
        }
    };
    let submit_seg = |dep: &str, name: &str, case_dir: &Path, year_arg: &str| -> String {
        let dir_s = shell_data(&case_dir.to_string_lossy());
        match target {
            crate::schema::ExecutionTarget::Pbs => format!(
                "qsub -W depend=afterok:{dep} -N \"{name}\" -o \"$ROOT/logs/{name}.log\" -v CASE_DIR=\"{dir_s}\",YEAR=\"{year_arg}\" \"$ROOT/scripts/run_segment.{ext}\""
            ),
            crate::schema::ExecutionTarget::Lsf => format!(
                "CASE_DIR=\"{dir_s}\" YEAR=\"{year_arg}\" bsub -w \"done({dep})\" -J \"{name}\" -oo \"$ROOT/logs/{name}_%J.out\" -e \"$ROOT/logs/{name}_%J.err\" < \"$ROOT/scripts/run_segment.{ext}\" | sed -n 's/.*<\\([0-9][0-9]*\\)>.*/\\1/p'"
            ),
            _ => format!(
                "sbatch --parsable --dependency=afterok:{dep} --job-name=\"{name}\" --output=\"$ROOT/logs/{name}_%j.out\" --error=\"$ROOT/logs/{name}_%j.err\" \"$ROOT/scripts/run_segment.{ext}\" \"{dir_s}\" \"{year_arg}\""
            ),
        }
    };

    let mut lines = vec![
        "#!/bin/bash".to_owned(),
        "set -euo pipefail".to_owned(),
        format!("ROOT=\"{}\"", shell_data(root)),
        format!("PREP_ID=$({})", submit_simple("prep", &[])),
        "echo \"PREP=$PREP_ID\"".to_owned(),
        "BRANCH_DEP=\"$PREP_ID\"".to_owned(),
    ];
    if let Some(plan) = spinup_plan {
        let spinup_case = &plan.dir;
        lines.push("PREV=\"$PREP_ID\"".to_owned());
        if let Some(years) = &plan.years {
            for y in years.clone() {
                let name = format!("spinup_y{y}");
                let y_str = format!("{y:04}");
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
            submit_simple("branch_from_spinup", &["$PREV".into()])
        ));
        lines.push("echo \"BRANCH=$BR_ID\"".to_owned());
        lines.push("BRANCH_DEP=\"$BR_ID\"".to_owned());
    }
    let mut dependencies = Vec::new();
    for (i, plan) in experiments.iter().enumerate() {
        let id = shell_data(&plan.id);
        let dir = &plan.dir;
        lines.push("PREV=\"$BRANCH_DEP\"".to_owned());
        if let Some(years) = &plan.years {
            for y in years.clone() {
                let name = format!("{id}_y{y}");
                let y_str = format!("{y:04}");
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
        if finish {
            lines.push(format!(
                r#"FINAL_{i}="${{PREV:?missing final segment job ID}}""#
            ));
            dependencies.push(format!("$FINAL_{i}"));
        }
    }
    if finish {
        let submit = submit_simple("finish", &dependencies);
        lines.push(format!("FINISH_ID=$({submit})"));
        lines.push(r#"echo "FINISH=${FINISH_ID:?missing finish job ID}""#.to_owned());
    }
    lines.push(String::new());
    lines.join("\n")
}
