//! Tauri IPC commands for CDR / ERW configuration, PSD preview, Control cloning, and
//! companion history summaries. Keeps NetCDF dependencies isolated inside `colm-cli`.

use crate::sidecar::capture_async;

/// Read `cdr.toml`, validation status, preset definitions, and compatibility flags for `case_dir`.
#[tauri::command]
pub async fn cdr_get_config(case_dir: String) -> Result<String, String> {
    capture_async(vec!["cdr-config-get".into(), case_dir]).await
}

/// Validate and atomically write `<case_dir>/cdr.toml` from a JSON config object.
#[tauri::command]
pub async fn cdr_save_config(case_dir: String, config_json: String) -> Result<String, String> {
    capture_async(vec![
        "cdr-config-set".into(),
        case_dir,
        "--json".into(),
        config_json,
    ])
    .await
}

/// Parse a PSD CSV or generate default log-normal bins from `p80_um` / `n_bins`.
#[tauri::command]
pub async fn cdr_psd_preview(
    csv_path: Option<String>,
    case_dir: Option<String>,
    p80_um: Option<f64>,
    n_bins: Option<usize>,
) -> Result<String, String> {
    let mut args = vec!["cdr-psd-preview".into()];
    if let Some(csv) = csv_path.filter(|s| !s.trim().is_empty()) {
        args.extend(["--csv".into(), csv]);
        if let Some(dir) = case_dir.filter(|s| !s.trim().is_empty()) {
            args.extend(["--case-dir".into(), dir]);
        }
    } else {
        if let Some(p80) = p80_um {
            args.extend(["--p80".into(), p80.to_string()]);
        }
        if let Some(n) = n_bins {
            args.extend(["--n-bins".into(), n.to_string()]);
        }
    }
    capture_async(args).await
}

/// Clone a CDR-enabled case into `dest_dir` as a paired zero-rock Control baseline (`rate_t_ha = 0.0`).
#[tauri::command]
pub async fn cdr_clone_control(case_dir: String, dest_dir: String) -> Result<String, String> {
    capture_async(vec![
        "cdr-clone-control".into(),
        case_dir,
        "--dest".into(),
        dest_dir,
    ])
    .await
}

/// Read companion `<case>_cdr_hist_*.nc` files and return carbon-ledger KPIs + time series JSON.
#[tauri::command]
pub async fn cdr_summary(app: tauri::AppHandle, case_dir: String) -> Result<String, String> {
    if let Some(host) = crate::remote::results_on_server(&case_dir) {
        return crate::remote::read_on_server(&app, &host, case_dir, "cdr-summary", Vec::new())
            .await;
    }
    capture_async(vec!["cdr-summary".into(), case_dir]).await
}
