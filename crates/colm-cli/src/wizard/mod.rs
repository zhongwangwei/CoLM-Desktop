//! Terminal front end. Selected commands rejoin main before audit, pinning and SSH setup.
mod setup;
mod tools;

use std::io::{self, BufRead, IsTerminal, Write};
use std::path::Path;
use std::process::Command;

use anyhow::{bail, ensure, Context, Result};
use colm_config::{load_config, ColmConfig};

pub(super) fn requested(args: &[String]) -> bool {
    match args {
        [] => io::stdin().is_terminal() && io::stdout().is_terminal(),
        [cmd] => matches!(cmd.as_str(), "wizard" | "init"),
        _ => false,
    }
}

pub(super) fn run(init: bool) -> Result<Option<Vec<String>>> {
    match session(&mut io::stdin().lock(), &mut io::stdout().lock(), init)? {
        Action::Cli(args) => return Ok(Some(args)),
        Action::Chat => {
            let name = format!("colm-agent{}", std::env::consts::EXE_SUFFIX);
            let sibling = std::env::current_exe()?.with_file_name(&name);
            let program = if sibling.is_file() {
                sibling
            } else {
                name.into()
            };
            let status = Command::new(program)
                .arg("chat")
                .status()
                .context("无法启动 colm-agent，请检查安装目录或 PATH")?;
            ensure!(status.success(), "colm-agent chat exited with {status}");
        }
        Action::Done => {}
    }
    Ok(None)
}

#[derive(Debug)]
enum Action {
    Cli(Vec<String>),
    Chat,
    Done,
}

#[derive(Debug)]
enum Nav {
    Back,
    Quit,
    Edit(usize),
}

impl std::fmt::Display for Nav {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for Nav {}

struct Prompt<'a> {
    input: &'a mut dyn BufRead,
    out: &'a mut dyn Write,
    // Replay only completed answers on back. Rebuild dependent branches from scratch.
    answers: Vec<String>,
    index: usize,
}

impl Prompt<'_> {
    fn live(&self) -> bool {
        self.index == self.answers.len()
    }

    fn read<T>(
        &mut self,
        label: &str,
        default: &str,
        parse: impl Fn(&str) -> Result<T>,
    ) -> Result<T> {
        if !self.live() {
            let answer = &self.answers[self.index];
            self.index += 1;
            return parse(answer);
        }
        loop {
            write!(self.out, "{label}")?;
            if !default.is_empty() {
                write!(self.out, " [{default}]")?;
            }
            write!(self.out, " > ")?;
            self.out.flush()?;
            let mut line = String::new();
            if self.input.read_line(&mut line)? == 0 {
                return Err(Nav::Quit.into());
            }
            let value = line.trim();
            match value.to_ascii_lowercase().as_str() {
                "back" | "返回" => return Err(Nav::Back.into()),
                "q" | "quit" | "exit" | "退出" => return Err(Nav::Quit.into()),
                _ => {}
            }
            let value = if value.is_empty() { default } else { value };
            if value.starts_with("--") || value.chars().any(char::is_control) {
                writeln!(self.out, "输入不能以 -- 开头或包含控制字符。")?;
                continue;
            }
            match parse(value) {
                Ok(parsed) => {
                    self.answers.push(value.to_owned());
                    self.index += 1;
                    return Ok(parsed);
                }
                Err(err) if err.is::<Nav>() => return Err(err),
                Err(err) => writeln!(self.out, "请重新填写，{err}")?,
            }
        }
    }

    fn ask(&mut self, label: &str, default: &str) -> Result<String> {
        self.read(label, default, |v| {
            ensure!(!v.is_empty(), "此项不能为空。");
            Ok(v.to_owned())
        })
    }

    fn optional(&mut self, label: &str, default: &str) -> Result<String> {
        self.read(label, default, |v| Ok(v.to_owned()))
    }

    fn choose(&mut self, label: &str, options: &[&str], default: usize) -> Result<usize> {
        if self.live() {
            writeln!(self.out, "\n{label}")?;
            for (i, opt) in options.iter().enumerate() {
                writeln!(self.out, "  {}. {opt}", i + 1)?;
            }
            if self.index == 0 {
                writeln!(self.out, "  0. 退出")?;
            }
        }
        self.read("请选择", &default.to_string(), |v| {
            if v == "0" {
                return Err(Nav::Back.into());
            }
            if let Ok(i) = v.parse::<usize>() {
                if (1..=options.len()).contains(&i) {
                    return Ok(i);
                }
            }
            bail!("请输入 1 到 {} 之间的编号。", options.len())
        })
    }
}

fn session(input: &mut dyn BufRead, out: &mut dyn Write, init: bool) -> Result<Action> {
    writeln!(out, "\nCoLM Desktop  ·  终端向导")?;
    writeln!(out, "回车使用 [默认值]，back 返回上一项，q 退出。")?;
    let mut p = Prompt {
        input,
        out,
        answers: Vec::new(),
        index: 0,
    };
    loop {
        p.index = 0;
        match menu(&mut p, init) {
            Err(e) => match e.downcast_ref::<Nav>() {
                Some(Nav::Back) if !p.answers.is_empty() => {
                    p.answers.pop();
                }
                Some(Nav::Edit(index)) => p.answers.truncate(*index),
                Some(_) => return Ok(Action::Done),
                None => return Err(e),
            },
            ok => return ok,
        }
    }
}

fn menu(p: &mut Prompt<'_>, init: bool) -> Result<Action> {
    let task = if init {
        1
    } else {
        p.choose(
            "主菜单",
            &[
                "新建模拟                         colm-cli init",
                "打开已有项目                     YAML / 算例目录",
                "检查数据与配置                   config validate / scan",
                "运行模拟                         config run / run",
                "模型评估                         metrics",
                "参数率定与不确定性分析           study",
                "远程服务器管理                   remote",
                "AI 助手                          colm-agent chat",
            ],
            1,
        )?
    };
    match task {
        1 => setup::create(p),
        2 | 4 => project(p, task == 4),
        3 => {
            match p.choose(
                "检查数据与配置",
                &[
                    "检查 YAML 配置和输入路径",
                    "仅检查 YAML 配置",
                    "扫描站点目录",
                ],
                1,
            )? {
                3 => {
                    let mut args = vec!["scan".into(), "--dir".into(), p.ask("站点目录", "")?];
                    let forcing = p.optional("强迫场目录（可留空）", "")?;
                    if !forcing.is_empty() {
                        args.extend(["--forcing-dir".into(), forcing]);
                    }
                    Ok(Action::Cli(args))
                }
                mode => {
                    let mut args = vec![
                        "config".into(),
                        "validate".into(),
                        p.ask("配置文件", "colm.yaml")?,
                    ];
                    if mode == 2 {
                        args.push("--no-path-check".into());
                    }
                    Ok(Action::Cli(args))
                }
            }
        }
        _ => tools::tools(p, task),
    }
}

fn project(p: &mut Prompt<'_>, run: bool) -> Result<Action> {
    let (path, loaded) = p.read("配置文件或项目目录", "colm.yaml", |v| {
        let path = Path::new(v);
        if path.is_dir() && path.join("case.nml").is_file() {
            return Ok((v.to_owned(), None));
        }
        let yaml = if path.is_dir() {
            path.join("colm.yaml")
        } else {
            path.to_owned()
        };
        let loaded = load_config(&yaml)?;
        Ok((yaml.to_string_lossy().into_owned(), Some(loaded)))
    })?;
    let Some(loaded) = loaded else {
        if !run {
            match p.choose(
                "已有算例",
                &[
                    "查看运行记录",
                    "查看输出变量",
                    "在终端显示导出的 YAML",
                    "运行模拟",
                ],
                1,
            )? {
                1 => return Ok(Action::Cli(vec!["case-runs".into(), path])),
                2 => return Ok(Action::Cli(vec!["history-catalog".into(), path])),
                3 => return Ok(Action::Cli(vec!["config".into(), "export".into(), path])),
                _ => {}
            }
        }
        let kernel = p.ask("内核目录", "")?;
        let engine = ["rust", "fortran"][p.choose("模拟引擎", &["Rust", "Fortran"], 1)? - 1];
        if p.choose("在本机运行此算例？", &["取消", "开始运行"], 1)? == 1 {
            return Ok(Action::Done);
        }
        return Ok(Action::Cli(vec![
            "run".into(),
            path,
            "--kernel".into(),
            kernel,
            "--engine".into(),
            engine.into(),
            "--preprocessors".into(),
            engine.into(),
            "--stream".into(),
            "1".into(),
        ]));
    };
    let cfg = &loaded.config;
    if p.live() {
        writeln!(
            p.out,
            "\n{} · {} · {} 至 {} · {} / {}\n输出目录  {}",
            cfg.name,
            cfg.case.kind.as_str(),
            cfg.time.run.start,
            cfg.time.run.end,
            cfg.execution.engine.as_str(),
            cfg.execution.target.as_str(),
            cfg.paths.root
        )?;
        if let Some(host) = &cfg.execution.host {
            writeln!(p.out, "远程主机  {host}")?;
        }
    }
    if !run {
        match p.choose(
            "已有项目",
            &[
                "查看完整配置（已合并继承项）",
                "检查配置和路径",
                "生成算例文件（会更新同名文件）",
                "预演或运行",
            ],
            1,
        )? {
            1 => {
                writeln!(p.out, "{}", cfg.to_yaml()?)?;
                return Ok(Action::Done);
            }
            2 => return Ok(Action::Cli(vec!["config".into(), "validate".into(), path])),
            3 => return Ok(Action::Cli(vec!["config".into(), "render".into(), path])),
            _ => {}
        }
    }
    run_config(p, cfg, path, None)
}

fn run_config(
    p: &mut Prompt<'_>,
    cfg: &ColmConfig,
    path: String,
    steps: Option<&[usize]>,
) -> Result<Action> {
    let new = steps.is_some();
    let run = if cfg.execution.host.is_some() {
        "生成远程提交脚本和传输说明（不连接服务器）"
    } else if cfg.execution.target.is_scheduler() {
        "立即提交调度作业"
    } else {
        "在本机运行模拟"
    };
    let first = if new {
        "保存配置，不运行"
    } else {
        "取消"
    };
    let mut options = vec![first, "预演（写出算例和脚本，不启动模型）", run];
    if new {
        options.push("返回指定步骤修改");
    }
    let mode = p.choose(
        "请选择操作，预演和运行会更新输出目录中的同名配置文件",
        &options,
        1,
    )?;
    if mode == 4 {
        return setup::edit(p, steps.unwrap());
    }
    let action = if mode == 1 {
        Action::Done
    } else {
        let mut args = vec!["config".into(), "run".into(), path.clone()];
        if mode == 2 {
            args.push("--dry-run".into());
        } else {
            if !cfg.execution.target.is_scheduler() && cfg.execution.kernel_dir.is_none() {
                args.extend(["--kernel".into(), p.ask("内核目录", "")?]);
            }
            if p.choose(run, &["取消", "确认执行"], 1)? != 2 {
                return Ok(Action::Done);
            }
        }
        Action::Cli(args)
    };
    if new {
        setup::save(&path, cfg)?;
        writeln!(p.out, "已保存 {path}")?;
    }
    Ok(action)
}

#[cfg(test)]
mod tests;
