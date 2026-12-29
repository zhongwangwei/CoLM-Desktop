//! 河道续跑文件 `<case>_restart_gridriver_<date>_lc<year>.nc`（`READ/WRITE_GridRiverLakeTimeVars`）。
//!
//! schema 2（无水库、材料）：标记、`gridriver_ucatch_identity`、
//! `wdsrf_ucat`、`veloc_riv`、`acctime_rnof`、`acc_rnof_uc`、`volwater_ucat`；
//! 开堤防时再加 `levsto`（`gridriver_restart_feature_levee = 1`），开分汊时再加
//! `wdsrf_ucat_prev`（无路径时可省略），区域内有路径时再加 `bif_path_signature`、`pth_veloc`、`pth_momen`
//! （`gridriver_restart_feature_bifurcation = 1`）。

use std::path::Path;

use anyhow::{bail, ensure, Context, Result};

use super::network::RiverNetwork;
use super::reservoir::Reservoir;
use super::{BifurcationState, RiverHistory, RiverState};

const SCHEMA: i32 = 2;
const IDENTITY_VERSION: f64 = 1.0;

fn read_vector(file: &netcdf::File, name: &str, n: usize, path: &Path) -> Result<Vec<f64>> {
    let values = file
        .variable(name)
        .with_context(|| format!("{} has no {name}", path.display()))?
        .get_values::<f64, _>(..)
        .with_context(|| format!("cannot read {name} from {}", path.display()))?;
    ensure!(
        values.len() == n,
        "{name} in {} has {} values for {n} unit catchments",
        path.display(),
        values.len()
    );
    Ok(values)
}

/// 读回河道状态（冷启动文件与续跑文件同形）。
///
/// 开水库时（`reservoir` 非空）读 `volresv`，并按 `validate_gridriver_reservoir_identity`
/// 核对逐水库的 `(版本, dam_seq)`。
pub fn read_river_state(
    path: &Path,
    network: &RiverNetwork,
    reservoir: Option<&Reservoir>,
) -> Result<RiverState> {
    let file = netcdf::open(path).with_context(|| format!("cannot open {}", path.display()))?;
    let n = network.len();
    let scalar_i32 = |name: &str| -> Result<i32> {
        let values = file
            .variable(name)
            .with_context(|| format!("{} has no {name}", path.display()))?
            .get_values::<i32, _>(..)?;
        values
            .first()
            .copied()
            .with_context(|| format!("{name} in {} is empty", path.display()))
    };
    ensure!(
        scalar_i32("gridriver_restart_schema")? == SCHEMA,
        "{} is not a schema-2 GridRiverLake restart",
        path.display()
    );
    ensure!(
        scalar_i32("gridriver_restart_complete")? == 1,
        "{} is an uncommitted GridRiverLake restart",
        path.display()
    );
    let bifurcation_flag = scalar_i32("gridriver_restart_feature_bifurcation")?;
    ensure!(
        bifurcation_flag == 0 || bifurcation_flag == 1,
        "{} has an invalid bifurcation feature flag",
        path.display()
    );
    let levee_flag = scalar_i32("gridriver_restart_feature_levee")?;
    ensure!(
        levee_flag == 0 || levee_flag == 1,
        "{} has an invalid levee feature flag",
        path.display()
    );
    // `validate_gridriver_ucatch_identity`：网络必须与写续跑时相同。
    let identity = file
        .variable("gridriver_ucatch_identity")
        .with_context(|| format!("{} has no gridriver_ucatch_identity", path.display()))?
        .get_values::<f64, _>(..)?;
    ensure!(
        identity.len() == 4 * n,
        "{} was written for a different unit-catchment network",
        path.display()
    );
    for i in 0..n {
        let next = network.next[i];
        let next_id = if next >= 0 { next + 1 } else { next };
        ensure!(
            identity[4 * i] == IDENTITY_VERSION
                && identity[4 * i + 1] == f64::from(network.x[i])
                && identity[4 * i + 2] == f64::from(network.y[i])
                && identity[4 * i + 3] == f64::from(next_id),
            "{} was written for a different unit-catchment network (catchment {})",
            path.display(),
            i + 1
        );
    }
    let acctime = file
        .variable("acctime_rnof")
        .with_context(|| format!("{} has no acctime_rnof", path.display()))?
        .get_values::<f64, _>(..)?;
    let wdsrf = read_vector(&file, "wdsrf_ucat", n, path)?;
    let state = RiverState {
        veloc: read_vector(&file, "veloc_riv", n, path)?,
        acc_rnof: read_vector(&file, "acc_rnof_uc", n, path)?,
        volwater: read_vector(&file, "volwater_ucat", n, path)?,
        acctime_rnof: *acctime
            .first()
            .with_context(|| format!("acctime_rnof in {} is empty", path.display()))?,
        // `read_levee_restart`：标记为 1 时 `levsto` 必须在；标记为 0 时即使有也不读。
        levsto: if levee_flag == 1 {
            Some(read_vector(&file, "levsto", n, path)?)
        } else {
            None
        },
        levdph: None,
        qresv_ups_prev: match reservoir {
            Some(reservoir) if !reservoir.is_empty() => {
                // 旧续跑没有这个变量时从 0 起；级联水库只在有上游水库的单元流域才有非零值。
                match file.variable("qresv_ups_prev") {
                    Some(variable) => {
                        Some(variable.get_values::<f64, _>(..).with_context(|| {
                            format!("cannot read qresv_ups_prev from {}", path.display())
                        })?)
                    }
                    None => Some(vec![0.0; reservoir.len()]),
                }
            }
            _ => None,
        },
        volresv: match reservoir {
            Some(reservoir) if !reservoir.is_empty() => {
                let identity = file
                    .variable("gridriver_reservoir_identity")
                    .with_context(|| {
                        format!("{} has no gridriver_reservoir_identity", path.display())
                    })?
                    .get_values::<f64, _>(..)?;
                ensure!(
                    identity == reservoir.identity(),
                    "{} was written for a different reservoir table",
                    path.display()
                );
                Some(read_vector(&file, "volresv", reservoir.len(), path)?)
            }
            _ => None,
        },
        bifurcation: if bifurcation_flag == 1 {
            let matrix = |name: &str| -> Result<Vec<f64>> {
                file.variable(name)
                    .with_context(|| {
                        format!(
                            "{} declares bifurcation enabled but has no {name}",
                            path.display()
                        )
                    })?
                    .get_values::<f64, _>(..)
                    .with_context(|| format!("cannot read {name} from {}", path.display()))
            };
            // Fortran 与 colm-init 在区内没有分汊路径时省略上一子步水深。
            // RiverModel::new 仍核对实际路径签名，拒绝对有路径的网络加载空状态。
            let no_paths = file.dimension("bifurcation_pathway").is_none()
                && file.dimension("bifurcation_level").is_none()
                && file.dimension("bifurcation_signature_field").is_none()
                && ["pth_veloc", "pth_momen", "bif_path_signature"]
                    .iter()
                    .all(|name| file.variable(name).is_none());
            let wdsrf_prev = if no_paths && file.variable("wdsrf_ucat_prev").is_none() {
                wdsrf.clone()
            } else {
                read_vector(&file, "wdsrf_ucat_prev", n, path)?
            };
            ensure!(
                wdsrf_prev.iter().all(|w| w.is_finite() && *w >= 0.0),
                "GridRiverLake restart has invalid wdsrf_ucat_prev"
            );
            let levels = if no_paths {
                0
            } else {
                file.dimension("bifurcation_level")
                    .with_context(|| format!("{} has no bifurcation_level", path.display()))?
                    .len()
            };
            let path_data = |name: &str| {
                if no_paths {
                    Ok(Vec::new())
                } else {
                    matrix(name)
                }
            };
            Some(BifurcationState {
                levels,
                wdsrf_prev,
                veloc: path_data("pth_veloc")?,
                momen: path_data("pth_momen")?,
                signature: path_data("bif_path_signature")?,
            })
        } else {
            None
        },
        wdsrf,
    };
    if let Some(levsto) = &state.levsto {
        ensure!(
            levsto.iter().all(|v| v.is_finite() && *v >= 0.0),
            "levsto in {} contains a negative or non-finite value",
            path.display()
        );
    }
    if let Some(prev) = &state.qresv_ups_prev {
        ensure!(
            prev.iter().all(|v| v.is_finite() && *v >= 0.0),
            "qresv_ups_prev in {} contains a negative or non-finite value",
            path.display()
        );
    }
    ensure!(
        state.wdsrf.iter().all(|w| w.is_finite() && *w >= 0.0)
            && state.veloc.iter().all(|v| v.is_finite() && v.abs() <= 50.0)
            && state.acc_rnof.iter().all(|a| a.is_finite())
            && state.volwater.iter().all(|v| v.is_finite() && *v >= 0.0)
            && state.acctime_rnof.is_finite()
            && state.acctime_rnof >= 0.0,
        "invalid GridRiverLake restart base state in {}",
        path.display()
    );
    Ok(state)
}

/// 写河道续跑文件；先写 `gridriver_restart_complete = 0`，全部写完再改成 1。
pub fn write_river_state(
    path: &Path,
    network: &RiverNetwork,
    state: &RiverState,
    reservoir_identity: Option<&[f64]>,
    compression_level: u8,
) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("cannot create {}", parent.display()))?;
    }
    let n = network.len();
    let mut file =
        netcdf::create(path).with_context(|| format!("cannot create {}", path.display()))?;
    file.add_dimension("ucatch", n)?;
    for (name, value) in [
        ("gridriver_restart_schema", SCHEMA),
        ("gridriver_restart_complete", 0),
        (
            "gridriver_restart_feature_bifurcation",
            i32::from(state.bifurcation.is_some()),
        ),
        (
            "gridriver_restart_feature_levee",
            i32::from(state.levsto.is_some()),
        ),
    ] {
        file.add_variable::<i32>(name, &[])?
            .put_values(&[value], ..)?;
    }
    file.add_dimension("gridriver_ucatch_identity_field", 4)?;
    let mut identity = Vec::with_capacity(4 * n);
    for i in 0..n {
        let next = network.next[i];
        identity.extend([
            IDENTITY_VERSION,
            f64::from(network.x[i]),
            f64::from(network.y[i]),
            f64::from(if next >= 0 { next + 1 } else { next }),
        ]);
    }
    let vector = |file: &mut netcdf::FileMut,
                  name: &str,
                  dims: &[&str],
                  values: &[f64],
                  missing: bool|
     -> Result<()> {
        let mut variable = file.add_variable::<f64>(name, dims)?;
        if compression_level > 0 {
            variable.set_compression(i32::from(compression_level), false)?;
        }
        if missing {
            variable.put_attribute("missing_value", colm_core::MISSING)?;
        }
        variable.put_values(values, ..)?;
        Ok(())
    };
    vector(
        &mut file,
        "gridriver_ucatch_identity",
        &["ucatch", "gridriver_ucatch_identity_field"],
        &identity,
        false,
    )?;
    vector(&mut file, "wdsrf_ucat", &["ucatch"], &state.wdsrf, true)?;
    if let Some(bif) = &state.bifurcation {
        vector(
            &mut file,
            "wdsrf_ucat_prev",
            &["ucatch"],
            &bif.wdsrf_prev,
            true,
        )?;
    }
    vector(&mut file, "veloc_riv", &["ucatch"], &state.veloc, true)?;
    file.add_variable::<f64>("acctime_rnof", &[])?
        .put_values(&[state.acctime_rnof], ..)?;
    vector(&mut file, "acc_rnof_uc", &["ucatch"], &state.acc_rnof, true)?;
    // 水库：`reservoir` 维、`gridriver_reservoir_identity`、`volresv`（在 `volwater_ucat` 之前）。
    if let (Some(volresv), Some(identity)) = (&state.volresv, reservoir_identity) {
        if !volresv.is_empty() {
            file.add_dimension("reservoir", volresv.len())?;
            file.add_dimension("gridriver_reservoir_identity_field", 2)?;
            vector(
                &mut file,
                "gridriver_reservoir_identity",
                &["reservoir", "gridriver_reservoir_identity_field"],
                identity,
                false,
            )?;
            vector(&mut file, "volresv", &["reservoir"], volresv, true)?;
            if let Some(prev) = &state.qresv_ups_prev {
                vector(&mut file, "qresv_ups_prev", &["reservoir"], prev, true)?;
            }
        }
    }
    vector(
        &mut file,
        "volwater_ucat",
        &["ucatch"],
        &state.volwater,
        true,
    )?;
    if let Some(levsto) = &state.levsto {
        vector(&mut file, "levsto", &["ucatch"], levsto, true)?;
    }
    // `write_bifurcation_restart`：二维量用 `ncio_write_serial`（压缩、不带缺测属性）。
    if let Some(bif) = state.bifurcation.as_ref().filter(|b| !b.veloc.is_empty()) {
        let levels = bif.levels;
        ensure!(
            levels > 0 && bif.veloc.len() % levels == 0,
            "invalid bifurcation restart shape"
        );
        let paths = bif.veloc.len() / levels;
        file.add_dimension("bifurcation_signature_field", 4 + 3 * levels)?;
        file.add_dimension("bifurcation_level", levels)?;
        file.add_dimension("bifurcation_pathway", paths)?;
        for (name, dims, values) in [
            (
                "bif_path_signature",
                ["bifurcation_pathway", "bifurcation_signature_field"],
                &bif.signature,
            ),
            (
                "pth_veloc",
                ["bifurcation_pathway", "bifurcation_level"],
                &bif.veloc,
            ),
            (
                "pth_momen",
                ["bifurcation_pathway", "bifurcation_level"],
                &bif.momen,
            ),
        ] {
            vector(&mut file, name, &dims, values, false)?;
        }
    }
    file.variable_mut("gridriver_restart_complete")
        .context("the completion marker disappeared")?
        .put_values(&[1], ..)?;
    file.close()?;
    Ok(())
}

/// 河道 history 旁车的变量（`write_gridriverlake_hist_restart` 的默认路径）。
const HISTORY_FIELDS: [&str; 10] = [
    "hist_acctime_ucat",
    "hist_wdsrf_ucat",
    "hist_veloc_riv",
    "hist_discharge",
    "hist_floodarea",
    "hist_rivsto",
    "hist_fldsto",
    "hist_flddph",
    "hist_storge",
    "hist_sfcelv",
];

fn history_fields(history: &RiverHistory) -> [&Vec<f64>; 10] {
    [
        &history.acctime,
        &history.wdsrf,
        &history.veloc,
        &history.discharge,
        &history.floodarea,
        &history.rivsto,
        &history.fldsto,
        &history.flddph,
        &history.storge,
        &history.sfcelv,
    ]
}

/// 河道 history 旁车 `<陆面旁车基名>.river`（区间跨过重启且 `acctime_ucat` 有值时写）。
pub fn write_river_history(path: &Path, history: &RiverHistory) -> Result<()> {
    // 上游先 `mkdir -p` 再写（`MOD_HistAccRestart` 由 `write_restart` 建目录）；Rust 的
    // `.river` 旁车在**主重启之前**写，日期目录还不一定存在（实测新建算例的第一次日重启
    // 会因此报 netcdf error(13) 而不是写失败以外的线索）。
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("cannot create {}", parent.display()))?;
    }
    let n = history.acctime.len();
    let mut file =
        netcdf::create(path).with_context(|| format!("cannot create {}", path.display()))?;
    file.add_dimension("ucatch", n)?;
    let levee = history
        .levsto
        .iter()
        .zip(&history.levdph)
        .flat_map(|(s, d)| [("hist_levsto", s), ("hist_levdph", d)]);
    let bifout = history.bifout.iter().map(|b| ("hist_bifout", b));
    let reservoirs = history.acctime_resv.as_ref().map_or(0, Vec::len);
    let fields = HISTORY_FIELDS
        .iter()
        .copied()
        .zip(history_fields(history))
        .chain(levee)
        .chain(bifout);
    for (name, values) in fields {
        let mut variable = file.add_variable::<f64>(name, &["ucatch"])?;
        variable.put_attribute("missing_value", colm_core::MISSING)?;
        variable.put_values(values, ..)?;
    }
    // 水库累加（`reservoir` 维）。
    if reservoirs > 0 {
        file.add_dimension("reservoir", reservoirs)?;
        for (name, values) in [
            ("hist_acctime_resv", &history.acctime_resv),
            ("hist_volresv", &history.volresv),
            ("hist_qresv_in", &history.qresv_in),
            ("hist_qresv_out", &history.qresv_out),
        ] {
            let mut variable = file.add_variable::<f64>(name, &["reservoir"])?;
            variable.put_attribute("missing_value", colm_core::MISSING)?;
            variable.put_values(values.as_ref().expect("reservoir history"), ..)?;
        }
    }
    // 分汊路径的累加（`ncio_write_serial` 的二维量，不带缺测属性）。
    if let (Some(lev), Some(acctime)) = (
        &history.bifflw_lev,
        history.bifflw_acctime.as_ref().filter(|t| !t.is_empty()),
    ) {
        let paths = acctime.len();
        ensure!(
            !lev.is_empty() && lev.len() % paths == 0,
            "invalid bifurcation history shape"
        );
        file.add_dimension("bifurcation_level", lev.len() / paths)?;
        file.add_dimension("bifurcation_pathway", paths)?;
        file.add_dimension("bifurcation_history_scalar", 1)?;
        file.add_variable::<f64>(
            "hist_bifflw_lev",
            &["bifurcation_pathway", "bifurcation_level"],
        )?
        .put_values(lev, ..)?;
        file.add_variable::<f64>(
            "hist_bifflw_acctime",
            &["bifurcation_pathway", "bifurcation_history_scalar"],
        )?
        .put_values(acctime, ..)?;
    }
    file.close()?;
    Ok(())
}

/// 读回河道 history 旁车（`read_gridriverlake_hist_restart`，`strict`：十个量都必须在，
/// 开堤防时要求 `hist_levsto/levdph`，开分汊时要求 `hist_bifout`，
/// 有路径时再读 `hist_bifflw_lev/hist_bifflw_acctime`。`bifurcation = (路径数, 层数)`）。
pub fn read_river_history(
    path: &Path,
    n: usize,
    levee: bool,
    bifurcation: Option<(usize, usize)>,
    reservoirs: Option<usize>,
) -> Result<RiverHistory> {
    let file = netcdf::open(path).with_context(|| format!("cannot open {}", path.display()))?;
    let mut fields = HISTORY_FIELDS
        .iter()
        .map(|name| read_vector(&file, name, n, path))
        .collect::<Result<Vec<_>>>()?
        .into_iter();
    let mut next = || fields.next().expect("ten river-history fields");
    // 空路径与空水库表都只有内存中的空向量，文件中没有矩阵。
    let read_path = |name: &str, len: usize| {
        if len == 0 {
            Ok(Vec::new())
        } else {
            read_vector(&file, name, len, path)
        }
    };
    let read_resv = |name: &str| -> Result<Option<Vec<f64>>> {
        match reservoirs {
            Some(0) => Ok(Some(Vec::new())),
            Some(m) => Ok(Some(read_vector(&file, name, m, path)?)),
            None => Ok(None),
        }
    };
    Ok(RiverHistory {
        acctime: next(),
        wdsrf: next(),
        veloc: next(),
        discharge: next(),
        floodarea: next(),
        rivsto: next(),
        fldsto: next(),
        flddph: next(),
        storge: next(),
        sfcelv: next(),
        levsto: levee
            .then(|| read_vector(&file, "hist_levsto", n, path))
            .transpose()?,
        levdph: levee
            .then(|| read_vector(&file, "hist_levdph", n, path))
            .transpose()?,
        bifout: bifurcation
            .map(|_| read_vector(&file, "hist_bifout", n, path))
            .transpose()?,
        bifflw_lev: bifurcation
            .map(|(paths, levels)| read_path("hist_bifflw_lev", paths * levels))
            .transpose()?,
        bifflw_acctime: bifurcation
            .map(|(paths, _)| read_path("hist_bifflw_acctime", paths))
            .transpose()?,
        acctime_resv: read_resv("hist_acctime_resv")?,
        volresv: read_resv("hist_volresv")?,
        qresv_in: read_resv("hist_qresv_in")?,
        qresv_out: read_resv("hist_qresv_out")?,
    })
}

/// `RIVER_MATERIAL_RESTART_SCHEMA_VERSION`。
const RIVER_MATERIAL_SCHEMA: i32 = 2;

/// `write_material_restart`：在河道续跑文件末尾追加材料事务（先 `complete = 0`，网络元数据、
/// 逐材料的质量/待释放/累计输入/堤内池（有溶解度上限的另带固相），共享的 `acc_rnof_ref`，
/// history 累加行，最后写描述符并 `complete = 1`）。没有输运材料时写空事务。
/// `write_material_restart` 在只有 provider 材料（没有通用输运）时：提交一个空事务，
/// 以后加上输运材料的续跑能干净地冷启动，而不是把它当成写到一半的事务。
pub fn write_empty_river_materials(path: &Path) -> Result<()> {
    let mut file =
        netcdf::append(path).with_context(|| format!("cannot reopen {}", path.display()))?;
    let mut scalar = |name: &str, value: i32| -> Result<()> {
        match file.variable_mut(name) {
            Some(mut variable) => variable.put_values(&[value], ..)?,
            None => file
                .add_variable::<i32>(name, &[])?
                .put_values(&[value], ..)?,
        }
        Ok(())
    };
    scalar("mt_river_restart_complete", 0)?;
    scalar("mt_river_descriptor_count", 0)?;
    scalar("mt_river_restart_schema", RIVER_MATERIAL_SCHEMA)?;
    scalar("mt_river_restart_complete", 1)?;
    file.close()?;
    Ok(())
}

pub fn write_river_materials(
    path: &Path,
    network: &RiverNetwork,
    materials: &mut super::material::RiverMaterials,
    compression_level: u8,
) -> Result<()> {
    let identity = materials.set.descriptor_identity();
    let mut file =
        netcdf::append(path).with_context(|| format!("cannot reopen {}", path.display()))?;
    let scalar = |file: &mut netcdf::FileMut, name: &str, value: i32| -> Result<()> {
        match file.variable_mut(name) {
            Some(mut variable) => variable.put_values(&[value], ..)?,
            None => file
                .add_variable::<i32>(name, &[])?
                .put_values(&[value], ..)?,
        }
        Ok(())
    };
    if identity.is_empty() {
        scalar(&mut file, "mt_river_restart_complete", 0)?;
        scalar(&mut file, "mt_river_descriptor_count", 0)?;
        scalar(&mut file, "mt_river_restart_schema", RIVER_MATERIAL_SCHEMA)?;
        scalar(&mut file, "mt_river_restart_complete", 1)?;
        file.close()?;
        return Ok(());
    }
    materials.validate_for_restart()?;
    scalar(&mut file, "mt_river_restart_complete", 0)?;
    let vector = |file: &mut netcdf::FileMut, name: &str, values: &[f64]| -> Result<()> {
        let mut variable = file.add_variable::<f64>(name, &["ucatch"])?;
        if compression_level > 0 {
            variable.set_compression(i32::from(compression_level), false)?;
        }
        variable.put_attribute("missing_value", colm_core::MISSING)?;
        variable.put_values(values, ..)?;
        Ok(())
    };
    let n = network.len();
    vector(&mut file, "mt_numucat_meta", &vec![n as f64; n])?;
    let gdid = (0..n)
        .map(|i| network.grid_id(i) as f64)
        .collect::<Vec<_>>();
    vector(&mut file, "mt_ucat_gdid_meta", &gdid)?;
    let next = network
        .next
        .iter()
        .map(|&next| f64::from(if next >= 0 { next + 1 } else { next }))
        .collect::<Vec<_>>();
    vector(&mut file, "mt_ucat_next_meta", &next)?;
    let transport = materials.set.transport_indices().collect::<Vec<_>>();
    for &itrc in &transport {
        let material = &materials.set.materials[itrc];
        let name = material.name.trim();
        vector(&mut file, &format!("mt_mass_{name}"), &materials.mass[itrc])?;
        vector(
            &mut file,
            &format!("mt_inpbuf_{name}"),
            &materials.inp_buf[itrc],
        )?;
        vector(
            &mut file,
            &format!("mt_accinp_{name}"),
            &materials.acc_inp[itrc],
        )?;
        vector(
            &mut file,
            &format!("mt_levsto_{name}"),
            &materials.levsto[itrc],
        )?;
        if material.has_dissolved_limit() {
            let (solid, levsto_solid) = materials.solid.as_ref().context("solid pools")?;
            vector(&mut file, &format!("mt_solid_{name}"), &solid[itrc])?;
            vector(
                &mut file,
                &format!("mt_levsto_solid_{name}"),
                &levsto_solid[itrc],
            )?;
        }
    }
    vector(&mut file, "acc_rnof_ref", &materials.acc_rnof_ref)?;
    // 终点不满窗口时历史行已经被冲刷清零，续跑要用冲刷前的快照（`histsnap`）。
    let h = materials.history_for_restart();
    for &itrc in &transport {
        let name = materials.set.materials[itrc].name.trim().to_owned();
        vector(
            &mut file,
            &format!("mt_hist_stor_{name}"),
            &h.storage_mass[itrc],
        )?;
        vector(
            &mut file,
            &format!("mt_hist_levsto_{name}"),
            &h.levsto_mass[itrc],
        )?;
        vector(&mut file, &format!("mt_hist_out_{name}"), &h.out[itrc])?;
        vector(
            &mut file,
            &format!("mt_hist_bifout_{name}"),
            &h.bifout[itrc],
        )?;
    }
    vector(&mut file, "mt_hist_water_storage", &h.water_storage)?;
    vector(&mut file, "mt_hist_levsto_water", &h.levsto_water)?;
    vector(&mut file, "mt_hist_acctime", &h.acctime)?;
    file.add_dimension(
        "mt_river_descriptor_field",
        colm_core::material::DESCRIPTOR_IDENTITY_WIDTH,
    )?;
    file.add_dimension("mt_river_transport_material", identity.len())?;
    scalar(
        &mut file,
        "mt_river_descriptor_count",
        identity.len() as i32,
    )?;
    let flat = identity.iter().flatten().copied().collect::<Vec<i32>>();
    file.add_variable::<i32>(
        "mt_river_descriptor_identity",
        &["mt_river_transport_material", "mt_river_descriptor_field"],
    )?
    .put_values(&flat, ..)?;
    scalar(&mut file, "mt_river_restart_schema", RIVER_MATERIAL_SCHEMA)?;
    scalar(&mut file, "mt_river_restart_complete", 1)?;
    file.close()?;
    Ok(())
}

/// `read_material_restart`：续跑里有完整、描述符相符的河道材料事务就读回并返回真；没有提交标记
/// （旧格式或 mkinidata 写的初始续跑）、描述符不符时返回假（调用方按水量冷启动）。读回后
/// 当前配置下没有堤的单元流域把堤内池并回可见池。
pub fn read_river_materials(
    path: &Path,
    network: &RiverNetwork,
    levee: Option<&super::levee::Levee>,
    materials: &mut super::material::RiverMaterials,
    water_history: Option<&super::RiverHistory>,
) -> Result<bool> {
    let malformed = "malformed/incomplete river material restart descriptor metadata";
    let file = netcdf::open(path).with_context(|| format!("cannot open {}", path.display()))?;
    let Some(complete) = file.variable("mt_river_restart_complete") else {
        return Ok(false);
    };
    let complete: i32 = complete.get_value(..)?;
    ensure!(complete == 1, "{malformed}");
    let schema: i32 = file
        .variable("mt_river_restart_schema")
        .context(malformed)?
        .get_value(..)?;
    let count: i32 = file
        .variable("mt_river_descriptor_count")
        .context(malformed)?
        .get_value(..)?;
    ensure!((0..=1000).contains(&count), "{malformed}");
    let expected = materials.set.descriptor_identity();
    if schema != 1 && schema != RIVER_MATERIAL_SCHEMA {
        return Ok(false);
    }
    if count == 0 {
        return Ok(expected.is_empty());
    }
    let identity = file
        .variable("mt_river_descriptor_identity")
        .context(malformed)?
        .get_values::<i32, _>(..)?;
    ensure!(
        identity.len() == count as usize * colm_core::material::DESCRIPTOR_IDENTITY_WIDTH,
        "{malformed}"
    );
    let flat = expected.iter().flatten().copied().collect::<Vec<i32>>();
    if count as usize != expected.len() || identity != flat {
        return Ok(false);
    }
    let n = network.len();
    let vector = |name: &str, required: bool| -> Result<Option<Vec<f64>>> {
        match file.variable(name) {
            Some(variable) => {
                let values = variable.get_values::<f64, _>(..)?;
                ensure!(
                    values.len() == n,
                    "incomplete or malformed committed river material restart ({name})"
                );
                Ok(Some(values))
            }
            None if required => {
                bail!("incomplete or malformed committed river material restart ({name})")
            }
            None => Ok(None),
        }
    };
    let gdid = vector("mt_ucat_gdid_meta", true)?.expect("required");
    let next = vector("mt_ucat_next_meta", true)?.expect("required");
    let matches = (0..n).all(|i| {
        let expect_gdid = network.grid_id(i) as f64;
        let expect_next = if network.next[i] >= 0 {
            network.next[i] + 1
        } else {
            network.next[i]
        };
        gdid[i] == expect_gdid && next[i].round() as i32 == expect_next
    });
    ensure!(
        matches,
        "river/lake material restart belongs to a different catchment network"
    );
    let numucat = vector("mt_numucat_meta", true)?.expect("required");
    ensure!(
        numucat.iter().all(|&v| v.round() as usize == n),
        "river/lake material restart catchment-count metadata is inconsistent"
    );
    let transport = materials.set.transport_indices().collect::<Vec<_>>();
    for &itrc in &transport {
        let material = materials.set.materials[itrc].clone();
        let name = material.name.trim().to_owned();
        materials.mass[itrc] = vector(&format!("mt_mass_{name}"), true)?.expect("required");
        materials.inp_buf[itrc] = vector(&format!("mt_inpbuf_{name}"), true)?.expect("required");
        materials.levsto[itrc] = vector(&format!("mt_levsto_{name}"), true)?.expect("required");
        if schema >= 2 && material.has_dissolved_limit() {
            let (solid, levsto_solid) = materials.solid.as_mut().context("solid pools")?;
            solid[itrc] = vector(&format!("mt_solid_{name}"), true)?.expect("required");
            levsto_solid[itrc] =
                vector(&format!("mt_levsto_solid_{name}"), true)?.expect("required");
        }
        materials.acc_inp[itrc] = vector(&format!("mt_accinp_{name}"), true)?.expect("required");
    }
    materials.acc_rnof_ref = vector("acc_rnof_ref", true)?.expect("required");
    // 材料历史行：整组成套存在才恢复（上游 `hist_complete` 的逐变量探针）。重启落在窗口中间
    // 时续接这一窗，第一个记录才与不中断的运行一致；落在窗口边界上时调用方随后会按
    // `hist_acc_window_restored = .false.` 调 `drop_hist_window` 丢掉这份完整窗口。
    // 缺任何一行都整组不读：半套行配上整窗分母会算错均值，不如从重启处重开。
    let mut hist_complete = true;
    for &itrc in &transport {
        let name = materials.set.materials[itrc].name.trim().to_owned();
        for prefix in [
            "mt_hist_stor_",
            "mt_hist_levsto_",
            "mt_hist_out_",
            "mt_hist_bifout_",
        ] {
            hist_complete = hist_complete && file.variable(&format!("{prefix}{name}")).is_some();
        }
    }
    hist_complete = hist_complete
        && file.variable("mt_hist_water_storage").is_some()
        && file.variable("mt_hist_levsto_water").is_some();
    if hist_complete {
        for &itrc in &transport {
            let name = materials.set.materials[itrc].name.trim().to_owned();
            materials.history.storage_mass[itrc] =
                vector(&format!("mt_hist_stor_{name}"), true)?.expect("required");
            materials.history.levsto_mass[itrc] =
                vector(&format!("mt_hist_levsto_{name}"), true)?.expect("required");
            materials.history.out[itrc] =
                vector(&format!("mt_hist_out_{name}"), true)?.expect("required");
            materials.history.bifout[itrc] =
                vector(&format!("mt_hist_bifout_{name}"), true)?.expect("required");
        }
        materials.history.water_storage = vector("mt_hist_water_storage", true)?.expect("required");
        materials.history.levsto_water = vector("mt_hist_levsto_water", true)?.expect("required");
        // 老文件没有材料自己的时钟（上游过渡期）：退回水量历史时钟 `acctime_ucat`。
        materials.history.acctime = match file.variable("mt_hist_acctime") {
            Some(_) => vector("mt_hist_acctime", true)?.expect("required"),
            None => match water_history {
                Some(history) => history.acctime.clone(),
                None => vec![0.0; n],
            },
        };
    } else {
        materials.history.reset();
    }
    materials.validate_for_restart()?;
    // 当前配置下没有堤的单元流域：堤内池并回可见池（开了堤防才有 `has_levee`）。
    if let Some(levee) = levee {
        for i in 0..n {
            if levee.has[i] {
                continue;
            }
            for &itrc in &transport {
                materials.mass[itrc][i] += materials.levsto[itrc][i];
                materials.levsto[itrc][i] = 0.0;
                if materials.set.materials[itrc].has_dissolved_limit() {
                    if let Some((solid, levsto_solid)) = materials.solid.as_mut() {
                        solid[itrc][i] += levsto_solid[itrc][i];
                        levsto_solid[itrc][i] = 0.0;
                    }
                }
            }
        }
    }
    materials.validate_for_restart()?;
    Ok(true)
}
