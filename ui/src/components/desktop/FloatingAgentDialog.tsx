import { useCallback, useEffect, useMemo, useRef, useState, type RefObject } from "react";
import {
  AlertTriangle,
  ArrowDown,
  ArrowUp,
  Bot,
  Clock,
  Maximize2,
  Minimize2,
  Paperclip,
  Plus,
  RotateCcw,
  Square,
  X,
} from "lucide-react";
import { useI18n } from "@/i18n";
import { cn } from "@/lib/utils";
import { getDesktopShellBridge } from "@/lib/desktopShellBridge";
import { subscribeDesktopHostEvent } from "@/lib/desktopHostEvents";
import type {
  AgentChannelView,
  AgentLiveDeltaPayload,
  AgentSessionSummary,
  AgentStreamEvent,
  DesktopAgentBridge,
  AgentDisabledItems,
} from "@/shell/api/agentBridgeTypes";
import type {
  AgentInsarLiveContextSnapshot,
  AgentModelSelection,
} from "@/lib/generated/v3-contracts";
import {
  buildSendContext,
  channelReadinessFromViews,
  classifyStreamEvents,
} from "@/shell/api/agentStreamLogic";
import {
  channelHasUsableModel,
  filterEnabledChannelGroups,
  groupChannelModels,
  isOfficialChannelId,
  parseStoredModelSelection,
  resolveEffectiveModelSelection,
} from "@/shell/api/channelModels";
import { subscribeChannelsChanged } from "@/shell/api/agentChannelsEvents";
import {
  CHANNEL_PREFERENCES_CHANGED_EVENT,
  loadDisabledChannelModels,
  loadDisabledProviders,
} from "@/lib/channelPreferences";
import { AgentMarkdownRenderer } from "./agent/AgentMarkdownRenderer";
import { AgentModelPicker } from "./AgentModelPicker";
import {
  createImeEnterGuardState,
  onImeCompositionEnd,
  onImeCompositionStart,
  onImeKeyUp,
  shouldBlockKeyDownForIme,
} from "./agent/imeEnterGuard";

export type FloatingAgentBridgeSlice = Pick<
  DesktopAgentBridge,
  "channelsGet" | "disabledItemsGet" | "sessionsCreate" | "send" | "streamPoll" | "runCancel"
> & {
  /** Optional so geometry/test harnesses can use a minimal override; the real bridge always provides them. */
  sessionsPromote?: DesktopAgentBridge["sessionsPromote"];
  sessionsList?: DesktopAgentBridge["sessionsList"];
};

/** Production snapshots expose separate Earthdata and MintPy readiness flags. */
function insarSnapshotReadiness(
  insarContext: FloatingAgentDialogProps["insarContext"],
): boolean | null {
  const readiness = insarContext?.readiness;
  if (
    !readiness ||
    typeof readiness.earthdata_ready !== "boolean" ||
    typeof readiness.mintpy_ready !== "boolean"
  ) {
    return null;
  }
  return readiness.earthdata_ready && readiness.mintpy_ready;
}

export interface FloatingAgentDialogProps {
  moduleTitle: string;
  contextBadge: string;
  /** Read-only process snapshot forwarded as `insar_context` on every send. */
  insarContext?: AgentInsarLiveContextSnapshot | null;
  quickPrompts: readonly string[];
  onOpenModelSettings?: () => void;
  onOpenFullAgent?: (sessionId?: string | null) => void;
  agentBridgeOverride?: FloatingAgentBridgeSlice | null;
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
  hideTrigger?: boolean;
  anchor?: "bottom-right" | "top-right";
  triggerRef?: RefObject<HTMLElement | null>;
}

interface CompanionMessage {
  id: string;
  role: "user" | "assistant" | "error";
  text: string;
  runId?: string;
  retryText?: string;
}

interface PendingBoot {
  promise: Promise<string | null>;
  settle: (sessionId: string | null) => void;
}

type FloatingSessionPhase = "idle_draft" | "active_ephemeral" | "persisted";

const NEAR_BOTTOM_THRESHOLD_PX = 80;
const MAX_COMPOSER_HEIGHT_PX = 112;
const MODEL_SELECTION_STORAGE_KEY = "eostage.agent.modelSelection";
const MODEL_SELECTION_SYNC_EVENT = "eostage:agent-model-selection-sync";
const DEFAULT_BOOT_WAIT_TIMEOUT_MS = 15_000;

let bootWaitTimeoutMs = DEFAULT_BOOT_WAIT_TIMEOUT_MS;

/** Test seam: shorten the Continue boot wait so the timeout recovery path stays observable. */
export function setFloatingAgentBootWaitTimeoutForTest(ms: number | null): void {
  bootWaitTimeoutMs =
    typeof ms === "number" && Number.isFinite(ms) && ms > 0 ? ms : DEFAULT_BOOT_WAIT_TIMEOUT_MS;
}

function getReadableError(err: unknown): string {
  if (err instanceof Error && err.message) return err.message;
  if (typeof err === "string" && err.trim()) return err;
  return "Unknown error";
}

function readStoredModelSelection(): AgentModelSelection | null {
  if (typeof window === "undefined") return null;
  try {
    return parseStoredModelSelection(window.localStorage.getItem(MODEL_SELECTION_STORAGE_KEY));
  } catch {
    return null;
  }
}

/**
 * The picker persists every choice to localStorage without broadcasting, so the
 * snapshot is the single source of truth for sends. Read it fresh whenever we
 * probe readiness or send, so a model changed on another interface cannot leave
 * a stale in-memory selection behind.
 */
function readLatestModelSelection(previous: AgentModelSelection | null): AgentModelSelection | null {
  return readStoredModelSelection() ?? previous;
}

function waitForPendingBoot(
  promise: Promise<string | null>,
): Promise<{ sessionId: string | null; timedOut: boolean }> {
  return new Promise((resolve) => {
    let settled = false;
    const timer = setTimeout(() => {
      if (settled) return;
      settled = true;
      resolve({ sessionId: null, timedOut: true });
    }, bootWaitTimeoutMs);
    const finish = (sessionId: string | null, timedOut: boolean) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      resolve({ sessionId, timedOut });
    };
    promise.then(
      (sessionId) => finish(sessionId, false),
      () => finish(null, false),
    );
  });
}

/**
 * Resolve the model actually sent. Stale/disabled persisted choices coerce to the
 * first usable model (mirroring the picker and the Rust guest allowlist); custom
 * ready channels fall back to their configured channel model so `model` is explicit.
 */
function resolveFloatingSendModel(
  channels: readonly AgentChannelView[],
  selection: AgentModelSelection | null,
): AgentModelSelection | null {
  const resolved = resolveEffectiveModelSelection(channels, selection);
  if (resolved) return resolved;
  const groups = groupChannelModels(channels);
  const group =
    groups.find((item) => item.channel.is_default && channelHasUsableModel(item.channel)) ??
    groups.find((item) => channelHasUsableModel(item.channel));
  if (!group) return null;
  // Official guest channels deliberately send no model so the backend uses its free default.
  if (isOfficialChannelId(group.channel.id) && !group.channel.key_ready) return null;
  const channelModel = group.channel.model?.trim();
  const modelId =
    channelModel && group.models.some((model) => model.id === channelModel)
      ? channelModel
      : group.models[0]?.id;
  return modelId ? { channel_id: group.channel.id, model_id: modelId } : null;
}

export function FloatingAgentDialog({
  moduleTitle,
  contextBadge,
  insarContext = null,
  quickPrompts,
  onOpenModelSettings,
  onOpenFullAgent,
  agentBridgeOverride,
  open: controlledOpen,
  onOpenChange,
  hideTrigger = false,
  anchor = "top-right",
  triggerRef,
}: FloatingAgentDialogProps) {
  const { t } = useI18n();
  const [internalOpen, setInternalOpen] = useState(false);
  const open = controlledOpen ?? internalOpen;
  const setOpen = useCallback(
    (next: boolean) => {
      if (onOpenChange) {
        onOpenChange(next);
      } else {
        setInternalOpen(next);
      }
    },
    [onOpenChange],
  );

  const [expanded, setExpanded] = useState(false);
  const [draft, setDraft] = useState("");

  const [checkingChannels, setCheckingChannels] = useState(false);
  const [channelReady, setChannelReady] = useState<boolean | null>(null);
  const [channelReason, setChannelReason] = useState<string>("");
  const [channelViews, setChannelViews] = useState<AgentChannelView[]>([]);
  const [modelSelection, setModelSelection] = useState<AgentModelSelection | null>(() =>
    readStoredModelSelection(),
  );

  const [sessionId, setSessionId] = useState<string | null>(null);
  const [phase, setPhase] = useState<FloatingSessionPhase>("idle_draft");
  const [messages, setMessages] = useState<CompanionMessage[]>([]);
  const [sending, setSending] = useState(false);
  const [activeRunId, setActiveRunId] = useState<string | null>(null);
  const [streamingAssistantText, setStreamingAssistantText] = useState<string>("");
  const [showJumpToBottom, setShowJumpToBottom] = useState(false);
  const [handoffBusy, setHandoffBusy] = useState(false);
  const [savingSession, setSavingSession] = useState(false);
  const [historyOpen, setHistoryOpen] = useState(false);
  const [historyLoading, setHistoryLoading] = useState(false);
  const [savedSessions, setSavedSessions] = useState<AgentSessionSummary[]>([]);
  const [actionError, setActionError] = useState<string | null>(null);

  const mountedRef = useRef(true);
  const openRef = useRef(open);
  openRef.current = open;
  const sessionGenRef = useRef(0);
  const handoffGenRef = useRef(0);
  const sessionIdRef = useRef<string | null>(null);
  sessionIdRef.current = sessionId;
  const phaseRef = useRef<FloatingSessionPhase>("idle_draft");
  const channelProbeGenRef = useRef(0);
  const historyLoadGenRef = useRef(0);
  const channelReadyRef = useRef<boolean | null>(null);
  const channelViewsRef = useRef<AgentChannelView[]>([]);
  const modelSelectionRef = useRef<AgentModelSelection | null>(modelSelection);
  modelSelectionRef.current = modelSelection;
  const pollTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const cursorRef = useRef<number>(0);
  const rawEventsRef = useRef<AgentStreamEvent[]>([]);
  const optimisticUsersRef = useRef<Array<{ runId?: string; text: string }>>([]);
  const lastSubmittedTextRef = useRef<string>("");
  const sendAttemptSeqRef = useRef(0);
  const inFlightSendTokenRef = useRef<number | null>(null);
  const abortedSendTokensRef = useRef<Set<number>>(new Set());
  const pendingBootRef = useRef<PendingBoot | null>(null);
  const activeRunIdRef = useRef<string | null>(null);

  const dialogRef = useRef<HTMLDivElement | null>(null);
  const internalTriggerRef = useRef<HTMLButtonElement | null>(null);
  const shouldRestoreTriggerFocusRef = useRef(false);
  const scrollContainerRef = useRef<HTMLDivElement | null>(null);
  const messagesEndRef = useRef<HTMLDivElement | null>(null);
  const isNearBottomRef = useRef(true);
  const textareaRef = useRef<HTMLTextAreaElement | null>(null);
  const imeGuardRef = useRef(createImeEnterGuardState());

  const setSessionPhase = useCallback((next: FloatingSessionPhase) => {
    phaseRef.current = next;
    setPhase(next);
  }, []);

  const stopPolling = useCallback(() => {
    if (pollTimerRef.current) {
      clearTimeout(pollTimerRef.current);
      pollTimerRef.current = null;
    }
  }, []);

  const resolveBridge = useCallback((): FloatingAgentBridgeSlice | null => {
    if (agentBridgeOverride) return agentBridgeOverride;
    try {
      const b = getDesktopShellBridge();
      return b?.agent ?? null;
    } catch {
      return null;
    }
  }, [agentBridgeOverride]);

  const setActiveRun = useCallback((runId: string | null) => {
    activeRunIdRef.current = runId;
    setActiveRunId(runId);
  }, []);

  /** Aborts the in-flight send token and cancels the live run so a transition never orphans it. */
  const cancelRunForTransition = useCallback((): string | null => {
    if (inFlightSendTokenRef.current !== null) {
      abortedSendTokensRef.current.add(inFlightSendTokenRef.current);
      inFlightSendTokenRef.current = null;
    }
    const runId = activeRunIdRef.current;
    activeRunIdRef.current = null;
    setActiveRunId(null);
    if (!runId) return null;
    const bridge = resolveBridge();
    if (bridge) {
      void bridge.runCancel(runId).catch(() => {});
    }
    return runId;
  }, [resolveBridge]);

  /** Always resolves the boot promise so Continue can never hang on a stale first send. */
  const settlePendingBoot = useCallback((sessionId: string | null) => {
    const pending = pendingBootRef.current;
    pendingBootRef.current = null;
    pending?.settle(sessionId);
  }, []);

  const closeAndRestoreFocus = useCallback(() => {
    handoffGenRef.current += 1;
    setHandoffBusy(false);
    setHistoryOpen(false);
    settlePendingBoot(null);
    cancelRunForTransition();
    shouldRestoreTriggerFocusRef.current = true;
    setOpen(false);
    const externalTrigger = triggerRef?.current;
    if (externalTrigger && typeof externalTrigger.focus === "function") {
      externalTrigger.focus({ preventScroll: true });
      shouldRestoreTriggerFocusRef.current = false;
    }
  }, [cancelRunForTransition, setOpen, settlePendingBoot, triggerRef]);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      sessionGenRef.current += 1;
      handoffGenRef.current += 1;
      channelProbeGenRef.current += 1;
      historyLoadGenRef.current += 1;
      if (inFlightSendTokenRef.current !== null) {
        abortedSendTokensRef.current.add(inFlightSendTokenRef.current);
        inFlightSendTokenRef.current = null;
      }
      const pending = pendingBootRef.current;
      pendingBootRef.current = null;
      pending?.settle(null);
      const runId = activeRunIdRef.current;
      activeRunIdRef.current = null;
      if (runId) {
        // Unmounting is a transition too: a scratch run must be cancelled, not orphaned.
        try {
          void resolveBridge()?.runCancel(runId).catch(() => {});
        } catch {
          /* Bridge teardown is best effort. */
        }
      }
      stopPolling();
    };
  }, [resolveBridge, stopPolling]);

  // Focus composer textarea on open without scrolling; invalidate pending handoff & restore trigger focus on close
  useEffect(() => {
    if (open) {
      shouldRestoreTriggerFocusRef.current = false;
      const el = textareaRef.current;
      if (el && !el.disabled && typeof el.focus === "function") {
        el.focus({ preventScroll: true });
      }
      return;
    }
    handoffGenRef.current += 1;
    setHandoffBusy(false);
    setHistoryOpen(false);
    if (shouldRestoreTriggerFocusRef.current) {
      shouldRestoreTriggerFocusRef.current = false;
      const target = triggerRef?.current ?? internalTriggerRef.current;
      if (target && typeof target.focus === "function") {
        target.focus({ preventScroll: true });
      }
    }
  }, [open, triggerRef]);

  // Scoped Escape handling: ignore defaultPrevented, IME composition, and external modal dialogs
  useEffect(() => {
    if (!open) return;
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || e.defaultPrevented) return;
      if (imeGuardRef.current.isComposing || e.isComposing || e.keyCode === 229) {
        return;
      }
      const dialogEl = dialogRef.current;
      if (!dialogEl) return;

      // Do not intercept Escape when an external modal dialog is open on top
      const externalModals = document.querySelectorAll('[role="dialog"][aria-modal="true"]');
      for (let i = 0; i < externalModals.length; i += 1) {
        const modal = externalModals[i];
        if (modal && modal !== dialogEl && !dialogEl.contains(modal)) {
          return;
        }
      }

      const active = document.activeElement;
      const triggerEl = triggerRef?.current ?? internalTriggerRef.current;
      const focusInsideCompanion =
        (active && dialogEl.contains(active)) ||
        (active && triggerEl && triggerEl.contains(active)) ||
        active === document.body ||
        active === null;
      if (!focusInsideCompanion) return;

      e.preventDefault();
      e.stopPropagation();
      closeAndRestoreFocus();
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [closeAndRestoreFocus, open, triggerRef]);

  // Auto-grow composer textarea smoothly between 1 and 5 rows
  useEffect(() => {
    const el = textareaRef.current;
    if (!el) return;
    el.style.height = "auto";
    const nextHeight = Math.min(el.scrollHeight, MAX_COMPOSER_HEIGHT_PX);
    el.style.height = `${Math.max(nextHeight, 22)}px`;
  }, [draft, open]);

  const probeChannels = useCallback(async () => {
    const probeGen = (channelProbeGenRef.current += 1);
    channelReadyRef.current = null;
    setChannelReady(null);
    setCheckingChannels(true);
    const bridge = resolveBridge();
    if (!bridge) {
      if (mountedRef.current && probeGen === channelProbeGenRef.current) {
        channelReadyRef.current = false;
        setChannelReady(false);
        setChannelReason(t("panels.hyp3.floatingAgentNoModelTitle"));
        channelViewsRef.current = [];
        setChannelViews([]);
        setCheckingChannels(false);
      }
      return;
    }
    try {
      const [views, remoteDisabled] = await Promise.all([
        bridge.channelsGet(),
        bridge.disabledItemsGet?.().catch(() => null) ?? Promise.resolve(null),
      ]);
      if (!mountedRef.current || probeGen !== channelProbeGenRef.current) return;
      const disabledProviders = loadDisabledProviders();
      const disabledModelsByChannel: Record<string, Record<string, boolean>> = {};
      for (const channel of views) {
        disabledModelsByChannel[channel.id] = loadDisabledChannelModels(channel.id);
      }
      const remote: AgentDisabledItems | null = remoteDisabled ?? null;
      for (const id of remote?.disabled_providers ?? []) disabledProviders[id] = true;
      for (const key of remote?.disabled_models ?? []) {
        const separator = key.indexOf("::");
        if (separator <= 0) continue;
        const channelId = key.slice(0, separator);
        const modelId = key.slice(separator + 2);
        disabledModelsByChannel[channelId] ??= {};
        disabledModelsByChannel[channelId][modelId] = true;
      }
      const enabledViews: AgentChannelView[] = filterEnabledChannelGroups(
        views,
        disabledProviders,
        disabledModelsByChannel,
      ).map((group) => ({
        ...group.channel,
        model: group.models.some((model) => model.id === group.channel.model)
          ? group.channel.model
          : group.models[0].id,
        models: group.models,
      }));
      const readiness = channelReadinessFromViews(enabledViews);
      channelReadyRef.current = readiness.ready;
      setChannelReady(readiness.ready);
      setChannelReason(readiness.reason_zh || "");
      channelViewsRef.current = enabledViews;
      setChannelViews(enabledViews);
      // Auto-fallback: read the persisted choice fresh (another interface may have
      // changed it without broadcasting) and coerce a now-disabled one to the first
      // usable model.
      const latestSelection = readLatestModelSelection(modelSelectionRef.current);
      const fallback = resolveFloatingSendModel(enabledViews, latestSelection);
      modelSelectionRef.current = fallback;
      setModelSelection(fallback);
    } catch (err) {
      if (!mountedRef.current || probeGen !== channelProbeGenRef.current) return;
      channelReadyRef.current = false;
      setChannelReady(false);
      setChannelReason(getReadableError(err));
      channelViewsRef.current = [];
      setChannelViews([]);
    } finally {
      if (mountedRef.current && probeGen === channelProbeGenRef.current) {
        setCheckingChannels(false);
      }
    }
  }, [resolveBridge, t]);

  useEffect(() => {
    if (!open) return;
    const refresh = () => void probeChannels();
    const unsubscribe = subscribeChannelsChanged(refresh);
    window.addEventListener(CHANNEL_PREFERENCES_CHANGED_EVENT, refresh);
    window.addEventListener("agent:channels-updated", refresh);
    window.addEventListener("eostage-host:agent:channels-updated", refresh);
    refresh();
    return () => {
      unsubscribe();
      window.removeEventListener(CHANNEL_PREFERENCES_CHANGED_EVENT, refresh);
      window.removeEventListener("agent:channels-updated", refresh);
      window.removeEventListener("eostage-host:agent:channels-updated", refresh);
    };
  }, [open, probeChannels]);

  // External model switches (e.g. settings fallback) must update the send payload.
  useEffect(() => {
    const onExternalSync = (ev: Event) => {
      const detail = (
        ev as CustomEvent<{ sessionKey?: string; selection?: AgentModelSelection | null }>
      ).detail;
      if (!detail) return;
      const next = detail.selection ?? null;
      modelSelectionRef.current = next;
      setModelSelection(next);
    };
    const onStorage = (ev: StorageEvent) => {
      if (ev.key !== MODEL_SELECTION_STORAGE_KEY) return;
      const next = parseStoredModelSelection(ev.newValue);
      modelSelectionRef.current = next;
      setModelSelection(next);
    };
    window.addEventListener(MODEL_SELECTION_SYNC_EVENT, onExternalSync);
    window.addEventListener("storage", onStorage);
    return () => {
      window.removeEventListener(MODEL_SELECTION_SYNC_EVENT, onExternalSync);
      window.removeEventListener("storage", onStorage);
    };
  }, []);

  // Reopening the floating window re-reads the persisted picker choice, so the
  // pill and the next send can never disagree with a cross-interface switch.
  useEffect(() => {
    if (!open) return;
    const latest = readStoredModelSelection();
    modelSelectionRef.current = latest;
    setModelSelection(latest);
  }, [open]);

  const scrollToBottom = useCallback((smooth = false) => {
    isNearBottomRef.current = true;
    setShowJumpToBottom(false);
    const container = scrollContainerRef.current;
    if (container && typeof container.scrollTo === "function") {
      container.scrollTo({
        top: container.scrollHeight,
        behavior: smooth ? "smooth" : "auto",
      });
    } else {
      messagesEndRef.current?.scrollIntoView?.({ block: "end" });
    }
  }, []);

  const handleCanvasScroll = useCallback(() => {
    const el = scrollContainerRef.current;
    if (!el) return;
    const distance = el.scrollHeight - el.scrollTop - el.clientHeight;
    const nearBottom = distance <= NEAR_BOTTOM_THRESHOLD_PX;
    isNearBottomRef.current = nearBottom;
    setShowJumpToBottom(!nearBottom);
  }, []);

  useEffect(() => {
    if (!open || !isNearBottomRef.current) return;
    scrollToBottom(false);
  }, [messages.length, streamingAssistantText, open, scrollToBottom]);

  useEffect(() => {
    if (!open) return;
    const container = scrollContainerRef.current;
    if (!container || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(() => handleCanvasScroll());
    observer.observe(container);
    handleCanvasScroll();
    return () => observer.disconnect();
  }, [expanded, handleCanvasScroll, messages.length, open, streamingAssistantText]);

  // Listen for live token streaming events when running inside desktop shell
  useEffect(() => {
    if (!sessionId) return;
    const activeGen = sessionGenRef.current;
    const unsub = subscribeDesktopHostEvent<AgentLiveDeltaPayload>(
      "agent:live-delta",
      (payload) => {
        if (activeGen !== sessionGenRef.current) return;
        if (!payload || payload.session_id !== sessionId) return;
        if (payload.kind === "text" && payload.delta) {
          setStreamingAssistantText((prev) => prev + payload.delta);
        }
      },
    );
    return () => {
      unsub?.();
    };
  }, [sessionId]);

  const syncFromEvents = useCallback(
    (incoming: AgentStreamEvent[], trackedRunId: string | null, gen: number): boolean => {
      if (!mountedRef.current || gen !== sessionGenRef.current) return true;

      if (incoming.length > 0) {
        const seenSeq = new Set(rawEventsRef.current.map((e) => e.seq));
        for (const ev of incoming) {
          if (!seenSeq.has(ev.seq)) {
            rawEventsRef.current.push(ev);
          }
        }
      }

      const classified = classifyStreamEvents(rawEventsRef.current);
      const nextMsgs: CompanionMessage[] = [];
      let foundTerminalForRun = false;

      for (const item of classified) {
        if (item.kind === "message") {
          if (item.role === "user") {
            const matchedOpt = optimisticUsersRef.current.find(
              (o) => (trackedRunId && o.runId === trackedRunId) || item.text.endsWith(o.text),
            );
            // WS3: the user bubble only ever shows the user's own words; context
            // travels as `insar_context`, never as a text prefix.
            nextMsgs.push({
              id: `msg-${item.seq}`,
              role: "user",
              text: matchedOpt ? matchedOpt.text : item.text,
              runId: item.run_id,
            });
          } else if (item.text.trim()) {
            nextMsgs.push({
              id: `msg-${item.seq}`,
              role: "assistant",
              text: item.text,
              runId: item.run_id,
            });
            if (trackedRunId && item.run_id === trackedRunId) {
              foundTerminalForRun = true;
            }
          }
        } else if (item.kind === "conclusion") {
          if (item.text.trim()) {
            nextMsgs.push({
              id: `conc-${item.seq}`,
              role: "assistant",
              text: item.text,
              runId: item.run_id,
            });
          }
          if (!trackedRunId || item.run_id === trackedRunId) {
            foundTerminalForRun = true;
          }
        } else if (item.kind === "error") {
          nextMsgs.push({
            id: `err-${item.seq}`,
            role: "error",
            text: item.message_zh || item.code || "Execution failed",
            runId: item.run_id,
            retryText: lastSubmittedTextRef.current || undefined,
          });
          if (!trackedRunId || item.run_id === trackedRunId) {
            foundTerminalForRun = true;
          }
        }
      }

      // Preserve any unsynced optimistic user message until host echoes it
      for (const opt of optimisticUsersRef.current) {
        const alreadyPresent = nextMsgs.some(
          (m) =>
            m.role === "user" &&
            ((opt.runId && m.runId === opt.runId) || m.text === opt.text),
        );
        if (!alreadyPresent) {
          nextMsgs.push({
            id: `opt-${opt.runId ?? opt.text}`,
            role: "user",
            text: opt.text,
            runId: opt.runId,
          });
        }
      }

      if (mountedRef.current && gen === sessionGenRef.current) {
        setMessages(nextMsgs);
        if (foundTerminalForRun) {
          setStreamingAssistantText("");
        }
      }
      return foundTerminalForRun;
    },
    [],
  );

  const schedulePoll = useCallback(
    (targetSessionId: string, trackedRunId: string, attemptsLeft: number, gen: number) => {
      stopPolling();
      if (attemptsLeft <= 0 || !mountedRef.current || gen !== sessionGenRef.current) {
        if (mountedRef.current && gen === sessionGenRef.current) {
          setSending(false);
          setActiveRun(null);
        }
        return;
      }
      pollTimerRef.current = setTimeout(async () => {
        const bridge = resolveBridge();
        if (!bridge || !mountedRef.current || gen !== sessionGenRef.current) return;
        try {
          const page = await bridge.streamPoll(targetSessionId, cursorRef.current);
          if (!mountedRef.current || gen !== sessionGenRef.current) return;
          if (typeof page.cursor === "number" && page.cursor > cursorRef.current) {
            cursorRef.current = page.cursor;
          }
          const done = syncFromEvents(page.events ?? [], trackedRunId, gen);
          if (done) {
            if (mountedRef.current && gen === sessionGenRef.current) {
              setSending(false);
              setActiveRun(null);
            }
            return;
          }
        } catch {
          // Continue bounded retry
        }
        if (mountedRef.current && gen === sessionGenRef.current) {
          schedulePoll(targetSessionId, trackedRunId, attemptsLeft - 1, gen);
        }
      }, 450);
    },
    [resolveBridge, setActiveRun, stopPolling, syncFromEvents],
  );

  const handleResetChat = useCallback(() => {
    sessionGenRef.current += 1;
    handoffGenRef.current += 1;
    historyLoadGenRef.current += 1;
    settlePendingBoot(null);
    cancelRunForTransition();
    sessionIdRef.current = null;
    phaseRef.current = "idle_draft";
    stopPolling();
    setSessionId(null);
    setSessionPhase("idle_draft");
    setMessages([]);
    setSending(false);
    setHandoffBusy(false);
    setSavingSession(false);
    setHistoryOpen(false);
    setHistoryLoading(false);
    setActionError(null);
    setStreamingAssistantText("");
    setShowJumpToBottom(false);
    isNearBottomRef.current = true;
    cursorRef.current = 0;
    rawEventsRef.current = [];
    optimisticUsersRef.current = [];
    lastSubmittedTextRef.current = "";
  }, [cancelRunForTransition, setSessionPhase, settlePendingBoot, stopPolling]);

  const handleStopRun = useCallback(async () => {
    sessionGenRef.current += 1;
    handoffGenRef.current += 1;
    settlePendingBoot(null);
    cancelRunForTransition();
    stopPolling();
    setSending(false);
    setHandoffBusy(false);
  }, [cancelRunForTransition, settlePendingBoot, stopPolling]);

  const refreshSavedSessions = useCallback(async () => {
    const bridge = resolveBridge();
    if (!bridge?.sessionsList) return;
    const gen = historyLoadGenRef.current;
    setHistoryLoading(true);
    try {
      const list = await bridge.sessionsList({ includeEphemeral: false });
      if (!mountedRef.current || gen !== historyLoadGenRef.current) return;
      setSavedSessions(list.filter((item) => item.ephemeral !== true));
    } catch (err) {
      if (!mountedRef.current || gen !== historyLoadGenRef.current) return;
      setActionError(getReadableError(err));
    } finally {
      if (mountedRef.current && gen === historyLoadGenRef.current) {
        setHistoryLoading(false);
      }
    }
  }, [resolveBridge]);

  const handleToggleHistory = useCallback(() => {
    setHistoryOpen((prev) => {
      const next = !prev;
      if (next) {
        historyLoadGenRef.current += 1;
        void refreshSavedSessions();
      }
      return next;
    });
  }, [refreshSavedSessions]);

  const handleOpenSavedSession = useCallback(
    async (targetSessionId: string) => {
      const bridge = resolveBridge();
      if (!bridge || !targetSessionId) return;
      settlePendingBoot(null);
      cancelRunForTransition();
      sessionGenRef.current += 1;
      handoffGenRef.current += 1;
      const gen = sessionGenRef.current;
      stopPolling();
      setHistoryOpen(false);
      setSending(false);
      setHandoffBusy(false);
      setStreamingAssistantText("");
      setActionError(null);
      cursorRef.current = 0;
      rawEventsRef.current = [];
      optimisticUsersRef.current = [];
      lastSubmittedTextRef.current = "";
      try {
        const page = await bridge.streamPoll(targetSessionId, 0);
        if (!mountedRef.current || gen !== sessionGenRef.current) return;
        sessionIdRef.current = targetSessionId;
        setSessionId(targetSessionId);
        setSessionPhase("persisted");
        const done = syncFromEvents(page.events ?? [], null, gen);
        if (!mountedRef.current || gen !== sessionGenRef.current) return;
        if (typeof page.cursor === "number") {
          cursorRef.current = page.cursor;
        }
        if (done) {
          setStreamingAssistantText("");
        }
        isNearBottomRef.current = true;
        setShowJumpToBottom(false);
      } catch (err) {
        if (!mountedRef.current || gen !== sessionGenRef.current) return;
        setActionError(getReadableError(err));
      }
    },
    [cancelRunForTransition, resolveBridge, setSessionPhase, settlePendingBoot, stopPolling, syncFromEvents],
  );

  const handleSaveSession = useCallback(async () => {
    if (savingSession) return;
    const bridge = resolveBridge();
    const sid = sessionIdRef.current;
    if (!bridge?.sessionsPromote || !sid || phaseRef.current !== "active_ephemeral") return;
    const gen = sessionGenRef.current;
    setSavingSession(true);
    setActionError(null);
    try {
      await bridge.sessionsPromote(sid);
      if (!mountedRef.current || gen !== sessionGenRef.current) return;
      setSessionPhase("persisted");
      await refreshSavedSessions();
    } catch (err) {
      if (!mountedRef.current || gen !== sessionGenRef.current) return;
      setActionError(getReadableError(err));
    } finally {
      if (mountedRef.current && gen === sessionGenRef.current) {
        setSavingSession(false);
      }
    }
  }, [refreshSavedSessions, resolveBridge, savingSession, setSessionPhase]);

  const handleContinue = useCallback(async () => {
    if (!onOpenFullAgent || handoffBusy) return;
    const pendingBoot = pendingBootRef.current;
    const capturedSessionGen = sessionGenRef.current;
    const capturedHandoffGen = handoffGenRef.current;
    setActionError(null);
    setHandoffBusy(true);
    try {
      let targetSid = sessionIdRef.current;
      if (pendingBoot) {
        const { sessionId: bootedSessionId, timedOut } = await waitForPendingBoot(
          pendingBoot.promise,
        );
        if (timedOut) {
          if (
            mountedRef.current &&
            sessionGenRef.current === capturedSessionGen &&
            handoffGenRef.current === capturedHandoffGen
          ) {
            // Drop the stuck boot so a later Continue is a fresh idle jump, not a hang.
            settlePendingBoot(null);
            setActionError(t("panels.hyp3.floatingAgentContinueTimeout"));
          }
          return;
        }
        if (
          !mountedRef.current ||
          !openRef.current ||
          sessionGenRef.current !== capturedSessionGen ||
          handoffGenRef.current !== capturedHandoffGen ||
          !bootedSessionId
        ) {
          return;
        }
        targetSid = bootedSessionId;
      }
      if (targetSid && phaseRef.current !== "persisted") {
        const bridge = resolveBridge();
        if (bridge?.sessionsPromote) {
          await bridge.sessionsPromote(targetSid);
          if (
            !mountedRef.current ||
            !openRef.current ||
            sessionGenRef.current !== capturedSessionGen ||
            handoffGenRef.current !== capturedHandoffGen
          ) {
            return;
          }
          setSessionPhase("persisted");
        }
      }
      onOpenFullAgent(targetSid);
    } catch (err) {
      if (!mountedRef.current || handoffGenRef.current !== capturedHandoffGen) return;
      // Promotion failed: keep the ephemeral state so Continue retries instead of
      // navigating with a scratch session.
      setActionError(getReadableError(err));
    } finally {
      if (mountedRef.current && handoffGenRef.current === capturedHandoffGen) {
        setHandoffBusy(false);
      }
    }
  }, [handoffBusy, onOpenFullAgent, resolveBridge, setSessionPhase, settlePendingBoot, t]);

  const handleSendText = useCallback(
    async (rawInput: string) => {
      const trimmed = rawInput.trim();
      if (!trimmed || sending || channelReadyRef.current !== true || channelReady !== true) return;

      const bridge = resolveBridge();
      if (!bridge) return;

      const gen = sessionGenRef.current;
      const attemptToken = (sendAttemptSeqRef.current += 1);
      inFlightSendTokenRef.current = attemptToken;

      let resolveBoot!: (sid: string | null) => void;
      const bootPromise = new Promise<string | null>((resolve) => {
        resolveBoot = resolve;
      });
      const boot: PendingBoot = { promise: bootPromise, settle: resolveBoot };
      pendingBootRef.current = boot;
      let bootSettled = false;
      const finishBoot = (sid: string | null) => {
        if (bootSettled) return;
        bootSettled = true;
        if (pendingBootRef.current === boot) {
          pendingBootRef.current = null;
        }
        resolveBoot(sid);
      };

      lastSubmittedTextRef.current = trimmed;
      isNearBottomRef.current = true;
      setShowJumpToBottom(false);
      setDraft("");
      setSending(true);
      setStreamingAssistantText("");
      setActionError(null);

      const optEntry: { runId?: string; text: string } = { text: trimmed };
      optimisticUsersRef.current = [...optimisticUsersRef.current, optEntry];
      setMessages((prev) => [
        ...prev,
        { id: `opt-local-${Date.now()}`, role: "user", text: trimmed },
      ]);

      let targetSid = sessionIdRef.current;
      try {
        if (!targetSid) {
          // WS3: opening the window never creates a session; the first send creates
          // an ephemeral one so scratch work stays out of the left history.
          const created = await bridge.sessionsCreate(
            t("panels.hyp3.floatingAgentSessionTitle", { badge: contextBadge }).slice(0, 60),
            null,
            true,
          );
          const abortedAfterCreate =
            abortedSendTokensRef.current.has(attemptToken) ||
            !mountedRef.current ||
            gen !== sessionGenRef.current;
          if (abortedAfterCreate) {
            finishBoot(null);
            return;
          }
          targetSid = created.session_id;
          sessionIdRef.current = created.session_id;
          setSessionId(created.session_id);
          setSessionPhase(created.ephemeral === false ? "persisted" : "active_ephemeral");
          cursorRef.current = 0;
          rawEventsRef.current = [];
        }

        const modelForSend = resolveFloatingSendModel(
          channelViewsRef.current,
          readLatestModelSelection(modelSelectionRef.current),
        );
        modelSelectionRef.current = modelForSend;
        setModelSelection(modelForSend);
        const runId = await bridge.send(
          targetSid,
          trimmed,
          buildSendContext(null, null, "insar_floating", modelForSend, insarContext ?? null),
        );
        const abortedAfterSend =
          abortedSendTokensRef.current.has(attemptToken) ||
          !mountedRef.current ||
          gen !== sessionGenRef.current;
        if (abortedAfterSend) {
          if (runId) {
            void bridge.runCancel(runId).catch(() => {});
          }
          finishBoot(null);
          return;
        }

        finishBoot(targetSid);
        optEntry.runId = runId;
        setActiveRun(runId);

        const firstPage = await bridge.streamPoll(targetSid, cursorRef.current);
        if (
          abortedSendTokensRef.current.has(attemptToken) ||
          !mountedRef.current ||
          gen !== sessionGenRef.current
        ) {
          return;
        }
        if (typeof firstPage.cursor === "number" && firstPage.cursor > cursorRef.current) {
          cursorRef.current = firstPage.cursor;
        }
        const done = syncFromEvents(firstPage.events ?? [], runId, gen);
        if (done) {
          if (mountedRef.current && gen === sessionGenRef.current) {
            setSending(false);
            setActiveRun(null);
          }
        } else {
          schedulePoll(targetSid, runId, 120, gen);
        }
      } catch (err) {
        finishBoot(null);
        if (
          abortedSendTokensRef.current.has(attemptToken) ||
          !mountedRef.current ||
          gen !== sessionGenRef.current
        ) {
          return;
        }
        stopPolling();
        setSending(false);
        setActiveRun(null);
        setMessages((prev) => [
          ...prev,
          {
            id: `err-local-${Date.now()}`,
            role: "error",
            text: getReadableError(err),
            retryText: trimmed,
          },
        ]);
      } finally {
        finishBoot(null);
        if (inFlightSendTokenRef.current === attemptToken) {
          inFlightSendTokenRef.current = null;
        }
        abortedSendTokensRef.current.delete(attemptToken);
      }
    },
    [
      channelReady,
      contextBadge,
      insarContext,
      resolveBridge,
      schedulePoll,
      sending,
      setActiveRun,
      setSessionPhase,
      stopPolling,
      syncFromEvents,
      t,
    ],
  );

  const bridge = resolveBridge();
  const canSend = Boolean(draft.trim()) && !sending && channelReady === true;
  const canSave =
    Boolean(sessionId) &&
    phase === "active_ephemeral" &&
    Boolean(bridge?.sessionsPromote) &&
    !savingSession;
  const canContinue = Boolean(onOpenFullAgent) && !handoffBusy;
  const showEphemeralBadge = phase !== "persisted";

  const statusCapsule = useMemo(() => {
    const latestError = insarContext?.recent_errors?.[0];
    if (typeof latestError === "string" && latestError.trim().length > 0) {
      const detail = latestError.length > 36 ? `${latestError.slice(0, 36)}…` : latestError;
      return {
        tone: "warning" as const,
        label: t("panels.hyp3.floatingAgentStatusIssue", { detail }),
      };
    }
    const rawReady = insarSnapshotReadiness(insarContext);
    const stage =
      insarContext?.workflow && typeof insarContext.workflow.stage === "string"
        ? insarContext.workflow.stage
        : null;
    if (!insarContext || rawReady === null || stage === "idle") {
      return { tone: "idle" as const, label: t("panels.hyp3.floatingAgentStatusIdle") };
    }
    if (rawReady === false) {
      return { tone: "warning" as const, label: t("panels.hyp3.floatingAgentStatusPending") };
    }
    return { tone: "ready" as const, label: t("panels.hyp3.floatingAgentStatusReady") };
  }, [insarContext, t]);

  const displayedPrompts = useMemo(() => {
    const base = quickPrompts.filter((p) => p.trim().length > 0);
    const hasErrors = Boolean(
      insarContext?.recent_errors?.some(
        (item) => typeof item === "string" && item.trim().length > 0,
      ),
    );
    const rawReady = insarSnapshotReadiness(insarContext);
    const dynamic = hasErrors
      ? [t("panels.hyp3.floatingAgentPromptErrorDiag"), ...base]
      : rawReady === false
        ? [t("panels.hyp3.floatingAgentPromptReadinessDiag"), ...base]
        : base;
    return Array.from(new Set(dynamic)).slice(0, 4);
  }, [insarContext, quickPrompts, t]);

  if (!open) {
    if (hideTrigger) {
      return null;
    }
    return (
      <div className="pointer-events-none absolute right-4 bottom-8 z-30">
        <button
          ref={internalTriggerRef}
          type="button"
          data-testid="floating-agent-trigger"
          onClick={() => setOpen(true)}
          className="pointer-events-auto inline-flex h-9 items-center gap-2 rounded-full border border-sp-line bg-sp-surface/95 backdrop-blur-md px-3.5 text-xs font-medium text-sp-text shadow-overlay transition-colors hover:bg-sp-hover cursor-pointer"
        >
          <Bot className="h-4 w-4 text-sp-text-secondary shrink-0" strokeWidth={1.75} />
          <span>{t("panels.hyp3.floatingAgentTriggerLabel")}</span>
        </button>
      </div>
    );
  }

  return (
    <div
      ref={dialogRef}
      data-testid="floating-agent-dialog"
      role="dialog"
      aria-label={moduleTitle || t("panels.hyp3.floatingAgentTitle")}
      className={cn(
        "absolute right-4 z-30 flex flex-col overflow-hidden rounded-2xl border border-sp-line bg-sp-surface/95 backdrop-blur-md text-sp-text shadow-modal transition-[width,height] duration-200 motion-reduce:transition-none",
        anchor === "top-right" ? "top-12" : "bottom-8",
        expanded
          ? "w-[520px] max-w-[calc(100%-2rem)] h-[640px] max-h-[calc(100%-4rem)]"
          : "w-[400px] max-w-[calc(100%-2rem)] h-[520px] max-h-[calc(100%-4rem)]",
      )}
    >
      {/* Compact single-row header; expanded titles may wrap above a second-row model pill. */}
      <div
        className={cn(
          "shrink-0 border-b border-sp-line/70 px-3.5 flex justify-between gap-2",
          expanded ? "min-h-11 items-start py-1.5" : "h-11 items-center",
        )}
      >
        <div
          className={cn(
            "flex min-w-0 flex-1",
            expanded ? "flex-wrap gap-x-2 gap-y-1" : "items-center gap-2",
          )}
        >
          <Bot className="h-4 w-4 text-sp-text-secondary shrink-0" strokeWidth={1.75} />
          <span
            data-testid="floating-agent-title"
            className={cn(
              "text-[13px] font-semibold text-sp-text",
              expanded
                ? "min-w-0 flex-1 whitespace-normal [overflow-wrap:anywhere]"
                : "shrink-0 whitespace-nowrap",
            )}
          >
            {moduleTitle || t("panels.hyp3.floatingAgentTitle")}
          </span>
          {channelReady === true && (
            <div
              data-testid="floating-agent-model-pill"
              className={cn(
                "min-w-0",
                expanded ? "ml-6 w-[calc(100%-1.5rem)] max-w-none" : "shrink-0 min-w-[72px] max-w-[160px]",
              )}
            >
              <AgentModelPicker
                channels={channelViews}
                sessionId={sessionId}
                ready={channelReady === true}
                compact
                onGoSettings={onOpenModelSettings}
                onChange={(selection) => {
                  modelSelectionRef.current = selection;
                  setModelSelection(selection);
                }}
              />
            </div>
          )}
        </div>

        <div
          data-testid="floating-agent-header-actions"
          className="flex items-center gap-0.5 shrink-0"
        >
          <button
            type="button"
            data-testid="floating-agent-new-btn"
            onClick={handleResetChat}
            title={t("panels.hyp3.floatingAgentNewChatBtn")}
            aria-label={t("panels.hyp3.floatingAgentNewChatBtn")}
            className="inline-flex h-7 w-7 items-center justify-center rounded-sp-sm text-sp-text-muted transition-colors hover:bg-sp-hover hover:text-sp-text cursor-pointer"
          >
            <Plus className="h-3.5 w-3.5" strokeWidth={1.75} />
          </button>
          <button
            type="button"
            data-testid="floating-agent-history-btn"
            aria-haspopup="menu"
            aria-expanded={historyOpen}
            onClick={handleToggleHistory}
            title={t("panels.hyp3.floatingAgentHistoryBtn")}
            aria-label={t("panels.hyp3.floatingAgentHistoryBtn")}
            className="inline-flex h-7 w-7 items-center justify-center rounded-sp-sm text-sp-text-muted transition-colors hover:bg-sp-hover hover:text-sp-text cursor-pointer"
          >
            <Clock className="h-3.5 w-3.5" strokeWidth={1.75} />
          </button>
          <button
            type="button"
            data-testid="floating-agent-expand-btn"
            data-priority="secondary"
            onClick={() => setExpanded((v) => !v)}
            title={
              expanded
                ? t("panels.hyp3.floatingAgentRestoreBtn")
                : t("panels.hyp3.floatingAgentExpandBtn")
            }
            aria-label={
              expanded
                ? t("panels.hyp3.floatingAgentRestoreBtn")
                : t("panels.hyp3.floatingAgentExpandBtn")
            }
            className="inline-flex h-6 w-6 items-center justify-center rounded-sp-sm text-sp-text-muted/70 transition-colors hover:bg-sp-hover hover:text-sp-text-secondary cursor-pointer"
          >
            {expanded ? (
              <Minimize2 className="h-3 w-3" strokeWidth={1.75} />
            ) : (
              <Maximize2 className="h-3 w-3" strokeWidth={1.75} />
            )}
          </button>
          <button
            type="button"
            data-testid="floating-agent-close-btn"
            onClick={closeAndRestoreFocus}
            title={t("panels.map.close")}
            aria-label={t("panels.map.close")}
            className="inline-flex h-7 w-7 items-center justify-center rounded-sp-sm text-sp-text-muted transition-colors hover:bg-sp-hover hover:text-sp-text cursor-pointer"
          >
            <X className="h-3.5 w-3.5" strokeWidth={1.75} />
          </button>
        </div>
      </div>

      {/* Saved-session history dropdown (persisted sessions only). */}
      {historyOpen && (
        <div
          role="menu"
          data-testid="floating-agent-history-menu"
          className={cn(
            "absolute right-3 z-40 flex w-[280px] max-w-[calc(100%-1.5rem)] flex-col overflow-hidden overscroll-contain rounded-xl border border-sp-line bg-sp-surface shadow-overlay",
            expanded
              ? "top-[92px] max-h-[calc(100%-7rem)]"
              : "top-[52px] max-h-[calc(100%-4rem)]",
          )}
        >
          <div className="flex items-center justify-between gap-2 border-b border-sp-line/70 px-2.5 py-1.5">
            <span className="min-w-0 truncate text-xs font-semibold text-sp-text">
              {t("panels.hyp3.floatingAgentHistoryTitle")}
            </span>
            <button
              type="button"
              data-testid="floating-agent-history-new-btn"
              onClick={handleResetChat}
              className="shrink-0 rounded-sp-sm px-1.5 py-0.5 text-xs font-medium text-sp-text-secondary transition-colors hover:bg-sp-hover hover:text-sp-text cursor-pointer"
            >
              {t("panels.hyp3.floatingAgentHistoryNewEphemeral")}
            </button>
          </div>
          <div
            data-testid="floating-agent-history-list"
            className="min-h-0 flex-1 overflow-y-auto p-1"
          >
            {historyLoading ? (
              <div
                data-testid="floating-agent-history-loading"
                className="px-2 py-3 text-xs text-sp-text-muted"
              >
                {t("panels.hyp3.floatingAgentHistoryLoading")}
              </div>
            ) : savedSessions.length === 0 ? (
              <div
                data-testid="floating-agent-history-empty"
                className="px-2 py-3 text-xs text-sp-text-muted"
              >
                {t("panels.hyp3.floatingAgentHistoryEmpty")}
              </div>
            ) : (
              savedSessions.map((item, idx) => (
                <button
                  key={item.session_id}
                  type="button"
                  data-testid={`floating-agent-history-item-${idx}`}
                  onClick={() => void handleOpenSavedSession(item.session_id)}
                  className="flex w-full min-w-0 items-center gap-2 rounded-sp-sm px-2 py-1.5 text-left text-xs text-sp-text-secondary transition-colors hover:bg-sp-hover hover:text-sp-text cursor-pointer"
                >
                  <span className="min-w-0 flex-1 truncate">{item.title}</span>
                  <span className="shrink-0 text-xs text-sp-text-muted tabular-nums">
                    {(item.updated_at || "").slice(0, 10)}
                  </span>
                </button>
              ))
            )}
          </div>
        </div>
      )}

      {/* Conversational Message Canvas */}
      <div className="relative flex-1 min-h-0 flex flex-col">
        <div
          ref={scrollContainerRef}
          onScroll={handleCanvasScroll}
          data-testid="floating-agent-canvas"
          className="flex-1 min-h-0 min-w-0 overflow-x-hidden overflow-y-auto px-4 py-4"
        >
          {!checkingChannels && channelReady === false && (
            <div
              data-testid="floating-agent-no-model-banner"
              className="mb-4 rounded-xl border border-sp-line bg-sp-warning-bg px-3.5 py-2.5 flex items-center justify-between gap-3 text-xs text-sp-warning-text"
            >
              <div className="flex items-start gap-2 min-w-0">
                <AlertTriangle className="h-3.5 w-3.5 shrink-0 mt-0.5" strokeWidth={1.75} />
                <span className="leading-snug">
                  {channelReason || t("panels.hyp3.floatingAgentNoModelTitle")}
                </span>
              </div>
              {onOpenModelSettings && (
                <button
                  type="button"
                  data-testid="floating-agent-model-settings-btn"
                  onClick={onOpenModelSettings}
                  className="eo-settings-btn-secondary h-7 px-2.5 text-xs shrink-0 whitespace-nowrap"
                >
                  {t("panels.hyp3.floatingAgentNoModelAction")}
                </button>
              )}
            </div>
          )}

          {messages.length === 0 && !streamingAssistantText ? (
            <div
              data-testid="floating-agent-empty-state"
              className="flex min-h-full flex-col items-center justify-center py-6 text-center"
            >
              <h2 className="text-[15px] font-semibold text-sp-text">
                {t("panels.hyp3.floatingAgentTitle")}
              </h2>
              <p className="mt-1 text-xs text-sp-text-muted max-w-[300px]">
                {t("panels.hyp3.floatingAgentWelcomeSubtitle", { step: contextBadge })}
              </p>

              {displayedPrompts.length > 0 && (
                <div className="mt-5 w-full space-y-2">
                  {displayedPrompts.map((promptText, idx) => (
                    <button
                      key={`${contextBadge}-${idx}`}
                      type="button"
                      data-testid={`floating-agent-quick-prompt-${idx}`}
                      disabled={sending || channelReady !== true}
                      onClick={() => void handleSendText(promptText)}
                      className="w-full rounded-xl border border-sp-line bg-sp-canvas/60 px-3 py-2 text-left text-[12.5px] leading-snug text-sp-text-secondary transition-colors hover:bg-sp-surface-muted hover:text-sp-text cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed"
                    >
                      {promptText}
                    </button>
                  ))}
                </div>
              )}
            </div>
          ) : (
            <div className="space-y-4">
              {messages.map((msg) => {
                if (msg.role === "user") {
                  return (
                    <div key={msg.id} className="flex justify-end">
                      <div
                        data-testid="floating-agent-msg-user"
                        className="max-w-[84%] rounded-2xl bg-sp-surface-muted px-3.5 py-2 text-[13px] leading-relaxed text-sp-text whitespace-pre-wrap break-words"
                      >
                        {msg.text}
                      </div>
                    </div>
                  );
                }
                if (msg.role === "error") {
                  return (
                    <div
                      key={msg.id}
                      role="alert"
                      data-testid="floating-agent-msg-error"
                      className="rounded-xl border border-sp-line bg-sp-danger-bg px-3 py-2 text-[12.5px] leading-relaxed text-sp-danger-text flex items-start justify-between gap-2"
                    >
                      <div className="flex items-start gap-2 min-w-0">
                        <AlertTriangle className="h-3.5 w-3.5 shrink-0 mt-0.5" strokeWidth={1.75} />
                        <span className="whitespace-pre-wrap break-words">{msg.text}</span>
                      </div>
                      {msg.retryText && !sending && (
                        <button
                          type="button"
                          data-testid="floating-agent-retry-btn"
                          onClick={() => void handleSendText(msg.retryText!)}
                          className="inline-flex items-center gap-1 rounded-sp-sm px-2 py-0.5 text-xs font-medium text-sp-danger-text hover:bg-sp-hover shrink-0 cursor-pointer"
                        >
                          <RotateCcw className="h-3 w-3" strokeWidth={1.75} />
                          <span>{t("panels.hyp3.floatingAgentRetryBtn")}</span>
                        </button>
                      )}
                    </div>
                  );
                }
                return (
                  <div
                    key={msg.id}
                    data-testid="floating-agent-msg-assistant"
                    className="w-full min-w-0 max-w-full text-[13px] leading-relaxed text-sp-text [overflow-wrap:anywhere]"
                  >
                    <AgentMarkdownRenderer
                      content={msg.text}
                      className="text-[13px] leading-relaxed space-y-2"
                    />
                  </div>
                );
              })}

              {streamingAssistantText && (
                <div
                  data-testid="floating-agent-streaming-msg"
                  className="w-full min-w-0 max-w-full text-[13px] leading-relaxed text-sp-text [overflow-wrap:anywhere]"
                >
                  <AgentMarkdownRenderer
                    content={streamingAssistantText}
                    streaming
                    className="text-[13px] leading-relaxed space-y-2"
                  />
                </div>
              )}

              {sending && !streamingAssistantText && (
                <div
                  data-testid="floating-agent-thinking"
                  aria-live="polite"
                  className="inline-flex items-center gap-2 text-xs text-sp-text-muted"
                >
                  <span
                    aria-hidden="true"
                    className="h-2 w-2 rounded-full bg-sp-text-muted animate-pulse motion-reduce:animate-none"
                  />
                  <span>{t("panels.hyp3.floatingAgentThinking")}</span>
                </div>
              )}
            </div>
          )}
          <div ref={messagesEndRef} />
        </div>

        {/* Floating Jump-to-Bottom Button */}
        {showJumpToBottom && (
          <button
            type="button"
            data-testid="floating-agent-scroll-bottom-btn"
            onClick={() => scrollToBottom(true)}
            aria-label={t("panels.hyp3.floatingAgentJumpBottom")}
            title={t("panels.hyp3.floatingAgentJumpBottom")}
            className="absolute bottom-2 left-1/2 -translate-x-1/2 z-10 inline-flex h-7 w-7 items-center justify-center rounded-full border border-sp-line bg-sp-surface text-sp-text-secondary shadow-overlay transition-colors hover:bg-sp-hover hover:text-sp-text cursor-pointer"
          >
            <ArrowDown className="h-3.5 w-3.5" strokeWidth={1.75} />
          </button>
        )}
      </div>

      {/* Status capsule + session actions */}
      <div className="shrink-0 px-3 pt-1">
        <div className="flex min-w-0 items-center gap-2">
          <span
            data-testid="floating-agent-status-capsule"
            data-tone={statusCapsule.tone}
            title={statusCapsule.label}
            className={cn(
              "min-w-0 truncate rounded-full border px-2 py-0.5 text-xs font-medium",
              statusCapsule.tone === "warning"
                ? "border-sp-line bg-sp-warning-bg text-sp-warning-text"
                : statusCapsule.tone === "ready"
                  ? "border-sp-line bg-sp-surface-muted text-sp-text-secondary"
                  : "border-dashed border-sp-line bg-transparent text-sp-text-muted",
            )}
          >
            {statusCapsule.label}
          </span>
          {showEphemeralBadge && (
            <span
              data-testid="floating-agent-ephemeral-badge"
              className="shrink-0 rounded-full border border-sp-line bg-sp-surface-muted px-2 py-0.5 text-xs font-medium text-sp-text-muted"
            >
              {t("panels.hyp3.floatingAgentEphemeralBadge")}
            </span>
          )}
          <div className="ml-auto flex shrink-0 items-center gap-1.5">
            {onOpenFullAgent && (
              <button
                type="button"
                data-testid="floating-agent-continue-btn"
                data-priority="primary"
                disabled={!canContinue}
                onClick={() => void handleContinue()}
                title={t("panels.hyp3.floatingAgentContinueBtn")}
                aria-label={t("panels.hyp3.floatingAgentContinueBtn")}
                className="inline-flex h-7 items-center justify-center whitespace-nowrap rounded-sp-sm border border-sp-accent/40 bg-sp-selected px-2.5 text-xs font-semibold text-sp-text transition-colors hover:bg-sp-hover cursor-pointer disabled:opacity-50 disabled:cursor-wait"
              >
                {handoffBusy
                  ? t("panels.hyp3.floatingAgentContinueBusy")
                  : t("panels.hyp3.floatingAgentContinueBtn")}
              </button>
            )}
            <button
              type="button"
              data-testid="floating-agent-save-btn"
              disabled={!canSave}
              onClick={() => void handleSaveSession()}
              title={t("panels.hyp3.floatingAgentSaveBtn")}
              aria-label={t("panels.hyp3.floatingAgentSaveBtn")}
              className="inline-flex h-7 items-center justify-center whitespace-nowrap rounded-sp-sm border border-sp-line bg-transparent px-2.5 text-xs font-medium text-sp-text-secondary transition-colors hover:bg-sp-hover hover:text-sp-text cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed"
            >
              {savingSession
                ? t("panels.hyp3.floatingAgentSavingBtn")
                : t("panels.hyp3.floatingAgentSaveBtn")}
            </button>
          </div>
        </div>
        {actionError && (
          <div
            role="alert"
            data-testid="floating-agent-action-error"
            className="mt-1.5 rounded-sp-sm border border-sp-line bg-sp-danger-bg px-2 py-1 text-xs leading-snug text-sp-danger-text whitespace-pre-wrap break-words"
          >
            {actionError}
          </div>
        )}
      </div>

      {/* Unified Rounded Composer Card */}
      <div className="shrink-0 px-3 pb-3 pt-1">
        <div className="rounded-2xl border border-sp-line bg-sp-canvas/50 focus-within:border-sp-accent/50 focus-within:bg-sp-surface transition-colors px-3.5 pt-2.5 pb-2">
          <textarea
            ref={textareaRef}
            rows={1}
            data-testid="floating-agent-input"
            value={draft}
            disabled={channelReady !== true}
            placeholder={t("panels.hyp3.floatingAgentInputPlaceholder")}
            onChange={(e) => setDraft(e.target.value)}
            onCompositionStart={() => onImeCompositionStart(imeGuardRef.current)}
            onCompositionEnd={() => onImeCompositionEnd(imeGuardRef.current)}
            onKeyUp={(e) => onImeKeyUp(imeGuardRef.current, e.key)}
            onKeyDown={(e) => {
              if (e.key !== "Enter" || e.shiftKey) return;
              if (
                shouldBlockKeyDownForIme(imeGuardRef.current, {
                  key: e.key,
                  nativeIsComposing: Boolean(e.nativeEvent?.isComposing),
                  keyCode: e.keyCode,
                })
              ) {
                return;
              }
              e.preventDefault();
              void handleSendText(draft);
            }}
            className="block w-full resize-none bg-transparent text-[13px] leading-relaxed text-sp-text placeholder:text-sp-text-muted focus:outline-none disabled:opacity-50"
          />

          <div className="mt-2 flex items-center justify-between gap-2">
            <span
              data-testid="floating-agent-context-pill"
              title={t("panels.hyp3.floatingAgentContextPillTitle")}
              className="inline-flex min-w-0 max-w-[calc(100%-3rem)] items-center gap-1.5 rounded-full border border-sp-line bg-sp-selected px-2.5 py-1 text-xs font-medium text-sp-text"
            >
              <Paperclip className="h-3 w-3 shrink-0" strokeWidth={1.75} />
              <span className="truncate">{contextBadge}</span>
            </span>

            {sending || activeRunId ? (
              <button
                type="button"
                data-testid="floating-agent-stop-btn"
                onClick={() => void handleStopRun()}
                title={t("panels.hyp3.floatingAgentStopBtn")}
                aria-label={t("panels.hyp3.floatingAgentStopBtn")}
                className="inline-flex h-8 w-8 shrink-0 items-center justify-center rounded-full bg-sp-accent-fill text-sp-canvas transition-opacity hover:opacity-90 cursor-pointer"
              >
                <Square className="h-3 w-3 fill-current" strokeWidth={1.75} />
              </button>
            ) : (
              <button
                type="button"
                data-testid="floating-agent-send-btn"
                disabled={!canSend}
                onClick={() => void handleSendText(draft)}
                title={t("panels.hyp3.floatingAgentSendBtn")}
                aria-label={t("panels.hyp3.floatingAgentSendBtn")}
                className={cn(
                  "inline-flex h-8 w-8 shrink-0 items-center justify-center rounded-full transition-colors",
                  canSend
                    ? "bg-sp-accent-fill text-sp-canvas hover:opacity-90 cursor-pointer"
                    : "bg-sp-surface-muted text-sp-text-muted opacity-60 cursor-not-allowed",
                )}
              >
                <ArrowUp className="h-4 w-4" strokeWidth={2} />
              </button>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}