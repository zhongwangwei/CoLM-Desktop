//! 把一个 PLUMBER2 强迫场文件翻译成 CoLM 的 `nl_colm_forcing`，并在开跑前校验。
//!
//! **PLUMBER2 与 Urban-PLUMBER 直读，不转换。** CoLM 直接读它们的 Met 文件
//! （`MOD_UserSpecifiedForcing.F90:683`，POINT 下 `metfilename = fprefix(1)`），
//! 所以对这两套数据，这一层产出的是那份 namelist 加一组校验，不是新文件。
//!
//! **认不出来的才转**（`convert` 模块）：用户自己的数据可能变量名不同、
//! 单位不同、降水分了相态 —— 那些是真改数值的操作，描述解决不了。
//! 一旦要改数值就必须写出新文件，原始数据永不改动。
//!
//! 校验的重点不在「文件坏了」——90 个真实文件零 NaN、零填充值、步长均匀——
//! 而在几种**能跑完却给出错误结果**的配置。其中最要紧的一种 CoLM 自己写在
//! 注释里：`MOD_Forcing.F90:1107` 说跑过强迫场末端时「show a Warning but still
//! try to run」，而 `colm-kernel` 的失败标记里没有 `Warning:`。
//!
//! 各模块的重导出在后续 Task 里加上，那时它们指向的东西才存在。

pub mod check;
pub mod civil;
pub mod convert;
pub mod gapfill;
pub mod high_res;
pub mod met;
pub mod point;
pub mod render;
pub mod slots;
pub mod snicar;
pub mod tabular;
pub mod time_coverage;
pub mod units;

pub use check::{check, check_series, MetSummary, REQUIRED_VARS};
pub use civil::{civil_from_days, days_from_civil, Stamp};
pub use convert::{canonical_units, parse_heights, parse_slot_spec};
pub use gapfill::{
    analyze_gaps, correction, decide_timezone, diagnose_file, era5_point_cache_name,
    fill_short_gaps, nearest_grid_point, repair_file, CorrectionKind, RepairPlan, RepairSlot,
    RepairSummary, TimezoneConfidence, TimezoneSource, VariableKind, VariableRepairSummary,
    QC_ERA5_CORRECTED, QC_INTERPOLATED, QC_OBSERVED, QC_UNRESOLVED,
};
pub use high_res::{
    read_high_resolution_leaf_optics, read_high_resolution_radiation_table,
    read_high_resolution_urban_albedo, read_high_resolution_water_optics,
    HighResolutionLeafOpticsTable, HighResolutionRadiationTable, HighResolutionUrbanAlbedo,
    HighResolutionWaterOptics,
};
pub use met::summarize;
pub use point::{
    load_point_forcing, load_point_forcing_with_boundary_layer, load_point_forcing_with_options,
    observation_heights, BoundaryLayerSource, ObservationHeights, PointForcingFrame,
    PointForcingSeries,
};
pub use render::{render, ForcingSpec};
pub use slots::{resolve, resolve_with, Resolved, SLOTS};
pub use snicar::{read_snicar_aging, read_snicar_optics};
pub use tabular::{
    import_table, probe_table, ImportedTableSite, LandCoverScheme, TabularPlan, TabularProbe,
    TabularSlot,
};

#[cfg(windows)]
fn same_windows_file(left: &std::path::Path, right: &std::path::Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;

    #[allow(dead_code)]
    #[repr(C)]
    struct FileTime {
        low: u32,
        high: u32,
    }

    #[allow(dead_code)]
    #[repr(C)]
    struct ByHandleFileInformation {
        file_attributes: u32,
        creation_time: FileTime,
        last_access_time: FileTime,
        last_write_time: FileTime,
        volume_serial_number: u32,
        file_size_high: u32,
        file_size_low: u32,
        number_of_links: u32,
        file_index_high: u32,
        file_index_low: u32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetFileInformationByHandle(
            file: std::os::windows::io::RawHandle,
            info: *mut ByHandleFileInformation,
        ) -> i32;
    }

    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    let open = |path: &std::path::Path| {
        std::fs::OpenOptions::new()
            .access_mode(0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
    };
    let info = |file: &std::fs::File| {
        let mut out = std::mem::MaybeUninit::<ByHandleFileInformation>::zeroed();
        // SAFETY: `file` is a valid open handle and `out` is properly aligned and writable.
        let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), out.as_mut_ptr()) };
        if ok != 0 {
            // SAFETY: Win32 filled the struct on non-zero return.
            let out = unsafe { out.assume_init() };
            Some((
                out.volume_serial_number,
                out.file_index_high,
                out.file_index_low,
            ))
        } else {
            None
        }
    };

    // Keep both handles open simultaneously so Windows cannot reuse a file index.
    let (Ok(left), Ok(right)) = (open(left), open(right)) else {
        return false;
    };
    matches!((info(&left), info(&right)), (Some(a), Some(b)) if a == b)
}

fn same_existing_file(left: &std::path::Path, right: &std::path::Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let (Ok(a), Ok(b)) = (std::fs::metadata(left), std::fs::metadata(right)) {
            if (a.dev(), a.ino()) == (b.dev(), b.ino()) {
                return true;
            }
        }
    }
    #[cfg(windows)]
    if same_windows_file(left, right) {
        return true;
    }
    left == right
        || std::fs::canonicalize(left)
            .ok()
            .zip(std::fs::canonicalize(right).ok())
            .is_some_and(|(left, right)| left == right)
}

#[cfg(test)]
mod path_tests {
    #[test]
    fn path_aliases_cannot_overwrite_the_source() {
        let dir = std::env::temp_dir().join(format!("colm-forcing-path-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("forcing.nc");
        let alias = dir.join("alias.nc");
        std::fs::write(&file, b"test").unwrap();
        std::fs::hard_link(&file, &alias).unwrap();
        assert!(super::same_existing_file(
            &file,
            &dir.join(".").join("forcing.nc")
        ));
        assert!(super::same_existing_file(&file, &alias));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
