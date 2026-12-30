//! 配置层的进程内命令。
//!
//! 这几个都不碰文件系统之外的东西，也都不需要 netcdf ——
//! `colm-schema` 是一张生成的静态表，`colm-namelist` 是纯文本解析。

use serde::{Deserialize, Serialize};

#[path = "case_forcing.rs"]
mod case_forcing;
pub use case_forcing::{case_forcing_input, case_namelist_preview, ForcingInput};
pub(crate) use case_forcing::{forcing_path, Prepared};

#[path = "model_configuration.rs"]
pub(crate) mod model_configuration;

/// 把源码 namelist 字段放进用户看得懂的功能分组。
///
/// 返回 `None` 不是「其他」：测试要求当前 CoLM 源码里一个都不能剩。
/// 上游新增字段时 CI 会报出名字，要求读过它的用途后再归类。
pub(crate) fn field_section(name: &str, group: Option<&str>) -> Option<&'static str> {
    colm_case::parameters::field_section(name, group)
}

/// 页面加载时确认后端确实接上了。
///
/// 顺便往 stderr 记一行。这不是调试残留：GUI 出问题时最难分辨的两种情况是
/// 「窗口没开」与「窗口开了但页面是白的」—— 前者进程会退出，后者进程活着、
/// 窗口标题也在，从外面看一模一样。这一行是唯一能从外面区分它们的证据，
/// 因为只有 webview 真的加载并执行了 `index.html` 的 JS 才会调到这里。
/// 同一行还报出它解析到的 `colm-cli` 路径。`resolve_cli` 有四条回落，
/// 其中「仓库的 target/ 产物」那条在开发机上**永远命中**，于是打包版本
/// 找错了 sidecar 也看不出来 —— 实测就发生过：Tauri 把 sidecar 放进
/// `Contents/MacOS/`，而当时的代码找的是 `Contents/Resources/`。
#[tauri::command]
pub async fn backend_ready(app: tauri::AppHandle) -> Result<String, String> {
    // 上次项目的目录读取可能挂起，历史补录不能挡住内核和版本加载，启动重试也不能重复排队。
    static HISTORY_IMPORT: std::sync::Once = std::sync::Once::new();
    start_history_import(&HISTORY_IMPORT, move || {
        if let Err(error) = crate::history::bootstrap(&app) {
            eprintln!("startup history import failed: {error}");
        }
    });
    let msg = format!(
        "backend reachable — {} configuration fields known",
        colm_schema::all().len()
    );
    let cli = crate::sidecar::resolve_cli();
    eprintln!(
        "colm-desktop: the page reached the backend; {msg}; colm-cli resolved to {}",
        cli.display()
    );
    Ok(msg)
}

fn start_history_import(started: &std::sync::Once, import: impl FnOnce() + Send + 'static) {
    started.call_once(|| {
        tauri::async_runtime::spawn_blocking(import);
    });
}

/// 前端把话说到 stderr。**这是这台机器上 GUI 唯一可靠的观察通道** ——
/// AX 树读取时灵时不灵、`screencapture` 没有屏幕录制权限，两条都实测不可用。
///
/// 不引 `tauri-plugin-log`：那个插件要在 webview 侧注入 console 钩子，而这里
/// 恰恰要诊断「前端代码到底跑没跑」。诊断工具依赖被诊断的那一层，说明不了问题。
#[tauri::command]
pub fn probe_log(msg: String) {
    eprintln!("colm-desktop[probe]: {msg}");
}

/// 一个配置字段，交给前端渲染。
#[derive(Serialize)]
pub struct Field {
    pub name: &'static str,
    pub kind: String,
    pub arity: Option<usize>,
    pub default: String,
    pub doc: Option<&'static str>,
    /// 它属于哪个 namelist 组，也就是**该写进哪个文件**。
    pub group: Option<&'static str>,
    /// `true` 表示用户设了也没用 —— 有声明有默认值，但不在任何 namelist 组里。
    /// 例如输出子目录由 `read_namelist` 根据 `DEF_dir_output` 无条件派生。
    /// 界面该把它们显示成只读的派生值：给一个改了没用的输入框比不显示更糟。
    pub derived: bool,
    /// 合法取值，非空时界面给下拉框而不是文本框。取值来自 schema 扫描与补全。
    pub values: Vec<&'static str>,
    /// 需要哪些编译期宏。与所选内核 `manifest.json` 的 `macros` 求交，
    /// 交不上就说明这个字段在当前内核下**根本没用**。依赖来自 schema 的源码扫描。
    pub requires: &'static [&'static str],
    /// 从 CoLM 源码字段名与 namelist 组推导的功能分组。
    pub section: &'static str,
}

fn default_literal(value: colm_schema::Default) -> String {
    match value {
        colm_schema::Default::Logical(value) => {
            if value { ".true." } else { ".false." }.to_string()
        }
        colm_schema::Default::Integer(value) => value.to_string(),
        colm_schema::Default::Real(value) => colm_namelist::real_literal(value)
            .unwrap_or(value)
            .to_string(),
        colm_schema::Default::Str(value) | colm_schema::Default::Array(value) => value.to_string(),
    }
}

#[tauri::command]
pub fn describe_fields() -> Vec<Field> {
    colm_schema::all()
        .iter()
        .map(|f| Field {
            name: f.name,
            kind: format!("{:?}", f.kind),
            arity: f.arity,
            // 前端会把未显式设置的字段默认值直接放进控件。Debug 文本
            // `Integer(3)` / `Logical(true)` 不是 Fortran 值，会生成无法保存的
            // 数字框或非法选项；必须传可直接写回 namelist 的字面量。
            default: default_literal(f.default),
            doc: f.doc,
            group: f.group,
            derived: f.group.is_none(),
            // 上游 `SELECT CASE` 里比声明长度还长的别名，namelist 读入时会被截断，永远到不了那个分支，
            // 选了只会保存失败或停机。不提供这种选项（upstream-bugs #83，那个别名已删，这里留作防线）。
            values: f
                .values
                .iter()
                .copied()
                .filter(|value| match f.kind {
                    colm_schema::FieldKind::Character { len } => value.len() <= len,
                    _ => true,
                })
                .collect(),
            requires: f.requires,
            section: field_section(f.name, f.group).unwrap_or("未分类（这应该被测试拦住）"),
        })
        .collect()
}

#[tauri::command]
pub fn parameter_catalog() -> Vec<colm_case::parameters::ParameterDescriptor> {
    colm_case::parameters::all().to_vec()
}

/// 一个按类型取值的参数在每个类型上的默认值。
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct TypeDefault {
    pub index: i64,
    pub value: Option<f64>,
}

/// 地类、PFT、PC 参数在每个地类或植物功能型上的默认值：版本页的参数矩阵把它们灰显出来，
/// 改过的格子才高亮。PFT 的部分默认值随土壤水力模型变，这里按 namelist 默认（vG，
/// `DEF_USE_Campbell_SOIL_MODEL = .false.`）取——版本不知道算例最后用哪个。
#[tauri::command]
pub fn parameter_type_defaults(parameter_id: String) -> Result<Vec<TypeDefault>, String> {
    if let Some(rest) = parameter_id.strip_prefix("lct:") {
        let (scheme, key) = rest
            .split_once(':')
            .ok_or_else(|| format!("unknown parameter {parameter_id}"))?;
        let usgs = match scheme {
            "IGBP" => false,
            "USGS" => true,
            other => return Err(format!("unknown land-cover scheme {other}")),
        };
        let classes = if usgs { 1..=24 } else { 1..=17 };
        return classes
            .map(|index| {
                Ok(TypeDefault {
                    index,
                    value: colm_case::land_cover::default_value(key, usgs, index)
                        .map_err(|e| e.to_string())?,
                })
            })
            .collect();
    }
    let (key, pc) = if let Some(key) = parameter_id.strip_prefix("pc-pft:") {
        (key, true)
    } else if let Some(key) = parameter_id.strip_prefix("pft:") {
        (key, false)
    } else {
        return Err(format!("{parameter_id} has no per-type values"));
    };
    (0..79u8)
        .map(|index| {
            Ok(TypeDefault {
                index: i64::from(index),
                value: colm_case::pft::default_value(key, index, false, pc)
                    .map_err(|e| e.to_string())?,
            })
        })
        .collect()
}

/// 材料标准参数文件的内容，和 `colm_case::parameters::process::STANDARD_PARAM_FILES` 一一对应。
const STANDARD_PARAM_TEMPLATES: [(&str, &str); 6] = [
    (
        "standard_methane_parameter.nml",
        include_str!("../../../vendor/CoLM202X/run/standard_methane_parameter.nml"),
    ),
    (
        "standard_sediment_parameter.nml",
        include_str!("../../../vendor/CoLM202X/run/standard_sediment_parameter.nml"),
    ),
    (
        "standard_isotope_parameter.nml",
        include_str!("../../../vendor/CoLM202X/run/standard_isotope_parameter.nml"),
    ),
    (
        "standard_chloride_parameter.nml",
        include_str!("../../../vendor/CoLM202X/run/standard_chloride_parameter.nml"),
    ),
    (
        "standard_nh4_parameter.nml",
        include_str!("../../../vendor/CoLM202X/run/standard_nh4_parameter.nml"),
    ),
    (
        "standard_no3_parameter.nml",
        include_str!("../../../vendor/CoLM202X/run/standard_no3_parameter.nml"),
    ),
];

/// 一份材料标准参数文件里，版本能改的参数和它们的标准值。
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct StandardProcessParameter {
    /// 参数目录里的条目：界面名、取值范围、改值记录都按它。
    pub id: String,
    pub path: String,
    pub value: String,
    pub group: &'static str,
    pub kind: &'static str,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct StandardProcessFile {
    pub file: &'static str,
    pub parameters: Vec<StandardProcessParameter>,
}

/// "修改参数"的"材料与泥沙"页：每份标准参数文件里版本能改的参数及标准值。只列数值：
/// 开关和方案（甲烷淹没方案、稻田……）在新建模拟里由算例选；强迫数据组属于算例。
/// 版本只记改动，运行时改到算例自己的那份文件上（见 `colm_model` 的 materialize）。
#[tauri::command]
pub fn standard_process_parameters() -> Result<Vec<StandardProcessFile>, String> {
    let defaults = process_code_defaults();
    STANDARD_PARAM_TEMPLATES
        .iter()
        .map(|(file, text)| {
            let doc = colm_namelist::parse(text).map_err(|e| format!("{file}: {e:#}"))?;
            let parameters = doc
                .paths()
                .into_iter()
                .filter_map(|path| {
                    let meta = defaults
                        .iter()
                        .find(|d| d.path.eq_ignore_ascii_case(&path))?;
                    let descriptor = colm_case::parameters::all().iter().find(|d| {
                        d.storage == colm_case::parameters::Storage::ProcessParameterFile
                            && d.raw_key.eq_ignore_ascii_case(&path)
                            && d.subgroup.as_deref() == Some(meta.group)
                    })?;
                    (matches!(meta.kind, "real" | "integer")
                        && colm_case::parameters::process::standard_file_accepts(
                            file, &path, meta.group,
                        ))
                    .then(|| StandardProcessParameter {
                        id: descriptor.id.clone(),
                        value: doc.get(&path).map(|v| v.to_string()).unwrap_or_default(),
                        path,
                        group: meta.group,
                        kind: meta.kind,
                    })
                })
                .collect();
            Ok(StandardProcessFile { file, parameters })
        })
        .collect()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParameterScopeInstance {
    pub kind: String,
    pub scheme: Option<String>,
    pub index: Option<u8>,
    pub type_name: Option<String>,
    pub process_file: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParameterOverrideRecord {
    pub parameter_id: String,
    pub raw_key: String,
    pub scope_instance: ParameterScopeInstance,
    pub value: String,
    pub expected_old_value: Option<String>,
    pub unit: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaseParameterOverrides {
    pub source_case: String,
    pub classification_scheme: Option<String>,
    pub records: Vec<ParameterOverrideRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParameterOverrideBundle {
    pub schema_version: u32,
    pub catalog_version: u32,
    pub kernel_identity: Option<String>,
    pub created_unix: u64,
    pub cases: Vec<CaseParameterOverrides>,
}

fn exported_record(
    descriptor: &colm_case::parameters::ParameterDescriptor,
    value: String,
    scope_instance: ParameterScopeInstance,
) -> ParameterOverrideRecord {
    ParameterOverrideRecord {
        parameter_id: descriptor.id.clone(),
        raw_key: descriptor.raw_key.clone(),
        scope_instance,
        // The optimistic-concurrency value belongs to the import target and is
        // captured by preview's required version token, not by the source case.
        expected_old_value: None,
        value,
        unit: descriptor.unit.clone(),
    }
}

/// Export only explicit overrides. Inherited defaults never enter this bundle.
#[tauri::command]
pub fn export_parameter_overrides(
    dirs: Vec<String>,
    kernel_dir: Option<String>,
) -> Result<ParameterOverrideBundle, String> {
    if dirs.is_empty() {
        return Err("没有可导出的算例".into());
    }
    let kernel = kernel_dir
        .as_deref()
        .filter(|path| !path.trim().is_empty())
        .map(|path| {
            colm_kernel::Kernel::open_manifest(std::path::Path::new(path))
                .map_err(|error| format!("{error:#}"))
        })
        .transpose()?;
    let kernel_identity = kernel.as_ref().map(|kernel| kernel.manifest.identity());
    let have = kernel
        .as_ref()
        .map(|kernel| kernel.manifest.macros.iter().map(String::as_str).collect())
        .unwrap_or_default();
    let mut cases = Vec::with_capacity(dirs.len());
    for dir in dirs {
        let text = std::fs::read_to_string(std::path::Path::new(&dir).join("case.nml"))
            .map_err(|error| format!("{dir}: {error}"))?;
        let doc = colm_namelist::parse(&text).map_err(|error| format!("{dir}: {error:#}"))?;
        let context = VisibilityContext::new(&doc, &have);
        let usgs = if have.is_empty() {
            logical(&doc, "DEF_USE_USGS")
        } else {
            context.usgs
        };
        let land_scheme = if usgs { "USGS" } else { "IGBP" }.to_string();
        let scheme = context.lct.then(|| land_scheme.clone());
        let mut records = Vec::new();
        for path in doc.paths() {
            let Some(value) = doc.get(&path).map(ToString::to_string) else {
                continue;
            };
            if let Some((raw_key, pft_type)) = colm_case::pft::override_instance(&path) {
                let id = format!("{}:{raw_key}", if context.pc { "pc-pft" } else { "pft" });
                let Some(descriptor) = colm_case::parameters::find(&id) else {
                    continue;
                };
                let names = colm_case::pft::pft_name(pft_type);
                records.push(exported_record(
                    descriptor,
                    value,
                    ParameterScopeInstance {
                        kind: if context.pc { "pc-pft" } else { "pft" }.into(),
                        scheme: None,
                        index: Some(pft_type),
                        type_name: names.map(|name| name.en.to_string()),
                        process_file: None,
                    },
                ));
                continue;
            }
            // `DEF_LC_X(lc)`：逐地类的地类表改值，作用域就是下标那个地类。
            if let Some((raw_key, class)) = colm_case::land_cover::override_instance(&path) {
                let Some(descriptor) =
                    colm_case::parameters::find(&format!("lct:{land_scheme}:{raw_key}"))
                else {
                    continue;
                };
                records.push(exported_record(
                    descriptor,
                    value,
                    ParameterScopeInstance {
                        kind: "land-cover-class".into(),
                        scheme: Some(land_scheme.clone()),
                        index: Some(class),
                        type_name: None,
                        process_file: None,
                    },
                ));
                continue;
            }
            let Some(field) = colm_schema::find(&path).filter(|field| field.group.is_some()) else {
                continue;
            };
            let id = if colm_case::land_cover::is_parameter(field.name) {
                format!("lct:{land_scheme}:{}", field.name)
            } else {
                format!("case:{}", field.name)
            };
            let Some(descriptor) = colm_case::parameters::find(&id) else {
                continue;
            };
            records.push(exported_record(
                descriptor,
                value,
                ParameterScopeInstance {
                    kind: if colm_case::land_cover::is_parameter(field.name) {
                        "land-cover-class"
                    } else {
                        "case-scalar"
                    }
                    .into(),
                    scheme: colm_case::land_cover::is_parameter(field.name)
                        .then(|| land_scheme.clone()),
                    index: (context.lct && context.valid_landtype())
                        .then_some(context.site_landtype as u8),
                    type_name: None,
                    process_file: None,
                },
            ));
        }
        for file in process_parameter_files_at(&dir)? {
            for entry in file.entries.into_iter().filter(|entry| {
                !entry.unset
                    && !entry.default.as_deref().is_some_and(|default| {
                        process_values_equal(entry.kind, &entry.value, default)
                    })
            }) {
                let Some(descriptor) = colm_case::parameters::process_descriptors()
                    .into_iter()
                    .find(|item| item.raw_key.eq_ignore_ascii_case(&entry.path))
                else {
                    continue;
                };
                records.push(exported_record(
                    descriptor,
                    entry.value,
                    ParameterScopeInstance {
                        kind: "process-file".into(),
                        scheme: None,
                        index: None,
                        type_name: None,
                        process_file: Some(file.file.clone()),
                    },
                ));
            }
        }
        records.sort_by(|left, right| {
            left.parameter_id
                .cmp(&right.parameter_id)
                .then(left.scope_instance.index.cmp(&right.scope_instance.index))
        });
        cases.push(CaseParameterOverrides {
            source_case: std::path::Path::new(&dir)
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or(&dir)
                .to_string(),
            classification_scheme: scheme,
            records,
        });
    }
    Ok(ParameterOverrideBundle {
        schema_version: 1,
        catalog_version: colm_case::parameters::CATALOG_VERSION,
        kernel_identity,
        created_unix: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs(),
        cases,
    })
}

fn process_values_equal(kind: &str, left: &str, right: &str) -> bool {
    match kind {
        "logical" => logical_literal(left) == logical_literal(right),
        "integer" => left.trim().parse::<i64>().ok() == right.trim().parse::<i64>().ok(),
        "real" => match (parse_real(left), parse_real(right)) {
            (Some(left), Some(right)) => left.to_bits() == right.to_bits(),
            _ => false,
        },
        _ => left.trim().trim_matches(['\'', '"']) == right.trim().trim_matches(['\'', '"']),
    }
}

fn logical_literal(raw: &str) -> Option<bool> {
    match raw.trim().trim_matches('.').to_ascii_lowercase().as_str() {
        "true" | "t" => Some(true),
        "false" | "f" => Some(false),
        _ => None,
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ParameterImportItem {
    pub target_case: String,
    pub parameter_id: String,
    pub status: String,
    pub reason: Option<String>,
    pub current_value: Option<String>,
    pub new_value: String,
    pub file: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ParameterImportPreview {
    pub can_apply: bool,
    pub catalog_version_compatible: bool,
    pub version_token: String,
    pub items: Vec<ParameterImportItem>,
    pub files: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ParameterImportResult {
    pub records: usize,
    pub changed: usize,
    pub files: Vec<String>,
}

struct PreparedParameterImport {
    preview: ParameterImportPreview,
    writes: Vec<(std::path::PathBuf, String)>,
}

fn read_parameter_override_bundle(file: &str) -> Result<ParameterOverrideBundle, String> {
    let text = if file.trim_start().starts_with('{') {
        file.to_string()
    } else {
        std::fs::read_to_string(file).map_err(|error| format!("{file}: {error}"))?
    };
    serde_json::from_str(&text).map_err(|error| format!("参数覆盖文件无效：{error}"))
}

fn import_source_for<'a>(
    bundle: &'a ParameterOverrideBundle,
    target: &str,
) -> Result<&'a CaseParameterOverrides, String> {
    if bundle.cases.len() == 1 {
        return Ok(&bundle.cases[0]);
    }
    bundle
        .cases
        .iter()
        .find(|case| case.source_case == target)
        .ok_or_else(|| format!("导入包有多个来源算例，但没有与 {target} 同名的记录"))
}

fn files_version(files: &[(std::path::PathBuf, String)]) -> Result<String, String> {
    use std::hash::{Hash, Hasher};
    let mut paths = files.iter().map(|(path, _)| path).collect::<Vec<_>>();
    paths.sort();
    paths.dedup();
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    for path in paths {
        path.hash(&mut hash);
        std::fs::read(path)
            .map_err(|error| format!("{}: {error}", path.display()))?
            .hash(&mut hash);
    }
    Ok(format!("{:016x}", hash.finish()))
}

fn prepare_parameter_import(
    dirs: &[String],
    file: &str,
    kernel_dir: Option<&str>,
) -> Result<PreparedParameterImport, String> {
    if dirs.is_empty() {
        return Err("没有可导入的算例".into());
    }
    let bundle = read_parameter_override_bundle(file)?;
    let catalog_ok = bundle.catalog_version == colm_case::parameters::CATALOG_VERSION;
    let kernel = kernel_dir
        .filter(|path| !path.trim().is_empty())
        .map(|path| {
            colm_kernel::Kernel::open_manifest(std::path::Path::new(path))
                .map_err(|error| format!("{error:#}"))
        })
        .transpose()?;
    let kernel_identity = kernel.as_ref().map(|kernel| kernel.manifest.identity());
    let kernel_ok = bundle.kernel_identity.is_none() || bundle.kernel_identity == kernel_identity;
    let have = kernel
        .as_ref()
        .map(|kernel| kernel.manifest.macros.iter().map(String::as_str).collect())
        .unwrap_or_default();
    let facts = kernel_facts(kernel_dir)?;
    let mut items = Vec::new();
    let mut writes = Vec::new();

    for dir in dirs {
        let target = std::path::Path::new(dir)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(dir);
        let source = import_source_for(&bundle, target)?;
        let case_file = std::path::Path::new(dir).join("case.nml");
        let text = std::fs::read_to_string(&case_file)
            .map_err(|error| format!("{}: {error}", case_file.display()))?;
        let mut doc = colm_namelist::parse(&text)
            .map_err(|error| format!("{}: {error:#}", case_file.display()))?;
        let (context_lct, context_pft, context_pc, site_landtype, context_usgs) = {
            let context = VisibilityContext::new_at(&doc, &have, Some(std::path::Path::new(dir)));
            (
                context.lct,
                context.pft,
                context.pc,
                context.site_landtype,
                context.usgs,
            )
        };
        let usgs = if have.is_empty() {
            logical(&doc, "DEF_USE_USGS")
        } else {
            context_usgs
        };
        let target_scheme = if usgs { "USGS" } else { "IGBP" };
        let mut changed_fields = Vec::new();
        let mut process_docs =
            std::collections::BTreeMap::<std::path::PathBuf, colm_namelist::Document>::new();

        for record in &source.records {
            let mut item = ParameterImportItem {
                target_case: target.to_string(),
                parameter_id: record.parameter_id.clone(),
                status: "incompatible".into(),
                reason: None,
                current_value: None,
                new_value: record.value.clone(),
                file: case_file.to_string_lossy().into_owned(),
            };
            let Some(descriptor) = colm_case::parameters::all()
                .iter()
                .find(|descriptor| descriptor.id == record.parameter_id)
            else {
                item.reason = Some("当前目录不存在这个稳定参数 ID".into());
                items.push(item);
                continue;
            };
            if !descriptor.raw_key.eq_ignore_ascii_case(&record.raw_key) {
                item.reason = Some("稳定 ID 与原始 CoLM 键不匹配".into());
                items.push(item);
                continue;
            }
            if !catalog_ok {
                item.reason = Some("参数目录版本不兼容".into());
                items.push(item);
                continue;
            }
            if !kernel_ok {
                item.reason = Some("内核身份与导出包不一致".into());
                items.push(item);
                continue;
            }

            use colm_case::parameters::Storage;
            let result: Result<(Option<String>, std::path::PathBuf), String> = match descriptor
                .storage
            {
                Storage::CaseNml => {
                    if matches!(
                        descriptor.scope,
                        colm_case::parameters::ParameterScope::LandCoverClass
                    ) {
                        if !context_lct {
                            Err("目标算例当前不是 LCT 模式".into())
                        } else if record.scope_instance.scheme.as_deref() != Some(target_scheme) {
                            Err("禁止在 IGBP 与 USGS 之间按数字索引导入".into())
                        } else if let (true, Some(class)) = (
                            colm_case::land_cover::is_class_array(&record.raw_key),
                            record.scope_instance.index,
                        ) {
                            // 逐地类的数组各种尺度都生效：写进目标算例的同一个地类格，不要求目标是这个地类的单点。
                            let key = colm_case::land_cover::override_path(&record.raw_key, class);
                            let current = doc.get(&key).map(ToString::to_string);
                            let value = typed(&record.raw_key, &record.value)?;
                            doc.insert(&key, value, "nl_colm")
                                .map_err(|error| format!("{error:#}"))?;
                            changed_fields.push(FieldChange {
                                path: key,
                                value: record.value.clone(),
                            });
                            Ok((current, case_file.clone()))
                        } else if record.scope_instance.index.map(i64::from) != Some(site_landtype)
                        {
                            Err("目标算例地类与导出作用域不同".into())
                        } else {
                            let current = doc.get(&record.raw_key).map(ToString::to_string);
                            let value = typed(&record.raw_key, &record.value)?;
                            put(&mut doc, &record.raw_key, value)?;
                            changed_fields.push(FieldChange {
                                path: record.raw_key.clone(),
                                value: record.value.clone(),
                            });
                            Ok((current, case_file.clone()))
                        }
                    } else {
                        let current = doc.get(&record.raw_key).map(ToString::to_string);
                        let value = typed(&record.raw_key, &record.value)?;
                        put(&mut doc, &record.raw_key, value)?;
                        changed_fields.push(FieldChange {
                            path: record.raw_key.clone(),
                            value: record.value.clone(),
                        });
                        Ok((current, case_file.clone()))
                    }
                }
                Storage::PftOverride | Storage::PcPftOverride => {
                    let wants_pc = matches!(descriptor.storage, Storage::PcPftOverride);
                    if context_pc != wants_pc || context_pft == wants_pc {
                        Err("PFT 与 PC-PFT 作用域不匹配".into())
                    } else if source.source_case != target {
                        Err("PFT/PC 导入只允许回到同名算例，避免修改站点不存在的组分".into())
                    } else {
                        let pft_type = record
                            .scope_instance
                            .index
                            .ok_or_else(|| "PFT/PC 导入缺少类型索引".to_string())?;
                        let meta = colm_case::pft::parameter(&record.raw_key)
                            .ok_or_else(|| format!("未知 PFT 参数：{}", record.raw_key))?;
                        let applies = {
                            let context = VisibilityContext::new_at(
                                &doc,
                                &have,
                                Some(std::path::Path::new(dir)),
                            );
                            pft_parameter_applies(meta, &context, pft_type)
                                && pft_parameter_has_default(meta, &context, pft_type)?
                        };
                        if !applies {
                            Err("参数在目标 PFT/PC 上当前不生效".into())
                        } else {
                            let path = pft_override_path(meta.name, pft_type);
                            let current = doc.get(&path).map(ToString::to_string);
                            doc.insert(&path, typed_pft_value(meta, &record.value)?, "nl_colm")
                                .map_err(|error| format!("{error:#}"))?;
                            Ok((current, case_file.clone()))
                        }
                    }
                }
                Storage::ProcessParameterFile => {
                    let file = record
                        .scope_instance
                        .process_file
                        .as_deref()
                        .ok_or_else(|| "过程参数缺少 case-local 文件名".to_string())?;
                    let path = safe_process_file(std::path::Path::new(dir), file)?;
                    if !process_docs.contains_key(&path) {
                        let text = std::fs::read_to_string(&path)
                            .map_err(|error| format!("{}: {error}", path.display()))?;
                        process_docs.insert(
                            path.clone(),
                            colm_namelist::parse(&text)
                                .map_err(|error| format!("{}: {error:#}", path.display()))?,
                        );
                    }
                    let process_doc = process_docs.get_mut(&path).expect("inserted above");
                    let current = process_doc.get(&record.raw_key).map(ToString::to_string);
                    let code = process_code_defaults()
                        .into_iter()
                        .find(|field| field.path.eq_ignore_ascii_case(&record.raw_key))
                        .ok_or_else(|| format!("未知过程参数：{}", record.raw_key))?;
                    if let Some(existing) = process_doc.get(&record.raw_key).cloned() {
                        process_doc
                            .set(
                                &record.raw_key,
                                typed_process_known(code.kind, &existing, &record.value)?,
                            )
                            .map_err(|error| format!("{error:#}"))?;
                    } else if code.insertable {
                        process_doc
                            .insert(
                                &record.raw_key,
                                typed_process(code.kind, &record.value)?,
                                code.group,
                            )
                            .map_err(|error| format!("{error:#}"))?;
                    } else {
                        return Err(format!("{} 不是可安全新增的过程参数", record.raw_key));
                    }
                    Ok((current, path))
                }
                Storage::ReadOnly => Err("只读参数不能导入".into()),
            };
            match result {
                Ok((current, path)) => {
                    item.current_value = current.clone();
                    item.file = path.to_string_lossy().into_owned();
                    item.status = if current.as_deref() == Some(record.value.as_str()) {
                        "no-change"
                    } else if current.is_some() {
                        "overwrite"
                    } else {
                        "applicable"
                    }
                    .into();
                }
                Err(reason) => item.reason = Some(reason),
            }
            items.push(item);
        }

        if let Err(reason) = validate_runtime_contract(&doc, std::path::Path::new(dir), facts)
            .and_then(|_| validate_changed_fields(&doc, &changed_fields))
        {
            items.push(ParameterImportItem {
                target_case: target.to_string(),
                parameter_id: "<batch>".into(),
                status: "incompatible".into(),
                reason: Some(reason),
                current_value: None,
                new_value: String::new(),
                file: case_file.to_string_lossy().into_owned(),
            });
        }
        writes.push((case_file, doc.to_string()));
        writes.extend(
            process_docs
                .into_iter()
                .map(|(path, doc)| (path, doc.to_string())),
        );
    }
    writes.sort_by(|left, right| left.0.cmp(&right.0));
    writes.dedup_by(|left, right| left.0 == right.0);
    let version_token = files_version(&writes)?;
    let can_apply = items.iter().all(|item| item.status != "incompatible");
    let files = writes
        .iter()
        .filter(|(path, text)| {
            std::fs::read_to_string(path)
                .map(|current| current != *text)
                .unwrap_or(true)
        })
        .map(|(path, _)| path.to_string_lossy().into_owned())
        .collect();
    Ok(PreparedParameterImport {
        preview: ParameterImportPreview {
            can_apply,
            catalog_version_compatible: catalog_ok,
            version_token,
            items,
            files,
        },
        writes,
    })
}

#[tauri::command]
pub fn preview_import_parameter_overrides(
    dirs: Vec<String>,
    file: String,
    kernel_dir: Option<String>,
) -> Result<ParameterImportPreview, String> {
    Ok(prepare_parameter_import(&dirs, &file, kernel_dir.as_deref())?.preview)
}

#[tauri::command]
pub fn apply_import_parameter_overrides(
    dirs: Vec<String>,
    file: String,
    expected_version: String,
    kernel_dir: Option<String>,
) -> Result<ParameterImportResult, String> {
    let prepared = prepare_parameter_import(&dirs, &file, kernel_dir.as_deref())?;
    if !prepared.preview.can_apply {
        return Err("导入预检失败；没有修改任何文件".into());
    }
    if expected_version != prepared.preview.version_token {
        return Err("预检后配置已被外部修改；请重新预览导入".into());
    }
    let changed = write_files_atomic(&prepared.writes)?;
    Ok(ParameterImportResult {
        records: prepared.preview.items.len(),
        changed,
        files: prepared.preview.files,
    })
}

/// 在给定内核下，哪些字段**用不上**。
///
/// 判据是内核 `manifest.json` 里的 `macros` —— 那是**构建期就写下的事实**，
/// 不是运行时猜的。字段要求的宏有一个不在里面，它在这个内核下就没有意义：
/// 用户设了不会有任何效果，而界面上摆着它只会让人以为设了有用。
///
/// 返回的是**用不上的**那一批，不是能用的：前端拿同一份名单同时过滤
/// 参数与输出变量，切换内核后重新读取即可。
#[tauri::command]
pub fn irrelevant_fields(kernel_dir: String) -> Result<Vec<String>, String> {
    let k = colm_kernel::Kernel::open_manifest(std::path::Path::new(&kernel_dir))
        .map_err(|e| format!("{e:#}"))?;
    let have: std::collections::BTreeSet<&str> =
        k.manifest.macros.iter().map(String::as_str).collect();
    Ok(colm_schema::all()
        .iter()
        .filter(|f| !field_is_relevant(f, &have))
        .map(|f| f.name.to_string())
        .collect())
}

/// 一个源码字段是否对这组内核宏有意义。
fn field_is_relevant(field: &colm_schema::Field, have: &std::collections::BTreeSet<&str>) -> bool {
    // 这项在 MOD_Namelist.F90 里无条件派生 history/restart 路径；源码用法扫描
    // 排除了该文件，所以会误把它只归给 CatchLateralFlow。
    if field.name == "DEF_dir_output" {
        return true;
    }
    if !field.requires.iter().all(|m| have.contains(m)) {
        return false;
    }
    match field_section(field.name, field.group) {
        // 这些开关有一部分在公共 namelist 代码里无守护地出现，但对应子系统
        // 没编进内核时设置它们仍然不会产生任何效果。
        //
        // 没有「城市」这一条了：LULC/BGC/CROP/URBAN/LULCC 那组改造把
        // URBAN_MODEL 也变成运行时开关了（`DEF_URBAN_RUN`），
        // `main/URBAN/` 始终编译进去，`URBAN_MODEL` 本身从
        // `include/define.h` 里彻底消失——城市字段现在在每个内核下都
        // 「有意义」（能不能真的看到城市输出取决于 `DEF_URBAN_RUN`
        // 本身怎么设，那是运行时的事，不是这个函数管的编译期相关性）。
        Some("数据同化") => have.contains("DataAssimilation"),
        // 单点内核没有河网，整个分栏都没有意义。上游至少有
        // `DEF_ElementNeighbour_file` 和 `DEF_Reservoir_Method` 漏了 `requires`；
        // 只逐项补洞会让下一个漏标字段再次把空分栏撑出来。因此这里以过程
        // 是否编进内核为分栏总闸门，字段自身更细的 `requires` 已在上面检查。
        Some("河道与水库") => {
            have.contains("CaMa_Flood")
                || have.contains("GridRiverLakeFlow")
                || have.contains("CatchLateralFlow")
        }
        // SinglePoint 在时间管理器里自己固定 360×180 block 映射，不读区域边界、
        // mesh、PIO 分组或用户给的 block 划分。CPU 并发是 GUI 自己的批量设置，
        // 不属于这些 namelist 字段；入口保留，但这一整张无效参数表要隐藏。
        Some("网格与并行") => !have.contains("SinglePoint"),
        _ => true,
    }
}

/// 一个字段在当前算例里的交互状态。
///
/// `irrelevant_fields` 只回答编译期问题；这里把内核宏与 case.nml 当前值组合起来，
/// 避免前端各处分散维护一套迟早会漂移的依赖关系。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FieldMode {
    Editable,
    Disabled,
    Hidden,
}

#[derive(Debug, Clone, Serialize)]
pub struct FieldState {
    pub name: String,
    pub mode: FieldMode,
    pub reason: Option<&'static str>,
    /// 非空时覆盖 schema 的取值集合。用于表达运行时互斥和 SinglePoint
    /// 不支持的枚举值，而不是等 CoLM 启动以后再纠正。
    pub allowed_values: Vec<&'static str>,
    /// 批量中至少两个算例对这个字段的状态不同。前端仍按“任一算例有效就显示”
    /// 的安全方向处理，但必须明确警告，不能让代表算例掩盖差异。
    pub mixed: bool,
    /// `MOD_Const_LC.F90` 按分类体系和地类解析出的内置值。它不是 case.nml
    /// 里的显式覆盖，因此与 schema 中的“未设置”哨兵分开传给前端。
    pub context_default: Option<String>,
    /// 批量站点的内置地类默认值不同。仍允许 All 写同一个显式覆盖，但前端
    /// 必须先提醒用户，不能把第一个站点的值冒充整批默认值。
    pub default_mixed: bool,
    /// 当前字段实际指向的类型/槽位。普通算例标量为空；LCT 参数例如
    /// `IGBP-5` / `USGS-14`。前端只展示，不自行推断作用域。
    pub scope_label: Option<String>,
    /// 模型或类型表的内置值，与 case.nml 中是否显式设置分开。
    pub built_in_default: Option<String>,
    /// 当前文件中的显式覆盖；`None` 表示继承内置值。
    pub override_value: Option<String>,
    /// 当前运行实际使用的值。
    pub effective_value: Option<String>,
    /// 有效值来源，例如 `case.nml`、`MOD_Const_LC.F90` 或
    /// `MOD_Namelist.F90`。
    pub provenance: String,
    /// 批量目标的显式覆盖或有效值是否不同。
    pub override_mixed: bool,
    pub effective_mixed: bool,
}

fn runtime_is_rust(engine: Option<&str>) -> Result<bool, String> {
    match engine.unwrap_or("rust") {
        "rust" => Ok(true),
        "fortran" => Ok(false),
        other => Err(format!(
            "未知模型引擎 {other:?} / Unknown model engine {other:?}"
        )),
    }
}

struct VisibilityContext<'a> {
    doc: &'a colm_namelist::Document,
    have: &'a std::collections::BTreeSet<&'a str>,
    /// 甲烷算例 CH4 参数文件里的淹没方案（读不到算例目录时为 `None`）。
    methane_mode: Option<String>,
    rust_engine: bool,
    single: bool,
    usgs: bool,
    lct: bool,
    pft: bool,
    pc: bool,
    vg: bool,
    bgc: bool,
    crop: bool,
    site_requires_crop: bool,
    urban: bool,
    ncar_urban: bool,
    lulcc: bool,
    material: bool,
    isotope_material: bool,
    site_landtype: i64,
    soil_init: bool,
    snow_init: bool,
    cn_init: bool,
    water_table_init: bool,
    downscale: bool,
    downscale_simple: bool,
    site_lai: bool,
    lai_feedback: bool,
    lai_change_yearly: bool,
    soil_reflectance_scheme: i64,
    runoff: i64,
    snicar: bool,
    aerosol_readin: bool,
    ozone_stress: bool,
    ozone_data: bool,
    plant_hydraulics: bool,
    dynamic_wetland: bool,
    interception: i64,
    medlyn: bool,
    wuest: bool,
}

pub(crate) fn logical(doc: &colm_namelist::Document, name: &str) -> bool {
    match doc.get(name) {
        Some(colm_namelist::Value::Bool(value)) => *value,
        _ => matches!(
            colm_schema::find(name).map(|field| field.default),
            Some(colm_schema::Default::Logical(true))
        ),
    }
}

pub(crate) fn integer(doc: &colm_namelist::Document, name: &str) -> i64 {
    match doc.get(name) {
        Some(colm_namelist::Value::Int(value)) => *value,
        _ => match colm_schema::find(name).map(|field| field.default) {
            Some(colm_schema::Default::Integer(value)) => value,
            _ => 0,
        },
    }
}

fn parse_real(value: &str) -> Option<f64> {
    colm_namelist::real_literal(value)?
        .replace(['d', 'D'], "e")
        .parse()
        .ok()
}

pub(crate) fn real(doc: &colm_namelist::Document, name: &str) -> f64 {
    match doc.get(name) {
        Some(value) => value.as_f64().or_else(|| parse_real(&value.to_string())),
        None => match colm_schema::find(name).map(|field| field.default) {
            Some(colm_schema::Default::Real(value)) => parse_real(value),
            Some(colm_schema::Default::Integer(value)) => Some(value as f64),
            _ => None,
        },
    }
    .unwrap_or(f64::NAN)
}

pub(crate) fn character(doc: &colm_namelist::Document, name: &str) -> String {
    match doc.get(name) {
        Some(colm_namelist::Value::Str(value)) => value.clone(),
        _ => match colm_schema::find(name).map(|field| field.default) {
            Some(colm_schema::Default::Str(value)) => value.to_string(),
            _ => String::new(),
        },
    }
}

fn ncar_urban_properties(
    doc: &colm_namelist::Document,
    case_dir: Option<&std::path::Path>,
) -> Option<std::path::PathBuf> {
    let raw = character(doc, "DEF_dir_rawdata");
    let raw = raw.trim();
    if raw.is_empty() || raw.eq_ignore_ascii_case("null") {
        return None;
    }
    let root = std::path::Path::new(raw);
    let root = if root.is_absolute() {
        root.to_path_buf()
    } else {
        case_dir?.join(root)
    };
    Some(root.join("urban/NCAR_urban_properties.nc"))
}

impl<'a> VisibilityContext<'a> {
    fn new(
        doc: &'a colm_namelist::Document,
        have: &'a std::collections::BTreeSet<&'a str>,
    ) -> Self {
        Self::new_at(doc, have, None)
    }

    fn new_at(
        doc: &'a colm_namelist::Document,
        have: &'a std::collections::BTreeSet<&'a str>,
        case_dir: Option<&std::path::Path>,
    ) -> Self {
        Self {
            doc,
            have,
            methane_mode: case_dir.and_then(|dir| methane_mode(doc, dir)),
            rust_engine: true,
            // 单点判据：内核宏优先；但新建算例向导/内核未选时 backend 拿到的是带 SITE_fsitedata
            // 的草稿、宏里还没有 SinglePoint。只看宏会把站点身份字段（SITE_landtype 等）当成可编辑，
            // 界面上就出现“地表覆盖类型 = -1”“从站点文件读取地表类型 = 关”这种迷惑默认值。
            // 已经有站点文件就是单点（空间算例没有 SITE_fsitedata）。
            single: have.contains("SinglePoint") || doc.get("SITE_fsitedata").is_some(),
            usgs: have.contains("LULC_USGS"),
            lct: logical(doc, "DEF_USE_LCT"),
            pft: logical(doc, "DEF_USE_PFT"),
            pc: logical(doc, "DEF_USE_PC"),
            vg: !logical(doc, "DEF_USE_Campbell_SOIL_MODEL"),
            bgc: logical(doc, "DEF_USE_BGC"),
            crop: have.contains("CROP"),
            site_requires_crop: false,
            urban: logical(doc, "DEF_URBAN_RUN"),
            ncar_urban: case_dir.is_some_and(|dir| {
                crate::remote::server_case_owner(&dir.to_string_lossy())
                    .ok()
                    .flatten()
                    .is_some()
            }) || ncar_urban_properties(doc, case_dir)
                .is_some_and(|path| path.is_file()),
            lulcc: logical(doc, "DEF_USE_LULCC"),
            material: material_enabled(doc),
            // 上游把材料子系统拆成 isotope / methane / solute / sediment 四个 family，
            // 同位素专属参数（分馏、含水层混合水量等）只看 DEF_USE_ISOTOPE。
            isotope_material: logical(doc, "DEF_USE_ISOTOPE"),
            site_landtype: integer(doc, "SITE_landtype"),
            soil_init: logical(doc, "DEF_USE_SoilInit"),
            snow_init: logical(doc, "DEF_USE_SnowInit"),
            cn_init: logical(doc, "DEF_USE_CN_INIT"),
            water_table_init: logical(doc, "DEF_USE_WaterTableInit"),
            downscale: logical(doc, "DEF_USE_Forcing_Downscaling"),
            downscale_simple: logical(doc, "DEF_USE_Forcing_Downscaling_Simple"),
            site_lai: logical(doc, "USE_SITE_LAI"),
            lai_feedback: logical(doc, "DEF_USE_LAIFEEDBACK"),
            lai_change_yearly: logical(doc, "DEF_LAI_CHANGE_YEARLY"),
            soil_reflectance_scheme: integer(doc, "DEF_SOIL_REFL_SCHEME"),
            runoff: integer(doc, "DEF_Runoff_SCHEME"),
            snicar: logical(doc, "DEF_USE_SNICAR"),
            aerosol_readin: logical(doc, "DEF_Aerosol_Readin"),
            // 城市模型打开时上游把 WUE、植物水力、臭氧胁迫强制关掉（`MOD_Namelist.F90:2368-2376`），
            // 这里取生效值，它们的参数才不会在城市算例里冒出来（Ball–Berry 参数反而要显示）。
            ozone_stress: logical(doc, "DEF_USE_OZONESTRESS") && !logical(doc, "DEF_URBAN_RUN"),
            ozone_data: logical(doc, "DEF_USE_OZONEDATA"),
            plant_hydraulics: logical(doc, "DEF_USE_PLANTHYDRAULICS")
                && !logical(doc, "DEF_URBAN_RUN"),
            dynamic_wetland: logical(doc, "DEF_USE_Dynamic_Wetland"),
            interception: integer(doc, "DEF_Interception_scheme"),
            medlyn: logical(doc, "DEF_USE_MEDLYNST"),
            wuest: logical(doc, "DEF_USE_WUEST") && !logical(doc, "DEF_URBAN_RUN"),
        }
    }

    fn waterbody(&self) -> bool {
        self.site_landtype == if self.usgs { 16 } else { 17 }
    }

    fn wetland(&self) -> bool {
        self.site_landtype == if self.usgs { 17 } else { 11 }
    }

    // Capability is broader than activation: a valid Rust PFT/PC+BGC case must be
    // able to configure crop options before a crop flag or planting date exists.
    fn crop_capable(&self) -> bool {
        (self.crop || self.rust_engine && (self.pft || self.pc) && self.bgc)
            && !self.urban
            && (!self.single || self.cropland() || self.rust_engine && self.site_landtype < 0)
    }

    fn cropland(&self) -> bool {
        self.site_landtype == if self.usgs { 7 } else { 12 }
    }

    fn urban_land(&self) -> bool {
        self.site_landtype == if self.usgs { 1 } else { 13 }
    }

    fn glacier(&self) -> bool {
        self.site_landtype == if self.usgs { 24 } else { 15 }
    }

    fn natural_pft_land(&self) -> bool {
        !(self.waterbody()
            || self.wetland()
            || self.urban_land()
            || self.glacier()
            || self.crop && self.cropland())
    }

    fn biological_land(&self) -> bool {
        self.natural_pft_land() || (self.crop && self.cropland())
    }

    fn soil_hydrology(&self) -> bool {
        !self.single
            || (!self.glacier() && (!self.waterbody() || logical(self.doc, "DEF_USE_Dynamic_Lake")))
    }

    fn valid_landtype(&self) -> bool {
        (1..=if self.usgs { 24 } else { 17 }).contains(&self.site_landtype)
    }
}

fn simulation_stamp(doc: &colm_namelist::Document, prefix: &str) -> i64 {
    let int = |suffix: &str| integer(doc, &format!("{prefix}{suffix}"));
    civil_stamp(int("year"), int("month"), int("day"), int("sec"))
}

fn civil_stamp(y: i64, m: i64, d: i64, sec: i64) -> i64 {
    // Howard Hinnant days_from_civil; duplicated here to keep GUI free of chrono.
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    (era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy) * 86_400 + sec
}

fn runtime_paths(
    doc: &colm_namelist::Document,
    case_dir: &std::path::Path,
    crop: Option<bool>,
) -> Result<Vec<(String, bool, String)>, String> {
    let owner = crate::remote::server_case_owner(&case_dir.to_string_lossy())?;
    let base = owner
        .as_ref()
        .map(|(_, directory)| std::path::Path::new(directory))
        .unwrap_or(case_dir);
    let resolve = |raw: &str, label: &str| -> Result<String, String> {
        let raw = raw.trim();
        if raw.is_empty() || raw.eq_ignore_ascii_case("null") {
            return Err(format!("请为 {label} 选择数据路径"));
        }
        if raw.chars().any(char::is_control) {
            return Err(format!("{label} 路径不能含控制字符"));
        }
        let absolute = if owner.is_some() {
            raw.starts_with('/')
        } else {
            std::path::Path::new(raw).is_absolute()
        };
        let path = if absolute {
            raw.to_owned()
        } else {
            if owner.is_some() {
                format!("{}/{}", base.display(), raw)
            } else {
                base.join(raw).to_string_lossy().into_owned()
            }
        };
        Ok(path)
    };
    let mut paths = Vec::new();
    for (switch, key, directory, applicable) in [
        ("DEF_USE_SoilInit", "DEF_file_SoilInit", false, true),
        ("DEF_USE_SnowInit", "DEF_file_SnowInit", false, true),
        ("DEF_USE_CN_INIT", "DEF_file_cn_init", false, true),
        (
            "DEF_USE_WaterTableInit",
            "DEF_file_WaterTable",
            false,
            !logical(doc, "DEF_USE_SoilInit"),
        ),
        (
            "DEF_USE_Forcing_Downscaling",
            "DEF_DS_HiresTopographyDataDir",
            true,
            true,
        ),
        (
            "DEF_USE_OZONEDATA",
            "DEF_file_Ozone",
            false,
            logical(doc, "DEF_USE_OZONESTRESS"),
        ),
    ] {
        if applicable && logical(doc, switch) {
            paths.push((
                resolve(&character(doc, key), key)?,
                directory,
                key.to_owned(),
            ));
        }
    }
    if logical(doc, "DEF_URBAN_RUN") && integer(doc, "DEF_URBAN_type_scheme") == 1 {
        paths.push((
            format!(
                "{}/urban/NCAR_urban_properties.nc",
                resolve(&character(doc, "DEF_dir_rawdata"), "NCAR 城市分类")?.trim_end_matches('/')
            ),
            false,
            "NCAR 城市分类".into(),
        ));
    }
    let mut files = bgc_runtime_files(
        logical(doc, "DEF_USE_BGC"),
        integer(doc, "DEF_NDEP_FREQUENCY"),
        logical(doc, "DEF_USE_NITRIF"),
        logical(doc, "DEF_USE_FIRE"),
    )?;
    if crop.unwrap_or_else(|| logical(doc, "DEF_USE_CROP")) {
        files.extend(
            crop_runtime_files(
                real(doc, "DEF_TUNING_CROP_PLANTING_DAY"),
                logical(doc, "DEF_USE_FERT"),
                integer(doc, "DEF_FERT_SOURCE"),
                logical(doc, "DEF_USE_IRRIGATION"),
                integer(doc, "DEF_IRRIGATION_ALLOCATION"),
            )
            .into_iter()
            .map(|(name, _)| name.to_owned()),
        );
    }
    if !files.is_empty() {
        let root = resolve(&character(doc, "DEF_dir_runtime"), "BGC/作物 runtime")?;
        paths.extend(files.into_iter().map(|name| {
            (
                format!("{}/{}", root.trim_end_matches('/'), name),
                false,
                runtime_file_label(&name).to_owned(),
            )
        }));
    }
    Ok(paths)
}

/// Dataset checks use the owning server; numerical and process rules stay in this module.
pub(crate) fn server_runtime_paths(
    doc: &colm_namelist::Document,
    case_dir: &std::path::Path,
    kernel_dir: Option<&str>,
) -> Result<serde_json::Value, String> {
    let crop = effective_crop(doc, case_dir, kernel_facts(kernel_dir)?)?;
    Ok(serde_json::Value::Array(
        runtime_paths(doc, case_dir, Some(crop))?
            .into_iter()
            .map(|(path, directory, _)| serde_json::json!({ "path": path, "directory": directory }))
            .collect(),
    ))
}

fn is_expert_tuning_name(name: &str) -> bool {
    colm_case::land_cover::is_parameter(name)
        || colm_case::land_cover::per_class_stomatal_name(name).is_some()
        || name.starts_with("DEF_TUNING_")
        || name.starts_with("DEF_PH_")
        || name == "DEF_OZONE_KO3"
        || matches!(
            name,
            "DEF_DS_TEMP_LAPSE_RATE"
                | "DEF_DS_LONGWAVE_LAPSE_RATE"
                | "DEF_DS_LONGWAVE_LIMIT"
                | "DEF_DS_SHORTWAVE_LIMIT"
                | "DEF_DS_SHORTWAVE_SIMPLE_LIMIT"
        )
}

fn validate_real_value(name: &str, value: f64) -> Result<(), String> {
    if colm_case::land_cover::is_parameter(name) {
        return colm_case::land_cover::validate_override(name, value).map_err(|e| format!("{e:#}"));
    }
    // 整算例的五个气孔标量（哨兵 -1 表示用各地类/PFT 的表值）；范围在调优目录里。
    if colm_case::land_cover::per_class_stomatal_name(name).is_some() {
        return colm_case::tuning::validate_value(name, value).map_err(|e| format!("{e:#}"));
    }
    let one_of = |names: &[&str]| names.contains(&name);
    if !value.is_finite() {
        return Err(format!("{name} 必须是有限数值"));
    }
    if one_of(&[
        "DEF_TUNING_ZLND",
        "DEF_TUNING_ZSNO",
        "DEF_TUNING_CSOILC",
        "DEF_TUNING_DEWMX",
        "DEF_TUNING_CAPR",
        "DEF_TUNING_TRSMX0",
        "DEF_TUNING_WETWATMAX",
        "DEF_TUNING_SOIL_ICE_IMPEDANCE",
        "DEF_TUNING_TOPMOD_DECAY",
        "DEF_TUNING_SNOW_COVER_EXPONENT",
        "DEF_TUNING_IRRIGATION_DURATION_SEC",
        "DEF_TUNING_IRRIGATION_MAX_DEPTH",
        "DEF_PH_CROOT_LATERAL_LENGTH",
        "DEF_PH_K_AXS",
        "DEF_PH_FROOT_CARBON",
        "DEF_PH_ROOT_RADIUS",
        "DEF_PH_ROOT_DENSITY",
        "DEF_PH_FROOT_LEAF",
        "DEF_PH_KRMAX",
    ]) && value <= 0.0
    {
        return Err(format!("{name} 必须大于 0"));
    }
    if name == "DEF_TUNING_PONDMX" && value < 0.0 {
        return Err(format!("{name} 必须不小于 0"));
    }
    if name == "DEF_TUNING_IRRIGATION_PONDMX" && value < 0.0 {
        return Err(format!("{name} 必须不小于 0"));
    }
    if one_of(&[
        "DEF_TUNING_CNFAC",
        "DEF_TUNING_SSI",
        "DEF_DS_LONGWAVE_LIMIT",
        "DEF_DS_SHORTWAVE_LIMIT",
        "DEF_DS_SHORTWAVE_SIMPLE_LIMIT",
    ]) && !(0.0..=1.0).contains(&value)
    {
        return Err(format!("{name} 必须在 0 到 1 之间"));
    }
    if name == "DEF_TUNING_WIMP" && !(0.0..1.0).contains(&value) {
        return Err(format!("{name} 必须大于等于 0 且小于 1"));
    }
    if matches!(
        name,
        "DEF_TUNING_SIMPLE_VIC_DS" | "DEF_TUNING_SIMPLE_VIC_WS"
    ) && !(value > 0.0 && value < 1.0)
    {
        return Err(format!("{name} 必须大于 0 且小于 1"));
    }
    if matches!(
        name,
        "DEF_TUNING_IRRIGATION_THRESHOLD_FRACTION" | "DEF_TUNING_IRRIGATION_SUPPLY_FRACTION"
    ) && !(0.0..=1.0).contains(&value)
    {
        return Err(format!("{name} 必须在 0 到 1 之间"));
    }
    if name == "DEF_TUNING_IRRIGATION_START_SEC" && !(0.0..86_400.0).contains(&value) {
        return Err(format!("{name} 必须在 0（含）到 86400（不含）秒之间"));
    }
    if name == "DEF_TUNING_IRRIGATION_DURATION_SEC" && value > 86_400.0 {
        return Err(format!("{name} 不能超过 86400 秒"));
    }
    if name == "DEF_TUNING_IRRIGATION_MIN_CPHASE" && !(0.0..=4.0).contains(&value) {
        return Err(format!("{name} 必须在 0 到 4 之间"));
    }
    if name == "DEF_TUNING_IRRIGATION_MAX_CPHASE" && !(value > 0.0 && value <= 4.0) {
        return Err(format!("{name} 必须大于 0 且不超过 4"));
    }
    if name == "DEF_TUNING_CROP_PLANTING_DAY"
        && value != 0.0
        && (!(1.0..=366.0).contains(&value) || value.fract() != 0.0)
    {
        return Err(format!("{name} 必须为 0，或 1 到 366 之间的整数"));
    }
    if one_of(&[
        "DEF_TUNING_SMPMAX",
        "DEF_TUNING_SMPMIN",
        "DEF_TUNING_SMPMAX_HR",
        "DEF_TUNING_SMPMIN_HR",
    ]) && value >= 0.0
    {
        return Err(format!("{name} 必须小于 0"));
    }
    if name == "DEF_OZONE_KO3" && value < 0.0 {
        return Err(format!("{name} 必须不小于 0"));
    }
    if one_of(&["DEF_DS_TEMP_LAPSE_RATE", "DEF_DS_LONGWAVE_LAPSE_RATE"]) && value < 0.0 {
        return Err(format!("{name} 必须不小于 0"));
    }
    Ok(())
}

fn validate_expert_tuning(
    doc: &colm_namelist::Document,
    names: impl IntoIterator<Item = String>,
) -> Result<(), String> {
    let names: std::collections::BTreeSet<String> = names
        .into_iter()
        .filter(|name| is_expert_tuning_name(name))
        .collect();
    for name in &names {
        validate_real_value(name, real(doc, name))?;
    }
    if names.contains("DEF_TUNING_SMPMAX") || names.contains("DEF_TUNING_SMPMIN") {
        let max = real(doc, "DEF_TUNING_SMPMAX");
        let min = real(doc, "DEF_TUNING_SMPMIN");
        if min >= max {
            return Err("DEF_TUNING_SMPMIN 必须小于 DEF_TUNING_SMPMAX".into());
        }
    }
    if names.contains("DEF_TUNING_SMPMAX_HR") || names.contains("DEF_TUNING_SMPMIN_HR") {
        let max = real(doc, "DEF_TUNING_SMPMAX_HR");
        let min = real(doc, "DEF_TUNING_SMPMIN_HR");
        if min >= max {
            return Err("DEF_TUNING_SMPMIN_HR 必须小于 DEF_TUNING_SMPMAX_HR".into());
        }
    }
    if names.contains("DEF_TUNING_SIMPLE_VIC_DS") || names.contains("DEF_TUNING_SIMPLE_VIC_WS") {
        let ds = real(doc, "DEF_TUNING_SIMPLE_VIC_DS");
        let ws = real(doc, "DEF_TUNING_SIMPLE_VIC_WS");
        if ds > ws {
            return Err("DEF_TUNING_SIMPLE_VIC_DS 必须小于等于 DEF_TUNING_SIMPLE_VIC_WS".into());
        }
    }
    if names.contains("DEF_TUNING_IRRIGATION_MIN_CPHASE")
        || names.contains("DEF_TUNING_IRRIGATION_MAX_CPHASE")
    {
        let min = real(doc, "DEF_TUNING_IRRIGATION_MIN_CPHASE");
        let max = real(doc, "DEF_TUNING_IRRIGATION_MAX_CPHASE");
        if min >= max {
            return Err("灌溉起始作物阶段必须小于结束阶段".into());
        }
    }
    if names.contains("DEF_TUNING_IRRIGATION_DURATION_SEC") {
        let duration = real(doc, "DEF_TUNING_IRRIGATION_DURATION_SEC");
        let timestep = real(doc, "DEF_simulation_time%timestep");
        if duration < timestep {
            return Err("灌溉持续时间不能短于一个模型时间步".into());
        }
    }
    Ok(())
}

fn validate_changed_fields(
    doc: &colm_namelist::Document,
    fields: &[FieldChange],
) -> Result<(), String> {
    for field in fields {
        match field.path.as_str() {
            "DEF_file_SoilInit" if !logical(doc, "DEF_USE_SoilInit") => {
                return Err("DEF_file_SoilInit 只对已启用土壤初始场的算例有效".into())
            }
            "DEF_file_SnowInit" if !logical(doc, "DEF_USE_SnowInit") => {
                return Err("DEF_file_SnowInit 只对已启用积雪初始场的算例有效".into())
            }
            "DEF_file_cn_init"
                if !logical(doc, "DEF_USE_CN_INIT") || !logical(doc, "DEF_USE_BGC") =>
            {
                return Err("DEF_file_cn_init 只对已启用 BGC 与 CN 初始场的算例有效".into())
            }
            "DEF_file_WaterTable"
                if !logical(doc, "DEF_USE_WaterTableInit") || logical(doc, "DEF_USE_SoilInit") =>
            {
                return Err("DEF_file_WaterTable 只对独立地下水位初始场有效".into())
            }
            "DEF_DS_HiresTopographyDataDir" if !logical(doc, "DEF_USE_Forcing_Downscaling") => {
                return Err("DEF_DS_HiresTopographyDataDir 只对完整地形强迫降尺度有效".into())
            }
            "DEF_file_Ozone"
                if !(logical(doc, "DEF_USE_OZONESTRESS") && logical(doc, "DEF_USE_OZONEDATA")) =>
            {
                return Err("DEF_file_Ozone 只对已启用臭氧胁迫和臭氧数据读取的算例有效".into())
            }
            "DEF_BALL_BERRY_GRADM" | "DEF_BALL_BERRY_BINTER"
                if logical(doc, "DEF_USE_MEDLYNST") || logical(doc, "DEF_USE_WUEST") =>
            {
                return Err("Ball–Berry 系数只对 Ball–Berry 气孔导度方案有效".into())
            }
            "DEF_MEDLYN_G1" | "DEF_MEDLYN_G0"
                if !logical(doc, "DEF_USE_MEDLYNST") || logical(doc, "DEF_USE_WUEST") =>
            {
                return Err("Medlyn 系数只对 Medlyn 气孔导度方案有效".into())
            }
            "DEF_WUE_LAMBDA"
                if !logical(doc, "DEF_USE_WUEST") || logical(doc, "DEF_USE_MEDLYNST") =>
            {
                return Err("lambda 只对水分利用效率（WUE）气孔导度方案有效".into())
            }
            _ => {}
        }
    }
    validate_expert_tuning(doc, fields.iter().map(|field| field.path.clone()))?;
    Ok(())
}

#[derive(Clone, Copy)]
struct KernelFacts {
    single: bool,
    usgs: bool,
    crop: bool,
    catchment: bool,
    grid_river: bool,
}

const SITE_CROP_REQUIRED: &str = "由作物站点文件决定，固定开启作物过程";

fn site_requires_crop(
    doc: &colm_namelist::Document,
    case_dir: &std::path::Path,
) -> Result<bool, String> {
    if doc.get("SITE_fsitedata").is_none()
        || crate::project::recorded_case(case_dir)
            .remote_directory
            .is_some()
    {
        return Ok(false);
    }
    crate::project::site_crop_if_present(case_dir, doc)
}

fn effective_crop(
    doc: &colm_namelist::Document,
    case_dir: &std::path::Path,
    kernel: Option<KernelFacts>,
) -> Result<bool, String> {
    if kernel.is_some_and(|facts| facts.crop)
        || colm_case::crop_required(doc, case_dir).map_err(|error| error.to_string())?
    {
        return Ok(true);
    }
    site_requires_crop(doc, case_dir)
}

fn refuse_disabled_site_crop(
    doc: &colm_namelist::Document,
    case_dir: &std::path::Path,
    fields: &[FieldChange],
) -> Result<(), String> {
    if matches!(
        doc.get("DEF_USE_CROP"),
        Some(colm_namelist::Value::Bool(false))
    ) && fields
        .iter()
        .any(|field| field.path.eq_ignore_ascii_case("DEF_USE_CROP"))
        && site_requires_crop(doc, case_dir)?
    {
        return Err(SITE_CROP_REQUIRED.into());
    }
    Ok(())
}

fn kernel_facts(kernel_dir: Option<&str>) -> Result<Option<KernelFacts>, String> {
    let Some(dir) = kernel_dir.filter(|dir| !dir.trim().is_empty()) else {
        return Ok(None);
    };
    let kernel = colm_kernel::Kernel::open_manifest(std::path::Path::new(dir))
        .map_err(|error| format!("{error:#}"))?;
    let has = |name: &str| kernel.manifest.macros.iter().any(|macro_| macro_ == name);
    Ok(Some(KernelFacts {
        single: has("SinglePoint"),
        usgs: has("LULC_USGS"),
        crop: has("CROP"),
        catchment: has("CATCHMENT"),
        grid_river: has("GridRiverLakeFlow"),
    }))
}

fn validate_runtime_contract(
    doc: &colm_namelist::Document,
    case_dir: &std::path::Path,
    kernel: Option<KernelFacts>,
) -> Result<(), String> {
    validate_runtime_contract_at(doc, case_dir, case_dir, kernel)
}

fn validate_runtime_contract_at(
    doc: &colm_namelist::Document,
    case_dir: &std::path::Path,
    model_asset_dir: &std::path::Path,
    kernel: Option<KernelFacts>,
) -> Result<(), String> {
    // 旧算例先迁移到 MaterialTransport 的字段名，再按新模型校验；调用方持有的原文不受影响。
    let mut migrated = doc.clone();
    migrate_legacy_material(&mut migrated);
    let doc = &migrated;
    validate_expert_tuning(
        doc,
        colm_schema::all()
            .iter()
            .filter(|field| is_expert_tuning_name(field.name))
            .map(|field| field.name.to_string()),
    )?;
    // netCDF deflate 只认 0..=9；Rust 引擎把越界值当错误（`u8::try_from` 之后交给 netCDF），
    // 在这里先拦住，免得跑完预热才在写文件时失败。
    for name in [
        "DEF_HIST_CompressLevel",
        "DEF_REST_CompressLevel",
        "DEF_Srfdata_CompressLevel",
    ] {
        if !(0..=9).contains(&integer(doc, name)) {
            return Err(format!("{name} 必须在 0 到 9 之间"));
        }
    }
    let timestep = real(doc, "DEF_simulation_time%timestep");
    // Rust 的 history 时间表要求整秒步长（`open_history_session`）。
    if !timestep.is_finite() || timestep <= 0.0 || timestep > 3600.0 || timestep.fract() != 0.0 {
        return Err("DEF_simulation_time%timestep 必须是 1 到 3600 之间的整秒数".into());
    }
    for name in ["DEF_HIST_lon_res", "DEF_HIST_lat_res"] {
        let value = real(doc, name);
        if !(value.is_finite() && value > 0.0) {
            return Err(format!("{name} 必须是正的有限数值"));
        }
    }

    let lct = logical(doc, "DEF_USE_LCT");
    let pft = logical(doc, "DEF_USE_PFT");
    let pc = logical(doc, "DEF_USE_PC");
    if [lct, pft, pc].into_iter().filter(|on| *on).count() != 1 {
        return Err("DEF_USE_LCT / DEF_USE_PFT / DEF_USE_PC 必须且只能开启一个".into());
    }

    let bgc = logical(doc, "DEF_USE_BGC");
    let material = material_enabled(doc);
    if logical(doc, "DEF_USE_MEDLYNST") && logical(doc, "DEF_USE_WUEST") {
        // `DEF_USE_WUEST` 缺省就是 `.true.`：只写了 `DEF_USE_MEDLYNST = .true.` 也算同开。
        return Err(
            "Medlyn 与 WUE 气孔导度方案不能同时开启（WUE 缺省是开的；用 Medlyn 时要把 \
                    DEF_USE_WUEST 设为 .false.，或在「气孔导度方案」里重选）"
                .into(),
        );
    }
    let methane = logical(doc, "DEF_USE_METHANE");
    let urban = logical(doc, "DEF_URBAN_RUN");
    let single = kernel.map(|facts| facts.single).unwrap_or_else(|| {
        doc.get("SITE_fsitedata").is_some()
            || doc.get("SITE_lon_location").is_some()
            || doc.get("SITE_lat_location").is_some()
    });
    let usgs = kernel
        .map(|facts| facts.usgs)
        .unwrap_or_else(|| logical(doc, "DEF_USE_USGS"));
    let crop = effective_crop(doc, case_dir, kernel)?;

    if bgc && !(pft || pc) {
        return Err("DEF_USE_BGC 需要 DEF_USE_PFT 或 DEF_USE_PC".into());
    }
    if crop && !bgc {
        return Err("当前 CROP 内核需要同时开启 DEF_USE_BGC".into());
    }
    if material {
        if urban {
            return Err("城市模式暂不支持示踪与物质输运".into());
        }
        // 上游在 van Genuchten 下先把变饱和流强制打开再检查材料（`MOD_Namelist.F90:1886-1907`），
        // 所以只有 Campbell 会挡住；字面上的 `.false.` 不算（界面在 van Genuchten 下也不显示它）。
        if logical(doc, "DEF_USE_Campbell_SOIL_MODEL") {
            return Err("示踪与物质输运需要 van Genuchten/VariablySaturatedFlow 土壤水方案".into());
        }
        if methane && (!bgc || !(pft || pc)) {
            return Err("甲烷输运需要 BGC 且使用 PFT 或 PC 次网格".into());
        }
        // 河道泥沙（`SEDIMENT` provider）挂在网格河湖汇流上：单点内核不编它，空间算例要打开河湖汇流。
        let sediment = logical(doc, "DEF_USE_SEDIMENT");
        if sediment {
            if single {
                return Err("河道泥沙只能用于空间算例（单点内核没有网格河湖汇流）".into());
            }
            let kernel_river = kernel.is_none_or(|facts| facts.grid_river);
            if !(kernel_river && logical(doc, "DEF_USE_GridRiverLakeFlow")) {
                return Err("河道泥沙需要网格河湖汇流：请打开 DEF_USE_GridRiverLakeFlow".into());
            }
        }
        let isotope = logical(doc, "DEF_USE_ISOTOPE");
        if isotope {
            // 变饱和流下的同位素要一份正的含水层参考水量（`MOD_Material_Defs.F90:416-420`）。
            if real(doc, "DEF_MT_AQUIFER_MIXING_WATER_MM") <= 0.0 {
                return Err(
                    "水同位素需要正的含水层混合水量 DEF_MT_AQUIFER_MIXING_WATER_MM（mm）".into(),
                );
            }
            // 开了混合，LULCC 新建的土壤/湿地 patch 没有参考水量，上游停机（第 514 轮）。
            if logical(doc, "DEF_USE_LULCC") {
                return Err(
                    "水同位素不能与 LULCC 同开：新建的土壤 patch 没有含水层参考水量，上游会停机"
                        .into(),
                );
            }
            if logical(doc, "DEF_ISO_USE_FRACTIONATION") {
                // 分馏要读同位素水汽强迫（`MOD_Material_Forcing.F90:773-779`），材料强迫不支持 POINT。
                if single {
                    return Err("同位素分馏要读同位素水汽强迫，单点没有物质强迫；请关掉分馏".into());
                }
                // 内置参数文件里的同位素强迫读 IsoGSM 的降水与比湿文件，要求主强迫也是 IsoGSM。
                if let Some(dataset) = forcing_dataset(doc, case_dir) {
                    if !dataset.eq_ignore_ascii_case("IsoGSM") {
                        return Err(format!(
                            "同位素分馏要用 IsoGSM 驱动（同位素降水与水汽来自 IsoGSM），当前强迫是 {dataset}"
                        ));
                    }
                }
            }
        }
        let relative_humidity = real(doc, "DEF_ISO_CG_RELHUM_MAX");
        if !(relative_humidity > 0.0 && relative_humidity < 1.0) {
            return Err("DEF_ISO_CG_RELHUM_MAX 必须严格位于 0 与 1 之间".into());
        }
        for name in [
            "DEF_ISO_SNOWMELT_EQUILIBRATION",
            "DEF_ISO_CANOPY_EQUILIBRATION",
        ] {
            let value = real(doc, name);
            if !value.is_finite() || !(0.0..=1.0).contains(&value) {
                return Err(format!("{name} 必须在 0 到 1 之间"));
            }
        }
        for name in ["DEF_ISO_SUBL_SKIN_MM", "DEF_ISO_ICE_SUPERSAT_SLOPE"] {
            let value = real(doc, name);
            if !value.is_finite() || value < 0.0 {
                return Err(format!("{name} 必须为非负有限数值"));
            }
        }
        for name in [
            "DEF_MT_BALANCE_ABORT_NBAD",
            "DEF_MT_RESID_ABORT_NBAD",
            "DEF_MT_LULCC_ABORT_NBAD",
        ] {
            if integer(doc, name) < 0 {
                return Err(format!("{name} 必须为非负整数"));
            }
        }
    }
    // 流域网格的侧向流（`check_catchment`）还没接城市、LULCC、材料；向导已挡住，这里再拦一次
    // 手改 namelist 的情况，免得要等到预检才报英文错误。
    if kernel.is_some_and(|facts| facts.catchment) {
        for (field, what) in [("DEF_URBAN_RUN", "城市模型"), ("DEF_USE_LULCC", "LULCC")] {
            if logical(doc, field) {
                return Err(format!(
                    "流域网格当前不支持{what}（{field}），请关闭后再运行"
                ));
            }
        }
        // 材料拆成 family 开关后没有单一字段可查，这里统一用派生判定。
        if material_enabled(doc) {
            return Err("流域网格当前不支持示踪与物质输运，请关闭后再运行".into());
        }
    }
    // 甲烷淹没方案与动态湿地、河湖汇流必须一致（`configure_methane_inundation_mode` 不一致就停机）。
    if let Some(mode) = methane_mode(doc, model_asset_dir) {
        let (_, dynamic, river) = methane_mode_facts(&mode).ok_or_else(|| {
            format!(
                "甲烷淹没方案 {mode} 不认识；可选 wetwat、satellite、routing、dynamic_wtd、hybrid"
            )
        })?;
        if dynamic != logical(doc, "DEF_USE_Dynamic_Wetland") {
            return Err(format!(
                "甲烷淹没方案 {mode} 要求 DEF_USE_Dynamic_Wetland = {}",
                if dynamic { ".true." } else { ".false." }
            ));
        }
        let kernel_river = kernel.map_or(!single, |facts| facts.grid_river);
        if river && !(kernel_river && logical(doc, "DEF_USE_GridRiverLakeFlow")) {
            return Err(format!(
                "甲烷淹没方案 {mode} 需要网格河湖汇流（经纬度或非结构网格内核，并打开河湖汇流）"
            ));
        }
    }
    if single && urban && bgc {
        return Err("纯城市 SinglePoint 当前不运行 BGC，请关闭 BGC 或改用自然/混合区域配置".into());
    }
    // 漫滩回馈：与 `colm-rs` 入口同一组条件（编辑页只在打开时把关，之后改了前提也要拦）。
    if logical(doc, "DEF_GridRiverLake_FloodFeedback") {
        let vsf = logical(doc, "DEF_USE_VariablySaturatedFlow")
            || !logical(doc, "DEF_USE_Campbell_SOIL_MODEL");
        let ok = !single
            && kernel.is_none_or(|facts| facts.grid_river)
            && logical(doc, "DEF_USE_GridRiverLakeFlow")
            && integer(doc, "DEF_Runoff_SCHEME") == 0
            && lct
            && !urban
            && vsf;
        if !ok {
            return Err("漫滩回馈陆面需要：网格河湖汇流打开、TOPMODEL 产流（0）、\
                        LCT 次网格、变饱和流，且不开城市"
                .into());
        }
    }
    if logical(doc, "DEF_USE_LULCC") {
        if single {
            return Err("SinglePoint 当前不支持 LULCC".into());
        }
        // 2000 年以前 mksrfdata 只写 1985、1990、1995 年的土地覆盖，运行期却按起始年读（`colm-rs`）。
        let start = integer(doc, "DEF_simulation_time%start_year");
        if start < 2000 && !(start >= 1985 && start % 5 == 0) {
            return Err(format!(
                "LULCC 的起始年 {start} 没有对应的土地覆盖：2000 年以前只有 1985、1990、1995 年"
            ));
        }
        if usgs || bgc {
            return Err("LULCC 当前不支持 USGS 或 BGC".into());
        }
        // `MOD_Namelist`：区域单元流域汇流与 LULCC 同开时上游 `CoLM_stop`。
        if logical(doc, "DEF_UnitCatchment_regional") {
            return Err(
                "区域单元流域汇流（DEF_UnitCatchment_regional）不能与 LULCC 同开，请关闭其一"
                    .into(),
            );
        }
    }

    let paths = runtime_paths(doc, case_dir, Some(crop))?;
    if crate::remote::server_case_owner(&case_dir.to_string_lossy())?.is_none() {
        for (path, directory, label) in paths {
            let metadata = std::fs::metadata(&path)
                .map_err(|error| format!("{label}数据缺失：{path}: {error}"))?;
            if if directory {
                !metadata.is_dir()
            } else {
                !metadata.is_file()
            } {
                return Err(format!(
                    "{label}: {path} {}",
                    if directory {
                        "不是目录"
                    } else {
                        "不是文件"
                    }
                ));
            }
        }
    }
    Ok(())
}

fn runtime_file_label(path: &str) -> &'static str {
    if path.starts_with("ndep/") {
        "氮沉降数据"
    } else if path.starts_with("nitrif/") {
        "硝化数据"
    } else if path.starts_with("fire/") {
        "火灾过程数据"
    } else if path.starts_with("crop/plantdt-") {
        "CROP 播种日期"
    } else {
        "运行时数据"
    }
}

fn bgc_runtime_files(
    bgc: bool,
    ndep_frequency: i64,
    nitrif: bool,
    fire: bool,
) -> Result<Vec<String>, String> {
    if !bgc {
        return Ok(Vec::new());
    }
    let ndep = match ndep_frequency {
        1 => "ndep/fndep_colm_hist_simyr1849-2006_1.9x2.5_c100428.nc",
        2 => "ndep/fndep_colm_monthly.nc",
        _ => return Err("DEF_NDEP_FREQUENCY 只能选择年尺度（1）或月尺度（2）".into()),
    };
    let mut files = vec![ndep.to_owned()];
    if nitrif {
        for family in ["CONC_O2_UNSAT", "O2_DECOMP_DEPTH_UNSAT"] {
            for layer in 1..=10 {
                files.push(format!("nitrif/{family}/{family}_l{layer:02}.nc"));
            }
        }
    }
    if fire {
        files.extend(
            [
                "fire/abm_colm_double_fillcoast.nc",
                "fire/peatf_colm_360x720_c100428.nc",
                "fire/gdp_colm_360x720_c100428.nc",
                "fire/colmforc.Li_2017_HYDEv3.2_CMIP6_hdm_0.5x0.5_AVHRR_simyr1850-2016_c180202.nc",
                "fire/clmforc.Li_2012_climo1995-2011.T62.lnfm_Total_c140423.nc",
            ]
            .into_iter()
            .map(str::to_owned),
        );
    }
    Ok(files)
}

pub(crate) fn validate_bgc_runtime_dir(
    root: Option<&std::path::Path>,
    bgc: bool,
    ndep_frequency: i64,
    nitrif: bool,
    fire: bool,
) -> Result<(), String> {
    let files = bgc_runtime_files(bgc, ndep_frequency, nitrif, fire)?;
    if files.is_empty() {
        return Ok(());
    }
    let root =
        root.ok_or("BGC/甲烷算例需要运行时数据目录；请在“基本设定 / 文件与目录”选择 runtime。")?;
    for name in files {
        let label = runtime_file_label(&name);
        let file = root.join(name);
        if !file.is_file() {
            return Err(format!("BGC/甲烷运行时目录缺少{label}：{}", file.display()));
        }
    }
    Ok(())
}

pub(crate) fn crop_runtime_files(
    planting_day: f64,
    fertilisation: bool,
    fertilisation_source: i64,
    irrigation: bool,
    irrigation_allocation: i64,
) -> Vec<(&'static str, &'static str)> {
    let mut files = Vec::new();
    if planting_day <= 0.0 || fertilisation || irrigation {
        files.push((
            "crop/plantdt-colm-64cfts-rice2_fillcoast.nc",
            "CROP 播种日期",
        ));
    }
    if fertilisation {
        files.push((
            if fertilisation_source == 2 {
                "crop/fertilizer_2015soc.nc"
            } else {
                "crop/fertnitro_fillcoast.nc"
            },
            "CROP 施肥",
        ));
    }
    if irrigation {
        files.push(("crop/surfdata_irrigation_method_96x144.nc", "CROP 灌溉"));
        if irrigation_allocation == 3 {
            files.push(("crop/surfdata_irrigation_allocation.nc", "CROP 灌溉分配"));
        }
    }
    files
}

fn hidden(reason: &'static str) -> (FieldMode, Option<&'static str>, Vec<&'static str>) {
    (FieldMode::Hidden, Some(reason), Vec::new())
}

fn disabled(reason: &'static str) -> (FieldMode, Option<&'static str>, Vec<&'static str>) {
    (FieldMode::Disabled, Some(reason), Vec::new())
}

/// Rust 引擎还没移植、只有 Fortran 引擎认的开关：保持缺省时隐藏；已经被改过（手改 namelist
/// 或旧算例）时照常显示并带上原因，让用户看得见、改得回来，而不是把生效的配置藏起来。
fn rust_unported(
    changed: bool,
    reason: &'static str,
) -> (FieldMode, Option<&'static str>, Vec<&'static str>) {
    if changed {
        (FieldMode::Editable, Some(reason), Vec::new())
    } else {
        hidden(reason)
    }
}

/// 上游 `MOD_Namelist` 会强制改成 `.true.` 的开关（Rust 不替 namelist 改，而是直接拒绝）：
/// 已是 `.true.` 时隐藏；被设成 `.false.` 时显示并只允许改回 `.true.`。
fn forced_true(
    c: &VisibilityContext<'_>,
    name: &str,
    reason: &'static str,
) -> (FieldMode, Option<&'static str>, Vec<&'static str>) {
    if logical(c.doc, name) {
        hidden(reason)
    } else {
        (FieldMode::Editable, Some(reason), vec![".true."])
    }
}

fn expert_tuning_runtime_state(
    name: &str,
    c: &VisibilityContext<'_>,
) -> Option<(FieldMode, Option<&'static str>, Vec<&'static str>)> {
    let one_of = |names: &[&str]| names.contains(&name);
    if name.starts_with("DEF_LC_") && colm_case::land_cover::is_parameter(name) {
        if !(c.single && c.lct && c.valid_landtype() && c.biological_land()) {
            return Some(hidden(
                "仅单点 LCT 植被地表使用；PFT/PC 参数来自 MOD_Const_PFT",
            ));
        }
        if colm_case::land_cover::needs_plant_hydraulics(name) && !c.plant_hydraulics {
            return Some(hidden("需要先启用植物水力过程"));
        }
        // 按地类的气孔表只在对应的气孔导度方案里用到，与整算例的那五个标量同一套条件。
        use colm_case::land_cover::Condition;
        let condition = colm_case::land_cover::parameter(name).map(|meta| meta.condition);
        if condition == Some(Condition::BallBerry) && (c.medlyn || c.wuest) {
            return Some(hidden("仅 Ball–Berry 气孔导度方案使用"));
        }
        if condition == Some(Condition::Medlyn) && !c.medlyn {
            return Some(hidden("仅 Medlyn 气孔导度方案使用"));
        }
        if condition == Some(Condition::Wue) && !c.wuest {
            return Some(hidden("仅水分利用效率（WUE）气孔导度方案使用"));
        }
        if name == "DEF_LC_C3C4" {
            return Some((FieldMode::Editable, None, vec!["-1", "0", "1"]));
        }
    }
    if c.single
        && !c.biological_land()
        && one_of(&["DEF_TUNING_CSOILC", "DEF_TUNING_DEWMX", "DEF_TUNING_TRSMX0"])
        && !c.urban
    {
        return Some(hidden("仅植被或城市地表使用"));
    }
    // 蒸腾上限 etrc = trsmx0·roota 只在关闭植物水力时截断蒸腾（`MOD_LeafTemperature.F90:877`、
    // `MOD_LeafTemperaturePC.F90:1565`）；城市模型会强制关掉植物水力，所以城市算例照常可调。
    // 2026-10-23 AT-Neu 的 Morris 筛选实测：默认开着植物水力时它的基本效应精确为 0。
    if name == "DEF_TUNING_TRSMX0" && c.plant_hydraulics {
        return Some(hidden(
            "开启植物水力过程时不使用（蒸腾上限只在关闭植物水力时起作用）",
        ));
    }
    // 区域里总可能有湿地 patch；只有单点才能按站点地表类型判断。
    if name == "DEF_TUNING_WETWATMAX" && c.single && !(c.wetland() || c.dynamic_wetland) {
        return Some(hidden("仅湿地或动态湿地过程使用"));
    }
    if matches!(
        name,
        "DEF_TUNING_SMPMAX" | "DEF_TUNING_SIMPLE_VIC_DS" | "DEF_TUNING_SIMPLE_VIC_WS"
    ) {
        return Some(hidden("当前内核没有活动计算路径使用此字段"));
    }
    if matches!(
        name,
        "DEF_TUNING_SMPMIN" | "DEF_TUNING_SOIL_ICE_IMPEDANCE" | "DEF_TUNING_TOPMOD_DECAY"
    ) && !c.soil_hydrology()
    {
        return Some(hidden("当前单点地表不运行土壤水分过程"));
    }
    if name == "DEF_TUNING_TOPMOD_DECAY" && c.runoff != 0 {
        return Some(hidden("仅 TOPMODEL 产流方案使用"));
    }
    if name.starts_with("DEF_TUNING_IRRIGATION_")
        && !(c.crop_capable() && logical(c.doc, "DEF_USE_IRRIGATION"))
    {
        return Some(hidden("需要 CROP 农田并启用灌溉"));
    }
    if name == "DEF_TUNING_CROP_PLANTING_DAY" && !(c.crop_capable() && (c.single || c.rust_engine))
    {
        return Some(hidden("仅单点 CROP 农田使用"));
    }
    if one_of(&["DEF_TUNING_SMPMAX_HR", "DEF_TUNING_SMPMIN_HR"]) && !c.bgc {
        return Some(hidden("需要 BGC"));
    }
    if name.starts_with("DEF_PH_") && !(c.plant_hydraulics && c.biological_land()) {
        return Some(hidden("需要植被地表并启用植物水力过程"));
    }
    if name == "DEF_OZONE_KO3" && !(c.ozone_stress && c.biological_land()) {
        return Some(hidden("需要植被地表并启用臭氧胁迫"));
    }
    if one_of(&[
        "DEF_DS_TEMP_LAPSE_RATE",
        "DEF_DS_LONGWAVE_LAPSE_RATE",
        "DEF_DS_LONGWAVE_LIMIT",
    ]) && !(c.downscale || c.downscale_simple)
    {
        return Some(hidden("需要先选择一种强迫场降尺度模式"));
    }
    if name == "DEF_DS_LONGWAVE_LAPSE_RATE"
        && character(c.doc, "DEF_DS_longwave_adjust_scheme").eq_ignore_ascii_case("I")
    {
        return Some(hidden("仅长波降尺度方案 II 使用"));
    }
    if name == "DEF_DS_LONGWAVE_LAPSE_RATE" && c.single && !c.glacier() {
        return Some(hidden("方案 II 仅在冰川地表使用此长波递减率"));
    }
    if name == "DEF_DS_SHORTWAVE_LIMIT" && !c.downscale {
        return Some(hidden("仅完整地形强迫降尺度使用"));
    }
    if name == "DEF_DS_SHORTWAVE_SIMPLE_LIMIT" && !c.downscale_simple {
        return Some(hidden("仅简化地形强迫降尺度使用"));
    }
    None
}

/// 取值集合以运行时的 forcing 模板为准：schema 的 `values` 是上游旧白名单（8 个 dataset），
/// 标准模板里的 CMFD/ERA5 等会被它误拒；第 3 步下拉与保存校验必须用同一张权威表
/// （本次验收 P2，F-N-07 残留）。
fn forcing_dataset_values() -> Vec<&'static str> {
    // 模板名 != dataset 标识（ERA5_LEddy→ERA5、MPI-ESM1-2-HR_ssp585→CMIP6）。允许值必须是
    // 模板实际写入的标识集合，再并上引擎 schema 里登记、但模板未覆盖的旧标识（CPL7/GSWP2 等）；
    // 不能直接用模板名，否则合法 CMFD/CMIP6 被拒、非法模板名反而放行（验收复核 P2）。
    let mut values = colm_case::forcing_templates::forcing_dataset_identifiers();
    if let Some(field) = colm_schema::find("DEF_forcing%dataset") {
        for value in field.values.iter().copied() {
            if !values.iter().any(|known| known.eq_ignore_ascii_case(value)) {
                values.push(value);
            }
        }
    }
    values
}

fn field_runtime_state_with_datasets(
    field: &colm_schema::Field,
    c: &VisibilityContext<'_>,
) -> (FieldMode, Option<&'static str>, Vec<&'static str>) {
    let (mode, reason, allowed_values) = field_runtime_state(field, c);
    if field.name.eq_ignore_ascii_case("DEF_forcing%dataset") {
        return (mode, reason, forcing_dataset_values());
    }
    (mode, reason, allowed_values)
}

fn field_runtime_state(
    field: &colm_schema::Field,
    c: &VisibilityContext<'_>,
) -> (FieldMode, Option<&'static str>, Vec<&'static str>) {
    let name = field.name;
    let one_of = |names: &[&str]| names.contains(&name);

    if name == "DEF_USE_CROP" && c.site_requires_crop {
        return (
            FieldMode::Disabled,
            Some(SITE_CROP_REQUIRED),
            vec![".true."],
        );
    }

    // 流域侧向流自己算地表/地下径流（`MOD_SoilSnowHydrology.F90` 的 `#ifndef CatchLateralFlow`
    // 整段跳过产流方案），且 `MOD_Namelist` 把变饱和流强制打开。
    if c.have.contains("CatchLateralFlow")
        && one_of(&[
            "DEF_Runoff_SCHEME",
            "DEF_TOPMOD_method",
            "DEF_VIC_OPT",
            "DEF_TUNING_TOPMOD_DECAY",
            "DEF_USE_VariablySaturatedFlow",
        ])
    {
        return hidden("流域侧向流自行计算产流，并自动开启变饱和流");
    }

    if let Some(state) = expert_tuning_runtime_state(name, c) {
        return state;
    }

    let mut runtime_capabilities = c.have.clone();
    if c.rust_engine && c.crop_capable() {
        runtime_capabilities.insert("CROP");
    }
    if !field_is_relevant(field, &runtime_capabilities) {
        return hidden("当前内核未编入这个功能");
    }

    // 河湖流总开关：只有编进 `GridRiverLakeFlow` 的网格内核有；关掉时这一页其余河道参数都不起作用。
    if name == "DEF_USE_GridRiverLakeFlow" && !c.have.contains("GridRiverLakeFlow") {
        return hidden("当前内核未编入河湖汇流");
    }
    if c.have.contains("GridRiverLakeFlow")
        && name != "DEF_USE_GridRiverLakeFlow"
        && field_section(name, field.group) == Some("河道与水库")
        && !logical(c.doc, "DEF_USE_GridRiverLakeFlow")
    {
        return hidden("河湖流已关闭");
    }

    // 水库参数文件只有调度方案为 1 时才会被读；方案 0 时摆出来只会让人以为设了有用。
    if name == "DEF_ReservoirPara_file" && integer(c.doc, "DEF_Reservoir_Method") == 0 {
        return hidden("仅水库调度方案为 1 时使用");
    }

    // 区域单元流域汇流只影响速度：建例时按范围与 LULCC 自动写入，打开 LULCC 时参数页自动关掉。
    if name == "DEF_UnitCatchment_regional" {
        return hidden("由软件按模拟范围与 LULCC 自动决定");
    }

    if name == "DEF_URBAN_geom_data" {
        return hidden("CoLM 当前只读取并广播此字段，没有任何计算路径使用它");
    }

    // 空间算例没有站点：`SITE_*`/`USE_SITE_*` 只在 SinglePoint 读（`USE_SITE_ForcingReadAhead` 也只在
    // POINT 强迫下生效，`MOD_Forcing.F90:284`）。
    if !c.single && (name.starts_with("SITE_") || name.starts_with("USE_SITE_")) {
        return hidden("空间算例没有站点，站点字段不适用");
    }
    // 计算网格：只显示本内核网格类型用得到的字段；建例时由向导生成/选定的网格文件、分辨率与范围只读，
    // 改了会与已生成的网格（和其上的地表数据）对不上。
    if !c.single {
        let catchment = c.have.contains("CATCHMENT");
        let gridbased = c.have.contains("GRIDBASED");
        if name == "DEF_CatchmentMesh_data" {
            return if catchment {
                disabled("由向导选择的流域网格文件决定；要换网格请重新建算例")
            } else {
                hidden("只有流域网格使用")
            };
        }
        if name == "DEF_file_mesh" {
            return if catchment {
                hidden("流域网格使用 DEF_CatchmentMesh_data，不读这个字段")
            } else {
                disabled("由向导生成或选择的网格文件决定；要换网格请重新建算例")
            };
        }
        if name == "DEF_GRIDBASED_lon_res" || name == "DEF_GRIDBASED_lat_res" {
            return if gridbased {
                disabled("网格已按建例时的分辨率生成；要换分辨率请重新建算例")
            } else {
                hidden("只有经纬度网格使用")
            };
        }
        if name.starts_with("DEF_domain%") {
            return disabled("模拟范围取自建例时的网格；要换范围请重新建算例");
        }
        // 分块只决定 mksrfdata 把地表数据切成哪些块文件（`MOD_Block.F90:104-160`），缺省 72×36 对任何
        // 范围都可用；PIO 分组只用于 Fortran 内核的 MPI IO，Rust 引擎不读。需要时直接改 namelist。
        if c.rust_engine
            && one_of(&[
                "DEF_BlockInfoFile",
                "DEF_AverageElementSize",
                "DEF_nx_blocks",
                "DEF_ny_blocks",
                "DEF_PIO_groupsize",
                "DEF_nIO_eq_nBlock",
            ])
        {
            return hidden("分块与 MPI IO 分组用缺省值即可，Rust 引擎在进程内多线程运行");
        }
    }

    // 河道与水库：三套汇流各读各的字段。流域侧向流只读邻接表、估算河深与水库方案
    // （`MOD_Catch_*`）；网格河湖不读邻接表，CaMa 字段只有编进 CaMa_Flood 才有意义。
    if field_section(name, field.group) == Some("河道与水库") {
        if c.have.contains("CATCHMENT") {
            if !one_of(&[
                "DEF_ElementNeighbour_file",
                "DEF_USE_EstimatedRiverDepth",
                "DEF_Reservoir_Method",
            ]) {
                return hidden("流域网格的侧向流不读这个字段");
            }
        } else if name == "DEF_ElementNeighbour_file" {
            return hidden("只有流域网格使用");
        } else if name.starts_with("DEF_CaMa_") && !c.have.contains("CaMa_Flood") {
            return hidden("当前内核未编入 CaMa-Flood");
        }
    }
    // 漫滩回馈：上游不与 LULCC 同开、产流方案为 0；漫滩曲线现在总是用累积面积。
    // Rust 只移植了 LCT + 变饱和流且无城市的路径（`colm-rs` 入口逐条拒绝）。
    if name == "DEF_GridRiverLake_FloodFeedback" {
        if !c.have.contains("GridRiverLakeFlow") {
            return hidden("当前内核未编入网格河湖汇流");
        }
        let ready = c.runoff == 0
            && c.lct
            && !c.urban
            // 与 `colm-rs` 同一判定：选 van Genuchten（不用 Campbell）时上游强制打开变饱和流。
            && (logical(c.doc, "DEF_USE_VariablySaturatedFlow")
                || !logical(c.doc, "DEF_USE_Campbell_SOIL_MODEL"));
        if c.rust_engine && !ready {
            let reason = "需要：TOPMODEL 产流（0）、LCT 次网格、变饱和流，且不开 LULCC 与城市";
            return if logical(c.doc, name) {
                (FieldMode::Editable, Some(reason), vec![".false."])
            } else {
                disabled(reason)
            };
        }
    }
    // 含水层参考水量只有走通用水输运的同位素用（`MOD_Material_Defs`）；甲烷、溶质都不用。
    if name == "DEF_MT_AQUIFER_MIXING_WATER_MM" && !c.isotope_material {
        return hidden("只有水同位素使用");
    }
    // 分馏由向导按强迫数据决定（要 IsoGSM 同位素降水与水汽）；单点没有材料强迫。
    if name == "DEF_ISO_USE_FRACTIONATION" && c.single {
        return hidden("单点没有物质强迫，不能分馏");
    }
    // 漫滩入渗上限只在回馈里扣水时用（`debit_flood_feedback`）。
    if name == "DEF_GridRiverLake_FloodInfiltMax"
        && !logical(c.doc, "DEF_GridRiverLake_FloodFeedback")
    {
        return hidden("仅漫滩回馈陆面时使用");
    }
    // 向量历史只有非结构网格内核才写（`MOD_Hist.F90:71-75`）；流域网格的向量历史 Rust 还没接。
    if name == "DEF_HISTORY_IN_VECTOR" && !c.have.contains("UNSTRUCTURED") {
        return hidden("只有非结构网格内核写向量历史");
    }
    // 平衡检查只在 Fortran 的 `MOD_CheckEquilibrium` 里做；Rust 引擎不读，打开也不会多出诊断输出。
    // 默认关闭，开着也不影响结果，所以照常可改，只注明引擎。
    if name == "DEF_CheckEquilibrium" && c.rust_engine {
        return (
            FieldMode::Editable,
            Some("仅 Fortran 引擎生效；Rust 引擎不做平衡检查"),
            Vec::new(),
        );
    }
    // GIEMS 文件只有甲烷的卫星淹没方案读（`methane_giems`）。
    if name == "DEF_file_GIEMS"
        && c.methane_mode
            .as_deref()
            .is_some_and(|mode| !matches!(mode, "satellite" | "giems"))
    {
        return hidden("只有甲烷的卫星（GIEMS）淹没方案读取");
    }
    // 空间基流优化：Rust 只接了单块区域（`ParaOpt` 的分块向量文件还没接，`colm-rs` 在前处理之后才拒绝）。
    if name == "DEF_Optimize_Baseflow"
        && c.rust_engine
        && !c.single
        && !c.have.contains("CATCHMENT")
        && spatial_blocks(c.doc) > 1
    {
        return rust_unported(
            logical(c.doc, name),
            "模拟范围跨了多个分块，Rust 引擎的基流优化只支持单块区域，仅 Fortran 引擎生效",
        );
    }
    // `DEF_SUBGRID_SCHEME` 读进来以后上游再没有任何地方用它；次网格由 DEF_USE_LCT/PFT/PC 决定。
    if name == "DEF_SUBGRID_SCHEME" {
        return hidden("CoLM 读入后不使用此字段；次网格由 LCT/PFT/PC 开关决定");
    }
    // 2m WMO 只在经纬度网格上做（mksrfdata 在其它网格上把它关掉，单点也一样）。
    if name == "DEF_Output_2mWMO" && !c.have.contains("GRIDBASED") {
        return hidden("只有经纬度网格输出 2m WMO 气温");
    }
    // 空间算例的网格由向导生成并锁定；网格过滤会改网格的陆地掩膜，等于换网格。
    if name == "DEF_file_mesh_filter" {
        return hidden("网格由向导生成并已锁定；要改范围或掩膜请重新建算例");
    }
    // PC 的快速版与 PFT 的单一 PFT 只对各自的次网格有意义（`MOD_Namelist` 在另一种次网格下关掉它们）。
    if name == "DEF_FAST_PC" && !c.pc {
        return hidden("仅 PC 次网格使用");
    }
    if name == "DEF_SOLO_PFT" && !c.pft {
        return hidden("仅 PFT 次网格使用");
    }
    // 输出变量文件由「输出变量」页管理（`set_fields_batch` 写算例目录下的 history.nml）。
    if name == "DEF_HIST_vars_namelist" {
        return disabled("由「输出变量」页管理，勾选写在算例目录的 history.nml");
    }
    // Fortran 的读写方式开关，不改变结果；Rust 引擎一次读入整段强迫、同步写 history。
    if c.rust_engine && one_of(&["USE_SITE_ForcingReadAhead", "USE_SITE_HistWriteBack"]) {
        return hidden("只影响 Fortran 引擎的读写方式，不改变结果");
    }
    // 单点城市：Rust 的站点地表数据总用站点文件里的城市参数，关掉改读 rawdata 的路径没接。
    if c.rust_engine && name.starts_with("USE_SITE_urban_") {
        return rust_unported(
            !logical(c.doc, name),
            "Rust 引擎总是用站点文件里的城市参数，改读 rawdata 仅 Fortran 引擎生效",
        );
    }
    if name == "USE_SITE_LAI" && c.single && c.urban {
        return hidden("城市单点不按这个开关读 LAI");
    }
    if c.rust_engine && !c.single {
        // Rust 网格历史假定每个 patch 都不被屏蔽（`spatial/history.rs`），2m WMO 虚拟 patch 与
        // 只输出城市都会让它在入口停机。
        if one_of(&["DEF_Output_2mWMO", "DEF_URBAN_ONLY"]) {
            return rust_unported(
                logical(c.doc, name),
                "Rust 引擎尚未移植（网格历史假定 patch 不被屏蔽），仅 Fortran 引擎生效",
            );
        }
        if name == "DEF_HIST_mode" {
            return rust_unported(
                !character(c.doc, name).trim().eq_ignore_ascii_case("one"),
                "Rust 引擎只写单文件（'one'）历史，'block' 仅 Fortran 引擎生效",
            );
        }
        if one_of(&["DEF_HIST_WriteBack", "DEF_HIST_grid_as_model_mesh"]) {
            return rust_unported(
                logical(c.doc, name),
                "Rust 引擎尚未移植，仅 Fortran 引擎生效",
            );
        }
        if name == "DEF_Optimize_Baseflow" && c.have.contains("CATCHMENT") {
            return rust_unported(
                logical(c.doc, name),
                "流域侧向流的基流优化 Rust 引擎尚未移植，仅 Fortran 引擎生效",
            );
        }
    }

    // SinglePoint 在读写完单点 surface data 后直接返回；这些字段只服务于
    // 区域聚合、分块或区域历史输出，继续展示会制造“配置已生效”的假象。
    if c.single
        && one_of(&[
            "USE_srfdata_from_larger_region",
            "DEF_dir_existing_srfdata",
            "USE_srfdata_from_3D_gridded_data",
            "DEF_SOLO_PFT",
            "DEF_FAST_PC",
            "DEF_SUBGRID_SCHEME",
            "DEF_LANDONLY",
            "DEF_USE_DOMINANT_PATCHTYPE",
            "DEF_USE_SOILPAR_UPS_FIT",
            "USE_zip_for_aggregation",
            "DEF_Srfdata_CompressLevel",
            "DEF_Forcing_Interp_Method",
            "DEF_TOPMOD_method",
            "DEF_HISTORY_IN_VECTOR",
            "DEF_HIST_grid_as_forcing",
            "DEF_HIST_grid_as_model_mesh",
            "DEF_HIST_lon_res",
            "DEF_HIST_lat_res",
            "DEF_HIST_mode",
            "DEF_HIST_WriteBack",
            "DEF_URBAN_ONLY",
            "DEF_USE_SrfdataDiag",
        ])
    {
        return hidden("SinglePoint 执行路径不会使用这个字段");
    }
    if c.single && name == "DEF_HIST_CompressLevel" {
        return hidden("单点历史 writer 不使用压缩；此设置仅用于空间/向量历史输出");
    }
    if name == "DEF_TOPMOD_method" && c.runoff != 0 {
        return hidden("仅 TOPMODEL 产流方案使用");
    }

    if one_of(&[
        "DEF_HighResSoil",
        "DEF_HighResVeg",
        "DEF_PROSPECT",
        "DEF_HighResUrban_albedo",
    ]) && !c.have.contains("HYPERSPECTRAL")
    {
        return hidden("当前内核未启用 HYPERSPECTRAL");
    }
    // 站点身份在建例时逐站点写入。批量参数页若允许修改，会把多个站点的
    // 文件、坐标或地类悄悄统一成同一个值，因此 SinglePoint 一律不展示。
    // 自然站的地类来自站点 NetCDF 的 IGBP_classification；城市站固定为 13。
    if c.single
        && one_of(&[
            "SITE_fsitedata",
            "SITE_lon_location",
            "SITE_lat_location",
            "SITE_landtype",
            "USE_SITE_landtype",
        ])
    {
        return hidden("由选择站点并建算例按站点自动确定");
    }
    // 其余站点数据字段跟随实际分类。湖泊、湿地、作物和 PFT 比例只对
    // 对应地表有意义。
    if name == "USE_SITE_pctpfts" && (!(c.pft || c.pc) || !c.natural_pft_land()) {
        return hidden("仅自然地表的 PFT/PC 次网格使用");
    }
    if name == "USE_SITE_pctcrop" && (!c.single || !c.crop_capable()) {
        return hidden("仅 CROP 内核的作物地表使用");
    }
    if name == "USE_SITE_lakedepth" && !c.waterbody() {
        return hidden("仅水体站点使用");
    }
    if name == "USE_SITE_dbedrock" && !logical(c.doc, "DEF_USE_BEDROCK") {
        return hidden("需要先启用基岩过程");
    }

    if matches!(name, "DEF_PC_CROP_SPLIT" | "DEF_PC_RAD_1D")
        && (!c.pc || (c.single && !c.biological_land()))
    {
        return hidden("仅 PC 次网格使用");
    }
    // Rust 只有月尺度 LAI 读取器：`.false.`（8 天 MODIS LAI）时 `colm-rs` 入口拒绝（运行中没有 8 天
    // 读取器，LAI 会停在初值）。缺省 `.true.` 时隐藏；被设成 `.false.` 时显示，只允许改回 `.true.`。
    // 单点城市上游整段不读 LAI，`colm-rs` 也放行，那里保持原样。
    if c.rust_engine && name == "DEF_LAI_MONTHLY" && !c.lai_feedback && !(c.single && c.urban) {
        return forced_true(c, name, "Rust 引擎只读月尺度 LAI，8 天 LAI 尚未移植");
    }
    // 单点自然站点关掉 USE_SITE_LAI 要从 landdata 的 LAI 文件读，Rust 还没接（`MonthlyLeafAreaIndex::read`）。
    if c.rust_engine && name == "USE_SITE_LAI" && c.single && !c.urban {
        return rust_unported(
            !logical(c.doc, name),
            "Rust 引擎只读站点文件里的 LAI，从 landdata 读取尚未移植，仅 Fortran 引擎生效",
        );
    }
    // 单点站点优先读取 site.nc 里的 LAI；这时原始 LAI 数据的年份与时间分辨率
    // 不参与计算。关掉 USE_SITE_LAI 后，才显示对应的回退数据设置。
    if c.single
        && (c.site_lai || c.lai_feedback)
        && one_of(&[
            "DEF_LC_YEAR",
            "DEF_LAI_START_YEAR",
            "DEF_LAI_END_YEAR",
            "DEF_LAI_MONTHLY",
            "DEF_LAI_CHANGE_YEARLY",
        ])
    {
        return hidden(if c.lai_feedback {
            "LAI 由 BGC 叶碳反馈计算"
        } else {
            "当前按站点文件读取 LAI"
        });
    }
    if one_of(&["DEF_LAI_START_YEAR", "DEF_LAI_END_YEAR"]) && !c.lai_change_yearly {
        return hidden("需要先启用叶面积指数逐年变化");
    }
    if c.single && name == "DEF_LC_YEAR" && c.lai_change_yearly {
        return hidden("逐年 LAI 使用模拟年份，不使用单一地表数据年份");
    }
    // 上游在 LULCC 时强制月度、逐年 LAI；PFT/PC 只有月度 LAI 数据。Rust 不替 namelist 改，
    // 设成 `.false.` 要么在入口停机（LULCC），要么静默按 8 天数据走——所以只能改回 `.true.`。
    if c.lulcc && one_of(&["DEF_LAI_MONTHLY", "DEF_LAI_CHANGE_YEARLY"]) {
        return forced_true(c, name, "LULCC 要求月尺度、逐年变化的 LAI");
    }
    if name == "DEF_LAI_MONTHLY" && (c.pft || c.pc || c.urban) {
        return forced_true(c, name, "当前次网格会自动使用月尺度 LAI");
    }
    if name == "DEF_USE_LAIFEEDBACK" && !c.bgc {
        return hidden("需要 BGC");
    }
    if name == "DEF_LULCC_SCHEME" && !c.lulcc {
        return hidden("需要先启用 LULCC");
    }
    if name == "USE_SITE_soilreflectance" && c.soil_reflectance_scheme != 2 {
        return hidden("当前方案按地表覆盖类型估算土壤反照率");
    }

    // 初始场文件是父开关的子项。SoilInit 同时打开时，CoLM 明确忽略独立的
    // water-table 文件；CN 初始化则只在 BGC 下存在。
    if name == "DEF_file_SoilInit" && !c.soil_init {
        return hidden("需要先启用土壤初始场");
    }
    if name == "DEF_file_SnowInit" && !c.snow_init {
        return hidden("需要先启用积雪初始场");
    }
    if one_of(&["DEF_USE_CN_INIT", "DEF_file_cn_init"]) && !c.bgc {
        return hidden("需要 BGC");
    }
    if name == "DEF_file_cn_init" && !c.cn_init {
        return hidden("需要先启用 CN 初始场");
    }
    if name == "DEF_file_WaterTable" && (!c.water_table_init || c.soil_init) {
        return hidden("仅独立地下水位初始化使用");
    }
    if name == "DEF_USE_WaterTableInit" && c.soil_init {
        return hidden("土壤初始场已经包含地下水位初值");
    }

    // 完整与简单降尺度共用数组，不能同时开启。方案 III 依赖仓库中不存在的
    // Python MPI server launcher；内核会 fail-fast，界面只暴露可运行的 I/II。
    if name == "DEF_DS_HiresTopographyDataDir" && !c.downscale {
        return hidden("仅完整地形强迫降尺度需要外部高分辨率地形目录");
    }
    if one_of(&[
        "DEF_DS_precipitation_adjust_scheme",
        "DEF_DS_longwave_adjust_scheme",
    ]) && !(c.downscale || c.downscale_simple)
    {
        return hidden("需要先选择一种强迫场降尺度模式");
    }
    if name == "DEF_USE_Forcing_Downscaling" && c.downscale_simple {
        return (
            FieldMode::Editable,
            Some("简单降尺度已开启；先关闭它才能开启完整降尺度"),
            vec![".false."],
        );
    }
    if name == "DEF_USE_Forcing_Downscaling_Simple" && c.downscale {
        return (
            FieldMode::Editable,
            Some("完整降尺度已开启；先关闭它才能开启简单降尺度"),
            vec![".false."],
        );
    }
    if name == "DEF_DS_precipitation_adjust_scheme" {
        return (FieldMode::Editable, None, vec!["I", "II"]);
    }
    // 站点工作流生成的 forcing.nml 固定使用 POINT 数据集。POINT 的文件名
    // 不含年份，ClimForcing 只把年份替换为 `clim`，因此打开也不会改变读入。
    if name == "DEF_USE_ClimForcing_for_Spinup" && c.single {
        return hidden("站点 POINT 强迫场始终循环同一文件，此开关不会改变读入");
    }

    // 所有 8 种冠层截留方案（1..=8）均已接入 Fortran 主分支内核（MOD_LeafInterception_Schemes）与 Rust 引擎。
    if name == "DEF_Interception_scheme" {
        return (
            FieldMode::Editable,
            None,
            vec!["1", "2", "3", "4", "5", "6", "7", "8"],
        );
    }

    if name == "DEF_MATSIRO_CWCAP_SCALE" && c.interception != 5 {
        return hidden("仅 MATSIRO 截留方案使用");
    }
    if name == "DEF_RSS_SCHEME" && c.lct && c.vg {
        return hidden("LCT + van Genuchten 下 CoLM 会自动关闭土壤表面阻抗");
    }
    if name == "DEF_USE_VariablySaturatedFlow" && c.vg {
        return hidden("van Genuchten 下 CoLM 会自动启用 VSF");
    }
    if one_of(&["DEF_VIC_OPT", "DEF_file_VIC_para", "DEF_file_VIC_OPT"]) && c.runoff != 1 {
        return hidden("仅 VIC runoff 使用");
    }
    if name == "DEF_file_VIC_para" && logical(c.doc, "DEF_VIC_OPT") {
        return hidden("网格 VIC 模式使用网格参数文件");
    }
    if name == "DEF_file_VIC_OPT" && !logical(c.doc, "DEF_VIC_OPT") {
        return hidden("标量 VIC 模式使用文本参数文件");
    }
    // 只有单点能按站点地表类型判断；区域里总可能有水体与湿地 patch。
    // 流域侧向流强制打开动态湖泊（`colm-rs` 的 catchment 分支），改了也不生效。
    if name == "DEF_USE_Dynamic_Lake" && c.have.contains("CatchLateralFlow") {
        return hidden("流域侧向流自动打开动态湖泊");
    }
    // 上游非流域内核在没开变饱和流时把动态湖泊关掉（`MOD_Namelist.F90` dynamic lake 段，`colm-rs` 同一判定：
    // 选 van Genuchten 时变饱和流自动打开）。原来照常可选，存进去了运行时也不生效（GUI 审查 2026-10-22）。
    if name == "DEF_USE_Dynamic_Lake"
        && !logical(c.doc, "DEF_USE_VariablySaturatedFlow")
        && logical(c.doc, "DEF_USE_Campbell_SOIL_MODEL")
    {
        return hidden("没开变饱和流（VSF）时 CoLM 会自动关闭动态湖泊");
    }
    if c.rust_engine && name == "DEF_USE_Dynamic_Lake" && c.urban {
        return rust_unported(
            logical(c.doc, name),
            "Rust 引擎尚未验证动态湖泊与城市模型同开，仅 Fortran 引擎生效",
        );
    }
    if name == "DEF_USE_Dynamic_Lake" && c.single && !c.waterbody() {
        return hidden("仅水体站点使用");
    }
    if name == "DEF_USE_Dynamic_Wetland" && c.single && !c.wetland() {
        return hidden("仅湿地站点使用");
    }
    // 甲烷算例里动态湿地由淹没方案决定（专家页改方案时一并改它），单独改会让两者打架。
    if name == "DEF_USE_Dynamic_Wetland" && is_methane(c.doc) {
        return disabled("由甲烷淹没方案决定：dynamic_wtd / hybrid 时打开，其余关闭");
    }
    // 只有甲烷用它，而且运行时按淹没方案覆盖（`configure_methane_inundation_mode`）。
    if name == "DEF_wetland_finundation_scheme" && !is_methane(c.doc) {
        return hidden("只有甲烷输运使用");
    }

    // BGC/CROP 子过程必须跟随真实运行时/编译期能力，不能依赖整个页面的粗粒度
    // 开关。独立的积雪、臭氧和植被物理选项仍可在 BGC 关闭时使用。
    if one_of(&[
        "DEF_NDEP_FREQUENCY",
        "DEF_USE_NOSTRESSNITROGEN",
        "DEF_USE_SASU",
        "DEF_USE_DiagMatrix",
        "DEF_USE_PN",
        "DEF_USE_NITRIF",
        "DEF_USE_FIRE",
    ]) && (!c.bgc || (c.single && !c.biological_land()))
    {
        return hidden("需要 BGC");
    }
    if one_of(&[
        "DEF_USE_FERT",
        "DEF_FERT_SOURCE",
        "DEF_USE_CNSOYFIXN",
        "DEF_USE_IRRIGATION",
        "DEF_IRRIGATION_ALLOCATION",
    ]) && !c.crop_capable()
    {
        return hidden("当前内核未启用 CROP");
    }
    if name == "DEF_USE_CROP" {
        if !c.crop_capable() {
            return hidden("当前内核未启用 CROP");
        }
        if c.rust_engine {
            return (FieldMode::Editable, None, vec![".true.", ".false."]);
        }
    }
    if c.single
        && !c.biological_land()
        && one_of(&[
            "DEF_VEG_SNOW",
            "DEF_USE_OZONESTRESS",
            "DEF_USE_OZONEDATA",
            "DEF_file_Ozone",
            "DEF_USE_MEDLYNST",
            "DEF_USE_WUEST",
            "DEF_BALL_BERRY_GRADM",
            "DEF_BALL_BERRY_BINTER",
            "DEF_MEDLYN_G1",
            "DEF_MEDLYN_G0",
            "DEF_WUE_LAMBDA",
        ])
    {
        return hidden("当前站点不是植被地表，不会使用叶片或冠层过程");
    }
    if name == "DEF_USE_OZONEDATA" && !c.ozone_stress {
        return hidden("需要先启用臭氧胁迫");
    }
    if name == "DEF_file_Ozone" && (!c.ozone_stress || !c.ozone_data) {
        return hidden("仅从文件读取臭氧数据时使用");
    }
    if c.medlyn
        && c.wuest
        && one_of(&[
            "DEF_BALL_BERRY_GRADM",
            "DEF_BALL_BERRY_BINTER",
            "DEF_MEDLYN_G1",
            "DEF_MEDLYN_G0",
            "DEF_WUE_LAMBDA",
        ])
    {
        return hidden("请先解决 Medlyn 与 WUE 同时开启的方案冲突");
    }
    if one_of(&["DEF_BALL_BERRY_GRADM", "DEF_BALL_BERRY_BINTER"]) && (c.medlyn || c.wuest) {
        return hidden("仅 Ball–Berry 气孔导度方案使用");
    }
    if one_of(&["DEF_MEDLYN_G1", "DEF_MEDLYN_G0"]) && !c.medlyn {
        return hidden("仅 Medlyn 气孔导度方案使用");
    }
    if name == "DEF_WUE_LAMBDA" && !c.wuest {
        return hidden("仅水分利用效率（WUE）气孔导度方案使用");
    }
    if one_of(&["DEF_file_snowoptics", "DEF_file_snowaging"]) {
        return hidden("CoLM 会从运行时目录派生 SNICAR 数据文件");
    }
    if one_of(&["DEF_Aerosol_Readin", "DEF_Aerosol_Clim"]) && !c.snicar {
        return hidden("需要先启用 SNICAR");
    }
    if name == "DEF_Aerosol_Clim" && !c.aerosol_readin {
        return hidden("需要先读取气溶胶数据");
    }
    if name == "DEF_USE_MEDLYNST" && c.wuest {
        return (
            FieldMode::Editable,
            Some("WUEST 已开启；两种气孔方案不能同时开启"),
            vec![".false."],
        );
    }
    if name == "DEF_USE_WUEST" && c.medlyn {
        return (
            FieldMode::Editable,
            Some("Medlyn 已开启；两种气孔方案不能同时开启"),
            vec![".false."],
        );
    }

    if name != "DEF_URBAN_RUN" && field_section(name, field.group) == Some("城市") && !c.urban {
        return hidden("需要先启用城市模型");
    }
    if name == "DEF_URBAN_type_scheme" && !c.ncar_urban {
        return (
            FieldMode::Editable,
            Some("当前 rawdata 未提供 NCAR 城市属性，只能使用 LCZ"),
            vec!["2"],
        );
    }
    if c.urban
        && one_of(&[
            "DEF_USE_WUEST",
            "DEF_USE_SUPERCOOL_WATER",
            "DEF_USE_PLANTHYDRAULICS",
            "DEF_USE_OZONESTRESS",
            "DEF_USE_OZONEDATA",
            "DEF_SPLIT_SOILSNOW",
        ])
    {
        return hidden("城市模式会自动关闭这个过程");
    }
    if !is_material_switch(name) && field_section(name, field.group) == Some("材料") && !c.material
    {
        return hidden("需要先启用任一种示踪或输运物质");
    }
    if c.material
        && !c.isotope_material
        && one_of(&[
            "DEF_ISOTOPE_SPECIES",
            "DEF_ISOTOPE_PARAM_FILE",
            "DEF_ISO_USE_FRACTIONATION",
            "DEF_ISO_KINETIC_SCHEME",
            "DEF_ISO_ICE_SUPERSAT_SLOPE",
            "DEF_ISO_CG_RELHUM_MAX",
            "DEF_ISO_OPEN_WATER_KINETIC",
            "DEF_ISO_SUBL_SKIN_MM",
            "DEF_ISO_SOIL_KINETIC",
            "DEF_ISO_SOIL_DIFFUSION",
            "DEF_ISO_SOIL_VAPOR_DIFFUSION",
            "DEF_ISO_CANOPY_EQUILIBRATION",
            "DEF_ISO_SNOWMELT_EQUILIBRATION",
            "DEF_ISO_NSS_LEAF_WATER_PER_LAI",
            "DEF_ISO_NSS_LEAF_PATH_LENGTH",
            "DEF_ISO_NSS_LEAF_RB",
            "DEF_MT_USE_SOIL_INIT",
            "DEF_MT_SOIL_INIT_FILE",
            "DEF_MT_SOIL_INIT_VARS",
        ])
    {
        return hidden("当前没有启用同位素，不使用水同位素参数");
    }

    if field.group.is_none() {
        return (
            FieldMode::Disabled,
            Some("由内核或其他路径自动派生，只读显示"),
            Vec::new(),
        );
    }

    (FieldMode::Editable, None, Vec::new())
}

#[cfg(test)]
fn field_states_for_at(
    text: &str,
    have: &std::collections::BTreeSet<&str>,
    case_dir: Option<&std::path::Path>,
) -> Result<Vec<FieldState>, String> {
    field_states_for_engine_at(text, have, case_dir, None)
}

fn field_states_for_engine_at(
    text: &str,
    have: &std::collections::BTreeSet<&str>,
    case_dir: Option<&std::path::Path>,
    engine: Option<&str>,
) -> Result<Vec<FieldState>, String> {
    let mut doc = colm_namelist::parse(text).map_err(|e| format!("{e:#}"))?;
    if let Some(dir) = case_dir {
        load_isotope_fields(&mut doc, dir)?;
        load_forcing_fields(&mut doc, dir)?;
    }
    migrate_legacy_material(&mut doc);
    let mut context = VisibilityContext::new_at(&doc, have, case_dir);
    context.rust_engine = runtime_is_rust(engine)?;
    if let Some(dir) = case_dir {
        context.site_requires_crop = site_requires_crop(&doc, dir)?;
    }
    // `DEF_wetland_finundation_scheme` 在甲烷算例里按 CH4 参数文件的淹没方案派生，namelist 值不生效。
    let finundation = case_dir
        .and_then(|dir| methane_mode(&doc, dir))
        .and_then(|mode| methane_mode_facts(&mode).map(|(scheme, ..)| (mode, scheme)));
    colm_schema::all()
        .iter()
        .map(|field| {
            let (mode, reason, allowed_values) = field_runtime_state_with_datasets(field, &context);
            if let Some((methane, scheme)) = finundation
                .as_ref()
                .filter(|_| field.name == "DEF_wetland_finundation_scheme")
            {
                return Ok(FieldState {
                    name: field.name.to_string(),
                    mode: FieldMode::Disabled,
                    reason: Some("由 CH4 参数文件的淹没方案派生，case.nml 里的值不生效"),
                    allowed_values: Vec::new(),
                    mixed: false,
                    context_default: None,
                    default_mixed: false,
                    scope_label: Some(methane.clone()),
                    built_in_default: Some(default_literal(field.default)),
                    override_value: None,
                    effective_value: Some(scheme.to_string()),
                    provenance: "standard_methane_parameter.nml".into(),
                    override_mixed: false,
                    effective_mixed: false,
                });
            }
            let context_default = if mode != FieldMode::Hidden
                && context.single
                && context.lct
                && context.valid_landtype()
                && context.biological_land()
                && colm_case::land_cover::is_parameter(field.name)
            {
                colm_case::land_cover::default_literal(
                    field.name,
                    context.usgs,
                    context.site_landtype,
                )
                .map_err(|error| format!("{}: {error:#}", field.name))?
            } else {
                None
            };
            // 逐地类的数组：算例级字段看本站地类那一格（见 `site_class_fields`）。
            let override_value = if colm_case::land_cover::is_class_array(field.name) {
                u8::try_from(context.site_landtype)
                    .ok()
                    .and_then(|class| {
                        doc.get(&colm_case::land_cover::override_path(field.name, class))
                    })
                    .map(ToString::to_string)
            } else {
                doc.get(field.name).map(ToString::to_string)
            };
            let built_in_default = context_default
                .clone()
                .or_else(|| Some(default_literal(field.default)));
            let forced_crop = field.name == "DEF_USE_CROP" && context.site_requires_crop;
            let effective_value = if forced_crop {
                Some(".true.".into())
            } else {
                override_value.clone().or_else(|| built_in_default.clone())
            };
            let is_land_cover = context.single
                && context.lct
                && context.valid_landtype()
                && colm_case::land_cover::is_parameter(field.name);
            let scope_label = is_land_cover.then(|| {
                format!(
                    "{}-{}",
                    if context.usgs { "USGS" } else { "IGBP" },
                    context.site_landtype
                )
            });
            let provenance = if forced_crop {
                "SITE_fsitedata"
            } else if override_value.is_some() {
                "case.nml"
            } else if is_land_cover {
                "MOD_Const_LC.F90"
            } else {
                "MOD_Namelist.F90"
            };
            Ok(FieldState {
                name: field.name.to_string(),
                mode,
                reason,
                allowed_values,
                mixed: false,
                context_default,
                default_mixed: false,
                scope_label,
                built_in_default,
                override_value,
                effective_value,
                provenance: provenance.into(),
                override_mixed: false,
                effective_mixed: false,
            })
        })
        .collect()
}

fn merge_field_states(groups: &[Vec<FieldState>]) -> Vec<FieldState> {
    let Some(first) = groups.first() else {
        return Vec::new();
    };
    first
        .iter()
        .enumerate()
        .map(|(index, template)| {
            let each: Vec<&FieldState> = groups.iter().map(|group| &group[index]).collect();
            debug_assert!(each.iter().all(|state| state.name == template.name));
            let visible: Vec<&FieldState> = each
                .iter()
                .copied()
                .filter(|state| state.mode != FieldMode::Hidden)
                .collect();
            let mut mode = if visible.is_empty() {
                FieldMode::Hidden
            } else if visible
                .iter()
                .any(|state| state.mode == FieldMode::Editable)
            {
                FieldMode::Editable
            } else {
                FieldMode::Disabled
            };

            // 空 allowed_values 表示“使用 schema 的完整集合”，因此它是交集运算
            // 的全集，不参与收窄；有多个非空约束时取交集。
            let mut constraints = visible
                .iter()
                .filter(|state| !state.allowed_values.is_empty())
                .map(|state| state.allowed_values.as_slice());
            let (allowed_values, had_constraints) = constraints.next().map_or_else(
                || (Vec::new(), false),
                |head| {
                    let rest: Vec<_> = constraints.collect();
                    (
                        head.iter()
                            .copied()
                            .filter(|value| rest.iter().all(|values| values.contains(value)))
                            .collect(),
                        true,
                    )
                },
            );
            let no_common_value = had_constraints && allowed_values.is_empty();
            if no_common_value && mode != FieldMode::Hidden {
                // 空 allowed_values 平时表示“schema 全部取值均可”。这里却是多个
                // 非空约束的交集为空，不能把它误解释为无限制；批量编辑必须锁住。
                mode = FieldMode::Disabled;
            }
            let mixed = no_common_value
                || each.iter().any(|state| {
                    state.mode != template.mode || state.allowed_values != template.allowed_values
                });
            let context_default = visible
                .first()
                .and_then(|state| state.context_default.clone());
            let default_mixed = visible
                .iter()
                .any(|state| state.context_default != context_default);
            let scope_label = visible.first().and_then(|state| state.scope_label.clone());
            let scope_mixed = visible.iter().any(|state| state.scope_label != scope_label);
            let override_value = visible
                .first()
                .and_then(|state| state.override_value.clone());
            let override_mixed = visible
                .iter()
                .any(|state| state.override_value != override_value);
            let effective_value = visible
                .first()
                .and_then(|state| state.effective_value.clone());
            let effective_mixed = visible
                .iter()
                .any(|state| state.effective_value != effective_value);
            let provenance = visible
                .first()
                .map(|state| state.provenance.clone())
                .unwrap_or_else(|| template.provenance.clone());
            let provenance_mixed = visible.iter().any(|state| state.provenance != provenance);
            if mixed
                && matches!(
                    template.name.as_str(),
                    "DEF_BALL_BERRY_GRADM"
                        | "DEF_BALL_BERRY_BINTER"
                        | "DEF_MEDLYN_G1"
                        | "DEF_MEDLYN_G0"
                        | "DEF_WUE_LAMBDA"
                )
            {
                mode = FieldMode::Hidden;
            }
            let reason = if no_common_value {
                Some("所选算例对这个字段没有共同合法值；请缩小批量范围后分别配置")
            } else if mixed {
                Some("所选算例的父开关或站点类型不同；此字段仅对其中一部分算例有效")
            } else {
                template.reason
            };
            FieldState {
                name: template.name.clone(),
                mode,
                reason,
                allowed_values,
                mixed,
                context_default: (!default_mixed).then_some(context_default).flatten(),
                default_mixed,
                scope_label: if scope_mixed {
                    Some("mixed".into())
                } else {
                    scope_label
                },
                built_in_default: (!default_mixed)
                    .then(|| {
                        visible
                            .first()
                            .and_then(|state| state.built_in_default.clone())
                    })
                    .flatten(),
                override_value: (!override_mixed).then_some(override_value).flatten(),
                effective_value: (!effective_mixed).then_some(effective_value).flatten(),
                provenance: if provenance_mixed {
                    "mixed".into()
                } else {
                    provenance
                },
                override_mixed,
                effective_mixed,
            }
        })
        .collect()
}

/// 批量编辑时按全部算例合并状态：只有全部无效才隐藏；任一算例有效就显示，
/// 同时用 `mixed` 标出条件差异。这样不会因代表算例 BGC=false 而把另一个
/// BGC=true 算例的子字段整个藏掉。
// 批量页加选格点算例时要读它的全部设置，十几秒；放到后台线程，窗口不再卡住。
#[tauri::command]
pub async fn field_states_batch(
    dirs: Vec<String>,
    kernel_dir: String,
    engine: Option<String>,
) -> Result<Vec<FieldState>, String> {
    tauri::async_runtime::spawn_blocking(move || field_states(dirs, kernel_dir, engine.as_deref()))
        .await
        .map_err(|e| e.to_string())?
}

pub(crate) fn field_states(
    dirs: Vec<String>,
    kernel_dir: String,
    engine: Option<&str>,
) -> Result<Vec<FieldState>, String> {
    if dirs.is_empty() {
        return Err("没有可配置的算例".into());
    }
    let kernel = colm_kernel::Kernel::open_manifest(std::path::Path::new(&kernel_dir))
        .map_err(|e| format!("{e:#}"))?;
    let have: std::collections::BTreeSet<&str> =
        kernel.manifest.macros.iter().map(String::as_str).collect();
    let all = read_all(&dirs)?;
    let groups: Vec<Vec<FieldState>> = all
        .iter()
        .map(|(dir, text)| {
            field_states_for_engine_at(text, &have, Some(std::path::Path::new(dir)), engine)
                .map_err(|e| format!("{dir}: {e}"))
        })
        .collect::<Result<_, _>>()?;
    Ok(merge_field_states(&groups))
}

/// 单个单点算例实际写进 `case.nml` 的地类身份。给结果只读展示用：自然站由建例时从
/// 站点文件的 IGBP_classification/USGS_classification 写入，城市站是固定类号；界面需要
/// 告诉用户用的是哪一类，而不是把隐藏字段的 schema 默认值（-1）当答案。
#[derive(Debug, Serialize, PartialEq)]
pub struct CaseLandCover {
    pub landtype: Option<i64>,
    pub use_site_landtype: bool,
}

#[tauri::command]
pub fn case_land_cover(dir: String) -> Result<CaseLandCover, String> {
    let path = std::path::Path::new(&dir).join("case.nml");
    let text =
        std::fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    let doc =
        colm_namelist::parse(&text).map_err(|error| format!("{}: {error:#}", path.display()))?;
    Ok(CaseLandCover {
        landtype: match doc.get("SITE_landtype") {
            Some(colm_namelist::Value::Int(value)) if *value >= 0 => Some(*value),
            _ => None,
        },
        use_site_landtype: matches!(
            doc.get("USE_SITE_landtype"),
            Some(colm_namelist::Value::Bool(true))
        ),
    })
}

#[derive(Debug, Serialize)]
pub struct LandCoverContext {
    pub dir: String,
    pub scheme: &'static str,
    pub class_index: u8,
}

/// Return each case's actual LCT identity; PFT/PC cases are omitted rather than
/// being assigned a fabricated global land-cover class.
#[tauri::command]
pub fn land_cover_contexts(
    dirs: Vec<String>,
    kernel_dir: String,
) -> Result<Vec<LandCoverContext>, String> {
    let kernel = colm_kernel::Kernel::open_manifest(std::path::Path::new(&kernel_dir))
        .map_err(|error| format!("{error:#}"))?;
    let have = kernel
        .manifest
        .macros
        .iter()
        .map(String::as_str)
        .collect::<std::collections::BTreeSet<_>>();
    read_all(&dirs)?
        .into_iter()
        .filter_map(|(dir, text)| {
            let doc = match colm_namelist::parse(&text) {
                Ok(doc) => doc,
                Err(error) => return Some(Err(format!("{dir}: {error:#}"))),
            };
            let context = VisibilityContext::new_at(&doc, &have, Some(std::path::Path::new(&dir)));
            (context.lct && context.valid_landtype()).then_some(Ok(LandCoverContext {
                dir,
                scheme: if context.usgs { "USGS" } else { "IGBP" },
                class_index: context.site_landtype as u8,
            }))
        })
        .collect()
}

/// 一份 namelist 文本里 `colm-schema` 不认识的字段。
///
/// 不是装饰：上游**自己发布的**单点示例 `run/examples/SiteSYSUAtmos_IGBP_VG.nml`
/// 就设了 `USE_SITE_topostd` 与 `USE_SITE_BVIC` 两个已从 `MOD_Namelist.F90`
/// 删掉的字段，CoLM 读到会 `Cannot match namelist object name` 然后中止。
/// 界面该在开跑前点名它们，而不是让用户对着那句报错发呆。
#[tauri::command]
pub fn unknown_fields(text: String) -> Result<Vec<String>, String> {
    let doc = colm_namelist::parse(&text).map_err(|e| format!("{e:#}"))?;
    Ok(doc
        .paths()
        .into_iter()
        .filter(|p| {
            // 数组元素 `DEF_LC_BETA(10)`：schema 只登记基名，不能把它当成"CoLM 不认识"。
            let base = p.split('(').next().unwrap_or(p);
            colm_schema::find(p).is_none()
                && colm_schema::find(base).is_none()
                && !colm_case::pft::is_override_path(p)
                && !colm_case::pft::is_override_path(base)
        })
        .collect())
}

#[derive(Debug, Serialize)]
pub struct PftParameterState {
    pub name: &'static str,
    pub label_zh: &'static str,
    pub label_en: &'static str,
    pub group_zh: &'static str,
    pub group_en: &'static str,
    pub unit: Option<&'static str>,
    pub kind: &'static str,
    pub default: String,
    pub default_mixed: bool,
    pub value: Option<String>,
    pub mixed: bool,
    pub allowed_values: Vec<&'static str>,
    pub scope_kind: &'static str,
    pub scope_label: String,
    pub normal_pft_default: Option<String>,
    pub effective_value: String,
    pub provenance: &'static str,
}

fn pft_parameter_applies(
    meta: &colm_case::pft::ParameterMeta,
    context: &VisibilityContext<'_>,
    pft_type: u8,
) -> bool {
    use colm_case::pft::Condition;
    if pft_type == 0 {
        return false;
    }
    let process_applies = match meta.condition {
        Condition::Always => true,
        Condition::BallBerry => !context.medlyn && !context.wuest,
        Condition::Medlyn => context.medlyn && !context.wuest,
        Condition::Wue => context.wuest && !context.medlyn,
        Condition::PlantHydraulics => context.plant_hydraulics,
        Condition::Bgc => context.bgc,
        Condition::Fire => context.bgc && logical(context.doc, "DEF_USE_FIRE"),
        Condition::Crop => context.crop && context.bgc && pft_type >= 15,
    };
    process_applies
        && match meta.name {
            // A case-wide override wins inside MOD_AssimStomataConductance.
            // Do not offer a per-PFT value that the running model will ignore.
            "DEF_PFT_GRADM" => real(context.doc, "DEF_BALL_BERRY_GRADM") <= 1.6,
            "DEF_PFT_BINTER" => real(context.doc, "DEF_BALL_BERRY_BINTER") < 0.0,
            "DEF_PFT_G1" => real(context.doc, "DEF_MEDLYN_G1") < 0.0,
            "DEF_PFT_G0" => real(context.doc, "DEF_MEDLYN_G0") < 0.0,
            "DEF_PFT_LAMBDA" => real(context.doc, "DEF_WUE_LAMBDA") <= 0.0,
            "DEF_PFT_LIVEWDCN" | "DEF_PFT_DEADWDCN" | "DEF_PFT_CROOT_STEM" | "DEF_PFT_FLIVEWD" => {
                (1..=11).contains(&pft_type) || pft_type >= 15
            }
            "DEF_PFT_STEM_LEAF" => (1..=11).contains(&pft_type),
            "DEF_PFT_MANURE" => {
                logical(context.doc, "DEF_USE_FERT") && integer(context.doc, "DEF_FERT_SOURCE") == 1
            }
            _ => true,
        }
}

fn pft_parameter_has_default(
    meta: &colm_case::pft::ParameterMeta,
    context: &VisibilityContext<'_>,
    pft_type: u8,
) -> Result<bool, String> {
    let value = colm_case::pft::default_value(
        meta.name,
        pft_type,
        logical(context.doc, "DEF_USE_Campbell_SOIL_MODEL"),
        context.pc,
    )
    .map_err(|error| format!("{}: {error:#}", meta.name))?;
    Ok(value.is_some_and(|value| {
        // CoLM's crop tables use exactly -999/-999.9 for unavailable CFT entries;
        // large negative hydraulic potentials are real defaults and must remain visible.
        let unavailable = value == -999.0 || (value + 999.9).abs() < 1e-9;
        !unavailable && colm_case::pft::validate_override(meta.name, value).is_ok()
    }))
}

fn pft_override_path(name: &str, pft_type: u8) -> String {
    format!("{name}({})", usize::from(pft_type) + 1)
}

/// Return the authoritative MOD_Const_PFT defaults plus sparse overrides for
/// one PFT type.  Only parameters active under every selected case are shown;
/// this keeps an All-sites edit from silently writing a coefficient some cases
/// cannot use.
#[tauri::command]
pub fn pft_parameter_states(
    dirs: Vec<String>,
    pft_type: u8,
    kernel_dir: String,
) -> Result<Vec<PftParameterState>, String> {
    if dirs.is_empty() {
        return Err("没有可配置的算例".into());
    }
    let kernel = colm_kernel::Kernel::open_manifest(std::path::Path::new(&kernel_dir))
        .map_err(|error| format!("{error:#}"))?;
    let have: std::collections::BTreeSet<&str> =
        kernel.manifest.macros.iter().map(String::as_str).collect();
    let crop = have.contains("CROP");
    let max = if crop { 78 } else { 15 };
    if pft_type > max {
        return Err(format!("当前内核只支持 PFT 0..={max}，收到 {pft_type}"));
    }
    let all = read_all(&dirs)?;
    let docs = all
        .iter()
        .map(|(dir, text)| {
            let doc = colm_namelist::parse(text).map_err(|e| format!("{dir}: {e:#}"))?;
            let context = VisibilityContext::new(&doc, &have);
            if !(context.single && (context.pft || context.pc) && context.biological_land()) {
                return Err(format!("{dir}: 当前算例不是可编辑的单点 PFT/PC 植被算例"));
            }
            Ok(doc)
        })
        .collect::<Result<Vec<_>, String>>()?;

    let modes = docs
        .iter()
        .map(|doc| VisibilityContext::new(doc, &have).pc)
        .collect::<Vec<_>>();
    if modes.iter().any(|pc| pc != &modes[0]) {
        return Err("不能在同一次批量编辑中混合普通 PFT 与 PC 组分；请缩小范围".into());
    }
    let pc_mode = modes[0];

    let mut out = Vec::new();
    for meta in colm_case::pft::all_parameters() {
        let contexts = docs
            .iter()
            .map(|doc| VisibilityContext::new(doc, &have))
            .collect::<Vec<_>>();
        let mut available = true;
        for context in &contexts {
            available &= pft_parameter_applies(meta, context, pft_type)
                && pft_parameter_has_default(meta, context, pft_type)?;
        }
        if !available {
            continue;
        }
        let defaults = contexts
            .iter()
            .map(|context| {
                colm_case::pft::default_literal(
                    meta.name,
                    pft_type,
                    logical(context.doc, "DEF_USE_Campbell_SOIL_MODEL"),
                    context.pc,
                )
                .map_err(|error| format!("{}: {error:#}", meta.name))?
                .ok_or_else(|| format!("{} 没有 PFT 默认值", meta.name))
            })
            .collect::<Result<Vec<_>, String>>()?;
        let path = pft_override_path(meta.name, pft_type);
        let values = docs
            .iter()
            .map(|doc| doc.get(&path).map(ToString::to_string))
            .collect::<Vec<_>>();
        let normal_pft_default = if pc_mode {
            colm_case::pft::default_literal(
                meta.name,
                pft_type,
                logical(contexts[0].doc, "DEF_USE_Campbell_SOIL_MODEL"),
                false,
            )
            .map_err(|error| format!("{}: {error:#}", meta.name))?
        } else {
            None
        };
        let effective_value = values[0].clone().unwrap_or_else(|| defaults[0].clone());
        out.push(PftParameterState {
            name: meta.name,
            label_zh: meta.label_zh,
            label_en: meta.label_en,
            group_zh: meta.group_zh,
            group_en: meta.group_en,
            unit: meta.unit,
            kind: match meta.kind {
                colm_case::pft::Kind::Real => "real",
                colm_case::pft::Kind::Integer => "integer",
            },
            default: defaults[0].clone(),
            default_mixed: defaults.iter().any(|value| value != &defaults[0]),
            value: values[0].clone(),
            mixed: values.iter().any(|value| value != &values[0]),
            allowed_values: if meta.name == "DEF_PFT_C3C4" {
                vec!["0", "1"]
            } else {
                Vec::new()
            },
            scope_kind: if pc_mode { "pc-pft" } else { "pft" },
            scope_label: format!("{}-{}", if pc_mode { "PC/PFT" } else { "PFT" }, pft_type),
            normal_pft_default,
            effective_value,
            provenance: if values[0].is_some() {
                "case.nml"
            } else {
                "MOD_Const_PFT.F90"
            },
        });
    }
    Ok(out)
}

#[tauri::command]
pub async fn set_pft_parameter_batch(
    dirs: Vec<String>,
    pft_type: u8,
    name: String,
    value: Option<String>,
    kernel_dir: String,
) -> Result<BatchWrite, String> {
    set_pft_parameters_batch(
        vec![PftBatchChange {
            dirs,
            pft_type,
            name,
            value,
        }],
        kernel_dir,
    )
    .await
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PftBatchChange {
    pub dirs: Vec<String>,
    pub pft_type: u8,
    pub name: String,
    pub value: Option<String>,
}

/// Validate every PFT/PC cell first, then commit every affected case.nml atomically.
#[tauri::command]
pub async fn set_pft_parameters_batch(
    changes: Vec<PftBatchChange>,
    kernel_dir: String,
) -> Result<BatchWrite, String> {
    tauri::async_runtime::spawn_blocking(move || set_pft_parameters(changes, kernel_dir))
        .await
        .map_err(|error| error.to_string())?
}

fn set_pft_parameters(
    changes: Vec<PftBatchChange>,
    kernel_dir: String,
) -> Result<BatchWrite, String> {
    if changes.is_empty() || changes.iter().any(|change| change.dirs.is_empty()) {
        return Err("没有可配置的 PFT/PC 单元格".into());
    }
    let kernel = colm_kernel::Kernel::open_manifest(std::path::Path::new(&kernel_dir))
        .map_err(|error| format!("{error:#}"))?;
    let have: std::collections::BTreeSet<&str> =
        kernel.manifest.macros.iter().map(String::as_str).collect();
    let max = if have.contains("CROP") { 78 } else { 15 };
    let mut by_dir = std::collections::BTreeMap::<String, Vec<&PftBatchChange>>::new();
    for change in &changes {
        if change.pft_type > max {
            return Err(format!(
                "当前内核只支持 PFT 0..={max}，收到 {}",
                change.pft_type
            ));
        }
        let meta = colm_case::pft::parameter(&change.name)
            .ok_or_else(|| format!("未知 PFT 参数：{}", change.name))?;
        if let Some(value) = change.value.as_deref() {
            typed_pft_value(meta, value)?;
        }
        for dir in &change.dirs {
            by_dir.entry(dir.clone()).or_default().push(change);
        }
    }
    let kernel_facts = KernelFacts {
        single: have.contains("SinglePoint"),
        usgs: have.contains("LULC_USGS"),
        crop: have.contains("CROP"),
        catchment: have.contains("CATCHMENT"),
        grid_river: have.contains("GridRiverLakeFlow"),
    };
    let dirs = by_dir.keys().cloned().collect::<Vec<_>>();
    let texts = read_all(&dirs)?
        .into_iter()
        .collect::<std::collections::BTreeMap<_, _>>();
    let mut done = Vec::with_capacity(by_dir.len());
    let mut pc_mode = None;
    for (dir, scoped_changes) in by_dir {
        let text = texts
            .get(&dir)
            .expect("read_all returned every requested case");
        let mut doc = colm_namelist::parse(text).map_err(|e| format!("{dir}: {e:#}"))?;
        for change in scoped_changes {
            let meta = colm_case::pft::parameter(&change.name).expect("validated above");
            let (valid_case, mode) = {
                let context = VisibilityContext::new(&doc, &have);
                (
                    context.single
                        && (context.pft || context.pc)
                        && context.biological_land()
                        && pft_parameter_applies(meta, &context, change.pft_type)
                        && pft_parameter_has_default(meta, &context, change.pft_type)?,
                    context.pc,
                )
            };
            if !valid_case {
                return Err(format!(
                    "{dir}: {} 在当前 PFT/PC 或过程配置下不生效",
                    meta.name
                ));
            }
            if pc_mode.is_some_and(|current| current != mode) {
                return Err("不能在同一次批量编辑中混合普通 PFT 与 PC 组分；请缩小范围".into());
            }
            pc_mode = Some(mode);
            let path = pft_override_path(meta.name, change.pft_type);
            match change.value.as_deref() {
                Some(raw) => doc
                    .insert(&path, typed_pft_value(meta, raw)?, "nl_colm")
                    .map_err(|e| format!("{dir}: {e:#}"))?,
                None => {
                    doc.remove(&path).map_err(|e| format!("{dir}: {e:#}"))?;
                }
            }
        }
        validate_runtime_contract(&doc, std::path::Path::new(&dir), Some(kernel_facts))
            .map_err(|e| format!("{dir}: {e}"))?;
        done.push((dir, doc.to_string()));
    }
    write_all(&done)
}

fn typed_pft_value(
    meta: &colm_case::pft::ParameterMeta,
    raw: &str,
) -> Result<colm_namelist::Value, String> {
    let number = parse_real(raw).ok_or_else(|| format!("{} 需要数值，收到 {raw:?}", meta.name))?;
    colm_case::pft::validate_override(meta.name, number).map_err(|error| format!("{error:#}"))?;
    Ok(match meta.kind {
        colm_case::pft::Kind::Real => colm_namelist::Value::Real {
            text: colm_namelist::real_literal(raw)
                .ok_or("无效实数")?
                .to_string(),
        },
        colm_case::pft::Kind::Integer => {
            if number.fract() != 0.0 {
                return Err(format!("{} 必须是整数", meta.name));
            }
            if !(i32::MIN as f64..=i32::MAX as f64).contains(&number) {
                return Err(format!("{} 超出 Fortran 默认整数/i32 范围", meta.name));
            }
            colm_namelist::Value::Int(number as i64)
        }
    })
}

#[derive(Debug, Serialize)]
pub struct ProcessParamFile {
    pub file: String,
    pub title: String,
    pub section: &'static str,
    pub entries: Vec<ProcessParamEntry>,
}

#[derive(Debug, Serialize)]
pub struct ProcessParamEntry {
    pub path: String,
    pub value: String,
    pub default: Option<String>,
    pub kind: &'static str,
    pub group: String,
    pub unset: bool,
    pub doc: Option<String>,
    /// 当前算例与内核下可选的取值；空表示由前端按字段的固定取值集合决定。
    pub options: Vec<&'static str>,
}

type ProcessCodeDefault = colm_case::parameters::process::ProcessDefault;

fn process_section(name: &str, groups: &std::collections::BTreeSet<String>) -> &'static str {
    let n = name.to_ascii_lowercase();
    if groups.iter().any(|group| {
        group.starts_with("nl_colm_material")
            || group.starts_with("nl_colm_isotope")
            || group.starts_with("nl_colm_solute")
            || group.starts_with("nl_colm_mt_")
            || group.contains("methane")
            || group.contains("sediment")
    }) || n.contains("methane")
        || n.contains("ch4")
        || n.contains("material")
        || n.contains("isotope")
        || n.contains("solute")
        || n.contains("sediment")
        || n.contains("chloride")
        || n.contains("hdo")
        || n.contains("o18")
    {
        "材料"
    } else if n.contains("cama") || n.contains("flood") || n.contains("dam") {
        "河道与水库"
    } else if n.contains("urban") {
        "城市"
    } else if n.contains("bgc") || n.contains("carbon") || n.contains("nitrogen") {
        "生态与生地化"
    } else {
        "水热过程"
    }
}

fn value_kind(value: &colm_namelist::Value) -> &'static str {
    match value {
        colm_namelist::Value::Bool(_) => "logical",
        colm_namelist::Value::Int(_) => "integer",
        colm_namelist::Value::Real { .. } => "real",
        colm_namelist::Value::Str(_) => "character",
        colm_namelist::Value::List(_) => "list",
    }
}

fn typed_like(reference: &colm_namelist::Value, raw: &str) -> Result<colm_namelist::Value, String> {
    use colm_namelist::Value;
    let s = raw.trim();
    match reference {
        Value::Bool(_) => match s.to_ascii_lowercase().trim_matches('.') {
            "true" | "t" => Ok(Value::Bool(true)),
            "false" | "f" => Ok(Value::Bool(false)),
            _ => Err(format!("{raw:?} 不是逻辑值")),
        },
        Value::Int(_) => s
            .parse()
            .map(Value::Int)
            .map_err(|_| format!("{raw:?} 不是整数")),
        Value::Real { .. } => parse_real(s)
            .filter(|v| v.is_finite())
            .map(|_| Value::Real {
                text: colm_namelist::real_literal(s).unwrap().to_string(),
            })
            .ok_or_else(|| format!("{raw:?} 不是实数")),
        Value::Str(_) => Ok(Value::Str(s.trim_matches(['\'', '"']).to_string())),
        Value::List(items) => {
            let parts: Vec<&str> = s
                .split(',')
                .map(str::trim)
                .filter(|x| !x.is_empty())
                .collect();
            if parts.is_empty() {
                return Err("列表不能为空".into());
            }
            let fallback_string;
            let fallback = match items.first() {
                Some(value) => value,
                None => {
                    fallback_string = Value::Str(String::new());
                    &fallback_string
                }
            };
            Ok(Value::List(
                parts
                    .iter()
                    .enumerate()
                    .map(|(i, part)| typed_like(items.get(i).unwrap_or(fallback), part))
                    .collect::<Result<_, _>>()?,
            ))
        }
    }
}

fn typed_process(kind: &str, raw: &str) -> Result<colm_namelist::Value, String> {
    use colm_namelist::Value;
    let reference = match kind {
        "logical" => Value::Bool(false),
        "integer" => Value::Int(0),
        "real" => Value::Real { text: "0".into() },
        "character" => Value::Str(String::new()),
        _ => return Err(format!("不支持新增 {kind} 类型的过程参数")),
    };
    typed_like(&reference, raw)
}

fn typed_process_known(
    kind: &str,
    current: &colm_namelist::Value,
    raw: &str,
) -> Result<colm_namelist::Value, String> {
    if matches!(current, colm_namelist::Value::List(_)) {
        let values: Vec<_> = raw
            .split(',')
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|value| typed_process(kind, value))
            .collect::<Result<_, _>>()?;
        if values.is_empty() {
            return Err("列表不能为空".into());
        }
        Ok(colm_namelist::Value::List(values))
    } else {
        typed_process(kind, raw)
    }
}

/// 材质输运引用的参数文件。上游把旧的单张 `@@DEF_MATERIAL_@@PARAM_FILES` 拆成按 family 的
/// 单文件（同位素、甲烷、泥沙）加溶质名单；`null`/`none` 占位和空路径不收。
fn material_param_files(doc: &colm_namelist::Document) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(colm_namelist::Value::Str(raw)) = doc.get("DEF_SOLUTE_PARAM_FILES") {
        // 与 Fortran 同一套拆法（`,`/`;`、盘符、`null` 占位）；写错时不列文件，引擎启动会报出原因。
        out.extend(
            colm_namelist::material_files::param_file_paths(raw)
                .unwrap_or_default()
                .into_iter()
                .map(|file| file.trim_matches(['\'', '"']).to_string())
                .filter(|file| !is_null_file(file)),
        );
    }
    for key in [
        "DEF_ISOTOPE_PARAM_FILE",
        "DEF_METHANE_PARAM_FILE",
        "DEF_SEDIMENT_PARAM_FILE",
    ] {
        let file = character(doc, key).trim_matches(['\'', '"']).to_string();
        if !is_null_file(&file) {
            out.push(file);
        }
    }
    out
}

fn is_null_file(file: &str) -> bool {
    matches!(
        file.trim().to_ascii_lowercase().as_str(),
        "" | "null" | "none"
    )
}

/// 删字段时保留占位、写空串的材质参数文件字段。
fn is_removable_placeholder(name: &str) -> bool {
    matches!(
        name.to_ascii_uppercase().as_str(),
        "DEF_SOLUTE_PARAM_FILES"
            | "DEF_ISOTOPE_PARAM_FILE"
            | "DEF_METHANE_PARAM_FILE"
            | "DEF_SEDIMENT_PARAM_FILE"
    )
}

/// 旧算例迁移：上游把 materials 子系统改成 MaterialTransport，`@@DEF_USE_MATERIAL@@` 拆成
/// isotope / methane / sediment 三个 family 开关，`@@DEF_MATERIAL_@@*` 改名或拆成按 family 的字段。
/// 这里把读取到的旧 namelist 就地改写；已有的新字段优先，不覆盖。
/// 返回是否有改动。只在读取后、校验或保存前调用，避免每次解析都改文件。
pub(crate) fn migrate_legacy_material(doc: &mut colm_namelist::Document) -> bool {
    use colm_namelist::Value;
    let text = |doc: &colm_namelist::Document, name: &str| match doc.get(name) {
        Some(Value::Str(value)) => value.clone(),
        _ => String::new(),
    };
    let flag = |doc: &colm_namelist::Document, name: &str| match doc.get(name) {
        Some(Value::Bool(value)) => Some(*value),
        _ => None,
    };
    let mut changed = false;
    // Isotope fields are migrated in memory, then stage_isotope_fields moves them to their file on save.
    for (old, new) in [
        (
            "@@DEF_MATERIAL_@@USE_FRACTIONATION",
            "DEF_ISO_USE_FRACTIONATION",
        ),
        ("@@DEF_MATERIAL_@@KINETIC_SCHEME", "DEF_ISO_KINETIC_SCHEME"),
        (
            "@@DEF_MATERIAL_@@ICE_SUPERSAT_SLOPE",
            "DEF_ISO_ICE_SUPERSAT_SLOPE",
        ),
        ("@@DEF_MATERIAL_@@CG_RELHUM_MAX", "DEF_ISO_CG_RELHUM_MAX"),
        (
            "@@DEF_MATERIAL_@@OPEN_WATER_KINETIC",
            "DEF_ISO_OPEN_WATER_KINETIC",
        ),
        ("@@DEF_MATERIAL_@@SUBL_SKIN_MM", "DEF_ISO_SUBL_SKIN_MM"),
        ("@@DEF_MATERIAL_@@SOIL_KINETIC", "DEF_ISO_SOIL_KINETIC"),
        ("@@DEF_MATERIAL_@@SOIL_DIFFUSION", "DEF_ISO_SOIL_DIFFUSION"),
        (
            "@@DEF_MATERIAL_@@SOIL_VAPOR_DIFFUSION",
            "DEF_ISO_SOIL_VAPOR_DIFFUSION",
        ),
        (
            "@@DEF_MATERIAL_@@CANOPY_EQUILIBRATION",
            "DEF_ISO_CANOPY_EQUILIBRATION",
        ),
        (
            "@@DEF_MATERIAL_@@SNOWMELT_EQUILIBRATION",
            "DEF_ISO_SNOWMELT_EQUILIBRATION",
        ),
        (
            "@@DEF_MATERIAL_@@NSS_LEAF_WATER_PER_LAI",
            "DEF_ISO_NSS_LEAF_WATER_PER_LAI",
        ),
        (
            "@@DEF_MATERIAL_@@NSS_LEAF_PATH_LENGTH",
            "DEF_ISO_NSS_LEAF_PATH_LENGTH",
        ),
        ("@@DEF_MATERIAL_@@NSS_LEAF_RB", "DEF_ISO_NSS_LEAF_RB"),
        (
            "@@DEF_MATERIAL_@@BALANCE_ABORT_NBAD",
            "DEF_MT_BALANCE_ABORT_NBAD",
        ),
        (
            "@@DEF_MATERIAL_@@RESID_ABORT_NBAD",
            "DEF_MT_RESID_ABORT_NBAD",
        ),
        (
            "@@DEF_MATERIAL_@@LULCC_ABORT_NBAD",
            "DEF_MT_LULCC_ABORT_NBAD",
        ),
        (
            "@@DEF_MATERIAL_@@AQUIFER_MIXING_WATER_MM",
            "DEF_MT_AQUIFER_MIXING_WATER_MM",
        ),
        ("@@DEF_MATERIAL_@@USE_SOIL_INIT", "DEF_MT_USE_SOIL_INIT"),
        ("@@DEF_MATERIAL_@@SOIL_INIT_FILE", "DEF_MT_SOIL_INIT_FILE"),
        ("@@DEF_MATERIAL_@@SOIL_INIT_VARS", "DEF_MT_SOIL_INIT_VARS"),
    ] {
        let Some(value) = doc.get(old).cloned() else {
            continue;
        };
        let movable = colm_schema::find(new)
            .and_then(|field| field.group)
            .is_some_and(|group| {
                matches!(
                    group,
                    "nl_colm_material" | "nl_colm" | "nl_colm_isotope_parameter"
                )
            });
        if movable && doc.get(new).is_none() {
            let group = colm_schema::find(new).and_then(|field| field.group);
            if let Some(group) = group {
                let _ = doc.ensure_group(group);
                let _ = doc.insert(new, value, group);
            }
        }
        if movable {
            changed |= doc.remove(old).unwrap_or(false);
        }
    }
    let old_names = text(doc, "@@DEF_MATERIAL_@@NAMES");
    let old_files = text(doc, "@@DEF_MATERIAL_@@PARAM_FILES");
    let legacy_use = flag(doc, "@@DEF_USE_MATERIAL@@");
    // 旧表格的派生列先读出来再删，否则拆 family 时拿不到类型。
    let types = text(doc, "@@DEF_MATERIAL_@@TYPES");
    for old in [
        "@@DEF_MATERIAL_@@NUM",
        "@@DEF_MATERIAL_@@TYPES",
        "@@DEF_MATERIAL_@@MRAT",
        "@@DEF_MATERIAL_@@REF_RATIO",
        "@@DEF_MATERIAL_@@INIT_DELTA",
        "@@DEF_MATERIAL_@@REACTIVE_DECAY_RATE",
    ] {
        changed |= doc.remove(old).unwrap_or(false);
    }
    if old_names.is_empty() && old_files.is_empty() && legacy_use.is_none() {
        return changed;
    }
    let mut isotope = Vec::new();
    let mut isotope_file = String::new();
    let mut methane_file = None;
    let mut sediment_file = String::new();
    let mut solutes = Vec::new();
    let mut solute_files = Vec::new();
    let names: Vec<&str> = old_names.split(',').map(str::trim).collect();
    let kinds: Vec<&str> = types.split(',').map(str::trim).collect();
    for (index, name) in names.iter().enumerate() {
        if name.is_empty() {
            continue;
        }
        let kind = kinds.get(index).copied().unwrap_or("").to_ascii_lowercase();
        let file = colm_namelist::material_files::param_file_for(&old_files, index, |key| {
            key.eq_ignore_ascii_case(name)
        })
        .ok()
        .flatten()
        .unwrap_or_default()
        .trim_matches(['\'', '"'])
        .to_string();
        match kind.as_str() {
            "isotope" => {
                isotope.push((*name).to_string());
                if isotope_file.is_empty() && !is_null_file(&file) {
                    isotope_file = file.clone();
                }
            }
            "gas" if matches!(name.to_ascii_uppercase().as_str(), "CH4" | "METHANE") => {
                methane_file = Some(file.clone());
            }
            "solute" => {
                solutes.push((*name).to_string());
                let path = if is_null_file(&file) {
                    "null"
                } else {
                    file.as_str()
                };
                solute_files.push(format!("{name}:{path}"));
            }
            "particle" if matches!(name.to_ascii_uppercase().as_str(), "SEDIMENT" | "SED") => {
                sediment_file = file.clone();
            }
            _ => {}
        }
    }
    let on = legacy_use.unwrap_or(false);
    let assign = |doc: &mut colm_namelist::Document,
                  name: &str,
                  value: colm_namelist::Value,
                  changed: &mut bool| {
        if doc.get(name).is_none() {
            if let Some(group) = colm_schema::find(name).and_then(|field| field.group) {
                let _ = doc.ensure_group(group);
                let _ = doc.insert(name, value, group);
            }
            *changed = true;
        }
    };
    assign(
        doc,
        "DEF_USE_ISOTOPE",
        Value::Bool(on && !isotope.is_empty()),
        &mut changed,
    );
    assign(
        doc,
        "DEF_ISOTOPE_SPECIES",
        Value::Str(if !isotope.is_empty() {
            isotope.join(",")
        } else {
            "H2_18O,HDO".into()
        }),
        &mut changed,
    );
    assign(
        doc,
        "DEF_ISOTOPE_PARAM_FILE",
        Value::Str(if isotope_file.is_empty() {
            "null".into()
        } else {
            isotope_file
        }),
        &mut changed,
    );
    assign(
        doc,
        "DEF_USE_METHANE",
        Value::Bool(on && methane_file.is_some()),
        &mut changed,
    );
    assign(
        doc,
        "DEF_METHANE_PARAM_FILE",
        Value::Str(
            methane_file
                .filter(|file| !is_null_file(file))
                .unwrap_or_else(|| "null".into()),
        ),
        &mut changed,
    );
    assign(
        doc,
        "DEF_SOLUTE_NAMES",
        Value::Str(solutes.join(",")),
        &mut changed,
    );
    assign(
        doc,
        "DEF_SOLUTE_PARAM_FILES",
        Value::Str(if solute_files.is_empty() {
            "null".into()
        } else {
            solute_files.join(",")
        }),
        &mut changed,
    );
    assign(
        doc,
        "DEF_USE_SEDIMENT",
        Value::Bool(on && !sediment_file.is_empty()),
        &mut changed,
    );
    assign(
        doc,
        "DEF_SEDIMENT_PARAM_FILE",
        Value::Str(if sediment_file.is_empty() {
            "null".into()
        } else {
            sediment_file
        }),
        &mut changed,
    );
    for old in [
        "@@DEF_USE_MATERIAL@@",
        "@@DEF_MATERIAL_@@NAMES",
        "@@DEF_MATERIAL_@@PARAM_FILES",
    ] {
        changed |= doc.remove(old).unwrap_or(false);
    }
    changed
}

/// 第一个满足 `pick(名字, 类型)` 的材料的参数文件。
///
/// 上游已没有逐材料类型表：同位素/甲烷/泥沙各有一个自己的文件字段，溶质按
/// `DEF_SOLUTE_NAMES` 的顺序在 `DEF_SOLUTE_PARAM_FILES` 里查（与 Fortran 的映射规则一致）。
fn material_param_file(
    doc: &colm_namelist::Document,
    pick: impl Fn(&str, &str) -> bool,
) -> Option<String> {
    for (name, kind, key) in [
        ("CH4", "gas", "DEF_METHANE_PARAM_FILE"),
        ("SEDIMENT", "particle", "DEF_SEDIMENT_PARAM_FILE"),
        ("H2_18O", "isotope", "DEF_ISOTOPE_PARAM_FILE"),
        ("HDO", "isotope", "DEF_ISOTOPE_PARAM_FILE"),
    ] {
        if pick(name, kind) {
            let file = character(doc, key).trim_matches(['\'', '"']).to_string();
            return (!is_null_file(&file)).then_some(file);
        }
    }
    let names = character(doc, "DEF_SOLUTE_NAMES");
    let files = character(doc, "DEF_SOLUTE_PARAM_FILES");
    for (index, name) in names.split(',').map(str::trim).enumerate() {
        if name.is_empty() || !pick(name, "solute") {
            continue;
        }
        if let Ok(Some(file)) =
            colm_namelist::material_files::param_file_for(&files, index, |key| {
                key.eq_ignore_ascii_case(name)
            })
        {
            let file = file.trim_matches(['\'', '"']).to_string();
            return (!is_null_file(&file)).then_some(file);
        }
    }
    None
}

fn safe_process_file(case_dir: &std::path::Path, file: &str) -> Result<std::path::PathBuf, String> {
    let path = std::path::Path::new(file);
    let candidate = if path.is_absolute() {
        path.to_path_buf()
    } else {
        case_dir.join(path)
    };
    let canon = candidate
        .canonicalize()
        .map_err(|e| format!("{}: {e}", candidate.display()))?;
    let case = case_dir
        .canonicalize()
        .map_err(|e| format!("{}: {e}", case_dir.display()))?;
    if !canon.starts_with(&case) {
        return Err(format!("过程参数文件不在算例目录内：{}", canon.display()));
    }
    Ok(canon)
}

fn process_code_defaults() -> Vec<ProcessCodeDefault> {
    colm_case::parameters::process::code_defaults()
}

fn process_entries(path: &std::path::Path, file_id: String) -> Result<ProcessParamFile, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let doc = colm_namelist::parse(&text).map_err(|e| format!("{}: {e:#}", path.display()))?;
    process_entries_document(&doc, file_id)
}

fn process_entries_document(
    doc: &colm_namelist::Document,
    file_id: String,
) -> Result<ProcessParamFile, String> {
    let path = std::path::Path::new(&file_id);
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("parameter.nml")
        .to_string();
    let defaults = process_code_defaults();
    let by_path: std::collections::HashMap<String, &ProcessCodeDefault> = defaults
        .iter()
        .map(|field| (field.path.to_ascii_lowercase(), field))
        .collect();
    let mut group = String::new();
    let mut groups = std::collections::BTreeSet::new();
    let mut present = std::collections::BTreeSet::new();
    let mut entries = Vec::new();
    for item in &doc.items {
        match item {
            colm_namelist::document::Item::GroupStart(line) => {
                group = line
                    .split_once('!')
                    .map_or(line.as_str(), |(head, _)| head)
                    .trim()
                    .trim_start_matches('&')
                    .trim()
                    .to_string();
                groups.insert(group.to_ascii_lowercase());
            }
            colm_namelist::document::Item::Entry(entry) => {
                let path = entry.path.to_string();
                present.insert(path.to_ascii_lowercase());
                let code = by_path.get(&path.to_ascii_lowercase()).copied();
                entries.push(ProcessParamEntry {
                    default: code.map(|field| field.value.clone()),
                    kind: value_kind(&entry.value),
                    value: entry.value.to_string(),
                    group: group.clone(),
                    unset: false,
                    doc: code.and_then(|field| field.doc.clone()),
                    path,
                    options: Vec::new(),
                });
            }
            _ => {}
        }
    }
    for field in defaults {
        if field.insertable
            && groups.contains(&field.group.to_ascii_lowercase())
            && !present.contains(&field.path.to_ascii_lowercase())
        {
            entries.push(ProcessParamEntry {
                path: field.path,
                value: field.value.clone(),
                default: Some(field.value),
                kind: field.kind,
                group: field.group.into(),
                unset: true,
                doc: field.doc,
                options: Vec::new(),
            });
        }
    }
    Ok(ProcessParamFile {
        section: process_section(&name, &groups),
        title: name.clone(),
        file: file_id,
        entries,
    })
}

/// 算例强迫 namelist 里的 `DEF_forcing%dataset`；读不到时为 `None`（建例途中还没写出来）。
fn forcing_dataset(doc: &colm_namelist::Document, case_dir: &std::path::Path) -> Option<String> {
    let name = character(doc, "DEF_forcing_namelist");
    let name = name.trim();
    if name.is_empty() || name.eq_ignore_ascii_case("null") {
        return None;
    }
    let path = std::path::Path::new(name);
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        case_dir.join(path)
    };
    let forcing = colm_namelist::parse(&std::fs::read_to_string(path).ok()?).ok()?;
    match forcing.get("DEF_forcing%dataset") {
        Some(colm_namelist::Value::Str(dataset)) => Some(dataset.trim().to_string()),
        _ => None,
    }
}

/// 模拟范围覆盖几个 mksrfdata 分块（`MOD_Block`：经度从 -180°、纬度从 -90° 起，按
/// `DEF_nx_blocks × DEF_ny_blocks` 等分）。只按范围算，不管块里有没有陆地，所以只会偏多。
fn spatial_blocks(doc: &colm_namelist::Document) -> usize {
    let nx = integer(doc, "DEF_nx_blocks").max(1) as f64;
    let ny = integer(doc, "DEF_ny_blocks").max(1) as f64;
    let span = |low: f64, high: f64, origin: f64, width: f64| -> usize {
        if !(low.is_finite() && high.is_finite() && high > low) {
            return usize::MAX;
        }
        let first = ((low - origin) / width).floor();
        // 上边界正好落在块边上时不算进下一块。
        let last = ((high - origin) / width).ceil() - 1.0;
        (last - first + 1.0).max(1.0) as usize
    };
    span(
        real(doc, "DEF_domain%edgew"),
        real(doc, "DEF_domain%edgee"),
        -180.0,
        360.0 / nx,
    )
    .saturating_mul(span(
        real(doc, "DEF_domain%edges"),
        real(doc, "DEF_domain%edgen"),
        -90.0,
        180.0 / ny,
    ))
}

/// CH4 参数文件里的淹没方案字段（不在 case.nml 里）。
pub(crate) const METHANE_MODE: &str = "DEF_METHANE%inundation_mode";
/// 溶质（Cl）参数文件里的初始浓度与降水浓度 [kg/kg]（不在 case.nml 里，向导建例时写进参数文件）。
pub(crate) const SOLUTE_INIT_CONC: &str = "DEF_SOLUTE%init_conc";
pub(crate) const SOLUTE_PRECIP_CONC: &str = "DEF_SOLUTE%precip_default_conc";

/// 淹没方案 → （`DEF_wetland_finundation_scheme`，要不要动态湿地，要不要网格河湖）。
/// 与 `configure_methane_inundation_mode` / `MethaneParameters::configure_inundation` 一一对应。
fn methane_mode_facts(mode: &str) -> Option<(i64, bool, bool)> {
    match mode
        .trim()
        .trim_matches(['\'', '"'])
        .to_ascii_lowercase()
        .as_str()
    {
        "wetwat" => Some((1, false, false)),
        "satellite" | "giems" => Some((5, false, false)),
        "routing" => Some((7, false, true)),
        "dynamic_wtd" | "dynamic-wtd" => Some((6, true, false)),
        "hybrid" | "dh_all_thr05" | "dyn_routing_hybrid" => Some((6, true, true)),
        _ => None,
    }
}

/// 甲烷算例能选哪些淹没方案。动态湿地跟着方案走（选 `dynamic_wtd`/`hybrid` 时由 GUI 一并打开），
/// 所以这里只看两件事：能不能开动态湿地（空间算例或湿地站点），以及有没有网格河湖
/// （内核编进 GridRiverLakeFlow 且河湖汇流打开）。
fn methane_inundation_options(dynamic_allowed: bool, grid_river: bool) -> Vec<&'static str> {
    let mut out = vec!["wetwat", "satellite"];
    if grid_river {
        out.push("routing");
    }
    if dynamic_allowed {
        out.push("dynamic_wtd");
        if grid_river {
            out.push("hybrid");
        }
    }
    out
}

/// 上游 MaterialTransport 没有总开关：任一家族开启（或溶质名单非空）就算材料在跑。
/// 界面上的“材料过程”聚合开关由此派生；写回时按 family 分别落到各自的开关上。
pub(crate) fn material_enabled(doc: &colm_namelist::Document) -> bool {
    logical(doc, "DEF_USE_ISOTOPE")
        || logical(doc, "DEF_USE_METHANE")
        || logical(doc, "DEF_USE_SEDIMENT")
        || !character(doc, "DEF_SOLUTE_NAMES").trim().is_empty()
}

/// 四个 family 开关本身不受“材料过程已开启”的父闸门限制，否则打开材料的入口会被自己隐藏。
fn is_material_switch(name: &str) -> bool {
    matches!(
        name,
        "DEF_USE_ISOTOPE" | "DEF_USE_METHANE" | "DEF_USE_SEDIMENT" | "DEF_SOLUTE_NAMES"
    )
}

fn is_methane(doc: &colm_namelist::Document) -> bool {
    logical(doc, "DEF_USE_METHANE")
}

/// 甲烷算例的 CH4 参数文件里选的淹没方案；文件里没写时是代码缺省 `hybrid`。
/// 不是甲烷算例或文件读不到时为 `None`。
pub(crate) fn methane_mode(
    doc: &colm_namelist::Document,
    case_dir: &std::path::Path,
) -> Option<String> {
    if !is_methane(doc) {
        return None;
    }
    let file = material_param_file(doc, |name, _| {
        matches!(name.to_ascii_uppercase().as_str(), "CH4" | "METHANE")
    })?;
    let path = std::path::Path::new(&file);
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        case_dir.join(path)
    };
    let text = std::fs::read_to_string(path).ok()?;
    let parameters = colm_namelist::parse(&text).ok()?;
    Some(match parameters.get(METHANE_MODE) {
        Some(colm_namelist::Value::Str(mode)) => mode.trim().to_ascii_lowercase(),
        _ => "hybrid".into(),
    })
}

/// CH4 材料参数文件里的 `(write_ch4_history, ch4_history_vars)`；文件里没写的取上游缺省
/// `(.true., 'core')`。不是甲烷算例为 `None`；参数文件读不到时也按缺省（引擎启动时会报错）。
pub(crate) fn methane_history_settings(
    doc: &colm_namelist::Document,
    case_dir: &std::path::Path,
) -> Option<(bool, String)> {
    if !is_methane(doc) {
        return None;
    }
    let defaults = (true, "core".to_string());
    let Some(file) = material_param_file(doc, |name, _| {
        matches!(name.to_ascii_uppercase().as_str(), "CH4" | "METHANE")
    }) else {
        return Some(defaults);
    };
    let path = std::path::Path::new(&file);
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        case_dir.join(path)
    };
    let Some(parameters) = std::fs::read_to_string(path)
        .ok()
        .and_then(|text| colm_namelist::parse(&text).ok())
    else {
        return Some(defaults);
    };
    let write = match parameters.get("DEF_METHANE%write_ch4_history") {
        Some(colm_namelist::Value::Bool(value)) => *value,
        _ => defaults.0,
    };
    let vars = match parameters.get("DEF_METHANE%ch4_history_vars") {
        Some(colm_namelist::Value::Str(value)) => value.clone(),
        _ => defaults.1,
    };
    Some((write, vars))
}

/// 溶质算例参数文件里的初始浓度与降水浓度 `[init_conc, precip_default_conc]`（kg/kg）。
/// 取 `DEF_SOLUTE_NAMES` 里第一个溶质的参数文件；没有溶质或文件读不到时为 `None`，
/// 文件里没写的量按上游缺省 0。
pub(crate) fn solute_concentrations(
    doc: &colm_namelist::Document,
    case_dir: &std::path::Path,
) -> Option<[f64; 2]> {
    if character(doc, "DEF_SOLUTE_NAMES").trim().is_empty() {
        return None;
    }
    let file = material_param_file(doc, |_, kind| kind.eq_ignore_ascii_case("solute"))?;
    let path = std::path::Path::new(&file);
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        case_dir.join(path)
    };
    let parameters = colm_namelist::parse(&std::fs::read_to_string(path).ok()?).ok()?;
    let value = |key: &str| match parameters.get(key) {
        Some(value) => value
            .as_f64()
            .or_else(|| value.to_string().replace(['d', 'D'], "e").parse().ok()),
        None => Some(0.0),
    };
    Some([value(SOLUTE_INIT_CONC)?, value(SOLUTE_PRECIP_CONC)?])
}

#[tauri::command]
pub fn process_parameter_files(
    dir: String,
    kernel_dir: Option<String>,
) -> Result<Vec<ProcessParamFile>, String> {
    let mut files = process_parameter_files_at(&dir)?;
    // 没给内核时无法判断是否编进网格河湖，按没有处理（只少给选项，不会给出跑不了的选项）。
    let grid_river = match kernel_dir.filter(|dir| !dir.trim().is_empty()) {
        Some(kernel_dir) => {
            let kernel = colm_kernel::Kernel::open_manifest(std::path::Path::new(&kernel_dir))
                .map_err(|e| format!("{e:#}"))?;
            kernel
                .manifest
                .macros
                .iter()
                .any(|name| name == "GridRiverLakeFlow")
        }
        None => false,
    };
    let case_path = std::path::Path::new(&dir).join("case.nml");
    let case_text =
        std::fs::read_to_string(&case_path).map_err(|e| format!("{}: {e}", case_path.display()))?;
    let case_doc = colm_namelist::parse(&case_text).map_err(|e| format!("{dir}: {e:#}"))?;
    let single = case_doc.get("SITE_fsitedata").is_some();
    // 单点只有湿地站点才有动态湿地（`DEF_USE_Dynamic_Wetland` 在其它站点隐藏）。
    let wetland_site = matches!(
        (
            case_doc.get("SITE_landtype"),
            logical(&case_doc, "DEF_USE_USGS")
        ),
        (Some(colm_namelist::Value::Int(11)), false) | (Some(colm_namelist::Value::Int(17)), true)
    );
    let options = methane_inundation_options(
        !single || wetland_site,
        !single && grid_river && logical(&case_doc, "DEF_USE_GridRiverLakeFlow"),
    );
    for entry in files.iter_mut().flat_map(|file| file.entries.iter_mut()) {
        if entry
            .path
            .eq_ignore_ascii_case("DEF_METHANE%inundation_mode")
        {
            entry.options = options.clone();
        }
    }
    Ok(files)
}

fn process_parameter_files_at(dir: &str) -> Result<Vec<ProcessParamFile>, String> {
    let case_dir = std::path::Path::new(dir);
    let case_text = std::fs::read_to_string(case_dir.join("case.nml"))
        .map_err(|e| format!("{}: {e}", case_dir.join("case.nml").display()))?;
    let case_doc = colm_namelist::parse(&case_text).map_err(|e| format!("{dir}: {e:#}"))?;
    let mut files: std::collections::BTreeSet<String> =
        material_param_files(&case_doc).into_iter().collect();
    for entry in std::fs::read_dir(case_dir).map_err(|e| format!("{dir}: {e}"))? {
        let entry = entry.map_err(|e| format!("{dir}: {e}"))?;
        let name = entry.file_name().to_string_lossy().to_string();
        if name.ends_with("_parameter.nml") || name.contains("parameter") && name.ends_with(".nml")
        {
            files.insert(name);
        }
    }
    files
        .into_iter()
        .map(|file| {
            safe_process_file(case_dir, &file).and_then(|path| process_entries(&path, file))
        })
        .collect()
}

#[tauri::command]
pub fn set_process_parameter_field_batch(
    dirs: Vec<String>,
    file: String,
    path: String,
    value: String,
) -> Result<BatchWrite, String> {
    if dirs.is_empty() {
        return Err("没有可配置的算例".into());
    }
    let mut done = Vec::with_capacity(dirs.len());
    for dir in &dirs {
        let case_dir = std::path::Path::new(dir);
        let path_file = safe_process_file(case_dir, &file)?;
        let text = std::fs::read_to_string(&path_file)
            .map_err(|e| format!("{}: {e}", path_file.display()))?;
        let mut doc =
            colm_namelist::parse(&text).map_err(|e| format!("{}: {e:#}", path_file.display()))?;
        let code = process_code_defaults()
            .into_iter()
            .find(|field| field.path.eq_ignore_ascii_case(&path));
        if let Some(current) = doc.get(&path).cloned() {
            let value = match code {
                Some(field) => typed_process_known(field.kind, &current, &value)?,
                None => typed_like(&current, &value)?,
            };
            doc.set(&path, value)
                .map_err(|e| format!("{path_file:?}: {e:#}"))?;
        } else {
            let field = code
                .filter(|field| field.insertable)
                .ok_or_else(|| format!("{} 里没有可安全新增的字段 {path}", path_file.display()))?;
            doc.insert(&path, typed_process(field.kind, &value)?, field.group)
                .map_err(|e| format!("{}: {e:#}", path_file.display()))?;
        }
        done.push((path_file, doc.to_string()));
        if path.eq_ignore_ascii_case(METHANE_MODE) {
            done.push(dynamic_wetland_for_mode(case_dir, &value)?);
        }
    }
    let changed = write_process_files(&done)?;
    Ok(BatchWrite {
        written: done.len(),
        changed,
        text: std::fs::read_to_string(std::path::Path::new(&dirs[0]).join("case.nml"))
            .unwrap_or_default(),
    })
}

/// 甲烷淹没方案决定动态湿地开不开（上游与 `colm-rs` 都要求两者一致，否则停机）：
/// 改方案时把 case.nml 的 `DEF_USE_Dynamic_Wetland` 一起改掉，与参数文件同批原子写入。
fn dynamic_wetland_for_mode(
    case_dir: &std::path::Path,
    mode: &str,
) -> Result<(std::path::PathBuf, String), String> {
    let (_, dynamic, river) = methane_mode_facts(mode).ok_or_else(|| {
        format!("未知的甲烷淹没方案 {mode}；可选 wetwat、satellite、routing、dynamic_wtd、hybrid")
    })?;
    let path = case_dir.join("case.nml");
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut doc = colm_namelist::parse(&text).map_err(|e| format!("{}: {e:#}", path.display()))?;
    // 这里拿不到内核，只按算例本身判断：单点没有河网，空间算例要打开河湖汇流。
    let single = doc.get("SITE_fsitedata").is_some();
    if river && (single || !logical(&doc, "DEF_USE_GridRiverLakeFlow")) {
        return Err(format!(
            "{}：甲烷淹没方案 {} 需要网格河湖汇流（单点不可用，空间算例要打开河湖汇流）",
            case_dir.display(),
            mode.trim().trim_matches(['\'', '"'])
        ));
    }
    put(
        &mut doc,
        "DEF_USE_Dynamic_Wetland",
        colm_namelist::Value::Bool(dynamic),
    )
    .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok((path, doc.to_string()))
}

/// 删除 case-local 过程参数显式覆盖，让模型重新使用 Fortran 代码默认值。
#[tauri::command]
pub fn reset_process_parameter_field_batch(
    dirs: Vec<String>,
    file: String,
    path: String,
) -> Result<BatchWrite, String> {
    if dirs.is_empty() {
        return Err("没有可配置的算例".into());
    }
    if !process_code_defaults()
        .iter()
        .any(|field| field.path.eq_ignore_ascii_case(&path))
    {
        return Err(format!("未知过程参数：{path}"));
    }
    let mut done = Vec::with_capacity(dirs.len());
    for dir in &dirs {
        let case_dir = std::path::Path::new(dir);
        let parameter_file = safe_process_file(case_dir, &file)?;
        let text = std::fs::read_to_string(&parameter_file)
            .map_err(|e| format!("{}: {e}", parameter_file.display()))?;
        let mut doc = colm_namelist::parse(&text)
            .map_err(|e| format!("{}: {e:#}", parameter_file.display()))?;
        doc.remove(&path)
            .map_err(|e| format!("{}: {e:#}", parameter_file.display()))?;
        done.push((parameter_file, doc.to_string()));
        // 删掉后回到代码缺省 `hybrid`，动态湿地随之打开。
        if path.eq_ignore_ascii_case(METHANE_MODE) {
            done.push(dynamic_wetland_for_mode(case_dir, "hybrid")?);
        }
    }
    let changed = write_process_files(&done)?;
    Ok(BatchWrite {
        written: done.len(),
        changed,
        text: std::fs::read_to_string(std::path::Path::new(&dirs[0]).join("case.nml"))
            .unwrap_or_default(),
    })
}

pub(crate) fn write_files_atomic(done: &[(std::path::PathBuf, String)]) -> Result<usize, String> {
    let paths: Vec<&std::path::Path> = done.iter().map(|(path, _)| path.as_path()).collect();
    crate::sidecar::with_case_writes(&paths, || {
        let event = crate::history::start(
            "case-config-save",
            None,
            serde_json::json!({"paths": done.iter().map(|(path, _)| path).collect::<Vec<_>>()}),
        )?;
        let result = write_files_atomic_untracked(done);
        crate::history::finish(&event, result, "succeeded")
    })
}
// std::fs::rename already replaces an existing file on Windows via
// MoveFileExW(MOVEFILE_REPLACE_EXISTING). Never unlink the destination first:
// a failed rename must leave the previous file reachable.
fn replace_file_atomic(staged: &std::path::Path, target: &std::path::Path) -> std::io::Result<()> {
    std::fs::rename(staged, target)
}

/// Save a chooser-selected export without exposing a partial replacement.
pub(crate) fn write_export_text_atomic(
    path: &std::path::Path,
    content: String,
) -> Result<(), String> {
    if path.exists() {
        return write_files_atomic_untracked(&[(path.to_path_buf(), content)]).map(|_| ());
    }
    use std::io::Write as _;
    static EXPORT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let name = path
        .file_name()
        .ok_or("导出目标没有文件名")?
        .to_string_lossy();
    let staged = path.with_file_name(format!(
        ".{name}.export-{}-{}",
        std::process::id(),
        EXPORT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&staged)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    let result = (|| -> std::io::Result<()> {
        file.write_all(content.as_bytes())?;
        file.sync_all()?;
        drop(file);
        replace_file_atomic(&staged, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&staged);
    }
    result.map_err(|error| format!("{}: {error}", path.display()))
}

fn write_files_atomic_untracked(done: &[(std::path::PathBuf, String)]) -> Result<usize, String> {
    write_files_atomic_using(done, replace_file_atomic)
}

fn write_files_atomic_using(
    done: &[(std::path::PathBuf, String)],
    replace: impl Fn(&std::path::Path, &std::path::Path) -> std::io::Result<()>,
) -> Result<usize, String> {
    use std::io::Write as _;

    // ponytail: edits are user-driven and rare; split this global lock only if measured contention appears.
    static WRITE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    static BACKUP_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let _guard = WRITE_LOCK
        .lock()
        .map_err(|_| "配置写入锁已损坏；请重启 CoLM Desktop".to_string())?;
    let tag = format!(
        "{}.{}",
        std::process::id(),
        BACKUP_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    let changed = done
        .iter()
        .filter(|(path, text)| {
            std::fs::read_to_string(path)
                .map(|current| current != text.as_str())
                .unwrap_or(true)
        })
        .collect::<Vec<_>>();
    if changed.is_empty() {
        return Ok(0);
    }
    for (path, _) in &changed {
        match std::fs::metadata(path) {
            Ok(metadata) if metadata.permissions().readonly() => {
                return Err(format!("{}: 文件为只读", path.display()))
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("{}: {error}", path.display())),
        }
    }
    let mut backups: Vec<Option<std::path::PathBuf>> = Vec::with_capacity(changed.len());
    let mut staged = Vec::with_capacity(changed.len());
    for (index, (path, text)) in changed.iter().enumerate() {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("parameter.nml");
        let backup = path.with_file_name(format!(".{name}.bak-{tag}-{index}"));
        let temporary = path.with_file_name(format!(".{name}.tmp-{tag}-{index}"));
        let backup = match std::fs::copy(path, &backup) {
            Ok(_) => Some(backup),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => {
                for path in staged.iter().chain(backups.iter().flatten()) {
                    let _ = std::fs::remove_file(path);
                }
                return Err(format!("{}: {error}", backup.display()));
            }
        };
        let write = (|| -> std::io::Result<()> {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temporary)?;
            if let Some(backup) = &backup {
                file.set_permissions(std::fs::metadata(backup)?.permissions())?;
            }
            file.write_all(text.as_bytes())?;
            file.sync_all()
        })();
        backups.push(backup);
        if let Err(error) = write {
            let _ = std::fs::remove_file(&temporary);
            for path in staged.iter().chain(backups.iter().flatten()) {
                let _ = std::fs::remove_file(path);
            }
            return Err(format!("{}: {error}", temporary.display()));
        }
        staged.push(temporary);
    }
    for (index, ((path, _), temporary)) in changed.iter().zip(staged.iter()).enumerate() {
        if let Err(error) = replace(temporary, path) {
            let mut message = format!("{}: {error}", path.display());
            for (offset, ((prior, _), backup)) in changed.iter().zip(backups).enumerate().rev() {
                if offset < index {
                    let restored = match &backup {
                        Some(backup) => replace(backup, prior),
                        None => std::fs::remove_file(prior),
                    };
                    if let Err(restore) = restored {
                        use std::fmt::Write as _;
                        let _ = write!(message, "\n{}：恢复失败（{restore}）", prior.display());
                        if let Some(backup) = backup {
                            let _ = write!(message, "，原文件备份保留在 {}", backup.display());
                        }
                        continue;
                    }
                }
                if let Some(backup) = backup {
                    let _ = std::fs::remove_file(backup);
                }
            }
            for path in &staged {
                let _ = std::fs::remove_file(path);
            }
            return Err(message);
        }
    }
    for path in staged.iter().chain(backups.iter().flatten()) {
        let _ = std::fs::remove_file(path);
    }
    for parent in changed
        .iter()
        .filter_map(|(path, _)| path.parent())
        .collect::<std::collections::BTreeSet<_>>()
    {
        let _ = std::fs::File::open(parent).and_then(|directory| directory.sync_all());
    }
    Ok(changed.len())
}

fn write_process_files(done: &[(std::path::PathBuf, String)]) -> Result<usize, String> {
    // 写之前用引擎同一份校验（`validate_methane_namelist`）检查 CH4 参数文件：负的 Q10、超出范围的
    // 产率、不支持的开关当场拒绝，不等到启动引擎才报。整批任何一份不合法就一份都不写。
    for (path, text) in done {
        if text
            .to_ascii_lowercase()
            .contains("&nl_colm_methane_parameter")
        {
            colm_core::methane::config::MethaneParameters::from_parameter_text(text)
                .map_err(|e| format!("{}：甲烷参数不合法，未保存：{e:#}", path.display()))?;
        }
    }
    write_files_atomic(done)
}

/// 一份 namelist 里的一个字段，交给前端渲染。
#[derive(Serialize)]
pub struct Entry {
    pub path: String,
    /// 值的**原文**，与文件里一模一样
    pub value: String,
    /// `colm-schema` 认不认识它
    pub known: bool,
    pub kind: Option<String>,
    pub group: Option<&'static str>,
    pub derived: bool,
}

/// 读一份 namelist 文本，列出它设了哪些字段。
#[tauri::command]
pub fn read_case(text: String, dir: Option<String>) -> Result<Vec<Entry>, String> {
    let mut doc = colm_namelist::parse(&text).map_err(|e| format!("{e:#}"))?;
    if let Some(dir) = dir {
        load_forcing_fields_checked(&mut doc, std::path::Path::new(&dir), false)?;
    }
    Ok(doc
        .paths()
        .into_iter()
        .filter(|path| !colm_case::pft::is_override_path(path))
        .map(|p| {
            let f = colm_schema::find(&p);
            Entry {
                value: doc.get(&p).map(|v| v.to_string()).unwrap_or_default(),
                known: f.is_some(),
                kind: f.map(|f| format!("{:?}", f.kind)),
                group: f.and_then(|f| f.group),
                derived: f.is_some_and(|f| f.group.is_none()),
                path: p,
            }
        })
        .collect())
}

/// 改一个字段，返回**整份**文本。
///
/// 无状态往返：命令收整份文档加一个改动，返回重新校验过的整份文档。
/// 前端不持有配置状态，也**从不自己构造带类型的值** —— 类型由
/// `colm-schema` 决定，字符串怎么变成 `Value` 是这里的事。
///
/// 未被改动的行**逐字节不变**，这是 `colm-namelist` 的往返保证：
/// 用户算例文件里的注释是他们自己的笔记，保存一次不该把它们冲掉。
#[tauri::command]
#[cfg(test)]
pub fn set_field(text: String, path: String, value: String) -> Result<String, String> {
    let mut doc = colm_namelist::parse(&text).map_err(|e| format!("{e:#}"))?;
    let v = typed(&path, &value)?;
    doc.set(&path, v).map_err(|e| format!("{e:#}"))?;
    Ok(doc.to_string())
}

fn path_placeholder_options(name: &str, values: &[&str]) -> bool {
    name.split(['_', '%']).any(|token| {
        ["file", "dir", "path", "namelist"]
            .iter()
            .any(|kind| token.eq_ignore_ascii_case(kind))
    }) && values.iter().all(|value| {
        let value = value.trim();
        let value = value
            .strip_prefix('\'')
            .and_then(|s| s.strip_suffix('\''))
            .or_else(|| value.strip_prefix('"').and_then(|s| s.strip_suffix('"')))
            .unwrap_or(value)
            .trim();
        value.is_empty() || value.eq_ignore_ascii_case("none") || value.eq_ignore_ascii_case("null")
    })
}

/// 按 schema 声明的类型把字符串变成 `Value`。
///
/// schema 不认识的字段一律当字符串 —— 让它写出去，由 CoLM 去表态。
/// 静默丢弃会让用户以为自己设了。
fn typed(path: &str, raw: &str) -> Result<colm_namelist::Value, String> {
    use colm_namelist::Value;
    if is_forcing_field(path) && path.contains('(') {
        return Err(format!(
            "{path}: edit the complete forcing array instead of an indexed element"
        ));
    }
    if is_forcing_field(path) {
        if let Some(arity) = colm_schema::find(path).and_then(|field| field.arity) {
            let literal = colm_namelist::parse(&format!("&literal\nvalue={}\n/\n", raw.trim()))
                .map_err(|e| format!("{path}: {e}"))?;
            let Some(Value::List(items)) = literal.get("value") else {
                return Err(format!("{path}: expected all {arity} array elements"));
            };
            if literal.paths().len() != 1 || items.len() != arity {
                return Err(format!("{path}: expected exactly {arity} array elements"));
            }
            return items
                .iter()
                .map(|item| {
                    let kind = colm_schema::find(path).unwrap().kind;
                    let valid = matches!(
                        (kind, item),
                        (colm_schema::FieldKind::Integer, Value::Int(_))
                            | (
                                colm_schema::FieldKind::Real,
                                Value::Int(_) | Value::Real { .. }
                            )
                            | (colm_schema::FieldKind::Logical, Value::Bool(_))
                            | (colm_schema::FieldKind::Character { .. }, Value::Str(_))
                    );
                    if !valid {
                        return Err(format!("{path}: array element {item} has the wrong type"));
                    }
                    typed_scalar(path, &item.to_string())
                })
                .collect::<Result<Vec<_>, _>>()
                .map(Value::List);
        }
    }
    typed_scalar(path, raw)
}

fn typed_scalar(path: &str, raw: &str) -> Result<colm_namelist::Value, String> {
    use colm_namelist::Value;
    use colm_schema::FieldKind as K;
    let s = raw.trim();
    let Some(f) = colm_schema::find(schema_name(path)) else {
        return Ok(Value::Str(s.to_string()));
    };
    let quoted = s.len() >= 2
        && ((s.starts_with('\'') && s.ends_with('\'')) || (s.starts_with('"') && s.ends_with('"')));
    let decoded;
    let bare = if matches!(f.kind, K::Character { .. }) {
        if quoted {
            let literal = colm_namelist::parse(&format!("&literal\nvalue={s}\n/\n"))
                .map_err(|error| format!("{path}: invalid character literal: {error}"))?;
            let Some(Value::Str(value)) = literal.get("value") else {
                return Err(format!("{path}: expected one character literal"));
            };
            if literal.paths().len() != 1 {
                return Err(format!("{path}: expected one character literal"));
            }
            decoded = value.clone();
            decoded.as_str()
        } else {
            s
        }
    } else {
        s.trim_matches(|c| c == '\'' || c == '"')
    };
    let path_placeholders =
        matches!(f.kind, K::Character { .. }) && path_placeholder_options(f.name, f.values);
    let dataset_values = f
        .name
        .eq_ignore_ascii_case("DEF_forcing%dataset")
        .then(forcing_dataset_values);
    let allowed_values: &[&str] = match &dataset_values {
        Some(values) => values,
        None => f.values,
    };
    if !path_placeholders
        && !allowed_values.is_empty()
        && !allowed_values.iter().any(|v| v.eq_ignore_ascii_case(bare))
    {
        return Err(format!(
            "{path} only accepts {}; {raw:?} is invalid",
            allowed_values.join(", ")
        ));
    }
    match f.kind {
        K::Logical => match s.to_ascii_lowercase().trim_matches('.') {
            "true" | "t" => Ok(Value::Bool(true)),
            "false" | "f" => Ok(Value::Bool(false)),
            _ => Err(format!(
                "{path} is logical; {raw:?} is neither .true. nor .false."
            )),
        },
        K::Integer => s
            .parse()
            .map(Value::Int)
            .map_err(|_| format!("{path} is an integer; {raw:?} is not")),
        K::Real => {
            // 存原文：1800. 与 1800.0 与 1.8e3 等价，往返要还原用户写的那种。
            // 但先确认它确实是个数，否则会把一个打错的字悄悄写进文件。
            let value = parse_real(s)
                .ok_or_else(|| format!("{path} is a real; {raw:?} is not a number"))?;
            if !value.is_finite() {
                return Err(format!("{path} is a real; {raw:?} is not finite"));
            }
            Ok(Value::Real {
                text: colm_namelist::real_literal(s).unwrap().to_string(),
            })
        }
        K::Character { len } => {
            if f.name.eq_ignore_ascii_case("DEF_CASE_NAME") {
                crate::project::validate_case_name(if quoted { bare } else { raw })?;
            }
            if bare.len() > len {
                return Err(format!(
                    "{path} holds character(len={len}); {:?} is {} characters",
                    bare,
                    bare.len()
                ));
            }
            Ok(Value::Str(bare.to_string()))
        }
    }
}

#[cfg(test)]
#[path = "config_tests.rs"]
mod config_tests;

/// 设一个字段：在文件里就改，不在就插进它该在的 namelist 组。
///
/// **必须能插。** 专家模式让用户改这份配置没设过的字段，而预热更是必然
/// 要插 —— 关掉预热时截止时刻那四项都不在文件里。只 `set` 的话，
/// 打开预热会报一句 `no such field in this namelist`，而那不是用户的错。
fn put(
    doc: &mut colm_namelist::Document,
    path: &str,
    v: colm_namelist::Value,
) -> Result<(), String> {
    if colm_schema::find(schema_name(path)).is_some_and(|field| field.group.is_none())
        && !schema_name(path).eq_ignore_ascii_case("DEF_USE_CROP")
    {
        return Err(format!(
            "{path} 是只读派生字段 / {path} is a read-only derived field"
        ));
    }
    // 组名从 schema 来 —— 那是从 CoLM 自己的声明里扫出来的。
    // schema 不认识的字段只能改不能插：不知道往哪个组插，而插错组等于没设。
    match colm_schema::find(schema_name(path))
        .or_else(|| {
            is_forcing_field(path)
                .then(|| colm_schema::find(path.split('(').next().unwrap_or(path)))
                .flatten()
        })
        .and_then(|f| f.group)
        // DEF_USE_CROP 的 schema 分组为空（上游是 CROP 宏的只读投影），Rust 合并后
        // 作为运行时标记写进 nl_colm；否则只改不插会报“no such field”。
        .or_else(|| {
            schema_name(path)
                .eq_ignore_ascii_case("DEF_USE_CROP")
                .then_some("nl_colm")
        }) {
        Some(g) => {
            // 上游把材料拆到 `&nl_colm_material` 等新组后，建例只写 `&nl_colm`，
            // 老算例更没有这些组。缺组时补一个空组再插，否则向导打开第一个 family
            // 开关就会撞上 "this namelist has no group"。`Document::insert` 坚持
            // 不替调用方建组，所以这里显式补。
            doc.ensure_group(g).map_err(|e| format!("{e:#}"))?;
            doc.insert(path, v, g).map_err(|e| format!("{e:#}"))
        }
        None => doc.set(path, v).map_err(|e| format!("{e:#}")),
    }
}

/// schema 按不带下标的名字登记；逐地类的 `DEF_LC_X(lc)` 查 `DEF_LC_X`。
fn schema_name(path: &str) -> &str {
    colm_case::land_cover::override_instance(path).map_or(path, |(name, _)| name)
}

/// 算例级的地类表字段（不带下标）指本站地类。2026-10-21 起 `DEF_LC_X` 是每个地类一格的数组，不带下标在
/// Fortran 里只落到第 1 格，所以写成 `DEF_LC_X(SITE_landtype)`；没有本站地类的算例请在「修改参数」里按地类改。
fn site_class_fields(
    doc: &colm_namelist::Document,
    fields: &[FieldChange],
) -> Result<Vec<FieldChange>, String> {
    fields
        .iter()
        .map(|field| {
            if !colm_case::land_cover::is_class_array(&field.path)
                || colm_case::land_cover::override_instance(&field.path).is_some()
            {
                return Ok(field.clone());
            }
            let class = u8::try_from(integer(doc, "SITE_landtype"))
                .ok()
                .filter(|class| *class >= 1)
                .ok_or_else(|| {
                    format!(
                        "{} 按地类生效，算例没有本站地类（SITE_landtype）；请在「修改参数」的 IGBP/USGS 页里按地类改",
                        field.path
                    )
                })?;
            Ok(FieldChange {
                path: colm_case::land_cover::override_path(&field.path, class),
                value: field.value.clone(),
            })
        })
        .collect()
}

/// 读一批算例的 case.nml。
///
/// **一个读不了就整批失败。** 批量的坏处是"部分成功"——
/// 90 个算例里 3 个没改到，界面上看不出来，而它们会照旧跑一遍旧配置。
fn read_all(dirs: &[String]) -> Result<Vec<(String, String)>, String> {
    dirs.iter()
        .map(|d| {
            let p = std::path::Path::new(d).join("case.nml");
            std::fs::read_to_string(&p)
                .map(|t| (d.clone(), t))
                .map_err(|e| format!("{}: {e}", p.display()))
        })
        .collect()
}

/// 这一批算例里，哪些字段的取值不一致。
///
/// 界面据此在那些行上标出来 —— **不标的话，一个显示着某个值的输入框
/// 其实代表着 90 个不同的值**，而改它会把另外 89 个悄悄抹平。
#[tauri::command]
pub fn varying_fields(dirs: Vec<String>) -> Result<Vec<String>, String> {
    let all = read_all(&dirs)?;
    if all.len() < 2 {
        return Ok(Vec::new());
    }
    let docs: Vec<_> = all
        .iter()
        .map(|(d, t)| {
            colm_namelist::parse(t)
                .map(|doc| (d.clone(), doc))
                .map_err(|e| format!("{d}: {e:#}"))
        })
        .collect::<Result<_, _>>()?;
    // 并集而不是交集：某个算例**没设**某字段，本身就是一种不一致 ——
    // 它跑的是 CoLM 的默认值，而别的算例跑的是写出来的那个。
    let mut names: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for (_, doc) in &docs {
        names.extend(doc.paths());
    }
    let mut out = Vec::new();
    for n in names {
        let first = docs[0].1.get(&n).map(|v| v.to_string());
        if docs
            .iter()
            .any(|(_, d)| d.get(&n).map(|v| v.to_string()) != first)
        {
            out.push(n);
        }
    }
    Ok(out)
}

/// 一次批量写的结果。`text` 是**代表算例**（列表里第一个）改完之后的内容，
/// 界面拿它继续显示 —— 不回传的话前端还得再读一次文件。
#[derive(Debug, serde::Serialize)]
pub struct BatchWrite {
    pub written: usize,
    /// 实际内容发生变化的文件数；0 表示没有写文件、时间戳和结果状态不应改变。
    pub changed: usize,
    pub text: String,
}

/// 向导在新算例里写入的一项运行时初值。
#[derive(Debug, Clone, Deserialize)]
pub struct FieldChange {
    pub path: String,
    pub value: String,
}

/// 一次校验并写入一组字段。任一值无效时，原文件保持不变。
pub(crate) fn apply_fields(dir: &str, fields: &[FieldChange]) -> Result<(), String> {
    let path = std::path::Path::new(dir).join("case.nml");
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut doc = colm_namelist::parse(&text).map_err(|e| format!("{dir}: {e:#}"))?;
    load_isotope_fields(&mut doc, std::path::Path::new(dir))?;
    // 保存时顺手把旧材料字段迁移成 MaterialTransport 的新名字，避免新旧两套并存。
    migrate_legacy_material(&mut doc);
    // 甲烷淹没方案与溶质浓度写进各自的参数文件，不进 case.nml。
    let (param_fields, fields): (Vec<_>, Vec<_>) = fields.iter().cloned().partition(|field| {
        [METHANE_MODE, SOLUTE_INIT_CONC, SOLUTE_PRECIP_CONC]
            .iter()
            .any(|name| field.path.eq_ignore_ascii_case(name))
    });
    let (history, fields): (Vec<_>, Vec<_>) = fields
        .into_iter()
        .partition(|field| field.path.starts_with("DEF_hist_vars%"));
    let param = |name: &str| {
        param_fields
            .iter()
            .find(|field| field.path.eq_ignore_ascii_case(name))
            .map(|field| field.value.as_str())
    };
    for field in fields
        .iter()
        .filter(|field| field.path.eq_ignore_ascii_case("DEF_forcing_namelist"))
    {
        put(&mut doc, &field.path, typed(&field.path, &field.value)?)?;
    }
    load_forcing_fields(&mut doc, std::path::Path::new(dir))?;
    for field in &fields {
        let value = typed(&field.path, &field.value).map_err(|e| format!("{dir}: {e}"))?;
        put(&mut doc, &field.path, value).map_err(|e| format!("{dir}: {e}"))?;
    }
    let staged_history = if history.is_empty() {
        None
    } else {
        Some(stage_history_file(
            &mut doc,
            std::path::Path::new(dir),
            &history,
        )?)
    };
    // Validate the complete edit before touching any file, so a rejected edit changes nothing.
    validate_runtime_contract(&doc, std::path::Path::new(dir), None)
        .map_err(|e| format!("{dir}: {e}"))?;
    validate_changed_fields(&doc, &fields).map_err(|e| format!("{dir}: {e}"))?;
    let mut writes = staged_history.into_iter().collect::<Vec<_>>();
    stage_forcing_fields(
        &mut doc,
        std::path::Path::new(dir),
        &fields,
        &[],
        &mut writes,
    )?;
    stage_isotope_fields(&mut doc, std::path::Path::new(dir), &mut writes)?;
    stage_material_parameters(
        dir,
        &fields,
        param(METHANE_MODE),
        (param(SOLUTE_INIT_CONC), param(SOLUTE_PRECIP_CONC)),
    )?;
    stage_fortran_crop(&mut doc, std::path::Path::new(dir), &mut writes)?;
    // case.nml is the only copy of the configuration: replace it (and its history file)
    // through staged files with backups instead of truncating in place.
    writes.push((path, doc.to_string()));
    write_files_atomic_untracked(&writes).map(|_| ())
}

fn stage_fortran_crop(
    doc: &mut colm_namelist::Document,
    dir: &std::path::Path,
    writes: &mut Vec<(std::path::PathBuf, String)>,
) -> Result<(), String> {
    let Some(colm_namelist::Value::Bool(crop)) = doc.get("DEF_USE_CROP") else {
        return Ok(());
    };
    let crop = *crop;
    let path = dir.join(".colm-desktop.json");
    let staged = writes.iter().position(|(target, _)| target == &path);
    let text = match staged {
        Some(index) => writes[index].1.clone(),
        None => match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(format!("{}: {error}", path.display())),
        },
    };
    let mut record: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    if record["engine"].as_str() != Some("fortran") {
        return Ok(());
    }
    record["crop"] = serde_json::Value::Bool(crop);
    doc.remove("DEF_USE_CROP").map_err(|e| e.to_string())?;
    let text = serde_json::to_string(&record).map_err(|e| e.to_string())?;
    if let Some(index) = staged {
        writes[index].1 = text;
    } else {
        writes.push((path, text));
    }
    Ok(())
}

/// 向导写的材质输运内置参数文件。上游把旧的单张 `@@DEF_MATERIAL_@@PARAM_FILES` 拆成按 family 的
/// 单文件字段（同位素/甲烷/泥沙）与溶质名单；只有当向导点名内置模板时才在算例目录生成它。
/// 已有文件只修改向导明确提交的参数。
fn stage_material_parameters(
    dir: &str,
    fields: &[FieldChange],
    mode: Option<&str>,
    solute: (Option<&str>, Option<&str>),
) -> Result<(), String> {
    let file = |key: &str| {
        fields
            .iter()
            .find(|field| field.path.eq_ignore_ascii_case(key))
            .map(|field| field.value.trim_matches(['\'', '"']).trim().to_string())
            .filter(|value| !is_null_file(value))
    };
    let methane = file("DEF_METHANE_PARAM_FILE");
    let isotope = file("DEF_ISOTOPE_PARAM_FILE");
    let sediment = file("DEF_SEDIMENT_PARAM_FILE");
    let solutes = fields
        .iter()
        .find(|field| field.path.eq_ignore_ascii_case("DEF_SOLUTE_PARAM_FILES"))
        .map(|field| {
            colm_namelist::material_files::param_file_paths(field.value.trim_matches(['\'', '"']))
        })
        .transpose()
        .map_err(|e| format!("DEF_SOLUTE_PARAM_FILES：{e:#}"))?
        .unwrap_or_default();
    if methane.as_deref() == Some("standard_methane_parameter.nml") {
        stage_methane_parameter(dir, mode)?;
    }
    // 上游从 MaterialTransport 起就有 Cl/NH4/NO3 三份标准溶质参数文件；逐个按模板落盘。
    // 单溶质算例保留“浓度字段写进该文件”的旧语义；多溶质时各文件用自己的模板默认值
    // （单个 init_conc/precip_default_conc 无法同时表达多种溶质），用户可在过程参数里分别改。
    let solute_templates: Vec<_> = solutes
        .iter()
        .filter_map(|file| {
            STANDARD_PARAM_TEMPLATES
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(file.trim()))
                .filter(|(name, _)| is_solute_template(name))
        })
        .collect();
    let single_solute = solutes.len() == 1;
    for (name, text) in &solute_templates {
        stage_solute_parameter(
            dir,
            name,
            text,
            if single_solute { solute } else { (None, None) },
        )?;
    }
    if sediment.as_deref() == Some("standard_sediment_parameter.nml") {
        let path = std::path::Path::new(dir).join("standard_sediment_parameter.nml");
        stage_material_parameter_file(
            &path,
            include_str!("../../../vendor/CoLM202X/run/standard_sediment_parameter.nml"),
            &[],
        )?;
    }
    if isotope.as_deref() == Some("standard_isotope_parameter.nml") {
        let fractionation = fields.iter().any(|field| {
            field.path.eq_ignore_ascii_case("DEF_ISO_USE_FRACTIONATION")
                && field.value.trim().eq_ignore_ascii_case(".true.")
        });
        let text = isotope_parameter_text(
            include_str!("../../../vendor/CoLM202X/run/standard_isotope_parameter.nml"),
            fractionation,
        )?;
        let path = std::path::Path::new(dir).join("standard_isotope_parameter.nml");
        stage_material_parameter_file(&path, &text, &[])?;
    }
    Ok(())
}

/// 新算例的预览目录里生成过内置参数文件；把它们随 case.nml 一起提交到源算例目录
/// （源目录已有同名普通文件时不覆盖）。
fn stage_case_material_parameters(
    dir: &str,
    context: &str,
    fields: &[FieldChange],
) -> Result<Vec<(std::path::PathBuf, String)>, String> {
    let mut selected = Vec::new();
    for key in [
        "DEF_ISOTOPE_PARAM_FILE",
        "DEF_METHANE_PARAM_FILE",
        "DEF_SEDIMENT_PARAM_FILE",
    ] {
        if let Some(field) = fields
            .iter()
            .find(|field| field.path.eq_ignore_ascii_case(key))
        {
            let file = field.value.trim_matches(['\'', '"']).trim().to_string();
            if !is_null_file(&file) {
                selected.push(file);
            }
        }
    }
    if let Some(field) = fields
        .iter()
        .find(|field| field.path.eq_ignore_ascii_case("DEF_SOLUTE_PARAM_FILES"))
    {
        selected.extend(
            colm_namelist::material_files::param_file_paths(field.value.trim_matches(['\'', '"']))
                .map_err(|e| e.to_string())?
                .into_iter()
                .map(|file| file.trim().to_string()),
        );
    }
    let mut pending = Vec::new();
    for file in selected {
        if !matches!(
            file.as_str(),
            "standard_methane_parameter.nml"
                | "standard_sediment_parameter.nml"
                | "standard_isotope_parameter.nml"
                | "standard_chloride_parameter.nml"
                | "standard_nh4_parameter.nml"
                | "standard_no3_parameter.nml"
        ) {
            continue;
        }
        let path = std::path::Path::new(dir).join(&file);
        match std::fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_file() => continue,
            Ok(_) => return Err(format!("{}: 材质参数目标必须是普通文件", path.display())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("{}: {error}", path.display())),
        }
        let mut text = std::fs::read_to_string(std::path::Path::new(context).join(&file)).map_err(
            |error| format!("Selected model has no trusted template for {file}: {error}"),
        )?;
        if file == "standard_isotope_parameter.nml" {
            let fractionation = if let Some(field) = fields
                .iter()
                .find(|field| field.path.eq_ignore_ascii_case("DEF_ISO_USE_FRACTIONATION"))
            {
                matches!(
                    typed(&field.path, &field.value)?,
                    colm_namelist::Value::Bool(true)
                )
            } else {
                let parameters = colm_namelist::parse(&text).map_err(|error| error.to_string())?;
                logical(&parameters, "DEF_ISO_USE_FRACTIONATION")
            };
            text = isotope_parameter_text(&text, fractionation)?;
        }
        pending.push((path, text));
    }
    Ok(pending)
}

pub(crate) fn material_parameter_template(file: &str) -> Option<&'static str> {
    match file {
        "standard_methane_parameter.nml" => Some(include_str!(
            "../../../vendor/CoLM202X/run/standard_methane_parameter.nml"
        )),
        "standard_sediment_parameter.nml" => Some(include_str!(
            "../../../vendor/CoLM202X/run/standard_sediment_parameter.nml"
        )),
        "standard_isotope_parameter.nml" => Some(include_str!(
            "../../../vendor/CoLM202X/run/standard_isotope_parameter.nml"
        )),
        "standard_chloride_parameter.nml" => Some(include_str!(
            "../../../vendor/CoLM202X/run/standard_chloride_parameter.nml"
        )),
        "standard_nh4_parameter.nml" => Some(include_str!(
            "../../../vendor/CoLM202X/run/standard_nh4_parameter.nml"
        )),
        "standard_no3_parameter.nml" => Some(include_str!(
            "../../../vendor/CoLM202X/run/standard_no3_parameter.nml"
        )),
        _ => None,
    }
}

fn case_save_input_snapshot(
    dirs: &[String],
    fields: &[FieldChange],
) -> Result<Vec<(std::path::PathBuf, Vec<u8>)>, String> {
    let mut snapshot = Vec::new();
    for (dir, text) in read_all(dirs)? {
        let metadata = std::path::Path::new(&dir).join(colm_model::CASE_DATA_FILE);
        match std::fs::read(&metadata) {
            Ok(bytes) => snapshot.push((metadata, bytes)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.to_string()),
        }
        let mut doc = colm_namelist::parse(&text).map_err(|e| e.to_string())?;
        let mut files = vec![character(&doc, "DEF_forcing_namelist")];
        for field in fields
            .iter()
            .filter(|field| field.path.eq_ignore_ascii_case("DEF_forcing_namelist"))
        {
            if let colm_namelist::Value::Str(file) = typed(&field.path, &field.value)? {
                files.push(file);
            }
        }
        for file in files.into_iter().filter(|file| !is_null_file(file)) {
            put(
                &mut doc,
                "DEF_forcing_namelist",
                colm_namelist::Value::Str(file),
            )?;
            let path = case_forcing::forcing_path(std::path::Path::new(&dir), &doc)?;
            match std::fs::read(&path) {
                Ok(bytes) => snapshot.push((path, bytes)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.to_string()),
            }
        }
    }
    Ok(snapshot)
}

fn is_forcing_field(key: &str) -> bool {
    colm_schema::find(key.split('(').next().unwrap_or(key)).and_then(|field| field.group)
        == Some("nl_colm_forcing")
}

pub(crate) fn load_forcing_fields(
    doc: &mut colm_namelist::Document,
    dir: &std::path::Path,
) -> Result<(), String> {
    load_forcing_fields_checked(doc, dir, true)
}

fn load_forcing_fields_checked(
    doc: &mut colm_namelist::Document,
    dir: &std::path::Path,
    allow_missing: bool,
) -> Result<(), String> {
    for key in doc.paths() {
        if is_forcing_field(&key) {
            doc.remove(&key).map_err(|e| e.to_string())?;
        }
    }
    let file = character(doc, "DEF_forcing_namelist");
    if is_null_file(&file) {
        return Ok(());
    }
    let path = case_forcing::forcing_path(dir, doc)?;
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if allow_missing && e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let forcing = colm_namelist::parse(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    for key in forcing.paths() {
        if is_forcing_field(&key) {
            put(doc, &key, forcing.get(&key).unwrap().clone())?;
        }
    }
    Ok(())
}

fn forcing_target(
    dir: &std::path::Path,
    source: &std::path::Path,
) -> Result<(std::path::PathBuf, bool), String> {
    let root = dir.canonicalize().map_err(|e| e.to_string())?;
    let resolved = source
        .canonicalize()
        .map_err(|e| format!("{}: {e}", source.display()))?;
    let owned = resolved.starts_with(&root)
        && std::fs::symlink_metadata(source)
            .map_err(|e| e.to_string())?
            .file_type()
            .is_file();
    let target = if owned {
        source.to_path_buf()
    } else {
        dir.join("forcing.nml")
    };
    match std::fs::symlink_metadata(&target) {
        Ok(metadata) if !metadata.file_type().is_file() => {
            return Err(
                "强迫头文件目标必须是普通文件 / Forcing target must be a regular file".into(),
            )
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.to_string()),
    }
    Ok((target, owned))
}

fn stage_forcing_fields(
    doc: &mut colm_namelist::Document,
    dir: &std::path::Path,
    fields: &[FieldChange],
    remove: &[String],
    pending: &mut Vec<(std::path::PathBuf, String)>,
) -> Result<(), String> {
    let changed = fields
        .iter()
        .filter(|field| is_forcing_field(&field.path))
        .collect::<Vec<_>>();
    let removed = remove
        .iter()
        .filter(|key| is_forcing_field(key))
        .collect::<Vec<_>>();
    for key in doc.paths() {
        if is_forcing_field(&key) {
            doc.remove(&key).map_err(|e| e.to_string())?;
        }
    }
    if changed.is_empty() && removed.is_empty() {
        return Ok(());
    }
    let file = character(doc, "DEF_forcing_namelist");
    if is_null_file(&file) {
        return Err("请先指定强迫头文件 / Forcing fields require DEF_forcing_namelist".into());
    }
    let source = case_forcing::forcing_path(dir, doc)?;
    let (target, owned) = forcing_target(dir, &source)?;
    let existing = pending.iter().position(|(path, _)| path == &target);
    let text = match existing {
        Some(i) => pending[i].1.clone(),
        None => std::fs::read_to_string(&source).map_err(|e| e.to_string())?,
    };
    let mut forcing = colm_namelist::parse(&text).map_err(|e| e.to_string())?;
    for field in changed {
        let value = typed(&field.path, &field.value)?;
        if matches!(value, colm_namelist::Value::List(_)) {
            // A complete replacement also supersedes explicit indexed overrides.
            for key in forcing.paths() {
                if key.contains('(')
                    && key
                        .split('(')
                        .next()
                        .is_some_and(|name| name.eq_ignore_ascii_case(&field.path))
                {
                    forcing.remove(&key).map_err(|e| e.to_string())?;
                }
            }
        }
        put(&mut forcing, &field.path, value)?;
    }
    for key in removed {
        forcing.remove(key).map_err(|e| e.to_string())?;
    }
    if !owned {
        put(
            doc,
            "DEF_forcing_namelist",
            colm_namelist::Value::Str("forcing.nml".into()),
        )?;
    }
    let staged = (target, forcing.to_string());
    if let Some(i) = existing {
        pending[i] = staged;
    } else {
        pending.push(staged);
    }
    Ok(())
}

pub(crate) fn load_isotope_fields(
    doc: &mut colm_namelist::Document,
    dir: &std::path::Path,
) -> Result<(), String> {
    let file = character(doc, "DEF_ISOTOPE_PARAM_FILE");
    if is_null_file(&file) {
        return Ok(());
    }
    let path = dir.join(file.trim());
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    let parameters = colm_namelist::parse(&text).map_err(|error| error.to_string())?;
    for key in parameters.paths() {
        if colm_schema::find(&key).and_then(|field| field.group)
            == Some("nl_colm_isotope_parameter")
        {
            put(doc, &key, parameters.get(&key).unwrap().clone())?;
        }
    }
    Ok(())
}

/// Both engines read these fields from the isotope parameter file. Commit it with case.nml.
fn stage_isotope_fields(
    doc: &mut colm_namelist::Document,
    dir: &std::path::Path,
    pending: &mut Vec<(std::path::PathBuf, String)>,
) -> Result<(), String> {
    let fields: Vec<_> = doc
        .paths()
        .into_iter()
        .filter(|key| {
            colm_schema::find(key).and_then(|field| field.group)
                == Some("nl_colm_isotope_parameter")
        })
        .collect();
    if fields.is_empty() {
        return Ok(());
    }
    let file = character(doc, "DEF_ISOTOPE_PARAM_FILE");
    if is_null_file(&file) {
        // Turning off the family removes its case-only projection without touching the old file.
        for key in fields {
            doc.remove(&key).map_err(|error| error.to_string())?;
        }
        return Ok(());
    }
    let path = dir.join(file.trim());
    // Shared parameter sources may be read, but editing requires a case-owned file.
    let resolved = if path.exists() {
        path.canonicalize()
    } else {
        path.parent()
            .ok_or_else(|| "isotope parameter path has no parent".to_string())?
            .canonicalize()
            .map(|parent| parent.join(path.file_name().unwrap_or_default()))
    }
    .map_err(|error| format!("{}: {error}", path.display()))?;
    let case = dir.canonicalize().map_err(|error| error.to_string())?;
    if !resolved.starts_with(&case) {
        let text = std::fs::read_to_string(&resolved)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        let parameters = colm_namelist::parse(&text).map_err(|error| error.to_string())?;
        if fields.iter().any(|key| doc.get(key) != parameters.get(key)) {
            return Err(format!(
                "Isotope parameter file is outside the case directory (read-only): {}. Copy it into the case and update DEF_ISOTOPE_PARAM_FILE before editing.",
                path.display()
            ));
        }
        // Unchanged projections do not turn an unrelated case edit into a shared-file write.
        for key in fields {
            doc.remove(&key).map_err(|error| error.to_string())?;
        }
        return Ok(());
    }
    let existing = pending.iter().position(|(candidate, _)| candidate == &path);
    let text = if let Some(index) = existing {
        pending[index].1.clone()
    } else {
        match std::fs::symlink_metadata(&path) {
            Ok(metadata) if !metadata.file_type().is_file() => {
                return Err(format!(
                    "{}: isotope parameters must be a regular file",
                    path.display()
                ));
            }
            Ok(_) => std::fs::read_to_string(&path).map_err(|error| error.to_string())?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let template = material_parameter_template(file.trim()).ok_or_else(|| {
                    format!("{}: isotope parameter file is missing", path.display())
                })?;
                isotope_parameter_text(
                    template,
                    matches!(
                        doc.get("DEF_ISO_USE_FRACTIONATION"),
                        Some(colm_namelist::Value::Bool(true))
                    ),
                )?
            }
            Err(error) => return Err(error.to_string()),
        }
    };
    let mut parameters = colm_namelist::parse(&text).map_err(|error| error.to_string())?;
    for key in fields {
        let value = doc
            .get(&key)
            .cloned()
            .ok_or_else(|| format!("missing isotope field {key}"))?;
        put(&mut parameters, &key, value)?;
        doc.remove(&key).map_err(|error| error.to_string())?;
    }
    let staged = (path, parameters.to_string());
    if let Some(index) = existing {
        pending[index] = staged;
    } else {
        pending.push(staged);
    }
    Ok(())
}

fn stage_material_parameter_file(
    path: &std::path::Path,
    text: &str,
    changed_fields: &[&str],
) -> Result<(), String> {
    use std::io::Write as _;
    // Exclusive creation also protects a user file or symlink appearing during staging.
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
    {
        Ok(mut file) => file
            .write_all(text.as_bytes())
            .map_err(|e| format!("{}: {e}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            let metadata =
                std::fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
            if !metadata.file_type().is_file() {
                return Err(format!(
                    "{}: 物质参数目标必须是普通文件，不能是符号链接或目录",
                    path.display()
                ));
            }
            if changed_fields.is_empty() {
                return Ok(());
            }
            let original =
                std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
            let mut doc = colm_namelist::parse(&original)
                .map_err(|e| format!("{}: {e:#}", path.display()))?;
            let generated =
                colm_namelist::parse(text).map_err(|e| format!("内置物质参数模板：{e:#}"))?;
            for name in changed_fields {
                let value = generated
                    .get(name)
                    .ok_or_else(|| format!("内置物质参数模板缺少 {name}"))?;
                doc.set(name, value.clone())
                    .map_err(|e| format!("{}: {e:#}", path.display()))?;
            }
            write_files_atomic_untracked(&[(path.to_path_buf(), doc.to_string())]).map(|_| ())
        }
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

/// 同位素参数文件。分馏要读 IsoGSM 的同位素降水与水汽，上游模板里每个物种一组
/// `&nl_colm_mt_forcing`，原样保留；不分馏时把这些组全部删掉——两个引擎遇到没有强迫组
/// 的文件都按"没有同位素强迫"处理，降水与水汽取 `init_delta` 对应的缺省比值。
/// 替换进去的说明里不能再出现那一组的组名，否则会被当成这一组还在。
fn isotope_parameter_text(template: &str, fractionation: bool) -> Result<String, String> {
    const GROUP: &str = "&nl_colm_mt_forcing";
    if fractionation {
        return Ok(template.to_string());
    }
    // 强迫组总在文件尾部，且一个物种一组；从第一组起整段删掉即可。
    let Some(start) = template.to_ascii_lowercase().find(GROUP) else {
        return Ok(template.to_string());
    };
    let kept = template[..start].trim_end();
    Ok(format!(
        "{kept}\n! 不分馏：已去掉同位素强迫组（IsoGSM 同位素降水与水汽），降水与水汽取缺省比值。\n"
    ))
}

/// 内置溶质参数文件模板（Cl / NH4 / NO3）的判定；后两份是上游 MaterialTransport 的
/// BGC 氮淋溶载体（NH4/NO3），模板与 Cl 的字段集合相同。
fn is_solute_template(file: &str) -> bool {
    matches!(
        file,
        "standard_chloride_parameter.nml"
            | "standard_nh4_parameter.nml"
            | "standard_no3_parameter.nml"
    )
}

/// 溶质参数文件：上游模板的初始浓度与降水浓度都是缺省值（保守输运），换成向导填的值。
/// 没给的保持模板值；浓度必须是非负有限数（kg 溶质 / kg 水）。
fn stage_solute_parameter(
    dir: &str,
    file: &str,
    template: &str,
    (init, precip): (Option<&str>, Option<&str>),
) -> Result<(), String> {
    let mut doc = colm_namelist::parse(template).map_err(|e| format!("内置溶质参数模板：{e:#}"))?;
    for (name, value) in [(SOLUTE_INIT_CONC, init), (SOLUTE_PRECIP_CONC, precip)] {
        let Some(value) = value else { continue };
        let number: f64 = value
            .trim()
            .replace(['d', 'D'], "e")
            .parse()
            .map_err(|_| format!("{name} 不是数：{value}"))?;
        if !number.is_finite() || number < 0.0 {
            return Err(format!("{name} 必须是非负有限数（kg/kg），当前是 {value}"));
        }
        doc.set(
            name,
            colm_namelist::Value::Real {
                text: value.trim().to_string(),
            },
        )
        .map_err(|e| format!("内置溶质参数模板：{e:#}"))?;
    }
    let path = std::path::Path::new(dir).join(file);
    let changed_fields = [(SOLUTE_INIT_CONC, init), (SOLUTE_PRECIP_CONC, precip)]
        .into_iter()
        .filter_map(|(name, value)| value.map(|_| name))
        .collect::<Vec<_>>();
    stage_material_parameter_file(&path, &doc.to_string(), &changed_fields)
}

/// 甲烷参数文件：淹没方案取向导所选，关掉稻田与空间 pH（分别要 CROP 稻田与预处理生成的 pH 数据）。
fn stage_methane_parameter(dir: &str, mode: Option<&str>) -> Result<(), String> {
    let changed_fields = if mode.is_some() {
        &[METHANE_MODE][..]
    } else {
        &[]
    };
    let mode = mode
        .unwrap_or("wetwat")
        .trim()
        .trim_matches(['\'', '"'])
        .to_ascii_lowercase();
    if methane_mode_facts(&mode).is_none() {
        return Err(format!("未知的甲烷淹没方案 {mode}"));
    }
    let mode_line = format!("DEF_METHANE%inundation_mode  = '{mode}'");
    let mut text =
        include_str!("../../../vendor/CoLM202X/run/standard_methane_parameter.nml").to_string();
    for (from, to) in [
        (
            "DEF_METHANE%inundation_mode  = 'hybrid'",
            mode_line.as_str(),
        ),
        (
            "DEF_METHANE%enable_rice_paddy = .true.",
            "DEF_METHANE%enable_rice_paddy = .false.",
        ),
        (
            "DEF_METHANE%use_spatial_ph   = .true.",
            "DEF_METHANE%use_spatial_ph   = .false.",
        ),
    ] {
        if text.matches(from).count() != 1 {
            return Err(format!("内置 CH4 参数模板缺少唯一设置：{from}"));
        }
        text = text.replacen(from, to, 1);
    }
    let path = std::path::Path::new(dir).join("standard_methane_parameter.nml");
    stage_material_parameter_file(&path, &text, changed_fields)
}

/// 把一个字段写进这一批算例的每一份 case.nml。
///
/// **先全改完再落盘。** 中途出错就一份都不写 —— 半批配置好的算例
/// 与整批配置好的在界面上长得一样，而它们跑出来的东西不一样。
#[tauri::command]
pub async fn set_field_batch(
    dirs: Vec<String>,
    path: String,
    value: String,
    kernel_dir: Option<String>,
) -> Result<BatchWrite, String> {
    set_fields_batch(dirs, vec![FieldChange { path, value }], kernel_dir).await
}

/// 删除一个 case.nml 显式覆盖。恢复内置值必须走删除语义，不能把当前默认值
/// 固化回文件；任一目标校验失败时整批保持不变。
#[tauri::command]
pub async fn reset_field_batch(
    dirs: Vec<String>,
    path: String,
    kernel_dir: Option<String>,
) -> Result<BatchWrite, String> {
    tauri::async_runtime::spawn_blocking(move || reset_field(dirs, path, kernel_dir))
        .await
        .map_err(|error| error.to_string())?
}

fn reset_field(
    dirs: Vec<String>,
    path: String,
    kernel_dir: Option<String>,
) -> Result<BatchWrite, String> {
    let field = colm_schema::find(&path).ok_or_else(|| format!("未知字段：{path}"))?;
    if field.group.is_none() {
        return Err(format!("{path} 是只读派生字段，不能重置"));
    }
    if dirs.is_empty() {
        return Err("没有选择要重置的算例".into());
    }
    if is_forcing_field(&path) {
        return set_fields_with_forcing(dirs, Vec::new(), &[path], kernel_dir, None, None);
    }
    let kernel = kernel_facts(kernel_dir.as_deref())?;
    let all = read_all(&dirs)?;
    let mut done = Vec::with_capacity(all.len());
    let mut files = Vec::new();
    for (dir, text) in all {
        let mut doc = colm_namelist::parse(&text).map_err(|e| format!("{dir}: {e:#}"))?;
        if path.to_ascii_lowercase().starts_with("def_hist_vars%") {
            let (target, header) = stage_history_file(&mut doc, std::path::Path::new(&dir), &[])?;
            let mut history = colm_namelist::parse(&header).map_err(|e| e.to_string())?;
            if history.remove(&path).map_err(|e| e.to_string())? {
                files.push((target, history.to_string()));
            } else {
                doc = colm_namelist::parse(&text).map_err(|e| e.to_string())?;
            }
        } else {
            doc.remove(&path).map_err(|e| format!("{dir}: {e:#}"))?;
        }
        validate_runtime_contract(&doc, std::path::Path::new(&dir), kernel)
            .map_err(|e| format!("{dir}: {e}"))?;
        if let Some(metadata) = colm_model::case_data_with_field_edits(
            std::path::Path::new(&dir),
            &[],
            std::slice::from_ref(&path),
        )
        .map_err(|e| e.to_string())?
        {
            files.push((
                std::path::Path::new(&dir).join(colm_model::CASE_DATA_FILE),
                serde_json::to_string_pretty(&metadata).map_err(|e| e.to_string())?,
            ));
        }
        done.push((dir, doc.to_string()));
    }
    if files.is_empty() {
        return write_all(&done);
    }
    files.extend(
        done.iter()
            .map(|(dir, text)| (std::path::Path::new(dir).join("case.nml"), text.clone())),
    );
    let changed = write_files_atomic(&files)?;
    Ok(BatchWrite {
        written: done.len(),
        changed,
        text: done
            .first()
            .map(|(_, text)| text.clone())
            .unwrap_or_default(),
    })
}

/// 把一组有关联的字段原子地写进整批算例。
///
/// 用于“启用初始场并选择文件”和互斥开关：不能先把父开关写成 true，再因
/// 路径或另一开关写入失败而留下半套配置。
#[tauri::command]
pub async fn set_fields_batch(
    dirs: Vec<String>,
    fields: Vec<FieldChange>,
    kernel_dir: Option<String>,
) -> Result<BatchWrite, String> {
    tauri::async_runtime::spawn_blocking(move || {
        set_fields_with_context(dirs, fields, kernel_dir, None)
    })
    .await
    .map_err(|error| error.to_string())?
}

fn set_fields_with_context(
    dirs: Vec<String>,
    fields: Vec<FieldChange>,
    kernel_dir: Option<String>,
    contexts: Option<&[String]>,
) -> Result<BatchWrite, String> {
    set_fields_with_changes(dirs, fields, &[], kernel_dir, contexts)
}

fn set_fields_with_changes(
    dirs: Vec<String>,
    fields: Vec<FieldChange>,
    remove_fields: &[String],
    kernel_dir: Option<String>,
    contexts: Option<&[String]>,
) -> Result<BatchWrite, String> {
    set_fields_with_forcing(dirs, fields, remove_fields, kernel_dir, contexts, None)
}

pub(crate) fn set_fields_with_forcing(
    dirs: Vec<String>,
    fields: Vec<FieldChange>,
    remove_fields: &[String],
    kernel_dir: Option<String>,
    contexts: Option<&[String]>,
    forcing: Option<&case_forcing::Prepared>,
) -> Result<BatchWrite, String> {
    if fields.is_empty() && remove_fields.is_empty() && forcing.is_none() {
        return Err("没有要保存的字段".into());
    }
    let kernel = kernel_facts(kernel_dir.as_deref())?;
    // 输出变量开关不在 case.nml：上游与 `colm-rs` 都只从 `DEF_HIST_vars_namelist` 指的文件里读
    // `&nl_colm_history`。写到 case.nml 里既插不进去（没有这个组），插进去了也没人读。
    let (history, fields): (Vec<_>, Vec<_>) = fields
        .into_iter()
        .partition(|field| field.path.starts_with("DEF_hist_vars%"));
    let all = read_all(&dirs)?;
    let mut done: Vec<(String, String)> = Vec::with_capacity(all.len());
    let mut extra: Vec<(std::path::PathBuf, String)> = Vec::new();
    if let Some(forcing) = forcing {
        forcing.unchanged()?;
        extra.push((forcing.path.clone(), forcing.text.clone()));
    }
    for (index, (d, text)) in all.into_iter().enumerate() {
        let mut doc = colm_namelist::parse(&text).map_err(|e| format!("{d}: {e:#}"))?;
        load_isotope_fields(&mut doc, std::path::Path::new(&d))?;
        migrate_legacy_material(&mut doc);
        let fields = site_class_fields(&doc, &fields).map_err(|e| format!("{d}: {e}"))?;
        for field in fields
            .iter()
            .filter(|field| field.path.eq_ignore_ascii_case("DEF_forcing_namelist"))
        {
            put(&mut doc, &field.path, typed(&field.path, &field.value)?)?;
        }
        load_forcing_fields(&mut doc, std::path::Path::new(&d))?;
        if let Some(forcing) = forcing {
            let staged = colm_namelist::parse(&forcing.text).map_err(|e| e.to_string())?;
            for key in doc.paths() {
                if is_forcing_field(&key) {
                    doc.remove(&key).map_err(|e| e.to_string())?;
                }
            }
            for key in staged.paths() {
                if is_forcing_field(&key) {
                    put(&mut doc, &key, staged.get(&key).unwrap().clone())?;
                }
            }
        }
        for field in &fields {
            let value = typed(&field.path, &field.value)?;
            put(&mut doc, &field.path, value).map_err(|e| format!("{d}: {e}"))?;
        }
        for key in remove_fields {
            // 材质参数文件字段有默认占位（'null'），删项时写成空串而不是从 namelist 组里移除，
            // 否则下一次读取会退回模板默认路径。
            if is_removable_placeholder(key) {
                put(&mut doc, key, colm_namelist::Value::Str(String::new()))?;
            } else {
                doc.remove(key).map_err(|e| format!("{d}: {e}"))?;
            }
        }
        if fields
            .iter()
            .any(|field| field.path.eq_ignore_ascii_case("DEF_SUBGRID_SCHEME"))
        {
            let scheme = character(&doc, "DEF_SUBGRID_SCHEME").to_ascii_uppercase();
            if matches!(scheme.as_str(), "IGBP" | "USGS") {
                extra.push(crate::project::stage_case_classification(
                    std::path::Path::new(&d),
                    &scheme,
                )?);
            }
        }
        if !history.is_empty() {
            extra.push(stage_history_file(
                &mut doc,
                std::path::Path::new(&d),
                &history,
            )?);
        }
        if let Some(reference) = forcing.and_then(|forcing| forcing.reference.as_ref()) {
            put(
                &mut doc,
                "DEF_forcing_namelist",
                colm_namelist::Value::Str(reference.clone()),
            )?;
        }
        let effective;
        let validation = if let Some(contexts) = contexts {
            let context = contexts
                .get(index)
                .ok_or("missing model validation context")?;
            extra.extend(stage_case_material_parameters(&d, context, &fields)?);
            let text = std::fs::read_to_string(std::path::Path::new(context).join("case.nml"))
                .map_err(|e| e.to_string())?;
            let mut overlay = colm_namelist::parse(&text).map_err(|e| e.to_string())?;
            load_isotope_fields(&mut overlay, std::path::Path::new(context))?;
            load_forcing_fields(&mut overlay, std::path::Path::new(context))?;
            for field in &fields {
                // The candidate preview already resolves aliases to the selected frozen assets.
                if is_removable_placeholder(&field.path) {
                    continue;
                }
                put(&mut overlay, &field.path, typed(&field.path, &field.value)?)
                    .map_err(|e| e.to_string())?;
            }
            for key in remove_fields {
                if is_removable_placeholder(key) {
                    put(&mut overlay, key, colm_namelist::Value::Str(String::new()))?;
                } else {
                    overlay.remove(key).map_err(|e| format!("{d}: {e}"))?;
                }
            }
            effective = overlay;
            &effective
        } else {
            &doc
        };
        // Model process files belong to the preview; newly edited data paths belong to the source.
        let model_dir = contexts.and_then(|dirs| dirs.get(index)).unwrap_or(&d);
        refuse_disabled_site_crop(validation, std::path::Path::new(&d), &fields)
            .map_err(|e| format!("{d}: {e}"))?;
        validate_runtime_contract_at(
            validation,
            std::path::Path::new(&d),
            std::path::Path::new(model_dir),
            kernel,
        )
        .map_err(|e| format!("{d}: {e}"))?;
        validate_changed_fields(validation, &fields).map_err(|e| format!("{d}: {e}"))?;
        stage_forcing_fields(
            &mut doc,
            std::path::Path::new(&d),
            &fields,
            remove_fields,
            &mut extra,
        )?;
        stage_isotope_fields(&mut doc, std::path::Path::new(&d), &mut extra)?;
        let edited_fields = fields
            .iter()
            .map(|field| field.path.clone())
            .collect::<Vec<_>>();
        if let Some(metadata) = colm_model::case_data_with_field_edits(
            std::path::Path::new(&d),
            &edited_fields,
            remove_fields,
        )
        .map_err(|e| e.to_string())?
        {
            extra.push((
                std::path::Path::new(&d).join(colm_model::CASE_DATA_FILE),
                serde_json::to_string_pretty(&metadata).map_err(|e| e.to_string())?,
            ));
        }
        stage_fortran_crop(&mut doc, std::path::Path::new(&d), &mut extra)?;
        done.push((d, doc.to_string()));
    }
    if extra.is_empty() {
        return write_all(&done);
    }
    let case_files = done
        .iter()
        .map(|(dir, text)| (std::path::Path::new(dir).join("case.nml"), text.clone()));
    let files: Vec<_> = if let Some(forcing) = forcing {
        forcing.unchanged()?;
        // Publish the forcing header before case.nml can reference it or enable CBL.
        extra.into_iter().chain(case_files).collect()
    } else {
        case_files.chain(extra).collect()
    };
    let changed = write_files_atomic(&files)?;
    Ok(BatchWrite {
        written: done.len(),
        changed,
        text: done
            .first()
            .map(|(_, text)| text.clone())
            .unwrap_or_default(),
    })
}

/// 输出变量文件：`DEF_HIST_vars_namelist` 已经指向一个文件就用它，否则在算例目录建
/// `history.nml` 并让 case.nml 指过去（相对路径按算例目录解析，两个引擎都在算例目录里跑）。
pub(crate) const HISTORY_FILE: &str = "history.nml";

fn history_file(
    doc: &colm_namelist::Document,
    case_dir: &std::path::Path,
) -> Option<std::path::PathBuf> {
    let name = character(doc, "DEF_HIST_vars_namelist");
    let name = name.trim();
    if name.is_empty() || name.eq_ignore_ascii_case("null") {
        return None;
    }
    let path = std::path::Path::new(name);
    Some(if path.is_absolute() {
        path.to_path_buf()
    } else {
        case_dir.join(path)
    })
}

fn stage_history_file(
    doc: &mut colm_namelist::Document,
    case_dir: &std::path::Path,
    changes: &[FieldChange],
) -> Result<(std::path::PathBuf, String), String> {
    let local = case_dir.join(HISTORY_FILE);
    let (path, external) = match history_file(doc, case_dir) {
        Some(path) if inside_case(&path, case_dir) => (path, None),
        found => {
            put(
                doc,
                "DEF_HIST_vars_namelist",
                colm_namelist::Value::Str(HISTORY_FILE.into()),
            )
            .map_err(|e| format!("{}: {e}", case_dir.display()))?;
            (local, found)
        }
    };
    // Staging must not touch the filesystem until validation and the running-case
    // guard have succeeded. The atomic writer also handles newly created files.
    let case_root = case_dir.canonicalize().map_err(|e| e.to_string())?;
    let parent = path
        .parent()
        .ok_or("missing history directory")?
        .canonicalize()
        .map_err(|e| e.to_string())?;
    if !parent.starts_with(&case_root) {
        return Err(format!("history path escapes the case: {}", path.display()));
    }
    let read = |path: &std::path::Path| -> Result<Option<String>, String> {
        match path.symlink_metadata() {
            Ok(meta) if !meta.is_file() => Err(format!(
                "history path must be a regular file: {}",
                path.display()
            )),
            Ok(_) => std::fs::read_to_string(path)
                .map(Some)
                .map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    };
    let text = match read(&path)? {
        Some(text) => text,
        None => external
            .as_deref()
            .map(read)
            .transpose()?
            .flatten()
            .unwrap_or_else(|| "&nl_colm_history\n/\n".into()),
    };
    let mut history =
        colm_namelist::parse(&text).map_err(|e| format!("{}: {e:#}", path.display()))?;
    for change in changes {
        let value = typed(&change.path, &change.value)?;
        history
            .insert(&change.path, value, "nl_colm_history")
            .map_err(|e| format!("{}: {e:#}", path.display()))?;
    }
    Ok((path, history.to_string()))
}

/// Whether `path` stays inside `case_dir` (no `..` step, and absolute paths under the case).
fn inside_case(path: &std::path::Path, case_dir: &std::path::Path) -> bool {
    if path
        .components()
        .any(|part| matches!(part, std::path::Component::ParentDir))
    {
        return false;
    }
    // Aliases such as /var → /private/var: compare the resolved parent directories.
    match (
        path.parent().and_then(|parent| parent.canonicalize().ok()),
        case_dir.canonicalize(),
    ) {
        (Some(parent), Ok(case)) => parent.starts_with(case),
        _ => false,
    }
}

/// 输出变量文件里显式设了的开关（`DEF_hist_vars%X` → 值）。
pub(crate) fn history_overrides(
    doc: &colm_namelist::Document,
    case_dir: &std::path::Path,
) -> std::collections::BTreeMap<String, bool> {
    let Some(path) = history_file(doc, case_dir) else {
        return Default::default();
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return Default::default();
    };
    let Ok(history) = colm_namelist::parse(&text) else {
        return Default::default();
    };
    history
        .paths()
        .into_iter()
        .filter(|path| path.starts_with("DEF_hist_vars%"))
        .filter_map(|path| match history.get(&path) {
            Some(colm_namelist::Value::Bool(on)) => Some((path, *on)),
            _ => None,
        })
        .collect()
}

pub(crate) fn write_all(done: &[(String, String)]) -> Result<BatchWrite, String> {
    let files = done
        .iter()
        .map(|(dir, text)| (std::path::Path::new(dir).join("case.nml"), text.clone()))
        .collect::<Vec<_>>();
    let changed = write_files_atomic(&files)?;
    Ok(BatchWrite {
        written: done.len(),
        changed,
        text: done
            .first()
            .map(|(_, text)| text.clone())
            .unwrap_or_default(),
    })
}

/// 一份配置里与「时间与预热」有关的东西，界面直接照着显示。
///
/// **算好了再交出去**，不让前端自己拼：预热截止时刻是起始年月日加上若干年，
/// 正式输出起点取决于预热模式，回卷模式保留完整正式时间窗。
#[derive(serde::Serialize)]
pub struct Timing {
    /// 这一批有几个算例。
    pub count: usize,
    /// 各算例的窗口是否一致。**多站点时通常不一致** —— 每个站点的窗口
    /// 是它自己那份强迫场的完整覆盖范围，而各站点的记录长短本来就不同。
    pub window_varies: bool,
    pub start: String,
    pub end: String,
    pub spinup_years: u32,
    pub spinup_repeat: u32,
    /// 各算例的预热设置是否一致。
    pub spinup_varies: bool,
    /// history 的正式起点；回卷预热模式使用原始起始日期。
    pub output_start: String,
    /// CoLM 会打印的 TIMESTEP 总数，含每一轮预热。进度事件里的 `step`
    /// 从 1 单调递增到这个数，所以前端不必再猜百分比。
    pub total_steps: u64,
}

/// 读出时间窗与预热。
///
/// 取不到的项用 CoLM 的声明默认值，与 `read_case` 的口径一致 ——
/// 一个没写进文件的字段不是"没有值"，而是"用默认值"。
#[tauri::command]
pub fn read_timing(dirs: Vec<String>) -> Result<Timing, String> {
    let all = read_all(&dirs)?;
    let mut each = Vec::with_capacity(all.len());
    let mut replays = Vec::with_capacity(all.len());
    for (d, text) in &all {
        let doc = colm_namelist::parse(text).map_err(|e| format!("{d}: {e:#}"))?;
        let replay = colm_case::spinup_replay_enabled(std::path::Path::new(d))
            .map_err(|e| format!("{d}: {e:#}"))?;
        replays.push(replay);
        each.push(one_timing_with_replay(&doc, replay));
    }
    let Some(first) = each.first().cloned() else {
        return Err("没有算例".into());
    };
    Ok(Timing {
        count: each.len(),
        window_varies: each.iter().any(|t| t.0 != first.0 || t.1 != first.1),
        start: first.0.clone(),
        end: first.1.clone(),
        spinup_years: first.2,
        spinup_repeat: first.3,
        spinup_varies: each.iter().any(|t| t.2 != first.2 || t.3 != first.3)
            || replays.iter().any(|mode| *mode != replays[0]),
        output_start: first.4.clone(),
        total_steps: first.5,
    })
}

/// 一份配置的 (start, end, 预热年数, 预热遍数, 输出起始日, 总步数)。
#[cfg(test)]
fn one_timing(doc: &colm_namelist::Document) -> (String, String, u32, u32, String, u64) {
    one_timing_with_replay(doc, false)
}

fn one_timing_with_replay(
    doc: &colm_namelist::Document,
    replay: bool,
) -> (String, String, u32, u32, String, u64) {
    let int = |p: &str| -> i64 {
        match doc.get(p) {
            Some(colm_namelist::Value::Int(v)) => *v,
            _ => match colm_schema::find(p).map(|f| f.default) {
                Some(colm_schema::Default::Integer(v)) => v,
                _ => 0,
            },
        }
    };
    let (sy, sm, sd) = (
        int("DEF_simulation_time%start_year"),
        int("DEF_simulation_time%start_month"),
        int("DEF_simulation_time%start_day"),
    );
    let (ey, em, ed) = (
        int("DEF_simulation_time%end_year"),
        int("DEF_simulation_time%end_month"),
        int("DEF_simulation_time%end_day"),
    );
    let repeat = int("DEF_simulation_time%spinup_repeat").max(0) as u32;
    let py = int("DEF_simulation_time%spinup_year");
    // 预热开着的判据与 CoLM 一样：**截止时间戳晚于起始时间戳**（CoLM.F90:341 比较时间戳，
    // 不比较年份）。只比年份会把同年内的 start→spinup 窗口读成“没有预热”。
    // `spinup_repeat = 1` 仍会把 start→spinup 截止这段当预热跑一遍且不写 history；
    // 手写 0 也会被 CoLM 提成 1。界面关闭预热靠写 `spinup_year = 0`。
    let ymd = |y: i64, m: i64, d: i64| format!("{y:04}-{m:02}-{d:02}");
    let stamp = |y: i64, m: i64, d: i64, sec: i64| {
        // Howard Hinnant 的 days_from_civil。这里不能依赖 colm-forcing：那会把
        // netcdf/hdf5 拖进窗口进程，只为算两个日期的差。
        let y = if m <= 2 { y - 1 } else { y };
        let era = if y >= 0 { y } else { y - 399 } / 400;
        let yoe = y - era * 400;
        let mp = if m > 2 { m - 3 } else { m + 9 };
        let doy = (153 * mp + 2) / 5 + d - 1;
        (era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy) * 86_400 + sec
    };
    let start = stamp(sy, sm, sd, int("DEF_simulation_time%start_sec"));
    let end = stamp(ey, em, ed, int("DEF_simulation_time%end_sec"));
    let spinup_end = stamp(
        py,
        int("DEF_simulation_time%spinup_month"),
        int("DEF_simulation_time%spinup_day"),
        int("DEF_simulation_time%spinup_sec"),
    );
    let on = spinup_end > start;
    let repeat = if on { repeat.max(1) } else { repeat };
    let step = doc
        .get("DEF_simulation_time%timestep")
        .and_then(colm_namelist::Value::as_f64)
        .or_else(
            || match colm_schema::find("DEF_simulation_time%timestep")?.default {
                colm_schema::Default::Real(v) => v.parse().ok(),
                _ => None,
            },
        )
        .unwrap_or(0.0) as i64;
    let steps = |from: i64, to: i64| -> u64 {
        if step <= 0 || to <= from {
            0
        } else {
            ((to - from) as u64).div_ceil(step as u64)
        }
    };
    let normal_steps = steps(start, end);
    let total_steps = if on {
        // 旧模式最后一轮从截止处继续；回卷模式额外运行完整正式窗口。
        if replay && spinup_end <= end {
            steps(start, spinup_end) * repeat as u64 + normal_steps
        } else if spinup_end < end {
            let spinup_steps = steps(start, spinup_end);
            spinup_steps * repeat as u64 + steps(start + spinup_steps as i64 * step, end)
        } else {
            normal_steps
        }
    } else {
        normal_steps
    };
    (
        ymd(sy, sm, sd),
        ymd(ey, em, ed),
        if on { (py - sy) as u32 } else { 0 },
        if on { repeat } else { 0 },
        if on && !replay {
            ymd(
                py,
                int("DEF_simulation_time%spinup_month"),
                int("DEF_simulation_time%spinup_day"),
            )
        } else {
            ymd(sy, sm, sd)
        },
        total_steps,
    )
}

/// 改这一批算例的预热。
///
/// 五个字段一起写 —— 单改一个会得到一个自相矛盾的截止时刻。
/// **每个算例按自己的起始年算截止年**：各站点的强迫场起点不同，
/// 用同一个绝对年份会让一部分算例的预热落在窗口之外（等于没预热），
/// 另一部分落得过深（等于把输出砍掉一大截）。
#[tauri::command]
pub async fn set_spinup(
    dirs: Vec<String>,
    years: u32,
    repeat: u32,
    kernel_dir: Option<String>,
    replay_start: Option<bool>,
) -> Result<BatchWrite, String> {
    tauri::async_runtime::spawn_blocking(move || {
        set_spinup_blocking(dirs, years, repeat, kernel_dir, replay_start)
    })
    .await
    .map_err(|error| error.to_string())?
}

fn set_spinup_blocking(
    dirs: Vec<String>,
    years: u32,
    repeat: u32,
    kernel_dir: Option<String>,
    replay_start: Option<bool>,
) -> Result<BatchWrite, String> {
    let kernel = kernel_facts(kernel_dir.as_deref())?;
    let all = read_all(&dirs)?;
    let mut done = Vec::with_capacity(all.len());
    let mut replay_files = Vec::new();
    for (d, text) in all {
        let replay = replay_start.unwrap_or(
            colm_case::spinup_replay_enabled(std::path::Path::new(&d))
                .map_err(|e| format!("{d}: {e:#}"))?,
        );
        if replay_start.is_some() || (replay && (years == 0 || repeat == 0)) {
            let enabled = replay && years > 0 && repeat > 0;
            replay_files.push((
                std::path::Path::new(&d).join("spinup.nml"),
                format!(
                    "&nl_colm_spinup\n replay_start = {}\n/\n",
                    if enabled { ".true." } else { ".false." }
                ),
            ));
        }
        let mut doc = colm_namelist::parse(&text).map_err(|e| format!("{d}: {e:#}"))?;
        let int = |p: &str| -> i64 {
            match doc.get(p) {
                Some(colm_namelist::Value::Int(v)) => *v,
                _ => match colm_schema::find(p).map(|f| f.default) {
                    Some(colm_schema::Default::Integer(v)) => v,
                    _ => 0,
                },
            }
        };
        let start = (
            i32::try_from(int("DEF_simulation_time%start_year"))
                .map_err(|_| format!("{d}: 起始年份超出支持范围"))?,
            int("DEF_simulation_time%start_month") as u32,
            int("DEF_simulation_time%start_day") as u32,
            int("DEF_simulation_time%start_sec") as u32,
        );
        let spinup = colm_case::Spinup { years, repeat };
        let cutoff = colm_case::spinup_cutoff(start, spinup).map_err(|e| format!("{d}: {e:#}"))?;
        let end_stamp = simulation_stamp(&doc, "DEF_simulation_time%end_");
        let spinup_end = civil_stamp(
            cutoff.0 as i64,
            cutoff.1 as i64,
            cutoff.2 as i64,
            cutoff.3 as i64,
        );
        if years > 0
            && repeat > 0
            && (spinup_end > end_stamp || (!replay && spinup_end == end_stamp))
        {
            return Err(format!(
                "{d}: 预热截止时间必须早于模拟结束时间；请缩短预热年数或延长模拟窗口"
            ));
        }
        for (path, v) in
            colm_case::spinup_fields(start, spinup).map_err(|e| format!("{d}: {e:#}"))?
        {
            put(&mut doc, &path, v).map_err(|e| format!("{d}: {e}"))?;
        }
        validate_runtime_contract(&doc, std::path::Path::new(&d), kernel)
            .map_err(|e| format!("{d}: {e}"))?;
        done.push((d, doc.to_string()));
    }
    let mut files = done
        .iter()
        .map(|(dir, text)| (std::path::Path::new(dir).join("case.nml"), text.clone()))
        .collect::<Vec<_>>();
    files.extend(replay_files);
    let changed = write_files_atomic(&files)?;
    Ok(BatchWrite {
        written: done.len(),
        changed,
        text: done
            .first()
            .map(|(_, text)| text.clone())
            .unwrap_or_default(),
    })
}

fn validate_case_removals(fields: &[FieldChange], remove_fields: &[String]) -> Result<(), String> {
    for key in remove_fields {
        let field = colm_schema::find(key).ok_or_else(|| format!("unknown case field: {key}"))?;
        if !matches!(field.group, Some("nl_colm" | "nl_colm_material"))
            || colm_model::is_model_field(key)
        {
            return Err(format!("{key} is not a removable case field"));
        }
        if fields
            .iter()
            .any(|field| field.path.eq_ignore_ascii_case(key))
        {
            return Err(format!("{key} cannot be set and removed together"));
        }
    }
    Ok(())
}

/// Save only case-owned fields, validating against the selected immutable model.
#[tauri::command]
pub async fn case_data_save(
    app: tauri::AppHandle,
    dirs: Vec<String>,
    fields: Vec<FieldChange>,
    kernel_dir: Option<String>,
    remove_fields: Option<Vec<String>>,
    model_revision: Option<colm_model::VersionRef>,
    forcing: Option<ForcingInput>,
) -> Result<BatchWrite, String> {
    if let Some(field) = fields.iter().find(|f| colm_model::is_model_field(&f.path)) {
        return Err(format!(
            "{} belongs to a model draft, not case data",
            field.path
        ));
    }
    let remove_fields = remove_fields.unwrap_or_default();
    validate_case_removals(&fields, &remove_fields)?;
    if forcing.is_some()
        && (fields.iter().any(|field| {
            field.path.eq_ignore_ascii_case("DEF_forcing_namelist") || is_forcing_field(&field.path)
        }) || remove_fields
            .iter()
            .any(|key| key.eq_ignore_ascii_case("DEF_forcing_namelist") || is_forcing_field(key)))
    {
        return Err("不能同时修改强迫场数据目录和原始配置文件路径".into());
    }
    let (dirs, fields, forcing, case_fields, before, forcing_before) =
        tauri::async_runtime::spawn_blocking(move || {
            let forcing = forcing
                .as_ref()
                .map(|input| case_forcing::prepare(&dirs, input))
                .transpose()?;
            let case_fields = fields
                .iter()
                .filter(|field| !field.path.starts_with("DEF_hist_vars%"))
                .map(|field| Ok((field.path.clone(), typed(&field.path, &field.value)?)))
                .collect::<Result<Vec<_>, String>>()?;
            let before = read_all(&dirs)?;
            let forcing_before = case_save_input_snapshot(&dirs, &fields)?;
            Ok::<_, String>((dirs, fields, forcing, case_fields, before, forcing_before))
        })
        .await
        .map_err(|error| error.to_string())??;
    let mut contexts = Vec::new();
    let result = async {
        let mut forcing = forcing;
        for dir in &dirs {
            let context = crate::model::model_case_context_with_fields(
                dir.clone(),
                model_revision.clone(),
                &case_fields,
                &remove_fields,
            )
            .await?;
            let context_dir = context.entry.dir;
            contexts.push(context_dir.clone());
            let source_dir = dir.clone();
            let preview_dir = context_dir.clone();
            let (prepared, forcing_check) = tauri::async_runtime::spawn_blocking(move || {
                let check = if let Some(forcing) = &forcing {
                    forcing.stage_preview(&preview_dir)?;
                    if let Some((host, _)) = crate::remote::server_case_owner(&source_dir)? {
                        let doc = colm_namelist::parse(&forcing.text).map_err(|e| e.to_string())?;
                        Some((host, serde_json::json!([{"path":character(&doc,"DEF_dir_forcing"),"directory":true}])))
                    } else {
                        None
                    }
                } else {
                    None
                };
                Ok::<_, String>((forcing, check))
            }).await.map_err(|error| error.to_string())??;
            forcing = prepared;
            if let Some((host, paths)) = forcing_check {
                crate::remote::check_server_paths(app.clone(), &host, paths).await?;
            }
            let source_dir = dir.clone();
            let staged_fields = fields.clone();
            let selected_kernel = kernel_dir.clone();
            let runtime_check = tauri::async_runtime::spawn_blocking(move || {
                stage_case_material_parameters(&source_dir, &context_dir, &staged_fields)?;
                if let Some((host, _)) = crate::remote::server_case_owner(&source_dir)? {
                    let text = std::fs::read_to_string(std::path::Path::new(&context_dir).join("case.nml"))
                        .map_err(|error| error.to_string())?;
                    let candidate = colm_namelist::parse(&text).map_err(|error| error.to_string())?;
                    Ok::<_, String>(Some((host, server_runtime_paths(
                        &candidate,
                        std::path::Path::new(&source_dir),
                        selected_kernel.as_deref(),
                    )?)))
                } else {
                    Ok(None)
                }
            }).await.map_err(|error| error.to_string())??;
            if let Some((host, paths)) = runtime_check {
                crate::remote::check_server_paths(app.clone(), &host, paths).await?;
            }
        }
        let commit_contexts = contexts.clone();
        let sync_dirs = dirs.clone();
        crate::remote_cases::with_case_sync_locks(&sync_dirs, async {
            let saved = tauri::async_runtime::spawn_blocking(move || {
                if read_all(&dirs)? != before || case_save_input_snapshot(&dirs, &fields)? != forcing_before {
                    return Err("case data changed while validating; reload before saving".into());
                }
                set_fields_with_forcing(
                    dirs,
                    fields,
                    &remove_fields,
                    kernel_dir,
                    Some(&commit_contexts),
                    forcing.as_ref(),
                )
            }).await.map_err(|error| error.to_string())??;
            for dir in &sync_dirs {
                crate::remote_cases::sync_saved_case_unlocked(&app, dir)
                    .await
                    .map_err(|error| {
                        format!("本地配置已保存，服务器同步失败，请重试保存：{error}")
                    })?;
            }
            Ok(saved)
        }).await
    }
    .await;
    let _ = tauri::async_runtime::spawn_blocking(move || {
        for context in contexts {
            let _ = std::fs::remove_dir_all(context);
        }
    })
    .await;
    result
}
