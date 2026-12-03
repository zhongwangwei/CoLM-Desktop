import { useEffect, useMemo, useState } from 'react';
import { Card, Field, Notice, Select } from '../../components/ui';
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
    riverLossText: hasRiver
      ? `${riverLoss.toFixed(2)} t CO₂`
      : en
        ? 'Soil-only run'
        : '仅土壤过程',
    oceanNetCdrText: hasRiver
      ? `${kpis.ocean_net_cdr_t_co2.toFixed(2)} t CO₂`
      : `${kpis.net_soil_co2_t_ha.toFixed(2)} t CO₂/ha`,
    captureRatioText: `${kpis.capture_ratio_tco2_per_trock.toFixed(3)} t CO₂/t rock`,
    deltaPhText:
      deltaPh != null
        ? `${deltaPh >= 0 ? '+' : ''}${deltaPh.toFixed(2)}`
        : '—',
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
    if (typeof v === 'number' && Number.isFinite(v)) {
      run.push({ x: toX(i), y: toY(v) });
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
  onCompare?: () => void;
};

export default function CdrResultsPanel({
  runDir,
  caseDir,
  en,
  disabled = false,
  onCompare,
}: Props) {
  const tr = (zh: string, english: string) => (en ? english : zh);
  const [loadState, setLoadState] = useState<CdrLoadState>({
    runDir: '',
    response: null,
    error: '',
  });
  const [layerIndex, setLayerIndex] = useState<number>(-1);
  const [cloneNotice, setCloneNotice] = useState('');
  const [cloneError, setCloneError] = useState('');

  useEffect(() => {
    setCloneNotice('');
    setCloneError('');
    setLayerIndex(-1);
    if (!runDir) {
      setLoadState({ runDir: '', response: null, error: '' });
      return;
    }
    setLoadState({ runDir, response: null, error: '' });
    let live = true;
    invokeJson<CdrSummaryResponse>('cdr_summary', { caseDir: runDir })
      .then((res) => {
        if (live) setLoadState({ runDir, response: res, error: '' });
      })
      .catch((err) => {
        if (live) setLoadState({ runDir, response: null, error: String(err) });
      });
    return () => {
      live = false;
    };
  }, [runDir]);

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
  const ledger = formatCdrLedgerMetrics(kpis, hasRiver, en);
  const risk = cdrRiskFlags(kpis, hasRiver);
  const nLayers = summary.layered ? summary.series!.ph_pw_layers?.length ?? 0 : 0;

  return (
    <Card
      title={tr(
        '增强岩石风化与负排放碳账本（CDR / ERW）',
        'Enhanced Rock Weathering & CDR Ledger',
      )}
      description={tr(
        `已读取 ${summary.files ?? 1} 个 _cdr_hist_ 诊断文件；完整串联土壤溶解、淋溶碱度、氮循环副效应与河湖-海洋端碳汇。`,
        `Aggregated across ${summary.files ?? 1} _cdr_hist_ diagnostic file(s): rock dissolution, TA/DIC leaching, N-cycle side effects, and river-ocean net CDR.`,
      )}
    >
      {/* 4 Carbon Ledger KPI Cards */}
      <div
        style={{
          display: 'grid',
          gridTemplateColumns: 'repeat(auto-fit, minmax(175px, 1fr))',
          gap: '10px',
          marginBottom: '12px',
        }}
      >
        <KpiBox
          label={tr('施岩与溶解率', 'Applied / Dissolved Rock')}
          value={ledger.dissolvedRockText}
          sub={`${tr('累计施岩', 'Applied')}: ${ledger.appliedRockText} (${ledger.dissolvedPctText})`}
        />
        <KpiBox
          label={tr('土壤风化净碳汇', 'Net Soil CO₂ Drawdown')}
          value={ledger.netSoilCo2Text}
          sub={`TA: ${ledger.leachTaText} · DIC: ${ledger.leachDicText}`}
        />
        <KpiBox
          label={tr('河道传输损失', 'River Transport Losses')}
          value={ledger.riverLossText}
          sub={
            hasRiver
              ? `${tr('脱气', 'Degas')}: ${kpis.river_degas_t_co2.toFixed(2)} · ${tr('沉淀', 'CaCO₃')}: ${kpis.river_precip_t_co2.toFixed(2)}`
              : tr('未启用河道路由', 'River routing disabled')
          }
        />
        <KpiBox
          label={hasRiver ? tr('入海最终净负排放', 'Ocean Net CDR') : tr('风化捕获效率', 'Capture Efficiency')}
          value={hasRiver ? ledger.oceanNetCdrText : ledger.captureRatioText}
          sub={
            hasRiver
              ? `${tr('捕获率', 'Yield')}: ${ledger.captureRatioText}`
              : tr('每吨岩石捕获 CO₂ 当量', 't CO₂ per tonne rock applied')
          }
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
          {tr('平均游离 NH₃ 占比', 'Mean NH₃ frac')}:{' '}
          <strong>{risk.meanNh3Pct.toFixed(1)}%</strong>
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
                  <option value="-1">
                    {tr('表层 / 剖面默认', 'Surface / Default')}
                  </option>
                  {Array.from({ length: Math.min(nLayers, CDR_SOIL_DEPTHS_LABEL.length) }, (_, i) => (
                    <option key={i} value={String(i)}>
                      {CDR_SOIL_DEPTHS_LABEL[i]}
                    </option>
                  ))}
                </Select>
              </Field>
            </div>
          )}
        </div>
        <PairedPhChartSvg
          time={summary.series!.time}
          pw={phSeries.pw}
          lab={phSeries.lab}
          en={en}
        />
      </div>

      {cloneNotice && <Notice tone="success">{cloneNotice}</Notice>}
      {cloneError && <Notice tone="error">{cloneError}</Notice>}

      <div className="button-row">
        <ActionButton
          action="cdr-results-clone-control"
          kind="commit"
          label={tr('一键复制无施岩对照算例 (Control)', 'Clone Zero-Rock Control Case')}
          disabled={disabled || !caseDir}
          run={async () => {
            if (!caseDir) return;
            setCloneNotice('');
            setCloneError('');
            try {
              const res = await invokeJson<CdrCloneControlResponse>('cdr_clone_control', {
                caseDir,
                destDir: controlCloneDestDir(caseDir),
              });
              setCloneNotice(
                tr(
                  `已生成无施岩对照算例 ${res.case_name}（路径：${res.control_dir}）。运行后可在「多算例对比」查看 ERW 净增量。`,
                  `Created Control case ${res.case_name} at ${res.control_dir}. Run it and use Comparison to inspect ERW minus Control deltas.`,
                ),
              );
            } catch (err) {
              setCloneError(String(err));
            }
          }}
        />
        {onCompare && (
          <ActionButton
            action="cdr-results-compare"
            kind="click"
            label={tr('前往多算例对比 (ERW vs Control)', 'Compare ERW vs Control')}
            disabled={disabled}
            run={onCompare}
          />
        )}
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
  const validVals = [...pw, ...lab].filter((v): v is number => typeof v === 'number' && Number.isFinite(v));
  if (time.length === 0 || validVals.length === 0) {
    return (
      <p className="muted" style={{ margin: '6px 0' }}>
        {en ? 'No finite pH points recorded in this run.' : '本运行尚无有效土壤 pH 时间序列数据。'}
      </p>
    );
  }
  const minRaw = Math.min(...validVals);
  const maxRaw = Math.max(...validVals);
  const pad = Math.max(0.25, (maxRaw - minRaw) * 0.15);
  const yMin = Math.floor((minRaw - pad) * 10) / 10;
  const yMax = Math.ceil((maxRaw + pad) * 10) / 10;
  const ySpan = Math.max(0.2, yMax - yMin);

  const w = 580;
  const h = 150;
  const padL = 40;
  const padR = 14;
  const padT = 12;
  const padB = 24;
  const plotW = w - padL - padR;
  const plotH = h - padT - padB;

  const n = time.length;
  const toX = (i: number) => (n <= 1 ? padL + plotW / 2 : padL + (i / (n - 1)) * plotW);
  const toY = (v: number) => padT + ((yMax - v) / ySpan) * plotH;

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
              <line x1={padL} y1={y} x2={padL + plotW} y2={y} stroke="currentColor" strokeOpacity={0.14} />
              <text x={padL - 5} y={y + 3} textAnchor="end" fontSize="9.5" fill="currentColor" opacity={0.7}>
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
          <path d={labSegs.path} fill="none" stroke="#f58518" strokeWidth={2} strokeDasharray="5 3" />
        )}
        {labSegs.singlePoints.map((pt, idx) => (
          <circle key={`lab-${idx}`} cx={pt.x} cy={pt.y} r={3.2} fill="#f58518" />
        ))}
        <text x={padL} y={h - 6} textAnchor="start" fontSize="9.5" fill="currentColor" opacity={0.7}>
          {fmtDate(time[0])}
        </text>
        {time.length > 1 && (
          <text x={padL + plotW} y={h - 6} textAnchor="end" fontSize="9.5" fill="currentColor" opacity={0.7}>
            {fmtDate(time[time.length - 1])}
          </text>
        )}
      </svg>
      <div style={{ display: 'flex', gap: '16px', fontSize: '12px', marginTop: '4px' }}>
        <span style={{ display: 'inline-flex', alignItems: 'center', gap: '6px' }}>
          <span style={{ width: '16px', height: '2.5px', background: '#2466b2', display: 'inline-block' }} />
          {en ? 'In-situ porewater pH (CDR_SOIL_PH_PW)' : '原位孔隙水 pH (CDR_SOIL_PH_PW)'}
        </span>
        <span style={{ display: 'inline-flex', alignItems: 'center', gap: '6px' }}>
          <span style={{ width: '16px', borderTop: '2px dashed #f58518', display: 'inline-block' }} />
          {en ? 'Simulated lab slurry pH (CDR_SOIL_PH_LAB)' : '实验室提取 pH (CDR_SOIL_PH_LAB)'}
        </span>
      </div>
    </div>
  );
}
