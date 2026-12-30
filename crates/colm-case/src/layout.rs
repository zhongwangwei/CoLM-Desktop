//! 算例目录布局与序列化。
//!
//! ```text
//! <case>/
//! ├── case.nml       生成，只含偏离默认的字段
//! ├── forcing.nml    生成（colm-forcing）
//! ├── site.nc        补齐后的站点文件（colm-srfdata）
//! ├── runtime/       只有城市算例才有：随仓库发的 urban/LUCY_rawdata.nc
//! └── out/           模型产物
//! ```

use std::path::{Path, PathBuf};

pub struct Layout {
    pub root: PathBuf,
}

impl Layout {
    pub fn new(root: &Path) -> Layout {
        Layout {
            root: root.to_path_buf(),
        }
    }
    pub fn case_nml(&self) -> PathBuf {
        self.root.join("case.nml")
    }
    pub fn forcing_nml(&self) -> PathBuf {
        self.root.join("forcing.nml")
    }
    pub fn site_nc(&self) -> PathBuf {
        self.root.join("site.nc")
    }
    pub fn out(&self) -> PathBuf {
        self.root.join("out")
    }

    /// `DEF_dir_runtime` 指向的目录。
    ///
    /// 只有城市算例用得上：`mkinidata/MOD_UrbanReadin.F90:193` 无条件读
    /// `<runtime>/urban/LUCY_rawdata.nc`，而那张表 37 KB、随仓库发，
    /// 于是每个城市算例自带一份。水热与 BGC 算例的 `DEF_dir_runtime`
    /// 故意指向一个不存在的目录 —— 跑通了就证明没读。
    pub fn runtime(&self) -> PathBuf {
        self.root.join("runtime")
    }
}

/// 把字段集合渲染成 `nl_colm` 组。
pub fn render(fields: &[&(String, colm_namelist::Value)]) -> String {
    let mut s = String::from("&nl_colm\n\n");
    for (p, v) in fields {
        s.push_str(&format!("   {p} = {v}\n"));
    }
    s.push_str("/\n");
    s
}

/// Rebase absolute references to a copied case, including every solute parameter file.
/// A sibling whose name merely starts with the case directory must stay external.
pub fn rebase_paths(text: &str, prefixes: &[String], new: &str) -> anyhow::Result<String> {
    use colm_namelist::{
        document::Item,
        material_files::{param_file_entries, ParamFileEntry},
        Value,
    };

    fn quoted(text: &str, prefixes: &[String], new: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut copied = 0;
        for (index, _) in text.match_indices(['\'', '"']) {
            let start = index + 1;
            if start < copied {
                continue;
            }
            if let Some(prefix) = prefixes.iter().find(|prefix| {
                text[start..]
                    .strip_prefix(prefix.as_str())
                    .is_some_and(|rest| rest.starts_with(['/', '\\', '\'', '"']))
            }) {
                out.push_str(&text[copied..start]);
                out.push_str(new);
                copied = start + prefix.len();
            }
        }
        out.push_str(&text[copied..]);
        out
    }

    const FILES: &str = "DEF_SOLUTE_PARAM_FILES";
    if !text.to_ascii_uppercase().contains(FILES) {
        return Ok(quoted(text, prefixes, new));
    }
    let mut doc = colm_namelist::parse(text)?;
    let files = colm_namelist::Path::parse(FILES)?;
    for item in &mut doc.items {
        let Item::Entry(entry) = item else { continue };
        if entry.path != files {
            entry.text = quoted(&entry.text, prefixes, new);
            continue;
        }
        let Value::Str(raw) = &entry.value else {
            continue;
        };
        let rebase = |path: &str| {
            prefixes.iter().find_map(|prefix| {
                path.strip_prefix(prefix)
                    .filter(|s| s.is_empty() || s.starts_with(['/', '\\']))
                    .map(|rest| format!("{new}{rest}"))
            })
        };
        let mut changed = false;
        let mut mapped = Vec::new();
        for part in param_file_entries(raw)? {
            let original = match part {
                ParamFileEntry::Positional(path) => path.to_owned(),
                ParamFileEntry::Keyed { key, path } => format!("{key}:{path}"),
            };
            // C:/file can be a drive path or a Unix path keyed by C. Only a
            // matching case prefix justifies treating the whole entry as a path.
            let target = rebase(&original).or_else(|| match part {
                ParamFileEntry::Keyed { key, path } => rebase(path).map(|p| format!("{key}:{p}")),
                ParamFileEntry::Positional(_) => None,
            });
            changed |= target.is_some();
            mapped.push(target.unwrap_or(original));
        }
        if changed {
            entry.text = Value::Str(mapped.join(",")).to_string();
        }
    }
    Ok(doc.to_string())
}

#[cfg(test)]
#[path = "layout_tests.rs"]
mod layout_tests;

/// Set the history interval on a parity case copy, preserving other namelist entries.
pub fn set_history_every_step(nml: &Path) -> anyhow::Result<()> {
    let mut doc = colm_namelist::parse(&std::fs::read_to_string(nml)?)?;
    doc.insert(
        "DEF_HIST_FREQ",
        colm_namelist::Value::Str("TIMESTEP".into()),
        "nl_colm",
    )?;
    std::fs::write(nml, doc.to_string())?;
    Ok(())
}

/// 从一份 case.nml 里读出 `DEF_CASE_NAME`。
///
/// 算例名决定所有产物路径，所以取错了会一路错到「找不到 history」。
/// 用真解析器而不是字符串查找：后者会被一行注释掉的 `DEF_CASE_NAME` 骗过去。
pub fn case_name(nml: &Path) -> anyhow::Result<String> {
    use anyhow::{bail, Context};
    let text =
        std::fs::read_to_string(nml).with_context(|| format!("cannot read {}", nml.display()))?;
    let doc =
        colm_namelist::parse(&text).with_context(|| format!("cannot parse {}", nml.display()))?;
    match doc.get("DEF_CASE_NAME") {
        Some(colm_namelist::Value::Str(s)) => {
            validate_case_name(s)?;
            Ok(s.clone())
        }
        Some(other) => bail!("DEF_CASE_NAME is {other:?}, not a string"),
        None => bail!("no DEF_CASE_NAME in {}", nml.display()),
    }
}

/// Spatial cases provide a mesh path; comments, default bounds and blank/null
/// mesh fields in full SinglePoint templates do not make a case spatial.
pub fn is_spatial_case(nml: &Path) -> anyhow::Result<bool> {
    use anyhow::{bail, Context};
    let text =
        std::fs::read_to_string(nml).with_context(|| format!("cannot read {}", nml.display()))?;
    let doc =
        colm_namelist::parse(&text).with_context(|| format!("cannot parse {}", nml.display()))?;
    let mut spatial = false;
    for field in ["DEF_file_mesh", "DEF_CatchmentMesh_data"] {
        match doc.get(field) {
            Some(colm_namelist::Value::Str(value)) => {
                let value = value.trim();
                spatial |= !value.is_empty()
                    && !value.eq_ignore_ascii_case("null")
                    && crate::is_default(field, &colm_namelist::Value::Str(value.into()))
                        != Some(true);
            }
            None => {}
            Some(other) => bail!("{field} must be a path string, got {other}"),
        }
    }
    // 不给网格文件、只写分辨率的 GRIDBASED 算例：上游按 `DEF_GRIDBASED_lon_res/lat_res`
    // 现造全球网格（`init_gridbased_mesh_grid`），站点算例从不写这两个字段。
    spatial |= ["DEF_GRIDBASED_lon_res", "DEF_GRIDBASED_lat_res"]
        .iter()
        .any(|field| doc.get(field).is_some());
    Ok(spatial)
}

/// Case names are one path component, not paths. CoLM trims them and stores
/// them in CHARACTER(256), so reject names that would change inside Fortran.
pub fn validate_case_name(name: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        !name.is_empty()
            && name == name.trim()
            && name.len() <= 256
            && !matches!(name, "." | "..")
            && !name.contains(['/', '\\', ':'])
            && !name.chars().any(char::is_control),
        "DEF_CASE_NAME must be a single non-empty name of at most 256 bytes, without path separators, colon, control characters, or leading/trailing whitespace"
    );
    Ok(())
}
