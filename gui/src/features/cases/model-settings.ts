import {
  simulationFieldStep,
  isSiteConfiguration,
  isForcingScheme,
  legacyMpiFields,
} from './simulation-model';
import type { Overlay } from '../../lib/types';
import type { SchemaField } from './case-model';
import type { Descriptor } from '../versions/model';
import type { FamilyContext } from '../versions/configuration-options';
export type ModelParameter = Descriptor & {
  subgroup?: string | null;
  subgroup_zh?: string;
  subgroup_en?: string;
  default_provider?: string;
  source_location?: string;
  write_strategy?: string;
};
export const modelSettingGroups = [
  ['subgrid', '次网格与植被', 'Subgrid and vegetation'],
  ['soil', '土壤方案', 'Soil schemes'],
  ['water', '水热过程', 'Hydrothermal processes'],
  ['ecology', '生态与生地化', 'Ecology and biogeochemistry'],
  ['material', '示踪与物质输运', 'Materials'],
  ['urban', '城市', 'Urban'],
  ['river', '河湖流与水库', 'River–lake flow and reservoirs'],
  ['assimilation', '数据同化', 'Data assimilation'],
  ['site', '单点数据来源', 'Single-point data sources'],
  ['forcing', '强迫场处理', 'Forcing processing'],
  ['other', '其他模型选项', 'Other model options'],
] as const;
export const basicModelFields = [
  [
    'DEF_USE_Campbell_SOIL_MODEL',
    'Campbell 土壤模型（关闭为 vG）',
    'Campbell soil model (off means vG)',
  ],
  ['DEF_USE_VariablySaturatedFlow', '变饱和流', 'Variably saturated flow'],
  ['DEF_USE_GridRiverLakeFlow', '河湖汇流', 'River-lake routing'],
  ['DEF_USE_BGC', '碳氮生地化 BGC', 'Biogeochemistry BGC'],
  ['DEF_URBAN_RUN', '城市过程', 'Urban processes'],
  ['DEF_USE_ISOTOPE', '水同位素', 'Water isotopes'],
  ['DEF_USE_METHANE', '甲烷 CH4', 'Methane CH4'],
  ['DEF_USE_SEDIMENT', '河道泥沙', 'River sediment'],
  ['DEF_SOLUTE_NAMES', '溶质名称', 'Solute names'],
] as const;
export function modelSettingGroup(field: Pick<SchemaField, 'name' | 'section'>): string {
  const name = field.name.toUpperCase();
  if (isSiteConfiguration(field.name)) return 'site';
  if (isForcingScheme(field.name)) return 'forcing';
  if (name === 'DEF_VEG_SNOW') return 'water';
  if (
    /^DEF_LAI_/.test(name) ||
    ['DEF_LANDONLY', 'DEF_USE_DOMINANT_PATCHTYPE', 'DEF_HIGHRESVEG'].includes(name)
  )
    return 'subgrid';
  if (
    [
      'DEF_USE_LCT',
      'DEF_USE_PFT',
      'DEF_USE_PC',
      'DEF_SOLO_PFT',
      'DEF_FAST_PC',
      'DEF_PC_CROP_SPLIT',
      'DEF_PC_RAD_1D',
      'DEF_SUBGRID_SCHEME',
      'DEF_USE_LULCC',
      'DEF_LULCC_SCHEME',
    ].includes(name)
  )
    return 'subgrid';
  if (
    [
      'DEF_USE_CAMPBELL_SOIL_MODEL',
      'DEF_USE_VARIABLYSATURATEDFLOW',
      'DEF_USE_SOILPAR_UPS_FIT',
      'DEF_RSS_SCHEME',
      'DEF_SOIL_REFL_SCHEME',
      'DEF_HIGHRESSOIL',
    ].includes(name)
  )
    return 'soil';
  return (
    (
      {
        水热过程: 'water',
        生态与生地化: 'ecology',
        材料: 'material',
        城市: 'urban',
        河道与水库: 'river',
        数据同化: 'assimilation',
      } as Record<string, string>
    )[field.section] ?? 'other'
  );
}
export function modelSettingValue(overlay: Overlay, name: string): string | null {
  const scalar = overlay.parameters.find(
    (p) =>
      p.scope_instance.kind === 'case-scalar' && p.raw_key.toLowerCase() === name.toLowerCase(),
  );
  if (scalar) return scalar.value;
  return (
    Object.entries(overlay.physics).find(
      ([key]) => key.toLowerCase() === name.toLowerCase(),
    )?.[1] ?? null
  );
}
export function modelParameterEditable(
  field: ModelParameter,
  modelFields: readonly Pick<SchemaField, 'name'>[],
): boolean {
  return (
    field.raw_key.toUpperCase() !== 'DEF_SUBGRID_SCHEME' &&
    field.storage !== 'read-only' &&
    !['read-only-context', 'blocked-pending-hook', 'excluded-internal'].includes(
      field.visibility,
    ) &&
    (field.storage !== 'case-nml' ||
      modelFields.some((item) => item.name.toLowerCase() === field.raw_key.toLowerCase()))
  );
}
export function filterModelParameters(
  fields: ModelParameter[],
  query: string,
  scope: string,
): ModelParameter[] {
  const q = query.trim().toLowerCase();
  return fields.filter(
    (field) =>
      (!scope || field.scope === scope) &&
      (!q ||
        [
          field.id,
          field.raw_key,
          field.label_zh,
          field.label_en,
          field.section,
          field.subgroup_zh,
          field.subgroup_en,
        ]
          .join(' ')
          .toLowerCase()
          .includes(q)),
  );
}

export type SimulationMode = 'IGBP' | 'USGS' | 'PFT' | 'PC';
export function simulationMode(
  _overlay?: Overlay,
  classification?: 'IGBP' | 'USGS',
  subgrid?: string,
): SimulationMode | undefined {
  const actual = subgrid?.toUpperCase();
  return actual === 'PFT' || actual === 'PC'
    ? actual
    : (classification ?? (actual === 'IGBP' || actual === 'USGS' ? actual : undefined));
}
export function caseSchemeFields(mode?: SimulationMode): Record<string, string> {
  if (!mode) return {};
  return {
    DEF_USE_LCT: mode === 'IGBP' || mode === 'USGS' ? '.true.' : '.false.',
    DEF_USE_PFT: mode === 'PFT' ? '.true.' : '.false.',
    DEF_USE_PC: mode === 'PC' ? '.true.' : '.false.',
    DEF_SUBGRID_SCHEME: mode,
  };
}

// Follow the backend's parent metadata before falling back to existing schema sections.
export function processSettingOwner(
  field: Pick<SchemaField, 'name' | 'section'>,
  context: readonly { name: string; parent_gate?: string | null }[] = [],
): string | null {
  if (
    [1, 2, 5].includes(simulationFieldStep(field)) ||
    field.name.toUpperCase() === 'DEF_HIGHRESURBAN_ALBEDO'
  )
    return null;
  if (isSiteConfiguration(field.name)) return null;
  if (isForcingScheme(field.name)) return null;
  const roots: Record<string, string> = {
    DEF_USE_BGC: 'DEF_USE_BGC',
    DEF_USE_ISOTOPE: 'material',
    DEF_USE_METHANE: 'material',
    DEF_USE_SEDIMENT: 'material',
    DEF_SOLUTE_NAMES: 'material',
    DEF_ISOTOPE_SPECIES: 'material',
    DEF_URBAN_RUN: 'DEF_URBAN_RUN',
    DEF_USE_CROP: 'crop',
    DEF_USE_GRIDRIVERLAKEFLOW: 'DEF_USE_GridRiverLakeFlow',
    DEF_UNITCATCHMENT_REGIONAL: 'DEF_UnitCatchment_regional',
    DEF_USE_LULCC: 'DEF_USE_LULCC',
    DEF_USE_VARIABLYSATURATEDFLOW: 'DEF_USE_VariablySaturatedFlow',
  };
  // 植被结构的专属子项归各自方案的弹窗，不随名字里的 CROP 落进作物设置。
  const scheme = schemeSettingOwner(field.name);
  if (scheme) return scheme;
  let name = field.name.toUpperCase();
  const seen = new Set<string>();
  while (!seen.has(name)) {
    if (roots[name]) return roots[name];
    seen.add(name);
    const parent = context.find((entry) => entry.name.toUpperCase() === name)?.parent_gate;
    if (!parent) break;
    name = parent.toUpperCase();
  }
  if (/CROP|FERT|IRRIGATION|CNSOYFIXN/.test(field.name.toUpperCase())) return 'crop';
  if (
    /^DEF_(ISO_|ISOTOPE_|MT_|SOLUTE_|METHANE|SEDIMENT)|^DEF_FILE_GIEMS$/.test(
      field.name.toUpperCase(),
    )
  )
    return 'material';
  if (field.name.toUpperCase().includes('URBAN')) return 'DEF_URBAN_RUN';
  if (
    [
      'DEF_USE_CN_INIT',
      'DEF_FILE_CN_INIT',
      'DEF_USE_LAIFEEDBACK',
      'DEF_USE_NOSTRESSNITROGEN',
      'DEF_USE_SASU',
      'DEF_USE_DIAGMATRIX',
      'DEF_USE_PN',
      'DEF_USE_NITRIF',
      'DEF_USE_FIRE',
    ].includes(field.name.toUpperCase()) ||
    /NDEP|^DEF_USE_NITRIF/.test(field.name.toUpperCase())
  )
    return 'DEF_USE_BGC';
  if (field.name === 'DEF_LULCC_SCHEME') return 'DEF_USE_LULCC';
  // 土壤反照率等通用土壤项仍留在通用设置里。
  return (
    (
      {
        material: 'material',
        urban: 'DEF_URBAN_RUN',
        river: 'DEF_USE_GridRiverLakeFlow',
      } as Record<string, string>
    )[modelSettingGroup(field)] ??
    (/NDEP|DEF_USE_CN_INIT|DEF_file_cn_init/.test(field.name) ? 'DEF_USE_BGC' : null)
  );
}

export function simulationOptionField(
  field: Pick<SchemaField, 'name' | 'section'>,
  context: readonly { name: string; parent_gate?: string | null }[] = [],
): boolean {
  if (isSiteConfiguration(field.name) || isForcingScheme(field.name)) return false;
  const step = simulationFieldStep(field);
  if (step === 4) return true;
  if (step !== 3) return false;
  if (processSettingOwner(field, context)) return true;
  if (field.name === 'DEF_LC_YEAR') return false;
  return ['soil', 'water', 'ecology', 'subgrid', 'assimilation'].includes(modelSettingGroup(field));
}

// 四种下垫面方案各自独有的二级输入。IGBP / USGS 只是分类选择，没有专属参数，点选即生效、不弹窗。
export const schemeSettingKeys: Record<'PFT' | 'PC', readonly string[]> = {
  PFT: ['DEF_SOLO_PFT'],
  PC: ['DEF_FAST_PC', 'DEF_PC_CROP_SPLIT', 'DEF_PC_RAD_1D'],
};
// SinglePoint 执行路径不读这两个字段（后端同样隐藏），单点算例不应为它们弹窗。
export const spatialOnlySchemeKeys = ['DEF_SOLO_PFT', 'DEF_FAST_PC'];
export const schemeFlagKeys = ['DEF_USE_LCT', 'DEF_USE_PFT', 'DEF_USE_PC', 'DEF_SUBGRID_SCHEME'];
export function schemeSettingOwner(name: string): 'PFT' | 'PC' | null {
  const key = name.toUpperCase();
  for (const scheme of ['PFT', 'PC'] as const)
    if (schemeSettingKeys[scheme].some((item) => item.toUpperCase() === key)) return scheme;
  return null;
}
type FieldState = {
  name: string;
  mode: string;
  pending: boolean;
  parent_gate?: string | null;
};
// 一个字段能否出现在专属弹窗里：查询结果明确判定不可用（且不是因为父开关尚未开启）才排除。
export function settingAvailable(name: string, states?: readonly FieldState[]): boolean {
  const state = states?.find((item) => item.name.toLowerCase() === name.toLowerCase());
  return !state || state.mode !== 'disabled' || state.pending || !!state.parent_gate;
}
export function schemeHasSettings(
  scheme: string | undefined,
  fields: readonly Pick<SchemaField, 'name'>[],
  domain?: string | null,
  states?: readonly FieldState[],
): boolean {
  if (scheme !== 'PFT' && scheme !== 'PC') return false;
  return schemeSettingKeys[scheme].some(
    (key) =>
      fields.some((field) => field.name === key) &&
      !(['site', 'single'].includes(domain ?? '') && spatialOnlySchemeKeys.includes(key)) &&
      settingAvailable(key, states),
  );
}

export function caseSimulationDomain(
  profile?: {
    grid?: string | null;
    domain_kind?: string | null;
    domain?: readonly number[] | null;
  } | null,
): string | null {
  if (!profile) return null;
  if (['region', 'watershed', 'global'].includes(profile.domain_kind ?? ''))
    return profile.domain_kind!;
  if (!profile.grid) return 'site';
  const bounds = profile.domain;
  return bounds?.length === 4 && bounds[1] - bounds[0] >= 360 && bounds[2] <= -90 && bounds[3] >= 90
    ? 'global'
    : 'region';
}
// case.nml 没写的开关按上游默认取值：DEF_USE_GridRiverLakeFlow 默认 .true.
// （MOD_Namelist.F90），缺省当成关会让流域算例退回全球单元汇水网络（round 696）。
const upstreamOnByDefault = ['DEF_USE_GridRiverLakeFlow'];
function flagOn(value: string | null | undefined, key: string): boolean {
  const text = value?.trim().toLowerCase();
  return text
    ? text === '.true.'
    : upstreamOnByDefault.some((name) => name.toLowerCase() === key.toLowerCase());
}
export function regionalRoutingPatch(
  values: Readonly<Record<string, string>>,
  domain?: string | null,
  grid?: string | null,
): Record<string, string> {
  if (!domain || !['site', 'single', 'region', 'regional', 'watershed', 'global'].includes(domain))
    return {};
  if (!grid && !['site', 'single'].includes(domain)) return {};
  const on = (key: string) =>
    flagOn(
      Object.entries(values).find(([name]) => name.toLowerCase() === key.toLowerCase())?.[1],
      key,
    );
  return {
    DEF_UnitCatchment_regional:
      !['site', 'single', 'global'].includes(domain) &&
      grid !== 'catchment' &&
      on('DEF_USE_GridRiverLakeFlow') &&
      !on('DEF_USE_LULCC')
        ? '.true.'
        : '.false.',
  };
}

export type AutoClosed = {
  key: string;
  zh: string;
  en: string;
  reasonZh: string;
  reasonEn: string;
};
export type ExclusionContext = {
  subgrid?: string;
  classification?: string;
  domain?: string | null;
  grid?: string | null;
  // CROP 内核要求 BGC：这时不能靠自动关闭 BGC 来解决冲突，由卡片提示切换内核。
  compiledCrop?: boolean;
  processFiles?: FamilyContext['processFiles'];
};
const processNames: Record<string, [string, string]> = {
  DEF_USE_BGC: ['生物地球化学（BGC）', 'Biogeochemistry (BGC)'],
  DEF_TUNING_CROP_PLANTING_DAY: ['作物过程', 'Crop processes'],
  DEF_USE_LULCC: ['土地覆盖变化', 'Land-cover change'],
  DEF_USE_GridRiverLakeFlow: ['河湖汇流', 'River-lake routing'],
  DEF_UnitCatchment_regional: ['区域单元汇流', 'Regional unit-catchment routing'],
  DEF_URBAN_RUN: ['城市过程', 'Urban processes'],
  DEF_USE_METHANE: ['甲烷输运', 'Methane materials'],
  DEF_USE_SEDIMENT: ['河道泥沙', 'River sediment'],
  material: ['示踪与物质输运', 'Material processes'],
};
/**
 * 上游选择（方案、分类、范围、网格、土壤方案、父过程）让某个已开启的过程失去物理前提时，
 * 把它一并关闭，返回补全后的 patch 与被关闭的过程。成对互斥（单点城市↔BGC、BGC↔LULCC、
 * 城市↔材料、LULCC↔区域汇流）以本次 patch 中的选择为准，关闭另一项。
 * 只处理物理互斥；内核能力、版本字段与待核对条件仍由卡片置灰说明，不擅自改配置。
 */
export function exclusionPatch(
  current: Readonly<Record<string, string>>,
  patch: Readonly<Record<string, string | null>>,
  context: ExclusionContext,
): { patch: Record<string, string | null>; closed: AutoClosed[] } {
  const out: Record<string, string | null> = { ...patch };
  const closed: AutoClosed[] = [];
  const read = (key: string) => {
    const hit = Object.keys(out).find((name) => name.toLowerCase() === key.toLowerCase());
    if (hit) return out[hit];
    const base = Object.keys(current).find((name) => name.toLowerCase() === key.toLowerCase());
    return base ? current[base] : undefined;
  };
  const on = (key: string) => read(key)?.trim().toLowerCase() === '.true.';
  const touched = (key: string) =>
    Object.keys(patch).some((name) => name.toLowerCase() === key.toLowerCase()) &&
    patch[Object.keys(patch).find((name) => name.toLowerCase() === key.toLowerCase())!] !== null;
  const scheme = on('DEF_USE_PFT')
    ? 'PFT'
    : on('DEF_USE_PC')
      ? 'PC'
      : read('DEF_USE_LCT')?.trim().toLowerCase() === '.true.'
        ? (context.classification ?? context.subgrid ?? 'IGBP')
        : context.subgrid?.toUpperCase();
  const classification =
    read('DEF_SUBGRID_SCHEME')?.toUpperCase() === 'USGS' ? 'USGS' : context.classification;
  const site = ['site', 'single'].includes(context.domain ?? '');
  const catchment = context.grid === 'catchment';
  const close = (key: string, zh: string, en: string) => {
    if (key === 'DEF_TUNING_CROP_PLANTING_DAY') {
      if (
        (read(key) === undefined || read(key) === null) &&
        !on('DEF_USE_CROP') &&
        !on('DEF_USE_IRRIGATION')
      )
        return false;
      out[key] = null;
      if (on('DEF_USE_CROP')) out.DEF_USE_CROP = '.false.';
      if (on('DEF_USE_IRRIGATION')) out.DEF_USE_IRRIGATION = '.false.';
    } else {
      if (!on(key)) return false;
      out[key] = '.false.';
    }
    const [nameZh, nameEn] = processNames[key];
    closed.push({ key, zh: nameZh, en: nameEn, reasonZh: zh, reasonEn: en });
    return true;
  };
  // 材料拆成 family 开关后没有单一字段；“材料开着”= 任一 family 开或溶质名单非空。
  const materialFamilyKeys = ['DEF_USE_ISOTOPE', 'DEF_USE_METHANE', 'DEF_USE_SEDIMENT'];
  const materialOn = () =>
    materialFamilyKeys.some((key) => on(key)) ||
    (read('DEF_SOLUTE_NAMES') ?? '')
      .trim()
      .replace(/^(['"])(.*)\1$/, '$2')
      .trim() !== '';
  const materialTouched = () =>
    materialFamilyKeys.some((key) => touched(key)) || touched('DEF_SOLUTE_NAMES');
  const closeMaterials = (zh: string, en: string) => {
    if (!materialOn()) return false;
    for (const key of materialFamilyKeys) out[key] = '.false.';
    out.DEF_SOLUTE_NAMES = null;
    const [nameZh, nameEn] = processNames.material;
    closed.push({ key: 'material', zh: nameZh, en: nameEn, reasonZh: zh, reasonEn: en });
    return true;
  };
  // 成对互斥：本次选择的一方保留，另一方关闭。
  const pair = (a: string, b: string, zh: string, en: string) => {
    if (!on(a) || !on(b)) return false;
    return touched(a) && !touched(b) ? close(b, zh, en) : close(a, zh, en);
  };
  // Only verified active CH4 assets establish a routing dependency; unknown modes stay pending.
  const methaneNeedsRiver = context.processFiles?.some(
    (file) =>
      file.verified &&
      file.active_methane_asset === true &&
      file.entries.some(
        (entry) =>
          entry.path.toLowerCase() === 'def_methane%inundation_mode' &&
          !entry.unset &&
          ['routing', 'hybrid', 'dh_all_thr05', 'dyn_routing_hybrid'].includes(
            (entry.value ?? '')
              .trim()
              .replace(/^(['"])(.*)\1$/, '$2')
              .toLowerCase(),
          ),
      ),
  );
  for (let round = 0; round < 8; round++) {
    const changed = [
      !!scheme &&
        scheme !== 'PFT' &&
        scheme !== 'PC' &&
        close('DEF_USE_BGC', 'BGC 需要 PFT 或 PC 植被结构', 'BGC requires a PFT or PC structure'),
      !on('DEF_USE_BGC') &&
        close('DEF_USE_METHANE', '甲烷输运需要 BGC', 'Methane materials require BGC'),
      !flagOn(read('DEF_USE_GridRiverLakeFlow'), 'DEF_USE_GridRiverLakeFlow') &&
        close(
          'DEF_USE_SEDIMENT',
          '河道泥沙需要河湖汇流',
          'River sediment requires river-lake routing',
        ),
      !flagOn(read('DEF_USE_GridRiverLakeFlow'), 'DEF_USE_GridRiverLakeFlow') &&
        methaneNeedsRiver &&
        close(
          'DEF_USE_METHANE',
          '甲烷 routing/hybrid 淹没方案需要河湖汇流',
          'Methane routing/hybrid inundation requires river-lake routing',
        ),
      !on('DEF_USE_BGC') &&
        !context.compiledCrop &&
        close('DEF_TUNING_CROP_PLANTING_DAY', '作物过程需要 BGC', 'Crop processes require BGC'),
      site &&
        pair(
          'DEF_URBAN_RUN',
          'DEF_USE_BGC',
          '单点城市过程与 BGC 互斥',
          'Single-point urban processes and BGC are mutually exclusive',
        ),
      pair(
        'DEF_USE_LULCC',
        'DEF_USE_BGC',
        '土地覆盖变化与 BGC 互斥',
        'Land-cover change and BGC are mutually exclusive',
      ),
      (site || catchment || classification === 'USGS') &&
        close(
          'DEF_USE_LULCC',
          site
            ? '土地覆盖变化需要空间模拟'
            : catchment
              ? '流域单元网格不支持土地覆盖变化'
              : 'USGS 分类不支持土地覆盖变化',
          site
            ? 'Land-cover change requires a spatial simulation'
            : catchment
              ? 'Catchment grids do not support land-cover change'
              : 'USGS does not support land-cover change',
        ),
      (site || catchment) &&
        close(
          'DEF_USE_GridRiverLakeFlow',
          site ? '河湖汇流需要空间模拟' : '流域单元网格不能启用网格河湖汇流',
          site
            ? 'River-lake routing requires a spatial simulation'
            : 'Grid routing is unavailable for catchments',
        ),
      (site || !flagOn(read('DEF_USE_GridRiverLakeFlow'), 'DEF_USE_GridRiverLakeFlow')) &&
        close(
          'DEF_UnitCatchment_regional',
          site ? '区域单元汇流需要空间模拟' : '区域单元汇流需要河湖汇流',
          site
            ? 'Regional routing requires a spatial simulation'
            : 'Regional routing requires river-lake routing',
        ),
      pair(
        'DEF_UnitCatchment_regional',
        'DEF_USE_LULCC',
        '区域单元汇流与土地覆盖变化互斥',
        'Regional routing and land-cover change are mutually exclusive',
      ),
      catchment &&
        close(
          'DEF_URBAN_RUN',
          '流域单元网格不支持城市过程',
          'Catchment grids do not support urban processes',
        ),
      // 材料拆成 family 开关后没有单一字段；“关闭材料”要把三个开关全关并清空溶质名单。
      materialOn() &&
        on('DEF_URBAN_RUN') &&
        (touched('DEF_URBAN_RUN') && !materialTouched()
          ? closeMaterials(
              '示踪与物质输运与城市过程互斥',
              'Material and urban processes are mutually exclusive',
            )
          : close(
              'DEF_URBAN_RUN',
              '示踪与物质输运与城市过程互斥',
              'Material and urban processes are mutually exclusive',
            )),
      (catchment ||
        read('DEF_USE_Campbell_SOIL_MODEL')?.trim().toLowerCase() === '.true.' ||
        read('DEF_USE_VariablySaturatedFlow')?.trim().toLowerCase() === '.false.') &&
        closeMaterials(
          catchment
            ? '流域单元网格不支持示踪与物质输运'
            : '示踪与物质输运需要 van Genuchten 土壤方案与变饱和流',
          catchment
            ? 'Catchment grids do not support materials'
            : 'Materials require the van Genuchten soil scheme with variably saturated flow',
        ),
    ].some(Boolean);
    if (!changed) break;
  }
  const routing = regionalRoutingPatch(
    {
      DEF_USE_GridRiverLakeFlow: read('DEF_USE_GridRiverLakeFlow') ?? '',
      DEF_USE_LULCC: read('DEF_USE_LULCC') ?? '',
    },
    context.domain,
    context.grid,
  );
  for (const [key, value] of Object.entries(routing)) {
    if (read(key) !== value && (value === '.true.' || read(key) !== undefined)) out[key] = value;
  }
  return { patch: out, closed };
}
export function autoClosedText(closed: readonly AutoClosed[], en: boolean): string {
  return closed.length
    ? (en ? 'Automatically disabled: ' : '已自动关闭：') +
        closed
          .map((item) => (en ? `${item.en} (${item.reasonEn})` : `${item.zh}（${item.reasonZh}）`))
          .join(en ? '; ' : '；')
    : '';
}

export function parameterLocation(
  parameter: Descriptor,
  modelFields: readonly Pick<SchemaField, 'name'>[],
  en = false,
): string {
  const t = (zh: string, english: string) => (en ? english : zh);
  if (parameter.visibility === 'read-only-context')
    return t('只读上下文（自动管理）', 'Read-only context (managed automatically)');
  if (parameter.scope === 'land-cover-class')
    return t('模型版本 → 地类参数', 'Model version → land-cover parameters');
  if (['pft-type', 'pc-pft-component'].includes(parameter.scope))
    return t('模型版本 → 按植物类型调整参数', 'Model version → parameters by plant type');
  if (parameter.storage === 'process-parameter-file')
    return t('模型版本 → 过程文件参数', 'Model version → process-file parameters');
  if (modelParameterEditable(parameter, modelFields))
    return t('模型版本 → 模型系数', 'Model version → model coefficients');
  if (legacyMpiFields.includes(parameter.raw_key))
    return t(
      '范围与网格 → 并行布局（向导不单独编辑）',
      'Range and grid → parallel layout (not edited in the wizard)',
    );
  if (parameter.raw_key === 'DEF_simulation_time%spinup_sec')
    return t(
      '数据与时段 → 随预热日期管理（不单独编辑）',
      'Data and period → managed with spin-up dates (not edited separately)',
    );
  if (parameter.raw_key === 'DEF_dir_output')
    return t(
      '运行环境与保存位置 → 自动生成输出路径',
      'Run environment and save location → generated output directory',
    );
  const field = { name: parameter.raw_key, section: parameter.section };
  const step = simulationOptionField(field) ? 4 : simulationFieldStep(field);
  const labels = [
    t('运行环境与保存位置', 'Run environment and save location'),
    t('范围与网格', 'Range and grid'),
    t('数据与时段', 'Data and period'),
    t('模型结构与方案', 'Model structure and schemes'),
    t('检查与运行', 'Review and run'),
  ];
  const process = processSettingOwner(field);
  const owners: Record<string, string> = {
    DEF_USE_BGC: 'BGC',
    crop: t('作物设置', 'Crop settings'),
    DEF_URBAN_RUN: t('城市设置', 'Urban settings'),
    material: t('示踪与物质输运设置', 'Material settings'),
    DEF_USE_LULCC: t('土地覆盖变化设置', 'Land-cover change settings'),
    DEF_USE_GridRiverLakeFlow: t('汇流设置（按网格类型）', 'Routing settings (by grid type)'),
    PFT: t('PFT 专属设置', 'PFT settings'),
    PC: t('PC 专属设置', 'PC settings'),
    DEF_USE_VariablySaturatedFlow: t('变饱和流设置', 'Variably saturated flow settings'),
  };
  if (isForcingScheme(field.name))
    return labels[2] + t(' → 更多配置 → 强迫场处理', ' → More settings → Forcing processing');
  if (isSiteConfiguration(field.name))
    return labels[2] + t(' → 更多配置 → 单点专属设置', ' → More settings → Single-point settings');
  return labels[step - 1] + (owners[process ?? ''] ? ' → ' + owners[process!] : '');
}

const CONFIGURATION_REASONS: Record<string, string> = {
  '当前候选内核未编入 CROP，只支持 PFT 0..15':
    'CROP is not compiled into this kernel; only PFT 0..15 are supported',
  '已显式设置算例级系数，覆盖此 PFT 系数':
    'An explicit case-level coefficient overrides this PFT coefficient',
  '当前配置未启用所需次网格或过程，或所选类型不适用':
    'The required subgrid or process is disabled, or the selected type does not apply',
  适用过程与类型表默认值须按所选源码核对:
    'Verify applicable processes and type-table defaults against the selected source',

  '仅单点 LCT 植被地表使用；PFT/PC 参数来自 MOD_Const_PFT':
    'Only used by vegetated single-point LCT cases; PFT/PC parameters come from MOD_Const_PFT',
  需要先启用植物水力过程: 'Enable plant hydraulics first',
  '仅 Ball–Berry 气孔导度方案使用': 'Only used by the Ball-Berry stomatal conductance scheme',
  '仅 Medlyn 气孔导度方案使用': 'Only used by the Medlyn stomatal conductance scheme',
  '仅水分利用效率（WUE）气孔导度方案使用':
    'Only used by the water-use efficiency (WUE) stomatal conductance scheme',
  仅植被或城市地表使用: 'Only used on vegetated or urban surfaces',
  '开启植物水力过程时不使用（蒸腾上限只在关闭植物水力时起作用）':
    'Not used with plant hydraulics enabled; the transpiration limit applies only when it is disabled',
  仅湿地或动态湿地过程使用: 'Only used by wetland or dynamic wetland processes',
  当前内核没有活动计算路径使用此字段: 'No active computation in this kernel uses this field',
  当前单点地表不运行土壤水分过程: 'This single-point surface does not run soil hydrology',
  '仅 TOPMODEL 产流方案使用': 'Only used by the TOPMODEL runoff scheme',
  '需要 CROP 农田并启用灌溉': 'Requires CROP cropland with irrigation enabled',
  '仅单点 CROP 农田使用': 'Only used by single-point CROP cropland',
  '需要 BGC': 'Requires BGC',
  需要植被地表并启用植物水力过程: 'Requires a vegetated surface with plant hydraulics enabled',
  需要植被地表并启用臭氧胁迫: 'Requires a vegetated surface with ozone stress enabled',
  需要先选择一种强迫场降尺度模式: 'Select a forcing downscaling mode first',
  '仅长波降尺度方案 II 使用': 'Only used by longwave downscaling scheme II',
  '方案 II 仅在冰川地表使用此长波递减率':
    'Scheme II uses this longwave lapse rate only over glaciers',
  仅完整地形强迫降尺度使用: 'Only used by full terrain forcing downscaling',
  仅简化地形强迫降尺度使用: 'Only used by simplified terrain forcing downscaling',
  '流域侧向流自行计算产流，并自动开启变饱和流':
    'Catchment lateral flow computes runoff and automatically enables variably saturated flow',
  当前内核未编入这个功能: 'This feature is not compiled into the selected kernel',
  当前内核未编入河湖汇流: 'River and lake routing is not compiled into this kernel',
  河湖流已关闭: 'River and lake routing is disabled',
  '仅水库调度方案为 1 时使用': 'Only used with reservoir operation scheme 1',
  '由软件按模拟范围与 LULCC 自动决定':
    'Determined automatically from the simulation domain and LULCC',
  'CoLM 当前只读取并广播此字段，没有任何计算路径使用它':
    'CoLM reads and broadcasts this field, but no computation uses it',
  '空间算例没有站点，站点字段不适用': 'Site fields do not apply to spatial cases',
  '由向导选择的流域网格文件决定；要换网格请重新建算例':
    'Determined by the selected catchment mesh; create a new case to change the mesh',
  只有流域网格使用: 'Only used by catchment meshes',
  '流域网格使用 DEF_CatchmentMesh_data，不读这个字段':
    'Catchment meshes use DEF_CatchmentMesh_data instead of this field',
  '由向导生成或选择的网格文件决定；要换网格请重新建算例':
    'Determined by the generated or selected mesh; create a new case to change it',
  '网格已按建例时的分辨率生成；要换分辨率请重新建算例':
    'The mesh uses the creation-time resolution; create a new case to change resolution',
  只有经纬度网格使用: 'Only used by latitude-longitude grids',
  '模拟范围取自建例时的网格；要换范围请重新建算例':
    'The domain comes from the creation-time mesh; create a new case to change it',
  '分块与 MPI IO 分组用缺省值即可，Rust 引擎在进程内多线程运行':
    'Use default block and MPI I/O groups; the Rust engine uses threads within one process',
  流域网格的侧向流不读这个字段: 'Catchment lateral flow does not read this field',
  '当前内核未编入 CaMa-Flood': 'CaMa-Flood is not compiled into this kernel',
  当前内核未编入网格河湖汇流: 'Grid river and lake routing is not compiled into this kernel',
  '需要：TOPMODEL 产流（0）、LCT 次网格、变饱和流，且不开 LULCC 与城市':
    'Requires TOPMODEL runoff (0), LCT and variably saturated flow, with LULCC and urban mode disabled',
  只有水同位素使用: 'Only used by water isotopes',
  '单点没有物质强迫，不能分馏':
    'Single-point cases have no material forcing and cannot use fractionation',
  仅漫滩回馈陆面时使用: 'Only used when floodplain water feeds back to the land surface',
  只有非结构网格内核写向量历史: 'Only unstructured-grid kernels write vector history',
  '仅 Fortran 引擎生效；Rust 引擎不做平衡检查':
    'Only applies to Fortran; the Rust engine does not check equilibrium',
  '只有甲烷的卫星（GIEMS）淹没方案读取':
    'Only read by the satellite (GIEMS) methane inundation scheme',
  '模拟范围跨了多个分块，Rust 引擎的基流优化只支持单块区域，仅 Fortran 引擎生效':
    'The domain spans multiple blocks; Rust baseflow optimization supports one block only. Use Fortran for multiple blocks',
  'CoLM 读入后不使用此字段；次网格由 LCT/PFT/PC 开关决定':
    'CoLM does not use this field after reading it; LCT/PFT/PC switches select the subgrid',
  '只有经纬度网格输出 2m WMO 气温': 'Only latitude-longitude grids output 2 m WMO air temperature',
  '网格由向导生成并已锁定；要改范围或掩膜请重新建算例':
    'The generated mesh is locked; create a new case to change the domain or mask',
  '仅 PC 次网格使用': 'Only used by the PC subgrid',
  '仅 PFT 次网格使用': 'Only used by the PFT subgrid',
  '由「输出变量」页管理，勾选写在算例目录的 history.nml':
    'Managed in Output variables; selections are written to history.nml in the case directory',
  '只影响 Fortran 引擎的读写方式，不改变结果': 'Only affects Fortran I/O, without changing results',
  'Rust 引擎总是用站点文件里的城市参数，改读 rawdata 仅 Fortran 引擎生效':
    'Rust always uses urban parameters from the site file; rawdata is supported only by Fortran',
  '城市单点不按这个开关读 LAI': 'Urban single-point cases do not use this switch to read LAI',
  'Rust 引擎尚未移植（网格历史假定 patch 不被屏蔽），仅 Fortran 引擎生效':
    'Not implemented in Rust, where grid history assumes unmasked patches; applies only to Fortran',
  "Rust 引擎只写单文件（'one'）历史，'block' 仅 Fortran 引擎生效":
    "Rust writes single-file ('one') history only; 'block' is supported only by Fortran",
  'Rust 引擎尚未移植，仅 Fortran 引擎生效': 'Not implemented in Rust; applies only to Fortran',
  '流域侧向流的基流优化 Rust 引擎尚未移植，仅 Fortran 引擎生效':
    'Catchment lateral-flow baseflow optimization is not implemented in Rust; applies only to Fortran',
  'SinglePoint 执行路径不会使用这个字段': 'The SinglePoint execution path does not use this field',
  '单点历史 writer 不使用压缩；此设置仅用于空间/向量历史输出':
    'Single-point history does not use compression. This setting applies to spatial or vector history',
  'SinglePoint 普通历史文件不使用此压缩设置':
    'Regular SinglePoint history does not use this compression setting',
  '当前内核未启用 HYPERSPECTRAL': 'HYPERSPECTRAL is not enabled in this kernel',
  由选择站点并建算例按站点自动确定: 'Determined from the selected site when creating the case',
  '仅自然地表的 PFT/PC 次网格使用': 'Only used by natural-surface PFT/PC subgrids',
  '仅 CROP 内核的作物地表使用': 'Only used by crop surfaces with a CROP kernel',
  仅水体站点使用: 'Only used by water-body sites',
  需要先启用基岩过程: 'Enable bedrock processes first',
  'Rust 引擎只读月尺度 LAI，8 天 LAI 尚未移植':
    'Rust reads monthly LAI only; 8-day LAI is not implemented',
  'Rust 引擎只读站点文件里的 LAI，从 landdata 读取尚未移植，仅 Fortran 引擎生效':
    'Rust reads LAI from the site file; reading landdata LAI is supported only by Fortran',
  'LAI 由 BGC 叶碳反馈计算': 'LAI is computed from BGC leaf-carbon feedback',
  '当前按站点文件读取 LAI': 'LAI is currently read from the site file',
  需要先启用叶面积指数逐年变化: 'Enable yearly LAI changes first',
  '逐年 LAI 使用模拟年份，不使用单一地表数据年份':
    'Yearly LAI uses simulation years rather than a single land-data year',
  'LULCC 要求月尺度、逐年变化的 LAI': 'LULCC requires monthly LAI with yearly changes',
  '当前次网格会自动使用月尺度 LAI': 'This subgrid automatically uses monthly LAI',
  '需要先启用 LULCC': 'Enable LULCC first',
  当前方案按地表覆盖类型估算土壤反照率: 'This scheme estimates soil albedo from land-cover type',
  需要先启用土壤初始场: 'Enable soil initialization data first',
  需要先启用积雪初始场: 'Enable snow initialization data first',
  '需要先启用 CN 初始场': 'Enable CN initialization data first',
  仅独立地下水位初始化使用: 'Only used for separate water-table initialization',
  土壤初始场已经包含地下水位初值: 'Soil initialization already includes the initial water table',
  仅完整地形强迫降尺度需要外部高分辨率地形目录:
    'Only full terrain downscaling requires an external high-resolution terrain directory',
  '简单降尺度已开启；先关闭它才能开启完整降尺度':
    'Simplified downscaling is enabled; disable it before enabling full downscaling',
  '完整降尺度已开启；先关闭它才能开启简单降尺度':
    'Full downscaling is enabled; disable it before enabling simplified downscaling',
  '站点 POINT 强迫场始终循环同一文件，此开关不会改变读入':
    'Site POINT forcing always cycles the same file; this switch does not change reading',
  '当前内核已编入扩展截留模块，8 种方案在 Fortran 引擎里都有计算路径；Rust 引擎只支持 1 与 8':
    'The kernel includes extended interception: Fortran supports all eight schemes, while Rust supports 1 and 8',
  '当前引擎与内核支持 CoLM2014（1）与 CoLM2024（8）两种方案':
    'The selected engine and kernel support CoLM2014 (1) and CoLM2024 (8)',
  '当前内核未编入 extend_interception，可用 CoLM2014（1）与 CoLM2024（8）两种方案':
    'This kernel lacks extend_interception; CoLM2014 (1) and CoLM2024 (8) are available',
  '仅 MATSIRO 截留方案使用': 'Only used by the MATSIRO interception scheme',
  'LCT + van Genuchten 下 CoLM 会自动关闭土壤表面阻抗':
    'CoLM automatically disables soil surface resistance for LCT with van Genuchten',
  'van Genuchten 下 CoLM 会自动启用 VSF': 'CoLM automatically enables VSF with van Genuchten',
  '仅 VIC runoff 使用': 'Only used by VIC runoff',
  '网格 VIC 模式使用网格参数文件': 'Grid VIC mode uses a grid parameter file',
  '标量 VIC 模式使用文本参数文件': 'Scalar VIC mode uses a text parameter file',
  流域侧向流自动打开动态湖泊: 'Catchment lateral flow automatically enables dynamic lakes',
  '没开变饱和流（VSF）时 CoLM 会自动关闭动态湖泊':
    'CoLM automatically disables dynamic lakes when variably saturated flow (VSF) is disabled',
  'Rust 引擎尚未验证动态湖泊与城市模型同开，仅 Fortran 引擎生效':
    'Dynamic lakes with urban mode have not been validated in Rust; applies only to Fortran',
  仅湿地站点使用: 'Only used by wetland sites',
  '由甲烷淹没方案决定：dynamic_wtd / hybrid 时打开，其余关闭':
    'Determined by methane inundation: enabled for dynamic_wtd or hybrid, otherwise disabled',
  只有甲烷输运使用: 'Only used by methane material',
  '当前内核未启用 CROP': 'CROP is not enabled in this kernel',
  '当前站点不是植被地表，不会使用叶片或冠层过程':
    'This site is not vegetated and does not use leaf or canopy processes',
  需要先启用臭氧胁迫: 'Enable ozone stress first',
  仅从文件读取臭氧数据时使用: 'Only used when reading ozone data from a file',
  '请先解决 Medlyn 与 WUE 同时开启的方案冲突': 'Resolve the conflict between Medlyn and WUE first',
  'CoLM 会从运行时目录派生 SNICAR 数据文件':
    'CoLM derives the SNICAR data file from the runtime directory',
  '需要先启用 SNICAR': 'Enable SNICAR first',
  需要先读取气溶胶数据: 'Enable aerosol-data reading first',
  'WUEST 已开启；两种气孔方案不能同时开启':
    'WUEST is enabled; the two stomatal schemes cannot be enabled together',
  'Medlyn 已开启；两种气孔方案不能同时开启':
    'Medlyn is enabled; the two stomatal schemes cannot be enabled together',
  需要先启用城市模型: 'Enable the urban model first',
  '当前 rawdata 未提供 NCAR 城市属性，只能使用 LCZ':
    'The current rawdata lacks NCAR urban properties; only LCZ is available',
  城市模式会自动关闭这个过程: 'Urban mode automatically disables this process',
  需要先启用任一种示踪或输运物质: 'Enable at least one material first',
  '当前没有启用同位素，不使用水同位素参数':
    'Isotopes are disabled; water-isotope parameters are not used',
  '由内核或其他路径自动派生，只读显示': 'Derived by the kernel or another path; read-only',
  '由作物站点文件决定，固定开启作物过程': 'The site file requires crop processes',
  '由 CH4 参数文件的淹没方案派生，case.nml 里的值不生效':
    'Derived from the CH4 parameter file inundation scheme; the case.nml value has no effect',
};

export function configurationReason(reason?: string | null, en = false): string | undefined {
  if (!reason || reason === '适用条件待按所选源码、算例和内核核对；目录默认值仅供参考')
    return undefined;
  return en ? (CONFIGURATION_REASONS[reason] ?? reason) : reason;
}
