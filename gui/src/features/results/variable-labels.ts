import { RECOMMENDED_VARIABLES, type HistoryVariableItem } from '../cases/history-variables';

/** 18 CDR / 增强岩石风化（ERW）专属输出变量中英文标注与描述。 */
export const CDR_VARIABLE_LABELS: HistoryVariableItem[] = [
  {
    name: 'CDR_SOIL_PH_PW',
    label_zh: '土壤原位孔隙水 pH',
    label_en: 'In-situ soil porewater pH',
    category: 'carbon',
    long_name: 'in-situ soil porewater pH',
  },
  {
    name: 'CDR_SOIL_PH_LAB',
    label_zh: '实验室水土提取 pH',
    label_en: 'Laboratory slurry soil pH',
    category: 'carbon',
    long_name: 'simulated laboratory slurry soil pH',
  },
  {
    name: 'CDR_SOIL_PCO2',
    label_zh: '土壤孔隙 CO2 分压',
    label_en: 'Soil pore-air pCO2',
    category: 'carbon',
    long_name: 'soil pore-air CO2 partial pressure',
  },
  {
    name: 'CDR_ROCK_MASS',
    label_zh: '土壤未溶残留岩粉质量',
    label_en: 'Undissolved feedstock rock mass',
    category: 'carbon',
    long_name: 'undissolved feedstock rock mass',
  },
  {
    name: 'CDR_DISS_RATE',
    label_zh: '岩石矿物溶解速率',
    label_en: 'Feedstock rock dissolution rate',
    category: 'carbon',
    long_name: 'feedstock rock dissolution rate',
  },
  {
    name: 'CDR_SOIL_SIC',
    label_zh: '次生土壤无机碳库 (SIC)',
    label_en: 'Secondary soil inorganic carbon (SIC)',
    category: 'carbon',
    long_name: 'secondary/residual soil inorganic carbon',
  },
  {
    name: 'CDR_SOIL_AMSI',
    label_zh: '次生无定形二氧化硅 (am-Si)',
    label_en: 'Secondary amorphous silica (am-Si)',
    category: 'carbon',
    long_name: 'secondary soil amorphous silica',
  },
  {
    name: 'CDR_NET_SOIL_CO2',
    label_zh: '净土壤风化固碳通量',
    label_en: 'Net soil weathering CO2 uptake',
    category: 'carbon',
    long_name: 'net soil weathering CO2 uptake rate',
  },
  {
    name: 'CDR_LEACH_TA',
    label_zh: '总碱度淋溶通量 (TA)',
    label_en: 'Total alkalinity leaching flux',
    category: 'carbon',
    long_name: 'total alkalinity leaching flux',
  },
  {
    name: 'CDR_LEACH_DIC',
    label_zh: '溶解无机碳淋溶通量 (DIC)',
    label_en: 'DIC leaching flux',
    category: 'carbon',
    long_name: 'dissolved inorganic carbon leaching flux',
  },
  {
    name: 'CDR_NOX_FLUX',
    label_zh: 'pH 耦合土壤 NOx 排放通量',
    label_en: 'BGC-coupled soil NOx emission',
    category: 'carbon',
    long_name: 'BGC-coupled soil NOx emission rate',
  },
  {
    name: 'CDR_NH3_FRAC',
    label_zh: '土壤游离态氨气挥发比例 (NH3)',
    label_en: 'Free NH3 volatilization fraction',
    category: 'carbon',
    long_name: 'free NH3/(NH3+NH4+) volatilization fraction',
  },
  {
    name: 'CDR_RIV_PH',
    label_zh: '河道水体平均 pH',
    label_en: 'Mean river channel water pH',
    category: 'carbon',
    long_name: 'mean river channel water pH',
  },
  {
    name: 'CDR_RIV_OMEGA_CAL',
    label_zh: '河道方解石饱和指数 (Ω_calcite)',
    label_en: 'River calcite saturation state (Omega)',
    category: 'carbon',
    long_name: 'mean river calcite saturation state',
  },
  {
    name: 'CDR_RIV_DEGAS_CO2',
    label_zh: '河道 CO2 脱气通量',
    label_en: 'River CO2 degassing flux',
    category: 'carbon',
    long_name: 'riverine CO2 degassing flux',
  },
  {
    name: 'CDR_RIV_CACO3_PRECIP',
    label_zh: '河道碳酸钙再沉淀损失通量',
    label_en: 'River CaCO3 precipitation loss flux',
    category: 'carbon',
    long_name: 'riverine CaCO3 precipitation carbon loss flux',
  },
  {
    name: 'CDR_OCEAN_EXPORT_TA',
    label_zh: '入海口净总碱度输出通量',
    label_en: 'Ocean-export total alkalinity flux',
    category: 'carbon',
    long_name: 'river mouth net total alkalinity export flux',
  },
  {
    name: 'CDR_OCEAN_NET_CDR',
    label_zh: '入海口碱度折算碳汇（单算例含背景，需扣对照）',
    label_en:
      'Ocean alkalinity CO2 sequestration flux (single-run gross; subtract Control for net CDR)',
    category: 'carbon',
    long_name:
      'single-run river-mouth alkalinity-equivalent CO2 sequestration flux (subtract zero-rock Control for net ERW CDR)',
  },
];

/** One variable of the history catalog (`colm-cli history-catalog`). */
export type CatalogVariable = {
  name: string;
  units?: string | null;
  long_name?: string | null;
  kind: string;
  dimensions: unknown[];
};

// 输出文件里的名字是 `f_<开关名>`；模拟页与 CDR 变量名登记后，去掉可选前缀 `f_` 再查。
const ALL_KNOWN_VARIABLES: HistoryVariableItem[] = [
  ...RECOMMENDED_VARIABLES,
  ...CDR_VARIABLE_LABELS,
];
const byName = new Map(ALL_KNOWN_VARIABLES.map((item, order) => [item.name, { item, order }]));
const known = (name: string) => byName.get(name) ?? byName.get(name.replace(/^f_/, ''));

/** 变量的人话名字：模拟页那套中英文名；没登记的用文件里的 `long_name`；都没有才用原名。 */
export function variableTitle(name: string, en: boolean, longName?: string | null): string {
  const entry = known(name)?.item;
  if (entry) return en ? entry.label_en : entry.label_zh;
  return longName?.trim() || name;
}

/** 下拉框里的一项：名字后面带上原始变量名，方便和 NetCDF 对照。 */
export function variableOption(variable: CatalogVariable, en: boolean): string {
  const title = variableTitle(variable.name, en, variable.long_name);
  const units = variable.units?.trim();
  const named =
    title === variable.name
      ? title
      : `${title}${en ? ` (${variable.name})` : `（${variable.name}）`}`;
  return units && units !== '-' ? `${named} · ${units}` : named;
}

/**
 * 能画成时序的变量：单点的 `(time)` 序列，或区域模拟的 `(time, lat, lon)` 格点（画区域平均）。
 * 坐标、常量、剖面不列。模拟页推荐的核心量排在前面，其余按名字。
 */
export function chartVariables(variables: CatalogVariable[]): CatalogVariable[] {
  return variables
    .filter((item) => (item.kind === 'series' || item.kind === 'grid') && item.name !== 'time')
    .sort((a, b) => {
      const ka = known(a.name)?.order ?? Infinity,
        kb = known(b.name)?.order ?? Infinity;
      return ka === kb ? a.name.localeCompare(b.name) : ka - kb;
    });
}

/** 这次结果是不是区域（格点）模拟：有任何格点变量就是。 */
export function isGridCatalog(variables: CatalogVariable[]): boolean {
  return variables.some((item) => item.kind === 'grid');
}

/**
 * 读结果的错误换成人话：服务器上的引擎还是旧版时，格点变量的区域平均和空间分布图都读不了
 * （旧版 `series` 报 "is not a (time, patch) series"，旧版没有 `history-map` 这个命令）。
 */
export function readErrorText(error: unknown, en: boolean): string {
  const text = String(error);
  if (/not a \(time, patch\) series|history-map|single-point scalar time series/.test(text))
    return en
      ? 'The engine on the server is too old to read grid results. Submit one run on this server with this app version (it builds the new engine), then look again.'
      : '服务器上的引擎版本较旧，还读不了格点结果。用新版软件在这台服务器上提交一次运行（会编译新引擎）后再看。';
  return text;
}
