# CoLM 碳去除（CDR）框架与增强岩石风化（ERW）设计

分支 `feat/carbon-cdr`。本文档制定 `CoLM-Desktop` 的陆面—河道一体化碳去除（CDR）与增强岩石风化（ERW）完整技术方案（**§0–§9 已结合三套开源 ERW 代码库源码审查定稿**）：

- **§0–§6**：工程原则、已拍板顶层决策、总体架构、三模型开源源码审查与科学择优、非负保守示踪剂设计、共享碳酸盐化学核、土壤 ERW 物理化学模型与 BGC 双向耦合设计；
- **§7–§9**：网格河湖汇流 ERW 过程、`cdr.toml` 配置/续跑/历史/指纹、四重黄金验证基准与 P0–P4 实施路线。

主要参考开源代码库与文献：
- **Beerling et al. (2025, *Nature*)**，*Transforming US agriculture for carbon removal with enhanced weathering*（Zenodo 归档 `10940280`、`12806314`、`8111541`、`14605782`）；
- **SMEW / T&C-SMEW**（Cipolla et al., 2021; Bertagni et al., 2025, *JAMES*, `10.1029/2024MS004224`; Anand et al., 2026, *WRR*；开源仓库 `MatteoBertagni/SMEW`）；
- **SCEPTER v0.9/v1.0**（Kanzaki et al., 2022/2024, *GMD* 17:4515–4532; Appelo, 1994；开源仓库 `cdr-laboratory/SCEPTER`）；
- **CLM5-ERW 氮循环**（Val Martin et al., 2023, *GMD* 16:5783–5801）；
- **ORCHIDEE-CNP / C-ROCK**（Goll et al., 2021, *Nat. Geosci.* 14:545–549）；
- **动态河网 ERW 碳损失**（Zhang et al., 2025, *Environ. Res. Lett.*）。

---

## 0. 设计原则与已拍板决策

### 0.1 五条核心原则

1. **默认关闭时与上游逐位一致。** 未启用 `cdr.toml` 时，不进入任何 CDR 代码路径，现有单点、空间、BGC、材料运移与河湖汇流回归及 Fortran 逐位对齐一条都不受影响。
2. **仅 Rust 引擎支持，配置与 Fortran namelist 解耦。** 配置写在算例目录下与 `case.nml` 并列的 `cdr.toml`，不往 `case.nml` 注入未知键；若检测到 `cdr.toml` 且用户选择 `--engine fortran`，直接报错退出，不静默忽略。
3. **传输非负“保守量”，反应时再解平衡。** 水体混合时 $\text{pH}$、$\text{HCO}_3^-$、$\text{CO}_3^{2-}$ 不满足线性守恒，而总碱度可能取负值；因此土壤垂向与河网平流只输运 6 个严格非负的保守示踪剂，复用现有的 `material` 引擎。
4. **陆面与河道共用一套碳酸盐化学核。** `colm-core::cdr::carbonate` 提供确定性、无状态的封闭/开放体系求解器，土壤孔隙水与河湖水体共用同一套热力学常数与活度修正。
5. **全链路质量与电荷守恒闭合。** 步内实时闭合 `矿物溶解 = 剩余矿物变化`、`阳离子增量 = 液相 + 交换态 + 次生沉淀 + 径流导出` 与 `净 CDR = 土壤 SIC 增量 + 孔隙水 DIC 增量 + 河网存量变化 + 河道脱气/沉淀修正 + 入海净碱度输出`。

### 0.2 已确认的 4 项顶层决策

1. **配置与引擎支持**：仅 Rust 引擎（`colm-rs`）支持，采用算例目录独立的 `cdr.toml`。
2. **内部溶质自动挂载**：只要 `cdr.toml` 启用 ERW，运行时自动向 `MaterialSet` 挂载内部 ERW 溶质通道，**无需用户手动修改 `case.nml` 中的 `DEF_SOLUTE_NAMES`**。
3. **第一版 BGC 耦合范围**：包含地球化学无机 CDR、动态分层 `soil_ph[j]` 驱动的氮循环（$\text{N}_2\text{O}/\text{NO}/\text{NH}_3$）以及 $\text{pH}/\text{Ca}^{2+}$ 对 SOC 分解速率的双向调制；暂不引入显式土壤磷（P）循环，在配置层预留可选的经验磷肥 NPP 增益插槽。
4. **河道覆盖范围**：第一版河道 ERW 仅接入网格河湖汇流（`GridRiverLakeFlow` / `crates/colm-runtime/src/river/material.rs`），暂不改动单元流域浅水汇流（`catchment/river.rs`）。

---

## 1. 总体架构、模块分布与步内时序

### 1.1 模块分布

| Crate | 新增 / 改动位置 | 职责 |
|---|---|---|
| `colm-core` | `src/cdr/mod.rs`<br>`src/cdr/config.rs`<br>`src/cdr/carbonate.rs`<br>`src/cdr/erw_soil.rs`<br>`src/cdr/erw_river.rs` | 纯物理化学内核：配置校验、共享碳酸盐平衡求解器、16 矿物 Palandri–Kharaka 动力学、PSD 收缩球演化、$p\text{CO}_2(z)$ 扩散、CEC 缓冲、次生 $\text{CaCO}_3$、河道脱气与沉淀 |
| `colm-core` | `src/bgc_driver.rs`<br>`src/bgc_nitrif.rs`<br>`src/bgc_decomp.rs` | 仅在开启 CDR 时注入动态 `soil_ph[j]`、`gross_nmin` 硝化补正与 $\text{pH}/\text{Ca}^{2+}$ 分解调节因子；关闭时走原编译期折叠常量路径 |
| `colm-runtime` | `src/cdr.rs`<br>`src/lib.rs`（`advance_patch`）<br>`src/material.rs`<br>`src/spatial/runtime.rs`<br>`src/river/material.rs` | 解析 `cdr.toml`、自动追加 ERW 溶质描述符、驱动 `cdr::soil_step` 与 `cdr::river_step`、读写 CDR 专属 restart 与 history 变量 |
| `colm-cli` | `src/fingerprint.rs`、参数透传 | 将 `cdr.toml` 及外部撒施空间场的 SHA-256 计入 `colm` 阶段指纹；拦截 `--engine fortran` |

### 1.2 单步执行顺序

```mermaid
flowchart TD
    A["1. CoLMMAIN 水热步 + material::step<br/>（土壤水热更新；上一步释放的 6 个保守溶质随水下渗、蒸发浓缩与产流淋溶）"]
    B["2. bgc.step (bgc_driver)<br/>（读入上一步 soil_ph[j] 与 Ca/Mg → 算 nitrif/denitrif N2O、SOC 分解、土壤与根系呼吸）"]
    C["3. book_bgc_nitrogen_leaching<br/>（现有 BGC 矿质氮淋溶质量记入材料径流累加器）"]
    D["4. [新增] cdr::soil_step<br/>（撒粉日程 → 呼吸求 pCO2(z) → 硝化/作物产酸 → 矿物溶解 + CEC/碳酸盐平衡 + CaCO3<br/>更新 soil_ph[j]、剩余矿物/SIC/交换态，并把液相净增量写入 pools.wliq_soisno）"]
    E["5. 网格河湖汇流 (route_system + RiverMaterials)<br/>（汇集陆面径流溶质 → 全局子步河网平流、分汊与漫滩回灌）"]
    F["6. [新增] cdr::river_step<br/>（调用共享 carbonate::solve_closed → 河面 CO2 脱气 k600 + 动力学 CaCO3 沉淀<br/>更新河道溶质与入海净碱度/CDR 诊断）"]

    A --> B --> C --> D
    D -->|"单点模式结束本步"| A
    D -->|"空间开河湖汇流"| E --> F --> A
```

### 1.3 与 `material::conservation` 的收支衔接

根据 `crates/colm-core/src/material/conservation.rs` 与 `crates/colm-runtime/src/lib.rs` 的现有时序：

- `material_conservation_check` 在 `CoLMMAIN` 内部、**`bgc.step` 之前**完成对本步水文输运段的检查；
- `cdr::soil_step` 在 `bgc.step` 与 `book_bgc_nitrogen_leaching` **之后**执行，可直接读取本步 BGC 的分层呼吸 `decomp_hr_vr` 与硝化速率 `f_nit_vr`；
- `cdr::soil_step` 对 `pools.wliq_soisno[soisno_slot(j)]` 所做的溶质注入/扣减同步记录在材料步的源汇累加器（`cdr_source_step` / 独立 CDR 累加器）中，下一时间步首 `material_save_storage` 立即快照更新后的液相库存。这样既不干扰 `material` 自身水文步的零误差检查，也能在多步/全周期内精确闭合 `Δstorage + rnof == precip + Σ cdr_source`。

---

## 2. 多模型开源代码库拆解与科学择优（Beerling / SMEW / SCEPTER）

我们已完整下载并逐文件审查了 **Beerling et al. (2025, *Nature*) 四套 Zenodo 归档**、**MatteoBertagni/SMEW** 与 **cdr-laboratory/SCEPTER** 三套主流开源 ERW 模型的源码。基于源码级核查，我们在 CoLM 中保留各模型最严谨的物理化学机制并主动修补已知缺陷：

### 2.1 Beerling et al. (2025, *Nature*) 四套源码拆解与修补

| 归档 | 源码结构与核心内容 | 直接借鉴点 | 我们在 CoLM 中的改进与修补 |
|---|---|---|---|
| `12806314`<br>（Energy Farm 1D） | `fd15.m`、`comp_k.m`、`PSD_weather_discrete_basalt.m`、`alk2pH_buffer.m`、`Ca_sat_buffered.m`、`co2_profile.m`、`carbon2alk.m`、`capture.m` | 1. 0–30 cm 剖面、50 t/ha/yr、4 年 Energy Farm 实测 pH 验证基线；<br>2. 离散粒径组与分形粗糙度 $f_d=0.33$ 收缩球公式；<br>3. 作物有机酸系数（`0.0395`/`0.0523 mol H+/mol C`）。 | 将离线固定孔隙度 `findiff.m` 替换为 CoLM 原生 10 层变饱和水热 + `material` 质量守恒溶质输运。 |
| `10940280`<br>（美国农田 MATLAB） | `mod5.m`、`run_1_v5.m`、`run_simple4.m`、`mineral_parameters4_USA.csv`、`set_basalt.m`、`comp_npp_enhancement.m`、`neta.m`、`Ceq_automatic.m` | 1. 15 种标准矿物热动力学参数库 + 27 种美国玄武岩配方；<br>2. 植被 NPP 生物风化增强因子公式（保留作历史对照开关）；<br>3. 海洋碳捕集效率 $\eta(\text{CO}_2, S, T)$（Renforth & Henderson 2017）。 | 1. **修正斜长石符号笔误**：`mineral_parameters4_USA.csv` 第 12–16 行（`Oligoclase..Albite`）将 `n_Base` 误写为 `+0.572`，统一修正为 `-0.572`；<br>2. **替换方解石占位参数**：`Blue_Ridge_2_CaCO3.csv` 将 `Calcite` 速率写成 `-10.0` 占位符，§5.1 改用 Palandri & Kharaka (2004) / SCEPTER 真实参数；<br>3. **修补强酸风化高估**：`mass_balance.m` 用 `neta * (Na+K+2(Mg+Ca))` 会把硝酸/硫酸风化溶出的阳离子误算为 CDR，CoLM 改以 `CDR_ACID` 与真实 $\text{TA}/\text{DIC}$ 核算；<br>4. **默认关闭 NPP 经验放大**：T&C-SMEW 表明水分与孔隙接触限制占主导，`enable_biotic_enhancement` 默认设为 `false`。 |
| `8111541`<br>（CLM5 氮循环） | 唯一修改的 Fortran 模块：`SoilBiogeochemNitrifDenitrifMod.F90`（Val Martin et al., 2023） | 与 `colm-core/src/bgc_nitrif.rs` 同源，直接提供动态 pH 硝化因子、SOM 周转项 $0.2\cdot\text{gross\_nmin}$、反硝化 pH 阈值函数与 $\text{N}_2:\text{N}_2\text{O}$ 指数标度。 | 用土壤反应求解出的**逐层逐日/逐半小时实时原位 `soil_ph_pw[j]`** 替代原代码中外部静态 `ewdeltaph` 查表。 |
| `14605782`<br>（流域河道 R） | `EW_into_river.R`、`US_river_watersheds.R` | 采用封闭体系 `(Alk, DIC)` 求解流域混合后的 $\text{CO}_3^{2-}$ 与方解石饱和度 $\Omega_{\text{calcite}}$（诊断 $\Omega=10,15,20,25$ 沉淀阈值）。 | `EW_into_river.R` 只做后验诊断；我们在 `river/material.rs` 中保留 $\Omega$ 诊断的同时，补全**河面 $\text{CO}_2$ 脱气（$k_{600}$）与动力学 $\text{CaCO}_3$ 沉淀**。 |

此外，Beerling 源码在土壤 pH 缓冲与亲和项上依赖离线 PHREEQC 预先生成的 `.mat` 查找表（`alk2pH_function.mat`、`CaSatBuffered_function.mat`、`Ceq_table_*.mat`）；CoLM 运行时不依赖任何外部 `.mat`，默认采用源自 **SCEPTER v1.0 & SMEW** 的机理解算核，同时保留 **`beerling_logistic` 缓冲模式**用于复现 Energy Farm 对比算例。

### 2.2 SMEW 与 SCEPTER v1.0 开源代码库审查与核心吸收机制

| 模型与已审查模块 | 关键源码机制 | 吸收到 CoLM-ERW 的精准设计与升级点 |
|---|---|---|
| **SMEW**<br>`src/smew/{weathering.py, soil_pores.py, biogeochem.py, equations.py, constants.py}` | 1. `_wet_f_Anand`（Anand et al., 2026 *WRR*）孔隙尺度润湿函数；<br>2. `sil_Omega`（7 种主要硅酸盐热力学饱和指数）；<br>3. `K_GT_CEC`（砂土/壤土/黏土三质地 Gaines–Thomas 选择性表）与 `K_Al` 铝水解（`pK1..4 = 5.0, 5.1, 6.7, 6.2`）；<br>4. `carb_W`（Kirk et al., 2015 土壤碳酸盐溶解/沉淀）；<br>5. Millington–Quirk 气体扩散 $D = D_0 (1-s)^{10/3} n^{4/3}$；默认关闭 NPP 经验风化放大。 | 1. 直接利用 CoLM 原生 Clapp–Hornberger 层参数 $(b_j, \psi_{s,j})$ 解析反演 Campbell 孔隙累积分布，实现 $O(N_{\text{bin}})$ 无网格版 Anand 润湿因子 `pore_scale`；<br>2. 吸收 `sil_Omega`、Al 水解常数与 `carb_W`；<br>3. 将三质地 Gaines–Thomas 参数纳入 `cec_gaines_thomas` 备选模式。 |
| **SCEPTER v1.0**<br>`scepter.f90`、`get_soilpH_time.py`、`data/2ndslds_def.in` | 1. Appelo (1994) 变电荷 pH 依赖质子交换（$c_{1,\gamma}=3.4$，粘土 `16.2/70` 与有机质 `330 cmol_c kg-1` CEC 权重，默认 $\log_{10} K_{i/\text{H}}$）；<br>2. *In silico* 原位孔隙水 $\mathrm{pH}_{pw}$ 与实验室 1:1 水 / `0.01 M CaCl2` 浸提 $\mathrm{pH}_s$ 分离（`get_soilpH_time.py`）；<br>3. Palandri–Kharaka 方解石动力学（含 $p\text{CO}_2$ 项）与次生非晶硅 `amsi` / 三水铝石 `gb` 溶度积（`scepter.f90:9864-11500`）；<br>4. 可选铝动力学抑制 $10^{-4.84}/(10^{-4.84}+[\text{Al}^{3+}])$。 | 1. 默认启用 `cec_appelo` 变电荷 CEC，准确刻画酸性土施用玄武岩后 OM 去质子化引起的额外碱度缓冲消耗；<br>2. 在同一平衡核上零额外输运开销地同步诊断 `soil_ph_pw`（驱动风化与 BGC）与 `soil_ph_lab`（对齐田间土样观测）；<br>3. 补全方解石真实动力学与次生非晶硅 `soil_amsi` 沉淀上限。 |

---

## 3. 保守示踪剂设计与 `material` 接入约定

### 3.1 为什么不能直接输运总碱度 $\text{TA}$

在 `crates/colm-core/src/material/soil_water.rs` 与 `crates/colm-runtime/src/river/material.rs` 中，整个水文平流与限幅器（`NEGATIVE_DUST` 检查）强约束所有 `MaterialPools` 质量**必须严格非负（$\ge 0$）**。然而酸性森林土或强施氮农田在 $\text{pH} < 4.5$ 时，总碱度 $\text{TA}$ 天然为负值。直接把 $\text{TA}$ 注册为材料会导致守恒检查报错或被截断归零。

### 3.2 六个非负保守溶质

开启 ERW 时，`colm-runtime` 自动在 `MaterialSet` 的溶质段末尾追加以下 6 个保守物种（`MaterialFamily::Solute`、`StateOwner::GenericWater`、`ReactionMode::Provider`、`unit_kind = "mol m-2"`、`max_dissolved_conc = f64::MAX`）：

| 内部名称 | 物理意义 | 电荷 $z_i$ | 单位（池储量 / 液相浓度） | 主要用途 |
|---|---|---|---|---|
| `CDR_CA` | 溶解态钙离子 $\text{Ca}^{2+}$ | $+2$ | $\text{mol Ca m}^{-2}$ / $\text{mol kg}_w^{-1}$ | 计算 $\text{TA}$、方解石饱和度 $\Omega_{\text{calcite}}$、CEC 交换、$\text{CaCO}_3$ 沉淀 |
| `CDR_MG` | 溶解态镁离子 $\text{Mg}^{2+}$ | $+2$ | $\text{mol Mg m}^{-2}$ / $\text{mol kg}_w^{-1}$ | 计算 $\text{TA}$、镁硅酸盐亲和项与 CEC 交换 |
| `CDR_NAK` | 溶解态一价碱基阳离子当量 $\text{Na}^+ + \text{K}^+$ | $+1$ | $\text{mol}_c\text{ m}^{-2}$ / $\text{mol}_c\text{ kg}_w^{-1}$ | 计算 $\text{TA}$ 与 CEC 交换（简化为一价合集，避免多出 1 路全局数组） |
| `CDR_ACID` | 强酸阴离子电荷当量 $\Sigma\text{SA}^- = [\text{NO}_3^-] + [\text{Cl}^-] + 2[\text{SO}_4^{2-}]$ | $-1$ | $\text{mol}_c\text{ m}^{-2}$ / $\text{mol}_c\text{ kg}_w^{-1}$ | 承载背景土壤酸度、BGC 硝化产酸与作物有机酸，维持 $\text{TA}$ 可正可负而各示踪剂恒正 |
| `CDR_DIC` | 总溶解无机碳 $\text{DIC} = [\text{CO}_2^*]+[\text{HCO}_3^-]+[\text{CO}_3^{2-}]$ | $0$ | $\text{mol C m}^{-2}$ / $\text{mol C kg}_w^{-1}$ | 河道封闭体系直接输入；土壤与空气交换后更新的溶解碳库 |
| `CDR_SI` | 溶解态硅酸 $\text{H}_4\text{SiO}_4$ | $0$ | $\text{mol Si m}^{-2}$ / $\text{mol Si kg}_w^{-1}$ | 计算硅酸盐热力学亲和度 $\mathrm{IAP}/K_{\text{eq}}$ 与次生非晶硅沉淀上限 |

### 3.3 电荷平衡恒等式

在任意土层或河段水体中，水体的**总碱度 $\text{TA}$（$\text{mol}_c\text{ L}^{-1}$ 或 $\text{mol}_c\text{ kg}_w^{-1}$）**恒由上述 4 个带电保守量唯一还原（取液相密度 $\rho_w = 1000\text{ kg m}^{-3} \Rightarrow 1\text{ kg}_w \approx 1\text{ L}$）：

$$\text{TA} = 2[\text{Ca}^{2+}] + 2[\text{Mg}^{2+}] + [\text{NaK}^+] - [\text{SA}^-]$$

该拆分同时保证：
1. **任意稀释、入渗、蒸散发与支流汇流严格保持 $\text{TA}$ 与 $\text{DIC}$ 线性守恒**，且 6 个传输槽位永不为负；
2. **$\text{CaCO}_3$ 沉淀/溶解的化学计量自动闭环**：每沉淀 $1\text{ mol }\text{CaCO}_3$，同步扣减 $1\text{ mol }\text{CDR\_CA}$ 和 $1\text{ mol }\text{CDR\_DIC}$，由上式自然导出 $\Delta\text{TA} = -2\text{ mol}_c$，与碳酸盐碱度定义完全自洽；
3. **产酸过程零侵入**：硝化或作物产酸只需向 `CDR_ACID` 增加正质量即可等效扣减 $\text{TA}$。

---

## 4. 共享碳酸盐化学核（`colm_core::cdr::carbonate`）

### 4.1 热力学平衡常数与活度修正

所有常数均以绝对温度 $T_K$（K）和离子强度 $I$（$\text{mol L}^{-1}$）解析计算（淡水体系 $S \approx 0$；河口/盐度诊断时可选传入盐度）：

1. **水电离常数 $K_w(T_K)$**（Millero 1995 淡水拟合）：
   $$\ln K_w = 148.96502 - \frac{13847.26}{T_K} - 23.6521\ln T_K$$
2. **$\text{CO}_2$ 亨利常数 $K_H(T_K)$**（Weiss 1974 淡水，$\text{mol L}^{-1}\text{ atm}^{-1}$）：
   $$\ln K_H = -58.0931 + 90.5069\left(\frac{100}{T_K}\right) + 22.2940\ln\left(\frac{T_K}{100}\right)$$
3. **碳酸一、二级解离常数 $K_1(T_K), K_2(T_K)$**（Millero 2006 / `seacarb` `k1k2="m06"` 在 $S=0$ 极限，与 Beerling `EW_into_river.R` 同源）：
   $$\mathrm{p}K_{1,0} = \frac{6320.813}{T_K} + 19.568224\ln T_K - 126.34048, \quad K_1 = 10^{-\mathrm{p}K_{1,0}}$$
   $$\mathrm{p}K_{2,0} = \frac{5143.692}{T_K} + 14.613358\ln T_K - 90.18333, \quad K_2 = 10^{-\mathrm{p}K_{2,0}}$$
4. **方解石溶度积 $K_{sp,\text{calcite}}(T_K)$**（Plummer & Busenberg 1982）：
   $$\log_{10} K_{sp} = -171.9065 - 0.077993\,T_K + \frac{2839.319}{T_K} + 71.595\log_{10} T_K$$
5. **Davies 活度系数**：由保守离子估算离子强度 $I = \frac{1}{2}\big(4[\text{Ca}^{2+}] + 4[\text{Mg}^{2+}] + [\text{NaK}^+] + [\text{SA}^-] + [\text{HCO}_3^-] + 4[\text{CO}_3^{2-}]\big)$（迭代中用一步前值并钳在 $I \le 0.5\text{ mol L}^{-1}$）：
   $$\log_{10}\gamma_z = -A(T_K) z^2 \left(\frac{\sqrt{I}}{1 + \sqrt{I}} - 0.3\,I\right), \quad A(T_K) \approx 0.4918 + 6.6\times 10^{-4}(T_K - 273.15) + 4.9\times 10^{-6}(T_K - 273.15)^2$$

设氢离子活度 $h = a_{\text{H}^+} = 10^{-\mathrm{pH}}$，引入表观混合常数（$\gamma_0 \approx 1$）：
$$K_1' = \frac{K_1}{\gamma_1}, \qquad K_2' = \frac{K_2 \gamma_1}{\gamma_2}, \qquad K_w' = \frac{K_w}{\gamma_1}$$

### 4.2 两种确定性求解模式

求根区间固定为 $\mathrm{pH} \in [2.0, 12.0]$，采用带区间护栏的 Newton–Raphson + 二分法兜底（函数随 $\mathrm{pH}$ 单调），收敛容差 $|\Delta\mathrm{pH}| < 10^{-10}$，上限 64 次迭代，保证完全确定性、无 NaN/不收敛：

1. **封闭体系 `solve_closed(ta, dic, ca, temp_k, ionic_strength)`**（用于河道水体及封闭孔隙校验，对应 `EW_into_river.R` 的 `seacarb::carb(flag=15)`）：
   已知 $\text{TA}$ 与 $\text{DIC}$，定义电离分数：
   $$\alpha_0 = \frac{h^2}{h^2 + K_1' h + K_1' K_2'}, \quad \alpha_1 = \frac{K_1' h}{h^2 + K_1' h + K_1' K_2'}, \quad \alpha_2 = \frac{K_1' K_2'}{h^2 + K_1' h + K_1' K_2'}$$
   求单调残差方程的唯一正根：
   $$f_{\text{closed}}(\mathrm{pH}) = \text{DIC}(\alpha_1 + 2\alpha_2) + \frac{K_w'}{h} - \frac{h}{\gamma_1} - \text{TA} = 0$$
   解得 $h$ 后反算 $[\text{CO}_2^*] = \text{DIC}\cdot\alpha_0$、$p\text{CO}_{2,\text{eq}} = [\text{CO}_2^*]/K_H$、$[\text{HCO}_3^-] = \text{DIC}\cdot\alpha_1$、$[\text{CO}_3^{2-}] = \text{DIC}\cdot\alpha_2$ 及方解石饱和指数：
   $$\Omega_{\text{calcite}} = \frac{(\gamma_2 [\text{Ca}^{2+}])\,(\gamma_2 [\text{CO}_3^{2-}])}{K_{sp,\text{calcite}}(T_K)}$$

2. **开放体系 `solve_open(ta, pco2_atm, ca, temp_k, ionic_strength)`**（用于土壤孔隙水与土壤气体 $p\text{CO}_2(z)$ 平衡）：
   已知 $\text{TA}$ 与土壤气体 $p\text{CO}_2$（atm），则 $[\text{CO}_2^*] = K_H(T_K)\,p\text{CO}_2$ 固定，求单调残差方程：
   $$f_{\text{open}}(\mathrm{pH}) = [\text{CO}_2^*]\left(\frac{K_1'}{h} + \frac{2 K_1' K_2'}{h^2}\right) + \frac{K_w'}{h} - \frac{h}{\gamma_1} - \text{TA} = 0$$
   返回平衡 $\mathrm{pH}$、$\text{DIC}_{\text{eq}} = [\text{CO}_2^*](1 + K_1'/h + K_1' K_2'/h^2)$、各碳组分及 $\Omega_{\text{calcite}}$。

### 4.3 海洋端净碳捕集效率 `ocean_capture_efficiency`

直接复现 Beerling `neta.m`（Renforth & Henderson 2017 参数化）用于汇报流域入海出口的长期海洋封存折算（同时保留原始 $\text{TA}/\text{DIC}$ 通量输出）：
$$\eta(p\text{CO}_{2,\text{ppm}}, S, T_C) = \big(10^{-3.009} S + 10^{-1.519}\big)\ln(p\text{CO}_{2,\text{ppm}}) - 10^{-2.1} S - p\text{CO}_{2,\text{ppm}}\,T_C\big(10^{-7.501} S - 10^{-5.598}\big) - 10^{-2.337} T_C + 10^{-0.102}$$
默认海表参考条件：$S = 35\text{ psu}$、$T_C = 17^\circ\text{C}$（可在 `cdr.toml` 配置，典型值 $\eta \approx 0.84\text{–}0.86$）。

### 4.4 Rust 接口草案

```rust
/// 碳酸盐化学核输入（液相摩尔浓度基准：mol L-1，1 kg_w ≈ 1 L）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CarbonateInput {
    pub temp_k: f64,           // 水体/土壤温度 [K]
    pub ta_mol_l: f64,         // 总碱度 [mol_c L-1]，可为负
    pub ca_mol_l: f64,         // 溶解 Ca2+ [mol L-1]
    pub ionic_strength: f64,   // 离子强度估算 [mol L-1]
}

/// 碳酸盐平衡输出。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CarbonateState {
    pub ph: f64,
    pub h_act: f64,            // a_H+ [mol L-1]
    pub dic_mol_l: f64,        // DIC [mol L-1]
    pub co2_aq_mol_l: f64,     // [CO2*] [mol L-1]
    pub hco3_mol_l: f64,       // [HCO3-] [mol L-1]
    pub co3_mol_l: f64,        // [CO3^2-] [mol L-1]
    pub pco2_atm: f64,         // 平衡 pCO2 [atm]
    pub omega_calcite: f64,    // 方解石饱和指数 [-]
}
```

---

## 5. 土壤 ERW 物理化学模型（`colm_core::cdr::erw_soil`）

### 5.1 预置矿物数据库与岩石配方

内置 16 种核心原生矿物（15 种硅酸/副矿物源自 Beerling `mineral_parameters4_USA.csv` + `Calcite` 采用 Palandri & Kharaka 2004 / SCEPTER 真实动力学），已修正斜长石 `n_Base` 符号为 `-0.572`（以 $a_{\text{H}^+}^{n_{\text{base}}}$ 计算）；速率常数 $k_\nu$ 单位为 $\text{mol m}^{-2}\text{ s}^{-1}$，活化能 $E_a$ 单位为 $\text{kJ mol}^{-1}$：

| 矿物名 | 化学式 | $\rho_m$ ($\text{kg m}^{-3}$) | $\log_{10} k_{\text{acid}}$ | $E_{a,\text{acid}}$ | $n_{\text{acid}}$ | $\log_{10} k_{\text{neut}}$ | $E_{a,\text{neut}}$ | $\log_{10} k_{\text{base}}$ | $E_{a,\text{base}}$ | $n_{\text{base}}$ |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `Wollastonite` | $\text{CaSiO}_3$ | 2850 | -5.37 | 54.7 | 0.400 | -8.88 | 54.7 | — | — | — |
| `Olivine` | $\text{Mg}_{1.6}\text{Fe}_{0.4}\text{SiO}_4$ | 3820 | -6.85 | 67.2 | 0.470 | -10.64 | 79.0 | — | — | — |
| `Diopside` | $\text{CaMgSi}_2\text{O}_6$ | 3200 | -6.36 | 96.1 | 0.710 | -11.11 | 40.6 | — | — | — |
| `Enstatite` | $\text{MgSiO}_3$ | 3350 | -9.02 | 80.0 | 0.600 | -12.72 | 80.0 | — | — | — |
| `Anorthite` | $\text{Na}_{0.05}\text{Ca}_{0.95}\text{Al}_{1.95}\text{Si}_{2.05}\text{O}_8$ | 2760 | -3.50 | 16.6 | 1.411 | -9.12 | 17.8 | -15.60 | 71.0 | -0.572 |
| `Bytownite` | $\text{Na}_{0.2}\text{Ca}_{0.8}\text{Al}_{1.8}\text{Si}_{2.2}\text{O}_8$ | 2740 | -5.85 | 29.3 | 1.018 | -9.82 | 31.5 | -15.60 | 71.0 | -0.572 |
| `Labradorite` | $\text{Na}_{0.4}\text{Ca}_{0.6}\text{Al}_{1.6}\text{Si}_{2.4}\text{O}_8$ | 2710 | -7.87 | 42.1 | 0.626 | -10.91 | 45.2 | -15.60 | 71.0 | -0.572 |
| `Andesine` | $\text{Na}_{0.6}\text{Ca}_{0.4}\text{Al}_{1.4}\text{Si}_{2.6}\text{O}_8$ | 2690 | -8.88 | 53.5 | 0.541 | -11.47 | 57.4 | -15.60 | 71.0 | -0.572 |
| `Oligoclase` | $\text{Na}_{0.8}\text{Ca}_{0.2}\text{Al}_{1.2}\text{Si}_{2.8}\text{O}_8$ | 2650 | -9.67 | 65.0 | 0.457 | -11.84 | 69.8 | -15.60 | 71.0 | -0.572 |
| `Albite` | $\text{NaAlSi}_3\text{O}_8$ | 2620 | -10.16 | 65.0 | 0.457 | -12.56 | 69.8 | -15.60 | 71.0 | -0.572 |
| `Kfeldspar` | $\text{KAlSi}_3\text{O}_8$ | 2560 | -10.06 | 51.7 | 0.500 | -12.41 | 38.0 | -21.20 | 94.1 | -0.820 |
| `Quartz` | $\text{SiO}_2$ | 2650 | -11.36 | 87.7 | 0.309 | -13.34 | 90.1 | -16.29 | 87.7 | -0.500 |
| `Apatite` | $\text{Ca}_5(\text{PO}_4)_3\text{OH}$ | 3175 | -4.29 | 250.0 | 0.171 | -6.00 | 250.0 | — | — | — |
| `Ilmenite` | $\text{FeTiO}_3$ | 4700 | -8.35 | 37.9 | 0.421 | -11.16 | 37.9 | — | — | — |
| `Magnetite` | $\text{Fe}_3\text{O}_2$ | 5180 | -8.59 | 18.6 | 0.279 | -10.78 | 18.6 | — | — | — |
| `Calcite` | $\text{CaCO}_3$ | 2710 | -0.30 | 14.4 | 1.000 | -5.81 | 23.5 | — | — | — |

注：
1. **`Calcite` 附加碳酸机制**：`Calcite` 除酸路径与中性路径外，同步按 Palandri & Kharaka (2004) / SCEPTER（`scepter.f90:10226-10247`）计入 $p\text{CO}_2$ 催化路径：$\log_{10} k_{\text{CO}_2} = -3.48$、$E_{a,\text{CO}_2} = 35.4\text{ kJ mol}^{-1}$、$n_{\text{CO}_2} = 1.0$（即 $k_{\text{CO}_2}(T)\,p\text{CO}_2^{\text{atm}}$）；同时保留 `calcite_fast_eq` 开关用于快速石灰化对照，以及通过配置覆盖还原 Beerling `Blue_Ridge_2_CaCO3.csv` 的 `-10.0` 占位参数。玄武岩预置配方直接支持 `set_basalt.m` 的 `Blue_Ridge_2_CaCO3`、`Minnesota_1`、`US_Basalt_Avg` 及自定义矿物质量分数。
2. **内置次生矿物热力学与动力学参数（源自 SCEPTER `scepter.f90:10361-10378, 11355-11369`）**：
   - **无定形硅（`amsi`，$\text{SiO}_2 + 2\text{H}_2\text{O} \rightleftharpoons \text{H}_4\text{SiO}_4$）**：$\log_{10} K_{sp,298} = -2.71$、$\Delta H = 13.97\text{ kJ mol}^{-1}$、$\log_{10} k_{\text{neut},298} = -12.23\text{ mol m}^{-2}\text{ s}^{-1}$、$E_{a,\text{neut}} = 74.5\text{ kJ mol}^{-1}$；
   - **三水铝石（`gb`，$\text{Al(OH)}_3 + 3\text{H}^+ \rightleftharpoons \text{Al}^{3+} + 3\text{H}_2\text{O}$）**：$\log_{10} K_{sp,298} = 8.11$、$\Delta H = -95.4\text{ kJ mol}^{-1}$，用于强酸性土壤 $\text{Al}^{3+}$ 溶出与交换平衡上界约束。

### 5.2 多粒径组（PSD）与分形粗糙度收缩球演化

采用 Beerling `PSD_weather_discrete_basalt.m` 的颗粒数量守恒离散粒径组法：

- 每种矿物按初始质量分布离散为 $N_{\text{bin}}$ 个对数等距粒径组（默认 $N_{\text{bin}} = 8$，覆盖 $r_0 \in [0.5, 250]\,\mu\text{m}$，也可直接读入类似 `basalt_pdf_*.csv` 的累积分布）。
- 撒施时按混合耕作深度 $z_{\text{till}}$（默认 $0.15\text{ m}$；Energy Farm 基准 $0.20\text{ m}$）与 CoLM 10 层土壤界面 `zi_soi` 的重叠厚度比例分配各层新增颗粒数 $N_{j,m,b}$（单位 $\text{m}^{-2}$）：
  $$\Delta N_{j,m,b} = \frac{\Delta M_{\text{apply},j,m,b}}{\frac{4}{3}\pi r_{0,b}^3 \rho_m}$$
  后续若每年重复撒施且同粒径组已有残余颗粒，为避免颗粒群数量随年份线性膨胀，按体积加权并入等效颗粒数或维持新旧队列（默认直接按当前组粒径与新投加各自追踪，固定 $N_{\text{bin}} \times N_{\text{cohort}}$ 或简化合并至同组更新等效 $r$ 与 $N$，内存严格固定为 `SOIL_LAYERS * n_minerals * n_bins`）。
- 表面分形粗糙度系数（Beerling 默认 $f_d = 0.33$、$\alpha = 10^{-10}\text{ m}$、$\beta = 1$）：
  $$\lambda(r) = \left(\frac{\beta\, r}{\alpha}\right)^{f_d}$$
- 给定当前土层、矿物的线性径向风化速率 $w_{j,m}$（$\text{m s}^{-1}$），合并粗糙度缩放因子后的等效速率为 $w_{\text{eff}} = w_{j,m}(\beta/\alpha)^{f_d}$，由精确解析积分得一步半径收缩与严格体积守恒质量损失：
  $$r_{j,m,b}^{n+1} = \max\left(0,\ \Big[\big(r_{j,m,b}^n\big)^{1 - f_d} - (1 - f_d)\,w_{\text{eff}}\,\Delta t\Big]^{\frac{1}{1 - f_d}}\right)$$
  $$\Delta M_{j,m,b} = \frac{4}{3}\pi\,\rho_m\,N_{j,m,b}\Big[\big(r_{j,m,b}^n\big)^3 - \big(r_{j,m,b}^{n+1}\big)^3\Big]$$
  该写法无需显式估算 $\Delta t$ 内的面积变化，直接保证即使粗/细粒在一步内耗尽也严格满足 $0 \le \Delta M \le M^n$。

### 5.3 土壤垂向 $p\text{CO}_2(z)$ 剖面

在 CoLM 10 层土壤网格上解 1D 稳态气相扩散方程：
$$-\frac{d}{dz}\left(D_{g,j}\frac{dC_{\text{CO}_2}}{dz}\right) = S_{\text{resp},j}$$
- **呼吸源项 $S_{\text{resp},j}$（$\text{mol C m}^{-3}\text{ s}^{-1}$）**：
  - BGC 开启时：取该层异养呼吸与自养根系呼吸之和。异养呼吸由 `bgc_state` 的 `decomp_hr_vr[j]` 求和得到；根系呼吸由各 PFT `respc_p` 按 `rootfr_p` 垂向分配并加权；
  - BGC 关闭时：回退到 Beerling `co2_profile.m` 的 Cerling–Taylor 指数剖面（给定参考年 NPP / 土壤呼吸量，特征深度 $z^* = (10.1 + 0.026\,\text{NPP}_{\text{gC}})/100\text{ m}$）。
- **有效扩散系数 $D_{g,j}$（$\text{m}^2\text{ s}^{-1}$）**：BGC 开启时直接复用 `bgc_nitrif.rs` 中的气体扩散率公式（考虑空气自由孔隙度 $f_a = \max(0.01, \theta_{\text{sat},j} - \theta_{\text{liq},j} - \theta_{\text{ice},j})$ 与泥炭/矿质土权重）；BGC 关闭时回退到 SMEW Millington–Quirk 公式 $D_{g,j} = D_0(T_j)\,(1 - s_j)^{10/3}\,\theta_{\text{sat},j}^{4/3}$（其中 $D_0(T_j)$ 为空气中 $\text{CO}_2$ 分子扩散系数）。
- **边界条件与求解**：表层 $z=0$ 固定为大气强迫 $p\text{CO}_{2,\text{atm}}$，底层 $z=z_{10}$ 零通量边界，10 阶三对角矩阵用 Thomas 算法 $O(10)$ 求解，最后转换为 $p\text{CO}_{2,j}$（atm）。

### 5.4 矿物溶解动力学（Palandri–Kharaka + SMEW / SCEPTER / Beerling 修正）

对第 $j$ 层第 $m$ 种矿物，摩尔溶解通量（$\text{mol m}^{-2}\text{ s}^{-1}$ 单位反应面积）转换为径向收缩速率 $w_{j,m}$（$\text{m s}^{-1}$）：

$$w_{j,m} = \frac{M_{\text{mol},m}}{\rho_m}\cdot f_D \cdot E_{\text{bio}}(\text{NPP}) \cdot f_{\text{wet}}(\theta_j) \cdot f_{\text{Al}} \cdot \sum_{\nu \in \{\text{acid},\text{neut},\text{base},\text{CO}_2\}} k_{\nu,m}(T_j)\,a_\nu^{n_{\nu,m}} \cdot f_{\text{aff},m}$$

1. **Arrhenius 温度依赖**（$R = 8.314\times 10^{-3}\text{ kJ mol}^{-1}\text{ K}^{-1}$）：
   $$k_{\nu,m}(T_j) = 10^{\log_{10} k_{\nu,298,m}} \exp\left[-\frac{E_{a,\nu,m}}{R}\left(\frac{1}{T_j} - \frac{1}{298.15}\right)\right]$$
   其中硅酸盐含 `acid`、`neut`、`base`（底数为 $a_{\text{H}^+}$），方解石另含 $\text{CO}_2$ 路径（底数为 $p\text{CO}_{2,j}$）。
2. **野外折减因子 $f_D$**：可配置常数（默认 $0.33$，理论室验可设 $1.0$；与 SMEW 的 `diss_f` 及 Beerling 的 `lambda` 对应）。
3. **植被生物风化增强因子 $E_{\text{bio}}(\text{NPP})$（默认 `false` 关闭）**：
   T&C-SMEW (2025) 指出经验性 NPP 乘子缺乏直接机理解释且易与水分限制重复计入，因此默认 `enable_biotic_enhancement = false`（$E_{\text{bio}} \equiv 1.0$）；仅在对照复现 Beerling `comp_npp_enhancement.m` 时开启：
   $$E_{\text{bio}} = a\,x_{\text{norm}}^b\,\text{NPP}_{\text{norm}}^b + 1, \quad \text{NPP}_{\text{norm}} = \mathrm{clamp}\!\left(\frac{\text{NPP}}{1000\text{ gC m}^{-2}\text{ yr}^{-1}}, 0, 1\right)$$
   草地/农田 $(a=0.140386, b=3.54559, x_{\text{norm}}=3)$，木本/森林 $(a=0.0659059, b=1.48934, x_{\text{norm}}=18)$。
4. **孔隙尺度水分润湿与冻土抑制 $f_{\text{wet}}(\theta_j)$**（通过 `wetting_mode` 选择）：
   当 $T_j \le 273.15\text{ K}$ 或液态水储量 $w_{\text{liq},j} \le 10^{-6}\text{ kg m}^{-2}$ 时恒取 $0$；非冻结状态下设孔隙饱和度 $s_j = \mathrm{clamp}(\theta_{\text{liq},j}/\theta_{\text{sat},j}, 0, 1)$：
   - **`pore_scale`（默认，对齐 SMEW `_wet_f_Anand` / Anand et al., 2026 *WRR*）**：
     直接复用 CoLM 原生分层 Clapp–Hornberger 水力参数——指数 $b_j = \text{bsw}[j]$、进气吸力 $h_{\min,j} = |\psi_{s,j}|$（转换为 $\text{cm H}_2\text{O}$）以及风干吸湿极限 $h_{\max} = 10\text{ MPa} = 101{,}971.6\text{ cm H}_2\text{O}$——由毛细 Young–Laplace 关系 $d = 2\times 0.149 / h \times 10^{-2}\text{ m}$ 得孔径上下限 $d_{\min}, d_{\max,j}$。利用 Campbell 孔隙累积分布 $F_p(d) = (d^{1/b_j} - d_{\min}^{1/b_j}) / (d_{\max,j}^{1/b_j} - d_{\min}^{1/b_j}) = s_j$ 的**精确解析逆变换**，直接求得当前含水量下被水充满的最大孔径：
     $$d_w(s_j) = \Big[d_{\min}^{1/b_j} + s_j\big(d_{\max,j}^{1/b_j} - d_{\min}^{1/b_j}\big)\Big]^{b_j}$$
     再按岩石–土壤混合参数 $\alpha_{\text{mix}} \in (0, 1]$（默认 `1.0` 理想混合，对应 SMEW 示例配置 `pore_particle_mixing = 1.0`；更小的值表征岩粉偏向大孔隙聚集）将岩粉粒径 $d_b = 2 r_b$ 映射至有效孔隙位置 $d_{\text{eff},b} = \alpha_{\text{mix}}\,d_b + (1 - \alpha_{\text{mix}})\,d_{\text{rock},\max}$，按各粒径组当前表面积权重 $d_b^2 N_{j,m,b}$ 计算累积积分，即以 $O(N_{\text{bin}})$ 开销、无需离散 500 点孔径网格地求得物理湿润表面积分数 $f_{\text{wet}}(s_j) \in [0, 1]$（在非饱和土壤中通常显著小于线性 $s_j$）。
   - **`power_law`（对照模式）**：$f_{\text{wet}}(s_j) = s_j^{\beta_\theta}$（默认 $\beta_\theta = 1.0$）。
5. **热力学亲和抑制项 $f_{\text{aff},m}$ 与可选铝抑制 $f_{\text{Al}}$**：
   - **默认解析亲和模式（对齐 SMEW `sil_Omega` + SCEPTER 次生约束）**：利用孔隙水中的 `CDR_SI`（$[\text{H}_4\text{SiO}_4]$）、`CDR_CA`、`CDR_MG`、`CDR_NAK`、$a_{\text{H}^+}$（以及三水铝石上限估算的 $\text{Al}^{3+}/\text{Al(OH)}_4^-$），显式计算 `Olivine/Forsterite`、`Wollastonite`、`Diopside`、`Anorthite`、`Albite`、`Kfeldspar`、`Quartz` 等饱和度 $\Omega_m = \mathrm{IAP}_m / K_{\text{eq},m}(T_j)$：
     $$f_{\text{aff},m} = \max\left(0,\ 1 - \Omega_m^{1/\sigma_m}\right)$$
     当硅酸累积使 $\Omega_{\text{amsi}} > 1$ 时允许沉淀为次生非晶硅 `soil_amsi_mol_m2`，避免 $\text{H}_4\text{SiO}_4$ 非物理无限累积并锁定后续硅酸盐亲和上限；方解石直接受 $\Omega_{\text{calcite}}$ 控制。
   - 钠长石按 [USGS PHREEQC 的 LLNL 数据库](https://github.com/usgs-coupled/phreeqc3/blob/master/database/llnl.dat#L8927-L8930) 中消耗 4 个质子、生成游离铝的反应，采用 298.15 K 下的 log₁₀K = 2.7645 与反应焓 −51.8523 kJ/mol。
   - **可选铝动力学抑制（对齐 SCEPTER `scepter.f90:4572-4581`，默认 `enable_al_inhibition = false`）**：对含铝硅酸盐，开启时额外乘以 $f_{\text{Al}} = 10^{-4.84} / (10^{-4.84} + [\text{Al}^{3+}])$。
   - **自适应内部子步护栏**：单物理步 $\Delta t$ 内，若任一土层 $|\Delta\mathrm{pH}_{pw}| > 0.1$ 或细颗粒/方解石溶解比例 $> 0.25$，自动在 `cdr::soil_step` 内部二分加密子步（最多 16 个子步），避免强非线性刚性振荡。

溶解的矿物摩尔数 $\Delta n_{j,m} = \sum_b \Delta M_{j,m,b} / M_{\text{mol},m}$ 按化学式化学计量释放 $\text{Ca}^{2+}$、$\text{Mg}^{2+}$、$(\text{Na}^+ + \text{K}^+)$、$\text{H}_4\text{SiO}_4$，以及仅针对 `Calcite` 本身含碳量释放等摩尔 $\text{DIC}$（$\text{CaCO}_3$ 溶解贡献 $1\text{ Ca}^{2+} + 1\text{ DIC}$，其对 $\text{TA}$ 的 $+2$ 贡献由 `CDR_CA` 自动给出）。

### 5.5 产酸项：BGC 硝化产酸与作物有机酸

1. **硝化产酸（BGC 开启时）**：读取该步 `bgc_state` 的分层实际硝化通量 $f_{\text{nit},j}$（$\text{g N m}^{-3}\text{ s}^{-1}$），注入 `CDR_ACID`：
   $$\Delta n_{\text{acid,nit},j} = \nu_{\text{nit}} \cdot \frac{f_{\text{nit},j}\,dz_j\,\Delta t}{14.0067}$$
   其中化学计量因子 $\nu_{\text{nit}} \in [0, 2]$ 可配置（纯化学 $\text{NH}_4^+ \to \text{NO}_3^-$ 为 $2$；若同时计入后续硝酸盐吸收排碱效应则净酸化更小，默认提供可标定参数并在标定基准中对照 Beerling `H_del.m`）。
2. **作物有机酸（可选，对齐 Beerling `carbon2alk.m`）**：农田生长季可按净生产力或收获碳输入计入净质子产出（非豆科 `0.0395 mol H+/mol C`，固氮大豆 `0.0523 mol H+/mol C`），同样记入 `CDR_ACID`。

### 5.6 土壤 pH 缓冲（三模式）、次生矿物与双口径 pH 诊断

通过 `cdr.toml` 中的 `buffer_mode` 选择土壤 pH 缓冲与阳离子交换求解模式，并在同一核上区分“原位孔隙水 pH”与“实验室水浸/盐浸 pH”：

1. **`cec_appelo`（默认，SCEPTER v1.0 变电荷 Appelo 1994 交换 + 开放碳酸盐 + 酸性土 Al 水解）**：
   - 每层维护交换态储量 `exch_ca`、`exch_mg`、`exch_nak`、`exch_al`、`exch_h`（$\text{mol}_c\text{ m}^{-2}$），总参考交换容量 $Q_{\text{CEC},j}$（$\text{mol}_c\text{ m}^{-2}$）按 CoLM 原生黏粒含量与有机质 `OM_density[j]` 加权初始化（参考 SCEPTER 默认相权重：高岭石 `16.2 cmol_c kg-1`、2:1 型蒙脱石 `70 cmol_c kg-1`、有机质 `330 cmol_c kg-1`），或由外部 `cec_map` 覆盖。
   - **变电荷质子解离交换（`scepter.f90:19869-20258`）**：引入 Appelo (1994) 表面电荷活度因子 $\gamma = 10^{\alpha f_{\text{H}}}$（默认 $\alpha = 3.4$；当 $\alpha \ge 50$ 时退化为恒定电荷交换；对齐 SCEPTER v1.0 默认 `beta_ON = .false.` 即 $\beta = 1$），令交换位点满占恒等式为：
     $$1 = f_{\text{H}} + \sum_{i \in \{\text{NaK},\, \text{Mg},\, \text{Ca},\, \text{Al}\}} K_{i/\text{H}}\,a_i\left(\frac{f_{\text{H}}\,\gamma}{a_{\text{H}^+}}\right)^{z_i}$$
     默认质子交换参考选择性常数（`scepter.f90:2196-2217`）：$\log_{10} K_{\text{Ca}/\text{H}} = -10.47$、$\log_{10} K_{\text{Mg}/\text{H}} = -10.786$、$\log_{10} K_{\text{NaK}/\text{H}} = -5.40$（介于 $\text{Na}=-5.9$ 与 $\text{K}=-4.8$ 之间）、$\log_{10} K_{\text{Al}/\text{H}} = -16.47$。随着土壤 pH 升高、$f_{\text{H}}$ 降低，可变电荷活度下降并缓冲更多 $\text{Ca}^{2+}/\text{Mg}^{2+}$ 吸附，物理再现有机质与变电荷黏土对 ERW 碱度的滞后缓冲。
   - **酸性土铝溶解与水解约束（SMEW `constants.py:497-512` + SCEPTER `gb`）**：在酸性范围内以三水铝石溶度积估算潜在活性 $[\text{Al}^{3+}] = \min(K_{sp,\text{gb}}(T_j)\,a_{\text{H}^+}^3,\, C_{\text{Al,cap}})$，并用 SMEW 水解常数（$\mathrm{p}K_{1..4} = 5.0,\, 5.1,\, 6.7,\, 6.2$）分配 $\text{AlOH}^{2+}$、$\text{Al(OH)}_2^+$、$\text{Al(OH)}_3^0$、$\text{Al(OH)}_4^-$ 对表观碱度与交换竞争的贡献（无需引入第 7 个全局输运示踪剂）。
   - **严格单调嵌套 1D 求根（零发散保证）**：给定任一试探质子活度 $h = 10^{-\mathrm{pH}_{pw}}$ 与试探质子占位数 $f_{\text{H}} \in (0, 1]$，利用各离子“液相+交换态总量守恒” $N_i = W_j[\text{M}_i] + (Q_{\text{CEC},j}/z_i) f_i$ 可将液相平衡浓度写成严格闭合形式：
     $$[\text{M}_i](h, f_{\text{H}}) = \frac{N_i}{W_j + (Q_{\text{CEC},j}/z_i)\, K_{i/\text{H}}\,\gamma_i\,(f_{\text{H}}\,\gamma / h)^{z_i}}$$
     于是内层位点残差 $g(f_{\text{H}}; h) = 1 - f_{\text{H}} - \sum_i f_i(h, f_{\text{H}}) = 0$ 在 $(0, 1]$ 上**严格单调递减**且两端异号，二分/Newton 必唯一收敛；外层电荷残差 $F(\mathrm{pH}_{pw}) = \text{TA}_{\text{carb}}(\mathrm{pH}_{pw}) - \text{TA}_{\text{ion}}(\mathrm{pH}_{pw}) = 0$ 在 $[2, 12]$ 上同样**严格单调**，从而以极低开销获得机器精度的质量与电荷闭合，避免高维耦合 Jacobian 病态发散。
   - **冷启动稳态校准**：初始时依据初始 `soil_ph_0[j]` 与背景水化学反算自洽的初始盐基/质子占比与 `CDR_ACID` 基线，保证未撒粉对照组（Control）在无外源扰动下保持稳态。
2. **`cec_gaines_thomas`（SMEW 恒定电荷 Gaines–Thomas 模式）**：
   - 采用 SMEW `K_GT_CEC`（`constants.py:446-493`）的砂土/壤土/黏土三质地 Gaines–Thomas 选择性常数表（$K_{\text{Ca}/\text{Mg}}, K_{\text{Ca}/\text{K}}, K_{\text{Ca}/\text{Na}}, K_{\text{Ca}/\text{Al}}, K_{\text{Ca}/\text{H}}$）与恒定电荷表面 $1 = \sum f_i$，采用上述同一单调求根框架求解。
3. **`beerling_logistic`（基准兼容模式，对齐 `alk2pH_buffer.m` 与 `Ca_sat_buffered.m`）**：
   - 采用 Beerling 经验缓冲曲线 $\mathrm{pH} = \mathrm{pH}_{\min} + (\mathrm{pH}_{\max} - \mathrm{pH}_{\min}) / (1 + \exp((\text{TA}_{\text{buf}} - 0)/(-0.0266)))$，其中 $\mathrm{pH}_{\min}=1$、$\mathrm{pH}_{\max}$ 由 `solve_open(TA=0.1, pCO2)` 实时计算（无需外部 `.mat`），配合 `Ca_sat_buffered.m` 同源二分法确定钙饱和上限。
4. **次生矿物沉淀：土壤无机碳（`soil_sic[j]`）与非晶硅（`soil_amsi[j]`）**：
   - **次生方解石（`soil_sic[j]`，$\text{mol C m}^{-2}$）**：当 $\Omega_{\text{calcite}} > 1$ 时按 SMEW / Kirk et al. (2015) 孔隙涂覆动力学速率 $R_{\text{cal}} = r_{\text{CaCO}_3}\,(w_{\mathrm{liq},j}/\rho_w)\,(\Omega_{\text{calcite}} - 1)$ 沉淀。这里将速率系数解释为单位孔隙水体积的速率。沉淀量受可用 `CDR_CA` 与 `CDR_DIC` 限制，试算跨越饱和点时用二分法求平衡上限；当 $\Omega_{\text{calcite}} < 1$ 且 `soil_sic[j] > 0` 时按特征溶解时间 $\tau_{\text{CaCO}_3} = 30\text{ d}$ 速率 $s_j\,\text{SIC}_j(1 - \Omega_{\text{calcite}})/\tau_{\text{CaCO}_3}$ 重溶。沉淀/重溶严格按 $1\text{ mol }\text{Ca}^{2+} + 1\text{ mol }\text{DIC} \leftrightarrow 1\text{ mol }\text{CaCO}_3$ 同步更新 `CDR_CA`、`CDR_DIC` 与 `soil_sic[j]`。
   - **次生非晶硅（`soil_amsi[j]`，$\text{mol Si m}^{-2}$）**：当 `enable_secondary_amsi = true` 且 $\Omega_{\text{amsi}} > 1$ 时，按 Palandri–Kharaka 速率将过饱和硅酸沉淀入 `soil_amsi[j]`，维持孔隙水 $[\text{H}_4\text{SiO}_4]$ 的热力学合理上界；若 $\Omega_{\text{amsi}} < 1$ 且 `soil_amsi[j] > 0` 则允许缓慢重溶。
5. **双口径土壤 pH——原位孔隙水 `soil_ph_pw` vs. 实验室 1:1 浸提 `soil_ph_lab`（对齐 SCEPTER `get_soilpH_time.py`）**：
   - **原位孔隙水 `soil_ph_pw[j]`**：在每层真实孔隙水含量 $W_j$、土温 $T_j$ 与土壤气体 $p\text{CO}_{2,j}$ 下求解，直接驱动 §5.4 矿物风化速率与 §6.2–§6.3 BGC 微生物过程。
   - **实验室水浸/盐浸 `soil_ph_lab[j]`（*in silico* 诊断，不回写状态）**：参照 SCEPTER `get_soilpH_time.py`（`water_frac = 1.0`、冻结岩石动力学 `kin = 0`），直接把该层守恒的总可交换+液相阳离子与强酸总量 $(N_{\text{Ca}}, N_{\text{Mg}}, N_{\text{NaK}}, N_{\text{SA}}, Q_{\text{CEC},j})$ 等量转移至等效 1:1 实验室水质量 $W_{\text{lab},j} = w_{\text{lab}}\,\rho_{b,j}\,dz_j$（默认水土比 $w_{\text{lab}} = 1.0\text{ kg water kg}^{-1}\text{ soil}$，若配置 `lab_ph_cacl2_mol_l > 0` 如 `0.01 M CaCl2` 则同步加入 $\Delta N_{\text{Ca}} = c_{\text{CaCl}_2} W_{\text{lab},j}$ 与 $\Delta N_{\text{SA}} = 2 c_{\text{CaCl}_2} W_{\text{lab},j}$），在标准室温 $298.15\text{ K}$ 与大气 $p\text{CO}_{2,\text{atm}}$ 下调用同一个 `cec_appelo + solve_open` 核 $O(1)$ 算出 `soil_ph_lab[j]` 及耕作层厚度加权均值，直接对齐田间观测与 Energy Farm / SCEPTER 对标口径。

### 5.7 土壤净 CDR 核算与步内守恒不变量

每个时间步结束时对每个 patch 做逐层与整柱双层守恒校验：

1. **矿物质量闭合**：
   $$\sum_{j,m,b} M_{j,m,b}^{n+1} - \sum_{j,m,b} M_{j,m,b}^n = M_{\text{apply}}^n - \sum_{j,m,b} \Delta M_{j,m,b}$$
2. **阳离子守恒（以 $\text{Ca}$ 为例）**：
   $$\Delta n_{\text{diss,Ca}} = \Delta n_{\text{aq,Ca}} + \Delta n_{\text{exch,Ca}} + \Delta n_{\text{SIC}}$$
3. **土壤净 $\text{CO}_2$ 吸收通量（$\text{mol C m}^{-2}\text{ s}^{-1}$）**：
   设 `cdr::soil_step` 前后因化学反应导致的碳变化为 $\Delta \text{DIC}_{\text{chem},j} = \text{DIC}_{\text{eq},j}^{n+1} - \text{DIC}_{j}^{\text{pre-chem}}$（扣除纯水文运移已经造成的 $\text{DIC}$ 改变）及 $\Delta \text{SIC}_j$，扣除来自岩石本身固有的方解石碳（`Calcite` 溶解自身带的 C）：
   $$F_{\text{CDR,soil}} = \frac{1}{\Delta t}\sum_{j=1}^{10} \Big(\Delta \text{DIC}_{\text{chem},j} + \Delta \text{SIC}_j - \Delta n_{\text{Calcite,diss},j}\Big)$$
   在没有河道模块（单点运行）时，长时序累计净固碳即为：
   $$\text{CDR}_{\text{land}}(t) = \sum_{j=1}^{10}\Delta\text{DIC}_{\text{aq},j} + \sum_{j=1}^{10}\Delta\text{SIC}_j + \int_0^t \text{Flux}_{\text{leach,DIC}}\,dt' - \int_0^t \Delta n_{\text{Calcite,diss}}\,dt'$$
   （或同步输出按海洋效率折算的 $\eta\cdot\text{TA}_{\text{outflow}} + \text{SIC}_{\text{soil}}$ 指标，以便与 Beerling 论文直接对比）。

### 5.8 Rust 核心数据结构草案

```rust
pub const MAX_ERW_MINERALS: usize = 16;
pub const DEFAULT_PSD_BINS: usize = 8;

/// 预置或自定义矿物热力学与化学计量参数。
#[derive(Debug, Clone, PartialEq)]
pub struct MineralSpec {
    pub name: String,
    pub molar_mass_g_mol: f64,
    pub density_kg_m3: f64,
    pub stoich_ca: f64,
    pub stoich_mg: f64,
    pub stoich_nak: f64,      // Na + K 摩尔数（一价当量）
    pub stoich_si: f64,
    pub stoich_c: f64,        // 仅碳酸盐矿物（如 Calcite）非零
    pub stoich_p: f64,        // 预留磷元素计量（如 Apatite）
    pub log10_k_acid: f64,
    pub ea_acid_kj_mol: f64,
    pub n_acid: f64,
    pub log10_k_neut: f64,
    pub ea_neut_kj_mol: f64,
    pub log10_k_base: Option<f64>,
    pub ea_base_kj_mol: f64,
    pub n_base: f64,          // 以 a_H+ 为底的指数（碱路径一般 < 0）
    pub log10_k_co2: Option<f64>, // Calcite pCO2 路径（Palandri & Kharaka 2004）
    pub ea_co2_kj_mol: f64,
    pub n_co2: f64,
    pub log10_keq_298: f64,
    pub delta_h_eq_kj_mol: f64,
}

/// 单个粒径组状态（某土层、某矿物、某粒径）。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PsdBinState {
    pub radius_m: f64,        // 当前粒径半径 [m]
    pub count_per_m2: f64,    // 单位地表内颗粒数 [m-2]
    pub mass_kg_m2: f64,      // 剩余质量 [kg m-2]（冗余校验用）
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BufferMode {
    CecAppelo,
    CecGainesThomas,
    BeerlingLogistic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WettingMode {
    PoreScaleAnand,
    PowerLaw,
}

/// 单层土壤 ERW 状态（共 10 层）。
#[derive(Debug, Clone, PartialEq)]
pub struct ErwLayerState {
    pub soil_ph_pw: f64,          // 原位孔隙水 pH [-]（供动力学与 BGC 读取）
    pub soil_ph_lab: f64,         // 1:1 浸提实验室口径 pH [-]（诊断对照用）
    pub pco2_atm: f64,            // 孔隙气 CO2 分压 [atm]
    pub cec_molc_m2: f64,         // 参考总交换容量 [mol_c m-2]
    pub appelo_alpha: f64,        // 变电荷参数（默认 3.4；>= 50 退化为恒定电荷）
    pub exch_ca_molc_m2: f64,     // 交换态 Ca2+ [mol_c m-2]
    pub exch_mg_molc_m2: f64,     // 交换态 Mg2+ [mol_c m-2]
    pub exch_nak_molc_m2: f64,    // 交换态 Na+K [mol_c m-2]
    pub exch_al_molc_m2: f64,     // 交换态 Al3+ [mol_c m-2]
    pub exch_h_molc_m2: f64,      // 交换态 H+ [mol_c m-2]
    pub soil_sic_mol_m2: f64,     // 次生/残留土壤无机碳 CaCO3 [mol C m-2]
    pub soil_amsi_mol_m2: f64,    // 次生非晶硅沉淀库 SiO2 [mol Si m-2]
    pub bins: Vec<PsdBinState>,   // 长度 = n_minerals * n_bins
}

/// 单个土壤 patch 的 ERW 预报状态。
#[derive(Debug, Clone, PartialEq)]
pub struct ErwPatchState {
    pub layers: [ErwLayerState; 10],
    pub applied_rock_cum_kg_m2: f64,
    pub dissolved_rock_cum_kg_m2: f64,
    pub cdr_soil_cum_mol_m2: f64,
}

/// 单步 ERW 输出诊断与守恒残差。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ErwStepFluxes {
    pub dissolution_kg_m2_s: f64,
    pub cdr_soil_mol_m2_s: f64,
    pub sic_precip_mol_m2_s: f64,
    pub amsi_precip_mol_m2_s: f64,
    pub nitrif_acid_molc_m2_s: f64,
    pub mass_balance_err_kg_m2: f64,
    pub cation_balance_err_molc_m2: f64,
}
```

---

## 6. BGC 双向耦合设计

### 6.1 零侵入架构：`BgcStep::cdr` 插槽与逐位一致保证

在 `crates/colm-core/src/bgc_driver.rs` 中，`BgcStep<'a>` 已经通过 `pub irrigation: Option<BgcIrrigation<'a>>` 的方式向 BGC 注入可选外部过程状态。我们沿用完全相同的模式新增：

```rust
pub struct BgcStep<'a> {
    pub state: &'a mut BgcState,
    pub physics: &'a mut BgcPhysics,
    pub pft: &'a BgcPftConstants,
    pub switches: BgcSwitches,
    pub irrigation: Option<BgcIrrigation<'a>>,
    /// 启用 CDR 耦合时提供分层 pH/二价阳离子与诊断写回；关闭时为 `None`。
    pub cdr: Option<BgcCdrCoupling<'a>>,
}
```

该设计保证三点：
1. **默认逐位不变**：当 `cdr.is_none()` 时，`soil_biogeochem_nitrif_denitrif`（[bgc_nitrif.rs](file:///Users/zhongwangwei/.gemini/antigravity/worktrees/CoLM-Desktop/carbon_cdr_branch/crates/colm-core/src/bgc_nitrif.rs)）和 `decomp_rate_constants_bgc`（[bgc_decomp.rs](file:///Users/zhongwangwei/.gemini/antigravity/worktrees/CoLM-Desktop/carbon_cdr_branch/crates/colm-core/src/bgc_decomp.rs)）完整走原编译期折叠常量分支（包括 `PH_FACTOR` 与 `EXP_MINUS_80`），不引入任何浮点顺序扰动。
2. **不污染上游 BGC 状态表**：`bgc_state_generated.rs` 与上游 Fortran BGC restart 结构零改动；所有 CDR 相关的新增诊断量（`nox_n2o_ratio_vr`、`f_nox_vr`、`nh3_volat_diag_vr`、`decomp_ph_scalar`、`decomp_ca_stab_scalar`）统一存放在 `BgcCdrCoupling::diag` 中交由 `colm-runtime::cdr` 管理。
3. **跨步时序清晰**：在 `advance_patch` 中，`bgc.step` 读取**上一步** `cdr::soil_step` 更新的分层原位孔隙水 `soil_ph_pw[j]`（传入 `BgcCdrCoupling::soil_ph`）与液相 `ca_mol_l[j]` / `mg_mol_l[j]`；`bgc.step` 结束后，本步 `cdr::soil_step` 读取本步产出的 `decomp_hr_vr`、`f_nit_vr`、`gross_nmin_vr` 推进岩石风化与碳酸盐平衡。

---

### 6.2 动态土壤 pH → 氮循环（对齐 `8111541` Val Martin et al., 2023 *GMD*）

对照 `stage_sequence`（[bgc_driver.rs](file:///Users/zhongwangwei/.gemini/antigravity/worktrees/CoLM-Desktop/carbon_cdr_branch/crates/colm-core/src/bgc_driver.rs#L255-L276)）：`decomp_rate_constants_bgc` → `SoilBiogeochemPotential`（已算出 `f.gross_nmin_vr[j]` 与 `f.phr_vr[j]`）→ `SoilBiogeochemVerticalProfile` → `SoilBiogeochemNitrifDenitrif` → `SoilBiogeochemCompetition`（按竞争上限与 `n2_n2o_ratio_denit_vr[j]` 计算最终 `f_nit_vr[j]`、`f_denit_vr[j]`、`f_n2o_nit_vr[j]`、`f_n2o_denit_vr[j]`）。

当 `cdr` 开启时，`soil_biogeochem_nitrif_denitrif` 对每层 $j \in [0, nl)$ 按如下公式运行：

1. **有效层 pH**：
   $$\mathrm{pH}_{\text{eff},j} = \mathrm{clamp}(\text{soil\_ph}[j],\; 3.5,\; 9.5)$$
   若启用 `crop_ph_floor = true`（对齐 `SoilBiogeochemNitrifDenitrifMod.F90:410`）且当前 patch 为农田，则对基线端先施加 `>= 5.0` 的下限保护。
2. **硝化 pH 标度（Parton et al., 1996/2001）**：替换原常量 `PH_FACTOR`：
   $$k_{\text{nitr,pH},j} = 0.56 + \frac{\arctan\!\big(\pi \cdot 0.45 \cdot (\mathrm{pH}_{\text{eff},j} - 5.0)\big)}{\pi}$$
   $$k_{\text{nitr},j} = k_{\text{nitr\_max}} \cdot \min(t_{\text{scalar},j},\, 1.0) \cdot w_{\text{scalar},j} \cdot k_{\text{nitr,pH},j}$$
3. **潜在硝化速率（可选 Parton 2001 SOM 周转项）**：
   - `ph_only` 模式：保留 CoLM 原公式 $f_{\text{nit,pot},j} = \max(0,\, [\text{NH}_4^+]_j\, k_{\text{nitr},j})(1 - f_{\text{anaer},j})$；
   - `val_martin_2023` 模式（默认）：按 `SoilBiogeochemNitrifDenitrifMod.F90:496` 补入矿化周转项（$k_{1,\text{nitr}} = 0.2$）：
     $$f_{\text{nit,pot},j} = \max\!\big(0,\; 0.2 \cdot f_{\text{gross\_nmin},j} + [\text{NH}_4^+]_j\, k_{\text{nitr},j}\big)(1 - f_{\text{anaer},j})$$
   - **冻土开关 `no_frozen_nitrif_denitrif`**（`val_martin_2023` 默认 `true`）：当 $T_j \le 273.15\text{ K}$ 时，置 $f_{\text{nit,pot},j} = 0$ 且 $f_{\text{denit,base},j} = 0$。
4. **反硝化 pH 速率因子（Wagena et al., 2017 / Blanc-Betes et al., 2020）**：
   $$f_{\text{pH,denit}}(\mathrm{pH}) = \begin{cases} 0.001, & \mathrm{pH} \le 4.0 \\ 0.001 + \dfrac{\mathrm{pH} - 4.0}{3.0}, & 4.0 < \mathrm{pH} < 7.0 \\ 1.0, & \mathrm{pH} \ge 7.0 \end{cases}$$
   $$f_{\text{denit,pot},j} = f_{\text{denit,base},j} \cdot f_{\text{anaer},j} \cdot f_{\text{pH,denit}}(\mathrm{pH}_{\text{eff},j})$$
   （默认当 `denit_ph_cropland_only = false` 时对全土壤 patch 生效；若设 `true` 则仅农田启用以严格对齐 Val Martin 2023 设定。）
5. **反硝化 $\text{N}_2:\text{N}_2\text{O}$ 比值 pH 响应（Rochester, 2003 / Val Martin et al., 2023）**：
   $$f_{\text{pH,ratio},j} = 0.0016 \cdot \exp(1.006 \cdot \mathrm{pH}_{\text{eff},j})$$
   $$R_{\text{N}_2/\text{N}_2\text{O},j} = \max\!\big(0.1,\; f_{\text{NO}_3/\text{CO}_2,j} \cdot f_{\text{WFPS},j} \cdot f_{\text{pH,ratio},j}\big)$$
   注：在 $\mathrm{pH} \approx 6.40$ 时 $f_{\text{pH,ratio}} \approx 1.0$；ERW 抬高土壤 pH 后，$R_{\text{N}_2/\text{N}_2\text{O}}$ 呈指数上升，进而通过 [bgc_soil_competition.rs](file:///Users/zhongwangwei/.gemini/antigravity/worktrees/CoLM-Desktop/carbon_cdr_branch/crates/colm-core/src/bgc_soil_competition.rs#L284-L285) 中的 $f_{\text{N}_2\text{O,denit},j} = f_{\text{denit},j} / (1 + R_{\text{N}_2/\text{N}_2\text{O},j})$ 直接体现玄武岩施用带来的农田 $\text{N}_2\text{O}$ 减排协同效益。
6. **$\text{NO}_x$ 与 $\text{NH}_3$ 挥发诊断（保持 BGC N 库守恒）**：
   - **$\text{NO}_x:\text{N}_2\text{O}$ 比值**（Parton et al., 2001 / `SoilBiogeochemNitrifDenitrifMod.F90:604-609`）：
     $$\mathrm{AFPS}_j = 1 - \mathrm{clamp}(\theta_{\text{liq},j}/\theta_{\text{sat},j}, 0, 1), \quad D_{r,j} = 0.209\,\mathrm{AFPS}_j^{4/3}$$
     $$R_{\text{NO}_x/\text{N}_2\text{O},j} = \max\!\left(0,\; 15.2 + \frac{35.5}{\pi}\arctan\!\big(0.68\pi(10 D_{r,j} - 1.86)\big)\right)$$
     在 `SoilBiogeochemCompetition` 之后由 CDR 诊断通道记录 $f_{\text{NO}_x,j} = R_{\text{NO}_x/\text{N}_2\text{O},j}\,(f_{\text{N}_2\text{O,nit},j} + f_{\text{N}_2\text{O,denit},j})$。
   - **$\text{NH}_3$ 挥发风险诊断**：基于 $\text{NH}_4^+ \rightleftharpoons \text{NH}_{3(aq)} + \text{H}^+$ 离解常数 $\mathrm{p}K_a(T_K) = 0.09018 + 2729.92/T_K$ 计算液相游离氨分数：
     $$\chi_{\text{NH}_3,j} = \frac{1}{1 + 10^{\mathrm{p}K_a(T_j) - \mathrm{pH}_{\text{eff},j}}}$$
     第一版将表层（$j=0$）$\chi_{\text{NH}_3,0} \cdot [\text{NH}_4^+]_0$ 作为 $\text{NH}_3$ 挥发潜在风险指标输出（不直接扣减 BGC `smin_nh4_vr`，以避免破坏现有 [bgc_balance.rs](file:///Users/zhongwangwei/.gemini/antigravity/worktrees/CoLM-Desktop/carbon_cdr_branch/crates/colm-core/src/bgc_balance.rs#L124) 的 `NBalanceCheck` 边界；若后续需要显式氨挥发碳氮扣减，需同步在 `col_noutputs` 中挂接对应通量）。
7. **BGC 氮守恒严格性**：由于 `SoilBiogeochemNitrifDenitrif` 只决定潜在速率与 $\text{N}_2:\text{N}_2\text{O}$ 分配比，实际消耗仍由 [bgc_soil_competition.rs](file:///Users/zhongwangwei/.gemini/antigravity/worktrees/CoLM-Desktop/carbon_cdr_branch/crates/colm-core/src/bgc_soil_competition.rs#L190-L285) 按可利用 $\text{NH}_4^+/\text{NO}_3^-$ 比例限幅并更新状态，因此全 BGC `NBalanceCheck` 无需改动即可保持机器精度闭合。

---

### 6.3 动态 pH 与二价阳离子 → SOC 分解双向调制（对齐 C-ROCK 核心机制）

C-ROCK 项目聚焦的核心问题之一是：ERW 究竟会因为 **pH 升高激发微生物分解** 而导致土壤有机碳（SOC）损失，还是会因为 **$\text{Ca}^{2+}/\text{Mg}^{2+}$ 阳离子桥稳定矿物结合有机碳（MAOC）** 而增加固碳。

对应 [bgc_decomp.rs](file:///Users/zhongwangwei/.gemini/antigravity/worktrees/CoLM-Desktop/carbon_cdr_branch/crates/colm-core/src/bgc_decomp.rs#L66-L81) 中的 7 个分解碳库（凋落物/粗木质残体 `i_met_lit`、`i_cel_lit`、`i_lig_lit`、`i_cwd` 与活性/慢速/惰性土壤有机碳 `i_soil1`、`i_soil2`、`i_soil3`），我们在 `decomp_rate_constants_bgc` 中引入两个**可独立开关**的乘法调节因子：

1. **微生物 pH 活性标度 $f_{\text{pH,decomp},j}$（作用于全部 7 个凋落物与 SOC 池）**：
   采用以初始化基线 $\mathrm{pH}_{0,j}$ 归一化的钟形活性曲线（确保对照组恒为 $1.0$、不破坏原生平衡态）：
   $$g_{\text{pH}}(\mathrm{pH}) = \frac{1}{1 + \exp\!\big(-k_{\text{acid}}(\mathrm{pH} - \mathrm{pH}_{50,\text{lo}})\big)} \cdot \frac{1}{1 + \exp\!\big(k_{\text{alk}}(\mathrm{pH} - \mathrm{pH}_{50,\text{hi}})\big)}$$
   $$f_{\text{pH,decomp},j} = \mathrm{clamp}\!\left(\frac{g_{\text{pH}}(\mathrm{pH}_{\text{eff},j})}{g_{\text{pH}}(\mathrm{pH}_{0,j})},\; f_{\text{pH,min}},\; f_{\text{pH,max}}\right)$$
   - 默认参数：$\mathrm{pH}_{50,\text{lo}} = 4.8$、$k_{\text{acid}} = 1.5$、$\mathrm{pH}_{50,\text{hi}} = 8.5$、$k_{\text{alk}} = 1.5$、限幅 $[0.5, 1.5]$。
   - 物理行为：强酸性土施用玄武岩后 pH 升至中性，激活微生物呼吸（再现 SOC 激发分解风险）；中性土附近曲线平坦（几乎无额外激发）；碱性过强时活性回落。
2. **二价阳离子矿物保护标度 $f_{\text{Ca,stab},j}$（仅作用于慢速与惰性矿质结合库 `i_soil2`、`i_soil3`）**：
   刻画孔隙水增量二价阳离子对 MAOC 的稳定保护效应：
   $$\Delta C_{\text{div},j} = \max\!\big(0,\; ([\text{Ca}^{2+}]_j + [\text{Mg}^{2+}]_j) - C_{\text{div},0,j}\big)$$
   $$f_{\text{Ca,stab},j} = 1 - \alpha_{\text{stab}} \cdot \frac{\Delta C_{\text{div},j}}{K_{\text{stab}} + \Delta C_{\text{div},j}}$$
   - 默认参数：$\alpha_{\text{stab}} = 0.15$（最大降速 15%，设 `0.0` 即关闭）、$K_{\text{stab}} = 2.0\times 10^{-3}\text{ mol L}^{-1}$。
3. **最终分解速率常数与守恒**：
   $$k_{\text{decomp},j,l}^{\text{CDR}} = \begin{cases} k_{\text{decomp},j,l} \cdot f_{\text{pH,decomp},j}, & l \in \{\text{lit1, lit2, lit3, cwd, soil1}\} \\ k_{\text{decomp},j,l} \cdot f_{\text{pH,decomp},j} \cdot f_{\text{Ca,stab},j}, & l \in \{\text{soil2, soil3}\} \end{cases}$$
   两因子均只作用于速率常数 `v.decomp_k`，下游 `SoilBiogeochemPotential` → `SoilBiogeochemDecomp` → `CBalanceCheck` / `NBalanceCheck` 天然保持 C/N 精确守恒，并可通过分别开关两因子开展机理归因对比。

---

### 6.4 预留：简化玄武岩磷肥 NPP 增益插槽（默认关闭）

为保留后续与 ORCHIDEE-CNP 生物 CDR 机制对比的扩展口（第一版默认 `p_fert_gain_max = 0.0` 关闭）：
- 从溶解 `Apatite` 释放的磷（`stoich_p`）进入简化表层活性磷池 $P_{\text{lab}}$（$\text{mol P m}^{-2}$），按一阶闭蓄时间常数 $\tau_P$ 衰减；
- 当 `p_fert_gain_max > 0.0` 时，按饱和响应 $E_P = 1 + \Delta_{\max} \frac{P_{\text{lab}}}{K_P + P_{\text{lab}}}$ 调制植被碳同化/NPP 增益，避免在第一版引入完整的陆面磷循环状态机。

---

### 6.5 Rust 接口草案（`colm_core::cdr::bgc_link` 与 `bgc_driver`）

```rust
/// BGC–CDR 耦合参数开关（由 cdr.toml 解析）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BgcCdrConfig {
    pub enable_n_ph_coupling: bool,
    pub enable_val_martin_gross_nmin: bool, // 0.2 * gross_nmin_vr 补正
    pub no_frozen_nitrif_denitrif: bool,
    pub crop_ph_floor: bool,                // 农田基线 pH 下限 5.0
    pub denit_ph_cropland_only: bool,
    pub enable_soc_ph_scaling: bool,
    pub soc_ph_50_lo: f64,
    pub soc_ph_50_hi: f64,
    pub soc_ph_slope: f64,
    pub soc_ph_bounds: (f64, f64),
    pub enable_soc_ca_stabilization: bool,
    pub soc_ca_alpha_stab: f64,
    pub soc_ca_half_sat_mol_l: f64,
}

/// 传入 `BgcStep::cdr` 的本步只读环境与可写诊断容器。
pub struct BgcCdrCoupling<'a> {
    pub config: BgcCdrConfig,
    pub is_cropland: bool,
    pub soil_ph: &'a [f64],                 // [nl_soil]，来自上一步 ERW 原位孔隙水 soil_ph_pw[j]
    pub baseline_soil_ph: &'a [f64],        // [nl_soil]，原位孔隙水对照组归一化基准
    pub divalent_mol_l: &'a [f64],          // [nl_soil]，[Ca2+] + [Mg2+]
    pub baseline_divalent_mol_l: &'a [f64], // [nl_soil]，对照组归一化基准
    pub diag: &'a mut BgcCdrDiagnostics,
}

/// BGC 步内产出的 CDR 诊断量（不入上游 BGC restart）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BgcCdrDiagnostics {
    pub k_nitr_ph_vr: Vec<f64>,
    pub fr_ph_denit_vr: Vec<f64>,
    pub fr_ph_n2_n2o_vr: Vec<f64>,
    pub nox_n2o_ratio_vr: Vec<f64>,
    pub f_nox_vr: Vec<f64>,                 // [g N m-3 s-1]
    pub nh3_volat_frac_vr: Vec<f64>,        // 游离 NH3 分配比 [-]
    pub decomp_ph_scalar_vr: Vec<f64>,
    pub decomp_ca_stab_scalar_vr: Vec<f64>,
}
```

---

## 7. 网格河湖汇流 ERW 过程设计（`colm_core::cdr::erw_river` 与 `river/material.rs`）

### 7.1 挂载位置与单位换算

第一版仅接入网格河湖汇流（`GridRiverLakeFlow` / [river/material.rs](file:///Users/zhongwangwei/.gemini/antigravity/worktrees/CoLM-Desktop/carbon_cdr_branch/crates/colm-runtime/src/river/material.rs)），不修改 `catchment/river.rs`：

- **调用时机**：在每个物理大步末、`RiverMaterials::replay_tape` 完成全河网水文平流、分汊与堤防分配之后执行一次 `cdr::river_step`（大步长内若某河段脱气或沉淀剧烈则自动内部二分加密子步），既保持全球 0.1° 河网的高性能，又与 `RiverMaterials::mass[itrc][i]` 及 `levsto[itrc][i]` 严格保持质量同步。
- **单位严格对齐**：
  - 陆面 `track.state.step[itrc].rnof_step` 的单位为 $\text{mol m}^{-2}$（即 $[R]\cdot\text{mm}$，$[R]$ 为 $\text{mol L}^{-1}$）。在 [river/mod.rs](file:///Users/zhongwangwei/.gemini/antigravity/worktrees/CoLM-Desktop/carbon_cdr_branch/crates/colm-runtime/src/river/mod.rs) 汇入单元流域时乘以 `1e-3`（$\text{mm}\to\text{m}$）并按面积加权映射，因此 `RiverMaterials::mass[itrc][i]`、`levsto[itrc][i]`、`history.out[itrc][i]` 及 `dry_drain[itrc][i]` 内部存储单位均为 **`kmol`**（即 $1000\text{ mol} = [R]\cdot\text{m}^3$）；
  - 河段可见水体蓄量 $V_{\text{vis},i}$（$\text{m}^3$，$1\text{ m}^3 = 1000\text{ L}$），因此液相摩尔浓度即为 `conc = mass / V_vis`（单位 $[\text{kmol m}^{-3}] \equiv [\text{mol L}^{-1}]$），而送入 `colm_core::cdr::erw_river` 化学内核时统一乘以 $1000$ 转为严格 SI **`mol`** 并在回写时除以 $1000$ 转回 `kmol`；
    堤内受保护蓄水池 `levsto[itrc][i]` 按受保护水体体积 `protected` 同法换算，但因为堤内水体无主动河道水流驱动，默认仅做碳酸盐沉淀平衡而不做高速河流 $k_{600}$ 脱气（或按静水湖泊最低气体交换率处理）。
  - **干河段保护**：当 $V_{\text{vis},i} \le V_{\text{dry}}$（`V_DRY_OFF = 1e-6 m^3`）时跳过反应，保持原有干河段残水派送逻辑不动。

---

### 7.2 河道背景水化学模式（对齐 `14605782` `EW_into_river.R`）

由于单一农田 ERW 试验或部分区域配置下，未开全流域自然风化背景时河道初始碱度为 0，`cdr.toml` 提供两种河道水化学模式：

1. **`full_solute`（默认，全流域/配对对照推荐模式）**：
   - 直接以 `CDR_*` 六个溶质池作为河水总离子浓度；配合保持相同化学/BGC 配置的零施岩 `Control` 基线算例做 **ERW − Control** 差分，准确核算净碱度与永久入海移除，避免陆面→河道交接处静态基线相减与单边截零造成的净碱度扭曲。
2. **`perturbation_plus_background`（叠加外部静态背景）**：
   - 每个河段持有一份静态或月气候态背景基准 $(\text{Alk}_{\text{bg},i},\, \text{DIC}_{\text{bg},i},\, \text{Ca}_{\text{bg},i},\, \text{Mg}_{\text{bg},i})$（单位 $\text{mol L}^{-1}$；若未提供外部河水化学图，默认用全球河水典型均值 $\text{Alk}_{\text{bg}}=1.2\times 10^{-3},\, \text{DIC}_{\text{bg}}=1.3\times 10^{-3},\, \text{Ca}_{\text{bg}}=4.5\times 10^{-4},\, \text{Mg}_{\text{bg}}=1.5\times 10^{-4}\text{ mol L}^{-1}$）；
   - 计算平衡与 $\Omega_{\text{calcite}}$ 时，保留 `CDR_*` 相对差分的带符号净碱度增量 $\Delta\text{TA}$ 叠加至背景浓度（不在单溶质层面单独截零）：
     $$\text{TA}_{\text{tot}} = \text{Alk}_{\text{bg}} + \Delta\text{TA}, \quad \text{DIC}_{\text{tot}} = \max(0,\, \text{DIC}_{\text{bg}} + \Delta\text{DIC}), \quad [\text{Ca}^{2+}]_{\text{tot}} = \max(0,\, \text{Ca}_{\text{bg}} + \Delta\text{Ca})$$

**河道水温 $T_{\text{riv},i}$**：优先使用可选外部水温场；默认由 `RiverNetwork::inpmat` 面积加权映射该单元流域上覆陆面气/表层土温并经有界线性回归转换（Mohseni 简化型）：
$$T_{\text{riv},C,i} = \mathrm{clamp}(0.85\,T_{\text{air},C,i} + 1.5,\; 0.5,\; 35.0)$$

---

### 7.3 河面 $\text{CO}_2$ 脱气（Raymond et al., 2012 / Zhang et al., 2025 DRN）

直接读取 [river/network.rs](file:///Users/zhongwangwei/.gemini/antigravity/worktrees/CoLM-Desktop/carbon_cdr_branch/crates/colm-runtime/src/river/network.rs#L151-L181) 中的水力几何字段：

1. **水力参数**：
   - 河道坡度 $S_i$：有下游时取 $S_i = \max\!\big(10^{-5},\; (\text{rivelv}[i] - \text{bedelv\_next}[i]) / \text{rivlen}[i]\big)$；河口（`RIVER_MOUTH`）与内陆洼地（`INLAND_DEPRESSION`）处 `bedelv_next` 为 `spval`，回退至低坡度默认值 $S_{\min} = 10^{-4}$。
   - 水深 $D_i = \text{curves}[i].\text{depth}(V_{\text{vis},i})$（m）；水面面积 $A_{\text{surf},i}$ 在槽内时取 `rivare[i]`，漫滩时取曲线对应的总淹没面积。
   - 流速 $U_i = |Q_i| / (\text{rivwth}[i] \cdot \max(D_i, 0.05))$（$\text{m s}^{-1}$）。
2. **气体交换速率 $k_{\text{CO}_2,i}$（Raymond et al., 2012, Eq. 5）**：
   $$k_{600,i} = \mathrm{clamp}\big(2841\, U_i\, S_i + 2.02,\; 0.5,\; 50.0\big)\ [\text{m d}^{-1}]$$
   $$\mathrm{Sc}_{\text{CO}_2}(T_C) = 1911.1 - 118.11\,T_C + 3.4527\,T_C^2 - 0.04132\,T_C^3$$
   $$k_{\text{CO}_2,i} = \frac{k_{600,i}}{86400}\left(\frac{\mathrm{Sc}_{\text{CO}_2}(T_{\text{riv},C,i})}{600}\right)^{-0.5}\ [\text{m s}^{-1}]$$
3. **指数解析脱气积分与子步再平衡**：
   先由 `carbonate::solve_closed` 求得当前 $[\text{CO}_2^*]_i$。在纯 $\text{CO}_2$ 气液交换中，$\text{TA}$ 严格不变，仅 $\text{DIC}$ 变化：
   $$\Delta n_{\text{degas},i} = 1000\, V_{\text{vis},i}\cdot\big([\text{CO}_2^*]_i - K_H(T_{\text{riv},i})\, p\text{CO}_2^{\text{atm}}\big)\cdot\left(1 - \exp\!\left(-\frac{k_{\text{CO}_2,i}\,A_{\text{surf},i}\,\Delta t}{V_{\text{vis},i}}\right)\right)$$
   - 若 $\Delta n_{\text{degas},i} > 0$（过饱和逸出，最常见于土壤高 $p\text{CO}_2$ 径流汇入上游支流），从 `CDR_DIC` 扣减（不超过当前 `CDR_DIC`）；若河水轻微欠饱和（$\Delta n_{\text{degas},i} < 0$）且允许吸收大气 $\text{CO}_2$，则向 `CDR_DIC` 补充对应碳量（可由配置 `allow_river_ingassing` 控制）。
   - **子步护栏**：当单步 $|\Delta n_{\text{degas},i}| / \max(\text{DIC}_{\text{tot},i}\cdot 1000\,V_{\text{vis},i}, 10^{-12}) > 0.10$ 时，自动拆分为最多 16 个内部子步并在每个子步重算 `carbonate::solve_closed`，以精确捕捉脱气引起的 $\text{HCO}_3^- \to \text{CO}_2^* + \text{CO}_3^{2-}$ 缓冲补充。

---

### 7.4 河道次生 $\text{CaCO}_3$ 沉淀与饱和度监测

1. **饱和度监测（对齐 `EW_into_river.R`）**：每步记录 $\Omega_{\text{calcite},i}$ 及超越不同风险阈值（$\Omega > 1, 5, 10, 15, 20, 25$）的河段水量/时间占比。
2. **动力学 $\text{CaCO}_3$ 沉淀**：当 `enable_river_calcite_precip = true` 且 $\Omega_{\text{calcite},i} > \Omega_{\text{crit}}$（默认成核阈值 $\Omega_{\text{crit}} = 5.0$，可下调至 $1.0$ 做保守上限敏感性实验）：
   $$\Delta n_{\text{precip},i} = k_{\text{riv,cal}}\, A_{\text{surf},i}\,(\Omega_{\text{calcite},i} - \Omega_{\text{crit}})^{n_{\text{cal}}}\,\Delta t$$
   严格钳位：$\Delta n_{\text{precip},i} \le \min(\text{mass}[\text{CDR\_CA}][i],\; \text{mass}[\text{CDR\_DIC}][i])$ 且不使步末 $\Omega_{\text{calcite}}$ 跌破 $\Omega_{\text{crit}}$。沉淀质量同时从 `CDR_CA` 与 `CDR_DIC` 等摩尔扣除（$\text{TA}$ 自动下降 $2\Delta n_{\text{precip}}$），并计入河床次生碳酸盐库 `river_caco3_bed[i]`（$\text{mol C}$）。

---

### 7.5 河口入海 vs. 内陆洼地核算、漫滩回灌与 `full_solute` 对照扣减口径

- **默认 `full_solute` 全量输运与 GLORICH 冷启动赋初值**：在线陆-河全耦合运行时统一默认且仅允许 `background_mode = "full_solute"`（陆面通过 `MaterialSet` 传输全部非负溶质 `[Ca, Mg, NaK, Acid, DIC, Si]`；若启用 `erw.river` 并配置 `perturbation_plus_background`，会在 `parse_cdr_toml`、`cdr-config-set` 及 `colm-rs` 启动期直接报错拒绝，避免与全量径流溶质双重叠加背景碱度）。配置 `erw.river.background_file`（如 GLORICH 网格文件）时，在 `full_solute` 冷启动（`t = 0`）阶段按各单元流域河道蓄量将初始 `TA/DIC/Ca/Mg` 写入河道材料示踪剂池（续跑时保留已恢复的河道材料池）。单算例 `cdr_summary` 报告的是含天然背景的入海总碱度等效碳；配合 `--control <零施岩对照组>` 或 GUI 配对控件相减（Treatment − Control），输出真正的 ERW 入海净负排放增量。
- **终端分流核算**（基于 `RiverNetwork::next[i]`）：
  - `next[i] == RIVER_MOUTH`（`-9`）：出流溶质计入**入海通量** `ocean_export_{ta,dic,ca,mg}_mol`，并按 §4.3 的海洋碳捕集效率折算入海碱度等效碳 $\text{CDR}_{\text{ocean}} = \eta(p\text{CO}_2, S_{\text{oc}}, T_{\text{oc}}) \cdot \text{TA}_{\text{export,ocean}}$。
  - `next[i] == INLAND_DEPRESSION`（`-10`）：单独计入**内陆闭流区终端汇** `inland_sink_*`，不与入海碱度混为一谈。
- **漫滩回灌（[river/flood.rs](file:///Users/zhongwangwei/.gemini/antigravity/worktrees/CoLM-Desktop/carbon_cdr_branch/crates/colm-runtime/src/river/flood.rs)）**：6 个保守示踪剂与现有溶质同构，自动随漫滩水量信用 `flood_material_credit_patch` 返回陆面土壤表层并在下一物理步参与土壤反应与再淋溶，全链路零额外桥接代码。

---

### 7.6 Rust 核心数据结构草案（`colm_core::cdr::erw_river`）

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RiverBackgroundMode {
    PerturbationPlusBackground,
    FullSolute,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RiverCdrConfig {
    pub background_mode: RiverBackgroundMode,
    pub default_bg_alk_mol_l: f64,
    pub default_bg_dic_mol_l: f64,
    pub default_bg_ca_mol_l: f64,
    pub default_bg_mg_mol_l: f64,
    pub enable_degassing: bool,
    pub allow_river_ingassing: bool,
    pub enable_calcite_precip: bool,
    pub omega_crit: f64,              // 默认 5.0
    pub k_calcite_mol_m2_s: f64,
    pub n_calcite: f64,
    pub ocean_salinity_psu: f64,      // 默认 35.0
    pub ocean_temp_c: f64,            // 默认 17.0
}

#[derive(Debug, Clone, PartialEq)]
pub struct RiverCdrState {
    pub river_caco3_bed_mol: Vec<f64>, // [ncell] 河床沉淀 CaCO3
    pub last_ph: Vec<f64>,
    pub last_omega_calcite: Vec<f64>,
    pub degas_cum_mol_c: f64,
    pub precip_cum_mol_c: f64,
    pub ocean_export_ta_cum_molc: f64,
    pub ocean_export_dic_cum_mol: f64,
    pub inland_sink_ta_cum_molc: f64,
    pub inland_sink_dic_cum_mol: f64,
}
```

---

## 8. 配置（`cdr.toml`）、续跑、历史输出、指纹与验证基准

### 8.1 `cdr.toml` 完整配置格式

放在算例目录下、与 `case.nml` 并列：

```toml
[cdr]
enabled = true
pathways = ["erw"]                  # 第一期仅支持 "erw"；后续可扩展 "biochar" 等

[erw.feedstock]
preset = "Blue_Ridge_2_CaCO3"       # 预置玄武岩或自定义 mineral_fractions
# mineral_fractions = { Labradorite = 0.45, Diopside = 0.25, Olivine = 0.15, ... }
# psd_csv = "inputs/basalt_psd.csv" # 可选外部累积粒径分布；缺省用内置 8 组对数分布
p80_um = 100.0
fractal_dim = 0.33                  # 分形粗糙度维度 fd
field_factor = 0.33                 # 野外速率折减因子 f_D

[erw.application]
mode = "annual"                     # "once" | "annual" | "schedule"
rate_t_ha = 40.0                    # 单点默认撒施率 [tonne / ha]
tillage_depth_m = 0.15              # 混土深度（Energy Farm 对标为 0.20）
apply_day_of_year = 120             # 每年撒施日（或 schedule 列表）
# application_map = "inputs/erw_rate.nc" # 可选空间分布场（覆盖标量 rate_t_ha）

[erw.soil]
buffer_mode = "cec_appelo"          # "cec_appelo" | "cec_gaines_thomas" | "beerling_logistic"
appelo_alpha = 3.4                  # Appelo (1994) 变电荷参数（>= 50 退化为恒定电荷）
# soil_ph_map = "inputs/soil_ph.nc" # 可选空间初始 pH
# cec_map = "inputs/soil_cec.nc"    # 可选空间 CEC [cmol_c / kg]
default_soil_ph = 6.0
wetting_mode = "pore_scale"         # "pore_scale" (Anand 2026) | "power_law"
pore_mixing_alpha = 1.0             # 岩粉-孔隙混合参数 (0, 1]（默认 1.0 理想混合）
moisture_exponent = 1.0             # power_law 备用指数 beta_theta
enable_biotic_enhancement = false   # 默认关闭经验 NPP 放大（SMEW 口径）
enable_al_inhibition = false        # SCEPTER 可选 Al 动力学抑制
enable_secondary_amsi = true        # 次生非晶硅沉淀上限
lab_ph_water_ratio = 1.0            # 1:1 浸提模拟实验室 soil_ph_lab [kg water / kg soil]
lab_ph_cacl2_mol_l = 0.0            # 可选 CaCl2 背景盐（如 0.01 M）
enable_crop_organic_acid = false    # carbon2alk 开关
nitrification_acid_stoich = 1.0     # nu_nit in [0, 2]
calcite_fast_eq = false

[erw.bgc_coupling]
enable_n_ph_coupling = true
enable_val_martin_gross_nmin = true
no_frozen_nitrif_denitrif = true
crop_ph_floor = true
denit_ph_cropland_only = true
enable_soc_ph_scaling = true
enable_soc_ca_stabilization = true
soc_ca_alpha_stab = 0.15
p_fert_gain_max = 0.0               # 默认关闭经验磷肥增益

[erw.river]
enabled = true                      # 仅当算例启用 GridRiverLakeFlow 时生效
background_mode = "full_solute"
# river_bg_map = "inputs/river_bg_chem.nc"
enable_degassing = true
allow_river_ingassing = false
enable_calcite_precip = true
omega_crit = 5.0
ocean_salinity_psu = 35.0
ocean_temp_c = 17.0

[erw.output]
write_layered_diagnostics = true
```

---

### 8.2 CLI 拦截与阶段指纹（对齐 `hybrid.toml` 模式）

参照 [fingerprint.rs](file:///Users/zhongwangwei/.gemini/antigravity/worktrees/CoLM-Desktop/carbon_cdr_branch/crates/colm-cli/src/fingerprint.rs#L215-L242) 的 `hybrid.toml` 处理方式：
1. **引擎拦截**：`colm-cli` 检测到算例目录存在 `cdr.toml` 且配置生效时，若用户指定 `--engine fortran`，立即报错退出（禁止静默忽略）；运行 Rust 引擎时传入 `--cdr <path/to/cdr.toml>`。
2. **指纹作用域**：`cdr.toml` 本身文本（显式启用时）及其引用的外部输入（`psd_csv`、`application_map_file`、`soil_ph_file`、`cec_file`、`background_file`、`soilgrids_dir`）均纳入 `colm` 阶段指纹 `inputs.insert("cdr (cdr.toml)", hash)` 与文件清单：$\le 64\text{ MiB}$ 的单文件（及目录瓦片总数 $\le 64$ 时的内部瓦片）计算完整内容 SHA-256，超大栅格文件与大型目录树采用抽样内容与清单指纹；`mksrfdata` 与 `mkinidata` 阶段指纹保持不变，修改岩石配方或撒施计划只需重跑 `colm` 主循环。

---

### 8.3 独立续跑（Restart Sidecar）与历史输出（History）

1. **Restart Sidecar 与检查点一致性绑定**：在续跑目录写入独立 NetCDF 旁车 `<case>_cdr_restart_<stamp>_<block>.nc` 与 `<case>_cdr_restart_gridriver_<stamp>_lc<year>.nc`（`CDR_RESTART_SCHEMA_VERSION = 2`），保存每个 patch 的 `ErwPatchState` 和 `RiverCdrState`，强制绑定有序矿物配比、`psd_radii_m`、`psd_fractions` 以及同一次检查点全流域（全部土壤块 + 河湖 + 历史半窗）共享全局属性 `cdr_checkpoint_id`、单成员身份属性 `cdr_checkpoint_member`（如 `land:<file>` / `river:<file>`）与 `cdr_hist_window_open`。整组检查点（含主陆面/河湖重启、`pft`/`bgc`/`urban`、材料/历史/CDR 旁车及 `_cdr_hist_restart_`）先在 `.cdr-stage-<id>` 暂存目录完整写出并经 `verify_staged_cdr_checkpoint` 校验，再持有目标重启目录普通锁文件 `.cdr-publish.lock`（全平台 Unix 与 Windows 统一锁定 `O_RDWR | O_CREAT`、`0o644` 共享可读模式受 umask 约束的 `.cdr-publish.lock`，同时满足 Linux NFSv3/v4 跨节点服务端锁与新旧版本滚动升级互斥）的跨进程排他锁，采用“非破坏性镜像目录 `.cdr-mirror-<id>` + `.cdr-publish-txn.json` 提交日志（Phase A 仅硬链接/拷贝不删除原文件）→ 旁车优先、主重启随后覆盖发布（Phase B）→ 删除日志与镜像目录”的崩溃安全发布事务。全进程严格遵守“任一时刻至多持有一把目录锁”规则：启动读取通过 `CheckpointReadGuard` 持共享锁读完重启并捕获 `RestartTemplateIdentity`（长度、`modified`、Unix `(dev, ino)`、`cdr_checkpoint_id` 与 `pft`/`bgc`/`urban` 伴随模板指纹）后，在进入模拟循环前即释放启动读锁；写出检查点时 `write_evolved_restart` 内部短暂重取输入目录共享锁并校验 `RestartTemplateIdentity` 未发生跨代替换，把内容拷贝至暂存目录后立即释放输入锁，随后 `publish_staged_checkpoint_dir` 再单独获取输出目录排他锁，从根本上消除交叉写出（`dirA <-> dirB`）及同目录平铺布局中的 AB-BA 互锁。若启动/写出读锁期间发现目录含未完成事务或残余镜像，采用限时退避试抢排他锁（超时即重回 `LOCK_SH` 循环）避免多进程/SPMD 启动死锁，并经写探针确认当前进程对目录具备写权限后方执行非破坏性恢复（经 `.cdr-restore-tmp-*` 逐成员还原并预校验全部备份成员齐全、缺少任一备份成员即报错保留现场，无事务日志时拒绝删除旧版 `.cdr-backup-*`）。当目录仅限只读访问（`0o555`/ACL/异主/只读挂载/只读探针）时，必须已存在可读的 `.cdr-publish.lock`（`mkinidata-rs` 写前先核验目标时间目录无未恢复 `.cdr-publish-txn.*`/`.cdr-backup-*`/`.cdr-mirror-*`/`.cdr-restore-tmp-*` 并在 `LOCK_EX` 下持锁或写入——单进程直接持 `LOCK_EX` 写出，多进程无通信分片先各自写入私有 `.mkinidata-stage-*` 暂存目录（含 `DEF_UnitCatchment_regional` 区域河网），再在短暂 `LOCK_EX` 与脏事务检查通过后原子 `rename` 发布且全程不再在 `LOCK_SH` 下写正式文件，多进程作业须等全部 rank 退出后方可启动 `colm-rs`；`colm-rs` 全部单点及空间检查点无论是否启用 CDR 均统一经暂存目录与 `publish_staged_checkpoint_dir` 在 `LOCK_EX` 下原子发布，且发布器、恢复器与初始化端均以 ASCII 大小写不敏感方式统一拒绝与内部元数据名/前缀冲突的输出或旧文件名），通过 `shared_readonly`（`O_RDONLY` + `LOCK_SH`，支持 Linux NFS 跨节点及只读挂载）获取真实共享锁并经 `verify_clean_readonly_restart_dir` 核验无未完成事务或旧备份后方允许续跑；`CheckpointReadGuard` 始终持有非空内核锁句柄，任意只读目录/只读挂载只要缺失 `.cdr-publish.lock` 或锁文件无权限打开一律显式报错，彻底零无锁豁免路径。纯湖泊无土壤块不写旁车也不要求旁车。恢复时：若材料描述符变更导致液相重新冷启动初始化，严禁混用磁盘已有 CDR 旁车；正常恢复则要求整套主重启、河湖重启、旁车及 `cdr_hist_window_open = 1` 对应的 `_cdr_hist_restart_` 的 `cdr_checkpoint_id`、`cdr_checkpoint_member`（含跨块去重）与配方元数据完全一致，拒绝缺失、残缺或同批次同形状分块互换。未满历史窗口另以 `<case>_cdr_hist_restart_<stamp>.nc` 跨重启保存，并记录 `river_enabled`（若 `snap.riv_steps > 0` 而新运行关闭河道 CDR，在 `restore_window` 显式报错拒绝未闭合窗口中途关闭，避免已发生的河道通量静默丢失）；每条历史记录额外写入真实区间端点 `CDR_WINDOW_START_SECONDS` / `CDR_WINDOW_END_SECONDS` 及静态坐标 `CDR_PATCH_LON` / `CDR_PATCH_LAT` / `CDR_RIVER_X` / `CDR_RIVER_Y`，且在只重跑土壤或只跑单侧模块写已有历史文件时显式将未激活河道/陆面变量槽位回填 `_FillValue`。续跑写入先以临时文件 + `rename` 原子落盘新记录，成功后再按真实 `[start, end]` 区间跨全目录清理重跑覆盖或临时重叠切片；摘要计算端收集全目录记录后要求全部多记录历史（以及混用/单条外历史）必须具备完整 `CDR_WINDOW_START_SECONDS` / `CDR_WINDOW_END_SECONDS`（严禁混用新旧格式，且对 $\ge 2$ 条缺失窗口边界的旧格式历史直接显式报错拒算，防止等长且标签对齐的跨步重叠运行被重复计量；仅单条记录旧文件保持向后兼容），按真实秒级窗口排序并校验防重叠（支持亚分钟/秒级 `TIMESTEP` 历史与日/月/年分组来回切换），输入目录摘要穿透符号链接校验真实目标内容（含环路与坏链检查），并逐时间步以定长 SHA-256 摘要校验全部 16 项指标的网格/层有效掩码（不在内存保留全时段布尔矩阵），拒绝重叠区间、站点/网格坐标或配置/输入元数据不一致以及有效掩码不同的 Treatment−Control 配对核算；克隆 `runs/<op>` 对照快照时仅采用冻结快照本身（不回退读取运行后可能已被修改的 `source_case/.colm-desktop.json`）。新建变量时对历史已有记录行显式回填 `_FillValue`。
2. **History 输出变量**：在现有历史输出文件或伴随 NetCDF 中新增以下诊断变量（含真实窗口累计秒数 `CDR_INTERVAL_SECONDS` 与累计施岩量 `CDR_APPLIED_ROCK_CUM`）：

| 类别 | 变量名 | 单位 | 物理含义 |
|---|---|---|---|
| 陆面剖面 | `CDR_SOIL_PH_PW` | `-` | 10 层原位孔隙水动态 $\text{pH}_{pw}$（驱动动力学与 BGC） |
| 陆面剖面 | `CDR_SOIL_PH_LAB` | `-` | 10 层 *in silico* 1:1 浸提实验室口径 $\text{pH}_s$（对齐观测土样） |
| 陆面剖面 | `CDR_SOIL_PCO2` | `atm` | 10 层土壤孔隙气 $p\text{CO}_2$ |
| 陆面剖面 | `CDR_ROCK_MASS` | `kg m-2` | 窗口末瞬时未溶解岩石残余总质量（各层/整柱） |
| 陆面储量 | `CDR_APPLIED_ROCK_CUM` | `kg m-2` | 窗口末累计施岩总量 |
| 陆面通量 | `CDR_DISS_RATE` | `kg m-2 s-1` | 岩石溶解总速率 |
| 陆面储量 | `CDR_SOIL_SIC` / `CDR_SOIL_AMSI` | `mol C m-2` / `mol Si m-2` | 土壤次生碳酸盐 $\text{CaCO}_3$ 与非晶硅累计储量 |
| 陆面通量 | `CDR_NET_SOIL_CO2` | `mol C m-2 s-1` | 土壤净无机 $\text{CO}_2$ 吸收速率 |
| 陆面淋溶 | `CDR_LEACH_TA` / `CDR_LEACH_DIC` | `mol_c m-2 s-1` / `mol C m-2 s-1` | 经地表/地下径流进入河网的碱度与 DIC |
| BGC 协同 | `CDR_NOX_FLUX` / `CDR_NH3_FRAC` | `g N m-2 s-1` / `-` | $\text{NO}_x$ 排放与表层游离氨风险 |
| 河湖单元 | `CDR_RIV_PH` / `CDR_RIV_OMEGA_CAL` | `-` | 河段实时 $\text{pH}$ 与方解石饱和指数 |
| 河湖通量 | `CDR_RIV_DEGAS_CO2` / `CDR_RIV_CACO3_PRECIP` | `mol C s-1` | 河面 $\text{CO}_2$ 脱气损失与 $\text{CaCO}_3$ 沉淀损失 |
| 流域出口 | `CDR_OCEAN_EXPORT_TA` / `CDR_OCEAN_NET_CDR` | `mol_c` / `mol C` | 入海净碱度通量与 $\eta$ 折算永久海洋 CDR |

---

### 8.4 四重黄金验证基准

充分利用已下载的 Beerling 四套归档（`12806314`、`10940280`、`8111541`、`14605782`）、[Beerling2025Nature](file:///Users/zhongwangwei/Desktop/Github/CoLM-Desktop/Beerling2025Nature) 数据集以及 SMEW / SCEPTER 参考实现建立四级验证门禁：

| 验证层级 | 对标数据 / 参考实现 | 验收标准 |
|---|---|---|
| **1. 数值核与机理单测** | `carbonate` vs. R `seacarb::carb(flag=15)`；`fd15.m` 解析颗粒测试；SMEW `_wet_f_Anand` 与 SCEPTER Appelo CEC / 实验室 pH 对标；CoLM 回归 | 封闭/开放碳酸盐求解 $|\Delta\mathrm{pH}| < 10^{-6}$；单颗粒收缩复现 `76.42361%` 解析质量损失（误差 $< 0.01\%$）；Campbell 解析 `pore_scale` 湿润曲线与 SMEW 一致且在非饱和下满足 $f_{\text{wet}}(s) \le s$；`cec_appelo` 再现变电荷 pH 依赖缓冲，$1:1$ 水浸 $\mathrm{pH}_{\text{lab}} - \mathrm{pH}_{pw} \approx +0.3\text{–}+0.8$、$0.01\text{ M CaCl}_2$ 较水浸偏低 $\approx 0.5$；全步矿物/阳离子/碳/氮/水收支残差 $< 10^{-10}$；未启用 `cdr.toml` 时原有全部回归测试逐位一致。 |
| **2. Energy Farm 4 年田间对标** | Zenodo `12806314`（伊利诺伊玉米田，50 t/ha/yr、0–20 cm 混土、`capture.m` 0–10 cm 与 10–30 cm pH 实测） | 在 `beerling_logistic` 与默认 `cec_appelo` 模式下，4 年期表层与深层 `soil_ph_lab` 上升幅度、钙淋溶滞后曲线与实测趋势及 `fd15.m` 输出吻合。 |
| **3. CLM5 氮循环与 $\text{N}_2\text{O}$ 对标** | Zenodo `8111541` + `Beerling2025Nature/soilnitrogenfluxes_data_CLM5.zip` | 单点与区域农田测试中，pH 抬升引起 `n2_n2o_ratio_denit_vr` 上升、土壤 $\text{N}_2\text{O}$ 通量显著下降（对齐 `SOIL_N2O_CROP` 参考分布），且 `NBalanceCheck` 零误差。 |
| **4. 河道化学与全流域闭环** | Zenodo `14605782` `EW_into_river.R` + Zhang et al. (2025, *ERL*) DRN | 混合后河段 $\Omega_{\text{calcite}}$ 与 `seacarb` 一致；开启脱气与沉淀后，全流域 `陆面淋溶 == 河网存量增量 + 脱气 + CaCO3 沉淀 + 内陆汇 + 入海出口` 精确闭合，河道损失比例落在文献合理区间（典型 5%–15%）。 |

---

## 9. 分阶段实施路线（P0–P4）

| 阶段 | 范围与交付物 | 完成判据（Exit Criteria） |
|---|---|---|
| **P0** | `colm-core::cdr::{config, carbonate, erw_soil}` 纯物理化学核 + 16 矿物及次生 `amsi/gb` 参数 + SMEW `pore_scale` 润湿 + SCEPTER Appelo 变电荷 CEC 与双口径 pH 单元测试 | `carbonate` 与 `seacarb` 参考值对齐；PSD 收缩球解析测试通过；`pore_scale` 润湿与 `cec_appelo`（含 `soil_ph_pw`/`soil_ph_lab`）单测通过；单层/多层土壤反应质量与电荷守恒误差 $< 10^{-10}$。 |
| **P1** | `colm-runtime::cdr` 陆面接入、`material` 6 溶质自动注册、`advance_patch` 挂接、单点能量农场算例对标 | 单点关闭 CDR 逐位回归 100% 通过；Energy Farm 4 年算例跑通并闭合整柱收支。 |
| **P2** | `BgcStep::cdr` 零侵入插槽、`bgc_nitrif.rs` 与 `bgc_decomp.rs` 双向耦合 + CLM5 $\text{N}_2\text{O}$ 与 C-ROCK 敏感性测试 | `NBalanceCheck` / `CBalanceCheck` 零误差；关闭 CDR 时现有 BGC 逐位测试 100% 不变；pH–$\text{N}_2\text{O}$ 与 SOC 分解双因子响应可独立归因。 |
| **P3** | `colm-core::cdr::erw_river` + `river/material.rs` 河道脱气、$\text{CaCO}_3$ 沉淀与入海/内陆终端核算 | 区域流域算例跑通，河道水量与溶质守恒、漫滩回灌一致、$\Omega_{\text{calcite}}$ 诊断对齐 `EW_into_river.R`。 |
| **P4** | `cdr_restart_*.nc` 续跑 sidecar、History 输出变量、`colm-cli` `--engine fortran` 拦截与 `fingerprint.rs` 集成 | 断点续跑前后逐位一致；改 `cdr.toml` 仅重跑 `colm` 阶段；文档与 `docs/implementation-verification.md` 实测记录补齐。 |
