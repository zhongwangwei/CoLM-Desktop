//! `MOD_Aerosol`：`DEF_Aerosol_Readin` 的月度气溶胶沉降（SNICAR 雪中气溶胶的来源）。
//!
//! 上游 `AerosolDepInit` 按文件自带的 `lat`/`lon` 定义网格，`AerosolDepReadin(jdate)` 在每步开始
//! （`TICKTIME` 之前）用步首日期读，只在换月时重读（`month_p` 缓存），面积加权映射到 patch。
//! 单点的像元落在一个网格里，映射就是取那一格。这里按 `(年, 月)` 缓存，与换月才读等价。

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{ensure, Result};

/// `forc_aerdep(1:14)` 的读入顺序（`MOD_Aerosol.F90:369-411`）。
pub const AEROSOL_VARIABLES: [&str; colm_core::AEROSOL_DEPOSITION_FIELDS] = [
    "BCPHIDRY", "BCPHODRY", "BCDEPWET", "OCPHIDRY", "OCPHODRY", "OCDEPWET", "DSTX01WD", "DSTX01DD",
    "DSTX02WD", "DSTX02DD", "DSTX03WD", "DSTX03DD", "DSTX04WD", "DSTX04DD",
];

/// 逐年文件覆盖的年份（`start_year`/`end_year`，`MOD_Aerosol.F90:34-35`）。
const START_YEAR: i32 = 1849;
const END_YEAR: i32 = 2001;

type MonthCache = Option<((i32, u8), [f64; colm_core::AEROSOL_DEPOSITION_FIELDS])>;

#[derive(Debug)]
pub struct AerosolSource {
    path: PathBuf,
    footprint: crate::bgc_step::Footprint,
    /// `DEF_Aerosol_Clim`：2000 年均气候态（12 个月）。
    climatology: bool,
    cache: Mutex<MonthCache>,
}

impl AerosolSource {
    /// `AerosolDepInit`：气候态 `aerosol/aerosoldep_monthly_2000_mean_0.9x1.25_c090529.nc`，
    /// 否则 `aerosol/aerosoldep_monthly_1849-2001_0.9x1.25_c090529.nc`。
    /// 单点按站点所在格取值，空间按斑块与气溶胶源格的重叠面积加权（与 `MOD_Aerosol` 一致），
    /// 并共享全局缓存的坐标轴与按月 2D 场切片，避免多 patch 重复打开 NetCDF。
    pub fn open(
        runtime_dir: &Path,
        locator: crate::bgc_step::Locator<'_>,
        climatology: bool,
    ) -> Result<Self> {
        let path = runtime_dir.join(if climatology {
            "aerosol/aerosoldep_monthly_2000_mean_0.9x1.25_c090529.nc"
        } else {
            "aerosol/aerosoldep_monthly_1849-2001_0.9x1.25_c090529.nc"
        });
        let axes = crate::bgc_step::cached_lat_lon(&path, false, "the aerosol deposition file")?;
        let footprint = locator.footprint_from_axes(&axes)?;
        Ok(Self {
            path,
            footprint,
            climatology,
            cache: Mutex::new(None),
        })
    }

    /// 本步（步首 `jdate` 所在年月）的 14 项沉降 [kg m-2 s-1]。
    pub fn deposition(
        &self,
        year: i32,
        month: u8,
    ) -> Result<[f64; colm_core::AEROSOL_DEPOSITION_FIELDS]> {
        ensure!(
            (1..=12).contains(&month),
            "aerosol deposition month {month} is not 1..=12"
        );
        let year = year.clamp(START_YEAR, END_YEAR);
        let mut cache = self
            .cache
            .lock()
            .expect("the aerosol cache is never poisoned");
        if let Some((key, values)) = *cache {
            if key == (year, month) {
                return Ok(values);
            }
        }
        // `itime = month`（气候态）或 `(year-start_year)*12 + month`，1 起。
        let itime = if self.climatology {
            usize::from(month - 1)
        } else {
            usize::try_from(year - START_YEAR).expect("clamped") * 12 + usize::from(month - 1)
        };
        let mut values = [0.0_f64; colm_core::AEROSOL_DEPOSITION_FIELDS];
        for (value, name) in values.iter_mut().zip(AEROSOL_VARIABLES) {
            let slice = crate::bgc_step::cached_grid_slice(&self.path, name, Some(itime), false)?;
            *value = self.footprint.sample(|lat, lon| slice.get(lat, lon))?;
            ensure!(value.is_finite(), "aerosol deposition {name} is not finite");
        }
        *cache = Some(((year, month), values));
        Ok(values)
    }
}

#[cfg(test)]
#[path = "aerosol_tests.rs"]
mod aerosol_tests;
