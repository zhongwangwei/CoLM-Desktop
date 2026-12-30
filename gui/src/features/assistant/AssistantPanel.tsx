import { useEffect, useRef, useState, type KeyboardEvent } from 'react';
import { invoke, invokeJson, listen, hasBackend, withTimeout } from '../../lib/ipc';
import { useApp, useCloseGuard } from '../../lib/app-state';
import { askConfirm } from '../../lib/confirm';
import { guideState, drive } from '../../lib/guide';
import { Button, Select, Notice } from '../../components/ui';
import AssistantSettings from './Settings';
import { EvidenceCardView, TaskReviewBanner } from './EvidenceCards';
import { Markdown } from './MarkdownMessage';
import { followAfterContent, followAfterJump, followAfterScroll } from './scroll';
import {
  appendDelta,
  apiEfforts,
  defaultSettings,
  egressTarget,
  historyContextLabel,
  historyEvidence,
  historyInput,
  historyScopeHint,
  historyScopeLabel,
  historySettingsOf,
  pendingReconciliation,
  providerId,
  retrievalStateText,
  taskSnapshotOf,
  assistantModels,
  selectAssistantModel,
  thinkSettings,
  thinkValue,
  withChoice,
  withHistoryScope,
  EXAMPLE_STARTERS,
  examplePrompt,
  rejectedBeforeTurn,
  withoutLastUser,
  type AgentEvent,
  type AgentTaskSnapshot,
  type HistoryScope,
  type Message,
  type Settings,
} from './model';
import {
  approvalSnapshot,
  approvedUiRequest,
  needsUiGrant,
  respondToUiRequest,
  uiGrant,
  type UiGrant,
} from './ui-request';
import {
  clearsDraftAfterAck,
  eventBelongsToTurn,
  newTurn,
  turnDelivered,
  turnFailed,
  turnOutput,
  turnPreTurnRejected,
  type PendingTurn,
} from './turn';

interface Session {
  id: string;
  title: string;
  turns: number;
  updated_ms: number;
}

/** 本地附件：只保留抽出来的文字与元信息，原文件不写进会话。 */
interface DocumentAttachment {
  path: string;
  name: string;
  text: string;
  title?: string | null;
  pages?: number | null;
  truncated?: boolean;
  warnings?: string[];
}

/**
 * 一条消息里附件文字的合计上限。附件直接放进用户消息，之后每次请求都会连同历史再发一遍：原来的 400 万字符
 * （英文约 100 万 token、中文约 400 万）远超模型上下文，那一次请求必失败，而且留在会话里，此后每次请求都超长、
 * 每次都计入会话预算（DeepSeek 改动复查）。20 万字符约 5–20 万 token；超出的部分截断并标明，不整份拒绝。
 */
const ATTACHMENT_CHARS_LIMIT = 200_000;
const CONTEXT_WARN_RATIO = 0.8;
/**
 * 初始化两步的等待上限（GUI-16）。设置是本地小文件、历史要另起一个 colm-cli 子进程（冷启动可能很慢），
 * 两者任何一个卡住都不能无限禁用整个助手：超时后进入明确的失败态并给出重试入口。
 */
const SETTINGS_TIMEOUT_MS = 10_000;
const HISTORY_TIMEOUT_MS = 15_000;
function tokenLabel(value: number) {
  if (value >= 1_000_000) return `${(value / 1_000_000).toFixed(2)}M`;
  if (value >= 1_000) return `${Math.round(value / 1_000)}k`;
  return String(Math.round(value));
}
export default function AssistantPanel() {
  const { state, navigate, update } = useApp();
  const app = useRef(state);
  app.current = state;
  function t(zh: string, en: string) {
    return app.current.language === 'en' ? en : zh;
  }
  function errorText(message: string) {
    const text = String(message).replace(/^Error: /, '');
    if (text.includes('no API key is stored') || text.includes('no API key is configured'))
      return t(
        '这个服务还没有登记 API Key；点上面的"设置"登记后再发送。',
        'No API key is stored for this service; open Settings, register one, then send again.',
      );
    if (text.startsWith('session limit reached:'))
      return t(
        '本会话已达到设置里的会话上限；开始新对话可以继续。',
        'This conversation reached its configured session limit; start a new conversation to continue.',
      );
    if (text.includes('still answering the previous message'))
      return t(
        '上一条还在回答，请先点"停止"或等它结束。',
        'The previous answer is still running; stop it or wait for it to finish.',
      );
    if (text.includes('the context window for this model endpoint is unknown'))
      return t(
        '这个端点/模型没有已知的上下文窗口。请在助手设置 → 高级设置里填写“上下文窗口”（tokens）后再发送；应用不会猜一个窗口。',
        'This endpoint/model has no known context window. Open assistant settings → Advanced, set the context window (tokens), then send again; the app does not guess one.',
      );
    if (
      text.includes('does not support reasoning effort') ||
      text.includes('reports no supported reasoning efforts')
    )
      return t(
        '所选模型不支持这个思考强度；请在助手设置里改选该模型支持的档位后再发送。',
        'The selected model does not support this reasoning effort; choose a supported level in assistant settings and send again.',
      );
    if (text.includes('selected OpenCode thinking variant is unavailable'))
      return t(
        'OpenCode 所选思考档位在这个模型上不可用；请在助手设置里改选该模型支持的档位（OpenCode 的 variant）后再发送。',
        'The selected OpenCode thinking variant is unavailable for this model; choose a supported variant in assistant settings and send again.',
      );
    if (text.includes('selected OpenCode model is not enabled'))
      return t(
        '所选 OpenCode 模型没有在 OpenCode 里启用；请先在 OpenCode 里启用它，或换一个可用模型。',
        'The selected OpenCode model is not enabled in OpenCode; enable it there or choose another model.',
      );
    if (text.includes('estimated input tokens') && text.includes('context window'))
      return t(
        '这条请求即使折叠较早的工具结果仍超过当前上下文窗口。被拦住的这次模型请求没有发往模型服务（本轮较早的请求可能已经发送）；请缩短附件或对话、在助手设置里调大上下文窗口，或调低输出 token 上限后再发送。',
        'This request exceeds the configured context window even after folding older tool results. The blocked model request was not sent to the model service (earlier requests in this turn may already have been sent); shorten the attachment or conversation, raise the context window in assistant settings, or lower the maximum output tokens, then send again.',
      );
    return text;
  }
  function attachmentErrorText(message: string) {
    const text = String(message);
    if (text.includes('unsupported document type'))
      return t(
        '不支持这种文件；可附加 PDF、DOCX、DOC、TXT、MD、CSV 或 JSON。',
        'Unsupported file type; attach PDF, DOCX, DOC, TXT, MD, CSV or JSON.',
      );
    if (text.includes('no embedded text') || text.includes('scanned image'))
      return t(
        '这个 PDF 没有可提取的文字（可能是扫描件）；请找它的 HTML 版或 OCR 版。',
        'This PDF has no embedded text (it may be scanned); find its HTML or OCR version.',
      );
    if (text.includes('no .doc converter'))
      return t(
        '这台电脑没有 .doc 转换器；请把文件另存为 .docx 或 PDF 再附加。',
        'This computer has no .doc converter; save the file as .docx or PDF and attach it again.',
      );
    if (text.includes('took longer than'))
      return t(
        '这个文件读了两分钟还没读完，已经停下；可能是文件损坏、太大，或转换器卡住了。',
        'Reading this file took over two minutes and was stopped; it may be damaged or too large, or the converter hung.',
      );
    if (text.includes('larger than'))
      return t('文件超过附件的体积上限。', 'The file is larger than the attachment size limit.');
    return errorText(message);
  }
  const [settings, setSettings] = useState<Settings>(defaultSettings);
  const settingsRef = useRef(settings);
  settingsRef.current = settings;
  const [messages, setMessages] = useState<Message[]>([]);
  const [running, setRunning] = useState(false);
  const runningRef = useRef(false);
  const [input, setInput] = useState('');
  const inputRef = useRef(input);
  inputRef.current = input;
  const [attachments, setAttachments] = useState<DocumentAttachment[]>([]);
  // 附件读取要按最新的附件列表算剩余字符数：异步读取期间旧渲染的闭包会漏掉刚加进来的文件。
  const attachmentsRef = useRef(attachments);
  attachmentsRef.current = attachments;
  // 刚发出、助手还没开始回应的那一轮：拒绝时用它恢复输入框与附件（D-06 / GUI-18）。
  const outgoing = useRef<PendingTurn<DocumentAttachment> | null>(null);
  const turnSeq = useRef(0);
  // A3：每轮 stdin 请求 id（计数器 + 随机后缀），与后端 turn_started.request_id 对齐。
  const requestSeq = useRef(0);
  const sendEpoch = useRef(0);
  const [attaching, setAttaching] = useState(false);
  const deletingSessionRef = useRef(false);
  const [deletingSession, setDeletingSession] = useState(false);
  const [attachNotice, setAttachNotice] = useState('');
  const [error, setError] = useState('');
  // 初始化状态分开存：核心设置失败要显式重试；输入历史只是辅助记忆，失败不挡发送（GUI-16）。
  const [initPhase, setInitPhase] = useState<'idle' | 'loading' | 'ready' | 'failed'>('idle');
  const [initError, setInitError] = useState('');
  const [resettingSettings, setResettingSettings] = useState(false);
  const [initAttempt, setInitAttempt] = useState(0);
  const [historyError, setHistoryError] = useState('');
  const [historyAttempt, setHistoryAttempt] = useState(0);
  const [sessions, setSessions] = useState<Session[] | null>(null);
  // 设置对话框里的草稿是否改过：关闭/切走前要确认放弃（U-07）。草稿本身留在 Settings 内部。
  const [settingsDirty, setSettingsDirty] = useState(false);
  const [approval, setApproval] = useState<AgentEvent | null>(null);
  // Xerj 文档索引状态是应用级的，不随对话切换；设置对话框打开时直接显示最近一次状态。
  const [docsIndex, setDocsIndex] = useState<AgentEvent | null>(null);
  const [deciding, setDeciding] = useState(false);
  // U02 历史范围选择正在落盘：按钮禁用并显示忙碌，失败不清掉当前选择。
  const [scopeBusy, setScopeBusy] = useState(false);
  // U04：最新 task_state 快照（横幅只由 requires_reconciliation 决定，普通事件/新回答不清除）。
  const [taskSnapshot, setTaskSnapshot] = useState<AgentTaskSnapshot | null>(null);
  const [reconciling, setReconciling] = useState(false);
  const [reconcileNote, setReconcileNote] = useState('');
  const [reconcileNotice, setReconcileNotice] = useState('');
  // 设置已保存但立即重发 configure 失败：不能静默吞掉，否则索引/模型仍走旧配置（F-A-07）。
  const [reconfigureNotice, setReconfigureNotice] = useState('');
  const [reconcileError, setReconcileError] = useState('');
  const [consent, setConsent] = useState<string | null>(null);
  const [usage, setUsage] = useState('');
  const [sessionUsage, setSessionUsage] = useState({ turns: 0, tokens: 0 });
  // 历史会话切换后，用量属于那个会话；在拿到它自己的 usage 事件之前不能沿用上一个会话的数字（U-07）。
  const [usagePending, setUsagePending] = useState(false);
  const [contextUsage, setContextUsage] = useState<{
    tokens: number;
    window: number;
    compressed: number;
    /** 窗口减去估算输入、输出预留与安全余量后的可用输入估算；null = 后端未启用预算。 */
    available: number | null;
    outputReserve: number;
    safety: number;
    /** 窗口来源："user" 用户填写 / "preset" 文档确认的预设。 */
    source: string | null;
  } | null>(null);
  const [limitReached, setLimitReached] = useState(false);
  const [stepLimit, setStepLimit] = useState(0);
  const [model, setModel] = useState('');
  const [ready, setReady] = useState(false);
  // 当前内置服务商是否登记过 Key；欢迎页据此给"去设置登记"的入口，而不是等发送后报英文错误。
  const [hasKey, setHasKey] = useState<boolean | null>(null);
  const session = useRef<string | null>(null);
  const agentSession = useRef<string | null>(null);
  const startupId = useRef<string | null>(null);
  const sessionStart = useRef<{
    id: string;
    onReady?: () => void;
    target: string | null;
    skipConfigure: boolean;
    ready?: boolean;
    onSnapshot?: (task: AgentTaskSnapshot | null) => void;
    onError?: (error: Error) => void;
  } | null>(null);
  const conversationRequest = useRef(0);
  const reviewEpoch = useRef<number | null>(null);
  const streamed = useRef(false);
  const composing = useRef(false);
  const fresh = useRef(true);
  const grant = useRef<UiGrant | null>(null);
  const grantPage = useRef('');
  const history = useRef<string[]>([]);
  const historyIndex = useRef<number | null>(null);
  const historyDraft = useRef('');
  const log = useRef<HTMLDivElement>(null);
  const approvalCard = useRef<HTMLElement>(null);
  const consentCard = useRef<HTMLElement>(null);
  const subpanel = useRef<HTMLElement>(null);
  // 流式自动滚动：默认跟随底部；用户上滚后暂停并提示"有新内容"，回到底部再恢复（U-07）。
  const stick = useRef(true);
  const latestMessages = useRef(messages);
  const [unread, setUnread] = useState(false);
  function currentApprovalSnapshot() {
    const page = app.current,
      view = guideState();
    return approvalSnapshot(
      {
        route: page.route,
        caseTab: page.caseTab,
        root: page.root,
        caseDir: page.selectedCase?.entry.dir,
        versionRef: page.versionRef,
        kernelDir: view.kernelDir,
      },
      view,
    );
  }
  function busy(value: boolean) {
    runningRef.current = value;
    setRunning(value);
  }
  function clearTaskReview() {
    setTaskSnapshot(null);
    setReconciling(false);
    setReconcileNote('');
    setReconcileNotice('');
    setReconcileError('');
  }
  async function stop() {
    const starting = sessionStart.current !== null;
    const id = startupId.current;
    sendEpoch.current++;
    if (sessionStart.current?.onError) {
      sessionStart.current.onError(new Error(t('已停止。', 'Stopped.')));
    }
    sessionStart.current = null;
    if (starting) busy(false);
    if (reviewEpoch.current !== null) {
      reviewEpoch.current = null;
      setReconciling(false);
      busy(false);
    }
    try {
      await invoke('assistant_cancel', { startupId: id });
    } catch (error) {
      if (starting && (error instanceof Error ? error.message : String(error)) === '助手还没有启动')
        return;
      throw error;
    }
  }
  function handleInputKeyDown(event: KeyboardEvent<HTMLTextAreaElement>) {
    if (
      event.defaultPrevented ||
      composing.current ||
      event.nativeEvent.isComposing ||
      event.nativeEvent.keyCode === 229
    )
      return;

    if (
      (event.key === 'ArrowUp' && event.currentTarget.selectionStart === 0) ||
      (event.key === 'ArrowDown' && event.currentTarget.selectionEnd === input.length)
    ) {
      if (!history.current.length) return;
      event.preventDefault();
      if (historyIndex.current === null) historyDraft.current = input;
      const next = historyInput(
        history.current,
        historyIndex.current,
        historyDraft.current,
        event.key === 'ArrowUp' ? -1 : 1,
      );
      historyIndex.current = next.index;
      setInput(next.value);
    }
    if (event.key === 'Enter' && !event.shiftKey) {
      event.preventDefault();
      void send();
    }
  }
  function handlePanelKeyDown(event: KeyboardEvent<HTMLDivElement>) {
    if (event.key !== 'Escape' || event.defaultPrevented) return;
    if (composing.current || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) {
      event.stopPropagation();
      return;
    }
    if (!runningRef.current || app.current.assistantSettingsOpen) return;
    event.preventDefault();
    event.stopPropagation();
    void perform(stop);
  }
  async function perform(action: () => Promise<void>) {
    setError('');
    try {
      await action();
    } catch (e) {
      setError(errorText(String(e)));
    }
  }
  useEffect(() => {
    if (!messages.length) {
      latestMessages.current = messages;
      return;
    }
    // approval 变化沿用原来"滚到底"的行为；只有消息内容变了才给暂停中的用户加"有新内容"。
    const changed = latestMessages.current !== messages;
    latestMessages.current = messages;
    if (stick.current) {
      log.current?.scrollTo({ top: log.current.scrollHeight });
      setUnread(false);
    } else if (changed) setUnread(followAfterContent({ stick: false, unread }).unread);
  }, [messages, approval, unread]);
  // 审批可以在助手收起时到达。重新展开时显示操作按钮，但不抢走键盘焦点。
  useEffect(() => {
    const card = approvalCard.current ?? consentCard.current;
    card?.scrollIntoView({ block: 'end' });
  }, [approval, consent, state.assistantOpen, state.assistantDrawerOpen]);
  useEffect(() => {
    subpanel.current?.scrollIntoView({ block: 'nearest' });
  }, [state.assistantSettingsOpen, sessions, ready]);
  useEffect(() => {
    if (!hasBackend()) return;
    let active = true;
    const pendingSend = sendEpoch;
    let unlisten: (() => void) | undefined;
    const handler = (event: AgentEvent) => {
      // A3：只有匹配本轮 requestId 的 turn_started 才证明“消息已被模型接受”；IPC 确认只代表送达。
      // usage/context/tool_result/task_state 等即使属于本轮也不标记接受，迟到旧事件更不会。
      if (!active || (event.startup_id && event.startup_id !== startupId.current)) return;
      switch (event.type) {
        case 'ready': {
          const starting = sessionStart.current;
          if (
            !starting ||
            starting.ready ||
            !runningRef.current ||
            !event.session ||
            event.startup_id !== starting.id
          )
            break;
          // configure 先报告进程原会话；resume/new_session 随后才报告目标会话。
          if (starting.skipConfigure) {
            starting.skipConfigure = false;
            break;
          }
          if (starting.target && event.session !== starting.target) break;
          agentSession.current = event.session;
          setModel(event.model || '');
          if (!starting.onSnapshot) clearTaskReview();
          setMessages((old) => old.filter((item) => item.kind !== 'task'));
          session.current = event.session;
          // ready 和启动 IPC 可以任意先后到达。两者都完成前保留启动状态，停止时才能释放 busy。
          starting.ready = true;
          starting.onReady?.();
          break;
        }
        case 'turn_started':
          // 新会话在首条消息被接受之前还未落盘，重启助手后不能按 ready 的临时 ID 恢复。
          if (outgoing.current && eventBelongsToTurn(outgoing.current, event)) {
            const turn = turnOutput(outgoing.current);
            if (turn !== outgoing.current) fresh.current = false;
            outgoing.current = turn;
          }
          break;
        case 'assistant_delta':
          streamed.current = true;
          setMessages((old) => appendDelta(old, 'assistant', event.text || ''));
          break;
        case 'reasoning_delta':
          setMessages((old) => appendDelta(old, 'reasoning', event.text || ''));
          break;
        case 'tool_call':
          grant.current = uiGrant(event);
          grantPage.current = currentApprovalSnapshot();
          setMessages((old) => [
            ...old,
            {
              kind: 'tool',
              id: event.id,
              name: event.name,
              arguments: event.arguments,
              text: event.preapproved
                ? t('后端策略已批准', 'Approved by backend policy')
                : t('运行中', 'Running'),
            },
          ]);
          break;
        case 'tool_result':
          if (grant.current?.toolId === event.id) grant.current = null;
          setMessages((old) => {
            // 工具 ID 只在单次回复内唯一，不能改写前几轮的同名调用。
            for (let i = old.length - 1; i >= 0; i--) {
              const item = old[i];
              if (item.kind === 'user') break;
              if (item.kind !== 'tool' || item.id !== event.id) continue;
              if (item.result != null || item.ok != null) break;
              const next = old.slice();
              next[i] = { ...item, result: event.result, ok: event.ok };
              return next;
            }
            return old;
          });
          break;
        case 'approval_request':
          setApproval(event);
          break;
        case 'ui_request': {
          void respondToUiRequest(
            event,
            async (action, args) => {
              if (needsUiGrant(event)) {
                if (grantPage.current !== currentApprovalSnapshot())
                  throw new Error(
                    t(
                      '审批后页面内容已变化，请重新读取当前页面并请求操作',
                      'The page changed after approval. Read it again and request the operation.',
                    ),
                  );
                if (
                  !approvedUiRequest(
                    grant.current,
                    event,
                    grantPage.current,
                    currentApprovalSnapshot(),
                  )
                )
                  throw new Error(
                    t(
                      '当前界面写入没有匹配的已批准工具请求',
                      'No matching approved tool request for this UI change.',
                    ),
                  );
                grant.current = null;
              }
              if (!active) throw new Error(t('助手面板已卸载', 'The assistant panel was closed.'));
              return await drive(action, args);
            },
            async (id, ok, result) => {
              const delivery = await invoke<{ warning?: string | null }>('assistant_ui_result', {
                id,
                ok,
                result,
              });
              if (active)
                setAttachNotice(
                  delivery?.warning
                    ? t(
                        `助手已收到界面操作结果，但审计记录未完成：${delivery.warning}`,
                        `The assistant received the UI result, but its audit record could not be completed: ${delivery.warning}`,
                      )
                    : '',
                );
            },
          ).catch((e) => {
            if (active) setError(String(e));
          });
          break;
        }
        case 'task_state': {
          const starting = sessionStart.current;
          if (starting?.onSnapshot && starting.ready && agentSession.current === starting.target) {
            starting.onSnapshot(taskSnapshotOf(event.task));
          }
          // turn_done 后迟到的快照仍属于后台 agent，不能带进刚打开的另一个对话。
          if (
            (starting && !starting.ready) ||
            fresh.current ||
            agentSession.current !== session.current
          )
            break;
          setMessages((old) => [
            ...old.filter((item) => item.kind !== 'task'),
            { kind: 'task', task: event.task },
          ]);
          // U04：只有任务快照能把核对横幅清掉（requires_reconciliation=false）；其它事件一律不动。
          setTaskSnapshot(taskSnapshotOf(event.task));
          break;
        }
        case 'usage':
          setUsage(`${event.prompt_tokens || 0} + ${event.completion_tokens || 0} tokens`);
          setSessionUsage({
            turns: event.session_turns || 0,
            tokens: (event.session_prompt_tokens || 0) + (event.session_completion_tokens || 0),
          });
          setUsagePending(false);
          break;
        case 'context':
          setContextUsage({
            tokens: event.estimated_tokens || 0,
            window: event.window_tokens || 0,
            compressed: event.compressed_tools || 0,
            available:
              typeof event.available_input_tokens === 'number'
                ? event.available_input_tokens
                : null,
            outputReserve: event.output_reserve_tokens || 0,
            safety: event.safety_margin_tokens || 0,
            source: event.window_source || null,
          });
          break;
        case 'docs_index_status': {
          const version = app.current.versionRef;
          if (event.scope) {
            const expected = version ? `${version.id}@${version.revision}` : null;
            if (
              expected
                ? event.scope.kind !== 'model' || event.scope.name !== expected
                : event.scope.kind !== 'app'
            )
              break;
          }
          setDocsIndex(event as AgentEvent);
          break;
        }
        case 'turn_done':
          if (!streamed.current && event.content)
            setMessages((old) => [...old, { kind: 'assistant', text: event.content }]);
          setLimitReached(!!event.limit_reached);
          setStepLimit(event.step_limit || 0);
          busy(false);
          grant.current = null;
          setApproval(null);
          break;
        case 'error': {
          const sent = outgoing.current;
          if (
            event.request_id != null &&
            (sessionStart.current || event.request_id !== sent?.requestId)
          )
            break;
          sessionStart.current?.onError?.(
            new Error(event.message || t('助手错误', 'Assistant error')),
          );
          if (sessionStart.current) {
            sendEpoch.current++;
            sessionStart.current = null;
            startupId.current = null;
          }
          busy(false);
          grant.current = null;
          setApproval(null);
          // 助手在开始这一轮之前就拒绝了（会话到上限、上一条还在答、没有 Key）：这条消息没被记下，
          // 撤回刚显示的气泡，把输入和附件放回去，免得用户打的字和附件白白没了（GUI 审查 D-06）。
          // 只有还没被模型接受的轮次能撤；已经被接受的轮次收到同样的文字只是运行错误（GUI-18）。
          if (sent && (event.request_id != null || rejectedBeforeTurn(event.message || ''))) {
            const outcome = turnPreTurnRejected(sent);
            outgoing.current = outcome.turn;
            if (outcome.restore) {
              setMessages(withoutLastUser);
              // 只补空位：等待期间用户新打的字、新附上的文件不能被旧轮次覆盖（GUI-18）。
              setInput((value) => value || sent.typed);
              setAttachments((items) => (items.length ? items : sent.attachments));
            }
          }
          setError(
            event.message === 'cancelled'
              ? t('已停止。', 'Stopped.')
              : errorText(event.message || t('助手错误', 'Assistant error')),
          );
          break;
        }
        case 'exited':
          agentSession.current = null;
          sessionStart.current?.onError?.(
            new Error(t('助手进程已退出', 'The assistant process exited.')),
          );
          if (sessionStart.current) sendEpoch.current++;
          sessionStart.current = null;
          startupId.current = null;
          busy(false);
          grant.current = null;
          setApproval(null);
          // 登记/删除 Key 会主动停掉进程；设置开着时不把它当异常报红。
          setError(
            app.current.assistantSettingsOpen
              ? ''
              : t(
                  '助手进程已退出，下次发送时重新启动。',
                  'The assistant process exited. It will restart on the next message.',
                ),
          );
          break;
      }
    };
    void (async () => {
      try {
        unlisten = await listen<AgentEvent>('assistant://event', handler);
        if (!active) {
          unlisten();
          return;
        }
      } catch (e) {
        if (active) setError(String(e));
      }
    })();
    return () => {
      active = false;
      pendingSend.current++;
      sessionStart.current?.onError?.(
        new Error(t('助手面板已卸载', 'The assistant panel was closed.')),
      );
      sessionStart.current = null;
      unlisten?.();
      grant.current = null;
      if (runningRef.current)
        void invoke('assistant_cancel', { startupId: startupId.current }).catch(() => {});
    };
    // 只在挂载时订阅一次；处理函数里的 t/errorText 读的是最新页面语言。
    // 初始化（含重试）是后面单独的 effect：重试只重读数据，绝不会再订阅一次，也就不会重复回答（GUI-16）。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  // 设置对话框关闭后重新问一次 Key 状态（可能刚登记/删除过）。
  useEffect(() => {
    if (!hasBackend() || settings.backend !== 'builtin') {
      setHasKey(null);
      return;
    }
    let active = true;
    void invoke<boolean>('assistant_has_key', { baseUrl: settings.base_url })
      .then((value) => {
        if (active) setHasKey(value);
      })
      .catch(() => {
        if (active) setHasKey(null);
      });
    return () => {
      active = false;
    };
  }, [settings.backend, settings.base_url, state.assistantSettingsOpen]);
  // 已生成的错误/提示是当时语言的字符串，切换语言后清掉，避免中英混排。
  // initError/historyError/reconcileError 同样是渲染时定死的单语字符串（A-08 同类残留）。
  useEffect(() => {
    setError('');
    setAttachNotice('');
    setInitError('');
    setHistoryError('');
    setReconcileError('');
    setReconcileNotice('');
    setReconfigureNotice('');
  }, [state.language]);
  /**
   * 核心设置单独加载/重试（GUI-16）。原来它和输入历史串行 await，历史一失败就整个助手永久不可用；
   * 现在设置失败只把 ready 留在 false 并给重试，历史失败（下一个 effect）不影响发送。
   * 超时把"永远转圈"变成可见的失败态，重试是从零再来一次，不会碰事件订阅。
   */
  useEffect(() => {
    if (!hasBackend()) return;
    let active = true;
    setInitPhase('loading');
    setInitError('');
    void (async () => {
      try {
        const loaded = await withTimeout(
          invoke<Settings>('assistant_settings', {}),
          SETTINGS_TIMEOUT_MS,
          t('读取助手设置', 'loading assistant settings'),
        );
        if (!active) return;
        setSettings(loaded);
        setReady(true);
        setInitPhase('ready');
      } catch (e) {
        if (!active) return;
        setInitPhase('failed');
        setInitError(errorText(String(e)));
      }
    })();
    return () => {
      active = false;
    };
    // 只在挂载和用户点"重试"时执行；t/errorText 读的是最新页面语言。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [initAttempt]);
  useEffect(() => {
    if (!hasBackend() || initPhase !== 'ready') return;
    setDocsIndex(null);
    if (!settings.retrieval.enabled || settings.retrieval.mode !== 'managed') return;
    let active = true;
    void invoke('assistant_xerj_node', { action: 'start' }).catch((error) => {
      if (active)
        setDocsIndex({ type: 'docs_index_status', state: 'not_connected', detail: String(error) });
    });
    return () => {
      active = false;
    };
  }, [initPhase, settings.retrieval, state.versionRef?.id, state.versionRef?.revision]);
  /**
   * 输入历史是辅助数据（↑/↓ 记忆）：失败只给一条可重试的提示，不挡 ready、不占错误通道，
   * 更不能让助手对话框因此禁用到重启应用（GUI-16）。单独超时，避免 colm-cli 子进程卡住初始化。
   */
  useEffect(() => {
    if (!hasBackend()) return;
    let active = true;
    setHistoryError('');
    void (async () => {
      try {
        const inputs = await withTimeout(
          invoke<string[]>('assistant_input_history', {}),
          HISTORY_TIMEOUT_MS,
          t('读取输入历史', 'loading input history'),
        );
        if (!active) return;
        history.current = inputs;
      } catch (e) {
        if (active) setHistoryError(errorText(String(e)));
      }
    })();
    return () => {
      active = false;
    };
    // 与核心设置分开重试；新增 attempt 只重读历史，不重新订阅事件。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [historyAttempt]);
  async function reconfigureAssistant() {
    if (runningRef.current)
      throw new Error(t('请先停止当前回答。', 'Stop the current response first.'));
    const page = app.current;
    const startup = newRequestId();
    startupId.current = startup;
    setReconfigureNotice('');
    await invoke('assistant_start', {
      startupId: startup,
      projectRoot: page.root,
      kernelDir: guideState().kernelDir,
      resume: fresh.current ? null : session.current,
      caseDir: page.selectedCase?.entry.dir || null,
      modelRevision: page.versionRef,
    });
    if (startupId.current !== startup)
      throw new Error(t('助手启动已被取代。', 'Assistant startup was replaced.'));
  }
  async function save(next: Settings) {
    if (!ready)
      throw new Error(
        t(
          '请先成功读取助手设置再保存。',
          'Load the assistant settings successfully before saving.',
        ),
      );
    if (runningRef.current)
      throw new Error(
        t('请先停止当前回答再修改设置。', 'Stop the current response before changing settings.'),
      );
    await invoke('assistant_save_settings', { settings: next });
    // agent 进程还在时立刻重发 configure：检索/模型/预算改动不该等下一次发送才生效，
    // 否则保存后马上点“更新文档索引”用的还是旧配置（GUI 审查 A-03）。进程没起时下次发送会配置。
    if (ready) {
      try {
        await reconfigureAssistant();
      } catch (error) {
        // 设置已经落盘，不把保存报错；但要明确告诉用户"重配失败、何时生效"（F-A-07）。
        // 后端错误自己可能带句号，先去掉再拼，避免真实界面出现"。。"。
        const reason = String(error).replace(/[。.]+$/, '');
        setReconfigureNotice(
          t(
            `设置已保存，但助手重配失败：${reason}。下一次发送会自动重试。`,
            `Settings saved, but reconfiguring the assistant failed: ${reason}. The next message will retry.`,
          ),
        );
      }
    }
    setSettings(next);
    setModel('');
    // 换后端或换端点/模型/协议后，旧的 API 上下文估算不再属于当前发送目标：清掉，别当成新配置的占用。
    if (
      next.backend !== 'builtin' ||
      next.backend !== settings.backend ||
      next.base_url !== settings.base_url ||
      next.model !== settings.model ||
      next.api_format !== settings.api_format ||
      next.context_window !== settings.context_window
    )
      setContextUsage(null);
  }
  /**
   * U02：把历史范围选择写回已保存设置（只改 history.scope）。
   * 用 settingsRef 的已保存设置做基底，绝不带上设置对话框里的未保存草稿；设置对话框开着时选择器禁用。
   */
  async function changeHistoryScope(scope: HistoryScope) {
    if (scopeBusy || runningRef.current || app.current.assistantSettingsOpen) return;
    const base = settingsRef.current;
    const next = withHistoryScope(base, scope);
    if (historySettingsOf(next).scope === historySettingsOf(base).scope) return;
    setScopeBusy(true);
    setError('');
    try {
      await invoke('assistant_save_settings', { settings: next });
      setSettings(next);
    } catch (e) {
      // 保存失败保持原来的范围：界面不能显示一个并没有落盘的选择。
      setError(errorText(String(e)));
    } finally {
      setScopeBusy(false);
    }
  }
  /** U03：打开本地文件（证据卡/路径字段）。后端 open_path 只接受本地路径，前端也不拼 URL。 */
  async function openEvidencePath(path: string) {
    try {
      await invoke('open_path', { path });
    } catch (e) {
      setError(errorText(String(e)));
    }
  }
  /** U03：打开 http/https 链接（PR / 证据 URL）；其它协议不发出。 */
  async function openEvidenceUrl(url: string) {
    try {
      if (!/^https?:\/\//i.test(url.trim()))
        throw new Error(t('只能打开 http/https 链接', 'Only http/https links can be opened'));
      await invoke('assistant_open_url', { url: url.trim() });
    } catch (e) {
      setError(errorText(String(e)));
    }
  }
  /** Resume without sending a model message; only the target ready + snapshot completes the handshake. */
  async function resumeReviewSession(target: string) {
    const id = newRequestId();
    startupId.current = id;
    let fail: (error: Error) => void = () => {};
    const cancelled = new Promise<never>((_resolve, reject) => {
      fail = reject;
    });
    const snapshot = new Promise<AgentTaskSnapshot | null>((resolve) => {
      sessionStart.current = {
        id,
        target,
        skipConfigure: true,
        onSnapshot: resolve,
        onError: (error) => fail(error),
      };
    });
    const starting = sessionStart.current;
    const page = app.current;
    try {
      const [, task] = await withTimeout(
        Promise.race([
          cancelled,
          Promise.all([
            invoke('assistant_start', {
              startupId: id,
              projectRoot: page.root,
              kernelDir: guideState().kernelDir,
              resume: target,
              caseDir: page.selectedCase?.entry.dir || null,
              modelRevision: page.versionRef,
            }),
            snapshot,
          ]),
        ]),
        15000,
        t('恢复待核对会话', 'restoring the conversation for review'),
      );
      return task;
    } finally {
      fail(new Error(t('会话恢复已结束', 'Session restore ended.')));
      if (sessionStart.current === starting) sessionStart.current = null;
    }
  }
  /**
   * U04：把当前横幅里的旧动作 id 提交核对。只提交渲染时捕获的 ids，不把之后新任务的动作标掉；
   * 成功后不本地清横幅，等后端发来 requires_reconciliation=false 的 task_state。
   */
  async function reconcileEffects(ids: string[]) {
    if (reconciling || runningRef.current || sessionStart.current) return;
    const target = session.current;
    if (!target) return;
    const request = conversationRequest.current;
    const epoch = ++sendEpoch.current;
    reviewEpoch.current = epoch;
    busy(true);
    setReconciling(true);
    setReconcileError('');
    setReconcileNotice('');
    try {
      if (agentSession.current !== target) {
        const task = await resumeReviewSession(target);
        if (
          request !== conversationRequest.current ||
          epoch !== sendEpoch.current ||
          session.current !== target
        )
          return;
        const latest = pendingReconciliation(task);
        const shown = pendingReconciliation(taskSnapshot);
        if (
          !latest.required ||
          latest.ids.length !== ids.length ||
          latest.ids.some((id) => !ids.includes(id)) ||
          JSON.stringify(latest.actions) !== JSON.stringify(shown.actions)
        ) {
          throw new Error(
            t(
              '待核对动作已更新，请检查当前清单后重新核对。',
              'Actions awaiting review changed. Check the current list and review again.',
            ),
          );
        }
      }
      if (agentSession.current !== target)
        throw new Error(
          t('会话已变化，请重试核对。', 'The conversation changed. Please retry the review.'),
        );
      const note = reconcileNote.trim();
      await invoke('assistant_reconcile_effects', { ids, note: note ? note : null });
      if (request !== conversationRequest.current || reviewEpoch.current !== epoch) return;
      setReconcileNotice(
        t(
          '已提交核对；等后端确认后横幅会随新的任务快照消失。',
          'Review submitted; the banner clears when the backend sends an updated task snapshot.',
        ),
      );
    } catch (e) {
      // 失败保留横幅：结果仍然未知，界面不能假装核对过。
      if (request === conversationRequest.current && reviewEpoch.current === epoch)
        setReconcileError(errorText(String(e)));
    } finally {
      if (reviewEpoch.current === epoch) {
        reviewEpoch.current = null;
        if (request === conversationRequest.current) setReconciling(false);
        if (epoch === sendEpoch.current) busy(false);
      }
    }
  }
  async function attachDocument() {
    if (deletingSessionRef.current || runningRef.current || !ready) return;
    // 记下这次读取属于哪个对话/草稿：读取期间可以切换对话，完成后必须核对身份（GUI-17）。
    const request = conversationRequest.current;
    try {
      setAttaching(true);
      setAttachNotice('');
      // 选文件和读文件都在后端：前端不能拿一个任意路径去读（例如存 Key 的 JSON）再发给模型。
      const picked = await invokeJson<DocumentAttachment | null>('assistant_pick_document');
      // 用户取消选文件：什么都不改，读取中状态由 finally 复位。
      if (!picked) return;
      if (request !== conversationRequest.current) {
        // 结果不属于当前对话：丢掉，并明确告诉用户为什么文件没出现，而不是悄悄挂到新对话上。
        setAttachNotice(
          t(
            '读取完成前对话已切换，这个文件没有加入当前对话；需要时请重新附加。',
            'The conversation changed before the file finished reading, so it was not attached to the current conversation; attach it again if you need it.',
          ),
        );
        return;
      }
      if (!picked.text.trim())
        throw new Error(t('这个文件没有可读文字。', 'This file has no readable text.'));
      // 用 ref 读最新附件：连续读取时旧渲染闭包里的 attachments 可能还没有上一个文件。
      const used = attachmentsRef.current.reduce((total, item) => total + item.text.length, 0);
      const room = ATTACHMENT_CHARS_LIMIT - used;
      if (room <= 0)
        throw new Error(
          t(
            '这条消息的附件文字已经到上限；先发送，或删掉一个附件。',
            'The attachments for this message are at their limit; send first or remove one.',
          ),
        );
      const cut = picked.text.length > room;
      setAttachments((old) => [
        ...old,
        {
          ...picked,
          text: cut ? picked.text.slice(0, room) : picked.text,
          truncated: picked.truncated || cut,
        },
      ]);
    } catch (e) {
      // 对话已经切换时，这次读取的失败也不属于当前对话，不占用当前对话的错误提示。
      if (request === conversationRequest.current) setError(attachmentErrorText(String(e)));
    } finally {
      setAttaching(false);
    }
  }
  /** A3：生成本轮请求 id；测试通过抽出的 send/beginSendTurn 上下文注入稳定的实现。 */
  function newRequestId() {
    return `turn-${++requestSeq.current}-${Math.random().toString(36).slice(2, 8)}`;
  }
  /** 开始一轮发送：快照这一轮要发出的草稿，并分配轮次号与请求 id（GUI-18 / A3）。 */
  function beginSendTurn(
    typed: string,
    prompt: string,
    requestId: string,
    files: DocumentAttachment[],
  ) {
    const record = newTurn(++turnSeq.current, typed, prompt, files, requestId);
    outgoing.current = record;
    return record;
  }
  /**
   * 收尾一轮发送：IPC 确认送达、或发送本身失败。
   * 用轮次号核对身份 —— 拒绝事件先到时用户可能已经开始了新一轮，旧轮次的确认不能清掉新草稿（GUI-18）。
   */
  function settleSendTurn(id: number, delivered: boolean, failure?: unknown) {
    const sent = outgoing.current;
    if (!sent || sent.id !== id) return;
    if (delivered) {
      const settled = turnDelivered(sent);
      outgoing.current = settled;
      // 轮次前拒绝的事件已经先到：气泡撤了、草稿恢复了；这里再清一次就会把用户的内容又抹掉。
      if (!clearsDraftAfterAck(settled)) return;
      // “继续”只发送预设指令，不消费输入框、附件或输入历史。
      if (!settled.typed && !settled.attachments.length) return;
      // 只清还等于这次发出的内容：等待期间用户新打的字保留（GUI-18）。
      setInput((value) => (value.trim() === settled.typed ? '' : value));
      setAttachments([]);
      const entry = settled.typed || settled.prompt;
      if (entry && history.current.at(-1) !== entry)
        history.current = [...history.current, entry].slice(-100);
      historyIndex.current = null;
      historyDraft.current = '';
      return;
    }
    // 拒绝事件已经撤过气泡、恢复过草稿：不再重复处理，也别用更笼统的 IPC 错误覆盖它。
    if (sent.phase === 'rejected') return;
    outgoing.current = turnFailed(sent);
    setMessages(withoutLastUser);
    setError(errorText(String(failure)));
  }
  async function send(next?: string) {
    const typed = next === undefined ? input.trim() : '';
    const files = next === undefined ? attachments : [];
    const fallback = files.length
      ? t(
          '请阅读这些附件并总结要点。',
          'Please read the attached documents and summarize the key points.',
        )
      : '';
    const prompt = next?.trim() ?? (typed || fallback);
    // 附件还在读：先等它读完，否则这条消息不带附件就发出去了，读完的附件又挂到下一条上（GUI 审查 D-07）。
    if (!prompt || deletingSessionRef.current || runningRef.current || !ready || attaching) return;
    const documentText = files
      .map((attachment) => {
        const name = attachment.name.replaceAll('"', '');
        const pages = attachment.pages ? ` pages="${attachment.pages}"` : '';
        const truncated = attachment.truncated ? ' truncated="true"' : '';
        // 正文里的 `</document>` 会提前闭合标签，让文档内容冒充成用户的话；转义掉。
        const body = attachment.text.replace(/<\/document/gi, '<\\/document');
        return `<document name="${name}"${pages}${truncated}>\n${body}\n</document>`;
      })
      .join('\n\n');
    const text = documentText ? `${documentText}\n\n${prompt}` : prompt;
    const current = settingsRef.current;
    const target = egressTarget(current);
    if (current.egress_acknowledged !== target) {
      setConsent(target);
      return;
    }
    busy(true);
    const epoch = ++sendEpoch.current;
    const newSession = fresh.current;
    const targetSession = newSession ? null : session.current;
    const id = newRequestId();
    startupId.current = id;
    const started = new Promise<void>((resolve, reject) => {
      sessionStart.current = {
        id,
        target: targetSession,
        skipConfigure: newSession || !!targetSession,
        onReady: resolve,
        onError: reject,
      };
    });
    setError('');
    setLimitReached(false);
    let sent: PendingTurn<DocumentAttachment> | null = null;
    try {
      const page = app.current;
      const identity = currentApprovalSnapshot();
      await withTimeout(
        Promise.all([
          started,
          (async () => {
            await invoke('assistant_start', {
              startupId: id,
              projectRoot: page.root,
              kernelDir: guideState().kernelDir,
              resume: targetSession,
              caseDir: page.selectedCase?.entry.dir || null,
              modelRevision: page.versionRef,
            });
            if (epoch !== sendEpoch.current) return;
            if (newSession) await invoke('assistant_new_session', { startupId: id });
          })(),
        ]),
        15000,
        t('启动助手', 'starting the assistant'),
      );
      if (epoch !== sendEpoch.current) return;
      sessionStart.current = null;
      if (identity !== currentApprovalSnapshot())
        throw new Error(
          t(
            '启动期间页面或算例发生变化，请在当前页面重新发送。',
            'The page or case changed while starting. Send again from the current page.',
          ),
        );
      streamed.current = false;
      const shown = files.length
        ? `${prompt}\n\n${t('附件：', 'Attachments: ')}${files.map((item) => item.name).join('、')}`
        : prompt;
      setMessages((old) => [...old, { kind: 'user', text: shown }]);
      // A3：先把本轮请求 id 记进 pending 状态，再随 assistant_send 交给后端。
      const requestId = newRequestId();
      sent = beginSendTurn(typed, prompt, requestId, files);
      // U02：每条消息都带上当前历史范围（保留 guideState 的页面上下文）；范围改动会先落盘到设置。
      await invoke('assistant_send', {
        text,
        context: JSON.stringify({
          ...guideState(),
          history_scope: historySettingsOf(current).scope,
        }),
        requestId,
      });
      settleSendTurn(sent.id, true);
    } catch (e) {
      if (epoch !== sendEpoch.current) return;
      sessionStart.current = null;
      startupId.current = null;
      busy(false);
      // 发送本身失败（例如后端拒绝）：刚显示的气泡撤回；草稿的去留由轮次状态决定（GUI-18）。
      if (sent) settleSendTurn(sent.id, false, e);
      else setError(errorText(String(e)));
    }
  }
  async function decide(approve: boolean, remember = false) {
    if (!approval?.id || deciding) return;
    setDeciding(true);
    const activeGrant = grant.current;
    try {
      // The backend may emit ui_request before the invoke promise resolves.
      if (activeGrant?.toolId === approval.id) activeGrant.approved = approve;
      const delivery = await invoke<{ warning?: string | null }>('assistant_approve', {
        id: approval.id,
        approve,
        note: approve ? null : t('用户拒绝', 'User declined'),
        remember,
      });
      setApproval((current) => (current === approval ? null : current));
      if (delivery?.warning)
        setAttachNotice(
          t(
            `助手已收到审批决定，但记录失败：${delivery.warning}`,
            `Approval delivered, but recording failed: ${delivery.warning}`,
          ),
        );
    } catch (e) {
      if (activeGrant?.toolId === approval.id) activeGrant.approved = false;
      setError(String(e));
    } finally {
      setDeciding(false);
    }
  }
  /**
   * 用户滚动后更新"是否跟随底部"：滚动位置只能在有 DOM 时读取，判定交给 scroll.ts 的纯函数。
   */
  function trackScroll() {
    const element = log.current;
    if (!element) return;
    const next = followAfterScroll(
      { stick: stick.current, unread },
      {
        scrollTop: element.scrollTop,
        scrollHeight: element.scrollHeight,
        clientHeight: element.clientHeight,
      },
    );
    stick.current = next.stick;
    setUnread(next.unread);
  }
  /** "有新内容"按钮：回到底部并恢复跟随。 */
  function scrollToLatest() {
    const next = followAfterJump();
    stick.current = next.stick;
    setUnread(next.unread);
    log.current?.scrollTo({ top: log.current.scrollHeight });
  }
  /** 切换会话后重新从底部开始跟随；上一个会话的未读提示不能带过来。 */
  function resetFollow() {
    const next = followAfterJump();
    stick.current = next.stick;
    setUnread(next.unread);
  }
  /**
   * 关闭设置对话框（也用于"新对话/会话历史"先收起设置）：有未保存草稿时先确认放弃（U-07）。
   * 返回是否真的关闭了 —— 用户选择继续编辑时，调用方应中止后续切换。
   */
  async function recoverSettings() {
    if (running || resettingSettings || initPhase !== 'failed') return;
    const reset = await askConfirm(
      t(
        '备份损坏的助手设置文件，再恢复默认设置？API Key 会保留。',
        'Back up the damaged assistant settings and restore defaults? API keys will be kept.',
      ),
      { confirmLabel: t('备份并重置', 'Back up and reset'), danger: true },
    );
    if (!reset) return;
    setResettingSettings(true);
    try {
      const backup = await withTimeout(
        invoke<string>('assistant_reset_settings', {}),
        SETTINGS_TIMEOUT_MS,
        t('恢复助手设置', 'recovering assistant settings'),
      );
      setAttachNotice(t(`原设置已备份：${backup}`, `Original settings backed up: ${backup}`));
      setSettingsDirty(false);
      update({ assistantSettingsOpen: true });
      setInitAttempt((value) => value + 1);
    } catch (error) {
      setInitError(errorText(String(error)));
    } finally {
      setResettingSettings(false);
    }
  }

  // 关窗（不是关面板）时也要确认：未保存的助手设置草稿只活在面板里，直接关应用会丢（GUI 审查 A-07）。
  useCloseGuard(() =>
    settingsDirty
      ? t(
          '助手设置还有未保存的修改，关闭应用会丢失。',
          'The assistant settings have unsaved changes that will be lost if the application closes.',
        )
      : null,
  );

  async function closeSettings() {
    if (!state.assistantSettingsOpen) return true;
    if (settingsDirty) {
      const discard = await askConfirm(
        t(
          '助手设置还有未保存的修改，放弃这些修改并关闭？',
          'The assistant settings have unsaved changes. Discard them and close?',
        ),
        {
          confirmLabel: t('放弃修改', 'Discard'),
          cancelLabel: t('继续编辑', 'Keep editing'),
          danger: true,
        },
      );
      if (!discard) return false;
    }
    setSettingsDirty(false);
    update({ assistantSettingsOpen: false });
    return true;
  }
  async function confirmConversationChange() {
    if (attaching) return false;
    const draft = inputRef.current;
    const files = attachmentsRef.current;
    if (!draft.trim() && !files.length) return true;
    const discard = await askConfirm(
      t(
        '当前对话还有未发送的文字或附件。放弃这些草稿并切换对话？',
        'This conversation has unsent text or attachments. Discard this draft and switch conversations?',
      ),
      {
        confirmLabel: t('放弃草稿并切换', 'Discard and switch'),
        cancelLabel: t('继续编辑', 'Keep editing'),
        danger: true,
      },
    );
    return discard && draft === inputRef.current && files === attachmentsRef.current;
  }
  async function deleteSession(item: Session) {
    if (deletingSessionRef.current || runningRef.current || attaching) return;
    deletingSessionRef.current = true;
    setDeletingSession(true);
    try {
      const request = conversationRequest.current;
      const selected = session.current;
      const draft = inputRef.current;
      const files = attachmentsRef.current;
      const ok = await askConfirm(
        t(
          `删除会话"${item.title}"？对话记录会一起删掉，不能恢复。`,
          `Delete the conversation "${item.title}"? Its messages are deleted too and cannot be restored.`,
        ),
        { confirmLabel: t('删除', 'Delete'), danger: true },
      );
      if (!ok) return;
      if (selected === item.id && !(await confirmConversationChange())) return;
      if (
        runningRef.current ||
        request !== conversationRequest.current ||
        selected !== session.current ||
        (selected === item.id && (draft !== inputRef.current || files !== attachmentsRef.current))
      )
        return;
      await invoke('assistant_delete_session', { id: item.id });
      setSessions((old) => old?.filter((value) => value.id !== item.id) || null);
      if (request === conversationRequest.current && session.current === item.id) {
        conversationRequest.current++;
        startupId.current = null;
        session.current = null;
        fresh.current = true;
        clearTaskReview();
        if (draft === inputRef.current && files === attachmentsRef.current) {
          setInput('');
          setAttachments([]);
          historyIndex.current = null;
        }
        setMessages([]);
        setAttachNotice('');
        setUsage('');
        setContextUsage(null);
        setLimitReached(false);
        setStepLimit(0);
        setSessionUsage({ turns: 0, tokens: 0 });
        setUsagePending(false);
        resetFollow();
      } else if (request === conversationRequest.current) {
        // Invalidate a transcript read started before its session was deleted.
        conversationRequest.current++;
      }
      const inputs = await invoke<string[]>('assistant_input_history').catch(() => null);
      if (inputs) history.current = inputs;
    } finally {
      deletingSessionRef.current = false;
      setDeletingSession(false);
    }
  }
  /** 打开一个历史会话；请求带对话代次，迟到的 transcript 不写进当前会话（沿用 GUI-17 的代次约定）。 */
  async function openSession(item: Session) {
    if (
      deletingSessionRef.current ||
      attaching ||
      runningRef.current ||
      item.id === session.current
    )
      return;
    const request = ++conversationRequest.current;
    const draft = inputRef.current;
    const files = attachmentsRef.current;
    if (!(await confirmConversationChange()) || request !== conversationRequest.current) return;
    sessionStart.current?.onError?.(new Error(t('会话已切换', 'The conversation changed.')));
    const transcript = await invokeJson<Message[]>('assistant_transcript', { id: item.id });
    if (
      deletingSessionRef.current ||
      runningRef.current ||
      request !== conversationRequest.current ||
      draft !== inputRef.current ||
      files !== attachmentsRef.current
    )
      return;
    setInput('');
    setAttachments([]);
    historyIndex.current = null;
    session.current = item.id;
    fresh.current = false;
    clearTaskReview();
    setMessages(transcript);
    const task = [...transcript].reverse().find((item) => item.kind === 'task');
    setTaskSnapshot(taskSnapshotOf(task?.task));
    setContextUsage(null);
    setLimitReached(false);
    setStepLimit(0);
    setSessions(null);
    setAttachNotice('');
    // 用量是会话自己的：先清空并标"待加载"，下一次 usage 事件到达后再显示（U-07）。
    setUsage('');
    setSessionUsage({ turns: 0, tokens: 0 });
    setUsagePending(true);
    resetFollow();
  }
  const view = guideState();
  const builtin = settings.backend === 'builtin';
  const selectedModel = builtin ? settings.model : settings.external[settings.backend]?.model || '';
  const effort = builtin ? thinkValue(settings) : settings.external[settings.backend]?.effort || '';
  // U02：输入框上方显示当前后端/模型/冻结 revision 与历史范围（旧设置缺 history 时按 auto）。
  const historySettings = historySettingsOf(settings);
  const historyContext = historyContextLabel(
    settings,
    state.version,
    state.versionRef,
    state.language,
  );
  // U04：横幅只由最新任务快照的 requires_reconciliation 决定。
  const review = pendingReconciliation(taskSnapshot);
  const efforts = builtin
    ? apiEfforts(providerId(settings), settings.model)
    : ['', 'low', 'medium', 'high', 'xhigh', 'max'];
  const contextWarning =
    builtin &&
    !!contextUsage &&
    contextUsage.window > 0 &&
    contextUsage.tokens >= contextUsage.window * CONTEXT_WARN_RATIO;
  const sessionWarning =
    settings.session_token_limit > 0 &&
    sessionUsage.tokens >= settings.session_token_limit * CONTEXT_WARN_RATIO;
  const continuePrompt = t('继续未完成的工作。', 'Continue the unfinished work.');
  /**
   * U03：历史工具的 tool 消息显示“短答案 + 可展开证据卡”；失败/非 JSON/非历史工具
   * 保持原来的原始 JSON 显示（不半解析、不补造字段）。
   */
  function renderToolMessage(item: Message, index: number) {
    const evidence =
      item.ok && item.result != null
        ? historyEvidence(item.name, item.result, state.language)
        : null;
    const status =
      item.result == null
        ? item.text || t('未完成', 'Incomplete')
        : item.ok
          ? t('完成', 'Completed')
          : t('失败', 'Failed');
    // 证据卡默认收起：先显示一行短答案，点开才看结构化证据与原始 JSON。
    return (
      <details key={index} className="rounded border p-2">
        <summary>
          {item.name} · {evidence ? evidence.summary : status}
        </summary>
        {evidence ? (
          <>
            <EvidenceCardView
              evidence={evidence}
              t={t}
              onOpenPath={(path) => void openEvidencePath(path)}
              onOpenUrl={(url) => void openEvidenceUrl(url)}
            />
            <details>
              <summary className="text-xs text-muted-foreground">
                {t('原始 JSON', 'Raw JSON')}
              </summary>
              <pre className="whitespace-pre-wrap break-all text-xs">{item.result}</pre>
            </details>
          </>
        ) : (
          <>
            <pre className="whitespace-pre-wrap break-all text-xs">{item.arguments}</pre>
            {item.result != null && (
              <pre className="whitespace-pre-wrap break-all text-xs">{item.result}</pre>
            )}
          </>
        )}
      </details>
    );
  }
  const feed = (
    <div className="assistant-feed flex flex-col gap-3">
      <header className="flex items-center justify-between">
        <strong>{t('AI 助手', 'AI assistant')}</strong>
        <Button
          variant="ghost"
          disabled={!ready}
          onClick={() => {
            if (!ready) return;
            if (state.assistantSettingsOpen) void closeSettings();
            else {
              setSettingsDirty(false);
              update({ assistantSettingsOpen: true });
            }
          }}
        >
          {t('设置', 'Settings')}
        </Button>
      </header>
      <div className="flex flex-wrap gap-2">
        <Button
          disabled={running}
          onClick={() => {
            void (async () => {
              // 设置面板开着时它占住了对话区，点了看不出变化（2026-10-22 用户反馈"无反应"）：先收起设置；
              // 有未保存草稿时先确认，用户选择继续编辑就不切换（U-07）。
              if (!(await closeSettings())) return;
              if (!(await confirmConversationChange())) return;
              conversationRequest.current++;
              startupId.current = null;
              session.current = null;
              fresh.current = true;
              clearTaskReview();
              grant.current = null;
              setMessages([]);
              setApproval(null);
              setInput('');
              setAttachments([]);
              setUsage('');
              setSessionUsage({ turns: 0, tokens: 0 });
              setUsagePending(false);
              setContextUsage(null);
              setLimitReached(false);
              setStepLimit(0);
              setError('');
              setAttachNotice('');
              historyIndex.current = null;
              resetFollow();
            })();
          }}
        >
          {t('新对话', 'New conversation')}
        </Button>
        <Button
          disabled={!ready || running}
          onClick={() => {
            void (async () => {
              if (!(await closeSettings())) return;
              await perform(async () =>
                setSessions(
                  sessions && !state.assistantSettingsOpen
                    ? null
                    : await invokeJson<Session[]>('assistant_sessions', {}),
                ),
              );
            })();
          }}
        >
          {t('会话历史', 'Conversation history')}
        </Button>
      </div>
      {!hasBackend() && (
        <Notice>
          {t(
            '普通浏览器没有原生助手后端，无法发送、读取会话或登记 Key。请在桌面应用中使用。',
            'This browser has no native assistant backend. Use the desktop app to send messages, read conversations or register a key.',
          )}
        </Notice>
      )}
      {hasBackend() && initPhase === 'loading' && !ready && (
        <p className="text-xs text-muted-foreground" role="status">
          {t('正在读取助手设置…', 'Reading assistant settings…')}
        </p>
      )}
      {/* 设置读不出来时给出明确的重试入口，而不是让发送/附件按钮一直灰着（GUI-16）。 */}
      {hasBackend() && initPhase === 'failed' && (
        <Notice tone="error">
          <p>
            {t('助手设置没有读出来：', 'Could not read the assistant settings: ')}
            {initError}
          </p>
          <Button disabled={running} onClick={() => setInitAttempt((value) => value + 1)}>
            {t('重试读取设置', 'Retry loading settings')}
          </Button>
          <Button disabled={running || resettingSettings} onClick={() => void recoverSettings()}>
            {t('备份损坏文件并重置设置', 'Back up damaged file and reset settings')}
          </Button>
        </Notice>
      )}
      {/* 输入历史只是 ↑/↓ 记忆：读不到也照样能发送，只给一个可重试的警告（GUI-16）。 */}
      {historyError && (
        <Notice tone="warning">
          <p>
            {t(
              '读取输入历史失败，↑/↓ 暂时没有历史记录。',
              'Could not read the input history; ↑/↓ have no earlier inputs for now.',
            )}{' '}
            {historyError}
          </p>
          <Button disabled={running} onClick={() => setHistoryAttempt((value) => value + 1)}>
            {t('重试读取输入历史', 'Retry reading input history')}
          </Button>
        </Notice>
      )}
      {sessions && !state.assistantSettingsOpen && (
        <section
          ref={subpanel}
          aria-label={t('会话历史', 'Conversation history')}
          className="assistant-subpanel max-h-60 overflow-auto"
        >
          {sessions.length === 0 && <p>{t('没有历史会话。', 'No saved conversations.')}</p>}
          {sessions.map((item) => (
            <div key={item.id} className="flex gap-2">
              <Button
                disabled={running || deletingSession}
                onClick={() => void perform(() => openSession(item))}
              >
                {item.title} · {item.turns} {t('问', 'turns')}
              </Button>
              <Button
                disabled={running || deletingSession || attaching}
                variant="ghost"
                onClick={() => void perform(() => deleteSession(item))}
              >
                {t('删除', 'Delete')}
              </Button>
            </div>
          ))}
        </section>
      )}
      {state.assistantSettingsOpen && ready && (
        <section ref={subpanel} className="assistant-subpanel max-h-[55vh] overflow-auto">
          <AssistantSettings
            settings={settings}
            onSave={save}
            onReconnect={reconfigureAssistant}
            disabled={running}
            onDirtyChange={setSettingsDirty}
            docsIndex={docsIndex}
          />
        </section>
      )}
      <p className="text-xs text-muted-foreground">
        {t('上下文：', 'Context: ')}
        {view.title} · {state.versionRef?.id}@{state.versionRef?.revision} ·{' '}
        {model || selectedModel || t('默认模型', 'Default model')}
      </p>
      {settings.retrieval.enabled && (
        <p className="text-xs text-muted-foreground" role="status">
          {t('文档检索：', 'Document search: ')}
          {docsIndex
            ? retrievalStateText(docsIndex.state || 'unknown', state.language)
            : t(
                '助手连接时准备当前版本索引',
                'Preparing the current version index when the assistant connects',
              )}
        </p>
      )}
      {/* U04：未知副作用核对横幅在对话区顶部；只有 task_state 能把它去掉。 */}
      {review.required && (
        <TaskReviewBanner
          review={review}
          note={reconcileNote}
          onNoteChange={setReconcileNote}
          reconciling={reconciling}
          notice={reconcileNotice}
          error={reconcileError}
          onReconcile={(ids) => void reconcileEffects(ids)}
          onOpenPath={(path) => void openEvidencePath(path)}
          language={state.language}
          t={t}
        />
      )}
      <div className="relative flex min-h-32 flex-1 flex-col">
        <div
          ref={log}
          role="log"
          aria-label={t('助手对话', 'Assistant conversation')}
          className="min-h-0 flex-1 space-y-3 overflow-auto"
          onScroll={trackScroll}
        >
          {messages.length === 0 && (
            <section className="space-y-2">
              {hasBackend() && settings.backend === 'builtin' && hasKey === false && (
                <Notice>
                  <p>
                    {t(
                      '这个服务还没有登记 API Key；登记后才能发送，联网搜索也需要 DeepSeek Key。',
                      'No API key is registered for this service yet; register one before sending. Web search also needs a DeepSeek key.',
                    )}
                  </p>
                  <Button
                    onClick={() => {
                      setSettingsDirty(false);
                      update({ assistantSettingsOpen: true });
                    }}
                  >
                    {t('去设置登记 Key', 'Register a key in Settings')}
                  </Button>
                </Notice>
              )}
              <p>
                {t(
                  '有四个内置站点示例，要不要试试？',
                  'Try one of our four bundled site examples.',
                )}
              </p>
              <div className="grid grid-cols-2 gap-2">
                {EXAMPLE_STARTERS.map((example) => (
                  <Button
                    key={example.id}
                    title={state.language === 'en' ? example.en : example.zh}
                    className="min-w-0 text-xs"
                    disabled={running}
                    onClick={() => {
                      const prompt = examplePrompt(example.id, state.language);
                      setInput((value) => (value.trim() ? `${value}\n${prompt}` : prompt));
                      historyIndex.current = null;
                    }}
                  >
                    {example.id}
                  </Button>
                ))}
              </div>
              <Button disabled={running} onClick={() => navigate('new-case')}>
                {t('查看四个示例', 'Browse the four examples')}
              </Button>
              <p className="text-sm text-muted-foreground">
                {t('点示例只填写问题，发送前可修改。', 'Examples draft an editable question.')}
              </p>
            </section>
          )}
          {messages.map((item, index) =>
            item.kind === 'tool' ? (
              renderToolMessage(item, index)
            ) : item.kind === 'reasoning' ? (
              <details key={index}>
                <summary>{t('思考过程', 'Reasoning')}</summary>
                <p className="whitespace-pre-wrap text-sm">{item.text}</p>
              </details>
            ) : item.kind === 'task' ? (
              <p key={index} className="text-xs">
                {String(item.task?.goal || '')} ·{' '}
                {String(item.task?.phase || item.task?.state || '')}
              </p>
            ) : (
              <article
                key={index}
                className={`break-words rounded p-2 ${item.kind === 'user' ? 'whitespace-pre-wrap bg-muted' : ''}`}
              >
                <span className="text-xs text-muted-foreground">
                  {item.kind === 'user' ? t('你', 'You') : t('助手', 'Assistant')}
                </span>
                {/* 用户消息里可能有附件的 <document> 原文，永远按纯文本显示；Markdown 只用于助手回复。 */}
                <div>
                  {item.kind === 'assistant' ? (
                    <Markdown
                      text={item.text || ''}
                      t={t}
                      onOpenUrl={(url) => void openEvidenceUrl(url)}
                    />
                  ) : (
                    item.text
                  )}
                </div>
              </article>
            ),
          )}
        </div>
        {/* 暂停跟随时把"有新内容"放在对话区底部，不抢走键盘焦点、也不重新排对话。 */}
        {unread && (
          <Button
            variant="primary"
            style={{
              position: 'absolute',
              bottom: 8,
              left: '50%',
              transform: 'translateX(-50%)',
            }}
            onClick={scrollToLatest}
          >
            {t('有新内容，回到底部', 'New content — jump to the latest')}
          </Button>
        )}
      </div>
      {approval && (
        <section
          ref={approvalCard}
          aria-label={t('工具审批', 'Tool approval')}
          role="alert"
          aria-live="assertive"
          className="space-y-2 rounded border p-3"
        >
          <strong>{t('需要你的批准', 'Your approval is required')}</strong>
          {/* 摘要写的是这次具体要做什么（后端用中文写）；英文界面也照样给出，只看工具名等于盲批。 */}
          {state.language === 'en' && <p>{`${approval.name || 'tool'} requires your approval`}</p>}
          {approval.summary && <p>{approval.summary}</p>}
          <pre className="max-h-40 overflow-auto whitespace-pre-wrap text-xs">
            {approval.arguments}
          </pre>
          <div className="flex flex-wrap gap-2">
            <Button disabled={deciding} onClick={() => void decide(false)}>
              {t('拒绝', 'Decline')}
            </Button>
            {/* 不自动聚焦"批准"：审批卡在用户打字时弹出，一个回车就会批准（DeepSeek 改动复查）。
                卡片本身是 role="alert"，读屏软件照样会播报。 */}
            <Button disabled={deciding} onClick={() => void decide(true)}>
              {t('批准', 'Approve')}
            </Button>
            {!approval.explicit_only && (
              <Button disabled={deciding} onClick={() => void decide(true, true)}>
                {t('本会话允许同类操作', 'Allow similar operations this session')}
              </Button>
            )}
          </div>
        </section>
      )}
      {consent && (
        <section ref={consentCard} className="rounded border p-3">
          <p>
            {t(
              '本次输入与当前页面上下文将发送至',
              'Your message and current page context will be sent to',
            )}{' '}
            {consent}. {t('确认使用该服务？', 'Use this service?')}
          </p>
          {settings.backend === 'builtin' && settings.web_search && (
            <p className="text-xs text-muted-foreground">
              {t(
                // 读网页先在本机试，读不了（JS 页面、被站点拦截等）会交给 DeepSeek Fetch：网址和网页内容都经过 DeepSeek。
                // 原来写"网页内容在本机读取"，和回退行为矛盾（GUI 审查 D-28）。
                '联网搜索的查询会发往 DeepSeek Search API（api.deepseek.com）；读网页先在本机读取，读不了时会把网址交给 DeepSeek Fetch API，网页内容也会经过 DeepSeek。',
                'Web search queries go to the DeepSeek Search API (api.deepseek.com); pages are read on this computer first, and when that fails the URL goes to the DeepSeek Fetch API, so the page content also passes through DeepSeek.',
              )}
            </p>
          )}
          <Button onClick={() => setConsent(null)}>{t('取消', 'Cancel')}</Button>
          <Button
            onClick={() =>
              void perform(async () => {
                await save({ ...settings, egress_acknowledged: consent });
                setConsent(null);
              })
            }
          >
            {t('同意，随后可发送', 'Agree, then send')}
          </Button>
        </section>
      )}
      {error && <Notice tone="error">{error}</Notice>}
      {reconfigureNotice && <Notice tone="warning">{reconfigureNotice}</Notice>}
      {attachNotice && <Notice tone="warning">{attachNotice}</Notice>}
      {attachments.length > 0 && (
        <div className="flex flex-col gap-1" aria-label={t('已附加的文档', 'Attached documents')}>
          {attachments.map((attachment, index) => (
            <div
              key={`${attachment.name}-${index}`}
              className="flex items-center gap-2 rounded border px-2 py-1 text-xs"
            >
              <span className="min-w-0 flex-1 truncate" title={attachment.name}>
                {attachment.name}
              </span>
              <span className="shrink-0 text-muted-foreground">
                {attachment.pages
                  ? t(`${attachment.pages} 页`, `${attachment.pages} pages`)
                  : t('文字', 'text')}
                {attachment.truncated ? t('（已截断）', ' (truncated)') : ''}
              </span>
              <Button
                variant="ghost"
                aria-label={t(`移除 ${attachment.name}`, `Remove ${attachment.name}`)}
                disabled={running}
                onClick={() => setAttachments((old) => old.filter((_item, at) => at !== index))}
              >
                ×
              </Button>
            </div>
          ))}
        </div>
      )}
      {limitReached && (
        <Notice tone="warning">
          <p>
            {t(
              `本轮达到 ${stepLimit || 40} 次生成上限，任务未完成。已有操作和结果都保留；继续会在同一会话里接着做，不会清空前面的内容。`,
              `This turn reached its ${stepLimit || 40}-generation limit before completion. Existing actions and results are kept; Continue resumes in the same conversation without clearing earlier content.`,
            )}
          </p>
          <Button
            disabled={running || !ready || deletingSession}
            onClick={() => void send(continuePrompt)}
          >
            {t('继续', 'Continue')}
          </Button>
        </Notice>
      )}
      {contextWarning && (
        <Notice tone="warning">
          {t(
            `当前上下文估算约 ${tokenLabel(contextUsage!.tokens)} / ${tokenLabel(contextUsage!.window)} tokens${
              contextUsage!.available !== null
                ? `（可用输入估算 ${tokenLabel(contextUsage!.available)}）`
                : ''
            }，已接近模型窗口；下一步会自动折叠较早的工具结果。`,
            `Estimated context is about ${tokenLabel(contextUsage!.tokens)} / ${tokenLabel(contextUsage!.window)} tokens${
              contextUsage!.available !== null
                ? ` (available input estimate ${tokenLabel(contextUsage!.available)})`
                : ''
            }, near the model window; the next step will automatically fold older tool results.`,
          )}
        </Notice>
      )}
      {!!contextUsage?.compressed && (
        <p className="text-xs text-muted-foreground">
          {t(
            `已自动折叠 ${contextUsage.compressed} 条较早的工具结果；原始记录仍在本机会话文件里，界面历史不清空。`,
            `${contextUsage.compressed} older tool results were folded automatically; the original records stay in the local session file and the visible history is not cleared.`,
          )}
        </p>
      )}
      {sessionWarning && (
        <Notice tone="warning">
          {t(
            `本会话已用约 ${tokenLabel(sessionUsage.tokens)} / ${tokenLabel(settings.session_token_limit)} tokens，接近会话预算；压缩只影响上下文，不会退还已用 token。`,
            `This conversation has used about ${tokenLabel(sessionUsage.tokens)} / ${tokenLabel(settings.session_token_limit)} tokens and is near its budget; compression only reduces context and does not refund spent tokens.`,
          )}
        </Notice>
      )}
      {/* U02：历史范围提示/选择器。选择落在 AssistantSettings.history.scope，随每条消息的 context 下发。 */}
      <div className="assistant-history-scope flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
        <label className="flex items-center gap-1">
          <span>{t('历史范围：', 'History scope: ')}</span>
          <Select
            aria-label={t('只读历史范围', 'Read-only history scope')}
            value={historySettings.scope}
            disabled={!ready || running || scopeBusy || state.assistantSettingsOpen}
            onChange={(e) => void changeHistoryScope(e.target.value as HistoryScope)}
          >
            {(['auto', 'selected', 'desktop', 'upstream', 'both'] as HistoryScope[]).map(
              (scope) => (
                <option key={scope} value={scope}>
                  {historyScopeLabel(scope, state.language)}
                </option>
              ),
            )}
          </Select>
        </label>
        <span>
          {t('当前：', 'Current: ')}
          {historyContext.backend} · {model || historyContext.model} · {historyContext.revision}
        </span>
        {scopeBusy && <span>{t('正在保存范围…', 'Saving scope…')}</span>}
      </div>
      <p className="text-xs text-muted-foreground">{historyScopeHint(state.language)}</p>
    </div>
  );
  return (
    <div className="flex h-full min-h-0 flex-col gap-3 border-l p-4" onKeyDown={handlePanelKeyDown}>
      {feed}
      <textarea
        aria-label={t('给助手的消息', 'Message to assistant')}
        placeholder={t(
          '输入问题；↑ / ↓ 选择历史输入',
          'Ask a question; ↑ / ↓ browse input history',
        )}
        className="min-h-24 w-full rounded border bg-background p-2"
        value={input}
        onChange={(e) => {
          setInput(e.target.value);
          historyIndex.current = null;
        }}
        onCompositionStart={() => {
          composing.current = true;
        }}
        onCompositionEnd={() => {
          composing.current = false;
        }}
        onBlur={() => {
          composing.current = false;
        }}
        onKeyDown={handleInputKeyDown}
      />
      {/* 附件用图标，发送/停止靠右：输入框下面一行只留三个动作，模型快捷选择在下一行。 */}
      <div className="flex flex-wrap items-center gap-2">
        <Button
          variant="ghost"
          className="assistant-attach-button"
          aria-label={
            attaching ? t('正在读取文档', 'Reading document') : t('添加文档', 'Attach document')
          }
          aria-busy={attaching}
          title={
            attaching ? t('正在读取文档…', 'Reading document…') : t('添加文档', 'Attach document')
          }
          disabled={
            !ready || running || attaching || deletingSession || state.assistantSettingsOpen
          }
          onClick={() => void perform(attachDocument)}
        >
          <svg
            aria-hidden="true"
            width="16"
            height="16"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.8"
            strokeLinecap="round"
            strokeLinejoin="round"
          >
            <path d="M21.44 11.05l-9.19 9.19a6 6 0 0 1-8.49-8.49l9.19-9.19a4 4 0 0 1 5.66 5.66l-9.2 9.19a2 2 0 0 1-2.82-2.82l8.49-8.48" />
          </svg>
        </Button>
        <div className="ml-auto flex gap-2">
          <Button
            variant="primary"
            disabled={
              !ready ||
              running ||
              attaching ||
              deletingSession ||
              (!input.trim() && !attachments.length)
            }
            onClick={() => void send()}
          >
            {t('发送', 'Send')}
          </Button>
          <Button disabled={!running} onClick={() => void perform(stop)}>
            {t('停止', 'Stop')}
          </Button>
        </div>
      </div>
      <div className="assistant-choices">
        <label>
          <span>{t('模型', 'Model')}</span>
          <Select
            aria-label={t('助手模型', 'Assistant model')}
            title={
              state.assistantSettingsOpen
                ? t(
                    '先保存或关闭设置，再切换模型',
                    'Save or close Settings before changing the model',
                  )
                : undefined
            }
            disabled={running || !ready || state.assistantSettingsOpen}
            value={selectedModel}
            onChange={(e) =>
              void perform(() => save(selectAssistantModel(settings, e.target.value)))
            }
          >
            {assistantModels(settings, model).map((value) => (
              <option key={value} value={value}>
                {value || t('默认模型', 'Default model')}
              </option>
            ))}
          </Select>
        </label>
        <label>
          <span>{t('思考程度', 'Reasoning')}</span>
          <Select
            aria-label={t('即时思考强度', 'Reasoning effort')}
            title={
              state.assistantSettingsOpen
                ? t(
                    '先保存或关闭设置，再切换思考强度',
                    'Save or close Settings before changing reasoning effort',
                  )
                : undefined
            }
            disabled={running || !ready || state.assistantSettingsOpen}
            value={effort}
            onChange={(e) =>
              void perform(() =>
                save(
                  builtin
                    ? { ...settings, ...thinkSettings(e.target.value) }
                    : withChoice(settings, { effort: e.target.value }),
                ),
              )
            }
          >
            {Array.from(new Set([...efforts, effort])).map((value) => (
              <option key={value} value={value}>
                {value || t('默认思考', 'Default reasoning')}
              </option>
            ))}
          </Select>
        </label>
      </div>
      <p className="max-h-14 overflow-auto text-xs text-muted-foreground" role="status">
        {running
          ? t('正在处理…', 'Working…')
          : usagePending
            ? t(
                '用量待加载；发送下一条后会显示本会话的用量。',
                "Usage is loading; it will show this conversation's numbers after the next reply.",
              )
            : sessionUsage.turns || sessionUsage.tokens
              ? `${t('本会话', 'This conversation')}: ${[
                  sessionUsage.turns && `${sessionUsage.turns} ${t('轮', 'turns')}`,
                  `${sessionUsage.tokens} tokens`,
                  settings.session_turn_limit || settings.session_token_limit
                    ? [
                        settings.session_turn_limit &&
                          `${sessionUsage.turns}/${settings.session_turn_limit}`,
                        settings.session_token_limit &&
                          `${sessionUsage.tokens}/${settings.session_token_limit}`,
                      ]
                        .filter(Boolean)
                        .join(' · ')
                    : '',
                ]
                  .filter(Boolean)
                  .join(' · ')}`
              : usage}
        {builtin &&
          contextUsage &&
          ` · ${t('上下文估算', 'Context estimate')}: ${tokenLabel(contextUsage.tokens)} / ${tokenLabel(contextUsage.window)} tokens${
            contextUsage.available !== null
              ? ` · ${t('可用输入估算', 'available input estimate')} ${tokenLabel(contextUsage.available)}`
              : ''
          }${
            contextUsage.source === 'user'
              ? t('（窗口：已填写）', ' (window: set)')
              : contextUsage.source === 'preset'
                ? t('（窗口：已确认预设）', ' (window: documented preset)')
                : ''
          }`}
      </p>
    </div>
  );
}
