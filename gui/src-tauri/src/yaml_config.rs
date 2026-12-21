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

    let out_override = out_dir
        .filter(|p| !p.trim().is_empty())
        .map(PathBuf::from);
    let path_str = path.to_string_lossy().to_string();

    tauri::async_runtime::spawn_blocking(move || {
        let loaded = colm_config::load_config(&path).map_err(|e| format!("{e:#}"))?;
        let report = colm_config::validate_config(&loaded, false);
        if !report.ok {
            return Err(format!(
                "YAML 校验失败（{} 个错误）：{}",
                report.errors.len(),
                report.errors.join("；")
            ));
        }
        let rendered = colm_config::render_project(&loaded, out_override.as_deref())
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
