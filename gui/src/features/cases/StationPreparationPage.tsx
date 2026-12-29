import { useRef, useState, useEffect, useEffectEvent, type ReactNode } from 'react';
import { invoke, listen } from '../../lib/ipc';
import { askConfirm } from '../../lib/confirm';
import { useApp, useNavigationGuard, useCloseGuard } from '../../lib/app-state';
import { usePageContract, type UiField } from '../../lib/guide';
import { ActionButton } from '../../components/ActionButton';
import { Advanced, Card, Field, Input, Notice, Select } from '../../components/ui';
import { casePreparationOptions, preparationSiteModes } from './case-model';
import { EMPTY_PREP_FORM } from './preparation-draft';
import PreparationPage from './PreparationPage';
import StationGapReport from './StationGapReport';
import StationImportTemplates from './StationImportTemplates';
import { previewValue, unitChoices, humidityKind } from './station-unit-preview';
import {
  canonicalNames,
  blocked,
  needsReview,
  checkMapping,
  invalidColumns,
  scaleExamples,
  scaleGroups,
  fallbackUnits,
  inspectStation,
  isBook,
  isNC,
  mapSlot,
  observationPairing,
  metadata,
  prepareStations,
  ready,
  refreshHeights,
  reusableStations,
  stationHeights,
  sourceForm,
  withOverwrite,
  humidityChoices,
  shortGapMinutes,
  type Fields,
  type FluxResult,
  type Mapping,
  type Observation,
  type Result,
  type Source,
} from './station-preparation';

const fmt = (v: number) => String(Number(v.toPrecision(6)));
const example = [
  'site_id,time,lat,lon,utc_offset,Tair[degC],RH[%],Psurf[hPa],Precip[mm],Wind[m/s],SWdown[W/m2],LWdown[W/m2]',
  'A,2024-07-01T08:00:00,31.25,120.5,8,20,75,1008,0,2.1,210,335',
  'A,2024-07-01T08:30:00,31.25,120.5,8,NA,74,1008,0,2.2,260,337',
  'A,2024-07-01T09:00:00,31.25,120.5,8,22,73,1008,0,2.3,280,339',
].join('\n');
function Section({
  title,
  children,
  expand = false,
}: {
  title: string;
  children: ReactNode;
  expand?: boolean;
}) {
  const [open, setOpen] = useState(expand);
  return (
    <Advanced title={title} open={open} onOpenChange={setOpen}>
      {children}
    </Advanced>
  );
}
const initial: Fields = {
  ...EMPTY_PREP_FORM,
  sheet: '',
  header: '',
  units: '',
  sitePath: '',
  delimiter: 'auto',
  encoding: 'auto',
  download: 'no',
  adaptive: 'yes',
  rain_reference: '',
  flux_gapfill: 'no',
  id: '',
  product: 'pair',
  flux: 'no',
};
const layout = ['src', 'sheet', 'header', 'units', 'delimiter', 'encoding', 'sitePath'];
const options = (values: string[], labels = values) =>
  values.map((value, i) => ({ value, label: labels[i] }));
const filename = (path: string) => path.split(/[\\/]/).at(-1) ?? '';
type Batch = {
  context: string;
  form: Fields;
  manualHeights: string[];
  append: string[];
  sheets: string[];
  data?: Source;
  slots: Mapping[];
  obs: Observation[];
  results: Result[];
  stationsComplete: boolean;
  flux: FluxResult[];
};
function batchForCase(batch: Batch, context: string, siteMode: string): Batch {
  if (batch.context === context) return batch;
  return {
    ...batch,
    context,
    form: { ...batch.form, site_mode: siteMode },
    results: [],
    stationsComplete: false,
    flux: [],
  };
}
// Workbook staging paths live until the app exits. Retain this batch across page switches only.
let session: Batch | undefined;
export default function StationPreparationPage() {
  const { state, update, navigate } = useApp();
  const en = state.language === 'en';
  const t = (zh: string, english: string) => (en ? english : zh);
  const setup = casePreparationOptions(state.selectedCase?.profile, state.newCaseSeed);
  const modes = preparationSiteModes(setup.crop);
  const context = JSON.stringify([state.selectedCase?.entry.dir, setup.mode, setup.crop]);
  const siteMode = modes.includes(setup.mode) ? setup.mode : modes[0];
  const empty = (): Batch => ({
    context,
    form: { ...initial, site_mode: siteMode },
    manualHeights: [],
    append: [],
    sheets: [],
    slots: [],
    obs: [],
    results: [],
    stationsComplete: false,
    flux: [],
  });
  const [showAll, setShowAll] = useState(false);
  const [manual, setManual] = useState(false);
  const [saved, setBatch] = useState<Batch>(() => session ?? empty());
  const batch = batchForCase(saved, context, siteMode);
  if (batch !== saved) setBatch(batch);
  useEffect(() => {
    session = batch;
  }, [batch]);
  const { form: f, data, slots, obs, append, sheets, results, flux } = batch;
  const [status, setStatus] = useState(''),
    [error, setError] = useState(''),
    [stopped, setStopped] = useState(false);
  const stop = useRef(false),
    lock = useRef(false);
  const busy = !!status;
  const guard = () =>
    !manual && lock.current
      ? t('正在处理站点数据，请先停止任务。', 'Stop the station task first.')
      : null;
  useNavigationGuard(guard);
  useCloseGuard(guard);
  const title = t('导入站点数据', 'Import station data');
  const fields: UiField[] = [];
  usePageContract(
    {
      title,
      step: 'preparation',
      fields,
      actions: [],
      status: status || error || 'ready',
      details: { source: f.src, results, flux },
    },
    !manual,
  );
  const drop = useEffectEvent((paths: string[]) => {
    if (manual || lock.current || f.src || data) return;
    if (paths.length !== 1) {
      setError(
        t(
          '请先拖入一个文件，再用追加按钮添加其他表格。',
          'Drop one file first, then append more tables.',
        ),
      );
      return;
    }
    void inspect({ ...f, src: paths[0] }, []);
  });
  useEffect(() => {
    let active = true;
    const unlisten = listen<{ paths: string[] }>('tauri://drag-drop', (e) => {
      if (active && Array.isArray(e.paths)) drop(e.paths);
    }).catch(() => undefined);
    return () => {
      active = false;
      void unlisten.then((stop) => stop?.());
    };
  }, []);
  if (manual) return <PreparationPage onBack={() => setManual(false)} />;
  function change(patch: Partial<Batch>) {
    setBatch((prev) => (prev.context === context ? { ...prev, ...patch } : prev));
  }
  function edit(k: string, value: string) {
    if (lock.current || value === f[k]) return;
    setError('');
    setStopped(false);
    if (k === 'src') {
      setBatch({
        ...empty(),
        form: sourceForm(initial, f, value),
      });
      return;
    }
    const retained = ['download', 'era5'].includes(k)
      ? reusableStations(results, k === 'era5' ? value : f.era5, f.adaptive !== 'no')
      : k === 'flux' || k === 'flux_gapfill'
        ? results
        : [];
    change({
      form: { ...f, [k]: value },
      ...(stationHeights.some(([key]) => key === k) && !batch.manualHeights.includes(k)
        ? { manualHeights: [...batch.manualHeights, k] }
        : {}),
      ...(layout.includes(k) ? { data: undefined, slots: [], obs: [] } : {}),
      results: retained,
      stationsComplete: batch.stationsComplete && retained.length === results.length,
      flux: [
        'dst',
        'time_column',
        'site_column',
        'utc_offset_column',
        'utc_offset',
        'longitude_column',
        'lon',
        'product',
        'flux',
        'flux_gapfill',
        ...layout,
      ].includes(k)
        ? []
        : flux,
    });
  }
  async function task(label: string, work: () => Promise<void>) {
    if (lock.current) return;
    lock.current = true;
    stop.current = false;
    setStatus(label);
    setError('');
    setStopped(false);
    try {
      await work();
    } catch (e) {
      if (!stop.current) setError(String(e));
    } finally {
      lock.current = false;
      setStatus('');
      setStopped(stop.current);
    }
  }
  function inspect(form = f, more = append) {
    return task(t('正在读取站点文件', 'Reading station data'), async () => {
      change({ form, append: more, data: undefined, slots: [], obs: [], results: [], flux: [] });
      const next = { ...form };
      const source = await inspectStation(
        form,
        more,
        (sheets, sheet) => {
          next.sheet = sheet;
          change({ sheets, form: { ...next } });
        },
        t,
      );
      if (stop.current) return;
      const p = source.probe;
      setShowAll(false);
      const mapped = p.slots.map((s) => mapSlot(source, s));
      for (const k of metadata) next[k] = p[k] ?? '';
      next.id = filename(form.src).replace(/(_Met)?\.[^.]*$/i, '');
      next.dst = next.dst || p.suggest_dst;
      next.product =
        source.nc || mapped.some((s) => s.name)
          ? 'pair'
          : source.observations.some((v) => v.column)
            ? 'obs'
            : !p.time_column &&
                p.sites?.length &&
                p.sites.every((s) => s.latitude != null && s.longitude != null)
              ? 'site'
              : 'pair';
      next.flux = 'no';
      change({
        data: source,
        ...refreshHeights(next, p, mapped, batch.manualHeights),
        slots: mapped,
        obs: source.observations,
      });
    });
  }
  async function pick(k: string, folder = false) {
    let path: string | null = null;
    await task(t('正在选择路径', 'Choosing a path'), async () => {
      const key = 'station-' + k;
      path = folder
        ? await invoke<string | null>('pick_folder', { key })
        : await invoke<string | null>('pick_file', { key, filter: null });
    });
    if (!path || stop.current) return;
    try {
      if (k === 'src') {
        change({ sheets: [] });
        await inspect(sourceForm(initial, f, path), []);
      } else if (k === 'append') {
        if ([f.src, ...append].includes(path))
          throw Error(t('该文件已在列表中。', 'File already selected.'));
        await inspect(f, [...append, path]);
      } else if (k === 'sitePath') await inspect({ ...f, sitePath: path });
      else edit(k, path);
    } catch (e) {
      setError(String(e));
    }
  }
  const isMet = f.product === 'pair' || f.product === 'met';
  const hasSite = f.product === 'pair' || f.product === 'site';
  const hasFlux = f.product === 'obs' || (isMet && f.flux === 'yes');
  const columns = data?.names ?? [];
  const columnOptions = options(['', ...columns], [t('未指定', 'Unassigned'), ...columns]);
  const field = (
    k: string,
    label: string,
    hint?: string,
    choices?: UiField['options'],
    browse?: 'file' | 'folder' | 'both',
  ) => {
    const readOnly =
      !!data?.nc && stationHeights.some(([key]) => k === key && data.probe[key] != null);
    const set = (v: string) => {
      if (!readOnly) edit(k, v);
    };
    fields.push({
      id: 'station-' + k,
      label,
      value: f[k],
      type: choices ? 'choice' : 'text',
      options: choices,
      disabled: busy,
      readOnly,
      set,
    });
    return (
      <Field key={k} label={label} hint={hint}>
        {choices ? (
          <Select value={f[k]} disabled={busy} onChange={(e) => set(e.target.value)}>
            {choices.map((o) => (
              <option key={o.value} value={o.value}>
                {o.label}
              </option>
            ))}
          </Select>
        ) : (
          <div className="browse-input">
            <Input
              readOnly={readOnly}
              aria-label={label}
              value={f[k]}
              disabled={busy}
              onChange={(e) => set(e.target.value)}
            />
            {browse && (
              <ActionButton
                disabled={busy}
                action={'station-pick-' + k}
                label={t('选择', 'Choose ') + label}
                run={() => pick(k, browse === 'folder')}
              >
                {browse === 'both' ? t('文件', 'File') : t('选择…', 'Browse…')}
              </ActionButton>
            )}
            {browse === 'both' && (
              <ActionButton
                action="station-era5-dir"
                label={t('选择辅助目录', 'Select ERA5-Land directory')}
                disabled={busy}
                run={() => pick(k, true)}
              >
                {t('目录', 'Folder')}
              </ActionButton>
            )}
          </div>
        )}
      </Field>
    );
  };
  const done = results.filter((r) => r.met || r.site);
  const obsCount = obs.filter((v) => v.column).length;
  const missing = slots.filter(blocked);
  const review = slots.filter(needsReview);
  const issues = missing.length + review.length;
  const pending = slots.filter((s) => s.external);
  const intervals = data?.probe.sites?.map((s) => s.step_seconds) ?? [];
  const step = data?.nc
    ? data.probe.step_uniform
      ? data.probe.step_seconds
      : undefined
    : f.step_seconds
      ? Number(f.step_seconds)
      : intervals.every((v) => v === intervals[0])
        ? (intervals[0] ?? undefined)
        : undefined;
  const gapMinutes = shortGapMinutes(f.short_gap, step);
  const mappingHeaders = en
    ? ['CoLM variable', 'Source and range', 'Source unit', 'Conversion example', 'Check']
    : ['CoLM 气象量', '来源列与范围', '原始单位', '换算示例', '核对'];
  const labels = en
    ? [
        'Air temperature',
        'Specific humidity',
        'Surface pressure',
        'Precipitation',
        'East wind (optional)',
        'Wind speed or north wind',
        'Incoming shortwave',
        'Incoming longwave',
      ]
    : [
        '气温',
        '比湿',
        '地面气压',
        '降水',
        '东向风（可选）',
        '风速或北向风',
        '向下短波',
        '向下长波',
      ];
  const p = data?.probe;
  const finished =
    (!!done.length &&
      batch.stationsComplete &&
      !stopped &&
      !results.some((r) => r.error) &&
      (!hasFlux || !!flux.length)) ||
    (f.product === 'obs' && !!flux.length);
  const timeSource: Record<string, string> = {
    table_offset_column: t('偏移列', 'Offset column'),
    timestamp_offset: t('时间戳', 'Timestamp'),
    manual_override: t('手动指定', 'Manual'),
    file_metadata: t('文件元数据', 'File metadata'),
    solar_noon_inferred_offset: t('短波推算', 'Estimated from radiation'),
    longitude_inferred_offset: t('经度推算', 'Estimated from longitude'),
    solar_noon_confirmed_utc: t('短波确认 UTC', 'Solar noon verified UTC'),
  };
  const names = [
    t('时间列', 'Time'),
    t('站号列', 'Station'),
    t('纬度列', 'Latitude'),
    t('经度列', 'Longitude'),
    t('UTC 偏移列', 'Offset'),
    t('地类列', 'Land class'),
  ];
  function replaceSlots(next: Mapping[]) {
    change({
      ...refreshHeights(f, p, next, batch.manualHeights),
      slots: next,
      results: [],
      flux: [],
    });
    setError('');
  }
  function updateSlot(s: Mapping, patch: Partial<Mapping>) {
    if (data)
      replaceSlots(
        slots.map((old) => (old.index === s.index ? checkMapping(data, { ...s, ...patch }) : old)),
      );
  }
  const reasons: Record<string, string> = {
    unit_name: t('按列名推断', 'From column name'),
    unit_range: t('按中位数推断', 'From median'),
    name_conflict: t('数值与列名惯用单位不符', 'Values differ from the usual unit for this name'),
    multiple: t('有多个候选列', 'Several candidates'),
    pressure: t('P 可能是气压或降水', 'P may mean pressure or precipitation'),
    pressure_scale: t('请区分 hPa 和 mmHg', 'Check hPa vs mmHg'),
    humidity: t('核对比湿、相对湿度或 VPD', 'Verify specific humidity, RH or VPD'),
    interval: t('确认是单时段累计，非累计表读数', 'Verify interval total, not a running counter'),
    snow_unit: t(
      '请补全 Snowf 列和降雪单位，或取消合并',
      'Supply Snowf with a valid precipitation unit or uncheck it',
    ),
    range: t('有数值超出常用范围', 'Values outside the expected range'),
    mixed_scale: t('疑似混用单位，请核对以下数值', 'Possible mixed units. Check these values.'),
    invalid: t(
      '请修正非数值内容或标为缺测，再重新读取',
      'Correct invalid entries or mark them as missing, then reload',
    ),
    empty: t('样本中无有效值', 'No valid sample'),
    unsupported: t('单位不匹配，请重新选择', 'Select a compatible unit'),
    scale: t('中位数与单位冲突，请核对原始数据', 'Median conflicts with unit. Check the source.'),
    night: t('夜间短波偏高，核对时区和列名', 'High nighttime shortwave. Check clock and column.'),
    template: t('来自模板，请核对', 'From template, verify'),
    nc_units: t(
      '请检查 NetCDF 的 units 属性或换列',
      'Check the NetCDF units attribute or choose another column',
    ),
    fallback_unit: t(
      '请核对下方辅助湿度列及单位',
      'Verify the secondary humidity column and unit below',
    ),
    missing_column: t('选择来源列', 'Select a source'),
    missing_unit: t('选择原始单位', 'Select a unit'),
  };
  const humidityLabels = {
    relative: t('相对湿度', 'RH'),
    specific: t('比湿', 'Specific'),
    vpd: 'VPD',
  };
  function humidityFallback(source: Source) {
    const q = slots.find(
      (s) => s.index === 2 && s.humidity === 'specific' && !s.external && s.name,
    );
    if (!q) return null;
    const used = new Set([
      ...metadata.map((k) => f[k]),
      ...slots.flatMap((s) => [s.name, ...s.also_add]),
    ]);
    const available = (source.probe.columns ?? []).filter(
      (c) =>
        !used.has(c.name) &&
        !/(_qc$|_gapfill_)/i.test(c.name) &&
        (source.nc || !/^aux_(RH|VPD)$/i.test(c.name)) &&
        (!c.units || c.units === '1' || humidityKind(c.name, c.units) !== 'specific') &&
        fallbackUnits(source, c.name).length,
    );
    const aux = q.fallback;
    if (!available.length && !aux) return null;
    const selected = available.find((c) => c.name === aux?.name);
    const select = (
      id: string,
      label: string,
      value: string,
      items: { label: string; value: string }[],
      set: (v: string) => void,
    ) => {
      fields.push({
        id: 'station-humidity-' + id,
        label,
        type: 'choice',
        value,
        options: items,
        set,
        disabled: busy,
      });
      return (
        <Field label={label}>
          <Select
            aria-label={label}
            value={value}
            disabled={busy}
            onChange={(e) => set(e.target.value)}
          >
            {items.map((o) => (
              <option key={o.value} value={o.value}>
                {o.label}
              </option>
            ))}
          </Select>
        </Field>
      );
    };
    const setSource = (name: string) => {
      const raw = available.find((c) => c.name === name)?.units;
      const units = raw && fallbackUnits(source, name).includes(raw) ? raw : '';
      updateSlot(q, { fallback: name ? { name, units } : undefined, confirmed: undefined });
    };
    const units = aux ? fallbackUnits(source, aux.name) : [];
    const example =
      aux && !q.review?.includes('fallback_unit')
        ? previewValue(
            source,
            slots,
            { ...q, ...aux, humidity: humidityKind(aux.name, aux.units) },
            step,
          )
        : null;
    return (
      <Section
        key={q.name + String(!!aux)}
        title={
          t('比湿缺测时用本站 RH 或 VPD 推算', 'Derive missing Qair from station RH or VPD') +
          ' · ' +
          (aux?.name ?? t('未启用', 'Off'))
        }
        expand={!!aux}
      >
        <p className="muted">
          {t(
            '保留通过质控的比湿。仅在缺测时，先用同一时刻的辅助湿度、气温和气压推算，再按所选策略处理剩余缺口。',
            'Keep valid Qair. Use simultaneous humidity, temperature and pressure first for gaps, then apply the selected strategy to remaining gaps.',
          )}
        </p>
        <div className="grid gap-3 sm:grid-cols-2">
          {select(
            'fallback',
            t('辅助湿度列', 'Secondary humidity column'),
            aux?.name ?? '',
            humidityChoices(available, aux?.name, t),
            setSource,
          )}
          {aux &&
            select(
              'fallback-unit',
              t('辅助湿度原始单位', 'Secondary humidity unit'),
              aux.units,
              [
                { value: '', label: t('请选择', 'Select') },
                ...units.map((value) => ({
                  value,
                  label:
                    humidityLabels[humidityKind(aux.name, value)] +
                    ' · ' +
                    (value === 'fraction' ? '0–1' : value),
                })),
              ],
              (units) =>
                updateSlot(q, { fallback: { name: aux.name, units }, confirmed: undefined }),
            )}
        </div>
        {aux && (!selected || q.review?.includes('fallback_unit')) && (
          <Notice tone="warning">
            {t(
              '请核对辅助列及单位，或选择不使用辅助列。',
              'Check the secondary column and unit or turn it off.',
            )}
          </Notice>
        )}
        {example && aux && (
          <p className="muted">
            {t('换算示例', 'Example')} {fmt(example.input)} {aux.units} → Qair {fmt(example.output)}{' '}
            kg/kg
          </p>
        )}
      </Section>
    );
  }
  function updateObs(o: Observation, patch: Partial<Observation>) {
    change({ obs: obs.map((old) => (old === o ? { ...o, ...patch } : old)), flux: [] });
    setError('');
  }
  function run(check: boolean) {
    if (!data) return;
    const source = data;
    return task(t('正在检查输入', 'Checking input'), async () => {
      if (!modes.includes(f.site_mode) && hasSite)
        throw Error(t('当前方案不适用于此算例，请重选。', 'Choose a compatible site mode.'));
      if (!f.dst.trim()) throw Error(t('请选择输出目录。', 'Select the destination.'));
      const previous = check ? [] : done;
      const rows = new Map(previous.map((r) => [r.id, r]));
      if (f.product !== 'obs') {
        change({ results: previous, stationsComplete: false });
        await prepareStations(
          f,
          source,
          slots,
          setup.crop,
          check,
          new Set(rows.keys()),
          (r) => {
            rows.set(r.id, r);
            change({ results: [...rows.values()] });
          },
          setStatus,
          () => stop.current,
          t,
        );
        // A manually mapped station column can change the number of sites after probing.
        change({ stationsComplete: !check && !stop.current });
      }
      if (hasFlux && !check && !stop.current && !flux.length) {
        if (!f.time_column || !obsCount)
          throw Error(
            t('请指定时间列和至少一个验证变量。', 'Map time and at least one observation.'),
          );
        setStatus(t('正在导出验证数据', 'Exporting observations'));
        const dstDir = f.dst.trim() + '/Observation';
        const pairing = observationPairing(f, [...rows.values()], t);
        const converted = await withOverwrite(
          (overwrite) => {
            if (stop.current) throw Error(t('已停止', 'Stopped'));
            return invoke<FluxResult[]>('convert_observation_table', {
              src: source.path,
              dstDir,
              overwrite,
              options: {
                time_column: f.time_column,
                site_column: f.site_column || null,
                ...pairing,
                variables: obs
                  .filter((v) => v.column)
                  .map((v) => ({ name: v.name, column: v.column, qc_column: v.qc_column || null })),
              },
            });
          },
          dstDir,
          t,
        );
        change({ flux: converted });
      }
    });
  }
  function openStationCase(r: Result) {
    if (!ready(r)) return;
    const scheme = f.site_mode.replace('urban-', '').toUpperCase();
    update({
      newCaseSeed: {
        form: {
          kind: 'site',
          site: r.site!.path,
          met: r.met!,
          sitedir: f.dst.trim() + '/Sitedata',
          forcingdir: f.dst.trim() + '/Forcing',
          rawdata: f.rawdata.trim(),
          subgrid: scheme,
          landcover: scheme === 'USGS' ? 'USGS' : 'IGBP',
        },
        sites: [],
        ownData: true,
        caseValues: {
          DEF_URBAN_RUN: f.site_mode.startsWith('urban') ? '.true.' : '.false.',
          ...(setup.crop ? { DEF_USE_CROP: '.true.' } : {}),
        },
      },
    });
    return navigate('new-case');
  }
  const generate =
    f.product === 'site'
      ? t('生成站点文件', 'Create site files')
      : f.product === 'obs'
        ? t('导出验证数据', 'Export observations')
        : t('自动补缺并生成', 'Fill gaps and generate');
  const progress = (
    <div aria-live="polite">
      {busy && (
        <div className="actions">
          <strong>{status}</strong>
          <ActionButton
            action="station-cancel"
            label={t('停止', 'Stop')}
            run={async () => {
              stop.current = true;
              setStatus(t('正在停止…', 'Stopping…'));
              try {
                await invoke('cancel_preparation');
              } catch (e) {
                setError(String(e));
              }
            }}
          />
        </div>
      )}
      {error && <Notice tone="error">{error}</Notice>}
      {stopped && (
        <Notice tone="warning">
          {t(
            '已停止。已生成的文件保留，可继续处理未完成的站点。',
            'Stopped. Completed files are retained. Retry to continue.',
          )}
        </Notice>
      )}
    </div>
  );
  return (
    <div className="page-stack">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <h1>{title}</h1>
        <ActionButton
          action="station-manual"
          label={t('手动建站与单项工具', 'Manual site and individual tools')}
          disabled={busy}
          run={() => setManual(true)}
        />
      </div>
      <Card
        title={t('1　选择原始数据', '1　Select station data')}
        description={t(
          '选择或拖入一个 TXT、CSV、TSV、DAT、Excel（.xlsx）或单站 NetCDF 文件。保留原文件。',
          'Select or drop one TXT, CSV, TSV, DAT, Excel (.xlsx) or single-site NetCDF. Original files are preserved.',
        )}
      >
        {field('src', t('站点文件', 'Station file'), undefined, undefined, 'file')}
        <div className="actions">
          {!data && (
            <ActionButton
              action="station-template"
              kind="commit"
              disabled={busy}
              label={t('保存 CSV 样表', 'Save CSV example')}
              run={() =>
                task(t('保存样表', 'Saving example'), async () => {
                  await invoke('export_text_file', {
                    suggestedName: 'CoLM-example.csv',
                    content: example + '\n',
                    mimeType: 'text/csv',
                  });
                })
              }
            />
          )}
          {sheets.length > 0 && (
            <Field label={t('工作表', 'Worksheet')}>
              <Select
                value={f.sheet}
                disabled={busy}
                onChange={(e) => void inspect(sourceForm(initial, f, f.src, e.target.value), [])}
              >
                {sheets.map((s) => (
                  <option key={s}>{s}</option>
                ))}
              </Select>
            </Field>
          )}
          <ActionButton
            action="station-inspect"
            label={data ? t('重新读取', 'Read again') : t('读取并预览', 'Read and preview')}
            disabled={busy || !f.src.trim()}
            variant={data ? 'secondary' : 'primary'}
            run={() => inspect()}
          />
          {f.src && !isNC(f.src) && (
            <ActionButton
              action="station-append"
              label={t('添加同格式文件', 'Add matching file')}
              disabled={busy}
              run={() => pick('append')}
            />
          )}
          {f.src && (
            <ActionButton
              action="station-reset"
              label={t('清空本次导入', 'Clear import')}
              disabled={busy}
              variant="ghost"
              run={async () => {
                if (
                  data &&
                  !(await askConfirm(
                    t(
                      '清空当前输入与报告？已生成文件会保留。',
                      'Clear inputs and reports? Generated files will be kept.',
                    ),
                  ))
                )
                  return;
                setBatch(empty());
                setError('');
                setStopped(false);
              }}
            />
          )}
        </div>
        {append.map((path, i) => (
          <div className="actions" key={path}>
            {path}
            <ActionButton
              disabled={busy}
              action={'station-remove-' + i}
              label={t('移除', 'Remove') + ' ' + filename(path)}
              run={() =>
                inspect(
                  f,
                  append.filter((v) => v !== path),
                )
              }
            />
          </div>
        ))}
        {append.length > 0 && data && !f.site_column && (
          <Notice tone="warning">
            {t(
              '未指定站号列，追加记录将按同一站点合并，请确认来自同站。',
              'No station ID column is selected. Appended records will be merged into one station. Confirm that all files are from the same station.',
            )}
          </Notice>
        )}
        {!isNC(f.src) && (
          <Section title={t('读取设置与站点清单', 'Reading options and station list')}>
            <div className="form-grid">
              {field(
                'header',
                t('表头行号', 'Header row'),
                t('从 1 开始，留空自动识别', 'From 1, blank for automatic'),
              )}
              {field(
                'units',
                t('独立单位行号', 'Separate units row'),
                t('单位已在列名时留空', 'Leave blank if units are in headers'),
              )}
              {!isBook(f.src) &&
                field(
                  'delimiter',
                  t('分隔符', 'Delimiter'),
                  undefined,
                  options(
                    ['auto', 'tab', 'comma', 'semicolon', 'whitespace'],
                    en
                      ? ['Automatic', 'Tab', 'Comma', 'Semicolon', 'Whitespace']
                      : ['自动', '制表符', '逗号', '分号', '连续空白'],
                  ),
                )}
              {!isBook(f.src) &&
                field(
                  'encoding',
                  t('文本编码', 'Encoding'),
                  undefined,
                  options(
                    ['auto', 'utf-8', 'gb18030'],
                    [t('自动', 'Auto'), 'UTF-8', 'GB18030 / GBK'],
                  ),
                )}
            </div>
            {field(
              'sitePath',
              t('关联站点清单', 'Station metadata file'),
              t(
                '按站号关联经纬度、地类和时区。多个气象文件需同列、同单位。',
                'Join coordinates, class and offsets by station ID. Appended files must share columns and units.',
              ),
              undefined,
              'file',
            )}
            <p className="muted">
              {t(
                'Excel 和自定义读取设置依赖 Python 3.8+。旧版 .xls 请另存为 .xlsx。',
                'Excel and custom reading options require Python 3.8+. Save .xls as .xlsx.',
              )}
            </p>
          </Section>
        )}
        {!data && (
          <p className="muted">
            {t(
              '每站每时刻一行。可用中文列名，单位写在列名后，也可导入后指定。验证观测会单独保存。',
              'One row per station and time. Set units in the header or after import. Validation data are saved separately.',
            )}
          </p>
        )}
        {!data && (
          <Section title={t('原表怎么填？查看规则和示例', 'Input rules and example')}>
            <p>
              {t(
                '气象表每站每时刻一行。站号保留前导零，单站可省略站号。多站需逐站给坐标。缺值可留空，或写 NA、NaN、-9999。零值会保留。',
                'One row per station and time, with coordinates for every station. ID is optional for a single station. Blank, NA, NaN and -9999 indicate missing data. Zero is valid.',
              )}
            </p>
            <pre className="overflow-auto">{example}</pre>
            <p>
              {t(
                '时间步长不超过 1 小时。累计雨量用 mm，每小时速率用 mm/h。相对湿度或 VPD 需结合气温和气压推导比湿。',
                'Use intervals up to one hour. Use mm for amounts and mm/h for rates. RH or VPD requires air temperature and pressure.',
              )}
            </p>
          </Section>
        )}
        {!data && progress}
        {data && p && (
          <>
            <strong>
              {data.nc
                ? t('单站 · ', 'Single site · ') +
                  p.steps +
                  t(' 个时刻', ' steps') +
                  ' · ' +
                  p.step_seconds +
                  ' s'
                : (p.site_error ? '' : p.sites!.length + t(' 个站点 · ', ' stations · ')) +
                  p.rows +
                  t(' 行 · ', ' rows · ') +
                  columns.length +
                  t(' 列', ' columns') +
                  (data.encoding ? ' · ' + data.encoding : '')}
            </strong>
            <p className="muted">
              {t(
                '检查、生成和续跑都使用本次预览的数据。修改原文件后请重新读取。',
                'Checks, generation and retries use this preview. Reload after editing the original file.',
              )}
            </p>
            {p.site_error && !results.length && !flux.length && (
              <Notice tone="warning">
                {t(
                  '无法按自动识别的列划分站点和时刻。请在第 2 步核对站号、时间和坐标列。',
                  'The detected columns could not group records by station and time. Check the columns in step 2.',
                )}{' '}
                {isMet && t('核对后点击“仅检查”。', 'Then select “Check only”.')} {p.site_error}
              </Notice>
            )}
            {p.sites?.slice(0, 5).map((s) => (
              <div key={s.id} className="muted">
                {s.id}
                {' · '}
                {s.start && (
                  <>
                    {s.start} – {s.end}
                    {' · '}
                  </>
                )}
                {s.step_seconds && s.step_seconds + ' s '}
                {s.inserted_steps > 0 && t('缺行 ', 'Missing rows ') + s.inserted_steps}
              </div>
            ))}
            {p.sites && p.sites.length > 5 && (
              <p>{t('仅列出前 5 站。', 'Showing the first five stations.')}</p>
            )}
            {p.preview && (
              <Section title={t('预览表头和前 5 行', 'Preview header and first 5 rows')}>
                {' '}
                <div className="table-scroll mt-3">
                  <table className="whitespace-nowrap">
                    <caption className="text-left">
                      {t('数据预览 · 前 5 行', 'Preview · first 5 rows')}
                    </caption>
                    <thead>
                      <tr>
                        {p.columns!.map((c) => (
                          <th key={c.name} scope="col">
                            {c.name}
                            {c.units ? ' [' + c.units + ']' : ''}
                          </th>
                        ))}
                      </tr>
                    </thead>
                    <tbody>
                      {p.preview.map((row, i) => (
                        <tr key={i}>
                          {row.map((v, j) => (
                            <td key={j}>{v || '—'}</td>
                          ))}
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              </Section>
            )}
          </>
        )}
      </Card>
      {data && p && (
        <>
          <Card
            title={
              isMet
                ? t('2　确认站点与时间', '2　Confirm station and time')
                : t('2　确认数据含义', '2　Confirm the columns')
            }
          >
            {field('product', t('生成内容', 'Outputs'), undefined, [
              { value: 'pair', label: t('站点文件 + 气象强迫场', 'Site and forcing files') },
              { value: 'met', label: t('仅气象强迫场', 'Forcing only') },
              ...(!data.nc
                ? [
                    { value: 'obs', label: t('仅验证观测', 'Observations only') },
                    ...(!p.time_column
                      ? [
                          {
                            value: 'site',
                            label: t('仅站点清单建站', 'Site files from station list'),
                          },
                        ]
                      : []),
                  ]
                : []),
            ])}
            <Section
              key={f.product}
              expand={
                !!p.site_error ||
                (!data.nc &&
                  f.product !== 'site' &&
                  (!f.time_column || (!f.utc_offset_column && !f.utc_offset))) ||
                (!data.nc && isMet && (!f.latitude_column || !f.longitude_column))
              }
              title={
                t('站号、时间与坐标', 'Station, time and location') +
                ' · ' +
                (data.nc
                  ? f.id
                  : [f.site_column, f.time_column, f.utc_offset_column]
                      .filter(Boolean)
                      .join(' / ') || t('请核对', 'Verify'))
              }
            >
              {f.product === 'site' &&
                p.sites?.map((s) => (
                  <p key={s.id}>
                    {s.id} · {s.latitude ?? '—'}°, {s.longitude ?? '—'}° · {t('地类', 'Class')}{' '}
                    {s.landtype ?? '—'}
                  </p>
                ))}
              {data.nc
                ? field('id', t('输出站号', 'Station ID'))
                : f.product !== 'site' && (
                    <div className="form-grid">
                      {metadata.map((k, i) =>
                        isMet || [0, 1, 4].includes(i)
                          ? field(
                              k,
                              names[i],
                              k === 'site_column'
                                ? t(
                                    '单站留空时使用文件名',
                                    'Leave blank for a single site named after the file',
                                  )
                                : undefined,
                              columnOptions,
                            )
                          : null,
                      )}
                    </div>
                  )}
              <div className="form-grid">
                {(isMet || hasFlux) &&
                  field(
                    'utc_offset',
                    t('UTC 偏移（小时）', 'UTC offset (hours)'),
                    data.nc
                      ? t('留空读取文件时区。', 'Blank uses file metadata.')
                      : t(
                          '如北京时间填 8。表格中明确的偏移优先。',
                          'Enter 8 for China Standard Time. Explicit table offsets take priority.',
                        ),
                  )}
                {isMet &&
                  !data.nc &&
                  field(
                    'step_seconds',
                    t('时间步长（秒）', 'Time step (seconds)'),
                    t('留空自动识别，范围 1–3600', 'Automatic if blank, range 1–3600'),
                  )}
                {(hasSite || isMet) &&
                  (data.nc || !f.latitude_column) &&
                  field('lat', t('单站纬度（°）', 'Single-site latitude (°)'))}
                {(hasSite || isMet) &&
                  (data.nc || !f.longitude_column) &&
                  field('lon', t('单站经度（°）', 'Single-site longitude (°)'))}
              </div>
            </Section>
            {isMet && !data.nc && p.sites?.some((s) => (s.step_seconds ?? 0) > 3600) && (
              <Notice tone="warning">
                {t(
                  '检测到超过 1 小时的采样间隔。日值不能直接作为强迫场。若确为缺行，请核对实际步长。',
                  'Intervals exceed one hour. Daily values are unsuitable as forcing. Verify actual cadence if rows are missing.',
                )}
              </Notice>
            )}
          </Card>
          <Card
            title={
              isMet
                ? t('3　核对变量与单位', '3　Review variables and units')
                : t('3　确认输出内容', '3　Confirm outputs')
            }
          >
            {isMet && (
              <>
                <div className="actions">
                  <strong aria-live="polite">
                    {t('必需气象量已配置 ', 'Required variables configured ')}
                    {7 - missing.filter((s) => !s.optional).length}/7
                    {!!missing.length &&
                      ' · ' +
                        t('需修改 ', 'Fix ') +
                        missing.map((s) => labels[s.index - 1]).join('、')}
                    {!!review.length && ' · ' + t('待确认 ', 'To verify ') + review.length}
                    {!!pending.length && ' · ' + t('外部驱动 ', 'External ') + pending.length}
                  </strong>
                  {!!issues && (
                    <ActionButton
                      action="station-show-all"
                      label={
                        showAll
                          ? t('只看待处理', 'Pending only')
                          : t('显示全部变量', 'Show all variables')
                      }
                      run={() => setShowAll(!showAll)}
                    />
                  )}
                </div>
                <p className="muted">
                  {t(
                    '整列统计范围和缺测数。中位数取前 4096 个有效值，示例取前 5 条数据中的同一时刻。优先使用比湿，也可结合气温和气压从 RH 或 VPD 换算。',
                    'Ranges and counts cover all records. Medians use the first 4096 numeric values. Examples use aligned observations from the first five records. RH or VPD requires temperature and pressure to derive specific humidity.',
                  )}
                </p>
                <div className="table-scroll station-mapping-wrap">
                  <table className="station-mapping w-full">
                    <thead>
                      <tr>
                        {mappingHeaders.map((s) => (
                          <th scope="col" key={s}>
                            {s}
                          </th>
                        ))}
                      </tr>
                    </thead>
                    <tbody>
                      {slots.map((s) => {
                        if (issues && !showAll && !blocked(s) && !needsReview(s)) return null;
                        const label = labels[s.index - 1];
                        const col = p.columns?.find((c) => c.name === s.name);
                        const groups = scaleGroups(s, col);
                        const confirmLabel = groups.length
                          ? t('核对单位', 'Review units')
                          : t('确认', 'Confirm');
                        const sample = previewValue(data, slots, s, step);
                        const issue = blocked(s);
                        const hints = (s.review ?? []).filter(
                          (r) => !s.confirmed || r !== 'template',
                        );
                        if (
                          issue &&
                          data.nc &&
                          col?.units &&
                          !hints.includes('nc_units') &&
                          !hints.includes('invalid')
                        )
                          hints.push('nc_units');
                        if (s.name && !s.units) hints.unshift('missing_unit');
                        if (!s.optional && !s.name && !s.external) hints.unshift('missing_column');
                        const unitOptions = [
                          ...new Set([
                            '',
                            ...(data.nc && col?.units
                              ? s.index === 2 &&
                                col.units === '1' &&
                                humidityKind(s.name, 'fraction') === 'relative'
                                ? ['fraction']
                                : []
                              : unitChoices(s.index, s.name)),
                            col?.units ?? '',
                            s.units,
                          ]),
                        ].map((value) => ({
                          value,
                          label: !value
                            ? t('请选择', 'Select')
                            : s.index === 2
                              ? humidityLabels[humidityKind(s.name, value)] +
                                ' · ' +
                                (value === 'fraction' ? '0–1' : value)
                              : value === 'degC'
                                ? '°C (degC)'
                                : value,
                        }));
                        const setUnit = (units: string) =>
                          updateSlot(s, {
                            units,
                            confirmed: undefined,
                            units_inferred: false,
                            review: (s.review ?? []).filter((r) =>
                              ['multiple', 'night', 'empty', 'pressure', 'humidity'].includes(r),
                            ),
                          });
                        const sourceLabel = label + t('来源', ' source');
                        const unitLabel = label + t('单位', ' unit');
                        const choices = [...columnOptions];
                        const external = '__colm_external_' + s.index;
                        if (
                          !s.optional &&
                          !data.nc &&
                          (!s.column || !s.name) &&
                          !columns.includes(external)
                        )
                          choices.push({
                            value: external,
                            label: t('整列使用 ERA5-Land', 'Use ERA5-Land for column'),
                          });
                        const set = (v: string) =>
                          updateSlot(
                            s,
                            v === external
                              ? { ...mapSlot(data, s, ''), external: true }
                              : mapSlot(data, s, v),
                          );
                        const value = s.external ? external : s.name;
                        fields.push({
                          id: 'station-source-' + s.index,
                          type: 'choice',
                          label: sourceLabel,
                          value,
                          options: choices,
                          set,
                          disabled: busy,
                        });
                        if (s.name)
                          fields.push({
                            id: 'station-unit-' + s.index,
                            type: 'choice',
                            options: unitOptions,
                            label: unitLabel,
                            value: s.units,
                            set: setUnit,
                            disabled: busy,
                          });
                        return (
                          <tr key={s.index}>
                            <th scope="row">
                              {label}
                              <div className="muted">{canonicalNames[s.index - 1]}</div>
                            </th>
                            <td data-label={mappingHeaders[1]}>
                              <Select
                                aria-label={sourceLabel}
                                disabled={busy}
                                value={value}
                                onChange={(e) => set(e.target.value)}
                              >
                                {choices.map((c) => (
                                  <option key={c.value} value={c.value}>
                                    {c.label}
                                  </option>
                                ))}
                              </Select>
                              {col?.min != null && col.max != null && col.median != null && (
                                <div className="muted">
                                  {fmt(col.min)} – {fmt(col.max)}
                                  <br />
                                  {t('中位数 ', 'Median ')}
                                  {fmt(col.median)}
                                </div>
                              )}
                              {col?.count != null && (
                                <div className="muted">
                                  {t('数值 ', 'Numeric ')}
                                  {col.count}
                                  {!!col.missing &&
                                    t(` · 缺测 ${col.missing}`, ` · Missing ${col.missing}`)}
                                </div>
                              )}
                              {s.height != null && (
                                <div className="muted">
                                  {t('列名高度 ', 'Height in name ')}
                                  {s.height} m
                                </div>
                              )}
                              {s.index === 4 && s.name === 'Rainf' && columns.includes('Snowf') && (
                                <label>
                                  <input
                                    type="checkbox"
                                    disabled={busy}
                                    checked={!!s.also_add.length}
                                    onChange={(e) =>
                                      updateSlot(s, {
                                        also_add: e.target.checked ? ['Snowf'] : [],
                                        confirmed: undefined,
                                      })
                                    }
                                  />{' '}
                                  + Snowf
                                </label>
                              )}
                            </td>
                            <td data-label={mappingHeaders[2]}>
                              {s.name ? (
                                <>
                                  <Select
                                    aria-label={unitLabel}
                                    value={s.units}
                                    disabled={busy}
                                    onChange={(e) => setUnit(e.target.value)}
                                  >
                                    {unitOptions.map((o) => (
                                      <option key={o.value} value={o.value}>
                                        {o.label}
                                      </option>
                                    ))}
                                  </Select>
                                  {col?.units && (
                                    <div className="muted">
                                      {t('文件标注 ', 'Declared ')}
                                      {col.units}
                                    </div>
                                  )}
                                </>
                              ) : s.external ? (
                                'ERA5-Land'
                              ) : (
                                '—'
                              )}
                            </td>
                            <td data-label={mappingHeaders[3]}>
                              {sample ? (
                                <>
                                  {fmt(sample.input)} {s.units}
                                  {s.also_add.length ? ' + ' + s.also_add.join(' + ') : ''}
                                  <br />→{' '}
                                  <strong>
                                    {fmt(sample.output)} {s.wants}
                                  </strong>
                                  {s.index === 1 && (
                                    <div className="muted">≈ {fmt(sample.output - 273.15)} °C</div>
                                  )}
                                </>
                              ) : (
                                <>— {s.wants}</>
                              )}
                            </td>
                            <td>
                              {hints.map((r) => (
                                <div key={r} className={issue ? 'font-semibold' : 'muted'}>
                                  {reasons[r] ?? r}
                                </div>
                              ))}
                              {invalidColumns(data, s).map((c) => (
                                <div key={c.name}>
                                  {t(
                                    `${c.name} 有 ${c.invalid} 条无效记录，首条为第 ${c.first_invalid} 条数据`,
                                    `${c.name} has ${c.invalid} invalid entries, starting at record ${c.first_invalid}`,
                                  )}
                                </div>
                              ))}
                              {groups.map(({ unit, count, row, value }) => (
                                <div key={unit}>
                                  {unit === 'degC' ? '°C' : unit}
                                  {t(
                                    ` 量级共 ${count} 条，首条为第 ${row} 条（${fmt(value)}）`,
                                    ` scale · ${count} records, first at ${row} (${fmt(value)})`,
                                  )}
                                </div>
                              ))}
                              {scaleExamples(s, col)
                                .filter(({ row }) => !groups.some((g) => g.row === row))
                                .map(({ row, value, hint }) => (
                                  <div key={row}>
                                    {t(
                                      `第 ${row} 条数据为 ${fmt(value)}`,
                                      `Record ${row} is ${fmt(value)}`,
                                    )}
                                    {hint &&
                                      t(
                                        `，数值像 ${hint === 'degC' ? '°C' : hint}，请核对整列单位`,
                                        `, possibly ${hint}. Check units throughout the column.`,
                                      )}
                                  </div>
                                ))}
                              {needsReview(s) ? (
                                <ActionButton
                                  action={'station-verify-' + s.index}
                                  disabled={busy}
                                  aria-label={confirmLabel + ' ' + label}
                                  label={confirmLabel + ' ' + label}
                                  run={async () => {
                                    if (
                                      groups.length &&
                                      !(await askConfirm(
                                        t(
                                          `${s.name} 中有多种量级的数值。若混用了单位，请先统一后重新读取。继续会将整列按 ${s.units} 换算，超出质控范围的值会按缺测处理。范围内的单位错误可能保留下来。`,
                                          `${s.name} contains different scales. If units are mixed, standardize them and reload. Continuing applies ${s.units} to the whole column. QC rejects out-of-range values as missing. In-range unit errors may remain.`,
                                        ),
                                        {
                                          confirmLabel: t(
                                            `整列按 ${s.units} 处理`,
                                            `Use ${s.units} throughout`,
                                          ),
                                          cancelLabel: t('返回核对', 'Go back'),
                                        },
                                      ))
                                    )
                                      return;
                                    updateSlot(s, { confirmed: true });
                                  }}
                                >
                                  {confirmLabel}
                                </ActionButton>
                              ) : (
                                !issue &&
                                (s.confirmed
                                  ? t('已确认', 'Confirmed')
                                  : s.name
                                    ? t('已匹配', 'Matched')
                                    : '—')
                              )}
                            </td>
                          </tr>
                        );
                      })}
                    </tbody>
                  </table>
                </div>
                {humidityFallback(data)}
                <StationImportTemplates
                  key={data.path}
                  data={data}
                  slots={slots}
                  en={en}
                  busy={busy}
                  onApply={replaceSlots}
                />
                {pending.length > 0 && (
                  <Notice tone="warning">
                    {pending.map((s) => labels[s.index - 1]).join('、')}
                    {t(
                      '将整列使用 ERA5-Land。没有本站重叠样本，按未订正外部驱动记录。',
                      ' will use uncorrected ERA5-Land forcing for the whole column, without overlap with station measurements.',
                    )}
                  </Notice>
                )}
              </>
            )}
            {!data.nc && f.product !== 'site' && (
              <>
                {isMet && !!obs.length && (
                  <label className="mt-4 block">
                    <input
                      type="checkbox"
                      disabled={busy}
                      checked={f.flux === 'yes'}
                      onChange={(e) => edit('flux', e.target.checked ? 'yes' : 'no')}
                    />{' '}
                    {t('同时导出验证观测', 'Also export observations')} · {obsCount}{' '}
                    {t('项已识别', 'recognized')}
                  </label>
                )}
                {data.obsError && (
                  <Notice tone="warning">
                    {t('验证观测无法识别 · ', 'Observation check failed · ')}
                    {data.obsError}
                  </Notice>
                )}
                {hasFlux && (
                  <>
                    <p>
                      {t(
                        '验证数据保留缺测和原始质控，不做气象补缺。无单位的列按所示单位读取。',
                        'Keep gaps and original QC in observations. Columns without units use the units shown below.',
                      )}
                    </p>
                    <label className="mb-3 block">
                      <input
                        type="checkbox"
                        disabled={busy}
                        checked={f.flux_gapfill === 'yes'}
                        onChange={(e) => edit('flux_gapfill', e.target.checked ? 'yes' : 'no')}
                      />{' '}
                      {t(
                        '用 MDS 补齐 LE、H、NEE，另存为 *_filled 变量，保留原始观测。',
                        'Use MDS for LE, H and NEE. Save separate *_filled variables and keep the original observations.',
                      )}
                    </label>
                    <div className="table-scroll max-h-96">
                      <table className="w-full">
                        <thead>
                          <tr>
                            <th>{t('验证量', 'Variable')}</th>
                            <th>{t('数据列', 'Data')}</th>
                            <th>{t('质控列', 'QC')}</th>
                          </tr>
                        </thead>
                        <tbody>
                          {[...obs]
                            .sort((a, b) => Number(!!b.column) - Number(!!a.column))
                            .map((o) => (
                              <tr key={o.name}>
                                <th scope="row">
                                  {en ? o.name : o.label} ({o.units})
                                </th>
                                {(['column', 'qc_column'] as const).map((k) => (
                                  <td key={k}>
                                    {(k === 'column' || o.requires_qc) && (
                                      <Select
                                        aria-label={
                                          o.name + ' ' + (k === 'column' ? t('数据', 'Data') : 'QC')
                                        }
                                        value={o[k] ?? ''}
                                        disabled={busy || (k === 'qc_column' && !o.column)}
                                        onChange={(e) =>
                                          updateObs(o, {
                                            [k]: e.target.value || null,
                                            ...(k === 'column' ? { qc_column: null } : {}),
                                          })
                                        }
                                      >
                                        {columnOptions.map((c) => (
                                          <option key={c.value} value={c.value}>
                                            {c.label}
                                          </option>
                                        ))}
                                      </Select>
                                    )}
                                  </td>
                                ))}
                              </tr>
                            ))}
                        </tbody>
                      </table>
                    </div>
                  </>
                )}
              </>
            )}
          </Card>
          <Card
            title={
              isMet
                ? t('4　检查与自动补缺', '4　Check and fill gaps')
                : t('4　准备输出', '4　Prepare outputs')
            }
          >
            {isMet && (
              <>
                {field(
                  'adaptive',
                  t('补缺策略', 'Gap-filling strategy'),
                  f.adaptive === 'yes'
                    ? t(
                        '降水按留出窗口的累计量 MAE 比较，ERA5-Land 原值通过验证后可参与补缺。其他变量按逐时步 RMSE 比较。验证样本少时，结果不确定性较高。',
                        'Compare rainfall totals by held-out window MAE. Uncorrected ERA5-Land rain is eligible only after validation. Other variables use step RMSE. Few samples increase uncertainty.',
                      )
                    : t(
                        '短缺口可线性插值。降水仅在两端无雨且所选 ERA5-Land 没有降雨信号时补零。其他缺口按需用 ERA5-Land 订正。',
                        'Interpolate short gaps. Set rain to zero only between dry observations with no rain signal from the selected cache. Use corrected ERA5-Land for remaining gaps.',
                      ),
                  options(['yes', 'no'], [t('自适应', 'Adaptive'), t('基础', 'Basic')]),
                )}
                <div className="grid gap-3 sm:grid-cols-3">
                  {stationHeights.map(([k], i) =>
                    field(
                      k,
                      [
                        t('风速高度（m）', 'Wind height (m)'),
                        t('气温高度（m）', 'Air temperature height (m)'),
                        t('湿度高度（m）', 'Humidity height (m)'),
                      ][i],
                      data.nc && p[k] != null
                        ? t('优先使用文件已有高度', 'Existing file height takes priority')
                        : t('生成时必填', 'Required to generate'),
                    ),
                  )}
                </div>
                <Section
                  key={String(
                    !!pending.length || results.some((r) => r.report?.needs_era5 && !r.met),
                  )}
                  expand={!!pending.length || results.some((r) => r.report?.needs_era5 && !r.met)}
                  title={
                    'ERA5-Land · ' +
                    (f.era5
                      ? filename(f.era5)
                      : f.download === 'yes'
                        ? t('按需下载', 'Download as needed')
                        : t('未指定辅助数据', 'No auxiliary data'))
                  }
                >
                  {field(
                    'era5',
                    t('本地 ERA5-Land（可选）', 'Local ERA5-Land (optional)'),
                    t(
                      '可选 NetCDF 文件或缓存目录。生成时，自适应模式会比较可用方法，基础模式也会核对短缺口的降水。',
                      'Select a NetCDF file or cache folder. When generating, adaptive mode compares available methods. Basic mode also checks short rain gaps against this cache.',
                    ),
                    undefined,
                    'both',
                  )}
                  {!f.era5.trim() && (
                    <label>
                      <input
                        type="checkbox"
                        disabled={busy}
                        checked={f.download === 'yes'}
                        onChange={(e) => edit('download', e.target.checked ? 'yes' : 'no')}
                      />{' '}
                      {t(
                        '需要时下载 ERA5-Land，需已配置 CDS 凭据和 cdsapi',
                        'Download ERA5-Land when necessary using local CDS credentials and cdsapi',
                      )}
                    </label>
                  )}
                </Section>
                {f.adaptive === 'yes' && (
                  <Section
                    title={
                      t('邻站雨量', 'Nearby rain gauge') +
                      ' · ' +
                      (filename(f.rain_reference) || t('可选', 'Optional'))
                    }
                  >
                    {field(
                      'rain_reference',
                      t('邻站 CoLM 单站 Met 文件', 'Nearby CoLM single-station Met file'),
                      t(
                        '仅适用于本站有降水列的单站任务。邻站 NetCDF 需声明 time_shown_in=UTC，Precip 用 kg/m²/s。两站步长须相同，观测时段要重叠且对齐。请核对时间戳指向时段起点还是终点。',
                        'For a single site with a rain column. The nearby NetCDF needs time_shown_in=UTC and Precip in kg/m²/s. Both sites need the same step and matching intervals. Check whether timestamps mark interval starts or ends.',
                      ),
                      undefined,
                      'file',
                    )}
                  </Section>
                )}
                <Section
                  title={
                    t('补缺设置', 'Gap-filling settings') +
                    ' · ' +
                    f.short_gap +
                    t(' 步 / 重叠 ', ' steps / overlap ') +
                    f.min_overlap
                  }
                >
                  <div className="form-grid">
                    {field(
                      'short_gap',
                      t('短缺口上限（步）', 'Short gap limit (steps)'),
                      gapMinutes != null
                        ? t('首站对应 ', 'First station ') + gapMinutes + t(' 分钟', ' min')
                        : undefined,
                    )}
                    {field('min_overlap', t('最少有效重叠样本', 'Minimum valid overlap'))}
                  </div>
                  <p className="muted">
                    {t(
                      'ERA5-Land 订正先按月拟合，样本不足时用全期。气温、气压、比湿和风用差值，降水和辐射用比值。降水订正至少需要一个本站与参考数据同时有雨的时步。仅检查时不读取格点。生成时，若邻站和格点对有无降雨的判断冲突且缺少验证依据，或同一缺口需拼接两方的非零雨量，程序会暂停生成并指出时步。',
                      'Fit ERA5-Land offsets for temperature, pressure, humidity and wind, and ratios for precipitation and radiation. Use the full period if monthly data are insufficient. Rain correction requires at least one simultaneous wet step. “Check only” skips grid data. Generation stops and identifies the steps if wet/dry conflicts lack validation or one gap would combine positive rainfall from both sources.',
                    )}
                  </p>
                </Section>
              </>
            )}
            {hasSite && (
              <Section
                title={
                  t('地表方案与基础数据', 'Surface settings') +
                  ' · ' +
                  f.site_mode.toUpperCase() +
                  ' · ' +
                  (f.rawdata ? filename(f.rawdata) : t('未指定 rawdata', 'No rawdata'))
                }
              >
                <div className="form-grid">
                  {field(
                    'site_mode',
                    t('地表方案', 'Surface scheme'),
                    setup.crop ? t('作物模式', 'Crop mode') : undefined,
                    options(
                      [...modes],
                      modes.map((m) => m.toUpperCase()),
                    ),
                  )}
                  {!f.landtype_column &&
                    field(
                      'landtype',
                      t('地类编号（可选）', 'Land class (optional)'),
                      f.site_mode.startsWith('urban')
                        ? 'LCZ 1–10'
                        : f.site_mode === 'usgs'
                          ? 'USGS 1–24'
                          : 'IGBP 1–17',
                    )}
                </div>
                {field(
                  'rawdata',
                  t('地表基础数据 rawdata（可选）', 'Surface rawdata (optional)'),
                  t(
                    '用于补充土壤、植被等字段。仍缺必需资料时会列出缺项。',
                    'Supply soil and vegetation data. Remaining requirements are shown after generation.',
                  ),
                  undefined,
                  'folder',
                )}
              </Section>
            )}
            {field(
              'dst',
              t('输出根目录', 'Output directory'),
              [hasSite ? 'Sitedata/' : '', isMet ? 'Forcing/' : '', hasFlux ? 'Observation/' : '']
                .filter(Boolean)
                .join(' · '),
              undefined,
              'folder',
            )}
            {isMet && (
              <p className="muted">
                {t(
                  '仅检查会写入独立暂存文件，不发布最终文件，也不联网。',
                  'Check only uses staging files, without publishing or downloading.',
                )}
              </p>
            )}
            {isMet && !!issues && (
              <Notice tone="warning">
                {t(
                  '请回到第 3 步，完成变量和单位核对。',
                  'Finish reviewing variables and units in step 3.',
                )}
              </Notice>
            )}
            <div className="actions">
              {isMet && (
                <ActionButton
                  action="station-diagnose"
                  label={t('仅检查', 'Check only')}
                  disabled={busy || !!done.length || !!issues}
                  run={() => run(true)}
                />
              )}
              <ActionButton
                action="station-generate"
                label={
                  finished
                    ? t('已生成', 'Generated')
                    : done.length
                      ? t('继续处理未完成项', 'Resume remaining items')
                      : generate
                }
                variant="primary"
                kind="commit"
                disabled={busy || finished || (isMet && !!issues)}
                run={() => run(false)}
              />
            </div>
            {progress}
          </Card>
          {(results.length > 0 || flux.length > 0) && (
            <Card title={t('5　逐站结果', '5　Station results')}>
              <div className="actions">
                <strong>
                  {t('已写入 ', 'Written ')}
                  {done.length}
                  {t(' 站 · 可建例 ', ' sites · Ready ')}
                  {results.filter(ready).length} · {t('验证文件 ', 'Observations ')}
                  {flux.length}
                </strong>
                <ActionButton
                  action="station-export"
                  label={t('导出制作报告', 'Export report')}
                  disabled={busy}
                  kind="commit"
                  run={() =>
                    task(t('导出报告', 'Exporting'), async () => {
                      await invoke('export_text_file', {
                        suggestedName: 'CoLM-stations.json',
                        mimeType: 'application/json',
                        content: JSON.stringify(
                          {
                            form: f,
                            append,
                            slots,
                            observations: hasFlux ? obs.filter((o) => o.column) : [],
                            results: results.map((r) => ({
                              ...r,
                              input: r.input
                                ? { ...r.input, staged_path: undefined, final_path: undefined }
                                : undefined,
                            })),
                            flux,
                          },
                          null,
                          2,
                        ),
                      });
                    })
                  }
                />
              </div>
              {results.map((r, i) => (
                <section key={r.id} className="my-4">
                  <h3>
                    {r.id} ·{' '}
                    {r.error
                      ? t('待处理', 'Needs attention')
                      : ready(r)
                        ? t('可以建例', 'Ready')
                        : r.site?.readiness === 'blocked'
                          ? t('缺少地表资料', 'Missing surface inputs')
                          : r.met
                            ? t('已生成强迫场', 'Forcing written')
                            : r.site
                              ? t('已生成站点文件', 'Site written')
                              : t('检查结果', 'Checked')}
                  </h3>
                  {r.error && <Notice tone="error">{r.error}</Notice>}
                  {r.report && (
                    <>
                      <p>
                        {r.report.start_date} – {r.report.end_date} UTC · {r.report.latitude}°,{' '}
                        {r.report.longitude}° · {t('缺行 ', 'Missing rows ')}
                        {r.input?.inserted_steps} · {t('缺值 ', 'Missing values ')}
                        {r.report.missing}
                        {r.met
                          ? ' · ' + t('未解决 ', 'Unresolved ') + r.report.unresolved
                          : r.report.needs_era5
                            ? ' · ' + t('需 ERA5-Land', 'Needs ERA5-Land')
                            : ''}
                      </p>
                      {r.input?.timezone_source && (
                        <p className="muted">
                          {t('原表时区', 'Source time zone')} ·{' '}
                          {timeSource[r.input.timezone_source] ?? r.input.timezone_source} ·{' '}
                          {r.input.timezone_offset_hours == null
                            ? t('逐行偏移', 'Per-row offsets')
                            : 'UTC' +
                              (r.input.timezone_offset_hours >= 0 ? '+' : '') +
                              r.input.timezone_offset_hours}
                        </p>
                      )}
                      {r.input?.start_utc != null && r.input.end_utc != null && (
                        <p className="muted">
                          {[r.input.start_utc, r.input.end_utc]
                            .map((sec) =>
                              new Date(sec * 1000).toISOString().slice(0, 19).replace('T', ' '),
                            )
                            .join(' – ')}{' '}
                          UTC
                        </p>
                      )}
                      <Section
                        expand={i === 0 || !!r.error || !!r.report.humidity_limit}
                        title={t('逐变量缺测与补缺来源', 'Gaps and sources by variable')}
                      >
                        <StationGapReport report={r.report} path={r.met} en={en} />
                      </Section>
                    </>
                  )}
                  {r.met && <p>{r.met}</p>}
                  {r.site && (
                    <>
                      <p>{r.site.path}</p>
                      {r.site.readiness === 'blocked' && (
                        <Notice tone="warning">
                          {t(
                            '文件已保存。请在第 4 步选择包含所需地表资料的 rawdata 目录后重新生成。',
                            'Files saved. Select rawdata with the required surface inputs in step 4, then regenerate.',
                          )}
                        </Notice>
                      )}
                      <Section
                        title={
                          t('地表依赖与提醒', 'Surface requirements and warnings') +
                          ' · ' +
                          r.site.needs_external.length
                        }
                      >
                        {r.site.needs_external.length > 0 && (
                          <p>
                            {t('依赖 rawdata', 'Requires rawdata')} ·{' '}
                            {r.site.needs_external.join(', ')}
                          </p>
                        )}
                        {r.site.warnings?.map((w, i) => (
                          <Notice key={i} tone="warning">
                            {w}
                          </Notice>
                        ))}
                      </Section>
                    </>
                  )}
                  {ready(r) && (
                    <ActionButton
                      disabled={busy}
                      action={'station-case-' + i}
                      label={t('用于新算例', 'Use in new case') + ' · ' + r.id}
                      run={() => openStationCase(r)}
                    />
                  )}
                </section>
              ))}
              {flux.map((o) => (
                <section key={o.path}>
                  <p>
                    {o.site} · {o.rows} {t('行', 'rows')} · {o.path}
                  </p>
                  {o.warnings.map((w, i) => (
                    <Notice key={i} tone="warning">
                      {w}
                    </Notice>
                  ))}
                </section>
              ))}
            </Card>
          )}
        </>
      )}
    </div>
  );
}
