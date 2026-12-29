//! A local configuration cache for cases whose inputs and project live on SSH servers.
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    time::Duration,
};
use tauri::Manager;

async fn command(
    app: &tauri::AppHandle,
    server: &crate::remote::Server,
    action: &str,
    request: &Value,
    revision: Option<&colm_model::VersionRef>,
) -> Result<Value, String> {
    command_owned(app, server, action, request, revision, None).await
}
async fn command_owned(
    app: &tauri::AppHandle,
    server: &crate::remote::Server,
    action: &str,
    request: &Value,
    revision: Option<&colm_model::VersionRef>,
    owner: Option<crate::sidecar::ChildOwner>,
) -> Result<Value, String> {
    let cache = app
        .path()
        .app_cache_dir()
        .map_err(|e| e.to_string())?
        .join("remote-requests");
    std::fs::create_dir_all(&cache).map_err(|e| e.to_string())?;
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let path = cache.join(format!(
        "{}-{}.json",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    std::fs::write(
        &path,
        serde_json::to_vec(request).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    let mut args = vec![
        action.into(),
        "--host".into(),
        server.host.clone(),
        "--root".into(),
        server.root.clone(),
        "--request".into(),
        path.to_string_lossy().into_owned(),
    ];
    let result = async {
        crate::model::options(&mut args, revision)?;
        match owner {
            Some(owner) => {
                crate::remote::ssh_cli_json_owned(
                    args,
                    crate::remote::resource_dir(app),
                    Some(server),
                    owner,
                )
                .await
            }
            None => {
                crate::remote::ssh_cli_json(args, crate::remote::resource_dir(app), Some(server))
                    .await
            }
        }
    }
    .await;
    let _ = std::fs::remove_file(path);
    result
}

#[tauri::command]
pub async fn remote_scan_sites(
    app: tauri::AppHandle,
    host: String,
    dir: String,
    forcing_dir: Option<String>,
    quick: Option<bool>,
    model_revision: Option<colm_model::VersionRef>,
) -> Result<crate::sites::ScanResult, String> {
    let server = crate::remote::server_for(app.clone(), &host)?;
    let output = command(
        &app,
        &server,
        "remote-site-scan",
        &json!({"dir":dir,"forcing_dir":forcing_dir,"quick":quick.unwrap_or(false)}),
        model_revision.as_ref(),
    )
    .await?;
    crate::sites::remote_scan_result(output)
}

/// 选中服务器时在后台把与当前版本一致的计算引擎准备好（缺了就上传源码并编译）。
/// 与 `remote_scan_sites`/`remote_create_case` 走同一条引擎路径，服务器端由编译锁去重。
#[tauri::command]
pub async fn remote_prepare_engine(
    app: tauri::AppHandle,
    host: String,
    model_revision: Option<colm_model::VersionRef>,
) -> Result<Value, String> {
    let server = crate::remote::server_for(app.clone(), &host)?;
    command(
        &app,
        &server,
        "remote-engine-prepare",
        &json!({}),
        model_revision.as_ref(),
    )
    .await
}

fn text(request: &Value, key: &str) -> Option<String> {
    request.get(key).and_then(Value::as_str).map(str::to_owned)
}

pub(crate) fn cache_paths(
    cache: &Path,
    host: &str,
    remote: &str,
) -> Result<(PathBuf, PathBuf), String> {
    if !remote.starts_with('/') || remote.contains('\0') || remote.split('/').any(|v| v == "..") {
        return Err("算例目录必须是服务器上的绝对路径".into());
    }
    let remote = remote.trim_end_matches('/');
    let (parent, name) = remote.rsplit_once('/').ok_or("缺少服务器项目目录")?;
    colm_case::validate_case_name(name).map_err(|e| e.to_string())?;
    let key = colm_kernel::manifest::sha256_hex(format!("{host}\n{parent}").as_bytes());
    let root = cache.join("remote-projects").join(key);
    Ok((root.clone(), root.join(name)))
}

fn pending_creation(
    path: &Path,
    request: &Value,
    revision: Option<&colm_model::VersionRef>,
) -> Result<String, String> {
    let identity = json!({"request":request,"model_revision":revision});
    if path.exists() {
        let saved: Value = serde_json::from_slice(&std::fs::read(path).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        if saved["identity"] != identity {
            return Err(
                "此目录有尚未确认的服务器创建请求；请保留原设置重试或选择新算例名称".into(),
            );
        }
        return saved["token"]
            .as_str()
            .map(str::to_owned)
            .ok_or("创建请求凭据损坏".into());
    }
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let token = colm_kernel::manifest::sha256_hex(
        format!("{}:{nonce}:{}", std::process::id(), path.display()).as_bytes(),
    );
    crate::config::write_export_text_atomic(
        path,
        json!({"identity":identity,"token":token}).to_string(),
    )?;
    Ok(token)
}

fn server_text(text: &str, local: &str, remote: &str) -> String {
    let normalized = local.replace('\\', "/");
    text.replace(&format!("{local}\\"), &format!("{remote}/"))
        .replace(&format!("{local}/"), &format!("{remote}/"))
        .replace(&format!("{normalized}/"), &format!("{remote}/"))
}

fn rewrite_namelist(text: &str, replace: impl Fn(&str) -> String) -> Result<String, String> {
    let mut doc = colm_namelist::parse(text).map_err(|e| e.to_string())?;
    for key in doc.paths() {
        if let Some(colm_namelist::Value::Str(value)) = doc.get(&key) {
            let updated = replace(value);
            if updated != *value {
                doc.set(&key, colm_namelist::Value::Str(updated))
                    .map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(doc.to_string())
}

fn write_files(dir: &Path, files: &Value, remote: &str) -> Result<(), String> {
    let files = files.as_object().ok_or("服务器未返回算例配置文件")?;
    if !files.contains_key("case.nml") {
        return Err("服务器未返回 case.nml".into());
    }
    for (name, content) in files {
        let is_flat_csv = name.ends_with(".csv") && name != ".csv";
        let valid_name =
            (name.ends_with(".nml") && name != ".nml") || name == "cdr.toml" || is_flat_csv;
        if !valid_name || name.contains(['/', '\\']) {
            return Err("服务器返回无效配置文件名".into());
        }
        let text = content.as_str().ok_or("服务器返回无效配置文本")?;
        let local = if name.ends_with(".nml") {
            rewrite_namelist(text, |value| {
                let mut local = value.to_owned();
                for target in files.keys() {
                    local = local.replace(
                        &format!("{remote}/{target}"),
                        &dir.join(target).to_string_lossy().replace('\\', "/"),
                    );
                }
                local
            })?
        } else if name == "cdr.toml" {
            let local_dir = dir.to_string_lossy().replace('\\', "/");
            text.replace(&format!("{remote}/"), &format!("{local_dir}/"))
        } else {
            text.to_owned()
        };
        std::fs::write(dir.join(name), local).map_err(|e| e.to_string())?;
    }
    Ok(())
}

struct CdrPublishInfo {
    files: BTreeMap<String, String>,
    checks: Vec<Value>,
}

fn validate_cdr_server_path(
    key: &str,
    raw_path: &str,
    local_dir: &str,
    remote: &str,
) -> Result<String, String> {
    if raw_path == "~" || raw_path.starts_with("~/") || raw_path.starts_with("~\\") {
        return Err(format!(
            "服务器算例不支持未展开的波浪号 CDR 路径（{key} = {raw_path:?}）；请使用服务器绝对路径"
        ));
    }
    let server_path = server_text(raw_path, local_dir, remote);
    let has_parent_dir = Path::new(&server_path)
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir));
    if !server_path.starts_with('/')
        || server_path.chars().any(char::is_control)
        || has_parent_dir
        || server_path.contains('\\')
    {
        return Err(format!(
            "服务器配置同步要求 CDR 外部资产使用不含 `..` 的服务器绝对路径（{key} = {raw_path:?}）"
        ));
    }
    Ok(server_path)
}

fn parse_cdr_toml_publish_info(dir: &Path, remote: &str) -> Result<Option<CdrPublishInfo>, String> {
    let cdr_path = dir.join("cdr.toml");
    if !cdr_path.is_file() {
        return Ok(None);
    }
    let cdr_text = std::fs::read_to_string(&cdr_path).map_err(|e| e.to_string())?;
    let parsed = colm_model::inspect_cdr_toml_assets(&cdr_text)
        .map_err(|e| format!("无法解析 cdr.toml：{e}"))?;

    let local_dir = dir.to_string_lossy();
    let mut files = BTreeMap::new();
    let mut checks = Vec::new();
    for asset in parsed.assets {
        let p = Path::new(&asset.path);
        let is_flat_csv = asset.key == "psd_csv"
            && p.is_relative()
            && p.components().count() == 1
            && p.components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
            && p.extension().is_some_and(|e| e == "csv");
        if is_flat_csv {
            let full = dir.join(p);
            if full.is_file() {
                let csv_name = p.to_string_lossy().into_owned();
                if let std::collections::btree_map::Entry::Vacant(slot) = files.entry(csv_name) {
                    let csv_text = std::fs::read_to_string(&full).map_err(|e| e.to_string())?;
                    slot.insert(csv_text);
                }
            } else if parsed.enabled {
                return Err(format!("CDR 粒径文件缺失：{}", asset.path));
            }
        } else if parsed.enabled {
            let server_path = validate_cdr_server_path(asset.key, &asset.path, &local_dir, remote)?;
            checks.push(json!({
                "path": server_path,
                "directory": asset.is_directory,
            }));
        }
    }
    let rewritten_toml = colm_model::rewrite_cdr_toml_asset_paths(&cdr_text, |_, raw| {
        Ok(server_text(raw, &local_dir, remote))
    })
    .map_err(|e| e.to_string())?;
    files.insert("cdr.toml".into(), rewritten_toml);
    Ok(Some(CdrPublishInfo { files, checks }))
}

pub(crate) fn cdr_server_checks(dir: &Path, remote: &str) -> Result<Vec<Value>, String> {
    Ok(parse_cdr_toml_publish_info(dir, remote)?
        .map(|info| info.checks)
        .unwrap_or_default())
}

pub(crate) fn merge_server_checks(mut base: Value, extra: Vec<Value>) -> Value {
    if let Some(arr) = base.as_array_mut() {
        arr.extend(extra);
    }
    base
}

fn publish_files(dir: &Path, remote: &str) -> Result<BTreeMap<String, String>, String> {
    let mut files = BTreeMap::new();
    for entry in std::fs::read_dir(dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        if entry.file_type().map_err(|e| e.to_string())?.is_file()
            && entry.path().extension().is_some_and(|v| v == "nml")
        {
            let name = entry.file_name().to_string_lossy().into_owned();
            let text = std::fs::read_to_string(entry.path()).map_err(|e| e.to_string())?;
            files.insert(
                name,
                rewrite_namelist(&text, |value| {
                    server_text(value, &dir.to_string_lossy(), remote)
                })?,
            );
        }
    }
    let process = dir.join("process");
    if process.is_dir() {
        let mut process_names = Vec::new();
        for entry in std::fs::read_dir(&process).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            if !entry.file_type().map_err(|e| e.to_string())?.is_file()
                || entry.path().extension().is_none_or(|v| v != "nml")
            {
                return Err("模型过程配置目录包含不支持的文件".into());
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if files.contains_key(&name) {
                return Err("模型过程配置文件名冲突".into());
            }
            let content = std::fs::read_to_string(entry.path()).map_err(|e| e.to_string())?;
            process_names.push(name.clone());
            files.insert(
                name,
                rewrite_namelist(&content, |value| {
                    server_text(value, &dir.to_string_lossy(), remote)
                })?,
            );
        }
        for value in files.values_mut() {
            for name in &process_names {
                *value =
                    rewrite_namelist(value, |text| text.replace(&format!("process/{name}"), name))?;
            }
        }
    }
    if dir.join("hybrid.toml").exists() {
        return Err("服务器配置同步尚不支持混合模型资产；请使用远程运行生成的完整模型快照".into());
    }
    if let Some(cdr_info) = parse_cdr_toml_publish_info(dir, remote)? {
        for (k, v) in cdr_info.files {
            files.entry(k).or_insert(v);
        }
    }
    let metadata = dir.join(".colm-desktop.json");
    if metadata.is_file() {
        let record: Value = serde_json::from_str(
            &std::fs::read_to_string(metadata).map_err(|error| error.to_string())?,
        )
        .map_err(|error| error.to_string())?;
        if let Some(crop) = record["crop"].as_bool() {
            files.insert(
                ".colm-desktop.json".into(),
                json!({"crop": crop}).to_string(),
            );
        }
    }
    Ok(files)
}

/// One server case between the server steps: its request (with the creation token), the
/// local configuration cache and the creation guard that makes it cancellable.
struct PreparedCreation {
    request: Value,
    remote: String,
    root: PathBuf,
    dir: PathBuf,
    local: String,
    fields: Vec<crate::config::FieldChange>,
    creation: crate::sidecar::CaseCreation,
    pending: PathBuf,
    token: String,
}

async fn prepare_creation(
    app: &tauri::AppHandle,
    creations: &crate::sidecar::CaseCreations,
    server: &crate::remote::Server,
    host: &str,
    request: Value,
    model_revision: Option<&colm_model::VersionRef>,
) -> Result<PreparedCreation, String> {
    let mut request = request;
    let remote = text(&request, "out")
        .ok_or("out is required")?
        .trim_end_matches('/')
        .to_owned();
    request["out"] = Value::String(remote.clone());
    let (root, dir) = cache_paths(
        &app.path().app_data_dir().map_err(|e| e.to_string())?,
        host,
        &remote,
    )?;
    let fields: Vec<crate::config::FieldChange> =
        serde_json::from_value(request.get("fields").cloned().unwrap_or(json!([])))
            .map_err(|e| e.to_string())?;
    let mut fields = crate::model::creation_fields(fields, model_revision)?;
    request["crop"] = Value::Bool(crate::sidecar::is_crop_case(&fields));
    crate::sidecar::preserve_generated_forcing(
        text(&request, "forcing_dataset").as_deref(),
        &mut fields,
    );
    request["fields"] = json!(fields
        .iter()
        .map(|f| json!({"path":f.path,"value":f.value}))
        .collect::<Vec<_>>());
    if let Some(dataset) = text(&request, "forcing_dataset").filter(|s| !s.is_empty()) {
        let forcing_dir = text(&request, "forcing_dir").ok_or("forcing_dir is required")?;
        request["forcing_text"] = Value::String(
            colm_case::forcing_templates::render_forcing_namelist(&dataset, &forcing_dir)
                .map_err(|e| e.to_string())?,
        );
    }
    std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    let local = dir.to_string_lossy().into_owned();
    let creation =
        crate::sidecar::CaseCreation::begin(creations, &local, Duration::from_secs(7200))?;
    // An existing server folder is reused (see remote_cases.py), so its local configuration
    // cache may exist too: configuration files are overwritten and other files are kept.
    let pending = root.join(format!(
        ".{}.creation.json",
        dir.file_name().unwrap().to_string_lossy()
    ));
    if pending.exists() {
        let saved: Value =
            serde_json::from_slice(&std::fs::read(&pending).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
        if saved["identity"] != json!({"request":request,"model_revision":model_revision}) {
            let old_token = saved["token"].as_str().ok_or("创建请求凭据损坏")?;
            command(
                app,
                server,
                "remote-case-abort",
                &json!({"out":remote,"token":old_token,"incomplete_only":true}),
                None,
            )
            .await?;
            std::fs::remove_file(&pending).map_err(|e| e.to_string())?;
        }
    }
    let token = pending_creation(&pending, &request, model_revision)?;
    request["token"] = Value::String(token.clone());
    Ok(PreparedCreation {
        request,
        remote,
        root,
        dir,
        local,
        fields,
        creation,
        pending,
        token,
    })
}

/// Writes the local configuration cache for a case the server has generated, binds it to the
/// model revision and returns the namelists to publish back (`{out, token, files, checks}`).
async fn finish_locally(
    host: &str,
    prepared: &PreparedCreation,
    generated: &Value,
    model_revision: Option<&colm_model::VersionRef>,
) -> Result<Value, String> {
    let PreparedCreation {
        request,
        remote,
        dir,
        local,
        fields,
        creation,
        token,
        ..
    } = prepared;
    creation.check()?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    write_files(dir, &generated["files"], remote)?;
    crate::project::record_case(
        local,
        &crate::project::CaseRecord {
            mode: text(request, "mode"),
            domain: text(request, "kind").filter(|s| s != "site"),
            shapefile: text(request, "shapefile"),
            engine: text(request, "engine"),
            site: text(request, "site"),
            run_host: Some(host.to_owned()),
            remote_directory: Some(remote.clone()),
            ..Default::default()
        },
    )?;
    crate::config::apply_fields(local, fields)?;
    if let Some(repeat) = request.get("spinup_repeat").and_then(Value::as_u64) {
        let repeat = u32::try_from(repeat).map_err(|_| "spinup_repeat is too large")?;
        crate::config::set_spinup(vec![local.clone()], 1, repeat, None, Some(true)).await?;
    }

    crate::model::bind_new_case(local, model_revision.cloned(), creation, fields).await?;
    let preview =
        crate::model::model_case_context_unleased(local.clone(), model_revision.cloned()).await?;
    let preview_dir = PathBuf::from(&preview.entry.dir);
    let _preview_cleanup = PreviewCleanup(preview_dir.clone());
    let doc = colm_namelist::parse(
        &std::fs::read_to_string(preview_dir.join("case.nml")).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    let checks = merge_server_checks(
        crate::config::server_runtime_paths(&doc, dir, None)?,
        cdr_server_checks(&preview_dir, remote)?,
    );
    let files = publish_files(&preview_dir, remote)?;
    creation.check()?;
    Ok(json!({"out":remote,"token":token,"files":files,"checks":checks}))
}

/// Settles one creation: `result` is its outcome, `cleanup` the server abort that followed a
/// failure. A failure whose abort was not confirmed keeps the local cache so it can recover.
fn conclude(
    host: &str,
    prepared: PreparedCreation,
    result: Result<(), String>,
    cleanup: Result<(), String>,
) -> Result<Value, String> {
    let PreparedCreation {
        remote,
        root,
        local,
        creation,
        pending,
        ..
    } = prepared;
    if let (Err(error), Err(cleanup)) = (&result, &cleanup) {
        // A lost publish acknowledgement can mean the server already committed.
        // Retain its configuration cache so the case remains recoverable.
        creation.finish(Ok(local.clone()))?;
        return Err(format!(
            "{error}; 服务器状态未确认，已保留本地配置 {local}；请检查 {remote}: {cleanup}"
        ));
    }
    creation.finish(result.map(|()| local.clone()))?;
    std::fs::remove_file(&pending).map_err(|e| format!("算例已创建，但无法清除创建凭据: {e}"))?;
    // 算例已经建好，历史写不进去也不能让创建失败；写进去了，项目在历史里就有自己的"新建"记录，
    // 不靠运行记录才出现（用户报：新建的 uuu 在历史里找不到）。
    if let Ok(ledger) = colm_history::History::open_default() {
        let _ = record_creation(&ledger, host, &local, &remote);
    }
    Ok(json!({"dir":local,"root":root.to_string_lossy(),"remote_dir":remote}))
}

/// 服务器上建好的一个算例：记在本机镜像目录下，所以和这个项目的运行记录合在同一张项目卡片里。
fn record_creation(
    ledger: &colm_history::History,
    host: &str,
    local: &str,
    remote: &str,
) -> Result<(), String> {
    let mut event = colm_history::Event::start("new");
    event.case_path = Some(local.to_owned());
    event.host = Some(host.to_owned());
    event.location = Some("remote".into());
    event.initiator = Some("gui".into());
    event.detail = json!({ "action": "remote-case-create", "remote_directory": remote });
    ledger.append(&event).map_err(|e| e.to_string())?;
    ledger
        .append(&event.next(colm_history::EventPhase::Finished, "succeeded"))
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// A server failure before anything local was written: the token stays for a retry.
fn server_failed(prepared: PreparedCreation, error: String) -> Result<Value, String> {
    prepared
        .creation
        .finish(Err(format!(
            "{error}；创建凭据已保留；连接中断可用相同设置重试，目录已存在或归属冲突请更换算例目录 / the creation token is kept; retry with the same settings after connection loss, or choose another case directory when it already exists or belongs to another owner"
        )))
        .map(Value::String)
}

fn token_matches(prepared: &PreparedCreation, generated: &Value) -> bool {
    generated.get("token").and_then(Value::as_str) == Some(prepared.token.as_str())
}

const TOKEN_MISMATCH: &str = "服务器返回的创建凭据不匹配；已保留原请求以便重试";

#[tauri::command]
pub async fn remote_create_case(
    app: tauri::AppHandle,
    creations: tauri::State<'_, crate::sidecar::CaseCreations>,
    host: String,
    request: Value,
    model_revision: Option<colm_model::VersionRef>,
) -> Result<Value, String> {
    let server = crate::remote::server_for(app.clone(), &host)?;
    let prepared = prepare_creation(
        &app,
        &creations,
        &server,
        &host,
        request,
        model_revision.as_ref(),
    )
    .await?;
    prepared.creation.check()?;
    let owner =
        crate::sidecar::ChildOwner::RemoteCreation(crate::sidecar::creation_key(&prepared.local)?);
    let generated = match command_owned(
        &app,
        &server,
        "remote-case-create",
        &prepared.request,
        model_revision.as_ref(),
        Some(owner.clone()),
    )
    .await
    {
        Ok(value) => value,
        Err(error) => return server_failed(prepared, error),
    };
    if !token_matches(&prepared, &generated) {
        return prepared
            .creation
            .finish(Err(TOKEN_MISMATCH.into()))
            .map(Value::String);
    }
    let result = async {
        let publish = finish_locally(&host, &prepared, &generated, model_revision.as_ref()).await?;
        command_owned(
            &app,
            &server,
            "remote-case-publish",
            &publish,
            None,
            Some(owner),
        )
        .await?;
        Ok(())
    }
    .await;
    let cleanup = match &result {
        Ok(()) => Ok(()),
        Err(_) => command(
            &app,
            &server,
            "remote-case-abort",
            &json!({"out":prepared.remote,"token":prepared.token}),
            None,
        )
        .await
        .map(|_| ()),
    };
    conclude(&host, prepared, result, cleanup)
}

/// Batches in flight, so the page can cancel one: batch id → (cancelled, local cache dirs).
#[derive(Default)]
pub struct RemoteCreationBatches(std::sync::Mutex<BTreeMap<String, (bool, Vec<String>)>>);

// A join failure can leave before the normal end of a batch.
struct BatchCleanup<'a> {
    batches: &'a RemoteCreationBatches,
    batch: &'a str,
}
impl Drop for BatchCleanup<'_> {
    fn drop(&mut self) {
        if let Ok(mut registry) = self.batches.0.lock() {
            registry.remove(self.batch);
        }
        crate::sidecar::allow_remote_creation(&format!("batch:{}", self.batch));
    }
}

/// Local finishing (model binding, preview) runs this many cases at a time.
const LOCAL_PARALLEL: usize = 8;

fn batch_results(output: &Value, expected: usize) -> Result<Vec<Result<Value, String>>, String> {
    let results = output["results"]
        .as_array()
        .filter(|results| results.len() == expected)
        .ok_or("服务器批量结果与请求数量不一致")?;
    Ok(results
        .iter()
        .map(|result| match (result.get("ok"), result.get("error")) {
            (Some(ok), _) => Ok(ok.clone()),
            (_, Some(error)) => Err(error.as_str().unwrap_or("服务器操作失败").to_owned()),
            _ => Err("服务器返回了无法识别的结果".into()),
        })
        .collect())
}

/// Creates many server cases with one engine check, one server lock and one SSH session per
/// step: create all, finish each locally (several at a time), publish all, abort the failures.
/// Returns one `{"ok": {dir, root, remote_dir}}` or `{"error": message}` per request, in order,
/// and reports `remote-create://progress` as `{batch, stage, done, total}`.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn remote_create_cases(
    app: tauri::AppHandle,
    creations: tauri::State<'_, crate::sidecar::CaseCreations>,
    batches: tauri::State<'_, RemoteCreationBatches>,
    host: String,
    requests: Vec<Value>,
    model_revision: Option<colm_model::VersionRef>,
    batch: String,
) -> Result<Vec<Value>, String> {
    use tauri::Emitter;
    let server = crate::remote::server_for(app.clone(), &host)?;
    let total = requests.len();
    let progress = |stage: &str, done: usize| {
        let _ = app.emit(
            "remote-create://progress",
            json!({"batch":batch,"stage":stage,"done":done,"total":total}),
        );
    };
    {
        let mut registry = batches.0.lock().map_err(|_| "batch registry poisoned")?;
        if registry.contains_key(&batch) {
            return Err("case creation batch is already running".into());
        }
        crate::sidecar::allow_remote_creation(&format!("batch:{batch}"));
        registry.insert(batch.clone(), (false, Vec::new()));
    }
    let _batch_cleanup = BatchCleanup {
        batches: &batches,
        batch: &batch,
    };
    let cancelled = || {
        batches
            .0
            .lock()
            .map(|registry| {
                registry
                    .get(&batch)
                    .is_some_and(|(cancelled, _)| *cancelled)
            })
            .unwrap_or(false)
    };
    let mut outcomes: Vec<Option<Result<Value, String>>> = (0..total).map(|_| None).collect();

    progress("prepare", 0);
    let mut prepared = Vec::new();
    for (index, request) in requests.into_iter().enumerate() {
        if cancelled() {
            outcomes[index] = Some(Err("算例创建已取消".into()));
            continue;
        }
        match prepare_creation(
            &app,
            &creations,
            &server,
            &host,
            request,
            model_revision.as_ref(),
        )
        .await
        {
            Ok(item) => {
                if let Ok(mut registry) = batches.0.lock() {
                    if let Some((_, dirs)) = registry.get_mut(&batch) {
                        dirs.push(item.local.clone());
                    }
                }
                prepared.push((index, item));
            }
            Err(error) => outcomes[index] = Some(Err(error)),
        }
        progress("prepare", index + 1);
    }

    progress("server", 0);
    let generated = if prepared.is_empty() {
        Vec::new()
    } else if cancelled() {
        prepared
            .iter()
            .map(|_| Err("case creation cancelled".into()))
            .collect()
    } else {
        let items = prepared
            .iter()
            .map(|(_, item)| item.request.clone())
            .collect::<Vec<_>>();
        match command_owned(
            &app,
            &server,
            "remote-case-create-batch",
            &json!({ "items": items }),
            model_revision.as_ref(),
            Some(crate::sidecar::ChildOwner::RemoteCreation(format!(
                "batch:{batch}"
            ))),
        )
        .await
        .and_then(|output| batch_results(&output, prepared.len()))
        {
            Ok(results) => results,
            // Nothing was confirmed: every case keeps its token for a retry.
            Err(error) => prepared.iter().map(|_| Err(error.clone())).collect(),
        }
    };

    // Finish locally, several at a time; each task owns its case and hands it back.
    let mut finished = Vec::new();
    let mut work = prepared.into_iter().zip(generated).peekable();
    let mut done = 0;
    progress("local", 0);
    while work.peek().is_some() {
        let mut tasks = Vec::new();
        for ((index, item), generated) in work.by_ref().take(LOCAL_PARALLEL) {
            match generated {
                Err(error) => outcomes[index] = Some(server_failed(item, error)),
                Ok(generated) if !token_matches(&item, &generated) => {
                    outcomes[index] = Some(
                        item.creation
                            .finish(Err(TOKEN_MISMATCH.into()))
                            .map(Value::String),
                    )
                }
                Ok(generated) => {
                    let host = host.clone();
                    let revision = model_revision.clone();
                    tasks.push(tauri::async_runtime::spawn(async move {
                        let publish =
                            finish_locally(&host, &item, &generated, revision.as_ref()).await;
                        (index, item, publish)
                    }));
                }
            }
        }
        for task in tasks {
            let (index, item, publish) = task.await.map_err(|e| e.to_string())?;
            finished.push((index, item, publish));
            done += 1;
            progress("local", done);
        }
    }

    progress("publish", 0);
    let ready = finished
        .iter()
        .filter_map(|(_, _, publish)| publish.as_ref().ok().cloned())
        .collect::<Vec<_>>();
    let mut published = if ready.is_empty() {
        Vec::new()
    } else if cancelled() {
        ready
            .iter()
            .map(|_| Err("case creation cancelled".into()))
            .collect()
    } else {
        match command_owned(
            &app,
            &server,
            "remote-case-publish-batch",
            &json!({ "items": ready }),
            None,
            Some(crate::sidecar::ChildOwner::RemoteCreation(format!(
                "batch:{batch}"
            ))),
        )
        .await
        .and_then(|output| batch_results(&output, ready.len()))
        {
            Ok(results) => results,
            Err(error) => ready.iter().map(|_| Err(error.clone())).collect(),
        }
    }
    .into_iter();
    let results = finished
        .into_iter()
        .map(|(index, item, publish)| {
            let result = publish
                .and_then(|_| published.next().unwrap_or(Err("缺少发布结果".into())))
                .map(|_| ());
            (index, item, result)
        })
        .collect::<Vec<_>>();

    // Abort every failure on the server in one call, then settle each case.
    let failed = results
        .iter()
        .filter(|(_, _, result)| result.is_err())
        .map(|(_, item, _)| json!({"out":item.remote,"token":item.token}))
        .collect::<Vec<_>>();
    let mut aborts = if failed.is_empty() {
        Vec::new()
    } else {
        match command(
            &app,
            &server,
            "remote-case-abort-batch",
            &json!({ "items": failed }),
            None,
        )
        .await
        .and_then(|output| batch_results(&output, failed.len()))
        {
            Ok(results) => results,
            Err(error) => failed.iter().map(|_| Err(error.clone())).collect(),
        }
    }
    .into_iter();
    for (index, item, result) in results {
        let cleanup = match &result {
            Ok(()) => Ok(()),
            Err(_) => aborts
                .next()
                .unwrap_or(Err("缺少清理结果".into()))
                .map(|_| ()),
        };
        outcomes[index] = Some(conclude(&host, item, result, cleanup));
    }
    progress("done", total);
    Ok(outcomes
        .into_iter()
        .map(|outcome| match outcome.unwrap_or(Err("未处理".into())) {
            Ok(value) => json!({ "ok": value }),
            Err(error) => json!({ "error": error }),
        })
        .collect())
}

/// Cancels a batch started by `remote_create_cases`: cases not yet published are aborted.
#[tauri::command]
pub async fn remote_create_cases_cancel(
    creations: tauri::State<'_, crate::sidecar::CaseCreations>,
    batches: tauri::State<'_, RemoteCreationBatches>,
    batch: String,
) -> Result<usize, String> {
    let dirs = {
        let mut registry = batches.0.lock().map_err(|_| "batch registry poisoned")?;
        let Some((cancelled, dirs)) = registry.get_mut(&batch) else {
            return Ok(0);
        };
        *cancelled = true;
        dirs.clone()
    };
    let creations = creations.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let stopped = crate::sidecar::cancel_remote_creation_children(&format!("batch:{batch}"))?;
        crate::sidecar::cancel_creations(&creations, &dirs).map(|local| local + stopped)
    })
    .await
    .map_err(|e| e.to_string())?
}

struct PreviewCleanup(PathBuf);
impl Drop for PreviewCleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(crate) struct SyncCommitted {
    pub(crate) cleanup_warning: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SyncFailure {
    /// Confirmed never committed on the server (local preflight error, remote validation error,
    /// or clean server-side rollback): safe to roll back local edits.
    Uncommitted(String),
    /// Remote outcome is unconfirmed (e.g. lost SSH receipt, network disconnect/timeout, or
    /// rollback failure): local edits must NOT be blindly rolled back.
    Uncertain(String),
}

impl SyncFailure {
    pub(crate) fn into_message(self) -> String {
        match self {
            Self::Uncommitted(msg) | Self::Uncertain(msg) => msg,
        }
    }
}

pub(crate) fn classify_remote_sync_error(err: String) -> SyncFailure {
    if err.contains("COLM_REMOTE_SYNC_UNCOMMITTED") {
        SyncFailure::Uncommitted(err)
    } else {
        SyncFailure::Uncertain(err)
    }
}

fn case_sync_mutex(key: PathBuf) -> Arc<tauri::async_runtime::Mutex<()>> {
    static CASE_SYNC_LOCKS: OnceLock<
        std::sync::Mutex<HashMap<PathBuf, Arc<tauri::async_runtime::Mutex<()>>>>,
    > = OnceLock::new();
    let mut map = CASE_SYNC_LOCKS
        .get_or_init(|| std::sync::Mutex::new(HashMap::new()))
        .lock()
        .expect("case sync lock table poisoned");
    Arc::clone(
        map.entry(key)
            .or_insert_with(|| Arc::new(tauri::async_runtime::Mutex::new(()))),
    )
}

/// Serialize concurrent local config mutations and remote syncs targeting the same case.
pub(crate) async fn with_case_sync_locks<F, T>(dirs: &[String], fut: F) -> T
where
    F: std::future::Future<Output = T>,
{
    // Canonical, unique, globally ordered keys prevent self-deadlock and AB/BA waits.
    let mutexes: Vec<_> = dirs
        .iter()
        .map(|dir| std::fs::canonicalize(dir).unwrap_or_else(|_| PathBuf::from(dir)))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .map(case_sync_mutex)
        .collect();
    let mut guards = Vec::with_capacity(mutexes.len());
    for mutex in &mutexes {
        guards.push(mutex.lock().await);
    }
    fut.await
}

fn finalize_sync_outcome<E>(
    remote_result: Result<(), E>,
    cleanup_result: Result<(), String>,
) -> Result<SyncCommitted, E> {
    remote_result?;
    Ok(SyncCommitted {
        cleanup_warning: cleanup_result.err(),
    })
}

pub(crate) async fn sync_case_unlocked(
    app: &tauri::AppHandle,
    dir: &str,
) -> Result<SyncCommitted, SyncFailure> {
    let Some((host, remote)) =
        crate::remote::server_case_owner(dir).map_err(SyncFailure::Uncommitted)?
    else {
        return Ok(SyncCommitted {
            cleanup_warning: None,
        });
    };
    let server = crate::remote::server_for(app.clone(), &host).map_err(SyncFailure::Uncommitted)?;
    let preview = crate::model::model_case_context_unleased(dir.to_owned(), None)
        .await
        .map_err(SyncFailure::Uncommitted)?;
    let preview_dir = PathBuf::from(&preview.entry.dir);
    let _preview_cleanup = PreviewCleanup(preview_dir.clone());
    let source_dir = PathBuf::from(dir);
    let result = async {
        let dir = preview_dir.as_path();
        let doc = colm_namelist::parse(
            &std::fs::read_to_string(dir.join("case.nml"))
                .map_err(|e| SyncFailure::Uncommitted(e.to_string()))?,
        )
        .map_err(|e| SyncFailure::Uncommitted(e.to_string()))?;
        let checks = merge_server_checks(
            crate::config::server_runtime_paths(&doc, &source_dir, None)
                .map_err(SyncFailure::Uncommitted)?,
            cdr_server_checks(dir, &remote).map_err(SyncFailure::Uncommitted)?,
        );
        let files = publish_files(dir, &remote).map_err(SyncFailure::Uncommitted)?;
        command(
            app,
            &server,
            "remote-case-sync",
            &json!({"out":remote,"files":files,"checks":checks}),
            None,
        )
        .await
        .map_err(classify_remote_sync_error)?;
        Ok(())
    }
    .await;
    let cleanup = std::fs::remove_dir_all(&preview_dir)
        .map_err(|e| format!("无法清理模型预览 {}: {e}", preview_dir.display()));
    finalize_sync_outcome(result, cleanup)
}

pub(crate) async fn sync_saved_case_unlocked(
    app: &tauri::AppHandle,
    dir: &str,
) -> Result<(), String> {
    let committed = sync_case_unlocked(app, dir)
        .await
        .map_err(SyncFailure::into_message)?;
    if let Some(warning) = committed.cleanup_warning {
        eprintln!("warning: {warning}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn batch_registration_is_removed_on_normal_and_failed_local_completion() {
        for panic in [false, true] {
            let batches = super::RemoteCreationBatches::default();
            let batch = "local-completion-test";
            batches
                .0
                .lock()
                .unwrap()
                .insert(batch.into(), (false, Vec::new()));
            let outcome = std::panic::catch_unwind(|| {
                let _cleanup = super::BatchCleanup {
                    batches: &batches,
                    batch,
                };
                if panic {
                    panic!("local task panicked");
                }
            });
            assert_eq!(outcome.is_err(), panic);
            assert!(!batches.0.lock().unwrap().contains_key(batch));
        }
    }

    #[test]
    fn a_case_created_on_a_server_is_recorded_under_its_project() {
        let ledger = colm_history::History::open(":memory:").unwrap();
        let mirror = "/cache/remote-projects/abc/AT-Neu";
        super::record_creation(&ledger, "tianhe", mirror, "/srv/colm/uuu/AT-Neu").unwrap();
        let page = ledger
            .query(&colm_history::Query {
                group_projects: true,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(page.total, 1);
        let project = page.items[0].project_group.as_ref().unwrap();
        assert_eq!(project.path, "/cache/remote-projects/abc");
        let created = &project.members[0].latest;
        assert_eq!(
            (created.kind.as_str(), created.status.as_str()),
            ("new", "succeeded")
        );
        assert_eq!(created.detail["action"], "remote-case-create");
        assert_eq!(created.host.as_deref(), Some("tianhe"));
    }

    use super::*;
    #[test]
    fn batch_results_keep_each_item_and_reject_a_short_answer() {
        let output = json!({"results":[{"ok":{"token":"a"}},{"error":"bad station"},{}]});
        let results = batch_results(&output, 3).unwrap();
        assert_eq!(results[0], Ok(json!({"token":"a"})));
        assert_eq!(results[1], Err("bad station".to_string()));
        assert!(results[2].is_err());
        assert!(batch_results(&output, 2).is_err());
        assert!(batch_results(&json!({}), 0).is_err());
    }
    #[test]
    fn publication_preserves_materialized_process_overrides() {
        let dir =
            std::env::temp_dir().join(format!("remote-effective-process-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("process")).unwrap();
        let _cleanup = PreviewCleanup(dir.clone());
        std::fs::write(
            dir.join("case.nml"),
            "&nl_colm\n DEF_SOLUTE_PARAM_FILES = 'process/frozen.nml'\n DEF_USE_BGC = .true.\n/\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("process/frozen.nml"),
            "&methane\n custom = 17\n/\n",
        )
        .unwrap();
        std::fs::write(
            dir.join(".colm-desktop.json"),
            r#"{"engine":"fortran","remote_directory":"/original","crop":true}"#,
        )
        .unwrap();
        let files = publish_files(&dir, "/server/case").unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&files[".colm-desktop.json"]).unwrap(),
            json!({"crop":true})
        );
        let case = colm_namelist::parse(&files["case.nml"]).unwrap();
        assert_eq!(
            case.get("DEF_SOLUTE_PARAM_FILES"),
            Some(&colm_namelist::Value::Str("frozen.nml".into()))
        );
        assert_eq!(
            case.get("DEF_USE_BGC"),
            Some(&colm_namelist::Value::Bool(true))
        );
        assert!(files["frozen.nml"].contains("custom = 17"));
    }

    #[test]
    fn preview_cleanup_runs_on_early_error() {
        let dir =
            std::env::temp_dir().join(format!("remote-preview-cleanup-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let failed = || -> Result<(), String> {
            let _cleanup = PreviewCleanup(dir.clone());
            Err("sync failed".into())
        };
        assert!(failed().is_err());
        assert!(!dir.exists());
    }

    #[test]
    fn apostrophe_paths_are_rebased_after_fortran_decoding() {
        let original = "&case\n forcing='/server/O''Brien/forcing.nml'\n/\n";
        let local =
            rewrite_namelist(original, |v| v.replace("/server/O'Brien", "/cache/local")).unwrap();
        let restored =
            rewrite_namelist(&local, |v| v.replace("/cache/local", "/server/O'Brien")).unwrap();
        let doc = colm_namelist::parse(&restored).unwrap();
        assert_eq!(
            doc.get("forcing"),
            Some(&colm_namelist::Value::Str(
                "/server/O'Brien/forcing.nml".into()
            ))
        );
    }

    #[test]
    fn windows_cache_prefixes_publish_as_server_paths() {
        let content = "forcing='C:\\cache\\case\\forcing.nml' history='C:/cache/case/history.nml' data='/data/site.nc'";
        assert_eq!(server_text(content, r"C:\cache\case", "/server/case"), "forcing='/server/case/forcing.nml' history='/server/case/history.nml' data='/data/site.nc'");
    }

    #[test]
    fn pending_creation_survives_retries_and_rejects_changed_inputs() {
        let path =
            std::env::temp_dir().join(format!("remote-pending-test-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let request = json!({"site":"/server/site.nc"});
        let token = pending_creation(&path, &request, None).unwrap();
        assert_eq!(pending_creation(&path, &request, None).unwrap(), token);
        assert!(pending_creation(&path, &json!({"site":"/other.nc"}), None).is_err());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn namelist_cache_rebases_only_configuration_and_rejects_traversal() {
        let dir = std::env::temp_dir().join(format!("colm-remote-cache-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let files = json!({"case.nml":"&case\n forcing='/server/case/forcing.nml'\n mesh='/server/case/mesh.nc'\n/\n", "forcing.nml":"&forcing\n path='/data/met'\n/\n"});
        write_files(&dir, &files, "/server/case").unwrap();
        let local = std::fs::read_to_string(dir.join("case.nml")).unwrap();
        assert!(local.contains(&dir.join("forcing.nml").to_string_lossy().replace('\\', "/")));
        assert!(local.contains("/server/case/mesh.nc"));
        assert_eq!(
            publish_files(&dir, "/server/case").unwrap()["case.nml"],
            files["case.nml"].as_str().unwrap()
        );
        assert!(write_files(
            &dir,
            &json!({"case.nml":"", "../outside.nml":"bad"}),
            "/server/case"
        )
        .is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn cache_identity_separates_hosts_and_projects_and_reuses_multisite_parent() {
        let base = Path::new("/cache");
        let (a, _) = cache_paths(base, "one", "/projects/a/site-a").unwrap();
        assert_eq!(a, cache_paths(base, "one", "/projects/a/site-b").unwrap().0);
        assert_ne!(a, cache_paths(base, "two", "/projects/a/site-a").unwrap().0);
        assert_ne!(a, cache_paths(base, "one", "/projects/b/site-a").unwrap().0);
        assert!(cache_paths(base, "one", "/projects/../a").is_err());
        assert!(cache_paths(base, "one", "relative/a").is_err());
    }
    #[test]
    fn publication_includes_owned_forcing_with_relative_reference() {
        let dir = std::env::temp_dir().join(format!("remote-owned-forcing-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let _cleanup = PreviewCleanup(dir.clone());
        std::fs::write(
            dir.join("case.nml"),
            "&nl_colm\n DEF_forcing_namelist='forcing.nml'\n/\n",
        )
        .unwrap();
        std::fs::write(dir.join("forcing.nml"), "&nl_colm_forcing\n DEF_dir_forcing='/server/data/'\n DEF_forcing%dataset='CUSTOM'\n/\n").unwrap();
        let files = publish_files(&dir, "/server/case").unwrap();
        let case = colm_namelist::parse(&files["case.nml"]).unwrap();
        assert_eq!(
            case.get("DEF_forcing_namelist"),
            Some(&colm_namelist::Value::Str("forcing.nml".into()))
        );
        let forcing = colm_namelist::parse(&files["forcing.nml"]).unwrap();
        assert_eq!(
            forcing.get("DEF_dir_forcing"),
            Some(&colm_namelist::Value::Str("/server/data/".into()))
        );
    }

    #[test]
    fn publish_files_handles_cdr_toml_flat_csv_and_rejects_relative_binary_assets() {
        let dir = std::env::temp_dir().join(format!("remote-cdr-sync-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let _cleanup = PreviewCleanup(dir.clone());
        std::fs::write(dir.join("case.nml"), "&nl_colm\n DEF_CASE_NAME='demo'\n/\n").unwrap();
        std::fs::write(dir.join("psd.csv"), "diameter_um,mass_fraction\n10,1.0\n").unwrap();
        std::fs::write(
            dir.join("cdr.toml"),
            "[cdr]\nenabled = true\n[erw.feedstock]\npsd_csv = \"psd.csv\"\n[erw.soil]\nsoil_ph_file = \"/server/cdr/soil.nc\"\nsoilgrids_dir = \"/server/cdr/soilgrids\"\n",
        )
        .unwrap();
        let files = publish_files(&dir, "/server/demo").unwrap();
        assert!(files.contains_key("cdr.toml"));
        assert!(files.contains_key("psd.csv"));
        let checks = cdr_server_checks(&dir, "/server/demo").unwrap();
        assert_eq!(
            checks,
            vec![
                json!({"path": "/server/cdr/soilgrids", "directory": true}),
                json!({"path": "/server/cdr/soil.nc", "directory": false}),
            ]
        );

        // Unexpanded tilde, relative paths, Windows drive paths, and '..' traversal must fail when enabled.
        for bad_path in [
            "inputs/soil.nc",
            "~/soil.nc",
            r"C:\data\soil.nc",
            "/server/../secret.nc",
        ] {
            std::fs::write(
                dir.join("cdr.toml"),
                format!("[cdr]\nenabled = true\n[erw.soil]\nsoil_ph_file = {bad_path:?}\n"),
            )
            .unwrap();
            assert!(
                publish_files(&dir, "/server/demo").is_err(),
                "expected invalid server CDR path {bad_path:?} to be rejected"
            );
            assert!(cdr_server_checks(&dir, "/server/demo").is_err());
        }

        // Disabled cdr.toml still publishes cleanly without asset errors or checks.
        std::fs::write(
            dir.join("cdr.toml"),
            "[cdr]\nenabled = false\n[erw.soil]\nsoil_ph_file = \"inputs/soil.nc\"\n",
        )
        .unwrap();
        assert!(publish_files(&dir, "/server/demo")
            .unwrap()
            .contains_key("cdr.toml"));
        assert!(cdr_server_checks(&dir, "/server/demo").unwrap().is_empty());

        // Quoted section headers, quoted keys, dotted keys, and inline tables must all be parsed
        // by a real TOML parser rather than line-by-line string splitting.
        std::fs::write(
            dir.join("cdr.toml"),
            r#"
cdr.enabled = true

[erw."soil"]
"soil_ph_file" = '/server/cdr/quoted_ph.nc'
'soilgrids_dir' = "/server/cdr/quoted_sg"

[erw]
river = { "background_file" = "/server/cdr/inline_glorich.csv" }
"#,
        )
        .unwrap();
        let quoted_checks = cdr_server_checks(&dir, "/server/demo").unwrap();
        assert_eq!(
            quoted_checks,
            vec![
                json!({"path": "/server/cdr/quoted_sg", "directory": true}),
                json!({"path": "/server/cdr/quoted_ph.nc", "directory": false}),
                json!({"path": "/server/cdr/inline_glorich.csv", "directory": false}),
            ]
        );

        // Quoted relative/invalid paths inside inline tables or quoted headers must be rejected.
        std::fs::write(
            dir.join("cdr.toml"),
            r#"
[cdr]
"enabled" = true

[erw."soil"]
"soil_ph_file" = "inputs/quoted_relative.nc"
"#,
        )
        .unwrap();
        assert!(publish_files(&dir, "/server/demo").is_err());
        assert!(cdr_server_checks(&dir, "/server/demo").is_err());
    }

    #[test]
    fn finalize_sync_outcome_keeps_remote_commit_when_local_preview_cleanup_fails() {
        let committed = super::finalize_sync_outcome(
            Ok::<(), String>(()),
            Err("cleanup permission denied".into()),
        )
        .expect("committed remote sync must remain Ok when local preview cleanup fails");
        assert_eq!(
            committed.cleanup_warning.as_deref(),
            Some("cleanup permission denied")
        );

        let clean = super::finalize_sync_outcome(Ok::<(), String>(()), Ok(())).unwrap();
        assert!(clean.cleanup_warning.is_none());

        let failed = super::finalize_sync_outcome(Err("ssh timeout".to_owned()), Ok(()));
        assert!(matches!(failed, Err(ref msg) if msg == "ssh timeout"));
    }

    #[test]
    fn lock_case_sync_serializes_concurrent_saves_for_same_case() {
        use std::sync::{Arc, Mutex};

        let root = std::env::temp_dir().join(format!("colm-sync-lock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let dir_str = root.to_str().unwrap().to_owned();
        let events = Arc::new(Mutex::new(Vec::new()));

        tauri::async_runtime::block_on(async {
            let run_task =
                |label: &'static str, delay_ms: u64, dir: String, log: Arc<Mutex<Vec<String>>>| {
                    tauri::async_runtime::spawn(async move {
                        let mut dirs = [format!("{dir}/."), format!("{dir}/other"), dir];
                        if label == "b" {
                            dirs.swap(0, 1);
                        }
                        super::with_case_sync_locks(&dirs, async move {
                            log.lock().unwrap().push(format!("enter:{label}"));
                            let _ = tauri::async_runtime::spawn_blocking(move || {
                                std::thread::sleep(std::time::Duration::from_millis(delay_ms));
                            })
                            .await;
                            log.lock().unwrap().push(format!("exit:{label}"));
                        })
                        .await;
                    })
                };
            let t1 = run_task("a", 40, dir_str.clone(), Arc::clone(&events));
            let t2 = run_task("b", 10, dir_str.clone(), Arc::clone(&events));
            t1.await.unwrap();
            t2.await.unwrap();
        });

        let recorded = events.lock().unwrap().clone();
        assert_eq!(recorded.len(), 4);
        assert!(
            (recorded[0] == "enter:a"
                && recorded[1] == "exit:a"
                && recorded[2] == "enter:b"
                && recorded[3] == "exit:b")
                || (recorded[0] == "enter:b"
                    && recorded[1] == "exit:b"
                    && recorded[2] == "enter:a"
                    && recorded[3] == "exit:a"),
            "concurrent case saves must not interleave inside lock_case_sync: {recorded:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn classify_remote_sync_error_distinguishes_uncommitted_from_lost_receipt() {
        assert_eq!(
            super::classify_remote_sync_error(
                "COLM_REMOTE_SYNC_UNCOMMITTED: missing server input".into()
            ),
            super::SyncFailure::Uncommitted(
                "COLM_REMOTE_SYNC_UNCOMMITTED: missing server input".into()
            )
        );
        assert_eq!(
            super::classify_remote_sync_error("ssh connection reset before exit receipt".into()),
            super::SyncFailure::Uncertain("ssh connection reset before exit receipt".into())
        );
    }
}
