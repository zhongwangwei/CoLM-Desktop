import type { Mapping, Source } from './station-preparation';

type Humidity = 'specific' | 'relative' | 'vpd';
const percent = ['%', '％', '百分比', 'percent', 'percentage'];
const pressure = ['Pa', 'hPa', 'kPa', 'mb', 'mbar', 'mmHg', 'bar', 'atm'];
const scales = new Map<string, number>([
  ...['Pa', 'pa', 'PA', '帕', '帕斯卡'].map((u): [string, number] => [u, 1]),
  ...['hPa', 'hpa', 'HPA', 'HPa', 'mb', 'mbar', 'millibar', '百帕', '毫巴'].map(
    (u): [string, number] => [u, 100],
  ),
  ...['kPa', 'kpa', 'KPA', 'KPa', '千帕'].map((u): [string, number] => [u, 1000]),
  ...['bar', '巴'].map((u): [string, number] => [u, 100000]),
  ...['atm', '标准大气压'].map((u): [string, number] => [u, 101325]),
  ...['mmHg', 'mmhg', 'mm Hg', '毫米汞柱'].map((u): [string, number] => [u, 133.3224]),
]);

export function sourceUnits(index: number, humidity: Humidity = 'specific'): string[] {
  switch (index) {
    case 1:
      return ['degC', 'K'];
    case 2:
      if (humidity === 'relative') return ['%', 'fraction'];
      if (humidity === 'specific') return ['kg/kg', 'g/kg', '1'];
      return [...pressure];
    case 3:
      return [...pressure];
    case 4:
      return ['mm', 'mm/h', 'mm/day', 'mm/s', 'kg/m2/s', 'kg/m2'];
    case 5:
    case 6:
      return ['m/s'];
    case 7:
    case 8:
      return ['W/m2', 'kW/m2'];
    default:
      return [];
  }
}

// Mirror humidity_input_kind and convert_units_with_step in colm-forcing/src/units.rs.
export function humidityKind(name: string, units: string): Humidity {
  if (name.includes('相对湿度')) return 'relative';
  if (/水汽压亏缺|饱和水汽压差/.test(name)) return 'vpd';
  const key = name.replace(/[^A-Za-z0-9]/g, '_').toLowerCase();
  const compact = key.replaceAll('_', '');
  if (name.includes('比湿') || /specifichumidity|^qair|^q(\d+m|a|af|afmds)?$/.test(compact))
    return 'specific';
  if (/relativehumidity|^rh(\d+m|f|fmds)?$/.test(compact) || /^rh_|_rh$/.test(key))
    return 'relative';
  if (key.includes('vpd') || /vapou?rpressuredeficit/.test(compact)) return 'vpd';
  if (percent.includes(units.trim()) || units.trim() === 'fraction') return 'relative';
  return scales.has(units.trim()) ? 'vpd' : 'specific';
}

function convert(index: number, unit: string, value: number, step?: number): number {
  switch (index) {
    case 1:
      if (['K', 'k', 'Kelvin', 'kelvin', 'KELVIN', '开尔文'].includes(unit)) return value;
      if (
        [
          'degC',
          'degc',
          'celsius',
          'Celsius',
          'C',
          'c',
          'degree_Celsius',
          '℃',
          '°C',
          '°c',
          '摄氏度',
        ].includes(unit)
      )
        return value + 273.15;
      break;
    case 2:
      if (['g/kg', 'g kg-1', 'g kg^-1', 'g kg**-1'].includes(unit)) return value * 0.001;
      if (['kg/kg', '1', 'kg kg-1', 'kg kg^-1', 'kg kg**-1'].includes(unit)) return value;
      break;
    case 3:
      return value * (scales.get(unit) ?? NaN);
    case 4:
      if (['mm', 'kg/m2', 'kg m-2', 'kg m^-2', 'kg m**-2'].includes(unit))
        return step && step > 0 && Number.isFinite(step) ? value / step : NaN;
      if (['mm/hr', 'mm/h', 'mm h-1'].includes(unit)) return value * (1 / 3600);
      if (['mm/day', 'mm d-1'].includes(unit)) return value * (1 / 86400);
      if (['kg/m2/s', 'mm/s', 'kg m-2 s-1', 'kg m^-2 s^-1', 'kg m**-2 s**-1'].includes(unit))
        return value;
      break;
    case 5:
    case 6:
      if (['m/s', 'm s-1', 'm s^-1', 'm s**-1'].includes(unit)) return value;
      break;
    case 7:
    case 8:
      if (/^k?W(\/m(2|²|\^2)| m(\^|\*\*)?-2)$/.test(unit))
        return unit.startsWith('k') ? value * 1000 : value;
  }
  return NaN;
}

// Keep NetCDF overrides in sync with source_units_match in colm-forcing.
export function sourceUnitsMatch(index: number, name: string, actual: string, selected: string) {
  if (actual === selected) return true;
  if (index === 1) return convert(1, actual.trim(), 0) === convert(1, selected.trim(), 0);
  if (index === 2 && actual === '1' && selected === 'fraction')
    return humidityKind(name, selected) === 'relative';
  return (
    (index === 2 || index === 3) &&
    scales.has(actual.trim()) &&
    scales.get(actual.trim()) === scales.get(selected.trim())
  );
}

export function unitChoices(index: number, name: string) {
  if (index !== 2) return sourceUnits(index);
  const named = humidityKind(name, '%');
  return named === humidityKind(name, 'kg/kg')
    ? sourceUnits(2, named)
    : [...sourceUnits(2), ...sourceUnits(2, 'relative'), ...sourceUnits(2, 'vpd')];
}

export function unitProblem(s: Pick<Mapping, 'index' | 'name' | 'units'>, median?: number | null) {
  const u = s.units.trim();
  if (!s.name || !u) return;
  const kind = s.index === 2 ? humidityKind(s.name, u) : 'specific';
  if (kind === 'relative') {
    if (!percent.includes(u) && !['1', 'fraction'].includes(u)) return 'unsupported';
    if (median != null && (median < 0 || median > (percent.includes(u) ? 100 : 1))) return 'scale';
    return;
  }
  const v = convert(kind === 'vpd' ? 3 : s.index, u, median ?? 1, 3600);
  if (!Number.isFinite(v)) return 'unsupported';
  if (
    median != null &&
    ((s.index === 1 && (v < 180 || v > 350)) ||
      (s.index === 2 && kind === 'specific' && (v < 0 || v > 0.1)) ||
      (s.index === 2 && kind === 'vpd' && (v < 0 || v > 30000)) ||
      (s.index === 3 && (v < 30000 || v > 110000)))
  )
    return 'scale';
}

function specificHumidity(kind: Humidity, unit: string, value: number, t: number, p: number) {
  if (!Number.isFinite(t) || !Number.isFinite(p)) return NaN;
  const saturation = 611.2 * Math.exp((17.67 * (t - 273.15)) / (t - 29.65));
  let vapour;
  if (kind === 'relative') {
    if (percent.includes(unit)) value /= 100;
    else if (unit !== '1' && unit !== 'fraction') return NaN;
    if (value < 0 || value > 1) return NaN;
    vapour = value * saturation;
  } else {
    const deficit = convert(3, unit, value);
    if (deficit < 0 || deficit > saturation) return NaN;
    vapour = saturation - deficit;
  }
  const denominator = p - (1 - 0.622) * vapour;
  return denominator > 0 ? (0.622 * vapour) / denominator : NaN;
}

export function previewValue(
  data: Source,
  slots: Mapping[],
  s: Mapping,
  step: number | undefined,
): { input: number; output: number } | null {
  if (!s.name || s.external) return null;
  const column = (name: string) => data.probe.columns?.find((c) => c.name === name);
  const samples = column(s.name)?.samples;
  if (!samples) return null;
  const unit = s.units.trim();
  const kind = s.index === 2 ? humidityKind(s.name, unit) : 'specific';
  if (s.index === 2 && s.humidity && s.humidity !== kind) return null;
  const support = (index: number, row: number) => {
    const slot = slots.find((item) => item.index === index && !item.external);
    if (!slot) return NaN;
    return convert(index, slot.units.trim(), column(slot.name)?.samples?.[row] ?? NaN);
  };
  for (const [row, input] of samples.entries()) {
    if (input == null || !Number.isFinite(input)) continue;
    let output =
      kind === 'specific'
        ? convert(s.index, unit, input, step)
        : specificHumidity(kind, unit, input, support(1, row), support(3, row));
    for (const name of s.also_add) {
      const extra = column(name);
      output += convert(s.index, extra?.units ?? '', extra?.samples?.[row] ?? NaN, step);
    }
    if (Number.isFinite(output)) return { input, output };
  }
  return null;
}
