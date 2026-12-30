//! Atmospheric kernels called by CoLMMAIN on every physical time step.
//!
//! Ported from MOD_Qsadv.F90, MOD_WetBulb.F90, MOD_RainSnowTemp.F90,
//! MOD_OrbCoszen.F90, and MOD_OrbCosazi.F90. No caller-specific state or I/O
//! is kept here.

use crate::LibmPow;
use anyhow::{ensure, Result};
use colm_numeric::Contract;

/// CoLM's freezing temperature in kelvin.
pub const FREEZING_K: f64 = 273.16;
const CP_AIR: f64 = 1004.64;
const LATENT_HEAT_VAPORIZATION: f64 = 2.5104e6;

#[inline(never)]
pub(crate) fn fortran_sin(value: f64) -> f64 {
    value.sin()
}

#[inline(never)]
pub(crate) fn fortran_cos(value: f64) -> f64 {
    value.cos()
}

#[inline(never)]
fn fortran_asin(value: f64) -> f64 {
    value.asin()
}

#[inline(never)]
fn fortran_atan(value: f64) -> f64 {
    value.atan()
}

use crate::f77;

/// Saturation vapor pressure and specific humidity at a temperature and pressure.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SaturationState {
    pub vapor_pressure_pa: f64,
    pub vapor_pressure_temperature_slope_pa_k: f64,
    pub specific_humidity: f64,
    pub specific_humidity_temperature_slope_k: f64,
}

/// CoLM's runtime precipitation partitioning schemes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrecipitationPhaseScheme {
    /// Wet-bulb scheme I (Wang et al. 2019 / Behrangi et al. 2018).
    WetBulb,
    /// Air-temperature scheme II, with a glacier-specific threshold.
    AirTemperature,
    /// Hydrometeor-temperature scheme III (Harder & Pomeroy 2013).
    HydrometeorTemperature,
    /// The historic linear air-temperature partition.
    Legacy,
}

/// Atmospheric forcing consumed by rain_snow_temp.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PrecipitationInput {
    pub patch_type: i32,
    pub air_temperature_k: f64,
    pub specific_humidity: f64,
    pub surface_pressure_pa: f64,
    pub convective_precipitation_kg_m2_s: f64,
    pub large_scale_precipitation_kg_m2_s: f64,
    pub eastward_wind_m_s: f64,
    pub northward_wind_m_s: f64,
    pub scheme: PrecipitationPhaseScheme,
}

/// Rain/snow forcing and precipitation state produced on one CoLM time step.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PrecipitationState {
    pub convective_rain_kg_m2_s: f64,
    pub convective_snow_kg_m2_s: f64,
    pub large_scale_rain_kg_m2_s: f64,
    pub large_scale_snow_kg_m2_s: f64,
    pub precipitation_temperature_k: f64,
    pub new_snow_bulk_density_kg_m3: f64,
    pub liquid_fraction: f64,
}

/// Port of MOD_Qsadv.F90:qsadv.
///
/// The coefficient literals intentionally retain the source default-REAL rounding.
#[allow(clippy::excessive_precision)]
pub fn saturation_specific_humidity(
    temperature_k: f64,
    pressure_pa: f64,
) -> Result<SaturationState> {
    ensure!(
        temperature_k.is_finite() && pressure_pa.is_finite() && pressure_pa > 0.0,
        "temperature and pressure must be finite, with positive pressure"
    );
    let temperature_c = (temperature_k - FREEZING_K).clamp(-75.0, 75.0);
    let (vapor_pressure_hpa, vapor_pressure_slope_hpa_k) = if temperature_c >= 0.0 {
        (
            polynomial(
                temperature_c,
                [
                    f77(6.112_134_76),
                    f77(0.444_007_856),
                    f77(0.014_306_423_4),
                    f77(0.000_264_461_437),
                    f77(0.000_003_059_035_58),
                    f77(0.000_000_019_623_724_1),
                    f77(0.000_000_000_089_234_477_2),
                    f77(-0.000_000_000_000_373_208_410),
                    f77(0.000_000_000_000_000_209_339_997),
                ],
            ),
            polynomial(
                temperature_c,
                [
                    f77(0.444_017_302),
                    f77(0.028_606_409_2),
                    f77(0.000_794_683_137),
                    f77(0.000_012_121_166_9),
                    f77(0.000_000_103_354_611),
                    f77(0.000_000_000_404_125_005),
                    f77(-0.000_000_000_000_788_037_859),
                    f77(-0.000_000_000_000_011_459_680_2),
                    f77(0.000_000_000_000_000_038_129_451_6),
                ],
            ),
        )
    } else {
        (
            polynomial(
                temperature_c,
                [
                    f77(6.111_235_16),
                    f77(0.503_109_514),
                    f77(0.018_836_980_1),
                    f77(0.000_420_547_422),
                    f77(0.000_006_143_967_78),
                    f77(0.000_000_060_278_071_7),
                    f77(0.000_000_000_387_940_929),
                    f77(0.000_000_000_001_494_362_77),
                    f77(0.000_000_000_000_002_626_558_03),
                ],
            ),
            polynomial(
                temperature_c,
                [
                    f77(0.503_277_922),
                    f77(0.037_728_917_3),
                    f77(0.001_268_017_03),
                    f77(0.000_024_946_842_7),
                    f77(0.000_000_313_703_411),
                    f77(0.000_000_002_571_806_51),
                    f77(0.000_000_000_013_326_887_8),
                    f77(0.000_000_000_000_039_411_674_4),
                    f77(0.000_000_000_000_000_049_807_019_6),
                ],
            ),
        )
    };
    let vapor_pressure_pa = vapor_pressure_hpa * 100.0;
    let vapor_pressure_temperature_slope_pa_k = vapor_pressure_slope_hpa_k * 100.0;
    // **钳位支用的是上游编译期折出来的常量，不是运行期那条 Horner 链。**
    //
    // `MOD_Qsadv.F90:77-84`：先把 `td` 钳到 ±75，之后链里的 `td` 就是常量，
    // GCC 于是把整条九次链在编译期折掉 —— `gfortran -S` 的 `qs.s` 里 `L4`/`L5`
    // 只有三次 `ldr` 取常量，直接跳进只算外层的 `L2`，链本身不在运行期。
    // 而**折的时候没有做 FMA 收缩**：折出的值等于"平铺链"的值，与不钳位支走的
    // 融合链在 ±75 处相差 1.5e-13（相对 1.2e-12）。
    //
    // 四个常量由对象直读确认（`/tmp/gf/r152/clamp.f90`，`T=198` 与 `T=349`）：
    //   NEG es=0x3FBF43F7A2AC9200  esdT=0x3F938B4D8B53A580
    //   POS es=0x40E2D80B36C8AC77  esdT=0x40993AF2BB3F60EE
    // 模块级双侧差分实测：全区间 5021 组失配（`es`），
    // 而只跑冷支/暖支各 20000/20000 全同 —— 差异**只**出在这里。
    let (vapor_pressure_pa, vapor_pressure_temperature_slope_pa_k) =
        if temperature_k - FREEZING_K < -75.0 {
            (
                f77(0.122_130_849_089_963_08),
                f77(0.019_086_085_919_217_677),
            )
        } else if temperature_k - FREEZING_K > 75.0 {
            (f77(38_592.350_437_485_55), f77(1_614.737_042_417_803_9))
        } else {
            (vapor_pressure_pa, vapor_pressure_temperature_slope_pa_k)
        };
    ensure!(
        pressure_pa > f77(0.378) * vapor_pressure_pa,
        "pressure is too low for the saturation calculation"
    );
    let inverse_pressure = 1.0 / (pressure_pa - f77(0.378) * vapor_pressure_pa);
    let humidity_factor = f77(0.622) * inverse_pressure;
    // `qsdT = esdT * vp2 * p`，其中上游先算 `vp2 = vp1*vp` 再乘 `esdT`
    // （`MOD_Qsadv.F90:98-104`）。本仓库原先写成 `esdT*vp1*vp*p`，结合顺序不同，
    // 逐位实测 3045 组 (T,p) 里差 2076 组。这不是无所谓的 1 ULP：`qsdT` 是
    // 隐式求解里对温度的导数，进 `MOD_SurfaceLayer`/`MOD_SoilSnowHydrology` 的
    // 迭代系数。
    let humidity_factor_squared = humidity_factor * inverse_pressure;
    Ok(SaturationState {
        vapor_pressure_pa,
        vapor_pressure_temperature_slope_pa_k,
        specific_humidity: vapor_pressure_pa * humidity_factor,
        specific_humidity_temperature_slope_k: vapor_pressure_temperature_slope_pa_k
            * humidity_factor_squared
            * pressure_pa,
    })
}

/// Port of MOD_WetBulb.F90:wetbulb.
pub fn wet_bulb_temperature(
    air_temperature_k: f64,
    pressure_pa: f64,
    specific_humidity: f64,
) -> Result<f64> {
    ensure!(
        specific_humidity.is_finite() && (0.0..1.0).contains(&specific_humidity),
        "specific humidity must be finite and in [0, 1)"
    );
    let saturation = saturation_specific_humidity(air_temperature_k, pressure_pa)?;
    let mixing_ratio = if specific_humidity >= saturation.specific_humidity {
        saturation.specific_humidity / (1.0 - saturation.specific_humidity)
    } else {
        specific_humidity / (1.0 - specific_humidity)
    };
    let mut wet_bulb_k = air_temperature_k;
    for _ in 0..6 {
        let saturation = saturation_specific_humidity(wet_bulb_k, pressure_pa)?;
        let saturated_mixing_ratio =
            saturation.specific_humidity / (1.0 - saturation.specific_humidity);
        // `(twc + t + hvap/cpair*(r-rws))/2.0`：GIMPLE 是
        // `.FMA (r-rws, hvap/cpair, twc+t)`（`MOD_WetBulb.F90`，`-fdump-tree-optimized`）。
        wet_bulb_k = (LATENT_HEAT_VAPORIZATION / CP_AIR).contract(
            mixing_ratio - saturated_mixing_ratio,
            wet_bulb_k + air_temperature_k,
        ) / 2.0;
    }
    Ok(wet_bulb_k)
}

/// Port of MOD_RainSnowTemp.F90:NewSnowBulkDensity.
pub fn new_snow_bulk_density(
    air_temperature_k: f64,
    eastward_wind_m_s: f64,
    northward_wind_m_s: f64,
) -> Result<f64> {
    ensure!(
        air_temperature_k.is_finite()
            && eastward_wind_m_s.is_finite()
            && northward_wind_m_s.is_finite(),
        "snow-density inputs must be finite"
    );
    // 三支的形状照 `MOD_RainSnowTemp.F90` 的 GIMPLE（`-fdump-tree-optimized`）：
    // * 暖支 `50.0 + 1.7*(17.0)**1.5` 与极冷支（`t = -57.55`）被 GCC 在编译期整式折成常数，
    //   运行期逐步算会差 1 ULP，所以直接用它折出来的值；
    // * 中间支 `.FMA (pow(t-tfrz+15, 1.5), 1.7, 50.0)`；
    // * 冷支 `.FNMS (t, c, (t*t)*0.0333)`，`c = 50/15 + 0.0333*15` 同样是编译期常数。
    // AT-Neu 1 月第 68 步（第一场雪）平铺写法让 `snowdp` 差 1 ULP。
    const WARM_BULK_DENSITY: f64 = 1.691_577_525_803_503_8e2;
    const COLDEST_BULK_DENSITY: f64 = 1.102_898_750_833_333_3e2;
    const COLD_SLOPE: f64 = 3.832_833_333_333_333_3;
    let mut density = if air_temperature_k > FREEZING_K + 2.0 {
        WARM_BULK_DENSITY
    } else if air_temperature_k > FREEZING_K - 15.0 {
        (air_temperature_k - FREEZING_K + f77(15.0))
            .lpow(f77(1.5))
            .contract(f77(1.7), f77(50.0))
    } else if air_temperature_k > FREEZING_K - 57.55 {
        let temperature_c = air_temperature_k - FREEZING_K;
        (-temperature_c).contract(COLD_SLOPE, -(temperature_c * temperature_c * f77(0.0333)))
    } else {
        COLDEST_BULK_DENSITY
    };
    // `MOD_RainSnowTemp.F90:203`：`forc_wind = sqrt(forc_us**2 + forc_vs**2)`。
    let wind = eastward_wind_m_s
        .contract(eastward_wind_m_s, northward_wind_m_s * northward_wind_m_s)
        .sqrt();
    if wind > f77(0.1) {
        density += f77(266.861) * ((f77(1.0) + (wind / f77(5.0)).tanh()) / f77(2.0)).lpow(f77(8.8));
    }
    Ok(density)
}

/// Port of MOD_RainSnowTemp.F90:hydromet_temp.
pub fn hydrometeor_temperature(
    pressure_pa: f64,
    air_temperature_c: f64,
    specific_humidity: f64,
) -> Result<f64> {
    ensure!(
        pressure_pa.is_finite()
            && pressure_pa > 0.0
            && air_temperature_c.is_finite()
            && specific_humidity.is_finite(),
        "hydrometeor-temperature inputs are invalid"
    );
    let temperature_k = air_temperature_c + f77(273.15);
    ensure!(
        temperature_k > 0.0,
        "air temperature must exceed absolute zero"
    );
    let diffusivity = f77(2.063e-5) * (temperature_k / f77(273.15)).lpow(f77(1.75));
    let conductivity = f77(0.000_063) * temperature_k + f77(0.006_73);
    let latent_heat = if air_temperature_c < 0.0 {
        f77(1000.0)
            * (f77(2834.1) - f77(0.29) * air_temperature_c - f77(0.004) * air_temperature_c.powi(2))
    } else {
        f77(1000.0) * (f77(2501.0) - f77(2.361) * air_temperature_c)
    };
    let dry_air_density = pressure_pa / (f77(287.04) * temperature_k);
    let mut temperature_c = air_temperature_c;
    for _ in 0..10 {
        let previous = temperature_c;
        let (vapor_pressure, vapor_pressure_slope) = vapor_pressure_and_slope(previous)?;
        let saturated_vapor_density = vapor_pressure / (461.5 * (previous + f77(273.15)));
        let residual = previous
            - air_temperature_c
            - diffusivity * latent_heat / conductivity
                * (specific_humidity * dry_air_density - saturated_vapor_density);
        let derivative = 1.0 + diffusivity * latent_heat / conductivity * vapor_pressure_slope;
        temperature_c = previous - residual / derivative;
        if (temperature_c - previous).abs() < f77(0.01) {
            break;
        }
    }
    Ok(temperature_c)
}

/// Port of MOD_RainSnowTemp.F90:rain_snow_temp.
pub fn partition_precipitation(input: PrecipitationInput) -> Result<PrecipitationState> {
    ensure!(
        input.air_temperature_k.is_finite()
            && input.specific_humidity.is_finite()
            && (0.0..1.0).contains(&input.specific_humidity)
            && input.surface_pressure_pa.is_finite()
            && input.surface_pressure_pa > 0.0
            && input.convective_precipitation_kg_m2_s.is_finite()
            && input.convective_precipitation_kg_m2_s >= 0.0
            && input.large_scale_precipitation_kg_m2_s.is_finite()
            && input.large_scale_precipitation_kg_m2_s >= 0.0
            && input.eastward_wind_m_s.is_finite()
            && input.northward_wind_m_s.is_finite(),
        "precipitation inputs are invalid"
    );
    let wet_bulb_k = wet_bulb_temperature(
        input.air_temperature_k,
        input.surface_pressure_pa,
        input.specific_humidity,
    )?;
    let liquid_fraction = match input.scheme {
        PrecipitationPhaseScheme::WetBulb => {
            let delta = wet_bulb_k - FREEZING_K;
            if delta > f77(3.0) {
                1.0
            } else if delta >= f77(-2.0) {
                // `1.0+5.00e-5*exp(...)`：GIMPLE 是 `.FMA (exp, 5e-5, 1.0)`
                // （`-fdump-tree-optimized` of `MOD_RainSnowTemp.F90`）。
                let exponential = ((delta + f77(4.0)) * f77(2.0)).exp();
                (f77(1.0) - f77(1.0) / exponential.contract(f77(5.00e-5), f77(1.0))).max(f77(0.0))
            } else {
                0.0
            }
        }
        PrecipitationPhaseScheme::AirTemperature => {
            let all_snow_c = if input.patch_type == 3 {
                f77(-2.0)
            } else {
                f77(0.0)
            };
            let all_rain_c = if input.patch_type == 3 {
                f77(0.0)
            } else {
                f77(2.0)
            };
            ((input.air_temperature_k - (all_snow_c + FREEZING_K)) / (all_rain_c - all_snow_c))
                .clamp(0.0, 1.0)
        }
        PrecipitationPhaseScheme::HydrometeorTemperature => {
            let temperature_c = hydrometeor_temperature(
                input.surface_pressure_pa,
                input.air_temperature_k - f77(273.15),
                input.specific_humidity,
            )?;
            if temperature_c > f77(3.0) {
                1.0
            } else if temperature_c >= f77(-3.0) {
                (f77(1.0) / (f77(1.0) + f77(2.50286) * f77(0.125006).lpow(temperature_c)))
                    .max(f77(0.0))
            } else {
                0.0
            }
        }
        PrecipitationPhaseScheme::Legacy => {
            if input.air_temperature_k > FREEZING_K + f77(2.0) {
                1.0
            } else {
                // GIMPLE：`.FMA (forc_t, 0.2, -54.632)`。
                input
                    .air_temperature_k
                    .contract(f77(0.2), f77(-54.632))
                    .max(f77(0.0))
            }
        }
    };
    let mut precipitation_temperature_k = wet_bulb_k;
    if input.air_temperature_k > f77(275.65) {
        if precipitation_temperature_k < FREEZING_K {
            precipitation_temperature_k = FREEZING_K;
        }
    } else {
        precipitation_temperature_k = precipitation_temperature_k.min(FREEZING_K);
        if liquid_fraction > f77(1.0e-6) {
            precipitation_temperature_k =
                FREEZING_K - ((1.0 / liquid_fraction) - 1.0).sqrt() / 100.0;
        }
    }
    Ok(PrecipitationState {
        convective_rain_kg_m2_s: input.convective_precipitation_kg_m2_s * liquid_fraction,
        convective_snow_kg_m2_s: input.convective_precipitation_kg_m2_s * (1.0 - liquid_fraction),
        large_scale_rain_kg_m2_s: input.large_scale_precipitation_kg_m2_s * liquid_fraction,
        large_scale_snow_kg_m2_s: input.large_scale_precipitation_kg_m2_s * (1.0 - liquid_fraction),
        precipitation_temperature_k,
        new_snow_bulk_density_kg_m3: new_snow_bulk_density(
            input.air_temperature_k,
            input.eastward_wind_m_s,
            input.northward_wind_m_s,
        )?,
        liquid_fraction,
    })
}

/// Port of MOD_OrbCoszen.F90:orb_coszen.
///
/// Desktop kernels compile the upstream source with `-fdefault-real-8`, so its
/// unsuffixed literals have the same `f64` precision as the r8 arguments.
#[allow(clippy::excessive_precision)]
pub fn orbital_cosine_zenith(
    calendar_day: f64,
    longitude_radians: f64,
    latitude_radians: f64,
) -> f64 {
    let pi = 4.0 * fortran_atan(1.0);
    let declination = orbital_declination(calendar_day);
    // Preserve the original angle and final product/subtraction contractions.
    let angle = (calendar_day + calendar_day).contract(pi, longitude_radians);
    // Keep the source's separate SIN/COS calls; LLVM otherwise combines paired
    // calls and changes a few real-grid results by one ULP.
    let cosine_product =
        fortran_cos(latitude_radians) * fortran_cos(declination) * fortran_cos(angle);
    fortran_sin(latitude_radians)
        .contract(fortran_sin(declination), -cosine_product)
        .clamp(-1.0, 1.0)
}

/// Port of MOD_OrbCosazi.F90:orb_cosazi.
///
/// `MOD_Forcing` passes the companion [`orbital_cosine_zenith`] result here
/// before terrain forcing downscaling.  Keep its source-style clamp rather
/// than calling `acos`: downstream code consumes the cosine directly.
#[allow(clippy::excessive_precision)]
pub fn orbital_cosine_azimuth(
    calendar_day: f64,
    longitude_radians: f64,
    latitude_radians: f64,
    cosine_zenith: f64,
) -> f64 {
    let pi = 4.0 * fortran_atan(1.0);
    let declination = orbital_declination(calendar_day);
    if cosine_zenith.abs() >= 1.0 {
        return 0.0; // Vertical rays have no horizontal projection.
    }
    // Project onto the local south axis directly, including at the equator.
    let cosine = (-fortran_sin(latitude_radians)
        * fortran_cos(declination)
        * fortran_cos(calendar_day * 2.0 * pi + longitude_radians)
        - fortran_sin(declination) * fortran_cos(latitude_radians))
        / (1.0 - cosine_zenith.powi(2)).sqrt();
    cosine.clamp(-1.0, 1.0)
}

#[allow(clippy::excessive_precision)]
fn orbital_declination(calendar_day: f64) -> f64 {
    let pi = 4.0 * fortran_atan(1.0);
    let eccentricity: f64 = 1.672393084e-2;
    let mean_longitude: f64 = -3.2625366e-2 + (calendar_day - 80.5) * 2.0 * pi / 365.0;
    let mean_anomaly = mean_longitude - 4.92251015;
    let sine = fortran_sin(mean_anomaly);
    // `lamb = lambm + eccen*(2*sinl + eccen*(1.25*sin(2*lmm) + eccen*((13/12)*sin(3*lmm) - 0.25*sinl)))`
    // gfortran `-O2`（`-ffp-contract=fast` 是 GCC 默认）的收缩选择照抄**内核反汇编**
    // （Homebrew GCC 16.1.0，`kernels/default/colm.x` 的 `___mod_orbcoszen_MOD_orb_coszen`）：
    //
    // ```text
    // fnmsub d0, sin3, 13/12, 0.25*sinl   ; inner = sin3*(13/12) - 0.25*sinl
    // fmadd  d0, sin2, 1.25, eccen*inner   ; 收缩的是 1.25*sin2，不是 eccen*inner
    // fmadd  d0, sinl, 2.0,  eccen*l1      ; 收缩的是 2*sinl
    // fmadd  d0, l2,   eccen, lambm
    // ```
    //
    // 早先按"三个 `eccen*X + Y` 收缩、最里层不收缩"写，在 11520 个取值上 0 差，但扫一年全部
    // 半小时 × 6 个网格中心（105408 个）有 3 个差 1 ULP；AU-Preston 2000-02-23 01:30 UTC
    // 就撞上一个，`f_solvd` 等四个波段与 `f_rnet` 跟着差 1 ULP（第 692 轮）。按上面写法 0 个。
    let level_inner = fortran_sin(3.0 * mean_anomaly).contract(13.0 / 12.0, -(0.25 * sine));
    let level_1 = fortran_sin(2.0 * mean_anomaly).contract(1.25, eccentricity * level_inner);
    let level_2 = sine.contract(2.0, eccentricity * level_1);
    let lambda = level_2.contract(eccentricity, mean_longitude);
    fortran_asin(fortran_sin(0.409214646) * fortran_sin(lambda))
}

/// `a0 + td*(a1 + td*(a2 + ...))` 的 Horner 求值。
///
/// **必须用 `mul_add`：gfortran 把每一层都收缩成 FMA。** 内核用 `-O2` 编译，
/// GCC 的 `-ffp-contract=fast` 是默认，`c + x*inner` 正是最容易被收缩的形状；
/// Rust 不自动收缩。逐位量过：`qsadv` 的系数表在 3045 组 (T,p) 上，
/// 纯乘加写法差 **1796** 组（59%），写成 `fma(x, inner, c)` 后 **0** 组。
///
/// 这条链很长：`qs`/`es` 进 `MOD_Qsadv` 的所有调用方（地面蒸发、叶面饱和比湿、
/// `metpreprocess` 的比湿夹取……），所以它不只是 `f_xy_q` 那一个 tier0 变量的事。
fn polynomial(x: f64, coefficients: [f64; 9]) -> f64 {
    coefficients
        .into_iter()
        .rev()
        .fold(0.0, |value, coefficient| x.contract(value, coefficient))
}

fn vapor_pressure_and_slope(temperature_c: f64) -> Result<(f64, f64)> {
    ensure!(
        temperature_c.is_finite() && temperature_c > f77(-273.15),
        "hydrometeor temperature is invalid"
    );
    let (exponent, numerator, denominator) = if temperature_c > 0.0 {
        (
            f77(17.27) * temperature_c / (temperature_c + f77(237.3)),
            f77(17.27) * f77(237.3),
            temperature_c + f77(237.3),
        )
    } else {
        (
            f77(21.87) * temperature_c / (temperature_c + f77(265.5)),
            f77(21.87) * f77(265.5),
            temperature_c + f77(265.5),
        )
    };
    let vapor_pressure = f77(611.0) * exponent.exp();
    let slope = f77(611.0) / (f77(461.5) * (temperature_c + f77(273.15)))
        * exponent.exp()
        * (-f77(1.0) / (temperature_c + f77(273.15)) + numerator / denominator.powi(2));
    Ok((vapor_pressure, slope))
}

#[cfg(test)]
#[path = "atmosphere_tests.rs"]
mod atmosphere_tests;
