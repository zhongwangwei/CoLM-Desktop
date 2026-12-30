//! Clip a runnable spatial landdata tree to a case-domain rectangle.
//!
//! This is the maintained Rust counterpart of `MOD_RegionClip.F90`.  A
//! clipped tree keeps the original pixel/block lattice and selects whole mesh
//! elements, just as the upstream routine does; it does not resample data.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{bail, ensure, Context, Result};
use netcdf::types::{FloatType, IntType, NcVariableType};

/// Geographic bounds used by the existing-surface-data clipping path.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpatialBounds {
    pub south: f64,
    pub north: f64,
    pub west: f64,
    pub east: f64,
}

impl SpatialBounds {
    fn validate(self) -> Result<()> {
        ensure!(
            self.south.is_finite()
                && self.north.is_finite()
                && self.west.is_finite()
                && self.east.is_finite(),
            "region bounds must be finite"
        );
        ensure!(
            (-90.0..=90.0).contains(&self.south)
                && (-90.0..=90.0).contains(&self.north)
                && self.south < self.north,
            "region latitude bounds must satisfy -90 <= south < north <= 90"
        );
        Ok(())
    }
}

#[derive(Debug, Clone)]
struct BlockSelection {
    elements: Vec<bool>,
    ids: HashSet<i64>,
}

/// Copy the selected elements and every dependent patch/PFT/urban vector from
/// a larger spatial surface-data tree.
///
/// The destination must not exist, so clipping cannot overwrite a runnable
/// landdata tree.
pub fn clip_existing_surface(
    source: impl AsRef<Path>,
    destination: impl AsRef<Path>,
    bounds: SpatialBounds,
) -> Result<()> {
    bounds.validate()?;
    let source = source.as_ref();
    let destination = destination.as_ref();
    ensure!(
        source.is_dir(),
        "existing landdata is not a directory: {}",
        source.display()
    );
    ensure!(
        !destination.exists(),
        "region-clip destination already exists: {}",
        destination.display()
    );
    ensure!(
        source.canonicalize()? != destination,
        "region-clip source and destination must differ"
    );

    let pixel = source.join("pixel.nc");
    let block = source.join("block.nc");
    ensure!(
        pixel.is_file(),
        "existing landdata is missing {}",
        pixel.display()
    );
    ensure!(
        block.is_file(),
        "existing landdata is missing {}",
        block.display()
    );
    let pixel_axes = read_pixel_axes(&pixel)?;
    let block_layout = read_block_layout(&block)?;
    let files = netcdf_files(source)?;
    ensure_mesh_indexes(source, &files)?;
    let topology_years: BTreeSet<_> = files
        .iter()
        .filter_map(|file| {
            let relative = file.strip_prefix(source).ok()?;
            if !mesh_block(relative) {
                return None;
            }
            relative
                .components()
                .nth(1)
                .map(|year| year.as_os_str().to_owned())
        })
        .collect();
    let selections = mesh_selections(source, &files, &pixel_axes, bounds)?;
    ensure!(
        !selections.is_empty()
            && selections
                .values()
                .any(|selection| selection.elements.iter().any(|&v| v)),
        "region bounds select no existing land elements"
    );

    std::fs::create_dir_all(destination)
        .with_context(|| format!("cannot create {}", destination.display()))?;
    std::fs::copy(&block, destination.join("block.nc"))?;
    std::fs::copy(&pixel, destination.join("pixel.nc"))?;

    for source_file in files {
        let relative = source_file.strip_prefix(source)?;
        if relative == Path::new("block.nc") || relative == Path::new("pixel.nc") {
            continue;
        }
        let target = destination.join(relative);
        if mesh_index(relative) {
            copy_file(&source_file, &target)?;
            continue;
        }
        let Some(key) = block_key(relative) else {
            continue;
        };
        let Some(selection) = selections.get(&key) else {
            continue;
        };
        if !selection.elements.iter().any(|&selected| selected) {
            continue;
        }
        if mesh_block(relative) {
            clip_mesh_block(&source_file, &target, &selection.elements)?;
            continue;
        }
        let masks = masks_for_vector(
            &source_file,
            source,
            relative,
            &key,
            &selection.ids,
            &topology_years,
        )?;
        if masks.is_empty() {
            continue;
        }
        clip_vector_file(&source_file, &target, &masks)?;
    }

    for source_file in netcdf_files(source)? {
        let relative = source_file.strip_prefix(source)?;
        if mesh_index(relative) {
            let target = destination.join(relative);
            update_mesh_counts(&target, &block_layout, &selections)?;
        }
    }
    Ok(())
}

fn netcdf_files(root: &Path) -> Result<Vec<PathBuf>> {
    fn visit(path: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
        for entry in
            std::fs::read_dir(path).with_context(|| format!("cannot list {}", path.display()))?
        {
            let entry = entry?;
            let path = entry.path();
            if path.is_dir() {
                visit(&path, files)?;
            } else if path.extension().is_some_and(|extension| extension == "nc") {
                files.push(path);
            }
        }
        Ok(())
    }

    let mut files = Vec::new();
    visit(root, &mut files)?;
    files.sort();
    Ok(files)
}

fn copy_file(source: &Path, target: &Path) -> Result<()> {
    let parent = target.parent().context("NetCDF target has no parent")?;
    std::fs::create_dir_all(parent)?;
    std::fs::copy(source, target)
        .with_context(|| format!("cannot copy {} to {}", source.display(), target.display()))?;
    Ok(())
}

fn mesh_selections(
    root: &Path,
    files: &[PathBuf],
    pixel: &PixelAxes,
    bounds: SpatialBounds,
) -> Result<HashMap<String, BlockSelection>> {
    let mut selections = HashMap::new();
    for file in files {
        let relative = file.strip_prefix(root)?;
        if !mesh_block(relative) {
            continue;
        }
        let key = block_key(relative).expect("mesh block has a block key");
        let selection = mesh_selection(file, pixel, bounds)?;
        if let Some(previous) = selections.insert(key.clone(), selection.clone()) {
            ensure!(
                previous.elements == selection.elements,
                "mesh topology differs between land-cover years for block {key}"
            );
        }
    }
    Ok(selections)
}

fn mesh_selection(file: &Path, pixel: &PixelAxes, bounds: SpatialBounds) -> Result<BlockSelection> {
    let input = netcdf::open(file).with_context(|| format!("cannot open {}", file.display()))?;
    let ids = values_i64(&input, "elmindex")?;
    let counts = values_i32(&input, "elmnpxl")?;
    let coordinates = values_i32(&input, "elmpixels")?;
    ensure!(
        ids.len() == counts.len(),
        "{} has inconsistent mesh vectors",
        file.display()
    );
    let mut offset = 0_usize;
    let mut selected = Vec::with_capacity(ids.len());
    for &count in &counts {
        let count = usize::try_from(count).context("mesh pixel count is negative")?;
        let width = count
            .checked_mul(2)
            .context("mesh coordinate count overflows")?;
        ensure!(
            offset + width <= coordinates.len(),
            "{} has truncated mesh coordinates",
            file.display()
        );
        let mut contains = false;
        for pair in coordinates[offset..offset + width].chunks_exact(2) {
            let x = usize::try_from(pair[0])?
                .checked_sub(1)
                .context("mesh longitude is zero")?;
            let y = usize::try_from(pair[1])?
                .checked_sub(1)
                .context("mesh latitude is zero")?;
            ensure!(
                x < pixel.lon_w.len() && y < pixel.lat_s.len(),
                "{} mesh pixel is outside pixel axes",
                file.display()
            );
            contains |= latitude_overlap(pixel.lat_s[y], pixel.lat_n[y], bounds)
                && longitude_overlap(pixel.lon_w[x], pixel.lon_e[x], bounds);
        }
        selected.push(contains);
        offset += width;
    }
    ensure!(
        offset == coordinates.len(),
        "{} has trailing mesh coordinates",
        file.display()
    );
    let ids = ids
        .iter()
        .zip(&selected)
        .filter_map(|(&id, &keep)| keep.then_some(id))
        .collect();
    Ok(BlockSelection {
        elements: selected,
        ids,
    })
}

fn read_pixel_axes(file: &Path) -> Result<PixelAxes> {
    let input = netcdf::open(file).with_context(|| format!("cannot open {}", file.display()))?;
    let lon_w = values_f64(&input, "lon_w")?;
    let lon_e = values_f64(&input, "lon_e")?;
    let lat_s = values_f64(&input, "lat_s")?;
    let lat_n = values_f64(&input, "lat_n")?;
    ensure!(
        lon_w.len() == lon_e.len() && lat_s.len() == lat_n.len(),
        "pixel coordinate edges have inconsistent dimensions"
    );
    Ok(PixelAxes {
        lon_w,
        lon_e,
        lat_s,
        lat_n,
    })
}

struct PixelAxes {
    lon_w: Vec<f64>,
    lon_e: Vec<f64>,
    lat_s: Vec<f64>,
    lat_n: Vec<f64>,
}

struct BlockLayout {
    lon_w: Vec<f64>,
    lat_s: Vec<f64>,
}

fn read_block_layout(file: &Path) -> Result<BlockLayout> {
    let input = netcdf::open(file).with_context(|| format!("cannot open {}", file.display()))?;
    Ok(BlockLayout {
        lon_w: values_f64(&input, "lon_w")?,
        lat_s: values_f64(&input, "lat_s")?,
    })
}

fn latitude_overlap(south: f64, north: f64, bounds: SpatialBounds) -> bool {
    south < bounds.north && north > bounds.south
}

fn longitude_overlap(west: f64, east: f64, bounds: SpatialBounds) -> bool {
    if same_longitude(bounds.west, bounds.east) || same_longitude(west, east) {
        return true;
    }
    longitude_intervals(west, east)
        .into_iter()
        .any(|(west, east)| {
            longitude_intervals(bounds.west, bounds.east)
                .into_iter()
                .any(|(left, right)| west < right && east > left)
        })
}

fn same_longitude(left: f64, right: f64) -> bool {
    (normalize_longitude(left) - normalize_longitude(right)).abs() < 1e-9
}

fn normalize_longitude(value: f64) -> f64 {
    let value = value.rem_euclid(360.0);
    if value >= 180.0 {
        value - 360.0
    } else {
        value
    }
}

fn longitude_intervals(west: f64, east: f64) -> Vec<(f64, f64)> {
    let west = normalize_longitude(west);
    let east = normalize_longitude(east);
    if west < east {
        vec![(west, east)]
    } else {
        vec![(west, 180.0), (-180.0, east)]
    }
}

fn mesh_index(relative: &Path) -> bool {
    relative.file_name().is_some_and(|name| name == "mesh.nc")
        && relative
            .parent()
            .and_then(Path::parent)
            .is_some_and(|parent| parent == Path::new("mesh"))
}

/// 上游 `MOD_RegionClip.F90:459-478` 的"必需输入"门控：甲烷要湖泊土壤碳
/// （`DEF_METHANE%allowlakeprod`）或空间 pH（`DEF_METHANE%use_spatial_ph`）时，源树
/// `soil/<year>/` 下对应 per-block 文件必须齐全，缺了就报出与上游同义的可操作错误，
/// 而不是让裁剪后的树在运行期才失败。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RegionRequirements {
    /// `Aggregation_LakeSoilC` 的产物（`lake_soilc_patches`）。
    pub lake_soilc: bool,
    /// `Aggregation_MethanePH` 的产物（`methane_ph_patches`）。
    pub spatial_ph: bool,
}

impl RegionRequirements {
    /// 两个开关都没开时不需要检查。
    pub fn is_empty(self) -> bool {
        !self.lake_soilc && !self.spatial_ph
    }
}

/// 上游 `MOD_Block.F90:590-617` 的块名（经向 `w|e` + 3 位、纬向 `s|n` + 2 位，如 `w180_s90`）。
fn block_suffix(relative: &Path) -> Option<String> {
    let stem = relative.file_stem()?.to_str()?;
    let mut parts = stem.rsplit('_');
    let latitude = parts.next()?;
    let longitude = parts.next()?;
    let digits = |text: &str| text.chars().all(|c| c.is_ascii_digit());
    let latitude_ok = latitude.len() == 3
        && matches!(latitude.as_bytes().first(), Some(b's' | b'n'))
        && digits(&latitude[1..]);
    let longitude_ok = longitude.len() == 4
        && matches!(longitude.as_bytes().first(), Some(b'w' | b'e'))
        && digits(&longitude[1..]);
    (latitude_ok && longitude_ok).then(|| format!("{longitude}_{latitude}"))
}

/// 检查裁剪源树的甲烷必需输入（上游 `MOD_RegionClip.F90:459-478`）。
///
/// 候选目录由上游同样会裁剪的土壤反照率 per-block 向量反推（`soil_s_v_alb_patches*`）——
/// 这样既不会把 `soil/` 下的无关子目录当成 LC 年，也不会在"看起来不是 landdata 树"的
/// 源上凭空报缺文件（那种源会在裁剪别处先失败）。
pub fn ensure_region_requirements(
    source: impl AsRef<Path>,
    requirements: RegionRequirements,
) -> Result<()> {
    if requirements.is_empty() {
        return Ok(());
    }
    let source = source.as_ref();
    let files = netcdf_files(source)?;
    const ANCHORS: [&str; 4] = [
        "soil_s_v_alb_patches",
        "soil_d_v_alb_patches",
        "soil_s_n_alb_patches",
        "soil_d_n_alb_patches",
    ];
    let mut candidates: BTreeMap<PathBuf, BTreeSet<String>> = BTreeMap::new();
    for file in &files {
        let relative = file.strip_prefix(source)?;
        let Some(parent) = relative.parent() else {
            continue;
        };
        let stem = relative.file_stem().and_then(|stem| stem.to_str());
        if !stem.is_some_and(|stem| ANCHORS.iter().any(|anchor| stem.starts_with(anchor))) {
            continue;
        }
        let entry = candidates.entry(parent.to_path_buf()).or_default();
        if let Some(suffix) = block_suffix(relative) {
            entry.insert(suffix);
        }
    }
    for (directory, suffixes) in candidates {
        for (name, required) in [
            ("lake_soilc_patches", requirements.lake_soilc),
            ("methane_ph_patches", requirements.spatial_ph),
        ] {
            if !required {
                continue;
            }
            if suffixes.is_empty() {
                // 不分支的源树：上游同样按无后缀文件名读写。
                let path = source.join(&directory).join(format!("{name}.nc"));
                ensure!(path.is_file(), "{}", missing_requirement(name, &path));
            } else {
                for suffix in &suffixes {
                    let path = source.join(&directory).join(format!("{name}_{suffix}.nc"));
                    ensure!(path.is_file(), "{}", missing_requirement(name, &path));
                }
            }
        }
    }
    Ok(())
}

fn missing_requirement(name: &str, path: &Path) -> String {
    let what = if name == "lake_soilc_patches" {
        "lake carbon"
    } else {
        "methane pH"
    };
    format!("Missing required {what}: {}", path.display())
}

/// 上游 `MOD_RegionClip.F90:73-83` 对每个 land-cover 年都要求 `mesh/<year>/mesh.nc`：
/// 先试 `mesh/<lc_year>/`，缺失再回退旧布局，最终 `clip_error('Missing mesh for requested
/// land-cover year ...')`。Rust 这条路径不选年份、直接复制整棵树，但"有 mesh 块文件却没有
/// `mesh.nc`"的树下游同样读不到 `nelm_blk`；按年份报出缺哪个文件，比让下游在聚合拓扑时
/// 才失败更可操作。这里只查索引本身，不规定哪些向量文件"必须"存在——那是各 case 开关
/// （如甲烷的 `lake_soilc_patches`）的知识，字段无关的 clipper 不持有。
fn ensure_mesh_indexes(source: &Path, files: &[PathBuf]) -> Result<()> {
    let mut years = BTreeSet::new();
    for file in files {
        let relative = file.strip_prefix(source)?;
        if !mesh_block(relative) {
            continue;
        }
        if let Some(year) = relative.components().nth(1) {
            years.insert(year.as_os_str().to_owned());
        }
    }
    for year in years {
        let index = source.join("mesh").join(&year).join("mesh.nc");
        ensure!(
            index.is_file(),
            "existing landdata is missing the mesh index {} for land-cover year {}; every mesh/<year>/ with block files needs mesh.nc",
            index.display(),
            Path::new(&year).display()
        );
    }
    Ok(())
}

fn mesh_block(relative: &Path) -> bool {
    relative
        .components()
        .next()
        .is_some_and(|component| component.as_os_str() == "mesh")
        && block_key(relative).is_some()
}

fn block_key(relative: &Path) -> Option<String> {
    let stem = relative.file_stem()?.to_str()?;
    let start = stem.rfind("_w").max(stem.rfind("_e"))?;
    let key = stem.get(start + 1..)?;
    key.contains('_').then(|| key.to_owned())
}

fn masks_for_vector(
    file: &Path,
    root: &Path,
    relative: &Path,
    block: &str,
    selected_elements: &HashSet<i64>,
    topology_years: &BTreeSet<std::ffi::OsString>,
) -> Result<BTreeMap<String, Vec<bool>>> {
    let input = netcdf::open(file).with_context(|| format!("cannot open {}", file.display()))?;
    let mut dimensions = HashSet::new();
    for variable in input.variables() {
        for dimension in variable.dimensions() {
            dimensions.insert(dimension.name());
        }
    }
    let mut masks = BTreeMap::new();
    for (dimension, pixelset) in [
        ("landelm", "landelm"),
        ("landpatch", "landpatch"),
        ("landhru", "landhru"),
        ("landpft", "landpft"),
        ("landurban", "landurban"),
        ("patch", "landpatch"),
        ("pft", "landpft"),
        ("urban", "landurban"),
    ] {
        if dimensions.contains(dimension) {
            masks.insert(
                dimension.to_owned(),
                pixelset_mask(
                    root,
                    relative,
                    pixelset,
                    block,
                    selected_elements,
                    topology_years,
                )?,
            );
        }
    }
    Ok(masks)
}

fn pixelset_mask(
    root: &Path,
    relative: &Path,
    pixelset: &str,
    block: &str,
    selected: &HashSet<i64>,
    topology_years: &BTreeSet<std::ffi::OsString>,
) -> Result<Vec<bool>> {
    let mut year = relative
        .components()
        .nth(1)
        .map(|component| component.as_os_str())
        .context("blocked landdata file is missing its land-cover year")?;
    // RegionClip uses the LC epoch's patch/PFT masks for every static-LC LAI year.
    // With multiple epochs, only the matching year identifies an unambiguous topology.
    if relative.starts_with("LAI") && !topology_years.contains(year) {
        ensure!(
            topology_years.len() == 1,
            "{} has no matching land-cover topology; cannot select its {pixelset} records from multiple land-cover years: {:?}",
            relative.display(), topology_years
        );
        year = topology_years.first().expect("one topology year");
    }
    let path = root
        .join(pixelset)
        .join(year)
        .join(format!("{pixelset}_{block}.nc"));
    ensure!(
        path.is_file(),
        "{} needs {} to select its {pixelset} records",
        relative.display(),
        path.display()
    );
    let input = netcdf::open(&path).with_context(|| format!("cannot open {}", path.display()))?;
    Ok(values_i64(&input, "eindex")?
        .into_iter()
        .map(|element| selected.contains(&element))
        .collect())
}

fn clip_mesh_block(source: &Path, target: &Path, element_mask: &[bool]) -> Result<()> {
    let input =
        netcdf::open(source).with_context(|| format!("cannot open {}", source.display()))?;
    let ids = values_i64(&input, "elmindex")?;
    let counts = values_i32(&input, "elmnpxl")?;
    let coordinates = values_i32(&input, "elmpixels")?;
    ensure!(
        ids.len() == counts.len() && ids.len() == element_mask.len(),
        "{} has inconsistent mesh vectors",
        source.display()
    );
    let mut output_ids = Vec::new();
    let mut output_counts = Vec::new();
    let mut output_coordinates = Vec::new();
    let mut offset = 0_usize;
    for ((&id, &count), &keep) in ids.iter().zip(&counts).zip(element_mask) {
        let count = usize::try_from(count).context("mesh pixel count is negative")?;
        let width = count
            .checked_mul(2)
            .context("mesh coordinate count overflows")?;
        ensure!(
            offset + width <= coordinates.len(),
            "{} has truncated mesh coordinates",
            source.display()
        );
        if keep {
            output_ids.push(id);
            output_counts.push(i32::try_from(count)?);
            output_coordinates.extend_from_slice(&coordinates[offset..offset + width]);
        }
        offset += width;
    }
    ensure!(
        offset == coordinates.len(),
        "{} has trailing mesh coordinates",
        source.display()
    );
    let parent = target.parent().context("NetCDF target has no parent")?;
    std::fs::create_dir_all(parent)?;
    let mut output =
        netcdf::create(target).with_context(|| format!("cannot create {}", target.display()))?;
    output.add_dimension("element", output_ids.len())?;
    output.add_dimension("ncoor", 2)?;
    output.add_dimension("pixel", output_coordinates.len() / 2)?;
    output
        .add_variable::<i64>("elmindex", &["element"])?
        .put_values(&output_ids, ..)?;
    output
        .add_variable::<i32>("elmnpxl", &["element"])?
        .put_values(&output_counts, ..)?;
    output
        .add_variable::<i32>("elmpixels", &["pixel", "ncoor"])?
        .put_values(&output_coordinates, (.., ..))?;
    output.close()?;
    Ok(())
}

fn clip_vector_file(
    source: &Path,
    target: &Path,
    masks: &BTreeMap<String, Vec<bool>>,
) -> Result<()> {
    // A zero NetCDF dimension denotes an unlimited axis, not an empty subset.
    if masks.values().all(|mask| !mask.iter().any(|&keep| keep)) {
        return Ok(());
    }
    let input =
        netcdf::open(source).with_context(|| format!("cannot open {}", source.display()))?;
    let parent = target.parent().context("NetCDF target has no parent")?;
    std::fs::create_dir_all(parent)?;
    let mut output =
        netcdf::create(target).with_context(|| format!("cannot create {}", target.display()))?;
    let mut empty_axes = HashSet::new();
    for dimension in input.dimensions() {
        let name = dimension.name();
        let mut length = dimension.len();
        if let Some(mask) = masks.get(&name) {
            ensure!(
                mask.len() == length,
                "vector mask length does not match its NetCDF dimension"
            );
            length = mask.iter().filter(|&&selected| selected).count();
            if length == 0 {
                empty_axes.insert(name);
                continue;
            }
        }
        output.add_dimension(&name, length)?;
    }
    for variable in input.variables() {
        let name = variable.name();
        let dimensions = variable
            .dimensions()
            .iter()
            .map(|dimension| dimension.name())
            .collect::<Vec<_>>();
        if dimensions.iter().any(|name| empty_axes.contains(name)) {
            continue;
        }
        let shape = variable
            .dimensions()
            .iter()
            .map(|dimension| dimension.len())
            .collect::<Vec<_>>();
        let mask_axis = dimensions
            .iter()
            .enumerate()
            .filter_map(|(axis, dimension)| {
                masks.get(dimension).map(|mask| (axis, mask.as_slice()))
            })
            .collect::<Vec<_>>();
        ensure!(
            mask_axis.len() <= 1,
            "{} has a vector with more than one selected pixelset dimension",
            source.display()
        );
        write_variable(
            &variable,
            &mut output,
            &name,
            &dimensions,
            &shape,
            mask_axis.first().copied(),
        )?;
    }
    output.close()?;
    Ok(())
}

pub(crate) fn write_variable(
    variable: &netcdf::Variable<'_>,
    output: &mut netcdf::FileMut,
    name: &str,
    dimensions: &[String],
    shape: &[usize],
    mask_axis: Option<(usize, &[bool])>,
) -> Result<()> {
    let dimensions = dimensions.iter().map(String::as_str).collect::<Vec<_>>();
    macro_rules! write {
        ($type:ty) => {{
            let values = variable.get_values::<$type, _>(..)?;
            let values = clip_values(&values, shape, mask_axis);
            output
                .add_variable::<$type>(name, &dimensions)?
                .put_values(&values, ..)?;
            Ok(())
        }};
    }
    match variable.vartype() {
        NcVariableType::Float(FloatType::F64) => write!(f64),
        NcVariableType::Float(FloatType::F32) => write!(f32),
        NcVariableType::Char => write!(colm_ncchar::NcChar),
        NcVariableType::Int(IntType::I8) => write!(i8),
        NcVariableType::Int(IntType::I16) => write!(i16),
        NcVariableType::Int(IntType::I32) => write!(i32),
        NcVariableType::Int(IntType::I64) => write!(i64),
        NcVariableType::Int(IntType::U8) => write!(u8),
        NcVariableType::Int(IntType::U16) => write!(u16),
        NcVariableType::Int(IntType::U32) => write!(u32),
        NcVariableType::Int(IntType::U64) => write!(u64),
        kind => bail!("{} has unsupported NetCDF type {kind:?}", variable.name()),
    }
}

fn clip_values<T: Copy>(
    values: &[T],
    shape: &[usize],
    mask_axis: Option<(usize, &[bool])>,
) -> Vec<T> {
    let Some((axis, mask)) = mask_axis else {
        return values.to_vec();
    };
    let before = shape[..axis].iter().product::<usize>();
    let after = shape[axis + 1..].iter().product::<usize>();
    let selected = mask.iter().filter(|&&keep| keep).count();
    let mut result = Vec::with_capacity(before * selected * after);
    for outer in 0..before {
        let base = outer * mask.len() * after;
        for (index, &keep) in mask.iter().enumerate() {
            if keep {
                result.extend_from_slice(&values[base + index * after..base + (index + 1) * after]);
            }
        }
    }
    result
}

fn update_mesh_counts(
    file: &Path,
    blocks: &BlockLayout,
    selections: &HashMap<String, BlockSelection>,
) -> Result<()> {
    let mut output =
        netcdf::append(file).with_context(|| format!("cannot append {}", file.display()))?;
    let mut variable = output
        .variable_mut("nelm_blk")
        .with_context(|| format!("{} is missing nelm_blk", file.display()))?;
    let dimensions = variable
        .dimensions()
        .iter()
        .map(|dimension| dimension.name())
        .collect::<Vec<_>>();
    ensure!(dimensions.len() == 2, "nelm_blk must have two dimensions");
    ensure!(
        variable
            .dimensions()
            .iter()
            .all(|axis| match axis.name().as_str() {
                "xblk" => axis.len() == blocks.lon_w.len(),
                "yblk" => axis.len() == blocks.lat_s.len(),
                _ => false,
            }),
        "nelm_blk dimensions disagree with block coordinates"
    );
    let mut counts = vec![0_i32; variable.len()];
    for (y, &south) in blocks.lat_s.iter().enumerate() {
        for (x, &west) in blocks.lon_w.iter().enumerate() {
            let key = block_name(west, south);
            let count = selections
                .get(&key)
                .map(|selection| {
                    selection
                        .elements
                        .iter()
                        .filter(|&&selected| selected)
                        .count()
                })
                .unwrap_or(0);
            let index = match dimensions.as_slice() {
                [first, second] if first == "yblk" && second == "xblk" => {
                    y * blocks.lon_w.len() + x
                }
                [first, second] if first == "xblk" && second == "yblk" => {
                    x * blocks.lat_s.len() + y
                }
                _ => bail!("nelm_blk dimensions must be (yblk,xblk) or (xblk,yblk)"),
            };
            counts[index] = i32::try_from(count)?;
        }
    }
    variable.put_values(&counts, ..)?;
    output.close()?;
    Ok(())
}

fn block_name(west: f64, south: f64) -> String {
    let longitude = if west < 0.0 {
        format!("w{:03}", -west.floor() as i32)
    } else {
        format!("e{:03}", west.floor() as i32)
    };
    let latitude = if south < 0.0 {
        format!("s{:02}", -south.floor() as i32)
    } else {
        format!("n{:02}", south.floor() as i32)
    };
    format!("{longitude}_{latitude}")
}

fn values_f64(file: &netcdf::File, name: &str) -> Result<Vec<f64>> {
    let variable = file
        .variable(name)
        .with_context(|| format!("NetCDF file is missing {name}"))?;
    match variable.vartype() {
        NcVariableType::Float(FloatType::F64) => Ok(variable.get_values::<f64, _>(..)?),
        NcVariableType::Float(FloatType::F32) => Ok(variable
            .get_values::<f32, _>(..)?
            .into_iter()
            .map(f64::from)
            .collect()),
        kind => bail!("{name} must be floating point, got {kind:?}"),
    }
}

fn values_i32(file: &netcdf::File, name: &str) -> Result<Vec<i32>> {
    let variable = file
        .variable(name)
        .with_context(|| format!("NetCDF file is missing {name}"))?;
    match variable.vartype() {
        NcVariableType::Int(IntType::I32) => Ok(variable.get_values::<i32, _>(..)?),
        kind => bail!("{name} must be int32, got {kind:?}"),
    }
}

fn values_i64(file: &netcdf::File, name: &str) -> Result<Vec<i64>> {
    let variable = file
        .variable(name)
        .with_context(|| format!("NetCDF file is missing {name}"))?;
    match variable.vartype() {
        NcVariableType::Int(IntType::I64) => Ok(variable.get_values::<i64, _>(..)?),
        NcVariableType::Int(IntType::I32) => Ok(variable
            .get_values::<i32, _>(..)?
            .into_iter()
            .map(i64::from)
            .collect()),
        kind => bail!("{name} must be int64, got {kind:?}"),
    }
}

#[cfg(test)]
#[path = "region_tests.rs"]
mod tests;
