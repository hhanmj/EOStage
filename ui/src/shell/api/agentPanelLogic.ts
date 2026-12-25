/**
 * agentPanelLogic.ts
 * Agent 右侧面板纯函数逻辑模块（开合裁决、模式判断、页签守卫、aux_pane LRU、宽度计算与统一拖拽手势状态机）
 * 规范：W5-2c & MCP Apps Slice B
 */

export type BuiltinPanelTab = "map" | "results" | "task" | "files";
export type AuxPanelTabId = `aux:${string}`;
export type PanelTab = BuiltinPanelTab | AuxPanelTabId;
export type PanelMode = "docked" | "overlay";
export type PanelOpenIntent = "map-view" | "rect-draw" | "file-preview" | "aux-pane" | null;
export type PanelTransitionSource = "button" | "drag";

export const PANEL_MIN_WIDTH = 360;
export const PANEL_COLLAPSE_THRESHOLD = PANEL_MIN_WIDTH / 2; // 180px: 过半自动收起 / 回拉展开阈值
export const PANEL_BUTTON_TRANSITION_MS = 260;
export const PANEL_DRAG_TRANSITION_MS = 220;
export const AUX_PANE_MAX_TABS = 4;
export const AUX_PANE_TITLE_MAX_LEN = 40;

export function sanitizeAuxPaneTitle(raw: string): string {
  const cleaned = raw
    .replace(/[\x00-\x1f\x7f]/g, " ")
    .replace(/\s+/g, " ")
    .trim();
  if (!cleaned) return "MCP App";
  if (cleaned.length <= AUX_PANE_TITLE_MAX_LEN) return cleaned;
  return `${cleaned.slice(0, AUX_PANE_TITLE_MAX_LEN - 3).trimEnd()}...`;
}

export interface McpAuxPaneDescriptor {
  id: AuxPanelTabId;
  connectorId: string;
  resourceUri: string;
  title: string;
  toolName?: string;
  lastAccessedAt: number;
}

export interface ResolvePanelOpenParams {
  requested: boolean;
  viewportWidth: number;
  openIntent: PanelOpenIntent;
}

export function isAuxPanelTab(tab: unknown): tab is AuxPanelTabId {
  return typeof tab === "string" && tab.startsWith("aux:") && tab.length > 4;
}

export function makeAuxPanelTabId(connectorId: string, resourceUri: string): AuxPanelTabId {
  return `aux:${connectorId.trim()}::${resourceUri.trim()}`;
}

/**
 * Opens or focuses an MCP App `aux_pane` tab with bounded LRU eviction (`<= 4` tabs)
 * and 40-character sanitized tab title clamping.
 */
export function openAuxPaneTab(
  tabs: readonly McpAuxPaneDescriptor[],
  incoming: Omit<McpAuxPaneDescriptor, "lastAccessedAt">,
  nowMs: number = Date.now()
): McpAuxPaneDescriptor[] {
  const safeTitle = sanitizeAuxPaneTitle(incoming.title);
  const existingIdx = tabs.findIndex((t) => t.id === incoming.id);
  if (existingIdx !== -1) {
    return tabs.map((t, idx) =>
      idx === existingIdx
        ? {
            ...t,
            title: incoming.title.trim() ? safeTitle : t.title,
            toolName: incoming.toolName ?? t.toolName,
            lastAccessedAt: nowMs,
          }
        : t
    );
  }

  const next = [...tabs];
  while (next.length >= AUX_PANE_MAX_TABS) {
    let oldestIdx = 0;
    for (let i = 1; i < next.length; i += 1) {
      if (next[i].lastAccessedAt < next[oldestIdx].lastAccessedAt) {
        oldestIdx = i;
      }
    }
    next.splice(oldestIdx, 1);
  }
  next.push({
    ...incoming,
    title: safeTitle,
    lastAccessedAt: nowMs,
  });
  return next;
}

/**
 * Updates `lastAccessedAt` when the user focuses an existing `aux_pane` tab.
 */
export function touchAuxPaneTab(
  tabs: readonly McpAuxPaneDescriptor[],
  tabId: AuxPanelTabId,
  nowMs: number = Date.now()
): McpAuxPaneDescriptor[] {
  let changed = false;
  const next = tabs.map((t) => {
    if (t.id !== tabId) return t;
    changed = true;
    return { ...t, lastAccessedAt: nowMs };
  });
  return changed ? next : [...tabs];
}

/**
 * Closes an `aux_pane` tab and computes the next active tab:
 * - If closing an inactive tab, activeTab stays unchanged.
 * - If closing the active aux tab, falls back to the most recently accessed remaining aux tab,
 *   or `"map"` when no aux tabs remain.
 */
export function closeAuxPaneTab(
  tabs: readonly McpAuxPaneDescriptor[],
  tabId: AuxPanelTabId,
  activeTab: PanelTab
): { tabs: McpAuxPaneDescriptor[]; nextTab: PanelTab } {
  const remaining = tabs.filter((t) => t.id !== tabId);
  if (activeTab !== tabId) {
    return { tabs: remaining, nextTab: activeTab };
  }
  if (remaining.length === 0) {
    return { tabs: remaining, nextTab: "map" };
  }
  let mostRecent = remaining[0];
  for (let i = 1; i < remaining.length; i += 1) {
    if (remaining[i].lastAccessedAt > mostRecent.lastAccessedAt) {
      mostRecent = remaining[i];
    }
  }
  return { tabs: remaining, nextTab: mostRecent.id };
}

/**
 * 裁决面板是否处于打开状态：
 * - 默认关闭
 * - map-view、rect-draw、file-preview 或 aux-pane 意图强制打开
 * - requested 为 true 时打开
 */
export function resolvePanelOpen(params: ResolvePanelOpenParams): boolean {
  if (
    params.openIntent === "map-view" ||
    params.openIntent === "rect-draw" ||
    params.openIntent === "file-preview" ||
    params.openIntent === "aux-pane"
  ) {
    return true;
  }
  return Boolean(params.requested);
}

/**
 * 裁决面板展示模式：>=1280 为并列停靠(docked)，<1280 为右侧浮层(overlay)
 */
export function resolvePanelMode(viewportWidth: number): PanelMode {
  return viewportWidth >= 1280 ? "docked" : "overlay";
}

/**
 * 守卫面板当前选中的页签值（未知值回退为 map）
 */
export function resolvePanelTab(
  activeTab: unknown,
  _payloadCount?: number
): PanelTab {
  if (
    activeTab === "results" ||
    activeTab === "task" ||
    activeTab === "files" ||
    isAuxPanelTab(activeTab)
  ) {
    return activeTab;
  }
  return "map";
}

/**
 * 计算 docked 模式下的停靠面板宽度：
 * - >= 1280: Math.min(Math.round(viewportWidth * 0.42), 760)
 * - < 1280: 返回 null（由 overlay 决定固定宽度）
 */
export function panelWidth(viewportWidth: number): number | null {
  if (viewportWidth < 1280) {
    return null;
  }
  return Math.min(Math.round(viewportWidth * 0.42), 760);
}

/**
 * 裁决与限制 docked 模式下的停靠面板宽度：
 * - 规则：panel >= 360px，chat column >= 420px
 * - 可用总宽度为 viewportWidth - (sidebarWidth ?? 0)
 * - 最大允许 panel 宽度为 available - 420 (且不低于 360)
 * - 最小允许 panel 宽度为 360
 */
export function clampPanelWidth(
  desired: number,
  viewportWidth: number,
  sidebarWidth?: number
): number {
  const sidebar = sidebarWidth ?? 0;
  const available = viewportWidth - sidebar;
  const minPanel = PANEL_MIN_WIDTH;
  const maxPanel = Math.max(minPanel, available - 420);

  if (Number.isNaN(desired) || !Number.isFinite(desired)) {
    return minPanel;
  }
  if (desired < minPanel) return minPanel;
  if (desired > maxPanel) return maxPanel;
  return Math.round(desired);
}

export interface PanelDragGestureState {
  /** 面板当前视觉上是否已触发收起（过半收起 / 未松手回拉展开） */
  collapsed: boolean;
  /** 面板目标渲染宽度：收起态为 0，最小宽度阈值内卡在 360px，其余直接跟手 */
  displayWidth: number;
  /** 本帧是否刚跨过阈值触发了收起或展开过渡（true 时启用 220ms 拖拽动画，否则 0ms 跟手） */
  crossedThreshold: boolean;
}

/**
 * 右侧面板统一拖拽手势纯函数裁决：
 * 1. rawDesired >= 360：展开态，1:1 跟手调宽。
 * 2. 180 <= rawDesired < 360：
 *    - 若之前展开，则卡在 360px 不再变窄（防误操作、不死锁）；
 *    - 若之前已过半收起（未松手回拉），则自动触发重新展开到 360px。
 * 3. rawDesired < 180（拖过最小宽度的一半）：自动触发收起态（displayWidth = 0）。
 */
export function resolvePanelDragGesture(params: {
  rawDesired: number;
  wasCollapsed: boolean;
  viewportWidth: number;
  sidebarWidth?: number;
}): PanelDragGestureState {
  const { rawDesired, wasCollapsed, viewportWidth, sidebarWidth } = params;
  const clamped = clampPanelWidth(rawDesired, viewportWidth, sidebarWidth);

  if (rawDesired < PANEL_COLLAPSE_THRESHOLD) {
    return {
      collapsed: true,
      displayWidth: 0,
      crossedThreshold: !wasCollapsed,
    };
  }

  return {
    collapsed: false,
    displayWidth: clamped,
    crossedThreshold: wasCollapsed,
  };
}
