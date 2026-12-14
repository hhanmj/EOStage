import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { readFileSync } from "node:fs";
import { registerHooks } from "node:module";
import { fileURLToPath } from "node:url";
import { transformSync } from "esbuild";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { act, waitFor, within } from "@testing-library/react";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
} from "@/lib/desktopShellBridge";
import { createWorkbenchTestDesktopShellBridge } from "../../test-utils/workbenchDesktopBridge";
import type { SearchProgress, SourceDescriptor, SourceView } from "@/shell/api/types";
import type { SceneRow } from "@/lib/bridge";

const scopedSource = (url: string) =>
  `import.meta.env ??= { DEV: true };\n${readFileSync(fileURLToPath(url), "utf8")}`;
const hooks = registerHooks({
  load(url, context, nextLoad) {
    if (url.endsWith("/DesktopWorkbench.tsx") || url.endsWith("/DesktopAgentWorkbench.tsx")) {
      return {
        format: "module",
        shortCircuit: true,
        source: transformSync(scopedSource(url), { loader: "tsx", format: "esm" }).code,
      };
    }
    return nextLoad(url, context);
  },
});
const { DesktopWorkbench } = await import("./DesktopWorkbench");
hooks.deregister();

const RESOURCE_ID = "science.sentinel-1.standard.v1";
const STALE_TIME = "2024-04-10T08:00:00Z";

function source(): SourceDescriptor {
  return {
    resource_id: RESOURCE_ID,
    group_id: "sentinel-1",
    display_name_zh: "Sentinel-1",
    family: "sar",
    search_mode: "sar",
    filter_schema_id: null,
    filter_schema_revision: null,
    result_cap: 100,
    accounts: ["earthdata"],
    network_default: "direct",
    availability: "available",
    availability_reason_zh: null,
  };
}

function view(batchId: string, searchedAt = STALE_TIME): SourceView {
  return {
    resource_id: RESOURCE_ID,
    batch_id: batchId,
    revision: 0,
    item_count: 2,
    searched_at: searchedAt,
    pending_request_id: null,
    last_error: null,
  };
}

function scene(index: number): SceneRow {
  return {
    scene_id: `s1-item-${index}`,
    platform: "Sentinel-1A",
    product_type: "SLC",
    beam_mode: "IW",
    polarization: "VV+VH",
    acquisition_datetime: index === 1 ? "2026-10-31T03:26:01Z" : "2026-10-30T03:26:01Z",
    absolute_orbit: null,
    relative_orbit: null,
    path: 69,
    frame: index === 1 ? 450 : 451,
    orbit_direction: index === 1 ? "ascending" : "descending",
    has_url: false,
    native_metadata: {
      logical_dataset: "sentinel-1.slc",
      product_kind: "sar_scene",
    },
  };
}

function storeItem(index: number) {
  const row = scene(index);
  return {
    item_id: row.scene_id,
    provider_id: "asf",
    display_name: row.scene_id,
    acquisition_datetime: row.acquisition_datetime,
    footprint_geojson: null,
    metadata: {
      logical_dataset: "sentinel-1.slc",
      product_kind: "sar_scene",
      product_type: row.product_type,
      platform: row.platform,
      beam_mode: row.beam_mode,
      polarization: row.polarization,
      orbit_direction: row.orbit_direction,
      path: row.path,
      frame: row.frame,
      properties: {},
    },
    payload: {},
    asset_access: { expected_size_bytes: 1024 },
    execution_policy: null,
  };
}

function progress(requestId: string, terminal: boolean, batchId?: string): SearchProgress {
  return {
    request_id: requestId,
    resource_id: RESOURCE_ID,
    stage: terminal ? "done" : "requesting",
    requests_done: terminal ? 1 : 0,
    items_kept: terminal ? 2 : 0,
    items_cap: 100,
    elapsed_ms: terminal ? 250 : 0,
    message_zh: terminal ? "检索完成" : "检索中",
    terminal,
    error: null,
    ...(batchId ? { batch_id: batchId, loaded_count: 2, remote_total: 2 } : {}),
  };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((res) => {
    resolve = res;
  });
  return { promise, resolve };
}

function installBridge(options: { deferSearch?: boolean; freshSearchAt?: string } = {}) {
  const base = createWorkbenchTestDesktopShellBridge();
  const search = deferred<SearchProgress>();
  const sourceViews = deferred<SourceView[]>();
  let deferSourceViews = false;
  let deferredSourceViewCalls = 0;
  let views = [view("batch-1")];
  let agentBatchId: string | null = null;
  let bypassCache: boolean | undefined;
  let sourceViewReads = 0;
  const batchReads: string[] = [];

  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      getWorkingAoi: async () => ({
        source_kind: "drawn",
        geometry: { type: "Polygon", coordinates: [] },
        bbox: { west: 120, south: 30, east: 121, north: 31 },
        crs: "EPSG:4326",
        display_name: "Test AOI",
      }),
      getSarDownloadPolicySettings: async () => ({
        mode: "manual",
        max_concurrent_items: 3,
        organize_by_product: true,
        default_output_root: "D:\\ScenePort\\default",
      }),
      unified: {
        ...base.application.unified,
        listSources: async () => [source()],
        sourceViews: async () => {
          sourceViewReads += 1;
          if (deferSourceViews) {
            deferSourceViews = false;
            deferredSourceViewCalls += 1;
            return sourceViews.promise;
          }
          return views;
        },
        searchStart: async (_request, searchOptions) => {
          bypassCache = searchOptions?.bypassCache;
          if (options.deferSearch) return search.promise;
          views = [view("batch-2", options.freshSearchAt ?? new Date().toISOString())];
          return progress("search-2", false);
        },
        searchProgress: async (requestId) => {
          views = [view("batch-2", options.freshSearchAt ?? new Date().toISOString())];
          return progress(requestId, true, "batch-2");
        },
        batchPage: async (batchId, revision, page, pageSize) => {
          batchReads.push(batchId);
          const firstItem = batchId === "batch-2" ? 3 : batchId === "batch-agent" ? 9 : 1;
          return {
            batch_id: batchId,
            revision,
            page,
            page_size: pageSize,
            total_count: 2,
            items: [storeItem(firstItem), storeItem(firstItem + 1)],
            rows: [],
          };
        },
      },
    },
  });

  return {
    search,
    batchReads,
    setViews: (next: SourceView[]) => {
      views = next;
    },
    simulateAgentSearchOnSameResource: () => {
      // Agent batches are deliberately absent from sourceViews, matching the
      // backend's search_start_isolated(update_source_view = false) contract.
      agentBatchId = "batch-agent";
    },
    getAgentBatchId: () => agentBatchId,
    deferNextSourceViews: () => {
      deferSourceViews = true;
    },
    getDeferredSourceViewCalls: () => deferredSourceViewCalls,
    resolveDeferredSourceViews: (next: SourceView[]) => sourceViews.resolve(next),
    getSourceViewReads: () => sourceViewReads,
    getBypassCache: () => bypassCache,
  };
}

async function renderWorkbench() {
  window.location.hash = "#/workbench";
  const rendered = render(<DesktopWorkbench dark={false} onToggleDark={() => {}} />);
  await waitFor(() => assert.ok(rendered.getByTestId("manual-workbench")));
  await waitFor(() => assert.ok(rendered.container.querySelector('[data-scene-id="s1-item-1"]')));
  return rendered;
}

function row(rendered: ReturnType<typeof render>, itemId: string) {
  const element = rendered.container.querySelector(`[data-scene-id="${itemId}"]`);
  assert.ok(element, `missing result row ${itemId}`);
  return within(element as HTMLElement);
}

test.afterEach(() => {
  cleanup();
  clearTestDesktopShellBridge();
  window.localStorage.clear();
  window.location.hash = "";
});

test("Map Workbench keeps checked scenes and result filter/sort/group state across section round trips", async () => {
  installBridge({ freshSearchAt: new Date().toISOString() });
  const rendered = await renderWorkbench();

  fireEvent.click(row(rendered, "s1-item-1").getByRole("button", { name: "勾选" }));
  const ascending = rendered.getByTestId("result-quick-filter-orbit:asc");
  fireEvent.click(ascending);
  const grouping = rendered.getByTestId("toggle-sar-stack-grouping");
  fireEvent.click(grouping);
  const sort = rendered.getByRole("button", { name: /日期/ });
  fireEvent.click(sort);
  const sortLabel = sort.textContent;
  const grouped = rendered.container.querySelector('[data-testid^="sar-stack-group-"]');
  assert.ok(grouped, "same-frame grouping is active before navigation");
  const groupTestId = grouped.getAttribute("data-testid");
  const groupToggle = grouped.querySelector("button");
  assert.ok(groupToggle);
  fireEvent.click(groupToggle);
  assert.equal(groupToggle.getAttribute("aria-expanded"), "false");
  assert.equal(rendered.container.querySelectorAll('[data-scene-id="s1-item-2"]').length, 0);

  fireEvent.click(rendered.getByTestId("rail-nav-downloads"));
  await waitFor(() => assert.ok(rendered.getByRole("heading", { name: "下载与任务中心" })));
  fireEvent.click(rendered.getByTestId("rail-nav-workbench"));
  await waitFor(() => assert.ok(rendered.getByTestId("manual-workbench")));

  assert.ok(rendered.container.textContent?.includes("已勾选 1"));
  assert.equal(rendered.getByTestId("result-quick-filter-orbit:asc").getAttribute("aria-pressed"), "true");
  assert.equal(rendered.getByTestId("toggle-sar-stack-grouping").getAttribute("aria-pressed"), "true");
  assert.equal(rendered.getByRole("button", { name: /日期/ }).textContent, sortLabel);
  const returnedGroup = rendered.container.querySelector(`[data-testid="${groupTestId}"]`);
  assert.ok(returnedGroup, "the same expanded/collapsed group survives navigation");
  assert.equal(returnedGroup.querySelector("button")?.getAttribute("aria-expanded"), "false");
  assert.equal(rendered.container.querySelectorAll('[data-scene-id="s1-item-2"]').length, 0);

  fireEvent.click(rendered.getByRole("button", { name: "清空勾选" }));
  assert.equal(rendered.container.textContent?.includes("已勾选 1"), false);
  fireEvent.click(rendered.getByTestId("manual-clear-results-btn"));
  await waitFor(() => assert.equal(rendered.container.querySelectorAll('[data-scene-id^="s1-item-"]').length, 0));
});

for (const trigger of ["search", "refresh"] as const) {
  test(`stale batch banner clears immediately when a fresh ${trigger} starts`, async () => {
    const bridge = installBridge({ deferSearch: true });
    const rendered = await renderWorkbench();
    assert.ok(rendered.getByTestId("stale-batch-banner"));

    if (trigger === "search") {
      fireEvent.click(rendered.getByRole("button", { name: "检索", exact: true }));
    } else {
      fireEvent.click(rendered.getByTestId("stale-batch-refresh-btn"));
    }

    assert.equal(rendered.queryByTestId("stale-batch-banner"), null);
    assert.equal(bridge.getBypassCache(), true);

    bridge.search.resolve(progress("search-2", false));
    await waitFor(() => assert.ok(bridge.batchReads.includes("batch-2")));
    await waitFor(() => assert.ok(rendered.container.querySelector('[data-scene-id="s1-item-3"]')));
    assert.equal(rendered.container.querySelector('[data-scene-id="s1-item-1"]'), null);
    assert.equal(rendered.queryByTestId("stale-batch-banner"), null);
  });
}

test("Map Workbench stays hidden under Settings from every source route and Esc still closes Settings", async () => {
  installBridge();
  const rendered = await renderWorkbench();
  const page = rendered.getByTestId("map-workbench-page");
  assert.equal(page.classList.contains("hidden"), false);

  const openSettings = async () => {
    fireEvent.click(rendered.getByTestId("rail-open-settings-btn"));
    await waitFor(() => assert.equal(window.location.hash, "#/settings"));
    assert.ok(rendered.getByRole("dialog"));
    assert.equal(page.classList.contains("hidden"), true);
  };
  const closeSettings = async (expectedHash: string) => {
    fireEvent.keyDown(window, { key: "Escape" });
    await waitFor(() => assert.equal(window.location.hash, expectedHash));
  };

  await openSettings();
  await closeSettings("#/workbench");
  await waitFor(() => assert.equal(page.classList.contains("hidden"), false));

  fireEvent.click(rendered.getByRole("button", { name: "新对话" }));
  await waitFor(() => assert.equal(window.location.hash, "#/agent"));
  await openSettings();
  await closeSettings("#/agent");
  assert.equal(page.classList.contains("hidden"), true);

  fireEvent.click(rendered.getByTestId("rail-nav-downloads"));
  await waitFor(() => assert.equal(window.location.hash, "#/downloads"));
  await openSettings();
  await closeSettings("#/downloads");
  assert.equal(page.classList.contains("hidden"), true);

  fireEvent.click(rendered.getByTestId("rail-nav-workbench"));
  await waitFor(() => assert.equal(window.location.hash, "#/workbench"));
  await waitFor(() => assert.equal(page.classList.contains("hidden"), false));
});

test("a slow route-return source-view read cannot overwrite a newer completed search or its selection", async () => {
  const bridge = installBridge();
  const rendered = await renderWorkbench();
  fireEvent.click(rendered.getByTestId("rail-nav-downloads"));
  await waitFor(() => assert.ok(rendered.getByRole("heading", { name: "下载与任务中心" })));

  bridge.deferNextSourceViews();
  fireEvent.click(rendered.getByTestId("rail-nav-workbench"));
  await waitFor(() => assert.equal(bridge.getDeferredSourceViewCalls(), 1));

  fireEvent.click(rendered.getByRole("button", { name: "检索", exact: true }));
  await waitFor(() => assert.ok(rendered.container.querySelector('[data-scene-id="s1-item-3"]')));
  fireEvent.click(row(rendered, "s1-item-3").getByRole("button", { name: "勾选" }));
  const oldBatchReads = bridge.batchReads.filter((batchId) => batchId === "batch-1").length;

  await act(async () => {
    bridge.resolveDeferredSourceViews([view("batch-1")]);
    await Promise.resolve();
  });

  assert.equal(bridge.batchReads.filter((batchId) => batchId === "batch-1").length, oldBatchReads);
  assert.equal(rendered.container.querySelector('[data-scene-id="s1-item-1"]'), null);
  assert.ok(row(rendered, "s1-item-3").getByRole("button", { name: "取消勾选" }));
});

test("an Agent search on the same resource never replaces Map Workbench results or clears its checked scenes", async () => {
  const bridge = installBridge();
  const rendered = await renderWorkbench();
  fireEvent.click(rendered.getByRole("button", { name: "检索", exact: true }));
  await waitFor(() => assert.ok(rendered.container.querySelector('[data-scene-id="s1-item-3"]')));
  fireEvent.click(row(rendered, "s1-item-3").getByRole("button", { name: "勾选" }));
  const batchTwoReads = bridge.batchReads.filter((batchId) => batchId === "batch-2").length;
  const sourceViewReads = bridge.getSourceViewReads();

  fireEvent.click(rendered.getByTestId("rail-nav-downloads"));
  await waitFor(() => assert.ok(rendered.getByRole("heading", { name: "下载与任务中心" })));
  bridge.simulateAgentSearchOnSameResource();
  assert.equal(bridge.getAgentBatchId(), "batch-agent");
  fireEvent.click(rendered.getByTestId("rail-nav-workbench"));
  await waitFor(() => assert.ok(bridge.getSourceViewReads() > sourceViewReads));

  assert.equal(bridge.batchReads.includes("batch-agent"), false);
  assert.equal(bridge.batchReads.filter((batchId) => batchId === "batch-2").length, batchTwoReads);
  assert.equal(rendered.container.querySelector('[data-scene-id="s1-item-1"]'), null);
  assert.ok(row(rendered, "s1-item-3").getByRole("button", { name: "取消勾选" }));
});

test("returning to Map Workbench loads a newer completed source view and intentionally replaces old-batch selection", async () => {
  const bridge = installBridge();
  const rendered = await renderWorkbench();
  fireEvent.click(row(rendered, "s1-item-1").getByRole("button", { name: "勾选" }));

  fireEvent.click(rendered.getByTestId("rail-nav-downloads"));
  await waitFor(() => assert.ok(rendered.getByRole("heading", { name: "下载与任务中心" })));
  bridge.setViews([view("batch-2", new Date().toISOString())]);
  fireEvent.click(rendered.getByTestId("rail-nav-workbench"));

  await waitFor(() => assert.ok(bridge.batchReads.includes("batch-2")));
  await waitFor(() => assert.ok(rendered.container.querySelector('[data-scene-id="s1-item-3"]')));
  assert.equal(rendered.container.querySelector('[data-scene-id="s1-item-1"]'), null);
  assert.equal(rendered.queryByTestId("stale-batch-banner"), null);
  assert.ok(row(rendered, "s1-item-3").getByRole("button", { name: "勾选" }));
});
