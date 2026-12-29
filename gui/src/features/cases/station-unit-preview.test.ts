import assert from 'node:assert/strict';
import { test } from 'node:test';
import type { Mapping, Source } from './station-preparation';
import { humidityKind, previewValue, sourceUnits } from './station-unit-preview';

function sample(index: number, name: string, units: string, ...samples: (number | null)[]) {
  const slot: Mapping = {
    index,
    name,
    units,
    external: false,
    optional: false,
    also_add: [],
    wants: '',
  };
  return { slot, column: { name, units, samples } };
}

function preview(fields: ReturnType<typeof sample>[], step?: number) {
  const slots = fields.map((f) => f.slot);
  const data: Source = {
    path: '',
    nc: false,
    observations: [],
    names: slots.map((s) => s.name),
    probe: { slots, suggest_dst: '', columns: fields.map((f) => f.column) },
  };
  return previewValue(data, slots, slots[0], step);
}

test('humidity labels take priority over fallback by unit, keeping fractions distinct from kg/kg', () => {
  assert.equal(humidityKind('RH2m', '1'), 'relative');
  assert.equal(humidityKind('Qair', '%'), 'specific');
  assert.equal(humidityKind('Humidity', '%'), 'relative');
  assert.equal(humidityKind('H', 'fraction'), 'relative');
  assert.equal(humidityKind('H', '1'), 'specific');
  assert.equal(humidityKind('缺压', 'hPa'), 'vpd');
  assert.equal(humidityKind('饱和水汽压差', ''), 'vpd');
  assert.deepEqual(sourceUnits(2, 'relative'), ['%', 'fraction']);
  assert.deepEqual(preview([sample(2, 'Qair', 'g/kg', 10)]), { input: 10, output: 0.01 });
});

test('RH and VPD use only co-located temperature and pressure samples', () => {
  const t = sample(1, 'TA', 'degC', null, 20, 20);
  const p = sample(3, 'PA', 'hPa', 1000, null, 1000);
  assert.equal(preview([sample(2, 'RH', '%', 40, 50), t, p]), null);
  const rh = preview([sample(2, 'Humidity', '%', 40, 50, 80), t, p]);
  assert.equal(rh?.input, 80);
  assert.equal(rh?.output.toFixed(7), '0.0117114');
  assert.equal(preview([sample(2, 'RH_2m', '1', 0, 0, 0.8), t, p])?.output, rh?.output);
  assert.equal(preview([sample(2, 'VPD', 'kPa', 0, 0, 1), t, p])?.output.toFixed(7), '0.0083580');
  assert.equal(preview([sample(2, 'VPD', 'kPa', 0, 0, 3), t, p]), null);
  assert.equal(preview([sample(2, 'RH', '%', 0, 0, 110), t, p]), null);
});

test('amounts need a positive time step and both precipitation phases must exist in the same row', () => {
  const rain = sample(4, 'Rainf', 'mm', 1, 2);
  assert.equal(preview([rain]), null);
  assert.equal(preview([rain], 0), null);
  assert.deepEqual(preview([rain], 1800), { input: 1, output: 1 / 1800 });
  rain.slot.also_add = ['Snowf'];
  assert.equal(preview([rain], 1800), null);
  assert.deepEqual(preview([rain, sample(4, 'Snowf', 'mm/h', null, 2)], 1800), {
    input: 2,
    output: 2 / 1800 + 2 / 3600,
  });
});

test('preview respects selected scale, valid zero and unsupported units', () => {
  const f = sample(7, 'Rg', 'W/m2', null, 0.36);
  f.slot.units = 'kW/m²';
  assert.equal(preview([f])?.output, 360);
  assert.equal(preview([sample(6, 'Wind', 'm s-1', 0, 2)])?.output, 0);
  assert.equal(preview([sample(6, 'Wind', 'mph', 1)]), null);
  assert.equal(preview([sample(1, 'Tair', 'degC', null, 20)])?.output, 293.15);
  f.slot.external = true;
  assert.equal(preview([f]), null);
});

test('temperature aliases and pressure units agree with the canonical station output', () => {
  for (const u of ['k', 'K', 'Kelvin', '开尔文'])
    assert.equal(preview([sample(1, '气温', u, 287.5)])?.output, 287.5);
  for (const u of ['°C', '℃', 'degC'])
    assert.equal(preview([sample(1, '气温', u, 14.35)])?.output, 287.5);
  for (const [u, x] of [
    ['Pa', 101325],
    ['mbar', 1013.25],
    ['hpa', 1013.25],
    ['千帕', 101.325],
    ['bar', 1.01325],
    ['atm', 1],
    ['mmHg', 760],
  ] as const) {
    assert.ok(Math.abs(preview([sample(3, '气压', u, x)])!.output - 101325) < 0.03);
  }
  assert.equal(preview([sample(2, '比湿', 'g kg-1', 10)])?.output, 0.01);
  assert.equal(preview([sample(2, 'Qair', '%', 70)]), null);
});
