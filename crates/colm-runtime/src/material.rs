//! 材料运移的运行时部分：namelist 与参数文件 → [`MaterialSet`]，陆面材料重启的读写
//! （`main/MATERIAL/MOD_MT_Rest.F90`，上游 7d2fca93 前叫 `MOD_Material_Rest`）。

use colm_numeric::Contract;
use std::path::Path;

use anyhow::{Context, Result};
use colm_core::bgc_driver::BgcSwitches;
use colm_core::material::{
    MaterialNamelist, MaterialParamFiles, MaterialParameterOverrides, MaterialPools, MaterialSet,
    PatchMaterialState, DESCRIPTOR_IDENTITY_WIDTH, SOISNO_LAYERS,
};
use colm_namelist::{Document, Value};

use crate::physics::integer;

/// 生效的变饱和流开关：上游 `MOD_Namelist.F90:1886-1891` 在 van Genuchten（不用 Campbell）时先把
/// `DEF_USE_VariablySaturatedFlow` 强制成 `.true.`，再做材料检查、再进物理。读字面值会让手写
/// namelist 里残留的 `.false.` 走另一条材料分支（与 `physics::resolve` 同一判定）。
fn effective_variably_saturated_flow(document: &Document) -> Result<bool> {
    Ok(
        crate::physics::logical(document, "DEF_USE_VariablySaturatedFlow")?
            || !crate::physics::logical(document, "DEF_USE_Campbell_SOIL_MODEL")?,
    )
}

/// `LAND_MATERIAL_RESTART_SCHEMA_VERSION`。
const LAND_MATERIAL_RESTART_SCHEMA: i32 = 5;
/// `TRC_FORC_CACHE_SCHEMA`。
/// `MT_FORC_CACHE_SCHEMA`：schema 2 多出 `mt_forcing_precip_reliable`。
const FORCING_CACHE_SCHEMA: i32 = 2;

/// `DEF_ISOTOPE_PARAM_FILE` 指向的 `&nl_colm_isotope_parameter`。
///
/// 上游把 `DEF_ISO_*` 从主 namelist 搬到了这个文件里（`mt_read_namelist` 在
/// `DEF_USE_ISOTOPE` 打开且文件给了时读它）。桌面端也允许把它们直接写在算例
/// namelist 的 `&nl_colm_isotope_parameter` 组里，所以这里做"文件优先、算例文档兜底"。
/// 文件给了却读不出这一组时上游停机，这里照做。
fn isotope_parameter_document(document: &Document) -> Result<Option<Document>> {
    // 上游只在 `DEF_USE_ISOTOPE .and. mt_file_given(...)` 时才读这份文件：同位素关着时
    // 路径即使写错也不该拦住其它 family 的算例。
    if !crate::physics::logical(document, "DEF_USE_ISOTOPE")? {
        return Ok(None);
    }
    let path = crate::physics::text(document, "DEF_ISOTOPE_PARAM_FILE")?;
    let path = path.trim();
    if path.is_empty() || path.eq_ignore_ascii_case("null") {
        return Ok(None);
    }
    let source = std::fs::read_to_string(path)
        .with_context(|| format!("cannot read DEF_ISOTOPE_PARAM_FILE: {path}"))?;
    let present = source.lines().any(|line| {
        let line = line.trim_start().to_ascii_lowercase();
        !line.starts_with('!')
            && (line.starts_with("&nl_colm_isotope_parameter")
                || line.starts_with("$nl_colm_isotope_parameter"))
    });
    anyhow::ensure!(
        present,
        "No &nl_colm_isotope_parameter in {path} (DEF_ISOTOPE_PARAM_FILE)"
    );
    Ok(Some(colm_namelist::parse(&source).with_context(|| {
        format!("invalid &nl_colm_isotope_parameter in {path}")
    })?))
}

/// 从算例文档（先用 `optional` 那份参数文件）读一个 `DEF_ISO_*` 逻辑量。
///
/// 三段取值顺序与上游一致：参数文件里写了就用它；否则用算例文档里的值；都没有才用
/// schema 的声明默认值。后两句由 [`crate::physics::logical`] 完成。
fn iso_logical(document: &Document, optional: Option<&Document>, name: &str) -> Result<bool> {
    match optional.and_then(|doc| doc.get(name)) {
        Some(Value::Bool(value)) => Ok(*value),
        Some(other) => anyhow::bail!("{name} must be a logical, got {other:?}"),
        None => crate::physics::logical(document, name),
    }
}

fn iso_real(document: &Document, optional: Option<&Document>, name: &str) -> Result<f64> {
    match optional.and_then(|doc| doc.get(name)) {
        Some(Value::Real { text }) => Ok(crate::physics::parse_fortran_real(text)
            .with_context(|| format!("{name} is not a readable real: {text:?}"))?),
        Some(Value::Int(value)) => Ok(*value as f64),
        Some(other) => anyhow::bail!("{name} must be a real, got {other:?}"),
        None => crate::physics::real(document, name),
    }
}

fn iso_text(document: &Document, optional: Option<&Document>, name: &str) -> Result<String> {
    match optional.and_then(|doc| doc.get(name)) {
        Some(Value::Str(value)) => Ok(value.clone()),
        Some(other) => anyhow::bail!("{name} must be a character value, got {other:?}"),
        None => crate::physics::text(document, name),
    }
}

/// 四个 family 的参数文件字段；运行期按 family 分派。
pub fn param_files_from_document(document: &Document) -> Result<MaterialParamFiles> {
    Ok(MaterialParamFiles {
        isotope: crate::physics::text(document, "DEF_ISOTOPE_PARAM_FILE")?,
        solutes: crate::physics::text(document, "DEF_SOLUTE_PARAM_FILES")?,
        sediment: crate::physics::text(document, "DEF_SEDIMENT_PARAM_FILE")?,
        methane: crate::physics::text(document, "DEF_METHANE_PARAM_FILE")?,
    })
}

/// `resolve_nh4_leaching`（`MOD_MT_Namelist.F90:365-410`）：把材料 namelist 的
/// `DEF_NH4_LEACHING` 模式解析成 BGC 读的 `DEF_USE_NH4_LEACHING`。'auto' 只在
/// `DEF_SOLUTE_NAMES` 里出现独立 `NH4` token 时打开（大小写不敏感，逗号分隔）。
pub fn resolve_nh4_leaching(document: &Document) -> Result<bool> {
    let mode = crate::physics::text(document, "DEF_NH4_LEACHING")?
        .trim()
        .to_ascii_lowercase();
    match mode.as_str() {
        "auto" => {
            let names = crate::physics::text(document, "DEF_SOLUTE_NAMES")?;
            Ok(names
                .split(',')
                .any(|token| token.trim().eq_ignore_ascii_case("nh4")))
        }
        "on" | "true" | "yes" => Ok(true),
        "off" | "false" | "no" => Ok(false),
        other => anyhow::bail!("DEF_NH4_LEACHING must be auto, on or off; got {other}"),
    }
}

/// `mt_bgc_n_leaching` 的质量计算部分（纯函数，便于单测）：逐 solute 取 BGC 淋溶通量，
/// 乘层厚与步长、gN→kg N（/1000），返回 `(材料序号, 地下质量, 地表质量)`。
fn bgc_nitrogen_leaching_masses(
    set: &MaterialSet,
    bgc: &colm_core::bgc_state::BgcState,
    switches: BgcSwitches,
    dz_soi: &[f64],
    deltim: f64,
) -> Vec<(usize, f64, f64)> {
    let mut out = Vec::new();
    for (itrc, material) in set.materials.iter().enumerate() {
        if !material.is_solute() {
            continue;
        }
        let name = material.name.trim().to_ascii_lowercase();
        if name != "nh4" && name != "no3" {
            continue;
        }
        let mut sub_mass = 0.0_f64;
        let mut runoff_mass = 0.0_f64;
        // `sub_mass = sub_mass + flux*dz*deltim`：gfortran `-O2`（默认 `-ffp-contract=fast`）
        // 在 arm64 上把 `(flux*dz)*deltim + acc` 收缩成 fmul+fmadd（x86-64 不收缩），
        // 用 `Contract::contract` 表达同一舍入；否则材料浓度会差 1 ULP。
        if switches.nitrif {
            if name == "nh4" {
                for (j, dz) in dz_soi.iter().enumerate() {
                    sub_mass =
                        (bgc.patch_flux.smin_nh4_leached_vr[j] * dz).contract(deltim, sub_mass);
                }
            } else {
                for (j, dz) in dz_soi.iter().enumerate() {
                    sub_mass =
                        (bgc.patch_flux.smin_no3_leached_vr[j] * dz).contract(deltim, sub_mass);
                    runoff_mass =
                        (bgc.patch_flux.smin_no3_runoff_vr[j] * dz).contract(deltim, runoff_mass);
                }
            }
        } else if name == "nh4" {
            // 硝化关时矿质氮池就是 NH4，聚合淋溶通量记到 NH4（上游分支）。
            for (j, dz) in dz_soi.iter().enumerate() {
                sub_mass = (bgc.patch_flux.sminn_leached_vr[j] * dz).contract(deltim, sub_mass);
            }
        }
        sub_mass /= 1000.0;
        runoff_mass /= 1000.0;
        out.push((itrc, sub_mass, runoff_mass));
    }
    out
}

/// 把淋溶质量记到材料累加器（`a_mt_rsub/rsur/rnof/bgc_leach` 与 `mt_rnof_step`），
/// 累加顺序与 `MOD_MT_NitrogenLeaching.F90:99-109` 一致。
fn apply_bgc_leaching_masses(
    state: &mut colm_core::material::PatchMaterialState,
    masses: &[(usize, f64, f64)],
) {
    for &(itrc, sub_mass, runoff_mass) in masses {
        if sub_mass + runoff_mass <= 0.0 {
            continue;
        }
        let acc = &mut state.acc[itrc];
        acc.rsub += sub_mass;
        acc.rsur += runoff_mass;
        acc.rnof = acc.rnof + sub_mass + runoff_mass;
        acc.bgc_leach = acc.bgc_leach + sub_mass + runoff_mass;
        let step = &mut state.step[itrc];
        step.rnof_step = step.rnof_step + sub_mass + runoff_mass;
    }
}

/// `mt_bgc_n_leaching`（`MOD_MT_NitrogenLeaching.F90:49-115`）：把 BGC 这一步算出的
/// 矿质氮淋溶质量记到材料的径流累加器与 `a_mt_bgc_leach`。
///
/// 调用点在 `bgc.step` 之后（`CoLMDRIVER.F90:238-240` 的 `bgc_driver` → `mt_land_after_bgc`）：
/// 氮从 BGC 矿质氮库离开、随基流/地表径流进入材料输运，对材料是外部输入。只有 NH4/NO3
/// 两种 solute 参与；通量单位 gN m-2 s-1，乘层厚与步长后除以 1000 得 kg N m-2。
/// 非土壤 patch（`patchtype /= 0`）直接返回，和上游一致。
pub fn book_bgc_nitrogen_leaching(
    runtime: &MaterialRuntime,
    state: &mut colm_core::StandardLctSnowSoilState,
    switches: BgcSwitches,
    patch_type: i32,
    deltim: f64,
) -> Result<()> {
    if patch_type != 0 {
        return Ok(());
    }
    let Some(bgc) = state.bgc.as_ref() else {
        return Ok(());
    };
    let Some(track) = state.material.as_deref_mut() else {
        return Ok(());
    };
    let grid = colm_core::colm_soil_grid(bgc.dims.nl_soil)?;
    let masses =
        bgc_nitrogen_leaching_masses(&runtime.set, bgc, switches, &grid.thickness_m, deltim);
    apply_bgc_leaching_masses(&mut track.state, &masses);
    Ok(())
}

pub fn material_set_from_document(document: &Document) -> Result<Option<MaterialSet>> {
    material_set_from_document_with_cdr(document, false).map(|opt| opt.map(|(set, _)| set))
}

/// Like [`material_set_from_document`], plus auto-mounting the six internal `CDR_*`
/// conservative tracers when `enable_cdr` is true (returning their indices).
pub fn material_set_from_document_with_cdr(
    document: &Document,
    enable_cdr: bool,
) -> Result<Option<(MaterialSet, Option<[usize; 6]>)>> {
    let base = if colm_namelist::material::any_enabled(document)? {
        let isotope = isotope_parameter_document(document)?;
        let namelist = MaterialNamelist {
            use_isotope: crate::physics::logical(document, "DEF_USE_ISOTOPE")?,
            isotope_species: crate::physics::text(document, "DEF_ISOTOPE_SPECIES")?,
            ref_ratio_h2_18o: iso_real(document, isotope.as_ref(), "DEF_ISO_REF_RATIO_H2_18O")?,
            init_delta_h2_18o: iso_real(document, isotope.as_ref(), "DEF_ISO_INIT_DELTA_H2_18O")?,
            ref_ratio_hdo: iso_real(document, isotope.as_ref(), "DEF_ISO_REF_RATIO_HDO")?,
            init_delta_hdo: iso_real(document, isotope.as_ref(), "DEF_ISO_INIT_DELTA_HDO")?,
            solutes: crate::physics::text(document, "DEF_SOLUTE_NAMES")?,
            use_sediment: crate::physics::logical(document, "DEF_USE_SEDIMENT")?,
            use_methane: crate::physics::logical(document, "DEF_USE_METHANE")?,
            use_bgc: crate::physics::logical(document, "DEF_USE_BGC")?,
            variably_saturated_flow: effective_variably_saturated_flow(document)?,
            aquifer_mixing_water_mm: crate::physics::real(
                document,
                "DEF_MT_AQUIFER_MIXING_WATER_MM",
            )?,
            param_files: param_files_from_document(document)?,
        };
        Some(MaterialSet::build(&namelist, read_solute_parameter_file)?)
    } else {
        None
    };

    if !enable_cdr {
        return Ok(base.map(|set| (set, None)));
    }

    let mut set = base.unwrap_or_default();
    let indices = set.append_cdr_solutes()?;
    Ok(Some((set, Some(indices))))
}

/// `read_solute_parameter_file`：文件必须存在；没有 `&nl_colm_solute_parameter` 组时
/// 什么都不改（`mt_namelist_group_present`）。
fn read_solute_parameter_file(path: &str) -> Result<Option<MaterialParameterOverrides>> {
    let source = std::fs::read_to_string(path).with_context(|| {
        format!("read_solute_parameter_file: missing solute parameter file: {path}")
    })?;
    let present = source.lines().any(|line| {
        let line = line.trim_start().to_ascii_lowercase();
        !line.starts_with('!')
            && (line.starts_with("&nl_colm_solute_parameter")
                || line.starts_with("$nl_colm_solute_parameter"))
    });
    if !present {
        return Ok(None);
    }
    let document = colm_namelist::parse(&source)
        .with_context(|| format!("invalid &nl_colm_solute_parameter in {path}"))?;
    let real_field = |name: &str| -> Result<Option<f64>> {
        match document.get(&format!("DEF_SOLUTE%{name}")) {
            None => Ok(None),
            Some(value) => value
                .as_f64()
                .map(Some)
                .with_context(|| format!("DEF_SOLUTE%{name} in {path} is not a real")),
        }
    };
    let charge = match document.get("DEF_SOLUTE%charge") {
        None => None,
        Some(Value::Int(value)) => Some(i32::try_from(*value)?),
        Some(other) => {
            anyhow::bail!("DEF_SOLUTE%charge in {path} must be an integer, got {other:?}")
        }
    };
    let unit_kind = match document.get("DEF_SOLUTE%unit_kind") {
        None => None,
        Some(Value::Str(value)) => Some(value.clone()),
        Some(other) => {
            anyhow::bail!("DEF_SOLUTE%unit_kind in {path} must be a string, got {other:?}")
        }
    };
    Ok(Some(MaterialParameterOverrides {
        unit_kind,
        mol_weight: real_field("mol_weight")?,
        init_conc: real_field("init_conc")?,
        precip_default_conc: real_field("precip_default_conc")?,
        vapor_default_conc: real_field("vapor_default_conc")?,
        max_dissolved_conc: real_field("max_dissolved_conc")?,
        decay_rate: real_field("decay_rate")?,
        n2o_ef5: real_field("n2o_ef5")?,
        charge,
    }))
}

/// 一次运行里共享的材料配置（所有 patch 同一份）。
#[derive(Debug)]
pub struct MaterialRuntime {
    pub set: MaterialSet,
    pub physics: colm_core::material::MaterialPhysics,
    pub soil_options: colm_core::material::soil_water::SoilWaterOptions,
    pub canopy_equilibration: f64,
    /// 逐材料的降水/水汽比值。没有材料强迫文件时就是描述符的默认比值
    /// （`material_forcing_precip_value` 回落到 `material_precip_default_ratio`）。
    pub precip_ratio: Vec<f64>,
    pub vapor_ratio: Vec<f64>,
    pub runtime_forced: Vec<bool>,
    /// `material_forcing_has_vapor`：配置了 vapor 强迫的材料（见 [`MaterialRuntime::configure_forcing`]）。
    pub has_vapor: Vec<bool>,
    /// 参数文件里的 `&nl_colm_material_forcing`（`material_forcing_input_load`）。
    pub forcing_specs: Vec<Vec<crate::spatial::material_forcing::ForcingSpec>>,
    pub debug: bool,
    pub vegetation_snow: bool,
    pub variably_saturated_flow: bool,
    pub aquifer_mixing_water_mm: f64,
    /// `DEF_MT_FORCING_MIN_PRECIP` / `DEF_MT_FORCING_MEMORY_PRECIP`（相态回填的近干与
    /// 可靠记录阈值）。
    pub min_precip: f64,
    pub memory_precip: f64,
    /// `DEF_MT_BALANCE_ABORT_NBAD`、`DEF_MT_RESID_ABORT_NBAD`。
    pub balance_abort_nbad: i32,
    pub resid_abort_nbad: i32,
    /// `MOD_Material_Conservation` 的模块级"最差/计数"跟踪（整次运行共享）。
    pub tracker: std::sync::Mutex<colm_core::material::conservation::BalanceTracker>,
}

/// 分馏开关与参数（`&nl_colm_isotope_parameter`，方案名的规范化同上游 `check_settings`）。
fn material_physics_from_document(
    document: &Document,
    isotope: Option<&Document>,
) -> Result<colm_core::material::MaterialPhysics> {
    use colm_core::material::frac::{KineticScheme, OpenWaterKinetic};
    let kinetic = iso_text(document, isotope, "DEF_ISO_KINETIC_SCHEME")?;
    let open_water = iso_text(document, isotope, "DEF_ISO_OPEN_WATER_KINETIC")?;
    let physics = colm_core::material::MaterialPhysics {
        fractionation: iso_logical(document, isotope, "DEF_ISO_USE_FRACTIONATION")?,
        kinetic_scheme: KineticScheme::parse(&kinetic)
            .with_context(|| format!("Invalid DEF_ISO_KINETIC_SCHEME: {kinetic}"))?,
        ice_supersat_slope: iso_real(document, isotope, "DEF_ISO_ICE_SUPERSAT_SLOPE")?,
        cg_relhum_max: iso_real(document, isotope, "DEF_ISO_CG_RELHUM_MAX")?,
        open_water_kinetic: OpenWaterKinetic::parse(&open_water)
            .with_context(|| format!("Invalid DEF_ISO_OPEN_WATER_KINETIC: {open_water}"))?,
        nss_leaf_water_per_lai: iso_real(document, isotope, "DEF_ISO_NSS_LEAF_WATER_PER_LAI")?,
        nss_leaf_path_length: iso_real(document, isotope, "DEF_ISO_NSS_LEAF_PATH_LENGTH")?,
        nss_leaf_rb: iso_real(document, isotope, "DEF_ISO_NSS_LEAF_RB")?,
    };
    anyhow::ensure!(
        physics.cg_relhum_max > 0.0
            && physics.cg_relhum_max < 1.0
            && physics.ice_supersat_slope >= 0.0,
        "Invalid material fractionation parameters (DEF_ISO_CG_RELHUM_MAX in (0,1), \
         DEF_ISO_ICE_SUPERSAT_SLOPE >= 0)"
    );
    Ok(physics)
}

/// `DEF_ISO_SOIL_KINETIC`：`RESISTANCE` 为真、`EXPONENT` 为假。
fn soil_kinetic_resistance(document: &Document, isotope: Option<&Document>) -> Result<bool> {
    let scheme = iso_text(document, isotope, "DEF_ISO_SOIL_KINETIC")?;
    match scheme.trim() {
        "RESISTANCE" | "resistance" => Ok(true),
        "EXPONENT" | "exponent" => Ok(false),
        other => anyhow::bail!("Invalid DEF_ISO_SOIL_KINETIC: {other}"),
    }
}

impl MaterialRuntime {
    /// 由算例文档建立；没有任何 family 打开时返回 `None`。比值先取描述符默认值，
    /// 强迫配置由 [`MaterialRuntime::configure_forcing`] 落定。
    pub fn from_document(document: &Document) -> Result<Option<Self>> {
        Ok(Self::from_document_with_cdr(document, false)?.map(|(rt, _)| rt))
    }

    /// Like [`Self::from_document`], plus mounting the six `CDR_*` ERW tracers when
    /// `enable_cdr` is true and verifying `DEF_USE_VariablySaturatedFlow` is active.
    pub fn from_document_with_cdr(
        document: &Document,
        enable_cdr: bool,
    ) -> Result<Option<(Self, Option<[usize; 6]>)>> {
        if enable_cdr {
            anyhow::ensure!(
                effective_variably_saturated_flow(document)?,
                "CDR ERW solute transport requires DEF_USE_VariablySaturatedFlow = .true. \
                 (or van Genuchten soil hydraulics)"
            );
        }
        let Some((set, cdr_indices)) = material_set_from_document_with_cdr(document, enable_cdr)?
        else {
            return Ok(None);
        };
        // provider 材料（CH4 的 `methane`、SEDIMENT 的泥沙）各有自己的状态与物理，还没移植；
        // 不拒绝的话 Rust 会照常跑完却没有甲烷/泥沙过程，输出悄悄与 Fortran 不同。
        // CH4 由 [`crate::methane`] 接在 BGC 之后（要开 BGC）；其余 provider 都还没移植。
        let use_bgc = crate::physics::logical(document, "DEF_USE_BGC")?;
        // SEDIMENT 由 [`crate::river::sediment`] 接在网格河湖汇流上（单点没有汇流，由单点入口拒绝）。
        if let Some(material) = set.materials.iter().find(|t| {
            t.state_owner == colm_core::material::descriptor::StateOwner::Provider
                && !(use_bgc && crate::methane::is_methane_material(t))
                && !crate::river::sediment::is_sediment_material(t)
        }) {
            anyhow::bail!(
                "provider material {} ({}) is not ported to the Rust runtime yet (methane/sediment); \
                 run this case with --engine fortran",
                material.name.trim(),
                material.category
            );
        }
        let isotope = isotope_parameter_document(document)?;
        let physics = material_physics_from_document(document, isotope.as_ref())?;
        let precip_ratio = set
            .materials
            .iter()
            .map(|t| t.precip_default_ratio())
            .collect();
        let vapor_ratio = set
            .materials
            .iter()
            .map(|t| t.vapor_default_ratio())
            .collect();
        let runtime_forced = vec![false; set.len()];
        let forcing_specs = crate::spatial::material_forcing::load_specs(
            &set,
            &param_files_from_document(document)?,
        )?;
        let built = Self {
            has_vapor: vec![false; set.len()],
            forcing_specs,
            physics,
            soil_options: colm_core::material::soil_water::SoilWaterOptions {
                subl_skin_mm: iso_real(document, isotope.as_ref(), "DEF_ISO_SUBL_SKIN_MM")?,
                soil_diffusion: iso_logical(document, isotope.as_ref(), "DEF_ISO_SOIL_DIFFUSION")?,
                soil_vapor_diffusion: iso_logical(
                    document,
                    isotope.as_ref(),
                    "DEF_ISO_SOIL_VAPOR_DIFFUSION",
                )?,
                colm_debug: crate::physics::logical(document, "DEF_USE_CoLMDEBUG")?,
                soil_kinetic_resistance: soil_kinetic_resistance(document, isotope.as_ref())?,
                snowmelt_equilibration: iso_real(
                    document,
                    isotope.as_ref(),
                    "DEF_ISO_SNOWMELT_EQUILIBRATION",
                )?,
            },
            canopy_equilibration: iso_real(
                document,
                isotope.as_ref(),
                "DEF_ISO_CANOPY_EQUILIBRATION",
            )?,
            precip_ratio,
            vapor_ratio,
            runtime_forced,
            debug: crate::physics::logical(document, "DEF_USE_CoLMDEBUG")?,
            vegetation_snow: crate::physics::logical(document, "DEF_VEG_SNOW")?,
            variably_saturated_flow: effective_variably_saturated_flow(document)?,
            aquifer_mixing_water_mm: crate::physics::real(
                document,
                "DEF_MT_AQUIFER_MIXING_WATER_MM",
            )?,
            min_precip: {
                let value = crate::physics::real(document, "DEF_MT_FORCING_MIN_PRECIP")?;
                anyhow::ensure!(value >= 0.0, "DEF_MT_FORCING_MIN_PRECIP must be >= 0.");
                value
            },
            memory_precip: {
                let value = crate::physics::real(document, "DEF_MT_FORCING_MEMORY_PRECIP")?;
                anyhow::ensure!(value >= 0.0, "DEF_MT_FORCING_MEMORY_PRECIP must be >= 0.");
                value
            },
            balance_abort_nbad: i32::try_from(integer(document, "DEF_MT_BALANCE_ABORT_NBAD")?)?,
            resid_abort_nbad: i32::try_from(integer(document, "DEF_MT_RESID_ABORT_NBAD")?)?,
            tracker: Default::default(),
            set,
        };
        Ok(Some((built, cdr_indices)))
    }

    /// `material_forcing_configure`：设定 `trc_runtime_forced` 与 `has_vapor`，返回强迫变量表。
    /// `totals` 是网格主强迫的总降水/总比湿配置；单点（POINT）给 `None`，此时只要配置了
    /// 任何材料强迫就按上游报错。
    pub fn configure_forcing(
        &mut self,
        totals: Option<&crate::spatial::material_forcing::MainTotals>,
    ) -> Result<crate::spatial::material_forcing::ForcingConfig> {
        let config = crate::spatial::material_forcing::configure(
            &self.set,
            &self.physics,
            &self.forcing_specs,
            totals,
            self.min_precip,
            self.memory_precip,
        )?;
        anyhow::ensure!(
            totals.is_some() || !config.enabled(),
            "material runtime forcing does not support DEF_forcing%dataset=POINT. \
             Disable material forcing variables or use gridded forcing for material fields."
        );
        self.runtime_forced.clone_from(&config.runtime_forced);
        self.has_vapor.clone_from(&config.vapor_configured);
        Ok(config)
    }

    /// 有没有要逐 patch 记账的输运材料。
    pub fn has_transport(&self) -> bool {
        self.set.transport_indices().next().is_some()
    }

    pub fn context(&self) -> colm_core::material::step::MaterialStepContext<'_> {
        colm_core::material::step::MaterialStepContext {
            set: &self.set,
            physics: self.physics,
            soil_options: self.soil_options,
            canopy_equilibration: self.canopy_equilibration,
            rain_ratio: &self.precip_ratio,
            snow_ratio: &self.precip_ratio,
            vapor_ratio: &self.vapor_ratio,
            has_vapor: &self.has_vapor,
            runtime_forced: &self.runtime_forced,
            debug: self.debug,
            vegetation_snow: self.vegetation_snow,
            flood: None,
        }
    }

    /// Merge a non-clean patch-local tracker into the shared runtime tracker.
    fn merge_tracker(
        &self,
        local: &colm_core::material::conservation::BalanceTracker,
    ) -> Result<()> {
        if local.is_clean() {
            return Ok(());
        }
        self.tracker
            .lock()
            .map_err(|_| anyhow::anyhow!("the material balance tracker lock is poisoned"))?
            .merge(local);
        Ok(())
    }

    /// 起跑时的材料状态：续跑文件里有可用的材料事务就读，否则按水量冷启动
    /// （`material_init_from_arrays`）。
    pub fn cold_start_state(
        &self,
        water: colm_core::material::WaterInventory<'_>,
    ) -> Result<PatchMaterialState> {
        let mut state = PatchMaterialState::allocated(&self.set);
        state.init_from_water(
            &self.set,
            water,
            colm_core::material::MaterialColdStart {
                variably_saturated_flow: self.variably_saturated_flow,
                aquifer_mixing_water_mm: self.aquifer_mixing_water_mm,
            },
        )?;
        Ok(state)
    }

    pub fn initial_state(
        &self,
        restart: &colm_init::RestartFile,
        patch: usize,
        patches: usize,
        water: colm_core::material::WaterInventory<'_>,
    ) -> Result<PatchMaterialState> {
        if let Some(mut states) = read_land_material_restart(restart, &self.set, patches)? {
            return Ok(states.swap_remove(patch));
        }
        self.cold_start_state(water)
    }
}

/// 一个土壤/湿地 patch 步末的材料记账（`CoLMMAIN.F90:1528-1561` 与 `material_report`）：一阶衰减、
/// 收支检查、history 累加，再按 `DEF_MT_*_ABORT_NBAD` 决定是否中止。
#[allow(clippy::too_many_arguments)]
pub fn end_of_step(
    runtime: &MaterialRuntime,
    // `ipatch`：本进程内的 patch 序号（1 起），只进收支报告。
    ipatch: i32,
    patch_type: i32,
    state: &mut colm_core::StandardLctSnowSoilState,
    output: &colm_core::StandardLctSnowSoilOutput,
    forcing: &colm_core::RuntimeForcing,
    deltim: f64,
    initial_total_water_mm: f64,
) -> Result<()> {
    use colm_core::material::{conservation, hist, step::pack_soisno};
    let Some(track) = state.material.as_deref_mut() else {
        return Ok(());
    };
    let snl = state.snow.layer_count;
    conservation::material_apply_reactive_processes(&runtime.set, &mut track.state, snl, deltim);
    // `endwb`（`CoLMMAIN.F90:1496-1504`）与 `errorw`：与 history 的 `xerr` 同一套式子。
    // 与 history 的 `endwb` 同一套（`history.rs` 的 LCT 分支）：灌溉打开时取 `bgc_driver`
    // 之前的土壤水与 `waterstorage`；VSF 湿地再加 `wetwat`（`CoLMMAIN.F90:1496-1506`）。
    let (balance_water, irrigation_storage) = match &output.irrigation_balance {
        Some(balance) => (&balance.soil_water, Some(balance.storage_mm)),
        None => (&state.soil_water, None),
    };
    let mut end_total = colm_core::total_water_storage_mm(
        balance_water,
        state.energy.leaf.canopy_water.total_mm,
        state.snow.water_equivalent_kg_m2,
        irrigation_storage,
    );
    if patch_type == 2 && runtime.variably_saturated_flow {
        end_total += state.soil_water.wetland_water_mm;
    }
    let precipitation =
        forcing.convective_precipitation_kg_m2_s + forcing.large_scale_precipitation_kg_m2_s;
    // 漫滩回馈（`CoLMMAIN.F90:1509-1517`，土壤 patch）：再入渗 `qinfl_fld` 是显式输入
    // （`flood_input_wb`），漫滩蒸发从 `fevpa` 里扣掉（`fevpa_wb`）；与 history 的 `xerr` 同式。
    let flood = output.energy.flood.filter(|_| patch_type == 0);
    let flood_input_wb = if flood.is_some() {
        output.water.soil.flood_infiltration_mm_s
    } else {
        0.0
    };
    let evaporation_wb =
        output.energy.total_evaporation_kg_m2_s - flood.map_or(0.0, |flood| flood.evaporation_mm_s);
    let runoff = output.water.soil.total_runoff_mm_s;
    let errorw = (-(((precipitation + flood_input_wb) - evaporation_wb) - runoff))
        .contract(deltim, end_total - initial_total_water_mm);
    {
        let mut local_tracker = colm_core::material::conservation::BalanceTracker::default();
        conservation::material_balance_check(
            &runtime.set,
            runtime.physics,
            &mut track.state,
            &track.snapshot,
            &mut local_tracker,
            &conservation::BalanceCheckInput {
                ipatch,
                snl,
                deltim,
                patchtype: Some(patch_type),
                water_err: Some(errorw),
                water_ds: Some(end_total - initial_total_water_mm),
                water_input: Some((precipitation + flood_input_wb) * deltim),
                water_output: Some((evaporation_wb + runoff) * deltim),
                water_evap: Some(evaporation_wb * deltim),
                water_rnof: Some(runoff * deltim),
                // `flood_heterogeneous_in = LWINFILT .and. patchtype == 0`（GridRiverLakeFlow 构建）。
                flood_heterogeneous: Some(flood.is_some()),
                catch_lateral_flow: false,
                runtime_forced: &runtime.runtime_forced,
            },
        );
        runtime.merge_tracker(&local_tracker)?;
    }
    let wliq = pack_soisno(
        &state.snow.liquid_water_kg_m2,
        &state.soil_water.liquid_water_kg_m2,
    );
    let wice = pack_soisno(
        &state.snow.ice_water_kg_m2,
        &state.soil_water.ice_water_kg_m2,
    );
    hist::material_hist_accumulate(
        &runtime.set,
        &mut track.state,
        &hist::HistAccumulateInput {
            snl,
            ldew_rain: state.energy.leaf.canopy_water.rain_mm,
            ldew_snow: state.energy.leaf.canopy_water.snow_mm,
            wliq_soisno: &wliq,
            wice_soisno: &wice,
            wa: state.soil_water.aquifer_water_mm,
            wdsrf: state.soil_water.surface_water_mm,
            wetwat: state.soil_water.wetland_water_mm,
            scv: state.snow.water_equivalent_kg_m2,
        },
    );
    Ok(())
}

/// 一步里所有 patch 都推进完之后（`CoLMDRIVER.F90:392-393`，在 `hist_out` 之前）调一次
/// `material_report`。各 patch 共用同一个 [`MaterialRuntime`]，取第一个挂了材料的模板。
/// 写续跑那一步之后，把内存里各 patch 材料状态的舍入负值归零，与上游
/// `write_land_material_restart` → `validate_land_material_restart_state` 就地 `clamp` 的效果一致。
pub fn clamp_restart_dust_after_step(
    write_restart: bool,
    templates: &[crate::assembly::StandardLctRestartTemplate],
    states: &mut [colm_core::StandardLctSnowSoilState],
) {
    if !write_restart {
        return;
    }
    let Some((runtime, _)) = templates
        .iter()
        .find_map(|template| template.material.as_ref())
    else {
        return;
    };
    for state in states {
        if let Some(track) = state.material.as_deref_mut() {
            clamp_land_material_restart_dust(&runtime.set, &mut track.state);
        }
    }
}

pub fn report_after_patches(
    templates: &[crate::assembly::StandardLctRestartTemplate],
) -> Result<()> {
    match templates
        .iter()
        .find_map(|template| template.material.as_ref())
    {
        Some((runtime, _)) => report_step(runtime),
        None => Ok(()),
    }
}

/// SPMD cross-rank `material_report`: gather each rank's [`BalanceTracker`] onto root,
/// merge across ranks, print `report.lines` once on root, and broadcast abort status to all ranks.
pub fn report_after_patches_spmd(
    templates: &[crate::assembly::StandardLctRestartTemplate],
    exchange: &mut crate::spatial::exchange::PatchExchange,
) -> Result<()> {
    match templates
        .iter()
        .find_map(|template| template.material.as_ref())
    {
        Some((runtime, _)) => report_step_spmd(runtime, exchange),
        None => Ok(()),
    }
}

pub(crate) fn report_step_spmd(
    runtime: &MaterialRuntime,
    exchange: &mut crate::spatial::exchange::PatchExchange,
) -> Result<()> {
    let local = {
        let mut guard = runtime
            .tracker
            .lock()
            .map_err(|_| anyhow::anyhow!("the material balance tracker lock is poisoned"))?;
        std::mem::take(&mut *guard)
    };
    let encoded = local.encode();
    let len = u32::try_from(encoded.len()).context("BalanceTracker payload exceeds u32")?;
    let mut payload = Vec::with_capacity(4 + encoded.len());
    payload.extend_from_slice(&len.to_le_bytes());
    payload.extend_from_slice(&encoded);

    let gathered = exchange.gather_bytes(&payload)?;
    let abort_payload = if exchange.is_root() {
        let gathered = gathered.context("root did not receive BalanceTracker gather")?;
        let mut merged = colm_core::material::conservation::BalanceTracker::default();
        let mut pos = 0usize;
        for _ in 0..exchange.size() {
            anyhow::ensure!(
                pos + 4 <= gathered.len(),
                "gathered BalanceTracker payload truncated at header"
            );
            let chunk_len = usize::try_from(u32::from_le_bytes(
                gathered[pos..pos + 4].try_into().expect("4 bytes"),
            ))
            .context("chunk length does not fit usize")?;
            pos += 4;
            anyhow::ensure!(
                pos + chunk_len <= gathered.len(),
                "gathered BalanceTracker payload truncated in body"
            );
            let rank_tracker = colm_core::material::conservation::BalanceTracker::decode(
                &gathered[pos..pos + chunk_len],
            )?;
            pos += chunk_len;
            merged.merge(&rank_tracker);
        }
        anyhow::ensure!(
            pos == gathered.len(),
            "gathered BalanceTracker payload has {} trailing bytes",
            gathered.len() - pos
        );
        let report = merged.report(
            runtime.set.len(),
            runtime.balance_abort_nbad,
            runtime.resid_abort_nbad,
        );
        for line in &report.lines {
            println!("{line}");
        }
        let mut status = Vec::new();
        if let Some(msg) = report.abort {
            status.push(1u8);
            status.extend_from_slice(msg.as_bytes());
        } else {
            status.push(0u8);
        }
        Some(status)
    } else {
        None
    };

    let status = exchange.comms_mut().broadcast(abort_payload.as_deref())?;
    if !status.is_empty() && status[0] != 0 {
        anyhow::bail!("{}", String::from_utf8_lossy(&status[1..]));
    }
    Ok(())
}

/// `material_report`：打印本步的收支/签名报告，按 `DEF_MT_*_ABORT_NBAD` 决定是否中止。
fn report_step(runtime: &MaterialRuntime) -> Result<()> {
    let report = runtime
        .tracker
        .lock()
        .map_err(|_| anyhow::anyhow!("the material balance tracker lock is poisoned"))?
        .report(
            runtime.set.len(),
            runtime.balance_abort_nbad,
            runtime.resid_abort_nbad,
        );
    for line in &report.lines {
        println!("{line}");
    }
    if let Some(message) = report.abort {
        anyhow::bail!("{message}");
    }
    Ok(())
}

/// 冰川 patch 步末（`CoLMMAIN.F90:1773-1779` 的 `material_glacier_patch`）：上游在
/// `patchtype > 2` 的清零之前调，这里也在 `clear_non_soil_patch` 之前。
pub fn glacier_end_of_step(
    runtime: &MaterialRuntime,
    // `ipatch`：本进程内的 patch 序号（1 起），只进收支报告。
    ipatch: i32,
    state: &mut colm_core::StandardLctSnowSoilState,
    output: &colm_core::GlacierStepOutput,
    deltim: f64,
    forcing: &colm_core::RuntimeForcing,
    ratios: Option<(&[f64], &[f64], &[f64])>,
) -> Result<()> {
    use colm_core::material::{special_patches, step::pack_soisno};
    let (rain_ratio, snow_ratio, vapor_ratio) = ratios.unwrap_or((
        &runtime.precip_ratio,
        &runtime.precip_ratio,
        &runtime.vapor_ratio,
    ));
    let t_grnd = state.surface_temperature_k();
    let Some(track) = state.material.as_deref_mut() else {
        return Ok(());
    };
    let wliq = pack_soisno(
        &state.snow.liquid_water_kg_m2,
        &state.soil_water.liquid_water_kg_m2,
    );
    let wice = pack_soisno(
        &state.snow.ice_water_kg_m2,
        &state.soil_water.ice_water_kg_m2,
    );
    let precipitation = &output.precipitation;
    let thermal = &output.thermal;
    {
        let mut local_tracker = colm_core::material::conservation::BalanceTracker::default();
        special_patches::material_glacier_patch(
            &runtime.set,
            runtime.physics,
            &mut track.state,
            &mut track.snapshot,
            &mut local_tracker,
            &special_patches::GlacierInput {
                ipatch,
                deltim,
                prc_rain: precipitation.convective_rain_kg_m2_s,
                prl_rain: precipitation.large_scale_rain_kg_m2_s,
                prc_snow: precipitation.convective_snow_kg_m2_s,
                prl_snow: precipitation.large_scale_snow_kg_m2_s,
                rnof: output.total_runoff_mm_s,
                qseva: thermal.qseva,
                qsubl: thermal.qsubl,
                qsdew: thermal.qsdew,
                qfros: thermal.qfros,
                endwb: output.final_total_water_mm,
                totwb: output.initial_total_water_mm,
                glacier_overflow_mass: output.overflow_mass_mm,
                errorw: output.water_balance_error_mm,
                wdsrf: state.soil_water.surface_water_mm,
                scv: state.snow.water_equivalent_kg_m2,
                t_grnd,
                forc_q: forcing.specific_humidity,
                forc_psrf: forcing.surface_pressure_pa,
                wliq_soisno: &wliq,
                wice_soisno: &wice,
                subl_skin_mm: runtime.soil_options.subl_skin_mm,
                rain_ratio,
                snow_ratio,
                vapor_ratio,
                runtime_forced: &runtime.runtime_forced,
                catch_lateral_flow: false,
            },
        )?;
        runtime.merge_tracker(&local_tracker)?;
    }
    Ok(())
}

/// 湖 patch 步末（`CoLMMAIN.F90:1990-1996` 的 `material_waterbody_patch`）。水体子步里每个子步跑一次，
/// history 只在最后一个子步采样（`waterbody_hist_sample`，`hist_sample`）。
#[allow(clippy::too_many_arguments)]
pub fn lake_end_of_step(
    runtime: &MaterialRuntime,
    // `ipatch`：本进程内的 patch 序号（1 起），只进收支报告。
    ipatch: i32,
    state: &mut colm_core::StandardLctSnowSoilState,
    output: &colm_core::LakeStepOutput,
    deltim: f64,
    forcing: &colm_core::RuntimeForcing,
    dynamic_lake: bool,
    ratios: Option<(&[f64], &[f64], &[f64])>,
    hist_sample: bool,
) -> Result<()> {
    use colm_core::material::{special_patches, step::pack_soisno};
    let (rain_ratio, snow_ratio, vapor_ratio) = ratios.unwrap_or((
        &runtime.precip_ratio,
        &runtime.precip_ratio,
        &runtime.vapor_ratio,
    ));
    let t_grnd = state.surface_temperature_k();
    let Some(track) = state.material.as_deref_mut() else {
        return Ok(());
    };
    let wliq = pack_soisno(
        &state.snow.liquid_water_kg_m2,
        &state.soil_water.liquid_water_kg_m2,
    );
    let wice = pack_soisno(
        &state.snow.ice_water_kg_m2,
        &state.soil_water.ice_water_kg_m2,
    );
    let precipitation = &output.precipitation;
    let thermal = &output.thermal;
    {
        let mut local_tracker = colm_core::material::conservation::BalanceTracker::default();
        special_patches::material_waterbody_patch(
            &runtime.set,
            runtime.physics,
            &mut track.state,
            &mut track.snapshot,
            &mut local_tracker,
            &special_patches::WaterbodyInput {
                ipatch,
                snl: state.snow.layer_count,
                deltim,
                forc_rain: precipitation.convective_rain_kg_m2_s
                    + precipitation.large_scale_rain_kg_m2_s,
                forc_snow: precipitation.convective_snow_kg_m2_s
                    + precipitation.large_scale_snow_kg_m2_s,
                lake_deficit: output.lake_deficit_mm_s,
                rnof: output.total_runoff_mm_s,
                qseva: thermal.qseva,
                qsubl: thermal.qsubl,
                qsdew: thermal.qsdew,
                qfros: thermal.qfros,
                endwb: output.final_total_water_mm,
                totwb: output.initial_total_water_mm,
                errorw: output.water_balance_error_mm,
                wa: state.soil_water.aquifer_water_mm,
                wdsrf: state.soil_water.surface_water_mm,
                scv: state.snow.water_equivalent_kg_m2,
                t_grnd,
                forc_q: forcing.specific_humidity,
                forc_psrf: forcing.surface_pressure_pa,
                forc_us: forcing.eastward_wind_m_s,
                forc_vs: forcing.northward_wind_m_s,
                wliq_soisno: &wliq,
                wice_soisno: &wice,
                use_dynamic_lake: dynamic_lake,
                subl_skin_mm: runtime.soil_options.subl_skin_mm,
                hist_sample,
                rain_ratio,
                snow_ratio,
                vapor_ratio,
                runtime_forced: &runtime.runtime_forced,
                catch_lateral_flow: false,
            },
        )?;
        runtime.merge_tracker(&local_tracker)?;
    }
    Ok(())
}

/// 每个输运材料逐 patch 的一个量（重启里的 `(patch, trc_land_transport)`）。
type PatchField = fn(&MaterialPools) -> f64;
/// 逐层的量（`(patch, soilsnow, trc_land_transport)`）。
type LayerField = fn(&MaterialPools) -> &[f64; SOISNO_LAYERS];
/// 读回时给逐 patch 量赋值。
type PatchSetter = fn(&mut MaterialPools, f64);
/// 读回时取分层量的可变引用。
type LayerSetter = fn(&mut MaterialPools) -> &mut [f64; SOISNO_LAYERS];

/// 上游 `write_land_material_restart` 的写出顺序（`trc_wa` 之后插 `trc_aquifer_ref_*`）。
const CANOPY_FIELDS: [(&str, PatchField); 2] = [
    ("mt_ldew_rain", |p| p.ldew_rain),
    ("mt_ldew_snow", |p| p.ldew_snow),
];
const LAYER_FIELDS: [(&str, LayerField); 3] = [
    ("mt_wliq_soisno", |p| &p.wliq_soisno),
    ("mt_wice_soisno", |p| &p.wice_soisno),
    ("mt_solid_soisno", |p| &p.solid_soisno),
];
const TAIL_FIELDS: [(&str, PatchField); 15] = [
    ("mt_wdsrf", |p| p.wdsrf),
    ("mt_wetwat", |p| p.wetwat),
    ("mt_surface_residue", |p| p.surface_residue),
    ("mt_subsurface_residue", |p| p.subsurface_residue),
    ("mt_canopy_solid", |p| p.canopy_solid),
    ("mt_surface_solid", |p| p.surface_solid),
    ("mt_subsurface_solid", |p| p.subsurface_solid),
    ("mt_waterstorage_solid", |p| p.waterstorage_solid),
    ("mt_scv", |p| p.scv),
    ("mt_waterstorage", |p| p.waterstorage),
    ("mt_leaf_delta_e", |p| p.leaf_delta_e),
    ("mt_leaf_delta_b", |p| p.leaf_delta_b),
    ("mt_leaf_peclet", |p| p.leaf_peclet),
    ("mt_leaf_water_moles", |p| p.leaf_water_moles),
    ("mt_leaf_iso_storage", |p| p.leaf_iso_storage),
];

/// `material_forcing_write_restart` 要写的一段缓存：指纹与这些 patch 的最近一次有效比值
/// （`[patch * nmaterials + itrc]`）。没有材料强迫变量时 `nvars = 0`，只写计数。
/// `reliable` 是 schema 2 的 `mt_forcing_precip_reliable`（1 = 记住值来自可靠记录）。
#[derive(Debug, Clone)]
pub struct ForcingCache<'a> {
    pub nvars: usize,
    pub nmaterials: usize,
    pub identity: std::sync::Arc<Vec<i32>>,
    pub precip: &'a [f64],
    pub vapor: &'a [f64],
    pub reliable: &'a [f64],
}

impl<'a> ForcingCache<'a> {
    /// 一个分块（`patches` 是全局 patch 下标区间）的那一段。
    pub fn block(&self, patches: std::ops::Range<usize>) -> ForcingCache<'a> {
        let range = patches.start * self.nmaterials..patches.end * self.nmaterials;
        ForcingCache {
            precip: &self.precip[range.clone()],
            vapor: &self.vapor[range.clone()],
            reliable: &self.reliable[range],
            identity: std::sync::Arc::clone(&self.identity),
            ..*self
        }
    }
}

/// `LAND_MATERIAL_RESTART_NEGATIVE_DUST`：续跑状态里容许的舍入负值。
const LAND_MATERIAL_RESTART_NEGATIVE_DUST: f64 = 1.0e-12;

/// 非负量（上游 `count_nonnegative_*` 的清单）。检查之后归零的见
/// [`clamp_land_material_restart_dust`]，`trc_aquifer_ref_mass` 只查不归零。
const NONNEGATIVE_PATCH: [PatchField; 14] = [
    |p| p.ldew_rain,
    |p| p.ldew_snow,
    |p| p.aquifer_ref_mass,
    |p| p.wdsrf,
    |p| p.wetwat,
    |p| p.surface_residue,
    |p| p.subsurface_residue,
    |p| p.canopy_solid,
    |p| p.surface_solid,
    |p| p.subsurface_solid,
    |p| p.waterstorage_solid,
    |p| p.scv,
    |p| p.waterstorage,
    |p| p.leaf_water_moles,
];
const NONNEGATIVE_LAYERS: [LayerField; 3] =
    [|p| &p.wliq_soisno, |p| &p.wice_soisno, |p| &p.solid_soisno];
/// 有符号量（`count_signed_patch`：只查是否有限）。
const SIGNED_PATCH: [PatchField; 4] = [
    |p| p.wa,
    |p| p.leaf_delta_e,
    |p| p.leaf_delta_b,
    |p| p.leaf_iso_storage,
];

/// 写续跑时检查用到的宿主量：逐 patch 的含水层水量 `wa` 与 `patchtype`，以及生效的变饱和流开关。
#[derive(Debug, Clone, Copy)]
pub struct RestartStateCheck<'a> {
    pub wa: &'a [f64],
    pub patch_types: &'a [i32],
    pub variably_saturated_flow: bool,
}

/// `validate_land_material_restart_state` 的检查部分：任一类计数非零就中止，不写出半份事务。
/// 计数顺序同上游 `[amount_nan amount_neg signed_nan peclet_range missing_state aquifer_state
/// reference]`；Rust 的材料状态总是齐全的，`missing_state` 恒为 0。
pub fn validate_land_material_restart_state(
    set: &MaterialSet,
    states: &[&PatchMaterialState],
    check: &RestartStateCheck<'_>,
) -> Result<()> {
    let transport: Vec<usize> = set.transport_indices().collect();
    let mut counts = [0_usize; 7];
    let amount = |value: f64, counts: &mut [usize; 7]| {
        if !value.is_finite() {
            counts[0] += 1;
        } else if value < -LAND_MATERIAL_RESTART_NEGATIVE_DUST {
            counts[1] += 1;
        }
    };
    let require_reference = check.variably_saturated_flow
        && transport
            .iter()
            .any(|&itrc| set.materials[itrc].is_isotope());
    for (ip, state) in states.iter().enumerate() {
        for &itrc in &transport {
            let pools = &state.pools[itrc];
            for field in NONNEGATIVE_PATCH {
                amount(field(pools), &mut counts);
            }
            for field in NONNEGATIVE_LAYERS {
                for &value in field(pools) {
                    amount(value, &mut counts);
                }
            }
            for field in SIGNED_PATCH {
                if !field(pools).is_finite() {
                    counts[2] += 1;
                }
            }
            if !pools.leaf_peclet.is_finite() {
                counts[2] += 1;
            } else if !(0.0..=1.0).contains(&pools.leaf_peclet) {
                counts[3] += 1;
            }
        }
        // 含水层参考水量：逐 patch 一个，与材料无关。
        let reference = state.aquifer_ref_water;
        let patch_type = check.patch_types.get(ip).copied();
        if !reference.is_finite() || reference < 0.0 || (!require_reference && reference > 0.0) {
            counts[6] += 1;
        } else if let Some(patch_type) = patch_type {
            let soil_or_wetland = patch_type == 0 || patch_type == 2;
            if require_reference && soil_or_wetland && reference <= 0.0 {
                counts[6] += 1;
            }
            if !soil_or_wetland && reference > 0.0 {
                counts[6] += 1;
            }
        }
        for &itrc in &transport {
            let material = &set.materials[itrc];
            let expected = if material.is_isotope() {
                reference * material.ref_ratio
            } else {
                0.0
            };
            let mass = state.pools[itrc].aquifer_ref_mass;
            if !expected.is_finite()
                || (mass - expected).abs() > 1.0e-12_f64.max(1.0e-10 * expected.abs())
            {
                counts[6] += 1;
            }
        }
        if let Some(&wa) = check.wa.get(ip) {
            for &itrc in &transport {
                let material = &set.materials[itrc];
                if material.is_isotope()
                    && !colm_core::material::soil_water::aquifer_isotope_state_valid(
                        wa,
                        state.pools[itrc].wa,
                        material.ref_ratio,
                        reference,
                        state.pools[itrc].aquifer_ref_mass,
                    )
                {
                    counts[5] += 1;
                }
            }
        }
    }
    anyhow::ensure!(
        counts.iter().all(|&n| n == 0),
        "invalid generic land material restart state: counts [amount_nan amount_neg signed_nan \
         peclet_range missing_state aquifer_state reference]: {}",
        counts.map(|n| n.to_string()).join(" ")
    );
    Ok(())
}

/// `validate_land_material_restart_state` 末尾的 `clamp_nonnegative_*`：检查放过的舍入负值就地归零
/// （上游改的是内存里的状态，之后的模拟接着用归零后的值）。有符号量与 `trc_aquifer_ref_mass` 不动。
pub fn clamp_land_material_restart_dust(set: &MaterialSet, state: &mut PatchMaterialState) {
    for itrc in set.transport_indices() {
        let pools = &mut state.pools[itrc];
        for value in [
            &mut pools.ldew_rain,
            &mut pools.ldew_snow,
            &mut pools.wdsrf,
            &mut pools.wetwat,
            &mut pools.surface_residue,
            &mut pools.subsurface_residue,
            &mut pools.canopy_solid,
            &mut pools.surface_solid,
            &mut pools.subsurface_solid,
            &mut pools.waterstorage_solid,
            &mut pools.scv,
            &mut pools.waterstorage,
            &mut pools.leaf_water_moles,
        ] {
            if *value < 0.0 {
                *value = 0.0;
            }
        }
        for layers in [
            &mut pools.wliq_soisno,
            &mut pools.wice_soisno,
            &mut pools.solid_soisno,
        ] {
            for value in layers.iter_mut() {
                if *value < 0.0 {
                    *value = 0.0;
                }
            }
        }
    }
}

/// `write_land_material_restart`（含 `material_forcing_write_restart` 的计数）：把材料
/// 预报量追加进一个已写好的陆面时间重启（`patch`/`soilsnow` 维已在）。没有输运材料时
/// 只写空事务（见 `colm_init::write_empty_land_material_transaction`）。
///
/// 写之前先做上游的状态检查（[`validate_land_material_restart_state`]），写出的是归零舍入负值
/// 之后的值。上游同时改了内存里的状态；调用方的状态在这里是只读的，内存那一侧由运行时在
/// 写续跑的那一步之后做（[`clamp_restart_dust_after_step`]）。
pub fn write_land_material_restart(
    path: &Path,
    set: &MaterialSet,
    states: &[&PatchMaterialState],
    aquifer_mixing_water_mm: f64,
    cache: Option<&ForcingCache<'_>>,
    check: &RestartStateCheck<'_>,
) -> Result<()> {
    let transport: Vec<usize> = set.transport_indices().collect();
    if transport.is_empty() {
        colm_init::write_empty_land_material_transaction(path, aquifer_mixing_water_mm)?;
    } else {
        validate_land_material_restart_state(set, states, check)?;
        let clamped: Vec<PatchMaterialState> = states
            .iter()
            .map(|&state| {
                let mut state = state.clone();
                clamp_land_material_restart_dust(set, &mut state);
                state
            })
            .collect();
        let states: Vec<&PatchMaterialState> = clamped.iter().collect();
        let states = states.as_slice();
        let mut file =
            netcdf::append(path).with_context(|| format!("cannot reopen {}", path.display()))?;
        let ntransport = transport.len();
        put_scalar_i32(&mut file, "mt_land_restart_complete", 0)?;
        put_scalar_i32(
            &mut file,
            "mt_land_restart_schema",
            LAND_MATERIAL_RESTART_SCHEMA,
        )?;
        put_scalar_i32(
            &mut file,
            "mt_land_transport_count",
            i32::try_from(ntransport)?,
        )?;
        put_scalar_f64(
            &mut file,
            "mt_aquifer_mixing_water_mm",
            aquifer_mixing_water_mm,
        )?;
        ensure_dimension(
            &mut file,
            "mt_land_descriptor_field",
            DESCRIPTOR_IDENTITY_WIDTH,
        )?;
        ensure_dimension(&mut file, "mt_land_transport", ntransport)?;
        let identity: Vec<i32> = set.descriptor_identity().into_iter().flatten().collect();
        put_array_i32(
            &mut file,
            "mt_land_descriptor_identity",
            &["mt_land_transport", "mt_land_descriptor_field"],
            &identity,
        )?;
        let patch_field = |field: PatchField| -> Vec<f64> {
            states
                .iter()
                .flat_map(|state| transport.iter().map(move |&itrc| field(&state.pools[itrc])))
                .collect()
        };
        for (name, field) in &CANOPY_FIELDS {
            put_array_f64(
                &mut file,
                name,
                &["patch", "mt_land_transport"],
                &patch_field(*field),
            )?;
        }
        for (name, field) in LAYER_FIELDS {
            let mut values = Vec::with_capacity(states.len() * SOISNO_LAYERS * transport.len());
            for state in states {
                for slot in 0..SOISNO_LAYERS {
                    for &itrc in &transport {
                        values.push(field(&state.pools[itrc])[slot]);
                    }
                }
            }
            put_array_f64(
                &mut file,
                name,
                &["patch", "soilsnow", "mt_land_transport"],
                &values,
            )?;
        }
        put_array_f64(
            &mut file,
            "mt_wa",
            &["patch", "mt_land_transport"],
            &patch_field(|p| p.wa),
        )?;
        let reference: Vec<f64> = states.iter().map(|state| state.aquifer_ref_water).collect();
        put_array_f64(&mut file, "mt_aquifer_ref_water", &["patch"], &reference)?;
        put_array_f64(
            &mut file,
            "mt_aquifer_ref_mass",
            &["patch", "mt_land_transport"],
            &patch_field(|p| p.aquifer_ref_mass),
        )?;
        for (name, field) in &TAIL_FIELDS {
            put_array_f64(
                &mut file,
                name,
                &["patch", "mt_land_transport"],
                &patch_field(*field),
            )?;
        }
        put_scalar_i32(&mut file, "mt_forcing_cache_schema", FORCING_CACHE_SCHEMA)?;
        let nvars = cache.map_or(0, |cache| cache.nvars);
        put_scalar_i32(&mut file, "mt_forcing_cache_count", i32::try_from(nvars)?)?;
        if let Some(cache) = cache.filter(|cache| cache.nvars > 0) {
            anyhow::ensure!(
                cache.precip.len() == states.len() * cache.nmaterials,
                "material forcing cache shape mismatch at restart write"
            );
            anyhow::ensure!(
                cache
                    .precip
                    .iter()
                    .chain(cache.vapor)
                    .all(|v| v.is_finite()),
                "non-finite material forcing cache at restart write"
            );
            ensure_dimension(
                &mut file,
                "mt_forcing_id_field",
                crate::spatial::material_forcing::ID_WIDTH,
            )?;
            ensure_dimension(&mut file, "mt_forcing_id_var", cache.nvars + 1)?;
            ensure_dimension(&mut file, "mt_forcing_species", cache.nmaterials)?;
            put_array_i32(
                &mut file,
                "mt_forcing_cache_identity",
                &["mt_forcing_id_var", "mt_forcing_id_field"],
                &cache.identity,
            )?;
            put_array_f64(
                &mut file,
                "mt_forcing_precip_last",
                &["patch", "mt_forcing_species"],
                cache.precip,
            )?;
            put_array_f64(
                &mut file,
                "mt_forcing_vapor_last",
                &["patch", "mt_forcing_species"],
                cache.vapor,
            )?;
            put_array_f64(
                &mut file,
                "mt_forcing_precip_reliable",
                &["patch", "mt_forcing_species"],
                cache.reliable,
            )?;
        }
        put_scalar_i32(&mut file, "mt_land_restart_complete", 1)?;
        file.close()
            .with_context(|| format!("cannot close {}", path.display()))?;
    }
    Ok(())
}

/// `read_land_material_restart` 的判定（`loaded_restart`）：已提交、schema 一致、输运材料个数与
/// 描述符指纹都一致。
pub fn land_material_restart_loadable(restart: &colm_init::RestartFile, set: &MaterialSet) -> bool {
    let transport: Vec<usize> = set.transport_indices().collect();
    let scalar = |name: &str| -> Option<i64> {
        restart
            .integers(name)
            .ok()
            .and_then(|values| values.first().copied())
    };
    let identity_matches = || -> bool {
        let Ok(stored) = restart.integers("mt_land_descriptor_identity") else {
            return false;
        };
        let expected: Vec<i64> = set
            .descriptor_identity()
            .into_iter()
            .flatten()
            .map(i64::from)
            .collect();
        stored == expected.as_slice()
    };
    scalar("mt_land_restart_complete") == Some(1)
        && scalar("mt_land_restart_schema") == Some(i64::from(LAND_MATERIAL_RESTART_SCHEMA))
        && scalar("mt_land_transport_count") == Some(transport.len() as i64)
        && (transport.is_empty() || identity_matches())
}

/// `material_forcing_read_restart`：续跑读到了材料事务（`loadable`）时，校验强迫缓存的
/// schema、计数与指纹，返回这些 patch 的 `(precip, vapor, reliable)`（`[patch * nmaterials + itrc]`）；
/// 没有强迫变量时返回 `None`。schema 1 没有 `reliable` 行，返回 `None`，由调用方按可靠处理。
/// `read_forcing_cache` 的返回值：`(precip, vapor, reliable)`。schema 1 的重启没有
/// `reliable` 行，第三项为 `None`（按可靠处理）。
pub type ForcingCacheRestart = (Vec<f64>, Vec<f64>, Option<Vec<f64>>);

pub fn read_forcing_cache(
    restart: &colm_init::RestartFile,
    loadable: bool,
    nvars: usize,
    identity: &[i32],
) -> Result<Option<ForcingCacheRestart>> {
    if !loadable {
        return Ok(None);
    }
    let scalar = |name: &str| -> Option<i64> {
        restart
            .integers(name)
            .ok()
            .and_then(|values| values.first().copied())
    };
    let (schema, count) = (
        scalar("mt_forcing_cache_schema"),
        scalar("mt_forcing_cache_count"),
    );
    let schema = match (schema, count) {
        (None, None) => {
            anyhow::ensure!(
                nvars == 0,
                "old material restart lacks last-valid forcing cache; cannot reconstruct it"
            );
            return Ok(None);
        }
        (Some(schema), Some(count)) => {
            // schema 1 仍可读（`mt_forcing_read_restart` 的同一规则）。
            anyhow::ensure!(
                (schema == i64::from(FORCING_CACHE_SCHEMA) || schema == 1) && count == nvars as i64,
                "material forcing cache configuration differs from restart"
            );
            schema
        }
        _ => anyhow::bail!("incomplete or malformed material forcing cache restart"),
    };
    if nvars == 0 {
        return Ok(None);
    }
    let stored = restart
        .integers("mt_forcing_cache_identity")
        .context("incomplete or malformed material forcing cache restart")?;
    anyhow::ensure!(
        stored.len() == identity.len()
            && stored
                .iter()
                .zip(identity)
                .all(|(&a, &b)| a == i64::from(b)),
        "material forcing cache configuration differs from restart"
    );
    let precip = restart
        .floats("mt_forcing_precip_last")
        .context("incomplete or malformed material forcing cache restart")?
        .to_vec();
    let vapor = restart
        .floats("mt_forcing_vapor_last")
        .context("incomplete or malformed material forcing cache restart")?
        .to_vec();
    let reliable = if schema == 1 {
        None
    } else {
        Some(
            restart
                .floats("mt_forcing_precip_reliable")
                .context("incomplete or malformed material forcing cache restart")?
                .to_vec(),
        )
    };
    Ok(Some((precip, vapor, reliable)))
}

/// `read_land_material_restart` 的判定与读入：已提交（`complete = 1`）、schema 5、
/// 输运材料个数与描述符指纹都一致才读；否则返回 `None`，由调用方从水量冷启动
/// （上游打印 "Generic land material restart is legacy/incompatible"）。
pub fn read_land_material_restart(
    restart: &colm_init::RestartFile,
    set: &MaterialSet,
    patches: usize,
) -> Result<Option<Vec<PatchMaterialState>>> {
    let transport: Vec<usize> = set.transport_indices().collect();
    let matches = land_material_restart_loadable(restart, set);
    if !matches {
        return Ok(None);
    }
    let mut states: Vec<PatchMaterialState> = (0..patches)
        .map(|_| PatchMaterialState::allocated(set))
        .collect();
    if transport.is_empty() {
        return Ok(Some(states));
    }
    let n = transport.len();
    let read_patch =
        |name: &str, states: &mut [PatchMaterialState], set_value: PatchSetter| -> Result<()> {
            let values = restart.floats(name)?;
            anyhow::ensure!(values.len() == patches * n, "{name} has an unexpected size");
            for (patch, state) in states.iter_mut().enumerate() {
                for (k, &itrc) in transport.iter().enumerate() {
                    set_value(&mut state.pools[itrc], values[patch * n + k]);
                }
            }
            Ok(())
        };
    let setters: [(&str, PatchSetter); 19] = [
        ("mt_ldew_rain", |p, v| p.ldew_rain = v),
        ("mt_ldew_snow", |p, v| p.ldew_snow = v),
        ("mt_wa", |p, v| p.wa = v),
        ("mt_aquifer_ref_mass", |p, v| p.aquifer_ref_mass = v),
        ("mt_wdsrf", |p, v| p.wdsrf = v),
        ("mt_wetwat", |p, v| p.wetwat = v),
        ("mt_surface_residue", |p, v| p.surface_residue = v),
        ("mt_subsurface_residue", |p, v| p.subsurface_residue = v),
        ("mt_canopy_solid", |p, v| p.canopy_solid = v),
        ("mt_surface_solid", |p, v| p.surface_solid = v),
        ("mt_subsurface_solid", |p, v| p.subsurface_solid = v),
        ("mt_waterstorage_solid", |p, v| p.waterstorage_solid = v),
        ("mt_scv", |p, v| p.scv = v),
        ("mt_waterstorage", |p, v| p.waterstorage = v),
        ("mt_leaf_delta_e", |p, v| p.leaf_delta_e = v),
        ("mt_leaf_delta_b", |p, v| p.leaf_delta_b = v),
        ("mt_leaf_peclet", |p, v| p.leaf_peclet = v),
        ("mt_leaf_water_moles", |p, v| p.leaf_water_moles = v),
        ("mt_leaf_iso_storage", |p, v| p.leaf_iso_storage = v),
    ];
    for (name, setter) in setters {
        read_patch(name, &mut states, setter)?;
    }
    let layer_setters: [(&str, LayerSetter); 3] = [
        ("mt_wliq_soisno", |p| &mut p.wliq_soisno),
        ("mt_wice_soisno", |p| &mut p.wice_soisno),
        ("mt_solid_soisno", |p| &mut p.solid_soisno),
    ];
    for (name, layers) in layer_setters {
        let values = restart.floats(name)?;
        anyhow::ensure!(
            values.len() == patches * SOISNO_LAYERS * n,
            "{name} has an unexpected size"
        );
        for (patch, state) in states.iter_mut().enumerate() {
            for slot in 0..SOISNO_LAYERS {
                for (k, &itrc) in transport.iter().enumerate() {
                    layers(&mut state.pools[itrc])[slot] =
                        values[(patch * SOISNO_LAYERS + slot) * n + k];
                }
            }
        }
    }
    let reference = restart.floats("mt_aquifer_ref_water")?;
    anyhow::ensure!(
        reference.len() == patches,
        "mt_aquifer_ref_water has an unexpected size"
    );
    for (state, &value) in states.iter_mut().zip(reference) {
        state.aquifer_ref_water = value;
    }
    Ok(Some(states))
}

pub(crate) fn ensure_dimension(file: &mut netcdf::FileMut, name: &str, len: usize) -> Result<()> {
    match file.dimension(name) {
        Some(dimension) => {
            anyhow::ensure!(
                dimension.len() == len,
                "{name} already has {} entries, expected {len}",
                dimension.len()
            );
        }
        None => {
            file.add_dimension(name, len)?;
        }
    }
    Ok(())
}

pub(crate) fn put_scalar_i32(file: &mut netcdf::FileMut, name: &str, value: i32) -> Result<()> {
    let mut variable = match file.variable_mut(name) {
        Some(variable) => variable,
        None => file.add_variable::<i32>(name, &[])?,
    };
    variable.put_value(value, ())?;
    Ok(())
}

fn put_scalar_f64(file: &mut netcdf::FileMut, name: &str, value: f64) -> Result<()> {
    let mut variable = match file.variable_mut(name) {
        Some(variable) => variable,
        None => file.add_variable::<f64>(name, &[])?,
    };
    variable.put_value(value, ())?;
    Ok(())
}

pub(crate) fn put_array_f64(
    file: &mut netcdf::FileMut,
    name: &str,
    dims: &[&str],
    values: &[f64],
) -> Result<()> {
    let mut variable = match file.variable_mut(name) {
        Some(variable) => variable,
        None => file.add_variable::<f64>(name, dims)?,
    };
    variable.put_values(values, netcdf::Extents::All)?;
    Ok(())
}

pub(crate) fn put_array_i32(
    file: &mut netcdf::FileMut,
    name: &str,
    dims: &[&str],
    values: &[i32],
) -> Result<()> {
    let mut variable = match file.variable_mut(name) {
        Some(variable) => variable,
        None => file.add_variable::<i32>(name, dims)?,
    };
    variable.put_values(values, netcdf::Extents::All)?;
    Ok(())
}

#[cfg(test)]
#[path = "material_tests.rs"]
mod tests;
