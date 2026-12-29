import test from 'node:test';
import assert from 'node:assert/strict';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';

Object.defineProperty(globalThis, 'localStorage', {
  configurable: true,
  value: { getItem: () => null },
});
const { default: StationGapReport, GapWindow } = await import('./StationGapReport');

test('preview distinguishes valid zero, filled, corrected, external, derived and unresolved values', () => {
  const html = renderToStaticMarkup(
    createElement(GapWindow, {
      en: false,
      data: {
        steps: 8,
        start: 0,
        units: 'K',
        variable: 'Tair',
        time_units: 'seconds since 1970-01-01 00:00:00',
        times: [0, 60, 120, 180, 240, 300, 360, 420],
        values: [0, 1, 2, 3, 4, 5, 6, -9999],
        qc: [0, 1, 2, 3, 4, 5, 6, 9],
      },
    }),
  );
  assert.match(html, /<td>0<\/td><td>0<\/td><td>输入有效值/);
  for (const [i, reason] of [
    '本站补缺',
    'ERA5-Land 订正',
    '外部驱动',
    '推导',
    '上游已填',
    '邻站雨量',
  ].entries()) {
    assert.ok(html.includes('<td>—</td><td>' + (i + 1) + '</td><td>' + reason));
  }
  assert.match(html, /1970-01-01 00:05:00/);
  assert.doesNotMatch(html, /-9999|NaN/);
});

test('diagnosis only shows estimated repairs, final path enables chart', () => {
  const report = {
    timezone_offset_hours: 0,
    timezone_source: 'file',
    timezone_confidence: 'high',
    timezone_conflict: false,
    solar_noon_hour: null,
    solar_noon_std_hours: null,
    latitude: 10,
    longitude: 20,
    start_date: '2024-01-01',
    end_date: '2024-01-02',
    missing: 1,
    unresolved: 0,
    needs_era5: false,
    variables: [
      {
        variable: 'Tair',
        slot: 1,
        missing: 1,
        quality_rejected: 0,
        short_missing: 1,
        long_missing: 0,
        longest_gap: 1,
        interpolated: 1,
        era5_corrected: 0,
        external: 0,
        derived: 0,
        upstream: 0,
        unresolved: 0,
      },
    ],
  };
  const render = (path?: string) =>
    renderToStaticMarkup(createElement(StationGapReport, { report, path, en: true }));
  assert.match(render(), /Locally fillable/);
  assert.doesNotMatch(render(), /saturation/);
  const complete = {
    ...report,
    missing: 0,
    variables: [],
    humidity_limit: {
      count: 2,
      first_step: 232,
      first_utc: Date.UTC(2008, 6, 5, 12) / 1000,
      qair: 0.01585973,
      saturation: 0.01578483,
    },
  };
  const warning = (en: boolean, path?: string) =>
    renderToStaticMarkup(createElement(StationGapReport, { report: complete, path, en }));
  assert.match(
    warning(false),
    /2 个时步.*第 233 步.*2008-07-05 12:00:00 UTC.*15\.8597 g\/kg.*15\.7848 g\/kg/,
  );
  assert.match(warning(false, 'station.nc'), /保留原值.*CoLM.*饱和.*气温、气压和湿度/);
  assert.doesNotMatch(warning(false), /查看首次超限/);
  assert.match(warning(false, 'station.nc'), /查看首次超限/);
  assert.match(warning(true), /2 time steps.*step 233.*2008-07-05 12:00:00 UTC/);
  assert.match(warning(true, 'station.nc'), /CoLM.*saturation.*temperature, pressure and humidity/);
  complete.humidity_limit = { ...complete.humidity_limit, count: 1, qair: 0.015784831 };
  assert.match(warning(true), /1 time step\. .*15\.784831 g\/kg.*15\.78483 g\/kg/);
  const humidity = {
    ...report.variables[0],
    variable: 'Qair',
    slot: 2,
    derived: 2,
    missing: 2,
    short_missing: 0,
  };
  const zh = renderToStaticMarkup(
    createElement(StationGapReport, {
      report: { ...report, missing: 2, variables: [humidity] },
      en: false,
    }),
  );
  assert.match(zh, /比湿推导.*其他本地补缺.*需外部数据/);
  assert.match(zh, /Qair<\/th><td>2<\/td><td>1<\/td><td>2<\/td><td>0<\/td><td>0<\/td>/);
  assert.doesNotMatch(render(), /Preview Tair/);
  assert.match(render('station.nc'), /Preview Tair/);
  assert.doesNotMatch(render('station.nc'), /held-out validation/);
  const methods = [
    {
      method: 'mdv',
      gap_steps: 3,
      filled: 1,
      validation: 16,
      rmse: 0,
      mae: 0,
      bias: 0,
      correlation: null,
    },
    {
      method: 'era5_land_regression',
      gap_steps: 3,
      filled: 0,
      validation: 0,
      rmse: null,
      mae: null,
      bias: null,
      correlation: null,
    },
  ];
  const html = renderToStaticMarkup(
    createElement(StationGapReport, {
      report: { ...report, variables: [{ ...report.variables[0], methods }] },
      path: 'station.nc',
      en: true,
    }),
  );
  assert.match(html, /Mean diurnal variation<\/td><td>3<\/td><td>1<\/td><td>16<\/td><td>0<\/td>/);
  assert.match(html, /ERA5-Land regression<\/td><td>3<\/td><td>0<\/td><td>0<\/td><td>—<\/td>/);

  const rain = (filled_precip_mm?: number, path?: string, en = false, nearby = 0) =>
    renderToStaticMarkup(
      createElement(StationGapReport, {
        report: {
          ...report,
          missing: 7,
          variables: [
            report.variables[0],
            {
              ...report.variables[0],
              variable: 'Precip',
              slot: 4,
              missing: 6,
              filled_precip_mm,
              nearby,
            },
          ],
        },
        path,
        en,
      }),
    );
  assert.doesNotMatch(rain(5.51), /累计补入/);
  assert.doesNotMatch(rain(undefined, 'station.nc'), /累计补入/);
  assert.match(rain(5.51051, 'station.nc'), /6 个时步累计补入 5\.51 mm.*强降水.*邻站/);
  assert.match(rain(0, 'station.nc'), /累计补入 0\.00 mm/);
  assert.match(rain(0, 'station.nc', false, 4), /4 个时步使用邻站订正.*漏报或误报/);
  assert.doesNotMatch(rain(0, 'station.nc', false, 4), /优先对照邻站/);
  assert.match(rain(2, 'station.nc', true, 6), /6 used a nearby gauge.*independent record/);
  assert.match(rain(0.0001, 'station.nc', true), /&lt;0\.01 mm.*6 time steps.*nearby gauge/);
  assert.doesNotMatch(rain(0, 'station.nc'), /降水留出窗口|使用了未经订正/);

  const validatedRain = (filled: number, en = false, path?: string, misses = 2, gauge = false) => {
    const validation = {
      windows: 12,
      hits: 4,
      misses,
      false_alarms: 1,
      amount_mae_mm: 0.62,
      hit_mae_mm: 1.5,
      wet_mae_mm: 1.75,
      ranked: true,
    };
    const precip = {
      ...report.variables[0],
      variable: 'Precip',
      slot: 4,
      missing: 6,
      filled_precip_mm: 3.25,
      methods: [
        ...(gauge ? [{ ...methods[0], method: 'nearby_gauge', rain: validation }] : []),
        ...['DJF', 'JJA'].map((season, i) => ({
          ...methods[0],
          method: 'era5_land_raw',
          filled: i ? Math.max(0, filled - 1) : Math.min(1, filled),
          rain: { ...validation, season },
        })),
        {
          ...methods[1],
          method: 'era5_land_wet_quantile',
          rain: { ...validation, hits: 0, hit_mae_mm: null, ranked: false },
        },
      ],
    };
    return renderToStaticMarkup(
      createElement(StationGapReport, { report: { ...report, variables: [precip] }, path, en }),
    );
  };
  const used = validatedRain(2, false, 'station.nc');
  assert.doesNotMatch(used, /扩大验证/);
  assert.match(validatedRain(2, false, 'station.nc', 2, true), /扩大验证.*漏报.*误报.*累计偏差/);
  assert.match(
    validatedRain(2, true, 'station.nc', 2, true),
    /more windows.*misses.*false alarms.*bias/,
  );
  for (const months of ['12–2 月', '6–8 月', '全期']) assert.equal(used.split(months).length, 3);
  assert.match(used, /其中 2 个时步使用了未经订正的 ERA5-Land 原值.*低置信度/);
  assert.match(used, /降水留出窗口.*0\.1 mm.*命中.*漏报.*误报/);
  assert.match(used, /本站有雨时漏报率/);
  assert.match(used, /33\.3%/);
  assert.match(used, /100\.0%/);
  const dryOnly = validatedRain(1, false, 'station.nc', 0);
  assert.match(dryOnly, /0 \/ 0 \/ 1<\/td><td>—<\/td>/);
  assert.doesNotMatch(dryOnly, /NaN|Infinity/);
  assert.match(
    used,
    /ERA5-Land 原值.*12<\/td><td>4 \/ 2 \/ 1<\/td><td>33\.3%<\/td><td>1\.5<\/td><td>1\.75<\/td><td>0\.62<\/td><td>是/,
  );
  assert.match(
    used,
    /0 \/ 2 \/ 1<\/td><td>100\.0%<\/td><td>—<\/td><td>1\.75<\/td><td>0\.62<\/td><td>否/,
  );
  assert.doesNotMatch(validatedRain(0, false, 'station.nc'), /使用了未经订正/);
  assert.doesNotMatch(validatedRain(2), /使用了未经订正/);
  const english = validatedRain(1, true, 'station.nc');
  assert.match(english, /Dec–Feb.*Jun–Aug.*Full period/);
  assert.match(english, /1 time step used uncorrected ERA5-Land.*low confidence/);
  assert.match(english, /Miss rate on wet windows/);
  assert.match(english, /Held-out rainfall windows.*Hits.*Misses.*False alarms.*Overall MAE/);
});

test('selected segment shows absolute steps, source, method, confidence and window controls', () => {
  const data = {
    variable: 'Precip',
    units: 'mm',
    time_units: 'h',
    steps: 1050,
    start: 40,
    times: [40, 41, 42, 43],
    values: [1, 2, 3, 4],
    qc: [3, 3, 3, 3],
    method: [13, 13, 13, 13],
    confidence: [1, 1, 1, 1],
    focus: 42,
    gap_start: 12,
    gap_end: 500,
    prev_gap: 0,
    next_gap: null,
  };
  const render = (en: boolean) =>
    renderToStaticMarkup(
      createElement(GapWindow, {
        data,
        en,
        navigate: async () => {},
      }),
    );
  const html = render(false);
  assert.match(
    html,
    /选中第 13–500 步 · 42 h · 3 mm · 外部驱动 · ERA5-Land 原值（未订正） · 置信度低/,
  );
  assert.match(
    html,
    /<td>—<\/td><td>3<\/td><td>外部驱动<\/td><td>ERA5-Land 原值（未订正）<\/td><td>低<\/td>/,
  );
  assert.match(html, /<button(?![^>]*disabled)[^>]*>上一段</);
  assert.match(html, /<button[^>]*disabled[^>]*>下一段</);
  assert.match(html, /上一窗口.*下一窗口/);
  assert.match(render(true), /Selected steps 13–500.*Uncorrected ERA5-Land · Confidence Low/);
});

test('unresolved and complete windows have no invented data or methods', () => {
  const render = (gap: boolean) =>
    renderToStaticMarkup(
      createElement(GapWindow, {
        en: true,
        navigate: async () => {},
        data: {
          variable: 'Tair',
          units: 'K',
          steps: 1,
          start: 0,
          times: [0],
          time_units: 'h',
          values: [gap ? -9999 : 287.5],
          qc: [gap ? 9 : 0],
          focus: 0,
          gap_start: gap ? 0 : null,
          gap_end: gap ? 1 : null,
          prev_gap: null,
          next_gap: null,
          method: null,
          confidence: null,
        },
      }),
    );
  assert.match(render(true), /Unresolved/);
  assert.doesNotMatch(render(true), /-9999|NaN|Infinity|<svg|Confidence|Method|Next window/);
  assert.match(
    render(false),
    /Selected step 1.*No missing or filled steps.*<td>287.5<\/td><td>287.5<\/td>/,
  );
  assert.doesNotMatch(render(false), /segment|<button|Confidence|Method/);
});

test('joint dry confirmation is distinct from bias-corrected rainfall', () => {
  const html = renderToStaticMarkup(
    createElement(GapWindow, {
      en: false,
      data: {
        steps: 2,
        start: 0,
        variable: 'Precip',
        units: 'kg/m2/s',
        time_units: 'h',
        times: [0, 1],
        values: [0, 0.001],
        qc: [2, 2],
        method: [11, 5],
        confidence: [1, 1],
      },
    }),
  );
  assert.match(html, /<td>0<\/td><td>本站与 ERA5-Land<\/td><td>ERA5-Land 与本站共同支持无雨/);
  assert.match(html, /<td>0.001<\/td><td>ERA5-Land 订正<\/td><td>ERA5-Land 偏差订正/);
});

test('single-step caption rounds for readability while detail keeps the exact result', () => {
  const data = {
    steps: 8760,
    start: 120,
    focus: 120,
    gap_start: 120,
    gap_end: 121,
    variable: 'Tair',
    units: 'K',
    time_units: 'h',
    times: [120, 121],
    values: [274.88999938964844, 275],
    qc: [1, 0],
  };
  const render = (en: boolean) => renderToStaticMarkup(createElement(GapWindow, { en, data }));
  assert.match(render(false), /选中第 121 步 · 120 h · 274.89 K/);
  assert.match(render(true), /Selected step 121 · 120 h · 274.89 K/);
  assert.match(render(true), /<td>274.88999938964844<\/td>/);
});
