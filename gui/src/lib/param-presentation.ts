//! 参数字段的用户界面名称与离散方案说明。
//!
//! case.nml 仍保存 CoLM 的原始键和值；这里仅负责展示。技术键放在 tooltip，
//! 主界面不再要求用户先学会 `DEF_*` 命名。方案标签必须带回原始值，便于与
//! 文档和旧 namelist 对照，也保证 onchange 写回的仍是精确 Fortran 字面量。

const pair = (zh: string, en: string) => Object.freeze([zh, en]);
const pick = (value: readonly string[] | undefined, lang: string) => value?.[lang === 'en' ? 1 : 0];

/** Convert a Fortran real literal into a value accepted by <input type="number">. */
export function fortranNumberInputValue(value: unknown) {
  let text = String(value ?? '').trim();
  if (!text) return null;
  text = text
    .replace(/_(?:[a-z]\w*|\d+)$/i, '')
    .replace(/d([+-]?\d+)$/i, 'e$1')
    .replace(/^([+-]?)\./, '$10.')
    .replace(/\.([eE]|$)/, '.0$1');
  return Number.isFinite(Number(text)) ? text : null;
}

const LABELS: Readonly<Record<string, readonly string[]>> = Object.freeze({
  SITE_fsitedata: pair('站点属性文件', 'Site-property file'),
  SITE_lon_location: pair('站点经度', 'Site longitude'),
  SITE_lat_location: pair('站点纬度', 'Site latitude'),
  SITE_landtype: pair('地表覆盖类型', 'Land-cover type'),
  USE_SITE_landtype: pair('从站点文件读取地表类型', 'Read land-cover type from site file'),
  USE_SITE_pctpfts: pair('从站点文件读取 PFT 比例', 'Read PFT fractions from site file'),
  USE_SITE_pctcrop: pair('从站点文件读取作物比例', 'Read crop fractions from site file'),
  USE_SITE_htop: pair('从站点文件读取植被高度', 'Read canopy height from site file'),
  USE_SITE_LAI: pair('从站点文件读取叶面积指数', 'Read leaf-area index from site file'),
  USE_SITE_lakedepth: pair('从站点文件读取湖泊深度', 'Read lake depth from site file'),
  USE_SITE_soilreflectance: pair(
    '从站点文件读取土壤反射率',
    'Read soil reflectance from site file',
  ),
  USE_SITE_soilparameters: pair('从站点文件读取土壤参数', 'Read soil parameters from site file'),
  USE_SITE_dbedrock: pair('从站点文件读取基岩深度', 'Read bedrock depth from site file'),
  USE_SITE_topography: pair('从站点文件读取地形', 'Read topography from site file'),
  USE_SITE_urban_geometry: pair('从站点文件读取城市几何参数', 'Read urban geometry from site file'),
  USE_SITE_urban_ecology: pair('从站点文件读取城市生态参数', 'Read urban ecology from site file'),
  USE_SITE_urban_radiation: pair(
    '从站点文件读取城市辐射参数',
    'Read urban radiation from site file',
  ),
  USE_SITE_urban_thermal: pair(
    '从站点文件读取城市热力参数',
    'Read urban thermal parameters from site file',
  ),
  USE_SITE_urban_human: pair(
    '从站点文件读取城市人为活动参数',
    'Read urban human-activity parameters from site file',
  ),
  USE_SITE_HistWriteBack: pair('站点输出回写', 'Write site history back'),
  USE_SITE_ForcingReadAhead: pair('强迫场预读', 'Read forcing ahead'),

  DEF_LC_YEAR: pair('地表数据年份', 'Land-data year'),
  DEF_SOIL_REFL_SCHEME: pair('土壤反照率来源', 'Soil-albedo source'),
  DEF_LAI_START_YEAR: pair('叶面积指数起始年', 'LAI start year'),
  DEF_LAI_END_YEAR: pair('叶面积指数结束年', 'LAI end year'),
  DEF_LAI_MONTHLY: pair('使用月尺度叶面积指数', 'Use monthly LAI'),
  DEF_LAI_CHANGE_YEARLY: pair('叶面积指数逐年变化', 'Vary LAI by year'),
  DEF_USE_LAIFEEDBACK: pair('启用叶面积指数反馈', 'Enable LAI feedback'),
  DEF_LULCC_SCHEME: pair('土地利用变化状态转移方案', 'Land-use-change transfer scheme'),

  DEF_USE_SoilInit: pair('使用土壤初始场', 'Use soil initial state'),
  DEF_file_SoilInit: pair('土壤初始场文件', 'Soil initial-state file'),
  DEF_USE_SnowInit: pair('使用积雪初始场', 'Use snow initial state'),
  DEF_file_SnowInit: pair('积雪初始场文件', 'Snow initial-state file'),
  DEF_USE_CN_INIT: pair('使用碳氮初始场', 'Use carbon-nitrogen initial state'),
  DEF_file_cn_init: pair('碳氮初始场文件', 'Carbon-nitrogen initial-state file'),
  DEF_USE_WaterTableInit: pair('使用地下水位初始场', 'Use water-table initial state'),
  DEF_file_WaterTable: pair('地下水位初始场文件', 'Water-table initial-state file'),

  DEF_Interception_scheme: pair('冠层截留方案', 'Canopy-interception scheme'),
  DEF_MATSIRO_CWCAP_SCALE: pair('MATSIRO 冠层持水容量系数', 'MATSIRO canopy-water capacity scale'),
  DEF_THERMAL_CONDUCTIVITY_SCHEME: pair('土壤热导率方案', 'Soil thermal-conductivity scheme'),
  DEF_USE_SUPERCOOL_WATER: pair('启用土壤过冷水', 'Enable supercooled soil water'),
  DEF_RSS_SCHEME: pair('土壤表面阻抗方案', 'Soil-surface resistance scheme'),
  DEF_Runoff_SCHEME: pair('产流方案', 'Runoff scheme'),
  DEF_VIC_OPT: pair('使用空间变化的 VIC 参数', 'Use spatially varying VIC parameters'),
  DEF_TOPMOD_method: pair('TOPMODEL 参数来源', 'TOPMODEL parameter source'),
  DEF_SPLIT_SOILSNOW: pair('分别计算裸土与积雪表面', 'Treat bare soil and snow separately'),
  DEF_VEG_SNOW: pair('启用植被积雪过程', 'Enable vegetation-snow process'),
  DEF_USE_VariablySaturatedFlow: pair('启用变饱和土壤水流', 'Enable variably saturated soil flow'),
  DEF_USE_BEDROCK: pair('启用基岩过程', 'Enable bedrock process'),
  DEF_USE_Campbell_SOIL_MODEL: pair('土壤水力模型', 'Soil-hydraulics model'),
  DEF_precip_phase_discrimination_scheme: pair('降水雨雪拆分方案', 'Rain–snow partitioning scheme'),
  DEF_USE_Dynamic_Lake: pair(
    '启用动态湖泊（湖 patch，非河道路由）',
    'Enable dynamic lake (lake patch, not river routing)',
  ),
  DEF_USE_Dynamic_Wetland: pair('启用动态湿地', 'Enable dynamic wetland'),

  DEF_USE_OZONESTRESS: pair('启用臭氧胁迫', 'Enable ozone stress'),
  DEF_USE_OZONEDATA: pair('读取臭氧数据', 'Read ozone data'),
  DEF_file_Ozone: pair('臭氧数据文件', 'Ozone-data file'),
  DEF_USE_SNICAR: pair('启用 SNICAR 积雪辐射模型', 'Enable SNICAR snow-radiation model'),
  DEF_Aerosol_Readin: pair('读取气溶胶数据', 'Read aerosol data'),
  DEF_Aerosol_Clim: pair('使用气溶胶气候态', 'Use aerosol climatology'),
  DEF_USE_SatelliteEmissivity: pair('使用卫星地表比辐射率', 'Use satellite surface emissivity'),
  DEF_HighResSoil: pair('高光谱土壤反照率', 'Hyperspectral soil albedo'),
  DEF_HighResVeg: pair('高光谱植被反射率', 'Hyperspectral vegetation reflectance'),
  DEF_PROSPECT: pair('启用 PROSPECT 叶片光学模型', 'Enable PROSPECT leaf optics'),
  DEF_NDEP_FREQUENCY: pair('氮沉降数据时间分辨率', 'Nitrogen-deposition frequency'),
  DEF_SSP: pair('未来 CO₂ 排放情景', 'Future CO₂ scenario'),
  DEF_USE_IRRIGATION: pair('启用灌溉', 'Enable irrigation'),
  DEF_IRRIGATION_ALLOCATION: pair('灌溉供水分配方案', 'Irrigation-water allocation scheme'),
  DEF_USE_NOSTRESSNITROGEN: pair('关闭氮胁迫', 'Disable nitrogen stress'),
  DEF_RSTFAC: pair('根区水分胁迫方案', 'Root-zone water-stress scheme'),
  DEF_USE_PLANTHYDRAULICS: pair('启用植物水力过程', 'Enable plant hydraulics'),
  DEF_USE_MEDLYNST: pair('启用 Medlyn 气孔导度', 'Enable Medlyn stomatal conductance'),
  DEF_USE_WUEST: pair('启用水分利用效率气孔方案', 'Enable WUE stomatal scheme'),
  GUI_STOMATAL_CONDUCTANCE_SCHEME: pair('气孔导度方案', 'Stomatal-conductance scheme'),
  // 整算例一个数：写了就盖过所有地类与植物类型的表值；按地类改的是下面的 `DEF_LC_GRADM` 一类。
  DEF_BALL_BERRY_GRADM: pair(
    'Ball–Berry 斜率 gradm（全部类型统一）',
    'Ball–Berry slope gradm (all types)',
  ),
  DEF_BALL_BERRY_BINTER: pair(
    'Ball–Berry 截距 binter（全部类型统一）',
    'Ball–Berry intercept binter (all types)',
  ),
  DEF_MEDLYN_G1: pair('Medlyn 斜率 g1（全部类型统一）', 'Medlyn slope g1 (all types)'),
  DEF_MEDLYN_G0: pair('Medlyn 截距 g0（全部类型统一）', 'Medlyn intercept g0 (all types)'),
  DEF_WUE_LAMBDA: pair(
    'WUE 边际水分成本 lambda（全部类型统一）',
    'WUE marginal water cost lambda (all types)',
  ),
  DEF_LC_HTOP0: pair('冠层顶部高度（m）', 'Canopy-top height (m)'),
  DEF_LC_HBOT0: pair('冠层底部高度（m）', 'Canopy-bottom height (m)'),
  DEF_LC_FVEG0: pair('植被覆盖度', 'Vegetation cover fraction'),
  DEF_LC_SAI0: pair('茎面积指数', 'Stem-area index'),
  DEF_LC_Z0MR: pair('粗糙度长度与冠层高度之比', 'Roughness-length to canopy-height ratio'),
  DEF_LC_DISPLAR: pair('零平面位移与冠层高度之比', 'Displacement-height to canopy-height ratio'),
  DEF_LC_SQRTDI: pair(
    '叶片特征尺寸倒平方根（m⁻⁰·⁵）',
    'Inverse square root of leaf dimension (m⁻⁰·⁵)',
  ),
  DEF_LC_CHIL: pair('叶倾角分布参数', 'Leaf-angle distribution parameter'),
  DEF_LC_RHOL_VIS: pair('绿叶可见光反射率', 'Green-leaf visible reflectance'),
  DEF_LC_RHOL_NIR: pair('绿叶近红外反射率', 'Green-leaf near-infrared reflectance'),
  DEF_LC_RHOS_VIS: pair('枯叶可见光反射率', 'Dead-leaf visible reflectance'),
  DEF_LC_RHOS_NIR: pair('枯叶近红外反射率', 'Dead-leaf near-infrared reflectance'),
  DEF_LC_TAUL_VIS: pair('绿叶可见光透射率', 'Green-leaf visible transmittance'),
  DEF_LC_TAUL_NIR: pair('绿叶近红外透射率', 'Green-leaf near-infrared transmittance'),
  DEF_LC_TAUS_VIS: pair('枯叶可见光透射率', 'Dead-leaf visible transmittance'),
  DEF_LC_TAUS_NIR: pair('枯叶近红外透射率', 'Dead-leaf near-infrared transmittance'),
  DEF_LC_VMAX25: pair(
    '25 ℃ 最大羧化速率（μmol m⁻² s⁻¹）',
    'Maximum carboxylation at 25 °C (μmol m⁻² s⁻¹)',
  ),
  DEF_LC_EFFCON: pair('光合量子效率', 'Photosynthetic quantum efficiency'),
  DEF_LC_C3C4: pair('光合途径', 'Photosynthetic pathway'),
  DEF_LC_RESPCP: pair('叶片呼吸比例', 'Leaf-respiration fraction'),
  DEF_LC_SHTI: pair('高温抑制斜率', 'High-temperature inhibition slope'),
  DEF_LC_SLTI: pair('低温抑制斜率', 'Low-temperature inhibition slope'),
  DEF_LC_TRDA: pair('气孔温度响应系数 A', 'Stomatal temperature coefficient A'),
  DEF_LC_TRDM: pair('气孔温度响应系数 M（K）', 'Stomatal temperature coefficient M (K)'),
  DEF_LC_TROP: pair('光合最适温度（K）', 'Photosynthetic optimum temperature (K)'),
  DEF_LC_HHTI: pair('高温抑制半响应温度（K）', 'High-temperature inhibition midpoint (K)'),
  DEF_LC_HLTI: pair('低温抑制半响应温度（K）', 'Low-temperature inhibition midpoint (K)'),
  DEF_LC_EXTKN: pair('叶氮垂直分配系数', 'Leaf-nitrogen extinction coefficient'),
  DEF_LC_D50: pair('50% 根系深度（cm）', '50% rooting depth (cm)'),
  DEF_LC_BETA: pair('根系分布形状参数', 'Root-profile shape parameter'),
  DEF_LC_GRADM: pair('Ball–Berry 斜率 gradm', 'Ball–Berry slope gradm'),
  DEF_LC_BINTER: pair('Ball–Berry 截距 binter', 'Ball–Berry intercept binter'),
  DEF_LC_G1: pair('Medlyn 斜率 g1', 'Medlyn slope g1'),
  DEF_LC_G0: pair('Medlyn 截距 g0', 'Medlyn intercept g0'),
  DEF_LC_LAMBDA: pair('WUE 边际水分成本 lambda', 'WUE marginal water cost lambda'),
  DEF_LC_KMAX_SUN: pair('阳叶最大导水率', 'Maximum sunlit-leaf conductance'),
  DEF_LC_KMAX_SHA: pair('阴叶最大导水率', 'Maximum shaded-leaf conductance'),
  DEF_LC_KMAX_XYL: pair('木质部最大导水率', 'Maximum xylem conductance'),
  DEF_LC_KMAX_ROOT: pair('根系最大导水率', 'Maximum root conductance'),
  DEF_LC_PSI50_SUN: pair(
    '阳叶 50% 失导水势（mm H₂O）',
    'Sunlit-leaf water potential at 50% loss (mm H₂O)',
  ),
  DEF_LC_PSI50_SHA: pair(
    '阴叶 50% 失导水势（mm H₂O）',
    'Shaded-leaf water potential at 50% loss (mm H₂O)',
  ),
  DEF_LC_PSI50_XYL: pair(
    '木质部 50% 失导水势（mm H₂O）',
    'Xylem water potential at 50% loss (mm H₂O)',
  ),
  DEF_LC_PSI50_ROOT: pair(
    '根系 50% 失导水势（mm H₂O）',
    'Root water potential at 50% loss (mm H₂O)',
  ),
  DEF_LC_CK: pair('水力脆弱性曲线形状参数', 'Hydraulic vulnerability-curve shape'),
  DEF_TUNING_ZLND: pair('土壤空气动力粗糙长度（m）', 'Soil aerodynamic roughness length (m)'),
  DEF_TUNING_ZSNO: pair('雪面空气动力粗糙长度（m）', 'Snow aerodynamic roughness length (m)'),
  DEF_TUNING_CSOILC: pair('冠层下土壤拖曳系数', 'Below-canopy soil drag coefficient'),
  DEF_TUNING_DEWMX: pair('冠层最大露水储量（mm）', 'Maximum canopy dew storage (mm)'),
  DEF_TUNING_CAPR: pair(
    '首层土温到地表温度调节因子',
    'First-layer-to-surface temperature tuning factor',
  ),
  DEF_TUNING_CNFAC: pair('Crank–Nicolson 权重', 'Crank–Nicolson weighting factor'),
  DEF_TUNING_SSI: pair('积雪不可排水饱和度比例', 'Irreducible snow-water saturation fraction'),
  DEF_TUNING_WIMP: pair('土壤不透水孔隙率阈值', 'Impermeable-soil porosity threshold'),
  DEF_TUNING_PONDMX: pair('最大地表积水深度（mm）', 'Maximum ponding depth (mm)'),
  DEF_TUNING_SMPMAX: pair(
    'Simple VIC 萎蔫土壤基质势（mm）',
    'Simple VIC wilting matric potential (mm)',
  ),
  DEF_TUNING_SMPMIN: pair('土壤基质势下限（mm）', 'Soil matric-potential lower limit (mm)'),
  DEF_TUNING_SMPMAX_HR: pair(
    '异养呼吸土壤水势上限（mm）',
    'Heterotrophic-respiration soil-potential upper limit (mm)',
  ),
  DEF_TUNING_SMPMIN_HR: pair(
    '异养呼吸土壤水势下限（mm）',
    'Heterotrophic-respiration soil-potential lower limit (mm)',
  ),
  DEF_TUNING_TRSMX0: pair('最大蒸腾速率（mm s⁻¹）', 'Maximum transpiration rate (mm s⁻¹)'),
  DEF_TUNING_WETWATMAX: pair(
    '湿地最大地表水储量（mm）',
    'Maximum wetland surface-water storage (mm)',
  ),
  DEF_TUNING_SOIL_ICE_IMPEDANCE: pair(
    '冻结土壤导水阻抗指数',
    'Frozen-soil hydraulic impedance exponent',
  ),
  DEF_TUNING_TOPMOD_DECAY: pair(
    'TOPMODEL 地下水位衰减系数（m⁻¹）',
    'TOPMODEL water-table decay coefficient (m⁻¹)',
  ),
  DEF_TUNING_SIMPLE_VIC_DS: pair('Simple VIC 基流比例 Ds', 'Simple VIC baseflow fraction Ds'),
  DEF_TUNING_SIMPLE_VIC_WS: pair('Simple VIC 基流阈值 Ws', 'Simple VIC baseflow threshold Ws'),
  DEF_TUNING_SNOW_COVER_EXPONENT: pair('积雪覆盖密度指数', 'Snow-cover density exponent'),
  DEF_TUNING_IRRIGATION_START_SEC: pair(
    '当地灌溉开始时刻（当天秒数）',
    'Local irrigation start time (second of day)',
  ),
  DEF_TUNING_IRRIGATION_DURATION_SEC: pair(
    '每日灌溉持续时间（s）',
    'Daily irrigation duration (s)',
  ),
  DEF_TUNING_IRRIGATION_MAX_DEPTH: pair(
    '灌溉土壤最大深度（m）',
    'Maximum irrigated soil depth (m)',
  ),
  DEF_TUNING_IRRIGATION_THRESHOLD_FRACTION: pair('灌溉触发阈值比例', 'Irrigation trigger fraction'),
  DEF_TUNING_IRRIGATION_SUPPLY_FRACTION: pair(
    '灌溉缺水补给比例',
    'Irrigation deficit supply fraction',
  ),
  DEF_TUNING_IRRIGATION_MIN_CPHASE: pair('灌溉起始作物阶段', 'First irrigated crop phase'),
  DEF_TUNING_IRRIGATION_MAX_CPHASE: pair(
    '灌溉结束作物阶段（不含）',
    'Exclusive last irrigated crop phase',
  ),
  DEF_TUNING_IRRIGATION_PONDMX: pair('稻田最大积水深度（mm）', 'Maximum paddy ponding depth (mm)'),
  DEF_TUNING_CROP_PLANTING_DAY: pair('作物种植日（年内日序）', 'Crop planting day (day of year)'),
  DEF_PH_CROOT_LATERAL_LENGTH: pair('粗根横向长度（m）', 'Coarse-root lateral length (m)'),
  DEF_PH_K_AXS: pair('根轴向水力导度系数', 'Root axial hydraulic-conductivity coefficient'),
  DEF_PH_FROOT_CARBON: pair('细根碳储量（g C m⁻²）', 'Fine-root carbon stock (g C m⁻²)'),
  DEF_PH_ROOT_RADIUS: pair('细根半径（m）', 'Fine-root radius (m)'),
  DEF_PH_ROOT_DENSITY: pair('根组织密度（g m⁻³）', 'Root tissue density (g m⁻³)'),
  DEF_PH_FROOT_LEAF: pair('细根叶片分配比', 'Fine-root to leaf allocation ratio'),
  DEF_PH_KRMAX: pair('最大根径向导度', 'Maximum root radial conductivity'),
  DEF_OZONE_KO3: pair('臭氧气孔阻力系数', 'Ozone stomatal-resistance coefficient'),
  DEF_DS_TEMP_LAPSE_RATE: pair('气温递减率（K m⁻¹）', 'Temperature lapse rate (K m⁻¹)'),
  DEF_DS_LONGWAVE_LAPSE_RATE: pair(
    '冰川长波辐射递减率（W m⁻² m⁻¹）',
    'Glacier longwave lapse rate (W m⁻² m⁻¹)',
  ),
  DEF_DS_LONGWAVE_LIMIT: pair('长波降尺度修正上限', 'Longwave downscaling correction limit'),
  DEF_DS_SHORTWAVE_LIMIT: pair('完整降尺度短波修正上限', 'Full-mode shortwave correction limit'),
  DEF_DS_SHORTWAVE_SIMPLE_LIMIT: pair(
    '简化降尺度短波修正上限',
    'Simple-mode shortwave correction limit',
  ),
  DEF_USE_SASU: pair('启用半解析预热', 'Enable semi-analytic spin-up'),
  DEF_USE_DiagMatrix: pair('输出生地化诊断矩阵', 'Output biogeochemical diagnostic matrix'),
  DEF_USE_PN: pair('启用脉冲加氮预热', 'Enable punctuated-N spin-up'),
  DEF_USE_FERT: pair('启用施肥', 'Enable fertilization'),
  DEF_FERT_SOURCE: pair('施肥数据来源', 'Fertilizer-data source'),
  DEF_USE_NITRIF: pair('启用硝化与反硝化', 'Enable nitrification and denitrification'),
  DEF_USE_CNSOYFIXN: pair('启用大豆固氮', 'Enable soybean nitrogen fixation'),
  DEF_USE_FIRE: pair('启用火灾过程', 'Enable fire process'),
  DEF_CheckEquilibrium: pair('检查水量平衡收敛', 'Check water-balance equilibrium'),

  DEF_URBAN_type_scheme: pair('城市分类体系', 'Urban classification'),
  DEF_URBAN_RUN: pair('启用城市模型', 'Enable urban model'),
  DEF_URBAN_BEM: pair('启用建筑能耗模型', 'Enable building-energy model'),
  DEF_URBAN_TREE: pair('模拟城市树木', 'Simulate urban trees'),
  DEF_URBAN_WATER: pair('模拟城市水体', 'Simulate urban water'),
  DEF_URBAN_LUCY: pair('启用 LUCY 人为热模型', 'Enable LUCY anthropogenic heat'),
  DEF_USE_CANYON_HWR: pair('计算街谷高宽比', 'Use canyon height-to-width ratio'),
  DEF_HighResUrban_albedo: pair('城市高光谱反照率', 'Hyperspectral urban albedo'),

  DEF_USE_Forcing_Downscaling: pair('完整地形强迫降尺度', 'Full topographic forcing downscaling'),
  DEF_USE_Forcing_Downscaling_Simple: pair(
    '简化地形强迫降尺度',
    'Simple topographic forcing downscaling',
  ),
  DEF_DS_HiresTopographyDataDir: pair(
    '高分辨率地形数据目录',
    'High-resolution topography directory',
  ),
  DEF_DS_precipitation_adjust_scheme: pair('降水降尺度方案', 'Precipitation-downscaling scheme'),
  DEF_DS_longwave_adjust_scheme: pair('长波辐射降尺度方案', 'Longwave-downscaling scheme'),
  DEF_USE_ClimForcing_for_Spinup: pair(
    '预热期循环使用气候态强迫',
    'Use climatological forcing for spin-up',
  ),
  DEF_USE_CBL_HEIGHT: pair('读取边界层高度', 'Read boundary-layer height'),

  DEF_USE_ISOTOPE: pair('启用同位素材料', 'Enable isotope materials'),
  DEF_USE_METHANE: pair('启用甲烷材料', 'Enable methane materials'),
  DEF_USE_SEDIMENT: pair('启用河道泥沙', 'Enable river sediment'),
  DEF_USE_NH4_LEACHING: pair('启用铵盐淋溶', 'Enable ammonium leaching'),
  DEF_ISOTOPE_SPECIES: pair('同位素物种', 'Isotope species'),
  DEF_ISOTOPE_PARAM_FILE: pair('同位素参数文件', 'Isotope parameter file'),
  DEF_METHANE_PARAM_FILE: pair('甲烷参数文件', 'Methane parameter file'),
  DEF_SOLUTE_NAMES: pair('溶质名称', 'Solute names'),
  DEF_SOLUTE_PARAM_FILES: pair('溶质参数文件', 'Solute parameter files'),
  DEF_SEDIMENT_PARAM_FILE: pair('泥沙参数文件', 'Sediment parameter file'),
  DEF_NH4_LEACHING: pair('铵盐淋溶模式', 'Ammonium leaching mode'),
  DEF_ISO_USE_FRACTIONATION: pair('启用同位素分馏', 'Enable isotope fractionation'),
  DEF_ISO_KINETIC_SCHEME: pair('气液动理分馏方案', 'Gas–liquid kinetic fractionation'),
  DEF_ISO_OPEN_WATER_KINETIC: pair('开阔水面动理分馏方案', 'Open-water kinetic fractionation'),
  DEF_ISO_SOIL_KINETIC: pair('土壤蒸发动理分馏方案', 'Soil-evaporation kinetic fractionation'),
  DEF_ISO_SOIL_DIFFUSION: pair('启用土壤液相扩散', 'Enable soil liquid diffusion'),
  DEF_ISO_SOIL_VAPOR_DIFFUSION: pair('启用土壤水汽扩散', 'Enable soil-vapor diffusion'),
  DEF_MT_USE_SOIL_INIT: pair('使用材料土壤初始场', 'Use material soil initial state'),
  DEF_MT_SOIL_INIT_FILE: pair('材料土壤初始场文件', 'Material soil initial-state file'),
  DEF_file_GIEMS: pair('GIEMS 卫星湿地数据', 'GIEMS satellite wetland data'),
  DEF_wetland_finundation_scheme: pair('甲烷湿地淹水范围来源', 'Methane wetland-inundation source'),
  'DEF_METHANE%inundation_mode': pair('甲烷淹水范围模式', 'Methane inundation mode'),
  'DEF_METHANE%enable_rice_paddy': pair('启用稻田甲烷过程', 'Enable rice-paddy methane'),
  'DEF_METHANE%only_wetland': pair('仅在湿地计算甲烷', 'Compute methane only on wetlands'),
  'DEF_METHANE%use_spatial_ph': pair('使用空间土壤 pH', 'Use spatial soil pH'),
  'DEF_METHANE%q10methane': pair('甲烷温度敏感性 Q10', 'Methane temperature sensitivity Q10'),
  'DEF_METHANE%use_biome_f_methane': pair(
    '按生物群系设置甲烷产率',
    'Use biome-specific methane yield',
  ),
  'DEF_METHANE%f_methane': pair('甲烷产率系数', 'Methane production-yield factor'),
  'DEF_METHANE%write_ch4_history': pair('输出甲烷历史变量', 'Write methane history variables'),
  'DEF_METHANE%ch4_history_vars': pair('甲烷历史变量集合', 'Methane history-variable set'),
  'DEF_METHANE%use_transient_atm_methane': pair(
    '使用瞬变大气甲烷浓度',
    'Use transient atmospheric methane',
  ),
  'DEF_METHANE%atm_methane_file': pair('大气甲烷浓度文件', 'Atmospheric methane file'),
  'DEF_METHANE%atm_methane_file_units': pair('大气甲烷浓度单位', 'Atmospheric methane units'),

  DEF_USE_GridRiverLakeFlow: pair('开启河湖汇流', 'Enable river-lake routing'),
  DEF_Reservoir_Method: pair('水库调度方案', 'Reservoir-operation scheme'),
  DEF_ReservoirPara_file: pair(
    '水库参数文件（留空读单元流域文件）',
    'Reservoir-parameter file (blank: unit-catchment file)',
  ),
  DEF_USE_EstimatedRiverDepth: pair('估算河道深度', 'Estimate river depth'),
  DEF_USE_LEVEE: pair('启用堤防过程', 'Enable levees'),
  DEF_USE_BIFURCATION: pair('启用分汊河道', 'Enable river bifurcation'),
  DEF_LANDONLY: pair('只保留陆地网格', 'Land cells only'),
  'DEF_METHANE%scale_factor_aere': pair('通气组织面积缩放系数', 'Aerenchyma area scale factor'),
  'DEF_METHANE%scale_factor_gasdiff': pair('气相扩散缩放系数', 'Gas-diffusion scale factor'),
  'DEF_METHANE%scale_factor_liqdiff': pair('液相扩散缩放系数', 'Liquid-diffusion scale factor'),
  DEF_AverageElementSize: pair('平均网格单元大小（km）', 'Average element size (km)'),
  DEF_BlockInfoFile: pair('分块信息文件', 'Block information file'),
  DEF_PIO_groupsize: pair('并行 IO 分组大小', 'Parallel IO group size'),
  DEF_nIO_eq_nBlock: pair('IO 进程数等于分块数', 'One IO process per block'),
  DEF_nx_blocks: pair('经向分块数', 'Blocks in longitude'),
  DEF_ny_blocks: pair('纬向分块数', 'Blocks in latitude'),
  DEF_file_mesh_filter: pair('网格过滤文件', 'Mesh filter file'),
  DEF_SUBGRID_SCHEME: pair('次网格方案名', 'Subgrid scheme name'),
  DEF_URBAN_geom_data: pair('城市几何数据来源', 'Urban geometry data source'),
  DEF_USE_BGC: pair('启用 BGC 碳氮循环', 'Enable BGC'),
  DEF_USE_IGBP: pair('使用 IGBP 地类', 'Use IGBP land cover'),
  DEF_USE_USGS: pair('使用 USGS 地类', 'Use USGS land cover'),
  DEF_USE_LCT: pair('次网格：按地类（LCT）', 'Subgrid: land cover types (LCT)'),
  DEF_USE_PFT: pair('次网格：植被功能型（PFT）', 'Subgrid: plant functional types (PFT)'),
  DEF_USE_PC: pair('次网格：植物群落（PC）', 'Subgrid: plant communities (PC)'),
  DEF_USE_LULCC: pair('启用土地利用变化（LULCC）', 'Enable land-use change (LULCC)'),
  DEF_file_VIC_OPT: pair('VIC 优化参数文件', 'VIC optimised-parameter file'),
  DEF_file_VIC_para: pair('VIC 参数文件', 'VIC parameter file'),
  DEF_file_snowaging: pair('积雪老化数据文件', 'Snow-aging data file'),
  DEF_file_snowoptics: pair('积雪光学数据文件', 'Snow-optics data file'),
  DEF_dir_forcing: pair('强迫场数据目录', 'Forcing data directory'),
  'DEF_forcing%dataset': pair('强迫场数据集', 'Forcing dataset'),
  'DEF_forcing%solarin_all_band': pair('短波为全波段', 'Shortwave is all-band'),
  'DEF_forcing%HEIGHT_mode': pair('观测高度方式', 'Observation-height mode'),
  'DEF_forcing%HEIGHT_V': pair('风速观测高度（m）', 'Wind observation height (m)'),
  'DEF_forcing%HEIGHT_T': pair('气温观测高度（m）', 'Temperature observation height (m)'),
  'DEF_forcing%HEIGHT_Q': pair('湿度观测高度（m）', 'Humidity observation height (m)'),
  'DEF_forcing%regional': pair('区域强迫场', 'Regional forcing'),
  'DEF_forcing%regbnd': pair('区域强迫场边界', 'Regional forcing bounds'),
  'DEF_forcing%has_missing_value': pair('数据含缺测值', 'Data has missing values'),
  'DEF_forcing%missing_value_name': pair('缺测值属性名', 'Missing-value attribute name'),
  'DEF_forcing%NVAR': pair('强迫变量个数', 'Number of forcing variables'),
  'DEF_forcing%startyr': pair('数据起始年', 'Data start year'),
  'DEF_forcing%startmo': pair('数据起始月', 'Data start month'),
  'DEF_forcing%endyr': pair('数据结束年', 'Data end year'),
  'DEF_forcing%endmo': pair('数据结束月', 'Data end month'),
  'DEF_forcing%dtime': pair('各变量时间间隔（秒）', 'Time step per variable (s)'),
  'DEF_forcing%offset': pair('各变量时间偏移（秒）', 'Time offset per variable (s)'),
  'DEF_forcing%nlands': pair('陆点数', 'Number of land points'),
  'DEF_forcing%leapyear': pair('数据含闰年', 'Data include leap years'),
  'DEF_forcing%data2d': pair('数据为二维', 'Data are 2-D'),
  'DEF_forcing%hightdim': pair('数据含高度维', 'Data have a height dimension'),
  'DEF_forcing%dim2d': pair('经纬度为二维数组', 'Lat/lon are 2-D arrays'),
  'DEF_forcing%latname': pair('纬度变量名', 'Latitude variable name'),
  'DEF_forcing%lonname': pair('经度变量名', 'Longitude variable name'),
  'DEF_forcing%groupby': pair('文件分组方式', 'File grouping'),
  'DEF_forcing%fprefix': pair('文件名前缀', 'File name prefixes'),
  'DEF_forcing%vname': pair('变量名', 'Variable names'),
  'DEF_forcing%timelog': pair('时间标记方式', 'Time-stamp convention'),
  'DEF_forcing%tintalgo': pair('时间插值方法', 'Time interpolation'),
  'DEF_forcing%CBL_fprefix': pair('边界层高度文件', 'Boundary-layer height file'),
  'DEF_forcing%CBL_vname': pair('边界层高度变量名', 'Boundary-layer height variable'),
  'DEF_forcing%CBL_tintalgo': pair('边界层高度插值方法', 'Boundary-layer height interpolation'),
  'DEF_forcing%CBL_dtime': pair('边界层高度时间间隔（秒）', 'Boundary-layer height time step (s)'),
  'DEF_forcing%CBL_offset': pair(
    '边界层高度时间偏移（秒）',
    'Boundary-layer height time offset (s)',
  ),
  'DEF_SOLUTE%unit_kind': pair('浓度单位类型', 'Concentration unit kind'),
  'DEF_SOLUTE%mol_weight': pair('摩尔质量（g/mol）', 'Molar mass (g/mol)'),
  DEF_ISO_REF_RATIO_H2_18O: pair('参考同位素比（H₂¹⁸O）', 'Reference ratio (H₂¹⁸O)'),
  DEF_ISO_INIT_DELTA_H2_18O: pair('初始 δ 值（H₂¹⁸O）', 'Initial delta (H₂¹⁸O)'),
  DEF_ISO_REF_RATIO_HDO: pair('参考同位素比（HDO）', 'Reference ratio (HDO)'),
  DEF_ISO_INIT_DELTA_HDO: pair('初始 δ 值（HDO）', 'Initial delta (HDO)'),
  'DEF_SOLUTE%init_conc': pair('初始浓度', 'Initial concentration'),
  'DEF_SOLUTE%precip_default_conc': pair('降水缺省浓度', 'Default precipitation concentration'),
  'DEF_SOLUTE%vapor_default_conc': pair('水汽缺省浓度', 'Default vapour concentration'),
  'DEF_SOLUTE%max_dissolved_conc': pair('最大溶解浓度', 'Maximum dissolved concentration'),
  'DEF_SOLUTE%decay_rate': pair('反应衰减速率', 'Reactive decay rate'),
  'DEF_SOLUTE%n2o_ef5': pair('间接 N2O 排放因子', 'Indirect N2O emission factor'),
  'DEF_SOLUTE%charge': pair('离子电荷', 'Ionic charge'),
  // 旧算例的参数文件仍可能用拆开前的组名；保留标签，迁移时只需改字段名。
  'DEF_MATERIAL%unit_kind': pair('浓度单位类型（旧）', 'Concentration unit kind (legacy)'),
  'DEF_MATERIAL%mol_weight': pair('摩尔质量（g/mol，旧）', 'Molar mass (g/mol, legacy)'),
  'DEF_MATERIAL%ref_ratio': pair('参考同位素比（旧）', 'Reference isotope ratio (legacy)'),
  'DEF_MATERIAL%init_delta': pair('初始 δ 值（旧）', 'Initial delta value (legacy)'),
  'DEF_MATERIAL%init_conc': pair('初始浓度（旧）', 'Initial concentration (legacy)'),
  'DEF_MATERIAL%precip_default_conc': pair(
    '降水缺省浓度（旧）',
    'Default precipitation concentration (legacy)',
  ),
  'DEF_MATERIAL%vapor_default_conc': pair(
    '水汽缺省浓度（旧）',
    'Default vapour concentration (legacy)',
  ),
  'DEF_MATERIAL%max_dissolved_conc': pair(
    '最大溶解浓度（旧）',
    'Maximum dissolved concentration (legacy)',
  ),
  'DEF_MATERIAL%reactive_decay_rate': pair('反应衰减速率（旧）', 'Reactive decay rate (legacy)'),
  'DEF_MATERIAL%charge': pair('离子电荷（旧）', 'Ionic charge (legacy)'),
  'DEF_METHANE%f_methane_tropical_peat': pair('甲烷产率：热带泥炭地', 'CH4 yield: tropical peat'),
  'DEF_METHANE%f_methane_tropical_floodplain': pair(
    '甲烷产率：热带洪泛区',
    'CH4 yield: tropical floodplain',
  ),
  'DEF_METHANE%f_methane_floodplain': pair('甲烷产率：洪泛土壤', 'CH4 yield: flooded soil'),
  'DEF_METHANE%f_methane_temperate_marsh': pair('甲烷产率：温带沼泽', 'CH4 yield: temperate marsh'),
  'DEF_METHANE%f_methane_boreal_fen': pair('甲烷产率：北方矿养泥炭', 'CH4 yield: boreal fen'),
  'DEF_METHANE%f_methane_boreal_bog': pair('甲烷产率：北方雨养泥炭', 'CH4 yield: boreal bog'),
  'DEF_METHANE%f_methane_rice_paddy': pair('甲烷产率：稻田', 'CH4 yield: rice paddy'),
  'DEF_METHANE%f_methane_upland_soil': pair('甲烷产率：旱地土壤', 'CH4 yield: upland soil'),
  'DEF_METHANE%use_biome_redoxlag': pair('按生物群系设置氧化还原滞后', 'Biome-specific redox lag'),
  'DEF_METHANE%redoxlag_tropical_peat': pair(
    '氧化还原滞后：热带泥炭地（天）',
    'Redox lag: tropical peat (days)',
  ),
  'DEF_METHANE%redoxlag_tropical_floodplain': pair(
    '氧化还原滞后：热带洪泛区（天）',
    'Redox lag: tropical floodplain (days)',
  ),
  'DEF_METHANE%redoxlag_temperate_marsh': pair(
    '氧化还原滞后：温带沼泽（天）',
    'Redox lag: temperate marsh (days)',
  ),
  'DEF_METHANE%redoxlag_boreal_fen': pair(
    '氧化还原滞后：北方矿养泥炭（天）',
    'Redox lag: boreal fen (days)',
  ),
  'DEF_METHANE%redoxlag_boreal_bog': pair(
    '氧化还原滞后：北方雨养泥炭（天）',
    'Redox lag: boreal bog (days)',
  ),
  'DEF_METHANE%redoxlag_rice_paddy': pair(
    '氧化还原滞后：稻田（天）',
    'Redox lag: rice paddy (days)',
  ),
  'DEF_METHANE%redoxlag_upland_soil': pair(
    '氧化还原滞后：旱地土壤（天）',
    'Redox lag: upland soil (days)',
  ),
  'DEF_METHANE%redoxlag': pair('氧化还原滞后（天）', 'Redox lag (days)'),
  'DEF_METHANE%redoxlag_vertical': pair(
    '新变干土层的产甲烷抑制滞后（天）',
    'Vertical redox lag (days)',
  ),
  'DEF_METHANE%use_vertical_redoxlag': pair('启用垂向氧化还原滞后', 'Enable vertical redox lag'),
  'DEF_METHANE%z0_methane_prod': pair('产甲烷深度衰减尺度（m）', 'Production depth e-folding (m)'),
  'DEF_METHANE%q10methane_base': pair(
    '产甲烷 Q10 参考温度（K）',
    'Production Q10 reference temperature (K)',
  ),
  'DEF_METHANE%q10lakebase': pair(
    '湖泊产甲烷参考温度（K）',
    'Lake production reference temperature (K)',
  ),
  'DEF_METHANE%cnscalefactor': pair('碳氮分解缩放系数', 'CN decomposition scale factor'),
  'DEF_METHANE%mino2lim': pair('厌氧分解最小比例', 'Minimum anaerobic decomposition fraction'),
  'DEF_METHANE%lake_decomp_fact': pair(
    '湖泊沉积物分解速率（1/s）',
    'Lake decomposition rate (1/s)',
  ),
  'DEF_METHANE%pHmax': pair('产甲烷 pH 上限', 'Maximum pH for production'),
  'DEF_METHANE%pHmin': pair('产甲烷 pH 下限', 'Minimum pH for production'),
  'DEF_METHANE%usephfact': pair('产甲烷考虑 pH 影响', 'Apply pH factor to production'),
  'DEF_METHANE%oxinhib': pair('氧对产甲烷的抑制（m³/mol）', 'O2 inhibition of production (m³/mol)'),
  'DEF_METHANE%om_frac_sf': pair('有机质比例缩放系数', 'Organic-matter fraction scale factor'),
  'DEF_METHANE%allowlakeprod': pair('允许湖泊产甲烷', 'Allow lake production'),
  'DEF_METHANE%replenishlakec': pair('补充湖泊沉积物碳', 'Replenish lake sediment carbon'),
  'DEF_METHANE%anoxia': pair(
    '缺氧同时限制异养呼吸',
    'Anoxia also limits heterotrophic respiration',
  ),
  'DEF_METHANE%anoxicmicrosites': pair(
    '考虑地下水位以上的缺氧微区',
    'Anoxic microsites above the water table',
  ),
  'DEF_METHANE%methane_rmcnlim': pair(
    '计算产甲烷时去掉氮与水分限制',
    'Remove N and moisture limits for production',
  ),
  'DEF_METHANE%methane_frzout': pair(
    '冻结排出（已停用，须为关）',
    'Freeze-out (retired, must be off)',
  ),
  'DEF_METHANE%methane_offline': pair(
    '离线甲烷（仅支持离线）',
    'Offline methane (only offline supported)',
  ),
  'DEF_METHANE%use_nitrif_denitrif': pair(
    '使用硝化反硝化的氧消耗',
    'Use nitrification/denitrification O2 demand',
  ),
  'DEF_METHANE%bgc_anoxia_limits_decomp': pair(
    'BGC 已按缺氧限制分解',
    'BGC already limits decomposition by anoxia',
  ),
  'DEF_METHANE%use_ch4_sif': pair('启用季节性淹水因子', 'Enable seasonal inundation factor'),
  'DEF_METHANE%rice_drain_window_days': pair('稻田排水后余效天数', 'Rice post-drain window (days)'),
  'DEF_METHANE%rice_substrate_boost': pair('稻田底物增强系数', 'Rice substrate boost'),
  'DEF_METHANE%vmax_methane_oxid': pair(
    '甲烷最大氧化速率（饱和层）',
    'Max CH4 oxidation rate (saturated)',
  ),
  'DEF_METHANE%vmax_oxid_unsat': pair(
    '甲烷最大氧化速率（非饱和层）',
    'Max CH4 oxidation rate (unsaturated)',
  ),
  'DEF_METHANE%k_m': pair(
    '氧化半饱和常数：甲烷（饱和层）',
    'Oxidation half-saturation: CH4 (saturated)',
  ),
  'DEF_METHANE%k_m_unsat': pair(
    '氧化半饱和常数：甲烷（非饱和层）',
    'Oxidation half-saturation: CH4 (unsaturated)',
  ),
  'DEF_METHANE%k_m_o2': pair('氧化半饱和常数：氧气', 'Oxidation half-saturation: O2'),
  'DEF_METHANE%q10_methane_oxid': pair('甲烷氧化 Q10', 'CH4 oxidation Q10'),
  'DEF_METHANE%lake_oxid_scale': pair('湖泊氧化缩放系数', 'Lake oxidation scale'),
  'DEF_METHANE%lake_k_m_o2': pair('湖泊氧化半饱和常数：氧气', 'Lake oxidation half-saturation: O2'),
  'DEF_METHANE%lake_vmax_methane_oxid': pair('湖泊甲烷最大氧化速率', 'Lake max CH4 oxidation rate'),
  'DEF_METHANE%lake_oxic_sediment_depth': pair(
    '湖泊沉积物有氧层厚度（m）',
    'Lake oxic sediment depth (m)',
  ),
  'DEF_METHANE%use_microbial_pools': pair('启用微生物生物量库', 'Enable microbial biomass pools'),
  'DEF_METHANE%use_microbial_flux_override': pair(
    '用微生物模型改写通量',
    'Microbial model overrides fluxes',
  ),
  'DEF_METHANE%use_microbial_dormancy': pair('启用微生物休眠', 'Enable microbial dormancy'),
  'DEF_METHANE%B_init_methanogen': pair('产甲烷菌初始生物量', 'Initial methanogen biomass'),
  'DEF_METHANE%B_init_methanotroph': pair('甲烷氧化菌初始生物量', 'Initial methanotroph biomass'),
  'DEF_METHANE%B_min_methanogen': pair('产甲烷菌最小生物量', 'Minimum methanogen biomass'),
  'DEF_METHANE%B_min_methanotroph': pair('甲烷氧化菌最小生物量', 'Minimum methanotroph biomass'),
  'DEF_METHANE%B_max_fraction_methanogen': pair(
    '产甲烷菌生物量上限（占有机碳比例）',
    'Methanogen biomass cap (fraction of SOC)',
  ),
  'DEF_METHANE%B_max_fraction_methanotroph': pair(
    '甲烷氧化菌生物量上限（占有机碳比例）',
    'Methanotroph biomass cap (fraction of SOC)',
  ),
  'DEF_METHANE%mu_max_methanogen': pair('产甲烷菌最大生长速率', 'Methanogen max growth rate'),
  'DEF_METHANE%mu_max_methanotroph': pair('甲烷氧化菌最大生长速率', 'Methanotroph max growth rate'),
  'DEF_METHANE%gamma_methanogen': pair('产甲烷菌死亡速率', 'Methanogen mortality rate'),
  'DEF_METHANE%gamma_methanotroph': pair('甲烷氧化菌死亡速率', 'Methanotroph mortality rate'),
  'DEF_METHANE%gamma_microbial_dormant': pair(
    '休眠微生物死亡速率',
    'Dormant microbial mortality rate',
  ),
  'DEF_METHANE%gamma_microbial_freeze': pair(
    '冻结期微生物死亡速率',
    'Frozen microbial mortality rate',
  ),
  'DEF_METHANE%K_substrate_methanogen_pool': pair(
    '产甲烷底物半饱和常数（mol C/m³）',
    'Methanogen substrate half-saturation (mol C/m³)',
  ),
  'DEF_METHANE%K_inh_O2_methanogen': pair(
    '氧对产甲烷菌的抑制常数',
    'O2 inhibition constant for methanogens',
  ),
  'DEF_METHANE%kappa_m_methanogen': pair('产甲烷菌维持系数', 'Methanogen maintenance coefficient'),
  'DEF_METHANE%kappa_m_methanotroph': pair(
    '甲烷氧化菌维持系数',
    'Methanotroph maintenance coefficient',
  ),
  'DEF_METHANE%max_microbe_prod_multiplier': pair(
    '微生物产量最大倍数',
    'Max microbial production multiplier',
  ),
  'DEF_METHANE%q10_microbe_growth': pair('微生物生长 Q10', 'Microbial growth Q10'),
  'DEF_METHANE%T_ref_microbe': pair('微生物参考温度（K）', 'Microbial reference temperature (K)'),
  'DEF_METHANE%dormancy_rate_active': pair('进入休眠速率', 'Dormancy entry rate'),
  'DEF_METHANE%dormancy_rate_revive': pair('休眠复苏速率', 'Dormancy revival rate'),
  'DEF_METHANE%dormancy_threshold_methanogen_fS': pair(
    '产甲烷菌休眠阈值：底物',
    'Methanogen dormancy threshold: substrate',
  ),
  'DEF_METHANE%dormancy_threshold_methanogen_fO2': pair(
    '产甲烷菌休眠阈值：氧气',
    'Methanogen dormancy threshold: O2',
  ),
  'DEF_METHANE%dormancy_threshold_methanotroph_fS': pair(
    '甲烷氧化菌休眠阈值：底物',
    'Methanotroph dormancy threshold: substrate',
  ),
  'DEF_METHANE%dormancy_threshold_methanotroph_fO2': pair(
    '甲烷氧化菌休眠阈值：氧气',
    'Methanotroph dormancy threshold: O2',
  ),
  'DEF_METHANE%vgc_max': pair('冒泡气体体积比例尺度', 'Ebullition gas-volume scale'),
  'DEF_METHANE%bubble_f': pair('气泡中甲烷含量', 'CH4 fraction in bubbles'),
  'DEF_METHANE%nongrassporosratio': pair(
    '非禾草与禾草根孔隙度比',
    'Non-grass to grass root porosity ratio',
  ),
  'DEF_METHANE%poros_tiller': pair('禾草分蘖孔隙度', 'Grass tiller porosity'),
  'DEF_METHANE%unsat_aere_ratio': pair(
    '非淹水通气组织孔隙度比例',
    'Unsaturated aerenchyma porosity ratio',
  ),
  'DEF_METHANE%porosmin': pair('通气组织最小孔隙度', 'Minimum aerenchyma porosity'),
  'DEF_METHANE%aere_radius': pair('通气组织半径（m）', 'Aerenchyma radius (m)'),
  'DEF_METHANE%rob': pair('根倾斜度（根长/垂直深度）', 'Root obliquity (length/depth)'),
  'DEF_METHANE%tiller_C': pair('每个分蘖的碳（g C）', 'Carbon per tiller (g C)'),
  'DEF_METHANE%aereoxid': pair(
    '通气组织根际氧化比例',
    'Rhizosphere oxidation fraction in aerenchyma',
  ),
  'DEF_METHANE%use_aereoxid_prog': pair(
    '通气组织氧化比例按模型计算',
    'Prognostic aerenchyma oxidation',
  ),
  'DEF_METHANE%transpirationloss': pair('蒸腾带走甲烷', 'CH4 loss through transpiration'),
  'DEF_METHANE%satpow': pair(
    '饱和土壤溶质扩散的孔隙度指数',
    'Porosity exponent for saturated diffusion',
  ),
  'DEF_METHANE%capthick': pair(
    '地表积水视为不透气的最小厚度（mm）',
    'Min impermeable ponding depth (mm)',
  ),
  'DEF_METHANE%lake_liqdiff_scale': pair('湖泊甲烷液相扩散缩放', 'Lake CH4 liquid-diffusion scale'),
  'DEF_METHANE%lake_o2_liqdiff_scale': pair(
    '湖泊氧气液相扩散缩放',
    'Lake O2 liquid-diffusion scale',
  ),
  'DEF_METHANE%grnd_methane_cond_default': pair(
    '地表甲烷导度缺省值',
    'Default ground CH4 conductance',
  ),
  'DEF_METHANE%smp_crit': pair('临界土壤基质势（mm）', 'Critical soil matric potential (mm)'),
  'DEF_METHANE%atm_methane': pair(
    '大气甲烷混合比（mol/mol）',
    'Atmospheric CH4 mixing ratio (mol/mol)',
  ),
  'DEF_METHANE%wtd_inflection': pair(
    '湿地淹水 S 曲线拐点水位（m）',
    'Wetland inundation inflection depth (m)',
  ),
  'DEF_METHANE%wtd_steepness': pair(
    '湿地淹水 S 曲线宽度（m）',
    'Wetland inundation S-curve width (m)',
  ),
  'DEF_METHANE%wtd_inflection_soil': pair(
    '土壤淹水 S 曲线拐点水位（m）',
    'Soil inundation inflection depth (m)',
  ),
  'DEF_METHANE%wtd_steepness_soil': pair(
    '土壤淹水 S 曲线宽度（m）',
    'Soil inundation S-curve width (m)',
  ),
  'DEF_METHANE%use_routing_for_soil': pair('土壤淹水取河网洪泛', 'Soil inundation from routing'),
  'DEF_METHANE%hybrid_soil_threshold': pair(
    '混合方案土壤淹水阈值',
    'Hybrid soil inundation threshold',
  ),
  'DEF_METHANE%enable_wetwat_finundated_override': pair(
    '按湿地蓄水改写淹水比例',
    'Override inundation from wetland storage',
  ),
  'DEF_METHANE%wetland_dry_unsat_branch': pair(
    '湿地非饱和分支用干土柱',
    'Dry column for wetland unsaturated branch',
  ),
  'DEF_METHANE%host_water_tolerance': pair(
    '淹水与土壤水分歧容差（孔隙比例）',
    'Host-water disagreement tolerance (pore fraction)',
  ),
  'DEF_METHANE_hydrology%vdcf': pair('淹水参数 vdcf', 'Inundation parameter vdcf'),
  'DEF_METHANE_hydrology%slopebeta': pair('淹水坡度参数 β', 'Inundation slope parameter beta'),
  'DEF_METHANE_hydrology%slopemax': pair('淹水最大坡度', 'Inundation maximum slope'),
  'DEF_METHANE_hydrology%pc': pair('淹水临界比例', 'Inundation critical fraction'),
  'DEF_METHANE%numerical_correction_fatal_threshold': pair(
    '数值修正停机阈值',
    'Numerical-correction abort threshold',
  ),
  'DEF_METHANE%lake_zero_depth_fatal': pair('湖深为零时停机', 'Abort on zero lake depth'),
  'DEF_METHANE%lake_restart_debug': pair('湖泊续跑诊断输出', 'Lake restart diagnostics'),
  'DEF_METHANE%lake_restart_debug_year': pair('湖泊续跑诊断：年', 'Lake restart diagnostics: year'),
  'DEF_METHANE%lake_restart_debug_start_doy': pair(
    '湖泊续跑诊断：起始日序',
    'Lake restart diagnostics: start day',
  ),
  'DEF_METHANE%lake_restart_debug_end_doy': pair(
    '湖泊续跑诊断：结束日序',
    'Lake restart diagnostics: end day',
  ),
  'DEF_METHANE%lake_restart_debug_sec': pair(
    '湖泊续跑诊断：秒',
    'Lake restart diagnostics: second',
  ),
  'DEF_SEDIMENT%nsed': pair('泥沙粒径组数', 'Number of sediment classes'),
  'DEF_SEDIMENT%grain_diameter': pair('颗粒直径（m）', 'Grain diameter (m)'),
  'DEF_SEDIMENT%grain_density': pair('颗粒密度（kg/m³）', 'Grain density (kg/m³)'),
  'DEF_SEDIMENT%water_density': pair('水密度（kg/m³）', 'Water density (kg/m³)'),
  'DEF_SEDIMENT%porosity': pair('床沙孔隙度', 'Bed porosity'),
  'DEF_SEDIMENT%ndeposit_layers': pair('沉积层数', 'Deposit layers'),
  'DEF_SEDIMENT%ignore_depth_m': pair('忽略的浅水深（m）', 'Ignored shallow depth (m)'),
  'DEF_SEDIMENT%active_layer_depth': pair('活动层厚度（m）', 'Active layer depth (m)'),
  'DEF_SEDIMENT%viscosity': pair('水运动黏度', 'Kinematic viscosity'),
  'DEF_SEDIMENT%von_karman': pair('卡门常数', 'von Kármán constant'),
  'DEF_SEDIMENT%settling_multiplier': pair('沉降速度倍数', 'Settling multiplier'),
  'DEF_SEDIMENT%yield_coefficient': pair('产沙系数', 'Sediment yield coefficient'),
  'DEF_SEDIMENT%slope_exponent': pair('坡度指数', 'Slope exponent'),
  'DEF_SEDIMENT%precipitation_exponent': pair('降水指数', 'Precipitation exponent'),
  'DEF_SEDIMENT%unit_conversion': pair('单位换算系数', 'Unit conversion factor'),
  'DEF_SEDIMENT%cfl_adv': pair('平流 CFL 数', 'Advection CFL number'),
  'DEF_SEDIMENT%max_timestep_s': pair('最大子步长（秒）', 'Maximum sub-step (s)'),
  'DEF_SEDIMENT%bed_depth': pair('床沙深度（m）', 'Bed depth (m)'),
  forcing_num: pair('材料强迫变量数', 'Number of material forcing variables'),
  forcing_role: pair('材料强迫变量用途', 'Material forcing roles'),
  forcing_fprefix: pair('材料强迫文件前缀', 'Material forcing file prefixes'),
  forcing_vname: pair('材料强迫变量名', 'Material forcing variable names'),
  forcing_tintalgo: pair('材料强迫插值方法', 'Material forcing interpolation'),
  forcing_dtime: pair('材料强迫时间间隔（秒）', 'Material forcing time step (s)'),
  forcing_offset: pair('材料强迫时间偏移（秒）', 'Material forcing time offset (s)'),
  forcing_input_mode: pair('材料强迫输入方式', 'Material forcing input mode'),
  DEF_CASE_NAME: pair('算例名称', 'Case name'),
  DEF_CatchmentMesh_data: pair('流域网格文件', 'Catchment mesh file'),
  DEF_file_mesh: pair('网格文件', 'Mesh file'),
  DEF_GRIDBASED_lon_res: pair('网格经度分辨率（度）', 'Grid longitude resolution (degrees)'),
  DEF_GRIDBASED_lat_res: pair('网格纬度分辨率（度）', 'Grid latitude resolution (degrees)'),
  'DEF_domain%edgew': pair('模拟范围西边界', 'Domain west edge'),
  'DEF_domain%edgee': pair('模拟范围东边界', 'Domain east edge'),
  'DEF_domain%edges': pair('模拟范围南边界', 'Domain south edge'),
  'DEF_domain%edgen': pair('模拟范围北边界', 'Domain north edge'),
  DEF_dir_rawdata: pair('原始数据目录（RawData）', 'Raw data directory (RawData)'),
  DEF_dir_runtime: pair('运行时数据目录（Runtime）', 'Runtime data directory (Runtime)'),
  DEF_dir_landdata: pair('地表数据目录', 'Land data directory'),
  DEF_dir_existing_srfdata: pair('已有地表数据目录', 'Existing surface-data directory'),
  USE_srfdata_from_larger_region: pair(
    '从更大区域的地表数据裁取',
    'Crop surface data from a larger region',
  ),
  USE_srfdata_from_3D_gridded_data: pair(
    '从三维网格地表数据生成',
    'Build from 3-D gridded surface data',
  ),
  USE_zip_for_aggregation: pair('聚合时读取压缩包', 'Read zipped data during aggregation'),
  DEF_USE_DOMINANT_PATCHTYPE: pair('每格只保留主导地类', 'Keep only the dominant patch type'),
  DEF_USE_SOILPAR_UPS_FIT: pair('土壤参数用升尺度拟合', 'Upscaled fit for soil parameters'),
  DEF_Srfdata_CompressLevel: pair('地表数据压缩级别', 'Surface-data compression level'),
  DEF_FAST_PC: pair('PC 快速模式', 'Fast PC mode'),
  DEF_SOLO_PFT: pair('每格单一 PFT', 'Single PFT per cell'),
  DEF_PC_CROP_SPLIT: pair('PC 中作物单独成 patch', 'Split crops out of PC'),
  DEF_USE_CROP: pair('作物模型（随编译配置）', 'Crop model (from build configuration)'),
  'DEF_simulation_time%greenwich': pair('使用格林尼治时间', 'Use Greenwich time'),
  'DEF_simulation_time%start_year': pair('起始年', 'Start year'),
  'DEF_simulation_time%start_month': pair('起始月', 'Start month'),
  'DEF_simulation_time%start_day': pair('起始日', 'Start day'),
  'DEF_simulation_time%start_sec': pair('起始秒', 'Start second'),
  'DEF_simulation_time%end_year': pair('结束年', 'End year'),
  'DEF_simulation_time%end_month': pair('结束月', 'End month'),
  'DEF_simulation_time%end_day': pair('结束日', 'End day'),
  'DEF_simulation_time%end_sec': pair('结束秒', 'End second'),
  'DEF_simulation_time%spinup_year': pair('预热截止年', 'Spin-up end year'),
  'DEF_simulation_time%spinup_month': pair('预热截止月', 'Spin-up end month'),
  'DEF_simulation_time%spinup_day': pair('预热截止日', 'Spin-up end day'),
  'DEF_simulation_time%spinup_sec': pair('预热截止秒', 'Spin-up end second'),
  'DEF_simulation_time%spinup_repeat': pair('预热重复轮数', 'Spin-up cycles'),
  'DEF_simulation_time%timestep': pair('时间步长（秒）', 'Time step (s)'),
  DEF_ElementNeighbour_file: pair('流域单元邻接表文件', 'Catchment element-neighbour file'),
  DEF_UnitCatchment_file: pair('单元流域河网文件', 'Unit-catchment river-network file'),
  DEF_UnitCatchment_regional: pair('裁剪区域单元流域', 'Regional unit-catchment subset'),
  DEF_GRIDBASED_ROUTING_MAX_DT: pair('河湖汇流最大子步长（秒）', 'Maximum routing sub-step (s)'),
  DEF_GRIDBASED_ROUTING_MOMENTUM_DT_LIMIT: pair(
    '按动量方程限制汇流子步长',
    'Limit routing sub-step by momentum',
  ),
  DEF_GRIDBASED_ROUTING_STORAGE_DT_LIMIT: pair(
    '按蓄量限制汇流子步长',
    'Limit routing sub-step by storage',
  ),
  DEF_GridRiverLake_FloodFeedback: pair('漫滩回馈陆面', 'Floodplain feedback to land'),
  DEF_GridRiverLake_FloodInfiltMax: pair(
    '漫滩最大入渗率（mm/天）',
    'Maximum floodplain infiltration (mm/day)',
  ),
  DEF_CaMa_Namelist: pair('CaMa-Flood 配置文件', 'CaMa-Flood namelist'),
  DEF_CaMa_Restart_file: pair('CaMa-Flood 重启文件', 'CaMa-Flood restart file'),
  DEF_CaMa_FloodFeedback: pair('CaMa-Flood 漫滩回馈陆面', 'CaMa-Flood feedback to land'),
  DEF_CaMa_StrictDomain: pair('CaMa-Flood 严格限定模拟范围', 'CaMa-Flood strict domain'),
  DEF_Optimize_Baseflow: pair('预热期优化基流参数', 'Optimise baseflow during spin-up'),
  DEF_HISTORY_IN_VECTOR: pair('按网格单元向量输出历史', 'Write history as element vectors'),
  DEF_HIST_grid_as_model_mesh: pair(
    '历史输出网格取模型网格',
    'History grid follows the model mesh',
  ),
  DEF_HIST_grid_as_forcing: pair(
    '历史输出网格取强迫场网格',
    'History grid follows the forcing grid',
  ),
  DEF_HIST_mode: pair('历史文件组织方式', 'History file layout'),
  DEF_HIST_WriteBack: pair('历史输出回写（后台写盘）', 'History write-back'),
  DEF_URBAN_ONLY: pair('只输出城市 patch', 'Output urban patches only'),
  DEF_Forcing_Interp_Method: pair('强迫场插值方法', 'Forcing interpolation method'),
  DEF_USE_CoLMDEBUG: pair('启用 CoLM 调试输出', 'Enable CoLM debug output'),
  DEF_USE_RangeCheck: pair('启用变量范围检查', 'Enable range checks'),
  DEF_USE_SrfdataDiag: pair('输出地表数据诊断', 'Write surface-data diagnostics'),
  DEF_DA_ENS_SM: pair('集合土壤水分同化', 'Ensemble soil-moisture assimilation'),
  DEF_DA_SM_SMAP: pair('同化 SMAP 亮温', 'Assimilate SMAP brightness temperature'),
  DEF_DA_SM_FY: pair('同化风云 3D 亮温', 'Assimilate FY-3D brightness temperature'),
  DEF_DA_SM_SYNOP: pair('同化站点土壤水分', 'Assimilate in-situ soil moisture'),
  DEF_ISO_ICE_SUPERSAT_SLOPE: pair('材料：冰面过饱和斜率', 'Material: ice-supersaturation slope'),
  DEF_ISO_CG_RELHUM_MAX: pair('材料：Craig–Gordon 相对湿度上限', 'Material: Craig–Gordon RH cap'),
  DEF_ISO_SUBL_SKIN_MM: pair('材料：升华表层厚度（mm）', 'Material: sublimation skin (mm)'),
  DEF_ISO_CANOPY_EQUILIBRATION: pair(
    '材料：冠层水平衡交换比例',
    'Material: canopy-water equilibration',
  ),
  DEF_ISO_SNOWMELT_EQUILIBRATION: pair(
    '材料：融雪平衡交换比例',
    'Material: snowmelt equilibration',
  ),
  DEF_ISO_NSS_LEAF_WATER_PER_LAI: pair(
    '材料：非稳态叶片水量（每单位 LAI）',
    'Material: non-steady leaf water per LAI',
  ),
  DEF_ISO_NSS_LEAF_PATH_LENGTH: pair(
    '材料：非稳态叶片扩散路径长度',
    'Material: non-steady leaf path length',
  ),
  DEF_ISO_NSS_LEAF_RB: pair(
    '材料：非稳态叶片边界层阻抗',
    'Material: non-steady leaf boundary resistance',
  ),
  DEF_MT_AQUIFER_MIXING_WATER_MM: pair(
    '材料：含水层混合水量（mm）',
    'Material: aquifer mixing water (mm)',
  ),
  DEF_MT_BALANCE_ABORT_NBAD: pair(
    '材料：质量平衡超差停机次数',
    'Material: balance-failure abort count',
  ),
  DEF_MT_RESID_ABORT_NBAD: pair('材料：残差超差停机次数', 'Material: residual-failure abort count'),
  DEF_MT_LULCC_ABORT_NBAD: pair(
    '材料：LULCC 迁移超差停机次数',
    'Material: LULCC-failure abort count',
  ),
  DEF_MT_SOIL_INIT_VARS: pair('材料：土壤初始场变量名', 'Material: soil initial-state variables'),

  DEF_DA_obsdir: pair('同化观测目录', 'Assimilation-observation directory'),
  DEF_DA_TWS: pair('同化陆地总储水量', 'Assimilate terrestrial water storage'),
  DEF_DA_TWS_GRACE: pair('使用 GRACE 储水量观测', 'Use GRACE water-storage observations'),
  DEF_DA_SM: pair('同化土壤水分', 'Assimilate soil moisture'),
  DEF_DA_ENS_NUM: pair('同化集合成员数', 'Assimilation ensemble size'),
  DEF_DA_RTM_diel: pair('微波介电模型', 'Microwave dielectric model'),
  DEF_DA_RTM_rough: pair('微波粗糙面模型', 'Microwave rough-surface model'),

  DEF_Output_2mWMO: pair('输出 WMO 标准 2 米气象量', 'Output WMO-standard 2 m diagnostics'),
  DEF_WRST_FREQ: pair('重启文件写出频率', 'Restart-write frequency'),
  DEF_HIST_FREQ: pair('历史输出频率', 'History-output frequency'),
  DEF_HIST_groupby: pair('历史文件分组周期', 'History-file grouping period'),
  DEF_HIST_lon_res: pair('历史输出经向分辨率', 'History-output longitude resolution'),
  DEF_HIST_lat_res: pair('历史输出纬向分辨率', 'History-output latitude resolution'),
  DEF_REST_CompressLevel: pair('重启文件压缩级别', 'Restart compression level'),
  DEF_HIST_CompressLevel: pair('历史文件压缩级别', 'History compression level'),
  DEF_HIST_vars_namelist: pair('历史变量配置文件', 'History-variable namelist'),
  DEF_HIST_vars_out_default: pair('默认输出历史变量', 'Output default history variables'),
  DEF_dir_output: pair('输出根目录', 'Output root directory'),
  DEF_dir_restart: pair('重启文件目录', 'Restart directory'),
  DEF_dir_history: pair('历史结果目录', 'History directory'),
  DEF_forcing_namelist: pair('强迫场配置文件', 'Forcing namelist'),
});

const EXPERT_ONLY_FIELDS = new Set([
  'DEF_BALL_BERRY_GRADM',
  'DEF_BALL_BERRY_BINTER',
  'DEF_MEDLYN_G1',
  'DEF_MEDLYN_G0',
  'DEF_WUE_LAMBDA',
  'DEF_OZONE_KO3',
  'DEF_DS_TEMP_LAPSE_RATE',
  'DEF_DS_LONGWAVE_LAPSE_RATE',
  'DEF_DS_LONGWAVE_LIMIT',
  'DEF_DS_SHORTWAVE_LIMIT',
  'DEF_DS_SHORTWAVE_SIMPLE_LIMIT',
]);

/** 已人工命名且不是校准系数的字段是普通用户常用项。 */
export function isCommonField(path: string) {
  if (path.startsWith('DEF_LC_')) return false;
  return (
    Object.hasOwn(LABELS, path) &&
    !path.startsWith('DEF_TUNING_') &&
    !path.startsWith('DEF_PH_') &&
    !path.startsWith('DEF_LC_') &&
    !EXPERT_ONLY_FIELDS.has(path)
  );
}

const OPTIONS: Readonly<Record<string, Record<string, readonly string[]>>> = Object.freeze({
  DEF_SOIL_REFL_SCHEME: {
    1: pair('按地表覆盖类型估算', 'Infer from land cover'),
    2: pair('使用数据中的土壤反照率', 'Use soil albedo from input data'),
  },
  DEF_LULCC_SCHEME: {
    1: pair('STA：同类型状态直接继承', 'STA: assign state within the same type'),
    2: pair('MEC：质量与能量守恒转移', 'MEC: conserve mass and energy'),
  },
  DEF_URBAN_type_scheme: {
    1: pair('NCAR 三类城市分类', 'NCAR three-class urban classification'),
    2: pair('LCZ 1–10 城市分类', 'LCZ 1–10 urban classification'),
  },
  DEF_Interception_scheme: {
    1: pair('CoLM 冠层截留', 'CoLM interception'),
    2: pair('CLM 4.5 冠层截留', 'CLM 4.5 interception'),
    3: pair('CLM 5 冠层截留', 'CLM 5 interception'),
    4: pair('Noah-MP 冠层截留', 'Noah-MP interception'),
    5: pair('MATSIRO 冠层截留', 'MATSIRO interception'),
    6: pair('VIC 冠层截留', 'VIC interception'),
    7: pair('JULES 冠层截留', 'JULES interception'),
    8: pair('CoLM 2024 冠层截留', 'CoLM 2024 interception'),
  },
  DEF_THERMAL_CONDUCTIVITY_SCHEME: {
    1: pair('Farouki（1981）', 'Farouki (1981)'),
    2: pair('Johansen（1975）', 'Johansen (1975)'),
    3: pair('Côté–Konrad（2005）', 'Côté–Konrad (2005)'),
    4: pair('Balland–Arp（2005）', 'Balland–Arp (2005)'),
    5: pair('Lu 等（2007）', 'Lu et al. (2007)'),
    6: pair('Tarnawski–Leong（2012）', 'Tarnawski–Leong (2012)'),
    7: pair('De Vries（1963）', 'De Vries (1963)'),
    8: pair('Yan–He 等（2019）', 'Yan–He et al. (2019)'),
  },
  DEF_RSS_SCHEME: {
    0: pair('不计算土壤表面阻抗', 'No soil-surface resistance'),
    1: pair('SL14：Swenson–Lawrence（2014）', 'SL14: Swenson–Lawrence (2014)'),
    2: pair('SZ09：Sakaguchi–Zeng（2009）', 'SZ09: Sakaguchi–Zeng (2009)'),
    3: pair('TR13：Tang–Riley（2013）', 'TR13: Tang–Riley (2013)'),
    4: pair('LP92：Lee–Pielke（1992）', 'LP92: Lee–Pielke (1992)'),
    5: pair('S92：Sellers 等（1992）', 'S92: Sellers et al. (1992)'),
    6: pair('Liu 等（2026）', 'Liu et al. (2026)'),
  },
  DEF_Runoff_SCHEME: {
    0: pair('TOPMODEL（CoLM 2014）', 'TOPMODEL (CoLM 2014)'),
    1: pair('VIC', 'VIC'),
    2: pair('新安江 / ECMWF', 'XinAnJiang / ECMWF'),
    3: pair('Simple VIC（Noah-MP 5.0）', 'Simple VIC (Noah-MP 5.0)'),
  },
  DEF_TOPMOD_method: {
    0: pair('固定默认参数', 'Fixed default parameters'),
    1: pair('读取 fsatmax / 衰减系数 / 湿度指数', 'Read fsatmax, decay factor, and wetness index'),
    2: pair('读取平均地形湿度指数', 'Read mean topographic wetness index'),
  },
  DEF_NDEP_FREQUENCY: {
    1: pair('年尺度氮沉降', 'Annual nitrogen deposition'),
    2: pair('月尺度氮沉降', 'Monthly nitrogen deposition'),
  },
  DEF_Reservoir_Method: {
    0: pair('关闭水库调度', 'Disable reservoir operation'),
    1: pair('河湖流改进水库调度', 'Improved river–lake reservoir operation'),
    // H22（Hanazaki et al. 2022，CaMa-Flood PR124 的 legacy LDAMH22）。上游与引擎都已实现；
    // 引擎要求参数表带 dam_upreal（坝以上集水面积），缺了会在读参数时报错。
    2: pair('H22 调度（需要 dam_upreal 参数）', 'H22 scheme (requires dam_upreal)'),
  },
  DEF_wetland_finundation_scheme: {
    1: pair('湿地类型 / wetwat', 'Wetland type / wetwat'),
    2: pair('饱和面积比例', 'Saturated-area fraction'),
    3: pair('地表水面积比例', 'Surface-water fraction'),
    4: pair('湿地类型 + 地表水比例', 'Wetland type plus surface-water fraction'),
    5: pair('GIEMS 卫星月气候态', 'GIEMS satellite monthly climatology'),
    6: pair('动态地下水位', 'Dynamic water table'),
    7: pair('河网洪泛比例', 'River-routing flood fraction'),
  },
  'DEF_METHANE%inundation_mode': {
    wetwat: pair(
      '湿地蓄水 / wetwat（所有编译配置可用）',
      'Wetland storage / wetwat (all build configurations)',
    ),
    satellite: pair('卫星湿地面积 / GIEMS', 'Satellite wetland area / GIEMS'),
    routing: pair('河网洪泛比例（需要河湖汇流）', 'River-routing flood fraction (needs routing)'),
    dynamic_wtd: pair(
      '动态地下水位（自动打开动态湿地）',
      'Dynamic water table (turns dynamic wetland on)',
    ),
    hybrid: pair(
      '动态地下水位 + 河网洪泛（自动打开动态湿地）',
      'Dynamic water table + routing (turns dynamic wetland on)',
    ),
  },
  'DEF_METHANE%ch4_history_vars': {
    core: pair('核心变量', 'Core variables'),
    diagnostic: pair('诊断变量', 'Diagnostic variables'),
    all: pair('全部甲烷诊断', 'All methane diagnostics'),
    none: pair('不输出甲烷诊断', 'No methane diagnostics'),
  },
  'DEF_METHANE%atm_methane_file_units': {
    auto: pair('自动识别', 'Auto-detect'),
    'mol/mol': pair('摩尔比 mol/mol', 'Mole fraction mol/mol'),
    ppmv: pair('ppmv', 'ppmv'),
    ppbv: pair('ppbv', 'ppbv'),
  },
  DEF_precip_phase_discrimination_scheme: {
    // 原来误写成 bilingual('…（Wang', 'Behrangi）')，中文只剩"湿球温度经验方案（Wang"（GUI 审查 #10）。
    I: pair('湿球温度经验方案（Wang / Behrangi）', 'Wet-bulb empirical scheme (Wang / Behrangi)'),
    II: pair('气温线性阈值方案', 'Air-temperature linear-threshold scheme'),
    III: pair(
      '湿空气能量平衡方案（Harder–Pomeroy）',
      'Psychrometric energy-balance scheme (Harder–Pomeroy)',
    ),
  },
  DEF_SSP: {
    off: pair('关闭（保持 2022 年末浓度）', 'Off (hold the late-2022 concentration)'),
    126: pair('SSP1-2.6：低排放', 'SSP1-2.6: low emissions'),
    245: pair('SSP2-4.5：中等排放', 'SSP2-4.5: intermediate emissions'),
    370: pair('SSP3-7.0：高排放', 'SSP3-7.0: high emissions'),
    585: pair('SSP5-8.5：极高排放', 'SSP5-8.5: very high emissions'),
  },
  DEF_IRRIGATION_ALLOCATION: {
    1: pair('不限供水，完全满足灌溉需求', 'Unlimited supply; meet the full demand'),
    2: pair(
      '依次使用本地储水、河库和地下水',
      'Use local storage, river/reservoir, then groundwater',
    ),
    3: pair('按比例分配地表水与地下水', 'Split demand between surface water and groundwater'),
  },
  DEF_RSTFAC: {
    1: pair('土壤水势加权方案', 'Soil-water-potential weighting'),
    2: pair('萎蔫点—田间持水量方案', 'Wilting-point to field-capacity scheme'),
  },
  DEF_FERT_SOURCE: {
    1: pair('CoLM 作物氮肥数据', 'CoLM crop nitrogen-fertilizer data'),
    2: pair('2015SOC 肥料与粪肥数据', '2015SOC fertilizer and manure data'),
  },
  DEF_DS_precipitation_adjust_scheme: {
    I: pair('Tesfa 等：按相对高差线性调整', 'Tesfa et al.: linear relative-elevation adjustment'),
    II: pair('MicroMet：Liston–Elder 地形调整', 'MicroMet: Liston–Elder terrain adjustment'),
    III: pair('Chen 等：MPI / Python 区域降尺度', 'Chen et al.: MPI/Python regional downscaling'),
  },
  DEF_DS_longwave_adjust_scheme: {
    I: pair('TopoSCALE：晴空发射率调整', 'TopoSCALE: clear-sky emissivity adjustment'),
    II: pair('Van Tricht：随海拔递减', 'Van Tricht: elevation lapse-rate adjustment'),
  },
  DEF_DA_RTM_diel: {
    0: pair('Wang–Schmugge（1980）', 'Wang–Schmugge (1980)'),
    1: pair('Dobson 等（1985）', 'Dobson et al. (1985)'),
    2: pair('Mironov（2004）', 'Mironov (2004)'),
    3: pair('Mironov（2009）', 'Mironov (2009)'),
  },
  DEF_DA_RTM_rough: {
    0: pair('默认粗糙面参数化', 'Default rough-surface parameterization'),
    1: pair('SMOS 粗糙面参数', 'SMOS rough-surface parameters'),
    2: pair('SMAP 粗糙面参数', 'SMAP rough-surface parameters'),
    3: pair('P16 粗糙面参数', 'P16 rough-surface parameters'),
  },
  DEF_WRST_FREQ: {
    none: pair('不写重启文件', 'Do not write restart files'),
    TIMESTEP: pair('每个时间步', 'Every time step'),
    HOURLY: pair('每小时', 'Hourly'),
    DAILY: pair('每天', 'Daily'),
    MONTHLY: pair('每月', 'Monthly'),
    YEARLY: pair('每年', 'Yearly'),
  },
  DEF_HIST_FREQ: {
    none: pair('不写历史结果', 'Do not write history output'),
    TIMESTEP: pair('每个时间步', 'Every time step'),
    HOURLY: pair('每小时', 'Hourly'),
    DAILY: pair('每天', 'Daily'),
    MONTHLY: pair('每月', 'Monthly'),
    YEARLY: pair('每年', 'Yearly'),
  },
  DEF_HIST_groupby: {
    DAY: pair('每天一个文件', 'One file per day'),
    MONTH: pair('每月一个文件', 'One file per month'),
    YEAR: pair('每年一个文件', 'One file per year'),
  },
  DEF_Forcing_Interp_Method: {
    arealweight: pair('面积权重', 'Area-weighted'),
    bilinear: pair('双线性插值', 'Bilinear'),
  },
  DEF_ISO_KINETIC_SCHEME: {
    CAPPA2003: pair('Cappa 等（2003）', 'Cappa et al. (2003)'),
    MERLIVAT1978: pair('Merlivat（1978）', 'Merlivat (1978)'),
  },
  DEF_ISO_OPEN_WATER_KINETIC: {
    EXPONENT: pair('指数形式', 'Exponent form'),
    MJ79: pair('Merlivat–Jouzel（1979）简写', 'Merlivat–Jouzel (1979), short form'),
  },
  DEF_ISO_SOIL_KINETIC: {
    EXPONENT: pair('指数形式', 'Exponent form'),
    RESISTANCE: pair('阻力形式', 'Resistance form'),
  },
  DEF_USE_Campbell_SOIL_MODEL: {
    '.true.': pair('Campbell（1974）', 'Campbell (1974)'),
    '.false.': pair('van Genuchten–Mualem（Ippisch 2006）', 'van Genuchten–Mualem (Ippisch 2006)'),
  },
  DEF_USE_Forcing_Downscaling: {
    '.true.': pair('启用完整方案（自动关闭简化方案）', 'Enable full mode (disables simple mode)'),
    '.false.': pair('关闭完整方案', 'Disable full mode'),
  },
  DEF_USE_Forcing_Downscaling_Simple: {
    '.true.': pair('启用简化方案（自动关闭完整方案）', 'Enable simple mode (disables full mode)'),
    '.false.': pair('关闭简化方案', 'Disable simple mode'),
  },
  DEF_USE_OZONEDATA: {
    '.true.': pair('从所选 NetCDF 文件读取', 'Read from the selected NetCDF file'),
    '.false.': pair('使用固定臭氧浓度（100 ppbv）', 'Use a fixed ozone concentration (100 ppbv)'),
  },
  GUI_STOMATAL_CONDUCTANCE_SCHEME: {
    BALL_BERRY: pair('Ball–Berry', 'Ball–Berry'),
    MEDLYN: pair('Medlyn', 'Medlyn'),
    // `MOD_Namelist.F90`：`DEF_USE_WUEST = .true.` 是声明缺省，不改时跑的就是 WUE。
    WUE: pair('水分利用效率（WUE，CoLM 默认）', 'Water-use efficiency (WUE, CoLM default)'),
    INVALID: pair('配置冲突：Medlyn 与 WUE 同时开启', 'Invalid: Medlyn and WUE are both enabled'),
  },
  DEF_LC_C3C4: {
    '-1': pair('按地类缺省（不覆盖）', 'Land-cover default (no override)'),
    0: pair('C4 光合途径', 'C4 photosynthesis'),
    1: pair('C3 光合途径', 'C3 photosynthesis'),
  },
});

export function fieldOptions(path: string) {
  const options = OPTIONS[path];
  if (!options) return [];
  if (path === 'DEF_METHANE%inundation_mode') return ['wetwat', 'satellite'];
  return Object.keys(options);
}

/** 参数目录条目的界面名。PFT/PC 参数的目录名是 `colm-case::pft` 里写好的正式名字；其余条目的
 *  目录名只是把 CoLM 键拆成单词，界面名一律取 [`fieldLabel`]。 */
export function catalogLabel(
  item: { label_en?: string; label_zh?: string; scope?: string; raw_key?: string; name?: string },
  lang = 'zh',
) {
  const own = lang === 'en' ? item?.label_en : item?.label_zh;
  const pft = item?.scope === 'pft-type' || item?.scope === 'pc-pft-component';
  if (pft && own) return own;
  return fieldLabel(item?.raw_key ?? item?.name ?? '', lang);
}

/** 目录条目换上界面名。后端给全局参数的名字只是键名拆词（"DEF TUNING CAPR"），研究页、参数对话框和
 *  搜索直接读 label_zh / label_en，所以在读进目录时换一次，不在每个显示点各调一遍 [`catalogLabel`]。 */
export function withCatalogLabels<
  T extends {
    label_en?: string;
    label_zh?: string;
    scope?: string;
    raw_key?: string;
    name?: string;
  },
>(items: T[]): T[] {
  return items.map((item) => ({
    ...item,
    label_zh: catalogLabel(item, 'zh'),
    label_en: catalogLabel(item, 'en'),
  }));
}

/** 字段的界面名：有配好的中英文名就用它，没有就显示 CoLM 原名。 */
export function fieldLabel(path: string, lang = 'zh') {
  const exact = pick(LABELS[path], lang);
  if (exact) return exact;
  // 没配名字的字段显示去掉 DEF_/USE_SITE_/SITE_ 前缀的 CoLM 原名：拆词拼出来的「目录 · existing ·
  // srfdata」中英混杂、读不懂，原名至少清楚、能搜。参数目录里的字段都必须在 LABELS 里有名字
  // （param-presentation.test.ts 会查），这里只兜上游新加、还没配名字的字段。
  return path.replace(/^(DEF_|USE_SITE_|SITE_)/i, '');
}

/** 下拉框显示方案名，value 仍保持 CoLM 的原始字面量。 */
export function optionLabel(path: string, value: string, lang = 'zh') {
  const raw = String(value).replace(/^'|'$/g, '');
  const described = pick(OPTIONS[path]?.[raw], lang);
  if (described) return `${described}${lang === 'en' ? ` (${raw})` : `（${raw}）`}`;
  if (/^(\.true\.|true|\.t\.)$/i.test(raw)) return lang === 'en' ? 'Enabled' : '启用';
  if (/^(\.false\.|false|\.f\.)$/i.test(raw)) return lang === 'en' ? 'Disabled' : '关闭';
  return raw;
}

export function technicalFieldHint(path: string, lang = 'zh') {
  return lang === 'en' ? `CoLM key: ${path}` : `CoLM 配置键：${path}`;
}

// Optional path sentinels describe absence; they are not a closed list of filenames.
export function fieldInputOptions(name: string, kind: string, values: string[]): string[] {
  if (name.toUpperCase() === 'DEF_INTERCEPTION_SCHEME')
    return values.length ? values.filter((value) => ['1', '8'].includes(value.trim())) : ['1', '8'];
  const character = kind.toLowerCase().startsWith('character') || kind.toLowerCase() === 'string';
  const path = name.split(/[_%]/).some((token) => /^(file|dir|path|namelist)$/i.test(token));
  return character &&
    path &&
    values.every((value) =>
      /^(?:none|null)?$/i.test(
        value
          .trim()
          .replace(/^(['"])([\s\S]*)\1$/, '$2')
          .trim(),
      ),
    )
    ? []
    : values;
}
