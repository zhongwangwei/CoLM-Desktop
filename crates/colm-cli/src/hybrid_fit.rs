//! `hybrid-fit`：两步训练的第二步（docs/design-hybrid.md 第 13 节）。
//!
//! 第一步是各站独立的参数调优 Study（每个 Study 一个或几个站点，率定 `DEF_PFT_*(k)` 或 `DEF_LC_*`）。
//! 这里读每个 Study 的最优成员，在它的基础算例上抓取逐行特征（`colm-rs` 空跑加 tap，行与运行时
//! 网络作用的行相同），按行的分类（PFT 或地类）对上率定值，拼成“特征 → 参数”样本，拟合网络。
//! 有两个以上 Study 时再做留一站交叉验证：每次留出一个 Study 的全部行，用其余的拟合、预测它。
//!
//! **特征必须与率定读同一份输入。** 率定跑的是 Study 创建时冻结的算例（`model-inputs.json` 指向的
//! materialized 副本），而本模块原来用 `study_case_root` 回到原项目目录取 tap：原项目算例在建 Study
//! 之后被改过，就会拿新数据的特征配旧参数标签，而且报告里无从发现。现在每个 Study 都走
//! `study::model::base_case`（与率定同一个解析器），并用 `verified_inputs` 的全内容身份证明冻结副本没变
//! （逐文件 sha256 覆盖配置、站点/重启数据和 `hybrid_climate/`，而 tap 的输入恰好只有重启常数与
//! `hybrid_climate/`；强迫字节按仓库策略不进身份，tap 也不读）。报告同时记下逐站 `data_sha256`、观测 sha256、
//! spec 哈希、冻结模型修订与特征提取程序，多研究混用时这些身份还可以互相核对。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{bail, ensure, Context, Result};
use colm_hybrid::fit::{Dataset, FitOptions, Fitted};
use colm_hybrid::{Matrix, OutputSpec};

use super::study::model::StudyInputIdentity;
use super::study::spec::{HybridStudySpec, Manifest, MemberPlan, ParameterScopeKind, StudyKind};
use super::{
    rust_model_crop_arguments, rust_model_executable, rust_model_land_cover, Kernel, Opts,
};

/// 一行样本：来自哪个 Study（交叉验证按它分组）、特征、目标、权重。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Row {
    pub group: usize,
    pub features: Vec<f64>,
    pub targets: Vec<f64>,
    pub weight: f64,
}

/// tap CSV 的一行：分类与各列的值。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct TapRow {
    pub class: i64,
    pub values: BTreeMap<String, f64>,
}

pub(crate) fn parse_tap(text: &str) -> Result<Vec<TapRow>> {
    let mut lines = text.lines().filter(|line| !line.trim().is_empty());
    let header: Vec<&str> = lines
        .next()
        .context("the tap file is empty")?
        .split(',')
        .collect();
    let class = header
        .iter()
        .position(|name| *name == "class")
        .context("the tap file has no class column")?;
    lines
        .map(|line| {
            let cells: Vec<&str> = line.split(',').collect();
            ensure!(
                cells.len() == header.len(),
                "tap row has {} cells, header {}",
                cells.len(),
                header.len()
            );
            let mut values = BTreeMap::new();
            for (name, cell) in header.iter().zip(&cells) {
                if !cell.is_empty() && !["patch", "pft", "class"].contains(name) {
                    values.insert((*name).to_owned(), cell.parse::<f64>()?);
                }
            }
            Ok(TapRow {
                class: cells[class].parse()?,
                values,
            })
        })
        .collect()
}

/// 一行的目标：每个输出在最优成员里对应的率定值。`pft` 插槽的键是 `DEF_PFT_X(k+1)`（`k` 为 PFT 类，
/// 见 `ParameterSpec::member_key`）；`land_class` 插槽是不带下标的 `DEF_LC_X`，只用于与它的地类相同
/// 的行。缺任一个输出就返回 `None`（这一行没有率定值，不进样本）。相对输出的目标是率定值除以
/// tap 里这一行的有效查表值（`physics:<名字>` 列）。
pub(crate) fn row_targets(
    network: &HybridStudySpec,
    parameters: &BTreeMap<String, f64>,
    land_classes: &BTreeMap<String, i64>,
    row: &TapRow,
) -> Option<Vec<f64>> {
    let class = row.class;
    network
        .outputs
        .iter()
        .map(|output| {
            let value = absolute_target(network, output, parameters, land_classes, class)?;
            if output.relative {
                let base = *row.values.get(&format!("physics:{}", output.name))?;
                if base != 0.0 {
                    Some(value / base)
                } else {
                    None
                }
            } else {
                Some(value)
            }
        })
        .collect()
}

/// 率定出的绝对值：`pft` 插槽取 `DEF_PFT_X(k+1)`，`land_class` 插槽取 `DEF_LC_X`（限所属地类）。
fn absolute_target(
    network: &HybridStudySpec,
    output: &crate::study::spec::HybridOutputSpec,
    parameters: &BTreeMap<String, f64>,
    land_classes: &BTreeMap<String, i64>,
    class: i64,
) -> Option<f64> {
    if network.slot == "pft" {
        return parameters
            .get(&format!("{}({})", output.name, class + 1))
            .copied();
    }
    let value = parameters.get(&output.name).copied()?;
    land_classes
        .get(&output.name)
        .is_none_or(|&scoped| scoped == class)
        .then_some(value)
}

fn options(opts: &Opts, network: &HybridStudySpec) -> Result<FitOptions> {
    let defaults = FitOptions::default();
    let parsed = FitOptions {
        hidden: network.hidden.clone(),
        activation: network.activation,
        epochs: opts
            .get("--epochs")
            .map(|s| s.parse())
            .transpose()
            .context("invalid --epochs")?
            .unwrap_or(defaults.epochs),
        learning_rate: opts
            .get("--learning-rate")
            .map(|s| s.parse())
            .transpose()
            .context("invalid --learning-rate")?
            .unwrap_or(defaults.learning_rate),
        ridge: opts
            .get("--ridge")
            .map(|s| s.parse())
            .transpose()
            .context("invalid --ridge")?
            .unwrap_or(defaults.ridge),
        seed: opts
            .get("--seed")
            .map(|s| s.parse())
            .transpose()
            .context("invalid --seed")?
            .unwrap_or(defaults.seed),
    };
    ensure!(parsed.epochs > 0, "--epochs must be positive");
    ensure!(
        parsed.learning_rate.is_finite() && parsed.learning_rate > 0.,
        "--learning-rate must be finite and positive"
    );
    ensure!(
        parsed.ridge.is_finite() && parsed.ridge >= 0.,
        "--ridge must be finite and nonnegative"
    );
    Ok(parsed)
}

pub(crate) fn output_specs(network: &HybridStudySpec) -> Vec<OutputSpec> {
    network
        .outputs
        .iter()
        .map(|output| OutputSpec {
            name: output.name.clone(),
            range: Some(output.range),
            transform: output.transform,
            relative: output.relative,
        })
        .collect()
}

fn dataset(rows: &[&Row]) -> Result<Dataset> {
    let f = rows.first().map_or(0, |row| row.features.len());
    let o = rows.first().map_or(0, |row| row.targets.len());
    Ok(Dataset {
        features: Matrix::new(
            rows.len(),
            f,
            rows.iter().flat_map(|row| row.features.clone()).collect(),
        )?,
        targets: Matrix::new(
            rows.len(),
            o,
            rows.iter().flat_map(|row| row.targets.clone()).collect(),
        )?,
        weights: rows.iter().map(|row| row.weight).collect(),
    })
}

/// 各输出的（加权）均方根误差。
fn rmse(fitted: &Fitted, outputs: &[OutputSpec], rows: &[&Row]) -> Result<Vec<f64>> {
    let data = dataset(rows)?;
    let predicted = colm_hybrid::fit::predict(fitted, outputs, &data.features)?;
    let total: f64 = data.weights.iter().sum();
    Ok((0..outputs.len())
        .map(|out| {
            ((0..data.features.rows)
                .map(|row| {
                    data.weights[row]
                        * (predicted.row(row)[out] - data.targets.row(row)[out]).powi(2)
                })
                .sum::<f64>()
                / total)
                .sqrt()
        })
        .collect())
}

/// 拟合与交叉验证的结果。
pub(crate) struct FitOutcome {
    pub fitted: Fitted,
    /// 训练行上各输出的均方根误差。
    pub train: Vec<f64>,
    /// 每个分组留出时网络的误差（不做交叉验证时为 `None`）。
    pub held_out: Vec<Option<Vec<f64>>>,
    /// 同样留出时，“用其余分组目标的加权均值”这个最简单基准的误差。
    pub baseline: Vec<Option<Vec<f64>>>,
    /// 全部留出行合起来的均方根误差（网络、基准）；不做交叉验证时为 `None`。
    pub pooled: Option<(Vec<f64>, Vec<f64>)>,
}

impl FitOutcome {
    /// 交叉验证门槛：每个输出上网络的留一组误差都要低于均值基准。不做交叉验证时无法判断。
    pub fn passes_gate(&self) -> Option<bool> {
        self.pooled
            .as_ref()
            .map(|(network, baseline)| network.iter().zip(baseline).all(|(n, b)| n < b))
    }
}

/// 各行各输出的加权平方误差之和与权重之和（合并各分组时用）。
fn squared_errors(predicted: &Matrix, rows: &[&Row]) -> (Vec<f64>, f64) {
    let mut sums = vec![0.0; predicted.cols];
    for (index, row) in rows.iter().enumerate() {
        for (out, sum) in sums.iter_mut().enumerate() {
            *sum += row.weight * (predicted.row(index)[out] - row.targets[out]).powi(2);
        }
    }
    (sums, rows.iter().map(|row| row.weight).sum())
}

fn rmse_from(sums: &[f64], weight: f64) -> Vec<f64> {
    sums.iter().map(|sum| (sum / weight).sqrt()).collect()
}

/// 拟合全部行，并在两个以上分组时做留一组交叉验证（同时算均值基准）。
pub(crate) fn fit_rows(
    rows: &[Row],
    outputs: &[OutputSpec],
    options: &FitOptions,
    groups: usize,
) -> Result<FitOutcome> {
    let all: Vec<&Row> = rows.iter().collect();
    let fitted = colm_hybrid::fit::fit(&dataset(&all)?, outputs, options)?;
    let train = rmse(&fitted, outputs, &all)?;
    let o = outputs.len();
    let (mut held_out, mut baseline) = (Vec::new(), Vec::new());
    let (mut net_sum, mut base_sum, mut weight) = (vec![0.0; o], vec![0.0; o], 0.0);
    for group in 0..groups {
        let (test, rest): (Vec<&Row>, Vec<&Row>) = all.iter().partition(|row| row.group == group);
        if groups < 2 || test.is_empty() || rest.is_empty() {
            held_out.push(None);
            baseline.push(None);
            continue;
        }
        let model = colm_hybrid::fit::fit(&dataset(&rest)?, outputs, options)?;
        let predicted = colm_hybrid::fit::predict(&model, outputs, &dataset(&test)?.features)?;
        let (sums, w) = squared_errors(&predicted, &test);
        held_out.push(Some(rmse_from(&sums, w)));
        let rest_weight: f64 = rest.iter().map(|row| row.weight).sum();
        let mean: Vec<f64> = (0..o)
            .map(|out| {
                rest.iter()
                    .map(|row| row.weight * row.targets[out])
                    .sum::<f64>()
                    / rest_weight
            })
            .collect();
        let constant = Matrix::new(test.len(), o, mean.repeat(test.len()))?;
        let (base, _) = squared_errors(&constant, &test);
        baseline.push(Some(rmse_from(&base, w)));
        for out in 0..o {
            net_sum[out] += sums[out];
            base_sum[out] += base[out];
        }
        weight += w;
    }
    let pooled =
        (weight > 0.0).then(|| (rmse_from(&net_sum, weight), rmse_from(&base_sum, weight)));
    Ok(FitOutcome {
        fitted,
        train,
        held_out,
        baseline,
        pooled,
    })
}

/// 在算例上空跑加 tap，返回 CSV 文本。`executable` 由调用方给出并写进报告：
/// 执行的和上报的必须是同一份程序，不能靠两次定位恰好指向同一个文件。
fn tap(
    executable: &Path,
    case: &Path,
    spec: &Path,
    kernel: &Kernel,
    scratch: &Path,
) -> Result<String> {
    let out = scratch.join("tap.csv");
    let _ = std::fs::remove_file(&out);
    let output = std::process::Command::new(executable)
        .current_dir(case)
        .arg(case.join("case.nml"))
        .args([
            "--land-cover",
            rust_model_land_cover(kernel)?,
            "--case-outputs",
        ])
        .args(["--hybrid-dry-run", "--hybrid"])
        .arg(spec)
        .arg("--hybrid-tap")
        .arg(&out)
        .args(rust_model_crop_arguments(kernel, false))
        .output()
        .with_context(|| format!("cannot start {}", executable.display()))?;
    if !output.status.success() {
        bail!(
            "cannot read the features of {}:\n{}",
            case.display(),
            String::from_utf8_lossy(&output.stderr).trim_end()
        );
    }
    std::fs::read_to_string(&out).with_context(|| format!("cannot read {}", out.display()))
}

/// 只声明特征与输出的插槽配置（tap 用）。
fn spec_toml(network: &HybridStudySpec) -> String {
    use crate::hybrid_cmd::toml_string;
    let mut text = format!(
        "[[slot]]\nname = {}\nkind = \"param\"\nfeatures = [{}]\noutputs = [\n",
        toml_string(&network.slot),
        network
            .features
            .iter()
            .map(|f| toml_string(f))
            .collect::<Vec<_>>()
            .join(", ")
    );
    for output in &network.outputs {
        text += &format!(
            "  {{ name = {}, range = [{:?}, {:?}] }},\n",
            toml_string(&output.name),
            output.range[0],
            output.range[1]
        );
    }
    text + "]\n"
}

/// 特征提取程序的身份：tap 用的 `colm-rs` 路径与内容 sha256。
///
/// 报告只记“这一次拟合实际执行了什么”。多研究时行全由同一个程序抽出，所以没有逐研究的
/// 提取程序；每个研究自己固定版本里的 `colm-rs` 另记在 `frozen_feature_program`，
/// 供复核者比较“率定用的物理”与“提特征用的物理”。两者在 [`check_compatibility`] 里按内容
/// sha256 逐一比较：字节不同只能证明“不是同一个构建”，证明不了物理变了（同一份源码的两次
/// 构建字节就不同），所以只发 warning 由使用者确认，不拒绝拟合。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub(crate) struct FeatureProgram {
    pub path: String,
    /// 读不到文件时为 None，报告里是 `null`，不填一个假 hash。
    pub sha256: Option<String>,
}

impl FeatureProgram {
    fn of(path: &Path) -> Self {
        Self {
            path: path.display().to_string(),
            // 流式哈希：colm-rs 是几十上百 MB 的可执行文件，整份读进内存只为算 hash 不划算。
            sha256: crate::fingerprint::sha256_file(path).ok(),
        }
    }

    /// 当前 colm-cli 同级的 `colm-rs`（tap 真正执行的那份）。
    fn current() -> Result<Self> {
        Ok(Self::of(&rust_model_executable()?))
    }
}

/// 特征定义的 sha256：`--network` 规格按值规范化后的字节。
///
/// 不能直接哈希 JSON 原文：键序、空白、省略的默认值不同也会是同一个定义。用 serde 按
/// `HybridStudySpec` 的字段顺序序列化，报告才能判断“这次拟合/两个研究的特征与输出是不是同一套”。
/// 整个规格（含 hidden/activation/range）都进 hash：它们决定标签怎么被网络解释，不只 tap 的列。
fn feature_definition_sha256(network: &HybridStudySpec) -> Result<String> {
    Ok(colm_kernel::sha256_hex(&serde_json::to_vec(network)?))
}

/// 一个 Study 进入抽行前的冻结身份。
#[derive(Debug)]
struct PreparedStudy {
    dir: PathBuf,
    manifest: Manifest,
    /// 创建时冻结输入的根：`model-inputs.json` 记的 materialized 根；老研究没有该文件时
    /// 是 `base_case` 的兜底（原项目根），其内容仍由 `verified_inputs` 保证与创建时一致。
    base_root: PathBuf,
    /// 原项目根。只写进报告供追溯，说明这台机器上哪份项目算例是研究的来源；
    /// 取特征不读它（那正是 P1-6 的漏洞）。与 `base_root` 不同即特征来自冻结副本。
    /// 不是 `<项目>/.colm/studies/<id>` 布局时（例如导入的研究）为空，不影响取特征。
    source_project_root: Option<PathBuf>,
    /// `verified_inputs` 证明未变的实际身份：逐站 `data_sha256`、观测文件 sha256。
    identity: StudyInputIdentity,
    /// 研究固定的模型版本；官方版、或旧研究没有（报告标 legacy，不报错）。
    pin: Option<super::study_version::Pinned>,
    /// 研究固定版本目录里的 `colm-rs`（能定位到才记）：率定与取特征是否同一版程序的证据。
    frozen_feature_program: Option<FeatureProgram>,
}

/// 把 Study 的输入身份校验完、固定下来。之后取行只读 `base_case`，不再看原项目目录。
fn prepare_study(study_dir: &Path) -> Result<PreparedStudy> {
    let dir = study_dir
        .canonicalize()
        .with_context(|| format!("cannot find Study {}", study_dir.display()))?;
    let manifest = crate::study::engine::status(&dir)?;
    ensure!(
        manifest.spec.kind == StudyKind::Tuning,
        "Study {} is not a parameter-tuning Study; the two-step fit takes the first-step tuning Studies",
        dir.display()
    );
    ensure!(
        manifest.spec.hybrid.is_none(),
        "Study {} trains its own hybrid network; a two-step first step must calibrate physical parameters",
        dir.display()
    );
    // 冻结规格/样本/指纹不变：成员参数与报告引用的规格哈希都靠它。
    crate::study::engine::verify_frozen_inputs(&manifest)
        .with_context(|| format!("Study {} failed its frozen-input check", dir.display()))?;
    ensure!(
        dir.join(crate::study::model::IDENTITY_FILE).is_file(),
        "Study {} has no full-content input identity captured at creation (an older colm-cli wrote it); \
         the fit cannot prove its tap features still match the inputs its parameters were calibrated on - \
         recreate the Study with the current colm-cli",
        dir.display()
    );
    // 全内容身份：配置与数据文件逐文件 sha256（`sha256-nonforcing-v1`）。研究自身指纹只按
    // namelist 设置比对（`forcing_content_policy=excluded-v1`），发现不了被改过或拷坏的
    // 站点/重启/`hybrid_climate/` 数据，那正是 P1-6 的漏洞：新数据的特征配旧参数标签。
    // 强迫字节也不在这份身份里，但 tap 只用重启常数与 `hybrid_climate/`，两者都已入账。
    let identity = crate::study::model::verified_inputs(&manifest)
        .with_context(|| format!("Study {} input identity check failed", dir.display()))?;

    let mut base_roots = BTreeSet::new();
    for site in &manifest.spec.base_cases {
        let case = crate::study::model::base_case(&manifest, site)?;
        base_roots.insert(
            case.parent()
                .with_context(|| {
                    format!("Study {} base case {site} has no directory", dir.display())
                })?
                .to_path_buf(),
        );
    }
    ensure!(
        base_roots.len() == 1,
        "Study {} resolves its base cases under {} different input roots; the fit needs one frozen input root",
        dir.display(),
        base_roots.len()
    );
    let base_root = base_roots
        .into_iter()
        .next()
        .context("Study has no base cases")?;
    // 老研究没有 `model-inputs.json` 时 `base_case` 的兜底就是原项目根，两者相同；
    // 冻结过的研究两者不同，报告里并排列出，复核者一眼能看出特征不是从原项目目录读的。
    // 布局不是 `<项目>/.colm/studies/<id>` 的研究没有可报的原项目根，留空即可。
    let source_project_root = crate::study::runner::study_case_root(&manifest).ok();

    let pin = super::study_version::pinned(&dir)?;
    let frozen_feature_program = pin.as_ref().and_then(frozen_feature_program);
    // 当前 colm-rs 的 hash 与这个研究的固定程序在 check_compatibility 里逐研究比较（只发
    // warning）：同一份源码的两次构建字节就不同，直接拒绝会把“重编过”当成“物理变了”，
    // 但对使用者仍值得知道“率定时用的程序”和“这次提特征的程序”不是同一份。
    Ok(PreparedStudy {
        dir,
        manifest,
        base_root,
        source_project_root,
        identity,
        pin,
        frozen_feature_program,
    })
}

/// 研究固定版本里的 `colm-rs`：`Pinned::cli` 是同一快照/缓存目录里的 `colm-cli`，程序按同级目录找。
fn frozen_feature_program(pin: &super::study_version::Pinned) -> Option<FeatureProgram> {
    let name = if cfg!(windows) {
        "colm-rs.exe"
    } else {
        "colm-rs"
    };
    let path = pin.cli.parent()?.join(name);
    path.is_file().then(|| FeatureProgram::of(&path))
}

/// 抽行前的兼容性检查，返回要写进报告与 stderr 的警告。
///
/// 硬拒绝的只有会让样本本身错掉的两件事：冻结输入无法证明（在 [`prepare_study`] 里）、
/// 以及研究率定的参数种类与本次网络插槽对不上（网络是 `pft` 却只率定了整算例系数）：
/// 分类键永远匹配不上，所有行会被静默丢掉。Study 自己训练网络属于同类问题，也在
/// [`prepare_study`] 里拒绝。
///
/// 其余不一致只影响“这条样本是在哪版物理上率定/提特征的”，不改变已经抽出的行。两步法允许
/// 在更新后的物理上重拟合（这正是改模型后再训练的用法），所以逐条写成 warning 进报告，
/// 由结果页和使用者判断，不在这里替他们拒绝。
///
/// 两条来源都要比较：研究之间（冻结修订、冻结程序是否一致），以及本次实际执行的
/// `program` 与每个研究的冻结程序。后者对**单研究**尤其重要（#12）：只比较研究之间时，
/// 一个研究永远没有“不一致”可报，“率定用的程序”和“这次提特征的程序”不同在界面上完全
/// 不可见。比较只按内容 sha256、不比路径：冻结程序是研究里的快照副本，路径与本次不同是
/// 常态；任一边没有 sha256（旧研究没有冻结程序，或程序文件读不出内容）就不下结论。
fn check_compatibility(
    studies: &[PreparedStudy],
    network: &HybridStudySpec,
    program: &FeatureProgram,
) -> Result<Vec<String>> {
    let mut warnings = Vec::new();
    let mut program_differences = Vec::new();
    let mut revision_labels = Vec::new();
    let mut revisions: BTreeSet<Option<(String, u64)>> = BTreeSet::new();
    let mut program_labels = Vec::new();
    let mut programs: BTreeSet<Option<(String, String)>> = BTreeSet::new();
    for study in studies {
        let has_scope = |kind: ParameterScopeKind| {
            study.manifest.spec.parameters.iter().any(|parameter| {
                parameter
                    .scope_instance
                    .as_ref()
                    .is_some_and(|scope| scope.kind == kind)
            })
        };
        match network.slot.as_str() {
            "pft"
                if !has_scope(ParameterScopeKind::PftType)
                    && !has_scope(ParameterScopeKind::PcPftComponent) =>
            {
                bail!(
                    "Study {} tunes no PFT-scoped parameter, but the network uses the pft slot; its rows would have no calibrated target",
                    study.dir.display()
                )
            }
            "land_class" if !has_scope(ParameterScopeKind::LandCoverClass) => bail!(
                "Study {} tunes no land-cover-scoped parameter, but the network uses the land_class slot; its rows would have no calibrated target",
                study.dir.display()
            ),
            _ => {}
        }
        let revision = study
            .pin
            .as_ref()
            .and_then(|pin| pin.model_revision.as_ref());
        revisions.insert(
            revision.map(|revision| (revision.version.id.clone(), revision.version.revision)),
        );
        revision_labels.push(match revision {
            Some(revision) => format!(
                "{}: {}#{}",
                study.dir.display(),
                revision.version.id,
                revision.version.revision
            ),
            None => format!("{}: legacy (no frozen model revision)", study.dir.display()),
        });
        programs.insert(study.frozen_feature_program.as_ref().map(|program| {
            (
                program.path.clone(),
                program.sha256.clone().unwrap_or_default(),
            )
        }));
        program_labels.push(match &study.frozen_feature_program {
            Some(program) => format!("{}: {}", study.dir.display(), program.path),
            None => format!("{}: unknown (no frozen colm-rs)", study.dir.display()),
        });
        if let Some(frozen) = &study.frozen_feature_program {
            if let (Some(frozen_sha), Some(current_sha)) = (&frozen.sha256, &program.sha256) {
                if frozen_sha != current_sha {
                    // 冻结修订也写进来：同一个研究目录在不同修订下可能都存过 colm-rs，
                    // 只给 hash 复核者无法判断当时跑的是哪一版物理。
                    let revision = revision.map_or_else(String::new, |revision| {
                        format!(
                            "; frozen model revision {}#{}",
                            revision.version.id, revision.version.revision
                        )
                    });
                    program_differences.push(format!(
                        "the fit extracts features with a different colm-rs than Study {} was calibrated with \
                         (frozen {} sha256 {}; extracting {} sha256 {}{revision}); \
                         a rebuild of the same source also changes the bytes, so confirm this is intended",
                        study.dir.display(),
                        frozen.path,
                        short_sha(frozen_sha),
                        program.path,
                        short_sha(current_sha),
                    ));
                }
            }
        }
    }
    if studies.len() > 1 && revisions.len() > 1 {
        warnings.push(format!(
            "the Studies come from different frozen model revisions ({}); the fit combines their calibrated parameters as they are",
            revision_labels.join("; ")
        ));
    }
    if studies.len() > 1 && programs.len() > 1 {
        warnings.push(format!(
            "the Studies do not all have the same frozen colm-rs ({}); the rows are all extracted by the fit's own program, recorded as feature_program",
            program_labels.join("; ")
        ));
    }
    // 本次程序与每个研究冻结程序的差异放在最后：它适用于任何研究数量，而上面两条只在
    // 多研究时才有意义，保持这个顺序让报告里的既有 warning 位置不变。
    warnings.extend(program_differences);
    Ok(warnings)
}

/// warning 里的 hash 只留前 12 位：报告里已有完整 sha256，提示里太长反而读不出来。
fn short_sha(sha: &str) -> &str {
    sha.get(..12).unwrap_or(sha)
}

fn resolve_study_member(study: &PreparedStudy) -> Result<MemberPlan> {
    crate::study::runner::resolve_apply_member(&study.dir, &study.manifest, "best")
}

/// 抽一个 Study 全部站点的行，并给每个站点写一条 `sources` 身份记录。
///
/// `tap_case` 是实际执行 tap 的闭包：生产路径是 `colm-rs` 空跑，测试里换成读算例目录里
/// 标记值的假程序，两边检查的都是“传进去的是哪个算例目录”。
// 平铺参数是刻意的：拆成上下文结构体会让“这一行来自哪个 study/member/program”在调用处
// 更难读，测试也得多搭一层结构体；这里 9 个参数都是直接数据。
#[allow(clippy::too_many_arguments)]
fn collect_study_rows(
    group: usize,
    study: &PreparedStudy,
    member: &MemberPlan,
    network: &HybridStudySpec,
    weight_column: Option<&str>,
    program: &FeatureProgram,
    tap_case: &mut dyn FnMut(&Path) -> Result<String>,
    rows: &mut Vec<Row>,
    sources: &mut Vec<serde_json::Value>,
) -> Result<()> {
    let land_classes: BTreeMap<String, i64> = study
        .manifest
        .spec
        .parameters
        .iter()
        .filter_map(|parameter| {
            let index = parameter.scope_instance.as_ref()?.index?;
            parameter
                .name
                .starts_with("DEF_LC_")
                .then(|| (parameter.name.clone(), i64::from(index)))
        })
        .collect();
    for site in &study.manifest.spec.base_cases {
        // 与率定同一个解析器：创建时冻结的 materialized 算例（老研究兜底到原项目根，
        // 但那份内容已由 verified_inputs 证明没变）。
        let case = crate::study::model::base_case(&study.manifest, site)?.canonicalize()?;
        let case_identity = study.identity.base_cases.get(site).with_context(|| {
            format!(
                "Study {} has no verified identity for {site}",
                study.dir.display()
            )
        })?;
        let tapped = parse_tap(&tap_case(&case)?)?;
        let (mut kept, mut dropped) = (0usize, 0usize);
        for row in tapped {
            let Some(targets) = row_targets(network, &member.parameters, &land_classes, &row)
            else {
                dropped += 1;
                continue;
            };
            let features = network
                .features
                .iter()
                .map(|name| {
                    row.values
                        .get(name)
                        .copied()
                        .with_context(|| format!("the tap of {site} has no {name}"))
                })
                .collect::<Result<Vec<_>>>()?;
            let weight = match weight_column {
                Some(name) => *row
                    .values
                    .get(name)
                    .with_context(|| format!("the tap of {site} has no weight column {name}"))?,
                None => 1.0,
            };
            if weight <= 0.0 {
                dropped += 1;
                continue;
            }
            rows.push(Row {
                group,
                features,
                targets,
                weight,
            });
            kept += 1;
        }
        sources.push(serde_json::json!({
            "study": study.dir.display().to_string(),
            "study_id": study.manifest.id,
            "member": member.id,
            "site": site,
            "rows": kept,
            "dropped": dropped,
            "base_root": study.base_root.display().to_string(),
            "spec_sha256": study.manifest.provenance.spec_sha256,
            "data_sha256": case_identity.data_sha256,
            "observation_sha256": study.identity.observations.get(site).map(|file| file.sha256.clone()),
            "feature_program_sha256": program.sha256,
            "model_revision": revision_json(study.pin.as_ref()),
            "legacy_model_revision": study.pin.as_ref().and_then(|pin| pin.model_revision.as_ref()).is_none(),
        }));
    }
    Ok(())
}

fn model_source_json(pin: &super::study_version::Pinned) -> serde_json::Value {
    serde_json::json!({
        "name": pin.name,
        "head": pin.head,
        "base_commit": pin.base_commit,
        "based_on": pin.based_on,
        "touches": pin.touches,
        "cli": pin.cli.display().to_string(),
        "kernel": pin.kernel.display().to_string(),
    })
}

fn revision_json(pin: Option<&super::study_version::Pinned>) -> serde_json::Value {
    match pin.and_then(|pin| pin.model_revision.as_ref()) {
        Some(revision) => serde_json::json!({
            "version": revision.version,
            "name": revision.name,
            "fingerprint": revision.fingerprint,
            "code": revision.code,
        }),
        None => serde_json::Value::Null,
    }
}

impl PreparedStudy {
    /// 报告里的每研究 inputs/identity 段。只投影输入身份的必要字段：
    /// `VerifiedInputs` 的 `files` 在格点算例上可能有几千项，原样写进报告会把结果页撑爆。
    fn report(&self, program: &FeatureProgram) -> serde_json::Value {
        let base_cases = self
            .identity
            .base_cases
            .iter()
            .map(|(site, identity)| {
                (
                    site.clone(),
                    serde_json::json!({
                        "algorithm": identity.algorithm,
                        "complete": identity.complete,
                        "data_sha256": identity.data_sha256,
                        "data_settings": identity.data_settings,
                        "file_count": identity.files.len(),
                        "unresolved": identity.unresolved,
                    }),
                )
            })
            .collect::<serde_json::Map<String, serde_json::Value>>();
        let observations = self
            .identity
            .observations
            .iter()
            .map(|(site, file)| {
                (
                    site.clone(),
                    serde_json::json!({
                        "path": file.path.display().to_string(),
                        "sha256": file.sha256,
                        "bytes": file.bytes,
                        "category": file.category,
                    }),
                )
            })
            .collect::<serde_json::Map<String, serde_json::Value>>();
        serde_json::json!({
            "study": self.dir.display().to_string(),
            "id": self.manifest.id,
            "base_root": self.base_root.display().to_string(),
            "source_project_root": self.source_project_root.as_ref().map(|root| root.display().to_string()),
            "spec_sha256": self.manifest.provenance.spec_sha256,
            "base_cases": base_cases,
            "observations": observations,
            "model_source": self.pin.as_ref().map(model_source_json),
            "model_revision": revision_json(self.pin.as_ref()),
            "legacy_model_revision": self.pin.as_ref().and_then(|pin| pin.model_revision.as_ref()).is_none(),
            "feature_program": program,
            "frozen_feature_program": self.frozen_feature_program,
        })
    }
}

/// 报告新增的 `inputs` 段：这次拟合的特征定义、实际提取程序，以及每个 Study 的输入身份。
fn inputs_report(
    studies: &[PreparedStudy],
    network: &HybridStudySpec,
    program: &FeatureProgram,
    warnings: &[String],
) -> Result<serde_json::Value> {
    Ok(serde_json::json!({
        "feature_definition_sha256": feature_definition_sha256(network)?,
        "feature_program": program,
        "cli_version": env!("CARGO_PKG_VERSION"),
        "studies": studies.iter().map(|study| study.report(program)).collect::<Vec<_>>(),
        "warnings": warnings,
    }))
}

/// 项目里的一个调优 Study（两步法的第一步）。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub(crate) struct StudyEntry {
    pub dir: String,
    pub id: String,
    pub status: String,
    pub sites: Vec<String>,
    /// 率定的参数（同名不同下标的合成一个，例如 `DEF_PFT_VMAX25`）。
    pub parameters: Vec<String>,
    pub best_member: Option<String>,
    /// 这个 Study 本身训练了网络（差分进化路线），不能当两步法的第一步。
    pub trains_network: bool,
}

/// 在 `root` 下（最多 `depth` 层）找调优 Study：有 `manifest.json` 且 `kind = tuning` 的目录。
/// 找到 Study 后不再往它里面找；跳过算例的 `out/` 与 `.colm` 以外的隐藏目录（Study 默认在
/// `<项目>/.colm/studies/` 下）。
pub(crate) fn find_studies(root: &Path, depth: usize) -> Vec<StudyEntry> {
    let mut found = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, level)) = stack.pop() {
        if dir.join("manifest.json").is_file() {
            if let Ok(manifest) = crate::study::engine::status(&dir) {
                if manifest.spec.kind == crate::study::spec::StudyKind::Tuning {
                    let state = crate::study::runner::status_state(&dir).ok().flatten();
                    let mut parameters: Vec<String> = manifest
                        .spec
                        .parameters
                        .iter()
                        .map(|p| p.name.clone())
                        .collect();
                    parameters.sort();
                    parameters.dedup();
                    found.push(StudyEntry {
                        dir: dir.display().to_string(),
                        id: manifest.id.clone(),
                        status: state
                            .as_ref()
                            .and_then(|s| serde_json::to_value(s.status).ok())
                            .and_then(|v| v.as_str().map(str::to_owned))
                            .unwrap_or_else(|| "not started".into()),
                        sites: manifest.spec.base_cases.clone(),
                        parameters,
                        best_member: state.and_then(|s| s.best_member),
                        trains_network: manifest.spec.hybrid.is_some(),
                    });
                }
            }
            continue;
        }
        if level >= depth {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            // Study 默认建在项目的 `.colm/studies/` 下；其余隐藏目录跳过。
            if (name.starts_with('.') && name != ".colm") || name == "out" || !entry.path().is_dir()
            {
                continue;
            }
            stack.push((entry.path(), level + 1));
        }
    }
    found.sort_by(|a, b| a.dir.cmp(&b.dir));
    found
}

/// `colm-cli hybrid-studies <dir> [--depth N]`：列出可以做两步法第一步的调优 Study（JSON）。
pub(super) fn cmd_hybrid_studies(opts: &Opts) -> Result<()> {
    let root = opts.positional_case()?;
    let depth = opts
        .get("--depth")
        .map(|d| d.parse())
        .transpose()?
        .unwrap_or(4);
    println!("{}", serde_json::to_string(&find_studies(&root, depth))?);
    Ok(())
}

pub(super) fn cmd_hybrid_fit(opts: &Opts) -> Result<()> {
    let studies: Vec<PathBuf> = opts
        .need_str("--studies")?
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .collect();
    ensure!(!studies.is_empty(), "--studies names no Study directory");
    let network_path = opts.need("--network")?;
    let network: HybridStudySpec = serde_json::from_str(
        &std::fs::read_to_string(&network_path)
            .with_context(|| format!("cannot read {}", network_path.display()))?,
    )
    .with_context(|| format!("cannot parse {}", network_path.display()))?;
    network.validate(&[])?;
    let weight_column = opts.get("--weight");
    let kernel = Kernel::open(&opts.need("--kernel")?)?;
    let out = opts.need("--out")?;
    ensure!(
        out.to_string_lossy().ends_with(".mlp.json"),
        "--out must end with .mlp.json"
    );
    let options = options(opts, &network)?;
    let outputs = output_specs(&network);

    // 先把每个 Study 的输入身份固定下来。这一步拒绝“无法证明与率定读同一份输入”的研究，
    // 发生在抽任何一行之前：宁可不出模型，也不拿改过的原项目数据配旧参数标签。
    let program = FeatureProgram::current()?;
    let prepared = studies
        .iter()
        .map(|study| prepare_study(study))
        .collect::<Result<Vec<_>>>()?;
    let warnings = check_compatibility(&prepared, &network, &program)?;

    let scratch = std::env::temp_dir().join(format!("colm-hybrid-fit-{}", std::process::id()));
    std::fs::create_dir_all(&scratch)?;
    let spec_path = scratch.join("hybrid.toml");
    std::fs::write(&spec_path, spec_toml(&network))?;

    let mut rows = Vec::new();
    let mut sources = Vec::new();
    let collected = (|| -> Result<()> {
        // 执行与上报用同一个路径：报告里的 path/sha256 就是这次 tap 跑的那一份。
        let executable = Path::new(&program.path);
        let mut tap_case = |case: &Path| tap(executable, case, &spec_path, &kernel, &scratch);
        for (group, study) in prepared.iter().enumerate() {
            let member = resolve_study_member(study)?;
            collect_study_rows(
                group,
                study,
                &member,
                &network,
                weight_column.as_deref(),
                &program,
                &mut tap_case,
                &mut rows,
                &mut sources,
            )?;
        }
        Ok(())
    })();
    let _ = std::fs::remove_dir_all(&scratch);
    collected?;
    ensure!(
        !rows.is_empty(),
        "no row has calibrated values for every output; check that each Study tuned {} for the classes present",
        network
            .outputs
            .iter()
            .map(|o| o.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    );

    let outcome = fit_rows(&rows, &outputs, &options, prepared.len())?;
    let gate = outcome.passes_gate();
    if gate == Some(false) && opts.get("--require-gate").as_deref() == Some("1") {
        let (network, baseline) = outcome
            .pooled
            .as_ref()
            .expect("a gate result needs pooled errors");
        bail!(
            "the network does not beat the mean predictor in leave-one-study-out validation \
             (RMSE {network:?} vs {baseline:?}); no model written"
        );
    }
    let FitOutcome {
        fitted,
        train,
        held_out,
        baseline,
        pooled,
    } = outcome;
    let parent = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent)?;
    let stem = out
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_suffix(".mlp.json"))
        .context("--out must end with .mlp.json")?;
    let normalize = parent.join(format!("{stem}.norm.json"));
    let report_path = parent.join(format!("{stem}.fit.json"));
    fitted.mlp.save(&out)?;
    std::fs::write(
        &normalize,
        serde_json::to_string_pretty(&fitted.normalization)?,
    )?;
    let names: Vec<&str> = network.outputs.iter().map(|o| o.name.as_str()).collect();
    let inputs = inputs_report(&prepared, &network, &program, &warnings)?;
    let report = serde_json::json!({
        "network": network,
        "rows": rows.len(),
        "sources": sources,
        "inputs": inputs,
        "outputs": names,
        "train_rmse": train,
        "held_out_rmse": prepared.iter().zip(&held_out).zip(&baseline).map(|((study, rmse), base)| serde_json::json!({
            "study": study.dir.display().to_string(),
            "rmse": rmse,
            "mean_predictor_rmse": base,
        })).collect::<Vec<_>>(),
        "validation": pooled.as_ref().map(|(network, baseline)| serde_json::json!({
            "network_rmse": network,
            "mean_predictor_rmse": baseline,
            "passed": gate,
        })),
    });
    std::fs::write(&report_path, serde_json::to_string_pretty(&report)?)?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    for warning in &warnings {
        eprintln!("WARNING: {warning}");
    }
    if gate == Some(false) {
        eprintln!(
            "WARNING: in leave-one-study-out validation the network is no better than predicting \
             the mean of the other studies; it is not expected to help at new sites"
        );
    }
    println!(
        "wrote {}, {}, {}",
        out.display(),
        normalize.display(),
        report_path.display()
    );
    println!(
        "install it with: colm-cli hybrid-install <case> --model {} --normalize {} --slot {} --features {} {}",
        out.display(),
        normalize.display(),
        network.slot,
        network.features.join(","),
        network
            .outputs
            .iter()
            .map(|o| format!(
                "--output {}:{}:{}:{}{}",
                o.name,
                o.range[0],
                o.range[1],
                serde_json::to_value(o.transform)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .unwrap_or_default(),
                if o.relative { ":relative" } else { "" }
            ))
            .collect::<Vec<_>>()
            .join(" ")
    );
    Ok(())
}

#[cfg(test)]
#[path = "hybrid_fit_tests.rs"]
mod hybrid_fit_tests;
