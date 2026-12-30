import assert from 'node:assert/strict';
import test from 'node:test';
import {
  MINERAL_PALETTE,
  cdrStatusSummary,
  controlCloneDestDir,
  defaultCdrConfig,
  doyToMonthDay,
  formatSchedulePairs,
  mineralLabel,
  normalizeScheduleYears,
  parseAllowedLandtypesStrict,
  parseSchedulePairs,
  parseSchedulePairsStrict,
  parseScheduleYearsStrict,
  presetLabel,
  resolveActiveMinerals,
  suggestedDatasetPath,
  type CdrPresetMineral,
} from './cdr-model';

const ALL_19_MINERALS = [
  'Wollastonite',
  'Olivine',
  'Diopside',
  'Enstatite',
  'Anorthite',
  'Bytownite',
  'Labradorite',
  'Andesine',
  'Oligoclase',
  'Albite',
  'Kfeldspar',
  'Quartz',
  'Apatite',
  'Ilmenite',
  'Magnetite',
  'Calcite',
  'Clinochlore',
  'Epidote',
  'Tremolite',
];

test('doyToMonthDay formats calendar dates cleanly in both languages', () => {
  assert.equal(doyToMonthDay(1, true), 'Jan 1');
  assert.equal(doyToMonthDay(115, true), 'Apr 25');
  assert.equal(doyToMonthDay(115, false), '4 月 25 日');
  assert.equal(doyToMonthDay(365, true), 'Dec 31');
});

test('resolveActiveMinerals normalizes presets and custom mineral blends', () => {
  const presets: Record<string, CdrPresetMineral[]> = {
    Blue_Ridge_2_CaCO3: [
      { mineral: 'Labradorite', fraction: 0.4 },
      { mineral: 'Diopside', fraction: 0.35 },
      { mineral: 'Calcite', fraction: 0.02 },
      { mineral: 'Quartz', fraction: 0.23 },
    ],
  };
  const cfg = defaultCdrConfig();
  assert.equal(cfg.fractal_dim, 0.33);
  assert.equal(cfg.rate_t_ha, 40.0);
  const presetRows = resolveActiveMinerals(cfg, presets);
  assert.equal(presetRows.length, 4);
  assert.equal(presetRows[0].mineral, 'Labradorite');
  const sum = presetRows.reduce((acc, row) => acc + row.fraction, 0);
  assert.ok(Math.abs(sum - 1.0) < 1e-12);

  const customCfg = {
    ...cfg,
    preset: null,
    mineral_fractions: { Olivine: 0.75, Wollastonite: 0.25, Quartz: 0 },
  };
  const customRows = resolveActiveMinerals(customCfg, presets);
  assert.equal(customRows.length, 2);
  assert.equal(customRows[0].mineral, 'Olivine');
  assert.ok(Math.abs(customRows[0].fraction - 0.75) < 1e-12);

  for (const mineral of ALL_19_MINERALS) {
    assert.ok(mineral.toLowerCase() in MINERAL_PALETTE, `missing palette for ${mineral}`);
    assert.notEqual(mineralLabel(mineral, false), mineral);
    assert.notEqual(mineralLabel(mineral, true), mineral.toLowerCase());
  }
});

test('normalizeScheduleYears and parseSchedulePairs validate inputs', () => {
  assert.deepEqual(normalizeScheduleYears('2025, 2020 2022, 2020, -1'), [2020, 2022, 2025]);
  assert.deepEqual(normalizeScheduleYears(''), []);
  const pairs = parseSchedulePairs('115:25, 280:15.5, 400:10, 90:-2');
  assert.deepEqual(pairs, [
    [115, 25],
    [280, 15.5],
  ]);
  assert.equal(formatSchedulePairs(pairs), '115:25, 280:15.5');
});

test('strict CDR scope parsers reject malformed tokens instead of silently dropping them', () => {
  assert.deepEqual(parseAllowedLandtypesStrict('12, 14, 12'), {
    values: [12, 14],
    invalid: [],
  });
  assert.deepEqual(parseAllowedLandtypesStrict(''), { values: [], invalid: [] });
  assert.deepEqual(parseAllowedLandtypesStrict(','), { values: [], invalid: [','] });
  assert.deepEqual(parseAllowedLandtypesStrict(' , , '), { values: [], invalid: [', ,'] });
  assert.deepEqual(parseAllowedLandtypesStrict('12，14'), {
    values: [],
    invalid: ['12，14'],
  });
  assert.deepEqual(parseAllowedLandtypesStrict('12, 12a, 14.5, -1'), {
    values: [12],
    invalid: ['12a', '14.5', '-1'],
  });

  assert.deepEqual(parseScheduleYearsStrict('2025, 2020 2022, 2020'), {
    values: [2020, 2022, 2025],
    invalid: [],
  });
  assert.deepEqual(parseScheduleYearsStrict(''), { values: [], invalid: [] });
  assert.deepEqual(parseScheduleYearsStrict(','), { values: [], invalid: [','] });
  assert.deepEqual(parseScheduleYearsStrict(' , , '), { values: [], invalid: [', ,'] });
  assert.deepEqual(parseScheduleYearsStrict('2020, 0, 10000, 2022a'), {
    values: [2020],
    invalid: ['0', '10000', '2022a'],
  });

  assert.deepEqual(parseSchedulePairsStrict('115:25, 280:15.5'), {
    values: [
      [115, 25],
      [280, 15.5],
    ],
    invalid: [],
  });
  assert.deepEqual(parseSchedulePairsStrict(''), { values: [], invalid: [] });
  assert.deepEqual(parseSchedulePairsStrict(','), { values: [], invalid: [','] });
  assert.deepEqual(parseSchedulePairsStrict(' , , '), { values: [], invalid: [', ,'] });
  assert.deepEqual(parseSchedulePairsStrict('115:25, 400:10, 90:-2, bad'), {
    values: [[115, 25]],
    invalid: ['400:10', '90:-2', 'bad'],
  });
});

test('controlCloneDestDir and cdrStatusSummary reflect state cleanly', () => {
  assert.equal(controlCloneDestDir('/cases/us_ne3/'), '/cases/us_ne3_control');
  const off = defaultCdrConfig();
  assert.match(cdrStatusSummary(off, false), /未启用/);
  assert.match(cdrStatusSummary(off, true), /Disabled/);

  const on = {
    ...off,
    enabled: true,
    cropland_only: true,
    river_enabled: true,
    application_map_file: '/data/cropland_erw_rate_0p5deg.nc',
  };
  const zh = cdrStatusSummary(on, false);
  const en = cdrStatusSummary(on, true);
  assert.match(zh, /40 t\/ha/);
  assert.match(zh, /仅农田/);
  assert.match(zh, /河湖-海洋路由/);
  assert.match(en, /cropland-only/);
  assert.match(en, /River\+Ocean/);
  assert.match(cdrStatusSummary({ ...on, application_mode: 'continuous' }, true), /Continuous/);
  assert.match(
    cdrStatusSummary({ ...on, application_mode: 'schedule', schedule: [[115, 25]] }, false),
    /1 次\/年/,
  );
  assert.ok(presetLabel('Blue_Ridge_2_CaCO3', true).includes('Blue Ridge'));
  assert.equal(
    suggestedDatasetPath('/Users/test/.colm-desktop/cdr-data/', 'glorich_river_bg_0p5deg.nc'),
    '/Users/test/.colm-desktop/cdr-data/glorich_river_bg_0p5deg.nc',
  );
});

test('a required CDR number may be cleared without sending a zero to the preview', async () => {
  const { readFileSync } = await import('node:fs');
  const { default: ts } = await import('typescript');
  const source = readFileSync(new URL('./CdrSettingsDialog.tsx', import.meta.url), 'utf8');
  const code = ts.transpileModule(
    source.slice(
      source.indexOf('function NumberInput('),
      source.indexOf('export default function'),
    ),
    { compilerOptions: { target: ts.ScriptTarget.ES2022, jsx: ts.JsxEmit.React } },
  ).outputText;
  let text: string | null = null;
  const input = new Function('React', 'Input', 'useState', `${code}; return NumberInput;`)(
    { createElement: (_: unknown, props: unknown) => props },
    'Input',
    () => [text, (value: string | null) => (text = value)],
  );
  let value = 8;
  const render = () =>
    input({
      value,
      onChange: (event: { target: { value: string } }) => {
        const n = Number(event.target.value);
        if (n > 0) value = n;
      },
    });
  render().onChange({ target: { value: '' } });
  assert.equal(render().value, '');
  assert.equal(value, 8);
  render().onBlur();
  assert.equal(render().value, 8);
  render().onChange({ target: { value: '' } });
  render().onChange({ target: { value: '12' } });
  assert.equal(render().value, '12');
  render().onBlur();
  assert.equal(render().value, 12);
  for (const next of ['', '0', '0.', '0.25']) {
    render().onChange({ target: { value: next } });
    assert.equal(render().value, next);
  }
  render().onBlur();
  assert.equal(render().value, 0.25);
});
