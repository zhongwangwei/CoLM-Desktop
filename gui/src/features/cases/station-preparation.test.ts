import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  canonicalNames,
  checkMapping,
  blocked,
  needsReview,
  scaleExamples,
  scaleGroups,
  invalidColumns,
  fallbackUnits,
  humidityChoices,
  shortGapMinutes,
  inspectStation,
  mapSlot,
  observationPairing,
  pairedOffset,
  prepareStations,
  ready,
  refreshHeights,
  reusableStations,
  slotPlan,
  sourceForm,
  type Source,
  type Result,
} from './station-preparation';
import { EMPTY_PREP_FORM } from './preparation-draft';

const zh = (s: string) => s;
const probe = {
  suggest_dst: '/generated',
  columns: [{ name: 'air', units: 'degC' }],
  slots: canonicalNames.map((name, i) => ({
    index: i + 1,
    optional: i === 4,
    column: i === 4 ? null : i === 0 ? 'air' : name,
    units: ['degC', 'kg/kg', 'Pa', 'mm/h', 'm/s', 'm/s', 'W/m2', 'W/m2'][i],
    wants: i === 0 ? 'K' : 'unit',
  })),
};
const source: Source = {
  nc: false,
  probe,
  names: canonicalNames,
  observations: [],
  path: '/staging/weather.csv',
};
const mapped = () => probe.slots.map((s) => mapSlot(source, s));
const f = {
  ...EMPTY_PREP_FORM,
  src: '/source.xlsx',
  dst: '/generated',
  time_column: 'time',
  site_mode: 'igbp',
  height_v: '10',
  height_t: '2',
  height_q: '2',
  utc_offset: '8',
  product: 'pair',
  download: 'yes',
};
function backend(fn: (name: string, args: Record<string, unknown>) => unknown) {
  Object.defineProperty(globalThis, 'window', {
    configurable: true,
    value: { __TAURI__: { core: { invoke: fn } } },
  });
}
test('only explicit external slots may fill a missing column, canonical names survive conversion', () => {
  const slots = mapped();
  slots[7] = mapSlot(source, slots[7], '');
  assert.throws(() => slotPlan(slots, zh), /LWdown/);
  slots[7].external = true;
  const plan = slotPlan(slots, zh);
  assert.deepEqual(plan.external_slots, [8]);
  assert.equal(plan.mapped.length, 6);
  assert.equal(plan.canonical.length, 7);
  assert.equal(plan.canonical[0].name, 'Tair');
  assert.equal(plan.canonical[0].units, 'K');
  assert.equal(plan.canonical.at(-1)?.name, 'LWdown');
  slots[1].name = 'air';
  assert.throws(() => slotPlan(slots, zh), /同一列/);
});
test('a new worksheet preserves only file layout and destination settings', () => {
  const defaults = { ...EMPTY_PREP_FORM, sitePath: '', rain_reference: '', download: 'no' };
  const layout = { header: '2', units: '3', encoding: 'auto', delimiter: 'auto' };
  const old = {
    ...f,
    ...layout,
    sheet: 'A',
    lat: '42',
    lon: '73',
    sitePath: '/sites.csv',
    step_seconds: '900',
    rain_reference: '/rain.csv',
    era5: '/era5.nc',
    rawdata: '/land',
  };
  const next = sourceForm(defaults, old, old.src, 'B');
  assert.deepEqual(next, {
    ...defaults,
    ...layout,
    src: old.src,
    sheet: 'B',
    dst: old.dst,
    site_mode: old.site_mode,
    rawdata: old.rawdata,
  });
});

test('rereading replaces detected heights, clears missing ones and preserves manual heights', () => {
  const slots = mapped();
  slots[5].height = 10;
  slots[0].height = 2;
  const first = refreshHeights(EMPTY_PREP_FORM, probe, slots, []);
  assert.equal(first.form.height_v, '10');
  assert.equal(first.form.height_t, '2');
  slots[5].height = 2;
  slots[0].height = null;
  slots[1].height = 4;
  const edited = { ...first.form, height_q: '4' };
  const second = refreshHeights(edited, probe, slots, ['height_q']);
  assert.equal(second.form.height_v, '2');
  assert.equal(second.form.height_t, '');
  slots[1].height = 8;
  const third = refreshHeights(second.form, probe, slots, second.manualHeights);
  assert.equal(third.form.height_q, '4');
  const file = refreshHeights(third.form, { ...probe, height_q: 3 }, slots, third.manualHeights);
  assert.equal(file.form.height_q, '3');
  assert.deepEqual(file.manualHeights, []);
  assert.equal(refreshHeights(EMPTY_PREP_FORM, probe, slots, ['height_q']).form.height_q, '8');
});

test('changing ERA5 only reuses completed stations unaffected by the auxiliary data', async () => {
  const published: string[] = [];
  const rows: Result[] = [];
  backend((name, args) => {
    if (name === 'convert_forcing_table')
      return ['A', 'B'].map((site) => ({
        site,
        safe_site: site,
        staged_path: site,
        timezone_source: 'manual_override',
      }));
    const report = (id: unknown) => ({
      missing: id === 'A' ? 1 : 0,
      unresolved: 0,
      needs_era5: false,
      variables: [],
    });
    if (name === 'probe_forcing_gaps') return report(args.src);
    if (name === 'publish_station') {
      published.push(String(args.id));
      return {
        met: args.id + '.nc',
        report: report(args.id),
        site: { readiness: 'self_contained' },
      };
    }
    throw Error(name);
  });
  const run = (era5: string, previous: Result[] = []) =>
    prepareStations(
      { ...f, era5 },
      source,
      mapped(),
      false,
      false,
      new Set(previous.map((r) => r.id)),
      (r) => rows.push(r),
      () => {},
      () => false,
      zh,
    );
  await run('/a.nc');
  assert.equal(ready(rows[0]), true);
  assert.equal(rows[0].donor, '/a.nc');
  assert.deepEqual(reusableStations(rows, '', true), [rows[1]]);
  const keep = reusableStations(rows, '/b.nc', true);
  assert.deepEqual(keep, [rows[1]]);
  await run('/b.nc', keep);
  assert.deepEqual(published, ['A', 'B', 'A']);
  assert.equal(rows[2].donor, '/b.nc');
  const checked = { id: 'C', report: { ...rows[0].report!, needs_era5: true } };
  assert.deepEqual(reusableStations([checked], '/b.nc', true), [checked]);
  const localOnly = { ...rows[0], donor: null };
  assert.deepEqual(reusableStations([localOnly], '/b.nc', true), []);
  assert.deepEqual(reusableStations([localOnly], '/b.nc', false), [localOnly]);
});

test('merged snow needs valid units and confirmation for interval amounts', () => {
  const data = {
    ...source,
    names: ['Rainf', 'Snowf'],
    probe: {
      ...probe,
      columns: [
        { name: 'Rainf', units: 'mm/h' },
        { name: 'Snowf', units: 'mm' },
      ],
    },
  };
  const rain = mapSlot(data, probe.slots[3], 'Rainf');
  assert.deepEqual(rain.review, ['interval']);
  assert.throws(() => slotPlan([rain], zh), /确认/);
  assert.deepEqual(slotPlan([{ ...rain, confirmed: true }], zh).mapped[0].also_add, ['Snowf']);
  for (const units of ['', 'K', null]) {
    if (units === null) data.probe.columns.pop();
    else data.probe.columns[1].units = units;
    const invalid = checkMapping(data, { ...rain, confirmed: true });
    assert.deepEqual(invalid.review, ['snow_unit']);
    assert.throws(() => slotPlan([invalid], zh), /Precip/);
    const alone = checkMapping(data, { ...invalid, also_add: [], confirmed: undefined });
    assert.deepEqual(slotPlan([alone], zh).mapped[0].also_add, []);
  }
});

test('plain text and NetCDF use the same snapshot for probing and generation', async () => {
  for (const src of ['/data/a.txt', '/data/a.nc']) {
    const snapshot = '/private' + src;
    backend((name, args) => {
      if (name === 'snapshot_station_source') {
        assert.equal(args.path, src);
        return snapshot;
      }
      assert.equal(args.path, snapshot);
      if (name === 'probe_forcing_table') {
        assert.equal(args.preview, true);
        return { ...probe, site_error: 'duplicate timestamp', sites: [] };
      }
      if (name === 'probe_observation_table') assert.equal(args.columnsOnly, true);
      return name === 'probe_forcing' ? probe : { variables: [] };
    });
    const data = await inspectStation(
      {
        ...f,
        src,
        sheet: '',
        header: '',
        units: '',
        sitePath: '',
        delimiter: 'auto',
        encoding: 'auto',
      },
      [],
      () => assert.fail(),
      zh,
    );
    assert.equal(data.path, snapshot);
    if (!data.nc) assert.equal(data.probe.site_error, 'duplicate timestamp');
  }
});
test('saved station humidity can be selected without overwriting existing observations', () => {
  const columns = [
    { name: 'aux_RH', units: '%' },
    { name: 'RH', units: '%' },
    { name: 'VPD', units: 'kPa' },
  ];
  const data = {
    ...source,
    nc: true,
    names: columns.map((c) => c.name),
    probe: { ...probe, columns },
  };
  assert.deepEqual(fallbackUnits(data, 'aux_RH'), ['%']);
  assert.deepEqual(fallbackUnits(data, 'RH'), []);
  assert.deepEqual(fallbackUnits(data, 'VPD'), ['kPa']);
});
test('Excel selects its suggested sheet first and probes the normalized file for both uses', async () => {
  const calls: string[] = [];
  backend((name, args) => {
    calls.push(name);
    if (name === 'prepare_station_table') {
      if (args.sheet === '__list__') return { sheets: ['说明', '气象'], sheet: '气象' };
      assert.equal(args.sheet, '气象');
      assert.equal(args.headerRow, 2);
      return { path: source.path };
    }
    assert.equal(args.path, source.path);
    return name === 'probe_forcing_table' ? { ...probe } : { variables: [] };
  });
  const s = await inspectStation(
    { ...f, header: '2', sitePath: '', sheet: '' },
    [],
    (sheets, name) => assert.equal(name, sheets[1]),
    zh,
  );
  assert.equal(s.path, source.path);
  assert.deepEqual(calls, [
    'prepare_station_table',
    'prepare_station_table',
    'probe_forcing_table',
    'probe_observation_table',
  ]);
});
test('check never downloads or publishes, retry only processes the failed station and never shifts UTC twice', async () => {
  const published: string[] = [],
    downloads: string[] = [];
  const rows: Result[] = [];
  const run = (check: boolean, skip: string[] = []) =>
    prepareStations(
      f,
      source,
      mapped(),
      false,
      check,
      new Set(skip),
      (r) => rows.push(r),
      () => {},
      () => false,
      zh,
    );
  backend((name, args) => {
    const opt = args.options as Record<string, unknown>;
    if (name === 'convert_forcing_table') {
      assert.equal(opt.utc_offset, 8);
      assert.equal(args.humidityFallback, null);
      return ['A', 'B'].map((site) => ({
        site,
        safe_site: site,
        staged_path: site,
        timezone_source: 'manual_override',
        timezone_offset_hours: 8,
        latitude: 10,
        longitude: 15,
      }));
    }
    if (name === 'probe_forcing_gaps') {
      assert.equal(opt.utc_offset, null);
      return {
        latitude: 10,
        longitude: 15,
        needs_era5: args.src === 'A',
        start_date: '20240101',
        end_date: '20240102',
      };
    }
    if (name === 'download_era5land') {
      downloads.push(String(args.start));
      return '/donor';
    }
    if (name === 'publish_station') {
      published.push(String(args.id));
      if (args.id === 'A') throw Error('donor unavailable');
      assert.equal((opt.gap as Record<string, unknown>).era5, null);
      assert.equal(opt.original_path, f.src);
      return { met: 'B.nc', report: { unresolved: 0 }, site: { readiness: 'blocked' } };
    }
    throw Error(name);
  });
  await run(true);
  assert.deepEqual([published, downloads], [[], []]);
  rows.length = 0;
  await run(false);
  assert.equal(rows.length, 2);
  assert.match(rows[0].error!, /donor unavailable/);
  assert.equal(rows[1].met, 'B.nc');
  assert.equal(ready(rows[1]), false);
  rows[1].site!.readiness = 'self_contained';
  assert.equal(ready(rows[1]), true);
  await run(false, ['B']);
  assert.deepEqual(published, ['A', 'B', 'A']);
  assert.equal(downloads.length, 2);
});

test('a shared inferred station offset also converts paired observations, ambiguous offsets block them', () => {
  const row = (offset: number): Result => ({
    id: 'A',
    met: '/out.nc',
    input: {
      site: 'A',
      safe_site: 'A',
      staged_path: 'tmp',
      latitude: 30,
      longitude: 115,
      landtype: null,
      rows: 4,
      inserted_steps: 0,
      timezone_source: 'longitude_inferred_offset',
      timezone_offset_hours: offset,
    },
  });
  assert.equal(pairedOffset([], zh), null);
  assert.equal(pairedOffset([row(8), row(8)], zh), 8);
  assert.throws(() => pairedOffset([row(8), row(7)], zh), /偏移列/);
  assert.throws(() => pairedOffset([{ ...row(8), met: undefined }], zh), /偏移列/);
});

test('paired observations wait for declined or failed stations even with a manual offset', () => {
  const input = {
    site: 'CN-ABC',
    safe_site: 'CN-ABC',
    staged_path: 'tmp',
    latitude: 30,
    longitude: 115,
    landtype: null,
    rows: 4,
    inserted_steps: 0,
  };
  const ok = { id: input.site, input, met: '/CN-ABC_Met.nc' };
  const form = { ...f, site_column: '', utc_offset_column: '', utc_offset: '0' };
  assert.throws(() => observationPairing(form, [], zh), /未导出/);
  assert.throws(
    () =>
      observationPairing(
        { ...form, site_column: 'site' },
        [ok, { id: 'B', error: '保留了已有文件' }],
        zh,
      ),
    /未导出/,
  );
  assert.deepEqual(observationPairing(form, [ok], zh), {
    flux_gapfill: false,
    site_name: 'CN-ABC',
    utc_offset: 0,
    utc_offset_column: '',
  });
  assert.deepEqual(
    observationPairing(
      { ...form, product: 'obs', flux_gapfill: 'yes', utc_offset_column: 'zone' },
      [],
      zh,
    ),
    {
      flux_gapfill: true,
      site_name: null,
      utc_offset: 0,
      utc_offset_column: 'zone',
    },
  );
  const utc = {
    ...ok,
    input: { ...input, timezone_source: 'solar_noon_confirmed_utc', timezone_offset_hours: 0 },
  };
  const local = {
    ...ok,
    input: { ...input, timezone_source: 'longitude_inferred_offset', timezone_offset_hours: 8 },
  };
  assert.equal(pairedOffset([utc], zh), 0);
  assert.throws(() => pairedOffset([local, utc], zh), /偏移列/);
});

test('NetCDF diagnosis uses the private stage and keeps incomplete data out of final products', async () => {
  const nc = {
    ...source,
    nc: true,
    path: '/raw/A.nc',
    probe: { ...probe, step_uniform: true, step_seconds: 1800, steps: 3 },
  };
  const rows: Result[] = [];
  const calls: string[] = [];
  backend((name, args) => {
    calls.push(name);
    if (name === 'stage_station_forcing') {
      assert.equal(args.src, nc.path);
      assert.equal(args.dst, undefined);
      return '/private/working.nc';
    }
    if (name === 'probe_forcing_gaps') {
      assert.equal(args.src, '/private/working.nc');
      return { missing: 1, unresolved: 0 };
    }
    throw Error(name);
  });
  await prepareStations(
    { ...f, id: 'A', src: nc.path },
    nc,
    mapped(),
    false,
    true,
    new Set(),
    (r) => rows.push(r),
    () => {},
    () => false,
    zh,
  );
  assert.deepEqual(calls, ['stage_station_forcing', 'probe_forcing_gaps']);
  assert.equal(rows[0].report?.missing, 1);
});

test('short rain gaps check a selected cache in either mode without downloading', async () => {
  let sites = ['A'];
  let slot = 4;
  const requests: unknown[] = [];
  backend((name, args) => {
    if (name === 'convert_forcing_table')
      return sites.map((site) => ({
        site,
        safe_site: site,
        staged_path: site,
        timezone_source: 'manual_override',
      }));
    if (name === 'probe_forcing_gaps') {
      requests.push(structuredClone(args.options));
      return { missing: 3, needs_era5: false, variables: [{ slot, missing: 3 }] };
    }
    if (name === 'publish_station') {
      requests.push((args.options as { gap: unknown }).gap);
      return { met: 'A.nc' };
    }
    throw Error(name);
  });
  const run = (options: Record<string, string>, slots = mapped()) =>
    prepareStations(
      { ...f, ...options },
      source,
      slots,
      false,
      false,
      new Set(),
      (r) => assert.equal(r.error, undefined),
      () => {},
      () => false,
      zh,
    );
  const local = { era5: '/local.nc', rain_reference: ' /gauge.nc ' };
  await run(local);
  await run({ ...local, adaptive: 'no' });
  slot = 1;
  await run({ ...local, adaptive: 'no' });
  await run({});
  assert.deepEqual(
    requests.map((r) => {
      const { adaptive, rain_reference, era5 } = r as Record<string, unknown>;
      return [adaptive, rain_reference, era5];
    }),
    [
      [true, '/gauge.nc', null],
      [true, '/gauge.nc', '/local.nc'],
      [false, null, null],
      [false, null, '/local.nc'],
      [false, null, null],
      [false, null, null],
      [true, null, null],
      [true, null, null],
    ],
  );
  const slots = mapped();
  slots[3].external = true;
  await assert.rejects(run(local, slots), /邻站雨量/);
  sites = ['A', 'B'];
  await assert.rejects(run(local), /邻站雨量/);
  assert.equal(requests.length, 8);
});

test('remapping restores the original recommendation, requires a fresh review and blocks conflicting scales', () => {
  const data: Source = {
    ...source,
    probe: {
      ...probe,
      columns: [
        { name: 'TA', units: null, count: 1, median: 287.5, samples: [287.5] },
        { name: 'wrong', units: 'degC', count: 1, median: 287.5 },
        { name: 'unknown', units: null, count: 1, median: 287.5 },
        { name: 'barometer', units: null, count: 1, median: 750 },
      ],
      slots: [
        {
          ...probe.slots[0],
          column: 'TA',
          units: 'K',
          review: ['unit_range'],
          units_inferred: true,
        },
      ],
    },
  };
  const ta = mapSlot(data, data.probe.slots[0]);
  assert.throws(() => slotPlan([ta], zh), /确认.*Tair/);
  ta.confirmed = true;
  assert.equal(slotPlan([ta], zh).mapped[0].units, 'K');
  const wrong = mapSlot(data, ta, 'wrong');
  assert.ok(wrong.review?.includes('scale'));
  assert.throws(() => slotPlan([{ ...wrong, confirmed: true }], zh), /来源和单位/);
  const fresh = mapSlot(data, wrong, 'TA');
  assert.equal(fresh.units, 'K');
  assert.throws(() => slotPlan([fresh], zh), /确认.*Tair/);
  assert.equal(mapSlot(data, ta, 'unknown').units, 'K');
  assert.ok(mapSlot(data, probe.slots[2], 'barometer').review?.includes('pressure_scale'));
});

test('ambiguous humidity and interval totals stay gated until reviewed and Qair is always specific', () => {
  const data: Source = {
    ...source,
    probe: {
      ...probe,
      columns: [
        { name: 'Humidity', units: '%', median: 75 },
        { name: 'Qair', units: 'kg/kg', median: 10 },
        { name: 'Rain', units: 'mm', median: 0 },
      ],
      slots: [
        { ...probe.slots[1], column: 'Humidity', units: '%', wants: 'kg/kg', review: ['humidity'] },
      ],
    },
  };
  const rh = mapSlot(data, data.probe.slots[0]);
  assert.equal(rh.humidity, 'relative');
  assert.throws(() => slotPlan([rh], zh), /Qair/);
  assert.equal(slotPlan([{ ...rh, confirmed: true }], zh).canonical[0].units, 'kg/kg');
  assert.ok(mapSlot(data, rh, 'Qair').review?.includes('scale'));
  const rain = mapSlot(data, probe.slots[3], 'Rain');
  assert.throws(() => slotPlan([rain], zh), /确认.*Precip/);
});

test('optional RH fallback uses a separate channel for table and NetCDF, never a Qair sum', async () => {
  for (const nc of [false, true]) {
    const data: Source = {
      ...source,
      nc,
      probe: {
        ...probe,
        step_uniform: true,
        step_seconds: 1800,
        steps: 3,
        columns: [
          ...probe.columns,
          { name: 'RH', units: '%', median: 80 },
          { name: 'H', units: '1', median: 0.7 },
        ],
      },
    };
    const slots = mapped();
    assert.equal(slotPlan(slots, zh).humidityFallback, null);
    const q = slots[1];
    for (const [name, units] of [
      ['RH', 'kg/kg'],
      ['RH', 'fraction'],
      ['absent', '%'],
      ['RH', ''],
    ]) {
      const invalid = checkMapping(data, { ...q, fallback: { name, units } });
      assert.throws(() => slotPlan([invalid], zh), /来源和单位/);
    }
    if (nc) assert.deepEqual(fallbackUnits(data, 'H'), ['fraction']);
    const aux = checkMapping(data, { ...q, fallback: { name: 'RH', units: '%' } });
    slots[1] = aux;
    assert.deepEqual(slotPlan(slots, zh).mapped[1].also_add, []);
    assert.equal(mapSlot(data, aux, 'RH').fallback, undefined);
    const calls: string[] = [];
    backend((name, args) => {
      if (name === (nc ? 'stage_station_forcing' : 'convert_forcing_table')) {
        assert.deepEqual(args.humidityFallback, ['RH', '%']);
        calls.push(name);
        return nc
          ? '/private/working.nc'
          : [{ site: 'A', safe_site: 'A', staged_path: '/private/working.nc' }];
      }
      if (name === 'probe_forcing_gaps') return { missing: 1, unresolved: 0 };
      throw Error(name);
    });
    await prepareStations(
      { ...f, id: 'A' },
      data,
      slots,
      false,
      true,
      new Set(),
      () => {},
      () => {},
      () => false,
      zh,
    );
    assert.equal(calls.length, 1);
  }
});

test('late scale conflicts follow the selected column and unit without rewriting the source', () => {
  for (const [index, units, median, min, hint] of [
    [1, 'K', 287.5, 14.35, 'degC'],
    [3, 'Pa', 101325, 1013.25, 'hPa'],
    [3, 'hPa', 1013.25, 101.325, 'kPa'],
  ] as const) {
    const col = { name: 'sensor', units, median, min, max: median, min_row: 8193, max_row: 1 };
    const data = { ...source, probe: { ...probe, columns: [col] } };
    const s = mapSlot(data, probe.slots[index - 1], col.name);
    assert.equal(s.units, units);
    assert.equal(needsReview(s), true);
    assert.deepEqual(scaleExamples(s, col), [{ value: min, row: 8193, hint }]);
    const changed = checkMapping(data, { ...s, units: hint });
    assert.ok(blocked(changed));
    assert.equal(scaleExamples(changed, col)[0].row, 1);
    assert.ok(!needsReview(mapSlot(data, s, '')));
  }
  const col = {
    name: 'Qair',
    units: 'kg/kg',
    median: 0.008,
    min: 0.002,
    max: 8,
    min_row: 1,
    max_row: 5000,
  };
  const data = { ...source, probe: { ...probe, columns: [col] } };
  const q = mapSlot(data, probe.slots[1]);
  assert.ok(needsReview(q));
  assert.deepEqual(scaleExamples(q, col), [{ value: 8, row: 5000, hint: '' }]);
});

test('invalid text blocks only selected inputs including optional humidity and snow', () => {
  const columns = [
    { name: 'air', units: 'degC', invalid: 1, first_invalid: 5100 },
    { name: 'Qair', units: 'kg/kg', missing: 8 },
    { name: 'RH', units: '%', invalid: 2, first_invalid: 7 },
    { name: 'Rainf', units: 'mm/h' },
    { name: 'Snowf', units: 'mm/h', invalid: 1, first_invalid: 4 },
  ];
  const data = { ...source, names: columns.map((c) => c.name), probe: { ...probe, columns } };
  const air = mapSlot(data, probe.slots[0]);
  assert.throws(() => slotPlan([{ ...air, confirmed: true }], zh), /Tair/);
  assert.deepEqual(invalidColumns(data, air), [columns[0]]);
  const q = mapSlot(data, probe.slots[1]);
  assert.ok(!blocked(q));
  const aux = checkMapping(data, { ...q, fallback: { name: 'RH', units: '%' } });
  assert.ok(blocked(aux));
  assert.deepEqual(invalidColumns(data, aux), [columns[2]]);
  assert.ok(!blocked(checkMapping(data, { ...aux, fallback: undefined })));
  const rain = mapSlot(data, probe.slots[3], 'Rainf');
  assert.ok(blocked(rain));
  assert.deepEqual(invalidColumns(data, rain), [columns[4]]);
  assert.ok(!blocked(checkMapping(data, { ...rain, also_add: [] })));
});

test('mixed magnitudes follow the selected physical variable and require review even when extremes pass', () => {
  const scale_groups = [
    { slot: 2, unit: 'g/kg', count: 5000, row: 1, value: 8 },
    { slot: 2, unit: 'kg/kg', count: 24, row: 5001, value: 0.008 },
    { slot: 3, unit: 'kPa', count: 2, row: 5025, value: 88 },
    { slot: 3, unit: 'Pa', count: 2, row: 5027, value: 88000 },
  ];
  const col = {
    name: 'sensor',
    units: 'g/kg',
    median: 8,
    min: 0.008,
    max: 9,
    min_row: 5001,
    max_row: 2,
    scale_groups,
  };
  const data = { ...source, probe: { ...probe, columns: [col] } };
  const q = mapSlot(data, probe.slots[1], 'sensor');
  assert.deepEqual(scaleExamples(q, col), []);
  assert.deepEqual(scaleGroups(q, col), scale_groups.slice(0, 2));
  assert.ok(needsReview(q));
  assert.throws(() => slotPlan([q], zh), /核对/);
  assert.equal(slotPlan([{ ...q, confirmed: true }], zh).mapped[0].units, 'g/kg');
  for (const units of ['%', 'hPa']) {
    const switched = checkMapping(data, { ...q, units });
    assert.deepEqual(scaleGroups(switched, col), []);
    assert.ok(!switched.review?.includes('mixed_scale'));
  }
  assert.deepEqual(scaleGroups({ ...q, index: 3 }, col), scale_groups.slice(2));
  assert.ok(!mapSlot(data, q, '').review?.includes('mixed_scale'));
});

test('a VPD scale conflict blocks both a primary and a fallback humidity source', () => {
  const data = {
    ...source,
    probe: {
      ...probe,
      columns: [
        { name: 'VPD', units: 'kPa', median: 1100 },
        { name: 'Qair', units: 'kg/kg', median: 0.007 },
      ],
    },
  };
  const vpd = mapSlot(data, probe.slots[1], 'VPD');
  assert.ok(blocked(vpd));
  assert.ok(!blocked(checkMapping(data, { ...vpd, units: 'Pa' })));
  const q = mapSlot(data, probe.slots[1]);
  assert.ok(blocked(checkMapping(data, { ...q, fallback: { name: 'VPD', units: 'kPa' } })));
  assert.ok(!blocked(checkMapping(data, { ...q, fallback: { name: 'VPD', units: 'Pa' } })));
});

test('ambiguous clock headers retry through the adapter before manual mapping', async () => {
  backend((name, args) => {
    if (name === 'snapshot_station_source') return '/snapshot.csv';
    if (name === 'probe_forcing_table') {
      if (args.path === '/snapshot.csv') throw Error('duplicate column "time"');
      return { ...probe, columns: [{ name: 'time_UTC' }, { name: 'time_BJT' }] };
    }
    if (name === 'prepare_station_table') {
      assert.equal(args.path, '/snapshot.csv');
      return { path: '/normalized.csv' };
    }
    if (name === 'probe_observation_table') return { variables: [] };
    throw Error(name);
  });
  const data = await inspectStation(
    {
      ...f,
      src: '/source.csv',
      sheet: '',
      header: '',
      units: '',
      sitePath: '',
      delimiter: 'auto',
      encoding: 'auto',
    },
    [],
    () => {},
    zh,
  );
  assert.equal(data.path, '/normalized.csv');
  assert.deepEqual(data.names, ['time_UTC', 'time_BJT']);
});

test('a conflicting secondary column remains visible and can be cleared', () => {
  const options = humidityChoices([], 'RH', zh);
  assert.deepEqual(
    options.map((c) => c.value),
    ['', 'RH'],
  );
  assert.match(options[1].label, /不可用/);
  assert.deepEqual(
    humidityChoices([{ name: 'RH', units: '%' }], 'RH', zh).map((c) => c.label),
    ['不使用辅助列', 'RH [%]'],
  );
});

test('only valid gap settings generate a duration hint', () => {
  for (const invalid of ['', ' ', 'abc', '-1', '2.5', 'Infinity', '1000001'])
    assert.equal(shortGapMinutes(invalid, 1800), undefined);
  for (const step of [-1, 0, NaN, Infinity]) assert.equal(shortGapMinutes('2', step), undefined);
  assert.equal(shortGapMinutes('0', 1800), 0);
  assert.equal(shortGapMinutes('2', 1800), 60);
});
