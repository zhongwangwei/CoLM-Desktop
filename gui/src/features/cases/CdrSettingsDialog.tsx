import { type ComponentProps, useEffect, useMemo, useState } from 'react';
import { Advanced, Button, Dialog, Field, Input, Notice, Select } from '../../components/ui';
import { ActionButton } from '../../components/ActionButton';
import { usePageContract, type UiField } from '../../lib/guide';
import { invoke, invokeJson } from '../../lib/ipc';
import {
  doyToMonthDay,
  formatSchedulePairs,
  mineralLabel,
  parseAllowedLandtypesStrict,
  parseSchedulePairsStrict,
  parseScheduleYearsStrict,
  presetLabel,
  resolveActiveMinerals,
  suggestedDatasetPath,
  type CdrConfigResponse,
  type CdrConfigState,
  type CdrPsdPreview,
} from './cdr-model';

type Props = {
  open: boolean;
  caseDir: string;
  en: boolean;
  disabled?: boolean;
  response: CdrConfigResponse;
  onSaved: (next: CdrConfigResponse) => void;
  onClose: () => void;
};

// 编辑中允许清空必填数值，失焦时恢复最近一次有效值。
function NumberInput({ value, onChange, ...props }: ComponentProps<typeof Input>) {
  const [text, setText] = useState<string | null>(null);
  return (
    <Input
      {...props}
      type="number"
      value={text ?? value}
      onBlur={() => setText(null)}
      onChange={(event) => {
        const next = event.target.value;
        setText(next);
        if (next !== '' && Number.isFinite(Number(next))) onChange?.(event);
      }}
    />
  );
}

export default function CdrSettingsDialog({
  open,
  caseDir,
  en,
  disabled = false,
  response,
  onSaved,
  onClose,
}: Props) {
  const t = (zh: string, english: string) => (en ? english : zh);
  const [draft, setDraft] = useState<CdrConfigState>(() => structuredClone(response.config));
  const [yearsText, setYearsText] = useState(() => response.config.years.join(', '));
  const [scheduleText, setScheduleText] = useState(() =>
    formatSchedulePairs(response.config.schedule),
  );
  const [landtypesText, setLandtypesText] = useState(() =>
    response.config.allowed_landtypes.join(', '),
  );
  const [psdPreview, setPsdPreview] = useState<CdrPsdPreview | null>(null);
  const [psdError, setPsdError] = useState('');
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState('');

  useEffect(() => {
    if (!open) return;
    setDraft(structuredClone(response.config));
    setYearsText(response.config.years.join(', '));
    setScheduleText(formatSchedulePairs(response.config.schedule));
    setLandtypesText(response.config.allowed_landtypes.join(', '));
    setError('');
  }, [open, response]);

  useEffect(() => {
    if (!open) return;
    let live = true;
    setPsdError('');
    invokeJson<CdrPsdPreview>('cdr_psd_preview', {
      csvPath: draft.psd_csv && draft.psd_csv.trim() ? draft.psd_csv.trim() : null,
      caseDir: caseDir || null,
      p80Um: draft.p80_um,
      nBins: draft.n_bins,
    })
      .then((res) => {
        if (live) setPsdPreview(res);
      })
      .catch((err) => {
        if (live) {
          setPsdPreview(null);
          setPsdError(String(err));
        }
      });
    return () => {
      live = false;
    };
  }, [open, caseDir, draft.psd_csv, draft.p80_um, draft.n_bins]);

  const activeMinerals = useMemo(
    () => resolveActiveMinerals(draft, response.presets),
    [draft, response.presets],
  );

  const customMineralSum = useMemo(
    () =>
      Object.values(draft.mineral_fractions).reduce(
        (acc, val) => acc + (Number.isFinite(val) ? Math.max(0, val) : 0),
        0,
      ),
    [draft.mineral_fractions],
  );

  const patch = (next: Partial<CdrConfigState>) => setDraft((prev) => ({ ...prev, ...next }));

  const save = async () => {
    if (disabled || saving) return;
    if (!draft.preset && customMineralSum <= 0) {
      setError(
        t(
          '自定义矿物配方总质量分数必须大于 0。',
          'Custom mineral fraction sum must be greater than 0 before saving.',
        ),
      );
      return;
    }
    let nextSchedule = draft.schedule;
    if (draft.application_mode === 'schedule') {
      const parsedSchedule = parseSchedulePairsStrict(scheduleText);
      if (parsedSchedule.invalid.length > 0) {
        setError(
          t(
            `日程表包含无效项：${parsedSchedule.invalid.join(', ')}（请使用英文逗号分隔的「DOY:剂量」，DOY 为 1–366 整数、剂量为非负数）。`,
            `Invalid schedule entries: ${parsedSchedule.invalid.join(', ')} (expected comma-separated DOY:rate pairs with DOY in 1–366 and rate >= 0).`,
          ),
        );
        return;
      }
      if (parsedSchedule.values.length === 0) {
        setError(
          t(
            '日程模式 (schedule) 至少需要一组「DOY:剂量(t/ha)」，例如 115:25, 280:25。',
            'Schedule mode requires at least one DOY:rate pair, e.g. 115:25, 280:25.',
          ),
        );
        return;
      }
      nextSchedule = parsedSchedule.values;
    }

    let nextYears: number[] = [];
    if (draft.application_mode !== 'once') {
      const parsedYears = parseScheduleYearsStrict(yearsText);
      if (parsedYears.invalid.length > 0) {
        setError(
          t(
            `限定施岩年份包含无效项：${parsedYears.invalid.join(', ')}（请使用英文逗号或空格分隔 1–9999 的整数年份）。`,
            `Invalid application year entries: ${parsedYears.invalid.join(', ')} (expected integer years 1–9999 separated by ASCII commas or spaces).`,
          ),
        );
        return;
      }
      nextYears = parsedYears.values;
    }

    const parsedLandtypes = parseAllowedLandtypesStrict(landtypesText);
    if (parsedLandtypes.invalid.length > 0) {
      setError(
        t(
          `自定义允许地类号包含无效项：${parsedLandtypes.invalid.join(', ')}（请使用英文逗号或空格分隔非负整数代码，如 12, 14）。`,
          `Invalid allowed landtype entries: ${parsedLandtypes.invalid.join(', ')} (expected non-negative integer IDs separated by ASCII commas or spaces, e.g. 12, 14).`,
        ),
      );
      return;
    }

    setSaving(true);
    setError('');
    try {
      const payload: CdrConfigState = {
        ...draft,
        mineral_fractions: draft.preset ? {} : draft.mineral_fractions,
        schedule: nextSchedule,
        years: nextYears,
        allowed_landtypes: parsedLandtypes.values,
      };
      await invokeJson<{ ok: boolean; path: string; raw_toml: string }>('cdr_save_config', {
        caseDir,
        configJson: JSON.stringify(payload),
      });
      const refreshed = await invokeJson<CdrConfigResponse>('cdr_get_config', { caseDir });
      onSaved(refreshed);
      onClose();
    } catch (err) {
      setError(String(err));
    } finally {
      setSaving(false);
    }
  };

  const fields: UiField[] = [
    {
      id: 'cdr-enabled',
      label: t('启用 CDR / ERW 负排放模块', 'Enable CDR / ERW module'),
      value: String(draft.enabled),
      type: 'switch',
      disabled: disabled || saving,
      set: (val) => patch({ enabled: val === 'true' }),
    },
    {
      id: 'cdr-rate-t-ha',
      label: t('施岩剂量 (t/ha)', 'Application rate (t/ha)'),
      value: String(draft.rate_t_ha),
      type: 'number',
      disabled: disabled || saving,
      set: (val) => {
        if (!val.trim()) return;
        const n = Number(val);
        if (Number.isFinite(n)) patch({ rate_t_ha: n });
      },
    },
    {
      id: 'cdr-apply-doy',
      label: t('施岩年积日 (DOY)', 'Application DOY'),
      value: String(draft.apply_day_of_year),
      type: 'number',
      disabled: disabled || saving,
      set: (val) => {
        if (!val.trim()) return;
        const n = Math.trunc(Number(val));
        if (Number.isFinite(n)) patch({ apply_day_of_year: Math.max(1, Math.min(365, n)) });
      },
    },
    {
      id: 'cdr-cropland-only',
      label: t('仅在农田像元施岩', 'Apply on cropland patches only'),
      value: String(draft.cropland_only),
      type: 'switch',
      disabled: disabled || saving,
      set: (val) => patch({ cropland_only: val === 'true' }),
    },
    {
      id: 'cdr-river-enabled',
      label: t('启用河湖-海洋碳酸盐路由', 'Enable river-ocean carbonate routing'),
      value: String(draft.river_enabled),
      type: 'switch',
      disabled: disabled || saving,
      set: (val) => patch({ river_enabled: val === 'true' }),
    },
  ];

  usePageContract(
    {
      title: t('CDR / 增强岩石风化设置', 'CDR / Enhanced Rock Weathering Settings'),
      step: 'cdr-settings-dialog',
      modal: true,
      fields,
      actions: [],
    },
    open,
  );

  const pickCsv = async () => {
    const picked = await invoke<string | null>('pick_file', {
      key: 'cdr-psd-csv',
      filter: 'csv',
    });
    if (picked) patch({ psd_csv: picked });
  };

  const pickFileTo = async (
    key: string,
    field: 'application_map_file' | 'soil_ph_file' | 'cec_file' | 'background_file',
  ) => {
    const picked = await invoke<string | null>('pick_file', { key, filter: 'nc' });
    if (picked) patch({ [field]: picked });
  };

  const pickSoilGridsDir = async () => {
    const picked = await invoke<string | null>('pick_folder', { key: 'cdr-soilgrids-dir' });
    if (picked) patch({ soilgrids_dir: picked });
  };

  const toggleCustomMode = (useCustom: boolean) => {
    if (!useCustom) {
      const firstPreset = Object.keys(response.presets)[0] ?? 'Blue_Ridge_2_CaCO3';
      patch({ preset: firstPreset });
    } else {
      const seeded: Record<string, number> = {};
      const src =
        draft.preset && response.presets[draft.preset] ? response.presets[draft.preset] : [];
      for (const m of response.minerals) {
        const hit = src.find((x) => x.mineral === m);
        seeded[m] = hit ? hit.fraction : 0;
      }
      patch({ preset: null, mineral_fractions: seeded });
    }
  };

  const presetNames = Object.keys(response.presets);
  const soilGridsNcHint = suggestedDatasetPath(
    response.default_data_dir,
    'soilgrids_v2_phh2o_cec_0p5deg.nc',
  );
  const glorichNcHint = suggestedDatasetPath(
    response.default_data_dir,
    'glorich_river_bg_0p5deg.nc',
  );
  const doseMapHint = suggestedDatasetPath(
    response.default_data_dir,
    'cropland_erw_rate_0p5deg.nc',
  );

  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        if (!next && !saving) onClose();
      }}
      closeAction="cdr-settings-close"
      className="cdr-settings-dialog"
      title={t('负排放 / 增强岩石风化（CDR / ERW）配置', 'CDR / Enhanced Rock Weathering Settings')}
      description={t(
        '管理矿物原料、粒径分布（PSD）、施岩时空调度、空间土壤化学与河湖-海洋碳汇路由；保存后写入当前算例的 cdr.toml。',
        'Configure feedstock mineralogy, particle-size distribution (PSD), spatial application & masks, SoilGrids chemistry, and river-ocean routing; saves to cdr.toml.',
      )}
    >
      {error && <Notice tone="error">{error}</Notice>}
      <div className="cdr-settings-body">
        {response.validation_error && !error && (
          <Notice tone="warning">{response.validation_error}</Notice>
        )}
        {!response.compatibility.has_bgc &&
          draft.enabled &&
          (draft.enable_n_ph_coupling || draft.enable_soc_ph_scaling) && (
            <Notice tone="info">
              {t(
                '当前算例尚未开启 DEF_USE_BGC：土壤矿物风化与 pH 模块仍会运行，但 N 循环（NOx/NH3）和 SOC 耦合将在开启 BGC 后才产生反馈。',
                'DEF_USE_BGC is off in this case: ERW soil weathering and pH run standalone, while N-cycle (NOx/NH3) and SOC couplings take effect when BGC is enabled.',
              )}
            </Notice>
          )}

        <div className="form-grid">
          <Field label={t('CDR / ERW 总开关', 'CDR / ERW master switch')}>
            <Select
              value={draft.enabled ? 'true' : 'false'}
              disabled={disabled || saving}
              onChange={(e) => patch({ enabled: e.target.value === 'true' })}
            >
              <option value="false">
                {t('关闭（零扰动基线）', 'Disabled (zero-perturbation baseline)')}
              </option>
              <option value="true">
                {t('启用（ERW 反应输运）', 'Enabled (ERW reactive transport)')}
              </option>
            </Select>
          </Field>
          <Field label={t('逐层 10 层土壤诊断输出', 'Write 10-layer soil diagnostics')}>
            <Select
              value={draft.write_layered_diagnostics ? 'true' : 'false'}
              disabled={disabled || saving}
              onChange={(e) => patch({ write_layered_diagnostics: e.target.value === 'true' })}
            >
              <option value="true">{t('开启（10 层剖面）', 'Enabled (10 soil layers)')}</option>
              <option value="false">
                {t('关闭（仅表层加权均值）', 'Disabled (column mean only)')}
              </option>
            </Select>
          </Field>
        </div>

        {/* 1. Feedstock & PSD */}
        <h3>
          {t(
            '1. 矿物原料与粒径分布（Feedstock & PSD）',
            '1. Feedstock & Particle-Size Distribution',
          )}
        </h3>
        <div className="form-grid">
          <Field label={t('岩石配方方案', 'Mineral blend source')}>
            <Select
              value={draft.preset ? draft.preset : '__custom__'}
              disabled={disabled || saving}
              onChange={(e) => {
                if (e.target.value === '__custom__') toggleCustomMode(true);
                else patch({ preset: e.target.value, mineral_fractions: {} });
              }}
            >
              {presetNames.map((name) => (
                <option key={name} value={name}>
                  {presetLabel(name, en)}
                </option>
              ))}
              <option value="__custom__">
                {t('自定义矿物质量分数…', 'Custom mineral fractions…')}
              </option>
            </Select>
          </Field>
          <Field
            label={t('参考粒径 P80', 'Reference P80')}
            unit="µm"
            range="5–2000 µm"
            hint={
              draft.psd_csv
                ? t(
                    '已指定实测 PSD CSV，P80 仅作元数据备用',
                    'Custom PSD CSV active; P80 used as fallback',
                  )
                : t(
                    '无 CSV 时按 Rosin-Rammler 对数粒径生成',
                    'Generates Rosin-Rammler bins when no CSV is set',
                  )
            }
          >
            <NumberInput
              min={1}
              max={5000}
              step={1}
              value={draft.p80_um}
              disabled={disabled || saving}
              onChange={(e) => {
                const v = Number(e.target.value);
                if (Number.isFinite(v)) patch({ p80_um: v });
              }}
            />
          </Field>
          <Field label={t('粒径分档数 (n_bins)', 'PSD discrete bins (n_bins)')} range="1–30">
            <NumberInput
              min={1}
              max={30}
              step={1}
              value={draft.n_bins}
              disabled={disabled || saving || !!draft.psd_csv}
              onChange={(e) => {
                const v = Math.trunc(Number(e.target.value));
                if (Number.isFinite(v) && v >= 1) patch({ n_bins: Math.min(30, v) });
              }}
            />
          </Field>
          <Field
            label={t('实测 PSD CSV（可选）', 'Observed PSD CSV (optional)')}
            hint={t(
              '两列：diameter_um,fraction 或 radius_m,fraction',
              'Two columns: diameter_um,fraction or radius_m,fraction',
            )}
          >
            <div className="browse-input">
              <Input
                value={draft.psd_csv ?? ''}
                disabled={disabled || saving}
                placeholder={t('留空则按 P80 生成', 'Leave blank for parametric PSD')}
                onChange={(e) => patch({ psd_csv: e.target.value || null })}
              />
              <Button disabled={disabled || saving} onClick={() => void pickCsv()}>
                {t('选择…', 'Browse…')}
              </Button>
              {draft.psd_csv && (
                <Button disabled={disabled || saving} onClick={() => patch({ psd_csv: null })}>
                  {t('清除', 'Clear')}
                </Button>
              )}
            </div>
          </Field>
        </div>

        {/* Stacked Mineral Composition Bar */}
        {activeMinerals.length > 0 && (
          <div style={{ margin: '8px 0 12px' }}>
            <div
              style={{
                display: 'flex',
                height: '12px',
                borderRadius: '6px',
                overflow: 'hidden',
                border: '1px solid var(--border)',
              }}
              aria-label={t('矿物组成比例条', 'Mineral composition bar')}
            >
              {activeMinerals.map((m) => (
                <div
                  key={m.mineral}
                  title={`${mineralLabel(m.mineral, en)}: ${(m.fraction * 100).toFixed(1)}%`}
                  style={{ width: `${(m.fraction * 100).toFixed(2)}%`, background: m.color }}
                />
              ))}
            </div>
            <div
              style={{
                display: 'flex',
                flexWrap: 'wrap',
                gap: '8px 14px',
                marginTop: '6px',
                fontSize: '12px',
              }}
            >
              {activeMinerals.map((m) => (
                <span
                  key={m.mineral}
                  style={{ display: 'inline-flex', alignItems: 'center', gap: '5px' }}
                >
                  <span
                    style={{
                      width: '9px',
                      height: '9px',
                      borderRadius: '2px',
                      background: m.color,
                      display: 'inline-block',
                    }}
                  />
                  {mineralLabel(m.mineral, en)} {(m.fraction * 100).toFixed(1)}%
                </span>
              ))}
            </div>
          </div>
        )}

        {!draft.preset && (
          <div style={{ marginBottom: '12px' }}>
            <p className="field-hint">
              {t(
                `自定义矿物质量分数总和：${(customMineralSum * 100).toFixed(1)}%（保存前需大于 0，后端将自动或严格按质量分数校验）`,
                `Custom mineral fraction sum: ${(customMineralSum * 100).toFixed(1)}%`,
              )}
            </p>
            <div className="form-grid">
              {response.minerals.map((m) => (
                <Field key={m} label={mineralLabel(m, en)}>
                  <NumberInput
                    min={0}
                    max={1}
                    step={0.01}
                    value={draft.mineral_fractions[m] ?? 0}
                    disabled={disabled || saving}
                    onChange={(e) => {
                      const v = Number(e.target.value);
                      patch({
                        mineral_fractions: {
                          ...draft.mineral_fractions,
                          [m]: Number.isFinite(v) ? Math.max(0, v) : 0,
                        },
                      });
                    }}
                  />
                </Field>
              ))}
            </div>
          </div>
        )}

        {/* PSD Cumulative Curve Preview */}
        {psdError && <Notice tone="warning">{psdError}</Notice>}
        {psdPreview && psdPreview.bins.length > 0 && (
          <div
            style={{
              padding: '10px 12px',
              borderRadius: 'var(--r-md)',
              border: '1px solid var(--border)',
              background: 'var(--elevated)',
              marginBottom: '14px',
            }}
          >
            <div
              style={{
                display: 'flex',
                justifyContent: 'space-between',
                fontSize: '12px',
                marginBottom: '6px',
              }}
            >
              <strong>
                {t('粒径累积分布曲线（PSD）', 'Cumulative Particle-Size Curve (PSD)')}
              </strong>
              <span className="muted">
                D50 = {psdPreview.d50_um.toFixed(1)} µm · P80 = {psdPreview.p80_um.toFixed(1)} µm ·{' '}
                {psdPreview.bins.length} {t('档', 'bins')}
              </span>
            </div>
            <PsdCurveSvg preview={psdPreview} en={en} />
          </div>
        )}

        {/* 2. Application Schedule & Spatial Targeting */}
        <h3>{t('2. 施岩调度与农田空间掩膜', '2. Application Schedule & Cropland Masking')}</h3>
        <div className="form-grid">
          <Field label={t('施岩频率模式', 'Application mode')}>
            <Select
              value={draft.application_mode}
              disabled={disabled || saving}
              onChange={(e) => {
                const mode = e.target.value;
                if (mode === 'schedule' && !scheduleText.trim()) {
                  setScheduleText(`${draft.apply_day_of_year}:${draft.rate_t_ha}`);
                }
                patch({ application_mode: mode });
              }}
            >
              <option value="annual">{t('每年施岩 (annual)', 'Annual (annual)')}</option>
              <option value="once">
                {t('仅首年施岩一次 (once)', 'Single application (once)')}
              </option>
              <option value="continuous">
                {t('年内逐日持续均匀施岩 (continuous)', 'Continuous year-round (continuous)')}
              </option>
              <option value="schedule">
                {t('按年积日日程多次施岩 (schedule)', 'DOY schedule (schedule)')}
              </option>
            </Select>
          </Field>
          <Field
            label={t('施岩剂量', 'Rate')}
            unit="t/ha"
            range="0–300 t/ha"
            hint={
              draft.application_map_file
                ? t(
                    '已配置空间施岩图：命中像元将采用图中空间速率覆盖此默认剂量',
                    'Spatial dose map set: gridded rate_t_ha overrides this uniform fallback',
                  )
                : undefined
            }
          >
            <NumberInput
              min={0}
              max={500}
              step={1}
              value={draft.rate_t_ha}
              disabled={disabled || saving}
              onChange={(e) => {
                const v = Number(e.target.value);
                if (Number.isFinite(v)) patch({ rate_t_ha: v });
              }}
            />
          </Field>
          <Field
            label={t('施岩年积日 (DOY)', 'Application DOY')}
            range="1–365"
            hint={doyToMonthDay(draft.apply_day_of_year, en)}
          >
            <NumberInput
              min={1}
              max={365}
              step={1}
              value={draft.apply_day_of_year}
              disabled={disabled || saving}
              onChange={(e) => {
                const v = Math.trunc(Number(e.target.value));
                if (Number.isFinite(v)) patch({ apply_day_of_year: Math.max(1, Math.min(365, v)) });
              }}
            />
          </Field>
          <Field label={t('耕作混匀深度', 'Tillage mixing depth')} unit="m" range="0.01–0.50 m">
            <NumberInput
              min={0.01}
              max={1.0}
              step={0.01}
              value={draft.tillage_depth_m}
              disabled={disabled || saving}
              onChange={(e) => {
                const v = Number(e.target.value);
                if (Number.isFinite(v) && v > 0) patch({ tillage_depth_m: v });
              }}
            />
          </Field>
          {draft.application_mode === 'schedule' && (
            <Field
              label={t('年积日-剂量日程表 (DOY:t/ha)', 'DOY:Rate Schedule')}
              hint={t(
                '逗号分隔多组「DOY:t/ha」，如 115:25, 280:25',
                'Comma-separated DOY:rate_t_ha pairs, e.g. 115:25, 280:25',
              )}
            >
              <Input
                value={scheduleText}
                disabled={disabled || saving}
                placeholder="115:25, 280:25"
                onChange={(e) => setScheduleText(e.target.value)}
              />
            </Field>
          )}
          {draft.application_mode !== 'once' && (
            <Field
              label={t('限定施岩年份（可选）', 'Restricted application years (optional)')}
              hint={t(
                '留空表示所有年份均施；填逗号分隔年份如 2020, 2022, 2024',
                'Leave blank for all years; comma-separated years filter annual/continuous/schedule',
              )}
            >
              <Input
                value={yearsText}
                disabled={disabled || saving}
                placeholder="2020, 2022, 2024"
                onChange={(e) => setYearsText(e.target.value)}
              />
            </Field>
          )}
          <Field label={t('仅在农田像元施岩', 'Cropland patches only')}>
            <Select
              value={draft.cropland_only ? 'true' : 'false'}
              disabled={disabled || saving}
              onChange={(e) => patch({ cropland_only: e.target.value === 'true' })}
            >
              <option value="false">{t('所有陆面像元', 'All vegetated/land patches')}</option>
              <option value="true">
                {t('仅农田 / CFT 像元（跳过林草）', 'Cropland / CFT patches only')}
              </option>
            </Select>
          </Field>
          <Field
            label={t('初始表层 pH 上限阈值', 'Max initial surface pH')}
            hint={t(
              '高于此 pH 的碱性斑块自动跳过施岩（留空不限）',
              'Skip patches initially above this pH (blank = no cap)',
            )}
          >
            <Input
              type="number"
              step={0.1}
              value={draft.max_initial_ph ?? ''}
              disabled={disabled || saving}
              placeholder={t('例如 7.5', 'e.g. 7.5')}
              onChange={(e) => {
                const raw = e.target.value.trim();
                if (!raw) patch({ max_initial_ph: null });
                else {
                  const v = Number(raw);
                  if (Number.isFinite(v)) patch({ max_initial_ph: v });
                }
              }}
            />
          </Field>
          <Field
            label={t('自定义允许地类号（可选）', 'Allowed landtype IDs (optional)')}
            hint={t(
              '逗号分隔 IGBP/USGS 整数代码，如 12, 14',
              'Comma-separated IGBP/USGS codes, e.g. 12, 14',
            )}
          >
            <Input
              value={landtypesText}
              disabled={disabled || saving}
              placeholder="12, 14"
              onChange={(e) => setLandtypesText(e.target.value)}
            />
          </Field>
        </div>
        <Field
          label={t(
            '空间差异化施岩图 NetCDF（可选）',
            'Spatial application dose map NetCDF (optional)',
          )}
          hint={t(
            `含 rate_t_ha(lat,lon)；若该图已按农田占比加权，请关闭「仅在农田像元施岩」以免在 PFT/PC 模式下双重乘算。默认可填 ${doseMapHint}`,
            `Contains rate_t_ha(lat,lon). If already weighted by cropland fraction, disable "Apply on cropland patches only" to avoid double-scaling in PFT/PC mode. Prepared dataset: ${doseMapHint}`,
          )}
        >
          <div className="browse-input">
            <Input
              value={draft.application_map_file ?? ''}
              disabled={disabled || saving}
              placeholder={doseMapHint}
              onChange={(e) => patch({ application_map_file: e.target.value || null })}
            />
            <Button
              disabled={disabled || saving}
              onClick={() => void pickFileTo('cdr-app-map', 'application_map_file')}
            >
              {t('选择…', 'Browse…')}
            </Button>
            <Button
              disabled={disabled || saving}
              onClick={() => patch({ application_map_file: doseMapHint })}
            >
              {t('用预备农田施岩图', 'Use prepared map')}
            </Button>
            {draft.application_map_file && (
              <Button
                disabled={disabled || saving}
                onClick={() => patch({ application_map_file: null })}
              >
                {t('清除', 'Clear')}
              </Button>
            )}
          </div>
        </Field>

        {/* 3. Soil Chemistry, Spatial Datasets & Biogeochemical Couplings */}
        <h3>
          {t('3. 土壤化学、空间数据集与耦合开关', '3. Soil Chemistry, Spatial Data & Couplings')}
        </h3>
        <div className="form-grid">
          <Field label={t('交换缓冲机制', 'Soil buffering model')}>
            <Select
              value={draft.buffer_mode}
              disabled={disabled || saving}
              onChange={(e) => patch({ buffer_mode: e.target.value })}
            >
              <option value="cec_appelo">
                {t('CEC Appelo（推荐：动态碱度-交换位点）', 'CEC Appelo (recommended)')}
              </option>
              <option value="cec_gaines_thomas">CEC Gaines-Thomas</option>
              <option value="beerling_logistic">
                {t('Beerling 经验 Logistic', 'Beerling Logistic')}
              </option>
            </Select>
          </Field>
          <Field label={t('含水量反应修正', 'Moisture / wetting scaling')}>
            <Select
              value={draft.wetting_mode}
              disabled={disabled || saving}
              onChange={(e) => patch({ wetting_mode: e.target.value })}
            >
              <option value="pore_scale">
                {t('孔隙尺度 Anand（推荐）', 'Pore-scale Anand (recommended)')}
              </option>
              <option value="power_law">{t('经典幂律含水量', 'Power-law volumetric')}</option>
            </Select>
          </Field>
          <Field label={t('pH-氮循环耦合 (NOx/NH3)', 'pH-N cycle coupling (NOx/NH3)')}>
            <Select
              value={draft.enable_n_ph_coupling ? 'true' : 'false'}
              disabled={disabled || saving}
              onChange={(e) => patch({ enable_n_ph_coupling: e.target.value === 'true' })}
            >
              <option value="true">{t('开启', 'Enabled')}</option>
              <option value="false">{t('关闭', 'Disabled')}</option>
            </Select>
          </Field>
          <Field label={t('pH-有机碳 (SOC) 缩放', 'pH-SOC decomposition scaling')}>
            <Select
              value={draft.enable_soc_ph_scaling ? 'true' : 'false'}
              disabled={disabled || saving}
              onChange={(e) => patch({ enable_soc_ph_scaling: e.target.value === 'true' })}
            >
              <option value="true">
                {t('开启（钟型 pH 响应 + Ca 桥稳定）', 'Enabled (bell curve + Ca-SOC)')}
              </option>
              <option value="false">{t('关闭', 'Disabled')}</option>
            </Select>
          </Field>
          <Field label={t('河湖-海洋碳酸盐路由', 'River-ocean carbonate export')}>
            <Select
              value={draft.river_enabled ? 'true' : 'false'}
              disabled={disabled || saving}
              onChange={(e) => patch({ river_enabled: e.target.value === 'true' })}
            >
              <option value="false">
                {t('关闭（仅计算土壤风化）', 'Disabled (soil ERW only)')}
              </option>
              <option value="true">
                {t('开启（追迹脱气与方解石沉淀损失）', 'Enabled (degassing & CaCO3 loss)')}
              </option>
            </Select>
          </Field>
        </div>

        <Field
          label={t(
            'SoilGrids v2 250 m 原始目录（可选，未设下方网格文件时读取）',
            'SoilGrids v2 250 m directory (optional, used when gridded files below are unset)',
          )}
          hint={t(
            '目录内直接包含 phh2o_*_mean_250m.nc 与 cec_*_mean_250m.nc 文件（如 /shr04/Datasets/Ancillary/soil/v2/reprojection/nc/250m）；若下方指定了 pH/CEC 网格文件则优先生效。',
            'Directory containing phh2o_*_mean_250m.nc & cec_*_mean_250m.nc directly (e.g. /shr04/Datasets/Ancillary/soil/v2/reprojection/nc/250m); explicit soil pH/CEC files below take precedence.',
          )}
        >
          <div className="browse-input">
            <Input
              value={draft.soilgrids_dir ?? ''}
              disabled={disabled || saving}
              placeholder="/shr04/Datasets/Ancillary/soil/v2/reprojection/nc/250m"
              onChange={(e) => patch({ soilgrids_dir: e.target.value || null })}
            />
            <Button disabled={disabled || saving} onClick={() => void pickSoilGridsDir()}>
              {t('选择目录…', 'Folder…')}
            </Button>
            {draft.soilgrids_dir && (
              <Button disabled={disabled || saving} onClick={() => patch({ soilgrids_dir: null })}>
                {t('清除', 'Clear')}
              </Button>
            )}
          </div>
        </Field>

        <Field
          label={t('预聚合土壤初始 pH 与 CEC 网格 NetCDF', 'Pre-gridded Soil pH & CEC NetCDF')}
          hint={t(
            `从 250 m 降采样至 0.5°：${soilGridsNcHint}`,
            `Aggregated 0.5° global grid: ${soilGridsNcHint}`,
          )}
        >
          <div className="browse-input">
            <Input
              value={draft.soil_ph_file ?? ''}
              disabled={disabled || saving}
              placeholder={soilGridsNcHint}
              onChange={(e) => patch({ soil_ph_file: e.target.value || null })}
            />
            <Button
              disabled={disabled || saving}
              onClick={() => void pickFileTo('cdr-soil-ph', 'soil_ph_file')}
            >
              {t('选择…', 'Browse…')}
            </Button>
            <Button
              disabled={disabled || saving}
              onClick={() => patch({ soil_ph_file: soilGridsNcHint, cec_file: soilGridsNcHint })}
            >
              {t('填入本机 0.5° SoilGrids', 'Use local SoilGrids')}
            </Button>
          </div>
        </Field>

        <Field
          label={t('空间 CEC 文件（可与上方同文件）', 'Spatial CEC NetCDF (can share file above)')}
        >
          <div className="browse-input">
            <Input
              value={draft.cec_file ?? ''}
              disabled={disabled || saving}
              placeholder={soilGridsNcHint}
              onChange={(e) => patch({ cec_file: e.target.value || null })}
            />
            <Button
              disabled={disabled || saving}
              onClick={() => void pickFileTo('cdr-soil-cec', 'cec_file')}
            >
              {t('选择…', 'Browse…')}
            </Button>
            {draft.cec_file && (
              <Button disabled={disabled || saving} onClick={() => patch({ cec_file: null })}>
                {t('清除', 'Clear')}
              </Button>
            )}
          </div>
        </Field>

        <Field
          label={t(
            '河湖冷启动背景水化学 NetCDF（GLORICH）',
            'River cold-start background chemistry NetCDF (GLORICH)',
          )}
          hint={t(
            `full_solute 模式下用于河湖水体 t=0 冷启动赋初值（含 bg_alk/dic/ca/mg_mol_l）：${glorichNcHint}`,
            `Seeds river cold-start pools at t=0 under full_solute (bg_alk/dic/ca/mg_mol_l): ${glorichNcHint}`,
          )}
        >
          <div className="browse-input">
            <Input
              value={draft.background_file ?? ''}
              disabled={disabled || saving}
              placeholder={glorichNcHint}
              onChange={(e) => patch({ background_file: e.target.value || null })}
            />
            <Button
              disabled={disabled || saving}
              onClick={() => void pickFileTo('cdr-glorich-bg', 'background_file')}
            >
              {t('选择…', 'Browse…')}
            </Button>
            <Button
              disabled={disabled || saving}
              onClick={() => patch({ background_file: glorichNcHint, river_enabled: true })}
            >
              {t('填入本机 GLORICH', 'Use local GLORICH')}
            </Button>
            {draft.background_file && (
              <Button
                disabled={disabled || saving}
                onClick={() => patch({ background_file: null })}
              >
                {t('清除', 'Clear')}
              </Button>
            )}
          </div>
        </Field>

        {/* 4. Advanced Chemistry & River Parameters */}
        <Advanced
          action="cdr-advanced-params"
          title={t(
            '高级动力学、酸碱与河湖专家参数',
            'Advanced Kinetics, Acidity & River Chemistry Parameters',
          )}
        >
          <div className="form-grid">
            <Field label={t('野外风化折减系数', 'Field weathering factor')} range="0.01–1">
              <NumberInput
                step={0.01}
                value={draft.field_factor}
                disabled={disabled || saving}
                onChange={(e) => {
                  const v = Number(e.target.value);
                  if (Number.isFinite(v) && v > 0) patch({ field_factor: v });
                }}
              />
            </Field>
            <Field
              label={t('表面粗糙度指数 (D−2)', 'Roughness excess exponent (fractal_dim)')}
              range="0.0–0.99"
              hint={t(
                '颗粒缩核表面积修正指数（默认 0.33），须处于 [0, 1)',
                'Shrinking-core surface roughness exponent in [0, 1), default 0.33',
              )}
            >
              <NumberInput
                min={0}
                max={0.99}
                step={0.01}
                value={draft.fractal_dim}
                disabled={disabled || saving}
                onChange={(e) => {
                  const v = Number(e.target.value);
                  if (Number.isFinite(v)) patch({ fractal_dim: v });
                }}
              />
            </Field>
            <Field label={t('单点默认土壤 pH', 'Fallback default soil pH')}>
              <NumberInput
                step={0.1}
                value={draft.default_soil_ph}
                disabled={disabled || saving}
                onChange={(e) => {
                  const v = Number(e.target.value);
                  if (Number.isFinite(v)) patch({ default_soil_ph: v });
                }}
              />
            </Field>
            <Field label={t('单点默认质地', 'Fallback soil texture')}>
              <Select
                value={draft.default_texture}
                disabled={disabled || saving}
                onChange={(e) => patch({ default_texture: e.target.value })}
              >
                <option value="sand">{t('砂土 (sand)', 'Sand')}</option>
                <option value="loam">{t('壤土 (loam)', 'Loam')}</option>
                <option value="clay">{t('黏土 (clay)', 'Clay')}</option>
              </Select>
            </Field>
            <Field label={t('孔隙混合系数 α', 'Pore mixing α')} range="0–1">
              <NumberInput
                step={0.05}
                value={draft.pore_mixing_alpha}
                disabled={disabled || saving}
                onChange={(e) => {
                  const v = Number(e.target.value);
                  if (Number.isFinite(v)) patch({ pore_mixing_alpha: v });
                }}
              />
            </Field>
            <Field label={t('实验室水土比 (g/g)', 'Lab soil:water ratio')}>
              <NumberInput
                step={0.5}
                value={draft.lab_ph_water_ratio}
                disabled={disabled || saving}
                onChange={(e) => {
                  const v = Number(e.target.value);
                  if (Number.isFinite(v) && v > 0) patch({ lab_ph_water_ratio: v });
                }}
              />
            </Field>
            <Field label={t('方解石超饱和阈值 Ω_crit', 'River calcite Ω_crit')}>
              <NumberInput
                step={0.5}
                value={draft.omega_crit}
                disabled={disabled || saving}
                onChange={(e) => {
                  const v = Number(e.target.value);
                  if (Number.isFinite(v) && v > 0) patch({ omega_crit: v });
                }}
              />
            </Field>
            <Field label={t('入海表层温度', 'Ocean surface temp')} unit="°C">
              <NumberInput
                step={0.5}
                value={draft.ocean_temp_c}
                disabled={disabled || saving}
                onChange={(e) => {
                  const v = Number(e.target.value);
                  if (Number.isFinite(v)) patch({ ocean_temp_c: v });
                }}
              />
            </Field>
            <Field label={t('入海盐度', 'Ocean salinity')} unit="PSU">
              <NumberInput
                step={0.5}
                value={draft.ocean_salinity_psu}
                disabled={disabled || saving}
                onChange={(e) => {
                  const v = Number(e.target.value);
                  if (Number.isFinite(v)) patch({ ocean_salinity_psu: v });
                }}
              />
            </Field>
            <Field label={t('Ca-SOC 稳定化', 'Ca-SOC stabilization')}>
              <Select
                value={draft.enable_soc_ca_stabilization ? 'true' : 'false'}
                disabled={disabled || saving}
                onChange={(e) => patch({ enable_soc_ca_stabilization: e.target.value === 'true' })}
              >
                <option value="true">{t('开启', 'Enabled')}</option>
                <option value="false">{t('关闭', 'Disabled')}</option>
              </Select>
            </Field>
            <Field label={t('河道允许吸收大气 CO2', 'Allow river CO2 ingassing')}>
              <Select
                value={draft.allow_river_ingassing ? 'true' : 'false'}
                disabled={disabled || saving}
                onChange={(e) => patch({ allow_river_ingassing: e.target.value === 'true' })}
              >
                <option value="false">{t('关闭（保守，仅脱气）', 'Off (degassing only)')}</option>
                <option value="true">{t('开启', 'Enabled')}</option>
              </Select>
            </Field>
            <Field label={t('河道方解石沉淀惩罚', 'River CaCO3 precipitation')}>
              <Select
                value={draft.enable_calcite_precip ? 'true' : 'false'}
                disabled={disabled || saving}
                onChange={(e) => patch({ enable_calcite_precip: e.target.value === 'true' })}
              >
                <option value="true">{t('开启', 'Enabled')}</option>
                <option value="false">{t('关闭', 'Disabled')}</option>
              </Select>
            </Field>
          </div>
        </Advanced>
      </div>

      <div className="button-row cdr-settings-footer">
        <ActionButton
          action="cdr-settings-save"
          kind="commit"
          label={saving ? t('正在保存…', 'Saving…') : t('保存 CDR 配置', 'Save CDR Settings')}
          disabled={disabled || saving}
          run={save}
        />
        <ActionButton
          action="cdr-settings-cancel"
          label={t('取消', 'Cancel')}
          disabled={saving}
          run={onClose}
        />
      </div>
    </Dialog>
  );
}

function PsdCurveSvg({ preview, en }: { preview: CdrPsdPreview; en: boolean }) {
  const bins = preview.bins;
  const minD = Math.max(0.5, bins[0]?.diameter_um ?? 1);
  const maxD = Math.max(minD * 10, bins[bins.length - 1]?.diameter_um ?? 1000);
  const logMin = Math.log10(minD);
  const logSpan = Math.max(0.1, Math.log10(maxD) - logMin);

  const w = 480;
  const h = 110;
  const padL = 34;
  const padR = 12;
  const padT = 10;
  const padB = 22;
  const plotW = w - padL - padR;
  const plotH = h - padT - padB;

  const toX = (d: number) => padL + ((Math.log10(Math.max(minD, d)) - logMin) / logSpan) * plotW;
  const toY = (pct: number) => padT + ((100 - Math.max(0, Math.min(100, pct))) / 100) * plotH;

  const pts = bins.map(
    (b) => `${toX(b.diameter_um).toFixed(1)},${toY(b.cumulative_pct).toFixed(1)}`,
  );
  const polyline = pts.join(' ');
  const p80Y = toY(80);
  const p80X = toX(preview.p80_um);

  return (
    <svg
      viewBox={`0 0 ${w} ${h}`}
      style={{ width: '100%', maxHeight: '120px', display: 'block' }}
      role="img"
      aria-label={en ? 'Cumulative particle size distribution curve' : '颗粒粒径累积百分比曲线'}
    >
      <line
        x1={padL}
        y1={padT}
        x2={padL}
        y2={padT + plotH}
        stroke="currentColor"
        strokeOpacity={0.25}
      />
      <line
        x1={padL}
        y1={padT + plotH}
        x2={padL + plotW}
        y2={padT + plotH}
        stroke="currentColor"
        strokeOpacity={0.25}
      />
      <line
        x1={padL}
        y1={p80Y}
        x2={padL + plotW}
        y2={p80Y}
        stroke="#f58518"
        strokeDasharray="3 3"
        strokeOpacity={0.65}
      />
      <circle cx={p80X} cy={p80Y} r={3.5} fill="#f58518" />
      <polyline fill="none" stroke="#2466b2" strokeWidth={2} points={polyline} />
      {bins.map((b, idx) => (
        <circle
          key={idx}
          cx={toX(b.diameter_um)}
          cy={toY(b.cumulative_pct)}
          r={2.2}
          fill="#2466b2"
        />
      ))}
      <text
        x={padL - 4}
        y={padT + 8}
        textAnchor="end"
        fontSize="9"
        fill="currentColor"
        opacity={0.65}
      >
        100%
      </text>
      <text x={padL - 4} y={p80Y + 3} textAnchor="end" fontSize="9" fill="#f58518">
        80%
      </text>
      <text
        x={padL - 4}
        y={padT + plotH}
        textAnchor="end"
        fontSize="9"
        fill="currentColor"
        opacity={0.65}
      >
        0%
      </text>
      <text x={padL} y={h - 5} textAnchor="start" fontSize="9" fill="currentColor" opacity={0.65}>
        {minD.toFixed(0)} µm
      </text>
      <text
        x={padL + plotW}
        y={h - 5}
        textAnchor="end"
        fontSize="9"
        fill="currentColor"
        opacity={0.65}
      >
        {maxD.toFixed(0)} µm
      </text>
    </svg>
  );
}
