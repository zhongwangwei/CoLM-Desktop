//! 代码生成：把 CoLM 的 Fortran 源码变成入库的表。
//!
//! 用法:
//!   cargo run -p xtask -- gen-schema    `MOD_Namelist.F90` -> `colm-schema` 的字段表
//!   cargo run -p xtask -- gen-histmap   history writers     -> `colm-hist` 的闸门表
//!   cargo run -p xtask -- gen-landcover `MOD_Const_LC.F90`   -> `colm-core` 的地类常量表
//!   cargo run -p xtask -- gen-co2mlo    Mauna Loa 月 CO2      -> `colm-core` 的 CO2 表
//!
//! 两个产物都**入库**，各由自己的 `tests/drift.rs` 守住：重新生成必须逐字节
//! 一致。入库而不是 build.rs 现生成，是为了让表的变化出现在 code review 的
//! diff 里 —— 上游加一个 DEF_ 或改一个默认值，应当是一次可见的改动，
//! 而不是某次构建之后悄悄换掉的东西。

mod co2;
mod gui;
mod hist;
mod landcover;
mod sidecar;
mod usage;
mod vendor_audit;
mod xerj;

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};

fn main() -> Result<()> {
    let cmd = std::env::args().nth(1).unwrap_or_default();
    match cmd.as_str() {
        "gen-schema" => gen_schema(),
        "gen-histmap" => gen_histmap(),
        "gen-landcover" => gen_landcover(),
        "gen-co2mlo" => gen_co2mlo(),
        // Reused build artifacts can embed a previous checkout's manifest path.
        "check-gui" => gui::check(&gui::source_root(&std::env::current_dir()?)?),
        "audit-vendor" => vendor_audit::command(&repo_root()?),
        "parameter-audit" => parameter_audit(),
        "engine-source-id" => {
            let root = match std::env::args().nth(2) {
                Some(path) => PathBuf::from(path),
                None => repo_root()?,
            };
            println!("{}", engine_source_id(&root)?);
            Ok(())
        },
        "stage-sidecar" => sidecar::stage(&repo_root()?, false),
        "build-dev-sidecars" => sidecar::stage(&repo_root()?, true),
        "stage-xerj" => xerj::command(&repo_root()?),
        _ => bail!(
            "usage: cargo run -p xtask -- <gen-schema|gen-histmap|gen-landcover|gen-co2mlo|check-gui|audit-vendor|parameter-audit|engine-source-id [SRC]|build-dev-sidecars|stage-sidecar|stage-xerj>"
        ),
    }
}

/// Uploaded sources have the checkout's exact snapshot files, without Git metadata.
fn engine_source_id(root: &Path) -> Result<String> {
    use colm_remote::engine;
    let root = root.canonicalize()?;
    if root.join(".git").exists() {
        return Ok(engine::snapshot(&engine::Source::Checkout(root))?.id);
    }
    fn collect(root: &Path, relative: &Path, files: &mut Vec<String>) -> Result<()> {
        let path = root.join(relative);
        let metadata = match path.symlink_metadata() {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        if metadata.is_dir() {
            for entry in std::fs::read_dir(path)? {
                let entry = entry?;
                if matches!(
                    entry.file_name().to_str(),
                    Some("target" | ".git" | "node_modules" | "__pycache__" | ".bld")
                ) {
                    continue;
                }
                collect(root, &relative.join(entry.file_name()), files)?;
            }
        } else if metadata.is_file() || metadata.file_type().is_symlink() {
            files.push(
                relative
                    .to_str()
                    .context("source path is not UTF-8")?
                    .replace('\\', "/"),
            );
        } else {
            bail!("unsupported engine source entry {}", path.display());
        }
        Ok(())
    }
    let mut files = Vec::new();
    for path in engine::SNAPSHOT_PATHS {
        collect(&root, Path::new(path), &mut files)?;
    }
    if files.is_empty() {
        bail!("{} has no engine sources", root.display());
    }
    files.sort();
    engine::content_id(&root, &files)
}

fn parameter_audit() -> Result<()> {
    use colm_case::parameters::{self, Visibility};
    use serde_json::json;
    use std::collections::BTreeSet;

    let root = repo_root()?;
    let out = root.join("artifacts/parameter-audit");
    std::fs::create_dir_all(&out)?;
    let catalog = parameters::all();
    let mut ids = BTreeSet::new();
    for item in catalog {
        if !ids.insert(&item.id) {
            bail!("duplicate parameter id: {}", item.id);
        }
        if item.section == "未分类" {
            bail!("unclassified parameter: {}", item.raw_key);
        }
    }

    let pft_source = root.join("vendor/CoLM202X/main/MOD_Const_PFT.F90");
    let lc_source = root.join("vendor/CoLM202X/main/MOD_Const_LC.F90");
    let overrides_source = root.join("vendor/CoLM202X/include/pft_override_fields.inc");
    let pft_constants = fortran_parameter_declarations(&pft_source)?;
    let lc_constants = fortran_parameter_declarations(&lc_source)?
        .into_iter()
        .filter_map(|(name, line)| {
            name.strip_suffix("_igbp")
                .or_else(|| name.strip_suffix("_usgs"))
                .map(|base| (base.to_string(), line))
        })
        .collect::<Vec<_>>();
    let lc_source_names = lc_constants
        .iter()
        .map(|(name, _)| name.as_str())
        .collect::<BTreeSet<_>>();
    let mut expected_lc = colm_case::land_cover::all_parameters()
        .iter()
        .map(|parameter| parameter.source)
        .collect::<BTreeSet<_>>();
    expected_lc.extend(["patchtypes", "roota", "rootb"]);
    if lc_source_names != expected_lc {
        bail!(
            "MOD_Const_LC catalog drift: source-only={:?}, catalog-only={:?}",
            lc_source_names.difference(&expected_lc).collect::<Vec<_>>(),
            expected_lc.difference(&lc_source_names).collect::<Vec<_>>()
        );
    }

    let pft_overrides = pft_override_declarations(&overrides_source)?;
    let override_keys = pft_overrides
        .iter()
        .map(|(key, _, _)| key.as_str())
        .collect::<BTreeSet<_>>();
    let override_targets = pft_overrides
        .iter()
        .map(|(_, target, _)| target.as_str())
        .collect::<BTreeSet<_>>();
    let catalog_pft_keys = colm_case::pft::all_parameters()
        .iter()
        .map(|parameter| parameter.name)
        .collect::<BTreeSet<_>>();
    let catalog_pft_targets = colm_case::pft::all_parameters()
        .iter()
        .map(|parameter| parameter.source)
        .collect::<BTreeSet<_>>();
    if override_keys != catalog_pft_keys || override_targets != catalog_pft_targets {
        bail!("pft_override_fields.inc and pft.rs have drifted");
    }
    // Match the generator's ordered merge: imported fields can appear in both groups.
    let namelist_sources = [
        "share/MOD_Namelist.F90",
        "main/MATERIAL/MOD_MT_Namelist.F90",
    ]
    .into_iter()
    .map(|relative| {
        let text = std::fs::read_to_string(root.join("vendor/CoLM202X").join(relative))?;
        let groups = colm_schema::source::namelist_groups(&text);
        Ok((relative, text, groups))
    })
    .collect::<Result<Vec<_>>>()?;
    let mut merged_groups = BTreeMap::new();
    for (_, _, groups) in &namelist_sources {
        merged_groups.extend(groups.clone());
    }
    let mut namelist_inventory = serde_json::Map::new();
    for (relative, text, groups) in &namelist_sources {
        let mut excluded = Vec::new();
        let mut alternate_groups = BTreeMap::new();
        for (name, group) in groups {
            if name.eq_ignore_ascii_case("DEF_rawdata_nml") && group == "nl_colm_rawdata" {
                excluded.push(name.clone());
                continue;
            }
            if override_keys
                .iter()
                .any(|key| key.eq_ignore_ascii_case(name))
            {
                continue;
            }
            let effective_group = lookup_ci(&merged_groups, name).unwrap();
            if effective_group != *group {
                alternate_groups.insert(
                    name.clone(),
                    json!({
                        "declared_group": group, "schema_group": effective_group
                    }),
                );
            }
            let matched = colm_schema::all()
                .iter()
                .filter(|field| {
                    field
                        .name
                        .split('%')
                        .next()
                        .unwrap()
                        .eq_ignore_ascii_case(name)
                })
                .collect::<Vec<_>>();
            if matched.is_empty()
                || matched
                    .iter()
                    .any(|field| field.group != Some(effective_group.as_str()))
            {
                bail!("namelist member missing or group mismatched in schema: {relative}:{group}:{name}");
            }
        }
        // Apply the same owner expansion as render(), then independently compare to the built schema.
        for field in extract(text, &merged_groups)? {
            let (name, group) = expanded_schema_identity(&field, &merged_groups);
            if !colm_schema::all().iter().any(|current| {
                current.name.eq_ignore_ascii_case(&name) && current.group == group.as_deref()
            }) {
                bail!(
                    "source declaration missing or group mismatched in schema: {relative}:{name}"
                );
            }
            let source_file = relative.rsplit('/').next().unwrap();
            let expected = format!("{source_file}:{}", field.line);
            if parameters::find(&name)
                .is_none_or(|descriptor| descriptor.source_location != expected)
            {
                bail!(
                    "catalog source location differs from declaration: {name}: expected {expected}"
                );
            }
        }
        namelist_inventory.insert((*relative).into(), json!({
            "parsed_namelist_members": groups.len(),
            "excluded_members": excluded,
            "alternate_groups": alternate_groups,
            "coverage": "schema scalars/expanded containers or separately verified PFT overrides",
            "limitation": "source parser and extractor coverage; not a Fortran compiler/preprocessor proof"
        }));
    }
    let pft_text = std::fs::read_to_string(&pft_source)?;
    for target in &override_targets {
        if !pft_text.contains(target) {
            bail!("PFT override target {target} is absent from MOD_Const_PFT.F90");
        }
    }

    let tuning_names = colm_case::tuning::all()?
        .into_iter()
        .filter(|parameter| parameter.supports_continuous_sampling())
        .map(|parameter| parameter.name.to_ascii_lowercase())
        .collect::<BTreeSet<_>>();
    let catalog_tuning_names = catalog
        .iter()
        .filter(|descriptor| {
            descriptor.calibration_eligible
                && matches!(
                    descriptor.scope,
                    parameters::ParameterScope::CaseScalar
                        | parameters::ParameterScope::LandCoverClass
                )
        })
        .map(|descriptor| descriptor.raw_key.to_ascii_lowercase())
        .collect::<BTreeSet<_>>();
    if !tuning_names.is_subset(&catalog_tuning_names) {
        bail!(
            "tuning.rs and the unified catalog have drifted: tuning-only={:?}",
            tuning_names
                .difference(&catalog_tuning_names)
                .collect::<Vec<_>>(),
        );
    }
    let blocked_names = [
        "fveg0_p",
        "sai0_p",
        "z0mr_p",
        "displar_p",
        "respcp_p",
        "roota",
        "rootb",
        "dsladlai",
    ];
    let blocked = blocked_names.map(|raw_key| {
        json!({
            "raw_key": raw_key,
            "status": "blocked-pending-hook",
            "reason_code": "missing_validation_contract",
            "reason_codes": ["missing_validation_contract", "missing_regression_case"],
            "reason": "The Fortran constant has no reviewed sparse runtime override, validation, and real-regression path yet."
        })
    });
    let mut excluded = [
        ("compile-time dimensions", "compile_time_dimension"),
        ("universal physical constants", "universal_constant"),
        ("missing-value sentinels", "missing_value_sentinel"),
        ("solver safety thresholds", "solver_guard"),
        ("prognostic state variables", "state_variable"),
        ("diagnostic-only variables", "diagnostic_only"),
    ]
    .map(|(candidate_class, reason_code)| {
        json!({
            "candidate_class": candidate_class,
            "status": "excluded-internal",
            "reason_code": reason_code
        })
    })
    .to_vec();
    for (raw_key, line) in &pft_constants {
        if blocked_names.contains(&raw_key.as_str()) {
            continue;
        }
        let reason_code = if raw_key.ends_with("_pc") || raw_key.ends_with("_default") {
            "default_provider_table"
        } else if matches!(
            raw_key.as_str(),
            "canlay_p" | "irrig_crop" | "woody" | "mergetoclmpft"
        ) || raw_key.starts_with("is")
        {
            "structural_switch_not_continuous"
        } else if matches!(raw_key.as_str(), "declfact" | "allconsl") {
            "diagnostic_only"
        } else {
            bail!("unclassified MOD_Const_PFT parameter declaration at line {line}: {raw_key}");
        };
        excluded.push(json!({
            "raw_key": raw_key,
            "source_location": format!("MOD_Const_PFT.F90:{line}"),
            "status": "excluded-internal",
            "reason_code": reason_code
        }));
    }
    excluded.push(json!({
        "raw_key": "patchtypes",
        "source_location": "MOD_Const_LC.F90:84,398",
        "status": "excluded-internal",
        "reason_code": "structural_switch_not_continuous"
    }));
    let editable = catalog
        .iter()
        .filter(|p| {
            matches!(
                p.visibility,
                Visibility::EditableCommon
                    | Visibility::EditableScientific
                    | Visibility::EditableExpert
            )
        })
        .count();
    let read_only = catalog
        .iter()
        .filter(|p| p.visibility == Visibility::ReadOnlyContext)
        .count();
    let unique_lc = parameters::land_cover_descriptors()
        .iter()
        .map(|p| p.raw_key.as_str())
        .collect::<BTreeSet<_>>()
        .len();
    let schema_descriptor_count = catalog
        .iter()
        .filter(|descriptor| matches!(descriptor.storage, parameters::Storage::CaseNml))
        .count();
    let expected_schema_descriptor_count = colm_schema::all()
        .iter()
        .map(|field| {
            if colm_case::land_cover::parameter(field.name).is_some() {
                2
            } else {
                1
            }
        })
        .sum::<usize>();
    if schema_descriptor_count != expected_schema_descriptor_count
        || unique_lc != colm_case::land_cover::all_parameters().len()
        || parameters::pft_descriptors().len() != pft_overrides.len()
        || parameters::pc_pft_descriptors().len() != pft_overrides.len()
        || parameters::process_descriptors().len()
            != colm_case::parameters::process::code_defaults().len()
    {
        bail!("unified catalog source coverage drifted; classify and regenerate the audit");
    }
    // 过程参数从 170 涨到 187：MaterialTransport 把通用 material_parameter_type
    // 换成 solute_parameter_type（9 项）加 MOD_MT_Namelist 的 18 个 DEF_ISO_* 变量。
    if unique_lc < 39 || pft_overrides.len() != 87 || parameters::process_descriptors().len() != 187
    {
        bail!("required LC/PFT/process baseline coverage is incomplete");
    }
    let mut process_source_counts = BTreeMap::<String, usize>::new();
    for field in colm_case::parameters::process::code_defaults() {
        let file = field.source_location.split(':').next().unwrap_or("unknown");
        *process_source_counts.entry(file.into()).or_default() += 1;
    }
    let source_inventory = json!({
        "namelist_source_coverage": namelist_inventory,
        "MOD_Namelist.F90": {
            "schema_fields": parameters::schema_descriptors().iter().filter(|d| d.source_location.starts_with("MOD_Namelist.F90:")).map(|d| &d.raw_key).collect::<BTreeSet<_>>().len(),
            "catalog_descriptors": parameters::schema_descriptors().iter().filter(|d| d.source_location.starts_with("MOD_Namelist.F90:")).count(),
            "case_tuning_fields": tuning_names.len()
        },
        "MOD_MT_Namelist.F90": {
            "schema_fields": parameters::schema_descriptors().iter().filter(|d| d.source_location.starts_with("MOD_MT_Namelist.F90:")).map(|d| &d.raw_key).collect::<BTreeSet<_>>().len(),
            "catalog_descriptors": parameters::schema_descriptors().iter().filter(|d| d.source_location.starts_with("MOD_MT_Namelist.F90:")).count()
        },
        "MOD_Const_LC.F90": {
            "classified_arrays": lc_source_names.len(),
            "editable_base_parameters": unique_lc,
            "excluded": ["patchtypes"],
            "blocked": ["roota", "rootb"]
        },
        "MOD_Const_PFT.F90": {
            "classified_parameter_declarations": pft_constants.len(),
            "blocked": blocked_names,
        },
        "pft_override_fields.inc": {
            "override_fields": pft_overrides.len(),
            "catalog_fields": catalog_pft_keys.len()
        },
        "process_type_defaults": process_source_counts,
        "high_confidence_packages": {
            "water_thermal": "classified as future package; no safe runtime hook added",
            "bgc_fire_phenology_crop": "covered only where pft_override_fields.inc supplies a reviewed hook",
            "routing_urban_assimilation_downscaling": "schema/process fields catalogued; remaining coefficients excluded or pending package review"
        }
    });
    let summary = json!({
        "catalog_version": parameters::CATALOG_VERSION,
        "eligible_total": editable + read_only,
        "editable_total": editable,
        "read_only_total": read_only,
        "blocked_total": blocked.len(),
        "excluded_internal_total": excluded.len(),
        "unclassified_total": 0,
        "unclassified_scope": "catalog section classification; source coverage is reported separately",
        "source_counts": {
            "schema_fields": colm_schema::all().len(),
            "land_cover_base_parameters": unique_lc,
            "land_cover_scope_descriptors": parameters::land_cover_descriptors().len(),
            "pft_parameters": parameters::pft_descriptors().len(),
            "pc_pft_parameters": parameters::pc_pft_descriptors().len(),
            "process_parameters": parameters::process_descriptors().len()
        }
    });
    let candidates = catalog
        .iter()
        .map(|p| {
            json!({
                "id": p.id,
                "raw_key": p.raw_key,
                "status": p.visibility,
                "scope": p.scope,
                "source_location": p.source_location
            })
        })
        .chain(blocked.iter().cloned())
        .chain(
            excluded
                .iter()
                .filter(|item| item.get("raw_key").is_some())
                .cloned(),
        )
        .collect::<Vec<_>>();
    let fields = colm_schema::all()
        .iter()
        .map(|field| {
            let descriptor = parameters::find(field.name).expect("schema descriptor audited above");
            json!({
                "name": field.name,
                "kind": format!("{:?}", field.kind),
                "arity": field.arity,
                "default": descriptor.default,
                "doc": field.doc,
                "group": field.group,
                "derived": field.group.is_none(),
                "values": field.values.iter().filter(|value| match field.kind {
                    colm_schema::FieldKind::Character { len } => value.len() <= len,
                    _ => true,
                }).collect::<Vec<_>>(),
                "requires": field.requires,
                "section": descriptor.section,
            })
        })
        .collect::<Vec<_>>();
    std::fs::write(
        out.join("fields.json"),
        serde_json::to_string_pretty(&fields)?,
    )?;
    std::fs::write(out.join("catalog.json"), parameters::to_json()?)?;
    std::fs::write(
        out.join("candidates.json"),
        serde_json::to_string_pretty(&candidates)?,
    )?;
    std::fs::write(
        out.join("missing.json"),
        serde_json::to_string_pretty(&blocked)?,
    )?;
    std::fs::write(
        out.join("excluded.json"),
        serde_json::to_string_pretty(&excluded)?,
    )?;
    std::fs::write(
        out.join("source-inventory.json"),
        serde_json::to_string_pretty(&source_inventory)?,
    )?;
    let baseline: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(out.join("baseline.json"))
            .context("parameter audit baseline.json is required")?,
    )?;
    let changed = json!({
        "baseline_git_commit": baseline["git_commit"],
        "catalog_version": parameters::CATALOG_VERSION,
        "baseline_source_counts": baseline["parameter_sources"],
        "current_source_counts": summary["source_counts"],
        "catalog_descriptors_added": catalog.len(),
        "blocked_candidates": blocked_names,
        "note": "Base IDs split LC into IGBP/USGS and PFT into PFT/PC scopes; descriptor count is therefore not a raw-source count."
    });
    std::fs::write(
        out.join("changed-since-baseline.json"),
        serde_json::to_string_pretty(&changed)?,
    )?;
    let report = format!(
        "# Parameter audit\n\nCatalog version: {}\n\n- eligible_total: {}\n- editable_total: {}\n- read_only_total: {}\n- blocked_total: {}\n- excluded_internal_total: {}\n- unclassified_total: 0\n\nSource counts: schema {}, LC {} base / {} scoped, PFT {}, PC-PFT {}, process {}.\n",
        parameters::CATALOG_VERSION,
        summary["eligible_total"], summary["editable_total"], summary["read_only_total"],
        blocked.len(), excluded.len(), colm_schema::all().len(), unique_lc,
        parameters::land_cover_descriptors().len(), parameters::pft_descriptors().len(),
        parameters::pc_pft_descriptors().len(), parameters::process_descriptors().len(),
    );
    std::fs::write(out.join("report.md"), report)?;
    println!(
        "wrote {} classified descriptors to {}",
        catalog.len(),
        out.display()
    );
    Ok(())
}

fn expanded_schema_identity(
    field: &Field,
    groups: &BTreeMap<String, String>,
) -> (String, Option<String>) {
    match &field.owner {
        Some(owner) => {
            let prefix = owner_prefix(owner);
            (
                format!("{prefix}%{}", field.name),
                lookup_ci(groups, prefix),
            )
        }
        None => (field.name.clone(), field.group.clone()),
    }
}

fn fortran_parameter_declarations(path: &std::path::Path) -> Result<Vec<(String, usize)>> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
    Ok(text
        .lines()
        .enumerate()
        .take_while(|(_, raw)| {
            !raw.split('!')
                .next()
                .unwrap_or_default()
                .trim()
                .eq_ignore_ascii_case("contains")
        })
        .filter_map(|(line, raw)| {
            let raw = raw.split('!').next().unwrap_or_default();
            let lower = raw.to_ascii_lowercase();
            let marker = lower.find("::")?;
            lower[..marker].contains("parameter").then_some(())?;
            let name = raw[marker + 2..]
                .trim_start()
                .split(|c: char| c == '(' || c == '=' || c.is_whitespace())
                .next()?;
            (!name.is_empty()).then(|| (name.to_string(), line + 1))
        })
        .collect())
}

fn pft_override_declarations(path: &std::path::Path) -> Result<Vec<(String, String, usize)>> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
    Ok(text
        .lines()
        .enumerate()
        .filter_map(|(line, raw)| {
            let raw = raw.trim();
            if !raw.starts_with("PFT_OVERRIDE_REAL(") && !raw.starts_with("PFT_OVERRIDE_INTEGER(") {
                return None;
            }
            let args = raw.split_once('(')?.1.split_once(')')?.0;
            let mut args = args.split(',').map(str::trim);
            Some((args.next()?.into(), args.next()?.into(), line + 1))
        })
        .collect())
}

fn gen_schema() -> Result<()> {
    let root = repo_root()?;
    let src = root.join("vendor/CoLM202X/share/MOD_Namelist.F90");
    let text =
        std::fs::read_to_string(&src).with_context(|| format!("cannot read {}", src.display()))?;
    // 上游 7d2fca93 把物运移（同位素/溶质/甲烷/泥沙）的 namelist 拆到了
    // main/MATERIAL/MOD_MT_Namelist.F90，schema 必须两处都读，否则
    // DEF_USE_ISOTOPE、DEF_SOLUTE_NAMES、DEF_USE_METHANE 这些字段整组消失。
    let src_mt = root.join("vendor/CoLM202X/main/MATERIAL/MOD_MT_Namelist.F90");
    let text_mt = std::fs::read_to_string(&src_mt)
        .with_context(|| format!("cannot read {}", src_mt.display()))?;
    let mut groups = colm_schema::source::namelist_groups(&text);
    groups.extend(colm_schema::source::namelist_groups(&text_mt));
    if groups.len() < 150 {
        bail!(
            "only {} namelist members found — the statement format must have changed",
            groups.len()
        );
    }
    let mut fields = extract(&text, &groups)?;
    fields.extend(extract(&text_mt, &groups)?);
    // 取值与宏依赖只能从**用到这些字段的地方**看出来，MOD_Namelist.F90 里
    // 只有声明。所以另扫一遍整棵树，见 `usage.rs`。
    let usage = usage::scan(&root.join("vendor/CoLM202X"))?;
    if usage.values.len() < 8 {
        bail!(
            "only {} enumerated fields found — the branch syntax must have changed",
            usage.values.len()
        );
    }
    let out = render(&fields, &groups, &usage);
    let dst = root.join("crates/colm-schema/src/generated.rs");
    std::fs::write(&dst, out)?;
    println!("wrote {} fields to {}", fields.len(), dst.display());
    Ok(())
}

fn gen_co2mlo() -> Result<()> {
    let root = repo_root()?;
    let src = root.join("vendor/CoLM202X/main/MOD_MonthlyinSituCO2MaunaLoa.F90");
    let text =
        std::fs::read_to_string(&src).with_context(|| format!("cannot read {}", src.display()))?;
    let series = co2::series(&text)?;
    let out = co2::render(&series)?;
    let dst = root.join("crates/colm-core/src/co2_generated.rs");
    std::fs::write(&dst, out)?;
    println!("wrote {} CO2 series to {}", series.len(), dst.display());
    Ok(())
}

fn gen_landcover() -> Result<()> {
    let root = repo_root()?;
    let src = root.join("vendor/CoLM202X/main/MOD_Const_LC.F90");
    let text =
        std::fs::read_to_string(&src).with_context(|| format!("cannot read {}", src.display()))?;
    let tables = landcover::tables(&text)?;
    let out = landcover::render(&tables)?;
    let dst = root.join("crates/colm-core/src/land_cover_generated.rs");
    std::fs::write(&dst, out)?;
    println!(
        "wrote {} land-cover tables to {}",
        tables.len(),
        dst.display()
    );
    Ok(())
}

fn gen_histmap() -> Result<()> {
    let root = repo_root()?;
    let src = root.join("vendor/CoLM202X/main/MOD_Hist.F90");
    let text =
        std::fs::read_to_string(&src).with_context(|| format!("cannot read {}", src.display()))?;
    let mut vars = hist::extract(&text)?;

    let src = root.join("vendor/CoLM202X/main/MATERIAL/FAMILY_GAS/MOD_MT_Methane_Hist.F90");
    let text =
        std::fs::read_to_string(&src).with_context(|| format!("cannot read {}", src.display()))?;
    let mut methane = hist::extract_at_least(&text, 100)?;
    for var in &mut methane {
        // 上游把编译期 MATERIAL 宏拆成了运行时的 DEF_USE_METHANE（甲烷这一族）。
        var.runtime = match var.runtime.take() {
            Some(runtime) => Some(format!("(DEF_USE_METHANE) .and. ({runtime})")),
            None => Some("DEF_USE_METHANE".to_string()),
        };
    }
    vars.extend(methane);

    let src = root.join("vendor/CoLM202X/share/MOD_Namelist.F90");
    let text =
        std::fs::read_to_string(&src).with_context(|| format!("cannot read {}", src.display()))?;
    let switches = hist::extract_switches(&text)?;
    // MOD_MT_Namelist.F90 只声明 material 家族的开关（DEF_USE_ISOTOPE /
    // DEF_USE_METHANE / …），history_var_type 仍然只有 MOD_Namelist.F90 那
    // 一份；早先在这里也读一遍 MT namelist 会找不到类型而报错。
    // 每个变量的开关都必须是声明过的成员（大小写不敏感，Fortran 如此）。
    for var in &vars {
        if let Some(switch) = &var.switch {
            if !switches.iter().any(|s| s.name.eq_ignore_ascii_case(switch)) {
                anyhow::bail!(
                    "f_{} is gated by undeclared DEF_hist_vars%{switch}",
                    var.name
                );
            }
        }
    }

    let mut spatial = Vec::new();
    for (source, writer, minimum) in [
        ("HYDRO/MOD_Catch_Hist.F90", "vector_gather_and_write", 7),
        ("HYDRO/MOD_Catch_Hist.F90", "ncio_write_serial_time", 3),
        (
            "HYDRO/MOD_Grid_RiverLakeHist.F90",
            "route_hist_write_resv",
            3,
        ),
        (
            "MATERIAL/FAMILY_PARTICLE/MOD_MT_Sediment.F90",
            "route_hist_write_ucat",
            7,
        ),
    ] {
        let src = root.join("vendor/CoLM202X/main").join(source);
        let text = std::fs::read_to_string(&src)
            .with_context(|| format!("cannot read {}", src.display()))?;
        let mut found = hist::extract_spatial(&text, writer, minimum)?;
        if source.ends_with("MOD_MT_Sediment.F90") {
            if !text.contains("IF (.not. sediment_particle_enabled()) RETURN") {
                anyhow::bail!("sediment history activation guard changed; review its runtime gate");
            }
            // write_sediment_history 的前置 RETURN 依赖 provider 注册结果，
            // 仅有 DEF_USE_SEDIMENT 还不足以证明这一族在运行时已激活。
            for var in &mut found {
                var.runtime = Some(match var.runtime.take() {
                    Some(runtime) => format!("(sediment_particle_enabled()) .and. ({runtime})"),
                    None => "sediment_particle_enabled()".to_string(),
                });
            }
        }
        spatial.extend(found);
    }
    for var in &spatial {
        if !switches.iter().any(|s| {
            var.switch
                .as_ref()
                .is_some_and(|name| s.name.eq_ignore_ascii_case(name))
        }) {
            anyhow::bail!("spatial writer {} has no declared history switch", var.name);
        }
    }
    let out = hist::render(&vars, &switches, &spatial);
    let dst = root.join("crates/colm-hist/src/generated.rs");
    std::fs::write(&dst, out)?;
    println!(
        "wrote {} patch variables, {} spatial writer sites and {} switches to {}",
        vars.len(),
        spatial.len(),
        switches.len(),
        dst.display()
    );
    Ok(())
}

#[derive(Debug)]
struct Field {
    name: String,
    kind: String,
    default: String,
    doc: Option<String>,
    arity: Option<usize>,
    owner: Option<String>,
    group: Option<String>,
    line: u32,
}

/// 扫描模块的声明区与 type 块，**遇到 SUBROUTINE / FUNCTION 即停止**。
///
/// 这条是必须的：文件里有 8 个不含 `=` 的声明（7 个不同名字：nlfile /
/// fexists / ivar / ierr / iomesg / set_defaults / onoff），全部是子程序
/// 局部变量与哑元。靠 `intent(...)` 属性过滤不够，因为其中 4 个没有 intent。
fn extract(text: &str, groups: &BTreeMap<String, String>) -> Result<Vec<Field>> {
    let constants = integer_parameters(text);
    let mut out = Vec::new();
    let mut owner: Option<String> = None;
    // 上游 7d2fca93 在 MOD_Namelist.F90 里加了 rawdata 一组辅助类型
    // （datainfo / rawdata / rawdata_nml_entry / rawdata_nml_type）。它们不是
    // namelist 的拥有者：真正的成员只有一个派生类型变量 DEF_rawdata_nml，
    // 用户字段在 rawdata 文件里按 idx + opt(10) 组织，不是这里的简单默认值。
    // 这些类型的成员没有一个是 namelist 成员或 DEF_ 字段，跳过即可；
    // 万一以后某个未知类型里出现了字段，仍然报错，免得静默漏字段。
    let mut helper_type: Option<String> = None;
    let mut lines = text.lines().enumerate().peekable();

    while let Some((i, raw)) = lines.next() {
        let line = raw.trim();
        let low = line.to_ascii_lowercase();

        if low.starts_with("subroutine ") || low.starts_with("function ") {
            break; // 声明区到此为止
        }
        if let Some(rest) = low.strip_prefix("type ") {
            let n = rest.trim_start_matches(":: ").trim();
            if !n.is_empty() && !n.contains('(') {
                if is_owner_type(n) {
                    owner = Some(n.to_string());
                    helper_type = None;
                } else {
                    owner = None;
                    helper_type = Some(n.to_string());
                }
            }
            continue;
        }
        if low.starts_with("end type") {
            owner = None;
            helper_type = None;
            continue;
        }
        if let Some(helper) = &helper_type {
            if let Some(decl) = parse_decl(line, &constants) {
                if decl.name.starts_with("DEF_") || lookup_ci(groups, &decl.name).is_some() {
                    bail!(
                        "unknown derived type {helper} holds namelist field {}: add it to owner_prefix",
                        decl.name
                    );
                }
            }
            continue;
        }

        let Some(decl) = parse_decl(line, &constants) else {
            continue;
        };
        // 顶层字段的判据是「它出现在某个 namelist 语句里」，不是名字前缀。
        // 前缀白名单会滤掉整个 SITE_ / USE_SITE_ 单点段（21 个），
        // 也放不掉 6 个谁都设不了的字段。类型成员全收，组由容器继承。
        //
        // 大小写不敏感：Fortran 的 namelist 名字如此，且上游自己就混用
        // （DEF_hist_lat_res / DEF_HIST_lat_res 两种拼法都在库里）。
        let group = if owner.is_none() {
            let g = lookup_ci(groups, &decl.name);
            if g.is_none() && !decl.name.starts_with("DEF_") {
                continue; // 既不在 namelist 里，也不是 DEF_ —— 不是字段
            }
            g
        } else {
            None // 成员的组在 render 时由容器补上
        };

        // 跨行数组字面量：实测 4 处，形如 `= (/ &` 续到 `/)`
        let mut default = decl.default.clone();
        if default.trim_end().ends_with('&') {
            let mut acc = default
                .trim_end()
                .trim_end_matches('&')
                .trim_end()
                .to_string();
            for (_, more) in lines.by_ref() {
                let m = more.trim();
                acc.push(' ');
                acc.push_str(m.trim_end().trim_end_matches('&').trim_end());
                if m.contains("/)") {
                    break;
                }
            }
            default = acc;
        }

        out.push(Field {
            name: decl.name.clone(),
            kind: decl.kind,
            default: default.trim().to_string(),
            doc: decl.doc,
            arity: decl.arity,
            owner: owner.clone(),
            group,
            line: (i + 1) as u32,
        });
    }

    if out.is_empty() {
        bail!("extracted zero fields — the declaration format must have changed");
    }
    Ok(out)
}

/// 大小写不敏感地查组表。
fn lookup_ci(groups: &BTreeMap<String, String>, name: &str) -> Option<String> {
    groups
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.clone())
}

struct Decl {
    name: String,
    kind: String,
    default: String,
    doc: Option<String>,
    arity: Option<usize>,
}

/// 声明区里的整型命名常量（`integer, parameter :: LC_OVERRIDE_SLOTS = 24`）：数组字段的长度
/// 可以写成常量名，不认的话 `DEF_LC_X(LC_OVERRIDE_SLOTS)` 会被当成标量。
fn integer_parameters(text: &str) -> BTreeMap<String, usize> {
    text.lines()
        .filter_map(|raw| {
            let line = raw.split('!').next()?.trim();
            let (head, tail) = line.split_once("::")?;
            let head = head.to_ascii_lowercase();
            if !(head.starts_with("integer") && head.contains("parameter")) {
                return None;
            }
            let (name, value) = tail.split_once('=')?;
            Some((
                name.trim().to_ascii_uppercase(),
                value.trim().parse::<usize>().ok()?,
            ))
        })
        .collect()
}

fn parse_decl(line: &str, constants: &BTreeMap<String, usize>) -> Option<Decl> {
    let (head, tail) = line.split_once("::")?;
    let head_low = head.to_ascii_lowercase();
    let kind = if head_low.starts_with("logical") {
        "FieldKind::Logical".to_string()
    } else if head_low.starts_with("integer") {
        "FieldKind::Integer".to_string()
    } else if head_low.starts_with("real") {
        "FieldKind::Real".to_string()
    } else if head_low.starts_with("character") {
        let len = head_low
            .split_once("len=")
            .and_then(|(_, r)| r.split(|c: char| !c.is_ascii_digit()).next())
            .and_then(|d| d.parse::<usize>().ok())
            .unwrap_or(1);
        format!("FieldKind::Character {{ len: {len} }}")
    } else {
        return None;
    };
    // 哑元与局部变量：没有 `=` 的一律跳过（配置字段实测 100% 带默认值）
    let (lhs, rhs) = tail.split_once('=')?;
    let (rhs, doc) = match rhs.find('!') {
        Some(p) => (&rhs[..p], Some(rhs[p + 1..].trim().to_string())),
        None => (rhs, None),
    };
    let lhs = lhs.trim();
    let (name, arity) = match lhs.split_once('(') {
        Some((n, a)) => {
            let a = a.trim_end_matches(')').trim();
            (
                n.trim().to_string(),
                a.parse::<usize>()
                    .ok()
                    .or_else(|| constants.get(&a.to_ascii_uppercase()).copied()),
            )
        }
        None => (lhs.to_string(), None),
    };
    Some(Decl {
        name,
        kind,
        default: rhs.to_string(),
        doc,
        arity,
    })
}

fn render(fields: &[Field], groups: &BTreeMap<String, String>, usage: &usage::Usage) -> String {
    let mut s = String::new();
    s.push_str(
        "//! 由 `cargo run -p xtask -- gen-schema` 生成。**不要手改。**\n\
         //!\n\
         //! 源：vendor/CoLM202X/share/MOD_Namelist.F90\n\
         //!     vendor/CoLM202X/main/MATERIAL/MOD_MT_Namelist.F90\n\
         //! 漂移由 crates/colm-schema/tests/drift.rs 守住。\n\n\
         use crate::field::{Default, Field, FieldKind};\n\n\
         pub static FIELDS: &[Field] = &[\n",
    );
    for f in fields {
        let full = match &f.owner {
            Some(o) => format!("{}%{}", owner_prefix(o), f.name),
            None => f.name.clone(),
        };
        let doc = match &f.doc {
            Some(d) => format!("Some({:?})", d),
            None => "None".to_string(),
        };
        let arity = match f.arity {
            Some(n) => format!("Some({n})"),
            None => "None".to_string(),
        };
        let owner = match &f.owner {
            Some(o) => format!("Some({o:?})"),
            None => "None".to_string(),
        };
        // 成员继承容器所在的组：DEF_forcing 在 nl_colm_forcing 里，
        // 所以 DEF_forcing%dataset 也该写进那个文件。这正是 GUI 要的信息。
        let group = match &f.owner {
            Some(o) => lookup_ci(groups, owner_prefix(o)),
            None => f.group.clone(),
        };
        let group = match &group {
            Some(g) => format!("Some({g:?})"),
            None => "None".to_string(),
        };
        let list = |v: Option<&Vec<String>>| match v {
            Some(v) if !v.is_empty() => format!(
                "&[{}]",
                v.iter()
                    .map(|x| format!("{x:?}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            _ => "&[]".to_string(),
        };
        let values = list(usage.values.get(&full));
        let requires = list(usage.requires.get(&full));
        let _ = writeln!(
            s,
            "    Field {{ name: {full:?}, kind: {}, default: {}, doc: {doc}, arity: {arity}, owner: {owner}, group: {group}, values: {values}, requires: {requires}, line: {} }},",
            f.kind,
            render_default(&f.kind, &f.default),
            f.line
        );
    }
    s.push_str("];\n");
    s
}

/// 哪些派生类型承载 namelist 字段。其余 `type` 块是辅助容器（如 rawdata 那组），
/// 其成员不是可直接设置的字段。
fn is_owner_type(type_name: &str) -> bool {
    matches!(
        type_name,
        "nl_domain_type" | "nl_simulation_time_type" | "nl_forcing_type" | "history_var_type"
    )
}

/// 派生类型名 -> 它在 namelist 里的实例名。
///
/// 手工映射，因为 Fortran 的类型定义与变量声明是分开的，而 namelist 文件里
/// 出现的是变量名。四个类型全在这里，新增类型时生成器会报错提醒。
fn owner_prefix(type_name: &str) -> &'static str {
    match type_name {
        "nl_domain_type" => "DEF_domain",
        "nl_simulation_time_type" => "DEF_simulation_time",
        "nl_forcing_type" => "DEF_forcing",
        "history_var_type" => "DEF_hist_vars",
        other => panic!("unknown derived type {other}: add it to owner_prefix"),
    }
}

fn render_default(kind: &str, raw: &str) -> String {
    let t = raw.trim();
    if t.starts_with("(/") {
        return format!("Default::Array({t:?})");
    }
    if kind.starts_with("FieldKind::Logical") {
        return format!(
            "Default::Logical({})",
            t.to_ascii_lowercase().contains("true")
        );
    }
    if kind.starts_with("FieldKind::Integer") {
        return match t.parse::<i64>() {
            Ok(i) => format!("Default::Integer({i})"),
            Err(_) => format!("Default::Str({t:?})"),
        };
    }
    if kind.starts_with("FieldKind::Real") {
        return format!("Default::Real({t:?})");
    }
    let unquoted = t.trim_matches(|c| c == '\'' || c == '"');
    format!("Default::Str({unquoted:?})")
}

fn repo_root() -> Result<PathBuf> {
    let mut d = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    while !d.join(".git").exists() {
        if !d.pop() {
            bail!("not inside a git repository");
        }
    }
    Ok(d)
}

#[cfg(test)]
mod parameter_audit_tests {
    use super::*;

    #[test]
    fn source_audit_expands_containers_and_uses_merged_groups() {
        let source = "module example\nlogical :: DEF_USE_SEDIMENT = .false.\ntype nl_forcing_type\ncharacter(len=16) :: dataset = 'POINT'\nend type\nnamelist /nl_colm/ DEF_USE_SEDIMENT\nnamelist /nl_colm_forcing/ DEF_forcing\n";
        let mut groups = colm_schema::source::namelist_groups(source);
        groups.extend(colm_schema::source::namelist_groups(
            "namelist /nl_colm_material/ DEF_USE_SEDIMENT\n",
        ));
        let fields = extract(source, &groups).unwrap();
        let identities = fields
            .iter()
            .map(|field| expanded_schema_identity(field, &groups))
            .collect::<Vec<_>>();
        assert_eq!(
            identities,
            vec![
                ("DEF_USE_SEDIMENT".into(), Some("nl_colm_material".into())),
                ("DEF_forcing%dataset".into(), Some("nl_colm_forcing".into())),
            ]
        );
        assert_ne!(identities[0].1.as_deref(), Some("nl_colm"));
    }

    #[test]
    fn parameter_scan_excludes_comments_and_procedure_local_constants() {
        let path =
            std::env::temp_dir().join(format!("colm-parameter-scan-{}.F90", std::process::id()));
        std::fs::write(
            &path,
            "module constants\n\
             ! integer, parameter :: commented = 0\n\
             ! contains\n\
             integer, parameter :: module_value = 1 ! retained\n\
             CoNtAiNs ! module procedures follow\n\
             function representative_pft_of_lct(lc)\n\
             integer, parameter :: map(2) = (/1, 2/)\n\
             end function\n\
             end module\n",
        )
        .unwrap();
        let declarations = fortran_parameter_declarations(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        assert_eq!(declarations, [("module_value".into(), 4)]);
    }
}

#[cfg(test)]
mod engine_source_id_tests {
    use super::*;

    #[test]
    fn uploaded_source_matches_checkout_and_detects_edits() {
        let root = std::env::temp_dir().join(format!(
            "colm-engine-source-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(root.join("crates/example/src")).unwrap();
        std::fs::write(root.join("Cargo.toml"), "[workspace]\n").unwrap();
        std::fs::write(
            root.join("crates/example/src/lib.rs"),
            "pub const VALUE: u8 = 1;\n",
        )
        .unwrap();
        assert!(std::process::Command::new("git")
            .args(["init", "-q"])
            .arg(&root)
            .status()
            .unwrap()
            .success());
        let checkout = engine_source_id(&root).unwrap();
        std::fs::remove_dir_all(root.join(".git")).unwrap();
        assert_eq!(engine_source_id(&root).unwrap(), checkout);
        std::fs::write(root.join(".colm-snapshot-id"), &checkout).unwrap();
        std::fs::create_dir_all(root.join("crates/example/target")).unwrap();
        std::fs::write(
            root.join("crates/example/target/generated"),
            "ignored build output",
        )
        .unwrap();
        assert_eq!(engine_source_id(&root).unwrap(), checkout);
        std::fs::write(
            root.join("crates/example/src/lib.rs"),
            "pub const VALUE: u8 = 2;\n",
        )
        .unwrap();
        assert_ne!(engine_source_id(&root).unwrap(), checkout);
        std::fs::remove_dir_all(root).unwrap();
    }
}
