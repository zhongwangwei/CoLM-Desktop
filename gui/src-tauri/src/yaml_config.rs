//! Tauri IPC commands for OpenBench-style unified YAML config import/export/validation.

use std::path::{Path, PathBuf};

use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct ExportYamlResult {
    pub cancelled: bool,
    pub path: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ImportYamlResult {
    pub cancelled: bool,
    pub yaml_path: Option<String>,
    pub root: Option<String>,
    pub cases: Vec<String>,
    pub scripts: Vec<String>,
    pub warnings: Vec<String>,
    pub first_case_dir: Option<String>,
}

#[tauri::command]
pub async fn export_case_yaml(case_dir: String) -> Result<ExportYamlResult, String> {
    let dir = PathBuf::from(&case_dir);
    let suggested = format!(
        "{}.yaml",
        dir.file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("colm")
    );
    let yaml_text = tauri::async_runtime::spawn_blocking(move || {
        colm_config::export_case(&dir).map_err(|e| format!("{e:#}"))
    })
    .await
    .map_err(|e| e.to_string())??;

    save_yaml(suggested, yaml_text).await
}

async fn save_yaml(suggested: String, yaml_text: String) -> Result<ExportYamlResult, String> {
    let target = rfd::AsyncFileDialog::new()
        .set_file_name(suggested)
        .add_filter("YAML", &["yaml", "yml"])
        .save_file()
        .await
        .map(|h| h.path().to_path_buf());
    let Some(path) = target else {
        return Ok(ExportYamlResult {
            cancelled: true,
            path: None,
        });
    };

    let write_path = path.clone();
    tauri::async_runtime::spawn_blocking(move || {
        crate::sidecar::with_case_writes(&[&write_path], || {
            crate::config::write_export_text_atomic(&write_path, yaml_text)
        })
    })
    .await
    .map_err(|e| e.to_string())??;

    Ok(ExportYamlResult {
        cancelled: false,
        path: Some(path.to_string_lossy().to_string()),
    })
}

#[tauri::command]
pub async fn import_yaml_config() -> Result<ImportYamlResult, String> {
    let selected = rfd::AsyncFileDialog::new()
        .add_filter("YAML", &["yaml", "yml"])
        .pick_file()
        .await
        .map(|h| h.path().to_path_buf());
    let Some(path) = selected else {
        return Ok(ImportYamlResult {
            cancelled: true,
            yaml_path: None,
            root: None,
            cases: Vec::new(),
            scripts: Vec::new(),
            warnings: Vec::new(),
            first_case_dir: None,
        });
    };

    let path_str = path.to_string_lossy().to_string();
    let load_path = path.clone();

    let (loaded, report) = tauri::async_runtime::spawn_blocking(move || {
        let loaded = colm_config::load_config(&load_path).map_err(|e| format!("{e:#}"))?;
        let report = colm_config::validate_config(&loaded, false);
        Ok::<_, String>((loaded, report))
    })
    .await
    .map_err(|e| e.to_string())??;

    if !report.ok {
        return Err(format!(
            "YAML 校验失败（{} 个错误）：{}",
            report.errors.len(),
            report.errors.join("；")
        ));
    }

    let default_root = resolve_default_root(&loaded.config.paths.root, &path);
    let effective_out = if needs_local_output_folder_picker(
        &default_root,
        loaded.config.execution.host.is_some(),
    ) {
        match rfd::AsyncFileDialog::new()
            .set_title("选择 YAML 本地渲染输出目录")
            .pick_folder()
            .await
            .map(|h| h.path().to_path_buf())
        {
            Some(picked) => Some(picked),
            None => {
                return Ok(ImportYamlResult {
                    cancelled: true,
                    yaml_path: None,
                    root: None,
                    cases: Vec::new(),
                    scripts: Vec::new(),
                    warnings: Vec::new(),
                    first_case_dir: None,
                });
            }
        }
    } else {
        None
    };

    let rendered = render_import(loaded, effective_out).await?;
    let first_case_dir = rendered
        .cases
        .first()
        .map(|c| c.dir.to_string_lossy().to_string());
    Ok(ImportYamlResult {
        cancelled: false,
        yaml_path: Some(path_str),
        root: Some(rendered.root.to_string_lossy().to_string()),
        cases: rendered
            .cases
            .iter()
            .map(|c| c.dir.to_string_lossy().to_string())
            .collect(),
        scripts: rendered
            .scripts
            .iter()
            .map(|s| s.to_string_lossy().to_string())
            .collect(),
        warnings: report.warnings,
        first_case_dir,
    })
}

fn prepare_point_inputs(loaded: &mut colm_config::LoadedConfig) -> Result<(), String> {
    colm_config::render::prepare_point_inputs(loaded, |site, met, engine, mapping| {
        let mut args = vec![
            "config".into(),
            "point-inputs".into(),
            "--engine".into(),
            engine.as_str().into(),
        ];
        for (key, path) in [("--site", site), ("--met", met)] {
            if let Some(path) = path {
                args.extend([key.to_owned(), path.to_owned()]);
            }
        }
        if let Some(names) = mapping {
            args.extend([
                "--vnames-json".into(),
                serde_json::to_string(names).map_err(|e| e.to_string())?,
            ]);
        }
        let json = crate::sidecar::capture(&args)?;
        serde_json::from_str(&json).map_err(|e| format!("colm-cli config point-inputs: {e}"))
    })
    .map_err(|e| format!("{e:#}"))
}

pub(crate) async fn render_import(
    mut loaded: colm_config::LoadedConfig,
    out: Option<PathBuf>,
) -> Result<colm_config::RenderResult, String> {
    // Finish NetCDF probes before taking the locks shared with saves and run launches.
    let (loaded, out, targets) = tauri::async_runtime::spawn_blocking(move || {
        prepare_point_inputs(&mut loaded)?;
        let targets =
            colm_config::case_directories(&loaded, out.as_deref()).map_err(|e| format!("{e:#}"))?;
        Ok::<_, String>((loaded, out, targets))
    })
    .await
    .map_err(|e| e.to_string())??;
    let dirs: Vec<_> = targets
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    crate::remote_cases::with_case_sync_locks(&dirs, async move {
        tauri::async_runtime::spawn_blocking(move || {
            let paths: Vec<_> = targets.iter().map(PathBuf::as_path).collect();
            crate::sidecar::with_case_writes(&paths, || {
                colm_config::render_project(&loaded, out.as_deref()).map_err(|e| format!("{e:#}"))
            })
        })
        .await
        .map_err(|e| e.to_string())?
    })
    .await
}

fn resolve_default_root(paths_root: &str, yaml_path: &Path) -> PathBuf {
    let candidate = PathBuf::from(paths_root);
    if candidate.is_relative() {
        yaml_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map_or(candidate.clone(), |base| base.join(candidate))
    } else {
        candidate
    }
}

fn needs_local_output_folder_picker(target_root: &Path, has_remote_host: bool) -> bool {
    if has_remote_host {
        return true;
    }
    let mut cursor = target_root;
    while !cursor.exists() {
        match cursor.parent() {
            Some(parent) if parent != cursor => cursor = parent,
            _ => return true,
        }
    }
    // Mode bits alone cannot tell whether this user can write (ACLs, group ownership,
    // read-only mounts). Test exclusive creation in the nearest existing directory.
    if cursor.parent().is_none() || !cursor.is_dir() {
        return true;
    }
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let probe = cursor.join(format!(
        ".colm-yaml-probe-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let Ok(file) = std::fs::File::create_new(&probe) else {
        return true;
    };
    drop(file);
    std::fs::remove_file(probe).is_err()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_and_root_level_paths_require_folder_picker() {
        let tmp = std::env::temp_dir().join(format!("colm-yaml-picker-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        assert!(needs_local_output_folder_picker(&tmp, true));
        assert!(needs_local_output_folder_picker(
            Path::new("/nonexistent_cluster_mount_xyz/run"),
            false
        ));
        assert!(!needs_local_output_folder_picker(&tmp.join("sub"), false));
        assert_eq!(std::fs::read_dir(&tmp).unwrap().count(), 0);
        std::fs::write(tmp.join("file"), b"").unwrap();
        assert!(needs_local_output_folder_picker(
            &tmp.join("file/sub"),
            false
        ));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn relative_default_root_resolves_against_yaml_parent() {
        let resolved = resolve_default_root("./run_dir", Path::new("/Users/me/proj/colm.yaml"));
        assert_eq!(resolved, PathBuf::from("/Users/me/proj/./run_dir"));
    }
}

#[tauri::command]
pub async fn validate_yaml_config(
    yaml_path: String,
    check_paths: bool,
) -> Result<colm_config::ValidationReport, String> {
    let path = PathBuf::from(yaml_path);
    tauri::async_runtime::spawn_blocking(move || {
        let mut loaded = colm_config::load_config(&path).map_err(|e| format!("{e:#}"))?;
        let mut report = colm_config::validate_config(&loaded, check_paths);
        if check_paths && report.ok {
            if let Err(error) = prepare_point_inputs(&mut loaded) {
                report.ok = false;
                report.errors.push(error);
            }
        }
        Ok(report)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn init_yaml_template(kind: String) -> Result<ExportYamlResult, String> {
    let case_kind = colm_config::CaseKind::parse(&kind).ok_or_else(|| {
        format!("不支持的算例类型 {kind:?}；可选 latlon / single_point / unstructured / catchment")
    })?;
    let text = colm_config::init_template(case_kind);
    let suggested = format!("colm_{}.yaml", case_kind.as_str());
    save_yaml(suggested, text).await
}
