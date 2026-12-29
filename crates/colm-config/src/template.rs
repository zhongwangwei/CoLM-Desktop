//! OpenBench-style self-documenting YAML templates for all 4 `case.kind` modes.

use crate::schema::CaseKind;

/// Render a ready-to-edit, Chinese-commented `colm/v1` YAML template with the chosen
/// `case.kind` active and all 4 geometry modes (`latlon`, `single_point`, `unstructured`,
/// `catchment`) documented as copy-paste-ready commented examples.
pub fn init_template(kind: CaseKind) -> String {
    let latlon_block = if kind == CaseKind::LatLon {
        r#"  # ----------------------------------------------------------------------------
  # [范例 A] kind: latlon —— 规则经纬度网格（区域 / 全球） [当前启用]
  # 对应 namelist: DEF_domain%*, DEF_GRIDBASED_lon/lat_res, DEF_HIST_lon/lat_res,
  #               DEF_nx_blocks, DEF_ny_blocks, (可选) DEF_file_mesh
  # ----------------------------------------------------------------------------
  latlon:
    domain: { south: 15.0, north: 55.0, west: 70.0, east: 140.0 }
    resolution: { dlon: 0.1, dlat: 0.1 }
    blocks: { nx: 36, ny: 18 }          # 可选，默认 36 x 18
    # mesh_file: ""                     # 可选；留空时由 mksrfdata 按 domain+resolution 自动生成"#
    } else {
        r#"  # ----------------------------------------------------------------------------
  # [范例 A] kind: latlon —— 规则经纬度网格（区域 / 全球）
  # 对应 namelist: DEF_domain%*, DEF_GRIDBASED_lon/lat_res, DEF_HIST_lon/lat_res,
  #               DEF_nx_blocks, DEF_ny_blocks, (可选) DEF_file_mesh
  # ----------------------------------------------------------------------------
  # latlon:
  #   domain: { south: 15.0, north: 55.0, west: 70.0, east: 140.0 }
  #   resolution: { dlon: 0.1, dlat: 0.1 }
  #   blocks: { nx: 36, ny: 18 }        # 可选，默认 36 x 18
  #   # mesh_file: ""                   # 可选；留空时由 mksrfdata 按 domain+resolution 自动生成"#
    };

    let single_point_block = if kind == CaseKind::SinglePoint {
        r#"  # ----------------------------------------------------------------------------
  # [范例 B] kind: single_point —— 单点站点模拟 [当前启用]
  # 对应 namelist: SITE_fsitedata, SITE_lon_location, SITE_lat_location, SITE_landtype
  # ----------------------------------------------------------------------------
  single_point:
    site_file: examples/Sitedata/AT-Neu_2010-2012_FLUXNET-CH4_site.nc
    # 若没有现成 site_file，可改为只给经纬度（由 site-new 从 rawdata 抽取）：
    # lon: 11.3175
    # lat: 47.1166
    # landtype: 10                      # 可选；不写则从站点文件/rawdata 自动读取
    met_file: examples/Forcing/AT-Neu_2010-2012_FLUXNET-CH4_Met.nc  # 可选"#
    } else {
        r#"  # ----------------------------------------------------------------------------
  # [范例 B] kind: single_point —— 单点站点模拟
  # 对应 namelist: SITE_fsitedata, SITE_lon_location, SITE_lat_location, SITE_landtype
  # ----------------------------------------------------------------------------
  # single_point:
  #   site_file: examples/Sitedata/AT-Neu_2010-2012_FLUXNET-CH4_site.nc
  #   # 若没有现成 site_file，可改为只给经纬度（由 site-new 从 rawdata 抽取）：
  #   # lon: 11.3175
  #   # lat: 47.1166
  #   # landtype: 10                    # 可选；不写则从站点文件/rawdata 自动读取
  #   # met_file: examples/Forcing/AT-Neu_2010-2012_FLUXNET-CH4_Met.nc  # 可选"#
    };

    let unstructured_block = if kind == CaseKind::Unstructured {
        r#"  # ----------------------------------------------------------------------------
  # [范例 C] kind: unstructured —— 非结构网格（如 MPAS / Voronoi / 全球多边形） [当前启用]
  # 对应 namelist: DEF_file_mesh, DEF_domain%*, DEF_nx_blocks, DEF_ny_blocks
  # ----------------------------------------------------------------------------
  unstructured:
    mesh_file: /shr03/CoLMruntime/mesh/grid_unstructured_example.nc  # 必填
    domain: { south: -90.0, north: 90.0, west: -180.0, east: 180.0 } # 可选；默认全球
    blocks: { nx: 36, ny: 18 }
    # hist_resolution: { dlon: 0.25, dlat: 0.25 }  # 可选：若将输出重插到经纬网格"#
    } else {
        r#"  # ----------------------------------------------------------------------------
  # [范例 C] kind: unstructured —— 非结构网格（如 MPAS / Voronoi / 全球多边形）
  # 对应 namelist: DEF_file_mesh, DEF_domain%*, DEF_nx_blocks, DEF_ny_blocks
  # ----------------------------------------------------------------------------
  # unstructured:
  #   mesh_file: /shr03/CoLMruntime/mesh/grid_unstructured_example.nc  # 必填
  #   domain: { south: -90.0, north: 90.0, west: -180.0, east: 180.0 } # 可选；默认全球
  #   blocks: { nx: 36, ny: 18 }
  #   # hist_resolution: { dlon: 0.25, dlat: 0.25 }  # 可选：若将输出重插到经纬网格"#
    };

    let catchment_block = if kind == CaseKind::Catchment {
        r#"  # ----------------------------------------------------------------------------
  # [范例 D] kind: catchment —— 流域单元网格（单元汇流 / 坡面侧向流） [当前启用]
  # 对应 namelist: DEF_CatchmentMesh_data, DEF_ElementNeighbour_file, DEF_domain%*
  # ----------------------------------------------------------------------------
  catchment:
    mesh_file: /shr03/CoLMruntime/catchment/basin_catchment_mesh.nc  # 必填
    # neighbour_file: ""                # 可选；留空默认与 mesh_file 相同（含邻接关系）
    domain: { south: 24.0, north: 36.0, west: 90.0, east: 122.0 }
    blocks: { nx: 36, ny: 18 }"#
    } else {
        r#"  # ----------------------------------------------------------------------------
  # [范例 D] kind: catchment —— 流域单元网格（单元汇流 / 坡面侧向流）
  # 对应 namelist: DEF_CatchmentMesh_data, DEF_ElementNeighbour_file, DEF_domain%*
  # ----------------------------------------------------------------------------
  # catchment:
  #   mesh_file: /shr03/CoLMruntime/catchment/basin_catchment_mesh.nc  # 必填
  #   # neighbour_file: ""              # 可选；留空默认与 mesh_file 相同（含邻接关系）
  #   domain: { south: 24.0, north: 36.0, west: 90.0, east: 122.0 }
  #   blocks: { nx: 36, ny: 18 }"#
    };

    let forcing_block = if kind.is_spatial() {
        r#"forcing:
  # 预设名见 CoLM 标准 forcing 模板（CMFDv2 / ERA5 / ERA5LAND / JRA3Q / GSWP3 / CRUJRA ...）
  preset: CMFDv2
  dir: /shr03/CoLM_Forcing/CMFDv2/Data_forcing_03hr_010deg
  regional: true
  # 或者直接引用已有 forcing.nml（与 preset / custom 互斥）：
  # file: /path/to/forcing.nml
  # 或者自定义新强迫数据集（与 preset / file 互斥）：
  # custom:
  #   dataset: MY_FORCING
  #   dir: /path/to/my_forcing
  #   startyr: 2010
  #   endyr: 2020
  #   dtime: [10800, 10800, 10800, 10800, 0, 10800, 10800, 10800]
  #   offset: [0, 0, 0, 0, 0, 0, 5400, 0]
  #   fprefix: ['Temp/t_', 'SHum/q_', 'Pres/p_', 'Prec/pr_', 'NULL', 'Wind/w_', 'SRad/sr_', 'LRad/lr_']
  #   vname: ['temp', 'shum', 'pres', 'prec', 'NULL', 'wind', 'srad', 'lrad']
  #   timelog: ['instant', 'instant', 'instant', 'backward', 'instant', 'instant', 'backward', 'instant']
  #   tintalgo: ['linear', 'linear', 'linear', 'uniform', 'NULL', 'linear', 'coszen', 'linear']
  # overrides:
  #   DEF_forcing%startyr: 1979"#
    } else {
        r#"# AT-Neu 的观测高度来自 examples/Forcingnml/AT-Neu.nml，换站时请同步修改。
forcing:
  overrides:
    DEF_forcing%HEIGHT_V: 3.0
    DEF_forcing%HEIGHT_T: 3.0
    DEF_forcing%HEIGHT_Q: 3.0
  # file: /path/to/forcing.nml"#
    };

    let spinup_block = if kind.is_spatial() {
        r#"  spinup:
    # 可选模式：
    #   - off           : 不做预热
    #   - inline        : 循环模拟开头的若干年，须将下方 segment 设为 none
    #   - shared_prefix : 预热至 12 月 31 日结束，正式模拟从次年 1 月 1 日零点开始
    mode: off
    # [范例 shared_prefix]
    # mode: shared_prefix
    # start: 2014-01-01
    # end: 2015-12-31
    # [范例 inline]
    # mode: inline
    # years: 1
    # repeat: 1"#
    } else {
        r#"  spinup:
    mode: inline
    years: 1
    repeat: 1
    # inline 需要 segment: none。也可改为 off 或 shared_prefix。
    # shared_prefix 需填 start 和 end，预热至 12 月 31 日结束，正式模拟从次年 1 月 1 日零点开始。"#
    };

    let subgrid = if kind.is_spatial() { "pft" } else { "lct" };
    let segment = if kind.is_spatial() { "yearly" } else { "none" };
    let data_prefix = if kind.is_spatial() { "" } else { "# " };
    let (start_year, end_year) = if kind.is_spatial() {
        (2016, 2016)
    } else {
        (2010, 2011)
    };
    let target = if kind.is_spatial() { "slurm" } else { "local" };

    format!(
        r#"# ==============================================================================
# CoLM-Desktop 统一声明式配置文件（OpenBench 风格，api_version: colm/v1）
# 支持命令:
#   colm-cli config validate <file.yaml>
#   colm-cli config render   <file.yaml>
#   colm-cli config run      <file.yaml> [--dry-run 1]
#   colm-cli config export   <case-dir> --out <file.yaml>
# ==============================================================================
api_version: colm/v1
name: my_colm_case

# 可选：继承基础模板（支持单个路径或路径列表，相对当前 YAML 解析）
# extends:
#   - base_cluster.yaml
#   - forcing_cmfdv2.yaml

# 1. 公共路径与基础数据目录
paths:
  root: ./colm_run
  {data_prefix}rawdata: /shr03/CoLMrawdata
  {data_prefix}runtime: /shr03/CoLMruntime

# 2. 算例类型、网格几何与物理方案
case:
  # 四选一，启用下面对应的专属配置块即可（严禁混填其他 kind 的专属块）：
  #   - latlon       : 规则经纬度网格（区域或全球）
  #   - single_point : 单点站点模拟
  #   - unstructured : 非结构网格（如 MPAS / Voronoi / 三角形网格）
  #   - catchment    : 流域/单元汇流网格
  kind: {}

{latlon_block}

{single_point_block}

{unstructured_block}

{catchment_block}

  # 通用地类、子网格、LAI 与物理开关（以上 4 种模式共用）
  land_cover: igbp                      # igbp | usgs
  subgrid: {subgrid}                         # lct | pft | pc
  land_cover_year: 2020
  lai:
    monthly: true
    change_yearly: false
    start_year: 2020
    end_year: 2020

  physics:
    runoff_scheme: 0                    # 0: TOPMODEL [默认/推荐，含地下径流与溶质淋溶], 1: VIC, 2: XinAnJiang, 3: SimpleVIC [注意: VSF 下无地下径流]
    topmodel_method: 0                  # 仅 runoff_scheme=0 使用（0/1/2）
    bgc:
      enabled: false
      # nitrif: true
      # fert: false
      # cn_init: /shr03/CoLMruntime/cnsteadystate.nc
    # soil_init: /shr03/CoLMruntime/soilstate.nc
    # riverlake:
    #   enabled: true
    #   regional: true
    #   file: /shr03/CoLMruntime/unitcatchment/grid_routing_data_06min.nc
    urban: false
    crop: false
    lateral_flow: false

  output:
    hist_freq: monthly                  # hourly | daily | monthly | yearly | none
    hist_groupby: year
    hist_mode: one
    restart_freq: yearly
    compress_level: 1
    hist_write_back: false
    hist_vars_out_default: true

  # 逃生舱：透传任意原生 CoLM namelist 字段（如 DEF_* / SITE_*）
  namelist_overrides: {{}}
    # DEF_Aerosol_Readin: false
    # DEF_USE_LULCC: false

# 3. 气象强迫
{forcing_block}

# 4. 时间窗口、预热与分段
time:
  greenwich: true
  timestep_s: 1800
{spinup_block}
  run:
    start: {start_year}-01-01
    end: {end_year}-12-31
    # start_sec: 0
    # end_sec: 86400
  segment: {segment}                       # none | yearly（大算例建议 yearly 自动串联）

# 5. 扩展模块（按需开启，不写即关闭）
modules: {{}}
  # cdr:                                # 自动生成 cdr.toml
  #   enabled: true
  #   pathways: [erw]
  #   erw:
  #     feedstock: {{ preset: Blue_Ridge_2_CaCO3, p80_um: 100.0, n_bins: 8, fractal_dim: 0.33, field_factor: 1.0 }}
  #     application: {{ mode: annual, rate_t_ha: 0.0, tillage_depth_m: 0.15, apply_day_of_year: 120, cropland_only: true }}
  #     soil:
  #       buffer_mode: cec_appelo
  #       wetting_mode: pore_scale
  #       soil_ph_file: /path/to/soil_chem.nc
  #       cec_file: /path/to/soil_chem.nc
  #     bgc_coupling: {{ enable_n_ph_coupling: true, enable_soc_ph_scaling: true, enable_soc_ca_stabilization: true }}
  #     river: {{ enabled: true, background_mode: full_solute, enable_degassing: true, enable_calcite_precip: true, background_file: /path/to/river_bg.nc }}
  #     output: {{ write_layered_diagnostics: true }}
  # hybrid: {{ ... }}                   # 自动生成 hybrid.toml
  # tuning:
  #   DEF_TUNING_CNFAC: 0.5

# 6. 可选：多组对照实验分叉（共享基线与 shared_prefix 预热，只写差异）
# experiments:
#   - id: erw
#     overrides:
#       modules.cdr.erw.application.rate_t_ha: 50.0
#       modules.cdr.erw.application.application_map_file: /path/to/rate_map.nc
#   - id: ctrl
#     overrides: {{}}

# 7. 执行引擎与调度
execution:
  engine: rust                          # rust | fortran
  preprocessors: rust                   # rust | fortran
  model_version: official               # official | <workspace-name>
  target: {target}                         # local | bare | slurm | pbs | lsf
  # host: land                          # 可选：远程 SSH 主机名
  # resources:
  #   partition: h3c
  #   nodes: 2
  #   ntasks_per_node: 1
  #   cpus_per_task: 128
  #   mem: 100G
  #   time: 3-00:00:00
  #   env:
  #     HDF5_USE_FILE_LOCKING: "FALSE"

# 8. 可选：参数敏感性 / 率定 Study（渲染为 study.json）
# study:
#   kind: tuning                        # uncertainty | tuning
#   method: differential-evolution      # oat | lhs | morris | differential-evolution
#   budget: {{ population: 24, generations: 30, jobs: 8 }}

# 9. 可选：观测评估（对应 colm-cli metrics）
# evaluation:
#   obs: examples/Observation/AT-Neu_2010-2012_FLUXNET-CH4_Flux.nc
#   corrected: true
#   vars: [Rnet, Qle, Qh, NEE]

# 10. 可选：后处理裁剪（对应 colm-cli history-subset）
# postprocess:
#   subset:
#     vars: [f_rnet, f_fevpa]
#     compress: 4
"#,
        kind.as_str()
    )
}
