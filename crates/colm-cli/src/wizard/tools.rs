use super::{Action, Prompt};
use anyhow::Result;

pub(super) fn tools(p: &mut Prompt<'_>, task: usize) -> Result<Action> {
    let args = match task {
        5 => {
            let case = p.ask("已运行的算例目录", "")?;
            let obs = p.ask("观测文件（Flux.nc）", "")?;
            let mut args = vec!["metrics".into(), case, "--obs".into(), obs];
            if p.choose(
                "观测通量",
                &["原始值", "能量闭合订正值（Qle_cor / Qh_cor）"],
                1,
            )? == 2
            {
                args.extend(["--corrected".into(), "1".into()]);
            }
            args
        }
        6 => {
            let op = p.choose(
                "参数率定与不确定性分析",
                &["预检研究方案", "从方案创建研究", "查看研究状态", "运行研究"],
                1,
            )?;
            if op <= 2 {
                let case = p.ask("基准算例目录", "")?;
                let spec = p.ask("研究方案文件（study.json）", "")?;
                let cmd = if op == 1 {
                    "study-preflight"
                } else if p.choose("在基准算例下创建研究？", &["取消", "创建"], 1)? == 2
                {
                    "study-create"
                } else {
                    return Ok(Action::Done);
                };
                vec![cmd.into(), case, "--spec".into(), spec]
            } else {
                let study = p.ask("研究目录", "")?;
                if op == 3 {
                    return Ok(Action::Cli(vec!["study-status".into(), study]));
                }
                let kernel = p.optional("内核目录（留空使用研究方案的 kernel_dir）", "")?;
                if p.choose("在本机运行研究？", &["取消", "运行"], 1)? == 1 {
                    return Ok(Action::Done);
                }
                let mut args = vec!["study-run".into(), study, "--stream".into(), "1".into()];
                if !kernel.is_empty() {
                    args.extend(["--kernel".into(), kernel]);
                }
                args
            }
        }
        7 => {
            let op = p.choose(
                "远程服务器管理",
                &["探测服务器环境", "列出远程内核", "查看远程作业状态"],
                1,
            )?;
            let args = if op == 3 {
                vec![
                    "remote-status".into(),
                    p.ask("提交作业时使用的本机算例目录", "")?,
                ]
            } else {
                let host = p.read("SSH 别名或 user@host", "", |host| {
                    colm_remote::ssh::Ssh::new(host)?;
                    Ok(host.to_owned())
                })?;
                if op == 1 {
                    vec!["remote-probe".into(), "--host".into(), host]
                } else {
                    let root = p.ask("服务器工作根目录（无空格的绝对路径）", "")?;
                    vec![
                        "remote-kernels".into(),
                        "--host".into(),
                        host,
                        "--root".into(),
                        root,
                    ]
                }
            };
            if p.choose("通过 SSH 连接并查询？", &["取消", "连接"], 1)? == 1 {
                return Ok(Action::Done);
            }
            args
        }
        8 => return Ok(Action::Chat),
        _ => unreachable!(),
    };
    Ok(Action::Cli(args))
}

#[cfg(test)]
mod tests {
    use super::super::{session, Action};
    use std::io::Cursor;

    fn select(input: &str) -> Action {
        session(&mut Cursor::new(input), &mut Vec::new(), false).unwrap()
    }

    #[test]
    fn metrics_preserves_paths_and_correction() {
        assert!(matches!(
            select("5\ncase A\n观测.nc\n2\n"),
            Action::Cli(args) if args == ["metrics", "case A", "--obs", "观测.nc", "--corrected", "1"]
        ));
    }

    #[test]
    fn creation_run_and_ssh_default_to_cancel() {
        for input in [
            "6\n2\ncase\nstudy.json\n\n",
            "6\n4\nstudy\n\n\n",
            "7\n1\ncluster\n\n",
        ] {
            assert!(matches!(select(input), Action::Done));
        }
    }

    #[test]
    fn remote_status_uses_saved_case_connection() {
        assert!(matches!(
            select("7\n3\ncase A\n2\n"),
            Action::Cli(args) if args == ["remote-status", "case A"]
        ));
    }
}
