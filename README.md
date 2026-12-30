<p align="center">
  <img src="gui/public/assets/colm-icon.png" width="96" alt="CoLM Desktop 图标">
</p>

<h1 align="center">CoLM Desktop</h1>

<p align="center">
  面向 CoLM202X 站点、区域与全球空间模拟的跨平台桌面工作台<br>
  <strong>中文</strong> | <a href="README.en.md">English</a>
</p>

<p align="center">
  <a href="https://github.com/zhongwangwei/CoLM-Desktop/actions/workflows/ci.yml"><img src="https://github.com/zhongwangwei/CoLM-Desktop/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/zhongwangwei/CoLM-Desktop/releases/tag/v0.3.0-beta.23"><img src="https://img.shields.io/badge/version-v0.3.0--beta.23-orange" alt="当前测试版：v0.3.0-beta.23"></a>
  <img src="https://img.shields.io/badge/status-Beta-orange" alt="状态：Beta">
  <img src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue" alt="许可证：MIT OR Apache-2.0">
  <img src="https://img.shields.io/badge/platform-macOS%20%7C%20Windows%20%7C%20Linux-lightgrey" alt="平台">
</p>

CoLM Desktop 将 CoLM202X 的站点与空间建例、参数约束、三阶段运行和结果评估整合到一个图形界面中。地表数据（`mksrfdata`）、初始场（`mkinidata`）与模型主循环（`colm`）三个阶段全部由 **Rust 引擎**完成，结果与 CoLM202X 原版**逐位一致**。安装包开箱即用，无需安装 Rust、Fortran、MPI 或 NetCDF 编译环境。

> [!WARNING]
> **当前版本为 `0.3.0-beta.23` 测试版。** 功能仍在快速迭代，可能存在已知或未知缺陷。请保留原始数据与算例备份，正式科研使用前务必独立核验结果。

> [!IMPORTANT]
> 支持**站点**与**空间**两类模拟。空间模拟覆盖流域、区域与 **0.1° 全球**范围，可用经纬度网格、非结构网格与流域网格；Rust 引擎的空间主循环支持 **Linux 集群多节点**（`srun`/`mpiexec`）与块级 SPMD，已在 8 节点 tianhe 上跑通 0.1° 全球 10 天片。多个站点可作为独立算例并发运行；参数率定、不确定性分析和 AI 研究也可用于流域、区域和全球算例。

## 下载

前往 [v0.3.0-beta.23 测试版发布页](https://github.com/zhongwangwei/CoLM-Desktop/releases/tag/v0.3.0-beta.23) 下载对应平台的安装包：

| 平台 | 架构 | 发行格式 |
|---|---|---|
| macOS | Apple Silicon | `.dmg` |
| macOS | Intel x86_64 | `.dmg` |
| Windows | x86_64 | `.msi` / `.exe` |
| Linux | x86_64 | `.AppImage` / `.deb` / `.rpm` |

安装包包含桌面端、命令行 `colm-cli`、Rust 引擎（`mksrfdata-rs`、`mkinidata-rs`、`colm-rs`）与示例站点。尚未发布的平台或开发版可以按下文从源码运行。

## 终端助手

终端无需打开桌面窗口：`colm-agent chat --project-root /你的项目目录` 可直接对话，支持流式回答、写操作审批和历史会话恢复。模型服务地址、模型、API 格式和思考程度可通过 `colm-agent config` 设置；也可选择现有 Codex、Claude Code、OpenCode 后端。

pip 分发暂时停用，不再生成或发布 wheel。桌面端与原生 CLI 继续可用，详见 [终端助手使用说明](docs/terminal-assistant.md)。

## 0.3.0-beta.23 的主要变化

- 本机和服务器默认安装 OpenBench 3.5.0。已有环境可在“比较”页选择对应机器，展开“安装、重装与维护”，点击“安装最新版”。
- Windows 首次下载地图底图时，若未自定义证书文件，软件会使用专用 Python 环境中的证书包。
- 使用新版 OpenBench 时，新生成的评估配置会启用内嵌图片的独立报告。

## 0.3.0-beta.22 的主要变化

- 拉回服务器结果时可以选择本机保存目录，完成后可查看拉回的内容和位置。配置计算资源后返回模拟页面会保留草稿。
- 改进小屏窗口和助手抽屉，修复审批等待、文档检索恢复和 macOS SSH 连接问题。
- 修复 Windows 终端向导的盘符路径校验、模型替换失败时旧文件被覆盖，以及共享配置和历史目录的写入保护。
- 修正城市通量、土壤阻力和同位素输运。流域在历史统计周期内续跑时会核对累加量，旧断点缺少必要信息时请从统计周期边界重新开始。

## 0.3.0-beta.21 的主要变化

- 修复 Windows 启动读取模型内核频繁超时的问题：启动枚举仅检查内核清单与可执行文件在场并合并并发扫描，真正执行 Fortran 阶段前继续做完整 SHA-256 校验；仅读取配置元数据的界面命令改用清单读取。
- 精简 Windows 生产内核调试段，单套 `default` 内核体积由约 31.3 MB 降至约 16.2 MB，减小杀毒实时扫描与安装包开销。

## 0.3.0-beta.20 的主要变化

- 更新比较页自管的 OpenBench。安装状态显示是否已安装最新版，已有环境可原地更新。

## 0.3.0-beta.19 的主要变化

- 工作区完整写入进程标记后再发布写锁。挂起的站点探测超时后释放工作名额，其他站点可继续读取。
- 打开算例、保存配置及相关校验在后台执行，存储响应缓慢时仍可操作界面。

## 0.3.0-beta.18 的主要变化

- LAND 集群预设识别 land02 和当前 Slurm 分区 first，界面及手册说明从 land02 提交新任务。

## 0.3.0-beta.17 的主要变化

- 作物站点的 CROP 开关按站点数据显示为只读。站点探测和工作区锁等待设有时限。
- 支持 Namelist 同行多项赋值。工作区写锁可识别旧版进程，Git 补丁预演只允许修改临时工作树。
- 打包任务长期待核实时，可在确认对应站点进程已停止后关闭记录，并保留原提交与复核依据。
- 修复 macOS 上 SSH 认证请求分段到达时偶发断开的情况。

## 0.3.0-beta.16 的主要变化

- 按站点实际结果判定远程打包任务是否结束。载体提前退出时继续核实站点状态，避免重复运行。
- 补丁部分失败时恢复本次改动，保留外部编辑和暂存内容。进程退出后由操作系统释放工作区写锁。
- 保存 Fortran 空间算例的 CROP 要求，统一 Rust 作物运行时校验，减少批量读取站点时的重复探测。
- 修正短周期 history 的时间区间和步长验证。配对不足时给出诊断。
- 修复 Softplus 溢出，支持 Namelist 组首行赋值和行内结束符。改进边界层高度配置的写入顺序及错误恢复。

## 0.3.0-beta.15 的主要变化

- 工作区补丁按文件头识别路径。文件编辑、替换和自动快照串行执行，失败时恢复本次变更。
- 清除某一类物质参数文件时，其他文件继续使用冻结资产。边界层高度设置与强迫文件一起保存。
- 统一作物开关、播种日和站点数据的识别，显示 Rust 引擎支持的运行时配置，保留 Fortran 内核要求。
- 区分打包任务的排队、调度器查询失败和已确认结束。同一 SSH 会话可以接收同时等待的认证请求。
- 支持从长 ID 草稿派生源码，刷新随包分发的用户手册版本。

## 0.3.0-beta.14 的主要变化

- 恢复历史研究结果写入新草稿的兼容性。旧官方草稿保存、冻结和复制源码时使用已有的源码身份。
- 检查实际打包内容与快照编号是否一致。打包失败时保留已有归档。
- 保护仍被原生符号链接使用的文件和目录。克隆和冻结保留链接需要的空目录，并支持 Git 稀疏检出。

## 0.3.0-beta.13 的主要变化

- 拒绝文件自覆盖、硬链接自覆盖及重叠目录替换，保护参考答案目录及重命名来源。
- 参数草稿保留父版本冻结时的代码；冻结检查失败时不再提前改写草稿。
- 源码复制保留实际文件字节与 Git 属性，修复 Windows 默认换行转换导致的版本指纹变化。
- 统一源码打包与上传校验，保留链接所需空目录并拒绝缺失依赖和无效链接。
- 新源码身份覆盖编译时嵌入的 namelist 与城市 NetCDF 表；历史冻结版本保留原校验协议，升级源码后使用新协议。

## 0.3.0-beta.12 的主要变化

- Windows 从内置源码或源码包创建代码工作区时复用跨平台解压流程。
- 编辑工作区配置后同步关联副本，保持冻结和打包时的源码指纹有效，并拒绝相互冲突的外部编辑。
- 拒绝经不存在目录或普通文件跳转的断链，统一 Linux、macOS 与 Windows 的源码校验。
- Windows 普通用户安装验证覆盖工作区创建、配置编辑和源码重新打包。

## 0.3.0-beta.11 的主要变化

- 修复 Windows 随包源码的符号链接兼容问题，保持模型版本指纹与冻结源码校验一致。
- 加快开发构建的启动校验，并准确显示模型版本初始化阶段。
- 发布流程增加 Windows 普通用户安装后的首次启动与缓存复用检查。

## 0.3.0-beta.10 的主要变化

- 远程登录按需弹出私钥口令或密码输入框，支持 SSH config、密钥、密码及密钥与密码组合，并延长跳板连接的认证等待时间。
- 服务器默认数据路径支持浏览和预填，land 集群预设使用通用名称，登录节点可由用户设置。
- 修复旧算例中模型修订与算例参数的覆盖关系，以及材料设置编辑后的预览与保存一致性。
- 修复铵态氮更新、物质收支记录及强迫场二氧化碳单位换算，并更新用户手册。

## 0.3.0-beta.9 的主要变化

- 配置默认实数值按 namelist 可读格式保存，输出变量根据实际写出入口、计算引擎和运行条件判断可用性。
- 多站比较保留失败站点及原因，缺少观测文件仅影响对应站点，本机比较并发遵循 CPU 数量上限。
- 修复新建向导的初始引擎提示、后台运行完成后结果页的选择保留，以及配置变化后失效的输出选项。
- 运行与历史展示实际启动线程和程序信息，迁移与运行共用取消和配置写保护，启动记录写入失败时保留实际阶段结果。
- 清理助手失效入口，重新生成随安装包分发的用户手册及参数附录。

## 0.3.0-beta.8 的主要变化

- 历史补录在后台执行，读取旧项目目录变慢时仍可正常启动和加载模型内核。
- Rust 作物运行按算例识别作物设置，冻结模型与远端研究核对实际程序能力。
- 研究自动匹配内核，恢复已有研究时保留冻结设计，可从历史记录选择项目，并按实际前处理参数核对已完成任务的指纹。
- 项目算例改为卡片展示，仓库新增包含 48 张截图的用户手册。

## 0.3.0-beta.7 的主要变化

- 修改准备页的表格变量映射后要求重新拆分，避免继续使用旧映射的暂存数据。恢复草稿后，作物建站方案的显示与实际提交一致。
- 远程比较报告的下载清单合并嵌套路径，避免 macOS 取回报告时出现自硬链接错误。
- 模型修订版的远程运行和研究自动携带源算例内的普通输入文件，并更新运行清单中的服务器路径。外部数据目录通过显式映射定位。
- 硬链接不可用时明确拒绝默认发布站点文件，显式授权覆盖后才能替换目标。

## 0.3.0-beta.6 的主要变化

- **模拟配置**：修复空间强迫场标识校验、项目重开回填，以及界面和助手对只读配置的约束。
- **运行设置**：阶段、强制重跑与输入指纹设置跨页面和重启保存；批量运行补齐阶段入口，并保留各服务器的并行预算。
- **数据与版本保护**：准备页支持草稿和产物安装；默认发布拒绝覆盖已有文件；模型修订清理在项目离线或绑定无法核实时停止。
- **结果与历史**：明确不同时间尺度的评估窗口语义，修复时间基准、历史导出、远程运行排序与按次取回报告。
- **助手**：减少保存设置时的界面阻塞，补齐重配失败提示、配置校验与中英文错误信息。

## 0.3.0-beta.5 的主要变化（发布记录）

- **比较页（OpenBench 评估）**：OpenBench 私有安装在软件自己的目录里；跨项目、跨版本比较模拟，可在本机或服务器上评估（日志实时显示、可停止，只取回报告）。可登记模型变量、参考数据和非标准模拟；一个变量可选多份参考；指标和评分从已安装的 OpenBench 里勾选；时间尺度增加年、月气候态。
- **研究（率定、不确定性分析、AI）**：并入"新建修改版"，四步向导，结果经草稿写进新版本；支持流域、区域和全球算例；显示收敛过程和观测对各参数的约束程度；站点目标可按日或月平均比较、变量可加权、共享参数可按站点交叉验证；结果不比默认参数好时拒绝写回。
- **模型版本**：版本库与工作台分开；可在软件里或任意外部编辑器里修改版本源码，自动记录改动；冻结前检查编译与测试；可比较任意两个版本。
- **地类参数**：地类参数表按类别覆盖，在各尺度生效；气孔参数表按地类调；示踪物与河流泥沙参数可在参数对话框中修改。
- **服务器运行**：站点批次按节点打包，支持 Slurm、LSF、PBS 和没有调度器的机器；登录节点先编引擎，不能上网的服务器可由桌面端送去依赖；结果在服务器上读取，只传回要画的部分；常用集群有内置预设。
- **AI 助手**：可附加本机 PDF、DOCX 和文本文档；网页搜索改用 DeepSeek Search API；文档检索可选接入本机 Xerj（默认关闭，可用用户自己运行的节点，或由应用启动并托管安装包随附的固定版本节点；随附 sidecar 使安装包每平台约增加 122 MB；候选召回后仍由 CoLM 重读原文并核对版本/哈希/知识绑定；Xerj 随应用升级而升级，不做独立静默升级）；页面上的按钮都登记为助手可执行的操作，危险操作仍要人工确认；可追踪变量在官方 CoLM 与 CoLM-Desktop 两个仓库中的提交/PR 历史及引入关系（只读；作者时间、提交时间与引入时间分开；理由分作者记录/代码推断/未记录，缓存离线可用，不编造出处）；内置 API 按当前模型配置的上下文窗口预算请求，接近窗口时提示并折叠较早的工具结果，未知模型的窗口留空会要求先填写而不是猜；单轮生成上限提高到 40 次，到上限可一键继续。
- **界面与安全**：关窗或退出前，如有未保存的修改或在跑的任务会先询问；崩溃后残留的本机运行在下次启动时清理；侧栏改为"历史""资源"；按逐页点验和外部审查修复了一批界面问题。
- 两个引擎的结果仍然逐位一致。

## 0.3.0-beta.4 的主要变化

- **界面重建**：以模型版本为中心的新界面；历史记录改为卡片，点击即在对话框中查看详情，可一键清空（可选同时删除本机算例文件夹与未确认结束的记录）。
- **计算资源默认路径**：本机与每台服务器可登记默认项目目录、地表数据、Runtime 与强迫场路径；新建模拟自动填入，新建后改用的路径同步回计算资源。
- **版本管理**：可删除修改版、清理旧的官方版本及只被它们使用的源码快照。
- **远程运行**：服务器作业每 10 秒自动核对状态；远程建算例时目标已存在会复用目录；修复 NFS 上清理失败掩盖真实错误的问题；`.prj` 文件名大小写不同也能识别。
- **流域汇流**：流域/区域经纬度算例默认用区域河网；全球河网汇流去掉低效的嵌套并行。
- **研究与历史**：按记录设置重跑恢复为非严格重跑；Study 状态与锁、取回与删除流程的多处数据安全修复。
- 两个引擎的结果仍然逐位一致。

## 0.3.0-beta.3 的主要变化

本节保留已发布版本的界面说明；当前源码的入口见下文「使用流程」。

- **河湖汇流可选**：首页"还要打开哪些过程？"里与 BGC 并列的"河湖汇流"卡片决定是否计算河道（新 namelist 开关 `DEF_USE_GridRiverLakeFlow`）。不选时不建河网、不汇流，也不出现"河道与水库"页；陆面结果不变。卡片会按流域边界、区域或非结构 mesh 提醒它们与河网的单元流域可能不一致。
- **区域河网不再拉进无关河系**：只在打开分汊时才沿分汊通道合并河系；河道 unitcat 输出截到模拟范围，与陆面 history 逐格对齐。新建经纬度网格算例的历史输出分辨率跟模拟网格一致。
- **水库调度**：流域网格支持水库调度；经纬度网格的水库参数缺省读单元流域文件自带的 GRanD 表。
- **打开已有算例**：首页与"文件与目录"页可直接打开磁盘上的算例，自动恢复它的网格、次网格、各过程开关、内核与建例时的输入。
- **运行与日志**：Rust 引擎运行时进度条逐步前进；日志按阶段分段、写出文件汇总成一行；空间算例按引擎只显示线程数或 MPI 进程数；开跑前不再逐个检查 RawData 里的几十万个文件。
- **界面精简**：前处理入口隐藏；分块与 MPI IO 分组、区域单元流域等不需要用户决定的选项不再显示。
- 两个引擎的结果仍然逐位一致。

## 0.3.0-beta.2 的主要变化

- **大规模空间算例更快**：history 累加改为按 patch 并行，续跑快照只在写续跑时做；流域河湖汇流的四倍精度除法提速；装配阶段去掉重复的路径解析与 PFT 参数查表；植物水力、光合与变饱和土壤水里复用同参数的 `pow`。珠江流域（3.6 万 patch）3 天算例从约 9–10 分钟降到约 6.5 分钟。
- **所有改动都不改变计算结果**：流域、站点与经纬度网格算例与上一版及 Fortran 原版逐位一致。
- 设 `COLM_RS_TIMING=1` 运行 `colm-rs`，结束时打印主循环各段耗时。

## 0.3.0-beta.1 的主要变化

- **流域网格接入 Rust 引擎**：集水区与 HRU 水文单元上的坡面流、河湖汇流（四倍精度求和）、地下侧向流与动态湖全部移植，输出流域历史、流域重启与 `catch_parameters.nc`，与原版逐位一致。
- **全部网格类型默认使用 Rust 引擎**：站点、经纬度网格、非结构网格、流域网格。
- **大规模空间算例的装配与续跑写出**改为按 patch 局部存取：上万个 patch 的分块装配从数十分钟降到数十秒，内存不再随 patch 数平方增长。
- **共享内存并行**：patch 推进与大河系汇流按单元多线程；同时运行多个算例时自动平分 CPU 核。

## 核心能力

| 能力 | 说明 |
|---|---|
| 模型版本与算例 | 版本管理代码、参数、物理配置和网络；算例管理地点、输入、时段与输出，运行使用独立副本 |
| 站点与算例管理 | 扫描站点目录与匹配输入，打开已有算例，或从内置示例创建独立算例 |
| 参数覆盖 | 在版本库搜索目录，记录 IGBP/USGS/PFT/PC 与过程文件作用域，保存稀疏覆盖并导入导出 |
| CSV/TXT 多站点前处理 | 自动识别逗号、制表符、分号或空白长表，按站点拆分并统一生成标准单站 NetCDF；可同步批量生成站点文件 |
| 强迫场缺测修复 | 短缺口按变量物理含义插值；长缺口换算至 UTC 后匹配 ERA5-Land 最近格点，并基于重叠观测进行偏差订正与逐时 QC 留痕 |
| Rust 模拟引擎 | 地表数据、初始场与主循环全部由 Rust 实现，覆盖 LCT / PFT / PC、BGC、作物、城市、湖泊、臭氧、示踪剂、LULCC、网格河道/水库汇流与流域侧向流 |
| 空间模拟 | 流域、区域与 0.1° 全球范围；经纬度网格、非结构网格与流域网格；区域算例默认开启单元流域区域汇流 |
| 多节点 | Rust 空间主循环的块级 SPMD；`srun`/`mpiexec` 启动；8 节点 0.1° 全球 10 天片已实测 |
| 并行 | 单进程共享内存多线程（patch 推进与大河系汇流按单元并行），线程数由 `RAYON_NUM_THREADS` 控制，默认取全部逻辑核 |
| 多站点并发 | 并发运行独立算例并自动平分 CPU 核；逐站点显示进度、阶段和日志 |
| 分阶段运行 | 可分别运行 `mksrfdata`、`mkinidata`、`colm`，也可一键运行全部阶段 |
| 结果分析工作台 | 数据目录、时序、观测评估、多站比较、闭合诊断与报告；按真实运行出处读取结果 |
| 中英文界面 | 顶框切换中文/English 和 AI 助手，设置中调整主题与专家选项 |

当前配置体系覆盖 IGBP / USGS、LCT / PFT / PC、水热、BGC、作物、城市、河道与示踪剂过程；版本中的覆盖记录保留地类、PFT 与过程作用域，物化和运行前检查它们与当前算例及内核是否兼容。经纬度网格（含按 Shapefile 圈定的流域范围）配河湖汇流时，水库调度、LULCC 与示踪剂都可用；水库参数缺省读单元流域文件 `DEF_UnitCatchment_file` 自带的 GRanD 表。流域网格（`DEF_CatchmentMesh_data`）上支持水库调度，LULCC、示踪剂与向量历史尚未覆盖；这类组合会在运行前明确提示，不会等前处理跑完才失败。
参数目录与操作说明见 [`docs/parameter-catalog.md`](docs/parameter-catalog.md)、[`docs/parameter-gui-guide.md`](docs/parameter-gui-guide.md) 和 [`docs/parameter-default-preservation.md`](docs/parameter-default-preservation.md)。上游代码中发现并已在本仓库修复的缺陷记录在 [`docs/upstream-bugs.md`](docs/upstream-bugs.md)。

## 使用流程

以下说明对应当前 React 源码界面。打开后直接进入项目首页，先明确选择模型版本；未选择时，下方新建、打开、结果、示例和最近项目入口灰色不可选。左栏依次为项目、模拟、结果、研究、历史记录，底部为计算资源和设置。版本选择在独立浅色区，下方「再选择操作」提供新建模拟、打开项目、直接查看结果，另有 CN-Cng 内置示例和最近项目；顶框放 AI 助手与语言按钮，没有额外启动页或顶部流程栏。

1. **先选版本，再打开或试一个算例**：在上方独立版本区点击官方版，或在已有版本弹窗中选择准确修订，才会解锁下方操作。选择在本次软件会话内保留，返回首页无需重选；重启重新选择。「＋ 新建修改版」可先进入管理，选择或冻结修订后再开始任务。在「项目 → 打开项目」选择包含算例的目录，或点「新建模拟 → 自带 4 个示例」，选站点、名称、输出目录与时段，再创建。空间算例在新建页选择区域、流域或全球范围及输入网格。
2. **准备自己的数据（可选）**：「项目 → 准备输入数据」支持单站 NetCDF 或单站/多站 CSV、TXT、TSV。短缺口插值、长缺口 ERA5-Land 订正及 UTC 归一沿用已有流程；生成标准文件，不覆盖原始数据。
3. **修改模型（需要时）**：点「项目 → ＋ 新建修改版」，从已冻结修订派生草稿。参数、物理方案、AI 网络和代码分四块管理。保存草稿可继续编辑；冻结生成不可变修订，后续修改形成新修订。站点、地类及率定/验证时段在适用范围中记录。进入研究时，当前草稿先保存并冻结。
4. **配置模拟**：按「范围与网格 → 模型结构与方案 → 数据与时段 → 预热与输出 → 检查与运行」五步完成。新建页用卡片选择单点、流域、区域、全球及空间网格；开始与结束日期同行，输入 `YYYY-MM-DD`（如 `2001-01-01`）。第二步先选择 IGBP/USGS 分类，再查看模型结构、参数与物理方案，点击「调整参数与方案」进入版本管理，选择或冻结新修订后返回，保留待建配置。河湖汇流、BGC、TRACER 的后续选项按条件展开，真实过程文件与 PFT/PC 索引参数有独立入口；条件不明时保留待核对状态。第三步按过程确定数据与时段，第四步设置步长、预热截止、输出与重启，更多配置保留初始条件、强迫处理、诊断和实际内核可写的输出变量。冻结模型不能原地修改；已有算例的日内秒数保留，离页前保存或放弃本地修改。
5. **检查资源并运行**：「计算资源」顶部卡片选择本机或已登记服务器，下面编辑所选连接的地址、账号和 SSH 配置/密钥/密码/密钥与密码；数据目录与高级维护按需展开。点击检查连接，分别查看此次连接、可用引擎快照和对应路径的真实状态；修改连接设置后须重新检查。该页选择只控制资源详情，计算位置仍在「模拟 → 检查并运行」选择。每次运行物化「模型修订 × 算例数据」的独立副本，记录实际出处与内容身份。
6. **分析真实结果**：左栏「结果」自动读取已记录运行的模拟曲线；「比较其他运行」弹窗切换记录，「评估设置」弹窗选择观测并更新指标。总览依次展示实际出处、评估摘要、曲线与偏差/RMSE/有效配对数、下一步；目录、时序、观测评估、多站比较、闭合诊断和报告从页尾进入。图形可降采样，指标使用完整数据；来源版本有同输入、时段和评估条件的真实结果才进行来源对比，缺少基准不会自动追加计算。
7. **开展研究并保存成果**：左栏「研究」先展示参数率定、不确定性、AI 参数学习、AI 过程替换和修改源码五张方法卡，再进入对应工作台。核对站点、观测、范围、训练/验证时段和预算，先预检再创建/运行；完成后将选定成员或训练网络存为模型版本，再选择该版本运行与比较。网络仅支持 Rust，引擎或编译期开关的变化仍需适用程序与内核。
8. **追溯操作**：「历史记录」以记录表和详情呈现操作，筛选运行、研究、版本、资源及助手操作，查看对象、状态、用时、来源和文件引用，导出单条或完整记录。中断或提交未确认的任务先核对真实进程/服务器作业，不自动重跑。

结果页支持完整时序 CSV，以及 JSON、CSV、Markdown、HTML 报告；PDF 使用系统打印窗口，选择“另存为 PDF”。下载或打印请求不代表文件已经保存。

点窗口顶部「AI 助手」展开右侧面板，拖动面板左边缘可调整宽度，在「设置」选择 API 服务或本机 Codex、Claude Code、OpenCode。API 可登记 Key、发现或填写模型，配置服务地址与模型支持的思考程度；高级协议及预算选项在专家设置中。重启默认新对话，可恢复会话历史，输入框用 ↑/↓ 选择历史输入；底部仅保留模型与思考程度，服务地址和后端放在设置中；示例建议先填入消息，发送后才执行。助手的数据分析、率定与 AI 任务使用对应的可见页面，并按操作审批规则执行。

### 推荐的数据目录

站点、强迫场和观测采用同级目录时，GUI 可以按站点名称自动匹配：

```text
data-root/
├── Sitedata/
│   └── <site>_site.nc
├── Forcing/
│   └── <site>_Met.nc
└── Observation/
    └── <site>_Flux.nc
```

在新建算例页填写 `Sitedata` 与 `Forcing` 目录后扫描站点；选中站点会带入匹配的强迫场与覆盖时段。已有算例的数据路径在「算例 → 设置」修改。

## 从源码运行

### 环境要求

- 桌面 GUI：Rust **1.88** 或更新版本；仅构建引擎/CLI：Rust **1.85.1** 或更新版本
- Git
- Node.js **24**（与 CI 一致）及 npm
- Tauri 2 CLI（`cargo tauri`）
- 当前平台的 [Tauri 2 系统依赖](https://v2.tauri.app/start/prerequisites/)
- 运行算例所需的内核目录（安装包已自带；从源码运行时的生成方法见文末注）

### 启动桌面端

```bash
git clone https://github.com/zhongwangwei/CoLM-Desktop.git
cd CoLM-Desktop
npm --prefix gui ci
npm --prefix gui run build
cargo run -p xtask -- stage-sidecar
cd gui
cargo tauri dev
```

`cargo tauri dev` 启动 Vite 开发服务和原生窗口；sidecar 暂存步骤编译配套 CLI、引擎与助手，并绑定源码/程序摘要。修改 Rust 源码后重新暂存，避免把旧程序当成新源码的执行结果。只打开浏览器预览没有原生模型和助手后端。

本地调试时，可在仓库根目录执行 `cargo run -p xtask -- build-dev-sidecars`，增量编译开发版程序并更新对应的源码和程序摘要。每次修改模型源码后，重新执行此命令并重启桌面端。发布包仍使用 `stage-sidecar`。

要使用构建后的前端而不运行 Vite，在 `gui/` 执行 `cargo tauri build --no-bundle`，再运行构建输出中的原生程序（默认 `src-tauri/target/release/colm-desktop-gui`，Windows 加 `.exe`）。此命令按配置重建前端；构建目录可随 Cargo 配置变化。

启动日志报告 WebView 与后端连接、解析到的 `colm-cli` 路径和可用内核。启动后的模型、算例和助手入口与上面的工作台流程一致。

### 命令行工作流

在交互终端运行 `colm-cli` 打开主菜单，或运行 `colm-cli init` 直接新建模拟。从源码启动可用 `cargo run -p colm-cli -- wizard`。向导不依赖 AI，在 SSH 终端也能使用。

- 输入编号选择，回车接受默认值，`back` 返回上一项，`q` 取消。主菜单输入 `0` 退出。完成一项任务后返回终端。
- 新建流程支持单点、经纬度、非结构和流域网格。按提示填写空间范围、物理方案、数据目录、强迫场、时间与预热、输出和执行环境。相对路径按启动目录展开。输出变量留空使用模型默认值，也可输入 `rnet,fsena,fevpa` 设置 `case.output.hist_vars`，实际输出受物理方案和引擎约束。
- 单点向导从站点和气象文件读取经纬度、时间范围、时区和步长。核对配置后可回到指定步骤修改，默认保存后退出。单点配置旁会新建 `<文件名>.inputs/`，存放补齐的站点副本和 `forcing.nml`。请保留该目录和原始气象文件。预演会生成或更新算例文件和调度脚本，正式运行或提交作业前会再次确认。可在已有项目中打开 YAML、含 `colm.yaml` 的项目目录或含 `case.nml` 的算例目录。
- 主菜单还提供数据检查、观测评估、研究方案、远程服务器查询和 [AI 助手](docs/terminal-assistant.md)。研究使用已有的 `study.json`，SSH 查询使用已有的连接配置。

脚本仍可直接传参数。无参数时仅在标准输入和输出都是终端的情况下自动进入菜单。

```bash
colm-cli config init --kind latlon --out colm.yaml  # 生成模板，编辑后再校验
colm-cli config validate colm.yaml
colm-cli config run colm.yaml --dry-run             # 写出算例，不启动模型
```

GUI 通过同一个 `colm-cli` 编排算例；命令行也可以独立使用：

```bash
# 扫描站点并检查强迫场匹配
cargo run -p colm-cli -- scan \
  --dir /path/to/Sitedata \
  --forcing-dir /path/to/Forcing

# 探测一份单站或多站 CSV/TXT 长表
cargo run -p colm-cli -- forcing-table-probe /path/to/sites.csv --json 1

# 创建算例
cargo run -p colm-cli -- new \
  --site /path/to/Sitedata/site.nc \
  --out /path/to/cases/site-name

# 运行全部阶段（Rust 引擎）
cargo run -p colm-cli -- run /path/to/cases/site-name \
  --kernel kernels/default

# 与观测计算指标
cargo run -p colm-cli -- metrics /path/to/cases/site-name \
  --obs /path/to/Observation/site_Flux.nc \
  --pairs-var Rnet --pairs-var GPP --pairs-var NEE

# 检查当前算例和观测共同支持哪些评估变量
cargo run -p colm-cli -- evaluation-catalog /path/to/cases/site-name \
  --obs /path/to/Observation/site_Flux.nc

# 浏览 history 目录并导出保极值降采样序列
cargo run -p colm-cli -- history-catalog /path/to/cases/site-name
cargo run -p colm-cli -- series /path/to/cases/site-name \
  --vars f_rnet --max-points 2400
```

`--kernel` 指向的内核目录提供编译期配置（站点/经纬度/非结构/流域网格，IGBP/USGS，作物）。运行 `cargo run -p colm-cli -- --help` 可查看完整命令和参数。

## 架构

```text
React + TypeScript GUI (Vite)
          │ Tauri IPC
          ▼
Rust window backend ──► colm-cli sidecar ──► mksrfdata-rs / mkinidata-rs / colm-rs
          │                    │
          ├── schema           ├── forcing / surface data
          ├── namelist         ├── stage orchestration
          └── history gates    └── metrics / time series
```

| 模块 | 职责 |
|---|---|
| `gui/src` | React 页面、模型/算例上下文、图表与助手页面契约 |
| `gui/src-tauri` | Tauri 窗口、文件选择、IPC、批量任务与事件转发 |
| `crates/colm-model` | 模型草稿、不可变修订、稀疏覆盖和运行副本 |
| `crates/colm-history` | SQLite 操作台账、旧记录导入与证据引用 |
| `crates/colm-cli` | GUI 与命令行共用的唯一编排入口 |
| `crates/colm-case` | 算例目录与 namelist 生成 |
| `crates/colm-namelist` | 保留格式的 CoLM namelist 读写 |
| `crates/colm-schema` | 从 CoLM 源码生成的配置字段与默认值 |
| `crates/colm-kernel` | 内核身份校验、三阶段执行、成功判定与覆盖消息 |
| `crates/colm-core` | CoLM 物理过程（能量、水文、雪、冠层、BGC、作物、城市、湖泊、四倍精度算术等） |
| `crates/colm-runtime` | 主循环 `colm-rs`：站点与空间驱动、强迫读取、河道/水库汇流、流域侧向流、历史与重启 |
| `crates/colm-init` | 初始场 `mkinidata-rs`（含流域网络与冷启动） |
| `crates/colm-srfdata` | 地表数据 `mksrfdata-rs`（站点与空间聚合）、单点地表数据补全与来源记录 |
| `crates/colm-lapack` | 城市辐射矩阵求逆，按平台复刻原版所链 LAPACK 的结果 |
| `crates/colm-forcing` | 强迫场探测、缺测修复、ERA5-Land 订正、校验与配置生成 |
| `crates/colm-hist` | 输出变量闸门、时间序列与评估指标 |
| `oracle` | 黄金结果回归与数值一致性验证 |

窗口进程不直接链接 NetCDF/HDF5；需要读取 NetCDF 的操作通过 `colm-cli` sidecar 完成，从而保持桌面进程轻量并隔离原生 I/O 依赖。

## 开发与验证

```bash
# 引擎测试
cargo test --workspace --lib --bins
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check

# React 类型、接口与行为检查
npm --prefix gui ci
npm --prefix gui run lint
npm --prefix gui test
npm --prefix gui run build
cargo run -q -p xtask -- check-gui

# Tauri 后端
cargo test --manifest-path gui/src-tauri/Cargo.toml
cargo clippy --manifest-path gui/src-tauri/Cargo.toml --all-targets -- -D warnings
```

CI 在 macOS、Windows 和 Linux 上编译并测试整个 Rust 工作区（含 Rust 引擎的物理、主循环、初始场与地表数据各 crate）、GUI 接口、格式与静态分析，并用入库的黄金文件检查数值容差分类与 NetCDF 读写。每一轮与原版的逐位对照（站点、经纬度、非结构与流域网格算例）记录在验证文档中。

真实多站 GUI 验收使用 `scripts/gui-multisite-e2e.py`：先按上文暂存 sidecar，编译带 `e2e-driver,tauri/custom-protocol` 的原生程序，在独立测试环境设置 `COLM_E2E_PORT=18899` 后启动，再运行：

```bash
python3 scripts/gui-multisite-e2e.py --data-root examples --runtime examples/Runtime \
  --project-root /absolute/new/test-projects --name multisite \
  --site CN-Cng,2008-01-01,2009-01-01 --site AT-Neu,2010-01-01,2011-01-01 \
  --report-dir /absolute/new/gui-evidence --timeout 1800
```

测试通过真实窗口创建并运行算例，核对两个站点的三阶段执行、实际并发、导航恢复及各自结果曲线；报告保留事件、IPC 来源和界面状态。Linux 无显示器时可在 Xvfb 中运行；仅在测试显示器设置 `COLM_E2E_TEST_DISPLAY=1` 时捕获截图，截图还需人工核验。`gui-linux-private-deps.py` 和 `prepare-private-cargo-vendor.py` 可为隔离计算任务准备私有依赖，不安装系统软件或改写共享目录；输入与输出约定见各脚本说明。

## 文档

- [设计与总体架构](docs/design.md)
- [GUI 入口与约束设计](docs/design-gate.md)
- [GUI 工作流设计](docs/design-gui3.md)
- [前处理设计](docs/design-prep.md)
- [强迫场缺测修复设计与验收矩阵](docs/plan-forcing-gap-repair.md)
- [CSV/TXT 多站点前处理契约与验收矩阵](docs/plan-tabular-multisite-prep.md)
- [结果分析工作台设计](docs/plan-results-workbench.md)
- [实现、缺陷复盘与验证记录](docs/implementation-verification.md)
- [上游 CoLM202X 缺陷与本地修复](docs/upstream-bugs.md)
- [CPU 并行约定](docs/cpu-parallelism.md)

## 发布

`main` 上出现尚未发布的新版本号（或推送 `v*` 标签）时，`.github/workflows/release.yml` 自动为 macOS（Apple Silicon / Intel）、Windows 和 Linux 构建安装包，检查 sidecar 与示例数据随包分发后发布。本地打包：

```bash
npm --prefix gui ci
cd gui
cargo tauri build --config src-tauri/tauri.bundle.conf.json
```

打包配置会重建 React 前端和配套 sidecar，并携带对应源码版本的文档；发布记录不代替当前源码的完整构建和远程验收。

## 开发与维护

- **开发与维护**：魏忠旺 @ CoLM陆面模式开发团队
- **单位**：中山大学大气科学学院
- **邮箱**：[weizhw6@mail.sysu.edu.cn](mailto:weizhw6@mail.sysu.edu.cn)
- **项目主页**：<https://github.com/zhongwangwei/CoLM-Desktop>

**版权所有：CoLM陆面模式开发团队，中山大学大气科学学院。**

## 许可证

Rust 与桌面端代码按 `MIT OR Apache-2.0` 双许可证发布。第三方依赖与 CoLM202X 上游源码的许可请参阅各自文件。

---

> 注：安装包同时内置 CoLM202X 原版 Fortran 内核，可在运行页的"模拟引擎"中或用 `colm-cli run … --engine fortran` 切换使用；默认使用 Rust 引擎。从源码运行时，`kernels/` 下的内核目录由 `./oracle/scripts/build_kernel.sh <preset>` 生成（需要 gfortran、NetCDF-Fortran、LAPACK 与 MPI）。
