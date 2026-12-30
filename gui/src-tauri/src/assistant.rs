//! AI 助手（docs/design-ai-assistant.md）：启动 `colm-agent` sidecar，经 stdio JSONL 转发消息与事件。
//!
//! 这里只做转发与设置：对话循环、工具、审批规则都在 `colm-agent` 里。API Key 存在应用配置目录的
//! `assistant-keys.json`（三个平台一样，Unix 上 0600），文件格式由 `colm-agent` 管：窗口进程只在
//! “保存 Key”那一刻经 stdin 把它交过去，Key 不回传前端。

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{Emitter, Manager};

use crate::sidecar::{register_child, ChildOwner};

/// 运行中的 `colm-agent`。
#[derive(Default)]
pub struct AssistantProcess {
    startup: Mutex<Option<String>>,
    managed_failure: Mutex<Option<String>>,
    inner: Mutex<Option<(Child, ChildStdin)>>,
    ui_requests: Arc<Mutex<PendingUiRequests>>,
}

#[derive(Default)]
struct PendingUiRequests {
    generation: u64,
    requests: std::collections::BTreeMap<String, PendingUiRequest>,
    approvals: std::collections::BTreeMap<String, String>,
}

fn register_approval_request(
    pending: &mut PendingUiRequests,
    generation: u64,
    value: &mut Value,
) -> Result<(), String> {
    if pending.generation != generation {
        return Err("stale assistant process".into());
    }
    let original = value["id"]
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= 160 && !id.contains(char::is_control))
        .ok_or("invalid approval identity")?
        .to_owned();
    let scoped = format!("{generation}:{original}");
    if pending.approvals.contains_key(&scoped) || pending.approvals.len() >= 128 {
        return Err("duplicate or excessive approval requests".into());
    }
    pending.approvals.insert(scoped.clone(), original);
    value["id"] = json!(scoped);
    Ok(())
}

struct PendingUiRequest {
    original_id: String,
    audit: Option<colm_history::Event>,
}

fn register_ui_request(
    pending: &mut PendingUiRequests,
    generation: u64,
    value: &mut Value,
) -> Result<(), String> {
    if generation != pending.generation {
        return Err("stale assistant process".into());
    }
    let original_id = value["id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("UI request has no ID")?
        .to_owned();
    let id = format!("{generation}:{original_id}");
    if pending.requests.contains_key(&id) || pending.requests.len() >= 128 {
        return Err("duplicate or excessive pending UI requests".into());
    }
    let action = value["action"].as_str().ok_or("UI request has no action")?;
    let target = if action == "workspace_remote" {
        value["args"]["operation"].as_str()
    } else {
        value["args"]["target"].as_str()
    };
    let audit = crate::history::assistant_ui_start(&id, action, target)?;
    pending
        .requests
        .insert(id.clone(), PendingUiRequest { original_id, audit });
    value["id"] = json!(id);
    Ok(())
}

impl AssistantProcess {
    /// 应用退出时结束它（stdin 一关它就会自己退出）。
    pub fn stop(&self) {
        if let Ok(mut startup) = self.startup.lock() {
            *startup = None;
        }
        if let Ok(mut guard) = self.inner.lock() {
            if let Ok(mut pending) = self.ui_requests.lock() {
                pending.generation = pending.generation.wrapping_add(1);
                pending.requests.clear();
                pending.approvals.clear();
            }
            if let Some((mut child, mut stdin)) = guard.take() {
                // 先发取消、关 stdin，让 agent 自己结束正在跑的命令组（cli_long 轮询 cancel 标志）；
                // 等不到退出再按进程组强杀，避免它启动的运行变成孤儿（GUI 审查 B-07）。
                let _ = writeln!(stdin, "{{\"type\":\"cancel\"}}");
                let _ = stdin.flush();
                drop(stdin);
                let mut exited = false;
                for _ in 0..20 {
                    match child.try_wait() {
                        Ok(Some(_)) => {
                            exited = true;
                            break;
                        }
                        _ => std::thread::sleep(std::time::Duration::from_millis(100)),
                    }
                }
                if !exited {
                    let pid = child.id();
                    if crate::sidecar::terminate_process_tree(pid).is_err() {
                        // 进程组已经退出或没有权限时退回单进程 kill；至少不留这个直接子进程。
                        let _ = child.kill();
                    }
                    let _ = child.wait();
                }
            }
        }
    }
}

/// 应用托管的本机 Xerj 节点。只存在窗口进程内：
/// - 只有用户显式选择 managed 且启用检索时才启动；绝不自动下载/升级二进制；
/// - 数据目录、端口与 `admin.key` 都属于应用自己，退出/停止时只结束自己启动的进程组；
/// - 用户已有的节点走 external 模式，这里不探测也不碰。
#[derive(Default, Clone)]
pub struct ManagedXerj {
    lifecycle: Arc<Mutex<()>>,
    inner: Arc<Mutex<Option<crate::xerj_manager::ManagedNode>>>,
    /// 最近一次启动/停止/版本不符的原因，供设置面板解释；绝不含 key。
    detail: Arc<Mutex<Option<String>>>,
}

pub(crate) fn reuse_managed_endpoint(
    node: &mut Option<crate::xerj_manager::ManagedNode>,
    config_key: &str,
) -> Option<String> {
    // 只有还在运行且启动配置仍匹配当前设置才复用；端口/二进制路径改了必须重启（A-01）。
    if let Some(live) = node
        .as_ref()
        .filter(|node| node.status().running && node.config_key() == config_key)
    {
        return Some(live.endpoint());
    }
    *node = None;
    None
}

/// 由当前设置和应用位置拼出托管节点启动配置（启动与保存设置共用）。
fn managed_config(
    app: &tauri::AppHandle,
    settings: &AssistantSettings,
) -> Result<crate::xerj_manager::ManagedConfig, String> {
    let starts: Vec<PathBuf> = [
        app.path().resource_dir().ok(),
        agent_path().parent().map(PathBuf::from),
        std::env::current_exe()
            .ok()
            .and_then(|path| path.parent().map(PathBuf::from)),
    ]
    .into_iter()
    .flatten()
    .collect();
    Ok(crate::xerj_manager::ManagedConfig {
        binary_path: settings.retrieval.binary_path.clone(),
        // 按固定 Xerj 版本隔离数据目录：应用升级换随包版本时，新版本从空索引开始重建，
        // 绝不复用旧版本写下的索引/数据（Xerj 的存储格式不保证跨版本兼容）。
        data_dir: data_dir(app)?.join("xerj").join(xerj_data_dir_name()),
        preferred_port: settings.retrieval.port,
        extra_binary_dirs: starts,
        ready_timeout: crate::xerj_manager::DEFAULT_READY_TIMEOUT,
    })
}

impl ManagedXerj {
    /// 运行中节点的启动配置指纹；没节点/锁失效时为 None。
    pub(crate) fn config_key(&self) -> Option<String> {
        self.inner
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().map(|node| node.config_key().to_string()))
    }

    /// 当前设置对应的节点状态（设置面板轮询/按钮显示）。external 模式不发起网络探测。
    pub fn status_value(&self, settings: &AssistantSettings) -> Value {
        let pinned = crate::xerj_manager::PINNED_XERJ_RELEASE;
        if settings.retrieval.mode != "managed" {
            return json!({
                "mode": "external",
                "running": false,
                "endpoint": settings.retrieval.endpoint,
                "port": Value::Null,
                "version": Value::Null,
                "pinned_version": pinned,
                "pinned_match": Value::Null,
                "binary": Value::Null,
                "data_dir": Value::Null,
                "detail": "使用用户自行运行的 Xerj 节点；应用不启动也不停止它",
            });
        }
        let status = self
            .inner
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().map(|node| node.status()));
        match status {
            Some(status) => {
                let mut value = serde_json::to_value(status).unwrap_or_default();
                value["mode"] = json!("managed");
                value["pinned_version"] = json!(pinned);
                value
            }
            None => json!({
                "mode": "managed",
                "running": false,
                "endpoint": Value::Null,
                "port": Value::Null,
                "version": Value::Null,
                "pinned_version": pinned,
                "pinned_match": Value::Null,
                "binary": Value::Null,
                "data_dir": Value::Null,
                "detail": self
                    .detail
                    .lock()
                    .ok()
                    .and_then(|detail| detail.clone())
                    .unwrap_or_else(|| "节点未启动；首次发送、保存设置或点「启动节点」时应用会启动它".into()),
            }),
        }
    }

    // The node may finish warming after chat proceeds without retrieval. Don't queue more
    // launches behind it, or a retry could resurrect a node after the user stops it.
    fn start_for_chat(
        &self,
        timeout: Duration,
        start: impl FnOnce(&Self) -> Result<String, String> + Send + 'static,
    ) -> Result<String, String> {
        let node = self.clone();
        let (send, receive) = std::sync::mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("xerj-warmup".into())
            .spawn(move || {
                let result = node
                    .lifecycle
                    .try_lock()
                    .map_err(|error| match error {
                        std::sync::TryLockError::WouldBlock => {
                            "Xerj 节点正在启动或停止，请稍后重试".to_owned()
                        }
                        std::sync::TryLockError::Poisoned(_) => "Xerj 节点启动锁失效".to_owned(),
                    })
                    .and_then(|_guard| start(&node));
                let _ = send.send(result);
            })
            .map_err(|e| format!("无法启动 Xerj 后台任务：{e}"))?;
        receive.recv_timeout(timeout).map_err(|error| match error {
            std::sync::mpsc::RecvTimeoutError::Timeout => {
                "等待 Xerj 节点启动超时，后台仍在准备。请稍后查询状态。".to_owned()
            }
            std::sync::mpsc::RecvTimeoutError::Disconnected => "Xerj 启动任务中断".to_owned(),
        })?
    }

    /// Both callers check managed mode and hold the lifecycle lock while starting the node.
    fn ensure_started_locked(
        &self,
        app: &tauri::AppHandle,
        settings: &AssistantSettings,
    ) -> Result<String, String> {
        let config = managed_config(app, settings)?;
        let config_key = crate::xerj_manager::managed_config_key(&config);
        {
            let mut guard = self
                .inner
                .lock()
                .map_err(|_| "Xerj 节点状态锁失效".to_string())?;
            if let Some(endpoint) = reuse_managed_endpoint(&mut guard, &config_key) {
                return Ok(endpoint);
            }
        }
        let node = crate::xerj_manager::ManagedNode::start(config).inspect_err(|error| {
            if let Ok(mut detail) = self.detail.lock() {
                *detail = Some(error.clone());
            }
        })?;
        let endpoint = node.endpoint();
        // 应用自己数据目录里的 admin.key 交给 agent 的现有 secrets（按 endpoint 存），
        // key 值只经 stdin，不经过 WebView、设置文件或日志。
        store_retrieval_key(app, &endpoint, &node.api_key())?;
        if let Ok(mut detail) = self.detail.lock() {
            *detail = if node.pinned_match() == Some(false) {
                Some(format!(
                    "节点版本 {} 与验收固定版本 {} 不同：可继续使用，但需人工替换为固定版本并重跑验收；应用不会自动升级",
                    node.version().unwrap_or_else(|| "unknown".into()),
                    crate::xerj_manager::PINNED_XERJ_RELEASE,
                ))
            } else {
                None
            };
        }
        if let Ok(mut guard) = self.inner.lock() {
            *guard = Some(node);
        }
        Ok(endpoint)
    }

    pub(crate) fn stop(&self) {
        let _lifecycle = self.lifecycle.lock().ok();
        let node = self.inner.lock().ok().and_then(|mut guard| guard.take());
        if let Some(mut node) = node {
            if let Err(error) = node.stop() {
                if let Ok(mut detail) = self.detail.lock() {
                    *detail = Some(error);
                }
            }
        }
    }

    /// 供 `spawn_blocking` 使用的独立句柄（与 Tauri state 共享同一个节点与该节点内的 Arc）。
    pub(crate) fn handle(&self) -> Self {
        Self {
            lifecycle: Arc::clone(&self.lifecycle),
            inner: Arc::clone(&self.inner),
            detail: Arc::clone(&self.detail),
        }
    }
}

/// 托管节点数据目录的版本子目录名：只保留文件系统安全字符，其余替换为 `_`。
/// 应用升级换了随包 Xerj 版本时必须用新目录（旧索引/存储格式不保证兼容），
/// 这一层与 `xerj_manager` 的二进制探测共同实现“装好即用、版本不混用”。
pub(crate) fn xerj_data_dir_name() -> String {
    crate::xerj_manager::PINNED_XERJ_RELEASE
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_') {
                ch
            } else {
                '_'
            }
        })
        .collect()
}

/// 把应用托管的 Xerj key 交给 `colm-agent` 写进本地 Key 文件（与 assistant_set_key 同一条路径）。
fn store_retrieval_key(app: &tauri::AppHandle, endpoint: &str, key: &str) -> Result<(), String> {
    if key.trim().is_empty() {
        return Err("托管 Xerj 节点没有生成 API key".into());
    }
    let mut command = key_command(app, "--set-key", endpoint)?;
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start {}: {e}", agent_path().display()))?;
    child
        .stdin
        .take()
        .ok_or("no stdin")?
        .write_all(format!("{}\n", key.trim()).as_bytes())
        .map_err(|e| e.to_string())?;
    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
    }
}

/// Xerj 文档检索设置（应用级，不随 API 服务商 profile 切换）。默认关闭；字段与
/// `crates/colm-agent/src/retrieval.rs` 的 `RetrievalSettings` 一一对应（mode/binary_path/port
/// 只由窗口进程使用，不传给 agent），旧 `assistant.json` 没有这个对象时整份按默认关闭加载。
/// Key 不在这里：external 模式沿用 `assistant-keys.json` 按 endpoint 登记；managed 模式由应用
/// 自己读取应用数据目录里的 `admin.key` 并登记，不需要用户输入。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RetrievalSettings {
    #[serde(default)]
    pub enabled: bool,
    /// 新配置默认 managed；旧配置已有 retrieval 但缺 mode 时保留 external 节点。
    #[serde(default = "legacy_retrieval_mode")]
    pub mode: String,
    #[serde(default = "default_retrieval_endpoint")]
    pub endpoint: String,
    #[serde(default = "default_retrieval_index")]
    pub index: String,
    #[serde(default = "default_retrieval_timeout_ms")]
    pub timeout_ms: u64,
    /// managed 模式的可选 Xerj 二进制路径；空 = 依次探测 COLM_XERJ_BINARY、资源目录、PATH。
    #[serde(default)]
    pub binary_path: Option<String>,
    /// managed 模式的首选端口；空 = 自动选连续 3 个空闲 loopback 端口（Xerj 还会占用 +1/+2）。
    #[serde(default)]
    pub port: Option<u16>,
}

impl Default for RetrievalSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            mode: "managed".into(),
            endpoint: default_retrieval_endpoint(),
            index: default_retrieval_index(),
            timeout_ms: default_retrieval_timeout_ms(),
            binary_path: None,
            port: None,
        }
    }
}

fn legacy_retrieval_mode() -> String {
    "external".into()
}

fn default_retrieval_endpoint() -> String {
    "http://127.0.0.1:9200".into()
}

fn default_retrieval_index() -> String {
    "colm-docs-v1".into()
}

fn default_retrieval_timeout_ms() -> u64 {
    1500
}

/// 历史仓库数据设置（U01/U02）：范围用于告诉模型该用哪份历史；两个路径是用户自己已有的
/// Desktop / 官方 CoLM 检出目录。`auto` 交给 CLI 的默认仓库缓存；`selected` 表示当前页面/冻结
/// 模型选中的源码。路径为 null 表示让 CLI 用 `history-root/repos/<key>`。旧 `assistant.json`
/// 没有这个对象时整份按默认值加载。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistorySettings {
    /// "auto"|"selected"|"desktop"|"upstream"|"both"；默认 auto。
    #[serde(default = "default_history_scope")]
    pub scope: String,
    /// 用户选择的 Desktop 本地仓库绝对路径；None = 用 CLI 默认的 history-root 缓存。
    #[serde(default)]
    pub desktop_path: Option<String>,
    /// 用户选择的官方 CoLM 本地仓库绝对路径；None = 用 CLI 默认的 history-root 缓存。
    #[serde(default)]
    pub upstream_path: Option<String>,
}

impl Default for HistorySettings {
    fn default() -> Self {
        Self {
            scope: default_history_scope(),
            desktop_path: None,
            upstream_path: None,
        }
    }
}

fn default_history_scope() -> String {
    "auto".into()
}

const HISTORY_SCOPES: [&str; 5] = ["auto", "selected", "desktop", "upstream", "both"];

impl HistorySettings {
    /// 明显错误先挡住：范围必须是约定枚举；路径要么 null，要么绝对且是现有目录。
    /// 这里不要求一定是 git 根（CLI 会用仓库身份核验），也不做网络访问。
    fn validate(&self) -> Result<(), String> {
        if !HISTORY_SCOPES.contains(&self.scope.as_str()) {
            return Err(format!("历史仓库范围只能是 {}", HISTORY_SCOPES.join("、")));
        }
        for (label, path) in [
            ("Desktop", &self.desktop_path),
            ("官方 CoLM", &self.upstream_path),
        ] {
            let Some(path) = path else { continue };
            if path.is_empty()
                || path.chars().count() > 4096
                || path.chars().any(char::is_control)
                || !Path::new(path).is_absolute()
            {
                return Err(format!(
                    "{label} 历史仓库路径须为绝对路径、不能含控制字符（留空由 CLI 使用默认缓存）"
                ));
            }
            if !Path::new(path).is_dir() {
                return Err(format!("{label} 历史仓库路径不存在或不是目录：{path}"));
            }
        }
        Ok(())
    }
}

/// 助手设置（不含 Key），存在配置目录的 `assistant.json`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssistantSettings {
    pub base_url: String,
    pub model: String,
    /// 当前端点/模型/协议的上下文窗口（token）。None = 用文档确认的预设，未知模型则发送前要求填写。
    #[serde(default)]
    pub context_window: Option<u64>,
    #[serde(default)]
    pub provider_id: String,
    #[serde(default = "default_api_format")]
    pub api_format: String,
    #[serde(default = "default_api_options")]
    pub api_options: Value,
    #[serde(default = "default_output_tokens")]
    pub max_output_tokens: u32,
    #[serde(default = "default_timeout")]
    pub timeout_seconds: u64,
    #[serde(default)]
    pub strict: bool,
    #[serde(default)]
    pub api_profiles: std::collections::BTreeMap<String, ApiProfile>,
    /// 服务商对应的思考开关；`None` 用服务端默认。
    #[serde(default)]
    pub thinking: Option<bool>,
    /// 服务商和模型对应的思考强度；`None` 用服务端默认。
    #[serde(default)]
    pub reasoning_effort: Option<String>,
    /// 运行操作的审批：`ask` 每次询问（审批卡可选本会话不再询问），`auto` 直接执行。
    #[serde(default = "default_approval")]
    pub approval: String,
    /// 联网搜索（DeepSeek 原生搜索，用 DeepSeek 的 Key）与读网页。
    #[serde(default = "default_web_search")]
    pub web_search: bool,
    /// 每个会话最多多少条用户消息；0 = 不限（B-12 的会话预算）。
    #[serde(default = "default_session_turn_limit")]
    pub session_turn_limit: u32,
    /// 每个会话累计 prompt+completion token 上限；0 = 不限。
    #[serde(default = "default_session_token_limit")]
    pub session_token_limit: u64,
    /// 后端：API 服务或用户本机配置的 Codex、Claude Code、OpenCode。
    #[serde(default = "default_backend")]
    pub backend: String,
    /// Xerj 文档检索（可选，应用级）：关闭时完全不访问本机 Xerj。
    #[serde(default)]
    pub retrieval: RetrievalSettings,
    /// 历史仓库数据范围与用户已有的 Desktop/官方 CoLM 检出路径（U01/U02）。
    #[serde(default)]
    pub history: HistorySettings,
    /// 天河 LLM 底线：用户确认“当前 base_url 不在天河上运行 LLM”时保存的规范化端点。
    /// 端点改变后必须重新确认；后端用规范化后的 exact match 二次校验（不能只在界面上做）。
    #[serde(default)]
    pub model_endpoint_ack: Option<String>,
    /// 天河 LLM 底线：用户确认外部后端（Codex/Claude Code/OpenCode）不会在天河上
    /// 直接运行 DeepSeek 等 LLM。
    #[serde(default)]
    pub external_llm_ack: bool,
    /// 用户已确认过“数据会发给模型服务商”的那个服务地址。
    #[serde(default)]
    pub egress_acknowledged: Option<String>,
    /// 外部后端各自的模型与思考强度；OpenCode 使用 provider/model 与模型 variant。
    #[serde(default)]
    pub external: std::collections::BTreeMap<String, ExternalChoice>,
}

/// Each API service retains its own editable configuration; credentials stay in the key file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiProfile {
    pub base_url: String,
    pub model: String,
    /// 这份配置自己的窗口；直接改模型/地址/协议时前端清空，只有恢复完整匹配的 profile 才取回。
    #[serde(default)]
    pub context_window: Option<u64>,
    #[serde(default)]
    pub thinking: Option<bool>,
    #[serde(default)]
    pub reasoning_effort: Option<String>,
    #[serde(default = "default_api_format")]
    pub api_format: String,
    #[serde(default = "default_api_options")]
    pub api_options: Value,
    #[serde(default = "default_output_tokens")]
    pub max_output_tokens: u32,
    #[serde(default = "default_timeout")]
    pub timeout_seconds: u64,
    #[serde(default)]
    pub strict: bool,
}

fn default_api_format() -> String {
    "chat_completions".into()
}
fn default_api_options() -> Value {
    json!({})
}
fn default_output_tokens() -> u32 {
    16384
}
fn default_timeout() -> u64 {
    600
}

impl AssistantSettings {
    fn api_profile(&self) -> ApiProfile {
        ApiProfile {
            base_url: self.base_url.clone(),
            model: self.model.clone(),
            context_window: self.context_window,
            thinking: self.thinking,
            reasoning_effort: self.reasoning_effort.clone(),
            api_format: self.api_format.clone(),
            api_options: self.api_options.clone(),
            max_output_tokens: self.max_output_tokens,
            timeout_seconds: self.timeout_seconds,
            strict: self.strict,
        }
    }
}

/// 外部后端的模型与思考强度。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalChoice {
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
}

impl Default for AssistantSettings {
    fn default() -> Self {
        Self {
            base_url: "https://api.deepseek.com".into(),
            model: "deepseek-flash".into(),
            context_window: None,
            provider_id: "deepseek".into(),
            api_format: default_api_format(),
            api_options: default_api_options(),
            max_output_tokens: default_output_tokens(),
            timeout_seconds: default_timeout(),
            strict: false,
            api_profiles: Default::default(),
            thinking: None,
            reasoning_effort: None,
            approval: default_approval(),
            web_search: default_web_search(),
            session_turn_limit: default_session_turn_limit(),
            session_token_limit: default_session_token_limit(),
            backend: default_backend(),
            retrieval: RetrievalSettings::default(),
            history: HistorySettings::default(),
            model_endpoint_ack: None,
            external_llm_ack: false,
            egress_acknowledged: None,
            external: Default::default(),
        }
    }
}

fn default_approval() -> String {
    "ask".into()
}

fn default_web_search() -> bool {
    true
}

fn default_session_turn_limit() -> u32 {
    100
}

fn default_session_token_limit() -> u64 {
    5_000_000
}

fn default_backend() -> String {
    "builtin".into()
}

const BACKENDS: [&str; 4] = ["builtin", "codex", "claude_code", "opencode"];

fn settings_path(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    let dir = app
        .path()
        .app_config_dir()
        .map_err(|e| format!("找不到配置目录：{e}"))?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    Ok(dir.join("assistant.json"))
}

/// 本地 Key 文件。
fn key_file(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    Ok(settings_path(app)?.with_file_name("assistant-keys.json"))
}

fn data_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("找不到数据目录：{e}"))?
        .join("assistant");
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    Ok(dir)
}

/// `colm-agent` 与 `colm-cli` 放在一起。
fn agent_path() -> PathBuf {
    let name = if cfg!(windows) {
        "colm-agent.exe"
    } else {
        "colm-agent"
    };
    let cli = crate::sidecar::resolve_cli();
    match cli.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        Some(dir) => dir.join(name),
        None => PathBuf::from(name),
    }
}

const PROVIDERS: [&str; 9] = [
    "deepseek",
    "openai",
    "anthropic",
    "grok",
    "glm",
    "gemini",
    "kimi",
    "qwen",
    "custom",
];

pub(crate) fn validate_api_address(base_url: &str) -> Result<(), String> {
    let url = tauri::Url::parse(base_url.trim()).map_err(|_| "服务地址不是有效的网址")?;
    let local = matches!(
        url.host_str(),
        Some("localhost" | "127.0.0.1" | "[::1]" | "::1")
    );
    if url.host_str().is_none() || !(url.scheme() == "https" || (url.scheme() == "http" && local)) {
        return Err("服务地址必须是 https://，或本机的 http://127.0.0.1 / localhost".into());
    }
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("服务地址不能含用户名、密码、查询参数或片段；API Key 单独保存".into());
    }
    Ok(())
}

fn validate_api_profile(profile: &ApiProfile) -> Result<(), String> {
    validate_api_address(&profile.base_url)?;
    if profile.model.trim().is_empty()
        || profile.model.len() > 256
        || profile.model.contains(char::is_whitespace)
    {
        return Err("请填写不含空白的模型名（最多 256 字节）".into());
    }
    if !matches!(
        profile.api_format.as_str(),
        "chat_completions" | "responses" | "anthropic"
    ) {
        return Err("不支持这个 API 接口格式".into());
    }
    if !(1..=3600).contains(&profile.timeout_seconds)
        || !(1..=1_000_000).contains(&profile.max_output_tokens)
    {
        return Err("超时须为 1–3600 秒，最大输出须为 1–1000000 token".into());
    }
    // 窗口是预算的唯一依据，空着表示交给内置的已确认预设；显式值必须有合理下界，
    // 否则输出预留加安全余量就占满窗口，任何请求都发不出去。
    if profile
        .context_window
        .is_some_and(|window| !(1_024..=10_000_000).contains(&window))
    {
        return Err("上下文窗口须为 1024–10000000 token，留空表示使用内置预设".into());
    }
    if profile.reasoning_effort.as_ref().is_some_and(|e| {
        e.is_empty() || e.len() > 32 || !e.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
    }) {
        return Err("思考程度须为不超过 32 字节的英文档位名".into());
    }
    let options = profile
        .api_options
        .as_object()
        .ok_or("额外参数须为 JSON 对象")?;
    if profile.api_options.to_string().len() > 16384 {
        return Err("额外参数超过 16 KiB".into());
    }
    if options.keys().any(|key| {
        matches!(
            key.to_ascii_lowercase().as_str(),
            "model"
                | "messages"
                | "input"
                | "instructions"
                | "system"
                | "tools"
                | "stream"
                | "api_key"
                | "authorization"
                | "headers"
                | "store"
                | "include"
                | "previous_response_id"
        )
    }) {
        return Err("额外参数不能覆盖模型、对话、工具、流式设置或凭据".into());
    }
    Ok(())
}

fn validate_api_reasoning(profile: &ApiProfile, provider: &str) -> Result<(), String> {
    let url = tauri::Url::parse(&profile.base_url).map_err(|_| "服务地址不是有效的网址")?;
    let provider = if provider.is_empty() {
        match url.host_str() {
            Some("api.openai.com") => "openai",
            Some("api.anthropic.com") => "anthropic",
            Some("generativelanguage.googleapis.com") => "gemini",
            Some("open.bigmodel.cn" | "api.z.ai") => "glm",
            Some("api.moonshot.cn" | "api.moonshot.ai") => "kimi",
            Some(host)
                if host == "dashscope.aliyuncs.com"
                    || host == "dashscope-intl.aliyuncs.com"
                    || host.ends_with(".dashscope.aliyuncs.com")
                    || host.ends_with(".maas.aliyuncs.com") =>
            {
                "qwen"
            }
            _ => "custom",
        }
    } else {
        provider
    };
    let model = profile.model.as_str();
    let sol = provider == "openai" && model == "gpt-6.1-sol";
    let sonnet = provider == "anthropic" && model == "claude-sonnet-5-5";
    let gemini = provider == "gemini" && matches!(model, "gemini-3.7-flash" | "gemini-3.8-flash");
    let glm = provider == "glm" && matches!(model, "glm-5.3" | "glm-5.3-flash" | "glm-5.3-flashx");
    let kimi = provider == "kimi" && model == "kimi-k3";
    let qwen = provider == "qwen"
        && matches!(
            model,
            "qwen3.8-max"
                | "qwen3.8-max-0902"
                | "qwen3.8-flash"
                | "qwen3.8-2.4t-a95b"
                | "qwen3.8-27b"
                | "qwen3.8-omni-flash"
        );
    if (sol || sonnet || gemini || glm || kimi || (qwen && model == "qwen3.8-2.4t-a95b"))
        && profile.thinking == Some(false)
    {
        return Err(format!(
            "{model} 不支持关闭思考，请改用服务默认或支持的思考强度"
        ));
    }
    if sol && profile.api_format != "responses" {
        return Err("gpt-6.1-sol 的助手工具调用须使用 Responses 接口".into());
    }
    if sol
        && ["temperature", "top_p", "top_logprobs", "logprobs"]
            .iter()
            .any(|key| profile.api_options.get(*key).is_some())
    {
        return Err(
            "gpt-6.1-sol 的思考模式不支持 temperature、top_p 或 logprobs 等采样选项，请移除".into(),
        );
    }
    if sonnet && profile.api_format != "anthropic" {
        return Err("claude-sonnet-5-5 须使用 Anthropic Messages 接口".into());
    }
    let efforts: &[&str] = if sol || sonnet {
        &["low", "medium", "high", "xhigh", "max"]
    } else if gemini {
        &["low", "medium", "high"]
    } else if glm || kimi {
        &["low", "high", "max"]
    } else if qwen {
        &["none", "minimal", "low", "medium", "high", "xhigh", "max"]
    } else {
        return Ok(());
    };
    let extra_effort = match profile.api_format.as_str() {
        "responses" => &profile.api_options["reasoning"]["effort"],
        "anthropic" => &profile.api_options["output_config"]["effort"],
        _ => &profile.api_options["reasoning_effort"],
    };
    if !extra_effort.is_null() && !extra_effort.is_string() {
        return Err("额外参数的思考强度须为字符串".into());
    }
    for effort in [profile.reasoning_effort.as_deref(), extra_effort.as_str()]
        .into_iter()
        .flatten()
    {
        if !efforts.contains(&effort) {
            return Err(format!(
                "{model} 不支持思考强度 {effort:?}；可用：{}",
                efforts.join("、")
            ));
        }
    }
    let effective_effort = extra_effort
        .as_str()
        .or(profile.reasoning_effort.as_deref());
    let thinking = profile.api_options["thinking"]["type"].as_str();
    if sonnet {
        if profile.api_options.get("tool_choice").is_some()
            && !matches!(
                profile.api_options["tool_choice"]["type"].as_str(),
                Some("auto" | "none")
            )
        {
            return Err(
                "Claude Sonnet 5.5 的 tool_choice 仅支持 auto 或 none，不支持 any 或强制指定工具"
                    .into(),
            );
        }
        if profile
            .api_options
            .get("temperature")
            .is_some_and(|value| value.as_f64() != Some(1.0))
        {
            return Err("Claude Sonnet 5.5 仅接受默认温度，请省略 temperature 或设为 1".into());
        }
        if thinking.is_some_and(|mode| !matches!(mode, "adaptive" | "between_tools")) {
            return Err(
                "Claude Sonnet 5.5 仅支持 adaptive 或 between_tools，不能使用 disabled".into(),
            );
        }
        if thinking == Some("between_tools") && matches!(effective_effort, Some("xhigh" | "max")) {
            return Err("Claude Sonnet 5.5 的 between_tools 仅支持 low、medium、high".into());
        }
    } else if (glm || kimi) && thinking == Some("disabled") {
        return Err(format!("{model} 不支持关闭思考"));
    }
    if gemini {
        let config = profile.api_options["extra_body"]["google"]
            .get("thinking_config")
            .or_else(|| profile.api_options["google"].get("thinking_config"));
        if let Some(level) = config.and_then(|config| config.get("thinking_level")) {
            if !matches!(level.as_str(), Some("low" | "medium" | "high")) {
                return Err(format!(
                    "{model} 的 thinking_level 仅支持 low、medium、high"
                ));
            }
        }
    }
    if qwen {
        let sends_effort = profile.thinking == Some(false) || effective_effort.is_some();
        if sends_effort && profile.api_options.get("thinking_budget").is_some() {
            return Err("Qwen 3.8 的 reasoning_effort 不能与 thinking_budget 同时设置".into());
        }
        if profile.thinking == Some(false)
            && extra_effort.as_str().is_some_and(|effort| effort != "none")
        {
            return Err("Qwen 3.8 关闭思考与额外思考强度冲突；关闭请用 none".into());
        }
        if model == "qwen3.8-2.4t-a95b"
            && (effective_effort == Some("none") || profile.api_options["enable_thinking"] == false)
        {
            return Err("qwen3.8-2.4t-a95b 不支持关闭思考".into());
        }
    }
    Ok(())
}

/// Claude Code 的 `--effort` 可选值（Claude Code 2.1.293）；Codex 的可选值随模型而定，由 `model/list` 给出。
const CLAUDE_EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

/// 优先使用当前应用资源中的文档；开发运行才从二进制和工作目录向上找仓库。
pub(crate) fn docs_root(starts: &[PathBuf]) -> Option<PathBuf> {
    let is_docs = |docs: &PathBuf| docs.join("design-ai-assistant.md").is_file();
    starts
        .iter()
        .flat_map(|start| {
            [
                Some(start.join("docs")),
                start.parent().map(|p| p.join("Resources/docs")),
            ]
        })
        .flatten()
        .find(is_docs)
        .or_else(|| {
            starts
                .iter()
                .find_map(|start| start.ancestors().map(|dir| dir.join("docs")).find(is_docs))
        })
}

/// 设置校验：服务地址只接受 https，或本机回环的 http（本地模型）。
/// 数据外发确认的规范化目标：必须与前端 `egressTarget` 完全一致。内置后端联网时额外写明
/// 搜索请求会发往 DeepSeek Search API；外部后端用它们自带的搜索/模型，目标就是后端本身。
pub(crate) fn egress_target(settings: &AssistantSettings) -> String {
    let model = match settings.backend.as_str() {
        "builtin" => settings.base_url.clone(),
        "opencode" => format!(
            "opencode:{}",
            settings
                .external
                .get("opencode")
                .and_then(|choice| choice.model.clone())
                .unwrap_or_default()
        ),
        backend => backend.to_owned(),
    };
    if settings.backend == "builtin" && settings.web_search {
        format!("{model} (web search & fetch: DeepSeek APIs)")
    } else {
        model
    }
}

/// 后端也要校验数据外发确认：只靠前端调用点的话，绕过面板的直接 invoke（e2e、脚本、未来调用）
/// 就能在用户没看过提示时把消息和页面上下文发出去（GUI 审查 B-03）。
pub(crate) fn require_egress_acknowledged(settings: &AssistantSettings) -> Result<(), String> {
    let target = egress_target(settings);
    if settings.egress_acknowledged.as_deref() != Some(target.as_str()) {
        return Err("请先确认数据外发目标（模型服务与联网搜索）后再使用助手。".into());
    }
    Ok(())
}

/// 天河 LLM 底线（用户明确要求）：保存设置、启动助手都必须先过这里，任何模型/工具参数都
/// 无法关闭它。`builtin` 端点按 host 分类；`external` 后端检查它会读取的环境变量并核对
/// 用户确认项。
fn validate_model_endpoint(settings: &AssistantSettings) -> Result<(), String> {
    validate_model_endpoint_with(settings, &crate::llm_guard::external_endpoint_hints())
}

/// 供测试注入 hints 的版本（不依赖进程环境）。
pub(crate) fn validate_model_endpoint_with(
    settings: &AssistantSettings,
    hints: &[crate::llm_guard::ExternalHint],
) -> Result<(), String> {
    use crate::llm_guard::{classify_llm_endpoint, normalize_endpoint, Verdict};
    if settings.backend == "builtin" {
        let guard = classify_llm_endpoint(&settings.base_url)?;
        match guard.verdict {
            Verdict::Blocked => return Err(guard.message),
            Verdict::NeedsConfirmation => {
                let normalized = normalize_endpoint(&settings.base_url)?;
                if settings.model_endpoint_ack.as_deref().map(str::trim)
                    != Some(normalized.as_str())
                {
                    return Err(format!(
                        "{} 请在设置里勾选“该端点不在天河上运行 LLM”后再保存或启动。",
                        guard.message
                    ));
                }
            }
            Verdict::Allowed => {}
        }
        return Ok(());
    }
    // 外部后端（Codex/Claude Code/OpenCode）会继承进程环境，模型端点可能由这些变量决定。
    let blocked: Vec<&crate::llm_guard::ExternalHint> = hints
        .iter()
        .filter(|hint| hint.verdict == Verdict::Blocked)
        .collect();
    if !blocked.is_empty() {
        let details = blocked
            .iter()
            .map(|hint| match &hint.host {
                Some(host) => format!("{}（{host}）", hint.variable),
                None => hint.variable.clone(),
            })
            .collect::<Vec<_>>()
            .join("、");
        return Err(format!(
            "检测到外部后端的模型服务端点疑似位于天河：{details}。软件底线：禁止在天河上直接运行 DeepSeek 等 LLM；请清除对应的环境变量或改用官方云服务。"
        ));
    }
    if !settings.external_llm_ack {
        return Err(
            "使用外部后端前，请确认这些外部工具不会在天河上直接运行 DeepSeek 等 LLM（设置里的确认项）。"
                .into(),
        );
    }
    Ok(())
}

/// 保存设置前的完整校验：格式 + 天河 LLM 底线。blocked 端点不得落盘；
/// needs_confirmation 端点必须带规范化后的精确确认。
fn validate_for_save(settings: &AssistantSettings) -> Result<(), String> {
    validate_settings(settings)?;
    validate_model_endpoint(settings)
}

/// 启动前的完整校验：格式、天河 LLM 底线、数据外发确认。保存过的设置可能被手工改过或来自
/// 旧版本，每次启动/构造 Configure 前都必须重新走一遍（不是只在保存时检查）。
fn validate_for_start(settings: &AssistantSettings) -> Result<(), String> {
    validate_settings(settings)?;
    validate_model_endpoint(settings)?;
    require_egress_acknowledged(settings)
}

/// Xerj 文档检索的格式校验（与 `crates/colm-agent/src/retrieval.rs` 的 `validate` 同一套规则）。
/// 只连本机回环的 http，且必须写明端口：9200 不是 http 的默认端口，漏写端口会打到别的服务上。
/// 即使当前关闭也校验 —— 关着时存进非法值、等到打开才发现就太晚了。
fn validate_retrieval(settings: &RetrievalSettings) -> Result<(), String> {
    let url =
        tauri::Url::parse(settings.endpoint.trim()).map_err(|_| "Xerj 服务地址不是有效的网址")?;
    if url.scheme() != "http"
        || !matches!(
            url.host_str(),
            Some("localhost" | "127.0.0.1" | "[::1]" | "::1")
        )
    {
        return Err(
            "Xerj 服务地址只能是本机回环的 http://127.0.0.1、http://localhost 或 http://[::1]"
                .into(),
        );
    }
    if url.port().is_none() {
        return Err("Xerj 服务地址必须写明端口，例如 http://127.0.0.1:9200".into());
    }
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !matches!(url.path(), "" | "/")
    {
        return Err("Xerj 服务地址不能含用户名、密码、路径、查询参数或片段（可带末尾斜杠）".into());
    }
    // 索引名会被拼进 URL 和 ES 索引，只允许 ES 安全字符；首字符不能是 -/_（避免被当成选项或特殊名）。
    let index = settings.index.as_str();
    let index_valid = index.len() <= 64
        && index
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        && index.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-')
        });
    if !index_valid {
        return Err(
            "Xerj 索引名只能含小写字母、数字、下划线或连字符，1–64 字节，且以字母或数字开头".into(),
        );
    }
    if !(100..=10_000).contains(&settings.timeout_ms) {
        return Err("Xerj 检索超时须为 100–10000 毫秒".into());
    }
    if !matches!(settings.mode.as_str(), "external" | "managed") {
        return Err("Xerj 接入方式只能是「使用已运行的本机节点」或「由应用启动并管理节点」".into());
    }
    if let Some(path) = settings.binary_path.as_deref() {
        let path = path.trim();
        if path.is_empty() || path.chars().count() > 4096 || path.chars().any(char::is_control) {
            return Err("Xerj 二进制路径不能为空、不能含控制字符（最多 4096 字符）".into());
        }
        if !std::path::Path::new(path).is_absolute() {
            return Err("Xerj 二进制路径须为绝对路径；留空则由应用自动探测".into());
        }
    }
    if let Some(port) = settings.port {
        if !(1024..=65_000).contains(&port) {
            return Err("Xerj 首选端口须为 1024–65000 的整数；留空则自动选择".into());
        }
    }
    Ok(())
}

pub(crate) fn validate_settings(settings: &AssistantSettings) -> Result<(), String> {
    validate_api_profile(&settings.api_profile())?;
    if !settings.provider_id.is_empty() && !PROVIDERS.contains(&settings.provider_id.as_str()) {
        return Err("没有这个 API 服务预设；其他服务请选择自定义".into());
    }
    for (id, profile) in &settings.api_profiles {
        if !PROVIDERS.contains(&id.as_str()) {
            return Err(format!("没有这个 API 服务预设：{id}"));
        }
        validate_api_profile(profile)?;
    }
    if !BACKENDS.contains(&settings.backend.as_str()) {
        return Err(format!("后端只能是 {}", BACKENDS.join("、")));
    }
    if settings.backend == "builtin" {
        validate_api_reasoning(&settings.api_profile(), &settings.provider_id)?;
    }
    if !matches!(settings.approval.as_str(), "ask" | "auto") {
        return Err("审批方式只能是 ask 或 auto".into());
    }
    if settings.session_turn_limit > 100_000 || settings.session_token_limit > 1_000_000_000 {
        return Err("会话上限过大".into());
    }
    validate_retrieval(&settings.retrieval)?;
    settings.history.validate()?;
    for (backend, choice) in &settings.external {
        if !matches!(backend.as_str(), "codex" | "claude_code" | "opencode") {
            return Err(format!("没有这个外部后端：{backend}"));
        }
        // 这两个值会成为 CLI 的参数，不能像选项、不能含空白。
        for value in [&choice.model, &choice.effort].into_iter().flatten() {
            if value.is_empty() || value.starts_with('-') || value.contains(char::is_whitespace) {
                return Err(format!("模型名或思考强度不合法：{value:?}"));
            }
        }
        if backend == "claude_code" {
            if let Some(effort) = &choice.effort {
                if !CLAUDE_EFFORTS.contains(&effort.as_str()) {
                    return Err(format!(
                        "Claude Code 的思考强度只能是 {}",
                        CLAUDE_EFFORTS.join("、")
                    ));
                }
            }
        }
        if backend == "opencode" {
            if let Some(model) = &choice.model {
                if !valid_opencode_model(model) {
                    return Err("OpenCode 模型须为 provider/model".into());
                }
            }
        }
    }
    if settings.backend == "opencode"
        && settings
            .external
            .get("opencode")
            .and_then(|c| c.model.as_deref())
            .is_none()
    {
        return Err("请先选择 OpenCode 模型。".into());
    }
    Ok(())
}

fn valid_opencode_model(model: &str) -> bool {
    model.len() <= 256
        && model
            .split_once('/')
            .is_some_and(|(provider, name)| !provider.is_empty() && !name.is_empty())
        && !model.contains(['?', '#', '\\'])
}

/// 读取助手设置。文件不存在 = 首次使用，返回默认值；存在但读取/解析失败时返回带路径和
/// 错误摘要的可报告错误 —— 不能静默用默认值，否则下一次保存会把用户原文件覆盖掉（U05）。
fn load_settings_file(path: &Path) -> Result<AssistantSettings, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str::<AssistantSettings>(&text).map_err(|error| {
            format!(
                "助手设置文件无法解析：{}（{error}）。原文件未改动，请修正或备份后重试。",
                path.display()
            )
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Ok(AssistantSettings::default())
        }
        Err(error) => Err(format!(
            "无法读取助手设置文件 {}：{error}。原文件未改动。",
            path.display()
        )),
    }
}

fn load_assistant_settings(app: &tauri::AppHandle) -> Result<AssistantSettings, String> {
    load_settings_file(&settings_path(app)?)
}

#[tauri::command]
pub fn assistant_settings(app: tauri::AppHandle) -> Result<AssistantSettings, String> {
    load_assistant_settings(&app)
}

fn reset_broken_settings(path: &Path) -> Result<PathBuf, String> {
    let original = std::fs::read(path).map_err(|e| e.to_string())?;
    if serde_json::from_slice::<AssistantSettings>(&original).is_ok() {
        return Err("设置可以正常读取，未执行重置 / Settings are readable; reset refused".into());
    }
    let backup = path.with_file_name(format!(
        "assistant.corrupt-{}.json.bak",
        colm_history::Event::start("settings-backup").operation_id
    ));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&backup).map_err(|e| e.to_string())?;
    file.write_all(&original).map_err(|e| e.to_string())?;
    file.sync_all().map_err(|e| e.to_string())?;
    if std::fs::read(path).map_err(|e| e.to_string())? != original {
        return Err(
            "设置文件已变化，请重新读取 / Settings changed; reload before resetting".into(),
        );
    }
    crate::config::write_export_text_atomic(
        path,
        serde_json::to_string_pretty(&AssistantSettings::default()).map_err(|e| e.to_string())?,
    )?;
    Ok(backup)
}

#[tauri::command]
pub fn assistant_reset_settings(app: tauri::AppHandle) -> Result<String, String> {
    reset_broken_settings(&settings_path(&app)?).map(|path| path.display().to_string())
}

#[tauri::command]
pub async fn assistant_save_settings(
    app: tauri::AppHandle,
    managed: tauri::State<'_, ManagedXerj>,
    settings: AssistantSettings,
) -> Result<(), String> {
    // 先按原文件读一次：解析失败就拒绝保存，绝不把用户手改坏的配置静默覆盖掉。
    load_assistant_settings(&app)?;
    // 天河 LLM 底线：blocked 或未确认的端点不得落盘（不能靠界面检查绕过）。
    validate_for_save(&settings)?;
    let path = settings_path(&app)?;
    let event = crate::history::start(
        "assistant_settings",
        None,
        json!({
            "backend":settings.backend,"api_format":settings.api_format,"model":settings.model,
            "approval":settings.approval,
        }),
    )?;
    // 与 remote.json 同理：替换而不是原地截断重写。
    let result = crate::config::write_export_text_atomic(
        &path,
        serde_json::to_string_pretty(&settings).map_err(|e| e.to_string())?,
    );
    let outcome = finish_assistant_action(&event, result);
    if outcome.is_ok() {
        // 保存后：关检索/切 external 要停掉应用自己启动的节点；managed 配置（端口/二进制路径）
        // 改了就停掉旧节点，下次启动按新配置起（A-01）。
        let keep = settings.retrieval.enabled && settings.retrieval.mode == "managed";
        let stale = if keep {
            match managed_config(&app, &settings) {
                Ok(config) => {
                    managed.config_key().as_deref()
                        != Some(crate::xerj_manager::managed_config_key(&config).as_str())
                }
                Err(_) => true,
            }
        } else {
            true
        };
        if stale {
            // 停止托管节点要等 lifecycle 锁（节点正在启动时最长 ~20s）和 TERM 超时；放到阻塞
            // 线程池，避免节点启停期间保存设置卡住 IPC/主线程（GUI 审查 F-A-01）。保存结果不等它；
            // 失败只写进节点 detail，下一次状态轮询会显示。
            let node = managed.handle();
            tauri::async_runtime::spawn_blocking(move || node.stop())
                .await
                .ok();
        }
    }
    outcome
}

fn finish_assistant_action(
    event: &colm_history::Event,
    result: Result<(), String>,
) -> Result<(), String> {
    let mut end = event.next(
        colm_history::EventPhase::Finished,
        if result.is_ok() {
            "succeeded"
        } else {
            "failed"
        },
    );
    // Transport errors may contain secrets; the UI gets the original error, the ledger only its presence.
    if result.is_err() {
        end.detail["error_present"] = json!(true);
    }
    colm_history::History::open_default()
        .and_then(|history| history.append(&end))
        .map_err(|e| format!("assistant action outcome could not be recorded: {e}"))?;
    result
}

fn key_command(
    app: &tauri::AppHandle,
    flag: &str,
    base_url: &str,
) -> Result<std::process::Command, String> {
    let mut command = std::process::Command::new(agent_path());
    command
        .arg("--key-file")
        .arg(key_file(app)?)
        .args([flag, base_url]);
    colm_kernel::run::no_console(&mut command);
    Ok(command)
}

/// 用 `colm-agent` 的会话子命令读写历史（不需要 Key，助手进程不在也能用）。
async fn session_command(app: &tauri::AppHandle, args: Vec<String>) -> Result<String, String> {
    let mut command = std::process::Command::new(agent_path());
    command.arg("--data-dir").arg(data_dir(app)?).args(args);
    colm_kernel::run::no_console(&mut command);
    tauri::async_runtime::spawn_blocking(move || {
        let output = command
            .output()
            .map_err(|e| format!("cannot start {}: {e}", agent_path().display()))?;
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// 读一份附件最多等这么久：64 MB、300 页的 PDF 在本机几十秒内能抽完，旧 `.doc` 转换器自己另有 60 s 上限。
const DOCUMENT_EXTRACT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

/// 本地文档附件：后端弹文件对话框，让 `colm-agent` 抽用户亲自选的那份 PDF/DOCX/DOC/文本，原件不经过网络。
/// 返回 `{path, name, title, text, pages, truncated, warnings}`；取消时返回空。路径不由前端传入：原来的
/// `assistant_extract_document(path)` 收任意路径、认 `.json`，前端就能把明文存 Key 的 `assistant-keys.json`
/// 抽出来发给模型服务（DeepSeek 改动复查，同 `pick_parameter_file`）。
#[tauri::command]
pub async fn assistant_pick_document(app: tauri::AppHandle) -> Result<Option<Value>, String> {
    let Some(path) = crate::recent::pick_file(
        app,
        "assistant-attachment".into(),
        Some("pdf,docx,doc,txt,md,markdown,csv,json".into()),
    )
    .await
    else {
        return Ok(None);
    };
    let mut command = std::process::Command::new(agent_path());
    command
        .arg("--extract-document")
        .arg(&path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    colm_kernel::run::top_level_sidecar(&mut command);
    tauri::async_runtime::spawn_blocking(move || {
        let child = command
            .spawn()
            .map_err(|e| format!("cannot start {}: {e}", agent_path().display()))?;
        // 抽取要有上限：损坏或巨大的 PDF、卡住的 .doc 转换器会让附件一直"读取中"（GUI 审查 D-07）。
        let pid = child.id();
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(child.wait_with_output());
        });
        let output = match receiver.recv_timeout(DOCUMENT_EXTRACT_TIMEOUT) {
            Ok(output) => output.map_err(|e| e.to_string())?,
            Err(_) => {
                let _ = crate::sidecar::terminate_process_tree(pid);
                return Err(format!(
                    "reading the document took longer than {} seconds and was stopped",
                    DOCUMENT_EXTRACT_TIMEOUT.as_secs()
                ));
            }
        };
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
        }
        let mut document: Value =
            serde_json::from_slice(&output.stdout).map_err(|e| e.to_string())?;
        let name = std::path::Path::new(&path)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.clone());
        document["path"] = Value::String(path);
        document["name"] = Value::String(name);
        Ok(Some(document))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// 本机外部后端的安装与配置状态（问 CLI 自己，不读凭据）。
#[tauri::command]
pub async fn assistant_backend_status(app: tauri::AppHandle) -> Result<Value, String> {
    let mut command = std::process::Command::new(agent_path());
    command
        .arg("--backend-status")
        .arg("--data-dir")
        .arg(data_dir(&app)?);
    colm_kernel::run::no_console(&mut command);
    tauri::async_runtime::spawn_blocking(move || {
        let output = command
            .output()
            .map_err(|e| format!("cannot start {}: {e}", agent_path().display()))?;
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
        }
        serde_json::from_slice(&output.stdout).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// 文档索引操作只有两种：查状态、强制重建。其它值来自前端拼错或旧调用方，直接拒绝，
/// 不要把它们当成"未知命令"悄悄发给 agent。
fn validate_docs_index_action(action: &str) -> Result<(), String> {
    if matches!(action, "status" | "refresh") {
        Ok(())
    } else {
        Err(format!(
            "文档索引操作只能是 status 或 refresh，收到 {action:?}"
        ))
    }
}

fn docs_index_message(action: &str) -> Value {
    json!({ "type": "docs_index", "action": action })
}

/// 让助手查询/重建 Xerj 文档索引。GUI 只发请求，构建与 HTTP 都在 `colm-agent` 里；
/// 结果经 `assistant://event` 的 `docs_index_status` 回来，前端不轮询。
#[tauri::command]
pub fn assistant_docs_index(
    process: tauri::State<'_, AssistantProcess>,
    action: String,
) -> Result<(), String> {
    request_docs_index(&process, &action)
}

fn request_docs_index(process: &AssistantProcess, action: &str) -> Result<(), String> {
    validate_docs_index_action(action)?;
    // A failed managed startup sends retrieval=None. The agent would report this as
    // disabled, hiding the startup failure until the next successful configure.
    let failure = process.managed_failure.lock().map_err(|e| e.to_string())?;
    if let Some(error) = failure.as_ref() {
        return Err(error.clone());
    }
    let event = crate::history::start("assistant_docs_index", None, json!({"action": &action}))?;
    let result = send(process, &docs_index_message(action));
    drop(failure);
    finish_assistant_action(&event, result)
}

/// 托管节点操作只有三种：查状态、启动、停止。拼错或旧调用方直接拒绝，不静默当成 status。
fn validate_xerj_node_action(action: &str) -> Result<(), String> {
    if matches!(action, "status" | "start" | "stop") {
        Ok(())
    } else {
        Err(format!(
            "Xerj 节点操作只能是 start、stop 或 status，收到 {action:?}"
        ))
    }
}

/// 应用托管的 Xerj 节点：查询状态、启动、停止。managed 模式由窗口进程启动固定版本二进制并
/// 自己保管 `admin.key`；版本不符只提示不阻断，绝不自动下载/替换/升级。external 模式不探测用户节点。
#[tauri::command]
pub async fn assistant_xerj_node(
    app: tauri::AppHandle,
    managed: tauri::State<'_, ManagedXerj>,
    action: String,
) -> Result<Value, String> {
    validate_xerj_node_action(&action)?;
    let settings = load_assistant_settings(&app)?;
    match action.as_str() {
        "status" => Ok(managed.status_value(&settings)),
        "start" => {
            if settings.retrieval.mode != "managed" {
                return Err(
                    "当前接入方式是「使用已运行的本机节点」；先选择「由应用启动并管理节点」再启动"
                        .into(),
                );
            }
            let node = managed.handle();
            let settings_for_start = settings.clone();
            let app_for_start = app.clone();
            let result = tauri::async_runtime::spawn_blocking(move || {
                let _guard = node
                    .lifecycle
                    .lock()
                    .map_err(|_| "Xerj 节点启动锁失效".to_string())?;
                node.ensure_started_locked(&app_for_start, &settings_for_start)
            })
            .await
            .map_err(|e| e.to_string())?;
            result?;
            let refreshed = load_assistant_settings(&app)?;
            Ok(managed.status_value(&refreshed))
        }
        "stop" => {
            let node = managed.handle();
            tauri::async_runtime::spawn_blocking(move || node.stop())
                .await
                .map_err(|e| e.to_string())?;
            Ok(managed.status_value(&settings))
        }
        other => Err(format!(
            "Xerj 节点操作只能是 start、stop 或 status，收到 {other:?}"
        )),
    }
}

/// 本机 Codex 可用的模型与各自支持的思考强度（`colm-agent --codex-models` 问 Codex 自己）。
#[tauri::command]
pub async fn assistant_codex_models(app: tauri::AppHandle) -> Result<Value, String> {
    external_models(&app, "--codex-models").await
}

/// OpenCode 已配置的服务商模型与 variant；不发送模型请求。
#[tauri::command]
pub async fn assistant_opencode_models(app: tauri::AppHandle) -> Result<Value, String> {
    external_models(&app, "--opencode-models").await
}

async fn external_models(app: &tauri::AppHandle, flag: &str) -> Result<Value, String> {
    let mut command = std::process::Command::new(agent_path());
    command.arg(flag).arg("--data-dir").arg(data_dir(app)?);
    colm_kernel::run::no_console(&mut command);
    tauri::async_runtime::spawn_blocking(move || {
        let output = command
            .output()
            .map_err(|e| format!("cannot start {}: {e}", agent_path().display()))?;
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
        }
        serde_json::from_slice(&output.stdout).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// 历史会话列表，最近的在前。
#[tauri::command]
pub async fn assistant_sessions(app: tauri::AppHandle) -> Result<Value, String> {
    let text = session_command(&app, vec!["--list-sessions".into()]).await?;
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

/// 从已保存的会话读取最近发送的用户输入（从旧到新）。
#[tauri::command]
pub async fn assistant_input_history(app: tauri::AppHandle) -> Result<Vec<String>, String> {
    let text = session_command(&app, vec!["--input-history".into()]).await?;
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

/// 一个历史会话的对话记录。
#[tauri::command]
pub async fn assistant_transcript(app: tauri::AppHandle, id: String) -> Result<Value, String> {
    let text = session_command(&app, vec!["--transcript".into(), id]).await?;
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn assistant_delete_session(app: tauri::AppHandle, id: String) -> Result<(), String> {
    session_command(&app, vec!["--delete-session".into(), id])
        .await
        .map(|_| ())
}

/// 引导模式：把窗口执行界面请求的结果回给助手。
#[derive(Serialize)]
pub struct UiResultDelivery {
    warning: Option<String>,
}

fn deliver_ui_result(
    send: impl FnOnce() -> Result<(), String>,
    audit: impl FnOnce() -> Result<(), String>,
) -> Result<UiResultDelivery, String> {
    send()?;
    // Once delivered, an audit failure must not invite replaying the UI action.
    Ok(UiResultDelivery {
        warning: audit().err(),
    })
}

#[tauri::command]
pub fn assistant_ui_result(
    process: tauri::State<'_, AssistantProcess>,
    id: String,
    ok: bool,
    result: Value,
) -> Result<UiResultDelivery, String> {
    let (generation, request) = {
        let mut pending = process.ui_requests.lock().map_err(|e| e.to_string())?;
        let request = pending
            .requests
            .remove(&id)
            .ok_or("unregistered or already answered UI request")?;
        (pending.generation, request)
    };
    deliver_ui_result(
        || {
            send_in_generation(
                &process,
                Some(generation),
                &json!({ "type": "ui_result", "id": request.original_id, "ok": ok, "result": result }),
            )
        },
        || match request.audit {
            Some(event) => crate::history::assistant_ui_finish(&event, ok, &result),
            None => Ok(()),
        },
    )
}

/// 让正在运行的助手续接一个历史会话。
#[tauri::command]
pub fn assistant_resume(
    process: tauri::State<'_, AssistantProcess>,
    id: String,
) -> Result<(), String> {
    send(&process, &json!({ "type": "resume_session", "id": id }))
}

/// 把 Key 交给 `colm-agent` 存进本地 Key 文件（经 stdin，不出现在命令行或日志里）。
/// 存好后结束正在运行的助手进程：它缓存着旧 Key，下次发送时用新 Key 重启。
#[tauri::command]
pub async fn assistant_set_key(
    app: tauri::AppHandle,
    base_url: String,
    key: String,
) -> Result<(), String> {
    if key.trim().is_empty() {
        return Err("Key 是空的".into());
    }
    validate_api_address(&base_url)?;
    let mut command = key_command(&app, "--set-key", &base_url)?;
    let event = crate::history::start("assistant_key", None, json!({"action":"set"}))?;
    let result = tauri::async_runtime::spawn_blocking(move || {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("cannot start {}: {e}", agent_path().display()))?;
        child
            .stdin
            .take()
            .ok_or("no stdin")?
            .write_all(format!("{}\n", key.trim()).as_bytes())
            .map_err(|e| e.to_string())?;
        let output = child.wait_with_output().map_err(|e| e.to_string())?;
        if output.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
        }
    })
    .await
    .map_err(|e| e.to_string())
    .and_then(|result| result);
    if result.is_ok() {
        let handle = app.clone();
        tauri::async_runtime::spawn_blocking(move || handle.state::<AssistantProcess>().stop())
            .await
            .map_err(|e| e.to_string())?;
        let _ = app.emit("assistant://event", json!({ "type": "exited" }).to_string());
    }
    finish_assistant_action(&event, result)
}

#[tauri::command]
pub async fn assistant_has_key(app: tauri::AppHandle, base_url: String) -> Result<bool, String> {
    validate_api_address(&base_url)?;
    let mut command = key_command(&app, "--has-key", &base_url)?;
    tauri::async_runtime::spawn_blocking(move || {
        let output = command
            .output()
            .map_err(|e| format!("cannot start {}: {e}", agent_path().display()))?;
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim() == "true")
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn assistant_delete_key(app: tauri::AppHandle, base_url: String) -> Result<(), String> {
    validate_api_address(&base_url)?;
    let mut command = key_command(&app, "--delete-key", &base_url)?;
    let event = crate::history::start("assistant_key", None, json!({"action":"delete"}))?;
    let result = tauri::async_runtime::spawn_blocking(move || {
        let output = command.output().map_err(|e| e.to_string())?;
        if output.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
        }
    })
    .await
    .map_err(|e| e.to_string())
    .and_then(|result| result);
    if result.is_ok() {
        let handle = app.clone();
        tauri::async_runtime::spawn_blocking(move || handle.state::<AssistantProcess>().stop())
            .await
            .map_err(|e| e.to_string())?;
        let _ = app.emit("assistant://event", json!({ "type": "exited" }).to_string());
    }
    finish_assistant_action(&event, result)
}

/// Refresh through the sidecar so the saved API key never enters the WebView.
#[tauri::command]
pub async fn assistant_api_models(
    app: tauri::AppHandle,
    base_url: String,
    api_format: String,
) -> Result<Vec<String>, String> {
    validate_api_address(&base_url)?;
    if !matches!(
        api_format.as_str(),
        "chat_completions" | "responses" | "anthropic"
    ) {
        return Err("不支持这个 API 接口格式".into());
    }
    let mut command = key_command(&app, "--list-models", base_url.trim())?;
    command.args(["--api-format", &api_format]);
    tauri::async_runtime::spawn_blocking(move || {
        let output = command
            .output()
            .map_err(|e| format!("cannot start model refresh: {e}"))?;
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
        }
        serde_json::from_slice(&output.stdout).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// 发一行给 `colm-agent`。
fn send(process: &AssistantProcess, message: &Value) -> Result<(), String> {
    send_in_generation(process, None, message)
}

fn send_in_generation(
    process: &AssistantProcess,
    generation: Option<u64>,
    message: &Value,
) -> Result<(), String> {
    let mut guard = process.inner.lock().map_err(|e| e.to_string())?;
    if let Some(generation) = generation {
        if process
            .ui_requests
            .lock()
            .map_err(|e| e.to_string())?
            .generation
            != generation
        {
            return Err("stale assistant response".into());
        }
    }
    let (_, stdin) = guard.as_mut().ok_or("助手还没有启动")?;
    writeln!(stdin, "{message}").map_err(|e| format!("助手进程已退出：{e}"))?;
    stdin.flush().map_err(|e| e.to_string())
}

/// `configure` 消息。
pub(crate) fn configure_message(
    settings: &AssistantSettings,
    project_root: &str,
    kernel_dir: Option<&str>,
    docs_root: Option<&str>,
    model_context: Option<&Value>,
) -> Value {
    json!({
        "type": "configure",
        "provider": {
            "base_url": settings.base_url.trim(),
            "model": settings.model.trim(),
            // 只有显式值才下传；None 由 agent 按文档确认的预设解析，未知模型在发送前要求填写。
            "context_window": settings.context_window,
            "provider_id":settings.provider_id,
            "api_format":settings.api_format,
            "api_options":settings.api_options,
            "max_output_tokens":settings.max_output_tokens,
            "timeout_seconds":settings.timeout_seconds,
            "strict":settings.strict,
            "thinking": settings.thinking,
            "reasoning_effort": settings.reasoning_effort,
        },
        "approval": settings.approval,
        "web_search": settings.web_search,
        "session_turn_limit": settings.session_turn_limit,
        "session_token_limit": settings.session_token_limit,
        "backend": settings.backend,
        // U02：agent 在本进程内把这两个路径设成 COLM_HISTORY_*，它启动的 colm-cli 会使用
        // 用户选择的检出；scope 随每条 user_message 的 context 原样下发，不在这里重复。
        "history_desktop_path": settings.history.desktop_path,
        "history_upstream_path": settings.history.upstream_path,
        "external": settings.external.get(&settings.backend).cloned().unwrap_or_default(),
        // 检索是应用级设置，与用哪个后端回答无关；关闭时也照常下发，agent 用 enabled=false 跳过。
        "retrieval": {
            "enabled": settings.retrieval.enabled,
            "endpoint": settings.retrieval.endpoint.trim(),
            "index": settings.retrieval.index,
            "timeout_ms": settings.retrieval.timeout_ms,
        },
        // 窗口能被助手驱动（引导模式）。
        "ui": true,
        "project_root": project_root,
        "kernel_dir": kernel_dir,
        "docs_root": docs_root,
        "model_context": model_context,
    })
}

fn apply_managed_start(configure: &mut Value, started: Result<String, String>) -> Option<Value> {
    match started {
        Ok(endpoint) => {
            configure["retrieval"]["endpoint"] = json!(endpoint);
            None
        }
        Err(error) => {
            // 明确下发 None，避免用上次的外部节点或缺省端口创建句柄、读取 Key 和更新索引。
            let retrieval = configure["retrieval"].take();
            Some(json!({
                "type":"docs_index_status", "startup_id":configure["startup_id"],
                "backend":"xerj", "enabled":true, "state":"not_connected",
                "endpoint":"", "index":retrieval["index"], "documents":0, "chunks":0,
                "detail":error,
            }))
        }
    }
}

// ---- U01：历史仓库状态与同步（本机 git 只读查询 + 用户显式同步） ----

/// `history-sync --repository` 只接受注册仓库；`selected` 是查询范围，不是同步目标（CLI 契约）。
const HISTORY_SYNC_REPOSITORIES: [&str; 3] = ["desktop", "colm_upstream", "both"];
/// `history-repos` 只读本机缓存与 git 状态，正常远小于一秒；30s 只是防挂死。
const HISTORY_STATUS_TIMEOUT: Duration = Duration::from_secs(30);
/// `history-sync` 可能 fetch/clone 两个仓库；超过就按组终止并明确报超时，不无限等网络。
const HISTORY_SYNC_TIMEOUT: Duration = Duration::from_secs(180);
/// stderr 摘要上限：git 的错误输出可能很长，界面只需要关键原因。
const HISTORY_STDERR_SUMMARY_CHARS: usize = 600;
/// stdout 读取上限：history JSON 含提交信息但应有界；4 MiB 足够，避免异常输出撑爆内存。
const HISTORY_STDOUT_LIMIT_BYTES: u64 = 4 * 1024 * 1024;

/// 同一时刻只允许一个同步：两个并发 fetch/clone 会互相踩 `repos` 缓存。
static HISTORY_SYNC_ACTIVE: AtomicBool = AtomicBool::new(false);

/// 同步互斥的 RAII 守卫：命令返回/panic 时都会复位，不会把功能永久锁死。
struct HistorySyncGuard;

impl HistorySyncGuard {
    fn begin() -> Result<Self, String> {
        HISTORY_SYNC_ACTIVE
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .map_err(|_| "已经有一个历史仓库同步在进行，请等它结束或先停止它".to_string())?;
        Ok(Self)
    }
}

impl Drop for HistorySyncGuard {
    fn drop(&mut self) {
        HISTORY_SYNC_ACTIVE.store(false, Ordering::SeqCst);
    }
}

fn history_root(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    let root = data_dir(app)?.join("history");
    std::fs::create_dir_all(&root).map_err(|e| format!("{}: {e}", root.display()))?;
    Ok(root)
}

/// 参数逐个经过 `Command::arg`（绝不拼 shell）；路径已在设置校验里限定为绝对的现存目录。
fn history_cli_command(
    cli: &Path,
    action: &str,
    root: &Path,
    history: &HistorySettings,
    repository: Option<&str>,
    offline: bool,
) -> Command {
    let mut process = Command::new(cli);
    process.arg(action).arg("--history-root").arg(root);
    if let Some(repository) = repository {
        process.arg("--repository").arg(repository);
    }
    if let Some(path) = history.desktop_path.as_deref() {
        process.arg("--desktop-path").arg(path);
    }
    if let Some(path) = history.upstream_path.as_deref() {
        process.arg("--upstream-path").arg(path);
    }
    if offline {
        process.arg("--offline");
    }
    process
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    colm_kernel::run::top_level_sidecar(&mut process);
    process
}

fn history_stderr_summary(stderr: &str) -> String {
    let stderr = stderr.trim();
    if stderr.is_empty() {
        return String::new();
    }
    let mut summary: String = stderr.chars().take(HISTORY_STDERR_SUMMARY_CHARS).collect();
    if stderr.chars().count() > HISTORY_STDERR_SUMMARY_CHARS {
        summary.push('…');
    }
    summary
}

fn read_bounded(mut reader: impl std::io::Read) -> String {
    let mut bytes = Vec::new();
    let _ = reader
        .by_ref()
        .take(HISTORY_STDOUT_LIMIT_BYTES)
        .read_to_end(&mut bytes);
    String::from_utf8_lossy(&bytes).into_owned()
}

fn history_status_line(status: &std::process::ExitStatus) -> String {
    status.code().map_or_else(
        || "terminated by signal".to_string(),
        |code| format!("exit code {code}"),
    )
}

/// 跑一次 `history-*`：登记成 [`ChildOwner::HistorySync`]（停止按钮/关窗能按组终止），带超时；
/// 失败把 CLI 的 stderr 摘要带回去，而不是只报 exit code。
fn run_history_cli(action: &str, command: Command, timeout: Duration) -> Result<Value, String> {
    let mut command = command;
    let mut child = command
        .spawn()
        .map_err(|e| format!("cannot start colm-cli {action}: {e}"))?;
    let guard = register_child(child.id(), ChildOwner::HistorySync);
    let stdout = child.stdout.take().ok_or("colm-cli stdout unavailable")?;
    let stderr = child.stderr.take().ok_or("colm-cli stderr unavailable")?;
    let stdout_reader = std::thread::spawn(move || read_bounded(stdout));
    let stderr_reader = std::thread::spawn(move || read_bounded(stderr));
    let deadline = Instant::now() + timeout;
    let mut exit = None;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                exit = Some(status);
                break;
            }
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(40));
            }
            Ok(None) => break,
            Err(error) => {
                let _ = crate::sidecar::terminate_process_tree(child.id());
                let _ = child.wait();
                return Err(format!("cannot wait for colm-cli {action}: {error}"));
            }
        }
    }
    let Some(status) = exit else {
        // 超时：按进程组终止（它自己也会起 git 子进程），回收读线程后给出 stderr 摘要。
        let _ = crate::sidecar::terminate_process_tree(child.id());
        let _ = child.wait();
        let stderr = stderr_reader.join().unwrap_or_default();
        let _ = stdout_reader.join();
        let summary = history_stderr_summary(&stderr);
        return Err(format!(
            "colm-cli {action} timed out after {}s{}",
            timeout.as_secs(),
            if summary.is_empty() {
                String::new()
            } else {
                format!("; stderr: {summary}")
            }
        ));
    };
    let stdout = stdout_reader.join().unwrap_or_default();
    let stderr = stderr_reader.join().unwrap_or_default();
    if !status.success() {
        if guard.stopped() {
            return Err("历史仓库操作已停止".into());
        }
        let summary = history_stderr_summary(&stderr);
        return Err(if summary.is_empty() {
            format!(
                "colm-cli {action} failed ({})",
                history_status_line(&status)
            )
        } else {
            format!(
                "colm-cli {action} failed ({}): {summary}",
                history_status_line(&status)
            )
        });
    }
    let mut value: Value = serde_json::from_str(&stdout).map_err(|e| {
        let summary = history_stderr_summary(&stderr);
        format!(
            "unexpected colm-cli {action} output: {e}{}",
            if summary.is_empty() {
                String::new()
            } else {
                format!("; stderr: {summary}")
            }
        )
    })?;
    // 成功时 git 也可能有 stderr 警告：作为截断摘要附在结果里，不假装只有纯 JSON。
    if !stderr.trim().is_empty() {
        if let Some(object) = value.as_object_mut() {
            object.insert("cli_stderr".into(), json!(history_stderr_summary(&stderr)));
        }
    }
    Ok(value)
}

/// `history-repos`：只读本机缓存与已有检出，不 fetch/clone、不联网。
fn history_status_blocking(
    cli: &Path,
    root: &Path,
    history: &HistorySettings,
) -> Result<Value, String> {
    // history-repos 只读 --history-root/--desktop-path/--upstream-path；--repository 仅 history-sync 消费。
    let command = history_cli_command(cli, "history-repos", root, history, None, false);
    let mut value = run_history_cli("history-repos", command, HISTORY_STATUS_TIMEOUT)?;
    // CLI 也会带 history_root；界面显示以窗口进程解析的绝对目录为准。
    let Some(object) = value.as_object_mut() else {
        return Err("unexpected colm-cli history-repos output: expected a JSON object".into());
    };
    object.insert("history_root".into(), json!(root.display().to_string()));
    Ok(value)
}

/// `history-sync`：显式 fetch/clone（`offline=true` 时 CLI 只做本地发现，不 fetch/clone）。
fn history_sync_blocking(
    cli: &Path,
    root: &Path,
    history: &HistorySettings,
    repository: &str,
    offline: bool,
) -> Result<Value, String> {
    if !HISTORY_SYNC_REPOSITORIES.contains(&repository) {
        return Err(format!(
            "history-sync 的仓库只能是 {}",
            HISTORY_SYNC_REPOSITORIES.join("、")
        ));
    }
    let command = history_cli_command(
        cli,
        "history-sync",
        root,
        history,
        Some(repository),
        offline,
    );
    run_history_cli("history-sync", command, HISTORY_SYNC_TIMEOUT)
}

/// U01：读两个历史仓库的本机状态（只读；不联网、不启动代理进程）。返回 CLI JSON +
/// `history_root`（绝对路径字符串）；CLI 失败时错误里带截断的 stderr。
#[tauri::command]
pub async fn assistant_history_status(app: tauri::AppHandle) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        // history 命令不依赖模型服务配置，但设置文件本身读坏时要明确报错而不是静默用默认值。
        let settings = load_assistant_settings(&app)?;
        settings.history.validate()?;
        let root = history_root(&app)?;
        history_status_blocking(&crate::sidecar::resolve_cli(), &root, &settings.history)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// U01：显式同步历史仓库。`repository` 只能是 desktop / colm_upstream / both；同一时间只允许
/// 一个同步（重复调用在启动任何进程前就返回明确错误），子进程可被停止按钮/关窗按进程组终止。
#[tauri::command]
pub async fn assistant_history_sync(
    app: tauri::AppHandle,
    repository: String,
    offline: bool,
) -> Result<Value, String> {
    if !HISTORY_SYNC_REPOSITORIES.contains(&repository.as_str()) {
        return Err(format!(
            "history-sync 的仓库只能是 {}",
            HISTORY_SYNC_REPOSITORIES.join("、")
        ));
    }
    let guard = HistorySyncGuard::begin()?;
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = guard;
        let settings = load_assistant_settings(&app)?;
        settings.history.validate()?;
        let root = history_root(&app)?;
        history_sync_blocking(
            &crate::sidecar::resolve_cli(),
            &root,
            &settings.history,
            &repository,
            offline,
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

/// U01：停止当前历史仓库查询/同步。登记在 sidecar 的 [`ChildOwner::HistorySync`] 下，按进程组
/// 终止，和关窗时的 `cancel_detached_children` 走同一条路径。返回终止的进程数（0 = 没有在跑的）。
#[tauri::command]
pub async fn assistant_history_cancel() -> Result<usize, String> {
    tauri::async_runtime::spawn_blocking(crate::sidecar::cancel_history_sync_children)
        .await
        .map_err(|error| error.to_string())?
}

/// 启动（或重新配置）助手。进程不在就起一个，并把它的每行输出作为 `assistant://event` 发给前端。
// Tauri injects app/state separately from the stable IPC arguments.
#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn assistant_start(
    app: tauri::AppHandle,
    process: tauri::State<'_, AssistantProcess>,
    project_root: String,
    kernel_dir: Option<String>,
    resume: Option<String>,
    case_dir: Option<String>,
    model_revision: Option<colm_model::VersionRef>,
    startup_id: Option<String>,
) -> Result<(), String> {
    let startup_id = normalize_request_id(startup_id)?;
    *process.startup.lock().map_err(|e| e.to_string())? = startup_id.clone();
    let settings = load_assistant_settings(&app)?;
    // 天河 LLM 底线与数据外发确认都在这里再校验一次（设置可能被手工改过或来自旧版本）。
    validate_for_start(&settings)?;
    let managed_start = if settings.retrieval.enabled && settings.retrieval.mode == "managed" {
        let node = app.state::<ManagedXerj>().handle();
        let settings_for_start = settings.clone();
        let app_for_start = app.clone();
        let started = tauri::async_runtime::spawn_blocking(move || {
            // Leave room for model context and the startup handshake within the GUI's 15s.
            node.start_for_chat(Duration::from_secs(4), move |node| {
                node.ensure_started_locked(&app_for_start, &settings_for_start)
            })
        })
        .await
        .unwrap_or_else(|e| Err(e.to_string()));
        Some(started)
    } else {
        None
    };
    let model_context = match model_revision {
        Some(version) => Some(crate::model::assistant_context(version, case_dir.as_deref()).await?),
        None => None,
    };
    // Keep the startup lock through the synchronous writes: superseded async preparation
    // must not configure the process after a newer conversation has already started.
    let current_startup = process.startup.lock().map_err(|e| e.to_string())?;
    if startup_id.is_some() && *current_startup != startup_id {
        return Err("assistant startup was cancelled or replaced".into());
    }
    {
        let mut guard = process.inner.lock().map_err(|e| e.to_string())?;
        let alive = guard
            .as_mut()
            .is_some_and(|(child, _)| matches!(child.try_wait(), Ok(None)));
        if !alive {
            let mut command = std::process::Command::new(agent_path());
            command
                .arg("--data-dir")
                .arg(data_dir(&app)?)
                .arg("--cli")
                .arg(crate::sidecar::resolve_cli())
                .arg("--key-file")
                .arg(key_file(&app)?)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            // agent 领导自己的进程组：应用退出/换 Key 停它时，连它启动的命令与运行一起结束，
            // 不留下孙进程（GUI 审查 B-07）。
            colm_kernel::run::top_level_sidecar(&mut command);
            let mut child = command
                .spawn()
                .map_err(|e| format!("cannot start {}: {e}", agent_path().display()))?;
            let stdin = child.stdin.take().ok_or("no stdin")?;
            let stdout = child.stdout.take().ok_or("no stdout")?;
            let stderr = child.stderr.take().ok_or("no stderr")?;
            let ui_requests = Arc::clone(&process.ui_requests);
            let generation = {
                let mut pending = ui_requests.lock().map_err(|e| e.to_string())?;
                pending.generation = pending.generation.wrapping_add(1);
                pending.requests.clear();
                pending.approvals.clear();
                pending.generation
            };
            let events = app.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                    let mut value = serde_json::from_str::<Value>(&line).ok();
                    let result = {
                        let Ok(mut pending) = ui_requests.lock() else {
                            break;
                        };
                        if pending.generation != generation {
                            break;
                        }
                        match value.as_mut() {
                            Some(value) if value["type"] == "ui_request" => {
                                register_ui_request(&mut pending, generation, value)
                            }
                            Some(value) if value["type"] == "approval_request" => {
                                register_approval_request(&mut pending, generation, value)
                            }
                            Some(value)
                                if value["type"] == "tool_call"
                                    || value["type"] == "tool_result" =>
                            {
                                if let Some(id) = value["id"].as_str() {
                                    let id = format!("{generation}:{id}");
                                    if value["type"] == "tool_result" {
                                        pending.approvals.remove(&id);
                                    }
                                    value["id"] = json!(id);
                                }
                                Ok(())
                            }
                            _ => Ok(()),
                        }
                    };
                    if let Err(error) = result {
                        if let Some(value) = value {
                            let response = if value["type"] == "approval_request" {
                                json!({"type":"approval_decision","id":value["id"],"approve":false,"remember":false,"note":error})
                            } else {
                                json!({"type":"ui_result","id":value["id"],"ok":false,"result":error})
                            };
                            let _ = send_in_generation(
                                &events.state::<AssistantProcess>(),
                                Some(generation),
                                &response,
                            );
                        }
                        continue;
                    }
                    let _ = events.emit(
                        "assistant://event",
                        value.map_or(line, |value| value.to_string()),
                    );
                }
                if ui_requests
                    .lock()
                    .is_ok_and(|pending| pending.generation == generation)
                {
                    let _ =
                        events.emit("assistant://event", json!({ "type": "exited" }).to_string());
                }
            });
            std::thread::spawn(move || {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    eprintln!("colm-agent: {line}");
                }
            });
            *guard = Some((child, stdin));
        }
    }
    let starts: Vec<PathBuf> = [
        app.path().resource_dir().ok(),
        agent_path().parent().map(PathBuf::from),
        std::env::current_dir().ok(),
    ]
    .into_iter()
    .flatten()
    .collect();
    let docs = docs_root(&starts).map(|d| d.display().to_string());
    let mut configure = configure_message(
        &settings,
        &project_root,
        kernel_dir.as_deref(),
        docs.as_deref(),
        model_context.as_ref(),
    );
    configure["startup_id"] = json!(startup_id);
    let unavailable = managed_start.and_then(|result| apply_managed_start(&mut configure, result));
    {
        let mut failure = process.managed_failure.lock().map_err(|e| e.to_string())?;
        send(&process, &configure)?;
        *failure = unavailable
            .as_ref()
            .and_then(|value| value["detail"].as_str().map(str::to_owned));
    }
    if let Some(status) = unavailable {
        let _ = app.emit("assistant://event", status.to_string());
    }
    // 续接界面上正显示的那段历史（重启进程后也接得上）。
    match resume.filter(|id| !id.is_empty()) {
        Some(id) => send(
            &process,
            &json!({ "type": "resume_session", "id": id, "startup_id": startup_id }),
        ),
        None => Ok(()),
    }
}

/// A3：turn 的 `request_id` 校验（与 agent 同规则）。None = 旧界面，允许；Some 时必须是
/// 1–128 个字符且不含控制字符；空白串按非法处理。
fn normalize_request_id(request_id: Option<String>) -> Result<Option<String>, String> {
    let Some(request_id) = request_id else {
        return Ok(None);
    };
    if request_id.trim().is_empty()
        || request_id.chars().count() > 128
        || request_id.chars().any(char::is_control)
    {
        return Err("requestId 不合法：需为 1–128 个字符且不含控制字符".into());
    }
    Ok(Some(request_id))
}

fn user_message_message(
    text: String,
    context: Option<String>,
    request_id: Option<String>,
) -> Value {
    json!({
        "type": "user_message",
        "text": text,
        "context": context,
        "request_id": request_id,
    })
}

#[tauri::command]
pub fn assistant_send(
    app: tauri::AppHandle,
    process: tauri::State<'_, AssistantProcess>,
    text: String,
    context: Option<String>,
    request_id: Option<String>,
) -> Result<(), String> {
    if text.trim().is_empty() {
        return Err("消息是空的".into());
    }
    // A3：非法 request id 在发消息前拒绝，错误带上具体原因；None（旧调用）保持兼容。
    let request_id = normalize_request_id(request_id)?;
    require_egress_acknowledged(&load_assistant_settings(&app)?)?;
    send(&process, &user_message_message(text, context, request_id))
}

fn begin_approval(
    pending: &mut PendingUiRequests,
    id: String,
    start: impl FnOnce(&str) -> Result<colm_history::Event, String>,
) -> Result<(u64, String, colm_history::Event), String> {
    let std::collections::btree_map::Entry::Occupied(approval) = pending.approvals.entry(id) else {
        return Err("unregistered or already answered approval request".into());
    };
    let event = start(approval.key())?;
    Ok((pending.generation, approval.remove(), event))
}

#[tauri::command]
pub fn assistant_approve(
    process: tauri::State<'_, AssistantProcess>,
    id: String,
    approve: bool,
    note: Option<String>,
    remember: Option<bool>,
) -> Result<UiResultDelivery, String> {
    let (generation, original_id, event) = {
        let mut pending = process.ui_requests.lock().map_err(|e| e.to_string())?;
        begin_approval(&mut pending, id, |id| {
            crate::history::start(
                "assistant_approval",
                None,
                json!({"request_id":id,"approve":approve,"remember":remember.unwrap_or(false)}),
            )
        })?
    };
    let result = send_in_generation(
        &process,
        Some(generation),
        &json!({
            "type": "approval_decision",
            "id": original_id,
            "approve": approve,
            "note": note,
            "remember": remember.unwrap_or(false),
        }),
    );
    // 发送失败也要记录；已发出的决定不得因记账失败而重新批准。
    let audit = finish_assistant_action(&event, result.clone());
    result?;
    Ok(UiResultDelivery {
        warning: audit.err(),
    })
}

fn cancel_startup(process: &AssistantProcess, startup_id: Option<String>) -> Result<(), String> {
    let startup_id = normalize_request_id(startup_id)?;
    let mut current = process.startup.lock().map_err(|e| e.to_string())?;
    if startup_id.is_some() && *current != startup_id {
        return Ok(());
    }
    *current = None;
    send(process, &json!({ "type": "cancel" }))
}

#[tauri::command]
pub fn assistant_cancel(
    process: tauri::State<'_, AssistantProcess>,
    startup_id: Option<String>,
) -> Result<(), String> {
    cancel_startup(&process, startup_id)
}

#[tauri::command]
pub fn assistant_new_session(
    process: tauri::State<'_, AssistantProcess>,
    startup_id: Option<String>,
) -> Result<(), String> {
    let startup_id = normalize_request_id(startup_id)?;
    let current_startup = process.startup.lock().map_err(|e| e.to_string())?;
    if startup_id.is_some() && *current_startup != startup_id {
        return Err("assistant startup was cancelled or replaced".into());
    }
    send(
        &process,
        &json!({ "type": "new_session", "startup_id": startup_id }),
    )
}

// ---- U04：未知副作用明确核对 / U03：用系统浏览器打开来源链接 ----

const RECONCILE_MAX_IDS: usize = 32;
const RECONCILE_MAX_ID_CHARS: usize = 160;

/// 与 agent 侧同一套规则：非空、去重、最多 32 个、每个 ≤160 字符且不含控制字符。
fn validate_reconcile_ids(ids: &[String]) -> Result<Vec<String>, String> {
    if ids.is_empty() {
        return Err("需要至少一个待核对的动作 id".into());
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut normalized = Vec::new();
    for id in ids {
        if id.is_empty()
            || id.chars().count() > RECONCILE_MAX_ID_CHARS
            || id.chars().any(char::is_control)
        {
            return Err("待核对动作的 id 不合法".into());
        }
        if seen.insert(id.clone()) {
            normalized.push(id.clone());
        }
    }
    if normalized.len() > RECONCILE_MAX_IDS {
        return Err(format!("一次最多核对 {RECONCILE_MAX_IDS} 个动作"));
    }
    Ok(normalized)
}

fn reconcile_effects_message(ids: &[String], note: Option<&str>) -> Value {
    json!({"type":"reconcile_effects","ids":ids,"note":note})
}

/// U04：用户明确核对“未知副作用”动作。命令只把核对声明交给 agent（agent 写审计、重算任务
/// 快照并回发 TaskState），不重跑工具、不改历史。参数先在窗口进程校验；非法时不写 action audit。
#[tauri::command]
pub fn assistant_reconcile_effects(
    process: tauri::State<'_, AssistantProcess>,
    ids: Vec<String>,
    note: Option<String>,
) -> Result<(), String> {
    let ids = validate_reconcile_ids(&ids)?;
    let event = crate::history::start(
        "assistant_reconcile_effects",
        None,
        json!({"ids": ids, "note_present": note.is_some()}),
    )?;
    let result = send(&process, &reconcile_effects_message(&ids, note.as_deref()));
    finish_assistant_action(&event, result)
}

/// 天河 LLM 底线：前端设置页按 base_url 调用，得到 classified 结果以显示“允许/需确认/禁止”。
/// 纯分类、无副作用；保存与启动仍会在后端重复校验（这个命令不是放行开关）。
#[tauri::command]
pub fn assistant_llm_endpoint_guard(base_url: String) -> Result<Value, String> {
    let guard = crate::llm_guard::classify_llm_endpoint(&base_url)?;
    serde_json::to_value(guard).map_err(|error| error.to_string())
}

/// U03：回答里的来源链接用系统默认浏览器打开。只接受 http/https（长度 ≤2048、无控制字符）；
/// 其它协议（file/javascript/data 等）一律拒绝，不把本地路径或任意协议交给系统。
#[tauri::command]
pub fn assistant_open_url(url: String) -> Result<(), String> {
    let url = validate_http_url(&url)?;
    open_external_url(&url)
}

fn validate_http_url(raw: &str) -> Result<String, String> {
    let url = raw.trim();
    if url.is_empty() {
        return Err("链接是空的".into());
    }
    if url.chars().count() > 2048 {
        return Err("链接超过 2048 字符".into());
    }
    if url.chars().any(char::is_control) {
        return Err("链接含控制字符".into());
    }
    let parsed = tauri::Url::parse(url).map_err(|_| "链接不是有效的网址".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("只能打开 http/https 链接".into());
    }
    if parsed.host_str().is_none() {
        return Err("链接缺少主机名".into());
    }
    Ok(url.to_owned())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn open_external_url(url: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let program = "open";
    #[cfg(target_os = "linux")]
    let program = "xdg-open";
    let status = std::process::Command::new(program)
        .arg(url)
        .status()
        .map_err(|e| format!("cannot open link: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("could not open link: {status}"))
    }
}

#[cfg(any(target_os = "windows", test))]
fn windows_url_target(url: &str) -> Vec<u16> {
    url.encode_utf16().chain(Some(0)).collect()
}

#[cfg(target_os = "windows")]
fn open_external_url(url: &str) -> Result<(), String> {
    use std::ffi::c_void;
    #[link(name = "shell32")]
    extern "system" {
        fn ShellExecuteW(
            hwnd: *mut c_void,
            operation: *const u16,
            file: *const u16,
            parameters: *const u16,
            directory: *const u16,
            show: i32,
        ) -> *mut c_void;
    }
    let url = windows_url_target(url);
    let operation: Vec<u16> = "open".encode_utf16().chain(Some(0)).collect();
    // Validated HTTP(S) URL goes directly to the association API, never through cmd.exe.
    // SAFETY: the terminated UTF-16 buffers remain alive for this synchronous call.
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            operation.as_ptr(),
            url.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
        )
    } as isize;
    if result > 32 {
        Ok(())
    } else {
        Err(format!("could not open link: Windows error {result}"))
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn open_external_url(_url: &str) -> Result<(), String> {
    Err("opening links is unsupported on this platform".into())
}

#[cfg(test)]
#[path = "assistant_tests.rs"]
mod assistant_tests;
