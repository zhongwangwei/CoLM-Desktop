//! 河湖材料输运（`MOD_Material_RiverLake`）。
//!
//! 水的汇流（[`super::route_system`]）逐河系并行推进，而上游的材料在**全局**子步上推进：
//! 每个全局子步里所有河系各走自己的第 s 个子步（走完的河系 `dt = 0`、`ucatfilter` 为假），
//! 供体限幅的不动点迭代按全局最大残差收敛 —— 迭代次数、因而速率的低位，取决于同一子步里
//! 所有河系。所以这里不在河系里就地推进材料，而是让水的汇流按子步记一份**磁带**
//! （[`SystemTape`]：子步长、出口面通量、子步首末的水深与蓄量、洼地溢流与堤防重新分区），
//! 汇流结束后按全局子步顺序重放。材料不回馈水（没开漫滩回馈时），两者等价。
//!
//! 下标：`[itrc][cell]`，`cell` 是全局单元流域序号（0 起），所有材料都占一行，不走通用
//! 输运的那几行保持 0。
//!
//! GIMPLE（`MOD_Material_RiverLake.F90.273t.optimized`，latlon 构建）：
//! * 质量更新 `FMA(dt, (flux_ups - trc_flux) - bif_net, mass)`，容差
//!   `FMA(dt, (|trc_flux| + |flux_ups|) + |bif_net|, |mass|) * 1e-12`；
//! * 不动点里逆流与上游来的实际入量 `FMA(dt, max(·, 0), in_mass)`；
//! * 诊断累加 `FMA(x, dt, a)`；其余逐条舍入。

#![allow(clippy::needless_range_loop, clippy::manual_clamp)]

use anyhow::{bail, ensure, Result};
use colm_core::material::{MaterialSet, TRC_TINY};
use colm_numeric::Contract;
use rayon::prelude::*;

use super::bifurcation::Bifurcation;
use super::levee::Levee;
use super::network::{RiverNetwork, RiverSystem, INLAND_DEPRESSION, RIVER_MOUTH};

/// `TRC_RESTART_NEGATIVE_DUST`。
const NEGATIVE_DUST: f64 = 1.0e-12;
/// `TRC_UPDATE_ROUNDOFF`（vendor 修的缺陷 35）。
const UPDATE_ROUNDOFF: f64 = 1.0e-12;
/// `TRC_LIMITER_RATE_TOL`。
const LIMITER_RATE_TOL: f64 = 1.0e-12;
/// `TRC_LIMITER_OUT_TINY`。
const LIMITER_OUT_TINY: f64 = 1.0e-30;
/// `TRC_LIMITER_SOFT_ITER`（只计数）。
const LIMITER_SOFT_ITER: usize = 32;
/// `trc_v_dry_off`。
pub const V_DRY_OFF: f64 = 1.0e-6;
/// `get_cell_volume` 的 `stage_restart_tol`。
const STAGE_RESTART_TOL: f64 = 1.0e-5;
/// `mt_dry_stat` 的第 1 列：交给拆分派送的干单元残水（`MOD_MT_RiverLake.F90:93-101`）。
const DRY_STAT_PROCESSED: usize = 0;
/// 第 2 列：真正送达接收方的量。
const DRY_STAT_DELIVERED: usize = 1;
/// 第 4 列：记成河口终端的汇。
const DRY_STAT_SINK: usize = 3;
/// `mt_dry_stat` 的列数（第 3 列是报告时现算的 pending 存量）。
const DRY_STAT_COLUMNS: usize = 4;

/// `[itrc][cell]` 的一组行。
pub type Rows = Vec<Vec<f64>>;

/// 河道材料的 history 累加器（`a_mt_*`，每次写 history 后清零）。
#[derive(Debug, Clone, PartialEq)]
pub struct RiverMaterialHistory {
    pub storage_mass: Vec<Vec<f64>>,
    pub water_storage: Vec<f64>,
    pub levsto_mass: Vec<Vec<f64>>,
    pub levsto_water: Vec<f64>,
    pub out: Vec<Vec<f64>>,
    pub bifout: Vec<Vec<f64>>,
    pub acctime: Vec<f64>,
}

impl RiverMaterialHistory {
    fn zeros(nmaterials: usize, n: usize) -> Self {
        Self {
            storage_mass: vec![vec![0.0; n]; nmaterials],
            water_storage: vec![0.0; n],
            levsto_mass: vec![vec![0.0; n]; nmaterials],
            levsto_water: vec![0.0; n],
            out: vec![vec![0.0; n]; nmaterials],
            bifout: vec![vec![0.0; n]; nmaterials],
            acctime: vec![0.0; n],
        }
    }

    /// `material_flush_acc`。
    pub fn reset(&mut self) {
        for rows in [
            &mut self.storage_mass,
            &mut self.levsto_mass,
            &mut self.out,
            &mut self.bifout,
        ] {
            for row in rows.iter_mut() {
                row.fill(0.0);
            }
        }
        self.water_storage.fill(0.0);
        self.levsto_water.fill(0.0);
        self.acctime.fill(0.0);
    }
}

/// 河湖材料的预报状态与诊断。
#[derive(Debug, Clone, PartialEq)]
pub struct RiverMaterials {
    pub set: MaterialSet,
    pub mass: Vec<Vec<f64>>,
    pub conc: Vec<Vec<f64>>,
    /// 堤内（受保护一侧）的材料。
    pub levsto: Vec<Vec<f64>>,
    /// 有溶解度上限的溶质的固相（可见/堤内）；没有这类材料时为 `None`。
    pub solid: Option<(Rows, Rows)>,
    pub flux_out: Vec<Vec<f64>>,
    /// 干单元清理里记成终端的汇（`mt_dry_drain`）；每次汇流调用后清零。
    pub dry_drain: Vec<Vec<f64>>,
    /// `mt_dry_pending`：干单元残水在按实际出流面拆分后仍无处可送的那份，先挂在单元里，
    /// 等下一个有水的子步放回 `mass`。
    pub dry_pending: Vec<Vec<f64>>,
    /// `mt_dry_stat`：累计的干单元账目。第 1/2/4 列见 [`DRY_STAT_PROCESSED`] 等；
    /// 第 3 列（当前 pending 存量）是报告时现算的，不是累计值，所以不在这里。
    pub dry_stat: Vec<Vec<f64>>,
    pub reactive_source: Vec<Vec<f64>>,
    /// 本汇流周期累计的径流材料与对应的水量（`acc_trc_inp`/`acc_rnof_ref`）。
    pub acc_inp: Vec<Vec<f64>>,
    pub acc_rnof_ref: Vec<f64>,
    /// 等待在第一个子步释放进河道的径流材料（带符号：负值是欠账）。
    pub inp_buf: Vec<Vec<f64>>,
    pub bif_net_saved: Vec<Vec<f64>>,
    pub history: RiverMaterialHistory,
    /// `mt_riverlake_snapshot_hist_acc`：运行终点停在窗口中间时，history 冲刷之前的原始行。
    /// 续跑写在冲刷之后，没有这份快照就会把已清零的行当窗口存下去。
    pub raw_history_at_end: Option<RiverMaterialHistory>,
    /// 限幅迭代统计（`material_limiter_stats`）。
    pub limiter_calls: usize,
    pub limiter_iter_sum: usize,
    pub limiter_iter_peak: usize,
    pub limiter_over_soft: usize,
}

/// 一个单元流域在子步首的水：`material_substep` 的 `wdsrf`、`volwater_ucat`、水库与堤内蓄量。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CellWater {
    pub wdsrf: f64,
    pub volwater_ucat: f64,
    /// 已建成的水库：本子步的 `volresv`。
    pub volresv: Option<f64>,
    /// 有堤：堤内蓄量 `levsto`。
    pub levsto: Option<f64>,
}

/// 一个子步里水对一个单元流域做的、材料要跟着重放的事。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CellSubstep {
    /// 子步首的水。
    pub start: CellWater,
    /// `hflux_fc`、`sum_hflux_riv`（求出全部面通量之后、更新蓄量之前）。
    pub hflux: f64,
    pub sum_hflux: f64,
    /// 洼地溢流：`max(volwater, 0)` 之后、截到 `rivstomax` 之前的蓄量与 `rivstomax`。
    pub overflow: Option<(f64, f64)>,
    /// 更新蓄量之后的堤防重新分区：`(vis_bef, levsto_bef, vis_aft, levsto_aft)`。
    pub levee: Option<[f64; 4]>,
    /// 子步末的水（`material_diag_accumulate_substep` 读它）。
    pub end: CellWater,
}

/// 一个河系一次汇流的磁带（单元流域按 `RiverSystem::cells` 的次序）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SystemTape {
    pub cells: Vec<usize>,
    /// 汇流开始时并入累计径流之后的堤防重新分区（`grid_riverlake_flow` 的子步循环之前）。
    pub pre_levee: Vec<Option<[f64; 4]>>,
    /// 汇流开始、并入径流之后每个单元流域的水（第一个子步之前；走完的河系也停在最后状态）。
    pub initial: Vec<CellWater>,
    /// 每个子步：`(dt, 逐单元流域)`。
    pub substeps: Vec<(f64, Vec<CellSubstep>)>,
    /// 开分汊时每个子步的 `bif_hflux_lev`（`[p*levels + l]`），与 `substeps` 一一对应；不开为空。
    pub bif_hflux_lev: Vec<Vec<f64>>,
}

impl RiverMaterials {
    /// 只对走通用陆面水输运的材料建河道状态（`river_lake_material_init`）。
    pub fn new(set: MaterialSet, n: usize) -> Self {
        let nmaterials = set.len();
        let zeros = || vec![vec![0.0; n]; nmaterials];
        let solid = set
            .materials
            .iter()
            .any(|material| material.has_dissolved_limit())
            .then(|| (zeros(), zeros()));
        Self {
            mass: zeros(),
            conc: zeros(),
            levsto: zeros(),
            solid,
            flux_out: zeros(),
            dry_drain: zeros(),
            dry_pending: zeros(),
            dry_stat: vec![vec![0.0; DRY_STAT_COLUMNS]; nmaterials],
            reactive_source: zeros(),
            acc_inp: zeros(),
            acc_rnof_ref: vec![0.0; n],
            inp_buf: zeros(),
            bif_net_saved: zeros(),
            history: RiverMaterialHistory::zeros(nmaterials, n),
            raw_history_at_end: None,
            limiter_calls: 0,
            limiter_iter_sum: 0,
            limiter_iter_peak: 0,
            limiter_over_soft: 0,
            set,
        }
    }

    fn transport(&self) -> Vec<usize> {
        self.set.transport_indices().collect()
    }

    /// `mt_riverlake_snapshot_hist_acc`：留一份冲刷前的材料历史原始行（只在终点不满窗口时调）。
    ///
    /// 上游这个快照每次重拍、不靠"已经有效就跳过"的缓存：旧实现那样会让重启后的下一个续跑
    /// 继续写第一天的旧拷贝，而不是当前累加和。
    pub fn snapshot_hist_at_end(&mut self) {
        self.raw_history_at_end = Some(self.history.clone());
    }

    /// `mt_riverlake_drop_hist_window`：丢掉从续跑读回的材料历史窗口，从重启处重新开窗。
    ///
    /// 主机判出"重启点上的窗口已经完整"时调（`hist_acc_window_restored = .false.`）：
    /// 完整窗口已经在重启前由历史文件写出，续接它会让重启后的第一个窗口覆盖两个窗口。
    pub fn drop_hist_window(&mut self) {
        self.history.reset();
        self.raw_history_at_end = None;
    }

    /// 写续跑用的材料历史行：终点快照优先（`mt_riverlake_write_restart` 的 `histsnap_valid` 支）。
    pub fn history_for_restart(&self) -> &RiverMaterialHistory {
        self.raw_history_at_end.as_ref().unwrap_or(&self.history)
    }

    /// `material_input_from_runoff`（带陆面材料）：`depth[i] = (rnof_uc*1e-3)*deltime` [m3]，
    /// `trc[itrc][i] = trc_rnof_uc*1e-3`，都是不带符号筛选的累加。
    pub fn input_from_runoff(&mut self, depth: &[f64], trc: &[Vec<f64>]) {
        let transport = self.transport();
        for i in 0..depth.len() {
            self.acc_rnof_ref[i] += depth[i];
            for &itrc in &transport {
                self.acc_inp[itrc][i] += trc[itrc][i];
            }
        }
    }

    /// 一次汇流开始：清零反应源，把本周期的累计径流材料并进待释放缓冲。
    pub fn begin_route(&mut self) {
        for row in &mut self.reactive_source {
            row.fill(0.0);
        }
        for itrc in self.transport() {
            for i in 0..self.inp_buf[itrc].len() {
                self.inp_buf[itrc][i] += self.acc_inp[itrc][i];
                self.acc_inp[itrc][i] = 0.0;
            }
        }
    }

    /// `equilibrate_river_material_cell`。
    pub(crate) fn equilibrate_cell(
        &mut self,
        i: usize,
        visible: f64,
        protected: f64,
    ) -> Result<()> {
        let Some((solid, levsto_solid)) = self.solid.as_mut() else {
            return Ok(());
        };
        for (itrc, material) in self.set.materials.iter().enumerate() {
            if !material.uses_land_water_transport() || !material.has_dissolved_limit() {
                continue;
            }
            let pools = [
                self.mass[itrc][i],
                self.levsto[itrc][i],
                solid[itrc][i],
                levsto_solid[itrc][i],
            ];
            ensure!(
                pools.iter().all(|v| v.is_finite()),
                "non-finite river solute pool before dissolution equilibrium"
            );
            ensure!(
                pools.iter().copied().fold(f64::INFINITY, f64::min) >= -NEGATIVE_DUST,
                "negative river solute pool before dissolution equilibrium"
            );
            self.mass[itrc][i] = self.mass[itrc][i].max(0.0);
            self.levsto[itrc][i] = self.levsto[itrc][i].max(0.0);
            solid[itrc][i] = solid[itrc][i].max(0.0);
            levsto_solid[itrc][i] = levsto_solid[itrc][i].max(0.0);
            material.equilibrate_dissolved(
                visible.max(0.0),
                &mut self.mass[itrc][i],
                &mut solid[itrc][i],
            );
            material.equilibrate_dissolved(
                protected.max(0.0),
                &mut self.levsto[itrc][i],
                &mut levsto_solid[itrc][i],
            );
        }
        Ok(())
    }

    /// `levee_material_repartition`：堤防重新分区后，材料跟着水在可见/堤内之间搬
    /// （可见→堤内按可见侧比值，含待释放的径流材料；堤内→可见按堤内比值）。
    pub fn levee_repartition(
        &mut self,
        i: usize,
        water: [f64; 4],
        with_pending: bool,
    ) -> Result<()> {
        let [vis_bef, lev_bef, vis_aft, lev_aft] = water;
        let d_lev = lev_aft - lev_bef;
        self.equilibrate_cell(i, vis_bef, lev_bef)?;
        if d_lev.abs() < TRC_TINY {
            return self.equilibrate_cell(i, vis_aft, lev_aft);
        }
        for (itrc, material) in self.set.materials.iter().enumerate() {
            if !material.uses_land_water_transport() {
                continue;
            }
            let pending = if with_pending {
                self.inp_buf[itrc][i].max(0.0)
            } else {
                0.0
            };
            if d_lev > 0.0 {
                let vis_total = self.mass[itrc][i] + pending;
                let mut ratio = if vis_bef > TRC_TINY {
                    vis_total / vis_bef
                } else {
                    0.0
                };
                if material.has_dissolved_limit() {
                    ratio = ratio.min(material.max_dissolved_conc);
                }
                let mut trc_move = d_lev * ratio;
                trc_move = if trc_move > 0.0 {
                    trc_move.min(vis_total.max(0.0))
                } else {
                    trc_move.max(vis_total.min(0.0))
                };
                let mass = self.mass[itrc][i];
                let debit_mass = if trc_move > 0.0 {
                    trc_move.min(mass.max(0.0))
                } else {
                    trc_move.max(mass.min(0.0))
                };
                let debit_pending = trc_move - debit_mass;
                self.mass[itrc][i] = mass - debit_mass;
                self.levsto[itrc][i] += trc_move;
                if with_pending && debit_pending.abs() > 0.0 {
                    self.inp_buf[itrc][i] -= debit_pending;
                }
            } else {
                let ratio = if lev_bef > TRC_TINY {
                    self.levsto[itrc][i] / lev_bef
                } else {
                    0.0
                };
                let mut trc_move = d_lev.abs() * ratio;
                let held = self.levsto[itrc][i];
                trc_move = if trc_move > 0.0 {
                    trc_move.min(held.max(0.0))
                } else {
                    trc_move.max(held.min(0.0))
                };
                self.levsto[itrc][i] = held - trc_move;
                self.mass[itrc][i] += trc_move;
            }
        }
        self.equilibrate_cell(i, vis_aft, lev_aft)
    }

    /// 洼地溢流（`grid_riverlake_flow` 的 `ucat_next == -10` 支）：按溢出比例带走材料，
    /// 记成本子步的出流。
    fn overflow(&mut self, i: usize, volwater: f64, rivstomax: f64, dt: f64) {
        if volwater <= 1.0e-6 {
            return;
        }
        let frac_remove = (volwater - rivstomax) / volwater;
        for (itrc, material) in self.set.materials.iter().enumerate() {
            if !material.uses_land_water_transport() {
                continue;
            }
            if let (Some((solid, _)), true) = (self.solid.as_mut(), material.has_dissolved_limit())
            {
                material.equilibrate_dissolved(
                    volwater,
                    &mut self.mass[itrc][i],
                    &mut solid[itrc][i],
                );
            }
            let removed = self.mass[itrc][i] * frac_remove;
            self.mass[itrc][i] -= removed;
            self.flux_out[itrc][i] = removed / dt;
        }
    }
}

/// `get_cell_volume`（`volwater_ucat_valid` 恒真：Rust 读回状态后总会 `rebuild_volwater`）。
fn cell_volume(net: &RiverNetwork, levee: Option<&Levee>, i: usize, water: &CellWater) -> f64 {
    if let Some(volresv) = water.volresv {
        return if volresv != colm_core::MISSING {
            volresv
        } else {
            net.curves[i].volume(water.wdsrf)
        };
    }
    let has_levee = levee.is_some_and(|levee| levee.has[i]);
    let stored = water.volwater_ucat > 0.0 || water.wdsrf <= STAGE_RESTART_TOL;
    if stored {
        return water.volwater_ucat.max(0.0);
    }
    if has_levee {
        let levee = levee.expect("levee");
        return levee
            .visible_volume_from_stage(net, i, water.wdsrf, water.levsto.unwrap_or(0.0))
            .max(0.0);
    }
    net.curves[i].volume(water.wdsrf).max(0.0)
}

/// `worker_push_data(push_ups2ucat, …, mode='sum')`：按上游序号，跳过 0、首项直接赋值。
fn push_ups(net: &RiverNetwork, values: &[f64], out: &mut [f64]) {
    for (i, ups) in net.upstream.iter().enumerate() {
        let mut total = 0.0;
        for &u in ups {
            let value = values[u];
            if value == 0.0 {
                continue;
            }
            total = if total == 0.0 {
                value * 1.0
            } else {
                total + value * 1.0
            };
        }
        out[i] = total;
    }
}

struct ReplayTopology<'a> {
    net: &'a RiverNetwork,
    cells: Option<&'a [usize]>,
    next: &'a [i32],
    upstream_csr: Option<(&'a [usize], &'a [usize])>,
}

impl<'a> ReplayTopology<'a> {
    fn global(net: &'a RiverNetwork) -> Self {
        Self {
            net,
            cells: None,
            next: &net.next,
            upstream_csr: None,
        }
    }

    fn for_system(net: &'a RiverNetwork, system: &'a RiverSystem) -> Self {
        Self {
            net,
            cells: Some(&system.cells),
            next: &system.next,
            upstream_csr: Some((&system.upstream_start, &system.upstream)),
        }
    }

    fn len(&self) -> usize {
        self.next.len()
    }

    fn global_cell(&self, i: usize) -> usize {
        self.cells.map_or(i, |cells| cells[i])
    }

    fn cell_volume(&self, levee: Option<&Levee>, i: usize, water: &CellWater) -> f64 {
        cell_volume(self.net, levee, self.global_cell(i), water)
    }

    fn has_levee(&self, levee: Option<&Levee>, i: usize) -> bool {
        let g = self.global_cell(i);
        levee.is_some_and(|l| l.has[g])
    }

    fn push_ups(&self, values: &[f64], out: &mut [f64]) {
        match self.upstream_csr {
            Some((starts, ups)) => {
                for (i, w) in starts.windows(2).enumerate() {
                    let mut total = 0.0;
                    for &u in &ups[w[0]..w[1]] {
                        let value = values[u];
                        if value == 0.0 {
                            continue;
                        }
                        total = if total == 0.0 {
                            value * 1.0
                        } else {
                            total + value * 1.0
                        };
                    }
                    out[i] = total;
                }
            }
            None => push_ups(self.net, values, out),
        }
    }

    fn push_next(&self, values: &[f64], fill: f64, out: &mut [f64]) {
        for (i, &next) in self.next.iter().enumerate() {
            out[i] = if next >= 0 {
                values[next as usize]
            } else {
                fill
            };
        }
    }
}

#[derive(Default)]
struct SubstepScratch {
    conc_flux: Vec<f64>,
    prot_conc_flux: Vec<f64>,
    conc_next: Vec<f64>,
    trc_flux: Vec<f64>,
    flux_ups: Vec<f64>,
    out_mass: Vec<f64>,
    out_mass_lev: Vec<f64>,
    rate_cell: Vec<f64>,
    rate_cell_lev: Vec<f64>,
    rate_next: Vec<f64>,
    in_mass: Vec<f64>,
    in_mass_lev: Vec<f64>,
    inp_step: Vec<f64>,
    bif_net: Vec<f64>,
    bif_lev_net: Vec<f64>,
    recv: Vec<f64>,
    pth_levtrc: Vec<f64>,
}

#[derive(Default)]
struct DiagScratch {
    volwater: Vec<f64>,
    dry_split: Vec<Vec<f64>>,
    dry_split_dirty: bool,
    active_flux: Vec<f64>,
    up_rev: Vec<f64>,
    rev_sum: Vec<f64>,
    bif_out: Vec<f64>,
    out_total: Vec<f64>,
    donor_out: Vec<f64>,
    received_visible: Vec<f64>,
    fwd_send: Vec<f64>,
    rev_send: Vec<f64>,
    fwd_recv: Vec<f64>,
    rev_recv: Vec<f64>,
    dry_coeff: Vec<f64>,
}

impl DiagScratch {
    fn prepare_header(&mut self, nmaterials: usize, n: usize) {
        self.volwater.resize(n, 0.0);
        if self.dry_split.len() != nmaterials {
            self.dry_split.resize_with(nmaterials, Vec::new);
            self.dry_split_dirty = true;
        }
        if self.dry_split_dirty || self.dry_split.iter().any(|r| r.len() != n) {
            for row in &mut self.dry_split {
                row.resize(n, 0.0);
                row.fill(0.0);
            }
            self.dry_split_dirty = false;
        }
    }

    fn prepare_split(&mut self, n: usize) {
        let zero = |buf: &mut Vec<f64>| {
            buf.resize(n, 0.0);
            buf.fill(0.0);
        };
        zero(&mut self.active_flux);
        zero(&mut self.up_rev);
        zero(&mut self.rev_sum);
        zero(&mut self.bif_out);
        zero(&mut self.out_total);
        zero(&mut self.donor_out);
        zero(&mut self.received_visible);
        zero(&mut self.fwd_send);
        zero(&mut self.rev_send);
        zero(&mut self.fwd_recv);
        zero(&mut self.rev_recv);
        zero(&mut self.dry_coeff);
    }
}

impl SubstepScratch {
    fn prepare(&mut self, n: usize, pth_len: usize) {
        let prep = |buf: &mut Vec<f64>, val: f64| {
            buf.resize(n, val);
            buf.fill(val);
        };
        prep(&mut self.conc_flux, 0.0);
        prep(&mut self.prot_conc_flux, 0.0);
        prep(&mut self.conc_next, 0.0);
        prep(&mut self.trc_flux, 0.0);
        prep(&mut self.flux_ups, 0.0);
        prep(&mut self.out_mass, 0.0);
        prep(&mut self.out_mass_lev, 0.0);
        prep(&mut self.rate_cell, 0.0);
        prep(&mut self.rate_cell_lev, 1.0);
        prep(&mut self.rate_next, 0.0);
        prep(&mut self.in_mass, 0.0);
        prep(&mut self.in_mass_lev, 0.0);
        prep(&mut self.inp_step, 0.0);
        prep(&mut self.bif_net, 0.0);
        prep(&mut self.bif_lev_net, 0.0);
        prep(&mut self.recv, 0.0);
        self.pth_levtrc.resize(pth_len, 0.0);
        self.pth_levtrc.fill(0.0);
    }
}

/// 一个全局子步里每个单元流域看到的水（走完的河系停在最后状态、`dt = 0`）。
struct GlobalSubstep<'a> {
    dt: Vec<f64>,
    active: Vec<bool>,
    hflux: Vec<f64>,
    start: Vec<CellWater>,
    /// 分汊路径与本子步的 `bif_hflux_lev`（`do_bif = .true.`）。
    bif: Option<(&'a Bifurcation, &'a [f64])>,
}

fn gather_rows(rows: &[Vec<f64>], cells: &[usize]) -> Vec<Vec<f64>> {
    rows.iter()
        .map(|row| cells.iter().map(|&i| row[i]).collect())
        .collect()
}

fn scatter_rows(src: &[Vec<f64>], dst: &mut [Vec<f64>], cells: &[usize]) {
    for (dst_row, src_row) in dst.iter_mut().zip(src.iter()) {
        for (k, &i) in cells.iter().enumerate() {
            dst_row[i] = src_row[k];
        }
    }
}

impl RiverMaterials {
    fn gather_system(&self, cells: &[usize]) -> Self {
        let m = cells.len();
        let nmaterials = self.set.len();
        Self {
            set: self.set.clone(),
            mass: gather_rows(&self.mass, cells),
            conc: gather_rows(&self.conc, cells),
            levsto: gather_rows(&self.levsto, cells),
            solid: self
                .solid
                .as_ref()
                .map(|(s, ls)| (gather_rows(s, cells), gather_rows(ls, cells))),
            flux_out: gather_rows(&self.flux_out, cells),
            dry_drain: vec![vec![0.0; m]; nmaterials],
            dry_pending: gather_rows(&self.dry_pending, cells),
            dry_stat: vec![vec![0.0; DRY_STAT_COLUMNS]; nmaterials],
            reactive_source: vec![vec![0.0; m]; nmaterials],
            acc_inp: vec![vec![0.0; m]; nmaterials],
            acc_rnof_ref: vec![0.0; m],
            inp_buf: gather_rows(&self.inp_buf, cells),
            bif_net_saved: gather_rows(&self.bif_net_saved, cells),
            history: RiverMaterialHistory {
                storage_mass: gather_rows(&self.history.storage_mass, cells),
                water_storage: cells
                    .iter()
                    .map(|&i| self.history.water_storage[i])
                    .collect(),
                levsto_mass: gather_rows(&self.history.levsto_mass, cells),
                levsto_water: cells
                    .iter()
                    .map(|&i| self.history.levsto_water[i])
                    .collect(),
                out: gather_rows(&self.history.out, cells),
                bifout: gather_rows(&self.history.bifout, cells),
                acctime: cells.iter().map(|&i| self.history.acctime[i]).collect(),
            },
            raw_history_at_end: None,
            limiter_calls: 0,
            limiter_iter_sum: 0,
            limiter_iter_peak: 0,
            limiter_over_soft: 0,
        }
    }

    fn scatter_system(&mut self, local: &Self, cells: &[usize]) {
        scatter_rows(&local.mass, &mut self.mass, cells);
        scatter_rows(&local.conc, &mut self.conc, cells);
        scatter_rows(&local.levsto, &mut self.levsto, cells);
        if let (Some((dst_s, dst_ls)), Some((src_s, src_ls))) =
            (self.solid.as_mut(), local.solid.as_ref())
        {
            scatter_rows(src_s, dst_s, cells);
            scatter_rows(src_ls, dst_ls, cells);
        }
        scatter_rows(&local.flux_out, &mut self.flux_out, cells);
        scatter_rows(&local.dry_pending, &mut self.dry_pending, cells);
        scatter_rows(&local.inp_buf, &mut self.inp_buf, cells);
        scatter_rows(&local.bif_net_saved, &mut self.bif_net_saved, cells);
        scatter_rows(
            &local.history.storage_mass,
            &mut self.history.storage_mass,
            cells,
        );
        scatter_rows(
            &local.history.levsto_mass,
            &mut self.history.levsto_mass,
            cells,
        );
        scatter_rows(&local.history.out, &mut self.history.out, cells);
        scatter_rows(&local.history.bifout, &mut self.history.bifout, cells);
        for (k, &i) in cells.iter().enumerate() {
            self.history.water_storage[i] = local.history.water_storage[k];
            self.history.levsto_water[i] = local.history.levsto_water[k];
            self.history.acctime[i] = local.history.acctime[k];
        }
        for (dst_row, src_row) in self.dry_stat.iter_mut().zip(local.dry_stat.iter()) {
            for (d, s) in dst_row.iter_mut().zip(src_row.iter()) {
                *d += *s;
            }
        }
        self.limiter_calls += local.limiter_calls;
        self.limiter_iter_sum += local.limiter_iter_sum;
        self.limiter_iter_peak = self.limiter_iter_peak.max(local.limiter_iter_peak);
        self.limiter_over_soft += local.limiter_over_soft;
    }

    fn gather_system_tracer(&self, cells: &[usize], itrc: usize, write_water_hist: bool) -> Self {
        let m = cells.len();
        let gather_one = |row: &[f64]| -> Vec<f64> { cells.iter().map(|&i| row[i]).collect() };
        let solid = if self.set.materials[itrc].has_dissolved_limit() {
            self.solid
                .as_ref()
                .map(|(s, ls)| (vec![gather_one(&s[itrc])], vec![gather_one(&ls[itrc])]))
        } else {
            None
        };
        Self {
            set: MaterialSet {
                materials: vec![self.set.materials[itrc].clone()],
            },
            mass: vec![gather_one(&self.mass[itrc])],
            conc: vec![gather_one(&self.conc[itrc])],
            levsto: vec![gather_one(&self.levsto[itrc])],
            solid,
            flux_out: vec![gather_one(&self.flux_out[itrc])],
            dry_drain: vec![vec![0.0; m]],
            dry_pending: vec![gather_one(&self.dry_pending[itrc])],
            dry_stat: vec![vec![0.0; DRY_STAT_COLUMNS]],
            reactive_source: vec![vec![0.0; m]],
            acc_inp: vec![vec![0.0; m]],
            acc_rnof_ref: vec![0.0; m],
            inp_buf: vec![gather_one(&self.inp_buf[itrc])],
            bif_net_saved: vec![gather_one(&self.bif_net_saved[itrc])],
            history: RiverMaterialHistory {
                storage_mass: vec![gather_one(&self.history.storage_mass[itrc])],
                water_storage: if write_water_hist {
                    gather_one(&self.history.water_storage)
                } else {
                    Vec::new()
                },
                levsto_mass: vec![gather_one(&self.history.levsto_mass[itrc])],
                levsto_water: if write_water_hist {
                    gather_one(&self.history.levsto_water)
                } else {
                    Vec::new()
                },
                out: vec![gather_one(&self.history.out[itrc])],
                bifout: vec![gather_one(&self.history.bifout[itrc])],
                acctime: if write_water_hist {
                    gather_one(&self.history.acctime)
                } else {
                    Vec::new()
                },
            },
            raw_history_at_end: None,
            limiter_calls: 0,
            limiter_iter_sum: 0,
            limiter_iter_peak: 0,
            limiter_over_soft: 0,
        }
    }

    fn scatter_system_tracer(
        &mut self,
        local: &Self,
        cells: &[usize],
        itrc: usize,
        write_water_hist: bool,
    ) {
        let scatter_one = |src: &[f64], dst: &mut [f64]| {
            for (k, &i) in cells.iter().enumerate() {
                dst[i] = src[k];
            }
        };
        scatter_one(&local.mass[0], &mut self.mass[itrc]);
        scatter_one(&local.conc[0], &mut self.conc[itrc]);
        scatter_one(&local.levsto[0], &mut self.levsto[itrc]);
        if let (Some((dst_s, dst_ls)), Some((src_s, src_ls))) =
            (self.solid.as_mut(), local.solid.as_ref())
        {
            scatter_one(&src_s[0], &mut dst_s[itrc]);
            scatter_one(&src_ls[0], &mut dst_ls[itrc]);
        }
        scatter_one(&local.flux_out[0], &mut self.flux_out[itrc]);
        scatter_one(&local.dry_pending[0], &mut self.dry_pending[itrc]);
        scatter_one(&local.inp_buf[0], &mut self.inp_buf[itrc]);
        scatter_one(&local.bif_net_saved[0], &mut self.bif_net_saved[itrc]);
        scatter_one(
            &local.history.storage_mass[0],
            &mut self.history.storage_mass[itrc],
        );
        scatter_one(
            &local.history.levsto_mass[0],
            &mut self.history.levsto_mass[itrc],
        );
        scatter_one(&local.history.out[0], &mut self.history.out[itrc]);
        scatter_one(&local.history.bifout[0], &mut self.history.bifout[itrc]);
        if write_water_hist {
            scatter_one(
                &local.history.water_storage,
                &mut self.history.water_storage,
            );
            scatter_one(&local.history.levsto_water, &mut self.history.levsto_water);
            scatter_one(&local.history.acctime, &mut self.history.acctime);
        }
        for (d, s) in self.dry_stat[itrc].iter_mut().zip(local.dry_stat[0].iter()) {
            *d += *s;
        }
        self.limiter_calls += local.limiter_calls;
        self.limiter_iter_sum += local.limiter_iter_sum;
        self.limiter_iter_peak = self.limiter_iter_peak.max(local.limiter_iter_peak);
        self.limiter_over_soft += local.limiter_over_soft;
    }

    /// 汇流结束后按全局子步重放磁带（`material_substep` → 逐单元流域的溢流与堤防 →
    /// `material_diag_accumulate_substep`）。`tapes` 覆盖网络里所有河系。
    pub fn replay(
        &mut self,
        net: &RiverNetwork,
        levee: Option<&Levee>,
        bif: Option<&Bifurcation>,
        tapes: &[SystemTape],
    ) -> Result<()> {
        let can_parallel_systems = bif.is_none()
            && tapes.len() > 1
            && tapes.len() == net.systems.len()
            && net
                .systems
                .iter()
                .zip(tapes)
                .all(|(sys, tape)| sys.cells == tape.cells);
        if can_parallel_systems {
            return self.replay_systems_parallel(net, levee, tapes);
        }
        self.replay_global_serial(net, levee, bif, tapes)
    }

    fn replay_systems_parallel(
        &mut self,
        net: &RiverNetwork,
        levee: Option<&Levee>,
        tapes: &[SystemTape],
    ) -> Result<()> {
        const TRACER_SPLIT_MIN_CELLS: usize = 512;
        #[derive(Clone, Copy)]
        enum ReplayTask {
            SingleTracer {
                sys_idx: usize,
                itrc: usize,
                write_water_hist: bool,
                size: usize,
            },
            WholeSystem {
                sys_idx: usize,
                size: usize,
            },
        }
        impl ReplayTask {
            fn size(self) -> usize {
                match self {
                    Self::SingleTracer { size, .. } | Self::WholeSystem { size, .. } => size,
                }
            }
        }

        self.begin_route();
        let transport = self.transport();
        let mut tasks = Vec::new();
        for (sys_idx, system) in net.systems.iter().enumerate() {
            let size = system.cells.len();
            if transport.len() > 1 && size >= TRACER_SPLIT_MIN_CELLS {
                for (pos, &itrc) in transport.iter().enumerate() {
                    tasks.push(ReplayTask::SingleTracer {
                        sys_idx,
                        itrc,
                        write_water_hist: pos == 0,
                        size,
                    });
                }
            } else {
                tasks.push(ReplayTask::WholeSystem { sys_idx, size });
            }
        }
        // Schedule largest basins/tracers first so multi-core load stays balanced.
        tasks.sort_by_key(|b| std::cmp::Reverse(b.size()));

        let completed: Vec<(ReplayTask, RiverMaterials)> = tasks
            .par_iter()
            .with_max_len(1)
            .map(|&task| {
                let (sys_idx, mut local) = match task {
                    ReplayTask::SingleTracer {
                        sys_idx,
                        itrc,
                        write_water_hist,
                        ..
                    } => {
                        let cells = &net.systems[sys_idx].cells;
                        (
                            sys_idx,
                            self.gather_system_tracer(cells, itrc, write_water_hist),
                        )
                    }
                    ReplayTask::WholeSystem { sys_idx, .. } => {
                        let cells = &net.systems[sys_idx].cells;
                        (sys_idx, self.gather_system(cells))
                    }
                };
                let system = &net.systems[sys_idx];
                let tape = &tapes[sys_idx];
                let m = system.cells.len();
                for (k, &water) in tape.pre_levee.iter().enumerate() {
                    if let Some(water) = water {
                        local.levee_repartition(k, water, true)?;
                    }
                }
                let topo = ReplayTopology::for_system(net, system);
                let mut scratch = SubstepScratch::default();
                let mut diag_scratch = DiagScratch::default();
                let mut step = GlobalSubstep {
                    dt: vec![0.0; m],
                    active: vec![true; m],
                    hflux: vec![0.0; m],
                    start: vec![CellWater::default(); m],
                    bif: None,
                };
                let mut end = vec![CellWater::default(); m];
                for (dt, cells) in &tape.substeps {
                    step.dt.fill(*dt);
                    step.active.fill(true);
                    for (k, cell) in cells.iter().enumerate() {
                        step.hflux[k] = cell.hflux;
                        step.start[k] = cell.start;
                    }
                    local.substep_with_topology(&topo, levee, &step, &mut scratch)?;
                    for (k, cell) in cells.iter().enumerate() {
                        if let Some((volwater, rivstomax)) = cell.overflow {
                            local.overflow(k, volwater, rivstomax, *dt);
                        }
                        if let Some(water) = cell.levee {
                            local.levee_repartition(k, water, false)?;
                        }
                        end[k] = cell.end;
                    }
                    local.diag_accumulate_with_topology(
                        &topo,
                        levee,
                        &step,
                        &end,
                        true,
                        &mut diag_scratch,
                    )?;
                }
                local.release_dry_pending();
                Ok((task, local))
            })
            .collect::<Result<Vec<_>>>()?;

        for (task, local) in &completed {
            match *task {
                ReplayTask::SingleTracer {
                    sys_idx,
                    itrc,
                    write_water_hist,
                    ..
                } => {
                    self.scatter_system_tracer(
                        local,
                        &net.systems[sys_idx].cells,
                        itrc,
                        write_water_hist,
                    );
                }
                ReplayTask::WholeSystem { sys_idx, .. } => {
                    self.scatter_system(local, &net.systems[sys_idx].cells);
                }
            }
        }
        self.acc_rnof_ref.fill(0.0);
        for row in &mut self.dry_drain {
            row.fill(0.0);
        }
        Ok(())
    }

    pub(crate) fn replay_global_serial(
        &mut self,
        net: &RiverNetwork,
        levee: Option<&Levee>,
        bif: Option<&Bifurcation>,
        tapes: &[SystemTape],
    ) -> Result<()> {
        let n = net.len();
        // `trc_inp_buf += acc_trc_inp` 在汇流开始的堤防重新分区之前。
        self.begin_route();
        // 汇流开始的堤防重新分区（带待释放的径流材料）。
        for tape in tapes {
            for (k, &i) in tape.cells.iter().enumerate() {
                if let Some(water) = tape.pre_levee[k] {
                    self.levee_repartition(i, water, true)?;
                }
            }
        }
        let rounds = tapes
            .iter()
            .map(|tape| tape.substeps.len())
            .max()
            .unwrap_or(0);
        // 每个单元流域"当前"的水：子步首时更新为该子步的首态，走完的河系停在末态。
        let mut hflux_stale = vec![0.0; n];
        let mut current = vec![CellWater::default(); n];
        for tape in tapes {
            for (k, &i) in tape.cells.iter().enumerate() {
                current[i] = tape.initial[k];
            }
        }
        let topo = ReplayTopology::global(net);
        let mut scratch = SubstepScratch::default();
        let mut diag_scratch = DiagScratch::default();
        for s in 0..rounds {
            // 开分汊时全网一个河系（只有一盘磁带），路径通量取它这一子步的记录。
            let bif_step = match bif {
                Some(bif) => {
                    let layers = tapes
                        .first()
                        .and_then(|tape| tape.bif_hflux_lev.get(s))
                        .ok_or_else(|| {
                            anyhow::anyhow!("the bifurcation tape misses substep {s}")
                        })?;
                    Some((bif, layers.as_slice()))
                }
                None => None,
            };
            let mut global = GlobalSubstep {
                dt: vec![0.0; n],
                active: vec![false; n],
                hflux: hflux_stale.clone(),
                start: current.clone(),
                bif: bif_step,
            };
            for tape in tapes {
                let Some((dt, cells)) = tape.substeps.get(s) else {
                    continue;
                };
                for (k, &i) in tape.cells.iter().enumerate() {
                    global.dt[i] = *dt;
                    global.active[i] = true;
                    global.hflux[i] = cells[k].hflux;
                    global.start[i] = cells[k].start;
                }
            }
            self.substep_with_topology(&topo, levee, &global, &mut scratch)?;
            // 逐单元流域：洼地溢流，再是堤防重新分区（与水的更新循环同序）。
            for tape in tapes {
                let Some((dt, cells)) = tape.substeps.get(s) else {
                    continue;
                };
                for (k, &i) in tape.cells.iter().enumerate() {
                    let cell = &cells[k];
                    if let Some((volwater, rivstomax)) = cell.overflow {
                        self.overflow(i, volwater, rivstomax, *dt);
                    }
                    if let Some(water) = cell.levee {
                        self.levee_repartition(i, water, false)?;
                    }
                    current[i] = cell.end;
                    hflux_stale[i] = cell.hflux;
                }
            }
            // 上游唯一的调用点（`MOD_MT_RiverLakeCoupling.F90:516/520`）传
            // `allow_reverse_flow = .true.`：水的汇流在 Rust 侧没有关逆流的开关，所以这里恒为真。
            self.diag_accumulate_with_topology(
                &topo,
                levee,
                &global,
                &current,
                true,
                &mut diag_scratch,
            )?;
        }
        // `mt_riverlake_release_pending_drain`：汇流调用末尾把还没等到的方向残水放回库存，
        // 这样 pending 永远不会跨重启/窗口边界丢，也不需要写进续跑文件。
        self.release_dry_pending();
        // 汇流周期结束（`grid_riverlake_flow` 末尾）：径流参考水量与干单元流域汇清零
        // （`acc_trc_inp` 已在开始时并进缓冲）。
        self.acc_rnof_ref.fill(0.0);
        for row in &mut self.dry_drain {
            row.fill(0.0);
        }
        Ok(())
    }

    /// `mt_riverlake_release_pending_drain`：把待定的干单元残水放回可见库存。
    fn release_dry_pending(&mut self) {
        for itrc in self.transport() {
            for i in 0..self.dry_pending[itrc].len() {
                let pending = self.dry_pending[itrc][i];
                if pending > TRC_TINY {
                    self.mass[itrc][i] += pending;
                    self.dry_pending[itrc][i] = 0.0;
                }
            }
        }
    }

    /// `material_substep`（`do_bif` 由 `step.bif` 决定）。
    #[allow(dead_code)]
    fn substep(
        &mut self,
        net: &RiverNetwork,
        levee: Option<&Levee>,
        step: &GlobalSubstep<'_>,
    ) -> Result<()> {
        let mut scratch = SubstepScratch::default();
        self.substep_with_topology(&ReplayTopology::global(net), levee, step, &mut scratch)
    }

    fn substep_with_topology(
        &mut self,
        topo: &ReplayTopology<'_>,
        levee: Option<&Levee>,
        step: &GlobalSubstep<'_>,
        scratch: &mut SubstepScratch,
    ) -> Result<()> {
        let n = topo.len();
        let limiter_max_iter = 2 * n + 1;
        let (paths, levels) = step
            .bif
            .map_or((0, 0), |(bif, _)| (bif.paths(), bif.levels));
        scratch.prepare(n, paths * levels);
        let conc_flux = &mut scratch.conc_flux;
        let prot_conc_flux = &mut scratch.prot_conc_flux;
        let conc_next = &mut scratch.conc_next;
        let trc_flux = &mut scratch.trc_flux;
        let flux_ups = &mut scratch.flux_ups;
        let out_mass = &mut scratch.out_mass;
        let out_mass_lev = &mut scratch.out_mass_lev;
        let rate_cell = &mut scratch.rate_cell;
        let rate_cell_lev = &mut scratch.rate_cell_lev;
        let rate_next = &mut scratch.rate_next;
        let in_mass = &mut scratch.in_mass;
        let in_mass_lev = &mut scratch.in_mass_lev;
        let inp_step = &mut scratch.inp_step;
        let bif_net = &mut scratch.bif_net;
        let bif_lev_net = &mut scratch.bif_lev_net;
        let recv = &mut scratch.recv;
        let pth_levtrc = &mut scratch.pth_levtrc;
        // `material_bif_path_levee_sides`：下游不在网络里时 `has_levee_dn_pth` 的填充值是 0。
        let sides = |i_up: usize, i_dn: Option<usize>| -> (bool, bool) {
            match levee {
                Some(levee) => (
                    levee.has[topo.global_cell(i_up)],
                    i_dn.is_some_and(|d| levee.has[topo.global_cell(d)]),
                ),
                None => (false, false),
            }
        };
        for itrc in 0..self.set.len() {
            if !self.set.materials[itrc].uses_land_water_transport() {
                continue;
            }
            let material = &self.set.materials[itrc];
            let mut r_fill = material.init_water_ratio();
            if material.has_dissolved_limit() {
                r_fill = r_fill.min(material.max_dissolved_conc);
            }
            // 1. 子步首单池状态的浓度（并释放待释放的正径流材料）。
            for i in 0..n {
                let volwater = topo.cell_volume(levee, i, &step.start[i]);
                let dt_i = step.dt[i];
                let mass = self.mass[itrc][i];
                ensure!(
                    mass.is_finite(),
                    "non-finite river material mass before transport"
                );
                ensure!(
                    mass >= -NEGATIVE_DUST,
                    "negative river material mass before transport"
                );
                if mass < 0.0 {
                    self.mass[itrc][i] = 0.0;
                }
                let held = self.levsto[itrc][i];
                ensure!(
                    held.is_finite(),
                    "non-finite protected material mass before transport"
                );
                ensure!(
                    held >= -NEGATIVE_DUST,
                    "negative protected material mass before transport"
                );
                if held < 0.0 {
                    self.levsto[itrc][i] = 0.0;
                }
                let release = self.inp_buf[itrc][i].max(0.0);
                self.inp_buf[itrc][i] -= release;
                self.mass[itrc][i] += release;
                // `mt_dry_pending`：干单元清理时无处可送的残水回到单元库存。上游只在活跃
                // 子步（`ucatfilter` 且 `dt_i > 0`）释放；走完的河系留下的残水由汇流末尾的
                // `mt_riverlake_release_pending_drain` 统一释放，所以不会跨重启丢。
                if step.active[i] && dt_i > 0.0 {
                    let pending = self.dry_pending[itrc][i];
                    if pending > TRC_TINY {
                        self.mass[itrc][i] += pending;
                        self.dry_pending[itrc][i] = 0.0;
                    }
                }
                // 有堤单元流域的堤内水（子步首）。
                let leveed = topo
                    .has_levee(levee, i)
                    .then(|| step.start[i].levsto.unwrap_or(0.0));
                if let (Some((solid, levsto_solid)), true) =
                    (self.solid.as_mut(), material.has_dissolved_limit())
                {
                    material.equilibrate_dissolved(
                        volwater,
                        &mut self.mass[itrc][i],
                        &mut solid[itrc][i],
                    );
                    if let Some(levsto) = leveed {
                        material.equilibrate_dissolved(
                            levsto,
                            &mut self.levsto[itrc][i],
                            &mut levsto_solid[itrc][i],
                        );
                    }
                }
                self.conc[itrc][i] = if volwater <= V_DRY_OFF {
                    0.0
                } else {
                    self.mass[itrc][i] / volwater
                };
                conc_flux[i] = if volwater > V_DRY_OFF {
                    self.mass[itrc][i] / volwater
                } else {
                    let volflux = (step.hflux[i].abs() * dt_i).max(V_DRY_OFF);
                    if material.has_dissolved_limit() {
                        0.0
                    } else {
                        self.mass[itrc][i] / volflux
                    }
                };
                prot_conc_flux[i] = conc_flux[i];
                if let Some(levsto) = leveed {
                    ensure!(
                        levsto.is_finite() && levsto >= 0.0,
                        "invalid protected water storage before material transport"
                    );
                    prot_conc_flux[i] = if levsto > 0.0 {
                        let conc = self.levsto[itrc][i] / levsto;
                        ensure!(
                            conc.is_finite(),
                            "non-finite protected material concentration"
                        );
                        conc
                    } else {
                        0.0
                    };
                }
            }
            // 3–5. 下游浓度、迎风通量、上游汇总。
            topo.push_next(conc_flux, r_fill, conc_next);
            for i in 0..n {
                trc_flux[i] = if !step.active[i] {
                    0.0
                } else if step.hflux[i] >= 0.0 {
                    conc_flux[i] * step.hflux[i]
                } else {
                    conc_next[i] * step.hflux[i]
                };
            }
            // 6. 分汊路径的逐层材料通量（上游一侧的符号），并入两侧的净通量。
            bif_net.fill(0.0);
            bif_lev_net.fill(0.0);
            if let Some((bif, layers)) = step.bif {
                pth_levtrc.fill(0.0);
                for p in 0..paths {
                    let i_up = bif.upst[p];
                    if !step.active[i_up] {
                        continue;
                    }
                    let i_dn = bif.down[p];
                    let (up_lev, dn_lev) = sides(i_up, i_dn);
                    for l in 0..levels {
                        let w = layers[p * levels + l];
                        if w.abs() <= TRC_TINY {
                            continue;
                        }
                        let fl = if w >= 0.0 {
                            if l > 0 && up_lev {
                                prot_conc_flux[i_up] * w
                            } else {
                                conc_flux[i_up] * w
                            }
                        } else if l > 0 && dn_lev {
                            i_dn.map_or(0.0, |d| prot_conc_flux[d]) * w
                        } else {
                            i_dn.map_or(0.0, |d| conc_flux[d]) * w
                        };
                        pth_levtrc[p * levels + l] = fl;
                        if l > 0 && up_lev {
                            bif_lev_net[i_up] += fl;
                        } else {
                            bif_net[i_up] += fl;
                        }
                        // 下游在网络里就地扣；不在网络里的那份推给 `push_bif_influx`，单进程下没有接收方。
                        if let Some(d) = i_dn {
                            if l > 0 && dn_lev {
                                bif_lev_net[d] -= fl;
                            } else {
                                bif_net[d] -= fl;
                            }
                        }
                    }
                }
            }
            // 7a. 每个供体的总出量（顺流出口 + 下游对上游的逆流 + 分汊路径的发送方）。
            for i in 0..n {
                out_mass[i] = if step.hflux[i] >= 0.0 {
                    trc_flux[i].abs() * step.dt[i]
                } else {
                    0.0
                };
                rate_cell[i] = if step.hflux[i] < 0.0 {
                    trc_flux[i].abs() * step.dt[i]
                } else {
                    0.0
                };
            }
            topo.push_ups(rate_cell, rate_next);
            for i in 0..n {
                out_mass[i] += rate_next[i];
                out_mass_lev[i] = 0.0;
            }
            if let Some((bif, layers)) = step.bif {
                let mut dn_out_vis = vec![0.0; paths];
                let mut dn_out_lev = vec![0.0; paths];
                for p in 0..paths {
                    let i_up = bif.upst[p];
                    let dt_i = step.dt[i_up];
                    let i_dn = bif.down[p];
                    let (up_lev, dn_lev) = sides(i_up, i_dn);
                    for l in 0..levels {
                        let w = layers[p * levels + l];
                        if w.abs() <= TRC_TINY {
                            continue;
                        }
                        let fl = pth_levtrc[p * levels + l];
                        if w >= 0.0 {
                            if l > 0 && up_lev {
                                out_mass_lev[i_up] += fl.abs() * dt_i;
                            } else {
                                out_mass[i_up] += fl.abs() * dt_i;
                            }
                        } else {
                            // 下游供体的子步长（`dt_dn_pth` 的填充值 0）。
                            let dt_donor = i_dn.map_or(0.0, |d| step.dt[d]);
                            if dt_donor <= 0.0 {
                                continue;
                            }
                            if l > 0 && dn_lev {
                                dn_out_lev[p] += fl.abs() * dt_donor;
                            } else {
                                dn_out_vis[p] += fl.abs() * dt_donor;
                            }
                        }
                    }
                }
                recv.fill(0.0);
                bif.push_influx(&dn_out_vis, recv);
                for i in 0..n {
                    out_mass[i] += recv[i];
                }
                bif.push_influx(&dn_out_lev, recv);
                for i in 0..n {
                    out_mass_lev[i] += recv[i];
                }
            }
            // 7b. 供体速率的单调不动点，从 T(0) 起。
            let mut delta = 0.0f64;
            for i in 0..n {
                let mass = self.mass[itrc][i];
                ensure!(
                    mass.is_finite() && out_mass[i].is_finite() && out_mass_lev[i].is_finite(),
                    "non-finite river material donor limiter state"
                );
                ensure!(
                    mass >= -NEGATIVE_DUST,
                    "negative river material mass entered donor limiter"
                );
                ensure!(
                    out_mass[i] >= 0.0 && out_mass_lev[i] >= 0.0,
                    "negative river material gross outflow demand"
                );
                rate_cell[i] = if out_mass[i] > LIMITER_OUT_TINY {
                    (mass.max(0.0) / out_mass[i]).min(1.0)
                } else {
                    1.0
                };
                rate_cell_lev[i] = if out_mass_lev[i] > LIMITER_OUT_TINY {
                    let held = self.levsto[itrc][i];
                    ensure!(
                        held.is_finite(),
                        "non-finite protected material donor limiter state"
                    );
                    ensure!(
                        held >= -NEGATIVE_DUST,
                        "negative protected material mass entered donor limiter"
                    );
                    (held.max(0.0) / out_mass_lev[i]).min(1.0)
                } else {
                    1.0
                };
                delta = delta.max(1.0 - rate_cell[i]).max(1.0 - rate_cell_lev[i]);
            }
            ensure!(
                delta.is_finite(),
                "non-finite river material donor limiter residual"
            );
            let mut converged = delta <= LIMITER_RATE_TOL;
            let mut iters_used = 0;
            recv.fill(0.0);
            for iter in 1..=limiter_max_iter {
                if converged {
                    break;
                }
                iters_used = iter;
                if iter == LIMITER_SOFT_ITER {
                    self.limiter_over_soft += 1;
                }
                topo.push_next(rate_cell, 1.0, rate_next);
                in_mass.fill(0.0);
                in_mass_lev.fill(0.0);
                inp_step.fill(0.0);
                for i in 0..n {
                    let dt_i = step.dt[i];
                    if dt_i <= 0.0 {
                        continue;
                    }
                    if step.hflux[i] >= 0.0 {
                        inp_step[i] = (trc_flux[i] * rate_cell[i]).max(0.0);
                    } else {
                        in_mass[i] =
                            dt_i.contract((-(trc_flux[i] * rate_next[i])).max(0.0), in_mass[i]);
                    }
                }
                topo.push_ups(inp_step, flux_ups);
                for i in 0..n {
                    let dt_i = step.dt[i];
                    if dt_i > 0.0 {
                        in_mass[i] = dt_i.contract(flux_ups[i].max(0.0), in_mass[i]);
                    }
                }
                // 分汊路径实际送达的量：逐路径重建（净通量会掩盖同一单元流域的同时进出）。
                if let Some((bif, layers)) = step.bif {
                    for p in 0..paths {
                        let i_up = bif.upst[p];
                        let dt_i = step.dt[i_up];
                        if dt_i <= 0.0 {
                            continue;
                        }
                        let i_dn = bif.down[p];
                        let (up_lev, dn_lev) = sides(i_up, i_dn);
                        for l in 0..levels {
                            let w = layers[p * levels + l];
                            let fl = pth_levtrc[p * levels + l];
                            if w.abs() <= TRC_TINY || fl.abs() <= TRC_TINY {
                                continue;
                            }
                            if w >= 0.0 {
                                let rate = if l > 0 && up_lev {
                                    rate_cell_lev[i_up]
                                } else {
                                    rate_cell[i_up]
                                };
                                let fl = fl * rate;
                                // 上游 → 下游：接收方是 `i_dn`（不在网络里的推给 `push_bif_influx`，无人接收）。
                                if let Some(d) = i_dn {
                                    let dt_donor = step.dt[d];
                                    if dt_donor <= 0.0 {
                                        continue;
                                    }
                                    let gained = dt_donor * fl.max(0.0);
                                    if l > 0 && dn_lev {
                                        in_mass_lev[d] += gained;
                                    } else {
                                        in_mass[d] += gained;
                                    }
                                }
                            } else {
                                let rate = match i_dn {
                                    Some(d) if l > 0 && dn_lev => rate_cell_lev[d],
                                    Some(d) => rate_cell[d],
                                    None => 1.0,
                                };
                                let fl = fl * rate;
                                // 下游 → 上游：接收方是本地的 `i_up`。
                                if l > 0 && up_lev {
                                    in_mass_lev[i_up] =
                                        dt_i.contract((-fl).max(0.0), in_mass_lev[i_up]);
                                } else {
                                    in_mass[i_up] = dt_i.contract((-fl).max(0.0), in_mass[i_up]);
                                }
                            }
                        }
                    }
                    // `trc_in_mass + max(bif_recv, 0)`：单进程下 `bif_recv` 恒为 0（见上）。
                    recv.fill(0.0);
                    for i in 0..n {
                        in_mass[i] += f64::max(recv[i], 0.0);
                        in_mass_lev[i] += f64::max(recv[i], 0.0);
                    }
                }
                delta = 0.0;
                for i in 0..n {
                    ensure!(
                        in_mass[i].is_finite()
                            && in_mass_lev[i].is_finite()
                            && in_mass[i] >= 0.0
                            && in_mass_lev[i] >= 0.0,
                        "invalid actual incoming mass in river material donor limiter"
                    );
                    if out_mass[i] > LIMITER_OUT_TINY {
                        let new =
                            ((self.mass[itrc][i].max(0.0) + in_mass[i]) / out_mass[i]).min(1.0);
                        ensure!(
                            new.is_finite(),
                            "non-finite visible river material donor rate"
                        );
                        ensure!(
                            new + LIMITER_RATE_TOL >= rate_cell[i],
                            "river material donor limiter lost monotonicity"
                        );
                        let new = rate_cell[i].max(new);
                        delta = delta.max(new - rate_cell[i]);
                        rate_cell[i] = new;
                    }
                    if out_mass_lev[i] > LIMITER_OUT_TINY {
                        let new = ((self.levsto[itrc][i].max(0.0) + in_mass_lev[i])
                            / out_mass_lev[i])
                            .min(1.0);
                        ensure!(
                            new.is_finite(),
                            "non-finite protected river material donor rate"
                        );
                        ensure!(
                            new + LIMITER_RATE_TOL >= rate_cell_lev[i],
                            "protected material donor limiter lost monotonicity"
                        );
                        let new = rate_cell_lev[i].max(new);
                        delta = delta.max(new - rate_cell_lev[i]);
                        rate_cell_lev[i] = new;
                    }
                }
                ensure!(
                    delta.is_finite(),
                    "non-finite river material donor limiter residual"
                );
                converged = delta <= LIMITER_RATE_TOL;
            }
            self.limiter_calls += 1;
            self.limiter_iter_sum += iters_used;
            self.limiter_iter_peak = self.limiter_iter_peak.max(iters_used);
            if !converged {
                bail!("river material donor limiter did not converge");
            }
            // 7c–7d. 按供体速率缩放主河道通量。
            topo.push_next(rate_cell, 1.0, rate_next);
            for i in 0..n {
                trc_flux[i] *= if step.hflux[i] >= 0.0 {
                    rate_cell[i]
                } else {
                    rate_next[i]
                };
            }
            // 7e. 按供体速率缩放路径通量，再重建两侧净通量。
            if let Some((bif, layers)) = step.bif {
                for p in 0..paths {
                    let i_up = bif.upst[p];
                    let i_dn = bif.down[p];
                    let (up_lev, dn_lev) = sides(i_up, i_dn);
                    for l in 0..levels {
                        let w = layers[p * levels + l];
                        if w.abs() <= TRC_TINY {
                            continue;
                        }
                        let rate = if w >= 0.0 {
                            if l > 0 && up_lev {
                                rate_cell_lev[i_up]
                            } else {
                                rate_cell[i_up]
                            }
                        } else {
                            match i_dn {
                                Some(d) if l > 0 && dn_lev => rate_cell_lev[d],
                                Some(d) => rate_cell[d],
                                None => 1.0,
                            }
                        };
                        pth_levtrc[p * levels + l] *= rate;
                    }
                }
                bif_net.fill(0.0);
                bif_lev_net.fill(0.0);
                for p in 0..paths {
                    let i_up = bif.upst[p];
                    let i_dn = bif.down[p];
                    let (up_lev, dn_lev) = sides(i_up, i_dn);
                    for l in 0..levels {
                        let fl = pth_levtrc[p * levels + l];
                        if fl.abs() <= TRC_TINY {
                            continue;
                        }
                        if l > 0 && up_lev {
                            bif_lev_net[i_up] += fl;
                        } else {
                            bif_net[i_up] += fl;
                        }
                        if let Some(d) = i_dn {
                            if l > 0 && dn_lev {
                                bif_lev_net[d] -= fl;
                            } else {
                                bif_net[d] -= fl;
                            }
                        }
                    }
                }
            }
            topo.push_ups(trc_flux, flux_ups);
            // 8. 更新质量。
            for i in 0..n {
                if !step.active[i] {
                    continue;
                }
                let dt_i = step.dt[i];
                if dt_i <= 0.0 {
                    continue;
                }
                let mass = self.mass[itrc][i];
                let new = dt_i.contract((flux_ups[i] - trc_flux[i]) - bif_net[i], mass);
                ensure!(
                    new.is_finite(),
                    "non-finite river material mass after coupled donor limiter"
                );
                let scale = dt_i.contract(
                    (trc_flux[i].abs() + flux_ups[i].abs()) + bif_net[i].abs(),
                    mass.abs(),
                );
                ensure!(
                    new >= -(scale * UPDATE_ROUNDOFF).max(NEGATIVE_DUST),
                    "negative river material mass after coupled donor limiter"
                );
                self.mass[itrc][i] = new.max(0.0);
                let held = self.levsto[itrc][i];
                let new_held = (-dt_i).contract(bif_lev_net[i], held);
                ensure!(
                    new_held.is_finite(),
                    "non-finite protected material mass after coupled donor limiter"
                );
                let held_scale = dt_i.contract(bif_lev_net[i].abs(), held.abs());
                ensure!(
                    new_held >= -(held_scale * UPDATE_ROUNDOFF).max(NEGATIVE_DUST),
                    "negative protected material mass after coupled donor limiter"
                );
                self.levsto[itrc][i] = new_held.max(0.0);
                let fraction = material.reactive_decay_fraction(dt_i);
                if fraction > 0.0 {
                    let mut source = 0.0;
                    decay_pool(&mut self.mass[itrc][i], fraction, &mut source);
                    decay_pool(&mut self.inp_buf[itrc][i], fraction, &mut source);
                    if let (Some((solid, levsto_solid)), true) =
                        (self.solid.as_mut(), material.has_dissolved_limit())
                    {
                        decay_pool(&mut solid[itrc][i], fraction, &mut source);
                        decay_pool(&mut levsto_solid[itrc][i], fraction, &mut source);
                    }
                    decay_pool(&mut self.levsto[itrc][i], fraction, &mut source);
                }
            }
            // 9. 本子步的出流与分汊净通量（诊断）。
            for i in 0..n {
                if step.active[i] {
                    self.flux_out[itrc][i] = trc_flux[i];
                    self.bif_net_saved[itrc][i] = bif_net[i] + bif_lev_net[i];
                }
            }
        }
        Ok(())
    }

    #[allow(dead_code)]
    fn diag_accumulate(
        &mut self,
        net: &RiverNetwork,
        levee: Option<&Levee>,
        step: &GlobalSubstep,
        end: &[CellWater],
        reverse_allowed: bool,
    ) -> Result<()> {
        let mut diag_scratch = DiagScratch::default();
        self.diag_accumulate_with_topology(
            &ReplayTopology::global(net),
            levee,
            step,
            end,
            reverse_allowed,
            &mut diag_scratch,
        )
    }

    fn diag_accumulate_with_topology(
        &mut self,
        topo: &ReplayTopology<'_>,
        levee: Option<&Levee>,
        step: &GlobalSubstep,
        end: &[CellWater],
        reverse_allowed: bool,
        scratch: &mut DiagScratch,
    ) -> Result<()> {
        let n = topo.len();
        if n == 0 {
            return Ok(());
        }
        let nmaterials = self.set.len();
        let any_transport = self
            .set
            .materials
            .iter()
            .any(|m| m.uses_land_water_transport());
        let track_water_hist = !self.history.acctime.is_empty();
        scratch.prepare_header(nmaterials, n);
        for i in 0..n {
            scratch.volwater[i] = topo.cell_volume(levee, i, &end[i]);
        }
        // 残水先逐单元流域收齐（上游 `mt_dry_split` 的累加），再逐材料派送。
        let mut any_split = false;
        for i in 0..n {
            let volwater_i = scratch.volwater[i];
            let water = &end[i];
            if self.solid.is_some() {
                let protected = if topo.has_levee(levee, i) {
                    water.levsto.unwrap_or(0.0)
                } else {
                    0.0
                };
                self.equilibrate_cell(i, volwater_i, protected)?;
            }
            let dt_i = step.dt[i];
            // 干单元清理只对还在汇流的单元流域做：走完的河系停在最后一个子步的水位与面通量上，
            // 再清一遍会把已经结清的库存按陈旧通量重复记账（见下面 `active_flux`）。
            if step.active[i] && dt_i > 0.0 && volwater_i <= V_DRY_OFF {
                for itrc in 0..nmaterials {
                    let material = &self.set.materials[itrc];
                    if !material.uses_land_water_transport() {
                        continue;
                    }
                    let mass = self.mass[itrc][i];
                    ensure!(
                        mass.is_finite(),
                        "non-finite river material mass reached dry-cell cleanup"
                    );
                    ensure!(
                        mass >= -NEGATIVE_DUST,
                        "negative river material mass reached dry-cell cleanup"
                    );
                    if mass < 0.0 {
                        self.mass[itrc][i] = 0.0;
                    }
                    ensure!(
                        self.inp_buf[itrc][i].is_finite(),
                        "non-finite signed river material buffer reached dry-cell cleanup"
                    );
                    if let (Some((solid, _)), true) =
                        (self.solid.as_mut(), material.has_dissolved_limit())
                    {
                        solid[itrc][i] = (solid[itrc][i] + self.mass[itrc][i].max(0.0))
                            + self.inp_buf[itrc][i].max(0.0);
                        self.mass[itrc][i] = 0.0;
                        self.inp_buf[itrc][i] = self.inp_buf[itrc][i].min(0.0);
                        continue;
                    }
                    // 带符号的负径流欠账不是负的物理出流：只清正的有主残水，负债务留给
                    // 以后同格的径流去抵消（`NEG_RUNOFF_DEBT`）。
                    let dry_drain = self.mass[itrc][i].max(0.0) + self.inp_buf[itrc][i].max(0.0);
                    if dry_drain > TRC_TINY {
                        scratch.dry_split[itrc][i] += dry_drain;
                        scratch.dry_split_dirty = true;
                        self.dry_stat[itrc][DRY_STAT_PROCESSED] += dry_drain;
                        any_split = true;
                    }
                    self.mass[itrc][i] = 0.0;
                    self.inp_buf[itrc][i] = self.inp_buf[itrc][i].min(0.0);
                }
            }
            for itrc in 0..nmaterials {
                if !self.set.materials[itrc].uses_land_water_transport() {
                    continue;
                }
                self.conc[itrc][i] = if volwater_i <= V_DRY_OFF {
                    0.0
                } else {
                    self.mass[itrc][i] / volwater_i
                };
            }
            if !step.active[i] || dt_i <= 0.0 {
                continue;
            }
            let levsto = if topo.has_levee(levee, i) {
                water.levsto
            } else {
                None
            };
            if track_water_hist {
                self.history.acctime[i] += dt_i;
                if volwater_i > V_DRY_OFF {
                    self.history.water_storage[i] =
                        volwater_i.contract(dt_i, self.history.water_storage[i]);
                }
                if let Some(levsto) = levsto.filter(|&l| l > V_DRY_OFF) {
                    self.history.levsto_water[i] =
                        levsto.contract(dt_i, self.history.levsto_water[i]);
                }
            }
            for itrc in 0..nmaterials {
                if !self.set.materials[itrc].uses_land_water_transport() {
                    continue;
                }
                if volwater_i > V_DRY_OFF {
                    self.history.storage_mass[itrc][i] =
                        self.mass[itrc][i].contract(dt_i, self.history.storage_mass[itrc][i]);
                }
                if levsto.is_some_and(|l| l > V_DRY_OFF) {
                    self.history.levsto_mass[itrc][i] =
                        self.levsto[itrc][i].contract(dt_i, self.history.levsto_mass[itrc][i]);
                }
                self.history.out[itrc][i] =
                    self.flux_out[itrc][i].contract(dt_i, self.history.out[itrc][i]);
                self.history.bifout[itrc][i] =
                    self.bif_net_saved[itrc][i].contract(dt_i, self.history.bifout[itrc][i]);
            }
        }
        // 没有残水时下面的拆分派送是逐位无操作：省掉这批按网络长度分配的临时数组。
        // 这对结果没有影响（上游只是照样走一遍全零的派送循环）。
        if !any_transport || !any_split {
            return Ok(());
        }
        scratch.prepare_split(n);
        // `active_flux` 是本子步真正在汇流的单元流域的出口面通量；其余清零。走完的河系
        // 保留着最后一个子步的面通量，直接拿来拆分会把残水送进早已结束的河系。
        for i in 0..n {
            scratch.active_flux[i] = if step.active[i] && step.dt[i] > 0.0 {
                step.hflux[i]
            } else {
                0.0
            };
        }
        // 每个供体的逆流出流需求：上游单元流域负值面通量之和（`push_ups2ucat`）。
        if reverse_allowed {
            for (u, &flux) in scratch.up_rev.iter_mut().zip(&scratch.active_flux) {
                *u = (-flux).max(0.0);
            }
            topo.push_ups(&scratch.up_rev, &mut scratch.rev_sum);
        }
        // 分汊路径能送出的容量（`mt_bif_dry_prepare`）；不开分汊时全是 0。
        let down_levee = match step.bif {
            Some((bif, layers)) => {
                let capacity = bif.dry_capacity(levee, layers)?;
                scratch.bif_out.copy_from_slice(&capacity.gross);
                Some(capacity.down_levee)
            }
            None => None,
        };
        for i in 0..n {
            scratch.out_total[i] =
                scratch.active_flux[i].max(0.0) + scratch.rev_sum[i] + scratch.bif_out[i];
        }
        // 没有实际出流面的供体无处可送：留成 pending 库存（不是汇，不能丢）。
        for i in 0..n {
            if scratch.out_total[i] > TRC_TINY {
                continue;
            }
            for itrc in 0..nmaterials {
                if !self.set.materials[itrc].uses_land_water_transport() {
                    continue;
                }
                if scratch.dry_split[itrc][i] <= TRC_TINY {
                    continue;
                }
                self.dry_pending[itrc][i] += scratch.dry_split[itrc][i];
                scratch.dry_split[itrc][i] = 0.0;
            }
        }
        // 接收方按供体的总出流容量分摊（`donor_out` 是下游单元流域的 `out_total`）。
        topo.push_next(&scratch.out_total, 0.0, &mut scratch.donor_out);
        for itrc in 0..nmaterials {
            if !self.set.materials[itrc].uses_land_water_transport() {
                continue;
            }
            // N08：每条材料都要把发送缓冲清零，否则上一条材料留下的值会被当成本条的量。
            scratch.received_visible.fill(0.0);
            scratch.fwd_send.fill(0.0);
            scratch.rev_send.fill(0.0);
            for i in 0..n {
                let split = scratch.dry_split[itrc][i];
                if split <= TRC_TINY {
                    continue;
                }
                if scratch.out_total[i] > TRC_TINY {
                    scratch.fwd_send[i] =
                        split * scratch.active_flux[i].max(0.0) / scratch.out_total[i];
                    // 河口终端的正向份额离开计算域，记成汇；其余正向份额送到下游单元流域。
                    if topo.next[i] < 0 {
                        self.dry_drain[itrc][i] += scratch.fwd_send[i];
                        self.dry_stat[itrc][DRY_STAT_SINK] += scratch.fwd_send[i];
                    }
                    // 排掉的残水在物理上是从本格正向面出去的，history 的出流项要算上它。
                    // history 累加的是质量（不是通量），所以不再除 dt。
                    if step.active[i] && step.dt[i] > 0.0 {
                        self.history.out[itrc][i] += scratch.fwd_send[i];
                    }
                }
                // `rev_send` 带的是整份残水，所以关掉逆流时必须保持 0：否则正向份额
                // （此时等于整份）会在下游的负值面通量上被再送一次。
                if reverse_allowed {
                    scratch.rev_send[i] = split;
                }
            }
            scratch.fwd_recv.fill(0.0);
            scratch.rev_recv.fill(0.0);
            topo.push_ups(&scratch.fwd_send, &mut scratch.fwd_recv);
            topo.push_next(&scratch.rev_send, 0.0, &mut scratch.rev_recv);
            for i in 0..n {
                let fwd_r = scratch.fwd_recv[i];
                let rev_r = scratch.rev_recv[i];
                if fwd_r <= TRC_TINY && rev_r <= TRC_TINY {
                    continue;
                }
                self.dry_stat[itrc][DRY_STAT_DELIVERED] += fwd_r.max(0.0);
                let vol_j = scratch.volwater[i];
                let dt_j = step.dt[i];
                // 顺流份额：上游单元流域推过来的和。
                if fwd_r > TRC_TINY {
                    self.mass[itrc][i] += fwd_r;
                    scratch.received_visible[i] += fwd_r;
                    self.conc[itrc][i] = if vol_j <= V_DRY_OFF {
                        0.0
                    } else {
                        self.mass[itrc][i] / vol_j
                    };
                    if vol_j > V_DRY_OFF && dt_j > 0.0 {
                        self.history.storage_mass[itrc][i] =
                            fwd_r.contract(dt_j, self.history.storage_mass[itrc][i]);
                    }
                }
                // 逆流份额：接收方按自己那条负值面通量从供体的残水里拉。
                if reverse_allowed
                    && rev_r > TRC_TINY
                    && scratch.active_flux[i] < 0.0
                    && scratch.donor_out[i] > TRC_TINY
                {
                    let rev_share = rev_r * scratch.active_flux[i].abs() / scratch.donor_out[i];
                    self.dry_stat[itrc][DRY_STAT_DELIVERED] += rev_share;
                    if step.active[i] && dt_j > 0.0 {
                        // 逆流面在平流账本里是负的（质量进入本格），history 按同一符号记。
                        self.history.out[itrc][i] -= rev_share;
                    }
                    self.mass[itrc][i] += rev_share;
                    scratch.received_visible[i] += rev_share;
                    self.conc[itrc][i] = if vol_j <= V_DRY_OFF {
                        0.0
                    } else {
                        self.mass[itrc][i] / vol_j
                    };
                    if vol_j > V_DRY_OFF && dt_j > 0.0 {
                        self.history.storage_mass[itrc][i] =
                            rev_share.contract(dt_j, self.history.storage_mass[itrc][i]);
                    }
                }
            }
            // 分汊派送（`mt_bif_dry_deliver`）。系数是每条路径上两端的残水份额。
            if let (Some((bif, layers)), Some(down_levee)) = (step.bif, down_levee.as_deref()) {
                for i in 0..n {
                    scratch.dry_coeff[i] = if scratch.out_total[i] > TRC_TINY {
                        scratch.dry_split[itrc][i] / scratch.out_total[i]
                    } else {
                        0.0
                    };
                }
                let delivery = bif.dry_deliver(levee, layers, down_levee, &scratch.dry_coeff)?;
                for i in 0..n {
                    scratch.received_visible[i] += delivery.visible[i];
                    self.mass[itrc][i] += delivery.visible[i];
                    self.levsto[itrc][i] += delivery.protected[i];
                    self.dry_stat[itrc][DRY_STAT_DELIVERED] +=
                        delivery.visible[i] + delivery.protected[i];
                }
                for i in 0..n {
                    if !step.active[i] || step.dt[i] <= 0.0 {
                        continue;
                    }
                    let vol_j = scratch.volwater[i];
                    self.history.bifout[itrc][i] += delivery.history[i];
                    self.conc[itrc][i] = if vol_j <= V_DRY_OFF {
                        0.0
                    } else {
                        self.mass[itrc][i] / vol_j
                    };
                    if vol_j > V_DRY_OFF {
                        self.history.storage_mass[itrc][i] = delivery.visible[i]
                            .contract(step.dt[i], self.history.storage_mass[itrc][i]);
                    }
                    let levsto = if topo.has_levee(levee, i) {
                        end[i].levsto.unwrap_or(0.0)
                    } else {
                        0.0
                    };
                    if levsto > V_DRY_OFF {
                        self.history.levsto_mass[itrc][i] = delivery.protected[i]
                            .contract(step.dt[i], self.history.levsto_mass[itrc][i]);
                    }
                }
            }
            // 干接收方没有载体浓度：把已经记账的转移留在 pending 库存里，等下一个活跃子步
            // 再走水面输运，不沿同一条水面通量继续往下游链式送。
            for i in 0..n {
                if scratch.received_visible[i] <= TRC_TINY || scratch.volwater[i] > V_DRY_OFF {
                    continue;
                }
                let pending_receipt = scratch.received_visible[i].min(self.mass[itrc][i]);
                self.dry_pending[itrc][i] += pending_receipt;
                self.mass[itrc][i] -= pending_receipt;
                self.conc[itrc][i] = 0.0;
            }
        }
        Ok(())
    }
}

/// `decay_river_pool`。
fn decay_pool(pool: &mut f64, fraction: f64, source: &mut f64) {
    if *pool <= TRC_TINY {
        return;
    }
    let before = *pool;
    *pool *= 1.0 - fraction;
    *source = (*source + *pool) - before;
}

impl RiverMaterials {
    /// `material_init_from_water`：没有可用的材料续跑时，按读回的水量冷启动
    /// （`mass = max(volwater,0)*R_init`，有堤且不是水库的单元流域的堤内池按 `levsto`）。
    /// `built[i]` 是起始年份下已建成的水库（`is_built_resv_init`）。
    pub fn cold_start(
        &mut self,
        net: &RiverNetwork,
        levee: Option<&Levee>,
        state: &super::RiverState,
        reservoir: Option<&super::reservoir::Reservoir>,
        built: &[bool],
    ) {
        let n = net.len();
        let water = |i: usize| CellWater {
            wdsrf: state.wdsrf[i],
            volwater_ucat: state.volwater[i],
            volresv: match (built[i], reservoir, state.volresv.as_ref()) {
                (true, Some(reservoir), Some(volresv)) => {
                    reservoir.of_catchment[i].map(|r| volresv[r])
                }
                _ => None,
            },
            levsto: state.levsto.as_ref().map(|levsto| levsto[i]),
        };
        for itrc in 0..self.set.len() {
            if !self.set.materials[itrc].uses_land_water_transport() {
                continue;
            }
            let material = &self.set.materials[itrc];
            let r_init = material.init_water_ratio();
            for i in 0..n {
                let cell = water(i);
                let volwater = cell_volume(net, levee, i, &cell);
                self.mass[itrc][i] = volwater.max(0.0) * r_init;
                if let Some(levee) = levee {
                    let reservoir_cell = reservoir.is_some_and(|r| r.of_catchment[i].is_some());
                    self.levsto[itrc][i] = if levee.has[i] && !reservoir_cell {
                        cell.levsto.unwrap_or(0.0).max(0.0) * r_init
                    } else {
                        0.0
                    };
                }
                if let (Some((solid, levsto_solid)), true) =
                    (self.solid.as_mut(), material.has_dissolved_limit())
                {
                    solid[itrc][i] = 0.0;
                    levsto_solid[itrc][i] = 0.0;
                    material.equilibrate_dissolved(
                        volwater,
                        &mut self.mass[itrc][i],
                        &mut solid[itrc][i],
                    );
                    if let Some(levsto) = cell.levsto {
                        material.equilibrate_dissolved(
                            levsto.max(0.0),
                            &mut self.levsto[itrc][i],
                            &mut levsto_solid[itrc][i],
                        );
                    }
                }
            }
            for i in 0..n {
                let volwater = cell_volume(net, levee, i, &water(i));
                self.conc[itrc][i] = if volwater <= V_DRY_OFF {
                    0.0
                } else {
                    self.mass[itrc][i] / volwater
                };
            }
        }
    }

    /// Seed initial `CDR_*` river tracer pools `[kmol]` and concentrations `[kmol m-3 == mol L-1]`
    /// from gridded GLORICH background chemistry on a clean cold start under `FullSolute` mode.
    pub(crate) fn seed_cdr_background(
        &mut self,
        net: &RiverNetwork,
        levee: Option<&Levee>,
        state: &super::RiverState,
        reservoir: Option<&super::reservoir::Reservoir>,
        solute_indices: [usize; 6],
        cells: &[crate::cdr_data::RiverCellBackground],
    ) {
        let n = net.len().min(cells.len());
        for i in 0..n {
            let bg = &cells[i];
            let ca = bg.ca_mol_l.max(0.0);
            let mg = bg.mg_mol_l.max(0.0);
            let dic = bg.dic_mol_l.max(0.0);
            let alk = bg.alk_mol_l.max(0.0);
            let rem = alk - 2.0 * ca - 2.0 * mg;
            let nak = rem.max(0.0);
            let acid = (-rem).max(0.0);
            let concs = [ca, mg, nak, acid, dic, 0.0];

            let cell = CellWater {
                wdsrf: state.wdsrf[i],
                volwater_ucat: state.volwater[i],
                volresv: reservoir
                    .and_then(|res| res.of_catchment[i])
                    .and_then(|r| state.volresv.as_ref().and_then(|v| v.get(r).copied()))
                    .filter(|v| v.is_finite() && *v != colm_core::MISSING),
                levsto: state.levsto.as_ref().map(|levsto| levsto[i]),
            };
            let volwater = cell_volume(net, levee, i, &cell);
            let has_levee = levee.is_some_and(|l| l.has[i])
                && !reservoir.is_some_and(|r| r.of_catchment[i].is_some());
            let lev_vol = if has_levee {
                cell.levsto.unwrap_or(0.0).max(0.0)
            } else {
                0.0
            };

            for (k, &itrc) in solute_indices.iter().enumerate() {
                if itrc >= self.set.len() {
                    continue;
                }
                let conc = concs[k];
                // 1 m3 water * 1 mol/L = 1000 mol = 1 kmol.
                self.mass[itrc][i] = volwater.max(0.0) * conc;
                if levee.is_some() {
                    self.levsto[itrc][i] = lev_vol * conc;
                }
                self.conc[itrc][i] = if volwater <= V_DRY_OFF { 0.0 } else { conc };
            }
        }
    }

    /// 写续跑前的状态检查（`validate_riverlake_restart_state`）与亚尘埃负值清零。
    pub fn validate_for_restart(&mut self) -> Result<()> {
        for itrc in self.transport() {
            for i in 0..self.acc_rnof_ref.len() {
                ensure!(
                    self.acc_rnof_ref[i].is_finite(),
                    "invalid river/lake material restart state"
                );
                let mass = self.mass[itrc][i];
                let held = self.levsto[itrc][i];
                ensure!(
                    mass.is_finite()
                        && mass >= -NEGATIVE_DUST
                        && self.inp_buf[itrc][i].is_finite()
                        && self.acc_inp[itrc][i].is_finite()
                        && held.is_finite()
                        && held >= -NEGATIVE_DUST,
                    "invalid river/lake material restart state"
                );
            }
            for i in 0..self.acc_rnof_ref.len() {
                if self.mass[itrc][i] < 0.0 {
                    self.mass[itrc][i] = 0.0;
                }
                if self.levsto[itrc][i] < 0.0 {
                    self.levsto[itrc][i] = 0.0;
                }
            }
        }
        Ok(())
    }
}

const KMOL_TO_MOL: f64 = 1000.0;
const MOL_TO_KMOL: f64 = 1.0e-3;

/// Runtime state and meteorological forcing buffers for grid river-lake CDR chemistry.
#[derive(Debug, Clone, PartialEq)]
pub struct RiverCdrRuntime {
    pub config: colm_core::cdr::RiverCdrConfig,
    pub solute_indices: [usize; 6],
    pub state: colm_core::cdr::RiverCdrState,
    pub air_temp_k: Vec<f64>,
    pub atm_pco2_atm: f64,
    pub cell_background: Option<Vec<crate::cdr_data::RiverCellBackground>>,
}

impl RiverCdrRuntime {
    pub fn new(
        config: colm_core::cdr::RiverCdrConfig,
        solute_indices: [usize; 6],
        ncell: usize,
    ) -> Self {
        Self {
            config,
            solute_indices,
            state: colm_core::cdr::RiverCdrState::new(ncell),
            air_temp_k: vec![288.15; ncell],
            atm_pco2_atm: 400.0e-6,
            cell_background: None,
        }
    }
}

/// Snapshot of cumulative `history.out` `[kmol]` at `RIVER_MOUTH` and `INLAND_DEPRESSION` cells
/// used to extract the exact per-routing-step terminal export delta.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TerminalOutSnapshot {
    pub ocean_kmol: [f64; 6],
    pub inland_kmol: [f64; 6],
}

impl RiverMaterials {
    /// Snapshot cumulative `history.out` (`kmol`) across ocean-mouth and inland-depression terminals.
    pub fn snapshot_terminal_out(
        &self,
        net: &RiverNetwork,
        solute_indices: [usize; 6],
    ) -> TerminalOutSnapshot {
        let mut snap = TerminalOutSnapshot::default();
        for (i, &next) in net.next.iter().enumerate() {
            if next == RIVER_MOUTH {
                for (k, &itrc) in solute_indices.iter().enumerate() {
                    if let Some(row) = self.history.out.get(itrc) {
                        snap.ocean_kmol[k] += row[i];
                    }
                }
            } else if next == INLAND_DEPRESSION {
                for (k, &itrc) in solute_indices.iter().enumerate() {
                    if let Some(row) = self.history.out.get(itrc) {
                        snap.inland_kmol[k] += row[i];
                    }
                }
            }
        }
        snap
    }

    /// Apply river CO2 degassing, secondary calcite precipitation, and ocean/inland accounting
    /// after `replay()` completes on a routing cycle (`RiverMaterials` stores masses in `kmol`).
    #[allow(clippy::too_many_arguments)]
    pub fn apply_cdr_after_replay(
        &mut self,
        net: &RiverNetwork,
        state: &super::RiverState,
        levee: Option<&Levee>,
        reservoir: Option<&super::reservoir::Reservoir>,
        year: i32,
        dt_s: f64,
        before_terminal: &TerminalOutSnapshot,
        cdr: &mut RiverCdrRuntime,
    ) -> Result<colm_core::cdr::RiverStepSummary> {
        let after_terminal = self.snapshot_terminal_out(net, cdr.solute_indices);
        let mut ocean_mol = [0.0_f64; 6];
        let mut inland_mol = [0.0_f64; 6];
        for k in 0..6 {
            ocean_mol[k] = (after_terminal.ocean_kmol[k] - before_terminal.ocean_kmol[k]).max(0.0)
                * KMOL_TO_MOL;
            inland_mol[k] = (after_terminal.inland_kmol[k] - before_terminal.inland_kmol[k])
                .max(0.0)
                * KMOL_TO_MOL;
        }
        colm_core::cdr::record_terminal_exports(
            &mut cdr.state,
            &cdr.config,
            cdr.atm_pco2_atm,
            ocean_mol,
            inland_mol,
        );

        let n = net.len();
        let idx_ca = cdr.solute_indices[colm_core::cdr::IDX_CDR_CA];
        let idx_dic = cdr.solute_indices[colm_core::cdr::IDX_CDR_DIC];
        let mut summary = colm_core::cdr::RiverStepSummary::default();

        type CdrCellOutcome = (
            f64,
            f64,
            colm_core::cdr::RiverCellStepResult,
            colm_core::cdr::RiverAqueousPools,
            Option<colm_core::cdr::RiverAqueousPools>,
            f64,
            f64,
        );
        let cell_outcomes: Vec<CdrCellOutcome> = (0..n)
            .into_par_iter()
            .map(|i| {
                let built_resv = reservoir
                    .and_then(|table| table.of_catchment[i].filter(|&r| table.is_built(r, year)));
                let visible_vol_m3 = match built_resv {
                    Some(r) => state
                        .volresv
                        .as_ref()
                        .and_then(|v| v.get(r).copied())
                        .filter(|v| v.is_finite() && *v != colm_core::MISSING)
                        .unwrap_or(state.volwater[i])
                        .max(0.0),
                    None => state.volwater[i].max(0.0),
                };
                let has_levee = levee.is_some_and(|l| l.has[i]) && built_resv.is_none();
                let protected_vol_m3 = if has_levee {
                    state
                        .levsto
                        .as_ref()
                        .and_then(|v| v.get(i).copied())
                        .unwrap_or(0.0)
                        .max(0.0)
                } else {
                    0.0
                };

                let depth_m = net.curves[i].depth(visible_vol_m3).max(0.0);
                let surface_area_m2 =
                    net.rivare[i].max(1.0) + net.curves[i].floodarea(depth_m).max(0.0);
                let slope = if net.next[i] >= 0
                    && net.bedelv_next[i].is_finite()
                    && net.bedelv_next[i] != colm_core::MISSING
                    && net.rivlen[i] > 0.0
                {
                    ((net.rivelv[i] - net.bedelv_next[i]) / net.rivlen[i]).max(1.0e-5)
                } else {
                    1.0e-4
                };
                let velocity_m_s = state.veloc[i].abs();
                let air_t_k = cdr.air_temp_k.get(i).copied().unwrap_or(288.15);
                let temp_k = colm_core::cdr::river_temp_k_from_air_k(air_t_k);

                let mut forcing =
                    colm_core::cdr::RiverCellForcing::from_config_defaults(&cdr.config);
                if let Some(bg) = cdr.cell_background.as_ref().and_then(|v| v.get(i)) {
                    forcing.bg_alk_mol_l = bg.alk_mol_l;
                    forcing.bg_dic_mol_l = bg.dic_mol_l;
                    forcing.bg_ca_mol_l = bg.ca_mol_l;
                    forcing.bg_mg_mol_l = bg.mg_mol_l;
                }
                forcing.visible_vol_m3 = visible_vol_m3;
                forcing.protected_vol_m3 = protected_vol_m3;
                forcing.depth_m = depth_m;
                forcing.surface_area_m2 = surface_area_m2;
                forcing.velocity_m_s = velocity_m_s;
                forcing.slope = slope;
                forcing.temp_k = temp_k;
                forcing.atm_pco2_atm = cdr.atm_pco2_atm;

                let mut vis_arr = [0.0_f64; 6];
                for (k, &itrc) in cdr.solute_indices.iter().enumerate() {
                    vis_arr[k] = self.mass[itrc][i].max(0.0) * KMOL_TO_MOL;
                }
                let mut vis_pools = colm_core::cdr::RiverAqueousPools::from_array(vis_arr);
                let mut d_ca_before = vis_pools.ca_mol;
                let mut d_dic_before = vis_pools.dic_mol;

                let mut prot_storage = (protected_vol_m3 > colm_core::cdr::RIVER_V_DRY_OFF_M3)
                    .then(|| {
                        let mut p_arr = [0.0_f64; 6];
                        for (k, &itrc) in cdr.solute_indices.iter().enumerate() {
                            p_arr[k] = self.levsto[itrc][i].max(0.0) * KMOL_TO_MOL;
                        }
                        colm_core::cdr::RiverAqueousPools::from_array(p_arr)
                    });
                if let Some(prot) = prot_storage.as_ref() {
                    d_ca_before += prot.ca_mol;
                    d_dic_before += prot.dic_mol;
                }

                let res = colm_core::cdr::river_cell_step(
                    &cdr.config,
                    &forcing,
                    dt_s,
                    &mut vis_pools,
                    prot_storage.as_mut(),
                );
                let mut d_ca_mol = vis_pools.ca_mol - d_ca_before;
                let mut d_dic_mol = vis_pools.dic_mol - d_dic_before;
                if let Some(prot) = prot_storage.as_ref() {
                    d_ca_mol += prot.ca_mol;
                    d_dic_mol += prot.dic_mol;
                }
                (
                    visible_vol_m3,
                    d_ca_mol,
                    res,
                    vis_pools,
                    prot_storage,
                    d_dic_mol,
                    0.0_f64,
                )
            })
            .collect();

        for (i, (visible_vol_m3, d_ca_mol, res, vis_pools, prot_storage, d_dic_mol, _)) in
            cell_outcomes.into_iter().enumerate()
        {
            colm_core::cdr::accumulate_cell_cdr_state(
                &mut cdr.state,
                &mut summary,
                i,
                visible_vol_m3,
                dt_s,
                &res,
            );

            let vis_after = vis_pools.to_array();
            for (k, &itrc) in cdr.solute_indices.iter().enumerate() {
                let kmol = vis_after[k].max(0.0) * MOL_TO_KMOL;
                self.mass[itrc][i] = kmol;
                self.conc[itrc][i] = if visible_vol_m3 > V_DRY_OFF {
                    kmol / visible_vol_m3
                } else {
                    0.0
                };
            }
            if let Some(prot) = prot_storage {
                let p_after = prot.to_array();
                for (k, &itrc) in cdr.solute_indices.iter().enumerate() {
                    self.levsto[itrc][i] = p_after[k].max(0.0) * MOL_TO_KMOL;
                }
            }
            self.reactive_source[idx_ca][i] += d_ca_mol * MOL_TO_KMOL;
            self.reactive_source[idx_dic][i] += d_dic_mol * MOL_TO_KMOL;
        }

        Ok(summary)
    }
}

#[cfg(test)]
#[path = "material_tests.rs"]
pub(in crate::river) mod material_tests;
