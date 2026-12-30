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
import { clearResultBatchViewStateStoreForTest } from "@/lib/resultBatchViewStateStore";
import { updateWorkbenchToolOptions } from "@/components/desktop/ManualConditionsPanel";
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
      unified: { searchStart: async (req) => { console.log("SEARCH_START", JSON.stringify(req)); throw new Error("should not hit searchStart"); },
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
  clearResultBatchViewStateStoreForTest();
  window.localStorage.clear();
  window.location.hash = "";
  updateWorkbenchToolOptions({
    nisarProductLevel: "RSLC",
    nisarReleaseTiers: ["validated", "provisional"],
  });
});

test("Map Workbench keeps checked scenes and result filter/sort/group state across section round trips", async () => {
  installBridge({ freshSearchAt: new Date().toISOString() });
  const rendered = await renderWorkbench();

  fireEvent.click(row(rendered, "s1-item-1").getByRole("button", { name: "勾选" }));
  const ascending = rendered.getByTestId("result-quick-filter-orbit:asc");
  fireEvent.click(ascending);
  const grouping = rendered.getByTestId("grouping-mode-frame");
  fireEvent.click(grouping);
  const sort = rendered.getByRole("button", { name: /日期/ });
  fireEvent.click(sort);
  const sortLabel = sort.textContent;
  const grouped = rendered.container.querySelector('[data-testid^="sar-stack-group-"]');
  assert.ok(grouped, "same-frame grouping is active before navigation");
  const groupTestId = grouped.getAttribute("data-testid");
  const groupToggle = grouped.querySelector("button[aria-expanded]");
  assert.ok(groupToggle);
  fireEvent.click(groupToggle);
  assert.equal(groupToggle.getAttribute("aria-expanded"), "false");
  assert.equal(rendered.container.querySelectorAll('[data-scene-id="s1-item-2"]').length, 0);

  fireEvent.click(rendered.getByTestId("rail-nav-downloads"));
  await waitFor(() => assert.ok(rendered.getByRole("heading", { name: "下载中心" })));
  fireEvent.click(rendered.getByTestId("rail-nav-workbench"));
  await waitFor(() => assert.ok(rendered.getByTestId("manual-workbench")));

  assert.ok(rendered.container.textContent?.includes("已勾选 1"));
  assert.equal(rendered.getByTestId("result-quick-filter-orbit:asc").getAttribute("aria-pressed"), "true");
  assert.equal(rendered.getByTestId("grouping-mode-frame").getAttribute("aria-pressed"), "true");
  assert.equal(rendered.getByRole("button", { name: /日期/ }).textContent, sortLabel);
  const returnedGroup = rendered.container.querySelector(`[data-testid="${groupTestId}"]`);
  assert.ok(returnedGroup, "the same expanded/collapsed group survives navigation");
  assert.equal(returnedGroup.querySelector("button[aria-expanded]")?.getAttribute("aria-expanded"), "false");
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
  await waitFor(() => assert.ok(rendered.getByRole("heading", { name: "下载中心" })));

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
  await waitFor(() => assert.ok(rendered.getByRole("heading", { name: "下载中心" })));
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
  await waitFor(() => assert.ok(rendered.getByRole("heading", { name: "下载中心" })));
  bridge.setViews([view("batch-2", new Date().toISOString())]);
  fireEvent.click(rendered.getByTestId("rail-nav-workbench"));

  await waitFor(() => assert.ok(bridge.batchReads.includes("batch-2")));
  await waitFor(() => assert.ok(rendered.container.querySelector('[data-scene-id="s1-item-3"]')));
  assert.equal(rendered.container.querySelector('[data-scene-id="s1-item-1"]'), null);
  assert.equal(rendered.queryByTestId("stale-batch-banner"), null);
  assert.ok(row(rendered, "s1-item-3").getByRole("button", { name: "勾选" }));
});

for (const trigger of ["search", "refresh"] as const) {
  test(`NISAR L-Band Validated fresh open-geodata search via ${trigger} immediately clears 14-day stale banner and survives tab switch & reload`, async () => {
    const nisarResourceId = "science.nisar.l.rslc.provisional.v1";
    const fourteenDaysAgo = new Date(Date.now() - 14 * 24 * 60 * 60 * 1000).toISOString();
    const base = createWorkbenchTestDesktopShellBridge();
    let views: SourceView[] = [
      {
        resource_id: nisarResourceId,
        batch_id: "batch-nisar-14d",
        revision: 0,
        item_count: 1,
        searched_at: fourteenDaysAgo,
        pending_request_id: null,
        last_error: null,
      },
    ];
    const retiredResources: string[] = [];
    const geodataQueries: Array<Record<string, unknown>> = [];

    window.localStorage.setItem("eostage.workbench.activeResourceId", nisarResourceId);
    updateWorkbenchToolOptions({
      nisarProductLevel: "RSLC",
      nisarReleaseTiers: ["validated"],
    });

    const installNisarBridge = () => {
      registerTestDesktopShellBridge({
        ...base,
        application: {
          ...base.application,
          desktopActiveResourceGet: async () => nisarResourceId,
          getWorkingAoi: async () => ({
            source_kind: "drawn",
            geometry: {
              type: "Polygon",
              coordinates: [[[94.8, 29.4], [95.0, 29.4], [95.0, 29.6], [94.8, 29.6], [94.8, 29.4]]],
            },
            bbox: { west: 94.8, south: 29.4, east: 95.0, north: 29.6 },
            crs: "EPSG:4326",
            display_name: "派镇, 米林市, 林芝市",
          }),
          getSarDownloadPolicySettings: async () => ({
            mode: "manual",
            max_concurrent_items: 3,
            organize_by_product: true,
            default_output_root: "D:\\ScenePort\\default",
          }),
          openGeodataQuery: async (req: Record<string, unknown>) => {
            if (req.dataset !== "nisar_products") {
              return base.application.openGeodataQuery(req as never);
            }
            geodataQueries.push(req);
            return {
              ok: true,
              dataset: "nisar_products",
              count: 25,
              items: Array.from({ length: 25 }, (_, idx) => ({
                id: `NISAR_L1_PR_RSLC_00${idx + 1}`,
                title: `NISAR_L1_PR_RSLC_00${idx + 1}`,
                datetime: idx === 0 ? "2026-12-10T00:00:00Z" : "2026-12-01T00:00:00Z",
                product_level: "RSLC",
                product_type: "NISAR_RSLC",
                release_tier: "validated",
                short_name: "NISAR_L1_RSLC_V1",
                collection_concept_id: "C3622236985-ASF",
                href: `https://nisar.asf.earthdatacloud.nasa.gov/NISAR/NISAR_L1_PR_RSLC_00${idx + 1}.h5`,
                size_bytes: 26_000_000_000,
                bbox: [94.8, 29.4, 95.0, 29.6],
              })),
            };
          },
          unified: {
            ...base.application.unified,
            listSources: async () => [
              {
                resource_id: nisarResourceId,
                group_id: "nisar",
                display_name_zh: "NISAR L 波段 SAR",
                family: "sar",
                search_mode: "sar",
                filter_schema_id: null,
                filter_schema_revision: null,
                result_cap: 250,
                accounts: ["earthdata"],
                network_default: "direct",
                availability: "available",
                availability_reason_zh: null,
              },
            ],
            sourceViews: async () => views.map((v) => ({ ...v })),
            retireSourceView: async (resourceId: string) => {
              retiredResources.push(resourceId);
              views = views.map((v) =>
                v.resource_id === resourceId
                  ? {
                      ...v,
                      batch_id: null,
                      item_count: 0,
                      searched_at: null,
                      pending_request_id: null,
                      last_error: null,
                    }
                  : v,
              );
            },
            batchPage: async (batchId, revision, page, pageSize) => ({
              batch_id: batchId,
              revision,
              page,
              page_size: pageSize,
              total_count: 1,
              items: [
                {
                  ...storeItem(1),
                  item_id: "nisar-old-14d-scene",
                  display_name: "nisar-old-14d-scene",
                },
              ],
              rows: [],
            }),
          },
        },
      });
    };

    const originalScrollIntoView = HTMLElement.prototype.scrollIntoView;
    HTMLElement.prototype.scrollIntoView = () => {};
    try {
      installNisarBridge();
      window.location.hash = "#/workbench";
      const rendered = render(<DesktopWorkbench dark={false} onToggleDark={() => {}} />);
      await waitFor(() => assert.ok(rendered.getByTestId("manual-workbench")));
      await waitFor(() => assert.ok(rendered.container.querySelector('[data-scene-id="nisar-old-14d-scene"]')));

      // Genuine 14-day-old restored history MUST still show the stale banner before re-searching.
      const staleBanner = rendered.getByTestId("stale-batch-banner");
      assert.ok(staleBanner.textContent?.includes("14 天前"), `expected 14 天前 in ${staleBanner.textContent}`);

      // Trigger fresh live NISAR L-Band Validated search (via Search or Refresh button).
      if (trigger === "search") {
        fireEvent.click(rendered.getByRole("button", { name: "检索", exact: true }));
      } else {
        fireEvent.click(rendered.getByTestId("stale-batch-refresh-btn"));
      }

      await waitFor(() =>
        assert.ok(rendered.container.querySelector('[data-scene-id="NISAR_L1_PR_RSLC_001"]')),
      );
      assert.equal(geodataQueries.length, 1);
      assert.equal(geodataQueries[0]?.dataset, "nisar_products");
      assert.deepEqual(retiredResources, [nisarResourceId]);
      assert.equal(rendered.queryByTestId("stale-batch-banner"), null);

      // Tab switch round-trip must NOT revert to the 14-day-old batch or banner.
      fireEvent.click(rendered.getByTestId("rail-nav-downloads"));
      await waitFor(() => assert.ok(rendered.getByRole("heading", { name: "下载中心" })));
      fireEvent.click(rendered.getByTestId("rail-nav-workbench"));
      await waitFor(() => assert.ok(rendered.getByTestId("manual-workbench")));
      assert.ok(rendered.container.querySelector('[data-scene-id="NISAR_L1_PR_RSLC_001"]'));
      assert.equal(rendered.queryByTestId("stale-batch-banner"), null);

      // Simulated reload/restart against the persisted sourceViews must NOT bring back "14 天前".
      rendered.unmount();
      cleanup();
      installNisarBridge();
      window.location.hash = "#/workbench";
      const reloaded = render(<DesktopWorkbench dark={false} onToggleDark={() => {}} />);
      await waitFor(() => assert.ok(reloaded.getByTestId("manual-workbench")));
      await waitFor(() => assert.equal(reloaded.queryByTestId("stale-batch-banner"), null));
      assert.equal(reloaded.container.querySelector('[data-scene-id="nisar-old-14d-scene"]'), null);
    } finally {
      HTMLElement.prototype.scrollIntoView = originalScrollIntoView;
    }
  });
}

test("stale pre-terminal sourceViews response resolving after same-run settlement is discarded cleanly", async () => {
  const base = createWorkbenchTestDesktopShellBridge();
  const stalePreTerminalRead = deferred<SourceView[]>();
  let deferPreTerminal = false;
  let deferredCalls = 0;
  let terminalReady = false;
  let searchProgressCalls = 0;
  let views = [view("batch-1")];
  const freshAt = new Date().toISOString();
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
          if (deferPreTerminal) {
            deferPreTerminal = false;
            deferredCalls += 1;
            return stalePreTerminalRead.promise;
          }
          return views;
        },
        searchStart: async () => progress("search-race", false),
        searchProgress: async (requestId) => {
          searchProgressCalls += 1;
          if (!terminalReady) {
            return progress(requestId, false);
          }
          views = [view("batch-2", freshAt)];
          return progress(requestId, true, "batch-2");
        },
        batchPage: async (batchId, revision, page, pageSize) => {
          batchReads.push(batchId);
          const firstItem = batchId === "batch-2" ? 3 : 1;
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

  const rendered = await renderWorkbench();
  assert.ok(rendered.getByTestId("stale-batch-banner"));

  fireEvent.click(rendered.getByRole("button", { name: "检索", exact: true }));
  await waitFor(() => assert.ok(searchProgressCalls >= 1));

  // Switch away and back during pre-terminal polling so route-sync starts an
  // in-flight sourceViews({ fresh: true }) snapshot read BEFORE settlement.
  fireEvent.click(rendered.getByTestId("rail-nav-downloads"));
  await waitFor(() => assert.ok(rendered.getByRole("heading", { name: "下载中心" })));
  deferPreTerminal = true;
  fireEvent.click(rendered.getByTestId("rail-nav-workbench"));
  await waitFor(() => assert.equal(deferredCalls, 1));

  // Let same-run terminal settlement finish first.
  terminalReady = true;
  await waitFor(() => assert.ok(rendered.container.querySelector('[data-scene-id="s1-item-3"]')));
  assert.equal(rendered.queryByTestId("stale-batch-banner"), null);
  const batch2Index = batchReads.indexOf("batch-2");
  assert.ok(batch2Index >= 0);

  // Now resolve the earlier pre-terminal read with the stale 2024 snapshot.
  await act(async () => {
    stalePreTerminalRead.resolve([view("batch-1", STALE_TIME)]);
    await new Promise((resolve) => setTimeout(resolve, 40));
  });

  assert.ok(rendered.container.querySelector('[data-scene-id="s1-item-3"]'));
  assert.equal(rendered.container.querySelector('[data-scene-id="s1-item-1"]'), null);
  assert.equal(rendered.queryByTestId("stale-batch-banner"), null);
  assert.equal(
    batchReads.slice(batch2Index + 1).includes("batch-1"),
    false,
    `expected no stale batch-1 reload after batch-2 settlement: ${JSON.stringify(batchReads)}`,
  );
});

test("search settlement retries terminate after bounded attempts when post-terminal read keeps failing", async () => {
  const base = createWorkbenchTestDesktopShellBridge();
  let failSettlementReads = false;
  let searchProgressCalls = 0;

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
          if (failSettlementReads) {
            throw new Error("settlement sourceViews failed");
          }
          return [view("batch-1")];
        },
        searchStart: async () => {
          failSettlementReads = true;
          return progress("search-bounded-retry", false);
        },
        searchProgress: async (requestId) => {
          searchProgressCalls += 1;
          return progress(requestId, true, "batch-2");
        },
        batchPage: async (batchId, revision, page, pageSize) => ({
          batch_id: batchId,
          revision,
          page,
          page_size: pageSize,
          total_count: 2,
          items: [storeItem(1), storeItem(2)],
          rows: [],
        }),
      },
    },
  });

  const rendered = await renderWorkbench();
  const originalWarn = console.warn;
  console.warn = () => {};
  try {
    fireEvent.click(rendered.getByRole("button", { name: "检索", exact: true }));
    await waitFor(
      () => {
        const btn = rendered.getByRole("button", { name: "检索", exact: true }) as HTMLButtonElement;
        assert.equal(searchProgressCalls, 5);
        assert.equal(btn.disabled, false);
        assert.ok(rendered.getByText(/更多结果加载失败/));
      },
      { timeout: 4000 },
    );
    await new Promise((resolve) => setTimeout(resolve, 350));
    assert.equal(searchProgressCalls, 5);
  } finally {
    console.warn = originalWarn;
  }
});

test("retireSourceView persistence failure logs structured error and surfaces warning while keeping local non-batch freshness", async () => {
  const nisarResourceId = "science.nisar.l.rslc.provisional.v1";
  const fourteenDaysAgo = new Date(Date.now() - 14 * 24 * 60 * 60 * 1000).toISOString();
  const base = createWorkbenchTestDesktopShellBridge();
  const serverViews: SourceView[] = [
    {
      resource_id: nisarResourceId,
      batch_id: "batch-nisar-14d",
      revision: 0,
      item_count: 1,
      searched_at: fourteenDaysAgo,
      pending_request_id: null,
      last_error: null,
    },
  ];
  const retireAttemptArgs: Array<{ resourceId: string; expectedBatchId?: string | null }> = [];
  window.localStorage.setItem("eostage.workbench.activeResourceId", nisarResourceId);
  updateWorkbenchToolOptions({
    nisarProductLevel: "RSLC",
    nisarReleaseTiers: ["validated"],
  });

  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      desktopActiveResourceGet: async () => nisarResourceId,
      getWorkingAoi: async () => ({
        source_kind: "drawn",
        geometry: {
          type: "Polygon",
          coordinates: [[[94.8, 29.4], [95.0, 29.4], [95.0, 29.6], [94.8, 29.6], [94.8, 29.4]]],
        },
        bbox: { west: 94.8, south: 29.4, east: 95.0, north: 29.6 },
        crs: "EPSG:4326",
        display_name: "派镇, 米林市, 林芝市",
      }),
      getSarDownloadPolicySettings: async () => ({
        mode: "manual",
        max_concurrent_items: 3,
        organize_by_product: true,
        default_output_root: "D:\\ScenePort\\default",
      }),
      openGeodataQuery: async (req: Record<string, unknown>) => {
        if (req.dataset !== "nisar_products") {
          return base.application.openGeodataQuery(req as never);
        }
        return {
          ok: true,
          dataset: "nisar_products",
          count: 1,
          items: [
            {
              id: "NISAR_L1_PR_RSLC_ERR_001",
              title: "NISAR_L1_PR_RSLC_ERR_001",
              datetime: "2026-12-10T00:00:00Z",
              product_level: "RSLC",
              product_type: "NISAR_RSLC",
              release_tier: "validated",
              short_name: "NISAR_L1_RSLC_V1",
              collection_concept_id: "C3622236985-ASF",
              href: "https://nisar.asf.earthdatacloud.nasa.gov/NISAR/NISAR_L1_PR_RSLC_ERR_001.h5",
              size_bytes: 26_000_000_000,
              bbox: [94.8, 29.4, 95.0, 29.6],
            },
          ],
        };
      },
      unified: {
        ...base.application.unified,
        listSources: async () => [
          {
            resource_id: nisarResourceId,
            group_id: "nisar",
            display_name_zh: "NISAR L 波段 SAR",
            family: "sar",
            search_mode: "sar",
            filter_schema_id: null,
            filter_schema_revision: null,
            result_cap: 250,
            accounts: ["earthdata"],
            network_default: "direct",
            availability: "available",
            availability_reason_zh: null,
          },
        ],
        sourceViews: async () => serverViews.map((v) => ({ ...v })),
        retireSourceView: async (resourceId: string, options?: { expectedBatchId?: string | null }) => {
          retireAttemptArgs.push({ resourceId, expectedBatchId: options?.expectedBatchId ?? null });
          throw new Error("sqlite retire locked");
        },
        batchPage: async (batchId, revision, page, pageSize) => ({
          batch_id: batchId,
          revision,
          page,
          page_size: pageSize,
          total_count: 1,
          items: [
            {
              ...storeItem(1),
              item_id: "nisar-old-14d-scene",
              display_name: "nisar-old-14d-scene",
            },
          ],
          rows: [],
        }),
      },
    },
  });

  const warnLogs: unknown[][] = [];
  const originalWarn = console.warn;
  const originalScrollIntoView = HTMLElement.prototype.scrollIntoView;
  console.warn = (...args: unknown[]) => {
    warnLogs.push(args);
  };
  HTMLElement.prototype.scrollIntoView = () => {};
  try {
    window.location.hash = "#/workbench";
    const rendered = render(<DesktopWorkbench dark={false} onToggleDark={() => {}} />);
    await waitFor(() => assert.ok(rendered.container.querySelector('[data-scene-id="nisar-old-14d-scene"]')));
    assert.ok(rendered.getByTestId("stale-batch-banner"));

    fireEvent.click(rendered.getByRole("button", { name: "检索", exact: true }));
    await waitFor(() =>
      assert.ok(rendered.container.querySelector('[data-scene-id="NISAR_L1_PR_RSLC_ERR_001"]')),
    );
    assert.equal(rendered.queryByTestId("stale-batch-banner"), null);
    assert.deepEqual(retireAttemptArgs, [
      { resourceId: nisarResourceId, expectedBatchId: "batch-nisar-14d" },
    ]);
    assert.ok(
      warnLogs.some((entry) => String(entry[0]).includes("Failed to persist retired stale source view")),
      `expected structured warn log, got ${JSON.stringify(warnLogs)}`,
    );
    await waitFor(() => assert.ok(rendered.getByText(/操作未能完成/)));

    // Client-side clearedSourceBatches guard stays active across tab switch despite DB failure.
    fireEvent.click(rendered.getByTestId("rail-nav-downloads"));
    await waitFor(() => assert.ok(rendered.getByRole("heading", { name: "下载中心" })));
    fireEvent.click(rendered.getByTestId("rail-nav-workbench"));
    await waitFor(() => assert.ok(rendered.getByTestId("manual-workbench")));
    assert.ok(rendered.container.querySelector('[data-scene-id="NISAR_L1_PR_RSLC_ERR_001"]'));
    assert.equal(rendered.queryByTestId("stale-batch-banner"), null);
  } finally {
    console.warn = originalWarn;
    HTMLElement.prototype.scrollIntoView = originalScrollIntoView;
  }
});

test("declined retirement during pending search reconciles via guarded fresh read and survives pending-then-cancel", async () => {
  const nisarResourceId = "science.nisar.l.rslc.provisional.v1";
  const fourteenDaysAgo = new Date(Date.now() - 14 * 24 * 60 * 60 * 1000).toISOString();
  const freshAt = new Date().toISOString();
  const base = createWorkbenchTestDesktopShellBridge();
  const queryDeferred = deferred<Record<string, unknown>>();
  let serverViews: SourceView[] = [
    {
      resource_id: nisarResourceId,
      batch_id: "batch-nisar-14d",
      revision: 0,
      item_count: 1,
      searched_at: fourteenDaysAgo,
      pending_request_id: null,
      last_error: null,
    },
  ];
  let sourceViewReads = 0;
  let postDeclineReconcileReads = 0;
  let retireCalls = 0;
  let searchActiveNoticeTextCount = 0;

  window.localStorage.setItem("eostage.workbench.activeResourceId", nisarResourceId);
  updateWorkbenchToolOptions({
    nisarProductLevel: "RSLC",
    nisarReleaseTiers: ["validated"],
  });

  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      desktopActiveResourceGet: async () => nisarResourceId,
      getWorkingAoi: async () => ({
        source_kind: "drawn",
        geometry: {
          type: "Polygon",
          coordinates: [[[94.8, 29.4], [95.0, 29.4], [95.0, 29.6], [94.8, 29.6], [94.8, 29.4]]],
        },
        bbox: { west: 94.8, south: 29.4, east: 95.0, north: 29.6 },
        crs: "EPSG:4326",
        display_name: "派镇, 米林市, 林芝市",
      }),
      getSarDownloadPolicySettings: async () => ({
        mode: "manual",
        max_concurrent_items: 3,
        organize_by_product: true,
        default_output_root: "D:\\ScenePort\\default",
      }),
      openGeodataQuery: async (req: Record<string, unknown>) => {
        if (req.dataset !== "nisar_products") {
          return base.application.openGeodataQuery(req as never);
        }
        return queryDeferred.promise;
      },
      unified: {
        ...base.application.unified,
        listSources: async () => [
          {
            resource_id: nisarResourceId,
            group_id: "nisar",
            display_name_zh: "NISAR L 波段 SAR",
            family: "sar",
            search_mode: "sar",
            filter_schema_id: null,
            filter_schema_revision: null,
            result_cap: 250,
            accounts: ["earthdata"],
            network_default: "direct",
            availability: "available",
            availability_reason_zh: null,
          },
        ],
        sourceViews: async () => {
          sourceViewReads += 1;
          if (retireCalls > 0) {
            postDeclineReconcileReads += 1;
          }
          return serverViews.map((v) => ({ ...v }));
        },
        retireSourceView: async () => {
          retireCalls += 1;
          // Simulate backend declining retirement because a concurrent request became pending/newer.
          return false;
        },
        batchPage: async (batchId, revision, page, pageSize) => ({
          batch_id: batchId,
          revision,
          page,
          page_size: pageSize,
          total_count: 1,
          items: [
            {
              ...storeItem(1),
              item_id: batchId === "batch-nisar-newer" ? "nisar-new-scene" : "nisar-old-14d-scene",
              display_name:
                batchId === "batch-nisar-newer" ? "nisar-new-scene" : "nisar-old-14d-scene",
            },
          ],
          rows: [],
        }),
      },
    },
  });

  const originalScrollIntoView = HTMLElement.prototype.scrollIntoView;
  HTMLElement.prototype.scrollIntoView = () => {};
  try {
    window.location.hash = "#/workbench";
    const rendered = render(<DesktopWorkbench dark={false} onToggleDark={() => {}} />);
    await waitFor(() =>
      assert.ok(rendered.container.querySelector('[data-scene-id="nisar-old-14d-scene"]')),
    );
    assert.ok(rendered.getByTestId("stale-batch-banner"));

    // Start non-batch NISAR search; while in flight, a newer/pending unified state lands on backend.
    fireEvent.click(rendered.getByRole("button", { name: "检索", exact: true }));
    await waitFor(() => assert.ok(sourceViewReads >= 1));
    serverViews = [
      {
        resource_id: nisarResourceId,
        batch_id: "batch-nisar-newer",
        revision: 0,
        item_count: 1,
        searched_at: freshAt,
        pending_request_id: "req-concurrent-pending",
        last_error: null,
      },
    ];

    queryDeferred.resolve({
      ok: true,
      dataset: "nisar_products",
      count: 1,
      items: [
        {
          id: "NISAR_L1_PR_RSLC_RACE_001",
          title: "NISAR_L1_PR_RSLC_RACE_001",
          datetime: "2026-12-10T00:00:00Z",
          product_level: "RSLC",
          product_type: "NISAR_RSLC",
          release_tier: "validated",
          short_name: "NISAR_L1_RSLC_V1",
          collection_concept_id: "C3622236985-ASF",
          href: "https://nisar.asf.earthdatacloud.nasa.gov/NISAR/NISAR_L1_PR_RSLC_RACE_001.h5",
          size_bytes: 26_000_000_000,
          bbox: [94.8, 29.4, 95.0, 29.6],
        },
      ],
    });

    await waitFor(() =>
      assert.ok(rendered.container.querySelector('[data-scene-id="NISAR_L1_PR_RSLC_RACE_001"]')),
    );
    await waitFor(() => assert.equal(retireCalls, 1));
    // Declined retirement (false) triggers guarded fresh sourceViews reconcile, NOT error UI.
    await waitFor(() => assert.ok(postDeclineReconcileReads >= 1));
    searchActiveNoticeTextCount = rendered.queryAllByText(/操作未能完成/).length;
    assert.equal(searchActiveNoticeTextCount, 0);
    assert.equal(rendered.queryByTestId("stale-batch-banner"), null);

    // Simulate the concurrent pending search subsequently cancelling cleanly on backend,
    // leaving batch-nisar-newer without pending_request_id, then switch tabs to confirm
    // clearedSourceBatches was not left blocking reconciliation with authoritative backend state.
    serverViews = [
      {
        resource_id: nisarResourceId,
        batch_id: "batch-nisar-newer",
        revision: 0,
        item_count: 1,
        searched_at: freshAt,
        pending_request_id: null,
        last_error: null,
      },
    ];
    fireEvent.click(rendered.getByTestId("rail-nav-downloads"));
    await waitFor(() => assert.ok(rendered.getByRole("heading", { name: "下载中心" })));
    fireEvent.click(rendered.getByTestId("rail-nav-workbench"));
    await waitFor(() => assert.ok(rendered.getByTestId("manual-workbench")));
    assert.ok(rendered.container.querySelector('[data-scene-id="NISAR_L1_PR_RSLC_RACE_001"]'));
    assert.equal(rendered.queryByTestId("stale-batch-banner"), null);
  } finally {
    HTMLElement.prototype.scrollIntoView = originalScrollIntoView;
  }
});

test("source switch during pending retireSourceView discards late dedicated-geodata row states and raster overlay", async () => {
  const nisarResourceId = "science.nisar.l.rslc.provisional.v1";
  const targetResourceId = RESOURCE_ID;
  const sharedSceneId = "SHARED_RACE_SCENE_DEDICATED";
  const fourteenDaysAgo = new Date(Date.now() - 14 * 24 * 60 * 60 * 1000).toISOString();
  const freshAt = new Date().toISOString();
  const sampleDataUrl =
    "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
  const base = createWorkbenchTestDesktopShellBridge();
  const retireDeferred = deferred<boolean>();
  let retireStarted = false;
  let dedicatedCalled = false;

  window.localStorage.setItem("eostage.workbench.activeResourceId", nisarResourceId);
  updateWorkbenchToolOptions({
    nisarProductLevel: "RSLC",
    nisarReleaseTiers: ["validated"],
  });

  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      desktopActiveResourceGet: async () => nisarResourceId,
      getWorkingAoi: async () => ({
        source_kind: "drawn",
        geometry: {
          type: "Polygon",
          coordinates: [[[94.8, 29.4], [95.0, 29.4], [95.0, 29.6], [94.8, 29.6], [94.8, 29.4]]],
        },
        bbox: { west: 94.8, south: 29.4, east: 95.0, north: 29.6 },
        crs: "EPSG:4326",
        display_name: "派镇, 米林市, 林芝市",
      }),
      getSarDownloadPolicySettings: async () => ({
        mode: "manual",
        max_concurrent_items: 3,
        organize_by_product: true,
        default_output_root: "D:\\ScenePort\\default",
      }),
      openGeodataQuery: async (req: Record<string, unknown>) => {
        if (req.dataset !== "nisar_products") {
          return base.application.openGeodataQuery(req as never);
        }
        dedicatedCalled = true;
        return {
          ok: true,
          dataset: "nisar_products",
          count: 1,
          preview_data_url: sampleDataUrl,
          bbox: [94.8, 29.4, 95.0, 29.6],
          items: [
            {
              id: sharedSceneId,
              title: sharedSceneId,
              datetime: "2026-12-10T00:00:00Z",
              product_level: "RSLC",
              product_type: "NISAR_RSLC",
              release_tier: "validated",
              short_name: "NISAR_L1_RSLC_V1",
              collection_concept_id: "C3622236985-ASF",
              href: "https://nisar.asf.earthdatacloud.nasa.gov/NISAR/SHARED_RACE_SCENE_DEDICATED.h5",
              size_bytes: 26_000_000_000,
              bbox: [94.8, 29.4, 95.0, 29.6],
              already_downloaded: true,
              task_recorded: true,
              task_id: "task-nisar-late",
            },
          ],
        };
      },
      unified: {
        ...base.application.unified,
        listSources: async () => [
          {
            resource_id: nisarResourceId,
            group_id: "nisar",
            display_name_zh: "NISAR L 波段 SAR",
            family: "sar",
            search_mode: "sar",
            filter_schema_id: null,
            filter_schema_revision: null,
            result_cap: 250,
            accounts: ["earthdata"],
            network_default: "direct",
            availability: "available",
            availability_reason_zh: null,
          },
          source(),
        ],
        sourceViews: async () => [
          {
            resource_id: nisarResourceId,
            batch_id: "batch-nisar-14d",
            revision: 0,
            item_count: 1,
            searched_at: fourteenDaysAgo,
            pending_request_id: null,
            last_error: null,
          },
          view("batch-s1-fresh", freshAt),
        ],
        retireSourceView: async () => {
          retireStarted = true;
          return retireDeferred.promise;
        },
        batchPage: async (batchId, revision, page, pageSize) => {
          if (batchId === "batch-s1-fresh") {
            return {
              batch_id: batchId,
              revision,
              page,
              page_size: pageSize,
              total_count: 1,
              items: [
                {
                  ...storeItem(1),
                  item_id: sharedSceneId,
                  display_name: sharedSceneId,
                },
              ],
              rows: [
                {
                  item_id: sharedSceneId,
                  task_id: "task-s1-failed",
                  task_status: "failed",
                  item_status: "failed",
                  actions: [],
                },
              ],
            };
          }
          return {
            batch_id: batchId,
            revision,
            page,
            page_size: pageSize,
            total_count: 1,
            items: [
              {
                ...storeItem(1),
                item_id: "nisar-old-14d-scene",
                display_name: "nisar-old-14d-scene",
              },
            ],
            rows: [],
          };
        },
      },
    },
  });

  const originalScrollIntoView = HTMLElement.prototype.scrollIntoView;
  HTMLElement.prototype.scrollIntoView = () => {};
  try {
    window.location.hash = "#/workbench";
    const rendered = render(<DesktopWorkbench dark={false} onToggleDark={() => {}} />);
    await waitFor(() =>
      assert.ok(rendered.container.querySelector('[data-scene-id="nisar-old-14d-scene"]')),
    );

    fireEvent.click(rendered.getByRole("button", { name: "检索", exact: true }));
    await waitFor(() => {
      assert.equal(dedicatedCalled, true);
      assert.ok(rendered.container.querySelector(`[data-scene-id="${sharedSceneId}"]`));
      assert.equal(retireStarted, true);
    });
    assert.equal(rendered.queryByTestId("btn-toggle-geodata-raster-overlay"), null);

    // Switch source while retireSourceView is still pending.
    fireEvent.change(rendered.getByLabelText("来源"), {
      target: { value: targetResourceId },
    });
    await waitFor(() => {
      const row = rendered.container.querySelector(`[data-scene-id="${sharedSceneId}"]`) as HTMLElement | null;
      assert.ok(row !== null);
      assert.ok(within(row).queryByText("失败") !== null);
    });
    assert.equal(rendered.queryByTestId("btn-toggle-geodata-raster-overlay"), null);

    // Late retirement resolves after source switch: must NOT overwrite row state or mount overlay.
    await act(async () => {
      retireDeferred.resolve(true);
      await new Promise((resolve) => setTimeout(resolve, 60));
    });

    const rowAfter = rendered.container.querySelector(`[data-scene-id="${sharedSceneId}"]`) as HTMLElement | null;
    assert.ok(rowAfter !== null);
    assert.ok(within(rowAfter).queryByText("失败") !== null);
    assert.equal(within(rowAfter).queryByText("已完成"), null);
    assert.equal(rendered.queryByTestId("btn-toggle-geodata-raster-overlay"), null);
  } finally {
    HTMLElement.prototype.scrollIntoView = originalScrollIntoView;
  }
});

test("source switch during pending retireSourceView discards late GEE catalog row states and raster overlay", async () => {
  const geeResourceId = "science.gee.catalog.v1";
  const targetResourceId = RESOURCE_ID;
  const sharedSceneId = "SHARED_RACE_SCENE_GEE";
  const fourteenDaysAgo = new Date(Date.now() - 14 * 24 * 60 * 60 * 1000).toISOString();
  const freshAt = new Date().toISOString();
  const sampleDataUrl =
    "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
  const base = createWorkbenchTestDesktopShellBridge();
  const retireDeferred = deferred<boolean>();
  let retireStarted = false;
  let geeCatalogCalled = false;

  window.localStorage.setItem("eostage.workbench.activeResourceId", geeResourceId);
  updateWorkbenchToolOptions({
    geeAssetId: "COPERNICUS/DEM/GLO30",
    geeSelectedPresetId: geeResourceId,
  });

  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      desktopActiveResourceGet: async () => geeResourceId,
      getWorkingAoi: async () => ({
        source_kind: "drawn",
        geometry: {
          type: "Polygon",
          coordinates: [[[94.8, 29.4], [95.0, 29.4], [95.0, 29.6], [94.8, 29.6], [94.8, 29.4]]],
        },
        bbox: { west: 94.8, south: 29.4, east: 95.0, north: 29.6 },
        crs: "EPSG:4326",
        display_name: "派镇, 米林市, 林芝市",
      }),
      getSarDownloadPolicySettings: async () => ({
        mode: "manual",
        max_concurrent_items: 3,
        organize_by_product: true,
        default_output_root: "D:\\ScenePort\\default",
      }),
      openGeodataQuery: async (req: Record<string, unknown>) => {
        if (req.dataset === "gee_account_status") {
          return { ok: true, configured: true };
        }
        if (req.dataset !== "gee_catalog") {
          return base.application.openGeodataQuery(req as never);
        }
        geeCatalogCalled = true;
        return {
          ok: true,
          dataset: "gee_catalog",
          count: 1,
          preview_data_url: sampleDataUrl,
          bbox: [94.8, 29.4, 95.0, 29.6],
          items: [
            {
              id: sharedSceneId,
              title: sharedSceneId,
              datetime: "2026-12-10T00:00:00Z",
              bbox: [94.8, 29.4, 95.0, 29.6],
              already_downloaded: true,
              task_recorded: true,
              task_id: "task-gee-late",
            },
          ],
        };
      },
      unified: {
        ...base.application.unified,
        listSources: async () => [
          {
            resource_id: geeResourceId,
            group_id: "gee",
            display_name_zh: "Google Earth Engine",
            family: "gee",
            search_mode: "sar",
            filter_schema_id: null,
            filter_schema_revision: null,
            result_cap: 100,
            accounts: [],
            network_default: "direct",
            availability: "available",
            availability_reason_zh: null,
          },
          source(),
        ],
        sourceViews: async () => [
          {
            resource_id: geeResourceId,
            batch_id: "batch-gee-14d",
            revision: 0,
            item_count: 1,
            searched_at: fourteenDaysAgo,
            pending_request_id: null,
            last_error: null,
          },
          view("batch-s1-fresh", freshAt),
        ],
        retireSourceView: async () => {
          retireStarted = true;
          return retireDeferred.promise;
        },
        batchPage: async (batchId, revision, page, pageSize) => {
          if (batchId === "batch-s1-fresh") {
            return {
              batch_id: batchId,
              revision,
              page,
              page_size: pageSize,
              total_count: 1,
              items: [
                {
                  ...storeItem(1),
                  item_id: sharedSceneId,
                  display_name: sharedSceneId,
                },
              ],
              rows: [
                {
                  item_id: sharedSceneId,
                  task_id: "task-s1-failed",
                  task_status: "failed",
                  item_status: "failed",
                  actions: [],
                },
              ],
            };
          }
          return {
            batch_id: batchId,
            revision,
            page,
            page_size: pageSize,
            total_count: 1,
            items: [
              {
                ...storeItem(1),
                item_id: "gee-old-14d-scene",
                display_name: "gee-old-14d-scene",
              },
            ],
            rows: [],
          };
        },
      },
    },
  });

  const originalScrollIntoView = HTMLElement.prototype.scrollIntoView;
  HTMLElement.prototype.scrollIntoView = () => {};
  try {
    window.location.hash = "#/workbench";
    const rendered = render(<DesktopWorkbench dark={false} onToggleDark={() => {}} />);
    await waitFor(() =>
      assert.ok(rendered.container.querySelector('[data-scene-id="gee-old-14d-scene"]')),
    );

    const startBtn = rendered.getByTestId("btn-start-search") as HTMLButtonElement;
    fireEvent.click(startBtn);
    await waitFor(() => {
      assert.equal(geeCatalogCalled, true);
      assert.ok(rendered.container.querySelector(`[data-scene-id="${sharedSceneId}"]`));
      assert.equal(retireStarted, true);
    });
    assert.equal(rendered.queryByTestId("btn-toggle-geodata-raster-overlay"), null);

    // Switch source while retireSourceView is still pending.
    fireEvent.change(rendered.getByLabelText("来源"), {
      target: { value: targetResourceId },
    });
    await waitFor(() => {
      const row = rendered.container.querySelector(`[data-scene-id="${sharedSceneId}"]`) as HTMLElement | null;
      assert.ok(row !== null);
      assert.ok(within(row).queryByText("失败") !== null);
    });
    assert.equal(rendered.queryByTestId("btn-toggle-geodata-raster-overlay"), null);

    // Late retirement resolves after source switch: must NOT overwrite row state or mount overlay.
    await act(async () => {
      retireDeferred.resolve(true);
      await new Promise((resolve) => setTimeout(resolve, 60));
    });

    const rowAfter = rendered.container.querySelector(`[data-scene-id="${sharedSceneId}"]`) as HTMLElement | null;
    assert.ok(rowAfter !== null);
    assert.ok(within(rowAfter).queryByText("失败") !== null);
    assert.equal(within(rowAfter).queryByText("已完成"), null);
    assert.equal(rendered.queryByTestId("btn-toggle-geodata-raster-overlay"), null);
  } finally {
    updateWorkbenchToolOptions({ selectedProviders: {} });
    HTMLElement.prototype.scrollIntoView = originalScrollIntoView;
  }
});

test("Round-1 Finding 2: dedicated search failure clears stale previous foreground rows", async () => {
  cleanup();
  const originalScrollIntoView = HTMLElement.prototype.scrollIntoView;
  HTMLElement.prototype.scrollIntoView = () => {};
  const staleSceneId = "NISAR_L1_PR_RSLC_STALE_BEFORE_FAIL";
  const nisarResourceId = "science.nisar.l.rslc.provisional.v1";
  const aoi = {
    type: "Polygon",
    coordinates: [[[114, 30], [115, 30], [115, 31], [114, 31], [114, 30]]],
  };
  let openGeodataCalled = false;
  try {
    const base = createWorkbenchTestDesktopShellBridge();
    window.localStorage.clear();
    window.localStorage.setItem("eostage.workbench.activeResourceId", nisarResourceId);
    updateWorkbenchToolOptions({ nisarProductLevel: "RSLC", nisarReleaseTiers: ["validated"] });
    registerTestDesktopShellBridge({
      ...base,
      application: {
        ...base.application,
        desktopActiveResourceGet: async () => nisarResourceId,
        getWorkingAoi: async () => ({
          source_kind: "drawn",
          geometry: aoi,
          bbox: { west: 114, south: 30, east: 115, north: 31 },
          crs: "EPSG:4326",
          display_name: "Test AOI",
        }),
        openGeodataQuery: async () => {
          openGeodataCalled = true;
          return { ok: false, error: "Upstream 503 failure", items: [] };
        },
        unified: {
          ...base.application.unified,
          listSources: async () => [
            {
              resource_id: nisarResourceId,
              group_id: "sar",
              display_name_zh: "NISAR L波段 RSLC",
              family: "sar",
              search_mode: "sar",
              filter_schema_id: null,
              filter_schema_revision: null,
              result_cap: 250,
              accounts: ["earthdata"],
              network_default: "direct",
              availability: "available",
              availability_reason_zh: null,
            },
          ],
          sourceViews: async () => [
            {
              resource_id: nisarResourceId,
              batch_id: "batch-stale-nisar",
              revision: 0,
              item_count: 1,
              searched_at: new Date().toISOString(),
              pending_request_id: null,
              last_error: null,
            },
          ],
          batchPage: async (batchId: string, revision: number, page: number, pageSize: number) => ({
            batch_id: batchId,
            revision,
            page,
            page_size: pageSize,
            total_count: 1,
            loaded_count: 1,
            state: "complete",
            items: [
              {
                item_id: staleSceneId,
                provider_id: "asf.nasa.earthdata",
                display_name: staleSceneId,
                acquisition_datetime: "2026-12-10T00:00:00Z",
                footprint_geojson: aoi,
                metadata: { platform: "NISAR", product_type: "RSLC", release_tier: "validated" },
                payload: {},
              },
            ],
            rows: [],
          }),
          retireSourceView: async () => true,
          recordSourceViewBatch: async () => null,
        },
      },
    } as never);

    window.location.hash = "#/workbench";
    const rendered = render(<DesktopWorkbench dark={false} onToggleDark={() => {}} />);
    await waitFor(() =>
      assert.ok(rendered.container.querySelector(`[data-scene-id="${staleSceneId}"]`) !== null),
    );

    fireEvent.click(rendered.getByTestId("btn-start-search") as HTMLButtonElement);
    await waitFor(() => {
      assert.equal(openGeodataCalled, true);
      assert.ok(rendered.container.querySelector(`[data-scene-id="${staleSceneId}"]`) === null);
    });
  } finally {
    updateWorkbenchToolOptions({ selectedProviders: {} });
    HTMLElement.prototype.scrollIntoView = originalScrollIntoView;
  }
});

test("Round-2 Finding 2: declined recordSourceViewBatch keeps retained view state without falsely marking persisted", async () => {
  cleanup();
  const originalScrollIntoView = HTMLElement.prototype.scrollIntoView;
  HTMLElement.prototype.scrollIntoView = () => {};
  const nisarResourceId = "science.nisar.l.rslc.provisional.v1";
  const retainedBatchId = "batch-retained-nisar";
  const priorSceneId =
    "NISAR_L1_PR_RSLC_037_155_A_012_2005_DHDH_A_20261201T223104_20261201T223138_P05036_N_F_J_001";
  const freshSceneId =
    "NISAR_L1_PR_RSLC_037_155_A_013_2005_DHDH_A_20261209T223104_20261209T223138_P05036_N_F_J_001";
  const aoi = {
    type: "Polygon",
    coordinates: [
      [
        [100.0, 30.0],
        [101.0, 30.0],
        [101.0, 31.0],
        [100.0, 31.0],
        [100.0, 30.0],
      ],
    ],
  };
  let recordCalls = 0;
  let retireCalls = 0;
  let sourceViewsCalls = 0;
  let openGeodataCalled = false;
  let capturedExpectedBatchId: string | null | undefined;
  const base = createWorkbenchTestDesktopShellBridge();
  try {
    window.localStorage.clear();
    window.localStorage.setItem("eostage.workbench.activeResourceId", nisarResourceId);
    updateWorkbenchToolOptions({
      nisarProductLevel: "RSLC",
      nisarReleaseTiers: ["validated"],
      selectedProviders: { [nisarResourceId]: "asf.nasa.earthdata" },
    });
    registerTestDesktopShellBridge({
      ...base,
      application: {
        ...base.application,
        desktopActiveResourceGet: async () => nisarResourceId,
        getWorkingAoi: async () => ({
          source_kind: "drawn",
          geometry: aoi,
          bbox: { west: 100.0, south: 30.0, east: 101.0, north: 31.0 },
          crs: "EPSG:4326",
          display_name: "Test AOI",
        }),
        openGeodataQuery: async () => {
          openGeodataCalled = true;
          return {
            ok: true,
            total: 1,
            items: [
              {
                id: freshSceneId,
                name: freshSceneId,
                provider: "ASF",
                dataset: "NISAR_L1_RSLC",
                acquisition_time: "2026-12-09T22:31:04Z",
                geometry: aoi,
                native_metadata: { platform: "NISAR", product_type: "RSLC", release_tier: "validated" },
              },
            ],
          };
        },
        unified: {
          ...base.application.unified,
          listSources: async () => [
            {
              resource_id: nisarResourceId,
              group_id: "sar",
              display_name_zh: "NISAR L波段 RSLC",
              family: "sar",
              search_mode: "sar",
              filter_schema_id: null,
              filter_schema_revision: null,
              result_cap: 250,
              accounts: ["earthdata"],
              network_default: "direct",
              availability: "available",
              availability_reason_zh: null,
            },
          ],
          sourceViews: async () => {
            sourceViewsCalls += 1;
            return [
              {
                resource_id: nisarResourceId,
                batch_id: retainedBatchId,
                revision: 0,
                item_count: 1,
                searched_at: new Date().toISOString(),
                pending_request_id: null,
                last_error: null,
              },
            ];
          },
          batchPage: async (batchId: string, revision: number, page: number, pageSize: number) => ({
            batch_id: batchId,
            revision,
            page,
            page_size: pageSize,
            total_count: 1,
            loaded_count: 1,
            state: "complete",
            items: [
              {
                item_id: priorSceneId,
                provider_id: "asf.nasa.earthdata",
                display_name: priorSceneId,
                acquisition_datetime: "2026-12-01T22:31:04Z",
                footprint_geojson: aoi,
                metadata: { platform: "NISAR", product_type: "RSLC", release_tier: "validated" },
                payload: {},
              },
            ],
            rows: [],
          }),
          retireSourceView: async () => {
            retireCalls += 1;
            return true;
          },
          // Simulate backend declining the write: expected-A mismatch returning an
          // unseen retained batch B with item_count <= submitted count.
          recordSourceViewBatch: async (req: { expected_batch_id?: string | null }) => {
            recordCalls += 1;
            capturedExpectedBatchId = req.expected_batch_id;
            return {
              view: {
                resource_id: nisarResourceId,
                batch_id: "batch-unseen-retained-b",
                revision: 0,
                item_count: 1,
                searched_at: "2026-12-19T08:00:00Z",
                pending_request_id: null,
                last_error: null,
              },
              persisted: false,
            };
          },
        },
      },
    } as never);

    window.location.hash = "#/workbench";
    const rendered = render(<DesktopWorkbench dark={false} onToggleDark={() => {}} />);
    await waitFor(() =>
      assert.ok(rendered.container.querySelector(`[data-scene-id="${priorSceneId}"]`) !== null),
    );
    assert.ok(sourceViewsCalls >= 1);

    fireEvent.click(rendered.getByTestId("btn-start-search") as HTMLButtonElement);
    await waitFor(() => {
      assert.equal(openGeodataCalled, true);
      assert.equal(recordCalls, 1);
      assert.ok(rendered.container.querySelector(`[data-scene-id="${freshSceneId}"]`) !== null);
    });
    assert.equal(capturedExpectedBatchId, retainedBatchId);
    // Declined save must NOT trigger fallback retirement of the retained batch.
    assert.equal(retireCalls, 0);
  } finally {
    updateWorkbenchToolOptions({ selectedProviders: {} });
    HTMLElement.prototype.scrollIntoView = originalScrollIntoView;
  }
});

test("Round-3 Finding 1b: declined recordSourceViewBatch against retired/null batch never falls through to retire", async () => {
  cleanup();
  const originalScrollIntoView = HTMLElement.prototype.scrollIntoView;
  HTMLElement.prototype.scrollIntoView = () => {};
  const nisarResourceId = "science.nisar.l.rslc.provisional.v1";
  const freshSceneId =
    "NISAR_L1_PR_RSLC_037_155_A_014_2005_DHDH_A_20261209T223104_20261209T223138_P05036_N_F_J_001";
  const aoi = {
    type: "Polygon",
    coordinates: [[[100.0, 30.0], [101.0, 30.0], [101.0, 31.0], [100.0, 31.0], [100.0, 30.0]]],
  };
  let recordCalls = 0;
  let retireCalls = 0;
  const base = createWorkbenchTestDesktopShellBridge();
  try {
    window.localStorage.clear();
    window.localStorage.setItem("eostage.workbench.activeResourceId", nisarResourceId);
    updateWorkbenchToolOptions({
      nisarProductLevel: "RSLC",
      nisarReleaseTiers: ["validated"],
      selectedProviders: { [nisarResourceId]: "asf.nasa.earthdata" },
    });
    registerTestDesktopShellBridge({
      ...base,
      application: {
        ...base.application,
        desktopActiveResourceGet: async () => nisarResourceId,
        getWorkingAoi: async () => ({
          source_kind: "drawn",
          geometry: aoi,
          bbox: { west: 100.0, south: 30.0, east: 101.0, north: 31.0 },
          crs: "EPSG:4326",
          display_name: "Test AOI",
        }),
        openGeodataQuery: async () => ({
          ok: true,
          total: 1,
          items: [
            {
              id: freshSceneId,
              name: freshSceneId,
              provider: "ASF",
              dataset: "NISAR_L1_RSLC",
              acquisition_time: "2026-12-09T22:31:04Z",
              geometry: aoi,
              native_metadata: { platform: "NISAR", product_type: "RSLC", release_tier: "validated" },
            },
          ],
        }),
        unified: {
          ...base.application.unified,
          listSources: async () => [
            {
              resource_id: nisarResourceId,
              group_id: "sar",
              display_name_zh: "NISAR L波段 RSLC",
              family: "sar",
              search_mode: "sar",
              filter_schema_id: null,
              filter_schema_revision: null,
              result_cap: 250,
              accounts: ["earthdata"],
              network_default: "direct",
              availability: "available",
              availability_reason_zh: null,
            },
          ],
          sourceViews: async () => [],
          retireSourceView: async () => {
            retireCalls += 1;
            return true;
          },
          // Declined save against a retired/null batch row.
          recordSourceViewBatch: async () => {
            recordCalls += 1;
            return {
              view: {
                resource_id: nisarResourceId,
                batch_id: null,
                revision: null,
                item_count: 0,
                searched_at: null,
                pending_request_id: null,
                last_error: null,
              },
              persisted: false,
            };
          },
        },
      },
    } as never);

    window.location.hash = "#/workbench";
    const rendered = render(<DesktopWorkbench dark={false} onToggleDark={() => {}} />);
    await waitFor(() => assert.ok(rendered.getByTestId("btn-start-search") !== null));
    fireEvent.click(rendered.getByTestId("btn-start-search") as HTMLButtonElement);
    await waitFor(() => {
      assert.equal(recordCalls, 1);
      assert.ok(rendered.container.querySelector(`[data-scene-id="${freshSceneId}"]`) !== null);
    });
    assert.equal(retireCalls, 0);
  } finally {
    updateWorkbenchToolOptions({ selectedProviders: {} });
    HTMLElement.prototype.scrollIntoView = originalScrollIntoView;
  }
});
