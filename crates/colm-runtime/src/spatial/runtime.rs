//! 空间主循环（`CoLM.F90` 的时间步 + `CoLMDRIVER` 的 patch 循环）。
//!
//! 与单点共用同一个时钟（[`RuntimeClock`]）与同一个 patch 入口（`advance_patch`）；不同的只有
//! 每步的强迫：先在强迫格上算好、逐量映射到每个 patch（[`super::forcing`]），再按 patch 自己的
//! `patchlonr`/`patchlatr` 算天顶角与方位角。空间构建强制格林尼治时间（`initimetype`）。

use anyhow::{ensure, Context, Result};
use colm_core::{
    orbital_calendar_day, orbital_cosine_azimuth, orbital_cosine_zenith, Co2Scenario, RuntimeClock,
    RuntimeForcing, ShortwaveForcing, StandardLctSnowSoilState,
};
use rayon::prelude::*;

use super::forcing::{map_to_patches, GriddedForcing, PatchForcing};
use super::mapping::AreaWeightedMapping;
use crate::assembly::{StandardLctRestartTemplate, StandardLctStepBinding};
use crate::{PatchOutput, PatchStepOutput, PointRuntimeStep};

/// 预检与主循环共用同一组复制河网限制。
pub fn check_spmd_river_support(
    flood_material: bool,
    sediment: bool,
    methane_flood: bool,
) -> Result<()> {
    ensure!(
        !flood_material,
        "multi-process river flood material exchange is not supported yet"
    );
    ensure!(
        !sediment,
        "multi-process river sediment is not supported yet"
    );
    ensure!(
        !methane_flood,
        "multi-process river methane flood is not supported yet"
    );
    Ok(())
}

/// 空间主循环的运行态。
pub struct SpatialRuntime {
    clock: RuntimeClock,
    forcing: GriddedForcing,
    mapping: AreaWeightedMapping,
    /// 每个 patch 的 `(patchlonr, patchlatr)`（弧度，常数重启）。
    coordinates: Vec<(f64, f64)>,
    co2_scenario: Co2Scenario,
    baseflow_optimizer: Option<crate::baseflow_optimizer::BaseflowOptimizer>,
    /// 网格河湖汇流与每个 patch 是否进入 `filter_rnof`（`patchtype < 99 .and. patchmask`）。
    river: Option<(crate::river::RiverModel, Vec<bool>)>,
    /// LULCC 年末那一步的终点：这一步不重读 LAI（见 [`SpatialRuntime::defer_lai_refresh_at`]）。
    deferred_lai_refresh: Option<colm_core::CalendarTime>,
    /// 网格材料强迫（`read_material_forcing`）。
    material_forcing: Option<super::material_forcing::GriddedMaterialForcing>,
    /// `forcmask_pch`：足迹不全落在缺测格上的 patch 为真。为假的 patch 整步跳过
    /// （`CoLMDRIVER.F90:78` 的 `CYCLE`），状态不动、不出通量。
    forcing_mask: Vec<bool>,
    /// `DEF_USE_Forcing_Downscaling(_Simple)`：强迫按地形降到 patch（[`super::downscaling`]）。
    downscaling: Option<super::downscaling::SpatialDownscaling>,
    /// `CatchLateralFlow`（CATCHMENT 内核）：每步陆面之后的流域侧向流。
    catchment: Option<crate::catchment::runtime::CatchmentRuntime>,
    /// 多进程的非 root rank 不打印每步进度：进度归 root，避免 srun 日志里 N 份重复。
    quiet_progress: bool,
    /// history/river/optimizer 每步都要完整 patch 输出；否则普通步只保留轻量 carry。
    patch_outputs_required: bool,
}

impl SpatialRuntime {
    pub fn new(
        clock: RuntimeClock,
        forcing: GriddedForcing,
        mapping: AreaWeightedMapping,
        coordinates: Vec<(f64, f64)>,
        co2_scenario: Co2Scenario,
        forcing_mask: Vec<bool>,
    ) -> Result<Self> {
        ensure!(
            mapping.parts.len() == coordinates.len() && forcing_mask.len() == coordinates.len(),
            "the forcing mapping covers {} patches and the forcing mask {}, but {} coordinates \
             were given",
            mapping.parts.len(),
            forcing_mask.len(),
            coordinates.len()
        );
        // 被遮蔽的 patch（足迹全是缺测格）面积清零是预期的；其余必须与强迫网格有重叠。
        ensure!(
            mapping
                .area
                .iter()
                .zip(&forcing_mask)
                .all(|(&area, &active)| area > 0.0 || !active),
            "a patch has no overlap with the forcing grid"
        );
        Ok(Self {
            clock,
            forcing,
            mapping,
            coordinates,
            co2_scenario,
            baseflow_optimizer: None,
            river: None,
            deferred_lai_refresh: None,
            material_forcing: None,
            forcing_mask,
            downscaling: None,
            catchment: None,
            quiet_progress: false,
            patch_outputs_required: false,
        })
    }

    /// history/river/optimizer 存在时每步输出完整 `PatchOutput`；否则只在 restart/最后一步
    /// 生成，普通步只保留 [`crate::PatchOutputCarry`]。
    pub fn with_patch_outputs_required(mut self, required: bool) -> Self {
        self.patch_outputs_required = required;
        self
    }

    /// 非 root rank 静默运行：只关每步进度行，数值与 I/O 不变。
    pub fn with_quiet_progress(mut self) -> Self {
        self.quiet_progress = true;
        self
    }

    /// 接上流域侧向流（`CatchLateralFlow`）。与网格河湖汇流互斥，且不支持强迫缺测遮蔽。
    pub fn with_catchment(
        mut self,
        catchment: crate::catchment::runtime::CatchmentRuntime,
    ) -> Result<Self> {
        ensure!(
            self.river.is_none(),
            "catchment lateral flow and grid river-lake flow are exclusive builds"
        );
        ensure!(
            self.forcing_mask.iter().all(|&active| active),
            "catchment lateral flow with patches masked by missing forcing is not ported"
        );
        self.catchment = Some(catchment);
        Ok(self)
    }

    /// 当前的流域侧向流（写续跑用）。
    pub fn catchment(&self) -> Option<&crate::catchment::runtime::CatchmentRuntime> {
        self.catchment.as_ref()
    }

    pub fn catchment_mut(&mut self) -> Option<&mut crate::catchment::runtime::CatchmentRuntime> {
        self.catchment.as_mut()
    }

    /// 接上强迫降尺度（`patches` 与映射的 set 一一对应）。
    pub fn with_downscaling(
        mut self,
        settings: super::downscaling::DownscalingSettings,
        patches: Vec<super::downscaling::DownscalingPatch>,
    ) -> Result<Self> {
        self.downscaling = Some(super::downscaling::SpatialDownscaling::new(
            settings,
            patches,
            &self.mapping,
        )?);
        Ok(self)
    }

    /// 接上网格材料强迫（只在配置了材料强迫变量时）。
    pub fn with_material_forcing(
        mut self,
        forcing: super::material_forcing::GriddedMaterialForcing,
    ) -> Self {
        self.material_forcing = Some(forcing);
        self
    }

    /// 网格材料强迫的运行态（写续跑用）。
    pub fn material_forcing(&self) -> Option<&super::material_forcing::GriddedMaterialForcing> {
        self.material_forcing.as_ref()
    }

    /// 主强迫配置（材料强迫的重启指纹要用）。
    pub fn forcing_config(&self) -> &super::forcing::GriddedForcingConfig {
        self.forcing.config()
    }

    /// 当前的河道模型（写续跑用）。
    pub fn river(&self) -> Option<&crate::river::RiverModel> {
        self.river.as_ref().map(|(river, _)| river)
    }

    /// 可变的河道模型：历史窗口判决为"丢了完整窗口"时用来清掉读回的材料历史累加行。
    pub fn river_mut(&mut self) -> Option<&mut crate::river::RiverModel> {
        self.river.as_mut().map(|(river, _)| river)
    }

    /// 接上网格河湖汇流（`GridRiverLakeFlow`）。`included` 是 `filter_rnof`。
    pub fn with_river(
        mut self,
        river: crate::river::RiverModel,
        included: Vec<bool>,
    ) -> Result<Self> {
        ensure!(
            included.len() == self.coordinates.len(),
            "the river runoff filter needs one entry per patch"
        );
        self.river = Some((river, included));
        Ok(self)
    }

    /// 多进程复制河网：`included` 是**全局** patch 数（各 rank 都持有一份全局河网）。
    pub fn with_river_for_spmd(
        mut self,
        river: crate::river::RiverModel,
        included: Vec<bool>,
        global_patches: usize,
    ) -> Result<Self> {
        ensure!(
            included.len() == global_patches,
            "the river runoff filter needs {global_patches} entries for the global patch count, got {}",
            included.len()
        );
        ensure!(
            global_patches >= self.coordinates.len(),
            "the global patch count {global_patches} is smaller than this rank's {} patches",
            self.coordinates.len()
        );
        self.river = Some((river, included));
        Ok(self)
    }

    #[must_use]
    pub fn with_baseflow_optimizer(
        mut self,
        optimizer: crate::baseflow_optimizer::BaseflowOptimizer,
    ) -> Self {
        self.baseflow_optimizer = Some(optimizer);
        self
    }

    /// 段末取出优化器（LULCC 换年时交给下一段）。
    pub fn take_baseflow_optimizer(
        &mut self,
    ) -> Option<crate::baseflow_optimizer::BaseflowOptimizer> {
        self.baseflow_optimizer.take()
    }

    /// LULCC 年末（`CoLM.F90`）：`LAI_readin` 排在 `LulccDriver` 之后，读的是新一年的 patch。
    /// 旧 patch 在这一步不重读 LAI；新 patch 的 LAI 由新年份的冷启动读进来。
    pub fn defer_lai_refresh_at(mut self, end_time: colm_core::CalendarTime) -> Self {
        self.deferred_lai_refresh = Some(end_time);
        self
    }

    /// 观测高度 `forc_hgt_u/t/q` 也要过 `grid2pset`：映射后的值与 namelist 常数差若干 ULP，
    /// 所以每个 patch 的模板用自己映射得到的那个值。
    pub fn apply_mapped_heights(&self, templates: &mut [StandardLctRestartTemplate]) -> Result<()> {
        let heights = self.forcing.mapped_heights(&self.mapping);
        ensure!(
            heights.len() == templates.len(),
            "one template per mapped patch is needed"
        );
        for (template, (wind, temperature, humidity)) in templates.iter_mut().zip(heights) {
            template.physics.wind_height_m = wind;
            template.physics.temperature_height_m = temperature;
            template.physics.humidity_height_m = humidity;
        }
        Ok(())
    }

    /// 积雪入口：每步推进全部 patch；`history` 给了就先逐 patch 累加 history（`hist_out`），
    /// 再刷新 LAI、跑基流优化，最后交给回调。
    pub fn run<F>(
        &mut self,
        templates: &[StandardLctRestartTemplate],
        states: &mut Vec<StandardLctSnowSoilState>,
        mut history: Option<&mut super::history::SpatialHistory>,
        mut writer: Option<&mut super::history::SpatialHistory>,
        mut exchange: Option<&mut super::exchange::PatchExchange>,
        mut on_step: F,
    ) -> Result<usize>
    where
        F: FnMut(
            &[PointRuntimeStep],
            &[StandardLctSnowSoilState],
            &[Option<PatchStepOutput<'_>>],
            &[crate::PatchOutputCarry],
            Option<&crate::river::RiverModel>,
            Option<&crate::material::ForcingCache<'_>>,
            Option<&crate::catchment::runtime::CatchmentRuntime>,
            Option<&mut super::exchange::PatchExchange>,
        ) -> Result<()>,
    {
        ensure!(
            templates.len() == states.len() && templates.len() == self.coordinates.len(),
            "every patch needs one template, one state and one coordinate"
        );
        let flood_offset = match exchange.as_deref() {
            Some(exchange) => {
                ensure!(
                    exchange.local_patches() == templates.len(),
                    "the exchange covers {} local patches but this rank has {}",
                    exchange.local_patches(),
                    templates.len()
                );
                ensure!(
                    exchange.global_patches() >= templates.len(),
                    "the exchange declares {} global patches for {} local ones",
                    exchange.global_patches(),
                    templates.len()
                );
                exchange.patch_offset()
            }
            None => 0,
        };
        if let (Some(exchange), Some((_, included))) = (exchange.as_deref(), self.river.as_ref()) {
            ensure!(
                included.len() == exchange.global_patches(),
                "the river filter has {} patches but the exchange declares {} global patches",
                included.len(),
                exchange.global_patches()
            );
        }
        let time_step_seconds = self.clock.timestep_seconds();
        let masked = self.forcing_mask.iter().any(|&active| !active);
        // 上游 `BaseFlow_Optimize` 不看 `forcmask_pch`，会用被遮蔽 patch 从未赋值的通量。
        ensure!(
            !(masked && self.baseflow_optimizer.is_some()),
            "baseflow optimization with patches masked by missing forcing has no defined upstream \
             behaviour (BaseFlow_Optimize reads their unassigned fluxes)"
        );
        let mut optimizer = self.baseflow_optimizer.take();
        let mut completed = 0;
        let mut spinup_cycle = self
            .clock
            .clone()
            .next_step()
            .map_or(1, |step| step.spinup_cycle);
        let mut timer = PhaseTimer::from_env();
        let result = (|| -> Result<()> {
            loop {
                let mut next_clock = self.clock.clone();
                let Some(clock) = next_clock.next_step() else {
                    return Ok(());
                };
                timer.mark("other");
                if !self.quiet_progress {
                    println!("\n{}", clock.progress_line(self.clock.spinup_repeats())?);
                    // 写到管道时 Rust 的 stdout 仍可能块缓冲；步进进度必须逐行可见，
                    // 否则 0.1° 全球启动后完全看不出是在跑还是卡住。
                    use std::io::Write as _;
                    let _ = std::io::stdout().flush();
                }
                let (month, _) = colm_core::month_day(clock.forcing_time)?;
                let co2 =
                    colm_core::monthly_co2_ppm(self.co2_scenario, clock.forcing_time.year, month)?
                        * 1.0e-6;
                // 上一步把时钟回卷到了起点（`CoLM.F90:711-724`）：`forcing_reset` 与 `material_forcing_reset`。
                if clock.spinup_cycle > spinup_cycle {
                    self.forcing.reset();
                    if let Some(material_forcing) = self.material_forcing.as_mut() {
                        material_forcing.reset();
                    }
                }
                spinup_cycle = clock.spinup_cycle;
                self.forcing.set_spinup(clock.is_spinup);
                let cells = self.forcing.step(clock.forcing_time, co2)?;
                let calendar_day = orbital_calendar_day(clock.forcing_time, true, 0.0)?;
                let patch_forcing = match &self.downscaling {
                    // 降尺度用的是步首（上一步末）的 `alb`。
                    Some(downscaling) => downscaling.map_to_patches(
                        &self.mapping,
                        &self.forcing,
                        &cells,
                        states,
                        &self.coordinates,
                        calendar_day,
                    )?,
                    None => map_to_patches(&self.mapping, &self.forcing, &cells),
                };
                // `read_material_forcing (jdate, dir_forcing)`：紧跟 `read_forcing`。
                // 相态回填的平衡分馏系数用本步逐 patch 气温（上游 `forc_t`）。
                if let Some(material_forcing) = self.material_forcing.as_mut() {
                    let air_temperature: Vec<f64> = patch_forcing.iter().map(|p| p.t).collect();
                    material_forcing.step(
                        clock.forcing_time,
                        &self.forcing,
                        &self.mapping,
                        &air_temperature,
                    )?;
                }
                let surface_calendar_day = orbital_calendar_day(clock.end_time, true, 0.0)?;
                let seconds_of_day = crate::seconds_of_day(clock.end_time)?;
                // 逐 patch 的元数据只依赖本 patch 的 forcing 与坐标，按 patch 并行，
                // collect 保持原顺序。
                let steps = patch_forcing
                    .par_iter()
                    .zip(self.coordinates.par_iter())
                    .map(|(forcing, &(lon, lat))| {
                        patch_step(
                            clock,
                            *forcing,
                            lon,
                            lat,
                            calendar_day,
                            surface_calendar_day,
                        )
                    })
                    .collect::<Vec<_>>();
                timer.mark("forcing");
                let last_step = next_clock.clone().next_step().is_none();
                // history/river/optimizer 每步都要输出；否则普通步只保留轻量 carry，
                // restart/最后一步才保留完整 `PatchOutput`。
                let emit_outputs = self.patch_outputs_required || clock.write_restart || last_step;
                // history 的水量收支参考态必须在 `states` 被 move 之前算；逐 patch 独立，
                // 按 patch 并行。之前把它放在 `mem::take(states)` 之后，history 开启时拿到
                // 的是空 Vec，第一 Step 就越界 panic（本轮 history-on 复验抓到的回归）。
                let initial_totals = if emit_outputs {
                    templates
                        .par_iter()
                        .zip(states.par_iter())
                        .map(|(template, state)| crate::initial_total_water_mm(template, state))
                        .collect::<Vec<_>>()
                } else {
                    Vec::new()
                };
                // 每步都 clone 整份 patch 状态是 0.1° 全球的灾难：5.7M patch × ~81 KB，
                // 单 rank 58 GB/步。patch 物理只改自己的状态；降尺度与 initial_totals 都在
                // 这一行之前用完上一步的状态，所以直接 move 出来、步末放回。
                let mut next_states = std::mem::take(states);
                timer.mark("state clone");
                // patch 之间在一步之内互不依赖：每个只读本步强迫与共享的只读数据、只改自己的状态，
                // 所以用 rayon 并行推进（`RAYON_NUM_THREADS` 控制线程数，相当于 OpenMP）。`collect`
                // 保持 patch 次序，之后的汇流、漫滩交换与历史累加仍按原次序串行，结果逐位不变。
                // 材料收支追踪器只记计数与最坏值；最坏值恰好相等时报告里写哪个 patch 可能随调度
                // 变化，只影响诊断文字。
                let forcing_mask = &self.forcing_mask;
                let coordinates = &self.coordinates;
                let river = self.river.as_ref().map(|(river, _)| river);
                let material_forcing = self.material_forcing.as_ref();
                let scales = optimizer.as_ref();
                let patch_timing = timer.last.is_some();
                // 被遮蔽的 patch 没有输出（`None`）。
                let (mut outputs, carries): (Vec<Option<PatchOutput>>, Vec<crate::PatchOutputCarry>) =
                    templates
                        .par_iter()
                        .zip(next_states.par_iter_mut())
                        .zip(steps.par_iter())
                        .enumerate()
                        .map_init(
                            || LocalPatchSubTimers(patch_timing.then_some([0; 5])),
                            |local_timers, (index, ((template, state), step))| -> Result<(
                                Option<PatchOutput>,
                                crate::PatchOutputCarry,
                            )> {
                                if !forcing_mask[index] {
                                    // `update_ozone_data` 的 `grid2pset` 同样对整列 patch 做。
                                    template.update_ozone(step.clock.forcing_time, state)?;
                                    // `CoLM.F90:495-541` 的 BGC 数据更新（硝化 O2、闪电、氮沉降、人口密度）对整列
                                    // patch 做，被遮蔽的也一样：`update_lightning_data` 的 `grid2pset` 会把
                                    // `lnfm` 从分配时的 `spval` 换成数据值（第 541 轮）。
                                    if let Some(bgc) = &template.bgc {
                                        let end = step.clock.end_time;
                                        let idate = [
                                            end.year,
                                            i32::from(end.julian_day),
                                            i32::try_from(end.seconds)?,
                                        ];
                                        bgc.update_non_soil(step.clock.forcing_time, idate, state)?;
                                    }
                                    return Ok((
                                        None,
                                        crate::PatchOutputCarry {
                                            masked: true,
                                            ..crate::PatchOutputCarry::default()
                                        },
                                    ));
                                }
                                let binding = StandardLctStepBinding {
                                    forcing: step.forcing,
                                    seconds_of_day,
                                    greenwich_time: true,
                                    longitude_radians: coordinates[index].0,
                                    co2_volume_fraction: co2,
                                    partial_pressures_pa: Some((
                                        patch_forcing[index].pco2m,
                                        patch_forcing[index].po2m,
                                    )),
                                    // 漫滩回馈只作用在土壤 patch 上（`patchtype == 0`）。
                                    flood: river
                                        .and_then(|river| river.flood.as_ref())
                                        .filter(|_| template.patch_type == 0)
                                        .map(|flood| colm_core::flood_evaporation::FloodPatchInput {
                                            depth_mm: flood.depth_mm[flood_offset + index],
                                            fraction: flood.fraction[flood_offset + index],
                                            infiltration_max_mm_day: flood.infiltration_max_mm_day,
                                        }),
                                    material_ratios: material_forcing.map(|forcing| forcing.ratios(index)),
                                    flood_material: river
                                        .and_then(|river| river.flood.as_ref())
                                        .and_then(|flood| {
                                            flood.material.as_ref().map(|material| {
                                                (
                                                    flood.credit[flood_offset + index] * 1000.0,
                                                    material.credit_patch[flood_offset + index]
                                                        .as_slice(),
                                                )
                                            })
                                        }),
                                };
                                let scale = scales.map(|optimizer| optimizer.scale(index));
                                let output = crate::advance_patch_timed(
                                    *step,
                                    template,
                                    &binding,
                                    state,
                                    scale,
                                    local_timers.0.as_mut(),
                                )
                                .with_context(|| format!("patch {index}"))?;
                                let carry =
                                    crate::PatchOutputCarry::from_output(Some(output.view()));
                                let stored = if emit_outputs { Some(output) } else { None };
                                Ok((stored, carry))
                            },
                        )
                        .collect::<Result<Vec<_>>>()?
                        .into_iter()
                        .unzip();
                // （`CNFireArea` 原来对 `tsoi17` 整列赋值、需在此广播；upstream-bugs 第 61 条已修，各 patch 只写自己的。）
                // `material_report`：一步里所有 patch 推进完之后（`CoLMDRIVER.F90:392-393`）。
                if let Some(exchange) = exchange.as_deref_mut() {
                    crate::material::report_after_patches_spmd(templates, exchange)?;
                } else {
                    crate::material::report_after_patches(templates)?;
                }
                timer.mark("patches");
                // `CoLM.F90:544-546`：`lateral_flow (idate(1), deltim)`，预热期也做。
                if let Some(catchment) = self.catchment.as_mut() {
                    catchment.step(&mut next_states, clock.end_time.year)?;
                }
                timer.mark("catchment lateral flow");
                // `CoLM.F90:559-563`：陆面步之后、`hist_out` 之前汇流；预热期不汇流。
                if !clock.is_spinup {
                    if let Some((river, included)) = self.river.as_mut() {
                        // 被遮蔽的 patch 不在 `filter_rnof` 里（`included` 已与上掩膜），值不用。
                        let local_runoff = outputs
                            .iter()
                            .map(|output| {
                                output
                                    .as_ref()
                                    .map_or(0.0, |output| output.view().total_runoff_mm_s())
                            })
                            .collect::<Vec<_>>();
                        if let Some(exchange) = exchange.as_deref_mut() {
                            // 复制河网方案：各 rank 拿同一份全局输入、同一份全局河网状态，
                            // 跑同一个 `RiverModel::step`，所以结果与单进程逐位相同。
                            check_spmd_river_support(
                                river.flood.as_ref().is_some_and(|f| f.material.is_some()),
                                river.sediment.is_some(),
                                river.methane_flood.is_some(),
                            )?;
                            let transport_indices: Vec<usize> = river
                                .materials
                                .as_ref()
                                .map(|m| m.set.transport_indices().collect())
                                .unwrap_or_default();
                            let local_mat_arrays: Vec<Vec<f64>> = transport_indices
                                .iter()
                                .map(|&itrc| {
                                    next_states
                                        .iter()
                                        .map(|state| {
                                            state.material.as_deref().map_or(0.0, |track| {
                                                track.state.step[itrc].rnof_step
                                            })
                                        })
                                        .collect::<Vec<_>>()
                                })
                                .collect();
                            let local_air_temp: Option<Vec<f64>> = river
                                .cdr
                                .as_ref()
                                .map(|_| patch_forcing.iter().map(|forcing| forcing.t).collect());
                            let mut batch: Vec<&[f64]> =
                                Vec::with_capacity(1 + local_mat_arrays.len() + 1);
                            batch.push(&local_runoff);
                            for arr in &local_mat_arrays {
                                batch.push(arr);
                            }
                            if let Some(air) = local_air_temp.as_deref() {
                                batch.push(air);
                            }
                            let mut gathered_batch = exchange.all_gather_f64_multi(&batch)?;
                            let mut drained = gathered_batch.drain(..);
                            let runoff = drained.next().expect("runoff slot");
                            ensure!(
                                runoff.len() == included.len(),
                                "the gathered runoff has {} patches but the river filter has {}",
                                runoff.len(),
                                included.len()
                            );
                            let material_runoff = river.materials.as_ref().map(|materials| {
                                let mut slots = vec![Vec::new(); materials.set.len()];
                                for &itrc in &transport_indices {
                                    slots[itrc] = drained.next().expect("material runoff slot");
                                }
                                slots
                            });
                            let global_air_temp = river
                                .cdr
                                .as_ref()
                                .map(|_| drained.next().expect("cdr air temp slot"));
                            if let Some(flood) = river.flood.as_mut() {
                                // `CoLMDRIVER` 把 `fevpg_fld`/`qinfl_fld` 写进
                                // `flood_evap/infil_patch`。先保留上一步的值（被遮蔽的 patch
                                // 不写），再写本 rank 本步写过的 patch。
                                let mut local_evap = vec![0.0; local_runoff.len()];
                                let mut local_infil = vec![0.0; local_runoff.len()];
                                let end = flood_offset + local_runoff.len();
                                if end <= flood.evap_mm_s.len() {
                                    local_evap.copy_from_slice(&flood.evap_mm_s[flood_offset..end]);
                                    local_infil
                                        .copy_from_slice(&flood.infil_mm_s[flood_offset..end]);
                                }
                                for (index, output) in outputs.iter().enumerate() {
                                    let Some(output) = output else { continue };
                                    let (evaporation, infiltration) =
                                        output.view().flood_exchange_mm_s();
                                    local_evap[index] = evaporation;
                                    local_infil[index] = infiltration;
                                }
                                let evaporation = exchange.all_gather_f64(&local_evap)?;
                                let infiltration = exchange.all_gather_f64(&local_infil)?;
                                ensure!(
                                    flood.evap_mm_s.len() == evaporation.len()
                                        && flood.infil_mm_s.len() == infiltration.len(),
                                    "the river flood arrays are not global-sized"
                                );
                                flood.evap_mm_s = evaporation;
                                flood.infil_mm_s = infiltration;
                            }
                            timer.mark("river gather");
                            if let Some(air_temp_k) = global_air_temp.as_deref() {
                                river.update_cdr_forcing(air_temp_k, included, co2);
                            }
                            river.step(
                                &runoff,
                                material_runoff.as_deref(),
                                None,
                                included,
                                time_step_seconds,
                                clock.end_time.year,
                            )?;
                            timer.mark("river step");
                        } else {
                            // 单进程：局部数组就是全局数组，保持原来的顺序写法。
                            if let Some(flood) = river.flood.as_mut() {
                                for (index, output) in outputs.iter().enumerate() {
                                    let Some(output) = output else { continue };
                                    let (evaporation, infiltration) =
                                        output.view().flood_exchange_mm_s();
                                    flood.evap_mm_s[index] = evaporation;
                                    flood.infil_mm_s[index] = infiltration;
                                }
                                // `flood_material_evap/land_patch`：走 CoLMMAIN 的 patch 本步写过，其余停在
                                // 发布时清的 0。
                                if let Some(material) = flood.material.as_mut() {
                                    for (index, state) in next_states.iter().enumerate() {
                                        if let Some(exchange) = state
                                            .material
                                            .as_deref()
                                            .and_then(|track| track.flood_exchange.as_ref())
                                        {
                                            material.evap_patch[index].clone_from(&exchange.evap);
                                            material.land_patch[index].clone_from(&exchange.land);
                                        }
                                    }
                                }
                            }
                            // `grid_riverlake_flow(idate(1), …)`：`TICKTIME` 之后的年份，即本步末。
                            // `trc_rnof_step(itrc, ipatch)`：本步每个 patch 的径流材料 [R*mm]。
                            let material_runoff = river.materials.as_ref().map(|materials| {
                                (0..materials.set.len())
                                    .map(|itrc| {
                                        next_states
                                            .iter()
                                            .map(|state| {
                                                state.material.as_deref().map_or(0.0, |track| {
                                                    track.state.step[itrc].rnof_step
                                                })
                                            })
                                            .collect::<Vec<_>>()
                                    })
                                    .collect::<Vec<_>>()
                            });
                            // 泥沙的降水：`forc_prc`、`forc_prl`（读入并映射到 patch 的强迫）。
                            let precip = river.sediment.as_ref().map(|_| {
                                patch_forcing
                                    .iter()
                                    .map(|forcing| (forcing.prc, forcing.prl))
                                    .collect::<Vec<_>>()
                            });
                            timer.mark("river gather");
                            if river.cdr.is_some() {
                                let air_temp_k: Vec<f64> =
                                    patch_forcing.iter().map(|forcing| forcing.t).collect();
                                river.update_cdr_forcing(&air_temp_k, included, co2);
                            }
                            river.step(
                                &local_runoff,
                                material_runoff.as_deref(),
                                precip.as_deref(),
                                included,
                                time_step_seconds,
                                clock.end_time.year,
                            )?;
                            timer.mark("river step");
                            // `ch4_reactive_publish_flood`/`_levee_flood`：汇流过就覆盖甲烷状态里的三个比例。
                            if let Some(flood) = river.methane_flood.as_mut() {
                                if std::mem::take(&mut flood.published) {
                                    for (p, state) in next_states.iter_mut().enumerate() {
                                        if let Some(methane) = state
                                            .bgc
                                            .as_deref_mut()
                                            .and_then(|bgc| bgc.methane.as_deref_mut())
                                        {
                                            methane.flood =
                                                [flood.levee[p], flood.fraction[p], flood.depth[p]];
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                // `hist_out` 在写记录的那一步先写河道部分（`hist_grid_riverlake_out`），它把河道量
                // 交给会话，随本步的记录一起落进网格文件。多进程时只有 root 有全局 writer；
                // worker 的本地会话不写文件，跳过。
                let staging_history = writer.as_deref_mut().or(history.as_deref_mut());
                if let (Some(staging), Some((river, _))) = (staging_history, self.river.as_mut()) {
                    if !clock.is_spinup {
                        if let (Some(writer), Some(record)) = (
                            staging.river.as_ref(),
                            staging.session.pending_record(clock.end_time)?,
                        ) {
                            // `MOD_Hist.F90:270`：终点不满窗口时先留原始窗口再写这条记录。河道水量、
                            // 河道材料行与泥沙行是同一个窗口，一起留（上游三处 snapshot 由同一个
                            // `hist_acc_final_snapshot` 返回值守着）。
                            if !record.natural_boundary {
                                river.raw_history_at_end = Some(river.history.clone());
                                if let Some(materials) = river.materials.as_mut() {
                                    materials.snapshot_hist_at_end();
                                }
                                if let Some(sediment) = river.sediment.as_mut() {
                                    sediment.snapshot_hist_at_end();
                                }
                            }
                            writer.write_record(
                                &river.network,
                                &river.routing,
                                &mut river.history,
                                river.materials.as_mut(),
                                river.sediment.as_mut(),
                                &record,
                                clock.end_time,
                                &mut staging.session,
                            )?;
                        }
                    }
                }
                timer.mark("grid river");
                // `hist_out`：`accumulate_fluxes` 末尾 `accumulate_fluxes_basin`，写记录时
                // `hist_basin_out`（`MOD_Hist.F90:5280`）。
                if let (Some(history), Some(catchment)) =
                    (history.as_deref_mut(), self.catchment.as_mut())
                {
                    if !clock.is_spinup {
                        catchment.accumulate_history();
                        let target = history
                            .basin
                            .clone()
                            .context("a catchment history needs its basin history target")?;
                        if let Some(record) = history.session.pending_record(clock.end_time)? {
                            let path = catchment.write_history(
                                &target.directory,
                                &target.stem,
                                &record,
                                target.compress_level,
                            )?;
                            if !history.files.contains(&path) {
                                history.files.push(path);
                            }
                        }
                    }
                }
                if let Some(history) = history.as_deref_mut() {
                    // 续跑旁车的窗口快照只在要写续跑的步上更新：周期续跑，或这一段的最后一步。
                    history
                        .session
                        .set_snapshot(clock.write_restart || last_step);
                    if !clock.is_spinup && emit_outputs {
                        push_history(
                            history,
                            templates,
                            &next_states,
                            &outputs,
                            &steps,
                            &initial_totals,
                            time_step_seconds,
                            self.catchment.as_ref(),
                        )?;
                    }
                    // `mt_hist_out`：主 history 之后；预热期不计步也不清零（会话里处理）。
                    if let Some(path) = history.session.push_material(
                        clock.end_time,
                        clock.is_spinup,
                        &mut next_states,
                    )? {
                        history.files.push(path);
                    }
                }
                // 多进程 history：本 rank 只累加；到期把原始累加器 all-gather 给 root，
                // root 的全局会话照单进程路径平均/聚合/写文件。未到期也走一次小消息，
                // 保证所有 rank 的记录调度一致（不一致会在这里报错，而不是静默错位）。
                if let Some(exchange) = exchange.as_deref_mut() {
                    if history.is_some() {
                        let export = history
                            .as_deref_mut()
                            .and_then(|history| history.session.take_export());
                        let schema_bits = history
                            .as_deref()
                            .map_or(0u8, |h| h.session.encode_schema_flags());
                        let due = export.is_some();
                        let raw_at_end = export
                            .as_ref()
                            .is_some_and(|(record, _)| !record.natural_boundary);
                        let payload = encode_history_export(
                            export
                                .as_ref()
                                .map(|(_, accumulators)| accumulators.as_slice()),
                        )?;
                        // Gather 1-byte schema flags alongside history exports so root sees
                        // union of urban/dynamic_lake/etc across all ranks.
                        let gathered_flags = exchange.gather_bytes(&[schema_bits])?;
                        // 只 gather 给 root：全球 31 GB 的原始累加器不能再 broadcast 给每个 rank
                        // （会超过 16 GiB 单帧上限，也浪费 8 倍网络/内存）。
                        let gathered = exchange.gather_bytes(&payload)?;
                        if exchange.is_root() {
                            let gathered_flags = gathered_flags
                                .context("the root did not receive history schema flags")?;
                            let gathered =
                                gathered.context("the root did not receive the history gather")?;
                            let mut exports = parse_history_exports(&gathered, exchange.size())?;
                            ensure!(
                                exports.iter().all(|export| export.is_some() == due),
                                "history record schedules differ across ranks"
                            );
                            if due {
                                let mut accumulators = Vec::new();
                                for export in exports.iter_mut() {
                                    if let Some(mut values) = export.take() {
                                        accumulators.append(&mut values);
                                    }
                                }
                                let writer = writer
                                    .as_deref_mut()
                                    .context("the root has no global history writer")?;
                                if let Some(local) = history.as_deref() {
                                    writer.session.copy_schema_flags_from(&local.session);
                                }
                                for &bits in &gathered_flags {
                                    writer.session.merge_schema_flag_bits(bits);
                                }
                                writer.session.install_accumulators(accumulators)?;
                                if let Some(path) =
                                    writer.session.write_due_record(clock.end_time)?
                                {
                                    writer.files.push(path);
                                }
                            }
                        }
                        if history
                            .as_deref()
                            .is_some_and(|h| h.session.has_material_variables())
                        {
                            let mat_export = history
                                .as_deref_mut()
                                .and_then(|h| h.session.take_material_export());
                            let mat_payload = crate::history::encode_material_export(
                                mat_export
                                    .as_ref()
                                    .map(|(_, nac, patches)| (*nac, patches.as_slice())),
                            );
                            let gathered_mat = exchange.gather_bytes(&mat_payload)?;
                            if exchange.is_root() {
                                let gathered_mat = gathered_mat
                                    .context("the root did not receive material history gather")?;
                                if let Some((nac, global_mat_patches)) =
                                    crate::history::parse_material_exports(
                                        &gathered_mat,
                                        exchange.size(),
                                    )?
                                {
                                    let writer = writer
                                        .as_deref_mut()
                                        .context("the root has no global history writer")?;
                                    if let Some(path) = writer.session.write_due_material_record(
                                        clock.end_time,
                                        nac,
                                        &global_mat_patches,
                                    )? {
                                        writer.files.push(path);
                                    }
                                }
                            }
                        }
                        if due {
                            // 河道 history 累加器在 root 写记录时被 `RiverHistoryWriter` 清零；
                            // worker 没有 writer，必须在这里清成同一状态，否则块旁车的
                            // `hacc_river` 会与 root 不一致（实测 e110 旁车 1 vs 0）。
                            if let Some((river, _)) = self.river.as_mut() {
                                if !exchange.is_root() && raw_at_end {
                                    river.raw_history_at_end = Some(river.history.clone());
                                    if let Some(materials) = river.materials.as_mut() {
                                        materials.snapshot_hist_at_end();
                                    }
                                }
                                river.history.reset();
                                if let Some(materials) = river.materials.as_mut() {
                                    materials.history.reset();
                                }
                            }
                        }
                    }
                }
                timer.mark("history");
                if self.deferred_lai_refresh != Some(steps[0].clock.end_time) {
                    for ((template, state), step) in
                        templates.iter().zip(next_states.iter_mut()).zip(&steps)
                    {
                        crate::refresh_lai(*step, template, state)?;
                    }
                }
                if optimizer.is_some() {
                    // 入口已拒绝"优化 + 遮蔽"，这里每个 patch 都有输出。
                    let forcings = steps.iter().map(|step| step.forcing).collect::<Vec<_>>();
                    let present = outputs.iter().flatten().collect::<Vec<_>>();
                    crate::optimize_baseflow(
                        optimizer.as_mut(),
                        steps[0],
                        &forcings,
                        &next_states,
                        &present,
                        time_step_seconds,
                    )?;
                }
                // 只读视图，按 patch 并行；collect 保持顺序。
                let views = outputs
                    .par_iter()
                    .map(|output| output.as_ref().map(PatchOutput::view))
                    .collect::<Vec<_>>();
                let cache = self
                    .material_forcing
                    .as_ref()
                    .map(|forcing| forcing.cache());
                on_step(
                    &steps,
                    &next_states,
                    &views,
                    &carries,
                    self.river.as_ref().map(|(river, _)| river),
                    cache.as_ref(),
                    self.catchment.as_ref(),
                    exchange.as_deref_mut(),
                )?;
                // 715k 个 PatchOutput 的 Box 若等 Vec 在步末析构，会串行 free 上秒级；
                // 回调之后已经没人引用，直接并行释放（0.1° 全球实测 “other” 占 32%）。
                outputs.par_iter_mut().for_each(|slot| *slot = None);
                timer.mark("lai, optimizer, restarts");
                crate::material::clamp_restart_dust_after_step(
                    steps[0].clock.write_restart,
                    templates,
                    &mut next_states,
                );
                *states = next_states;
                self.clock = next_clock;
                completed += 1;
            }
        })();
        timer.report(completed);
        self.baseflow_optimizer = optimizer;
        result.map(|()| completed)
    }
}

struct LocalPatchSubTimers(Option<[u64; 5]>);

impl Drop for LocalPatchSubTimers {
    fn drop(&mut self) {
        if let Some(acc) = self.0.take() {
            crate::PATCH_SUB_TIMERS.flush_local(&acc);
        }
    }
}

/// `COLM_RS_TIMING=1`：主循环各段的墙钟累计，运行结束时打到标准错误（只为性能剖析，不影响结果）。
struct PhaseTimer {
    last: Option<std::time::Instant>,
    totals: Vec<(&'static str, std::time::Duration)>,
}

impl PhaseTimer {
    fn from_env() -> Self {
        let on = std::env::var_os("COLM_RS_TIMING").is_some_and(|v| v != "0" && !v.is_empty());
        if on {
            crate::PATCH_SUB_TIMERS.reset();
        }
        Self {
            last: on.then(std::time::Instant::now),
            totals: Vec::new(),
        }
    }

    fn mark(&mut self, phase: &'static str) {
        let Some(last) = self.last else { return };
        let now = std::time::Instant::now();
        let elapsed = now - last;
        match self.totals.iter_mut().find(|(name, _)| *name == phase) {
            Some((_, total)) => *total += elapsed,
            None => self.totals.push((phase, elapsed)),
        }
        self.last = Some(now);
    }

    fn report(&self, steps: usize) {
        if self.last.is_none() {
            return;
        }
        let all: f64 = self.totals.iter().map(|(_, d)| d.as_secs_f64()).sum();
        eprintln!("colm-rs timing over {steps} step(s), {all:.1} s in the main loop:");
        for (name, total) in &self.totals {
            let secs = total.as_secs_f64();
            eprintln!(
                "  {name:<26} {secs:8.2} s  {:5.1}%",
                100.0 * secs / all.max(1e-9)
            );
        }
        let [lct_s, mat_s, opt_s, bgc_s, cdr_s] = crate::PATCH_SUB_TIMERS.totals_secs();
        let cpu_sum = lct_s + mat_s + opt_s + bgc_s + cdr_s;
        if cpu_sum > 0.0 {
            eprintln!(
                "  patches soil CPU breakdown (sum={cpu_sum:.2} s across threads): \
                 lct_soil={lct_s:.2}s ({:.1}%) mat_end={mat_s:.2}s ({:.1}%) \
                 optics={opt_s:.2}s ({:.1}%) bgc={bgc_s:.2}s ({:.1}%) cdr={cdr_s:.2}s ({:.1}%)",
                100.0 * lct_s / cpu_sum,
                100.0 * mat_s / cpu_sum,
                100.0 * opt_s / cpu_sum,
                100.0 * bgc_s / cpu_sum,
                100.0 * cdr_s / cpu_sum,
            );
        }
    }
}

/// 多进程 history 到期时发给 root 的载荷：`0`/`1` 表示本 rank 是否到期；到期再带
/// `u32` 个累加器，每个是 `u64` 长度 + [`crate::history::HistoryAccumulator::encode`] 的字节。
fn encode_history_export(export: Option<&[crate::history::HistoryAccumulator]>) -> Result<Vec<u8>> {
    let mut out = vec![u8::from(export.is_some())];
    if let Some(accumulators) = export {
        out.extend_from_slice(&(accumulators.len() as u32).to_le_bytes());
        for accumulator in accumulators {
            let bytes = accumulator.encode()?;
            out.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
            out.extend_from_slice(&bytes);
        }
    }
    Ok(out)
}

/// 解析各 rank 拼接后的 history 导出载荷，长度/版本/边界都由 [`encode_history_export`] 定。
fn parse_history_exports(
    bytes: &[u8],
    ranks: usize,
) -> Result<Vec<Option<Vec<crate::history::HistoryAccumulator>>>> {
    let mut offset = 0usize;
    let mut exports = Vec::with_capacity(ranks);
    for _ in 0..ranks {
        let due = *bytes
            .get(offset)
            .context("the history export payload is truncated")?;
        offset += 1;
        if due == 0 {
            exports.push(None);
            continue;
        }
        ensure!(due == 1, "the history export has an unknown status {due}");
        let count = read_u32(bytes, &mut offset)? as usize;
        let mut accumulators = Vec::with_capacity(count);
        for _ in 0..count {
            let len = read_u64(bytes, &mut offset)?;
            let len = usize::try_from(len).context("a history accumulator is too large")?;
            let end = offset
                .checked_add(len)
                .context("the history export payload overflows usize")?;
            let payload = bytes
                .get(offset..end)
                .context("the history export payload is truncated")?;
            accumulators.push(crate::history::HistoryAccumulator::decode(payload)?);
            offset = end;
        }
        exports.push(Some(accumulators));
    }
    ensure!(
        offset == bytes.len(),
        "the history export payload has trailing bytes"
    );
    Ok(exports)
}

fn read_u32(bytes: &[u8], offset: &mut usize) -> Result<u32> {
    let end = offset
        .checked_add(4)
        .context("history export offset overflow")?;
    let slice = bytes
        .get(*offset..end)
        .context("the history export payload is truncated")?;
    *offset = end;
    Ok(u32::from_le_bytes(slice.try_into().expect("4 bytes")))
}

fn read_u64(bytes: &[u8], offset: &mut usize) -> Result<u64> {
    let end = offset
        .checked_add(8)
        .context("history export offset overflow")?;
    let slice = bytes
        .get(*offset..end)
        .context("the history export payload is truncated")?;
    *offset = end;
    Ok(u64::from_le_bytes(slice.try_into().expect("8 bytes")))
}

/// `hist_out` 的累加：每个网格元先聚合一次近地面诊断，再逐 patch 并行交给会话。
#[allow(clippy::too_many_arguments)]
fn push_history(
    history: &mut super::history::SpatialHistory,
    templates: &[StandardLctRestartTemplate],
    states: &[StandardLctSnowSoilState],
    // 被强迫缺测遮蔽的 patch 没有输出（`None`）。
    outputs: &[Option<crate::PatchOutput>],
    steps: &[PointRuntimeStep],
    initial_totals: &[f64],
    time_step_seconds: f64,
    catchment: Option<&crate::catchment::runtime::CatchmentRuntime>,
) -> Result<()> {
    let reference = |index: usize| {
        let mut reference = crate::history::HistoryReferenceState::from_forcing(
            &steps[index].forcing,
            steps[index].surface_cosine_zenith,
            time_step_seconds,
            initial_totals[index],
        );
        reference.catch_lateral = catchment.is_some();
        reference
    };
    let mut element_of_patch = vec![usize::MAX; templates.len()];
    for (element_index, range) in history.elements.ranges.iter().enumerate() {
        for index in range.clone() {
            ensure!(
                element_of_patch[index] == usize::MAX,
                "patch {index} belongs to two history elements"
            );
            element_of_patch[index] = element_index;
        }
    }
    for (index, &element_index) in element_of_patch.iter().enumerate() {
        ensure!(
            element_index != usize::MAX,
            "patch {index} has no history element"
        );
    }
    // 网格元近地面诊断按网格元并行计算，不再串行构造闭包。
    let element_surfaces = history
        .elements
        .ranges
        .par_iter()
        .map(|range| -> Result<Option<colm_core::HistoryDiagnostics>> {
            // 网格元诊断只用未遮蔽的 patch（`filter = patchmask .and. forcmask_pch`）；
            // 全元都被遮蔽时上游 `CYCLE`，诊断留 `spval`。
            let inputs = range
                .clone()
                .filter_map(|index| {
                    outputs[index].as_ref().map(|output| {
                        (
                            crate::history::patch_surface_input(
                                &templates[index],
                                output,
                                reference(index),
                            ),
                            history.elements.fractions[index],
                        )
                    })
                })
                .collect::<Vec<_>>();
            if inputs.is_empty() {
                Ok(None)
            } else {
                Ok(Some(
                    colm_core::history_diagnostics(crate::history::element_surface_input(&inputs)?)
                        .context("cannot recompute the element near-surface diagnostics")?,
                ))
            }
        })
        .collect::<Result<Vec<_>>>()?;
    let end = steps
        .first()
        .context("a history step needs at least one patch")?
        .clock
        .end_time;
    let overrides_of = |index: usize| catchment.and_then(|c| c.history_overrides(index));
    if let Some(path) = history.session.push_spatial_step(
        end,
        templates,
        states,
        outputs,
        &element_of_patch,
        &element_surfaces,
        &reference,
        &overrides_of,
    )? {
        history.files.push(path);
    }
    history.session.set_element_surface(None);
    Ok(())
}

/// 一个 patch 这一步的 `PointRuntimeStep`：强迫来自映射，天顶角/方位角按 patch 坐标。
fn patch_step(
    clock: colm_core::RuntimeStep,
    forcing: PatchForcing,
    longitude_radians: f64,
    latitude_radians: f64,
    calendar_day: f64,
    surface_calendar_day: f64,
) -> PointRuntimeStep {
    let cosine_zenith = orbital_cosine_zenith(calendar_day, longitude_radians, latitude_radians);
    let runtime = RuntimeForcing {
        air_temperature_k: forcing.t,
        specific_humidity: forcing.q,
        surface_pressure_pa: forcing.psrf,
        bottom_pressure_pa: forcing.pbot,
        convective_precipitation_kg_m2_s: forcing.prc,
        large_scale_precipitation_kg_m2_s: forcing.prl,
        eastward_wind_m_s: forcing.us,
        northward_wind_m_s: forcing.vs,
        downward_longwave_w_m2: forcing.frl,
        shortwave: ShortwaveForcing {
            direct_visible_w_m2: forcing.sols,
            direct_near_infrared_w_m2: forcing.soll,
            diffuse_visible_w_m2: forcing.solsd,
            diffuse_near_infrared_w_m2: forcing.solld,
        },
        solar_in_w_m2: forcing.solarin,
        cosine_zenith,
        air_density_kg_m3: forcing.rhoair,
        boundary_layer_height_m: forcing.hpbl,
    };
    PointRuntimeStep {
        clock,
        forcing: runtime,
        cosine_azimuth: orbital_cosine_azimuth(
            calendar_day,
            longitude_radians,
            latitude_radians,
            cosine_zenith,
        ),
        surface_cosine_zenith: orbital_cosine_zenith(
            surface_calendar_day,
            longitude_radians,
            latitude_radians,
        ),
    }
}

/// 空间算例的运行配置：时间窗口与频率沿用单点的解析，强迫换成网格配置。
#[derive(Debug, Clone)]
pub struct SpatialRuntimeConfig {
    pub start: colm_core::CalendarTime,
    pub end: colm_core::CalendarTime,
    pub spinup_until: colm_core::CalendarTime,
    pub timestep_seconds: f64,
    pub spinup_repeats: usize,
    pub lai_update_schedule: colm_core::LaiUpdateSchedule,
    pub restart_frequency: colm_core::RestartFrequency,
    pub co2_scenario: Co2Scenario,
    pub history_frequency: colm_hist::schedule::HistoryFrequency,
    pub history_grouping: colm_hist::schedule::HistoryGrouping,
    pub forcing: super::forcing::GriddedForcingConfig,
    /// `DEF_Forcing_Interp_Method = 'bilinear'`：强迫到 patch 的映射用 `build_bilinear`，带上
    /// `DEF_domain`（决定哪些强迫行列在块覆盖里）。
    pub bilinear: Option<colm_init::spatial_grid::GridBounds>,
    /// `DEF_USE_Forcing_Downscaling(_Simple)` 与 `DEF_DS_*`。
    pub downscaling: Option<super::downscaling::DownscalingSettings>,
}

impl SpatialRuntimeConfig {
    pub fn read(case_namelist: &std::path::Path) -> Result<Self> {
        let case = crate::read_document(case_namelist, "case")?;
        let forcing_namelist =
            std::path::PathBuf::from(crate::required_string(&case, "DEF_forcing_namelist")?);
        let forcing_document = crate::read_document(&forcing_namelist, "forcing")?;
        // 空间强迫里还没移植的分支：一次列全，默认拒绝（原来它们会被悄悄忽略）。
        let interpolation = match case.get("DEF_Forcing_Interp_Method") {
            Some(colm_namelist::Value::Str(text)) => text.trim().to_owned(),
            Some(other) => anyhow::bail!("DEF_Forcing_Interp_Method must be a string, got {other}"),
            None => "arealweight".to_owned(),
        };
        anyhow::ensure!(
            matches!(interpolation.as_str(), "arealweight" | "bilinear"),
            "unknown DEF_Forcing_Interp_Method = {interpolation:?}; upstream accepts 'arealweight' \
             and 'bilinear'"
        );
        // 双线性的邻格限在 `DEF_domain` 的块覆盖内（upstream-bugs 第 42 条，两侧都已修）。
        let downscaling = super::downscaling::DownscalingSettings::from_case(&case)?;
        let start = crate::simulation_date(&case, "start")?;
        let spinup_until =
            if crate::required_integer(&case, "DEF_simulation_time%spinup_year")? == 0 {
                start
            } else {
                crate::simulation_date(&case, "spinup")?
            };
        let mut forcing = super::forcing::GriddedForcingConfig::from_document(&forcing_document)?;
        forcing.clim_spinup =
            crate::optional_bool_or(&case, "DEF_USE_ClimForcing_for_Spinup", false)?;
        if crate::optional_bool_or(&case, "DEF_USE_CBL_HEIGHT", false)? {
            forcing.enable_cbl(&forcing_document)?;
        }
        Ok(Self {
            start,
            end: crate::simulation_date(&case, "end")?,
            spinup_until,
            timestep_seconds: crate::required_real(&case, "DEF_simulation_time%timestep")?,
            spinup_repeats: usize::try_from(crate::required_integer(
                &case,
                "DEF_simulation_time%spinup_repeat",
            )?)
            .context("DEF_simulation_time%spinup_repeat must be nonnegative")?,
            lai_update_schedule: if crate::optional_bool_or(&case, "DEF_LAI_MONTHLY", true)? {
                colm_core::LaiUpdateSchedule::Monthly
            } else {
                colm_core::LaiUpdateSchedule::EightDay
            },
            restart_frequency: crate::restart_frequency(&case)?,
            co2_scenario: crate::co2_scenario(&case)?,
            history_frequency: crate::history_frequency(&case)?,
            history_grouping: crate::history_grouping(&case)?,
            forcing,
            bilinear: if interpolation == "bilinear" {
                Some(colm_init::spatial_grid::GridBounds {
                    south: crate::required_real(&case, "DEF_domain%edges")?,
                    north: crate::required_real(&case, "DEF_domain%edgen")?,
                    west: crate::required_real(&case, "DEF_domain%edgew")?,
                    east: crate::required_real(&case, "DEF_domain%edgee")?,
                })
            } else {
                None
            },
            downscaling,
        })
    }

    pub fn history_window(&self) -> crate::HistoryWindowSpec {
        crate::HistoryWindowSpec {
            start: self.start,
            spinup_until: self.spinup_until,
            end: self.end,
            timestep_seconds: self.timestep_seconds,
            frequency: self.history_frequency,
            grouping: self.history_grouping,
        }
    }

    pub fn clock(&self) -> Result<RuntimeClock> {
        Ok(RuntimeClock::with_lai_update_schedule(
            self.start,
            self.end,
            self.spinup_until,
            self.timestep_seconds,
            self.spinup_repeats,
            self.lai_update_schedule,
        )?
        .with_restart_frequency(self.restart_frequency))
    }
}

#[test]
fn replicated_river_rejects_each_unsupported_exchange() {
    assert!(check_spmd_river_support(false, false, false).is_ok());
    assert!(check_spmd_river_support(true, false, false).is_err());
    assert!(check_spmd_river_support(false, true, false).is_err());
    assert!(check_spmd_river_support(false, false, true).is_err());
}
