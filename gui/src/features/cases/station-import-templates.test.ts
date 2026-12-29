import test from 'node:test';
import assert from 'node:assert/strict';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { mapSlot, type Mapping, type Source } from './station-preparation';

let stored: string | null = null;
Object.defineProperty(globalThis, 'localStorage', {
  configurable: true,
  value: { getItem: () => stored },
});
const {
  default: Templates,
  applyTemplate,
  captureTemplate,
  readTemplates,
} = await import('./StationImportTemplates');

function input(): Source {
  const columns = [
    { name: 'Temp', units: null },
    { name: 'Moist', units: '%' },
    { name: 'Rainf', units: 'mm' },
    { name: 'Snowf', units: 'mm' },
    { name: 'Wind', units: 'm/s' },
    { name: 'U10', units: 'm/s' },
    { name: 'V10', units: 'm/s' },
    { name: 'LW', units: 'W/m2' },
  ];
  return {
    path: '/private/external.xlsx',
    nc: false,
    names: columns.map((c) => c.name),
    observations: [],
    probe: {
      columns,
      suggest_dst: '/output',
      preview: [['SITE_012', '9284']],
      slots: [
        { index: 1, column: 'Temp', units: null, wants: 'K', optional: false },
        { index: 2, column: 'Moist', units: '%', wants: 'kg/kg', optional: false },
        { index: 4, column: 'Rainf', units: 'mm', wants: 'kg/m2/s', optional: false },
        { index: 5, column: 'U10', units: 'm/s', wants: 'm/s', optional: true },
        { index: 6, column: 'V10', units: 'm/s', wants: 'm/s', optional: false },
        { index: 8, column: 'LW', units: 'W/m2', wants: 'W/m2', optional: false },
      ],
    },
  };
}

const mapped = (source: Source) => source.probe.slots.map((s) => mapSlot(source, s));
function template() {
  const data = input();
  const slots: Mapping[] = mapped(data);
  slots[0].units = 'degC';
  slots[1].humidity = 'relative';
  slots[3] = mapSlot(data, slots[3], '');
  slots[4] = mapSlot(data, slots[4], 'Wind');
  slots[5].external = true;
  return captureTemplate('  logger A  ', data, slots, false);
}

test('templates save only column choices with source and selected units, never station data or external replacements', () => {
  const profile = template();
  assert.equal(profile.name, 'logger A');
  assert.deepEqual(
    profile.entries.map((e) => e.index),
    [1, 2, 4, 6],
  );
  assert.equal(profile.entries[0].units, 'degC');
  assert.deepEqual(profile.entries[0].columns, [{ name: 'Temp', units: null }]);
  assert.doesNotMatch(
    JSON.stringify(profile),
    /private|output|SITE_012|9284|external|LW|confirmed/,
  );
});

test('explicit application uses the new probe, restores scalar wind and leaves other slots intact', () => {
  const data = input();
  const now = mapped(data);
  data.probe.slots[0].column = 'Other';
  now[0].confirmed = true;
  const next = applyTemplate(template(), data, now, false);
  assert.equal(next[0].column, 'Other');
  assert.equal(next[0].name, 'Temp');
  assert.equal(next[0].units, 'degC');
  assert.equal(next[0].confirmed, false);
  assert.equal(next[1].humidity, 'relative');
  assert.deepEqual(next[2].also_add, ['Snowf']);
  assert.equal(next[3].name, '');
  assert.equal(next[4].name, 'Wind');
  assert.equal(next[5], now[5]);
  assert.equal(now[0].confirmed, true);
  assert.equal(now[3].name, 'U10');
});

test('missing or ambiguous names and any changed declarations abort the entire mapping', () => {
  const data = input();
  const slots = mapped(data);
  const old = structuredClone(slots);
  const source = data.probe.columns!;
  const profile = template();
  source[3].name = 'snowf';
  assert.throws(() => applyTemplate(profile, data, slots, false), /Snowf.*缺失/);
  source[3] = { name: 'Snowf', units: 'mm/h' };
  assert.throws(() => applyTemplate(profile, data, slots, true), /Source units changed.*Snowf/);
  source[0].units = 'K';
  assert.throws(() => applyTemplate(profile, data, slots, false), /未声明 → K/);
  source.push(source[0]);
  assert.throws(() => applyTemplate(profile, data, slots, true), /duplicate column.*Temp/);
  assert.deepEqual(slots, old);
  assert.throws(() => captureTemplate('no units', input(), mapped(input()), false), /填写单位/);
});

test('templates require an explicit choice and unreadable storage keeps manual mapping available', () => {
  const data = input();
  const props = {
    data,
    slots: mapped(data),
    busy: false,
    en: false,
    onApply: () => assert.fail('auto applied'),
  };
  stored = JSON.stringify([template()]);
  assert.equal(readTemplates()?.length, 1);
  const html = renderToStaticMarkup(createElement(Templates, props));
  assert.match(html, /logger A/);
  assert.match(html, /disabled=""[^>]*>应用模板/);
  assert.match(html, /保存当前映射/);
  for (stored of [
    '{',
    '[null]',
    '[{"name":"x","entries":[]}]',
    JSON.stringify([template(), template()]),
  ]) {
    assert.equal(readTemplates(), null);
    assert.match(
      renderToStaticMarkup(createElement(Templates, { ...props, en: true })),
      /map columns manually/,
    );
  }
  stored = null;
});

test('templates retain secondary humidity only with the same source units and fresh review', () => {
  const data = input();
  data.probe.columns!.push({ name: 'Qair', units: 'kg/kg' });
  const slots = mapped(data);
  const q = mapSlot(data, slots[1], 'Qair');
  q.fallback = { name: 'Moist', units: '%' };
  const saved = captureTemplate('plus RH', data, [q], false);
  const applied = applyTemplate(saved, data, slots, false);
  assert.deepEqual(applied[1].fallback, q.fallback);
  assert.equal(applied[1].confirmed, false);
  assert.deepEqual(applied[1].also_add, []);
  data.nc = true;
  saved.entries[0].fallback!.selected = 'fraction';
  assert.throws(() => applyTemplate(saved, data, slots, false), /NetCDF.*Moist/);
  data.probe.columns![1].units = '1';
  assert.throws(() => applyTemplate(saved, data, slots, false), /来源单位已变更/);
  saved.entries[0].fallback!.units = data.probe.columns![1].units = 'mbar';
  saved.entries[0].fallback!.selected = 'hPa';
  assert.equal(applyTemplate(saved, data, slots, false)[1].fallback?.units, 'mbar');
});

test('NetCDF refuses template scale changes but accepts aliases and explicit 0–1 RH', () => {
  const data = input();
  data.nc = true;
  const slots = mapped(data);
  const old = structuredClone(slots);
  const profile = template();
  profile.entries[1].units = 'fraction';
  assert.throws(() => applyTemplate(profile, data, slots, false), /NetCDF.*Moist/);
  assert.deepEqual(slots, old);
  profile.entries[1].columns[0].units = data.probe.columns![1].units = '1';
  profile.entries[0].columns[0].units = data.probe.columns![0].units = 'k';
  profile.entries[0].units = 'K';
  const next = applyTemplate(profile, data, slots, false);
  assert.equal(next[1].humidity, 'relative');
  assert.equal(next[1].units, 'fraction');
  profile.entries[0].units = 'degC';
  assert.throws(() => applyTemplate(profile, data, slots, true), /NetCDF.*Temp/);
  profile.entries[0].units = 'K';
  profile.entries[1].columns[0].units = data.probe.columns![1].units = 'mbar';
  profile.entries[1].units = 'hPa';
  assert.equal(applyTemplate(profile, data, slots, false)[1].humidity, 'vpd');
  profile.entries[1].units = 'kPa';
  assert.throws(() => applyTemplate(profile, data, slots, true), /NetCDF.*Moist/);
});
