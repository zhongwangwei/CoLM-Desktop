//! Rust runtime orchestration for CoLM.
//!
//! This crate owns executable-stage coordination only.  Numerical kernels stay
//! in `colm-core`, NetCDF POINT forcing stays in `colm-forcing`, and restart
//! serialization stays in `colm-init`; that keeps `colm-init` from becoming a
//! second copy of `colm.x`.

pub mod aerosol;
pub mod assembly;
pub mod baseflow_optimizer;
pub mod bgc;
pub mod bgc_step;
pub mod catchment;
pub mod cdr;
pub mod cdr_data;
pub mod cdr_io;
pub mod emissivity;
pub mod history;
mod history_manifest;
pub mod history_sidecar;
pub mod hybrid;
pub mod hybrid_climate;
pub mod irrigation;
pub mod material;
pub mod material_sidecar;
pub mod methane;
pub mod multi_patch;
pub mod ozone;
pub mod pft;
pub mod physics;
pub mod river;
pub mod spatial;
pub mod spmd;

use std::path::{Path, PathBuf};

use crate::assembly::{StandardLctRestartTemplate, StandardLctStepBinding, SurfaceOpticsStep};
use anyhow::{bail, ensure, Context, Result};
use colm_core::{
    apply_downscaled_runtime_forcing, downscale_forcings, grid_forcing_from_runtime,
    month_day_to_julian, orbital_calendar_day, orbital_cosine_azimuth, orbital_cosine_zenith,
    standard_lct_soil_step, CalendarTime, Co2Scenario, DownscalingSolarGeometry,
    DownscalingTerrain, ForcingDownscalingConfig, ForcingDownscalingInput, LaiUpdateSchedule,
    RestartFrequency, RuntimeClock, RuntimeForcing, RuntimeStep, StandardLctSnowSoilOutput,
    StandardLctSnowSoilState, StandardLctSoilInput, StandardLctSoilOutput, StandardLctSoilState,
};
use colm_forcing::PointForcingSeries;
use colm_namelist::{parse, Document, Value};

/// The POINT subset of the `CoLM.F90` runtime configuration.
#[derive(Debug, Clone, PartialEq)]
pub struct PointRuntimeConfig {
    pub start: CalendarTime,
    pub end: CalendarTime,
    pub spinup_until: CalendarTime,
    pub timestep_seconds: f64,
    pub spinup_repeats: usize,
    pub spinup_replay: bool,
    pub lai_update_schedule: LaiUpdateSchedule,
    pub restart_frequency: RestartFrequency,
    /// `DEF_SSP`：未来 CO2 情景。它只影响 2022 年之后的年份。
    pub co2_scenario: Co2Scenario,
    /// `DEF_HIST_FREQ`。缺省与上游一致是 `none`（不写 history）。
    pub history_frequency: colm_hist::schedule::HistoryFrequency,
    /// `DEF_HIST_groupby`。缺省与上游一致是 `MONTH`。
    pub history_grouping: colm_hist::schedule::HistoryGrouping,
    pub greenwich: bool,
    pub longitude_degrees: f64,
    pub latitude_degrees: f64,
    /// 常数重启里的 `patchlonr`/`patchlatr`。上游主循环的 `coszen`/`cosazi`/本地时间都读它，
    /// 而它的值取决于冷启动是谁写的（Fortran `mkinidata` 是 `(deg*pi)/180`，旧的 Rust
    /// 冷启动是 `deg*(pi/180)`，差 1 ULP）；`None` 时按 [`colm_core::site_radians`] 现算。
    pub site_radians: Option<(f64, f64)>,
    pub forcing_file: PathBuf,
    /// `forc_hgt_u/t/q`：风、温、湿的参考高度。
    ///
    /// 优先级与上游一致（`MOD_Forcing.F90:297-311`）：**强迫文件里的
    /// `reference_height_v/t/q` 优先**，文件里没有才用 `DEF_forcing%HEIGHT_*`
    /// （`nl_forcing_type`，在 **forcing** namelist 里，不是 case namelist）。
    /// 实测 CN-Cng 的文件写着 6/6/6，而 schema 默认是 100/50/50 ——
    /// 用错一套会让 `zol` 差几十倍。
    pub wind_height_m: f64,
    pub temperature_height_m: f64,
    pub humidity_height_m: f64,
    /// `DEF_forcing%HEIGHT_mode`（forcing namelist），见 [`physics::observation_height_mode`]。
    pub observation_height_mode: colm_core::ObservationHeightMode,
    /// `DEF_USE_CBL_HEIGHT`：第 9 个强迫变量的文件（`DEF_forcing%CBL_fprefix`）、变量名与插值方式。
    pub boundary_layer: Option<colm_forcing::BoundaryLayerSource>,
    /// 保留 `DEF_URBAN_RUN` 标志以兼容既有调用。POINT 的降雪合并由文件中的变量决定。
    pub urban_snowfall: bool,
}

/// One fully prepared POINT forcing record for a `CoLM.F90` loop pass.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PointRuntimeStep {
    pub clock: RuntimeStep,
    /// Grid-level forcing prepared by the common reader path.
    pub forcing: RuntimeForcing,
    /// `MOD_OrbCosazi` evaluated from this step's local orbital calendar.
    pub cosine_azimuth: f64,
    /// `CoLMMAIN.F90:2076` 的 `coszen`：`orb_coszen(calendarday(idate))`，
    /// 而 `idate` 已被 `CoLM.F90:480` 的 `TICKTIME` 推到**步末**。
    ///
    /// **不要**用 [`Self::forcing`] 里那个 `cosine_zenith` 顶替：那一个来自
    /// `MOD_Forcing`，是在 `TICKTIME` **之前**按步首时刻算的，用于短波直散拆分与
    /// 地形降尺度。上游确实同时存在这两个值，混用会让 `albland` 的太阳天顶角
    /// 差半个步长 —— 实测 CN-Cng 第 1 天正午 `0.379821` 与 `0.374192`。
    pub surface_cosine_zenith: f64,
}

/// Static terrain data needed to downscale one POINT forcing series.
///
/// The lifetime belongs to restart/surface data owned by the caller; the
/// runtime neither copies it nor lets it leak into the numerical core.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PointDownscalingTemplate<'a> {
    pub grid_surface_elevation_m: f64,
    pub grid_maximum_elevation_m: f64,
    pub reference_height_m: f64,
    pub column_surface_elevation_m: f64,
    pub glacier: bool,
    pub terrain: DownscalingTerrain<'a>,
    pub config: ForcingDownscalingConfig,
}

/// 站点坐标取**单精度**：上游的站点经纬度是 `real(r4)`。
///
/// `mksrfdata` 会为此报 "Latitude mismatch: 44.593299865722656 in data file and
/// 44.593299999999999 in namelist"，随后 `MOD_SingleSrfdata.F90:239`/`:1508`
/// 把站点文件里读出来的值赋回 `SITE_lon_location`/`SITE_lat_location`，**覆盖**
/// namelist 里那个 f64。此后所有几何 —— `MOD_Initialize.F90:325-326` 的
/// `patchlonr/patchlatr`、`MOD_Forcing.F90:790-791` 的 `coszen`/`cosazi`、
/// `MOD_NetSolar` 的 `dlon`、`CoLMMAIN.F90:2076` 与 history 的 `lat`/`lon` ——
/// 用的都是这个被 f32 截断过的值。
///
/// 不论坐标来自 namelist 还是站点文件，都按同一精度计算。
fn site_coordinate_degrees(value: f64) -> f64 {
    f64::from(value as f32)
}

fn check_point_coordinates(lon: f64, lat: f64) -> Result<()> {
    ensure!(
        (-180.0..=360.0).contains(&lon) && (-90.0..=90.0).contains(&lat),
        "invalid POINT coordinates: SITE_lon_location={lon}, SITE_lat_location={lat}"
    );
    Ok(())
}

impl PointRuntimeConfig {
    /// 按本算例的窗口、频率与分组开一个 history 会话。
    ///
    /// 窗口、站点与步长都来自同一份配置，所以调用方不必自己拼 `SimulationWindow` ——
    /// 拼错一个字段（例如把结束时刻写成时长）只会让记录数悄悄不对。
    pub fn history_session(
        &self,
        directory: impl AsRef<Path>,
        stem: impl Into<String>,
    ) -> Result<crate::history::HistorySession> {
        open_history_session(
            HistoryWindowSpec {
                start: self.start,
                spinup_until: if self.spinup_replay {
                    self.start
                } else {
                    self.spinup_until
                },
                end: self.end,
                timestep_seconds: self.timestep_seconds,
                frequency: self.history_frequency,
                grouping: self.history_grouping,
            },
            crate::history::point_dimensions(),
            colm_hist::history::HistorySite {
                latitude_degrees: site_coordinate_degrees(self.latitude_degrees),
                longitude_degrees: site_coordinate_degrees(self.longitude_degrees),
            },
            directory,
            stem,
        )
    }
}

/// 开 history 会话要的时间窗口与调度（单点与空间共用）。
#[derive(Debug, Clone, Copy)]
pub struct HistoryWindowSpec {
    pub start: CalendarTime,
    pub spinup_until: CalendarTime,
    pub end: CalendarTime,
    pub timestep_seconds: f64,
    pub frequency: colm_hist::schedule::HistoryFrequency,
    pub grouping: colm_hist::schedule::HistoryGrouping,
}

/// 按窗口、频率与分组开一个 history 会话。
///
/// 窗口与步长都来自同一份配置，所以调用方不必自己拼 `SimulationWindow` ——
/// 拼错一个字段（例如把结束时刻写成时长）只会让记录数悄悄不对。
pub fn open_history_session(
    spec: HistoryWindowSpec,
    dimensions: colm_hist::history::HistoryDimensions,
    site: colm_hist::history::HistorySite,
    directory: impl AsRef<Path>,
    stem: impl Into<String>,
) -> Result<crate::history::HistorySession> {
    ensure!(
        spec.timestep_seconds.fract() == 0.0,
        "the history schedule needs whole-second timesteps"
    );
    let timestep_seconds = i32::try_from(spec.timestep_seconds as i64)
        .context("the timestep does not fit the history schedule")?;
    let field = |time: CalendarTime| -> Result<(i32, i32, i32)> {
        Ok((
            time.year,
            i32::from(time.julian_day),
            i32::try_from(time.seconds).context("seconds do not fit an i32")?,
        ))
    };
    // 预热期不写 history（见 `hist_out` 的 `itstamp <= ptstamp`），所以记录表从预热
    // 结束处开始；否则调度会等一段永远不会来的记录。
    let history_start = if (spec.start.year, spec.start.julian_day, spec.start.seconds)
        < (
            spec.spinup_until.year,
            spec.spinup_until.julian_day,
            spec.spinup_until.seconds,
        ) {
        begin_style_time(spec.spinup_until)
    } else {
        spec.start
    };
    // 整个窗口都在预热里（LULCC 分段时，预热可以盖过一整段）：这一段不写任何记录。
    let all_spinup = (
        history_start.year,
        history_start.julian_day,
        history_start.seconds,
    ) >= (spec.end.year, spec.end.julian_day, spec.end.seconds);
    let (history_start, frequency) = if all_spinup {
        (spec.start, colm_hist::schedule::HistoryFrequency::None)
    } else {
        (history_start, spec.frequency)
    };
    let (start_year, start_julian_day, start_seconds) = field(history_start)?;
    let (end_year, end_julian_day, end_seconds) = field(spec.end)?;
    crate::history::HistorySession::new(
        dimensions,
        site,
        colm_hist::schedule::SimulationWindow {
            start_year,
            start_julian_day,
            start_seconds,
            end_year,
            end_julian_day,
            end_seconds,
            timestep_seconds,
        },
        frequency,
        spec.grouping,
        directory,
        stem,
    )
}

/// 一次带 history 的运行的产出：走了多少步、写了哪些文件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryRunOutcome {
    pub steps: usize,
    pub files: Vec<PathBuf>,
}

/// One committed `read_forcing → downscale_forcings` runtime hand-off.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DownscaledPointRuntimeStep {
    pub clock: RuntimeStep,
    pub grid_forcing: RuntimeForcing,
    pub forcing: RuntimeForcing,
}

/// The Rust `CoLM.F90 → read_forcing` orchestration for one POINT location.
///
/// Physical patch dispatch is intentionally a separate next layer: this type
/// is the single owner of the clock and of calendar-to-NetCDF forcing lookup,
/// so every later LCT/PFT/PC/urban driver starts from the same prepared state.
#[derive(Debug, Clone)]
pub struct PointRuntime {
    clock: RuntimeClock,
    spinup_replay: bool,
    forcing: PointForcingSeries,
    greenwich: bool,
    longitude_degrees: f64,
    latitude_degrees: f64,
    /// `(patchlonr, patchlatr)`
    site_radians: (f64, f64),
    co2_scenario: Co2Scenario,
    /// `DEF_Optimize_Baseflow`：打开时由它给出每步的 `scale_baseflow`，并在预热期逐年改写。
    baseflow_optimizer: Option<baseflow_optimizer::BaseflowOptimizer>,
    /// `DEF_USE_Forcing_Downscaling(_Simple)`：站点强迫按地形降到列上。
    downscaling: Option<spatial::downscaling::PointDownscaling>,
}

impl PointRuntime {
    /// Opens the configured POINT forcing series once, before stepping.
    pub fn open(config: PointRuntimeConfig) -> Result<Self> {
        check_point_coordinates(config.longitude_degrees, config.latitude_degrees)?;
        Ok(Self {
            clock: RuntimeClock::with_lai_update_schedule(
                config.start,
                config.end,
                config.spinup_until,
                config.timestep_seconds,
                config.spinup_repeats,
                config.lai_update_schedule,
            )?
            .with_restart_frequency(config.restart_frequency)
            .with_spinup_replay(config.spinup_replay)?,
            spinup_replay: config.spinup_replay,
            forcing: colm_forcing::load_point_forcing_with_options(
                &config.forcing_file,
                config.boundary_layer.as_ref(),
                config.urban_snowfall,
            )?,
            greenwich: config.greenwich,
            longitude_degrees: config.longitude_degrees,
            latitude_degrees: config.latitude_degrees,
            site_radians: config.site_radians.unwrap_or((
                colm_core::site_radians(config.longitude_degrees),
                colm_core::site_radians(config.latitude_degrees),
            )),
            co2_scenario: config.co2_scenario,
            baseflow_optimizer: None,
            downscaling: None,
        })
    }

    /// 打开 `DEF_Optimize_Baseflow`：此后积雪分支每步用优化器的 `scale_baseflow`
    /// 覆盖模板里的值，并在预热期累加、逐年更新它。
    #[must_use]
    pub fn with_baseflow_optimizer(
        mut self,
        optimizer: baseflow_optimizer::BaseflowOptimizer,
    ) -> Self {
        self.baseflow_optimizer = Some(optimizer);
        self
    }

    /// 接上站点强迫降尺度（每步用步首的 patch `alb`）。
    #[must_use]
    pub fn with_downscaling(mut self, downscaling: spatial::downscaling::PointDownscaling) -> Self {
        self.downscaling = Some(downscaling);
        self
    }

    /// 降尺度打开时把这一步的站点强迫换成列强迫。
    fn downscaled_step(
        downscaling: Option<&spatial::downscaling::PointDownscaling>,
        (greenwich, longitude_degrees): (bool, f64),
        step: PointRuntimeStep,
        states: &[StandardLctSnowSoilState],
    ) -> Result<PointRuntimeStep> {
        let Some(downscaling) = downscaling else {
            return Ok(step);
        };
        let calendar_day =
            orbital_calendar_day(step.clock.forcing_time, greenwich, longitude_degrees)?;
        downscaling.apply(step, states[0].energy.radiation.albedo, calendar_day)
    }

    pub fn baseflow_optimizer(&self) -> Option<&baseflow_optimizer::BaseflowOptimizer> {
        self.baseflow_optimizer.as_ref()
    }

    /// Advances one CoLM clock pass and prepares its forcing.
    ///
    /// The clock advances only after the forcing lookup succeeds, so a bad
    /// forcing boundary cannot silently skip a model step.
    pub fn next_step(&mut self) -> Result<Option<PointRuntimeStep>> {
        let Some((next_clock, step)) = self.prepared_next_step()? else {
            return Ok(None);
        };
        self.clock = next_clock;
        Ok(Some(step))
    }

    /// Runs the shared POINT loop and commits each clock pass only after its
    /// physics/history callback succeeds.
    ///
    /// LCT, PFT, PC, and urban dispatchers use this one loop rather than each
    /// reproducing `CoLM.F90`'s forcing-to-driver progression.  If a callback
    /// fails, the uncommitted clock remains at that same model step.
    pub fn run<F>(&mut self, mut on_step: F) -> Result<usize>
    where
        F: FnMut(PointRuntimeStep) -> Result<()>,
    {
        let mut completed = 0;
        while let Some((next_clock, step)) = self.prepared_next_step()? {
            on_step(step)?;
            self.clock = next_clock;
            completed += 1;
        }
        Ok(completed)
    }

    /// Runs one persistent Rust model state through the shared POINT loop.
    ///
    /// The next state is committed only after its callback succeeds, alongside
    /// the clock commit in [`Self::run`].  This is the common boundary for
    /// every Rust `CoLMDRIVER` branch: callers do not need to duplicate clock,
    /// forcing, or failure-retry behavior around their own state updates.
    pub fn run_with_state<S, F>(&mut self, state: &mut S, mut on_step: F) -> Result<usize>
    where
        S: Clone,
        F: FnMut(PointRuntimeStep, &mut S) -> Result<()>,
    {
        self.run(|step| {
            let mut next = state.clone();
            on_step(step, &mut next)?;
            *state = next;
            Ok(())
        })
    }

    /// Runs the already ported regular-soil LCT chain from the shared POINT loop.
    ///
    /// `template` supplies static land parameters; its forcing is overwritten
    /// on each pass with the record owned by this runtime.  `state` is only
    /// committed after the physics and output callback both succeed.  This is
    /// intentionally the no-snow regular-soil branch that
    /// [`colm_core::standard_lct_soil_step`] supports today; other CoLM patch
    /// branches must add their own exact core drivers rather than approximating
    /// them here.
    pub fn run_standard_lct<F>(
        &mut self,
        template: StandardLctSoilInput<'_>,
        state: &mut StandardLctSoilState,
        mut on_step: F,
    ) -> Result<usize>
    where
        F: FnMut(PointRuntimeStep, &StandardLctSoilOutput) -> Result<()>,
    {
        self.run_with_state(state, |step, next| {
            let mut input = template;
            input.energy.forcing = step.forcing;
            let output = standard_lct_soil_step(input, next)?;
            on_step(step, &output)
        })
    }

    /// 上游只有一条入口：`CoLMMAIN` 每步无条件 `newsnow`，雪是状态。所以真正跑算例的
    /// 那一支是 [`Self::run_restart_standard_lct_snow`] —— 它带末尾的
    /// 「Preparation for the next time step」。这一支（无雪状态）现在只服务合成算例与
    /// 单元测试，**不做**那一节：它的 `scv`/`snowdp` 恒为 0，`fsno`/`sag` 没有落点，
    /// 而 `lai`/`sai` 的差别在这里已经被装配期的断言钉死。
    ///
    /// Runs an assembled restart template through the whole POINT forcing window.
    ///
    /// This is the layer that was missing: [`StandardLctRestartTemplate`] knows the static
    /// state the restart files own, the POINT loop knows the clock and forcing, and the
    /// per-step [`StandardLctStepBinding`] is what joins them.  The binding is rebuilt on
    /// every pass on purpose: wind, seconds-of-day and longitude are passed straight
    /// through by the kernels rather than recomputed, so a template that carried them
    /// would be one step stale from the second pass on.
    ///
    /// `state` is the caller's, so the same state can be written back out as a restart.
    /// It is committed together with the clock and forcing, which means a failed physics
    /// or output callback leaves all three at the same retryable step.
    pub fn run_restart_standard_lct<F>(
        &mut self,
        template: &StandardLctRestartTemplate,
        state: &mut StandardLctSoilState,
        mut on_step: F,
    ) -> Result<usize>
    where
        F: FnMut(PointRuntimeStep, &StandardLctSoilOutput) -> Result<()>,
    {
        let (greenwich_time, longitude_radians, co2_scenario) =
            (self.greenwich, self.site_radians.0, self.co2_scenario);
        self.run_with_state(state, |step, next| {
            let binding = lct_binding(step, greenwich_time, longitude_radians, co2_scenario)?;
            let output = standard_lct_soil_step(template.input(&binding), next)?;
            on_step(step, &output)
        })
    }

    /// Runs the no-snow branch **and** writes history through the schedule.
    ///
    /// Same loop, same binding, same transaction as [`Self::run_restart_standard_lct`];
    /// the only addition is that each step's post-step state and diagnostics go into
    /// `session`. When the loop ends the session must have consumed its whole schedule —
    /// a run that stops short would otherwise flush a file full of zero-valued records,
    /// which reads exactly like real data.
    pub fn run_restart_standard_lct_with_history<F>(
        &mut self,
        template: &StandardLctRestartTemplate,
        state: &mut StandardLctSoilState,
        session: &mut crate::history::HistorySession,
        mut on_step: F,
    ) -> Result<HistoryRunOutcome>
    where
        F: FnMut(PointRuntimeStep, &StandardLctSoilOutput) -> Result<()>,
    {
        let (greenwich_time, longitude_radians, co2_scenario) =
            (self.greenwich, self.site_radians.0, self.co2_scenario);
        // `deltim` 与 `totwb` 都必须在**闭包外/内核前**取好：前者在 `PointRuntime` 上，
        // 后者是步首的状态（内核会把 `next` 就地改成步末值）。
        let time_step_seconds = self.clock.timestep_seconds();
        // 中途换分组时 `push` 会把上一个文件落盘并返回它的路径 —— 丢掉它会让
        // `outcome.files` 少列文件（实测过：跨月运行只报了二月那一个）。
        let mut files = Vec::new();
        let steps = self.run_with_state(state, |step, next| {
            let binding = lct_binding(step, greenwich_time, longitude_radians, co2_scenario)?;
            // 步首总量用 `totwb` 的**结合顺序**（与步末的 `endwb` 不同，见
            // `colm_core::initial_total_water_storage_mm` 的注释）——
            // `xerr` 就是这两份相减，顺序混用会凭空多出/少掉那一位残差。
            let initial_total_water_mm = colm_core::initial_total_water_storage_mm(
                &next.water,
                next.energy.leaf.canopy_water.total_mm,
                0.0,
                None,
            );
            let output = standard_lct_soil_step(template.input(&binding), next)?;
            // `hist_out` 在 `itstamp <= ptstamp` 时直接返回（`MOD_Hist.F90:225`），连累加都不做：
            // 预热期（含每一轮重复）不产生 history。步末 `itstamp <= ptstamp` 与本步
            // `is_spinup` 在步长整除预热区间时是同一件事。
            if !step.clock.is_spinup {
                if let Some(path) = session.push_lct(
                    step.clock.end_time,
                    template,
                    next,
                    &output,
                    crate::history::HistoryReferenceState::from_forcing(
                        &step.forcing,
                        step.surface_cosine_zenith,
                        time_step_seconds,
                        initial_total_water_mm,
                    ),
                )? {
                    files.push(path);
                }
            }
            on_step(step, &output)
        })?;
        files.extend(session.finish()?);
        ensure!(
            session.remaining() == 0,
            "the run ended with {} history record(s) still unwritten; the window and the \
             schedule disagree",
            session.remaining()
        );
        Ok(HistoryRunOutcome { steps, files })
    }

    /// Runs the snow branch **and** writes history through the schedule.
    ///
    /// The snow sibling of [`Self::run_restart_standard_lct_with_history`].
    pub fn run_restart_standard_lct_snow_with_history<F>(
        &mut self,
        templates: &[StandardLctRestartTemplate],
        states: &mut Vec<StandardLctSnowSoilState>,
        session: &mut crate::history::HistorySession,
        mut on_step: F,
    ) -> Result<HistoryRunOutcome>
    where
        F: FnMut(
            PointRuntimeStep,
            &[StandardLctSnowSoilState],
            &[PatchStepOutput<'_>],
        ) -> Result<()>,
    {
        ensure!(
            templates.len() == states.len() && !templates.is_empty(),
            "every patch needs one template and one state"
        );
        let (greenwich_time, longitude_radians, co2_scenario) =
            (self.greenwich, self.site_radians.0, self.co2_scenario);
        let time_step_seconds = self.clock.timestep_seconds();
        let mut files = Vec::new();
        let mut optimizer = self.baseflow_optimizer.take();
        ensure!(
            optimizer
                .as_ref()
                .is_none_or(|optimizer| optimizer.patch_count() == templates.len()),
            "the baseflow optimizer needs one entry per patch"
        );
        let downscaling = self.downscaling.clone();
        let site = (self.greenwich, self.longitude_degrees);
        let replay = self.spinup_replay;
        let mut previous_cycle = 1;
        let steps = self.run_with_state(states, |step, states| {
            if replay && step.clock.spinup_cycle != previous_cycle {
                for (template, state) in templates.iter().zip(states.iter_mut()) {
                    template.refresh_monthly_leaf_area_index(step.clock.forcing_time, state)?;
                    if let Some(bgc) = &template.bgc {
                        bgc.refresh_replay_sources(step.clock.forcing_time, state)?;
                    }
                }
            }
            previous_cycle = step.clock.spinup_cycle;
            let step = Self::downscaled_step(downscaling.as_ref(), site, step, states)?;
            let binding = lct_binding(step, greenwich_time, longitude_radians, co2_scenario)?;
            // `CoLMDRIVER` 先推进全部 patch，`hist_out` 再逐 patch 累加（`CoLM.F90:512-537`）。
            let mut outputs = Vec::with_capacity(templates.len());
            let mut initial_totals = Vec::with_capacity(templates.len());
            for (index, (template, next)) in templates.iter().zip(states.iter_mut()).enumerate() {
                initial_totals.push(initial_total_water_mm(template, next));
                outputs.push(advance_patch(
                    step,
                    template,
                    &binding,
                    next,
                    optimizer.as_ref().map(|optimizer| optimizer.scale(index)),
                )?);
            }
            crate::material::report_after_patches(templates)?;
            // `hist_out` 在 `itstamp <= ptstamp` 时直接返回（`MOD_Hist.F90:225`），连累加都不做：
            // 预热期（含每一轮重复）不产生 history。步末 `itstamp <= ptstamp` 与本步
            // `is_spinup` 在步长整除预热区间时是同一件事。
            if !step.clock.is_spinup {
                let reference = |total| {
                    crate::history::HistoryReferenceState::from_forcing(
                        &step.forcing,
                        step.surface_cosine_zenith,
                        time_step_seconds,
                        total,
                    )
                };
                // 多 patch：近地面诊断按网格元聚合一次、写给所有 patch（`MOD_Vars_1DAccFluxes.F90:2657-2805`）。
                let element = if templates.len() > 1 {
                    let inputs = templates
                        .iter()
                        .zip(&outputs)
                        .zip(&initial_totals)
                        .map(|((template, output), total)| match output {
                            PatchOutput::Soil(output) => Ok((
                                crate::history::lct_surface_input(
                                    &output.energy,
                                    reference(*total),
                                    &template.physics,
                                ),
                                template.patch_fraction,
                            )),
                            _ => anyhow::bail!(
                                "multi-patch single points are crop sites; patch {} is not soil",
                                template.patch
                            ),
                        })
                        .collect::<Result<Vec<_>>>()?;
                    Some(
                        colm_core::history_diagnostics(crate::history::element_surface_input(
                            &inputs,
                        )?)
                        .context("cannot recompute the element near-surface diagnostics")?,
                    )
                } else {
                    None
                };
                session.set_element_surface(element);
                for (((template, next), output), total) in templates
                    .iter()
                    .zip(states.iter())
                    .zip(&outputs)
                    .zip(&initial_totals)
                {
                    let pushed = push_patch_history(
                        session,
                        step.clock.end_time,
                        template,
                        next,
                        output,
                        reference(*total),
                    )?;
                    if let Some(path) = pushed {
                        files.push(path);
                    }
                }
                session.set_element_surface(None);
            }
            // `mt_hist_out` 与 `flush_Material_Acc`：同一 `hist_out` 里、主 history 之后。
            if let Some(path) =
                session.push_material(step.clock.end_time, step.clock.is_spinup, states)?
            {
                files.push(path);
            }
            for (template, next) in templates.iter().zip(states.iter_mut()) {
                refresh_lai(step, template, next)?;
            }
            optimize_baseflow(
                optimizer.as_mut(),
                step,
                std::slice::from_ref(&step.forcing),
                states,
                &outputs,
                time_step_seconds,
            )?;
            let views = outputs.iter().map(PatchOutput::view).collect::<Vec<_>>();
            on_step(step, states, &views)?;
            crate::material::clamp_restart_dust_after_step(
                step.clock.write_restart,
                templates,
                states,
            );
            Ok(())
        });
        self.baseflow_optimizer = optimizer;
        let steps = match steps {
            Ok(steps) => steps,
            Err(error) => {
                // 上游 abort 时已开始的历史文件只剩文件头；尽力照写，写不出也不掩盖原错误。
                let _ = session.abandon();
                return Err(error);
            }
        };
        files.extend(session.finish()?);
        ensure!(
            session.remaining() == 0,
            "the run ended with {} history record(s) still unwritten; the window and the \
             schedule disagree",
            session.remaining()
        );
        Ok(HistoryRunOutcome { steps, files })
    }

    /// Runs assembled snow-bearing restart templates (one per patch) through the POINT window.
    ///
    /// The no-history sibling of [`Self::run_restart_standard_lct_snow_with_history`]: same clock,
    /// same binding, same transaction.
    pub fn run_restart_standard_lct_snow<F>(
        &mut self,
        templates: &[StandardLctRestartTemplate],
        states: &mut Vec<StandardLctSnowSoilState>,
        mut on_step: F,
    ) -> Result<usize>
    where
        F: FnMut(
            PointRuntimeStep,
            &[StandardLctSnowSoilState],
            &[PatchStepOutput<'_>],
        ) -> Result<()>,
    {
        ensure!(
            templates.len() == states.len() && !templates.is_empty(),
            "every patch needs one template and one state"
        );
        let (greenwich_time, longitude_radians, co2_scenario) =
            (self.greenwich, self.site_radians.0, self.co2_scenario);
        let time_step_seconds = self.clock.timestep_seconds();
        let mut optimizer = self.baseflow_optimizer.take();
        ensure!(
            optimizer
                .as_ref()
                .is_none_or(|optimizer| optimizer.patch_count() == templates.len()),
            "the baseflow optimizer needs one entry per patch"
        );
        let downscaling = self.downscaling.clone();
        let site = (self.greenwich, self.longitude_degrees);
        let replay = self.spinup_replay;
        let mut previous_cycle = 1;
        let steps = self.run_with_state(states, |step, states| {
            if replay && step.clock.spinup_cycle != previous_cycle {
                for (template, state) in templates.iter().zip(states.iter_mut()) {
                    template.refresh_monthly_leaf_area_index(step.clock.forcing_time, state)?;
                    if let Some(bgc) = &template.bgc {
                        bgc.refresh_replay_sources(step.clock.forcing_time, state)?;
                    }
                }
            }
            previous_cycle = step.clock.spinup_cycle;
            let step = Self::downscaled_step(downscaling.as_ref(), site, step, states)?;
            let binding = lct_binding(step, greenwich_time, longitude_radians, co2_scenario)?;
            let mut outputs = Vec::with_capacity(templates.len());
            for (index, (template, next)) in templates.iter().zip(states.iter_mut()).enumerate() {
                let scale = optimizer.as_ref().map(|optimizer| optimizer.scale(index));
                let output = advance_patch(step, template, &binding, next, scale)?;
                refresh_lai(step, template, next)?;
                outputs.push(output);
            }
            crate::material::report_after_patches(templates)?;
            optimize_baseflow(
                optimizer.as_mut(),
                step,
                std::slice::from_ref(&step.forcing),
                states,
                &outputs,
                time_step_seconds,
            )?;
            let views = outputs.iter().map(PatchOutput::view).collect::<Vec<_>>();
            on_step(step, states, &views)?;
            crate::material::clamp_restart_dust_after_step(
                step.clock.write_restart,
                templates,
                states,
            );
            Ok(())
        });
        self.baseflow_optimizer = optimizer;
        steps
    }

    /// Runs POINT forcing through the shared CoLM terrain-downscaling kernel.
    ///
    /// This is deliberately a forcing hand-off, rather than another physics
    /// driver: all later LCT/PFT/PC/urban branches receive one adjusted
    /// [`RuntimeForcing`] without duplicating `MOD_Forcing` mathematics.
    pub fn run_downscaled<F>(
        &mut self,
        template: PointDownscalingTemplate<'_>,
        mut on_step: F,
    ) -> Result<usize>
    where
        F: FnMut(DownscaledPointRuntimeStep) -> Result<()>,
    {
        let greenwich = self.greenwich;
        let longitude_degrees = self.longitude_degrees;
        self.run(|step| {
            let grid = grid_forcing_from_runtime(
                step.forcing,
                template.grid_surface_elevation_m,
                template.grid_maximum_elevation_m,
                template.reference_height_m,
            )?;
            let forcing = apply_downscaled_runtime_forcing(
                step.forcing,
                downscale_forcings(
                    ForcingDownscalingInput {
                        glacier: template.glacier,
                        grid,
                        column_surface_elevation_m: template.column_surface_elevation_m,
                        solar: DownscalingSolarGeometry {
                            calendar_day: orbital_calendar_day(
                                step.clock.forcing_time,
                                greenwich,
                                longitude_degrees,
                            )?,
                            cosine_zenith: step.forcing.cosine_zenith,
                            cosine_azimuth: step.cosine_azimuth,
                        },
                        terrain: template.terrain,
                    },
                    template.config,
                )?,
            );
            on_step(DownscaledPointRuntimeStep {
                clock: step.clock,
                grid_forcing: step.forcing,
                forcing,
            })
        })
    }

    /// Runs a persistent Rust state through the shared downscaled POINT loop.
    ///
    /// State, forcing and clock are committed as one transaction.  A failed
    /// driver/history callback leaves all three at the same retryable step.
    pub fn run_downscaled_with_state<S, F>(
        &mut self,
        template: PointDownscalingTemplate<'_>,
        state: &mut S,
        mut on_step: F,
    ) -> Result<usize>
    where
        S: Clone,
        F: FnMut(DownscaledPointRuntimeStep, &mut S) -> Result<()>,
    {
        self.run_downscaled(template, |step| {
            let mut next = state.clone();
            on_step(step, &mut next)?;
            *state = next;
            Ok(())
        })
    }

    /// Runs the existing regular-soil LCT chain after shared terrain downscaling.
    ///
    /// This retains [`Self::run_standard_lct`]'s intentionally limited
    /// no-snow LCT contract.  Its only new responsibility is selecting the
    /// column forcing before the same `standard_lct_soil_step` call.
    pub fn run_downscaled_standard_lct<F>(
        &mut self,
        downscaling: PointDownscalingTemplate<'_>,
        input_template: StandardLctSoilInput<'_>,
        state: &mut StandardLctSoilState,
        mut on_step: F,
    ) -> Result<usize>
    where
        F: FnMut(DownscaledPointRuntimeStep, &StandardLctSoilOutput) -> Result<()>,
    {
        self.run_downscaled_with_state(downscaling, state, |step, next| {
            let mut input = input_template;
            input.energy.forcing = step.forcing;
            let output = standard_lct_soil_step(input, next)?;
            on_step(step, &output)
        })
    }

    fn prepared_next_step(&self) -> Result<Option<(RuntimeClock, PointRuntimeStep)>> {
        let mut next_clock = self.clock.clone();
        let Some(clock) = next_clock.next_step() else {
            return Ok(None);
        };
        println!("\n{}", clock.progress_line(self.clock.spinup_repeats())?);
        let forcing = self.forcing.runtime_at_calendar_time(
            clock.forcing_time,
            self.greenwich,
            self.longitude_degrees,
            self.latitude_degrees,
            self.site_radians,
        )?;
        let calendar_day =
            orbital_calendar_day(clock.forcing_time, self.greenwich, self.longitude_degrees)?;
        // 步末的太阳天顶角：`CoLMMAIN` 用的是被 `TICKTIME` 推过一步的 `idate`。
        let surface_calendar_day =
            orbital_calendar_day(clock.end_time, self.greenwich, self.longitude_degrees)?;
        Ok(Some((
            next_clock,
            PointRuntimeStep {
                clock,
                cosine_azimuth: orbital_cosine_azimuth(
                    calendar_day,
                    self.site_radians.0,
                    self.site_radians.1,
                    forcing.cosine_zenith,
                ),
                surface_cosine_zenith: orbital_cosine_zenith(
                    surface_calendar_day,
                    self.site_radians.0,
                    self.site_radians.1,
                ),
                forcing,
            },
        )))
    }
}

/// 当步的绑定：forcing、当日秒数、greenwich 标志、经度与 CO2 体积分数。
///
/// 两支（无雪与积雪）共用它，免得各自拼一份而在某个字段上漂开。
fn lct_binding(
    step: PointRuntimeStep,
    greenwich_time: bool,
    longitude_radians: f64,
    co2_scenario: Co2Scenario,
) -> Result<StandardLctStepBinding<'static>> {
    let (month, _) = colm_core::month_day(step.clock.forcing_time)?;
    Ok(StandardLctStepBinding {
        forcing: step.forcing,
        // `MOD_NetSolar.F90:292` 的 `local_secs = idate(3)`，`idate` 同样是步末。
        seconds_of_day: seconds_of_day(step.clock.end_time)?,
        greenwich_time,
        longitude_radians,
        // `MOD_Forcing` 每步按年月查 Mauna Loa 月表，再乘 1e-6 转成体积分数。
        co2_volume_fraction: colm_core::monthly_co2_ppm(
            co2_scenario,
            step.clock.forcing_time.year,
            month,
        )? * 1.0e-6,
        partial_pressures_pa: None,
        flood: None,
        material_ratios: None,
        flood_material: None,
    })
}

/// 一步的 patch 分支输出：规则土壤（植被）或冰川。回调与续跑写出按它分派。
#[derive(Debug, Clone, Copy)]
pub enum PatchStepOutput<'a> {
    Soil(&'a StandardLctSnowSoilOutput),
    Glacier(&'a colm_core::GlacierStepOutput),
    Lake(&'a colm_core::LakeStepOutput),
    Urban(&'a colm_core::UrbanStepOutput),
}

impl PatchStepOutput<'_> {
    /// `fevpa`
    pub fn total_evaporation_kg_m2_s(self) -> f64 {
        match self {
            Self::Soil(output) => output.energy.total_evaporation_kg_m2_s,
            Self::Glacier(output) => output.thermal.fevpa,
            Self::Lake(output) => output.thermal.fevpa,
            Self::Urban(output) => output.thermal.fevpa,
        }
    }

    /// 漫滩回馈的陆面去向：`(fevpg_fld, qinfl_fld)`（mm/s，已按淹没比例折算）。
    /// 只有土壤 patch 会有，其余类型为 0。
    pub fn flood_exchange_mm_s(self) -> (f64, f64) {
        match self {
            Self::Soil(output) => (
                output
                    .energy
                    .flood
                    .map_or(0.0, |flood| flood.evaporation_mm_s),
                output.water.soil.flood_infiltration_mm_s,
            ),
            _ => (0.0, 0.0),
        }
    }

    /// `rnof`：交给河道汇流的总径流（与 history 的 `f_rnof` 同源）。
    pub fn total_runoff_mm_s(self) -> f64 {
        match self {
            Self::Soil(output) => output.water.soil.total_runoff_mm_s,
            Self::Glacier(output) => output.total_runoff_mm_s,
            Self::Lake(output) => output.total_runoff_mm_s,
            Self::Urban(output) => output.rnof,
        }
    }

    /// `rsur`
    pub fn surface_runoff_mm_s(self) -> f64 {
        match self {
            Self::Soil(output) => output.water.soil.surface_runoff_mm_s,
            Self::Glacier(output) => output.surface_runoff_mm_s,
            Self::Lake(output) => output.surface_runoff_mm_s,
            Self::Urban(output) => output.rsur,
        }
    }

    /// `rsub`：冰川分支恒为 0（`CoLMMAIN.F90:1720/1738`）。
    pub fn subsurface_runoff_mm_s(self) -> f64 {
        match self {
            Self::Soil(output) => output.water.soil.subsurface_runoff_mm_s,
            Self::Glacier(_) | Self::Lake(_) => 0.0,
            Self::Urban(output) => output.rnof - output.rsur,
        }
    }
}

/// [`PatchStepOutput`] 的自有版本：一步之内先算、后按引用交出去。
#[derive(Debug, Clone, PartialEq)]
pub enum PatchOutput {
    Soil(Box<StandardLctSnowSoilOutput>),
    /// 动态湖多子步时最后一个子步是干湖：`CoLMMAIN` 的 `xerr` 用的是这个子步开头的 `totwb`
    /// 与子步步长 `deltim_phy`，history 的收支窗口要跟着换。
    DryLakeSubstep {
        output: Box<StandardLctSnowSoilOutput>,
        initial_total_water_mm: f64,
        time_step_seconds: f64,
    },
    Glacier(Box<colm_core::GlacierStepOutput>),
    Lake(Box<colm_core::LakeStepOutput>),
    Urban(Box<colm_core::UrbanStepOutput>),
}

/// 普通步仍需从 patch 输出里带出的诊断量（`rst/rss/gs0sun/gs0sha` 的“保持上一次赋值”）。
///
/// 完整 `PatchOutput` 只给 history/river/optimizer 或 restart/最后一步；其它步在 patch
/// 并行线程里提取这个轻量 carry 后立刻释放输出，避免把 75 万个 Box 留到步末。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PatchOutputCarry {
    pub stomatal_resistance: Option<f64>,
    pub soil_surface_resistance: Option<f64>,
    pub gs0sun: Option<f64>,
    pub gs0sha: Option<f64>,
    /// 强迫缺测遮蔽、整步跳过的 patch：没有输出，carry 保持上一步。
    pub masked: bool,
}

impl PatchOutputCarry {
    pub fn from_output(output: Option<PatchStepOutput<'_>>) -> Self {
        let Some(output) = output else {
            return Self {
                masked: true,
                ..Self::default()
            };
        };
        match output {
            PatchStepOutput::Soil(output) => {
                let leaf = &output.energy.leaf;
                Self {
                    stomatal_resistance: Some(leaf.canopy_stomatal_resistance_s_m),
                    soil_surface_resistance: Some(output.energy.soil_surface_resistance_s_m),
                    gs0sun: leaf.maximum_sunlit_leaf_conductance_umol_m2_s,
                    gs0sha: leaf.maximum_shaded_leaf_conductance_umol_m2_s,
                    masked: false,
                }
            }
            PatchStepOutput::Urban(output) => Self {
                stomatal_resistance: Some(output.thermal.rst),
                soil_surface_resistance: None,
                gs0sun: None,
                gs0sha: None,
                masked: false,
            },
            PatchStepOutput::Glacier(_) | PatchStepOutput::Lake(_) => Self::default(),
        }
    }
}

impl PatchOutput {
    pub fn view(&self) -> PatchStepOutput<'_> {
        match self {
            Self::Soil(output) | Self::DryLakeSubstep { output, .. } => {
                PatchStepOutput::Soil(output)
            }
            Self::Glacier(output) => PatchStepOutput::Glacier(output),
            Self::Lake(output) => PatchStepOutput::Lake(output),
            Self::Urban(output) => PatchStepOutput::Urban(output),
        }
    }
}

/// 按 `patchtype` 跑一步 `CoLMMAIN`，并做完末尾「为下一步准备」的表面光学。
///
/// 冰川（3）：`GLACIER_TEMP/WATER`；之后 `albland` 用的是 `tlai`/`tsai` 折算的冠层，
/// 所以先做光学、再按 `CoLMMAIN.F90:2178-2230` 把植被量清零。
/// 一个 patch 这一步的 history 累加：按分支分派到会话的 `push_*`。
fn push_patch_history(
    session: &mut crate::history::HistorySession,
    end: CalendarTime,
    template: &StandardLctRestartTemplate,
    state: &StandardLctSnowSoilState,
    output: &PatchOutput,
    reference: crate::history::HistoryReferenceState,
) -> Result<Option<PathBuf>> {
    match output {
        PatchOutput::Soil(output) => session.push_lct_snow(end, template, state, output, reference),
        PatchOutput::DryLakeSubstep {
            output,
            initial_total_water_mm,
            time_step_seconds,
        } => {
            let mut reference = reference;
            reference.initial_total_water_mm = *initial_total_water_mm;
            reference.time_step_seconds = *time_step_seconds;
            session.push_lct_snow(end, template, state, output, reference)
        }
        PatchOutput::Glacier(output) => {
            session.push_glacier(end, template, state, output, reference)
        }
        PatchOutput::Lake(output) => session.push_lake(end, template, state, output, reference),
        PatchOutput::Urban(output) => session.push_urban(end, template, state, output, reference),
    }
}

/// `totwb`：上游在 `snl` 重算之后、任何物理步之前取步首总蓄量（`CoLMMAIN.F90:831`），
/// `xerr` 要靠它和步末的 `endwb` 相减。
fn initial_total_water_mm(
    template: &StandardLctRestartTemplate,
    state: &StandardLctSnowSoilState,
) -> f64 {
    let mut total = colm_core::initial_total_water_storage_mm(
        &state.soil_water,
        state.energy.leaf.canopy_water.total_mm,
        state.snow.water_equivalent_kg_m2,
        // `totwb = totwb + waterstorage`（`CoLMMAIN.F90:825`）：施灌之前的库存。
        state
            .irrigation
            .as_ref()
            .map(|irrigation| irrigation.water_storage_mm),
    );
    // `totwb = totwb + wetwat`：VSF 下的湿地（`CoLMMAIN.F90:828-831`）。
    if template.patch_type == 2 && template.physics.variably_saturated_flow {
        total += state.soil_water.wetland_water_mm;
    }
    total
}

#[derive(Default)]
pub(crate) struct PatchSubTimers {
    lct_soil_ns: std::sync::atomic::AtomicU64,
    mat_end_ns: std::sync::atomic::AtomicU64,
    optics_ns: std::sync::atomic::AtomicU64,
    bgc_ns: std::sync::atomic::AtomicU64,
    cdr_ns: std::sync::atomic::AtomicU64,
}

impl PatchSubTimers {
    pub(crate) fn reset(&self) {
        use std::sync::atomic::Ordering::Relaxed;
        self.lct_soil_ns.store(0, Relaxed);
        self.mat_end_ns.store(0, Relaxed);
        self.optics_ns.store(0, Relaxed);
        self.bgc_ns.store(0, Relaxed);
        self.cdr_ns.store(0, Relaxed);
    }

    pub(crate) fn flush_local(&self, local: &[u64; 5]) {
        use std::sync::atomic::Ordering::Relaxed;
        if local[0] != 0 {
            self.lct_soil_ns.fetch_add(local[0], Relaxed);
        }
        if local[1] != 0 {
            self.mat_end_ns.fetch_add(local[1], Relaxed);
        }
        if local[2] != 0 {
            self.optics_ns.fetch_add(local[2], Relaxed);
        }
        if local[3] != 0 {
            self.bgc_ns.fetch_add(local[3], Relaxed);
        }
        if local[4] != 0 {
            self.cdr_ns.fetch_add(local[4], Relaxed);
        }
    }

    pub(crate) fn totals_secs(&self) -> [f64; 5] {
        use std::sync::atomic::Ordering::Relaxed;
        let to_s = |v: &std::sync::atomic::AtomicU64| v.load(Relaxed) as f64 * 1.0e-9;
        [
            to_s(&self.lct_soil_ns),
            to_s(&self.mat_end_ns),
            to_s(&self.optics_ns),
            to_s(&self.bgc_ns),
            to_s(&self.cdr_ns),
        ]
    }
}

pub(crate) static PATCH_SUB_TIMERS: PatchSubTimers = PatchSubTimers {
    lct_soil_ns: std::sync::atomic::AtomicU64::new(0),
    mat_end_ns: std::sync::atomic::AtomicU64::new(0),
    optics_ns: std::sync::atomic::AtomicU64::new(0),
    bgc_ns: std::sync::atomic::AtomicU64::new(0),
    cdr_ns: std::sync::atomic::AtomicU64::new(0),
};

fn advance_patch(
    step: PointRuntimeStep,
    template: &StandardLctRestartTemplate,
    binding: &StandardLctStepBinding<'_>,
    state: &mut StandardLctSnowSoilState,
    // 优化器在场时本 patch 的 `scale_baseflow(ipatch)`。
    baseflow_scale: Option<f64>,
) -> Result<PatchOutput> {
    advance_patch_timed(step, template, binding, state, baseflow_scale, None)
}

pub(crate) fn advance_patch_timed(
    step: PointRuntimeStep,
    template: &StandardLctRestartTemplate,
    binding: &StandardLctStepBinding<'_>,
    state: &mut StandardLctSnowSoilState,
    // 优化器在场时本 patch 的 `scale_baseflow(ipatch)`。
    baseflow_scale: Option<f64>,
    mut sub_ns: Option<&mut [u64; 5]>,
) -> Result<PatchOutput> {
    // `scvold`：上游在 `newsnow` **之前**把 `scv` 抄一份（`CoLMMAIN.F90:814`）。
    let previous_snow_water_equivalent_mm = state.snow.water_equivalent_kg_m2;
    // 材料收支检查要的 `totwb`（与 history 的步首总水量同一个式子）。
    let material_initial_total = template
        .material
        .as_ref()
        .map(|_| initial_total_water_mm(template, state));
    // `update_ozone_data(itstamp, deltim)`：`CoLMDRIVER` 之前。
    template.update_ozone(step.clock.forcing_time, state)?;
    let mut input = baseflow_scaled(template.snow_input(binding), baseflow_scale);
    let deltim = input.energy.interception.time_step_seconds;
    if let Some(snicar) = input.snicar.as_mut() {
        snicar.aerosol_deposition_kg_m2_s = template.aerosol_deposition(step.clock.forcing_time)?;
    }
    input.satellite_emissivity = template.satellite_emissivity(step.clock.forcing_time)?;
    // `CoLM.F90:495-541` 的 BGC 数据更新对所有 patch 都做；非土壤 patch 不跑 `bgc_driver`。
    let end = step.clock.end_time;
    let idate = [
        end.year,
        i32::from(end.julian_day),
        i32::try_from(end.seconds)?,
    ];
    let update_non_soil_bgc = |state: &mut colm_core::StandardLctSnowSoilState| -> Result<()> {
        if let Some(bgc) = &template.bgc {
            bgc.update_non_soil(step.clock.forcing_time, idate, state)?;
        }
        Ok(())
    };
    if template.patch_type == 3 {
        let output = colm_core::glacier_snow_step(input, state)?;
        update_non_soil_bgc(state)?;
        if let Some((material, _)) = &template.material {
            crate::material::glacier_end_of_step(
                material,
                template.worker_ipatch(),
                state,
                &output,
                deltim,
                &step.forcing,
                binding.material_ratios,
            )?;
        }
        template.prepare_surface_optics(
            state,
            SurfaceOpticsStep {
                cosine_zenith: step.surface_cosine_zenith,
                ground_temperature_k: state.surface_temperature_k(),
                momentum_roughness_m: output.thermal.z0m,
                // 冰川上 `fwet_snow` 在上一步末已被清零，本分支不再算它。
                wet_snow_fraction: 0.0,
                previous_snow_water_equivalent_mm,
                ground_snowfall_kg_m2_s: output.snowfall_kg_m2_s,
                air_temperature_k: step.forcing.air_temperature_k,
                lake_top_layer: None,
            },
        )?;
        colm_core::clear_non_soil_patch(
            state,
            step.forcing.air_temperature_k,
            template.physics.variably_saturated_flow,
        );
        return Ok(PatchOutput::Glacier(Box::new(output)));
    }
    if let Some(urban_template) = &template.urban {
        let mut urban = state
            .urban
            .take()
            .context("an urban patch needs its urban state")?;
        let output = colm_core::urban_step(
            input,
            &urban_template.site,
            colm_core::UrbanClock {
                time: step.clock.end_time,
                greenwich: binding.greenwich_time,
                longitude_radians: binding.longitude_radians,
                cosine_zenith: step.forcing.cosine_zenith,
                surface_cosine_zenith: step.surface_cosine_zenith,
            },
            state,
            &mut urban,
        )?;
        update_non_soil_bgc(state)?;
        // 末尾 `alburban` 的结果也是主重启与 history 里的 `alb`/`ssun`/`ssha`/`extkd`。
        let radiation = &mut state.energy.radiation;
        radiation.albedo = urban.radiation.albedo;
        radiation.sunlit_absorption = urban.radiation.sunlit_tree_absorption;
        radiation.shaded_absorption = urban.radiation.shaded_tree_absorption;
        radiation.diffuse_extinction = urban.radiation.diffuse_extinction;
        state.urban = Some(urban);
        return Ok(PatchOutput::Urban(Box::new(output)));
    }
    if let Some(lake) = &template.lake {
        // 水体子步（`CoLMDRIVER.F90:95-99`）：`WATERBODY` 类每个 `deltim` 跑 `ceiling(deltim/1800)` 次
        // `CoLMMAIN`（含末尾的光学准备与非土壤清零），history 取最后一个子步的量；BGC 数据更新
        // 在子步之外。动态湖每个子步开头各自判断干湖（`is_dry_lake` 在 `CoLMMAIN` 里按当时的
        // 湖水重算），干湖子步走土壤分支。
        let waterbody =
            template.land_class == colm_core::waterbody_class(template.physics.land_cover_scheme);
        let substeps = if waterbody {
            (template.physics.timestep_seconds / 1800.0).ceil().max(1.0) as usize
        } else {
            1
        };
        if substeps > 1 {
            let sub = template.with_timestep(template.physics.timestep_seconds / substeps as f64);
            let mut last = None;
            let mut methane_mean = colm_core::methane::driver::LakeSubstepMean::default();
            // 每个干湖或水体子步独立检查质量守恒，交给河道的径流则覆盖整个主步。
            let mut runoff = state
                .material
                .as_ref()
                .map(|track| vec![0.0; track.state.step.len()]);
            for isub in 1..=substeps {
                if isub > 1 {
                    if let (Some(total), Some(track)) = (&mut runoff, &state.material) {
                        for (sum, step) in total.iter_mut().zip(&track.state.step) {
                            *sum += step.rnof_step;
                        }
                    }
                }
                let previous_snow_water_equivalent_mm = state.snow.water_equivalent_kg_m2;
                let mut input = baseflow_scaled(sub.snow_input(binding), baseflow_scale);
                if let Some(snicar) = input.snicar.as_mut() {
                    snicar.aerosol_deposition_kg_m2_s =
                        sub.aerosol_deposition(step.clock.forcing_time)?;
                }
                input.satellite_emissivity = sub.satellite_emissivity(step.clock.forcing_time)?;
                // 干湖子步：与下面单步的干湖分支相同，`totwb` 取本子步开头的。
                if lake.site.is_dry(state) {
                    let initial_total = initial_total_water_mm(&sub, state);
                    let material_total = sub.material.as_ref().map(|_| initial_total);
                    input.energy.ground_temperature.is_dry_lake = true;
                    let output = colm_core::standard_lct_snow_soil_step(input, state)?;
                    if let (Some((material, _)), Some(total)) = (&sub.material, material_total) {
                        crate::material::end_of_step(
                            material,
                            template.worker_ipatch(),
                            template.patch_type,
                            state,
                            &output,
                            &step.forcing,
                            sub.physics.timestep_seconds,
                            total,
                        )?;
                    }
                    colm_core::refill_dry_lake(state)?;
                    let optics = surface_optics_step(
                        step,
                        previous_snow_water_equivalent_mm,
                        state.surface_temperature_k(),
                        &output,
                    );
                    sub.prepare_surface_optics(state, optics)?;
                    // `material_lake_step` 照常跟在这个子步的 `CoLMMAIN` 之后（干湖支在里面判）。
                    if let Some(bgc) = &template.bgc {
                        bgc.lake_methane(
                            idate,
                            &step.forcing,
                            binding.partial_pressures_pa.unwrap_or((
                                step.forcing.bottom_pressure_pa * binding.co2_volume_fraction,
                                step.forcing.bottom_pressure_pa * 0.209,
                            )),
                            state,
                            crate::methane::LakeMethaneSurface::from_dry_lake(&output),
                            lake.site.depth_m,
                            lake.site.dynamic,
                            (isub, substeps),
                            &mut methane_mean,
                        )?;
                    }
                    last = Some(PatchOutput::DryLakeSubstep {
                        output: Box::new(output),
                        initial_total_water_mm: initial_total,
                        time_step_seconds: sub.physics.timestep_seconds,
                    });
                    continue;
                }
                let output = colm_core::lake_snow_step(input, lake.site, state)?;
                if let Some((material, _)) = &template.material {
                    crate::material::lake_end_of_step(
                        material,
                        template.worker_ipatch(),
                        state,
                        &output,
                        sub.physics.timestep_seconds,
                        &step.forcing,
                        lake.site.dynamic,
                        binding.material_ratios,
                        isub == substeps,
                    )?;
                }
                let lake_top_layer = state
                    .lake
                    .as_ref()
                    .map(|lake| (lake.column.thickness_m[0], lake.column.temperature_k[0]));
                sub.prepare_surface_optics(
                    state,
                    SurfaceOpticsStep {
                        cosine_zenith: step.surface_cosine_zenith,
                        ground_temperature_k: state.surface_temperature_k(),
                        momentum_roughness_m: output.thermal.z0m,
                        wet_snow_fraction: 0.0,
                        previous_snow_water_equivalent_mm,
                        ground_snowfall_kg_m2_s: output.snowfall_kg_m2_s,
                        air_temperature_k: step.forcing.air_temperature_k,
                        lake_top_layer,
                    },
                )?;
                colm_core::clear_non_soil_patch(
                    state,
                    step.forcing.air_temperature_k,
                    template.physics.variably_saturated_flow,
                );
                if let Some(bgc) = &template.bgc {
                    bgc.lake_methane(
                        idate,
                        &step.forcing,
                        binding.partial_pressures_pa.unwrap_or((
                            step.forcing.bottom_pressure_pa * binding.co2_volume_fraction,
                            step.forcing.bottom_pressure_pa * 0.209,
                        )),
                        state,
                        crate::methane::LakeMethaneSurface::from_lake(&output),
                        lake.site.depth_m,
                        lake.site.dynamic,
                        (isub, substeps),
                        &mut methane_mean,
                    )?;
                }
                last = Some(PatchOutput::Lake(Box::new(output)));
            }
            if let (Some(total), Some(track)) = (runoff, &mut state.material) {
                for (sum, step) in total.into_iter().zip(&mut track.state.step) {
                    step.rnof_step += sum;
                }
            }
            update_non_soil_bgc(state)?;
            return last.context("a lake step runs at least one WATERBODY substep");
        }
        if lake.site.is_dry(state) {
            // 干湖（`CoLMMAIN.F90:794-799`）：整步走土壤分支（patchtype 仍是 4，THERMAL 的地面湿度、
            // `meltf` 的过冷水、WATER_VSF 的产流都按 `is_dry_lake` 分支），步末由积水重建湖层；
            // 末尾 `patchtype > 2 .and. .not. is_dry_lake` 那一节清零不做，也没有 BGC。
            let mut input = input;
            input.energy.ground_temperature.is_dry_lake = true;
            let output = colm_core::standard_lct_snow_soil_step(input, state)?;
            update_non_soil_bgc(state)?;
            if let (Some((material, _)), Some(total)) = (&template.material, material_initial_total)
            {
                crate::material::end_of_step(
                    material,
                    template.worker_ipatch(),
                    template.patch_type,
                    state,
                    &output,
                    &step.forcing,
                    deltim,
                    total,
                )?;
            }
            // 重建湖层只改几何与湖温，不搬水，材料不动。
            colm_core::refill_dry_lake(state)?;
            // `albland` 仍按 patchtype 4 取湖面反照率，`t_soisno_(1)` 这时是土温（只有 SNICAR 读）。
            let optics = surface_optics_step(
                step,
                previous_snow_water_equivalent_mm,
                state.surface_temperature_k(),
                &output,
            );
            template.prepare_surface_optics(state, optics)?;
            if let Some(bgc) = &template.bgc {
                bgc.lake_methane(
                    idate,
                    &step.forcing,
                    binding.partial_pressures_pa.unwrap_or((
                        step.forcing.bottom_pressure_pa * binding.co2_volume_fraction,
                        step.forcing.bottom_pressure_pa * 0.209,
                    )),
                    state,
                    crate::methane::LakeMethaneSurface::from_dry_lake(&output),
                    lake.site.depth_m,
                    lake.site.dynamic,
                    (1, 1),
                    &mut colm_core::methane::driver::LakeSubstepMean::default(),
                )?;
            }
            return Ok(PatchOutput::Soil(Box::new(output)));
        }
        let output = colm_core::lake_snow_step(input, lake.site, state)?;
        update_non_soil_bgc(state)?;
        if let Some((material, _)) = &template.material {
            crate::material::lake_end_of_step(
                material,
                template.worker_ipatch(),
                state,
                &output,
                deltim,
                &step.forcing,
                lake.site.dynamic,
                binding.material_ratios,
                true,
            )?;
        }
        // 湖面反照率只看 `t_grnd`（`albland` 的 `patchtype >= 4` 支）；`t_soisno_(1)` 换成
        // `t_lake(1)` 那一句只在 SNICAR 下有读者。
        let lake_top_layer = state
            .lake
            .as_ref()
            .map(|lake| (lake.column.thickness_m[0], lake.column.temperature_k[0]));
        template.prepare_surface_optics(
            state,
            SurfaceOpticsStep {
                cosine_zenith: step.surface_cosine_zenith,
                ground_temperature_k: state.surface_temperature_k(),
                momentum_roughness_m: output.thermal.z0m,
                wet_snow_fraction: 0.0,
                previous_snow_water_equivalent_mm,
                // `newsnow_lake` 改写过的 `pg_snow`（`intent(inout)`）。
                ground_snowfall_kg_m2_s: output.snowfall_kg_m2_s,
                air_temperature_k: step.forcing.air_temperature_k,
                lake_top_layer,
            },
        )?;
        colm_core::clear_non_soil_patch(
            state,
            step.forcing.air_temperature_k,
            template.physics.variably_saturated_flow,
        );
        // `material_lake_step`（`CoLMDRIVER.F90:231-232`）：`CoLMMAIN` 返回之后（非土壤清零之后）跑湖泊甲烷。
        if let Some(bgc) = &template.bgc {
            bgc.lake_methane(
                idate,
                &step.forcing,
                binding.partial_pressures_pa.unwrap_or((
                    step.forcing.bottom_pressure_pa * binding.co2_volume_fraction,
                    step.forcing.bottom_pressure_pa * 0.209,
                )),
                state,
                crate::methane::LakeMethaneSurface::from_lake(&output),
                lake.site.depth_m,
                lake.site.dynamic,
                (1, 1),
                &mut colm_core::methane::driver::LakeSubstepMean::default(),
            )?;
        }
        return Ok(PatchOutput::Lake(Box::new(output)));
    }
    let t0 = sub_ns.is_some().then(std::time::Instant::now);
    let output = colm_core::standard_lct_snow_soil_step(input, state)?;
    let t1 = t0.map(|start| {
        if let Some(acc) = sub_ns.as_deref_mut() {
            acc[0] += start.elapsed().as_nanos() as u64;
        }
        std::time::Instant::now()
    });
    if let (Some((material, _)), Some(total)) = (&template.material, material_initial_total) {
        crate::material::end_of_step(
            material,
            template.worker_ipatch(),
            template.patch_type,
            state,
            &output,
            &step.forcing,
            deltim,
            total,
        )?;
    }
    let t2 = t1.map(|start| {
        if let Some(acc) = sub_ns.as_deref_mut() {
            acc[1] += start.elapsed().as_nanos() as u64;
        }
        std::time::Instant::now()
    });
    // 顺序不能反：上游 `hist_out`（`CoLM.F90:537`）在 `CoLMDRIVER`（`:512`）
    // **之后**跑，而末尾那一节在 `CoLMDRIVER` 里面。所以 history 记下的
    // `fsno`/`lai`/`sai` 是**下一步**的值，不是这一步用掉的那一组。
    let optics = surface_optics_step(
        step,
        previous_snow_water_equivalent_mm,
        state.surface_temperature_k(),
        &output,
    );
    template.prepare_surface_optics(state, optics)?;
    let t3 = t2.map(|start| {
        if let Some(acc) = sub_ns.as_deref_mut() {
            acc[2] += start.elapsed().as_nanos() as u64;
        }
        std::time::Instant::now()
    });
    // `CoLMDRIVER.F90:238-244`：土壤 patch 在 `CoLMMAIN`（含末尾的光学准备）之后跑 `bgc_driver`。
    if let Some(bgc) = &template.bgc {
        let cdr_rt = template.cdr.as_ref().map(|(rt, _)| rt.as_ref());
        bgc.step(
            step.clock.forcing_time,
            idate,
            &step.forcing,
            binding.partial_pressures_pa.unwrap_or((
                step.forcing.bottom_pressure_pa * binding.co2_volume_fraction,
                step.forcing.bottom_pressure_pa * 0.209,
            )),
            state,
            &output,
            cdr_rt,
        )?;
        // `mt_land_after_bgc`（`CoLMDRIVER.F90:238-240`）：BGC 这一步算出的矿质氮淋溶
        // 质量在 `bgc_driver` 之后记进材料径流累加器；只有 NH4/NO3 材料参与。
        if let Some((material, _)) = &template.material {
            crate::material::book_bgc_nitrogen_leaching(
                material,
                state,
                bgc.switches,
                template.patch_type,
                deltim,
            )?;
        }
    }
    let t4 = t3.map(|start| {
        if let Some(acc) = sub_ns.as_deref_mut() {
            acc[3] += start.elapsed().as_nanos() as u64;
        }
        std::time::Instant::now()
    });
    if let Some((cdr_runtime, _)) = &template.cdr {
        let atm_pco2_atm = binding
            .partial_pressures_pa
            .map(|(p_co2, _)| p_co2 / 101_325.0)
            .unwrap_or(binding.co2_volume_fraction)
            .max(1.0e-5);
        crate::cdr::step_patch_cdr(cdr_runtime, template, state, idate, deltim, atm_pco2_atm)?;
    }
    if let (Some(start), Some(acc)) = (t4, sub_ns) {
        acc[4] += start.elapsed().as_nanos() as u64;
    }
    Ok(PatchOutput::Soil(Box::new(output)))
}

/// 优化器在场时，本步的 `scale_baseflow` 取它的当前值（上一年末更新过的那个）。
fn baseflow_scaled(
    mut input: colm_core::StandardLctSnowSoilInput<'_>,
    scale: Option<f64>,
) -> colm_core::StandardLctSnowSoilInput<'_> {
    if let Some(scale) = scale {
        input.soil_water.baseflow_scale = scale;
    }
    input
}

/// `ParameterOptimization (idate, deltim, is_spinup)`（`CoLM.F90:709`）：
/// 在 `CoLMDRIVER`、`hist_out`、续跑之后，只在预热期动手。
///
/// `is_spinup` 取本步的值 —— 上游在调用**之后**才判断要不要进入下一轮或结束预热
/// （`:723-736`），所以每一轮的最后一步仍算预热，跨年更新会发生在它上面。
/// `isendofyear` 的步长是 `INT(deltim)`。
fn optimize_baseflow<O: std::borrow::Borrow<PatchOutput>>(
    optimizer: Option<&mut baseflow_optimizer::BaseflowOptimizer>,
    step: PointRuntimeStep,
    // 每个 patch 的强迫：单点只有一份（所有 patch 共用），空间算例每个 patch 一份。
    forcings: &[RuntimeForcing],
    states: &[StandardLctSnowSoilState],
    outputs: &[O],
    time_step_seconds: f64,
) -> Result<()> {
    let Some(optimizer) = optimizer else {
        return Ok(());
    };
    if !step.clock.is_spinup {
        return Ok(());
    }
    for (index, output) in outputs.iter().enumerate() {
        let output = output.borrow().view();
        let forcing = forcings[index.min(forcings.len() - 1)];
        optimizer.accumulate(
            index,
            baseflow_optimizer::BaseflowStep {
                convective_precipitation_kg_m2_s: forcing.convective_precipitation_kg_m2_s,
                large_scale_precipitation_kg_m2_s: forcing.large_scale_precipitation_kg_m2_s,
                total_evaporation_kg_m2_s: output.total_evaporation_kg_m2_s(),
                surface_runoff_mm_s: output.surface_runoff_mm_s(),
                subsurface_runoff_mm_s: output.subsurface_runoff_mm_s(),
                time_step_seconds,
            },
        );
    }
    if colm_core::is_end_of_year(step.clock.end_time, time_step_seconds as u32) {
        let water_tables = states
            .iter()
            .map(|state| state.soil_water.water_table_depth_m)
            .collect::<Vec<_>>();
        optimizer.close_year(&water_tables)?;
    }
    Ok(())
}

/// `LAI_readin` 那一步（`CoLM.F90:595-605`）。
///
/// **位置很讲究**：上游在 `CoLMDRIVER`（含末尾那一节）与 `hist_out` **之后**、
/// `WRITE_TimeVariables` **之前**调它。所以这一步写出的 history 记的还是旧
/// `tlai`/`tsai` 折算出的 `lai`/`sai`，而重启里的 `tlai`/`tsai` 已经是新一个月的
/// —— 本仓库保持同一顺序，`refresh_monthly_leaf_area_index` 只改 `temporal_canopy`，
/// 不动本步已经算好的 `canopy`。
///
/// 月份取**步末**（`CoLM.F90:484` 在 `TICKTIME` 之后算 `month`），所以先把
/// `86400` 的写法退位。
fn refresh_lai(
    step: PointRuntimeStep,
    template: &StandardLctRestartTemplate,
    state: &mut StandardLctSnowSoilState,
) -> Result<()> {
    if !step.clock.update_lai {
        return Ok(());
    }
    template.refresh_monthly_leaf_area_index(
        colm_core::end_of_step_calendar_time(step.clock.end_time),
        state,
    )?;
    Ok(())
}

/// 把一步的输出打包成「准备下一步表面光学」的输入。
///
/// `t_grnd` 取**步末状态**（雪层合并之后），`z0m`、`fwet_snow` 来自步输出，`coszen` 取**步末**那个
/// （[`PointRuntimeStep::surface_cosine_zenith`]），`scvold` 由调用方在**内核动手之前**
/// 读出来。上游也是这么取的：`CoLMMAIN.F90` 的末尾一节用的正是这一步 `THERMAL`
/// 刚写下的全局量，`coszen` 由 `:2076` 按步末的 `idate` 现算。
fn surface_optics_step(
    step: PointRuntimeStep,
    previous_snow_water_equivalent_mm: f64,
    ground_temperature_k: f64,
    output: &colm_core::StandardLctSnowSoilOutput,
) -> SurfaceOpticsStep {
    SurfaceOpticsStep {
        cosine_zenith: step.surface_cosine_zenith,
        // 雪层合并之后的 `t_soisno(snl+1)`，见 [`colm_core::StandardLctSnowSoilState::surface_temperature_k`]。
        ground_temperature_k,
        momentum_roughness_m: output.energy.leaf.momentum_roughness_m,
        wet_snow_fraction: output.energy.leaf.wet_snow_fraction,
        previous_snow_water_equivalent_mm,
        ground_snowfall_kg_m2_s: output.energy.interception.ground_snow_kg_m2_s,
        air_temperature_k: step.forcing.air_temperature_k,
        // 干湖也走这里：`is_dry_lake` 时 `t_soisno_(1)` 仍是土温。
        lake_top_layer: None,
    }
}

/// `MOD_NetSolar.F90:292` 的 `local_secs = idate(3)`：当日秒数，要求落在 `[0, 86400)`。
///
/// **步末的那一天末尾要进位。** 上游的 `idate` 用 `adj2end` 约定（`CoLM.F90:301`），
/// 一天的末尾写成"第二天 00:00"；而时钟交出来的 `end_time` 保留 `86400` 这个
/// "当日末尾"的写法。两者是同一时刻，但只有前者落在 `NetSolar` 的定义域里 ——
/// 直接断言会让每个跨日步都失败（实测跑一次跨月窗口就会撞上）。
fn seconds_of_day(time: CalendarTime) -> Result<i32> {
    ensure!(
        time.seconds <= 86_400,
        "the runtime clock produced {} seconds into a day; NetSolar requires [0, 86400)",
        time.seconds
    );
    Ok(if time.seconds == 86_400 {
        0
    } else {
        time.seconds as i32
    })
}

/// `seconds = 86400` 的日末时刻写成次日 0 秒（`adj2begin`）。
fn begin_style_time(time: CalendarTime) -> CalendarTime {
    if time.seconds < 86_400 {
        return time;
    }
    let days = if colm_core::is_leap_year(time.year) {
        366
    } else {
        365
    };
    if time.julian_day < days {
        CalendarTime {
            year: time.year,
            julian_day: time.julian_day + 1,
            seconds: 0,
        }
    } else {
        CalendarTime {
            year: time.year + 1,
            julian_day: 1,
            seconds: 0,
        }
    }
}

/// Reads the POINT runtime inputs from the same case and forcing namelists that
/// `read_namelist` opens in `CoLM.F90`.
pub fn read_point_runtime_config(case_namelist: impl AsRef<Path>) -> Result<PointRuntimeConfig> {
    let case_namelist = case_namelist.as_ref();
    let case = read_document(case_namelist, "case")?;
    let forcing_namelist = PathBuf::from(required_string(&case, "DEF_forcing_namelist")?);
    let forcing = read_document(&forcing_namelist, "forcing")?;
    let dataset = required_string(&forcing, "DEF_forcing%dataset")?;
    ensure!(
        dataset.eq_ignore_ascii_case("POINT"),
        "Rust PointRuntime requires DEF_forcing%dataset='POINT', got {dataset:?}"
    );
    let forcing_directory = required_string(&forcing, "DEF_dir_forcing")?;
    let forcing_name = required_string(&forcing, "DEF_forcing%fprefix(1)")?;
    // 上游拼的是 `trim(dir_forcing)//'/'//trim(fprefix)`（`metfilename` 自带前导 `/`），所以目录写不写
    // 结尾斜杠都对。桌面端接 CBL 时会把 `DEF_dir_forcing` 改成不带斜杠的公共目录，直接相接就错了。
    let point_file = |name: &str| Path::new(&forcing_directory).join(name.trim_start_matches('/'));
    let forcing_file = point_file(&forcing_name);
    // 单点 CBL：上游第 9 个变量的文件就是 `CBL_fprefix`（POINT 时当完整文件名，
    // `MOD_UserSpecifiedForcing.F90:694-700`），时间上下界与主变量一样取主文件的 `forctime`
    // （`MOD_Forcing.F90` 的 POINT 分支，`CBL_dtime`/`CBL_offset` 不起作用），插值按 `CBL_tintalgo`。
    let boundary_layer = if physics::logical(&case, "DEF_USE_CBL_HEIGHT")? {
        let text = |field: &str, default: &str| -> Result<String> {
            Ok(match forcing.get(field) {
                Some(Value::Str(value)) => value.trim().to_string(),
                Some(other) => bail!("{field} must be a string, got {other:?}"),
                None => default.to_string(),
            })
        };
        // 缺省前缀是上游给 CRUNCEP 用的月文件前缀，POINT 下打不开（上游一样停机）。
        let prefix = text(
            "DEF_forcing%CBL_fprefix",
            "TPHWL6Hrly/clmforc.cruncep.V4.c2011.0.5d.TPQWL.",
        )?;
        let algorithm = text("DEF_forcing%CBL_tintalgo", "linear")?.to_ascii_lowercase();
        let nearest = match algorithm.as_str() {
            "linear" => false,
            "nearest" => true,
            other => bail!(
                "DEF_forcing%CBL_tintalgo = '{other}' is not supported for the POINT boundary-layer \
                 height; use 'linear' or 'nearest'"
            ),
        };
        Some(colm_forcing::BoundaryLayerSource {
            path: point_file(&prefix),
            vname: text("DEF_forcing%CBL_vname", "blh")?,
            nearest,
        })
    } else {
        None
    };
    let (wind_height_m, temperature_height_m, humidity_height_m) =
        observation_heights(&forcing, &forcing_file)?;
    let observation_height_mode = physics::observation_height_mode(&forcing)?;
    let start = simulation_date(&case, "start")?;
    // `spinup_year = 0` 在上游就是"不预热"的写法：`CoLM.F90:315` 判的是
    // `is_spinup = ststamp < ptstamp`，年份 0 永远早于真实起报时刻。
    //
    // 这类算例里 `spinup_month/day/sec` **不参与任何计算**，而它们常常留着上一个
    // 算例的值 —— 实测 `oracle/work/CN-Cng/case.nml` 是 `spinup_day = 365`，按"月内
    // 第几天"根本放不进 `u8`。所以年份为 0 时直接取 `start`，不去解析那三个字段：
    // 否则一个关掉预热的算例会因为死字段而跑不起来。
    let spinup_until = if required_integer(&case, "DEF_simulation_time%spinup_year")? == 0 {
        start
    } else {
        simulation_date(&case, "spinup")?
    };
    // Legacy and remotely rendered cases can supply only SITE_fsitedata.
    let mut lon = required_real(&case, "SITE_lon_location")?;
    let mut lat = required_real(&case, "SITE_lat_location")?;
    if lon == colm_core::MISSING || lat == colm_core::MISSING {
        let path = required_string(&case, "SITE_fsitedata")?;
        ensure!(
            !path.trim().is_empty() && !path.trim().eq_ignore_ascii_case("null"),
            "invalid POINT coordinates: supply SITE_lon_location and SITE_lat_location or SITE_fsitedata"
        );
        let path = case_namelist
            .parent()
            .unwrap_or(Path::new("."))
            .join(path.trim());
        let site =
            netcdf::open(&path).with_context(|| format!("cannot open {}", path.display()))?;
        for (name, value) in [("longitude", &mut lon), ("latitude", &mut lat)] {
            if *value == colm_core::MISSING {
                let variable = site
                    .variable(name)
                    .with_context(|| format!("{} lacks {name}", path.display()))?;
                ensure!(
                    variable.len() == 1,
                    "{} must contain a single {name}",
                    path.display()
                );
                *value = variable.get_value::<f64, _>(..)?;
            }
        }
    }
    check_point_coordinates(lon, lat)?;
    Ok(PointRuntimeConfig {
        start,
        end: simulation_date(&case, "end")?,
        spinup_until,
        spinup_replay: colm_case::spinup_replay_enabled(
            case_namelist.parent().unwrap_or(Path::new(".")),
        )? && required_integer(&case, "DEF_simulation_time%spinup_year")? > 0,
        timestep_seconds: required_real(&case, "DEF_simulation_time%timestep")?,
        spinup_repeats: usize::try_from(required_integer(
            &case,
            "DEF_simulation_time%spinup_repeat",
        )?)
        .context("DEF_simulation_time%spinup_repeat must be nonnegative")?,
        lai_update_schedule: if optional_bool_or(&case, "DEF_LAI_MONTHLY", true)? {
            LaiUpdateSchedule::Monthly
        } else {
            LaiUpdateSchedule::EightDay
        },
        restart_frequency: restart_frequency(&case)?,
        co2_scenario: co2_scenario(&case)?,
        history_frequency: history_frequency(&case)?,
        history_grouping: history_grouping(&case)?,
        greenwich: required_bool(&case, "DEF_simulation_time%greenwich")?,
        // 站点坐标要过一遍 f32（理由见 [`site_coordinate_degrees`]）。原先这里留的是
        // namelist 的 f64：CN-Cng 的 `SITE_lat_location = 44.59330` 与站点文件的
        // `44.593299865722656` 差 1.3e-7 度，于是 `CoLMMAIN.F90:2076` 那个 `coszen`
        // 差 7.8e-10 —— 实测第 1 步重启的 `coszen` 由 `-0.9249790636648033` 变回
        // 上游的 `-0.9249790629433169`（逐位相等），`f_coszen` 同样归位。
        // 白天这一项还会经 `prepare_surface_optics` 进反射率；本步是夜间，所以
        // 其余物理量一个也没动（见 docs/implementation-verification.md 该节）。
        longitude_degrees: site_coordinate_degrees(lon),
        latitude_degrees: site_coordinate_degrees(lat),
        // 由装配方从常数重启读入（`patchlonr`/`patchlatr`），见 [`PointRuntimeConfig::site_radians`]
        site_radians: None,
        forcing_file,
        wind_height_m,
        temperature_height_m,
        humidity_height_m,
        observation_height_mode,
        boundary_layer,
        urban_snowfall: physics::logical(&case, "DEF_URBAN_RUN")?,
    })
}

/// 观测高度：文件里的优先，其次 forcing namelist，最后 schema 声明默认值。
///
/// 三步都与上游一致，见 [`PointRuntimeConfig::wind_height_m`] 的说明。
fn observation_heights(forcing: &Document, forcing_file: &Path) -> Result<(f64, f64, f64)> {
    let namelist = |field: &str| -> Result<f64> {
        match forcing.get(field) {
            Some(Value::Real { text }) => text
                .replace(['d', 'D'], "e")
                .trim_end_matches("_r8")
                .parse()
                .with_context(|| format!("{field} is not a readable real")),
            Some(Value::Int(value)) => Ok(*value as f64),
            Some(other) => bail!("{field} must be a real, got {other:?}"),
            None => match colm_schema::find(field).map(|field| &field.default) {
                Some(colm_schema::Default::Real(text)) => text
                    .replace(['d', 'D'], "e")
                    .trim_end_matches("_r8")
                    .parse()
                    .with_context(|| format!("the declared default for {field} is unreadable")),
                _ => bail!("{field} is missing and has no declared real default"),
            },
        }
    };
    // 文件**不存在**时回落到 namelist：上游总是有那个文件，但本仓库的配置解析在
    // 真实算例之外（测试、界面预览）也要能用。文件存在却读不出来仍然是错误 ——
    // 那说明路径或格式有问题，静默回落会变成"用了另一套观测高度"。
    let file = if forcing_file.is_file() {
        colm_forcing::observation_heights(forcing_file).with_context(|| {
            format!(
                "cannot read the observation heights from {}",
                forcing_file.display()
            )
        })?
    } else {
        colm_forcing::ObservationHeights::default()
    };
    Ok((
        file.wind_m.unwrap_or(namelist("DEF_forcing%HEIGHT_V")?),
        file.temperature_m
            .unwrap_or(namelist("DEF_forcing%HEIGHT_T")?),
        file.humidity_m.unwrap_or(namelist("DEF_forcing%HEIGHT_Q")?),
    ))
}

fn restart_frequency(document: &Document) -> Result<RestartFrequency> {
    match document.get("DEF_WRST_FREQ") {
        None => Ok(RestartFrequency::Never),
        Some(Value::Str(value)) => match value.trim().to_ascii_uppercase().as_str() {
            "NONE" => Ok(RestartFrequency::Never),
            "TIMESTEP" => Ok(RestartFrequency::Timestep),
            "HOURLY" => Ok(RestartFrequency::Hourly),
            "DAILY" => Ok(RestartFrequency::Daily),
            "MONTHLY" => Ok(RestartFrequency::Monthly),
            "YEARLY" => Ok(RestartFrequency::Yearly),
            other => bail!("DEF_WRST_FREQ has unsupported value {other:?}"),
        },
        Some(_) => bail!("DEF_WRST_FREQ must be a string"),
    }
}

/// `DEF_SSP` 缺省时与上游一致地取 `off`。
fn co2_scenario(document: &Document) -> Result<Co2Scenario> {
    match document.get("DEF_SSP") {
        None => Ok(Co2Scenario::Off),
        Some(Value::Str(value)) => Co2Scenario::parse(value),
        Some(_) => bail!("DEF_SSP must be a string"),
    }
}

/// `DEF_HIST_FREQ` 缺省时与上游一致取 `none`。
///
/// 取值由 `colm-hist` 解析：上游遇到不认识的取值只打一句 warning 然后静默不写，
/// 那会让用户拿到一个空目录而不知道原因；这里报错。
fn history_frequency(document: &Document) -> Result<colm_hist::schedule::HistoryFrequency> {
    match document.get("DEF_HIST_FREQ") {
        None => Ok(colm_hist::schedule::HistoryFrequency::None),
        Some(Value::Str(value)) => colm_hist::schedule::HistoryFrequency::parse(value),
        Some(_) => bail!("DEF_HIST_FREQ must be a string"),
    }
}

/// `DEF_HIST_groupby` 缺省时与上游一致取 `MONTH`。
fn history_grouping(document: &Document) -> Result<colm_hist::schedule::HistoryGrouping> {
    match document.get("DEF_HIST_groupby") {
        None => Ok(colm_hist::schedule::HistoryGrouping::Month),
        Some(Value::Str(value)) => colm_hist::schedule::HistoryGrouping::parse(value),
        Some(_) => bail!("DEF_HIST_groupby must be a string"),
    }
}

fn read_document(path: &Path, kind: &str) -> Result<Document> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("cannot read {kind} namelist {}", path.display()))?;
    parse(&text).with_context(|| format!("cannot parse {kind} namelist {}", path.display()))
}

fn simulation_date(document: &Document, prefix: &str) -> Result<CalendarTime> {
    let year = i32::try_from(required_integer(
        document,
        &format!("DEF_simulation_time%{prefix}_year"),
    )?)
    .with_context(|| format!("{prefix} year is outside i32"))?;
    let month = u8::try_from(required_integer(
        document,
        &format!("DEF_simulation_time%{prefix}_month"),
    )?)
    .with_context(|| format!("{prefix} month is outside u8"))?;
    let day = u8::try_from(required_integer(
        document,
        &format!("DEF_simulation_time%{prefix}_day"),
    )?)
    .with_context(|| format!("{prefix} day is outside u8"))?;
    let seconds = u32::try_from(required_integer(
        document,
        &format!("DEF_simulation_time%{prefix}_sec"),
    )?)
    .with_context(|| format!("{prefix} second is outside u32"))?;
    Ok(CalendarTime {
        year,
        julian_day: month_day_to_julian(year, month, day)?,
        seconds,
    })
}

// `required_*`：算例里写了就用算例的，没写就用 `MOD_Namelist.F90` 的声明默认值 ——
// 与 Fortran 读 namelist 的语义一致（未出现的成员保留声明初值）。
//
// 早先这里缺字段就报错。那条规则在黄金算例上看不出问题（模板把每个字段都写全了），
// 但 `colm-cli new` 会**省略等于默认值的字段**（实测 CN-Cng 只写了 `start_year`，
// 没写 `start_month/day/sec`），于是 `colm-cli run --engine rust` 在一个 Fortran
// 能跑的算例上报 "missing numeric field DEF_simulation_time%start_month"。

fn schema_default(field: &str) -> Option<&'static colm_schema::Default> {
    colm_schema::find(field).map(|field| &field.default)
}

fn required_string(document: &Document, field: &str) -> Result<String> {
    match document.get(field) {
        Some(Value::Str(value)) => Ok(value.clone()),
        Some(_) => bail!("{field} must be a string"),
        None => match schema_default(field) {
            Some(colm_schema::Default::Str(value)) => Ok((*value).to_owned()),
            _ => bail!("namelist is missing required field {field}"),
        },
    }
}

fn required_bool(document: &Document, field: &str) -> Result<bool> {
    match document.get(field) {
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => bail!("{field} must be a logical value"),
        None => match schema_default(field) {
            Some(colm_schema::Default::Logical(value)) => Ok(*value),
            _ => bail!("namelist is missing required field {field}"),
        },
    }
}

fn optional_bool_or(document: &Document, field: &str, default: bool) -> Result<bool> {
    match document.get(field) {
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => bail!("{field} must be a logical value"),
        None => Ok(default),
    }
}

fn required_integer(document: &Document, field: &str) -> Result<i64> {
    let value = required_real(document, field)?;
    ensure!(
        value.fract() == 0.0 && value >= i64::MIN as f64 && value <= i64::MAX as f64,
        "{field} must be a finite integer"
    );
    Ok(value as i64)
}

fn required_real(document: &Document, field: &str) -> Result<f64> {
    let value = match document.get(field) {
        Some(value) => value
            .as_f64()
            .with_context(|| format!("{field} must be numeric"))?,
        None => match schema_default(field) {
            Some(colm_schema::Default::Integer(value)) => *value as f64,
            Some(colm_schema::Default::Real(text)) => text
                .replace(['d', 'D'], "e")
                .trim_end_matches("_r8")
                .parse()
                .with_context(|| format!("the declared default for {field} is unreadable"))?,
            _ => bail!("namelist is missing numeric field {field}"),
        },
    };
    ensure!(value.is_finite(), "{field} must be finite");
    Ok(value)
}

/// 删掉测试用的临时目录。与 `colm_init::remove_test_tree` 同一个东西、同一个理由
/// （两个 crate 互不依赖，所以各留一份）：
///
/// 测试用 `netcdf::open` 打开的 `Dataset` 大多活到函数末尾，清理时目录里仍有本进程
/// 打开着的文件。unix 允许删打开着的文件，Windows 不允许 —— `rust (windows-latest)`
/// 上 `history_tests.rs` 一次红了 9 个，全是 `Os { code: 32 }`。
///
/// 权衡：**unix 上失败仍然是失败**，Windows 上打印出来但不失败（临时目录留在系统
/// temp 里）。这个 helper 不校验任何物理量，所以放宽它不改变任何断言的口径。
#[cfg(test)]
pub(crate) fn remove_test_tree(root: impl AsRef<std::path::Path>) {
    let root = root.as_ref();
    let Err(error) = std::fs::remove_dir_all(root) else {
        return;
    };
    if cfg!(windows) {
        eprintln!("Windows: 临时目录没清掉 {}: {error}", root.display());
    } else {
        panic!("cannot remove {}: {error}", root.display());
    }
}

#[cfg(test)]
pub(crate) fn urban_diagnostic_output() -> colm_core::UrbanStepOutput {
    colm_core::UrbanStepOutput {
        precipitation: colm_core::PrecipitationState {
            convective_rain_kg_m2_s: 0.0,
            convective_snow_kg_m2_s: 0.0,
            large_scale_rain_kg_m2_s: 0.0,
            large_scale_snow_kg_m2_s: 0.0,
            precipitation_temperature_k: 290.0,
            new_snow_bulk_density_kg_m3: 100.0,
            liquid_fraction: 1.0,
        },
        shortwave: colm_core::UrbanNetSolarFluxes {
            reflected_w_m2: 0.0,
            vegetation_absorbed_w_m2: 0.0,
            vegetation_par_w_m2: 0.0,
            roof_absorbed_w_m2: 0.0,
            sunlit_wall_absorbed_w_m2: 0.0,
            shaded_wall_absorbed_w_m2: 0.0,
            impervious_absorbed_w_m2: 0.0,
            pervious_absorbed_w_m2: 0.0,
            lake_absorbed_w_m2: 0.0,
            reflected_direct_visible_w_m2: 0.0,
            reflected_diffuse_visible_w_m2: 0.0,
            reflected_direct_near_infrared_w_m2: 0.0,
            reflected_diffuse_near_infrared_w_m2: 0.0,
            local_noon: colm_core::LocalNoonShortwave {
                direct_visible_w_m2: 0.0,
                diffuse_visible_w_m2: 0.0,
                direct_near_infrared_w_m2: 0.0,
                diffuse_near_infrared_w_m2: 0.0,
                reflected_direct_visible_w_m2: 0.0,
                reflected_diffuse_visible_w_m2: 0.0,
                reflected_direct_near_infrared_w_m2: 0.0,
                reflected_diffuse_near_infrared_w_m2: 0.0,
            },
        },
        thermal: colm_core::UrbanThermalOutput {
            rss: 516.0,
            rst: 80.0,
            tref: 290.0,
            qref: 0.008,
            trad: 290.0,
            z0m: 0.1,
            ustar: 0.3,
            fm: 1.0,
            fh: 1.0,
            fq: 1.0,
            t_grnd: 290.0,
            ..Default::default()
        },
        sabvsun: 0.0,
        qintr: 0.0,
        qdrip: 0.0,
        rsur: 0.0,
        rnof: 0.0,
        qinfl: 0.0,
        qcharge: 0.0,
        xerr: 0.0,
        zerr: 0.0,
        urb_irrig: 0.0,
        qref: 0.5,
        h2osoi: vec![0.0; 10],
        wat: 0.0,
        initial_total_water_mm: 0.0,
        fwet_snow: 0.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn directory(label: &str) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("colm-runtime-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn write_case(path: &Path, forcing: &Path, forcing_dir: &str, dataset: &str) {
        write_case_window(path, forcing, forcing_dir, dataset, 1800);
    }

    /// 与 `write_case` 相同，但窗口末秒可调 —— 多步驱动测试要跑不止一个时间步。
    fn write_case_window(
        path: &Path,
        forcing: &Path,
        forcing_dir: &str,
        dataset: &str,
        end_sec: u32,
    ) {
        write_case_span(path, forcing, forcing_dir, dataset, 1, 0, 1, 1, end_sec);
    }

    /// 起止都可跨月跨日 —— 跨分组边界的用例需要它。
    #[allow(clippy::too_many_arguments)]
    fn write_case_span(
        path: &Path,
        forcing: &Path,
        forcing_dir: &str,
        dataset: &str,
        start_day: u32,
        start_sec: u32,
        end_month: u32,
        end_day: u32,
        end_sec: u32,
    ) {
        std::fs::write(
            path,
            format!(
                "&nl_colm\n DEF_forcing_namelist='{}'\n DEF_simulation_time%start_year=2008\n DEF_simulation_time%start_month=1\n DEF_simulation_time%start_day={start_day}\n DEF_simulation_time%start_sec={start_sec}\n DEF_simulation_time%end_year=2008\n DEF_simulation_time%end_month={end_month}\n DEF_simulation_time%end_day={end_day}\n DEF_simulation_time%end_sec={end_sec}\n DEF_simulation_time%spinup_year=0\n DEF_simulation_time%spinup_month=1\n DEF_simulation_time%spinup_day=1\n DEF_simulation_time%spinup_sec=0\n DEF_simulation_time%spinup_repeat=0\n DEF_simulation_time%timestep=1800.\n DEF_simulation_time%greenwich=.false.\n DEF_LAI_MONTHLY=.true.\n DEF_WRST_FREQ='none'\n DEF_HIST_FREQ='none'\n DEF_HIST_groupby='MONTH'\n SITE_lon_location=113.0\n SITE_lat_location=23.0\n /\n",
                forcing.display()
            ),
        )
        .unwrap();
        std::fs::write(
            forcing,
            format!(
                "&nl_colm_forcing\n DEF_dir_forcing='{}'\n DEF_forcing%dataset='{}'\n DEF_forcing%fprefix(1)='CN-Cng_2008-2009_FLUXNET2015_Met.nc'\n /\n",
                forcing_dir, dataset
            ),
        )
        .unwrap();
    }

    #[test]
    fn legacy_point_cases_resolve_missing_coordinates_before_calendar_math() {
        let root = directory("point-site-coordinates");
        let case = root.join("case.nml");
        write_case(&case, &root.join("forcing.nml"), "/unused/", "POINT");
        let original = std::fs::read_to_string(&case).unwrap();
        let missing = original.replace("SITE_lon_location=113.0", "SITE_fsitedata='site.nc'");
        let mut site = netcdf::create(root.join("site.nc")).unwrap();
        site.add_variable::<f64>("longitude", &[])
            .unwrap()
            .put_value(11.3175, ())
            .unwrap();
        site.close().unwrap();
        for coord in ["", "SITE_lon_location=-1.e36"] {
            std::fs::write(
                &case,
                missing.replace("SITE_fsitedata", &format!("{coord}\n SITE_fsitedata")),
            )
            .unwrap();
            let cfg = read_point_runtime_config(&case).unwrap();
            assert_eq!(cfg.longitude_degrees, site_coordinate_degrees(11.3175));
            assert_eq!(cfg.latitude_degrees, 23.0);
        }
        for text in [
            missing.replace("site.nc", "null"),
            original.replace("113.0", "-1.e36"),
        ] {
            std::fs::write(&case, text).unwrap();
            assert!(read_point_runtime_config(&case)
                .unwrap_err()
                .to_string()
                .contains("invalid POINT coordinates"));
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn disabled_spinup_ignores_replay_but_still_validates_the_file() {
        let root = directory("disabled-spinup-replay");
        let case = root.join("case.nml");
        write_case_window(&case, &root.join("forcing.nml"), "/unused/", "POINT", 3600);
        std::fs::write(
            root.join("spinup.nml"),
            "&nl_colm_spinup\n replay_start=.true.\n /\n",
        )
        .unwrap();
        let config = read_point_runtime_config(&case).unwrap();
        assert!(!config.spinup_replay);
        assert_eq!(config.spinup_until, config.start);
        std::fs::write(
            root.join("spinup.nml"),
            "&nl_colm_spinup\n replay_start='invalid'\n /\n",
        )
        .unwrap();
        assert!(read_point_runtime_config(&case).is_err());
    }

    #[test]
    fn config_uses_the_native_case_and_forcing_namelist_split() {
        let root = directory("config");
        let case = root.join("case.nml");
        let forcing = root.join("forcing.nml");
        write_case(&case, &forcing, "/data/", "POINT");
        let config = read_point_runtime_config(&case).unwrap();
        assert_eq!(
            config.start,
            CalendarTime {
                year: 2008,
                julian_day: 1,
                seconds: 0
            }
        );
        assert_eq!(
            config.forcing_file,
            PathBuf::from("/data/CN-Cng_2008-2009_FLUXNET2015_Met.nc")
        );
        assert_eq!(config.lai_update_schedule, LaiUpdateSchedule::Monthly);
        assert_eq!(config.restart_frequency, RestartFrequency::Never);
        assert!(!config.greenwich);
    }

    #[test]
    fn config_passes_the_eight_day_lai_cadence_to_the_shared_clock() {
        let root = directory("lai-cadence");
        let case = root.join("case.nml");
        let forcing = root.join("forcing.nml");
        write_case(&case, &forcing, "/data/", "POINT");
        let contents = std::fs::read_to_string(&case).unwrap();
        std::fs::write(
            &case,
            contents.replace("DEF_LAI_MONTHLY=.true.", "DEF_LAI_MONTHLY=.false."),
        )
        .unwrap();
        assert_eq!(
            read_point_runtime_config(&case)
                .unwrap()
                .lai_update_schedule,
            LaiUpdateSchedule::EightDay
        );
    }

    #[test]
    fn config_parses_the_restart_cadence_shared_with_the_clock() {
        let root = directory("restart-cadence");
        let case = root.join("case.nml");
        let forcing = root.join("forcing.nml");
        write_case(&case, &forcing, "/data/", "POINT");
        let contents = std::fs::read_to_string(&case).unwrap();
        std::fs::write(
            &case,
            contents.replace("DEF_WRST_FREQ='none'", "DEF_WRST_FREQ='monthly'"),
        )
        .unwrap();
        assert_eq!(
            read_point_runtime_config(&case).unwrap().restart_frequency,
            RestartFrequency::Monthly
        );
    }

    #[test]
    fn config_uses_colms_monthly_lai_default_when_the_field_is_absent() {
        let root = directory("lai-default");
        let case = root.join("case.nml");
        let forcing = root.join("forcing.nml");
        write_case(&case, &forcing, "/data/", "POINT");
        let contents = std::fs::read_to_string(&case).unwrap();
        std::fs::write(&case, contents.replace(" DEF_LAI_MONTHLY=.true.\n", "")).unwrap();
        assert_eq!(
            read_point_runtime_config(&case)
                .unwrap()
                .lai_update_schedule,
            LaiUpdateSchedule::Monthly
        );
    }

    #[test]
    fn point_runtime_reads_one_shared_clock_and_forcing_step() {
        let root = directory("step");
        let case = root.join("case.nml");
        let forcing = root.join("forcing.nml");
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/Forcing");
        let source_dir = format!("{}/", source.display());
        write_case(&case, &forcing, &source_dir, "POINT");
        let mut runtime = PointRuntime::open(read_point_runtime_config(&case).unwrap()).unwrap();
        let mut steps = Vec::new();
        assert_eq!(
            runtime
                .run(|step| {
                    steps.push(step);
                    Ok(())
                })
                .unwrap(),
            1
        );
        assert_eq!(steps[0].clock.index, 1);
        assert_eq!(steps[0].clock.forcing_time.seconds, 0);
        assert!(steps[0].forcing.air_temperature_k.is_finite());
        assert!(runtime.next_step().unwrap().is_none());
    }

    #[test]
    fn shared_run_loop_does_not_commit_a_failed_physics_step() {
        let root = directory("transaction");
        let case = root.join("case.nml");
        let forcing = root.join("forcing.nml");
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/Forcing");
        let source_dir = format!("{}/", source.display());
        write_case(&case, &forcing, &source_dir, "POINT");
        let mut runtime = PointRuntime::open(read_point_runtime_config(&case).unwrap()).unwrap();
        assert!(runtime.run(|_| bail!("physics failed")).is_err());
        assert_eq!(runtime.next_step().unwrap().unwrap().clock.index, 1);
    }

    #[test]
    fn shared_state_and_clock_commit_together_after_a_successful_step() {
        let root = directory("state-transaction");
        let case = root.join("case.nml");
        let forcing = root.join("forcing.nml");
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/Forcing");
        let source_dir = format!("{}/", source.display());
        write_case(&case, &forcing, &source_dir, "POINT");
        let mut runtime = PointRuntime::open(read_point_runtime_config(&case).unwrap()).unwrap();
        let mut state = 0_u8;

        assert!(runtime
            .run_with_state(&mut state, |_, next| {
                *next += 1;
                bail!("history write failed")
            })
            .is_err());
        assert_eq!(state, 0);

        assert_eq!(
            runtime
                .run_with_state(&mut state, |_, next| {
                    *next += 1;
                    Ok(())
                })
                .unwrap(),
            1
        );
        assert_eq!(state, 1);
        assert!(runtime.next_step().unwrap().is_none());
    }

    /// 装配层测试用的那套物理参数；这里只需一份，避免第二个测试抄一遍三十多个字段。
    fn land_physics() -> crate::assembly::LandPhysicsParameters {
        crate::assembly::LandPhysicsParameters {
            use_pft: false,
            use_pc: false,
            bgc: None,
            irrigation: None,
            land_class_overrides: colm_core::LandClassOverrideTable::new(),
            pft_overrides: Vec::new(),
            soil_stress: None,
            dynamic_wetland: false,
            dynamic_lake: false,
            snicar: false,
            aerosol_readin: false,
            aerosol_climatology: false,
            satellite_emissivity: false,
            hydraulic_model: colm_core::HydraulicModel::VanGenuchten,
            variably_saturated_flow: false,
            plant_hydraulics: false,
            urban_run: false,
            river_lake_flow_build: false,
            catch_lateral: false,
            plant_hydraulic_parameters: colm_core::PlantHydraulicParameters::default(),
            plant_hydraulic_overrides: colm_core::PlantHydraulicOverrideTable::new(),
            ozone: None,
            vegetation_snow: false,
            split_soil_snow: false,
            interception_scheme: colm_core::InterceptionScheme::CoLM2014,
            land_cover_scheme: colm_core::LandCoverScheme::Igbp,
            root_fraction_scheme: colm_core::RootFractionScheme::SchenkJackson,
            timestep_seconds: 1800.0,
            precipitation_scheme: colm_core::PrecipitationPhaseScheme::AirTemperature,
            surface_resistance_scheme: 1,
            stress_scheme: 1,
            surface_layer_scheme: colm_core::SurfaceLayerScheme::Standard,
            thermal_conductivity_scheme: colm_core::ThermalConductivityScheme::Johansen,
            observation_height_mode: colm_core::ObservationHeightMode::Absolute,
            stomata: colm_core::StomataOptions {
                use_medlyn: true,
                use_wue: false,
                medlyn_g1_override: None,
                medlyn_g0_override: None,
                wue_lambda_override: None,
                ball_berry_slope_override: None,
                ball_berry_intercept_override: None,
            },
            soil_ice_impedance: 6.0,
            snow_irreducible_saturation: 0.033,
            impermeable_porosity: 0.05,
            ponding_limit_mm: 5.0,
            wetland_water_capacity_mm: 200.0,
            minimum_soil_potential_mm: -1.0e8,
            maximum_dew_mm: 0.1,
            maximum_transpiration_mm_s: 0.001,
            surface_temperature_factor: 0.5,
            crank_nicolson_factor: 0.5,
            soil_roughness_m: 0.01,
            snow_cover_exponent: 1.0,
            supercool_water: true,
            snow_roughness_m: 0.0024,
            wind_height_m: 30.0,
            temperature_height_m: 30.0,
            humidity_height_m: 30.0,
            vaporization_heat_j_kg: 2.5104e6,
            sprinkler_irrigation_kg_m2_s: 0.0,
            runoff_scheme: crate::assembly::StandardLctRunoffScheme::Topmodel,
            topmodel_decay_tuning: 0.1,
            topmodel_method: 0,
        }
    }

    fn assembled_template(
        fixture: &colm_init::fixtures::SyntheticRestart,
    ) -> crate::assembly::StandardLctRestartTemplate {
        crate::assembly::assemble_standard_lct_template(
            &crate::assembly::RestartStateFiles {
                constant: fixture.constant.block.clone(),
                time: fixture.time.block.clone(),
            },
            1,
            land_physics(),
        )
        .unwrap()
    }

    /// 装配好的模板 + 真实 POINT 强迫 + 三步窗口：这是整条链第一次真的跑起来。
    ///
    /// 用真实强迫而不是合成常量场，是为了让「每步的绑定真的刷新了」这句话有内容：
    /// 合成常量强迫下秒偏移与气温都不变，装配层漏刷也看不出来。
    #[test]
    fn an_assembled_restart_template_runs_several_point_steps() {
        let root = directory("restart-driver");
        let case = root.join("case.nml");
        let forcing_namelist = root.join("forcing.nml");
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/Forcing");
        let source_dir = format!("{}/", source.display());
        // 00:00 起、1800 s 一步、走到 01:30，即三步。
        write_case_window(&case, &forcing_namelist, &source_dir, "POINT", 5400);

        let fixture = colm_init::fixtures::SyntheticRestart::write(root.join("restart")).unwrap();
        let template = assembled_template(&fixture);
        let mut runtime = PointRuntime::open(read_point_runtime_config(&case).unwrap()).unwrap();
        let mut state = template.state();
        let initial = state.temperature_k.clone();
        let mut observed = Vec::new();
        let steps = runtime
            .run_restart_standard_lct(&template, &mut state, |step, output| {
                // 从 output 取，而不是从 state：state 正被这次调用可变借用。
                observed.push((
                    step.clock.index,
                    step.clock.forcing_time.seconds,
                    step.forcing.air_temperature_k,
                    output.water.total_runoff_mm_s,
                    output.energy.ground.temperature_k[0],
                ));
                Ok(())
            })
            .unwrap();

        assert_eq!(steps, 3, "the 01:30 window is three half-hour steps");
        assert_eq!(
            observed.iter().map(|entry| entry.1).collect::<Vec<_>>(),
            vec![0, 1800, 3600],
            "the per-step binding must refresh seconds-of-day"
        );
        assert_eq!(
            observed.iter().map(|entry| entry.0).collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
        // 真实强迫的气温逐步变化，绑定的 forcing 也就必须跟着换。
        assert!(
            observed.iter().any(|entry| entry.2 != observed[0].2),
            "the forcing never changed across the window"
        );
        assert!(observed
            .iter()
            .all(|entry| entry.3.is_finite() && entry.3 >= 0.0));
        // 三十分钟确实推动了土壤柱，且没有跑飞。
        assert!(
            state
                .temperature_k
                .iter()
                .zip(&initial)
                .all(|(now, before)| now.is_finite() && (now - before).abs() > 0.0),
            "the soil column did not move"
        );
        assert!(runtime.next_step().unwrap().is_none());
    }

    /// 输出回调失败时，状态与时钟必须一起回滚 —— 否则重试会从一个已经推进的柱子里开始。
    #[test]
    fn a_failed_output_callback_rolls_the_restart_state_back() {
        let root = directory("restart-rollback");
        let case = root.join("case.nml");
        let forcing_namelist = root.join("forcing.nml");
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/Forcing");
        let source_dir = format!("{}/", source.display());
        write_case_window(&case, &forcing_namelist, &source_dir, "POINT", 5400);
        let fixture = colm_init::fixtures::SyntheticRestart::write(root.join("restart")).unwrap();
        let template = assembled_template(&fixture);
        let mut runtime = PointRuntime::open(read_point_runtime_config(&case).unwrap()).unwrap();
        let mut state = template.state();
        let before = state.temperature_k.clone();
        assert!(runtime
            .run_restart_standard_lct(&template, &mut state, |_, _| bail!("history failed"))
            .is_err());
        assert_eq!(
            state.temperature_k, before,
            "a failed step must not advance the soil column"
        );
        assert_eq!(runtime.next_step().unwrap().unwrap().clock.index, 1);
    }

    /// 积雪分支跑多步：与无雪那条走同一个 POINT 循环与同一份绑定。
    #[test]
    fn an_assembled_snow_template_runs_several_point_steps() {
        let root = directory("snow-driver");
        let case = root.join("case.nml");
        let forcing_namelist = root.join("forcing.nml");
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/Forcing");
        let source_dir = format!("{}/", source.display());
        write_case_window(&case, &forcing_namelist, &source_dir, "POINT", 5400);
        let fixture = colm_init::fixtures::SyntheticRestart::write_with_snow(
            root.join("restart"),
            colm_init::fixtures::SyntheticSnow {
                depth_m: 0.15,
                water_equivalent_kg_m2: 45.0,
                ground_snow_fraction: 1.0,
                temperature_k: 268.0,
            },
        )
        .unwrap();
        let template = crate::assembly::assemble_standard_lct_snow_template(
            &crate::assembly::RestartStateFiles {
                constant: fixture.constant.block.clone(),
                time: fixture.time.block.clone(),
            },
            1,
            land_physics(),
        )
        .unwrap();
        let mut runtime = PointRuntime::open(read_point_runtime_config(&case).unwrap()).unwrap();
        let mut states = vec![template.snow_state()];
        let initial = states[0].snow.water_equivalent_kg_m2;
        let mut layers = Vec::new();
        // `states` 正被这次调用可变借用，所以雪层数从 output 里取。
        let steps = runtime
            .run_restart_standard_lct_snow(
                std::slice::from_ref(&template),
                &mut states,
                |step, _, outputs| {
                    layers.push(step.clock.index);
                    // 积雪分支的出水在 `soil` 那一半里；雪那一半给的是底部排水。
                    let PatchStepOutput::Soil(output) = outputs[0] else {
                        panic!("a soil patch must take the soil branch");
                    };
                    assert!(output.water.soil.total_runoff_mm_s.is_finite());
                    assert!(output.water.snow.bottom_drainage_kg_m2_s.is_finite());
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(steps, 3);
        assert_eq!(layers, vec![1, 2, 3]);
        let state = &states[0];
        // 雪列在三步之后仍然存在，且水量推进过。
        assert!(state.snow.layer_count <= -1);
        assert_ne!(state.snow.water_equivalent_kg_m2, initial);
        assert!(state
            .soil_temperature_k
            .iter()
            .all(|value| value.is_finite()));
        assert!(runtime.next_step().unwrap().is_none());
        // 末尾那一节（`CoLMMAIN` 的「Preparation for the next time step」）真的跑了。
        // 两条判据在装配期都**不成立**，所以漏调这一节会被抓住：
        //   * `sai = tsai*sigf` —— 夹具里 `sai = tsai = 0.5` 而 `sigf = 0.8`，对不上；
        //   * `fsno` 是 `snowfraction` 按 0.15 m 雪深现算的（≈0.96），夹具里写的是 1.0。
        let canopy = state.energy.canopy;
        assert!(
            (canopy.stem_area_index
                - template.temporal_stem_area_index * canopy.vegetation_free_fraction)
                .abs()
                < 1.0e-12,
            "the canopy geometry was not recomputed from tsai and sigf"
        );
        assert!(canopy.vegetation_free_fraction < 1.0);
        assert!((0.5..1.0).contains(&state.snow.ground_snow_fraction));
        // 雪龄也要跟着走：三步里至少有一个白天步（`coszen > -0.3`）。
        assert!(state.snow.age > 0.0);
    }

    /// 配置里的窗口，供需要"比运行更长"的调度时改写。
    fn window_of(config: &PointRuntimeConfig) -> colm_hist::schedule::SimulationWindow {
        colm_hist::schedule::SimulationWindow {
            start_year: config.start.year,
            start_julian_day: i32::from(config.start.julian_day),
            start_seconds: config.start.seconds as i32,
            end_year: config.end.year,
            end_julian_day: i32::from(config.end.julian_day),
            end_seconds: config.end.seconds as i32,
            timestep_seconds: config.timestep_seconds as i32,
        }
    }

    /// 把算例的 history 频率/分组改掉 —— 默认是 `none`，不写 history。
    fn with_history(case: &Path, frequency: &str, grouping: &str) {
        let contents = std::fs::read_to_string(case).unwrap();
        std::fs::write(
            case,
            contents
                .replace(
                    "DEF_HIST_FREQ='none'",
                    &format!("DEF_HIST_FREQ='{frequency}'"),
                )
                .replace(
                    "DEF_HIST_groupby='MONTH'",
                    &format!("DEF_HIST_groupby='{grouping}'"),
                ),
        )
        .unwrap();
    }

    /// 带 history 的运行：一次真实的三小时窗口，产出按调度分组的一个文件。
    #[test]
    fn a_run_with_history_writes_the_scheduled_records() {
        let root = directory("history-run");
        let case = root.join("case.nml");
        let forcing_namelist = root.join("forcing.nml");
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/Forcing");
        let source_dir = format!("{}/", source.display());
        // 00:00 → 03:00，1800 s 一步：六步，HOURLY 下三条记录。
        write_case_window(&case, &forcing_namelist, &source_dir, "POINT", 3 * 3600);
        with_history(&case, "hourly", "MONTH");
        let fixture = colm_init::fixtures::SyntheticRestart::write(root.join("restart")).unwrap();
        let template = assembled_template(&fixture);
        let config = read_point_runtime_config(&case).unwrap();
        assert_eq!(
            config.history_frequency,
            colm_hist::schedule::HistoryFrequency::Hourly
        );
        assert_eq!(
            config.history_grouping,
            colm_hist::schedule::HistoryGrouping::Month
        );
        let mut session = config.history_session(root.join("out"), "CN-Cng").unwrap();

        let mut runtime = PointRuntime::open(config).unwrap();
        let mut state = template.state();
        let outcome = runtime
            .run_restart_standard_lct_with_history(&template, &mut state, &mut session, |_, _| {
                Ok(())
            })
            .unwrap();
        assert_eq!(outcome.steps, 6);
        assert_eq!(outcome.files.len(), 1);
        assert_eq!(
            outcome.files[0].file_name().unwrap(),
            "CN-Cng_hist_2008-01.nc"
        );
        let file = netcdf::open(&outcome.files[0]).unwrap();
        let times = file
            .variable("time")
            .unwrap()
            .get_values::<i32, _>(..)
            .unwrap();
        // 三条记录，标签与黄金文件的头三个值逐位相同。
        assert_eq!(times, vec![56_802_270, 56_802_330, 56_802_390]);
        assert_eq!(session.remaining(), 0);
    }

    #[test]
    fn replay_warmups_retain_state_and_write_the_complete_formal_window() {
        let root = directory("history-replay-run");
        let case = root.join("case.nml");
        let forcing_namelist = root.join("forcing.nml");
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/Forcing");
        let source_dir = format!("{}/", source.display());
        // 00:00 → 03:00，1800 s 一步：六步，HOURLY 下三条记录。
        write_case_window(&case, &forcing_namelist, &source_dir, "POINT", 3 * 3600);
        with_history(&case, "hourly", "MONTH");
        let fixture = colm_init::fixtures::SyntheticRestart::write(root.join("restart")).unwrap();
        let template = assembled_template(&fixture);
        let mut config = read_point_runtime_config(&case).unwrap();
        config.spinup_replay = true;
        config.spinup_until = config.end;
        config.spinup_repeats = 10;
        let mut counter_runtime = PointRuntime::open(config.clone()).unwrap();
        let mut counter = 0usize;
        let mut formal_counter = None;
        counter_runtime
            .run_with_state(&mut counter, |step, count| {
                if !step.clock.is_spinup && formal_counter.is_none() {
                    formal_counter = Some(*count);
                    assert_eq!(step.clock.spinup_cycle, 11);
                    assert_eq!(step.clock.forcing_time, config.start);
                }
                *count += 1;
                Ok(())
            })
            .unwrap();
        assert_eq!(formal_counter, Some(60));
        assert_eq!(counter, 66);
        assert_eq!(
            config.history_frequency,
            colm_hist::schedule::HistoryFrequency::Hourly
        );
        assert_eq!(
            config.history_grouping,
            colm_hist::schedule::HistoryGrouping::Month
        );
        let mut session = config.history_session(root.join("out"), "CN-Cng").unwrap();

        let mut runtime = PointRuntime::open(config).unwrap();
        let mut state = template.state();
        let outcome = runtime
            .run_restart_standard_lct_with_history(&template, &mut state, &mut session, |_, _| {
                Ok(())
            })
            .unwrap();
        assert_eq!(outcome.steps, 66);
        assert_eq!(outcome.files.len(), 1);
        assert_eq!(
            outcome.files[0].file_name().unwrap(),
            "CN-Cng_hist_2008-01.nc"
        );
        let file = netcdf::open(&outcome.files[0]).unwrap();
        let times = file
            .variable("time")
            .unwrap()
            .get_values::<i32, _>(..)
            .unwrap();
        // 三条记录，标签与黄金文件的头三个值逐位相同。
        assert_eq!(times, vec![56_802_270, 56_802_330, 56_802_390]);
        assert_eq!(session.remaining(), 0);
    }

    #[test]
    fn replay_snow_dispatch_writes_only_the_complete_formal_window() {
        let root = directory("history-snow-replay");
        let case = root.join("case.nml");
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/Forcing");
        write_case_window(
            &case,
            &root.join("forcing.nml"),
            &format!("{}/", source.display()),
            "POINT",
            10800,
        );
        with_history(&case, "hourly", "MONTH");
        let fixture = colm_init::fixtures::SyntheticRestart::write_with_snow(
            root.join("restart"),
            colm_init::fixtures::SyntheticSnow {
                depth_m: 0.15,
                water_equivalent_kg_m2: 45.0,
                ground_snow_fraction: 1.0,
                temperature_k: 268.0,
            },
        )
        .unwrap();
        let template = crate::assembly::assemble_standard_lct_snow_template(
            &crate::assembly::RestartStateFiles {
                constant: fixture.constant.block.clone(),
                time: fixture.time.block.clone(),
            },
            1,
            land_physics(),
        )
        .unwrap();
        let mut config = read_point_runtime_config(&case).unwrap();
        config.spinup_replay = true;
        config.spinup_until = config.end;
        config.spinup_repeats = 10;
        let mut session = config.history_session(root.join("out"), "CN-Cng").unwrap();
        let mut runtime = PointRuntime::open(config).unwrap();
        let mut states = vec![template.snow_state()];
        let initial = states[0].snow.water_equivalent_kg_m2;
        let mut last_warmup_snow = None;
        let mut formal_steps = 0;
        let outcome = runtime
            .run_restart_standard_lct_snow_with_history(
                std::slice::from_ref(&template),
                &mut states,
                &mut session,
                |step, states, _| {
                    let snow = states[0].snow.water_equivalent_kg_m2;
                    assert!(snow.is_finite());
                    if step.clock.is_spinup {
                        last_warmup_snow = Some(snow);
                    } else {
                        formal_steps += 1;
                        assert_eq!(step.clock.spinup_cycle, 11);
                    }
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(outcome.steps, 66);
        assert_eq!(formal_steps, 6);
        assert_ne!(last_warmup_snow.unwrap(), initial);
        assert_eq!(outcome.files.len(), 1);
        let file = netcdf::open(&outcome.files[0]).unwrap();
        let times = file
            .variable("time")
            .unwrap()
            .get_values::<i32, _>(..)
            .unwrap();
        assert_eq!(times, vec![56_802_270, 56_802_330, 56_802_390]);
        assert_eq!(session.remaining(), 0);
    }

    /// 跨分组边界：换月时把上一个文件落盘，再开新文件。
    ///
    /// 这是多文件路径唯一的证据 —— 单月窗口只走"最后一个分组收尾"，不走"中途换分组"。
    #[test]
    fn a_run_crossing_a_month_boundary_writes_two_history_files() {
        let root = directory("history-months");
        let case = root.join("case.nml");
        let forcing_namelist = root.join("forcing.nml");
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/Forcing");
        let source_dir = format!("{}/", source.display());
        // 1 月 31 日 22:00 → 2 月 1 日 02:00（四小时、八步），跨过月份边界。
        write_case_span(
            &case,
            &forcing_namelist,
            &source_dir,
            "POINT",
            31,
            22 * 3600,
            2,
            1,
            2 * 3600,
        );
        with_history(&case, "hourly", "MONTH");
        let fixture = colm_init::fixtures::SyntheticRestart::write(root.join("restart")).unwrap();
        let template = assembled_template(&fixture);
        let config = read_point_runtime_config(&case).unwrap();
        assert_eq!(
            config.start.julian_day, 31,
            "22:00 on Jan 31 is julian day 31"
        );
        let mut session = config.history_session(root.join("out"), "CN-Cng").unwrap();
        let mut runtime = PointRuntime::open(config).unwrap();
        let mut state = template.state();
        let outcome = runtime
            .run_restart_standard_lct_with_history(&template, &mut state, &mut session, |_, _| {
                Ok(())
            })
            .unwrap();
        assert_eq!(outcome.steps, 8);
        // 分组取的是上游 `hist_out` 里 `idate` 的 **end-style 日期**：月末 24:00 记作
        // 当月最后一天的 `86400` 秒，所以写于 2 月 1 日 00:00 的那条仍属于**一月**。
        // 一月两条（23:00、00:00），二月剩下三条。
        let mut names = outcome
            .files
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().to_string())
            .collect::<Vec<_>>();
        names.sort();
        assert_eq!(
            names,
            vec!["CN-Cng_hist_2008-01.nc", "CN-Cng_hist_2008-02.nc"]
        );
        let january = netcdf::open(
            outcome
                .files
                .iter()
                .find(|path| path.to_string_lossy().contains("2008-01"))
                .unwrap(),
        )
        .unwrap();
        let times = january
            .variable("time")
            .unwrap()
            .get_values::<i32, _>(..)
            .unwrap();
        assert_eq!(
            times.len(),
            2,
            "January keeps the 23:00 and the 00:00 write"
        );
        // 写于 23:00 的记录标签是 22:30。
        assert_eq!(times[0] % 60, 30);
        // 一月的最后一条就是 2 月 1 日 00:00 那条（标签 23:30）。
        assert_eq!(times[1] - times[0], 60);
        let january_last = times[1];
        let february = netcdf::open(
            outcome
                .files
                .iter()
                .find(|path| path.to_string_lossy().contains("2008-02"))
                .unwrap(),
        )
        .unwrap();
        let times = february
            .variable("time")
            .unwrap()
            .get_values::<i32, _>(..)
            .unwrap();
        assert_eq!(times.len(), 2, "February takes the 01:00 and 02:00 writes");
        assert_eq!(times[1] - times[0], 60);
        // 相邻两条跨月但连续：一月的最后一条比二月的第一条早一小时。
        assert_eq!(times[0] - january_last, 60);
        assert_eq!(session.remaining(), 0);
    }

    /// 运行比窗口短时必须在落盘前报错 —— 否则会写出一个满是零的记录文件，而它读起来
    /// 与真实数据没有区别。
    #[test]
    fn a_run_that_stops_short_of_the_schedule_is_refused() {
        let root = directory("history-short");
        let case = root.join("case.nml");
        let forcing_namelist = root.join("forcing.nml");
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/Forcing");
        let source_dir = format!("{}/", source.display());
        write_case_window(&case, &forcing_namelist, &source_dir, "POINT", 1800);
        with_history(&case, "hourly", "MONTH");
        let fixture = colm_init::fixtures::SyntheticRestart::write(root.join("restart")).unwrap();
        let template = assembled_template(&fixture);
        let config = read_point_runtime_config(&case).unwrap();
        // 算例只走一步，但调度按三小时开 —— 运行结束时有未写的记录，必须报错。
        let window = colm_hist::schedule::SimulationWindow {
            end_seconds: 3 * 3600,
            ..window_of(&config)
        };
        let mut session = crate::history::HistorySession::new(
            crate::history::point_dimensions(),
            colm_hist::history::HistorySite {
                latitude_degrees: config.latitude_degrees,
                longitude_degrees: config.longitude_degrees,
            },
            window,
            config.history_frequency,
            config.history_grouping,
            root.join("out"),
            "CN-Cng",
        )
        .unwrap();
        let mut runtime = PointRuntime::open(config).unwrap();
        let mut state = template.state();
        let error = runtime
            .run_restart_standard_lct_with_history(&template, &mut state, &mut session, |_, _| {
                Ok(())
            })
            .unwrap_err();
        assert!(
            format!("{error:#}").contains("still unwritten"),
            "{error:#}"
        );
    }

    /// `DEF_SSP` 决定 2022 年之后用哪张 CO2 表；缺省与上游一致是 `off`。
    #[test]
    fn the_case_namelist_selects_the_co2_scenario() {
        let root = directory("co2-scenario");
        let case = root.join("case.nml");
        let forcing = root.join("forcing.nml");
        write_case(&case, &forcing, "/data/", "POINT");
        assert_eq!(
            read_point_runtime_config(&case).unwrap().co2_scenario,
            Co2Scenario::Off
        );
        let contents = std::fs::read_to_string(&case).unwrap();
        std::fs::write(
            &case,
            contents.replace(
                "DEF_WRST_FREQ='none'",
                "DEF_SSP='585'\n DEF_WRST_FREQ='none'",
            ),
        )
        .unwrap();
        assert_eq!(
            read_point_runtime_config(&case).unwrap().co2_scenario,
            Co2Scenario::Ssp585
        );
        // 上游在 `CASE DEFAULT` 里直接停；静默退回 off 会让一份 SSP 算例拿到观测段的 CO2。
        std::fs::write(
            &case,
            contents.replace(
                "DEF_WRST_FREQ='none'",
                "DEF_SSP='999'\n DEF_WRST_FREQ='none'",
            ),
        )
        .unwrap();
        assert!(read_point_runtime_config(&case).is_err());
    }

    #[test]
    fn runtime_rejects_non_point_forcing_before_opening_a_file() {
        let root = directory("dataset");
        let case = root.join("case.nml");
        let forcing = root.join("forcing.nml");
        write_case(&case, &forcing, "/data/", "CRUNCEP");
        assert!(read_point_runtime_config(&case).is_err());
    }

    #[test]
    fn downscaled_loop_commits_one_shared_column_forcing_record() {
        let root = directory("downscaled-step");
        let case = root.join("case.nml");
        let forcing = root.join("forcing.nml");
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/Forcing");
        let source_dir = format!("{}/", source.display());
        write_case(&case, &forcing, &source_dir, "POINT");
        let mut runtime = PointRuntime::open(read_point_runtime_config(&case).unwrap()).unwrap();
        let slope = [0.0; colm_core::ASPECT_TYPES];
        let area = [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0];
        let mut steps = Vec::new();
        assert_eq!(
            runtime
                .run_downscaled(
                    PointDownscalingTemplate {
                        grid_surface_elevation_m: 500.0,
                        grid_maximum_elevation_m: 2_500.0,
                        reference_height_m: 30.0,
                        column_surface_elevation_m: 800.0,
                        glacier: false,
                        terrain: DownscalingTerrain::Simple(colm_core::SimpleTerrain {
                            slope_tangent: &slope,
                            area_fraction: &area,
                        }),
                        config: ForcingDownscalingConfig::default(),
                    },
                    |step| {
                        steps.push(step);
                        Ok(())
                    },
                )
                .unwrap(),
            1
        );
        assert_eq!(steps[0].clock.index, 1);
        assert!(steps[0].grid_forcing.cosine_zenith.is_finite());
        assert!(steps[0].forcing.air_temperature_k.is_finite());
        assert!(steps[0].forcing.bottom_pressure_pa < steps[0].grid_forcing.bottom_pressure_pa);
        assert!(steps[0].forcing.air_temperature_k < steps[0].grid_forcing.air_temperature_k);
        assert!(runtime.next_step().unwrap().is_none());
    }

    /// 一步里有**两个**太阳天顶角，不能混：
    ///
    /// * `MOD_Forcing` 在 `TICKTIME` 之前按**步首**算的（`MOD_Forcing.F90:752`），
    ///   用于短波直散拆分与地形降尺度 —— 就是 `forcing.cosine_zenith`；
    /// * `CoLMMAIN.F90:2076` 在 `TICKTIME` 之后按**步末** `idate` 现算的那个，
    ///   `albland` 与重启的 `coszen` 用它 —— 就是 `surface_cosine_zenith`。
    ///
    /// 本仓库原先只有一个，两处都用步首那一份。实测 CN-Cng 第 1 天正午两个值
    /// 是 0.379821 与 0.374192，差半个步长的太阳时角；用它算出的 `extkb`
    /// 也跟着差 0.026。
    #[test]
    fn the_surface_cosine_zenith_uses_the_end_of_the_step() {
        let root = directory("surface-zenith");
        let case = root.join("case.nml");
        let forcing = root.join("forcing.nml");
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/Forcing");
        let source_dir = format!("{}/", source.display());
        write_case(&case, &forcing, &source_dir, "POINT");
        let config = read_point_runtime_config(&case).unwrap();
        let (longitude_degrees, latitude_degrees, greenwich) = (
            config.longitude_degrees,
            config.latitude_degrees,
            config.greenwich,
        );
        let mut runtime = PointRuntime::open(config).unwrap();
        let step = runtime.next_step().unwrap().unwrap();
        let expected = orbital_cosine_zenith(
            orbital_calendar_day(step.clock.end_time, greenwich, longitude_degrees).unwrap(),
            colm_core::site_radians(longitude_degrees),
            colm_core::site_radians(latitude_degrees),
        );
        assert!((step.surface_cosine_zenith - expected).abs() < 1.0e-15);
        // 两个时刻确实不同：一个 1800 秒的窗口里两者就不会相等。
        assert!((step.surface_cosine_zenith - step.forcing.cosine_zenith).abs() > 1.0e-6);
    }

    /// 当日末尾（`seconds == 86400`）要进位成第二天 00:00 再交给 `NetSolar`。
    ///
    /// 上游的 `idate` 用 `adj2end` 约定，而时钟交出来的 `end_time` 保留 86400
    /// 这个"当日末尾"的写法 —— 直接断言会让每个跨日步都失败。
    #[test]
    fn the_seconds_of_day_roll_over_at_the_end_of_a_day() {
        assert_eq!(
            seconds_of_day(CalendarTime {
                year: 2008,
                julian_day: 1,
                seconds: 86_400,
            })
            .unwrap(),
            0
        );
        assert_eq!(
            seconds_of_day(CalendarTime {
                year: 2008,
                julian_day: 1,
                seconds: 43_200,
            })
            .unwrap(),
            43_200
        );
        assert!(seconds_of_day(CalendarTime {
            year: 2008,
            julian_day: 1,
            seconds: 86_401,
        })
        .is_err());
    }

    #[test]
    fn downscaled_state_and_clock_rollback_together() {
        let root = directory("downscaled-transaction");
        let case = root.join("case.nml");
        let forcing = root.join("forcing.nml");
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/Forcing");
        let source_dir = format!("{}/", source.display());
        write_case(&case, &forcing, &source_dir, "POINT");
        let mut runtime = PointRuntime::open(read_point_runtime_config(&case).unwrap()).unwrap();
        let slope = [0.0; colm_core::ASPECT_TYPES];
        let area = [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0];
        let template = PointDownscalingTemplate {
            grid_surface_elevation_m: 500.0,
            grid_maximum_elevation_m: 2_500.0,
            reference_height_m: 30.0,
            column_surface_elevation_m: 800.0,
            glacier: false,
            terrain: DownscalingTerrain::Simple(colm_core::SimpleTerrain {
                slope_tangent: &slope,
                area_fraction: &area,
            }),
            config: ForcingDownscalingConfig::default(),
        };
        let mut state = 0_u8;
        assert!(runtime
            .run_downscaled_with_state(template, &mut state, |_, next| {
                *next += 1;
                bail!("history write failed")
            })
            .is_err());
        assert_eq!(state, 0);
        assert_eq!(
            runtime
                .run_downscaled_with_state(template, &mut state, |_, next| {
                    *next += 1;
                    Ok(())
                })
                .unwrap(),
            1
        );
        assert_eq!(state, 1);
        assert!(runtime.next_step().unwrap().is_none());
    }

    /// 跑一整天（48 步，含白天的光合），收集每步输出与终态的完整 Debug 文本：逐位比较用。
    fn run_day(
        case: &Path,
        fixture: &colm_init::fixtures::SyntheticRestart,
        physics: crate::assembly::LandPhysicsParameters,
    ) -> (Vec<String>, String) {
        let template = crate::assembly::assemble_standard_lct_template(
            &crate::assembly::RestartStateFiles {
                constant: fixture.constant.block.clone(),
                time: fixture.time.block.clone(),
            },
            1,
            physics,
        )
        .unwrap();
        let mut runtime = PointRuntime::open(read_point_runtime_config(case).unwrap()).unwrap();
        let mut state = template.state();
        let mut outputs = Vec::new();
        let steps = runtime
            .run_restart_standard_lct(&template, &mut state, |step, output| {
                outputs.push(format!("{} {output:?}", step.clock.index));
                Ok(())
            })
            .unwrap();
        assert_eq!(steps, 48);
        (outputs, format!("{state:?}"))
    }

    /// 混合 `land_class` 插槽的配置（不需要模型文件：用 `with_backend` 接后端）。
    fn land_class_hybrid(
        root: &Path,
        outputs: &[&str],
        backend: std::sync::Arc<dyn colm_hybrid::Surrogate>,
    ) -> crate::hybrid::Hybrid {
        let path = root.join("hybrid.toml");
        let outputs = outputs
            .iter()
            .map(|name| format!("{{ name = \"{name}\" }}"))
            .collect::<Vec<_>>()
            .join(", ");
        std::fs::write(
            &path,
            format!(
                "[[slot]]\nname = \"land_class\"\nkind = \"param\"\nfeatures = [\"patchclass\"]\noutputs = [{outputs}]\n"
            ),
        )
        .unwrap();
        let config = colm_hybrid::HybridConfig::load_spec(&path).unwrap();
        crate::hybrid::Hybrid::with_backend(config, backend).unwrap()
    }

    /// 地类表各列的"模仿物理"后端：按特征里的 `patchclass` 查表，原样给出 f64。
    fn table_echo(
        names: Vec<&'static str>,
        scale_vmax: f64,
    ) -> std::sync::Arc<dyn colm_hybrid::Surrogate> {
        std::sync::Arc::new(colm_hybrid::FnBackend(
            move |input: &colm_hybrid::Matrix| -> anyhow::Result<colm_hybrid::Matrix> {
                let mut data = Vec::new();
                for row in 0..input.rows {
                    let class = input.row(row)[0] as usize;
                    let constants =
                        colm_core::ClassConstants::new(colm_core::LandCoverScheme::Igbp, class)?;
                    for name in &names {
                        let value = constants.table_value(name)?;
                        data.push(if *name == "DEF_LC_VMAX25" {
                            value * scale_vmax
                        } else {
                            value
                        });
                    }
                }
                colm_hybrid::Matrix::new(input.rows, names.len(), data)
            },
        ))
    }

    /// 相对输出：网络给乘数，参数取有效查表值 × 乘数。乘数恰为 1 时覆盖值就是表值本身（逐位），
    /// 乘数为 2 时翻倍；本站的 `DEF_LC_*` 覆盖是乘数的基准。
    #[test]
    fn relative_outputs_scale_the_effective_table_value() {
        let root = directory("hybrid-relative");
        let fixture = colm_init::fixtures::SyntheticRestart::write(root.join("restart")).unwrap();
        let path = root.join("hybrid.toml");
        std::fs::write(
            &path,
            "[[slot]]\nname = \"land_class\"\nkind = \"param\"\nfeatures = [\"patchclass\"]\n\
             outputs = [{ name = \"DEF_LC_VMAX25\", range = [0.25, 4.0], transform = \"clamp\", relative = true }]\n",
        )
        .unwrap();
        let factor = |value: f64| -> std::sync::Arc<dyn colm_hybrid::Surrogate> {
            std::sync::Arc::new(colm_hybrid::FnBackend(
                move |input: &colm_hybrid::Matrix| {
                    colm_hybrid::Matrix::new(input.rows, 1, vec![value; input.rows])
                },
            ))
        };
        let document = colm_namelist::parse("&nl_colm\n/\n").unwrap();
        let vmax = |backend, physics: &crate::assembly::LandPhysicsParameters| {
            let config = colm_hybrid::HybridConfig::load_spec(&path).unwrap();
            crate::hybrid::Hybrid::with_backend(config, backend)
                .unwrap()
                .patch_physics(
                    &fixture.constant.block,
                    &[1],
                    &[std::ops::Range::default()],
                    physics,
                    &document,
                )
                .unwrap()[0]
                .land_class_overrides
                .for_class(3)
                .vmax25_umol
                .unwrap()
        };
        let physics = land_physics();
        let table = colm_core::ClassConstants::new(colm_core::LandCoverScheme::Igbp, 3)
            .unwrap()
            .table_value("DEF_LC_VMAX25")
            .unwrap();
        assert_eq!(vmax(factor(1.0), &physics).to_bits(), table.to_bits());
        assert_eq!(vmax(factor(2.0), &physics), table * 2.0);
        let mut overridden = physics.clone();
        overridden.land_class_overrides.class_mut(3).vmax25_umol = Some(40.0);
        assert_eq!(vmax(factor(1.5), &overridden), 60.0);
    }

    /// 设计第 6 节第 2 条：参数插槽接一个原样给出物理表值的模型，结果与不接逐位相同。
    #[test]
    fn a_land_class_slot_that_echoes_the_table_changes_nothing() {
        let root = directory("hybrid-echo");
        let case = root.join("case.nml");
        let forcing_namelist = root.join("forcing.nml");
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/Forcing");
        write_case_span(
            &case,
            &forcing_namelist,
            &format!("{}/", source.display()),
            "POINT",
            1,
            0,
            1,
            2,
            0,
        );
        let fixture = colm_init::fixtures::SyntheticRestart::write(root.join("restart")).unwrap();
        let names = colm_core::LandClassOverrides::REAL_NAMES.to_vec();
        let hybrid = land_class_hybrid(&root, &names, table_echo(names.clone(), 1.0));
        let physics = land_physics();
        let per_patch = hybrid
            .patch_physics(
                &fixture.constant.block,
                &[0, 1],
                &[0..0, 0..0],
                &physics,
                &colm_namelist::parse("&nl_colm\n/\n").unwrap(),
            )
            .unwrap();
        // 两个 patch 都是土壤 patch（地类 1 与 3），各自地类的每一列都被覆盖了（覆盖确实走了插槽这条路）。
        assert!(per_patch.iter().zip([1, 3]).all(|(physics, class)| {
            let overrides = physics.land_class_overrides.for_class(class);
            overrides.vmax25_umol.is_some() && overrides.beta.is_some()
        }));

        let plain = run_day(&case, &fixture, physics);
        let echoed = run_day(&case, &fixture, per_patch[1].clone());
        assert_eq!(plain.0.len(), echoed.0.len());
        for (step, (a, b)) in plain.0.iter().zip(&echoed.0).enumerate() {
            assert_eq!(a, b, "step {step} differs");
        }
        assert_eq!(plain.1, echoed.1, "final state differs");
    }

    /// 插槽确实生效：Vcmax 翻倍时结果与纯物理不同（否则上一个测试说明不了什么）。
    #[test]
    fn a_land_class_slot_that_changes_vmax25_changes_the_run() {
        let root = directory("hybrid-vmax");
        let case = root.join("case.nml");
        let forcing_namelist = root.join("forcing.nml");
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/Forcing");
        write_case_span(
            &case,
            &forcing_namelist,
            &format!("{}/", source.display()),
            "POINT",
            1,
            0,
            1,
            2,
            0,
        );
        let fixture = colm_init::fixtures::SyntheticRestart::write(root.join("restart")).unwrap();
        let hybrid = land_class_hybrid(
            &root,
            &["DEF_LC_VMAX25"],
            table_echo(vec!["DEF_LC_VMAX25"], 2.0),
        );
        let physics = land_physics();
        let per_patch = hybrid
            .patch_physics(
                &fixture.constant.block,
                &[1],
                &[std::ops::Range::default()],
                &physics,
                &colm_namelist::parse("&nl_colm\n/\n").unwrap(),
            )
            .unwrap();
        let table = colm_core::ClassConstants::new(colm_core::LandCoverScheme::Igbp, 3)
            .unwrap()
            .table_value("DEF_LC_VMAX25")
            .unwrap();
        assert_eq!(
            per_patch[0].land_class_overrides.for_class(3).vmax25_umol,
            Some(table * 2.0)
        );
        let plain = run_day(&case, &fixture, physics);
        let doubled = run_day(&case, &fixture, per_patch[0].clone());
        assert_ne!(plain.1, doubled.1, "doubling Vcmax left the day unchanged");
    }
}
