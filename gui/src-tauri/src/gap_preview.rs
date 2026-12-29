#[tauri::command]
pub async fn station_gap_preview(
    path: String,
    variable: String,
    focus: Option<usize>,
) -> Result<serde_json::Value, String> {
    if path.starts_with("--") || variable.starts_with("--") || variable.trim().is_empty() {
        return Err("无效的文件路径或变量名 / Invalid path or variable name".into());
    }
    let mut args = vec![
        "station-gap-preview".into(),
        path,
        "--variable".into(),
        variable,
        "--json".into(),
        "1".into(),
    ];
    if let Some(step) = focus {
        args.extend(["--focus".into(), step.to_string()]);
    }
    let json = crate::sidecar::capture_async(args).await?;
    serde_json::from_str(&json)
        .map_err(|e| format!("无法读取补缺预览 / Invalid gap-fill preview: {e}"))
}
