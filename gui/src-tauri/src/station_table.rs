//! Normalize a station workbook or non-standard text file before the existing CLI probe.
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

#[derive(Deserialize, Serialize)]
pub struct PreparedTable {
    pub path: String,
    pub sheets: Vec<String>,
    pub sheet: String,
    pub header_row: usize,
    pub delimiter: String,
    pub encoding: String,
    pub preview: Vec<Vec<String>>,
}

static TABLE_DIRS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

pub fn cleanup_station_tables() {
    if let Ok(mut dirs) = TABLE_DIRS.lock() {
        for dir in dirs.drain(..) {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

pub(crate) fn staging_nonce() -> String {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!(
        "{}-{nanos}-{}",
        std::process::id(),
        SEQUENCE.fetch_add(1, Ordering::Relaxed)
    )
}

/// Failed operations and sheet enumeration drop their scratch space immediately.
/// Only successful outputs needed by another command live until application exit.
pub(crate) struct StationStage(pub PathBuf);

impl StationStage {
    pub(crate) fn new() -> Result<Self, String> {
        let dir = std::env::temp_dir().join(format!("colm-table-{}", staging_nonce()));
        let builder = {
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                let mut builder = std::fs::DirBuilder::new();
                builder.mode(0o700);
                builder
            }
            #[cfg(not(unix))]
            {
                std::fs::DirBuilder::new()
            }
        };
        builder
            .create(&dir)
            .map_err(|e| format!("无法建立站点数据暂存目录：{e}"))?;
        Ok(Self(dir))
    }

    pub(crate) fn keep(mut self) -> Result<(), String> {
        TABLE_DIRS
            .lock()
            .map_err(|e| e.to_string())?
            .push(std::mem::take(&mut self.0));
        Ok(())
    }
}

impl Drop for StationStage {
    fn drop(&mut self) {
        if !self.0.as_os_str().is_empty() {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

#[tauri::command]
pub async fn snapshot_station_source(path: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let source = std::path::Path::new(&path);
        if !source.is_file() {
            return Err(format!("站点数据文件不存在或无法读取：{path}"));
        }
        let stage = StationStage::new()?;
        let output = stage.0.join(source.file_name().ok_or("无法获取文件名")?);
        std::fs::copy(source, &output).map_err(|e| format!("无法暂存站点数据：{e}"))?;
        stage.keep()?;
        Ok(output.display().to_string())
    })
    .await
    .map_err(|e| format!("站点数据暂存异常：{e}"))?
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn prepare_station_table(
    path: String,
    sheet: Option<String>,
    header_row: Option<usize>,
    delimiter: Option<String>,
    encoding: Option<String>,
    units_row: Option<usize>,
    site_path: Option<String>,
    append_paths: Option<Vec<String>>,
) -> Result<PreparedTable, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let source = std::path::Path::new(&path);
        if !source.is_file() {
            return Err(format!("站点数据文件不存在或无法读取：{path}"));
        }
        let stage = StationStage::new()?;
        let output = stage
            .0
            .join(source.file_name().ok_or("无法获取文件名")?)
            .with_extension("csv");
        let options = serde_json::json!({ "sheet":sheet, "header_row":header_row,
            "delimiter":delimiter, "encoding":encoding, "units_row":units_row,
            "site_path":site_path, "append_paths":append_paths });
        let prepared = normalize(source, &output, &options.to_string())?;
        if !prepared.path.is_empty() {
            stage.keep()?;
        }
        Ok(prepared)
    })
    .await
    .map_err(|e| format!("站点表格读取异常：{e}"))?
}

fn normalize(
    source: &std::path::Path,
    output: &std::path::Path,
    options: &str,
) -> Result<PreparedTable, String> {
    let candidates: &[&str] = if cfg!(windows) {
        &["py", "python", "python3"]
    } else if cfg!(target_os = "macos") {
        &[
            "/opt/homebrew/bin/python3",
            "/usr/local/bin/python3",
            "python3",
            "python",
        ]
    } else {
        &["python3", "python"]
    };
    normalize_with(source, output, options, candidates)
}

fn normalize_with(
    source: &std::path::Path,
    output: &std::path::Path,
    options: &str,
    candidates: &[&str],
) -> Result<PreparedTable, String> {
    // Keep the command line short even for a large list of files on Windows.
    // Only the bundled program is compiled. The first line is a JSON data frame.
    const LOADER: &str = r#"import sys,json
if sys.version_info < (3,8): sys.exit(3)
sys.argv = ["station_table.py", *json.loads(sys.stdin.buffer.readline())]
exec(compile(sys.stdin.buffer.read(), "station_table.py", "exec"))"#;
    let mut request = serde_json::to_vec(&(source, output, options)).map_err(|e| e.to_string())?;
    request.push(b'\n');
    request.extend_from_slice(include_bytes!("station_table.py"));
    for &program in candidates {
        let mut cmd = std::process::Command::new(program);
        if program == "py" {
            cmd.arg("-3");
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        let Ok(mut child) = cmd
            .args(["-I", "-S", "-X", "utf8", "-c", LOADER])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        else {
            continue;
        };
        let sent = child.stdin.take().expect("piped stdin").write_all(&request);
        let result = child
            .wait_with_output()
            .map_err(|e| format!("读取站点表格失败：{e}"))?;
        if sent.is_err() {
            continue;
        }
        if result.status.success() {
            return serde_json::from_slice(&result.stdout)
                .map_err(|e| format!("表格预览结果无法解析：{e}"));
        }
        let error = String::from_utf8_lossy(&result.stderr);
        if result.status.code() == Some(2) && error.starts_with("读取站点表格失败：") {
            return Err(error.trim().to_owned());
        }
    }
    Err("读取 Excel 或自定义文本需要 Python 3.8+。请安装 Python 3，或另存为 UTF-8 CSV 并使用自动格式。".into())
}

#[test]
fn station_staging_is_isolated_and_removed_on_exit() {
    let scratch = StationStage::new().unwrap();
    let unused = scratch.0.clone();
    drop(scratch);
    assert!(!unused.exists());
    let kept = StationStage::new().unwrap();
    let a = kept.0.clone();
    kept.keep().unwrap();
    let kept = StationStage::new().unwrap();
    let b = kept.0.clone();
    kept.keep().unwrap();
    assert_ne!(a, b);
    let source = a.join("station.nc");
    std::fs::write(&source, b"observed").unwrap();
    let frozen =
        tauri::async_runtime::block_on(snapshot_station_source(source.display().to_string()))
            .unwrap();
    std::fs::write(source, b"changed").unwrap();
    assert_eq!(std::fs::read(&frozen).unwrap(), b"observed");
    cleanup_station_tables();
    assert!(!a.exists() && !b.exists() && !std::path::Path::new(&frozen).exists());
}

#[cfg(all(test, unix))]
#[test]
fn station_adapter_skips_incompatible_python_and_streams_large_requests() {
    use std::os::unix::fs::PermissionsExt;
    let stage = StationStage::new().unwrap();
    let old = stage.0.join("old-python");
    std::fs::write(&old, "#!/bin/sh\ncat >/dev/null\nexit 2\n").unwrap();
    std::fs::set_permissions(&old, std::fs::Permissions::from_mode(0o700)).unwrap();
    let source = stage.0.join("data.csv");
    let output = stage.0.join("result.csv");
    std::fs::write(&source, "site_id,lat\nA,35\n").unwrap();
    let options = serde_json::json!({"append_paths":vec![&source; 1200]}).to_string();
    assert!(options.len() > 32768);
    let table = normalize_with(
        &source,
        &output,
        &options,
        &[old.to_str().unwrap(), "python3"],
    )
    .unwrap();
    assert_eq!(table.preview[1], ["A", "35"]);
    assert_eq!(
        std::fs::read_to_string(&output).unwrap().lines().count(),
        1202
    );
    let error = normalize_with(&source, &output, "{}", &["python3"])
        .err()
        .unwrap();
    assert!(error.starts_with("读取站点表格失败："));
}
