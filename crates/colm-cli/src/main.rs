//! CoLM 单点的唯一编排可执行文件。
//!
//! `design.md` §4.2：「GUI 只跟它说话」。所以这里是唯一一处同时依赖全部五层的
//! 地方，各层之间仍然互不依赖 —— 造算例的 `colm-case` 不认识内核，
//! 答「能产出什么」的 `colm-hist` 闸门表不认识 netcdf。
//!
//! ```text
//! colm-cli scan      --dir <Sitedata 目录> [--forcing-dir <Forcing 目录>]
//!                    [--out sites.json] [--quick 1]
//! colm-cli site-new  --out <site.nc> --lon <度> --lat <度> [--landtype N] [--rawdata <目录>] [--crop 1] [--overwrite 1]
//!                    [--mode igbp|usgs|pft|pc|urban|urban-igbp|urban-usgs|urban-pft|urban-pc]
//! colm-cli site-pfts <site.nc> [--crop 1] [--landtype N]
//! colm-cli site-classes <site.nc>                 # 站点文件带了哪几套地类分类（JSON）
//! colm-cli case-crop <算例目录>                     # 与运行预检相同的作物判定（JSON）
//! colm-cli case-land-classes <算例目录>             # 格点算例 landdata 里有哪些地类（JSON）
//! colm-cli new       --site <站点文件> --out <目录> [--name N] [--start Y-M-D] [--end Y-M-D]
//!                    [--spinup-years N] [--spinup-repeat N]
//!                    [--mode igbp|usgs|pft|pc|urban|urban-igbp|urban-usgs|urban-pft|urban-pc]
//! colm-cli run       <算例目录> --kernel <目录> [--stream 1] [--ranks N]
//!                    [--preprocessors rust|fortran] [--engine rust|fortran]
//!                    [--highres-params <dir>] [--soil-hyper-albedo-dir <dir>]
//!                    [--stage mksrfdata|mkinidata|colm]
//!                    [--model-version official|<工作区名>] [--workspace-root DIR] [--location local|server]
//! colm-cli version-check --name N --kernel <目录> [--engine rust|fortran] [--preprocessors rust|fortran]
//!                    [--root DIR]                  # 修改版能不能跑：就绪清单（JSON）
//! colm-cli produced-by <算例目录>                  # 最近一次运行的出处（JSON；没有就是 null）
//! colm-cli case-runs <算例目录>                    # 这个算例的运行历史与以它为基础的研究（结果页）
//! colm-cli metrics   <算例目录> --obs <Flux.nc> [--spinup N] [--from UNIX] [--to UNIX]
//!                    [--json 1] [--corrected 1]
//!                    [--summary-only 1] [--pairs-var Rnet ...] [--max-points N]
//!                    [--obs-label-position start|end] [--history-freq HOURLY|...]
//!                    [--min-coverage 0.5]
//! colm-cli evaluation-catalog <算例目录> --obs <Flux.nc>
//! colm-cli evaluation-plan <算例目录> --obs <Flux.nc> --kernel <目录>
//! colm-cli history-catalog <算例目录>
//! colm-cli history-map <算例目录> --var <变量> --index <时间步>
//! colm-cli history-repos --history-root <目录> [--desktop-path P] [--upstream-path P]
//! colm-cli history-sync --history-root <目录> --repository desktop|colm_upstream|both [--offline]
//! colm-cli history-track --history-root <目录> --repository selected|desktop|colm_upstream|both --symbol <符号>
//!                    [--source DIR] [--path P] [--ref REF] [--limit N] [--offset N] [--model-json JSON]
//! colm-cli history-commit --history-root <目录> --repository desktop|colm_upstream --sha <40 hex> [--symbol S] [--path P]
//! colm-cli series    <算例目录> --vars f_rnet,f_fsena [--max-points N] [--out series.json]
//! colm-cli study-parameters
//! colm-cli remote-mkdir --host <服务器> --path <现有父目录> --name <新目录名>
//! colm-cli remote-history-cleanup --host <服务器> --root <工作目录> --job <作业> --operation <运行> --expected-path <目录> [--whole-case 1] [--delete 1]
//! colm-cli remote-history-cleanup --host <服务器> --root <工作目录> --project 1 --expected-path <项目目录> [--delete 1]
//! colm-cli remote-read <运行目录> --command history-catalog|series|energy-summary [--vars …] [--from …] [--to …] [--max-points N]
//! colm-cli remote-engine-progress --host <服务器> --root <工作目录>
//! colm-cli remote-load --host <服务器>
//! colm-cli study-preflight <case-root> --spec study.json
//! colm-cli study-create <case-root> --spec study.json
//! colm-cli study-status <study-dir>
//! colm-cli study-clone <研究>                  # 同一份设定再建一个研究（比较两个版本的另一边）
//! colm-cli study-compare <研究A> <研究B>          # 比较两个版本：两边最优成员的率定期、验证期成绩（JSON）
//! colm-cli study-run <study-dir> --kernel <目录> [--stream 1] [--preprocessors rust|fortran]
//!                    [--model-version official|<修改版>]   # 第一次给修改版时拍快照，之后一直用它
//!                    [--engine rust|fortran]
//! colm-cli study-export <study-dir> --out <目录>
//! colm-cli study-pause|study-resume|study-cancel <study-dir>
//! colm-cli study-finalize-cancel <study-dir> --pid <pid>
//! colm-cli study-retry <study-dir> [--include-review 1]
//! colm-cli study-apply-preview <study-dir> --member <id|best>
//! colm-cli study-apply <study-dir> --member <id|best> --out <目录> [--name N]
//! colm-cli study-result <study-dir> --path <结果文件>
//! colm-cli all       --site ... --out ... --kernel ... [--obs ...]
//! ```
//!
//! `--start` / `--end` 不给就用强迫场覆盖的完整范围。预热默认重复头一年
//! 1 遍，而预热期是从窗口头上扣的（输出因此少一年）。经纬度与地类读自站点
//! 文件，时间步长读自强迫场文件 —— 这三样都不问用户。

mod case_runs;
mod cdr_cmd;
mod config_cmd;
mod energy_summary;
mod fingerprint;
mod flux_diagnostics;
mod forcing_coverage;
mod forcing_directory;
mod gap_preview;
mod history;
mod history_cleanup;
mod history_cmd;
mod history_grid;
mod history_subset;
mod hybrid_cmd;
mod hybrid_fit;
mod model_version;
mod observation_input;
mod observation_table;
mod provenance;
mod remote_bench;
mod remote_cmd;
mod remote_files;
mod remote_workspace_cmd;
mod study;
mod study_version;
mod time_basis;
mod version_changes;
mod version_code;
mod wizard;
mod ws_cmd;

use std::path::{Path, PathBuf};

use anyhow::{bail, ensure, Context, Result};
use colm_case::{
    fields, minimal::required, render, spatial_fields, CaseSpec, Dirs, Layout, SpatialBounds,
    SpatialCaseSpec, SpatialGrid, Spinup, Window,
};
use colm_forcing::tabular::{ColumnStats, TabularColumn};
use colm_kernel::outcome::Stage;
use colm_kernel::Kernel;

const SPATIAL_NOTE: &str =
    "parameter tuning and uncertainty analysis are not available for spatial cases";

const USAGE: &str = "\
usage:
  colm-cli                 # 交互终端打开主菜单；--help 查看命令清单
  colm-cli wizard          # 打开主菜单（back 返回，q 退出）
  colm-cli init            # 直接进入新建模拟向导，生成 colm.yaml
  colm-cli config init     [--kind latlon|single_point|unstructured|catchment] [--out colm.yaml]
  colm-cli config validate <colm.yaml> [--json 1] [--no-path-check 1]
  colm-cli config render   <colm.yaml> [--out <dir>] [--json 1]
  colm-cli config run      <colm.yaml> [--dry-run 1] [--out <dir>] [--kernel <dir>] [--submit-remote 1]
  colm-cli config export   <case-dir>  [--out colm.yaml]
                   # OpenBench 风格单一 YAML 主控配置（也支持 config-init / config-validate 等别名）
  colm-cli scan    --dir <Sitedata 目录> [--forcing-dir <Forcing 目录>]
                   [--out sites.json] [--quick 1]
                   # 列出目录下的站点；--quick 跳过强迫场，只读站点文件
  colm-cli site-new --out <site.nc> --lon <度> --lat <度> [--landtype N] [--crop 1] [--overwrite 1]
                   [--rawdata <dir>]
                   [--mode igbp|usgs|pft|pc|urban|urban-igbp|urban-usgs|urban-pft|urban-pc] [--json 1]
                   # 建一份站点文件：经纬度必给，其余从 rawdata 抽或用
                   # 标称假设。--landtype 不给就不写，让 CoLM 回落
  colm-cli site-pfts <site.nc> [--crop 1] [--landtype N]
  colm-cli case-land-classes <case-dir>     # land classes present in a gridded case's landdata (JSON)
                   # 输出 PFT/PC 站点的非零 PFT 类型与归一化比例
  colm-cli new     --site <site.nc> --out <dir> [--name N] [--start Y-M-D] [--end Y-M-D]
                   [--met <Met.nc>]   # 前处理转出来的强迫场；不给就按命名约定
                                      # 在 ../Forcing/ 下找，那两套约定只覆盖
                                      # PLUMBER2 与 Urban-PLUMBER
                   [--spinup-years N] [--spinup-repeat N]   (默认 1 年 x 1 遍)
                   [--mode igbp|usgs|pft|pc|urban|urban-igbp|urban-usgs|urban-pft|urban-pc]
                   [--crop 1]   # CROP 内核：按 croptyp/pctcrop 审核农田站点
                   [--rawdata <dir>] [--runtime <dir>]
                   # 城市站点由文件形状自动识别。两个目录都可选：预抽表盖住的
                   # 21 个 Urban-PLUMBER 站不给也能跑，表外的站点才要 --rawdata
  colm-cli run     <case-dir> --kernel <dir> [--stream 1] [--force 1] [--ranks N]
                   [--stage mksrfdata|mkinidata|colm] [--preprocessors rust|fortran]
                   [--engine rust|fortran] [--record-input-fingerprints 0|1]
                   [--highres-params <dir>] [--soil-hyper-albedo-dir <dir>]
                   [--model-version official|<workspace>] [--workspace-root <dir>]
                   [--model-id ID --model-revision N --model-root DIR]
                   # --model-version 用一个工作区（修改版）自己编出的程序跑；跑完写 out/<名>/produced-by.json
                   # --force 不读取或写入指纹，三段全部重跑
                   # --stage 只运行指定阶段；与 --force 合用时强制重跑该阶段
                   # --record-input-fingerprints 1 记录文件指纹（非驱动输入/程序/输出；默认关闭；驱动数据始终跳过）
                   # --stream 把子进程每一行原样转发出来（GUI 用；终端下嫌吵）
                   # --ranks >1：Fortran 内核用 MPI 启动；Rust 引擎只在远程由 COLM_MPIEXEC（srun/mpiexec）启动，默认 1
                   # --preprocessors 选 mksrfdata/mkinidata 的实现，--engine 选 colm 主循环；
                   # 两者默认都是 rust。Rust 主循环覆盖 SinglePoint + LCT 土面 patch，
                   # 跑不了的算例会在第一段之前被预检拒绝，并提示改用 --engine fortran
                   # HYPERSPECTRAL PFT/PC：--highres-params 包含 fsds/、
                   # leaf_optical_properties/ 和 water_params.txt；--soil-hyper-albedo-dir
                   # 包含 colm_soil_albedo_400nm.nc ... colm_soil_albedo_2500nm.nc
  colm-cli model-list|prune|get|create|draft|save-draft|freeze|migrate-case|rollback|make-run|attach-network
                   --model-root DIR [--model-id ID --model-revision N] [--json JSON|-]
                   # create JSON: {name,note,parent:{id,revision},workspace?}; save-draft: ModelDraft + --expected-generation N
                   # freeze: --model-id ID --asset-root DIR [--keep-draft 1]; migrate-case/rollback: <case-dir>
                   # prune JSON: {keep:[{id,revision}],dry_run?}: drop unused old official revisions
                   # make-run: <case-dir> --out DIR --operation-id ID; attach-network: --model-id ID --expected-generation N + hybrid-install flags
  colm-cli model-code-ls|model-code-file --model-root DIR (--version ID --revision N | --draft-id ID --expected-generation N) [--dir D | --path P]
                   # 只读：冻结版本的代码（修改版按冻结的那次提交读），列目录或读一个文件
  colm-cli model-changes --model-root DIR --version ID --revision N [--against ID --against-revision N]
                   # 只读：代码相对官方源码改了的文件，参数/物理方案/过程文件/AI 网络相对父版本（或 --against）的不同，来源研究
  colm-cli study-save-version <study-dir> --member best|ID --name NAME --model-root DIR [--note TEXT]
  colm-cli version-check --name N --kernel <dir> [--engine rust|fortran]
                   [--preprocessors rust|fortran] [--root <dir>]
  colm-cli produced-by <case-dir>
  colm-cli fingerprint-policy
                   # 查询驱动数据永久排除策略，无需读取算例或数据
  colm-cli full-input-identity <case-dir>
                   # 只读核验配置与非驱动输入的 SHA256 内容身份（JSON；驱动数据始终跳过）
  colm-cli metrics <case-dir> --obs <Flux.nc> [--spinup N] [--from UNIX] [--to UNIX]
                   [--json 1] [--corrected 1]
                   --corrected: 拿能量闭合订正后的观测比（Qle_cor / Qh_cor）
                   --summary-only: 只返回指标，不携带绘图用配对点
                   --obs-label-position: 观测标签=区间起点还是终点（缺省按文件属性识别）
                   --history-freq: 只作交叉核对；实际输出频率由 history 标签反推，不符时按 history 并告警
                   --min-coverage: 日/月/年聚合要求的最小有效观测覆盖率（缺省 0.5）
                   --pairs-var: 只评估指定观测变量；可重复给出
                   --max-points: 配对点保极值降采样上限（指标仍用完整样本）
  colm-cli hybrid-install <case-dir> --model <x.onnx|x.mlp.json> --slot pft|land_class
                   --features a,b,c --output NAME[:lo:hi[:transform]] [--output ...]
                   [--normalize <norm.json>] [--force 1]
                   # 把训练好的模型装到算例上：拷进 models/、写 hybrid.toml（含 sha256）。
                   # transform: identity|clamp|sigmoid|softplus；见 docs/design-hybrid.md
  colm-cli hybrid-check <case-dir> --kernel <dir>
                   # 加载模型、取特征并推理，打印各插槽的行数与特征/输出范围（JSON），不模拟。
                   # 需要算例已做完前处理（mkinidata）；单点与空间算例都支持
  colm-cli hybrid-climate <case-dir> --kernel <dir>
                   # 在运行时段内累积强迫，给每个 patch 算气候特征（clim_tair、clim_tair_amplitude、
                   # clim_prec、clim_swdown、clim_vpd），写到 <case>/hybrid_climate/；不模拟
  colm-cli hybrid-fit --studies <dir,dir,...> --network <net.json> --kernel <dir> --out <x.mlp.json>
                   [--weight pftfrac] [--epochs N] [--learning-rate X] [--ridge X] [--seed N] [--require-gate 1]
                   # 两步训练的第二步：读各站调优 Study 的最优参数，在基础算例上取逐行特征，拟合网络；
                   # 两个以上 Study 时做留一站交叉验证，并与“其余站均值”基准比较；不如基准时警告，
                   # 加 --require-gate 1 时报错且不写模型。net.json 与 Study 的 hybrid 段同格式
  colm-cli hybrid-studies <dir> [--depth N]
                   # 列出目录下（默认最多 4 层）的调优 Study：状态、站点、率定的参数，供两步法挑选
  colm-cli hybrid-info <case-dir>
                   # 以 JSON 列出算例的混合模型配置与模型校验结果（没有配置时 installed 为 false）
  colm-cli hybrid-remove <case-dir>
                   # 删掉 hybrid.toml 及它引用的 models/ 下的模型与标准化文件
  colm-cli evaluation-catalog <case-dir> --obs <Flux.nc>
                   # 列出全部支持的评估变量及当前算例/观测是否可用
  colm-cli evaluation-plan <case-dir> --obs <Flux.nc> --kernel <dir>
                   # 不依赖 history，按 case.nml + 内核预览可评估目标
  colm-cli ws-create|ws-note|ws-list|ws-status|ws-search|ws-read|ws-symbols|ws-patch|ws-ls|ws-file|ws-write|ws-snapshot|ws-put|ws-put-dir|ws-rm|ws-revert|ws-build-engine|ws-build-kernel|
                    ws-test|ws-run|ws-compare|ws-parity|ws-regress|ws-kernels|ws-export|ws-delete ...
                    # 开发工作区：助手改源码、编译、测试、对照、登记实验内核（用法见 ws_cmd.rs 头部）
  colm-cli history-subset <case-dir> --out <dir> [--vars f_a,f_b] [--from YYYY-MM] [--to YYYY-MM] [--compress N] [--list 1]
                    # 把 history 裁成只含所选变量与月份的压缩小文件（远程取回结果用，R5）
  colm-cli history-catalog <case-dir>
  colm-cli history-map <case-dir> --var <name> --index <step>
                   # 格点变量某一时间步的整张图（大网格隔行隔列抽稀）
  colm-cli history-repos --history-root <dir> [--desktop-path P] [--upstream-path P]
                   # 双仓库注册表：路径/身份/默认分支/同步记录/历史覆盖（只读本地 git）
  colm-cli history-sync --history-root <dir> --repository desktop|colm_upstream|both [--offline]
                   # 初始化/更新应用管理的历史缓存；--offline 绝不 fetch/clone
  colm-cli history-track --history-root <dir> --repository selected|desktop|colm_upstream|both
                   --symbol <symbol> [--source <dir>] [--path P] [--ref R] [--limit N] [--offset N]
                   [--model-json JSON] [--desktop-path P] [--upstream-path P]
                   # 变量定位 + 修改历史 + 未提交 diff + vendor/上游对应关系（只读本地 git）
  colm-cli history-commit --history-root <dir> --repository desktop|colm_upstream --sha <40 hex>
                   [--symbol S] [--path P] [--desktop-path P] [--upstream-path P]
                   # 单个 commit 的详情与相关代码 diff
  colm-cli series  <case-dir> --vars f_rnet,f_fsena [--from UNIX] [--to UNIX]
                   [--max-points N] [--out series.json]
  colm-cli study-parameters
                   # 输出可采样专家参数元数据
  colm-cli remote-mkdir --host <服务器> --path <现有父目录> --name <新目录名>
                   # 独占创建一个文件夹，不覆盖已有路径、不创建父目录
  colm-cli remote-history-cleanup --host <服务器> --root <工作目录> --job <作业> --operation <运行> --expected-path <目录> [--whole-case 1] [--delete 1]
  colm-cli remote-history-cleanup --host <服务器> --root <工作目录> --project 1 --expected-path <项目目录> [--delete 1]
  colm-cli remote-read <运行目录> --command history-catalog|series|energy-summary [--vars …] [--from …] [--to …] [--max-points N]
  colm-cli remote-engine-progress --host <服务器> --root <工作目录>
  colm-cli remote-load --host <服务器>
                   # 只读：登录节点负载与内存、各分区占用、排队与自己的作业
                   # 默认预检；只清理身份已核实且已完成的独占服务器运行目录
  colm-cli remote-confirm-stopped <case-dir> --job ID --confirmed-stopped 1
                   # 人工核实本站点进程已全部停止后，关闭载体已丢失且有唯一回执的打包站点；保留审计并允许重试
  colm-cli study-preflight <case-root> --spec study.json
                   # 只校验 Study，不创建目录
  colm-cli study-create <case-root> --spec study.json
                   # 仅站点模式：创建不确定性分析/参数调优 Study，写采样设计
  colm-cli study-status <study-dir>
                   # 输出 Study manifest 与成员状态
  colm-cli study-run <study-dir> --kernel <dir> [--stream 1] [--preprocessors rust|fortran]
                   [--engine rust|fortran]
                   # 串行运行尚未完成的成员算例
  colm-cli study-export <study-dir> --out <dir>
                   # 导出 manifest、samples、status、report.md/html
  colm-cli study-apply-preview <study-dir> --member <id|best>
                   # 只读预览最佳/指定候选会改哪些参数
  colm-cli study-pause|study-resume|study-cancel <study-dir>
                   # 请求暂停派发、恢复派发或取消尚未开始任务
  colm-cli study-finalize-cancel <study-dir> --pid <pid>
                   # GUI 杀死对应调度进程后持久化取消终态
  colm-cli study-finalize-idle-cancel <study-dir>
                   # GUI 无活动登记时，确认调度器已退出后持久化取消终态
  colm-cli study-retry <study-dir> [--include-review 1]
                   # 把失败成员（可选含待复核成员）重新放回队列
  colm-cli study-apply <study-dir> --member <id|best> --out <dir> [--name N]
                   # 将指定成员参数写入新的独立算例
  colm-cli study-result <study-dir> --path <result.json>
  colm-cli study-verified-side <study-dir>
                   # 只读返回单侧研究的版本、成绩与已核对的完整输入证据（schema 1 JSON）
  colm-cli study-verify-comparison <study-dir> [--member <id>[,<id>...]]
                   # 只读核验本地研究证据，供远程比较检查使用（schema 1 JSON）；
                   # --member 让指定成员也按 best/baseline 的标准核验原始输出
                   # 读取并校验单个成员结果
  colm-cli all     --site <site.nc> --out <dir> --kernel <dir> [--obs <Flux.nc>] [--name N]
                   [--start Y-M-D] [--end Y-M-D] [--spinup N]
                   [--preprocessors rust|fortran] [--engine rust|fortran]
  colm-cli observation-table-probe <obs.csv|txt|tsv> [--json 1 [--columns-only 1]]
                           # 探测可选验证数据，自动识别站点/时间/评估变量
  colm-cli observation-table-convert <obs.csv|txt|tsv> <Observation-dir>
                           --time-column COLUMN [--site-column COLUMN|--site-name NAME]
                           [--offset-column COLUMN] [--utc-offset HOURS]
                           [--variable VAR=column[:qc_column] ...] [--flux-gapfill 1] [--json 1] [--overwrite 1]
                           # 输出 <site>_Flux.nc；已有同名文件默认拒绝，--overwrite 1 才覆盖；缺 QC 时有限值=0/缺失=1
  colm-cli forcing-probe   <met.nc> [--json 1]
  colm-cli forcing-table-probe <forcing.csv|txt|tsv> [--json 1 [--preview 1]]
                           # 自动识别分隔符、站点/时间/经纬度列与变量候选
  colm-cli forcing-table-convert <src.csv|txt|tsv> <Forcing-dir>
                           --time COLUMN [--site COLUMN]
                           [--lat-column COLUMN --lon-column COLUMN]
                           [--landtype-column COLUMN] [--offset-column COLUMN]
                           [--land-cover-scheme IGBP|USGS|PFT|PC|Urban]
                           [--lat LAT --lon LON] [--utc-offset HOURS]
                           [--step-seconds N] [--height V,T,Q]
                           --slot N=column:units[+extra] ... [--external-slot N ...] [--json 1]
                           [--humidity-fallback NAME:UNIT]
                           # 按站点拆分到 .colm-tabular，缺失整行时间补成缺测值
  colm-cli netcdf-probe    <data.nc> [--json 1]
                           # 探测一份强迫场文件：八个槽位各猜到了什么变量，
                           # 猜不到就是 null；三个观测高度缺失时也是 null，
                           # 不是 NaN —— GUI 前处理页据此决定问不问用户
  colm-cli mesh-new --out <mesh.nc> --nlon N --nlat N [--grid-kind latlon|unstructured]
                    [--west W --east E --south S --north N | --shp basin.shp]
                    [--non-ocean-mask mask.nc --non-ocean-var non_ocean_mask]
                    # 生成 GRIDBASED landmask 或 int64 UNSTRUCTURED elmindex；预检也接受既有 int32 网格；无 bbox/SHP 时为全球
  colm-cli spatial-preflight --grid-kind latlon|unstructured|catchment --input <mesh.nc>
                    [--out manifest.json]
                    # 在启动 CoLM 前校验空间文件字段并记录 sha256
  colm-cli spatial-new --grid-kind latlon|unstructured|catchment --mesh <mesh.nc>
                    # 空间算例暂不支持参数调优和不确定性分析
                    --out <case-dir> --forcing <forcing.nml> --rawdata <dir> --runtime <dir>
                    --start YYYY-MM-DD --end YYYY-MM-DD --timestep <seconds>
                    [--name N] [--dlon degrees --dlat degrees] [--mode igbp|usgs|pft|pc]
                    # 创建不含 SITE_* 的空间算例；latlon 需要 dlon/dlat
  colm-cli forcing-convert <src.nc> <dst.nc> [--slot N=name:units[+extra] ...] [--height V,T,Q]
                           # 供 GUI 走 sidecar 调用；没给 --slot 的槽位走自动匹配
  colm-cli forcing-stage <src.nc> <staged.nc> [--slot N=name:units[+extra] ...] [--height V,T,Q]
                           [--humidity-fallback NAME:UNIT|off]
                           # 备用 RH 或 VPD 只用来恢复比湿缺口。暂存文件不直接用于模拟
  colm-cli forcing-gap-probe <src.nc> [--slot N=name:units[+extra] ...]
                           [--adaptive 1] [--rain-reference nearby_Met.nc]
                           [--short-gap N] [--utc-offset HOURS] [--lat LAT --lon LON] [--json 1]
                           # 只诊断缺口与时区，不修改源文件
  colm-cli forcing-repair <src.nc> <dst.nc> [--slot N=name:units[+extra] ...]
                           [--adaptive 1] [--rain-reference nearby_Met.nc]
                           [--short-gap N] [--utc-offset HOURS] [--lat LAT --lon LON]
                           [--era5 FILE_OR_DIR] [--min-overlap N] [--external-slot N ...] [--json 1]
  colm-cli station-gap-preview <met.nc> --variable NAME [--focus ZERO_BASED_STEP] --json 1
                           # 写一份带逐时 QC 的修复中间文件，原文件不动
  colm-cli era5land-download <dst-dir> --lat LAT --lon LON --start YYYY-MM-DD --end YYYY-MM-DD
                           # 用本机 Python cdsapi 和 ~/.cdsapirc 下载对应 0.1° 格点
";

fn main() -> Result<()> {
    if let Some(code) = colm_remote::auth::run_askpass_if_requested() {
        std::process::exit(code);
    }
    let mut args = command_arguments(std::env::args_os().skip(1))?;
    if wizard::requested(&args) {
        let Some(command) = wizard::run(args.first().is_some_and(|arg| arg == "init"))? else {
            return Ok(());
        };
        args = command;
    }
    let Some(cmd) = args.first() else {
        print!("{USAGE}");
        std::process::exit(2);
    };
    let mut opts = Opts::parse(&args[1..])?;
    if opts.get("--model-root").is_none() {
        let database = opts
            .get("--history-db")
            .map(PathBuf::from)
            .map(Ok)
            .unwrap_or_else(colm_history::default_db_path)?;
        let root = database
            .parent()
            .context("history database has no parent directory")?
            .join("models");
        opts.flags
            .push(("--model-root".into(), root.to_string_lossy().into_owned()));
    }
    // 身份敏感命令（写回模型版本、提交/取回远程研究、单侧证据核验、复制研究、比较两个研究、
    // 两步法拟合）会读研究 pin 并调用 `verify_frozen_inputs`：provenance 必须由 pin 时那份程序
    // 重算，否则 pin 到旧修订的研究会被误报“输入变了”。单研究整条命令交给 pin 的 CLI，退出码
    // 原样透传；多研究绑不同程序时没有哪份 CLI 能同时代表所有研究，直接拒绝。
    //
    // 这一步必须在读 stdin 之前：远程命令的 SSH 凭据由 GUI 写在本进程的 stdin 上，父进程一旦
    // 读了，被转交的程序就读不到（P1-8 转交不只是换程序，还要把执行环境一起交过去）。
    let reads_stdin_auth = command_reads_stdin_auth(cmd);
    let auth_on_stdin = std::env::var("COLM_SSH_AUTH_STDIN").as_deref() == Ok("1");
    // 凭据还在 stdin 上时，出错前也要先读掉，调用方写 pipe 时才不会因 EPIPE 盖住真正的错误。
    let drain_stdin = || {
        if reads_stdin_auth && auth_on_stdin {
            let _ = read_stdin_auth_line();
        }
    };
    let pinned_command = match study_version::pinned_command_plan(cmd, &opts) {
        Ok(plan) => plan,
        Err(error) => {
            drain_stdin();
            return Err(error);
        }
    };
    let pinned_program = match pinned_command {
        study_version::PinnedCommand::Local => None,
        study_version::PinnedCommand::Delegate(program) => Some(program),
        // 混合 pin：任何一份程序都会用错的参数目录去核验另一侧。拒绝必须在起子进程、读凭据之前，
        // 否则使用者会看到一份 CLI 静默替另一侧作证。
        study_version::PinnedCommand::Refuse(reason) => {
            drain_stdin();
            bail!("{reason}");
        }
    };
    if pinned_program.is_some() && opts.get("--model-root").is_some() {
        if let Err(error) =
            model_version::registry(&opts).and_then(|store| store.prepare_legacy_drafts())
        {
            drain_stdin();
            return Err(error);
        }
    }
    let delegated_auth = if pinned_program.is_some() && reads_stdin_auth && auth_on_stdin {
        Some(read_stdin_auth_line()?)
    } else {
        None
    };
    if pinned_program.is_none() && reads_stdin_auth {
        colm_remote::auth::initialize_from_stdin()?;
    }
    let flags = opts.flags.iter().cloned().collect();
    let audit = if std::env::var("COLM_AUDIT_BY_PARENT").as_deref() == Ok("1") {
        None
    } else {
        history_cmd::begin(cmd, &opts.positional, &flags)?
    };
    if opts.get("--operation-id").is_none() {
        if let Some(token) = &audit {
            opts.flags
                .push(("--operation-id".into(), token.operation_id().into()));
        }
    }
    let (result, exit_code) = match pinned_program {
        Some(program) => {
            match study_version::run_pinned_command(&program, cmd, &opts, delegated_auth.as_deref())
            {
                Ok(0) => (Ok(()), Some(0)),
                Ok(code) => (
                    Err(anyhow::anyhow!(
                        "the Study's model version program exited with status {code}"
                    )),
                    Some(code),
                ),
                Err(error) => (Err(error), None),
            }
        }
        None => (execute(cmd, &opts), None),
    };
    if let Some(token) = audit {
        if let Err(error) = history_cmd::finish(token, &result) {
            if result.is_ok() {
                return Err(error).context("action completed, but its history completion could not be saved; verify its result before retrying");
            }
            eprintln!("warning: cannot record operation completion: {error:#}");
        }
    }
    if let Some(code) = exit_code.filter(|code| *code != 0) {
        eprintln!("the Study's model version program exited with status {code}");
        std::process::exit(code);
    }
    result
}

/// 哪些命令会在 stdin 上接收 SSH 凭据。
///
/// `remote-*` 与 replay 命令会连服务器或把执行环境整体交给子进程；`study-verified-side` 在活动
/// 记录存在时会 `verified_comparison` 现场连服务器，而且它属于 `PINNED_CLI_COMMANDS`——研究 pin
/// 到别的 CLI 时整条命令由子进程执行。父进程若把凭据读走却不转交，子进程只能走 BatchMode，
/// password 认证直接失败（与 P1-8 同一类错误）。GUI 对该命令同样走 `ssh_cli_json`，凭据只写在
/// stdin 上，所以这里必须和 `remote-*` 一视同仁。
///
/// `study-verify-comparison` 只核对本机已取回的评估证据、`study-compare` 只读本地记录/来源，
/// 都不建 SSH；把它们列进来会让 CLI 无谓地读走调用方 stdin 上的凭据。
fn command_reads_stdin_auth(cmd: &str) -> bool {
    cmd.starts_with("remote-")
        || matches!(cmd, "history-replay" | "run-replay" | "study-verified-side")
}

/// 原样读一行 SSH 凭据交给被转交的程序。上限与 `colm_remote::auth` 一致（64 KiB），
/// 但这里不解析内容，只做搬运，免得父进程把凭据读走却用不上。
fn read_stdin_auth_line() -> Result<String> {
    use std::io::{BufRead, Read};
    let mut line = String::new();
    std::io::stdin()
        .lock()
        .take(64 * 1024 + 1)
        .read_line(&mut line)?;
    ensure!(
        line.len() <= 64 * 1024,
        "SSH authentication input is too large"
    );
    Ok(line)
}

fn execute(cmd: &str, opts: &Opts) -> Result<()> {
    let humidity_fallback = opts.humidity_fallback(cmd)?;
    if history_cmd::dispatch(cmd, &opts.positional, &opts.flags.iter().cloned().collect())? {
        return Ok(());
    }
    match cmd {
        "help" | "-h" | "--help" => print!("{USAGE}"),
        // 旧冻结 CLI 没有这个子命令；新程序用它证明“运行时 CROP 能力”，而不是靠版本猜测。
        "capabilities" => println!(r#"{{"crop_runtime":true}}"#),
        "energy-summary" => {
            let case = opts.positional_case()?;
            let from = opts
                .get("--from")
                .map(|v| v.parse::<i64>())
                .transpose()
                .context("invalid energy summary start")?;
            let to = opts
                .get("--to")
                .map(|v| v.parse::<i64>())
                .transpose()
                .context("invalid energy summary end")?;
            let mut value = energy_summary::run(&case, from, to)?;
            // 诊断窗口与序列的时刻用同一个真实基准；顶层和 window 都写，旧后端只给过顶层的
            // model_history_clock 兜底（GUI 审查 H-14）。
            let (basis, source) = time_basis::resolve(&case)?;
            let basis_json = serde_json::to_value(time_basis::json(basis, source))?;
            value["time_basis"] = basis_json.clone();
            if let Some(window) = value
                .get_mut("window")
                .and_then(serde_json::Value::as_object_mut)
            {
                window.insert("time_basis".into(), basis_json);
            }
            println!("{}", serde_json::to_string(&value)?);
        }
        "fingerprint-policy" => println!("{{\"forcing_content_policy\":\"excluded-v1\"}}"),
        "full-input-identity" => println!(
            "{}",
            serde_json::to_string(&fingerprint::full_inputs(&opts.positional_case()?)?)?
        ),
        "scan" => {
            cmd_scan(
                &opts.need("--dir")?,
                opts.get("--forcing-dir").as_deref().map(Path::new),
                opts.get("--out").as_deref(),
                opts.get("--quick").is_some(),
            )?;
        }
        "site-new" => {
            cmd_site_new(opts)?;
        }
        "case-land-classes" => {
            // 格点算例 landdata 里出现过的地类（研究页的选地类）；还没做过前处理时是 null。
            let case = opts.positional_at(0, "a case directory")?;
            let text = std::fs::read_to_string(case.join("case.nml"))
                .with_context(|| format!("cannot read {}", case.join("case.nml").display()))?;
            let doc = colm_namelist::parse(&text)?;
            let classes = study::engine::spatial_land_classes(&case, &doc)?;
            println!("{}", serde_json::json!({ "classes": classes }));
        }
        "case-crop" => {
            let case = opts.positional_at(0, "a case directory")?;
            println!(
                "{}",
                serde_json::json!({"crop": rust_case_is_crop(&case.join("case.nml"))?})
            );
        }
        // 站点文件带了哪几套地类分类。已有算例切换 IGBP↔USGS 前要知道：站点文件只带一套时，换成另一套
        // 到运行的地表数据阶段才报缺变量，界面却写着"点选即生效"（GUI 审查 2026-10-22）。
        "site-classes" => {
            let site = opts.positional_at(0, "a site.nc file")?;
            let landtype = opts
                .get("--landtype")
                .map(|value| value.parse::<i32>())
                .transpose()
                .context("--landtype must be an integer")?;
            let file =
                netcdf::open(&site).with_context(|| format!("cannot open {}", site.display()))?;
            println!(
                "{}",
                serde_json::json!({
                    "igbp": file.variable("IGBP_classification").is_some(),
                    "usgs": file.variable("USGS_classification").is_some(),
                    "crop": site_crop_with_landtype(&site, landtype)?,
                })
            );
        }
        "site-pfts" => {
            let site = opts.positional_at(0, "a site.nc file")?;
            let crop = opts.get("--crop").is_some();
            let landtype = opts
                .get("--landtype")
                .map(|value| {
                    value
                        .parse::<i32>()
                        .context("--landtype must be an integer")
                })
                .transpose()?;
            let components = colm_srfdata::site::pft_components(&site, crop, landtype)?
                .into_iter()
                .map(|p| serde_json::json!({ "pft_type": p.pft_type, "fraction": p.fraction }))
                .collect::<Vec<_>>();
            println!("{}", serde_json::to_string(&components)?);
        }
        "new" => {
            let case = cmd_new(opts)?;
            println!("case ready: {}", case.display());
        }
        "model-list"
        | "model-prune"
        | "model-get"
        | "model-create"
        | "model-draft"
        | "model-save-draft"
        | "model-freeze"
        | "model-freeze-check"
        | "model-migrate-case"
        | "model-rollback"
        | "model-hybrid-check"
        | "model-source-context"
        | "model-preview-context"
        | "model-make-run"
        | "model-attach-network"
        | "model-import-process"
        | "model-import-study"
        | "model-branch-code" => model_version::cmd(cmd, opts)?,
        "model-changes" => println!(
            "{}",
            serde_json::to_string(&version_changes::changes(opts)?)?
        ),
        "model-code-ls" => println!(
            "{}",
            serde_json::to_string(&serde_json::json!({ "entries": version_code::list(opts)? }))?
        ),
        "model-code-file" => println!("{}", serde_json::to_string(&version_code::read(opts)?)?),
        "run" => run_with_provenance(opts)?,
        "run-replay" => println!("{}", model_version::replay(opts)?),
        "version-check" => {
            if model_version::selected(opts)?.is_some() {
                println!("{}", model_version::readiness(opts)?);
                return Ok(());
            }
            let readiness = colm_workspace::version::check(
                &provenance::workspace_root(opts.get("--root")),
                &opts.need_str("--name")?,
                requested_engine(opts.get("--engine").as_deref())?.as_str(),
                requested_preprocessors(opts.get("--preprocessors").as_deref())?.as_str(),
                &opts.need("--kernel")?,
            )?;
            println!("{}", serde_json::to_string(&readiness)?);
        }
        "case-runs" => {
            let value = case_runs::summary(
                &opts.positional_case()?,
                &provenance::workspace_root(opts.get("--workspace-root")),
            )?;
            println!("{}", serde_json::to_string(&value)?);
        }
        "produced-by" => {
            let record = provenance::read(&opts.positional_case()?)?;
            println!("{}", serde_json::to_string(&record)?);
        }
        "flux-diagnose" => {
            let request = opts
                .get("--request")
                .context("--request JSON is required")?;
            let result =
                flux_diagnostics::run(&opts.positional_case()?, &serde_json::from_str(&request)?)?;
            println!("{}", serde_json::to_string(&result)?);
        }
        "metrics" => {
            let case = opts.positional_case()?;
            let obs_path = opts.need("--obs")?;
            cmd_metrics(MetricsRequest {
                case: &case,
                obs_path: &obs_path,
                spinup: opts.spinup()?,
                json: opts.get("--json").is_some(),
                corrected: opts.get("--corrected").is_some(),
                summary_only: opts.get("--summary-only").is_some(),
                pair_vars: opts.get_all("--pairs-var"),
                pair_max_points: opts.get("--max-points").map(|v| v.parse()).transpose()?,
                from: opts.get("--from").map(|v| v.parse()).transpose()?,
                to: opts.get("--to").map(|v| v.parse()).transpose()?,
                point: None,
                obs_label_position: opts
                    .get("--obs-label-position")
                    .map(|value| parse_obs_label_position(&value))
                    .transpose()?,
                history_frequency: opts
                    .get("--history-freq")
                    .map(|value| colm_hist::schedule::HistoryFrequency::parse(&value))
                    .transpose()?,
                min_coverage: opts
                    .get("--min-coverage")
                    .map(|value| value.parse::<f64>())
                    .transpose()?
                    .unwrap_or(DEFAULT_MIN_COVERAGE),
            })?;
        }
        "hybrid-install" => hybrid_cmd::cmd_hybrid_install(opts)?,
        "hybrid-check" => hybrid_cmd::cmd_hybrid_check(opts)?,
        "hybrid-info" => hybrid_cmd::cmd_hybrid_info(opts)?,
        "remote-workspace" => remote_workspace_cmd::run(opts)?,
        "remote-probe" => remote_cmd::cmd_probe(opts)?,
        "remote-site-scan" => remote_cmd::remote_cases::cmd(opts, "scan")?,
        "remote-engine-prepare" => remote_cmd::remote_cases::cmd(opts, "prepare")?,
        "remote-case-create" => remote_cmd::remote_cases::cmd(opts, "create")?,
        "remote-case-create-batch" => remote_cmd::remote_cases::cmd(opts, "create-batch")?,
        "remote-case-publish-batch" => remote_cmd::remote_cases::cmd(opts, "publish-batch")?,
        "remote-case-abort-batch" => remote_cmd::remote_cases::cmd(opts, "abort-batch")?,
        "remote-case-publish" => remote_cmd::remote_cases::cmd(opts, "publish")?,
        "remote-case-sync" => remote_cmd::remote_cases::cmd(opts, "sync")?,
        "remote-case-abort" => remote_cmd::remote_cases::cmd(opts, "abort")?,
        "remote-browse" => remote_files::run(opts)?,
        "remote-bench-status" => remote_bench::status(opts)?,
        "remote-bench-install" => remote_bench::install(opts)?,
        "remote-bench-run" => remote_bench::run(opts)?,
        "remote-bench-job" => remote_bench::job_status(opts)?,
        "remote-bench-cancel" => remote_bench::cancel(opts)?,
        "remote-bench-uninstall" => remote_bench::uninstall(opts)?,
        "remote-bench-inspect" => remote_bench::inspect(opts)?,
        "remote-bench-metric-options" => remote_bench::metric_options(opts)?,
        "remote-bench-references" => remote_bench::references(opts)?,
        "remote-bench-register" => remote_bench::register(opts)?,
        "remote-bench-register-model-variable" => remote_bench::register_model_variable(opts)?,
        "remote-bench-scan" => remote_bench::scan(opts)?,
        "remote-bench-fetch" => remote_bench::fetch(opts)?,
        "forcing-directory-probe" => forcing_directory::run(opts)?,
        "remote-mkdir" => remote_files::mkdir(opts)?,
        "remote-history-cleanup" => history_cleanup::run(opts)?,
        "remote-check-paths" => remote_files::check_paths(opts)?,
        "remote-engines" => remote_cmd::cmd_engines(opts)?,
        "remote-engine-clean" => remote_cmd::cmd_engine_clean(opts)?,
        "remote-engine-recover" => remote_cmd::cmd_engine_recover(opts)?,
        "remote-run" => remote_cmd::cmd_run(opts)?,
        "remote-study-run" => remote_cmd::remote_study::cmd_run(opts)?,
        "remote-study-cancel" => remote_cmd::remote_study::cmd_cancel(opts)?,
        "remote-study-close" => remote_cmd::remote_study::cmd_close(opts)?,
        "remote-study-status" => remote_cmd::remote_study::cmd_status(opts)?,
        "remote-study-fetch" => remote_cmd::remote_study::cmd_fetch(opts)?,
        "remote-dist" => remote_cmd::cmd_dist(opts)?,
        "remote-kernel" => remote_cmd::cmd_kernel(opts)?,
        "remote-kernels" => remote_cmd::cmd_kernels(opts)?,
        "engine-pack" => remote_cmd::cmd_pack(opts)?,
        "history-subset" => history_subset::cmd_history_subset(opts)?,
        command if command.starts_with("ws-") => ws_cmd::dispatch(command, opts)?,
        "remote-status" => remote_cmd::cmd_status(opts)?,
        "remote-cancel" => remote_cmd::cmd_cancel(opts)?,
        "remote-confirm-stopped" => remote_cmd::cmd_confirm_stopped(opts)?,
        "remote-fetch" => remote_cmd::cmd_fetch(opts)?,
        "remote-read" => remote_cmd::cmd_read(opts)?,
        "remote-engine-progress" => remote_cmd::cmd_engine_progress(opts)?,
        "remote-load" => remote_cmd::cmd_load(opts)?,
        "verify-completed-outputs" => println!(
            "{}",
            remote_cmd::verify_completed_outputs(&opts.positional_case()?)?
        ),
        "hybrid-climate" => hybrid_cmd::cmd_hybrid_climate(opts)?,
        "hybrid-fit" => hybrid_fit::cmd_hybrid_fit(opts)?,
        "hybrid-studies" => hybrid_fit::cmd_hybrid_studies(opts)?,
        "hybrid-remove" => hybrid_cmd::cmd_hybrid_remove(opts)?,
        "evaluation-catalog" => {
            cmd_evaluation_catalog(&opts.positional_case()?, &opts.need("--obs")?)?;
        }
        "evaluation-plan" => {
            cmd_evaluation_plan(
                &opts.positional_case()?,
                &opts.need("--obs")?,
                &opts.need("--kernel")?,
            )?;
        }
        "series" => {
            let case = opts.positional_case()?;
            cmd_series(
                &case,
                &opts.need_str("--vars")?,
                opts.get("--out").as_deref(),
                opts.get("--from").map(|v| v.parse()).transpose()?,
                opts.get("--to").map(|v| v.parse()).transpose()?,
                opts.get("--max-points").map(|v| v.parse()).transpose()?,
            )?;
        }
        "history-catalog" => {
            cmd_history_catalog(&opts.positional_case()?)?;
        }
        "history-map" => {
            history_grid::cmd_history_map(
                &opts.positional_case()?,
                &opts.need_str("--var")?,
                opts.need_str("--index")?
                    .parse()
                    .context("--index must be a whole number")?,
            )?;
        }
        "history-repos" | "history-sync" | "history-track" | "history-commit" => {
            history::dispatch(cmd, opts)?;
        }
        "config" => {
            let sub = opts
                .positional
                .first()
                .map(String::as_str)
                .context("config needs a subcommand: init, validate, render, run, or export")?;
            config_cmd::cmd_config(sub, opts, 1)?;
        }
        "config-init" => config_cmd::cmd_config("init", opts, 0)?,
        "config-validate" => config_cmd::cmd_config("validate", opts, 0)?,
        "config-render" => config_cmd::cmd_config("render", opts, 0)?,
        "config-run" => config_cmd::cmd_config("run", opts, 0)?,
        "config-export" => config_cmd::cmd_config("export", opts, 0)?,
        "cdr-config-get" | "cdr-config-set" | "cdr-psd-preview" | "cdr-clone-control"
        | "cdr-summary" => {
            cdr_cmd::dispatch(cmd, opts)?;
        }
        "study-params" | "study-parameters" => println!("{}", study::engine::parameters_json()?),
        "study-preflight" | "study-create" => {
            let case_root = opts.positional_case()?;
            let spec_file = match opts.get("--spec") {
                Some(path) => PathBuf::from(path),
                None => opts.positional_at(1, "a Study spec file")?,
            };
            // 绑定 workspace 型冻结修订的研究，第一次运行会换成那份修订自己的 colm-cli；manifest 里的
            // provenance 哈希必须由同一份程序算，否则运行时的 verify_frozen_inputs 会认为参数来源变了
            // （研究建得成却跑不起来，P1-8）。所以创建/预检整条命令交给它，当前程序只转发输出与退出码。
            if let Some(stdout) =
                study_version::delegate_creation(cmd, opts, &case_root, &spec_file)?
            {
                print!("{stdout}");
                return Ok(());
            }
            let prepared = study::model::prepare_create(opts, &case_root, &spec_file)?;
            let (input_root, input_spec) = prepared
                .as_ref()
                .map(|p| (&p.case_root, &p.spec_file))
                .unwrap_or((&case_root, &spec_file));
            study::runner::preflight_create(input_root, input_spec)?;
            if cmd == "study-preflight" {
                println!("ok");
            } else {
                let manifest = match &prepared {
                    Some(p) => p.create(&case_root)?,
                    None => study::engine::create(&case_root, &spec_file)?,
                };
                if let Some(prepared) = &prepared {
                    if let Err(error) = study_version::pin_revision(
                        Path::new(&manifest.root),
                        &prepared.revision,
                        &prepared.registry_root,
                        opts,
                    ) {
                        let _ = std::fs::remove_dir_all(&manifest.root);
                        let _ = std::fs::remove_dir_all(&prepared.case_root);
                        return Err(error);
                    }
                }
                let identity = if let Some(path) = opts.get("--frozen-study-model") {
                    study::model::adopt_remote(
                        &manifest,
                        Path::new(&path),
                        opts.get("--engine").as_deref().unwrap_or("rust") == "rust"
                            && model_version::supports_runtime_crop(&std::env::current_exe()?),
                    )
                } else if prepared.is_none() {
                    study::model::capture_inputs(&manifest)
                } else {
                    Ok(())
                };
                if let Err(error) = identity {
                    let _ = std::fs::remove_dir_all(&manifest.root);
                    return Err(error);
                }
                // 派生谱系写成研究目录里的独立文件（旧冻结修订读不了 spec 里的新字段；见
                // study::spec::PARENT_STUDY_FILE）。失败时研究已建但没有谱系，按创建失败处理。
                if let Err(error) =
                    study::spec::write_parent_study_metadata(Path::new(&manifest.root), &spec_file)
                {
                    let _ = std::fs::remove_dir_all(&manifest.root);
                    return Err(error);
                }
                println!("{}", manifest.root);
            }
        }
        "study-status" => {
            #[derive(serde::Serialize)]
            struct StudyStatusJson {
                manifest: study::spec::Manifest,
                state: Option<study::state::StudyState>,
                pause_requested: bool,
                cancel_requested: bool,
                results: Vec<study::runner::ResultFile>,
                events: Vec<serde_json::Value>,
                /// 这个研究固定的模型版本；官方版为空。
                model_version: Option<study_version::Pinned>,
                /// 第一次运行时记下的引擎与前处理；还没运行过为空。
                run_options: Option<study_version::RunOptions>,
                /// 交给服务器跑过的记录（`remote-study-run`）；没有为空。
                remote: Option<serde_json::Value>,
                /// 已提交但还没核对完的远程提交意图。
                remote_pending: Option<serde_json::Value>,
                /// 结构化 Study 证据（P1-A）：只读已记录的 checkpoint、样本与任务结果；
                /// 供助手回答率定/验证问题，不重跑模拟也不连服务器。
                evidence: serde_json::Value,
            }
            let study_dir = opts.positional_case()?;
            // 只读一次 state：`status_state` 在恢复 NeedsReview 时可能写 checkpoint，
            // 重复调用会让一条只读状态命令变成第二个写者。
            let manifest = study::engine::status(&study_dir)?;
            let state = study::runner::status_state(&study_dir)?;
            let evidence = study::runner::study_evidence(&study_dir, &manifest, state.as_ref())?;
            println!(
                "{}",
                serde_json::to_string(&StudyStatusJson {
                    manifest,
                    state,
                    pause_requested: study::state::pause_requested(&study_dir),
                    cancel_requested: study::state::cancel_requested(&study_dir),
                    results: study::runner::result_files(&study_dir)?,
                    events: study::runner::event_log_tail(&study_dir, 300)?,
                    model_version: study_version::pinned(&study_dir)?,
                    run_options: study_version::run_options(&study_dir)?,
                    remote_pending: remote_cmd::remote_study::pending_status(&study_dir)?,
                    remote: std::fs::read_to_string(
                        study_dir.join(remote_cmd::remote_study::RECORD),
                    )
                    .ok()
                    .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
                    .map(|mut record| {
                        if let Some(map) = record.as_object_mut() {
                            map.remove("ssh_auth");
                        }
                        record
                    }),
                    evidence,
                })?
            );
        }
        "study-verified-side" => {
            let side = study_version::verified_side(&opts.positional_case()?)?;
            ensure!(
                side["schema"] == 1,
                "unsupported verified Study side schema"
            );
            println!("{}", serde_json::to_string(&side)?);
        }
        "study-verify-comparison" => println!(
            "{}",
            serde_json::to_string(&study_version::local_comparison_evidence(
                &opts.positional_case()?,
                opts.get("--member").as_deref()
            )?)?
        ),
        "study-result" => print!(
            "{}",
            study::runner::read_result(
                &opts.positional_case()?,
                Path::new(&opts.need_str("--path")?)
            )?
        ),
        "study-run" => {
            let study_dir = opts.positional_case()?;
            let manifest = study::engine::status(&study_dir)?;
            study_version::validate_revision_request(&study_dir, opts)?;
            // 交给快照程序的子进程（带 DELEGATED_ENV）收到的就是父进程定好的值，不再记一次。
            let run_options = if std::env::var_os(study_version::DELEGATED_ENV).is_none() {
                // 先校验再记：拼错的值不能写进研究目录，害得之后每次运行都失败。
                requested_engine(opts.get("--engine").as_deref())?;
                requested_preprocessors(opts.get("--preprocessors").as_deref())?;
                Some(study_version::frozen_run_options(
                    &study_dir,
                    opts.get("--engine").as_deref(),
                    opts.get("--preprocessors").as_deref(),
                )?)
            } else {
                None
            };
            let engine_flag = run_options
                .as_ref()
                .map(|o| o.engine.clone())
                .or_else(|| opts.get("--engine"));
            let preprocessors_flag = run_options
                .as_ref()
                .map(|o| o.preprocessors.clone())
                .or_else(|| opts.get("--preprocessors"));
            let kernel = opts
                .get("--kernel")
                .or_else(|| manifest.spec.kernel_dir.clone())
                .context("study-run needs --kernel or spec.kernel_dir")?;
            // 模型版本：第一次给 `--model-version` 时拍快照，之后一直用快照（见 study_version.rs）。
            if std::env::var_os(study_version::DELEGATED_ENV).is_none() {
                let engine = requested_engine(engine_flag.as_deref())?;
                let preprocessors = requested_preprocessors(preprocessors_flag.as_deref())?;
                if let Some(mut pinned) = study_version::ensure(
                    &study_dir,
                    opts.get("--model-version").as_deref(),
                    &provenance::workspace_root(opts.get("--workspace-root")),
                    engine.as_str(),
                    preprocessors.as_str(),
                    Path::new(&kernel),
                )? {
                    study_version::validate_pinned(
                        &mut pinned,
                        opts,
                        Path::new(&kernel),
                        engine.as_str(),
                        preprocessors.as_str(),
                    )?;
                    let own = [
                        "--model-version",
                        "--workspace-root",
                        "--kernel",
                        "--model-root",
                        "--model-id",
                        "--model-revision",
                        "--engine",
                        "--preprocessors",
                    ];
                    let mut args: Vec<String> = opts.positional.clone();
                    for (flag, value) in &opts.flags {
                        if !own.contains(&flag.as_str()) {
                            args.extend([flag.clone(), value.clone()]);
                        }
                    }
                    args.extend(["--engine".into(), engine.as_str().into()]);
                    args.extend(["--preprocessors".into(), preprocessors.as_str().into()]);
                    let code = study_version::delegate(&pinned, &args)?;
                    ensure!(code == 0, "study program exited with status {code}");
                    return Ok(());
                }
            }
            cmd_study_run(
                &study_dir,
                Path::new(&kernel),
                opts.get("--stream").is_some(),
                opts.get("--jobs")
                    .map(|v| v.parse())
                    .transpose()?
                    .unwrap_or(manifest.spec.budget.jobs),
                opts.get("--retry-failed").is_some(),
                requested_preprocessors(preprocessors_flag.as_deref())?,
                requested_engine(engine_flag.as_deref())?,
            )?;
        }
        "study-clone" => println!(
            "{}",
            study_version::clone_study(&opts.positional_case()?)?.display()
        ),
        "study-compare" => {
            let a = opts.positional_case()?;
            let b = opts.positional_at(1, "a second Study directory")?;
            println!(
                "{}",
                serde_json::to_string(&study_version::compare(&a, &b)?)?
            );
        }
        "study-export" => {
            let output = match opts.get("--out") {
                Some(path) => PathBuf::from(path),
                None => opts.positional_at(1, "an export directory")?,
            };
            study::export::export(&opts.positional_case()?, &output)?;
        }
        "study-pause" => study::state::request_pause(&opts.positional_case()?)?,
        "study-resume" => study::state::resume(&opts.positional_case()?)?,
        "study-cancel" => study::state::request_cancel(&opts.positional_case()?)?,
        "study-finalize-cancel" => {
            study::runner::finalize_cancel(
                &opts.positional_case()?,
                opts.need_str("--pid")?
                    .parse()
                    .context("--pid must be an integer")?,
            )?;
        }
        "study-finalize-idle-cancel" => {
            study::runner::finalize_idle_cancel(&opts.positional_case()?)?;
        }
        "study-retry" => cmd_study_retry(
            &opts.positional_case()?,
            opts.get("--include-review").is_some(),
        )?,
        "study-save-version" => println!(
            "{}",
            serde_json::to_string(&study::runner::save_version(
                &opts.positional_case()?,
                &opts.get("--member").unwrap_or_else(|| "best".into()),
                opts
            )?)?
        ),
        "study-apply" => cmd_study_apply(
            &opts.positional_case()?,
            &opts.need_str("--member")?,
            &opts.need("--out")?,
            opts.get("--name"),
        )?,
        "study-apply-preview" => {
            cmd_study_apply_preview(&opts.positional_case()?, &opts.need_str("--member")?)?
        }
        "all" => {
            let case = cmd_new(opts)?;
            cmd_run(
                &case,
                &opts.need("--kernel")?,
                opts.get("--stream").is_some(),
                // `all` 刚造完算例，三段都没跑过 —— 指纹本来就是空的，
                // 这里传 false 与 true 等价，写 false 以免暗示它会跳过什么。
                false,
                None,
                opts.count("--ranks", 1)? as usize,
                requested_preprocessors(opts.get("--preprocessors").as_deref())?,
                requested_engine(opts.get("--engine").as_deref())?,
                opts.get("--highres-params").as_deref().map(Path::new),
                opts.get("--soil-hyper-albedo-dir")
                    .as_deref()
                    .map(Path::new),
                record_input_fingerprints(opts, &case)?,
            )?;
            match opts.get("--obs") {
                Some(obs) => cmd_metrics(MetricsRequest {
                    case: &case,
                    obs_path: Path::new(&obs),
                    spinup: opts.spinup()?,
                    json: false,
                    corrected: false,
                    summary_only: false,
                    pair_vars: Vec::new(),
                    pair_max_points: None,
                    from: None,
                    to: None,
                    point: None,
                    obs_label_position: None,
                    history_frequency: None,
                    min_coverage: DEFAULT_MIN_COVERAGE,
                })?,
                None => println!("no --obs given; skipping the metrics table"),
            }
        }
        "observation-table-probe" => {
            let result = observation_table::probe(
                &opts.positional_at(0, "an observation CSV/TXT file")?,
                opts.get("--json").is_some() && opts.enabled("--columns-only")?,
            )?;
            if opts.get("--json").is_some() {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else {
                println!("{} row(s), {} site(s)", result.rows, result.sites.len());
            }
        }
        "observation-table-convert" => {
            let opts2 = observation_convert_options(opts)?;
            let overwrite = matches!(opts.get("--overwrite").as_deref(), Some("1"));
            let src = opts.positional_at(0, "an observation CSV/TXT file")?;
            let dst = opts.positional_at(1, "an Observation destination directory")?;
            let result = if overwrite {
                observation_table::convert_checked(&src, &dst, &opts2, true)?
            } else {
                // 默认调用保留原有函数，已有产物由 convert 内部的 false 分支拒绝。
                observation_table::convert(&src, &dst, &opts2)?
            };
            if opts.get("--json").is_some() {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else {
                for site in result {
                    println!(
                        "{}: {} row(s) -> {}",
                        site.site,
                        site.rows,
                        site.path.display()
                    );
                }
            }
        }
        "forcing-probe" => {
            cmd_forcing_probe(
                &opts.positional_at(0, "a forcing file")?,
                opts.get("--json").is_some(),
            )?;
        }
        "forcing-table-probe" => {
            cmd_forcing_table_probe(
                &opts.positional_at(0, "a CSV/TXT forcing file")?,
                opts.get("--json").is_some(),
                opts.enabled("--preview")?,
            )?;
        }
        "forcing-table-convert" => {
            cmd_forcing_table_convert(
                &opts.positional_at(0, "a CSV/TXT forcing file")?,
                &opts.positional_at(1, "a forcing destination directory")?,
                opts,
                humidity_fallback,
            )?;
        }
        "netcdf-probe" => {
            cmd_netcdf_probe(
                &opts.positional_at(0, "a NetCDF file")?,
                opts.get("--json").is_some(),
            )?;
        }
        "mesh-new" => cmd_mesh_new(opts)?,
        "spatial-preflight" => cmd_spatial_preflight(opts)?,
        "spatial-new" => {
            let case = cmd_spatial_new(opts)?;
            println!("case ready: {}", case.display());
        }
        "forcing-convert" | "forcing-stage" => {
            cmd_forcing_convert(
                &opts.positional_at(0, "a source forcing file")?,
                &opts.positional_at(1, "a destination file")?,
                opts,
                cmd == "forcing-stage",
                humidity_fallback,
            )?;
        }
        "station-gap-preview" => {
            gap_preview::show(
                &opts.positional_at(0, "a repaired forcing file")?,
                &opts.need_str("--variable")?,
                opts.get("--focus").map(|v| v.parse()).transpose()?,
            )?;
        }
        "forcing-gap-probe" => {
            let src = opts.positional_at(0, "a source forcing file")?;
            let plan = forcing_repair_plan(&src, opts)?;
            let summary = colm_forcing::diagnose_file(&src, &plan)?;
            print_repair_summary(&summary, opts.get("--json").is_some())?;
        }
        "forcing-repair" => {
            let src = opts.positional_at(0, "a source forcing file")?;
            let dst = opts.positional_at(1, "a repaired destination file")?;
            let plan = forcing_repair_plan(&src, opts)?;
            let summary = colm_forcing::gapfill::repair_file_with_external(
                &src,
                &dst,
                &plan,
                &opts.external_slots()?,
            )?;
            if opts.get("--json").is_some() {
                print_repair_summary(&summary, true)?;
            } else {
                println!("wrote {}", dst.display());
                print_repair_summary(&summary, false)?;
            }
        }
        "era5land-download" => {
            cmd_era5land_download(
                &opts.positional_at(0, "an ERA5-Land destination directory")?,
                opts.need_f64("--lat")?,
                opts.need_f64("--lon")?,
                &opts.need_str("--start")?,
                &opts.need_str("--end")?,
            )?;
        }
        other => {
            bail!("unknown command: {other}\n{USAGE}");
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- 参数

fn observation_convert_options(opts: &Opts) -> Result<observation_table::ConvertOptions> {
    let variables = opts
        .get_all("--variable")
        .into_iter()
        .map(|spec| {
            let (name, rest) = spec
                .split_once('=')
                .with_context(|| format!("--variable {spec:?} must be VAR=column[:qc_column]"))?;
            let (column, qc_column) = rest
                .split_once(':')
                .map(|(a, b)| (a.to_string(), Some(b.to_string())))
                .unwrap_or_else(|| (rest.to_string(), None));
            Ok(observation_table::VariableChoice {
                name: name.to_string(),
                column,
                qc_column,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(observation_table::ConvertOptions {
        flux_gapfill: opts.enabled("--flux-gapfill")?,
        utc_offset: opts
            .get("--utc-offset")
            .map(|s| s.parse::<f64>())
            .transpose()
            .context("--utc-offset must be a number")?,
        utc_offset_column: opts.get("--offset-column"),
        time_column: opts.need_str("--time-column")?,
        site_column: opts.get("--site-column"),
        site_name: opts.get("--site-name"),
        variables,
    })
}

fn command_arguments(args: impl IntoIterator<Item = std::ffi::OsString>) -> Result<Vec<String>> {
    args.into_iter()
        .enumerate()
        .map(|(index, argument)| {
            argument
                .into_string()
                .map_err(|_| anyhow::anyhow!("command argument {} is not valid UTF-8", index + 1))
        })
        .collect()
}

struct Opts {
    flags: Vec<(String, String)>,
    positional: Vec<String>,
}

impl Opts {
    fn parse(args: &[String]) -> Result<Opts> {
        let (mut flags, mut positional) = (Vec::new(), Vec::new());
        let mut i = 0;
        while i < args.len() {
            if args[i] == "--" {
                positional.extend_from_slice(&args[i + 1..]);
                break;
            }
            // 自由文本还支持 `--note=--example`：文本以 `--` 开头且后面还有参数时，这是无歧义写法。
            // 常用布尔开关也支持 `--flag=val`。
            if let Some((name, value)) = args[i]
                .strip_prefix("--")
                .and_then(|rest| rest.split_once('='))
                .filter(|(name, _)| {
                    matches!(
                        *name,
                        "note"
                            | "humidity-fallback"
                            | "directive"
                            | "offline"
                            | "dry-run"
                            | "json"
                            | "no-path-check"
                            | "submit-remote"
                    )
                })
            {
                flags.push((format!("--{name}"), value.to_owned()));
                i += 1;
                continue;
            }
            if let Some(name) = args[i].strip_prefix("--") {
                // `--offline`, `--dry-run`, `--no-path-check`, `--submit-remote`, and `--json`
                // accept bare boolean forms as well as explicit values (`--flag 1` or `--flag=1`).
                // For `--json`, only treat it as bare when followed by EOF or another `--flag`
                // so commands taking `--json '{...}'` keep working unchanged.
                let next = args.get(i + 1);
                let is_bool_lit = |v: &str| {
                    matches!(
                        v.trim().to_ascii_lowercase().as_str(),
                        "0" | "1" | "true" | "false" | "yes" | "no"
                    )
                };
                let bare_bool = (name == "json"
                    && next.is_none_or(|value| value.starts_with("--")))
                    || (matches!(
                        name,
                        "offline" | "dry-run" | "no-path-check" | "submit-remote"
                    ) && next
                        .is_none_or(|value| value.starts_with("--") || !is_bool_lit(value)));
                if bare_bool {
                    flags.push((format!("--{name}"), "1".to_owned()));
                    i += 1;
                } else {
                    // 自由文本（提交说明、工作区目的等）可以合法地以 `--` 开头。directive 保留旧行为
                    // （调度器指令常连写）；note 只在它是最后一个参数时接受空格形式，否则报错并建议
                    // `--note=TEXT`——避免 `--note --rev main` 把 --rev 吞成说明（复核 C F1）。
                    let v = match next {
                        Some(value) if value.starts_with("--") && name == "note" => {
                            (i + 2 == args.len()).then_some(value)
                        }
                        Some(value) if !value.starts_with("--") || name == "directive" => {
                            Some(value)
                        }
                        _ => None,
                    }
                    .with_context(|| {
                        if name == "note" {
                            "--note needs a value (use --note=TEXT when the text begins with --)"
                                .to_string()
                        } else {
                            format!("--{name} needs a value")
                        }
                    })?;
                    flags.push((format!("--{name}"), v.clone()));
                    i += 2;
                }
            } else {
                positional.push(args[i].clone());
                i += 1;
            }
        }
        Ok(Opts { flags, positional })
    }

    fn get(&self, name: &str) -> Option<String> {
        self.flags
            .iter()
            .rev()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
    }

    /// 同一个 flag 出现多次时的全部值，按出现顺序。`forcing-convert` 的
    /// `--slot` 每个槽位一条，`get` 只会拿到第一条。
    fn get_all(&self, name: &str) -> Vec<String> {
        self.flags
            .iter()
            .filter(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
            .collect()
    }

    fn enabled(&self, name: &str) -> Result<bool> {
        match self.get(name).as_deref() {
            Some("1" | "true") => Ok(true),
            None | Some("0" | "false") => Ok(false),
            _ => bail!("{name} expects 1 or 0"),
        }
    }

    fn humidity_fallback(&self, cmd: &str) -> Result<Option<(&str, &str)>> {
        let mut specs = self
            .flags
            .iter()
            .filter(|(key, _)| key == "--humidity-fallback");
        let Some((_, spec)) = specs.next() else {
            return Ok(None);
        };
        ensure!(
            matches!(cmd, "forcing-table-convert" | "forcing-stage"),
            "--humidity-fallback is only valid for forcing-table-convert and forcing-stage"
        );
        ensure!(
            specs.next().is_none(),
            "--humidity-fallback may only be specified once"
        );
        if cmd == "forcing-stage" && spec == "off" {
            return Ok(None);
        }
        let (name, unit) = spec
            .split_once(':')
            .context("--humidity-fallback expects NAME:UNIT")?;
        ensure!(
            !name.starts_with("--")
                && [name, unit]
                    .iter()
                    .all(|s| !s.trim().is_empty() && !s.contains([':', '+'])),
            "--humidity-fallback expects a single non-empty NAME:UNIT"
        );
        Ok(Some((name, unit)))
    }

    fn external_slots(&self) -> Result<Vec<usize>> {
        self.get_all("--external-slot")
            .iter()
            .map(|slot| {
                slot.parse()
                    .context("--external-slot expects a forcing slot number")
            })
            .collect()
    }

    fn need(&self, name: &str) -> Result<PathBuf> {
        match self.get(name) {
            Some(v) => Ok(PathBuf::from(v)),
            None => bail!("{name} is required\n{USAGE}"),
        }
    }

    fn need_str(&self, name: &str) -> Result<String> {
        match self.get(name) {
            Some(v) => Ok(v),
            None => bail!("{name} is required\n{USAGE}"),
        }
    }

    fn positional_case(&self) -> Result<PathBuf> {
        match self.positional.first() {
            Some(p) => {
                let case = PathBuf::from(p);
                model_version::restore_execution_path(&case)?;
                Ok(case)
            }
            None => bail!("a case directory is required\n{USAGE}"),
        }
    }

    /// 第 `i` 个位置参数（0-based）。`what` 是找不到时该说它是什么——
    /// `forcing-probe`/`forcing-convert` 的位置参数是文件而不是算例目录，
    /// `positional_case` 那句「a case directory is required」在这里会说错话。
    fn positional_at(&self, i: usize, what: &str) -> Result<PathBuf> {
        match self.positional.get(i) {
            Some(p) => Ok(PathBuf::from(p)),
            None => bail!("{what} is required\n{USAGE}"),
        }
    }

    /// 一个带默认值的非负整数选项。
    ///
    /// 与 [`Opts::spinup`] 不同：那个的默认值 0 有语义（不剔除），
    /// 这个的默认值由调用方给 —— 预热的两项默认都不是 0。
    fn count(&self, name: &str, default: u32) -> Result<u32> {
        match self.get(name) {
            None => Ok(default),
            Some(v) => v
                .parse()
                .with_context(|| format!("{name} {v:?} is not a count")),
        }
    }

    /// 剔除的 spin-up 记录条数。design.md 两个窗口用的值不同
    /// （冬季 8 小时、湿季 4 天），所以它是参数不是常数。
    fn spinup(&self) -> Result<usize> {
        match self.get("--spinup") {
            None => Ok(0),
            Some(v) => v
                .parse()
                .with_context(|| format!("--spinup {v:?} is not a count")),
        }
    }

    /// 一个必需的浮点数选项——`site-new` 的 `--lon`/`--lat`。
    fn need_f64(&self, name: &str) -> Result<f64> {
        let v = self.need_str(name)?;
        v.parse()
            .with_context(|| format!("{name} {v:?} is not a number"))
    }

    /// 一个可选的整数选项——`site-new` 的 `--landtype`。不给就是
    /// `None`，不猜一个默认值：`site::skeleton` 对「没给地类」与
    /// 「给了某个地类」是两条不同的路径，猜一个会把用户没说的话说死。
    fn get_i32(&self, name: &str) -> Result<Option<i32>> {
        match self.get(name) {
            None => Ok(None),
            Some(v) => v
                .parse()
                .map(Some)
                .with_context(|| format!("{name} {v:?} is not an integer")),
        }
    }
}

fn validated_case_name(name: String) -> Result<String> {
    colm_case::validate_case_name(&name)?;
    Ok(name)
}

fn normalize_output_dir(case_nml: &Path, raw: &str) -> PathBuf {
    let trimmed = raw.trim_end_matches(['/', '\\']);
    let raw = if trimmed.is_empty() || Path::new(raw).parent().is_none() {
        raw
    } else {
        trimmed
    };
    let path = Path::new(raw);
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        case_nml
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(path)
    };
    for ancestor in joined.ancestors() {
        if let Ok(canonical) = ancestor.canonicalize() {
            // Resolve execution symlinks and Windows short names before `out` exists.
            let suffix = joined.strip_prefix(ancestor).expect("ancestor is a prefix");
            return normalize_path_components(&canonical.join(suffix));
        }
    }
    normalize_path_components(&joined)
}

fn normalize_path_components(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            // The case root may be canonicalized before its output directory exists.
            #[cfg(windows)]
            std::path::Component::Prefix(prefix) => match prefix.kind() {
                std::path::Prefix::VerbatimDisk(drive) => {
                    out.push(format!("{}:", char::from(drive)));
                }
                std::path::Prefix::VerbatimUNC(server, share) => {
                    let mut unc = std::ffi::OsString::from(r"\\");
                    unc.push(server);
                    unc.push(r"\");
                    unc.push(share);
                    out.push(unc);
                }
                _ => out.push(prefix.as_os_str()),
            },
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => out.push(".."),
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn ensure_cli_output_dir(case_nml: &Path, expected: &Path) -> Result<()> {
    let text = std::fs::read_to_string(case_nml)
        .with_context(|| format!("cannot read {}", case_nml.display()))?;
    let doc = colm_namelist::parse(&text)
        .with_context(|| format!("cannot parse {}", case_nml.display()))?;
    let Some(colm_namelist::Value::Str(raw)) = doc.get("DEF_dir_output") else {
        return Ok(());
    };
    let actual = normalize_output_dir(case_nml, raw);
    let expected = normalize_output_dir(case_nml, &expected.to_string_lossy());
    if actual != expected {
        bail!(
            "DEF_dir_output {} does not match CLI-managed output directory {}; custom output directories are not supported by colm-cli run",
            actual.display(),
            expected.display()
        );
    }
    Ok(())
}

// ------------------------------------------------------------- site-new

// Build beside the destination so publication stays on one filesystem. The default
// hard-link publication refuses a competing creator without truncating its file.
fn publish_site_product<T>(
    out: &Path,
    overwrite: bool,
    build: impl FnOnce(&Path) -> Result<T>,
) -> Result<T> {
    if !overwrite && out.symlink_metadata().is_ok() {
        anyhow::bail!("产物已存在，未覆盖：{}", out.display());
    }
    let parent = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent)?;
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    let staging = parent.join(format!(".site-new-{}-{nonce}", std::process::id()));
    std::fs::create_dir(&staging)?;
    let product = staging.join("site.nc");
    let result = (|| {
        let value = build(&product)?;
        if overwrite {
            std::fs::rename(&product, out)?;
        } else {
            install_site_output_no_clobber(&product, out)?;
        }
        Ok(value)
    })();
    let _ = std::fs::remove_dir_all(staging);
    result
}

/// 发布锁约束不了外部写入者，禁止覆盖模式必须使用原子的硬链接发布。
fn install_site_output_no_clobber(staged: &Path, out: &Path) -> Result<()> {
    install_site_output_with_link(staged, out, |source, destination| {
        std::fs::hard_link(source, destination)
    })
}

fn install_site_output_with_link(
    staged: &Path,
    out: &Path,
    link: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
) -> Result<()> {
    use std::io::ErrorKind;
    match link(staged, out) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {
            anyhow::bail!("产物已存在，未覆盖：{}", out.display())
        }
        Err(error) => Err(error).with_context(|| {
            format!(
                "无法安全发布 {}，未覆盖目标文件；请使用支持硬链接的文件系统，或明确授权覆盖 / Cannot publish without risking an overwrite at {}; choose a filesystem supporting hard links or explicitly authorize overwrite",
                out.display(), out.display()
            )
        }),
    }
}

/// `colm-cli site-new`：从站点身份与经纬度建立标准命名的 site.nc。
///
/// 两步拼起来：[`colm_srfdata::site::skeleton_with_mode`] 写出只有经纬度
/// （可选地类）的最小文件，[`colm_srfdata::site::fill`] 按“站点自有 > 栅格 >
/// 模块默认”补齐 12 个结构字段。Urban 站再复用 `prepare_urban`
/// 补上内置 Urban-PLUMBER 表已有的土壤、LCZ 与树冠数据。
///
/// **结构完整不等于运行完整。** 随后的模式感知审计还会检查地类、LAI/SAI、
/// PFT/PC/城市专属数组与 24 项土壤水热变量，并明确返回 self-contained、
/// 依赖 rawdata 或 blocked。经纬度绝不能被用来编造这些科学输入。
fn cmd_site_new(o: &Opts) -> Result<PathBuf> {
    let out = o.need("--out")?;
    let lon = o.need_f64("--lon")?;
    let lat = o.need_f64("--lat")?;
    let landtype = o.get_i32("--landtype")?;
    let rawdata = o.get("--rawdata");
    let mode = parse_site_mode(o.get("--mode").as_deref())?;
    let crop = o.get("--crop").is_some();

    let (r, audit) = publish_site_product(
        &out,
        o.get("--overwrite").as_deref() == Some("1"),
        |product| {
            // skeleton 与 fill 之间的中间文件：用户不该知道它存在过。
            let skel = product.with_extension(format!("site-new-input-{}.nc", std::process::id()));
            let kind = if mode == colm_srfdata::site::SiteMode::Urban {
                colm_srfdata::site::SiteKind::Urban
            } else {
                colm_srfdata::site::SiteKind::Natural
            };
            colm_srfdata::site::skeleton_with_mode(&skel, lon, lat, landtype, kind, mode, crop)?;
            let generic = if mode == colm_srfdata::site::SiteMode::Urban {
                product.with_extension(format!("site-new-{}.nc", std::process::id()))
            } else {
                product.to_path_buf()
            };
            let filled =
                colm_srfdata::site::fill(&skel, &generic, rawdata.as_deref().map(Path::new), None);
            let _ = std::fs::remove_file(&skel);
            let mut r = filled?;
            if mode == colm_srfdata::site::SiteMode::Urban {
                let prepared = colm_srfdata::site::prepare_urban(&generic, product);
                let _ = std::fs::remove_file(&generic);
                let prepared = prepared?;
                r.from_lookup.extend(prepared.soil_vars);
                r.from_lookup.extend(prepared.extra_vars);
                r.from_lookup.sort();
                r.from_lookup.dedup();
            }
            let audit =
                colm_srfdata::site::audit(product, mode, rawdata.as_deref().map(Path::new), crop)?;

            Ok((r, audit))
        },
    )?;

    // 人读输出仍单独说明 IGBP 冠层高度是否来自 CoLM 查表；完整运行缺项只由
    // `site::audit` 生成，不能在 CLI 再维护第二张会漂移的变量表。
    let canopy_height_ready = r.from_lookup.iter().any(|n| n == "canopy_height");

    // `--json 1` 给界面用：三个来源列表要能逐字段摆出来，而人读的那几行
    // 是拼给终端的。**别让界面去解析人读的文本** —— 那是 `scan` 与
    // `metrics` 早就立下的做法（两边各写各的结构体，靠一条拿真输出跑的
    // 测试盯着字段不脱钩）。
    if o.get("--json").is_some() {
        let j = serde_json::json!({
            "path": out.display().to_string(),
            "texture": r.texture,
            "texture_name": r.texture_name,
            "bvic": r.bvic,
            "sand_silt_clay": [r.fine_earth.0, r.fine_earth.1, r.fine_earth.2],
            // 地类没给就没写 —— 界面上要说清楚这不是遗漏，是有意的。
            "landtype": landtype,
            "from_site": r.from_site,
            "from_raster": r.from_raster,
            "from_default": r.from_default,
            "from_lookup": r.from_lookup,
            "warnings": r.warnings,
            // 这份 site.nc 还需要哪些外部数据 mksrfdata 才能跑完 ——
            // 见上面 `needs_external` 的注释。界面要把这个显示出来。
            "needs_external": audit.needs_external,
            "site_kind": audit.kind.as_str(),
            "mode": audit.mode.as_str(),
            "readiness": audit.readiness.as_str(),
            "self_contained": audit.self_contained(),
        });
        println!("{}", serde_json::to_string_pretty(&j)?);
        return Ok(out);
    }

    println!(
        "soil texture: {} ({}), BVIC {} from sand {:.2}% / silt {:.2}% / clay {:.2}%",
        r.texture, r.texture_name, r.bvic, r.fine_earth.0, r.fine_earth.1, r.fine_earth.2
    );
    if landtype.is_none() {
        println!(
            "note: no --landtype given; IGBP_classification is not written, so CoLM falls \
             back on its own, and canopy height can't be looked up either (CoLM's IGBP \
             lookup table is indexed by land type) -- mksrfdata will need \
             <rawdata>/plant_15s/ for both canopy height and monthly LAI/SAI \
             (LAI_monthly/SAI_monthly), which this crate never supplies"
        );
    } else if canopy_height_ready {
        println!(
            "note: canopy height filled from CoLM's IGBP lookup table \
             (MOD_Const_LC.F90 htop0_igbp); monthly LAI (LAI_monthly/SAI_monthly) still \
             has to come from --rawdata's plant_15s/ or be present in the site file -- \
             mksrfdata will not finish without it"
        );
    }
    if !r.from_site.is_empty() {
        println!("from site   : {}", r.from_site.join(", "));
    }
    if !r.from_raster.is_empty() {
        println!("from raster : {}", r.from_raster.join(", "));
    }
    if !r.from_default.is_empty() {
        println!(
            "from default: {}  <-- nominal values, not measured at this site",
            r.from_default.join(", ")
        );
    }
    if !r.from_lookup.is_empty() {
        println!(
            "from lookup : {}  <-- evidence-backed CoLM tables, not measured at this site",
            r.from_lookup.join(", ")
        );
    }
    println!("wrote {}", out.display());
    println!(
        "readiness: {} (mode {}, kind {})",
        audit.readiness.as_str(),
        audit.mode.as_str(),
        audit.kind.as_str()
    );
    if !audit.needs_external.is_empty() {
        println!("external data: {}", audit.needs_external.join(", "));
    }
    Ok(out)
}

fn parse_site_mode(value: Option<&str>) -> Result<colm_srfdata::site::SiteMode> {
    use colm_srfdata::site::SiteMode;
    match value.unwrap_or("igbp").to_ascii_lowercase().as_str() {
        "igbp" => Ok(SiteMode::Igbp),
        "usgs" => Ok(SiteMode::Usgs),
        "pft" => Ok(SiteMode::Pft),
        "pc" => Ok(SiteMode::Pc),
        "urban" | "urban-igbp" | "urban-usgs" | "urban-pft" | "urban-pc" => {
            Ok(SiteMode::Urban)
        }
        other => bail!(
            "unsupported --mode {other:?}; use igbp, usgs, pft, pc, urban, urban-igbp, urban-usgs, urban-pft, or urban-pc"
        ),
    }
}

#[derive(Clone, Copy)]
struct NewMode {
    site: colm_srfdata::site::SiteMode,
    subgrid: Subgrid,
    urban_landtype: Option<i32>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Subgrid {
    Lct,
    Pft,
    Pc,
}

fn parse_new_mode(value: Option<&str>) -> Result<NewMode> {
    use colm_case::build::{URBAN_LANDTYPE_IGBP, URBAN_LANDTYPE_USGS};
    use colm_srfdata::site::SiteMode;
    Ok(match value.unwrap_or("igbp").to_ascii_lowercase().as_str() {
        "igbp" => NewMode {
            site: SiteMode::Igbp,
            subgrid: Subgrid::Lct,
            urban_landtype: None,
        },
        "usgs" => NewMode {
            site: SiteMode::Usgs,
            subgrid: Subgrid::Lct,
            urban_landtype: None,
        },
        "pft" => NewMode {
            site: SiteMode::Pft,
            subgrid: Subgrid::Pft,
            urban_landtype: None,
        },
        "pc" => NewMode {
            site: SiteMode::Pc,
            subgrid: Subgrid::Pc,
            urban_landtype: None,
        },
        "urban" | "urban-igbp" => NewMode {
            site: SiteMode::Urban,
            subgrid: Subgrid::Lct,
            urban_landtype: Some(URBAN_LANDTYPE_IGBP),
        },
        "urban-usgs" => NewMode {
            site: SiteMode::Urban,
            subgrid: Subgrid::Lct,
            urban_landtype: Some(URBAN_LANDTYPE_USGS),
        },
        "urban-pft" => NewMode {
            site: SiteMode::Urban,
            subgrid: Subgrid::Pft,
            urban_landtype: Some(URBAN_LANDTYPE_IGBP),
        },
        "urban-pc" => NewMode {
            site: SiteMode::Urban,
            subgrid: Subgrid::Pc,
            urban_landtype: Some(URBAN_LANDTYPE_IGBP),
        },
        other => bail!(
            "unsupported --mode {other:?}; use igbp, usgs, pft, pc, urban, urban-igbp, urban-usgs, urban-pft, or urban-pc"
        ),
    })
}

// ---------------------------------------------------------------- new

/// 从 `Sitedata/<X>_site.nc` 推出 `Forcing/<X>_Met.nc`。
///
/// 实测 PLUMBER2 的三个目录用同一个词干，只差后缀
/// （`_site.nc` / `_Met.nc` / `_Flux.nc`），所以用户只需要给一个文件。
/// 两套站点数据集的命名约定。各自的三个目录共用一个词干，只差后缀。
///
/// | | 站点 | 强迫场 | 观测 |
/// |---|---|---|---|
/// | PLUMBER2 | `<X>_site.nc` | `<X>_Met.nc` | `<X>_Flux.nc` |
/// | Urban-PLUMBER | `<X>_site_v1.nc` | `<X>_metforcing_v1.nc` | `<X>_clean_observations_v1.nc` |
///
/// 注意这些是**读取**约定：GUI/命令行的转换器（`observation-table-convert`）只产生
/// PLUMBER2 布局的 `<X>_Flux.nc`（GUI 审查 F-D-06）；Urban 命名只用于识别已按该布局
/// 准备好的数据，不会由本仓库的转换命令自动生成。
const LAYOUTS: [(&str, &str, &str); 2] = [
    ("_site.nc", "_Met.nc", "_Flux.nc"),
    (
        "_site_v1.nc",
        "_metforcing_v1.nc",
        "_clean_observations_v1.nc",
    ),
];

/// 站点文件旁边的强迫场（`which = 0`）或观测（`which = 1`）文件。
///
/// 两套约定都试 —— 用户只给一个站点文件路径，其余两个推得出来。
fn sibling(site: &Path, dir: &str, which: usize) -> Option<PathBuf> {
    companion_name(site, which).and_then(|name| {
        let p = site.parent()?.parent()?.join(dir).join(name);
        p.exists().then_some(p)
    })
}

/// 按数据集命名约定，从站点文件名得到配套的强迫场或观测文件名。
fn companion_name(site: &Path, which: usize) -> Option<String> {
    let name = site.file_name()?.to_str()?;
    for (site_suffix, met, flux) in LAYOUTS {
        let Some(stem) = name.strip_suffix(site_suffix) else {
            continue;
        };
        return Some(format!("{stem}{}", if which == 0 { met } else { flux }));
    }
    None
}

/// 扫描时显式选择的强迫场目录优先；不给才使用 Sitedata 的兄弟目录。
fn forcing_for(site: &Path, forcing_dir: Option<&Path>) -> Option<PathBuf> {
    match forcing_dir {
        Some(dir) => companion_name(site, 0)
            .map(|name| dir.join(name))
            .filter(|path| path.is_file()),
        None => sibling(site, "Forcing", 0),
    }
}

/// 强迫场文件：显式给了就用它，没给才按命名约定推。
///
/// **显式优于约定。** `LAYOUTS` 那两套（`_Met.nc` / `_metforcing_v1.nc`）
/// 是 PLUMBER2 与 Urban-PLUMBER 的**内部约定** —— 对内置数据集是合理的
/// 默认，但拿自己数据的人没有理由把文件命名成那样。
///
/// 更要紧的是：不给显式路径时 `sibling()` 会推出**原始**强迫场并静默
/// 用它。用户在前处理页转换过一份（合并了降雪、补了观测高度），
/// 建算例时却跑的是原始文件 —— 不报错，模型跑得完，曲线照样是曲线。
///
/// 显式路径不存在时**报错并点名它**，不回落到约定：用户明确指了一个
/// 文件，悄悄换成别的比直接失败糟得多。
fn resolve_met(explicit: Option<&str>, site: &Path) -> Result<PathBuf> {
    if let Some(p) = explicit {
        let p = PathBuf::from(p);
        if !p.exists() {
            bail!("--met {} does not exist", p.display());
        }
        return colm_kernel::manifest::absolute(&p)
            .with_context(|| format!("cannot resolve --met {}", p.display()));
    }
    sibling(site, "Forcing", 0).with_context(|| {
        format!(
            "cannot find the forcing file next to {}; expected ../Forcing/<stem>_Met.nc \
             (or pass --met <path> to name it directly)",
            site.display()
        )
    })
}

fn complete_forcing_heights(
    summary: &mut colm_forcing::MetSummary,
    site: &Path,
    met: &Path,
) -> Result<()> {
    if valid_height(summary.height_v)
        && valid_height(summary.height_t)
        && valid_height(summary.height_q)
    {
        return Ok(());
    }

    let companion = forcing_height_nml(site, met);
    if let Some(path) = companion.as_ref().filter(|path| path.is_file()) {
        let doc = colm_namelist::parse(&std::fs::read_to_string(path)?)
            .with_context(|| format!("cannot parse {}", path.display()))?;
        if !valid_height(summary.height_v) {
            summary.height_v = nml_height(&doc, "DEF_forcing%HEIGHT_V").unwrap_or(summary.height_v);
        }
        if !valid_height(summary.height_t) {
            summary.height_t = nml_height(&doc, "DEF_forcing%HEIGHT_T").unwrap_or(summary.height_t);
        }
        if !valid_height(summary.height_q) {
            summary.height_q = nml_height(&doc, "DEF_forcing%HEIGHT_Q").unwrap_or(summary.height_q);
        }
    }

    let missing = [
        ("HEIGHT_V", summary.height_v),
        ("HEIGHT_T", summary.height_t),
        ("HEIGHT_Q", summary.height_q),
    ]
    .into_iter()
    .filter_map(|(name, value)| (!valid_height(value)).then_some(name))
    .collect::<Vec<_>>();
    if missing.is_empty() {
        Ok(())
    } else {
        bail!(
            "{} lacks finite positive forcing observation height(s): {}; expected them as reference_height_v/t/q in the NetCDF file or as DEF_forcing%HEIGHT_V/T/Q in {}",
            met.display(),
            missing.join(", "),
            companion
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "../Forcingnml/<site>.nml".to_string())
        )
    }
}

fn valid_height(value: f64) -> bool {
    value.is_finite() && value > 0.0
}

fn nml_height(doc: &colm_namelist::Document, field: &str) -> Option<f64> {
    doc.get(field)
        .and_then(colm_namelist::Value::as_f64)
        .filter(|v| valid_height(*v))
}

fn forcing_height_nml(site: &Path, met: &Path) -> Option<PathBuf> {
    let stem = site.file_name()?.to_str().and_then(|name| {
        LAYOUTS
            .iter()
            .find_map(|(suffix, _, _)| name.strip_suffix(suffix))
    })?;
    let short = stem.split('_').next().unwrap_or(stem);
    Some(
        met.parent()?
            .parent()?
            .join("Forcingnml")
            .join(format!("{short}.nml")),
    )
}

/// 一个站点在界面上要显示的一切。
///
/// **一次把该读的都读了。** 界面要经纬度、地类、时间范围与步长，
/// 而这些分散在两个文件里；分两次扫等于把 90 个站点的文件各打开两遍。
#[derive(serde::Serialize)]
struct SiteInfo {
    /// 站点代号，词干第一段（`AT-Neu_2002-2012_..._site.nc` -> `AT-Neu`）
    name: String,
    site_file: String,
    /// 找不到就是 `None` —— 界面据此把「运行」置灰并说明原因，
    /// 而不是等用户点下去才报错。
    met_file: Option<String>,
    /// 观测文件。没有就不能自动评估，这一条决定评估按钮的死活。
    obs_file: Option<String>,
    /// 城市形状：站点文件不带 `IGBP_classification`。预抽表盖住的 21 个
    /// Urban-PLUMBER 站不需要 `--rawdata`/`--runtime`；表外的城市站点仍然
    /// 要 `--rawdata`。界面据此决定问不问。
    urban: bool,
    /// 用户明确创建的 CROP 站点，或带 croptyp/pctcrop 的 IGBP 农田站点。
    crop: bool,
    lon: f64,
    lat: f64,
    landtype: Option<i32>,
    /// 以下三项要打开强迫场文件。`--quick` 时全为 `None`。
    start: Option<String>,
    end: Option<String>,
    step_seconds: Option<f64>,
    /// 读这个站点时出的问题，原样带出去。**不让一个坏文件毁掉整次扫描** ——
    /// 90 个站点里有一个读不了，其余 89 个仍然要列出来。
    problem: Option<String>,
}

fn cmd_scan(dir: &Path, forcing_dir: Option<&Path>, out: Option<&str>, quick: bool) -> Result<()> {
    let mut sites: Vec<SiteInfo> = Vec::new();
    let rd = std::fs::read_dir(dir).with_context(|| format!("cannot read {}", dir.display()))?;
    let mut files: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    files.sort(); // 顺序稳定：界面上的列表不该每次刷新都换一个次序

    for p in files {
        let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        // 跳过隐藏文件。macOS 在外置卷上给每个文件配一个 `._<名字>` 的 AppleDouble
        // 边车，而它的**后缀与真文件完全相同**（`._AT-Neu_2002-2012_FLUXNET2015_site.nc`
        // 也以 `_site.nc` 结尾），于是下面那张后缀表把它一起收进来 —— 实测
        // `PLUMBER2_ROOT/Sitedata` 的 90 个站点被扫成 180 个，界面上每个站出现两次
        // 且其中一份读不出经纬度。按「隐藏」过滤比按 `._` 过滤更稳：`.DS_Store`
        // 之类同样不该进来，而站点文件的命名约定从不以点开头。
        if name.starts_with('.') {
            continue;
        }
        // 站点文件的判据是命名约定，与 `sibling` 用的是同一张表。
        let Some(stem) = LAYOUTS
            .iter()
            .find_map(|(suffix, _, _)| name.strip_suffix(suffix))
        else {
            continue;
        };
        let short = stem.split('_').next().unwrap_or(stem).to_string();
        let met = forcing_for(&p, forcing_dir);
        let obs = sibling(&p, "Observation", 1);

        let (mut lon, mut lat, mut landtype, mut problem) = (f64::NAN, f64::NAN, None, None);
        match colm_srfdata::site::location(&p) {
            Ok(l) => {
                lon = l.lon;
                lat = l.lat;
                landtype = l.landtype;
            }
            Err(e) => problem = Some(format!("{e:#}")),
        }

        let (mut start, mut end, mut step) = (None, None, None);
        if !quick {
            if let Some(m) = &met {
                match colm_forcing::summarize(m) {
                    Ok(s) => {
                        let e = s.end();
                        start = Some(format!(
                            "{}-{:02}-{:02}",
                            s.start.year, s.start.month, s.start.day
                        ));
                        end = Some(format!("{}-{:02}-{:02}", e.year, e.month, e.day));
                        step = Some(s.step_seconds);
                    }
                    Err(e) => problem = Some(format!("{e:#}")),
                }
            }
        }

        let crop = match colm_srfdata::site::crop_site(&p, landtype) {
            Ok(crop) => crop,
            Err(error) => {
                problem.get_or_insert_with(|| format!("{error:#}"));
                false
            }
        };

        sites.push(SiteInfo {
            name: short,
            site_file: text(&p),
            met_file: met.as_deref().map(text),
            obs_file: obs.as_deref().map(text),
            // Missing land type is not an urban marker. Generated natural files may
            // intentionally leave it unresolved for rawdata; scan and `new` share the
            // same classifier so they cannot silently disagree.
            urban: problem.is_none()
                && colm_srfdata::site::site_kind(&p)
                    .is_ok_and(|kind| kind == colm_srfdata::site::SiteKind::Urban),
            crop,
            lon,
            lat,
            landtype,
            start,
            end,
            step_seconds: step,
            problem,
        });
    }

    let json = serde_json::to_string_pretty(&sites)?;
    match out {
        Some(f) => {
            std::fs::write(f, &json).with_context(|| format!("cannot write {f}"))?;
            let with_obs = sites.iter().filter(|s| s.obs_file.is_some()).count();
            println!(
                "wrote {} site(s) to {f} ({with_obs} with observations)",
                sites.len()
            );
        }
        None => println!("{json}"),
    }
    Ok(())
}

fn cmd_new(o: &Opts) -> Result<PathBuf> {
    let out = o.need("--out")?;
    // CoLM 有 55 处不加引号的 `CALL system('mkdir -p ' // trim(dir))`，
    // 路径含空格会被 shell 拆成两个参数 —— 建出一棵影子目录树，而报出来的
    // 是 netCDF 的 `Permission denied`，指向完全错误的方向。
    // **在这里拦住，比让人对着那句报错发呆强。**
    if out.to_string_lossy().contains(' ') {
        bail!(
            "the case directory must not contain spaces: {}\n  \
             CoLM builds its output tree with unquoted shell `mkdir -p`, so a path \
             with spaces silently creates the wrong directories and later fails with \
             a misleading `Permission denied` from netCDF",
            out.display()
        );
    }
    let (spec, subgrid) = prepare_point_inputs(o, &out)?;
    let w = spec.window;
    let mut all = fields(&spec)?;
    add_subgrid_fields(&mut all, subgrid);
    if o.get("--crop").is_some() {
        add_crop_fields(&mut all);
    } else {
        add_inactive_process_fields(&mut all);
    }
    let req = required(&all);
    std::fs::write(Layout::new(&out).case_nml(), render(&req))?;
    println!(
        "case '{}': {}-{:02}-{:02} to {}-{:02}-{:02}, {} s step, {} field(s) written ({} at CoLM's defaults)",
        spec.name, w.start_year, w.start_month, w.start_day, w.end_year, w.end_month, w.end_day,
        spec.timestep_seconds as i64,
        req.len(),
        all.len() - req.len()
    );
    Ok(colm_kernel::manifest::absolute(&out)?)
}

fn prepare_point_inputs(o: &Opts, out: &Path) -> Result<(CaseSpec, Subgrid)> {
    // **站点文件的路径要先绝对化。** 强迫场文件的路径是从它推出来的，
    // 并原样写进 `forcing.nml`；而模型跑在算例目录里（`run_stage` 设了
    // `current_dir(work)`），相对路径到那里就解析不到了 ——
    // 报的还是 `<相对路径> does not exist`，看上去像文件缺失而不是路径问题。
    // 与 `Kernel::open` 和 `cmd_run` 的算例目录是同一类问题，第三次遇到。
    let site_raw = {
        let given = o.need("--site")?;
        colm_kernel::manifest::absolute(&given)
            .with_context(|| format!("cannot resolve --site {}", given.display()))?
    };
    let name = validated_case_name(o.get("--name").unwrap_or_else(|| {
        site_raw
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.split('_').next())
            .unwrap_or("case")
            .to_string()
    }))?;
    if o.get("--crop").is_some() {
        validate_default_crop_runtime(o.get("--runtime").as_deref())?;
    }
    let met = resolve_met(o.get("--met").as_deref(), &site_raw)?;

    std::fs::create_dir_all(out)?;
    // **算例目录也要绝对化。** 四个路径（含 `DEF_forcing_namelist`）是照着
    // 它拼出来写进 case.nml 的，而模型跑在算例目录里 —— 相对的 `--out`
    // 会让 `probe-case\forcing.nml` 在那里解析成 `probe-case/probe-case/...`，
    // 报的是 `No such file or directory`，看着像文件没生成。
    //
    // 先 `create_dir_all` 再解析：`canonicalize` 要求路径已经存在。
    // 这是同一类问题的第四处（前三处是内核目录、`--site`、`cmd_run` 的算例目录）。
    let out = colm_kernel::manifest::absolute(out)
        .with_context(|| format!("cannot resolve --out {}", out.display()))?;
    let layout = Layout::new(&out);
    std::fs::create_dir_all(layout.out())?;

    // 1. 补齐站点文件 —— CoLM 缺字段时会回落到几百 GB 的全球 rawdata。
    //
    // 但**只对 PLUMBER2 形状的文件做**。城市站点文件（Urban-PLUMBER）的变量集
    // 完全不同：23 个城市形态学量，没有土壤剖面也没有 `IGBP_classification`，
    // 而 CoLM 的 URBAN 路径本来就直接读原件（实测示例算例用的就是未经处理的
    // 原文件，逐字节相同）。对它做补齐既没有依据，也没有必要。
    let obs = sibling(&site_raw, "Observation", 1);
    let already_filled = colm_srfdata::site::missing_fields(&site_raw)?.is_empty();
    let kind = colm_srfdata::site::site_kind(&site_raw)?;
    let urban = kind == colm_srfdata::site::SiteKind::Urban;
    let new_mode = match o.get("--mode") {
        Some(value) => parse_new_mode(Some(&value))?,
        None if urban => parse_new_mode(Some("urban"))?,
        None => parse_new_mode(None)?,
    };
    let mode = new_mode.site;
    if urban != (mode == colm_srfdata::site::SiteMode::Urban) {
        bail!(
            "site kind {} does not match --mode {}; choose the same natural/urban mode used in the entry wizard",
            kind.as_str(),
            mode.as_str()
        );
    }
    let looks_like_plumber2 = !urban;
    // 这个城市站点在不在两张预抽表里 —— 决定 `--rawdata` 缺席时该说什么。
    if already_filled && urban {
        // `site-new --mode urban` 会先写 12 个结构占位字段（source=synthesized），
        // 但城市全流程还需要土壤、LCZ/LUCY、树 LAI/SAI 等城市专属量。
        // 不能因为“12 个结构字段齐了”就跳过 `prepare_urban`，否则这些占位值会
        // 被 CoLM 当作真实站点数据使用，且不会再读取 rawdata。`prepare_urban`
        // 只替换 synthesized 占位值，站点文件自带的真实变量仍然优先。
        let rep = colm_srfdata::site::prepare_urban(&site_raw, &layout.site_nc())?;
        println!("site: already has all 12 required fields; urban-specific inputs checked");
        if !rep.soil_vars.is_empty() {
            println!(
                "  soil: {} synthesized/absent variable(s) replaced from the built-in urban table",
                rep.soil_vars.len()
            );
        }
        if !rep.extra_vars.is_empty() {
            println!(
                "  urban: {} synthesized/absent variable(s) replaced from the built-in urban table",
                rep.extra_vars.len()
            );
        }
    } else if already_filled {
        // 已经补齐过的自然站点文件。原样拷过去，不再调用 `fill`：它的第一行就是
        // `fs::copy`，第二行会在已经存在的变量名上报 `NC_ENAMEINUSE`。
        std::fs::copy(&site_raw, layout.site_nc()).with_context(|| {
            format!(
                "cannot copy {} to {}",
                site_raw.display(),
                layout.site_nc().display()
            )
        })?;
        println!("site: already has all 12 required fields (from site-new or a prior fill); copied as-is");
    } else if looks_like_plumber2 {
        let rep = colm_srfdata::site::fill(
            &site_raw,
            &layout.site_nc(),
            o.get("--rawdata").as_deref().map(Path::new),
            obs.as_deref(),
        )?;
        println!("site: texture {} ({})", rep.texture, rep.texture_name);
        if !rep.from_default.is_empty() {
            println!(
                "  {} field(s) fell back to module defaults: {}",
                rep.from_default.len(),
                rep.from_default.join(", ")
            );
        }
    } else {
        // 城市站点文件：补高程与土壤剖面，见 `prepare_urban`。
        let rep = colm_srfdata::site::prepare_urban(&site_raw, &layout.site_nc())?;
        match rep.elevation {
            Some(h) => println!(
                "site: urban-shaped; elevation {h} m taken from ground_height so CoLM never \
                 needs the 7 GB elevation.nc"
            ),
            None => println!("site: urban-shaped; elevation left as the file has it"),
        }
        match rep.soil_site {
            Some(name) => println!(
                "  soil: {} variable(s) written from the built-in {name} profile \
                 (measured on the CoLM 2024 grid at this site) — the 122 GB soil/ rasters \
                 are not read",
                rep.soil_vars.len()
            ),
            // **不编数**：表外的站点一个土壤变量都不写，让 CoLM 回落栅格。
            None => println!(
                "  soil: this site is not in the pre-extracted table (21 Urban-PLUMBER sites); \
                 nothing written, so CoLM reads the global soil/ rasters"
            ),
        }
        match rep.extra_site {
            Some(name) => println!(
                "  urban: {} more variable(s) from the built-in {name} row (LCZ class, LUCY \
                 region, soil albedo, lake depth, topography, {} years of tree LAI/SAI) — \
                 the urban_type/ and urban_lai_500m/ tiles are not read",
                rep.extra_vars.len(),
                colm_srfdata::urban_extra::LAI_YEARS.len()
            ),
            None => println!(
                "  urban: this site is not in the pre-extracted table (21 Urban-PLUMBER sites); \
                 nothing written, so CoLM reads the LCZ, urban tree LAI, lake depth, soil \
                 albedo and topography rasters"
            ),
        }
    }

    // The 12-field fill is only the structural layer. Validate the actual
    // mksrfdata-facing contract after preparing the file, and keep every missing
    // dependency visible rather than failing minutes later inside Fortran.
    let site_audit = colm_srfdata::site::audit(
        &layout.site_nc(),
        mode,
        o.get("--rawdata").as_deref().map(Path::new),
        o.get("--crop").is_some(),
    )?;
    if site_audit.readiness == colm_srfdata::site::Readiness::Blocked {
        bail!(
            "{} is structurally valid but is not runnable in {} mode without --rawdata; missing: {}",
            site_raw.display(),
            mode.as_str(),
            site_audit.needs_external.join(", ")
        );
    }
    let urban_covered = urban && site_audit.self_contained();

    // 2. 强迫场 namelist —— 不转换数据，CoLM 直接读 PLUMBER2 的 Met 文件
    let mut summary = colm_forcing::summarize(&met)?;
    complete_forcing_heights(&mut summary, &site_raw, &met)?;
    let problems = colm_forcing::check(&summary, None);
    if !problems.is_empty() {
        for p in &problems {
            eprintln!("  {p}");
        }
        bail!("{} problem(s) with {}", problems.len(), met.display());
    }
    let met_name = met.file_name().unwrap().to_string_lossy().to_string();
    std::fs::write(
        layout.forcing_nml(),
        colm_forcing::render(&colm_forcing::ForcingSpec {
            dir: text(met.parent().unwrap()),
            file: met_name,
            met: summary.clone(),
        }),
    )?;

    // 3. 算例 namelist。窗口不给就用强迫场覆盖的完整范围。
    let start = match o.get("--start") {
        Some(s) => parse_date(&s)?,
        None => (summary.start.year, summary.start.month, summary.start.day),
    };
    let forc_start_sec =
        summary.start.hour * 3600 + summary.start.minute * 60 + summary.start.second;
    let start_sec = if start == (summary.start.year, summary.start.month, summary.start.day) {
        forc_start_sec
    } else {
        0
    };
    let e = summary.end();
    let end = match o.get("--end") {
        Some(s) => parse_date(&s)?,
        None => (e.year, e.month, e.day),
    };
    // **结束那天跑到第几秒，取决于强迫场最后一条记录落在哪。**
    // 写死 86400 时，末尾不在当天最后一步的强迫场会让 CoLM 在最后一段
    // 跑到一半时报 `Forcing does not cover simulation period!`
    // ——实测 AT-Neu 的末尾是 `2013 001 1800`。
    let forc_end_sec = e.hour * 3600 + e.minute * 60 + e.second;
    let end_sec = if end == (e.year, e.month, e.day) {
        forc_end_sec
    } else {
        86400
    };
    check_window(
        (start.0, start.1, start.2, start_sec),
        (end.0, end.1, end.2, end_sec),
        (
            summary.start.year,
            summary.start.month,
            summary.start.day,
            forc_start_sec,
        ),
        (e.year, e.month, e.day, forc_end_sec),
    )?;
    // 预热。默认重复第一年 1 遍 —— 陆面模式的土壤温湿与（开了 BGC 时的）
    // 碳库是慢变量，直接从初始场跑出来的头一段并不代表这个站点的气候态。
    //
    // **代价是输出少一年**：CoLM 的预热期是从窗口头上扣的，不是加在前面的
    // （`MOD_Hist.F90:235` 在预热期直接 RETURN）。所以周期只取一年，
    // 而不是常见的"重复整段"—— PLUMBER2 里最短的站点只有两年多。
    let spin_years = o.count("--spinup-years", 1)?;
    let spin_repeat = o.count("--spinup-repeat", 1)?;
    let mut spinup = Spinup {
        years: spin_years,
        repeat: spin_repeat,
    };
    // 预热周期盖过整个窗口时，输出会是空的 —— 而空输出与"跑失败了"在
    // 界面上长得一样。宁可不预热，也不能交出一个没有 history 的算例。
    if let Some(cutoff) =
        spinup_cutoff_at_or_after_window_end((start.0, start.1, start.2, start_sec), end, spinup)?
    {
        eprintln!(
            "warning: spin-up would end at {}-{:02}-{:02}, at or past the window's end              {}-{:02}-{:02} — history is only written after spin-up, so this case would              produce nothing. Spin-up disabled; pass --spinup-years with a shorter period              to keep it.",
            cutoff.0, cutoff.1, cutoff.2, end.0, end.1, end.2
        );
        spinup = Spinup::OFF;
    }

    let loc = colm_srfdata::site::location(&layout.site_nc())?;
    let mode_landtype = new_mode
        .urban_landtype
        .or(colm_srfdata::site::landtype_for_mode(
            &layout.site_nc(),
            mode,
        )?);
    // 全球栅格目录。自包含站点不读全球栅格；未传 rawdata 时使用算例内
    // 的空目录，让完整输入身份和目录变化守卫有真实对象可记录。需要外部地类、LAI/SAI 或土壤变量的站点已由上面的审计
    // 强制要求 `--rawdata`，这里必须原样保留该路径。
    //
    // **城市算例现在也一样。** 两张预抽表合起来盖住了 mksrfdata 会去开的
    // 每一处（`soil/` 的 24 个栅格实测 122 GB，加上 `urban_type/`、
    // `urban_lai_500m/`、`lake_depth.nc`、`soil_brightness.nc`、
    // `topography.nc`、`urban/LUCY_regionid.nc`）。两张很小的全局参数表随包发：
    // runtime 下的 LUCY（37 KB）和 rawdata 下的 NCAR 城市属性（62 KB）。
    //
    // 剩下的门槛只有一条：**站点在不在那 21 个里**。不在就照旧要 `--rawdata`，
    // 而且错误信息要说清楚是这个原因 —— 不是给没量过的站点编一个默认值。
    let dirs = if urban {
        let raw = match o.get("--rawdata") {
            // 给了就用。表外的站点靠它，表内的站点给了也无妨（site.nc
            // 里有的量 CoLM 不会再去开栅格）。
            Some(r) => slash(Path::new(&r)),
            // 两张站点表已经抽掉全球栅格；NCAR 的 33×3 城市属性表只有
            // 62 KB，直接铺进算例，LCZ/NCAR 两种分类都能重建地表数据。
            None if urban_covered => {
                if colm_srfdata::site::supports_ncar_urban(&layout.site_nc())? {
                    let root = out.join("rawdata");
                    let file = colm_srfdata::urban_runtime::stage_ncar(&root)?;
                    println!(
                        "  rawdata: {} written from the built-in copy",
                        file.display()
                    );
                    slash(&root)
                } else {
                    text(&out.join("rawdata_unused/"))
                }
            }
            None => bail!(
                "an urban case for a site outside the pre-extracted tables needs --rawdata: \
                 {name} is not one of the 21 Urban-PLUMBER sites, so CoLM will read the \
                 global soil/, urban_type/ and urban_lai_500m/ grids for it"
            ),
        };
        // `LUCY_rawdata.nc` 是张 37 KB 的全局区域参数表，与站点无关。
        // 只在算例自带 runtime 中铺表；显式输入目录缺表时报告错误，不修改源数据。
        let requested = o.get("--runtime");
        let run = configured_or_unused(requested.clone(), &layout.runtime());
        let dir = Path::new(&run);
        if requested.is_none() {
            let f = colm_srfdata::urban_runtime::stage(dir)?;
            println!("  runtime: {} written from the built-in copy", f.display());
        } else {
            let required = dir.join(colm_srfdata::urban_runtime::LUCY_RELATIVE);
            if !required.is_file() {
                bail!(
                    "explicit --runtime is incomplete for an urban case: required file {} is missing; \
                     provide a complete runtime directory or omit --runtime to use the case-owned built-in table",
                    required.display()
                );
            }
        }
        let run = slash(dir);
        (raw, run)
    } else {
        let raw = configured_or_unused(o.get("--rawdata"), &out.join("rawdata_unused/"));
        let run = configured_or_unused(o.get("--runtime"), &out.join("runtime_unused/"));
        (raw, run)
    };

    // Only materialize case-owned defaults. Never create or repair a caller's
    // explicitly configured data root, and never fabricate scientific payloads.
    for (option, directory) in [("--rawdata", &dirs.0), ("--runtime", &dirs.1)] {
        if o.get(option).is_none() {
            std::fs::create_dir_all(directory)
                .with_context(|| format!("cannot create case data root {directory}"))?;
        }
    }

    let spec = CaseSpec {
        name,
        site_file: text(&layout.site_nc()),
        lon: loc.lon,
        lat: loc.lat,
        landtype: mode_landtype,
        window: Window {
            start_year: start.0,
            start_month: start.1,
            start_day: start.2,
            start_sec,
            end_year: end.0,
            end_month: end.1,
            end_day: end.2,
            end_sec,
        },
        timestep_seconds: summary.step_seconds,
        // 由文件说了算，不写死 —— PLUMBER2 是地方时，Urban-PLUMBER 是 UTC
        greenwich: summary.is_greenwich(),
        urban,
        spinup,
        dirs: Dirs {
            rawdata: dirs.0.clone(),
            runtime: dirs.1.clone(),
            output: format!("{}{}", text(&layout.out()), sep()),
            forcing_namelist: text(&layout.forcing_nml()),
        },
    };
    Ok((spec, new_mode.subgrid))
}

fn spinup_cutoff_at_or_after_window_end(
    start: (i32, u32, u32, u32),
    end: (i32, u32, u32),
    spinup: Spinup,
) -> Result<Option<(i32, u32, u32)>> {
    if !spinup.is_on() {
        return Ok(None);
    }
    let cutoff = colm_case::spinup_cutoff(start, spinup)?;
    Ok(((cutoff.0, cutoff.1, cutoff.2) >= end).then_some((cutoff.0, cutoff.1, cutoff.2)))
}

fn parse_date(s: &str) -> Result<(i32, u32, u32)> {
    let p: Vec<&str> = s.split('-').collect();
    if p.len() != 3 {
        bail!("date {s:?} is not YYYY-MM-DD");
    }
    Ok((p[0].parse()?, p[1].parse()?, p[2].parse()?))
}

/// `(年, 月, 日)` 写成 `YYYY-MM-DD`，只给报错用。
fn ymd((y, m, d): (i32, u32, u32)) -> String {
    format!("{y}-{m:02}-{d:02}")
}

fn ymds((y, m, d, sec): (i32, u32, u32, u32)) -> String {
    format!(
        "{} {:02}:{:02}:{:02}",
        ymd((y, m, d)),
        sec / 3600,
        sec / 60 % 60,
        sec % 60
    )
}

/// 要跑的窗口必须落在强迫场的覆盖范围之内。
///
/// **越界要当场说，不能让人等一次运行再看日志。** 越界时 CoLM 是跑到
/// 一半才报 `Forcing does not cover simulation period!` —— 那时候已经
/// 等了几分钟，而且那句话里看不出是哪个参数写错了。
///
/// 原先只校验 `--end`。起点没人管，于是 `--start` 早于强迫场就一路
/// 放行到 CoLM 里去了 —— 同一个理由，漏了一半。
fn check_window(
    start: (i32, u32, u32, u32),
    end: (i32, u32, u32, u32),
    forcing_start: (i32, u32, u32, u32),
    forcing_end: (i32, u32, u32, u32),
) -> Result<()> {
    // 这条与强迫场无关，纯粹是窗口本身不成立。不拦的话建出来的算例
    // 窗口是空的，而空输出与「跑失败了」在界面上长得一样。
    if start > end {
        bail!(
            "--start {} 晚于 --end {}：这个窗口是空的",
            ymds(start),
            ymds(end)
        );
    }
    if start < forcing_start {
        bail!(
            "--start {} 早于强迫场的起点（{} 起）",
            ymds(start),
            ymds(forcing_start)
        );
    }
    if end > forcing_end {
        bail!(
            "--end {} 超出强迫场的覆盖范围（到 {}）",
            ymds(end),
            ymds(forcing_end)
        );
    }
    Ok(())
}

fn text(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// CoLM 把 `DEF_dir_rawdata` 与文件名直接拼接，中间不补分隔符
/// （`trim(DEF_dir_rawdata)//'urban/...'`），所以尾分隔符不是修饰，是必需的。
///
/// **Windows 上补的是反斜杠。** 这些路径会被原样交给 `cmd /c mkdir`
/// （CoLM 用 `CALL system` 建目录），而 cmd 把 `/` 当作开关前缀 ——
/// 一个以 `/` 结尾的路径会让它报 `The syntax of the command is incorrect.`。
/// 路径本身已经是反斜杠形式（`Path::display` 在 Windows 上如此），
/// 只有这个补上去的分隔符要跟着走。
fn sep() -> char {
    if cfg!(windows) {
        '\\'
    } else {
        '/'
    }
}

fn slash(p: &Path) -> String {
    let s = text(p);
    if s.ends_with(sep()) {
        s
    } else {
        format!("{s}{}", sep())
    }
}

fn configured_or_unused(configured: Option<String>, unused: &Path) -> String {
    configured
        .map(|path| {
            let path = Path::new(&path);
            slash(&if path.is_absolute() {
                path.to_path_buf()
            } else {
                std::env::current_dir()
                    .unwrap_or_else(|_| PathBuf::from("."))
                    .join(path)
            })
        })
        .unwrap_or_else(|| text(unused))
}

fn add_crop_fields(fields: &mut Vec<(String, colm_namelist::Value)>) {
    fields.extend(colm_case::crop_defaults());
}

fn add_inactive_process_fields(fields: &mut Vec<(String, colm_namelist::Value)>) {
    fields.extend(
        [
            "DEF_USE_NITRIF",
            "DEF_USE_FERT",
            "DEF_USE_CNSOYFIXN",
            "DEF_Aerosol_Readin",
        ]
        .map(|name| (name.into(), colm_namelist::Value::Bool(false))),
    );
}

/// `colm-cli new --crop` writes BGC=true, NITRIF=true, while planting day,
/// fertilizer, and irrigation use file-free defaults. Validate exactly those
/// default runtime inputs before creating a case that can only fail in `colm`.
fn validate_default_crop_runtime(runtime: Option<&str>) -> Result<()> {
    let root = runtime
        .filter(|path| !path.trim().is_empty())
        .map(Path::new)
        .ok_or_else(|| anyhow::anyhow!("CROP 算例需要 --runtime 运行时数据目录"))?;
    let ndep = root
        .join("ndep")
        .join("fndep_colm_hist_simyr1849-2006_1.9x2.5_c100428.nc");
    if !ndep.is_file() {
        bail!("CROP 运行时目录缺少氮沉降数据：{}", ndep.display());
    }
    for family in ["CONC_O2_UNSAT", "O2_DECOMP_DEPTH_UNSAT"] {
        for layer in 1..=10 {
            let file = root
                .join("nitrif")
                .join(family)
                .join(format!("{family}_l{layer:02}.nc"));
            if !file.is_file() {
                bail!("CROP 运行时目录缺少硝化数据：{}", file.display());
            }
        }
    }
    Ok(())
}

fn add_subgrid_fields(fields: &mut Vec<(String, colm_namelist::Value)>, subgrid: Subgrid) {
    fields.extend([
        (
            "DEF_USE_LCT".into(),
            colm_namelist::Value::Bool(subgrid == Subgrid::Lct),
        ),
        (
            "DEF_USE_PFT".into(),
            colm_namelist::Value::Bool(subgrid == Subgrid::Pft),
        ),
        (
            "DEF_USE_PC".into(),
            colm_namelist::Value::Bool(subgrid == Subgrid::Pc),
        ),
    ]);
}

// ---------------------------------------------------------------- run

/// `stream` 打开时，子进程的每一行原样即时转发到本进程的 stdout。
///
/// 默认关着是有理由的：一次 528 步的运行，`colm.x` 打 5330 行，而人在终端
/// 想看到的是那 39 行摘要。但 GUI 那边正相反 —— 它的进度条靠
/// `TIMESTEP = n | DATE = ...`，日志窗要的就是原始行，而这两样都只在
/// 子进程的 stdout 里。同一个可执行文件同时服务两个诉求不同的调用方，
/// 于是由调用方说要哪一种。
fn requested_run_stage(value: Option<&str>) -> Result<Option<Stage>> {
    match value {
        None => Ok(None),
        Some("mksrfdata") => Ok(Some(Stage::MkSrfData)),
        Some("mkinidata") => Ok(Some(Stage::MkIniData)),
        Some("colm") => Ok(Some(Stage::Colm)),
        Some(other) => bail!("unknown run stage {other:?}; expected mksrfdata, mkinidata, or colm"),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PreprocessorMode {
    Rust,
    Fortran,
}

impl PreprocessorMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::Fortran => "fortran",
        }
    }
}

/// 第三段（`colm`）用哪个引擎。
///
/// 与 [`PreprocessorMode`] 分开：两者的覆盖面不同 —— Rust 前处理覆盖全部网格，
/// 而 Rust 主循环（`colm-rs`）覆盖站点、经纬度网格与非结构网格（LCT/PFT/PC 都在内），
/// 流域网格仍要 Fortran 内核。合成一个开关就只能二选一地"全 Rust"或"全 Fortran"，
/// 而用户最常见的需要恰恰是"前处理 Rust、主循环按算例能力选"。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ModelEngine {
    Rust,
    Fortran,
}

impl ModelEngine {
    fn as_str(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::Fortran => "fortran",
        }
    }
}

fn requested_engine(value: Option<&str>) -> Result<ModelEngine> {
    match value.unwrap_or("rust") {
        "rust" => Ok(ModelEngine::Rust),
        "fortran" => Ok(ModelEngine::Fortran),
        other => bail!("--engine must be rust or fortran, got {other:?}"),
    }
}

/// `colm-rs` 的 `--land-cover`：它来自内核的编译期 LULC 宏（IGBP 或 USGS），namelist 里读不出来
/// （见 `colm-rs` 模块文档）。LCT/PFT/PC 是运行期的 namelist 开关，不在这里区分。
fn rust_model_land_cover(kernel: &Kernel) -> Result<&'static str> {
    let has = |name: &str| kernel.manifest.macros.iter().any(|item| item == name);
    if has("LULC_IGBP") {
        Ok("igbp")
    } else if has("LULC_USGS") {
        Ok("usgs")
    } else {
        bail!(
            "the Rust model engine needs a LULC_IGBP or LULC_USGS kernel, but kernel {} defines neither; \
             rerun with --engine fortran",
            kernel.manifest.identity()
        )
    }
}

/// `CROP` 内核：`DEF_USE_CROP` 在上游是这个宏的只读映射、不在 namelist 里，
/// 所以要像 `--land-cover` 一样由内核告诉 `colm-rs`，否则作物算例会被当成非作物 BGC 静默跑完。
/// 内核宏里 `colm-rs` 要知道、namelist 里又没有的：`CROP`（`DEF_USE_CROP` 的只读映射）、
/// `UNSTRUCTURED`（决定 `DEF_HISTORY_IN_VECTOR` 是否生效）与 `CATCHMENT`（`CatchLateralFlow`）。
/// Rust 引擎的 CROP 合并：CROP 内核宏过去是唯一让 CLI 传 `--crop` 的开关；
/// 现在单点算例可以直接从站点文件判定（`croptyp`/`pctcrop`），所以默认内核也能跑。
/// 空间算例从 DEF_USE_CROP / 作物设置判断；预处理仍按 rawdata 的作物份额建 patch。
fn rust_case_is_crop(case_nml: &Path) -> Result<bool> {
    case_is_crop(case_nml, true)
}

fn case_is_crop(case_nml: &Path, require_site: bool) -> Result<bool> {
    let text = std::fs::read_to_string(case_nml)
        .with_context(|| format!("cannot read {}", case_nml.display()))?;
    let document = colm_namelist::parse(&text)
        .with_context(|| format!("cannot parse {}", case_nml.display()))?;
    if colm_case::crop_required(
        &document,
        case_nml.parent().unwrap_or_else(|| Path::new(".")),
    )? {
        return Ok(true);
    }
    let Some(colm_namelist::Value::Str(site)) = document.get("SITE_fsitedata") else {
        return Ok(false);
    };
    if site.trim().is_empty() || site.trim().eq_ignore_ascii_case("null") {
        return Ok(false);
    }
    let case_dir = case_nml
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let site = PathBuf::from(site);
    let site = if site.is_absolute() {
        site
    } else {
        case_dir.join(site)
    };
    if !require_site && !site.is_file() {
        return Ok(false);
    }
    // SITE_landtype 不是唯一来源：站点文件自带 IGBP_classification，旧算例可以不写
    // SITE_landtype。先读 namelist，再回落到站点文件的有效地类，否则农田站点会被判成非作物。
    let landtype = match document.get("SITE_landtype") {
        // 预处理器的约定是负值表示“没写/未覆盖”，不能把 -1 当成有效地类。
        Some(colm_namelist::Value::Int(value)) if *value >= 0 => Some(i32::try_from(*value)?),
        _ => None,
    };
    site_crop_with_landtype(&site, landtype)
}

fn site_crop_with_landtype(site: &Path, landtype: Option<i32>) -> Result<bool> {
    let landtype = match landtype.filter(|value| *value >= 0) {
        Some(value) => Some(value),
        None => colm_srfdata::site::landtype_for_mode(site, colm_srfdata::site::SiteMode::Igbp)?,
    };
    colm_srfdata::site::crop_site(site, landtype)
}

fn rust_model_crop_arguments(kernel: &Kernel, crop_case: bool) -> Vec<String> {
    let has = |name: &str| kernel.manifest.macros.iter().any(|item| item == name);
    let mut arguments = Vec::new();
    if has("CROP") || crop_case {
        arguments.push("--crop".to_owned());
    }
    if has("UNSTRUCTURED") {
        arguments.push("--unstructured".to_owned());
    }
    if has("CATCHMENT") {
        arguments.push("--catchment".to_owned());
    }
    arguments
}

/// 算例目录里的 `hybrid.toml`（混合模型插槽，docs/design-hybrid.md）。
fn hybrid_config(case_nml: &Path) -> Option<PathBuf> {
    let path = case_nml
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .join("hybrid.toml");
    path.is_file().then_some(path)
}

/// 有 `hybrid.toml` 时交给 `colm-rs` 的 `--hybrid`。
fn rust_model_hybrid_arguments(case_nml: &Path) -> Vec<String> {
    hybrid_config(case_nml).map_or_else(Vec::new, |path| {
        vec!["--hybrid".to_owned(), path.display().to_string()]
    })
}

/// 算例目录里的有效 `cdr.toml`（仅当存在且 `[cdr] enabled = true` 时激活）。
fn cdr_config(case_nml: &Path) -> Result<Option<PathBuf>> {
    let case_dir = case_nml
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let path = case_dir.join("cdr.toml");
    if !path.is_file() {
        return Ok(None);
    }
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("cannot read CDR config {}", path.display()))?;
    let parsed: toml::Value = toml::from_str(&text)
        .with_context(|| format!("cannot parse CDR config {}", path.display()))?;
    let enabled = parsed
        .get("cdr")
        .and_then(|section| section.get("enabled"))
        .and_then(toml::Value::as_bool)
        .unwrap_or(false);
    Ok(enabled.then_some(path))
}

/// 激活 `cdr.toml` 时交给 `colm-rs` 的 `--cdr`。
fn rust_model_cdr_arguments(case_nml: &Path) -> Result<Vec<String>> {
    Ok(cdr_config(case_nml)?.map_or_else(Vec::new, |path| {
        vec!["--cdr".to_owned(), path.display().to_string()]
    }))
}

/// `--engine fortran` 不支持 CDR；当 `cdr.toml` 激活时在启动前明确拒绝。
fn reject_fortran_cdr_config(runs_model: bool, engine: ModelEngine, case_nml: &Path) -> Result<()> {
    if let (true, ModelEngine::Fortran, Some(path)) = (runs_model, engine, cdr_config(case_nml)?) {
        bail!(
            "{} enables Carbon Dioxide Removal (CDR), which only the Rust model engine runs; \
             use --engine rust, set [cdr] enabled = false, or remove the file",
            path.display()
        );
    }
    Ok(())
}

fn sidecar_executable(name: &str) -> Result<PathBuf> {
    let name = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_owned()
    };
    let cli = std::env::current_exe().context("cannot locate the running colm-cli executable")?;
    Ok(cli
        .parent()
        .context("colm-cli has no parent directory")?
        .join(name))
}

fn rust_model_executable() -> Result<PathBuf> {
    let executable = sidecar_executable("colm-rs")?;
    if !executable.is_file() {
        bail!(
            "Rust model engine is missing beside colm-cli: {}\nrebuild the desktop sidecars with `cargo run -p xtask -- stage-sidecar`, or use --engine fortran",
            executable.display()
        );
    }
    Ok(executable)
}

/// Check the selected executable, including frozen versions that predate spinup.nml.
fn preflight_spinup_replay(case: &Path, engine: ModelEngine, cli: &Path) -> Result<()> {
    if !colm_case::spinup_replay_enabled(case)? {
        return Ok(());
    }
    let path = case.join("case.nml");
    let source = std::fs::read_to_string(&path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    let doc = colm_namelist::parse(&source)
        .with_context(|| format!("cannot parse {}", path.display()))?;
    match doc.get("DEF_simulation_time%spinup_year") {
        Some(colm_namelist::Value::Int(0)) => return Ok(()),
        Some(colm_namelist::Value::Int(_)) | None => {}
        Some(value) => bail!("DEF_simulation_time%spinup_year must be an integer, got {value}"),
    }
    ensure!(
        engine == ModelEngine::Rust,
        "spinup replay requires --engine rust; the Fortran engine cannot replay the first year after warmup"
    );
    ensure!(
        !colm_case::is_spatial_case(&case.join("case.nml"))?,
        "spinup replay currently supports single-point cases only"
    );
    let executable = cli
        .parent()
        .context("selected colm-cli has no parent directory")?
        .join(if cfg!(windows) {
            "colm-rs.exe"
        } else {
            "colm-rs"
        });
    let output = std::process::Command::new(&executable)
        .arg("--spinup-replay-capability")
        .output()
        .with_context(|| {
            format!(
                "cannot verify spinup replay support in {}",
                executable.display()
            )
        })?;
    ensure!(
        output.status.success()
            && String::from_utf8_lossy(&output.stdout).trim() == "COLM_SPINUP_REPLAY_V1",
        "selected model {} does not support spinup replay; rebuild or select an updated model version",
        executable.display()
    );
    Ok(())
}

/// Rust 预处理多进程与模型段共用 `COLM_MPIEXEC`：本地没有启动器时提前报错。
///
/// 与 [`preflight_rust_model`] 的理由一致：不能退化成“在 PATH 里找 mpiexec”，那会在
/// 本机（macOS/Windows 没有 MPI）报一个与真实原因无关的 spawn 错误。
fn ensure_rust_preprocessor_launcher(ranks: usize) -> Result<()> {
    ensure!(
        std::env::var_os("COLM_MPIEXEC").is_some(),
        "Rust preprocessing runs one process locally; --ranks {ranks} needs a remote launcher (COLM_MPIEXEC, e.g. srun/mpiexec)"
    );
    Ok(())
}

fn preflight_rust_preprocessor_ranks(case_nml: &Path, ranks: usize) -> Result<()> {
    ensure!(
        ranks == 1 || colm_case::is_spatial_case(case_nml)?,
        "multi-process Rust preprocessing requires a spatial case; single-point cases must use --ranks 1"
    );
    if ranks > 1 {
        ensure_rust_preprocessor_launcher(ranks)?;
    }
    Ok(())
}

fn rust_preprocessor_stage_ranks(case_nml: &Path, stage: Stage, ranks: usize) -> Result<usize> {
    if stage != Stage::MkSrfData || ranks <= 1 || !colm_case::is_spatial_case(case_nml)? {
        return Ok(ranks);
    }
    let text = std::fs::read_to_string(case_nml)
        .with_context(|| format!("cannot read {}", case_nml.display()))?;
    let document = colm_namelist::parse(&text)?;
    match document.get("USE_srfdata_from_larger_region") {
        // Clipping publishes one shared topology; only raw-data generation supports sharding.
        Some(colm_namelist::Value::Bool(true)) => Ok(1),
        Some(colm_namelist::Value::Bool(false)) | None => Ok(ranks),
        Some(other) => bail!("USE_srfdata_from_larger_region must be logical, got {other}"),
    }
}

/// 在跑前两段**之前**确认 `colm-rs` 接得住这个算例。
///
/// 不做的话，一个 Rust 跑不了的算例（打开了 SNICAR、PFT 内核、湖泊站点……）要等
/// mksrfdata/mkinidata 跑完才在第三段失败 —— 用 rawdata 时那是几分钟的白等。
/// patchtype（湖/冰川/城市）要读重启才知道，预检挡不住，仍由 `colm-rs` 在第三段报。
fn preflight_rust_model(case_nml: &Path, kernel: &Kernel, ranks: usize) -> Result<()> {
    if ranks > 1 {
        // Rust 引擎不链接 MPI：多进程只在远程/集群里由 `COLM_MPIEXEC`（srun/mpiexec）启动，
        // 本地直接 `colm-cli run --ranks>1` 没有启动器，会退化成 N 个各跑一份的进程。
        ensure!(
            std::env::var_os("COLM_MPIEXEC").is_some(),
            "the Rust model engine runs one process locally; --ranks {ranks} needs a remote launcher              (COLM_MPIEXEC, e.g. srun) or --engine fortran"
        );
    }
    // 空间算例：Rust 主循环接 GRIDBASED、UNSTRUCTURED（`GridRiverLakeFlow` 默认汇流）与 CATCHMENT
    // （`CatchLateralFlow`）内核。各自未移植的选项由 `colm-rs --preflight` 挡。
    if colm_case::is_spatial_case(case_nml)? {
        ensure!(
            kernel_grid_kind(kernel).is_some(),
            "the Rust model engine runs SinglePoint, GRIDBASED, UNSTRUCTURED and CATCHMENT cases; \
             rerun this case with --engine fortran"
        );
    }
    let land_cover = rust_model_land_cover(kernel)?;
    let executable = rust_model_executable()?;
    // 在算例目录里预检，与正式运行（`run_stage`）一致：算例里的相对路径（如甲烷参数文件
    // `CH4:standard_ch4_parameter.nml`）都按算例目录解析，桌面端启动 colm-cli 的工作目录是 `/`。
    let case_dir = case_nml
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let output = std::process::Command::new(&executable)
        .current_dir(case_dir)
        .arg(case_nml)
        .args(["--land-cover", land_cover, "--preflight"])
        .args(rust_model_crop_arguments(
            kernel,
            rust_case_is_crop(case_nml)?,
        ))
        .args(rust_model_hybrid_arguments(case_nml))
        .args(rust_model_cdr_arguments(case_nml)?)
        .output()
        .with_context(|| format!("cannot start {}", executable.display()))?;
    if !output.status.success() {
        bail!(
            "the Rust model engine cannot run this case:\n{}\nrerun with --engine fortran to use the Fortran kernel",
            String::from_utf8_lossy(&output.stderr).trim_end()
        );
    }
    Ok(())
}

fn requested_preprocessors(value: Option<&str>) -> Result<PreprocessorMode> {
    match value.unwrap_or("rust") {
        "rust" => Ok(PreprocessorMode::Rust),
        "fortran" => Ok(PreprocessorMode::Fortran),
        other => bail!("--preprocessors must be rust or fortran, got {other:?}"),
    }
}

fn rust_preprocessor_executable(stage: Stage) -> Result<PathBuf> {
    let name = match stage {
        Stage::MkSrfData => "mksrfdata-rs",
        Stage::MkIniData => "mkinidata-rs",
        Stage::Colm => {
            bail!("the Rust model engine is selected with --engine, not --preprocessors")
        }
    };
    let executable = sidecar_executable(name)?;
    if !executable.is_file() {
        bail!(
            "Rust preprocessor is missing beside colm-cli: {}\nrebuild the desktop sidecars with `cargo run -p xtask -- stage-sidecar`, or use --preprocessors fortran",
            executable.display()
        );
    }
    Ok(executable)
}

#[cfg(test)]
fn rust_preprocessor_arguments(
    stage: Stage,
    namelist: &Path,
    kernel: &Kernel,
    highres_params: Option<&Path>,
    soil_hyper_albedo_dir: Option<&Path>,
) -> Result<Vec<String>> {
    rust_preprocessor_arguments_with_crop(
        stage,
        namelist,
        kernel,
        highres_params,
        soil_hyper_albedo_dir,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
fn rust_preprocessor_arguments_with_crop(
    stage: Stage,
    namelist: &Path,
    kernel: &Kernel,
    highres_params: Option<&Path>,
    soil_hyper_albedo_dir: Option<&Path>,
    crop_case: bool,
) -> Result<Vec<String>> {
    if stage == Stage::Colm {
        return Ok(Vec::new());
    }
    let text = std::fs::read_to_string(namelist)
        .with_context(|| format!("cannot read {}", namelist.display()))?;
    let document = colm_namelist::parse(&text)
        .with_context(|| format!("cannot parse {}", namelist.display()))?;
    let subgrid = match namelist_subgrid(&document)? {
        Some(subgrid) => subgrid,
        // 旧 namelist 一个键都没写时，上游把它解析成 LCT（`MOD_Namelist.F90:1928-1936`
        // 三个键互斥、默认 `DEF_USE_LCT = .true.`），而 `colm` **只读 namelist**：
        // 内核宏再怎么说 PC/PFT，运行期也是 LCT。此时若让 Rust 预处理器跟着内核
        // 走，就会产出 PC/PFT 的地表与 restart 去喂 LCT 运行时 —— 跑得完、结果错。
        // 「内核说要 PC、namelist 没说」是算例自己没交代清楚，直接拒绝而不是替它猜。
        None => {
            let kernel_choice = kernel_subgrid(kernel)?;
            ensure!(
                kernel_choice == Subgrid::Lct,
                "{} declares none of DEF_USE_LCT, DEF_USE_PFT or DEF_USE_PC, but kernel {} was built for the {} subgrid. \
                 The Fortran model resolves a namelist without those keys to LCT, so preprocessing as {} would feed an LCT run; \
                 declare exactly one of the three keys in the namelist, or select an LCT kernel",
                namelist.display(),
                kernel.manifest.identity(),
                kernel_choice.as_str(),
                kernel_choice.as_str()
            );
            Subgrid::Lct
        }
    };
    let lct = subgrid == Subgrid::Lct;
    let urban = match document.get("DEF_URBAN_RUN") {
        Some(colm_namelist::Value::Bool(value)) => *value,
        Some(other) => bail!("DEF_URBAN_RUN must be logical, got {other}"),
        None => false,
    };
    let existing_surface = match document.get("USE_srfdata_from_larger_region") {
        Some(colm_namelist::Value::Bool(value)) => *value,
        Some(other) => bail!("USE_srfdata_from_larger_region must be logical, got {other}"),
        None => false,
    };
    if stage == Stage::MkSrfData && existing_surface {
        // The copied blocks already encode their own selected classification.
        return Ok(Vec::new());
    }
    let hyperspectral = kernel
        .manifest
        .macros
        .iter()
        .any(|macro_name| macro_name == "HYPERSPECTRAL");
    let mut arguments = Vec::new();
    if hyperspectral && stage == Stage::MkSrfData && !lct {
        let directory = canonical_input_directory(
            soil_hyper_albedo_dir.context(
                "HYPERSPECTRAL Rust mksrfdata needs --soil-hyper-albedo-dir; use --preprocessors fortran if its 211 soil-albedo files are unavailable",
            )?,
            "--soil-hyper-albedo-dir",
        )?;
        arguments.extend([
            "--soil-hyper-albedo-dir".to_owned(),
            directory.display().to_string(),
        ]);
    }
    if hyperspectral && stage == Stage::MkIniData {
        arguments.extend(hyperspectral_mkinidata_arguments(
            namelist,
            &document,
            lct,
            highres_params,
        )?);
    }
    // `CROP` 内核：mksrfdata 要按 `croptyp`/`pctcrop` 物化作物站点（上游 `#ifdef CROP` 时
    // `SITE_pfttyp = croptyp + N_PFT - 1`），不给 `--crop` 会按自然 PFT 审核并拒绝 `pfttyp = 17`。
    // 单点 mkinidata 从地表文件里有无作物份额自行判断；空间 mkinidata 要它决定 `map_patch_to_pft`
    // 的农田 patch 规则（`DEF_USE_CROP` 是宏的只读映射，namelist 里没有）。
    if !lct
        && (crop_case
            || kernel
                .manifest
                .macros
                .iter()
                .any(|macro_name| macro_name == "CROP"))
    {
        arguments.push("--crop".to_owned());
    }
    // 网格类型由内核宏决定（上游 `MKSRFDATA.F90` 的 `#ifdef GRIDBASED/UNSTRUCTURED/CATCHMENT`），
    // namelist 里不一定写 `DEF_GRIDBASED_*_res`：landmask 网格文件的 GRIDBASED 算例就没有。
    if stage == Stage::MkSrfData {
        if let Some(grid_kind) = kernel_grid_kind(kernel) {
            arguments.extend(["--grid-kind".to_owned(), grid_kind.to_owned()]);
        }
    }
    // `DEF_USE_GridRiverLakeFlow = .false.`：编进了河湖汇流也不建河道冷启动状态（上游同样跳过）。
    let river_switch = match document.get("DEF_USE_GridRiverLakeFlow") {
        Some(colm_namelist::Value::Bool(value)) => *value,
        Some(other) => bail!("DEF_USE_GridRiverLakeFlow must be logical, got {other}"),
        None => true,
    };
    if stage == Stage::MkIniData
        && river_switch
        && kernel
            .manifest
            .macros
            .iter()
            .any(|macro_name| macro_name == "GridRiverLakeFlow")
    {
        arguments.push("--grid-river".to_owned());
    }
    if stage == Stage::MkIniData
        && kernel
            .manifest
            .macros
            .iter()
            .any(|macro_name| macro_name == "CatchLateralFlow")
    {
        arguments.push("--catch-lateral".to_owned());
    }
    if stage == Stage::MkIniData
        && kernel
            .manifest
            .macros
            .iter()
            .any(|macro_name| macro_name == "DataAssimilation")
    {
        arguments.push("--data-assimilation".to_owned());
    }
    if !lct {
        return Ok(arguments);
    }
    let land_cover = if urban
        || kernel
            .manifest
            .macros
            .iter()
            .any(|item| item == "LULC_IGBP")
    {
        "igbp"
    } else if kernel
        .manifest
        .macros
        .iter()
        .any(|item| item == "LULC_USGS")
    {
        "usgs"
    } else {
        bail!(
            "kernel manifest selects neither LULC_IGBP nor LULC_USGS; Rust LCT preprocessing cannot select the correct table"
        );
    };
    arguments.extend(["--land-cover".into(), land_cover.into()]);
    Ok(arguments)
}

impl Subgrid {
    fn as_str(self) -> &'static str {
        match self {
            Self::Lct => "lct",
            Self::Pft => "pft",
            Self::Pc => "pc",
        }
    }
}

fn namelist_subgrid(document: &colm_namelist::Document) -> Result<Option<Subgrid>> {
    let mut selected = Vec::new();
    let mut declared = false;
    for (field, subgrid) in [
        ("DEF_USE_LCT", Subgrid::Lct),
        ("DEF_USE_PFT", Subgrid::Pft),
        ("DEF_USE_PC", Subgrid::Pc),
    ] {
        match document.get(field) {
            Some(colm_namelist::Value::Bool(value)) => {
                declared = true;
                if *value {
                    selected.push(subgrid);
                }
            }
            Some(other) => bail!("{field} must be logical, got {other}"),
            None => {}
        }
    }
    if !declared {
        return Ok(None);
    }
    ensure!(
        selected.len() == 1,
        "exactly one of DEF_USE_LCT, DEF_USE_PFT, and DEF_USE_PC must be true"
    );
    Ok(selected.first().copied())
}

fn kernel_subgrid(kernel: &Kernel) -> Result<Subgrid> {
    let has = |name: &str| kernel.manifest.macros.iter().any(|item| item == name);
    let selected = [
        (has("LULC_IGBP") || has("LULC_USGS"), Subgrid::Lct),
        (has("LULC_IGBP_PFT"), Subgrid::Pft),
        (has("LULC_IGBP_PC"), Subgrid::Pc),
    ]
    .into_iter()
    .filter_map(|(enabled, subgrid)| enabled.then_some(subgrid))
    .collect::<Vec<_>>();
    ensure!(
        selected.len() == 1,
        "kernel manifest must select exactly one LCT/PFT/PC subgrid macro"
    );
    Ok(selected[0])
}

fn canonical_input_directory(path: &Path, option: &str) -> Result<PathBuf> {
    let canonical = path
        .canonicalize()
        .with_context(|| format!("{option} does not exist: {}", path.display()))?;
    if !canonical.is_dir() {
        bail!("{option} must be a directory: {}", canonical.display());
    }
    Ok(canonical)
}

fn canonical_input_file(path: PathBuf, option: &str) -> Result<PathBuf> {
    let canonical = path
        .canonicalize()
        .with_context(|| format!("{option} source does not exist: {}", path.display()))?;
    if !canonical.is_file() {
        bail!("{option} source must be a file: {}", canonical.display());
    }
    Ok(canonical)
}

fn case_logical(document: &colm_namelist::Document, field: &str, default: bool) -> Result<bool> {
    match document.get(field) {
        Some(colm_namelist::Value::Bool(value)) => Ok(*value),
        Some(other) => bail!("{field} must be logical, got {other}"),
        None => Ok(default),
    }
}

fn hyperspectral_mkinidata_arguments(
    namelist: &Path,
    document: &colm_namelist::Document,
    lct: bool,
    highres_params: Option<&Path>,
) -> Result<Vec<String>> {
    if lct {
        bail!(
            "Rust HYPERSPECTRAL cold starts support PFT/PC only; scalar LCT/urban lacks a valid upstream spectral initialization path"
        );
    }
    let pc = case_logical(document, "DEF_USE_PC", false)?;
    let pft = case_logical(document, "DEF_USE_PFT", !pc)?;
    if pft == pc {
        bail!("HYPERSPECTRAL Rust cold start needs exactly one of DEF_USE_PFT and DEF_USE_PC");
    }
    let vegetation = pft
        && (case_logical(document, "DEF_HighResVeg", true)?
            || case_logical(document, "DEF_PROSPECT", false)?);
    let soil = case_logical(document, "DEF_HighResSoil", true)?;
    let mut arguments = vec!["--hyperspectral".to_owned()];
    let urban_source = match document.get("DEF_HighResUrban_albedo") {
        Some(colm_namelist::Value::Str(path)) if !path.eq_ignore_ascii_case("null") => path,
        Some(colm_namelist::Value::Str(_)) | None => bail!(
            "HYPERSPECTRAL Rust mkinidata needs DEF_HighResUrban_albedo because upstream always reads its urban spectral source"
        ),
        Some(other) => bail!("DEF_HighResUrban_albedo must be a path, got {other}"),
    };
    let urban_source = Path::new(urban_source);
    let urban_source = canonical_input_file(
        if urban_source.is_absolute() {
            urban_source.to_path_buf()
        } else {
            namelist
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .join(urban_source)
        },
        "DEF_HighResUrban_albedo",
    )?;
    arguments.extend([
        "--highres-urban-albedo".to_owned(),
        urban_source.display().to_string(),
    ]);
    let root = canonical_input_directory(
        highres_params.context(
            "HYPERSPECTRAL Rust mkinidata needs --highres-params; use --preprocessors fortran if the optical parameter package is unavailable",
        )?,
        "--highres-params",
    )?;
    let radiation =
        canonical_input_file(root.join("fsds/swnb_480bnd_fsds.nc"), "--highres-params")?;
    arguments.extend([
        "--highres-radiation".to_owned(),
        radiation.display().to_string(),
    ]);
    if vegetation {
        let leaf = canonical_input_file(
            root.join("leaf_optical_properties/colm_PFT_params.nc"),
            "--highres-params",
        )?;
        arguments.extend([
            "--highres-leaf-optics".to_owned(),
            leaf.display().to_string(),
        ]);
    }
    if soil {
        let water = canonical_input_file(root.join("water_params.txt"), "--highres-params")?;
        arguments.extend([
            "--highres-water-optics".to_owned(),
            water.display().to_string(),
        ]);
    }
    Ok(arguments)
}

fn rust_preprocessor_input_identity(case: &Path, arguments: &[String]) -> Result<String> {
    let mut inputs = Vec::new();
    for pair in arguments.windows(2) {
        if matches!(
            pair[0].as_str(),
            "--soil-hyper-albedo-dir"
                | "--highres-leaf-optics"
                | "--highres-water-optics"
                | "--highres-radiation"
                | "--highres-urban-albedo"
        ) {
            let path = Path::new(&pair[1]);
            inputs.push(format!(
                "{}={}:{}",
                pair[0],
                path.display(),
                if fingerprint::forcing_data_path(case, path)? {
                    "forcing-content-excluded".into()
                } else {
                    fingerprint::input_identity(path)?
                }
            ));
        }
    }
    Ok(inputs.join(";"))
}

#[derive(Default)]
pub(crate) struct RustPreprocessorIdentities {
    surface: Option<String>,
    initial: Option<String>,
    /// `--engine rust` 时 `colm-rs` 的二进制指纹；Fortran 引擎为 `None`，
    /// 这样既有算例的 colm 指纹不因本字段的引入而失效。
    model: Option<String>,
}

fn rust_model_identity() -> Result<String> {
    Ok(format!(
        "colm-rs={}",
        fingerprint::sha256_file(&rust_model_executable()?)?
    ))
}

fn rust_preprocessor_stage_identity(
    case: &Path,
    stage: Stage,
    arguments: &[String],
) -> Result<String> {
    let executable = rust_preprocessor_executable(stage)?;
    let binary = format!(
        "{}={}",
        stage.program(),
        fingerprint::sha256_file(&executable)?
    );
    let inputs = rust_preprocessor_input_identity(case, arguments)?;
    // 参数本身也进入阶段指纹：--crop / --land-cover / --blocks 等会改变预处理产物。
    // 只哈希文件输入会让“切换主引擎后检测到的 CROP 模式”复用旧缓存。
    let arguments = arguments.join("\u{1f}");
    Ok(format!("{binary};args={arguments};{inputs}"))
}

fn stage_kernel_identity(
    kernel_id: &str,
    stage: Stage,
    identities: &RustPreprocessorIdentities,
) -> String {
    let identity = stage_preprocessor_input_identity(
        stage,
        identities.surface.as_deref(),
        identities.initial.as_deref(),
    )
    .map_or_else(
        || kernel_id.to_owned(),
        |inputs| format!("{kernel_id};rust-preprocessor-inputs={inputs}"),
    );
    // 引擎只改变第三段的产物：切换引擎（或重编 `colm-rs`）必须让 colm 重跑，
    // 但不该让前两段白跑一遍。
    match (stage, identities.model.as_deref()) {
        (Stage::Colm, Some(model)) => format!("{identity};model-engine={model}"),
        (Stage::Colm | Stage::MkSrfData | Stage::MkIniData, _) => identity,
    }
}

fn stage_preprocessor_input_identity(
    stage: Stage,
    surface: Option<&str>,
    initial: Option<&str>,
) -> Option<String> {
    let surface = surface.filter(|identity| !identity.is_empty());
    let initial = initial.filter(|identity| !identity.is_empty());
    match stage {
        Stage::MkSrfData => surface.map(str::to_owned),
        // A changed surface source changes its downstream restart and history too.
        Stage::MkIniData | Stage::Colm => match (surface, initial) {
            (Some(surface), Some(initial)) => Some(format!("{surface};{initial}")),
            (Some(surface), None) => Some(surface.to_owned()),
            (None, Some(initial)) => Some(initial.to_owned()),
            (None, None) => None,
        },
    }
}

enum RunNotice<'a> {
    StageBegin(&'a str),
    StageSkipped(&'a str),
    Log { stage: &'a str, line: &'a str },
    StageDone { stage: &'a str, ok: bool },
}

fn record_input_fingerprints(opts: &Opts, case: &Path) -> Result<bool> {
    let enabled = match opts.get("--record-input-fingerprints").as_deref() {
        None | Some("0") => false,
        Some("1") => true,
        _ => bail!("--record-input-fingerprints must be 0 or 1"),
    };
    // A replay cannot opt out of verifying the inputs its original run recorded.
    Ok(enabled || case.join("replay-input-identity.json").is_file())
}

/// `run`：按 `--model-version` 选官方版或一个修改版跑，跑完（成败都）写出处。
fn run_with_provenance(opts: &Opts) -> Result<()> {
    let record_inputs = record_input_fingerprints(opts, &opts.positional_case()?)?;
    let stream = opts.get("--stream").is_some();
    if stream {
        use std::io::Write as _;
        println!("Preparing model execution...");
        std::io::stdout().flush()?;
    }
    if let Some((prepared, run)) = model_version::prepare(opts)? {
        eprintln!("model run {}: {}", run.operation_id, run.run_case.display());
        return run_with_provenance(&prepared);
    }
    let case = opts.positional_case()?;
    let kernel = opts.need("--kernel")?;
    let stage = requested_run_stage(opts.get("--stage").as_deref())?;
    let ranks = opts.count("--ranks", 1)? as usize;
    let preprocessors = requested_preprocessors(opts.get("--preprocessors").as_deref())?;
    let engine = requested_engine(opts.get("--engine").as_deref())?;
    let force = opts.get("--force").is_some();
    let location = opts.get("--location").unwrap_or_else(|| "local".into());
    let started = provenance::now();
    let version = match opts.get("--model-version").as_deref() {
        None | Some("official") => provenance::Version::Official,
        Some(name) => provenance::Version::Workspace(Box::new(provenance::resolve(
            &provenance::workspace_root(opts.get("--workspace-root")),
            name,
            engine.as_str(),
            preprocessors.as_str(),
            &kernel,
        )?)),
    };
    let execution_cli = match (&version, opts.get("--frozen-model-cli")) {
        (_, Some(cli)) => PathBuf::from(cli),
        (provenance::Version::Workspace(readiness), None) => readiness.cli.clone(),
        (provenance::Version::Official, None) => std::env::current_exe()?,
    };
    let execution_programs = if record_inputs {
        provenance::program_identities(&execution_cli)?
    } else {
        std::collections::BTreeMap::new()
    };
    let used_kernel = match &version {
        provenance::Version::Workspace(readiness) => readiness.kernel.clone(),
        provenance::Version::Official => kernel.clone(),
    };
    let kernel_programs = if record_inputs {
        provenance::kernel_program_identities(
            &used_kernel,
            engine.as_str(),
            preprocessors.as_str(),
        )?
    } else {
        std::collections::BTreeMap::new()
    };
    let owns_provenance = std::env::var_os("COLM_PROVENANCE_BY_PARENT").is_none();
    let materialized_run = case.join(colm_model::RUN_MANIFEST).is_file();
    if materialized_run && owns_provenance && runs_native_stage(engine, preprocessors, stage) {
        model_version::execution_path(&case)?;
    }
    let full_before = if owns_provenance && record_inputs {
        let identity = run_input_identity(&case, "input-check", stream)?;
        let expected = case.join("replay-input-identity.json");
        if expected.is_file() {
            let expected: serde_json::Value = serde_json::from_slice(&std::fs::read(expected)?)?;
            // Forcing is never fingerprinted: only recorded non-forcing contents can be
            // compared; an unrecorded or legacy identity leaves them unverified.
            let captured = serde_json::from_value::<fingerprint::FullInputIdentity>(
                expected["full_input_identity"].clone(),
            )
            .ok()
            .filter(|captured| {
                captured.complete && captured.algorithm == fingerprint::INPUT_ALGORITHM
            });
            if let Some(captured) = captured {
                ensure!(
                    fingerprint::same_payloads(&identity, &captured),
                    "replay scientific inputs changed"
                );
            }
            let actual_kernel = Kernel::open_manifest(&used_kernel)?;
            ensure!(
                serde_json::to_value(&actual_kernel.manifest.sha256)?
                    == expected["kernel_program_sha256"],
                "replay kernel changed"
            );
            for (program, hash) in &actual_kernel.manifest.sha256 {
                let path = used_kernel.join(colm_kernel::program_file(program));
                if path.is_file() {
                    ensure!(
                        fingerprint::sha256_file(&path)? == *hash,
                        "replay kernel executable changed"
                    );
                }
            }
            let programs: std::collections::BTreeMap<String, String> =
                serde_json::from_value(expected["execution_program_sha256"].clone())?;
            ensure!(!programs.is_empty(), "replay program identities missing");
            ensure!(
                programs == execution_programs,
                "replay execution programs changed"
            );
        }
        std::fs::write(
            case.join("full-input-identity.json"),
            serde_json::to_vec_pretty(&identity)?,
        )?;
        Some(identity)
    } else {
        if owns_provenance {
            // Replace any previous audit so it cannot describe this unaudited execution.
            std::fs::write(
                case.join("full-input-identity.json"),
                serde_json::to_vec_pretty(&fingerprint::FullInputIdentity::unavailable(
                    "input fingerprint recording disabled",
                ))?,
            )?;
        }
        None
    };
    let input_guard = full_before
        .as_ref()
        .map(|identity| fingerprint::full_input_guard(&case, identity))
        .transpose()?;
    let had_full_input_identity = full_before.is_some();
    if let Some(identity) = full_before.as_ref().filter(|identity| {
        materialized_run
            && identity.complete
            && identity.algorithm == "sha256-full-v1"
            && (!force || stage.is_some())
    }) {
        model_version::restore_upstream_artifacts(
            &case,
            identity,
            &execution_programs,
            &used_kernel,
            engine.as_str(),
            preprocessors.as_str(),
            &location,
        )?;
    }
    if owns_provenance {
        // 委派 CLI 追加同一份记录；只有外层清空，避免上一轮 launcher 混入这次运行。
        std::fs::write(case.join(provenance::EXECUTIONS_FILE), "")?;
    }
    let result = (|| -> Result<()> {
        if materialized_run && owns_provenance {
            let prerequisites = required_upstream_stages(stage);
            if !prerequisites.is_empty() {
                std::fs::write(
                    case.join("execution-prerequisites.json"),
                    serde_json::to_vec(
                        &prerequisites
                            .iter()
                            .map(|s| s.program())
                            .collect::<Vec<_>>(),
                    )?,
                )?;
            }
            let upstream_opts = Opts {
                positional: opts.positional.clone(),
                flags: opts
                    .flags
                    .iter()
                    .filter(|(flag, _)| flag != "--force")
                    .cloned()
                    .collect(),
            };
            for upstream in prerequisites {
                eprintln!(
                    "checking required upstream stage {} before {}",
                    upstream.program(),
                    stage.expect("requested stage").program()
                );
                execute_selected_run(&upstream_opts, &version, Some(upstream))?;
            }
        }
        execute_selected_run(opts, &version, stage)
    })();
    let execution_ok = result.is_ok();
    let execution_error = result.as_ref().err().map(|error| format!("{error:#}"));
    let mut verification_errors = Vec::new();
    let stage_name = stage.map(|s| s.program());
    let record = provenance::Record {
        case: &case,
        kernel: &used_kernel,
        engine: engine.as_str(),
        preprocessors: preprocessors.as_str(),
        ranks,
        stage: stage_name,
        force,
        location: &location,
        version: &version,
        started,
        execution_program_sha256: record_inputs.then_some(&execution_programs),
    };
    let result = if let Some(mut before) = full_before {
        let was_complete = before.complete;
        if stream {
            use std::io::Write as _;
            println!("Verifying recorded non-forcing inputs are unchanged; forcing data contents are excluded...");
            std::io::stdout().flush()?;
        }
        let guard_check = input_guard
            .as_ref()
            .context("input execution guard is missing")
            .and_then(|guard| fingerprint::verify_input_guard(&case, &before, guard));
        let unchanged = run_input_identity(&case, "input-verify", stream)
            .map(|after| after == before)
            .unwrap_or(false);
        if !unchanged || guard_check.is_err() {
            let reason = guard_check
                .err()
                .map(|error| format!("{error:#}"))
                .unwrap_or_else(|| {
                    "input contents or dependency inventory changed during execution".into()
                });
            before.invalidate(&reason);
            verification_errors.push(reason);
        }
        std::fs::write(
            case.join("full-input-identity.json"),
            serde_json::to_vec_pretty(&before)?,
        )?;
        if was_complete && !before.complete && result.is_ok() {
            Err(anyhow::anyhow!(
                "inputs changed during execution; the completed result is not reproducible"
            ))
        } else {
            result
        }
    } else {
        result
    };
    let result = if !record_inputs
        || provenance::program_identities(&execution_cli)
            .is_ok_and(|after| after == execution_programs)
    {
        result
    } else {
        verification_errors.push("execution programs changed during the run".into());
        Err(anyhow::anyhow!(
            "execution programs changed during the run; result is not reproducible"
        ))
    };
    let result = if !record_inputs
        || provenance::kernel_program_identities(
            &used_kernel,
            engine.as_str(),
            preprocessors.as_str(),
        )
        .is_ok_and(|after| after == kernel_programs)
    {
        result
    } else {
        verification_errors.push("kernel programs changed during the run".into());
        Err(anyhow::anyhow!(
            "kernel programs changed during the run; result is not reproducible"
        ))
    };
    let error = result.as_ref().err().map(|e| format!("{e:#}"));
    if std::env::var_os("COLM_PROVENANCE_BY_PARENT").is_none() {
        let mut provenance = provenance::value(&record, result.is_ok(), error.as_deref());
        provenance["execution_ok"] = serde_json::json!(execution_ok);
        provenance["execution_error"] = serde_json::json!(execution_error);
        provenance["verification"] = serde_json::json!({
            "status":if !verification_errors.is_empty() {"rejected"} else if had_full_input_identity {"partial"} else {"disabled"},
            "input_fingerprints": had_full_input_identity,
            "content_fingerprints": record_inputs,
            "inputs_verified": false,
            "nonforcing_inputs_verified": had_full_input_identity && verification_errors.is_empty(),
            "forcing_contents_verified": false,
            "errors":verification_errors,
        });
        provenance::write_value(&case, &provenance);
    }
    result
}

fn run_input_identity(
    case: &Path,
    stage: &str,
    stream: bool,
) -> Result<fingerprint::FullInputIdentity> {
    if !stream {
        return fingerprint::full_inputs(case);
    }
    use std::io::Write as _;
    use std::time::{Duration, Instant};
    println!("=== colm-stage {stage} begin ===");
    println!("Checking non-forcing input contents; forcing data contents are always excluded.");
    std::io::stdout().flush()?;
    let mut last = Instant::now() - Duration::from_secs(1);
    let result = fingerprint::full_inputs_with_progress(case, &mut |path, bytes, total| {
        if last.elapsed() < Duration::from_secs(1) {
            return;
        }
        last = Instant::now();
        if let Some(total) = total {
            println!(
                "Input SHA-256: {:.1} / {:.1} MiB | {}",
                bytes as f64 / 1048576.0,
                total as f64 / 1048576.0,
                path.display()
            );
        } else {
            println!("Input inventory: {}", path.display());
        }
        let _ = std::io::stdout().flush();
    });
    println!(
        "=== colm-stage {stage} {} ===",
        if result.is_ok() { "ok" } else { "failed" }
    );
    std::io::stdout().flush()?;
    result
}

fn required_upstream_stages(stage: Option<Stage>) -> Vec<Stage> {
    match stage {
        Some(Stage::MkIniData) => vec![Stage::MkSrfData],
        Some(Stage::Colm) => vec![Stage::MkSrfData, Stage::MkIniData],
        _ => vec![],
    }
}

pub(crate) fn require_forcing_exclusion(cli: &Path) -> Result<()> {
    let output = std::process::Command::new(cli)
        .arg("fingerprint-policy")
        .output()
        .with_context(|| format!("cannot query fingerprint policy: {}", cli.display()))?;
    let supported = output.status.success()
        && serde_json::from_slice::<serde_json::Value>(&output.stdout)
            .is_ok_and(|policy| policy["forcing_content_policy"] == "excluded-v1");
    ensure!(supported, "selected model code does not support permanently excluding forcing data fingerprints; update the model code before running ({})", cli.display());
    Ok(())
}

fn execute_selected_run(
    opts: &Opts,
    version: &provenance::Version,
    stage: Option<Stage>,
) -> Result<()> {
    let case = opts.positional_case()?;
    let kernel = opts.need("--kernel")?;
    let ranks = opts.count("--ranks", 1)? as usize;
    let preprocessors = requested_preprocessors(opts.get("--preprocessors").as_deref())?;
    let engine = requested_engine(opts.get("--engine").as_deref())?;
    let force = opts.get("--force").is_some();
    let frozen_cli = opts.get("--frozen-model-cli");
    let execution_cli = match (frozen_cli.as_ref(), version) {
        (Some(cli), _) => PathBuf::from(cli),
        (None, provenance::Version::Workspace(readiness)) => readiness.cli.clone(),
        (None, provenance::Version::Official) => std::env::current_exe()?,
    };
    preflight_spinup_replay(&case, engine, &execution_cli)?;
    if let Some(cli) = frozen_cli {
        require_forcing_exclusion(Path::new(&cli))?;
        let mut command = std::process::Command::new(cli);
        command.arg("run").args(&opts.positional);
        for (flag, value) in &opts.flags {
            if !matches!(
                flag.as_str(),
                "--frozen-model-cli" | "--frozen-model-source" | "--stage"
            ) {
                command.args([flag, value]);
            }
        }
        if let Some(stage) = stage {
            command.args(["--stage", stage.program()]);
        }
        command
            .env("COLM_PROVENANCE_BY_PARENT", "1")
            .env("COLM_AUDIT_BY_PARENT", "1");
        command
            .status()
            .context("cannot run frozen official program")
            .and_then(|status| {
                ensure!(
                    status.success(),
                    "frozen official program exited with {status}"
                );
                Ok(())
            })
    } else {
        match version {
            provenance::Version::Official => cmd_run(
                &case,
                &kernel,
                opts.get("--stream").is_some(),
                force,
                stage,
                ranks,
                preprocessors,
                engine,
                opts.get("--highres-params").as_deref().map(Path::new),
                opts.get("--soil-hyper-albedo-dir")
                    .as_deref()
                    .map(Path::new),
                record_input_fingerprints(opts, &case)?,
            ),
            provenance::Version::Workspace(readiness) => {
                require_forcing_exclusion(&readiness.cli)?;
                // 交给版本自己的 colm-cli：参数原样转过去，只换掉内核、去掉只有外层认的几项。
                let own = [
                    "--model-version",
                    "--workspace-root",
                    "--kernel",
                    "--location",
                    "--stage",
                ];
                let mut args: Vec<String> = opts.positional.clone();
                for (flag, value) in &opts.flags {
                    if !own.contains(&flag.as_str()) {
                        args.extend([flag.clone(), value.clone()]);
                    }
                }
                if let Some(stage) = stage {
                    args.extend(["--stage".into(), stage.program().into()]);
                }
                match provenance::delegate(readiness, &args) {
                    Ok(0) => Ok(()),
                    Ok(code) => Err(anyhow::anyhow!(
                        "model version {} exited with status {code}",
                        readiness.name
                    )),
                    Err(e) => Err(e),
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn cmd_run(
    case: &Path,
    kernel_dir: &Path,
    stream: bool,
    force: bool,
    only_stage: Option<Stage>,
    ranks: usize,
    preprocessors: PreprocessorMode,
    engine: ModelEngine,
    highres_params: Option<&Path>,
    soil_hyper_albedo_dir: Option<&Path>,
    record_inputs: bool,
) -> Result<()> {
    run_case(
        case,
        kernel_dir,
        stream,
        force,
        only_stage,
        ranks,
        preprocessors,
        engine,
        highres_params,
        soil_hyper_albedo_dir,
        record_inputs,
        false,
        &mut |_| {},
    )
}

fn runs_native_stage(
    engine: ModelEngine,
    preprocessors: PreprocessorMode,
    stage: Option<Stage>,
) -> bool {
    match stage {
        Some(Stage::Colm) => engine == ModelEngine::Fortran,
        Some(Stage::MkSrfData | Stage::MkIniData) => preprocessors == PreprocessorMode::Fortran,
        None => engine == ModelEngine::Fortran || preprocessors == PreprocessorMode::Fortran,
    }
}

fn run_case_execution_path(
    case: &Path,
    engine: ModelEngine,
    preprocessors: PreprocessorMode,
    stage: Option<Stage>,
) -> Result<PathBuf> {
    if runs_native_stage(engine, preprocessors, stage) {
        model_version::execution_path(case)
    } else {
        // Native aliases live in node-local /tmp. Rust MPI ranks must receive the
        // actual shared case directory, without rewriting frozen namelist bytes.
        Ok(colm_kernel::manifest::absolute(case)?)
    }
}

#[allow(clippy::too_many_arguments)]
fn run_case(
    case: &Path,
    kernel_dir: &Path,
    stream: bool,
    force: bool,
    only_stage: Option<Stage>,
    ranks: usize,
    preprocessors: PreprocessorMode,
    engine: ModelEngine,
    highres_params: Option<&Path>,
    soil_hyper_albedo_dir: Option<&Path>,
    record_inputs: bool,
    quiet: bool,
    notice: &mut dyn FnMut(RunNotice<'_>),
) -> Result<()> {
    // **绝对化算例目录。** `run_stage` 用 `current_dir(work)` 启动子进程，
    // 于是一个相对的 namelist 路径会被相对 `work` 解析而不是相对调用方的当前
    // 目录 —— `colm-cli run oracle/work/CN-Cng` 会让 CoLM 去
    // `oracle/work/CN-Cng/oracle/work/CN-Cng/case.nml` 找文件然后
    // `Cannot open file`。`Kernel::open` 早就为可执行文件做了同样的事
    // （见那里的注释），这一半当时漏了。
    // `absolute` 而不是 `canonicalize`：Windows 上后者返回 `\\?\C:\...`，
    // 而工作目录与 namelist 路径都要交给子进程 —— 那种形式两边都不认。
    let continuing_year = only_stage == Some(Stage::Colm)
        && std::env::var_os(config_cmd::CONTINUATION_CASE).as_deref() == Some(case.as_os_str());
    let case = &run_case_execution_path(case, engine, preprocessors, only_stage)
        .with_context(|| format!("cannot resolve {}", case.display()))?;
    preflight_spinup_replay(case, engine, &std::env::current_exe()?)?;
    // 引擎与前处理都用 Rust 时三个 Fortran 二进制不会被执行，只要清单（宏与身份）：远程服务器上
    // 只放清单就能跑（第 637 轮）。
    let kernel = if !record_inputs
        || (engine == ModelEngine::Rust && preprocessors == PreprocessorMode::Rust)
    {
        Kernel::open_manifest(kernel_dir)?
    } else {
        Kernel::open(kernel_dir)?
    };
    if ranks == 0 {
        bail!("--ranks must be at least 1");
    }
    if ranks > 1
        && engine == ModelEngine::Fortran
        && !kernel.manifest.macros.iter().any(|m| m == "USEMPI")
    {
        bail!("--ranks > 1 requires a USEMPI kernel");
    }
    if !quiet {
        println!(
            "kernel: {} ({})",
            kernel.manifest.identity(),
            kernel.manifest.platform
        );
        println!("model engine: {}", engine.as_str());
    }
    let layout = Layout::new(case);
    let runs_model = only_stage.is_none_or(|stage| stage == Stage::Colm);
    let rust_surface_ranks = if preprocessors == PreprocessorMode::Rust
        && only_stage.is_none_or(|stage| stage == Stage::MkSrfData)
    {
        rust_preprocessor_stage_ranks(&layout.case_nml(), Stage::MkSrfData, ranks)?
    } else {
        ranks
    };
    if preprocessors == PreprocessorMode::Rust
        && only_stage.is_none_or(|stage| matches!(stage, Stage::MkSrfData | Stage::MkIniData))
    {
        preflight_rust_preprocessor_ranks(
            &layout.case_nml(),
            if only_stage == Some(Stage::MkSrfData) {
                rust_surface_ranks
            } else {
                ranks
            },
        )?;
    }
    // 混合模型只有 Rust 引擎支持；Fortran 引擎静默忽略它会给出纯物理的结果。
    if let (true, ModelEngine::Fortran, Some(path)) =
        (runs_model, engine, hybrid_config(&layout.case_nml()))
    {
        bail!(
            "{} configures hybrid model slots, which only the Rust model engine runs; \
             use --engine rust or remove the file",
            path.display()
        );
    }
    reject_fortran_cdr_config(runs_model, engine, &layout.case_nml())?;
    let crop_case = case_is_crop(&layout.case_nml(), engine == ModelEngine::Rust)?;
    let rust_crop_case = engine == ModelEngine::Rust && crop_case;
    ensure!(
        engine != ModelEngine::Fortran
            || !crop_case
            || kernel.manifest.macros.iter().any(|name| name == "CROP"),
        "Fortran crop cases require a CROP kernel"
    );
    // Rust CROP 已经把 CROP 从编译期改成运行时；Fortran 前处理器仍按 CROP 宏决定
    // 是否生成作物 patch。两者混用时，没有 CROP 宏会让 Fortran 生成非作物地表再交给
    // Rust 作物主循环，属于静默错配，必须拒绝。
    if rust_crop_case
        && preprocessors == PreprocessorMode::Fortran
        && !kernel.manifest.macros.iter().any(|name| name == "CROP")
    {
        bail!(
            "this is a Rust CROP case but preprocessing is set to Fortran without a CROP kernel;              use --preprocessors rust or select a CROP kernel"
        );
    }
    let rust_model_land_cover = if engine == ModelEngine::Rust && runs_model {
        preflight_rust_model(&layout.case_nml(), &kernel, ranks)?;
        Some(rust_model_land_cover(&kernel)?)
    } else {
        None
    };
    reject_bare_land_class_overrides(&layout.case_nml())?;
    preflight_spatial_case(&layout.case_nml(), &kernel, only_stage)?;
    ensure_cli_output_dir(&layout.case_nml(), &layout.out())?;
    let name = colm_case::case_name(&layout.case_nml())?;
    if runs_native_stage(engine, preprocessors, only_stage) {
        validate_native_case_paths(case, &name)?;
    }
    let out = layout.out().join(&name);
    let lc_year = land_cover_year(&layout.case_nml())?;
    let spatial = colm_case::is_spatial_case(&layout.case_nml())?;
    // 产物必须列到**文件**：目录在程序写任何东西之前就已存在，
    // 只列目录的话「跑完了但什么都没写」恰好抓不到。
    let gridriver_restart = kernel
        .manifest
        .macros
        .iter()
        .any(|macro_name| macro_name == "GridRiverLakeFlow")
        .then(|| gridriver_restart_artifact(&layout.case_nml(), &out, &name, lc_year))
        .transpose()?
        .flatten();
    let stages = stage_artifacts(&out, &name, lc_year, spatial, gridriver_restart.as_deref());
    // 每段的输入指纹。**只看产物在不在是不够的** —— 改了站点文件或
    // rawdata 目录，srfdata.nc 就失效了而文件还在，跳过它等于拿旧地表数据
    // 算新算例，且没有任何迹象。见 `fingerprint.rs`。
    let kernel_id = format!(
        "{};preprocessors={}",
        kernel.manifest.stage_fingerprint_identity(),
        preprocessors.as_str()
    );
    let rust_mksrfdata_arguments = (preprocessors == PreprocessorMode::Rust
        && only_stage.is_none_or(|stage| stage == Stage::MkSrfData))
    .then(|| {
        rust_preprocessor_arguments_with_crop(
            Stage::MkSrfData,
            &layout.case_nml(),
            &kernel,
            highres_params,
            soil_hyper_albedo_dir,
            rust_crop_case,
        )
    })
    .transpose()?;
    let rust_mkinidata_arguments = (preprocessors == PreprocessorMode::Rust
        && only_stage.is_none_or(|stage| stage == Stage::MkIniData))
    .then(|| {
        rust_preprocessor_arguments_with_crop(
            Stage::MkIniData,
            &layout.case_nml(),
            &kernel,
            highres_params,
            soil_hyper_albedo_dir,
            rust_crop_case,
        )
    })
    .transpose()?;
    let rust_identities = RustPreprocessorIdentities {
        surface: rust_mksrfdata_arguments
            .as_deref()
            .filter(|_| record_inputs)
            .map(|arguments| rust_preprocessor_stage_identity(case, Stage::MkSrfData, arguments))
            .transpose()?,
        initial: rust_mkinidata_arguments
            .as_deref()
            .filter(|_| record_inputs)
            .map(|arguments| rust_preprocessor_stage_identity(case, Stage::MkIniData, arguments))
            .transpose()?,
        model: (record_inputs && engine == ModelEngine::Rust)
            .then(rust_model_identity)
            .transpose()?,
    };
    let mut marks = fingerprint::load(case);
    if force || !record_inputs {
        match only_stage {
            None => marks.clear(),
            Some(requested) => {
                // 显式重跑某一段后，它以及所有下游指纹都失效；上游仍然有效。
                // 例如只重建 mkinidata 不应让下一次“运行全部”白跑 mksrfdata，
                // 但旧 colm 输出不能继续被当作与新初始场一致。
                let first = stages
                    .iter()
                    .position(|(stage, _)| *stage == requested)
                    .expect("requested stage is one of the fixed stages");
                for (stage, _) in &stages[first..] {
                    marks.remove(stage.program());
                }
            }
        }
    }

    for (stage, artifacts) in &stages {
        if only_stage.is_some_and(|requested| requested != *stage) {
            continue;
        }
        let sname = stage.program();
        let stage_ranks = if preprocessors == PreprocessorMode::Rust && *stage == Stage::MkSrfData {
            rust_surface_ranks
        } else {
            ranks
        };
        let rust_arguments = match stage {
            Stage::MkSrfData => rust_mksrfdata_arguments.as_deref(),
            Stage::MkIniData => rust_mkinidata_arguments.as_deref(),
            Stage::Colm => None,
        };
        let stage_kernel_id = stage_kernel_identity(&kernel_id, *stage, &rust_identities);
        // `--force` 的契约是完全忽略指纹。尤其在首次复跑一个完整
        // rawdata 目录时，递归扫描所有未使用的历史备份既不能决定是否执行，
        // 也不该阻挡内核启动；本轮结束后不写标记，下次常规运行仍会保守复跑。
        let (want, have_all, skip) = if force || !record_inputs {
            (None, false, false)
        } else {
            let (want, have_all, skip) = stage_fingerprint_status(
                *stage,
                artifacts,
                &layout.case_nml(),
                &out,
                &marks,
                &stage_kernel_id,
                false,
            )?;
            (Some(want), have_all, skip)
        };
        if skip {
            if matches!(stage, Stage::Colm) {
                colm_case::clear_results_stale(case)
                    .with_context(|| format!("cannot mark {} results current", case.display()))?;
            }
            notice(RunNotice::StageSkipped(sname));
            if stream && !quiet {
                println!("=== colm-stage {sname} skipped ===");
            }
            if !quiet {
                println!("  {sname:<10} skipped (产物齐全且输入未变)");
            }
            continue;
        }
        // 说出**为什么**要重跑。「又跑了一遍」而不知道原因，
        // 会让人怀疑跳过功能根本没生效。
        if have_all {
            if let (Some(old), Some(want)) = (marks.get(sname), want.as_ref()) {
                if let Some(why) = fingerprint::first_difference(old, want) {
                    if !quiet {
                        println!("  {sname:<10} 需要重跑：{why}");
                    }
                }
            }
        }
        // `colm` 要重跑时，先把上一次的 history 清掉。
        //
        // **不清的后果是一份混了两次配置的输出。** 实测：一个 2002-2012 的
        // 算例先无预热跑了一遍（132 个月度文件），改成开预热之后重跑 ——
        // 预热期不写 history，所以新的一遍只覆盖 2003-2012，而 2002 那 12 个
        // 文件原封不动留着。评估读到的是「2002 来自冷启动、2003 起来自预热」
        // 的拼接物，逐年偏差表上那道台阶看起来像模型行为，其实是两次运行的
        // 接缝。没有任何报错，两次运行都是成功的。
        //
        // 只删 `*_hist_*.nc`：restart 是 `mkinidata` 的产物，`colm` 要读它。
        // 任一实际重跑都会使旧结果失效；只有模型段成功或可信跳过才恢复 current。
        colm_case::mark_results_stale(case)
            .with_context(|| format!("cannot mark {} results stale", case.display()))?;
        if matches!(stage, Stage::Colm) {
            let removed = prepare_history(&out, continuing_year)?;
            if removed > 0 && !quiet {
                println!("  {sname:<10} 清掉上一次的 {removed} 个 history 文件");
            }
        }
        // 阶段标记。**由我们自己打，不去认 CoLM 的输出措辞** —— CoLM 把
        // automatically 拼成 automaticlly 这件事已经教过一次，上游随时会改。
        // 只有 `colm.x` 打 `TIMESTEP =`，所以没有这个标记，界面在前两段
        // 完全不知道进行到哪，进度条从 0 直接跳到 100。
        //
        // 前缀选得刻意难撞：CoLM 的输出里没有 `===` 开头的行（实测 34180 行
        // 一条都没有），而 `colm-stage` 这个词组也不出现在上游源码里。
        notice(RunNotice::StageBegin(sname));
        if stream && !quiet {
            println!("=== colm-stage {} begin ===", stage.program());
        }
        // 转发时**每行都 flush**。默认的行缓冲只在 stdout 连着终端时才生效；
        // GUI 拿到的是一根管道，那时缓冲变成块缓冲（8 KB），5330 行会攒成
        // 几大块一起吐出来 —— 从界面上看跟完全不转发几乎没有区别。
        let mut forward = |line: &str| {
            if stream {
                notice(RunNotice::Log { stage: sname, line });
            }
            if stream && !quiet {
                use std::io::Write as _;
                let mut o = std::io::stdout().lock();
                let _ = writeln!(o, "{line}");
                let _ = o.flush();
            }
        };
        let r = if let (Stage::Colm, Some(land_cover)) = (*stage, rust_model_land_cover) {
            let executable = rust_model_executable()?;
            let arguments = [
                vec![
                    "--land-cover".to_owned(),
                    land_cover.to_owned(),
                    "--case-outputs".to_owned(),
                ],
                rust_model_crop_arguments(&kernel, rust_crop_case),
                rust_model_hybrid_arguments(&layout.case_nml()),
                rust_model_cdr_arguments(&layout.case_nml())?,
            ]
            .concat();
            if ranks > 1 {
                colm_kernel::run_stage_streaming_external_ranks(
                    &kernel,
                    *stage,
                    &executable,
                    &layout.case_nml(),
                    case,
                    artifacts,
                    &arguments,
                    ranks,
                    &mut forward,
                )?
            } else {
                colm_kernel::run_stage_streaming_with_executable(
                    &kernel,
                    *stage,
                    &executable,
                    &layout.case_nml(),
                    case,
                    artifacts,
                    &arguments,
                    &mut forward,
                )?
            }
        } else if preprocessors == PreprocessorMode::Rust
            && matches!(stage, Stage::MkSrfData | Stage::MkIniData)
        {
            let executable = rust_preprocessor_executable(*stage)?;
            let arguments =
                rust_arguments.expect("Rust preprocessing stage has prepared arguments");
            if stage_ranks != ranks && !quiet {
                println!("  {sname}: existing surface clipping uses one process; other stages retain {ranks} MPI processes");
            }
            if stage_ranks > 1 {
                // 空间预处理按块扇出，rank/size 由启动器环境提供；N=1 走下面的老路径，
                // 保证单进程行为逐字节不变（docs/design-multi-node.md §11）。
                ensure_rust_preprocessor_launcher(stage_ranks)?;
                colm_kernel::run_stage_streaming_external_ranks(
                    &kernel,
                    *stage,
                    &executable,
                    &layout.case_nml(),
                    case,
                    artifacts,
                    arguments,
                    stage_ranks,
                    &mut forward,
                )?
            } else {
                colm_kernel::run_stage_streaming_with_executable(
                    &kernel,
                    *stage,
                    &executable,
                    &layout.case_nml(),
                    case,
                    artifacts,
                    arguments,
                    &mut forward,
                )?
            }
        } else {
            colm_kernel::run_stage_streaming_ranks(
                &kernel,
                *stage,
                &layout.case_nml(),
                case,
                artifacts,
                ranks,
                &mut forward,
            )?
        };
        if let Err(error) = provenance::append_execution(case, &r.execution) {
            eprintln!("warning: 无法保存阶段启动记录 / Cannot record stage execution: {error:#}");
        }
        notice(RunNotice::StageDone {
            stage: sname,
            ok: r.succeeded(),
        });
        if stream && !quiet {
            println!(
                "=== colm-stage {} {} ===",
                stage.program(),
                if r.succeeded() { "ok" } else { "failed" }
            );
        }
        if !quiet {
            if r.succeeded() {
                println!("  {:<10} ok", stage.program());
            } else {
                eprintln!("  {:<10} FAILED: {:?}", stage.program(), r.outcome);
            }
        }
        // CoLM 会不声不响地改掉你的配置然后继续跑 —— 失败时尤其要列，
        // 它恰恰会先改配置再死在别处。
        for o in &r.overrides {
            if !quiet {
                println!("             {}", o.text);
            }
        }
        if !r.succeeded() {
            if !quiet {
                eprintln!("  log: {}", r.log.display());
            }
            // 失败的那一段**不记指纹**，否则下次会把一个没跑成的阶段当成
            // 「已完成且输入未变」而跳过。
            marks.remove(sname);
            let _ = fingerprint::save(case, &marks);
            bail!("stage {} failed", stage.program());
        }
        if let Some(want) = want {
            marks.insert(sname.to_string(), want);
        } else {
            marks.remove(sname);
        }
        fingerprint::save(case, &marks)?;
        if matches!(stage, Stage::Colm) {
            colm_case::clear_results_stale(case)
                .with_context(|| format!("cannot mark {} results current", case.display()))?;
        }
    }
    Ok(())
}

/// 内核的空间网格宏：`GRIDBASED` → `latlon`、`UNSTRUCTURED`、`CATCHMENT`；单点内核为 `None`。
fn kernel_grid_kind(kernel: &Kernel) -> Option<&'static str> {
    let has = |name: &str| kernel.manifest.macros.iter().any(|m| m == name);
    if has("GRIDBASED") {
        Some("latlon")
    } else if has("UNSTRUCTURED") {
        Some("unstructured")
    } else if has("CATCHMENT") {
        Some("catchment")
    } else {
        None
    }
}

/// 2026-10-21 起 `DEF_LC_X` 是每个地类一格的数组：不带下标的旧写法在 Fortran 里只改第 1 个地类，也不报错。
/// 两个引擎跑之前都先拦下（经模型版本运行的旧算例在迁移时已归到本站地类、写成带下标的形式）。
fn reject_bare_land_class_overrides(case_nml: &Path) -> Result<()> {
    let text = std::fs::read_to_string(case_nml)
        .with_context(|| format!("cannot read {}", case_nml.display()))?;
    let doc = colm_namelist::parse(&text)
        .with_context(|| format!("cannot parse {}", case_nml.display()))?;
    if let Some(name) = doc.paths().into_iter().find(|path| {
        colm_case::land_cover::is_class_array(path)
            && colm_case::land_cover::override_instance(path).is_none()
    }) {
        bail!(
            "{name} needs a land-class index: write {name}(lc) = value; a bare {name} would only \
             change land class 1"
        );
    }
    Ok(())
}

fn preflight_spatial_case(
    case_nml: &Path,
    kernel: &Kernel,
    only_stage: Option<Stage>,
) -> Result<()> {
    let Some(grid_kind) = kernel_grid_kind(kernel) else {
        return Ok(());
    };
    // 调参/不确定性分析的提示只在建空间算例时说一次；每次运行都打，日志末尾平白多一行。
    let text = std::fs::read_to_string(case_nml)
        .with_context(|| format!("cannot read {}", case_nml.display()))?;
    let doc = colm_namelist::parse(&text)
        .with_context(|| format!("cannot parse {}", case_nml.display()))?;
    let string = |name: &str| -> Result<PathBuf> {
        match doc.get(name) {
            Some(colm_namelist::Value::Str(value)) if !value.trim().is_empty() => {
                Ok(PathBuf::from(value))
            }
            Some(other) => bail!("{name} must be a non-empty path string, got {other}"),
            None => bail!("spatial case is missing {name}"),
        }
    };
    let mesh_field = if grid_kind == "catchment" {
        "DEF_CatchmentMesh_data"
    } else {
        "DEF_file_mesh"
    };
    // GRIDBASED 不存在网格文件时上游按 `DEF_GRIDBASED_*_res` 现造（`init_gridbased_mesh_grid`），
    // mksrfdata 照做；其余网格类型必须有文件。
    let mesh = match (grid_kind, doc.get(mesh_field)) {
        ("latlon", None) => None,
        _ => Some(string(mesh_field)?),
    };
    match mesh {
        Some(mesh) if grid_kind != "latlon" || mesh.is_file() => {
            colm_srfdata::mesh::inspect_spatial_input(&mesh, grid_kind)
                .with_context(|| format!("spatial preflight failed for {}", mesh.display()))?;
        }
        _ => eprintln!(
            "note: no GRIDBASED mesh file; mksrfdata builds the mesh from DEF_GRIDBASED_lon_res/lat_res"
        ),
    }
    let existing_surface = matches!(
        doc.get("USE_srfdata_from_larger_region"),
        Some(colm_namelist::Value::Bool(true))
    );
    let checks = [
        // The upstream regional-clipping branch reads its existing landdata,
        // not rawdata.  Requiring an unused rawdata tree blocks a valid run.
        (
            !existing_surface && only_stage != Some(Stage::Colm),
            "DEF_dir_rawdata",
            true,
        ),
        // mksrfdata has no forcing/runtime dependency.  A single surface stage
        // should remain runnable while the later model inputs are being staged.
        (
            only_stage != Some(Stage::MkSrfData),
            "DEF_dir_runtime",
            true,
        ),
        (
            only_stage != Some(Stage::MkSrfData),
            "DEF_forcing_namelist",
            false,
        ),
    ];
    for (needed, field, directory) in checks {
        if !needed {
            continue;
        }
        let path = string(field)?;
        let ready = if directory {
            path.is_dir()
        } else {
            path.is_file()
        };
        if !ready {
            bail!(
                "spatial preflight: {field} does not exist at {}",
                path.display()
            );
        }
    }
    if kernel
        .manifest
        .macros
        .iter()
        .any(|macro_name| macro_name == "GridRiverLakeFlow")
    {
        let unitcatchment = string("DEF_UnitCatchment_file")?;
        if !unitcatchment.is_file() {
            bail!(
                "spatial preflight: DEF_UnitCatchment_file does not exist at {}",
                unitcatchment.display()
            );
        }
    }
    Ok(())
}

fn land_cover_year(case_nml: &Path) -> Result<i32> {
    let text = std::fs::read_to_string(case_nml)
        .with_context(|| format!("cannot read {}", case_nml.display()))?;
    let doc = colm_namelist::parse(&text)
        .with_context(|| format!("cannot parse {}", case_nml.display()))?;
    let year = match doc.get("DEF_LC_YEAR") {
        Some(colm_namelist::Value::Int(value)) => *value,
        Some(other) => bail!("DEF_LC_YEAR must be an integer, got {other}"),
        None => match colm_schema::find("DEF_LC_YEAR").map(|field| field.default) {
            Some(colm_schema::Default::Integer(value)) => value,
            _ => bail!("DEF_LC_YEAR default is missing from the generated schema"),
        },
    };
    if !(0..=9999).contains(&year) {
        bail!("DEF_LC_YEAR {year} cannot be formatted as a four-digit land-cover year");
    }
    Ok(year as i32)
}

fn gridriver_restart_artifact(
    case_nml: &Path,
    out: &Path,
    case_name: &str,
    land_cover_year: i32,
) -> Result<Option<PathBuf>> {
    let text = std::fs::read_to_string(case_nml)
        .with_context(|| format!("cannot read {}", case_nml.display()))?;
    let document = colm_namelist::parse(&text)
        .with_context(|| format!("cannot parse {}", case_nml.display()))?;
    // `DEF_USE_GridRiverLakeFlow = .false.`：mkinidata 不写河道冷启动重启。
    match document.get("DEF_USE_GridRiverLakeFlow") {
        Some(colm_namelist::Value::Bool(false)) => return Ok(None),
        Some(colm_namelist::Value::Bool(true)) | None => {}
        Some(other) => bail!("DEF_USE_GridRiverLakeFlow must be logical, got {other}"),
    }
    let value = |field: &str, default: i32| match document.get(field) {
        Some(colm_namelist::Value::Int(value)) => i32::try_from(*value)
            .with_context(|| format!("{field} is outside CoLM's integer range")),
        Some(other) => bail!("{field} must be an integer, got {other}"),
        None => Ok(default),
    };
    let mut year = value("DEF_simulation_time%start_year", 2000)?;
    let month = value("DEF_simulation_time%start_month", 1)?;
    let day = value("DEF_simulation_time%start_day", 1)?;
    let mut seconds = value("DEF_simulation_time%start_sec", 0)?;
    ensure!(
        (0..=9999).contains(&year),
        "restart year must fit CoLM's filename convention"
    );
    ensure!((1..=12).contains(&month), "start month must be in 1..=12");
    ensure!(
        (0..=86_400).contains(&seconds),
        "start seconds must be in 0..=86400"
    );
    let mut lengths = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) {
        lengths[1] = 29;
    }
    ensure!(
        (1..=lengths[(month - 1) as usize]).contains(&day),
        "start day is outside its calendar month"
    );
    let mut julian_day = lengths[..(month - 1) as usize].iter().sum::<i32>() + day;
    if seconds == 86_400 {
        seconds = 0;
        julian_day += 1;
        let maximum = if lengths[1] == 29 { 366 } else { 365 };
        if julian_day > maximum {
            year += 1;
            julian_day = 1;
        }
    }
    let date = format!("{year:04}-{julian_day:03}-{seconds:05}");
    Ok(Some(out.join("restart").join(&date).join(format!(
        "{case_name}_restart_gridriver_{date}_lc{land_cover_year:04}.nc"
    ))))
}

fn validate_native_case_paths(case: &Path, name: &str) -> Result<()> {
    // Native file_restart/fileblock buffers are character(len=256). A truncated
    // extension makes MOD_Block find the dot in /.colm instead, aliasing members.
    // Reserve the longest common restart variant plus the vector block suffix.
    let restart = case
        .join("out")
        .join(name)
        .join("restart/9999-366-86400")
        .join(format!(
            "{name}_restart_gridriver_9999-366-86400_lc9999_w180_s90.nc"
        ));
    for path in [case.join("case.nml"), restart] {
        let bytes = path.to_string_lossy().len();
        if bytes > 256 {
            bail!(
                "native CoLM path exceeds the 256-byte limit ({bytes} bytes): {}\nuse a shorter project directory or case name; truncated restart paths can overwrite another member's output",
                path.display()
            );
        }
    }
    Ok(())
}

fn stage_artifacts(
    out: &Path,
    name: &str,
    lc_year: i32,
    spatial: bool,
    gridriver_restart: Option<&Path>,
) -> [(Stage, Vec<PathBuf>); 3] {
    let const_dir = out.join("restart/const");
    let lc = format!("lc{lc_year:04}");
    let mut mkinidata = if spatial {
        vec![const_dir.join(format!("{name}_restart_const_{lc}.nc"))]
    } else {
        vec![
            const_dir.join(format!("{name}_restart_const_{lc}_w180_s90.nc")),
            const_dir.join(format!("{name}_restart_const_{lc}.nc")),
        ]
    };
    if let Some(path) = gridriver_restart {
        mkinidata.push(path.to_owned());
    }
    let mksrfdata = if spatial {
        // Spatial mksrfdata is block/vector based; it never writes the
        // SinglePoint `srfdata.nc` aggregate.
        vec![out.join("landdata/block.nc"), out.join("landdata/pixel.nc")]
    } else {
        vec![out.join("landdata/srfdata.nc")]
    };
    [
        (Stage::MkSrfData, mksrfdata),
        (Stage::MkIniData, mkinidata),
        (Stage::Colm, vec![]),
    ]
}

fn stage_fingerprint_status(
    stage: Stage,
    artifacts: &[PathBuf],
    case_nml: &Path,
    out: &Path,
    marks: &std::collections::BTreeMap<String, fingerprint::Fingerprint>,
    kernel_id: &str,
    allow_unhashed_forcing_cache: bool,
) -> Result<(fingerprint::Fingerprint, bool, bool)> {
    let sname = stage.program();
    let want = fingerprint::compute(sname, case_nml, kernel_id)?;
    // 两个条件都要满足才跳过：指纹一致，**且**产物真的都在。
    let have_all = if stage == Stage::Colm {
        history_files(out).is_ok()
    } else {
        !artifacts.is_empty() && artifacts.iter().all(|path| path.is_file())
    };
    let current = (stage != Stage::Colm || allow_unhashed_forcing_cache)
        && have_all
        && !kernel_id.contains("forcing-content-excluded")
        && marks
            .get(sname)
            .is_some_and(|old| fingerprint::first_difference(old, &want).is_none());
    Ok((want, have_all, current))
}

pub(crate) fn case_is_current(
    case: &Path,
    kernel_id: &str,
    rust_identities: &RustPreprocessorIdentities,
) -> Result<bool> {
    let layout = Layout::new(case);
    let name = colm_case::case_name(&layout.case_nml())?;
    let out = layout.out().join(&name);
    let lc_year = land_cover_year(&layout.case_nml())?;
    let spatial = colm_case::is_spatial_case(&layout.case_nml())?;
    let marks = fingerprint::load(case);
    let gridriver_restart = kernel_id
        .split(";macros=")
        .nth(1)
        .and_then(|macros| macros.split(';').next())
        .is_some_and(|macros| {
            macros
                .split(',')
                .any(|macro_name| macro_name == "GridRiverLakeFlow")
        })
        .then(|| gridriver_restart_artifact(&layout.case_nml(), &out, &name, lc_year))
        .transpose()?
        .flatten();
    for (stage, artifacts) in
        stage_artifacts(&out, &name, lc_year, spatial, gridriver_restart.as_deref())
    {
        if !stage_fingerprint_status(
            stage,
            &artifacts,
            &layout.case_nml(),
            &out,
            &marks,
            &stage_kernel_identity(kernel_id, stage, rust_identities),
            true,
        )?
        .2
        {
            return Ok(false);
        }
    }
    Ok(true)
}

fn cmd_study_run(
    study_dir: &Path,
    kernel_dir: &Path,
    stream: bool,
    jobs: usize,
    retry_failed: bool,
    preprocessors: PreprocessorMode,
    engine: ModelEngine,
) -> Result<()> {
    let state = study::runner::run(
        study_dir,
        study::runner::RunOptions {
            kernel_dir,
            jobs,
            stream,
            retry_failed,
            preprocessors,
            engine,
        },
    )?;
    if !stream {
        println!("{}", serde_json::to_string(&state)?);
    }
    Ok(())
}

fn cmd_study_retry(study_dir: &Path, include_review: bool) -> Result<()> {
    println!(
        "{}",
        serde_json::to_string(&study::runner::retry(study_dir, include_review)?)?
    );
    Ok(())
}

fn cmd_study_apply(study_dir: &Path, member: &str, out: &Path, name: Option<String>) -> Result<()> {
    println!(
        "{}",
        serde_json::to_string(&study::runner::apply(
            study_dir,
            member,
            out,
            name.as_deref()
        )?)?
    );
    Ok(())
}

fn cmd_study_apply_preview(study_dir: &Path, member: &str) -> Result<()> {
    println!(
        "{}",
        serde_json::to_string(&study::runner::apply_preview(study_dir, member)?)?
    );
    Ok(())
}

// ---------------------------------------------------------------- metrics

/// 一个通量变量的评估结果，交给 GUI。
///
/// **连配对点一起给。** 界面要画三样东西：指标表、模型与观测的双线图、
/// 散点图，而它们用的是同一批配对结果。分三次跑等于把同一份 NetCDF
/// 读三遍，而且三者可能因为参数不一致而对不上。
#[derive(serde::Serialize)]
struct VarMetrics {
    /// 观测量的名字（`Qh` / `Qle` / …）
    name: String,
    /// 实际读的那个观测变量。**与 `name` 可以不同** —— 开了闭合订正时
    /// 读的是 `Qle_cor`。表里要写出来：拿哪一版观测比，决定了偏差的含义。
    obs_var: String,
    /// 模型 history 里的对应变量
    model_var: String,
    label_zh: String,
    label_en: String,
    units: String,
    /// 解码后的规范单位（纯 ASCII，比较/换算用）；`units` 是给人看的显示单位。
    canonical_units: String,
    /// `measured_only` 表示使用 qc==0；`finite_only` 表示源文件没有 QC。
    quality_control: String,
    n: usize,
    rmse: f64,
    mae: f64,
    bias: f64,
    r2: f64,
    correlation: f64,
    nse: f64,
    kge: f64,
    model_mean: f64,
    model_sd: f64,
    obs_mean: f64,
    obs_sd: f64,
    alpha: f64,
    beta: f64,
    /// KGE 的 β 不可信时的原因。**非空一定要显示** ——
    /// 藏起来等于给一个假指标。
    beta_warning: Option<String>,
    /// 配对之后的时刻（unix 秒），与下面两条等长
    #[serde(skip_serializing_if = "Option::is_none")]
    time: Option<Vec<i64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<Vec<f64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    obs: Option<Vec<f64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pair_source_n: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pair_n: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pair_downsampled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pair_gaps: Option<Vec<[i64; 2]>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pair_gaps_truncated: Option<bool>,
    /// history 实际输出频率（由标签反推，不是 nml 声明值）。
    output_frequency: String,
    /// 每条 history 记录代表的秒数（TIMESTEP 用算例步长，日/月/年用名义长度）。
    ///
    /// 研究把逐时/逐 step 的配对再按日/月平均时，覆盖率的分母由它和观测步长共同决定；
    /// 不能拿 QC 之后剩下的配对时刻反推（审计 P1-1）。
    model_step_seconds: i64,
    /// 观测文件**完整时间轴**的采样步长（秒），不是 QC 后可用时刻的间隔。
    obs_step_seconds: i64,
    /// 模型标签在区间里的位置（TIMESTEP/末条=end，其余=midpoint）。
    model_label_position: String,
    /// 观测标签在区间里的位置（start/end），以及依据。
    obs_label_position: String,
    obs_label_position_source: String,
    /// 日/月/年聚合的实际覆盖率（均值/最小/低于阈值的区间数）。
    #[serde(skip_serializing_if = "Option::is_none")]
    coverage: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    coverage_min: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    low_coverage_pairs: Option<usize>,
    /// 观测值在源文件里的单位（CSV 导入前的原始单位）与解码单位。
    #[serde(skip_serializing_if = "Option::is_none")]
    source_units: Option<String>,
    /// 源文件没有 `units` 属性，规范单位是假定的。
    units_assumed: bool,
    /// QC 来源种类：source / imported_generated / absent，以及人可读规则。
    qc_kind: String,
    qc_rule: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    qc_variable: Option<String>,
    /// 是否请求订正、实际用没用上（not_requested / applied / not_applied）。
    correction_requested: bool,
    correction_status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    correction_variable: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    correction_reason: Option<String>,
    /// 需要让用户看见的口径警告（频率与 nml 不符、标签位置是假设的、覆盖不足…）。
    warnings: Vec<String>,
    /// 这些时刻数字属于哪个钟（与 series/catalog/map 同一契约）。
    time_basis: time_basis::TimeBasisJson,
}

struct MetricsRequest<'a> {
    case: &'a Path,
    obs_path: &'a Path,
    spinup: usize,
    json: bool,
    corrected: bool,
    summary_only: bool,
    pair_vars: Vec<String>,
    pair_max_points: Option<usize>,
    from: Option<i64>,
    to: Option<i64>,
    /// 格点算例里的通量站：取站点所在那一格的模拟；单点算例是 `None`。
    point: Option<StationPoint>,
    /// 观测时间标签表示区间起点还是终点。`None` 时按文件属性自动识别。
    obs_label_position: Option<colm_hist::pair::ObsLabelPosition>,
    /// 只作交叉核对的 `DEF_HIST_FREQ` 声明值：运行结束后 nml 可能被改，
    /// 真正的输出频率由 history 标签反推。
    history_frequency: Option<colm_hist::schedule::HistoryFrequency>,
    /// 日/月/年聚合要求的最小有效观测覆盖率（0..=1）。
    min_coverage: f64,
}

/// 日/月/年聚合的最小有效观测覆盖率。
///
/// 0.5 沿用 study 的 `AGGREGATE_MIN_COVERAGE` 先例：低于一半的观测不足以
/// 代表整段均值，但 FLUXNET 的 `qc == 0` 样本本身就有缺口，要求 100%
/// 会让日尺度几乎无对可用。结果行会回传实际覆盖率，界面据此标“低支持”。
const DEFAULT_MIN_COVERAGE: f64 = 0.5;
/// 覆盖率低于这个值时在界面标“低支持”（但配对仍然保留）。
const LOW_COVERAGE_NOTICE: f64 = 0.9;

/// 区域里的通量站。格点算例按世界时（UTC）跑，PLUMBER2 的观测是当地标准时：配对前观测时间减去
/// `utc_offset_hours`（中国的站是 8）。单点算例本身就按当地时间跑，不用这一项。
#[derive(Debug, Clone, Copy, PartialEq)]
struct StationPoint {
    lon: f64,
    lat: f64,
    utc_offset_hours: f64,
}

#[derive(Debug, serde::Serialize)]
struct EvaluationAvailability {
    name: String,
    label_zh: String,
    label_en: String,
    units: String,
    model_var: String,
    obs_var: String,
    qc_var: Option<String>,
    quality_control: String,
    available: bool,
    missing_model: Vec<String>,
    missing_observation: Vec<String>,
}

fn evaluation_availability(
    variable: &colm_hist::obs::EvaluationVariable,
    hists: &[PathBuf],
    observation: &netcdf::File,
) -> EvaluationAvailability {
    let resolved = resolve_model_source(variable.model, hists);
    let missing_model = resolved.map(|_| Vec::new()).unwrap_or_else(|| {
        variable
            .model
            .required()
            .into_iter()
            .filter(|name| !history_has_variables(hists, &[*name]))
            .map(str::to_string)
            .collect()
    });
    evaluation_availability_row(variable, resolved, missing_model, observation)
}

fn evaluation_availability_row(
    variable: &colm_hist::obs::EvaluationVariable,
    resolved: Option<colm_hist::obs::ModelSource>,
    missing_model: Vec<String>,
    observation: &netcdf::File,
) -> EvaluationAvailability {
    let source = observation_source(variable, observation);
    let missing_observation = source
        .as_ref()
        .map(|_| Vec::new())
        .unwrap_or_else(|| missing_observation_sources(variable, observation));
    EvaluationAvailability {
        name: variable.observation.to_string(),
        label_zh: variable.label_zh.to_string(),
        label_en: variable.label_en.to_string(),
        units: variable.units.to_string(),
        model_var: resolved.unwrap_or(variable.model).label(),
        obs_var: source
            .as_ref()
            .map(|source| (*source).label().to_string())
            .unwrap_or_else(|| variable.observation.to_string()),
        qc_var: source
            .as_ref()
            .and_then(|source| (*source).qc_label().map(str::to_string))
            .or_else(|| variable.qc.map(str::to_string)),
        quality_control: if source
            .as_ref()
            .map(|source| (*source).measured_qc())
            .unwrap_or(variable.qc.is_some())
        {
            "measured_only"
        } else {
            "finite_only"
        }
        .to_string(),
        available: missing_model.is_empty() && source.is_some(),
        missing_model,
        missing_observation,
    }
}

#[derive(Debug, Clone, Copy)]
enum ObservationSource {
    Direct {
        label: &'static str,
        qc_label: Option<&'static str>,
        measured_qc: bool,
    },
    DerivedUrbanRnet {
        label: &'static str,
        qc_label: Option<&'static str>,
        measured_qc: bool,
    },
}

impl ObservationSource {
    fn label(self) -> &'static str {
        match self {
            Self::Direct { label, .. } | Self::DerivedUrbanRnet { label, .. } => label,
        }
    }

    fn qc_label(self) -> Option<&'static str> {
        match self {
            Self::Direct { qc_label, .. } | Self::DerivedUrbanRnet { qc_label, .. } => qc_label,
        }
    }

    fn measured_qc(self) -> bool {
        match self {
            Self::Direct { measured_qc, .. } | Self::DerivedUrbanRnet { measured_qc, .. } => {
                measured_qc
            }
        }
    }
}

fn observation_source(
    variable: &colm_hist::obs::EvaluationVariable,
    observation: &netcdf::File,
) -> Option<ObservationSource> {
    if observation.variable(variable.observation).is_some()
        && variable
            .qc
            .is_none_or(|qc| observation.variable(qc).is_some())
    {
        return Some(ObservationSource::Direct {
            label: variable.observation,
            qc_label: variable.qc,
            measured_qc: variable.qc.is_some(),
        });
    }
    let components = colm_hist::obs::derived_observation_components(variable.observation)?;
    let qcs = colm_hist::obs::derived_observation_qc(variable.observation)?;
    if components
        .iter()
        .chain(qcs.iter())
        .all(|name| observation.variable(name).is_some())
    {
        Some(ObservationSource::DerivedUrbanRnet {
            label: colm_hist::obs::derived_observation_label(variable.observation)
                .unwrap_or(variable.observation),
            qc_label: Some("component_qc"),
            measured_qc: true,
        })
    } else {
        None
    }
}

fn missing_observation_sources(
    variable: &colm_hist::obs::EvaluationVariable,
    observation: &netcdf::File,
) -> Vec<String> {
    let mut missing = Vec::new();
    if observation.variable(variable.observation).is_none() {
        missing.push(variable.observation.to_string());
    }
    if let Some(qc) = variable.qc.filter(|qc| observation.variable(qc).is_none()) {
        missing.push(qc.to_string());
    }
    if let (Some(components), Some(qcs)) = (
        colm_hist::obs::derived_observation_components(variable.observation),
        colm_hist::obs::derived_observation_qc(variable.observation),
    ) {
        missing.extend(
            components
                .into_iter()
                .chain(qcs)
                .filter(|name| observation.variable(name).is_none())
                .map(str::to_string),
        );
        missing.sort();
        missing.dedup();
    }
    missing
}

fn resolve_model_source(
    source: colm_hist::obs::ModelSource,
    hists: &[PathBuf],
) -> Option<colm_hist::obs::ModelSource> {
    use colm_hist::obs::ModelSource;
    match source {
        ModelSource::Alternative {
            preferred,
            fallback,
        } => resolve_model_source(*preferred, hists)
            .or_else(|| resolve_model_source(*fallback, hists)),
        other => other
            .required_alternatives()
            .into_iter()
            .any(|required| history_has_variables(hists, &required))
            .then_some(other),
    }
}

fn evaluation_plan_availability(
    variable: &colm_hist::obs::EvaluationVariable,
    model_available: &dyn Fn(&str) -> bool,
    observation: &netcdf::File,
) -> EvaluationAvailability {
    let resolved = resolve_model_source_planned(variable.model, model_available);
    let missing_model = resolved.map(|_| Vec::new()).unwrap_or_else(|| {
        variable
            .model
            .required()
            .into_iter()
            .filter(|name| !model_available(name))
            .map(str::to_string)
            .collect()
    });
    evaluation_availability_row(variable, resolved, missing_model, observation)
}

fn resolve_model_source_planned(
    source: colm_hist::obs::ModelSource,
    model_available: &dyn Fn(&str) -> bool,
) -> Option<colm_hist::obs::ModelSource> {
    use colm_hist::obs::ModelSource;
    match source {
        ModelSource::Alternative {
            preferred,
            fallback,
        } => resolve_model_source_planned(*preferred, model_available)
            .or_else(|| resolve_model_source_planned(*fallback, model_available)),
        other => other
            .required_alternatives()
            .into_iter()
            .any(|required| required.iter().all(|name| model_available(name)))
            .then_some(other),
    }
}

fn planned_history_variables(
    case_nml: &Path,
    kernel_dir: &Path,
) -> Result<std::collections::BTreeSet<String>> {
    // 只用到清单里的宏。
    let kernel = Kernel::open_manifest(kernel_dir)?;
    let macros = kernel
        .manifest
        .macros
        .iter()
        .map(String::as_str)
        .collect::<std::collections::BTreeSet<_>>();
    let text = std::fs::read_to_string(case_nml)
        .with_context(|| format!("cannot read {}", case_nml.display()))?;
    let doc = colm_namelist::parse(&text)
        .with_context(|| format!("cannot parse {}", case_nml.display()))?;
    let truth = |path: &str| -> bool {
        match doc.get(path) {
            Some(colm_namelist::Value::Bool(value)) => *value,
            _ => matches!(
                colm_schema::find(path).map(|field| field.default),
                Some(colm_schema::Default::Logical(true))
            ),
        }
    };
    let gate_truth = |path: &str| -> Option<bool> { colm_schema::find(path).map(|_| truth(path)) };
    Ok(colm_hist::all()
        .iter()
        .filter(|var| var.macros.iter().all(|cond| cond.holds(&macros)))
        .filter(|var| {
            var.runtime
                .is_none_or(|expr| colm_hist::eval_runtime_gate(expr, &gate_truth) == Some(true))
        })
        .filter(|var| {
            let switch = format!("DEF_hist_vars%{}", var.name);
            colm_schema::find(&switch).is_none_or(|_| truth(&switch))
        })
        .map(|var| format!("f_{}", var.name))
        .collect())
}

fn cmd_evaluation_catalog(case: &Path, obs_path: &Path) -> Result<()> {
    let layout = Layout::new(case);
    let name = colm_case::case_name(&layout.case_nml())?;
    let hists = history_files(&layout.out().join(&name))?;
    let observation =
        netcdf::open(obs_path).with_context(|| format!("cannot open {}", obs_path.display()))?;
    let rows = colm_hist::obs::EVALUATION_VARIABLES
        .iter()
        .map(|variable| evaluation_availability(variable, &hists, &observation))
        .collect::<Vec<_>>();
    println!("{}", serde_json::to_string(&rows)?);
    Ok(())
}

fn evaluation_plan_rows(
    case_nml: &Path,
    obs_path: &Path,
    kernel_dir: &Path,
) -> Result<Vec<EvaluationAvailability>> {
    let planned = planned_history_variables(case_nml, kernel_dir)?;
    let observation =
        netcdf::open(obs_path).with_context(|| format!("cannot open {}", obs_path.display()))?;
    Ok(colm_hist::obs::EVALUATION_VARIABLES
        .iter()
        .map(|variable| {
            evaluation_plan_availability(variable, &|name| planned.contains(name), &observation)
        })
        .collect())
}

fn cmd_evaluation_plan(case: &Path, obs_path: &Path, kernel_dir: &Path) -> Result<()> {
    let rows = evaluation_plan_rows(&Layout::new(case).case_nml(), obs_path, kernel_dir)?;
    println!("{}", serde_json::to_string(&rows)?);
    Ok(())
}

fn model_values(
    source: colm_hist::obs::ModelSource,
    data: &std::collections::BTreeMap<String, Vec<f64>>,
) -> Option<Vec<f64>> {
    use colm_hist::obs::ModelSource;
    match source {
        ModelSource::Direct { variable, scale } => Some(
            data.get(variable)?
                .iter()
                .map(|value| value * scale)
                .collect(),
        ),
        ModelSource::Difference {
            minuend,
            subtrahend,
            scale,
        } => {
            let (a, b) = (data.get(minuend)?, data.get(subtrahend)?);
            (a.len() == b.len()).then(|| a.iter().zip(b).map(|(a, b)| (a - b) * scale).collect())
        }
        ModelSource::Sum { variables, scale } => {
            let first = data.get(*variables.first()?)?;
            let mut out = vec![0.0; first.len()];
            for variable in variables {
                let values = data.get(*variable)?;
                if values.len() != out.len() {
                    return None;
                }
                for (sum, value) in out.iter_mut().zip(values) {
                    *sum += value;
                }
            }
            Some(out.into_iter().map(|value| value * scale).collect())
        }
        ModelSource::SumDifference {
            positive,
            negative,
            scale,
        } => {
            let first = positive.first().or_else(|| negative.first())?;
            let mut out = vec![0.0; data.get(*first)?.len()];
            for variable in positive {
                let values = data.get(*variable)?;
                if values.len() != out.len() {
                    return None;
                }
                for (sum, value) in out.iter_mut().zip(values) {
                    *sum += value;
                }
            }
            for variable in negative {
                let values = data.get(*variable)?;
                if values.len() != out.len() {
                    return None;
                }
                for (sum, value) in out.iter_mut().zip(values) {
                    *sum -= value;
                }
            }
            Some(out.into_iter().map(|value| value * scale).collect())
        }
        ModelSource::Alternative {
            preferred,
            fallback,
        } => {
            let preferred_present = preferred
                .required()
                .into_iter()
                .all(|name| data.contains_key(name));
            if preferred_present {
                model_values(*preferred, data)
            } else {
                model_values(*fallback, data)
            }
        }
    }
}

fn normalized_metric_window(
    model_minutes: &[f64],
    normalized_seconds: &[f64],
    from: Option<i64>,
    to: Option<i64>,
) -> Result<Option<colm_hist::pair::TimeWindow>> {
    if from.is_none() && to.is_none() {
        return Ok(None);
    }
    if from.zip(to).is_some_and(|(from, to)| from >= to) {
        bail!("metric --from must be earlier than --to");
    }
    let unix = colm_hist::time::unix_seconds(model_minutes);
    let offset = unix
        .first()
        .zip(normalized_seconds.first())
        .map(|(unix, normalized)| *unix as f64 - *normalized)
        .unwrap_or(0.0);
    Ok(Some(colm_hist::pair::TimeWindow {
        from: from.map_or(f64::NEG_INFINITY, |value| value as f64 - offset),
        to: to.map_or(f64::INFINITY, |value| value as f64 - offset),
    }))
}

fn parse_obs_label_position(value: &str) -> Result<colm_hist::pair::ObsLabelPosition> {
    match value.trim().to_ascii_lowercase().as_str() {
        "start" => Ok(colm_hist::pair::ObsLabelPosition::Start),
        "end" => Ok(colm_hist::pair::ObsLabelPosition::End),
        other => bail!("--obs-label-position must be start or end, got {other:?}"),
    }
}

fn obs_label_position_name(position: colm_hist::pair::ObsLabelPosition) -> &'static str {
    match position {
        colm_hist::pair::ObsLabelPosition::Start => "start",
        colm_hist::pair::ObsLabelPosition::End => "end",
    }
}

fn history_frequency_name(frequency: colm_hist::schedule::HistoryFrequency) -> &'static str {
    use colm_hist::schedule::HistoryFrequency;
    match frequency {
        HistoryFrequency::None => "none",
        HistoryFrequency::Timestep => "timestep",
        HistoryFrequency::Hourly => "hourly",
        HistoryFrequency::Daily => "daily",
        HistoryFrequency::Monthly => "monthly",
        HistoryFrequency::Yearly => "yearly",
    }
}

/// 每条 history 记录代表的秒数。日/月/年只是覆盖率分母用的名义长度；
/// TIMESTEP 用算例步长，取不到时按半小时（CoLM 的默认 timestep）。
fn history_step_seconds(
    frequency: colm_hist::schedule::HistoryFrequency,
    timestep_seconds: Option<i64>,
) -> i64 {
    use colm_hist::schedule::HistoryFrequency;
    match frequency {
        HistoryFrequency::None | HistoryFrequency::Timestep => timestep_seconds.unwrap_or(1800),
        HistoryFrequency::Hourly => 3600,
        HistoryFrequency::Daily => 86_400,
        HistoryFrequency::Monthly => 30 * 86_400,
        HistoryFrequency::Yearly => 365 * 86_400,
    }
}

fn history_pair_mode(
    frequency: colm_hist::schedule::HistoryFrequency,
) -> colm_hist::pair::PairMode {
    use colm_hist::schedule::HistoryFrequency;
    match frequency {
        HistoryFrequency::None | HistoryFrequency::Timestep => colm_hist::pair::PairMode::Timestep,
        HistoryFrequency::Hourly => colm_hist::pair::PairMode::Hourly,
        HistoryFrequency::Daily => colm_hist::pair::PairMode::Daily,
        HistoryFrequency::Monthly => colm_hist::pair::PairMode::Monthly,
        HistoryFrequency::Yearly => colm_hist::pair::PairMode::Yearly,
    }
}

fn model_label_position_name(frequency: colm_hist::schedule::HistoryFrequency) -> &'static str {
    match colm_hist::timeline::frequency_label_position(frequency) {
        colm_hist::timeline::ModelLabelPosition::Start => "start",
        colm_hist::timeline::ModelLabelPosition::Mid => "midpoint",
        colm_hist::timeline::ModelLabelPosition::End => "end",
    }
}

/// history 的时间标签必须是整分钟（`minutes since 1900-1-1 0:0:0`）。
fn history_labels_minutes(time: &[f64]) -> Result<Vec<i64>> {
    time.iter()
        .map(|value| {
            ensure!(
                value.is_finite(),
                "history time axis has a non-finite label"
            );
            let rounded = value.round();
            ensure!(
                (value - rounded).abs() < 1e-6,
                "history time label {value} is not a whole minute"
            );
            Ok(rounded as i64)
        })
        .collect()
}

/// `case.nml` 里能给区间重建用的东西：时间步长与 history 起点。
///
/// **不拿 nml 的频率/窗口当权威**：运行结束后用户可能改过算例配置，
/// 输出频率由 history 标签反推；窗口起点只用于钳制首条记录，并对明显
/// 不一致的情况给出警告，而不是悄悄按错误的 nml 截断区间。
struct HistorySchedule {
    timestep_seconds: Option<i64>,
    history_start_tick: Option<i64>,
    declared_frequency: Option<colm_hist::schedule::HistoryFrequency>,
    warnings: Vec<String>,
}

fn history_schedule(case: &Path) -> Result<HistorySchedule> {
    let mut out = HistorySchedule {
        timestep_seconds: None,
        history_start_tick: None,
        declared_frequency: None,
        warnings: Vec::new(),
    };
    let path = Layout::new(case).case_nml();
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) => {
            out.warnings.push(format!(
                "读不到 {}（{error}）；history 区间起点按名义边界推断",
                path.display()
            ));
            return Ok(out);
        }
    };
    let document =
        colm_namelist::parse(&text).with_context(|| format!("cannot parse {}", path.display()))?;
    if let Some(colm_namelist::Value::Str(value)) = document.get("DEF_HIST_FREQ") {
        match colm_hist::schedule::HistoryFrequency::parse(value) {
            Ok(colm_hist::schedule::HistoryFrequency::None) => {}
            Ok(frequency) => out.declared_frequency = Some(frequency),
            Err(error) => out.warnings.push(format!(
                "DEF_HIST_FREQ 无法识别（{error}）；输出频率改由 history 标签判断"
            )),
        }
    }
    let number = |field: &str| document.get(field).and_then(colm_namelist::Value::as_f64);
    let whole = |field: &str| number(field).map(|value| value.round() as i64);
    let date = |prefix: &str| -> Option<(i32, usize, usize, i32)> {
        Some((
            i32::try_from(whole(&format!("{prefix}_year"))?).ok()?,
            usize::try_from(whole(&format!("{prefix}_month"))?).ok()?,
            usize::try_from(whole(&format!("{prefix}_day"))?).ok()?,
            i32::try_from(whole(&format!("{prefix}_sec"))?).ok()?,
        ))
    };
    if let Some(timestep) = number("DEF_simulation_time%timestep") {
        if timestep.is_finite()
            && timestep > 0.0
            && timestep.fract() == 0.0
            && timestep <= i64::MAX as f64
        {
            out.timestep_seconds = Some(timestep as i64);
        } else {
            out.warnings.push(format!(
                "DEF_simulation_time%timestep = {timestep} 不能当作 history 输出步长；TIMESTEP 频率将用标签间隔推断"
            ));
        }
    }
    let Some(start) = date("DEF_simulation_time%start") else {
        return Ok(out);
    };
    let start_tick =
        match colm_hist::timeline::civil_tick_seconds(start.0, start.1, start.2, start.3) {
            Ok(tick) => tick,
            Err(error) => {
                out.warnings.push(format!(
                    "case.nml 的模拟起点不可用（{error}）；history 区间起点按名义边界推断"
                ));
                return Ok(out);
            }
        };
    // 预热期不写 history（`itstamp <= ptstamp` 只清累加器）：history 首条记录
    // 的真实区间从预热截止时刻开始。
    let spinup_year = whole("DEF_simulation_time%spinup_year").unwrap_or(0);
    out.history_start_tick = if spinup_year > 0 {
        let spinup = (
            i32::try_from(spinup_year).unwrap_or(0),
            usize::try_from(whole("DEF_simulation_time%spinup_month").unwrap_or(1)).unwrap_or(1),
            usize::try_from(whole("DEF_simulation_time%spinup_day").unwrap_or(1)).unwrap_or(1),
            i32::try_from(whole("DEF_simulation_time%spinup_sec").unwrap_or(0)).unwrap_or(0),
        );
        match colm_hist::timeline::civil_tick_seconds(spinup.0, spinup.1, spinup.2, spinup.3) {
            Ok(tick) => Some(tick.max(start_tick)),
            Err(error) => {
                out.warnings.push(format!(
                    "case.nml 的预热截止时刻不可用（{error}）；history 区间起点按模拟起点处理"
                ));
                Some(start_tick)
            }
        }
    } else {
        Some(start_tick)
    };
    Ok(out)
}

/// 观测时间轴必须是严格递增的规则网格；聚合按整步取样，所以步长还要整除一小时。
fn observation_step_seconds(seconds: &[f64]) -> Result<f64> {
    ensure!(
        seconds.len() >= 2,
        "observation time axis needs at least two records"
    );
    ensure!(
        seconds.iter().all(|value| value.is_finite()),
        "observation time axis has non-finite timestamps"
    );
    ensure!(
        seconds.windows(2).all(|pair| pair[0] < pair[1]),
        "observation time axis must be strictly increasing; reorder the observation file or its declared time offset"
    );
    let step = seconds
        .windows(2)
        .map(|pair| pair[1] - pair[0])
        .fold(f64::INFINITY, f64::min);
    ensure!(
        (1.0..=3600.0).contains(&step),
        "observation step {step} s is outside the supported 1..=3600 s range"
    );
    for window in seconds.windows(2) {
        let gap = window[1] - window[0];
        let whole = gap / step;
        ensure!(
            (whole - whole.round()).abs() < 1e-6,
            "observation time axis has a {gap} s gap that is not a multiple of the {step} s step"
        );
    }
    let per_hour = 3600.0 / step;
    ensure!(
        (per_hour - per_hour.round()).abs() < 1e-9,
        "observation step {step} s does not divide an hour; interval pairing needs a regular sub-hourly grid"
    );
    Ok(step)
}

/// 观测时间标签表示区间起点还是终点。
///
/// 这是**数据产品语义**，不能由模型输出频率推出来：FLUXNET2015/PLUMBER2 的
/// 半小时标签是区间起点（CN-Cng 小时输出取 (t−1800,t) 才复现 design.md §2.8
/// 的 R²=0.985）；Urban-PLUMBER 的标签是区间终点（AU-Preston TIMESTEP 运行
/// 同标签 Rnet r=0.999，±30 分钟掉到 0.93）。识别不了时按 FLUXNET 约定取
/// 起点并在结果里带 warning，绝不静默。
fn detect_obs_label_position(
    file: &netcdf::File,
) -> (colm_hist::pair::ObsLabelPosition, &'static str) {
    use colm_hist::pair::ObsLabelPosition;
    let text = |name: &str| -> Option<String> {
        match file.attribute(name)?.value().ok()? {
            netcdf::AttributeValue::Str(value) => Some(value),
            _ => None,
        }
    };
    if let Some(declared) = text("obs_time_label_position") {
        match declared.trim().to_ascii_lowercase().as_str() {
            "start" => return (ObsLabelPosition::Start, "file_attribute"),
            "end" => return (ObsLabelPosition::End, "file_attribute"),
            _ => {}
        }
    }
    let description = ["project", "title", "summary", "source"]
        .into_iter()
        .filter_map(text)
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    if description.contains("urban-plumber") || description.contains("urban plumber") {
        return (ObsLabelPosition::End, "product_urban_plumber");
    }
    if description.contains("plumber2")
        || description.contains("fluxnet2015")
        || file.attribute("Fluxnet_dataset_version").is_some()
    {
        return (ObsLabelPosition::Start, "product_fluxnet2015");
    }
    (ObsLabelPosition::Start, "assumed_start_unknown_product")
}

/// 把解码层的 QC/订正状态翻成指标行可直接显示的稳定字符串。
///
/// `qc_rule`/`correction_reason` 是给人看的说明（界面 tooltip、报告 CSV），
/// 状态码保持 ASCII 稳定串，前端再翻中英。
fn observation_semantics(
    decoded: &observation_input::DecodedObs,
) -> (String, String, Option<String>, Option<String>) {
    let qc_rule = match &decoded.qc_provenance {
        observation_input::QcProvenance::Source { variable } => {
            format!("{variable} == 0 视为实测")
        }
        observation_input::QcProvenance::ImportedGenerated { variable, rule } => {
            format!("{variable}: {rule}")
        }
        observation_input::QcProvenance::Absent => "文件没有 QC，全部有限值参与".to_string(),
    };
    match &decoded.correction {
        observation_input::CorrectionStatus::NotRequested => {
            (qc_rule, "not_requested".to_string(), None, None)
        }
        observation_input::CorrectionStatus::Applied { variable } => {
            (qc_rule, "applied".to_string(), Some(variable.clone()), None)
        }
        observation_input::CorrectionStatus::NotApplied { requested, reason } => (
            qc_rule,
            "not_applied".to_string(),
            None,
            Some(format!("{requested}: {reason}")),
        ),
    }
}

/// history 的 time 轴必须是我们认识的模型钟（`minutes since 1900-1-1 0:0:0`）。
///
/// 读成别的单位（或带非公历 calendar）会把整条轴平移/缩放，而界面上什么都
/// 看不出来 —— 这是配对前必须拦住的一类静默错误。
fn ensure_history_time_units(hists: &[PathBuf]) -> Result<()> {
    let primary = primary_history_files(hists);
    let first = primary.first().with_context(|| "no history files")?;
    let file = netcdf::open(first).with_context(|| format!("cannot open {}", first.display()))?;
    let units = variable_units(&file, "time")
        .with_context(|| format!("time:units in {} is not a string", first.display()))?;
    let normalized = units.trim().to_ascii_lowercase();
    ensure!(
        normalized.starts_with("minutes since 1900-1-1")
            || normalized.starts_with("minutes since 1900-01-01"),
        "history time units {units:?} are not the CoLM `minutes since 1900-1-1 0:0:0` model clock; interval pairing needs the model clock"
    );
    if let Some(calendar) = file
        .variable("time")
        .and_then(|variable| variable.attribute_value("calendar"))
        .and_then(|value| value.ok())
    {
        ensure!(
            matches!(calendar, netcdf::AttributeValue::Str(ref value) if matches!(value.as_str(), "standard" | "gregorian" | "proleptic_gregorian")),
            "history time axis declares an unsupported calendar"
        );
    }
    Ok(())
}

fn ensure_metric_pair_lengths(
    source_label: &str,
    model_time_len: usize,
    model_value_len: usize,
    obs_label: &str,
    obs_time_len: usize,
    obs_value_len: usize,
    obs_qc_len: usize,
) -> Result<()> {
    if model_value_len != model_time_len {
        bail!(
            "model history source {source_label} has {model_value_len} values for {model_time_len} time steps"
        );
    }
    if obs_value_len != obs_time_len || obs_qc_len != obs_time_len {
        bail!("observation target {obs_label} has inconsistent time/value/QC lengths");
    }
    Ok(())
}

fn compute_metric_rows(request: MetricsRequest<'_>) -> Result<Vec<VarMetrics>> {
    let MetricsRequest {
        case,
        obs_path,
        spinup,
        json,
        corrected,
        summary_only,
        pair_vars,
        pair_max_points,
        from,
        to,
        point,
        obs_label_position,
        history_frequency: declared_frequency,
        min_coverage,
    } = request;
    ensure!(
        (0.0..=1.0).contains(&min_coverage),
        "--min-coverage must be within 0..=1, got {min_coverage}"
    );
    validate_pair_vars(&pair_vars)?;
    let layout = Layout::new(case);
    let name = colm_case::case_name(&layout.case_nml())?;
    let hists = history_files(&layout.out().join(&name))?;
    ensure_history_time_units(&hists)?;

    // Open every NetCDF file once. The previous implementation reopened every one
    // of 132 monthly history files for each flux, turning an AT-Neu evaluation into
    // minutes of native-I/O setup rather than numerical work.
    let obs_file =
        netcdf::open(obs_path).with_context(|| format!("cannot open {}", obs_path.display()))?;
    // calendar 检查与预检共用同一个入口：noleap/360_day 不能按公历固定秒数静默换算。
    crate::observation_input::ensure_standard_calendar(&obs_file, obs_path, "time")?;
    let mut o_t = read_file_1d(&obs_file, obs_path, "time")?;
    let selected = colm_hist::obs::EVALUATION_VARIABLES
        .iter()
        .filter(|variable| {
            pair_vars.is_empty()
                || pair_vars
                    .iter()
                    // 研究预检按大小写不敏感认目标变量，这里原来精确比较：填 `qle` 能建研究，
                    // 每个成员跑完才在评价阶段全部 infeasible（GUI 审查 B-01）。
                    .any(|wanted| wanted.eq_ignore_ascii_case(variable.observation))
        })
        .filter_map(|variable| {
            let available = evaluation_availability(variable, &hists, &obs_file);
            available.available.then(|| {
                (
                    *variable,
                    resolve_model_source(variable.model, &hists).unwrap(),
                )
            })
        })
        .collect::<Vec<_>>();
    let mut wanted = std::collections::BTreeSet::from(["time"]);
    for (_, source) in &selected {
        wanted.extend(source.required());
    }
    let wanted = wanted.into_iter().collect::<Vec<_>>();
    let mut model_data =
        read_history_many_at(&hists, &wanted, point.map(|point| (point.lon, point.lat)))?;
    let m_t = model_data.remove("time").expect("time was requested");
    // 观测的 time 原点可能在年中（AU-Preston 是 2003-08-12 03:30），
    // 必须按完整日期时间换算；只取年份会把序列错配几个月。
    let units = variable_units(&obs_file, "time")
        .with_context(|| format!("time:units in {} is not a string", obs_path.display()))?;
    let basis = time_basis::resolve(case)?;
    let obs_units = colm_hist::time::parse_time_units(&units)
        .with_context(|| format!("unsupported observation time units {units:?}"))?;
    // 观测 time 值的存储单位（seconds/minutes/hours/days）先统一成秒；配对、
    // 覆盖率与图轴都在秒域里算，单位因子只在这里出现一次。
    if obs_units.unit_seconds != 1.0 {
        for value in &mut o_t {
            *value *= obs_units.unit_seconds;
        }
    }
    // 格点算例里通量站按当地标准时观测、模型按 UTC：把观测钟面读数移到与模型同一钟面。
    if let Some(point) = point {
        for value in &mut o_t {
            *value -= point.utc_offset_hours * 3600.0;
        }
    }
    // 观测原点自带的 UTC 偏移与模型基准一起进入换算；模型是地方时且偏移未知时，
    // 带非零偏移的原点会在这里明确报错，不再静默丢掉偏移。
    let m_sec = colm_hist::time::model_seconds_from_basis(&m_t, &obs_units, basis.0)
        .with_context(|| format!("unsupported observation time units {units:?}"))?;
    let basis_json = time_basis::json(basis.0, basis.1);
    // 观测时间轴与标签位置是配对的输入语义：步长用来核覆盖率，标签位置
    // 决定每个样本覆盖 [t, t+step) 还是 [t−step, t)。
    let obs_step = observation_step_seconds(&o_t)?;
    let (obs_label_position, obs_label_position_source) = match obs_label_position {
        Some(position) => (position, "explicit"),
        None => detect_obs_label_position(&obs_file),
    };
    // 输出频率由 history 标签反推（nml 只作交叉核对/步长与起点来源），
    // 这样运行结束后被改过的 case.nml 不会把区间配错。
    let schedule = history_schedule(case)?;
    let mut metric_warnings = schedule.warnings.clone();
    let labels = history_labels_minutes(&m_t)?;
    let resolution = colm_hist::timeline::classify_frequency(
        &labels,
        declared_frequency.or(schedule.declared_frequency),
        schedule.timestep_seconds,
    )?;
    if labels.len() == 1 && declared_frequency.is_none() {
        metric_warnings.push(
            "history 只有一条记录，输出频率采用算例声明；请核对生成此文件时的配置".to_string(),
        );
    }
    if let Some(declared) = resolution.declared {
        if declared != resolution.frequency {
            metric_warnings.push(format!(
                "case.nml 声明 DEF_HIST_FREQ = {}，history 标签显示是 {}；按 history 为准",
                history_frequency_name(declared),
                history_frequency_name(resolution.frequency)
            ));
        }
    }
    let mut intervals = colm_hist::timeline::record_intervals(
        &labels,
        resolution.frequency,
        schedule.timestep_seconds,
        schedule.history_start_tick,
    )?;
    if let (Some(start), Some(first)) = (schedule.history_start_tick, intervals.first()) {
        if start > first.end_tick_seconds {
            // nml 的起点晚于首条 history 记录：这份 nml 不是产生这份 history 的那次配置。
            metric_warnings.push(
                "case.nml 的模拟起点晚于首条 history 记录（配置被改过？）；区间起点改按名义边界推断"
                    .to_string(),
            );
            intervals = colm_hist::timeline::record_intervals(
                &labels,
                resolution.frequency,
                schedule.timestep_seconds,
                None,
            )?;
        }
    }
    if intervals.len() != m_t.len() {
        bail!(
            "history 标签重建出 {} 个输出区间，但时间轴有 {} 条记录",
            intervals.len(),
            m_t.len()
        );
    }
    // 区间端点是 1900 起秒；观测配对用「相对观测原点的秒」，两者只差一个平移。
    // 这个平移取自现有时间轴换算的第一个点，C3 引入 time basis 后仍然成立。
    let origin_seconds = m_t
        .first()
        .zip(m_sec.first())
        .map(|(minutes, seconds)| *minutes * 60.0 - *seconds)
        .unwrap_or(0.0);
    let records = intervals
        .iter()
        .map(|interval| colm_hist::pair::IntervalRecord {
            label_seconds: interval.label_minutes as f64 * 60.0 - origin_seconds,
            begin_seconds: interval.begin_tick_seconds as f64 - origin_seconds,
            end_seconds: interval.end_tick_seconds as f64 - origin_seconds,
        })
        .collect::<Vec<_>>();
    let unix = colm_hist::time::unix_seconds(&m_t);
    let metric_window = normalized_metric_window(&m_t, &m_sec, from, to)?;
    let by_sec = if json && !summary_only {
        Some(
            m_sec
                .iter()
                .zip(unix)
                .map(|(seconds, unix)| (*seconds as i64, unix))
                .collect::<std::collections::BTreeMap<_, _>>(),
        )
    } else {
        None
    };

    if !json {
        println!(
            "{:<10} {:>7} {:>8} {:>9} {:>7} {:>9}",
            "obs var", "n", "RMSE", "bias", "R2", "KGE"
        );
    }
    let mut rows: Vec<VarMetrics> = Vec::new();
    let mut insufficient_pairs = Vec::new();
    let mut computed = 0usize;
    for (variable, source) in selected {
        let o_name = variable.observation;
        // 值/单位/QC/订正走同一个解码入口：packing 在原始域解、单位不支持就拒绝、
        // 生成的 QC 掩码不再冒充实测质量、订正变量缺失不再静默回退。
        let decoded = observation_input::decode(
            &obs_file,
            obs_path,
            &variable,
            &observation_input::ObsDecodeRequest {
                corrected,
                label_position: obs_label_position,
            },
        )
        .with_context(|| {
            format!(
                "observation target {o_name} cannot be decoded from {}",
                obs_path.display()
            )
        })?;
        let Some(obs_data) = decoded else {
            continue;
        };
        let m_v = model_values(source, &model_data).ok_or_else(|| {
            anyhow::anyhow!(
                "model history source {} is incomplete or has inconsistent lengths",
                source.label()
            )
        })?;
        ensure_metric_pair_lengths(
            &source.label(),
            m_sec.len(),
            m_v.len(),
            &obs_data.label,
            o_t.len(),
            obs_data.values.len(),
            obs_data.qc.len(),
        )?;
        let s = colm_hist::pair::ObsSeries {
            seconds: &o_t,
            values: &obs_data.values,
            qc: &obs_data.qc,
            label_position: obs_label_position,
            step_seconds: obs_step,
        };
        // 配对以每条模型记录的真实输出区间为准：小时/日内聚合、末段部分区间、
        // DAILY/MONTHLY/YEARLY 的整段均值都在这里统一处理。
        let pairing = colm_hist::pair::pair_intervals(
            &records,
            &m_v,
            &s,
            &colm_hist::pair::PairOptions {
                spinup,
                window: metric_window,
                min_coverage,
                mode: history_pair_mode(resolution.frequency),
            },
        )?;
        let mut row_warnings = metric_warnings.clone();
        row_warnings.extend(obs_data.warnings.iter().cloned());
        if pairing.coverage.below_min > 0 {
            row_warnings.push(format!(
                "{} 个输出区间因观测覆盖不足未参与配对（阈值 {:.0}%）",
                pairing.coverage.below_min,
                min_coverage * 100.0
            ));
        }
        if matches!(
            resolution.frequency,
            colm_hist::schedule::HistoryFrequency::Daily
                | colm_hist::schedule::HistoryFrequency::Monthly
                | colm_hist::schedule::HistoryFrequency::Yearly
        ) && pairing.coverage.mean < LOW_COVERAGE_NOTICE
            && !pairing.pairs.is_empty()
        {
            row_warnings.push(format!(
                "观测覆盖率均值 {:.0}% 偏低（<{:.0}%），整段均值代表的是部分时段",
                pairing.coverage.mean * 100.0,
                LOW_COVERAGE_NOTICE * 100.0
            ));
        }
        let with_time = pairing.pairs;
        let pairs: Vec<(f64, f64)> = with_time.iter().map(|(_, a, b)| (*a, *b)).collect();
        let Some(m) = colm_hist::metric::compute(&pairs) else {
            insufficient_pairs.push(format!(
                "{o_name}: only {} valid interval pairs (at least 2 required); output frequency {}, timestep hint {:?} s, observation step {obs_step} s; check the run's frequency/timestep, missing records, observation coverage and selected window",
                pairs.len(), history_frequency_name(resolution.frequency), schedule.timestep_seconds
            ));
            continue;
        };
        computed += 1;
        if json {
            let pair_source_n = with_time.len();
            let pair_gaps = by_sec
                .as_ref()
                .map(|axis| metric_pair_gaps(&with_time, axis));
            let pair_time = by_sec.as_ref().map(|by_sec| {
                with_time
                    .iter()
                    .map(|(seconds, _, _)| {
                        by_sec.get(&(*seconds as i64)).copied().unwrap_or_default()
                    })
                    .collect::<Vec<_>>()
            });
            let pair_model = (!summary_only).then(|| {
                with_time
                    .iter()
                    .map(|(_, value, _)| *value)
                    .collect::<Vec<_>>()
            });
            let pair_obs = (!summary_only).then(|| {
                with_time
                    .iter()
                    .map(|(_, _, value)| *value)
                    .collect::<Vec<_>>()
            });
            let pair_indexes = match (&pair_time, &pair_model, &pair_obs) {
                (Some(time), Some(model), Some(obs)) => Some(series_indices_multi(
                    time,
                    &[model.as_slice(), obs.as_slice()],
                    None,
                    None,
                    pair_max_points,
                )),
                _ => None,
            };
            let select_i64 = |values: Option<Vec<i64>>| {
                values.map(|values| {
                    pair_indexes
                        .as_ref()
                        .expect("pair indexes exist with pair values")
                        .iter()
                        .map(|&index| values[index])
                        .collect::<Vec<_>>()
                })
            };
            let select_f64 = |values: Option<Vec<f64>>| {
                values.map(|values| {
                    pair_indexes
                        .as_ref()
                        .expect("pair indexes exist with pair values")
                        .iter()
                        .map(|&index| values[index])
                        .collect::<Vec<_>>()
                })
            };
            let qc_label = observation_input::qc_label(&obs_data.qc_provenance);
            let (qc_rule, correction_status, correction_variable, correction_reason) =
                observation_semantics(&obs_data);
            rows.push(VarMetrics {
                name: o_name.to_string(),
                obs_var: obs_data.label.clone(),
                model_var: source.label(),
                label_zh: variable.label_zh.to_string(),
                label_en: variable.label_en.to_string(),
                units: variable.units.to_string(),
                canonical_units: obs_data.units.clone(),
                // 质量口径由实际读到的 QC 来源决定，不再按静态变量表猜：
                // 导入时生成的有效性掩码不能标成实测质量。
                quality_control: qc_label.to_string(),
                source_units: obs_data.source_units.clone(),
                units_assumed: obs_data.units_assumed,
                qc_kind: qc_label.to_string(),
                qc_rule,
                qc_variable: obs_data.qc_variable.clone(),
                correction_requested: corrected,
                correction_status,
                correction_variable,
                correction_reason,
                n: m.n,
                rmse: m.rmse,
                mae: m.mae,
                bias: m.bias,
                r2: m.r2,
                correlation: m.correlation,
                nse: m.nse,
                kge: m.kge,
                model_mean: m.model_mean,
                model_sd: m.model_sd,
                obs_mean: m.obs_mean,
                obs_sd: m.obs_sd,
                alpha: m.alpha,
                beta: m.beta,
                beta_warning: match m.beta_warning {
                    Some(colm_hist::metric::BetaWarning::NearZeroMean) => {
                        Some(format!("KGE 不可信：观测均值 {:.1} 接近零", m.obs_mean))
                    }
                    Some(colm_hist::metric::BetaWarning::OppositeSign) => {
                        Some("KGE 不可信：模型与观测的均值反号".to_string())
                    }
                    None => None,
                },
                // 指标始终来自完整配对；图表数据单独保极值降采样。
                time: select_i64(pair_time),
                model: select_f64(pair_model),
                obs: select_f64(pair_obs),
                pair_source_n: (!summary_only).then_some(pair_source_n),
                pair_n: pair_indexes.as_ref().map(Vec::len),
                pair_downsampled: pair_indexes
                    .as_ref()
                    .map(|indexes| indexes.len() < pair_source_n),
                pair_gaps: pair_gaps.as_ref().map(|(ranges, _)| ranges.clone()),
                pair_gaps_truncated: pair_gaps.as_ref().map(|(_, truncated)| *truncated),
                output_frequency: history_frequency_name(resolution.frequency).to_string(),
                model_step_seconds: history_step_seconds(
                    resolution.frequency,
                    schedule.timestep_seconds,
                ),
                obs_step_seconds: obs_step.round() as i64,
                model_label_position: model_label_position_name(resolution.frequency).to_string(),
                obs_label_position: obs_label_position_name(obs_label_position).to_string(),
                obs_label_position_source: obs_label_position_source.to_string(),
                coverage: Some(pairing.coverage.mean),
                coverage_min: Some(pairing.coverage.min),
                low_coverage_pairs: Some(pairing.coverage.below_min),
                warnings: row_warnings,
                time_basis: basis_json,
            });
            continue;
        }
        print!(
            "{:<10} {:>7} {:>8.1} {:>+9.2} {:>7.3} {:>+9.3}",
            obs_data.label, m.n, m.rmse, m.bias, m.r2, m.kge
        );
        // KGE 的 β 在观测均值接近零或与模型均值反号时没有意义。
        // 只标记，不改值 —— 改了就与 design.md 的参考表对不上。
        match m.beta_warning {
            Some(colm_hist::metric::BetaWarning::NearZeroMean) => {
                println!(
                    "   KGE unreliable: observed mean {:.1} is near zero",
                    m.obs_mean
                )
            }
            Some(colm_hist::metric::BetaWarning::OppositeSign) => {
                println!("   KGE unreliable: model and observed means have opposite signs")
            }
            None => println!(),
        }
    }
    if computed == 0 && !insufficient_pairs.is_empty() {
        bail!("cannot compute metrics: {}", insufficient_pairs.join("; "));
    }
    for warning in &insufficient_pairs {
        eprintln!("warning: {warning}");
    }
    for row in &mut rows {
        row.warnings.extend(insufficient_pairs.iter().cloned());
    }
    Ok(rows)
}

// Derive missing pairs before display sampling, so downsampling cannot erase a coverage gap.
fn metric_pair_gaps(
    pairs: &[(f64, f64, f64)],
    axis: &std::collections::BTreeMap<i64, i64>,
) -> (Vec<[i64; 2]>, bool) {
    let Some((first, _, _)) = pairs.first() else {
        return (Vec::new(), false);
    };
    let Some((last, _, _)) = pairs.last() else {
        return (Vec::new(), false);
    };
    let valid = pairs
        .iter()
        .map(|(time, _, _)| *time as i64)
        .collect::<std::collections::BTreeSet<_>>();
    let (time, values): (Vec<_>, Vec<_>) = axis
        .range((*first as i64)..=(*last as i64))
        .map(|(label, unix)| (*unix, if valid.contains(label) { 1.0 } else { f64::NAN }))
        .unzip();
    missing_ranges_in_window(&time, &values)
}

fn validate_pair_vars(pair_vars: &[String]) -> Result<()> {
    let unknown = pair_vars
        .iter()
        .filter(|wanted| {
            !colm_hist::obs::EVALUATION_VARIABLES
                .iter()
                .any(|variable| variable.observation.eq_ignore_ascii_case(wanted))
        })
        .cloned()
        .collect::<Vec<_>>();
    if !unknown.is_empty() {
        let known = colm_hist::obs::EVALUATION_VARIABLES
            .iter()
            .map(|variable| variable.observation)
            .collect::<Vec<_>>()
            .join(", ");
        bail!(
            "unknown --pairs-var value(s): {}; choose from {known}",
            unknown.join(", ")
        );
    }
    Ok(())
}

/// 观测在闭窗口 `[from, to]` 里能用（实测、非缺测）的时刻，Unix 秒。
pub(crate) fn observation_usable_times(
    obs_path: &Path,
    variable_name: &str,
    from: i64,
    to: i64,
) -> Result<Vec<i64>> {
    if from >= to {
        bail!("observation window is empty");
    }
    validate_pair_vars(&[variable_name.to_string()])?;
    let obs_file =
        netcdf::open(obs_path).with_context(|| format!("cannot open {}", obs_path.display()))?;
    // 预检入口自己也要检查，不能只依赖下游 `compute_metric_rows` 的那一次。
    crate::observation_input::ensure_standard_calendar(&obs_file, obs_path, "time")?;
    let variable = colm_hist::obs::EVALUATION_VARIABLES
        .iter()
        .find(|variable| variable.observation.eq_ignore_ascii_case(variable_name))
        .with_context(|| format!("unknown evaluation target {variable_name}"))?;
    let (obs_label_position, _) = detect_obs_label_position(&obs_file);
    let Some(obs_data) = observation_input::decode(
        &obs_file,
        obs_path,
        variable,
        &observation_input::ObsDecodeRequest {
            corrected: false,
            label_position: obs_label_position,
        },
    )?
    else {
        bail!(
            "observation target {variable_name} is unavailable in {}",
            obs_path.display()
        );
    };
    let mut obs_time = read_file_1d(&obs_file, obs_path, "time")?;
    let units = variable_units(&obs_file, "time")
        .with_context(|| format!("time:units in {} is not a string", obs_path.display()))?;
    let parsed_units = colm_hist::time::parse_time_units(&units)
        .with_context(|| format!("unsupported observation time units {units:?}"))?;
    if parsed_units.unit_seconds != 1.0 {
        for value in &mut obs_time {
            *value *= parsed_units.unit_seconds;
        }
    }
    if obs_time.len() != obs_data.values.len() || obs_data.qc.len() != obs_data.values.len() {
        bail!("observation target {variable_name} has inconsistent time/value/QC lengths");
    }
    let epoch_minutes = colm_hist::time::minutes_from_1900(1970) as f64;
    let epoch_in_obs_seconds = colm_hist::time::model_seconds_from_units(&[epoch_minutes], &units)
        .and_then(|values| values.into_iter().next())
        .with_context(|| format!("unsupported observation time units {units:?}"))?;
    let origin_unix = -epoch_in_obs_seconds;
    Ok(obs_time
        .iter()
        .zip(obs_data.values.iter().zip(&obs_data.qc))
        .filter(|(seconds, (value, qc))| {
            let unix = origin_unix + **seconds;
            unix >= from as f64
                && unix <= to as f64
                && **qc == colm_hist::pair::QC_MEASURED
                && value.is_finite()
        })
        .map(|(seconds, _)| (origin_unix + seconds).round() as i64)
        .collect())
}

fn cmd_metrics(request: MetricsRequest<'_>) -> Result<()> {
    let json = request.json;
    let rows = compute_metric_rows(request)?;
    if json {
        println!("{}", serde_json::to_string(&rows)?);
    }
    Ok(())
}

// ---------------------------------------------------------------- series

#[derive(serde::Serialize)]
struct HistoryCatalog {
    files: usize,
    steps: usize,
    start: i64,
    end: i64,
    variables: Vec<HistoryVariable>,
    /// `start`/`end` 与后续 series 的时刻属于哪个钟。
    time_basis: time_basis::TimeBasisJson,
}

#[derive(serde::Serialize)]
struct HistoryVariable {
    name: String,
    units: Option<String>,
    /// NetCDF 的 `long_name`：结果页在没有中文名时用它当说明。
    #[serde(skip_serializing_if = "Option::is_none")]
    long_name: Option<String>,
    dimensions: Vec<DimensionShape>,
    kind: &'static str,
}

fn history_kind(dimensions: &[(String, usize)]) -> &'static str {
    if dimensions.is_empty() {
        return "scalar";
    }
    // 没有时间维的是坐标或常量（lat、area_lake…）：不是一条能画的序列。单点文件里它们长度是 1，
    // 原来也被当成 series 列进图表变量，选了只会报"值的个数和时间步对不上"。
    if !dimensions
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("time"))
    {
        return "static";
    }
    if history_grid::grid_shape(dimensions).is_some() {
        return "grid";
    }
    let names: Vec<String> = dimensions
        .iter()
        .map(|(name, _)| name.to_ascii_lowercase())
        .collect();
    let non_time = dimensions
        .iter()
        .filter(|(name, _)| !name.eq_ignore_ascii_case("time"))
        .map(|(_, len)| *len)
        .product::<usize>();
    if non_time <= 1 {
        "series"
    } else if names.iter().any(|name| {
        name.contains("soil")
            || name.contains("snow")
            || name.contains("lake")
            || name.contains("lev")
            || name.contains("depth")
    }) {
        "profile"
    } else {
        "category"
    }
}

fn history_variables(files: &[PathBuf]) -> Result<Vec<HistoryVariable>> {
    let mut variables = std::collections::BTreeMap::new();
    for stream in history_streams(files) {
        let path = stream.first().expect("empty history streams were removed");
        let file = netcdf::open(path).with_context(|| format!("cannot open {}", path.display()))?;
        for variable in file.variables() {
            let name = variable.name();
            if variables.contains_key(&name) {
                continue;
            }
            let dimensions: Vec<(String, usize)> = variable
                .dimensions()
                .iter()
                .map(|dimension| (dimension.name(), dimension.len()))
                .collect();
            variables.insert(
                name.clone(),
                HistoryVariable {
                    units: variable_units(&file, &name),
                    long_name: variable_text_attribute(&file, &name, "long_name"),
                    name,
                    kind: history_kind(&dimensions),
                    dimensions: dimensions
                        .into_iter()
                        .map(|(name, len)| DimensionShape { name, len })
                        .collect(),
                },
            );
        }
    }
    Ok(variables.into_values().collect())
}

fn ensure_usable_history_catalog(time: &[f64], variables: &[HistoryVariable]) -> Result<()> {
    if time.is_empty() {
        bail!("history files are incomplete: no time steps");
    }
    if !variables.iter().any(|variable| {
        variable.name != "time"
            && variable
                .dimensions
                .iter()
                .any(|dimension| dimension.name.eq_ignore_ascii_case("time"))
    }) {
        bail!("history files are incomplete: no analyzable variables");
    }
    Ok(())
}

fn cmd_history_catalog(case: &Path) -> Result<()> {
    let layout = Layout::new(case);
    let name = colm_case::case_name(&layout.case_nml())?;
    let hists = history_files(&layout.out().join(&name))?;
    ensure_history_time_units(&hists)?;
    let time = read_history(&hists, "time")?;
    let unix = colm_hist::time::unix_seconds(&time);
    let variables = history_variables(&hists)?;
    ensure_usable_history_catalog(&time, &variables)?;
    let basis = time_basis::resolve(case)?;
    let catalog = HistoryCatalog {
        files: hists.len(),
        steps: unix.len(),
        start: unix.first().copied().unwrap_or_default(),
        end: unix.last().copied().unwrap_or_default(),
        variables,
        time_basis: time_basis::json(basis.0, basis.1),
    };
    println!("{}", serde_json::to_string(&catalog)?);
    Ok(())
}

#[derive(serde::Serialize)]
struct SeriesBody {
    /// 这些变量是格点场的区域平均，不是某一个点。
    #[serde(skip_serializing_if = "Vec::is_empty")]
    area_mean: Vec<String>,
    files: usize,
    source_n: usize,
    n: usize,
    downsampled: bool,
    time: Vec<i64>,
    vars: std::collections::BTreeMap<String, Vec<Option<f64>>>,
    /// 每个变量的连续缺测区间（Unix 秒，`[start, end)`），取的是**完整时序**里的缺测段，
    /// 不随绘图点上限抽稀而消失。前端在图上按这些边界断线。
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    gaps: std::collections::BTreeMap<String, Vec<[i64; 2]>>,
    /// gaps 是否因为数量过多被截断（只保留前 `MAX_GAP_RANGES_PER_SERIES` 段）。
    #[serde(skip_serializing_if = "is_false")]
    gaps_truncated: bool,
    /// `time` 数组属于哪个钟（局部时/UTC 的区分不能靠前端猜）。
    time_basis: time_basis::TimeBasisJson,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// 每个变量最多回传多少段缺测区间：再多的缺口画在 2400 点的图上也没有分辨意义，
/// 但必须让前端知道被截断了（`gaps_truncated`），不能装作没有缺测。
const MAX_GAP_RANGES_PER_SERIES: usize = 400;

/// 窗口过滤后的时间下标，`series_indices_multi` 与缺测段计算共用同一选择，
/// 免得分叉成两种「什么算在窗口里」。
fn window_indices(unix: &[i64], from: Option<i64>, to: Option<i64>) -> Vec<usize> {
    unix.iter()
        .enumerate()
        .filter(|(_, time)| from.is_none_or(|start| **time >= start))
        .filter(|(_, time)| to.is_none_or(|end| **time <= end))
        .map(|(index, _)| index)
        .collect()
}

/// 完整时序里的连续缺测段，Unix 秒 `[start, end)`；`end` 用缺口后的第一条记录，
/// 末尾缺口用最后一条记录 + 一个步长（没有更多信息可推断真实结束时刻）。
///
/// `series` 改成只保留窗口内的值后，生产路径用 [`missing_ranges_in_window`] 直接算；
/// 这个整场入口只剩 `history_tests` 的缺测段测试在用，故只在测试构建里编译。
#[cfg(test)]
fn missing_ranges(unix: &[i64], values: &[f64], window: &[usize]) -> (Vec<[i64; 2]>, bool) {
    let window_unix = window.iter().map(|&index| unix[index]).collect::<Vec<_>>();
    let window_values = window
        .iter()
        .map(|&index| values.get(index).copied().unwrap_or(f64::NAN))
        .collect::<Vec<_>>();
    missing_ranges_in_window(&window_unix, &window_values)
}

/// [`missing_ranges`] 的窗口局部版本：`series` 现在只有窗口内的值，不再保留整场数组。
fn missing_ranges_in_window(window_unix: &[i64], values: &[f64]) -> (Vec<[i64; 2]>, bool) {
    let mut ranges: Vec<[i64; 2]> = Vec::new();
    let mut truncated = false;
    let mut open: Option<usize> = None;
    for index in 0..window_unix.len() {
        let finite = values.get(index).is_some_and(|value| value.is_finite());
        if finite {
            if let Some(first) = open.take() {
                if ranges.len() == MAX_GAP_RANGES_PER_SERIES {
                    truncated = true;
                } else {
                    ranges.push([window_unix[first], window_unix[index]]);
                }
            }
        } else if open.is_none() {
            open = Some(index);
        }
    }
    if let Some(first) = open {
        // `open` 只在遍历到某个下标时被置上，所以窗口至少有一条记录。
        let last = window_unix.len() - 1;
        let step = window_unix
            .len()
            .checked_sub(2)
            .map(|previous| window_unix[last] - window_unix[previous])
            .filter(|step| *step > 0)
            .unwrap_or(1);
        if ranges.len() == MAX_GAP_RANGES_PER_SERIES {
            truncated = true;
        } else {
            ranges.push([window_unix[first], window_unix[last].saturating_add(step)]);
        }
    }
    (ranges, truncated)
}

#[cfg(test)]
fn series_indices(
    unix: &[i64],
    values: &[f64],
    from: Option<i64>,
    to: Option<i64>,
    max_points: Option<usize>,
) -> Vec<usize> {
    series_indices_multi(unix, &[values], from, to, max_points)
}

fn series_indices_multi(
    unix: &[i64],
    values: &[&[f64]],
    from: Option<i64>,
    to: Option<i64>,
    max_points: Option<usize>,
) -> Vec<usize> {
    let candidates = window_indices(unix, from, to);
    sample_series(&candidates, values, max_points)
}

/// 在已选好的候选下标上按极值抽稀：每个桶保留每条序列的最小/最大点。
///
/// `candidates` 是 `values` 的下标（升序）。抽稀只决定"画哪些点"，指标仍来自完整配对；
/// `series` 的窗口路径把候选换成窗口内局部下标，桶算法本身不变，所以两条路径选出的
/// 时间点逐值一致。
fn sample_series(candidates: &[usize], values: &[&[f64]], max_points: Option<usize>) -> Vec<usize> {
    let Some(limit) = max_points.map(|value| value.max(3)) else {
        return candidates.to_vec();
    };
    if candidates.len() <= limit {
        return candidates.to_vec();
    }
    // Reserve min/max slots for every requested variable in each bucket. Most GUI
    // requests contain one series; diagnostics request several, and choosing extrema
    // from only the first series can hide a spike in the remaining fluxes.
    let per_bucket = (2 * values.len().max(1)).min(limit - 2).max(1);
    let buckets = ((limit - 2) / per_bucket).max(1);
    let interior = candidates.len() - 2;
    let mut selected = vec![candidates[0]];
    for bucket in 0..buckets {
        let start = 1 + interior * bucket / buckets;
        let end = 1 + interior * (bucket + 1) / buckets;
        if start >= end {
            continue;
        }
        let mut extrema = Vec::with_capacity(per_bucket);
        for series in values {
            let mut min = candidates[start];
            let mut max = candidates[start];
            for &index in &candidates[start + 1..end] {
                if series[index].is_finite()
                    && (!series[min].is_finite() || series[index] < series[min])
                {
                    min = index;
                }
                if series[index].is_finite()
                    && (!series[max].is_finite() || series[index] > series[max])
                {
                    max = index;
                }
            }
            extrema.extend([min, max]);
        }
        extrema.sort_unstable();
        extrema.dedup();
        extrema.truncate(per_bucket);
        selected.extend(extrema);
    }
    selected.push(*candidates.last().unwrap());
    selected
}

/// `series` 的窗口读取结果：只保留窗口内的记录，顺序与 [`window_indices`] 一致。
///
/// 旧实现先 `read_history_many` 把整年/全球数组读进内存再切片：全球 0.25° 逐时
/// 一个月的场就是 38 GB，而结果页一次只画一个窗口（默认 2400 点）。这里改成
/// 逐记录解码，窗口外的记录连 `_FillValue` 转换都不做。
#[derive(Debug)]
pub(crate) struct SeriesWindow {
    /// 窗口在完整时间轴上的下标（升序；`window_indices` 只按上下界过滤，因此连续）。
    pub window: Vec<usize>,
    /// 每个变量的窗口内值，长度等于 `window`；格点变量已换成逐记录区域平均。
    pub vars: std::collections::BTreeMap<String, Vec<f64>>,
    /// 这些变量是逐记录纬度余弦区域平均，不是单点序列。
    pub area_mean: Vec<String>,
    /// 真正解码了多少记录；只有测试读它（确认窗口外没有被读），生产路径不消费。
    #[cfg_attr(not(test), allow(dead_code))]
    pub stats: RecordReadStats,
}

/// 一个变量的窗口内结果，或它为什么不能当序列画。
enum WindowVariable {
    Decoded {
        values: Vec<f64>,
        area_mean: bool,
    },
    /// 数值个数（旧路径的长度检查口径）；由调用方按变量顺序报同一条错。
    NotASeries {
        values: usize,
    },
}

/// 按窗口逐记录读取 `series` 请求的变量，格点变量逐记录算区域平均。
///
/// `unix` 是主 history stream 的完整时间轴（`series` 的 x 轴口径，也是 `from/to`
/// 的窗口口径，闭区间）。变量可以分布在不同 stream（主/material/unitcat），但每个
/// stream 的时间轴必须与 `unix` 一致 —— 不一致时沿用旧 `read_history_many` 的报错，
/// 不能把两条时间轴拼成一条曲线。
pub(crate) fn read_series_window(
    files: &[PathBuf],
    names: &[&str],
    unix: &[i64],
    from: Option<i64>,
    to: Option<i64>,
) -> Result<SeriesWindow> {
    let window = window_indices(unix, from, to);
    // `record_in_window` 用首尾比较代替逐条查找，前提是窗口是连续下标区间
    // （`window_indices` 只按上下界过滤递增时间轴）。以后若把窗口改成跳选，
    // 这里必须先炸，不能静默漏读中间记录。
    debug_assert!(window.windows(2).all(|pair| pair[1] == pair[0] + 1));
    let first_file = files.first().context("no history files")?;
    // 与旧 `read_history_many_at` 一样：按 `history_streams` 顺序、只看每个 stream
    // 首文件是否声明该变量；同名变量只认第一个包含它的 stream。
    let ordered = names
        .iter()
        .copied()
        .collect::<std::collections::BTreeSet<_>>();
    let mut found = std::collections::BTreeSet::new();
    let mut plans: Vec<(Vec<PathBuf>, Vec<&str>)> = Vec::new();
    for stream in history_streams(files) {
        let first = stream.first().expect("empty streams were removed");
        let file =
            netcdf::open(first).with_context(|| format!("cannot open {}", first.display()))?;
        let stream_vars = ordered
            .iter()
            .copied()
            .filter(|name| !found.contains(*name) && file.variable(name).is_some())
            .collect::<Vec<_>>();
        if stream_vars.is_empty() {
            continue;
        }
        found.extend(stream_vars.iter().copied());
        plans.push((stream, stream_vars));
    }
    if let Some(missing) = ordered.iter().find(|name| !found.contains(**name)) {
        bail!("{} has no variable {}", first_file.display(), missing);
    }

    let mut stats = RecordReadStats::default();
    let mut outcomes = std::collections::BTreeMap::<String, WindowVariable>::new();
    for (stream, stream_vars) in &plans {
        let counts = stream_time_counts(stream, unix, &stream_vars.join(", "))?;
        let offsets = stream_file_offsets(&counts);
        for name in stream_vars {
            let outcome = read_window_variable(
                files,
                stream,
                &offsets,
                name,
                &window,
                unix.len(),
                &mut stats,
            )?;
            outcomes.insert((*name).to_owned(), outcome);
        }
    }

    // 按变量顺序（`cmd_series` 已排序）复现旧的逐变量检查与 area_mean 列表顺序：
    // 旧路径整场读完后先按这个顺序把格点场换成区域平均，再按同一顺序报
    // "not a (time, patch) series"。
    let mut vars = std::collections::BTreeMap::new();
    let mut area_mean = Vec::new();
    for name in &ordered {
        match outcomes
            .remove(*name)
            .expect("every requested name was assigned to a stream")
        {
            WindowVariable::Decoded {
                values,
                area_mean: is_area_mean,
            } => {
                if is_area_mean {
                    area_mean.push((*name).to_owned());
                }
                vars.insert((*name).to_owned(), values);
            }
            WindowVariable::NotASeries { values } => bail!(
                "{name} has {values} values for {} time steps; it is not a (time, patch) series",
                unix.len()
            ),
        }
    }
    Ok(SeriesWindow {
        window,
        vars,
        area_mean,
        stats,
    })
}

/// 一个 stream 里每个文件的记录数；同时校验拼出来的时间轴与主时间轴逐值一致。
fn stream_time_counts(stream: &[PathBuf], unix: &[i64], label: &str) -> Result<Vec<usize>> {
    let mut counts = Vec::with_capacity(stream.len());
    let mut offset = 0usize;
    for path in stream {
        let file = netcdf::open(path).with_context(|| format!("cannot open {}", path.display()))?;
        let time = read_file_1d(&file, path, "time")?;
        counts.push(time.len());
        let expected = unix.get(offset..offset + time.len());
        let same = expected
            .is_some_and(|expected| colm_hist::time::unix_seconds(&time).as_slice() == expected);
        ensure!(same, "history streams use different time axes for {label}");
        offset += time.len();
    }
    ensure!(
        offset == unix.len(),
        "history streams use different time axes for {label}"
    );
    Ok(counts)
}

/// 每个文件的第一条记录在 stream 时间轴上的全局下标。
fn stream_file_offsets(counts: &[usize]) -> Vec<usize> {
    let mut offsets = Vec::with_capacity(counts.len());
    let mut total = 0usize;
    for count in counts {
        offsets.push(total);
        total += count;
    }
    offsets
}

/// 这个文件里哪些本地记录落在窗口内。
///
/// `window` 由 [`window_indices`] 生成，而它只按上下界过滤递增时间轴，所以窗口是
/// 连续区间 —— 比较首尾即可，不必对每条记录做一次查找。
fn record_in_window(window: &[usize], offset: usize) -> impl Fn(usize) -> bool + '_ {
    let bounds = window.first().zip(window.last());
    move |index| {
        let Some((first, last)) = bounds else {
            return false;
        };
        let global = offset + index;
        global >= *first && global <= *last
    }
}

/// 判定变量是不是格点场，并把窗口内的值逐记录解码出来。
///
/// 标量序列（每条记录一个值）直接取 `record[0]`；`(time, lat, lon)` 场逐记录算
/// 纬度余弦区域平均（与整场 [`history_grid::area_mean`] 数值一致）。其它多维变量
/// （剖面等）保持旧行为：不画、报 "not a (time, patch) series"。
fn read_window_variable(
    files: &[PathBuf],
    stream: &[PathBuf],
    offsets: &[usize],
    name: &str,
    window: &[usize],
    time_steps: usize,
    stats: &mut RecordReadStats,
) -> Result<WindowVariable> {
    let first =
        netcdf::open(&stream[0]).with_context(|| format!("cannot open {}", stream[0].display()))?;
    let dimensions = first
        .variable(name)
        .with_context(|| format!("{} has no variable {name}", stream[0].display()))?
        .dimensions()
        .iter()
        .map(|dimension| (dimension.name(), dimension.len()))
        .collect::<Vec<_>>();
    drop(first);
    let grid = history_grid::grid_shape(&dimensions);

    // 只读维度元数据：每条记录的元素数、总记录数、总元素数。窗口外的记录不在这里解码。
    let mut records = 0usize;
    let mut record_lengths = Vec::with_capacity(stream.len());
    let mut total_values = 0usize;
    for path in stream {
        let file = netcdf::open(path).with_context(|| format!("cannot open {}", path.display()))?;
        let variable = file
            .variable(name)
            .with_context(|| format!("{} has no variable {name}", path.display()))?;
        let dims = variable.dimensions();
        let Some(time) = dims.first() else {
            bail!("{name} in {} has no dimensions", path.display());
        };
        let record_length = dims[1..]
            .iter()
            .map(|dimension| dimension.len())
            .product::<usize>();
        records += time.len();
        record_lengths.push(record_length);
        total_values = total_values.saturating_add(record_length.saturating_mul(time.len()));
    }

    match grid {
        Some(_) => {
            let Some((lat, nlon)) = history_grid::grid_weights(files, name)? else {
                bail!("{name} is not a (time, lat, lon) grid variable");
            };
            let cell = lat.len() * nlon;
            ensure!(
                record_lengths.iter().all(|length| *length == cell),
                "{name} does not have exactly one {}×{nlon} grid per time step",
                lat.len()
            );
            if records != time_steps {
                return Ok(WindowVariable::NotASeries { values: records });
            }
            let values = read_window_records(stream, offsets, name, window, stats, |record| {
                history_grid::area_mean(record, &lat, nlon)[0]
            })?;
            Ok(WindowVariable::Decoded {
                values,
                area_mean: true,
            })
        }
        None if record_lengths.iter().all(|length| *length == 1) => {
            if records != time_steps {
                return Ok(WindowVariable::NotASeries {
                    values: total_values,
                });
            }
            let values =
                read_window_records(stream, offsets, name, window, stats, |record| record[0])?;
            Ok(WindowVariable::Decoded {
                values,
                area_mean: false,
            })
        }
        None => Ok(WindowVariable::NotASeries {
            values: total_values,
        }),
    }
}

/// 逐文件、逐记录把窗口内的值取出来；`value_of` 决定一条记录变成一个数还是一个区域平均。
fn read_window_records<F>(
    stream: &[PathBuf],
    offsets: &[usize],
    name: &str,
    window: &[usize],
    stats: &mut RecordReadStats,
    mut value_of: F,
) -> Result<Vec<f64>>
where
    F: FnMut(&[f64]) -> f64,
{
    let mut values = Vec::with_capacity(window.len());
    if window.is_empty() {
        return Ok(values);
    }
    for (path, offset) in stream.iter().zip(offsets) {
        let keep = record_in_window(window, *offset);
        let file = netcdf::open(path).with_context(|| format!("cannot open {}", path.display()))?;
        let file_stats = read_file_records(&file, path, name, keep, |_, record| {
            values.push(value_of(record));
            Ok(())
        })?;
        stats.merge(file_stats);
    }
    ensure!(
        values.len() == window.len(),
        "read {} window records for {name}, expected {}",
        values.len(),
        window.len()
    );
    Ok(values)
}

/// 把 history 里的若干条序列导出成 JSON，供 GUI 画图。
///
/// GUI 进程**不链接 netcdf** —— 让它去读 history 会把整个 HDF5 拖进窗口进程。
/// 所以数值由这里（sidecar）读出来，以 JSON 过边界。
///
/// 读法：先用小变量 `time` 拿完整时间轴，再按 `from/to` 窗口逐记录解码
/// （[`read_series_window`]），格点变量逐记录算区域平均。旧实现整场读再切片，
/// 小窗口也会把全年/全球数组读进内存（审计 P2-8）。
///
/// 时间轴给的是 **Unix 秒**，因为 uPlot 的 x 轴默认就是这个。但注意
/// PLUMBER2 是**地方时**（算例里 `greenwich = .false.`），所以这些秒数是
/// 「把地方时当成 UTC」算出来的 —— 前端必须按 UTC 格式化，才会显示成
/// 站点当地的钟点。按本地时区格式化会平移一个时区。
fn cmd_series(
    case: &Path,
    vars: &str,
    out: Option<&str>,
    from: Option<i64>,
    to: Option<i64>,
    max_points: Option<usize>,
) -> Result<()> {
    let layout = Layout::new(case);
    let name = colm_case::case_name(&layout.case_nml())?;
    let hists = history_files(&layout.out().join(&name))?;
    ensure_history_time_units(&hists)?;

    let mut names: Vec<&str> = vars
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    names.sort_unstable();
    names.dedup();
    if names.is_empty() {
        bail!("--vars needs at least one variable name");
    }
    if names.contains(&"time") {
        bail!("time is always returned as the x axis and must not be listed in --vars");
    }
    // 全局时间轴只读一次小变量 `time`（整条轴很小）；变量本体按窗口逐记录解码，
    // 窗口外的一年/一个全球场不再进内存。
    let time = read_history(&hists, "time")?;
    let unix = colm_hist::time::unix_seconds(&time);
    let series_window = read_series_window(&hists, &names, &unix, from, to)?;
    let source_n = series_window.window.len();
    // 抽稀在窗口局部下标上做：候选就是 `0..source_n`，桶算法与旧路径完全相同，
    // 选出的极值点逐值一致，只是不再持有整场数组。
    let candidates = (0..source_n).collect::<Vec<_>>();
    let indexes = {
        let series = names
            .iter()
            .map(|name| series_window.vars[*name].as_slice())
            .collect::<Vec<_>>();
        sample_series(&candidates, &series, max_points)
    };
    let window_unix = series_window
        .window
        .iter()
        .map(|&index| unix[index])
        .collect::<Vec<_>>();
    // 缺测段按完整时序算（不是抽稀后的 2400 点）：否则 2400 点上限一压，
    // 中间连续缺测就只剩两侧有效点直接连线，图上会凭空出现一段连续曲线。
    let mut gaps = std::collections::BTreeMap::new();
    let mut gaps_truncated = false;
    for name in &names {
        let (ranges, truncated) =
            missing_ranges_in_window(&window_unix, &series_window.vars[*name]);
        gaps_truncated |= truncated;
        if !ranges.is_empty() {
            gaps.insert((*name).to_owned(), ranges);
        }
    }
    let basis = time_basis::resolve(case)?;
    let body = SeriesBody {
        area_mean: series_window.area_mean,
        files: hists.len(),
        source_n,
        n: indexes.len(),
        downsampled: indexes.len() < source_n,
        time: indexes
            .iter()
            .map(|&index| unix[series_window.window[index]])
            .collect(),
        vars: series_window
            .vars
            .into_iter()
            .map(|(name, values)| {
                let selected = indexes
                    .iter()
                    .map(|&index| values[index].is_finite().then_some(values[index]))
                    .collect();
                (name, selected)
            })
            .collect(),
        gaps,
        gaps_truncated,
        time_basis: time_basis::json(basis.0, basis.1),
    };
    let json = serde_json::to_string(&body)? + "\n";

    match out {
        Some(p) => {
            std::fs::write(p, &json)?;
            println!("wrote {} series x {} points to {p}", names.len(), body.n);
        }
        None => print!("{json}"),
    }
    Ok(())
}

// ---------------------------------------------------------------- forcing
//
// GUI 要能探测和转换强迫场，但 `gui/src-tauri` 不依赖 `colm-forcing` ——
// 加了会把静态 netcdf + HDF5 拖进 GUI 进程（见 `cmd_series` 上面那句
// 「GUI 进程不链接 netcdf」，以及 `oracle/Cargo.toml` 里同样为此立的
// 注释）。所以这两条子命令走 sidecar：GUI 起 colm-cli 子进程，解析它吐出
// 的 JSON——和 `scan` 那条路一样。

/// 变量的 `units` 属性原文，没有就是 `None`。
///
/// `forcing-probe`（猜到的槽位要报单位）与 `forcing-convert`（自动匹配的
/// 槽位要读源单位）都要这个，两条子命令共用一份读法。
fn variable_units(f: &netcdf::File, name: &str) -> Option<String> {
    variable_text_attribute(f, name, "units")
}

/// 变量的一个文字属性（`units`、`long_name`），没有就是 `None`。
fn variable_text_attribute(f: &netcdf::File, name: &str, attribute: &str) -> Option<String> {
    f.variable(name)
        .and_then(|v| v.attribute_value(attribute))
        .and_then(|r| r.ok())
        .and_then(|v| match v {
            netcdf::AttributeValue::Str(s) => Some(s),
            netcdf::AttributeValue::Strs(values) => values.into_iter().next(),
            _ => None,
        })
}

fn numeric_attribute_values(value: netcdf::AttributeValue) -> Vec<f64> {
    use netcdf::AttributeValue::*;
    match value {
        Uchar(value) => vec![f64::from(value)],
        Uchars(values) => values.into_iter().map(f64::from).collect(),
        Schar(value) => vec![f64::from(value)],
        Schars(values) => values.into_iter().map(f64::from).collect(),
        Ushort(value) => vec![f64::from(value)],
        Ushorts(values) => values.into_iter().map(f64::from).collect(),
        Short(value) => vec![f64::from(value)],
        Shorts(values) => values.into_iter().map(f64::from).collect(),
        Uint(value) => vec![f64::from(value)],
        Uints(values) => values.into_iter().map(f64::from).collect(),
        Int(value) => vec![f64::from(value)],
        Ints(values) => values.into_iter().map(f64::from).collect(),
        Ulonglong(value) => vec![value as f64],
        Ulonglongs(values) => values.into_iter().map(|value| value as f64).collect(),
        Longlong(value) => vec![value as f64],
        Longlongs(values) => values.into_iter().map(|value| value as f64).collect(),
        Float(value) => vec![f64::from(value)],
        Floats(values) => values.into_iter().map(f64::from).collect(),
        Double(value) => vec![value],
        Doubles(values) => values,
        Str(_) | Strs(_) => Vec::new(),
    }
}

fn variable_missing_markers(variable: &netcdf::Variable) -> Vec<f64> {
    ["_FillValue", "missing_value"]
        .into_iter()
        .filter_map(|name| variable.attribute_value(name))
        .filter_map(Result::ok)
        .flat_map(numeric_attribute_values)
        .collect()
}

fn variable_missing_count(variable: &netcdf::Variable) -> Result<usize> {
    let markers = variable_missing_markers(variable);
    let values: Vec<f64> = variable.get_values(netcdf::Extents::All)?;
    Ok(values
        .iter()
        .filter(|value| !value.is_finite() || markers.contains(value))
        .count())
}

/// 格点 history 里一个点（经度, 纬度）所在那一格的时间序列。陆面 history 按 `lon_w/lon_e/lat_s/lat_n` 的格子边界找；
/// 汇流单元 history（`lat_ucat/lon_ucat`）只有格心，取最近的格心。一维（只有时间）的变量原样读。
fn read_file_at_point(
    f: &netcdf::File,
    path: &Path,
    name: &str,
    (lon, lat): (f64, f64),
) -> Result<Vec<f64>> {
    let variable = f
        .variable(name)
        .with_context(|| format!("{} has no variable {name}", path.display()))?;
    let dims = variable
        .dimensions()
        .iter()
        .map(|dim| dim.name())
        .collect::<Vec<_>>();
    if dims.len() <= 1 {
        return read_file_1d(f, path, name);
    }
    let [time, lat_dim, lon_dim] = dims.as_slice() else {
        bail!(
            "{name} in {} is not a time × lat × lon field",
            path.display()
        );
    };
    ensure!(
        time == "time",
        "{name} in {} does not start with the time dimension",
        path.display()
    );
    let (row, column) = history_cell(f, path, lat_dim, lon_dim, (lon, lat))?;
    let markers = variable_missing_markers(&variable);
    let mut values = variable
        .get_values::<f64, _>((.., row, column))
        .with_context(|| format!("cannot read {name} from {}", path.display()))?;
    for value in &mut values {
        if markers.contains(value) {
            *value = f64::NAN;
        }
    }
    Ok(values)
}

/// 环形经度跨度（度）。
///
/// 格点边界在日界线处会写成 `west > east`：上游全球网格最后一列是
/// `lon_w = 179.5, lon_e = -180`。直接相减得到 -359.5，用 `(lon - west).rem_euclid(360) < width`
/// 比较时永远不成立，整列观测会被静默丢掉（或点查硬报 outside）。这里统一按环形跨度算，
/// 同一条经线（跨度为 0）按整圈 360 处理 —— 跨日界线的全球格正是 `-180..180` 这种写法。
pub(crate) fn lon_width(west: f64, east: f64) -> f64 {
    let width = (east - west).rem_euclid(360.0);
    if width == 0.0 {
        360.0
    } else {
        width
    }
}

/// 点（经度, 纬度）落在格点 history 的哪一格：`(纬向下标, 经向下标)`。
fn history_cell(
    f: &netcdf::File,
    path: &Path,
    lat_dim: &str,
    lon_dim: &str,
    (lon, lat): (f64, f64),
) -> Result<(usize, usize)> {
    // 经度统一到 [-180, 180) 再比，模型与站点各用 0–360 还是 ±180 都行。
    let wrap = |value: f64| (value + 180.0).rem_euclid(360.0) - 180.0;
    let lon = wrap(lon);
    let bounded = |low: &str, high: &str, value: f64, wrapped: bool| -> Result<Option<usize>> {
        if f.variable(low).is_none() || f.variable(high).is_none() {
            return Ok(None);
        }
        let lows = read_file_1d(f, path, low)?;
        let highs = read_file_1d(f, path, high)?;
        Ok(lows.iter().zip(&highs).position(|(&low, &high)| {
            if wrapped {
                let low = wrap(low);
                (value - low).rem_euclid(360.0) < lon_width(low, high)
            } else {
                value >= low.min(high) && value < low.max(high)
            }
        }))
    };
    // 没有边界（汇流单元 history）时取最近的格心，但离得超过一个格距就当作在模拟范围之外。
    let nearest = |name: &str, value: f64, wrapped: bool| -> Result<usize> {
        let centers = read_file_1d(f, path, name)?;
        let distance = |center: f64| {
            if wrapped {
                let gap = (wrap(center) - value).abs();
                gap.min(360.0 - gap)
            } else {
                (center - value).abs()
            }
        };
        let spacing = centers
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .filter(|gap| *gap > 0.0)
            .fold(f64::INFINITY, f64::min);
        let (index, center) = centers
            .iter()
            .enumerate()
            .filter(|(_, center)| center.is_finite())
            .min_by(|(_, a), (_, b)| distance(**a).total_cmp(&distance(**b)))
            .with_context(|| format!("{} has no {name} coordinates", path.display()))?;
        ensure!(
            !spacing.is_finite() || distance(*center) <= spacing,
            "({lon}, {lat}) is outside the simulated grid of {}",
            path.display()
        );
        Ok(index)
    };
    let outside = || {
        anyhow::anyhow!(
            "({lon}, {lat}) is outside the simulated grid of {}",
            path.display()
        )
    };
    let row = if lat_dim == "lat" && f.variable("lat_s").is_some() {
        bounded("lat_s", "lat_n", lat, false)?.ok_or_else(outside)?
    } else {
        nearest(lat_dim, lat, false)?
    };
    let column = if lon_dim == "lon" && f.variable("lon_w").is_some() {
        bounded("lon_w", "lon_e", lon, true)?.ok_or_else(outside)?
    } else {
        nearest(lon_dim, lon, true)?
    };
    Ok((row, column))
}

fn read_file_1d(f: &netcdf::File, path: &Path, name: &str) -> Result<Vec<f64>> {
    let variable = f
        .variable(name)
        .with_context(|| format!("{} has no variable {name}", path.display()))?;
    let markers = variable_missing_markers(&variable);
    let mut values = variable
        .get_values::<f64, _>(..)
        .with_context(|| format!("cannot read {name} from {}", path.display()))?;
    for value in &mut values {
        if markers.contains(value) {
            *value = f64::NAN;
        }
    }
    Ok(values)
}

/// 逐条记录读取时实际解码了多少数据。只给测试观察"窗口外的记录有没有被解码 /
/// 每次解码的规模"，不测内存占用（分配器行为不稳定，不能当断言）。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RecordReadStats {
    /// 真正解码的记录数。
    pub records: usize,
    /// 真正解码的元素总数。
    pub values: usize,
    /// 单次解码的最大元素数：等于一条时间记录的长度，而不是整月的场。
    pub max_record_values: usize,
}

impl RecordReadStats {
    /// 跨多个 history 文件累计。
    pub(crate) fn merge(&mut self, other: Self) {
        self.records += other.records;
        self.values += other.values;
        self.max_record_values = self.max_record_values.max(other.max_record_values);
    }
}

/// 逐条记录读取一个以时间作第一维的变量，把每条记录交给 `visit`。
///
/// 为什么不能 `get_values::<f64, _>(..)`：全球逐时 history 一个月是
/// 1800×3600×744×8 B ≈ 38.6 GB，整月一次解码直接 OOM。这里每次只把一条记录读进
/// 复用的 buffer；`keep` 在解码**之前**筛记录，窗口外的记录连 `_FillValue` 转换
/// 都不做。`read_file_1d` 保留给真正的小变量（时间轴、经纬度、landarea）。
///
/// 调用方保证第一维是时间（本函数的记录下标就是该维下标）。
pub(crate) fn read_file_records<K, F>(
    f: &netcdf::File,
    path: &Path,
    name: &str,
    mut keep: K,
    mut visit: F,
) -> Result<RecordReadStats>
where
    K: FnMut(usize) -> bool,
    F: FnMut(usize, &[f64]) -> Result<()>,
{
    let variable = f
        .variable(name)
        .with_context(|| format!("{} has no variable {name}", path.display()))?;
    let dims = variable.dimensions();
    let Some(time) = dims.first() else {
        bail!("{name} in {} has no dimensions", path.display());
    };
    let records = time.len();
    // 一条记录的长度：除时间维以外各维长度的乘积。不要乘上时间维，
    // 否则又变成整场读取。
    let record_values = dims[1..].iter().map(|dim| dim.len()).product::<usize>();
    let markers = variable_missing_markers(&variable);
    let mut stats = RecordReadStats::default();
    // 窗口完全落在文件外时不必为一条记录分配 buffer。
    let mut buffer: Option<Vec<f64>> = None;
    for index in 0..records {
        if !keep(index) {
            continue;
        }
        let record = buffer.get_or_insert_with(|| vec![0.0; record_values]);
        // 用 `Extent::Index` 把时间维钉在一条记录上，其余维全取。
        let mut extents = Vec::with_capacity(dims.len());
        extents.push(netcdf::Extent::Index(index));
        extents.extend(dims[1..].iter().map(|_| netcdf::Extent::from(..)));
        variable.get_values_into(record, extents).with_context(|| {
            format!("cannot read {name} record {index} from {}", path.display())
        })?;
        for value in record.iter_mut() {
            // 与 `read_file_1d` 一致：只把缺测标记换成 NaN，Inf 留给调用方按
            // `is_finite` 判掉（两者的终值处理规则相同）。
            if markers.contains(value) {
                *value = f64::NAN;
            }
        }
        stats.records += 1;
        stats.values += record_values;
        stats.max_record_values = stats.max_record_values.max(record_values);
        visit(index, record)?;
    }
    Ok(stats)
}

fn probe_columns(columns: &[TabularColumn], stats: &[ColumnStats]) -> Vec<serde_json::Value> {
    columns
        .iter()
        .zip(stats)
        .map(|(column, data)| {
            let groups: Vec<_> = data.scale_groups.iter().map(|g| serde_json::json!({
                "slot": g.slot, "unit": g.unit, "count": g.count, "row": g.row, "value": g.value,
            })).collect();
            serde_json::json!({
                "name": column.name, "units": column.units,
                "scale_groups": groups,
                "min": data.min, "max": data.max, "median": data.median,
                "count": data.count, "samples": data.samples,
                "min_row": data.min_row, "max_row": data.max_row,
                "missing": data.missing, "invalid": data.invalid, "first_invalid": data.first_invalid,
            })
        })
        .collect()
}

fn cmd_forcing_table_probe(file: &Path, json: bool, preview: bool) -> Result<()> {
    let probe = if preview && json {
        colm_forcing::tabular::preview_table(file)?
    } else {
        colm_forcing::probe_table(file)?
    };
    if json {
        let columns = probe_columns(&probe.columns, &probe.stats);
        let sites = probe
            .sites
            .iter()
            .map(|site| {
                serde_json::json!({
                    "id": site.id,
                    "safe_site": colm_forcing::tabular::safe_site_name(&site.id).ok(),
                    "rows": site.rows,
                    "latitude": site.latitude,
                    "longitude": site.longitude,
                    "landtype": site.landtype,
                    "start": site.start,
                    "end": site.end,
                    "step_seconds": site.step_seconds,
                    "inserted_steps": site.inserted_steps,
                })
            })
            .collect::<Vec<_>>();
        let slots = probe
            .slots
            .iter()
            .map(|slot| {
                serde_json::json!({
                    "index": slot.index,
                    "meaning": slot.meaning,
                    "optional": slot.optional,
                    "column": slot.column,
                    "units": slot.units,
                    "units_inferred": slot.units_inferred,
                    "review": slot.review,
                    "height": slot.height,
                    "wants": slot.wants,
                })
            })
            .collect::<Vec<_>>();
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "delimiter": probe.delimiter,
                "preview": probe.preview,
                "columns": columns,
                "rows": probe.rows,
                "site_column": probe.site_column,
                "time_column": probe.time_column,
                "latitude_column": probe.latitude_column,
                "longitude_column": probe.longitude_column,
                "landtype_column": probe.landtype_column,
                "utc_offset_column": probe.utc_offset_column,
                "site_error": probe.site_error,
                "sites": sites,
                "slots": slots,
            }))?
        );
        return Ok(());
    }
    println!(
        "{} row(s), {} site(s), {} delimiter",
        probe.rows,
        probe.sites.len(),
        probe.delimiter
    );
    println!(
        "columns: {}",
        probe
            .columns
            .iter()
            .map(|column| match &column.units {
                Some(units) => format!("{} [{units}]", column.name),
                None => column.name.clone(),
            })
            .collect::<Vec<_>>()
            .join(", ")
    );
    for site in &probe.sites {
        println!(
            "  {}: {} row(s), lat/lon {:?}/{:?}, step {:?}s, {} absent row(s)",
            site.id,
            site.rows,
            site.latitude,
            site.longitude,
            site.step_seconds,
            site.inserted_steps
        );
    }
    Ok(())
}

fn cmd_forcing_table_convert(
    src: &Path,
    destination: &Path,
    opts: &Opts,
    humidity_fallback: Option<(&str, &str)>,
) -> Result<()> {
    let slots = opts
        .get_all("--slot")
        .iter()
        .map(|spec| {
            let slot = colm_forcing::parse_slot_spec(spec)?;
            Ok(colm_forcing::TabularSlot {
                index: slot.index,
                column: slot.source_name,
                source_units: slot.source_units,
                also_add: slot.also_add,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let optional_f64 = |name: &str| -> Result<Option<f64>> {
        opts.get(name)
            .map(|value| {
                value
                    .parse::<f64>()
                    .with_context(|| format!("{name} {value:?} is not a number"))
            })
            .transpose()
    };
    let step_seconds = opts
        .get("--step-seconds")
        .map(|value| {
            value
                .parse::<i64>()
                .with_context(|| format!("--step-seconds {value:?} is not an integer"))
        })
        .transpose()?;
    let plan = colm_forcing::TabularPlan {
        time_column: opts.need_str("--time")?,
        site_column: opts.get("--site"),
        latitude_column: opts.get("--lat-column"),
        longitude_column: opts.get("--lon-column"),
        landtype_column: opts.get("--landtype-column"),
        utc_offset_column: opts.get("--offset-column"),
        manual_utc_offset: optional_f64("--utc-offset")?,
        latitude: optional_f64("--lat")?,
        longitude: optional_f64("--lon")?,
        step_seconds,
        land_cover_scheme: opts
            .get("--land-cover-scheme")
            .as_deref()
            .map(colm_forcing::LandCoverScheme::parse)
            .transpose()?,
        heights: opts
            .get("--height")
            .as_deref()
            .map(colm_forcing::parse_heights)
            .transpose()?,
        slots,
    };
    let imported = colm_forcing::tabular::import_table_with_fallback(
        src,
        destination,
        &plan,
        &opts.external_slots()?,
        humidity_fallback,
    )?;
    if opts.get("--json").is_some() {
        let sites = imported
            .iter()
            .map(|site| {
                serde_json::json!({
                    "site": site.site,
                    "safe_site": site.safe_site,
                    "staged_path": site.staged_path,
                    "final_path": site.final_path,
                    "rows": site.rows,
                    "inserted_steps": site.inserted_steps,
                    "latitude": site.latitude,
                    "longitude": site.longitude,
                    "landtype": site.landtype,
                    "timezone_offset_hours": site.timezone_offset_hours,
                    "timezone_source": site.timezone_source,
                    "start_utc": site.start_utc,
                    "end_utc": site.end_utc,
                })
            })
            .collect::<Vec<_>>();
        println!("{}", serde_json::to_string_pretty(&sites)?);
    } else {
        for site in &imported {
            println!(
                "{}: {} row(s) + {} absent time step(s) -> {}",
                site.site,
                site.rows,
                site.inserted_steps,
                site.staged_path.display()
            );
        }
    }
    Ok(())
}

/// 一个槽位探测到的结果，交给 GUI 的前处理页。
#[derive(serde::Serialize)]
struct SlotProbe {
    index: usize,
    meaning: &'static str,
    optional: bool,
    /// 猜不到是 `None`——JSON 里是 `null`。
    guessed: Option<String>,
    units_inferred: bool,
    review: Vec<String>,
    height: Option<f64>,
    /// 猜到的变量在源文件里的单位，读不到也是 `None`。
    units: Option<String>,
    /// CoLM 期望的单位（`convert::canonical_units`），与 `units` 对照着看。
    wants: &'static str,
}

/// 探测结果的整体，`forcing-probe --json 1` 吐出的就是这个形状。
#[derive(serde::Serialize)]
struct ForcingProbe {
    variables: Vec<String>,
    columns: Vec<serde_json::Value>,
    /// 每个变量的维度名与长度。GUI 用它阻止把整张区域网格误当成单点
    /// 边界层高度：`ncio_read_site_time` 对 POINT 只会取 (1,1,time)，
    /// 网格大于 1 时虽然能读，却会安静地读错站点。
    shapes: Vec<VariableShape>,
    slots: Vec<SlotProbe>,
    steps: usize,
    step_seconds: f64,
    step_uniform: bool,
    time_units: String,
    /// `time` 变量首末两个原始数值。仅比较 units/步数/步长仍可能漏掉整条
    /// 时间轴平移一个时间步的文件，POINT 边界层高度必须逐时对齐。
    time_first: f64,
    time_last: f64,
    /// 三个观测高度。源文件没有 `reference_height_*` 时是 `None`
    /// （JSON 里是 `null`），不是 `NaN`——`NaN` 不是合法的 JSON 数值。
    /// 实测 Urban-PLUMBER 的 21 个站全都没有这三个标量，PLUMBER2 的
    /// 90 个全有，两条路都要能经过这里而不炸。
    height_v: Option<f64>,
    height_t: Option<f64>,
    height_q: Option<f64>,
}

#[derive(serde::Serialize)]
struct VariableShape {
    name: String,
    dimensions: Vec<DimensionShape>,
}

#[derive(serde::Serialize)]
struct DimensionShape {
    name: String,
    len: usize,
}

#[derive(serde::Serialize)]
struct DatasetProbe {
    variables: Vec<String>,
    shapes: Vec<VariableShape>,
}

fn dataset_probe(f: &netcdf::File) -> DatasetProbe {
    let variables = f.variables().map(|variable| variable.name()).collect();
    let shapes = f
        .variables()
        .map(|variable| VariableShape {
            name: variable.name(),
            dimensions: variable
                .dimensions()
                .iter()
                .map(|dimension| DimensionShape {
                    name: dimension.name(),
                    len: dimension.len(),
                })
                .collect(),
        })
        .collect();
    DatasetProbe { variables, shapes }
}

/// 通用 NetCDF 结构探测，不要求气象强迫场的 time 坐标格式。臭氧文件只按
/// 索引读取 `OZONE`，合法文件可能有 time 维却没有同名坐标变量，不能拿
/// forcing-probe 的额外契约误拒绝。
fn cmd_netcdf_probe(file: &Path, json: bool) -> Result<()> {
    let f = netcdf::open(file).with_context(|| format!("cannot open {}", file.display()))?;
    let probe = dataset_probe(&f);
    if json {
        println!("{}", serde_json::to_string(&probe)?);
    } else {
        for shape in probe.shapes {
            let dimensions = shape
                .dimensions
                .iter()
                .map(|dimension| format!("{}={}", dimension.name, dimension.len))
                .collect::<Vec<_>>()
                .join(", ");
            println!("{} ({dimensions})", shape.name);
        }
    }
    Ok(())
}

fn cmd_mesh_new(opts: &Opts) -> Result<()> {
    eprintln!("note: {SPATIAL_NOTE}");
    let output = opts.need("--out")?;
    let grid_kind = opts
        .get("--grid-kind")
        .unwrap_or_else(|| "unstructured".to_string());
    let nlon = opts
        .need_str("--nlon")?
        .parse::<usize>()
        .context("--nlon must be a positive integer")?;
    let nlat = opts
        .need_str("--nlat")?
        .parse::<usize>()
        .context("--nlat must be a positive integer")?;
    let grid = colm_srfdata::Grid::by_ndims(nlon, nlat);

    let bbox = ["--west", "--east", "--south", "--north"]
        .map(|name| -> Result<Option<f64>> {
            opts.get(name)
                .map(|value| {
                    value
                        .parse::<f64>()
                        .with_context(|| format!("{name} must be a finite number"))
                })
                .transpose()
        })
        .into_iter()
        .collect::<Result<Vec<_>>>()?;
    let supplied = bbox.iter().filter(|value| value.is_some()).count();
    let shapefile = opts.get("--shp").map(PathBuf::from);
    if shapefile.is_some() && supplied > 0 {
        bail!("--shp and --west/--east/--south/--north are mutually exclusive");
    }
    let (mut mesh, domain_kind) = match (shapefile.as_ref(), supplied) {
        (Some(path), 0) => {
            let domain = colm_srfdata::shapefile::PolygonDomain::read(path)?;
            (
                colm_srfdata::mesh::EqualLatLonMesh::from_polygon(grid, &domain)?,
                "watershed",
            )
        }
        (None, 0) => {
            let window = colm_srfdata::mesh::MeshWindow::global(grid)?;
            (
                colm_srfdata::mesh::EqualLatLonMesh::all_active(grid, window)?,
                "global",
            )
        }
        (None, 4) => {
            let window = colm_srfdata::mesh::MeshWindow::covering_bbox(
                grid,
                bbox[0].unwrap(),
                bbox[1].unwrap(),
                bbox[2].unwrap(),
                bbox[3].unwrap(),
            )?;
            (
                colm_srfdata::mesh::EqualLatLonMesh::all_active(grid, window)?,
                "region",
            )
        }
        (None, _) => bail!("--west/--east/--south/--north must be supplied together"),
        (Some(_), _) => unreachable!(),
    };
    let non_ocean_mask = opts.get("--non-ocean-mask").map(PathBuf::from);
    let non_ocean_var = opts
        .get("--non-ocean-var")
        .unwrap_or_else(|| "non_ocean_mask".to_string());
    if opts.get("--non-ocean-var").is_some() && non_ocean_mask.is_none() {
        bail!("--non-ocean-var requires --non-ocean-mask");
    }
    if let Some(path) = non_ocean_mask.as_ref() {
        mesh = mesh.with_non_ocean_mask(path, &non_ocean_var)?;
    }
    let window = mesh.window;
    let (summary, schema, colm_mode) = match grid_kind.as_str() {
        "latlon" => (
            mesh.write_gridbased_netcdf(&output)?,
            "equal-lat-lon-landmask-v1",
            "GRIDBASED",
        ),
        "unstructured" => (
            mesh.write_netcdf(&output)?,
            "equal-lat-lon-elmindex-v1",
            "UNSTRUCTURED",
        ),
        "catchment" => bail!(
            "mesh-new cannot synthesize CATCHMENT data; provide DEF_CatchmentMesh_data with catchment and HRU fields"
        ),
        other => bail!("--grid-kind must be latlon or unstructured, got {other}"),
    };
    let manifest = serde_json::json!({
        "schema": schema,
        "grid_kind": grid_kind,
        "colm_mode": colm_mode,
        "element_id_type": "int64",
        "domain_kind": domain_kind,
        "shapefile": shapefile.as_ref().map(|path| path.display().to_string()),
        "non_ocean_mask": non_ocean_mask.as_ref().map(|path| path.display().to_string()),
        "non_ocean_var": non_ocean_mask.as_ref().map(|_| non_ocean_var),
        "output": output,
        "sha256": fingerprint::sha256_file(&output)?,
        "bytes": std::fs::metadata(&output)?.len(),
        "global_nlon": grid.nlon,
        "global_nlat": grid.nlat,
        "window_i0": window.i0,
        "window_j0": window.j0,
        "window_nlon": window.nlon,
        "window_nlat": window.nlat,
        "active_cells": summary.active_cells,
        "max_elmid": summary.max_elmid,
    });
    let manifest_path = PathBuf::from(format!("{}.manifest.json", output.display()));
    std::fs::write(&manifest_path, serde_json::to_vec_pretty(&manifest)?)
        .with_context(|| format!("cannot write {}", manifest_path.display()))?;
    println!("{}", serde_json::to_string(&manifest)?);
    Ok(())
}

fn cmd_spatial_preflight(opts: &Opts) -> Result<()> {
    eprintln!("note: {SPATIAL_NOTE}");
    let input = opts.need("--input")?;
    let input = input
        .canonicalize()
        .with_context(|| format!("cannot resolve {}", input.display()))?;
    let grid_kind = opts.need_str("--grid-kind")?;
    let summary = colm_srfdata::mesh::inspect_spatial_input(&input, &grid_kind)?;
    let manifest = serde_json::json!({
        "schema": "colm-spatial-input-manifest-v1",
        "grid_kind": grid_kind,
        "input_schema": summary.schema,
        "input": input,
        "sha256": fingerprint::sha256_file(&input)?,
        "bytes": std::fs::metadata(&input)?.len(),
        "element_id_type": summary.element_id_type,
        "nlon": summary.nlon,
        "nlat": summary.nlat,
        "active_cells": summary.active_cells,
        "max_elmid": summary.max_elmid,
        "west": summary.west,
        "east": summary.east,
        "south": summary.south,
        "north": summary.north,
    });
    if let Some(output) = opts.get("--out") {
        std::fs::write(&output, serde_json::to_vec_pretty(&manifest)?)
            .with_context(|| format!("cannot write {output}"))?;
    }
    println!("{}", serde_json::to_string(&manifest)?);
    Ok(())
}

fn existing_absolute(opts: &Opts, name: &str, directory: bool) -> Result<PathBuf> {
    let given = opts.need(name)?;
    let path = given
        .canonicalize()
        .with_context(|| format!("cannot resolve {name} {}", given.display()))?;
    if directory && !path.is_dir() {
        bail!("{name} is not a directory: {}", path.display());
    }
    if !directory && !path.is_file() {
        bail!("{name} is not a file: {}", path.display());
    }
    Ok(path)
}

fn cmd_spatial_new(opts: &Opts) -> Result<PathBuf> {
    eprintln!("note: {SPATIAL_NOTE}");
    let grid_kind = opts.need_str("--grid-kind")?;
    let mesh = existing_absolute(opts, "--mesh", false)?;
    let mesh_summary = colm_srfdata::mesh::inspect_spatial_input(&mesh, &grid_kind)?;
    let forcing = existing_absolute(opts, "--forcing", false)?;
    let forcing_text = std::fs::read_to_string(&forcing)
        .with_context(|| format!("cannot read {}", forcing.display()))?;
    colm_namelist::parse(&forcing_text)
        .with_context(|| format!("cannot parse forcing namelist {}", forcing.display()))?;
    let rawdata = existing_absolute(opts, "--rawdata", true)?;
    let runtime = existing_absolute(opts, "--runtime", true)?;
    let start = parse_date(&opts.need_str("--start")?)?;
    let end = parse_date(&opts.need_str("--end")?)?;
    if start > end {
        bail!("--start {} is later than --end {}", ymd(start), ymd(end));
    }
    let timestep = opts
        .need_str("--timestep")?
        .parse::<f64>()
        .context("--timestep must be a positive number")?;
    if !timestep.is_finite() || timestep <= 0.0 {
        bail!("--timestep must be a positive finite number");
    }

    let out = opts.need("--out")?;
    let name = validated_case_name(opts.get("--name").unwrap_or_else(|| {
        out.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("spatial-case")
            .to_string()
    }))?;
    if out.to_string_lossy().contains(' ') {
        bail!(
            "the case directory must not contain spaces: {}",
            out.display()
        );
    }
    std::fs::create_dir_all(&out).with_context(|| format!("cannot create {}", out.display()))?;
    let out = colm_kernel::manifest::absolute(&out)
        .with_context(|| format!("cannot resolve --out {}", out.display()))?;
    let layout = Layout::new(&out);
    std::fs::create_dir_all(layout.out())?;
    let real = |name: &str| -> Result<f64> {
        let value = opts
            .need_str(name)?
            .parse::<f64>()
            .with_context(|| format!("{name} must be a positive number"))?;
        if !value.is_finite() || value <= 0.0 {
            bail!("{name} must be a positive finite number");
        }
        Ok(value)
    };
    let grid = match grid_kind.as_str() {
        "latlon" => SpatialGrid::LatLon {
            mesh_file: text(&mesh),
            dlon: real("--dlon")?,
            dlat: real("--dlat")?,
        },
        "unstructured" => SpatialGrid::Unstructured {
            mesh_file: text(&mesh),
        },
        "catchment" => SpatialGrid::Catchment {
            mesh_file: text(&mesh),
        },
        other => bail!("--grid-kind must be latlon, unstructured, or catchment, got {other}"),
    };
    let subgrid = match opts
        .get("--mode")
        .unwrap_or_else(|| "igbp".into())
        .to_ascii_lowercase()
        .as_str()
    {
        "igbp" | "usgs" => Subgrid::Lct,
        "pft" => Subgrid::Pft,
        "pc" => Subgrid::Pc,
        other => bail!("spatial --mode must be igbp, usgs, pft, or pc, got {other}"),
    };
    let spec = SpatialCaseSpec {
        name,
        grid,
        window: Window {
            start_year: start.0,
            start_month: start.1,
            start_day: start.2,
            start_sec: 0,
            end_year: end.0,
            end_month: end.1,
            end_day: end.2,
            end_sec: 86400,
        },
        timestep_seconds: timestep,
        dirs: Dirs {
            rawdata: slash(&rawdata),
            runtime: slash(&runtime),
            output: slash(&layout.out()),
            forcing_namelist: text(&forcing),
        },
        domain: SpatialBounds {
            west: mesh_summary.west,
            east: mesh_summary.east,
            south: mesh_summary.south,
            north: mesh_summary.north,
        },
    };
    let mut all = spatial_fields(&spec);
    add_subgrid_fields(&mut all, subgrid);
    add_inactive_process_fields(&mut all);
    let req = required(&all);
    std::fs::write(layout.case_nml(), render(&req))
        .with_context(|| format!("cannot write {}", layout.case_nml().display()))?;
    Ok(out)
}

/// 非有限数不能进 JSON，所以在这里显式转成 `Option`，交给 `serde` 序列化。
fn present(x: f64) -> Option<f64> {
    x.is_finite().then_some(x)
}

/// 分块检查整个单站序列。网格变量仅保留结构信息。
fn station_columns(file: &netcdf::File) -> Result<(Vec<TabularColumn>, Vec<ColumnStats>)> {
    use netcdf::types::NcVariableType;
    let mut columns = Vec::new();
    let mut stats = Vec::new();
    for variable in file.variables() {
        let name = variable.name();
        let lower = name.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "time" | "lat" | "latitude" | "lon" | "longitude" | "x" | "y"
        ) || lower.contains("_gapfill_")
            || lower.ends_with("_qc")
            || !matches!(
                variable.vartype(),
                NcVariableType::Int(_) | NcVariableType::Float(_)
            )
            || colm_forcing::convert::validate_point_series(&variable).is_err()
        {
            continue;
        }
        let mut scan = colm_forcing::tabular::ColumnScan::default();
        const BLOCK: usize = 8192;
        for start in (0..variable.len()).step_by(BLOCK) {
            let slice = variable
                .dimensions()
                .iter()
                .map(|dim| {
                    if dim.name() == "time" {
                        netcdf::Extent::from(start..dim.len().min(start.saturating_add(BLOCK)))
                    } else {
                        netcdf::Extent::Index(0)
                    }
                })
                .collect::<Vec<_>>();
            let mut values = variable
                .get_values::<f64, _>(slice)
                .with_context(|| format!("cannot preview station variable {name}"))?;
            colm_forcing::gapfill::normalize_declared_missing(file, &name, &mut values);
            values.into_iter().for_each(|v| scan.push(Some(v)));
        }
        stats.push(scan.finish());
        columns.push(TabularColumn {
            units: variable_units(file, &name),
            name,
        });
    }
    Ok((columns, stats))
}

fn cmd_forcing_probe(file: &Path, json: bool) -> Result<()> {
    let f = netcdf::open(file).with_context(|| format!("cannot open {}", file.display()))?;
    let time = f
        .variable("time")
        .context("no time variable in forcing file")?;
    colm_forcing::convert::validate_point_series(&time)?;
    let summary = colm_forcing::summarize(file)?;

    let shapes = dataset_probe(&f).shapes;

    let (columns, stats) = station_columns(&f)?;
    let slots = colm_forcing::tabular::guess_slots(&columns, &stats)
        .into_iter()
        .map(|s| SlotProbe {
            index: s.index,
            meaning: s.meaning,
            optional: s.optional,
            units: s.units,
            units_inferred: s.units_inferred,
            review: s.review,
            height: s.height,
            guessed: s.column,
            wants: s.wants,
        })
        .collect();

    let probe = ForcingProbe {
        variables: summary.variables.clone(),
        columns: probe_columns(&columns, &stats),
        shapes,
        slots,
        steps: summary.steps,
        step_seconds: summary.step_seconds,
        step_uniform: summary.step_uniform,
        time_units: summary.time_units.clone(),
        time_first: time.get_value(0)?,
        time_last: time.get_value(summary.steps - 1)?,
        height_v: present(summary.height_v),
        height_t: present(summary.height_t),
        height_q: present(summary.height_q),
    };

    if json {
        println!("{}", serde_json::to_string_pretty(&probe)?);
    } else {
        println!(
            "{} variable(s): {}",
            probe.variables.len(),
            probe.variables.join(", ")
        );
        for s in &probe.slots {
            let g = s.guessed.as_deref().unwrap_or("(none)");
            let u = s.units.as_deref().unwrap_or("?");
            println!(
                "  slot {} ({}){} <- {g} [{u}], wants {}",
                s.index,
                s.meaning,
                if s.optional { ", optional" } else { "" },
                s.wants
            );
        }
        println!(
            "steps={} step_seconds={} uniform={}",
            probe.steps, probe.step_seconds, probe.step_uniform
        );
        println!(
            "reference heights v/t/q = {:?}/{:?}/{:?}",
            probe.height_v, probe.height_t, probe.height_q
        );
    }
    Ok(())
}

/// 强迫场转换：必需槽位自动补齐；只要用户给过
/// `--slot`，未选择的可选槽位就保持未使用。带缺测的变量拦在入口，再转换。
/// **`--slot`/`--height` 的解析
/// 调 `colm_forcing::parse_slot_spec`/`parse_heights`**——那份解析曾经在
/// 独立的 `forcing-convert` 二进制里另有一份，抄第二遍意味着两处要同步改
/// （`convert.rs` 的 `copy_attributes` 就是同一段代码抄三遍、错也有三份
/// 的前车之鉴）。
fn cmd_forcing_convert(
    src: &Path,
    dst: &Path,
    opts: &Opts,
    staging: bool,
    humidity_fallback: Option<(&str, &str)>,
) -> Result<()> {
    let mut given: Vec<colm_forcing::convert::SlotPlan> = opts
        .get_all("--slot")
        .iter()
        .map(|s| colm_forcing::parse_slot_spec(s))
        .collect::<Result<_>>()?;
    let heights = opts
        .get("--height")
        .as_deref()
        .map(colm_forcing::parse_heights)
        .transpose()?;

    let summary = colm_forcing::summarize(src)?;
    let overrides: Vec<(usize, String)> = given
        .iter()
        .map(|s| (s.index, s.source_name.clone()))
        .collect();
    let (resolved, missing) = colm_forcing::resolve_with(&summary.variables, &overrides);
    if !missing.is_empty() {
        for m in &missing {
            eprintln!("  {m}");
        }
        // 把文件里有什么列出来——只说「缺第 3 槽」用户无从下手。
        eprintln!("  {} has: {}", src.display(), summary.variables.join(", "));
        bail!("{} slot(s) unresolved", missing.len());
    }

    let f = netcdf::open(src).with_context(|| format!("cannot open {}", src.display()))?;
    let has_explicit_slots = !given.is_empty();
    for (i, slot) in colm_forcing::SLOTS.iter().enumerate() {
        if given.iter().any(|s| s.index == slot.index) {
            continue;
        }
        if slot.optional && has_explicit_slots {
            continue;
        }
        let Some(name) = resolved.vname[i] else {
            continue;
        };
        given.push(colm_forcing::convert::SlotPlan {
            index: slot.index,
            source_name: name.to_string(),
            source_units: variable_units(&f, name).unwrap_or_default(),
            also_add: Vec::new(),
        });
    }

    // 缺测拦在入口，不在转换里悄悄处理——道理与独立 bin 一致：fill value
    // 换算完还是个数，模型不会因此报错，只会跑出一份看着正常的错误结果。
    if !staging {
        for sp in &given {
            for name in std::iter::once(&sp.source_name).chain(sp.also_add.iter()) {
                let Some(v) = f.variable(name) else { continue };
                let n = variable_missing_count(&v)?;
                if n > 0 {
                    bail!(
                        "{name} has {n} non-finite or declared missing value(s); \
                     fill them before converting — a fill value survives unit \
                     conversion as a plausible-looking number and the model will \
                     run to completion with it"
                    );
                }
            }
        }
    }
    let plan = colm_forcing::convert::Plan {
        slots: given,
        heights,
    };
    if staging && opts.get("--humidity-fallback").is_some() {
        colm_forcing::convert::stage_for_station_import(src, dst, &plan, humidity_fallback)?;
    } else if staging {
        colm_forcing::convert::stage_for_repair(src, dst, &plan)?;
    } else {
        colm_forcing::convert::convert(src, dst, &plan)?;
    }
    println!("wrote {}", dst.display());
    for s in &plan.slots {
        println!(
            "  slot {} <- {} ({})",
            s.index, s.source_name, s.source_units
        );
    }
    Ok(())
}

fn forcing_repair_plan(src: &Path, opts: &Opts) -> Result<colm_forcing::RepairPlan> {
    let mut given = opts
        .get_all("--slot")
        .iter()
        .map(|spec| colm_forcing::parse_slot_spec(spec))
        .collect::<Result<Vec<_>>>()?;
    let summary = colm_forcing::summarize(src)?;
    let overrides = given
        .iter()
        .map(|slot| (slot.index, slot.source_name.clone()))
        .collect::<Vec<_>>();
    let (resolved, missing) = colm_forcing::resolve_with(&summary.variables, &overrides);
    if !missing.is_empty() {
        for problem in &missing {
            eprintln!("  {problem}");
        }
        bail!("{} forcing slot(s) unresolved", missing.len());
    }
    let file = netcdf::open(src).with_context(|| format!("cannot open {}", src.display()))?;
    let has_explicit_slots = !given.is_empty();
    for (position, slot) in colm_forcing::SLOTS.iter().enumerate() {
        if given.iter().any(|given| given.index == slot.index) {
            continue;
        }
        if slot.optional && has_explicit_slots {
            continue;
        }
        let Some(name) = resolved.vname[position] else {
            continue;
        };
        given.push(colm_forcing::convert::SlotPlan {
            index: slot.index,
            source_name: name.to_string(),
            source_units: variable_units(&file, name).unwrap_or_default(),
            also_add: Vec::new(),
        });
    }
    let parse_optional = |name: &str| -> Result<Option<f64>> {
        opts.get(name)
            .map(|value| {
                value
                    .parse::<f64>()
                    .with_context(|| format!("{name} {value:?} is not a number"))
            })
            .transpose()
    };
    Ok(colm_forcing::RepairPlan {
        adaptive: opts.enabled("--adaptive")?,
        rain_reference: opts.get("--rain-reference").map(PathBuf::from),
        slots: given
            .into_iter()
            .map(|slot| colm_forcing::RepairSlot {
                index: slot.index,
                source_name: slot.source_name,
                source_units: slot.source_units,
                also_add: slot.also_add,
            })
            .collect(),
        short_gap_max: opts
            .get("--short-gap")
            .map(|value| value.parse::<usize>())
            .transpose()
            .context("--short-gap must be a non-negative number of time steps")?
            .unwrap_or(3),
        manual_utc_offset: parse_optional("--utc-offset")?,
        latitude: parse_optional("--lat")?,
        longitude: parse_optional("--lon")?,
        era5: opts.get("--era5").map(PathBuf::from),
        min_overlap: opts
            .get("--min-overlap")
            .map(|value| value.parse::<usize>())
            .transpose()
            .context("--min-overlap must be a non-negative sample count")?
            .unwrap_or(24),
    })
}

#[derive(serde::Serialize)]
struct RepairSummaryJson<'a> {
    timezone_offset_hours: f64,
    timezone_source: &'static str,
    timezone_confidence: &'static str,
    timezone_conflict: bool,
    solar_noon_hour: Option<f64>,
    solar_noon_std_hours: Option<f64>,
    latitude: f64,
    longitude: f64,
    start_date: String,
    end_date: String,
    missing: usize,
    unresolved: usize,
    needs_era5: bool,
    #[serde(skip_serializing_if = "<[PathBuf]>::is_empty")]
    era5_inputs: &'a [PathBuf],
    #[serde(skip_serializing_if = "Option::is_none")]
    humidity_limit: Option<serde_json::Value>,
    variables: Vec<RepairVariableJson<'a>>,
}

#[derive(serde::Serialize)]
struct RepairVariableJson<'a> {
    methods: Vec<serde_json::Value>,
    slot: usize,
    variable: &'a str,
    missing: usize,
    quality_rejected: usize,
    short_missing: usize,
    long_missing: usize,
    longest_gap: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    first_gap: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    filled_precip_mm: Option<f64>,
    interpolated: usize,
    nearby: usize,
    era5_corrected: usize,
    external: usize,
    derived: usize,
    upstream: usize,
    unresolved: usize,
}

fn repair_summary_json(summary: &colm_forcing::RepairSummary) -> RepairSummaryJson<'_> {
    RepairSummaryJson {
        timezone_offset_hours: summary.timezone.offset_hours,
        timezone_source: summary.timezone.source.as_str(),
        timezone_confidence: summary.timezone.confidence.as_str(),
        timezone_conflict: summary.timezone.conflict,
        solar_noon_hour: summary.timezone.solar_noon_hour,
        solar_noon_std_hours: summary.timezone.solar_noon_std_hours,
        latitude: summary.latitude,
        longitude: summary.longitude,
        start_date: unix_date(summary.start_utc),
        end_date: unix_date(summary.end_utc),
        missing: summary.missing(),
        unresolved: summary.unresolved(),
        needs_era5: summary.needs_era5(),
        era5_inputs: &summary.era5_inputs,
        humidity_limit: summary.humidity_limit.as_ref().map(|limit| {
            serde_json::json!({
                "count": limit.count,
                "first_step": limit.first_step,
                "first_utc": limit.first_utc,
                "qair": limit.qair,
                "saturation": limit.saturation,
            })
        }),
        variables: summary
            .variables
            .iter()
            .map(|variable| RepairVariableJson {
                methods: variable
                    .methods
                    .iter()
                    .map(|m| {
                        let mut row = serde_json::json!({
                            "method":m.method, "gap_steps":m.gap_steps, "validation":m.validation,
                            "filled":m.filled, "mae":m.mae, "rmse":m.rmse, "bias":m.bias,
                            "correlation":m.correlation,
                        });
                        if let Some(r) = &m.rain {
                            row["rain"] = serde_json::json!({
                                "season": r.season, "windows": r.windows,
                                "hits": r.hits, "misses": r.misses, "false_alarms": r.false_alarms,
                                "hit_mae_mm": r.hit_mae_mm, "wet_mae_mm": r.wet_mae_mm,
                                "amount_mae_mm": r.amount_mae_mm, "ranked": r.ranked,
                            });
                        }
                        row
                    })
                    .collect(),
                slot: variable.slot,
                variable: &variable.variable,
                missing: variable.missing,
                quality_rejected: variable.quality_rejected,
                short_missing: variable.short_missing,
                long_missing: variable.long_missing,
                longest_gap: variable.longest_gap,
                first_gap: variable.first_gap,
                filled_precip_mm: variable.filled_precip_mm,
                interpolated: variable.interpolated,
                nearby: variable.nearby,
                era5_corrected: variable.era5_corrected,
                external: variable.external,
                derived: variable.derived,
                upstream: variable.upstream,
                unresolved: variable.unresolved,
            })
            .collect(),
    }
}

fn unix_date(seconds: i64) -> String {
    let (year, month, day) = colm_forcing::civil_from_days(seconds.div_euclid(86400));
    format!("{year:04}-{month:02}-{day:02}")
}

fn print_repair_summary(summary: &colm_forcing::RepairSummary, json: bool) -> Result<()> {
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&repair_summary_json(summary))?
        );
        return Ok(());
    }
    println!(
        "timezone UTC{:+} ({}) at {}, {}; missing={}, unresolved={}",
        summary.timezone.offset_hours,
        summary.timezone.source.as_str(),
        summary.latitude,
        summary.longitude,
        summary.missing(),
        summary.unresolved()
    );
    if let Some(limit) = &summary.humidity_limit {
        let seconds = limit.first_utc.rem_euclid(86400);
        println!(
            "  Qair above saturation at {} step(s), first at step {} ({} {:02}:{:02}:{:02} UTC): {:.6} > {:.6} g/kg. File values retained. CoLM POINT limits humidity at runtime. Check temperature, pressure and humidity.",
            limit.count,
            limit.first_step + 1,
            unix_date(limit.first_utc),
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60,
            limit.qair * 1000.,
            limit.saturation * 1000.,
        );
    }
    for variable in &summary.variables {
        println!(
            "  slot {} {}: missing={}, qc_rejected={}, short={}, long={}, interpolated={}, nearby={}, ERA5-Land={}, external={}, derived={}, upstream={}, unresolved={}",
            variable.slot,
            variable.variable,
            variable.missing,
            variable.quality_rejected,
            variable.short_missing,
            variable.long_missing,
            variable.interpolated,
            variable.nearby,
            variable.era5_corrected,
            variable.external,
            variable.derived,
            variable.upstream,
            variable.unresolved
        );
        for row in &variable.methods {
            println!(
                "    {} gap_steps={} filled={} validation={} MAE={:?} RMSE={:?} bias={:?} r={:?}",
                row.method,
                row.gap_steps,
                row.filled,
                row.validation,
                row.mae,
                row.rmse,
                row.bias,
                row.correlation
            );
            if let Some(r) = &row.rain {
                println!(
                    "      rain period={} windows={} hits={} misses={} false_alarms={} hit_mae_mm={:?} wet_mae_mm={:?} amount_mae_mm={:?} ranked={}",
                    r.season.unwrap_or("all"), r.windows, r.hits, r.misses, r.false_alarms,
                    r.hit_mae_mm, r.wet_mae_mm, r.amount_mae_mm, r.ranked
                );
            }
        }
    }
    Ok(())
}

fn cmd_era5land_download(
    destination: &Path,
    latitude: f64,
    longitude: f64,
    start: &str,
    end: &str,
) -> Result<()> {
    if !(-90.0..=90.0).contains(&latitude) || !(-180.0..=180.0).contains(&longitude) {
        bail!("ERA5-Land point is outside the valid latitude/longitude range");
    }
    let start_date = parse_date(start)?;
    let end_date = parse_date(end)?;
    if start_date > end_date {
        bail!("ERA5-Land start date {start} is after end date {end}");
    }
    require_cds_api_config()?;
    std::fs::create_dir_all(destination)
        .with_context(|| format!("cannot create {}", destination.display()))?;
    let script = destination.join("download_era5land.py");
    std::fs::write(&script, ERA5LAND_DOWNLOADER)
        .with_context(|| format!("cannot write {}", script.display()))?;

    let (python, python_args) = python_candidates(cfg!(windows))
        .into_iter()
        .find(|(program, prefix)| {
            std::process::Command::new(program)
                .args(*prefix)
                .arg("-c")
                .arg("import cdsapi")
                .status()
                .is_ok_and(|status| status.success())
        })
        .context(
            "Python cdsapi is unavailable. Install it with `python -m pip install cdsapi`, \
             configure ~/.cdsapirc, and accept the ERA5-Land dataset terms in CDS",
        )?;
    let grid_lat = (latitude * 10.0).round() / 10.0;
    let grid_lon = (longitude * 10.0).round() / 10.0;
    let point_cache = destination.join(colm_forcing::era5_point_cache_name(grid_lat, grid_lon));
    let output = std::process::Command::new(python)
        .args(python_args)
        .arg(&script)
        .arg(point_cache)
        .arg(format!("{grid_lat:.1}"))
        .arg(format!("{grid_lon:.1}"))
        .arg(start)
        .arg(end)
        .output()
        .with_context(|| format!("cannot launch {python}"))?;
    if !output.status.success() {
        bail!(
            "ERA5-Land download failed. Check ~/.cdsapirc and accept the dataset terms at \
             https://cds.climate.copernicus.eu/datasets/reanalysis-era5-land-timeseries\n{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    print!("{}", String::from_utf8_lossy(&output.stdout));
    Ok(())
}

fn python_candidates(windows: bool) -> Vec<(&'static str, &'static [&'static str])> {
    if windows {
        vec![("py", &["-3"]), ("python", &[]), ("python3", &[])]
    } else {
        vec![("python3", &[]), ("python", &[])]
    }
}

fn require_cds_api_config() -> Result<()> {
    let variables = if cfg!(windows) {
        ["USERPROFILE", "HOME"]
    } else {
        ["HOME", "USERPROFILE"]
    };
    let home = variables
        .into_iter()
        .find_map(|name| std::env::var_os(name).filter(|value| !value.is_empty()))
        .context("无法确定用户主目录，不能查找 ~/.cdsapirc")?;
    require_cds_api_config_at(&PathBuf::from(home).join(".cdsapirc"))
}

fn require_cds_api_config_at(path: &Path) -> Result<()> {
    let metadata = std::fs::metadata(path).with_context(|| cds_api_config_help(path))?;
    if !metadata.is_file() || metadata.len() == 0 {
        bail!(cds_api_config_help(path));
    }
    std::fs::File::open(path).with_context(|| cds_api_config_help(path))?;
    Ok(())
}

fn cds_api_config_help(path: &Path) -> String {
    let install = if cfg!(windows) {
        "py -m pip install cdsapi"
    } else {
        "python -m pip install cdsapi"
    };
    format!(
        "没有找到可用的 CDS API 配置：{}\n\
         请按以下步骤配置：\n\
         1. 登录 https://cds.climate.copernicus.eu/how-to-api\n\
         2. 将该页面提供的配置内容原样保存到 {}\n\
         3. 运行 `{install}` 安装客户端\n\
         4. 打开 https://cds.climate.copernicus.eu/datasets/reanalysis-era5-land-timeseries 并接受数据许可\n\
         5. 返回 CoLM Desktop，再次点击 ERA5-Land 下载。\n\
         软件只检查该文件是否存在、非空且可读，不会显示或上传其中的凭据。",
        path.display(),
        path.display()
    )
}

#[cfg(test)]
mod era5land_download_tests {
    use super::*;

    #[test]
    fn a_missing_cds_config_gives_complete_setup_steps() {
        let path = std::env::temp_dir().join(format!(
            "colm-cdsapi-missing-{}-.cdsapirc",
            std::process::id()
        ));
        let message = require_cds_api_config_at(&path).unwrap_err().to_string();
        let install = if cfg!(windows) {
            "py -m pip install cdsapi"
        } else {
            "python -m pip install cdsapi"
        };
        for expected in [
            path.to_string_lossy().as_ref(),
            "https://cds.climate.copernicus.eu/how-to-api",
            install,
            "reanalysis-era5-land",
            "不会显示或上传",
        ] {
            assert!(
                message.contains(expected),
                "missing {expected:?}: {message}"
            );
        }
    }

    #[test]
    fn point_download_uses_one_long_timeseries_request() {
        assert!(ERA5LAND_DOWNLOADER.contains("reanalysis-era5-land-timeseries"));
        assert!(
            ERA5LAND_DOWNLOADER.contains(r#""date": [f"{start.isoformat()}/{end.isoformat()}"]"#)
        );
        assert!(!ERA5LAND_DOWNLOADER.contains("for (year, month)"));
        assert!(ERA5LAND_DOWNLOADER.contains("saved_start <= start and saved_end >= end"));
        assert!(ERA5LAND_DOWNLOADER.contains("fcntl.flock"));
        assert!(ERA5LAND_DOWNLOADER.contains("msvcrt.locking"));
        assert!(ERA5LAND_DOWNLOADER.contains("errno.EACCES, errno.EAGAIN"));
        assert!(!ERA5LAND_DOWNLOADER.contains("21600"));
    }

    #[test]
    fn windows_python_launcher_is_supported() {
        assert!(python_candidates(true).contains(&("py", &["-3"])));
    }
}

const ERA5LAND_DOWNLOADER: &str = r#"#!/usr/bin/env python3
import json
import errno
import os
import shutil
import sys
import time
from datetime import date, timedelta
from pathlib import Path
from zipfile import ZipFile, is_zipfile

import cdsapi

cache = Path(sys.argv[1])
lat = float(sys.argv[2])
lon = float(sys.argv[3])
start = date.fromisoformat(sys.argv[4]) - timedelta(days=1)
end = date.fromisoformat(sys.argv[5]) + timedelta(days=1)

variables = [
    "2m_temperature",
    "2m_dewpoint_temperature",
    "surface_pressure",
    "total_precipitation",
    "10m_u_component_of_wind",
    "10m_v_component_of_wind",
    "surface_solar_radiation_downwards",
    "surface_thermal_radiation_downwards",
]

cache.mkdir(parents=True, exist_ok=True)
key = f"era5land_timeseries_{start.isoformat()}_{end.isoformat()}"
manifest_path = cache / f"{key}.json"
request = {
    "variable": variables,
    "location": {"longitude": lon, "latitude": lat},
    "date": [f"{start.isoformat()}/{end.isoformat()}"],
    "data_format": "netcdf",
}

def cached_files_cover_request():
    for candidate in cache.glob("era5land_timeseries_*.json"):
        try:
            manifest = json.loads(candidate.read_text(encoding="utf-8"))
            saved = manifest.get("request", {})
            saved_dates = saved.get("date", [])
            if (saved.get("variable") != variables
                    or saved.get("location") != request["location"]
                    or len(saved_dates) != 1):
                continue
            saved_start, saved_end = map(date.fromisoformat, saved_dates[0].split("/"))
            files = [cache / name for name in manifest.get("files", [])]
            if saved_start <= start and saved_end >= end and files \
                    and all(path.stat().st_size > 0 for path in files):
                return files
        except (AttributeError, FileNotFoundError, OSError, TypeError, ValueError):
            continue
    return []

if cached_files_cover_request():
    print(f"cached {cache}", flush=True)
    print(f"ERA5-Land cache ready: {cache}")
    raise SystemExit(0)

# One point cache has one writer. OS advisory locks are released automatically
# when a downloader exits or crashes, so a long CDS queue can never be mistaken
# for a stale writer and two processes cannot install the same cache together.
lock = cache / ".download.lock"
lock_handle = lock.open("a+b")
lock_handle.seek(0, os.SEEK_END)
if lock_handle.tell() == 0:
    lock_handle.write(b"0")
    lock_handle.flush()
while True:
    try:
        lock_handle.seek(0)
        if os.name == "nt":
            import msvcrt
            msvcrt.locking(lock_handle.fileno(), msvcrt.LK_NBLCK, 1)
        else:
            import fcntl
            fcntl.flock(lock_handle.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
        break
    except OSError as error:
        if error.errno not in (errno.EACCES, errno.EAGAIN):
            raise
        print("another ERA5-Land request is writing this shared point cache; waiting…", flush=True)
        time.sleep(2)

download = cache / f".{key}.{os.getpid()}.download"
created = []
try:
    if cached_files_cover_request():
        print(f"cached {cache}", flush=True)
        raise SystemExit(0)
    print(f"submitting {lat:.1f}, {lon:.1f}: {start} to {end}; CDS may queue the request", flush=True)
    cdsapi.Client().retrieve("reanalysis-era5-land-timeseries", request).download(str(download))
    if is_zipfile(download):
        with ZipFile(download) as archive:
            members = [member for member in archive.infolist()
                       if not member.is_dir() and Path(member.filename).suffix.lower() == ".nc"]
            if not members:
                raise RuntimeError("ERA5-Land response contains no NetCDF file")
            for index, member in enumerate(members):
                target = cache / f"{key}_{index:02d}_{Path(member.filename).name}"
                part = target.with_suffix(target.suffix + ".part")
                with archive.open(member) as source, part.open("wb") as destination:
                    shutil.copyfileobj(source, destination)
                part.replace(target)
                created.append(target)
    else:
        target = cache / f"{key}.nc"
        download.replace(target)
        created.append(target)
    if not created or any(path.stat().st_size == 0 for path in created):
        raise RuntimeError("ERA5-Land download produced an empty NetCDF file")
    manifest = {
        "dataset": "reanalysis-era5-land-timeseries",
        "request": request,
        "files": [path.name for path in created],
    }
    temporary_manifest = manifest_path.with_suffix(".json.part")
    temporary_manifest.write_text(json.dumps(manifest, indent=2), encoding="utf-8")
    temporary_manifest.replace(manifest_path)
    print(f"ERA5-Land cache ready: {cache}")
finally:
    if download.exists():
        download.unlink()
    lock_handle.seek(0)
    if os.name == "nt":
        msvcrt.locking(lock_handle.fileno(), msvcrt.LK_UNLCK, 1)
    else:
        fcntl.flock(lock_handle.fileno(), fcntl.LOCK_UN)
    lock_handle.close()
"#;

/// 新一轮运行清除旧 history。同一轮的后续年份沿用此前的输出。
///
/// 目录不存在（第一次跑）返回 0，不报错。
fn prepare_history(out: &Path, continuing_year: bool) -> Result<usize> {
    let dir = out.join("history");
    for path in [out.parent(), Some(out), Some(dir.as_path())]
        .into_iter()
        .flatten()
    {
        let Ok(metadata) = std::fs::symlink_metadata(path) else {
            continue;
        };
        if metadata.file_type().is_symlink() {
            bail!(
                "refusing to clear history through symlink {}",
                path.display()
            );
        }
    }
    if continuing_year {
        return Ok(0);
    }
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return Ok(0);
    };
    let mut n = 0;
    for e in rd.flatten() {
        let p = e.path();
        if p.file_name()
            .and_then(|x| x.to_str())
            .is_some_and(|x| x.contains("_hist_") && x.ends_with(".nc"))
        {
            std::fs::remove_file(&p).with_context(|| format!("cannot remove {}", p.display()))?;
            n += 1;
        }
    }
    Ok(n)
}

/// 算例的**全部** history 文件，按名字排序。
///
/// 这里原来有两个各取一个文件的函数：`metrics` 取第一个、`series` 取最后
/// 一个。**在只跑十天的黄金算例上永远只有一个文件**，所以两者从来没有
/// 分歧过；而一个 11 年的站点会写出 132 个月度文件，于是指标算的是
/// 2002 年 1 月、曲线画的是 2012 年 12 月，谁也不知道。
///
/// 实测 AT-Neu：只看 2002 年 1 月时 Rnet 的观测均值是 -32.6 W/m²
/// （阿尔卑斯草地的隆冬，本来就是负的），Qh/Qle 的 R² 近 0 ——
/// 看上去像模型烂掉了，其实是在拿一个雪被覆盖的月份评一个 11 年的模拟。
fn history_files(out: &Path) -> Result<Vec<PathBuf>> {
    let dir = out.join("history");
    let mut h: Vec<PathBuf> = std::fs::read_dir(&dir)
        .with_context(|| format!("no history at {}", dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                (n.contains("_hist_") || n.contains("_cdr_hist_")) && n.ends_with(".nc")
            })
        })
        .collect();
    // 文件名是 `NAME_hist_YYYY-MM.nc`，月份补零，所以字典序就是时间序。
    // 但不假设它一定如此 —— `read_history` 会验证拼出来的时间轴单调递增。
    h.sort();
    if h.is_empty() {
        bail!("no *_hist_*.nc under {}", dir.display());
    }
    Ok(h)
}

/// 跨全部 history 文件读一个变量，接成一条。
///
/// 各月度文件的 `time` 用同一个原点（`minutes since 1900-1-1`，实测
/// 2002-01 与 2012-12 都是），所以直接首尾相接即可，不需要逐文件换算。
///
/// **要验证单调递增。** 文件名排序碰巧等于时间序，但那是约定不是保证；
/// 顺序错了的结果是一条乱序的曲线和一批错配的指标 —— 两者都不会报错。
fn read_history(files: &[PathBuf], var: &str) -> Result<Vec<f64>> {
    Ok(read_history_many(files, &[var])?
        .remove(var)
        .expect("the requested variable is present in the result map"))
}

fn history_stream_name_with_case<'a>(path: &'a Path, known_case: Option<&str>) -> &'a str {
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let grandparent = path
        .parent()
        .and_then(|dir| dir.parent())
        .and_then(|dir| dir.file_name())
        .and_then(|name| name.to_str());
    for case in known_case.into_iter().chain(grandparent) {
        if let Some(rest) = file_name
            .strip_prefix(case)
            .and_then(|tail| tail.strip_prefix('_'))
        {
            if rest.starts_with("cdr_hist_") {
                return "cdr";
            }
            if let Some(suffix) = rest.strip_prefix("hist_") {
                let prefix = suffix.split('_').next().unwrap_or_default();
                return if prefix.as_bytes().first().is_some_and(u8::is_ascii_digit) {
                    "primary"
                } else {
                    prefix
                };
            }
        }
    }
    if file_name.contains("_cdr_hist_") {
        return "cdr";
    }
    let suffix = file_name
        .split_once("_hist_")
        .map(|(_, suffix)| suffix)
        .unwrap_or_default();
    let prefix = suffix.split('_').next().unwrap_or_default();
    if prefix.as_bytes().first().is_some_and(u8::is_ascii_digit) {
        "primary"
    } else {
        prefix
    }
}

#[cfg(test)]
fn history_stream_name(path: &Path) -> &str {
    history_stream_name_with_case(path, None)
}

fn infer_flat_cdr_case_prefix(files: &[PathBuf]) -> Option<String> {
    let mut pre_hist_stems = std::collections::BTreeSet::<&str>::new();
    for path in files {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if let Some((stem, _)) = name.split_once("_hist_") {
            pre_hist_stems.insert(stem);
        }
    }
    // If both `<case>_hist_...` and `<case>_cdr_hist_...` exist, then `pre_hist_stems` contains
    // both `<case>` and `<case>_cdr`. Picking `<case>` avoids misclassifying `<name>_cdr_hist_`!
    pre_hist_stems.iter().find_map(|stem| {
        let base = stem.strip_suffix("_cdr")?;
        pre_hist_stems.contains(base).then(|| base.to_owned())
    })
}

fn history_streams(files: &[PathBuf]) -> Vec<Vec<PathBuf>> {
    let flat_case = infer_flat_cdr_case_prefix(files);
    let mut streams = std::collections::BTreeMap::<&str, Vec<PathBuf>>::new();
    for path in files {
        let name = history_stream_name_with_case(path, flat_case.as_deref());
        streams.entry(name).or_default().push(path.clone());
    }
    let mut out = Vec::with_capacity(streams.len());
    if let Some(primary) = streams.remove("primary") {
        out.push(primary);
    }
    out.extend(streams.into_values());
    out
}

fn primary_history_files(files: &[PathBuf]) -> Vec<PathBuf> {
    history_streams(files)
        .into_iter()
        .next()
        .unwrap_or_else(|| files.to_vec())
}

fn files_with_variables(files: &[PathBuf], vars: &[&str]) -> Result<Vec<PathBuf>> {
    for stream in history_streams(files) {
        let first = stream.first().expect("empty streams were removed");
        let file =
            netcdf::open(first).with_context(|| format!("cannot open {}", first.display()))?;
        if vars.iter().all(|name| file.variable(name).is_some()) {
            return Ok(stream);
        }
    }
    bail!("no history file contains {}", vars.join(", "))
}

fn history_has_variables(files: &[PathBuf], vars: &[&str]) -> bool {
    files_with_variables(files, vars).is_ok()
}

fn read_history_many_from(
    files: &[PathBuf],
    vars: &[&str],
    point: Option<(f64, f64)>,
) -> Result<std::collections::BTreeMap<String, Vec<f64>>> {
    let mut out = vars
        .iter()
        .map(|name| ((*name).to_string(), Vec::new()))
        .collect::<std::collections::BTreeMap<_, _>>();
    for f in files {
        let file = netcdf::open(f).with_context(|| format!("cannot open {}", f.display()))?;
        for name in vars {
            let values = match point {
                Some(point) => read_file_at_point(&file, f, name, point)?,
                None => read_file_1d(&file, f, name)?,
            };
            out.get_mut(*name)
                .expect("all names were inserted")
                .extend(values);
        }
    }
    if let Some(time) = out.get("time") {
        check_increasing(time).with_context(|| {
            format!(
                "the history files in {} do not concatenate into an increasing time axis; sorting by file name is not giving chronological order here",
                files[0].parent().unwrap_or(Path::new(".")).display()
            )
        })?;
    }
    Ok(out)
}

/// Read scalar history variables from the file series that actually contains them.
/// Main and material history are separate NetCDF series with duplicate timestamps; do
/// not concatenate both just because both names match `*_hist_*.nc`.
fn read_history_many(
    files: &[PathBuf],
    vars: &[&str],
) -> Result<std::collections::BTreeMap<String, Vec<f64>>> {
    read_history_many_at(files, vars, None)
}

/// 同 [`read_history_many`]；给了 `point`（经度, 纬度）时，格点变量取这个点所在那一格的时间序列
/// （区域里的通量站、水文站）。
fn read_history_many_at(
    files: &[PathBuf],
    vars: &[&str],
    point: Option<(f64, f64)>,
) -> Result<std::collections::BTreeMap<String, Vec<f64>>> {
    let wants_time = vars.contains(&"time");
    let data_vars = vars
        .iter()
        .copied()
        .filter(|name| *name != "time")
        .collect::<std::collections::BTreeSet<_>>();
    if data_vars.is_empty() {
        return read_history_many_from(&primary_history_files(files), vars, point);
    }

    let mut out = std::collections::BTreeMap::new();
    let mut found = std::collections::BTreeSet::new();
    let mut reference_time: Option<Vec<f64>> = None;
    for stream in history_streams(files) {
        let first = stream.first().expect("empty streams were removed");
        let file =
            netcdf::open(first).with_context(|| format!("cannot open {}", first.display()))?;
        let stream_vars = data_vars
            .iter()
            .copied()
            .filter(|name| !found.contains(name) && file.variable(name).is_some())
            .collect::<Vec<_>>();
        drop(file);
        if stream_vars.is_empty() {
            continue;
        }
        let mut request = Vec::new();
        if wants_time || reference_time.is_some() {
            request.push("time");
        }
        request.extend(stream_vars.iter().copied());
        let mut data = read_history_many_from(&stream, &request, point)?;
        if let Some(time) = data.remove("time") {
            if let Some(reference) = &reference_time {
                if reference != &time {
                    bail!(
                        "history streams use different time axes for {}",
                        stream_vars.join(", ")
                    );
                }
            } else {
                reference_time = Some(time);
            }
        }
        for name in stream_vars {
            out.insert(
                name.to_string(),
                data.remove(name).expect("stream variable requested"),
            );
            found.insert(name);
        }
    }
    for name in data_vars {
        if !found.contains(name) {
            bail!("{} has no variable {}", files[0].display(), name);
        }
    }
    if wants_time {
        out.insert(
            "time".into(),
            reference_time.unwrap_or_else(|| {
                read_history_many_from(&primary_history_files(files), &["time"], None)
                    .unwrap_or_default()
                    .remove("time")
                    .unwrap_or_default()
            }),
        );
    }
    Ok(out)
}

/// 拼出来的时间轴必须严格递增。
///
/// **顺序错了不会报错**，只会给出一条乱序的曲线和一批错配的指标。
/// 相等也不行：两个文件的时间重叠说明同一时刻被写了两次，
/// 而配对会把其中一个悄悄丢掉。
fn check_increasing(t: &[f64]) -> Result<()> {
    for (i, value) in t.iter().enumerate() {
        if !value.is_finite() {
            bail!("time at index {i} is not finite: {value}");
        }
    }
    for (i, w) in t.windows(2).enumerate() {
        if w[1] <= w[0] {
            bail!("time goes from {} to {} at index {}", w[0], w[1], i);
        }
    }
    Ok(())
}

#[cfg(test)]
fn netcdf_test_lock() -> &'static std::sync::Mutex<()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
}

#[cfg(test)]
fn netcdf_test_guard() -> std::sync::MutexGuard<'static, ()> {
    netcdf_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
#[path = "history_tests.rs"]
mod history_tests;
#[cfg(test)]
#[path = "opts_tests.rs"]
mod opts_tests;

#[cfg(test)]
#[path = "run_stage_tests.rs"]
mod run_stage_tests;

#[cfg(test)]
#[path = "window_tests.rs"]
mod window_tests;

#[cfg(test)]
#[path = "forcing_probe_tests.rs"]
mod forcing_probe_tests;
#[cfg(test)]
mod station_column_tests;

#[cfg(test)]
mod spinup_replay_tests {
    use super::*;

    fn case_dir() -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "colm-cli-spinup-replay-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("case.nml"), "&nl_colm\n/\n").unwrap();
        path
    }

    fn enable(case: &Path) {
        std::fs::write(
            case.join("spinup.nml"),
            "&nl_colm_spinup\nreplay_start=.true.\n/\n",
        )
        .unwrap();
    }

    #[test]
    fn spinup_replay_preserves_legacy_cases_and_rejects_unsupported_modes() {
        let case = case_dir();
        let cli = case.join("missing-cli");
        preflight_spinup_replay(&case, ModelEngine::Fortran, &cli).unwrap();
        enable(&case);
        assert!(preflight_spinup_replay(&case, ModelEngine::Fortran, &cli)
            .unwrap_err()
            .to_string()
            .contains("requires --engine rust"));
        std::fs::write(
            case.join("case.nml"),
            "&nl_colm\nDEF_file_mesh='mesh.nc'\n/\n",
        )
        .unwrap();
        assert!(preflight_spinup_replay(&case, ModelEngine::Rust, &cli)
            .unwrap_err()
            .to_string()
            .contains("single-point"));
        std::fs::remove_dir_all(case).unwrap();
    }

    #[test]
    fn disabled_spinup_does_not_require_replay_capability_but_still_validates_configuration() {
        let case = case_dir();
        let cli = case.join("missing-cli");
        enable(&case);
        std::fs::write(
            case.join("case.nml"),
            "&nl_colm\nDEF_simulation_time%spinup_year=0\n/\n",
        )
        .unwrap();
        preflight_spinup_replay(&case, ModelEngine::Fortran, &cli).unwrap();
        preflight_spinup_replay(&case, ModelEngine::Rust, &cli).unwrap();
        std::fs::write(case.join("spinup.nml"), "invalid").unwrap();
        assert!(preflight_spinup_replay(&case, ModelEngine::Fortran, &cli).is_err());
        enable(&case);
        std::fs::write(
            case.join("case.nml"),
            "&nl_colm\nDEF_simulation_time%spinup_year='0'\n/\n",
        )
        .unwrap();
        assert!(preflight_spinup_replay(&case, ModelEngine::Fortran, &cli)
            .unwrap_err()
            .to_string()
            .contains("must be an integer"));
        std::fs::remove_dir_all(case).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn spinup_replay_checks_selected_frozen_engine_before_delegation() {
        use std::os::unix::fs::PermissionsExt;
        let case = case_dir();
        enable(&case);
        let cli = case.join("colm-cli");
        let engine = case.join("colm-rs");
        let opts = Opts {
            positional: vec![case.display().to_string()],
            flags: vec![
                ("--kernel".into(), case.display().to_string()),
                ("--frozen-model-cli".into(), cli.display().to_string()),
            ],
        };
        // No CLI executable exists: rejection must happen before delegation.
        for (script, supported) in [
            ("#!/bin/sh\nexit 0\n", false),
            ("#!/bin/sh\necho COLM_SPINUP_REPLAY_V1\nexit 1\n", false),
            (
                "#!/bin/sh\n[ \"$1\" = --spinup-replay-capability ] || exit 1\necho COLM_SPINUP_REPLAY_V1\n",
                true,
            ),
        ] {
            std::fs::write(&engine, script).unwrap();
            std::fs::set_permissions(&engine, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert_eq!(
                preflight_spinup_replay(&case, ModelEngine::Rust, &cli).is_ok(),
                supported
            );
            let error = execute_selected_run(&opts, &provenance::Version::Official, None)
                .unwrap_err()
                .to_string();
            assert!(
                error.contains(if supported {
                    "cannot query fingerprint policy"
                } else {
                    "does not support spinup replay"
                }),
                "{error}"
            );
        }
        std::fs::remove_dir_all(case).unwrap();
    }
}

#[cfg(test)]
mod input_fingerprint_option_tests {
    use super::*;

    #[test]
    fn recording_is_opt_in_and_strict_replay_cannot_disable_it() {
        let case = std::env::temp_dir().join(format!(
            "colm-fingerprint-option-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&case).unwrap();
        let option = |value: Option<&str>| Opts {
            positional: vec![case.to_string_lossy().into_owned()],
            flags: value
                .map(|value| vec![("--record-input-fingerprints".into(), value.into())])
                .unwrap_or_default(),
        };
        assert!(!record_input_fingerprints(&option(None), &case).unwrap());
        assert!(!record_input_fingerprints(&option(Some("0")), &case).unwrap());
        assert!(record_input_fingerprints(&option(Some("1")), &case).unwrap());
        assert!(record_input_fingerprints(&option(Some("yes")), &case).is_err());
        std::fs::write(case.join("replay-input-identity.json"), "{}").unwrap();
        assert!(record_input_fingerprints(&option(None), &case).unwrap());
        assert!(record_input_fingerprints(&option(Some("0")), &case).unwrap());
        std::fs::remove_dir_all(case).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn delegated_engine_must_explicitly_exclude_forcing_fingerprints() {
        use std::os::unix::fs::PermissionsExt;
        let path = std::env::temp_dir().join(format!(
            "colm-policy-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        for (payload, supported) in [
            ("{}", false),
            (r#"{"forcing_content_policy":"excluded-v1"}"#, true),
            (r#"{"forcing_content_policy":"full"}"#, false),
        ] {
            std::fs::write(
                &path,
                format!(
                    "#!/bin/sh\n[ \"$1\" = fingerprint-policy ] || exit 9\nprintf '%s\\n' '{}'\n",
                    payload
                ),
            )
            .unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert_eq!(require_forcing_exclusion(&path).is_ok(), supported);
        }
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn selected_stage_still_requires_upstream_preprocessing() {
        assert_eq!(
            required_upstream_stages(Some(Stage::Colm)),
            vec![Stage::MkSrfData, Stage::MkIniData]
        );
        assert_eq!(
            required_upstream_stages(Some(Stage::MkIniData)),
            vec![Stage::MkSrfData]
        );
        assert!(required_upstream_stages(None).is_empty());
    }
}

#[cfg(test)]
mod stdin_auth_tests {
    use super::command_reads_stdin_auth;

    /// GUI 对远端研究的 `study-verified-side` 也走 `ssh_cli_json`，凭据只写在 stdin 上；
    /// 该命令会现场连服务器，且研究 pin 到别的 CLI 时整条转交。少列它就会让子进程只能
    /// BatchMode（P1-8 同类），所以这里把策略钉住。
    #[test]
    fn ssh_credentials_on_stdin_are_read_only_by_commands_that_use_them() {
        for command in [
            "remote-run",
            "remote-study-run",
            "remote-study-fetch",
            "remote-build-kernel",
            "history-replay",
            "run-replay",
            "study-verified-side",
        ] {
            assert!(command_reads_stdin_auth(command), "{command}");
        }
        // `study-verify-comparison` 只读本机评估证据，`study-compare` 只读本地记录/来源；
        // 两者都不建 SSH，不能抢读调用方 stdin 上的凭据。
        for command in ["study-verify-comparison", "study-compare", "study-status"] {
            assert!(!command_reads_stdin_auth(command), "{command}");
        }
    }

    /// 转交时凭据必须原样送一行，然后关闭 stdin，让子进程能读到 EOF 而不是挂住。
    #[cfg(unix)]
    #[test]
    fn a_delegated_verified_side_receives_the_one_line_credential() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!(
            "colm-stdin-forward-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let received = dir.join("received.txt");
        let fake = dir.join("fake-cli");
        std::fs::write(
            &fake,
            format!("#!/bin/sh\ncat > '{}'\n", received.display()),
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let opts = crate::Opts {
            positional: vec![dir.display().to_string()],
            flags: Vec::new(),
        };
        let line = "{\"host\":\"server\",\"username\":\"researcher\",\"auth\":\"key\"}\n";
        assert_eq!(
            crate::study_version::run_pinned_command(
                &fake,
                "study-verified-side",
                &opts,
                Some(line),
            )
            .unwrap(),
            0
        );
        assert_eq!(std::fs::read_to_string(&received).unwrap(), line);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(test)]
mod option_boundary_tests {
    use super::*;
    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).into()).collect()
    }
    #[test]
    fn option_terminator_preserves_all_remaining_positional_arguments() {
        let opts =
            Opts::parse(&args(&["--root", "root", "--", "--case", "--offline", "x"])).unwrap();
        assert_eq!(opts.get("--root").as_deref(), Some("root"));
        assert_eq!(opts.positional, ["--case", "--offline", "x"]);
        assert_eq!(opts.get("--offline"), None);
        assert!(Opts::parse(&args(&["--"])).unwrap().positional.is_empty());
    }

    #[test]
    fn command_arguments_preserve_valid_unicode_and_reject_invalid_encoding() {
        assert_eq!(
            command_arguments([std::ffi::OsString::from("站点")]).unwrap(),
            ["站点"]
        );
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            let error = command_arguments([std::ffi::OsString::from_vec(vec![0xff])]).unwrap_err();
            assert!(error.to_string().contains("argument 1 is not valid UTF-8"));
        }
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStringExt;
            let error = command_arguments([std::ffi::OsString::from_wide(&[0xd800])]).unwrap_err();
            assert!(error.to_string().contains("argument 1 is not valid UTF-8"));
        }
    }

    #[test]
    fn missing_values_do_not_consume_flags_and_repeated_values_are_predictable() {
        assert!(Opts::parse(&args(&["--root", "--offline"])).is_err());
        let opts = Opts::parse(&args(&[
            "--value", "-1", "--root", "first", "--root", "last", "--slot", "1=a", "--slot", "2=b",
        ]))
        .unwrap();
        assert_eq!(opts.get("--value").as_deref(), Some("-1"));
        assert_eq!(opts.get("--root").as_deref(), Some("last"));
        assert_eq!(opts.get_all("--slot"), ["1=a", "2=b"]);
    }

    #[test]
    fn scheduler_directives_keep_their_leading_dashes() {
        let opts = Opts::parse(&args(&[
            "--host",
            "server",
            "--directive",
            "--mem=64G",
            "--directive",
            "--qos=normal",
            "--directive",
            "-p gpu",
        ]))
        .unwrap();
        assert_eq!(
            opts.get_all("--directive"),
            ["--mem=64G", "--qos=normal", "-p gpu"]
        );
        assert!(Opts::parse(&args(&["--directive"])).is_err());
        assert!(Opts::parse(&args(&["--root", "--host", "server"])).is_err());
    }

    #[test]
    fn fortran_engine_rejects_active_cdr_toml_and_allows_disabled() {
        let dir =
            std::env::temp_dir().join(format!("colm_cli_cdr_engine_gate_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let case_nml = dir.join("case.nml");
        std::fs::write(&case_nml, "&nl_colm\n/\n").unwrap();

        // Missing cdr.toml: Fortran allowed
        reject_fortran_cdr_config(true, ModelEngine::Fortran, &case_nml).unwrap();
        assert!(rust_model_cdr_arguments(&case_nml).unwrap().is_empty());

        // [cdr] enabled = false: Fortran allowed, no --cdr arg
        std::fs::write(dir.join("cdr.toml"), "[cdr]\nenabled = false\n").unwrap();
        reject_fortran_cdr_config(true, ModelEngine::Fortran, &case_nml).unwrap();
        assert!(rust_model_cdr_arguments(&case_nml).unwrap().is_empty());

        // [cdr] enabled = true: Fortran rejected, Rust allowed and passes --cdr
        let cdr_path = dir.join("cdr.toml");
        std::fs::write(&cdr_path, "[cdr]\nenabled = true\n").unwrap();
        let err = reject_fortran_cdr_config(true, ModelEngine::Fortran, &case_nml).unwrap_err();
        assert!(err.to_string().contains("--engine rust"));
        reject_fortran_cdr_config(true, ModelEngine::Rust, &case_nml).unwrap();
        reject_fortran_cdr_config(false, ModelEngine::Fortran, &case_nml).unwrap();
        assert_eq!(
            rust_model_cdr_arguments(&case_nml).unwrap(),
            vec!["--cdr".to_owned(), cdr_path.display().to_string()]
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
