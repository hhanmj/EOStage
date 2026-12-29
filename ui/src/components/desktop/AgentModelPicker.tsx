/**
 * AgentModelPicker.tsx
 * Click-only trigger + top-aligned channel-switching Model Picker:
 * - The bottom trigger button is 100% click-only; default open state renders
 *   only the right-hand Models Card (`w-[312px]`) with a channel header,
 *   per-channel model search, content-fitting `max-h-[216px]` scrollable model
 *   list, and bottom Reasoning Intensity Slider.
 * - On wide layouts, hovering or clicking the top channel header reveals the
 *   top-aligned Left Channel Switcher Card (`w-[224px]`) flush with the top
 *   edge of the Models Card (`0px` horizontal/vertical shift) with an `8px`
 *   hover bridge; clicking a hover-opened header pins it open.
 * - On narrow split panes, clicking the channel header switches in-place inside
 *   the `w-[312px]` card (click-only) to prevent clipping.
 * - Channel rows are 100% click-to-switch; model rows are 100% click-to-select;
 *   two-step Escape closes the channel switcher first, then closes the popover
 *   and restores trigger focus.
 * Styled natively for both EOStage Light and Dark themes.
 *
 * State ownership:
 * - `requested` — the conversation's remembered selection (per-conversation memory).
 * - `selection` — the model that will actually be sent (validated once via
 *   resolveSelectionHealth; a stale remembered choice is never rendered as a
 *   selection and never silently coerced to another model).
 */

import React, { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Box, Check, ChevronLeft, RefreshCw, Search, Terminal, X } from "lucide-react";
import { cn } from "@/lib/utils";
import { useI18n } from "@/i18n";
import { EmptyState } from "@/components/ui/EmptyState";
import { isTauriDesktopHost } from "@/lib/bridge";
import {
  acpDiscoverAdapters,
  type AcpHealthStatus,
} from "@/lib/acpClient";
import {
  buildAcpPickerAdapters,
  loadAcpSettingsConfig,
  subscribeAcpConfigChanged,
  type AcpPickerAdapterItem,
} from "@/lib/acpConfig";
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
/** Fallback only for choosing an opening side before the portal can be measured. */
const ESTIMATED_POPOVER_HEIGHT = 400;
const MODELS_LIST_MAX_HEIGHT = 216;
const CHANNELS_LIST_MAX_HEIGHT = 216;
const MODELS_CARD_WIDTH = 312;
const MIN_MODELS_CARD_WIDTH = 276;
const CHANNEL_CARD_WIDTH = 224;
const DUAL_CARD_GAP = 8;
const DUAL_CARD_TOTAL_WIDTH = MODELS_CARD_WIDTH + DUAL_CARD_GAP + CHANNEL_CARD_WIDTH;
const CHANNEL_HOVER_CLOSE_DELAY_MS = 180;

interface PopoverLayoutState {
  fixed: boolean;
  side: "up" | "down";
  left: number;
  top: number | null;
  bottom: number | null;
  maxHeight: number;
  channelsMaxHeight: number;
  clampedShift: number;
  paneWidth: number;
  dualSideBySide: boolean;
}

const INITIAL_POPOVER_LAYOUT: PopoverLayoutState = {
  fixed: false,
  side: "up",
  left: 0,
  top: null,
  bottom: null,
  maxHeight: 480,
  channelsMaxHeight: 480,
  clampedShift: 0,
  paneWidth: 0,
  dualSideBySide: true,
};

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
  /** Optional explicit ACP adapter list (overrides auto-discovery in tests). */
  acpAdapters?: readonly AcpPickerAdapterItem[];
  /** Currently selected local ACP adapter (when execution track is `acp_local`). */
  selectedAcpAdapter?: AcpPickerAdapterItem | null;
  /** Invoked when the user switches to a local ACP adapter or back to a native channel. */
  onAcpAdapterSelect?: (adapter: AcpPickerAdapterItem | null) => void;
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
  acpAdapters: controlledAcpAdapters,
  selectedAcpAdapter = null,
  onAcpAdapterSelect,
}: AgentModelPickerProps) {
  const { t } = useI18n();
  const [open, setOpen] = useState(false);
  const [channelsPaneOpen, setChannelsPaneOpen] = useState(false);
  const [activeChannelIdState, setActiveChannelIdState] = useState<string | null>(null);
  const [authMetaMap, setAuthMetaMap] = useState<Record<string, ChannelAuthMeta>>({});
  const [discoveredAcpAdapters, setDiscoveredAcpAdapters] = useState<AcpPickerAdapterItem[]>([]);
  const [viewingAcpAdapterId, setViewingAcpAdapterId] = useState<string | null>(null);

  useEffect(() => {
    if (controlledAcpAdapters !== undefined || !isTauriDesktopHost()) return;
    let cancelled = false;
    const refresh = () => {
      void acpDiscoverAdapters()
        .then((list) => {
          if (cancelled) return;
          const config = loadAcpSettingsConfig();
          setDiscoveredAcpAdapters(buildAcpPickerAdapters(list, config));
        })
        .catch(() => {
          if (!cancelled) setDiscoveredAcpAdapters([]);
        });
    };
    refresh();
    const unsub = subscribeAcpConfigChanged(refresh);
    return () => {
      cancelled = true;
      unsub();
    };
  }, [controlledAcpAdapters]);

  const usableAcpAdapters = useMemo(
    () => (controlledAcpAdapters ?? discoveredAcpAdapters).filter((a) => a.enabled),
    [controlledAcpAdapters, discoveredAcpAdapters]
  );

  const acpStatusDotClass = (status: AcpHealthStatus): string => {
    if (status === "ready") return "bg-sp-status-success";
    if (status === "auth_required" || status === "missing_adapter") return "bg-sp-status-warning";
    if (status === "error") return "bg-sp-status-danger";
    return "bg-sp-text-disabled";
  };

  const acpStatusSummary = useCallback(
    (adapter: AcpPickerAdapterItem): string => {
      if (adapter.status === "ready") return t("agent.acp.readyMcpBridged");
      if (adapter.status === "auth_required") return t("agent.acp.statusAuthRequiredShort");
      if (adapter.status === "missing_adapter") return t("agent.acp.statusMissingAdapterShort");
      return t("agent.acp.statusErrorShort");
    },
    [t]
  );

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
  const [modelSearch, setModelSearch] = useState("");
  const [syncingOfficial, setSyncingOfficial] = useState(false);
  const [officialSyncStatus, setOfficialSyncStatus] = useState<{
    kind: "ok" | "err";
    text: string;
  } | null>(null);
  const [popoverLayout, setPopoverLayout] = useState<PopoverLayoutState>(INITIAL_POPOVER_LAYOUT);
  const memoryRef = useRef(memory);
  const openRef = useRef(open);
  openRef.current = open;
  const channelsPaneOpenRef = useRef(channelsPaneOpen);
  channelsPaneOpenRef.current = channelsPaneOpen;
  const channelsOpenedByHoverRef = useRef(false);
  const channelHoverCloseTimerRef = useRef<number | null>(null);
  const prevOpenRef = useRef(false);
  const prevChannelsPaneOpenRef = useRef(false);
  const pendingFocusChannelSwitcherRef = useRef(false);
  const containerRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  const searchInputRef = useRef<HTMLInputElement>(null);
  const channelSwitcherRef = useRef<HTMLButtonElement>(null);
  const prevCloseNonceRef = useRef(closeNonce);
  const sessionKey = sessionId || GLOBAL_SESSION;
  const prevSessionKeyRef = useRef(sessionKey);
  const mountedRef = useRef(true);
  const syncSeqRef = useRef(0);
  const syncStatusTimerRef = useRef<number | null>(null);

  const canShowSideBySide = popoverLayout.fixed
    ? popoverLayout.dualSideBySide
    : typeof window === "undefined" || (window.innerWidth || 1280) >= DUAL_CARD_TOTAL_WIDTH + 24;
  const canShowSideBySideRef = useRef(canShowSideBySide);
  canShowSideBySideRef.current = canShowSideBySide;

  const clearSyncStatusTimer = useCallback(() => {
    if (syncStatusTimerRef.current !== null && typeof window !== "undefined") {
      window.clearTimeout(syncStatusTimerRef.current);
      syncStatusTimerRef.current = null;
    }
  }, []);

  const clearChannelHoverCloseTimer = useCallback(() => {
    if (channelHoverCloseTimerRef.current !== null && typeof window !== "undefined") {
      window.clearTimeout(channelHoverCloseTimerRef.current);
      channelHoverCloseTimerRef.current = null;
    }
  }, []);

  const scheduleChannelHoverClose = useCallback(() => {
    if (!channelsOpenedByHoverRef.current || typeof window === "undefined") return;
    clearChannelHoverCloseTimer();
    channelHoverCloseTimerRef.current = window.setTimeout(() => {
      channelHoverCloseTimerRef.current = null;
      if (!mountedRef.current || !channelsOpenedByHoverRef.current) return;
      const channelsWrapper = menuRef.current?.querySelector<HTMLElement>(
        '[data-testid="model-picker-channels-wrapper"]'
      );
      if (
        typeof document !== "undefined" &&
        channelsWrapper &&
        channelsWrapper.contains(document.activeElement)
      ) {
        pendingFocusChannelSwitcherRef.current = true;
      }
      channelsOpenedByHoverRef.current = false;
      channelsPaneOpenRef.current = false;
      setChannelsPaneOpen(false);
    }, CHANNEL_HOVER_CLOSE_DELAY_MS);
  }, [clearChannelHoverCloseTimer]);

  const handleChannelHeaderMouseEnter = useCallback(() => {
    clearChannelHoverCloseTimer();
    if (!canShowSideBySideRef.current) return;
    if (!channelsPaneOpenRef.current) {
      channelsOpenedByHoverRef.current = true;
      channelsPaneOpenRef.current = true;
      setChannelsPaneOpen(true);
    }
  }, [clearChannelHoverCloseTimer]);

  const handleChannelHeaderMouseLeave = useCallback(() => {
    if (channelsOpenedByHoverRef.current) {
      scheduleChannelHoverClose();
    }
  }, [scheduleChannelHoverClose]);

  const handleChannelWrapperMouseEnter = useCallback(() => {
    clearChannelHoverCloseTimer();
  }, [clearChannelHoverCloseTimer]);

  const handleChannelWrapperMouseLeave = useCallback(() => {
    if (channelsOpenedByHoverRef.current) {
      scheduleChannelHoverClose();
    }
  }, [scheduleChannelHoverClose]);

  const handleChannelHeaderClick = useCallback(() => {
    clearChannelHoverCloseTimer();
    if (channelsOpenedByHoverRef.current) {
      channelsOpenedByHoverRef.current = false;
      channelsPaneOpenRef.current = true;
      setChannelsPaneOpen(true);
      return;
    }
    channelsOpenedByHoverRef.current = false;
    const nextOpen = !channelsPaneOpenRef.current;
    channelsPaneOpenRef.current = nextOpen;
    setChannelsPaneOpen(nextOpen);
  }, [clearChannelHoverCloseTimer]);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      syncSeqRef.current += 1;
      clearSyncStatusTimer();
      clearChannelHoverCloseTimer();
    };
  }, [clearChannelHoverCloseTimer, clearSyncStatusTimer]);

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
      setPopoverLayout((prev) => (prev.fixed ? INITIAL_POPOVER_LAYOUT : prev));
      return;
    }
    const rect = triggerEl.getBoundingClientRect();
    if (rect.width === 0 && rect.right === 0 && rect.top === 0 && rect.bottom === 0) {
      setPopoverLayout((prev) => (prev.fixed ? INITIAL_POPOVER_LAYOUT : prev));
      return;
    }
    const vw = window.innerWidth || 1280;
    const vh = window.innerHeight || 800;
    const safeMargin = 12;
    const topInset = 52;
    const chatPane = triggerEl.closest("section.chat, .agent-empty");
    const chatPaneLeft = chatPane ? Math.round(chatPane.getBoundingClientRect().left) : 0;
    const chatPaneRight = chatPane ? Math.round(chatPane.getBoundingClientRect().right) : vw;
    const safeLeft = Math.max(safeMargin, chatPaneLeft > 0 ? chatPaneLeft + 8 : safeMargin);

    const nominalWidth = MODELS_CARD_WIDTH;
    const minPickerWidth = MIN_MODELS_CARD_WIDTH;
    const singlePopoverWidth = Math.min(nominalWidth, Math.max(minPickerWidth, vw - safeMargin * 2));
    const singleNaturalLeft = rect.right - singlePopoverWidth;
    // Prefer staying inside the chat pane. When the pane cannot hold even the
    // minimum picker, position viewport-bound: shift left into the viewport
    // instead of overflowing the right edge or squeezing the card below minimum.
    const availableInChat = chatPaneRight - safeLeft;
    const chatFitsMinimum = availableInChat >= minPickerWidth;
    const singleMaxLeft = chatFitsMinimum
      ? Math.max(safeLeft, Math.min(chatPaneRight - 8 - singlePopoverWidth, vw - safeMargin - singlePopoverWidth))
      : Math.max(safeMargin, vw - safeMargin - singlePopoverWidth);
    const singleLowerLeft = chatFitsMinimum ? safeLeft : safeMargin;
    const singleClampedLeft = Math.round(
      Math.min(singleMaxLeft, Math.max(singleLowerLeft, singleNaturalLeft))
    );
    const singleClampedShift = Math.max(0, Math.round(singleClampedLeft - singleNaturalLeft));
    const singlePaneWidth = Math.max(240, Math.min(nominalWidth, vw - safeMargin - singleClampedLeft));

    const chatAvailableWidth = chatPane
      ? Math.max(0, Math.min(chatPaneRight - 8, vw - safeMargin) - safeLeft)
      : vw - safeMargin * 2;
    const dualLowerLeft = chatPane ? safeLeft : safeMargin;
    // Only expand the left Channel Card side-by-side when 232px (card + gap)
    // fits strictly to the left of the Models Card without pushing it right.
    const dualSideBySide =
      chatAvailableWidth >= DUAL_CARD_TOTAL_WIDTH &&
      vw - safeMargin * 2 >= DUAL_CARD_TOTAL_WIDTH &&
      singlePaneWidth === MODELS_CARD_WIDTH &&
      singleClampedLeft - dualLowerLeft >= CHANNEL_CARD_WIDTH + DUAL_CARD_GAP;

    const clampedLeft = singleClampedLeft;
    const clampedShift = singleClampedShift;
    const paneWidth = singlePaneWidth;

    const spaceAbove = rect.top - topInset - 8;
    const spaceBelow = vh - rect.bottom - safeMargin - 8;

    const measureCardDesiredHeight = (
      cardEl: HTMLElement | null,
      listSelector: string,
      listCap: number,
    ): number => {
      if (!cardEl) return 0;
      const listEl = cardEl.querySelector<HTMLElement>(listSelector);
      const cardRect = cardEl.getBoundingClientRect();
      if (listEl) {
        const listRect = listEl.getBoundingClientRect();
        const desiredListHeight = Math.min(
          listCap,
          listEl.scrollHeight > 0 ? listEl.scrollHeight : listRect.height,
        );
        const candidate = Math.max(0, cardRect.height - listRect.height) + desiredListHeight;
        if (candidate > 0) return candidate;
      }
      return cardRect.height > 0 ? cardRect.height : 0;
    };

    let measuredDesiredHeight = 0;
    const menuEl = menuRef.current;
    const cardEl = menuEl?.querySelector<HTMLElement>('[data-testid="model-picker-card"]') ?? null;
    if (menuEl) {
      const modelsCardDesired =
        measureCardDesiredHeight(cardEl, '[data-testid="model-picker-models-list"]', MODELS_LIST_MAX_HEIGHT) ||
        measureCardDesiredHeight(cardEl, '[data-testid="model-picker-channels-list"]', CHANNELS_LIST_MAX_HEIGHT);
      measuredDesiredHeight = modelsCardDesired;
      if (measuredDesiredHeight === 0) {
        const menuHeight = menuEl.getBoundingClientRect().height;
        if (menuHeight > 0) {
          measuredDesiredHeight = menuHeight;
        }
      }
    }
    const desiredHeight =
      measuredDesiredHeight > 0 ? measuredDesiredHeight : ESTIMATED_POPOVER_HEIGHT;

    setPopoverLayout((prev) => {
      let side: "up" | "down";
      if (prev.fixed && openRef.current) {
        const activeSpace = prev.side === "up" ? spaceAbove : spaceBelow;
        const oppositeSpace = prev.side === "up" ? spaceBelow : spaceAbove;
        if (activeSpace < desiredHeight && oppositeSpace > activeSpace) {
          side = prev.side === "up" ? "down" : "up";
        } else {
          side = prev.side;
        }
      } else {
        side = spaceAbove >= desiredHeight || spaceAbove >= spaceBelow ? "up" : "down";
      }
      const maxHeight = Math.max(0, Math.floor(side === "up" ? spaceAbove : spaceBelow));
      const bottom = side === "up" ? Math.max(safeMargin, Math.round(vh - rect.top + 8)) : null;
      let channelsMaxHeight = maxHeight;
      if (side === "up" && bottom !== null) {
        const cardBottomFromTop = vh - bottom;
        const cardRect = cardEl?.getBoundingClientRect();
        const measuredCardHeight =
          cardRect && cardRect.height > 0
            ? Math.min(maxHeight, cardRect.height)
            : Math.min(maxHeight, desiredHeight);
        const modelsTop =
          cardRect && cardRect.height > 0 && cardRect.top > 0
            ? cardRect.top
            : Math.max(topInset, cardBottomFromTop - measuredCardHeight);
        const availableBelowModelsTop = Math.floor(vh - modelsTop - safeMargin);
        channelsMaxHeight = Math.max(0, Math.min(maxHeight, availableBelowModelsTop));
      }
      const next: PopoverLayoutState = {
        fixed: true,
        side,
        left: clampedLeft,
        top: side === "down" ? Math.round(rect.bottom + 8) : null,
        bottom,
        maxHeight,
        channelsMaxHeight,
        clampedShift,
        paneWidth,
        dualSideBySide,
      };
      if (
        prev.fixed === next.fixed &&
        prev.side === next.side &&
        prev.left === next.left &&
        prev.top === next.top &&
        prev.bottom === next.bottom &&
        prev.maxHeight === next.maxHeight &&
        prev.channelsMaxHeight === next.channelsMaxHeight &&
        prev.clampedShift === next.clampedShift &&
        prev.paneWidth === next.paneWidth &&
        prev.dualSideBySide === next.dualSideBySide
      ) {
        return prev;
      }
      return next;
    });
  }, []);

  useEffect(() => {
    if (closeNonce !== prevCloseNonceRef.current) {
      prevCloseNonceRef.current = closeNonce;
      setOpen(false);
    }
  }, [closeNonce]);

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

  const resolvedChannelId = useMemo(() => {
    if (activeChannelIdState && groups.some((g) => g.channel.id === activeChannelIdState)) {
      return activeChannelIdState;
    }
    if (displaySelection?.channel_id && groups.some((g) => g.channel.id === displaySelection.channel_id)) {
      return displaySelection.channel_id;
    }
    return effectiveDefaultGroup?.channel.id ?? groups[0]?.channel.id ?? null;
  }, [activeChannelIdState, displaySelection?.channel_id, effectiveDefaultGroup?.channel.id, groups]);

  const activeGroup = useMemo(
    () => (resolvedChannelId ? groups.find((g) => g.channel.id === resolvedChannelId) ?? null : null),
    [groups, resolvedChannelId]
  );

  const activeAcpAdapter = useMemo(() => {
    if (viewingAcpAdapterId) {
      return usableAcpAdapters.find((a) => a.channelId === viewingAcpAdapterId) ?? null;
    }
    if (selectedAcpAdapter) {
      return (
        usableAcpAdapters.find((a) => a.channelId === selectedAcpAdapter.channelId) ??
        selectedAcpAdapter
      );
    }
    if (groups.length === 0 && usableAcpAdapters.length > 0) {
      return usableAcpAdapters[0];
    }
    return null;
  }, [groups.length, selectedAcpAdapter, usableAcpAdapters, viewingAcpAdapterId]);

  const fullLabel = useMemo(() => {
    if (selectedAcpAdapter) {
      return selectedAcpAdapter.displayName;
    }
    if (health.status === "stale") {
      // Preserve the conversation's stale identity verbatim; never relabel it
      // with the model a recovery would silently substitute.
      const stale = health.staleIdentity;
      return `${stale.model_id}${stale.reasoning_level ? ` · ${stale.reasoning_level}` : ""}`;
    }
    return ready
      ? modelSelectionLabel(enabledChannels, displaySelection, { preferVision })
      : t("shared.channelModels.selectModel");
  }, [enabledChannels, displaySelection, health, preferVision, ready, selectedAcpAdapter, t]);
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
  // the selected provider/model only so viewing another channel never takes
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
      onAcpAdapterSelect?.(null);
      setViewingAcpAdapterId(null);
      remember(next);
      if (shouldClose) {
        clearChannelHoverCloseTimer();
        channelsOpenedByHoverRef.current = false;
        channelsPaneOpenRef.current = false;
        setChannelsPaneOpen(false);
        setOpen(false);
        triggerRef.current?.focus();
      }
      onChange?.(next);
    },
    [clearChannelHoverCloseTimer, onAcpAdapterSelect, onChange, remember]
  );

  const selectViewedChannel = useCallback((channelId: string) => {
    setViewingAcpAdapterId(null);
    setActiveChannelIdState(channelId);
    setModelSearch("");
    if (!canShowSideBySideRef.current) {
      clearChannelHoverCloseTimer();
      channelsOpenedByHoverRef.current = false;
      channelsPaneOpenRef.current = false;
      pendingFocusChannelSwitcherRef.current = true;
      setChannelsPaneOpen(false);
    } else {
      channelSwitcherRef.current?.focus();
    }
  }, [clearChannelHoverCloseTimer]);

  const selectAcpAdapter = useCallback(
    (adapter: AcpPickerAdapterItem) => {
      setViewingAcpAdapterId(adapter.channelId);
      onAcpAdapterSelect?.(adapter);
      if (!canShowSideBySideRef.current) {
        clearChannelHoverCloseTimer();
        channelsOpenedByHoverRef.current = false;
        channelsPaneOpenRef.current = false;
        pendingFocusChannelSwitcherRef.current = true;
        setChannelsPaneOpen(false);
      } else {
        clearChannelHoverCloseTimer();
        channelsOpenedByHoverRef.current = false;
        channelsPaneOpenRef.current = false;
        setChannelsPaneOpen(false);
        setOpen(false);
        triggerRef.current?.focus();
      }
    },
    [clearChannelHoverCloseTimer, onAcpAdapterSelect]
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
      if (hydratedHealth.status !== "stale") {
        onChange?.(hydratedHealth.selection);
      }
    }
  }, [isolateGlobal, onChange, preferVision, sessionKey]);

  const openModelPicker = useCallback(() => {
    clearChannelHoverCloseTimer();
    channelsOpenedByHoverRef.current = false;
    channelsPaneOpenRef.current = false;
    setModelSearch("");
    setChannelsPaneOpen(false);
    setActiveChannelIdState(null);
    setViewingAcpAdapterId(selectedAcpAdapter?.channelId ?? null);
    setOpen(true);
    triggerRef.current?.focus();
  }, [clearChannelHoverCloseTimer, selectedAcpAdapter?.channelId]);

  // The composer recovery banner asks the user to switch models: open the
  // models card directly from that prompt.
  const openModelPickerRef = useRef<() => void>(() => {});
  useEffect(() => {
    openModelPickerRef.current = () => {
      if (!open) {
        openModelPicker();
      }
      triggerRef.current?.focus();
    };
  }, [open, openModelPicker]);
  useEffect(() => {
    if (!ready) return;
    const onOpenPicker = () => openModelPickerRef.current();
    window.addEventListener("eostage:agent-open-model-picker", onOpenPicker);
    return () => window.removeEventListener("eostage:agent-open-model-picker", onOpenPicker);
  }, [ready]);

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
    clearChannelHoverCloseTimer();
    channelsOpenedByHoverRef.current = false;
    channelsPaneOpenRef.current = false;
    setChannelsPaneOpen(false);
    setOpen(false);
  }, [clearChannelHoverCloseTimer]);

  const hasOfficialSyncStatus = Boolean(officialSyncStatus);

  useLayoutEffect(() => {
    const wasOpen = prevOpenRef.current;
    const wasChannelsPaneOpen = prevChannelsPaneOpenRef.current;
    prevOpenRef.current = open;
    prevChannelsPaneOpenRef.current = open && channelsPaneOpen;
    if (!open) {
      setPopoverLayout((prev) => (prev.fixed ? INITIAL_POPOVER_LAYOUT : prev));
      return;
    }
    if (!canShowSideBySide && channelsPaneOpen) {
      if (channelsOpenedByHoverRef.current) {
        clearChannelHoverCloseTimer();
        channelsOpenedByHoverRef.current = false;
        channelsPaneOpenRef.current = false;
        if (
          typeof document !== "undefined" &&
          !(menuRef.current && menuRef.current.contains(document.activeElement))
        ) {
          pendingFocusChannelSwitcherRef.current = true;
        }
        setChannelsPaneOpen(false);
        return;
      }
      if (
        typeof document !== "undefined" &&
        !(menuRef.current && menuRef.current.contains(document.activeElement))
      ) {
        const activeChannelEl =
          menuRef.current?.querySelector<HTMLElement>(
            "[data-testid='model-picker-channels-list'] [aria-current='true']"
          ) ??
          menuRef.current?.querySelector<HTMLElement>(
            "[data-testid='model-picker-channels-list'] [role^='menuitem']"
          );
        activeChannelEl?.focus();
      }
    }
    if (
      !wasOpen &&
      typeof document !== "undefined" &&
      document.activeElement !== triggerRef.current &&
      !(menuRef.current && menuRef.current.contains(document.activeElement))
    ) {
      triggerRef.current?.focus();
    }
    if (!wasChannelsPaneOpen && channelsPaneOpen) {
      pendingFocusChannelSwitcherRef.current = false;
      if (!channelsOpenedByHoverRef.current) {
        const activeChannelEl =
          menuRef.current?.querySelector<HTMLElement>(
            "[data-testid='model-picker-channels-list'] [aria-current='true']"
          ) ??
          menuRef.current?.querySelector<HTMLElement>(
            "[data-testid='model-picker-channels-list'] [aria-checked='true']"
          ) ??
          menuRef.current?.querySelector<HTMLElement>(
            "[data-testid='model-picker-channels-list'] [role^='menuitem']"
          ) ??
          menuRef.current?.querySelector<HTMLElement>(
            "[data-testid='model-picker-channels-list'] button[data-testid^='model-picker-channel-']"
          );
        activeChannelEl?.focus();
      }
    } else if (pendingFocusChannelSwitcherRef.current && !channelsPaneOpen) {
      pendingFocusChannelSwitcherRef.current = false;
      channelSwitcherRef.current?.focus();
    }
    updatePopoverPosition();
  }, [
    open,
    groups,
    health.status,
    channelsPaneOpen,
    canShowSideBySide,
    resolvedChannelId,
    viewingAcpAdapterId,
    selectedAcpAdapter?.channelId,
    filteredModels.length,
    hasOfficialSyncStatus,
    clearChannelHoverCloseTimer,
    updatePopoverPosition,
  ]);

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
        close();
      }
    };
    const keydown = (event: KeyboardEvent) => {
      if (event.isComposing) return;
      if (event.key === "Escape") {
        event.preventDefault();
        if (channelsPaneOpenRef.current) {
          clearChannelHoverCloseTimer();
          channelsOpenedByHoverRef.current = false;
          channelsPaneOpenRef.current = false;
          pendingFocusChannelSwitcherRef.current = true;
          setChannelsPaneOpen(false);
          channelSwitcherRef.current?.focus();
          return;
        }
        close();
        triggerRef.current?.focus();
        return;
      }
      const isSearchFocused = document.activeElement === searchInputRef.current;
      if (
        (event.key === "ArrowRight" || event.key === "ArrowLeft") &&
        !isSearchFocused &&
        menuRef.current &&
        menuRef.current.contains(document.activeElement)
      ) {
        const channelsListEl = menuRef.current.querySelector<HTMLElement>(
          "[data-testid='model-picker-channels-list']"
        );
        const modelsListEl = menuRef.current.querySelector<HTMLElement>(
          "[data-testid='model-picker-models-list']"
        );
        if (
          event.key === "ArrowRight" &&
          channelsListEl &&
          modelsListEl &&
          channelsListEl.contains(document.activeElement)
        ) {
          const target =
            modelsListEl.querySelector<HTMLElement>("[aria-checked='true']") ??
            modelsListEl.querySelector<HTMLElement>("[role^='menuitem']");
          if (target) {
            event.preventDefault();
            target.focus();
            return;
          }
        }
        if (
          event.key === "ArrowLeft" &&
          channelsListEl &&
          modelsListEl &&
          modelsListEl.contains(document.activeElement)
        ) {
          const target =
            channelsListEl.querySelector<HTMLElement>("[aria-current='true']") ??
            channelsListEl.querySelector<HTMLElement>("[aria-checked='true']") ??
            channelsListEl.querySelector<HTMLElement>("[role^='menuitem']");
          if (target) {
            event.preventDefault();
            target.focus();
            return;
          }
        }
      }
      const isNavKey = ["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key);
      if (
        isNavKey &&
        !(isSearchFocused && (event.key === "Home" || event.key === "End")) &&
        menuRef.current &&
        (menuRef.current.contains(document.activeElement) ||
          document.activeElement === triggerRef.current)
      ) {
        event.preventDefault();
        const channelsListEl = menuRef.current.querySelector<HTMLElement>(
          "[data-testid='model-picker-channels-list']"
        );
        const modelsListEl = menuRef.current.querySelector<HTMLElement>(
          "[data-testid='model-picker-models-list']"
        );
        const focusInChannels =
          Boolean(channelsListEl && channelsListEl.contains(document.activeElement)) ||
          (Boolean(channelsListEl) && !modelsListEl);
        const targetSelector = focusInChannels
          ? "[data-testid='model-picker-channels-list'] [role^='menuitem']"
          : "[data-testid='model-picker-models-list'] [role^='menuitem']";
        const items = Array.from(menuRef.current.querySelectorAll<HTMLElement>(targetSelector));
        if (items.length === 0) return;
        const index = items.indexOf(document.activeElement as HTMLElement);
        const next =
          event.key === "Home"
            ? 0
            : event.key === "End"
              ? items.length - 1
              : index < 0
                ? event.key === "ArrowDown"
                  ? 0
                  : items.length - 1
                : (index + (event.key === "ArrowDown" ? 1 : -1) + items.length) % items.length;
        items[next]?.focus();
      }
    };
    const onResize = () => {
      updatePopoverPosition();
    };
    const onScroll = (event: Event) => {
      if (event.target instanceof Node && menuRef.current?.contains(event.target)) {
        return;
      }
      updatePopoverPosition();
    };
    document.addEventListener("mousedown", outside);
    document.addEventListener("keydown", keydown);
    window.addEventListener("resize", onResize);
    window.addEventListener("scroll", onScroll, { capture: true, passive: true });
    return () => {
      document.removeEventListener("mousedown", outside);
      document.removeEventListener("keydown", keydown);
      window.removeEventListener("resize", onResize);
      window.removeEventListener("scroll", onScroll, true);
    };
  }, [clearChannelHoverCloseTimer, close, open, updatePopoverPosition]);

  useEffect(() => {
    if (!open) {
      syncSeqRef.current += 1;
      clearSyncStatusTimer();
      clearChannelHoverCloseTimer();
      channelsOpenedByHoverRef.current = false;
      setOfficialSyncStatus(null);
      setSyncingOfficial(false);
      setChannelsPaneOpen(false);
      setActiveChannelIdState(null);
      prevChannelsPaneOpenRef.current = false;
      pendingFocusChannelSwitcherRef.current = false;
    }
  }, [clearChannelHoverCloseTimer, clearSyncStatusTimer, open]);

  const handleToggleOpen = () => {
    if (!ready && groups.length === 0 && channels.length === 0 && usableAcpAdapters.length === 0) {
      onGoSettings?.();
      return;
    }
    if (open) {
      close();
      return;
    }
    openModelPicker();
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

  const cardWidth = popoverLayout.paneWidth || undefined;

  const guestFreeCatalogEmpty =
    groups.length === 0 &&
    channels.some((channel) => isOfficialChannelId(channel.id) && !channel.key_ready);

  const hasAnyChannelsOrAcp = groups.length > 0 || usableAcpAdapters.length > 0;
  const showDualSideBySide = channelsPaneOpen && canShowSideBySide && hasAnyChannelsOrAcp;
  const showChannelsInPlace = channelsPaneOpen && !canShowSideBySide && hasAnyChannelsOrAcp;

  const renderChannelListAndFooter = () => (
    <>
      <div
        data-testid="model-picker-channels-list"
        className="eo-visible-scrollbar max-h-[216px] min-h-0 flex-1 overflow-y-auto overflow-x-hidden p-1.5 space-y-0.5"
      >
        {usableAcpAdapters.length > 0 && groups.length > 0 && (
          <div
            data-testid="model-picker-native-group-header"
            className="px-2 pt-0.5 pb-1 text-xs font-semibold text-sp-text-muted select-none"
          >
            {t("agent.acp.groupOfficialAndApi")}
          </div>
        )}
        {groups.map((group) => {
          const label = channelDisplayName(group.channel);
          const isOfficial = isOfficialChannelId(group.channel.id);
          const pill = channelAuthBadgeText(group.channel);
          const showBadge =
            !isOfficial &&
            Boolean(pill) &&
            !label.toLowerCase().includes(pill.toLowerCase());
          const isViewing = !activeAcpAdapter && group.channel.id === activeGroup?.channel.id;
          return (
            <button
              key={group.channel.id}
              type="button"
              role="menuitemradio"
              aria-checked={isViewing}
              aria-current={isViewing ? "true" : undefined}
              data-testid={`model-picker-channel-${group.channel.id}`}
              onClick={() => selectViewedChannel(group.channel.id)}
              className={cn(
                "flex h-8 w-full cursor-pointer items-center gap-2 rounded-[7px] px-2 text-left text-xs text-sp-text hover:bg-sp-hover transition-colors duration-fast ease-sp outline-none focus-visible:ring-1 focus-visible:ring-sp-accent",
                isViewing && "bg-sp-selected font-medium"
              )}
            >
              <Box className="h-3.5 w-3.5 shrink-0 text-sp-text-muted stroke-[1.6]" />
              <span className="flex min-w-0 flex-1 items-center gap-1.5">
                <span className="min-w-0 truncate" title={label}>
                  {label}
                </span>
                {showBadge && (
                  <span className="shrink-0 rounded-[4px] border border-sp-line/70 bg-sp-surface-muted px-1.5 py-0.5 text-xs font-medium leading-none text-sp-text-muted">
                    {pill}
                  </span>
                )}
              </span>
              {isViewing && (
                <Check className="h-3.5 w-3.5 shrink-0 text-sp-text-secondary" />
              )}
            </button>
          );
        })}

        {usableAcpAdapters.length > 0 && (
          <div data-testid="model-picker-acp-group" className="pt-1.5 space-y-0.5">
            <div
              data-testid="model-picker-acp-group-header"
              className="border-t border-sp-divider px-2 pt-2 pb-1 text-xs font-semibold text-sp-text-muted select-none"
            >
              {t("agent.acp.groupLocalAgents")}
            </div>
            {usableAcpAdapters.map((adapter) => {
              const isViewing = activeAcpAdapter?.channelId === adapter.channelId;
              return (
                <button
                  key={adapter.channelId}
                  type="button"
                  role="menuitemradio"
                  aria-checked={isViewing}
                  aria-current={isViewing ? "true" : undefined}
                  data-testid={`model-picker-acp-channel-${adapter.channelId}`}
                  onClick={() => selectAcpAdapter(adapter)}
                  className={cn(
                    "flex h-8 w-full cursor-pointer items-center gap-2 rounded-[7px] px-2 text-left text-xs text-sp-text hover:bg-sp-hover transition-colors duration-fast ease-sp outline-none focus-visible:ring-1 focus-visible:ring-sp-accent",
                    isViewing && "bg-sp-selected font-medium"
                  )}
                >
                  <span
                    data-status={adapter.status}
                    className={cn(
                      "h-2 w-2 shrink-0 rounded-full",
                      acpStatusDotClass(adapter.status)
                    )}
                  />
                  <span className="min-w-0 flex-1 truncate" title={adapter.displayName}>
                    {adapter.displayName}
                  </span>
                  {isViewing && (
                    <Check className="h-3.5 w-3.5 shrink-0 text-sp-text-secondary" />
                  )}
                </button>
              );
            })}
          </div>
        )}

        {usableAcpAdapters.length === 0 && onGoSettings && (
          <button
            type="button"
            role="menuitem"
            data-testid="model-picker-configure-acp-btn"
            onClick={() => {
              close();
              onGoSettings();
            }}
            className="mt-1 flex h-8 w-full cursor-pointer items-center gap-2 rounded-[7px] border-t border-sp-divider px-2 pt-1 text-left text-xs text-sp-text-muted hover:bg-sp-hover hover:text-sp-text transition-colors duration-fast ease-sp outline-none focus-visible:ring-1 focus-visible:ring-sp-accent"
          >
            <Terminal className="h-3.5 w-3.5 shrink-0 stroke-[1.6]" />
            <span className="truncate">{t("agent.acp.configureLocalAgents")}</span>
          </button>
        )}
      </div>
      <div className="flex h-9 shrink-0 items-center border-t border-sp-divider px-1.5">
        <button
          type="button"
          data-testid="model-picker-manage-btn"
          onClick={() => {
            close();
            onGoSettings?.();
          }}
          className="flex h-7 w-full cursor-pointer items-center rounded-[7px] px-2.5 text-left text-xs font-medium text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text transition-colors duration-fast ease-sp outline-none focus-visible:ring-1 focus-visible:ring-sp-accent"
        >
          {t("agent.modelPicker.manageModels")}
        </button>
      </div>
    </>
  );

  const activeLabel = activeGroup ? channelDisplayName(activeGroup.channel) : "";
  const activeIsOfficial = activeGroup ? isOfficialChannelId(activeGroup.channel.id) : false;
  const activePill = activeGroup ? channelAuthBadgeText(activeGroup.channel) : "";
  const showActiveBadge =
    !activeIsOfficial &&
    Boolean(activePill) &&
    !activeLabel.toLowerCase().includes(activePill.toLowerCase());

  const popoverNode = open ? (
    <div
      ref={menuRef}
      role="menu"
      aria-label={t("agent.modelPicker.modelMenuAria")}
      data-testid="agent-model-picker-popover"
      data-clamped-shift={popoverLayout.clampedShift}
      data-placement={popoverLayout.side}
      data-channels-mode={
        showDualSideBySide ? "side-by-side" : showChannelsInPlace ? "in-place" : "closed"
      }
      style={
        popoverLayout.fixed
          ? {
              position: "fixed",
              left: `${popoverLayout.left}px`,
              width: cardWidth ? `${cardWidth}px` : undefined,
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
        !popoverLayout.fixed && "absolute bottom-[calc(100%+8px)] z-50"
      )}
    >
      {/* First-class empty state for a guest catalog with zero free models. */}
      {groups.length === 0 && guestFreeCatalogEmpty ? (
        <div
          data-testid="model-picker-empty-free-catalog"
          style={{
            width: cardWidth ? `${cardWidth}px` : undefined,
            maxHeight: popoverLayout.fixed ? `${popoverLayout.maxHeight}px` : undefined,
          }}
          className="flex w-[312px] min-w-[276px] flex-col overflow-hidden rounded-[12px] border border-sp-line bg-sp-surface p-4 shadow-overlay dark:bg-sp-card"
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
      ) : (
        <>
          {/* Top-aligned left Channel Switcher card (wide mode) with 8px continuous hover bridge */}
          {showDualSideBySide && (
            <div
              data-testid="model-picker-channels-wrapper"
              onMouseEnter={handleChannelWrapperMouseEnter}
              onMouseLeave={handleChannelWrapperMouseLeave}
              className="absolute right-full top-0 z-10 pr-2"
            >
              <div
                data-testid="model-picker-channels-pane"
                style={{
                  maxHeight: popoverLayout.fixed ? `${popoverLayout.channelsMaxHeight}px` : undefined,
                }}
                className="flex w-[224px] shrink-0 flex-col overflow-hidden rounded-[12px] border border-sp-line bg-sp-surface shadow-overlay dark:bg-sp-card"
              >
                {renderChannelListAndFooter()}
              </div>
            </div>
          )}

          {/* Right-hand Models Card (or single card with narrow in-place channel switcher) */}
          <div
            data-testid="model-picker-card"
            style={{
              width: cardWidth ? `${cardWidth}px` : undefined,
              maxHeight: popoverLayout.fixed ? `${popoverLayout.maxHeight}px` : undefined,
            }}
            className="flex w-[312px] min-w-[276px] flex-col overflow-hidden rounded-[12px] border border-sp-line bg-sp-surface shadow-overlay dark:bg-sp-card"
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

            {hasAnyChannelsOrAcp && (activeGroup || activeAcpAdapter) ? (
              showChannelsInPlace ? (
                /* Narrow split-pane fallback: render Channel Switcher in-place */
                <div
                  data-testid="model-picker-channels-pane"
                  className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden"
                >
                  <div className="flex h-10 shrink-0 items-center border-b border-sp-divider px-2">
                    <button
                      type="button"
                      data-testid="model-picker-back-to-models-btn"
                      onClick={() => {
                        clearChannelHoverCloseTimer();
                        channelsOpenedByHoverRef.current = false;
                        pendingFocusChannelSwitcherRef.current = true;
                        setChannelsPaneOpen(false);
                      }}
                      className="flex h-7 cursor-pointer items-center gap-1.5 rounded-[7px] px-1.5 text-xs font-medium text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text transition-colors duration-fast ease-sp outline-none focus-visible:ring-1 focus-visible:ring-sp-accent"
                    >
                      <ChevronLeft className="h-3.5 w-3.5 shrink-0" />
                      <span>{t("agent.modelPicker.backToModels")}</span>
                    </button>
                  </div>
                  {renderChannelListAndFooter()}
                </div>
              ) : activeAcpAdapter ? (
                <div
                  data-testid="model-picker-acp-detail-pane"
                  style={{
                    width: cardWidth ? `${cardWidth}px` : undefined,
                  }}
                  className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden"
                >
                  <div className="flex h-10 shrink-0 items-center justify-between gap-1.5 border-b border-sp-divider px-2">
                    <button
                      ref={channelSwitcherRef}
                      type="button"
                      data-testid="model-picker-active-channel-header"
                      aria-expanded={channelsPaneOpen}
                      aria-label={
                        channelsPaneOpen
                          ? t("agent.modelPicker.collapseChannels")
                          : t("agent.modelPicker.switchChannel")
                      }
                      onMouseEnter={handleChannelHeaderMouseEnter}
                      onMouseLeave={handleChannelHeaderMouseLeave}
                      onClick={handleChannelHeaderClick}
                      className={cn(
                        "flex h-7 min-w-0 flex-1 cursor-pointer items-center gap-1.5 rounded-[7px] px-1.5 text-left transition-colors duration-fast ease-sp hover:bg-sp-hover outline-none focus-visible:ring-1 focus-visible:ring-sp-accent",
                        channelsPaneOpen && "bg-sp-hover/70"
                      )}
                    >
                      <Terminal className="h-3.5 w-3.5 shrink-0 text-sp-text-muted stroke-[1.6]" />
                      <span
                        className="min-w-0 truncate text-xs font-medium text-sp-text"
                        title={activeAcpAdapter.displayName}
                      >
                        {activeAcpAdapter.displayName}
                      </span>
                      <span className="shrink-0 rounded-[4px] border border-sp-line/70 bg-sp-surface-muted px-1.5 py-0.5 text-xs font-medium leading-none text-sp-text-muted">
                        ACP
                      </span>
                      <ChevronLeft
                        className={cn(
                          "ml-auto h-3.5 w-3.5 shrink-0 text-sp-text-muted transition-colors duration-fast ease-sp",
                          channelsPaneOpen && "text-sp-text"
                        )}
                      />
                    </button>
                  </div>
                  <div className="space-y-2 p-3 text-xs">
                    <div className="flex items-center justify-between gap-2">
                      <span className="text-sp-text-secondary">
                        {t("agent.acp.managedByCliModel")}
                      </span>
                      <span className="inline-flex shrink-0 items-center gap-1 rounded-[4px] border border-sp-line/70 bg-sp-surface-muted px-1.5 py-0.5 text-xs text-sp-text">
                        <span
                          className={cn(
                            "h-1.5 w-1.5 rounded-full",
                            acpStatusDotClass(activeAcpAdapter.status)
                          )}
                        />
                        {acpStatusSummary(activeAcpAdapter)}
                      </span>
                    </div>
                    <p className="text-xs leading-relaxed text-sp-text-muted">
                      {t("agent.acp.permissionHint")}
                    </p>
                  </div>
                </div>
              ) : (
                <>
                  <div
                    data-testid="model-picker-models-pane"
                    style={{
                      width: cardWidth ? `${cardWidth}px` : undefined,
                    }}
                    className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden"
                  >
                    {/* Top Row (h-10): channel switcher header (hover or click in wide mode, click-only in narrow) + optional official sync */}
                    <div className="flex h-10 shrink-0 items-center justify-between gap-1.5 border-b border-sp-divider px-2">
                      <button
                        ref={channelSwitcherRef}
                        type="button"
                        data-testid="model-picker-active-channel-header"
                        aria-expanded={channelsPaneOpen}
                        aria-label={
                          channelsPaneOpen
                            ? t("agent.modelPicker.collapseChannels")
                            : t("agent.modelPicker.switchChannel")
                        }
                        title={
                          channelsPaneOpen
                            ? t("agent.modelPicker.collapseChannels")
                            : t("agent.modelPicker.switchChannel")
                        }
                        onMouseEnter={handleChannelHeaderMouseEnter}
                        onMouseLeave={handleChannelHeaderMouseLeave}
                        onClick={handleChannelHeaderClick}
                        className={cn(
                          "flex h-7 min-w-0 flex-1 cursor-pointer items-center gap-1.5 rounded-[7px] px-1.5 text-left transition-colors duration-fast ease-sp hover:bg-sp-hover outline-none focus-visible:ring-1 focus-visible:ring-sp-accent",
                          channelsPaneOpen && "bg-sp-hover/70"
                        )}
                      >
                        <Box className="h-3.5 w-3.5 shrink-0 text-sp-text-muted stroke-[1.6]" />
                        <span
                          className="min-w-0 truncate text-xs font-medium text-sp-text"
                          title={activeLabel}
                        >
                          {activeLabel}
                        </span>
                        {showActiveBadge && (
                          <span className="shrink-0 rounded-[4px] border border-sp-line/70 bg-sp-surface-muted px-1.5 py-0.5 text-xs font-medium leading-none text-sp-text-muted">
                            {activePill}
                          </span>
                        )}
                        <ChevronLeft
                          className={cn(
                            "ml-auto h-3.5 w-3.5 shrink-0 text-sp-text-muted transition-colors duration-fast ease-sp",
                            channelsPaneOpen && "text-sp-text"
                          )}
                        />
                      </button>

                      {activeIsOfficial && (
                        <button
                          type="button"
                          data-testid="model-picker-sync-official-btn"
                          aria-label={t("agent.modelPicker.syncOfficialTitle")}
                          title={t("agent.modelPicker.syncOfficialTitle")}
                          disabled={syncingOfficial}
                          onClick={() => void handleSyncOfficialModels()}
                          className="inline-flex h-6 shrink-0 cursor-pointer items-center gap-1 whitespace-nowrap rounded-[6px] border border-sp-line/60 bg-sp-surface-muted/80 px-1.5 text-xs font-medium text-sp-text-secondary transition-colors duration-fast ease-sp hover:bg-sp-hover hover:text-sp-text disabled:cursor-not-allowed disabled:opacity-60 outline-none focus-visible:ring-1 focus-visible:ring-sp-accent"
                        >
                          <RefreshCw
                            className={cn(
                              "h-3 w-3 shrink-0 stroke-[1.6]",
                              syncingOfficial && "animate-spin"
                            )}
                          />
                          <span>
                            {syncingOfficial
                              ? t("agent.modelPicker.syncing")
                              : t("agent.modelPicker.sync")}
                          </span>
                        </button>
                      )}
                    </div>

                    {/* Search Row (h-9) filtering models inside activeGroup */}
                    <div className="flex h-9 shrink-0 items-center gap-2 border-b border-sp-divider px-3">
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

                    {/* Content-fitting scrollable models list (caps at 216px, zero blank void) */}
                    <div
                      data-testid="model-picker-models-list"
                      className="eo-visible-scrollbar max-h-[216px] min-h-0 flex-1 overflow-y-auto overflow-x-hidden p-1.5 space-y-0.5"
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
                          className="py-4"
                        />
                      ) : (
                        filteredModels.map((model) => {
                          if (!activeGroup) return null;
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
                          return (
                            <div
                              key={`${activeGroup.channel.id}::${model.id}`}
                              role="menuitemradio"
                              aria-checked={modelActive}
                              data-testid={`model-picker-model-${model.id}`}
                              data-channel-id={activeGroup.channel.id}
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
                                  {model.id}
                                </span>
                                {activeIsOfficial && model.is_free === true && (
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

                    {officialSyncStatus && (
                      <p
                        data-testid="model-picker-sync-status"
                        role={officialSyncStatus.kind === "err" ? "alert" : "status"}
                        className={cn(
                          "shrink-0 border-t border-sp-divider bg-sp-surface-muted/70 px-2.5 py-1.5 text-xs leading-tight",
                          officialSyncStatus.kind === "err"
                            ? "text-sp-text"
                            : "text-sp-text-secondary"
                        )}
                      >
                        {officialSyncStatus.text}
                      </p>
                    )}
                  </div>

                  {/* Bottom Footer: Reasoning Intensity Slider (driven strictly by selected model) */}
                  {sliderTargetModel && sliderTargetGroup && (
                    <ReasoningIntensitySlider
                      modelDisplayName={sliderTargetModel.id}
                      levels={sliderTargetModel.reasoning_levels ?? []}
                      activeLevel={activeSliderLevel}
                      onSelectLevel={(level) =>
                        handleSelectReasoningLevel(sliderTargetGroup.channel.id, sliderTargetModel, level)
                      }
                      onCycle={handleCycleReasoningLevel}
                    />
                  )}
                </>
              )
            ) : (
              <div className="flex shrink-0 items-center justify-center p-4">
                <EmptyState
                  kind="no-results"
                  size="menu"
                  title={t("agent.modelPicker.noChannel")}
                  primaryAction={
                    onGoSettings
                      ? {
                          label: t("agent.modelPicker.manageModels"),
                          onClick: () => {
                            close();
                            onGoSettings();
                          },
                        }
                      : undefined
                  }
                  className="py-4"
                />
              </div>
            )}
          </div>
        </>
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
          selectedAcpAdapter
            ? t("agent.modelPicker.triggerTitle", {
                model: selectedAcpAdapter.displayName,
                channel: `${t("agent.acp.groupLocalAgents")} · ${acpStatusSummary(selectedAcpAdapter)}`,
              })
            : ready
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
        {selectedAcpAdapter ? (
          <span
            data-testid="agent-model-picker-acp-badge"
            className="shrink-0 whitespace-nowrap rounded-[4px] border border-sp-line/70 bg-sp-surface-muted px-1 py-0 text-xs font-medium leading-[16px] text-sp-text-muted"
          >
            ACP
          </span>
        ) : (
          activeModelMeta.isFree === true && (
            <span
              data-testid="agent-model-picker-free-badge"
              className="shrink-0 whitespace-nowrap rounded-[4px] bg-sp-success-bg px-1 py-0 text-xs font-semibold leading-[16px] text-sp-success-text"
            >
              Free
            </span>
          )
        )}
      </button>
      {popoverNode ? (portalTarget ? createPortal(popoverNode, portalTarget) : popoverNode) : null}
    </div>
  );
}
