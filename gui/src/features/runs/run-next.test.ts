import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import ts from 'typescript';
import type { AppState, RunState } from '../../lib/types';
const require = createRequire(import.meta.url);
type Element = { type: string; props: Record<string, unknown>; children: unknown[] };
function render(
  record?: RunState,
  history: unknown[] = [],
  remoteStage?: string,
  otherRuns: Record<string, RunState> = {},
  batchCases?: string[],
  savedHost?: string,
  saveError?: string,
  remoteDirectory?: string,
  onBack?: () => void,
  expert = false,
) {
  const effects: (() => void | (() => void))[] = [];
  const contracts: {
    details?: { runs?: { run: { casePath: string } | null }[]; run?: unknown };
  }[] = [];
  const state = {
    selectedCase: {
      dir: '/case',
      entry: { name: '/case' },
      profile: {
        run_host: savedHost ?? (record?.location === 'remote' ? 'server' : null),
        remote_directory: remoteDirectory ?? null,
      },
    },
    language: 'zh',
    root: '/project',
    projectRunSettings: undefined as AppState['projectRunSettings'],
    expert,
    running: { ...otherRuns, ...(record ? { '/case': record } : {}) } as Record<string, RunState>,
    kernels: [],
    cases: [],
    version: null,
    versionRef: { id: 'official', revision: 1 },
  };
  const routes: unknown[][] = [],
    calls: string[] = [],
    errors: string[] = [],
    hostChanges: unknown[] = [];
  const invocations: { command: string; args: Record<string, unknown> }[] = [];
  let stateIndex = 0;
  const app = {
    state,
    navigate: (...args: unknown[]) => routes.push(args),
    openCase: async (...args: unknown[]) => routes.push(['openCase', ...args]),
    notify: (error: string) => errors.push(error),
    update: (patch: Partial<typeof state> | ((old: typeof state) => Partial<typeof state>)) =>
      Object.assign(state, typeof patch === 'function' ? patch(state) : patch),
  };
  const react = {
    useEffect: (effect: (typeof effects)[number]) => effects.push(effect),
    // The stored completion has already been reconciled; other boolean defaults are false.
    useState: (initial: unknown) => {
      const index = stateIndex++;
      return [
        initial === true && !expert
          ? false
          : initial === null
            ? (record?.progress?.remote ?? null)
            : initial,
        (value: unknown) => {
          if (index === 0) hostChanges.push(value);
        },
      ];
    },
    useRef: (current: unknown) => ({ current }),
    createElement: (type: string, props: Record<string, unknown>, ...children: unknown[]) => ({
      type,
      props: props ?? {},
      children,
    }),
  };
  const native = {
    invoke: async (command: string, args: Record<string, unknown>) => {
      if (command.startsWith('remote_load')) {
        invocations.push({ command, args });
        return null;
      }
      if (command === 'set_case_run_host') {
        calls.push(command);
        if (saveError) throw new Error(saveError);
      }
      return { servers: [] };
    },
    invokeJson: async (command: string, args: Record<string, unknown>) => {
      invocations.push({ command, args });
      calls.push(command);
      if (command === 'remote_job_record') return null;
      if (command === 'model_case_runs') return history;
      return command === 'remote_fetch'
        ? { run_case: '/run-copy' }
        : {
            record: {
              host: 'server',
              job: 'job',
              provenance: { stage: remoteStage ?? null, operation_id: record?.operation_id },
            },
            status: { state: 'finished', exit_code: 0 },
          };
    },
  };
  const text = readFileSync(new URL('./RunPanel.tsx', import.meta.url), 'utf8');
  const js = ts.transpileModule(text, {
    compilerOptions: {
      module: ts.ModuleKind.CommonJS,
      jsx: ts.JsxEmit.React,
      target: ts.ScriptTarget.ES2022,
    },
  }).outputText;
  const exports: { default?: (props: unknown) => Element } = {};
  const dependencies = (name: string) =>
    name === './NamelistPreview'
      ? { default: 'NamelistPreview' }
      : name === 'react'
        ? react
        : name === '../../lib/app-state'
          ? { useApp: () => app }
          : name === '../../lib/ipc'
            ? native
            : name === '../../lib/guide'
              ? {
                  usePageContract: (contract: (typeof contracts)[number]) =>
                    contracts.push(contract),
                }
              : name === '../../components/ui'
                ? Object.fromEntries(
                    ['Button', 'Card', 'Field', 'Input', 'Select', 'Advanced', 'Notice'].map(
                      (n) => [n, n],
                    ),
                  )
                : name === '../../components/ActionButton'
                  ? { ActionButton: 'ActionButton' }
                  : name === '../../lib/bilingual'
                    ? { bilingual: (zh: string) => zh }
                    : require(name);
  new Function('require', 'exports', 'React', js)(dependencies, exports, react);
  const tree = exports.default!({ casePath: '/case', batchCases, effectiveProfile: null, onBack });
  const elements: Element[] = [];
  function visit(value: unknown) {
    if (Array.isArray(value)) {
      value.forEach(visit);
      return;
    }
    if (value && typeof value === 'object' && 'children' in value) {
      let el = value as Element;
      // ActionButton 是界面按钮兼助手动作：按普通按钮的样子收进来，onClick 就是它的 run。
      if (el.type === 'ActionButton') {
        const props = el.props as { run: () => unknown; label: string };
        el = {
          ...el,
          type: 'Button',
          props: { ...el.props, onClick: () => props.run() },
          children: el.children.length ? el.children : [props.label],
        };
      }
      elements.push(el);
      el.children.forEach(visit);
    }
  }
  visit(tree);
  return {
    elements,
    contracts,
    back: elements.find((el) => el.type === 'Button' && el.children.includes('上一步')),
    next: elements.find(
      (el) =>
        el.type === 'Button' &&
        (el.children.includes('下一步：查看结果') || el.children.includes('查看站点结果')),
    ),
    stop: elements.find((el) => el.type === 'Button' && el.children.includes('停止运行')),
    remoteStatus: elements.find(
      (el) => el.type === 'Button' && el.children.includes('核对服务器状态'),
    ),
    remoteFetch: elements.find((el) => el.type === 'Button' && el.children.includes('取回结果')),
    location: elements.find((el) => el.type === 'Select'),
    effects,
    errors,
    hostChanges,
    routes,
    calls,
    invocations,
    state,
    recover: async () => {
      effects[1]();
      await new Promise<void>((resolve) => setImmediate(resolve));
    },
  };
}
const success: RunState = {
  case: '/case',
  run_id: 'one',
  status: 'succeeded',
  running: false,
  logs: [],
  stages: {},
  location: 'local',
  run_case: '/run-copy',
};

test('input validation is explained as a startup action rather than an incomplete checklist', () => {
  const page = render();
  const note = page.elements.find(
    (el) =>
      el.type === 'p' &&
      el.children.some(
        (text) => typeof text === 'string' && text.includes('点击“开始运行”时检查输入文件'),
      ),
  );
  assert.equal(note?.props.className, 'muted');
  assert.ok(!page.elements.some((el) => el.children.includes('启动时检查实际输入')));
});

test('batch Back preserves run resources and cannot leave while another local member is active', () => {
  let returned = 0;
  const page = render(
    undefined,
    [],
    undefined,
    {},
    ['/case', '/other'],
    undefined,
    undefined,
    undefined,
    () => {
      returned++;
    },
  );
  assert.ok(page.back);
  assert.equal(page.back.props.disabled, false);
  (page.back.props.onClick as () => void)();
  assert.equal(returned, 1);
  assert.deepEqual(page.state.projectRunSettings, {
    root: '/project',
    cases: ['/case', '/other'],
    batch: true,
    host: '',
    ranks: '1',
    threads: '1',
    workers: '1',
    autoWorkers: true,
    scheduler: 'auto',
    cpus: '',
    stage: '',
    force: false,
    preprocessors: 'rust',
    recordInputFingerprints: false,
  });
  const active = render(
    { ...success, status: 'failed' },
    [],
    undefined,
    { '/other': { ...success, case: '/other', running: true, status: 'running' } },
    ['/case', '/other'],
    undefined,
    undefined,
    undefined,
    () => {
      returned++;
    },
  );
  assert.equal(active.back?.props.disabled, true);
  (active.back!.props.onClick as () => void)();
  assert.equal(returned, 1);
  assert.equal(active.state.projectRunSettings, undefined);
});
test('completed simulation exposes next button and opens its case results', async () => {
  const page = render(success);
  assert.ok(page.next);
  assert.equal(page.next.props.disabled, false);
  await (page.next.props.onClick as () => Promise<void>)();
  assert.deepEqual(page.routes, [['case', 'results']]);
});
test('running, failed, cancelled and preprocessing-only runs have no next-result button', () => {
  for (const record of [
    { ...success, status: 'running', running: true },
    { ...success, status: 'failed' },
    { ...success, status: 'cancelled' },
    { ...success, requested_stage: 'mksrfdata' },
    { ...success, requested_stage: 'mkinidata' },
  ])
    assert.equal(render(record).next, undefined);
});
test('remote next opens results on the server without downloading the history', async () => {
  const page = render({
    ...success,
    location: 'remote',
    run_case: undefined,
    progress: {
      remote: {
        record: { host: 'server', job: 'job' },
        status: { state: 'finished', exit_code: 0 },
      },
    },
  });
  assert.ok(page.next);
  await (page.next.props.onClick as () => Promise<void>)();
  await new Promise<void>((resolve) => setImmediate(resolve));
  // 只核对一次作业终态；history 留在服务器上，结果页用 remote-read 读曲线和指标。
  assert.deepEqual(page.calls, ['remote_status']);
  assert.equal(
    page.state.running['/case'].run_case,
    undefined,
    'viewing results must not copy the whole history back',
  );
  assert.deepEqual(page.routes, [['case', 'results']]);
});

const completedHistory = {
  status: 'succeeded',
  operation_id: 'saved',
  run_case: '/saved-run',
  provenance: { ok: true, stage: null },
};
test('reopening a completed case restores next and its exact result directory', async () => {
  const page = render(undefined, [completedHistory]);
  await page.recover();
  const restored = page.state.running['/case'];
  assert.equal(restored.run_case, '/saved-run');
  assert.equal(restored.run_id, 'saved');
  assert.ok(render(restored).next);
});
test('history recovery never substitutes an older success for an unconfirmed latest run', async () => {
  for (const latest of [
    { ...completedHistory, status: 'failed' },
    { ...completedHistory, needs_reconciliation: true },
    { ...completedHistory, provenance: { ok: false } },
  ]) {
    const page = render(undefined, [latest, completedHistory]);
    await page.recover();
    assert.equal(page.state.running['/case'], undefined);
  }
});
test('recovered preprocessing completion does not offer simulation results', async () => {
  const page = render(undefined, [
    { ...completedHistory, provenance: { ok: true, stage: 'mksrfdata' } },
  ]);
  await page.recover();
  assert.equal(render(page.state.running['/case']).next, undefined);
});
test('remote reconciliation restores preprocessing stage before showing results', async () => {
  const page = render(
    {
      ...success,
      location: 'remote',
      run_case: undefined,
      progress: {
        remote: {
          record: { host: 'server', job: 'job' },
          status: { state: 'finished', exit_code: 0 },
        },
      },
    },
    [],
    'mkinidata',
  );
  await (page.next!.props.onClick as () => void)();
  await new Promise<void>((resolve) => setImmediate(resolve));
  assert.equal(page.state.running['/case'].requested_stage, 'mkinidata');
  assert.deepEqual(page.routes, []);
  assert.equal(render(page.state.running['/case']).next, undefined);
  // 预处理阶段没有模拟结果：点「查看结果」要说话，不能静默不动（2026-10-28 用户反馈）。
  assert.match(page.errors.join('\n'), /只到预处理阶段/);
});

test('a completed remote result opens straight from the server, without downloading history', async () => {
  // Reopened project: the ledger says the station finished but its local run copy only has the
  // configuration. Viewing results should not fetch the history; only a lightweight job-state
  // check is made before opening the results page on the server.
  const page = render(
    {
      ...success,
      location: 'remote',
      operation_id: 'ledger-operation',
      run_case: undefined,
      progress: { host: 'server' },
    },
    [],
    undefined,
    {},
    ['/case', '/other'],
  );
  assert.ok(page.next);
  assert.equal(page.next.props.disabled, false);
  (page.next.props.onClick as () => void)();
  await new Promise<void>((resolve) => setImmediate(resolve));
  assert.deepEqual(
    page.invocations
      .filter(({ command }) => command === 'remote_fetch' || command === 'remote_status')
      .map(({ command, args }) => [command, args.case]),
    [['remote_status', '/case']],
  );
  assert.deepEqual(page.routes, [['openCase', '/case', 'results']]);
  assert.equal(
    page.state.running['/case'].run_case,
    undefined,
    'the history stays on the server until the user explicitly fetches it',
  );
});

test('Stop remains visible when the primary batch case failed but another member is running', () => {
  const primary = { ...success, status: 'failed', running: false };
  const member = { ...success, case: '/other', status: 'running', running: true };
  assert.ok(render(primary, [], undefined, { '/other': member }).stop);
  assert.equal(render(primary).stop, undefined);
  assert.equal(
    render(primary, [], undefined, { '/other': { ...member, run_id: 'unrelated' } }).stop,
    undefined,
  );
});

test('old remote status and fetch cannot replace a newer local result', async () => {
  const local: RunState = {
    ...success,
    operation_id: 'local-operation',
    logs: ['latest local output'],
    run_case: '/local-new',
    progress: {
      remote: {
        record: { host: 'server', job: 'job' },
        status: { state: 'finished', exit_code: 0 },
      },
    },
  };
  const page = render(local);
  assert.equal(page.remoteStatus, undefined);
  assert.equal(page.remoteFetch, undefined);
  assert.strictEqual(page.state.running['/case'], local);
  assert.deepEqual(page.calls, []);
});

test('project batch results open the completed target instead of a previously selected case', async () => {
  const page = render(success, [], undefined, {}, ['/case', '/other']);
  assert.ok(page.next);
  await (page.next.props.onClick as () => Promise<void>)();
  assert.deepEqual(page.routes, [['openCase', '/case', 'results']]);
});

test('run location restores the saved case host, with active job host taking precedence', () => {
  const missing = render(undefined, [], undefined, {}, undefined, 'removed-server').location;
  assert.ok(
    missing?.children
      .flat(Infinity)
      .some(
        (child) =>
          child &&
          typeof child === 'object' &&
          (child as Element).type === 'option' &&
          (child as Element).props.value === 'removed-server',
      ),
  );
  assert.equal(
    render(undefined, [], undefined, {}, undefined, 'saved-server').location?.props.value,
    'saved-server',
  );
  assert.equal(
    render(
      { ...success, running: true, location: 'remote', progress: { host: 'running-server' } },
      [],
      undefined,
      {},
      undefined,
      'saved-server',
    ).location?.props.value,
    'running-server',
  );
  assert.equal(
    render(
      { ...success, location: 'remote', progress: { host: 'old-server' } },
      [],
      undefined,
      {},
      undefined,
      'saved-server',
    ).location?.props.value,
    'saved-server',
  );
  const batch = render(undefined, [], undefined, {}, ['/case'], 'saved-server');
  assert.equal(batch.location?.props.value, 'saved-server');
  assert.equal(batch.location?.props.disabled, true);
  batch.effects[3]();
  assert.deepEqual(batch.hostChanges, ['saved-server']);
});

test('changing run location persists the case preference before applying it', async () => {
  const page = render(undefined, [], undefined, {}, undefined, 'saved-server');
  await (page.location!.props.onChange as (e: unknown) => Promise<void>)({
    target: { value: 'new-server' },
  });
  assert.deepEqual(page.calls, ['set_case_run_host']);
  assert.equal(page.state.selectedCase.profile.run_host, 'new-server');
  assert.deepEqual(page.hostChanges, ['new-server']);
});

test('failed run location save retains the previous host and reports the error', async () => {
  const page = render(undefined, [], undefined, {}, undefined, 'saved-server', 'disk unavailable');
  await (page.location!.props.onChange as (e: unknown) => Promise<void>)({ target: { value: '' } });
  assert.equal(page.state.selectedCase.profile.run_host, 'saved-server');
  assert.deepEqual(page.hostChanges, []);
  assert.match(page.errors[0], /disk unavailable/);
});

test('active local jobs override a saved remote run location', () => {
  const page = render(
    { ...success, running: true, status: 'running', location: 'local' },
    [],
    undefined,
    {},
    undefined,
    'saved-server',
  );
  assert.equal(page.location?.props.value, '');
  page.effects[3]();
  page.effects[4]();
  assert.deepEqual(page.hostChanges, ['']);
});

test('server-native case keeps its owning host locked in the run panel', async () => {
  const page = render(
    undefined,
    [],
    undefined,
    {},
    undefined,
    'compute',
    undefined,
    '/srv/project/site',
  );
  assert.equal(page.location?.props.disabled, true);
  await (page.location!.props.onChange as (e: unknown) => Promise<void>)({ target: { value: '' } });
  assert.deepEqual(page.calls, []);
  assert.equal(page.state.selectedCase.profile.run_host, 'compute');
});

test('a fresh batch tolerates unrelated active runs without exposing their Stop control', () => {
  const page = render(
    undefined,
    [],
    undefined,
    { '/other': { ...success, case: '/other', run_id: 'other-run', running: true } },
    ['/case'],
  );
  assert.equal(page.stop, undefined);
});

test('an unknown remote batch job without an identity still offers explicit reconciliation', async () => {
  const page = render(
    {
      ...success,
      status: 'unknown',
      location: 'remote',
      running: true,
      progress: { host: 'server' },
    },
    [],
    undefined,
    {},
    ['/case'],
    'server',
  );
  assert.ok(page.remoteStatus);
  assert.equal(page.remoteStatus.props.disabled, false);
  assert.equal(page.remoteFetch?.props.disabled, true);
  await (page.remoteStatus.props.onClick as () => Promise<void>)();
  const reading = page.invocations.find((call) => call.command === 'remote_load')?.args;
  assert.equal(reading?.host, 'server');
  assert.equal(reading?.interactive, true);
  assert.ok(reading?.requestId);
});

test('refresh and host cleanup cancel only outstanding load requests from this panel', async () => {
  const page = render(undefined, [], undefined, {}, undefined, 'server');
  const cleanup = page.effects[9]();
  assert.ok(cleanup);
  page.effects[12]();
  page.effects[12]();
  cleanup();
  const [first, cancelFirst, second, cancelSecond] = page.invocations;
  assert.equal(first.command, 'remote_load');
  assert.equal(second.command, 'remote_load');
  assert.notEqual(first.args.requestId, second.args.requestId);
  for (const [load, cancel] of [
    [first, cancelFirst],
    [second, cancelSecond],
  ]) {
    assert.deepEqual(cancel, {
      command: 'remote_load_cancel',
      args: { requestId: load.args.requestId },
    });
  }
  await new Promise<void>((resolve) => setImmediate(resolve));
  assert.deepEqual(
    page.invocations.slice(4),
    [first, second].map(({ args }) => ({
      command: 'remote_load_finish',
      args: { requestId: args.requestId },
    })),
  );
  page.effects[12]();
  await new Promise<void>((resolve) => setImmediate(resolve));
  cleanup();
  assert.equal(page.invocations.at(-1)?.command, 'remote_load');
});

test('batch monitor belongs to the all-stations page while single-case progress remains visible', () => {
  const running: RunState = {
    case: '/case',
    running: true,
    status: 'running',
    logs: ['step'],
    stages: {},
    progress: { stage: 'colm', step: 1, total_steps: 10 },
  };
  const single = render(running);
  assert.equal(
    single.elements.filter(
      (el) => el.type === 'section' && el.props.className === 'simulation-monitor',
    ).length,
    1,
  );
  const batch = render(running, [], undefined, { '/other': { ...running, case: '/other' } }, [
    '/case',
    '/other',
  ]);
  assert.deepEqual(
    batch.contracts[0].details?.runs?.map(({ run }) => run?.casePath),
    ['/case', '/other'],
  );
  assert.equal(
    batch.elements.filter(
      (el) => el.type === 'section' && el.props.className === 'simulation-monitor',
    ).length,
    0,
  );
});

test('batch results remain available when the first station fails or another station still runs', async () => {
  for (const first of [
    { ...success, status: 'failed' },
    { ...success, status: 'running', running: true },
  ]) {
    const page = render(
      first,
      [],
      undefined,
      { '/other': { ...success, case: '/other', run_id: 'other' } },
      ['/case', '/other'],
    );
    assert.ok(page.next);
    assert.equal(page.next.props.disabled, false);
    await (page.next.props.onClick as () => Promise<void>)();
    assert.deepEqual(page.routes, [['openCase', '/other', 'results']]);
  }
});

test('remote batch keeps completed station results available while another station locks configuration', async () => {
  const page = render(
    {
      ...success,
      location: 'remote',
      progress: {
        remote: {
          record: { host: 'server', job: 'job' },
          status: { state: 'finished', exit_code: 0 },
        },
      },
    },
    [],
    undefined,
    {
      '/other': {
        ...success,
        case: '/other',
        location: 'remote',
        status: 'running',
        running: true,
      },
    },
    ['/case', '/other'],
    'server',
  );
  assert.ok(page.next);
  assert.equal(page.next.props.disabled, false);
  const resources = page.elements.filter((el) => el.type === 'Input' && el.props.type === 'number');
  assert.ok(resources.length > 0);
  assert.ok(resources.every((el) => el.props.disabled === true));
  await (page.next.props.onClick as () => Promise<void>)();
  assert.deepEqual(page.routes, [['openCase', '/case', 'results']]);
});

test('batch resource preferences are retained without clicking Back', () => {
  const page = render(undefined, [], undefined, {}, ['/case', '/other']);
  const save = page.effects.find((effect) => effect.toString().includes('const preferences'));
  assert.ok(save);
  save();
  assert.deepEqual(page.state.projectRunSettings?.cases, ['/case', '/other']);
  assert.equal(page.state.projectRunSettings?.batch, true);
  const persisted = page.state.projectRunSettings;
  save();
  assert.strictEqual(
    page.state.projectRunSettings,
    persisted,
    'unchanged preferences do not trigger a state-update loop',
  );
});

test('batch opens the successful remote station on the server without downloading it', async () => {
  const first = { ...success, status: 'failed' };
  const other: RunState = {
    ...success,
    case: '/other',
    run_id: 'other',
    location: 'remote',
    run_case: undefined,
    progress: {
      host: 'server',
      remote: {
        record: { host: 'server', job: 'job' },
        status: { state: 'finished', exit_code: 0 },
      },
    },
  };
  const page = render(first, [], undefined, { '/other': other }, ['/case', '/other'], 'server');
  assert.ok(page.next);
  assert.equal(page.next.props.disabled, false);
  (page.next.props.onClick as () => void)();
  await new Promise<void>((resolve) => setImmediate(resolve));
  assert.deepEqual(
    page.invocations
      .filter(({ command }) => command === 'remote_fetch' || command === 'remote_status')
      .map(({ command, args }) => [command, args.case]),
    [['remote_status', '/other']],
  );
  assert.deepEqual(page.routes, [['openCase', '/other', 'results']]);
  assert.strictEqual(page.state.running['/case'], first);
  assert.equal(
    page.state.running['/other'].run_case,
    undefined,
    'opening results keeps the history on the server; fetching stays explicit',
  );
});

test('delayed server defaults are not mistaken for automatically saved batch preferences', async () => {
  const source = ts.createSourceFile(
    'RunPanel.tsx',
    readFileSync(new URL('./RunPanel.tsx', import.meta.url), 'utf8'),
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.TSX,
  );
  let expression = '';
  function visit(node: ts.Node) {
    if (
      ts.isCallExpression(node) &&
      node.expression.getText(source) === 'useEffect' &&
      node.arguments[0].getText(source).includes("'remote_config'")
    )
      expression = node.arguments[0].getText(source);
    ts.forEachChild(node, visit);
  }
  visit(source);
  let resolve!: (value: unknown) => void;
  const changed: unknown[] = [];
  const context = {
    hadSavedSettings: { current: false },
    alive: { current: true },
    host: 'server',
    // 单点算例改到服务器上跑：服务器的调度器、CPU 默认值照样带入（只看当前运行位置）。
    siteCasesOnly: true,
    settings: { threads: '1', scheduler: 'auto', cpus: '' },
    invoke: () =>
      new Promise((done) => {
        resolve = done;
      }),
    setServers: () => {},
    setThreads: (value: string) => changed.push(value),
    setScheduler: (value: string) => changed.push(value),
    setCpus: (value: string) => changed.push(value),
    notify: () => {},
  };
  const js = ts.transpileModule(`const effect = (${expression});`, {
    compilerOptions: { target: ts.ScriptTarget.ES2022 },
  }).outputText;
  const effect = new Function(...Object.keys(context), `${js}; return effect;`)(
    ...Object.values(context),
  );
  effect();
  resolve({ servers: [{ host: 'server', threads: 8, scheduler: 'slurm', cpus: 16 }] });
  await new Promise<void>((done) => setImmediate(done));
  assert.deepEqual(changed, ['8', 'slurm', '16']);
  context.hadSavedSettings.current = true;
  changed.length = 0;
  effect();
  resolve({ servers: [{ host: 'server', threads: 16, scheduler: 'lsf', cpus: 32 }] });
  await new Promise<void>((done) => setImmediate(done));
  assert.deepEqual(changed, [], 'genuine saved preferences still win over server defaults');
});

test('run location and submission mode share one settings row', () => {
  const page = render(undefined, [], undefined, {}, undefined, 'server');
  const row = page.elements.find((el) => el.props.className === 'run-settings')!;
  const labels = row.children
    .flat()
    .filter((el): el is Element => !!el && typeof el === 'object')
    .map((el) => el.props.label);
  assert.deepEqual(labels.slice(0, 2), ['运行位置', '提交方式']);
  assert.ok(
    page.elements.some((el) => typeof el.type === 'function' && el.props.host === 'server'),
  );
});

test('multi-site review hides engine/stage overrides even in expert mode', () => {
  for (const expert of [false, true]) {
    const batch = render(
      undefined,
      [],
      undefined,
      {},
      ['/case', '/other'],
      undefined,
      undefined,
      undefined,
      undefined,
      expert,
    );
    const contract = batch.contracts[0] as unknown as { fields: { id: string }[] };
    assert.ok(
      !batch.elements.some(
        (el) => el.type === 'section' && el.props['aria-label'] === '引擎与计算阶段',
      ),
    );
    // 引擎/编译配置/前处理仍按算例各自决定；阶段与强制重跑对批量同样生效（R-04）。
    for (const id of ['run-advanced', 'run-kernel', 'run-engine', 'run-preprocessors'])
      assert.ok(!contract.fields.some((field) => field.id === id), id);
    for (const id of ['run-stage', 'run-force'])
      assert.ok(
        contract.fields.some((field) => field.id === id),
        id,
      );
    assert.ok(contract.fields.some((field) => field.id === 'run-workers'));
  }
  const single = render();
  assert.ok(
    single.elements.some(
      (el) => el.type === 'section' && el.props['aria-label'] === '引擎与计算阶段',
    ),
  );
});

test('single-case stages are visible exclusive buttons without enabling advanced settings', () => {
  const page = render();
  const buttons = page.elements.filter((el) => el.type === 'Button' && 'aria-pressed' in el.props);
  assert.deepEqual(
    buttons.map((el) => el.children[0]),
    [
      '全部（地表 → 初始化 → 主模拟）',
      '地表准备 (mksrfdata)',
      '初始化 (mkinidata)',
      '主模拟 (colm)',
    ],
  );
  assert.deepEqual(
    buttons.map((el) => el.props['aria-pressed']),
    [true, false, false, false],
  );
  assert.ok(buttons.every((el) => !el.props.disabled));
  const contract = page.contracts[0] as unknown as { fields: { id: string }[] };
  assert.ok(contract.fields.some((field) => field.id === 'run-stage'));
  assert.ok(!contract.fields.some((field) => field.id === 'run-advanced'));
  const running = render({
    run_id: 'active',
    running: true,
    status: 'running',
    location: 'local',
    case: '/case',
    logs: [],
    stages: {},
  });
  assert.ok(
    running.elements
      .filter((el) => el.type === 'Button' && 'aria-pressed' in el.props)
      .every((el) => el.props.disabled),
  );
});

test('a single server run shows what the server does, its step and date, the job and the latest log', () => {
  const remote = {
    record: { host: 'bd', job: 'run-1', scheduler: 'lsf', scheduler_id: '232924' },
    status: {
      state: 'running',
      log_tail: '=== colm-stage colm begin ===\nTIMESTEP = 2879 | DATE = 2003-04-01-82800\n',
    },
    stages: [['colm', 'begin']],
    progress: { step: 2879, date: '2003-04-01-82800', total_steps: 2880 },
  };
  const page = render({
    case: '/case',
    location: 'remote',
    running: true,
    status: 'running',
    logs: [],
    stages: {},
    progress: { host: 'bd', remote },
  });
  const strings = page.elements.flatMap((el) =>
    el.children.filter((child): child is string => typeof child === 'string'),
  );
  const text = strings.join('\n');
  assert.ok(text.includes('2879 / 2880 · 99%'), text);
  assert.ok(text.includes(' · 模拟到 2003-04-01'));
  assert.ok(text.includes('LSF · 作业号 232924'));
  assert.ok(
    page.elements.some(
      (el) =>
        el.type === 'pre' &&
        String(el.children[0]).includes('TIMESTEP = 2879 | DATE = 2003-04-01-82800'),
    ),
    'the latest log lines are visible without opening anything',
  );
  assert.ok(page.elements.some((el) => el.props.className === 'run-progress-activity'));
});

test('a remote batch with a finished first station still offers Stop and locks run settings', () => {
  const first = { ...success, location: 'remote' as const };
  const other = {
    ...success,
    case: '/other',
    run_id: 'other-ledger-operation',
    location: 'remote' as const,
    running: true,
    status: 'unknown',
    progress: { host: 'server' },
  };
  const page = render(first, [], undefined, { '/other': other }, ['/case', '/other'], 'server');
  assert.ok(page.stop, 'the unfinished second station keeps Stop visible');
  assert.equal(page.stop.props.disabled, false);
  assert.equal(page.location?.props.disabled, true);
  const fields = page.elements.filter((element) => ['Input', 'Select'].includes(element.type));
  assert.ok(fields.length > 1);
  assert.ok(fields.every((element) => element.props.disabled === true));
});

test('provenance enriches the matching restored ledger run without replacing a newer run', async () => {
  for (const operation_id of ['saved', 'newer']) {
    const restored = JSON.parse(
      JSON.stringify({
        ...success,
        operation_id,
        run_id: operation_id,
        run_case: undefined,
        requested_stage: undefined,
      }),
    );
    const page = render(restored, [
      { ...completedHistory, provenance: { ok: true, stage: 'mkinidata' } },
    ]);
    await page.recover();
    const current = page.state.running['/case'];
    assert.equal(current.operation_id, operation_id);
    if (operation_id === 'saved') {
      assert.equal(current.requested_stage, 'mkinidata');
      assert.equal(current.run_case, '/saved-run');
      assert.equal(render(current).next, undefined);
    } else {
      assert.strictEqual(current, restored);
    }
  }
});

test('a completed server result explains how to view it after switching the run location to local', async () => {
  const page = render(
    {
      ...success,
      location: 'remote',
      run_case: undefined,
      progress: { host: 'server' },
    },
    [],
    undefined,
    {},
    undefined,
    '',
  );
  assert.ok(page.next);
  await (page.next.props.onClick as () => Promise<void>)();
  assert.deepEqual(page.routes, []);
  assert.match(page.errors.join('\n'), /结果仍在服务器.*server.*运行位置/);
  assert.equal(
    page.invocations.some((row) => row.command === 'remote_status'),
    false,
  );
});
