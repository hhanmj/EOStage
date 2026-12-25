/**
 * InsarAssistantDrawer.tsx
 * InSAR 处理工作台右侧停靠式主 Agent 抽屉（Docked Contextual Panel）。
 *
 * 设计契约（Phase 2）：
 * - 彻底取代旧 FloatingAgentDialog 悬浮窗，以右侧停靠式分栏（360–400px，可一键展开/收起）推挤主画布，不遮挡基线图与速率图；
 * - 复用主 Agent 消息渲染器（AgentMarkdownRenderer）、思考/工具过程树（TurnWorkProcessTree）与 propose_plan 确认流（AgentPlanCard / AgentConfirmCard）；
 * - 自动携带实时 AgentInsarLiveContextSnapshot（复用既有 insar_context 契约，不破坏后端 6 KiB 脱敏边界）；
 * - 当助手返回结构化 InSAR 参数建议块时，渲染只读「参数建议卡」对比当前值 → 建议值与物理依据，仅在用户显式点击「应用到当前参数」后回填表单，绝不静默修改。
 */

import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  ArrowDown,
  ArrowRight,
  Bookmark,
  Check,
  CheckCircle2,
  ChevronRight,
  CornerUpRight,
  History,
  Maximize2,
  Minimize2,
  PanelRightClose,
  Plus,
  RotateCcw,
  Send,
  SlidersHorizontal,
  Bot,
  Square,
  X,
} from "lucide-react";
import { cn } from "@/lib/utils";
import { useI18n, type MessageKey } from "@/i18n";
import { getDesktopShellBridge, type DesktopAgentBridge } from "@/lib/desktopShellBridge";
import { subscribeDesktopHostEvent } from "@/lib/desktopHostEvents";
import type {
  AgentChannelView,
  AgentLiveDeltaPayload,
  AgentSessionSummary,
  AgentStreamEvent,
} from "@/shell/api/agentBridgeTypes";
import {
  appendUniqueStreamEvents,
  buildSendContext,
  channelReadinessFromViews,
  classifyStreamEvents,
  errorCancelledWording,
  type StreamConfirmCardItem,
  type StreamItem,
  type StreamMessageItem,
  type StreamPlanCardItem,
} from "@/shell/api/agentStreamLogic";
import { findTerminalProgressForPlan } from "@/shell/api/agentConversationLogic";
import { resolveAgentToolDisplayName } from "@/shell/api/agentLogic";
import { explainActionError, explainErrorCode } from "@/shell/api/errorExplanations";
import {
  filterEnabledChannelGroups,
  resolveEffectiveModelSelection,
  resolveSelectionHealth,
} from "@/shell/api/channelModels";
import {
  CHANNEL_PREFERENCES_CHANGED_EVENT,
  loadDisabledChannelModels,
  loadDisabledProviders,
} from "@/lib/channelPreferences";
import {
  readSessionModelSelection,
  saveSessionModelSelection,
} from "@/shell/api/agentModelSelectionMemory";
import { subscribeChannelsChanged } from "@/shell/api/agentChannelsEvents";
import type {
  AgentInsarLiveContextSnapshot,
  AgentModelSelection,
} from "@/lib/generated/v3-contracts";
import { AgentModelPicker } from "./AgentModelPicker";
import { notifySessionsChanged } from "./useSessionOrganizer";
import { AgentMarkdownRenderer } from "./agent/AgentMarkdownRenderer";
import { AgentThinkingCard } from "./agent/AgentThinkingCard";
import { TurnWorkProcessTree } from "./agent/TurnWorkProcessTree";
import { AgentToolGroupCard } from "./AgentToolGroupCard";
import { AgentPlanCard } from "./AgentPlanCard";
import { AgentConfirmCard } from "./AgentConfirmCard";
import {
  buildInsarParamDiffs,
  parseInsarParamSuggestions,
  type InsarCurrentParamsSnapshot,
  type InsarParamPatch,
  type InsarParamSuggestionBlock,
  type InsarSuggestedParamKey,
} from "@/lib/insarParamSuggestions";
import type { InsarAssistantScenario } from "./InsarAssistantTrigger";

export type InsarAssistantBridgeSlice = Pick<
  DesktopAgentBridge,
  "channelsGet" | "disabledItemsGet" | "sessionsCreate" | "send" | "streamPoll" | "runCancel"
> & {
  sessionsPromote?: DesktopAgentBridge["sessionsPromote"];
  sessionsList?: DesktopAgentBridge["sessionsList"];
  planApprove?: DesktopAgentBridge["planApprove"];
  planReject?: DesktopAgentBridge["planReject"];
};

export interface InsarAssistantPromptRequest {
  nonce: number;
  scenario: InsarAssistantScenario;
  prompt: string;
}

export interface InsarAssistantDrawerProps {
  open: boolean;
  onClose: () => void;
  insarContext: AgentInsarLiveContextSnapshot | null;
  currentParams: InsarCurrentParamsSnapshot;
  onApplyParamSuggestions?: (patch: InsarParamPatch) => void;
  pendingPromptRequest?: InsarAssistantPromptRequest | null;
  onPendingPromptHandled?: () => void;
  onOpenFullAgent?: (sessionId: string | null) => void;
  onOpenModelSettings?: () => void;
  /** 测试专用桥接注入 */
  bridgeOverride?: InsarAssistantBridgeSlice;
  /** 测试专用：覆盖当前激活运行的超时时间 */
  continueWaitTimeoutMs?: number;
}

type HandoffState = "idle" | "waiting_stop" | "promoting" | "error";

const INSAR_STEP_KEYS: Record<string, MessageKey> = {
  "01": "panels.hyp3.workflowStep01Title",
  "02": "panels.hyp3.workflowStep02Title",
  "03": "panels.hyp3.workflowStep03Title",
  "04": "panels.hyp3.workflowStep04Title",
  "05": "panels.hyp3.workflowStep05Title",
  step01: "panels.hyp3.workflowStep01Title",
  step02: "panels.hyp3.workflowStep02Title",
  step03: "panels.hyp3.workflowStep03Title",
  step04: "panels.hyp3.workflowStep04Title",
  step05: "panels.hyp3.workflowStep05Title",
};

const INSAR_STEP_BADGES: Record<string, string> = {
  "01": "01",
  "02": "02",
  "03": "03",
  "04": "04",
  "05": "05",
  step01: "01",
  step02: "02",
  step03: "03",
  step04: "04",
  step05: "05",
};

const INSAR_PARAM_LABEL_KEYS: Record<InsarSuggestedParamKey, MessageKey> = {
  maxTemporalBaselineDays: "panels.hyp3.maxTemporalBaselineLabel",
  maxPerpendicularBaselineMeters: "panels.hyp3.maxPerpBaselineLabel",
  coherenceThreshold: "panels.hyp3.inversionCoherenceThreshLabel",
  tropoMethod: "panels.hyp3.inversionTropoMethodLabel",
  unwrapErrorMethod: "panels.hyp3.inversionUnwrapMethodLabel",
  referenceLalo: "panels.hyp3.inversionRefLaloLabel",
};

function shortModelLabel(
  selection: AgentModelSelection | null,
  channels: AgentChannelView[],
  disabled: boolean,
): string {
  if (disabled) return "";
  if (selection) {
    const ch = channels.find((c) => c.id === selection.channel_id);
    const modelMeta = ch?.models?.find((m) => m.id === selection.model_id);
    const raw = modelMeta?.name || selection.model_id || ch?.display_name || ch?.id || "";
    return raw.replace(/^.*\//, "");
  }
  const fallback =
    channels.find((c) => c.is_default && c.key_ready) ??
    channels.find((c) => c.key_ready) ??
    channels[0];
  if (!fallback) return "";
  const modelMeta = fallback.models?.find((m) => m.id === fallback.model) ?? fallback.models?.[0];
  const raw = modelMeta?.name || fallback.model || modelMeta?.id || fallback.display_name || fallback.id || "";
  return raw.replace(/^.*\//, "");
}

function formatParamDisplayValue(
  key: InsarSuggestedParamKey,
  value: string,
  t: ReturnType<typeof useI18n>["t"],
): string {
  if (key === "tropoMethod") {
    switch (value) {
      case "pyaps":
        return t("panels.hyp3.inversionTropoPyaps");
      case "opera":
        return t("panels.hyp3.inversionTropoOpera");
      case "gacos":
        return t("panels.hyp3.inversionTropoGacos");
      case "height_correlation":
        return t("panels.hyp3.inversionTropoHeightCorrelation");
      case "no":
        return t("panels.hyp3.inversionTropoNo");
      default:
        return value;
    }
  }
  if (key === "unwrapErrorMethod") {
    switch (value) {
      case "no":
        return t("panels.hyp3.inversionUnwrapNo");
      case "bridging":
        return t("panels.hyp3.inversionUnwrapBridging");
      case "phase_closure":
        return t("panels.hyp3.inversionUnwrapPhaseClosure");
      case "bridging_phase_closure":
        return t("panels.hyp3.inversionUnwrapBridgingPhaseClosure");
      default:
        return value;
    }
  }
  if (key === "maxTemporalBaselineDays") return `${value} d`;
  if (key === "maxPerpendicularBaselineMeters") return `${value} m`;
  return value;
}

interface InsarParamSuggestionCardProps {
  block: InsarParamSuggestionBlock;
  currentParams: InsarCurrentParamsSnapshot;
  applied: boolean;
  onApply: (block: InsarParamSuggestionBlock) => void;
}

function InsarParamSuggestionCard({
  block,
  currentParams,
  applied,
  onApply,
}: InsarParamSuggestionCardProps) {
  const { t } = useI18n();
  const diffs = useMemo(
    () => buildInsarParamDiffs(block, currentParams),
    [block, currentParams],
  );
  const allMatchesCurrent = useMemo(
    () => diffs.length > 0 && diffs.every((row) => !row.changed),
    [diffs],
  );
  const isApplied = applied && allMatchesCurrent;

  return (
    <div
      data-testid="insar-param-suggestion-card"
      data-applied={isApplied ? "true" : "false"}
      className="mt-2 rounded-sp-md border border-sp-accent/35 bg-sp-surface-muted/85 p-2.5 text-xs space-y-2"
    >
      <div className="flex items-center justify-between gap-2">
        <div className="flex items-center gap-1.5 min-w-0">
          <SlidersHorizontal className="h-3.5 w-3.5 text-sp-accent shrink-0" strokeWidth={1.75} />
          <span className="font-semibold text-sp-text truncate">
            {t("panels.hyp3.insarAssistantParamCardTitle")}
          </span>
        </div>
        <div className="flex items-center gap-1 shrink-0">
          {block.targetSteps.map((step) => (
            <span
              key={step}
              className="rounded-sp-xs border border-sp-line bg-sp-surface px-1.5 py-0.5 font-mono text-xs font-medium text-sp-text-secondary"
            >
              {INSAR_STEP_BADGES[step]}
            </span>
          ))}
        </div>
      </div>

      {block.rationale && (
        <p className="text-xs leading-relaxed text-sp-text-secondary">
          {block.rationale}
        </p>
      )}

      <div className="space-y-1.5">
        {diffs.map((row) => (
          <div
            key={row.key}
            data-testid={`insar-param-diff-${row.key}`}
            className="rounded-sp-xs border border-sp-line/80 bg-sp-surface px-2 py-1.5"
          >
            <div className="flex items-center justify-between gap-2">
              <span className="text-xs font-medium text-sp-text-secondary truncate">
                {t(INSAR_PARAM_LABEL_KEYS[row.key])}
              </span>
              {row.changed ? (
                <span className="inline-flex items-center gap-1 font-mono text-xs shrink-0">
                  <span className="text-sp-text-muted line-through decoration-sp-line">
                    {formatParamDisplayValue(row.key, row.currentValue, t)}
                  </span>
                  <ArrowRight className="h-3 w-3 text-sp-text-muted shrink-0" />
                  <span className="font-semibold text-sp-accent">
                    {formatParamDisplayValue(row.key, row.suggestedValue, t)}
                  </span>
                </span>
              ) : (
                <span className="inline-flex items-center gap-1 font-mono text-xs shrink-0 font-medium text-sp-text-secondary">
                  {formatParamDisplayValue(row.key, row.suggestedValue, t)}
                </span>
              )}
            </div>
            {row.rationale && (
              <p className="mt-0.5 text-xs leading-snug text-sp-text-muted">
                {row.rationale}
              </p>
            )}
          </div>
        ))}
      </div>

      <div className="flex items-center justify-between gap-2 pt-0.5">
        <span className="text-xs text-sp-text-muted">
          {t("panels.hyp3.insarAssistantParamManualHint")}
        </span>
        {isApplied ? (
          <span
            data-testid="insar-param-applied-badge"
            className="inline-flex items-center gap-1 rounded-sp-sm border border-sp-success-text/30 bg-sp-success-bg px-2.5 py-1 text-xs font-medium text-sp-success-text"
          >
            <Check className="h-3 w-3" strokeWidth={2.2} />
            {t("panels.hyp3.insarAssistantParamApplied")}
          </span>
        ) : (
          <button
            type="button"
            data-testid="insar-param-apply-btn"
            onClick={() => onApply(block)}
            className="inline-flex items-center gap-1 rounded-sp-sm bg-sp-accent-fill px-2.5 py-1 text-xs font-medium text-sp-accent-ink hover:opacity-90 transition-opacity cursor-pointer"
          >
            <Check className="h-3 w-3" strokeWidth={2} />
            {t("panels.hyp3.insarAssistantParamApplyBtn")}
          </button>
        )}
      </div>
    </div>
  );
}

interface TurnRenderGroup {
  turnKey: string;
  userMessage: StreamMessageItem | null;
  processItems: StreamItem[];
  confirmItems: StreamConfirmCardItem[];
  finalReplies: StreamItem[];
  errorItems: StreamItem[];
  hasRunningProcess: boolean;
  toolStepCount: number;
  runningToolHint: string | null;
  startedAtMs: number | null;
  durationMs: number;
}

function buildTurnRenderGroups(
  classifiedItems: readonly StreamItem[],
  activeRunId: string | null,
): TurnRenderGroup[] {
  const groups: TurnRenderGroup[] = [];
  let current: TurnRenderGroup | null = null;

  const ensureGroup = (seedKey: string): TurnRenderGroup => {
    if (!current) {
      current = {
        turnKey: seedKey,
        userMessage: null,
        processItems: [],
        confirmItems: [],
        finalReplies: [],
        errorItems: [],
        hasRunningProcess: false,
        toolStepCount: 0,
        runningToolHint: null,
        startedAtMs: null,
        durationMs: 0,
      };
      groups.push(current);
    }
    return current;
  };

  for (let i = 0; i < classifiedItems.length; i++) {
    const item = classifiedItems[i];
    if (item.kind === "message" && item.role === "user") {
      current = {
        turnKey: `insar-turn-${item.seq}-${i}`,
        userMessage: item,
        processItems: [],
        confirmItems: [],
        finalReplies: [],
        errorItems: [],
        hasRunningProcess: false,
        toolStepCount: 0,
        runningToolHint: null,
        startedAtMs: null,
        durationMs: 0,
      };
      groups.push(current);
      continue;
    }

    const g = ensureGroup(`insar-turn-orphan-${i}`);
    if (item.kind === "thinking") {
      g.processItems.push(item);
      if (item.status === "thinking" || (activeRunId && item.run_id === activeRunId)) {
        g.hasRunningProcess = g.hasRunningProcess || item.status === "thinking";
      }
      if (typeof item.started_at_ms === "number" && item.started_at_ms > 0) {
        g.startedAtMs = g.startedAtMs === null ? item.started_at_ms : Math.min(g.startedAtMs, item.started_at_ms);
      }
      if (typeof item.thinking_ms === "number" && item.thinking_ms > 0) {
        g.durationMs += item.thinking_ms;
      }
    } else if (item.kind === "tool_group") {
      g.processItems.push(item);
      for (const round of item.rounds) {
        g.toolStepCount += 1;
        if (typeof round.duration_ms === "number" && round.duration_ms > 0) {
          g.durationMs += round.duration_ms;
        }
        if (round.status === "running") {
          g.hasRunningProcess = true;
          g.runningToolHint = resolveAgentToolDisplayName(round.tool_id);
        }
      }
    } else if (item.kind === "plan_card") {
      g.processItems.push(item);
      const runningStep = item.steps.find((s) => s.status === "running");
      if (runningStep) {
        g.hasRunningProcess = true;
        g.runningToolHint = runningStep.label_zh || resolveAgentToolDisplayName(runningStep.tool_id);
      }
    } else if (item.kind === "confirm_card") {
      g.confirmItems.push(item);
    } else if (item.kind === "conclusion" || (item.kind === "message" && item.role === "assistant")) {
      g.finalReplies.push(item);
    } else if (item.kind === "error") {
      g.errorItems.push(item);
    }
  }

  return groups;
}

export function InsarAssistantDrawer({
  open,
  onClose,
  insarContext,
  currentParams,
  onApplyParamSuggestions,
  pendingPromptRequest = null,
  onPendingPromptHandled,
  onOpenFullAgent,
  onOpenModelSettings,
  bridgeOverride,
  continueWaitTimeoutMs = 30_000,
}: InsarAssistantDrawerProps) {
  const { t } = useI18n();

  const agentBridge = useMemo<InsarAssistantBridgeSlice | null>(() => {
    if (bridgeOverride) return bridgeOverride;
    try {
      return getDesktopShellBridge().agent ?? null;
    } catch {
      return null;
    }
  }, [bridgeOverride]);

  const [expanded, setExpanded] = useState(false);

  // ── 渠道与模型选择状态 ──
  const [channels, setChannels] = useState<AgentChannelView[]>([]);
  const [backendDisabled, setBackendDisabled] = useState<{
    providers: Record<string, boolean>;
    models: Record<string, Record<string, boolean>>;
  }>({ providers: {}, models: {} });
  const [channelsLoaded, setChannelsLoaded] = useState(false);
  const [reopenSynced, setReopenSynced] = useState(false);
  const [modelSelection, setModelSelection] = useState<AgentModelSelection | null>(() =>
    readSessionModelSelection(null),
  );
  const [modelPrefsRev, setModelPrefsRev] = useState(0);
  const mountedRef = useRef(true);
  const channelsReqRef = useRef(0);
  const historyReqRef = useRef(0);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  useEffect(() => {
    const onPrefChange = () => setModelPrefsRev((v) => v + 1);
    window.addEventListener(CHANNEL_PREFERENCES_CHANGED_EVENT, onPrefChange);
    return () => window.removeEventListener(CHANNEL_PREFERENCES_CHANGED_EVENT, onPrefChange);
  }, []);

  const refreshChannels = useCallback(async () => {
    const reqId = ++channelsReqRef.current;
    if (!agentBridge) {
      if (!mountedRef.current || reqId !== channelsReqRef.current) return;
      setChannels([]);
      setBackendDisabled({ providers: {}, models: {} });
      setChannelsLoaded(true);
      return;
    }
    try {
      const [views, disabledItems] = await Promise.all([
        agentBridge.channelsGet(),
        typeof agentBridge.disabledItemsGet === "function"
          ? agentBridge.disabledItemsGet().catch(() => null)
          : Promise.resolve(null),
      ]);
      if (!mountedRef.current || reqId !== channelsReqRef.current) return;
      setChannels(Array.isArray(views) ? views : []);
      if (disabledItems) {
        const provMap: Record<string, boolean> = {};
        if (Array.isArray(disabledItems.disabled_providers)) {
          for (const id of disabledItems.disabled_providers) {
            if (id) provMap[id] = true;
          }
        }
        const modMap: Record<string, Record<string, boolean>> = {};
        if (Array.isArray(disabledItems.disabled_models)) {
          for (const key of disabledItems.disabled_models) {
            if (typeof key !== "string") continue;
            const idx = key.indexOf("::");
            if (idx > 0) {
              const cid = key.slice(0, idx);
              const mid = key.slice(idx + 2);
              if (!modMap[cid]) modMap[cid] = {};
              modMap[cid][mid] = true;
            }
          }
        }
        setBackendDisabled({ providers: provMap, models: modMap });
      }
    } catch {
      if (!mountedRef.current || reqId !== channelsReqRef.current) return;
      setChannels([]);
    } finally {
      if (mountedRef.current && reqId === channelsReqRef.current) {
        setChannelsLoaded(true);
      }
    }
  }, [agentBridge]);

  useEffect(() => {
    const unsubLocal = subscribeChannelsChanged(() => {
      void refreshChannels();
    });
    const unsubHost = subscribeDesktopHostEvent("agent:channels-updated", () => {
      void refreshChannels();
    });
    return () => {
      unsubLocal();
      unsubHost();
    };
  }, [refreshChannels]);

  const enabledChannels = useMemo(() => {
    const disabledProviders = {
      ...backendDisabled.providers,
      ...loadDisabledProviders(),
    };
    const disabledModelsByChannel: Record<string, Record<string, boolean>> = {};
    for (const ch of channels) {
      disabledModelsByChannel[ch.id] = {
        ...(backendDisabled.models[ch.id] ?? {}),
        ...loadDisabledChannelModels(ch.id),
      };
    }
    return filterEnabledChannelGroups(channels, disabledProviders, disabledModelsByChannel).map(
      (group) => ({
        ...group.channel,
        model: group.models.some((m) => m.id === group.channel.model)
          ? group.channel.model
          : group.models[0].id,
        models: group.models,
      }),
    );
  }, [channels, backendDisabled, modelPrefsRev]);

  const channelReadiness = useMemo(
    () => channelReadinessFromViews(enabledChannels),
    [enabledChannels],
  );

  const effectiveModelSelection = useMemo(
    () => resolveEffectiveModelSelection(enabledChannels, modelSelection),
    [enabledChannels, modelSelection],
  );

  // ── 会话与事件流状态 ──
  const [sessionId, setSessionId] = useState<string | null>(null);
  const [isEphemeral, setIsEphemeral] = useState<boolean>(true);
  const [events, setEvents] = useState<AgentStreamEvent[]>([]);
  const [activeRunId, setActiveRunId] = useState<string | null>(null);
  const [isSending, setIsSending] = useState(false);
  const [liveDelta, setLiveDelta] = useState<{
    runId: string;
    thinkingText: string;
    assistantText: string;
    thinkingStatus: "idle" | "thinking" | "done";
  } | null>(null);
  const [inputText, setInputText] = useState("");
  const [isComposing, setIsComposing] = useState(false);
  const [contextAttached, setContextAttached] = useState(true);
  const [actionError, setActionError] = useState<string | null>(null);
  const [handoffState, setHandoffState] = useState<HandoffState>("idle");
  const [savingSession, setSavingSession] = useState(false);
  const [historyOpen, setHistoryOpen] = useState(false);
  const [savedSessions, setSavedSessions] = useState<AgentSessionSummary[]>([]);
  const [loadingHistory, setLoadingHistory] = useState(false);
  const [expandedTurns, setExpandedTurns] = useState<Record<string, boolean>>({});
  const [expandedToolGroups, setExpandedToolGroups] = useState<Record<string, boolean>>({});
  const [appliedParamCardIds, setAppliedParamCardIds] = useState<Record<string, boolean>>({});

  const cursorRef = useRef<number>(0);
  const sessionIdRef = useRef<string | null>(null);
  sessionIdRef.current = sessionId;
  const isEphemeralRef = useRef<boolean>(true);
  isEphemeralRef.current = isEphemeral;
  const activeRunIdRef = useRef<string | null>(null);
  activeRunIdRef.current = activeRunId;
  const sendingRef = useRef<boolean>(false);
  const epochRef = useRef<number>(0);
  const handoffWaitTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const pendingHandoffRef = useRef(false);
  const lastDispatchedPromptNonceRef = useRef<number>(0);
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const textareaRef = useRef<HTMLTextAreaElement | null>(null);
  const [atBottom, setAtBottom] = useState(true);

  const handleModelChange = useCallback((sel: AgentModelSelection | null) => {
    setModelSelection(sel);
    const sid = sessionIdRef.current;
    if (sid) {
      saveSessionModelSelection(sid, sel, { updateGlobal: false });
    }
  }, []);

  // 自动滚动
  useEffect(() => {
    if (!open || !atBottom) return;
    const el = scrollRef.current;
    if (!el) return;
    el.scrollTop = el.scrollHeight;
  }, [open, events.length, liveDelta?.assistantText, liveDelta?.thinkingText, atBottom]);

  const handleScroll = useCallback(() => {
    const el = scrollRef.current;
    if (!el) return;
    const distance = el.scrollHeight - el.scrollTop - el.clientHeight;
    setAtBottom(distance < 48);
  }, []);

  const scrollToBottom = useCallback(() => {
    const el = scrollRef.current;
    if (!el) return;
    el.scrollTop = el.scrollHeight;
    setAtBottom(true);
  }, []);

  // 事件流轮询
  const pollOnce = useCallback(async () => {
    const sid = sessionIdRef.current;
    if (!sid || !agentBridge) return;
    const pollEpoch = epochRef.current;
    try {
      const page = await agentBridge.streamPoll(sid, cursorRef.current);
      if (pollEpoch !== epochRef.current || sid !== sessionIdRef.current) return;
      if (page.events.length > 0) {
        cursorRef.current = page.cursor;
        setEvents((prev) => appendUniqueStreamEvents(prev, page.events));
        const curRun = activeRunIdRef.current;
        const terminal = page.events.find(
          (e) =>
            (e.kind === "conclusion" || e.kind === "error") &&
            (!curRun || (e.payload as { run_id?: string } | undefined)?.run_id === curRun),
        );
        if (terminal) {
          activeRunIdRef.current = null;
          setActiveRunId(null);
          setLiveDelta(null);
        }
      }
    } catch {
      // 忽略单次轮询网络抖动
    }
  }, [agentBridge]);

  useEffect(() => {
    if (!open) {
      setReopenSynced(false);
      return;
    }
    let cancelled = false;
    setReopenSynced(false);
    const syncOnOpen = async () => {
      const tasks: Array<Promise<unknown>> = [refreshChannels()];
      if (sessionIdRef.current && activeRunIdRef.current) {
        tasks.push(pollOnce());
      }
      await Promise.allSettled(tasks);
      if (!cancelled && mountedRef.current) {
        setReopenSynced(true);
      }
    };
    void syncOnOpen();
    return () => {
      cancelled = true;
    };
  }, [open, pollOnce, refreshChannels]);

  useEffect(() => {
    if (!open || !activeRunId || !sessionId || !agentBridge) return;
    void pollOnce();
    const timer = setInterval(() => {
      void pollOnce();
    }, 900);
    return () => clearInterval(timer);
  }, [open, activeRunId, sessionId, agentBridge, pollOnce]);

  useEffect(() => {
    if (!open || !activeRunId || !sessionId) return;
    const listenEpoch = epochRef.current;
    const unsubStream = subscribeDesktopHostEvent<{ session_id?: string }>(
      "agent:stream-event",
      (payload) => {
        if (listenEpoch !== epochRef.current) return;
        if (!payload || payload.session_id === sessionId) {
          void pollOnce();
        }
      },
    );
    const unsubDelta = subscribeDesktopHostEvent<AgentLiveDeltaPayload>(
      "agent:live-delta",
      (payload) => {
        if (listenEpoch !== epochRef.current) return;
        if (!payload || payload.session_id !== sessionId || payload.run_id !== activeRunId) {
          return;
        }
        setLiveDelta((prev) => {
          const base =
            prev && prev.runId === payload.run_id
              ? prev
              : {
                  runId: payload.run_id,
                  thinkingText: "",
                  assistantText: "",
                  thinkingStatus: "idle" as const,
                };
          if (payload.kind === "thinking_start") {
            return { ...base, thinkingStatus: "thinking" };
          }
          if (payload.kind === "thinking") {
            return {
              ...base,
              thinkingStatus: "thinking",
              thinkingText: base.thinkingText + (payload.delta || ""),
            };
          }
          if (payload.kind === "thinking_end") {
            return { ...base, thinkingStatus: "done" };
          }
          if (payload.kind === "text") {
            return {
              ...base,
              thinkingStatus: base.thinkingStatus === "thinking" ? "done" : base.thinkingStatus,
              assistantText: base.assistantText + (payload.delta || ""),
            };
          }
          return base;
        });
      },
    );
    return () => {
      unsubStream();
      unsubDelta();
    };
  }, [open, activeRunId, sessionId, pollOnce]);

  // 发送消息
  const sendMessage = useCallback(
    async (rawText: string, options?: { forceAttachContext?: boolean }) => {
      const trimmed = rawText.trim();
      if (!trimmed || !agentBridge || activeRunIdRef.current || sendingRef.current) return;
      if (channelReadiness.disabled) {
        setActionError(channelReadiness.reason_zh || t("panels.hyp3.insarAssistantNoModelTitle"));
        return;
      }

      const health = resolveSelectionHealth(enabledChannels, modelSelection);
      if (health.status === "stale") {
        setActionError(t("agent.modelStaleRecoveryBlocked"));
        return;
      }

      sendingRef.current = true;
      setIsSending(true);
      setActionError(null);
      const sendEpoch = epochRef.current;
      const attachContext = options?.forceAttachContext ?? contextAttached;

      try {
        let targetSid = sessionIdRef.current;
        if (!targetSid) {
          const activeMod = insarContext?.workflow?.active_module ?? "01";
          const stepBadge = INSAR_STEP_BADGES[activeMod] ?? "InSAR";
          const title = t("panels.hyp3.insarAssistantSessionTitle", { badge: stepBadge });
          const created = await agentBridge.sessionsCreate(title, null, true);
          if (!mountedRef.current || sendEpoch !== epochRef.current) return;
          targetSid = created.session_id;
          // Persist the draft's model selection to the new session BEFORE updating
          // sessionId so AgentModelPicker hydrates the chosen model instead of
          // resetting Turn 2+ back to null. Never touch __global__.
          saveSessionModelSelection(targetSid, modelSelection, { updateGlobal: false });
          sessionIdRef.current = targetSid;
          setSessionId(targetSid);
          setIsEphemeral(created.ephemeral !== false);
          cursorRef.current = 0;
        }

        const modelForSend = health.selection ?? effectiveModelSelection ?? null;
        const sendCtx = buildSendContext(
          null,
          null,
          "insar_drawer",
          modelForSend,
          attachContext ? (insarContext ?? null) : null,
        );

        const runId = await agentBridge.send(targetSid, trimmed, sendCtx);
        if (!mountedRef.current || sendEpoch !== epochRef.current) {
          void agentBridge.runCancel(runId).catch(() => {});
          return;
        }
        if (pendingHandoffRef.current) {
          void agentBridge.runCancel(runId).catch(() => {});
          return;
        }
        setInputText("");
        setAtBottom(true);
        setLiveDelta({
          runId,
          thinkingText: "",
          assistantText: "",
          thinkingStatus: "thinking",
        });
        activeRunIdRef.current = runId;
        setActiveRunId(runId);

        const page = await agentBridge.streamPoll(targetSid, cursorRef.current);
        if (!mountedRef.current || sendEpoch !== epochRef.current) return;
        if (page.events.length > 0) {
          cursorRef.current = page.cursor;
          setEvents((prev) => appendUniqueStreamEvents(prev, page.events));
          const terminal = page.events.find(
            (e) =>
              (e.kind === "conclusion" || e.kind === "error") &&
              (e.payload as { run_id?: string } | undefined)?.run_id === runId,
          );
          if (terminal) {
            activeRunIdRef.current = null;
            setActiveRunId(null);
            setLiveDelta(null);
          }
        }
      } catch (err) {
        if (!mountedRef.current || sendEpoch !== epochRef.current) return;
        setActionError(explainActionError(err, t("agent.workbench.sendFailed")));
      } finally {
        if (sendEpoch === epochRef.current) {
          sendingRef.current = false;
          if (mountedRef.current) {
            setIsSending(false);
          }
        }
      }
    },
    [
      agentBridge,
      channelReadiness.disabled,
      channelReadiness.reason_zh,
      contextAttached,
      effectiveModelSelection,
      enabledChannels,
      insarContext,
      modelSelection,
      t,
    ],
  );

  // 响应 4 个步骤上下文触发芯片的预设科研提问
  useEffect(() => {
    if (!open || !pendingPromptRequest) return;
    if (pendingPromptRequest.nonce <= lastDispatchedPromptNonceRef.current) return;
    if (!channelsLoaded || !reopenSynced) return;

    lastDispatchedPromptNonceRef.current = pendingPromptRequest.nonce;
    onPendingPromptHandled?.();
    if (channelReadiness.disabled || activeRunIdRef.current || sendingRef.current) {
      setInputText(pendingPromptRequest.prompt);
      return;
    }
    setContextAttached(true);
    void sendMessage(pendingPromptRequest.prompt, { forceAttachContext: true });
  }, [
    open,
    pendingPromptRequest,
    channelsLoaded,
    reopenSynced,
    channelReadiness.disabled,
    onPendingPromptHandled,
    sendMessage,
  ]);

  const handleStop = useCallback(async () => {
    const rid = activeRunIdRef.current;
    if (!rid || !agentBridge) return;
    try {
      await agentBridge.runCancel(rid);
    } catch {
      // ignore cancel race
    }
  }, [agentBridge]);

  const resetDrawerToFreshDraft = useCallback((focusInput: boolean) => {
    if (handoffWaitTimerRef.current) {
      clearTimeout(handoffWaitTimerRef.current);
      handoffWaitTimerRef.current = null;
    }
    pendingHandoffRef.current = false;
    setHandoffState("idle");
    epochRef.current += 1;
    sendingRef.current = false;
    setIsSending(false);
    cursorRef.current = 0;
    sessionIdRef.current = null;
    setSessionId(null);
    setIsEphemeral(true);
    setEvents([]);
    activeRunIdRef.current = null;
    setActiveRunId(null);
    setLiveDelta(null);
    setActionError(null);
    setHistoryOpen(false);
    setAppliedParamCardIds({});
    setModelSelection(readSessionModelSelection(null));
    if (focusInput) {
      textareaRef.current?.focus();
    }
  }, []);

  const handleNewChat = useCallback(() => {
    if (activeRunIdRef.current && agentBridge) {
      void agentBridge.runCancel(activeRunIdRef.current).catch(() => {});
    }
    resetDrawerToFreshDraft(true);
  }, [agentBridge, resetDrawerToFreshDraft]);

  const finishPromoteAndOpen = useCallback(
    async (sid: string) => {
      const promoteEpoch = epochRef.current;
      setHandoffState("promoting");
      try {
        if (isEphemeralRef.current && agentBridge?.sessionsPromote) {
          await agentBridge.sessionsPromote(sid);
          if (
            !mountedRef.current ||
            promoteEpoch !== epochRef.current ||
            sessionIdRef.current !== sid
          ) {
            return;
          }
          setIsEphemeral(false);
          notifySessionsChanged();
        }
        if (
          !mountedRef.current ||
          promoteEpoch !== epochRef.current ||
          sessionIdRef.current !== sid
        ) {
          return;
        }
        // Detach the promoted session from the drawer so returning to #/insar
        // and clicking a trigger chip never injects into the active main Agent session.
        resetDrawerToFreshDraft(false);
        setInputText("");
        onOpenFullAgent?.(sid);
        onClose();
      } catch (err) {
        if (
          !mountedRef.current ||
          promoteEpoch !== epochRef.current ||
          sessionIdRef.current !== sid
        ) {
          return;
        }
        setHandoffState("error");
        setActionError(explainActionError(err, t("agent.workbench.sendFailed")));
      }
    },
    [agentBridge, onClose, onOpenFullAgent, resetDrawerToFreshDraft, t],
  );

  const handleContinueInWorkbench = useCallback(async () => {
    if (!onOpenFullAgent) return;
    const sid = sessionIdRef.current;
    setActionError(null);
    if (sendingRef.current || activeRunIdRef.current) {
      pendingHandoffRef.current = true;
      setHandoffState("waiting_stop");
      if (activeRunIdRef.current && agentBridge) {
        void agentBridge.runCancel(activeRunIdRef.current).catch(() => {});
      }
      if (handoffWaitTimerRef.current) clearTimeout(handoffWaitTimerRef.current);
      handoffWaitTimerRef.current = setTimeout(() => {
        if (pendingHandoffRef.current && mountedRef.current) {
          pendingHandoffRef.current = false;
          setHandoffState("error");
          setActionError(t("panels.hyp3.insarAssistantContinueTimeout"));
        }
      }, continueWaitTimeoutMs);
      return;
    }
    if (!sid) {
      onOpenFullAgent(null);
      onClose();
      return;
    }
    await finishPromoteAndOpen(sid);
  }, [agentBridge, continueWaitTimeoutMs, finishPromoteAndOpen, onClose, onOpenFullAgent, t]);

  useEffect(() => {
    if (!activeRunId && !isSending && pendingHandoffRef.current) {
      pendingHandoffRef.current = false;
      if (handoffWaitTimerRef.current) {
        clearTimeout(handoffWaitTimerRef.current);
        handoffWaitTimerRef.current = null;
      }
      const sid = sessionIdRef.current;
      if (sid) {
        void finishPromoteAndOpen(sid);
      } else {
        setHandoffState("idle");
        onOpenFullAgent?.(null);
        onClose();
      }
    }
  }, [activeRunId, isSending, finishPromoteAndOpen, onOpenFullAgent, onClose]);

  useEffect(() => {
    return () => {
      if (handoffWaitTimerRef.current) clearTimeout(handoffWaitTimerRef.current);
    };
  }, []);

  const handleSaveSession = useCallback(async () => {
    const sid = sessionIdRef.current;
    if (!sid || !isEphemeralRef.current || !agentBridge?.sessionsPromote || savingSession) return;
    const saveEpoch = epochRef.current;
    setSavingSession(true);
    setActionError(null);
    try {
      await agentBridge.sessionsPromote(sid);
      if (!mountedRef.current || saveEpoch !== epochRef.current || sessionIdRef.current !== sid) {
        return;
      }
      setIsEphemeral(false);
      notifySessionsChanged();
    } catch (err) {
      if (!mountedRef.current || saveEpoch !== epochRef.current || sessionIdRef.current !== sid) {
        return;
      }
      setActionError(explainActionError(err, t("agent.workbench.sendFailed")));
    } finally {
      if (mountedRef.current && saveEpoch === epochRef.current) {
        setSavingSession(false);
      }
    }
  }, [agentBridge, savingSession, t]);

  const handleToggleHistory = useCallback(async () => {
    const nextOpen = !historyOpen;
    setHistoryOpen(nextOpen);
    if (!nextOpen || !agentBridge?.sessionsList) return;
    const reqId = ++historyReqRef.current;
    setLoadingHistory(true);
    try {
      const all = await agentBridge.sessionsList();
      if (!mountedRef.current || reqId !== historyReqRef.current) return;
      setSavedSessions(all.filter((s) => !s.ephemeral));
    } catch {
      if (!mountedRef.current || reqId !== historyReqRef.current) return;
      setSavedSessions([]);
    } finally {
      if (mountedRef.current && reqId === historyReqRef.current) {
        setLoadingHistory(false);
      }
    }
  }, [agentBridge, historyOpen]);

  const handleSelectSavedSession = useCallback(
    async (summary: AgentSessionSummary) => {
      if (!agentBridge) return;
      if (activeRunIdRef.current) {
        void agentBridge.runCancel(activeRunIdRef.current).catch(() => {});
      }
      if (handoffWaitTimerRef.current) {
        clearTimeout(handoffWaitTimerRef.current);
        handoffWaitTimerRef.current = null;
      }
      pendingHandoffRef.current = false;
      setHandoffState("idle");
      epochRef.current += 1;
      sendingRef.current = false;
      setIsSending(false);
      const loadEpoch = epochRef.current;
      cursorRef.current = 0;
      sessionIdRef.current = summary.session_id;
      setSessionId(summary.session_id);
      setIsEphemeral(false);
      activeRunIdRef.current = null;
      setActiveRunId(null);
      setLiveDelta(null);
      setActionError(null);
      setHistoryOpen(false);
      setAppliedParamCardIds({});
      setModelSelection(readSessionModelSelection(summary.session_id));
      try {
        const page = await agentBridge.streamPoll(summary.session_id, 0);
        if (!mountedRef.current || loadEpoch !== epochRef.current) return;
        cursorRef.current = page.cursor;
        setEvents(page.events);
      } catch (err) {
        if (!mountedRef.current || loadEpoch !== epochRef.current) return;
        setActionError(explainActionError(err, t("agent.workbench.sendFailed")));
      }
    },
    [agentBridge, t],
  );

  // propose_plan 确认流：批准 / 拒绝
  const handleApprovePlan = useCallback(
    async (planId: string, baseSnapshot: unknown, outputDir?: string) => {
      if (!agentBridge?.planApprove) return;
      const approveEpoch = epochRef.current;
      try {
        setActionError(null);
        await agentBridge.planApprove(planId, baseSnapshot, outputDir);
        if (!mountedRef.current || approveEpoch !== epochRef.current) return;
        await pollOnce();
      } catch (err) {
        if (!mountedRef.current || approveEpoch !== epochRef.current) return;
        setActionError(explainActionError(err, t("agent.workbench.approveFailed")));
      }
    },
    [agentBridge, pollOnce, t],
  );

  const handleRejectPlan = useCallback(
    async (planId: string) => {
      if (!agentBridge?.planReject) return;
      const rejectEpoch = epochRef.current;
      try {
        setActionError(null);
        await agentBridge.planReject(planId);
        if (!mountedRef.current || rejectEpoch !== epochRef.current) return;
        await pollOnce();
      } catch (err) {
        if (!mountedRef.current || rejectEpoch !== epochRef.current) return;
        setActionError(explainActionError(err, t("agent.workbench.rejectFailed")));
      }
    },
    [agentBridge, pollOnce, t],
  );

  const handleApplySuggestionBlock = useCallback(
    (cardKey: string, block: InsarParamSuggestionBlock) => {
      onApplyParamSuggestions?.(block.patch);
      setAppliedParamCardIds((prev) => ({ ...prev, [cardKey]: true }));
    },
    [onApplyParamSuggestions],
  );

  const classifiedItems = useMemo<StreamItem[]>(() => classifyStreamEvents(events), [events]);

  const turnGroups = useMemo(
    () => buildTurnRenderGroups(classifiedItems, activeRunId),
    [classifiedItems, activeRunId],
  );

  const lastUserMessage = useMemo(() => {
    for (let i = classifiedItems.length - 1; i >= 0; i--) {
      const it = classifiedItems[i];
      if (it.kind === "message" && it.role === "user") return it.text;
    }
    return null;
  }, [classifiedItems]);

  const stepKey = insarContext?.workflow?.active_module ?? "01";
  const stepBadge = INSAR_STEP_BADGES[stepKey] ?? "01";
  const stepTitle = t(INSAR_STEP_KEYS[stepKey] ?? "panels.hyp3.workflowStep01Title");
  const latestRecentError = insarContext?.recent_errors?.[0] ?? null;

  const statusPill = useMemo(() => {
    if (!insarContext) {
      return { tone: "idle" as const, label: t("panels.hyp3.insarAssistantStatusIdle") };
    }
    if (latestRecentError) {
      const short =
        latestRecentError.length > 48
          ? `${latestRecentError.slice(0, 47)}…`
          : latestRecentError;
      return {
        tone: "warning" as const,
        label: t("panels.hyp3.insarAssistantStatusIssue", { detail: short }),
      };
    }
    const earthdataReady = insarContext.readiness?.earthdata_ready === true;
    const mintpyReady = insarContext.readiness?.mintpy_ready === true;
    if (stepBadge === "01" || stepBadge === "02") {
      return earthdataReady
        ? { tone: "ready" as const, label: t("panels.hyp3.insarAssistantStatusReady") }
        : { tone: "pending" as const, label: t("panels.hyp3.insarAssistantStatusPending") };
    }
    if (stepBadge === "03" || stepBadge === "04" || stepBadge === "05") {
      return mintpyReady
        ? { tone: "ready" as const, label: t("panels.hyp3.insarAssistantStatusReady") }
        : { tone: "pending" as const, label: t("panels.hyp3.insarAssistantStatusPending") };
    }
    return { tone: "ready" as const, label: t("panels.hyp3.insarAssistantStatusReady") };
  }, [insarContext, latestRecentError, stepBadge, t]);

  const starterPrompts = useMemo<Array<{ label: string; prompt: string }>>(() => {
    const prompts: Array<{ label: string; prompt: string }> = [];
    if (latestRecentError) {
      const p = t("panels.hyp3.insarAssistantPromptErrorDiag");
      prompts.push({ label: p, prompt: p });
    } else if (statusPill.tone === "pending") {
      const p = t("panels.hyp3.insarAssistantPromptReadinessDiag");
      prompts.push({ label: p, prompt: p });
    }
    // Always surface Phase 3B local L2 QC & orchestration prompts with concise
    // human-readable button labels (never dumping raw snake_case tool IDs on buttons).
    prompts.push(
      {
        label: t("panels.hyp3.insarAssistantStarterLabelLocalQcDiagnose"),
        prompt: t("panels.hyp3.insarAssistantScenarioPromptLocalQcDiagnose"),
      },
      {
        label: t("panels.hyp3.insarAssistantStarterLabelLocalL2Orchestrate"),
        prompt: t("panels.hyp3.insarAssistantScenarioPromptLocalL2Orchestrate"),
      },
    );
    switch (stepBadge) {
      case "01": {
        const p = t("panels.hyp3.insarAssistantPrompt01A");
        prompts.push({ label: p, prompt: p });
        break;
      }
      case "02": {
        const p = t("panels.hyp3.insarAssistantPrompt02A");
        prompts.push({ label: p, prompt: p });
        break;
      }
      case "03": {
        const p = t("panels.hyp3.insarAssistantPrompt03A");
        prompts.push({ label: p, prompt: p });
        break;
      }
      case "04": {
        const p = t("panels.hyp3.insarAssistantPrompt04A");
        prompts.push({ label: p, prompt: p });
        break;
      }
      case "05": {
        const p = t("panels.hyp3.insarAssistantPrompt05A");
        prompts.push({ label: p, prompt: p });
        break;
      }
      default: {
        const p = t("panels.hyp3.insarAssistantPrompt01A");
        prompts.push({ label: p, prompt: p });
      }
    }
    return prompts.slice(0, 4);
  }, [latestRecentError, statusPill.tone, stepBadge, t]);

  if (!open) return null;

  const isRunning = Boolean(activeRunId) || isSending;
  const canSend = inputText.trim().length > 0 && !isRunning && !channelReadiness.disabled;
  const currentModelLabel = shortModelLabel(
    effectiveModelSelection,
    enabledChannels,
    channelReadiness.disabled,
  );
  const handoffBusy = handoffState === "waiting_stop" || handoffState === "promoting";
  const hasConversation = classifiedItems.length > 0 || Boolean(liveDelta);

  return (
    <aside
      data-testid="insar-assistant-drawer"
      data-docked="true"
      data-expanded={expanded ? "true" : "false"}
      aria-label={t("panels.hyp3.insarAssistantTitle")}
      className={cn(
        "relative flex h-full shrink-0 flex-col border-l border-sp-line bg-sp-surface overflow-hidden transition-[width] duration-150 ease-out",
        expanded
          ? "w-[480px] max-w-[min(480px,calc(100%-120px))]"
          : "w-[360px] xl:w-[400px] max-w-[min(400px,calc(100%-120px))]",
      )}
    >
      {/* 顶栏：标题 + 步骤徽标 + 临时态 + 工具按钮 */}
      <div
        data-testid="insar-assistant-header"
        className="flex h-10 shrink-0 items-center justify-between gap-1.5 border-b border-sp-line bg-sp-surface px-2.5 select-none"
      >
        <div className="flex min-w-0 items-center gap-1.5">
          <Bot className="h-3.5 w-3.5 text-sp-accent shrink-0" strokeWidth={1.75} />
          <span className="truncate text-xs font-semibold text-sp-text">
            {t("panels.hyp3.insarAssistantTitle")}
          </span>
          <span
            data-testid="insar-assistant-step-badge"
            className="shrink-0 rounded-sp-xs border border-sp-line bg-sp-surface-muted px-1.5 py-0.5 font-mono text-xs font-medium text-sp-text-secondary"
          >
            {stepBadge}
          </span>
          {sessionId && isEphemeral && (
            <span
              data-testid="insar-assistant-ephemeral-badge"
              className="shrink-0 rounded-sp-xs border border-sp-line bg-sp-surface-muted px-1.5 py-0.5 text-xs text-sp-text-muted"
            >
              {t("panels.hyp3.insarAssistantEphemeralBadge")}
            </span>
          )}
        </div>

        <div className="flex shrink-0 items-center gap-0.5">
          <button
            type="button"
            data-testid="insar-assistant-new-chat-btn"
            onClick={handleNewChat}
            title={t("panels.hyp3.insarAssistantNewChatBtn")}
            aria-label={t("panels.hyp3.insarAssistantNewChatBtn")}
            className="flex h-6 w-6 items-center justify-center rounded-sp-xs text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer"
          >
            <Plus className="h-3.5 w-3.5" />
          </button>

          {sessionId && isEphemeral && agentBridge?.sessionsPromote && (
            <button
              type="button"
              data-testid="insar-assistant-save-btn"
              onClick={() => void handleSaveSession()}
              disabled={savingSession}
              title={t("panels.hyp3.insarAssistantSaveBtn")}
              aria-label={t("panels.hyp3.insarAssistantSaveBtn")}
              className="flex h-6 w-6 items-center justify-center rounded-sp-xs text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer disabled:opacity-50"
            >
              <Bookmark className="h-3.5 w-3.5" />
            </button>
          )}

          {agentBridge?.sessionsList && (
            <button
              type="button"
              data-testid="insar-assistant-history-btn"
              onClick={() => void handleToggleHistory()}
              title={t("panels.hyp3.insarAssistantHistoryBtn")}
              aria-label={t("panels.hyp3.insarAssistantHistoryBtn")}
              aria-expanded={historyOpen}
              className={cn(
                "flex h-6 w-6 items-center justify-center rounded-sp-xs cursor-pointer",
                historyOpen
                  ? "bg-sp-hover text-sp-text"
                  : "text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text",
              )}
            >
              <History className="h-3.5 w-3.5" />
            </button>
          )}

          {onOpenFullAgent && (
            <button
              type="button"
              data-testid="insar-assistant-continue-btn"
              onClick={() => void handleContinueInWorkbench()}
              disabled={handoffBusy}
              title={t("panels.hyp3.insarAssistantOpenFullBtn")}
              aria-label={t("panels.hyp3.insarAssistantOpenFullBtn")}
              className="flex h-6 items-center gap-1 rounded-sp-xs px-1.5 text-xs font-medium text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer disabled:opacity-50"
            >
              <CornerUpRight className="h-3 w-3 shrink-0" />
              <span className="hidden xl:inline">
                {handoffBusy
                  ? t("panels.hyp3.insarAssistantContinueBusy")
                  : t("panels.hyp3.insarAssistantContinueBtn")}
              </span>
            </button>
          )}

          <button
            type="button"
            data-testid="insar-assistant-expand-btn"
            onClick={() => setExpanded((v) => !v)}
            title={
              expanded
                ? t("panels.hyp3.insarAssistantRestoreBtn")
                : t("panels.hyp3.insarAssistantExpandBtn")
            }
            aria-label={
              expanded
                ? t("panels.hyp3.insarAssistantRestoreBtn")
                : t("panels.hyp3.insarAssistantExpandBtn")
            }
            className="flex h-6 w-6 items-center justify-center rounded-sp-xs text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer"
          >
            {expanded ? <Minimize2 className="h-3.5 w-3.5" /> : <Maximize2 className="h-3.5 w-3.5" />}
          </button>

          <button
            type="button"
            data-testid="insar-assistant-close-btn"
            onClick={onClose}
            title={t("panels.hyp3.closeLabel")}
            aria-label={t("panels.hyp3.closeLabel")}
            className="flex h-6 w-6 items-center justify-center rounded-sp-xs text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer"
          >
            <PanelRightClose className="h-3.5 w-3.5" />
          </button>
        </div>
      </div>

      {/* 上下文与模型状态条 */}
      <div className="flex shrink-0 items-center justify-between gap-2 border-b border-sp-line bg-sp-surface-muted/60 px-2.5 py-1.5 text-xs">
        <button
          type="button"
          data-testid="insar-assistant-status-capsule"
          data-tone={statusPill.tone}
          onClick={() => setContextAttached((v) => !v)}
          title={
            contextAttached
              ? t("panels.hyp3.insarAssistantDetachContext")
              : t("panels.hyp3.insarAssistantAttachContext")
          }
          className={cn(
            "flex min-w-0 items-center gap-1.5 rounded-sp-xs border px-2 py-0.5 text-left transition-colors cursor-pointer",
            !contextAttached
              ? "border-dashed border-sp-line bg-transparent text-sp-text-muted line-through"
              : statusPill.tone === "warning"
                ? "border-sp-danger-text/30 bg-sp-danger-bg text-sp-danger-text"
                : statusPill.tone === "ready"
                  ? "border-sp-success-text/30 bg-sp-success-bg/70 text-sp-success-text"
                  : "border-sp-line bg-sp-surface text-sp-text-secondary",
          )}
        >
          {statusPill.tone === "warning" ? (
            <AlertTriangle className="h-3 w-3 shrink-0" />
          ) : (
            <CheckCircle2 className="h-3 w-3 shrink-0" />
          )}
          <span className="truncate font-medium">
            {stepBadge} {stepTitle} · {statusPill.label}
          </span>
        </button>

        {currentModelLabel && (
          <span
            data-testid="insar-assistant-model-pill"
            className="shrink-0 truncate max-w-[210px] rounded-sp-xs border border-sp-line bg-sp-surface px-1.5 py-0.5 font-mono text-xs text-sp-text-secondary"
            title={currentModelLabel}
          >
            {currentModelLabel}
          </span>
        )}
      </div>

      {/* 已保存历史会话抽屉 */}
      {historyOpen && (
        <div
          data-testid="insar-assistant-history-popover"
          className="shrink-0 border-b border-sp-line bg-sp-surface-muted/90 px-2.5 py-2 space-y-1.5 max-h-48 overflow-y-auto"
        >
          <div className="flex items-center justify-between text-xs font-medium text-sp-text">
            <span>{t("panels.hyp3.insarAssistantHistoryTitle")}</span>
            <button
              type="button"
              onClick={handleNewChat}
              className="text-xs text-sp-accent hover:underline cursor-pointer"
            >
              {t("panels.hyp3.insarAssistantHistoryNewEphemeral")}
            </button>
          </div>
          {loadingHistory ? (
            <p className="text-xs text-sp-text-muted">
              {t("panels.hyp3.insarAssistantHistoryLoading")}
            </p>
          ) : savedSessions.length === 0 ? (
            <p className="text-xs text-sp-text-muted">
              {t("panels.hyp3.insarAssistantHistoryEmpty")}
            </p>
          ) : (
            <div className="space-y-1">
              {savedSessions.map((sess) => (
                <button
                  key={sess.session_id}
                  type="button"
                  onClick={() => void handleSelectSavedSession(sess)}
                  className={cn(
                    "flex w-full items-center justify-between rounded-sp-xs border px-2 py-1 text-left text-xs cursor-pointer transition-colors",
                    sess.session_id === sessionId
                      ? "border-sp-accent/40 bg-sp-surface text-sp-text font-medium"
                      : "border-sp-line bg-sp-surface/60 text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text",
                  )}
                >
                  <span className="truncate">{sess.title}</span>
                  <ChevronRight className="h-3 w-3 shrink-0 text-sp-text-muted" />
                </button>
              ))}
            </div>
          )}
        </div>
      )}

      {/* 主消息区 */}
      <div className="relative flex-1 min-h-0">
        <div
          ref={scrollRef}
          onScroll={handleScroll}
          data-testid="insar-assistant-messages"
          className="h-full overflow-y-auto px-3 py-3 space-y-3"
        >
          {channelsLoaded && channelReadiness.disabled && (
            <div
              data-testid="insar-assistant-no-model-banner"
              className="rounded-sp-md border border-sp-warning-text/30 bg-sp-warning-bg p-2.5 text-xs space-y-1.5"
            >
              <div className="font-medium text-sp-warning-text">
                {t("panels.hyp3.insarAssistantNoModelTitle")}
              </div>
              {onOpenModelSettings && (
                <button
                  type="button"
                  onClick={onOpenModelSettings}
                  className="inline-flex items-center gap-1 rounded-sp-sm border border-sp-warning-text/40 bg-sp-surface px-2 py-1 text-xs font-medium text-sp-text hover:bg-sp-hover cursor-pointer"
                >
                  {t("panels.hyp3.insarAssistantNoModelAction")}
                </button>
              )}
            </div>
          )}

          {!hasConversation ? (
            <div className="flex flex-col gap-3 pt-2">
              <div className="space-y-1">
                <div className="text-sm font-semibold text-sp-text">
                  {t("panels.hyp3.insarAssistantWelcomeTitle")}
                </div>
                <p className="text-xs text-sp-text-secondary">
                  {t("panels.hyp3.insarAssistantWelcomeSubtitle", {
                    step: `${stepBadge} ${stepTitle}`,
                  })}
                </p>
              </div>
              <div className="flex flex-col gap-1.5">
                {starterPrompts.map((item, idx) => (
                  <button
                    key={`${stepKey}-starter-${idx}`}
                    type="button"
                    data-testid={`insar-assistant-starter-${idx}`}
                    disabled={channelReadiness.disabled || isRunning}
                    onClick={() => void sendMessage(item.prompt)}
                    className="rounded-sp-md border border-sp-line bg-sp-surface-muted/70 px-2.5 py-2 text-left text-xs text-sp-text hover:bg-sp-hover transition-colors cursor-pointer disabled:opacity-50"
                  >
                    {item.label}
                  </button>
                ))}
              </div>
            </div>
          ) : (
            <div className="flex flex-col gap-3">
              {turnGroups.map((group) => {
                const isTurnExpanded =
                  expandedTurns[group.turnKey] ?? group.hasRunningProcess;

                return (
                  <div key={group.turnKey} className="flex flex-col gap-2">
                    {group.userMessage && (
                      <div className="flex justify-end">
                        <div className="max-w-[90%] rounded-sp-md bg-sp-accent-fill px-3 py-2 text-xs leading-relaxed text-sp-accent-ink whitespace-pre-wrap break-words">
                          {group.userMessage.text}
                        </div>
                      </div>
                    )}

                    {group.processItems.length > 0 && (
                      <TurnWorkProcessTree
                        turnKey={group.turnKey}
                        isActive={group.hasRunningProcess}
                        isExpanded={isTurnExpanded}
                        onToggle={() =>
                          setExpandedTurns((prev) => ({
                            ...prev,
                            [group.turnKey]: !isTurnExpanded,
                          }))
                        }
                        startedAtMs={group.startedAtMs}
                        durationMs={group.durationMs}
                        toolStepCount={group.toolStepCount}
                        runningToolHint={group.runningToolHint}
                        liveSummaryPreview={null}
                      >
                        {group.processItems.map((pItem, pIdx) => {
                          if (pItem.kind === "thinking") {
                            return (
                              <AgentThinkingCard
                                key={`think-${group.turnKey}-${pIdx}`}
                                status={pItem.status}
                                thinkingText={pItem.text}
                                startedAtMs={pItem.started_at_ms}
                                durationMs={pItem.thinking_ms}
                                embeddedInTurn
                              />
                            );
                          }
                          if (pItem.kind === "tool_group") {
                            const gKey = `${group.turnKey}-tg-${pIdx}`;
                            return (
                              <AgentToolGroupCard
                                key={gKey}
                                item={pItem}
                                headless
                                isExpanded={expandedToolGroups[gKey] ?? false}
                                onToggleExpand={() =>
                                  setExpandedToolGroups((prev) => ({
                                    ...prev,
                                    [gKey]: !(prev[gKey] ?? false),
                                  }))
                                }
                              />
                            );
                          }
                          if (pItem.kind === "plan_card") {
                            const planItem = pItem as StreamPlanCardItem;
                            return (
                              <AgentPlanCard
                                key={`plan-${planItem.plan_id}-${pIdx}`}
                                item={planItem}
                              />
                            );
                          }
                          return null;
                        })}
                      </TurnWorkProcessTree>
                    )}

                    {group.confirmItems.map((cItem) => {
                      const cIdx = classifiedItems.indexOf(cItem);
                      const subsequent = cIdx >= 0 ? classifiedItems.slice(cIdx + 1) : [];
                      const terminalProg = findTerminalProgressForPlan(subsequent, cItem.plan_id);
                      return (
                        <AgentConfirmCard
                          key={`confirm-${cItem.plan_id}`}
                          item={cItem}
                          subsequentProgress={terminalProg}
                          onApprove={(planId, snapshot, outputDir) =>
                            void handleApprovePlan(planId, snapshot, outputDir)
                          }
                          onReject={(planId) => void handleRejectPlan(planId)}
                        />
                      );
                    })}

                    {group.finalReplies.map((reply, rIdx) => {
                      const replyText =
                        reply.kind === "conclusion" || reply.kind === "message" ? reply.text : "";
                      const suggestionBlocks = parseInsarParamSuggestions(replyText);
                      return (
                        <div
                          key={`reply-${group.turnKey}-${rIdx}`}
                          data-testid="insar-assistant-reply"
                          className="min-w-0 text-xs leading-relaxed text-sp-text"
                        >
                          <AgentMarkdownRenderer content={replyText} />
                          {suggestionBlocks.map((block) => {
                            const cardKey = `${group.turnKey}-${rIdx}-${block.id}`;
                            return (
                              <InsarParamSuggestionCard
                                key={cardKey}
                                block={block}
                                currentParams={currentParams}
                                applied={Boolean(appliedParamCardIds[cardKey])}
                                onApply={(b) => handleApplySuggestionBlock(cardKey, b)}
                              />
                            );
                          })}
                        </div>
                      );
                    })}

                    {group.errorItems.map((eItem, eIdx) => {
                      if (eItem.kind !== "error") return null;
                      const wording =
                        eItem.code === "cancelled"
                          ? errorCancelledWording("cancelled")
                          : explainErrorCode(eItem.code) ?? eItem.message_zh;
                      return (
                        <div
                          key={`err-${group.turnKey}-${eIdx}`}
                          className="rounded-sp-md border border-sp-danger-text/30 bg-sp-danger-bg px-2.5 py-2 text-xs text-sp-danger-text space-y-1.5"
                        >
                          <div>{wording}</div>
                          {lastUserMessage && !isRunning && (
                            <button
                              type="button"
                              onClick={() => void sendMessage(lastUserMessage)}
                              className="inline-flex items-center gap-1 rounded-sp-xs border border-sp-danger-text/35 bg-sp-surface px-2 py-0.5 text-xs font-medium text-sp-text hover:bg-sp-hover cursor-pointer"
                            >
                              <RotateCcw className="h-3 w-3" />
                              {t("panels.hyp3.insarAssistantRetryBtn")}
                            </button>
                          )}
                        </div>
                      );
                    })}
                  </div>
                );
              })}

              {isRunning && liveDelta && (
                <div className="flex flex-col gap-2">
                  {liveDelta.thinkingText.trim().length > 0 ? (
                    <AgentThinkingCard
                      status={liveDelta.thinkingStatus === "thinking" ? "thinking" : "done"}
                      thinkingText={liveDelta.thinkingText}
                      embeddedInTurn={false}
                    />
                  ) : !liveDelta.assistantText ? (
                    <div className="flex items-center gap-1.5 text-xs text-sp-text-muted">
                      <Bot className="h-3.5 w-3.5 animate-pulse text-sp-accent" />
                      <span>{t("panels.hyp3.insarAssistantThinking")}</span>
                    </div>
                  ) : null}
                  {liveDelta.assistantText.trim().length > 0 && (
                    <div className="text-xs leading-relaxed text-sp-text">
                      <AgentMarkdownRenderer content={liveDelta.assistantText} />
                    </div>
                  )}
                </div>
              )}
            </div>
          )}
        </div>

        {!atBottom && hasConversation && (
          <button
            type="button"
            onClick={scrollToBottom}
            title={t("panels.hyp3.insarAssistantJumpBottom")}
            aria-label={t("panels.hyp3.insarAssistantJumpBottom")}
            className="absolute bottom-2 right-3 flex h-7 w-7 items-center justify-center rounded-full border border-sp-line bg-sp-surface shadow-sm text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer"
          >
            <ArrowDown className="h-3.5 w-3.5" />
          </button>
        )}
      </div>

      {actionError && (
        <div
          data-testid="insar-assistant-action-error"
          className="flex shrink-0 items-center justify-between gap-2 border-t border-sp-danger-text/25 bg-sp-danger-bg px-2.5 py-1.5 text-xs text-sp-danger-text"
        >
          <span className="min-w-0 truncate">{actionError}</span>
          <button
            type="button"
            onClick={() => setActionError(null)}
            className="shrink-0 p-0.5 hover:opacity-75 cursor-pointer"
          >
            <X className="h-3 w-3" />
          </button>
        </div>
      )}

      {/* 底部输入栏 + 模型选择器 */}
      <div className="shrink-0 border-t border-sp-line bg-sp-surface p-2.5 space-y-2">
        <div className="rounded-sp-md border border-sp-line bg-sp-surface-muted/50 focus-within:border-sp-accent/60 transition-colors">
          <textarea
            ref={textareaRef}
            data-testid="insar-assistant-input"
            rows={2}
            value={inputText}
            onChange={(e) => setInputText(e.target.value)}
            onCompositionStart={() => setIsComposing(true)}
            onCompositionEnd={() => setIsComposing(false)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && !e.shiftKey && !isComposing) {
                e.preventDefault();
                if (canSend) void sendMessage(inputText);
              }
            }}
            placeholder={t("panels.hyp3.insarAssistantInputPlaceholder")}
            className="w-full resize-none bg-transparent px-2.5 pt-2 pb-1 text-xs text-sp-text placeholder:text-sp-text-muted focus:outline-none"
          />
          <div className="flex items-center justify-between gap-2 px-2 pb-1.5">
            <div className="min-w-0 flex-1">
              <AgentModelPicker
                channels={enabledChannels}
                sessionId={sessionId}
                ready={channelReadiness.ready}
                compact
                isolateGlobal
                onChange={handleModelChange}
                onGoSettings={onOpenModelSettings}
              />
            </div>
            {isRunning ? (
              <button
                type="button"
                data-testid="insar-assistant-stop-btn"
                onClick={() => void handleStop()}
                title={t("panels.hyp3.insarAssistantStopBtn")}
                aria-label={t("panels.hyp3.insarAssistantStopBtn")}
                className="flex h-7 w-7 shrink-0 items-center justify-center rounded-sp-sm bg-sp-danger-bg text-sp-danger-text hover:opacity-85 cursor-pointer"
              >
                <Square className="h-3 w-3 fill-current" />
              </button>
            ) : (
              <button
                type="button"
                data-testid="insar-assistant-send-btn"
                disabled={isRunning || channelReadiness.disabled}
                onClick={() => {
                  if (canSend) void sendMessage(inputText);
                }}
                title={t("panels.hyp3.insarAssistantSendBtn")}
                aria-label={t("panels.hyp3.insarAssistantSendBtn")}
                className={cn(
                  "flex h-7 w-7 shrink-0 items-center justify-center rounded-sp-sm bg-sp-accent-fill text-sp-accent-ink hover:opacity-90 disabled:opacity-40 cursor-pointer disabled:cursor-not-allowed",
                  !canSend && "opacity-45",
                )}
              >
                <Send className="h-3.5 w-3.5" />
              </button>
            )}
          </div>
        </div>
      </div>
    </aside>
  );
}
