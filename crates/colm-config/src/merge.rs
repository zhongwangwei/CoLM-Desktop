//! YAML loading, `extends` inheritance resolution, deep merge, and dotted override application.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{bail, ensure, Context, Result};
use serde_json::{Map, Value as JsonValue};

use crate::schema::ColmConfig;

const MAX_EXTENDS_DEPTH: usize = 16;

/// Parsed configuration retaining both the resolved canonical JSON tree (for experiment overrides)
/// and the typed [`ColmConfig`].
#[derive(Debug, Clone)]
pub struct LoadedConfig {
    pub source_path: Option<PathBuf>,
    pub raw: JsonValue,
    pub config: ColmConfig,
}

impl LoadedConfig {
    /// Materialize a typed [`ColmConfig`] by applying experiment overrides on top of the base tree.
    pub fn materialize_overrides(
        &self,
        overrides: &BTreeMap<String, JsonValue>,
    ) -> Result<(JsonValue, ColmConfig)> {
        let merged = apply_overrides(&self.raw, overrides)?;
        let cfg: ColmConfig = serde_json::from_value(merged.clone())
            .context("experiment overrides produced an invalid CoLM YAML configuration")?;
        Ok((merged, cfg))
    }
}

/// Load a YAML configuration file, recursively resolving any `extends:` base files.
pub fn load_config(path: &Path) -> Result<LoadedConfig> {
    let raw = load_yaml_value_with_extends(path)?;
    let config: ColmConfig = serde_json::from_value(raw.clone())
        .with_context(|| format!("invalid CoLM YAML schema in {}", path.display()))?;
    Ok(LoadedConfig {
        source_path: Some(path.to_path_buf()),
        raw,
        config,
    })
}

/// Parse a standalone YAML string (no `extends` resolution).
pub fn parse_config_str(yaml: &str) -> Result<LoadedConfig> {
    let mut raw: JsonValue =
        serde_yaml_ng::from_str(yaml).context("cannot parse YAML configuration")?;
    ensure!(
        raw.is_object(),
        "top-level YAML configuration must be a mapping"
    );
    if let Some(obj) = raw.as_object_mut() {
        ensure!(
            !obj.contains_key("extends"),
            "`extends` requires loading from a file path"
        );
    }
    let config: ColmConfig =
        serde_json::from_value(raw.clone()).context("invalid CoLM YAML schema")?;
    Ok(LoadedConfig {
        source_path: None,
        raw,
        config,
    })
}

/// Parse a YAML file and recursively resolve `extends` relative to each file's parent directory.
pub fn load_yaml_value_with_extends(path: &Path) -> Result<JsonValue> {
    let mut stack = BTreeSet::new();
    load_recursive(path, 0, &mut stack)
}

fn load_recursive(path: &Path, depth: usize, stack: &mut BTreeSet<PathBuf>) -> Result<JsonValue> {
    ensure!(
        depth <= MAX_EXTENDS_DEPTH,
        "`extends` nesting exceeds maximum depth of {MAX_EXTENDS_DEPTH}"
    );
    let canonical = std::fs::canonicalize(path)
        .with_context(|| format!("cannot find YAML config file {}", path.display()))?;
    ensure!(
        stack.insert(canonical.clone()),
        "cyclic `extends` detected involving {}",
        canonical.display()
    );

    let text = std::fs::read_to_string(&canonical)
        .with_context(|| format!("cannot read YAML config file {}", canonical.display()))?;
    let mut current: JsonValue = serde_yaml_ng::from_str(&text)
        .with_context(|| format!("cannot parse YAML in {}", canonical.display()))?;
    ensure!(
        current.is_object(),
        "YAML config {} must have a mapping at the top level",
        canonical.display()
    );

    let parent_dir = canonical.parent().unwrap_or_else(|| Path::new("."));
    let extends = current
        .as_object_mut()
        .and_then(|obj| obj.remove("extends"));

    let mut merged = JsonValue::Object(Map::new());
    if let Some(ext_val) = extends {
        let base_paths: Vec<String> = match ext_val {
            JsonValue::String(s) => vec![s],
            JsonValue::Array(items) => items
                .into_iter()
                .map(|item| match item {
                    JsonValue::String(s) => Ok(s),
                    other => bail!("`extends` entries must be string paths, got {other}"),
                })
                .collect::<Result<Vec<_>>>()?,
            JsonValue::Null => Vec::new(),
            other => bail!("`extends` must be a string path or list of paths, got {other}"),
        };
        for rel in base_paths {
            let p = Path::new(&rel);
            let target = if p.is_absolute() {
                p.to_path_buf()
            } else {
                parent_dir.join(p)
            };
            let base_val = load_recursive(&target, depth + 1, stack)?;
            deep_merge(&mut merged, base_val);
        }
    }

    deep_merge(&mut merged, current);
    stack.remove(&canonical);
    Ok(merged)
}

/// Deep-merge `overlay` onto `base`: objects merge recursively; arrays and scalars replace.
pub fn deep_merge(base: &mut JsonValue, overlay: JsonValue) {
    match (base, overlay) {
        (JsonValue::Object(base_map), JsonValue::Object(overlay_map)) => {
            for (key, value) in overlay_map {
                match base_map.get_mut(&key) {
                    Some(existing) => deep_merge(existing, value),
                    None => {
                        base_map.insert(key, value);
                    }
                }
            }
        }
        (base_slot, overlay_val) => {
            *base_slot = overlay_val;
        }
    }
}

/// Apply experiment overrides onto a base JSON tree. Supports both dotted keys
/// (e.g. `"modules.cdr.erw.application.rate_t_ha": 50.0`) and nested mappings.
pub fn apply_overrides(
    base: &JsonValue,
    overrides: &BTreeMap<String, JsonValue>,
) -> Result<JsonValue> {
    let mut out = base.clone();
    for (path, value) in overrides {
        let trimmed = path.trim();
        ensure!(!trimmed.is_empty(), "override key must not be empty");
        let segments: Vec<&str> = trimmed.split('.').collect();
        ensure!(
            segments.iter().all(|s| !s.is_empty()),
            "override key {path:?} contains an empty path segment"
        );
        insert_path(&mut out, &segments, value.clone())?;
    }
    Ok(out)
}

fn insert_path(root: &mut JsonValue, segments: &[&str], value: JsonValue) -> Result<()> {
    let mut cursor = root;
    for seg in &segments[..segments.len() - 1] {
        let obj = cursor.as_object_mut().ok_or_else(|| {
            anyhow::anyhow!(
                "cannot descend into non-mapping segment {seg:?} while applying override {:?}",
                segments.join(".")
            )
        })?;
        cursor = obj
            .entry((*seg).to_owned())
            .or_insert_with(|| JsonValue::Object(Map::new()));
        if !cursor.is_object() {
            bail!(
                "override {:?} tries to traverse non-mapping field {seg:?}",
                segments.join(".")
            );
        }
    }
    let leaf = segments[segments.len() - 1];
    let obj = cursor.as_object_mut().ok_or_else(|| {
        anyhow::anyhow!(
            "cannot assign override {:?} into non-mapping parent",
            segments.join(".")
        )
    })?;
    match obj.get_mut(leaf) {
        Some(existing) if existing.is_object() && value.is_object() => {
            deep_merge(existing, value);
        }
        _ => {
            obj.insert(leaf.to_owned(), value);
        }
    }
    Ok(())
}
