import test from "node:test";
import assert from "node:assert/strict";
import {
  addWorkspaceTab,
  closeWorkspaceTab,
  defaultTitleForKind,
  fileExtensionOf,
  fileNameOf,
  isCoreTabId,
  MAX_WORKSPACE_TABS,
  nextTabId,
  normalizeTabKind,
  previewKindOf,
  resolveActiveExtraTabId,
  resolveOpenPanelTab,
  resolvePersistedExtraTabs,
  serializeWorkspaceTabs,
  updateWorkspaceTab,
  type WorkspaceTab,
} from "./workspaceTabs.ts";

test("workspaceTabs: extra tabs add with unique ids and cap at the limit", () => {
  let tabs: WorkspaceTab[] = [];
  const first = addWorkspaceTab(tabs, "files", "文件", { now: 10 });
  assert.equal(first.rejected, null);
  assert.equal(first.tab!.id, "files-1");
  tabs = first.tabs;
  const second = addWorkspaceTab(tabs, "files", "文件", { now: 11 });
  assert.equal(second.tab!.id, "files-2");
  tabs = second.tabs;
  const browser = addWorkspaceTab(tabs, "browser", "浏览器", { now: 12 });
  assert.equal(browser.tab!.id, "browser-1");
  tabs = browser.tabs;
  assert.equal(nextTabId(tabs, "files"), "files-3");

  // Fill to the cap, then refuse.
  while (tabs.length < MAX_WORKSPACE_TABS) {
    tabs = addWorkspaceTab(tabs, "files", "f").tabs;
  }
  const overflow = addWorkspaceTab(tabs, "browser", "over");
  assert.equal(overflow.rejected, "limit");
  assert.equal(overflow.tab, null);
  assert.equal(overflow.tabs.length, tabs.length);
  assert.equal(new Set(tabs.map((t) => t.id)).size, tabs.length);
});

test("workspaceTabs: closing active tab picks right neighbour, then left, then core fallback", () => {
  let tabs: WorkspaceTab[] = [];
  tabs = addWorkspaceTab(tabs, "files", "A").tabs;
  tabs = addWorkspaceTab(tabs, "browser", "B").tabs;
  tabs = addWorkspaceTab(tabs, "files", "C").tabs;
  // Close middle active -> right neighbour.
  const mid = closeWorkspaceTab(tabs, "browser-1", "browser-1");
  assert.equal(mid.closed, true);
  assert.equal(mid.activeId, "files-2");
  // Close last active -> left neighbour.
  const last = closeWorkspaceTab(mid.tabs, "files-2", "files-2");
  assert.equal(last.activeId, "files-1");
  // Close only one -> no neighbour -> null (core tab).
  const only = closeWorkspaceTab(last.tabs, "files-1", "files-1");
  assert.equal(only.activeId, null);
  // Closing a non-active tab keeps active.
  tabs = addWorkspaceTab(addWorkspaceTab([], "files", "A").tabs, "browser", "B").tabs;
  const other = closeWorkspaceTab(tabs, "files-1", "browser-1");
  assert.equal(other.activeId, "browser-1");
  // Unknown id is a no-op.
  const none = closeWorkspaceTab(tabs, "nope", "browser-1");
  assert.equal(none.closed, false);
  assert.equal(none.tabs.length, tabs.length);
});

test("workspaceTabs: update preserves fields and active id validates", () => {
  let tabs = addWorkspaceTab([], "files", "A").tabs;
  tabs = updateWorkspaceTab(tabs, "files-1", { path: "C:/data/a.geojson", title: "a.geojson" });
  assert.equal(tabs[0].path, "C:/data/a.geojson");
  assert.equal(tabs[0].title, "a.geojson");
  assert.equal(resolveActiveExtraTabId(tabs, "files-1"), "files-1");
  assert.equal(resolveActiveExtraTabId(tabs, "missing"), null);
  assert.equal(resolveActiveExtraTabId(tabs, null), null);
});

test("workspaceTabs: persistence stores metadata only and never paths or urls", () => {
  let tabs = addWorkspaceTab([], "files", "A", { now: 5 }).tabs;
  tabs = updateWorkspaceTab(tabs, "files-1", { path: "C:/secret/a.txt", title: "a.txt" });
  tabs = addWorkspaceTab(tabs, "browser", "B", { now: 6 }).tabs;
  tabs = updateWorkspaceTab(tabs, "browser-1", { url: "https://example.com/x", sourceId: "S1" });
  const json = serializeWorkspaceTabs(tabs);
  assert.equal(json.includes("a.txt"), true);
  assert.equal(json.includes("C:/secret"), false);
  assert.equal(json.includes("example.com"), false);
  assert.equal(json.includes("S1"), false);

  const restored = resolvePersistedExtraTabs(JSON.parse(json));
  assert.deepEqual(
    restored.map((t) => [t.id, t.kind, t.title]),
    [
      ["files-1", "files", "a.txt"],
      ["browser-1", "browser", "B"],
    ],
  );
  assert.equal(restored[0].path, null);
  assert.equal(restored[1].url, null);
  assert.equal(restored[1].sourceId, null);
});

test("workspaceTabs: damaged persisted data is dropped safely", () => {
  assert.deepEqual(resolvePersistedExtraTabs("garbage"), []);
  assert.deepEqual(resolvePersistedExtraTabs([null, 1, "x", {}, { id: "a", kind: "terminal" }]), []);
  const domes = resolvePersistedExtraTabs([
    { id: "files-1", kind: "files", title: "A", createdAt: 1 },
    { id: "files-1", kind: "files", title: "B", createdAt: 2 },
    { id: "map", kind: "map", title: "core id is not an extra tab", createdAt: 3 },
    { id: "browser-1", kind: "browser", createdAt: 4 },
  ]);
  assert.deepEqual(domes.map((t) => t.id), ["files-1", "browser-1"]);
  assert.equal(domes[0].title, "A");
  assert.equal(domes[1].title, "Browser");
});

test("workspaceTabs: kind normalization and agent open_panel mapping", () => {
  assert.equal(normalizeTabKind("files"), "files");
  assert.equal(normalizeTabKind(" browser "), "browser");
  assert.equal(normalizeTabKind("task"), null, "core tabs are not extra tabs");
  assert.equal(normalizeTabKind("terminal"), null);
  assert.equal(isCoreTabId("map"), true);
  assert.equal(isCoreTabId("files"), false);
  assert.equal(resolveOpenPanelTab("results"), "results");
  assert.equal(resolveOpenPanelTab("tasks"), "task");
  assert.equal(resolveOpenPanelTab("files"), "files");
  assert.equal(resolveOpenPanelTab("browser"), "browser");
  assert.equal(resolveOpenPanelTab("weird"), "map");
  assert.equal(resolveOpenPanelTab(null), "map");
  assert.equal(defaultTitleForKind("files"), "Files");
  assert.equal(defaultTitleForKind("browser"), "Browser");
});

test("workspaceTabs: file helpers route text, image, and external previews", () => {
  assert.equal(fileNameOf("C:\\data\\geo\\dem.tif"), "dem.tif");
  assert.equal(fileNameOf("/tmp/a/b.md"), "b.md");
  assert.equal(fileExtensionOf("C:\\data\\dem.TIF"), "tif");
  assert.equal(fileExtensionOf("/tmp/noext"), "");
  assert.equal(fileExtensionOf("/tmp/.hidden"), "");
  assert.equal(previewKindOf("a.geojson"), "text");
  assert.equal(previewKindOf("a.PNG"), "image");
  assert.equal(previewKindOf("a.pdf"), "external");
});