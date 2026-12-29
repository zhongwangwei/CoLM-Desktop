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
    crate::remote_cases::with_case_sync_locks(&[lock_dir], async move {
        let case_path = std::path::PathBuf::from(&case_dir);
        let owner_dir = case_dir.clone();
        let local_case = case_dir.clone();
        let remote_case = case_dir.clone();
        save_cdr_config_with(
            &case_path,
            || async move {
                tauri::async_runtime::spawn_blocking(move || {
                    crate::remote::server_case_owner(&owner_dir)
                })
                .await
                .map_err(|e| e.to_string())?
                .map(|owner| owner.is_some())
            },
            || {
                capture_async(vec![
                    "cdr-config-set".into(),
                    local_case,
                    "--json".into(),
                    config_json,
                ])
            },
            || async move { crate::remote_cases::sync_case_unlocked(&app, &remote_case).await },
        )
        .await
    })
    .await
}

async fn save_cdr_config_with<FOwn, OwnFut, FWrite, WriteFut, FSync, SyncFut>(
    case_dir: &std::path::Path,
    owner_check: FOwn,
    write_local: FWrite,
    sync_remote: FSync,
) -> Result<String, String>
where
    FOwn: FnOnce() -> OwnFut,
    OwnFut: std::future::Future<Output = Result<bool, String>>,
    FWrite: FnOnce() -> WriteFut,
    WriteFut: std::future::Future<Output = Result<String, String>>,
    FSync: FnOnce() -> SyncFut,
    SyncFut: std::future::Future<
        Output = Result<crate::remote_cases::SyncCommitted, crate::remote_cases::SyncFailure>,
    >,
{
    let is_remote = owner_check().await?;
    let cdr_path = case_dir.join("cdr.toml");
    crate::sidecar::refuse_writes_into_running_cases(&[&cdr_path])?;
    let previous = match std::fs::read(&cdr_path) {
        Ok(bytes) => Some(bytes),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => return Err(format!("读取现有 CDR 配置失败：{err}")),
    };
    let output = write_local().await?;
    if is_remote {
        let sync_res = sync_remote().await;
        apply_cdr_sync_outcome(&cdr_path, previous.as_deref(), sync_res)?;
    }
    Ok(output)
}

fn apply_cdr_sync_outcome(
    cdr_path: &std::path::Path,
    previous: Option<&[u8]>,
    sync_result: Result<crate::remote_cases::SyncCommitted, crate::remote_cases::SyncFailure>,
) -> Result<(), String> {
    match sync_result {
        Ok(committed) => {
            if let Some(warning) = committed.cleanup_warning {
                eprintln!("warning: {warning}");
            }
            Ok(())
        }
        Err(crate::remote_cases::SyncFailure::Uncommitted(error)) => {
            let rollback = match previous {
                Some(bytes) => std::fs::write(cdr_path, bytes),
                None => match std::fs::remove_file(cdr_path) {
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
            Err(format!("服务器 CDR 配置同步失败，已撤销本地更改：{error}"))
        }
        Err(crate::remote_cases::SyncFailure::Uncertain(error)) => Err(format!(
            "服务器 CDR 配置同步回执丢失或结果未确认（服务器可能已生效）；为防止本机与服务器配置分叉，已保留本地新配置，请重新点击保存以统一两侧状态：{error}"
        )),
    }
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

async fn remote_paired_cdr_targets_with<FTreat, TreatFut, FCtrl, CtrlFut>(
    case_dir: String,
    control: Option<String>,
    verify_treatment: FTreat,
    resolve_control: FCtrl,
) -> Result<(String, Vec<(&'static str, String)>), String>
where
    FTreat: FnOnce() -> TreatFut,
    TreatFut: std::future::Future<Output = Result<crate::remote::VerifiedRemoteRun, String>>,
    FCtrl: FnOnce(String) -> CtrlFut,
    CtrlFut: std::future::Future<Output = Result<String, String>>,
{
    let Some(ctrl) = control else {
        return Ok((case_dir, Vec::new()));
    };
    let verified_treatment = verify_treatment().await?;
    let remote_ctrl = resolve_control(ctrl).await?;
    Ok((
        verified_treatment.local_run_dir,
        vec![
            ("--control", remote_ctrl),
            ("--expected-host", verified_treatment.host),
            ("--expected-job", verified_treatment.job),
            ("--expected-remote-case", verified_treatment.remote_case),
        ],
    ))
}

async fn local_paired_cdr_args_with<FTreat, TreatFut, FCtrlHost, FCtrl, CtrlFut>(
    case_dir: String,
    control: Option<String>,
    verify_treatment: FTreat,
    control_server_host: FCtrlHost,
    resolve_control: FCtrl,
) -> Result<Vec<String>, String>
where
    FTreat: FnOnce() -> TreatFut,
    TreatFut: std::future::Future<Output = Result<String, String>>,
    FCtrlHost: FnOnce(&str) -> Option<String>,
    FCtrl: FnOnce(String) -> CtrlFut,
    CtrlFut: std::future::Future<Output = Result<String, String>>,
{
    let Some(ctrl) = control else {
        return Ok(vec!["cdr-summary".into(), case_dir]);
    };
    let resolved_treat = verify_treatment().await?;
    if let Some(ctrl_host) = control_server_host(&ctrl) {
        return Err(format!(
            "对照算例结果仍在服务器 {ctrl_host} 上，请先将其结果完整取回本机后再与本地结果配对计算"
        ));
    }
    let resolved_ctrl = resolve_control(ctrl).await?;
    Ok(vec![
        "cdr-summary".into(),
        resolved_treat,
        "--control".into(),
        resolved_ctrl,
    ])
}

/// Read companion `<case>_cdr_hist_*.nc` files and return carbon-ledger KPIs + time series JSON.
/// When `control_dir` is supplied, verifies both Treatment and Control runs completed before
/// computing paired `Treatment − Control` ERW net deltas (for both remote and local runs).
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
        let treatment_dir = case_dir.clone();
        let treatment_host = host.clone();
        let control_host = host.clone();
        let (verified_treatment_dir, extra) = remote_paired_cdr_targets_with(
            case_dir,
            control,
            move || async move {
                tauri::async_runtime::spawn_blocking(move || {
                    crate::remote::verify_remote_treatment_completed(
                        &treatment_dir,
                        &treatment_host,
                    )
                })
                .await
                .map_err(|e| e.to_string())?
            },
            move |ctrl| async move {
                tauri::async_runtime::spawn_blocking(move || {
                    crate::remote::remote_control_result_dir(&ctrl, &control_host)
                })
                .await
                .map_err(|e| e.to_string())?
            },
        )
        .await?;
        return crate::remote::read_on_server(
            &app,
            &host,
            verified_treatment_dir,
            "cdr-summary",
            extra,
        )
        .await;
    }
    let treatment_dir = case_dir.clone();
    let args = local_paired_cdr_args_with(
        case_dir,
        control,
        move || async move {
            tauri::async_runtime::spawn_blocking(move || {
                crate::model::local_treatment_result_dir(&treatment_dir)
            })
            .await
            .map_err(|e| e.to_string())?
        },
        crate::remote::results_on_server,
        move |ctrl| async move {
            tauri::async_runtime::spawn_blocking(move || {
                crate::model::local_control_result_dir(&ctrl)
            })
            .await
            .map_err(|e| e.to_string())?
        },
    )
    .await?;
    capture_async(args).await
}

#[cfg(test)]
mod tests {
    use super::{
        apply_cdr_sync_outcome, local_paired_cdr_args_with, remote_paired_cdr_targets_with,
        save_cdr_config_with,
    };
    use crate::remote_cases::{SyncCommitted, SyncFailure};

    #[test]
    fn apply_cdr_sync_outcome_keeps_local_on_uncertain_receipt_and_rolls_back_only_on_uncommitted()
    {
        let dir =
            std::env::temp_dir().join(format!("colm-cdr-sync-outcome-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cdr_path = dir.join("cdr.toml");
        let old_bytes = b"[cdr]\nenabled = false\n";
        let new_bytes = b"[cdr]\nenabled = true\n";

        // 1. Committed with cleanup warning keeps new local cdr.toml and returns Ok.
        std::fs::write(&cdr_path, new_bytes).unwrap();
        apply_cdr_sync_outcome(
            &cdr_path,
            Some(old_bytes),
            Ok(SyncCommitted {
                cleanup_warning: Some("preview cleanup failed".into()),
            }),
        )
        .unwrap();
        assert_eq!(std::fs::read(&cdr_path).unwrap(), new_bytes);

        // 2. Lost SSH receipt (Uncertain) preserves new local cdr.toml and instructs user to retry.
        let uncertain_err = apply_cdr_sync_outcome(
            &cdr_path,
            Some(old_bytes),
            Err(SyncFailure::Uncertain("ssh connection dropped".into())),
        )
        .unwrap_err();
        assert!(
            uncertain_err.contains("保留本地新配置"),
            "got: {uncertain_err}"
        );
        assert_eq!(
            std::fs::read(&cdr_path).unwrap(),
            new_bytes,
            "uncertain sync must NOT roll back local cdr.toml"
        );

        // 3. Confirmed Uncommitted rolls back local cdr.toml cleanly.
        let uncommitted_err = apply_cdr_sync_outcome(
            &cdr_path,
            Some(old_bytes),
            Err(SyncFailure::Uncommitted(
                "COLM_REMOTE_SYNC_UNCOMMITTED: bad file".into(),
            )),
        )
        .unwrap_err();
        assert!(
            uncommitted_err.contains("已撤销本地更改"),
            "got: {uncommitted_err}"
        );
        assert_eq!(
            std::fs::read(&cdr_path).unwrap(),
            old_bytes,
            "confirmed uncommitted sync must roll back local cdr.toml"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cdr_save_config_does_not_modify_local_toml_when_owner_check_fails() {
        let dir = std::env::temp_dir().join(format!("colm-cdr-owner-fail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cdr_path = dir.join("cdr.toml");
        let old_bytes = b"[cdr]\nenabled = false\n";
        std::fs::write(&cdr_path, old_bytes).unwrap();

        let wrote_local = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let wrote_local_flag = wrote_local.clone();
        let cdr_path_for_write = cdr_path.clone();

        let err = tauri::async_runtime::block_on(save_cdr_config_with(
            &dir,
            || async { Err("服务器归属校验失败：算例索引损坏".into()) },
            move || async move {
                wrote_local_flag.store(true, std::sync::atomic::Ordering::SeqCst);
                let _ = std::fs::write(&cdr_path_for_write, b"[cdr]\nenabled = true\n");
                Ok("{}".into())
            },
            || async {
                Ok(SyncCommitted {
                    cleanup_warning: None,
                })
            },
        ))
        .unwrap_err();

        assert!(err.contains("归属校验失败"), "got: {err}");
        assert!(
            !wrote_local.load(std::sync::atomic::Ordering::SeqCst),
            "owner check failure must abort before writing local cdr.toml"
        );
        assert_eq!(std::fs::read(&cdr_path).unwrap(), old_bytes);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remote_paired_cdr_targets_verifies_treatment_and_forwards_verified_dir() {
        // 1. Single-run inspection (control = None) skips paired completion gates.
        let treat_called = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let ctrl_called = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let t1 = treat_called.clone();
        let c1 = ctrl_called.clone();
        let single = tauri::async_runtime::block_on(remote_paired_cdr_targets_with(
            "/local/treat".into(),
            None,
            move || async move {
                t1.store(true, std::sync::atomic::Ordering::SeqCst);
                Ok(crate::remote::VerifiedRemoteRun {
                    local_run_dir: "/local/treat/runs/op-1".into(),
                    host: "hpc-a".into(),
                    job: "job-1".into(),
                    remote_case: "/srv/cases/treat/runs/op-1".into(),
                })
            },
            move |ctrl| async move {
                c1.store(true, std::sync::atomic::Ordering::SeqCst);
                Ok(ctrl)
            },
        ))
        .unwrap();
        assert_eq!(single, ("/local/treat".into(), Vec::new()));
        assert!(!treat_called.load(std::sync::atomic::Ordering::SeqCst));
        assert!(!ctrl_called.load(std::sync::atomic::Ordering::SeqCst));

        // 2. Paired accounting rejects unverified/incomplete Treatment before resolving Control.
        let ctrl_called = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let c2 = ctrl_called.clone();
        let err = tauri::async_runtime::block_on(remote_paired_cdr_targets_with(
            "/local/treat".into(),
            Some("/local/ctrl".into()),
            || async {
                Err("主算例（Treatment）的远程运行状态为 running（尚未成功完成）".into())
            },
            move |ctrl| async move {
                c2.store(true, std::sync::atomic::Ordering::SeqCst);
                Ok(ctrl)
            },
        ))
        .unwrap_err();
        assert!(err.contains("Treatment"), "got: {err}");
        assert!(
            !ctrl_called.load(std::sync::atomic::Ordering::SeqCst),
            "Control resolution must not run when Treatment verification fails"
        );

        // 3. Verified Treatment + Control forwards the VERIFIED Treatment dir and exact job identity
        //    assertions (closing the reload TOCTOU window in `colm-cli remote-read`).
        let paired = tauri::async_runtime::block_on(remote_paired_cdr_targets_with(
            "/local/treat".into(),
            Some("/local/ctrl".into()),
            || async {
                Ok(crate::remote::VerifiedRemoteRun {
                    local_run_dir: "/local/treat/runs/op-treat-verified".into(),
                    host: "hpc-a".into(),
                    job: "job-treat-verified".into(),
                    remote_case: "/srv/cases/treat/runs/op-treat-verified".into(),
                })
            },
            |_| async { Ok("/srv/cases/ctrl/runs/op-1".into()) },
        ))
        .unwrap();
        assert_eq!(
            paired,
            (
                "/local/treat/runs/op-treat-verified".into(),
                vec![
                    ("--control", "/srv/cases/ctrl/runs/op-1".into()),
                    ("--expected-host", "hpc-a".into()),
                    ("--expected-job", "job-treat-verified".into()),
                    (
                        "--expected-remote-case",
                        "/srv/cases/treat/runs/op-treat-verified".into()
                    ),
                ],
            )
        );
    }

    #[test]
    fn local_paired_cdr_args_requires_verified_treatment_when_control_is_given() {
        // 1. Single-run local inspection skips completion gate.
        let treat_called = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let ctrl_called = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let t1 = treat_called.clone();
        let c1 = ctrl_called.clone();
        let single = tauri::async_runtime::block_on(local_paired_cdr_args_with(
            "/local/treat".into(),
            None,
            move || async move {
                t1.store(true, std::sync::atomic::Ordering::SeqCst);
                Ok("/local/treat/runs/op-1".into())
            },
            |_| None,
            move |ctrl| async move {
                c1.store(true, std::sync::atomic::Ordering::SeqCst);
                Ok(ctrl)
            },
        ))
        .unwrap();
        assert_eq!(single, vec!["cdr-summary", "/local/treat"]);
        assert!(!treat_called.load(std::sync::atomic::Ordering::SeqCst));
        assert!(!ctrl_called.load(std::sync::atomic::Ordering::SeqCst));

        // 2. Paired local run rejects incomplete Treatment before touching Control.
        let ctrl_called = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let c2 = ctrl_called.clone();
        let err = tauri::async_runtime::block_on(local_paired_cdr_args_with(
            "/local/treat".into(),
            Some("/local/ctrl".into()),
            || async {
                Err(
                    "主算例（Treatment）运行当前状态为 running（尚未成功完成），不能用于配对计算"
                        .into(),
                )
            },
            |_| None,
            move |ctrl| async move {
                c2.store(true, std::sync::atomic::Ordering::SeqCst);
                Ok(ctrl)
            },
        ))
        .unwrap_err();
        assert!(err.contains("Treatment"), "got: {err}");
        assert!(
            !ctrl_called.load(std::sync::atomic::Ordering::SeqCst),
            "Control resolution must not run when local Treatment verification fails"
        );

        // 3. Verified local Treatment + Control passes resolved directories for both.
        let paired = tauri::async_runtime::block_on(local_paired_cdr_args_with(
            "/local/treat".into(),
            Some("/local/ctrl".into()),
            || async { Ok("/local/treat/runs/op-treat-1".into()) },
            |_| None,
            |_| async { Ok("/local/ctrl/runs/op-ctrl-1".into()) },
        ))
        .unwrap();
        assert_eq!(
            paired,
            vec![
                "cdr-summary",
                "/local/treat/runs/op-treat-1",
                "--control",
                "/local/ctrl/runs/op-ctrl-1",
            ]
        );
    }
}
