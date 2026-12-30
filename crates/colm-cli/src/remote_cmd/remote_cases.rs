//! Server-side case creation; only namelist text crosses back to the desktop.
use super::*;

const SCRIPT: &str = include_str!("remote_cases.py");
const BATCH: &str = include_str!("remote_cases_batch.py");

// Keep this list in sync with cmd_scan and its site, file matching and CF time dependencies.
// Only a read-only scan may reuse another official CLI, including pre-capability builds.
const SCAN_INPUTS: &[&str] = &[
    "Cargo.toml",
    "Cargo.lock",
    "crates/colm-cli/Cargo.toml",
    "crates/colm-cli/src/main.rs",
    "crates/colm-srfdata/Cargo.toml",
    "crates/colm-srfdata/src/site.rs",
    "crates/colm-forcing/Cargo.toml",
    "crates/colm-forcing/src/lib.rs",
    "crates/colm-forcing/src/check.rs",
    "crates/colm-forcing/src/met.rs",
    "crates/colm-forcing/src/civil.rs",
    "crates/colm-forcing/src/gapfill.rs",
];

fn same_reader(current: &Path, previous: &Path) -> bool {
    SCAN_INPUTS.iter().all(|path| {
        matches!(
            (std::fs::read(current.join(path)), std::fs::read(previous.join(path))),
            (Ok(a), Ok(b)) if a == b
        )
    })
}

fn cached_scanner(
    opts: &Opts,
    current: &colm_model::FrozenRevision,
    installed: impl Fn(&str) -> Result<bool>,
) -> Result<Option<String>> {
    use crate::model_version::{cache_dir, cached_source_dir, registry, verify_code};
    use colm_model::{CodeKind, VersionRef};

    if current.code.kind != CodeKind::Official
        || opts.get("--prebuilt").is_some()
        || opts.get("--engine-mode").is_some_and(|mode| mode != "auto")
    {
        return Ok(None);
    }
    let snapshot_id = |code: &colm_model::CodeRef| -> Result<String> {
        let path = cached_source_dir(opts, code)?;
        let source = if path.is_file() {
            Source::Tarball(path)
        } else {
            Source::Checkout(path)
        };
        Ok(engine::snapshot(&source)?.id)
    };
    let id = snapshot_id(&current.code)?;
    if installed(&id)? {
        return Ok(Some(id));
    }
    let store = registry(opts)?;
    let source = cache_dir(opts, &current.code)?.join("source");
    // Only enumerate official metadata. Registry::list also verifies unrelated model assets.
    let Ok(entries) = std::fs::read_dir(store.root().join("versions/official")) else {
        return Ok(None);
    };
    let mut revisions: Vec<u64> = entries
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
        .collect();
    revisions.sort_unstable();
    let mut seen = std::collections::BTreeSet::new();
    for revision in revisions.into_iter().rev() {
        // At most three distinct cached alternatives, regardless of gaps or the selected version.
        if seen.len() == 3 {
            break;
        }
        let Ok(old) = store.get(&VersionRef {
            id: "official".into(),
            revision,
        }) else {
            continue;
        };
        if old.code.kind != CodeKind::Official
            || old.code.source_sha256 == current.code.source_sha256
        {
            continue;
        }
        let Ok(dir) = cache_dir(opts, &old.code) else {
            continue;
        };
        if !dir.join("code.json").is_file()
            || !dir.join("source").is_dir()
            || !seen.insert(old.code.source_sha256.clone())
            || !same_reader(&source, &dir.join("source"))
            || verify_code(opts, &old.code).is_err()
        {
            continue;
        }
        let Ok(candidate) = snapshot_id(&old.code) else {
            continue;
        };
        if candidate != id && installed(&candidate)? {
            return Ok(Some(candidate));
        }
    }
    Ok(None)
}

pub(crate) fn cmd(opts: &Opts, action: &str) -> Result<()> {
    let ssh = Ssh::new(&opts.need_str("--host")?)?;
    let root = root_of(opts)?;
    let request: serde_json::Value =
        serde_json::from_slice(&std::fs::read(opts.need("--request")?)?)?;
    let mut prepared = Opts {
        flags: opts.flags.clone(),
        positional: opts.positional.clone(),
    };
    let mut scan_revision = None;
    if let Some(selected) = crate::model_version::selected(opts)? {
        let frozen = crate::model_version::registry(opts)?.get(&selected)?;
        crate::model_version::cache_code(opts, &frozen.code)?;
        crate::model_version::verify_code(opts, &frozen.code)?;
        prepared = frozen_source_options(opts, &frozen.code)?;
        if action == "scan" {
            scan_revision = Some(frozen);
        }
    }
    // `prepare` 只做 `create`/`scan` 前半段的引擎准备：界面选中服务器时就在后台跑，
    // 软件更新后那次几分钟的服务器端编译不再压在"读取站点"或"创建算例"上。
    let needs_engine = matches!(action, "create" | "create-batch" | "scan" | "prepare");
    let lock = if needs_engine {
        Some(colm_remote::engine_inventory::LifecycleLock::acquire(
            &ssh, &root,
        )?)
    } else {
        None
    };
    let operation = || -> Result<serde_json::Value> {
        // `prepare` 要把"这次是复用已有引擎还是为新源码快照编了一次"告诉界面：复用说清楚，
        // 用户就不会把软件更新后的一次性编译误当成每次运行都重复编译。
        let mut prepared_engine: Option<(String, bool)> = None;
        // Hold the same cleanup lease through selection and scan, without taking the build lock.
        let reader = match &scan_revision {
            Some(frozen) => cached_scanner(opts, frozen, |id| {
                colm_remote::probe::engine_installed(&ssh, &root, id)
            })?,
            None => None,
        };
        let cli = if let Some(id) = reader {
            format!("{}/bin/colm-cli", engine::engine_dir(&root, &id))
        } else if needs_engine {
            let version = remote_version(&prepared)?;
            let engine = choose_engine(&prepared, &ssh, &root, version.as_ref())?;
            let uploaded = engine.upload(&ssh, &root)?;
            let built = build_on_login_node(&ssh, &root, &engine)?;
            prepared_engine = Some((engine.id().to_owned(), !uploaded && !built));
            format!("{}/bin/colm-cli", engine::engine_dir(&root, engine.id()))
        } else {
            String::new()
        };
        if action == "prepare" {
            return Ok(match prepared_engine {
                Some((id, cached)) => prepare_reply(&id, cached),
                None => json!({"ready": true}),
            });
        }
        if let Some(single) = action.strip_suffix("-batch") {
            return run_batch(&ssh, single, &request, &cli);
        }
        let payload = ascii_json(&json!({"action":action,"request":request,"cli":cli}))?;
        let script = SCRIPT.replace(
            "payload = json.loads(sys.argv[1])",
            &format!("payload = json.loads({})", serde_json::to_string(&payload)?),
        );
        let script = format!("python3 - <<'COLM_REMOTE_CASE_PY'\n{script}\nCOLM_REMOTE_CASE_PY\n");
        Ok(serde_json::from_str(&ssh.run_ok(&script)?)?)
    };
    let output = if let Some(mut lock) = lock {
        let result = lock.run(operation);
        let unlocked = lock.finish();
        let output = result?;
        unlocked?;
        output
    } else {
        operation()?
    };
    println!("{output}");
    Ok(())
}

/// JSON with every non-ASCII character written as `\uXXXX`. Data embedded in a Python program
/// piped to a server must be ASCII: Python 3.6 (CentOS 8's `python3`) checks a very long source
/// line in fixed-size chunks and rejects a multi-byte character that straddles two of them
/// (`SyntaxError: Non-UTF-8 code starting with '\xe6'`), which a batch of site requests with any
/// Chinese in it will hit. 2026-10-19, reproduced on bd with a 113 KB line.
fn ascii_json(value: &serde_json::Value) -> Result<String> {
    let text = serde_json::to_string(value)?;
    let mut ascii = String::with_capacity(text.len());
    for character in text.chars() {
        if character.is_ascii() {
            ascii.push(character);
        } else {
            let mut units = [0u16; 2];
            for unit in character.encode_utf16(&mut units) {
                ascii.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }
    Ok(ascii)
}

/// `{"items": [request, ...]}` → `{"results": [{"ok": response} | {"error": message}, ...]}`,
/// in item order. Each item runs as its own `remote_cases.py` process on the server, so a
/// failure stays with its item and its creation claim behaves exactly as for one request.
/// Compiler jobs for the engine build on a shared login node.
const LOGIN_NODE_BUILD_JOBS: u32 = 4;

/// `prepare` 的应答：界面据此说明"复用已有引擎"还是"为新源码快照编了一次"。
/// 引擎的目录名就是源码快照的标识，界面只显示前 8 位。
fn prepare_reply(id: &str, cached: bool) -> serde_json::Value {
    json!({"ready": true, "engine": {"id": id, "cached": cached}})
}

/// Build an uploaded source engine on the login node (nothing to do once it is built). Compute
/// nodes cannot be relied on to build it: 天河's have no `cc`, so a job building the engine fails
/// at the link step (2026-10-19).
///
/// Return whether this call actually compiled. `ensure_script` only prints "building the Rust
/// engine" when it enters the build branch; that flag lets `prepare` tell the UI a cached engine
/// was reused without adding another SSH round trip.
pub(super) fn build_on_login_node(ssh: &Ssh, root: &str, engine: &Engine) -> Result<bool> {
    let Engine::Source(snapshot) = engine else {
        return Ok(false);
    };
    // Keep build output away from the JSON response. This runs on the login node, which
    // other users share and where heavy programs are discouraged (星逸, 摆渡船): four
    // compiler jobs at the lowest priority.
    let build = || -> Result<bool> {
        let output = ssh.run_ok(&format!(
            "set -e\nrenice -n 19 -p $$ >/dev/null 2>&1 || true\ncd {}\n{}",
            quote(root),
            engine::ensure_script(root, engine.id(), LOGIN_NODE_BUILD_JOBS)
        ))?;
        Ok(output.contains("building the Rust engine"))
    };
    match build() {
        Ok(built) => Ok(built),
        Err(error) => {
            // The connectivity check fetches two tiny files; a slow proxy passes it and can
            // still time out on real downloads (天河's: 8 KB/s from GitHub, 2026-10-19).
            // Such a failure gets one offline retry.
            if !colm_remote::offline::looks_like_network_failure(&format!("{error:#}")) {
                return Err(error);
            }
            eprintln!(
                "the server failed to download build dependencies; sending them from this computer"
            );
            colm_remote::offline::stage(ssh, root, &engine::lock_text(snapshot)?, &|line| {
                eprintln!("{line}")
            })?;
            build()
        }
    }
}

fn run_batch(
    ssh: &Ssh,
    action: &str,
    request: &serde_json::Value,
    cli: &str,
) -> Result<serde_json::Value> {
    anyhow::ensure!(
        matches!(action, "create" | "publish" | "abort"),
        "unsupported batch action {action}"
    );
    let items = request["items"]
        .as_array()
        .context("a batch request needs an items list")?;
    let jobs = items
        .iter()
        .map(|item| ascii_json(&json!({"action":action,"request":item,"cli":cli})))
        .collect::<Result<Vec<_>, _>>()?;
    // The data rides inside the program text on stdin: one argv string is capped at 128 KiB
    // on Linux, which a batch of a few dozen sites can exceed.
    let program = BATCH
        .replace(
            "SCRIPT = json.loads(sys.argv[1])",
            &format!(
                "SCRIPT = json.loads({})",
                serde_json::to_string(&serde_json::to_string(SCRIPT)?)?
            ),
        )
        .replace(
            "JOBS = json.loads(sys.argv[2])",
            &format!(
                "JOBS = json.loads({})",
                serde_json::to_string(&serde_json::to_string(&jobs)?)?
            ),
        );
    let script =
        format!("python3 - <<'COLM_REMOTE_CASE_BATCH_PY'\n{program}\nCOLM_REMOTE_CASE_BATCH_PY\n");
    let output: serde_json::Value = serde_json::from_str(&ssh.run_ok(&script)?)?;
    anyhow::ensure!(
        output["results"].as_array().map(Vec::len) == Some(items.len()),
        "the server answered a batch of {} with a different number of results",
        items.len()
    );
    Ok(output)
}

fn frozen_source_options(opts: &Opts, code: &colm_model::CodeRef) -> Result<Opts> {
    let mut prepared = Opts {
        flags: opts
            .flags
            .iter()
            .filter(|(key, _)| !matches!(key.as_str(), "--model-version" | "--frozen-model-source"))
            .cloned()
            .collect(),
        positional: opts.positional.clone(),
    };
    if code.kind == colm_model::CodeKind::Official {
        prepared.flags.push((
            "--frozen-model-source".into(),
            crate::model_version::cached_source_dir(opts, code)?
                .to_string_lossy()
                .into_owned(),
        ));
    } else {
        prepared = crate::model_version::cached_options(&prepared, code)?
            .context("frozen workspace source cache is missing")?;
        prepared.flags.push((
            "--model-version".into(),
            code.workspace
                .clone()
                .context("frozen workspace name is missing")?,
        ));
    }
    Ok(prepared)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_prefers_current_else_verified_compatible_official_else_builds() -> Result<()> {
        use crate::model_version::{cache_dir, registry};
        use std::fs;
        let root = std::env::temp_dir().join(format!("colm-reader-cache-{}", std::process::id()));
        let opts = Opts::parse(&["--model-root".into(), root.display().to_string()])?;
        let store = registry(&opts)?;
        let install = |release: &str, commit| -> Result<_> {
            let repo = root.join(release);
            for path in SCAN_INPUTS {
                let file = repo.join(path);
                fs::create_dir_all(file.parent().unwrap())?;
                fs::write(file, "same reader")?;
            }
            fs::write(repo.join("crates/physics.rs"), release)?;
            colm_workspace::git::run(&repo, &["init", "-q"])?;
            let code = colm_model::CodeRef {
                kind: colm_model::CodeKind::Official,
                workspace: None,
                commit,
                source_sha256: source_content_sha256(&repo)?,
            };
            let cache = cache_dir(&opts, &code)?;
            let bin = cache.join("bin");
            fs::create_dir_all(&bin)?;
            fs::rename(&repo, cache.join("source"))?;
            let exe = |name: &str| bin.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
            for (_, name) in engine::BINARIES {
                fs::write(exe(name), name)?;
            }
            let hashes = crate::provenance::program_identities(&exe("colm-cli"))?;
            fs::write(
                bin.join("colm-build-source.json"),
                json!({
                    "schema":1,"source_sha256":code.source_sha256,"program_sha256":hashes
                })
                .to_string(),
            )?;
            fs::write(cache.join("code.json"), serde_json::to_vec(&code)?)?;
            fs::write(cache.join("artifacts.json"), "{}")?;
            Ok((
                store.install_official(code)?,
                engine::snapshot(&Source::Checkout(cache.join("source")))?.id,
            ))
        };
        let (old, old_id) = install("old", None)?;
        let (pruned, _) = install("pruned", None)?;
        let (missing, _) = install("missing", None)?;
        let (missing2, _) = install("missing2", None)?;
        let (new, new_id) = install("new", None)?;
        fs::remove_dir_all(
            root.join("versions/official")
                .join(pruned.version.revision.to_string()),
        )?;
        for revision in [missing, missing2] {
            fs::remove_dir_all(cache_dir(&opts, &revision.code)?)?;
        }
        assert_ne!(old_id, new_id);
        assert_eq!(
            cached_scanner(&opts, &new, |_| Ok(true))?,
            Some(new_id.clone())
        );
        // A rollback may use a newer official reader, even for a parameter-only derivative.
        assert_eq!(
            cached_scanner(&opts, &old, |id| Ok(id == new_id))?,
            Some(new_id.clone())
        );
        let mut tuned = old.clone();
        tuned.version.id = "tuned".into();
        assert_eq!(
            cached_scanner(&opts, &tuned, |id| Ok(id == new_id))?,
            Some(new_id.clone())
        );
        assert_eq!(
            cached_scanner(&opts, &new, |id| Ok(id == old_id))?,
            Some(old_id.clone())
        );
        assert!(cached_scanner(&opts, &new, |_| Ok(false))?.is_none());
        fs::write(
            cache_dir(&opts, &old.code)?.join("source/crates/physics.rs"),
            "damaged",
        )?;
        assert!(cached_scanner(&opts, &new, |id| Ok(id == old_id))?.is_none());
        let (_, next_id) = install("next", None)?;
        let (_, latest_id) = install("latest", None)?;
        install("latest", Some("a".repeat(40)))?;
        let (current, current_id) = install("current", None)?;
        let (_, newest_id) = install("newest", None)?;
        let probes = std::cell::RefCell::new(Vec::new());
        assert!(cached_scanner(&opts, &current, |id| {
            probes.borrow_mut().push(id.to_owned());
            Ok(false)
        })?
        .is_none());
        assert_eq!(
            probes.into_inner(),
            [current_id, newest_id, latest_id, next_id]
        );
        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn reader_requires_matching_site_and_forcing_code_not_a_matching_simulator() {
        let root = std::env::temp_dir().join(format!("colm-scan-inputs-{}", std::process::id()));
        let a = root.join("a");
        let b = root.join("b");
        for dir in [&a, &b] {
            for path in SCAN_INPUTS {
                let path = dir.join(path);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, "same").unwrap();
            }
        }
        std::fs::write(
            b.join("crates/colm-cli/src/remote_cmd.rs"),
            "new deployment",
        )
        .unwrap();
        assert!(same_reader(&a, &b));
        for path in [
            "crates/colm-cli/src/main.rs",
            "crates/colm-srfdata/src/site.rs",
            "crates/colm-forcing/src/gapfill.rs",
            "Cargo.lock",
        ] {
            std::fs::write(b.join(path), "changed").unwrap();
            assert!(!same_reader(&a, &b), "{path}");
            std::fs::write(b.join(path), "same").unwrap();
        }
        std::fs::remove_file(b.join("crates/colm-forcing/src/met.rs")).unwrap();
        assert!(!same_reader(&a, &b));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn prepare_reply_names_the_engine_snapshot_and_whether_it_was_reused() {
        // 界面靠这两个字段区分"复用已有引擎"和"为新源码快照编了一次"；字段名/形状必须稳定。
        assert_eq!(
            prepare_reply("deadbeef0123456789", true),
            json!({"ready": true, "engine": {"id": "deadbeef0123456789", "cached": true}})
        );
        assert_eq!(
            prepare_reply("deadbeef0123456789", false)["engine"]["cached"],
            json!(false)
        );
        assert_eq!(prepare_reply("x", true)["engine"]["id"], json!("x"));
    }

    #[test]
    fn data_embedded_in_server_programs_is_ascii_and_round_trips() {
        let value = json!({
            "name": "站点AT-Neu",
            "note": "创建\"算例\"\\路径",
            "emoji": "😀",
            "items": ["é", "plain"],
        });
        let text = ascii_json(&value).unwrap();
        assert!(text.is_ascii(), "{text}");
        assert!(text.contains("\\u7ad9") && text.contains("\\ud83d\\ude00"));
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&text).unwrap(),
            value
        );
        // A batch of a few dozen requests is one very long line: it stays ASCII as a whole.
        let items: Vec<_> = (0..400)
            .map(|index| json!({"name": format!("站点{index}"), "note": "创建".repeat(40)}))
            .collect();
        let long = ascii_json(&json!(items)).unwrap();
        assert!(long.len() > 100_000 && long.is_ascii());
    }

    #[test]
    fn frozen_workspace_case_creation_retains_workspace_provenance_and_cached_source() {
        let root =
            std::env::temp_dir().join(format!("colm-frozen-case-workspace-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let repo = root.join("source");
        std::fs::create_dir_all(&repo).unwrap();
        colm_workspace::git::run(&repo, &["init", "-q", "-b", "main"]).unwrap();
        colm_workspace::git::set_identity(&repo).unwrap();
        std::fs::write(repo.join("Cargo.toml"), "[workspace]\nmembers = []\n").unwrap();
        colm_workspace::git::run(&repo, &["add", "-A"]).unwrap();
        colm_workspace::git::run(&repo, &["commit", "-q", "-m", "fixture"]).unwrap();
        let code = colm_model::CodeRef {
            kind: colm_model::CodeKind::Workspace,
            workspace: Some("snow".into()),
            commit: Some(colm_workspace::git::head(&repo).unwrap()),
            source_sha256: source_content_sha256(&repo).unwrap(),
        };
        let opts = Opts::parse(&[
            "--model-root".into(),
            root.join("models").display().to_string(),
            "--model-version".into(),
            "stale-selection".into(),
            "--frozen-model-source".into(),
            "stale-official-source".into(),
            "--workspace-root".into(),
            root.join("live-workspaces").display().to_string(),
        ])
        .unwrap();
        let source = crate::model_version::cached_source_dir(&opts, &code).unwrap();
        let workspace_root = source.parent().unwrap().parent().unwrap();
        let cache = workspace_root.parent().unwrap();
        let workspace =
            colm_workspace::Workspace::create(workspace_root, "snow", repo.to_str().unwrap(), None)
                .unwrap();
        std::fs::write(cache.join("code.json"), serde_json::to_vec(&code).unwrap()).unwrap();
        std::fs::write(cache.join("artifacts.json"), "{}").unwrap();
        let prepared = frozen_source_options(&opts, &code).unwrap();
        assert!(prepared.get("--frozen-model-source").is_none());
        assert_eq!(prepared.get("--model-version").as_deref(), Some("snow"));
        let version = remote_version(&prepared).unwrap().unwrap();
        assert_eq!(version.kind, colm_model::CodeKind::Workspace);
        assert_eq!(version.src, workspace.src());
        assert_eq!(version.head, code.commit.unwrap());
        assert_eq!(version.value["kind"], "workspace");
        assert!(version.kernel_identity().starts_with("ws-snow-"));
        let official_code = colm_model::CodeRef {
            kind: colm_model::CodeKind::Official,
            workspace: None,
            commit: None,
            source_sha256: code.source_sha256,
        };
        let official_opts = frozen_source_options(&opts, &official_code).unwrap();
        assert!(official_opts.get("--model-version").is_none());
        let official = remote_version(&official_opts).unwrap().unwrap();
        assert_eq!(official.kind, colm_model::CodeKind::Official);
        assert_eq!(
            official.src,
            crate::model_version::cached_source_dir(&opts, &official_code).unwrap()
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
