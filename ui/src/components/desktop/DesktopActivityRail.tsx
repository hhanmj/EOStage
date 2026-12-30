import React, { useState, useCallback, useEffect, useLayoutEffect, useRef } from "react";
import { flushSync } from "react-dom";
import {
  Plus,
  Search,
  Inbox,
  Database,
  Map,
  Download,
  History,
  HelpCircle,
  Settings,
  ArrowLeft,
  Blocks,
  X,
  User,
  RefreshCw,
} from "lucide-react";
import { InsarFringesIcon } from "@/components/icons/InsarIcons";
import { type EOStageAccountStatus } from "@/shell/api/eostageAccount";
import { cn } from "@/lib/utils";
import { notifyMapResizeSettled, notifyMapResizeSettledNextFrame } from "@/lib/deferredMapResize";
import { useI18n } from "@/i18n";
import { modShortcut } from "@/lib/platformShortcuts";
import type { SettingsCategory } from "../SettingsModal";
import {
  SETTINGS_CATEGORIES,
  SETTINGS_GROUPS,
  getSettingsCategoryLabel,
  readLastSettingsCategory,
  rememberSettingsCategory,
} from "@/shell/api/settingsEntries";
import type { ShellRoute } from "@/shell/api/shellRoutes";
import { historyFixtureSessionsFactory } from "./DesktopAgentWorkbench";
import { SidebarSessionTree } from "./SidebarSessionTree";
import { type NotificationItem } from "@/shell/api/notificationBell";
import { IntentionalMenuSurface } from "./IntentionalMenuSurface";
import { hasUnreadReleaseNotice, subscribeReleaseChangelog } from "@/shell/api/releaseChangelog";
import { NotificationPopover } from "./NotificationPopover";
import { AboutEOStageModal } from "./AboutEOStageModal";
import type {
  AppUpdateCheckResultView,
  AppUpdateDownloadProgress,
} from "@/shell/api/appUpdateUi";
import {
  SPRING_PRESETS,
  canAnimateSpringInBrowser,
  clamp,
  createSpring,
  createStretchyHighlight,
  hideStretchyHighlight,
  measureRelativeLayoutRect,
  readStretchyHighlightMetrics,
  settleIfClose,
  snapSpring,
  stepSpringSubdivided,
  stepStretchyHighlight,
  targetStretchyHighlight,
  tuneSpring,
  type Spring1D,
} from "@/lib/springDropdownMotion";

export interface DesktopActivityRailProps {
  activeRoute: ShellRoute | null;
  onNavigate: (route: ShellRoute) => void;
  downloadsAlert?: boolean;
  onOpenDownloads?: () => void;
  onOpenDataCatalog?: () => void;
  dataCatalogOpen?: boolean;
  activeDataSourceLabel?: string | null;
  onOpenSettingsCategory?: (category: SettingsCategory) => void;
  dark?: boolean;
  onToggleDark?: () => void;
  appVersion?: string | null;
  expanded?: boolean;
  onToggleExpanded?: () => void;
  sidebarWidth?: number;
  onSidebarWidthChange?: (width: number) => void;
  onNewChat?: () => void;
  onOpenSession?: (sessionId: string) => void;
  activeSessionId?: string | null;
  sessionsRefreshKey?: string | null;
  fontSize?: number;
  onFontSizeChange?: (px: number) => void;
  settingsCategory?: SettingsCategory;
  onSettingsCategoryChange?: (category: SettingsCategory) => void;
  onCloseSettings?: () => void;
  onOpenCommandPalette?: () => void;
  activeSessionRunStatus?: string | null;
  sessionRunStatuses?: Record<string, string>;
  // Inbox notification props
  unreadCount?: number;
  notifications?: NotificationItem[];
  unreadIds?: string[];
  onNotificationClick?: (item: NotificationItem) => void;
  onMarkAllRead?: () => void;
  onClearRead?: () => void;
  onInboxOpenChange?: (open: boolean) => void;
  onReplayOnboarding?: () => void;
  onReplayWelcome?: () => void;
  onCheckAppUpdate?: () => Promise<
    | AppUpdateCheckResultView
    | import("@/shell/api/appUpdateUi").CoordinatedUpdateCheckOutcome
    | null
  >;
  onUpdateChecked?: (result: AppUpdateCheckResultView) => void;
  onStartAppUpdate?: (result: AppUpdateCheckResultView) => void;
  availableUpdate?: AppUpdateCheckResultView | null;
  updateNotificationUnread?: boolean;
  updateInstallBusy?: boolean;
  updateDownloadProgress?: AppUpdateDownloadProgress | null;
  onOpenUpdateDialog?: (update: AppUpdateCheckResultView) => void;
  accountStatus?: EOStageAccountStatus | null;
  onOpenLogin?: () => void;
  onOpenBilling?: (tab?: "balance" | "usage") => void;
  onRefreshAccount?: () => void;
  onLogoutAccount?: () => void;
}

import {
  SHELL_FONT_SIZES,
  MIN_SHELL_FONT_SIZE,
  MAX_SHELL_FONT_SIZE,
  DEFAULT_SHELL_FONT_SIZE,
} from "../SettingsModal";

export {
  SHELL_FONT_SIZES,
  MIN_SHELL_FONT_SIZE,
  MAX_SHELL_FONT_SIZE,
  DEFAULT_SHELL_FONT_SIZE,
};

export const NAV_ITEMS = [
  { route: "workbench", labelKey: "shell.nav.mapWorkbench", icon: Map },
  { route: "downloads", labelKey: "shell.nav.downloads", icon: Download },
  { route: "insar", labelKey: "shell.nav.insar", icon: InsarFringesIcon },
  { route: "plugins", labelKey: "shell.nav.plugins", icon: Blocks },
] as const;

/**
 * Single source of truth for primary-rail button indices.
 *
 * Buttons render in exactly this order (new chat -> workbench -> downloads ->
 * InSAR -> data catalogue -> all conversations -> plugins), so `navBtnRefs`,
 * the hover index and `activePrimaryNavIdx` always describe the same button.
 */
export const PRIMARY_RAIL_NAV_INDEX = {
  newChat: 0,
  workbench: 1,
  downloads: 2,
  insar: 3,
  dataCatalog: 4,
  allChats: 5,
  plugins: 6,
} as const;

const DEFAULT_SIDEBAR_WIDTH = 248;
const MIN_SIDEBAR_WIDTH = 200;
const MAX_SIDEBAR_WIDTH = 360;
const SIDEBAR_WIDTH_STORAGE_KEY = "eostage.shell.sidebarWidth";
const COLLAPSED_RAIL_WIDTH = 52;
const DRAG_COLLAPSE_BELOW = 150;
const DRAG_EXPAND_ABOVE = 120;
const DRAG_HYSTERESIS = 24;
const SIDEBAR_MOTION_MS = 320;
const REDUCED_MOTION_QUERY = "(prefers-reduced-motion: reduce)";

function usePrefersReducedMotion(): boolean {
  const [reduced, setReduced] = useState<boolean>(
    () =>
      typeof window !== "undefined" &&
      typeof window.matchMedia === "function" &&
      window.matchMedia(REDUCED_MOTION_QUERY).matches
  );
  useEffect(() => {
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") return;
    const query = window.matchMedia(REDUCED_MOTION_QUERY);
    const onChange = () => setReduced(query.matches);
    query.addEventListener?.("change", onChange);
    return () => query.removeEventListener?.("change", onChange);
  }, []);
  return reduced;
}

function nextFrame(callback: () => void): () => void {
  if (typeof window.requestAnimationFrame !== "function") {
    const timer = window.setTimeout(callback, 16);
    return () => window.clearTimeout(timer);
  }
  let inner = 0;
  const outer = window.requestAnimationFrame(() => {
    inner = window.requestAnimationFrame(callback);
  });
  return () => {
    window.cancelAnimationFrame?.(outer);
    if (inner) window.cancelAnimationFrame?.(inner);
  };
}

function readPersistedSidebarWidth(): number {
  try {
    const saved =
      typeof window !== "undefined"
        ? window.localStorage.getItem(SIDEBAR_WIDTH_STORAGE_KEY)
        : null;
    if (saved) {
      const num = parseInt(saved, 10);
      if (!Number.isNaN(num) && num >= MIN_SIDEBAR_WIDTH && num <= MAX_SIDEBAR_WIDTH) {
        return num;
      }
    }
  } catch {
    // ignore
  }
  return DEFAULT_SIDEBAR_WIDTH;
}

function writePersistedSidebarWidth(w: number): void {
  try {
    if (typeof window !== "undefined") {
      window.localStorage.setItem(SIDEBAR_WIDTH_STORAGE_KEY, String(w));
    }
  } catch {
    // ignore
  }
}

export function DesktopActivityRail({
  activeRoute,
  onNavigate,
  downloadsAlert = false,
  onOpenDownloads,
  onOpenDataCatalog,
  dataCatalogOpen = false,
  activeDataSourceLabel,
  onOpenSettingsCategory,
  expanded = true,
  onToggleExpanded,
  sidebarWidth: controlledWidth,
  onSidebarWidthChange,
  onNewChat,
  onOpenSession,
  activeSessionId,
  sessionsRefreshKey,
  fontSize = DEFAULT_SHELL_FONT_SIZE,
  settingsCategory,
  onSettingsCategoryChange,
  onCloseSettings,
  onOpenCommandPalette,
  activeSessionRunStatus,
  sessionRunStatuses,
  unreadCount = 0,
  notifications = [],
  unreadIds = [],
  onNotificationClick,
  onMarkAllRead,
  onClearRead,
  onInboxOpenChange,
  onReplayOnboarding,
  onReplayWelcome,
  onCheckAppUpdate,
  onUpdateChecked,
  onStartAppUpdate,
  availableUpdate = null,
  updateNotificationUnread,
  updateInstallBusy = false,
  updateDownloadProgress = null,
  onOpenUpdateDialog,
  accountStatus,
  onOpenLogin,
  onOpenBilling,
  onRefreshAccount,
  onLogoutAccount,
}: DesktopActivityRailProps) {
  const { t } = useI18n();
  const [localWidth, setLocalWidth] = useState<number>(readPersistedSidebarWidth);
  const currentWidth = controlledWidth ?? localWidth;
  const fontScale = Number(
    (
      Math.min(
        MAX_SHELL_FONT_SIZE,
        Math.max(MIN_SHELL_FONT_SIZE, fontSize ?? DEFAULT_SHELL_FONT_SIZE)
      ) / DEFAULT_SHELL_FONT_SIZE
    ).toFixed(4)
  );
  const scaledCollapsedWidth = Math.round(COLLAPSED_RAIL_WIDTH * fontScale);
  const scaledExpandedWidth = Math.max(
    MIN_SIDEBAR_WIDTH,
    Math.min(420, Math.round(currentWidth * fontScale))
  );
  const navItems = NAV_ITEMS.map((item) => ({ ...item, label: t(item.labelKey) }));
  const [isDragging, setIsDragging] = useState(false);
  const [dragLiveWidth, setDragLiveWidth] = useState<number | null>(null);
  const [dragZoneExpanded, setDragZoneExpanded] = useState<boolean | null>(null);
  const [snapAnimating, setSnapAnimating] = useState(false);
  const snapTimerRef = useRef<number | null>(null);
  const reducedMotion = usePrefersReducedMotion();
  const resolvedSettingsCategory = settingsCategory ?? readLastSettingsCategory();
  const [inboxOpen, setInboxOpen] = useState(false);
  const [inboxPinned, setInboxPinned] = useState(false);
  const [hasUnreadChangelog, setHasUnreadChangelog] = useState<boolean>(() =>
    hasUnreadReleaseNotice()
  );
  useEffect(() => {
    return subscribeReleaseChangelog(() => {
      setHasUnreadChangelog(hasUnreadReleaseNotice());
    });
  }, []);
  const [helpOpen, setHelpOpen] = useState(false);
  const [accountMenuOpen, setAccountMenuOpen] = useState(false);
  const inboxRef = useRef<HTMLDivElement>(null);
  const helpRef = useRef<HTMLDivElement>(null);
  const accountRef = useRef<HTMLDivElement>(null);
  const navRef = useRef<HTMLElement | null>(null);
  const expandedSheetRef = useRef<HTMLDivElement | null>(null);
  const headerBlockRef = useRef<HTMLDivElement | null>(null);
  const headerNaturalHeightRef = useRef<number>(44);
  const helpBtnWrapRef = useRef<HTMLDivElement | null>(null);
  const primaryNavRef = useRef<HTMLDivElement | null>(null);
  const navHighlightRef = useRef<HTMLDivElement | null>(null);
  const navBtnRefs = useRef<Array<HTMLButtonElement | null>>([]);
  const [hoveredNavIdx, setHoveredNavIdx] = useState<number | null>(null);
  const [springNavReady, setSpringNavReady] = useState(false);
  const settingsNavRef = useRef<HTMLDivElement | null>(null);
  const settingsHighlightRef = useRef<HTMLDivElement | null>(null);
  const settingsBtnRefs = useRef<Record<string, HTMLButtonElement | null>>({});
  const [hoveredSettingsKey, setHoveredSettingsKey] = useState<string | null>(null);
  const [springSettingsReady, setSpringSettingsReady] = useState(false);
  const [springWidthActive, setSpringWidthActive] = useState(false);
  const [springBrowserMode, setSpringBrowserMode] = useState(
    () =>
      typeof window !== "undefined" &&
      typeof window.requestAnimationFrame === "function" &&
      !(
        typeof window.matchMedia === "function" &&
        window.matchMedia(REDUCED_MOTION_QUERY).matches
      )
  );

  const widthSpringRef = useRef<Spring1D>(
    createSpring(
      expanded ? scaledExpandedWidth : scaledCollapsedWidth,
      SPRING_PRESETS.sidebarExpand.k,
      SPRING_PRESETS.sidebarExpand.c
    )
  );
  const railRafRef = useRef<number | null>(null);
  const railSettleTimerRef = useRef<number | null>(null);
  const navHighlightStateRef = useRef(createStretchyHighlight());
  const navHighlightRafRef = useRef<number | null>(null);
  const navHighlightSettleTimerRef = useRef<number | null>(null);
  const prevSpringWidthActiveRef = useRef<boolean>(false);
  const settingsHighlightStateRef = useRef(createStretchyHighlight());
  const settingsHighlightRafRef = useRef<number | null>(null);
  const settingsHighlightSettleTimerRef = useRef<number | null>(null);

  useEffect(
    () => () => {
      if (snapTimerRef.current !== null) window.clearTimeout(snapTimerRef.current);
      if (railSettleTimerRef.current !== null) {
        window.clearTimeout(railSettleTimerRef.current);
      }
      if (navHighlightSettleTimerRef.current !== null) {
        window.clearTimeout(navHighlightSettleTimerRef.current);
      }
      if (settingsHighlightSettleTimerRef.current !== null) {
        window.clearTimeout(settingsHighlightSettleTimerRef.current);
      }
      if (railRafRef.current !== null && typeof window !== "undefined") {
        window.cancelAnimationFrame(railRafRef.current);
      }
      if (navHighlightRafRef.current !== null && typeof window !== "undefined") {
        window.cancelAnimationFrame(navHighlightRafRef.current);
      }
      if (settingsHighlightRafRef.current !== null && typeof window !== "undefined") {
        window.cancelAnimationFrame(settingsHighlightRafRef.current);
      }
    },
    []
  );

  // 切换路由或开关弹窗时立即清空悬停态，避免离开前残留高亮底色块
  useEffect(() => {
    setHoveredNavIdx(null);
    setHoveredSettingsKey(null);
  }, [activeRoute, dataCatalogOpen, resolvedSettingsCategory]);

  // 仅在存在悬停项时监听窗口指针边界与失焦，彻底兜底 WKWebView 偶发吞掉 mouseleave 导致的阴影块滞留
  useEffect(() => {
    if (hoveredNavIdx === null || typeof window === "undefined") return;
    const clearHover = () => setHoveredNavIdx(null);
    const onPointerMove = (ev: PointerEvent) => {
      const container = primaryNavRef.current;
      if (!container) {
        setHoveredNavIdx(null);
        return;
      }
      const rect = container.getBoundingClientRect();
      if (rect.width <= 0 || rect.height <= 0) return;
      if (
        ev.clientX < rect.left + 1 ||
        ev.clientX > rect.right - 1 ||
        ev.clientY < rect.top + 1 ||
        ev.clientY > rect.bottom - 1
      ) {
        setHoveredNavIdx(null);
      }
    };
    window.addEventListener("pointermove", onPointerMove, { passive: true });
    window.addEventListener("blur", clearHover);
    return () => {
      window.removeEventListener("pointermove", onPointerMove);
      window.removeEventListener("blur", clearHover);
    };
  }, [hoveredNavIdx]);

  const targetExpanded = isDragging && dragZoneExpanded !== null ? dragZoneExpanded : expanded;

  const [renderExpanded, setRenderExpanded] = useState(expanded);
  useEffect(() => {
    if (targetExpanded === renderExpanded) return;
    if (targetExpanded || reducedMotion) {
      setRenderExpanded(targetExpanded);
      return;
    }
    // 真实浏览器弹簧收起期间保持同一套图标与渐变层连续收拢，由弹簧落定回调精确切换，避免中途卸载会话树造成主线程掉帧卡顿
    if (canAnimateSpringInBrowser(navRef.current)) {
      return;
    }
    const timer = window.setTimeout(() => setRenderExpanded(false), SIDEBAR_MOTION_MS);
    return () => window.clearTimeout(timer);
  }, [targetExpanded, renderExpanded, reducedMotion]);

  const isExpandedView = targetExpanded || renderExpanded;

  const [contentShown, setContentShown] = useState(true);
  const prevTargetExpandedRef = useRef(targetExpanded);
  useLayoutEffect(() => {
    const wasExpanded = prevTargetExpandedRef.current;
    prevTargetExpandedRef.current = targetExpanded;
    if (wasExpanded === targetExpanded) return;
    if (reducedMotion || !targetExpanded) {
      setContentShown(true);
      return;
    }
    setContentShown(false);
    return nextFrame(() => setContentShown(true));
  }, [targetExpanded, reducedMotion]);
  const contentVisible = !isExpandedView || (contentShown && targetExpanded);

  useEffect(() => {
    if (!targetExpanded && !inboxPinned) {
      setInboxOpen(false);
      setAccountMenuOpen(false);
    }
  }, [targetExpanded, inboxPinned]);

  const clearSnapAnimation = useCallback(() => {
    if (snapTimerRef.current !== null) {
      window.clearTimeout(snapTimerRef.current);
      snapTimerRef.current = null;
    }
    setSnapAnimating(false);
  }, []);

  const startSnapAnimation = useCallback(() => {
    if (snapTimerRef.current !== null) window.clearTimeout(snapTimerRef.current);
    setSnapAnimating(true);
    snapTimerRef.current = window.setTimeout(() => {
      snapTimerRef.current = null;
      setSnapAnimating(false);
    }, SIDEBAR_MOTION_MS);
  }, []);

  useEffect(() => {
    if (!accountMenuOpen) return;
    const handleClickOutside = (e: MouseEvent) => {
      if (accountRef.current && !accountRef.current.contains(e.target as Node)) {
        setAccountMenuOpen(false);
      }
    };
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setAccountMenuOpen(false);
      }
    };
    document.addEventListener("mousedown", handleClickOutside);
    window.addEventListener("keydown", handleKeyDown);
    return () => {
      document.removeEventListener("mousedown", handleClickOutside);
      window.removeEventListener("keydown", handleKeyDown);
    };
  }, [accountMenuOpen]);

  const updateWidth = useCallback(
    (w: number) => {
      const clamped = Math.max(MIN_SIDEBAR_WIDTH, Math.min(MAX_SIDEBAR_WIDTH, Math.round(w)));
      setLocalWidth(clamped);
      writePersistedSidebarWidth(clamped);
      onSidebarWidthChange?.(clamped);
    },
    [onSidebarWidthChange]
  );

  const handleOpenSettings = () => {
    const lastCategory = readLastSettingsCategory();
    if (onOpenSettingsCategory) {
      onOpenSettingsCategory(lastCategory);
    }
    onNavigate("settings");
  };

  const handleCloseSettings = () => {
    if (onCloseSettings) {
      onCloseSettings();
    } else {
      onNavigate("agent");
    }
  };

  const handleResetWidth = useCallback(() => {
    updateWidth(DEFAULT_SIDEBAR_WIDTH);
    if (!expanded && onToggleExpanded) {
      onToggleExpanded();
    }
  }, [expanded, onToggleExpanded, updateWidth]);

  const handlePointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    e.preventDefault();
    try {
      e.currentTarget.setPointerCapture(e.pointerId);
    } catch {
      // ignore
    }
    const handle = e.currentTarget;
    const prevBodyCursor = typeof document !== "undefined" ? document.body.style.cursor : "";
    const prevBodyUserSelect = typeof document !== "undefined" ? document.body.style.userSelect : "";
    if (typeof document !== "undefined") {
      document.body.style.cursor = "col-resize";
      document.body.style.userSelect = "none";
    }
    setIsDragging(true);
    setDragZoneExpanded(expanded);

    const startX = e.clientX;
    const startW = expanded ? scaledExpandedWidth : scaledCollapsedWidth;
    let zoneExpanded = expanded;
    const collapseBelow = expanded ? DRAG_COLLAPSE_BELOW : DRAG_EXPAND_ABOVE - DRAG_HYSTERESIS;
    const expandAbove = expanded ? DRAG_COLLAPSE_BELOW + DRAG_HYSTERESIS : DRAG_EXPAND_ABOVE;

    const onPointerMove = (ev: PointerEvent) => {
      const rawW = startW + (ev.clientX - startX);
      const nextZone = zoneExpanded ? rawW >= collapseBelow : rawW > expandAbove;
      if (nextZone !== zoneExpanded) {
        zoneExpanded = nextZone;
        setDragZoneExpanded(nextZone);
        startSnapAnimation();
      } else if (zoneExpanded && rawW >= MIN_SIDEBAR_WIDTH) {
        clearSnapAnimation();
      }

      const maxScaledWidth = Math.max(
        MAX_SIDEBAR_WIDTH,
        Math.min(420, Math.round(MAX_SIDEBAR_WIDTH * fontScale))
      );
      if (!zoneExpanded) {
        setDragLiveWidth(scaledCollapsedWidth);
      } else if (expanded) {
        setDragLiveWidth(Math.max(MIN_SIDEBAR_WIDTH, Math.min(maxScaledWidth, rawW)));
      } else {
        setDragLiveWidth(Math.min(maxScaledWidth, Math.max(scaledExpandedWidth, Math.round(rawW))));
      }
    };

    const onPointerUp = (ev: PointerEvent) => {
      window.removeEventListener("pointermove", onPointerMove);
      window.removeEventListener("pointerup", onPointerUp);
      window.removeEventListener("pointercancel", onPointerUp);
      if (typeof document !== "undefined") {
        document.body.style.cursor = prevBodyCursor;
        document.body.style.userSelect = prevBodyUserSelect;
      }
      try {
        handle.releasePointerCapture(ev.pointerId);
      } catch {
        // ignore
      }
      setIsDragging(false);
      setDragLiveWidth(null);
      setDragZoneExpanded(null);
      notifyMapResizeSettledNextFrame();

      const finalRawW = startW + (ev.clientX - startX);
      if (expanded) {
        if (!zoneExpanded) {
          onToggleExpanded?.();
        } else {
          updateWidth(finalRawW / fontScale);
        }
      } else if (zoneExpanded) {
        if (finalRawW > scaledExpandedWidth) {
          updateWidth(finalRawW / fontScale);
        }
        onToggleExpanded?.();
      }
    };

    window.addEventListener("pointermove", onPointerMove);
    window.addEventListener("pointerup", onPointerUp);
    window.addEventListener("pointercancel", onPointerUp);
  };

  const handleKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (e.key === "ArrowLeft") {
      e.preventDefault();
      if (expanded) {
        const next = currentWidth - 16;
        if (next < 150) {
          onToggleExpanded?.();
        } else {
          updateWidth(next);
        }
      }
    } else if (e.key === "ArrowRight") {
      e.preventDefault();
      if (!expanded) {
        onToggleExpanded?.();
      } else {
        updateWidth(currentWidth + 16);
      }
    } else if (e.key === "Enter") {
      e.preventDefault();
      handleResetWidth();
    }
  };

  const effectiveWidth = isDragging
    ? (dragLiveWidth ?? (expanded ? scaledExpandedWidth : scaledCollapsedWidth))
    : (expanded ? scaledExpandedWidth : scaledCollapsedWidth);
  const sheetWidth = Math.max(
    MIN_SIDEBAR_WIDTH,
    effectiveWidth >= MIN_SIDEBAR_WIDTH ? effectiveWidth : scaledExpandedWidth
  );
  const widthAnimating = !reducedMotion && !springWidthActive && (!isDragging || snapAnimating);

  // `+ 新建会话` 仅作为触发动作，不锁定固定选中阴影块，悬停滑出后彻底消失
  const activePrimaryNavIdx = dataCatalogOpen
    ? PRIMARY_RAIL_NAV_INDEX.dataCatalog
    : activeRoute === "workbench"
      ? PRIMARY_RAIL_NAV_INDEX.workbench
      : activeRoute === "downloads"
        ? PRIMARY_RAIL_NAV_INDEX.downloads
        : activeRoute === "insar"
          ? PRIMARY_RAIL_NAV_INDEX.insar
          : activeRoute === "history"
            ? PRIMARY_RAIL_NAV_INDEX.allChats
            : activeRoute === "plugins"
              ? PRIMARY_RAIL_NAV_INDEX.plugins
              : null;

  // 4-substep 1D 侧边栏丝滑弹簧收放：收起时文字带右缘羽化渐变柔和消融、同一组导航图标连续上移归位零生硬切换（jsdom 与 reduced-motion 保持同步静态）
  const prevSpringExpandedRef = useRef<boolean>(targetExpanded);
  const prevRouteForRailRef = useRef<ShellRoute | null>(activeRoute);
  useLayoutEffect(() => {
    const navEl = navRef.current;
    const wasExpanded = prevSpringExpandedRef.current;
    prevSpringExpandedRef.current = targetExpanded;
    const prevRoute = prevRouteForRailRef.current;
    prevRouteForRailRef.current = activeRoute;
    const leavingSettingsToCollapsed =
      prevRoute === "settings" && activeRoute !== "settings" && !targetExpanded;

    const resetHelpWrapStyles = () => {
      const helpWrap = helpBtnWrapRef.current;
      if (!helpWrap) return;
      helpWrap.style.width = "";
      helpWrap.style.marginRight = "";
      helpWrap.style.overflow = "";
      helpWrap.style.opacity = "";
      helpWrap.style.transform = "";
    };

    const clearInlineRailMorph = () => {
      const sheet = expandedSheetRef.current;
      if (sheet) {
        sheet.style.maskImage = "";
        sheet.style.webkitMaskImage = "";
      }
      if (primaryNavRef.current) {
        primaryNavRef.current.style.paddingTop = "";
      }
      resetHelpWrapStyles();
      if (navEl) {
        navEl.querySelectorAll<HTMLElement>("[data-rail-fade]").forEach((el) => {
          el.style.opacity = "";
          el.style.transform = "";
        });
      }
    };

    if (
      !canAnimateSpringInBrowser(navEl) ||
      reducedMotion ||
      activeRoute === "settings" ||
      leavingSettingsToCollapsed
    ) {
      if (railRafRef.current !== null) {
        window.cancelAnimationFrame(railRafRef.current);
        railRafRef.current = null;
      }
      if (railSettleTimerRef.current !== null) {
        window.clearTimeout(railSettleTimerRef.current);
        railSettleTimerRef.current = null;
      }
      clearInlineRailMorph();
      setSpringBrowserMode(false);
      setSpringWidthActive(false);
      snapSpring(widthSpringRef.current, effectiveWidth);
      if (navEl) {
        navEl.style.width = `${effectiveWidth}px`;
      }
      if (renderExpanded !== targetExpanded && (activeRoute === "settings" || !targetExpanded)) {
        setRenderExpanded(targetExpanded);
      }
      return;
    }

    setSpringBrowserMode(true);
    if (
      headerBlockRef.current &&
      !headerBlockRef.current.style.height &&
      headerBlockRef.current.offsetHeight > 24 &&
      targetExpanded &&
      wasExpanded
    ) {
      headerNaturalHeightRef.current = headerBlockRef.current.offsetHeight;
    }

    if (isDragging && !snapAnimating) {
      if (railRafRef.current !== null) {
        window.cancelAnimationFrame(railRafRef.current);
        railRafRef.current = null;
      }
      if (railSettleTimerRef.current !== null) {
        window.clearTimeout(railSettleTimerRef.current);
        railSettleTimerRef.current = null;
      }
      snapSpring(widthSpringRef.current, effectiveWidth);
      navEl!.style.width = `${effectiveWidth}px`;
      setSpringWidthActive(false);
      if (!targetExpanded) {
        if (navEl) {
          navEl.querySelectorAll<HTMLElement>("[data-rail-fade]").forEach((el) => {
            el.style.opacity = "0.000";
          });
        }
        if (renderExpanded) {
          setRenderExpanded(false);
        }
      } else {
        clearInlineRailMorph();
      }
      return;
    }

    if (wasExpanded === targetExpanded && Math.abs(widthSpringRef.current.t - effectiveWidth) < 0.5) {
      if (!springWidthActive) {
        snapSpring(widthSpringRef.current, effectiveWidth);
        if (navEl) navEl.style.width = `${effectiveWidth}px`;
        if (!targetExpanded) {
          clearInlineRailMorph();
          if (renderExpanded) {
            setRenderExpanded(false);
          }
        }
      }
      return;
    }

    if (railRafRef.current !== null) {
      window.cancelAnimationFrame(railRafRef.current);
      railRafRef.current = null;
    }
    if (railSettleTimerRef.current !== null) {
      window.clearTimeout(railSettleTimerRef.current);
      railSettleTimerRef.current = null;
    }

    if (wasExpanded !== targetExpanded && hoveredNavIdx !== null) {
      setHoveredNavIdx(null);
    }

    if (
      headerBlockRef.current &&
      !headerBlockRef.current.style.height &&
      headerBlockRef.current.offsetHeight > 24
    ) {
      headerNaturalHeightRef.current = headerBlockRef.current.offsetHeight;
    }

    const startW =
      Math.abs(widthSpringRef.current.x - effectiveWidth) > 2
        ? widthSpringRef.current.x
        : navEl!.offsetWidth > 0
          ? navEl!.offsetWidth
          : widthSpringRef.current.x;
    if (Math.abs(widthSpringRef.current.x - startW) > 2) {
      widthSpringRef.current.x = startW;
    }
    if (targetExpanded) {
      tuneSpring(
        widthSpringRef.current,
        SPRING_PRESETS.sidebarExpand.k,
        SPRING_PRESETS.sidebarExpand.c,
        false
      );
    } else {
      tuneSpring(
        widthSpringRef.current,
        SPRING_PRESETS.sidebarCollapse.k,
        SPRING_PRESETS.sidebarCollapse.c,
        false
      );
    }
    widthSpringRef.current.t = effectiveWidth;

    const fullExpandedW = Math.max(MIN_SIDEBAR_WIDTH, scaledExpandedWidth);
    const hdrNaturalH = headerNaturalHeightRef.current;
    const fadeEls = Array.from(navEl!.querySelectorAll<HTMLElement>("[data-rail-fade]"));
    const activeBtnForMorph =
      activePrimaryNavIdx !== null ? navBtnRefs.current[activePrimaryNavIdx] : null;
    const initialActiveRect =
      activeBtnForMorph && primaryNavRef.current
        ? measureRelativeLayoutRect(primaryNavRef.current, activeBtnForMorph)
        : null;

    const applyContinuousMorph = (w: number) => {
      const p = clamp(
        (w - scaledCollapsedWidth) / Math.max(1, fullExpandedW - scaledCollapsedWidth),
        0,
        1
      );

      // 文字与次要区块先于右边框平滑渐变消融（p 从 1.0 降至 0.36 期间透明度平滑降为 0，并轻微左移 6px）
      // 绝不对包含常驻功能图标的容器整体加 CSS maskImage，确保导航图标从头到尾 100% 常驻清晰不消失
      const textOp = clamp((p - 0.36) / 0.64, 0, 1);
      const textShiftX = (1 - textOp) * -6;
      for (let i = 0; i < fadeEls.length; i += 1) {
        const el = fadeEls[i];
        el.style.opacity = `${textOp.toFixed(3)}`;
        el.style.transform = `translate3d(${textShiftX.toFixed(2)}px, 0, 0)`;
      }

      // 顶部保持固定高度槽位（展开横向展示标题与搜索/收件箱；收起后在同高槽位内上下堆叠搜索与收件箱），确保下方 6 枚导航图标绝不垂直上移跳跃
      // 激活导航项底色胶囊随宽度从整行平滑收缩为居中缩放后的图标方块（使用首帧预测量尺寸，保持 top 恒定零垂直跳跃）
      const pill = navHighlightRef.current;
      if (pill && initialActiveRect) {
        const collapsedBtnSize = Math.round(30 * fontScale);
        const collapsedBtnLeft = Math.max(0, (scaledCollapsedWidth - collapsedBtnSize) / 2);
        const expandedLeft = initialActiveRect.width > collapsedBtnSize ? initialActiveRect.left : 10;
        const expandedWidth =
          initialActiveRect.width > collapsedBtnSize
            ? initialActiveRect.width
            : Math.max(collapsedBtnSize, fullExpandedW - 20);
        const contractedLeft = expandedLeft + (collapsedBtnLeft - expandedLeft) * (1 - p);
        const contractedWidth = collapsedBtnSize + Math.max(0, expandedWidth - collapsedBtnSize) * p;
        const currentTop = initialActiveRect.top;
        const currentRect = {
          left: contractedLeft,
          top: currentTop,
          width: contractedWidth,
          height: initialActiveRect.height,
        };
        targetStretchyHighlight(
          navHighlightStateRef.current,
          currentRect,
          true,
          SPRING_PRESETS.trail
        );
        pill.style.transform = `translate3d(${contractedLeft.toFixed(2)}px, ${currentTop.toFixed(2)}px, 0)`;
        pill.style.width = `${contractedWidth.toFixed(2)}px`;
        pill.style.height = `${initialActiveRect.height.toFixed(2)}px`;
        pill.style.opacity = "1";
      } else if (pill) {
        hideStretchyHighlight(navHighlightStateRef.current, true);
        pill.style.opacity = "0";
      }
    };

    const finishWidthSpringSettle = () => {
      notifyMapResizeSettledNextFrame();
      if (railRafRef.current !== null) {
        window.cancelAnimationFrame(railRafRef.current);
        railRafRef.current = null;
      }
      if (railSettleTimerRef.current !== null) {
        window.clearTimeout(railSettleTimerRef.current);
        railSettleTimerRef.current = null;
      }
      if (!targetExpanded) {
        applyContinuousMorph(scaledCollapsedWidth);
        snapSpring(widthSpringRef.current, scaledCollapsedWidth);
        if (navRef.current) {
          navRef.current.style.width = `${scaledCollapsedWidth}px`;
        }
        resetHelpWrapStyles();
        try {
          flushSync(() => {
            setSpringWidthActive(false);
            setRenderExpanded(false);
          });
        } catch {
          setSpringWidthActive(false);
          setRenderExpanded(false);
        }
        return;
      }
      snapSpring(widthSpringRef.current, effectiveWidth);
      clearInlineRailMorph();
      if (navRef.current) {
        navRef.current.style.width = `${effectiveWidth}px`;
      }
      const pill = navHighlightRef.current;
      const activeBtn =
        activePrimaryNavIdx !== null ? navBtnRefs.current[activePrimaryNavIdx] : null;
      const navContainer = primaryNavRef.current;
      if (pill && activeBtn && navContainer) {
        const finalRect = measureRelativeLayoutRect(navContainer, activeBtn);
        targetStretchyHighlight(
          navHighlightStateRef.current,
          finalRect,
          true,
          SPRING_PRESETS.trail
        );
        pill.style.transform = `translate3d(${finalRect.left.toFixed(2)}px, ${finalRect.top.toFixed(2)}px, 0)`;
        pill.style.width = `${finalRect.width.toFixed(2)}px`;
        pill.style.height = `${finalRect.height.toFixed(2)}px`;
        pill.style.opacity = "1";
      } else if (pill) {
        hideStretchyHighlight(navHighlightStateRef.current, true);
        pill.style.opacity = "0";
      }
      try {
        flushSync(() => {
          setContentShown(true);
          setSpringWidthActive(false);
        });
      } catch {
        setContentShown(true);
        setSpringWidthActive(false);
      }
    };

    applyContinuousMorph(startW);
    setSpringWidthActive(true);
    let last = performance.now();

    const tick = (now: number) => {
      const dt = Math.min((now - last) / 1000, 1 / 30);
      last = now;

      stepSpringSubdivided(widthSpringRef.current, dt);
      const w = targetExpanded
        ? clamp(widthSpringRef.current.x, scaledCollapsedWidth, effectiveWidth)
        : Math.max(scaledCollapsedWidth, widthSpringRef.current.x);

      if (navRef.current) {
        navRef.current.style.width = `${w.toFixed(2)}px`;
      }
      applyContinuousMorph(w);

      const widthDone = settleIfClose(widthSpringRef.current, 0.35, 1.2);
      if (widthDone) {
        finishWidthSpringSettle();
        return;
      }
      railRafRef.current = window.requestAnimationFrame(tick);
    };

    railRafRef.current = window.requestAnimationFrame(tick);
    railSettleTimerRef.current = window.setTimeout(finishWidthSpringSettle, 320);
  }, [activePrimaryNavIdx, activeRoute, currentWidth, effectiveWidth, fontScale, isDragging, reducedMotion, scaledCollapsedWidth, snapAnimating, targetExpanded]);

  // 主导航栏共享弹性跟随高亮条（悬停与激活态平滑拉伸切换；收放宽度动画进行中由连续形变循环统一接管）
  useLayoutEffect(() => {
    const wasSpringWidthActive = prevSpringWidthActiveRef.current;
    prevSpringWidthActiveRef.current = springWidthActive;
    const justFinishedWidthSpring = wasSpringWidthActive && !springWidthActive;

    if (navHighlightSettleTimerRef.current !== null && typeof window !== "undefined") {
      window.clearTimeout(navHighlightSettleTimerRef.current);
      navHighlightSettleTimerRef.current = null;
    }

    const container = primaryNavRef.current;
    const pill = navHighlightRef.current;
    if (activeRoute === "settings" || !canAnimateSpringInBrowser(container) || !pill) {
      if (navHighlightRafRef.current !== null && typeof window !== "undefined") {
        window.cancelAnimationFrame(navHighlightRafRef.current);
        navHighlightRafRef.current = null;
      }
      hideStretchyHighlight(navHighlightStateRef.current, true);
      if (pill) {
        pill.style.opacity = "0";
      }
      setSpringNavReady(false);
      return;
    }
    setSpringNavReady(true);
    if (springWidthActive) {
      if (navHighlightRafRef.current !== null) {
        window.cancelAnimationFrame(navHighlightRafRef.current);
        navHighlightRafRef.current = null;
      }
      return;
    }

    if (!isExpandedView) {
      if (navHighlightRafRef.current !== null) {
        window.cancelAnimationFrame(navHighlightRafRef.current);
        navHighlightRafRef.current = null;
      }
      const targetIdx = hoveredNavIdx ?? activePrimaryNavIdx;
      const targetBtn = targetIdx !== null ? navBtnRefs.current[targetIdx] : null;
      if (targetBtn && container) {
        const rect = measureRelativeLayoutRect(container, targetBtn);
        targetStretchyHighlight(
          navHighlightStateRef.current,
          { left: rect.left, top: rect.top, width: rect.width, height: rect.height },
          true,
          SPRING_PRESETS.trail
        );
        const m = readStretchyHighlightMetrics(navHighlightStateRef.current);
        pill.style.transform = `translate3d(${m.left.toFixed(2)}px, ${m.top.toFixed(2)}px, 0)`;
        pill.style.width = `${m.width.toFixed(2)}px`;
        pill.style.height = `${m.height.toFixed(2)}px`;
        pill.style.opacity = `${m.opacity.toFixed(3)}`;
      } else {
        hideStretchyHighlight(navHighlightStateRef.current, true);
        pill.style.opacity = "0";
      }
      return;
    }

    const targetIdx = hoveredNavIdx ?? activePrimaryNavIdx;
    const targetBtn = targetIdx !== null ? navBtnRefs.current[targetIdx] : null;
    if (justFinishedWidthSpring && hoveredNavIdx === null) {
      if (navHighlightRafRef.current !== null) {
        window.cancelAnimationFrame(navHighlightRafRef.current);
        navHighlightRafRef.current = null;
      }
      if (targetBtn && container) {
        const rect = measureRelativeLayoutRect(container, targetBtn);
        targetStretchyHighlight(navHighlightStateRef.current, rect, true, SPRING_PRESETS.trail);
        const m = readStretchyHighlightMetrics(navHighlightStateRef.current);
        pill.style.transform = `translate3d(${m.left.toFixed(2)}px, ${m.top.toFixed(2)}px, 0)`;
        pill.style.width = `${m.width.toFixed(2)}px`;
        pill.style.height = `${m.height.toFixed(2)}px`;
        pill.style.opacity = `${m.opacity.toFixed(3)}`;
      } else {
        hideStretchyHighlight(navHighlightStateRef.current, true);
        pill.style.opacity = "0";
      }
      return;
    }
    if (targetBtn) {
      const rect = measureRelativeLayoutRect(container!, targetBtn);
      targetStretchyHighlight(navHighlightStateRef.current, rect, false, SPRING_PRESETS.trail);
      const m0 = readStretchyHighlightMetrics(navHighlightStateRef.current);
      pill.style.transform = `translate3d(${m0.left.toFixed(2)}px, ${m0.top.toFixed(2)}px, 0)`;
      pill.style.width = `${m0.width.toFixed(2)}px`;
      pill.style.height = `${m0.height.toFixed(2)}px`;
      pill.style.opacity = `${Math.max(m0.opacity, 0.01).toFixed(3)}`;
    } else {
      hideStretchyHighlight(navHighlightStateRef.current, false);
      const currentOp = parseFloat(pill.style.opacity || "0");
      if (currentOp > 0.99) {
        pill.style.opacity = "0.995";
      } else if (currentOp <= 0.02) {
        pill.style.opacity = "0";
      }
    }

    if (navHighlightRafRef.current !== null) {
      window.cancelAnimationFrame(navHighlightRafRef.current);
      navHighlightRafRef.current = null;
    }

    const applyHighlightMetrics = (m: ReturnType<typeof readStretchyHighlightMetrics>) => {
      if (!navHighlightRef.current) return;
      navHighlightRef.current.style.transform = `translate3d(${m.left.toFixed(2)}px, ${m.top.toFixed(2)}px, 0)`;
      navHighlightRef.current.style.width = `${m.width.toFixed(2)}px`;
      navHighlightRef.current.style.height = `${m.height.toFixed(2)}px`;
      navHighlightRef.current.style.opacity = `${m.opacity <= 0.008 ? "0" : m.opacity.toFixed(3)}`;
    };

    const settleNavHighlight = () => {
      if (navHighlightSettleTimerRef.current !== null) {
        window.clearTimeout(navHighlightSettleTimerRef.current);
        navHighlightSettleTimerRef.current = null;
      }
      if (navHighlightRafRef.current !== null) {
        window.cancelAnimationFrame(navHighlightRafRef.current);
        navHighlightRafRef.current = null;
      }
      stepStretchyHighlight(navHighlightStateRef.current, 1, true);
      applyHighlightMetrics(readStretchyHighlightMetrics(navHighlightStateRef.current));
    };

    let last = performance.now();
    const tickPill = (now: number) => {
      const dt = Math.min((now - last) / 1000, 1 / 30);
      last = now;
      const done = stepStretchyHighlight(navHighlightStateRef.current, dt, false);
      applyHighlightMetrics(readStretchyHighlightMetrics(navHighlightStateRef.current));
      if (!done) {
        navHighlightRafRef.current = window.requestAnimationFrame(tickPill);
      } else {
        navHighlightRafRef.current = null;
        if (navHighlightSettleTimerRef.current !== null) {
          window.clearTimeout(navHighlightSettleTimerRef.current);
          navHighlightSettleTimerRef.current = null;
        }
      }
    };
    navHighlightRafRef.current = window.requestAnimationFrame(tickPill);
    // WKWebView 后台/节流导致 rAF 停顿时的确定性落定兜底，确保移出后阴影必归 0
    navHighlightSettleTimerRef.current = window.setTimeout(settleNavHighlight, 220);
  }, [activePrimaryNavIdx, activeRoute, fontScale, hoveredNavIdx, isExpandedView, scaledCollapsedWidth, sheetWidth, springWidthActive]);

  // 设置侧边栏共享弹性跟随高亮条（与主侧边栏 UX 统一）
  useEffect(() => {
    if (hoveredSettingsKey === null || typeof window === "undefined") return;
    const clearHover = () => setHoveredSettingsKey(null);
    const onPointerMove = (ev: PointerEvent) => {
      const container = settingsNavRef.current;
      if (!container) {
        setHoveredSettingsKey(null);
        return;
      }
      const rect = container.getBoundingClientRect();
      if (rect.width <= 0 || rect.height <= 0) return;
      if (
        ev.clientX < rect.left + 1 ||
        ev.clientX > rect.right - 1 ||
        ev.clientY < rect.top + 1 ||
        ev.clientY > rect.bottom - 1
      ) {
        setHoveredSettingsKey(null);
      }
    };
    window.addEventListener("pointermove", onPointerMove, { passive: true });
    window.addEventListener("blur", clearHover);
    return () => {
      window.removeEventListener("pointermove", onPointerMove);
      window.removeEventListener("blur", clearHover);
    };
  }, [hoveredSettingsKey]);

  const normalizedSettingsKey =
    resolvedSettingsCategory === "performance_usage" ||
    resolvedSettingsCategory === "work_steps"
      ? "appearance"
      : resolvedSettingsCategory;

  const prevSettingsExpandedRef = useRef<boolean>(targetExpanded);
  useLayoutEffect(() => {
    const settingsExpandedChanged = prevSettingsExpandedRef.current !== targetExpanded;
    prevSettingsExpandedRef.current = targetExpanded;
    if (settingsHighlightSettleTimerRef.current !== null && typeof window !== "undefined") {
      window.clearTimeout(settingsHighlightSettleTimerRef.current);
      settingsHighlightSettleTimerRef.current = null;
    }

    const container = settingsNavRef.current;
    const pill = settingsHighlightRef.current;
    if (
      activeRoute !== "settings" ||
      reducedMotion ||
      !canAnimateSpringInBrowser(container) ||
      !pill
    ) {
      if (settingsHighlightRafRef.current !== null && typeof window !== "undefined") {
        window.cancelAnimationFrame(settingsHighlightRafRef.current);
        settingsHighlightRafRef.current = null;
      }
      hideStretchyHighlight(settingsHighlightStateRef.current, true);
      if (pill) {
        pill.style.opacity = "0";
      }
      setSpringSettingsReady(false);
      return;
    }
    setSpringSettingsReady(true);

    const targetKey =
      hoveredSettingsKey && hoveredSettingsKey !== normalizedSettingsKey
        ? hoveredSettingsKey
        : null;
    const targetBtn = targetKey ? settingsBtnRefs.current[targetKey] : null;
    if (targetBtn && container) {
      const rect = measureRelativeLayoutRect(container, targetBtn);
      targetStretchyHighlight(
        settingsHighlightStateRef.current,
        rect,
        settingsExpandedChanged,
        SPRING_PRESETS.trail
      );
      const m0 = readStretchyHighlightMetrics(settingsHighlightStateRef.current);
      pill.style.transform = `translate3d(${m0.left.toFixed(2)}px, ${m0.top.toFixed(2)}px, 0)`;
      pill.style.width = `${m0.width.toFixed(2)}px`;
      pill.style.height = `${m0.height.toFixed(2)}px`;
      pill.style.opacity = `${Math.max(m0.opacity, 0.01).toFixed(3)}`;
    } else {
      hideStretchyHighlight(settingsHighlightStateRef.current, settingsExpandedChanged);
    }

    if (settingsHighlightRafRef.current !== null) {
      window.cancelAnimationFrame(settingsHighlightRafRef.current);
      settingsHighlightRafRef.current = null;
    }

    const applySettingsMetrics = (m: ReturnType<typeof readStretchyHighlightMetrics>) => {
      if (!settingsHighlightRef.current) return;
      settingsHighlightRef.current.style.transform = `translate3d(${m.left.toFixed(2)}px, ${m.top.toFixed(2)}px, 0)`;
      settingsHighlightRef.current.style.width = `${m.width.toFixed(2)}px`;
      settingsHighlightRef.current.style.height = `${m.height.toFixed(2)}px`;
      settingsHighlightRef.current.style.opacity = `${m.opacity <= 0.008 ? "0" : m.opacity.toFixed(3)}`;
    };

    const settleSettingsHighlight = () => {
      if (settingsHighlightSettleTimerRef.current !== null) {
        window.clearTimeout(settingsHighlightSettleTimerRef.current);
        settingsHighlightSettleTimerRef.current = null;
      }
      if (settingsHighlightRafRef.current !== null) {
        window.cancelAnimationFrame(settingsHighlightRafRef.current);
        settingsHighlightRafRef.current = null;
      }
      stepStretchyHighlight(settingsHighlightStateRef.current, 1, true);
      applySettingsMetrics(readStretchyHighlightMetrics(settingsHighlightStateRef.current));
    };

    let last = performance.now();
    const tickPill = (now: number) => {
      const dt = Math.min((now - last) / 1000, 1 / 30);
      last = now;
      const done = stepStretchyHighlight(settingsHighlightStateRef.current, dt, false);
      applySettingsMetrics(readStretchyHighlightMetrics(settingsHighlightStateRef.current));
      if (!done) {
        settingsHighlightRafRef.current = window.requestAnimationFrame(tickPill);
      } else {
        settingsHighlightRafRef.current = null;
        if (settingsHighlightSettleTimerRef.current !== null) {
          window.clearTimeout(settingsHighlightSettleTimerRef.current);
          settingsHighlightSettleTimerRef.current = null;
        }
      }
    };
    settingsHighlightRafRef.current = window.requestAnimationFrame(tickPill);
    settingsHighlightSettleTimerRef.current = window.setTimeout(settleSettingsHighlight, 220);
  }, [activeRoute, fontScale, hoveredSettingsKey, normalizedSettingsKey, reducedMotion, scaledCollapsedWidth, sheetWidth, targetExpanded]);

  const navMotionClass = cn(
    widthAnimating
      ? "transition-[width] duration-[300ms] ease-[cubic-bezier(0.22,1,0.36,1)]"
      : "transition-none",
    !springBrowserMode && [
      "[&_[data-rail-fade]]:transition-[opacity,transform] [&_[data-rail-fade]]:duration-[180ms] [&_[data-rail-fade]]:ease-[cubic-bezier(0.22,1,0.36,1)]",
      "motion-reduce:[&_[data-rail-fade]]:transition-none",
      contentVisible
        ? "[&_[data-rail-fade]]:opacity-100 [&_[data-rail-fade]]:translate-x-0"
        : "[&_[data-rail-fade]]:opacity-0 [&_[data-rail-fade]]:-translate-x-1.5 [&_[data-rail-fade]]:pointer-events-none",
    ]
  );

  const renderDragHandle = () => (
    <div
      role="separator"
      aria-orientation="vertical"
      aria-label={t("shell.nav.resizeSidebar")}
      tabIndex={0}
      onPointerDown={handlePointerDown}
      onKeyDown={handleKeyDown}
      onDoubleClick={handleResetWidth}
      className="group absolute right-0 top-0 bottom-0 z-40 flex w-2 cursor-col-resize items-center justify-center select-none outline-none"
    >
      <div
        className={cn(
          "h-full w-px transition-colors duration-150",
          isDragging
            ? "w-0.5 bg-[#2563eb]"
            : "bg-transparent group-hover:bg-[#d4d4d8] dark:group-hover:bg-[#3f3f46]"
        )}
      />
      <div
        aria-hidden="true"
        className={cn(
          "pointer-events-none absolute h-7 w-1 rounded-full transition-all duration-150",
          isDragging
            ? "scale-y-110 bg-[#2563eb] opacity-100"
            : "bg-[#a1a1aa]/70 opacity-0 group-hover:opacity-100 dark:bg-[#52525b]"
        )}
      />
    </div>
  );

  const navStyleWidth =
    springBrowserMode && !isDragging && !snapAnimating && !reducedMotion
      ? clamp(
          widthSpringRef.current.x,
          scaledCollapsedWidth,
          Math.max(MAX_SIDEBAR_WIDTH, scaledExpandedWidth)
        )
      : effectiveWidth;

  return (
    <nav
      ref={navRef}
      data-sidebar-state={targetExpanded ? "expanded" : "collapsed"}
      data-spring-rail="true"
      aria-label={t("shell.nav.main")}
      onMouseLeave={() => setHoveredNavIdx(null)}
      onTransitionEnd={(event) => {
        if (event.propertyName === "width") notifyMapResizeSettled();
      }}
      onPointerLeave={() => setHoveredNavIdx(null)}
      style={{ width: `${navStyleWidth}px` }}
      className={cn(
        "sp-quiet-sidebar relative z-40 flex h-full shrink-0 flex-col bg-transparent dark:bg-transparent",
        inboxOpen || helpOpen || accountMenuOpen ? "overflow-visible" : "overflow-hidden",
        navMotionClass
      )}
    >
      {renderDragHandle()}
      {activeRoute === "settings" ? (
        <div
          style={{
            width: targetExpanded ? `${sheetWidth}px` : `${scaledCollapsedWidth}px`,
            minWidth: targetExpanded ? `${sheetWidth}px` : `${scaledCollapsedWidth}px`,
          }}
          className={cn(
            "flex h-full shrink-0 flex-col pt-2 pb-2",
            targetExpanded ? "px-2.5" : "items-center px-0"
          )}
        >
          <div className={cn("flex w-full items-center pb-2", targetExpanded ? "gap-1" : "justify-center")}>
            <button
              type="button"
              onClick={handleCloseSettings}
              aria-label={t("shell.nav.backToWorkspace")}
              title={t("shell.nav.backToWorkspace")}
              className={cn(
                "relative z-10 flex sp-rail-row items-center text-[13px] font-medium text-sp-text transition-colors hover:bg-sp-hover cursor-pointer overflow-hidden whitespace-nowrap",
                targetExpanded
                  ? "flex-1 gap-2.5 rounded-[9px] px-[8.5px]"
                  : "sp-rail-icon-btn justify-center rounded-[8px] px-0"
              )}
            >
              <ArrowLeft className="sp-rail-icon h-[15px] w-[15px] shrink-0 stroke-[1.6]" />
              {targetExpanded && <span className="truncate">{t("shell.nav.back")}</span>}
            </button>
          </div>

          <div
            key="settings-nav"
            ref={settingsNavRef}
            onMouseLeave={() => setHoveredSettingsKey(null)}
            onPointerLeave={() => setHoveredSettingsKey(null)}
            className={cn(
              "relative flex flex-1 min-h-0 flex-col overflow-y-auto",
              targetExpanded ? "w-full gap-3 pr-0.5" : "w-full items-center gap-0.5 px-0"
            )}
            data-testid="rail-settings-grouped-nav"
          >
            <div
              key="settings-spring-highlight"
              ref={settingsHighlightRef}
              data-testid="rail-settings-spring-highlight"
              aria-hidden="true"
              className={cn(
                "pointer-events-none absolute top-0 left-0 eo-settings-nav-hover-pill opacity-0",
                targetExpanded ? "rounded-[9px]" : "rounded-[8px]"
              )}
            />
            {SETTINGS_GROUPS.map((group) => (
              <div
                key={group.key}
                data-settings-group={group.key}
                className={cn(
                  "relative z-10 flex flex-col gap-0.5",
                  !targetExpanded && "w-full items-center"
                )}
              >
                {targetExpanded && (
                  <div className="px-[8.5px] py-1 text-xs font-semibold text-sp-text-muted">
                    {t(group.labelKey)}
                  </div>
                )}
                {group.items.map((item) => {
                  const isActive = normalizedSettingsKey === item.key;
                  const Icon = item.icon;
                  const label = getSettingsCategoryLabel(item);
                  return (
                    <button
                      key={item.key}
                      ref={(el) => {
                        settingsBtnRefs.current[item.key] = el;
                      }}
                      type="button"
                      onMouseEnter={() => setHoveredSettingsKey(item.key)}
                      onMouseLeave={(e) => {
                        const next = e.relatedTarget;
                        if (!(next instanceof Node) || !settingsNavRef.current?.contains(next)) {
                          setHoveredSettingsKey(null);
                        }
                      }}
                      onClick={() => {
                        rememberSettingsCategory(item.key);
                        onSettingsCategoryChange?.(item.key);
                      }}
                      aria-label={label}
                      title={label}
                      aria-current={isActive ? "page" : undefined}
                      data-active={isActive ? "true" : "false"}
                      className={cn(
                        "relative z-10 flex sp-rail-row items-center text-[13px] transition-colors cursor-pointer outline-none overflow-hidden whitespace-nowrap",
                        targetExpanded
                          ? "w-full gap-2.5 rounded-[9px] px-[8.5px]"
                          : "mx-auto sp-rail-icon-btn justify-center rounded-[8px] px-0",
                        isActive
                          ? "eo-settings-nav-item font-semibold text-sp-text"
                          : cn(
                              "font-normal text-sp-text-secondary hover:text-sp-text",
                              !springSettingsReady && "eo-settings-nav-item"
                            )
                      )}
                    >
                      <Icon className="sp-rail-icon h-[15px] w-[15px] shrink-0 stroke-[1.6]" />
                      {targetExpanded && <span className="truncate whitespace-nowrap">{label}</span>}
                    </button>
                  );
                })}
              </div>
            ))}
          </div>
        </div>
      ) : (
        <div
          ref={expandedSheetRef}
          style={{
            width: isExpandedView ? `${sheetWidth}px` : `${scaledCollapsedWidth}px`,
            minWidth: isExpandedView ? `${sheetWidth}px` : `${scaledCollapsedWidth}px`,
          }}
          className="flex h-full shrink-0 flex-col"
        >
          {/* 1. Scaled Header Slot: keeps Search/Inbox accessible in both expanded & collapsed modes without clipping under font scaling */}
          <div
            ref={headerBlockRef}
            data-rail-spring-row=""
            style={{ height: fontScale === 1 && !isExpandedView ? undefined : `${Math.round(60 * fontScale)}px` }}
            className={cn(
              "flex shrink-0 items-center",
              isExpandedView ? "justify-between px-3.5" : "h-[60px] justify-center px-0"
            )}
          >
            {isExpandedView && (
              <div data-rail-fade="" className="flex min-w-0 flex-col">
                <span className="truncate text-[13px] font-semibold leading-[1.2] text-[#18181b] dark:text-[#f4f4f5]">
                  EOStage
                </span>
                <span className="truncate text-xs leading-[1.2] text-[#71717a] dark:text-[#a1a1aa]">
                  {t("shell.nav.workspaceSubtitle")}
                </span>
              </div>
            )}

            {/* Search & Inbox Icon Buttons: side-by-side when expanded, stacked vertically inside fixed slot when collapsed */}
            <div
              ref={inboxRef}
              className={cn(
                "relative flex items-center",
                isExpandedView ? "flex-row gap-0.5" : "flex-col justify-center gap-0.5"
              )}
            >
              <button
                type="button"
                data-testid="rail-open-command-palette-btn"
                onClick={() => onOpenCommandPalette?.()}
                title={t("shell.nav.commandPaletteTitle")}
                aria-label={t("shell.nav.commandPaletteAria")}
                className="flex sp-rail-header-icon-btn items-center justify-center rounded-[8px] text-sp-text/90 transition-colors hover:bg-sp-hover hover:text-sp-text cursor-pointer"
              >
                <Search className="sp-rail-icon h-[15px] w-[15px] stroke-[1.75]" />
              </button>

              <button
                type="button"
                data-testid="rail-open-inbox-btn"
                onClick={() => setInboxOpen((prev) => !prev)}
                aria-haspopup="true"
                aria-expanded={inboxOpen}
                title={t("shell.titlebar.notifications")}
                aria-label={t("shell.titlebar.notifications")}
                className={cn(
                  "relative flex sp-rail-header-icon-btn items-center justify-center rounded-[8px] text-sp-text/90 transition-colors hover:bg-sp-hover hover:text-sp-text cursor-pointer",
                  inboxOpen && "bg-sp-selected text-sp-text"
                )}
              >
                <Inbox className="sp-rail-icon h-[15px] w-[15px] stroke-[1.75]" />
                {(unreadCount > 0 || hasUnreadChangelog) && (
                  <span className="absolute top-1 right-1 h-1.5 w-1.5 rounded-full bg-[#2563eb]" />
                )}
              </button>
            </div>
          </div>

          {/* 2. Primary Navigation Menu: Single persistent icon column across expanded, collapsing, and collapsed states */}
          <div
            key="primary-nav"
            ref={primaryNavRef}
            data-hovered-nav={hoveredNavIdx !== null ? String(hoveredNavIdx) : ""}
            onMouseLeave={() => setHoveredNavIdx(null)}
            onPointerLeave={() => setHoveredNavIdx(null)}
            className={cn(
              "relative flex flex-col gap-0.5",
              isExpandedView ? "px-2.5 py-1" : "px-2 py-1"
            )}
          >
            <div
              key="rail-spring-highlight"
              ref={navHighlightRef}
              data-testid="rail-spring-highlight"
              aria-hidden="true"
              className="pointer-events-none absolute top-0 left-0 rounded-[9px] bg-sp-selected opacity-0"
            />

            {/* + 新建会话 */}
            <div data-rail-spring-row="">
              <button
                ref={(el) => {
                  navBtnRefs.current[PRIMARY_RAIL_NAV_INDEX.newChat] = el;
                }}
                type="button"
                onMouseEnter={() => setHoveredNavIdx(PRIMARY_RAIL_NAV_INDEX.newChat)}
                onMouseLeave={(e) => {
                  const next = e.relatedTarget;
                  if (
                    !(next instanceof Node) ||
                    !primaryNavRef.current?.contains(next)
                  ) {
                    setHoveredNavIdx(null);
                  }
                }}
                onClick={() => (onNewChat ? onNewChat() : onNavigate("agent"))}
                aria-label={t("shell.titlebar.newChat")}
                title={t("shell.titlebar.newChat")}
                className={cn(
                  "relative z-10 flex sp-rail-row items-center text-[13px] transition-colors cursor-pointer outline-none overflow-hidden",
                  isExpandedView ? "w-full gap-2.5 rounded-[9px] px-[8.5px]" : "mx-auto sp-rail-icon-btn justify-center rounded-[8px] px-0",
                  "text-sp-text/90 hover:text-sp-text",
                  !springNavReady && "hover:bg-sp-hover"
                )}
              >
                <Plus className="sp-rail-icon h-[15px] w-[15px] shrink-0 stroke-[1.75]" />
                {isExpandedView && (
                  <span data-rail-fade="" className="truncate">
                    {t("shell.titlebar.newChat")}
                  </span>
                )}
              </button>
            </div>

            {navItems.map((item) => {
              const isWorkbench = item.route === "workbench";
              const isDownloads = item.route === "downloads";
              const isInsar = item.route === "insar";
              const isActive = !dataCatalogOpen && activeRoute === item.route;
              const Icon = item.icon;
              const navIdx = isWorkbench
                ? PRIMARY_RAIL_NAV_INDEX.workbench
                : isDownloads
                  ? PRIMARY_RAIL_NAV_INDEX.downloads
                  : isInsar
                    ? PRIMARY_RAIL_NAV_INDEX.insar
                    : PRIMARY_RAIL_NAV_INDEX.plugins;
              const expandedText = t(item.labelKey);
              const betaLabel = t("panels.hyp3.betaBadge");
              const navAccessibleLabel = isInsar
                ? `${expandedText} (${betaLabel})`
                : expandedText;
              return (
                <React.Fragment key={item.route}>
                  <div data-rail-spring-row="">
                    <button
                      ref={(el) => {
                        navBtnRefs.current[navIdx] = el;
                      }}
                      type="button"
                      data-testid={`rail-nav-${item.route}`}
                      onMouseEnter={() => setHoveredNavIdx(navIdx)}
                      onMouseLeave={(e) => {
                        const next = e.relatedTarget;
                        if (
                          !(next instanceof Node) ||
                          !primaryNavRef.current?.contains(next)
                        ) {
                          setHoveredNavIdx(null);
                        }
                      }}
                      onClick={() => {
                        if (isDownloads && onOpenDownloads) onOpenDownloads();
                        onNavigate(item.route);
                      }}
                      aria-label={isExpandedView ? expandedText : navAccessibleLabel}
                      title={isExpandedView ? expandedText : navAccessibleLabel}
                      aria-current={isActive ? "page" : undefined}
                      className={cn(
                        "relative z-10 flex sp-rail-row items-center text-[13px] transition-colors cursor-pointer outline-none overflow-hidden",
                        isExpandedView
                          ? cn(
                              "w-full rounded-[9px] px-[8.5px]",
                              isDownloads ? "justify-between gap-2" : "gap-2.5"
                            )
                          : "mx-auto sp-rail-icon-btn justify-center rounded-[8px] px-0",
                        isActive
                          ? cn(
                              "font-medium text-sp-text",
                              !springNavReady && "bg-sp-selected"
                            )
                          : cn(
                              "text-sp-text/90 hover:text-sp-text",
                              !springNavReady && "hover:bg-sp-hover"
                            )
                      )}
                    >
                      {isDownloads ? (
                        <>
                          <span className="flex items-center gap-2.5 truncate">
                            <Icon className="sp-rail-icon h-[15px] w-[15px] shrink-0 stroke-[1.6]" />
                            {isExpandedView && (
                              <span data-rail-fade="" className="truncate">
                                {expandedText}
                              </span>
                            )}
                          </span>
                          {!isExpandedView && downloadsAlert && (
                            <span
                              className="absolute top-1 right-1 h-1.5 w-1.5 rounded-full bg-[#2563eb]"
                              aria-hidden="true"
                            />
                          )}
                          {isExpandedView && downloadsAlert && (
                            <span
                              data-rail-fade=""
                              className="h-2 w-2 shrink-0 rounded-full bg-[#2563eb]"
                              aria-hidden="true"
                            />
                          )}
                        </>
                      ) : (
                        <>
                          <Icon className="sp-rail-icon h-[15px] w-[15px] shrink-0 stroke-[1.6]" />
                          {!isExpandedView && isInsar && (
                            <span
                              data-testid="rail-nav-insar-beta-dot"
                              className="absolute top-1 right-1 h-1.5 w-1.5 rounded-full bg-sp-accent"
                              aria-hidden="true"
                            />
                          )}
                          {isExpandedView && (
                            <span data-rail-fade="" className="flex min-w-0 items-center gap-1.5">
                              <span className="truncate">{expandedText}</span>
                              {isInsar && (
                                <span
                                  data-rail-fade=""
                                  data-testid="rail-nav-insar-beta-badge"
                                  className="shrink-0 rounded-sp-sm border border-sp-accent/30 bg-sp-accent/10 px-1 py-px text-xs font-semibold leading-none text-sp-accent"
                                >
                                  {betaLabel}
                                </span>
                              )}
                            </span>
                          )}
                        </>
                      )}
                    </button>
                  </div>

                  {/* Data catalogue and all-conversations rows render right after the
                      InSAR entry so DOM order matches PRIMARY_RAIL_NAV_INDEX (3 -> 4 -> 5). */}
                  {isInsar && (
                    <>
                      <div data-rail-spring-row="">
                        <button
                          ref={(el) => {
                            navBtnRefs.current[PRIMARY_RAIL_NAV_INDEX.dataCatalog] = el;
                          }}
                          type="button"
                          data-testid="rail-nav-data-catalog"
                          onMouseEnter={() => setHoveredNavIdx(PRIMARY_RAIL_NAV_INDEX.dataCatalog)}
                          onMouseLeave={(e) => {
                            const next = e.relatedTarget;
                            if (
                              !(next instanceof Node) ||
                              !primaryNavRef.current?.contains(next)
                            ) {
                              setHoveredNavIdx(null);
                            }
                          }}
                          onClick={() => {
                            if (onOpenDataCatalog) {
                              onOpenDataCatalog();
                            } else {
                              onNavigate("workbench");
                            }
                          }}
                          aria-label={t("shell.titlebar.dataCatalog")}
                          title={
                            activeDataSourceLabel
                              ? `${t("shell.titlebar.dataCatalog")}（${activeDataSourceLabel}）`
                              : t("shell.titlebar.dataCatalog")
                          }
                          aria-expanded={dataCatalogOpen}
                          className={cn(
                            "relative z-10 flex sp-rail-row items-center text-[13px] transition-colors cursor-pointer outline-none overflow-hidden",
                            isExpandedView
                              ? "w-full justify-between gap-2 rounded-[9px] px-[8.5px]"
                              : "mx-auto sp-rail-icon-btn justify-center rounded-[8px] px-0",
                            dataCatalogOpen
                              ? cn(
                                  "font-medium text-sp-text",
                                  !springNavReady && "bg-sp-selected"
                                )
                              : cn(
                                  "text-sp-text/90 hover:text-sp-text",
                                  !springNavReady && "hover:bg-sp-hover"
                                )
                          )}
                        >
                          <span className="flex shrink-0 items-center gap-2.5">
                            <Database className="sp-rail-icon h-[15px] w-[15px] shrink-0 stroke-[1.6]" />
                            {isExpandedView && (
                              <span data-rail-fade="" className="shrink-0 whitespace-nowrap">
                                {t("shell.titlebar.dataCatalog")}
                              </span>
                            )}
                          </span>
                          {isExpandedView && activeDataSourceLabel && (
                            <span
                              data-rail-fade=""
                              className="max-w-[84px] truncate rounded-[6px] bg-black/[0.055] px-1.5 py-0.5 text-xs text-[#52525b] dark:bg-white/[0.07] dark:text-[#a1a1aa]"
                            >
                              {activeDataSourceLabel}
                            </span>
                          )}
                        </button>
                      </div>

                      <div data-rail-spring-row="">
                        <button
                          ref={(el) => {
                            navBtnRefs.current[PRIMARY_RAIL_NAV_INDEX.allChats] = el;
                          }}
                          type="button"
                          onMouseEnter={() => setHoveredNavIdx(PRIMARY_RAIL_NAV_INDEX.allChats)}
                          onMouseLeave={(e) => {
                            const next = e.relatedTarget;
                            if (
                              !(next instanceof Node) ||
                              !primaryNavRef.current?.contains(next)
                            ) {
                              setHoveredNavIdx(null);
                            }
                          }}
                          onClick={() => onNavigate("history")}
                          aria-label={t("shell.nav.allChats")}
                          title={t("shell.nav.allChats")}
                          aria-current={!dataCatalogOpen && activeRoute === "history" ? "page" : undefined}
                          className={cn(
                            "relative z-10 flex sp-rail-row items-center text-[13px] transition-colors cursor-pointer outline-none overflow-hidden",
                            isExpandedView
                              ? "w-full gap-2.5 rounded-[9px] px-[8.5px]"
                              : "mx-auto sp-rail-icon-btn justify-center rounded-[8px] px-0",
                            !dataCatalogOpen && activeRoute === "history"
                              ? cn(
                                  "font-medium text-sp-text",
                                  !springNavReady && "bg-sp-selected"
                                )
                              : cn(
                                  "text-sp-text/90 hover:text-sp-text",
                                  !springNavReady && "hover:bg-sp-hover"
                                )
                          )}
                        >
                          <History className="sp-rail-icon h-[15px] w-[15px] shrink-0 stroke-[1.6]" />
                          {isExpandedView && (
                            <span data-rail-fade="" className="truncate">
                              {t("shell.nav.allChats")}
                            </span>
                          )}
                        </button>
                      </div>
                    </>
                  )}
                </React.Fragment>
              );
            })}
          </div>

          {/* 3. Sessions Group (`SidebarSessionTree`) */}
          {isExpandedView ? (
            <div data-rail-fade="" className="flex min-h-0 flex-1 flex-col">
              {onOpenSession ? (
                <SidebarSessionTree
                  activeRoute={activeRoute}
                  activeSessionId={activeSessionId}
                  onOpenSession={onOpenSession}
                  onNavigate={onNavigate}
                  refreshKey={sessionsRefreshKey}
                  fixtureSessions={
                    typeof window !== "undefined" &&
                    (window.location.search.includes("fixture=1") ||
                      window.location.hash.includes("fixture"))
                      ? historyFixtureSessionsFactory
                      : null
                  }
                  onNewChat={onNewChat}
                  activeSessionRunStatus={activeSessionRunStatus}
                  sessionRunStatuses={sessionRunStatuses}
                />
              ) : (
                <div className="flex-1" />
              )}
            </div>
          ) : (
            <div className="flex-1" />
          )}

          {/* 4. Bottom Account Card + Footer Help/Settings */}
          <div
            ref={accountRef}
            className={cn(
              "relative mt-auto border-t border-black/[0.06] pt-2 dark:border-white/[0.08]",
              isExpandedView ? "px-[11px]" : "px-0 flex flex-col items-center"
            )}
          >
            <button
              type="button"
              data-testid="rail-account-btn"
              onClick={() => {
                if (!accountStatus?.logged_in) {
                  setAccountMenuOpen(false);
                  onOpenLogin?.();
                  return;
                }
                setAccountMenuOpen((prev) => !prev);
              }}
              aria-label={
                accountStatus?.logged_in
                  ? t("shell.accountRail.accountWithEmailAria", { email: accountStatus.email ?? "" })
                  : t("shell.accountRail.signInAccountAria")
              }
              title={
                accountStatus?.logged_in
                  ? `${accountStatus.email ?? t("shell.accountRail.accountLabel")} · ${accountStatus.total_credits.toLocaleString()} Credits`
                  : t("shell.accountRail.signInAccountAria")
              }
              className={cn(
                "flex items-center rounded-[8px] text-left transition-colors cursor-pointer outline-none",
                isExpandedView
                  ? "w-full gap-2 px-2 py-1.5 text-[#3f3f46] hover:bg-black/[0.048] hover:text-[#18181b] dark:text-[#d4d4d8] dark:hover:bg-white/[0.06] dark:hover:text-white"
                  : "mx-auto sp-rail-icon-btn justify-center text-[#71717a] hover:bg-black/[0.06] hover:text-[#18181b] dark:text-[#a1a1aa] dark:hover:bg-white/[0.07] dark:hover:text-white",
                accountMenuOpen && "bg-black/[0.072] dark:bg-white/[0.09]"
              )}
            >
              <User className="sp-rail-icon h-[15px] w-[15px] shrink-0 stroke-[1.6] text-[#52525b] dark:text-[#a1a1aa]" />
              {isExpandedView && (
                <div data-rail-fade="" className="flex min-w-0 flex-1 flex-col">
                  <span className="truncate text-[12.5px] font-medium leading-[1.25] text-[#18181b] dark:text-[#f4f4f5]">
                    {accountStatus?.logged_in ? accountStatus.email || t("shell.accountRail.accountLabel") : t("shell.accountRail.signInShort")}
                  </span>
                  <span className="truncate text-xs tabular-nums leading-[1.2] text-[#71717a] dark:text-[#a1a1aa]">
                    {accountStatus?.logged_in
                      ? `${accountStatus.total_credits.toLocaleString()} Credits`
                      : t("shell.accountRail.signInSubtitle")}
                  </span>
                </div>
              )}
            </button>

            <IntentionalMenuSurface
              open={Boolean(accountMenuOpen && accountStatus?.logged_in)}
              data-testid="rail-account-popover"
              className={cn(
                "origin-bottom-left absolute z-50 w-60 rounded-sp-modal bg-sp-elevated p-2 shadow-overlay ring-1 ring-black/[0.06] dark:ring-white/[0.08]",
                isExpandedView ? "bottom-full left-2.5 mb-1.5" : "bottom-1 left-full ml-2"
              )}
            >
              {accountStatus?.logged_in && (
                <>
                  <div data-spring-item="" className="px-2 py-1.5 border-b border-sp-divider">
                    <div className="truncate text-[12.5px] font-semibold text-sp-text">
                      {accountStatus.email}
                    </div>
                    <div className="mt-1 flex items-center justify-between gap-2 text-xs text-sp-text-muted">
                      <span className="tabular-nums">
                        {t("shell.accountRail.availableCredits", { credits: accountStatus.total_credits.toLocaleString() })}
                      </span>
                      <button
                        type="button"
                        data-testid="rail-account-refresh-btn"
                        onClick={() => onRefreshAccount?.()}
                        aria-label={t("shell.accountRail.refreshCreditsAria")}
                        title={t("shell.accountRail.refreshBalanceTitle")}
                        className="flex h-6 w-6 items-center justify-center rounded text-sp-text-muted hover:bg-sp-hover hover:text-sp-text cursor-pointer"
                      >
                        <RefreshCw className="h-3 w-3" />
                      </button>
                    </div>
                  </div>
                  <div data-spring-item="" className="py-1 space-y-0.5 text-[12.5px]">
                    <button
                      type="button"
                      data-testid="rail-account-billing-btn"
                      onClick={() => {
                        setAccountMenuOpen(false);
                        onOpenBilling?.("balance");
                      }}
                      className="flex h-8 w-full items-center rounded-[6px] px-2 text-left text-sp-text hover:bg-sp-hover cursor-pointer"
                    >
                      {t("shell.accountRail.billingMenu")}
                    </button>
                    <button
                      type="button"
                      data-testid="rail-account-usage-btn"
                      onClick={() => {
                        setAccountMenuOpen(false);
                        onOpenBilling?.("usage");
                      }}
                      className="flex h-8 w-full items-center rounded-[6px] px-2 text-left text-sp-text hover:bg-sp-hover cursor-pointer"
                    >
                      {t("shell.accountRail.aiUsageMenu")}
                    </button>
                    <button
                      type="button"
                      data-testid="rail-account-models-btn"
                      onClick={() => {
                        setAccountMenuOpen(false);
                        onOpenSettingsCategory?.("models");
                        onNavigate("settings");
                      }}
                      className="flex h-8 w-full items-center rounded-[6px] px-2 text-left text-sp-text hover:bg-sp-hover cursor-pointer"
                    >
                      {t("shell.accountRail.officialModelsMenu")}
                    </button>
                  </div>
                  <div data-spring-item="" className="border-t border-sp-divider pt-1">
                    <button
                      type="button"
                      data-testid="rail-account-logout-btn"
                      onClick={() => {
                        setAccountMenuOpen(false);
                        onLogoutAccount?.();
                      }}
                      className="flex h-8 w-full items-center rounded-[6px] px-2 text-left text-[12.5px] text-sp-text-muted hover:bg-sp-hover hover:text-sp-text cursor-pointer"
                    >
                      {t("shell.accountRail.signOutMenu")}
                    </button>
                  </div>
                </>
              )}
            </IntentionalMenuSurface>
          </div>

          <div
            ref={helpRef}
            className={cn(
              "relative flex py-2",
              isExpandedView ? "px-[11px] flex-row items-center" : "px-0 flex-col items-center gap-1"
            )}
          >
            <div
              ref={helpBtnWrapRef}
              className={cn("shrink-0", isExpandedView && "mr-1")}
            >
              <button
                type="button"
                data-testid="rail-open-about-btn"
                onClick={() => setHelpOpen((prev) => !prev)}
                aria-label={t("shell.accountRail.shortcutsAndHelpAria")}
                title={t("shell.accountRail.aboutEostageTitle")}
                className={cn(
                  "flex items-center justify-center rounded-[8px] text-sp-text/90 transition-colors hover:bg-sp-hover hover:text-sp-text cursor-pointer",
                  isExpandedView ? "sp-rail-header-icon-btn" : "sp-rail-icon-btn"
                )}
              >
                <HelpCircle className="sp-rail-icon h-[15px] w-[15px] stroke-[1.6]" />
              </button>
            </div>

            <button
              type="button"
              data-testid="rail-open-settings-btn"
              onClick={handleOpenSettings}
              aria-label={t("shell.nav.settings")}
              title={t("shell.nav.settings")}
              className="flex sp-rail-icon-btn items-center justify-center rounded-[8px] text-sp-text/90 transition-colors hover:bg-sp-hover hover:text-sp-text cursor-pointer"
            >
              <Settings className="sp-rail-icon h-[15px] w-[15px] stroke-[1.6]" />
            </button>
          </div>
        </div>
      )}
      <AboutEOStageModal
        open={helpOpen}
        onClose={() => setHelpOpen(false)}
        onReplayOnboarding={onReplayOnboarding}
        onReplayWelcome={onReplayWelcome}
        onCheckAppUpdate={onCheckAppUpdate}
        onUpdateChecked={onUpdateChecked}
        onStartUpdate={onStartAppUpdate}
      />
      <NotificationPopover
        open={inboxOpen}
        onClose={() => {
          setInboxPinned(false);
          setInboxOpen(false);
        }}
        onPresentChange={onInboxOpenChange}
        onPinnedChange={setInboxPinned}
        triggerRef={inboxRef}
        variant="side-drawer"
        emptyIcon="inbox"
        unreadCount={unreadCount}
        notifications={notifications}
        unreadIds={unreadIds}
        onNotificationClick={onNotificationClick}
        onMarkAllRead={onMarkAllRead}
        onClearRead={onClearRead}
        availableUpdate={availableUpdate}
        updateNotificationUnread={updateNotificationUnread}
        updateInstallBusy={updateInstallBusy}
        updateDownloadProgress={updateDownloadProgress}
        onOpenUpdateDialog={onOpenUpdateDialog}
      />
    </nav>
  );
}
