//! CSV/TXT forcing import for one or many point sites.
//!
//! A table is only an ingestion format.  Each site is split into a standard
//! point NetCDF file, then the existing gap-repair pipeline owns interpolation,
//! ERA5-Land correction, and provenance.  Keeping that boundary prevents CSV
//! and NetCDF inputs from acquiring different scientific behaviour.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};

use crate::check::cadence_problem;
use crate::convert::{canonical_units, Heights};
use crate::gapfill::decide_timezone_with_solar;
use crate::slots::SLOTS;

#[path = "station_match.rs"]
mod station_match;
pub use station_match::{guess_slots, ColumnScan, ColumnStats};

const MAX_SITE_STEPS: usize = 10_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LandCoverScheme {
    Igbp,
    Usgs,
    Pft,
    Pc,
    Urban,
}

impl LandCoverScheme {
    pub fn parse(value: &str) -> Result<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "igbp" => Ok(Self::Igbp),
            "usgs" => Ok(Self::Usgs),
            "pft" => Ok(Self::Pft),
            "pc" => Ok(Self::Pc),
            "urban" => Ok(Self::Urban),
            other => bail!("unsupported land-cover scheme {other:?}"),
        }
    }

    fn validate(self, site: &str, value: i32) -> Result<()> {
        let (name, range) = match self {
            Self::Usgs => ("USGS", 1..=24),
            Self::Urban => ("LCZ", 1..=10),
            Self::Igbp | Self::Pft | Self::Pc => ("IGBP", 1..=17),
        };
        if !range.contains(&value) {
            bail!("site {site:?} {name} class {value} is outside {range:?}");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabularColumn {
    pub name: String,
    pub units: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TabularSiteProbe {
    pub id: String,
    pub rows: usize,
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    pub landtype: Option<i32>,
    pub start: Option<String>,
    pub end: Option<String>,
    pub step_seconds: Option<i64>,
    pub inserted_steps: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TabularSlotGuess {
    pub review: Vec<String>,
    pub height: Option<f64>,
    pub index: usize,
    pub meaning: &'static str,
    pub optional: bool,
    pub column: Option<String>,
    pub units: Option<String>,
    pub units_inferred: bool,
    pub wants: &'static str,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TabularProbe {
    pub stats: Vec<ColumnStats>,
    pub delimiter: &'static str,
    pub columns: Vec<TabularColumn>,
    pub preview: Vec<Vec<String>>,
    pub rows: usize,
    pub site_column: Option<String>,
    pub time_column: Option<String>,
    pub latitude_column: Option<String>,
    pub longitude_column: Option<String>,
    pub landtype_column: Option<String>,
    pub utc_offset_column: Option<String>,
    pub site_error: Option<String>,
    pub sites: Vec<TabularSiteProbe>,
    pub slots: Vec<TabularSlotGuess>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabularSlot {
    pub index: usize,
    pub column: String,
    pub source_units: String,
    pub also_add: Vec<String>,
}

impl TabularSlot {
    pub fn new(index: usize, column: impl Into<String>, units: impl Into<String>) -> Self {
        Self {
            index,
            column: column.into(),
            source_units: units.into(),
            also_add: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct TabularPlan {
    pub time_column: String,
    pub site_column: Option<String>,
    pub latitude_column: Option<String>,
    pub longitude_column: Option<String>,
    pub landtype_column: Option<String>,
    pub utc_offset_column: Option<String>,
    pub manual_utc_offset: Option<f64>,
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    /// Explicit step wins over inference. This is necessary when the table has
    /// only two records separated by a missing row: the intended cadence cannot
    /// be recovered from those two timestamps alone.
    pub step_seconds: Option<i64>,
    /// The selected kernel/subgrid scheme decides how a numeric classification
    /// column is interpreted. Without it a value such as 20 is ambiguous.
    pub land_cover_scheme: Option<LandCoverScheme>,
    pub heights: Option<Heights>,
    pub slots: Vec<TabularSlot>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ImportedTableSite {
    pub site: String,
    pub safe_site: String,
    pub staged_path: PathBuf,
    pub final_path: PathBuf,
    pub rows: usize,
    pub inserted_steps: usize,
    pub latitude: f64,
    pub longitude: f64,
    pub landtype: Option<i32>,
    /// `None` means explicit timestamp offsets varied over the series.
    pub timezone_offset_hours: Option<f64>,
    pub timezone_source: String,
    pub start_utc: i64,
    pub end_utc: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delimiter {
    Comma,
    Tab,
    Semicolon,
    Whitespace,
}

impl Delimiter {
    pub fn name(self) -> &'static str {
        match self {
            Self::Comma => "comma",
            Self::Tab => "tab",
            Self::Semicolon => "semicolon",
            Self::Whitespace => "whitespace",
        }
    }

    fn character(self) -> Option<char> {
        match self {
            Self::Comma => Some(','),
            Self::Tab => Some('\t'),
            Self::Semicolon => Some(';'),
            Self::Whitespace => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Row {
    pub line: usize,
    pub cells: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Table {
    pub delimiter: Delimiter,
    pub columns: Vec<TabularColumn>,
    pub rows: Vec<Row>,
}

pub const SITE_ALIASES: &[&str] = &[
    "site_id",
    "station_id",
    "站号",
    "站点编号",
    "站点ID",
    "站点代码",
    "站点编码",
    "测站编号",
    "site",
    "station",
    "站点",
    "站名",
    "站点名称",
    "site_name",
];

pub fn probe_table(path: &Path) -> Result<TabularProbe> {
    probe_table_impl(path, false)
}

/// Keep the column picker available when inferred site/time columns are wrong.
pub fn preview_table(path: &Path) -> Result<TabularProbe> {
    probe_table_impl(path, true)
}

fn probe_table_impl(path: &Path, preview: bool) -> Result<TabularProbe> {
    let table = read_table(path)?;
    let names = table
        .columns
        .iter()
        .map(|column| column.name.clone())
        .collect::<Vec<_>>();
    let site_column = guess_column(&names, SITE_ALIASES);
    let time_column = guess_column(
        &names,
        &[
            "TIMESTAMP_START",
            "time",
            "timestamp",
            "datetime",
            "date_time",
            "日期时间",
            "观测时间",
            "时间戳",
            "时间",
            "TIMESTAMP_END",
            "date",
            "日期",
        ],
    );
    let latitude_column = guess_column(
        &names,
        &[
            "latitude",
            "lat",
            "site_latitude",
            "纬度",
            "站点纬度",
            "北纬",
        ],
    );
    let longitude_column = guess_column(
        &names,
        &[
            "longitude",
            "lon",
            "lng",
            "site_longitude",
            "经度",
            "站点经度",
            "东经",
        ],
    );
    let landtype_column = guess_column(
        &names,
        &[
            "landtype",
            "land_type",
            "land_cover",
            "landcover",
            "igbp",
            "usgs",
            "classification",
            "地类",
            "地类编号",
            "土地覆盖",
            "土地覆盖类型",
            "地表覆盖",
            "地表类型",
        ],
    );
    let utc_offset_column = guess_column(
        &names,
        &[
            "utc_offset",
            "utc_offset_hours",
            "timezone_offset",
            "tz_offset",
            "时区",
            "UTC偏移",
            "UTC偏移小时",
            "时区偏移",
        ],
    );
    let (sites, site_error) = match probe_sites(
        path,
        &table,
        ProbeSiteColumns {
            site: site_column.as_deref(),
            time: time_column.as_deref(),
            utc_offset: utc_offset_column.as_deref(),
            latitude: latitude_column.as_deref(),
            longitude: longitude_column.as_deref(),
            landtype: landtype_column.as_deref(),
        },
    ) {
        Ok(sites) => (sites, None),
        Err(error) if preview => (vec![], Some(format!("{error:#}"))),
        Err(error) => return Err(error),
    };
    let stats = (0..table.columns.len())
        .map(|i| {
            let mut scan = ColumnScan::default();
            for row in &table.rows {
                let raw = row.cells[i].trim();
                scan.push(if is_missing(raw) {
                    Some(f64::NAN)
                } else {
                    raw.parse::<f64>().ok().filter(|v| v.is_finite())
                });
            }
            scan.finish()
        })
        .collect::<Vec<_>>();
    let mut slots = guess_slots(&table.columns, &stats);
    if sites.len() == 1 {
        station_match::check_sun(
            &table,
            &sites[0],
            time_column.as_deref(),
            utc_offset_column.as_deref(),
            &mut slots,
        );
    }
    Ok(TabularProbe {
        stats,
        delimiter: table.delimiter.name(),
        columns: table.columns,
        preview: table
            .rows
            .iter()
            .take(5)
            .map(|row| row.cells.clone())
            .collect(),
        rows: table.rows.len(),
        site_column,
        time_column,
        latitude_column,
        longitude_column,
        landtype_column,
        utc_offset_column,
        site_error,
        sites,
        slots,
    })
}

pub fn import_table(
    path: &Path,
    destination: &Path,
    plan: &TabularPlan,
) -> Result<Vec<ImportedTableSite>> {
    import_table_with_external(path, destination, plan, &[])
}

/// Missing required variables are only staged when the caller explicitly requests an external source.
pub fn import_table_with_external(
    path: &Path,
    destination: &Path,
    plan: &TabularPlan,
    external_slots: &[usize],
) -> Result<Vec<ImportedTableSite>> {
    import_table_with_fallback(path, destination, plan, external_slots, None)
}

/// Keep a second, measured RH or VPD series for subsequent Qair gap repair.
pub fn import_table_with_fallback(
    path: &Path,
    destination: &Path,
    plan: &TabularPlan,
    external_slots: &[usize],
    fallback: Option<(&str, &str)>,
) -> Result<Vec<ImportedTableSite>> {
    let table = read_table(path)?;
    validate_plan(&table, plan, external_slots)?;
    let time_index = column_index(&table, &plan.time_column)?;
    let site_index = plan
        .site_column
        .as_deref()
        .map(|name| column_index(&table, name))
        .transpose()?;
    let latitude_index = plan
        .latitude_column
        .as_deref()
        .map(|name| column_index(&table, name))
        .transpose()?;
    let longitude_index = plan
        .longitude_column
        .as_deref()
        .map(|name| column_index(&table, name))
        .transpose()?;
    let landtype_index = plan
        .landtype_column
        .as_deref()
        .map(|name| column_index(&table, name))
        .transpose()?;
    let offset_index = plan
        .utc_offset_column
        .as_deref()
        .map(|name| column_index(&table, name))
        .transpose()?;
    let fallback = if let Some((name, units)) = fallback {
        let q = plan
            .slots
            .iter()
            .find(|s| s.index == 2 && s.also_add.is_empty())
            .context("humidity fallback requires a direct Qair source")?;
        let index = column_index(&table, name)?;
        if [
            Some(time_index),
            site_index,
            latitude_index,
            longitude_index,
            landtype_index,
            offset_index,
        ]
        .contains(&Some(index))
            || plan
                .slots
                .iter()
                .any(|s| s.column == name || s.also_add.iter().any(|n| n == name))
        {
            bail!("humidity fallback {name:?} is already used by another mapping");
        }
        let aux = crate::units::humidity_fallback_name(&q.column, &q.source_units, name, units)?;
        Some((index, units, aux))
    } else {
        None
    };
    let fallback_site = fallback_site_name(path)?;
    let mut groups = BTreeMap::<String, Vec<&Row>>::new();
    for row in &table.rows {
        let site = match site_index {
            Some(index) => {
                let value = row.cells[index].trim();
                if value.is_empty() {
                    bail!("line {} has an empty site identifier", row.line);
                }
                value
            }
            None => &fallback_site,
        };
        groups.entry(site.to_string()).or_default().push(row);
    }
    if groups.is_empty() {
        bail!("{} contains no data rows", path.display());
    }
    let single_site = groups.len() == 1;
    if !single_site && (latitude_index.is_none() || longitude_index.is_none()) {
        bail!(
            "a table with multiple sites must provide latitude and longitude columns; one fallback coordinate cannot safely describe every site"
        );
    }

    let mut safe_names = BTreeMap::<String, String>::new();
    for site in groups.keys() {
        let safe = safe_site_name(site)?;
        if let Some(other) = safe_names.insert(safe.to_ascii_lowercase(), site.clone()) {
            bail!("site names {other:?} and {site:?} both normalize to {safe:?}");
        }
    }

    // Pending repairs from a previous import must keep reading that import's exact inputs.
    let root = destination.join(".colm-tabular");
    std::fs::create_dir_all(&root)?;
    if std::fs::symlink_metadata(&root)?.is_symlink() {
        bail!(
            "staging directory cannot be a symbolic link: {}",
            root.display()
        );
    }
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    let staging = root.join(format!("{}-{nonce}", std::process::id()));
    std::fs::create_dir(&staging)
        .with_context(|| format!("cannot create {}", staging.display()))?;

    let mut imported = Vec::with_capacity(groups.len());
    for (site, rows) in groups {
        let safe_site = safe_site_name(&site)?;
        let latitude = consistent_number(&rows, latitude_index, "latitude")?
            .or(plan.latitude.filter(|_| single_site))
            .with_context(|| {
                format!("site {site:?} has no latitude column or fallback latitude")
            })?;
        let longitude = consistent_number(&rows, longitude_index, "longitude")?
            .or(plan.longitude.filter(|_| single_site))
            .with_context(|| {
                format!("site {site:?} has no longitude column or fallback longitude")
            })?;
        if !(-90.0..=90.0).contains(&latitude) {
            bail!("site {site:?} latitude {latitude} is outside -90..=90");
        }
        if !(-180.0..=180.0).contains(&longitude) {
            bail!("site {site:?} longitude {longitude} is outside -180..=180");
        }
        let landtype = consistent_integer(&rows, landtype_index, "landtype")?;
        if let Some(value) = landtype {
            let scheme = plan.land_cover_scheme.context(
                "a land-cover column needs the selected scheme (IGBP/USGS/PFT/PC/Urban)",
            )?;
            scheme.validate(&site, value)?;
        }
        let interval = paired_interval(&table, time_index, &rows)?;
        if let (Some(actual), Some(requested)) = (interval, plan.step_seconds) {
            if actual != requested {
                bail!("site {site:?} TIMESTAMP_START/END interval is {actual}s but the requested step is {requested}s");
            }
        }
        let mut records = Vec::with_capacity(rows.len());
        let mut resolved_row_offsets = Vec::new();
        let mut saw_timestamp_offset = false;
        let mut saw_column_offset = false;
        for row in &rows {
            let parsed = parse_timestamp(&row.cells[time_index]).with_context(|| {
                format!(
                    "line {} has unsupported timestamp {:?}",
                    row.line, row.cells[time_index]
                )
            })?;
            let column_offset = offset_index
                .map(|index| parse_offset_cell(row, index))
                .transpose()?
                .flatten();
            if let (Some(timestamp), Some(column)) = (parsed.offset_seconds, column_offset) {
                if timestamp != column {
                    bail!(
                        "line {} timestamp UTC offset disagrees with the UTC offset column",
                        row.line
                    );
                }
            }
            saw_timestamp_offset |= parsed.offset_seconds.is_some();
            saw_column_offset |= column_offset.is_some();
            let resolved = parsed.offset_seconds.or(column_offset);
            resolved_row_offsets.push(resolved);
            records.push((row, parsed, resolved));
        }
        let has_explicit = resolved_row_offsets.iter().any(Option::is_some);
        let all_explicit = resolved_row_offsets.iter().all(Option::is_some);
        if has_explicit && !all_explicit {
            bail!("site {site:?} mixes rows with and without UTC offsets; make every row explicit");
        }
        let mut by_time = BTreeMap::<i64, &Row>::new();
        for (row, parsed, row_offset) in records {
            let offset = row_offset.unwrap_or(0);
            let utc = parsed.local_seconds - offset;
            if let Some(previous) = by_time.insert(utc, row) {
                bail!(
                    "site {site:?} has duplicate timestamp at lines {} and {} after UTC normalization",
                    previous.line,
                    row.line
                );
            }
        }
        if by_time.len() < 2 {
            bail!("site {site:?} needs at least two timestamps");
        }
        let observed_times = by_time.keys().copied().collect::<Vec<_>>();
        let step =
            match interval.or(plan.step_seconds) {
                Some(value) => validate_step(value)?,
                None => validate_step(infer_step(&observed_times).with_context(|| {
                    format!("cannot infer a uniform time step for site {site:?}")
                })?)?,
            };
        for pair in observed_times.windows(2) {
            let difference = pair[1] - pair[0];
            if difference <= 0 || difference % step != 0 {
                bail!(
                    "site {site:?} timestamp difference {difference}s is off the inferred {step}s cadence; correct the timestamp or choose an explicit valid cadence"
                );
            }
        }
        let start = observed_times[0];
        let end = *observed_times.last().unwrap();
        let steps = checked_step_count(start, end, step, by_time.len())?;
        let (fallback_offset, timezone_source, timezone_confidence, timezone_conflict) =
            if all_explicit {
                let source = if saw_timestamp_offset {
                    "timestamp_offset"
                } else if saw_column_offset {
                    "table_offset_column"
                } else {
                    unreachable!()
                };
                (0_i64, source.to_string(), "high", false)
            } else {
                let swdown = tabular_support_values(
                    &table, &by_time, start, step, steps, plan, 7, &mut None,
                )?;
                let shift = if interval_label(&plan.time_column) == "start" {
                    step / 2
                } else {
                    -step / 2
                };
                let local_times = (0..steps)
                    .map(|i| start + i as i64 * step + shift)
                    .collect::<Vec<_>>();
                let decision = decide_timezone_with_solar(
                    plan.manual_utc_offset,
                    None,
                    Some(longitude),
                    &local_times,
                    &swdown,
                )?;
                let source = if plan.manual_utc_offset.is_some() {
                    "manual_override"
                } else {
                    decision.source.as_str()
                };
                (
                    (decision.offset_hours * 3600.0).round() as i64,
                    source.to_string(),
                    decision.confidence.as_str(),
                    decision.conflict,
                )
            };
        // A common offset leaves the cadence and missing intervals unchanged.
        let start = start - fallback_offset;
        let end = end - fallback_offset;
        if fallback_offset != 0 {
            by_time = by_time
                .into_iter()
                .map(|(time, row)| (time - fallback_offset, row))
                .collect();
        }
        let inserted_steps = steps - by_time.len();
        let staged_path = staging.join(format!("{safe_site}_Met.nc"));
        let final_path = destination.join(format!("{safe_site}_Met.nc"));
        let resolved_offset = if all_explicit {
            explicit_common_offset(&resolved_row_offsets)
        } else {
            Some(fallback_offset as f64 / 3600.0)
        };
        write_site_file(
            path,
            &table,
            &staged_path,
            &site,
            latitude,
            longitude,
            landtype,
            start,
            step,
            steps,
            &by_time,
            plan,
            external_slots,
            fallback,
            &timezone_source,
            resolved_offset,
            timezone_confidence,
            timezone_conflict,
        )?;
        imported.push(ImportedTableSite {
            site,
            safe_site,
            staged_path,
            final_path,
            rows: by_time.len(),
            inserted_steps,
            latitude,
            longitude,
            landtype,
            timezone_offset_hours: resolved_offset,
            timezone_source,
            start_utc: start,
            end_utc: end,
        });
    }
    Ok(imported)
}

pub fn read_table(path: &Path) -> Result<Table> {
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("cannot read {} as UTF-8 text", path.display()))?;
    let raw = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    let lines = raw
        .lines()
        .enumerate()
        .filter_map(|(index, line)| {
            let trimmed = line.trim();
            (!trimmed.is_empty() && !trimmed.starts_with('#')).then_some((index + 1, line))
        })
        .collect::<Vec<_>>();
    let Some((header_line, header)) = lines.first().copied() else {
        bail!("{} has no header row", path.display());
    };
    let delimiter = detect_delimiter(header);
    let header_cells = split_line(header, delimiter)
        .with_context(|| format!("cannot parse header at line {header_line}"))?;
    if header_cells.len() < 2 {
        bail!("{} header has fewer than two columns", path.display());
    }
    let columns = header_cells
        .iter()
        .map(|cell| split_header_units(cell))
        .collect::<Vec<_>>();
    let mut unique = BTreeSet::new();
    for column in &columns {
        if column.name.is_empty() {
            bail!("{} has an empty column name", path.display());
        }
        let key = normalize(&column.name);
        if !unique.insert(key) {
            bail!("{} has duplicate column {:?}", path.display(), column.name);
        }
    }
    let mut rows = Vec::new();
    for (line_number, line) in lines.into_iter().skip(1) {
        let cells = split_line(line, delimiter)
            .with_context(|| format!("cannot parse line {line_number}"))?;
        if cells.len() != columns.len() {
            bail!(
                "line {line_number} has {} fields but the header has {}",
                cells.len(),
                columns.len()
            );
        }
        rows.push(Row {
            line: line_number,
            cells,
        });
    }
    Ok(Table {
        delimiter,
        columns,
        rows,
    })
}

fn detect_delimiter(line: &str) -> Delimiter {
    let counts = [
        (Delimiter::Comma, count_unquoted(line, ',')),
        (Delimiter::Tab, count_unquoted(line, '\t')),
        (Delimiter::Semicolon, count_unquoted(line, ';')),
    ];
    counts
        .into_iter()
        .max_by_key(|(_, count)| *count)
        .filter(|(_, count)| *count > 0)
        .map(|(delimiter, _)| delimiter)
        .unwrap_or(Delimiter::Whitespace)
}

fn count_unquoted(line: &str, wanted: char) -> usize {
    let mut quoted = false;
    let mut count = 0;
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '"' {
            if quoted && chars.peek() == Some(&'"') {
                chars.next();
            } else {
                quoted = !quoted;
            }
        } else if !quoted && ch == wanted {
            count += 1;
        }
    }
    count
}

fn split_line(line: &str, delimiter: Delimiter) -> Result<Vec<String>> {
    let separator = delimiter.character();
    let mut cells = Vec::new();
    let mut cell = String::new();
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '"' {
            if quoted && chars.peek() == Some(&'"') {
                chars.next();
                cell.push('"');
            } else {
                quoted = !quoted;
            }
            continue;
        }
        let boundary = if let Some(separator) = separator {
            !quoted && ch == separator
        } else {
            !quoted && ch.is_whitespace()
        };
        if boundary {
            if separator.is_some() || !cell.is_empty() {
                cells.push(cell.trim().to_string());
                cell.clear();
            }
            continue;
        }
        cell.push(ch);
    }
    if quoted {
        bail!("unterminated quoted field");
    }
    if separator.is_some() || !cell.is_empty() {
        cells.push(cell.trim().to_string());
    }
    Ok(cells)
}

fn split_header_units(cell: &str) -> TabularColumn {
    let text = cell.trim();
    for (open, close) in [('[', ']'), ('(', ')'), ('（', '）'), ('【', '】')] {
        if text.ends_with(close) {
            if let Some(index) = text.rfind(open) {
                let name = text[..index].trim();
                let units = text[index + open.len_utf8()..text.len() - close.len_utf8()].trim();
                let units = match units {
                    "℃" | "°C" | "摄氏度" => "degC",
                    "％" | "百分比" => "%",
                    "帕" | "帕斯卡" => "Pa",
                    "百帕" => "hPa",
                    "千帕" => "kPa",
                    "毫米" => "mm",
                    "毫米/小时" => "mm/h",
                    "米/秒" => "m/s",
                    "瓦/平方米" => "W/m2",
                    "克/千克" => "g/kg",
                    "千克/千克" => "kg/kg",
                    other => other,
                };
                if !name.is_empty() && !units.is_empty() {
                    return TabularColumn {
                        name: name.to_string(),
                        units: Some(units.to_string()),
                    };
                }
            }
        }
    }
    TabularColumn {
        name: text.to_string(),
        units: None,
    }
}

fn normalize(value: &str) -> String {
    value
        .chars()
        .filter(|ch| ch.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Observation and forcing imports use the interval start for an unqualified time column.
pub fn interval_label(time_column: &str) -> &'static str {
    if normalize(time_column) == "timestampend" {
        "end"
    } else {
        "start"
    }
}

fn guess_column(columns: &[String], aliases: &[&str]) -> Option<String> {
    aliases.iter().find_map(|alias| {
        let wanted = normalize(alias);
        columns
            .iter()
            .find(|column| normalize(column) == wanted)
            .cloned()
    })
}

fn inferred_units(name: &str) -> Option<String> {
    let n = normalize(name);
    let unit = match n.as_str() {
        "taf" | "tafmds" => "degC",
        "rhf" | "rhfmds" => "%",
        "vpdf" | "vpdfmds" => "hPa",
        "paf" | "pafmds" => "kPa",
        "pf" | "pfmds" => "mm",
        "wsf" | "wsfmds" => "m s-1",
        "swinf" | "swinfmds" | "lwinf" | "lwinfmds" => "W m-2",
        _ => return None,
    };
    Some(unit.to_string())
}

const EAST_WIND: &[&str] = &[
    "Wind_E",
    "U",
    "U10",
    "eastward_wind",
    "wind_east",
    "东向风",
    "东西风分量",
];
const NORTH_WIND: &[&str] = &[
    "Wind_N",
    "V",
    "V10",
    "northward_wind",
    "wind_north",
    "北向风",
    "南北风分量",
];
const SCALAR_WIND: &[&str] = &[
    "Wind",
    "WS_F",
    "WS_F_MDS",
    "WS",
    "wind_speed",
    "WSPD",
    "wind_velocity",
    "风速",
    "平均风速",
];

pub(crate) fn northward_wind_name(name: &str) -> bool {
    let name = normalize(name);
    NORTH_WIND.iter().any(|alias| normalize(alias) == name)
}

pub(crate) fn validate_wind_slots<'a>(slots: impl Iterator<Item = (usize, &'a str)>) -> Result<()> {
    let mut east = None;
    let mut north = None;
    for (index, name) in slots {
        match index {
            5 => east = Some(normalize(name)),
            6 => north = Some(normalize(name)),
            _ => {}
        }
    }
    let known = |name: &str, aliases: &[&str]| aliases.iter().any(|alias| normalize(alias) == name);
    if let Some(east) = east {
        if known(&east, SCALAR_WIND) || known(&east, NORTH_WIND) {
            bail!("slot 5 requires an eastward wind component, not scalar speed or northward wind");
        }
        if let Some(north) = north {
            if north == east || known(&north, SCALAR_WIND) || known(&north, EAST_WIND) {
                bail!("slot 6 must be a distinct northward component when slot 5 is mapped; do not combine scalar speed with eastward wind");
            }
        }
    } else if let Some(name) = north {
        if name != "windn" && (known(&name, NORTH_WIND) || known(&name, EAST_WIND)) {
            bail!("wind component {name} needs a paired component; use scalar wind speed when slot 5 is empty");
        }
    }
    Ok(())
}

fn slot_aliases(index: usize) -> &'static [&'static str] {
    match index {
        1 => &[
            "Tair",
            "TA_F",
            "TA_F_MDS",
            "TA",
            "air_temperature",
            "temperature",
            "Temp",
            "T",
            "气温",
            "空气温度",
            "温度",
            "2米气温",
            "近地面气温",
        ],
        2 => &[
            "Qair",
            "QA_F",
            "QA_F_MDS",
            "Q",
            "QA",
            "VPD_F",
            "VPD_F_MDS",
            "VPD",
            "RH_F",
            "RH_F_MDS",
            "RH",
            "specific_humidity",
            "relative_humidity",
            "vapour_pressure_deficit",
            "vapor_pressure_deficit",
            "湿度",
            "humidity",
            "比湿",
            "相对湿度",
            "水汽压亏缺",
            "饱和水汽压差",
            "饱和水汽压亏缺",
        ],
        3 => &[
            "Psurf",
            "PSurf",
            "PA_F",
            "PA_F_MDS",
            "PA",
            "surface_pressure",
            "surface_air_pressure",
            "barometric_pressure",
            "station_pressure",
            "PRES",
            "BP",
            "pressure",
            "气压",
            "地面气压",
            "大气压",
            "本站气压",
            "大气压力",
        ],
        4 => &[
            "Precip",
            "Rainf",
            "P_F",
            "P_F_MDS",
            "Rain",
            "precipitation",
            "rainfall",
            "总降水",
            "降水量",
            "降雨量",
            "降水",
            "雨量",
            "降水率",
        ],
        7 => &[
            "SWdown",
            "SW_IN_F",
            "SW_IN_F_MDS",
            "SW_IN",
            "shortwave",
            "solar_radiation",
            "Rg",
            "Kdown",
            "global_radiation",
            "surface_downwelling_shortwave_flux_in_air",
            "向下短波辐射",
            "下行短波辐射",
            "短波入射辐射",
            "入射短波辐射",
            "太阳总辐射",
        ],
        8 => &[
            "LWdown",
            "LW_IN_F",
            "LW_IN_F_MDS",
            "向下长波辐射",
            "下行长波辐射",
            "大气长波辐射",
            "入射长波辐射",
            "LW_IN",
            "longwave",
            "thermal_radiation",
            "Ldown",
            "surface_downwelling_longwave_flux_in_air",
        ],
        _ => &[],
    }
}

struct ProbeSiteColumns<'a> {
    site: Option<&'a str>,
    time: Option<&'a str>,
    utc_offset: Option<&'a str>,
    latitude: Option<&'a str>,
    longitude: Option<&'a str>,
    landtype: Option<&'a str>,
}

fn fallback_site_name(path: &Path) -> Result<String> {
    let stem = path
        .file_stem()
        .and_then(|name| name.to_str())
        .filter(|name| !name.trim().is_empty())
        .context("tabular forcing filename has no usable site name")?;
    Ok(stem
        .strip_prefix("FLX_")
        .and_then(|name| name.split_once("_FLUXNET-CH4").map(|(site, _)| site))
        .filter(|site| !site.is_empty())
        .unwrap_or(stem)
        .to_string())
}

fn probe_sites(
    path: &Path,
    table: &Table,
    columns: ProbeSiteColumns<'_>,
) -> Result<Vec<TabularSiteProbe>> {
    let fallback = fallback_site_name(path)?;
    let site_index = columns
        .site
        .map(|name| column_index(table, name))
        .transpose()?;
    let time_index = columns
        .time
        .map(|name| column_index(table, name))
        .transpose()?;
    let offset_index = columns
        .utc_offset
        .map(|name| column_index(table, name))
        .transpose()?;
    let lat_index = columns
        .latitude
        .map(|name| column_index(table, name))
        .transpose()?;
    let lon_index = columns
        .longitude
        .map(|name| column_index(table, name))
        .transpose()?;
    let landtype_index = columns
        .landtype
        .map(|name| column_index(table, name))
        .transpose()?;
    let mut groups = BTreeMap::<String, Vec<&Row>>::new();
    for row in &table.rows {
        let id = match site_index {
            Some(index) => {
                let value = row.cells[index].trim();
                if value.is_empty() {
                    bail!("line {} has an empty site identifier", row.line);
                }
                value
            }
            None => &fallback,
        };
        groups.entry(id.to_string()).or_default().push(row);
    }
    groups
        .into_iter()
        .map(|(id, rows)| {
            let interval = time_index.map(|index| paired_interval(table, index, &rows)).transpose()?.flatten();
            let times = if let Some(index) = time_index {
                rows.iter()
                    .map(|row| {
                        let stamp = parse_timestamp(&row.cells[index]).with_context(|| format!("site {id:?} line {} has invalid timestamp {:?}", row.line, row.cells[index]))?;
                        let column_offset = offset_index
                            .map(|offset| parse_offset_cell(row, offset))
                            .transpose()?
                            .flatten();
                        if let (Some(timestamp), Some(column)) =
                            (stamp.offset_seconds, column_offset)
                        {
                            if timestamp != column {
                                bail!(
                                    "line {} timestamp UTC offset disagrees with the UTC offset column",
                                    row.line
                                );
                            }
                        }
                        let offset = stamp.offset_seconds.or(column_offset);
                        Ok((stamp.local_seconds, offset, row.cells[index].as_str(), row.line))
                    })
                    .collect::<Result<Vec<_>>>()?
            } else {
                Vec::new()
            };
            let has_explicit = times.iter().any(|item| item.1.is_some());
            if has_explicit && !times.iter().all(|item| item.1.is_some()) {
                bail!("site {id:?} mixes rows with and without UTC offsets; make every row explicit");
            }
            let mut normalized = times
                .iter()
                .map(|&(local, offset, raw, line)| (local - offset.unwrap_or(0), raw, line))
                .collect::<Vec<_>>();
            normalized.sort_unstable_by_key(|item| item.0);
            let seconds = normalized.iter().map(|item| item.0).collect::<Vec<_>>();
            for pair in normalized.windows(2) {
                if pair[0].0 == pair[1].0 {
                    bail!("site {id:?} has duplicate timestamp at lines {} and {} after UTC normalization; check the station and time columns", pair[0].2, pair[1].2);
                }
            }
            let (step_seconds, inserted_steps) = if seconds.len() < 2 {
                (interval, 0)
            } else {
                let step = match interval {
                    Some(step) => step,
                    None => infer_step(&seconds).with_context(|| format!("cannot infer time step for site {id:?}"))?,
                };
                for pair in normalized.windows(2) {
                    if (pair[1].0 - pair[0].0) % step != 0 {
                        bail!("site {id:?} timestamps at lines {} and {} are off the inferred {step}s cadence", pair[0].2, pair[1].2);
                    }
                }
                let steps = checked_step_count(seconds[0], seconds[seconds.len()-1], step, seconds.len())?;
                (Some(step), steps - seconds.len())
            };
            Ok(TabularSiteProbe {
                id,
                rows: rows.len(),
                latitude: consistent_number(&rows, lat_index, "latitude")?,
                longitude: consistent_number(&rows, lon_index, "longitude")?,
                landtype: consistent_integer(&rows, landtype_index, "landtype")?,
                start: normalized.first().map(|item| item.1.to_owned()),
                end: normalized.last().map(|item| item.1.to_owned()),
                step_seconds,
                inserted_steps,
            })
        })
        .collect()
}

fn validate_plan(table: &Table, plan: &TabularPlan, external_slots: &[usize]) -> Result<()> {
    column_index(table, &plan.time_column)?;
    let mut indexes = BTreeSet::new();
    for slot in &plan.slots {
        if !indexes.insert(slot.index) {
            bail!("forcing slot {} is configured more than once", slot.index);
        }
        if SLOTS.iter().all(|candidate| candidate.index != slot.index) {
            bail!("unknown CoLM forcing slot {}", slot.index);
        }
        column_index(table, &slot.column)?;
        let mut additions = BTreeSet::new();
        for extra in &slot.also_add {
            let extra = extra.trim();
            if extra.is_empty() {
                bail!("slot {} has an empty also_add column", slot.index);
            }
            column_index(table, extra)?;
            if extra == slot.column.trim() {
                bail!("slot {} uses column {:?} twice", slot.index, slot.column);
            }
            if !additions.insert(extra) {
                bail!(
                    "slot {} names also_add column {:?} more than once",
                    slot.index,
                    extra
                );
            }
        }
        if slot.source_units.trim().is_empty() {
            bail!("slot {} has no source units", slot.index);
        }
    }
    validate_wind_slots(plan.slots.iter().map(|s| (s.index, s.column.as_str())))?;
    const REQUIRED: [usize; 7] = [1, 2, 3, 4, 6, 7, 8];
    for &index in external_slots {
        if !REQUIRED.contains(&index) {
            bail!("unsupported external forcing slot {index}");
        }
        if !indexes.insert(index) {
            bail!("external forcing slot {index} is already mapped or requested twice");
        }
        if index == 6 && indexes.contains(&5) {
            bail!("external scalar wind cannot be combined with an eastward wind component");
        }
    }
    for required in REQUIRED {
        if !indexes.contains(&required) {
            bail!("required CoLM forcing slot {required} is not mapped");
        }
    }
    Ok(())
}

fn column_index(table: &Table, name: &str) -> Result<usize> {
    table
        .columns
        .iter()
        .position(|column| column.name == name)
        .with_context(|| format!("table has no column {name:?}"))
}

fn consistent_number(rows: &[&Row], index: Option<usize>, label: &str) -> Result<Option<f64>> {
    let Some(index) = index else { return Ok(None) };
    let mut answer: Option<f64> = None;
    for row in rows {
        let raw = row.cells[index].trim();
        if is_missing(raw) {
            continue;
        }
        let value: f64 = raw
            .parse()
            .with_context(|| format!("line {} {label} {raw:?} is not a number", row.line))?;
        if !value.is_finite() {
            bail!("line {} {label} is not finite", row.line);
        }
        if answer.is_some_and(|previous| (previous - value).abs() > 1e-8) {
            bail!("{label} changes within one site ({answer:?} versus {value})");
        }
        answer = Some(value);
    }
    Ok(answer)
}

fn consistent_integer(rows: &[&Row], index: Option<usize>, label: &str) -> Result<Option<i32>> {
    let value = consistent_number(rows, index, label)?;
    match value {
        Some(value) if value.fract() != 0.0 => bail!("{label} {value} is not an integer"),
        Some(value) if value < i32::MIN as f64 || value > i32::MAX as f64 => {
            bail!("{label} {value} is outside the i32 range")
        }
        Some(value) => Ok(Some(value as i32)),
        None => Ok(None),
    }
}

fn parse_value(row: &Row, index: usize, label: &str) -> Result<f64> {
    let raw = row.cells[index].trim();
    if is_missing(raw) {
        return Ok(f64::NAN);
    }
    let value = raw
        .parse::<f64>()
        .with_context(|| format!("line {} {label} value {raw:?} is not numeric", row.line))?;
    if !value.is_finite() {
        bail!("line {} {label} value {raw:?} is not finite", row.line);
    }
    Ok(value)
}

pub fn parse_offset_cell(row: &Row, index: usize) -> Result<Option<i64>> {
    let raw = row
        .cells
        .get(index)
        .context("UTC offset column out of range")?
        .trim();
    if is_missing(raw) {
        return Ok(None);
    }
    if raw.starts_with(['+', '-']) && raw.contains(':') {
        return parse_offset(raw)
            .map(Some)
            .with_context(|| format!("line {} invalid UTC offset", row.line));
    }
    let hours = raw
        .parse::<f64>()
        .with_context(|| format!("line {} UTC offset {raw:?} is not numeric", row.line))?;
    if !hours.is_finite() || !(-12.0..=14.0).contains(&hours) {
        bail!(
            "line {} UTC offset {hours} is outside -12..=14 hours",
            row.line
        );
    }
    let minutes = (hours * 60.0).round() as i64;
    if ((minutes as f64 / 60.0) - hours).abs() > 1e-9 {
        bail!(
            "line {} UTC offset {hours} is not representable in whole minutes",
            row.line
        );
    }
    Ok(Some(minutes * 60))
}

pub fn is_missing(raw: &str) -> bool {
    let normalized = raw.trim().to_ascii_lowercase();
    normalized.is_empty()
        || matches!(
            normalized.as_str(),
            "na" | "n/a" | "nan" | "null" | "missing"
        )
        || (normalized.starts_with('-') && normalized.parse::<f64>() == Ok(-9999.0))
}

#[derive(Debug, Clone, Copy)]
pub struct ParsedTimestamp {
    pub local_seconds: i64,
    pub offset_seconds: Option<i64>,
}

pub fn parse_timestamp(raw: &str) -> Result<ParsedTimestamp> {
    let mut text = raw.trim().to_string();
    if text.is_empty() {
        bail!("timestamp is empty");
    }
    let mut offset_seconds = None;
    if text.ends_with(['Z', 'z']) {
        text.pop();
        offset_seconds = Some(0);
    } else if text.len() >= 6 {
        let bytes = text.as_bytes();
        let start = bytes.len() - 6;
        if matches!(bytes[start], b'+' | b'-') && bytes[start + 3] == b':' {
            let suffix = &text[start..];
            offset_seconds = Some(parse_offset(suffix)?);
            text.truncate(start);
        }
    }
    if offset_seconds.is_none() && text.len() >= 5 {
        let bytes = text.as_bytes();
        let start = bytes.len() - 5;
        if matches!(bytes[start], b'+' | b'-')
            && bytes[start + 1..].iter().all(|byte| byte.is_ascii_digit())
        {
            let suffix = &text[start..];
            offset_seconds = Some(parse_offset(suffix)?);
            text.truncate(start);
        }
    }
    let digits = text.trim();
    let (year, month, day, hour, minute, second): (i32, u32, u32, u32, u32, u32) =
        if (digits.len() == 12 || digits.len() == 14)
            && digits.bytes().all(|byte| byte.is_ascii_digit())
        {
            (
                digits[0..4].parse()?,
                digits[4..6].parse()?,
                digits[6..8].parse()?,
                digits[8..10].parse()?,
                digits[10..12].parse()?,
                if digits.len() == 14 {
                    digits[12..14].parse()?
                } else {
                    0
                },
            )
        } else {
            let normalized = text.trim().replace('T', " ").replace('/', "-");
            let mut parts = normalized.split_whitespace();
            let date = parts.next().context("timestamp has no date")?;
            let clock = parts.next().unwrap_or("00:00:00");
            if parts.next().is_some() {
                bail!("timestamp has unexpected trailing text");
            }
            let mut date_parts = date.split('-');
            let year = date_parts
                .next()
                .context("timestamp has no year")?
                .parse()?;
            let month = date_parts
                .next()
                .context("timestamp has no month")?
                .parse()?;
            let day = date_parts.next().context("timestamp has no day")?.parse()?;
            if date_parts.next().is_some() {
                bail!("timestamp date has too many components");
            }
            let mut clock_parts = clock.split(':');
            let hour = clock_parts.next().unwrap_or("0").parse()?;
            let minute = clock_parts.next().unwrap_or("0").parse()?;
            let second = parse_second(clock_parts.next().unwrap_or("0"))?;
            if clock_parts.next().is_some() {
                bail!("timestamp clock has too many components");
            }
            (year, month, day, hour, minute, second)
        };
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 59
    {
        bail!("timestamp components are outside their valid ranges");
    }
    let days = crate::civil::days_from_civil(year, month, day);
    if crate::civil::civil_from_days(days) != (year, month, day) {
        bail!("timestamp date does not exist");
    }
    Ok(ParsedTimestamp {
        local_seconds: days * 86400 + hour as i64 * 3600 + minute as i64 * 60 + second as i64,
        offset_seconds,
    })
}

fn parse_second(raw: &str) -> Result<u32> {
    let (whole, fraction) = raw.split_once('.').unwrap_or((raw, ""));
    if raw.ends_with('.')
        || (!fraction.is_empty()
            && (!fraction.bytes().all(|byte| byte.is_ascii_digit())
                || fraction.bytes().any(|byte| byte != b'0')))
    {
        bail!("timestamp fractional seconds must be zero; sub-second forcing is not supported");
    }
    whole.parse().context("timestamp seconds are not numeric")
}

fn parse_offset(raw: &str) -> Result<i64> {
    let sign = if raw.starts_with('-') { -1 } else { 1 };
    let digits = raw[1..].replace(':', "");
    if digits.len() != 4 || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        bail!("invalid UTC offset {raw:?}");
    }
    let hours: i64 = digits[..2].parse()?;
    let minutes: i64 = digits[2..].parse()?;
    if hours > 14 || minutes > 59 || (hours == 14 && minutes != 0) {
        bail!("UTC offset {raw:?} is outside -12..=14 hours");
    }
    let seconds = sign * (hours * 3600 + minutes * 60);
    if !(-12 * 3600..=14 * 3600).contains(&seconds) {
        bail!("UTC offset {raw:?} is outside -12..=14 hours");
    }
    Ok(seconds)
}

// FLUXNET timestamps label the start and end of one averaging interval.
// Keep the selected label, using the pair only to determine its duration.
fn paired_interval(table: &Table, selected: usize, rows: &[&Row]) -> Result<Option<i64>> {
    if !matches!(
        normalize(&table.columns[selected].name).as_str(),
        "timestampstart" | "timestampend"
    ) {
        return Ok(None);
    }
    let find = |name| {
        table
            .columns
            .iter()
            .position(|c| normalize(&c.name) == name)
    };
    let (Some(start), Some(end)) = (find("timestampstart"), find("timestampend")) else {
        return Ok(None);
    };
    let mut interval = None;
    for row in rows {
        let parse = |i: usize| {
            parse_timestamp(&row.cells[i])
                .with_context(|| format!("line {} invalid {}", row.line, table.columns[i].name))
        };
        let a = parse(start)?;
        let b = parse(end)?;
        if a.offset_seconds.is_some() != b.offset_seconds.is_some() {
            bail!("line {} TIMESTAMP_START and TIMESTAMP_END must both include offsets or both omit them", row.line);
        }
        let duration = (b.local_seconds - b.offset_seconds.unwrap_or(0))
            - (a.local_seconds - a.offset_seconds.unwrap_or(0));
        if duration <= 0 || interval.is_some_and(|prior| prior != duration) {
            bail!("line {} TIMESTAMP_START/END interval must be positive and constant; got {duration}s", row.line);
        }
        interval = Some(duration);
    }
    Ok(interval)
}

// Coarser observations may still be exported as validation data. Only forcing import enforces the model cadence.
fn infer_step(times: &[i64]) -> Result<i64> {
    if times.len() < 2 {
        bail!("at least two timestamps are required");
    }
    let differences = times
        .windows(2)
        .map(|pair| pair[1] - pair[0])
        .collect::<Vec<_>>();
    for difference in &differences {
        if *difference <= 0 {
            bail!("timestamps are not strictly increasing");
        }
    }

    // Prefer the largest exact interval. A shorter divisor creates spurious
    // gaps and changes the rate derived from per-record precipitation.
    let step = differences.iter().copied().fold(0_i64, gcd);
    if differences == [1] {
        bail!("a single 1s interval may be timestamp jitter; specify the intended time step");
    }
    if step >= 60
        || (step > 1 && differences.contains(&step))
        || differences.iter().all(|&d| d == 1)
    {
        return Ok(step);
    }

    // Common station cadences, longest first. A one-second typo in an otherwise
    // half-hourly file must not turn a decade into hundreds of millions of rows.
    const CADENCES: &[i64] = &[
        86_400, 43_200, 21_600, 10_800, 7_200, 3_600, 1_800, 1_200, 900, 600, 300, 60,
    ];
    if let Some(step) = CADENCES.iter().copied().find(|candidate| {
        differences.iter().all(|difference| {
            let remainder = difference.rem_euclid(*candidate);
            remainder <= 1 || candidate - remainder <= 1
        })
    }) {
        return Ok(step);
    }

    bail!(
        "timestamp differences imply an implausible {step}s cadence; correct timestamp jitter or specify the intended time step"
    )
}

fn validate_step(step: i64) -> Result<i64> {
    if let Some(problem) = cadence_problem(2, step as f64) {
        bail!(problem);
    }
    Ok(step)
}

fn gcd(mut a: i64, mut b: i64) -> i64 {
    while b != 0 {
        let remainder = a % b;
        a = b;
        b = remainder;
    }
    a.abs()
}

pub(crate) fn checked_step_count(start: i64, end: i64, step: i64, rows: usize) -> Result<usize> {
    if step <= 0 || end < start {
        bail!("invalid time range or non-positive step");
    }
    let span = end
        .checked_sub(start)
        .context("time range overflows while counting table rows")?;
    let raw = span
        .checked_div(step)
        .and_then(|value| value.checked_add(1))
        .context("time range overflows while counting table rows")?;
    let steps = usize::try_from(raw).context("table time axis does not fit in memory")?;
    if steps > MAX_SITE_STEPS {
        bail!(
            "table expansion would create {steps} time steps from {rows} rows; the safety limit is {MAX_SITE_STEPS}. Correct the cadence or split the input"
        );
    }
    Ok(steps)
}

pub fn safe_site_name(site: &str) -> Result<String> {
    let mut output = String::new();
    let mut separator = false;
    for ch in site.trim().chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
            output.push(ch);
            separator = false;
        } else if ch.is_alphanumeric() {
            output.push_str(&format!("u{:x}", ch as u32));
            separator = false;
        } else if !separator && !output.is_empty() {
            output.push('-');
            separator = true;
        }
    }
    while output.ends_with('-') {
        output.pop();
    }
    if output.is_empty() || output == "." || output == ".." {
        bail!("site name {site:?} has no filename-safe characters");
    }
    Ok(output)
}

#[allow(clippy::too_many_arguments)]
fn write_site_file(
    source: &Path,
    table: &Table,
    destination: &Path,
    site: &str,
    latitude: f64,
    longitude: f64,
    landtype: Option<i32>,
    start: i64,
    step: i64,
    steps: usize,
    rows: &BTreeMap<i64, &Row>,
    plan: &TabularPlan,
    external_slots: &[usize],
    fallback: Option<(usize, &str, &str)>,
    timezone_source: &str,
    timezone_offset_hours: Option<f64>,
    timezone_confidence: &str,
    timezone_conflict: bool,
) -> Result<()> {
    let parent = destination
        .parent()
        .context("tabular staging path has no parent")?;
    std::fs::create_dir_all(parent)?;
    let tmp = parent.join(format!(
        ".{}.{}.tmp",
        destination
            .file_name()
            .unwrap_or_default()
            .to_string_lossy(),
        std::process::id()
    ));
    let _ = std::fs::remove_file(&tmp);
    let result = (|| -> Result<()> {
        let mut file =
            netcdf::create(&tmp).with_context(|| format!("cannot create {}", tmp.display()))?;
        file.add_attribute("source_format", "tabular CSV/TXT")?;
        file.add_attribute("source_path", source.display().to_string().as_str())?;
        file.add_attribute("site_id", site)?;
        file.add_attribute("time_shown_in", "UTC")?;
        file.add_attribute("tabular_interval_label", interval_label(&plan.time_column))?;
        file.add_attribute("tabular_timezone_source", timezone_source)?;
        file.add_attribute("tabular_timezone_confidence", timezone_confidence)?;
        file.add_attribute("tabular_timezone_conflict", i32::from(timezone_conflict))?;
        if let Some(offset) = timezone_offset_hours {
            file.add_attribute("tabular_source_utc_offset_hours", offset)?;
        }
        file.add_dimension("time", steps)?;
        // The Fortran POINT reader addresses a single grid cell at each time.
        file.add_dimension("y", 1)?;
        file.add_dimension("x", 1)?;
        let field_dims = &["time", "y", "x"];
        let mut time = file.add_variable::<f64>("time", &["time"])?;
        time.put_attribute("units", "seconds since 1970-01-01 00:00:00")?;
        time.put_attribute("calendar", "gregorian")?;
        let values = (0..steps)
            .map(|index| (start + index as i64 * step) as f64)
            .collect::<Vec<_>>();
        time.put_values(&values, ..)?;
        drop(time);

        scalar(
            &mut file,
            "latitude",
            latitude,
            "degrees_north",
            "from tabular site metadata",
        )?;
        scalar(
            &mut file,
            "longitude",
            longitude,
            "degrees_east",
            "from tabular site metadata",
        )?;
        if let Some(landtype) = landtype {
            let mut variable = file.add_variable::<i32>("landtype", &[])?;
            variable.put_attribute("source", "from tabular site metadata")?;
            variable.put_value(landtype, ())?;
        }
        if let Some(heights) = plan.heights {
            scalar(
                &mut file,
                "reference_height_v",
                heights.v,
                "m",
                "given in tabular import",
            )?;
            scalar(
                &mut file,
                "reference_height_t",
                heights.t,
                "m",
                "given in tabular import",
            )?;
            scalar(
                &mut file,
                "reference_height_q",
                heights.q,
                "m",
                "given in tabular import",
            )?;
        }

        if let Some((index, units, aux)) = fallback {
            let mut quality = None;
            let name = &table.columns[index].name;
            let mut raw = read_series(table, rows, start, step, steps, index, &mut quality)?;
            // Paired gap flags otherwise take precedence. Auxiliary observations need both flags clear.
            if matches!(name.as_str(), "VPD_F" | "VPD_F_MDS")
                && matches!(step, 1800 | 3600)
                && column_index(table, &format!("{name}_gapfill_qc")).is_ok()
            {
                if let Ok(qc) = column_index(table, &format!("{name}_QC")) {
                    for (&stamp, row) in rows {
                        if parse_value(row, qc, &table.columns[qc].name)? != 0. {
                            raw[((stamp - start) / step) as usize] = f64::NAN;
                        }
                    }
                }
            }
            crate::convert::write_humidity_support(
                &mut file,
                aux,
                name,
                units,
                raw,
                quality.as_deref(),
            )?;
        }
        for &index in external_slots {
            let mut variable =
                file.add_variable::<f64>(SLOTS[index - 1].candidates[0], field_dims)?;
            variable.set_fill_value(f64::NAN)?;
            variable.put_attribute("units", canonical_units(index))?;
            variable.put_attribute("source", "external forcing requested")?;
            variable.put_values(&vec![f64::NAN; steps], ..)?;
        }
        for slot in &plan.slots {
            let definition = SLOTS
                .iter()
                .find(|candidate| candidate.index == slot.index)
                .context("validated forcing slot disappeared")?;
            let canonical = definition.candidates[0];
            let primary_index = column_index(table, &slot.column)?;
            let extra_indexes = slot
                .also_add
                .iter()
                .map(|name| column_index(table, name))
                .collect::<Result<Vec<_>>>()?;
            let mut quality = None;
            let raw = read_series(table, rows, start, step, steps, primary_index, &mut quality)?;
            let units = canonical_units(slot.index);
            let humidity = match (
                slot.index,
                crate::units::humidity_input_kind(&slot.column, &slot.source_units),
            ) {
                (2, (true, _)) => Some("RH"),
                (2, (false, true)) => Some("VPD"),
                _ => None,
            };
            let mut converted = if let Some(name) = humidity {
                // Keep observed humidity so repaired T/P can recover Qair at the affected times.
                crate::convert::write_humidity_support(
                    &mut file,
                    name,
                    &slot.column,
                    &slot.source_units,
                    raw.clone(),
                    quality.as_deref(),
                )?;
                let temperature =
                    tabular_support_values(table, rows, start, step, steps, plan, 1, &mut quality)?;
                let pressure =
                    tabular_support_values(table, rows, start, step, steps, plan, 3, &mut quality)?;
                crate::units::humidity_to_specific(
                    name,
                    &slot.source_units,
                    &raw,
                    &temperature,
                    &pressure,
                )?
                .context("unrecognized humidity source")?
            } else {
                crate::units::convert_units_with_step(
                    &slot.source_units,
                    units,
                    &raw,
                    Some(step as f64),
                )?
            };
            for (extra_name, extra_index) in slot.also_add.iter().zip(&extra_indexes) {
                let source_units = table.columns[*extra_index]
                    .units
                    .as_deref()
                    .with_context(|| {
                        format!(
                            "extra column {extra_name:?} has no unit in its header; cannot safely add it to {:?}",
                            slot.column
                        )
                    })?;
                let raw_extra =
                    read_series(table, rows, start, step, steps, *extra_index, &mut quality)?;
                let extra = crate::units::convert_units_with_step(
                    source_units,
                    units,
                    &raw_extra,
                    Some(step as f64),
                )?;
                for (value, extra) in converted.iter_mut().zip(extra) {
                    if value.is_finite() && extra.is_finite() {
                        *value += extra;
                    } else {
                        *value = f64::NAN;
                    }
                }
            }
            let fill = -9999.0_f64;
            let values = converted
                .into_iter()
                .map(|value| if value.is_finite() { value } else { fill })
                .collect::<Vec<_>>();
            let mut variable = file.add_variable::<f64>(canonical, field_dims)?;
            variable.set_fill_value(fill)?;
            variable.put_attribute("units", units)?;
            if let Some(name) = humidity {
                variable.put_attribute("tabular_humidity_source", name)?;
            } else if slot.index == 2 {
                if let Some((_, _, aux)) = fallback {
                    variable.put_attribute("gapfill_humidity_fallback", aux)?;
                }
            }
            let source_note = if slot.also_add.is_empty() {
                format!("tabular column {:?} ({})", slot.column, slot.source_units)
            } else {
                format!(
                    "sum of tabular columns {:?} and {:?} ({})",
                    slot.column, slot.also_add, slot.source_units
                )
            };
            variable.put_attribute("source", source_note.as_str())?;
            if let Some(header) = table.columns[primary_index].units.as_deref() {
                if header != slot.source_units {
                    variable.put_attribute("tabular_original_units", header)?;
                    variable.put_attribute("tabular_selected_units", slot.source_units.as_str())?;
                }
            }
            variable.put_values(&values, ..)?;
            if let Some(mut codes) = quality {
                for (code, value) in codes.iter_mut().zip(&values) {
                    if *value == fill {
                        *code = i16::from(crate::gapfill::QC_UNRESOLVED);
                    }
                }
                let mut flags =
                    file.add_variable::<i16>(&format!("{canonical}_gapfill_qc"), field_dims)?;
                flags.put_attribute("flag_values", vec![0i16, 1, 2, 3, 4, 5, 6, 9])?;
                flags.put_attribute("flag_meanings", crate::gapfill::QC_MEANINGS)?;
                flags.put_values(&codes, ..)?;
            }
        }
        file.close()
            .with_context(|| format!("cannot close {}", tmp.display()))?;
        Ok(())
    })();
    if let Err(error) = result {
        let _ = std::fs::remove_file(&tmp);
        return Err(error);
    }
    crate::gapfill::install_repaired_file(&tmp, destination)?;
    Ok(())
}

// Only the HH flags in FLUXNET2015 FULLSET have this meaning. Daily products
// use fractions, and generic *_QC fields can be instrument quality flags.
// https://fluxnet.org/data/fluxnet2015-dataset/fullset-data-product/
pub(crate) fn fullset_upstream_codes(name: &str) -> &'static [u8] {
    // FULLSET uses different allowed codes for MDS, merged and ERA-only fields.
    match name {
        "TA_F_MDS" | "SW_IN_F_MDS" | "LW_IN_F_MDS" | "VPD_F_MDS" => &[1, 2, 3],
        "TA_F" | "SW_IN_F" | "LW_IN_F" | "VPD_F" => &[1, 2],
        "PA_F" | "P_F" | "WS_F" => &[2],
        _ => &[],
    }
}

pub(crate) fn source_quality_code(paired: bool, upstream: &[u8], flag: f64) -> Option<u8> {
    match (paired, flag) {
        (_, 0.0) => Some(0),
        (false, value) if upstream.iter().any(|&code| value == f64::from(code)) => {
            Some(crate::gapfill::QC_UPSTREAM)
        }
        (true, 1.0 | 2.0 | 3.0 | 4.0 | 5.0 | 6.0 | 9.0) => Some(flag as u8),
        _ => None,
    }
}

fn read_series(
    table: &Table,
    rows: &BTreeMap<i64, &Row>,
    start: i64,
    step: i64,
    steps: usize,
    column: usize,
    quality: &mut Option<Vec<i16>>,
) -> Result<Vec<f64>> {
    use crate::gapfill::{QC_UNRESOLVED, QC_UPSTREAM};
    let name = &table.columns[column].name;
    let paired = column_index(table, &format!("{name}_gapfill_qc")).ok();
    let upstream = fullset_upstream_codes(name);
    let qc = paired.or_else(|| {
        if matches!(step, 1800 | 3600) && !upstream.is_empty() {
            column_index(table, &format!("{name}_QC")).ok()
        } else {
            None
        }
    });
    let mut values = vec![f64::NAN; steps];
    if qc.is_some() && quality.is_none() {
        *quality = Some(vec![0; steps]);
    }
    for (position, value) in values.iter_mut().enumerate() {
        let timestamp = start + position as i64 * step;
        let Some(row) = rows.get(&timestamp) else {
            continue;
        };
        *value = parse_value(row, column, name)?;
        let Some(index) = qc else { continue };
        let label = &table.columns[index].name;
        let flag = parse_value(row, index, label)?;
        if flag.is_nan() && value.is_nan() {
            continue;
        }
        let Some(code) = source_quality_code(paired.is_some(), upstream, flag) else {
            bail!(
                "line {} {label} invalid gap-fill flag {:?}",
                row.line,
                row.cells[index]
            );
        };
        if code == QC_UNRESOLVED {
            *value = f64::NAN;
        }
        if let Some(codes) = quality {
            // Upstream fills take precedence in sums, as in gap repair.
            if codes[position] == 0 || code == QC_UPSTREAM {
                codes[position] = i16::from(code);
            }
        }
    }
    Ok(values)
}

#[allow(clippy::too_many_arguments)]
fn tabular_support_values(
    table: &Table,
    rows: &BTreeMap<i64, &Row>,
    start: i64,
    step: i64,
    steps: usize,
    plan: &TabularPlan,
    index: usize,
    quality: &mut Option<Vec<i16>>,
) -> Result<Vec<f64>> {
    let Some(slot) = plan.slots.iter().find(|slot| slot.index == index) else {
        // validate_plan has already checked that this is an explicit external input.
        return Ok(vec![f64::NAN; steps]);
    };
    let column = column_index(table, &slot.column)?;
    let mut support = None;
    let raw = read_series(table, rows, start, step, steps, column, &mut support)?;
    if let Some(flags) = support {
        let codes = quality.get_or_insert_with(|| vec![0; steps]);
        for (code, flag) in codes.iter_mut().zip(flags) {
            if *code == 0 && flag != 0 {
                *code = i16::from(crate::gapfill::QC_DERIVED);
            }
        }
    }
    crate::units::convert_units_with_step(
        &slot.source_units,
        canonical_units(index),
        &raw,
        Some(step as f64),
    )
}

fn scalar(
    file: &mut netcdf::FileMut,
    name: &str,
    value: f64,
    units: &str,
    source: &str,
) -> Result<()> {
    let mut variable = file.add_variable::<f64>(name, &[])?;
    variable.put_attribute("units", units)?;
    variable.put_attribute("source", source)?;
    variable.put_value(value, ())?;
    Ok(())
}

fn explicit_common_offset(offsets: &[Option<i64>]) -> Option<f64> {
    let first = offsets.first().copied().flatten()?;
    offsets
        .iter()
        .all(|offset| *offset == Some(first))
        .then_some(first as f64 / 3600.0)
}

#[cfg(test)]
#[path = "tabular_tests.rs"]
mod tabular_tests;
