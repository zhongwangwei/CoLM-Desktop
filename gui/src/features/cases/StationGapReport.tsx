import { useId, useState } from 'react';
import { invoke } from '../../lib/ipc';
import { ActionButton } from '../../components/ActionButton';
import { Notice } from '../../components/ui';

export interface GapReport {
  timezone_offset_hours: number;
  timezone_source: string;
  timezone_confidence: string;
  timezone_conflict: boolean;
  solar_noon_hour: number | null;
  solar_noon_std_hours: number | null;
  latitude: number;
  longitude: number;
  start_date: string;
  end_date: string;
  missing: number;
  unresolved: number;
  needs_era5: boolean;
  humidity_limit?: {
    count: number;
    first_step: number;
    first_utc: number;
    qair: number;
    saturation: number;
  };
  variables: {
    methods?: {
      method: string;
      filled: number;
      validation: number;
      gap_steps: number;
      mae: number | null;
      rmse: number | null;
      bias: number | null;
      correlation: number | null;
      rain?: {
        season?: string | null;
        windows: number;
        hits: number;
        misses: number;
        false_alarms: number;
        hit_mae_mm: number | null;
        wet_mae_mm?: number | null;
        amount_mae_mm: number | null;
        ranked: boolean;
      } | null;
    }[];
    slot: number;
    variable: string;
    missing: number;
    quality_rejected: number;
    short_missing: number;
    long_missing: number;
    longest_gap: number;
    first_gap?: number;
    filled_precip_mm?: number;
    interpolated: number;
    nearby?: number;
    era5_corrected: number;
    external: number;
    derived: number;
    upstream: number;
    unresolved: number;
  }[];
}

function utcTime(seconds: number) {
  return Math.abs(seconds) <= 8.64e12
    ? new Date(seconds * 1000).toISOString().slice(0, 19).replace('T', ' ')
    : seconds + ' seconds since 1970-01-01 00:00:00';
}

function humidityWarning(limit: NonNullable<GapReport['humidity_limit']>, en: boolean) {
  const step = limit.first_step + 1;
  const time = utcTime(limit.first_utc) + ' UTC';
  const input = limit.qair * 1000;
  const cap = limit.saturation * 1000;
  const digits = input.toPrecision(6) === cap.toPrecision(6) ? 12 : 6;
  const value = Number(input.toPrecision(digits)) + ' g/kg';
  const maximum = Number(cap.toPrecision(digits)) + ' g/kg';
  return en
    ? `Specific humidity exceeds saturation at ${limit.count} time step${limit.count === 1 ? '' : 's'}. First occurrence at step ${step} (${time}). The file keeps ${value}. CoLM caps it at saturation (${maximum}) in single-point runs. Check temperature, pressure and humidity at that time.`
    : `比湿有 ${limit.count} 个时步超过饱和上限。首次出现在第 ${step} 步（${time}）。文件保留原值 ${value}，CoLM 单点运行时会将其限制在饱和值 ${maximum}。请核对该时刻的气温、气压和湿度。`;
}

interface Preview {
  variable: string;
  units: string;
  time_units: string;
  times: number[];
  values: (number | null)[];
  qc: number[];
  start: number;
  steps: number;
  focus?: number;
  gap_start?: number | null;
  gap_end?: number | null;
  prev_gap?: number | null;
  next_gap?: number | null;
  method?: number[] | null;
  confidence?: number[] | null;
}

// NetCDF flag_values in gapfill_adaptive.rs
const methodNames = [
  'not_applicable',
  'linear',
  'dry_zero',
  'mdv',
  'solar_mdv',
  'era5_land_bias',
  'era5_land_regression',
  'era5_land_wet_quantile',
  'nearby_gauge',
  'external',
  'derived',
  'era5_land_dry',
  'mdv_adjusted',
  'era5_land_raw',
];

function methodLabels(en: boolean): Record<string, string> {
  return {
    linear: en ? 'Linear' : '线性插值',
    era5_land_dry: en ? 'Dry interval confirmed by ERA5-Land' : 'ERA5-Land 与本站共同支持无雨',
    dry_zero: en ? 'Dry interval' : '无雨补零',
    mdv_adjusted: en ? 'MDV adjusted to observed boundaries' : '用缺口两端实测值校正日变化',
    mdv: en ? 'Mean diurnal variation' : '平均日变化',
    solar_mdv: en ? 'Solar MDV' : '太阳辐射日变化',
    era5_land_bias: en ? 'ERA5-Land bias correction' : 'ERA5-Land 偏差订正',
    era5_land_raw: en ? 'Uncorrected ERA5-Land' : 'ERA5-Land 原值（未订正）',
    era5_land_regression: en ? 'ERA5-Land regression' : 'ERA5-Land 回归',
    era5_land_wet_quantile: en ? 'ERA5-Land wet quantile' : 'ERA5-Land 湿时段分位数',
    nearby_gauge: en ? 'Nearby gauge' : '邻站雨量',
    external: en ? 'External' : '外部驱动',
    derived: en ? 'Derived' : '推导',
  };
}

export function GapWindow({
  data,
  en,
  navigate,
  busy,
}: {
  data: Preview;
  en: boolean;
  navigate?: (focus: number) => Promise<unknown>;
  busy?: boolean;
}) {
  const id = useId();
  const { gap_start: first, gap_end: end, start, focus } = data;
  const size = data.times.length;
  const selected = first != null && end != null;
  const labels = methodLabels(en);
  const confidence = en ? ['Not assessed', 'Low', 'Medium', 'High'] : ['未评估', '低', '中', '高'];
  const method = (i: number) => labels[methodNames[data.method?.[i] ?? 0]] ?? '—';
  const support = (i: number) => confidence[data.confidence?.[i] ?? 0] ?? '—';
  const go = (key: string, label: string, index?: number | null) =>
    navigate && (
      <ActionButton
        action={`prep-gap-${id}-${key}`}
        label={label}
        disabled={busy || index == null}
        run={() => index != null && navigate(index)}
      />
    );

  const source: Record<number, string> = en
    ? {
        0: 'Input',
        1: 'Local fill',
        2: 'ERA5-Land corrected',
        3: 'External',
        4: 'Derived',
        5: 'Previously filled',
        6: 'Nearby gauge',
        9: 'Unresolved',
      }
    : {
        0: '输入有效值',
        1: '本站补缺',
        2: 'ERA5-Land 订正',
        3: '外部驱动',
        4: '推导',
        5: '上游已填',
        6: '邻站雨量',
        9: '未解决',
      };
  const sourceAt = (i: number) =>
    data.qc[i] === 2 && data.method?.[i] === 11
      ? en
        ? 'Station and ERA5-Land'
        : '本站与 ERA5-Land'
      : source[data.qc[i]];
  const times = data.times.map((t) =>
    data.time_units === 'seconds since 1970-01-01 00:00:00'
      ? utcTime(t)
      : t + ' ' + data.time_units,
  );
  const values = data.values.map((v, i) => (data.qc[i] === 9 ? null : v));
  const describe = (i: number) =>
    [
      times[i],
      values[i] == null ? null : `${Number(values[i].toPrecision(6))} ${data.units}`,
      sourceAt(i),
      data.method?.[i] ? method(i) : null,
      data.confidence && data.qc[i] !== 0 && data.qc[i] !== 9
        ? (en ? 'Confidence ' : '置信度') + support(i)
        : null,
    ]
      .filter(Boolean)
      .join(' · ');
  const finite = values.filter((v): v is number => v !== null);
  const lo = Math.min(...finite),
    hi = Math.max(...finite);
  const x = (i: number) => 85 + (600 * i) / Math.max(1, values.length - 1);
  const y = (v: number) => (hi === lo ? 70 : 120 - (100 * (v - lo)) / (hi - lo));
  const label = en ? 'Input and gap-filled values' : '输入有效值与补缺结果';
  return (
    <figure className="mt-3">
      <figcaption>
        {data.variable} ({data.units}) · {times[0]} – {times.at(-1)} · {data.start + 1}–
        {data.start + times.length} / {data.steps}
      </figcaption>
      {selected && (
        <>
          <p role="status">
            {first + 1 === end
              ? en
                ? `Selected step ${end}`
                : `选中第 ${end} 步`
              : en
                ? `Selected steps ${first + 1}–${end}`
                : `选中第 ${first + 1}–${end} 步`}
            {focus != null && ' · ' + describe(focus - start)}
          </p>
          {navigate && (
            <div className="actions">
              {go('previous', en ? 'Previous segment' : '上一段', data.prev_gap)}
              {go('next', en ? 'Next segment' : '下一段', data.next_gap)}
              {(first < start || end > start + size) && (
                <>
                  {go(
                    'back',
                    en ? 'Previous window' : '上一窗口',
                    first < start ? Math.max(first, start - Math.ceil(size / 2)) : null,
                  )}
                  {go(
                    'forward',
                    en ? 'Next window' : '下一窗口',
                    end > start + size
                      ? Math.min(end - 1, start + size + Math.floor(size / 2))
                      : null,
                  )}
                </>
              )}
            </div>
          )}
        </>
      )}
      {!selected && focus != null && (
        <p role="status">
          {en ? `Selected step ${focus + 1}` : `选中第 ${focus + 1} 步`} · {describe(focus - start)}
        </p>
      )}
      {data.gap_start === null && data.prev_gap == null && data.next_gap == null && (
        <p>{en ? 'No missing or filled steps.' : '该变量没有缺测或补值。'}</p>
      )}
      {finite.length > 0 && (
        <svg
          role="img"
          aria-label={label}
          viewBox="0 0 700 142"
          style={{ width: '100%', maxWidth: 840 }}
        >
          {selected && (
            <rect
              x={x(Math.max(0, first - start)) - 4}
              y={12}
              width={x(Math.min(size - 1, end - 1 - start)) - x(Math.max(0, first - start)) + 8}
              height={116}
              fill="currentColor"
              opacity={0.12}
            />
          )}
          {[...new Set([lo, hi])].map((n) => (
            <g key={n}>
              <text x={77} y={y(n) + 4} textAnchor="end" fill="currentColor" fontSize={12}>
                {Number(n.toPrecision(5))}
              </text>
              <line x1={85} y1={y(n)} x2={685} y2={y(n)} stroke="var(--border)" />
            </g>
          ))}
          {values.map((v, i) => {
            if (v === null) return null;
            const prev = values[i - 1],
              fill = data.qc[i] !== 0;
            const bridge = fill || data.qc[i - 1] !== 0;
            const color = fill ? 'var(--warning)' : 'var(--accent)';
            return (
              <g key={i}>
                {prev != null && (
                  <line
                    x1={x(i - 1)}
                    y1={y(prev)}
                    x2={x(i)}
                    y2={y(v)}
                    stroke={bridge ? 'var(--warning)' : 'var(--accent)'}
                    strokeWidth={1.8}
                    strokeDasharray={bridge ? '3 2' : undefined}
                  />
                )}
                <g fill={color}>
                  <title>{describe(i)}</title>
                  {fill ? (
                    <rect x={x(i) - 3} y={y(v) - 3} width={6} height={6} />
                  ) : (
                    <circle cx={x(i)} cy={y(v)} r={2.2} />
                  )}
                </g>
              </g>
            );
          })}
        </svg>
      )}
      {finite.length > 0 && (
        <p className="muted">
          {en
            ? 'Dots show valid inputs. Squares show filled or derived values.'
            : '圆点为有效输入，方块为补缺或推导值。'}
          {selected && (en ? ' Shading marks the selected segment.' : '阴影标出选中时段。')}
        </p>
      )}
      <details>
        <summary>{en ? 'Values and sources' : '各时刻数值与来源'}</summary>
        <div className="table-scroll" style={{ maxHeight: 250 }}>
          <table>
            <thead>
              <tr>
                {(en
                  ? ['Time', 'Valid input', 'Output', 'Source']
                  : ['时间', '有效输入', '处理结果', '来源']
                ).map((h) => (
                  <th scope="col" key={h}>
                    {h}
                  </th>
                ))}
                {data.method && <th scope="col">{en ? 'Method' : '方法'}</th>}
                {data.confidence && <th scope="col">{en ? 'Confidence' : '置信度'}</th>}
              </tr>
            </thead>
            <tbody>
              {values.map((v, i) => (
                <tr key={i} aria-current={start + i === focus || undefined}>
                  <th scope="row">{times[i]}</th>
                  <td>{data.qc[i] === 0 ? (v ?? '—') : '—'}</td>
                  <td>{v ?? '—'}</td>
                  <td>{sourceAt(i)}</td>
                  {data.method && <td>{method(i)}</td>}
                  {data.confidence && (
                    <td>{data.qc[i] === 0 || data.qc[i] === 9 ? '—' : support(i)}</td>
                  )}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </details>
    </figure>
  );
}

function MethodReport({
  report,
  en,
  preview,
}: {
  report: GapReport;
  en: boolean;
  preview: boolean;
}) {
  const units = ['', 'K', 'kg/kg', 'Pa', 'kg/m²/s', 'm/s', 'm/s', 'W/m²', 'W/m²'];
  const seasons: Record<string, string> = en
    ? { DJF: 'Dec–Feb', MAM: 'Mar–May', JJA: 'Jun–Aug', SON: 'Sep–Nov' }
    : { DJF: '12–2 月', MAM: '3–5 月', JJA: '6–8 月', SON: '9–11 月' };
  const labels = methodLabels(en);
  const rows = report.variables.flatMap((v) =>
    (v.methods ?? []).map((m) => {
      const season = m.rain?.season;
      const months = season ? (seasons[season] ?? season) : en ? 'Full period' : '全期';
      return {
        ...m,
        variable: v.variable,
        unit: units[v.slot],
        key: [v.slot, m.method, m.gap_steps, season].join('-'),
        label: (labels[m.method] ?? m.method) + (m.rain ? ' · ' + months : ''),
      };
    }),
  );
  if (!rows.length) return null;
  const rainRows = rows.flatMap(({ key, label, gap_steps, rain }) =>
    rain ? [{ key, label, gap_steps, ...rain }] : [],
  );
  const metric = (n: number | null) => (n == null ? '—' : Number(n.toPrecision(4)));
  return (
    <details className="mt-3">
      <summary>{en ? 'Methods and held-out validation' : '各方法补缺数与留出验证'}</summary>
      <div className="table-scroll">
        <table className="station-gap-table">
          <thead>
            <tr>
              {(en
                ? [
                    'Variable',
                    'Method',
                    'Gap (steps)',
                    preview ? 'Estimated fills' : 'Filled',
                    'Held out',
                    'RMSE',
                    'MAE',
                    'Bias',
                    'r',
                  ]
                : [
                    '变量',
                    '方法',
                    '缺口（步）',
                    preview ? '预计补缺数' : '补缺数',
                    '留出样本',
                    'RMSE',
                    'MAE',
                    '偏差',
                    '相关系数',
                  ]
              ).map((label) => (
                <th scope="col" key={label}>
                  {label}
                </th>
              ))}
            </tr>
          </thead>
          <tbody>
            {rows.map((m) => (
              <tr key={m.key}>
                <th scope="row">
                  {m.variable} ({m.unit})
                </th>
                <td>{m.label}</td>
                <td>{m.gap_steps}</td>
                <td>{m.filled}</td>
                <td>{m.validation}</td>
                <td>{metric(m.rmse)}</td>
                <td>{metric(m.mae)}</td>
                <td>{metric(m.bias)}</td>
                <td>{metric(m.correlation)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      {rainRows.length > 0 && (
        <div className="table-scroll">
          <table className="station-gap-table">
            <caption className="text-left">
              {en
                ? 'Held-out rainfall windows · A total of 0.1 mm or more counts as rain. A hit means both the station and the estimate show rain. Miss rate is misses divided by hits plus misses.'
                : '降水留出窗口 · 窗口累计量达到 0.1 mm 计为有雨。本站和估算均有雨计为命中。漏报率 = 漏报数 ÷（命中数 + 漏报数）。'}
            </caption>
            <thead>
              <tr>
                <th scope="col">{en ? 'Method' : '方法'}</th>
                <th scope="col">{en ? 'Gap (steps)' : '缺口（步）'}</th>
                <th scope="col">{en ? 'Complete windows' : '完整窗口数'}</th>
                <th scope="col">{en ? 'Hits / Misses / False alarms' : '命中 / 漏报 / 误报'}</th>
                <th scope="col">{en ? 'Miss rate on wet windows' : '本站有雨时漏报率'}</th>
                <th scope="col">{en ? 'Hit MAE (mm)' : '命中 MAE（mm）'}</th>
                <th scope="col">{en ? 'Observed wet MAE (mm)' : '本站有雨 MAE（mm）'}</th>
                <th scope="col">{en ? 'Overall MAE (mm)' : '总体 MAE（mm）'}</th>
                <th scope="col">{en ? 'Ranked' : '参与排名'}</th>
              </tr>
            </thead>
            <tbody>
              {rainRows.map((r) => (
                <tr key={r.key}>
                  <th scope="row">{r.label}</th>
                  <td>{r.gap_steps}</td>
                  <td>{r.windows}</td>
                  <td>
                    {r.hits} / {r.misses} / {r.false_alarms}
                  </td>
                  <td>
                    {r.hits + r.misses > 0
                      ? ((100 * r.misses) / (r.hits + r.misses)).toFixed(1) + '%'
                      : '—'}
                  </td>
                  <td>{metric(r.hit_mae_mm)}</td>
                  <td>{metric(r.wet_mae_mm ?? null)}</td>
                  <td>{metric(r.amount_mae_mm)}</td>
                  <td>{r.ranked ? (en ? 'Yes' : '是') : en ? 'No' : '否'}</td>
                </tr>
              ))}
            </tbody>
          </table>
          <p className="muted">
            {en
              ? 'Ranked by overall MAE of totals across common complete windows, then step RMSE. Prefer the highest-ranked method that covers the entire gap. On observed wet windows, including misses, uncorrected ERA5-Land and quantile mapping must match or improve on validated ratio correction.'
              : '按共同完整窗口的累计量总体 MAE 排名，并列时比较逐步 RMSE。优先使用能覆盖整段缺口且排名最高的方法。本站有雨的窗口包含漏报。ERA5-Land 原值与分位数映射在这些窗口的 MAE 不高于通过验证的乘性订正时，才可参与排名。'}
          </p>
          {rows.some((m) => m.rain && m.method === 'nearby_gauge') &&
            rows.some((m) => m.rain && m.method.startsWith('era5_land_')) && (
              <p className="muted">
                {en
                  ? 'If the gauge and ERA5-Land cannot both be ranked, the full-period check may use more windows. A new source replaces a ranked choice only if wet-window MAE falls without increasing misses, false alarms or absolute total bias.'
                  : '邻站与 ERA5-Land 无法同时参与全期排名时，程序会在样本允许时扩大验证。更换已入选的来源，要求本站有雨时的 MAE 降低，且漏报数、误报数和累计偏差绝对值均不增加。'}
              </p>
            )}
        </div>
      )}
      <p className="muted">
        {en
          ? 'Variables other than rain favor lower held-out RMSE. — means unavailable. Few samples increase uncertainty. Check extreme rainfall separately. NetCDF records method, sample count and confidence at each time step.'
          : '除降水外，优先采用留出验证 RMSE 较低的方法。— 表示指标不可用。样本少时不确定性较高，请另行核查极端降水。NetCDF 逐时步记录方法、样本数和置信度。'}
      </p>
    </details>
  );
}

export default function StationGapReport({
  report,
  path,
  en,
}: {
  report: GapReport;
  path?: string;
  en: boolean;
}) {
  const id = useId();
  const [preview, setPreview] = useState<{
    report: GapReport;
    path?: string;
    data?: Preview;
    error?: string;
    busy?: boolean;
  }>();
  const active = preview?.report === report && preview.path === path ? preview : undefined;
  const current = active?.data;
  const busy = active?.busy;
  const title = en ? 'Preview' : '查看';
  const limit = report.humidity_limit;
  const rain = report.variables.find((v) => v.slot === 4 && v.missing > 0);
  const rawSteps = rain?.methods?.reduce(
    (n, m) => n + (m.method === 'era5_land_raw' ? m.filled : 0),
    0,
  );
  const mm = rain?.filled_precip_mm;
  const amount = mm != null && mm > 0 && mm < 0.01 ? '<0.01' : mm?.toFixed(2);
  type Count = Exclude<
    keyof GapReport['variables'][number],
    'variable' | 'slot' | 'methods' | 'filled_precip_mm' | 'first_gap'
  >;
  const columns: [Count, string][] = [['missing', en ? 'Missing' : '缺值']];
  const optional = (key: Count, label: string) => {
    if (report.variables.some((v) => (v[key] ?? 0) > 0)) columns.push([key, label]);
  };
  optional('quality_rejected', en ? 'QC rejected' : '质控剔除');
  columns.push(['longest_gap', en ? 'Longest (steps)' : '最长（步）']);
  const hasDerived = report.variables.some((v) => v.derived > 0);
  if (hasDerived) columns.push(['derived', en ? 'Derived Qair' : '比湿推导']);
  const local = hasDerived ? (en ? 'Other local fills' : '其他本地补缺') : null;
  if (path) {
    optional('interpolated', local ?? (en ? 'Local' : '本地补缺'));
    optional('era5_corrected', en ? 'ERA5-Land corrected or dry' : 'ERA5-Land 订正或确认无雨');
    optional('nearby', en ? 'Nearby gauge' : '邻站雨量');
    optional('external', en ? 'External' : '外部');
  } else {
    columns.push(
      ['short_missing', local ?? (en ? 'Locally fillable' : '可本地补')],
      ['long_missing', en ? 'Need external data' : '需外部数据'],
    );
  }
  optional('upstream', en ? 'Previously filled' : '上游已填');
  if (path) columns.push(['unresolved', en ? 'Unresolved' : '未解决']);
  async function load(variable: string, focus?: number) {
    const previous = current?.variable === variable ? current : undefined;
    const pending = { report, path, busy: true, data: previous };
    setPreview(pending);
    try {
      const data = await invoke<Preview>('station_gap_preview', { path, variable, focus });
      setPreview((old) => (old === pending ? { report, path, data } : old));
      return data;
    } catch (e) {
      setPreview((old) =>
        old === pending ? { report, path, data: previous, error: String(e) } : old,
      );
      throw e;
    }
  }
  return (
    <>
      <div className="table-scroll">
        <table className="station-gap-table">
          <caption className="text-left">
            {en ? 'Gaps include QC rejections.' : '缺值数包含质控剔除。'}
          </caption>
          <thead>
            <tr>
              <th scope="col">{en ? 'Variable' : '变量'}</th>
              {columns.map(([key, label]) => (
                <th scope="col" key={key}>
                  {label}
                </th>
              ))}
              {path && <th scope="col">{en ? 'Chart' : '对比图'}</th>}
            </tr>
          </thead>
          <tbody>
            {report.variables.map((v) => (
              <tr key={v.slot}>
                <th scope="row">{v.variable}</th>
                {columns.map(([key]) => (
                  <td key={key}>{v[key] ?? 0}</td>
                ))}
                {path && (
                  <td>
                    <ActionButton
                      action={`prep-preview-${id}-${v.slot}`}
                      label={title + ' ' + v.variable}
                      aria-label={title + ' ' + v.variable}
                      disabled={busy}
                      run={() => load(v.variable, v.first_gap)}
                    >
                      {title}
                    </ActionButton>
                  </td>
                )}
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      {limit && (
        <Notice tone="warning">
          {humidityWarning(limit, en)}
          {path && (
            <ActionButton
              action={`prep-humidity-limit-${id}`}
              label={en ? 'View first exceedance' : '查看首次超限'}
              disabled={busy}
              run={() => load('Qair', limit.first_step)}
            />
          )}
        </Notice>
      )}
      {path && report.unresolved === 0 && rain && amount && (
        <Notice tone="warning">
          {en
            ? `Gap filling added an estimated ${amount} mm of precipitation across ${rain.missing} time step${rain.missing === 1 ? '' : 's'}. `
            : `本次在 ${rain.missing} 个时步累计补入 ${amount} mm 降水。`}
          {rain.nearby
            ? en
              ? `${rain.nearby} used a nearby gauge. Local showers can differ between sites. Check rainfall timing and totals against an independent record.`
              : `其中 ${rain.nearby} 个时步使用邻站订正。局地阵雨可能漏报或误报，请用独立记录核对降雨时段和累计量。`
            : en
              ? 'Storm totals can be too high or too low. Check a nearby gauge first.'
              : '补入量为估算值，强降水可能高估或低估，请优先对照邻站雨量。'}
          {!!rawSteps && (
            <p>
              {en
                ? `${rawSteps} time step${rawSteps === 1 ? '' : 's'} used uncorrected ERA5-Land with low confidence.`
                : `其中 ${rawSteps} 个时步使用了未经订正的 ERA5-Land 原值，均标为低置信度。`}
            </p>
          )}
        </Notice>
      )}
      <MethodReport report={report} en={en} preview={!path} />
      {busy && <p role="status">{en ? 'Reading preview…' : '正在读取预览…'}</p>}
      {path && active?.error && <Notice tone="error">{active.error}</Notice>}
      {path && current && (
        <>
          <p className="muted">
            {en
              ? 'Fill counts cover this run. The chart also includes retained fills from earlier runs.'
              : '补缺数量只统计本次处理。图中还会显示文件里保留的历史补值。'}
          </p>
          <GapWindow
            data={current}
            en={en}
            busy={busy}
            navigate={(focus) => load(current.variable, focus)}
          />
        </>
      )}
    </>
  );
}
