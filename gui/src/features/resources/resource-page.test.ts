import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import ts from 'typescript';
import * as resource from './resource';
import { remoteRunPermissions, reconcileRemoteRun } from '../runs/run-model';
import { ActionButtonStub } from '../../lib/rendered-tree';
import type { UiAction, UiField } from '../../lib/guide';

type Contract = { fields: UiField[]; actions: UiAction[]; details: unknown };
type Rendered = {
  id: string;
  label: string;
  kind: 'click' | 'commit';
  enabled: boolean;
  run: () => unknown;
};
// eslint-disable-next-line @typescript-eslint/no-explicit-any
type Node = { type: unknown; props: Record<string, any>; children?: unknown[] };
function harness(
  records: Record<string, unknown> = {},
  hosts = ['7920land', '7920mp'],
  failures: { config?: boolean; history?: string; save?: boolean } = {},
  simulationReturn?: { route: 'new-case' | 'case'; step: 1; resourceHost?: string },
  scan?: {
    before: (command: string, args?: Record<string, unknown>) => Promise<void>;
    studies?: Record<string, { dir: string }[]>;
  },
  // 模拟 remote_config 里已经保存的本机默认路径（GUI-13 的基线来源）。
  local?: {
    project_dir?: string;
    rawdata_dir?: string;
    runtime_dir?: string;
    forcing_dir?: string;
    kind_paths?: Record<string, Record<string, string>>;
  },
) {
  const source = readFileSync(new URL('./ResourcesPage.tsx', import.meta.url), 'utf8')
    .replace(/^import\b[\s\S]*?;\n/gm, '')
    .replace('export default function', 'function');
  const code = ts.transpileModule(source, {
    compilerOptions: { target: ts.ScriptTarget.ES2022, jsx: ts.JsxEmit.React },
  }).outputText;
  const slots: unknown[] = [];
  let cursor = 0,
    effected = false,
    contract: Contract,
    guard: () => string | null;
  let cleanup: (() => void) | undefined;
  const routes: string[] = [];
  const calls: { command: string; args: Record<string, unknown> | undefined }[] = [];
  const servers = hosts.map((host) => ({ ...resource.newServer(), host, root: '/data/colm' }));
  let failProbe = false;
  let probeHostname = 'remote';
  let schedulers: unknown = ['slurm'];
  let probePartitions: resource.Partition[] = [
    {
      name: 'first',
      default: true,
      exclusive: false,
      nodes: 7,
      cores_min: 48,
      cores_max: 48,
      memory_gb_min: 312,
      memory_gb_max: 375,
      max_nodes: 3,
      max_time: '7-00:00:00',
      whole_node_memory: true,
    },
    {
      name: 'second',
      default: false,
      exclusive: false,
      nodes: 7,
      cores_min: 64,
      cores_max: 80,
      memory_gb_min: 502,
      memory_gb_max: 1006,
      max_nodes: 1,
      max_time: '7-00:00:00',
      whole_node_memory: true,
    },
  ];
  let unverifiedQsub = false;
  let pendingProbe: Promise<void> | undefined;
  const menus: { items: { disabled?: boolean; onSelect: () => void }[] }[] = [];
  const liveLoads: { host: string; partition: string }[] = [];
  let browser: {
    server: resource.Server;
    directory: boolean;
    onSelect: (path: string) => void;
    onClose: () => void;
  } | null = null;
  const ipc = async (command: string, args?: Record<string, unknown>) => {
    calls.push({ command, args });
    await scan?.before(command, args);
    switch (command) {
      case 'remote_config':
        if (failures.config) throw new Error('Unreadable server configuration');
        return { servers, ...(local ? { local } : {}) };
      case 'remote_save_config':
        if (failures.save) throw new Error('Cannot save connection settings');
        return null;
      case 'remote_forget_kind_path':
        return true;
      case 'remote_ssh_hosts':
        return ['7920land', '7920mp'];
      case 'remote_cases':
        return [];
      case 'remote_case_save':
        return {
          id: 'case-1',
          name: String(args?.name),
          server: args?.server,
          saved_at: 1,
        };
      case 'remote_case_delete':
        return true;
      case 'remote_job_record':
        return records[String(args?.case)] ?? null;
      case 'case_runs':
        if (failures.history === args?.case) throw new Error('Case directory was deleted');
        return { studies: scan?.studies?.[String(args?.case)] ?? [] };
      case 'study_status':
        return { remote: { host: hosts[0], job: 'study-job' } };
      case 'remote_probe':
        await pendingProbe;
        if (failProbe) throw new Error('SSH unavailable');
        return {
          hostname: probeHostname,
          schedulers,
          qsub_unverified: unverifiedQsub,
          root_writable: true,
          maps: [],
          partitions: probePartitions,
          ...(!(args?.server as resource.Server)?.root
            ? { configuration_error: '请填写服务器工作目录' }
            : {}),
        };
      case 'remote_engines':
        return { engines: [{ id: 'snapshot', ready: true }] };
      case 'pick_folder':
        return '/chosen/project';
      case 'pick_file':
        return '/private/id_ed25519';
      case 'remote_status':
        return { record: { host: '7920land', job: 'job1' }, status: { state: 'running' } };
      default:
        return null;
    }
  };
  let tree: unknown;
  const environment = {
    ...resource,
    remoteRunPermissions,
    reconcileRemoteRun,
    React: {
      createElement: (
        type: unknown,
        props: Record<string, unknown> | null,
        ...children: unknown[]
      ) => {
        if (type === 'remote-browser') browser = props as typeof browser;
        if (type === 'context-menu') menus.push(props as (typeof menus)[number]);
        if (type === 'live-server-load') liveLoads.push(props as (typeof liveLoads)[number]);
        return { type, props: { ...(props ?? {}), children } };
      },
      Fragment: 'Fragment',
    },
    RemotePathBrowser: 'remote-browser',
    LiveServerLoad: 'live-server-load',
    ContextMenu: 'context-menu',
    Dialog: 'Dialog',
    Advanced: 'Advanced',
    Button: 'Button',
    Card: 'Card',
    Field: 'Field',
    Input: 'Input',
    Notice: 'Notice',
    Select: 'Select',
    NavIcon: 'NavIcon',
    ActionButton: ActionButtonStub,
    useApp: () => ({
      state: {
        language: 'zh',
        simulationReturn,
        cases: Object.keys(records).map((dir) => ({ dir })),
        running: {},
        kernels: [],
        version: null,
      },
      update: () => {},
      navigate: (route: string) => {
        routes.push(route);
        return true;
      },
    }),
    useState: (initial: unknown) => {
      const key = cursor++;
      if (!(key in slots)) slots[key] = initial;
      return [
        slots[key],
        (next: unknown) => {
          slots[key] = typeof next === 'function' ? next(slots[key]) : next;
        },
      ];
    },
    useRef: (initial: unknown) => {
      const key = cursor++;
      if (!(key in slots)) slots[key] = { current: initial };
      return slots[key];
    },
    useCallback: (fn: unknown) => fn,
    useEffect: (fn: () => (() => void) | void) => {
      if (!effected) {
        effected = true;
        cleanup = fn() || undefined;
      }
    },
    useNavigationGuard: (fn: () => string | null) => {
      guard = fn;
    },
    // 动作由按钮自己登记（第 737 轮）：从渲染出的元素树里收；打开的对话框挡住页面，只算对话框里的。
    usePageContract: (value: Contract) => {
      contract = {
        ...value,
        get actions() {
          return visibleActions();
        },
      };
    },
    invoke: ipc,
    invokeJson: ipc,
  };
  const Page = new Function(...Object.keys(environment), `${code};return ResourcesPage;`)(
    ...Object.values(environment),
  );
  const walk = (node: unknown): Node[] =>
    !node || typeof node !== 'object'
      ? []
      : Array.isArray(node)
        ? node.flatMap(walk)
        : [node as Node, ...walk((node as Node).props?.children)];
  const text = (node: unknown): string =>
    Array.isArray(node)
      ? node.map(text).join('')
      : node == null || node === false
        ? ''
        : typeof node === 'object'
          ? text((node as Node).props?.children)
          : String(node);
  function collect(node: unknown): Rendered[] {
    if (!node || typeof node !== 'object') return [];
    if (Array.isArray(node)) return node.flatMap(collect);
    const element = node as Node,
      props = element.props ?? {};
    if (element.type === 'Dialog') return props.open ? collect(props.children) : [];
    if (element.type === 'Advanced') {
      const own: Rendered[] =
        typeof props.action === 'string'
          ? [
              {
                id: String(props.action),
                label: String(props.actionLabel ?? ''),
                kind: 'click',
                enabled: true,
                run: () => (props.onOpenChange as (open: boolean) => void)(!props.open),
              },
            ]
          : [];
      // 折叠着的可折叠区不渲染内容，里面的按钮也就不存在。
      return [...own, ...(props.open ? collect(props.children) : [])];
    }
    if (element.type === ActionButtonStub)
      return [
        {
          id: String(props.action),
          label: String(props.label),
          kind: (props.kind as Rendered['kind']) ?? 'click',
          enabled: !props.disabled,
          run: props.run as () => unknown,
        },
      ];
    return collect(props.children);
  }
  function findOpenDialog(node: unknown): Node | null {
    if (!node || typeof node !== 'object') return null;
    if (Array.isArray(node)) {
      for (const item of node) {
        const found = findOpenDialog(item);
        if (found) return found;
      }
      return null;
    }
    const element = node as Node;
    if (element.type === 'Dialog' && element.props?.open) return element;
    return findOpenDialog(element.props?.children);
  }
  function visibleActions(): UiAction[] {
    const dialog = findOpenDialog(tree),
      found = collect(dialog ? dialog.props.children : tree);
    if (dialog && typeof dialog.props.closeAction === 'string')
      found.unshift({
        id: dialog.props.closeAction,
        label: '关闭',
        kind: 'click',
        enabled: true,
        run: () => (dialog.props.onOpenChange as (open: boolean) => void)(false),
      });
    return found;
  }
  function render() {
    cursor = 0;
    menus.length = 0;
    tree = Page();
    return contract;
  }
  async function ready() {
    render();
    await new Promise((resolve) => setImmediate(resolve));
    return render();
  }
  async function action(id: string) {
    const item = visibleActions().find((action) => action.id === id);
    assert.ok(item, `visible action ${id}`);
    assert.notEqual(item.enabled, false, `${id} is enabled`);
    await item.run();
    return render();
  }
  function fill(id: string, value: string) {
    const item = contract.fields.find((field) => field.id === id);
    assert.ok(item, `visible field ${id}`);
    item.set(value);
    return render();
  }
  /** 普通按钮（删除、清除这类 D 级动作）：不登记给助手，但界面上能按。 */
  function button(label: string) {
    const item = walk(tree).find((node) => node.type === 'Button' && text(node) === label);
    assert.ok(item, `button ${label}`);
    return item;
  }
  async function press(label: string) {
    const item = button(label);
    assert.notEqual(item.props.disabled, true, `${label} is enabled`);
    (item.props.onClick as () => void)();
    await new Promise((resolve) => setImmediate(resolve));
    return render();
  }
  return {
    ready,
    unmount: () => cleanup?.(),
    restartEffect: () => {
      cleanup?.();
      effected = false;
      return render();
    },
    action,
    fill,
    press,
    button,
    render,
    calls,
    routes,
    servers,
    guard: () => guard(),
    contract: () => contract,
    visible: visibleActions,
    nodes: () => walk(tree),
    notices: () =>
      walk(tree)
        .filter((node) => node.type === 'Notice')
        .map((node) => text(node)),
    text,
    failProbe: () => {
      failProbe = true;
    },
    schedulers: (value: unknown) => {
      schedulers = value;
    },
    hostname: (value: string) => {
      probeHostname = value;
    },
    partitions: (value: resource.Partition[]) => {
      probePartitions = value;
    },
    unverifiedQsub: () => {
      unverifiedQsub = true;
    },
    pauseProbe: () => {
      let release!: () => void;
      pendingProbe = new Promise<void>((resolve) => {
        release = resolve;
      });
      return release;
    },
    browser: () => browser,
    menus: () => menus,
    liveLoads: () => liveLoads,
  };
}

test('resource selection is page-local and dirty drafts block switching and navigation until discarded', async () => {
  const page = harness();
  let contract = await page.ready();
  assert.equal((contract.details as { selected: string }).selected, 'server:7920land');
  assert.equal(page.guard(), null);
  assert.ok(
    !contract.actions.some(
      (action) => action.id === 'resource-save' || action.id === 'resource-discard',
    ),
    'unchanged settings do not expose hidden save controls',
  );
  assert.deepEqual(
    contract.actions
      .filter((action) => action.id.startsWith('resource-select-'))
      .map((action) => action.id),
    ['resource-select-local', 'resource-select-server-7920land', 'resource-select-server-7920mp'],
  );
  page.fill('resource-username', 'changed');
  assert.match(page.guard()!, /保存/);
  assert.ok(page.contract().actions.some((action) => action.id === 'resource-save'));
  assert.ok(page.contract().actions.some((action) => action.id === 'resource-discard'));
  contract = page.contract();
  assert.equal(
    contract.actions.find((action) => action.id === 'resource-select-server-7920mp')?.enabled,
    false,
  );
  assert.equal(contract.actions.find((action) => action.id === 'resource-new')?.enabled, false);
  assert.equal((contract.details as { selected: string }).selected, 'server:7920land');
  assert.equal(contract.fields.find((field) => field.id === 'resource-username')?.value, 'changed');
  await page.action('resource-discard');
  assert.equal(page.guard(), null);
  contract = await page.action('resource-select-server-7920mp');
  assert.equal((contract.details as { selected: string }).selected, 'server:7920mp');
  assert.equal(page.calls.filter((call) => call.command === 'remote_save_config').length, 0);
});

test('remembered paths by simulation type are listed per server, survive saving and can be forgotten', async () => {
  const page = harness();
  Object.assign(page.servers[0], {
    kind_paths: {
      watershed: { shapefile: '/basins/heihe.shp' },
      site: { forcingdir: '/server/Forcing', sitedir: '/server/Sitedata' },
    },
  });
  await page.ready();
  // "清除"忘记记住的路径属于 D 级：界面上有按钮，助手看不到（第 737 轮）。
  const forget = () =>
    page.nodes().filter((node) => node.type === 'Button' && page.text(node) === '清除');
  assert.equal(forget().length, 3);
  assert.ok(!page.contract().actions.some((action) => action.id.includes('forget')));
  page.fill('resource-username', 'changed');
  await page.action('resource-save');
  assert.equal(forget().length, 3, 'saving connection settings keeps the remembered paths');
  await page.press('清除');
  assert.deepEqual(page.calls.find((call) => call.command === 'remote_forget_kind_path')?.args, {
    host: '7920land',
    kind: 'site',
    key: 'sitedir',
  });
  assert.equal(forget().length, 2);
  page.fill('resource-username', 'kept-after-forget');
  await page.press('清除');
  await page.action('resource-save');
  assert.equal(
    page.contract().fields.find((field) => field.id === 'resource-username')!.value,
    'kept-after-forget',
  );
  await page.action('resource-select-server-7920mp');
  assert.equal(forget().length, 0);
});

test('scheduler detection is visible beside advanced settings and applies one candidate only to the draft', async () => {
  for (const scheduler of ['slurm', 'pbs', 'lsf']) {
    const page = harness();
    let contract = await page.ready();
    assert.ok(!contract.actions.some((action) => action.id === 'resource-detect-scheduler'));
    await page.action('resource-check');
    await page.action('resource-advanced-toggle');
    page.schedulers([scheduler]);
    contract = await page.action('resource-detect-scheduler');
    assert.equal(
      contract.fields.find((field) => field.id === 'resource-scheduler')?.value,
      scheduler,
    );
    assert.deepEqual((contract.details as { schedulerDetection: unknown }).schedulerDetection, {
      configuration: JSON.stringify({ ...page.servers[0], scheduler, project_dir: '/data/colm' }),
      schedulers: [scheduler],
      unverifiedQsub: false,
    });
    assert.equal(
      (contract.details as { check: { ssh: { state: string } } }).check.ssh.state,
      'pending',
    );
    assert.ok(contract.actions.some((action) => action.id === 'resource-save'));
    assert.equal(page.calls.filter((call) => call.command === 'remote_save_config').length, 0);
    await page.action('resource-discard');
    contract = page.contract();
    assert.equal(contract.fields.find((field) => field.id === 'resource-scheduler')?.value, 'auto');
    assert.equal((contract.details as { schedulerDetection: unknown }).schedulerDetection, null);
  }
});

test('a checked Slurm server offers its partitions with node sizes and fills cores per node', async () => {
  const page = harness();
  await page.ready();
  let contract = await page.action('resource-advanced-toggle');
  assert.equal(
    contract.fields.find((field) => field.id === 'resource-partition')?.type,
    'text',
    'typed by hand until the server is checked',
  );
  await page.action('resource-check');
  contract = page.contract();
  const partition = contract.fields.find((field) => field.id === 'resource-partition')!;
  assert.equal(partition.type, 'choice');
  assert.deepEqual(
    partition.options?.map((option) => option.label),
    [
      '服务器默认（first）',
      'first（默认） · 7 个节点 · 每节点 48 核 / 312–375 GB · 单作业最多 3 节点 · 7 天',
      'second · 7 个节点 · 每节点 64–80 核 / 502–1006 GB · 单作业最多 1 节点 · 7 天',
    ],
  );
  page.fill('resource-partition', 'second');
  contract = page.contract();
  assert.equal(contract.fields.find((field) => field.id === 'resource-partition')?.value, 'second');
  assert.equal(
    contract.fields.find((field) => field.id === 'resource-cores_per_node')?.value,
    '64',
  );
  // A value the user already set is kept.
  page.fill('resource-partition', 'first');
  contract = page.contract();
  assert.equal(
    contract.fields.find((field) => field.id === 'resource-cores_per_node')?.value,
    '64',
  );
});

test('a cluster preset fills scheduling settings without touching address, account or work root', async () => {
  const page = harness();
  await page.ready();
  await page.action('resource-advanced-toggle');
  page.fill('resource-preset', 'land');
  const contract = page.contract();
  const value = (id: string) => contract.fields.find((field) => field.id === id)?.value;
  assert.deepEqual(
    ['resource-scheduler', 'resource-partition', 'resource-cores_per_node'].map(value),
    ['slurm', 'first', '64'],
  );
  assert.equal(value('resource-host'), '7920land', 'the address the user gave stays');
  assert.equal(value('resource-root'), '/data/colm', 'so does the work root');
  assert.equal(value('resource-rawdata_dir'), '/shr03/CoLMrawdata');
  assert.equal(page.calls.filter((call) => call.command === 'remote_save_config').length, 0);
});

test('a recognised cluster preset is applied from its notice and only edits the draft', async () => {
  const page = harness();
  await page.ready();
  assert.ok(!page.contract().actions.some((action) => action.id === 'resource-apply-preset'));
  page.hostname('land02');
  page.partitions([
    {
      name: 'first',
      default: true,
      exclusive: false,
      nodes: 8,
      cores_min: 64,
      cores_max: 120,
      memory_gb_min: 986,
      memory_gb_max: 986,
      max_nodes: 1,
      max_time: '7-00:00:00',
      whole_node_memory: true,
    },
  ]);
  await page.action('resource-advanced-toggle');
  await page.action('resource-check');
  const preset = page.contract().actions.find((action) => action.id === 'resource-apply-preset');
  assert.ok(preset, 'the recognised cluster notice registers its apply button');
  assert.equal(preset.label, '套用预设');
  const contract = await page.action('resource-apply-preset');
  const value = (id: string) => contract.fields.find((field) => field.id === id)?.value;
  assert.deepEqual(
    ['resource-scheduler', 'resource-partition', 'resource-cores_per_node'].map(value),
    ['slurm', 'first', '64'],
  );
  assert.equal(value('resource-host'), '7920land');
  assert.equal(page.calls.filter((call) => call.command === 'remote_save_config').length, 0);
});

test('destructive resource actions stay on the interface, while removing a draft mapping row is registered', async () => {
  const page = harness();
  Object.assign(page.servers[0], {
    kind_paths: { site: { sitedir: '/server/Sitedata' } },
  });
  await page.ready();
  // 界面上真正删除/清理/忘记的动作不登记给助手（D 级，第 737 轮）。
  const forbidden = /^resource-(delete|forget|clean|recover|register-password)/;
  assert.ok(!page.contract().actions.some((action) => forbidden.test(action.id)));
  assert.ok(page.button('清除'), 'the forget button is still on the interface');
  // 删除连接对话框：助手只看得到"关闭"。
  page.menus()[0].items[0].onSelect();
  page.render();
  assert.deepEqual(
    page.contract().actions.map((action) => action.id),
    ['resource-delete-close'],
  );
  await page.action('resource-delete-close');
  // 移除映射行只改内存草稿，保留原 id 与 kind=click。
  await page.action('resource-advanced-toggle');
  await page.action('resource-directories-toggle');
  let contract = await page.action('resource-add-map');
  assert.ok(contract.actions.some((action) => action.id === 'resource-remove-map-0'));
  assert.ok(!contract.actions.some((action) => forbidden.test(action.id)));
  contract = await page.action('resource-remove-map-0');
  assert.ok(!contract.actions.some((action) => action.id === 'resource-remove-map-0'));
  // 维护区里清理快照、核对租约只在界面上。
  contract = await page.action('resource-maintenance-toggle');
  assert.ok(!contract.actions.some((action) => forbidden.test(action.id)));
  assert.ok(page.button('清理快照'));
  assert.ok(page.button('核对并恢复租约'));
  // 同时渲染的按钮 id 唯一（列表项都带各自的 key）。
  const ids = contract.actions.map((action) => action.id);
  assert.equal(new Set(ids).size, ids.length, `duplicate action ids: ${ids}`);
  // 密码是本次会话的密钥，登记密码也不登记给助手。
  page.fill('resource-auth', 'password');
  assert.ok(!page.render().actions.some((action) => forbidden.test(action.id)));
  assert.ok(page.button('登记密码'));
});

test('ambiguous or absent schedulers retain the manual selection, without falling back to bare', async () => {
  for (const schedulers of [[], ['slurm', 'pbs']]) {
    const page = harness();
    await page.ready();
    await page.action('resource-advanced-toggle');
    page.fill('resource-scheduler', 'lsf');
    page.schedulers(schedulers);
    const contract = await page.action('resource-detect-scheduler');
    assert.equal(contract.fields.find((field) => field.id === 'resource-scheduler')?.value, 'lsf');
    assert.deepEqual(
      (contract.details as { schedulerDetection: { schedulers: string[] } }).schedulerDetection
        .schedulers,
      schedulers,
    );
    assert.equal(page.calls.filter((call) => call.command === 'remote_save_config').length, 0);
  }
});

test('an unverified qsub is identified separately from a server without scheduler tools', async () => {
  const page = harness();
  await page.ready();
  await page.action('resource-advanced-toggle');
  page.schedulers([]);
  page.unverifiedQsub();
  const contract = await page.action('resource-detect-scheduler');
  assert.equal(contract.fields.find((field) => field.id === 'resource-scheduler')?.value, 'auto');
  assert.equal(
    (contract.details as { schedulerDetection: { unverifiedQsub: boolean } }).schedulerDetection
      .unverifiedQsub,
    true,
  );
});

test('detection works for an unsaved connection without a work root and rejects failed or malformed replies', async () => {
  const page = harness();
  await page.ready();
  await page.action('resource-new');
  await page.action('resource-advanced-toggle');
  assert.equal(
    page.contract().actions.find((action) => action.id === 'resource-detect-scheduler')?.enabled,
    false,
  );
  page.fill('resource-host', 'tianhe');
  let contract = await page.action('resource-detect-scheduler');
  assert.equal(contract.fields.find((field) => field.id === 'resource-scheduler')?.value, 'slurm');
  assert.equal((page.calls.at(-1)?.args?.server as resource.Server).root, '');
  for (const invalid of [undefined, null, 'pbs', ['unknown']]) {
    page.schedulers(invalid);
    await assert.rejects(page.action('resource-detect-scheduler'), /有效的调度器/);
    contract = page.render();
    assert.equal(
      contract.fields.find((field) => field.id === 'resource-scheduler')?.value,
      'slurm',
    );
    assert.equal((contract.details as { schedulerDetection: unknown }).schedulerDetection, null);
  }
  page.failProbe();
  await assert.rejects(page.action('resource-detect-scheduler'), /SSH unavailable/);
  contract = page.render();
  assert.equal(contract.fields.find((field) => field.id === 'resource-scheduler')?.value, 'slurm');
  assert.equal(page.calls.filter((call) => call.command === 'remote_save_config').length, 0);
});

test('late scheduler replies cannot overwrite another edited connection or bypass the busy guard', async () => {
  const page = harness();
  await page.ready();
  await page.action('resource-advanced-toggle');
  const release = page.pauseProbe();
  const pending = page.action('resource-detect-scheduler');
  let contract = page.render();
  assert.equal(
    contract.actions.find((action) => action.id === 'resource-detect-scheduler')?.enabled,
    false,
  );
  assert.match(page.guard()!, /操作进行中/);
  page.fill('resource-host', 'changed-host');
  release();
  contract = await pending;
  assert.equal(
    contract.fields.find((field) => field.id === 'resource-host')?.value,
    'changed-host',
  );
  assert.equal(contract.fields.find((field) => field.id === 'resource-scheduler')?.value, 'auto');
  assert.equal((contract.details as { schedulerDetection: unknown }).schedulerDetection, null);
});

test('resource context menu deletes only the confirmed connection and preserves another selection', async () => {
  const page = harness();
  await page.ready();
  assert.ok(!page.contract().actions.some((action) => action.id === 'resource-delete-confirm'));
  page.menus()[1].items[0].onSelect();
  page.render();
  assert.match(page.guard()!, /删除确认/);
  // 删除连接设置是 D 级：确认按钮不登记，助手只看到对话框的"关闭"。
  assert.deepEqual(
    page.contract().actions.map((action) => action.id),
    ['resource-delete-close'],
  );
  assert.equal(page.button('删除连接设置').props.disabled, false);
  const contract = await page.press('删除连接设置');
  assert.equal((contract.details as { selected: string }).selected, 'server:7920land');
  assert.equal(page.menus().length, 1);
  assert.deepEqual(page.calls.at(-1), {
    command: 'remote_save_config',
    args: { config: { servers: [page.servers[0]] } },
  });
  assert.equal(page.guard(), null);
});

test('connection delete failure preserves settings and dirty drafts disable its context menu', async () => {
  const page = harness({}, undefined, { save: true });
  await page.ready();
  page.menus()[0].items[0].onSelect();
  page.render();
  await page.press('删除连接设置');
  page.render();
  assert.equal(page.menus().length, 2);
  // 删除失败后对话框仍开着，助手依旧只看到"关闭"。
  assert.deepEqual(
    page.contract().actions.map((action) => action.id),
    ['resource-delete-close'],
  );
  page.fill('resource-username', 'edited');
  assert.ok(page.menus().every((menu) => menu.items[0].disabled));
  assert.equal(page.button('删除连接设置').props.disabled, true);
});

test('the open delete dialog blocks page actions and only offers its close button', async () => {
  const page = harness();
  await page.ready();
  page.menus()[0].items[0].onSelect();
  page.render();
  // 对话框打开时页面上的按钮被挡住，助手连"刷新"也按不到。
  await assert.rejects(page.action('resource-refresh'), /visible action resource-refresh/);
  assert.deepEqual(
    page.contract().actions.map((action) => action.id),
    ['resource-delete-close'],
  );
  assert.ok(!page.calls.some((call) => call.command === 'remote_save_config'));
  const contract = await page.action('resource-delete-close');
  assert.equal(page.guard(), null);
  // 关闭后页面动作回来，删除仍然看不到。
  assert.ok(contract.actions.some((action) => action.id === 'resource-refresh'));
  assert.ok(!contract.actions.some((action) => action.id === 'resource-delete-confirm'));
});

test('server work directory picker uses the unsaved host and only fills its draft', async () => {
  const page = harness();
  await page.ready();
  await page.action('resource-new');
  page.fill('resource-host', 'tms17l');
  await page.action('resource-browse-root');
  const browser = page.browser();
  assert.ok(browser);
  assert.equal(browser.server.host, 'tms17l');
  assert.equal(browser.server.root, '');
  assert.equal(browser.directory, true);
  assert.ok(page.guard());
  browser.onSelect('/server/projects');
  const contract = page.render();
  assert.equal(
    contract.fields.find((field) => field.id === 'resource-root')?.value,
    '/server/projects',
  );
  assert.ok(!page.calls.some((call) => call.command === 'remote_save_config'));
});

test('new server keeps optional local path mappings collapsed and empty', async () => {
  const page = harness();
  await page.ready();
  let contract = await page.action('resource-new');
  assert.ok(!contract.actions.some((action) => action.id === 'resource-directories-toggle'));
  contract = await page.action('resource-advanced-toggle');
  assert.ok(!contract.fields.some((field) => field.id.includes('map-')));
  assert.ok(!contract.actions.some((action) => action.id === 'resource-add-map'));
  assert.equal(
    contract.actions.find((action) => action.id === 'resource-directories-toggle')?.label,
    '本地路径映射（可选）',
  );
  page.fill('resource-host', 'tms17l');
  await page.action('resource-browse-root');
  assert.deepEqual(page.browser()?.server.maps, []);
  page.browser()?.onClose();
  contract = await page.action('resource-directories-toggle');
  assert.ok(contract.actions.some((action) => action.id === 'resource-add-map'));
  assert.ok(!contract.fields.some((field) => field.id.includes('map-')));
});

test('only visible configuration fields and selected maintenance actions enter the contract', async () => {
  const page = harness();
  let contract = await page.ready();
  assert.deepEqual(
    contract.fields.map((field) => field.id),
    [
      'resource-name',
      'resource-host',
      'resource-username',
      'resource-root',
      'resource-project_dir',
      'resource-rawdata_dir',
      'resource-runtime_dir',
      'resource-forcing_dir',
      'resource-preset',
      'resource-auth',
    ],
  );
  assert.ok(!contract.actions.some((action) => action.id === 'resource-build'));
  await page.action('resource-advanced-toggle');
  contract = await page.action('resource-directories-toggle');
  assert.ok(contract.fields.some((field) => field.id === 'resource-root'));
  await page.action('resource-add-map');
  page.fill('resource-map-0-local', '/data');
  contract = await page.action('resource-directories-toggle');
  assert.ok(!contract.fields.some((field) => field.id.includes('map-')));
  assert.ok(!contract.actions.some((action) => action.id === 'resource-add-map'));
  await page.action('resource-discard');
  await page.action('resource-select-server-7920mp');
  contract = await page.action('resource-maintenance-toggle');
  assert.ok(contract.actions.some((action) => action.id === 'resource-build'));
  // 编译配置与集群预设各有自己的 id：字段 id 不重复，编译用的是这里填的配置。
  const ids = contract.fields.map((field) => field.id);
  assert.equal(new Set(ids).size, ids.length, `duplicate field ids: ${ids}`);
  page.fill('resource-build-preset', 'urban');
  await page.action('resource-build');
  assert.equal((page.calls.at(-1)!.args as { preset?: string }).preset, 'urban');
  await page.action('resource-kernels');
  assert.deepEqual(page.calls.at(-1), { command: 'remote_kernels', args: { host: '7920mp' } });
  assert.ok(!contract.actions.some((action) => /clean|delete|recover/.test(action.id)));
});

test('cancel before PID registration discards a late reply and skips the engine probe', async () => {
  const page = harness();
  await page.ready();
  const release = page.pauseProbe();
  const pending = page.action('resource-check');
  page.render();
  await page.press('取消检查');
  release();
  await assert.rejects(pending, /检查已取消/);
  page.render();
  const first = page.calls.find((call) => call.command === 'remote_probe')!.args?.requestId;
  assert.ok(first);
  assert.equal(
    page.calls.find((call) => call.command === 'remote_probe_cancel')!.args?.requestId,
    first,
  );
  assert.equal(
    page.calls.find((call) => call.command === 'remote_probe_finish')!.args?.requestId,
    first,
  );
  assert.ok(!page.calls.some((call) => call.command === 'remote_engines'));
  assert.ok(page.notices().some((notice) => notice.includes('检查已取消')));
  await page.action('resource-check');
  const next = page.calls.filter((call) => call.command === 'remote_probe').at(-1)!.args?.requestId;
  assert.notEqual(next, first);
  assert.equal(page.calls.find((call) => call.command === 'remote_engines')!.args?.requestId, next);
});

test('cancelling during inventory ignores its result and waits for cancel before clearing the marker', async () => {
  let releaseInventory!: () => void, releaseCancel!: () => void;
  const inventory = new Promise<void>((resolve) => {
    releaseInventory = resolve;
  });
  const cancel = new Promise<void>((resolve) => {
    releaseCancel = resolve;
  });
  const page = harness({}, undefined, {}, undefined, {
    async before(command) {
      if (command === 'remote_engines') await inventory;
      if (command === 'remote_probe_cancel') await cancel;
    },
  });
  await page.ready();
  const pending = page.action('resource-check');
  await new Promise((resolve) => setImmediate(resolve));
  page.render();
  await page.press('取消检查');
  const engines = page.calls.find((call) => call.command === 'remote_engines')!;
  const stop = page.calls.find((call) => call.command === 'remote_probe_cancel')!;
  assert.equal(stop.args?.requestId, engines.args?.requestId);
  releaseInventory();
  await new Promise((resolve) => setImmediate(resolve));
  assert.ok(!page.calls.some((call) => call.command === 'remote_probe_finish'));
  releaseCancel();
  await assert.rejects(pending, /检查已取消/);
  assert.equal(page.calls.at(-1)?.command, 'remote_probe_finish');
  const check = (page.render().details as { check: { engine: { state: string } } }).check;
  assert.equal(check.engine.state, 'pending');
});

test('a failed scheduler cancellation is visible and cannot apply late detection results', async () => {
  const page = harness({}, undefined, {}, undefined, {
    async before(command) {
      if (command === 'remote_probe_cancel') throw new Error('Cannot stop probe');
    },
  });
  await page.ready();
  await page.action('resource-advanced-toggle');
  const release = page.pauseProbe();
  const pending = page.action('resource-detect-scheduler');
  page.render();
  await page.press('取消检查');
  assert.ok(page.notices().some((notice) => notice.includes('Cannot stop probe')));
  release();
  await assert.rejects(pending, /Cannot stop probe/);
  const contract = page.render();
  assert.equal(contract.fields.find((field) => field.id === 'resource-scheduler')?.value, 'auto');
});

test('checks aggregate both readonly replies, edits revoke evidence, and native key selection edits only the draft', async () => {
  const page = harness();
  page.servers[0].project_dir = '/data/colm';
  await page.ready();
  let contract = await page.action('resource-check');
  let check = (contract.details as { check: ReturnType<typeof resource.resourceCheckSummary> })
    .check;
  assert.equal(check.ssh.state, 'success');
  assert.equal(check.engine.label, '1 个可用快照');
  assert.ok(check.checkedAt);
  assert.deepEqual(
    page.calls
      .filter((call) => ['remote_probe', 'remote_engines'].includes(call.command))
      .map((call) => call.command),
    ['remote_probe', 'remote_engines'],
  );
  page.fill('resource-auth', 'key');
  await page.action('resource-pick-identity');
  contract = page.contract();
  assert.equal(
    contract.fields.find((field) => field.id === 'resource-identity')?.value,
    '/private/id_ed25519',
  );
  check = (contract.details as { check: ReturnType<typeof resource.resourceCheckSummary> }).check;
  assert.equal(check.ssh.state, 'pending');
  await page.action('resource-discard');
  contract = page.contract();
  assert.equal(
    (contract.details as { check: { ssh: { state: string } } }).check.ssh.state,
    'pending',
    'discard does not resurrect revoked evidence',
  );
  page.failProbe();
  contract = await page.action('resource-check');
  check = (contract.details as { check: ReturnType<typeof resource.resourceCheckSummary> }).check;
  assert.equal(check.ssh.state, 'error');
  assert.equal(check.engine.state, 'pending');
  assert.ok(!page.calls.some((call) => call.command === 'remote_save_config'));
});

test('an incomplete server draft still checks SSH without claiming the run settings failed to connect', async () => {
  const page = harness();
  await page.ready();
  await page.action('resource-new');
  page.fill('resource-host', 'tms17l');
  const contract = await page.action('resource-check');
  const check = (contract.details as { check: ReturnType<typeof resource.resourceCheckSummary> })
    .check;
  assert.equal(check.ssh.state, 'success');
  assert.equal(check.engine.state, 'pending');
  assert.equal(check.directory.state, 'pending');
  assert.equal(check.mapping.state, 'pending');
  assert.equal(page.calls.filter((call) => call.command === 'remote_engines').length, 0);
  assert.ok(!page.calls.some((call) => call.command === 'remote_save_config'));
});

function callback(name: string, context: Record<string, unknown>) {
  const path = new URL('./ResourcesPage.tsx', import.meta.url),
    source = ts.createSourceFile(
      path.pathname,
      readFileSync(path, 'utf8'),
      ts.ScriptTarget.Latest,
      true,
      ts.ScriptKind.TSX,
    );
  let body = '';
  function visit(node: ts.Node) {
    if (ts.isFunctionDeclaration(node) && node.name?.text === name) body = node.getText(source);
    ts.forEachChild(node, visit);
  }
  visit(source);
  assert.ok(body);
  const code = ts.transpileModule(`const fn=(${body});`, {
    compilerOptions: { target: ts.ScriptTarget.ES2022 },
  }).outputText;
  return new Function(...Object.keys(context), `${code};return fn;`)(...Object.values(context));
}
test('password registration stays native-session-only and revokes connection evidence', async () => {
  const editor = {
      ...resource.newServer(),
      host: '7920land',
      username: 'researcher',
      port: 22,
      auth: 'password',
    },
    calls: unknown[] = [];
  let password = 'session-secret',
    output: Record<string, unknown> = {
      'check:server:7920land': { old: true },
      'check:server:7920mp': { other: true },
    };
  const register = callback('registerPassword', {
    editor,
    password,
    selected: 'server:7920land',
    invoke: async (command: string, args: unknown) => calls.push({ command, args }),
    setPassword: (next: string) => {
      password = next;
    },
    setOutput: (update: (old: Record<string, unknown>) => Record<string, unknown>) => {
      output = update(output);
    },
    t: (zh: string) => zh,
  });
  await register();
  assert.equal(password, '');
  assert.deepEqual(output, { 'check:server:7920mp': { other: true } });
  assert.deepEqual(calls, [
    {
      command: 'remote_set_password',
      args: { host: '7920land', username: 'researcher', port: 22, password: 'session-secret' },
    },
  ]);
  assert.ok(!JSON.stringify(editor).includes('session-secret'));
  const page = harness();
  await page.ready();
  const contract = page.fill('resource-auth', 'password');
  assert.ok(!contract.fields.some((field) => field.id === 'resource-password'));
  assert.ok(!contract.actions.some((action) => action.id === 'resource-register-password'));
});
test('busy operations block navigation even before React rerenders the busy state', () => {
  const lock = { current: true };
  const reason = callback('navigationReason', {
    deletingServer: null,
    rootBrowser: null,
    busy: false,
    lock,
    dirty: false,
    localDirty: false,
    t: (zh: string) => zh,
  });
  assert.match(reason(), /操作进行中/);
  lock.current = false;
  assert.equal(reason(), null);
});
test('SSH aliases local and new remain server selections, and new servers expose their required root', async () => {
  const page = harness({}, ['local', 'new']);
  let contract = await page.ready();
  assert.equal((contract.details as { selected: string }).selected, 'server:local');
  assert.ok(!contract.actions.some((action) => action.id === 'resource-local'));
  assert.equal(new Set(contract.actions.map((action) => action.id)).size, contract.actions.length);
  await page.action('resource-select-local');
  contract = await page.action('resource-select-server-local');
  assert.equal((contract.details as { selected: string }).selected, 'server:local');
  contract = await page.action('resource-select-server-new');
  assert.equal((contract.details as { selected: string }).selected, 'server:new');
  assert.ok(contract.fields.some((field) => field.id === 'resource-host' && field.value === 'new'));
  contract = await page.action('resource-new');
  assert.equal((contract.details as { selected: string }).selected, 'new');
  assert.ok(contract.fields.some((field) => field.id === 'resource-root'));
});
test('key and password modes explain on-demand prompts and password-only constraints', async () => {
  const page = harness();
  await page.ready();
  page.fill('resource-auth', 'key');
  assert.match(page.text(page.nodes()), /弹窗询问/);
  page.fill('resource-auth', 'password');
  assert.match(page.text(page.nodes()), /一次性动态口令/);
});

test('leaving key authentication clears the hidden identity path', () => {
  const editor = {
    ...resource.newServer(),
    auth: 'key',
    identity_file: '/private/id_ed25519',
  };
  let password = 'secret',
    next: unknown;
  callback('editField', {
    editor,
    setPassword: (value: string) => {
      password = value;
    },
    editServer: (server: unknown) => {
      next = server;
    },
  })('auth', 'config');
  assert.equal(password, '');
  assert.deepEqual(next, { ...editor, auth: 'config', identity_file: '' });
});

test('leaving password authentication clears the hidden password draft', () => {
  const editor = { ...resource.newServer(), auth: 'password' };
  let password = 'secret',
    next: unknown;
  callback('editField', {
    editor,
    setPassword: (value: string) => {
      password = value;
    },
    editServer: (server: unknown) => {
      next = server;
    },
  })('auth', 'config');
  assert.equal(password, '');
  assert.deepEqual(next, { ...editor, auth: 'config' });
});
test('failed checks retain readable error evidence only when their details are visible', async () => {
  const page = harness();
  await page.ready();
  page.failProbe();
  let contract = await page.action('resource-check');
  assert.ok(!('checkEvidence' in (contract.details as object)));
  contract = await page.action('resource-check-details');
  assert.match(
    (contract.details as { checkEvidence: { probe_error: string } }).checkEvidence.probe_error,
    /SSH unavailable/,
  );
  contract = await page.action('resource-check-details');
  assert.ok(!('checkEvidence' in (contract.details as object)));
});

test('adding a server keeps the saved ones', async () => {
  const page = harness({ '/some/case': null });
  const contract = await page.ready();
  assert.ok(contract.actions.some((action) => action.id === 'resource-select-server-7920land'));
  assert.ok(contract.actions.some((action) => action.id === 'resource-select-server-7920mp'));
  await page.action('resource-new');
  page.fill('resource-host', 'new-host');
  await page.action('resource-save');
  const saved = page.calls.find((call) => call.command === 'remote_save_config');
  assert.deepEqual(
    (saved?.args?.config as { servers: resource.Server[] }).servers.map((server) => server.host),
    ['7920land', '7920mp', 'new-host'],
  );
});
test('compute resources do not read the open project: a ninety-station project costs nothing', async () => {
  const page = harness(
    Object.fromEntries(
      Array.from({ length: 90 }, (_, i) => [
        `/batch/site-${i}`,
        { host: '7920land', job: `j${i}` },
      ]),
    ),
  );
  const contract = await page.ready();
  assert.ok(contract.actions.some((action) => action.id === 'resource-select-server-7920land'));
  assert.deepEqual(
    page.calls
      .map((call) => call.command)
      .filter((command) =>
        ['remote_job_record', 'case_runs', 'study_status', 'remote_status'].includes(command),
      ),
    [],
  );
  // The server tasks of a project belong to the run and history pages, not to this one.
  assert.ok(!contract.actions.some((action) => /^resource-(task|case|study)-/.test(action.id)));
  assert.ok(!contract.actions.some((action) => action.id === 'resource-load-tasks'));
});
test('failed configuration loads disable adding and saving, including after a successful load', async () => {
  const failures = { config: true };
  const page = harness({}, undefined, failures);
  let contract = await page.ready();
  const add = contract.actions.find((action) => action.id === 'resource-new')!;
  assert.equal(add.enabled, false);
  await add.run();
  assert.ok(!page.render().actions.some((action) => action.id === 'resource-save'));
  failures.config = false;
  await page.action('resource-refresh');
  failures.config = true;
  await assert.rejects(page.action('resource-refresh'), /Unreadable server configuration/);
  page.render();
  contract = page.fill('resource-username', 'changed');
  const save = contract.actions.find((action) => action.id === 'resource-save')!;
  assert.equal(save.enabled, false);
  await assert.rejects(async () => await save.run(), /服务器配置尚未成功加载/);
  assert.ok(!page.calls.some((call) => call.command === 'remote_save_config'));
});

test('resource configuration returns to the pending simulation after saving or discarding edits', async () => {
  const page = harness({}, ['compute'], {}, { route: 'new-case', step: 1 });
  await page.ready();
  await page.action('resource-back-simulation');
  assert.equal(page.routes.at(-1), 'new-case');
  page.fill('resource-host', 'changed');
  assert.equal(
    page.contract().actions.find((action) => action.id === 'resource-back-simulation')?.enabled,
    false,
  );
  await page.action('resource-discard');
  assert.equal(
    page.contract().actions.find((action) => action.id === 'resource-back-simulation')?.enabled,
    true,
  );
});

test('configuring a simulation opens its selected resource instead of another server', async () => {
  const page = harness(
    {},
    ['other', 'selected'],
    {},
    { route: 'new-case', step: 1, resourceHost: 'selected' },
  );
  await page.ready();
  assert.equal((page.contract().details as { selected: string }).selected, 'server:selected');
});

test('local default data paths save with the server list intact', async () => {
  const page = harness();
  await page.ready();
  const contract = await page.action('resource-select-local');
  assert.deepEqual(
    contract.fields.filter((field) => field.id.startsWith('resource-local-')).map((f) => f.id),
    [
      'resource-local-project_dir',
      'resource-local-rawdata_dir',
      'resource-local-runtime_dir',
      'resource-local-forcing_dir',
    ],
  );
  page.fill('resource-local-rawdata_dir', ' /Volumes/Data/CoLMrawdata ');
  page.fill('resource-local-forcing_dir', '/Volumes/Data/CoLM_Forcing/JRA3Q');
  await page.action('resource-local-data-save');
  const saved = page.calls.filter((call) => call.command === 'remote_save_config').at(-1)!;
  const config = saved.args!.config as {
    servers: { host: string }[];
    local: Record<string, string>;
  };
  assert.deepEqual(
    config.servers.map((server) => server.host),
    ['7920land', '7920mp'],
  );
  assert.deepEqual(config.local, {
    project_dir: '',
    rawdata_dir: '/Volumes/Data/CoLMrawdata',
    runtime_dir: '',
    forcing_dir: '/Volumes/Data/CoLM_Forcing/JRA3Q',
  });
});

test('a saved server shows its live status panel with its partition', async () => {
  const page = harness();
  await page.ready();
  const panel = page.liveLoads().at(-1);
  assert.equal(panel?.host, '7920land');
  assert.equal(panel?.partition, '');
});

const SAVED_LOCAL = {
  project_dir: '/saved/projects',
  rawdata_dir: '/saved/raw',
  runtime_dir: '/saved/runtime',
  forcing_dir: '/saved/forcing',
};

test('local default path edits join the unsaved guard and block switching, refreshing and adding servers', async () => {
  const page = harness({}, undefined, {}, undefined, undefined, SAVED_LOCAL);
  await page.ready();
  assert.equal(page.guard(), null, 'loaded local defaults are not dirty');
  let contract = await page.action('resource-select-local');
  assert.equal(
    contract.fields.find((field) => field.id === 'resource-local-project_dir')?.value,
    '/saved/projects',
    'the saved baseline is shown',
  );
  page.fill('resource-local-project_dir', '/edited/projects');
  assert.match(page.guard()!, /本机默认路径/);
  contract = page.contract();
  assert.equal((contract.details as { localDirty: boolean }).localDirty, true);
  assert.equal((contract.details as { dirty: boolean }).dirty, true);
  for (const id of ['resource-select-server-7920land', 'resource-new', 'resource-refresh'])
    assert.equal(contract.actions.find((action) => action.id === id)?.enabled, false, id);
  assert.equal(
    contract.actions.find((action) => action.id === 'resource-local-data-discard')?.enabled,
    true,
  );
  // 放弃回到加载配置时的真实已保存值，而不是中间输入。
  contract = await page.action('resource-local-data-discard');
  assert.equal(
    contract.fields.find((field) => field.id === 'resource-local-project_dir')?.value,
    '/saved/projects',
  );
  assert.equal((contract.details as { localDirty: boolean }).localDirty, false);
  assert.equal(page.guard(), null);
  assert.ok(!contract.actions.some((action) => action.id === 'resource-local-data-discard'));
});

test('unsaved local default paths block resource switching with their own reason', () => {
  const reason = callback('navigationReason', {
    deletingServer: null,
    rootBrowser: null,
    busy: false,
    lock: { current: false },
    dirty: false,
    localDirty: true,
    t: (zh: string) => zh,
  });
  assert.match(reason()!, /本机默认路径/);
});

test('saving local default paths writes the local block, advances the baseline and clears the old success on edit', async () => {
  const page = harness({}, undefined, {}, undefined, undefined, SAVED_LOCAL);
  await page.ready();
  await page.action('resource-select-local');
  page.fill('resource-local-rawdata_dir', ' /edited/raw ');
  page.fill('resource-local-forcing_dir', '/edited/forcing');
  let contract = await page.action('resource-local-data-save');
  const saved = page.calls.filter((call) => call.command === 'remote_save_config').at(-1)!;
  const config = saved.args!.config as {
    servers: { host: string }[];
    local: Record<string, string>;
  };
  assert.deepEqual(
    config.servers.map((server) => server.host),
    ['7920land', '7920mp'],
  );
  // NewCasePage 新建模拟时读取的就是 remote_config.local 这一块（simulation-page.test.ts 覆盖读取一侧）。
  assert.deepEqual(config.local, {
    project_dir: '/saved/projects',
    rawdata_dir: '/edited/raw',
    runtime_dir: '/saved/runtime',
    forcing_dir: '/edited/forcing',
  });
  assert.equal(
    contract.fields.find((field) => field.id === 'resource-local-rawdata_dir')?.value,
    '/edited/raw',
    'saved paths are shown trimmed',
  );
  assert.equal(page.guard(), null);
  assert.ok(page.notices().some((text) => text.includes('已保存本机默认数据路径')));
  // 改值后上一次的保存成功提示必须消失。
  page.fill('resource-local-runtime_dir', '/edited/runtime');
  assert.ok(!page.notices().some((text) => text.includes('已保存本机默认数据路径')));
  assert.match(page.guard()!, /本机默认路径/);
  // 放弃回到最近一次真实保存的值，而不是加载时的 /saved/raw。
  contract = await page.action('resource-local-data-discard');
  assert.equal(
    contract.fields.find((field) => field.id === 'resource-local-rawdata_dir')?.value,
    '/edited/raw',
  );
  assert.equal(
    contract.fields.find((field) => field.id === 'resource-local-runtime_dir')?.value,
    '/saved/runtime',
  );
  assert.equal(page.guard(), null);
});

test('a failed local default save keeps the edited input and does not report success', async () => {
  const page = harness({}, undefined, { save: true }, undefined, undefined, SAVED_LOCAL);
  await page.ready();
  await page.action('resource-select-local');
  page.fill('resource-local-project_dir', '/edited/projects');
  await assert.rejects(page.action('resource-local-data-save'), /Cannot save connection settings/);
  page.render();
  const contract = page.contract();
  assert.equal(
    contract.fields.find((field) => field.id === 'resource-local-project_dir')?.value,
    '/edited/projects',
    'failed saves never roll the input back',
  );
  assert.ok(!page.notices().some((text) => text.includes('已保存本机默认数据路径')));
  assert.match(page.guard()!, /本机默认路径/);
  assert.equal(
    contract.actions.find((action) => action.id === 'resource-local-data-save')?.enabled,
    true,
    'the busy lock is released so saving can be retried',
  );
});

test('a configuration refresh cannot overwrite unsaved local default paths', async () => {
  const page = harness({}, undefined, {}, undefined, undefined, SAVED_LOCAL);
  await page.ready();
  await page.action('resource-select-local');
  page.fill('resource-local-project_dir', '/edited/projects');
  // 模拟返回模拟设置等场景让加载 effect 重跑（刷新按钮本身在脏状态下已禁用，这里守住内部路径）。
  page.restartEffect();
  for (let i = 0; i < 4; i++) await new Promise((resolve) => setImmediate(resolve));
  page.render();
  const contract = page.contract();
  assert.equal(
    contract.fields.find((field) => field.id === 'resource-local-project_dir')?.value,
    '/edited/projects',
  );
  assert.match(page.guard()!, /本机默认路径/);
});

test('a server can be stored inside the app as a reusable case', async () => {
  const page = harness();
  await page.ready();
  page.fill('resource-name', '摆渡船');
  const contract = await page.action('resource-save-case');
  const saved = page.calls.find((call) => call.command === 'remote_case_save');
  assert.equal(saved?.args?.name, '摆渡船');
  assert.equal((saved?.args?.server as resource.Server).host, '7920land');
  const preset = contract.fields.find((field) => field.id === 'resource-preset');
  assert.ok(
    preset?.options?.some((option) => String(option.label).includes('案例：摆渡船')),
    'the saved case appears in the cluster preset list',
  );
  // 保存结果与案例下拉项都已出现；案例不带本机凭据（后端负责清掉，这里核对请求没带密码字段）。
  assert.ok(!JSON.stringify(saved?.args).includes('password'));
});

test('refresh updates a pristine server editor and clears a deleted selection', async () => {
  const page = harness();
  await page.ready();
  page.servers[0].name = 'external update';
  await page.action('resource-refresh');
  assert.equal(
    page.contract().fields.find((field) => field.id === 'resource-name')?.value,
    'external update',
  );
  page.servers.splice(0, 1);
  await page.action('resource-refresh');
  assert.ok(!page.contract().fields.some((field) => field.id === 'resource-name'));
});

test('refresh preserves dirty server edits and requires explicit discard before overwriting external changes', async () => {
  const page = harness();
  await page.ready();
  page.fill('resource-name', 'my pending edit');
  page.servers[0].name = 'external update';
  page.restartEffect();
  for (let i = 0; i < 4; i++) await new Promise((resolve) => setImmediate(resolve));
  page.render();
  assert.equal(
    page.contract().fields.find((field) => field.id === 'resource-name')?.value,
    'my pending edit',
  );
  await assert.rejects(page.action('resource-save'), /变更或删除/);
  assert.equal(page.calls.filter((call) => call.command === 'remote_save_config').length, 0);
  await page.action('resource-discard');
  assert.equal(
    page.contract().fields.find((field) => field.id === 'resource-name')?.value,
    'external update',
  );
  assert.equal(page.guard(), null);
});

test('discarding a dirty server deleted elsewhere clears the stale editor', async () => {
  const page = harness();
  await page.ready();
  page.fill('resource-name', 'pending edit');
  page.servers.splice(0, 1);
  page.restartEffect();
  for (let i = 0; i < 4; i++) await new Promise((resolve) => setImmediate(resolve));
  page.render();
  assert.equal(
    page.contract().fields.find((field) => field.id === 'resource-name')?.value,
    'pending edit',
  );
  await assert.rejects(page.action('resource-save'), /变更或删除/);
  await page.action('resource-discard');
  assert.ok(!page.contract().fields.some((field) => field.id === 'resource-name'));
  assert.equal(page.guard(), null);
});

test('mixed authentication keeps the key picker and preserves explicit identity between key modes', async () => {
  const page = harness();
  await page.ready();
  page.fill('resource-auth', 'key');
  page.fill('resource-identity', '/private/custom-key');
  const contract = page.fill('resource-auth', 'key-password');
  assert.equal(
    contract.fields.find((field) => field.id === 'resource-identity')?.value,
    '/private/custom-key',
  );
  assert.ok(contract.actions.some((action) => action.id === 'resource-pick-identity'));
  assert.ok(!contract.fields.some((field) => field.id === 'resource-password'));
  assert.ok(!contract.actions.some((action) => action.id === 'resource-register-password'));
  assert.match(page.text(page.nodes()), /登记密码/);
  page.fill('resource-auth', 'key');
  assert.equal(
    page.contract().fields.find((field) => field.id === 'resource-identity')?.value,
    '/private/custom-key',
  );
  page.fill('resource-auth', 'password');
  assert.ok(!page.contract().fields.some((field) => field.id === 'resource-identity'));
});

test('server default path pickers use the complete unsaved connection and update only their field', async () => {
  const page = harness();
  await page.ready();
  await page.action('resource-new');
  for (const key of ['project_dir', 'rawdata_dir', 'runtime_dir', 'forcing_dir'])
    assert.equal(
      page.visible().find((action) => action.id === `resource-browse-${key}`)?.enabled,
      false,
    );
  page.fill('resource-host', 'my-alias');
  page.fill('resource-username', 'my-account');
  page.fill('resource-auth', 'key-password');
  page.fill('resource-identity', '/my/key');
  page.fill('resource-root', '/work');
  await page.action('resource-advanced-toggle');
  page.fill('resource-port', '2202');
  page.fill('resource-env_script', 'module load custom');
  const paths: Record<string, string> = {};
  for (const key of ['project_dir', 'rawdata_dir', 'runtime_dir', 'forcing_dir']) {
    await page.action(`resource-browse-${key}`);
    const browser = page.browser()!;
    assert.equal(browser.server.host, 'my-alias');
    assert.equal(browser.server.username, 'my-account');
    assert.equal(browser.server.auth, 'key-password');
    assert.equal(browser.server.identity_file, '/my/key');
    assert.equal(browser.server.port, 2202);
    assert.equal(browser.server.env_script, 'module load custom');
    assert.equal(browser.directory, true);
    assert.ok(page.guard());
    browser.onSelect(`/chosen/${key}`);
    paths[key] = `/chosen/${key}`;
    const contract = page.render();
    for (const [field, value] of Object.entries(paths))
      assert.equal(contract.fields.find((item) => item.id === `resource-${field}`)?.value, value);
    assert.equal(contract.fields.find((item) => item.id === 'resource-root')?.value, '/work');
  }
  await page.action('resource-browse-forcing-file');
  assert.equal(page.browser()!.directory, false);
  page.browser()!.onSelect('/forcing/station.nc');
  page.render();
  assert.equal(
    page.contract().fields.find((item) => item.id === 'resource-forcing_dir')?.value,
    '/forcing/station.nc',
  );
  assert.ok(!page.calls.some((call) => call.command === 'remote_save_config'));
});

test('closing a default path browser leaves the draft intact and stale selections cannot overwrite edits', async () => {
  const page = harness();
  await page.ready();
  page.fill('resource-rawdata_dir', '/original');
  await page.action('resource-browse-rawdata_dir');
  page.browser()!.onClose();
  page.render();
  assert.equal(
    page.contract().fields.find((item) => item.id === 'resource-rawdata_dir')?.value,
    '/original',
  );
  await page.action('resource-browse-rawdata_dir');
  page.fill('resource-host', 'changed-host');
  page.browser()!.onSelect('/stale-selection');
  page.render();
  assert.equal(
    page.contract().fields.find((item) => item.id === 'resource-rawdata_dir')?.value,
    '/original',
  );
  assert.equal(
    page.contract().fields.find((item) => item.id === 'resource-host')?.value,
    'changed-host',
  );
  assert.match(page.text(page.nodes()), /连接设置已改变/);
});

test('server path browser rejects a busy or locked operation before opening', () => {
  let opened = false;
  for (const [busy, locked] of [
    [true, false],
    [false, true],
  ]) {
    callback('browseServer', {
      busy,
      lock: { current: locked },
      editor: { ...resource.newServer(), host: 'chosen' },
      setRootBrowser: () => {
        opened = true;
      },
    })('project_dir');
  }
  assert.equal(opened, false);
});

test('successful checks suggest shared cluster paths without overwriting settings or verifying new defaults', async () => {
  const page = harness();
  await page.ready();
  page.hostname('land02');
  page.partitions([{ name: 'first' } as resource.Partition]);
  page.fill('resource-host', 'user-chosen-alias');
  page.fill('resource-rawdata_dir', '/my/surface');
  page.fill('resource-auth', 'key-password');
  page.fill('resource-identity', '/my/key');
  await page.action('resource-advanced-toggle');
  let contract = await page.action('resource-check');
  const value = (id: string) =>
    contract.fields.find((field) => field.id === `resource-${id}`)?.value;
  assert.equal(value('project_dir'), '/data/colm');
  assert.equal(value('rawdata_dir'), '/my/surface');
  assert.equal(value('runtime_dir'), '/shr03/CoLMruntime');
  assert.equal(value('forcing_dir'), '/shr03/CoLM_Forcing/JRA3Q');
  assert.equal(value('host'), 'user-chosen-alias');
  assert.equal(value('scheduler'), 'auto');
  assert.equal(value('auth'), 'key-password');
  assert.equal(value('identity'), '/my/key');
  const check = (contract.details as { check: ReturnType<typeof resource.resourceCheckSummary> })
    .check;
  assert.equal(check.ssh.state, 'success');
  assert.equal(check.directory.state, 'pending');
  assert.ok(page.notices().some((text) => text.includes('已自动填入')));
  assert.ok(contract.actions.some((action) => action.id === 'resource-save'));
  contract = await page.action('resource-check');
  assert.equal(
    (contract.details as { check: { ssh: { state: string } } }).check.ssh.state,
    'success',
  );
  assert.ok(!page.calls.some((call) => call.command === 'remote_save_config'));
});

test('late connection checks cannot prefill changed drafts', async () => {
  const page = harness();
  await page.ready();
  page.hostname('land02');
  page.partitions([{ name: 'first' } as resource.Partition]);
  const release = page.pauseProbe();
  const pending = page.action('resource-check');
  page.render();
  page.fill('resource-host', 'changed-while-checking');
  release();
  const contract = await pending;
  for (const key of ['project_dir', 'rawdata_dir', 'runtime_dir', 'forcing_dir'])
    assert.equal(contract.fields.find((field) => field.id === `resource-${key}`)?.value, '');
});

test('password drafts and registration feedback stay with a single SSH login', async () => {
  const page = harness();
  await page.ready();
  await page.action('resource-save-case');
  page.fill('resource-auth', 'password');
  await page.action('resource-advanced-toggle');
  const password = () => page.nodes().find((node) => node.props?.type === 'password')!.props;
  const enter = () => {
    password().onChange({ target: { value: 'session-secret' } });
    page.render();
  };
  for (const [field, next] of [
    ['host', 'changed'],
    ['username', 'other'],
    ['port', '2222'],
    ['preset', 'case:case-1'],
  ]) {
    enter();
    page.fill('resource-name', 'renamed');
    assert.equal(password().value, 'session-secret');
    page.fill('resource-' + field, next);
    assert.equal(password().value, '', field);
    assert.equal(page.button('登记密码').props.disabled, true);
  }
  enter();
  await page.press('登记密码');
  const success = () =>
    page.nodes().some((n) => n.type === 'small' && page.text(n).includes('密码已登记'));
  assert.ok(success());
  page.fill('resource-host', 'another');
  assert.ok(!success());
  assert.equal(page.calls.filter((call) => call.command === 'remote_set_password').length, 1);
});

test('switching servers does not carry over maintenance targets or case feedback', async () => {
  const page = harness();
  await page.ready();
  await page.action('resource-save-case');
  await page.action('resource-advanced-toggle');
  await page.action('resource-maintenance-toggle');
  const ids = ['workspace', 'job', 'snapshot', 'remote-case'].map((id) => 'resource-' + id);
  for (const id of ids) page.fill(id, 'old');
  await page.action('resource-select-server-7920mp');
  await page.action('resource-advanced-toggle');
  const contract = await page.action('resource-maintenance-toggle');
  for (const id of ids) assert.equal(contract.fields.find((field) => field.id === id)?.value, '');
  assert.ok(!contract.actions.find((action) => action.id === 'resource-workspace-cancel')?.enabled);
  assert.ok(
    !page.nodes().some((node) => node.type === 'small' && page.text(node).includes('已保存为案例')),
  );
});

test('SSH aliases matching Object prototype names can open advanced partition settings', async () => {
  const page = harness({}, ['constructor', 'hasOwnProperty']);
  await page.ready();
  for (const host of ['constructor', 'hasOwnProperty']) {
    await page.action('resource-select-server-' + host);
    const contract = await page.action('resource-advanced-toggle');
    assert.equal(contract.fields.find((field) => field.id === 'resource-partition')?.type, 'text');
  }
});

test('a pending local directory picker blocks navigation until its result can be edited', async () => {
  let release!: () => void;
  const wait = new Promise<void>((resolve) => {
    release = resolve;
  });
  const page = harness({}, undefined, {}, undefined, {
    before: async (command) => {
      if (command === 'pick_folder') await wait;
    },
  });
  await page.ready();
  await page.action('resource-select-local');
  const picking = page.action('resource-local-pick-project_dir');
  const busy = page.render();
  assert.equal(busy.actions.find((a) => a.id === 'resource-select-server-7920mp')?.enabled, false);
  assert.match(page.guard()!, /操作进行中/);
  release();
  const done = await picking;
  assert.equal(
    done.fields.find((f) => f.id === 'resource-local-project_dir')?.value,
    '/chosen/project',
  );
  await page.action('resource-local-data-discard');
  assert.equal(page.guard(), null);
});

test('late SSH aliases cannot release a pending save', async () => {
  let aliases!: () => void, save!: () => void;
  const waitingAliases = new Promise<void>((r) => {
    aliases = r;
  });
  const waitingSave = new Promise<void>((r) => {
    save = r;
  });
  const page = harness({}, undefined, {}, undefined, {
    before: async (command) => {
      if (command === 'remote_ssh_hosts') await waitingAliases;
      if (command === 'remote_save_config') await waitingSave;
    },
  });
  await page.ready();
  page.fill('resource-name', 'draft');
  const pending = page.action('resource-save');
  aliases();
  await new Promise((resolve) => setImmediate(resolve));
  assert.ok(page.render().fields.every((f) => f.disabled));
  save();
  await pending;
  assert.equal(page.guard(), null);
});

test('SSH alias failures do not reject a valid config refresh or leave stale suggestions', async () => {
  let fail = false;
  const page = harness({}, undefined, {}, undefined, {
    before: async (command) => {
      if (command === 'remote_ssh_hosts' && fail) throw new Error('Cannot read aliases');
    },
  });
  await page.ready();
  const suggested = () =>
    page.nodes().some((node) => node.type === 'option' && node.props.value === '7920land');
  assert.ok(suggested());
  fail = true;
  await page.action('resource-refresh');
  await page.ready();
  assert.ok(!suggested());
  assert.ok(page.notices().some((text) => text.includes('Cannot read aliases')));
  assert.equal(page.guard(), null);
  fail = false;
  await page.action('resource-refresh');
  await page.ready();
  assert.ok(suggested());
  assert.ok(!page.notices().some((text) => text.includes('Cannot read aliases')));
});

test('auto-filled paths do not conceal an engine error or preserve it after a manual edit', async () => {
  const page = harness({}, undefined, {}, undefined, {
    before: async (command) => {
      if (command === 'remote_engines') throw new Error('Inventory failed');
    },
  });
  await page.ready();
  await page.action('resource-check');
  assert.ok(page.notices().some((text) => text.includes('Inventory failed')));
  await page.action('resource-check-details');
  const evidence = () =>
    (page.contract().details as { checkEvidence?: { engine_error: string } }).checkEvidence;
  assert.match(evidence()!.engine_error, /Inventory failed/);
  page.fill('resource-username', 'manual');
  assert.ok(!evidence());
  assert.ok(!page.notices().some((text) => text.includes('Inventory failed')));
});

test('refreshing a changed login clears the old job ID and password confirmation', async () => {
  const page = harness();
  page.servers[0].auth = 'password';
  await page.ready();
  page
    .nodes()
    .find((n) => n.props?.type === 'password')!
    .props.onChange({ target: { value: 'test-only' } });
  page.render();
  await page.press('登记密码');
  await page.action('resource-advanced-toggle');
  await page.action('resource-maintenance-toggle');
  page.fill('resource-job', 'old');
  page.servers[0].username = 'new-login';
  const contract = await page.action('resource-refresh');
  assert.equal(contract.fields.find((f) => f.id === 'resource-job')?.value, '');
  assert.ok(
    !page.nodes().some((node) => node.type === 'small' && page.text(node).includes('密码已登记')),
  );
});

test('changing a saved SSH login remounts the load panel and isolates the draft scheduler hints', async () => {
  const page = harness();
  await page.ready();
  await page.action('resource-advanced-toggle');
  page.hostname('land02');
  await page.action('resource-check');
  const loadKey = () => page.nodes().find((n) => n.type === 'live-server-load')?.props.key;
  const partition = () => page.contract().fields.find((f) => f.id === 'resource-partition')?.type;
  const preset = () => page.contract().actions.some((a) => a.id === 'resource-apply-preset');
  for (const [field, value] of [
    ['username', 'other'],
    ['port', '2222'],
    ['auth', 'key'],
    ['identity', '/other/key'],
  ]) {
    const before = loadKey();
    assert.equal(partition(), 'choice');
    assert.ok(preset());
    page.fill('resource-' + field, value);
    assert.equal(loadKey(), before, 'unsaved login must not start a new load');
    assert.equal(partition(), 'text', field);
    assert.ok(!preset());
    await page.action('resource-check');
    await page.action('resource-save');
    assert.notEqual(loadKey(), before, field);
  }
});

test('a new probe with no queues replaces previously recognised partitions and preset', async () => {
  const page = harness();
  await page.ready();
  await page.action('resource-advanced-toggle');
  page.hostname('land02');
  for (const check of ['resource-check', 'resource-detect-scheduler']) {
    page.partitions([{ name: 'first' } as resource.Partition]);
    await page.action(check);
    assert.ok(page.contract().actions.some((a) => a.id === 'resource-apply-preset'));
    page.partitions([]);
    const contract = await page.action(check);
    assert.equal(contract.fields.find((f) => f.id === 'resource-partition')?.type, 'text');
    assert.ok(!contract.actions.some((a) => a.id === 'resource-apply-preset'));
  }
});

test('workspace status, fetch and cancel require a job but listing only needs a workspace', async () => {
  const page = harness();
  await page.ready();
  await page.action('resource-advanced-toggle');
  await page.action('resource-maintenance-toggle');
  const enabled = (id: string) =>
    page.visible().find((a) => a.id === 'resource-workspace-' + id)?.enabled;
  page.fill('resource-workspace', '  ');
  assert.equal(enabled('list'), false);
  page.fill('resource-workspace', ' project ');
  assert.equal(enabled('list'), true);
  for (const job of ['', '  ', ' job-2 ']) {
    page.fill('resource-job', job);
    for (const id of ['status', 'fetch', 'cancel']) assert.equal(enabled(id), !!job.trim(), id);
  }
  await page.action('resource-workspace-status');
  assert.deepEqual(page.calls.at(-1)?.args, { name: 'project', operation: 'status', job: 'job-2' });
});
