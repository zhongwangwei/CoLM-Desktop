//! Normalize a station workbook or non-standard text file before the existing CLI probe.
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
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

#[tauri::command]
pub fn station_staging_dir() -> Result<PathBuf, String> {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("colm-table-{}-{nonce}", std::process::id()));
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .create(&dir)
        .map_err(|e| format!("无法建立站点数据暂存目录：{e}"))?;
    TABLE_DIRS
        .lock()
        .map_err(|e| e.to_string())?
        .push(dir.clone());
    Ok(dir)
}

#[tauri::command]
pub async fn snapshot_station_source(path: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let source = std::path::Path::new(&path);
        if !source.is_file() {
            return Err(format!("站点数据文件不存在或无法读取：{path}"));
        }
        let output = station_staging_dir()?.join(source.file_name().ok_or("无法获取文件名")?);
        std::fs::copy(source, &output).map_err(|e| format!("无法暂存站点数据：{e}"))?;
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
        let dir = station_staging_dir()?;
        let output = dir
            .join(source.file_name().ok_or("无法获取文件名")?)
            .with_extension("csv");
        let options = serde_json::json!({ "sheet":sheet, "header_row":header_row,
            "delimiter":delimiter, "encoding":encoding, "units_row":units_row,
            "site_path":site_path, "append_paths":append_paths });
        normalize(source, &output, &options.to_string())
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
        let Ok(result) = cmd
            .args([
                "-I",
                "-S",
                "-X",
                "utf8",
                "-c",
                include_str!("station_table.py"),
            ])
            .arg(source)
            .arg(output)
            .arg(options)
            .output()
        else {
            continue;
        };
        if result.status.success() {
            return serde_json::from_slice(&result.stdout)
                .map_err(|e| format!("表格预览结果无法解析：{e}"));
        }
        if result.status.code() == Some(2) {
            return Err(String::from_utf8_lossy(&result.stderr).trim().to_owned());
        }
    }
    Err("读取 Excel 或自定义文本需要 Python 3.8+。请安装 Python 3，或另存为 UTF-8 CSV 并使用自动格式。".into())
}

#[test]
fn station_staging_is_isolated_and_removed_on_exit() {
    let a = station_staging_dir().unwrap();
    let b = station_staging_dir().unwrap();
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
