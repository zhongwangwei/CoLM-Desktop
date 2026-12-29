//! Unified YAML schema (`api_version: colm/v1`) for CoLM-Desktop.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

pub const API_VERSION: &str = "colm/v1";

/// Accepts either a single string or a list of strings (used for `extends`).
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum OneOrMany<T> {
    One(T),
    Many(Vec<T>),
}

impl<T> OneOrMany<T> {
    pub fn into_vec(self) -> Vec<T> {
        match self {
            Self::One(item) => vec![item],
            Self::Many(items) => items,
        }
    }
}

/// Top-level OpenBench-style declarative configuration for CoLM-Desktop.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ColmConfig {
    pub api_version: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extends: Option<OneOrMany<String>>,
    pub paths: PathsConfig,
    pub case: CaseConfig,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forcing: Option<ForcingConfig>,
    pub time: TimeConfig,
    #[serde(default)]
    pub modules: ModulesConfig,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub experiments: Vec<ExperimentConfig>,
    #[serde(default)]
    pub execution: ExecutionConfig,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub study: Option<JsonValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evaluation: Option<EvaluationConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub postprocess: Option<PostprocessConfig>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PathsConfig {
    pub root: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rawdata: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<String>,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CaseKind {
    SinglePoint,
    #[serde(rename = "latlon", alias = "lonlat", alias = "lat_lon")]
    LatLon,
    Unstructured,
    Catchment,
}

impl CaseKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SinglePoint => "single_point",
            Self::LatLon => "latlon",
            Self::Unstructured => "unstructured",
            Self::Catchment => "catchment",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "single_point" | "single-point" | "point" | "site" => Some(Self::SinglePoint),
            "latlon" | "lonlat" | "lat_lon" | "grid" => Some(Self::LatLon),
            "unstructured" | "mpas" => Some(Self::Unstructured),
            "catchment" | "basin" => Some(Self::Catchment),
            _ => None,
        }
    }

    pub fn is_spatial(self) -> bool {
        !matches!(self, Self::SinglePoint)
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CaseConfig {
    pub kind: CaseKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latlon: Option<LatLonConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub single_point: Option<SinglePointConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unstructured: Option<UnstructuredConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catchment: Option<CatchmentConfig>,
    #[serde(default)]
    pub land_cover: LandCoverKind,
    #[serde(default)]
    pub subgrid: SubgridKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub land_cover_year: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lai: Option<LaiConfig>,
    #[serde(default)]
    pub physics: PhysicsConfig,
    #[serde(default)]
    pub output: OutputConfig,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub namelist_overrides: BTreeMap<String, JsonValue>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DomainBounds {
    pub south: f64,
    pub north: f64,
    pub west: f64,
    pub east: f64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Resolution {
    pub dlon: f64,
    pub dlat: f64,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Blocks {
    pub nx: u32,
    pub ny: u32,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LatLonConfig {
    pub domain: DomainBounds,
    pub resolution: Resolution,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocks: Option<Blocks>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh_file: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SinglePointConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lon: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lat: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landtype: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub met_file: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct UnstructuredConfig {
    pub mesh_file: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<DomainBounds>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocks: Option<Blocks>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hist_resolution: Option<Resolution>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CatchmentConfig {
    pub mesh_file: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub neighbour_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<DomainBounds>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocks: Option<Blocks>,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LandCoverKind {
    #[default]
    Igbp,
    Usgs,
}

impl LandCoverKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Igbp => "igbp",
            Self::Usgs => "usgs",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SubgridKind {
    #[default]
    Lct,
    Pft,
    Pc,
}

impl SubgridKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lct => "lct",
            Self::Pft => "pft",
            Self::Pc => "pc",
        }
    }

    pub fn fortran_label(self) -> &'static str {
        match self {
            Self::Lct => "LCT",
            Self::Pft => "PFT",
            Self::Pc => "PC",
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LaiConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monthly: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change_yearly: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_year: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_year: Option<i32>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PhysicsConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runoff_scheme: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topmodel_method: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bgc: Option<BgcConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub soil_init: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub riverlake: Option<RiverLakeConfig>,
    #[serde(default)]
    pub urban: bool,
    #[serde(default)]
    pub crop: bool,
    #[serde(default)]
    pub lateral_flow: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BgcConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nitrif: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fert: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cn_soy_fix_n: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cn_init: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RiverLakeConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub regional: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OutputConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hist_freq: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hist_groupby: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hist_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restart_freq: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compress_level: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hist_write_back: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hist_vars_out_default: Option<bool>,
    /// Bare DEF_hist_vars members. A nonempty list switches the default off.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hist_vars: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ForcingConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom: Option<CustomForcingConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub regional: Option<bool>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub overrides: BTreeMap<String, JsonValue>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CustomForcingConfig {
    pub dataset: String,
    pub dir: String,
    pub startyr: i32,
    #[serde(default = "default_one_u32")]
    pub startmo: u32,
    pub endyr: i32,
    #[serde(default = "default_twelve_u32")]
    pub endmo: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nvar: Option<usize>,
    pub dtime: Vec<i32>,
    #[serde(default)]
    pub offset: Vec<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub groupby: Option<String>,
    pub fprefix: Vec<String>,
    pub vname: Vec<String>,
    pub timelog: Vec<String>,
    pub tintalgo: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height_v: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height_t: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height_q: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub regional: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub regbnd: Option<[f64; 4]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leapyear: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub solarin_all_band: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latname: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lonname: Option<String>,
}

fn default_one_u32() -> u32 {
    1
}

fn default_twelve_u32() -> u32 {
    12
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TimeConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub greenwich: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestep_s: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spinup: Option<SpinupConfig>,
    pub run: TimeRange,
    #[serde(default)]
    pub segment: SegmentMode,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TimeRange {
    pub start: String,
    pub end: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_sec: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_sec: Option<u32>,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SpinupMode {
    #[default]
    Off,
    Inline,
    SharedPrefix,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SpinupConfig {
    #[serde(default)]
    pub mode: SpinupMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub years: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat: Option<u32>,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SegmentMode {
    #[default]
    None,
    Yearly,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ModulesConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cdr: Option<JsonValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hybrid: Option<JsonValue>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tuning: BTreeMap<String, JsonValue>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ExperimentConfig {
    pub id: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub overrides: BTreeMap<String, JsonValue>,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EngineKind {
    #[default]
    Rust,
    Fortran,
}

impl EngineKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::Fortran => "fortran",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionTarget {
    #[default]
    Local,
    Bare,
    Slurm,
    Pbs,
    Lsf,
}

impl ExecutionTarget {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Bare => "bare",
            Self::Slurm => "slurm",
            Self::Pbs => "pbs",
            Self::Lsf => "lsf",
        }
    }

    pub fn is_scheduler(self) -> bool {
        matches!(self, Self::Slurm | Self::Pbs | Self::Lsf)
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionConfig {
    #[serde(default)]
    pub engine: EngineKind,
    #[serde(default)]
    pub preprocessors: EngineKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kernel_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bin_dir: Option<String>,
    #[serde(default)]
    pub target: ExecutionTarget,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resources: Option<ResourcesConfig>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ResourcesConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partition: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nodes: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ntasks_per_node: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpus_per_task: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mem: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclude: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_script: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub directives: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EvaluationConfig {
    pub obs: String,
    #[serde(default)]
    pub corrected: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub vars: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_freq: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_coverage: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spinup_skip_years: Option<u32>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PostprocessConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subset: Option<SubsetConfig>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SubsetConfig {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub vars: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compress: Option<u32>,
}

fn default_true() -> bool {
    true
}
