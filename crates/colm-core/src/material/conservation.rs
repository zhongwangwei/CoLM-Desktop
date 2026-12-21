//! 材料守恒检查（`MOD_Material_Conservation`）。
//!
//! 每步开头 [`material_save_storage`] 记下各存储分量与累加器快照，步末
//! [`material_apply_reactive_processes`] 做一级衰减，[`material_balance_check`] 比较
//! `Δ存储 = 输入 − 输出 + 源汇`，把超差的 (patch, 材料) 记进 [`BalanceTracker`]；
//! 整步跑完后 [`BalanceTracker::report`] 生成与上游相同的日志行并给出是否中止。
//!
//! 上游把快照放在模块级 `snap_*(nmaterials, numpatch)` 数组里；这里是每个 patch 一份
//! [`BalanceSnapshot`]，由调用方与 [`PatchMaterialState`] 一起保存（`state.rs` 不动）。
//! 最差项追踪器是模块级 `save` 变量，这里是显式的 [`BalanceTracker`]。单进程，
//! 不做 MPI 归约（`owner` 恒为 0）。
//!
//! 收缩形状取自 `MOD_Material_Conservation.F90` 的 GIMPLE（default 内核，非
//! `CatchLateralFlow`）：
//! * 存储分量与 `sum(storage_comp)` 都从 0 起逐项相加；
//! * 衰减 `pool = pool*(1-f)`、`source_sink = (source_sink + pool) - before`；
//! * `err = ((storage_end - storage_beg) - step_input_check) + step_output_check`；
//! * `balance_tol = FMA(scale, 1e-10, 1e-12)`，`signature_tol` 同形；
//!   `resid_tol = max(scale*1e-6, 5e-5)` 独立舍入；
//! * `dS_minus_water_R = FNMA(water_dS, R_init, dS)`、
//!   `out_minus_water_R = FNMA(water_output, R_init, step_output)`；
//!   `in/evap/rnof_minus_water_R` 的乘积另有他用，独立舍入后相减。

use super::{soisno_slot, MaterialPhysics, MaterialSet, PatchMaterialState, SOIL_LAYERS, TRC_TINY};
use colm_numeric::Contract;

/// `trc_balance_abs_tol`。
const BALANCE_ABS_TOL: f64 = 1.0e-12;
/// `trc_balance_rel_tol`。
const BALANCE_REL_TOL: f64 = 1.0e-10;
/// `trc_resid_warn_frac`。
const RESID_WARN_FRAC: f64 = 1.0e-6;
/// `trc_resid_abs_tol`。
const RESID_ABS_TOL: f64 = 5.0e-5;
/// `trc_resid_rel_tol`。
const RESID_REL_TOL: f64 = 1.0e-6;
/// `n_storage_diag`。
pub const N_STORAGE_DIAG: usize = 12;
/// `n_flux_diag`。
pub const N_FLUX_DIAG: usize = 7;
/// `balance_worst_diag` 的长度。
pub const N_BALANCE_DIAG: usize = 19;

/// 一个材料在步首的快照（上游 `snap_*(itrc, ipatch)` 与 `snap_storage_comp(:, itrc, ipatch)`）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MaterialSnapshot {
    pub precip: f64,
    pub vapor_exchange: f64,
    pub evap: f64,
    pub rnof: f64,
    pub rsur: f64,
    pub rsub: f64,
    pub bgc_leach: f64,
    pub qinfl: f64,
    pub qcharge: f64,
    /// 1 ldew、2 雪/土液、3 雪/土冰、4 wa、5 wdsrf、6 wetwat、7 scv、8 waterstorage、
    /// 9 叶 NSS、10 地表残留、11 地下残留、12 固相。
    pub storage_comp: [f64; N_STORAGE_DIAG],
}

/// 一个 patch 的步首快照（逐材料，与 [`MaterialSet::materials`] 同序）。
///
/// 上游的 `snap_*` 首次调用时分配并清零、跨步保留；不走通用输运的材料永远是 0。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BalanceSnapshot {
    pub materials: Vec<MaterialSnapshot>,
}

impl BalanceSnapshot {
    pub fn new(set: &MaterialSet) -> Self {
        Self {
            materials: vec![MaterialSnapshot::default(); set.len()],
        }
    }
}

/// `material_save_storage` 的实参与它读的模块量。
#[derive(Debug, Clone, Copy)]
pub struct SaveStorageInput<'a> {
    /// `snl`：累计下界取 `max(maxsnl+1, snl+1)`。
    pub snl: i32,
    /// 可选实参 `waterstorage`（CROP 且 `DEF_USE_IRRIGATION` 时为 `waterstorage_trc_beg`）。
    pub waterstorage: Option<f64>,
    /// `trc_runtime_forced(itrc)`（`MOD_Material_Forcing` 设定），逐材料。
    pub runtime_forced: &'a [bool],
}

/// `max(lbound(trc_wliq_soisno, 2), snl + 1)`。
fn active_lower_bound(snl: i32) -> i32 {
    (-(super::MAX_SNOW_LAYERS as i32) + 1).max(snl + 1)
}

/// 按 `material_save_storage`/`material_balance_check` 共用的顺序拆存储分量。
fn storage_components(state: &PatchMaterialState, itrc: usize, lb: i32) -> [f64; N_STORAGE_DIAG] {
    let pools = &state.pools[itrc];
    let mut comp = [0.0; N_STORAGE_DIAG];
    comp[0] = pools.ldew_rain + pools.ldew_snow;
    for j in lb..=SOIL_LAYERS as i32 {
        comp[1] += pools.wliq_soisno[soisno_slot(j)];
        comp[2] += pools.wice_soisno[soisno_slot(j)];
    }
    comp[3] = pools.wa;
    comp[4] = pools.wdsrf;
    comp[5] = pools.wetwat;
    comp[6] = pools.scv;
    comp[7] = pools.waterstorage;
    comp[8] = pools.leaf_iso_storage;
    comp[9] = pools.surface_residue;
    comp[10] = pools.subsurface_residue;
    for j in lb..=SOIL_LAYERS as i32 {
        comp[11] += pools.solid_soisno[soisno_slot(j)];
    }
    comp[11] += pools.canopy_solid;
    comp[11] += pools.surface_solid;
    comp[11] += pools.subsurface_solid;
    comp[11] += pools.waterstorage_solid;
    comp
}

/// `sum(storage_comp)`：从 0 起逐项相加。
fn sum_components(comp: &[f64; N_STORAGE_DIAG]) -> f64 {
    comp.iter().fold(0.0, |acc, value| acc + value)
}

/// `material_save_storage`：清本步的径流/源汇临时量、（可选）按 `R_init` 重置灌溉库、
/// 记下存储分量与累加器快照，`trc_storage_beg = sum(storage_comp)`。
pub fn material_save_storage(
    set: &MaterialSet,
    physics: MaterialPhysics,
    state: &mut PatchMaterialState,
    snapshot: &mut BalanceSnapshot,
    input: &SaveStorageInput<'_>,
) {
    if set.is_empty() {
        return;
    }
    let lb = active_lower_bound(input.snl);
    if snapshot.materials.len() != set.len() {
        snapshot.materials = vec![MaterialSnapshot::default(); set.len()];
    }
    for (itrc, material) in set.materials.iter().enumerate() {
        if !material.uses_land_water_transport() {
            continue;
        }
        let step = &mut state.step[itrc];
        step.rnof_step = 0.0;
        step.reactive_source_step = 0.0;
        step.numerical_residual_step = 0.0;
        step.numerical_water_step = 0.0;

        // 不分馏、无运行时驱动、无溶解度上限的同位素：灌溉库同步到 waterstorage*R_init。
        let fixed_signature_storage = material.can_use_fixed_signature()
            && !physics.fractionation_active(material)
            && !material.has_dissolved_limit()
            && !input.runtime_forced[itrc];
        if let Some(waterstorage) = input.waterstorage {
            if fixed_signature_storage {
                state.pools[itrc].waterstorage =
                    waterstorage.max(0.0) * material.init_water_ratio();
            }
        }

        let comp = storage_components(state, itrc, lb);
        state.step[itrc].storage_beg = sum_components(&comp);
        let acc = &state.acc[itrc];
        snapshot.materials[itrc] = MaterialSnapshot {
            precip: acc.precip,
            vapor_exchange: acc.vapor_exchange,
            evap: acc.evap,
            rnof: acc.rnof,
            rsur: acc.rsur,
            rsub: acc.rsub,
            bgc_leach: acc.bgc_leach,
            qinfl: acc.qinfl,
            qcharge: acc.qcharge,
            storage_comp: comp,
        };
    }
}

/// `decay_pool`：只衰减正的库（负值是 wa 亏欠记账，不算化学源）。
fn decay_pool(pool: &mut f64, fraction: f64, source_sink: &mut f64) {
    if *pool <= TRC_TINY {
        return;
    }
    let before = *pool;
    *pool *= 1.0 - fraction;
    *source_sink = (*source_sink + *pool) - before;
}

/// `material_apply_reactive_processes`：通用水输运材料的一级衰减，衰减量记进
/// `trc_reactive_source_step`。
pub fn material_apply_reactive_processes(
    set: &MaterialSet,
    state: &mut PatchMaterialState,
    snl: i32,
    deltim: f64,
) {
    if set.is_empty() {
        return;
    }
    let lb = active_lower_bound(snl);
    for (itrc, material) in set.materials.iter().enumerate() {
        if !material.uses_land_water_transport() {
            continue;
        }
        let fraction = material.reactive_decay_fraction(deltim);
        if fraction <= 0.0 {
            continue;
        }
        let mut source_sink = 0.0;
        let pools = &mut state.pools[itrc];
        decay_pool(&mut pools.ldew_rain, fraction, &mut source_sink);
        decay_pool(&mut pools.ldew_snow, fraction, &mut source_sink);
        for j in lb..=SOIL_LAYERS as i32 {
            let slot = soisno_slot(j);
            decay_pool(&mut pools.wliq_soisno[slot], fraction, &mut source_sink);
            decay_pool(&mut pools.wice_soisno[slot], fraction, &mut source_sink);
        }
        decay_pool(&mut pools.wa, fraction, &mut source_sink);
        decay_pool(&mut pools.wdsrf, fraction, &mut source_sink);
        decay_pool(&mut pools.wetwat, fraction, &mut source_sink);
        decay_pool(&mut pools.scv, fraction, &mut source_sink);
        decay_pool(&mut pools.waterstorage, fraction, &mut source_sink);
        decay_pool(&mut pools.leaf_iso_storage, fraction, &mut source_sink);
        decay_pool(&mut pools.surface_residue, fraction, &mut source_sink);
        decay_pool(&mut pools.subsurface_residue, fraction, &mut source_sink);
        for j in lb..=SOIL_LAYERS as i32 {
            decay_pool(
                &mut pools.solid_soisno[soisno_slot(j)],
                fraction,
                &mut source_sink,
            );
        }
        decay_pool(&mut pools.canopy_solid, fraction, &mut source_sink);
        decay_pool(&mut pools.surface_solid, fraction, &mut source_sink);
        decay_pool(&mut pools.subsurface_solid, fraction, &mut source_sink);
        decay_pool(&mut pools.waterstorage_solid, fraction, &mut source_sink);
        let step = &mut state.step[itrc];
        step.reactive_source_step += source_sink;
    }
}

/// `material_balance_check` 的实参与它读的模块量/宏。
///
/// `Option` 字段对应上游的 `optional` 实参：`None` 即"未传"（`present` 为假）。
/// CoLMMAIN（土壤/城市/湿地）传全部，冰川/水体由 [`super::special_patches`] 传。
#[derive(Debug, Clone, Copy)]
pub struct BalanceCheckInput<'a> {
    /// `ipatch`（1 起的 Fortran 下标，只用于报告）。
    pub ipatch: i32,
    pub snl: i32,
    pub deltim: f64,
    /// `patchtype_in`。
    pub patchtype: Option<i32>,
    /// `water_err_in`（CoLMMAIN 传 `errorw`）。
    pub water_err: Option<f64>,
    /// `water_dS_in`（`endwb - totwb`）。
    pub water_ds: Option<f64>,
    /// `water_input_in`（`(forc_prc + forc_prl + flood_input_wb) * deltim`）。
    pub water_input: Option<f64>,
    /// `water_output_in`（非 CatchLateralFlow：`(fevpa_wb + rnof) * deltim`）。
    pub water_output: Option<f64>,
    /// `water_evap_in`（`fevpa_wb * deltim`）。
    pub water_evap: Option<f64>,
    /// `water_rnof_in`（非 CatchLateralFlow：`rnof * deltim`；否则 0）。
    pub water_rnof: Option<f64>,
    /// `flood_heterogeneous_in`（只在 GridRiverLakeFlow 构建里传：`LWINFILT .and. patchtype == 0`）。
    pub flood_heterogeneous: Option<bool>,
    /// 编译宏 `CatchLateralFlow`：打开时径流不进本检查。
    pub catch_lateral_flow: bool,
    /// `trc_runtime_forced(itrc)`。
    pub runtime_forced: &'a [bool],
}

/// 跨 patch 的最差项追踪器（上游模块级 `balance_worst_*`、`signature_worst_*`、
/// `resid_*` 的 `save` 变量）。每步由 [`BalanceTracker::report`] 清空。
#[derive(Debug, Clone, PartialEq)]
pub struct BalanceTracker {
    pub balance_worst_err: f64,
    pub balance_worst_diag: [f64; N_BALANCE_DIAG],
    pub balance_worst_sbeg: [f64; N_STORAGE_DIAG],
    pub balance_worst_send: [f64; N_STORAGE_DIAG],
    pub balance_worst_sds: [f64; N_STORAGE_DIAG],
    pub balance_worst_fcomp: [f64; N_FLUX_DIAG],
    pub balance_worst_ipatch: i32,
    pub balance_worst_itrc: i32,
    pub balance_worst_ptype: i32,
    pub balance_nbad: i32,
    pub signature_worst_abs: f64,
    pub signature_worst_tol: f64,
    /// input、evap、runoff 三项 `*_minus_water_R`。
    pub signature_worst_terms: [f64; 3],
    pub signature_worst_ipatch: i32,
    pub signature_worst_itrc: i32,
    pub signature_worst_ptype: i32,
    pub signature_nbad: i32,
    pub resid_worst_abs: f64,
    pub resid_hard_worst_abs: f64,
    pub resid_hard_worst_tol: f64,
    pub resid_hard_worst_ipatch: i32,
    pub resid_hard_worst_itrc: i32,
    pub resid_hard_worst_ptype: i32,
    pub resid_nbad: i32,
    pub resid_hard_nbad: i32,
}

impl Default for BalanceTracker {
    fn default() -> Self {
        Self {
            balance_worst_err: 0.0,
            balance_worst_diag: [0.0; N_BALANCE_DIAG],
            balance_worst_sbeg: [0.0; N_STORAGE_DIAG],
            balance_worst_send: [0.0; N_STORAGE_DIAG],
            balance_worst_sds: [0.0; N_STORAGE_DIAG],
            balance_worst_fcomp: [0.0; N_FLUX_DIAG],
            balance_worst_ipatch: 0,
            balance_worst_itrc: 0,
            balance_worst_ptype: -1,
            balance_nbad: 0,
            signature_worst_abs: 0.0,
            signature_worst_tol: 0.0,
            signature_worst_terms: [0.0; 3],
            signature_worst_ipatch: 0,
            signature_worst_itrc: 0,
            signature_worst_ptype: -1,
            signature_nbad: 0,
            resid_worst_abs: 0.0,
            resid_hard_worst_abs: 0.0,
            resid_hard_worst_tol: 0.0,
            resid_hard_worst_ipatch: 0,
            resid_hard_worst_itrc: 0,
            resid_hard_worst_ptype: -1,
            resid_nbad: 0,
            resid_hard_nbad: 0,
        }
    }
}

/// `material_balance_check`：返回 `xerr_material`（各材料 `|check_err|/deltim` 的最大值）。
///
/// 改写的状态：`trc_balance_err`（`step.balance_err`）、`a_water_precip`/`a_water_rnof`
/// （逐材料累加 `max(water_input,0)`、`max(water_rnof,0)`）与 `tracker`。
pub fn material_balance_check(
    set: &MaterialSet,
    physics: MaterialPhysics,
    state: &mut PatchMaterialState,
    snapshot: &BalanceSnapshot,
    tracker: &mut BalanceTracker,
    input: &BalanceCheckInput<'_>,
) -> f64 {
    let mut xerr_material = 0.0_f64;
    if set.is_empty() {
        return xerr_material;
    }
    let lb = active_lower_bound(input.snl);
    let ptype = input.patchtype.unwrap_or(-1);
    for (itrc, material) in set.materials.iter().enumerate() {
        if !material.uses_land_water_transport() {
            continue;
        }
        let comp_end = storage_components(state, itrc, lb);
        let storage_end = sum_components(&comp_end);
        let snap = snapshot.materials.get(itrc).cloned().unwrap_or_default();
        let comp_beg = snap.storage_comp;
        let mut comp_ds = [0.0; N_STORAGE_DIAG];
        for k in 0..N_STORAGE_DIAG {
            comp_ds[k] = comp_end[k] - comp_beg[k];
        }

        let r_init = material.init_water_ratio();
        let mut water_corrected_check = material.can_use_fixed_signature();
        let mut fixed_signature_step =
            water_corrected_check && !physics.fractionation_active(material);
        fixed_signature_step = fixed_signature_step && !input.runtime_forced[itrc];
        if input.flood_heterogeneous == Some(true) {
            fixed_signature_step = false;
            water_corrected_check = false;
        }

        let acc = &state.acc[itrc];
        let step_input = acc.precip - snap.precip;
        let step_evap = acc.evap - snap.evap;
        let step_rsur = acc.rsur - snap.rsur;
        let step_rsub = acc.rsub - snap.rsub;
        let step_qinfl = acc.qinfl - snap.qinfl;
        let step_qcharge = acc.qcharge - snap.qcharge;
        let mut step_rnof = 0.0;
        let mut step_output = step_evap;
        if !input.catch_lateral_flow {
            step_rnof = acc.rnof - snap.rnof;
            step_output += step_rnof;
        }
        let step_output_check = step_output;
        let step_vapor_exchange = acc.vapor_exchange - snap.vapor_exchange;
        // BGC 矿质氮淋溶在步内后段注入（`CoLMDRIVER` 的 `mt_land_after_bgc`）：它从 BGC 的
        // 矿质氮库离开、进入材料径流，是外部输入；像水汽交换一样计入质量守恒，但不参与
        // 固定签名（降水）核对。注入发生在本次检查之后，下一次的步首快照已经带上它，
        // 与同批累加的 `a_mt_rnof` 输出相抵，收支保持精确（`MOD_MT_Conservation.F90:459-485`）。
        let step_bgc_leach = acc.bgc_leach - snap.bgc_leach;
        let step_input_check = step_input + step_vapor_exchange + step_bgc_leach;

        let reactive_source_sink = state.step[itrc].reactive_source_step;
        let numerical_source_sink = state.step[itrc].numerical_residual_step;
        let storage_beg = state.step[itrc].storage_beg;
        let ds = storage_end - storage_beg;
        let err = (ds - step_input_check) + step_output_check;
        state.step[itrc].balance_err = (err - reactive_source_sink) - numerical_source_sink;

        let water_err = input.water_err.unwrap_or(0.0);
        let numerical_water = state.step[itrc].numerical_water_step;
        let booked_host_water = if water_err * numerical_water > 0.0 {
            water_err
                .abs()
                .min(numerical_water.abs())
                .copysign(water_err)
        } else {
            0.0
        };
        let water_err_r = (water_err - booked_host_water) * r_init;
        let err_minus_water = err - water_err_r;
        let check_err = if input.water_err.is_some() && water_corrected_check {
            err_minus_water
        } else {
            err
        };
        let check_err = (check_err - reactive_source_sink) - numerical_source_sink;

        let water_ds = input.water_ds.unwrap_or(0.0);
        let water_input = input.water_input.unwrap_or(0.0);
        let water_output = input.water_output.unwrap_or(0.0);
        let water_evap = input.water_evap.unwrap_or(0.0);
        let water_rnof = input.water_rnof.unwrap_or(0.0);
        let acc = &mut state.acc[itrc];
        acc.water_precip += water_input.max(0.0);
        acc.water_rnof += water_rnof.max(0.0);

        let ds_minus_water_r = (-water_ds).contract(r_init, ds);
        let water_input_r = water_input * r_init;
        let in_minus_water_r = step_input - water_input_r;
        let out_minus_water_r = (-water_output).contract(r_init, step_output);
        let water_evap_r = water_evap * r_init;
        let evap_minus_water_r = step_evap - water_evap_r;
        let water_rnof_r = water_rnof * r_init;
        let rnof_minus_water_r = step_rnof - water_rnof_r;

        let balance_scale = storage_end
            .abs()
            .max(storage_beg.abs())
            .max(step_input_check.abs())
            .max(step_output_check.abs())
            .max(reactive_source_sink.abs())
            .max(numerical_source_sink.abs());
        let balance_tol = balance_scale.contract(BALANCE_REL_TOL, BALANCE_ABS_TOL);
        let resid_scale = 1.0_f64
            .max(storage_end.abs())
            .max(storage_beg.abs())
            .max(step_input_check.abs())
            .max(step_output_check.abs())
            .max(reactive_source_sink.abs());
        let resid_tol = RESID_ABS_TOL.max(RESID_REL_TOL * resid_scale);

        let mut signature_error = 0.0_f64;
        let mut signature_scale = 0.0_f64;
        if fixed_signature_step {
            if input.water_input.is_some() || input.water_evap.is_some() {
                signature_error =
                    signature_error.max((in_minus_water_r - evap_minus_water_r).abs());
                signature_scale = signature_scale
                    .max(step_input.abs())
                    .max(water_input_r.abs())
                    .max(step_evap.abs())
                    .max(water_evap_r.abs());
            }
            if !input.catch_lateral_flow && input.water_rnof.is_some() {
                signature_error = signature_error.max(rnof_minus_water_r.abs());
                signature_scale = signature_scale.max(step_rnof.abs()).max(water_rnof_r.abs());
            }
        }
        let signature_tol = signature_scale.contract(BALANCE_REL_TOL, BALANCE_ABS_TOL);
        let itrc_fortran = itrc as i32 + 1;
        if fixed_signature_step && signature_error > signature_tol {
            tracker.signature_nbad += 1;
            if signature_error > tracker.signature_worst_abs {
                tracker.signature_worst_abs = signature_error;
                tracker.signature_worst_tol = signature_tol;
                tracker.signature_worst_terms =
                    [in_minus_water_r, evap_minus_water_r, rnof_minus_water_r];
                tracker.signature_worst_ipatch = input.ipatch;
                tracker.signature_worst_itrc = itrc_fortran;
                tracker.signature_worst_ptype = ptype;
            }
        }

        if check_err.abs() > balance_tol {
            if check_err.abs() > tracker.balance_worst_err.abs() {
                tracker.balance_worst_err = check_err;
                tracker.balance_worst_diag = [
                    err,
                    ds,
                    step_input,
                    step_output,
                    water_err,
                    water_err_r,
                    err_minus_water,
                    water_ds,
                    water_input,
                    water_output,
                    ds_minus_water_r,
                    in_minus_water_r,
                    out_minus_water_r,
                    step_evap,
                    step_rnof,
                    water_evap,
                    water_rnof,
                    evap_minus_water_r,
                    rnof_minus_water_r,
                ];
                tracker.balance_worst_sbeg = comp_beg;
                tracker.balance_worst_send = comp_end;
                tracker.balance_worst_sds = comp_ds;
                tracker.balance_worst_fcomp = [
                    step_input,
                    step_evap,
                    step_rsur,
                    step_rsub,
                    step_rnof,
                    step_qinfl,
                    step_qcharge,
                ];
                tracker.balance_worst_ipatch = input.ipatch;
                tracker.balance_worst_itrc = itrc_fortran;
                tracker.balance_worst_ptype = ptype;
            }
            tracker.balance_nbad += 1;
        }

        if numerical_source_sink.abs() > RESID_WARN_FRAC * storage_end.abs().max(storage_beg.abs())
        {
            tracker.resid_nbad += 1;
            tracker.resid_worst_abs = tracker.resid_worst_abs.max(numerical_source_sink.abs());
        }
        if numerical_source_sink.abs() > resid_tol {
            tracker.resid_hard_nbad += 1;
            if numerical_source_sink.abs() > tracker.resid_hard_worst_abs {
                tracker.resid_hard_worst_abs = numerical_source_sink.abs();
                tracker.resid_hard_worst_tol = resid_tol;
                tracker.resid_hard_worst_ipatch = input.ipatch;
                tracker.resid_hard_worst_itrc = itrc_fortran;
                tracker.resid_hard_worst_ptype = ptype;
            }
        }

        xerr_material = if input.deltim > 0.0 {
            xerr_material.max(check_err.abs() / input.deltim)
        } else {
            xerr_material.max(check_err.abs())
        };
    }
    xerr_material
}

/// [`BalanceTracker::report`] 的结果：要打印的行（与上游 `WRITE(*,...)` 逐字相同）与
/// 是否 `CoLM_stop`。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BalanceReport {
    pub lines: Vec<String>,
    /// `Some(msg)`：上游此处 `CALL CoLM_stop(msg)`。
    pub abort: Option<String>,
}

impl BalanceTracker {
    /// Return true when no balance, signature, or residual violations have been recorded.
    #[inline]
    pub fn is_clean(&self) -> bool {
        self.balance_nbad == 0
            && self.signature_nbad == 0
            && self.resid_nbad == 0
            && self.resid_hard_nbad == 0
    }

    /// Merge another [`BalanceTracker`] into `self`, aggregating counts and keeping the worst
    /// entry per category (breaking exact ties deterministically by smaller `(ipatch, itrc)`).
    pub fn merge(&mut self, other: &Self) {
        if other.is_clean() {
            return;
        }
        if other.signature_nbad > 0 {
            let take_worst = self.signature_nbad == 0
                || other.signature_worst_abs > self.signature_worst_abs
                || (other.signature_worst_abs == self.signature_worst_abs
                    && (other.signature_worst_ipatch < self.signature_worst_ipatch
                        || (other.signature_worst_ipatch == self.signature_worst_ipatch
                            && other.signature_worst_itrc < self.signature_worst_itrc)));
            if take_worst {
                self.signature_worst_abs = other.signature_worst_abs;
                self.signature_worst_tol = other.signature_worst_tol;
                self.signature_worst_terms = other.signature_worst_terms;
                self.signature_worst_ipatch = other.signature_worst_ipatch;
                self.signature_worst_itrc = other.signature_worst_itrc;
                self.signature_worst_ptype = other.signature_worst_ptype;
            }
            self.signature_nbad += other.signature_nbad;
        }
        if other.balance_nbad > 0 {
            let other_abs = other.balance_worst_err.abs();
            let self_abs = self.balance_worst_err.abs();
            let take_worst = self.balance_nbad == 0
                || other_abs > self_abs
                || (other_abs == self_abs
                    && (other.balance_worst_ipatch < self.balance_worst_ipatch
                        || (other.balance_worst_ipatch == self.balance_worst_ipatch
                            && other.balance_worst_itrc < self.balance_worst_itrc)));
            if take_worst {
                self.balance_worst_err = other.balance_worst_err;
                self.balance_worst_diag = other.balance_worst_diag;
                self.balance_worst_sbeg = other.balance_worst_sbeg;
                self.balance_worst_send = other.balance_worst_send;
                self.balance_worst_sds = other.balance_worst_sds;
                self.balance_worst_fcomp = other.balance_worst_fcomp;
                self.balance_worst_ipatch = other.balance_worst_ipatch;
                self.balance_worst_itrc = other.balance_worst_itrc;
                self.balance_worst_ptype = other.balance_worst_ptype;
            }
            self.balance_nbad += other.balance_nbad;
        }
        if other.resid_nbad > 0 {
            self.resid_nbad += other.resid_nbad;
            self.resid_worst_abs = self.resid_worst_abs.max(other.resid_worst_abs);
        }
        if other.resid_hard_nbad > 0 {
            let take_worst = self.resid_hard_nbad == 0
                || other.resid_hard_worst_abs > self.resid_hard_worst_abs
                || (other.resid_hard_worst_abs == self.resid_hard_worst_abs
                    && (other.resid_hard_worst_ipatch < self.resid_hard_worst_ipatch
                        || (other.resid_hard_worst_ipatch == self.resid_hard_worst_ipatch
                            && other.resid_hard_worst_itrc < self.resid_hard_worst_itrc)));
            if take_worst {
                self.resid_hard_worst_abs = other.resid_hard_worst_abs;
                self.resid_hard_worst_tol = other.resid_hard_worst_tol;
                self.resid_hard_worst_ipatch = other.resid_hard_worst_ipatch;
                self.resid_hard_worst_itrc = other.resid_hard_worst_itrc;
                self.resid_hard_worst_ptype = other.resid_hard_worst_ptype;
            }
            self.resid_hard_nbad += other.resid_hard_nbad;
        }
    }

    /// `material_balance_report`（单进程，`print_me = .true.`，`owner = 0`）。
    ///
    /// `balance_abort_nbad`/`resid_abort_nbad` 是 `DEF_MT_BALANCE_ABORT_NBAD`、
    /// `DEF_MT_RESID_ABORT_NBAD`。上游在第一处 `CoLM_stop` 就退出，后面的行不再打印、
    /// 计数器也不清零；这里遇到中止即返回（不清零）。`nmaterials <= 0` 时什么都不做。
    pub fn report(
        &mut self,
        nmaterials: usize,
        balance_abort_nbad: i32,
        resid_abort_nbad: i32,
    ) -> BalanceReport {
        let mut out = BalanceReport::default();
        if nmaterials == 0 {
            return out;
        }
        let owner = 0;
        if self.balance_nbad > 0 {
            let d = &self.balance_worst_diag;
            let mut line = format!(
                "TRC_BAL step report: nbad_entries={} worst_abs_err={} @ipatch={} itrc={} ptype={} owner={}",
                fortran_i(self.balance_nbad, 8),
                fortran_e12_5(self.balance_worst_err.abs()),
                fortran_i(self.balance_worst_ipatch, 8),
                fortran_i(self.balance_worst_itrc, 4),
                fortran_i(self.balance_worst_ptype, 3),
                fortran_i(owner, 4),
            );
            let labels = [
                " err=",
                " dS=",
                " in=",
                " out=",
                " water_err=",
                " water_err_R=",
                " err_minus_water=",
                " water_dS=",
                " water_input=",
                " water_output=",
                " dS_minus_water_R=",
                " in_minus_water_R=",
                " out_minus_water_R=",
                " step_evap=",
                " step_rnof=",
                " water_evap=",
                " water_rnof=",
                " evap_minus_water_R=",
                " rnof_minus_water_R=",
            ];
            for (label, value) in labels.iter().zip(d.iter()) {
                line.push_str(label);
                line.push_str(&fortran_e12_5(*value));
            }
            out.lines.push(line);
            let head = |name: &str| {
                format!(
                    "{name} @ipatch={} itrc={} ptype={}",
                    fortran_i(self.balance_worst_ipatch, 8),
                    fortran_i(self.balance_worst_itrc, 4),
                    fortran_i(self.balance_worst_ptype, 3),
                )
            };
            let storage_labels = [
                "ldew",
                "soil_liq",
                "soil_ice",
                "wa",
                "wdsrf",
                "wetwat",
                "scv",
                "waterstorage",
                "leaf_iso",
                "surface_residue",
                "subsurface_residue",
                "solid",
            ];
            let mut line = head("TRC_BAL_DCOMP");
            for (label, value) in storage_labels.iter().zip(self.balance_worst_sds.iter()) {
                line.push_str(&format!(" d_{label}={}", fortran_e12_5(*value)));
            }
            out.lines.push(line);
            let mut line = head("TRC_BAL_FCOMP");
            for (label, value) in ["precip", "evap", "rsur", "rsub", "rnof", "qinfl", "qcharge"]
                .iter()
                .zip(self.balance_worst_fcomp.iter())
            {
                line.push_str(&format!(" {label}={}", fortran_e12_5(*value)));
            }
            out.lines.push(line);
            let mut line = head("TRC_BAL_SEND");
            for (label, value) in storage_labels.iter().zip(self.balance_worst_send.iter()) {
                line.push_str(&format!(" {label}={}", fortran_e12_5(*value)));
            }
            out.lines.push(line);
        }
        if self.resid_nbad > 0 {
            out.lines.push(format!(
                "TRC_BAL residual note (excluded from tol check): n_entries={} worst_abs={}",
                fortran_i(self.resid_nbad, 8),
                fortran_e12_5(self.resid_worst_abs),
            ));
        }
        if self.resid_hard_nbad > resid_abort_nbad {
            out.lines.push(format!(
                "TRC_BAL residual hard failure: n_entries={} worst_abs={} tol={} @ipatch={} itrc={} ptype={} owner={}",
                fortran_i(self.resid_hard_nbad, 8),
                fortran_e12_5(self.resid_hard_worst_abs),
                fortran_e12_5(self.resid_hard_worst_tol),
                fortran_i(self.resid_hard_worst_ipatch, 8),
                fortran_i(self.resid_hard_worst_itrc, 4),
                fortran_i(self.resid_hard_worst_ptype, 3),
                fortran_i(owner, 4),
            ));
            out.abort = Some(
                "TRC_BAL hard failure: numerical residual exceeds independent threshold".to_owned(),
            );
            return out;
        }
        if self.signature_nbad > 0 {
            out.lines.push(format!(
                "TRC_SIG step report: nbad_entries={} worst_abs={} tol={} @ipatch={} itrc={} ptype={} owner={} input_minus_water_R={} evap_minus_water_R={} rnof_minus_water_R={}",
                fortran_i(self.signature_nbad, 8),
                fortran_e12_5(self.signature_worst_abs),
                fortran_e12_5(self.signature_worst_tol),
                fortran_i(self.signature_worst_ipatch, 8),
                fortran_i(self.signature_worst_itrc, 4),
                fortran_i(self.signature_worst_ptype, 3),
                fortran_i(owner, 4),
                fortran_e12_5(self.signature_worst_terms[0]),
                fortran_e12_5(self.signature_worst_terms[1]),
                fortran_e12_5(self.signature_worst_terms[2]),
            ));
        }
        if self.signature_nbad > balance_abort_nbad {
            out.abort = Some(
                "TRC_SIG hard failure: fixed-signature flux differs from water flux times R_init"
                    .to_owned(),
            );
            return out;
        }
        if self.balance_nbad > balance_abort_nbad {
            out.abort = Some(
                "TRC_BAL hard failure: material balance error exceeds aggregate threshold"
                    .to_owned(),
            );
            return out;
        }
        *self = Self::default();
        out
    }

    /// Encode `BalanceTracker` in fixed little-endian binary format for SPMD cross-rank reduction.
    /// A clean tracker encodes to a single `[0u8]` byte.
    pub fn encode(&self) -> Vec<u8> {
        if self.is_clean() {
            return vec![0];
        }
        let mut out = Vec::with_capacity(
            1 + (1 + N_BALANCE_DIAG + 3 * N_STORAGE_DIAG + N_FLUX_DIAG + 8) * 8 + 13 * 4,
        );
        out.push(1);
        let push_f64 = |buf: &mut Vec<u8>, v: f64| buf.extend_from_slice(&v.to_le_bytes());
        let push_i32 = |buf: &mut Vec<u8>, v: i32| buf.extend_from_slice(&v.to_le_bytes());
        push_f64(&mut out, self.balance_worst_err);
        for &v in &self.balance_worst_diag {
            push_f64(&mut out, v);
        }
        for &v in &self.balance_worst_sbeg {
            push_f64(&mut out, v);
        }
        for &v in &self.balance_worst_send {
            push_f64(&mut out, v);
        }
        for &v in &self.balance_worst_sds {
            push_f64(&mut out, v);
        }
        for &v in &self.balance_worst_fcomp {
            push_f64(&mut out, v);
        }
        push_i32(&mut out, self.balance_worst_ipatch);
        push_i32(&mut out, self.balance_worst_itrc);
        push_i32(&mut out, self.balance_worst_ptype);
        push_i32(&mut out, self.balance_nbad);
        push_f64(&mut out, self.signature_worst_abs);
        push_f64(&mut out, self.signature_worst_tol);
        for &v in &self.signature_worst_terms {
            push_f64(&mut out, v);
        }
        push_i32(&mut out, self.signature_worst_ipatch);
        push_i32(&mut out, self.signature_worst_itrc);
        push_i32(&mut out, self.signature_worst_ptype);
        push_i32(&mut out, self.signature_nbad);
        push_f64(&mut out, self.resid_worst_abs);
        push_f64(&mut out, self.resid_hard_worst_abs);
        push_f64(&mut out, self.resid_hard_worst_tol);
        push_i32(&mut out, self.resid_hard_worst_ipatch);
        push_i32(&mut out, self.resid_hard_worst_itrc);
        push_i32(&mut out, self.resid_hard_worst_ptype);
        push_i32(&mut out, self.resid_nbad);
        push_i32(&mut out, self.resid_hard_nbad);
        out
    }

    /// Decode a `BalanceTracker` previously produced by [`BalanceTracker::encode`].
    pub fn decode(bytes: &[u8]) -> anyhow::Result<Self> {
        anyhow::ensure!(!bytes.is_empty(), "empty BalanceTracker payload");
        match bytes[0] {
            0 => {
                anyhow::ensure!(
                    bytes.len() == 1,
                    "clean BalanceTracker payload has {} trailing bytes",
                    bytes.len() - 1
                );
                Ok(Self::default())
            }
            1 => {
                const EXPECTED_LEN: usize =
                    1 + (1 + N_BALANCE_DIAG + 3 * N_STORAGE_DIAG + N_FLUX_DIAG + 8) * 8 + 13 * 4;
                anyhow::ensure!(
                    bytes.len() == EXPECTED_LEN,
                    "BalanceTracker payload length {} != expected {EXPECTED_LEN}",
                    bytes.len()
                );
                let mut pos = 1;
                let read_f64 = |pos: &mut usize| -> f64 {
                    let arr: [u8; 8] = bytes[*pos..*pos + 8].try_into().expect("8 bytes");
                    *pos += 8;
                    f64::from_le_bytes(arr)
                };
                let read_i32 = |pos: &mut usize| -> i32 {
                    let arr: [u8; 4] = bytes[*pos..*pos + 4].try_into().expect("4 bytes");
                    *pos += 4;
                    i32::from_le_bytes(arr)
                };
                let mut tracker = Self {
                    balance_worst_err: read_f64(&mut pos),
                    ..Self::default()
                };
                for slot in &mut tracker.balance_worst_diag {
                    *slot = read_f64(&mut pos);
                }
                for slot in &mut tracker.balance_worst_sbeg {
                    *slot = read_f64(&mut pos);
                }
                for slot in &mut tracker.balance_worst_send {
                    *slot = read_f64(&mut pos);
                }
                for slot in &mut tracker.balance_worst_sds {
                    *slot = read_f64(&mut pos);
                }
                for slot in &mut tracker.balance_worst_fcomp {
                    *slot = read_f64(&mut pos);
                }
                tracker.balance_worst_ipatch = read_i32(&mut pos);
                tracker.balance_worst_itrc = read_i32(&mut pos);
                tracker.balance_worst_ptype = read_i32(&mut pos);
                tracker.balance_nbad = read_i32(&mut pos);
                tracker.signature_worst_abs = read_f64(&mut pos);
                tracker.signature_worst_tol = read_f64(&mut pos);
                for slot in &mut tracker.signature_worst_terms {
                    *slot = read_f64(&mut pos);
                }
                tracker.signature_worst_ipatch = read_i32(&mut pos);
                tracker.signature_worst_itrc = read_i32(&mut pos);
                tracker.signature_worst_ptype = read_i32(&mut pos);
                tracker.signature_nbad = read_i32(&mut pos);
                tracker.resid_worst_abs = read_f64(&mut pos);
                tracker.resid_hard_worst_abs = read_f64(&mut pos);
                tracker.resid_hard_worst_tol = read_f64(&mut pos);
                tracker.resid_hard_worst_ipatch = read_i32(&mut pos);
                tracker.resid_hard_worst_itrc = read_i32(&mut pos);
                tracker.resid_hard_worst_ptype = read_i32(&mut pos);
                tracker.resid_nbad = read_i32(&mut pos);
                tracker.resid_hard_nbad = read_i32(&mut pos);
                debug_assert_eq!(pos, EXPECTED_LEN);
                Ok(tracker)
            }
            tag => anyhow::bail!("unknown BalanceTracker encoding tag {tag}"),
        }
    }
}

/// gfortran 的 `Iw`：右对齐，放不下时全是 `*`。
pub fn fortran_i(value: i32, width: usize) -> String {
    let text = value.to_string();
    if text.len() > width {
        "*".repeat(width)
    } else {
        format!("{text:>width$}")
    }
}

/// gfortran 的 `E12.5`：`0.ddddd` 尾数、`E±dd` 指数（|指数| > 99 时去掉 `E` 写三位），
/// 右对齐到 12 列；NaN/无穷右对齐写 `NaN`/`Infinity`。
pub fn fortran_e12_5(value: f64) -> String {
    const WIDTH: usize = 12;
    if value.is_nan() {
        return format!("{:>WIDTH$}", "NaN");
    }
    if value.is_infinite() {
        let text = if value < 0.0 { "-Infinity" } else { "Infinity" };
        return format!("{text:>WIDTH$}");
    }
    let sign = if value.is_sign_negative() { "-" } else { "" };
    let (digits, exponent) = if value == 0.0 {
        ("00000".to_owned(), 0)
    } else {
        let formatted = format!("{:.4e}", value.abs());
        let (mantissa, exp) = formatted
            .split_once('e')
            .expect("Rust scientific formatting always has an exponent");
        let exp: i32 = exp.parse().expect("integer exponent");
        (mantissa.replace('.', ""), exp + 1)
    };
    let exp_text = if exponent.abs() > 99 {
        format!(
            "{}{:03}",
            if exponent < 0 { '-' } else { '+' },
            exponent.abs()
        )
    } else {
        format!(
            "E{}{:02}",
            if exponent < 0 { '-' } else { '+' },
            exponent.abs()
        )
    };
    let body = format!("{sign}0.{digits}{exp_text}");
    if body.len() > WIDTH {
        "*".repeat(WIDTH)
    } else {
        format!("{body:>WIDTH$}")
    }
}

#[cfg(test)]
#[path = "conservation_tests.rs"]
mod tests;
