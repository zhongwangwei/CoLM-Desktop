//! `MOD_Emissivity`：`DEF_USE_SatelliteEmissivity` 的月度卫星地表比辐射率气候态。
//!
//! 十二个月度文件位于 `DEF_dir_runtime/emissivity/`：
//! `CAM5K30BBECLIM_bbe_climatology_XXMonth_V003.nc`，变量 `bbe_lw_clim_mean`
//! 以无符号短整型打包（`scale_factor = 0.001`，`_FillValue = 9999`）。
//! netCDF Fortran 与底层 C 接口都不自动应用 `scale_factor`，所以这里显式把
//! 有效范围 `[500, 1000]` 之外的格点先替换成 `960`（0.96），再乘 `0.001`、按像元面积
//! 加权映射到 patch，最后把 `[0.5, 1.0]` 之外的结果回退到 `0.96`。

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{ensure, Context, Result};

use crate::bgc_step::{Footprint, Locator};

#[derive(Debug)]
pub struct EmissivitySource {
    runtime_dir: PathBuf,
    footprint: Footprint,
    cache: Mutex<Option<(u8, f64)>>,
}

impl EmissivitySource {
    /// 月度 CAMEL 宽波段比辐射率文件路径。
    pub fn file(runtime_dir: &Path, month: u8) -> PathBuf {
        runtime_dir.join(format!(
            "emissivity/CAM5K30BBECLIM_bbe_climatology_{month:02}Month_V003.nc"
        ))
    }

    /// `EmissivityInit`：从 01 月文件读取 `latitude`/`longitude`，构建网格到 patch 的定位。
    pub fn open(runtime_dir: &Path, locator: Locator<'_>) -> Result<Self> {
        let path = Self::file(runtime_dir, 1);
        let file = netcdf::open(&path).with_context(|| {
            format!(
                "cannot open the satellite emissivity file {}",
                path.display()
            )
        })?;
        let axis = |name: &str| -> Result<Vec<f64>> {
            file.variable(name)
                .with_context(|| format!("{} has no {name}", path.display()))?
                .get_values::<f64, _>(..)
                .with_context(|| format!("cannot read {name} from {}", path.display()))
        };
        let footprint = locator.footprint(&axis("latitude")?, &axis("longitude")?)?;
        Ok(Self {
            runtime_dir: runtime_dir.to_path_buf(),
            footprint,
            cache: Mutex::new(None),
        })
    }

    /// `EmissivityReadin`：返回第 `month` 月（1..=12）映射到 patch 的地表比辐射率。
    pub fn emissivity(&self, month: u8) -> Result<f64> {
        ensure!(
            (1..=12).contains(&month),
            "satellite emissivity month {month} is not 1..=12"
        );
        let mut cache = self
            .cache
            .lock()
            .expect("the emissivity cache is never poisoned");
        if let Some((cached_month, value)) = *cache {
            if cached_month == month {
                return Ok(value);
            }
        }
        let path = Self::file(&self.runtime_dir, month);
        let file =
            netcdf::open(&path).with_context(|| format!("cannot open {}", path.display()))?;
        let variable = file
            .variable("bbe_lw_clim_mean")
            .with_context(|| format!("{} has no bbe_lw_clim_mean", path.display()))?;
        let mapped = self.footprint.sample(|lat, lon| {
            let raw = variable
                .get_value::<f64, _>([lat, lon])
                .with_context(|| format!("cannot read bbe_lw_clim_mean from {}", path.display()))?;
            let packed = if (500.0..=1000.0).contains(&raw) {
                raw
            } else {
                960.0
            };
            Ok(packed * 0.001)
        })?;
        let emissivity = if (0.5..=1.0).contains(&mapped) {
            mapped
        } else {
            0.96
        };
        *cache = Some((month, emissivity));
        Ok(emissivity)
    }
}

#[cfg(test)]
#[path = "emissivity_tests.rs"]
mod emissivity_tests;
