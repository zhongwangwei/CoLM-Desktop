import { bilingual, plainError } from './bilingual';
import {
  createContext,
  useContext,
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type ReactNode,
} from 'react';
import { invoke, invokeJson, listen, hasBackend, bindRunningTargets, withTimeout } from './ipc';
import { applyRunEvent } from './run-events';
import { errorText } from './utils';
import {
  askToRebind,
  missingRevision,
  rebindQuestion,
  selectionAfterPrune,
  tidyModelsAfterStartup,
  versionLabel,
  withoutRevisions,
} from './model-tidy';
import {
  closeReasons,
  navigationBlock,
  type NavigationGuard,
  type NavigationTarget,
} from './navigation-guard';
import { askConfirm } from './confirm';
import { projectName, projectToSave, readSavedProject, writeSavedProject } from './navigation';
import {
  RECENT_PROJECTS_KEY,
  RECENT_PROJECT_NAMES_KEY,
  namesFor,
  recentProjectNames,
  recentProjectRoots,
  rememberProject,
} from '../features/projects/project-model';
import type {
  AppState,
  AppPatch,
  CaseEntry,
  FrozenRevision,
  OpenedCase,
  KernelEntry,
  Route,
  VersionRef,
} from './types';
import { readStored, writeStored } from './storage';
import {
  CASE_RUN_SETTINGS_KEY,
  parseCaseRunSettings,
  serializeCaseRunSettings,
} from './case-run-settings';
import {
  PROJECT_RUN_SETTINGS_KEY,
  parseProjectRunSettings,
  serializeProjectRunSettings,
} from './project-run-settings';
const initial: AppState = {
  route: 'project',
  caseTab: 'settings',
  selectedCase: null,
  cases: [],
  kernels: [],
  kernelDir: null,
  version: null,
  versionRef: { id: 'official', revision: 1 },
  chosenVersion: null,
  versions: [],
  root: '',
  newCaseSeed: null,
  simulationReturn: null,
  // 设置页的"默认展开专家设置"：和语言、外观一样记住，原来每次重开都回到不展开。
  expert: readStored('colm-ui-expert') === 'true',
  language: readStored('colm-ui-language') === 'en' ? 'en' : 'zh',
  // 单算例运行设置跨应用重启恢复；形状/上限由纯函数守住（复核 C F5b）。
  caseRunSettings: parseCaseRunSettings(
    readStored(CASE_RUN_SETTINGS_KEY),
  ) as AppState['caseRunSettings'],
  projectRunSettings: parseProjectRunSettings(
    readStored(PROJECT_RUN_SETTINGS_KEY),
  ) as AppState['projectRunSettings'],
  theme: readStored('colm-ui-theme') === 'dark' ? 'dark' : 'light',
  assistantOpen: readStored('colm-ui-assistant') !== 'false',
  assistantDrawerOpen: false,
  assistantSettingsOpen: false,
  running: {},
  notices: [],
  busy: false,
  starting: true,
  // 封面显示到首次加载完成；失败时保留封面并给"重试启动"，不再 20 秒后无声消失（GUI 审查 P1-3）。
  startup: { phase: 'booting', stage: 'backend', startedAt: Date.now() },
};
type AppContextValue = {
  state: AppState;
  update: (patch: AppPatch) => void;
  navigate: (route: Route, tab?: AppState['caseTab']) => boolean;
  registerNavigationGuard: (guard: NavigationGuard) => () => void;
  registerCloseGuard: (guard: NavigationGuard) => () => void;
  trackPendingSave: (save: Promise<unknown>) => void;
  registerBeforeClose: (save: () => Promise<unknown>) => () => void;
  notify: (message: string, error?: boolean) => void;
  /** 重新尝试启动期失败的阶段；封面上的"重试启动"用它。 */
  retryStartup: () => void;
  refreshCases: () => Promise<void>;
  /** `null`：打开还没完成就被后来的页面切换或另一次打开取代了，界面以后来的为准，不算出错。 */
  openCase: (dir: string, tab?: AppState['caseTab']) => Promise<OpenedCase | null>;
  refreshVersions: (deleted?: VersionRef[]) => Promise<void>;
};
const Context = createContext<AppContextValue | null>(null);
export const useApp = () => {
  const value = useContext(Context);
  if (!value) throw new Error('AppProvider is missing');
  return value;
};
export function useNavigationGuard(guard: NavigationGuard) {
  const { registerNavigationGuard } = useApp();
  const latest = useRef(guard);
  latest.current = guard;
  useLayoutEffect(() => registerNavigationGuard(() => latest.current()), [registerNavigationGuard]);
}
/** 本机后台任务可以跨页，退出应用前仍须确认。 */
export function useCloseGuard(guard: NavigationGuard) {
  const { registerCloseGuard } = useApp();
  const latest = useRef(guard);
  latest.current = guard;
  useLayoutEffect(() => registerCloseGuard(() => latest.current()), [registerCloseGuard]);
}
/** Persist the current edit before the native process exits. A failed save keeps the window open. */
export function useBeforeClose(save: () => Promise<unknown>) {
  const { registerBeforeClose } = useApp();
  const latest = useRef(save);
  latest.current = save;
  useLayoutEffect(() => registerBeforeClose(() => latest.current()), [registerBeforeClose]);
}
/** Resolve a project's default before its batch settings can use the previous project's model. */
export async function projectVersion(versions: FrozenRevision[], dir?: string) {
  const latest = versions
    .filter((v) => v.version.id === 'official')
    .sort((a, b) => b.version.revision - a.version.revision)[0];
  const binding = dir
    ? await invokeJson<{ version: VersionRef }>('model_migrate_case', { dir }).catch(
        async (error: unknown) => {
          const missing = missingRevision(error);
          const target = latest?.version;
          if (!missing || !target) throw error;
          if (!(await askToRebind(rebindQuestion(missing, target, bilingual))))
            throw new Error(
              bilingual(
                '未改绑算例，未打开批量运行。',
                'The case was not rebound; batch run was not opened.',
              ),
            );
          return invokeJson<{ version: VersionRef }>('model_migrate_case', { dir, target });
        },
      )
    : null;
  const selected = binding && binding.version.id !== 'official' ? binding.version : latest?.version;
  if (!selected)
    throw new Error(bilingual('没有可用的模型版本', 'No model revision is available.'));
  const version = await invokeJson<FrozenRevision>('model_get', selected);
  return { version, versionRef: version.version };
}
export function AppProvider({ children }: { children: ReactNode }) {
  const [state, setState] = useState(initial);
  const current = useRef(state);
  current.current = state;
  const openEpoch = useRef(0);
  const pendingOpen = useRef<number | null>(null);
  // 正在进行的那次打开：同一算例、同一页签再点一次时接着等它，不重新开始。
  const inflightOpen = useRef<{
    key: string;
    epoch: number;
    promise: Promise<OpenedCase | null>;
  } | null>(null);
  const guards = useRef(new Set<NavigationGuard>());
  const closeGuards = useRef(new Set<NavigationGuard>());
  const closingSaveError = useRef<{ error: unknown } | null>(null);
  const pendingSaves = useRef(new Set<Promise<unknown>>());
  const beforeClose = useRef(new Set<() => Promise<unknown>>());
  // 最近项目的读改写排成一队（A-03）。
  const recentQueue = useRef<Promise<void>>(Promise.resolve());
  // 启动流程放在 effect 里（事件监听也一起），重试按钮通过这个 ref 重新调用同一次 boot。
  const bootRef = useRef<(() => Promise<void>) | null>(null);
  // 启动代次：每次 boot（首次或重试）自增，上一代迟到的结果不能再改写这一代的启动状态。
  // 没有它时，首次模型列表超时但命令还在跑，重试成功后用户选了修改版，旧请求迟到会无条件写回
  // 最新官方版，`versionRef` 与 `chosenVersion` 从此不一致（GUI-06）。
  const bootEpoch = useRef(0);
  const update = useCallback(
    (patch: AppPatch) =>
      setState((old) => {
        const changes = typeof patch === 'function' ? patch(old) : patch;
        if (changes.language !== undefined)
          document.documentElement.lang = changes.language === 'en' ? 'en' : 'zh-CN';
        const switching = changes.root !== undefined && changes.root !== old.root;
        const official = switching
          ? old.versions
              .filter((v) => v.version.id === 'official')
              .sort((a, b) => b.version.revision - a.version.revision)[0]
          : undefined;
        const selected = changes.versionRef
          ? old.versions.find(
              (v) =>
                v.version.id === changes.versionRef!.id &&
                v.version.revision === changes.versionRef!.revision,
            )
          : official;
        const next = {
          ...old,
          ...(old.route === 'resources' &&
          changes.route &&
          changes.route !== 'resources' &&
          old.simulationReturn?.resourceHost !== undefined
            ? {
                simulationReturn: null,
                ...(changes.route !== 'new-case' ? { newCaseSeed: null } : {}),
              }
            : {}),
          // 已显示的 notice 是渲染时定死的单语文案；切语言后无法原地重译，清掉比留着旧语言更诚实（A-08）。
          ...(changes.language !== undefined && changes.language !== old.language
            ? { notices: [], errorNotices: [] }
            : {}),
          ...(switching
            ? {
                chosenVersion: null,
                selectedCase: null,
                version: selected ?? null,
                versionRef: official?.version ?? { id: 'official', revision: 1 },
              }
            : {}),
          ...changes,
        };
        current.current = next;
        return next;
      }),
    [],
  );
  const notify = useCallback(
    (text: string, error = false) =>
      update((old) => {
        const message = plainError(text);
        const notices =
          old.notices.at(-1) === message ? old.notices : [...old.notices.slice(-4), message];
        const errors = (old.errorNotices ?? []).filter((item) => notices.includes(item));
        return {
          notices,
          errorNotices: error && !errors.includes(message) ? [...errors, message] : errors,
        };
      }),
    [update],
  );
  const registerNavigationGuard = useCallback((guard: NavigationGuard) => {
    guards.current.add(guard);
    return () => {
      guards.current.delete(guard);
    };
  }, []);
  const registerCloseGuard = useCallback((guard: NavigationGuard) => {
    closeGuards.current.add(guard);
    return () => {
      closeGuards.current.delete(guard);
    };
  }, []);
  const trackPendingSave = useCallback((save: Promise<unknown>) => {
    pendingSaves.current.add(save);
    void save.then(
      () => pendingSaves.current.delete(save),
      (error: unknown) => {
        if (askingClose.current) closingSaveError.current = { error };
        pendingSaves.current.delete(save);
      },
    );
  }, []);
  const registerBeforeClose = useCallback((save: () => Promise<unknown>) => {
    beforeClose.current.add(save);
    return () => {
      beforeClose.current.delete(save);
    };
  }, []);
  const retryStartup = useCallback(() => {
    // 已经在启动中就不要叠第二次。
    if (current.current.startup?.phase === 'booting') return;
    void bootRef.current?.();
  }, []);
  const blocked = useCallback(
    (target: NavigationTarget) =>
      navigationBlock(
        { route: current.current.route, caseDir: current.current.selectedCase?.entry.dir },
        target,
        guards.current,
      ),
    [],
  );
  const navigate = useCallback(
    (route: Route, tab?: AppState['caseTab']) => {
      if (route === current.current.route && (!tab || tab === current.current.caseTab)) return true;
      const reason = blocked({ route });
      if (reason) {
        notify(reason);
        return false;
      }
      openEpoch.current++;
      const cancelled = pendingOpen.current !== null;
      pendingOpen.current = null;
      const from = current.current;
      // 侧栏进入资源也要保留模拟页。页面内的配置按钮随后补充具体步骤和主机。
      const setup =
        route === 'resources' &&
        (from.route === 'new-case' || (from.route === 'case' && from.caseTab === 'settings'))
          ? {
              route: from.route,
              resourceHost:
                from.route === 'case' ? (from.selectedCase?.profile.run_host ?? '') : '',
            }
          : null;
      update({
        route,
        ...(setup ? { simulationReturn: setup } : {}),
        ...(tab ? { caseTab: tab } : {}),
        ...(cancelled ? { busy: false } : {}),
      });
      return true;
    },
    [blocked, notify, update],
  );
  const refreshCases = useCallback(async () => {
    const root = current.current.root;
    if (!root) {
      update({ cases: [] });
      return;
    }
    const cases = await invoke<CaseEntry[]>('list_cases', { root });
    if (current.current.root === root) {
      update({ cases });
      for (const entry of cases) if (entry.history_warning) notify(entry.history_warning, true);
    }
  }, [notify, update]);
  const refreshVersions = useCallback(
    async (deleted?: VersionRef[]) => {
      const registry = await invokeJson<FrozenRevision[]>('model_list', {
        registryOnly: true,
      }).catch((error: unknown) => {
        if (!deleted) throw error;
        notify(
          bilingual(
            `已按删除结果更新列表，重新读取模型库失败：${error}`,
            `Applied deletion results, but could not reload the registry: ${error}`,
          ),
          true,
        );
        return null;
      });
      update((old) => {
        const versions = registry ?? withoutRevisions(old.versions, deleted ?? []);
        const version = selectionAfterPrune(versions, [], old.versionRef);
        const chosenVersion =
          old.chosenVersion &&
          versions.some(
            (v) =>
              v.version.id === old.chosenVersion?.id &&
              v.version.revision === old.chosenVersion?.revision,
          )
            ? old.chosenVersion
            : null;
        return {
          versions,
          version,
          ...(version ? { versionRef: version.version } : {}),
          chosenVersion,
        };
      });
    },
    [notify, update],
  );
  const openCase = useCallback(
    async (dir: string, tab: AppState['caseTab'] = 'settings') => {
      if (!dir) throw new Error(bilingual('请选择算例目录', 'Select a case directory.'));
      const reason = blocked({ route: 'case', caseDir: dir, reload: true });
      if (reason) throw new Error(reason);
      // 等得久了又点同一个算例：接着等前一次，两次不会互相作废（2026-10-20 用户看到"打开期间页面已变化"）。
      const key = `${dir}\n${tab}`;
      const running = inflightOpen.current;
      if (running && running.key === key && pendingOpen.current === running.epoch)
        return running.promise;
      const epoch = ++openEpoch.current;
      pendingOpen.current = epoch;
      update({ busy: true });
      const opening = (async (): Promise<OpenedCase | null> => {
        try {
          const opened = await invoke<OpenedCase>('open_case', { dir });
          // 明确选的版本只管当前项目；换到别的项目就回到各算例自己的绑定，否则一次选择会一直盖住
          // 之后打开的所有项目，且界面上没有办法回到算例绑定（GUI 审查 A-05）。
          const previousRoot = current.current.root;
          const chosenVersion =
            previousRoot && previousRoot !== opened.root ? null : current.current.chosenVersion;
          const latestOfficial = current.current.versions
            .filter((v) => v.version.id === 'official')
            .sort((a, b) => b.version.revision - a.version.revision)[0]?.version;
          const binding = await invokeJson<{ version: VersionRef }>('model_migrate_case', {
            dir,
          }).catch(async (error: unknown) => {
            // 绑定的修订已被整理（或删除）：问一句改绑到哪个版本，而不是抛出读不到 revision.json。
            const missing = missingRevision(error);
            const target = chosenVersion ?? latestOfficial;
            if (!missing || !target) throw error;
            if (!(await askToRebind(rebindQuestion(missing, target, bilingual))))
              throw new Error(
                bilingual(
                  `算例绑定的模型版本 ${versionLabel(missing)} 已不在模型库中；未改绑，算例未打开。`,
                  `The case's model revision ${versionLabel(missing)} is no longer in the model registry; it was not rebound or opened.`,
                ),
              );
            const rebound = await invokeJson<{ version: VersionRef }>('model_migrate_case', {
              dir,
              target,
            });
            notify(
              bilingual(
                `已把算例改绑到 ${versionLabel(target)}（原绑定的 ${versionLabel(missing)} 已整理）`,
                `Rebound the case to ${versionLabel(target)} (${versionLabel(missing)} was tidied away).`,
              ),
            );
            return rebound;
          });
          // 优先使用用户明确选择的版本；没有明确选择时恢复算例的修改版绑定，否则用最新官方版。
          // 运行时再把实际所用版本写回算例。
          const bound =
            binding.version.id !== 'official' &&
            current.current.versions.some(
              (v) =>
                v.version.id === binding.version.id &&
                v.version.revision === binding.version.revision,
            );
          // 只认用户明确选的版本（`chosenVersion`）；打开上一个算例时带出的版本不能串到别的算例上。
          const selectedVersion =
            chosenVersion ??
            (bound ? binding.version : (latestOfficial ?? current.current.versionRef));
          const version = await invokeJson<FrozenRevision>('model_get', { ...selectedVersion });
          const cases = await invoke<CaseEntry[]>('list_cases', { root: opened.root });
          // 打开期间页面切走了、或者又开始打开别的算例：这次作废，以后来的为准。不报错——后来的那次
          // 已经正常打开，或者用户本来就离开了，弹一个 Error 只会让人以为出了问题。
          if (epoch !== openEpoch.current) return null;
          for (const entry of cases) if (entry.history_warning) notify(entry.history_warning, true);
          const normalized = { ...opened, dir: opened.entry.dir, name: opened.entry.name, binding };
          update({
            selectedCase: normalized,
            root: opened.root,
            cases,
            version,
            versionRef: selectedVersion,
            chosenVersion,
            route: 'case',
            caseTab: tab,
          });
          // 算例已经打开；记最近目录失败只提示，不能把已成功的打开报成失败。
          await invoke('save_recent', { key: 'root', value: opened.root }).catch((error) =>
            notify(String(error)),
          );
          return normalized;
        } catch (error) {
          // 已经被取代的那次打开出了错，也不是用户眼下在做的事。
          if (epoch !== openEpoch.current) return null;
          throw error;
        } finally {
          if (pendingOpen.current === epoch) {
            pendingOpen.current = null;
            update({ busy: false });
          }
        }
      })();
      inflightOpen.current = { key, epoch, promise: opening };
      try {
        return await opening;
      } finally {
        if (inflightOpen.current?.epoch === epoch) inflightOpen.current = null;
      }
    },
    [blocked, notify, update],
  );
  useEffect(() => {
    document.documentElement.lang = state.language === 'en' ? 'en' : 'zh-CN';
    document.documentElement.dataset.theme = state.theme;
    writeStored('colm-ui-language', state.language);
    writeStored('colm-ui-theme', state.theme);
    writeStored('colm-ui-assistant', String(state.assistantOpen));
    writeStored('colm-ui-expert', String(state.expert));
    // 单算例运行设置也跨重启保存；批量交接槽位仍只活在本次会话（由项目/建例重建）。
    writeStored(
      CASE_RUN_SETTINGS_KEY,
      serializeCaseRunSettings(
        state.caseRunSettings as Record<string, Record<string, unknown>> | undefined,
      ),
    );
    // 批量运行交接设置也跨重启保存，否则从项目页进批量页回到默认值（F-R-07）。
    writeStored(PROJECT_RUN_SETTINGS_KEY, serializeProjectRunSettings(state.projectRunSettings));
  }, [
    state.language,
    state.theme,
    state.assistantOpen,
    state.expert,
    state.caseRunSettings,
    state.projectRunSettings,
  ]);
  // 当前项目只在这次打开的应用里有效：启动时不再自动打开上次的项目（2026-10-21 用户：重新打开总显示
  // "当前项目 tianhe:uuu"，不合理）。首页列出最近的项目，点一下再打开；本次会话里各页之间仍能回到它。
  useEffect(() => {
    try {
      writeSavedProject(localStorage, projectToSave(state, readSavedProject(localStorage)));
    } catch {
      /* 存储不可用：本次会话里各页之间照样能回到项目，只是不记到下次。 */
    }
    // Only the project and its view are remembered.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [state.root, state.projectView]);
  // 成为当前项目的目录都记进"最近的项目"，连同显示名：首页靠这份列表一点就开。原来只有项目页"选择目录"
  // 会记，从历史、新建模拟打开的项目（比如服务器项目）都不在里面。`root` 也照旧记，后台整理模型版本时
  // 靠它和这份列表判断哪些版本还有项目在用。
  useEffect(() => {
    const root = state.root;
    if (!root || !hasBackend()) return;
    // 算例还没读到时取不出服务器项目的名字，不拿哈希目录名去覆盖已有的名字。
    const name = state.cases.length ? projectName(root, state.cases) : '';
    // 一次只做一份读改写，按切换的先后排队：原来几次快速切项目的读写交错，后写的可能是更早读到的列表，
    // 丢掉刚记下的项目，最后的 `root` 也可能写回旧项目（GUI 审查 A-03）。
    recentQueue.current = recentQueue.current
      .then(async () => {
        const recent = await invoke<Record<string, string>>('load_recent');
        const roots = rememberProject(recentProjectRoots(recent[RECENT_PROJECTS_KEY]), root);
        const names = recentProjectNames(recent[RECENT_PROJECT_NAMES_KEY]);
        if (name) names[root] = name;
        await invoke('save_recent', { key: RECENT_PROJECTS_KEY, value: JSON.stringify(roots) });
        await invoke('save_recent', {
          key: RECENT_PROJECT_NAMES_KEY,
          value: JSON.stringify(namesFor(roots, names)),
        });
        await invoke('save_recent', { key: 'root', value: root });
      })
      .catch(() => {});
  }, [state.root, state.cases]);
  useEffect(() => {
    let alive = true;
    const identity = openEpoch;
    const unlisten: (() => void)[] = [];
    bindRunningTargets(
      () =>
        new Set(
          Object.entries(current.current.running)
            .filter(([, run]) => run.running)
            .map(([dir]) => dir),
        ),
    );
    if (!hasBackend()) {
      update({ starting: false, startup: undefined });
      notify(
        bilingual(
          '请使用桌面软件执行模型操作；浏览器仅能查看界面。',
          'Model operations require the desktop application.',
        ),
      );
      return () => {
        alive = false;
        bindRunningTargets(() => new Set());
      };
    }
    async function boot() {
      if (!alive) return;
      // 覆盖层上连点"重试启动"可能叠出两次启动；以后开始的那一代为准，旧的那次只剩目录数据可接。
      const generation = ++bootEpoch.current;
      const startedAt = Date.now();
      let stage: NonNullable<AppState['startup']>['stage'] = 'backend';
      update({
        busy: true,
        starting: true,
        startup: { phase: 'booting', stage, startedAt },
      });
      try {
        // 每个阶段都有上限：命令永不返回时也要落到"失败 + 重试"，而不是一直转圈。
        // 第三个参数会直接出现在启动失败封面上，写给用户看的话，不写命令名。
        await withTimeout(
          invoke('backend_ready'),
          15_000,
          bilingual('后台整理运行记录', 'the backend to load the run history'),
        );
        if (!alive || generation !== bootEpoch.current) return;
        // 上次崩溃/强退时还在跑的本机模拟：后端启动时已停掉，这里只是告诉用户（GUI 审查 B-12）。
        void invoke<string[]>('live_runs_swept')
          .then((keys) => {
            if (!alive || generation !== bootEpoch.current || !keys.length) return;
            const names = keys.map((key) =>
              key
                .replace(/^study:/, '')
                .split(/[\\/]/)
                .pop(),
            );
            notify(
              bilingual(
                `上次异常退出时还在运行的 ${keys.length} 个本机任务已停止，输出可能不完整：${names.join('、')}`,
                `${keys.length} local task${keys.length > 1 ? 's' : ''} still running when the app last quit unexpectedly ${keys.length > 1 ? 'were' : 'was'} stopped; ${keys.length > 1 ? 'their' : 'its'} output may be incomplete: ${names.join(', ')}`,
              ),
            );
          })
          .catch(() => {});
        stage = 'kernels';
        update({ startup: { phase: 'booting', stage, startedAt } });
        // 内核与版本互不依赖：一个失败仍保留另一个的结果，避免一次失败把整屏都清空。
        // 超时只是不再干等，命令本身还在跑：晚到的结果照样接上，两样都到了就收起失败封面。原来超时后
        // 结果被丢掉，慢盘上首次哈希内核超过 30 秒时，"重试启动"每次都一样超时（2026-10-22 复查）。
        let gotKernels = false,
          gotVersions = false;
        const settle = () => {
          // 过期代次不能收起这一代的失败封面：重试后仍失败时，旧请求晚到的"成功"不能把错误藏掉。
          if (alive && generation === bootEpoch.current && gotKernels && gotVersions)
            update((old) => (old.startup?.phase === 'failed' ? { startup: undefined } : {}));
        };
        const kernelsCall = invoke<KernelEntry[]>('list_kernels');
        const versionsCall = invokeJson<FrozenRevision[]>('model_list');
        kernelsCall.then(
          (kernels) => {
            if (!alive) return;
            gotKernels = true;
            // 过期代次连内核目录也不能写回：重试后这一代可能已经选到别的内核目录，旧结果不该
            // 把界面指回一个不再使用的目录。当前代次晚到的结果照常接上，慢盘首次启动靠它完成。
            if (generation === bootEpoch.current) {
              if (!gotVersions) stage = 'versions';
              update((old) => ({
                kernels,
                kernelDir:
                  kernels.find((k) => k.preset === 'default')?.dir ?? kernels[0]?.dir ?? null,
                ...(old.startup?.phase === 'booting' && !gotVersions
                  ? { startup: { ...old.startup, stage } }
                  : {}),
              }));
            }
            settle();
          },
          () => {},
        );
        versionsCall.then(
          (versions) => {
            if (!alive) return;
            gotVersions = true;
            // 这里把两件事分开（GUI-06）：读到的模型列表本身可以迟到——同一代次内超时后迟到的
            // 结果只更新 `versions` 目录、不重置默认选择；而"默认选最新官方版"是初始化，只在用户
            // 还没明确选过、并且仍属当前启动代次时做。过期代次整条丢弃：重试后的这一代可能已经
            // 读到更新/更完整的列表（用户也可能已经基于它选过版本），旧列表写回去就是恢复过期目录。
            update((old) => {
              if (generation !== bootEpoch.current) return {};
              if (old.chosenVersion) return { versions };
              const official = versions
                .filter((v) => v.version.id === 'official')
                .sort((a, b) => b.version.revision - a.version.revision)[0];
              return {
                versions,
                version: official ?? null,
                ...(official ? { versionRef: official.version } : {}),
              };
            });
            settle();
          },
          () => {},
        );
        const [kernelResult, versionResult] = await Promise.allSettled([
          withTimeout(kernelsCall, 30_000, bilingual('读取模型内核', 'the model kernels')),
          withTimeout(versionsCall, 30_000, bilingual('读取模型版本', 'the model versions')),
        ]);
        // 这一代已经被更晚的启动取代：让位，别用旧结果写状态或盖掉新封面。
        if (!alive || generation !== bootEpoch.current) return;
        const problems: string[] = [];
        if (kernelResult.status === 'rejected' && !gotKernels)
          problems.push(
            bilingual(
              `模型内核读取失败：${errorText(kernelResult.reason)}`,
              `Reading model kernels failed: ${errorText(kernelResult.reason)}`,
            ),
          );
        if (versionResult.status === 'rejected' && !gotVersions) {
          const reason = plainError(errorText(versionResult.reason));
          problems.push(
            bilingual(`模型版本读取失败：${reason}`, `Reading model versions failed: ${reason}`),
          );
        }
        if (problems.length) throw new Error(problems.join('；'));
        update({ startup: undefined });
        // 版本列表到手之后，在后台整理没人用的旧官方修订（运行或创建中时后端会拒绝，只记日志）。
        void tidyModelsAfterStartup(invokeJson).then((removed) => {
          if (alive && generation === bootEpoch.current && removed.length)
            update((old) => {
              const version = selectionAfterPrune(old.versions, removed, old.versionRef);
              return {
                versions: withoutRevisions(old.versions, removed),
                version,
                ...(version ? { versionRef: version.version } : {}),
                chosenVersion: old.chosenVersion
                  ? (selectionAfterPrune(old.versions, removed, old.chosenVersion)?.version ?? null)
                  : null,
              };
            });
        });
      } catch (error) {
        // 失败留在封面上（含阶段和原因），并给"重试启动"；不再只发一条可被清掉的通知。
        // 过期代次的失败同样不能盖掉重试后这一代的封面或忙碌状态。
        if (alive && generation === bootEpoch.current)
          update({
            startup: { phase: 'failed', stage, startedAt, error: errorText(error) },
          });
      } finally {
        if (alive && generation === bootEpoch.current) update({ busy: false, starting: false });
      }
    }
    bootRef.current = boot;
    void boot();
    const events = [
      'run://started',
      'run://stage',
      'run://progress',
      'run://lines',
      'run://done',
    ] as const;
    for (const event of events)
      void listen<Record<string, unknown>>(event, (payload) => {
        if (!alive) return;
        const dir =
          typeof payload.source_case === 'string'
            ? payload.source_case
            : typeof payload.case === 'string'
              ? payload.case
              : '';
        if (!dir) return;
        update((old) => {
          const next = applyRunEvent(old.running[dir], event, payload);
          return next ? { running: { ...old.running, [dir]: next } } : {};
        });
        // 本机运行成功结束：按这次运行的操作号找到它冻结的运行副本，记进状态。原来只在打开运行面板时从运行记录
        // 读一次，这次会话里刚跑完的运行没有 `run_case`，结果页"完成后自动选中新运行"永远不触发（GUI 审查 B-08）。
        const finished = current.current.running[dir];
        if (
          event === 'run://done' &&
          payload.code === 0 &&
          finished?.location !== 'remote' &&
          finished?.operation_id &&
          !finished.run_case
        ) {
          const operation = finished.operation_id;
          void invokeJson<{ operation_id?: string; run_case?: string }[]>('model_case_runs', {
            dir,
          })
            .then((runs) => {
              const run = runs.find((item) => item.operation_id === operation);
              if (!alive || !run?.run_case) return;
              update((old) =>
                old.running[dir]?.operation_id === operation
                  ? {
                      running: {
                        ...old.running,
                        [dir]: { ...old.running[dir]!, run_case: run.run_case },
                      },
                    }
                  : {},
              );
            })
            .catch(() => {});
        }
      }).then((stop) => {
        if (alive) unlisten.push(stop);
        else stop();
      });
    return () => {
      alive = false;
      bootRef.current = null;
      identity.current++;
      for (const stop of unlisten) stop();
      bindRunningTargets(() => new Set());
    };
  }, [notify, update]);
  // 关窗、⌘Q：后端先拦下来问这里（GUI 审查 G-01）。有未保存的编辑或在跑的本机任务就请用户确认，
  // 没有就直接关。答复只给一次：连点关闭时不叠第二个对话框。
  const askingClose = useRef(false);
  useEffect(() => {
    let alive = true;
    let stop: (() => void) | undefined;
    void listen('app://close-requested', () => {
      if (askingClose.current) return;
      askingClose.current = true;
      closingSaveError.current = null;
      const reasons = closeReasons(
        [...guards.current, ...closeGuards.current],
        current.current.running,
        (count) =>
          bilingual(
            `有 ${count} 个本机模拟正在运行，关闭会停止它们。`,
            `${count} local simulation${count > 1 ? 's are' : ' is'} running; closing stops ${count > 1 ? 'them' : 'it'}.`,
          ),
      );
      const preparing = invoke('app_close', { close: false, preparing: true }).then(
        () => ({ ok: true as const }),
        (error: unknown) => ({ ok: false as const, error }),
      );
      const answer = reasons.length
        ? askConfirm(
            `${bilingual('现在关闭 CoLM Desktop？', 'Close CoLM Desktop now?')}\n\n${reasons.join('\n')}`,
            {
              confirmLabel: bilingual('仍然关闭', 'Close anyway'),
              cancelLabel: bilingual('取消', 'Cancel'),
              danger: true,
            },
          )
        : Promise.resolve(true);
      void answer.then(async (close) => {
        try {
          const prepared = await preparing;
          if (!prepared.ok) throw prepared.error;
          if (close) {
            for (const save of beforeClose.current) await save();
            while (pendingSaves.current.size) await Promise.all([...pendingSaves.current]);
            if (closingSaveError.current) throw closingSaveError.current.error;
          }
          await invoke('app_close', { close });
        } catch (error) {
          notify(errorText(error), true);
          await invoke('app_close', { close: false });
        } finally {
          askingClose.current = false;
        }
      });
    }).then((unlisten) => {
      if (alive) stop = unlisten;
      else unlisten();
    });
    return () => {
      alive = false;
      stop?.();
    };
  }, [notify]);
  return (
    <Context.Provider
      value={{
        state,
        update,
        navigate,
        registerNavigationGuard,
        registerCloseGuard,
        registerBeforeClose,
        trackPendingSave,
        notify,
        retryStartup,
        refreshCases,
        openCase,
        refreshVersions,
      }}
    >
      {children}
    </Context.Provider>
  );
}
