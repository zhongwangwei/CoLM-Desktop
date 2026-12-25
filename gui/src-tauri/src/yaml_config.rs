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
pub async fn export_case_yaml(
    case_dir: String,
    out_path: Option<String>,
) -> Result<ExportYamlResult, String> {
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

    let target = match out_path.filter(|p| !p.trim().is_empty()) {
        Some(p) => Some(PathBuf::from(p)),
        None => rfd::AsyncFileDialog::new()
            .set_file_name(suggested)
            .add_filter("YAML", &["yaml", "yml"])
            .save_file()
            .await
            .map(|h| h.path().to_path_buf()),
    };

    let Some(path) = target else {
        return Ok(ExportYamlResult {
            cancelled: true,
            path: None,
        });
    };

    let write_path = path.clone();
    tauri::async_runtime::spawn_blocking(move || {
        if let Some(parent) = write_path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&write_path, yaml_text).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())??;

    Ok(ExportYamlResult {
        cancelled: false,
        path: Some(path.to_string_lossy().to_string()),
    })
}

#[tauri::command]
pub async fn import_yaml_config(
    yaml_path: Option<String>,
    out_dir: Option<String>,
) -> Result<ImportYamlResult, String> {
    let selected = match yaml_path.filter(|p| !p.trim().is_empty()) {
        Some(p) => Some(PathBuf::from(p)),
        None => rfd::AsyncFileDialog::new()
            .add_filter("YAML", &["yaml", "yml"])
            .pick_file()
            .await
            .map(|h| h.path().to_path_buf()),
    };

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

    let out_override = out_dir.filter(|p| !p.trim().is_empty()).map(PathBuf::from);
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
    let effective_out = match out_override {
        Some(dir) => Some(dir),
        None if needs_local_output_folder_picker(
            &default_root,
            loaded.config.execution.host.is_some(),
        ) =>
        {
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
        }
        None => None,
    };

    tauri::async_runtime::spawn_blocking(move || {
        let rendered = colm_config::render_project(&loaded, effective_out.as_deref())
            .map_err(|e| format!("{e:#}"))?;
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
    })
    .await
    .map_err(|e| e.to_string())?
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
    // If nearest existing ancestor is the filesystem root `/` (e.g. `/tera11/...` on macOS)
    // or marked read-only, prompt the user to pick a writable local directory.
    if cursor.parent().is_none() {
        return true;
    }
    std::fs::metadata(cursor).is_ok_and(|meta| meta.permissions().readonly())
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
        let loaded = colm_config::load_config(&path).map_err(|e| format!("{e:#}"))?;
        Ok(colm_config::validate_config(&loaded, check_paths))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn init_yaml_template(
    kind: String,
    out_path: Option<String>,
) -> Result<ExportYamlResult, String> {
    let case_kind = colm_config::CaseKind::parse(&kind).ok_or_else(|| {
        format!("不支持的算例类型 {kind:?}；可选 latlon / single_point / unstructured / catchment")
    })?;
    let text = colm_config::init_template(case_kind);
    let suggested = format!("colm_{}.yaml", case_kind.as_str());
    let target = match out_path.filter(|p| !p.trim().is_empty()) {
        Some(p) => Some(PathBuf::from(p)),
        None => rfd::AsyncFileDialog::new()
            .set_file_name(suggested)
            .add_filter("YAML", &["yaml", "yml"])
            .save_file()
            .await
            .map(|h| h.path().to_path_buf()),
    };
    let Some(path) = target else {
        return Ok(ExportYamlResult {
            cancelled: true,
            path: None,
        });
    };
    let write_path = Path::new(&path).to_path_buf();
    tauri::async_runtime::spawn_blocking(move || {
        if let Some(parent) = write_path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&write_path, text).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())??;
    Ok(ExportYamlResult {
        cancelled: false,
        path: Some(path.to_string_lossy().to_string()),
    })
}
