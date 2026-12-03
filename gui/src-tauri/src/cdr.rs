//! Tauri IPC commands for CDR / ERW configuration, PSD preview, Control cloning, and
//! companion history summaries. Keeps NetCDF dependencies isolated inside `colm-cli`.

use crate::sidecar::capture_async;

/// Read `cdr.toml`, validation status, preset definitions, and compatibility flags for `case_dir`.
#[tauri::command]
pub async fn cdr_get_config(case_dir: String) -> Result<String, String> {
    capture_async(vec!["cdr-config-get".into(), case_dir]).await
}

/// Validate and atomically write `<case_dir>/cdr.toml` from a JSON config object.
/// For server-managed cases, immediately syncs the updated configuration (and flat PSD CSV)
/// to the owning server and rolls back the local `cdr.toml` change if remote sync fails.
#[tauri::command]
pub async fn cdr_save_config(
    app: tauri::AppHandle,
    case_dir: String,
    config_json: String,
) -> Result<String, String> {
    let lock_dir = case_dir.clone();
    crate::remote_cases::with_case_sync_lock(&lock_dir, async move {
        let cdr_path = std::path::PathBuf::from(&case_dir).join("cdr.toml");
        let previous = match std::fs::read(&cdr_path) {
            Ok(bytes) => Some(bytes),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
            Err(err) => return Err(format!("读取现有 CDR 配置失败：{err}")),
        };
        let output = capture_async(vec![
            "cdr-config-set".into(),
            case_dir.clone(),
            "--json".into(),
            config_json,
        ])
        .await?;

        let owner_dir = case_dir.clone();
        let is_remote = tauri::async_runtime::spawn_blocking(move || {
            crate::remote::server_case_owner(&owner_dir)
        })
        .await
        .map_err(|e| e.to_string())??
        .is_some();

        if is_remote {
            match crate::remote_cases::sync_case_unlocked(&app, &case_dir).await {
                Ok(committed) => {
                    if let Some(warning) = committed.cleanup_warning {
                        eprintln!("warning: {warning}");
                    }
                }
                Err(error) => {
                    let rollback = match previous {
                        Some(bytes) => std::fs::write(&cdr_path, bytes),
                        None => match std::fs::remove_file(&cdr_path) {
                            Ok(()) => Ok(()),
                            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                            Err(e) => Err(e),
                        },
                    };
                    if let Err(rb_err) = rollback {
                        return Err(format!(
                            "服务器 CDR 配置同步失败：{error}；且回滚本地 cdr.toml 失败：{rb_err}"
                        ));
                    }
                    return Err(format!("服务器 CDR 配置同步失败，已撤销本地更改：{error}"));
                }
            }
        }
        Ok(output)
    })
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
/// When `control_dir` is supplied, computes paired `Treatment − Control` ERW net deltas.
#[tauri::command]
pub async fn cdr_summary(
    app: tauri::AppHandle,
    case_dir: String,
    control_dir: Option<String>,
) -> Result<String, String> {
    let control = control_dir.and_then(|s| {
        let trimmed = s.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    });
    if let Some(host) = crate::remote::results_on_server(&case_dir) {
        let mut extra: Vec<(&str, String)> = Vec::new();
        if let Some(ctrl) = control {
            let expected_host = host.clone();
            let remote_ctrl = tauri::async_runtime::spawn_blocking(move || {
                crate::remote::remote_control_result_dir(&ctrl, &expected_host)
            })
            .await
            .map_err(|e| e.to_string())??;
            extra.push(("--control", remote_ctrl));
        }
        return crate::remote::read_on_server(&app, &host, case_dir, "cdr-summary", extra).await;
    }
    let mut args = vec!["cdr-summary".into(), case_dir];
    if let Some(ctrl) = control {
        if let Some(ctrl_host) = crate::remote::results_on_server(&ctrl) {
            return Err(format!(
                "对照算例结果仍在服务器 {ctrl_host} 上，请先将其结果完整取回本机后再与本地结果配对计算"
            ));
        }
        let resolved_ctrl = tauri::async_runtime::spawn_blocking(move || {
            crate::model::local_control_result_dir(&ctrl)
        })
        .await
        .map_err(|e| e.to_string())??;
        args.extend(["--control".into(), resolved_ctrl]);
    }
    capture_async(args).await
}
