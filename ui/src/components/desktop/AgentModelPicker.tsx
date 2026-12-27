/**
 * AgentModelPicker.tsx
 * EOStage-style split floating Channel + Model picker with search input
 * and bottom horizontal stepped Reasoning Intensity Slider (`思考强度 <label> [Ctrl+T]`).
 * Styled natively for both EOStage Light and Dark themes.
 *
 * State ownership:
 * - `requested`  — the conversation's remembered selection (per-conversation memory).
 * - `selection` — the model that will actually be sent (validated once via
 *   resolveSelectionHealth; a stale remembered choice is never rendered as a
 *   selection and never silently coerced to another model).
 * - `activeChannelId` — the previewed provider while browsing; it only drives
 *   the models pane and is never rendered as the selection.
 */

import React, { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Box, Check, ChevronRight, RefreshCw, Search, X } from "lucide-react";
import { cn } from "@/lib/utils";
import { useI18n } from "@/i18n";
import { EmptyState } from "@/components/ui/EmptyState";
import { isTauriDesktopHost } from "@/lib/bridge";
import {
  fetchChannelAuthMetaMap,
  resolveChannelAuthKind,
  type ChannelAuthMeta,
} from "@/shell/api/agentChannelsLogic";
import type {
  AgentChannelModel,
  AgentChannelView,
  AgentModelSelection,
} from "@/lib/generated/v3-contracts";
import {
  buildModelSelection,
  channelDisplayName,
  channelHasUsableModel,
  filterEnabledChannelGroups,
  isOfficialChannelId,
  modelSelectionLabel,
  resolveActiveModelMeta,
  resolveSelectionHealth,
} from "@/shell/api/channelModels";
import {
  eostageAccountSyncModels,
  notifyEOStageAccountChanged,
} from "@/shell/api/eostageAccount";
import { notifyChannelsChanged } from "@/shell/api/agentChannelsEvents";
import {
  CHANNEL_PREFERENCES_CHANGED_EVENT,
  hydrateDisabledPreferencesFromBackend,
  loadDisabledChannelModels,
  loadDisabledProviders,
} from "@/lib/channelPreferences";
import {
  saveSessionModelSelection,
  readSessionModelSelection,
  loadSessionModelSelections,
  SESSION_MODEL_SELECTIONS_STORAGE_KEY,
  GLOBAL_MODEL_SESSION_KEY,
} from "@/shell/api/agentModelSelectionMemory";
import { ReasoningIntensitySlider } from "./agent/ReasoningIntensitySlider";
const GLOBAL_SESSION = GLOBAL_MODEL_SESSION_KEY;
const MODEL_SELECTION_SYNC_EVENT = "eostage:agent-model-selection-sync";
const HOVER_OPEN_DELAY_MS = 250;
/** Fallback only for choosing an opening side before the portal can be measured. */
const ESTIMATED_POPOVER_HEIGHT = 372;

/** Synchronize both per-session and global default model selection from external switches (e.g. ErrorCard fallback). */
export function syncAgentModelSelection(
  sessionId: string | null,
  next: AgentModelSelection | null
): void {
  saveSessionModelSelection(sessionId, next);
  try {
    if (typeof window !== "undefined") {
      window.dispatchEvent(
        new window.CustomEvent(MODEL_SELECTION_SYNC_EVENT, {
          detail: { sessionKey: sessionId || GLOBAL_SESSION, selection: next },
        })
      );
    }
  } catch {
    /* Event dispatch is optional. */
  }
}

export interface AgentModelPickerProps {
  channels: AgentChannelView[];
  sessionId: string | null;
  ready: boolean;
  compact?: boolean;
  /** Incrementing this nonce closes the popover cleanly (e.g. when user starts typing or submits). */
  closeNonce?: number;
  onGoSettings?: () => void;
  onChange?: (selection: AgentModelSelection | null) => void;
  /** Keep the badge on the same vision-capable guest model Rust will send. */
  preferVision?: boolean;
  /** When true, never overwrite GLOBAL_MODEL_SESSION_KEY (__global__) on selection changes. */
  isolateGlobal?: boolean;
  /** Optional width constraint override for the trigger wrapper. */
  maxWidthClassName?: string;
}

export function AgentModelPicker({
  channels,
  sessionId,
  ready,
  compact = false,
  closeNonce = 0,
  onGoSettings,
  onChange,
  preferVision = false,
  isolateGlobal = false,
  maxWidthClassName,
}: AgentModelPickerProps) {
  const { t } = useI18n();
  const [open, setOpen] = useState(false);
  const [channelsPaneOpen, setChannelsPaneOpen] = useState(true);
  const [authMetaMap, setAuthMetaMap] = useState<Record<string, ChannelAuthMeta>>({});

  useEffect(() => {
    if (!isTauriDesktopHost()) return;
    let cancelled = false;
    void fetchChannelAuthMetaMap().then((map) => {
      if (!cancelled) {
        setAuthMetaMap(map);
      }
    });
    return () => {
      cancelled = true;
    };
  }, [channels]);

  const channelAuthBadgeText = useCallback(
    (channel: AgentChannelView): string => {
      const kind = resolveChannelAuthKind(channel, authMetaMap);
      if (kind === "official") return t("agent.modelPicker.authKindOfficial");
      if (kind === "subscription") return t("settings.channels.authKindSubscription");
      return t("settings.channels.authKindApi");
    },
    [authMetaMap, t]
  );
  const [prefRevision, setPrefRevision] = useState(0);
  const [memory, setMemory] = useState<Record<string, AgentModelSelection | null>>({});
  const [activeChannelIdState, setActiveChannelIdState] = useState<string | null>(null);
  const [modelSearch, setModelSearch] = useState("");
  const [syncingOfficial, setSyncingOfficial] = useState(false);
  const [officialSyncStatus, setOfficialSyncStatus] = useState<{
    kind: "ok" | "err";
    text: string;
  } | null>(null);
  const [popoverLayout, setPopoverLayout] = useState<{
    fixed: boolean;
    side: "up" | "down";
    left: number;
    top: number | null;
    bottom: number | null;
    maxHeight: number;
    clampedShift: number;
    paneWidth: number;
  }>({
    fixed: false,
    side: "up",
    left: 0,
    top: null,
    bottom: null,
    maxHeight: 420,
    clampedShift: 0,
    paneWidth: 0,
  });
  const memoryRef = useRef(memory);
  const containerRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  const modelsPaneRef = useRef<HTMLDivElement>(null);
  const channelButtonRefs = useRef<Record<string, HTMLButtonElement | null>>({});
  const searchInputRef = useRef<HTMLInputElement>(null);
  const prevCloseNonceRef = useRef(closeNonce);
  const openRef = useRef(false);
  const readyRef = useRef(ready);
  const hoverArmedRef = useRef(false);
  openRef.current = open;
  readyRef.current = ready;
  const sessionKey = sessionId || GLOBAL_SESSION;
  const prevSessionKeyRef = useRef(sessionKey);
  const mountedRef = useRef(true);
  const syncSeqRef = useRef(0);
  const syncStatusTimerRef = useRef<number | null>(null);
  const hoverOpenTimerRef = useRef<number | null>(null);

  const clearSyncStatusTimer = useCallback(() => {
    if (syncStatusTimerRef.current !== null && typeof window !== "undefined") {
      window.clearTimeout(syncStatusTimerRef.current);
      syncStatusTimerRef.current = null;
    }
  }, []);

  const cancelHoverOpen = useCallback(() => {
    if (hoverOpenTimerRef.current !== null && typeof window !== "undefined") {
      window.clearTimeout(hoverOpenTimerRef.current);
      hoverOpenTimerRef.current = null;
    }
  }, []);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      syncSeqRef.current += 1;
      clearSyncStatusTimer();
      cancelHoverOpen();
    };
  }, [cancelHoverOpen, clearSyncStatusTimer]);

  const handleSyncOfficialModels = useCallback(async () => {
    if (syncingOfficial) return;
    clearSyncStatusTimer();
    const seq = ++syncSeqRef.current;
    setSyncingOfficial(true);
    setOfficialSyncStatus(null);
    try {
      await eostageAccountSyncModels();
      notifyChannelsChanged();
      if (!mountedRef.current || seq !== syncSeqRef.current) return;
      setOfficialSyncStatus({ kind: "ok", text: t("agent.modelPicker.syncOfficialOk") });
      if (typeof window !== "undefined") {
        syncStatusTimerRef.current = window.setTimeout(() => {
          syncStatusTimerRef.current = null;
          if (!mountedRef.current || seq !== syncSeqRef.current) return;
          setOfficialSyncStatus(null);
        }, 3000);
      }
    } catch (err) {
      const msg = err instanceof Error && err.message ? err.message : t("agent.modelPicker.syncOfficialFailed");
      if (/失效|登录|expired|sign in|login|失効|ログイン/i.test(msg)) {
        notifyEOStageAccountChanged();
        notifyChannelsChanged();
      }
      if (!mountedRef.current || seq !== syncSeqRef.current) return;
      setOfficialSyncStatus({ kind: "err", text: msg });
    } finally {
      if (mountedRef.current && seq === syncSeqRef.current) {
        setSyncingOfficial(false);
      }
    }
  }, [clearSyncStatusTimer, syncingOfficial, t]);

  const updatePopoverPosition = useCallback(() => {
    const triggerEl = triggerRef.current;
    if (!triggerEl || typeof window === "undefined") {
      setPopoverLayout({
        fixed: false,
        side: "up",
        left: 0,
        top: null,
        bottom: null,
        maxHeight: 420,
        clampedShift: 0,
        paneWidth: 0,
      });
      return;
    }
    const rect = triggerEl.getBoundingClientRect();
    if (rect.width === 0 && rect.right === 0 && rect.top === 0 && rect.bottom === 0) {
      setPopoverLayout({
        fixed: false,
        side: "up",
        left: 0,
        top: null,
        bottom: null,
        maxHeight: 420,
        clampedShift: 0,
        paneWidth: 0,
      });
      return;
    }
    const vw = window.innerWidth || 1280;
    const vh = window.innerHeight || 800;
    const safeMargin = 12;
    const topInset = 52;
    const chatPane = triggerEl.closest("section.chat");
    const chatPaneLeft = chatPane ? Math.round(chatPane.getBoundingClientRect().left) : 0;
    const chatPaneRight = chatPane ? Math.round(chatPane.getBoundingClientRect().right) : vw;
    const safeLeft = Math.max(safeMargin, chatPaneLeft > 0 ? chatPaneLeft + 8 : safeMargin);
    const nominalWidth = channelsPaneOpen ? (compact ? 426 : 496) : compact ? 260 : 300;
    const minPickerWidth = compact ? 260 : 300;
    const popoverWidth = Math.min(nominalWidth, Math.max(minPickerWidth, vw - safeMargin * 2));
    const naturalLeft = rect.right - popoverWidth;
    // Prefer staying inside the chat pane. When the pane cannot hold even the
    // minimum picker, position viewport-bound: shift left into the viewport
    // instead of overflowing the right edge or squeezing panes below minimum.
    const availableInChat = chatPaneRight - safeLeft;
    const chatFitsMinimum = availableInChat >= minPickerWidth;
    const maxLeft = chatFitsMinimum
      ? Math.max(safeLeft, Math.min(chatPaneRight - 8 - popoverWidth, vw - safeMargin - popoverWidth))
      : Math.max(safeMargin, vw - safeMargin - popoverWidth);
    const lowerLeft = chatFitsMinimum ? safeLeft : safeMargin;
    const clampedLeft = Math.round(Math.min(maxLeft, Math.max(lowerLeft, naturalLeft)));
    const clampedShift = Math.max(0, Math.round(clampedLeft - naturalLeft));
    const paneWidth = Math.max(240, Math.min(nominalWidth, vw - safeMargin - clampedLeft));

    const spaceAbove = rect.top - topInset - 8;
    const spaceBelow = vh - rect.bottom - safeMargin - 8;
    const measuredHeight = menuRef.current?.getBoundingClientRect().height ?? 0;
    const estimatedHeight = measuredHeight > 0 ? measuredHeight : ESTIMATED_POPOVER_HEIGHT;
    const side: "up" | "down" =
      spaceAbove >= estimatedHeight || spaceAbove >= spaceBelow ? "up" : "down";
    const maxHeight = Math.max(0, Math.floor(side === "up" ? spaceAbove : spaceBelow));

    setPopoverLayout({
      fixed: true,
      side,
      left: clampedLeft,
      top: side === "down" ? Math.round(rect.bottom + 8) : null,
      bottom: side === "up" ? Math.max(safeMargin, Math.round(vh - rect.top + 8)) : null,
      maxHeight,
      clampedShift,
      paneWidth,
    });
  }, [channelsPaneOpen, compact]);

  useEffect(() => {
    if (closeNonce !== prevCloseNonceRef.current) {
      prevCloseNonceRef.current = closeNonce;
      hoverArmedRef.current = false;
      cancelHoverOpen();
      setOpen(false);
    }
  }, [cancelHoverOpen, closeNonce]);

  useEffect(() => {
    const bump = () => setPrefRevision((prev) => prev + 1);
    const onExternalSync = (ev: Event) => {
      const detail = (
        ev as CustomEvent<{
          sessionKey?: string;
          selection?: AgentModelSelection | null;
          updateGlobal?: boolean;
        }>
      ).detail;
      if (!detail) return;
      const syncKey = detail.sessionKey || GLOBAL_SESSION;
      const sel = detail.selection ?? null;
      const updateGlobal = detail.updateGlobal !== false;
      const next = {
        ...memoryRef.current,
        [syncKey]: sel,
        ...(updateGlobal ? { [GLOBAL_SESSION]: sel } : {}),
      };
      memoryRef.current = next;
      setMemory(next);
      saveSessionModelSelection(syncKey === GLOBAL_SESSION ? null : syncKey, sel, { updateGlobal });
    };
    const onStorage = (ev: StorageEvent) => {
      if (ev.key !== SESSION_MODEL_SELECTIONS_STORAGE_KEY) return;
      const next = { ...memoryRef.current, ...loadSessionModelSelections() };
      memoryRef.current = next;
      setMemory(next);
    };
    window.addEventListener(CHANNEL_PREFERENCES_CHANGED_EVENT, bump);
    window.addEventListener(MODEL_SELECTION_SYNC_EVENT, onExternalSync);
    window.addEventListener("storage", onStorage);
    void hydrateDisabledPreferencesFromBackend();
    return () => {
      window.removeEventListener(CHANNEL_PREFERENCES_CHANGED_EVENT, bump);
      window.removeEventListener(MODEL_SELECTION_SYNC_EVENT, onExternalSync);
      window.removeEventListener("storage", onStorage);
    };
  }, []);

  useEffect(() => {
    const stored = readSessionModelSelection(sessionKey);
    const existingHasKey = Object.prototype.hasOwnProperty.call(memoryRef.current, sessionKey);
    if (existingHasKey && sessionKey !== GLOBAL_SESSION) return;
    if (
      existingHasKey &&
      JSON.stringify(memoryRef.current[sessionKey] ?? null) === JSON.stringify(stored ?? null)
    ) {
      return;
    }
    const next = { ...memoryRef.current, [sessionKey]: stored };
    memoryRef.current = next;
    setMemory(next);
  }, [sessionKey]);

  const requested = Object.prototype.hasOwnProperty.call(memory, sessionKey)
    ? memory[sessionKey]
    : null;
  const enabledChannelsRef = useRef<AgentChannelView[]>([]);

  const { groups, enabledChannels } = useMemo(() => {
    const disabledProviders = loadDisabledProviders();
    const disabledModelsByChannel: Record<string, Record<string, boolean>> = {};
    for (const ch of channels) {
      disabledModelsByChannel[ch.id] = loadDisabledChannelModels(ch.id);
    }
    const filteredGroups = filterEnabledChannelGroups(
      channels,
      disabledProviders,
      disabledModelsByChannel
    );
    const activeChannels = filteredGroups.map((group) => ({
      ...group.channel,
      model: group.models.some((m) => m.id === group.channel.model)
        ? group.channel.model
        : group.models[0].id,
      models: group.models,
    }));
    return { groups: filteredGroups, enabledChannels: activeChannels };
  }, [channels, prefRevision, open]);
  enabledChannelsRef.current = enabledChannels;

  // One source of truth for what will actually be sent. A stale remembered
  // choice resolves to null here and is shown as a recovery prompt; it is
  // never silently substituted with another provider's model.
  const health = useMemo(
    () => resolveSelectionHealth(enabledChannels, requested, { preferVision }),
    [enabledChannels, preferVision, requested],
  );
  const selection = health.status === "stale" ? null : health.selection;
  const isStale = health.status === "stale";

  const effectiveDefaultGroup = useMemo(
    () =>
      groups.find((g) => g.channel.is_default && channelHasUsableModel(g.channel)) ??
      groups.find((g) => channelHasUsableModel(g.channel)) ??
      groups.find((g) => g.channel.is_default) ??
      groups[0] ??
      null,
    [groups]
  );
  const effectiveDefaultModelId = useMemo(() => {
    if (!effectiveDefaultGroup) return null;
    if (
      isOfficialChannelId(effectiveDefaultGroup.channel.id) &&
      !effectiveDefaultGroup.channel.key_ready
    ) {
      const freeModel = preferVision
        ? effectiveDefaultGroup.models.find(
            (model) => model.is_free === true && model.input_types?.includes("image"),
          )
        : effectiveDefaultGroup.models.find((model) => model.is_free === true);
      if (freeModel) return freeModel.id;
    }
    const chModel = effectiveDefaultGroup.channel.model?.trim();
    if (chModel && effectiveDefaultGroup.models.some((m) => m.id === chModel)) {
      return chModel;
    }
    return effectiveDefaultGroup.models[0]?.id ?? null;
  }, [effectiveDefaultGroup, preferVision]);

  // Display-only default: when no model was ever chosen, the channel
  // default is what the backend will send, so checkmarks and the trigger
  // label name it — dispatch still carries no explicit selection then.
  const displaySelection =
    selection ??
    (health.status === "none" && effectiveDefaultGroup && effectiveDefaultModelId
      ? buildModelSelection(
          enabledChannels,
          effectiveDefaultGroup.channel.id,
          effectiveDefaultModelId,
        )
      : null);

  const fullLabel = useMemo(() => {
    if (health.status === "stale") {
      // Preserve the conversation's stale identity verbatim; never relabel it
      // with the model a recovery would silently substitute.
      const stale = health.staleIdentity;
      return `${stale.model_id}${stale.reasoning_level ? ` · ${stale.reasoning_level}` : ""}`;
    }
    return ready
      ? modelSelectionLabel(enabledChannels, displaySelection, { preferVision })
      : t("shared.channelModels.selectModel");
  }, [enabledChannels, displaySelection, health, preferVision, ready, t]);
  const displayLabel = fullLabel || t("shared.channelModels.selectModel");
  const activeModelMeta = useMemo(
    () =>
      // A stale identity must not inherit another model's capability or
      // billing badge: its own metadata is unknown, so badges are suppressed.
      health.status === "stale"
        ? {}
        : ready
          ? resolveActiveModelMeta(enabledChannels, displaySelection, { preferVision })
          : {},
    [enabledChannels, displaySelection, health, preferVision, ready],
  );

  const activeGroup = useMemo(() => {
    if (groups.length === 0) return null;
    if (open && activeChannelIdState) {
      const found = groups.find((g) => g.channel.id === activeChannelIdState);
      if (found) return found;
    }
    if (displaySelection) {
      const fromSelection = groups.find((g) => g.channel.id === displaySelection.channel_id);
      if (fromSelection) return fromSelection;
    }
    return groups.find((g) => g.channel.is_default) ?? groups[0];
  }, [activeChannelIdState, displaySelection, groups, open]);

  const filteredModels = useMemo(() => {
    if (!activeGroup) return [];
    const q = modelSearch.trim().toLowerCase();
    if (!q) return activeGroup.models;
    return activeGroup.models.filter((m) => {
      const name = (m.name || "").toLowerCase();
      return m.id.toLowerCase().includes(q) || name.includes(q);
    });
  }, [activeGroup, modelSearch]);

  // Resolve the model controlled by the bottom Reasoning Intensity Slider from
  // the selected provider/model only: a previewed provider must never take
  // over the slider or the Ctrl+T shortcut.
  const sliderTargetGroup = useMemo(
    () =>
      health.status === "stale" || !displaySelection
        ? null
        : groups.find((g) => g.channel.id === displaySelection.channel_id) ?? null,
    [displaySelection, groups, health],
  );
  const sliderTargetModel: AgentChannelModel | null = useMemo(() => {
    if (!sliderTargetGroup) return null;
    return (
      sliderTargetGroup.models.find((m) => m.id === displaySelection?.model_id) ??
      null
    );
  }, [displaySelection, sliderTargetGroup]);

  const remember = useCallback(
    (next: AgentModelSelection | null) => {
      const updated = { ...memoryRef.current, [sessionKey]: next };
      memoryRef.current = updated;
      setMemory(updated);
      if (isolateGlobal && sessionKey === GLOBAL_SESSION) {
        return;
      }
      saveSessionModelSelection(sessionKey, next, {
        updateGlobal: !isolateGlobal,
      });
    },
    [isolateGlobal, sessionKey]
  );

  const choose = useCallback(
    (next: AgentModelSelection | null, shouldClose: boolean = true) => {
      remember(next);
      if (shouldClose) {
        setOpen(false);
        triggerRef.current?.focus();
      }
      onChange?.(next);
    },
    [onChange, remember]
  );

  // Vision routing may upgrade a valid text-only free choice to the model
  // Rust will send for image turns; persist and announce that resolution. A
  // stale choice is never persisted as another model.
  useEffect(() => {
    if (health.status !== "valid") return;
    if (!requested) return;
    if (
      requested.channel_id === selection?.channel_id &&
      requested.model_id === selection?.model_id &&
      (requested.reasoning_level ?? null) === (selection?.reasoning_level ?? null)
    ) {
      return;
    }
    choose(selection ?? null, false);
  }, [health, choose, requested, selection]);

  // Keep parent dispatch routing synchronized with the displayed pill whenever
  // switching conversations. The target conversation is hydrated synchronously
  // first: a first visit must never publish an uninitialized null over the
  // conversation's persisted choice. Restoring a conversation is not an
  // explicit choice, so a stale hydration publishes nothing and the parent
  // detects recovery from its own read.
  useEffect(() => {
    if (prevSessionKeyRef.current !== sessionKey) {
      prevSessionKeyRef.current = sessionKey;
      hoverArmedRef.current = false;
      cancelHoverOpen();
      if (
        !Object.prototype.hasOwnProperty.call(memoryRef.current, sessionKey) ||
        (isolateGlobal && sessionKey === GLOBAL_SESSION)
      ) {
        const stored = readSessionModelSelection(sessionKey);
        memoryRef.current = { ...memoryRef.current, [sessionKey]: stored };
        setMemory(memoryRef.current);
      }
      const hydrated = memoryRef.current[sessionKey] ?? null;
      const hydratedHealth = resolveSelectionHealth(enabledChannelsRef.current, hydrated, {
        preferVision,
      });
      // Publish every healthy resolution — including a conversation with no
      // explicit choice whose backend default applies — so the composer's
      // model/context state follows the conversation. A stale hydration
      // publishes nothing; the parent detects recovery from its own read.
      if (hydratedHealth.status !== "stale") {
        onChange?.(hydratedHealth.selection);
      }
    }
  }, [cancelHoverOpen, isolateGlobal, onChange, preferVision, sessionKey]);

  const previewChannel = useCallback(
    (channelId: string) => {
      if (activeGroup?.channel.id === channelId) return;
      syncSeqRef.current += 1;
      setSyncingOfficial(false);
      clearSyncStatusTimer();
      setOfficialSyncStatus(null);
      setActiveChannelIdState(channelId);
      setModelSearch("");
    },
    [activeGroup?.channel.id, clearSyncStatusTimer]
  );

  const openWithProviderList = useCallback(() => {
    cancelHoverOpen();
    hoverArmedRef.current = false;
    setModelSearch("");
    setChannelsPaneOpen(true);
    setOpen(true);
    const initialCh =
      selection?.channel_id ??
      groups.find((g) => g.channel.is_default)?.channel.id ??
      groups[0]?.channel.id ??
      null;
    setActiveChannelIdState(initialCh);
  }, [cancelHoverOpen, groups, selection]);

  // The composer recovery banner asks the user to switch models: open the
  // provider list directly from that prompt.
  const openWithProviderListRef = useRef<() => void>(() => {});
  useEffect(() => {
    openWithProviderListRef.current = () => {
      if (!open) openWithProviderList();
    };
  }, [open, openWithProviderList]);
  useEffect(() => {
    if (!ready) return;
    const onOpenPicker = () => openWithProviderListRef.current();
    window.addEventListener("eostage:agent-open-model-picker", onOpenPicker);
    return () => window.removeEventListener("eostage:agent-open-model-picker", onOpenPicker);
  }, [ready]);

  const handleTriggerEnter = useCallback(() => {
    if (open || !ready) return;
    hoverArmedRef.current = true;
    cancelHoverOpen();
    if (typeof window === "undefined") return;
    hoverOpenTimerRef.current = window.setTimeout(() => {
      hoverOpenTimerRef.current = null;
      if (!mountedRef.current) return;
      // Recheck eligibility when the timer fires: hover/focus may have moved on.
      if (openRef.current || !readyRef.current || !hoverArmedRef.current) return;
      hoverArmedRef.current = false;
      openWithProviderList();
    }, HOVER_OPEN_DELAY_MS);
  }, [cancelHoverOpen, open, openWithProviderList, ready]);

  const handleSelectReasoningLevel = useCallback(
    (channelId: string, model: AgentChannelModel, level: string) => {
      const next = buildModelSelection(enabledChannels, channelId, model.id, level);
      if (next) {
        choose(next, false);
      }
    },
    [choose, enabledChannels]
  );

  const handleCycleReasoningLevel = useCallback(() => {
    const targetGroup = sliderTargetGroup;
    const targetModel = sliderTargetModel;
    if (!targetGroup || !targetModel) return;
    const levels = targetModel.reasoning_levels ?? [];
    if (levels.length === 0) return;

    const currentLevel =
      displaySelection &&
      displaySelection.channel_id === targetGroup.channel.id &&
      displaySelection.model_id === targetModel.id
        ? displaySelection.reasoning_level
        : null;
    const currentIdx = levels.findIndex((item) => item.level === currentLevel);
    const nextIdx = currentIdx >= 0 ? (currentIdx + 1) % levels.length : 0;
    const nextLevel = levels[nextIdx]?.level;
    if (nextLevel) {
      handleSelectReasoningLevel(targetGroup.channel.id, targetModel, nextLevel);
    }
  }, [displaySelection, handleSelectReasoningLevel, sliderTargetModel, sliderTargetGroup]);

  // Global Ctrl+T shortcut to cycle reasoning intensity on the active model
  useEffect(() => {
    if (!ready || enabledChannels.length === 0) return;
    const onGlobalKeyDown = (event: KeyboardEvent) => {
      if (
        event.ctrlKey &&
        !event.metaKey &&
        !event.altKey &&
        !event.shiftKey &&
        event.key.toLowerCase() === "t"
      ) {
        const targetGroup = sliderTargetGroup ?? groups[0];
        const targetModel = sliderTargetModel;
        const levels = targetModel?.reasoning_levels ?? [];
        if (!targetGroup || !targetModel || levels.length === 0) return;
        event.preventDefault();
        handleCycleReasoningLevel();
      }
    };
    document.addEventListener("keydown", onGlobalKeyDown);
    return () => document.removeEventListener("keydown", onGlobalKeyDown);
  }, [enabledChannels.length, groups, handleCycleReasoningLevel, ready, sliderTargetGroup, sliderTargetModel]);

  const close = useCallback(() => {
    cancelHoverOpen();
    setOpen(false);
    setChannelsPaneOpen(false);
  }, [cancelHoverOpen]);

  useEffect(() => {
    if (!open) {
      setChannelsPaneOpen(false);
      setActiveChannelIdState(null);
    }
  }, [open]);

  useLayoutEffect(() => {
    if (!open) return;
    updatePopoverPosition();
  }, [open, channelsPaneOpen, updatePopoverPosition]);

  useEffect(() => {
    if (!open) return;
    updatePopoverPosition();
    const outside = (event: MouseEvent) => {
      const target = event.target as Node;
      if (
        containerRef.current &&
        !containerRef.current.contains(target) &&
        !(menuRef.current && menuRef.current.contains(target))
      ) {
        setOpen(false);
      }
    };
    const keydown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        setOpen(false);
        triggerRef.current?.focus();
      }
      if (
        ["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key) &&
        menuRef.current &&
        (menuRef.current.contains(document.activeElement) ||
          document.activeElement === triggerRef.current) &&
        document.activeElement !== searchInputRef.current
      ) {
        event.preventDefault();
        const items = Array.from(menuRef.current.querySelectorAll<HTMLElement>("[role^='menuitem']"));
        if (items.length === 0) return;
        const index = items.indexOf(document.activeElement as HTMLElement);
        const next =
          event.key === "Home"
            ? 0
            : event.key === "End"
              ? items.length - 1
              : (index + (event.key === "ArrowDown" ? 1 : -1) + items.length) % items.length;
        items[next]?.focus();
      }
    };
    const onResize = () => {
      updatePopoverPosition();
    };
    document.addEventListener("mousedown", outside);
    document.addEventListener("keydown", keydown);
    window.addEventListener("resize", onResize);
    return () => {
      document.removeEventListener("mousedown", outside);
      document.removeEventListener("keydown", keydown);
      window.removeEventListener("resize", onResize);
    };
  }, [open, updatePopoverPosition]);

  useEffect(() => {
    if (!open) {
      syncSeqRef.current += 1;
      clearSyncStatusTimer();
      setOfficialSyncStatus(null);
      setSyncingOfficial(false);
    }
  }, [clearSyncStatusTimer, open]);

  const handleToggleOpen = () => {
    cancelHoverOpen();
    if (!ready && groups.length === 0 && channels.length === 0) {
      onGoSettings?.();
      return;
    }
    if (open) {
      close();
      return;
    }
    openWithProviderList();
  };

  const activeSliderLevel =
    displaySelection &&
    sliderTargetGroup &&
    sliderTargetModel &&
    displaySelection.channel_id === sliderTargetGroup.channel.id &&
    displaySelection.model_id === sliderTargetModel.id
      ? displaySelection.reasoning_level
      : null;

  const portalTarget =
    popoverLayout.fixed && typeof document !== "undefined"
      ? (document.querySelector(".sp-modern") ?? document.body)
      : null;

  // When the chat pane is too narrow for the full picker, both panes shrink
  // proportionally to the available width (viewport-bound positioning). When
  // the provider pane is collapsed, the model pane takes the full width.
  const paneGap = compact ? 6 : 8;
  const channelsPaneWidth = channelsPaneOpen && popoverLayout.paneWidth
    ? Math.max(140, Math.round(((popoverLayout.paneWidth - paneGap) * (compact ? 168 : 196)) / (compact ? 426 : 496)))
    : undefined;
  const modelsPaneWidth = popoverLayout.paneWidth
    ? channelsPaneOpen
      ? popoverLayout.paneWidth - paneGap - (channelsPaneWidth ?? 0)
      : popoverLayout.paneWidth
    : undefined;

  const guestFreeCatalogEmpty =
    groups.length === 0 &&
    channels.some((channel) => isOfficialChannelId(channel.id) && !channel.key_ready);

  const popoverNode = open ? (
    <div
      ref={menuRef}
      role="menu"
      aria-label={t("agent.modelPicker.modelMenuAria")}
      data-testid="agent-model-picker-popover"
      data-clamped-shift={popoverLayout.clampedShift}
      data-placement={popoverLayout.side}
      style={
        popoverLayout.fixed
          ? {
              position: "fixed",
              left: `${popoverLayout.left}px`,
              ...(popoverLayout.top !== null ? { top: `${popoverLayout.top}px` } : {}),
              ...(popoverLayout.bottom !== null ? { bottom: `${popoverLayout.bottom}px` } : {}),
              zIndex: 90,
            }
          : {
              right: "0px",
            }
      }
      className={cn(
        "sp-popover-blur-in flex max-w-[calc(100vw-24px)] select-none items-start",
        !popoverLayout.fixed && "absolute bottom-[calc(100%+8px)] z-50",
        compact ? "gap-1.5" : "gap-2"
      )}
    >
      {/* Left Floating Pane: Enabled Channels + 管理模型 (opened when the provider control is hovered or clicked) */}
      {channelsPaneOpen && (
      <div
        data-testid="model-picker-channels-pane"
        style={{
          width: channelsPaneWidth ? `${channelsPaneWidth}px` : undefined,
          maxHeight: popoverLayout.fixed ? `${popoverLayout.maxHeight}px` : undefined,
        }}
        className={cn(
          "flex h-auto min-w-0 shrink-0 flex-col self-start overflow-hidden rounded-[12px] border border-sp-line bg-sp-surface dark:bg-sp-card shadow-overlay",
          compact ? "w-[168px]" : "w-[196px]"
        )}
      >
        <div
          data-testid="model-picker-channels-list"
          className="min-h-0 max-h-[300px] shrink overflow-y-auto p-1.5 space-y-0.5"
        >
              {groups.length === 0 ? (
                <EmptyState
                  kind="no-results"
                  size="menu"
                  title={t("agent.modelPicker.noChannel")}
                  className="py-6"
                />
              ) : (
                groups.map((group, groupIndex) => {
                  const isViewing = activeGroup?.channel.id === group.channel.id;
                  const isSelectedChannel = displaySelection?.channel_id === group.channel.id;
                  const pill = channelAuthBadgeText(group.channel);
                  const label = channelDisplayName(group.channel);
                  return (
                    <button
                      key={group.channel.id}
                      type="button"
                      data-testid={`model-picker-channel-${group.channel.id}`}
                      aria-current={isViewing ? "true" : undefined}
                      ref={(node) => {
                        channelButtonRefs.current[group.channel.id] = node;
                      }}
                      tabIndex={isViewing ? 0 : -1}
                      onClick={() => previewChannel(group.channel.id)}
                      onMouseEnter={() => previewChannel(group.channel.id)}
                      onFocus={() => previewChannel(group.channel.id)}
                      onKeyDown={(event) => {
                        if (event.key === "Tab" && !event.shiftKey) {
                          event.preventDefault();
                          event.stopPropagation();
                          modelsPaneRef.current
                            ?.querySelector<HTMLElement>("button:not([disabled]), input, [tabindex='0']")
                            ?.focus();
                          return;
                        }
                        if (!["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key)) return;
                        event.preventDefault();
                        event.stopPropagation();
                        const nextIndex =
                          event.key === "Home"
                            ? 0
                            : event.key === "End"
                              ? groups.length - 1
                              : (groupIndex + (event.key === "ArrowDown" ? 1 : -1) + groups.length) % groups.length;
                        const nextChannel = groups[nextIndex];
                        if (!nextChannel) return;
                        previewChannel(nextChannel.channel.id);
                        channelButtonRefs.current[nextChannel.channel.id]?.focus();
                      }}
                      className={cn(
                        "flex h-8 w-full cursor-pointer items-center gap-1.5 rounded-[7px] px-2 text-left text-xs text-sp-text hover:bg-sp-hover transition-colors duration-fast ease-sp outline-none focus-visible:ring-1 focus-visible:ring-sp-accent",
                        isViewing && "bg-sp-selected font-medium"
                      )}
                    >
                      <Box className="h-3.5 w-3.5 shrink-0 text-sp-text-muted stroke-[1.6]" />
                      <span className="flex min-w-0 flex-1 items-center gap-1">
                        <span className="min-w-0 truncate" title={label}>
                          {label}
                        </span>
                        <span className="shrink-0 rounded-[4px] border border-sp-line/70 bg-sp-surface-muted px-1.5 py-0.5 text-xs font-medium leading-none text-sp-text-muted">
                          {pill}
                        </span>
                      </span>
                      {isSelectedChannel && (
                        <Check className="h-3.5 w-3.5 shrink-0 text-sp-text-secondary" />
                      )}
                    </button>
                  );
                })
              )}
            </div>

            <div className="shrink-0 border-t border-sp-divider p-1.5">
              <button
                type="button"
                data-testid="model-picker-manage-btn"
                onClick={() => {
                  close();
                  onGoSettings?.();
                }}
                className="flex h-8 w-full cursor-pointer items-center rounded-[7px] px-2.5 text-left text-xs font-medium text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text transition-colors duration-fast ease-sp"
              >
                {t("agent.modelPicker.manageModels")}
              </button>
            </div>
          </div>
      )}

          {/* Right Floating Pane: Active Channel Header + Search + Model List + Bottom Reasoning Slider */}
          {activeGroup && (
            <div
              ref={modelsPaneRef}
              data-testid="model-picker-models-pane"
              style={{
                width: modelsPaneWidth ? `${modelsPaneWidth}px` : undefined,
                maxHeight: popoverLayout.fixed ? `${popoverLayout.maxHeight}px` : undefined,
              }}
              className={cn(
                "flex h-auto min-w-0 flex-col self-start overflow-hidden rounded-[12px] border border-sp-line bg-sp-surface dark:bg-sp-card shadow-overlay",
                compact ? "w-[252px]" : "w-[292px]"
              )}
            >
              {/* Stale recovery prompt: the remembered model is unavailable; the user must switch. */}
              {health.status === "stale" && (
                <div
                  data-testid="model-picker-model-stale-banner"
                  role="alert"
                  className="flex shrink-0 items-center gap-1.5 border-b border-sp-divider bg-sp-warning-bg/70 px-2.5 py-1.5 text-xs text-sp-warning-text"
                >
                  <span className="min-w-0 truncate">
                    {t("agent.modelPicker.staleBanner", { model: health.staleIdentity.model_id })}
                  </span>
                </div>
              )}
              {/* Active Channel Header (`>` to open settings) + Optional Official Model Sync */}
              <div className="shrink-0 p-1.5 pb-1">
                <div className="flex items-center gap-1">
                  <button
                    type="button"
                    data-testid="model-picker-active-channel-header"
                    aria-expanded={channelsPaneOpen}
                    onClick={() => setChannelsPaneOpen((prev) => !prev)}
                    title={channelsPaneOpen ? t("agent.modelPicker.collapseChannels") : t("agent.modelPicker.switchChannel")}
                    className="flex h-8 min-w-0 flex-1 cursor-pointer items-center gap-1.5 rounded-[8px] border border-sp-line/60 bg-sp-surface-muted/80 px-2.5 text-left text-xs font-medium text-sp-text hover:bg-sp-hover transition-colors duration-fast ease-sp"
                  >
                    <Box className="h-3.5 w-3.5 shrink-0 text-sp-text-secondary stroke-[1.6]" />
                    <span className="min-w-0 truncate">{channelDisplayName(activeGroup.channel)}</span>
                    <span className="shrink-0 rounded-[4px] border border-sp-line/70 bg-sp-surface px-1.5 py-0.5 text-xs font-medium leading-none text-sp-text-muted">
                      {channelAuthBadgeText(activeGroup.channel)}
                    </span>
                    <ChevronRight
                      className={cn(
                        "ml-auto h-3.5 w-3.5 shrink-0 text-sp-text-muted transition-transform duration-150",
                        channelsPaneOpen && "rotate-180"
                      )}
                    />
                  </button>
                  {isOfficialChannelId(activeGroup.channel.id) && (
                    <button
                      type="button"
                      data-testid="model-picker-sync-official-btn"
                      aria-label={t("agent.modelPicker.syncOfficialTitle")}
                      title={t("agent.modelPicker.syncOfficialTitle")}
                      disabled={syncingOfficial}
                      onClick={() => void handleSyncOfficialModels()}
                      className="inline-flex h-8 shrink-0 cursor-pointer items-center gap-1 whitespace-nowrap rounded-[8px] border border-sp-line/60 bg-sp-surface-muted/80 px-2 text-xs font-medium text-sp-text-secondary transition-colors duration-fast ease-sp hover:bg-sp-hover hover:text-sp-text disabled:cursor-not-allowed disabled:opacity-60 outline-none focus-visible:ring-1 focus-visible:ring-sp-accent"
                    >
                      <RefreshCw
                        className={cn(
                          "h-3.5 w-3.5 shrink-0 stroke-[1.6]",
                          syncingOfficial && "animate-spin"
                        )}
                      />
                      <span>{syncingOfficial ? t("agent.modelPicker.syncing") : t("agent.modelPicker.sync")}</span>
                    </button>
                  )}
                </div>
                {officialSyncStatus && (
                  <p
                    data-testid="model-picker-sync-status"
                    role={officialSyncStatus.kind === "err" ? "alert" : "status"}
                    className={cn(
                      "px-1 pt-1 text-xs leading-tight",
                      officialSyncStatus.kind === "err"
                        ? "text-sp-text"
                        : "text-sp-text-secondary"
                    )}
                  >
                    {officialSyncStatus.text}
                  </p>
                )}
              </div>

              {/* Search Bar */}
              <div className="flex shrink-0 items-center gap-2 border-b border-sp-divider px-3 py-2">
                <span className="shrink-0 text-xs text-sp-text-muted">{t("agent.modelPicker.modelLabel")}</span>
                <Search className="h-3.5 w-3.5 shrink-0 text-sp-text-muted" />
                <input
                  ref={searchInputRef}
                  type="text"
                  value={modelSearch}
                  onChange={(e) => setModelSearch(e.target.value)}
                  placeholder={t("agent.modelPicker.searchPlaceholder")}
                  aria-label={t("agent.modelPicker.searchAria")}
                  data-testid="model-picker-search-input"
                  className="min-w-0 flex-1 bg-transparent text-xs text-sp-text placeholder:text-sp-text-muted outline-none"
                />
                {modelSearch && (
                  <button
                    type="button"
                    aria-label={t("agent.modelPicker.clearSearchAria")}
                    onClick={() => setModelSearch("")}
                    className="inline-flex h-4 w-4 shrink-0 items-center justify-center rounded text-sp-text-muted hover:text-sp-text cursor-pointer"
                  >
                    <X className="h-3 w-3" />
                  </button>
                )}
              </div>

              {/* Scrollable Model List */}
              <div
                data-testid="model-picker-models-list"
                className="min-h-0 max-h-[260px] shrink overflow-y-auto p-1.5 space-y-0.5"
              >
                {filteredModels.length === 0 ? (
                  <EmptyState
                    kind="no-results"
                    size="menu"
                    title={
                      modelSearch.trim()
                        ? t("agent.modelPicker.noMatchQuery", { query: modelSearch.trim() })
                        : t("agent.modelPicker.noMatch")
                    }
                    className="py-6"
                  />
                ) : (
                  filteredModels.map((model) => {
                    const modelActive =
                      displaySelection?.channel_id === activeGroup.channel.id &&
                      displaySelection?.model_id === model.id;
                    const preservedLevel =
                      modelActive &&
                      selection?.reasoning_level &&
                      model.reasoning_levels?.some((l) => l.level === selection.reasoning_level)
                        ? selection.reasoning_level
                        : null;
                    const modelSelection = buildModelSelection(
                      enabledChannels,
                      activeGroup.channel.id,
                      model.id,
                      preservedLevel
                    );
                    const activateModel = () => {
                      choose(modelSelection, true);
                    };
                    const modelDisplayName = model.id;
                    return (
                      <div
                        key={model.id}
                        role="menuitemradio"
                        aria-checked={modelActive}
                        data-testid={`model-picker-model-${model.id}`}
                        tabIndex={0}
                        onClick={activateModel}
                        onKeyDown={(event) => {
                          if (event.key === "Enter" || event.key === " ") {
                            event.preventDefault();
                            activateModel();
                          }
                        }}
                        className={cn(
                          "flex h-8 cursor-pointer items-center gap-2 rounded-[7px] px-2.5 text-xs text-sp-text hover:bg-sp-hover transition-colors duration-fast ease-sp outline-none focus-visible:ring-1 focus-visible:ring-sp-accent",
                          modelActive && "bg-sp-selected font-medium"
                        )}
                      >
                        <span className="flex min-w-0 flex-1 items-center gap-1.5">
                          <span className="min-w-0 truncate" title={model.id}>
                            {modelDisplayName}
                          </span>
                          {isOfficialChannelId(activeGroup.channel.id) && model.is_free === true && (
                            <span
                              data-testid={`model-picker-free-badge-${model.id}`}
                              className="eo-settings-badge eo-settings-badge-free shrink-0"
                            >
                              Free
                            </span>
                          )}
                        </span>
                        {modelActive && (
                          <Check className="h-3.5 w-3.5 shrink-0 text-sp-text-secondary" />
                        )}
                      </div>
                    );
                  })
                )}
              </div>

              {/* Bottom Reasoning Intensity Slider */}
              {sliderTargetModel && (
                <ReasoningIntensitySlider
                  modelDisplayName={sliderTargetModel.id}
                  levels={sliderTargetModel.reasoning_levels ?? []}
                  activeLevel={activeSliderLevel}
                  onSelectLevel={(level) =>
                    handleSelectReasoningLevel(activeGroup.channel.id, sliderTargetModel, level)
                  }
                  onCycle={handleCycleReasoningLevel}
                />
              )}
            </div>
          )}

          {/* First-class empty state for a guest catalog with zero free models. */}
          {!activeGroup && guestFreeCatalogEmpty && (
            <div
              data-testid="model-picker-empty-free-catalog"
              className="flex w-[292px] flex-col overflow-hidden rounded-[12px] border border-sp-line bg-sp-surface dark:bg-sp-card shadow-overlay p-4"
            >
              <EmptyState
                kind="no-access"
                size="page"
                title={t("agent.modelPicker.emptyFreeCatalogTitle")}
                description={t("agent.modelPicker.emptyFreeCatalogDesc")}
                primaryAction={{
                  label: t("agent.modelPicker.emptyFreeCatalogSettings"),
                  onClick: () => {
                    close();
                    onGoSettings?.();
                  },
                }}
              />
            </div>
          )}
        </div>
  ) : null;

  return (
    <div
      ref={containerRef}
      className={cn(
        "relative min-w-[96px] shrink",
        maxWidthClassName ??
          (compact
            ? "max-w-[220px] @min-[620px]:max-w-[240px] @min-[760px]:max-w-[260px]"
            : "max-w-[220px] @min-[480px]:max-w-[240px] @min-[680px]:max-w-[260px]")
      )}
    >
      <button
        ref={triggerRef}
        type="button"
        data-testid="agent-model-picker-trigger"
        data-selection-stale={isStale || undefined}
        aria-label={t("agent.modelPicker.modelMenuAria")}
        title={
          ready
            ? health.status === "stale"
              ? t("agent.modelPicker.staleTriggerTitle", {
                  model: health.staleIdentity.model_id,
                })
              : t("agent.modelPicker.triggerTitle", {
                  model: fullLabel,
                  channel: channelDisplayName(
                    groups.find((g) => g.channel.id === (selection?.channel_id ?? effectiveDefaultGroup?.channel.id))?.channel ??
                      { id: selection?.channel_id ?? effectiveDefaultGroup?.channel.id ?? "" }
                  ),
                })
            : t("agent.modelPicker.configureChannelHint")
        }
        aria-haspopup="menu"
        aria-expanded={open}
        onClick={handleToggleOpen}
        onMouseEnter={handleTriggerEnter}
        onMouseLeave={() => {
          hoverArmedRef.current = false;
          cancelHoverOpen();
        }}
        onFocus={handleTriggerEnter}
        onBlur={() => {
          hoverArmedRef.current = false;
          cancelHoverOpen();
        }}
        className={cn(
          "flex h-[26px] max-w-full min-w-0 items-center gap-1 rounded-[6px] px-2 text-[12.5px] text-[#71717a] transition-colors hover:bg-[#f4f4f5] hover:text-[#18181b] cursor-pointer outline-none dark:text-[#a1a1aa] dark:hover:bg-[#27272a] dark:hover:text-white",
          open && "bg-[#f4f4f5] text-[#18181b] dark:bg-[#27272a] dark:text-white",
          isStale && "text-sp-warning-text hover:bg-sp-warning-bg hover:text-sp-warning-text"
        )}
      >
        <span
          data-testid="agent-model-picker-label"
          title={fullLabel}
          className="block min-w-0 flex-1 truncate"
        >
          {displayLabel}
        </span>
        {activeModelMeta.isFree === true && (
          <span
            data-testid="agent-model-picker-free-badge"
            className="shrink-0 whitespace-nowrap rounded-[4px] bg-sp-success-bg px-1 py-0 text-xs font-semibold leading-[16px] text-sp-success-text"
          >
            Free
          </span>
        )}
      </button>
      {popoverNode ? (portalTarget ? createPortal(popoverNode, portalTarget) : popoverNode) : null}
    </div>
  );
}
