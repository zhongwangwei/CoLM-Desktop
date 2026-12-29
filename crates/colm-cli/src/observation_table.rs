use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use colm_forcing::civil_from_days;
use colm_forcing::tabular::{
    is_missing, parse_offset_cell, parse_timestamp, read_table, safe_site_name, ParsedTimestamp,
    Row, Table,
};
use colm_hist::obs::{EvaluationVariable, EVALUATION_VARIABLES};
use serde::Serialize;

#[path = "observation_mds.rs"]
mod mds;

const FILL: f64 = -9999.0;

#[derive(Debug, Serialize)]
pub struct ColumnProbe {
    pub name: String,
    pub units: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct SiteProbe {
    pub id: String,
    pub rows: usize,
    pub start: Option<String>,
    pub end: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct VariableProbe {
    pub name: String,
    pub label: String,
    pub units: String,
    pub column: Option<String>,
    pub qc_column: Option<String>,
    pub requires_qc: bool,
}

#[derive(Debug, Serialize)]
pub struct Probe {
    pub delimiter: String,
    pub columns: Vec<ColumnProbe>,
    pub rows: usize,
    pub site_column: Option<String>,
    pub time_column: Option<String>,
    pub utc_offset_column: Option<String>,
    pub sites: Vec<SiteProbe>,
    pub variables: Vec<VariableProbe>,
}

#[derive(Debug, Serialize)]
pub struct ConvertedSite {
    pub site: String,
    pub path: PathBuf,
    pub rows: usize,
    pub start: String,
    pub end: String,
    pub variables: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct VariableChoice {
    pub name: String,
    pub column: String,
    pub qc_column: Option<String>,
}

#[derive(Debug)]
pub struct ConvertOptions {
    pub time_column: String,
    pub site_column: Option<String>,
    pub site_name: Option<String>,
    pub utc_offset: Option<f64>,
    pub utc_offset_column: Option<String>,
    pub flux_gapfill: bool,
    pub variables: Vec<VariableChoice>,
}

#[derive(Default)]
struct SiteRows<'a> {
    utc: bool,
    rows: Vec<(i64, &'a Row)>,
}

fn offset_column(table: &Table) -> Option<usize> {
    find_column(
        table,
        &[
            "utc_offset",
            "utc_offset_hours",
            "tz_offset",
            "timezone_offset",
            "UTC偏移",
            "时区偏移",
            "UTC偏移小时",
            "时区",
        ],
    )
}

fn grouped_rows<'a>(
    table: &'a Table,
    time_idx: Option<usize>,
    site_idx: Option<usize>,
    fallback: &str,
    offset_idx: Option<usize>,
    manual_offset: Option<f64>,
) -> Result<BTreeMap<String, SiteRows<'a>>> {
    let mut sites = BTreeMap::<String, SiteRows>::new();
    for row in &table.rows {
        let site = site_idx
            .map(|i| row.cells[i].as_str())
            .unwrap_or(fallback)
            .trim();
        if site.is_empty() {
            bail!("line {} has an empty site name", row.line);
        }
        let group = sites.entry(site.to_owned()).or_default();
        let mut timestamp = 0;
        if let Some(i) = time_idx {
            let t = parse_time(&row.cells[i]).with_context(|| {
                format!("line {} has an invalid time {:?}", row.line, row.cells[i])
            })?;
            let offset = offset_idx
                .map(|j| parse_offset_cell(row, j))
                .transpose()?
                .flatten();
            if matches!((t.offset_seconds, offset), (Some(a), Some(b)) if a != b) {
                bail!(
                    "line {} timestamp disagrees with UTC offset column",
                    row.line
                );
            }
            let offset = t.offset_seconds.or(offset);
            if !group.rows.is_empty() && group.utc != offset.is_some() {
                bail!(
                    "line {} site {site:?} mixes timestamps with and without UTC offsets",
                    row.line
                );
            }
            group.utc = offset.is_some();
            timestamp = t.local_seconds - offset.unwrap_or(0);
        }
        group.rows.push((timestamp, row));
    }
    if time_idx.is_some() {
        for (site, group) in &mut sites {
            if !group.utc && manual_offset.is_some() {
                let zone = colm_forcing::decide_timezone(manual_offset, None, None)?;
                let seconds = (zone.offset_hours * 3600.0).round() as i64;
                for (time, _) in &mut group.rows {
                    *time -= seconds;
                }
                group.utc = true;
            }
            group.rows.sort_by_key(|(time, _)| *time);
            if let Some(pair) = group.rows.windows(2).find(|p| p[0].0 == p[1].0) {
                bail!(
                    "site {site:?} has duplicate timestamps at lines {} and {}",
                    pair[0].1.line,
                    pair[1].1.line
                );
            }
        }
    }
    Ok(sites)
}

pub fn probe(path: &Path, columns_only: bool) -> Result<Probe> {
    let table = read_table(path)?;
    if table.rows.is_empty() {
        bail!("observation table has no data rows");
    }
    let time_idx = find_column(
        &table,
        &[
            "time",
            "timestamp",
            "TIMESTAMP_START",
            "date_time",
            "datetime",
            "时间",
            "日期时间",
            "观测时间",
            "时间戳",
            "TIMESTAMP_END",
            "日期",
            "date",
        ],
    );
    let site_idx = find_column(&table, colm_forcing::tabular::SITE_ALIASES);
    let offset_idx = offset_column(&table);
    // The station wizard asks for column suggestions before the user picks the grouping keys.
    let sites = if columns_only {
        vec![]
    } else {
        grouped_rows(&table, time_idx, site_idx, &stem(path), offset_idx, None)?
            .into_iter()
            .map(|(id, group)| SiteProbe {
                id,
                rows: group.rows.len(),
                start: time_idx.map(|_| format_time(group.rows[0].0)),
                end: time_idx.map(|_| format_time(group.rows[group.rows.len() - 1].0)),
            })
            .collect()
    };
    let time_column = time_idx.map(|i| table.columns[i].name.clone());
    let site_column = site_idx.map(|i| table.columns[i].name.clone());
    Ok(Probe {
        delimiter: table.delimiter.name().into(),
        columns: table
            .columns
            .iter()
            .map(|h| ColumnProbe {
                name: h.name.clone(),
                units: h.units.clone(),
            })
            .collect(),
        rows: table.rows.len(),
        utc_offset_column: offset_idx.map(|i| table.columns[i].name.clone()),
        site_column,
        time_column,
        sites,
        variables: EVALUATION_VARIABLES
            .iter()
            .map(|v| {
                let (column, qc_column) = suggested_columns(&table, v);
                VariableProbe {
                    name: v.observation.into(),
                    label: v.label_zh.into(),
                    units: v.units.into(),
                    column,
                    qc_column,
                    requires_qc: v.qc.is_some(),
                }
            })
            .collect(),
    })
}

pub fn convert(src: &Path, dst_dir: &Path, options: &ConvertOptions) -> Result<Vec<ConvertedSite>> {
    convert_checked(src, dst_dir, options, false)
}

/// `overwrite=false` 时已有 `<site>_Flux.nc` 直接拒绝：观测产物一旦被覆盖，引用它的算例
/// 会在下次评估时悄悄换掉参考数据。GUI 在用户确认后才重试 `overwrite=true`（D-03）。
pub fn convert_checked(
    src: &Path,
    dst_dir: &Path,
    options: &ConvertOptions,
    overwrite: bool,
) -> Result<Vec<ConvertedSite>> {
    let table = read_table(src)?;
    if table.rows.is_empty() {
        bail!("observation table has no data rows");
    }
    let time_idx = header_index(&table, &options.time_column)
        .with_context(|| format!("time column {:?} not found", options.time_column))?;
    let site_idx = options
        .site_column
        .as_ref()
        .and_then(|name| header_index(&table, name));
    if options.site_column.is_some() && site_idx.is_none() {
        bail!("site column not found");
    }
    let choices = if options.variables.is_empty() {
        inferred_choices(&table)
    } else {
        options.variables.clone()
    };
    if choices.is_empty() {
        bail!("no supported observation variables were mapped");
    }
    let mut seen = BTreeSet::new();
    let mapped = choices
        .into_iter()
        .map(|c| {
            let eval = EVALUATION_VARIABLES
                .iter()
                .find(|v| v.observation.eq_ignore_ascii_case(&c.name))
                .with_context(|| format!("unsupported observation variable {}", c.name))?;
            let value_idx = header_index(&table, &c.column)
                .with_context(|| format!("variable column {:?} not found", c.column))?;
            if eval.qc.is_none() && c.qc_column.is_some() {
                bail!(
                    "observation variable {} has no QC contract",
                    eval.observation
                );
            }
            let qc_idx = c
                .qc_column
                .as_ref()
                .map(|name| {
                    header_index(&table, name)
                        .with_context(|| format!("QC column {name:?} not found"))
                })
                .transpose()?;
            if !seen.insert(eval.observation) {
                bail!(
                    "observation variable {} mapped more than once",
                    eval.observation
                );
            }
            if qc_idx == Some(value_idx) {
                bail!("QC column cannot also supply {}", eval.observation);
            }
            if is_prefilled(&c.column) && qc_idx.is_none() {
                bail!(
                    "gap-filled observation column {:?} needs its source QC column",
                    c.column
                );
            }
            Ok((c, *eval, value_idx, qc_idx))
        })
        .collect::<Result<Vec<_>>>()?;
    fs::create_dir_all(dst_dir)?;

    let fallback = options.site_name.clone().unwrap_or_else(|| stem(src));
    let offset_idx = match options.utc_offset_column.as_deref() {
        // An explicitly cleared mapping must match the forcing import. Omitting
        // the option still asks the standalone CLI to detect a column.
        Some("") => None,
        Some(name) => Some(
            header_index(&table, name)
                .with_context(|| format!("UTC offset column {name:?} not found"))?,
        ),
        None => offset_column(&table),
    };
    let groups = grouped_rows(
        &table,
        Some(time_idx),
        site_idx,
        &fallback,
        offset_idx,
        options.utc_offset,
    )?;
    let mut safe_sites = BTreeMap::new();
    for site in groups.keys() {
        let safe = safe_site_name(site)?;
        if let Some(other) = safe_sites.insert(safe.to_ascii_lowercase(), site) {
            bail!("site names {other:?} and {site:?} both map to output {safe}_Flux.nc");
        }
    }

    // Check the complete batch before creating any files. A conflict on the
    // final station must not leave earlier stations installed without a report.
    let mut conflicts = Vec::new();
    for site in groups.keys() {
        let path = dst_dir.join(format!("{}_Flux.nc", safe_site_name(site)?));
        match path.symlink_metadata() {
            Ok(metadata) if !metadata.is_file() => {
                bail!(
                    "Observation destination is not a regular file: {}",
                    path.display()
                )
            }
            Ok(_) if !overwrite => conflicts.push(path.display().to_string()),
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    if !conflicts.is_empty() {
        let names = conflicts.join(", ");
        bail!("输出文件已存在：{names}；确认覆盖后重试（命令行加 --overwrite 1）/ Output already exists: {names}; confirm overwrite and retry (pass --overwrite 1 on the command line)");
    }

    let mut pending = Vec::new();
    let mut out = Vec::new();
    for (site, SiteRows { rows, utc }) in groups {
        let safe = safe_site_name(&site)?;
        let path = dst_dir.join(format!("{safe}_Flux.nc"));
        // 每次转换用唯一暂存名：并发转换（两个 GUI 任务、两个窗口）共用固定 `.nc.tmp` 时
        // 会互相写坏，而且谁先发布谁就把别人的半成品顶上去。
        let tmp = PendingOutput::new(unique_tmp_path(&path));
        let times = rows.iter().map(|(t, _)| *t).collect::<Vec<_>>();
        let origin = *times.first().context("no rows")?;
        let mut warnings = Vec::new();
        {
            let mut file = netcdf::create(tmp.path())?;
            file.add_attribute("source_format", "tabular observation CSV/TXT")?;
            file.add_attribute("source_path", src.display().to_string().as_str())?;
            file.add_attribute("site_id", site.as_str())?;
            if utc {
                file.add_attribute("time_basis", "UTC")?;
                file.add_attribute("time_shown_in", "UTC")?;
            } else {
                file.add_attribute(
                    "time_basis",
                    "source clock labels preserved; must match paired forcing",
                )?;
            }
            let position = if norm(&options.time_column) == "timestampend" {
                "end"
            } else {
                "start"
            };
            file.add_attribute("obs_time_label_position", position)?;
            file.add_dimension("time", rows.len())?;
            let mut time = file.add_variable::<f64>("time", &["time"])?;
            time.put_attribute(
                "units",
                format!("seconds since {}", format_time(origin)).as_str(),
            )?;
            time.put_attribute("calendar", "gregorian")?;
            time.put_values(
                &times
                    .iter()
                    .map(|t| (*t - origin) as f64)
                    .collect::<Vec<_>>(),
                ..,
            )?;
            let mut drivers = None;
            for (choice, eval, value_idx, qc_idx) in &mapped {
                let source_units = table.columns[*value_idx].units.clone();
                let raw_values = rows
                    .iter()
                    .map(|(_, row)| parse_value(&table, row, *value_idx, false))
                    .collect::<Result<Vec<_>>>()?;
                // **换算要真的乘上去，不能只改标签。** 以前这里把原始值原样
                // 写进文件、再贴上规范单位，于是 `Qle [kW/m2]` 的 0.1 就变成
                // 0.1 W/m² —— 差 1000 倍而界面完全正常。不认识的单位直接拒绝
                // 并点名列名：静默放行等于产出一份量纲错误的观测。
                let values = match source_units
                    .as_deref()
                    .map(str::trim)
                    .filter(|units| !units.is_empty())
                {
                    Some(units) => {
                        let mut converted =
                            colm_forcing::units::convert_units(units, eval.canonical_units, &raw_values)
                                .with_context(|| {
                                    format!(
                                        "column {:?} of {} declares units {units:?}, which cannot be converted to {:?}",
                                        choice.column,
                                        src.display(),
                                        eval.canonical_units
                                    )
                                })?;
                        // FILL 是缺测标记而不是数值，不能被换算成别的数。
                        for (converted, raw) in converted.iter_mut().zip(&raw_values) {
                            if *raw == FILL {
                                *converted = FILL;
                            }
                        }
                        converted
                    }
                    None => {
                        warnings.push(format!(
                            "{} 的列 {} 没有声明单位，已按规范单位 {} 使用（量纲未经校验）",
                            eval.observation, choice.column, eval.canonical_units
                        ));
                        raw_values
                    }
                };
                let mut var = file.add_variable::<f64>(eval.observation, &["time"])?;
                // 规范单位是纯 ASCII；显示用的 `W/m²` / `nmol CH₄/...`
                // 留在界面上，不写进文件（换算表按精确字符串匹配）。
                var.put_attribute("units", eval.canonical_units)?;
                // `put_attribute("_FillValue", …)` 在 netcdf-4 的 define 之后
                // 可能被静默丢弃（本仓库实测过同类问题）；用声明的 fill API。
                var.set_fill_value(FILL)?;
                var.put_attribute("source_column", choice.column.as_str())?;
                if let Some(units) = source_units
                    .as_deref()
                    .map(str::trim)
                    .filter(|units| !units.is_empty())
                {
                    var.put_attribute("source_units", units)?;
                }
                var.put_values(&values, ..)?;
                if let Some(qc_name) = eval.qc {
                    let qc = match qc_idx {
                        Some(i) => rows
                            .iter()
                            .map(|(_, row)| parse_value(&table, row, *i, true))
                            .collect::<Result<Vec<_>>>()?,
                        None => {
                            warnings.push(format!(
                                "{} 缺少 QC 列，已按 有限值=0/缺失=1 生成 {}",
                                eval.observation, qc_name
                            ));
                            values
                                .iter()
                                .map(|v| if *v == FILL { 1.0 } else { 0.0 })
                                .collect()
                        }
                    };
                    let generated = qc_idx.is_none();
                    let mut q = file.add_variable::<f64>(qc_name, &["time"])?;
                    // `source` 保留人类可读说明；`qc_kind` 是给评估侧做
                    // 机器判断的：生成的有效性掩码不是实测质量，指标表
                    // 必须把它与 measured_only 区分开。
                    q.put_attribute(
                        "source",
                        if generated {
                            "generated: finite value=0, missing=1"
                        } else {
                            "from source QC column"
                        },
                    )?;
                    q.put_attribute(
                        "qc_kind",
                        if generated {
                            "generated_validity"
                        } else {
                            "source"
                        },
                    )?;
                    if let Some(i) = qc_idx {
                        q.put_attribute("source_column", table.columns[*i].name.as_str())?;
                    }
                    q.set_fill_value(FILL)?;
                    q.put_values(&qc, ..)?;
                    if options.flux_gapfill && mds::supports(eval.observation) {
                        if generated {
                            if source_qc(&table, &choice.column).is_some() {
                                warnings.push(format!(
                                    "{} 未映射已有来源 QC，已跳过通量补缺",
                                    eval.observation
                                ));
                                continue;
                            }
                            if !mds::raw(&choice.column) {
                                warnings.push(format!(
                                    "{} 无来源 QC 且无法确定是否原始观测，已跳过通量补缺",
                                    eval.observation
                                ));
                                continue;
                            }
                            warnings.push(format!(
                                "{} 无来源 QC，通量补缺假定原始列中的有效值均为实测",
                                eval.observation
                            ));
                        }
                        let weather = match &drivers {
                            Some(existing) => existing,
                            None => drivers.insert(mds::drivers(&table, &rows, &mut warnings)?),
                        };
                        warnings.push(mds::write(&mut file, eval, &times, weather, &values, &qc)?);
                    }
                }
            }
            file.close()
                .with_context(|| format!("cannot close {}", tmp.path().display()))?;
        }
        pending.push(tmp);
        out.push(ConvertedSite {
            site,
            path,
            rows: rows.len(),
            start: format_time(*times.first().unwrap()),
            end: format_time(*times.last().unwrap()),
            variables: mapped
                .iter()
                .map(|(_, v, _, _)| v.observation.into())
                .collect(),
            warnings,
        });
    }
    // A malformed value in a later station must also leave prior files intact.
    for (tmp, station) in pending.into_iter().zip(&out) {
        tmp.install(&station.path, overwrite)?;
    }
    Ok(out)
}

fn install_converted_file(temp: &Path, destination: &Path) -> Result<()> {
    fs::rename(temp, destination).with_context(|| {
        format!(
            "cannot install {} as {}; previous output was left unchanged",
            temp.display(),
            destination.display()
        )
    })
}

/// 每次转换唯一的暂存文件名。以前固定用 `<site>_Flux.nc.tmp`：两个并发转换会同时写同一个
/// 文件，谁先发布谁就把对方的半成品 rename 成正式产物（overwrite=false 也挡不住）。
fn unique_tmp_path(destination: &Path) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let name = destination
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "output.nc".into());
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default();
    destination.with_file_name(format!(
        ".{name}.{}-{nanos}-{}.tmp",
        std::process::id(),
        SEQUENCE.fetch_add(1, Ordering::Relaxed)
    ))
}

/// 暂存文件守卫：发布成功之前任何一步失败（NetCDF 写失败、目标已存在）都删掉暂存，
/// 不给下一次转换留下半截文件。
struct PendingOutput {
    path: PathBuf,
    installed: bool,
}

impl PendingOutput {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            installed: false,
        }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    /// 发布到目标。`overwrite=false` 走硬链接：目标已存在时由文件系统原子拒绝
    /// （`AlreadyExists`），两个并发转换只能有一个成功，绝不会有覆盖；`overwrite=true`
    /// 才用 rename 替换（用户明确确认过的语义）。
    fn install(mut self, destination: &Path, overwrite: bool) -> Result<()> {
        if overwrite {
            install_converted_file(&self.path, destination)?;
        } else {
            install_converted_file_no_clobber(&self.path, destination)?;
        }
        self.installed = true;
        Ok(())
    }
}

impl Drop for PendingOutput {
    fn drop(&mut self) {
        if !self.installed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// 原子“禁止覆盖”发布：`hard_link` 在目标已存在时返回 `AlreadyExists`，成功才把暂存删掉。
/// 不用“先看存在再 rename”，那之间有窗口，并发时两个都会以为自己没覆盖。
///
/// 不支持硬链接时拒绝发布：外部写入者不受应用锁约束，exists + rename 仍会覆盖竞争产物。
fn install_converted_file_no_clobber(temp: &Path, destination: &Path) -> Result<()> {
    install_converted_file_with_link(temp, destination, |source, destination| {
        fs::hard_link(source, destination)
    })
}

fn install_converted_file_with_link(
    temp: &Path,
    destination: &Path,
    link: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
) -> Result<()> {
    match link(temp, destination) {
        Ok(()) => {
            // 目标已经指向暂存文件的 inode；暂存只是多出来的名字，删掉它不影响产物。
            let _ = fs::remove_file(temp);
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => bail!(
            "输出文件已存在：{}；确认覆盖后重试（命令行加 --overwrite 1）/ Output already exists: {}; confirm overwrite and retry (pass --overwrite 1 on the command line)",
            destination.display(),
            destination.display()
        ),
        Err(error) => Err(error).with_context(|| {
            format!(
                "无法安全安装到 {}，未覆盖目标文件 / Cannot install without risking an overwrite at {}; choose a filesystem supporting hard links",
                destination.display(), destination.display()
            )
        }),
    }
}

fn is_prefilled(name: &str) -> bool {
    let name = norm(name);
    name.ends_with("filled")
        || matches!(
            name.as_str(),
            "lef"
                | "hf"
                | "neef"
                | "lefmds"
                | "hfmds"
                | "gfmds"
                | "neefmds"
                | "neevutref"
                | "neecutref"
        )
}

fn source_qc(table: &Table, column: &str) -> Option<usize> {
    find_column(table, &[&format!("{column}_qc"), &format!("{column}质控")])
}

fn suggested_columns(
    table: &Table,
    variable: &EvaluationVariable,
) -> (Option<String>, Option<String>) {
    let aliases: &[&str] = match variable.observation {
        "Qle" => &["LE", "潜热", "LE_F_MDS"],
        "Qh" => &["H", "感热", "H_F_MDS"],
        "Qg" => &["G", "土壤热通量", "G_F_MDS"],
        "Rnet" => &["NETRAD", "Rn"],
        "SWup" => &["SW_OUT"],
        "NEE" => &["NEE_VUT_REF", "NEE_CUT_REF", "NEE_F_MDS"],
        "GPP" => &["GPP_NT_VUT_REF", "总初级生产力"],
        "GPP_DT" => &["GPP_DT_VUT_REF"],
        "Resp" => &["RECO_NT_VUT_REF", "RECO"],
        _ => &[],
    };
    for alias in [variable.observation, variable.label_zh]
        .iter()
        .chain(aliases)
    {
        if let Some(i) = header_index(table, alias) {
            let column = &table.columns[i].name;
            let qc = variable
                .qc
                .and_then(|_| source_qc(table, column))
                .map(|j| table.columns[j].name.clone());
            // FLUXNET 提供的插补序列必须能区分实测样本，不能生成全有效掩码。
            if qc.is_some() || !is_prefilled(column) {
                return (Some(column.clone()), qc);
            }
        }
    }
    (None, None)
}

fn inferred_choices(table: &Table) -> Vec<VariableChoice> {
    EVALUATION_VARIABLES
        .iter()
        .filter_map(|v| {
            let (column, qc_column) = suggested_columns(table, v);
            Some(VariableChoice {
                name: v.observation.into(),
                column: column?,
                qc_column,
            })
        })
        .collect()
}

fn header_index(table: &Table, name: &str) -> Option<usize> {
    let wanted = norm(name);
    table.columns.iter().position(|h| norm(&h.name) == wanted)
}

fn find_column(table: &Table, aliases: &[&str]) -> Option<usize> {
    aliases.iter().find_map(|name| header_index(table, name))
}

fn norm(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn parse_value(table: &Table, row: &Row, index: usize, qc: bool) -> Result<f64> {
    let raw = row.cells[index].trim();
    if is_missing(raw) {
        return Ok(FILL);
    }
    let name = &table.columns[index].name;
    let value = raw
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
        .with_context(|| {
            format!(
                "line {} column {name:?} contains invalid number {raw:?}",
                row.line
            )
        })?;
    if qc && value != FILL && (value < 0.0 || value.fract() != 0.0) {
        bail!(
            "line {} QC column {name:?} requires a non-negative integer, got {raw:?}",
            row.line
        );
    }
    Ok(value)
}

fn parse_time(value: &str) -> Result<ParsedTimestamp> {
    // 历史观测文件允许秒的小数部分，导入仍按整秒对齐。
    if let Some((whole, fraction)) = value.split_once('.') {
        let digits = fraction.bytes().take_while(u8::is_ascii_digit).count();
        if whole.matches(':').count() == 2 && digits > 0 {
            return parse_timestamp(&format!("{whole}{}", &fraction[digits..]));
        }
    }
    parse_timestamp(value)
}

fn format_time(seconds: i64) -> String {
    let days = seconds.div_euclid(86_400);
    let rem = seconds.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

fn stem(path: &Path) -> String {
    path.file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("site")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installing_conversion_preserves_old_output_on_failure_and_replaces_on_success() {
        let dir = std::env::temp_dir().join(format!("colm_obs_install_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let destination = dir.join("A_Flux.nc");
        let temp = dir.join("A_Flux.nc.tmp");
        fs::write(&destination, b"previous output").unwrap();

        assert!(install_converted_file(&temp, &destination).is_err());
        assert_eq!(fs::read(&destination).unwrap(), b"previous output");
        fs::write(&temp, b"new output").unwrap();
        install_converted_file(&temp, &destination).unwrap();
        assert_eq!(fs::read(&destination).unwrap(), b"new output");
        assert!(!temp.exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn unique_temp_names_never_collide() {
        let destination = Path::new("/tmp/colm/A_Flux.nc");
        let first = unique_tmp_path(destination);
        let second = unique_tmp_path(destination);
        assert_ne!(first, second, "并发转换不能共用同一个暂存文件名");
        assert_ne!(first, destination);
        assert_eq!(
            first.parent(),
            destination.parent(),
            "暂存要与产物同目录才能原子发布"
        );
        let name = first.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.ends_with(".tmp"), "{name}");
        assert!(name.contains(&std::process::id().to_string()), "{name}");
    }

    #[test]
    fn concurrent_publish_allows_exactly_one_writer_and_never_overwrites() {
        let dir = std::env::temp_dir().join(format!("colm_obs_race_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let destination = dir.join("A_Flux.nc");
        let writers = (0..8)
            .map(|index| {
                let temp = dir.join(format!("writer-{index}.tmp"));
                fs::write(&temp, format!("writer {index}")).unwrap();
                temp
            })
            .collect::<Vec<_>>();
        let barrier = std::sync::Barrier::new(writers.len());
        let outcomes = std::thread::scope(|scope| {
            let handles = writers
                .iter()
                .map(|temp| {
                    let barrier = &barrier;
                    let destination = &destination;
                    scope.spawn(move || {
                        barrier.wait();
                        PendingOutput::new(temp.clone()).install(destination, false)
                    })
                })
                .collect::<Vec<_>>();
            handles
                .into_iter()
                .map(|handle| handle.join().unwrap())
                .collect::<Vec<_>>()
        });
        assert_eq!(
            outcomes.iter().filter(|result| result.is_ok()).count(),
            1,
            "并发“禁止覆盖”发布只能有一个成功者：{outcomes:?}"
        );
        let published = fs::read(&destination).unwrap();
        assert!(
            (0..writers.len()).any(|index| published == format!("writer {index}").as_bytes()),
            "产物必须完整来自某个写入者，不能是混合/半截内容"
        );
        for message in outcomes
            .iter()
            .filter_map(|result| result.as_ref().err().map(|error| error.to_string()))
        {
            assert!(message.contains("Output already exists"), "{message}");
        }
        for temp in &writers {
            assert!(!temp.exists(), "暂存文件必须被清掉：{}", temp.display());
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn probes_and_converts_multisite_observation_csv() {
        let _netcdf_guard = crate::netcdf_test_guard();
        let dir = std::env::temp_dir().join(format!("colm_obs_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let src = dir.join("obs.csv");
        fs::write(&src, "time,site,Qle,Qh,Qh_qc\n2020-01-01 08:00:00,A,10,20,0\n2020-01-01 08:30:00,A,,21,0\n2020-01-01 08:00:00,B,30,40,0\n").unwrap();
        let p = probe(&src, false).unwrap();
        assert_eq!(p.rows, 3);
        assert_eq!(p.site_column.as_deref(), Some("site"));
        assert!(p
            .variables
            .iter()
            .any(|v| v.name == "Qle" && v.column.as_deref() == Some("Qle")));
        let out = convert(
            &src,
            &dir.join("Observation"),
            &ConvertOptions {
                time_column: "time".into(),
                site_column: Some("site".into()),
                site_name: None,
                utc_offset: None,
                flux_gapfill: false,
                utc_offset_column: None,
                variables: vec![],
            },
        )
        .unwrap();
        assert_eq!(out.len(), 2);
        let f = netcdf::open(dir.join("Observation/A_Flux.nc")).unwrap();
        assert_eq!(
            f.variable("time")
                .unwrap()
                .attribute_value("units")
                .unwrap()
                .unwrap(),
            netcdf::AttributeValue::Str("seconds since 2020-01-01 08:00:00".into())
        );
        assert_eq!(
            f.variable("Qle").unwrap().get_values::<f64, _>(..).unwrap(),
            vec![10.0, FILL]
        );
        assert_eq!(
            f.variable("Qle_qc")
                .unwrap()
                .get_values::<f64, _>(..)
                .unwrap(),
            vec![0.0, 1.0]
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fluxnet_and_chinese_observations_use_the_source_qc_and_utc() {
        let _netcdf_guard = crate::netcdf_test_guard();
        let dir = std::env::temp_dir().join(format!("colm_obs_flux_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let src = dir.join("obs.csv");
        fs::write(&src, "\u{feff}# station file\n站号,TIMESTAMP_START,时区,LE_F_MDS,LE_F_MDS_QC,LE,感热通量,感热通量质控,NEE_VUT_REF,NEE_VUT_REF_QC\n\
            \"站,\"\"甲\"\"\",202407010800,8,101,1,NA,20,0,-2,1\n\
            \"站,\"\"甲\"\"\",2024-07-01T08:30:00+08:00,8,120,0,120,23,1,-1,0\n").unwrap();
        let probe = probe(&src, false).unwrap();
        assert_eq!(probe.sites[0].id, "站,\"甲\"");
        assert_eq!(probe.sites[0].start.as_deref(), Some("2024-07-01 00:00:00"));
        let le = probe.variables.iter().find(|v| v.name == "Qle").unwrap();
        assert_eq!(le.column.as_deref(), Some("LE"));
        assert!(le.qc_column.is_none());
        let out = convert_checked(
            &src,
            &dir.join("Observation"),
            &ConvertOptions {
                time_column: probe.time_column.unwrap(),
                site_column: probe.site_column,
                site_name: None,
                utc_offset: None,
                flux_gapfill: false,
                utc_offset_column: None,
                variables: vec![],
            },
            true,
        )
        .unwrap();
        let file = netcdf::open(&out[0].path).unwrap();
        assert_eq!(
            global_text_attr(&file, "time_basis").as_deref(),
            Some("UTC")
        );
        assert_eq!(
            file.variable("Qle")
                .unwrap()
                .get_values::<f64, _>(..)
                .unwrap(),
            vec![FILL, 120.]
        );
        assert_eq!(
            file.variable("Qh_qc")
                .unwrap()
                .get_values::<f64, _>(..)
                .unwrap(),
            vec![0., 1.]
        );
        assert_eq!(
            text_attr(&file, "NEE_qc", "source_column").as_deref(),
            Some("NEE_VUT_REF_QC")
        );
        assert_eq!(
            file.variable("NEE_qc")
                .unwrap()
                .get_values::<f64, _>(..)
                .unwrap(),
            vec![1., 0.]
        );
        drop(file);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn observation_clear_offset_and_use_paired_station_name() {
        let _netcdf_guard = crate::netcdf_test_guard();
        let dir = std::env::temp_dir().join(format!("colm_obs_pair_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let src = dir.join("FLX_CN-ABC_FLUXNET-CH4_hourly.csv");
        fs::write(&src, "time,utc_offset,H\n202407010800,8,10\n").unwrap();
        let mut options = ConvertOptions {
            time_column: "time".into(),
            site_column: None,
            site_name: Some("CN-ABC".into()),
            utc_offset: Some(0.0),
            flux_gapfill: false,
            utc_offset_column: Some(String::new()),
            variables: vec![],
        };
        let out = convert_checked(&src, &dir, &options, true).unwrap();
        assert_eq!(out[0].path, dir.join("CN-ABC_Flux.nc"));
        assert_eq!(out[0].start, "2024-07-01 08:00:00");
        options.utc_offset_column = None;
        let auto = convert_checked(&src, &dir, &options, true).unwrap();
        assert_eq!(auto[0].start, "2024-07-01 00:00:00");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn observation_checks_all_destinations_and_values_before_installing_any() {
        let _netcdf_guard = crate::netcdf_test_guard();
        let dir = std::env::temp_dir().join(format!("colm_obs_batch_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let src = dir.join("obs.csv");
        let dst = dir.join("Observation");
        fs::create_dir(&dst).unwrap();
        let options = ConvertOptions {
            time_column: "time".into(),
            site_column: Some("site".into()),
            site_name: None,
            utc_offset: None,
            flux_gapfill: false,
            utc_offset_column: None,
            variables: vec![],
        };
        fs::write(&src, "time,site,H\n202407010800,A,10\n202407010800,B,11\n").unwrap();
        let a = dst.join("A_Flux.nc");
        let b = dst.join("B_Flux.nc");
        fs::write(&b, b"prior B").unwrap();
        let err = convert(&src, &dst, &options).unwrap_err();
        assert!(err.to_string().contains("B_Flux.nc"));
        assert!(!a.exists());
        fs::write(&a, b"prior A").unwrap();
        fs::write(&src, "time,site,H\n202407010800,A,10\n202407010800,B,bad\n").unwrap();
        assert!(convert_checked(&src, &dst, &options, true).is_err());
        assert_eq!(fs::read(&a).unwrap(), b"prior A");
        assert_eq!(fs::read(&b).unwrap(), b"prior B");
        assert_eq!(fs::read_dir(&dst).unwrap().count(), 2);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn observation_manual_offset_only_applies_without_explicit_offsets() {
        let _netcdf_guard = crate::netcdf_test_guard();
        let dir = std::env::temp_dir().join(format!("colm_obs_tz_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let src = dir.join("obs.csv");
        let mut options = ConvertOptions {
            time_column: "TIMESTAMP_END".into(),
            site_column: Some("site".into()),
            site_name: None,
            utc_offset: Some(5.5),
            flux_gapfill: false,
            utc_offset_column: Some("LocalHours".into()),
            variables: vec![],
        };
        fs::write(&src, "TIMESTAMP_END,site,LocalHours,LE\n202407010530,A,,10\n202407010800,B,8,11\n202407010000Z,C,,12\n").unwrap();
        let out = convert_checked(&src, &dir.join("Observation"), &options, true).unwrap();
        assert_eq!(out.len(), 3);
        for result in out {
            assert_eq!(result.start, "2024-07-01 00:00:00");
            let f = netcdf::open(result.path).unwrap();
            assert_eq!(
                global_text_attr(&f, "obs_time_label_position").as_deref(),
                Some("end")
            );
            assert_eq!(global_text_attr(&f, "time_basis").as_deref(), Some("UTC"));
        }
        options.utc_offset = Some(15.);
        assert!(convert(&src, &dir, &options)
            .unwrap_err()
            .to_string()
            .contains("UTC offset"));
        options.utc_offset_column = Some("wrong".into());
        assert!(convert(&src, &dir, &options)
            .unwrap_err()
            .to_string()
            .contains("wrong"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn rejects_inconsistent_clocks_bad_values_and_unqualified_filled_flux() {
        let _netcdf_guard = crate::netcdf_test_guard();
        let dir = std::env::temp_dir().join(format!("colm_obs_format_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let src = dir.join("obs.csv");
        let options = ConvertOptions {
            time_column: "time".into(),
            site_column: None,
            site_name: None,
            utc_offset: None,
            flux_gapfill: false,
            utc_offset_column: None,
            variables: vec![],
        };
        for (text, expected) in [
            ("time,utc_offset,H\n202407010800Z,8,10\n", "disagrees"),
            (
                "time,H\n202407010000Z,10\n202407010800+0800,20\n",
                "duplicate timestamps",
            ),
            (
                "time,H\n202407010000Z,10\n202407010800,20\n",
                "mixes timestamps",
            ),
            ("time,H,h\n202407010000,10,20\n", "duplicate column"),
            ("time,H\n202407010000,10,20\n", "line 2"),
            ("# comment\ntime,H\n202407010000,oops\n", "line 3 column"),
            ("time,H,H_QC\n202407010000,42,1.5\n", "QC column"),
        ] {
            fs::write(&src, text).unwrap();
            let err = convert(&src, &dir.join("Observation"), &options).unwrap_err();
            assert!(format!("{err:#}").contains(expected), "{err:#}");
        }
        fs::write(&src, "time,H_F_MDS\n202407010000,23\n").unwrap();
        assert!(probe(&src, false)
            .unwrap()
            .variables
            .iter()
            .all(|v| v.column.is_none()));
        let explicit = ConvertOptions {
            variables: vec![VariableChoice {
                name: "Qh".into(),
                column: "H_F_MDS".into(),
                qc_column: None,
            }],
            ..options
        };
        assert!(convert(&src, &dir.join("Observation"), &explicit)
            .unwrap_err()
            .to_string()
            .contains("source QC"));
        assert!(!dir.join("Observation/obs_Flux.nc").exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn custom_station_codes_allow_column_selection_before_grouping() {
        let dir = std::env::temp_dir().join(format!("colm_obs_custom_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let src = dir.join("observations.csv");
        let text = "time,towerTag,Qle\n202407010000,001,10\n202407010000,002,20\n";
        fs::write(&src, text).unwrap();
        assert!(probe(&src, false)
            .unwrap_err()
            .to_string()
            .contains("duplicate"));
        let p = probe(&src, true).unwrap();
        assert!(p.sites.is_empty());
        assert!(p
            .variables
            .iter()
            .any(|v| v.column.as_deref() == Some("Qle")));
        fs::write(&src, text.replace("towerTag", "站点编码")).unwrap();
        let grouped = probe(&src, false).unwrap();
        assert_eq!(grouped.sites.len(), 2);
        assert_eq!(grouped.sites[0].id, "001");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rejects_invalid_or_ambiguous_times() {
        let _netcdf_guard = crate::netcdf_test_guard();
        assert!(parse_time("2021-02-29 00:00:00").is_err());
        assert!(parse_time("2020-02-29 24:00:00").is_err());
        assert_eq!(
            parse_time("2020/02/29T00:00:00.500Z")
                .unwrap()
                .local_seconds,
            parse_time("2020-02-29 00:00:00").unwrap().local_seconds
        );

        let dir = std::env::temp_dir().join(format!("colm_obs_reject_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let src = dir.join("obs.csv");
        fs::write(
            &src,
            "time,site,Qle\n2020-01-01 00:00:00,A,10\n2020-01-01 00:30:00,a,11\n",
        )
        .unwrap();
        let options = ConvertOptions {
            time_column: "time".into(),
            site_column: Some("site".into()),
            site_name: None,
            utc_offset: None,
            flux_gapfill: false,
            utc_offset_column: None,
            variables: vec![VariableChoice {
                name: "Qle".into(),
                column: "Qle".into(),
                qc_column: Some("bad_qc".into()),
            }],
        };
        assert!(convert(&src, &dir.join("Observation"), &options)
            .unwrap_err()
            .to_string()
            .contains("QC column"));
        let options = ConvertOptions {
            variables: vec![],
            ..options
        };
        assert!(convert(&src, &dir.join("Observation"), &options)
            .unwrap_err()
            .to_string()
            .contains("both map to output"));
        let _ = fs::remove_dir_all(&dir);
    }

    /// 只做转换，不在这里拿 netcdf 测试锁 —— 调用方要一直持有到读完文件，
    /// 否则中途别的测试可能插进来。`tag` 用来隔离临时目录。
    fn convert_one(tag: &str, csv: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "colm_obs_{tag}_{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let src = dir.join("obs.csv");
        fs::write(&src, csv).unwrap();
        convert(
            &src,
            &dir.join("Observation"),
            &ConvertOptions {
                time_column: "time".into(),
                site_column: Some("site".into()),
                site_name: None,
                utc_offset: None,
                flux_gapfill: false,
                utc_offset_column: None,
                variables: vec![],
            },
        )
        .unwrap();
        dir
    }

    fn text_attr(f: &netcdf::File, variable: &str, attribute: &str) -> Option<String> {
        match f.variable(variable)?.attribute_value(attribute)?.ok()? {
            netcdf::AttributeValue::Str(text) => Some(text),
            _ => None,
        }
    }

    fn global_text_attr(f: &netcdf::File, attribute: &str) -> Option<String> {
        match f.attribute(attribute)?.value().ok()? {
            netcdf::AttributeValue::Str(text) => Some(text),
            _ => None,
        }
    }

    #[test]
    fn converts_declared_units_and_records_the_source_units() {
        let _netcdf_guard = crate::netcdf_test_guard();
        // `Qle [kW/m2]` 的 0.1 是 100 W/m²。只改箭头不换数会让指标差 1000 倍，
        // 而文件本身完全合法 —— 这是导入路径最危险的一类错误。
        let dir = convert_one(
            "units",
            "time,site,Qle [kW/m2],Qle_qc\n\
             2020-01-01 00:00:00,A,0.1,0\n\
             2020-01-01 00:30:00,A,,0\n",
        );
        let path = dir.join("Observation/A_Flux.nc");
        let f = netcdf::open(&path).unwrap();
        assert_eq!(
            text_attr(&f, "Qle", "units").as_deref(),
            Some("W/m2"),
            "文件里必须写规范单位"
        );
        assert_eq!(
            text_attr(&f, "Qle", "source_units").as_deref(),
            Some("kW/m2"),
            "原始单位要留在文件里，导出与排错都靠它"
        );
        assert_eq!(
            text_attr(&f, "Qle_qc", "qc_kind").as_deref(),
            Some("source"),
            "列头带 QC 列时来源是 source"
        );
        assert_eq!(
            text_attr(&f, "Qle", "source_column").as_deref(),
            Some("Qle")
        );
        assert_eq!(
            f.variable("Qle").unwrap().get_values::<f64, _>(..).unwrap(),
            vec![100.0, FILL],
            "缺测要被保留为 FILL，不能参与换算"
        );
        assert_eq!(
            f.variable("Qle").unwrap().fill_value::<f64>().unwrap(),
            Some(FILL),
            "fill 值要通过声明的 fill API 写入并能读回"
        );
        assert_eq!(
            global_text_attr(&f, "obs_time_label_position").as_deref(),
            Some("start"),
            "导入表格的时间列按区间起点解释，口径要写进文件"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn refuses_units_it_cannot_convert_and_names_the_column() {
        let _netcdf_guard = crate::netcdf_test_guard();
        let dir = std::env::temp_dir().join(format!(
            "colm_obs_bad_units_{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let src = dir.join("obs.csv");
        fs::write(&src, "time,site,Qle [furlongs]\n2020-01-01 00:00:00,A,1\n").unwrap();
        let error = convert(
            &src,
            &dir.join("Observation"),
            &ConvertOptions {
                time_column: "time".into(),
                site_column: Some("site".into()),
                site_name: None,
                utc_offset: None,
                flux_gapfill: false,
                utc_offset_column: None,
                variables: vec![],
            },
        )
        .expect_err("未知单位必须拒绝，不能只改标签");
        let message = format!("{error:#}");
        assert!(message.contains("furlongs"), "{message}");
        assert!(message.contains("Qle"), "报错要点名列与变量：{message}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn generated_qc_is_marked_as_a_validity_mask() {
        let _netcdf_guard = crate::netcdf_test_guard();
        // 没有 QC 列时生成的是「值在不在」的掩码，不是仪器质量。
        // 评估侧据此写 generated_validity，而不是 measured_only。
        let dir = convert_one(
            "generated_qc",
            "time,site,Qle\n2020-01-01 00:00:00,A,10\n2020-01-01 00:30:00,A,\n",
        );
        let f = netcdf::open(dir.join("Observation/A_Flux.nc")).unwrap();
        assert_eq!(
            text_attr(&f, "Qle_qc", "qc_kind").as_deref(),
            Some("generated_validity")
        );
        assert!(
            text_attr(&f, "Qle_qc", "source").is_some_and(|source| source.starts_with("generated")),
            "旧的 source 说明要保留"
        );
        assert_eq!(
            f.variable("Qle_qc")
                .unwrap()
                .get_values::<f64, _>(..)
                .unwrap(),
            vec![0.0, 1.0]
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn refuses_existing_observation_outputs_until_overwrite() {
        let _netcdf_guard = crate::netcdf_test_guard();
        let dir = convert_one(
            "overwrite",
            "time,site,Qle\n2020-01-01 00:00:00,A,10\n2020-01-01 00:30:00,A,11\n",
        );
        let src = dir.join("obs.csv");
        let options = ConvertOptions {
            time_column: "time".into(),
            site_column: Some("site".into()),
            site_name: None,
            utc_offset: None,
            flux_gapfill: false,
            utc_offset_column: None,
            variables: vec![],
        };
        let error = convert(&src, &dir.join("Observation"), &options)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("Output already exists"),
            "已有观测产物必须默认拒绝：{error}"
        );
        // 明确 overwrite 才替换；成功后产物仍可读。
        convert_checked(&src, &dir.join("Observation"), &options, true).unwrap();
        assert!(netcdf::open(dir.join("Observation/A_Flux.nc")).is_ok());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn hard_link_errors_preserve_competing_output_and_cleanup_staging() {
        use std::io::ErrorKind;
        let dir = std::env::temp_dir().join(format!(
            "colm_obs_link_error_{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let destination = dir.join("A_Flux.nc");
        for kind in [ErrorKind::Unsupported, ErrorKind::PermissionDenied] {
            for competing in [false, true] {
                let staging = unique_tmp_path(&destination);
                fs::write(&staging, b"new output").unwrap();
                let pending = PendingOutput::new(staging.clone());
                let error =
                    install_converted_file_with_link(pending.path(), &destination, |_, target| {
                        if competing {
                            fs::write(target, b"competing output")?;
                        }
                        Err(std::io::Error::new(kind, "injected link failure"))
                    })
                    .unwrap_err();
                assert_eq!(error.downcast_ref::<std::io::Error>().unwrap().kind(), kind);
                assert!(
                    error
                        .to_string()
                        .contains("Cannot install without risking an overwrite"),
                    "{error}"
                );
                assert!(
                    staging.exists(),
                    "failed publication leaves staging to its owner"
                );
                drop(pending);
                assert!(!staging.exists(), "RAII removes staging after failure");
                if competing {
                    assert_eq!(fs::read(&destination).unwrap(), b"competing output");
                    fs::remove_file(&destination).unwrap();
                } else {
                    assert!(
                        !destination.exists(),
                        "unsupported links must not fall back to publication"
                    );
                }
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
