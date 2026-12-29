import { useState } from 'react';
import { ActionButton } from '../../components/ActionButton';
import { Field, Input, Notice, Select } from '../../components/ui';
import { askConfirm } from '../../lib/confirm';
import { mapSlot, checkMapping, type Mapping, type Source } from './station-preparation';
import { sourceUnitsMatch } from './station-unit-preview';

const key = 'colm-station-mappings-v1';
const maxTemplates = 24;
const maxName = 60;

type Entry = Pick<Mapping, 'index' | 'units' | 'humidity'> & {
  columns: { name: string; units: string | null }[];
  fallback?: { name: string; units: string | null; selected: string };
};
type Template = { name: string; entries: Entry[] };

function validTemplate(t: Template) {
  return (
    typeof t?.name === 'string' &&
    t.name.trim() &&
    t.name.length <= maxName &&
    Array.isArray(t.entries) &&
    t.entries.length > 0 &&
    t.entries.length <= 8 &&
    new Set(t.entries.map((e) => e.index)).size === t.entries.length &&
    t.entries.every(
      (e) =>
        Number.isInteger(e.index) &&
        e.index >= 1 &&
        e.index <= 8 &&
        typeof e.units === 'string' &&
        e.units.trim() &&
        (e.humidity === undefined ||
          (e.index === 2 && ['specific', 'relative', 'vpd'].includes(e.humidity))) &&
        (e.fallback === undefined ||
          (e.index === 2 &&
            typeof e.fallback?.name === 'string' &&
            e.fallback.name &&
            typeof e.fallback.selected === 'string' &&
            e.fallback.selected &&
            (e.fallback.units === null || typeof e.fallback.units === 'string'))) &&
        Array.isArray(e.columns) &&
        e.columns.length > 0 &&
        (e.index === 4 || e.columns.length === 1) &&
        e.columns.every(
          (c) =>
            typeof c?.name === 'string' &&
            c.name &&
            (c.units === null || typeof c.units === 'string'),
        ),
    )
  );
}

export function readTemplates(): Template[] | null {
  try {
    const templates: unknown = JSON.parse(globalThis.localStorage.getItem(key) ?? '[]');
    if (
      Array.isArray(templates) &&
      templates.length <= maxTemplates &&
      templates.every(validTemplate) &&
      new Set(templates.map((t) => t.name)).size === templates.length
    )
      return templates;
  } catch {
    // Do not overwrite unreadable storage with an empty set.
  }
  return null;
}

function column(data: Source, name: string, en: boolean) {
  const matches = data.probe.columns?.filter((c) => c.name === name);
  if (matches?.length !== 1)
    throw Error(
      en
        ? `Missing or duplicate column “${name}”. Check the file header.`
        : `列“${name}”缺失或重复，请核对文件表头。`,
    );
  return { name, units: matches[0].units ?? null };
}

export function captureTemplate(
  name: string,
  data: Source,
  slots: Mapping[],
  en: boolean,
): Template {
  const entries = slots
    .filter((s) => s.name && !s.external)
    .map((s) => ({
      index: s.index,
      units: s.units.trim(),
      humidity: s.index === 2 ? s.humidity : undefined,
      fallback: s.fallback
        ? { ...column(data, s.fallback.name, en), selected: s.fallback.units }
        : undefined,
      columns: [s.name, ...s.also_add].map((n) => column(data, n, en)),
    }));
  if (
    !entries.length ||
    entries.some((e) => !e.units || (e.fallback && !e.fallback.selected)) ||
    slots.some((s) => s.review?.some((r) => ['fallback_unit', 'snow_unit', 'nc_units'].includes(r)))
  )
    throw Error(
      en
        ? 'Choose source columns and specify their units before saving.'
        : '请先选择本站来源列并填写单位。',
    );
  return { name: name.trim(), entries };
}

export function applyTemplate(
  template: Template,
  data: Source,
  slots: Mapping[],
  en: boolean,
): Mapping[] {
  const next = slots.slice();
  for (const entry of template.entries) {
    const index = next.findIndex((s) => s.index === entry.index);
    const guess = data.probe.slots.find((s) => s.index === entry.index);
    if (index < 0 || !guess)
      throw Error(en ? 'The file does not support this mapping.' : '当前文件不支持该映射。');
    for (const c of entry.fallback ? [...entry.columns, entry.fallback] : entry.columns) {
      const current = column(data, c.name, en);
      if (current.units !== c.units) {
        const none = en ? 'undeclared' : '未声明';
        const change = `${c.name} (${c.units ?? none} → ${current.units ?? none})`;
        throw Error(
          en
            ? `Source units changed for ${change}. Check the mapping manually.`
            : `来源单位已变更，${change}。请手动核对。`,
        );
      }
    }
    const [primary, ...extra] = entry.columns;
    const fresh = mapSlot(data, guess, primary.name);
    const aux = entry.fallback;
    const useDeclared =
      data.nc &&
      aux?.units &&
      aux.selected !== 'fraction' &&
      sourceUnitsMatch(2, aux.name, aux.units, aux.selected);
    next[index] = checkMapping(data, {
      ...fresh,
      units: entry.units,
      fallback: aux
        ? { name: aux.name, units: useDeclared ? aux.units! : aux.selected }
        : undefined,
      humidity: entry.humidity ?? fresh.humidity,
      also_add: extra.map((c) => c.name),
      confirmed: false,
      units_inferred: false,
      review: [
        ...(fresh.review ?? []).filter((r) => !['unit_name', 'unit_range', 'range'].includes(r)),
        'template',
      ],
    });
    if (data.nc && next[index].review?.some((r) => r === 'nc_units' || r === 'fallback_unit')) {
      const name = next[index].review?.includes('nc_units') ? primary.name : aux?.name;
      throw Error(
        en
          ? `Template units conflict with NetCDF column “${name}”. Check the mapping manually.`
          : `模板单位与 NetCDF 列“${name}”不兼容，请手动核对。`,
      );
    }
  }
  // Scalar wind has no east component. A newly detected vector must not survive the switch.
  if (template.entries.some((e) => e.index === 6) && !template.entries.some((e) => e.index === 5)) {
    const east = next.findIndex((s) => s.index === 5);
    const guess = data.probe.slots.find((s) => s.index === 5);
    if (east >= 0 && guess) next[east] = mapSlot(data, guess, '');
  }
  return next;
}

export default function StationImportTemplates({
  data,
  slots,
  en,
  busy,
  onApply,
}: {
  data: Source;
  slots: Mapping[];
  en: boolean;
  busy: boolean;
  onApply: (next: Mapping[]) => void;
}) {
  const [templates, setTemplates] = useState(readTemplates);
  const [selected, setSelected] = useState('');
  const [name, setName] = useState('');
  const [message, setMessage] = useState('');
  const [error, setError] = useState('');
  if (!templates)
    return (
      <Notice tone="warning">
        {en
          ? 'Local templates are unavailable. You can still map columns manually.'
          : '无法读取本机模板，仍可手动匹配。'}
      </Notice>
    );
  const current = templates.find((t) => t.name === selected);
  const clean = name.trim();
  function show(text: string) {
    setMessage(text);
    setError('');
  }
  function store(next: Template[], selection: string, success: string) {
    try {
      globalThis.localStorage.setItem(key, JSON.stringify(next));
      setTemplates(next);
      setSelected(selection);
      setName('');
      show(success);
    } catch {
      setError(
        en
          ? 'Could not update local templates. Check available storage.'
          : '无法更新本机模板，请检查可用存储空间。',
      );
    }
  }
  async function save() {
    if (!templates || !clean || busy) return;
    const rest = templates.filter((t) => t.name !== clean);
    if (rest.length >= maxTemplates) {
      setError(
        en
          ? `Up to ${maxTemplates} templates. Delete one first.`
          : `最多可保存 ${maxTemplates} 个模板，请先删除一个。`,
      );
      return;
    }
    try {
      const t = captureTemplate(clean, data, slots, en);
      if (
        rest.length !== templates.length &&
        !(await askConfirm(en ? `Replace template “${clean}”?` : `覆盖已有模板“${clean}”？`))
      )
        return;
      store([...rest, t], clean, en ? 'Saved on this device.' : '已保存到本机。');
    } catch (e) {
      setError((e as Error).message);
    }
  }
  function apply() {
    if (!current || busy) return;
    try {
      onApply(applyTemplate(current, data, slots, en));
      show(
        en
          ? 'Applied. Review the columns and units before continuing.'
          : '已应用，请重新核对来源列和单位。',
      );
    } catch (e) {
      setError((e as Error).message);
    }
  }
  async function remove() {
    if (!templates || !current || busy) return;
    if (
      await askConfirm(en ? `Delete template “${selected}”?` : `删除模板“${selected}”？`, {
        danger: true,
      })
    )
      store(
        templates.filter((t) => t !== current),
        '',
        en ? 'Template deleted.' : '模板已删除。',
      );
  }
  return (
    <details className="advanced">
      <summary>
        {en ? 'Column mapping templates' : '变量映射模板'} · {templates.length}
      </summary>
      <div className="advanced-content">
        <p className="muted">
          {en
            ? 'Only local column mappings and units are saved on this device. Site settings and external forcing are excluded.'
            : '仅在本机保存气象列映射和单位，不保存站点设置和外部驱动配置。'}
        </p>
        {templates.length > 0 && (
          <Field label={en ? 'Saved templates' : '已有模板'}>
            <div className="flex flex-wrap gap-2">
              <Select
                className="min-w-0 flex-1"
                disabled={busy}
                value={selected}
                onChange={(e) => {
                  setSelected(e.target.value);
                  show('');
                }}
              >
                <option value="">{en ? 'Select a template' : '选择模板'}</option>
                {templates.map((t) => (
                  <option key={t.name} value={t.name}>
                    {t.name}
                  </option>
                ))}
              </Select>
              <ActionButton
                action="station-template-apply"
                label={en ? 'Apply template' : '应用模板'}
                disabled={busy || !current}
                run={apply}
              />
              <ActionButton
                action="station-template-delete"
                kind="commit"
                variant="ghost"
                label={en ? 'Delete template' : '删除模板'}
                disabled={busy || !current}
                run={remove}
              />
            </div>
          </Field>
        )}
        <Field label={en ? 'Template name' : '模板名称'}>
          <div className="flex flex-wrap gap-2">
            <Input
              className="min-w-0 flex-1"
              value={name}
              maxLength={maxName}
              disabled={busy}
              placeholder={en ? 'e.g. Tower logger A' : '例如 通量塔采集器 A'}
              onChange={(e) => {
                setName(e.target.value);
                show('');
              }}
            />
            <ActionButton
              action="station-template-save"
              kind="commit"
              label={en ? 'Save current mapping' : '保存当前映射'}
              disabled={busy || !clean}
              run={save}
            />
          </div>
        </Field>
        {error ? (
          <Notice tone="error">{error}</Notice>
        ) : (
          message && <Notice tone="success">{message}</Notice>
        )}
      </div>
    </details>
  );
}
