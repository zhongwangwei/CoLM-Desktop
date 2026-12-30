//! Surface-layer similarity functions from `MOD_FrictionVelocity.F90`.
//!
//! Ground, lake, urban, and canopy fluxes call these pure kernels rather than
//! carrying separate translations of the Monin-Obukhov profile equations.

use crate::LibmPow;
use anyhow::{ensure, Context, Result};
use colm_numeric::Contract;

// CoLM's physical constants are unsuffixed Fortran literals assigned to r8.
// Preserve that source rounding for bit-level differential checks.
use crate::f77;

const VON_KARMAN: f64 = f77(0.4);
const GRAVITY_M_S2: f64 = f77(9.80616);

/// Inputs shared by CoLM's `moninobuk` and `moninobukm` routines.
#[derive(Debug, Clone, Copy)]
pub struct MoninObukhovInput {
    pub wind_height_m: f64,
    pub temperature_height_m: f64,
    pub humidity_height_m: f64,
    pub displacement_height_m: f64,
    pub momentum_roughness_m: f64,
    pub heat_roughness_m: f64,
    pub moisture_roughness_m: f64,
    pub obukhov_length_m: f64,
    pub stability_adjusted_wind_m_s: f64,
    /// `hpbl`：本步的大气边界层高度。
    ///
    /// **它是逐强迫场的量，不是算例常量。** 上游在 `DEF_USE_CBL_HEIGHT` 打开时把
    /// `hpbl` 当作一个额外的强迫变量读进来（`MOD_UserSpecifiedForcing.F90:96`：
    /// `NVAR = NVAR + 1`），再逐步传进 `moninobuk*_leddy`。把它做成装配期的常量
    /// 会让 LES 分支永远用同一个高度，而任何单点测试都看不出这一点。
    ///
    /// `None` 表示本算例的强迫场里没有这个变量 —— 只有 `Standard` 分支允许缺。
    pub boundary_layer_height_m: Option<f64>,
}

/// CoLM 的可选近地层廓线。`LargeEddy` 是 `MOD_TurbulenceLEddy` 的 LZD2022 分支。
///
/// `LargeEddy` **不携带**边界层高度：那是逐强迫场的 `hpbl`，见
/// [`MoninObukhovInput::boundary_layer_height_m`]。用枚举载荷传它等于把逐步骤的量
/// 钉死在装配期。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SurfaceLayerScheme {
    Standard,
    LargeEddy,
}

/// Outputs of CoLM's `moninobuk` routine.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MoninObukhovState {
    pub friction_velocity_m_s: f64,
    pub heat_at_2m: f64,
    pub moisture_at_2m: f64,
    pub momentum_at_10m: f64,
    pub momentum: f64,
    pub heat: f64,
    pub moisture: f64,
}

/// Additional top-layer geometry required by CoLM's `moninobukm` routine.
#[derive(Debug, Clone, Copy)]
pub struct CanopyMoninObukhovInput {
    pub surface: MoninObukhovInput,
    pub top_layer_displacement_m: f64,
    pub top_layer_roughness_m: f64,
    pub canopy_top_height_m: f64,
}

/// Outputs of CoLM's `moninobukm` routine.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CanopyMoninObukhovState {
    pub surface: MoninObukhovState,
    pub momentum_at_canopy_top: f64,
    pub heat_at_top_layer: f64,
    pub moisture_at_top_layer: f64,
    pub canopy_top_heat_similarity: f64,
}

/// Inputs to CoLM's `moninobukini` first-guess routine.
#[derive(Debug, Clone, Copy)]
pub struct MoninObukhovInitialInput {
    pub reference_wind_m_s: f64,
    pub potential_temperature_k: f64,
    pub reference_temperature_k: f64,
    pub virtual_potential_temperature_k: f64,
    pub temperature_difference_k: f64,
    pub humidity_difference_kg_kg: f64,
    pub virtual_temperature_difference_k: f64,
    pub reference_height_m: f64,
    pub momentum_roughness_m: f64,
}

/// Initial wind speed and Obukhov length from CoLM's `moninobukini`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MoninObukhovInitialState {
    pub stability_adjusted_wind_m_s: f64,
    pub obukhov_length_m: f64,
}

/// Port of `MOD_FrictionVelocity:moninobuk`.
pub fn monin_obukhov(input: MoninObukhovInput) -> Result<MoninObukhovState> {
    monin_obukhov_with_scheme(input, SurfaceLayerScheme::Standard)
}

/// Ports `moninobuk` and `MOD_TurbulenceLEddy:moninobuk_leddy` through one
/// profile contract, so a caller's CBL switch changes only the momentum branch.
pub fn monin_obukhov_with_scheme(
    input: MoninObukhovInput,
    scheme: SurfaceLayerScheme,
) -> Result<MoninObukhovState> {
    validate_surface(input)?;
    let momentum_scheme = MomentumScheme::new(input, scheme)?;
    let momentum = momentum_scheme.integral(
        input.wind_height_m - input.displacement_height_m,
        input.momentum_roughness_m,
        input.obukhov_length_m,
    );
    let friction_velocity_m_s = VON_KARMAN * input.stability_adjusted_wind_m_s / momentum;
    let momentum_at_10m = momentum_scheme.integral(
        10.0 + input.momentum_roughness_m,
        input.momentum_roughness_m,
        input.obukhov_length_m,
    );
    let heat = heat_integral(
        input.temperature_height_m - input.displacement_height_m,
        input.heat_roughness_m,
        input.obukhov_length_m,
    );
    let heat_at_2m = heat_integral(
        2.0 + input.heat_roughness_m,
        input.heat_roughness_m,
        input.obukhov_length_m,
    );
    let moisture = heat_integral(
        input.humidity_height_m - input.displacement_height_m,
        input.moisture_roughness_m,
        input.obukhov_length_m,
    );
    let moisture_at_2m = heat_integral(
        2.0 + input.heat_roughness_m,
        input.moisture_roughness_m,
        input.obukhov_length_m,
    );
    Ok(MoninObukhovState {
        friction_velocity_m_s,
        heat_at_2m,
        moisture_at_2m,
        momentum_at_10m,
        momentum,
        heat,
        moisture,
    })
}

/// Port of `MOD_FrictionVelocity:moninobukm` for canopy-layer callers.
pub fn canopy_monin_obukhov(input: CanopyMoninObukhovInput) -> Result<CanopyMoninObukhovState> {
    canopy_monin_obukhov_with_scheme(input, SurfaceLayerScheme::Standard)
}

/// Ports `moninobukm` and `MOD_TurbulenceLEddy:moninobukm_leddy` through the
/// same canopy profile interface.
pub fn canopy_monin_obukhov_with_scheme(
    input: CanopyMoninObukhovInput,
    scheme: SurfaceLayerScheme,
) -> Result<CanopyMoninObukhovState> {
    validate_surface(input.surface)?;
    ensure!(
        input.top_layer_displacement_m.is_finite()
            && input.top_layer_roughness_m.is_finite()
            && input.top_layer_roughness_m >= 0.0
            && input.canopy_top_height_m.is_finite()
            && input.canopy_top_height_m > input.surface.displacement_height_m
            && input.top_layer_displacement_m + input.top_layer_roughness_m
                > input.surface.displacement_height_m,
        "canopy Monin-Obukhov geometry is invalid"
    );
    let mut surface = monin_obukhov_with_scheme(input.surface, scheme)?;
    // 与 `MOD_FrictionVelocity:moninobukm` 和 `MOD_TurbulenceLEddy:moninobukm_leddy` 对齐：
    // 冠层 2 m 诊断高度相对于顶层冠层源汇面计算，而非直接沿用单层 `moninobuk` 的 `2 + z0h`。
    let top_above_displacement = input.top_layer_displacement_m + input.top_layer_roughness_m
        - input.surface.displacement_height_m;
    surface.heat_at_2m = heat_integral(
        2.0 + input.surface.heat_roughness_m.max(top_above_displacement),
        input.surface.heat_roughness_m,
        input.surface.obukhov_length_m,
    );
    surface.moisture_at_2m = heat_integral(
        2.0 + input
            .surface
            .moisture_roughness_m
            .max(top_above_displacement),
        input.surface.moisture_roughness_m,
        input.surface.obukhov_length_m,
    );
    let momentum_at_canopy_top = MomentumScheme::new(input.surface, scheme)?.integral(
        input.canopy_top_height_m - input.surface.displacement_height_m,
        input.surface.momentum_roughness_m,
        input.surface.obukhov_length_m,
    );
    let heat_at_top_layer = heat_integral(
        input.top_layer_displacement_m + input.top_layer_roughness_m
            - input.surface.displacement_height_m,
        input.surface.heat_roughness_m,
        input.surface.obukhov_length_m,
    );
    let moisture_at_top_layer = heat_integral(
        input.top_layer_displacement_m + input.top_layer_roughness_m
            - input.surface.displacement_height_m,
        input.surface.moisture_roughness_m,
        input.surface.obukhov_length_m,
    );
    let canopy_top_heat_similarity = heat_similarity(
        (input.canopy_top_height_m - input.surface.displacement_height_m)
            / input.surface.obukhov_length_m,
    );
    Ok(CanopyMoninObukhovState {
        surface,
        momentum_at_canopy_top,
        heat_at_top_layer,
        moisture_at_top_layer,
        canopy_top_heat_similarity,
    })
}

/// Port of `MOD_FrictionVelocity:kmoninobuk`.
pub fn monin_obukhov_diffusivity(
    displacement_height_m: f64,
    obukhov_length_m: f64,
    friction_velocity_m_s: f64,
    height_m: f64,
) -> Result<f64> {
    ensure!(
        [
            displacement_height_m,
            obukhov_length_m,
            friction_velocity_m_s,
            height_m,
        ]
        .iter()
        .all(|value| value.is_finite())
            && obukhov_length_m != 0.0
            && friction_velocity_m_s >= 0.0,
        "Monin-Obukhov diffusivity inputs are invalid"
    );
    if height_m <= displacement_height_m {
        return Ok(0.0);
    }
    Ok(
        VON_KARMAN * (height_m - displacement_height_m) * friction_velocity_m_s
            / heat_similarity((height_m - displacement_height_m) / obukhov_length_m),
    )
}

/// Port of `MOD_FrictionVelocity:kintmoninobuk`.
pub fn integrated_monin_obukhov_diffusivity(
    displacement_height_m: f64,
    heat_roughness_m: f64,
    obukhov_length_m: f64,
    friction_velocity_m_s: f64,
    top_height_m: f64,
    bottom_height_m: f64,
) -> Result<f64> {
    ensure!(
        [
            displacement_height_m,
            heat_roughness_m,
            obukhov_length_m,
            friction_velocity_m_s,
            top_height_m,
            bottom_height_m,
        ]
        .iter()
        .all(|value| value.is_finite())
            && heat_roughness_m > 0.0
            && obukhov_length_m != 0.0
            && friction_velocity_m_s > 0.0
            && top_height_m > displacement_height_m
            && bottom_height_m > displacement_height_m,
        "integrated Monin-Obukhov diffusivity inputs are invalid"
    );
    Ok((heat_integral(
        top_height_m - displacement_height_m,
        heat_roughness_m,
        obukhov_length_m,
    ) - heat_integral(
        bottom_height_m - displacement_height_m,
        heat_roughness_m,
        obukhov_length_m,
    )) / (VON_KARMAN * friction_velocity_m_s))
}

/// Port of `MOD_FrictionVelocity:moninobukini`.
pub fn initialize_monin_obukhov(
    input: MoninObukhovInitialInput,
) -> Result<MoninObukhovInitialState> {
    ensure!(
        [
            input.reference_wind_m_s,
            input.potential_temperature_k,
            input.reference_temperature_k,
            input.virtual_potential_temperature_k,
            input.temperature_difference_k,
            input.humidity_difference_kg_kg,
            input.virtual_temperature_difference_k,
            input.reference_height_m,
            input.momentum_roughness_m,
        ]
        .iter()
        .all(|value| value.is_finite())
            && input.reference_wind_m_s >= 0.0
            && input.virtual_potential_temperature_k > 0.0
            && input.reference_height_m > input.momentum_roughness_m
            && input.momentum_roughness_m > 0.0,
        "initial Monin-Obukhov inputs are invalid"
    );
    let stability_adjusted_wind_m_s = if input.virtual_temperature_difference_k >= 0.0 {
        input.reference_wind_m_s.max(f77(0.1))
    } else {
        // `FMA(um, um, 0.25)`（`0.5**2` 被 GCC 折成常量）。
        input
            .reference_wind_m_s
            .contract(input.reference_wind_m_s, 0.5_f64.powi(2))
            .sqrt()
    };
    // `rib = grav*zldis*dthv/(thv*um*um)`：分母的**结合**是 `(thv*um)*um`
    // （GIMPLE：`_12 = um*thv; _13 = um*_12`），不是 `thv*(um*um)` ——
    // 后者先舍入一次平方，实测让 `obu` 只有 16188/20000 逐位相同。
    let richardson =
        GRAVITY_M_S2 * input.reference_height_m * input.virtual_temperature_difference_k
            / (input.virtual_potential_temperature_k
                * stability_adjusted_wind_m_s
                * stability_adjusted_wind_m_s);
    let zeta = if richardson >= 0.0 {
        // 分母是 `FNMA(min(rib,0.19), 5, 1)`。
        (richardson * (input.reference_height_m / input.momentum_roughness_m).ln()
            / (-5.0_f64).contract(richardson.min(f77(0.19)), 1.0))
        .clamp(1.0e-6, 5.0)
    } else {
        (richardson * (input.reference_height_m / input.momentum_roughness_m).ln())
            .clamp(-100.0, -f77(1.0e-6))
    };
    Ok(MoninObukhovInitialState {
        stability_adjusted_wind_m_s,
        obukhov_length_m: input.reference_height_m / zeta,
    })
}

#[derive(Debug, Clone, Copy)]
enum MomentumScheme {
    Standard,
    LargeEddy { transition: f64, coefficient: f64 },
}

impl MomentumScheme {
    fn new(input: MoninObukhovInput, scheme: SurfaceLayerScheme) -> Result<Self> {
        match scheme {
            SurfaceLayerScheme::Standard => Ok(Self::Standard),
            SurfaceLayerScheme::LargeEddy => {
                let boundary_layer_height_m = input.boundary_layer_height_m.context(
                    "the large-eddy surface-layer scheme needs the forcing's boundary-layer \
                     height (forc_hpbl), which this case does not provide",
                )?;
                ensure!(
                    boundary_layer_height_m.is_finite() && boundary_layer_height_m > 0.0,
                    "the large-eddy boundary-layer height must be positive, got \
                     {boundary_layer_height_m}"
                );
                let boundary_zeta = (5.0 * input.wind_height_m).max(boundary_layer_height_m)
                    / input.obukhov_length_m;
                let boundary_zeta = if boundary_zeta >= 0.0 {
                    boundary_zeta.clamp(f77(1.0e-5), 200.0)
                } else {
                    boundary_zeta.clamp(f77(-1.0e4), f77(-1.0e-5))
                };
                // `Bm = 0.0047*(-zetazi) + 0.1854`：GIMPLE 是 `FMA(-zetazi, 0.0047, 0.1854)`。
                let coefficient = (-boundary_zeta).contract(f77(0.0047), f77(0.1854));
                let transition = (0.5
                    * coefficient.powi(4)
                    * (-16.0 - (256.0 + 4.0 / coefficient.powi(4)).sqrt()))
                .min(f77(-0.13));
                Ok(Self::LargeEddy {
                    transition,
                    coefficient: coefficient.max(f77(0.2722)),
                })
            }
        }
    }

    fn integral(self, distance_m: f64, roughness_m: f64, obukhov_length_m: f64) -> f64 {
        match self {
            Self::Standard => momentum_integral(distance_m, roughness_m, obukhov_length_m),
            Self::LargeEddy {
                transition,
                coefficient,
            } => {
                let zeta = distance_m / obukhov_length_m;
                if zeta < transition {
                    // `FNMA(bm2*2, Δ, 对数链)`：`(-zeta)**(-0.5)` 那一项被吸收。
                    let log_chain = (transition * obukhov_length_m / roughness_m).ln()
                        - psi(1, transition)
                        + psi(1, roughness_m / obukhov_length_m);
                    let delta = (-zeta).lpow(-0.5) - (-transition).lpow(-0.5);
                    (-(2.0 * coefficient)).contract(delta, log_chain)
                } else if zeta < 0.0 {
                    (distance_m / roughness_m).ln() - psi(1, zeta)
                        + psi(1, roughness_m / obukhov_length_m)
                } else {
                    ((distance_m / roughness_m).ln() - psi_m_stable(zeta)
                        + psi_m_stable(roughness_m / obukhov_length_m))
                    .max(1.0e-6)
                }
            }
        }
    }
}

/// `fm` 的三处收缩（内核本体 `MOD_FrictionVelocity.F90` 的 GIMPLE）：
/// `FMA(Δ, 1.14, 对数链)`、`FMA(zeta, 5, log)`、`FMA(log(zeta), 5, zeta)`。
/// 三个分支里的 `- 5*z0m/obu` 都是**先舍入的商**，不参与收缩。
fn momentum_integral(distance_m: f64, roughness_m: f64, obukhov_length_m: f64) -> f64 {
    let zeta = distance_m / obukhov_length_m;
    if zeta < -f77(1.574) {
        let log_chain = (-f77(1.574) * obukhov_length_m / roughness_m).ln() - psi(1, -f77(1.574))
            + psi(1, roughness_m / obukhov_length_m);
        let delta = (-zeta).lpow(f77(0.333)) - ZETAM_POW_0333;
        f77(1.14).contract(delta, log_chain)
    } else if zeta < 0.0 {
        (distance_m / roughness_m).ln() - psi(1, zeta) + psi(1, roughness_m / obukhov_length_m)
    } else {
        ((distance_m / roughness_m).ln() - psi_m_stable(zeta)
            + psi_m_stable(roughness_m / obukhov_length_m))
        .max(1.0e-6)
    }
}

/// 与 `momentum_integral` 同型的收缩，只是系数是 `0.8`。
fn heat_integral(distance_m: f64, roughness_m: f64, obukhov_length_m: f64) -> f64 {
    let zeta = distance_m / obukhov_length_m;
    if zeta < -f77(0.465) {
        let log_chain = (-f77(0.465) * obukhov_length_m / roughness_m).ln() - psi(2, -f77(0.465))
            + psi(2, roughness_m / obukhov_length_m);
        let delta = ZETAT_POW_M0333 - (-zeta).lpow(-f77(0.333));
        f77(0.8).contract(delta, log_chain)
    } else if zeta < 0.0 {
        (distance_m / roughness_m).ln() - psi(2, zeta) + psi(2, roughness_m / obukhov_length_m)
    } else {
        ((distance_m / roughness_m).ln() - psi_h_stable(zeta)
            + psi_h_stable(roughness_m / obukhov_length_m))
        .max(1.0e-6)
    }
}

/// `0.9*vonkar**1.333`：GCC 在编译期把这个乘积折成一个常量（MPFR，正确舍入），
/// 而运行期 `0.9*0.4_f64.powf(1.333)` 会**差 1 ULP**（libm 的 `pow` 不是正确舍入）。
/// 这里直接取 gfortran 折出来的那一份（`fv.opt` 里 `moninobukm` 的 `phih` 第一支：
/// `_5 * 2.653312957296878327184685986139811575412750244140625e-1`）。
///
/// **字面量必须能往返**：先前写的是 `0.2653312957296878`，它只舍到
/// `0x1.0fb301d70ea83p-2`，而 dump 里那一份是 `0x1.0fb301d70ea84p-2` —— **差 1 ULP**。
/// 实测（`MOD_FrictionVelocity:moninobukm` 的 20000 组随机差分驱动）：`phih` 第一支
/// 376 组里错 **375** 组；改成 `0.26533129572968783` 之后 **0/20000**。
const UNSTABLE_HEAT_COEFFICIENT: f64 = 0.26533129572968783;

/// `zetam**0.333` 与 `zetat**(-0.333)`：gfortran 在编译期折好的两个常量
/// （`moninobuk` 的 GIMPLE：`1.163061217758141641…e+0`、`1.290441040549192175…e+0`）。
/// 运行期 libm 恰好给出同一个值，但不该依赖这一点。
const ZETAM_POW_0333: f64 = 1.163_061_217_758_141_6;
const ZETAT_POW_M0333: f64 = 1.290_441_040_549_192_2;

/// GIMPLE（`kmoninobuk`）：`FNMA(zeta,16,1)` 得 `1-16ζ`、`FMA(zeta,5,1)` 得 `1+5ζ`。
fn heat_similarity(zeta: f64) -> f64 {
    if zeta < -f77(0.465) {
        UNSTABLE_HEAT_COEFFICIENT * (-zeta).lpow(-f77(0.333))
    } else if zeta < 0.0 {
        (-f77(16.0)).contract(zeta, 1.0).lpow(-0.5)
    } else {
        phi_h_stable(zeta)
    }
}

/// Cheng & Brutsaert (2005) 稳定动量积分函数（`zeta >= 0`），
/// 与 MPAS `sf_sfclayrev` 同源（`a = 6.1, b = 2.5`）。
fn psi_m_stable(zeta: f64) -> f64 {
    const A: f64 = 6.1;
    const B: f64 = 2.5;
    let z = zeta.max(0.0);
    -A * (z + (1.0 + z.lpow(B)).lpow(1.0 / B)).ln()
}

/// Cheng & Brutsaert (2005) 稳定热量/水汽积分函数（`zeta >= 0`），
/// 与 MPAS `sf_sfclayrev` 同源（`c = 5.3, d = 1.1`）。
fn psi_h_stable(zeta: f64) -> f64 {
    const C: f64 = 5.3;
    const D: f64 = 1.1;
    let z = zeta.max(0.0);
    -C * (z + (1.0 + z.lpow(D)).lpow(1.0 / D)).ln()
}

/// Cheng & Brutsaert (2005) 稳定热量微分相似函数（`zeta >= 0`）：
/// 精确导数 `phi_h = 1 - zeta * d(psi_h)/dzeta`，渐近上界为 `1 + c = 6.3`。
fn phi_h_stable(zeta: f64) -> f64 {
    const C: f64 = 5.3;
    const D: f64 = 1.1;
    let z = zeta.max(0.0);
    if z <= 0.0 {
        return 1.0;
    }
    let z_pow = z.lpow(D);
    let s = (1.0 + z_pow).lpow(1.0 / D);
    1.0 + C * z * (1.0 + z.lpow(D - 1.0) * s / (1.0 + z_pow)) / (z + s)
}

/// GIMPLE（内核本体）：`FNMA(zeta, 16, 1)` 得 `1-16ζ`，`FMA(chik, chik, 1)` 得
/// `1+chik²`；`k==1` 那一支再两级 `FMA(log((1+chik)/2), 2, ·)`、
/// `FNMA(atan(chik), 2, ·)`（`2*atan(1)` 被 GCC 折成常量 `π/2`）。
fn psi(kind: i32, zeta: f64) -> f64 {
    let chik = (-f77(16.0)).contract(zeta, 1.0).lpow(0.25);
    let log_half = (chik.contract(chik, 1.0) * 0.5).ln();
    if kind == 1 {
        let sum = ((1.0 + chik) * 0.5).ln().contract(2.0, log_half);
        (-chik.atan()).contract(2.0, sum) + 2.0 * 1.0_f64.atan()
    } else {
        2.0 * log_half
    }
}

fn validate_surface(input: MoninObukhovInput) -> Result<()> {
    ensure!(
        [
            input.wind_height_m,
            input.temperature_height_m,
            input.humidity_height_m,
            input.displacement_height_m,
            input.momentum_roughness_m,
            input.heat_roughness_m,
            input.moisture_roughness_m,
            input.obukhov_length_m,
            input.stability_adjusted_wind_m_s,
        ]
        .iter()
        .all(|value| value.is_finite())
            && input.wind_height_m > input.displacement_height_m
            && input.temperature_height_m > input.displacement_height_m
            && input.humidity_height_m > input.displacement_height_m
            && input.momentum_roughness_m > 0.0
            && input.heat_roughness_m > 0.0
            && input.moisture_roughness_m > 0.0
            && input.obukhov_length_m != 0.0
            && input.stability_adjusted_wind_m_s > 0.0,
        "Monin-Obukhov surface inputs are invalid"
    );
    Ok(())
}

#[cfg(test)]
#[path = "monin_obukhov_tests.rs"]
mod monin_obukhov_tests;
