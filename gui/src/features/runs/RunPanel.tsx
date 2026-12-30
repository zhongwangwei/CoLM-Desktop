import ResultFetchNotice, {
  chooseResultDestination,
  fetchSummary,
} from '../results/ResultFetchNotice';
import type { ResultFetch } from '../../lib/types';
import { bilingual } from '../../lib/bilingual';
import { Fragment, useEffect, useRef, useState } from 'react';
import { useApp } from '../../lib/app-state';
import { invoke, invokeJson } from '../../lib/ipc';
import { cropEnabled, effectiveModelFields } from '../cases/case-model';
import { checkInBatches, eachLimited, nextCheckBatch, runRemoteBatch } from './remote-batch';
import NamelistPreview from './NamelistPreview';
import EngineProgress from '../cases/EngineProgress';
import ServerLoadPanel from './ServerLoadPanel';
import { serverLoadSummary, startServerLoad, type ServerLoad } from './server-load';
import type { BuildProgress } from '../cases/engine-progress';
import { elapsedLabel } from '../cases/simulation-model';
import type { CaseProfile, LastRun, RunState, Server, VersionRef } from '../../lib/types';
import { usePageContract, type UiField } from '../../lib/guide';
import { Button, Card, Field, Input, Select, Advanced, Notice } from '../../components/ui';
import { ActionButton } from '../../components/ActionButton';
import {
  compatibleKernel,
  kernelRunProblem,
  activeRunTargets,
  endedRun,
  openRuns,
  remoteJobFacts,
  runCountsText,
  remoteStatusSummary,
  restoredRuns,
  remoteSubmissionBlocked,
  REMOTE_CHECK_MS,
  remoteRunPermissions,
  neverSubmitted,
  reconcileRemoteRun,
  matchesRemoteRun,
  restoreRunView,
  settleRuns,
  submittingHost,
  remoteEndStatus,
  remoteActivity,
  localCoreCount,
  siteBatchConcurrency,
  spatialThreads,
  SITE_THREADS,
  parallelBudgetPlan,
  submittedParallelPlan,
} from './run-model';
import { submittedRanks } from './run-model';
// A batch is submitted by a loop that outlives the page showing it: leaving the page (or coming
// back to it) must not stop the stations still waiting to be submitted. Only the Stop button does,
// from whichever panel is showing, so the stop marks live here rather than in a component ref.
const stoppedBatches = new Set<string>();
// Runs whose submission loop is alive in this window; the others are only watched.
const drivenBatches = new Set<string>();
// 每批最多同时核对几个站点：一次 `remote_status` 是一个 SSH 轮次，五个并发仍在 sshd 默认
// 十个会话以内（与提交、停止批量时的并发一致）。
const BATCH_CHECK_LIMIT = 5;

export default function RunPanel({
  casePath,
  effectiveProfile,
  disabled = false,
  active = true,
  summary,
  onBack,
  batchCases,
  onBusyChange,
  initialSettings,
  initialHost,
  batchProfiles,
}: {
  casePath: string;
  effectiveProfile: {
    grid?: string;
    classification?: 'IGBP' | 'USGS';
    subgrid?: string;
    crop?: boolean;
    crop_problem?: string | null;
    engine?: string;
  } | null;
  disabled?: boolean;
  active?: boolean;
  summary?: { name: string; period: string; surface?: { mode: string; source?: string } };
  onBack?: () => void;
  batchCases?: string[];
  onBusyChange?: (busy: boolean) => void;
  initialSettings?: {
    host?: string;
    threads: string;
    ranks: string;
    workers: string;
    autoWorkers?: boolean;
    scheduler: string;
    cpus: string;
    parallel?: 'auto' | 'manual';
    nodes?: string;
    coresPerNode?: string;
    parallelBudgets?: Record<string, { nodes?: string; coresPerNode?: string }>;
    stage?: string;
    force?: boolean;
    preprocessors?: string;
    recordInputFingerprints?: boolean;
  };
  initialHost?: string;
  batchProfiles?: Record<string, CaseProfile>;
}) {
  const { state, notify, update, navigate, openCase } = useApp();
  const en = state.language === 'en',
    t = (zh: string, english: string) => (en ? english : zh);
  const savedCaseSettings = !batchCases ? state.caseRunSettings?.[casePath] : undefined;
  const settings =
    initialSettings ??
    savedCaseSettings ??
    (state.projectRunSettings?.cases.includes(casePath) ? state.projectRunSettings : undefined);
  const hadSavedSettings = useRef(!!settings);
  const savedHost =
    state.selectedCase?.dir === casePath ? state.selectedCase.profile?.run_host || '' : '';
  const serverOwned =
    state.selectedCase?.dir === casePath && !!state.selectedCase.profile?.remote_directory;
  const recoveringRun = state.running[casePath];
  const restoredHost =
    recoveringRun?.running || recoveringRun?.status === 'unknown'
      ? recoveringRun.location === 'local'
        ? ''
        : recoveringRun.progress?.host
      : undefined;
  const initialHostValue =
    typeof restoredHost === 'string' ? restoredHost : (initialHost ?? savedHost);
  // 本机单点：主模型是单个垂直柱、时间步串行，多线程没有可拆的活；并行只能靠同时跑多个站点。
  // 所以本机单点固定 1 线程，界面不再给线程数，批量只给"同时运行的站点数"（GUI 审查 2026-10-22）。
  const localCores = localCoreCount();
  const spatialCase =
    !batchCases &&
    ((state.selectedCase?.dir === casePath && state.selectedCase.profile?.spatial === true) ||
      ['latlon', 'unstructured', 'catchment'].includes(effectiveProfile?.grid ?? ''));
  const singleSpatialCase = spatialCase && !initialHostValue;
  const batchSiteCases =
    !!batchCases &&
    !!batchProfiles &&
    Object.keys(batchProfiles).length > 0 &&
    Object.values(batchProfiles).every((profile) => !profile.spatial);
  const siteCasesOnly = !spatialCase && (!batchCases || batchSiteCases);
  // 只用来定初值；页面上改了运行位置以后看 `localSiteNow`。
  const localSiteOnly = siteCasesOnly && !initialHostValue;
  const [host, setHost] = useState(initialHostValue),
    [servers, setServers] = useState<Server[]>([]),
    [kernel, setKernel] = useState(''),
    [preprocessors, setPreprocessors] = useState(settings?.preprocessors || 'rust'),
    [engine, setEngine] = useState<string>(
      (batchCases ? effectiveProfile?.engine : state.selectedCase?.profile?.engine) || 'rust',
    ),
    [stage, setStage] = useState(settings?.stage ?? ''),
    [ranks, setRanks] = useState(settings?.ranks || '1'),
    [threads, setThreads] = useState(
      settings?.threads || String(singleSpatialCase ? spatialThreads(localCores) : SITE_THREADS),
    ),
    [workers, setWorkers] = useState(
      settings?.workers ||
        String(
          localSiteOnly && batchCases ? siteBatchConcurrency(batchCases.length, localCores) : 1,
        ),
    ),
    [scheduler, setScheduler] = useState(settings?.scheduler || 'auto'),
    [cpus, setCpus] = useState(settings?.cpus || ''),
    [parallelMode, setParallelMode] = useState<'auto' | 'manual'>(
      settings?.parallel ?? (settings ? 'manual' : 'auto'),
    ),
    [parallelBudgets, setParallelBudgets] = useState<
      Record<string, { nodes?: string; coresPerNode?: string }>
    >(
      settings?.parallelBudgets
        ? { ...settings.parallelBudgets }
        : settings && (settings.host ?? initialHostValue)
          ? {
              [settings.host ?? initialHostValue]: {
                nodes: settings.nodes,
                coresPerNode: settings.coresPerNode,
              },
            }
          : {},
    ),
    [force, setForce] = useState(settings?.force === true),
    [recordInputFingerprints, setRecordInputFingerprints] = useState(
      settings?.recordInputFingerprints === true,
    ),
    // CoLM 会拒绝不认识的 namelist 成员；开跑前点名，而不是让运行在几十秒后才失败（GUI 审查 N-06）。
    [unknownMembers, setUnknownMembers] = useState<string[]>([]),
    [remote, setRemote] = useState<unknown>(
      recoveringRun?.location === 'remote' && recoveringRun.status === 'unknown'
        ? (recoveringRun.progress?.remote ?? {
            status: { state: 'unknown' },
            error: recoveringRun.error,
          })
        : null,
    ),
    [recovering, setRecovering] = useState(true),
    [busy, setBusy] = useState(false),
    [cancelling, setCancelling] = useState(false),
    [serverBuild, setServerBuild] = useState<{
      progress: BuildProgress;
      since: number;
      now: number;
    } | null>(null),
    [monitor, setMonitor] = useState(false),
    [batchWaiting, setBatchWaiting] = useState(false),
    // 打开远程结果时只做一次轻量的作业状态核对（确认不是只跑到预处理）；不再在打开前取回
    // 整个站点的 history —— 结果页会在服务器上读变量/曲线/指标，只把要显示的数据传回来。
    [openingResults, setOpeningResults] = useState(false),
    [lastCheck, setLastCheck] = useState<{ at: number; text: string } | null>(null),
    // 服务器忙不忙（`remote_load`）：选中服务器时读一次，"核对服务器状态"时再读。初值不用 null：
    // 只记哪台服务器的、什么时候读到的。
    [serverLoad, setServerLoad] = useState<{
      host?: string;
      at?: number;
      load?: ServerLoad;
      error?: string;
    }>({}),
    [loadBusy, setLoadBusy] = useState(false);
  const [fetchingJob, setFetchingJob] = useState('');
  const [stoppedJob, setStoppedJob] = useState('');
  // “更多选项与说明”是补充说明与指纹开关，默认收起；即使设置里开了“默认展开专家设置”
  // 也不该把这一块顶到运行按钮前面（用户 2026-11-08 反馈）。
  const [advancedOpen, setAdvancedOpen] = useState(false);
  // 当前选的是本机、算例全是单点：线程框不显示、固定 1 线程。
  const localSiteNow = siteCasesOnly && !host;
  // "同时运行站点数"跟着选择走：批量页先读到混选（默认 1），取消格点算例后仍是 1，提示却说
  // "默认填满本机核数"（2026-10-22 用户实测 2 站/8 核 → 1）。只改还是自动值的那个数，用户改过的不动；
  // 存下的设置等于默认 1 或按站数算出的值时也当作自动值。
  // 存下的设置里带着"还是自动值"的标记：批量页换选择时面板会重新挂载，只看数值分不出是不是用户填的。
  const autoWorkers = useRef<string | null>(
    !settings?.workers ||
      settings.autoWorkers ||
      settings.workers === '1' ||
      (!!batchCases &&
        settings.workers === String(siteBatchConcurrency(batchCases.length, localCores)))
      ? workers
      : null,
  );
  const batchCount = batchCases?.length ?? 0;
  const lock = useRef(false),
    cancelLock = useRef(false),
    alive = useRef(true),
    latest = useRef(state.running),
    currentCase = useRef(casePath),
    currentHost = useRef(host),
    restoreRequest = useRef(0),
    cancelledRun = useRef<string | null>(null),
    // 批量自动核对的轮转位置：上一轮最后核对的站点。下一轮从它后面接着取，保证前 8 个一直
    // 运行/失败时其余站点也能轮到（GUI-12）。
    batchRotation = useRef<string | null>(null),
    // 上一轮自动核对还没跑完就不叠新的一轮：每批并发有上限，SSH 会话不能翻倍。
    batchPolling = useRef(false);
  currentCase.current = casePath;
  currentHost.current = host;
  latest.current = state.running;
  const persisted = state.running[casePath];
  // Stop remains available while the submission action holds its lock.
  const canCancel = activeRunTargets(state.running, casePath, batchCases).some((dir) => {
    const run = state.running[dir];
    return run?.running && (run.location === 'local' || !!batchCases || !run.progress?.remote);
  });
  const kernelMatches =
    !!effectiveProfile &&
    [effectiveProfile, ...Object.values(batchProfiles ?? {})].every(
      (profile) =>
        !!compatibleKernel(
          state.kernels.filter((k) => k.dir === kernel),
          { ...profile, grid: profile.grid ?? undefined, engine },
          effectiveModelFields(state.version?.overlay),
        ),
    );
  const pending =
    busy ||
    cancelling ||
    recovering ||
    monitor ||
    !!persisted?.running ||
    !!batchCases?.some((dir) => state.running[dir]?.running);
  const resultCasePath = (batchCases ?? [casePath]).find((dir) => {
    const record = state.running[dir];
    return (
      record?.status === 'succeeded' &&
      !record.running &&
      record.requested_stage !== 'mksrfdata' &&
      record.requested_stage !== 'mkinidata'
    );
  });
  const resultRun = resultCasePath ? state.running[resultCasePath] : undefined;
  const completed = !!resultRun;
  const view = restoreRunView(persisted, casePath),
    remotePermissions = remoteRunPermissions(remote);
  // 单个算例在服务器上跑时，进度区也说清服务器在做什么、算到哪一天、作业在哪：和批量页的站点行一样。
  const remoteJob = remote as {
    record?: { host?: string; job?: string };
    host?: string;
    job?: string;
  } | null;
  const remoteHost = remoteJob?.record?.host ?? remoteJob?.host ?? persisted?.progress?.host;
  const jobId = remoteJob?.record?.job ?? remoteJob?.job;
  const fetching = !!jobId && fetchingJob === jobId;
  const receipt =
    jobId && state.lastResultFetch?.job === jobId && state.lastResultFetch.server === host
      ? state.lastResultFetch
      : undefined;
  const fetchVars = servers.find((s) => s.host === host)?.fetch_vars?.trim();
  const remoteRun = host === remoteHost && persisted?.location === 'remote' && !!remote;
  const submittedPlan = submittedParallelPlan(
    persisted,
    remote ?? persisted?.progress?.remote,
    casePath,
    host,
  );
  const serverActivity = remoteRun ? remoteActivity(remote, en).text : '';
  const progressData = (
    remoteRun ? (remote as { progress?: unknown }).progress : persisted?.progress
  ) as { date?: unknown } | null | undefined;
  const simulatedDate =
    typeof progressData?.date === 'string' ? progressData.date.slice(0, 10) : '';
  const jobFacts = remoteRun
    ? remoteJobFacts(remote, en).filter((fact) =>
        [
          t('服务器', 'Server'),
          t('调度系统', 'Scheduler'),
          t('申请资源', 'Requested'),
          t('提交时间', 'Submitted'),
        ].includes(fact.label),
      )
    : [];
  const progressTone = !view
    ? 'unknown'
    : ['running', 'starting', 'submitted'].includes(view.status)
      ? 'running'
      : ['succeeded', 'failed', 'cancelled', 'interrupted'].includes(view.status)
        ? view.status === 'interrupted'
          ? 'cancelled'
          : view.status
        : ['queued', 'preparing', 'submitting'].includes(view.status)
          ? 'waiting'
          : 'unknown';
  // 结果按钮为什么现在不能按：把原因说出来（按钮的 title/点击提示都用它），不能只是一个灰按钮
  // 或点了没反应的函数静默 return。
  const resultsBlockedReason = (() => {
    if (openingResults) return t('正在打开站点结果…', 'Opening station results…');
    if (disabled)
      return t('先保存算例设置，再查看结果。', 'Save the case settings before viewing results.');
    if (monitor)
      return t(
        '正在核对服务器状态，完成后再查看结果。',
        'Server status is being checked; view the results when it finishes.',
      );
    // 批量成员继续运行只锁配置；远程提交、恢复和停止期间仍等待操作完成。
    if (recovering || cancelling || (!!host && busy && !batchWaiting) || (!batchCases && pending))
      return recovering
        ? t(
            '正在恢复运行记录，完成后再查看结果。',
            'Run records are being restored; view the results when it finishes.',
          )
        : t(
            '正在提交或运行，完成后再查看结果。',
            'Submission or a run is in progress; view the results when it finishes.',
          );
    return null;
  })();
  const resultsBlocked = resultsBlockedReason !== null;
  useEffect(() => {
    let current = true;
    alive.current = true;
    invoke<{ servers: Server[] }>('remote_config', {})
      .then((c) => {
        if (current) {
          setServers(c.servers);
          const server = c.servers.find((entry) => entry.host === host);
          // 按当前运行位置判断：原来用打开页面时的位置，本机单点改选服务器后服务器的调度器、CPU
          // 默认值都不再带入（2026-10-22 复查 DeepSeek 的提交）。
          if (server && !hadSavedSettings.current && !(siteCasesOnly && !host)) {
            setThreads(String(server.threads || 1));
            setScheduler(server.scheduler || 'auto');
            setCpus(server.cpus > 0 ? String(server.cpus) : '');
          }
        }
      })
      .catch((e) => {
        if (current) notify(String(e), true);
      });
    return () => {
      current = false;
      alive.current = false;
    };
  }, [notify, host, siteCasesOnly]);
  useEffect(() => {
    let current = true;
    const request = ++restoreRequest.current;
    const valid = () =>
      current &&
      alive.current &&
      request === restoreRequest.current &&
      currentCase.current === casePath &&
      currentHost.current === host;
    setRecovering(true);
    setRemote(null);
    const previousRun = latest.current[casePath];
    const known = previousRun?.progress?.remote;
    if (host && previousRun?.progress?.host === host && known) setRemote(known);
    // What each case's last run ended as is known from the ledger. A batch that finished is shown
    // finished, rather than as stations waiting to be re-checked on their server.
    let endedHere: LastRun | undefined;
    let restoredHere: RunState | undefined;
    const restoreEnded = async () => {
      const dirs = batchCases ?? [casePath];
      const last = await invokeJson<Record<string, LastRun>>('project_last_runs', { dirs }).catch(
        () => ({}) as Record<string, LastRun>,
      );
      if (!valid()) return;
      endedHere = endedRun(last[casePath]) ? last[casePath] : undefined;
      restoredHere = {
        ...restoredRuns(last, latest.current),
        ...openRuns(last, latest.current),
      }[casePath];
      update((old) => {
        const added = { ...restoredRuns(last, old.running), ...openRuns(last, old.running) };
        return Object.keys(added).length ? { running: { ...old.running, ...added } } : {};
      });
    };
    restoreEnded()
      .then(() =>
        host && valid()
          ? invokeJson<Record<string, unknown> | null>('remote_job_record', { case: casePath })
          : null,
      )
      .then(async (rawRecord) => {
        if (!valid()) return;
        const previous = latest.current[casePath];
        // React may commit this effect's ledger restoration while the receipt read is pending.
        // Accept that identity or the original one, but never a genuinely new run/operation.
        if (
          (previous?.run_id !== previousRun?.run_id ||
            previous?.operation_id !== previousRun?.operation_id) &&
          (!restoredHere ||
            previous?.run_id !== restoredHere.run_id ||
            previous?.operation_id !== restoredHere.operation_id)
        )
          return;
        if (rawRecord && rawRecord.host !== host) rawRecord = null;
        // The job file outlives the run. When the ledger says the run ended, the file only gives
        // the server and job name, so fetching stays possible and nothing waits for a re-check.
        const record =
          rawRecord && endedHere
            ? {
                record: rawRecord,
                status: {
                  state: 'finished',
                  exit_code: ['succeeded', 'completed'].includes(endedHere.status) ? 0 : 1,
                },
                pending: false,
                needs_reconciliation: false,
              }
            : rawRecord;
        if (!valid()) return;
        setRemote(
          record ??
            (host &&
            previous?.progress?.host === host &&
            previous.location === 'remote' &&
            previous.status === 'unknown'
              ? (previous.progress?.remote ?? {
                  status: { state: 'unknown' },
                  error: previous.error,
                })
              : null),
        );
        if (record && !endedHere)
          update((old) =>
            old.running[casePath]
              ? {}
              : {
                  running: {
                    ...old.running,
                    [casePath]: {
                      case: casePath,
                      location: 'remote',
                      status: 'unknown',
                      running: true,
                      logs: [],
                      stages: {},
                      progress: {
                        remote: record,
                        ...(typeof record.host === 'string' ? { host: record.host } : {}),
                      },
                    },
                  },
                },
          );
        else {
          const runs = await invokeJson<
            {
              status: string;
              needs_reconciliation?: boolean;
              operation_id?: string;
              run_case?: string;
              provenance?: { ok?: boolean; stage?: string | null };
            }[]
          >('model_case_runs', { dir: casePath });
          if (!valid()) return;
          // Importing a legacy case can reveal an open remote job missing from the first ledger read.
          if (!previous) await restoreEnded();
          if (!valid()) return;
          const last = runs[0];
          if (
            last?.run_case &&
            last.provenance?.ok === true &&
            !last.needs_reconciliation &&
            ['succeeded', 'completed'].includes(last.status)
          )
            update((old) =>
              old.running[casePath]
                ? last.operation_id &&
                  old.running[casePath].operation_id === last.operation_id &&
                  !old.running[casePath].running
                  ? {
                      running: {
                        ...old.running,
                        [casePath]: {
                          ...old.running[casePath],
                          run_case: last.run_case,
                          requested_stage: last.provenance?.stage,
                        },
                      },
                    }
                  : {}
                : {
                    running: {
                      ...old.running,
                      [casePath]: {
                        case: casePath,
                        location: 'local',
                        run_id: last.operation_id,
                        operation_id: last.operation_id,
                        run_case: last.run_case,
                        requested_stage: last.provenance?.stage,
                        status: 'succeeded',
                        running: false,
                        logs: [],
                        stages: {},
                      },
                    },
                  },
            );
        }
      })
      .catch((e) => {
        if (valid()) notify(String(e), true);
      })
      .finally(() => {
        if (valid()) setRecovering(false);
      });
    return () => {
      current = false;
    };
    // The batch list is a prop rebuilt on every render; the case path identifies the batch here.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [casePath, host, notify, update]);
  useEffect(() => {
    setKernel(
      effectiveProfile
        ? (compatibleKernel(
            state.kernels,
            { ...effectiveProfile, engine },
            effectiveModelFields(state.version?.overlay),
          )?.dir ?? '')
        : '',
    );
  }, [state.kernels, effectiveProfile, state.version, engine]);
  useEffect(() => {
    setHost(typeof restoredHost === 'string' ? restoredHost : (initialHost ?? savedHost));
  }, [casePath, savedHost, initialHost, restoredHost]);
  useEffect(() => {
    const progress = persisted?.progress;
    if (host && progress?.host === host && progress.remote) setRemote(progress.remote);
  }, [persisted?.progress, host]);
  useEffect(() => {
    onBusyChange?.(batchCases ? busy || recovering || monitor || cancelling : pending);
    return () => onBusyChange?.(false);
  }, [pending, onBusyChange, batchCases, busy, recovering, monitor, cancelling]);
  // 提交服务器运行前，登录节点要先编好引擎（软件更新后几分钟到十几分钟）。站点处在"提交中"时每 5 秒
  // 问一次服务器在不在编、编到哪了；在编就显示和新建模拟里一样的进度卡片。
  const submittingOn = submittingHost(host, batchCases ?? [casePath], state.running);
  useEffect(() => {
    setServerBuild(null);
    if (!submittingOn) return;
    let current = true;
    let polling = false;
    const poll = async () => {
      if (!current || polling) return;
      polling = true;
      await invoke<BuildProgress>('remote_engine_progress', { host: submittingOn })
        .then((progress) => {
          if (!current) return;
          const now = Date.now();
          setServerBuild((old) =>
            progress?.engine ? { progress, since: old?.since ?? now, now } : null,
          );
        })
        .catch(() => {})
        .finally(() => {
          polling = false;
        });
    };
    void poll();
    const timer = setInterval(() => void poll(), 5000);
    return () => {
      current = false;
      clearInterval(timer);
    };
  }, [submittingOn]);
  async function action(fn: () => Promise<unknown>) {
    if (lock.current) return;
    lock.current = true;
    setBusy(true);
    try {
      return await fn();
    } catch (e) {
      notify(String(e), true);
      throw e;
    } finally {
      lock.current = false;
      if (alive.current) setBusy(false);
    }
  }
  function patchRun(targets: string[], runId: string, patch: Partial<RunState>) {
    update((old) => ({
      running: {
        ...old.running,
        ...Object.fromEntries(
          targets
            .filter((dir) => old.running[dir]?.run_id === runId)
            .map((dir) => [dir, { ...old.running[dir], ...patch }]),
        ),
      },
    }));
  }
  async function run() {
    await action(async () => {
      if (recovering) throw new Error(bilingual('正在恢复运行记录', 'Restoring run records'));
      if (disabled) throw new Error(bilingual('请先保存算例设置', 'Save case settings first'));
      const targets = [...new Set(batchCases ?? [casePath])];
      if (!targets.length) throw new Error(t('请选择算例', 'Select a case'));
      if (targets.some((dir) => latest.current[dir]?.running))
        throw new Error(
          bilingual('算例已经在运行或等待核对', 'A selected case is already running'),
        );
      if (host && remoteSubmissionBlocked(remote))
        throw new Error(
          bilingual('已有服务器作业：先核对终态，不重复提交', 'Check existing job first'),
        );
      if (!kernelMatches)
        throw new Error(
          bilingual('请选择与当前模型匹配的编译配置', 'Select a compatible build configuration'),
        );
      const plan = autoParallel
        ? parallelBudgetPlan(engine, Number(parallelNodes), Number(parallelCoresPerNode))
        : null;
      if (autoParallel && !plan)
        throw new Error(
          t(
            '节点数和每节点核数须为 1–4096 的整数',
            'Nodes and cores per node must be integers from 1 to 4096',
          ),
        );
      if (parallelProblem) throw new Error(parallelProblem);
      const nums = [
        // 本机 Rust 只能单进程；远程 Rust 由 srun/mpiexec 启动，rank 数交给启动器。
        // 站点批量按节点打包（一个站点一个 CPU），每个算例仍是单进程——Fortran 也一样，
        // 否则多 MPI rank 与 pack "1 站点 1 slot" 冲突（F-R-09）。
        String(
          submittedRanks({
            planRanks: plan?.ranks,
            siteBatch,
            engine,
            host,
            siteCasesOnly,
            manualRanks: ranks,
          }),
        ),
        // 本机单点固定 1 线程；从服务器切回本机时，线程框藏起来了，但里面可能还是服务器的值。
        plan
          ? String(plan.threads)
          : siteBatch || localSiteNow || (siteCasesOnly && engine === 'rust')
            ? '1'
            : threads,
        siteBatch ? String(stationConcurrency) : workers,
      ].map(Number);
      if (
        nums.some((n) => !Number.isSafeInteger(n) || n < 1) ||
        // 4096 是手动输入的上界；自动计划的总 ranks 由"节点×每节点核数"算出，CLI 本就可以接受
        // 更大的值（GUI 审查 F-R-02：96×48=4608 的合法计划不该被手动上界误拒）。
        (!plan && nums[0] > 4096) ||
        nums[1] > 4096 ||
        nums[2] > 4096
      )
        throw new Error(
          t(
            '进程与并发数须为 1–4096 的整数，线程数须为 1–4096 的整数',
            'Ranks and workers must be integers between 1 and 4096; threads between 1 and 4096',
          ),
        );
      if (
        host &&
        !autoParallel &&
        cpus &&
        (!Number.isInteger(Number(cpus)) || Number(cpus) < 1 || Number(cpus) > 1024)
      )
        throw new Error(
          t('申请 CPU 数须为 1–1024 的整数', 'Requested CPUs must be an integer from 1 to 1024'),
        );
      const selectedKernel = state.kernels.find((entry) => entry.dir === kernel);
      const cropProblem = [effectiveProfile, ...Object.values(batchProfiles ?? {})].find(
        (profile) => profile?.crop_problem,
      )?.crop_problem;
      if (cropProblem) throw new Error(cropProblem);
      if (selectedKernel) {
        const crop = [effectiveProfile, ...Object.values(batchProfiles ?? {})].some(
          (profile) => profile?.crop ?? cropEnabled(effectiveModelFields(state.version?.overlay)),
        );
        const problem = kernelRunProblem(
          selectedKernel.macros,
          engine,
          preprocessors,
          nums[0],
          crop,
        );
        if (problem) throw new Error(problem);
      }
      setRemote(null);
      const runId = crypto.randomUUID();
      cancelledRun.current = null;
      const initial = Object.fromEntries(
        targets.map((dir) => [
          dir,
          {
            case: dir,
            location: host ? 'remote' : 'local',
            run_id: runId,
            status: 'preparing',
            running: true,
            logs: [],
            stages: {},
            requested_stage: stage || null,
            ...(host ? { progress: { host } } : {}),
          } satisfies RunState,
        ]),
      );
      latest.current = { ...latest.current, ...initial };
      update((old) => ({ running: { ...old.running, ...initial } }));
      let submitted = false;
      const prepared: string[] = [];
      const preparationCancelled = () => {
        if (cancelledRun.current !== runId) return false;
        patchRun(
          targets.filter((dir) => latest.current[dir]?.running),
          runId,
          {
            status: 'cancelled',
            running: false,
          },
        );
        return true;
      };
      try {
        const revision = state.versionRef;
        // 用哪个版本运行就把算例绑到哪个版本，重启后仍用它（`model-binding.json`）。
        for (const dir of targets) {
          if (preparationCancelled()) return { cancelled: true };
          try {
            const binding = await invokeJson<{ version: VersionRef }>('model_migrate_case', {
              dir,
              target: revision,
            });
            if (dir === state.selectedCase?.dir)
              update((old) =>
                old.selectedCase?.dir === dir
                  ? { selectedCase: { ...old.selectedCase, binding } }
                  : {},
              );
            prepared.push(dir);
          } catch (error) {
            if (preparationCancelled()) return { cancelled: true };
            patchRun([dir], runId, { status: 'failed', running: false, error: String(error) });
            notify(String(error), true);
          }
          if (preparationCancelled()) return { cancelled: true };
        }
        if (!prepared.length) return { succeeded: 0, failed: targets.length };
        if (host) {
          const args = {
            runId,
            host,
            kernel,
            stage: stage || null,
            force,
            recordInputFingerprints,
            engine,
            preprocessors,
            ranks: plan ? null : nums[0],
            threads: plan ? null : nums[1],
            ...(plan
              ? { parallel: 'auto' as const, nodes: plan.nodes, coresPerNode: plan.coresPerNode }
              : {}),
            // Server site batches: the requested CPUs are the stations running at once, one each.
            // Auto mode sends only the budget; the CLI resolves rank and thread requests together.
            cpus: plan
              ? null
              : siteBatch
                ? 1
                : engine === 'rust'
                  ? nums[1]
                  : cpus
                    ? Number(cpus)
                    : null,
            scheduler,
            modelVersion: null,
            modelRevision: revision,
          };
          if (batchCases) {
            drivenBatches.add(runId);
            try {
              await runRemoteBatch({
                waiting: (waiting) => {
                  if (alive.current) setBatchWaiting(waiting);
                },
                cases: prepared,
                // 站点批量按节点打包（`colm_remote::pack`）：同时跑多少由载体按节点核数决定，所以站点
                // 一次全部交进服务器的队列。按"同时运行的站点数"一个个等着交时，land02 上 48 核的节点
                // 每次只在跑几个站点，载体还因 60 s 没有新站点而退出、重新排队（2026-10-19）。
                workers: siteBatch ? prepared.length : nums[2],
                // Several submissions and status checks at once: each station costs seconds of SSH.
                // The two phases alternate, so the larger stays under the ten sessions sshd allows.
                submitConcurrency: 5,
                pollConcurrency: 6,
                stopped: () => stoppedBatches.has(runId) || cancelledRun.current === runId,
                record: (dir) => invokeJson('remote_job_record', { case: dir }),
                status: (dir) => invokeJson('remote_status', { case: dir }),
                // 站点批量：分区独占的服务器上，同一批的站点放进同一个节点队列，不再一个站点占一个节点。
                submit: (dir) =>
                  invokeJson('remote_run', {
                    ...args,
                    case: dir,
                    ...(siteBatch ? { pack: true } : {}),
                  }),
                change: (dir, status, result, error) => {
                  const record =
                    result ??
                    (status === 'unknown' ? { status: { state: 'unknown' }, error } : undefined);
                  patchRun([dir], runId, {
                    status,
                    running: !['succeeded', 'failed', 'cancelled'].includes(status),
                    ...(record ? { progress: { host, remote: record } } : {}),
                    error: error || undefined,
                  });
                  if (dir === casePath && record && alive.current) setRemote(record);
                },
              });
            } finally {
              drivenBatches.delete(runId);
            }
            return;
          }
          submitted = true;
          patchRun(prepared, runId, { status: 'submitting' });
          const result = await invokeJson<Record<string, unknown>>('remote_run', {
            ...args,
            case: casePath,
          });
          patchRun(prepared, runId, { status: 'submitted', progress: { host, remote: result } });
          if (alive.current) setRemote(result);
          return result;
        }
        patchRun(prepared, runId, { status: batchCases ? 'queued' : 'starting' });
        submitted = true;
        const args = {
          runId,
          kernel,
          force,
          recordInputFingerprints,
          stage: stage || null,
          mpiRanks: nums[0],
          engine,
          preprocessors,
          threads: nums[1],
          modelVersion: null,
          modelRevision: revision,
        };
        const result =
          targets.length > 1
            ? await invoke<{ failed: number; succeeded: number }>('run_batch', {
                ...args,
                cases: prepared,
                maxConcurrent: nums[2],
              })
            : await invoke<number>('run_case', { ...args, case: prepared[0] });
        const ok =
          typeof result === 'number'
            ? result === 0
            : result.failed === 0 && result.succeeded === prepared.length;
        update((old) => ({ running: settleRuns(old.running, prepared, runId, ok) }));
        return result;
      } catch (error) {
        if (host && batchCases) throw error;
        patchRun(
          targets.filter((dir) => latest.current[dir]?.running),
          runId,
          {
            status: host && submitted ? 'unknown' : 'failed',
            running: !!host && submitted,
            error: String(error),
          },
        );
        if (host && submitted && alive.current)
          setRemote({ status: { state: 'unknown' }, error: String(error) });
        throw error;
      }
    });
  }
  async function remoteAction(
    command: 'remote_status' | 'remote_cancel' | 'remote_fetch' | 'remote_confirm_stopped',
    target = casePath,
    quiet = false,
    // The caller already holds the panel lock (the Check button checks several stations at once).
    held = false,
  ) {
    if (!held && (lock.current || monitor || cancelLock.current)) {
      if (!quiet)
        notify(
          t(
            '另一项运行操作正在进行，请稍后重试。',
            'Another run operation is in progress; try again shortly.',
          ),
        );
      return;
    }
    const targetRun = latest.current[target];
    if (
      !alive.current ||
      !host ||
      currentHost.current !== host ||
      targetRun?.location !== 'remote' ||
      (target !== currentCase.current && !batchCases?.includes(target)) ||
      (targetRun.progress?.host ??
        (targetRun.progress?.remote as { record?: { host?: string }; host?: string } | undefined)
          ?.record?.host ??
        (targetRun.progress?.remote as { host?: string } | undefined)?.host) !== host
    )
      return;
    const targetRemote =
      targetRun.progress?.remote ??
      (target === casePath && matchesRemoteRun(targetRun, remote) ? remote : null);
    if (command !== 'remote_status' && !matchesRemoteRun(targetRun, targetRemote)) return;
    const permissions = remoteRunPermissions(targetRemote);
    if (command === 'remote_cancel' && !permissions.cancel)
      throw new Error(
        bilingual('先核对服务器任务身份与运行状态', 'Reconcile job identity and state first'),
      );
    const confirmedJob = (targetRemote as { record?: { job?: string } } | null)?.record?.job;
    if (
      command === 'remote_confirm_stopped' &&
      (!permissions.confirmStopped || !confirmedJob || stoppedJob !== confirmedJob)
    )
      throw new Error(
        bilingual(
          '请核实站点进程已停止并输入作业号',
          'Verify the station processes have stopped and enter the job ID',
        ),
      );
    if (command === 'remote_fetch' && !permissions.fetch)
      throw new Error(bilingual('先核对服务器任务的真实终态', 'Confirm terminal state first'));
    if (!held) lock.current = true;
    // Automatic checks run in the background without disabling the panel.
    if (!quiet && !held) setMonitor(true);
    const expectedRunId = latest.current[target]?.run_id;
    let downloaded = false;
    try {
      let saveCopy = false;
      if (command === 'remote_fetch') {
        const choice = await chooseResultDestination(en, false);
        if (
          choice === null ||
          !alive.current ||
          currentHost.current !== host ||
          currentCase.current !== target ||
          latest.current[target]?.run_id !== expectedRunId ||
          !matchesRemoteRun(latest.current[target], targetRemote)
        )
          return;
        saveCopy = choice;
        setFetchingJob(confirmedJob ?? (targetRemote as { job?: string }).job ?? '');
      }
      let result = await invokeJson<Record<string, unknown> | null>(
        command,
        command === 'remote_fetch'
          ? { case: target, host: null, all: false, overwriteNewer: false, saveCopy }
          : command === 'remote_confirm_stopped'
            ? { case: target, job: confirmedJob, confirmed: true }
            : { case: target },
      );
      if (!result) return;
      const fetchedCase =
        command === 'remote_fetch' && typeof result.run_case === 'string'
          ? result.run_case
          : undefined;
      if (command === 'remote_fetch') {
        const receipt = result as ResultFetch;
        downloaded = true;
        if (alive.current) setFetchingJob('');
        update({ lastResultFetch: receipt });
        notify(fetchSummary(receipt, en), !!receipt.save_error);
      }
      if (!alive.current) return;
      if (command === 'remote_confirm_stopped') setStoppedJob('');
      if (
        command === 'remote_cancel' ||
        command === 'remote_fetch' ||
        command === 'remote_confirm_stopped'
      )
        result = await invokeJson<Record<string, unknown>>('remote_status', { case: target });
      const merged = reconcileRemoteRun(targetRemote, result);
      const accepts = (previous: RunState | undefined) => {
        const known = previous?.progress?.remote as Record<string, unknown> | undefined;
        const knownRecord = (known?.record ?? known?.pending ?? known) as
          Record<string, unknown> | undefined;
        const observed = (result.record ?? result.pending) as Record<string, unknown> | undefined;
        const knownOperation =
          previous?.operation_id ??
          knownRecord?.operation_id ??
          (knownRecord?.provenance as Record<string, unknown> | undefined)?.operation_id;
        const discovered =
          (currentCase.current === target || !!batchCases?.includes(target)) &&
          command === 'remote_status' &&
          previous?.location === 'remote' &&
          previous.status === 'unknown' &&
          typeof knownRecord?.job !== 'string' &&
          typeof knownOperation !== 'string' &&
          typeof observed?.job === 'string' &&
          typeof observed.host === 'string' &&
          observed.host === previous.progress?.host;
        if (
          previous?.run_id !== expectedRunId ||
          (!matchesRemoteRun(previous, result) && !discovered)
        )
          return false;
        return !(remoteRunPermissions(known).terminal && !remoteRunPermissions(merged).terminal);
      };
      if (!accepts(latest.current[target])) return;
      if (alive.current && currentCase.current === target) setRemote(merged);
      if (quiet && remoteRunPermissions(merged).terminal && !permissions.terminal)
        notify(
          t('服务器作业已结束，可以取回结果。', 'The server job finished; results can be fetched.'),
        );
      update((old) => {
        const previous = old.running[target];
        if (!accepts(previous)) return {};
        const status = result.status as
          { state?: string; exit_code?: number; log_tail?: string } | undefined;
        const provenance = (result.record as { provenance?: { stage?: string | null } } | undefined)
          ?.provenance;
        const entry: RunState = {
          ...(previous ?? {
            case: target,
            status: 'unknown',
            running: true,
            logs: [],
            stages: {},
          }),
          location: 'remote',
          error: undefined,
          ...(fetchedCase ? { run_case: fetchedCase } : {}),
          ...(provenance && 'stage' in provenance ? { requested_stage: provenance.stage } : {}),
          progress: { ...previous?.progress, remote: merged },
        };
        if (status) {
          entry.running = !remoteRunPermissions(merged).terminal;
          entry.status = remoteRunPermissions(merged).terminal
            ? remoteEndStatus(merged)
            : (status.state ?? 'unknown');
          if (status.log_tail) entry.logs = status.log_tail.split('\n');
        }
        return { running: { ...old.running, [target]: entry } };
      });
      return merged;
    } catch (e) {
      // 本机既没有提交记录也没有提交意图：这次提交根本没到服务器（提交前就失败、或在写下意图前被停）。
      // 原来状态停在"未核对、运行中"，开始按钮灰着、核对也清不掉，只能重启应用（GUI 审查 G-06）。
      if (command === 'remote_status' && neverSubmitted(String(e))) {
        update((old) => {
          const previous = old.running[target];
          if (!previous?.running || previous.location !== 'remote') return {};
          return {
            running: {
              ...old.running,
              [target]: {
                ...previous,
                status: 'failed',
                running: false,
                error: bilingual(
                  '这次提交没有到达服务器，可以重新提交。',
                  'This submission never reached the server; it can be submitted again.',
                ),
              },
            },
          };
        });
        if (alive.current && currentCase.current === target) setRemote(null);
      }
      if (downloaded) {
        notify(
          t(
            '文件已取回，但刷新作业状态失败。',
            'Files saved, but refreshing the job status failed. ',
          ) + String(e),
          true,
        );
        return;
      }
      if (!quiet) notify(String(e), true);
      throw e;
    } finally {
      if (command === 'remote_fetch' && !downloaded && alive.current) setFetchingJob('');
      if (!held) lock.current = false;
      if (alive.current && !quiet && !held) setMonitor(false);
    }
  }
  // While this case's server job is unfinished, check its state every 10 seconds.
  const autoCheck = useRef(() => {});
  autoCheck.current = () => {
    if (!document.hidden) void remoteAction('remote_status', casePath, true).catch(() => {});
  };
  const watchRemote =
    !!host &&
    !batchCases &&
    !!remote &&
    !recovering &&
    !busy &&
    !monitor &&
    // 面板被同页其他步骤藏起来时不轮询，回到运行页再恢复。
    active &&
    !remoteRunPermissions(remote).terminal;
  useEffect(() => {
    if (!watchRemote) return;
    const timer = window.setInterval(() => autoCheck.current(), REMOTE_CHECK_MS);
    return () => window.clearInterval(timer);
  }, [watchRemote, casePath]);
  // Stations of a batch whose server job is still open but that no live submission loop follows
  // (the loop ended, or this is a reopened project) are checked every 10 seconds, a few at a time,
  // so jobs that finished on the server turn into "finished" without anyone pressing Check.
  // 返回全部待核对站点；轮转只发生在取这一轮的位置，不再固定截断前 8 个（GUI-12）。
  const openBatchRuns = () =>
    (batchCases ?? []).filter((dir) => {
      const run = latest.current[dir];
      return (
        !!run &&
        run.location === 'remote' &&
        run.running &&
        !(run.run_id && drivenBatches.has(run.run_id))
      );
    });
  const watchBatch = useRef(async () => {});
  watchBatch.current = async () => {
    // 文档隐藏、面板正被提交/手动核对占着、或上一轮还没跑完时不叠加：每批并发有上限，SSH
    // 会话不能翻倍。后台核对用 `held` 调用，不抢面板锁；单个站点失败只记录，其他站点照常核对。
    if (document.hidden || lock.current || monitor || cancelLock.current || batchPolling.current)
      return;
    // 每轮从上次停下的位置接着取，取到末尾绕回开头：前几个一直运行或查询失败时，
    // 后面的站点也会在有限的 ⌈待核对数/每批上限⌉ 轮内被核对（GUI-12）。
    const { batch, next } = nextCheckBatch(
      openBatchRuns(),
      batchRotation.current,
      BATCH_CHECK_LIMIT,
    );
    batchRotation.current = next;
    if (!batch.length) return;
    batchPolling.current = true;
    try {
      await checkInBatches({
        targets: batch,
        limit: BATCH_CHECK_LIMIT,
        check: (dir) =>
          alive.current ? remoteAction('remote_status', dir, true, true) : Promise.resolve(null),
      });
    } finally {
      batchPolling.current = false;
    }
  };
  // 离开页面（同页其他步骤或别的路由）停止轮询；回到运行页时 effect 重新挂定时器并立刻补一轮。
  const watchingBatch = !!host && !!batchCases?.length && !recovering && active;
  useEffect(() => {
    if (!watchingBatch) return;
    const timer = window.setInterval(() => void watchBatch.current(), REMOTE_CHECK_MS);
    void watchBatch.current();
    return () => window.clearInterval(timer);
    // The watcher reads the current runs through refs.
  }, [watchingBatch, casePath]);
  // The Check button: every open server job of the batch (or the case), with a summary shown.
  async function checkServerStatus() {
    // Whatever happens, the answer is written under the button: a toast alone is easy to miss, and a
    // check that was skipped because the panel is busy used to say nothing at all.
    const say = (text: string, error = false) => {
      setLastCheck({ at: Date.now(), text });
      notify(text, error);
    };
    if (lock.current || monitor || cancelLock.current) {
      const standing = runCountsText(
        (batchCases ?? [casePath]).map((dir) => latest.current[dir]),
        en,
      );
      say(
        t(
          `正在提交或核对，请稍候；状态会自动更新。${standing ? `现在：${standing}。` : ''}`,
          `Submitting or checking right now; the status updates by itself.${standing ? ` Now: ${standing}.` : ''}`,
        ),
      );
      return;
    }
    // 作业状态之外再看服务器忙不忙：和逐个核对作业同时读，不占提交锁。
    const loading = refreshLoad(true);
    const withLoad = async (text: string) => {
      const load = await loading;
      const partition = servers.find((server) => server.host === host)?.partition ?? '';
      return load
        ? `${text.replace(/[。.]$/, '')}${t('。服务器：', '. Server: ')}${serverLoadSummary(load, en, partition)}`
        : text;
    };
    const open = batchCases ? openBatchRuns() : [];
    const targets = open.length ? open : [casePath];
    // Five stations at a time under one lock: one by one, 40 stations took minutes.
    // 手动核对覆盖全部待核对站点（不再只前 8 个），单个站点失败不阻断其他站点；每完成一个
    // 就在按钮下方报告"已核对 n/总数"（GUI-12）。
    lock.current = true;
    setMonitor(true);
    try {
      const checked = await checkInBatches({
        targets,
        limit: BATCH_CHECK_LIMIT,
        stopped: () => !alive.current,
        check: (dir) => remoteAction('remote_status', dir, true, true),
        progress: (done, total) => {
          if (alive.current && total > 1)
            setLastCheck({
              at: Date.now(),
              text: t(
                `正在核对服务器状态：${done}/${total} 个站点`,
                `Checking server status: ${done}/${total} stations`,
              ),
            });
        },
      });
      if (!alive.current) return;
      const errors = checked.errors.map(({ error }) => String(error));
      for (const error of errors) notify(error, true);
      if (checked.results.length) say(await withLoad(remoteStatusSummary(checked.results, en)));
      else if (errors.length) say(errors[0], true);
      else
        say(
          await withLoad(
            t(
              '没有需要核对的服务器作业：这些站点都已结束，或还没有提交。',
              'No server job needs checking: the stations have finished or were not submitted.',
            ),
          ),
        );
    } finally {
      lock.current = false;
      if (alive.current) setMonitor(false);
    }
  }
  async function cancel() {
    if (cancelLock.current) return;
    cancelLock.current = true;
    setCancelling(true);
    try {
      const targets = activeRunTargets(latest.current, casePath, batchCases);
      for (const dir of targets) {
        const id = latest.current[dir]?.run_id;
        if (id) {
          cancelledRun.current = id;
          stoppedBatches.add(id);
        }
      }
      // 远程提交前也有本机版本迁移，先按准备中的算例停止它。
      const preparing = targets.filter((dir) => latest.current[dir]?.status === 'preparing');
      if (host && preparing.length) await invoke<number>('cancel_runs', { cases: preparing });
      if (host && batchCases) {
        let count = 0;
        let interrupted = 0;
        await eachLimited(targets, 5, async (dir) => {
          if (!alive.current) return;
          const record = latest.current[dir]?.progress?.remote;
          // 还在提交的站点没有作业记录：停掉本机正在提交它的进程。原来直接跳过，之后仍会交上去，
          // 提示却说"已停止继续提交"（GUI 审查 runs #3）。
          if (!record && latest.current[dir]?.status !== 'unknown') {
            interrupted += await invoke<number>('cancel_remote_submission', { case: dir }).catch(
              () => 0,
            );
            return;
          }
          try {
            const result = await remoteAction('remote_status', dir, true, true);
            if (!result || !alive.current) return;
            if (remoteRunPermissions(result).cancel) {
              await invokeJson('remote_cancel', { case: dir });
              count++;
              await remoteAction('remote_status', dir, true, true);
            }
          } catch (error) {
            if (alive.current) notify(String(error), true);
          }
        });
        if (!alive.current) return;
        notify(
          t(
            `已停止继续提交（中断 ${interrupted} 个正在提交的站点），并向 ${count} 个服务器作业请求取消；已提交作业须核对终态。`,
            `Submission stopped (${interrupted} in-flight submissions interrupted); cancellation requested for ${count} jobs. Reconcile submitted jobs before restarting.`,
          ),
        );
        return { stop_requested: count, terminal: false };
      }
      if (host && !batchCases) {
        const stopped = await invoke<number>('cancel_remote_submission', { case: casePath });
        notify(
          t(
            stopped
              ? '已中断提交。服务器上可能已经排上了作业：运行记录会标成"提交未确认"，请核对服务器状态。'
              : '没有正在进行的提交可停；作业已交上去时请用"取消服务器作业"。',
            stopped
              ? 'Submission interrupted. A job may already be queued on the server: the run is marked as an unconfirmed submission; check the server status.'
              : 'No submission in progress; once the job is submitted, use Cancel server job.',
          ),
        );
        return { stop_requested: stopped, terminal: false };
      }
      const count = await invoke<number>('cancel_runs', { cases: targets });
      // 准备阶段可能还没有可终止的进程（cancelledRun 已置位，准备链会在检查点自行停下）：
      // 说“0 个进程”会让用户以为没停掉，实际已经请求停止（GUI 审查 R-07）。
      notify(
        count > 0
          ? t(
              `已向 ${count} 个进程发送停止请求；等待真实退出`,
              `Stop requested for ${count} ${count === 1 ? 'process' : 'processes'}; waiting for exit`,
            )
          : t(
              '已请求停止；准备/启动阶段尚无已登记的进程，运行会在检查点停下并等待真实退出。',
              'Stop requested; no registered process exists during preparation/startup yet. The run stops at its next checkpoint and waits for a real exit.',
            ),
      );
      return { stop_requested: count, terminal: false };
    } catch (e) {
      notify(String(e), true);
      throw e;
    } finally {
      cancelLock.current = false;
      if (alive.current) setCancelling(false);
    }
  }
  async function viewResults() {
    // 每种点不出结果的情况都给一句可见原因；原来这些分支都是静默 return，按钮看起来像坏了。
    if (!resultCasePath) {
      notify(
        t(
          '还没有可查看的站点结果：先让至少一个站点跑完。',
          'No station result to view yet: finish at least one station first.',
        ),
      );
      return;
    }
    if (openingResults) return;
    const blocked = resultsBlockedReason;
    if (blocked) {
      notify(blocked);
      return;
    }
    if ((!batchCases || (!!host && !batchWaiting)) && lock.current) {
      notify(
        t(
          '另一项服务器操作正在进行，完成后再点「查看站点结果」。',
          'Another server operation is running; try View station results again when it finishes.',
        ),
      );
      return;
    }
    if (resultRun?.location === 'remote' && !resultRun.run_case) {
      const resultHost = resultRun.progress?.host;
      if (!host || (typeof resultHost === 'string' && host !== resultHost)) {
        notify(
          t(
            `结果仍在服务器${resultHost ? ` ${resultHost}` : ''}上，请将运行位置切回该服务器后查看。`,
            `The results are still on the server${resultHost ? ` ${resultHost}` : ''}. Select that server as the run location to view them.`,
          ),
        );
        return;
      }
      // 结果数据留在服务器上：结果页通过 `remote-read` 在服务器上读变量、曲线和评估指标，只把要
      // 显示的数值传回来。这里不再整份取回 history（一个站点约 0.5 GB），只做一次轻量的作业状态
      // 核对，确认不是"只跑到预处理"。要 NetCDF 文件时，用结果页里的「取回结果」按需取回。
      const fetchOnlyStage =
        resultRun.requested_stage === 'mksrfdata' || resultRun.requested_stage === 'mkinidata';
      if (fetchOnlyStage) {
        notify(
          t(
            '这次运行只到预处理阶段（mksrfdata/mkinidata），还没有可查看的模拟结果。',
            'This run stopped after preprocessing (mksrfdata/mkinidata); there are no simulation results to view.',
          ),
        );
        return;
      }
      setOpeningResults(true);
      let statusRecord: unknown;
      try {
        statusRecord = await remoteAction('remote_status', resultCasePath, false, batchWaiting);
      } catch {
        // remoteAction 已经提示了核对错误。
        return;
      } finally {
        setOpeningResults(false);
      }
      if (!statusRecord) return;
      // 直接从这次核对返回的记录读阶段：`latest.current` 要等下一次渲染才带上刚写入的
      // requested_stage，在同一个异步调用里读会读到旧值（只会跑到预处理的运行会被放行）。
      const checked = statusRecord as {
        record?: { provenance?: { stage?: string | null } };
      } | null;
      const stage =
        checked?.record?.provenance?.stage ?? latest.current[resultCasePath]?.requested_stage;
      if (stage === 'mksrfdata' || stage === 'mkinidata') {
        notify(
          t(
            '这次运行只到预处理阶段（mksrfdata/mkinidata），还没有可查看的模拟结果。',
            'This run stopped after preprocessing (mksrfdata/mkinidata); there are no simulation results to view.',
          ),
        );
        return;
      }
    }
    if (
      alive.current &&
      currentCase.current === casePath &&
      latest.current[resultCasePath]?.run_id === resultRun?.run_id
    ) {
      if (batchCases) {
        const opened = await openCase(resultCasePath, 'results');
        if (!opened)
          notify(
            t(
              '页面没能打开这个算例的结果，请再点一次「查看站点结果」。',
              'The case results did not open; click View station results again.',
            ),
          );
      } else if (!navigate('case', 'results')) {
        notify(
          t(
            '现在还不能打开结果页：先处理页面上的提示。',
            'The results page cannot open yet; resolve the current prompt first.',
          ),
        );
      }
    } else {
      notify(
        t(
          '运行状态刚更新过，请再点一次「查看站点结果」。',
          'The run state just changed; click View station results again.',
        ),
      );
    }
  }

  async function changeHost(value: string) {
    if (pending || batchCases || serverOwned || value === host) return;
    const dir = casePath;
    try {
      await action(async () => {
        await invoke('set_case_run_host', { dir, host: value || null });
        update((old) =>
          old.selectedCase?.dir === dir && old.selectedCase.profile
            ? {
                selectedCase: {
                  ...old.selectedCase,
                  profile: { ...old.selectedCase.profile, run_host: value || null },
                },
              }
            : {},
        );
        if (alive.current && currentCase.current === dir) {
          currentHost.current = value;
          setRemote(null);
          setHost(value);
        }
      });
    } catch {
      // action reports the failure; keep the previously saved host.
    }
  }

  const resultsLabel = batchCases
    ? t('查看站点结果', 'View station results')
    : t('下一步：查看结果', 'Next: view results');

  // A batch of station cases on a server runs as many stations at once as CPUs are requested,
  // each station with one CPU and one thread. Batches with spatial cases keep their settings.
  const siteBatch =
    !!batchCases &&
    !!host &&
    batchCases.every((dir) => state.cases?.some((entry) => entry.dir === dir && !entry.spatial));
  const runServer = servers.find((server) => server.host === host);
  const canAutoParallel = !!host && spatialCase;
  const autoParallel = canAutoParallel && parallelMode === 'auto';
  const parallelNodes = parallelBudgets[host]?.nodes ?? String(runServer?.nodes || 1);
  const parallelCoresPerNode =
    parallelBudgets[host]?.coresPerNode ??
    (runServer?.cores_per_node ? String(runServer.cores_per_node) : '');
  const parallelPlan = autoParallel
    ? parallelBudgetPlan(engine, Number(parallelNodes), Number(parallelCoresPerNode))
    : null;
  const manualNodes = runServer?.nodes ?? 0;
  // Rust 单点/站点批量实际提交的 ranks 恒为 1（见 `run()`），不能拿界面上残留的隐藏字段来拦。
  const submittedRankCount = autoParallel
    ? (parallelPlan?.ranks ?? Number.NaN)
    : submittedRanks({
        siteBatch,
        engine,
        host,
        siteCasesOnly,
        manualRanks: ranks,
      });
  const parallelProblem =
    !autoParallel &&
    host &&
    manualNodes > 1 &&
    Number.isSafeInteger(submittedRankCount) &&
    submittedRankCount > 1 &&
    submittedRankCount % manualNodes !== 0
      ? t(
          `服务器按 ${manualNodes} 个节点提交，进程数须为节点数的整数倍（当前 ${submittedRankCount}）；请调整进程数或换服务器。`,
          `The server submits ${manualNodes} nodes, so ranks must be a multiple of the node count (currently ${submittedRankCount}). Adjust ranks or choose another server.`,
        )
      : autoParallel && !parallelPlan
        ? t(
            '节点数和每节点核数须为 1–4096 的整数',
            'Nodes and cores per node must be integers from 1 to 4096',
          )
        : autoParallel &&
            parallelPlan &&
            parallelPlan.nodes > 1 &&
            ['bare', 'pbs'].includes(
              scheduler === 'auto' ? (runServer?.scheduler ?? '') : scheduler,
            )
          ? t(
              '自动多节点配置目前需要 Slurm 或 LSF；请选择其中之一、改为一个节点或使用手动配置。',
              'Automatic multi-node plans currently require Slurm or LSF. Select either scheduler, use one node, or choose manual configuration.',
            )
          : null;
  function setParallelBudget(key: 'nodes' | 'coresPerNode', value: string) {
    if (pending) return;
    setParallelBudgets((old) => ({ ...old, [host]: { ...old[host], [key]: value } }));
  }
  const stationConcurrency =
    Number(cpus) > 0 ? Number(cpus) : runServer?.cpus || runServer?.threads || 1;
  function back() {
    if (!onBack || pending) return;
    if (batchCases)
      update({
        projectRunSettings: {
          root: state.root,
          cases: batchCases,
          batch: true,
          host,
          ranks,
          threads,
          workers,
          autoWorkers: autoWorkers.current !== null && workers === autoWorkers.current,
          scheduler,
          cpus,
          stage,
          force,
          preprocessors,
          recordInputFingerprints,
          ...(canAutoParallel
            ? { parallel: parallelMode, ...parallelBudgets[host], parallelBudgets }
            : {}),
        },
      });
    onBack();
  }
  // 快速换服务器时，慢的那次回答不能盖掉当前服务器的，也不能提前收起"读取中"。
  const loadTarget = useRef(host);
  const loadRequest = useRef<ReturnType<typeof startServerLoad> | null>(null);
  loadTarget.current = host;
  useEffect(() => {
    setLoadBusy(false);
    const request = loadRequest;
    return () => {
      request.current?.cancel();
      request.current = null;
    };
  }, [host]);
  /** Reads how busy the server is; returns the load so a status check can summarise it. */
  async function refreshLoad(interactive = false): Promise<ServerLoad | undefined> {
    const target = host;
    if (!target) return undefined;
    loadRequest.current?.cancel();
    const generation = startServerLoad(invoke, target, interactive);
    loadRequest.current = generation;
    const mine = () =>
      alive.current && loadTarget.current === target && loadRequest.current === generation;
    setLoadBusy(true);
    try {
      const load = await generation.result;
      if (!mine()) return undefined;
      setServerLoad(load ? { host: target, at: Date.now(), load } : { host: target });
      return load ?? undefined;
    } catch (error) {
      if (mine()) setServerLoad({ host: target, at: Date.now(), error: String(error) });
      return undefined;
    } finally {
      if (mine()) setLoadBusy(false);
      if (loadRequest.current === generation) loadRequest.current = null;
    }
  }

  useEffect(() => {
    const shared = {
      host,
      ranks,
      threads,
      workers,
      autoWorkers: autoWorkers.current !== null && workers === autoWorkers.current,
      scheduler,
      cpus,
      // 「下次提交设置/阶段」文案要求这些真的记住（GUI 审查 F-R-08）。
      stage,
      force,
      preprocessors,
      recordInputFingerprints,
      ...(canAutoParallel
        ? {
            parallel: parallelMode,
            ...parallelBudgets[host],
            // 整张表都持久化：换回之前那台服务器时预算还在（GUI 审查 R-05）。
            parallelBudgets,
          }
        : {}),
    };
    if (batchCases) {
      // 批量页是项目级交接：只写 projectRunSettings（cases 就是选中的站点）。
      const preferences = { root: state.root, cases: batchCases, batch: true, ...shared };
      if (JSON.stringify(state.projectRunSettings) === JSON.stringify(preferences)) return;
      update((old) =>
        old.root !== preferences.root ||
        JSON.stringify(old.projectRunSettings) === JSON.stringify(preferences)
          ? {}
          : { projectRunSettings: preferences },
      );
      return;
    }
    // 单算例页按算例目录记：不能占项目级槽位，否则会覆盖批量页/建例交接的资源设置，
    // 多个本机空间算例也会互相覆盖 threads（复核 A-03）。
    // 单点也要记住阶段、前处理器和指纹选项；没有并行项不能跳过通用提交设置。
    // 判等必须用**合并后的最终对象**：已保存远程预算的算例切回本机时，shared 里没有
    // parallel/parallelBudgets，而保存会保留旧字段；拿 shared 去比永远不相等，effect 每次
    // 渲染都再写一次（本次验收 P2 回归）。比较合并结果后，第二次渲染就能收敛。
    const existing = state.caseRunSettings?.[casePath];
    const merged = { ...(existing ?? {}), ...shared };
    if (JSON.stringify(existing) === JSON.stringify(merged)) return;
    update((old) => {
      const settings = { ...(old.caseRunSettings ?? {}) };
      const current = settings[casePath];
      delete settings[casePath];
      settings[casePath] = { ...(current ?? {}), ...shared };
      return { caseRunSettings: settings };
    });
  }, [
    batchCases,
    casePath,
    canAutoParallel,
    spatialCase,
    parallelMode,
    parallelBudgets,
    stage,
    force,
    preprocessors,
    recordInputFingerprints,
    state.root,
    state.projectRunSettings,
    state.caseRunSettings,
    host,
    ranks,
    threads,
    workers,
    scheduler,
    cpus,
    update,
  ]);

  // 开跑前读一次 case.nml，点名 CoLM 会拒绝的未知成员；读不到（服务器/损坏）就静默跳过，
  // 不把"检查本身失败"误报成算例错误。
  useEffect(() => {
    let alive = true;
    void (async () => {
      try {
        const text = await invoke<string>('read_case_nml', { caseDir: casePath });
        const members = await invoke<string[]>('unknown_fields', { text });
        if (alive) setUnknownMembers(Array.isArray(members) ? members : []);
      } catch {
        if (alive) setUnknownMembers([]);
      }
    })();
    return () => {
      alive = false;
    };
  }, [casePath]);

  // 换了服务器就读一次它的负载；放在所有 hook 的最后，测试按顺序取前面的 effect。
  useEffect(() => {
    if (host && serverLoad.host !== host) void refreshLoad();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [host]);
  // 放在最后：页面测试按位置取 effect。
  useEffect(() => {
    if (!batchCount || autoWorkers.current === null || workers !== autoWorkers.current) return;
    const next = String(localSiteNow ? siteBatchConcurrency(batchCount, localCores) : 1);
    autoWorkers.current = next;
    if (next !== workers) setWorkers(next);
  }, [localSiteNow, batchCount, localCores, workers]);
  const showRanks =
    !autoParallel &&
    (engine === 'fortran' || (engine === 'rust' && !!host && !siteCasesOnly && !siteBatch));
  const fields: UiField[] = [
    {
      id: 'run-host',
      label: bilingual('运行位置', 'Machine'),
      type: 'choice' as const,
      value: host,
      disabled: pending || serverOwned || !!batchCases,
      options: [
        { value: '', label: bilingual('本机', 'Local') },
        ...(host && !servers.some((server) => server.host === host)
          ? [{ value: host, label: `${host} · ${t('未配置', 'Not configured')}` }]
          : []),
        ...servers.map((s) => ({ value: s.host, label: s.host })),
      ],
      set: changeHost,
    },
    ...(canAutoParallel
      ? [
          {
            id: 'run-parallel',
            label: t('并行配置', 'Parallel configuration'),
            type: 'choice' as const,
            value: parallelMode,
            options: [
              { value: 'auto', label: t('按节点与核数自动配置', 'Automatic from nodes and cores') },
              { value: 'manual', label: t('手动配置', 'Manual') },
            ],
            set: (value: string) => {
              if (!pending && (value === 'auto' || value === 'manual')) setParallelMode(value);
            },
          },
          ...(autoParallel
            ? [
                {
                  id: 'run-nodes',
                  label: t('节点数', 'Nodes'),
                  type: 'number' as const,
                  value: parallelNodes,
                  set: (value: string) => setParallelBudget('nodes', value),
                },
                {
                  id: 'run-cores-per-node',
                  label: t('每节点可用核数', 'Available cores per node'),
                  type: 'number' as const,
                  value: parallelCoresPerNode,
                  set: (value: string) => setParallelBudget('coresPerNode', value),
                },
              ]
            : []),
        ]
      : []),
    ...[
      ...(showRanks
        ? [
            [
              'ranks',
              engine === 'rust'
                ? t('每个算例的进程数', 'Processes per case')
                : t('每个算例的 MPI 进程数', 'MPI ranks per case'),
              ranks,
              setRanks,
            ] as const,
          ]
        : []),
      ...(!autoParallel &&
      (engine === 'rust' || preprocessors === 'rust') &&
      !siteBatch &&
      !localSiteNow &&
      !(siteCasesOnly && engine === 'rust')
        ? [['threads', t('每个算例的线程数', 'Threads per case'), threads, setThreads] as const]
        : []),
      ...(batchCases && !siteBatch
        ? [['workers', t('同时运行站点数', 'Concurrent stations'), workers, setWorkers] as const]
        : []),
      // 只有 Fortran 引擎（MPI）才要另填每个进程的 CPU 数；Rust 引擎按线程数申请。
      ...(host && !autoParallel && !siteBatch && engine === 'fortran'
        ? [
            [
              'cpus',
              t(
                '每个 MPI 进程申请 CPU 数（空白沿用服务器设置）',
                'Requested CPUs per MPI rank (blank uses server setting)',
              ),
              cpus,
              setCpus,
            ] as const,
          ]
        : []),
    ].map(([id, label, value, set]) => ({
      id: `run-${id}`,
      label,
      value,
      type: 'number' as const,
      set,
    })),
    ...(host
      ? [
          {
            id: 'run-scheduler',
            label: t('提交方式', 'Submission mode'),
            type: 'choice' as const,
            value: scheduler,
            options: ['auto', 'bare', 'slurm', 'pbs', 'lsf'].map((value) => ({
              value,
              label:
                value === 'bare'
                  ? t('直接在服务器运行', 'Run directly on server')
                  : value === 'auto'
                    ? t('自动识别调度器', 'Detect scheduler')
                    : value.toUpperCase(),
            })),
            set: setScheduler,
          },
        ]
      : []),
    {
      id: 'run-input-fingerprints',
      label: t('记录其他文件指纹（默认关闭）', 'Record other file fingerprints (off by default)'),
      value: String(recordInputFingerprints),
      type: 'switch' as const,
      set: (v: string) => setRecordInputFingerprints(v === 'true'),
    },
    ...(!batchCases
      ? [
          {
            id: 'run-kernel',
            label: bilingual('编译配置', 'Build configuration'),
            type: 'choice' as const,
            value: kernel,
            options: state.kernels.map((k) => ({ value: k.dir, label: k.preset })),
            set: setKernel,
          },
          {
            id: 'run-engine',
            label: bilingual('引擎', 'Engine'),
            type: 'choice' as const,
            value: engine,
            options: ['rust', 'fortran'].map((value) => ({ value, label: value })),
            set: setEngine,
          },
          {
            id: 'run-preprocessors',
            label: bilingual('前处理引擎', 'Preprocessors'),
            type: 'choice' as const,
            value: preprocessors,
            options: ['rust', 'fortran'].map((value) => ({ value, label: value })),
            set: setPreprocessors,
          },
        ]
      : []),
    // 阶段与强制重跑对单算例和批量都生效（后端 run_batch 同样接收）：批量页不再只能全阶段。
    {
      id: 'run-stage',
      label: persisted
        ? t('下次提交阶段', 'Stages for next submission')
        : t('本次提交阶段', 'Stages for this submission'),
      type: 'choice' as const,
      value: stage,
      options: [
        {
          value: '',
          label: t('全部（地表 → 初始化 → 主模拟）', 'All (surface → initialization → simulation)'),
        },
        {
          value: 'mksrfdata',
          label: t('地表准备 (mksrfdata)', 'Surface preparation (mksrfdata)'),
        },
        { value: 'mkinidata', label: t('初始化 (mkinidata)', 'Initialization (mkinidata)') },
        { value: 'colm', label: t('主模拟 (colm)', 'Simulation (colm)') },
      ],
      set: setStage,
    },
    {
      id: 'run-force',
      label: bilingual('重新运行全部阶段', 'Force'),
      value: String(force),
      type: 'switch' as const,
      set: (v: string) => setForce(v === 'true'),
    },
  ].map((f) => ({ ...f, disabled: pending || ('disabled' in f && f.disabled === true) }));
  usePageContract(
    {
      title: batchCases ? t('批量运行', 'Batch run') : bilingual('运行', 'Run'),
      step: 'run',
      kernelDir: effectiveProfile ? kernel || null : null,
      preprocessors,
      status: pending ? 'busy' : (persisted?.status ?? 'ready'),
      details: batchCases
        ? {
            runs: batchCases.map((dir) => ({
              run: restoreRunView(state.running[dir], dir),
              remote: state.running[dir]?.progress?.remote,
              error: state.running[dir]?.error,
            })),
          }
        : { run: view, remote, error: persisted?.error },
      fields,
      // 动作由页面上的 ActionButton 自己登记（第 737 轮）。
      actions: [],
    },
    active,
  );
  const render = (f: UiField) => (
    <Field key={f.id} label={f.label}>
      {f.id === 'run-stage' ? (
        <div className="actions" role="group" aria-label={f.label}>
          {f.options?.map((option) => (
            <Button
              key={option.value}
              variant={f.value === option.value ? 'primary' : 'secondary'}
              aria-pressed={f.value === option.value}
              disabled={!!f.disabled}
              onClick={() => f.set(option.value)}
            >
              {option.label}
            </Button>
          ))}
        </div>
      ) : f.type === 'choice' ? (
        <Select
          value={String(f.value)}
          disabled={!!f.disabled}
          onChange={(e) => f.set(e.target.value)}
        >
          {f.options?.map((o) => (
            <option key={o.value} value={o.value}>
              {o.label}
            </option>
          ))}
        </Select>
      ) : f.type === 'switch' ? (
        <Input
          type="checkbox"
          checked={f.value === 'true'}
          disabled={pending || f.disabled}
          onChange={(e) => f.set(String(e.target.checked))}
        />
      ) : (
        <Input
          type="number"
          min="1"
          value={String(f.value)}
          disabled={pending}
          onChange={(e) => f.set(e.target.value)}
        />
      )}
    </Field>
  );
  const statusLabels: Record<string, string> = {
    preparing: t('准备中', 'Preparing'),
    starting: t('正在启动', 'Starting'),
    running: t('运行中', 'Running'),
    succeeded: t('运行完成', 'Completed'),
    failed: t('运行失败', 'Failed'),
    cancelled: t('已停止', 'Stopped'),
    interrupted: t('已中断', 'Interrupted'),
    unknown: t('等待核对', 'Needs verification'),
    submitted: t('已提交', 'Submitted'),
    submitting: t('正在提交', 'Submitting'),
    queued: t('排队中', 'Queued'),
    lost: t('等待核对', 'Needs verification'),
  };
  const stageLabels: Record<string, string> = {
    'input-check': t('检查实际输入', 'Checking actual inputs'),
    'input-verify': t('核验运行输入', 'Verifying run inputs'),
    'preparing the engine': t('准备运行环境', 'Preparing the environment'),
    'installing Rust/Cargo': t('安装 Rust/Cargo', 'Installing Rust/Cargo'),
    'installing CMake': t('安装 CMake', 'Installing CMake'),
    'building the Rust engine': t('编译模型引擎', 'Building the model engine'),
    mksrfdata: t('准备地表数据', 'Surface data'),
    mkinidata: t('准备初始场', 'Initial conditions'),
    colm: t('模型计算', 'Simulation'),
  };
  return (
    <Card title={t('检查并运行', 'Review and run')} className="simulation-run-card">
      <div className="run-review">
        <dl className="run-review-facts">
          <div>
            <dt>{t('算例', 'Case')}</dt>
            <dd>{summary?.name ?? state.selectedCase?.entry.name}</dd>
          </div>
          <div>
            <dt>{t('时段', 'Period')}</dt>
            <dd>{summary?.period ?? '—'}</dd>
          </div>
          {summary?.surface && (
            <div>
              <dt>
                {t('地表准备方式（当前算例设置）', 'Surface preparation (current case settings)')}
              </dt>
              <dd>
                {summary.surface.mode}
                {summary.surface.source && (
                  <p>
                    {t('来源目录', 'Source directory')}: {summary.surface.source}
                  </p>
                )}
              </dd>
            </div>
          )}
          <div>
            <dt>{t('模型', 'Model')}</dt>
            <dd>
              {state.version?.name ?? '—'} · r{state.versionRef.revision}
            </dd>
          </div>
          <div>
            <dt>{t('引擎', 'Engine')}</dt>
            <dd>{engine === 'rust' ? 'Rust' : 'Fortran'}</dd>
          </div>
        </dl>
        <ul className="run-review-checks">
          <li className={disabled ? 'check-pending' : 'check-fact'}>
            <span aria-hidden="true">{disabled ? '○' : '✓'}</span>
            {disabled
              ? t('设置待保存或读取', 'Settings pending')
              : t('算例设置已保存', 'Case settings saved')}
          </li>
          <li className={kernelMatches ? 'check-fact' : 'check-pending'}>
            <span aria-hidden="true">{kernelMatches ? '✓' : '○'}</span>
            {kernelMatches
              ? t('编译配置已匹配', 'Build configuration matched')
              : t('尚无匹配的编译配置', 'No matching build configuration')}
          </li>
          <li className="check-note">
            <span aria-hidden="true">i</span>
            {t('开始运行时检查输入文件', 'Input files are checked at start')}
          </li>
        </ul>
      </div>
      {serverBuild && submittingOn && (
        <EngineProgress
          host={submittingOn}
          phase="building"
          waited={elapsedLabel(serverBuild.now - serverBuild.since, en)}
          progress={serverBuild.progress}
          engineId={serverBuild.progress.engine ?? null}
          en={en}
          hint={t(
            '编好后自动开始提交；同一批的其余站点会等它编完，不会重复编。同一源码快照编好后，后续运行会复用它。',
            'Submission starts once it is built; the other stations wait for this build instead of repeating it. Later runs reuse the built snapshot.',
          )}
        />
      )}
      {submittedPlan && (
        <Notice tone="info">
          <strong>{t('当前作业已提交资源', 'Current job: submitted resources')}</strong>
          <p>
            {t(
              `${submittedPlan.nodes} 节点 × 每节点 ${submittedPlan.coresPerNode} 核；${submittedPlan.ranks} 个进程，每进程 ${submittedPlan.threads} 线程；共 ${submittedPlan.totalCpus} 核。`,
              `${submittedPlan.nodes} nodes × ${submittedPlan.coresPerNode} cores per node; ${submittedPlan.ranks} processes × ${submittedPlan.threads} threads; ${submittedPlan.totalCpus} cores total.`,
            )}
          </p>
        </Notice>
      )}
      <h3>
        {persisted
          ? t('下次提交设置', 'Next submission settings')
          : t('本次提交设置', 'Submission settings')}
      </h3>
      <p className="muted">
        {t(
          '以下设置用于提交新作业，不会更改已提交作业的资源或阶段。当前实际阶段见运行进度。',
          'These settings apply to a new submission and do not change an existing job. See run progress for its current stage.',
        )}
      </p>
      {/* 运行位置和提交方式放在同一行：两者一起决定作业交到哪、怎么交。 */}
      <div className="run-settings">
        {render({
          ...fields[0],
          label: t('运行位置', 'Run location'),
          options: [
            { value: '', label: t('本机', 'Local') },
            ...(host && !servers.some((server) => server.host === host)
              ? [{ value: host, label: `${host} · ${t('未配置', 'Not configured')}` }]
              : []),
            ...servers.map((s) => ({ value: s.host, label: s.host })),
          ],
        })}
        {[
          'run-scheduler',
          'run-parallel',
          'run-nodes',
          'run-cores-per-node',
          'run-ranks',
          'run-threads',
          'run-workers',
          'run-cpus',
        ].flatMap((id) => {
          const field = fields.find((entry) => entry.id === id);
          return field ? [render(field)] : [];
        })}
        {!host && engine === 'rust' && (
          <p className="muted">
            {t(
              '本机 Rust 使用单进程：空间算例在线程间并行，单点算例每站 1 线程，多站通过并发站点数并行。',
              'Local Rust uses one process: spatial cases use threads, single-site cases use one thread per station, and station batches run concurrently.',
            )}
          </p>
        )}
        {/* 批量页也要有阶段/强制重跑：它们此前只进页面契约，界面靠 `{!batchCases}` 的引擎区
            渲染，批量时整段消失（GUI 审查 F-R-01）。单算例仍由下面的引擎区渲染，避免重复。 */}
        {batchCases &&
          ['run-stage', 'run-force'].flatMap((id) => {
            const field = fields.find((entry) => entry.id === id);
            return field ? [render(field)] : [];
          })}
      </div>
      {parallelProblem && <Notice tone="warning">{parallelProblem}</Notice>}
      {unknownMembers.length > 0 && (
        <Notice tone="warning">
          {t(
            `case.nml 里这些成员 CoLM 不认识，开跑会失败：${unknownMembers.join('、')}。请在模型参数里删除或改回官方成员名。`,
            `CoLM would reject these members in case.nml and the run would fail: ${unknownMembers.join(', ')}. Remove them or use official names.`,
          )}
        </Notice>
      )}
      {parallelPlan && (
        <div role="status" aria-live="polite">
          <p>
            {t(
              `${parallelPlan.nodes} 节点 × 每节点 ${parallelPlan.coresPerNode} 核；${parallelPlan.ranks} 个进程，每进程 ${parallelPlan.threads} 线程；总预算 ${parallelPlan.totalCpus} 核。`,
              `${parallelPlan.nodes} ${parallelPlan.nodes === 1 ? 'node' : 'nodes'} × ${parallelPlan.coresPerNode} cores per node; ${parallelPlan.ranks} ${parallelPlan.ranks === 1 ? 'process' : 'processes'} with ${parallelPlan.threads} ${parallelPlan.threads === 1 ? 'thread' : 'threads'} each; total CPU budget: ${parallelPlan.totalCpus}.`,
            )}
          </p>
          <p className="muted">
            {runServer?.memory_gb
              ? t(
                  `每节点配置的内存预算为 ${runServer.memory_gb} GB。`,
                  `Configured memory budget: ${runServer.memory_gb} GB per node.`,
                )
              : t(
                  '每节点内存预算未指定；提交到队列时使用队列默认值。',
                  'Memory per node is unspecified; queued jobs use the queue default.',
                )}{' '}
            {t(
              '此方案按资源预算生成；运行时还会检查模型与分块限制，尚未进行性能调优或内存用量预测。',
              'This plan follows the resource budget. Model and block limits are also checked at run time; performance and memory use have not been estimated.',
            )}
          </p>
        </div>
      )}
      {host && batchCases && !siteBatch && (
        <p className="muted">
          {t(
            '空间算例批量沿用每个算例的手动并行设置。',
            'Spatial batches use the manual parallel settings for each case.',
          )}
        </p>
      )}
      {localSiteNow && (
        <p className="muted">
          {batchCases
            ? t(
                '单点每站固定 1 线程；"同时运行的站点数"决定本机并行度，默认填满本机核数。',
                'Each single-point station runs one thread; the number of stations at once is the local parallelism, defaulting to the core count.',
              )
            : t(
                '单点模型单线程运行；要加速请批量跑多个站点。',
                'A single-point model runs one thread; run several stations to use the machine in parallel.',
              )}
        </p>
      )}
      {host &&
        !siteBatch &&
        (scheduler === 'slurm' ||
          (scheduler === 'auto' &&
            servers.find((server) => server.host === host)?.scheduler === 'slurm')) &&
        !servers.find((server) => server.host === host)?.memory_gb && (
          <p className="muted">
            {t(
              '没填内存：在按整节点给内存的 Slurm 分区（如 land 集群）上，会按申请的核数分摊节点内存，例如 8 个线程约拿到节点内存的 8/96。大区域或高分辨率的模拟请在计算资源里填"内存 GB"。',
              'No memory set: on Slurm partitions that hand out whole-node memory (such as the land cluster) the node memory is shared out by the cores requested, e.g. 8 threads get about 8/96 of it. For large or high-resolution regions, set "Memory GB" in Compute resources.',
            )}
          </p>
        )}
      {!batchCases && persisted?.execution_environment && (
        <p className="muted">
          {t('本次启动的线程设置', 'Thread setting for this launch')} ·{' '}
          {String(persisted.execution_environment.RAYON_NUM_THREADS ?? t('自动', 'Automatic'))}
          {persisted.execution_environment.COLM_MPIEXEC
            ? ` · ${t('启动器', 'Launcher')} ${String(persisted.execution_environment.COLM_MPIEXEC)}`
            : ''}
        </p>
      )}
      {disabled && (
        <Notice tone="warning">
          {t(
            '算例设置尚未保存、读取失败或正在加载。请先处理后再运行。',
            'Save or load the case settings successfully before running.',
          )}
        </Notice>
      )}
      {host && remoteSubmissionBlocked(remote) && (
        <Notice tone="warning">
          {t(
            '存在服务器作业。先核对真实终态，避免重复提交。',
            'Reconcile the existing server job before submitting again.',
          )}
        </Notice>
      )}
      {!kernelMatches && (
        <Notice tone="warning">
          {t(
            batchCases
              ? '没有与当前模型匹配的编译配置，请在模型版本页检查。'
              : '没有与当前模型匹配的编译配置。可在下方选择，或在模型版本页检查。',
            batchCases
              ? 'No compatible build configuration. Check Model versions.'
              : 'Select a compatible build configuration below, or check Model versions.',
          )}
        </Notice>
      )}
      {host && batchCases && (
        <Notice>
          {siteBatch
            ? t(
                '站点按节点打包运行：所有站点一次排进服务器上的队列，每个节点作业同时跑满这个节点的核数（站点数多就自动多开节点），跑完一个接着跑下一个。请保持此窗口打开直到站点都交上去；关闭窗口后已交上去的站点照常运行，没交上去的停止。',
                'Stations are packed per node: all of them join a queue on the server, each node job runs as many as the node has cores (more stations open more node jobs) and takes the next as one finishes. Keep this window open until every station is sent; closing it leaves sent stations running and stops the rest.',
              )
            : t(
                '同时运行数包含排队中的作业。请保持此窗口打开以继续提交；关闭窗口后已提交作业继续运行，尚未提交的站点停止。',
                'Concurrency includes queued jobs. Keep this window open to submit remaining stations. Closing it leaves submitted jobs running and stops unsent stations.',
              )}
        </Notice>
      )}
      {host && (
        <ServerLoadPanel
          host={host}
          load={serverLoad.host === host ? serverLoad.load : undefined}
          error={serverLoad.host === host ? serverLoad.error : undefined}
          at={serverLoad.host === host ? serverLoad.at : undefined}
          busy={loadBusy}
          partition={servers.find((server) => server.host === host)?.partition}
          en={en}
          onRefresh={() => void refreshLoad(true)}
        />
      )}
      {!batchCases && (
        <section className="run-engine" aria-label={t('引擎与计算阶段', 'Engine and stages')}>
          <h3>{t('引擎与计算阶段', 'Engine and stages')}</h3>
          <p className="muted">
            {t(
              '按算例自动匹配编译配置；不同配置均属于同一模型内核。',
              'The case automatically selects a build configuration of the same model kernel.',
            )}
          </p>
          <div className="form-grid">
            {fields
              .slice(1)
              .filter(
                (f) =>
                  ![
                    'run-parallel',
                    'run-nodes',
                    'run-cores-per-node',
                    'run-ranks',
                    'run-threads',
                    'run-workers',
                    'run-cpus',
                    'run-scheduler',
                    'run-input-fingerprints',
                  ].includes(f.id),
              )
              .map(render)}
          </div>
        </section>
      )}
      <Advanced
        title={t('更多选项与说明', 'More options and notes')}
        open={advancedOpen}
        onOpenChange={setAdvancedOpen}
      >
        {render(fields.find((field) => field.id === 'run-input-fingerprints')!)}
        <p className="muted">
          {t(
            '驱动数据始终跳过内容指纹，只记录数据集、路径、前缀和时段。此开关控制其他输入、程序及输出文件；关闭时仅记录来源和配置，开启后校验这些文件。模拟阶段会重新运行，驱动内容不作一致性认证。',
            'Forcing data never receive content fingerprints; only their dataset, paths, prefixes and period are recorded. This switch controls other inputs, programs and outputs. When off, only sources and settings are recorded; when on, those files are verified. Simulation runs again, and forcing contents are not certified.',
          )}
        </p>
        <p className="muted">
          {t(
            '点击“开始运行”时检查输入文件；若有缺失，将显示具体原因。',
            'Input files are checked when you start the run; missing inputs are reported.',
          )}
        </p>
        {host && (
          <p className="muted">
            {t(
              '首次源码构建若缺少 Rust/Cargo 或 CMake，会从官方下载安装到服务器用户目录，不需要 sudo。需要服务器联网并已有 C 编译器；已有工具直接复用。',
              'The first source build installs missing Rust/Cargo or CMake from official downloads into your server account, without sudo. Internet access and a C compiler are required; existing tools are reused.',
            )}
          </p>
        )}
      </Advanced>
      <NamelistPreview
        key={casePath}
        casePaths={batchCases ?? [casePath]}
        disabled={disabled}
        en={en}
      />
      <footer className="simulation-footer">
        {onBack ? (
          <ActionButton
            action="run-back"
            label={t('上一步', 'Back')}
            disabled={pending}
            run={back}
          />
        ) : (
          <span />
        )}
        <div className="actions">
          {canCancel && (
            <ActionButton
              action="run-cancel"
              kind="commit"
              label={cancelling ? t('正在停止…', 'Stopping…') : t('停止运行', 'Stop run')}
              disabled={cancelling}
              variant="danger"
              run={cancel}
            />
          )}
          <ActionButton
            action="run-submit"
            kind="commit"
            label={t('开始运行', 'Start run')}
            variant={completed ? 'secondary' : 'primary'}
            disabled={
              disabled ||
              pending ||
              !kernelMatches ||
              !!parallelProblem ||
              (!!host && remoteSubmissionBlocked(remote))
            }
            run={run}
          >
            {recovering
              ? t('核对运行记录…', 'Checking run records…')
              : pending
                ? t('运行中…', 'Running…')
                : t('开始运行', 'Start run')}
          </ActionButton>
          {completed && (
            <ActionButton
              action="run-view-results"
              label={
                openingResults ? t('正在打开站点结果…', 'Opening station results…') : resultsLabel
              }
              variant="primary"
              // 禁用时把原因放在 title/aria 上，鼠标悬停或读屏能知道为什么现在点不了。
              title={resultsBlockedReason ?? undefined}
              aria-description={resultsBlockedReason ?? undefined}
              disabled={resultsBlocked}
              run={() => viewResults().catch((e) => notify(String(e), true))}
            />
          )}
        </div>
      </footer>
      {view && !batchCases && (
        <section className="simulation-monitor" aria-live="polite">
          <div className="run-progress-head">
            <h3>{t('运行进度', 'Run progress')}</h3>
            <span className={`run-progress-chip is-${progressTone}`}>
              {statusLabels[view.status] ?? view.status}
            </span>
          </div>
          {/* 状态已经在右上角的标签里；这一行只说阶段，不再把"运行完成"重复一遍（2026-10-22 用户反馈）。 */}
          {view.stage && (
            <p role="status" className="run-progress-status">
              {stageLabels[view.stage] ?? view.stage}
            </p>
          )}
          {serverActivity && <p className="run-progress-activity">{serverActivity}</p>}
          {!!view.total && (
            <div className="run-progress-bar">
              <progress value={view.step ?? 0} max={view.total} />
              <span>
                {`${view.step ?? 0} / ${view.total} · ${Math.floor(((view.step ?? 0) / view.total) * 100)}%`}
                {simulatedDate
                  ? t(` · 模拟到 ${simulatedDate}`, ` · simulated to ${simulatedDate}`)
                  : ''}
              </span>
            </div>
          )}
          {!!jobFacts.length && (
            <dl className="run-progress-facts">
              {jobFacts.map((fact) => (
                <div key={fact.label}>
                  <dt>{fact.label}</dt>
                  <dd>{fact.value}</dd>
                </div>
              ))}
            </dl>
          )}
          <p className="path">
            {t('运行编号：', 'Run ID: ')}
            {view.runId || t('等待核对', 'Needs verification')}
          </p>
          {persisted?.error && persisted.status !== 'cancelled' && (
            <Notice tone="error">{persisted.error}</Notice>
          )}
          <div className="run-progress-log">
            <strong>{t('最新日志', 'Latest log')}</strong>
            <pre className="run-log">
              {view.lines.slice(-12).join('\n') ||
                (persisted?.location === 'remote'
                  ? t(
                      '服务器还没写出日志：作业可能还在排队或刚开始。软件每 10 秒自动核对一次。',
                      'The server has written no log yet: the job may still be queued or just starting. The app checks every 10 seconds.',
                    )
                  : t('暂无日志', 'No log yet'))}
            </pre>
          </div>
          {view.lines.length > 12 && (
            <Advanced title={t('查看完整日志', 'View the full log')}>
              <pre className="run-log">{view.lines.join('\n')}</pre>
            </Advanced>
          )}
        </section>
      )}
      {host &&
        remote != null &&
        persisted?.location === 'remote' &&
        remoteHost === host &&
        (matchesRemoteRun(persisted, remote) ||
          (persisted.progress?.host === host && persisted.status === 'unknown')) && (
          <>
            {remotePermissions.pending && (
              <Notice tone="warning">
                {t(
                  '提交身份尚未确认，先核对原作业。',
                  'Reconcile the original job; submission identity is unconfirmed.',
                )}
              </Notice>
            )}
            <div className="actions">
              <ActionButton
                action="remote-status"
                label={t('核对服务器状态', 'Check server status')}
                disabled={monitor}
                run={() => checkServerStatus()}
              />
              <ActionButton
                action="remote-cancel"
                kind="commit"
                label={t('取消任务', 'Cancel job')}
                disabled={busy || monitor || cancelling || !remotePermissions.cancel}
                run={() => remoteAction('remote_cancel')}
              />
              <ActionButton
                action="remote-fetch"
                kind="commit"
                label={t('取回结果', 'Fetch results')}
                disabled={busy || monitor || cancelling || !remotePermissions.fetch}
                run={() => remoteAction('remote_fetch')}
              >
                {fetching ? t('正在取回…', 'Fetching…') : t('取回结果', 'Fetch results')}
              </ActionButton>
            </div>
            {fetching ? (
              <Notice>
                {t(
                  `正在从 ${host} 取回本次运行的 NetCDF 历史文件和日志，保存后会显示本机路径。`,
                  `Fetching this run’s NetCDF history and logs from ${host}. The local path will appear here.`,
                )}
              </Notice>
            ) : receipt ? (
              <ResultFetchNotice key={receipt.run_case} receipt={receipt} en={en} />
            ) : (
              remotePermissions.fetch && (
                <p className="muted text-sm">
                  {t(
                    `查看图表无需下载。“取回结果”会把本次运行的 NetCDF 历史文件${fetchVars ? `（变量 ${fetchVars}）` : ''}和已有日志保存到本机运行目录。`,
                    `Charts work without downloading files. Fetch results saves this run’s NetCDF history${fetchVars ? ` (${fetchVars})` : ''} and available logs in the local run folder.`,
                  )}
                </p>
              )
            )}
            {remotePermissions.confirmStopped && (
              <Notice tone="warning">
                <p>
                  {t(
                    '仅在已核实计算节点上的本站点进程全部停止后关闭记录。此操作不终止进程，不认定成功；保留原提交和人工复核记录，并允许重试。请输入作业号确认：',
                    'Close this record only after verifying all station processes on the compute node have stopped. This does not kill processes or claim success; it preserves the submission and operator audit and permits retry. Enter the job ID to confirm:',
                  )}{' '}
                  {(remote as { record?: { job?: string } })?.record?.job}
                </p>
                <Input
                  aria-label={t('已停止站点的作业号', 'Stopped station job ID')}
                  value={stoppedJob}
                  onChange={(event) => setStoppedJob(event.target.value)}
                />
                <ActionButton
                  action="remote-confirm-stopped"
                  kind="commit"
                  label={t('确认已停止并关闭记录', 'Confirm stopped and close record')}
                  disabled={
                    busy ||
                    monitor ||
                    cancelling ||
                    !stoppedJob ||
                    stoppedJob !== (remote as { record?: { job?: string } })?.record?.job
                  }
                  run={() => remoteAction('remote_confirm_stopped')}
                />
              </Notice>
            )}
            {lastCheck && (
              <p className="muted" role="status">
                {t('上次核对', 'Last check')}{' '}
                {new Date(lastCheck.at).toLocaleTimeString(en ? 'en-US' : 'zh-CN')}
                {t('：', ': ')}
                {lastCheck.text}
              </p>
            )}
            <Advanced title={t('服务器作业详情', 'Server job details')}>
              <dl className="simulation-review">
                {remoteJobFacts(remote, en).map((fact) => (
                  <Fragment key={fact.label}>
                    <dt>{fact.label}</dt>
                    <dd>{fact.value}</dd>
                  </Fragment>
                ))}
              </dl>
              <Advanced title={t('原始记录（排错用）', 'Raw record (for troubleshooting)')}>
                <pre>{JSON.stringify(remote, null, 2)}</pre>
              </Advanced>
            </Advanced>
          </>
        )}
    </Card>
  );
}
