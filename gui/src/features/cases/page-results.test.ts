import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import ts from 'typescript';
import {
  matchesRemoteRun,
  reconcileRemoteRun,
  remoteEndStatus,
  remoteRunPermissions,
} from '../runs/run-model';
import { caseSimulationDomain } from './model-settings';
import { chartVariables, readErrorText, variableOption } from '../results/variable-labels';
import { withCatalogLabels } from '../../lib/param-presentation';
import {
  clearParameterContextMarker,
  parameterContextKey,
  sameParameterContextIdentity,
} from '../studies/parameter-context-cache';
import { boundedMap, boundedMapSettled } from '../results/series';
import { comparisonCsv, comparisonKey } from '../results/analysis-state';

// Run the actual page callbacks with native IPC replaced; no duplicate task implementation.
function callback(page: string, name: string, context: Record<string, unknown>) {
  const path = new URL(page, import.meta.url),
    text = readFileSync(path, 'utf8');
  const source = ts.createSourceFile(
    path.pathname,
    text,
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.TSX,
  );
  let body: string | undefined;
  const visit = (node: ts.Node) => {
    if (ts.isFunctionDeclaration(node) && node.name?.text === name) body = node.getText(source);
    if (ts.isVariableDeclaration(node) && node.name.getText(source) === name && node.initializer)
      body = node.initializer.getText(source);
    ts.forEachChild(node, visit);
  };
  visit(source);
  assert.ok(body, `${name}: actual callback must exist`);
  const js = ts.transpileModule(`const run=(${body});`, {
    compilerOptions: { target: ts.ScriptTarget.ES2022 },
  }).outputText;
  return new Function(...Object.keys(context), `${js}; return run;`)(...Object.values(context)) as (
    ...args: unknown[]
  ) => Promise<unknown>;
}
const prep = './PreparationPage.tsx',
  research = '../studies/ResearchPage.tsx';
test('switching station context keeps mappings but invalidates completed station and flux files', async () => {
  const restore = callback('./StationPreparationPage.tsx', 'batchForCase', {});
  const batch = {
    context: 'A',
    form: { site_mode: 'igbp', src: 'stations.csv' },
    slots: [{ name: 'Tair' }],
    results: [{ id: 'site', met: 'met.nc', site: { path: 'site.nc' } }],
    flux: [{ path: 'flux.nc' }],
    stationsComplete: true,
  };
  assert.equal(await restore(batch, 'A', 'pc'), batch);
  assert.deepEqual(await restore(batch, 'B', 'pft'), {
    ...batch,
    context: 'B',
    form: { ...batch.form, site_mode: 'pft' },
    results: [],
    flux: [],
    stationsComplete: false,
  });
});
test('preparation callbacks retain native evidence and errors through both async layers', async () => {
  const shown: unknown[] = [],
    errors: string[] = [];
  const lock = { current: false };
  const work = callback(prep, 'work', {
    registerCloseGuard: () => () => {},
    lock,
    setBusy: () => {},
    setResult: (value: unknown) => shown.push(value),
    setError: (value: string) => errors.push(value),
    setDeclined: () => {},
    notify: () => {},
    t: (zh: string) => zh,
  });
  const inspection = { slots: [], time_start: '2008-01-01', time_end: '2010-01-01' };
  const inspect = callback(prep, 'inspect', {
    work,
    mode: 'netcdf',
    form: { src: '/source' },
    invoke: async () => inspection,
    setProbe: () => {},
    setSlots: () => {},
    setForm: () => {},
    preparedDestination: () => '/output',
  });
  assert.equal(await inspect(), inspection);
  assert.equal(shown.at(-1), inspection);
  const downloaded = { path: '/era5.nc', days: 7 };
  const execute = callback(prep, 'execute', {
    preparedSiteNameValid: () => true,
    preparedSiteDestination: (_directory: string, current: string) => current,
    rememberForm: () => {},
    t: (zh: string) => zh,
    prepDateValid: () => true,
    prepDateKey: (value: string) => value,
    work,
    mode: 'era5',
    form: { dst: '/era5.nc', lat: '1', lon: '2' },
    num: () => 1,
    invoke: async () => downloaded,
    setProduced: () => {},
    setForm: () => {},
    setInputsConsumed: () => {},
  });
  assert.equal(await execute(), downloaded);
  const report = { unresolved: 0, filled: 12 };
  const finish = callback(prep, 'finish', {
    work,
    slots: [],
    imported: [],
    gapOptions: () => ({}),
    invoke: async () => report,
    confirmOverwrite: (write: (overwrite: boolean) => Promise<unknown>) => write(false),
    setProduced: () => {},
    setImported: () => {},
    setInputsConsumed: () => {},
  });
  assert.deepEqual(await finish({ staged_path: '/stage', final_path: '/forcing.nc' }), {
    path: '/forcing.nc',
    ...report,
  });
  await assert.rejects(
    work(async () => {
      throw new Error('forcing missing');
    }),
    /forcing missing/,
  );
  assert.equal(errors.at(-1), 'Error: forcing missing');
  assert.equal(lock.current, false);
});
test('stopping data preparation reads as a decision, not a failure', async () => {
  const errors: string[] = [],
    declined: string[] = [],
    notices: [string, boolean | undefined][] = [];
  const work = callback(prep, 'work', {
    registerCloseGuard: () => () => {},
    lock: { current: false },
    setBusy: () => {},
    setResult: () => {},
    setError: (value: string) => errors.push(value),
    setDeclined: (value: string) => declined.push(value),
    notify: (message: string, error?: boolean) => notices.push([message, error]),
    t: (zh: string) => zh,
  });
  await assert.rejects(
    work(async () => {
      throw '已停止：数据准备被中断，输出文件可能不完整';
    }),
  );
  assert.equal(errors.at(-1), '');
  assert.match(declined.at(-1) ?? '', /^已停止。输出文件可能不完整/);
  assert.ok(!notices.some(([, error]) => error), 'no error banner for a stop');
  const calls: string[] = [];
  const stop = callback(prep, 'stopPreparation', {
    invoke: async (command: string) => (calls.push(command), 0),
    notify: (message: string) => notices.push([message, undefined]),
    t: (zh: string) => zh,
  });
  assert.equal(await stop(), 0);
  assert.deepEqual(calls, ['cancel_preparation']);
  assert.match(notices.at(-1)?.[0] ?? '', /没有正在进行的数据准备可停/);
});
test('research inspection and saved-model callbacks return backend evidence even if display context changes', async () => {
  const task = callback(research, 'task', {
    lock: { current: false },
    epoch: { current: 1 },
    setBusy: () => {},
    setError: () => {},
    tr: (_zh: string, en: string) => en,
    studyErrorText: (error: unknown) => String(error),
  });
  const evidence = {
    ok: false,
    warnings: ['parameter unavailable'],
    version: { id: 'soil', revision: 1 },
  };
  const ignored = () => {};
  const common = {
    task,
    executionIssue: null,
    hybridStudyModelRevision: (issue: unknown, model: unknown) => {
      if (issue) throw new Error('legacy study identity');
      return model;
    },
    invoke: async () => evidence,
    invokeJson: async () => evidence,
    state: { versionRef: { id: 'soil', revision: 1 }, root: '/project' },
    // U-01：研究页按“研究基线 / 已建研究记录的修订”读模型，不再直接读全局运行版本。
    studyBaseline: { id: 'soil', revision: 1 },
    studyModel: { id: 'soil', revision: 1 },
    kernel: '/kernel',
    preprocessors: 'rust',
    dir: '/case',
    effectiveCase: async () => '/preview',
    setPreflight: ignored,
    setHybridInfo: ignored,
    setResult: ignored,
    setHybridStudies: ignored,
    setContexts: ignored,
    spec: () => ({ caseRoot: '/project', specJson: '{}' }),
    member: 'm000001',
    aiCase: '/case',
    name: 'soil',
    studyDir: '/study',
    notify: ignored,
    refreshVersions: async () => {},
  };
  for (const name of ['check', 'inspectHybrid', 'checkHybrid', 'findStudies'])
    assert.equal(
      await callback(research, name, common)(),
      evidence,
      `${name} retains actual response`,
    );
  const rows = [{ name: 'DEF_TEST', scope_instance: { kind: 'global' } }];
  // 参数读取现在带着身份（模型修订/站点/编译配置/类型）出去再核对（GUI-14）：这里给两次读取
  // 各一份与 common 一致的桩身份，测试语义不变——仍验证返回行与改类型后的勾选搬迁。
  const contextIdentity = (spatial: boolean, types: number[]) => ({
    version: { id: 'soil', revision: 1 },
    kernel: '/kernel',
    sites: ['/case'],
    spatial,
    types,
  });
  const loadContext = (identity: ReturnType<typeof contextIdentity>) => ({
    ...common,
    parameterContextKey,
    sameParameterContextIdentity,
    clearParameterContextMarker,
    contextIdentityRef: { current: identity },
    loadedFor: { current: '' },
    failedFor: { current: '' },
  });
  const point = contextIdentity(false, []);
  assert.equal(
    await callback(research, 'loadContexts', {
      ...loadContext(point),
      sites: ['/case'],
      invokeJson: async () => rows,
      withCatalogLabels,
      spatialStudy: false,
      types: [],
      contextsRef: { current: [] },
      setParameters: ignored,
    })(point),
    rows,
  );
  // 格点研究改勾类型后行序会变：已勾的参数按参数与作用域搬到新行号上，不留在旧行号指向别的参数。
  const at = (index: number) => ({
    id: 'gradm',
    name: 'DEF_LC_GRADM',
    scope_instance: { kind: 'land-cover-class', scheme: 'IGBP', index },
  });
  let ticks: Record<string, unknown> = { '0': { enabled: true, min: '4', max: '9' } };
  const gridded = contextIdentity(true, [1, 10]);
  await callback(research, 'loadContexts', {
    ...loadContext(gridded),
    sites: ['/case'],
    invokeJson: async () => [at(1), at(10)],
    withCatalogLabels,
    spatialStudy: true,
    types: [1, 10],
    contextsRef: { current: [at(10)] },
    setParameters: (next: (old: typeof ticks) => typeof ticks) => {
      ticks = next(ticks);
    },
  })(gridded);
  assert.deepEqual(ticks, { '1': { enabled: true, min: '4', max: '9' } });
  const text = '[{"member":"m000001","validated":false}]';
  assert.equal(
    await callback(research, 'loadResult', {
      ...common,
      resultPath: 'metrics.json',
      invoke: async () => text,
    })(),
    text,
  );
  let updated = false;
  assert.equal(
    await callback(research, 'checkHybrid', {
      ...common,
      task: async (fn: (current: () => boolean) => Promise<unknown>) => fn(() => false),
      setResult: () => {
        updated = true;
      },
    })(),
    evidence,
  );
  assert.equal(updated, false, 'late native response does not overwrite a newly selected page');
});

test('resource and run reconciliation callbacks return the recorded failure to the assistant', async () => {
  const evidence = {
    record: { host: 'server', job: 'j1' },
    pending: null,
    status: { state: 'finished', exit_code: 1, log_tail: 'failed' },
  };
  const noop = () => {};
  const token = { active: true };
  const execute = callback('../resources/ResourcesPage.tsx', 'execute', {
    lock: { current: false },
    epoch: { current: token },
    setBusy: noop,
    setError: noop,
    setOutput: noop,
    t: (a: string) => a,
  });
  assert.equal(await execute('remote', async () => evidence), evidence);
  await assert.rejects(
    execute('remote', async () => {
      throw new Error('disconnected');
    }),
    /disconnected/,
  );
  let app = {
    running: {
      '/case': {
        case: '/case',
        run_id: 'r1',
        status: 'unknown',
        location: 'remote',
        progress: { remote: { host: 'server', job: 'j1' } },
        running: true,
        logs: [],
        stages: {},
      },
    },
  };
  const remote = { host: 'server', job: 'j1', pending: true, needs_reconciliation: true };
  const reconcile = callback('../runs/RunPanel.tsx', 'remoteAction', {
    host: 'server',
    currentHost: { current: 'server' },
    t: (_zh: string, en: string) => en,
    cancelLock: { current: false },
    lock: { current: false },
    monitor: false,
    remotePermissions: remoteRunPermissions(remote),
    latest: { current: app.running },
    casePath: '/case',
    currentCase: { current: '/case' },
    remote,
    invokeJson: async () => evidence,
    alive: { current: true },
    setRemote: noop,
    setMonitor: noop,
    notify: noop,
    reconcileRemoteRun,
    matchesRemoteRun,
    remoteEndStatus,
    remoteRunPermissions,
    update: (fn: (state: typeof app) => Partial<typeof app>) => {
      app = { ...app, ...fn(app) };
    },
  });
  const reply = (await reconcile('remote_status')) as Record<string, unknown>;
  assert.equal((reply.status as { exit_code: number }).exit_code, 1);
  assert.equal(app.running['/case'].status, 'failed');
  assert.equal(app.running['/case'].running, false);
});

test('Results full CSV uses the native unlimited reader and returns actual download-request evidence', async () => {
  const { fullSeriesCsv } = await import('../results/series');
  const page = '../results/ResultsPage.tsx',
    noop = () => {},
    epoch = { current: 1 };
  const task = callback(page, 'task', {
    lock: { current: false },
    epoch,
    setBusy: noop,
    setError: noop,
  });
  const data = {
    time: [0, 60],
    vars: { f_fsena: [1, null] },
    source_n: 2,
    n: 2,
    downsampled: false,
  };
  const calls: Record<string, unknown>[] = [],
    downloads: unknown[][] = [];
  const cache = {
    current: new Map([
      [
        JSON.stringify({ case: '/copy', vars: 'f_fsena', from: 0, to: 60, maxPoints: 2400 }),
        { ...data, source_n: 100, downsampled: true },
      ],
    ]),
  };
  const readSeries = callback(page, 'readSeries', {
    source: '/copy',
    en: false,
    readErrorText,
    useCallback: (fn: unknown) => fn,
    windowArgs: () => ({ from: 0, to: 60 }),
    cache,
    invokeJson: async (command: string, args: Record<string, unknown>) => {
      assert.equal(command, 'series');
      calls.push(args);
      return data;
    },
  });
  const context = {
    task,
    source: '/copy',
    variable: 'f_fsena',
    nativeVariable: true,
    singleRows: [],
    overviewMetric: () => undefined,
    bilingual: (zh: string) => zh,
    readSeries,
    fullSeriesCsv,
    download: (...args: unknown[]) => {
      downloads.push(args);
      return { status: 'download_requested', filename: args[0], mime_type: args[2] };
    },
    setExportNotice: noop,
    exportMessage: callback(page, 'exportMessage', { tr: (zh: string) => zh }),
    tr: (zh: string) => zh,
  };
  const result = (await callback(page, 'exportFullSeries', context)()) as Record<string, unknown>;
  assert.equal(calls[0].maxPoints, null);
  assert.equal(cache.current.size, 1);
  assert.equal(downloads.length, 1);
  assert.equal(downloads[0][0], 'copy-f_fsena.csv');
  assert.equal(result.status, 'download_requested');
  assert.equal(result.n, 2);
  assert.equal(result.downsampled, false);
  downloads.length = 0;
  await assert.rejects(
    callback(page, 'exportFullSeries', {
      ...context,
      task: async (fn: (current: () => boolean) => Promise<unknown>) => fn(() => false),
    })(),
    /分析条件已改变/,
  );
  assert.equal(downloads.length, 0, 'a late response does not download a different selection');
});

const resultRun = (index: number) => ({
  run_case: `/case/runs/${index}`,
  case_dir: '/case',
  case_name: 'case',
  status: 'succeeded',
});
const resultMetric = (index: number) => ({
  name: 'Qle',
  n: 2,
  rmse: index + 1,
  mae: 1,
  bias: 0,
  r2: 1,
  correlation: 1,
  nse: 1,
  kge: 1,
});
/**
 * ResultsPage 多站比较/重试的共享上下文：从页面源码抽出真实回调（比对/合并/失败分类/进度绑定），
 * 只有 metrics 网络层由用例给。这样测的是页面真实逻辑，而不是测试里重写一遍。
 */
function comparisonPage(
  metricRows: (
    args: Record<string, unknown>,
  ) => Promise<Record<string, unknown>[]> | Record<string, unknown>[],
  options: {
    entries?: number[];
    requestSeq?: { current: { single: number; multi: number } };
    unknown?: number;
    sourceError?: string;
    missingObs?: number;
  } = {},
) {
  const page = '../results/ResultsPage.tsx';
  const indexes = options.entries ?? [0, 1, 2];
  const runs = indexes.map((index) => resultRun(index));
  const comparisonEntries = runs.map((run, at) => ({ run, obs: `/obs/${indexes[at]}.nc` }));
  if (options.missingObs !== undefined) comparisonEntries[options.missingObs].obs = '';
  const requestSeq = options.requestSeq ?? { current: { single: 0, multi: 0 } };
  const published: Record<string, unknown>[] = [];
  const progress: unknown[] = [];
  const requests: Record<string, unknown>[] = [];
  const busy: boolean[] = [];
  const lock = { current: false };
  let progressState: unknown = null;
  const task = callback(page, 'task', {
    lock,
    epoch: { current: 1 },
    setBusy: (value: boolean) => busy.push(value),
    setError: () => {},
  });
  const comparisonSources = callback(page, 'comparisonSources', {
    projectRuns: runs,
    caseDirOfRunPath: () => '/case',
    boundedMap,
    invokeJson: async () => {
      if (options.sourceError) throw new Error(options.sourceError);
      return [];
    },
  });
  const comparisonMetricsFor = callback(page, 'comparisonMetricsFor', {
    comparisonSources,
    bilingual: (zh: string) => zh,
    invokeJson: async (command: string, args: Record<string, unknown>) => {
      requests.push({ command, ...args });
      return metricRows(args);
    },
    windowArgs: () => ({ from: null, to: null }),
    // 比较请求快照现在带时间基准（H-09）；测试上下文按模型钟提供规范化结果。
    timeBasisOf: () => ({
      kind: 'model_clock',
      utc_offset_seconds: null,
      calendar: 'standard',
      source: 'test',
    }),
  });
  const comparisonFailureReason = callback(page, 'comparisonFailureReason', {
    bilingual: (zh: string) => zh,
  });
  const splitSettledComparison = callback(page, 'splitSettledComparison', {
    comparisonFailureReason,
    bilingual: (zh: string) => zh,
  });
  const common = {
    task,
    executionIssue: null,
    hybridStudyModelRevision: (issue: unknown, model: unknown) => {
      if (issue) throw new Error('legacy study identity');
      return model;
    },
    comparisonEntries,
    projectRuns: runs.filter((_, index) => index !== options.unknown),
    from: '',
    to: '',
    spinup: '0',
    corrected: false,
    catalog: null,
    series: null,
    MAX_COMPARISON_RUNS: 20,
    requestSeq,
    comparisonTaskId: { current: 0 },
    comparisonKey,
    boundedMapSettled,
    comparisonConcurrency: () => 4,
    comparisonSources,
    comparisonMetricsFor,
    comparisonFailureReason,
    splitSettledComparison,
    windowArgs: () => ({ from: null, to: null }),
    timeBasisOf: () => ({
      kind: 'model_clock',
      utc_offset_seconds: null,
      calendar: 'standard',
      source: 'test',
    }),
    setComparisonProgress: (value: unknown) => {
      progressState =
        typeof value === 'function'
          ? (value as (previous: unknown) => unknown)(progressState)
          : value;
      progress.push(progressState);
    },
    setComparisonResult: (value: unknown) => published.push(value as Record<string, unknown>),
    bilingual: (zh: string) => zh,
  };
  return {
    task,
    runs,
    requests,
    published,
    progress,
    busy,
    lock,
    requestSeq,
    compare: callback(page, 'compare', common),
    retry: (comparisonFresh: boolean, snapshot?: unknown) =>
      callback(page, 'retryFailedComparison', {
        ...common,
        comparisonResult: snapshot ?? published.at(-1) ?? null,
        comparisonFresh,
      }),
  };
}

test('a comparison whose conditions change mid-flight cannot publish its stale rows', async () => {
  const requestSeq = { current: { single: 0, multi: 0 } };
  const page = comparisonPage(
    () => {
      // 计算进行中条件变了（例如换了窗口/编辑了清单）：请求序号前进，这份结果必须作废。
      requestSeq.current.multi++;
      return [resultMetric(0)];
    },
    { entries: [0], requestSeq },
  );
  const rows = (await page.compare()) as Record<string, unknown>[];
  assert.deepEqual(rows, [], 'a stale comparison returns no rows to its caller');
  assert.equal(
    page.published.length,
    0,
    'a late comparison cannot overwrite the current scope state',
  );
  assert.equal(page.progress.at(-1), null, 'its own progress is cleared even when stale');
});

test('a failed station keeps the successful comparison rows and is listed for retry', async () => {
  const page = comparisonPage((args) => {
    if (args.obs === '/obs/1.nc') throw new Error('history missing');
    return [resultMetric(Number(String(args.obs).match(/\d/)?.[0] ?? 0))];
  });
  const rows = (await page.compare()) as Record<string, unknown>[];
  assert.equal(rows.length, 2, 'the failed station no longer discards the successful rows');
  assert.deepEqual(
    rows.map((row) => row.site),
    ['/case/runs/0', '/case/runs/2'],
  );
  assert.equal(page.published.length, 1);
  const snapshot = page.published[0] as {
    id: string;
    rows: Record<string, unknown>[];
    failures: { runCase: string; obs: string; error: string; cancelled?: boolean }[];
    completedAt: number;
  };
  assert.equal(snapshot.rows.length, 2);
  assert.equal(snapshot.failures.length, 1);
  assert.equal(snapshot.failures[0].runCase, '/case/runs/1');
  assert.equal(snapshot.failures[0].obs, '/obs/1.nc');
  assert.match(snapshot.failures[0].error, /history missing/);
  assert.equal(snapshot.failures[0].cancelled, undefined, 'a real backend error is not a cancel');
  assert.equal(typeof snapshot.completedAt, 'number');
  // task 收尾：按钮不再忙、锁已释放、进度不属于任何任务了。
  assert.equal(page.busy.at(-1), false);
  assert.deepEqual(page.lock.current, false);
  assert.equal(page.progress.at(-1), null);
});

test('retry recomputes only the failed comparison entries and merges them into the snapshot', async () => {
  const failing = new Set(['/obs/1.nc']);
  const page = comparisonPage((args) => {
    if (failing.has(String(args.obs))) throw new Error('history missing');
    return [resultMetric(1)];
  });
  await page.compare();
  const first = page.published.at(-1)!;
  assert.equal((first.failures as unknown[]).length, 1);
  const firstCompletedAt = first.completedAt as number;
  // 条件已经改掉的快照不允许重试（按钮此时也是灰的）。
  const requestsBeforeStale = page.requests.length;
  await assert.rejects(page.retry(false)(), /条件已改/);
  assert.equal(page.requests.length, requestsBeforeStale, 'a stale retry does not call metrics');
  failing.clear();
  const requestedBefore = page.requests.length;
  const retryRows = (await page.retry(true)()) as Record<string, unknown>[];
  const retried = page.requests.slice(requestedBefore);
  assert.equal(retried.length, 1, 'only the failed entry is recomputed');
  assert.equal(retried[0].obs, '/obs/1.nc');
  assert.equal(retryRows.length, 3, 'retried rows merge with the rows kept from the first run');
  const next = page.published.at(-1)!;
  assert.equal(next.id, first.id, 'the retried snapshot keeps the same comparison key');
  assert.deepEqual(next.failures, []);
  assert.equal((next.rows as unknown[]).length, 3);
  assert.ok((next.completedAt as number) >= firstCompletedAt);
  assert.equal(page.progress.at(-1), null);
});

test('cancelling a comparison stops claiming entries that have not started', async () => {
  const requestSeq = { current: { single: 0, multi: 0 } };
  let release!: () => void;
  const gate = new Promise<void>((resolve) => {
    release = resolve;
  });
  let calls = 0;
  const page = comparisonPage(
    async () => {
      calls++;
      await gate;
      return [resultMetric(calls)];
    },
    { entries: [0, 1, 2, 3, 4, 5, 6, 7], requestSeq },
  );
  const pending = page.compare();
  // 本机四路并发先领取四条，其余仍可被取消。
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(calls, 4, 'the local concurrency limit claims four entries');
  requestSeq.current.multi++;
  release();
  const rows = (await pending) as unknown[];
  assert.deepEqual(rows, []);
  assert.equal(calls, 4, 'the remaining entries are never claimed after the conditions change');
  assert.equal(page.published.length, 0);
  assert.equal(page.progress.at(-1), null, 'a cancelled task still clears its own progress');
});

test('cancelled comparison entries are recorded as cancelled failures, not backend errors', () => {
  const page = '../results/ResultsPage.tsx';
  const failureReason = callback(page, 'comparisonFailureReason', {
    bilingual: (zh: string) => zh,
  });
  const split = callback(page, 'splitSettledComparison', {
    comparisonFailureReason: failureReason,
    bilingual: (zh: string) => zh,
  });
  const entries = [
    { run: resultRun(0), obs: '/obs/0.nc' },
    { run: resultRun(1), obs: '/obs/1.nc' },
    { run: resultRun(2), obs: '/obs/2.nc' },
  ];
  const { rows, failures } = split(entries, [
    { value: [resultMetric(0)] },
    { cancelled: true },
    { error: new Error('boom') },
  ]) as unknown as {
    rows: Record<string, unknown>[];
    failures: { runCase: string; obs: string; error: string; cancelled?: boolean }[];
  };
  assert.equal(rows.length, 1);
  assert.equal(failures.length, 2);
  assert.equal(failures[0].runCase, '/case/runs/1');
  assert.equal(failures[0].cancelled, true);
  assert.match(failures[0].error, /取消/);
  assert.equal(failures[1].cancelled, undefined);
  assert.match(failures[1].error, /boom/);
});

test('the default result prefers a successful run whose outputs are really available', () => {
  const page = '../results/ResultsPage.tsx';
  const statusOf = callback(page, 'statusOf', {}) as unknown as (run: unknown) => string;
  const preparedOnly = callback(page, 'preparedOnly', {}) as unknown as (run: unknown) => boolean;
  const usableRun = callback(page, 'usableRun', { preparedOnly }) as unknown as (
    run: unknown,
  ) => boolean;
  const preferredRun = callback(page, 'preferredRun', {
    statusOf,
    usableRun,
    preparedOnly,
  }) as unknown as (runs: unknown[], justCompleted?: string) => string;
  // 旧后端：只有 outputs_local 时按 complete/missing 回退；新后端 local_results 优先。
  assert.equal(statusOf({}), 'complete');
  assert.equal(statusOf({ outputs_local: false }), 'missing');
  assert.equal(statusOf({ outputs_local: false, local_results: { status: 'partial' } }), 'partial');
  assert.equal(statusOf({ local_results: { status: 'invalid' } }), 'invalid');
  assert.equal(statusOf({ outputs_local: true, local_results: { status: 'missing' } }), 'missing');
  const runs = [
    // legacy 占位（指向算例本身、没有结果）与只跑到预处理的运行都不能当默认。
    { run_case: '/case', legacy: true, status: 'needs_reconciliation', version: null },
    { run_case: '/case/runs/prep', status: 'succeeded', provenance: { stage: 'mksrfdata' } },
    { run_case: '/case/runs/failed', status: 'failed' },
    // 更新的成功运行本机却没有结果、也不在服务器上：默认应退到更早但结果完整的运行。
    { run_case: '/case/runs/newer', status: 'succeeded', outputs_local: false },
    { run_case: '/case/runs/complete', status: 'succeeded' },
  ];
  assert.equal(preferredRun(runs), '/case/runs/complete');
  // 刚跑完的运行优先（若它本身可用）。
  assert.equal(preferredRun(runs, '/case/runs/newer'), '/case/runs/newer');
  assert.equal(preferredRun(runs, '/case/runs/failed'), '/case/runs/complete');
  // 结果还在服务器上的运行可远程读，也可当默认。
  assert.equal(
    preferredRun([{ run_case: '/case/runs/remote', status: 'succeeded', server: 'hpc' }]),
    '/case/runs/remote',
  );
  // 只有占位/预处理运行时不选任何一条（页面会显示"尚无已记录的运行"）。
  assert.equal(
    preferredRun([
      { run_case: '/case', legacy: true, status: 'needs_reconciliation' },
      { run_case: '/case/runs/prep', status: 'succeeded', provenance: { stage: 'mkinidata' } },
    ]),
    '',
  );
});

test('comparison export refuses a stale snapshot and writes the snapshot conditions', async () => {
  const page = '../results/ResultsPage.tsx';
  const task = callback(page, 'task', {
    lock: { current: false },
    epoch: { current: 1 },
    setBusy: () => {},
    setError: () => {},
  });
  const request = {
    entries: [{ runCase: '/case/runs/a', obs: '/obs/a.nc' }],
    from: '2008-01-01T00:00',
    to: '2008-01-02T00:00',
    spinup: '8',
    corrected: true,
  };
  const result = {
    scope: 'multi',
    id: comparisonKey(request),
    request,
    rows: [
      {
        name: 'Qle',
        site: '/case/runs/a',
        comparison_obs: '/obs/a.nc',
        n: 2,
        rmse: 1,
      },
    ],
    failures: [],
    completedAt: 1,
  };
  const downloads: unknown[][] = [];
  const notices: string[] = [];
  const context = (gate: { ok: boolean; reason?: string }) => ({
    task,
    comparisonExportGate: gate,
    comparisonResult: result,
    comparisonCsv,
    download: (...args: unknown[]) => {
      downloads.push(args);
      return { status: 'saved', path: '/saved.csv' };
    },
    tr: (zh: string) => zh,
    exportMessage: () => 'saved',
    setExportNotice: (value: string) => notices.push(value),
  });
  await assert.rejects(
    callback(page, 'exportComparison', context({ ok: false, reason: 'conditions-changed' }))(),
    /重新运行比较/,
    'changing a comparison condition must block the old snapshot',
  );
  await assert.rejects(
    callback(page, 'exportComparison', context({ ok: false, reason: 'none' }))(),
    /先运行比较/,
  );
  assert.equal(downloads.length, 0);
  await callback(page, 'exportComparison', context({ ok: true }))();
  assert.equal(downloads.length, 1);
  const text = String(downloads[0][1]);
  assert.match(text, /2008-01-01T00:00/);
  assert.match(text, /2008-01-02T00:00/);
  assert.match(
    text,
    /,8,1,model_clock,Qle/,
    'spinup/corrected/basis columns come from the compare-time snapshot',
  );
  assert.equal(notices.at(-1), 'saved');
});

test('Results evaluation binds full metrics to the selected conditions and ignores stale responses', async () => {
  const page = '../results/ResultsPage.tsx';
  const rows = [
    { name: 'Qle', model_var: 'f_lfevpa', n: 9000, time: [0, 1], model: [1, 2], obs: [2, 3] },
  ];
  const published: Record<string, unknown>[] = [],
    calls: Record<string, unknown>[] = [];
  // evaluate 发布的是「条件快照」：key 与 request 在发起时定死，晚返回的结果不能写进来。
  const singleRequest = {
    caseDir: '/case',
    versionId: 'official',
    revision: 1,
    source: '/run',
    obs: '/obs',
    from: '',
    to: '',
    spinup: '0',
    corrected: false,
  };
  const requestSeq = { current: { single: 0, multi: 0 } };
  const context = {
    task: async (fn: (current: () => boolean) => Promise<unknown>) => fn(() => true),
    singleRequest,
    requestSeq,
    selectionKey: 'verified-selection',
    tr: (zh: string) => zh,
    windowArgs: () => ({ from: null, to: null }),
    setSingleResult: (value: Record<string, unknown>) => published.push(value),
    setSettingsOpen: () => {},
    invokeJson: async (command: string, args: Record<string, unknown>) => {
      calls.push(args);
      return command === 'evaluation_catalog' ? [{ name: 'Qle', available: true }] : rows;
    },
  };
  assert.equal(await callback(page, 'evaluate', context)(), rows);
  const snapshot = published.at(-1)!;
  assert.equal(snapshot.scope, 'single');
  assert.equal(snapshot.key, 'verified-selection');
  assert.deepEqual(snapshot.request, singleRequest);
  assert.deepEqual(snapshot.rows, rows);
  assert.deepEqual(snapshot.evaluation, [{ name: 'Qle', available: true }]);
  assert.equal(typeof snapshot.completedAt, 'number');
  assert.equal(calls[1].summaryOnly, false);
  assert.deepEqual(calls[1].pairVars, ['Qle']);
  assert.equal(calls[1].spinup, 0, 'metrics uses the request snapshot spinup');
  published.length = 0;
  let current = true;
  await callback(page, 'evaluate', {
    ...context,
    task: async (fn: (current: () => boolean) => Promise<unknown>) => fn(() => current),
    invokeJson: async (command: string) => {
      if (command === 'evaluation_catalog') return [{ name: 'Qle', available: true }];
      current = false;
      return rows;
    },
  })();
  assert.equal(
    published.length,
    0,
    'late response cannot overwrite metrics or the overview binding',
  );
  assert.deepEqual(
    await callback(page, 'evaluate', {
      ...context,
      invokeJson: async (command: string) => {
        assert.equal(command, 'evaluation_catalog', 'no metrics query without shared variables');
        return [{ name: 'FCH4', available: false, missing_model: ['f_methane_surf_flux_tot'] }];
      },
    })(),
    [],
  );
  const empty = published.at(-1)!;
  assert.equal(empty.key, 'verified-selection');
  assert.deepEqual(empty.rows, []);
  assert.deepEqual(empty.evaluation, [
    { name: 'FCH4', available: false, missing_model: ['f_methane_surf_flux_tot'] },
  ]);
});

test('result navigation opens 新建修改版 from the model-improvement action', async () => {
  const updates: unknown[] = [],
    routes: string[] = [];
  const improve = callback('../results/ResultsPage.tsx', 'improveModel', {
    update: (patch: unknown) => updates.push(patch),
    navigate: (route: string) => {
      routes.push(route);
      return true;
    },
  }) as unknown as () => boolean;
  assert.equal(improve(), true);
  // 模型改进 goes to 新建修改版 (research has no sidebar entry of its own).
  assert.deepEqual(updates, [{ versionsView: 'create' }]);
  assert.deepEqual(routes, ['versions']);
});

test('overview contract exposes optional evaluation conditions only while advanced settings are visible', () => {
  const page = readFileSync(new URL('../results/ResultsPage.tsx', import.meta.url), 'utf8');
  const start = page.indexOf('const fields: UiField[] ='),
    end = page.indexOf('const displayedSeries', start);
  const js = ts.transpileModule(page.slice(start, end), {
    compilerOptions: { target: ts.ScriptTarget.ES2022 },
  }).outputText;
  const noop = () => {};
  const context = {
    tr: (zh: string) => zh,
    state: { cases: [] },
    caseDir: '/case',
    en: false,
    source: '/run',
    runs: [],
    tabs: ['overview', 'catalog', 'series', 'evaluation', 'comparison', 'diagnostics', 'report'],
    tabIndex: (name: string) =>
      [
        'overview',
        'catalog',
        'series',
        'evaluation',
        'comparison',
        'diagnostics',
        'report',
      ].indexOf(name),
    // 分析范围（单站点/多站点）与"切回原站点页签"的 ref 也被 fields 回调引用。
    multiStation: false,
    // 窗口标签按时间基准显示（表单里的「（UTC）」不再硬编码）。
    timeBasisText: 'UTC',
    lastStationTab: { current: 'overview' },
    // 多站点比较的契约字段把结构化条目序列化成文本；这两个函数也在 fields 回调里被调用。
    comparisonEntries: [],
    comparisonText: () => '',
    applyComparisonText: () => {},
    // 页签的中英文字面量：源文件里的 tabLabels 对象也被 `fields` 回调引用。
    tabLabels: {
      en: [
        'Overview',
        'Data catalog',
        'Time series',
        'Observation evaluation',
        'Site comparison',
        'Diagnostics',
        'Report',
      ],
      zh: ['结果总览', '数据目录', '时序分析', '观测评估', '多站比较', '闭合诊断', '报告导出'],
    },
    tab: 'overview',
    series: null,
    diagnostic: null,
    advanced: false,
    settingsOpen: false,
    runChooser: false,
    busy: false,
    from: '',
    to: '',
    variable: 'f_lfevpa',
    catalog: { variables: [] },
    obs: '',
    spinup: '0',
    corrected: false,
    comparison: '',
    reportFormat: 'json',
    overviewRunLabel: () => '',
    chartVariables,
    overviewChoices: [],
    variableOption,
    setSource: noop,
    chooseRecordedRun: noop,
    setTab: noop,
    setAdvanced: noop,
    setFrom: noop,
    setTo: noop,
    setVariable: noop,
    chooseObservation: noop,
    setSpinup: noop,
    setCorrected: noop,
    setComparison: noop,
    setReportFormat: noop,
  };
  const fields = (extra: Record<string, unknown>) => {
    const values = { ...context, ...extra };
    return new Function(...Object.keys(values), `${js};return fields;`)(
      ...Object.values(values),
    ) as { id: string; set: (value: string) => void }[];
  };
  const hidden = fields({});
  assert.ok(!hidden.some((field) => field.id === 'result-advanced'));
  assert.ok(!hidden.some((field) => field.id === 'result-observation'));
  assert.ok(!hidden.some((field) => field.id === 'result-source'));
  assert.deepEqual(
    fields({ runChooser: true }).map((field) => field.id),
    ['result-source'],
  );
  assert.ok(fields({ settingsOpen: true }).some((field) => field.id === 'result-observation'));
  for (const id of ['result-from', 'result-to', 'result-spinup', 'result-corrected']) {
    assert.ok(!hidden.some((field) => field.id === id), `${id} must be hidden`);
    assert.ok(
      fields({ settingsOpen: true, advanced: true }).some((field) => field.id === id),
      `${id} must be available when expanded`,
    );
    assert.ok(
      fields({ tab: 'evaluation' }).some((field) => field.id === id),
      `${id} stays in the original evaluation tab`,
    );
  }
  let expanded = false;
  fields({
    settingsOpen: true,
    setAdvanced: (value: boolean) => {
      expanded = value;
    },
  })
    .find((field) => field.id === 'result-advanced')!
    .set('true');
  assert.equal(expanded, true);
});

test('automatic result preview requires the current catalog and rejects late replies', async () => {
  const path = new URL('../results/ResultsPage.tsx', import.meta.url),
    source = ts.createSourceFile(
      path.pathname,
      readFileSync(path, 'utf8'),
      ts.ScriptTarget.Latest,
      true,
      ts.ScriptKind.TSX,
    );
  let body = '';
  const visit = (node: ts.Node) => {
    if (
      ts.isCallExpression(node) &&
      node.expression.getText(source) === 'useEffect' &&
      node.arguments[0]?.getText(source).includes('readSeries(variable)')
    )
      body = node.arguments[0].getText(source);
    ts.forEachChild(node, visit);
  };
  visit(source);
  assert.ok(body);
  const js = ts.transpileModule(`const effect=(${body});`, {
    compilerOptions: { target: ts.ScriptTarget.ES2022 },
  }).outputText;
  const shown: unknown[] = [],
    errors: unknown[] = [],
    seriesErrors: unknown[] = [];
  let reads = 0;
  let resolve!: (value: unknown) => void;
  const pending = new Promise((resolveData) => {
    resolve = resolveData;
  });
  const context = {
    tab: 'overview',
    stationTarget: { current: '/case' },
    caseDir: '/case',
    source: '/current',
    variable: 'f_lfevpa',
    nativeVariable: true,
    catalogKey: '/current',
    selectedSeriesKey: 'current-series',
    en: false,
    readSeries: () => {
      reads++;
      return pending;
    },
    setSeries: (value: unknown) => shown.push(value),
    setSeriesKey: (value: unknown) => shown.push(value),
    // 曲线读取状态与整页 error 分开：失败只写进曲线区（seriesError），不占整页错误通道。
    setSeriesError: (value: unknown) => seriesErrors.push(value),
    setSeriesLoading: () => {},
    // 页面源码里的错误翻译（import 被剥掉）要作为自由变量补进 context。
    readErrorText: (error: unknown) => String(error),
    setError: (value: unknown) => errors.push(value),
  };
  const effect = (extra: Record<string, unknown>) => {
    const values = { ...context, ...extra };
    return new Function(...Object.keys(values), `${js};return effect;`)(
      ...Object.values(values),
    ) as () => undefined | (() => void);
  };
  effect({ catalogKey: '/old' })();
  assert.equal(reads, 0, 'a prior run catalog cannot trigger an unverified variable read');
  const cancel = effect({})();
  assert.equal(reads, 1);
  cancel?.();
  resolve({ time: [1], vars: { f_lfevpa: [2] } });
  await pending;
  await Promise.resolve();
  assert.deepEqual(shown, []);
  assert.deepEqual(errors, [], 'a cancelled preview does not use the whole-page error channel');
  assert.ok(!seriesErrors.some(Boolean), 'and reports no curve error');
  effect({ readSeries: async () => ({ time: [1], vars: { f_lfevpa: [2] } }) })();
  await Promise.resolve();
  await Promise.resolve();
  assert.equal(shown.at(-1), 'current-series');
  // 读取失败写进曲线区自己的错误状态，页面据此显示错误原文和重试，而不是一直“正在读取”。
  effect({
    readSeries: async () => {
      throw new Error('history missing for this window');
    },
  })();
  await Promise.resolve();
  await Promise.resolve();
  await Promise.resolve();
  assert.match(String(seriesErrors.at(-1)), /history missing for this window/);
});

test('the curve area distinguishes loading, failure, stale, empty and ready states', () => {
  const page = '../results/ResultsPage.tsx';
  const state = callback(page, 'curveStateOf', {}) as unknown as (input: {
    hasRequest: boolean;
    hasSeries: boolean;
    fresh: boolean;
    hasData: boolean;
    loading: boolean;
    error: string;
    manual: boolean;
  }) => string;
  const base = {
    hasRequest: true,
    hasSeries: false,
    fresh: false,
    hasData: false,
    loading: false,
    error: '',
    manual: false,
  };
  assert.equal(state({ ...base, hasRequest: false }), 'none', 'no run/variable yet');
  assert.equal(state({ ...base, error: 'boom' }), 'error', 'a failure is not a spinner');
  // 条件已改的旧曲线要先说「待更新」，不能一直显示正在读取。
  assert.equal(state({ ...base, hasSeries: true, loading: true }), 'stale');
  assert.equal(state({ ...base, hasSeries: true, fresh: true, hasData: true }), 'ready');
  assert.equal(state({ ...base, hasSeries: true, fresh: true, hasData: false }), 'empty');
  assert.equal(state({ ...base, loading: true }), 'loading');
  // 时序页要用户点「绘制时序」：还没点之前是 idle，不是加载中。
  assert.equal(state({ ...base, manual: true }), 'idle');
  assert.equal(state({ ...base, manual: false }), 'loading');
});

test('result time-window changes clear sampled curves while observation edits preserve the simulation', () => {
  const path = new URL('../results/ResultsPage.tsx', import.meta.url),
    source = ts.createSourceFile(
      path.pathname,
      readFileSync(path, 'utf8'),
      ts.ScriptTarget.Latest,
      true,
      ts.ScriptKind.TSX,
    );
  const effects: { dependencies: string; body: string }[] = [];
  const visit = (node: ts.Node) => {
    if (
      ts.isCallExpression(node) &&
      node.expression.getText(source) === 'useEffect' &&
      node.arguments[1]
    )
      effects.push({
        dependencies: node.arguments[1].getText(source).replace(/\s+/g, ''),
        body: node.arguments[0].getText(source),
      });
    ts.forEachChild(node, visit);
  };
  visit(source);
  let curve: unknown = 'old-window-series',
    key = 'old-window';
  const noop = () => {};
  const context = {
    epoch: { current: 0 },
    requestSeq: { current: { single: 0, multi: 0 } },
    setSeries: (value: unknown) => {
      curve = value;
    },
    setSeriesKey: (value: string) => {
      key = value;
    },
    // 清曲线时也清掉曲线区自己的读取状态（否则旧错误会挂在新条件上）。
    setSeriesError: noop,
    setSeriesLoading: noop,
    setSingleResult: noop,
    setDiagnostic: noop,
  };
  const run = (effect: { body: string }) => {
    const js = ts.transpileModule(`const effect=(${effect.body});`, {
      compilerOptions: { target: ts.ScriptTarget.ES2022 },
    }).outputText;
    new Function(...Object.keys(context), `${js};effect();`)(...Object.values(context));
  };
  const observations = effects.find((effect) => effect.dependencies.includes('obs'));
  assert.ok(observations);
  run(observations);
  assert.equal(curve, 'old-window-series');
  assert.equal(key, 'old-window');
  const window = effects.find((effect) => effect.dependencies === '[from,to]');
  assert.ok(window);
  run(window);
  assert.equal(curve, null);
  assert.equal(key, '');
});

test('preparation sends only active case or pending case settings to native data generation', async () => {
  const { casePreparationOptions, preparationSiteModes } = await import('./case-model');
  const legacy = {
    physics: { DEF_URBAN_RUN: '.true.', DEF_TUNING_CROP_PLANTING_DAY: '0', DEF_USE_PC: '.true.' },
    parameters: [],
  };
  const calls: { command: string; args: Record<string, unknown> }[] = [];
  const state = {
    version: { overlay: legacy },
    selectedCase: {
      profile: { classification: 'USGS' as const, subgrid: 'USGS', urban: false, crop: false },
    },
  };
  const produced: Record<string, string>[] = [];
  const run = async (preparation: ReturnType<typeof casePreparationOptions>, mode: string) => {
    const siteModes = preparationSiteModes(preparation.crop === true);
    const effectiveSiteMode = siteModes.includes(preparation.mode)
      ? preparation.mode
      : siteModes[0];
    const execute = callback(prep, 'execute', {
      preparedSiteNameValid: () => true,
      preparedSiteDestination: (_directory: string, current: string) => current,
      rememberForm: () => {},
      t: (zh: string) => zh,
      prepDateValid: () => true,
      prepDateKey: (value: string) => value,
      // 做好的站点文件记下来，"用于新算例"带着它去新建模拟。
      setProduced: (
        next: Record<string, string> | ((old: Record<string, string>) => Record<string, string>),
      ) => produced.push(typeof next === 'function' ? next({}) : next),
      work: async (fn: () => Promise<unknown>) => fn(),
      state,
      preparation,
      effectiveSiteMode,
      mode,
      confirmOverwrite: (write: (overwrite: boolean) => Promise<unknown>) => write(false),
      form: { dst: '/new-data.nc', rawdata: '/raw' },
      num: () => 1,
      optional: () => null,
      invoke: async (command: string, args: Record<string, unknown>) => {
        calls.push({ command, args });
        return [];
      },
      probe: {},
      choices: () => [],
      heights: () => null,
      setImported: () => {},
      setInputsConsumed: () => {},
    });
    await execute();
    return calls.at(-1)!;
  };
  let call = await run(casePreparationOptions(state.selectedCase.profile), 'site');
  assert.deepEqual(produced.at(-1), { site: '/new-data.nc' });
  assert.equal(call.args.mode, 'usgs');
  assert.equal(call.args.crop, false);
  call = await run(
    casePreparationOptions(state.selectedCase.profile, {
      form: { subgrid: 'PFT', landcover: 'IGBP' },
      caseValues: { DEF_TUNING_CROP_PLANTING_DAY: '120' },
    }),
    'site',
  );
  assert.equal(call.args.mode, 'pft');
  assert.equal(call.args.crop, true);
  call = await run(
    casePreparationOptions(
      { classification: 'IGBP', subgrid: 'PFT', urban: true, crop: true },
      { form: { landcover: 'USGS' } },
    ),
    'site',
  );
  assert.equal(call.args.mode, 'usgs');
  assert.equal(call.args.crop, false);
  call = await run(casePreparationOptions(state.selectedCase.profile), 'table');
  assert.equal((call.args.options as { land_cover_scheme: string }).land_cover_scheme, 'usgs');
  assert.equal(legacy.physics.DEF_USE_PC, '.true.');
});

test('process saves refresh history availability in both directions without resetting drafts', async () => {
  for (const bgc of [true, false]) {
    const request = { active: true },
      epoch = { current: request };
    let drafts: Record<string, string> = { 'DEF_hist_vars%ar': '.false.', DEF_other: 'draft' };
    let histories: unknown[] = [],
      reasons: Record<string, string> = {},
      disabled: string[] = [];
    const context = { entry: { dir: '/new-preview' }, profile: { bgc } };
    const refreshHistory = callback('./CasesPage.tsx', 'refreshHistory', {
      engine: 'fortran',
      epoch,
      state: { kernels: [{ dir: '/new-kernel' }] },
      compatibleKernel: (_kernels: unknown, profile: unknown) => {
        assert.equal(profile, context.profile);
        return { dir: '/new-kernel' };
      },
      invoke: async (name: string, args: Record<string, unknown>) => {
        if (name === 'read_case_nml') {
          assert.equal(args.caseDir, '/new-preview');
          return 'effective';
        }
        assert.equal(name, 'hist_vars');
        assert.deepEqual(args, {
          text: 'effective',
          engine: 'fortran',
          kernelDir: '/new-kernel',
          dir: '/new-preview',
        });
        return [
          {
            name: 'ar',
            on: true,
            settable: true,
            writable: bgc,
            blocked_by: bgc ? undefined : 'requires BGC',
          },
        ];
      },
      setHistoryVars: (v: unknown[]) => {
        histories = v;
      },
      setContextReason: (v: Record<string, string>) => {
        reasons = v;
      },
      setDisabledFields: (v: string[]) => {
        disabled = v;
      },
    });
    const change = callback('./CasesPage.tsx', 'changeCaseOptions', {
      processContext: null,
      dataRequest: 'current',
      dir: '/case',
      editingDisabled: false,
      loadFailed: false,
      dirty: false,
      lock: { current: false },
      t: (_zh: string, en: string) => en,
      physics: {},
      values: drafts,
      effectiveProfile: {},
      configurationKernel: undefined,
      exclusionPatch: () => ({ patch: { DEF_USE_BGC: String(bgc) }, closed: [] }),
      caseSimulationDomain,
      work: (fn: () => Promise<unknown>) => fn(),
      epoch,
      state: { versionRef: {}, selectedCase: undefined },
      versionId: 'official',
      revision: 1,
      invoke: async (name: string) => (name === 'model_case_context' ? context : undefined),
      setModelContext: () => {},
      setContextStale: () => {},
      contextStaleRef: { current: false },
      setValues: (apply: (old: Record<string, string>) => Record<string, string>) => {
        drafts = apply(drafts);
      },
      setSaved: () => {},
      setExplicitValues: () => {},
      setError: () => {},
      refreshHistory,
    });
    await change({ DEF_USE_BGC: String(bgc) });
    assert.deepEqual(histories, [
      { name: 'ar', settable: bgc, reason: bgc ? undefined : 'requires BGC', longName: undefined },
    ]);
    assert.deepEqual(disabled, bgc ? [] : ['DEF_hist_vars%ar']);
    assert.deepEqual(reasons, bgc ? {} : { 'DEF_hist_vars%ar': 'requires BGC' });
    assert.deepEqual(drafts, {
      'DEF_hist_vars%ar': '.false.',
      DEF_other: 'draft',
      DEF_USE_BGC: String(bgc),
    });
  }
});

test('history refresh ignores a response after leaving the case', async () => {
  const request = { active: true },
    epoch = { current: request };
  const refresh = callback('./CasesPage.tsx', 'refreshHistory', {
    engine: 'fortran',
    epoch,
    state: { kernels: [] },
    compatibleKernel: () => ({ dir: '/kernel' }),
    invoke: async (name: string) => {
      if (name === 'read_case_nml') return 'effective';
      request.active = false;
      return [];
    },
    setHistoryVars: () => assert.fail('stale history update'),
    setDisabledFields: () => assert.fail('stale disabled update'),
    setContextReason: () => assert.fail('stale reason update'),
  });
  await refresh({ entry: { dir: '/old-preview' }, profile: {} }, request);
});

test('case save stays successful when either context or history refresh fails after writing', async () => {
  for (const failure of ['context', 'history']) {
    const request = { active: true };
    const values = { DEF_field: 'new' };
    let saved: unknown;
    const notices: string[] = [];
    const calls: string[] = [];
    const save = callback('./CasesPage.tsx', 'save', {
      dir: '/case',
      epoch: { current: request },
      work: async (fn: () => Promise<unknown>) => fn(),
      periodProblem: () => null,
      values,
      saved: { DEF_field: 'old' },
      forcingDirty: false,
      forcingInput: null,
      effectiveProfile: null,
      state: { versionRef: null },
      physics: {},
      invoke: async (command: string) => {
        calls.push(command);
        if (command === 'model_case_context') {
          if (failure === 'context') throw new Error('context unavailable');
          return { entry: { dir: '/case' }, profile: {} };
        }
      },
      setSaved: (next: unknown) => {
        saved = next;
      },
      setExplicitValues: () => {},
      setDateDraft: () => {},
      setError: () => {},
      setModelContext: () => {},
      setContextStale: () => {},
      setReloadCount: () => {},
      forcingSaveConflict: () => false,
      contextStaleRef: { current: false },
      versionId: 'official',
      revision: 1,
      refreshHistory: async () => {
        throw new Error('history unavailable');
      },
      notify: (message: string) => notices.push(message),
      t: (_zh: string, en: string) => en,
    });
    await save();
    assert.deepEqual(saved, values);
    assert.deepEqual(calls, ['case_data_save', 'model_case_context']);
    assert.equal(notices.length, 1);
    assert.match(notices[0], /settings were saved, but refreshing the display failed/);
    assert.match(notices[0], /no need to save again/);
  }
});

for (const failure of ['write', 'context', 'history']) {
  test(`case option changes distinguish a ${failure} failure from a completed save`, async () => {
    const before = { DEF_flag: '.false.', DEF_removed: 'old', DEF_kept: 'keep' };
    const local = { values: { ...before }, saved: { ...before }, explicit: { ...before } };
    const request = { active: true };
    const notices: string[] = [];
    const change = callback('./CasesPage.tsx', 'changeCaseOptions', {
      processContext: null,
      dataRequest: 'current',
      dir: '/case',
      editingDisabled: false,
      loadFailed: false,
      dirty: false,
      lock: { current: false },
      t: (_zh: string, en: string) => en,
      physics: {},
      values: local.values,
      effectiveProfile: {},
      configurationKernel: undefined,
      caseSimulationDomain,
      exclusionPatch: () => ({ patch: { DEF_flag: '.true.', DEF_removed: null }, closed: [] }),
      work: (fn: () => Promise<unknown>) => fn(),
      epoch: { current: request },
      state: { versionRef: {}, selectedCase: undefined },
      versionId: 'official',
      revision: 1,
      invoke: async (name: string) => {
        if (name === 'case_data_save' && failure === 'write') throw new Error('write failed');
        if (name === 'model_case_context') {
          assert.deepEqual(local.saved, { DEF_flag: '.true.', DEF_kept: 'keep' });
          if (failure === 'context') throw new Error('context failed');
          return { entry: { dir: '/case' }, profile: {} };
        }
      },
      setModelContext: () => {},
      setContextStale: () => {},
      contextStaleRef: { current: false },
      setValues: (apply: (old: typeof before) => typeof before) => {
        local.values = apply(local.values);
      },
      setSaved: (apply: (old: typeof before) => typeof before) => {
        local.saved = apply(local.saved);
      },
      setExplicitValues: (apply: (old: typeof before) => typeof before) => {
        local.explicit = apply(local.explicit);
      },
      setError: () => {},
      refreshHistory: async () => {
        throw new Error('history failed');
      },
      notify: (message: string) => notices.push(message),
    });
    if (failure === 'write') {
      await assert.rejects(change({ DEF_flag: '.true.' }), /write failed/);
      assert.deepEqual(local, { values: before, saved: before, explicit: before });
      assert.deepEqual(notices, []);
    } else {
      await change({ DEF_flag: '.true.' });
      for (const value of Object.values(local))
        assert.deepEqual(value, { DEF_flag: '.true.', DEF_kept: 'keep' });
      assert.equal(notices.length, 1);
      assert.match(notices[0], /settings were saved, but refreshing the display failed/);
      assert.match(notices[0], new RegExp(`${failure} failed`));
    }
  });
}

test('ERA5 is auxiliary data and only finished table outputs seed new-case forcing', async () => {
  let produced: Record<string, string> = { met: '/old.nc' };
  let auxiliary = '';
  const setProduced = (
    next: Record<string, string> | ((old: Record<string, string>) => Record<string, string>),
  ) => {
    produced = typeof next === 'function' ? next(produced) : next;
  };
  const execute = callback(prep, 'execute', {
    preparedSiteNameValid: () => true,
    preparedSiteDestination: (_directory: string, current: string) => current,
    rememberForm: () => {},
    prepDateValid: () => true,
    prepDateKey: (value: string) => value,
    mode: 'era5',
    form: { dst: '/era5.nc', start: '2001-01-01', end: '2002-01-01' },
    work: async (fn: () => Promise<unknown>) => fn(),
    num: () => 1,
    invoke: async () => '/era5.nc',
    setProduced,
    setForm: (apply: (old: Record<string, string>) => Record<string, string>) => {
      auxiliary = apply({}).era5;
    },
    setInputsConsumed: () => {},
    t: (_zh: string, en: string) => en,
  });
  await execute();
  assert.deepEqual(produced, {});
  assert.equal(auxiliary, '/era5.nc');
  const calls: Record<string, unknown>[] = [];
  let confirmedPath = '';
  const finish = callback(prep, 'finish', {
    work: async (fn: () => Promise<unknown>) => fn(),
    slots: [],
    imported: [],
    gapOptions: () => ({}),
    confirmOverwrite: async (write: (overwrite: boolean) => Promise<unknown>, output: string) => {
      confirmedPath = output;
      return write(true);
    },
    invoke: async (_command: string, args: Record<string, unknown>) => {
      calls.push(args);
      return { unresolved: 0 };
    },
    setImported: () => {},
    setProduced,
    setInputsConsumed: () => {},
    t: (_zh: string, en: string) => en,
  });
  await finish({
    staged_path: '/staged.nc',
    final_path: '/final.nc',
    latitude: 30,
    longitude: 120,
  });
  assert.equal(confirmedPath, '/final.nc');
  assert.equal(calls[0].overwrite, true);
  assert.equal(produced.met, '/final.nc');
});

test('preparation keeps its close guard registered for the task lifetime, including failure', async () => {
  let guard: (() => string) | null = null;
  const work = callback(prep, 'work', {
    registerCloseGuard: (reason: () => string) => {
      guard = reason;
      return () => {
        guard = null;
      };
    },
    lock: { current: false },
    setBusy: () => {},
    setResult: () => {},
    setError: () => {},
    setDeclined: () => {},
    notify: () => {},
    t: (_zh: string, en: string) => en,
  });
  let finish: () => void = () => {};
  const running = work(
    () =>
      new Promise<void>((resolve) => {
        finish = resolve;
      }),
  );
  assert.equal(typeof guard, 'function');
  assert.match(guard!(), /closing interrupts/);
  finish();
  await running;
  assert.equal(guard, null);
  await assert.rejects(
    work(async () => {
      throw new Error('write failed');
    }),
    /write failed/,
  );
  assert.equal(guard, null);
});

test('table finalization asks about the actual destination before retrying an overwrite', async () => {
  const requests: boolean[] = [];
  let question = '';
  const confirmOverwrite = callback(prep, 'confirmOverwrite', {
    form: { dst: '/table-output-directory' },
    askConfirm: async (message: string) => {
      question = message;
      return true;
    },
    t: (_zh: string, en: string) => en,
  });
  const result = await confirmOverwrite(async (overwrite: boolean) => {
    requests.push(overwrite);
    if (!overwrite) throw new Error('产物已存在，未覆盖');
    return 'written';
  }, '/table-output-directory/station.nc');
  assert.equal(result, 'written');
  assert.deepEqual(requests, [false, true]);
  assert.match(question, /station\.nc/);
});

test('case option previews release after reads, failures, and stale responses', async () => {
  for (const outcome of ['success', 'failure', 'stale']) {
    const request = { active: true },
      epoch = { current: request },
      events: string[] = [];
    const context = { entry: { dir: '/preview' }, profile: {}, preview_token: 'owned' };
    const change = callback('./CasesPage.tsx', 'changeCaseOptions', {
      processContext: null,
      dataRequest: 'current',
      dir: '/case',
      editingDisabled: false,
      loadFailed: false,
      dirty: false,
      lock: { current: false },
      t: (_zh: string, en: string) => en,
      physics: {},
      values: {},
      effectiveProfile: {},
      configurationKernel: undefined,
      exclusionPatch: () => ({ patch: {}, closed: [] }),
      caseSimulationDomain,
      work: (fn: () => Promise<unknown>) => fn(),
      epoch,
      state: { versionRef: {}, selectedCase: undefined },
      versionId: 'official',
      revision: 1,
      invoke: async (name: string, args: unknown) => {
        if (name === 'model_case_context') {
          if (outcome === 'stale') request.active = false;
          return context;
        }
        if (name === 'model_case_context_release') {
          assert.deepEqual(args, { token: 'owned' });
          events.push('release');
        }
      },
      setModelContext: () => {},
      setContextStale: () => {},
      contextStaleRef: { current: false },
      setValues: () => {},
      setSaved: () => {},
      setExplicitValues: () => {},
      setError: () => {},
      notify: () => {},
      autoClosedText: () => '',
      errorText: String,
      refreshHistory: async () => {
        events.push('read');
        if (outcome === 'failure') throw new Error('read failed');
      },
    });
    await change({ DEF_USE_BGC: 'true' });
    assert.deepEqual(events, outcome === 'stale' ? ['release'] : ['read', 'release']);
  }
});

test('empty metrics remain a failed station on both comparison and retry', async () => {
  const page = comparisonPage((args) => (args.obs === '/obs/1.nc' ? [] : [resultMetric(0)]));
  await page.compare();
  assert.equal((page.published.at(-1)!.rows as unknown[]).length, 2);
  assert.match(
    String((page.published.at(-1)!.failures as { error: string }[])[0].error),
    /有效配对/,
  );
  await page.retry(true)();
  assert.equal((page.published.at(-1)!.rows as unknown[]).length, 2);
  assert.equal((page.published.at(-1)!.failures as unknown[]).length, 1);
});

test('missing source and source inventory errors fail only their station, including retry', async () => {
  for (const sourceError of [undefined, 'inventory unreadable']) {
    const page = comparisonPage(() => [resultMetric(0)], { unknown: 1, sourceError });
    await page.compare();
    assert.equal((page.published.at(-1)!.rows as unknown[]).length, 2);
    const failures = page.published.at(-1)!.failures as { runCase: string; error: string }[];
    assert.equal(failures.length, 1);
    assert.equal(failures[0].runCase, '/case/runs/1');
    assert.match(failures[0].error, sourceError ? /inventory unreadable/ : /已登记/);
    await page.retry(true)();
    assert.equal((page.published.at(-1)!.failures as unknown[]).length, 1);
  }
});

test('late series reads cannot repopulate a cache invalidated by a completed run', async () => {
  let release!: (value: unknown) => void;
  const cache = { current: new Map<string, unknown>() };
  const read = callback('../results/ResultsPage.tsx', 'readSeries', {
    source: '/copy',
    en: false,
    cache,
    readErrorText,
    useCallback: (fn: unknown) => fn,
    windowArgs: () => ({ from: null, to: null }),
    invokeJson: () =>
      new Promise((resolve) => {
        release = resolve;
      }),
  });
  const pending = read('Qle');
  cache.current = new Map();
  release({ time: [1], vars: { Qle: [2] } });
  await pending;
  assert.equal(cache.current.size, 0);
});

test('selected runs receive their own observation defaults without overwriting edits', async () => {
  for (const edited of [false, true]) {
    let entries: { run: unknown; obs: string }[] = [];
    let release!: (value: string) => void;
    const run = { ...resultRun(0), case_dir: '/source/case' };
    const toggle = callback('../results/ResultsPage.tsx', 'toggleComparisonRun', {
      comparisonEntries: entries,
      obs: '',
      MAX_COMPARISON_RUNS: 20,
      setComparisonEntries: (update: (rows: typeof entries) => typeof entries) => {
        entries = update(entries);
      },
      defaultObservation: (dir: string) => {
        assert.equal(dir, '/source/case');
        return new Promise<string>((resolve) => {
          release = resolve;
        });
      },
    });
    toggle(run);
    if (edited) entries = entries.map((entry) => ({ ...entry, obs: '/manual.nc' }));
    release('/matched.nc');
    await Promise.resolve();
    assert.equal(entries[0].obs, edited ? '/manual.nc' : '/matched.nc');
  }
});

test('automatic evaluation failures retain the manual evaluation retry action', () => {
  const text = readFileSync(new URL('../results/ResultsPage.tsx', import.meta.url), 'utf8');
  assert.match(
    text,
    /action="evaluate-observations"[\s\S]*?disabled={!source \|\| !obs \|\| busy}[\s\S]*?run={evaluate}/,
  );
  assert.match(text, /\[source, caseDir, versionId, revision\]/);
});

test('a comparison cancelled during source lookup never starts metrics', async () => {
  let live = true;
  const metricsFor = callback('../results/ResultsPage.tsx', 'comparisonMetricsFor', {
    comparisonSources: async () => {
      live = false;
      return [resultRun(0)];
    },
    invokeJson: () => {
      throw new Error('metrics must not start');
    },
  });
  assert.deepEqual(
    await metricsFor(
      { run: resultRun(0), obs: '/obs.nc' },
      {},
      [],
      () => ({}),
      () => live,
    ),
    [],
  );
});

test('settled comparison defensively records empty fulfilled results as failures', () => {
  const split = callback('../results/ResultsPage.tsx', 'splitSettledComparison', {
    bilingual: (zh: string) => zh,
  });
  const result = split([{ run: resultRun(0), obs: '/obs.nc' }], [{ value: [] }]) as unknown as {
    rows: unknown[];
    failures: { error: string }[];
  };
  assert.equal(result.rows.length, 0);
  assert.match(result.failures[0].error, /有效配对/);
});

test('comparison concurrency limits local and mixed work by CPU and remote-only work by SSH sessions', () => {
  const page = '../results/ResultsPage.tsx';
  const statusOf = callback(page, 'statusOf', {});
  const local = { run: { run_case: '/local' }, obs: '/obs' };
  const remote = {
    run: { run_case: '/remote', server: 'cluster', outputs_local: false },
    obs: '/obs',
  };
  for (const cpus of [1, 2, 8]) {
    const concurrency = callback(page, 'comparisonConcurrency', {
      statusOf,
      navigator: { hardwareConcurrency: cpus },
    });
    assert.equal(concurrency([local], []), Math.min(4, cpus));
    assert.equal(concurrency([local, remote], []), Math.min(4, cpus));
    assert.equal(concurrency([remote], []), 6);
    assert.equal(
      concurrency([remote], [{ ...remote.run, outputs_local: true }]),
      Math.min(4, cpus),
    );
  }
});

test('a missing observation fails only its own comparison row and never starts metrics for it', async () => {
  const p = comparisonPage(async () => [resultMetric(0)], { missingObs: 1 });
  await p.compare();
  assert.equal(p.requests.filter((request) => request.command === 'metrics').length, 2);
  const result = p.published[0] as {
    rows: unknown[];
    failures: { runCase: string; error: string }[];
  };
  assert.equal(result.rows.length, 2);
  assert.equal(result.failures.length, 1);
  assert.equal(result.failures[0].runCase, '/case/runs/1');
  assert.match(result.failures[0].error, /观测/);
});

test('a late preview or error cannot erase the newer station chart', async () => {
  for (const fail of [false, true]) {
    let preview: unknown;
    const setPreview = (value: unknown) => {
      preview = typeof value === 'function' ? value(preview) : value;
    };
    const open = (path: string, invoke: () => Promise<unknown>) =>
      callback('./StationGapReport.tsx', 'load', {
        report: {},
        path,
        invoke,
        setPreview,
        current: undefined,
      });
    let finish!: () => void;
    const old = open(
      'old',
      () =>
        new Promise((resolve, reject) => {
          finish = () => (fail ? reject(new Error('stale error')) : resolve({ variable: 'old' }));
        }),
    )('old');
    await open('new', async () => ({ variable: 'new' }))('new');
    finish();
    if (fail) await assert.rejects(old, /stale error/);
    else await old;
    assert.deepEqual(preview, { report: {}, path: 'new', data: { variable: 'new' } });
  }
});

test('the native station picker holds the edit lock and releases it before applying a choice', async () => {
  const page = './StationPreparationPage.tsx';
  const lock = { current: false },
    stop = { current: false };
  const changes: string[] = [];
  const task = callback(page, 'task', {
    lock,
    stop,
    setStatus: () => {},
    setStopped: () => {},
    setError: () => {},
  });
  let finish!: (path: string) => void;
  let count = 0;
  const pick = callback(page, 'pick', {
    task,
    stop,
    t: (zh: string) => zh,
    invoke: () =>
      new Promise<string>((resolve) => {
        count++;
        finish = resolve;
      }),
    edit: (k: string, path: string) => {
      assert.equal(lock.current, false);
      changes.push(k, path);
    },
    setError: (e: string) => assert.fail(e),
  });
  const dialog = pick('dst', true);
  assert.equal(lock.current, true);
  await pick('dst', true);
  assert.equal(count, 1);
  finish('/chosen');
  await dialog;
  assert.deepEqual(changes, ['dst', '/chosen']);
  const cancelled = pick('dst', true);
  stop.current = true;
  finish('/ignored');
  await cancelled;
  assert.deepEqual(changes, ['dst', '/chosen']);
});

test('both station preparation paths open the prepared files in single-site mode', async () => {
  type Seed = { multiSiteEnabled: boolean; form: { site: string; met: string } };
  const seeds: Seed[] = [];
  const ctx = {
    update: (patch: { newCaseSeed: Seed }) => seeds.push(patch.newCaseSeed),
    navigate: () => true,
    ready: () => true,
    setup: { crop: false },
    f: { site_mode: 'igbp', dst: '/out', rawdata: '/raw' },
    canUse: true,
    imported: [],
    produced: { site: '/site.nc', met: '/met.nc' },
  };
  await callback(
    './StationPreparationPage.tsx',
    'openStationCase',
    ctx,
  )({ site: { path: '/site.nc' }, met: '/met.nc' });
  await callback(prep, 'useForNewCase', ctx)();
  assert.equal(seeds.length, 2);
  for (const seed of seeds) {
    assert.equal(seed.multiSiteEnabled, false);
    assert.equal(seed.form.site, '/site.nc');
    assert.equal(seed.form.met, '/met.nc');
  }
});
