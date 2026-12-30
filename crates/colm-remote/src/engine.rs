//! 远程的 Rust 引擎：把源码快照传到服务器，在上面编译 `colm-cli`、`mksrfdata-rs`、`mkinidata-rs`、`colm-rs`。
//!
//! 快照按文件内容（路径加字节）算标识，同一份源码永远是同一个标识，编好一次就一直用。服务器上的布局：
//! `<根>/engine/<标识>/src`（源码）、`<根>/engine/<标识>/bin`（四个程序），`<根>/target`（各快照共用的
//! cargo 编译目录，增量编译）。编译期会用 `include_str!` 读入 `vendor/CoLM202X` 里的文件（强迫场模板、
//! 常数表），所以快照要带上 `vendor`（第 637 轮在 T7920 上实测：不带就编译失败）。

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, ensure, Context, Result};
use sha2::{Digest, Sha256};

use serde::Serialize;

use crate::ssh::{quote, Ssh};

/// 远程要编的四个程序：（包，可执行文件）。
pub const BINARIES: [(&str, &str); 4] = [
    ("colm-cli", "colm-cli"),
    ("colm-srfdata", "mksrfdata-rs"),
    ("colm-init", "mkinidata-rs"),
    ("colm-runtime", "colm-rs"),
];

/// 快照包含的仓库路径：编译远程引擎要用的（整个 workspace 加编译期读入的 `vendor`）。快照标识只按这些文件算，
/// 所以只改文档不会让服务器重新上传、重新编译。
pub const SNAPSHOT_PATHS: [&str; 12] = [
    "Cargo.toml",
    "Cargo.lock",
    ".gitattributes",
    "crates",
    "oracle",
    "xtask",
    "vendor",
    "scripts",
    ".cargo",
    ".github",
    "Makefile",
    "Makeoptions",
];

/// 安装包随附的源码包（`engine-pack`）在编译用的之外多带的路径：文档。安装版的助手靠它们搜文档
/// （`search_docs`）与读源码（`--source app`）；远程编译用不着，不进快照标识。
pub const PACK_EXTRA_PATHS: [&str; 1] = ["docs"];

/// Logical file links materialized by Windows extraction, kept when freezing/copying sources.
pub const SOURCE_LINKS_FILE: &str = ".colm-source-links.json";

/// Read and validate the relative paths recorded for materialized source links.
pub fn source_links(root: &Path) -> Result<std::collections::BTreeMap<PathBuf, PathBuf>> {
    let path = root.join(SOURCE_LINKS_FILE);
    let metadata = match std::fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Default::default()),
        Err(error) => return Err(error.into()),
    };
    ensure!(
        metadata.is_file(),
        "source link metadata must be a regular file"
    );
    let links: std::collections::BTreeMap<PathBuf, PathBuf> =
        serde_json::from_slice(&std::fs::read(path)?)?;
    for (path, target) in &links {
        ensure!(
            !path.as_os_str().is_empty()
                && path
                    .components()
                    .all(|part| matches!(part, std::path::Component::Normal(_)))
                && path != Path::new(SOURCE_LINKS_FILE),
            "invalid materialized source link path"
        );
        ensure!(
            !target.as_os_str().is_empty()
                && !target.components().any(|part| matches!(
                    part,
                    std::path::Component::Prefix(_) | std::path::Component::RootDir
                )),
            "source link must be relative"
        );
    }
    Ok(links)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceFileLink {
    pub target: PathBuf,
    pub resolved_file: PathBuf,
}

/// Source links may select another source file; they must never import files from outside.
pub fn source_file_link(root: &Path, relative: &Path) -> Result<SourceFileLink> {
    let links = source_links(root)?;
    let link = resolve_source_file_link(root, relative, &links)?;
    if links.contains_key(relative) {
        let path = root.join(relative);
        ensure!(
            std::fs::symlink_metadata(&path)?.is_file()
                && std::fs::read(&path)? == std::fs::read(&link.resolved_file)?,
            "materialized source link differs from its target: {}",
            path.display()
        );
    }
    Ok(link)
}

/// Resolve a link using validated metadata, without requiring its materialized copy to be current.
pub fn resolve_source_file_link(
    root: &Path,
    relative: &Path,
    links: &std::collections::BTreeMap<PathBuf, PathBuf>,
) -> Result<SourceFileLink> {
    ensure!(
        relative
            .components()
            .all(|component| matches!(component, std::path::Component::Normal(_))),
        "source link path must stay inside its root"
    );
    let canonical_root = root.canonicalize()?;
    let path = root.join(relative);
    let target = match links.get(relative) {
        Some(target) => target.clone(),
        None => std::fs::read_link(&path)?,
    };
    ensure!(
        !target.is_absolute()
            && !target.components().any(|part| matches!(
                part,
                std::path::Component::Prefix(_) | std::path::Component::RootDir
            )),
        "source link must be relative: {}",
        path.display()
    );
    // Inspect every link in the resolution chain, including links used as path components.
    let mut unresolved = path.strip_prefix(root)?.to_path_buf();
    let mut seen = std::collections::BTreeSet::new();
    loop {
        let mut current = canonical_root.clone();
        let parts = unresolved
            .components()
            .map(|part| part.as_os_str().to_owned())
            .collect::<Vec<_>>();
        let mut followed = None;
        for (index, part) in parts.iter().enumerate() {
            current.push(part);
            let logical_target = links.get(current.strip_prefix(&canonical_root)?);
            if logical_target.is_some()
                || std::fs::symlink_metadata(&current)?
                    .file_type()
                    .is_symlink()
            {
                ensure!(seen.insert(current.clone()), "source link cycle");
                let next = match logical_target {
                    Some(target) => target.clone(),
                    None => {
                        current.canonicalize().with_context(|| {
                            format!("source link is broken or cyclic: {}", current.display())
                        })?;
                        std::fs::read_link(&current)?
                    }
                };
                ensure!(
                    !next.is_absolute()
                        && !next.components().any(|part| matches!(
                            part,
                            std::path::Component::Prefix(_) | std::path::Component::RootDir
                        )),
                    "absolute source link in resolution chain"
                );
                ensure!(
                    index + 1 == parts.len(),
                    "source directory links are not supported"
                );
                // Joining onto a Windows verbatim root removes `..` before we can validate it.
                let next_path = current
                    .parent()
                    .context("source link has no parent")?
                    .strip_prefix(&canonical_root)?
                    .join(next);
                followed = Some(normalize_inside(&canonical_root, &next_path)?);
                break;
            }
        }
        match followed {
            Some(next) => unresolved = next,
            None => {
                let resolved_file = current.canonicalize()?;
                ensure!(
                    resolved_file.starts_with(&canonical_root)
                        && std::fs::symlink_metadata(&resolved_file)?.is_file(),
                    "source link must resolve to an internal regular file: {}",
                    path.display()
                );
                return Ok(SourceFileLink {
                    target,
                    resolved_file,
                });
            }
        }
    }
}

// Path::components erases `.` and trailing separators, which require directory traversal.
fn raw_relative_parts(path: &Path) -> Result<Vec<&str>> {
    Ok(path
        .to_str()
        .context("source link target is not UTF-8")?
        .split(|c| c == '/' || (cfg!(windows) && c == '\\'))
        .collect())
}

fn normalize_inside(root: &Path, path: &Path) -> Result<PathBuf> {
    let mut normalized = PathBuf::new();
    let parts = raw_relative_parts(path)?;
    for (index, part) in parts.iter().enumerate() {
        match *part {
            "" | "." => {}
            ".." => ensure!(normalized.pop(), "source link escapes root"),
            part => normalized.push(part),
        }
        if index + 1 < parts.len() {
            ensure!(
                std::fs::symlink_metadata(root.join(&normalized))?.is_dir(),
                "source link traverses a missing directory, file or directory link"
            );
        }
    }
    Ok(normalized)
}

fn logical_path(path: &Path) -> Result<String> {
    path.components()
        .map(|part| {
            part.as_os_str()
                .to_str()
                .context("source path is not UTF-8")
        })
        .collect::<Result<Vec<_>>>()
        .map(|parts| parts.join("/"))
}

fn hash_source_entry(
    hasher: &mut Sha256,
    path: &str,
    bytes: &[u8],
    link: Option<&Path>,
) -> Result<()> {
    hash_file(hasher, path, bytes);
    if let Some(target) = link {
        hasher.update(b"\0relative-source-link\0");
        hash_file(hasher, path, logical_path(target)?.as_bytes());
    }
    Ok(())
}

const SOURCE_IDENTITY_FILE: &str = "crates/colm-remote/source-identity.json";

fn expanded_source_identity(root: &Path) -> Result<bool> {
    let path = root.join(SOURCE_IDENTITY_FILE);
    match std::fs::symlink_metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
        Ok(metadata) => ensure!(
            metadata.is_file(),
            "source identity marker must be a regular file"
        ),
    }
    let marker: serde_json::Value =
        serde_json::from_slice(&std::fs::read(path)?).context("invalid source identity marker")?;
    // Embedding the capability marker prevents building this implementation without it.
    let supported: serde_json::Value =
        serde_json::from_str(include_str!("../source-identity.json"))?;
    ensure!(marker == supported, "unsupported source identity schema");
    Ok(true)
}

/// Source identity excludes Git metadata, bulk datasets and generated build/cache directories.
/// The same relative-path/byte stream is used for checkouts and extracted packages.
pub fn source_content_sha256(root: &Path) -> Result<String> {
    fn collect(
        root: &Path,
        relative: &Path,
        links: &std::collections::BTreeMap<PathBuf, PathBuf>,
        expanded: bool,
        files: &mut Vec<PathBuf>,
    ) -> Result<()> {
        let path = root.join(relative);
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        if meta.file_type().is_symlink() || links.contains_key(relative) {
            source_file_link(root, relative)?;
            files.push(relative.to_owned());
        } else if meta.is_dir() {
            for entry in std::fs::read_dir(&path)? {
                let entry = entry?;
                let name = entry.file_name();
                if matches!(
                    name.to_str(),
                    Some("target" | ".git" | "node_modules" | "__pycache__" | "cache" | ".cache")
                ) {
                    continue;
                }
                collect(root, &relative.join(name), links, expanded, files)?;
            }
        } else if meta.is_file() {
            let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
            let ext = path
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if matches!(
                name,
                "Cargo.lock" | "Makefile" | "CMakeLists.txt" | "Makeoptions"
            ) || name.starts_with("Makeoptions.")
                || (expanded
                    && (ext == "nml"
                        || matches!(
                            logical_path(relative)?.as_str(),
                            "crates/colm-srfdata/data/LUCY_rawdata.nc"
                                | "crates/colm-srfdata/data/NCAR_urban_properties.nc"
                        )))
                || matches!(
                    ext.as_str(),
                    "rs" | "f"
                        | "f90"
                        | "f95"
                        | "for"
                        | "c"
                        | "h"
                        | "inc"
                        | "cpp"
                        | "hpp"
                        | "py"
                        | "sh"
                        | "ps1"
                        | "js"
                        | "mjs"
                        | "ts"
                        | "json"
                        | "toml"
                        | "mk"
                        | "cmake"
                        | "config"
                        | "cfg"
                        | "github"
                        | "bash"
                        | "yaml"
                        | "yml"
                )
            {
                files.push(relative.to_owned());
            }
        }
        Ok(())
    }
    ensure!(
        !std::fs::symlink_metadata(root)?.file_type().is_symlink(),
        "source root cannot be a symlink"
    );
    ensure!(
        root.join("Cargo.toml").is_file(),
        "source has no Cargo.toml"
    );
    let expanded = expanded_source_identity(root)?;
    let mut files = Vec::new();
    let links = source_links(root)?;
    for path in SNAPSHOT_PATHS {
        if !expanded && path == ".gitattributes" {
            continue;
        }
        collect(root, Path::new(path), &links, expanded, &mut files)?;
    }
    if root.join(".git").exists() {
        // A checkout and its package must bind the same files, excluding ignored scratch output.
        let packaged: std::collections::BTreeSet<_> =
            git_files(root, &SNAPSHOT_PATHS)?.into_iter().collect();
        ensure!(
            !expanded || packaged.contains(SOURCE_IDENTITY_FILE),
            "source identity marker is excluded from the delivery inventory"
        );
        files.retain(|file| packaged.contains(&file.to_string_lossy().replace('\\', "/")));
    }
    files.sort();
    let mut hasher = Sha256::new();
    if expanded {
        hasher.update(b"colm-source-content-v2\0");
    }
    for file in files {
        let path = root.join(&file);
        let link = if std::fs::symlink_metadata(&path)?.file_type().is_symlink()
            || links.contains_key(&file)
        {
            Some(source_file_link(root, &file)?)
        } else {
            None
        };
        let bytes = std::fs::read(
            link.as_ref()
                .map(|link| link.resolved_file.as_path())
                .unwrap_or(&path),
        )?;
        hash_source_entry(
            &mut hasher,
            &logical_path(&file)?,
            &bytes,
            link.as_ref().map(|link| link.target.as_path()),
        )?;
        if let Some(link) = link {
            ensure!(
                source_file_link(root, &file)? == link,
                "source link changed while hashing"
            );
        }
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// 应用自带源码的内容哈希，带缓存。
///
/// `source_content_sha256` 每次把整棵源码树（约 1500 个文件、49 MB）读一遍，要 0.45 s 左右；每条
/// `model-*` 命令都要它，批量运行前逐站绑定版本时 90 个站点光这一项就是 40 多秒（2026-10-22）。
/// 自带源码按压缩包哈希解压、之后不再改，所以把结果连同整棵树的元数据指纹（路径、类型、大小、修改
/// 时间）记在 `cache` 里：指纹一样就直接用，改过任何文件就重算。只读元数据，1500 个文件几毫秒。
/// 代码工作区经常改，不走这里。缓存写不进去不算错，照样返回算出的哈希。
pub fn cached_source_content_sha256(root: &Path, cache: &Path) -> Result<String> {
    let fingerprint = tree_fingerprint(root, &[])?;
    let cache_key = format!("source-identity-v2:{fingerprint}");
    if let Ok(text) = std::fs::read_to_string(cache) {
        if let Some((seen, hash)) = text.trim().split_once(' ') {
            if seen == cache_key && hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Ok(hash.to_owned());
            }
        }
    }
    let hash = source_content_sha256(root)?;
    ensure!(
        tree_fingerprint(root, &[])? == fingerprint,
        "source changed while hashing"
    );
    if let Some(dir) = cache.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let staging = cache.with_extension(format!("tmp-{}", std::process::id()));
    if std::fs::write(&staging, format!("{cache_key} {hash}\n")).is_ok()
        && std::fs::rename(&staging, cache).is_err()
    {
        let _ = std::fs::remove_file(&staging);
    }
    Ok(hash)
}

/// 整棵树的元数据指纹（路径、类型、大小、修改时间）：不跟随符号链接，跳过 `.git`、`target` 与
/// `skip` 里的名字（放在树里的标记文件自己不能算进指纹）。
pub fn tree_fingerprint(root: &Path, skip: &[&str]) -> Result<String> {
    fn walk(root: &Path, relative: &Path, skip: &[&str], out: &mut Vec<String>) -> Result<()> {
        let path = root.join(relative);
        let meta = std::fs::symlink_metadata(&path)?;
        let modified = meta
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|time| time.as_nanos())
            .unwrap_or(0);
        let kind = if meta.file_type().is_symlink() {
            'l'
        } else if meta.is_dir() {
            'd'
        } else {
            'f'
        };
        // 目录只记路径：在目录里写个标记文件就会改它的修改时间，算进去指纹就永远对不上。
        // 文件增删已经体现在路径列表里。
        if kind == 'd' {
            out.push(format!("d\t{}", relative.to_string_lossy()));
        } else {
            out.push(format!(
                "{kind}\t{}\t{}\t{modified}",
                relative.to_string_lossy(),
                meta.len()
            ));
        }
        if meta.is_dir() {
            for entry in std::fs::read_dir(&path)? {
                let name = entry?.file_name();
                if matches!(name.to_str(), Some(".git" | "target"))
                    || name.to_str().is_some_and(|name| skip.contains(&name))
                {
                    continue;
                }
                walk(root, &relative.join(name), skip, out)?;
            }
        }
        Ok(())
    }
    let mut entries = Vec::new();
    walk(root, Path::new(""), skip, &mut entries)?;
    entries.sort();
    let mut hasher = Sha256::new();
    for entry in entries {
        hasher.update(entry.as_bytes());
        hasher.update(b"\n");
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// 引擎源码从哪来。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// 开发环境：一个 git 工作区（取受管理的文件与未被忽略的新文件，含未提交的改动）。
    Checkout(PathBuf),
    /// 安装包：随应用附带的源码包（`.tar.gz`）。
    Tarball(PathBuf),
}

impl Source {
    /// 从某个目录往上找仓库根（有 `Cargo.lock` 与 `crates/colm-cli`）。
    pub fn find_checkout(start: &Path) -> Option<Self> {
        start
            .ancestors()
            .find(|dir| dir.join("Cargo.lock").is_file() && dir.join("crates/colm-cli").is_dir())
            .map(|dir| Self::Checkout(dir.to_path_buf()))
    }
}

/// 快照：标识与要上传的文件。
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub id: String,
    pub source: Source,
    /// `Checkout` 时是仓库根下的相对路径。
    pub files: Vec<String>,
}

/// The spelling of a Windows path every git accepts: no verbatim `\\?\` prefix (which
/// `canonicalize` adds) and forward slashes. MSYS2's git, used by the Windows release job, read
/// `\\?\D:\a\CoLM-Desktop` as `\?D:aCoLM-Desktop` (2026-10-18). Other paths pass unchanged.
fn git_path_spelling(path: &str, windows: bool) -> String {
    if !windows {
        return path.to_owned();
    }
    let plain = if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = path.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        path.to_owned()
    };
    plain.replace('\\', "/")
}

/// Files of a checkout under `paths`: tracked plus not-yet-added, never ignored scratch output.
pub fn git_files(repo: &Path, paths: &[&str]) -> Result<Vec<String>> {
    let output = Command::new("git")
        .arg("-C")
        .arg(git_path_spelling(&repo.to_string_lossy(), cfg!(windows)))
        // 已纳入管理的加上还没 `git add`、也没被忽略的：快照就是工作区里的样子（第 637 轮：新 crate
        // 还没纳入管理时，只取已管理的文件会让 workspace 缺成员而编译失败）。
        .args([
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
            "--",
        ])
        .args(paths)
        .output()
        .context("cannot run git")?;
    if !output.status.success() {
        bail!(
            "git ls-files failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let mut files: Vec<String> = output
        .stdout
        .split(|b| *b == 0)
        .filter(|p| !p.is_empty())
        .map(|p| String::from_utf8_lossy(p).into_owned())
        // 已删除但还没提交的文件不在工作区里。
        .filter(|p| std::fs::symlink_metadata(repo.join(p)).is_ok())
        .collect();
    files.sort();
    Ok(files)
}

fn validate_delivery_inventory(root: &Path, files: &[String]) -> Result<()> {
    let links = source_links(root)?;
    let inventory = files
        .iter()
        .map(PathBuf::from)
        .collect::<std::collections::BTreeSet<_>>();
    let canonical_root = root.canonicalize()?;
    ensure!(
        !expanded_source_identity(root)? || inventory.contains(Path::new(SOURCE_IDENTITY_FILE)),
        "source identity marker is excluded from the delivery inventory"
    );
    for file in files {
        if links.contains_key(Path::new(file))
            || std::fs::symlink_metadata(root.join(file))?
                .file_type()
                .is_symlink()
        {
            let link = source_file_link(root, Path::new(file))?;
            let target = normalize_inside(
                root,
                &Path::new(file)
                    .parent()
                    .unwrap_or(Path::new(""))
                    .join(&link.target),
            )?;
            ensure!(
                inventory.contains(&target)
                    && inventory.contains(link.resolved_file.strip_prefix(&canonical_root)?),
                "source link target is outside the delivery inventory: {file}"
            );
        }
    }
    Ok(())
}

/// 按内容算快照标识：每个文件的路径与字节依次进哈希。
pub fn content_id(base: &Path, files: &[String]) -> Result<String> {
    let mut hasher = Sha256::new();
    let links = source_links(base)?;
    for file in files {
        let path = base.join(file);
        let link = if std::fs::symlink_metadata(&path)?.file_type().is_symlink()
            || links.contains_key(Path::new(file))
        {
            Some(source_file_link(base, Path::new(file))?)
        } else {
            None
        };
        let mut bytes = Vec::new();
        std::fs::File::open(
            link.as_ref()
                .map(|link| link.resolved_file.as_path())
                .unwrap_or(&path),
        )
        .with_context(|| format!("cannot read {file}"))?
        .read_to_end(&mut bytes)?;
        hash_source_entry(
            &mut hasher,
            &logical_path(Path::new(file))?,
            &bytes,
            link.as_ref().map(|link| link.target.as_path()),
        )?;
        if let Some(link) = link {
            ensure!(
                source_file_link(base, Path::new(file))? == link,
                "source link changed while hashing snapshot"
            );
        }
    }
    Ok(format!("{:x}", hasher.finalize())[..16].to_owned())
}

fn hash_file(hasher: &mut Sha256, path: &str, bytes: &[u8]) {
    hasher.update(path.as_bytes());
    hasher.update([0]);
    hasher.update((bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

/// 路径属不属于快照（`SNAPSHOT_PATHS` 之一，或在其下）。
fn in_snapshot(path: &str) -> bool {
    SNAPSHOT_PATHS.iter().any(|p| {
        path == *p
            || path
                .strip_prefix(p)
                .is_some_and(|rest| rest.starts_with('/'))
    })
}

/// 安装包随附的源码包的快照标识：读包里的文件，只取 `SNAPSHOT_PATHS` 下的（不含文档），按与 [`content_id`]
/// 完全相同的算法算。于是同一份源码在开发版与安装版上是同一个标识（服务器上编好的引擎可以共用），
/// 改文档、重新打包（压缩包里的修改时间等元数据变了）都不会让服务器重传、重编。
pub fn tarball_content_id(path: &Path) -> Result<String> {
    let file =
        std::fs::File::open(path).with_context(|| format!("cannot read {}", path.display()))?;
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(file));
    let mut files = std::collections::BTreeMap::<String, Vec<u8>>::new();
    let mut links = std::collections::BTreeMap::<String, PathBuf>::new();
    let mut directories = std::collections::BTreeSet::from([String::new()]);
    for entry in archive
        .entries()
        .context("not a gzip-compressed tar archive")?
    {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        ensure!(
            path.components().all(|part| matches!(
                part,
                std::path::Component::Normal(_) | std::path::Component::CurDir
            )),
            "source archive path escapes root"
        );
        let name = logical_path(&path)?.trim_start_matches("./").to_owned();
        let kind = entry.header().entry_type();
        let mut parent = Path::new(&name).parent();
        while let Some(path) = parent {
            directories.insert(logical_path(path)?);
            parent = path.parent();
        }
        if kind.is_dir() {
            directories.insert(name);
            continue;
        }
        ensure!(
            !files.contains_key(&name) && !links.contains_key(&name),
            "duplicate source archive path"
        );
        if kind.is_symlink() {
            let target = entry
                .link_name()?
                .context("source archive link has no target")?
                .into_owned();
            ensure!(
                !target.is_absolute()
                    && !target.components().any(|part| matches!(
                        part,
                        std::path::Component::Prefix(_) | std::path::Component::RootDir
                    )),
                "source archive link must be relative"
            );
            links.insert(name, target);
        } else {
            ensure!(kind.is_file(), "unsupported source archive entry");
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes)?;
            files.insert(name, bytes);
        }
    }
    let mut names = files
        .keys()
        .chain(links.keys())
        .cloned()
        .collect::<Vec<_>>();
    ensure!(
        names.iter().any(|name| in_snapshot(name)),
        "{} has no engine sources",
        path.display()
    );
    names.sort();
    let mut hasher = Sha256::new();
    for name in names {
        let mut parent = Path::new(&name).parent();
        while let Some(path) = parent {
            let key = logical_path(path)?;
            ensure!(
                !links.contains_key(&key) && !files.contains_key(&key),
                "source archive path traverses a file or directory link"
            );
            parent = path.parent();
        }
        let target = links.get(&name);
        let mut selected = name.clone();
        let mut visited = std::collections::BTreeSet::new();
        while let Some(next) = links.get(&selected) {
            ensure!(
                visited.insert(selected.clone()),
                "source archive link cycle"
            );
            let parent = Path::new(&selected)
                .parent()
                .context("source archive link has no parent")?;
            let mut relative = PathBuf::new();
            let target_path = parent.join(next);
            let components = raw_relative_parts(&target_path)?;
            for (index, component) in components.iter().enumerate() {
                match *component {
                    "" | "." => {}
                    ".." => {
                        ensure!(relative.pop(), "source archive link escapes root")
                    }
                    part => relative.push(part),
                }
                if index + 1 < components.len() {
                    let prefix = logical_path(&relative)?;
                    ensure!(
                        directories.contains(&prefix)
                            && !links.contains_key(&prefix)
                            && !files.contains_key(&prefix),
                        "source archive link traverses a missing directory, file or directory link"
                    );
                }
            }
            selected = logical_path(&relative)?;
        }
        let bytes = files
            .get(&selected)
            .context("source archive link is broken or is a directory")?;
        if in_snapshot(&name) {
            hash_source_entry(&mut hasher, &name, bytes, target.map(PathBuf::as_path))?;
        }
    }

    Ok(format!("{:x}", hasher.finalize())[..16].to_owned())
}

pub fn snapshot(source: &Source) -> Result<Snapshot> {
    match source {
        Source::Checkout(repo) => {
            let files = git_files(repo, &SNAPSHOT_PATHS)?;
            if files.is_empty() {
                bail!("{} has no engine sources", repo.display());
            }
            validate_delivery_inventory(repo, &files)?;
            Ok(Snapshot {
                id: content_id(repo, &files)?,
                source: source.clone(),
                files,
            })
        }
        Source::Tarball(path) => Ok(Snapshot {
            id: tarball_content_id(path)?,
            source: source.clone(),
            files: Vec::new(),
        }),
    }
}

pub fn engine_dir(root: &str, id: &str) -> String {
    format!("{}/engine/{id}", root.trim_end_matches('/'))
}

/// 服务器上这份快照的源码在不在（在就不必再传）。
pub fn uploaded(ssh: &Ssh, root: &str, id: &str) -> Result<bool> {
    let dir = quote(&format!("{}/src/.upload-complete", engine_dir(root, id)));
    Ok(ssh
        .run_ok(&format!("test -f {dir} && echo yes || echo no"))?
        .trim()
        == "yes")
}

fn create_source_upload_directory(path: &Path) -> Result<()> {
    let builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    let builder = {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = builder;
        builder.mode(0o700);
        builder
    };
    // Atomic creation refuses preexisting directories and symlinks before any archive is written.
    builder.create(path)?;
    Ok(())
}

fn source_archive_directory(parent: &Path) -> Result<PathBuf> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let directory = parent.join(format!(
        ".colm-source-stage-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    create_source_upload_directory(&directory)?;
    Ok(directory)
}

fn verify_source_archive(snapshot: &Snapshot, archive: &Path) -> Result<()> {
    let actual = tarball_content_id(archive)?;
    ensure!(
        actual == snapshot.id,
        "source changed since snapshot {} (archive is {actual}); refresh the snapshot and retry",
        snapshot.id
    );
    Ok(())
}

/// Never use unverified SSH output as a cleanup path.
pub(crate) fn upload_stage(ssh: &Ssh, dest: &str) -> Result<String> {
    let (parent, _) = dest.rsplit_once('/').context("missing remote parent")?;
    let prefix = format!("{dest}.upload.");
    let stage = ssh.run_ok(&format!(
        "{}command -v flock >/dev/null 2>&1 || {{ echo 'flock is required to publish the remote engine' >&2; exit 1; }}\nmkdir -p -- {} && mktemp -d {}",
        crate::probe::BUILD_PATH_PRELUDE,
        quote(parent),
        quote(&format!("{prefix}XXXXXXXX")),
    ))?;
    let stage = stage.trim_end();
    ensure!(
        stage
            .strip_prefix(&prefix)
            .is_some_and(|s| s.len() == 8 && s.bytes().all(|b| b.is_ascii_alphanumeric())),
        "invalid remote staging directory"
    );
    Ok(stage.to_owned())
}

/// 把快照传上去（已经在就跳过）。
pub fn upload(ssh: &Ssh, root: &str, snapshot: &Snapshot) -> Result<bool> {
    if uploaded(ssh, root, &snapshot.id)? {
        return Ok(false);
    }
    let dest = format!("{}/src", engine_dir(root, &snapshot.id));
    let stage = upload_stage(ssh, &dest)?;
    let result: Result<()> = (|| {
        let directory = source_archive_directory(&std::env::temp_dir())?;
        let archive = directory.join("source.tar.gz");
        let result = (|| {
            match &snapshot.source {
                Source::Checkout(repo) => pack_source_files(repo, &snapshot.files, &archive)?,
                Source::Tarball(path) => {
                    // Verify and send the same private copy even if the installed package changes.
                    std::io::copy(
                        &mut std::fs::File::open(path)?,
                        &mut std::fs::File::create(&archive)?,
                    )?;
                }
            }
            verify_source_archive(snapshot, &archive)?;
            ssh.upload_tarball(&archive, &stage)
        })();
        let _ = std::fs::remove_dir_all(&directory);
        result?;
        ssh.run_ok(&publish_source_script(&stage, &dest))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = ssh.run_ok(&format!("rm -rf -- {}", quote(&stage)));
    }
    result?;
    Ok(true)
}

fn publish_source_script(stage: &str, dest: &str) -> String {
    format!(
        r#"set -e
{build_path}exec 9>{lock}
flock 9
if [ -f {dest}/.upload-complete ]; then
  rm -rf -- {stage}
else
  test -f {stage}/Cargo.lock
  touch {stage}/.upload-complete
  rm -rf -- {dest}
  mv -- {stage} {dest}
fi
"#,
        build_path = crate::probe::BUILD_PATH_PRELUDE,
        lock = quote(&format!("{dest}.upload.lock")),
        stage = quote(stage),
        dest = quote(dest)
    )
}

/// The snapshot's `Cargo.lock`, which decides the crates an offline server needs.
pub fn lock_text(snapshot: &Snapshot) -> Result<String> {
    match &snapshot.source {
        Source::Checkout(repo) => std::fs::read_to_string(repo.join("Cargo.lock"))
            .with_context(|| format!("cannot read {}", repo.join("Cargo.lock").display())),
        Source::Tarball(path) => {
            let file = std::fs::File::open(path)
                .with_context(|| format!("cannot read {}", path.display()))?;
            let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(file));
            for entry in archive.entries()? {
                let mut entry = entry?;
                if logical_path(&entry.path()?)?.trim_start_matches("./") == "Cargo.lock" {
                    let mut text = String::new();
                    entry.read_to_string(&mut text)?;
                    return Ok(text);
                }
            }
            bail!("{} has no Cargo.lock", path.display())
        }
    }
}

pub(crate) fn programs_ready(dir: &str) -> String {
    // Check the marker last. Older complete source snapshots have no marker.
    BINARIES
        .iter()
        .map(|(_, b)| format!("[ -f {dir}/bin/{b} ] && [ -x {dir}/bin/{b} ]"))
        .chain(std::iter::once(format!("[ ! -e {dir}/.publishing ]")))
        .collect::<Vec<_>>()
        .join(" && ")
}

/// 作业脚本里“确保引擎编好”的一段：没编过就加锁编译，编好把四个程序放进 `bin`。
pub fn ensure_script(root: &str, id: &str, jobs: u32) -> String {
    let engine = quote(&engine_dir(root, id));
    if id.starts_with("pre-") {
        return format!(
            "{} && test -f {engine}/.upload-complete || {{ echo 'incomplete prebuilt engine' >&2; exit 1; }}\n",
            programs_ready(&engine)
        );
    }
    let target = quote(&format!("{}/target", root.trim_end_matches('/')));
    let packages: Vec<String> = BINARIES
        .iter()
        .map(|(package, binary)| format!("-p {package} --bin {binary}"))
        .collect();
    let copies: Vec<String> = BINARIES.iter().map(|(_, b)| b.to_string()).collect();
    format!(
        r#"{build_path}E={engine}
if ! ( {ready} ); then
  exec 9>"$E/.build.lock"
  flock 9
  if ! ( {ready} ); then
    {toolchain}
    echo "building the Rust engine" >> phase
    echo "building the Rust engine"
    C=$(command -v cargo || echo "$HOME/.cargo/bin/cargo")
    # Cargo releases its lock before we copy. Keep the shared target stable through publication.
    mkdir -p {target}
    exec 7>{target}/.colm-build.lock
    flock 7
    colm_build() {{ (cd "$E/src" && CARGO_TERM_PROGRESS_WHEN=always CARGO_TERM_PROGRESS_WIDTH=100 CARGO_TARGET_DIR={target} "$C" build --release --locked -j {jobs} {packages} "$@") 2>"$E/build.log" || {{ tr '\r' '\n' < "$E/build.log" | grep -av '^ *Building \[' | tail -n 80 >&2; return 1; }}; }}
    K=$({{ sha256sum "$E/src/Cargo.lock" 2>/dev/null || shasum -a 256 "$E/src/Cargo.lock"; }} | cut -c1-16)
    if [ -n "$K" ] && [ -f {vendor_prefix}"$K/.complete" ]; then
      colm_build --offline --config 'source.crates-io.replace-with="colm-vendor"' --config {vendor_config}"$K"'"' || exit 1
    else
      colm_build || exit 1
    fi
    (
      set -e
      mkdir -p "$E/bin"
      stage=$(mktemp -d "$E/.bin.XXXXXXXX")
      trap 'rm -rf -- "$stage"' EXIT
      for b in {copies}; do cp {target}/release/"$b" "$stage/$b"; test -x "$stage/$b"; done
      touch "$E/.publishing"
      for b in {copies}; do test ! -d "$E/bin/$b"; mv -f -- "$stage/$b" "$E/bin/$b"; done
      rm -- "$E/.publishing"
    )
    colm_publish_status=$?
    [ "$colm_publish_status" -eq 0 ] || exit "$colm_publish_status"
    exec 7>&-
  fi
  exec 9>&-
fi
"#,
        build_path = crate::probe::BUILD_PATH_PRELUDE,
        ready = programs_ready("\"$E\""),
        toolchain = crate::toolchain::install_script(),
        vendor_prefix = quote(&crate::offline::vendor_dir(root, "")),
        // `quote` protects the path from the shell; the escapes keep it a valid TOML string for cargo.
        vendor_config = quote(&format!(
            "source.colm-vendor.directory=\"{}",
            crate::offline::vendor_dir(root, "")
                .replace('\\', "\\\\")
                .replace('"', "\\\"")
        )),
        packages = packages.join(" "),
        copies = copies.join(" "),
    )
}

/// 服务器上正在编的引擎编到哪一步了，给界面画进度条。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct BuildProgress {
    /// 正在准备的引擎；空表示没有在编的（都编好了，或还没开始上传）。
    pub engine: Option<String>,
    /// `ensure_script` 写的最近一个阶段：installing Rust/Cargo、installing CMake、building the Rust engine。
    pub stage: Option<String>,
    /// cargo 自己的进度：已编完几个编译单元、一共几个，正在编哪些。
    pub done: Option<u32>,
    pub total: Option<u32>,
    pub current: Option<String>,
}

/// 编译时 cargo 的进度写在 `engine/<编号>/build.log`（`ensure_script` 里 `CARGO_TERM_PROGRESS_WHEN=always`，
/// 不是终端也照样输出 `Building [==>  ] 312/664: 名字`）。取最新的、还没有 `bin/colm-rs` 的引擎目录。
pub fn progress_script(root: &str) -> String {
    format!(
        r#"{build_path}cd {engines} 2>/dev/null || exit 0
E=
for d in $(ls -t 2>/dev/null); do
  [ -d "$d" ] && [ ! -x "$d/bin/colm-rs" ] && [ -d "$d/src" ] || continue
  # 只认编译锁正被占着的：编到一半失败的旧目录（天河上计算节点编失败留下的）不算在编。
  if command -v flock >/dev/null 2>&1 && [ -e "$d/.build.lock" ] && flock -n "$d/.build.lock" true 2>/dev/null; then continue; fi
  E=$d; break
done
[ -n "$E" ] || exit 0
echo "engine=$E"
echo "stage=$(tail -n 1 {phase} 2>/dev/null)"
if [ -f "$E/build.log" ]; then
  L=$(tr '\r' '\n' < "$E/build.log" | grep -a 'Building \[' | tail -n 1)
  echo "progress=$(printf '%s' "$L" | sed -n 's/.*\] *\([0-9]*\/[0-9]*\).*/\1/p')"
  echo "current=$(printf '%s' "$L" | sed -n 's/.*\] *[0-9]*\/[0-9]*: *//p' | sed 's/ *$//')"
fi
"#,
        build_path = crate::probe::BUILD_PATH_PRELUDE,
        engines = quote(&format!("{}/engine", root.trim_end_matches('/'))),
        phase = quote(&format!("{}/phase", root.trim_end_matches('/'))),
    )
}

pub fn parse_progress(text: &str) -> BuildProgress {
    let value = |key: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(&format!("{key}=")))
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
    };
    let counts = value("progress").and_then(|p| {
        let (done, total) = p.split_once('/')?;
        Some((done.parse().ok()?, total.parse().ok()?))
    });
    BuildProgress {
        engine: value("engine"),
        stage: value("stage"),
        done: counts.map(|(done, _)| done),
        total: counts.map(|(_, total)| total),
        current: value("current"),
    }
}

// ---- 预编的引擎（R3）：没有 cargo 或不能联网的服务器直接用，不必在那里编译 ---------------------------------------

/// 预编包的文件名：`colm-engine-linux-<arch>.tar.gz`（`arch` 是 `uname -m`：x86_64 或 aarch64）。
pub fn prebuilt_name(arch: &str) -> String {
    format!("colm-engine-linux-{arch}.tar.gz")
}

/// 本机放预编包的缓存目录（`remote-dist` 把服务器上编好的取回到这里）。
pub fn cache_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("COLM_ENGINE_CACHE") {
        return PathBuf::from(dir);
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_default();
    let base = if cfg!(target_os = "macos") {
        home.join("Library/Caches")
    } else if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData/Local"))
    } else {
        std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".cache"))
    };
    base.join("edu.sysu.colm.desktop").join("engines")
}

/// 缓存里与某份源码快照对应的预编包文件名。带快照标识，免得源码改了还在用旧程序。
pub fn cached_name(arch: &str, snapshot_id: &str) -> String {
    format!("colm-engine-linux-{arch}-{snapshot_id}.tar.gz")
}

/// 一个预编包：标识按包内容算，与源码无关。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prebuilt {
    pub id: String,
    pub tarball: PathBuf,
}

impl Prebuilt {
    pub fn open(tarball: &Path) -> Result<Self> {
        let bytes =
            std::fs::read(tarball).with_context(|| format!("cannot read {}", tarball.display()))?;
        Ok(Self {
            id: format!("pre-{}", &format!("{:x}", Sha256::digest(&bytes))[..16]),
            tarball: tarball.to_path_buf(),
        })
    }

    /// Read package provenance without extracting or executing any archive content.
    pub fn matches_source(&self, arch: &str, snapshot_id: &str) -> Result<bool> {
        let file = std::fs::File::open(&self.tarball)?;
        let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(file));
        let mut metadata = None;
        for entry in archive.entries()? {
            let mut entry = entry?;
            let path = entry.path()?;
            if path != Path::new("ENGINE") && path != Path::new("./ENGINE") {
                continue;
            }
            ensure!(metadata.is_none(), "duplicate ENGINE metadata");
            ensure!(
                entry.header().entry_type().is_file() && entry.size() <= 4096,
                "ENGINE metadata must be a small regular file"
            );
            let mut text = String::new();
            entry.read_to_string(&mut text)?;
            metadata = Some(text);
        }
        let Some(metadata) = metadata else {
            return Ok(false);
        };
        let mut source = None;
        let mut target = None;
        for line in metadata.lines() {
            if let Some(value) = line.strip_prefix("source=") {
                ensure!(source.replace(value).is_none(), "duplicate ENGINE source");
            } else if let Some(value) = line.strip_prefix("arch=") {
                ensure!(target.replace(value).is_none(), "duplicate ENGINE arch");
            }
        }
        Ok(!snapshot_id.is_empty() && source == Some(snapshot_id) && target == Some(arch))
    }
}

/// 安装包里放引擎材料（源码包、预编包）的目录，按优先级：GUI 告诉的资源目录（环境变量
/// `COLM_RESOURCE_DIR`）、`colm-cli` 旁边、macOS 的 `../Resources`；每处都找 `engine/` 子目录与目录本身。
pub fn resource_dirs(exe_dir: &Path) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(dir) = std::env::var_os("COLM_RESOURCE_DIR") {
        roots.push(PathBuf::from(dir));
    }
    roots.push(exe_dir.to_path_buf());
    roots.push(exe_dir.join("../Resources"));
    roots
        .into_iter()
        .flat_map(|root| [root.join("engine"), root])
        .collect()
}

/// 安装包随附的源码包 `colm-src.tar.gz`（`engine-pack` 在打包时生成）。
pub fn bundled_source(dirs: &[PathBuf]) -> Option<PathBuf> {
    dirs.iter()
        .map(|d| d.join("colm-src.tar.gz"))
        .find(|p| p.is_file())
}

/// 找一个适合 `arch` 的预编包。顺序：
/// 1. 应用安装包里随附的；
/// 2. 缓存里与当前源码快照一致的那份（开发时：源码一改，旧包就不再匹配）。
///
/// 指定快照时，两种候选都必须包含匹配源码及架构的 ENGINE 元数据。
pub fn find_prebuilt(arch: &str, snapshot_id: Option<&str>, dirs: &[PathBuf]) -> Option<Prebuilt> {
    let mut candidates: Vec<PathBuf> = dirs.iter().map(|d| d.join(prebuilt_name(arch))).collect();
    if let Some(id) = snapshot_id {
        candidates.push(cache_dir().join(cached_name(arch, id)));
    }
    candidates
        .into_iter()
        .filter(|p| p.is_file())
        .filter_map(|p| match Prebuilt::open(&p) {
            Ok(prebuilt) => Some(prebuilt),
            Err(error) => {
                eprintln!("cannot read prebuilt engine {}: {error:#}", p.display());
                None
            }
        })
        .find(|prebuilt| {
            snapshot_id.is_none_or(|id| match prebuilt.matches_source(arch, id) {
                Ok(matches) => matches,
                Err(error) => {
                    eprintln!(
                        "cannot verify prebuilt engine {}: {error:#}",
                        prebuilt.tarball.display()
                    );
                    false
                }
            })
        })
}

/// 把源码快照打成 `colm-src.tar.gz`（根目录就是仓库根），随安装包附带：没有仓库的机器也能把源码传到服务器上编。
pub fn pack_source(snapshot: &Snapshot, out: &Path) -> Result<()> {
    let Source::Checkout(repo) = &snapshot.source else {
        bail!("only a checkout can be packed");
    };
    // 编译用的文件之外再带上文档（见 `PACK_EXTRA_PATHS`）。
    let mut files = snapshot.files.clone();
    files.extend(git_files(repo, &PACK_EXTRA_PATHS)?);
    files.sort();
    files.dedup();
    let parent = out.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent)?;
    let directory = source_archive_directory(parent)?;
    let archive = directory.join("source.tar.gz");
    let result = (|| {
        pack_source_files(repo, &files, &archive)?;
        verify_source_archive(snapshot, &archive)?;
        std::fs::rename(&archive, out)?;
        Ok(())
    })();
    let _ = std::fs::remove_dir_all(&directory);
    result
}

fn pack_source_files(repo: &Path, files: &[String], out: &Path) -> Result<()> {
    validate_delivery_inventory(repo, files)?;
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // 直接处理 UTF-8 路径，避免 Windows tar 的文件列表按系统代码页解释中文文件名。
    let file = std::fs::File::create(out)?;
    let encoder = flate2::write::GzEncoder::new(file, flate2::Compression::default());
    let mut archive = tar::Builder::new(encoder);
    archive.follow_symlinks(false);
    // 源码读取器接受普通文件和符号链接，稀疏输入也必须写成普通文件条目。
    archive.sparse(false);
    let links = source_links(repo)?;
    let mut directories = std::collections::BTreeSet::new();
    for path in files {
        if links.contains_key(Path::new(&path))
            || std::fs::symlink_metadata(repo.join(path))?
                .file_type()
                .is_symlink()
        {
            let link = source_file_link(repo, Path::new(&path))?;
            let mut traversed = Path::new(&path)
                .parent()
                .unwrap_or(Path::new(""))
                .to_path_buf();
            for part in link.target.components() {
                match part {
                    std::path::Component::ParentDir => {
                        // Git omits empty directories, but the OS must traverse them before `..`.
                        if !traversed.as_os_str().is_empty()
                            && directories.insert(traversed.clone())
                        {
                            archive.append_dir(&traversed, repo.join(&traversed))?;
                        }
                        traversed.pop();
                    }
                    std::path::Component::CurDir => {}
                    part => traversed.push(part.as_os_str()),
                }
            }
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Symlink);
            header.set_mode(0o777);
            header.set_size(0);
            archive.append_link(&mut header, path, &link.target)?;
            continue;
        }
        archive
            .append_path_with_name(repo.join(path), path)
            .with_context(|| format!("cannot pack source file {path}"))?;
    }
    archive.into_inner()?.finish()?;
    Ok(())
}

/// Extract validated sources using Rust I/O, without requiring Windows symlink privileges.
pub fn unpack_source(source: &Path, destination: &Path) -> Result<()> {
    unpack_source_with_links(source, destination, cfg!(windows))
}

fn unpack_source_with_links(source: &Path, destination: &Path, materialize: bool) -> Result<()> {
    // Validate all paths and link chains before writing any archive entries.
    tarball_content_id(source)?;
    std::fs::create_dir_all(destination)?;
    let file = std::fs::File::open(source)?;
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(file));
    let mut links = std::collections::BTreeMap::new();
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path: PathBuf = entry
            .path()?
            .components()
            .filter(|part| !matches!(part, std::path::Component::CurDir))
            .collect();
        ensure!(
            path != Path::new(SOURCE_LINKS_FILE),
            "reserved source link metadata path"
        );
        if entry.header().entry_type().is_symlink() {
            links.insert(
                path,
                entry
                    .link_name()?
                    .context("missing source link target")?
                    .into_owned(),
            );
        } else {
            ensure!(
                entry.unpack_in(destination)?,
                "source archive escaped destination"
            );
        }
    }
    for path in links.keys() {
        let output = destination.join(path);
        std::fs::create_dir_all(output.parent().context("source link has no parent")?)?;
    }
    let resolved = links
        .keys()
        .map(|path| resolve_source_file_link(destination, path, &links))
        .collect::<Result<Vec<_>>>()?;
    for ((path, target), link) in links.iter().zip(resolved) {
        let output = destination.join(path);
        if materialize {
            std::fs::copy(link.resolved_file, output)?;
        } else {
            #[cfg(unix)]
            std::os::unix::fs::symlink(target, output)?;
            #[cfg(not(unix))]
            bail!(
                "native source links are unavailable on this platform: {}",
                target.display()
            );
        }
    }
    if materialize && !links.is_empty() {
        let portable = links
            .iter()
            .map(|(path, target)| Ok((logical_path(path)?, logical_path(target)?)))
            .collect::<Result<std::collections::BTreeMap<_, _>>>()?;
        std::fs::write(
            destination.join(SOURCE_LINKS_FILE),
            serde_json::to_vec(&portable)?,
        )?;
    }
    Ok(())
}

/// Extract regular documentation files without interpreting archive links or platform command output.
pub fn unpack_docs(source: &Path, destination: &Path) -> Result<()> {
    let file = std::fs::File::open(source)?;
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(file));
    for entry in archive.entries()? {
        let mut entry = entry?;
        let name = std::str::from_utf8(&entry.path_bytes())?.to_owned();
        if !name.starts_with("docs/") || name.ends_with('/') {
            continue;
        }
        ensure!(
            !name.contains('\\')
                && Path::new(&name)
                    .components()
                    .all(|part| matches!(part, std::path::Component::Normal(_))),
            "invalid snapshot document path: {name}"
        );
        ensure!(
            entry.header().entry_type().is_file(),
            "snapshot document must be a regular file: {name}"
        );
        let path = destination.join(&name);
        std::fs::create_dir_all(path.parent().context("document has no parent")?)?;
        std::io::copy(&mut entry, &mut std::fs::File::create(path)?)?;
    }
    Ok(())
}

/// 服务器上这个预编包已经在不在。
pub fn prebuilt_present(ssh: &Ssh, root: &str, id: &str) -> Result<bool> {
    let dir = quote(&engine_dir(root, id));
    let ready = programs_ready(&dir);
    Ok(ssh
        .run_ok(&format!(
            "{ready} && test -f {dir}/.upload-complete && echo yes || echo no"
        ))?
        .trim()
        == "yes")
}

/// 把预编包传上去解开（已经在就跳过）。
pub fn upload_prebuilt(ssh: &Ssh, root: &str, prebuilt: &Prebuilt) -> Result<bool> {
    if prebuilt_present(ssh, root, &prebuilt.id)? {
        return Ok(false);
    }
    let dest = engine_dir(root, &prebuilt.id);
    let stage = upload_stage(ssh, &dest)?;
    let result = ssh
        .upload_tarball(&prebuilt.tarball, &stage)
        .and_then(|()| {
            ssh.run_ok(&format!(
                r#"set -e
{build_path}E={dest}
stage={stage}
exec 9>"$E.upload.lock"
flock 9
if [ ! -f "$E/.upload-complete" ] || ! ( {ready} ); then
  ( {staged} ) || {{ echo "incomplete prebuilt engine" >&2; exit 1; }}
  mkdir -p "$E/bin"
  rm -f -- "$E/.upload-complete"
  for b in {copies}; do mv -f -- "$stage/bin/$b" "$E/bin/$b"; done
  if [ -f "$stage/ENGINE" ]; then mv -f -- "$stage/ENGINE" "$E/ENGINE"; fi
  touch "$E/.upload-complete"
fi
rm -rf -- "$stage"
"#,
                build_path = crate::probe::BUILD_PATH_PRELUDE,
                dest = quote(&dest),
                stage = quote(&stage),
                ready = programs_ready("\"$E\""),
                staged = programs_ready("\"$stage\""),
                copies = BINARIES.map(|(_, b)| b).join(" "),
            ))
        });
    if result.is_err() {
        let _ = ssh.run_ok(&format!("rm -rf -- {}", quote(&stage)));
    }
    result?;
    Ok(true)
}

#[cfg(test)]
#[path = "engine_tests.rs"]
mod engine_tests;

#[cfg(test)]
mod git_path_tests {
    use super::git_path_spelling;

    #[test]
    fn windows_paths_reach_git_without_verbatim_prefixes_or_backslashes() {
        assert_eq!(
            git_path_spelling(r"\\?\D:\a\CoLM-Desktop\CoLM-Desktop", true),
            "D:/a/CoLM-Desktop/CoLM-Desktop"
        );
        assert_eq!(
            git_path_spelling(r"\\?\UNC\server\share\repo", true),
            "//server/share/repo"
        );
        assert_eq!(git_path_spelling(r"C:\work\repo", true), "C:/work/repo");
        assert_eq!(git_path_spelling("/Users/me/repo", false), "/Users/me/repo");
    }
}
