use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

use anyhow::{ensure, Context, Result};
use colm_case::forcing_templates::forcing_datasets;
use colm_config::validate::SimpleDate;
use colm_config::{parse_config_str, validate_config, CaseKind, ColmConfig, API_VERSION};
use colm_forcing::{MetSummary, Stamp};
use colm_srfdata::site::{site_kind, SiteKind};
use serde_json::{json, Value};

use super::{run_config, Action, Nav, Prompt};

const SECTIONS: &[&str] = &[
    "模拟类型",
    "空间范围",
    "物理方案",
    "数据目录",
    "气象强迫",
    "时间与预热",
    "输出变量",
    "执行环境",
    "检查与保存",
];

impl Prompt<'_> {
    fn section(&mut self, steps: &mut Vec<usize>) -> Result<()> {
        let i = steps.len();
        steps.push(self.index);
        if self.live() {
            writeln!(self.out, "\n[{}/{}] {}", i + 1, SECTIONS.len(), SECTIONS[i])?;
        }
        Ok(())
    }

    fn path(&mut self, label: &str, default: &str) -> Result<String> {
        self.read(label, default, |v| {
            ensure!(!v.is_empty(), "请填写路径。");
            absolute(v)
        })
    }

    fn positive(&mut self, label: &str, default: &str) -> Result<u32> {
        self.read(label, default, |v| {
            let n = v.parse::<u32>().context("请输入正整数。")?;
            ensure!(n > 0, "数值应大于 0。");
            ensure!(n <= i32::MAX as u32, "超出支持的整数范围。");
            Ok(n)
        })
    }

    fn number(
        &mut self,
        label: &str,
        default: &str,
        min: f64,
        max: f64,
        inclusive: bool,
    ) -> Result<f64> {
        self.read(label, default, |v| {
            let n = v.parse::<f64>().context("请输入数字。")?;
            let op = if inclusive { "≤" } else { "<" };
            ensure!(
                (n > min || (inclusive && n == min)) && n <= max,
                "需要 {min} {op} 数值 ≤ {max}。"
            );
            Ok(n)
        })
    }

    fn date(&mut self, label: &str, default: &str, min: &str, max: &str) -> Result<String> {
        self.read(label, default, |v| {
            let date = SimpleDate::parse(v)?;
            let text = format!("{:04}-{:02}-{:02}", date.year, date.month, date.day);
            ensure!(
                (1..=9999).contains(&date.year) && text.as_str() >= min && text.as_str() <= max,
                "日期应在 {min} 至 {max} 之间。"
            );
            Ok(text)
        })
    }
}

fn absolute(value: &str) -> Result<String> {
    ensure!(
        !value.starts_with('~'),
        "请填写完整路径，终端向导不展开 ~。"
    );
    std::path::absolute(value)?
        .into_os_string()
        .into_string()
        .map_err(|_| anyhow::anyhow!("路径不是有效的 UTF-8"))
}

pub(super) fn create(p: &mut Prompt<'_>) -> Result<Action> {
    let mut steps = Vec::new();
    p.section(&mut steps)?;
    let kind = [
        CaseKind::SinglePoint,
        CaseKind::LatLon,
        CaseKind::Unstructured,
        CaseKind::Catchment,
    ][p.choose(
        "选择模拟类型",
        &[
            "单点站点",
            "规则经纬度网格（区域或全球）",
            "非结构网格",
            "流域网格",
        ],
        1,
    )? - 1];
    let name = p.read("模拟名称", "my_colm_case", |s| {
        colm_case::validate_case_name(s)?;
        Ok(s.to_owned())
    })?;

    p.section(&mut steps)?;
    let mut geometry = geometry(p, kind)?;
    let urban = match geometry["site_file"].as_str() {
        Some(file) => site_kind(Path::new(file))? == SiteKind::Urban,
        None => false,
    };
    p.section(&mut steps)?;
    let (land, subgrid) = [
        ("igbp", "lct"),
        ("usgs", "lct"),
        ("igbp", "pft"),
        ("igbp", "pc"),
    ][p.choose(
        "地表覆盖和次网格方案",
        &["IGBP · LCT", "USGS · LCT", "IGBP · PFT", "IGBP · PC"],
        1,
    )? - 1];
    let runoff = p.choose("产流方案", &["TOPMODEL", "VIC", "新安江", "SimpleVIC"], 1)? - 1;
    let bgc =
        !urban && subgrid != "lct" && p.choose("生物地球化学（BGC）", &["关闭", "开启"], 1)? == 2;

    p.section(&mut steps)?;
    if p.live() {
        writeln!(p.out, "相对路径按当前工作目录展开。运行前需备齐输入数据。")?;
    }
    let root = p.path("算例输出根目录", &format!("runs/{name}"))?;
    let mut paths = json!({"root": root});
    for (key, label) in [("rawdata", "RawData"), ("runtime", "Runtime")] {
        if kind.is_spatial() || (bgc && key == "runtime") {
            paths[key] = json!(p.path(&format!("{label} 目录"), "")?);
        } else {
            let value = p.read(&format!("{label} 目录（可留空）"), "", |v| {
                if v.is_empty() {
                    Ok(None)
                } else {
                    absolute(v).map(Some)
                }
            })?;
            if let Some(v) = value {
                paths[key] = json!(v);
            }
        }
    }

    p.section(&mut steps)?;
    let mut met = None;
    let forcing = if kind == CaseKind::SinglePoint {
        let site = Path::new(geometry["site_file"].as_str().unwrap());
        let default = crate::forcing_for(site, None).unwrap_or_default();
        let (path, summary) = p.read(
            "站点气象强迫文件（Met.nc）",
            &default.to_string_lossy(),
            |v| {
                ensure!(!v.is_empty(), "请填写强迫场路径。");
                let path = absolute(v)?;
                let mut summary = colm_forcing::summarize(Path::new(&path))?;
                crate::complete_forcing_heights(&mut summary, site, Path::new(&path))?;
                let problems = colm_forcing::check(&summary, None);
                ensure!(problems.is_empty(), "{}", problems.join("\n"));
                Ok((path, summary))
            },
        )?;
        geometry["met_file"] = json!(path);
        met = Some(summary);
        Value::Null
    } else if p.choose("强迫场来源", &["选择内置数据集", "使用已有 forcing.nml"], 1)? == 1
    {
        let presets: Vec<_> = forcing_datasets().collect();
        let default = presets.iter().position(|&v| v == "CMFDv2").unwrap_or(0) + 1;
        let preset = presets[p.choose("选择数据集", &presets, default)? - 1];
        let dir = p.read("强迫场数据目录", "", |v| {
            ensure!(
                !v.is_empty() && !v.contains('\''),
                "目录不能为空或含单引号。"
            );
            absolute(v)
        })?;
        json!({"preset": preset, "dir": dir})
    } else {
        json!({"file": p.path("forcing.nml 文件路径", "")?})
    };

    p.section(&mut steps)?;
    let time = timing(p, met.as_ref())?;
    p.section(&mut steps)?;
    let freq = ["hourly", "daily", "monthly", "yearly", "none"][p.choose(
        "历史输出频率",
        &["逐小时", "逐日", "逐月", "逐年", "关闭"],
        if kind.is_spatial() { 3 } else { 1 },
    )? - 1];
    let mut output = json!({"hist_freq": freq, "restart_freq": "yearly"});
    if freq != "none" {
        let vars = p.read(
            "历史变量开关（如 rnet,fsena,fevpa，留空使用模型默认值）",
            "",
            |v| {
                let mut names = Vec::new();
                if !v.is_empty() {
                    for name in v.split([',', '，']) {
                        let name = name.trim().to_ascii_lowercase();
                        ensure!(
                            colm_schema::find(&format!("DEF_hist_vars%{name}")).is_some(),
                            "未知的输出开关 {name:?}，请使用不含 f_ 前缀的开关名。"
                        );
                        ensure!(!names.contains(&name), "重复的输出开关 {name}。");
                        names.push(name);
                    }
                }
                Ok(names)
            },
        )?;
        if !vars.is_empty() {
            output["hist_vars"] = json!(vars);
        }
    }

    p.section(&mut steps)?;
    let execution = execution(p, kind, land, &name, &root)?;
    let cfg: ColmConfig = serde_json::from_value(json!({
        "api_version": API_VERSION, "name": name, "paths": paths,
        "case": {"kind": kind, (kind.as_str()): geometry, "land_cover": land, "subgrid": subgrid,
            "physics": {"urban": urban, "runoff_scheme": runoff, "bgc": {"enabled": bgc, "nitrif": false, "fert": false, "cn_soy_fix_n": false}},
            "namelist_overrides": {"DEF_Aerosol_Readin": false}, "output": output},
        "forcing": forcing, "time": time, "execution": execution
    }))?;

    p.section(&mut steps)?;
    let yaml = cfg.to_yaml()?;
    let loaded = parse_config_str(&yaml)?;
    let report = validate_config(&loaded, false);
    if !report.ok {
        writeln!(p.out, "配置检查未通过\n{}", report.errors.join("\n"))?;
        return edit(p, &steps);
    }
    if p.live() {
        writeln!(p.out, "\n{yaml}\n配置格式检查通过。")?;
        let paths = validate_config(&loaded, true);
        for warning in paths.warnings {
            writeln!(p.out, "提示  {warning}")?;
        }
        if !paths.ok {
            writeln!(
                p.out,
                "以下路径尚不可用，可先保存配置，运行前请修正。\n{}",
                paths.errors.join("\n")
            )?;
        }
        if let Some(dir) = &cfg.execution.kernel_dir {
            if !Path::new(dir).join("manifest.json").is_file() {
                writeln!(p.out, "内核目录缺少 manifest.json，运行前请检查 {dir}")?;
            }
        }
    }
    if kind == CaseKind::SinglePoint && p.live() {
        writeln!(p.out, "保存时会在 YAML 旁新建 <文件名>.inputs 目录，准备站点副本和 forcing.nml。原始数据保持不变。")?;
    }
    let path = p.read(
        "保存到新文件（已有文件不会覆盖）",
        "colm.yaml",
        |v| {
            let path = absolute(v)?;
            ensure!(
                Path::new(&path).symlink_metadata().is_err(),
                "{path} 已存在，请另选文件名。"
            );
            if kind == CaseKind::SinglePoint {
                ensure!(
                    Path::new(&format!("{path}.inputs"))
                        .symlink_metadata()
                        .is_err(),
                    "{path}.inputs 已存在，请另选文件名。"
                );
            }
            Ok(path)
        },
    )?;
    run_config(p, &cfg, path, Some(&steps))
}

pub(super) fn edit(p: &mut Prompt<'_>, steps: &[usize]) -> Result<Action> {
    let choice = p.choose(
        "从哪一步重新填写？后续步骤将重新确认",
        &SECTIONS[..steps.len()],
        1,
    )?;
    Err(Nav::Edit(steps[choice - 1]).into())
}

pub(super) fn save(path: &str, cfg: &ColmConfig) -> Result<()> {
    if let Some(parent) = Path::new(path).parent() {
        fs::create_dir_all(parent)?;
    }
    let mut file = File::create_new(path).with_context(|| format!("不能创建配置文件 {path}"))?;
    let mut cfg = cfg.clone();
    let inputs = format!("{path}.inputs");
    let mut created = false;
    let result = (|| {
        if cfg.case.single_point.is_some() {
            fs::create_dir(&inputs)?;
            created = true;
            prepare_inputs(&mut cfg, Path::new(&inputs))?;
        }
        file.write_all(cfg.to_yaml()?.as_bytes())
            .context("写入配置文件失败")
    })();
    if result.is_err() {
        drop(file);
        let _ = fs::remove_file(path);
        if created {
            let _ = fs::remove_dir_all(inputs);
        }
    }
    result
}

// Use the same site completion, checks and forcing mapping as `colm-cli new`.
fn prepare_inputs(cfg: &mut ColmConfig, inputs: &Path) -> Result<()> {
    let point = cfg.case.single_point.as_mut().context("缺少站点配置")?;
    let mode = if cfg.case.subgrid == colm_config::SubgridKind::Lct {
        cfg.case.land_cover.as_str()
    } else {
        cfg.case.subgrid.as_str()
    };
    let mode = if cfg.case.physics.urban {
        format!("urban-{mode}")
    } else {
        mode.to_owned()
    };
    let mut flags = vec![
        (
            "--site".into(),
            point.site_file.take().context("缺少站点文件")?,
        ),
        (
            "--met".into(),
            point.met_file.take().context("缺少气象强迫文件")?,
        ),
        ("--mode".into(), mode),
        ("--engine".into(), cfg.execution.engine.as_str().into()),
        ("--name".into(), cfg.name.clone()),
        ("--start".into(), cfg.time.run.start.clone()),
        ("--end".into(), cfg.time.run.end.clone()),
        ("--spinup-years".into(), "0".into()),
    ];
    for (flag, path) in [
        ("--rawdata", &cfg.paths.rawdata),
        ("--runtime", &cfg.paths.runtime),
    ] {
        if let Some(path) = path {
            flags.push((flag.into(), path.clone()));
        }
    }
    let opts = crate::Opts {
        flags,
        positional: vec![],
    };
    let (spec, _) = crate::prepare_point_inputs(&opts, inputs)?;
    point.site_file = Some(spec.site_file);
    point.landtype = spec.landtype;
    if point.landtype.is_some() {
        cfg.case
            .namelist_overrides
            .insert("USE_SITE_landtype".into(), json!(true));
    }
    cfg.paths.rawdata = Some(spec.dirs.rawdata);
    cfg.paths.runtime = Some(spec.dirs.runtime);
    cfg.forcing = Some(serde_json::from_value(
        json!({"file": spec.dirs.forcing_namelist}),
    )?);
    Ok(())
}

fn geometry(p: &mut Prompt<'_>, kind: CaseKind) -> Result<Value> {
    if kind == CaseKind::SinglePoint {
        return p.read("站点文件（Sitedata.nc）", "", |v| {
            ensure!(!v.is_empty(), "请填写站点文件路径。");
            let file = absolute(v)?;
            let loc = colm_srfdata::site::location(Path::new(&file))?;
            Ok(json!({"site_file": file, "lon": loc.lon, "lat": loc.lat}))
        });
    }
    let mut grid = json!({});
    if kind != CaseKind::LatLon {
        grid["mesh_file"] = json!(p.path("网格文件（NetCDF）", "")?);
        if p.choose("模拟范围", &["使用完整网格", "指定经纬度范围"], 1)? == 1 {
            return Ok(grid);
        }
    }
    let south = p.read("南界纬度", "-90", |v| {
        let n = v.parse::<f64>()?;
        ensure!((-90.0..90.0).contains(&n), "需要 -90 ≤ 数值 < 90。");
        Ok(n)
    })?;
    let north = p.number("北界纬度", "90", south, 90., false)?;
    let west = p.read("西界经度", "-180", |v| {
        let n = v.parse::<f64>()?;
        ensure!((-180.0..360.0).contains(&n), "需要 -180 ≤ 数值 < 360。");
        Ok(n)
    })?;
    let east = p.number(
        "东界经度",
        if west < 180.0 { "180" } else { "360" },
        west,
        360.,
        false,
    )?;
    grid["domain"] = json!({"south": south, "north": north, "west": west, "east": east});
    if kind == CaseKind::LatLon {
        let dlon = p.number("经度分辨率（度）", "0.1", 0., 360., false)?;
        let dlat = p.number("纬度分辨率（度）", "0.1", 0., 180., false)?;
        grid["resolution"] = json!({"dlon": dlon, "dlat": dlat});
    }
    Ok(grid)
}

fn timing(p: &mut Prompt<'_>, met: Option<&MetSummary>) -> Result<Value> {
    let day = |s: Stamp| format!("{:04}-{:02}-{:02}", s.year, s.month, s.day);
    let seconds = |s: Stamp| s.hour * 3600 + s.minute * 60 + s.second;
    let first = met.map(|m| day(m.start)).unwrap_or_default();
    let last = met.map(|m| day(m.end())).unwrap_or_default();
    let min = if met.is_some() { &first } else { "0001-01-01" };
    let max = if met.is_some() { &last } else { "9999-12-31" };
    let start = p.date("开始日期（YYYY-MM-DD）", &first, min, max)?;
    let end = p.date("结束日期（YYYY-MM-DD）", &last, &start, max)?;
    let start_sec = met
        .filter(|_| start == first)
        .map_or(0, |m| seconds(m.start));
    let end_sec = met
        .filter(|_| end == last)
        .map_or(86400, |m| seconds(m.end()));
    if start == end && start_sec >= end_sec {
        writeln!(p.out, "所选时间段没有可用的模拟步长，请返回修改日期。")?;
        return Err(Nav::Back.into());
    }
    let cadence = met.map_or(1800, MetSummary::timestep_hint);
    let dt = p.read("模拟时间步长（秒）", &cadence.to_string(), |v| {
        let dt: u32 = v.parse().context("请输入正整数。")?;
        ensure!(dt > 0 && 86400 % dt == 0, "时间步长必须能整除 86400 秒。");
        Ok(dt)
    })?;
    let utc = if let Some(summary) = met {
        p.choose(
            "时间基准（默认值来自强迫场）",
            &["UTC", "当地时间"],
            if summary.is_greenwich() { 1 } else { 2 },
        )? == 1
    } else {
        true
    };
    let spinup = match p.choose(
        "预热方式",
        &["不预热", "循环模拟开头的若干年", "独立前序预热（按年衔接）"],
        1,
    )? {
        2 => {
            let from = SimpleDate::parse(&start)?;
            let to = SimpleDate::parse(&end)?;
            let years = p.read(
                "每轮年数（预热后需留出模拟时间）",
                "1",
                |v| {
                    let years: u32 = v.parse().context("请输入正整数。")?;
                    ensure!(years > 0, "预热年数应大于 0。");
                    let cutoff = colm_case::spinup_cutoff(
                        (from.year, from.month, from.day, start_sec),
                        colm_case::Spinup { years, repeat: 1 },
                    )?;
                    ensure!(
                        cutoff < (to.year, to.month, to.day, end_sec),
                        "预热已覆盖整个模拟时段，请减少年数或输入 back 更改预热方式。"
                    );
                    Ok(years)
                },
            )?;
            let repeat = p.positive("重复次数", "1")?;
            json!({"mode":"inline", "years":years, "repeat":repeat})
        }
        3 => {
            let date = SimpleDate::parse(&start)?;
            if date.month != 1 || date.day != 1 || date.year == 1 {
                writeln!(
                    p.out,
                    "独立前序预热要求模拟从 1 月 1 日开始，请换用其他预热方式或返回修改日期。"
                )?;
                return Err(Nav::Back.into());
            }
            let until = format!("{:04}-12-31", date.year - 1);
            if until.as_str() < min {
                writeln!(
                    p.out,
                    "强迫场未覆盖独立预热时段，请更改预热方式或模拟开始日期。"
                )?;
                return Err(Nav::Back.into());
            }
            let from = p.date("预热开始日期（YYYY-MM-DD）", "", min, &until)?;
            json!({"mode":"shared_prefix", "start":from, "end":until})
        }
        _ => json!({"mode":"off"}),
    };
    Ok(
        json!({"greenwich": utc, "run": {"start":start, "end":end, "start_sec":start_sec, "end_sec":end_sec}, "timestep_s":dt, "spinup":spinup}),
    )
}

fn execution(
    p: &mut Prompt<'_>,
    kind: CaseKind,
    land: &str,
    name: &str,
    root: &str,
) -> Result<Value> {
    let target = ["local", "bare", "slurm", "pbs", "lsf"][p.choose(
        "执行环境",
        &["本机", "当前服务器（直接运行）", "Slurm", "PBS", "LSF"],
        1,
    )? - 1];
    let safe = |v: &str| {
        v.chars()
            .all(|c| c.is_alphanumeric() || "_-./+".contains(c))
    };
    // Treat native separators and a Windows drive as path syntax only.
    let safe_path = |path: &str| {
        use std::path::{Component, Prefix};
        Path::new(path).components().all(|part| match part {
            Component::Prefix(prefix) => matches!(prefix.kind(), Prefix::Disk(_)),
            Component::Normal(name) => name.to_str().is_some_and(safe),
            Component::RootDir | Component::CurDir | Component::ParentDir => true,
        })
    };
    if matches!(target, "local" | "bare") {
        let engine =
            ["rust", "fortran"][p.choose("模型与预处理引擎", &["Rust", "Fortran"], 1)? - 1];
        if engine == "fortran" && (!safe_path(root) || !safe(name)) {
            writeln!(
                p.out,
                "Fortran 的模拟名称和输出目录不能含空格或 shell 特殊字符。"
            )?;
            return Err(Nav::Back.into());
        }
        let preset = match (kind, land) {
            (CaseKind::SinglePoint, "igbp") => "default".to_owned(),
            (CaseKind::SinglePoint, _) => "usgs".to_owned(),
            (_, "igbp") => kind.as_str().to_owned(),
            _ => format!("{}-usgs", kind.as_str()),
        };
        let kernel = p.path("内核目录（含 manifest.json）", &format!("kernels/{preset}"))?;
        return Ok(
            json!({"target": target, "engine":engine, "preprocessors":engine, "kernel_dir":kernel}),
        );
    }
    if !safe_path(root) || !safe(name) {
        writeln!(
            p.out,
            "调度脚本的模拟名称和输出路径不能包含空格或 shell 特殊字符，请返回修改或选择直接运行。"
        )?;
        return Err(Nav::Back.into());
    }
    let bin = p.read(
        "Rust 引擎目录（包含 colm-rs 等程序）",
        &format!("{root}/bin"),
        |v| {
            let path = absolute(v)?;
            ensure!(safe_path(&path), "调度路径不能包含空格或 shell 特殊字符。");
            Ok(path)
        },
    )?;
    let queue = p.read("分区或队列（留空使用默认值）", "", |v| {
        ensure!(safe(v), "请检查队列名称。");
        Ok(v.to_owned())
    })?;
    let cpus = p.positive("每个任务的 CPU 核数", "1")?;
    let mut resources = json!({"cpus_per_task":cpus});
    if !queue.is_empty() {
        resources["partition"] = json!(queue);
    }
    Ok(json!({"target":target, "bin_dir":bin, "resources":resources}))
}
