import { useCallback, useEffect, useMemo, useRef, useState, type RefObject } from "react";
import {
  AlertTriangle,
  ArrowDown,
  ArrowUp,
  ArrowUpRight,
  Bot,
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
  AgentStreamEvent,
  DesktopAgentBridge,
  AgentDisabledItems,
} from "@/shell/api/agentBridgeTypes";
import {
  channelReadinessFromViews,
  classifyStreamEvents,
} from "@/shell/api/agentStreamLogic";
import { filterEnabledChannelGroups, resolveActiveModelMeta } from "@/shell/api/channelModels";
import { subscribeChannelsChanged } from "@/shell/api/agentChannelsEvents";
import {
  CHANNEL_PREFERENCES_CHANGED_EVENT,
  loadDisabledChannelModels,
  loadDisabledProviders,
} from "@/lib/channelPreferences";
import { AgentMarkdownRenderer } from "./agent/AgentMarkdownRenderer";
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
>;

export interface FloatingAgentDialogProps {
  moduleTitle: string;
  contextBadge: string;
  contextPayload: string;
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

const NEAR_BOTTOM_THRESHOLD_PX = 80;
const MAX_COMPOSER_HEIGHT_PX = 112;

function stripAttachedContext(text: string, badge: string, payload: string): string {
  const cleanPayload = payload.trim();
  const prefix = cleanPayload ? `[${badge}]\n${cleanPayload}\n\n` : "";
  return prefix && text.startsWith(prefix) ? text.slice(prefix.length).trim() : text;
}

function getReadableError(err: unknown): string {
  if (err instanceof Error && err.message) return err.message;
  if (typeof err === "string" && err.trim()) return err;
  return "Unknown error";
}

export function FloatingAgentDialog({
  moduleTitle,
  contextBadge,
  contextPayload,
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
  const [attachContext, setAttachContext] = useState(true);
  const [draft, setDraft] = useState("");

  const [checkingChannels, setCheckingChannels] = useState(false);
  const [channelReady, setChannelReady] = useState<boolean | null>(null);
  const [channelReason, setChannelReason] = useState<string>("");
  const [activeChannelLabel, setActiveChannelLabel] = useState<string | null>(null);
  const [activeModelIsFree, setActiveModelIsFree] = useState(false);

  const [sessionId, setSessionId] = useState<string | null>(null);
  const [messages, setMessages] = useState<CompanionMessage[]>([]);
  const [sending, setSending] = useState(false);
  const [activeRunId, setActiveRunId] = useState<string | null>(null);
  const [streamingAssistantText, setStreamingAssistantText] = useState<string>("");
  const [showJumpToBottom, setShowJumpToBottom] = useState(false);
  const [handoffBusy, setHandoffBusy] = useState(false);

  const mountedRef = useRef(true);
  const openRef = useRef(open);
  openRef.current = open;
  const sessionGenRef = useRef(0);
  const handoffGenRef = useRef(0);
  const sessionIdRef = useRef<string | null>(null);
  sessionIdRef.current = sessionId;
  const channelProbeGenRef = useRef(0);
  const channelReadyRef = useRef<boolean | null>(null);
  const pollTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const cursorRef = useRef<number>(0);
  const rawEventsRef = useRef<AgentStreamEvent[]>([]);
  const optimisticUsersRef = useRef<Array<{ runId?: string; text: string }>>([]);
  const lastSubmittedTextRef = useRef<string>("");
  const sendAttemptSeqRef = useRef(0);
  const inFlightSendTokenRef = useRef<number | null>(null);
  const abortedSendTokensRef = useRef<Set<number>>(new Set());
  const pendingSessionBootPromiseRef = useRef<Promise<string | null> | null>(null);

  const dialogRef = useRef<HTMLDivElement | null>(null);
  const internalTriggerRef = useRef<HTMLButtonElement | null>(null);
  const shouldRestoreTriggerFocusRef = useRef(false);
  const scrollContainerRef = useRef<HTMLDivElement | null>(null);
  const messagesEndRef = useRef<HTMLDivElement | null>(null);
  const isNearBottomRef = useRef(true);
  const textareaRef = useRef<HTMLTextAreaElement | null>(null);
  const imeGuardRef = useRef(createImeEnterGuardState());

  const stopPolling = useCallback(() => {
    if (pollTimerRef.current) {
      clearTimeout(pollTimerRef.current);
      pollTimerRef.current = null;
    }
  }, []);

  const closeAndRestoreFocus = useCallback(() => {
    handoffGenRef.current += 1;
    setHandoffBusy(false);
    shouldRestoreTriggerFocusRef.current = true;
    setOpen(false);
    const externalTrigger = triggerRef?.current;
    if (externalTrigger && typeof externalTrigger.focus === "function") {
      externalTrigger.focus({ preventScroll: true });
      shouldRestoreTriggerFocusRef.current = false;
    }
  }, [setOpen, triggerRef]);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      sessionGenRef.current += 1;
      handoffGenRef.current += 1;
      channelProbeGenRef.current += 1;
      if (inFlightSendTokenRef.current !== null) {
        abortedSendTokensRef.current.add(inFlightSendTokenRef.current);
      }
      stopPolling();
    };
  }, [stopPolling]);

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

  const resolveBridge = useCallback((): FloatingAgentBridgeSlice | null => {
    if (agentBridgeOverride) return agentBridgeOverride;
    try {
      const b = getDesktopShellBridge();
      return b?.agent ?? null;
    } catch {
      return null;
    }
  }, [agentBridgeOverride]);

  const probeChannels = useCallback(async () => {
    const probeGen = (channelProbeGenRef.current += 1);
    channelReadyRef.current = null;
    setChannelReady(null);
    setCheckingChannels(true);
    setActiveChannelLabel(null);
    setActiveModelIsFree(false);
    const bridge = resolveBridge();
    if (!bridge) {
      if (mountedRef.current && probeGen === channelProbeGenRef.current) {
        channelReadyRef.current = false;
        setChannelReady(false);
        setChannelReason(t("panels.hyp3.floatingAgentNoModelTitle"));
        setActiveChannelLabel(null);
        setActiveModelIsFree(false);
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
      const meta = resolveActiveModelMeta(enabledViews, null);
      setActiveChannelLabel(meta.modelLabel ?? null);
      setActiveModelIsFree(Boolean(meta.isFree));
    } catch (err) {
      if (!mountedRef.current || probeGen !== channelProbeGenRef.current) return;
      channelReadyRef.current = false;
      setChannelReady(false);
      setChannelReason(getReadableError(err));
      setActiveChannelLabel(null);
      setActiveModelIsFree(false);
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
            nextMsgs.push({
              id: `msg-${item.seq}`,
              role: "user",
              text: stripAttachedContext(
                matchedOpt ? matchedOpt.text : item.text,
                contextBadge,
                contextPayload,
              ),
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
    [contextBadge, contextPayload],
  );

  const schedulePoll = useCallback(
    (targetSessionId: string, trackedRunId: string, attemptsLeft: number, gen: number) => {
      stopPolling();
      if (attemptsLeft <= 0 || !mountedRef.current || gen !== sessionGenRef.current) {
        if (mountedRef.current && gen === sessionGenRef.current) {
          setSending(false);
          setActiveRunId(null);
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
              setActiveRunId(null);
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
    [resolveBridge, stopPolling, syncFromEvents],
  );

  const handleResetChat = useCallback(() => {
    const bridge = resolveBridge();
    const runId = activeRunId;
    if (inFlightSendTokenRef.current !== null) {
      abortedSendTokensRef.current.add(inFlightSendTokenRef.current);
    }
    sessionGenRef.current += 1;
    handoffGenRef.current += 1;
    sessionIdRef.current = null;
    pendingSessionBootPromiseRef.current = null;
    stopPolling();
    setSessionId(null);
    setMessages([]);
    setSending(false);
    setActiveRunId(null);
    setHandoffBusy(false);
    setStreamingAssistantText("");
    setShowJumpToBottom(false);
    isNearBottomRef.current = true;
    cursorRef.current = 0;
    rawEventsRef.current = [];
    optimisticUsersRef.current = [];
    lastSubmittedTextRef.current = "";
    if (bridge && runId) {
      void bridge.runCancel(runId).catch(() => {});
    }
  }, [activeRunId, resolveBridge, stopPolling]);

  const handleStopRun = useCallback(async () => {
    const bridge = resolveBridge();
    const runId = activeRunId;
    if (inFlightSendTokenRef.current !== null) {
      abortedSendTokensRef.current.add(inFlightSendTokenRef.current);
    }
    sessionGenRef.current += 1;
    handoffGenRef.current += 1;
    stopPolling();
    setSending(false);
    setActiveRunId(null);
    setHandoffBusy(false);
    if (bridge && runId) {
      try {
        await bridge.runCancel(runId);
      } catch {
        // Ignore cancel failures cleanly
      }
    }
  }, [activeRunId, resolveBridge, stopPolling]);

  const handleOpenFullAgent = useCallback(async () => {
    if (!onOpenFullAgent || handoffBusy) return;
    const pendingBoot = pendingSessionBootPromiseRef.current;
    if (!pendingBoot) {
      onOpenFullAgent(sessionIdRef.current);
      return;
    }
    const capturedSessionGen = sessionGenRef.current;
    const capturedHandoffGen = handoffGenRef.current;
    setHandoffBusy(true);
    try {
      const bootedSessionId = await pendingBoot;
      if (
        !mountedRef.current ||
        !openRef.current ||
        sessionGenRef.current !== capturedSessionGen ||
        handoffGenRef.current !== capturedHandoffGen ||
        !bootedSessionId
      ) {
        return;
      }
      onOpenFullAgent(bootedSessionId);
    } finally {
      if (mountedRef.current && handoffGenRef.current === capturedHandoffGen) {
        setHandoffBusy(false);
      }
    }
  }, [handoffBusy, onOpenFullAgent]);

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
      pendingSessionBootPromiseRef.current = bootPromise;
      let bootSettled = false;
      const finishBoot = (sid: string | null) => {
        if (bootSettled) return;
        bootSettled = true;
        if (pendingSessionBootPromiseRef.current === bootPromise) {
          pendingSessionBootPromiseRef.current = null;
        }
        resolveBoot(sid);
      };

      lastSubmittedTextRef.current = trimmed;
      isNearBottomRef.current = true;
      setShowJumpToBottom(false);
      setDraft("");
      setSending(true);
      setStreamingAssistantText("");

      const optEntry: { runId?: string; text: string } = { text: trimmed };
      optimisticUsersRef.current = [...optimisticUsersRef.current, optEntry];
      setMessages((prev) => [
        ...prev,
        { id: `opt-local-${Date.now()}`, role: "user", text: trimmed },
      ]);

      let targetSid = sessionIdRef.current;
      try {
        if (!targetSid) {
          const created = await bridge.sessionsCreate(`InSAR: ${contextBadge}`.slice(0, 60));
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
          cursorRef.current = 0;
          rawEventsRef.current = [];
        }

        const runId = await bridge.send(targetSid, trimmed, {
          aoi: null,
          time_range: null,
          source: attachContext && contextPayload.trim()
            ? `insar:${contextBadge}:${JSON.stringify(contextPayload.trim())}`
            : null,
        });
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
        setActiveRunId(runId);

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
            setActiveRunId(null);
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
        setActiveRunId(null);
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
      attachContext,
      channelReady,
      contextBadge,
      contextPayload,
      resolveBridge,
      schedulePoll,
      sending,
      stopPolling,
      syncFromEvents,
    ],
  );

  const canSend = Boolean(draft.trim()) && !sending && channelReady === true;

  const displayedPrompts = useMemo(
    () => quickPrompts.filter((p) => p.trim().length > 0).slice(0, 4),
    [quickPrompts],
  );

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
        <div className={cn("flex min-w-0 flex-1", expanded ? "flex-wrap gap-x-2 gap-y-1" : "items-center gap-2")}>
          <Bot className="h-4 w-4 text-sp-text-secondary shrink-0" strokeWidth={1.75} />
          <span
            data-testid="floating-agent-title"
            className={cn(
              "text-[13px] font-semibold text-sp-text",
              expanded ? "min-w-0 flex-1 whitespace-normal [overflow-wrap:anywhere]" : "shrink-0 whitespace-nowrap",
            )}
          >
            {moduleTitle || t("panels.hyp3.floatingAgentTitle")}
          </span>
          {activeChannelLabel && (
            <span
              data-testid="floating-agent-model-pill"
              className={cn(
                "inline-flex min-w-0 items-center gap-1 overflow-hidden rounded-full bg-sp-surface-muted px-2 py-0.5 font-mono text-xs text-sp-text-secondary",
                expanded ? "ml-6 basis-[calc(100%-1.5rem)] max-w-none" : "max-w-[160px]",
              )}
              title={activeChannelLabel}
            >
              <span className="min-w-0 truncate">{activeChannelLabel}</span>
              {activeModelIsFree && (
                <span
                  data-testid="floating-agent-free-badge"
                  className="shrink-0 font-sans text-xs font-medium text-sp-success-text"
                >
                  {t("panels.hyp3.floatingAgentFreeTag")}
                </span>
              )}
            </span>
          )}
        </div>

        <div data-testid="floating-agent-header-actions" className="flex items-center gap-0.5 shrink-0">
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
            data-testid="floating-agent-expand-btn"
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
            className="inline-flex h-7 w-7 items-center justify-center rounded-sp-sm text-sp-text-muted transition-colors hover:bg-sp-hover hover:text-sp-text cursor-pointer"
          >
            {expanded ? (
              <Minimize2 className="h-3.5 w-3.5" strokeWidth={1.75} />
            ) : (
              <Maximize2 className="h-3.5 w-3.5" strokeWidth={1.75} />
            )}
          </button>
          {onOpenFullAgent && (
            <button
              type="button"
              data-testid="floating-agent-open-full-btn"
              disabled={handoffBusy}
              onClick={() => void handleOpenFullAgent()}
              title={t("panels.hyp3.floatingAgentOpenFullBtn")}
              aria-label={t("panels.hyp3.floatingAgentOpenFullBtn")}
              className="inline-flex h-7 w-7 items-center justify-center rounded-sp-sm text-sp-text-muted transition-colors hover:bg-sp-hover hover:text-sp-text cursor-pointer disabled:opacity-50 disabled:cursor-wait"
            >
              <ArrowUpRight className="h-3.5 w-3.5" strokeWidth={1.75} />
            </button>
          )}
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
                {t("panels.hyp3.floatingAgentWelcomeTitle")}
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
                    <AgentMarkdownRenderer content={msg.text} className="text-[13px] leading-relaxed space-y-2" />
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
            <button
              type="button"
              data-testid="floating-agent-context-pill"
              aria-pressed={attachContext}
              onClick={() => setAttachContext((prev) => !prev)}
              title={
                attachContext
                  ? t("panels.hyp3.floatingAgentDetachContext")
                  : t("panels.hyp3.floatingAgentAttachContext")
              }
              className={cn(
                "inline-flex items-center gap-1.5 rounded-full px-2.5 py-1 text-xs font-medium transition-colors cursor-pointer min-w-0 max-w-[calc(100%-3rem)]",
                attachContext
                  ? "border border-sp-line bg-sp-selected text-sp-text"
                  : "border border-dashed border-sp-line bg-transparent text-sp-text-muted hover:text-sp-text-secondary",
              )}
            >
              <Paperclip className="h-3 w-3 shrink-0" strokeWidth={1.75} />
              <span className="truncate">{contextBadge}</span>
            </button>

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
