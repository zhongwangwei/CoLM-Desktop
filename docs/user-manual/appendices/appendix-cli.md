# 附录 C：CLI 命令参考

## C.1 命令索引

以下 79 组用法按 `colm-cli --help` 的顺序排列。初次使用可运行 `colm-cli wizard`，直接新建模拟可运行 `colm-cli init`。表中列出各组用法的首行，跨行参数和其余选项见 C.2。

| 序号 | 用法 | 用途 |
|---|---|---|
| 1 | `colm-cli` | 标准输入和输出均为终端时，打开主菜单。 |
| 2 | `colm-cli wizard` | 显式打开主菜单。输入 `back` 返回，`q` 退出。 |
| 3 | `colm-cli init` | 进入新建模拟向导，检查后保存到新的 YAML 文件。 |
| 4 | `colm-cli config init [--kind latlon\|single_point\|unstructured\|catchment] [--out colm.yaml]` | 生成指定模拟类型的 YAML 模板。默认打印，`--out` 会覆盖同名文件。 |
| 5 | `colm-cli config validate <colm.yaml> [--json 1] [--no-path-check 1]` | 校验 YAML 和输入路径。仅检查配置时加 `--no-path-check 1`。 |
| 6 | `colm-cli config render <colm.yaml> [--out <dir>] [--json 1]` | 按配置写出算例文件和适用的调度脚本。 |
| 7 | `colm-cli config run <colm.yaml> [--dry-run 1] [--out <dir>] [--kernel <dir>] [--submit-remote 1]` | 按配置运行或提交作业。`--dry-run 1` 只生成文件和执行计划。指定远程主机时，加 `--submit-remote 1` 才会用 tar 和 SSH 上传项目并提交作业。 |
| 8 | `colm-cli config export <case-dir> [--out colm.yaml]` | 把已有算例导出为 YAML。默认打印到终端。 |
| 9 | `colm-cli scan --dir <Sitedata 目录> [--forcing-dir <Forcing 目录>]` | 扫描站点目录并匹配强迫文件。`--quick 1` 只读站点文件。 |
| 10 | `colm-cli site-new --out <site.nc> --lon <度> --lat <度> [--landtype N] [--crop 1] [--overwrite 1]` | 用经纬度创建站点文件，可指定地类及原始数据目录。 |
| 11 | `colm-cli site-pfts <site.nc> [--crop 1] [--landtype N]` | 查询站点的植物功能型及其比例。 |
| 12 | `colm-cli case-land-classes <case-dir>` | 列出网格算例地表数据中实际出现的地类。 |
| 13 | `colm-cli new --site <site.nc> --out <dir> [--name N] [--start Y-M-D] [--end Y-M-D]` | 用站点文件和命令行参数直接创建算例。 |
| 14 | `colm-cli run <case-dir> --kernel <dir> [--stream 1] [--force 1] [--ranks N]` | 运行已有算例。可指定阶段、引擎和预处理程序。 |
| 15 | `colm-cli model-list\|prune\|get\|create\|draft\|save-draft\|freeze\|migrate-case\|rollback\|make-run\|attach-network` | 管理模型修订、草稿、迁移、回滚及运行副本。 |
| 16 | `colm-cli model-code-ls\|model-code-file --model-root DIR (--version ID --revision N \| --draft-id ID --expected-generation N) [--dir D \| --path P]` | 列出指定修订或草稿的目录，或读取单个源码文件。 |
| 17 | `colm-cli model-changes --model-root DIR --version ID --revision N [--against ID --against-revision N]` | 查看代码、参数、物理方案与网络的版本差异。 |
| 18 | `colm-cli study-save-version <study-dir> --member best\|ID --name NAME --model-root DIR [--note TEXT]` | 把指定研究成员的参数保存为模型版本。 |
| 19 | `colm-cli version-check --name N --kernel <dir> [--engine rust\|fortran]` | 检查模型版本与内核、引擎的匹配情况。 |
| 20 | `colm-cli produced-by <case-dir>` | 查看生成算例结果的模型来源。 |
| 21 | `colm-cli fingerprint-policy` | 查看驱动数据的指纹排除规则。 |
| 22 | `colm-cli full-input-identity <case-dir>` | 校验配置与非驱动输入的 SHA256 指纹。 |
| 23 | `colm-cli metrics <case-dir> --obs <Flux.nc> [--spinup N] [--from UNIX] [--to UNIX]` | 匹配观测和模拟时间序列，计算误差等指标。 |
| 24 | `colm-cli hybrid-install <case-dir> --model <x.onnx\|x.mlp.json> --slot pft\|land_class` | 将训练好的模型安装到算例的指定插槽。 |
| 25 | `colm-cli hybrid-check <case-dir> --kernel <dir>` | 用预处理结果检查模型输入和推理输出。 |
| 26 | `colm-cli hybrid-climate <case-dir> --kernel <dir>` | 在模拟时段内为各地表单元计算气候特征。 |
| 27 | `colm-cli hybrid-fit --studies <dir,dir,...> --network <net.json> --kernel <dir> --out <x.mlp.json>` | 使用研究结果与算例特征拟合神经网络。 |
| 28 | `colm-cli hybrid-studies <dir> [--depth N]` | 查找可供拟合的参数率定研究。 |
| 29 | `colm-cli hybrid-info <case-dir>` | 查看混合模型的配置和校验结果。 |
| 30 | `colm-cli hybrid-remove <case-dir>` | 删除混合模型配置及其引用的模型和标准化文件。 |
| 31 | `colm-cli evaluation-catalog <case-dir> --obs <Flux.nc>` | 列出评估变量并检查模拟和观测数据是否可用。 |
| 32 | `colm-cli evaluation-plan <case-dir> --obs <Flux.nc> --kernel <dir>` | 根据算例配置和内核预览可评估的目标。 |
| 33 | `colm-cli ws-create / ws-list / ws-status / …` | 管理开发工作区、源码修改、编译、测试与对照实验。 |
| 34 | `colm-cli history-subset <case-dir> --out <dir> [--vars f_a,f_b] [--from YYYY-MM] [--to YYYY-MM] [--compress N] [--list 1]` | 按变量和月份裁剪、压缩历史输出。 |
| 35 | `colm-cli history-catalog <case-dir>` | 列出历史文件、时间步和变量。 |
| 36 | `colm-cli history-map <case-dir> --var <name> --index <step>` | 读取指定时间步的空间分布图。 |
| 37 | `colm-cli history-repos --history-root <dir> [--desktop-path P] [--upstream-path P]` | 查看本地代码仓库的注册信息与历史覆盖情况。 |
| 38 | `colm-cli history-sync --history-root <dir> --repository desktop\|colm_upstream\|both [--offline]` | 初始化或更新代码历史缓存。可选择离线模式。 |
| 39 | `colm-cli history-track --history-root <dir> --repository selected\|desktop\|colm_upstream\|both` | 追踪变量修改历史、本地改动和上下游对应关系。 |
| 40 | `colm-cli history-commit --history-root <dir> --repository desktop\|colm_upstream --sha <40 hex>` | 查看指定代码提交的详细信息。 |
| 41 | `colm-cli series <case-dir> --vars f_rnet,f_fsena [--from UNIX] [--to UNIX]` | 提取一个或多个变量的时间序列。 |
| 42 | `colm-cli study-parameters` | 列出研究可用的参数。 |
| 43 | `colm-cli remote-mkdir --host <服务器> --path <现有父目录> --name <新目录名>` | 在服务器的已有目录下创建子目录。 |
| 44 | `colm-cli remote-history-cleanup --host <服务器> --root <工作目录> --job <作业> --operation <运行> --expected-path <目录> [--whole-case 1] [--delete 1]` | 预览远程作业目录清理范围，显式指定删除选项后执行。 |
| 45 | `colm-cli remote-history-cleanup --host <服务器> --root <工作目录> --project 1 --expected-path <项目目录> [--delete 1]` | 预览远程项目目录清理范围，显式指定删除选项后执行。 |
| 46 | `colm-cli remote-read <运行目录> --command history-catalog\|series\|energy-summary [--vars …] [--from …] [--to …] [--max-points N]` | 读取远程运行目录中的变量、序列或能量摘要。 |
| 47 | `colm-cli remote-engine-progress --host <服务器> --root <工作目录>` | 查询远程引擎准备进度。 |
| 48 | `colm-cli remote-load --host <服务器>` | 查看服务器负载。 |
| 49 | `colm-cli remote-confirm-stopped <case-dir> --job ID --confirmed-stopped 1` | 核实远程进程已停止后，关闭缺少退出结果的作业记录。 |
| 50 | `colm-cli study-preflight <case-root> --spec study.json` | 检查基准算例和研究方案。 |
| 51 | `colm-cli study-create <case-root> --spec study.json` | 根据方案创建研究。 |
| 52 | `colm-cli study-status <study-dir>` | 查看研究状态。 |
| 53 | `colm-cli study-run <study-dir> --kernel <dir> [--stream 1] [--preprocessors rust\|fortran]` | 运行研究并可选择实时显示日志。 |
| 54 | `colm-cli study-export <study-dir> --out <dir>` | 导出研究结果。 |
| 55 | `colm-cli study-apply-preview <study-dir> --member <id\|best>` | 预览应用指定研究成员参数后的变化。 |
| 56 | `colm-cli study-pause\|study-resume\|study-cancel <study-dir>` | 暂停、恢复研究或取消尚未开始的任务。 |
| 57 | `colm-cli study-finalize-cancel <study-dir> --pid <pid>` | 调度进程退出后记录取消结果。 |
| 58 | `colm-cli study-finalize-idle-cancel <study-dir>` | 确认无活动调度器后完成取消。 |
| 59 | `colm-cli study-retry <study-dir> [--include-review 1]` | 将失败成员重新放回队列，可选择纳入待复核成员。 |
| 60 | `colm-cli study-apply <study-dir> --member <id\|best> --out <dir> [--name N]` | 使用指定成员的参数创建独立算例。 |
| 61 | `colm-cli study-result <study-dir> --path <result.json>` | 读取并校验单个研究成员的结果。 |
| 62 | `colm-cli study-verified-side <study-dir>` | 读取已核验的单侧研究版本、成绩和输入证据。 |
| 63 | `colm-cli study-verify-comparison <study-dir> [--member <id>[,<id>...]]` | 核对用于比较的研究记录和指定成员输出。 |
| 64 | `colm-cli all --site <site.nc> --out <dir> --kernel <dir> [--obs <Flux.nc>] [--name N]` | 从站点文件开始创建并运行算例，可指定观测文件。 |
| 65 | `colm-cli observation-table-probe <obs.csv\|txt\|tsv> [--json 1 [--columns-only 1]]` | 探测观测表的字段，可仅读取列信息。 |
| 66 | `colm-cli observation-table-convert <obs.csv\|txt\|tsv> <Observation-dir>` | 把观测表按站点转换为观测 NetCDF 文件。 |
| 67 | `colm-cli forcing-probe <met.nc> [--json 1]` | 检查站点气象强迫文件。 |
| 68 | `colm-cli forcing-table-probe <forcing.csv\|txt\|tsv> [--json 1 [--preview 1]]` | 探测气象表的字段、坐标和时间列，可预览数据。 |
| 69 | `colm-cli forcing-table-convert <src.csv\|txt\|tsv> <Forcing-dir>` | 按站点拆分气象表并生成中间文件。 |
| 70 | `colm-cli netcdf-probe <data.nc> [--json 1]` | 探测 NetCDF 文件中的变量、单位和观测高度。 |
| 71 | `colm-cli mesh-new --out <mesh.nc> --nlon N --nlat N [--grid-kind latlon\|unstructured]` | 创建规则网格或非结构网格文件。 |
| 72 | `colm-cli spatial-preflight --grid-kind latlon\|unstructured\|catchment --input <mesh.nc>` | 检查空间输入字段并记录文件指纹。 |
| 73 | `colm-cli spatial-new --grid-kind latlon\|unstructured\|catchment --mesh <mesh.nc>` | 从网格、气象强迫和地表数据创建空间算例。 |
| 74 | `colm-cli forcing-convert <src.nc> <dst.nc> [--slot N=name:units[+extra] ...] [--height V,T,Q]` | 转换强迫文件。自定义标量风速可单独指定 `--slot 6=spd_10m:m/s`。自定义矢量风需同时指定槽 5（东向）和槽 6（北向）。 |
| 75 | `colm-cli forcing-stage <src.nc> <staged.nc> [--slot N=name:units[+extra] ...] [--height V,T,Q]` | 暂存强迫场供后续修复，暂存文件不能直接用于模拟。 |
| 76 | `colm-cli forcing-gap-probe <src.nc> [--slot N=name:units[+extra] ...]` | 诊断缺口与时区，保留原文件。 |
| 77 | `colm-cli forcing-repair <src.nc> <dst.nc> [--slot N=name:units[+extra] ...]` | 生成带逐时质量控制信息的修复文件。 |
| 78 | `colm-cli station-gap-preview <met.nc> --variable NAME [--focus ZERO_BASED_STEP] --json 1` | 按气象变量和时间步预览站点数据缺口。 |
| 79 | `colm-cli era5land-download <dst-dir> --lat LAT --lon LON --start YYYY-MM-DD --end YYYY-MM-DD` | 使用本机配置的 CDS API 下载指定地点和时段的 ERA5-Land 数据。 |

## C.2 完整 `--help` 原文

```text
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
                   # 输出 PFT/PC 站点的非零 PFT 类型与归一化比例
  colm-cli case-land-classes <case-dir>     # land classes present in a gridded case's landdata (JSON)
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
                   # 默认预检；只清理身份已核实且已完成的独占服务器运行目录
  colm-cli remote-read <运行目录> --command history-catalog|series|energy-summary [--vars …] [--from …] [--to …] [--max-points N]
  colm-cli remote-engine-progress --host <服务器> --root <工作目录>
  colm-cli remote-load --host <服务器>
                   # 只读：登录节点负载与内存、各分区占用、排队与自己的作业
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
                   # 读取并校验单个成员结果
  colm-cli study-verified-side <study-dir>
                   # 只读返回单侧研究的版本、成绩与已核对的完整输入证据（schema 1 JSON）
  colm-cli study-verify-comparison <study-dir> [--member <id>[,<id>...]]
                   # 只读核验本地研究证据，供远程比较检查使用（schema 1 JSON）；
                   # --member 让指定成员也按 best/baseline 的标准核验原始输出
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
                           # 写一份带逐时 QC 的修复中间文件，原文件不动
  colm-cli station-gap-preview <met.nc> --variable NAME [--focus ZERO_BASED_STEP] --json 1
  colm-cli era5land-download <dst-dir> --lat LAT --lon LON --start YYYY-MM-DD --end YYYY-MM-DD
                           # 用本机 Python cdsapi 和 ~/.cdsapirc 下载对应 0.1° 格点
```
