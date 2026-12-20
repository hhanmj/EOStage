/**
 * workspaceTabs.ts
 * Agent 右侧工作区的「附加标签页」状态（通用 Agent 能力）：文件 / 浏览器。
 * 三个地理特色核心页签（地图 / 结果清单 / 任务与成果）保持原样，不属于本模块；
 * 这里只管理在其之上新建、可关闭、可持久化的通用标签页。
 *
 * 纯函数模块，不依赖 React 或 DOM，便于单测。
 */

/** 可创建、可关闭的通用标签类型。 */
export type WorkspaceTabKind = "files" | "browser";

/** 三个地理特色核心标签 id（与原有右侧面板页签一致，不可关闭）。 */
export type WorkspaceCoreTabId = "map" | "results" | "task";

export interface WorkspaceTab {
  /** 稳定 id：`files-1`、`browser-2` 等。 */
  id: string;
  kind: WorkspaceTabKind;
  title: string;
  /** 仅 files 标签持有：当前预览的文件路径（运行时，不持久化）。 */
  path?: string | null;
  /** 仅 browser 标签持有：地址栏里的 URL（运行时，不持久化）。 */
  url?: string | null;
  /** 仅 browser 标签持有：关联的已核验来源编号（[S1] 等）。 */
  sourceId?: string | null;
  /** 创建时间（毫秒），用于恢复顺序。 */
  createdAt: number;
}

export const WORKSPACE_CORE_TABS: readonly WorkspaceCoreTabId[] = ["map", "results", "task"];

/** 新建标签页选择器里的「打开」条目（只登记已实现的标签类型）。 */
export const WORKSPACE_TAB_CATALOG: readonly WorkspaceTabKind[] = ["files", "browser"];

export const WORKSPACE_TABS_STORAGE_KEY = "eostage.agent.workspaceTabs.v1";
export const MAX_WORKSPACE_TABS = 8;

export function isCoreTabId(id: string): id is WorkspaceCoreTabId {
  return (WORKSPACE_CORE_TABS as readonly string[]).includes(id);
}

/** 收敛任意输入到已知的通用标签类型；未知返回 null。 */
export function normalizeTabKind(raw: unknown): WorkspaceTabKind | null {
  if (typeof raw !== "string") return null;
  const kind = raw.trim();
  if (kind === "files" || kind === "browser") return kind;
  return null;
}

/**
 * 把 Agent 的 `open_panel` 动作（workspace_sync）映射到工作区能识别的页签：
 * 核心三页签原样返回，files/browser 映射到通用标签，其余回退 map。
 */
export function resolveOpenPanelTab(raw: unknown): WorkspaceCoreTabId | "files" | "browser" {
  if (typeof raw !== "string") return "map";
  const normalized = raw.trim().toLowerCase();
  if (normalized === "results") return "results";
  if (normalized === "task" || normalized === "tasks") return "task";
  if (normalized === "files" || normalized === "file") return "files";
  if (normalized === "browser" || normalized === "web") return "browser";
  return "map";
}

/** 生成不与现有 id 冲突的新标签 id（同 kind 递增编号）。 */
export function nextTabId(tabs: readonly WorkspaceTab[], kind: WorkspaceTabKind): string {
  const prefix = `${kind}-`;
  let next = 1;
  for (const tab of tabs) {
    if (!tab.id.startsWith(prefix)) continue;
    const n = Number(tab.id.slice(prefix.length));
    if (Number.isFinite(n) && n >= next) next = n + 1;
  }
  let candidate = `${prefix}${next}`;
  const existing = new Set(tabs.map((tab) => tab.id));
  while (existing.has(candidate)) {
    next += 1;
    candidate = `${prefix}${next}`;
  }
  return candidate;
}

export interface AddTabResult {
  tabs: WorkspaceTab[];
  tab: WorkspaceTab | null;
  /** 达到上限时为 "limit"，调用方应提示用户先关闭旧标签。 */
  rejected: "limit" | null;
}

/** 追加一个新标签（不自动切换 active）；超过上限时原样返回并标记 rejected。 */
export function addWorkspaceTab(
  tabs: readonly WorkspaceTab[],
  kind: WorkspaceTabKind,
  title: string,
  options: { path?: string | null; url?: string | null; sourceId?: string | null; now?: number } = {},
): AddTabResult {
  if (tabs.length >= MAX_WORKSPACE_TABS) {
    return { tabs: [...tabs], tab: null, rejected: "limit" };
  }
  const tab: WorkspaceTab = {
    id: nextTabId(tabs, kind),
    kind,
    title: title.trim() || defaultTitleForKind(kind),
    path: options.path ?? null,
    url: options.url ?? null,
    sourceId: options.sourceId ?? null,
    createdAt: options.now ?? Date.now(),
  };
  return { tabs: [...tabs, tab], tab, rejected: null };
}

/** 英文回退标题（组件会用 i18n 文案覆盖）。 */
export function defaultTitleForKind(kind: WorkspaceTabKind): string {
  switch (kind) {
    case "files":
      return "Files";
    case "browser":
      return "Browser";
  }
}

/**
 * 关闭一个标签。返回新数组与关闭后应激活的标签 id（null = 回到核心页签）。
 * 若关闭的是当前激活标签，优先取右侧邻居，没有则取左侧，都没有回到 null。
 */
export function closeWorkspaceTab(
  tabs: readonly WorkspaceTab[],
  id: string,
  activeId: string | null,
): { tabs: WorkspaceTab[]; activeId: string | null; closed: boolean } {
  const idx = tabs.findIndex((tab) => tab.id === id);
  if (idx < 0) {
    return { tabs: [...tabs], activeId, closed: false };
  }
  const next = tabs.filter((tab) => tab.id !== id);
  let nextActive = activeId;
  if (activeId === id) {
    const neighbor = next[idx] ?? next[idx - 1] ?? null;
    nextActive = neighbor ? neighbor.id : null;
  }
  return { tabs: next, activeId: nextActive, closed: true };
}

/** 更新一个标签的可变字段（标题、路径、URL、来源）。 */
export function updateWorkspaceTab(
  tabs: readonly WorkspaceTab[],
  id: string,
  patch: Partial<Pick<WorkspaceTab, "title" | "path" | "url" | "sourceId">>,
): WorkspaceTab[] {
  return tabs.map((tab) => (tab.id === id ? { ...tab, ...patch } : tab));
}

/** 校验 active id；不在列表里时返回 null（回退到核心页签）。 */
export function resolveActiveExtraTabId(
  tabs: readonly WorkspaceTab[],
  activeId: string | null,
): string | null {
  if (!activeId) return null;
  return tabs.some((tab) => tab.id === activeId) ? activeId : null;
}

/**
 * 恢复持久化的附加标签：只保留合法 kind、非空且不重复的 id；
 * 路径 / URL 属于运行时数据，不持久化，恢复时为 null。
 */
export function resolvePersistedExtraTabs(raw: unknown): WorkspaceTab[] {
  if (!Array.isArray(raw)) return [];
  const seen = new Set<string>();
  const tabs: WorkspaceTab[] = [];
  for (const item of raw) {
    if (!item || typeof item !== "object") continue;
    const rec = item as Record<string, unknown>;
    const kind = normalizeTabKind(rec.kind);
    if (!kind) continue;
    const id = typeof rec.id === "string" ? rec.id.trim() : "";
    if (!id || seen.has(id)) continue;
    const title = typeof rec.title === "string" && rec.title.trim() ? rec.title.trim() : defaultTitleForKind(kind);
    const createdAt = typeof rec.createdAt === "number" && Number.isFinite(rec.createdAt) ? rec.createdAt : Date.now();
    seen.add(id);
    tabs.push({ id, kind, title, path: null, url: null, sourceId: null, createdAt });
    if (tabs.length >= MAX_WORKSPACE_TABS) break;
  }
  return tabs;
}

/** 持久化形态：只存 id / kind / title / createdAt（不存本机路径和 URL）。 */
export function serializeWorkspaceTabs(tabs: readonly WorkspaceTab[]): string {
  return JSON.stringify(
    tabs.slice(0, MAX_WORKSPACE_TABS).map((tab) => ({
      id: tab.id,
      kind: tab.kind,
      title: tab.title,
      createdAt: tab.createdAt,
    })),
  );
}

/** 文件扩展名（小写、无点）；无扩展名或隐藏文件返回空串。 */
export function fileExtensionOf(path: string): string {
  const base = path.replace(/\\/g, "/").split("/").pop() || "";
  const dot = base.lastIndexOf(".");
  if (dot <= 0 || dot === base.length - 1) return "";
  return base.slice(dot + 1).toLowerCase();
}

/** 文件名（最后一个路径分隔符之后）。 */
export function fileNameOf(path: string): string {
  return path.replace(/\\/g, "/").split("/").pop() || path;
}

/** 可作为内联文本预览的扩展名（与后端 read_local_file_preview 的列表一致）。 */
export const TEXT_PREVIEW_EXTENSIONS: readonly string[] = [
  "csv", "json", "md", "markdown", "txt", "geojson", "kml", "xml",
];

/** 图片扩展名（后端 image 预览命令做魔数校验，这里只做 UI 分流）。 */
export const IMAGE_PREVIEW_EXTENSIONS: readonly string[] = [
  "png", "jpg", "jpeg", "webp", "gif", "bmp",
];

/** 文件页签的预览分流：文本 / 图片 / 交给外部应用。 */
export function previewKindOf(path: string): "text" | "image" | "external" {
  const ext = fileExtensionOf(path);
  if (TEXT_PREVIEW_EXTENSIONS.includes(ext)) return "text";
  if (IMAGE_PREVIEW_EXTENSIONS.includes(ext)) return "image";
  return "external";
}