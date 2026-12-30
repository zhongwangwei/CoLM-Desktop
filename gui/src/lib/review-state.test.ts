import assert from 'node:assert/strict';
import test from 'node:test';
import { readFileSync } from 'node:fs';
import ts from 'typescript';
import { selectionAfterPrune, withoutRevisions } from './model-tidy';
import { closeReasons, navigationBlock } from './navigation-guard';

function source(path: string) {
  return ts.createSourceFile(
    path,
    readFileSync(new URL(path, import.meta.url), 'utf8'),
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.TSX,
  );
}
function expression(ast: ts.SourceFile, match: (node: ts.Node) => boolean) {
  let found: ts.Node | undefined;
  const visit = (node: ts.Node) => {
    if (match(node)) found = node;
    ts.forEachChild(node, visit);
  };
  visit(ast);
  assert.ok(found);
  return found.getText(ast);
}
function evaluate<T>(code: string, context: Record<string, unknown>): T {
  const js = ts.transpileModule(`const result = (${code});`, {
    compilerOptions: { target: ts.ScriptTarget.ES2022 },
  }).outputText;
  return new Function(...Object.keys(context), `${js}; return result;`)(
    ...Object.values(context),
  ) as T;
}

test('manual cache pruning replaces a removed explicit choice and preserves no explicit choice', async () => {
  const ast = source('../features/settings/SettingsPage.tsx');
  const runCode = expression(
    ast,
    (node) =>
      ts.isArrowFunction(node) &&
      ts.isVariableDeclaration(node.parent) &&
      node.parent.name.getText(ast) === 'run',
  );
  for (const chosenVersion of [{ id: 'official', revision: 1 }, null]) {
    let state = {
      versions: [1, 2].map((revision) => ({ version: { id: 'official', revision } })),
      versionRef: { id: 'official', revision: 1 },
      chosenVersion,
    };
    const run = evaluate<(dry: boolean) => Promise<void>>(runCode, {
      setBusy: () => {},
      setMessage: () => {},
      setReport: () => {},
      invokeJson: async () => ({ removed: [{ id: 'official', revision: 1 }], bytes: 0 }),
      update: (patch: (old: typeof state) => Partial<typeof state>) => {
        state = { ...state, ...patch(state) };
      },
      selectionAfterPrune,
      withoutRevisions,
      formatBytes: () => '0',
      t: (zh: string) => zh,
    });
    await run(false);
    assert.deepEqual(state.versionRef, { id: 'official', revision: 2 });
    assert.deepEqual(state.chosenVersion, chosenVersion ? { id: 'official', revision: 2 } : null);
  }
});

test('a completion seen on Compare does not notify later when leaving the page', () => {
  const ast = source('../App.tsx');
  const effect = expression(
    ast,
    (node) =>
      ts.isArrowFunction(node) &&
      ts.isCallExpression(node.parent) &&
      node.parent.expression.getText(ast) === 'useEffect' &&
      node.getText(ast).includes('notifiedBenchTasks.current'),
  );
  const state = { route: 'compare', language: 'zh' };
  const seen = new Set<string>();
  let updates = 0;
  const run = evaluate<() => void>(effect, {
    state,
    notifiedBenchTasks: { current: seen },
    benchTasks: { tasks: [{ id: 'finished', state: 'done' }] },
    update: () => {
      updates++;
    },
    benchTaskNotice: () => 'done',
  });
  run();
  assert.equal(seen.has('finished'), true);
  state.route = 'project';
  run();
  assert.equal(updates, 0);
});

test('operation close guards remain registered until release without blocking navigation', () => {
  const ast = source('./app-state.tsx');
  const registerCode = expression(
    ast,
    (node) =>
      ts.isCallExpression(node) &&
      ts.isVariableDeclaration(node.parent) &&
      node.parent.name.getText(ast) === 'registerCloseGuard',
  );
  const closeGuards = { current: new Set<() => string | null>() };
  const register = evaluate<(guard: () => string | null) => () => void>(registerCode, {
    closeGuards,
    useCallback: (fn: unknown) => fn,
  });
  const release = register(() => 'Background operation is still running');
  assert.equal(navigationBlock({ route: 'history' }, { route: 'project' }, []), null);
  assert.deepEqual(closeReasons(closeGuards.current, {}, String), [
    'Background operation is still running',
  ]);
  release();
  assert.deepEqual(closeReasons(closeGuards.current, {}, String), []);
});

test('local OpenBench task and operation guards produce one close warning in either language', () => {
  for (const language of ['zh', 'en']) {
    const app = source('../App.tsx');
    const compare = source('../features/compare/ComparePage.tsx');
    const appGuard = evaluate<() => string | null>(
      expression(
        app,
        (node) =>
          ts.isCallExpression(node) &&
          node.expression.getText(app) === 'useCloseGuard' &&
          node.getText(app).includes('benchTasks.tasks'),
      ),
      {
        useCloseGuard: (guard: unknown) => guard,
        benchTasks: { tasks: [{ host: '', state: 'running' }] },
        state: { language },
      },
    );
    const operationGuard = evaluate<() => string | null>(
      expression(
        compare,
        (node) =>
          ts.isCallExpression(node) && node.expression.getText(compare) === 'registerCloseGuard',
      ),
      {
        registerCloseGuard: (guard: unknown) => guard,
        host: '',
        t: (zh: string, en: string) => (language === 'en' ? en : zh),
      },
    );
    assert.ok(appGuard());
    assert.deepEqual(closeReasons([appGuard, operationGuard], {}, String), [appGuard()]);
  }
});

test('refreshing versions clears a deleted explicit choice without rebinding a case', async () => {
  const ast = source('./app-state.tsx');
  const code = expression(
    ast,
    (node) =>
      ts.isCallExpression(node) &&
      ts.isVariableDeclaration(node.parent) &&
      node.parent.name.getText(ast) === 'refreshVersions',
  );
  const removed = { id: 'soil', revision: 2 };
  const official = { version: { id: 'official', revision: 3 } };
  let state = {
    versions: [official, { version: removed }],
    versionRef: removed,
    chosenVersion: removed as typeof removed | null,
  };
  const calls: unknown[] = [];
  const run = evaluate<() => Promise<void>>(code, {
    useCallback: (fn: unknown) => fn,
    selectionAfterPrune,
    notify: () => {},
    invokeJson: async (command: string, args: unknown) => {
      calls.push([command, args]);
      return [official];
    },
    update: (patch: (old: typeof state) => Partial<typeof state>) => {
      state = { ...state, ...patch(state) };
    },
  });
  await run();
  assert.equal(state.chosenVersion, null);
  assert.deepEqual(state.versionRef, official.version);
  assert.deepEqual(
    calls,
    [['model_list', { registryOnly: true }]],
    'refresh must not freeze the current source',
  );
});

test('a failed registry read after cleaning 49 revisions keeps the deletion result and surviving choices', async () => {
  const ast = source('./app-state.tsx');
  const code = expression(
    ast,
    (node) =>
      ts.isCallExpression(node) &&
      ts.isVariableDeclaration(node.parent) &&
      node.parent.name.getText(ast) === 'refreshVersions',
  );
  const versions = Array.from({ length: 51 }, (_, i) => ({
    version: { id: 'official', revision: i + 1 },
  }));
  const removed = versions.slice(0, 49).map((v) => v.version);
  let state = { versions, versionRef: removed[0], chosenVersion: removed[0] };
  const notices: string[] = [];
  const run = evaluate<(refs?: typeof removed) => Promise<void>>(code, {
    useCallback: (fn: unknown) => fn,
    selectionAfterPrune,
    withoutRevisions,
    notify: (message: string) => notices.push(message),
    bilingual: (zh: string) => zh,
    invokeJson: async () => {
      throw new Error('registry unavailable');
    },
    update: (patch: (old: typeof state) => Partial<typeof state>) => {
      state = { ...state, ...patch(state) };
    },
  });
  await run(removed);
  assert.deepEqual(state.versions, versions.slice(49));
  assert.deepEqual(state.versionRef, versions[50].version);
  assert.equal(state.chosenVersion, null);
  assert.match(notices.join(' '), /registry unavailable/);
  await assert.rejects(run(), /registry unavailable/);
});

test('settings force cleanup confirms only old official snapshot and cancellation sends no IPC', async () => {
  const { confirmForceDelete } = await import('./model-tidy');
  const { setConfirmHost } = await import('./confirm');
  const ast = source('../features/settings/SettingsPage.tsx');
  const get = (name: string) =>
    expression(ast, (node) => ts.isVariableDeclaration(node) && node.name.getText(ast) === name);
  const initializer = (name: string, context: Record<string, unknown>) =>
    evaluate(get(name).slice(get(name).indexOf('=') + 1), context);
  const state = {
    versions: [
      { id: 'official', revision: 1 },
      { id: 'official', revision: 2 },
      { id: 'soil', revision: 1 },
    ].map((version) => ({ version })),
  };
  const officials = initializer('officials', { state });
  const latest = initializer('latest', { officials });
  const forceTargets = initializer('forceTargets', { officials, latest });
  const calls: unknown[] = [];
  const run = initializer('forceCleanup', {
    busy: false,
    forceTargets,
    confirmForceDelete,
    t: (_zh: string, en: string) => en,
    setBusy: () => {},
    setMessage: () => {},
    setReport: () => {},
    refreshVersions: async () => {
      calls.push('refresh');
    },
    invokeJson: async (cmd: string, args: unknown) => {
      calls.push([cmd, args]);
      return { deleted: [], failed: [] };
    },
  }) as () => Promise<void>;
  try {
    setConfirmHost((request) => request.resolve(false));
    await run();
    assert.deepEqual(calls, []);
    setConfirmHost((request) => {
      assert.match(request.message, /official#1/);
      assert.doesNotMatch(request.message, /official#2|soil#1/);
      state.versions.push({ version: { id: 'official', revision: 4 } });
      request.resolve(true);
    });
    await run();
    assert.deepEqual(calls, [
      [
        'model_delete',
        { versions: [{ id: 'official', revision: 1 }], keepHistory: true, force: true },
      ],
      'refresh',
    ]);
  } finally {
    setConfirmHost(null);
  }
});

test('opening the assistant from an inert main button focuses the drawer and returns to the opener', () => {
  const ast = source('../App.tsx');
  const code = expression(
    ast,
    (node) =>
      ts.isCallExpression(node) &&
      node.expression.getText(ast) === 'useLayoutEffect' &&
      node.getText(ast).includes('wasDrawer'),
  );
  const document = { activeElement: null as unknown, body: {} };
  const button = {
    isConnected: true,
    focus: () => {
      document.activeElement = button;
    },
  };
  const pane = {
    focus: () => {
      document.activeElement = pane;
    },
    contains: (node: unknown) => node === pane,
  };
  const wasDrawer = { current: false };
  const render = (open: boolean) =>
    evaluate(code, {
      document,
      drawer: open,
      assistantOpen: open,
      hasPane: true,
      pane: { current: pane },
      opener: { current: button },
      wasDrawer,
      toggle: { current: null },
      useLayoutEffect: (run: () => void) => run(),
    });
  button.focus();
  render(true);
  assert.equal(document.activeElement, pane);
  document.activeElement = document.body;
  render(false);
  assert.equal(document.activeElement, button);
});
