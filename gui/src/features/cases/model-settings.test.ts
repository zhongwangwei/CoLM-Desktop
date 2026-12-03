import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import {
  filterModelParameters,
  modelParameterEditable,
  modelSettingGroup,
  modelSettingValue,
  type ModelParameter,
} from './model-settings';
import type { Overlay } from '../../lib/types';
const overlay: Overlay = {
  physics: { DEF_USE_PFT: '.true.' },
  parameters: [
    {
      parameter_id: 'soil',
      raw_key: 'def_soil',
      value: '0.2',
      scope_instance: { kind: 'case-scalar' },
    },
    {
      parameter_id: 'class',
      raw_key: 'CLASS_PARAM',
      value: '99',
      scope_instance: { kind: 'land-cover-class', index: 1 },
    },
  ],
  process_files: [],
};
test('shows only explicit model values, not schema defaults or scoped values as scalar facts', () => {
  assert.equal(modelSettingValue(overlay, 'def_use_pft'), '.true.');
  assert.equal(modelSettingValue(overlay, 'DEF_SOIL'), '0.2');
  assert.equal(modelSettingValue(overlay, 'DEF_USE_BGC'), null);
  assert.equal(modelSettingValue(overlay, 'CLASS_PARAM'), null);
});
test('keeps scientific groups and unknown fields visible', () => {
  assert.equal(modelSettingGroup({ name: 'DEF_USE_PFT', section: '地表数据' }), 'subgrid');
  assert.equal(
    modelSettingGroup({ name: 'DEF_USE_VariablySaturatedFlow', section: '水热过程' }),
    'soil',
  );
  assert.equal(modelSettingGroup({ name: 'DEF_FOO', section: '河道与水库' }), 'river');
  assert.equal(modelSettingGroup({ name: 'DEF_NEW_SCHEME', section: '新增分组' }), 'other');
});

test('soil fitting, resistance and albedo share the general soil group', async () => {
  const { processSettingOwner } = await import('./model-settings');
  for (const name of ['DEF_USE_SOILPAR_UPS_FIT', 'DEF_RSS_SCHEME', 'DEF_SOIL_REFL_SCHEME']) {
    const field = { name, section: '地表数据' };
    assert.equal(modelSettingGroup(field), 'soil');
    assert.equal(processSettingOwner(field), null);
  }
});

test('version manager returns to the originating simulation route without dropping the restoration marker', async () => {
  const { readFileSync } = await import('node:fs'),
    { default: ts } = await import('typescript');
  const path = new URL('../versions/VersionsPage.tsx', import.meta.url),
    source = ts.createSourceFile(
      path.pathname,
      readFileSync(path, 'utf8'),
      ts.ScriptTarget.Latest,
      true,
      ts.ScriptKind.TSX,
    );
  let body = '';
  const visit = (node: import('typescript').Node) => {
    if (ts.isFunctionDeclaration(node) && node.name?.text === 'returnToSimulation')
      body = node.getText(source);
    ts.forEachChild(node, visit);
  };
  visit(source);
  assert.ok(body);
  const code = ts.transpileModule(`const action=(${body});`, {
    compilerOptions: { target: ts.ScriptTarget.ES2022 },
  }).outputText;
  for (const route of ['new-case', 'case'] as const) {
    const state = { simulationReturn: { route, step: 3 } },
      calls: unknown[] = [];
    const action = new Function('state', 'navigate', `${code};return action;`)(
      state,
      (...args: unknown[]) => {
        calls.push(args);
        return true;
      },
    );
    assert.equal(action(), true);
    assert.deepEqual(calls, [[route, route === 'case' ? 'settings' : undefined]]);
    assert.equal(state.simulationReturn.step, 3);
  }
  const action = new Function('state', 'navigate', `${code};return action;`)(
    { simulationReturn: null },
    () => assert.fail('no simulation return destination'),
  );
  assert.equal(action(), undefined);
});

test('model group boundaries follow backend sections instead of matching all soil words', () => {
  assert.equal(
    modelSettingGroup({ name: 'DEF_TUNING_CSOILC', section: '生态与生地化' }),
    'ecology',
  );
  for (const name of ['DEF_SOLO_PFT', 'DEF_FAST_PC', 'DEF_USE_LULCC'])
    assert.equal(modelSettingGroup({ name, section: '地表数据' }), 'subgrid');
});
test('catalog remains searchable without advertising case fields or unsupported records as model edits', () => {
  const p = {
    id: 'soil',
    raw_key: 'SOIL',
    label_zh: '土壤',
    label_en: 'Soil',
    section: '水热过程',
    scope: 'case-scalar',
    storage: 'case-nml',
    visibility: 'editable-scientific',
  } as ModelParameter;
  assert.equal(modelParameterEditable(p, []), false);
  assert.equal(modelParameterEditable(p, [{ name: 'soil' }]), true);
  for (const visibility of ['read-only-context', 'blocked-pending-hook', 'excluded-internal'])
    assert.equal(modelParameterEditable({ ...p, visibility }, [{ name: 'SOIL' }]), false);
  assert.equal(
    modelParameterEditable({ ...p, raw_key: 'DEF_SUBGRID_SCHEME' }, [
      { name: 'DEF_SUBGRID_SCHEME' },
    ]),
    false,
  );
  assert.equal(modelParameterEditable({ ...p, storage: 'pft-override' }, []), true);
  const scoped = { ...p, id: 'scoped', scope: 'pft-type', visibility: 'read-only-context' };
  assert.deepEqual(filterModelParameters([p, scoped], '土壤', 'pft-type'), [scoped]);
  assert.deepEqual(filterModelParameters([p, scoped], '', ''), [p, scoped]);
  assert.deepEqual(filterModelParameters([p], 'missing', ''), []);
});

test('model settings guide exposes classification only with a callback and catalog filters only when expanded', async () => {
  const { readFileSync } = await import('node:fs'),
    { default: ts } = await import('typescript'),
    helpers = await import('./model-settings');
  const source = readFileSync(new URL('./ModelSettings.tsx', import.meta.url), 'utf8')
    .replace(/^import\b[\s\S]*?;$/gm, '')
    .replace('export default function', 'function');
  const code = ts.transpileModule(source, {
    compilerOptions: { target: ts.ScriptTarget.ES2022, jsx: ts.JsxEmit.React },
  }).outputText;
  let cursor = 0,
    contract: {
      actions: { id: string; enabled?: boolean; run: () => unknown }[];
      fields: { id: string; disabled?: boolean }[];
    };
  const slots: unknown[] = [[], [], '', false, false, '', ''];
  const nodes: { type: unknown; props: Record<string, unknown>; children: unknown[] }[] = [];
  const ActionButton = () => {};
  const Advanced = () => {};
  const context = {
    ...helpers,
    setupHandledKeys: [],
    React: {
      createElement: (_type: unknown, props: Record<string, unknown>, ...children: unknown[]) => {
        nodes.push({ type: _type, props: props ?? {}, children });
        return null;
      },
    },
    ScientificSetupCards: () => {},
    ConfigurationOptions: () => {},
    CdrSettingsDialog: () => {},
    cdrStatusSummary: () => '',
    controlCloneDestDir: () => '',
    Advanced,
    ActionButton,
    Button: () => {},
    Card: () => {},
    Field: () => {},
    Input: () => {},
    Notice: () => {},
    Select: () => {},
    parameterKey: () => '',
    useApp: () => ({ state: { language: 'zh', kernels: [] } }),
    useEffect: () => {},
    useRef: (value: unknown) => {
      const key = cursor++;
      if (!(key in slots)) slots[key] = { current: value };
      return slots[key];
    },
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
    usePageContract: (value: typeof contract) => {
      contract = value;
    },
  };
  const Component = new Function(...Object.keys(context), `${code};return ModelSettings;`)(
    ...Object.values(context),
  );
  const version = {
    name: 'official',
    version: { id: 'official', revision: 1 },
    code: { source_sha256: 'abc' },
    overlay: { physics: {}, parameters: [], process_files: [] },
  };
  const choices: string[] = [];
  const render = (callback = true, disabled = false, extra: Record<string, unknown> = {}) => {
    cursor = 0;
    nodes.length = 0;
    Component({
      version,
      ...extra,
      onEdit: () => {},
      disabled,
      ...(callback ? { onClassificationChange: (value: string) => choices.push(value) } : {}),
    });
    // 动作由 ActionButton 与带 action 的 Advanced 登记（第 737 轮）。
    const rendered = nodes
      .filter((node) => typeof node.props.action === 'string')
      .map((node) =>
        node.type === Advanced
          ? {
              id: String(node.props.action),
              enabled: true,
              run: () => (node.props.onOpenChange as (open: boolean) => void)(!node.props.open),
            }
          : {
              id: String(node.props.action),
              enabled: !node.props.disabled,
              run: node.props.run as () => unknown,
            },
      );
    return { ...contract, actions: [...contract.actions, ...rendered] };
  };
  let result = render();
  assert.match(JSON.stringify(nodes), /新建时选择 PFT \/ PC 会自动使用 IGBP 地类数据/);
  const settings = nodes.find((node) => typeof node.props.hasSettings === 'function')!.props
    .hasSettings as (id: string) => boolean;
  assert.equal(settings('soil'), false, 'hydraulic choices have no separate settings dialog');
  assert.deepEqual(result.fields, []);
  result.actions.find((action) => action.id === 'simulation-classification-usgs')!.run();
  assert.deepEqual(choices, ['USGS']);
  // 站点文件只带 IGBP 分类：USGS 卡片不能直接切，按钮还在、但按不了。
  result = render(true, false, {
    classification: 'IGBP',
    siteClassifications: { igbp: true, usgs: false },
  });
  assert.equal(
    result.actions.find((action) => action.id === 'simulation-classification-usgs')?.enabled,
    false,
  );
  assert.ok(result.actions.some((action) => action.id === 'simulation-classification-igbp'));
  assert.deepEqual(version.overlay.physics, {});
  result.actions.find((action) => action.id === 'simulation-parameter-catalog-toggle')!.run();
  result = render();
  assert.deepEqual(
    result.fields.map((field) => field.id),
    ['simulation-parameter-query', 'simulation-parameter-scope'],
  );
  result = render(false, true);
  assert.ok(result.fields.every((f) => f.disabled));
  assert.ok(result.actions.every((a) => a.enabled === false));
  const processChildren = [
    ['crop', 'DEF_USE_FERT', '生态与生地化', 'DEF_USE_CROP'],
    ['DEF_USE_BGC', 'DEF_USE_NITRIF', '生态与生地化', 'DEF_USE_BGC'],
    ['DEF_USE_LULCC', 'DEF_LULCC_SCHEME', '地表数据', 'DEF_USE_LULCC'],
    ['DEF_URBAN_RUN', 'DEF_URBAN_type_scheme', '城市', 'DEF_URBAN_RUN'],
    [
      'DEF_USE_GridRiverLakeFlow',
      'DEF_Reservoir_Method',
      '河道与水库',
      'DEF_USE_GridRiverLakeFlow',
    ],
  ];
  slots[0] = processChildren.map(([, name, section]) => ({ name, section, derived: false }));
  render(false, false, { onCaseChange: () => {} });
  const hasProcessSettings = nodes.find((n) => typeof n.props.hasSettings === 'function')!.props
    .hasSettings as (id: string, fields: unknown[]) => boolean;
  const closedParents = processChildren.map(([, name, , parent_gate]) => ({
    name,
    mode: 'disabled',
    pending: false,
    parent_gate,
    parent_gate_enabled: false,
  }));
  for (const [id] of processChildren) assert.equal(hasProcessSettings(id, closedParents), true, id);
  assert.equal(hasProcessSettings('soil', closedParents), false);
  slots[0] = [
    { name: 'USE_SITE_LAI', section: '站点', derived: false },
    { name: 'DEF_USE_Forcing_Downscaling', section: '强迫场', derived: false },
  ];
  for (const domain of ['site', 'region']) {
    const extra = { setupEnvironment: { domain }, onCaseChange: () => {} };
    result = render(false, false, extra);
    assert.equal(
      result.actions.some((a) => a.id === 'simulation-site-settings'),
      false,
    );
    assert.ok(!result.actions.some((a) => a.id === 'simulation-forcing-settings'));
    result = render(false, true, extra);
    assert.ok(
      !result.actions.some((a) =>
        ['simulation-site-settings', 'simulation-forcing-settings'].includes(a.id),
      ),
    );
  }
  for (const mode of ['PFT', 'PC']) {
    render(false, false, { mode, classification: 'IGBP' });
    const selected = nodes.filter(
      (node) =>
        node.props['aria-pressed'] !== undefined &&
        node.children.length === 1 &&
        ['IGBP', 'USGS'].includes(String(node.children[0])),
    );
    assert.deepEqual(
      selected.map((node) => [node.children[0], node.props['aria-pressed'], node.props.disabled]),
      [
        ['IGBP', true, true],
        ['USGS', false, true],
      ],
    );
    render(false, false, { mode, classification: 'USGS', caseDir: '/existing-case' });
    const existing = nodes.filter(
      (node) =>
        node.props['aria-pressed'] !== undefined &&
        node.children.length === 1 &&
        ['IGBP', 'USGS'].includes(String(node.children[0])),
    );
    assert.deepEqual(
      existing.map((node) => [node.children[0], node.props['aria-pressed']]),
      [
        ['IGBP', false],
        ['USGS', true],
      ],
    );
  }
});
test('case vegetation selection ignores stale version flags', async () => {
  const { simulationMode, caseSchemeFields } = await import('./model-settings');
  assert.equal(simulationMode(), undefined);
  assert.equal(simulationMode(overlay, 'USGS'), 'USGS');
  assert.equal(simulationMode(overlay, 'IGBP', 'PC'), 'PC');
  for (const mode of ['IGBP', 'USGS', 'PFT', 'PC'] as const) {
    const fields = caseSchemeFields(mode);
    assert.equal(fields.DEF_SUBGRID_SCHEME, mode);
    assert.equal(Object.values(fields).filter((v) => v === '.true.').length, 1);
    assert.equal(fields[`DEF_USE_${mode === 'IGBP' || mode === 'USGS' ? 'LCT' : mode}`], '.true.');
  }
});

test('process ownership follows parent gates and leaves independent schemes and normal data accessible', async () => {
  const { processSettingOwner, simulationOptionField } = await import('./model-settings');
  const field = (name: string, section = '生态与生地化') => ({ name, section });
  for (const name of ['DEF_LC_YEAR']) assert.equal(simulationOptionField(field(name)), false);
  for (const name of ['DEF_USE_SNICAR', 'DEF_USE_PROSPECT', 'DEF_USE_MEDLYNST', 'DEF_USE_WUEST']) {
    assert.equal(processSettingOwner(field(name)), null);
    assert.equal(simulationOptionField(field(name)), true);
  }
  assert.equal(simulationOptionField(field('DEF_dir_forcing', '大气强迫')), false);
  assert.equal(processSettingOwner(field('DEF_file_cn_init', '初始场')), 'DEF_USE_BGC');
  assert.equal(
    processSettingOwner(field('DEF_FERT_SOURCE'), [
      { name: 'DEF_FERT_SOURCE', parent_gate: 'DEF_USE_FERT' },
      { name: 'DEF_USE_FERT', parent_gate: 'DEF_USE_CROP' },
    ]),
    'crop',
  );
});

test('scheme popups hold only scheme-exclusive inputs; binary schemes have no settings', async () => {
  const { processSettingOwner, schemeHasSettings, simulationOptionField } =
    await import('./model-settings');
  const field = (name: string, section: string) => ({ name, section });
  // 土壤反照率是通用地表参数，不归水力方案的关联设置。
  assert.equal(processSettingOwner(field('DEF_SOIL_REFL_SCHEME', '地表数据')), null);
  assert.equal(simulationOptionField(field('DEF_SOIL_REFL_SCHEME', '地表数据')), true);
  assert.equal(processSettingOwner(field('DEF_PC_CROP_SPLIT', '地表数据')), 'PC');
  assert.equal(processSettingOwner(field('DEF_FAST_PC', '地表数据')), 'PC');
  assert.equal(processSettingOwner(field('DEF_SOLO_PFT', '地表数据')), 'PFT');
  const fields = ['DEF_SOLO_PFT', 'DEF_FAST_PC', 'DEF_PC_CROP_SPLIT'].map((name) => ({ name }));
  for (const scheme of ['IGBP', 'USGS', undefined])
    assert.equal(schemeHasSettings(scheme, fields, 'region'), false);
  assert.equal(schemeHasSettings('PFT', fields, 'region'), true);
  // SinglePoint 不读 DEF_SOLO_PFT，单点 PFT 没有专属参数就不弹窗。
  assert.equal(schemeHasSettings('PFT', fields, 'site'), false);
  assert.equal(schemeHasSettings('PC', fields, 'site'), true);
  assert.equal(
    schemeHasSettings('PC', fields, 'site', [
      { name: 'DEF_PC_CROP_SPLIT', mode: 'disabled', pending: false },
    ]),
    false,
  );
});

test('upstream choices close processes they invalidate, and the newest side of an exclusive pair wins', async () => {
  const { exclusionPatch } = await import('./model-settings');
  const on = '.true.',
    off = '.false.';
  // 改成 IGBP 结构：BGC 失去 PFT/PC 前提，作物随 BGC 一起关闭。
  let r = exclusionPatch(
    { DEF_USE_BGC: on, DEF_TUNING_CROP_PLANTING_DAY: '120' },
    { DEF_USE_LCT: on, DEF_USE_PFT: off, DEF_USE_PC: off, DEF_SUBGRID_SCHEME: 'IGBP' },
    { subgrid: 'IGBP', domain: 'site' },
  );
  assert.equal(r.patch.DEF_USE_BGC, off);
  assert.equal(r.patch.DEF_TUNING_CROP_PLANTING_DAY, null);
  assert.deepEqual(
    r.closed.map((c) => c.key),
    ['DEF_USE_BGC', 'DEF_TUNING_CROP_PLANTING_DAY'],
  );
  // CROP 内核要求 BGC：不靠自动关闭作物来掩盖内核冲突。
  r = exclusionPatch(
    { DEF_USE_BGC: on },
    { DEF_USE_BGC: off },
    { subgrid: 'PFT', compiledCrop: true },
  );
  assert.deepEqual(r.closed, []);
  // 选择 Campbell 关闭材料；关闭变饱和流同样关闭材料。
  r = exclusionPatch(
    { DEF_USE_ISOTOPE: on },
    { DEF_USE_Campbell_SOIL_MODEL: on },
    { subgrid: 'PFT' },
  );
  assert.equal(r.patch.DEF_USE_ISOTOPE, off);
  assert.equal(r.patch.DEF_USE_METHANE, off);
  r = exclusionPatch({ DEF_USE_ISOTOPE: on }, { DEF_USE_VariablySaturatedFlow: off }, {});
  assert.equal(r.patch.DEF_USE_ISOTOPE, off);
  // 单点城市与 BGC：本次选择的一方保留。
  r = exclusionPatch(
    { DEF_URBAN_RUN: on },
    { DEF_USE_BGC: on },
    { subgrid: 'PFT', domain: 'site' },
  );
  assert.deepEqual(r.patch, { DEF_USE_BGC: on, DEF_URBAN_RUN: off });
  r = exclusionPatch(
    { DEF_USE_BGC: on },
    { DEF_URBAN_RUN: on },
    { subgrid: 'PFT', domain: 'site' },
  );
  assert.deepEqual(r.patch, { DEF_URBAN_RUN: on, DEF_USE_BGC: off });
  // 改成单点范围：河湖汇流、区域汇流、LULCC 都失去前提。
  r = exclusionPatch(
    { DEF_USE_GridRiverLakeFlow: on, DEF_UnitCatchment_regional: on, DEF_USE_LULCC: on },
    {},
    { domain: 'site' },
  );
  assert.deepEqual(r.closed.map((c) => c.key).sort(), [
    'DEF_USE_GridRiverLakeFlow',
    'DEF_USE_LULCC',
    'DEF_UnitCatchment_regional',
  ]);
  // USGS 不支持 LULCC。
  r = exclusionPatch(
    { DEF_USE_LULCC: on },
    {},
    { domain: 'region', grid: 'latlon', classification: 'USGS' },
  );
  assert.equal(r.patch.DEF_USE_LULCC, off);
  // 没有冲突时不动用户的配置，只补上区域汇流的自动取值（河湖汇流缺省即上游默认开启）。
  r = exclusionPatch(
    { DEF_USE_BGC: on },
    { DEF_USE_PFT: on },
    { subgrid: 'PFT', domain: 'region', grid: 'latlon' },
  );
  assert.deepEqual(r, { patch: { DEF_USE_PFT: on, DEF_UnitCatchment_regional: on }, closed: [] });
});

test('regional routing follows domain and active river prerequisites automatically', async () => {
  const { regionalRoutingPatch, caseSimulationDomain, exclusionPatch } =
    await import('./model-settings');
  const river = { DEF_USE_GridRiverLakeFlow: '.true.', DEF_USE_LULCC: '.false.' };
  for (const domain of ['region', 'regional', 'watershed']) {
    assert.equal(
      regionalRoutingPatch(river, domain, 'latlon').DEF_UnitCatchment_regional,
      '.true.',
    );
    assert.equal(
      regionalRoutingPatch(river, domain, 'unstructured').DEF_UnitCatchment_regional,
      '.true.',
    );
  }
  for (const [values, domain, grid] of [
    [river, 'global', 'latlon'],
    [river, 'site', null],
    [river, 'region', 'catchment'],
    [{ ...river, DEF_USE_GridRiverLakeFlow: '.false.' }, 'region', 'latlon'],
    [{ ...river, DEF_USE_LULCC: '.true.' }, 'region', 'latlon'],
  ] as const)
    assert.equal(regionalRoutingPatch(values, domain, grid).DEF_UnitCatchment_regional, '.false.');
  assert.deepEqual(regionalRoutingPatch(river, null, 'latlon'), {});
  assert.equal(caseSimulationDomain({ grid: 'latlon', domain_kind: 'global' }), 'global');
  assert.equal(caseSimulationDomain({ grid: 'latlon', domain: [-180, 180, -90, 90] }), 'global');
  assert.equal(caseSimulationDomain({ grid: 'latlon', domain_kind: 'watershed' }), 'watershed');
  assert.equal(caseSimulationDomain({ domain_kind: 'global' }), 'global');
  assert.equal(caseSimulationDomain({ grid: null }), 'site');
  assert.equal(
    exclusionPatch({}, river, { domain: 'region', grid: 'latlon' }).patch
      .DEF_UnitCatchment_regional,
    '.true.',
  );
  assert.equal(
    exclusionPatch(
      { ...river, DEF_UnitCatchment_regional: '.true.' },
      {},
      { domain: 'global', grid: 'latlon' },
    ).patch.DEF_UnitCatchment_regional,
    '.false.',
  );
});

test('absent river-lake routing counts as its upstream default on', async () => {
  const { regionalRoutingPatch, exclusionPatch } = await import('./model-settings');
  // case.nml 不写 DEF_USE_GridRiverLakeFlow 时上游默认 .true.（MOD_Namelist.F90）；
  // 曾被当成关闭，流域算例因此退回全球单元汇水网络（round 696）。
  for (const values of [
    {},
    { DEF_USE_LULCC: '.false.' },
    { DEF_USE_GridRiverLakeFlow: ' ' },
  ] as Record<string, string>[])
    for (const domain of ['region', 'watershed'])
      assert.equal(
        regionalRoutingPatch(values, domain, 'latlon').DEF_UnitCatchment_regional,
        '.true.',
      );
  for (const [values, domain, grid] of [
    [{}, 'global', 'latlon'],
    [{}, 'site', null],
    [{}, 'watershed', 'catchment'],
    [{ DEF_USE_LULCC: '.true.' }, 'watershed', 'latlon'],
  ] as const)
    assert.equal(regionalRoutingPatch(values, domain, grid).DEF_UnitCatchment_regional, '.false.');
  assert.deepEqual(exclusionPatch({}, {}, { domain: 'watershed', grid: 'latlon' }), {
    patch: { DEF_UnitCatchment_regional: '.true.' },
    closed: [],
  });
  // 已开的区域汇流不因河湖汇流缺省而被“区域单元汇流需要河湖汇流”关掉。
  assert.deepEqual(
    exclusionPatch(
      { DEF_UnitCatchment_regional: '.true.' },
      {},
      { domain: 'watershed', grid: 'latlon' },
    ),
    { patch: {}, closed: [] },
  );
  // 本次把河湖汇流重置为默认（null）同样算开启。
  assert.equal(
    exclusionPatch(
      { DEF_USE_GridRiverLakeFlow: '.false.', DEF_UnitCatchment_regional: '.false.' },
      { DEF_USE_GridRiverLakeFlow: null },
      { domain: 'watershed', grid: 'latlon' },
    ).patch.DEF_UnitCatchment_regional,
    '.true.',
  );
  // 显式 .false. 仍关闭区域汇流。
  const r = exclusionPatch(
    { DEF_USE_GridRiverLakeFlow: '.false.', DEF_UnitCatchment_regional: '.true.' },
    {},
    { domain: 'watershed', grid: 'latlon' },
  );
  assert.equal(r.patch.DEF_UnitCatchment_regional, '.false.');
  assert.deepEqual(
    r.closed.map((c) => c.key),
    ['DEF_UnitCatchment_regional'],
  );
});

test('vegetation snow belongs to hydrothermal settings', () => {
  assert.equal(modelSettingGroup({ name: 'DEF_VEG_SNOW', section: '生态与生地化' }), 'water');
});

test('hyperspectral urban source remains a general simulation input without urban processes', async () => {
  const { processSettingOwner, simulationOptionField } = await import('./model-settings');
  const field = { name: 'DEF_HighResUrban_albedo', section: '地表数据' };
  assert.equal(processSettingOwner(field), null);
  assert.equal(simulationOptionField(field), true);
});

test('classification keeps site and forcing parameters in data settings', async () => {
  const { simulationOptionField, processSettingOwner, parameterLocation } =
    await import('./model-settings');
  for (const name of [
    'USE_SITE_LAI',
    'USE_SITE_pctcrop',
    'USE_SITE_urban_geometry',
    'SITE_landtype',
  ]) {
    const f = { name, section: '站点' };
    assert.equal(simulationOptionField(f), false);
    assert.equal(processSettingOwner(f), null);
    assert.match(
      parameterLocation(
        {
          raw_key: name,
          section: '站点',
          scope: 'case-scalar',
          storage: 'case-nml',
          visibility: 'editable-common',
        } as ModelParameter,
        [],
      ),
      /数据与时段 → 更多配置 → 单点专属设置/,
    );
  }
  for (const name of [
    'DEF_LAI_MONTHLY',
    'DEF_LAI_CHANGE_YEARLY',
    'DEF_LAI_START_YEAR',
    'DEF_LAI_END_YEAR',
    'DEF_HighResSoil',
    'DEF_HighResVeg',
    'DEF_LANDONLY',
  ])
    assert.equal(simulationOptionField({ name, section: '地表数据' }), true, name);
  for (const name of [
    'DEF_Forcing_Interp_Method',
    'DEF_USE_CBL_HEIGHT',
    'DEF_forcing%CBL_fprefix',
    'DEF_DS_HiresTopographyDataDir',
  ]) {
    const field = { name, section: '强迫场' };
    assert.equal(processSettingOwner(field), null, name);
    assert.equal(simulationOptionField(field), false, name);
    assert.match(
      parameterLocation(
        {
          raw_key: name,
          section: '强迫场',
          scope: 'case-scalar',
          storage: 'case-nml',
          visibility: 'editable-common',
        } as ModelParameter,
        [],
      ),
      /数据与时段 → 更多配置 → 强迫场处理/,
    );
  }
  for (const name of [
    'DEF_dir_runtime',
    'DEF_forcing%dataset',
    'DEF_forcing%tintalgo',
    'DEF_LC_YEAR',
    'DEF_USE_SoilInit',
    'USE_SITE_ForcingReadAhead',
  ])
    assert.equal(simulationOptionField({ name, section: '地表数据' }), false, name);
  assert.equal(simulationOptionField({ name: 'DEF_SSP', section: '生态与生地化' }), true);
  const p = {
    raw_key: 'DEF_LAI_START_YEAR',
    section: '地表数据',
    scope: 'case-scalar',
    storage: 'case-nml',
    visibility: 'editable-common',
  } as ModelParameter;
  assert.match(parameterLocation(p, []), /模型结构与方案/);
  assert.match(
    parameterLocation({ ...p, scope: 'pft-type', storage: 'pft-override' }, []),
    /模型版本/,
  );
});

test('material and urban exclusions preserve the side just enabled and ignore quoted empty solutes', async () => {
  const { exclusionPatch } = await import('./model-settings');
  const on = '.true.',
    off = '.false.';
  const context = { domain: 'site', subgrid: 'PFT' };
  const urban = exclusionPatch({ DEF_USE_ISOTOPE: on }, { DEF_URBAN_RUN: on }, context);
  assert.equal(urban.patch.DEF_URBAN_RUN, on);
  assert.equal(urban.patch.DEF_USE_ISOTOPE, off);
  const material = exclusionPatch({ DEF_URBAN_RUN: on }, { DEF_USE_ISOTOPE: on }, context);
  assert.equal(material.patch.DEF_USE_ISOTOPE, on);
  assert.equal(material.patch.DEF_URBAN_RUN, off);
  for (const empty of ["''", '""', "'  '", '']) {
    const unchanged = exclusionPatch({ DEF_URBAN_RUN: on, DEF_SOLUTE_NAMES: empty }, {}, context);
    assert.deepEqual(unchanged.closed, []);
    assert.equal(unchanged.patch.DEF_SOLUTE_NAMES, undefined);
  }
});

test('configuration disabled reasons retain their meaning in English', async () => {
  const { configurationReason } = await import('./model-settings');
  assert.equal(
    configurationReason('当前内核未编入这个功能', true),
    'This feature is not compiled into the selected kernel',
  );
  assert.equal(
    configurationReason('需要先启用植物水力过程', true),
    'Enable plant hydraulics first',
  );
  assert.equal(configurationReason('需要先启用植物水力过程', false), '需要先启用植物水力过程');
  const source = readFileSync(new URL('../../../src-tauri/src/config.rs', import.meta.url), 'utf8');
  const reasons = source.slice(
    source.indexOf('fn expert_tuning_runtime_state'),
    source.indexOf('fn merge_field_states'),
  );
  for (const match of reasons.matchAll(/"([^"\n]+)"/g)) {
    const reason = match[1];
    if (!/[\u4e00-\u9fff]/.test(reason) || ['河道与水库', '城市', '材料'].includes(reason))
      continue;
    assert.doesNotMatch(configurationReason(reason, true) ?? '', /[\u4e00-\u9fff]/, reason);
  }
});

test('PFT and PC backend applicability reasons have English translations', async () => {
  const { configurationReason } = await import('./model-settings');
  for (const reason of [
    '当前候选内核未编入 CROP，只支持 PFT 0..15',
    '已显式设置算例级系数，覆盖此 PFT 系数',
    '当前配置未启用所需次网格或过程，或所选类型不适用',
    '适用过程与类型表默认值须按所选源码核对',
  ]) {
    assert.doesNotMatch(configurationReason(reason, true) ?? '', /[\u4e00-\u9fff]/, reason);
    assert.equal(configurationReason(reason, false), reason);
  }
});

test('parent process closure affects dependent material families and reaches a fixed point', async () => {
  const { exclusionPatch, autoClosedText } = await import('./model-settings');
  const on = '.true.',
    off = '.false.';
  const current = {
    DEF_USE_BGC: on,
    DEF_USE_METHANE: on,
    DEF_USE_ISOTOPE: on,
    DEF_USE_SEDIMENT: on,
    DEF_SOLUTE_NAMES: "'Cl'",
    DEF_USE_GridRiverLakeFlow: on,
  };
  const context = { subgrid: 'PFT', domain: 'region', grid: 'latlon' };
  const bgc = exclusionPatch(current, { DEF_USE_BGC: off }, context);
  assert.equal(bgc.patch.DEF_USE_METHANE, off);
  for (const key of ['DEF_USE_ISOTOPE', 'DEF_USE_SEDIMENT', 'DEF_SOLUTE_NAMES'])
    assert.equal(bgc.patch[key], undefined);
  assert.match(autoClosedText(bgc.closed, false), /甲烷材料.*BGC/);
  assert.match(autoClosedText(bgc.closed, true), /Methane materials.*BGC/);
  const river = exclusionPatch(current, { DEF_USE_GridRiverLakeFlow: off }, context);
  assert.equal(river.patch.DEF_USE_SEDIMENT, off);
  for (const key of ['DEF_USE_METHANE', 'DEF_USE_ISOTOPE', 'DEF_SOLUTE_NAMES'])
    assert.equal(river.patch[key], undefined);
  const cascade = exclusionPatch(current, { DEF_USE_LCT: on }, { ...context, subgrid: 'IGBP' });
  assert.equal(cascade.patch.DEF_USE_BGC, off);
  assert.equal(cascade.patch.DEF_USE_METHANE, off);
  const site = exclusionPatch(current, {}, { subgrid: 'PFT', domain: 'site' });
  assert.equal(site.patch.DEF_USE_GridRiverLakeFlow, off);
  assert.equal(site.patch.DEF_USE_SEDIMENT, off);
  const combined = { ...current, ...bgc.patch } as Record<string, string>;
  assert.deepEqual(exclusionPatch(combined, {}, context).closed, []);
});

test('only verified active routing methane modes close with river routing', async () => {
  const { exclusionPatch } = await import('./model-settings');
  const processFiles = (
    mode: string,
    verified = true,
    active = true,
  ): NonNullable<import('./model-settings').ExclusionContext['processFiles']> => [
    {
      file: 'methane.nml',
      title: '',
      section: '',
      verified,
      active_methane_asset: active,
      entries: [
        {
          path: 'DEF_METHANE%inundation_mode',
          value: mode,
          unset: false,
          group: 'methane',
          kind: 'choice',
          asset_value: mode,
          default: 'wetwat',
          options: [],
          editable: true,
          descriptor_id: null,
          pending: false,
        },
      ],
    },
  ];
  const current = { DEF_USE_BGC: '.true.', DEF_USE_METHANE: '.true.' };
  const patch = { DEF_USE_GridRiverLakeFlow: '.false.' };
  const result = (mode: string, verified = true, active = true) =>
    exclusionPatch(current, patch, {
      subgrid: 'PFT',
      processFiles: processFiles(mode, verified, active),
    });
  for (const mode of ['routing', "'HYBRID'", 'dh_all_thr05', 'dyn_routing_hybrid']) {
    assert.equal(result(mode).patch.DEF_USE_METHANE, '.false.');
    assert.equal(result(mode, false).patch.DEF_USE_METHANE, undefined);
    assert.equal(result(mode, true, false).patch.DEF_USE_METHANE, undefined);
  }
  for (const mode of ['wetwat', 'satellite', 'giems', 'dynamic_wtd', 'dynamic-wtd', 'future', ''])
    assert.equal(result(mode).patch.DEF_USE_METHANE, undefined);
});

test('explicit removals remain distinct from absent settings without claiming an enabled family', async () => {
  const { exclusionPatch } = await import('./model-settings');
  const on = '.true.';
  const context = { domain: 'region', grid: 'latlon', subgrid: 'PFT' };
  const regional = { DEF_UnitCatchment_regional: on };
  const current = { ...regional, DEF_USE_BGC: on, DEF_USE_METHANE: on };
  assert.deepEqual(exclusionPatch(current, {}, context), { patch: {}, closed: [] });
  const removed = exclusionPatch(current, { DEF_USE_BGC: null }, context);
  assert.equal(removed.patch.DEF_USE_BGC, null);
  assert.equal(removed.patch.DEF_USE_METHANE, '.false.');
  const selected = exclusionPatch(
    { ...regional, DEF_USE_BGC: on },
    { DEF_USE_BGC: null, DEF_USE_LULCC: on },
    context,
  );
  assert.equal(selected.patch.DEF_USE_BGC, null);
  assert.equal(selected.patch.DEF_USE_LULCC, on);
  assert.ok(!selected.closed.some((entry) => entry.key === 'DEF_USE_BGC'));
  const urban = exclusionPatch(
    { ...regional, DEF_USE_ISOTOPE: on, DEF_SOLUTE_NAMES: "'nitrate'" },
    { DEF_URBAN_RUN: on, DEF_SOLUTE_NAMES: null },
    context,
  );
  assert.equal(urban.patch.DEF_URBAN_RUN, on);
  assert.equal(urban.patch.DEF_USE_ISOTOPE, '.false.');
  assert.equal(urban.patch.DEF_SOLUTE_NAMES, null);
});

test('disabling BGC clears runtime crop markers even without a planting day', async () => {
  const { exclusionPatch } = await import('./model-settings');
  const result = exclusionPatch(
    { DEF_USE_BGC: '.true.', DEF_USE_CROP: '.true.', DEF_USE_IRRIGATION: '.true.' },
    { DEF_USE_BGC: '.false.' },
    { subgrid: 'PFT', domain: 'regional' },
  );
  assert.equal(result.patch.DEF_USE_CROP, '.false.');
  assert.equal(result.patch.DEF_USE_IRRIGATION, '.false.');
});
