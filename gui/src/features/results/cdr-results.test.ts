import assert from 'node:assert/strict';
import test from 'node:test';
import {
  buildPhPathSegments,
  cdrRiskFlags,
  cdrRiverCardMeta,
  computePhChartScale,
  controlCloneParams,
  formatCdrLedgerMetrics,
  reduceCdrPairingState,
  resolveCdrPanelView,
  selectPhLayerSeries,
} from './CdrResultsPanel';
import {
  CDR_VARIABLE_LABELS,
  chartVariables,
  variableOption,
  variableTitle,
} from './variable-labels';
import type { CdrSummaryKpis, CdrSummarySeries } from '../cases/cdr-model';

const ALL_18_CDR_VARS = [
  'CDR_SOIL_PH_PW',
  'CDR_SOIL_PH_LAB',
  'CDR_SOIL_PCO2',
  'CDR_ROCK_MASS',
  'CDR_DISS_RATE',
  'CDR_SOIL_SIC',
  'CDR_SOIL_AMSI',
  'CDR_NET_SOIL_CO2',
  'CDR_LEACH_TA',
  'CDR_LEACH_DIC',
  'CDR_NOX_FLUX',
  'CDR_NH3_FRAC',
  'CDR_RIV_PH',
  'CDR_RIV_OMEGA_CAL',
  'CDR_RIV_DEGAS_CO2',
  'CDR_RIV_CACO3_PRECIP',
  'CDR_OCEAN_EXPORT_TA',
  'CDR_OCEAN_NET_CDR',
];

test('all 18 CDR_* variables register bilingual titles and chart ordering', () => {
  assert.equal(CDR_VARIABLE_LABELS.length, 18);
  for (const name of ALL_18_CDR_VARS) {
    const zh = variableTitle(name, false);
    const en = variableTitle(name, true);
    assert.notEqual(zh, name, `missing zh label for ${name}`);
    assert.notEqual(en, name, `missing en label for ${name}`);
    assert.match(
      variableOption({ name, kind: 'series', dimensions: [], units: '1' }, true),
      new RegExp(name),
    );
  }
  const ordered = chartVariables([
    { name: 'CDR_OCEAN_NET_CDR', kind: 'series', dimensions: [] },
    { name: 'f_zz_unknown', kind: 'series', dimensions: [] },
    { name: 'CDR_SOIL_PH_PW', kind: 'series', dimensions: [] },
  ]).map((v) => v.name);
  assert.deepEqual(ordered, ['CDR_SOIL_PH_PW', 'CDR_OCEAN_NET_CDR', 'f_zz_unknown']);
  assert.doesNotMatch(variableTitle('CDR_OCEAN_NET_CDR', false), /最终净负排放/);
  assert.match(variableTitle('CDR_OCEAN_NET_CDR', false), /含背景|扣对照/);
  assert.match(variableTitle('CDR_OCEAN_NET_CDR', true), /gross|Control/i);
});

test('CDR ledger formatting and environmental risk badges detect high Omega / NH3', () => {
  const kpis: CdrSummaryKpis = {
    applied_rock_t_ha: 50,
    dissolved_rock_t_ha: 12.5,
    dissolved_pct: 25.0,
    net_soil_co2_t_ha: 3.85,
    leach_ta_kmol_ha: 8.2,
    leach_dic_t_co2_ha: 3.6,
    river_degas_t_co2: 0.4,
    river_precip_t_co2: 0.15,
    ocean_net_cdr_t_co2: 3.3,
    capture_ratio_tco2_per_trock: 0.077,
    max_omega_calcite: 5.8,
    mean_nox_flux: 1.5e-7,
    mean_nh3_frac: 0.072,
    latest_ph_pw: 6.45,
    latest_ph_lab: 6.18,
  };

  const withRiver = formatCdrLedgerMetrics(kpis, true, true);
  assert.equal(withRiver.appliedRockText, '50.0 t/ha');
  assert.equal(withRiver.dissolvedPctText, '25.0%');
  assert.equal(withRiver.riverLossText, '0.55 t CO₂');
  assert.equal(withRiver.oceanNetCdrText, '3.30 t CO₂');
  assert.equal(withRiver.deltaPhText, '-0.27');

  const soilOnly = formatCdrLedgerMetrics(kpis, false, false);
  assert.equal(soilOnly.riverLossText, '仅土壤过程');
  assert.equal(soilOnly.oceanNetCdrText, '3.85 t CO₂/ha');

  const risky = cdrRiskFlags(kpis, true);
  assert.equal(risky.calciteRisk, true);
  assert.equal(risky.nh3Risk, true);
  assert.equal(cdrRiskFlags(kpis, false).calciteRisk, false);
});

test('selectPhLayerSeries switches between column summary and 10-layer depth profiles', () => {
  const series: CdrSummarySeries = {
    time: [100, 200],
    ph_pw: [6.0, 6.2],
    ph_lab: [5.8, 6.0],
    rock_mass_t_ha: [50, 48],
    net_soil_co2_rate: [0.1, 0.2],
    nox_flux: [0, 0],
    nh3_frac: [0.01, 0.01],
    ph_pw_layers: [
      [6.1, 6.35],
      [5.9, 5.95],
    ],
    ph_lab_layers: [
      [5.9, 6.1],
      [5.7, 5.75],
    ],
  };

  assert.deepEqual(selectPhLayerSeries(series, -1), {
    pw: [6.0, 6.2],
    lab: [5.8, 6.0],
  });
  assert.deepEqual(selectPhLayerSeries(series, 1), {
    pw: [5.9, 5.95],
    lab: [5.7, 5.75],
  });
});

test('buildPhPathSegments breaks SVG path at null gaps and emits circle markers for single points', () => {
  const single = buildPhPathSegments(
    [6.2],
    () => 120,
    (v) => 100 - v,
  );
  assert.equal(single.path, '');
  assert.deepEqual(single.singlePoints, [{ x: 120, y: 93.8 }]);

  const gapped = buildPhPathSegments(
    [6.0, 6.1, null, 6.4, null, 6.5, 6.6],
    (i) => i * 10,
    (v) => Math.round((7 - v) * 100) / 10,
  );
  assert.equal(gapped.path, 'M0.0,10.0 L10.0,9.0 M50.0,5.0 L60.0,4.0');
  assert.deepEqual(gapped.singlePoints, [{ x: 30, y: 6 }]);
});

test('resolveCdrPanelView suppresses stale run data and surfaces summary read errors', () => {
  const sampleKpis: CdrSummaryKpis = {
    applied_rock_t_ha: 40,
    dissolved_rock_t_ha: 5,
    dissolved_pct: 12.5,
    net_soil_co2_t_ha: 1.8,
    leach_ta_kmol_ha: 2.0,
    leach_dic_t_co2_ha: 1.1,
    river_degas_t_co2: 0,
    river_precip_t_co2: 0,
    ocean_net_cdr_t_co2: 0,
    capture_ratio_tco2_per_trock: 0.045,
    max_omega_calcite: 0,
    mean_nox_flux: 0,
    mean_nh3_frac: 0,
    latest_ph_pw: 6.2,
    latest_ph_lab: 6.0,
  };
  const sampleSeries: CdrSummarySeries = {
    time: [100],
    ph_pw: [6.2],
    ph_lab: [6.0],
    rock_mass_t_ha: [35],
    net_soil_co2_rate: [1e-7],
    nox_flux: [0],
    nh3_frac: [0],
  };
  assert.deepEqual(
    resolveCdrPanelView(
      {
        runDir: '/tmp/run_a',
        response: { available: true, kpis: sampleKpis, series: sampleSeries },
        error: '',
      },
      '/tmp/run_b',
    ),
    { kind: 'hidden' },
  );
  assert.deepEqual(
    resolveCdrPanelView(
      { runDir: '/tmp/run_b', response: { available: false }, error: '' },
      '/tmp/run_b',
    ),
    { kind: 'hidden' },
  );
  assert.deepEqual(
    resolveCdrPanelView(
      { runDir: '/tmp/run_b', response: null, error: 'corrupt netcdf' },
      '/tmp/run_b',
    ),
    { kind: 'error', message: 'corrupt netcdf' },
  );
  const ready = resolveCdrPanelView(
    {
      runDir: '/tmp/run_b',
      response: { available: true, kpis: sampleKpis, series: sampleSeries },
      error: '',
    },
    '/tmp/run_b',
  );
  assert.equal(ready.kind, 'ready');
});

test('cdrRiverCardMeta distinguishes gross single-run export from paired ERW-Control net CDR', () => {
  const gross = cdrRiverCardMeta(true, false, true);
  assert.match(gross.oceanLabel, /Gross Ocean Alkalinity Export/);
  assert.match(gross.oceanSub('0.050 t CO₂/t rock'), /Control/);

  const net = cdrRiverCardMeta(true, true, true);
  assert.match(net.oceanLabel, /Net Ocean ERW CDR \(ERW − Control\)/);
  assert.match(net.soilLabel, /Δ vs Control/);
  assert.match(net.oceanSub('0.050 t CO₂/t rock'), /Soil yield: 0\.050/);

  const grossZh = cdrRiverCardMeta(true, false, false);
  assert.match(grossZh.oceanLabel, /含天然背景/);
  const netZh = cdrRiverCardMeta(true, true, false);
  assert.match(netZh.oceanLabel, /处理组 − 对照组/);
});

test('reduceCdrPairingState preserves pairError across single-run fallback reload', () => {
  const applied = reduceCdrPairingState(
    { activeControlDir: '', pairError: '' },
    { type: 'apply', controlDir: '/cases/ctrl' },
  );
  assert.deepEqual(applied, { activeControlDir: '/cases/ctrl', pairError: '' });

  const failed = reduceCdrPairingState(applied, {
    type: 'paired_error',
    error: 'mismatched simulation periods',
  });
  assert.deepEqual(failed, {
    activeControlDir: '',
    pairError: 'mismatched simulation periods',
  });

  // Clearing explicitly or retrying or switching runDir resets pairError cleanly.
  assert.deepEqual(reduceCdrPairingState(failed, { type: 'clear' }), {
    activeControlDir: '',
    pairError: '',
  });
  assert.deepEqual(reduceCdrPairingState(failed, { type: 'apply', controlDir: '/cases/ctrl2' }), {
    activeControlDir: '/cases/ctrl2',
    pairError: '',
  });
  assert.deepEqual(reduceCdrPairingState(failed, { type: 'reset_run' }), {
    activeControlDir: '',
    pairError: '',
  });
});

test('controlCloneParams clones from viewed runDir snapshot while placing dest beside caseDir', () => {
  assert.deepEqual(controlCloneParams('/cases/site_a/runs/op-1', '/cases/site_a'), {
    sourceDir: '/cases/site_a/runs/op-1',
    destDir: '/cases/site_a_control',
  });
  assert.deepEqual(controlCloneParams('', '/cases/site_a'), {
    sourceDir: '/cases/site_a',
    destDir: '/cases/site_a_control',
  });
  assert.equal(controlCloneParams('', ''), null);
});

test('computePhChartScale handles long series without stack overflow and plots proportional timestamps', () => {
  const longLen = 200_000;
  const longTime = Array.from({ length: longLen }, (_, i) => i * 3600);
  const longPw = Array.from({ length: longLen }, (_, i) =>
    i === 0 ? 5.8 : i === longLen - 1 ? 6.9 : 6.2,
  );
  const longLab = new Array<number | null>(longLen).fill(null);

  const longScale = computePhChartScale(longTime, longPw, longLab, 500, 40);
  assert.equal(longScale.hasData, true);
  assert.ok(longScale.yMin <= 5.8);
  assert.ok(longScale.yMax >= 6.9);
  assert.equal(longScale.toX(0), 40);
  assert.equal(longScale.toX(longLen - 1), 540);

  const unevenScale = computePhChartScale([0, 10, 100], [6.0, 6.2, 6.4], [5.8, 6.0, 6.2], 500, 40);
  assert.equal(unevenScale.toX(0), 40);
  assert.equal(unevenScale.toX(1), 90);
  assert.equal(unevenScale.toX(2), 540);
});
