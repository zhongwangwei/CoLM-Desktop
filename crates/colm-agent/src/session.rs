//! 会话与审计日志：`<数据目录>/sessions/<会话号>/messages.jsonl`（对话历史，含 `reasoning_content`）
//! 与 `audit.jsonl`（发给界面的每个事件，带时间戳）。Key 从不出现在这里。
//!
//! 目录在第一条用户消息时才建：只开了面板、没说话的会话不留痕迹。历史会话可以列出、
//! 读成界面用的对话记录、续接（接着聊）和删除。

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::message::{Message, Usage};
use crate::protocol::Outbound;

#[path = "session_tasks.rs"]
mod tasks;
pub use tasks::TaskSnapshot;

/// 会话累计用量的文件名（与 `messages.jsonl` 同目录）。
const USAGE_FILE: &str = "usage.json";
static SESSION_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// 只有自己能读的小文件，先写临时文件再换名。
fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let temp = path.with_extension("json.tmp");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    {
        use std::io::Write;
        let mut file = options.open(&temp)?;
        file.write_all(bytes)?;
    }
    std::fs::rename(&temp, path)?;
    Ok(())
}

pub struct Session {
    pub id: String,
    dir: Option<PathBuf>,
    directory_ready: AtomicBool,
    pub history: Vec<Message>,
    /// 本会话累计用量。
    pub usage: Usage,
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or_default()
}

impl Session {
    /// 新会话；`data_dir` 为空时不落盘（测试）。
    pub fn new(data_dir: Option<&Path>, system_prompt: &str) -> Result<Self> {
        let id = format!(
            "{}-{}-{}",
            now_ms(),
            std::process::id(),
            SESSION_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        );
        let dir = data_dir.map(|root| root.join("sessions").join(&id));
        Ok(Self {
            id,
            dir,
            directory_ready: AtomicBool::new(false),
            history: vec![Message::System {
                content: system_prompt.to_owned(),
            }],
            usage: Usage::default(),
        })
    }

    /// 续接一个历史会话：读回全部消息，系统提示换成当前版本（只在内存里换，文件不改）。
    pub fn open(data_dir: &Path, id: &str, system_prompt: &str) -> Result<Self> {
        let dir = session_dir(data_dir, id)?;
        let mut history = replay_history(read_messages(&dir)?);
        match history.first_mut() {
            Some(Message::System { content }) => *content = system_prompt.to_owned(),
            _ => history.insert(
                0,
                Message::System {
                    content: system_prompt.to_owned(),
                },
            ),
        }
        if let Some(context) = tasks::load(&dir, true)?.and_then(|task| task.recovery_context()) {
            if let Some(Message::System { content }) = history.first_mut() {
                content.push_str(&context);
            }
        }
        // 续接时把这个会话以前的用量读回来：原来每次续接都从 0 记起，会话预算形同虚设（GUI 审查 D-04）。
        let usage = std::fs::read(dir.join(USAGE_FILE))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Usage>(&bytes).ok())
            .unwrap_or_default();
        Ok(Self {
            id: id.to_owned(),
            dir: Some(dir),
            directory_ready: AtomicBool::new(true),
            history,
            usage,
        })
    }

    /// 计入一轮的用量，并写进会话目录的 `usage.json`（续接时读回，D-04）。写不成不影响这一轮。
    pub fn add_usage(&mut self, usage: Usage) -> Usage {
        self.usage.prompt_tokens += usage.prompt_tokens;
        self.usage.completion_tokens += usage.completion_tokens;
        if let Some(dir) = &self.dir {
            if self.directory_ready.load(Ordering::Acquire) && dir.join("messages.jsonl").exists() {
                let _ = write_private(
                    &dir.join(USAGE_FILE),
                    &serde_json::to_vec(&self.usage).unwrap_or_default(),
                );
            }
        }
        self.usage
    }

    /// 追加一条消息（并写进 `messages.jsonl`）。第一次写时把之前只在内存里的消息（系统提示）一并写出。
    pub fn push(&mut self, message: Message) -> Result<()> {
        let goal = match &message {
            Message::User { content } => {
                Some(user_text(content).chars().take(2000).collect::<String>())
            }
            _ => None,
        };
        self.history.push(message);
        self.persist_from(self.history.len() - 1)?;
        if let Some(goal) = goal {
            self.append(
                "audit.jsonl",
                &json!({"at_ms": now_ms() as u64, "task_start": {"goal": goal}}),
            )?;
        }
        Ok(())
    }

    pub fn task_snapshot(&self, resumed: bool) -> Result<Option<TaskSnapshot>> {
        self.dir
            .as_deref()
            .filter(|_| self.directory_ready.load(Ordering::Acquire))
            .map(|dir| tasks::load(dir, resumed))
            .transpose()
            .map(Option::flatten)
    }

    /// 把这一轮新增的消息写盘（`run_turn` 直接改 `history`，从 `from` 起都是新的）。
    pub fn persist_from(&self, from: usize) -> Result<()> {
        let Some(dir) = &self.dir else {
            return Ok(());
        };
        if !self.directory_ready.load(Ordering::Acquire) {
            std::fs::create_dir_all(dir.parent().expect("session directory has a parent"))?;
            // Reserve lazily and exclusively: a reused ID must never append to older history.
            std::fs::create_dir(dir)
                .with_context(|| format!("cannot create new session {}", dir.display()))?;
            self.directory_ready.store(true, Ordering::Release);
        }
        let from = if dir.join("messages.jsonl").exists() {
            from
        } else {
            0
        };
        for message in &self.history[from.min(self.history.len())..] {
            self.append("messages.jsonl", &serde_json::to_value(message)?)?;
        }
        Ok(())
    }

    /// 记下外部后端的会话号（续接历史对话时接着用它）。会话已落盘时才写。
    pub fn save_backend(&self, kind: crate::backend::BackendKind, id: &str) -> Result<()> {
        self.save_backend_context(kind, id, None)
    }

    pub fn save_backend_context(
        &self,
        kind: crate::backend::BackendKind,
        id: &str,
        experience_fingerprint: Option<&str>,
    ) -> Result<()> {
        let Some(dir) = self.dir.as_ref().filter(|d| {
            self.directory_ready.load(Ordering::Acquire) && d.join("messages.jsonl").exists()
        }) else {
            return Ok(());
        };
        let path = dir.join("backend.json");
        std::fs::write(
            &path,
            json!({ "kind": kind, "id": id, "experience_fingerprint": experience_fingerprint })
                .to_string(),
        )
        .with_context(|| format!("cannot write {}", path.display()))
    }

    /// U04：记录用户对“未知副作用”动作的明确核对。只追加一条审计记录；不改历史消息、
    /// 不删除原始 effect_unknown 证据、不重跑任何操作。任务快照在下次 `task_snapshot` 时重算。
    pub fn record_reconciliation(&self, ids: &[String], note: Option<&str>) -> Result<()> {
        self.append(
            "audit.jsonl",
            &json!({
                "at_ms": now_ms() as u64,
                "event": {"type": "effects_reconciled", "ids": ids, "note": note},
            }),
        )
    }

    pub fn audit(&self, event: &Outbound) -> Result<()> {
        // 流式增量太碎，审计里不记；其余事件都记。
        if matches!(
            event,
            Outbound::AssistantDelta { .. }
                | Outbound::ReasoningDelta { .. }
                | Outbound::TurnStarted { .. }
                | Outbound::TaskState { .. }
        ) {
            return Ok(());
        }
        self.append(
            "audit.jsonl",
            &json!({ "at_ms": now_ms() as u64, "event": event }),
        )
    }

    fn append(&self, file: &str, value: &serde_json::Value) -> Result<()> {
        let Some(dir) = &self.dir else {
            return Ok(());
        };
        // 还没落盘的会话不记审计（只开了面板没说话）。
        if !self.directory_ready.load(Ordering::Acquire)
            || (file != "messages.jsonl" && !dir.join("messages.jsonl").exists())
        {
            return Ok(());
        }
        std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
        let path = dir.join(file);
        let mut options = std::fs::OpenOptions::new();
        options.create(true).read(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut handle = options
            .open(&path)
            .with_context(|| format!("cannot open {}", path.display()))?;
        // 会话/审计可能含路径、配置片段和工具输出；新文件用 0600，旧文件也收紧（B-08）。
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
                .with_context(|| format!("cannot protect {}", path.display()))?;
        }
        // Keep a torn final record separate so the next valid checkpoint can be recovered.
        if handle.metadata()?.len() > 0 {
            handle.seek(SeekFrom::End(-1))?;
            let mut last = [0];
            handle.read_exact(&mut last)?;
            if last[0] != b'\n' {
                handle.write_all(b"\n")?;
            }
        }
        writeln!(handle, "{}", serde_json::to_string(value)?)?;
        handle.sync_data()?;
        Ok(())
    }
}

/// 会话号只许数字和连字符（来自界面，拼进路径前先挡住 `..` 之类）。
fn session_dir(data_dir: &Path, id: &str) -> Result<PathBuf> {
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_digit() || c == '-') {
        anyhow::bail!("not a session id: {id}");
    }
    let dir = data_dir.join("sessions").join(id);
    if !dir.join("messages.jsonl").is_file() {
        anyhow::bail!("there is no saved conversation {id}");
    }
    Ok(dir)
}

// A crash may cut a UTF-8 character, and append() later separates that fragment with a newline.
// Ignore only such incomplete records. Never repair invalid bytes into valid audit evidence.
fn read_journal(path: &Path) -> std::io::Result<String> {
    String::from_utf8(std::fs::read(path)?).or_else(|error| {
        let mut text = String::new();
        for line in error.as_bytes().split(|b| *b == b'\n') {
            match std::str::from_utf8(line) {
                Ok(line) => {
                    text.push_str(line);
                    text.push('\n');
                }
                Err(e) if e.error_len().is_none() => continue,
                Err(e) => return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, e)),
            }
        }
        Ok(text)
    })
}

fn read_messages(dir: &Path) -> Result<Vec<Message>> {
    let path = dir.join("messages.jsonl");
    let text = read_journal(&path).with_context(|| format!("cannot read {}", path.display()))?;
    // 坏行（例如写到一半断电）跳过，不让整段对话打不开。
    Ok(text
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect())
}

/// 用户消息里界面自动附上的“当前页面”部分，列表和对话记录里不显示。
const VIEW_MARKER: &str = "\n\n[Current view in the application]";

fn user_text(mut content: &str) -> &str {
    // Strip only the GUI's leading attachment blocks, before looking for metadata inside the prompt.
    while content.starts_with("<document name=\"") {
        let Some((_, body)) = content.split_once("\">\n") else {
            break;
        };
        let Some((_, prompt)) = body.split_once("\n</document>\n\n") else {
            break;
        };
        content = prompt;
    }
    content.split(VIEW_MARKER).next().unwrap_or(content).trim()
}

/// 历史列表里的一项。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionInfo {
    pub id: String,
    /// 第一条用户消息（截断）。
    pub title: String,
    pub started_ms: u64,
    pub updated_ms: u64,
    /// 用户消息条数。
    pub turns: usize,
}

/// 列出存过的会话，最近更新的在前。没有用户消息的会话不列。
pub fn list(data_dir: &Path) -> Result<Vec<SessionInfo>> {
    let root = data_dir.join("sessions");
    let Ok(entries) = std::fs::read_dir(&root) else {
        return Ok(Vec::new());
    };
    let mut sessions = Vec::new();
    for entry in entries.flatten() {
        let id = entry.file_name().to_string_lossy().into_owned();
        let Ok(dir) = session_dir(data_dir, &id) else {
            continue;
        };
        let Ok(messages) = read_messages(&dir) else {
            continue;
        };
        let users: Vec<&str> = messages
            .iter()
            .filter_map(|m| match m {
                Message::User { content } => Some(user_text(content)),
                _ => None,
            })
            .collect();
        let Some(first) = users.first() else {
            continue;
        };
        let title: String = first.chars().take(60).collect();
        let updated_ms = std::fs::metadata(dir.join("messages.jsonl"))
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as u64)
            .unwrap_or_default();
        let started_ms = id
            .split('-')
            .next()
            .and_then(|s| s.parse().ok())
            .unwrap_or(updated_ms);
        sessions.push(SessionInfo {
            id,
            title,
            started_ms,
            updated_ms,
            turns: users.len(),
        });
    }
    sessions.sort_by(|a, b| b.updated_ms.cmp(&a.updated_ms).then(b.id.cmp(&a.id)));
    Ok(sessions)
}

/// Recent sent input, derived from saved conversations so deleting a session also removes its input.
pub fn input_history(data_dir: &Path) -> Result<Vec<String>> {
    let root = data_dir.join("sessions");
    let entries = match std::fs::read_dir(&root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let mut sessions = Vec::new();
    for entry in entries.flatten() {
        let id = entry.file_name().to_string_lossy().into_owned();
        let Ok(dir) = session_dir(data_dir, &id) else {
            continue;
        };
        let path = dir.join("messages.jsonl");
        let Ok(modified) = std::fs::metadata(&path).and_then(|meta| meta.modified()) else {
            continue;
        };
        sessions.push((modified, id, path));
    }
    // shortcut: messages lack timestamps; use session recency until per-message timing is stored.
    sessions.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
    sessions.truncate(20);
    let mut inputs = std::collections::VecDeque::new();
    for (_, _, path) in sessions.into_iter().rev() {
        let Ok(mut file) = std::fs::File::open(path) else {
            continue;
        };
        let start = file.metadata()?.len().saturating_sub(8 * 1024 * 1024);
        file.seek(SeekFrom::Start(start))?;
        let mut bytes = Vec::new();
        file.take(8 * 1024 * 1024).read_to_end(&mut bytes)?;
        // A bounded tail can start inside a JSON record; discard that partial record.
        let offset = if start == 0 {
            0
        } else {
            bytes
                .iter()
                .position(|byte| *byte == b'\n')
                .map_or(bytes.len(), |index| index + 1)
        };
        for line in bytes[offset..].split(|byte| *byte == b'\n') {
            let Ok(Message::User { content }) = serde_json::from_slice::<Message>(line) else {
                continue;
            };
            let text = user_text(&content);
            if text.is_empty()
                || text.chars().count() > 32_000
                || inputs.back().is_some_and(|last| last == text)
            {
                continue;
            }
            inputs.push_back(text.to_owned());
            if inputs.len() > 100 {
                inputs.pop_front();
            }
        }
    }
    Ok(inputs.into_iter().collect())
}

/// 界面上显示的一条记录。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TranscriptItem {
    Task {
        task: TaskSnapshot,
    },
    User {
        text: String,
    },
    Assistant {
        text: String,
    },
    Tool {
        id: String,
        name: String,
        arguments: String,
        /// 还没有结果（例如中途退出）时为空。
        result: Option<String>,
        ok: bool,
    },
}

/// 把会话读成界面要显示的记录：用户与助手的文字、工具调用及其结果（思考过程不显示）。
pub fn transcript(data_dir: &Path, id: &str) -> Result<Vec<TranscriptItem>> {
    let dir = session_dir(data_dir, id)?;
    let messages = read_messages(&dir)?;
    let mut items: Vec<TranscriptItem> = Vec::new();
    for message in messages {
        match message {
            Message::System { .. } => {}
            Message::User { content } => items.push(TranscriptItem::User {
                text: user_text(&content).to_owned(),
            }),
            Message::Assistant {
                content,
                tool_calls,
                ..
            } => {
                if !content.trim().is_empty() {
                    items.push(TranscriptItem::Assistant { text: content });
                }
                for call in tool_calls {
                    items.push(TranscriptItem::Tool {
                        id: call.id,
                        name: call.name,
                        arguments: call.arguments,
                        result: None,
                        ok: false,
                    });
                }
            }
            Message::Tool {
                tool_call_id,
                content,
            } => {
                let slot = items.iter_mut().rev().find_map(|item| match item {
                    TranscriptItem::Tool { id, result, ok, .. } if *id == tool_call_id => {
                        Some((result, ok))
                    }
                    _ => None,
                });
                if let Some((result, ok)) = slot {
                    *ok = !(content.starts_with("error:")
                        || content.starts_with("the user declined"));
                    *result = Some(content);
                }
            }
        }
    }
    if let Some(task) = tasks::load(&dir, true)? {
        // A process can exit before model history is saved; retain those calls from the audit journal.
        for action in &task.actions {
            if !items
                .iter()
                .any(|item| matches!(item, TranscriptItem::Tool { id, .. } if id == &action.id))
            {
                items.push(TranscriptItem::Tool {
                    id: action.id.clone(),
                    name: action.name.clone(),
                    arguments: action.arguments.clone(),
                    result: action.result.clone(),
                    ok: action.state == "success",
                });
            }
        }
        items.push(TranscriptItem::Task { task });
    }
    Ok(items)
}

/// 一个历史会话用过的外部后端及其会话号。
pub fn backend_of(data_dir: &Path, id: &str) -> Option<(crate::backend::BackendKind, String)> {
    let dir = session_dir(data_dir, id).ok()?;
    let saved: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("backend.json")).ok()?).ok()?;
    Some((
        serde_json::from_value(saved["kind"].clone()).ok()?,
        saved["id"].as_str()?.to_owned(),
    ))
}

/// 旧外部会话只有经验上下文仍一致时才可以续接。
pub fn backend_context_of(data_dir: &Path, id: &str) -> Option<String> {
    let dir = session_dir(data_dir, id).ok()?;
    let saved: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("backend.json")).ok()?).ok()?;
    saved["experience_fingerprint"].as_str().map(str::to_owned)
}

/// 这个会话存过吗（开了还没说话的会话没有存）。
pub fn saved(data_dir: &Path, id: &str) -> bool {
    session_dir(data_dir, id).is_ok()
}

/// 删除一个历史会话（整个目录）。
pub fn delete(data_dir: &Path, id: &str) -> Result<()> {
    let dir = session_dir(data_dir, id)?;
    std::fs::remove_dir_all(&dir).with_context(|| format!("cannot delete {}", dir.display()))
}

// A journal can end between a tool request and its replies. Repair only the
// provider replay; the journal and the side-effect audit remain authoritative.
fn replay_history(messages: Vec<Message>) -> Vec<Message> {
    let mut replay = Vec::with_capacity(messages.len());
    let mut pending = Vec::<String>::new();
    for message in messages {
        if let Message::Tool { tool_call_id, .. } = &message {
            if let Some(index) = pending.iter().position(|id| id == tool_call_id) {
                pending.remove(index);
                replay.push(message);
            }
            continue;
        }
        replay.extend(pending.drain(..).map(unrecorded_result));
        if let Message::Assistant { tool_calls, .. } = &message {
            pending.extend(tool_calls.iter().map(|call| call.id.clone()));
        }
        replay.push(message);
    }
    replay.extend(pending.into_iter().map(unrecorded_result));
    replay
}

fn unrecorded_result(tool_call_id: String) -> Message {
    Message::Tool {
        tool_call_id,
        content:
            "No result was recorded. Effects are unknown. Inspect existing state before retrying."
                .into(),
    }
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod session_tests;
