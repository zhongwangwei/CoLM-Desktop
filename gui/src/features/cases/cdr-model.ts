export type CdrApplicationMode = 'annual' | 'once' | 'continuous' | 'schedule';
export type CdrBufferMode = 'cec_appelo' | 'cec_gaines_thomas' | 'beerling_logistic';
export type CdrWettingMode = 'pore_scale' | 'power_law';
export type CdrTexture = 'sand' | 'loam' | 'clay';
export type CdrBackgroundMode = 'perturbation_plus_background' | 'full_solute';

export interface CdrConfigState {
  enabled: boolean;
  pathways: string[];
  preset: string | null;
  mineral_fractions: Record<string, number>;
  psd_csv: string | null;
  p80_um: number;
  n_bins: number;
  fractal_dim: number;
  field_factor: number;

  application_mode: string;
  rate_t_ha: number;
  tillage_depth_m: number;
  apply_day_of_year: number;
  schedule: [number, number][];
  years: number[];
  cropland_only: boolean;
  allowed_landtypes: number[];
  max_initial_ph: number | null;
  application_map_file: string | null;

  buffer_mode: string;
  appelo_alpha: number;
  default_soil_ph: number;
  default_texture: string;
  wetting_mode: string;
  pore_mixing_alpha: number;
  moisture_exponent: number;
  enable_biotic_enhancement: boolean;
  enable_al_inhibition: boolean;
  enable_secondary_amsi: boolean;
  lab_ph_water_ratio: number;
  lab_ph_cacl2_mol_l: number;
  enable_crop_organic_acid: boolean;
  nitrification_acid_stoich: number;
  calcite_fast_eq: boolean;
  al_cap_mol_l: number;
  soilgrids_dir: string | null;
  soil_ph_file: string | null;
  cec_file: string | null;

  enable_n_ph_coupling: boolean;
  enable_val_martin_gross_nmin: boolean;
  no_frozen_nitrif_denitrif: boolean;
  crop_ph_floor: boolean;
  denit_ph_cropland_only: boolean;
  enable_soc_ph_scaling: boolean;
  soc_ph_50_lo: number;
  soc_ph_50_hi: number;
  soc_ph_slope: number;
  soc_ph_bounds: [number, number];
  enable_soc_ca_stabilization: boolean;
  soc_ca_alpha_stab: number;
  soc_ca_half_sat_mol_l: number;
  p_fert_gain_max: number;

  river_enabled: boolean;
  background_mode: string;
  default_bg_alk_mol_l: number;
  default_bg_dic_mol_l: number;
  default_bg_ca_mol_l: number;
  default_bg_mg_mol_l: number;
  enable_degassing: boolean;
  allow_river_ingassing: boolean;
  enable_calcite_precip: boolean;
  omega_crit: number;
  k_calcite_mol_m2_s: number;
  n_calcite: number;
  ocean_salinity_psu: number;
  ocean_temp_c: number;
  background_file: string | null;

  write_layered_diagnostics: boolean;
}

export interface CdrPresetMineral {
  mineral: string;
  fraction: number;
}

export interface CdrCompatibility {
  engine_requires_rust: boolean;
  is_spatial: boolean;
  has_bgc: boolean;
  has_river: boolean;
  has_vsf: boolean;
}

export interface CdrConfigResponse {
  exists: boolean;
  enabled: boolean;
  path: string;
  raw_toml: string;
  config: CdrConfigState;
  presets: Record<string, CdrPresetMineral[]>;
  minerals: string[];
  validation_error: string | null;
  default_data_dir: string | null;
  compatibility: CdrCompatibility;
}

export interface CdrPsdBin {
  diameter_um: number;
  radius_m: number;
  mass_fraction: number;
  cumulative_pct: number;
}

export interface CdrPsdPreview {
  bins: CdrPsdBin[];
  d50_um: number;
  p80_um: number;
}

export interface CdrCloneControlResponse {
  ok: boolean;
  control_dir: string;
  case_name: string;
}

export interface CdrSummaryKpis {
  applied_rock_t_ha: number;
  dissolved_rock_t_ha: number;
  dissolved_pct: number;
  net_soil_co2_t_ha: number;
  leach_ta_kmol_ha: number;
  leach_dic_t_co2_ha: number;
  river_degas_t_co2: number;
  river_precip_t_co2: number;
  ocean_net_cdr_t_co2: number;
  gross_ocean_alk_cdr_t_co2?: number;
  control_ocean_alk_cdr_t_co2?: number;
  capture_ratio_tco2_per_trock: number;
  max_omega_calcite: number;
  mean_nox_flux: number;
  mean_nh3_frac: number;
  latest_ph_pw: number | null;
  latest_ph_lab: number | null;
  delta_ph_pw?: number | null;
  delta_ph_lab?: number | null;
}

export interface CdrSummarySeries {
  time: number[];
  ph_pw: (number | null)[];
  ph_lab: (number | null)[];
  rock_mass_t_ha: (number | null)[];
  net_soil_co2_rate: (number | null)[];
  nox_flux: (number | null)[];
  nh3_frac: (number | null)[];
  ph_pw_layers?: (number | null)[][] | null;
  ph_lab_layers?: (number | null)[][] | null;
}

export interface CdrSummaryResponse {
  available: boolean;
  paired_control?: boolean;
  control_dir?: string | null;
  river_accounting_mode?: string;
  files?: number;
  layered?: boolean;
  has_river?: boolean;
  kpis?: CdrSummaryKpis;
  series?: CdrSummarySeries;
}

export const MINERAL_PALETTE: Record<string, { color: string; zh: string; en: string }> = {
  wollastonite: { color: '#e45756', zh: '硅灰石', en: 'Wollastonite' },
  olivine: { color: '#72b7b2', zh: '橄榄石', en: 'Olivine' },
  diopside: { color: '#6baed6', zh: '透辉石', en: 'Diopside' },
  enstatite: { color: '#3182bd', zh: '顽火辉石', en: 'Enstatite' },
  anorthite: { color: '#4c78a8', zh: '钙长石', en: 'Anorthite' },
  bytownite: { color: '#3b6796', zh: '倍长石', en: 'Bytownite' },
  labradorite: { color: '#5b8bbd', zh: '拉长石', en: 'Labradorite' },
  andesine: { color: '#759cc8', zh: '中长石', en: 'Andesine' },
  oligoclase: { color: '#90afd3', zh: '更长石', en: 'Oligoclase' },
  albite: { color: '#abc3de', zh: '钠长石', en: 'Albite' },
  kfeldspar: { color: '#b279a2', zh: '钾长石', en: 'K-feldspar' },
  quartz: { color: '#bab0ac', zh: '石英（惰性）', en: 'Quartz (inert)' },
  apatite: { color: '#ff9da6', zh: '磷灰石', en: 'Apatite' },
  ilmenite: { color: '#525252', zh: '钛铁矿', en: 'Ilmenite' },
  magnetite: { color: '#252525', zh: '磁铁矿', en: 'Magnetite' },
  calcite: { color: '#f58518', zh: '方解石', en: 'Calcite' },
  clinochlore: { color: '#54a24b', zh: '斜绿泥石', en: 'Clinochlore' },
  epidote: { color: '#88d27a', zh: '绿帘石', en: 'Epidote' },
  tremolite: { color: '#9d755d', zh: '透闪石', en: 'Tremolite' },
};

export const PRESET_LABELS: Record<string, { zh: string; en: string }> = {
  Blue_Ridge_2_CaCO3: {
    zh: 'Blue Ridge 玄武岩（含 2% CaCO₃，Beerling 2024）',
    en: 'Blue Ridge Basalt (+2% CaCO3, Beerling 2024)',
  },
  Blue_Ridge_2: {
    zh: 'Blue Ridge 纯硅酸盐玄武岩（零初始碳酸盐）',
    en: 'Blue Ridge Pure Silicate Basalt (zero calcite)',
  },
  Minnesota_1: {
    zh: 'Minnesota_1 玄武岩',
    en: 'Minnesota_1 Basalt',
  },
  New_Jersey_1: {
    zh: 'New_Jersey_1 玄武岩',
    en: 'New_Jersey_1 Basalt',
  },
  Oregon_1: {
    zh: 'Oregon_1 富玻璃质玄武岩',
    en: 'Oregon_1 Glass-Rich Basalt',
  },
  US_Basalt_Avg: {
    zh: 'US_Basalt_Avg 美国玄武岩均值',
    en: 'US_Basalt_Avg Composite Basalt',
  },
};

export const CDR_SOIL_DEPTHS_LABEL: readonly string[] = [
  'L1 (0–1.75 cm)',
  'L2 (1.75–4.5 cm)',
  'L3 (4.5–9.1 cm)',
  'L4 (9.1–16.6 cm)',
  'L5 (16.6–28.9 cm)',
  'L6 (28.9–49.3 cm)',
  'L7 (49.3–82.9 cm)',
  'L8 (82.9–138.3 cm)',
  'L9 (138.3–229.6 cm)',
  'L10 (229.6–380.2 cm)',
];

export function presetLabel(name: string, en: boolean): string {
  const entry = PRESET_LABELS[name];
  if (entry) return en ? entry.en : entry.zh;
  return name.replaceAll('_', ' ');
}

export function mineralLabel(name: string, en: boolean): string {
  const key = name.trim().toLowerCase();
  const entry = MINERAL_PALETTE[key];
  if (entry) return en ? entry.en : entry.zh;
  return name;
}

export function doyToMonthDay(doy: number, en: boolean): string {
  const clamped = Math.max(1, Math.min(365, Math.round(doy || 1)));
  const months = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
  let rem = clamped;
  let m = 0;
  while (m < months.length - 1 && rem > months[m]) {
    rem -= months[m];
    m += 1;
  }
  const monthNames = [
    'Jan',
    'Feb',
    'Mar',
    'Apr',
    'May',
    'Jun',
    'Jul',
    'Aug',
    'Sep',
    'Oct',
    'Nov',
    'Dec',
  ];
  return en ? `${monthNames[m]} ${rem}` : `${m + 1} 月 ${rem} 日`;
}

export function resolveActiveMinerals(
  config: CdrConfigState,
  presets: Record<string, CdrPresetMineral[]>,
): { mineral: string; fraction: number; color: string }[] {
  const rows: { mineral: string; fraction: number }[] =
    config.preset && presets[config.preset]
      ? presets[config.preset].map((item) => ({
          mineral: item.mineral,
          fraction: item.fraction,
        }))
      : Object.entries(config.mineral_fractions)
          .filter(([, f]) => Number.isFinite(f) && f > 0)
          .map(([mineral, fraction]) => ({ mineral, fraction }));
  const total = rows.reduce((acc, r) => acc + r.fraction, 0);
  if (total <= 0) return [];
  return rows
    .map((r) => ({
      mineral: r.mineral,
      fraction: r.fraction / total,
      color: MINERAL_PALETTE[r.mineral.toLowerCase()]?.color ?? '#8c8c8c',
    }))
    .sort((a, b) => b.fraction - a.fraction);
}

export interface ParsedListResult<T> {
  values: T[];
  invalid: string[];
}

export function parseCsvNumbers(raw: string): number[] {
  return raw
    .split(/[,\s]+/)
    .map((part) => part.trim())
    .filter(Boolean)
    .map((part) => Number(part))
    .filter((n) => Number.isFinite(n));
}

export function normalizeScheduleYears(raw: string): number[] {
  return [
    ...new Set(
      parseCsvNumbers(raw)
        .map((n) => Math.trunc(n))
        .filter((y) => y >= 1 && y <= 9999),
    ),
  ].sort((a, b) => a - b);
}

export function parseSchedulePairs(raw: string): [number, number][] {
  const out: [number, number][] = [];
  for (const token of raw
    .split(',')
    .map((s) => s.trim())
    .filter(Boolean)) {
    const parts = token
      .split(/[:@/\s]+/)
      .map((s) => s.trim())
      .filter(Boolean);
    if (parts.length !== 2) continue;
    const doy = Math.trunc(Number(parts[0]));
    const rate = Number(parts[1]);
    if (Number.isFinite(doy) && doy >= 1 && doy <= 366 && Number.isFinite(rate) && rate >= 0) {
      out.push([doy, rate]);
    }
  }
  return out;
}

export function parseAllowedLandtypesStrict(raw: string): ParsedListResult<number> {
  const values: number[] = [];
  const seen = new Set<number>();
  const invalid: string[] = [];
  const trimmed = raw.trim();
  if (!trimmed) return { values, invalid };

  const tokens = trimmed.split(/[,\s]+/).filter(Boolean);
  if (tokens.length === 0) return { values, invalid: [trimmed] };

  for (const token of tokens) {
    if (!/^\d+$/.test(token)) {
      invalid.push(token);
      continue;
    }
    const n = Number(token);
    if (!Number.isSafeInteger(n)) {
      invalid.push(token);
      continue;
    }
    if (!seen.has(n)) {
      seen.add(n);
      values.push(n);
    }
  }
  return { values, invalid };
}

export function parseScheduleYearsStrict(raw: string): ParsedListResult<number> {
  const seen = new Set<number>();
  const invalid: string[] = [];
  const trimmed = raw.trim();
  if (!trimmed) return { values: [], invalid };

  const tokens = trimmed.split(/[,\s]+/).filter(Boolean);
  if (tokens.length === 0) return { values: [], invalid: [trimmed] };

  for (const token of tokens) {
    if (!/^\d+$/.test(token)) {
      invalid.push(token);
      continue;
    }
    const y = Number(token);
    if (!Number.isSafeInteger(y) || y < 1 || y > 9999) {
      invalid.push(token);
      continue;
    }
    seen.add(y);
  }
  return { values: [...seen].sort((a, b) => a - b), invalid };
}

export function parseSchedulePairsStrict(raw: string): ParsedListResult<[number, number]> {
  const values: [number, number][] = [];
  const invalid: string[] = [];
  const trimmed = raw.trim();
  if (!trimmed) return { values, invalid };

  const tokens = trimmed
    .split(',')
    .map((s) => s.trim())
    .filter(Boolean);
  if (tokens.length === 0) return { values, invalid: [trimmed] };

  for (const token of tokens) {
    const parts = token
      .split(/[:@/\s]+/)
      .map((s) => s.trim())
      .filter(Boolean);
    if (parts.length !== 2 || !/^\d+$/.test(parts[0])) {
      invalid.push(token);
      continue;
    }
    const doy = Number(parts[0]);
    if (!Number.isSafeInteger(doy) || doy < 1 || doy > 366) {
      invalid.push(token);
      continue;
    }
    if (!/^(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?$/.test(parts[1])) {
      invalid.push(token);
      continue;
    }
    const rate = Number(parts[1]);
    if (!Number.isFinite(rate) || rate < 0) {
      invalid.push(token);
      continue;
    }
    values.push([doy, rate]);
  }
  return { values, invalid };
}

export function formatSchedulePairs(pairs: [number, number][]): string {
  return pairs.map(([doy, rate]) => `${doy}:${rate}`).join(', ');
}

export function defaultCdrConfig(): CdrConfigState {
  return {
    enabled: false,
    pathways: ['erw'],
    preset: 'Blue_Ridge_2_CaCO3',
    mineral_fractions: {},
    psd_csv: null,
    p80_um: 100.0,
    n_bins: 8,
    fractal_dim: 0.33,
    field_factor: 0.33,
    application_mode: 'annual',
    rate_t_ha: 40.0,
    tillage_depth_m: 0.15,
    apply_day_of_year: 120,
    schedule: [],
    years: [],
    cropland_only: false,
    allowed_landtypes: [],
    max_initial_ph: null,
    application_map_file: null,
    buffer_mode: 'cec_appelo',
    appelo_alpha: 1.0,
    default_soil_ph: 6.2,
    default_texture: 'loam',
    wetting_mode: 'pore_scale',
    pore_mixing_alpha: 0.2,
    moisture_exponent: 0.85,
    enable_biotic_enhancement: true,
    enable_al_inhibition: true,
    enable_secondary_amsi: true,
    lab_ph_water_ratio: 1.0,
    lab_ph_cacl2_mol_l: 0.0,
    enable_crop_organic_acid: true,
    nitrification_acid_stoich: 2.0,
    calcite_fast_eq: true,
    al_cap_mol_l: 5.0e-4,
    soilgrids_dir: null,
    soil_ph_file: null,
    cec_file: null,
    enable_n_ph_coupling: true,
    enable_val_martin_gross_nmin: true,
    no_frozen_nitrif_denitrif: true,
    crop_ph_floor: true,
    denit_ph_cropland_only: true,
    enable_soc_ph_scaling: true,
    soc_ph_50_lo: 4.5,
    soc_ph_50_hi: 8.5,
    soc_ph_slope: 0.65,
    soc_ph_bounds: [0.45, 1.35],
    enable_soc_ca_stabilization: true,
    soc_ca_alpha_stab: 0.25,
    soc_ca_half_sat_mol_l: 2.5e-3,
    p_fert_gain_max: 0.25,
    river_enabled: false,
    background_mode: 'full_solute',
    default_bg_alk_mol_l: 1.8e-3,
    default_bg_dic_mol_l: 1.9e-3,
    default_bg_ca_mol_l: 6.5e-4,
    default_bg_mg_mol_l: 2.2e-4,
    enable_degassing: true,
    allow_river_ingassing: false,
    enable_calcite_precip: true,
    omega_crit: 5.0,
    k_calcite_mol_m2_s: 1.0e-7,
    n_calcite: 2.0,
    ocean_salinity_psu: 35.0,
    ocean_temp_c: 20.0,
    background_file: null,
    write_layered_diagnostics: true,
  };
}

export function controlCloneDestDir(caseDir: string): string {
  const clean = caseDir.replace(/[\\/]+$/, '');
  return clean ? `${clean}_control` : '';
}

export function cdrStatusSummary(config: CdrConfigState, en: boolean): string {
  if (!config.enabled) {
    return en
      ? 'Disabled (zero perturbation — identical to baseline CoLM)'
      : '未启用（零扰动：与原版 CoLM 数值完全一致）';
  }
  const feedstock = config.preset
    ? presetLabel(config.preset, en)
    : en
      ? 'Custom mineral blend'
      : '自定义矿物配方';
  const modeText =
    config.application_mode === 'once'
      ? en
        ? 'Once'
        : '单次'
      : config.application_mode === 'continuous'
        ? en
          ? 'Continuous'
          : '持续均匀'
        : config.application_mode === 'schedule'
          ? en
            ? `Schedule (${config.schedule.length}×/yr)`
            : `多日历日程（${config.schedule.length} 次/年）`
          : en
            ? 'Annual'
            : '每年';
  const spatialTags: string[] = [];
  if (config.cropland_only) spatialTags.push(en ? 'cropland-only' : '仅农田');
  if (config.application_map_file) spatialTags.push(en ? 'dose map' : '空间施岩图');
  if (config.soilgrids_dir || config.soil_ph_file) spatialTags.push('SoilGrids');
  if (config.river_enabled) spatialTags.push(en ? 'River+Ocean' : '河湖-海洋路由');
  const suffix = spatialTags.length > 0 ? ` · ${spatialTags.join(' + ')}` : '';
  return en
    ? `ERW active · ${feedstock} · ${config.rate_t_ha} t/ha (${modeText}, DOY ${config.apply_day_of_year})${suffix}`
    : `ERW 已启用 · ${feedstock} · ${config.rate_t_ha} t/ha（${modeText}，DOY ${config.apply_day_of_year}）${suffix}`;
}

export function suggestedDatasetPath(defaultDataDir: string | null, fileName: string): string {
  const base = (defaultDataDir || '~/.colm-desktop/cdr-data').replace(/[\\/]+$/, '');
  return `${base}/${fileName}`;
}
