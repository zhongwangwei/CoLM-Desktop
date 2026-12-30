//! `DEF_USE_PFT` 的子网格：一个土壤 patch 里并排的若干植物功能型。
//!
//! 上游在五处把 LCT 的单冠层换成逐 PFT 计算再按 `pftfrac` 聚合：
//! 截留（`LEAF_interception_pftwrap`）、短波吸收（`netsolar` 的 PFT 段）、
//! 冠层能量（`THERMAL` 的 PFT 循环）、雪盖（`snowfraction_pftwrap`）与反照率
//! （`twostream_wrap`）。地面温度、土壤水与雪都仍是 patch 级的 —— 聚合之后
//! 的量（`fseng`/`fevpg`/`cgrnd`/`rootr`…）直接交给 LCT 那条路径，所以这里只放
//! 逐 PFT 的那几段，外加聚合。
//!
//! 聚合的数值形状：`main/` 的 GIMPLE 里每一个 `sum(x_p(ps:pe)*pftfrac(ps:pe))`
//! 都是从 0 起、按 PFT 顺序的 FMA 链（`FMA(x_p, pftfrac, acc)`），pftwrap 里手写的
//! `tmp = tmp + x*pftfrac(i)` 也一样。见 [`pft_sum`]。

use anyhow::{ensure, Context, Result};
use colm_numeric::Contract;

use crate::radiation::{broadband_radiation_from_ground_using, TwoStreamKind};
use crate::{
    CanopyInterceptionFluxes, CanopyInterceptionInput, CanopyWater, ColdStartGroundAlbedo,
    ColdStartRadiation, LeafBiochemistry, LeafOptics, LeafTemperatureState, PlantHydraulicTraits,
    MISSING,
};

/// `vegwp_p(:,i) = -2.5e4`：无冠层 PFT 的植物水势（`MOD_Thermal.F90:1028-1030`）。
pub const BARE_PFT_WATER_POTENTIAL_MM: f64 = -2.5e4;

/// 一个 PFT 的静态参数（`MOD_Const_PFT` 按 `pftclass` 查表，再按 `DEF_PFT_*` 覆盖）。
#[derive(Debug, Clone, PartialEq)]
pub struct PftParameters {
    /// `pftclass`：0 是裸地，1..=15 是自然 PFT。
    pub class: i32,
    /// `pftfrac`
    pub fraction: f64,
    /// `htop_p`/`hbot_p`：常数重启里的值（单点时树木按观测高度折算过）。
    pub canopy_top_m: f64,
    pub canopy_bottom_m: f64,
    /// PC `cratio_p`; separate from interception-specific `crown_m` dimensions.
    pub crown_aspect_ratio: f64,
    /// `chil_p`/`rho_p`/`tau_p`
    pub optics: LeafOptics,
    pub biochemistry: LeafBiochemistry,
    /// `sqrtdi_p`
    pub inverse_sqrt_leaf_dimension_m_neg_half: f64,
    /// `lambda_p`
    pub wue_lambda: f64,
    /// `rootfr_p(:,p)`
    pub root_fraction: Vec<f64>,
    /// `kmax_*_p`/`psi50_*_p`/`ck_p`：只在 `DEF_USE_PLANTHYDRAULICS` 下读。
    pub plant_hydraulic_traits: PlantHydraulicTraits,
    /// `canlay_p`（PC 的三层冠层分层：0 裸地、1 草本与灌木及作物、2 乔木）；PFT 不读。
    pub canopy_layer: usize,
    /// `isevg(pftclass)`：臭氧吸收的落叶阈值与衰减方式（`MOD_Ozone.F90:89/134`）。
    pub evergreen: bool,
    /// `leaf_long(pftclass)` [年]（含 `DEF_PFT_LEAF_LONG` 覆盖）：常绿 PFT 的臭氧吸收衰减。
    pub leaf_longevity_years: f64,
    /// `ncd_p`/`ncw_p`/`bcw_p`（PFT 常数重启，只在 `DEF_Interception_scheme = 8` 时读写）：
    /// 截留方案 8 的针叶冠深、针叶冠宽、阔叶冠宽 [m]。
    pub crown_m: Option<[f64; 3]>,
}

/// 截留方案 8 的逐 PFT 冠层参数：`htop_p`、`ncd_p`/`ncw_p`/`bcw_p` 与 `pftclass`（`is_pft = .true.`）。
///
/// `LEAF_interception_pftwrap` 传 `p,.true.,ncd_p(i),ncw_p(i),bcw_p(i),htop_p(i)`
/// （`MOD_LeafInterception.F90:681-684`）；`LeafTemperature` 的 `colm2024_rain_capacity_for_fwet` 取
/// `ncd_p(ipft_index)`（`MOD_LeafTemperature.F90:1411-1415`），`LeafTemperaturePC` 同样（`:655-660`）。
/// patch 的 `colm2024` 为 `None`（方案 1）时 PFT 也是 `None`。
pub(crate) fn pft_colm2024(
    patch: Option<crate::Colm2024Canopy>,
    parameters: &PftParameters,
) -> Result<Option<crate::Colm2024Canopy>> {
    let Some(patch) = patch else {
        return Ok(None);
    };
    let [ncd, ncw, bcw] = parameters.crown_m.context(
        "DEF_Interception_scheme = 8 with DEF_USE_PFT/PC needs ncd_p/ncw_p/bcw_p in the PFT \
         constant restart",
    )?;
    Ok(Some(crate::Colm2024Canopy {
        canopy_top_m: parameters.canopy_top_m,
        needleleaf_crown_depth_m: ncd,
        needleleaf_crown_width_m: ncw,
        broadleaf_crown_width_m: bcw,
        vegetation_class: parameters.class,
        is_pft: true,
        land_cover: patch.land_cover,
    }))
}

impl PftParameters {
    /// `lai_p+sai_p > 1e-6` 的判据被五处共用，放在一起免得有一处写成 `>=`。
    fn has_canopy(leaf_area_index: f64, stem_area_index: f64) -> bool {
        leaf_area_index + stem_area_index > 1.0e-6
    }
}

/// 一个 PFT 的时间变量（`MOD_Vars_PFTimeVariables`，全部进 PFT 时间重启）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PftColumn {
    /// `tleaf_p`、`ldew_p`/`ldew_rain_p`/`ldew_snow_p` 与 PHS 的 `vegwp_p`。
    pub leaf: LeafTemperatureState,
    /// `fwet_snow_p`
    pub wet_snow_fraction: f64,
    /// `sigf_p`
    pub vegetation_free_fraction: f64,
    /// `tlai_p`/`tsai_p`：`LAI_readin` 每月覆盖。
    pub temporal_leaf_area_index: f64,
    pub temporal_stem_area_index: f64,
    /// `lai_p`/`sai_p`：步末按雪盖折算后的有效值。
    pub leaf_area_index: f64,
    pub stem_area_index: f64,
    /// `ssun_p`/`ssha_p`：`[band][rtyp]`。
    pub sunlit_absorption: [[f64; 2]; 2],
    pub shaded_absorption: [[f64; 2]; 2],
    /// `thermk_p`/`fshade_p`/`extkb_p`/`extkd_p`
    pub thermal_gap_fraction: f64,
    pub shade_fraction: f64,
    pub direct_extinction: f64,
    pub diffuse_extinction: f64,
    /// `tref_p`/`qref_p`/`rst_p`/`z0m_p`
    pub reference_temperature_k: f64,
    pub reference_humidity: f64,
    pub stomatal_resistance_s_m: f64,
    pub momentum_roughness_m: f64,
    /// `gs0sun_p`/`gs0sha_p`：PHS 的最大叶导度；PHS 关掉时上游不赋值。
    pub maximum_sunlit_leaf_conductance: f64,
    pub maximum_shaded_leaf_conductance: f64,
    /// `laisun_p`/`laisha_p`/`assim_p`/`respc_p`：本步冠层能量求解的结果。上游是 module 数组，
    /// `bgc_driver` 在 `CoLMMAIN` 之后读它们（维持呼吸、光合产物）；不进重启。
    pub sunlit_leaf_area_index: f64,
    pub shaded_leaf_area_index: f64,
    pub assimilation_mol_m2_s: f64,
    pub respiration_mol_m2_s: f64,
}

/// 一个 PFT patch 的全部子网格状态。
#[derive(Debug, Clone, PartialEq)]
pub struct PftPatch {
    pub parameters: Vec<PftParameters>,
    pub columns: Vec<PftColumn>,
    /// 土壤层数（`rootr`/`rootflux` 的长度）。
    pub layers: usize,
    /// `DEF_USE_PC`：冠层能量走 `LeafTemperaturePC`、反照率走 `ThreeDCanopy_wrap`。
    pub plant_community: bool,
    /// `DEF_PC_CROP_SPLIT`（缺省真）：PC 下作物 PFT（类 ≥ 15）改走一维 `twostream`/`LeafTemperature`。
    pub pc_crop_split: bool,
    /// `DEF_PC_RAD_1D`（缺省假）：PC 下短波辐射全部走一维 `twostream_mod`（保留 `pc` 光学与 `fshade`）。
    pub pc_rad_1d: bool,
}

impl PftPatch {
    pub fn new(
        parameters: Vec<PftParameters>,
        columns: Vec<PftColumn>,
        layers: usize,
    ) -> Result<Self> {
        ensure!(
            !parameters.is_empty() && parameters.len() == columns.len(),
            "a PFT patch needs one column per PFT and at least one PFT"
        );
        ensure!(
            parameters
                .iter()
                .all(|pft| pft.root_fraction.len() == layers),
            "every PFT root fraction must cover the {layers} soil layers"
        );
        Ok(Self {
            parameters,
            columns,
            layers,
            plant_community: false,
            pc_crop_split: true,
            pc_rad_1d: false,
        })
    }

    /// PC 交给三维冠层（`ThreeDCanopy_wrap`/`LeafTemperaturePC`）的自然 PFT 个数 `pn - ps + 1`。
    ///
    /// 上游从 `ps` 起找第一个作物 PFT（`DEF_PC_CROP_SPLIT .and. p >= 15`），三维段截在它之前
    /// （`MOD_3DCanopyRadiation.F90:110-127`、`MOD_Thermal.F90:1043-1052`）；作物之后再出现的
    /// 自然 PFT 两边都不算，所以这里要求作物 PFT 排在最后（`pftclass` 升序时恒成立）。
    pub fn plant_community_pfts(&self) -> Result<usize> {
        if !self.pc_crop_split {
            return Ok(self.parameters.len());
        }
        let natural = self
            .parameters
            .iter()
            .position(|pft| pft.class >= 15)
            .unwrap_or(self.parameters.len());
        ensure!(
            self.parameters[natural..].iter().all(|pft| pft.class >= 15),
            "a PC patch has a natural PFT after a crop PFT; upstream leaves it out of both canopy models"
        );
        Ok(natural)
    }

    pub fn fractions(&self) -> impl Iterator<Item = f64> + '_ {
        self.parameters.iter().map(|pft| pft.fraction)
    }

    /// `sum(x_p(ps:pe)*pftfrac(ps:pe))`，见 [`pft_sum`]。
    pub fn sum(&self, value: impl Fn(&PftColumn) -> f64) -> f64 {
        pft_sum(self.columns.iter().map(value).zip(self.fractions()))
    }
}

/// 一个 PFT 的 `CalcOzoneStress` 参数：`ivt = pftclass`，`DEF_OZONE_KO3`/`DEF_USE_OZONEDATA` 取 patch 的。
pub(crate) fn pft_ozone(
    patch: Option<crate::OzoneParameters>,
    parameters: &PftParameters,
) -> Option<crate::OzoneParameters> {
    patch.map(|ozone| crate::OzoneParameters {
        vegetation_type: parameters.class,
        evergreen: parameters.evergreen,
        leaf_longevity_years: parameters.leaf_longevity_years,
        ..ozone
    })
}

/// `sum(x_p*pftfrac)`：从 0 起、按 PFT 顺序的 FMA 链。
///
/// gfortran 把这个内在函数展开成 `val = .FMA(x_p(i), pftfrac(i), val)`，初值 0
/// —— 不是先求乘积数组再求和。第一项因此是 `x*frac` 的一次舍入（`FMA(x,f,0)`）。
pub fn pft_sum(terms: impl IntoIterator<Item = (f64, f64)>) -> f64 {
    terms
        .into_iter()
        .fold(0.0, |sum, (value, fraction)| value.contract(fraction, sum))
}

/// `gross_intr_*` 的 PFT 聚合：先在 `pftfrac` 上求和，**再**取 max
/// （`CoLMMAIN.F90:914-915` 在 `LEAF_interception_pftwrap` 返回之后才夹）。
///
/// 逐 PFT 先 `max(0, ·)` 再聚合（`MOD_LeafInterception.F90:532-533` 的 legacy 单柱输出）
/// 会提前截断负的 qintr：雪卸出时某个 PFT 的 qintr 可以为负，聚合后本应与其他 PFT 抵消，
/// 先夹就把这部分漏掉了。
pub(crate) fn pft_gross_sum(
    fluxes: &[CanopyInterceptionFluxes],
    fractions: impl Iterator<Item = f64>,
    select: fn(&CanopyInterceptionFluxes) -> f64,
) -> f64 {
    pft_sum(fluxes.iter().map(select).zip(fractions)).max(0.0)
}

/// `LEAF_interception_pftwrap`（`MOD_LeafInterception.F90:629-727`）。
///
/// 逐 PFT 用自己的 `chil_p`/`lai_p`/`sai_p`/`tleaf_p` 跑一次 CoLM2014 截留，
/// 地面降水按 `pftfrac` 聚合，patch 的冠层水量取三个 `ldew*_p` 的聚合。
/// 返回 patch 级通量与逐 PFT 通量（叶温要 `qintr_rain_p`/`qintr_snow_p`）。
pub(crate) fn intercept_pfts(
    template: CanopyInterceptionInput,
    patch: &mut PftPatch,
    patch_water: &mut CanopyWater,
) -> Result<(CanopyInterceptionFluxes, Vec<CanopyInterceptionFluxes>)> {
    let mut fluxes = Vec::with_capacity(patch.columns.len());
    for (parameters, column) in patch.parameters.iter().zip(patch.columns.iter_mut()) {
        fluxes.push(crate::intercept_canopy(
            CanopyInterceptionInput {
                leaf_angle_distribution: parameters.optics.chil,
                vegetation_free_fraction: column.vegetation_free_fraction,
                leaf_area_index: column.leaf_area_index,
                stem_area_index: column.stem_area_index,
                leaf_temperature_k: column.leaf.leaf_temperature_k,
                colm2024: pft_colm2024(template.colm2024, parameters)?,
                ..template
            },
            &mut column.leaf.canopy_water,
        )?);
    }
    // `:699-718`：地面雨雪与 `qintr*` 都是 `FMA(x_i, pftfrac(i), tmp)` 的链。
    let sum = |select: fn(&CanopyInterceptionFluxes) -> f64| {
        pft_sum(fluxes.iter().map(select).zip(patch.fractions()))
    };
    let aggregate = CanopyInterceptionFluxes {
        ground_rain_kg_m2_s: sum(|f| f.ground_rain_kg_m2_s),
        ground_snow_kg_m2_s: sum(|f| f.ground_snow_kg_m2_s),
        retained_kg_m2_s: sum(|f| f.retained_kg_m2_s),
        retained_rain_kg_m2_s: sum(|f| f.retained_rain_kg_m2_s),
        retained_snow_kg_m2_s: sum(|f| f.retained_snow_kg_m2_s),
        released_rain_kg_m2_s: sum(|f| f.released_rain_kg_m2_s),
        released_snow_kg_m2_s: sum(|f| f.released_snow_kg_m2_s),
        // `CoLMMAIN.F90:914-915`：gross 在 pftfrac 聚合之后才取 max，不能逐 PFT 先夹。
        gross_rain_kg_m2_s: pft_gross_sum(&fluxes, patch.fractions(), |f| f.gross_rain_kg_m2_s),
        gross_snow_kg_m2_s: pft_gross_sum(&fluxes, patch.fractions(), |f| f.gross_snow_kg_m2_s),
    };
    *patch_water = CanopyWater {
        total_mm: patch.sum(|column| column.leaf.canopy_water.total_mm),
        rain_mm: patch.sum(|column| column.leaf.canopy_water.rain_mm),
        snow_mm: patch.sum(|column| column.leaf.canopy_water.snow_mm),
    };
    Ok((aggregate, fluxes))
}

/// `netsolar` 的 PFT 前半段（`MOD_NetSolar.F90:145-170`）。
///
/// 无冠层 PFT 的 `ssun_p`/`ssha_p` 清零（**持久**：这是 module 变量，会进重启），
/// 再把 patch 的 `ssun`/`ssha` 换成聚合值 —— 之后的 patch 级 `sabvsun`/`sabvsha`
/// 就是按它算的。
pub(crate) fn aggregate_pft_absorption(patch: &mut PftPatch, radiation: &mut ColdStartRadiation) {
    for column in &mut patch.columns {
        if !PftParameters::has_canopy(column.leaf_area_index, column.stem_area_index) {
            column.sunlit_absorption = [[0.0; 2]; 2];
            column.shaded_absorption = [[0.0; 2]; 2];
        }
    }
    radiation.sunlit_absorption = std::array::from_fn(|band| {
        std::array::from_fn(|kind| patch.sum(|column| column.sunlit_absorption[band][kind]))
    });
    radiation.shaded_absorption = std::array::from_fn(|band| {
        std::array::from_fn(|kind| patch.sum(|column| column.shaded_absorption[band][kind]))
    });
}

/// 一个 PFT 的冠层短波（`parsun_p`/`parsha_p`/`sabvsun_p`/`sabvsha_p`）。
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PftShortwave {
    pub par_sunlit_w_m2: f64,
    pub par_shaded_w_m2: f64,
    pub sunlit_absorbed_w_m2: f64,
    pub shaded_absorbed_w_m2: f64,
}

/// `netsolar` 的 PFT 后半段（`:188-196`）：与 patch 级同一组式子，只是系数换成
/// `ssun_p`/`ssha_p`；无太阳或非陆面时保持入口处的 0。
pub(crate) fn pft_shortwave(
    patch: &PftPatch,
    forcing: crate::ShortwaveForcing,
    patch_type: i32,
) -> Vec<PftShortwave> {
    patch
        .columns
        .iter()
        .map(|column| {
            if forcing.total() > 0.0 && patch_type < 4 {
                PftShortwave {
                    par_sunlit_w_m2: crate::net_solar::visible_absorption(
                        forcing,
                        column.sunlit_absorption,
                    ),
                    par_shaded_w_m2: crate::net_solar::visible_absorption(
                        forcing,
                        column.shaded_absorption,
                    ),
                    sunlit_absorbed_w_m2: crate::net_solar::absorption(
                        forcing,
                        column.sunlit_absorption,
                    ),
                    shaded_absorbed_w_m2: crate::net_solar::absorption(
                        forcing,
                        column.shaded_absorption,
                    ),
                }
            } else {
                PftShortwave::default()
            }
        })
        .collect()
}

/// `snowfraction_pftwrap` 的结果（`MOD_SnowFraction.F90:80-161`）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PftSnowFraction {
    /// `wt`：`sum(wt_i*pftfrac)`。
    pub vegetation_snow_fraction: f64,
    /// `sigf`：`sum(sigf_p*pftfrac)`。
    pub vegetation_free_fraction: f64,
    /// `fsno`：patch 级，与 PFT 无关。
    pub ground_snow_fraction: f64,
}

/// `snowfraction_pftwrap`：逐 PFT 的 `sigf_p` 写回列，返回 patch 聚合。
pub fn pft_snow_fraction(
    patch: &mut PftPatch,
    soil_roughness_m: f64,
    snow_water_equivalent_mm: f64,
    snow_depth_m: f64,
    cover_exponent: f64,
    vegetation_snow: bool,
) -> Result<PftSnowFraction> {
    let mut vegetation_snow_fraction = 0.0;
    let mut ground_snow_fraction = 0.0;
    for (parameters, column) in patch.parameters.iter().zip(patch.columns.iter_mut()) {
        // 同一个 `snowfraction` 式子，只是粗糙度换成 `z0m_p`；`fsno` 与 PFT 无关，
        // 每次都是同一个值。
        let fraction = crate::snow::snow_fraction(
            column.temporal_leaf_area_index,
            column.temporal_stem_area_index,
            column.momentum_roughness_m,
            soil_roughness_m,
            snow_water_equivalent_mm,
            snow_depth_m,
            cover_exponent,
        )?;
        ground_snow_fraction = fraction.ground_snow_fraction;
        let mut buried = fraction.vegetation_snow_fraction;
        column.vegetation_free_fraction = fraction.vegetation_free_fraction;
        // `:139-146`：`DEF_VEG_SNOW` 下树木（1..=8）按冠层上下界算埋没比例。
        if vegetation_snow
            && PftParameters::has_canopy(
                column.temporal_leaf_area_index,
                column.temporal_stem_area_index,
            )
            && (1..=8).contains(&parameters.class)
        {
            buried = ((snow_depth_m - parameters.canopy_bottom_m).max(0.0)
                / (parameters.canopy_top_m - parameters.canopy_bottom_m))
                .min(1.0);
            column.vegetation_free_fraction = 1.0 - buried;
        }
        // `:148`：`wt_tmp = FMA(wt, pftfrac(i), wt_tmp)`。
        vegetation_snow_fraction = buried.contract(parameters.fraction, vegetation_snow_fraction);
    }
    Ok(PftSnowFraction {
        vegetation_snow_fraction,
        vegetation_free_fraction: patch.sum(|column| column.vegetation_free_fraction),
        ground_snow_fraction,
    })
}

/// `twostream_wrap` 的聚合（`MOD_Albedo.F90:1242-1266`），外加 `albland` 随后按聚合
/// 透射率重算的 `ssoi`/`ssno`。
///
/// `ground` 为 `None` 时是高光谱调用方：它们自己保留逐波长的地面吸收。
/// 返回值的 `thermal_gap_fraction` 是**冷启动**的约定（叶面积足够时为 `spval`），
/// 运行期调用方要换成上一步的 patch 值。
pub fn aggregate_pft_radiation(
    states: &[ColdStartRadiation],
    fraction: &[f64],
    leaf_stem_area: f64,
    ground: Option<&ColdStartGroundAlbedo>,
) -> Result<ColdStartRadiation> {
    ensure!(
        !states.is_empty() && states.len() == fraction.len(),
        "PFT radiation states and fractions must be nonempty and have matching lengths"
    );
    let aggregate = |select: fn(&ColdStartRadiation) -> [[f64; 2]; 2]| {
        std::array::from_fn(|band| {
            std::array::from_fn(|radiation_type| {
                states
                    .iter()
                    .zip(fraction)
                    .map(|(state, fraction)| select(state)[band][radiation_type] * fraction)
                    .sum()
            })
        })
    };
    // Original twostream_wrap uses stored-order FMA for its broadband sums.
    let absorption = |select: fn(&ColdStartRadiation) -> [[f64; 2]; 2]| {
        std::array::from_fn(|band| {
            std::array::from_fn(|radiation_type| {
                pft_sum(
                    states
                        .iter()
                        .map(|state| select(state)[band][radiation_type])
                        .zip(fraction.iter().copied()),
                )
            })
        })
    };
    let transmission =
        states
            .iter()
            .zip(fraction)
            .try_fold([[0.0; 3]; 2], |mut sum, (state, &weight)| {
                let transmission = state.transmission?;
                for band in 0..2 {
                    for beam in 0..3 {
                        sum[band][beam] =
                            transmission[band][beam].contract(weight, sum[band][beam]);
                    }
                }
                Some(sum)
            });
    // albland derives ssoi/ssno only after twostream_wrap has summed tran.
    // Spectral callers retain their wavelength-resolved absorption instead.
    let (soil_absorption, snow_absorption) = if let Some(ground) = ground {
        ground.absorption(transmission.ok_or_else(|| {
            anyhow::anyhow!(
                "broadband PFT ground absorption requires canopy transmission for every PFT"
            )
        })?)
    } else {
        (
            aggregate(|state| state.soil_absorption),
            aggregate(|state| state.snow_absorption),
        )
    };
    Ok(ColdStartRadiation {
        albedo: if ground.is_some() {
            absorption(|state| state.albedo)
        } else {
            aggregate(|state| state.albedo)
        },
        transmission,
        sunlit_absorption: absorption(|state| state.sunlit_absorption),
        shaded_absorption: absorption(|state| state.shaded_absorption),
        soil_absorption,
        snow_absorption,
        snow_age: states[0].snow_age,
        // `albland` leaves this common field untouched for leafy PFT patches;
        // only the PFT-vector thermal gap is a live initial state.
        thermal_gap_fraction: if leaf_stem_area <= 1.0e-6 {
            1.0
        } else {
            MISSING
        },
        direct_extinction: 1.0,
        diffuse_extinction: 0.718,
    })
}

/// `albland` 在 PFT patch 上的冠层部分：逐 PFT `twostream_mod`（无冠层时取地面值），
/// 再由 [`aggregate_pft_radiation`] 聚合成 patch 的 `alb`/`ssun`/`ssha`/`ssoi`/`ssno`。
///
/// `radiation` 进来时是**上一步**的 patch 光学（只用它的 `thermk`），出去时是本步的。
pub(crate) fn pft_canopy_radiation(
    patch: &mut PftPatch,
    ground: ColdStartGroundAlbedo,
    cosine_zenith: f64,
    patch_leaf_stem_area: f64,
    vegetation_snow: bool,
    radiation: &mut ColdStartRadiation,
) -> Result<()> {
    if patch.plant_community {
        return pc_canopy_radiation(
            patch,
            ground,
            cosine_zenith,
            patch_leaf_stem_area,
            vegetation_snow,
            radiation,
        );
    }
    let mut states = Vec::with_capacity(patch.columns.len());
    for (parameters, column) in patch.parameters.iter().zip(patch.columns.iter_mut()) {
        states.push(pft_two_stream(
            parameters,
            column,
            ground,
            cosine_zenith,
            vegetation_snow,
        )?);
    }
    let fractions = patch.fractions().collect::<Vec<_>>();
    let previous_thermal_gap_fraction = radiation.thermal_gap_fraction;
    *radiation = aggregate_pft_radiation(&states, &fractions, patch_leaf_stem_area, Some(&ground))?;
    // patch 的 `thermk` 只在 `lai+sai <= 1e-6` 时被 `albland` 置 1，其余时候原样保留。
    if patch_leaf_stem_area > 1.0e-6 {
        radiation.thermal_gap_fraction = previous_thermal_gap_fraction;
    }
    Ok(())
}

/// `twostream_wrap` 里单个 PFT 的 `twostream_mod`（无冠层时取地面值），结果写回该 PFT 的列。
fn pft_two_stream(
    parameters: &PftParameters,
    column: &mut PftColumn,
    ground: ColdStartGroundAlbedo,
    cosine_zenith: f64,
    vegetation_snow: bool,
) -> Result<ColdStartRadiation> {
    let state = broadband_radiation_from_ground_using(
        0,
        ground,
        parameters.optics,
        column.leaf_area_index,
        column.stem_area_index,
        column.wet_snow_fraction,
        cosine_zenith,
        true,
        vegetation_snow,
        TwoStreamKind::Pft,
        // 无冠层时 `albland` 入口已把它置 1（`:254`），`broadband_…` 自己会处理。
        column.thermal_gap_fraction,
    )?;
    column.sunlit_absorption = state.sunlit_absorption;
    column.shaded_absorption = state.shaded_absorption;
    column.thermal_gap_fraction = state.thermal_gap_fraction;
    column.direct_extinction = state.direct_extinction;
    column.diffuse_extinction = state.diffuse_extinction;
    Ok(state)
}

/// PC 的 `albland`（`MOD_Albedo.F90:432-440`）：`ThreeDCanopy_wrap` 解自然 PFT，随后照旧调
/// `twostream_wrap` —— 自然 PFT 在里面 `CYCLE`、`albv_p`/`tran_p` 取三维结果，再按 `pftfrac`
/// 做一遍 FMA 聚合，所以 patch 的 `alb`/`tran` 与三维原值差在这一步的舍入上。
fn pc_canopy_radiation(
    patch: &mut PftPatch,
    ground: ColdStartGroundAlbedo,
    cosine_zenith: f64,
    patch_leaf_stem_area: f64,
    vegetation_snow: bool,
    radiation: &mut ColdStartRadiation,
) -> Result<()> {
    // `DEF_PC_CROP_SPLIT`：三维只解前 `natural` 个自然 PFT（`fcover` 也只在它们之间归一），
    // 作物 PFT 在 `twostream_wrap` 里逐个 `twostream_mod`；没有自然 PFT 时 `ThreeDCanopy_wrap`
    // 直接返回，自然段为空，`albv`/`tran` 不被任何 PFT 读到。
    let natural = patch.plant_community_pfts()?;
    let inputs: Vec<crate::PcPftInput> = patch.parameters[..natural]
        .iter()
        .zip(&patch.columns[..natural])
        .map(|(parameters, column)| crate::PcPftInput {
            canopy_layer: parameters.canopy_layer,
            fraction: parameters.fraction,
            canopy_top_m: parameters.canopy_top_m,
            canopy_bottom_m: parameters.canopy_bottom_m,
            crown_aspect_ratio: parameters.crown_aspect_ratio,
            optics: parameters.optics,
            lai: column.leaf_area_index,
            sai: column.stem_area_index,
            wet_snow_fraction: column.wet_snow_fraction,
        })
        .collect();
    let natural_fractions = || patch.parameters[..natural].iter().map(|pft| pft.fraction);
    let total = natural_fractions().fold(0.0, |sum, value| value + sum);
    let fcover: Vec<f64> = natural_fractions().map(|value| value / total).collect();
    let mut states = Vec::with_capacity(patch.columns.len());
    if natural > 0 {
        let three_d = crate::pc_radiation::three_d_canopy_wrap(
            &inputs,
            &fcover,
            cosine_zenith,
            ground.ground,
            vegetation_snow,
        );
        if patch.pc_rad_1d {
            for (i, pft) in three_d.pft.iter().enumerate() {
                let column = &mut patch.columns[i];
                column.shade_fraction = pft.shade_fraction;
                states.push(pft_two_stream(
                    &patch.parameters[i],
                    column,
                    ground,
                    cosine_zenith,
                    vegetation_snow,
                )?);
                // twostream_wrap skips twostream_mod for bare PFTs.
                if !PftParameters::has_canopy(column.leaf_area_index, column.stem_area_index) {
                    column.direct_extinction = pft.direct_extinction;
                    column.diffuse_extinction = pft.diffuse_extinction;
                }
            }
        } else {
            for (column, pft) in patch.columns[..natural].iter_mut().zip(&three_d.pft) {
                column.sunlit_absorption = pft.sunlit_absorption;
                column.shaded_absorption = pft.shaded_absorption;
                column.thermal_gap_fraction = pft.thermal_gap_fraction;
                column.shade_fraction = pft.shade_fraction;
                column.direct_extinction = pft.direct_extinction;
                column.diffuse_extinction = pft.diffuse_extinction;
                states.push(ColdStartRadiation {
                    albedo: three_d.albedo,
                    sunlit_absorption: pft.sunlit_absorption,
                    shaded_absorption: pft.shaded_absorption,
                    soil_absorption: [[0.0; 2]; 2],
                    snow_absorption: [[0.0; 2]; 2],
                    transmission: Some(three_d.transmission),
                    snow_age: ground.snow_age,
                    thermal_gap_fraction: pft.thermal_gap_fraction,
                    direct_extinction: pft.direct_extinction,
                    diffuse_extinction: pft.diffuse_extinction,
                });
            }
        }
    }
    for (parameters, column) in patch.parameters[natural..]
        .iter()
        .zip(patch.columns[natural..].iter_mut())
    {
        states.push(pft_two_stream(
            parameters,
            column,
            ground,
            cosine_zenith,
            vegetation_snow,
        )?);
    }
    let fractions = patch.fractions().collect::<Vec<_>>();
    let previous_thermal_gap_fraction = radiation.thermal_gap_fraction;
    *radiation = aggregate_pft_radiation(&states, &fractions, patch_leaf_stem_area, Some(&ground))?;
    if patch_leaf_stem_area > 1.0e-6 {
        radiation.thermal_gap_fraction = previous_thermal_gap_fraction;
    }
    Ok(())
}

/// `albland` 夜间提前返回之前对 PFT 量做的默认化（`MOD_Albedo.F90:247-257`）。
pub(crate) fn reset_pft_radiation(patch: &mut PftPatch) {
    for column in &mut patch.columns {
        column.sunlit_absorption = [[0.0; 2]; 2];
        column.shaded_absorption = [[0.0; 2]; 2];
        if !PftParameters::has_canopy(column.leaf_area_index, column.stem_area_index) {
            column.thermal_gap_fraction = 1.0;
        }
        column.direct_extinction = 1.0;
        column.diffuse_extinction = 0.718;
    }
}

/// PFT 冠层能量循环的 patch 级输入：地面边界与前置 `GroundFluxes` 在所有 PFT 间共用。
pub(crate) struct PftCanopyContext<'a> {
    pub(crate) input: crate::StandardLctEnergyInput<'a>,
    pub(crate) precipitation_temperature_k: f64,
    pub(crate) soil_surface_resistance_s_m: f64,
    pub(crate) ground_flux: crate::GroundFluxInput,
    pub(crate) preliminary_ground_flux: crate::GroundFluxState,
    pub(crate) shortwave: &'a [PftShortwave],
    pub(crate) interception: &'a [CanopyInterceptionFluxes],
}

/// 一个 PFT 的冠层结果里被 `THERMAL` 聚合的那一组（`MOD_Thermal.F90:1154-1214`）。
#[derive(Debug, Clone, Default)]
struct PftLeafRecord {
    laisun: f64,
    laisha: f64,
    rst: f64,
    assim: f64,
    respc: f64,
    fsenl: f64,
    fevpl: f64,
    etr: f64,
    dlrad: f64,
    ulrad: f64,
    taux: f64,
    tauy: f64,
    fseng: f64,
    fseng_soil: f64,
    fseng_snow: f64,
    fevpg: f64,
    fevpg_soil: f64,
    fevpg_snow: f64,
    cgrnd: f64,
    cgrndl: f64,
    cgrnds: f64,
    zol: f64,
    rib: f64,
    ustar: f64,
    qstar: f64,
    tstar: f64,
    fm: f64,
    fh: f64,
    fq: f64,
    rstfacsun: f64,
    rstfacsha: f64,
    gssun: f64,
    gssha: f64,
    assimsun: f64,
    etrsun: f64,
    assimsha: f64,
    etrsha: f64,
    hprl: f64,
    dheatl: f64,
    /// `canopy_smelt_mass_p_local`/`canopy_frzc_mass_p_local`（mm）。
    canopy_melt_mass_mm: f64,
    /// `raw_trc_p`（`MOD_Thermal.F90:982/994/1145`）。
    raw: f64,
    canopy_freeze_mass_mm: f64,
    rootr: Vec<f64>,
    rootflux: Vec<f64>,
}

/// `THERMAL` 的 PFT 段（`MOD_Thermal.F90:790-1232`，不含 PC）。
///
/// 逐 PFT：有冠层时 `eroot` + `fsun` + `LeafTemperature`（参数换成本 PFT 的），
/// 无冠层时取前置 `GroundFluxes` 的结果（同一组实参，所以同一组值）。
/// 之后按 `pftfrac` 聚合成 patch 级的 [`crate::LeafTemperatureOutput`] 与
/// [`crate::RootUptakeState`]，patch 的 `tleaf`/`ldew*`/`vegwp` 写回 `patch_leaf`。
pub(crate) fn pft_canopy_energy(
    context: PftCanopyContext<'_>,
    patch: &mut PftPatch,
    patch_leaf: &mut LeafTemperatureState,
) -> Result<(crate::LeafTemperatureOutput, crate::RootUptakeState)> {
    let input = context.input;
    let forcing = input.forcing;
    let plant_hydraulics = input.leaf_temperature.plant_hydraulics;
    let layers = patch.layers;
    let preliminary = context.preliminary_ground_flux;
    let ground = context.ground_flux;
    let patch_is_pc = patch.plant_community;
    // `:830-840`：不分冠层雪时，按 patch 叶温把各 PFT 的冠层水整体划成雨或雪。
    if !input.leaf_temperature.options.vegetation_snow {
        let warm = patch_leaf.leaf_temperature_k > crate::FREEZING_K;
        for column in &mut patch.columns {
            let water = &mut column.leaf.canopy_water;
            (water.rain_mm, water.snow_mm) = if warm {
                (water.total_mm, 0.0)
            } else {
                (0.0, water.total_mm)
            };
        }
    }
    // patch 的 `forc_ozone` 是逐 PFT 调用共用的同一个 `intent(inout)` 标量：先抄进各 PFT 的状态，
    // 调用过 `CalcOzoneStress` 的那一份再写回 patch（`DEF_USE_OZONEDATA` 关掉时就是 100）。
    let mut ozone_concentration = patch_leaf.ozone.map(|ozone| ozone.concentration_ppbv);
    if let Some(concentration) = ozone_concentration {
        for column in &mut patch.columns {
            if let Some(ozone) = column.leaf.ozone.as_mut() {
                ozone.concentration_ppbv = concentration;
            }
        }
    }
    let mut records = Vec::with_capacity(patch.columns.len());
    // PC：前 `natural` 个自然 PFT 由 `LeafTemperaturePC` 一次解完；`DEF_PC_CROP_SPLIT` 时其后的
    // 作物 PFT 照 PFT 路径逐个 `LeafTemperature`（`MOD_Thermal.F90:938`）。上游先跑一维再跑 PC，
    // 两段只写各自 PFT 的状态，次序不影响结果；记录按 PFT 次序排好再聚合。
    let natural = if patch_is_pc {
        patch.plant_community_pfts()?
    } else {
        0
    };
    if patch_is_pc && natural > 0 {
        records = pc_records(&context, patch, natural)?;
        if let Some(ozone) = patch.columns[0].leaf.ozone {
            ozone_concentration = Some(ozone.concentration_ppbv);
        }
    }
    for (index, (parameters, column)) in patch
        .parameters
        .iter()
        .zip(patch.columns.iter_mut())
        .enumerate()
        .filter(|(index, _)| !patch_is_pc || *index >= natural)
    {
        if !has_canopy(column.leaf_area_index, column.stem_area_index) {
            // `:876-887` 与 `:1004-1031`。
            column.leaf.canopy_water = CanopyWater {
                total_mm: 0.0,
                rain_mm: 0.0,
                snow_mm: 0.0,
            };
            column.wet_snow_fraction = 0.0;
            column.leaf.leaf_temperature_k = forcing.air_temperature_k;
            column.stomatal_resistance_s_m = 2.0e4;
            column.reference_temperature_k = preliminary.reference_temperature_k;
            column.reference_humidity = preliminary.reference_humidity;
            column.momentum_roughness_m = preliminary.momentum_roughness_m;
            if let Some(state) = column.leaf.plant_hydraulics.as_mut() {
                state.vegetation_water_potential_mm =
                    [BARE_PFT_WATER_POTENTIAL_MM; crate::VEGETATION_SEGMENTS];
            }
            records.push(bare_record(&context, layers));
            continue;
        }
        let root = crate::standard_lct_step::root_uptake_input(
            input,
            &parameters.root_fraction,
            Some(index),
        )?;
        let shortwave = context.shortwave[index];
        let interception = context.interception[index];
        let template = crate::LeafTemperatureInput {
            leaf_area_index: column.leaf_area_index,
            stem_area_index: column.stem_area_index,
            canopy_top_height_m: parameters.canopy_top_m,
            inverse_sqrt_leaf_dimension_m_neg_half: parameters
                .inverse_sqrt_leaf_dimension_m_neg_half,
            biochemistry: parameters.biochemistry,
            wue_lambda: parameters.wue_lambda,
            plant_hydraulics: plant_hydraulics.map(|shared| crate::LeafPlantHydraulicInput {
                root_fraction: &parameters.root_fraction,
                maximum_sunlit_leaf_hydraulic_conductance: parameters
                    .plant_hydraulic_traits
                    .maximum_sunlit_leaf_conductance,
                maximum_shaded_leaf_hydraulic_conductance: parameters
                    .plant_hydraulic_traits
                    .maximum_shaded_leaf_conductance,
                maximum_xylem_hydraulic_conductance: parameters
                    .plant_hydraulic_traits
                    .maximum_xylem_conductance,
                maximum_root_hydraulic_conductance: parameters
                    .plant_hydraulic_traits
                    .maximum_root_conductance,
                sunlit_leaf_psi50_mm: parameters.plant_hydraulic_traits.sunlit_leaf_psi50_mm,
                shaded_leaf_psi50_mm: parameters.plant_hydraulic_traits.shaded_leaf_psi50_mm,
                xylem_psi50_mm: parameters.plant_hydraulic_traits.xylem_psi50_mm,
                root_psi50_mm: parameters.plant_hydraulic_traits.root_psi50_mm,
                vulnerability_shape: parameters.plant_hydraulic_traits.vulnerability_shape,
                ..shared
            }),
            ozone: pft_ozone(input.leaf_temperature.ozone, parameters),
            colm2024: pft_colm2024(input.leaf_temperature.colm2024, parameters)?,
            ..input.leaf_temperature
        };
        let leaf_input = crate::standard_lct_step::leaf_input(
            template,
            forcing,
            crate::standard_lct_step::CanopyDrive {
                direct_extinction: column.direct_extinction,
                diffuse_extinction: column.diffuse_extinction,
                thermal_gap_fraction: column.thermal_gap_fraction,
                par_sunlit_w_m2: shortwave.par_sunlit_w_m2,
                par_shaded_w_m2: shortwave.par_shaded_w_m2,
                sunlit_absorbed_w_m2: shortwave.sunlit_absorbed_w_m2,
                shaded_absorbed_w_m2: shortwave.shaded_absorbed_w_m2,
                retained_rain_kg_m2_s: interception.retained_rain_kg_m2_s,
                retained_snow_kg_m2_s: interception.retained_snow_kg_m2_s,
            },
            root.soil_water_stress,
            root.maximum_transpiration_mm_s,
            context.precipitation_temperature_k,
            context.soil_surface_resistance_s_m,
            ground,
            preliminary,
        );
        let output = crate::leaf_temperature(leaf_input, &mut column.leaf)?;
        if let Some(ozone) = column.leaf.ozone {
            ozone_concentration = Some(ozone.concentration_ppbv);
        }
        column.wet_snow_fraction = output.wet_snow_fraction;
        column.reference_temperature_k = output.air_temperature_2m_k;
        column.reference_humidity = output.air_specific_humidity_2m;
        column.stomatal_resistance_s_m = output.canopy_stomatal_resistance_s_m;
        column.momentum_roughness_m = output.momentum_roughness_m;
        if let Some(value) = output.maximum_sunlit_leaf_conductance_umol_m2_s {
            column.maximum_sunlit_leaf_conductance = value;
        }
        if let Some(value) = output.maximum_shaded_leaf_conductance_umol_m2_s {
            column.maximum_shaded_leaf_conductance = value;
        }
        records.push(PftLeafRecord {
            laisun: output.sunlit_leaf_area_index,
            laisha: output.shaded_leaf_area_index,
            rst: output.canopy_stomatal_resistance_s_m,
            assim: output.assimilation_mol_m2_s,
            respc: output.respiration_mol_m2_s,
            fsenl: output.leaf_sensible_heat_w_m2,
            fevpl: output.leaf_evaporation_kg_m2_s,
            etr: output.transpiration_kg_m2_s,
            dlrad: output.downward_longwave_w_m2,
            ulrad: output.upward_longwave_w_m2,
            taux: output.eastward_stress_kg_m_s2,
            tauy: output.northward_stress_kg_m_s2,
            fseng: output.ground_sensible_heat_w_m2,
            fseng_soil: output.soil_sensible_heat_w_m2,
            fseng_snow: output.snow_sensible_heat_w_m2,
            fevpg: output.ground_evaporation_kg_m2_s,
            fevpg_soil: output.soil_evaporation_kg_m2_s,
            fevpg_snow: output.snow_evaporation_kg_m2_s,
            cgrnd: output.ground_flux_temperature_slope_w_m2_k,
            cgrndl: output.ground_latent_temperature_slope_kg_m2_s_k,
            cgrnds: output.ground_sensible_temperature_slope_w_m2_k,
            zol: output.zol,
            rib: output.bulk_richardson,
            ustar: output.friction_velocity_m_s,
            qstar: output.humidity_scale,
            tstar: output.temperature_scale_k,
            fm: output.momentum_similarity,
            fh: output.heat_similarity,
            fq: output.moisture_similarity,
            rstfacsun: output.sunlit_soil_water_stress,
            rstfacsha: output.shaded_soil_water_stress,
            gssun: output.sunlit_stomatal_conductance_mol_m2_s,
            gssha: output.shaded_stomatal_conductance_mol_m2_s,
            assimsun: output.sunlit_assimilation_mol_m2_s,
            etrsun: output.sunlit_transpiration_kg_m2_s,
            assimsha: output.shaded_assimilation_mol_m2_s,
            etrsha: output.shaded_transpiration_kg_m2_s,
            hprl: output.precipitation_heat_w_m2,
            dheatl: output.canopy_heat_storage_w_m2,
            canopy_melt_mass_mm: output.canopy_melt_mass_mm,
            canopy_freeze_mass_mm: output.canopy_freeze_mass_mm,
            raw: output.reference_to_canopy_moisture_resistance_s_m,
            rootr: root.layer_fraction,
            rootflux: if output.root_flux_kg_m2_s.is_empty() {
                vec![0.0; layers]
            } else {
                output.root_flux_kg_m2_s
            },
        });
    }

    for (column, record) in patch.columns.iter_mut().zip(&records) {
        column.sunlit_leaf_area_index = record.laisun;
        column.shaded_leaf_area_index = record.laisha;
        column.assimilation_mol_m2_s = record.assim;
        column.respiration_mol_m2_s = record.respc;
    }
    let fractions = patch.fractions().collect::<Vec<_>>();
    let sum = |select: fn(&PftLeafRecord) -> f64| {
        pft_sum(records.iter().map(select).zip(fractions.iter().copied()))
    };
    let etr = sum(|r| r.etr);
    // `:1216-1232`：`abs(etr) > 0` 才聚合；否则保持 THERMAL 入口（`:558-559`）清成的 0。
    // `rootr` 那条是 `FMA(rootr_p*etr_p, pftfrac, acc) / etr`（乘积先舍入）；
    // PHS 打开时聚合的是 `rootflux`，`rootr` 整步停在 0。
    let mut root_fraction = vec![0.0; layers];
    let mut root_flux = vec![0.0; layers];
    if etr.abs() > 0.0 {
        if plant_hydraulics.is_some() {
            for (layer, flux) in root_flux.iter_mut().enumerate() {
                *flux = pft_sum(
                    records
                        .iter()
                        .map(|r| r.rootflux[layer])
                        .zip(fractions.iter().copied()),
                );
            }
        } else {
            for (layer, fraction) in root_fraction.iter_mut().enumerate() {
                *fraction = pft_sum(
                    records
                        .iter()
                        .map(|r| r.rootr[layer] * r.etr)
                        .zip(fractions.iter().copied()),
                ) / etr;
            }
        }
    }

    *patch_leaf = LeafTemperatureState {
        leaf_temperature_k: patch.sum(|column| column.leaf.leaf_temperature_k),
        canopy_water: CanopyWater {
            total_mm: patch.sum(|column| column.leaf.canopy_water.total_mm),
            rain_mm: patch.sum(|column| column.leaf.canopy_water.rain_mm),
            snow_mm: patch.sum(|column| column.leaf.canopy_water.snow_mm),
        },
        plant_hydraulics: patch_leaf
            .plant_hydraulics
            .map(|_| crate::PlantHydraulicState {
                vegetation_water_potential_mm: std::array::from_fn(|node| {
                    patch.sum(|column| {
                        column
                            .leaf
                            .plant_hydraulics
                            .map_or(MISSING, |state| state.vegetation_water_potential_mm[node])
                    })
                }),
            }),
        // `MOD_Thermal.F90:1204-1207`：patch 的 `o3uptakesun/sha = sum(o3uptake*_p*pftfrac)`（同一条
        // FMA 链）；patch 的 `lai_old`/`o3coef*` 在 PFT 模式下没人碰，保持重启值。
        ozone: patch_leaf.ozone.map(|ozone| crate::OzoneState {
            sunlit_uptake_mmol_m2: patch.sum(|column| {
                column
                    .leaf
                    .ozone
                    .map_or(MISSING, |state| state.sunlit_uptake_mmol_m2)
            }),
            shaded_uptake_mmol_m2: patch.sum(|column| {
                column
                    .leaf
                    .ozone
                    .map_or(MISSING, |state| state.shaded_uptake_mmol_m2)
            }),
            concentration_ppbv: ozone_concentration.unwrap_or(ozone.concentration_ppbv),
            ..ozone
        }),
    };
    let output = crate::LeafTemperatureOutput {
        wet_snow_fraction: patch.sum(|column| column.wet_snow_fraction),
        // `MOD_Thermal.F90:1201-1202`：`sum(canopy_*_mass_p*pftfrac)`。
        canopy_melt_mass_mm: sum(|r| r.canopy_melt_mass_mm),
        canopy_freeze_mass_mm: sum(|r| r.canopy_freeze_mass_mm),
        eastward_stress_kg_m_s2: sum(|r| r.taux),
        northward_stress_kg_m_s2: sum(|r| r.tauy),
        ground_sensible_heat_w_m2: sum(|r| r.fseng),
        soil_sensible_heat_w_m2: sum(|r| r.fseng_soil),
        snow_sensible_heat_w_m2: sum(|r| r.fseng_snow),
        ground_evaporation_kg_m2_s: sum(|r| r.fevpg),
        soil_evaporation_kg_m2_s: sum(|r| r.fevpg_soil),
        snow_evaporation_kg_m2_s: sum(|r| r.fevpg_snow),
        ground_flux_temperature_slope_w_m2_k: sum(|r| r.cgrnd),
        ground_sensible_temperature_slope_w_m2_k: sum(|r| r.cgrnds),
        ground_latent_temperature_slope_kg_m2_s_k: sum(|r| r.cgrndl),
        air_temperature_2m_k: patch.sum(|column| column.reference_temperature_k),
        air_specific_humidity_2m: patch.sum(|column| column.reference_humidity),
        canopy_stomatal_resistance_s_m: sum(|r| r.rst),
        ground_latent_heat_j_kg: ground.vaporization_heat_j_kg,
        leaf_latent_heat_j_kg: crate::leaf_temperature::LATENT_HEAT_VAPORIZATION_J_KG,
        sunlit_leaf_area_index: sum(|r| r.laisun),
        shaded_leaf_area_index: sum(|r| r.laisha),
        sunlit_stomatal_conductance_mol_m2_s: sum(|r| r.gssun),
        shaded_stomatal_conductance_mol_m2_s: sum(|r| r.gssha),
        assimilation_mol_m2_s: sum(|r| r.assim),
        respiration_mol_m2_s: sum(|r| r.respc),
        leaf_sensible_heat_w_m2: sum(|r| r.fsenl),
        leaf_evaporation_kg_m2_s: sum(|r| r.fevpl),
        transpiration_kg_m2_s: etr,
        sunlit_transpiration_kg_m2_s: sum(|r| r.etrsun),
        shaded_transpiration_kg_m2_s: sum(|r| r.etrsha),
        root_flux_kg_m2_s: if plant_hydraulics.is_some() {
            root_flux
        } else {
            Vec::new()
        },
        sunlit_soil_water_stress: sum(|r| r.rstfacsun),
        shaded_soil_water_stress: sum(|r| r.rstfacsha),
        // patch 的 `gs0sun`/`gs0sha` 在 PFT 模式下不被 `THERMAL` 碰（只写 `_p`）。
        maximum_sunlit_leaf_conductance_umol_m2_s: None,
        maximum_shaded_leaf_conductance_umol_m2_s: None,
        sunlit_assimilation_mol_m2_s: sum(|r| r.assimsun),
        shaded_assimilation_mol_m2_s: sum(|r| r.assimsha),
        downward_longwave_w_m2: sum(|r| r.dlrad),
        upward_longwave_w_m2: sum(|r| r.ulrad),
        precipitation_heat_w_m2: sum(|r| r.hprl),
        canopy_heat_storage_w_m2: sum(|r| r.dheatl),
        momentum_roughness_m: patch.sum(|column| column.momentum_roughness_m),
        zol: sum(|r| r.zol),
        bulk_richardson: sum(|r| r.rib),
        friction_velocity_m_s: sum(|r| r.ustar),
        humidity_scale: sum(|r| r.qstar),
        temperature_scale_k: sum(|r| r.tstar),
        momentum_similarity: sum(|r| r.fm),
        heat_similarity: sum(|r| r.fh),
        moisture_similarity: sum(|r| r.fq),
        // 这两项只是单冠层求解的诊断，PFT 聚合里没有对应量。
        // `:1203` `sum(raw_trc_p*pftfrac)`。
        reference_to_canopy_moisture_resistance_s_m: sum(|r| r.raw),
        energy_balance_error_w_m2: 0.0,
        iterations: 0,
    };
    let root_uptake = crate::RootUptakeState {
        layer_fraction: root_fraction,
        maximum_transpiration_mm_s: 0.0,
        soil_water_stress: output.sunlit_soil_water_stress,
    };
    Ok((output, root_uptake))
}

/// `THERMAL` 的 PC 段（`MOD_Thermal.F90:1052-1150`）：自然 PFT 在第一个 PFT 循环里被 `CYCLE`
/// 掉，改由 `LeafTemperaturePC` 一次解完；随后 patch 级的湍流量抄进每个 PFT 的 `_p`。
///
/// 第一个 PFT 循环（`eroot`、`fsun_p`、`laisun_p`）对 PC 照常执行；这里保留 `eroot`
/// 算出的 `rootr_p`/`etrc_p`/`rstfac_p`，仅对无冠层 PFT 清零。
///
/// `natural` 是三维段的 PFT 个数（`pe = pn`）；作物 PFT 不在这里，PHS 的 `vegwp_p` 重置
/// 也只作用于这一段。
fn pc_records(
    context: &PftCanopyContext<'_>,
    patch: &mut PftPatch,
    natural: usize,
) -> Result<Vec<PftLeafRecord>> {
    let input = context.input;
    let forcing = input.forcing;
    let layers = patch.layers;
    let preliminary = context.preliminary_ground_flux;
    let parameters = &patch.parameters[..natural];
    let columns = &mut patch.columns[..natural];
    // `:1088`：`fcover = pftfrac(ps:pn)/sum(pftfrac(ps:pn))`，求和是普通加法。
    let total = parameters.iter().fold(0.0, |sum, pft| pft.fraction + sum);
    let mut root_fractions = Vec::with_capacity(natural);
    let mut drive = Vec::with_capacity(natural);
    for (index, (parameters, column)) in parameters.iter().zip(columns.iter()).enumerate() {
        let shortwave = context.shortwave[index];
        let interception = context.interception[index];
        let absorbed = shortwave.sunlit_absorbed_w_m2 + shortwave.shaded_absorbed_w_m2;
        let vegetated = has_canopy(column.leaf_area_index, column.stem_area_index);
        let (sunlit_fraction, root_fraction, max_transpiration, soil_water_stress) = if vegetated {
            let root = crate::standard_lct_step::root_uptake_input(
                input,
                &parameters.root_fraction,
                Some(index),
            )?;
            // `:1081-1086`
            let depth = (column.direct_extinction * column.leaf_area_index).min(40.0);
            let fsun = if forcing.cosine_zenith <= 0.0 || absorbed < 1.0 {
                0.5
            } else {
                (1.0 - (-depth).exp()) / depth.max(1.0e-6)
            };
            (
                fsun,
                root.layer_fraction,
                root.maximum_transpiration_mm_s,
                root.soil_water_stress,
            )
        } else {
            (0.5, vec![0.0; layers], 0.0, 0.0)
        };
        root_fractions.push(root_fraction);
        drive.push(crate::leaf_temperature_pc::PcPftDrive {
            canopy_layer: parameters.canopy_layer,
            fcover: parameters.fraction / total,
            par_sunlit_w_m2: shortwave.par_sunlit_w_m2,
            par_shaded_w_m2: shortwave.par_shaded_w_m2,
            sunlit_fraction,
            absorbed_solar_w_m2: absorbed,
            retained_rain_kg_m2_s: interception.retained_rain_kg_m2_s,
            retained_snow_kg_m2_s: interception.retained_snow_kg_m2_s,
            maximum_transpiration_kg_m2_s: max_transpiration,
            soil_water_stress,
        });
    }
    // 第一个 PFT 循环对无冠层 PFT 的清零（`:876-887`）。
    for column in columns.iter_mut() {
        if !has_canopy(column.leaf_area_index, column.stem_area_index) {
            column.leaf.canopy_water = CanopyWater {
                total_mm: 0.0,
                rain_mm: 0.0,
                snow_mm: 0.0,
            };
            column.wet_snow_fraction = 0.0;
        }
    }
    // `:1092-1094`：PHS 下每步先把 `vegwp_p` 重置成 -2.5e4 再解。
    for column in columns.iter_mut() {
        if let Some(state) = column.leaf.plant_hydraulics.as_mut() {
            state.vegetation_water_potential_mm =
                [BARE_PFT_WATER_POTENTIAL_MM; crate::VEGETATION_SEGMENTS];
        }
    }
    let template = crate::standard_lct_step::leaf_input(
        input.leaf_temperature,
        forcing,
        crate::standard_lct_step::CanopyDrive {
            direct_extinction: 1.0,
            diffuse_extinction: 1.0,
            thermal_gap_fraction: 1.0,
            par_sunlit_w_m2: 0.0,
            par_shaded_w_m2: 0.0,
            sunlit_absorbed_w_m2: 0.0,
            shaded_absorbed_w_m2: 0.0,
            retained_rain_kg_m2_s: 0.0,
            retained_snow_kg_m2_s: 0.0,
        },
        1.0,
        0.0,
        context.precipitation_temperature_k,
        context.soil_surface_resistance_s_m,
        context.ground_flux,
        preliminary,
    );
    // `MOD_Thermal.F90:1088`：`z0m_p = (1-fsno)*zlnd + fsno*zsno`，`z0m = sum(z0m_p*pftfrac)`。
    let ground_roughness = (1.0 - template.snow_cover_fraction).contract(
        template.soil_roughness_m,
        template.snow_cover_fraction * template.snow_roughness_m,
    );
    let Some((shared, fluxes)) = crate::leaf_temperature_pc::leaf_temperature_pc(
        template,
        forcing.air_temperature_k,
        preliminary.heat_roughness_m,
        preliminary.friction_velocity_m_s,
        parameters,
        columns,
        &drive,
    )?
    else {
        let roughness = pft_sum(
            parameters
                .iter()
                .map(|pft| (ground_roughness, pft.fraction)),
        );
        return Ok(columns
            .iter_mut()
            .zip(&drive)
            .map(|(column, pft)| {
                pc_unvegetated_record(context, column, pft.sunlit_fraction, roughness, layers)
            })
            .collect());
    };
    let mut records = Vec::with_capacity(fluxes.len());
    for (((column, flux), pft), rootr) in columns
        .iter_mut()
        .zip(fluxes)
        .zip(&drive)
        .zip(root_fractions)
    {
        // 第一个 PFT 循环（`:853-889`）：有冠层时 `laisun_p = lai_p*fsun_p`，否则清零。
        let (laisun, laisha) = if has_canopy(column.leaf_area_index, column.stem_area_index) {
            (
                column.leaf_area_index * pft.sunlit_fraction,
                column.leaf_area_index * (1.0 - pft.sunlit_fraction),
            )
        } else {
            (0.0, 0.0)
        };
        // `:1129-1150`：patch 值抄进 `_p`。
        column.reference_temperature_k = shared.tref;
        column.reference_humidity = shared.qref;
        column.momentum_roughness_m = shared.z0m;
        column.stomatal_resistance_s_m = flux.rst;
        if let Some(value) = flux.gs0sun {
            column.maximum_sunlit_leaf_conductance = value;
        }
        if let Some(value) = flux.gs0sha {
            column.maximum_shaded_leaf_conductance = value;
        }
        records.push(PftLeafRecord {
            laisun,
            laisha,
            rst: flux.rst,
            assim: flux.assim,
            respc: flux.respc,
            fsenl: flux.fsenl,
            fevpl: flux.fevpl,
            etr: flux.etr,
            dlrad: shared.dlrad,
            ulrad: shared.ulrad,
            taux: shared.taux,
            tauy: shared.tauy,
            fseng: shared.fseng,
            fseng_soil: shared.fseng_soil,
            fseng_snow: shared.fseng_snow,
            fevpg: shared.fevpg,
            fevpg_soil: shared.fevpg_soil,
            fevpg_snow: shared.fevpg_snow,
            cgrnd: shared.cgrnd,
            cgrndl: shared.cgrndl,
            cgrnds: shared.cgrnds,
            zol: shared.zol,
            rib: shared.rib,
            ustar: shared.ustar,
            qstar: shared.qstar,
            tstar: shared.tstar,
            fm: shared.fm,
            fh: shared.fh,
            fq: shared.fq,
            rstfacsun: flux.rstfacsun,
            rstfacsha: flux.rstfacsha,
            gssun: flux.gssun,
            gssha: flux.gssha,
            assimsun: flux.assimsun,
            etrsun: flux.etrsun,
            assimsha: flux.assimsha,
            etrsha: flux.etrsha,
            hprl: flux.hprl,
            dheatl: flux.dheatl,
            canopy_melt_mass_mm: flux.canopy_melt_mass_mm,
            canopy_freeze_mass_mm: flux.canopy_freeze_mass_mm,
            raw: shared.raw,
            rootr,
            rootflux: if flux.rootflux.is_empty() {
                vec![0.0; layers]
            } else {
                flux.rootflux
            },
        });
    }
    Ok(records)
}

/// PC 斑块一个有植被的 PFT 都没有时，`LeafTemperaturePC` 提前返回（上游缺陷 #75），各 `_p` 取
/// `THERMAL` 调用前已有的值：逐 PFT 输出是 PC 分支的初值（`:1044-1072`），patch 级湍流量是前置
/// `GroundFluxes` 的结果，`dlrad/ulrad` 是 `:555-566` 的裸地值，`zol/rib/ustar/qstar/tstar` 是
/// `:550-552` 的 0，`raw` 是 `:542` 的 0，`z0m = sum(z0m_p*pftfrac)`。
///
/// `fm/fh/fq` 在 Fortran 里是 `THERMAL` 的 intent(out) 实参带进来的上一步值；它们只经聚合进入
/// patch 级，而这种斑块 `lai+sai <= 1e-6`，`:1509-1519` 随后用 `*_g` 覆盖，这里直接取 `*_g`。
fn pc_unvegetated_record(
    context: &PftCanopyContext<'_>,
    column: &mut PftColumn,
    sunlit_fraction: f64,
    roughness: f64,
    layers: usize,
) -> PftLeafRecord {
    let ground = bare_record(context, layers);
    // 与有植被路径相同（`:853-889`）。
    let (laisun, laisha) = if has_canopy(column.leaf_area_index, column.stem_area_index) {
        (
            column.leaf_area_index * sunlit_fraction,
            column.leaf_area_index * (1.0 - sunlit_fraction),
        )
    } else {
        (0.0, 0.0)
    };
    column.reference_temperature_k = context.preliminary_ground_flux.reference_temperature_k;
    column.reference_humidity = context.preliminary_ground_flux.reference_humidity;
    column.momentum_roughness_m = roughness;
    column.stomatal_resistance_s_m = 2.0e4;
    PftLeafRecord {
        laisun,
        laisha,
        zol: 0.0,
        rib: 0.0,
        ustar: 0.0,
        qstar: 0.0,
        tstar: 0.0,
        rstfacsun: 0.0,
        rstfacsha: 0.0,
        raw: 0.0,
        ..ground
    }
}

/// 无冠层 PFT 的记录：湍流量取前置 `GroundFluxes`，长波按裸地（`:1004-1026`）。
fn bare_record(context: &PftCanopyContext<'_>, layers: usize) -> PftLeafRecord {
    let preliminary = context.preliminary_ground_flux;
    let ground = context.ground_flux;
    let longwave = context.input.forcing.downward_longwave_w_m2;
    let emissivity = context.input.leaf_temperature.ground_emissivity;
    let fourth = |t: f64| {
        let square = t * t;
        square * square
    };
    // GIMPLE：`FMA(t^4, emg*stefnc, frl*(1-emg))`；split 时两项依次
    // `FMA(fsno*emg*stefnc, t_snow^4, ·)`、`FMA((1-fsno)*emg*stefnc, t_soil^4, ·)`，
    // `t^4` 都是 `(t*t)*(t*t)`。
    let base = longwave * (1.0 - emissivity);
    let stefan = crate::leaf_temperature::STEFAN_BOLTZMANN;
    let ulrad = if context.input.ground_temperature.use_split_soil_snow {
        let fsno = ground.snow_cover_fraction;
        let snow = (fsno * emissivity * stefan).contract(fourth(ground.snow_temperature_k), base);
        ((1.0 - fsno) * emissivity * stefan).contract(fourth(ground.soil_temperature_k), snow)
    } else {
        fourth(ground.ground_temperature_k).contract(emissivity * stefan, base)
    };
    PftLeafRecord {
        rst: 2.0e4,
        dlrad: longwave,
        ulrad,
        taux: preliminary.eastward_stress_kg_m_s2,
        tauy: preliminary.northward_stress_kg_m_s2,
        fseng: preliminary.sensible_heat_w_m2,
        fseng_soil: preliminary.soil_sensible_heat_w_m2,
        fseng_snow: preliminary.snow_sensible_heat_w_m2,
        fevpg: preliminary.evaporation_kg_m2_s,
        fevpg_soil: preliminary.soil_evaporation_kg_m2_s,
        fevpg_snow: preliminary.snow_evaporation_kg_m2_s,
        cgrnd: preliminary.ground_flux_temperature_derivative_w_m2_k,
        cgrndl: preliminary.latent_temperature_derivative_kg_m2_s_k,
        cgrnds: preliminary.sensible_temperature_derivative_w_m2_k,
        zol: preliminary.dimensionless_height,
        rib: preliminary.bulk_richardson_number,
        ustar: preliminary.friction_velocity_m_s,
        qstar: preliminary.humidity_scale,
        tstar: preliminary.temperature_scale_k,
        fm: preliminary.momentum_integral,
        fh: preliminary.heat_integral,
        fq: preliminary.moisture_integral,
        rootr: vec![0.0; layers],
        rootflux: vec![0.0; layers],
        raw: preliminary.moisture_resistance_s_m,
        ..PftLeafRecord::default()
    }
}

pub(crate) fn has_canopy(leaf_area_index: f64, stem_area_index: f64) -> bool {
    PftParameters::has_canopy(leaf_area_index, stem_area_index)
}

#[cfg(test)]
#[path = "pft_tests.rs"]
mod pft_tests;
