//! History grouped by simulation directory: one entry per project folder (the folder the
//! Project page opens), with that project's operations as members. A multi-site project's
//! stations share the folder; a lone case is its own project. Members stay the immutable
//! audit operations; only the listing is folded.
use super::*;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectGroup {
    /// Local project folder (for server projects, their local configuration cache).
    pub path: String,
    /// What people call it: the server folder's name for server projects, else the folder name.
    pub name: String,
    /// Members, newest first.
    pub members: Vec<Operation>,
}

fn file_name(path: &str) -> Option<String> {
    Path::new(path.trim_end_matches(['/', '\\']))
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
}

/// The case a path belongs to: a run folder inside a case (`<case>/runs/<id>`) counts as
/// that case, otherwise every run would become a project of its own.
pub(crate) fn owning_case(path: &str) -> &Path {
    let path = Path::new(path.trim_end_matches(['/', '\\']));
    match path.parent() {
        Some(runs) if runs.file_name().is_some_and(|name| name == "runs") => {
            runs.parent().unwrap_or(path)
        }
        _ => path,
    }
}

/// 研究放在 `<项目>/.colm/studies/<编号>` 下，成员算例在研究目录里面：它们都属于那个项目。
/// 原来按"算例的上一级"分组，研究运行在历史里成了一个叫 studies 的项目（2026-10-22）。
fn study_project(path: &str) -> Option<String> {
    Path::new(path)
        .ancestors()
        .find(|ancestor| ancestor.file_name().is_some_and(|name| name == ".colm"))?
        .parent()
        .map(|project| project.to_string_lossy().into_owned())
        .filter(|project| !project.is_empty())
}

/// The project folder an operation belongs to: the recorded `detail.subject.project_path`, else
/// the folder containing its case. Studies belong to the project they were created in.
pub fn project_path(event: &Event) -> Option<String> {
    // 建研究记下的是项目目录本身，不是项目里的一个算例；原来再取上一级，归到了项目的父目录下。
    if event.kind == "study-create" {
        if let Some(path) = event.case_path.as_deref() {
            return Some(path.trim_end_matches(['/', '\\']).to_owned()).filter(|p| !p.is_empty());
        }
    }
    let recorded = event.detail["subject"]["project_path"]
        .as_str()
        .filter(|path| !path.is_empty());
    if let Some(project) = event
        .case_path
        .as_deref()
        .or(recorded)
        .and_then(study_project)
    {
        return Some(project);
    }
    if let Some(path) = recorded {
        return Some(path.to_owned());
    }
    owning_case(event.case_path.as_deref()?)
        .parent()
        .map(|parent| parent.to_string_lossy().into_owned())
        .filter(|parent| !parent.is_empty())
}

/// A server project's local cache is named by a hash; its cases record the server folder.
fn project_name(path: &str, members: &[Operation]) -> String {
    for member in members {
        let Some(case) = member.latest.case_path.as_deref() else {
            continue;
        };
        let record = owning_case(case).join(".colm-desktop.json");
        let Ok(text) = std::fs::read_to_string(record) else {
            continue;
        };
        if let Some(remote) = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|value| value["remote_directory"].as_str().map(str::to_owned))
        {
            if let Some(name) = Path::new(remote.trim_end_matches('/'))
                .parent()
                .and_then(|parent| parent.to_str())
                .and_then(file_name)
            {
                return name;
            }
        }
    }
    file_name(path).unwrap_or_else(|| path.to_owned())
}

/// The same precedence the run grouping uses in SQL.
fn aggregate_status(statuses: &[&str]) -> String {
    // 助手 UI 操作的终态与运行终态语义相同，先归一，项目聚合才不会落到 unknown。
    let statuses = statuses
        .iter()
        .map(|status| match *status {
            "ui_succeeded" => "succeeded",
            "ui_failed" => "failed",
            other => other,
        })
        .collect::<Vec<_>>();
    let statuses = statuses.as_slice();
    let all = |status: &str| statuses.iter().all(|s| *s == status);
    let any = |status: &str| statuses.contains(&status);
    if let Some(first) = statuses.first() {
        if statuses.iter().all(|s| s == first) {
            return (*first).to_owned();
        }
    }
    if any("running") {
        "running"
    } else if statuses.iter().any(|s| {
        !matches!(
            *s,
            "succeeded"
                | "completed"
                | "cancelled"
                | "interrupted"
                | "failed"
                | "completed_with_failures"
                | "paused"
                | "needs_review"
        )
    }) {
        "unknown"
    } else if any("needs_review") {
        "needs_review"
    } else if any("paused") {
        "paused"
    } else if any("completed_with_failures") {
        "completed_with_failures"
    } else if all("failed") {
        "failed"
    } else if any("failed") {
        "completed_with_failures"
    } else if any("interrupted") {
        "interrupted"
    } else if any("cancelled") {
        "cancelled"
    } else {
        "succeeded"
    }
    .to_owned()
}

fn time_of(operation: &Operation) -> i64 {
    operation
        .latest
        .time_ms
        .or(operation.started_ms)
        .unwrap_or_default()
}

/// Folds members into one listing entry. Imported placeholders count only when nothing else
/// was recorded: a case import repeats a server job the run record already tracks.
fn fold(members: &mut [Operation]) -> Operation {
    members.sort_by_key(|member| std::cmp::Reverse(time_of(member)));
    let real = members
        .iter()
        .filter(|member| member.latest.phase != EventPhase::Imported)
        .collect::<Vec<_>>();
    let considered = if real.is_empty() {
        members.iter().collect::<Vec<_>>()
    } else {
        real
    };
    let mut operation = considered[0].clone();
    let statuses = considered
        .iter()
        .map(|member| member.latest.status.as_str())
        .collect::<Vec<_>>();
    operation.latest.status = aggregate_status(&statuses);
    operation.needs_reconciliation = considered.iter().any(|m| m.needs_reconciliation);
    operation.started_ms = considered.iter().filter_map(|m| m.started_ms).min();
    operation.finished_ms = (!operation.needs_reconciliation
        && considered.iter().all(|m| m.finished_ms.is_some()))
    .then(|| considered.iter().filter_map(|m| m.finished_ms).max())
    .flatten();
    operation.latest.phase = if operation.needs_reconciliation
        || operation.finished_ms.is_none()
        || !matches!(
            operation.latest.status.as_str(),
            "succeeded"
                | "completed"
                | "failed"
                | "completed_with_failures"
                | "cancelled"
                | "interrupted"
                | "ui_succeeded"
                | "ui_failed"
                | "paused"
                | "needs_review"
        ) {
        EventPhase::Status
    } else {
        EventPhase::Finished
    };
    operation.event_count = members.iter().map(|m| m.event_count).sum();
    operation.latest.time_ms = members.iter().map(time_of).max();
    operation.latest.duration_ms = None;
    operation.latest.case_id = None;
    operation.latest.case_path = None;
    operation.latest.command = None;
    operation.latest.parent_operation_id = None;
    operation.latest.source_reference = None;
    macro_rules! common {
        ($field:ident) => {
            if considered
                .iter()
                .any(|m| m.latest.$field != operation.latest.$field)
            {
                operation.latest.$field = None;
            }
        };
    }
    common!(version_id);
    common!(revision);
    common!(host);
    common!(location);
    common!(initiator);
    operation
}

pub(super) fn query_page(
    connection: &Connection,
    query: &Query,
    view: OperationView,
) -> Result<Page> {
    let mut member_query = query.clone();
    member_query.status = None;
    member_query.from_ms = None;
    member_query.to_ms = None;
    member_query.needs_reconciliation = None;
    let (filter, values) = super::filter(connection, &member_query, view)?;
    let mut statement = connection.prepare(&format!(
        "SELECT payload,started_ms,finished_ms,event_count,needs_reconciliation FROM {} WHERE {filter}",
        view.name()
    ))?;
    let operations = statement
        .query_map(rusqlite::params_from_iter(&values), read_operation)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut groups: BTreeMap<String, Vec<Operation>> = BTreeMap::new();
    let mut resolved = BTreeMap::new();
    for operation in operations {
        let key = if let Some(path) = project_path(&operation.latest) {
            let path = resolved.entry(path.clone()).or_insert_with(|| {
                std::fs::canonicalize(&path)
                    .map(|value| value.to_string_lossy().into_owned())
                    .unwrap_or(path)
            });
            format!("project:{path}")
        } else if let Some(run) = grouped::run_id(&operation.latest) {
            format!("run:{run}")
        } else {
            format!("op:{}", operation.latest.operation_id)
        };
        groups.entry(key).or_default().push(operation);
    }
    let mut entries = Vec::with_capacity(groups.len());
    for (key, mut members) in groups {
        let entry = if let Some(path) = key.strip_prefix("project:") {
            let mut operation = fold(&mut members);
            // 规范路径只参与分组，界面继续使用最近操作记录的原始路径。
            let display_path = project_path(&members[0].latest);
            let path = display_path.as_deref().unwrap_or(path);
            let name = project_name(path, &members);
            operation.latest.kind = "project".into();
            operation.latest.detail = serde_json::json!({
                "project_path": path,
                "subject": { "kind": "project", "name": name },
            });
            operation.project_group = Some(ProjectGroup {
                path: path.to_owned(),
                name,
                members,
            });
            operation
        } else if let (Some(run_id), true) = (key.strip_prefix("run:"), members.len() > 1) {
            let mut operation = fold(&mut members);
            operation.latest.detail = serde_json::json!({ "run_id": run_id });
            operation.run_group = Some(RunGroup {
                run_id: run_id.to_owned(),
                members,
            });
            operation
        } else {
            members.remove(0)
        };
        entries.push(entry);
    }
    entries.retain(|entry| {
        let time = time_of(entry);
        query
            .status
            .as_ref()
            .is_none_or(|status| &entry.latest.status == status)
            && query.from_ms.is_none_or(|from| time >= from)
            && query.to_ms.is_none_or(|to| time <= to)
            && query
                .needs_reconciliation
                .is_none_or(|wanted| entry.needs_reconciliation == wanted)
    });
    entries.sort_by(|a, b| {
        let order = time_of(a)
            .cmp(&time_of(b))
            .then_with(|| a.latest.operation_id.cmp(&b.latest.operation_id));
        if query.ascending {
            order
        } else {
            order.reverse()
        }
    });
    let total = entries.len() as u64;
    let items = entries
        .into_iter()
        .skip(usize::try_from(query.offset).unwrap_or(usize::MAX))
        .take(usize::try_from(query.limit).unwrap_or(usize::MAX))
        .collect();
    Ok(Page { items, total })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn finished(history: &History, kind: &str, case: &str, status: &str, time: i64) {
        let mut event = Event::start(kind);
        event.case_path = Some(case.into());
        event.time_ms = Some(time);
        history.append(&event).unwrap();
        let mut done = event.next(EventPhase::Finished, status);
        done.time_ms = Some(time + 10);
        history.append(&done).unwrap();
    }

    /// 建研究、研究运行、研究成员的运行都归到建研究的那个项目，不再成为叫 studies 或项目父目录的"项目"。
    #[test]
    fn studies_belong_to_the_project_they_were_created_in() {
        let event = |kind: &str, path: &str| {
            let mut event = Event::start(kind);
            event.case_path = Some(path.into());
            event
        };
        let project = Some("/work/ep".to_owned());
        assert_eq!(project_path(&event("study-create", "/work/ep")), project);
        assert_eq!(
            project_path(&event("study", "/work/ep/.colm/studies/s-1")),
            project
        );
        assert_eq!(
            project_path(&event(
                "run",
                "/work/ep/.colm/studies/s-1/members/m000001/hb"
            )),
            project
        );
        assert_eq!(project_path(&event("run", "/work/ep/hb")), project);
    }

    #[test]
    fn one_entry_per_project_folder_with_its_operations_as_members() {
        let root = std::env::temp_dir().join(format!("colm-projects-{}", new_id()));
        let server = root.join("cache-hash");
        for site in ["AT-Neu", "AU-Cpr"] {
            std::fs::create_dir_all(server.join(site)).unwrap();
            std::fs::write(
                server.join(site).join(".colm-desktop.json"),
                json!({"remote_directory": format!("/tera11/colm-desktop/222/{site}")}).to_string(),
            )
            .unwrap();
        }
        let at = server.join("AT-Neu").to_string_lossy().into_owned();
        let au = server.join("AU-Cpr").to_string_lossy().into_owned();
        let h = History::open(":memory:").unwrap();
        finished(&h, "run", &at, "succeeded", 1_000);
        // A run folder inside a case belongs to that case's project.
        finished(&h, "run", &format!("{at}/runs/run-1"), "succeeded", 1_500);
        finished(&h, "run", &au, "failed", 2_000);
        // A case import repeats a server job as an unconfirmed placeholder.
        let mut imported =
            Event::start("remote_run").next(EventPhase::Imported, "needs_reconciliation");
        imported.case_path = Some(au.clone());
        imported.time_ms = Some(2_500);
        h.append(&imported).unwrap();
        finished(&h, "run", "/local/single/CN-Cng", "succeeded", 500);
        let mut study = Event::start("study");
        study.time_ms = Some(3_000);
        h.append(&study.next(EventPhase::Finished, "succeeded"))
            .unwrap();

        let page = h
            .query(&Query {
                group_projects: true,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(page.total, 3, "server project, local project, lone study");
        assert_eq!(page.items[0].latest.kind, "study", "newest activity first");
        let project = page.items[1].project_group.as_ref().unwrap();
        assert_eq!(
            project.name, "222",
            "named by the server folder, not the cache hash"
        );
        assert_eq!(project.members.len(), 4);
        assert_eq!(page.items[1].latest.kind, "project");
        assert_eq!(page.items[1].latest.status, "completed_with_failures");
        assert!(
            !page.items[1].needs_reconciliation,
            "imported placeholders do not decide"
        );
        assert!(page.items[1].latest.case_path.is_none());
        assert_eq!(page.items[2].project_group.as_ref().unwrap().name, "single");

        let failed = h
            .query(&Query {
                group_projects: true,
                status: Some("completed_with_failures".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(failed.total, 1);
        let paged = h
            .query(&Query {
                group_projects: true,
                offset: 1,
                limit: 1,
                ..Default::default()
            })
            .unwrap();
        assert_eq!((paged.total, paged.items.len()), (3, 1));
        assert!(paged.items[0].project_group.is_some());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn mixed_projects_preserve_attention_states() {
        for success in ["succeeded", "completed", "ui_succeeded"] {
            assert_eq!(aggregate_status(&[success, "paused"]), "paused");
            assert_eq!(aggregate_status(&["needs_review", success]), "needs_review");
        }
        assert_eq!(
            aggregate_status(&["paused", "needs_review"]),
            "needs_review"
        );
        assert_eq!(
            aggregate_status(&["ui_failed", "needs_review"]),
            "needs_review"
        );
        assert_eq!(aggregate_status(&["paused", "running"]), "running");
        assert_eq!(aggregate_status(&["needs_review", "queued"]), "unknown");
    }

    #[test]
    fn statuses_fold_with_the_run_grouping_precedence() {
        assert_eq!(aggregate_status(&["succeeded", "succeeded"]), "succeeded");
        assert_eq!(aggregate_status(&["succeeded", "running"]), "running");
        assert_eq!(
            aggregate_status(&["succeeded", "failed"]),
            "completed_with_failures"
        );
        assert_eq!(aggregate_status(&["failed", "failed"]), "failed");
        assert_eq!(aggregate_status(&["succeeded", "cancelled"]), "cancelled");
        assert_eq!(aggregate_status(&["succeeded", "queued"]), "unknown");
        // assistant UI 的终态与运行终态语义相同，不能因为状态名新就落到 unknown。
        assert_eq!(aggregate_status(&["ui_succeeded"]), "succeeded");
        assert_eq!(
            aggregate_status(&["succeeded", "ui_succeeded"]),
            "succeeded"
        );
        assert_eq!(
            aggregate_status(&["succeeded", "ui_failed"]),
            "completed_with_failures"
        );
        assert_eq!(aggregate_status(&["paused"]), "paused");
        assert_eq!(aggregate_status(&["needs_review"]), "needs_review");
    }
}
