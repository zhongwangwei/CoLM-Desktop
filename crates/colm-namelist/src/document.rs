//! 保留原文的 namelist 文档模型。
//!
//! 文档按原文顺序保存组边界、赋值与注释，同一行可以包含多个项。序列化时
//! 未被修改的项原样吐回，被修改的项只替换值那一段 —— 缩进、等号位置、
//! 行尾注释都从原始文本里切出来复用。
//!
//! 这样做而不是「解析成结构再重新排版」，是因为重新排版必然改写用户
//! 没有动过的行，让保存后的 diff 淹没在无关噪声里。
//!
//! 关键是 `Entry` 连**值本身的原文**也保留，而不只是缩进与注释。理由是
//! 同一个值在 Fortran 里有多种等价写法，而 `Value` 只能渲染出其中一种。
//! 实测 55 个真实文件里：`.TRUE.` 大写形式 198 处（`Value::Bool` 渲染成
//! `.true.`）、双引号字符串 156 处（渲染成单引号）、逗号分隔多值 15 处
//! （渲染成空格分隔）—— 合计约 369 行会在「读进来再写回去」时被改写。
//!
//! 于是分界是：**没被 `set` 过的行逐字节不动；被 `set` 过的行才按 `Value`
//! 的规范形式重写。** 旧版本误写的实数 kind 后缀会在解析时规范化，分隔符与注释保持原样。

use anyhow::{bail, Result};

use crate::value::{Path, Value};

/// 文档里的原文片段。
#[derive(Debug, Clone)]
pub enum Item {
    /// 空行或整行注释，原样保存
    Verbatim(String),
    /// `&group_name`
    GroupStart(String),
    /// 结束组的 `/` 或 `&end`
    GroupEnd(String),
    /// 一个赋值
    Entry(Entry),
}

/// 一个 `name = value ! comment` 行。
#[derive(Debug, Clone)]
pub struct Entry {
    pub path: Path,
    pub value: Value,
    /// 值那一段的**原文**。`set` 会用新值的渲染结果覆盖它；
    /// 合法输入没被改过就原样吐回，旧实数 kind 后缀除外，见模块文档。
    pub text: String,
    /// 从行首到 `=` 之后的那一段原文（含缩进与对齐空格）
    pub prefix: String,
    /// 值之后到行尾的原文（含空格、注释与原始换行符）
    pub suffix: String,
}

#[derive(Debug, Clone, Default)]
pub struct Document {
    pub items: Vec<Item>,
}

impl Document {
    /// 按路径取最后一次赋值，与 Fortran 一致。写法如 `DEF_forcing%fprefix(1)`。
    pub fn get(&self, path: &str) -> Option<&Value> {
        trace_read(path);
        let want = Path::parse(path).ok()?;
        self.items.iter().rev().find_map(|i| match i {
            Item::Entry(e) if e.path == want => Some(&e.value),
            _ => None,
        })
    }

    /// 就地改值。**字段不存在时报错，不追加** —— 追加要知道往哪个
    /// namelist 组里加，而这个函数不知道。要新增字段用 [`Document::insert`]，
    /// 它要求调用方把组名说出来：插错组的字段 CoLM 根本不读。
    pub fn set(&mut self, path: &str, value: Value) -> Result<()> {
        let want = Path::parse(path)?;
        for item in self.items.iter_mut().rev() {
            if let Item::Entry(e) = item {
                if e.path == want {
                    e.text = value.to_string();
                    e.value = value;
                    return Ok(());
                }
            }
        }
        bail!("no such field in this namelist: {path}")
    }

    /// 确保这份文件里有 `&group`（没有就在末尾补一个空的），供 [`Document::insert`]
    /// 插字段用。
    ///
    /// 为什么需要它：上游把材料拆进 `&nl_colm_material` 等新组，而建例只写
    /// `&nl_colm`，老算例更没有这些组。只在「用户明确开启一个新过程」时补空组
    /// （调用方知道自己在写哪个 family），不能让 `insert` 无条件替任何调用方建组 ——
    /// 那样拼错组名会被静默吞掉。
    pub fn ensure_group(&mut self, group: &str) -> Result<()> {
        if group.is_empty()
            || !group
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
            || group.chars().next().is_some_and(|ch| ch.is_ascii_digit())
        {
            bail!("invalid namelist group name: {group:?}");
        }
        if self.items.iter().any(|item| match item {
            Item::GroupStart(start) => group_matches(start, group),
            _ => false,
        }) {
            return Ok(());
        }
        // 末尾没有换行时先补一个，避免 `&group` 拼到最后一行上；parse 会把
        // 空白/注释行按原文保留，原有内容一个字节都不动。
        let mut text = self.to_string();
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&format!("&{group}\n/\n"));
        *self = crate::parse(&text)?;
        Ok(())
    }

    /// 加一个这份文件里还没有的字段，插在指定 namelist 组的 `/` 之前。
    ///
    /// **组名必须由调用方给。** CoLM 按组读 namelist，插错组等于没设 ——
    /// 而"没设"与"设了但值不对"在运行时长得完全不一样。组名的来源是
    /// `colm_schema::Field::group`，那是从 CoLM 自己的声明里扫出来的。
    ///
    /// 组不在这份文件里就报错，不新建：一份 case.nml 少了整个组，
    /// 通常说明它不是一份完整的算例配置，而那个问题不该被一次插入掩盖。
    pub fn insert(&mut self, path: &str, value: Value, group: &str) -> Result<()> {
        let want = Path::parse(path)?;
        let mut inside = false;
        let mut found_outside = false;
        let mut last_match = None;
        for (index, item) in self.items.iter().enumerate() {
            match item {
                Item::GroupStart(s) => {
                    inside = group_matches(s, group);
                }
                Item::GroupEnd(_) => inside = false,
                Item::Entry(e) if e.path == want => {
                    if inside {
                        last_match = Some(index);
                    } else {
                        found_outside = true;
                    }
                }
                _ => {}
            }
        }
        if let Some(index) = last_match {
            if let Item::Entry(e) = &mut self.items[index] {
                e.text = value.to_string();
                e.value = value;
            }
            return Ok(());
        }
        if found_outside {
            bail!("{path} already exists outside &{group}");
        }
        // 找那个组的 `/`。GroupStart 的原文形如 `&nl_colm`（可能带缩进）。
        let mut inside = false;
        let mut newline = "\n";
        for (i, item) in self.items.iter().enumerate() {
            match item {
                Item::GroupStart(s) => {
                    inside = group_matches(s, group);
                    newline = if s.ends_with("\r\n") { "\r\n" } else { "\n" };
                }
                Item::GroupEnd(end) if inside => {
                    if end.ends_with("\r\n") {
                        newline = "\r\n";
                    }
                    let preceding = match &self.items[i - 1] {
                        Item::Entry(entry) => &entry.suffix,
                        Item::GroupStart(text) | Item::GroupEnd(text) | Item::Verbatim(text) => {
                            text
                        }
                    };
                    let separator = if preceding.ends_with('\n') {
                        ""
                    } else {
                        newline
                    };
                    // 缩进跟着仓库风格（3 空格），与 `render` 写出来的一致。
                    self.items.insert(
                        i,
                        Item::Entry(Entry {
                            path: want,
                            text: value.to_string(),
                            value,
                            prefix: format!("{separator}   {path} = "),
                            suffix: newline.into(),
                        }),
                    );
                    return Ok(());
                }
                _ => {}
            }
        }
        bail!("this namelist has no group &{group} to put {path} in")
    }

    /// Remove one exact assignment. Missing fields are already at their
    /// declared default, so removing an absent field is a harmless no-op.
    pub fn remove(&mut self, path: &str) -> Result<bool> {
        let want = Path::parse(path)?;
        let mut removed = false;
        let mut line_open = false;
        self.items.retain_mut(|item| {
            match item {
                Item::Entry(entry) if entry.path == want => {
                    removed = true;
                    // 同行的最后一个赋值带着换行，前面还有组名或赋值时要留下它。
                    if !line_open || !entry.suffix.ends_with('\n') {
                        return false;
                    }
                    let newline = if entry.suffix.ends_with("\r\n") {
                        "\r\n"
                    } else {
                        "\n"
                    };
                    *item = Item::Verbatim(newline.into());
                    line_open = false;
                }
                Item::Entry(entry) => line_open = !entry.suffix.ends_with('\n'),
                Item::GroupStart(s) | Item::GroupEnd(s) | Item::Verbatim(s) => {
                    line_open = !s.ends_with('\n')
                }
            }
            true
        });
        Ok(removed)
    }

    /// 列出全部字段路径，按出现顺序。
    pub fn paths(&self) -> Vec<String> {
        self.items
            .iter()
            .filter_map(|i| match i {
                Item::Entry(e) => Some(e.path.to_string()),
                _ => None,
            })
            .collect()
    }
}

fn group_matches(line: &str, group: &str) -> bool {
    line.split('!')
        .next()
        .unwrap_or(line)
        .trim()
        .trim_start_matches('&')
        .trim()
        .eq_ignore_ascii_case(group)
}

/// `COLM_NML_TRACE=<文件>`：把**运行期真正被问到的** namelist key 逐个记进那个文件。
///
/// 为什么要有它：判"某个 `DEF_*` 到底有没有被读"**不能靠 grep** —— 注释里提一句
/// 就算命中（`DEF_Interception_scheme` 就是这样漏掉的，见 docs 第 389 轮），
/// 而名字经常通过常量/helper 传下去、正则也看不见。这份 trace 记的是**真被问过的
/// 名字**，对那两种假阴性都免疫；拿它与 `colm-schema` 的声明对差，就能一次性判完
/// 所有开关"读没读"。
///
/// 不设这个环境变量时只是一次 `OnceLock` 判空，`get` 又只在读 namelist 时被调，
/// 代价可忽略。设了却打不开文件就**当场报错** —— 一个被显式要求的诊断设施
/// 静默不工作比崩掉更糟。
fn trace_read(path: &str) {
    use std::collections::HashSet;
    use std::io::Write;
    use std::sync::{Mutex, OnceLock};

    type Trace = Option<Mutex<(std::fs::File, HashSet<String>)>>;
    static STATE: OnceLock<Trace> = OnceLock::new();
    let state = STATE.get_or_init(|| {
        let file = std::env::var("COLM_NML_TRACE").ok()?;
        let handle = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&file)
            .unwrap_or_else(|error| panic!("COLM_NML_TRACE={file}: {error}"));
        Some(Mutex::new((handle, HashSet::new())))
    });
    if let Some(state) = state {
        let mut guard = state.lock().expect("namelist trace lock");
        let (handle, seen) = &mut *guard;
        if seen.insert(path.to_string()) {
            writeln!(handle, "{path}").expect("write namelist trace");
        }
    }
}

impl std::fmt::Display for Document {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for item in &self.items {
            match item {
                Item::Verbatim(s) | Item::GroupStart(s) | Item::GroupEnd(s) => write!(f, "{s}")?,
                Item::Entry(e) => write!(f, "{}{}{}", e.prefix, e.text, e.suffix)?,
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "document_tests.rs"]
mod document_tests;
