import { invoke } from '../../lib/ipc';
import { askConfirm } from '../../lib/confirm';
import { requiredNumber } from './case-model';
import { humidityKind, sourceUnitsMatch, unitChoices, unitProblem } from './station-unit-preview';
import type { GapReport } from './StationGapReport';

type Translate = (zh: string, en: string) => string;
export const canonicalNames = [
  'Tair',
  'Qair',
  'Psurf',
  'Precip',
  'Wind_E',
  'Wind_N',
  'SWdown',
  'LWdown',
];
export const metadata = [
  'time_column',
  'site_column',
  'latitude_column',
  'longitude_column',
  'utc_offset_column',
  'landtype_column',
] as const;
export type Fields = Record<string, string>;
export function sourceForm(initial: Fields, f: Fields, src: string, sheet?: string): Fields {
  const { site_mode, dst, rawdata, header, units, delimiter, encoding } = f;
  return {
    ...initial,
    src,
    site_mode,
    dst,
    rawdata,
    ...(sheet === undefined ? {} : { sheet, header, units, delimiter, encoding }),
  };
}
export interface Guess {
  index: number;
  column?: string | null;
  guessed?: string | null;
  units: string | null;
  units_inferred?: boolean;
  review?: string[];
  height?: number | null;
  wants: string;
  optional: boolean;
}
export type Mapping = Guess & {
  name: string;
  units: string;
  external: boolean;
  confirmed?: boolean;
  humidity?: 'relative' | 'specific' | 'vpd';
  fallback?: { name: string; units: string };
  also_add: string[];
};
export interface Observation {
  name: string;
  label: string;
  units: string;
  column: string | null;
  qc_column: string | null;
  requires_qc: boolean;
}
interface Location {
  latitude: number | null;
  longitude: number | null;
  landtype: number | null;
}
interface Station extends Location {
  id: string;
  safe_site: string | null;
  rows: number;
  start: string | null;
  end: string | null;
  step_seconds: number | null;
  inserted_steps: number;
}
type Probe = Partial<Record<(typeof metadata)[number], string | null>> & {
  slots: Guess[];
  suggest_dst: string;
  columns?: {
    name: string;
    units: string | null;
    min?: number | null;
    max?: number | null;
    median?: number | null;
    count?: number;
    samples?: (number | null)[];
    min_row?: number | null;
    max_row?: number | null;
    missing?: number;
    invalid?: number;
    first_invalid?: number | null;
    scale_groups?: { slot: number; unit: string; count: number; row: number; value: number }[];
  }[];
  preview?: string[][];
  sites?: Station[];
  site_error?: string | null;
  rows?: number;
  variables?: string[];
  step_uniform?: boolean;
  step_seconds?: number;
  steps?: number;
  height_v?: number | null;
  height_t?: number | null;
  height_q?: number | null;
};
export const stationHeights = [
  ['height_v', 6],
  ['height_t', 1],
  ['height_q', 2],
] as const;

export function refreshHeights(
  form: Fields,
  probe: Probe | undefined,
  slots: Mapping[],
  manual: readonly string[],
) {
  const next = { ...form };
  const manualHeights: string[] = [];
  for (const [key, index] of stationHeights) {
    if (probe?.[key] == null && form[key]?.trim() && manual.includes(key)) {
      manualHeights.push(key);
      continue;
    }
    next[key] = String(probe?.[key] ?? slots.find((s) => s.index === index)?.height ?? '');
  }
  return { form: next, manualHeights };
}
export interface Source {
  path: string;
  nc: boolean;
  probe: Probe;
  names: string[];
  observations: Observation[];
  obsError?: string;
  encoding?: string;
  delimiter?: string;
}
interface Prepared {
  path: string;
  sheets: string[];
  sheet: string;
  encoding: string;
  delimiter: string;
}
export const isBook = (path: string) => /\.xlsx$/i.test(path);
export const isNC = (path: string) => /\.(nc|nc4|cdf)$/i.test(path);

export function numeric(
  raw: string,
  label: string,
  min: number,
  max: number,
  t: Translate,
  integer = false,
) {
  const n = requiredNumber(raw, label, t);
  if (n < min || n > max || (integer && !Number.isInteger(n)))
    throw Error(
      label +
        ' ' +
        t('应为', 'must be ') +
        min +
        ' – ' +
        max +
        (integer ? t(' 之间的整数', ' (integer)') : ''),
    );
  return n;
}

export async function inspectStation(
  f: Fields,
  append: string[],
  sheets: (s: string[], name: string) => void,
  t: Translate,
): Promise<Source> {
  let path = f.src.trim();
  if (!path) throw Error(t('请选择站点文件', 'Select a station file'));
  if (isNC(path)) {
    path = await invoke<string>('snapshot_station_source', { path });
    const probe = await invoke<Probe>('probe_forcing', { path });
    return {
      path,
      nc: true,
      probe,
      names: probe.columns?.length ? probe.columns.map((c) => c.name) : (probe.variables ?? []),
      observations: [],
    };
  }
  if (/\.xls$/i.test(path))
    throw Error(
      t('请先将旧版 XLS 另存为 .xlsx 或 CSV。', 'Save legacy XLS as .xlsx or CSV first.'),
    );
  let sheet = f.sheet;
  if (isBook(path) && !sheet) {
    const book = await invoke<Prepared>('prepare_station_table', { path, sheet: '__list__' });
    sheet = book.sheet;
    sheets(book.sheets, sheet);
  }
  const read = async () => {
    const row = (v: string) => (v ? numeric(v, t('行号', 'Row'), 1, 1048576, t, true) : null);
    return invoke<Prepared>('prepare_station_table', {
      path,
      sheet: sheet || null,
      headerRow: row(f.header),
      unitsRow: row(f.units),
      delimiter: f.delimiter,
      encoding: f.encoding,
      sitePath: f.sitePath.trim() || null,
      appendPaths: append,
    });
  };
  let adapted: Prepared | undefined;
  if (
    sheet ||
    f.header ||
    f.units ||
    f.sitePath ||
    append.length ||
    f.encoding !== 'auto' ||
    f.delimiter !== 'auto'
  ) {
    adapted = await read();
  } else {
    path = await invoke<string>('snapshot_station_source', { path });
  }
  const preview = (path: string) => invoke<Probe>('probe_forcing_table', { path, preview: true });
  let probe: Probe;
  try {
    probe = await preview(adapted?.path ?? path);
  } catch (error) {
    if (adapted || !/utf-?8|invalid timestamp|duplicate column|时间戳/i.test(String(error)))
      throw error;
    adapted = await read();
    probe = await preview(adapted.path);
  }
  if (
    !adapted &&
    (/(invalid|unsupported) timestamp|时间戳/i.test(probe.site_error ?? '') ||
      (probe.columns?.some((c) => /^(date|日期)$/i.test(c.name)) &&
        probe.columns.some((c) => /^(time|时刻|时间)$/i.test(c.name))))
  ) {
    adapted = await read();
    probe = await preview(adapted.path);
  }
  const src = adapted?.path ?? path;
  const data: Source = {
    path: src,
    nc: false,
    probe,
    names: probe.columns!.map((c) => c.name),
    observations: [],
    encoding: adapted?.encoding,
    delimiter: adapted?.delimiter,
  };
  try {
    const obs = await invoke<{
      variables: Observation[];
      time_column: string | null;
      site_column: string | null;
      utc_offset_column: string | null;
    }>('probe_observation_table', { path: src, columnsOnly: true });
    data.observations = obs.variables;
    probe.time_column ??= obs.time_column;
    probe.site_column ??= obs.site_column;
    probe.utc_offset_column ??= obs.utc_offset_column;
  } catch (e) {
    data.obsError = String(e);
  }
  return data;
}
export function shortGapMinutes(raw: string, step?: number | null) {
  const count = Number(raw);
  if (
    step == null ||
    step <= 0 ||
    !Number.isFinite(step) ||
    !raw.trim() ||
    !Number.isInteger(count) ||
    count < 0 ||
    count > 1000000
  )
    return undefined;
  return (count * step) / 60;
}

export function humidityChoices(available: Column[], current: string | undefined, t: Translate) {
  const choices = [{ value: '', label: t('不使用辅助列', 'Off') }];
  if (current && !available.some((c) => c.name === current))
    choices.push({
      value: current,
      label: current + t('（已占用或不可用）', ' (in use or unavailable)'),
    });
  for (const c of available)
    choices.push({ value: c.name, label: c.name + (c.units ? ' [' + c.units + ']' : '') });
  return choices;
}

function unitByValue(index: number, v: number) {
  if (index === 1) return v >= 180 && v <= 350 ? 'K' : v >= -90 && v <= 65 ? 'degC' : '';
  if (index === 3) {
    if (v >= 30000 && v <= 110000) return 'Pa';
    if (v >= 300 && v <= 1100) return 'hPa';
    if (v >= 30 && v <= 110) return 'kPa';
  }
  return '';
}

type Column = NonNullable<Probe['columns']>[number];

export function scaleGroups(s: Mapping, col?: Column) {
  if (s.index === 2 && humidityKind(s.name, s.units) !== 'specific') return [];
  return col?.scale_groups?.filter((g) => g.slot === s.index) ?? [];
}

export function scaleExamples(s: Mapping, col?: Column) {
  if (!col || !s.name || !s.units) return [];
  const endpoints = [
    { value: col.min, row: col.min_row },
    { value: col.max, row: col.max_row },
  ];
  if (col.min === col.max) endpoints.pop();
  return endpoints.flatMap(({ value, row }) =>
    value != null && row && unitProblem(s, value) === 'scale'
      ? [{ row, value, hint: unitByValue(s.index, value) }]
      : [],
  );
}

export function invalidColumns(data: Source, s: Mapping) {
  const names = [s.name, ...s.also_add, s.fallback?.name];
  return data.probe.columns?.filter((c) => !!c.invalid && names.includes(c.name)) ?? [];
}

export function mapSlot(data: Source, s: Guess, name = s.guessed ?? s.column ?? ''): Mapping {
  const guess = data.probe.slots.find((item) => item.index === s.index) ?? s;
  const suggested = !!name && name === (guess.guessed ?? guess.column);
  const col = data.probe.columns?.find((c) => c.name === name);
  let units = (suggested ? guess.units : col?.units) ?? '';
  const review = suggested ? [...(guess.review ?? [])] : [];
  const v = col?.median;
  if (!units && v != null && !suggested) {
    units = unitByValue(s.index, v);
    if (units) review.push('unit_range');
    if (units === 'hPa' && v <= 825.1) review.push('pressure_scale');
  }
  return checkMapping(data, {
    ...guess,
    name,
    units,
    review,
    external: false,
    height: suggested ? guess.height : null,
    confirmed: undefined,
    fallback: undefined,
    units_inferred: suggested ? guess.units_inferred : !!units && !col?.units,
    also_add: s.index === 4 && name === 'Rainf' && data.names.includes('Snowf') ? ['Snowf'] : [],
  });
}

// A secondary column is never summed with Qair. It only participates in gap repair.
export function fallbackUnits(data: Source, name: string) {
  const raw = data.probe.columns?.find((c) => c.name === name)?.units;
  const choices = data.nc && raw ? [] : unitChoices(2, name);
  if (raw === '1' && humidityKind(name, 'fraction') === 'relative') choices.push('fraction');
  if (raw) choices.push(raw);
  return [...new Set(choices)].filter((u) => {
    const kind = humidityKind(name, u);
    if (kind === 'specific' || unitProblem({ index: 2, name, units: u })) return false;
    const stored = kind === 'relative' ? 'aux_RH' : 'aux_VPD';
    return !data.nc || name === stored || !data.names.includes(stored);
  });
}

const blockingIssues = [
  'invalid',
  'scale',
  'unsupported',
  'fallback_unit',
  'snow_unit',
  'nc_units',
];
export function checkMapping(data: Source, s: Mapping): Mapping {
  const col = data.probe.columns?.find((c) => c.name === s.name);
  const review = (s.review ?? []).filter(
    (r) => !blockingIssues.includes(r) && r !== 'interval' && r !== 'mixed_scale',
  );
  if (scaleGroups(s, col).length) review.push('mixed_scale');
  const issue = unitProblem(s, col?.median);
  if (issue) review.push(issue);
  else if (scaleExamples(s, col).length && !review.includes('range')) review.push('range');
  if (data.nc && col?.units && !sourceUnitsMatch(s.index, s.name, col.units, s.units))
    review.push('nc_units');
  if (s.index === 4) {
    const units = [s.units];
    for (const name of s.also_add) {
      const extra = data.probe.columns?.find((c) => c.name === name);
      if (
        !extra?.units?.trim() ||
        unitProblem({ index: 4, name, units: extra.units }, extra.median)
      ) {
        review.push('snow_unit');
        break;
      }
      units.push(extra.units);
    }
    if (units.some((u) => ['mm', 'kg/m2', 'kg m-2', 'kg m^-2', 'kg m**-2'].includes(u.trim())))
      review.push('interval');
  }
  const humidity = s.index === 2 && s.name ? humidityKind(s.name, s.units) : undefined;
  const fallback = humidity === 'specific' && !s.external ? s.fallback : undefined;
  if (fallback) {
    const aux = data.probe.columns?.find((c) => c.name === fallback.name);
    if (
      !aux ||
      fallback.name === s.name ||
      !fallbackUnits(data, fallback.name).includes(fallback.units) ||
      unitProblem({ index: 2, ...fallback }, aux.median)
    )
      review.push('fallback_unit');
  }
  const mapping = { ...s, review, humidity, fallback };
  if (invalidColumns(data, mapping).length) review.push('invalid');
  return mapping;
}

export function blocked(s: Mapping) {
  return (
    !s.external &&
    ((!s.optional && !s.name) ||
      (!!s.name && (!s.units.trim() || !!s.review?.some((r) => blockingIssues.includes(r)))))
  );
}

export function needsReview(s: Mapping) {
  return (
    !s.external &&
    !!s.name &&
    !blocked(s) &&
    !s.confirmed &&
    (s.confirmed === false || !!s.units_inferred || !!s.review?.length)
  );
}

export function slotPlan(slots: Mapping[], t: Translate) {
  const chosen = slots.filter((s) => s.name || s.external);
  const mapped = chosen
    .filter((s) => !s.external)
    .map(({ index, name, units, also_add }) => ({ index, name, units: units.trim(), also_add }));
  const missing = slots.filter(blocked);
  if (missing.length)
    throw Error(
      t('请确认来源和单位 · ', 'Check columns and units · ') +
        missing.map((s) => canonicalNames[s.index - 1]).join(', '),
    );
  const review = slots.filter(needsReview);
  if (review.length)
    throw Error(
      t('请核对并确认推断结果 · ', 'Review and confirm suggestions · ') +
        review.map((s) => canonicalNames[s.index - 1]).join(', '),
    );
  if (!mapped.length)
    throw Error(t('至少需要一项本站气象记录。', 'Map at least one station variable.'));
  const names = mapped.flatMap((s) => [s.name, ...s.also_add]);
  const fallback = chosen.find(
    (s) => s.index === 2 && !s.external && s.humidity === 'specific',
  )?.fallback;
  if (fallback) names.push(fallback.name);
  if (new Set(names).size !== names.length)
    throw Error(t('同一列不能用于多个气象量。', 'Each forcing column can only be used once.'));
  const east = mapped.some((s) => s.index === 5);
  const wind = mapped.find((s) => s.index === 6);
  if (
    (east && (!wind || /^(wind|ws(_f(_mds)?)?|windspeed|风速)$/i.test(wind.name))) ||
    (!east && wind && /^(v|v10|vwind|北向风)$/i.test(wind.name))
  )
    throw Error(
      t('请用标量风速，或同时指定东向、北向分量。', 'Use scalar speed or both wind components.'),
    );
  const canonical = chosen.map((s) => ({
    index: s.index,
    name: canonicalNames[s.index - 1],
    units: s.wants,
    also_add: [],
  }));
  return {
    mapped,
    humidityFallback: fallback ? [fallback.name, fallback.units] : null,
    canonical,
    external_slots: chosen.filter((s) => s.external).map((s) => s.index),
  };
}

export interface Imported extends Location {
  site: string;
  safe_site: string;
  staged_path: string;
  rows: number;
  inserted_steps: number;
  timezone_source?: string;
  timezone_offset_hours?: number | null;
  start_utc?: number;
  end_utc?: number;
}
interface SiteReport {
  path: string;
  readiness: string;
  needs_external: string[];
  warnings: string[];
}
export interface Result {
  id: string;
  input?: Imported;
  report?: GapReport;
  met?: string;
  site?: SiteReport | null;
  error?: string;
  donor?: string | null;
}
function usesEra5(report: GapReport, adaptive: boolean) {
  const rainGap = report.variables?.some((v) => v.slot === 4 && v.missing > 0);
  return report.needs_era5 || (adaptive && report.missing > 0) || rainGap;
}
export function reusableStations(results: Result[], era5: string, adaptive: boolean) {
  const donor = era5.trim();
  return results.filter((r) => {
    // Check-only reports describe the source, independently of the donor.
    if (!r.met) return !!r.site || (!!r.report && !r.error && !r.donor);
    if (r.donor) return r.donor === donor;
    return !donor || (r.report && !usesEra5(r.report, adaptive));
  });
}
export interface FluxResult {
  site: string;
  path: string;
  warnings: string[];
  rows: number;
}
// Explicit timestamp and offset columns still take precedence in the observation reader.
export function pairedOffset(rows: Result[], t: Translate) {
  const inferred = rows.filter((r) => {
    const source = r.input?.timezone_source;
    return source?.includes('inferred') || source === 'solar_noon_confirmed_utc';
  });
  if (!inferred.length) return null;
  const offsets = new Set(inferred.map((r) => r.input?.timezone_offset_hours));
  const [offset] = offsets;
  if (offset == null || offsets.size !== 1 || inferred.some((r) => !r.met))
    throw Error(
      t(
        '请用偏移列明确各站时区，再导出与强迫场配对的验证观测。',
        'Provide explicit offsets before exporting paired observations.',
      ),
    );
  return offset;
}
export function observationPairing(f: Fields, rows: Result[], t: Translate) {
  const paired = f.product !== 'obs';
  // The observation converter reads the entire table. Wait until every station
  // has its forcing file, including those carried over from an earlier attempt.
  if (paired && (!rows.length || rows.some((r) => r.error || !r.met || !r.input))) {
    throw Error(
      t(
        '部分站点尚未生成强迫场，本次未导出验证观测。请完成所有站点后重试。',
        'Observations were not exported. Finish generating forcing for every station and retry.',
      ),
    );
  }
  if (paired && !f.site_column && rows.length !== 1)
    throw Error(
      t('请指定站号列后再导出观测。', 'Select a station ID column before exporting observations.'),
    );
  return {
    flux_gapfill: f.flux_gapfill === 'yes',
    site_name: paired && !f.site_column ? rows[0].input!.site : null,
    utc_offset: f.utc_offset.trim()
      ? numeric(f.utc_offset, 'UTC', -12, 14, t)
      : pairedOffset(rows, t),
    // Empty explicitly disables a detected column. Null keeps automatic detection.
    utc_offset_column: f.utc_offset_column ?? null,
  };
}

export function ready(r: Result) {
  return !!(
    r.met &&
    r.report?.unresolved === 0 &&
    r.site &&
    ['self_contained', 'ready_with_rawdata'].includes(r.site.readiness)
  );
}
export async function withOverwrite<T>(
  write: (overwrite: boolean) => Promise<T>,
  label: string,
  t: Translate,
) {
  try {
    return await write(false);
  } catch (e) {
    if (!/产物已存在，未覆盖|输出文件已存在|Output already exists/.test(String(e))) throw e;
    if (
      !(await askConfirm(
        label +
          '\n' +
          t(
            '已有同名文件。覆盖将影响引用这些文件的算例。',
            'Files already exist. Replacing them will affect existing cases.',
          ),
        { confirmLabel: t('确认覆盖', 'Overwrite'), danger: true },
      ))
    )
      throw Error(t('保留了已有文件。', 'Kept existing files.'), { cause: e });
    return write(true);
  }
}

export async function prepareStations(
  f: Fields,
  data: Source,
  slots: Mapping[],
  crop: boolean,
  check: boolean,
  done: Set<string>,
  save: (r: Result) => void,
  progress: (label: string) => void,
  stop: () => boolean,
  t: Translate,
) {
  const root = f.dst.trim();
  if (!root) throw Error(t('请选择输出目录。', 'Choose an output directory.'));
  const opt = (key: string, label: string, lo: number, hi: number, integer = false) =>
    f[key]?.trim() ? numeric(f[key], label, lo, hi, t, integer) : null;
  const latitude = opt('lat', t('纬度', 'Latitude'), -90, 90);
  const longitude = opt('lon', t('经度', 'Longitude'), -180, 180);
  const mode = f.site_mode,
    rawdata = f.rawdata.trim() || null;
  const landtype = opt(
    'landtype',
    t('地类', 'Class'),
    1,
    mode.startsWith('urban') ? 10 : mode === 'usgs' ? 24 : 17,
    true,
  );
  if (f.product === 'site') {
    const sites = data.probe.sites ?? [];
    const ids = new Set(sites.map((s) => s.safe_site?.toLowerCase()));
    if (ids.has(undefined) || ids.size !== sites.length || !sites.length)
      throw Error(t('站号无效或文件名重复。', 'Invalid or duplicate station IDs.'));
    for (const s of sites) {
      if (stop()) return;
      if (done.has(s.id)) continue;
      const lat = s.latitude ?? (sites.length === 1 ? latitude : null),
        lon = s.longitude ?? (sites.length === 1 ? longitude : null);
      const out = root + '/Sitedata/' + s.safe_site + '_site.nc';
      try {
        if (lat === null || lon === null)
          throw Error(t('请补充本站坐标。', 'Provide station coordinates.'));
        const site = await withOverwrite(
          (overwrite) =>
            invoke<SiteReport>('make_site', {
              out,
              lat,
              lon,
              landtype: s.landtype ?? landtype,
              rawdata,
              mode,
              crop,
              overwrite,
            }),
          out,
          t,
        );
        save({ id: s.id, site });
      } catch (e) {
        save({ id: s.id, error: String(e) });
      }
    }
    return;
  }
  const { mapped, canonical, external_slots, humidityFallback } = slotPlan(slots, t);
  const utc_offset = opt('utc_offset', 'UTC', -12, 14);
  const short_gap = numeric(f.short_gap, t('短缺口上限', 'Short gap'), 0, 1000000, t, true);
  const min_overlap = numeric(
    f.min_overlap,
    t('最少重叠样本', 'Minimum overlap'),
    1,
    1000000,
    t,
    true,
  );
  const h = ['height_v', 'height_t', 'height_q'];
  const heights =
    check && h.some((k) => !f[k].trim())
      ? null
      : h.map((k, i) =>
          numeric(
            f[k],
            [
              t('风速高度', 'Wind height'),
              t('气温高度', 'Temperature height'),
              t('湿度高度', 'Humidity height'),
            ][i],
            0.01,
            300,
            t,
          ),
        );
  let batch: Imported[];
  if (data.nc) {
    if (
      !data.probe.step_uniform ||
      !data.probe.step_seconds ||
      data.probe.step_seconds > 3600 ||
      data.probe.step_seconds < 1
    )
      throw Error(
        t(
          '单站 NetCDF 需要规则的时间轴，步长 1–3600 秒。',
          'NetCDF must have a uniform time step of 1–3600 s.',
        ),
      );
    const id = f.id.trim();
    if (!id || /^[.]|[\\/:*?"<>|]/.test(id))
      throw Error(t('请填写安全的站号。', 'Enter a valid station ID.'));
    const staged_path = await invoke<string>('stage_station_forcing', {
      src: data.path,
      slots: mapped,
      humidityFallback,
      heights,
    });
    batch = [
      {
        site: id,
        safe_site: id,
        staged_path,
        latitude,
        longitude,
        landtype,
        rows: data.probe.steps!,
        inserted_steps: 0,
      },
    ];
  } else {
    if (!f.time_column) throw Error(t('请选择时间列。', 'Select a time column.'));
    batch = await invoke<Imported[]>('convert_forcing_table', {
      src: data.path,
      slots: mapped,
      humidityFallback,
      options: {
        time_column: f.time_column,
        site_column: f.site_column || null,
        latitude_column: f.latitude_column || null,
        longitude_column: f.longitude_column || null,
        landtype_column: f.landtype_column || null,
        utc_offset_column: f.utc_offset_column || null,
        utc_offset,
        latitude,
        longitude,
        heights,
        external_slots,
        step_seconds: opt('step_seconds', t('时间步长', 'Time step'), 1, 3600, true),
        land_cover_scheme: mode.startsWith('urban') ? 'urban' : mode,
      },
    });
  }
  const adaptive = f.adaptive !== 'no';
  const rain_reference = adaptive ? f.rain_reference?.trim() || null : null;
  if (rain_reference && (batch.length !== 1 || external_slots.includes(4)))
    throw Error(
      t(
        '邻站雨量仅可用于单站且本站有降水列的任务。请清除邻站文件或调整输入。',
        'A nearby gauge requires a single station with its own precipitation column. Clear the gauge file or change the input.',
      ),
    );
  for (const [i, item] of batch.entries()) {
    if (stop()) return;
    const id = item.site;
    if (done.has(id)) continue;
    const row: Result = { id, input: item };
    const status = (label: string) =>
      progress(i + 1 + ' / ' + batch.length + ' · ' + id + ' · ' + label);
    try {
      status(t('检查时间轴与缺测', 'Checking gaps'));
      const gap = {
        latitude: item.latitude,
        longitude: item.longitude,
        utc_offset: data.nc ? utc_offset : null,
        adaptive,
        rain_reference,
        short_gap,
        min_overlap,
        external_slots,
        era5: null as string | null,
      };
      const report = await invoke<GapReport>('probe_forcing_gaps', {
        src: item.staged_path,
        slots: canonical,
        options: gap,
      });
      row.report = report;
      if (stop()) return;
      if (check) {
        save(row);
        continue;
      }
      const zone = item.timezone_source ?? report.timezone_source;
      const offset = item.timezone_offset_hours ?? report.timezone_offset_hours;
      if (
        (zone.includes('inferred') || report.timezone_conflict) &&
        !(await askConfirm(
          id +
            ' · UTC' +
            (offset >= 0 ? '+' : '') +
            offset +
            '\n' +
            t(
              '时区由软件推算，或与短波观测不一致。确认用此偏移生成？',
              'The offset is inferred or conflicts with radiation. Use this offset?',
            ),
        ))
      )
        throw Error(t('请核对 UTC 偏移后重试。', 'Verify the UTC offset and retry.'));
      gap.latitude = report.latitude;
      gap.longitude = report.longitude;
      if (usesEra5(report, adaptive)) gap.era5 = f.era5.trim() || null;
      if (report.needs_era5) {
        if (!gap.era5 && f.download === 'yes' && !stop()) {
          status(t('下载 ERA5-Land', 'Downloading ERA5-Land'));
          gap.era5 = await invoke<string>('download_era5land', {
            dst: root + '/ERA5-Land',
            latitude: report.latitude,
            longitude: report.longitude,
            start: report.start_date,
            end: report.end_date,
          });
        }
        if (!gap.era5)
          throw Error(
            t(
              '仍需辅助数据。选择覆盖该时段的 ERA5-Land 文件或目录，或启用按需下载。',
              'Select ERA5-Land data covering this period or enable downloads.',
            ),
          );
      }
      row.donor = gap.era5;
      status(t('补缺并检查产物', 'Filling gaps and checking files'));
      const result = await withOverwrite(
        (overwrite) => {
          if (stop()) throw Error(t('已停止', 'Stopped'));
          return invoke<Pick<Result, 'met' | 'site' | 'report'>>('publish_station', {
            root,
            id: item.safe_site,
            source: item.staged_path,
            options: {
              slots: canonical,
              gap,
              mode,
              crop,
              rawdata,
              landtype: item.landtype ?? landtype,
              create_site: f.product === 'pair',
              original_path: f.src.trim(),
              overwrite,
            },
          });
        },
        root +
          ' · ' +
          item.safe_site +
          (f.product === 'pair' ? ' (_site.nc + _Met.nc)' : ' (_Met.nc)'),
        t,
      );
      save({ ...row, ...result });
    } catch (e) {
      save({ ...row, error: String(e) });
    }
  }
}
