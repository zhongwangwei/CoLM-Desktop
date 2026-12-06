import { useEffect, useMemo, useReducer, useState } from 'react';
import { Button, Card, Field, Input, Notice, Select } from '../../components/ui';
import { ActionButton } from '../../components/ActionButton';
import { invokeJson } from '../../lib/ipc';
import {
  CDR_SOIL_DEPTHS_LABEL,
  controlCloneDestDir,
  type CdrCloneControlResponse,
  type CdrSummaryKpis,
  type CdrSummaryResponse,
  type CdrSummarySeries,
} from '../cases/cdr-model';

export interface CdrLedgerDisplayMetrics {
  appliedRockText: string;
  dissolvedRockText: string;
  dissolvedPctText: string;
  netSoilCo2Text: string;
  leachTaText: string;
  leachDicText: string;
  riverLossText: string;
  oceanNetCdrText: string;
  captureRatioText: string;
  deltaPhText: string;
}

export interface CdrRiskStatus {
  calciteRisk: boolean;
  nh3Risk: boolean;
  maxOmega: number;
  meanNh3Pct: number;
}

export function formatCdrLedgerMetrics(
  kpis: CdrSummaryKpis,
  hasRiver: boolean,
  en: boolean,
): CdrLedgerDisplayMetrics {
  const riverLoss = kpis.river_degas_t_co2 + kpis.river_precip_t_co2;
  const deltaPh =
    kpis.latest_ph_pw != null && kpis.latest_ph_lab != null
      ? kpis.latest_ph_lab - kpis.latest_ph_pw
      : null;
  return {
    appliedRockText: `${kpis.applied_rock_t_ha.toFixed(1)} t/ha`,
    dissolvedRockText: `${kpis.dissolved_rock_t_ha.toFixed(2)} t/ha`,
    dissolvedPctText: `${kpis.dissolved_pct.toFixed(1)}%`,
    netSoilCo2Text: `${kpis.net_soil_co2_t_ha.toFixed(2)} t CO₂/ha`,
    leachTaText: `${kpis.leach_ta_kmol_ha.toFixed(2)} kmol/ha`,
    leachDicText: `${kpis.leach_dic_t_co2_ha.toFixed(2)} t CO₂/ha`,
    riverLossText: hasRiver ? `${riverLoss.toFixed(2)} t CO₂` : en ? 'Soil-only run' : '仅土壤过程',
    oceanNetCdrText: hasRiver
      ? `${kpis.ocean_net_cdr_t_co2.toFixed(2)} t CO₂`
      : `${kpis.net_soil_co2_t_ha.toFixed(2)} t CO₂/ha`,
    captureRatioText: `${kpis.capture_ratio_tco2_per_trock.toFixed(3)} t CO₂/t rock`,
    deltaPhText: deltaPh != null ? `${deltaPh >= 0 ? '+' : ''}${deltaPh.toFixed(2)}` : '—',
  };
}

export function cdrRiskFlags(kpis: CdrSummaryKpis, hasRiver: boolean): CdrRiskStatus {
  const maxOmega = Number.isFinite(kpis.max_omega_calcite) ? kpis.max_omega_calcite : 0;
  const meanNh3 = Number.isFinite(kpis.mean_nh3_frac) ? kpis.mean_nh3_frac : 0;
  return {
    calciteRisk: hasRiver && maxOmega > 5.0,
    nh3Risk: meanNh3 > 0.05,
    maxOmega,
    meanNh3Pct: meanNh3 * 100.0,
  };
}

export function cdrRiverCardMeta(
  hasRiver: boolean,
  pairedControl: boolean,
  en: boolean,
): {
  soilLabel: string;
  riverLabel: string;
  oceanLabel: string;
  oceanSub: (captureRatioText: string) => string;
} {
  if (!hasRiver) {
    return {
      soilLabel: pairedControl
        ? en
          ? 'Net Soil ERW CO₂ Drawdown (Δ vs Control)'
          : '土壤 ERW 净碳汇增量 (Δ)'
        : en
          ? 'Net Soil CO₂ Drawdown'
          : '土壤风化净碳汇',
      riverLabel: en ? 'River Transport Losses' : '河道传输损失',
      oceanLabel: en ? 'Capture Efficiency' : '风化捕获效率',
      oceanSub: () => (en ? 't CO₂ per tonne rock applied' : '每吨岩石捕获 CO₂ 当量'),
    };
  }
  if (pairedControl) {
    return {
      soilLabel: en ? 'Net Soil ERW CO₂ Drawdown (Δ vs Control)' : '土壤 ERW 净碳汇增量 (Δ)',
      riverLabel: en ? 'River ERW Transport Losses (Δ vs Control)' : '河道 ERW 传输损失增量 (Δ)',
      oceanLabel: en ? 'Net Ocean ERW CDR (ERW − Control)' : '入海 ERW 净负排放（处理组 − 对照组）',
      oceanSub: (captureRatioText) => `${en ? 'Soil yield' : '土壤捕获率'}: ${captureRatioText}`,
    };
  }
  return {
    soilLabel: en ? 'Net Soil CO₂ Drawdown' : '土壤风化净碳汇',
    riverLabel: en ? 'River Fluxes (incl. background)' : '河道传输通量（含背景）',
    oceanLabel: en
      ? 'Gross Ocean Alkalinity Export (incl. background)'
      : '入海总碱度等效碳（含天然背景）',
    oceanSub: () =>
      en
        ? 'Gross full_solute export; pair a zero-rock Control run for net ERW CDR'
        : '单次全量溶质口径；须配对无施岩对照组相减核算 ERW 净移除',
  };
}

export function selectPhLayerSeries(
  series: CdrSummarySeries,
  layerIndex: number,
): { pw: (number | null)[]; lab: (number | null)[] } {
  if (
    layerIndex >= 0 &&
    series.ph_pw_layers &&
    series.ph_lab_layers &&
    layerIndex < series.ph_pw_layers.length &&
    layerIndex < series.ph_lab_layers.length
  ) {
    return {
      pw: series.ph_pw_layers[layerIndex],
      lab: series.ph_lab_layers[layerIndex],
    };
  }
  return { pw: series.ph_pw, lab: series.ph_lab };
}

export function buildPhPathSegments(
  arr: (number | null)[],
  toX: (i: number) => number,
  toY: (v: number) => number,
): { path: string; singlePoints: { x: number; y: number }[] } {
  const pathParts: string[] = [];
  const singlePoints: { x: number; y: number }[] = [];
  let run: { x: number; y: number }[] = [];

  const flushRun = () => {
    if (run.length === 1) {
      singlePoints.push(run[0]);
    } else if (run.length >= 2) {
      pathParts.push(
        run
          .map((pt, idx) => `${idx === 0 ? 'M' : 'L'}${pt.x.toFixed(1)},${pt.y.toFixed(1)}`)
          .join(' '),
      );
    }
    run = [];
  };

  for (let i = 0; i < arr.length; i++) {
    const v = arr[i];
    const x = toX(i);
    if (typeof v === 'number' && Number.isFinite(v) && Number.isFinite(x)) {
      run.push({ x, y: toY(v) });
    } else {
      flushRun();
    }
  }
  flushRun();

  return { path: pathParts.join(' '), singlePoints };
}

export type CdrLoadState = {
  runDir: string;
  response: CdrSummaryResponse | null;
  error: string;
};

export type CdrPanelView =
  | { kind: 'hidden' }
  | { kind: 'error'; message: string }
  | { kind: 'ready'; summary: CdrSummaryResponse };

export function resolveCdrPanelView(state: CdrLoadState, activeRunDir: string): CdrPanelView {
  if (!activeRunDir || state.runDir !== activeRunDir) {
    return { kind: 'hidden' };
  }
  if (state.error) {
    return { kind: 'error', message: state.error };
  }
  if (!state.response?.available || !state.response.kpis || !state.response.series) {
    return { kind: 'hidden' };
  }
  return { kind: 'ready', summary: state.response };
}

type Props = {
  runDir: string;
  caseDir: string;
  en: boolean;
  disabled?: boolean;
};

export interface CdrPairingState {
  activeControlDir: string;
  pairError: string;
}

export type CdrPairingAction =
  | { type: 'reset_run' }
  | { type: 'apply'; controlDir: string }
  | { type: 'clear' }
  | { type: 'paired_success' }
  | { type: 'paired_error'; error: string };

export function controlCloneParams(
  runDir: string,
  caseDir: string,
): { sourceDir: string; destDir: string } | null {
  const sourceDir = (runDir || caseDir).trim();
  const baseDir = (caseDir || runDir).trim();
  if (!sourceDir || !baseDir) return null;
  return {
    sourceDir,
    destDir: controlCloneDestDir(baseDir),
  };
}

export function reduceCdrPairingState(
  state: CdrPairingState,
  action: CdrPairingAction,
): CdrPairingState {
  switch (action.type) {
    case 'reset_run':
    case 'clear':
      return { activeControlDir: '', pairError: '' };
    case 'apply':
      return { activeControlDir: action.controlDir, pairError: '' };
    case 'paired_success':
      return state.pairError ? { ...state, pairError: '' } : state;
    case 'paired_error':
      return { activeControlDir: '', pairError: action.error };
  }
}

export default function CdrResultsPanel({ runDir, caseDir, en, disabled = false }: Props) {
  const tr = (zh: string, english: string) => (en ? english : zh);
  const [loadState, setLoadState] = useState<CdrLoadState>({
    runDir: '',
    response: null,
    error: '',
  });
  const [layerIndex, setLayerIndex] = useState<number>(-1);
  const [cloneNotice, setCloneNotice] = useState('');
  const [cloneError, setCloneError] = useState('');
  const [controlDraft, setControlDraft] = useState('');
  const [pairing, dispatchPairing] = useReducer(reduceCdrPairingState, {
    activeControlDir: '',
    pairError: '',
  });
  const { activeControlDir, pairError } = pairing;

  useEffect(() => {
    setCloneNotice('');
    setCloneError('');
    setLayerIndex(-1);
    dispatchPairing({ type: 'reset_run' });
    setControlDraft('');
  }, [runDir]);

  useEffect(() => {
    if (!runDir) {
      setLoadState({ runDir: '', response: null, error: '' });
      return;
    }
    if (!activeControlDir) {
      setLoadState((prev) =>
        prev.runDir === runDir ? prev : { runDir, response: null, error: '' },
      );
    }
    let live = true;
    invokeJson<CdrSummaryResponse>('cdr_summary', {
      caseDir: runDir,
      ...(activeControlDir ? { controlDir: activeControlDir } : {}),
    })
      .then((res) => {
        if (live) {
          setLoadState({ runDir, response: res, error: '' });
          if (activeControlDir) {
            dispatchPairing({ type: 'paired_success' });
          }
        }
      })
      .catch((err) => {
        if (live) {
          if (activeControlDir) {
            dispatchPairing({ type: 'paired_error', error: String(err) });
          } else {
            setLoadState({ runDir, response: null, error: String(err) });
          }
        }
      });
    return () => {
      live = false;
    };
  }, [runDir, activeControlDir]);

  const view = resolveCdrPanelView(loadState, runDir);

  const phSeries = useMemo(() => {
    if (view.kind !== 'ready' || !view.summary.series) {
      return { pw: [] as (number | null)[], lab: [] as (number | null)[] };
    }
    return selectPhLayerSeries(view.summary.series, layerIndex);
  }, [view, layerIndex]);

  if (view.kind === 'hidden') {
    return null;
  }

  if (view.kind === 'error') {
    return (
      <Card
        title={tr(
          '增强岩石风化与负排放碳账本（CDR / ERW）',
          'Enhanced Rock Weathering & CDR Ledger',
        )}
      >
        <Notice tone="error">
          {tr(
            `读取 CDR 碳账本汇总失败：${view.message}`,
            `Failed to read CDR carbon ledger summary: ${view.message}`,
          )}
        </Notice>
      </Card>
    );
  }

  const summary = view.summary;
  const kpis = summary.kpis!;
  const hasRiver = !!summary.has_river;
  const pairedControl = !!summary.paired_control;
  const ledger = formatCdrLedgerMetrics(kpis, hasRiver, en);
  const cardMeta = cdrRiverCardMeta(hasRiver, pairedControl, en);
  const risk = cdrRiskFlags(kpis, hasRiver);
  const nLayers = summary.layered ? (summary.series!.ph_pw_layers?.length ?? 0) : 0;

  return (
    <Card
      title={tr('增强岩石风化与负排放碳账本（CDR / ERW）', 'Enhanced Rock Weathering & CDR Ledger')}
      description={tr(
        `已读取 ${summary.files ?? 1} 个 _cdr_hist_ 诊断文件；完整串联土壤溶解、淋溶碱度、氮循环副效应与河湖-海洋端碳汇。`,
        `Aggregated across ${summary.files ?? 1} _cdr_hist_ diagnostic file(s): rock dissolution, TA/DIC leaching, N-cycle side effects, and river-ocean accounting.`,
      )}
    >
      {/* Paired Zero-Rock Control Selector */}
      <div
        style={{
          display: 'flex',
          flexWrap: 'wrap',
          gap: '8px',
          alignItems: 'center',
          marginBottom: '10px',
          padding: '8px 10px',
          borderRadius: 'var(--r-md)',
          border: '1px solid var(--border)',
          background: 'var(--elevated)',
        }}
      >
        <span style={{ fontSize: '12px', fontWeight: 500 }}>
          {tr('配对零施岩对照组（ERW − Control）', 'Zero-Rock Control Baseline')}
        </span>
        <div style={{ flex: '1 1 240px', minWidth: '180px' }}>
          <Input
            value={controlDraft}
            disabled={disabled}
            placeholder={caseDir ? controlCloneDestDir(caseDir) : ''}
            onChange={(e) => setControlDraft(e.target.value)}
          />
        </div>
        <Button
          disabled={disabled}
          onClick={() => {
            const target = (
              controlDraft.trim() || (caseDir ? controlCloneDestDir(caseDir) : '')
            ).trim();
            if (target) {
              setControlDraft(target);
              dispatchPairing({ type: 'apply', controlDir: target });
            }
          }}
        >
          {tr('按对照核算净值', 'Apply Control Δ')}
        </Button>
        {pairedControl && (
          <Button
            disabled={disabled}
            onClick={() => {
              dispatchPairing({ type: 'clear' });
            }}
          >
            {tr('切回单算例总值', 'Clear Pairing')}
          </Button>
        )}
      </div>

      {pairError && (
        <Notice tone="error">
          {tr(`对照核算失败：${pairError}`, `Paired Control accounting failed: ${pairError}`)}
        </Notice>
      )}
      {hasRiver && !pairedControl && (
        <Notice tone="info">
          {tr(
            '当前为 full_solute 单算例全量口径：土壤风化与入海碱度均包含天然背景值。请克隆或填入零施岩对照组路径，核算真正的 ERW 净移除增量（Treatment − Control）。',
            'Single-run full_solute ledger reports gross totals including natural background alkalinity. Pair a zero-rock Control run above to compute net ERW CDR (Treatment − Control).',
          )}
        </Notice>
      )}
      {pairedControl && (
        <Notice tone="success">
          {tr(
            `已按对照组 ${summary.control_dir ?? activeControlDir} 差分（Treatment − Control）。${
              hasRiver &&
              kpis.gross_ocean_alk_cdr_t_co2 != null &&
              kpis.control_ocean_alk_cdr_t_co2 != null
                ? `处理组入海总值 ${kpis.gross_ocean_alk_cdr_t_co2.toFixed(2)} − 对照组 ${kpis.control_ocean_alk_cdr_t_co2.toFixed(2)} = ${kpis.ocean_net_cdr_t_co2.toFixed(2)} t CO₂。`
                : ''
            }`,
            `Paired against Control case ${summary.control_dir ?? activeControlDir} (Treatment − Control).${
              hasRiver &&
              kpis.gross_ocean_alk_cdr_t_co2 != null &&
              kpis.control_ocean_alk_cdr_t_co2 != null
                ? ` Gross ${kpis.gross_ocean_alk_cdr_t_co2.toFixed(2)} − Control ${kpis.control_ocean_alk_cdr_t_co2.toFixed(2)} = ${kpis.ocean_net_cdr_t_co2.toFixed(2)} t CO₂ net.`
                : ''
            }`,
          )}
        </Notice>
      )}

      {/* 4 Carbon Ledger KPI Cards */}
      <div
        style={{
          display: 'grid',
          gridTemplateColumns: 'repeat(auto-fit, minmax(175px, 1fr))',
          gap: '10px',
          marginBottom: '12px',
          marginTop: '8px',
        }}
      >
        <KpiBox
          label={tr('施岩与溶解率', 'Applied / Dissolved Rock')}
          value={ledger.dissolvedRockText}
          sub={`${tr('累计施岩', 'Applied')}: ${ledger.appliedRockText} (${ledger.dissolvedPctText})`}
        />
        <KpiBox
          label={cardMeta.soilLabel}
          value={ledger.netSoilCo2Text}
          sub={`TA: ${ledger.leachTaText} · DIC: ${ledger.leachDicText}`}
        />
        <KpiBox
          label={cardMeta.riverLabel}
          value={ledger.riverLossText}
          sub={
            hasRiver
              ? `${tr('脱气', 'Degas')}: ${kpis.river_degas_t_co2.toFixed(2)} · ${tr('沉淀', 'CaCO₃')}: ${kpis.river_precip_t_co2.toFixed(2)}`
              : tr('未启用河道路由', 'River routing disabled')
          }
        />
        <KpiBox
          label={cardMeta.oceanLabel}
          value={hasRiver ? ledger.oceanNetCdrText : ledger.captureRatioText}
          sub={cardMeta.oceanSub(ledger.captureRatioText)}
        />
      </div>

      {/* Soil pH & Environmental Risk Badges */}
      <div className="results-badges" style={{ marginBottom: '12px' }}>
        <span className="result-badge">
          {tr('末期原位 pH_pw', 'Final pH_pw')}:{' '}
          <strong>{kpis.latest_ph_pw != null ? kpis.latest_ph_pw.toFixed(2) : '—'}</strong>
        </span>
        <span className="result-badge">
          {tr('末期实验室 pH_lab', 'Final pH_lab')}:{' '}
          <strong>{kpis.latest_ph_lab != null ? kpis.latest_ph_lab.toFixed(2) : '—'}</strong>
          {` (Δ ${ledger.deltaPhText})`}
        </span>
        <span className="result-badge">
          {tr('平均 NOx 通量', 'Mean NOx')}:{' '}
          <strong>{kpis.mean_nox_flux.toExponential(2)} g N m⁻² s⁻¹</strong>
        </span>
        <span
          className="result-badge"
          style={risk.nh3Risk ? { background: '#fff3e0', color: '#9c4200' } : undefined}
        >
          {tr('平均游离 NH₃ 占比', 'Mean NH₃ frac')}: <strong>{risk.meanNh3Pct.toFixed(1)}%</strong>
          {risk.nh3Risk ? tr('（挥发偏高）', ' (High)') : ''}
        </span>
        {hasRiver && (
          <span
            className="result-badge"
            style={risk.calciteRisk ? { background: '#fdecea', color: '#a5281b' } : undefined}
          >
            {tr('河道峰值 Ω_calcite', 'Peak River Ω_calcite')}:{' '}
            <strong>{risk.maxOmega.toFixed(2)}</strong>
            {risk.calciteRisk ? tr('（CaCO₃ 再沉淀风险）', ' (Precip risk)') : ''}
          </span>
        )}
      </div>

      {risk.calciteRisk && (
        <Notice tone="warning">
          {tr(
            `河道方解石饱和指数 Ω 峰值达到 ${risk.maxOmega.toFixed(2)} (> 5.0)，存在次生 CaCO₃ 沉淀抵消碳汇风险，建议降低单次施岩强度或开启空间农田限额。`,
            `River calcite saturation peaked at Ω = ${risk.maxOmega.toFixed(2)} (> 5.0), indicating CaCO3 re-precipitation loss risk.`,
          )}
        </Notice>
      )}

      {/* Paired In-situ vs Lab pH Chart + 10-layer Selector */}
      <div
        style={{
          padding: '10px 12px',
          borderRadius: 'var(--r-md)',
          border: '1px solid var(--border)',
          background: 'var(--elevated)',
          marginBottom: '12px',
        }}
      >
        <div
          style={{
            display: 'flex',
            justifyContent: 'space-between',
            alignItems: 'center',
            gap: '10px',
            flexWrap: 'wrap',
            marginBottom: '8px',
          }}
        >
          <div>
            <strong style={{ fontSize: '13px' }}>
              {tr(
                '土壤原位 pH（CDR_SOIL_PH_PW）vs 实验室测定 pH（CDR_SOIL_PH_LAB）对比',
                'In-situ Porewater pH vs Simulated Lab Slurry pH',
              )}
            </strong>
          </div>
          {nLayers > 0 && (
            <div style={{ minWidth: '190px' }}>
              <Field label={tr('土层深度', 'Soil Layer')}>
                <Select
                  value={String(layerIndex)}
                  disabled={disabled}
                  onChange={(e) => setLayerIndex(Number(e.target.value))}
                >
                  <option value="-1">{tr('表层 / 剖面默认', 'Surface / Default')}</option>
                  {Array.from(
                    { length: Math.min(nLayers, CDR_SOIL_DEPTHS_LABEL.length) },
                    (_, i) => (
                      <option key={i} value={String(i)}>
                        {CDR_SOIL_DEPTHS_LABEL[i]}
                      </option>
                    ),
                  )}
                </Select>
              </Field>
            </div>
          )}
        </div>
        <PairedPhChartSvg time={summary.series!.time} pw={phSeries.pw} lab={phSeries.lab} en={en} />
      </div>

      {cloneNotice && <Notice tone="success">{cloneNotice}</Notice>}
      {cloneError && <Notice tone="error">{cloneError}</Notice>}

      <div className="button-row">
        <ActionButton
          action="cdr-results-clone-control"
          kind="commit"
          label={tr('一键复制无施岩对照算例 (Control)', 'Clone Zero-Rock Control Case')}
          disabled={disabled || !controlCloneParams(runDir, caseDir)}
          run={async () => {
            const params = controlCloneParams(runDir, caseDir);
            if (!params) return;
            setCloneNotice('');
            setCloneError('');
            try {
              const res = await invokeJson<CdrCloneControlResponse>('cdr_clone_control', {
                caseDir: params.sourceDir,
                destDir: params.destDir,
              });
              setControlDraft(res.control_dir);
              setCloneNotice(
                tr(
                  `已生成无施岩对照算例 ${res.case_name}（路径：${res.control_dir}）。运行该对照算例后，可直接在上方「配对零施岩对照组」填入路径并点击「按对照核算净值」。`,
                  `Created Control case ${res.case_name} at ${res.control_dir}. After running it, click "Apply Control Δ" above to compute ERW minus Control net deltas.`,
                ),
              );
            } catch (err) {
              setCloneError(String(err));
            }
          }}
        />
      </div>
    </Card>
  );
}

function KpiBox({ label, value, sub }: { label: string; value: string; sub: string }) {
  return (
    <div
      style={{
        padding: '10px 12px',
        borderRadius: 'var(--r-md)',
        border: '1px solid var(--border)',
        background: 'var(--surface)',
      }}
    >
      <div className="muted" style={{ fontSize: '11px', marginBottom: '4px' }}>
        {label}
      </div>
      <div style={{ fontSize: '18px', fontWeight: 600, lineHeight: 1.25 }}>{value}</div>
      <div className="muted" style={{ fontSize: '11px', marginTop: '4px' }}>
        {sub}
      </div>
    </div>
  );
}

export interface PhChartScale {
  hasData: boolean;
  yMin: number;
  yMax: number;
  ySpan: number;
  tMin: number;
  tMax: number;
  toX: (i: number) => number;
}

export function computePhChartScale(
  time: number[],
  pw: (number | null)[],
  lab: (number | null)[],
  plotW: number,
  padL: number,
): PhChartScale {
  const n = time.length;
  let minRaw = Infinity;
  let maxRaw = -Infinity;
  let tMin = Infinity;
  let tMax = -Infinity;

  for (let i = 0; i < n; i++) {
    const t = time[i];
    if (!Number.isFinite(t)) continue;
    if (t < tMin) tMin = t;
    if (t > tMax) tMax = t;
    const p = pw[i];
    if (typeof p === 'number' && Number.isFinite(p)) {
      if (p < minRaw) minRaw = p;
      if (p > maxRaw) maxRaw = p;
    }
    const l = lab[i];
    if (typeof l === 'number' && Number.isFinite(l)) {
      if (l < minRaw) minRaw = l;
      if (l > maxRaw) maxRaw = l;
    }
  }

  if (!Number.isFinite(minRaw) || !Number.isFinite(tMin)) {
    return {
      hasData: false,
      yMin: 0,
      yMax: 1,
      ySpan: 1,
      tMin: 0,
      tMax: 0,
      toX: () => padL + plotW / 2,
    };
  }

  const pad = Math.max(0.25, (maxRaw - minRaw) * 0.15);
  const yMin = Math.floor((minRaw - pad) * 10) / 10;
  const yMax = Math.ceil((maxRaw + pad) * 10) / 10;
  const ySpan = Math.max(0.2, yMax - yMin);
  const tSpan = tMax - tMin;

  const toX = (i: number): number => {
    const t = time[i];
    if (!Number.isFinite(t)) return Number.NaN;
    if (!(tSpan > 0)) return padL + plotW / 2;
    return padL + ((t - tMin) / tSpan) * plotW;
  };

  return { hasData: true, yMin, yMax, ySpan, tMin, tMax, toX };
}

function PairedPhChartSvg({
  time,
  pw,
  lab,
  en,
}: {
  time: number[];
  pw: (number | null)[];
  lab: (number | null)[];
  en: boolean;
}) {
  const w = 580;
  const h = 150;
  const padL = 40;
  const padR = 14;
  const padT = 12;
  const padB = 24;
  const plotW = w - padL - padR;
  const plotH = h - padT - padB;

  const scale = computePhChartScale(time, pw, lab, plotW, padL);
  if (!scale.hasData) {
    return (
      <p className="muted" style={{ margin: '6px 0' }}>
        {en ? 'No finite pH points recorded in this run.' : '本运行尚无有效土壤 pH 时间序列数据。'}
      </p>
    );
  }
  const { yMin, ySpan, tMin, tMax, toX } = scale;

  const n = time.length;
  const toY = (v: number) => padT + ((scale.yMax - v) / ySpan) * plotH;

  const pwSegs = buildPhPathSegments(pw.slice(0, n), toX, toY);
  const labSegs = buildPhPathSegments(lab.slice(0, n), toX, toY);
  const fmtDate = (unixSec: number) => {
    const d = new Date(unixSec * 1000);
    return Number.isNaN(d.getTime()) ? '' : d.toISOString().slice(0, 10);
  };

  return (
    <div>
      <svg
        viewBox={`0 0 ${w} ${h}`}
        style={{ width: '100%', maxHeight: '165px', display: 'block' }}
        role="img"
        aria-label={en ? 'In-situ and lab soil pH time series' : '土壤原位与实验室 pH 时序图'}
      >
        {[0, 0.5, 1].map((frac) => {
          const yVal = yMin + frac * ySpan;
          const y = toY(yVal);
          return (
            <g key={frac}>
              <line
                x1={padL}
                y1={y}
                x2={padL + plotW}
                y2={y}
                stroke="currentColor"
                strokeOpacity={0.14}
              />
              <text
                x={padL - 5}
                y={y + 3}
                textAnchor="end"
                fontSize="9.5"
                fill="currentColor"
                opacity={0.7}
              >
                {yVal.toFixed(1)}
              </text>
            </g>
          );
        })}
        {pwSegs.path && <path d={pwSegs.path} fill="none" stroke="#2466b2" strokeWidth={2.2} />}
        {pwSegs.singlePoints.map((pt, idx) => (
          <circle key={`pw-${idx}`} cx={pt.x} cy={pt.y} r={3.2} fill="#2466b2" />
        ))}
        {labSegs.path && (
          <path
            d={labSegs.path}
            fill="none"
            stroke="#f58518"
            strokeWidth={2}
            strokeDasharray="5 3"
          />
        )}
        {labSegs.singlePoints.map((pt, idx) => (
          <circle key={`lab-${idx}`} cx={pt.x} cy={pt.y} r={3.2} fill="#f58518" />
        ))}
        <text
          x={padL}
          y={h - 6}
          textAnchor="start"
          fontSize="9.5"
          fill="currentColor"
          opacity={0.7}
        >
          {fmtDate(tMin)}
        </text>
        {tMax > tMin && (
          <text
            x={padL + plotW}
            y={h - 6}
            textAnchor="end"
            fontSize="9.5"
            fill="currentColor"
            opacity={0.7}
          >
            {fmtDate(tMax)}
          </text>
        )}
      </svg>
      <div style={{ display: 'flex', gap: '16px', fontSize: '12px', marginTop: '4px' }}>
        <span style={{ display: 'inline-flex', alignItems: 'center', gap: '6px' }}>
          <span
            style={{
              width: '16px',
              height: '2.5px',
              background: '#2466b2',
              display: 'inline-block',
            }}
          />
          {en ? 'In-situ porewater pH (CDR_SOIL_PH_PW)' : '原位孔隙水 pH (CDR_SOIL_PH_PW)'}
        </span>
        <span style={{ display: 'inline-flex', alignItems: 'center', gap: '6px' }}>
          <span
            style={{ width: '16px', borderTop: '2px dashed #f58518', display: 'inline-block' }}
          />
          {en ? 'Simulated lab slurry pH (CDR_SOIL_PH_LAB)' : '实验室提取 pH (CDR_SOIL_PH_LAB)'}
        </span>
      </div>
    </div>
  );
}
