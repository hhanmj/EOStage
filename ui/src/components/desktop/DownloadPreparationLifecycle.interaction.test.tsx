import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React, { useState } from "react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { act, waitFor, within } from "@testing-library/react";
import { registerHooks } from "node:module";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { transformSync } from "esbuild";
import { setCurrentLocale } from "@/i18n";
import {
  DesktopDownloadDrawer,
  PREPARATION_MANUAL_DISMISS_AFTER_MS,
  reconcilePendingPreparations,
  shouldReconcilePendingPreparation,
  upsertFailedPendingPreparation,
  type DesktopPendingDownloadPreparation,
} from "./DesktopDownloadDrawer";
import { createTaskOverviewSource } from "@/shell/api/taskOverviewSource";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
  type DesktopOpticalPreparationProgress,
  type DesktopSentinel2BandBatchTaskResult,
} from "@/lib/desktopShellBridge";
import { createWorkbenchTestDesktopShellBridge } from "../../test-utils/workbenchDesktopBridge";
import { opticalTaskReceiptFixture } from "../../test-utils/optical-task-fixture";
import type {
  ApplicationTask,
  SourceDescriptor,
  SourceView,
  StoreTaskHistoryItem,
  StoreTaskSummary,
} from "@/shell/api/types";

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

const S2_RESOURCE_ID = "science.sentinel-2.l2a.v1";
const WORLDCOVER_RESOURCE_ID = "science.esa.worldcover.v1";
const SAR_RESOURCE_ID = "science.sentinel-1.standard.v1";
const DEFAULT_OUTPUT = "D:\\EOStage\\downloads";

if (typeof window !== "undefined" && typeof window.HTMLElement !== "undefined") {
  window.HTMLElement.prototype.scrollIntoView ??= () => {};
}

test.afterEach(() => {
  cleanup();
  clearTestDesktopShellBridge();
  window.localStorage.clear();
  window.sessionStorage.clear();
  window.location.hash = "";
  setCurrentLocale("zh-CN");
});

function sentinel2Source(): SourceDescriptor {
  return {
    resource_id: S2_RESOURCE_ID,
    group_id: "sentinel-2",
    display_name_zh: "Sentinel-2 L2A",
    family: "optical",
    search_mode: "catalogue_intent",
    filter_schema_id: null,
    filter_schema_revision: null,
    result_cap: 100,
    accounts: [],
    network_default: "direct",
    availability: "available",
    availability_reason_zh: null,
  };
}

function worldCoverSource(): SourceDescriptor {
  return {
    resource_id: WORLDCOVER_RESOURCE_ID,
    group_id: "landcover",
    display_name_zh: "ESA WorldCover",
    family: "optical",
    search_mode: "catalogue_intent",
    filter_schema_id: null,
    filter_schema_revision: null,
    result_cap: 50,
    accounts: [],
    network_default: "direct",
    availability: "available",
    availability_reason_zh: null,
  };
}

function sarSource(): SourceDescriptor {
  return {
    resource_id: SAR_RESOURCE_ID,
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

function sentinel2StoreItem(index: number) {
  const id = `S2A_MSIL2A_20261015T031541_N0511_R118_T48RTN_0${index}`;
  return {
    item_id: id,
    provider_id: "microsoft.planetary-computer",
    display_name: id,
    acquisition_datetime: "2026-10-15T03:15:41Z",
    footprint_geojson: null,
    metadata: {
      logical_dataset: "optical.sentinel-2.l2a",
      product_kind: "optical_scene",
      product_type: "S2MSI2A",
      platform: "Sentinel-2A",
      properties: { "eo:cloud_cover": 3.2 },
    },
    payload: {},
    asset_access: { expected_size_bytes: 750_000_000 },
    execution_policy: null,
  };
}

function makeQueueSummary(overrides: Partial<StoreTaskSummary> & { task_id: string }): StoreTaskSummary {
  const now = new Date().toISOString();
  return {
    batch_id: `sentinel2-bands-batch-${overrides.task_id}`,
    provider_id: "microsoft.planetary-computer",
    dataset_id: "optical.sentinel-2.l2a",
    concurrency: 2,
    task_type: "optical_download",
    created_at: now,
    status: "running",
    revision: 1,
    updated_at: now,
    selected_count: 24,
    delivery_requested_count: 2,
    delivery_rejected_count: 0,
    checked_count: 24,
    active_count: 2,
    paused_count: 0,
    queued_count: 19,
    completed_count: 3,
    failed_count: 0,
    skipped_count: 0,
    cancelled_count: 0,
    terminal_bytes: 43_400_000,
    active_bytes: 0,
    other_bytes: 0,
    transferred_bytes: 43_400_000,
    total_bytes: 1_500_000_000,
    bytes_per_second: 5_200_000,
    output_root: DEFAULT_OUTPUT,
    ...overrides,
  };
}

function makeHistoryItem(overrides: Partial<StoreTaskHistoryItem> & { task_id: string }): StoreTaskHistoryItem {
  const now = new Date().toISOString();
  return {
    ...makeQueueSummary({
      task_id: overrides.task_id,
      batch_id: `ext-batch-${overrides.task_id}`,
      provider_id: "esa-worldcover",
      dataset_id: "esa_worldcover",
      task_type: "external_geodata",
      status: "completed",
      selected_count: 1,
      checked_count: 1,
      active_count: 0,
      queued_count: 0,
      completed_count: 1,
      terminal_bytes: 8_300_000,
      transferred_bytes: 8_300_000,
      total_bytes: 8_300_000,
      output_root: DEFAULT_OUTPUT,
    }),
    archived_at: now,
    ...overrides,
  };
}

test("taskOverviewSource.refreshNow resolves deterministically after 1 trailing fetch without periodic timer starvation", async () => {
  let intervalCallback: (() => void) | null = null;
  const fetchDeferreds: Array<{ resolve: (tasks: ApplicationTask[]) => void }> = [];

  const source = createTaskOverviewSource({
    pollIntervalMs: 1000,
    timers: {
      setInterval: (cb) => {
        intervalCallback = cb;
        return 1;
      },
      clearInterval: () => {
        intervalCallback = null;
      },
    },
    visibility: {
      isHidden: () => false,
      onVisibilityChange: () => () => {},
    },
    fetchTasks: () =>
      new Promise<ApplicationTask[]>((resolve) => {
        fetchDeferreds.push({ resolve });
      }),
  });

  const received: ApplicationTask[][] = [];
  const unsub = source.subscribe((tasks) => received.push(tasks));

  // Cycle 1 started on subscribe
  assert.equal(fetchDeferreds.length, 1);

  // Explicit caller calls refreshNow() while Cycle 1 is still in flight
  let explicitRefreshResolved = false;
  const explicitPromise = source.refreshNow().then(() => {
    explicitRefreshResolved = true;
  });

  // Periodic 1s timer ticks repeatedly while Cycle 1 is slow (>= 1s): must NOT starve explicit caller
  assert.ok(intervalCallback);
  intervalCallback();
  intervalCallback();

  // Complete Cycle 1 -> triggers single trailing Cycle 2
  fetchDeferreds[0].resolve([]);
  await Promise.resolve();
  await Promise.resolve();
  assert.equal(fetchDeferreds.length, 2);
  assert.equal(explicitRefreshResolved, false);

  // Periodic timer ticks again during slow Cycle 2 -> must NOT queue Cycle 3 or block explicitPromise!
  intervalCallback();
  intervalCallback();

  fetchDeferreds[1].resolve([
    {
      task_id: "t-1",
      revision: 1,
      category: "scene_download",
      name: "Sentinel-2 L2A",
      status: "running",
      done_bytes: 100,
    },
  ]);

  await explicitPromise;
  assert.equal(explicitRefreshResolved, true);
  assert.equal(fetchDeferreds.length, 2, "periodic interval ticks during in-flight fetch must not spawn extra trailing fetches");
  assert.equal(received.at(-1)?.[0]?.task_id, "t-1");
  unsub();
});

test("Sentinel-2 batch preparation clears committing card immediately even when taskOverview refresh stalls and stops late observer ticks", async () => {
  const base = createWorkbenchTestDesktopShellBridge();
  const batchId = "s2-batch-01";
  let currentProgress: DesktopOpticalPreparationProgress | null = {
    request_id: "pending",
    phase: "committing",
    requested_count: 2,
    prepared_count: 2,
    admitted_count: 2,
    rejected_count: 0,
  };
  let resolveCreateS2!: (res: DesktopSentinel2BandBatchTaskResult) => void;
  let capturedTaskId = "";
  let stallOverview = false;
  let queue: StoreTaskSummary[] = [];

  registerTestDesktopShellBridge({
    ...base,
    kind: "tauri",
    application: {
      ...base.application,
      desktopActiveResourceGet: async () => S2_RESOURCE_ID,
      coreRestore: async () => {
        const snap = opticalTaskReceiptFixture(
          { task_id: "init", output_root: DEFAULT_OUTPUT, created_at: "2026-12-21T00:00:00Z" },
          "dem-",
          0,
        );
        return {
          ...snap,
          core: {
            ...snap.core,
            workbench: null,
            tasks: [],
          },
        };
      },
      getWorkingAoi: async () => ({
        source_kind: "drawn",
        geometry: {
          type: "Polygon",
          coordinates: [[[102.5, 23.0], [103.5, 23.0], [103.5, 24.0], [102.5, 24.0], [102.5, 23.0]]],
        },
        bbox: { west: 102.5, south: 23.0, east: 103.5, north: 24.0, crs: "EPSG:4326" },
        crs: "EPSG:4326",
        display_name: "Honghe AOI",
      }),
      getSarDownloadPolicySettings: async () => ({
        mode: "manual",
        max_concurrent_items: 2,
        organize_by_product: false,
        default_output_root: DEFAULT_OUTPUT,
      }),
      unified: {
        ...base.application.unified,
        listSources: async () => [sentinel2Source(), sarSource()],
        sourceViews: async (): Promise<SourceView[]> => [
          {
            resource_id: S2_RESOURCE_ID,
            batch_id: batchId,
            revision: 0,
            item_count: 2,
            searched_at: "2026-12-21T00:00:00Z",
            pending_request_id: null,
            last_error: null,
          },
        ],
        batchPage: async () => ({
          batch_id: batchId,
          revision: 0,
          page: 0,
          page_size: 25,
          total_count: 2,
          loaded_count: 2,
          state: "complete" as const,
          items: [sentinel2StoreItem(1), sentinel2StoreItem(2)],
          rows: [],
        }),
        taskOverview: async () => {
          if (stallOverview) {
            return new Promise(() => {});
          }
          return {
            queue,
            history_page: { page_size: 50, has_more: false, next_cursor: null, items: [] },
          };
        },
      },
      opticalPreparationProgress: async (requestId: string) => ({
        ok: true as const,
        progress: currentProgress ? { ...currentProgress, request_id: requestId } : null,
      }),
      createSentinel2BandBatchTask: async (req) => {
        capturedTaskId = req.task_id;
        return new Promise<DesktopSentinel2BandBatchTaskResult>((resolve) => {
          resolveCreateS2 = resolve;
        });
      },
    },
  });

  window.location.hash = "#/workbench";
  const view = render(<DesktopWorkbench dark={false} onToggleDark={() => {}} />);
  await waitFor(() =>
    assert.ok(view.container.querySelector('[data-scene-id="S2A_MSIL2A_20261015T031541_N0511_R118_T48RTN_01"]')),
  );

  // Select both Sentinel-2 scenes and trigger batch download confirmation
  const row1 = view.container.querySelector('[data-scene-id="S2A_MSIL2A_20261015T031541_N0511_R118_T48RTN_01"]')!;
  const row2 = view.container.querySelector('[data-scene-id="S2A_MSIL2A_20261015T031541_N0511_R118_T48RTN_02"]')!;
  fireEvent.click(within(row1 as HTMLElement).getByRole("button", { name: "勾选" }));
  fireEvent.click(within(row2 as HTMLElement).getByRole("button", { name: "勾选" }));

  const batchDownloadBtn = await waitFor(() => {
    const btn = view.getByRole("button", { name: "加入下载队列", exact: true }) as HTMLButtonElement;
    assert.equal(btn.disabled, false, "expected batch download button to be enabled");
    return btn;
  });
  fireEvent.click(batchDownloadBtn);

  const dialog = await view.findByRole("dialog", { name: "确认下载任务" });
  fireEvent.click(within(dialog).getByRole("button", { name: "创建下载任务" }));

  // Modal closes immediately and Download Center renders the committing preparation card
  await waitFor(() => assert.equal(view.queryByRole("dialog", { name: "确认下载任务" }), null));
  await waitFor(() => {
    const prepCard = view.container.querySelector("[data-download-preparation-card]");
    assert.ok(prepCard, "Sentinel-2 preparation card should appear while creating task");
    assert.ok(
      prepCard.textContent?.includes("正在写入队列") || prepCard.textContent?.includes("正在创建下载任务"),
    );
  });
  // Fast normal creation (< 15s) must NOT render premature manual close button on preparing card
  assert.equal(view.queryByTestId("prep-preparing-dismiss-btn"), null);

  // Stall subsequent taskOverview calls (simulating writer contention) BEFORE resolving createSentinel2BandBatchTask
  stallOverview = true;
  assert.ok(capturedTaskId.startsWith("task-ui-"));
  queue = [makeQueueSummary({ task_id: capturedTaskId })];

  const snapshot = opticalTaskReceiptFixture(
    {
      task_id: capturedTaskId,
      output_root: DEFAULT_OUTPUT,
      created_at: new Date().toISOString(),
    },
    "sentinel2-bands-batch-",
    2,
  );
  resolveCreateS2({
    ok: true,
    snapshot,
    admission: {
      requested_count: 2,
      admitted_count: 2,
      rejected_count: 0,
      rejections: [],
    },
  });

  // Preparation card MUST disappear immediately even though stallOverview = true (refreshNow never resolves)!
  await waitFor(() => {
    assert.equal(
      view.container.querySelector("[data-download-preparation-card]"),
      null,
      "Sentinel-2 preparation card must clear immediately without waiting on stalled refreshNow()",
    );
  });

  // Wait > 400ms to prove no late opticalPreparationProgress tick resurrects or leaks the card
  currentProgress = {
    request_id: "late",
    phase: "committing",
    requested_count: 2,
    prepared_count: 2,
    admitted_count: 2,
    rejected_count: 0,
  };
  await new Promise((r) => setTimeout(r, 420));
  assert.equal(view.container.querySelector("[data-download-preparation-card]"), null);
});

test("ESA WorldCover preparation clears cleanly when task finishes directly into history across source switch or stalled refresh", async () => {
  const base = createWorkbenchTestDesktopShellBridge();
  let resolveWorldCoverDownload!: (res: Record<string, unknown>) => void;
  let historyItems: StoreTaskHistoryItem[] = [];
  let stallOverview = false;

  registerTestDesktopShellBridge({
    ...base,
    kind: "tauri",
    application: {
      ...base.application,
      desktopActiveResourceGet: async () => WORLDCOVER_RESOURCE_ID,
      coreRestore: async () => {
        const snap = opticalTaskReceiptFixture(
          { task_id: "init", output_root: DEFAULT_OUTPUT, created_at: "2026-12-21T00:00:00Z" },
          "dem-",
          0,
        );
        return {
          ...snap,
          core: {
            ...snap.core,
            workbench: null,
            tasks: [],
          },
        };
      },
      getWorkingAoi: async () => ({
        source_kind: "drawn",
        geometry: {
          type: "Polygon",
          coordinates: [
            [
              [103.7, 1.25],
              [104.0, 1.25],
              [104.0, 1.45],
              [103.7, 1.45],
              [103.7, 1.25],
            ],
          ],
        },
        bbox: { west: 103.7, south: 1.25, east: 104.0, north: 1.45, crs: "EPSG:4326" },
        crs: "EPSG:4326",
        display_name: "Singapore AOI",
      }),
      getSarDownloadPolicySettings: async () => ({
        mode: "manual",
        max_concurrent_items: 2,
        organize_by_product: false,
        default_output_root: DEFAULT_OUTPUT,
      }),
      unified: {
        ...base.application.unified,
        listSources: async () => [worldCoverSource(), sarSource()],
        sourceViews: async () => [],
        recordSourceViewBatch: async (resourceId, _providerId, _aoiName, _aoiGeo, _query, items) => ({
          view: {
            resource_id: resourceId,
            batch_id: `nonbatch-${resourceId}`,
            revision: 0,
            item_count: items.length,
            searched_at: new Date().toISOString(),
            pending_request_id: null,
            last_error: null,
          },
          retired_task_ids: [],
        }),
        taskOverview: async () => {
          if (stallOverview) {
            return new Promise(() => {});
          }
          return {
            queue: [],
            history_page: {
              page_size: 50,
              has_more: false,
              next_cursor: null,
              items: historyItems,
            },
          };
        },
      },
      openGeodataQuery: async (request: Record<string, unknown>) => {
        const kw = String(request.keyword ?? "");
        if (kw.endsWith("|download") || kw === "download") {
          return new Promise((resolve) => {
            resolveWorldCoverDownload = resolve;
          });
        }
        return {
          ok: true,
          dataset: "esa_worldcover",
          count: 1,
          items: [
            {
              id: "ESA_WorldCover_10m_2021_v200_N00E102_Map",
              title: "ESA_WorldCover_10m_2021_v200_N00E102_Map.tif",
              datetime: "2021-01-01T00:00:00Z",
              bbox: [102.0, 0.0, 105.0, 3.0],
              size_bytes: 8_300_000,
              downloadable: true,
            },
          ],
        };
      },
    },
  });

  window.location.hash = "#/workbench";
  const view = render(<DesktopWorkbench dark={false} onToggleDark={() => {}} />);
  await waitFor(() => assert.ok(view.getByTestId("manual-workbench")));

  // Trigger WorldCover search so 1 tile row is listed
  const searchBtn = await waitFor(() => {
    const btn = view.getByTestId("btn-start-search") as HTMLButtonElement;
    assert.equal(btn.disabled, false, "expected btn-start-search to be enabled once working AOI loads");
    return btn;
  });
  fireEvent.click(searchBtn);

  const wcRow = await waitFor(() => {
    const el = view.container.querySelector(
      '[data-scene-id="ESA_WorldCover_10m_2021_v200_N00E102_Map"]',
    );
    assert.ok(el, "expected ESA WorldCover result row");
    return el as HTMLElement;
  });

  // Click row Download -> Confirm in modal
  fireEvent.click(within(wcRow).getByRole("button", { name: "下载", exact: true }));
  const dialog = await view.findByRole("dialog", { name: "确认下载任务" });
  fireEvent.click(within(dialog).getByRole("button", { name: "创建下载任务" }));

  await waitFor(() => {
    const prepCard = view.container.querySelector("[data-download-preparation-card]");
    assert.ok(prepCard, "ESA WorldCover preparation card must appear immediately");
    assert.ok(prepCard.textContent?.includes("WorldCover"));
  });

  // Navigate to full Download Center page while openGeodataQuery is still downloading
  window.location.hash = "#/downloads";
  window.dispatchEvent(new window.Event("hashchange"));

  // Simulate backend recording completed WorldCover task into history while subsequent refreshNow stalls
  historyItems = [makeHistoryItem({ task_id: "ext-worldcover-task-01" })];
  stallOverview = true;
  resolveWorldCoverDownload({
    ok: true,
    dataset: "esa_worldcover",
    downloaded_file: `${DEFAULT_OUTPUT}\\ESA_WorldCover_10m_2021_v200_N00E102_Map.tif`,
    downloaded_bytes: 8_300_000,
    task_recorded: true,
    task_id: "ext-worldcover-task-01",
    task_revision: 1,
    output_root: DEFAULT_OUTPUT,
    items: [
      {
        id: "ESA_WorldCover_10m_2021_v200_N00E102_Map",
        datetime: "2021-01-01T00:00:00Z",
      },
    ],
  });

  // Ghost preparation card MUST be removed immediately (neither stuck spinning nor marked failed!)
  await waitFor(() => {
    assert.equal(
      view.container.querySelector("[data-download-preparation-card]"),
      null,
      "ESA WorldCover preparation card must clear immediately once download task is recorded",
    );
  });
  assert.equal(view.queryByTestId("prep-retry-btn"), null);
});

test("Task-appearance reconciliation clears in-flight preparing cards when matching queue/history task arrives, preserves failed cards, and exposes >=15s manual close escape hatch", async () => {
  const createdAtMs = Date.now();
  const s2Prep: DesktopPendingDownloadPreparation = {
    id: "prep-batch-s2",
    title: "Sentinel-2",
    count: 2,
    preparedCount: 2,
    phase: "committing",
    outputRoot: "D:\\Data\\S2\\",
    status: "preparing",
    createdAtMs,
    createdTaskId: "task-ui-s2-exact",
    resourceId: S2_RESOURCE_ID,
  };
  const wcPrep: DesktopPendingDownloadPreparation = {
    id: "prep-geodata-wc",
    title: "ESA WorldCover 全球 10 米土地利用分类",
    count: 1,
    outputRoot: "D:/Data/WorldCover",
    status: "preparing",
    createdAtMs,
    resourceId: WORLDCOVER_RESOURCE_ID,
  };
  const failedPrep: DesktopPendingDownloadPreparation = {
    id: "prep-failed-s1",
    title: "Sentinel-1",
    count: 1,
    outputRoot: "D:/Data/S1",
    status: "failed",
    createdAtMs,
    createdTaskId: "task-ui-s1",
    resourceId: SAR_RESOURCE_ID,
    error: "Earthdata 认证失败",
  };

  // 1. Exact createdTaskId matches active queue task
  assert.equal(
    shouldReconcilePendingPreparation(s2Prep, [
      {
        task_id: "task-ui-s2-exact",
        revision: 1,
        category: "scene_download",
        name: "Sentinel-2 L2A (2个产品)",
        dataset: "optical.sentinel-2.l2a",
        status: "running",
        done_bytes: 43_400_000,
        output_dir: "d:\\data\\s2",
        created_at: new Date(createdAtMs + 200).toISOString(),
      },
    ]),
    true,
  );

  // 2. ESA WorldCover matches completed history task by timestamp + normalized outputRoot + dataset family
  assert.equal(
    shouldReconcilePendingPreparation(wcPrep, [
      {
        task_id: "ext-wc-history-99",
        revision: 1,
        category: "scene_download",
        name: "ESA WorldCover 土地覆盖",
        dataset: "esa_worldcover",
        status: "completed",
        done_bytes: 8_300_000,
        output_dir: "D:\\Data\\WorldCover\\",
        created_at: new Date(createdAtMs + 500).toISOString(),
      },
    ]),
    true,
  );

  // 3. Old pre-existing history task from 10 minutes earlier must NOT falsely reconcile a brand-new preparation
  assert.equal(
    shouldReconcilePendingPreparation(wcPrep, [
      {
        task_id: "ext-wc-old",
        revision: 1,
        category: "scene_download",
        name: "ESA WorldCover 土地覆盖",
        dataset: "esa_worldcover",
        status: "completed",
        done_bytes: 8_300_000,
        output_dir: "D:\\Data\\WorldCover",
        created_at: new Date(createdAtMs - 600_000).toISOString(),
      },
    ]),
    false,
  );

  // 4. Failed card is NEVER auto-dismissed by task reconciliation
  assert.equal(
    shouldReconcilePendingPreparation(failedPrep, [
      {
        task_id: "task-ui-s1",
        revision: 1,
        category: "scene_download",
        name: "Sentinel-1",
        dataset: "sentinel-1.slc",
        status: "running",
        done_bytes: 0,
        output_dir: "D:/Data/S1",
        created_at: new Date(createdAtMs).toISOString(),
      },
    ]),
    false,
  );

  // 5. UI Drawer test: <15s preparing card has no close button; >=15s preparing card exposes manual close; failed card keeps Retry + Close
  let retried = 0;
  function DrawerHarness({ initial }: { initial: DesktopPendingDownloadPreparation[] }) {
    const [preps, setPreps] = useState(initial);
    return (
      <DesktopDownloadDrawer
        open={true}
        variant="page"
        harnessData={[]}
        pendingPreparations={preps}
        onDismissPreparation={(id) => setPreps((prev) => prev.filter((p) => p.id !== id))}
      />
    );
  }

  const freshView = render(
    <DrawerHarness
      initial={[
        {
          id: "prep-fast",
          title: "Sentinel-2",
          count: 2,
          outputRoot: DEFAULT_OUTPUT,
          status: "preparing",
          createdAtMs: Date.now(),
        },
      ]}
    />,
  );
  assert.equal(
    freshView.queryByTestId("prep-preparing-dismiss-btn"),
    null,
    "fast (<15s) preparing card must not show premature close button",
  );
  cleanup();

  const staleAndFailedView = render(
    <DrawerHarness
      initial={[
        {
          id: "prep-long-running",
          title: "ESA WorldCover 全球 10 米土地利用分类",
          count: 1,
          outputRoot: DEFAULT_OUTPUT,
          status: "preparing",
          createdAtMs: Date.now() - (PREPARATION_MANUAL_DISMISS_AFTER_MS + 1_000),
        },
        {
          ...failedPrep,
          onRetry: () => {
            retried += 1;
          },
        },
      ]}
    />,
  );

  // Stale preparing card exposes manual dismiss escape hatch and removes cleanly when clicked
  const manualDismissBtn = staleAndFailedView.getByTestId("prep-preparing-dismiss-btn");
  act(() => {
    fireEvent.click(manualDismissBtn);
  });
  assert.equal(
    staleAndFailedView.container.querySelector('[data-download-preparation-card="prep-long-running"]'),
    null,
  );

  // Failed card remains visible with error message, Retry button, and Close button
  const failedCard = staleAndFailedView.container.querySelector(
    '[data-download-preparation-card="prep-failed-s1"]',
  ) as HTMLElement | null;
  assert.ok(failedCard, "failed preparation card must stay visible");
  assert.ok(failedCard.textContent?.includes("Earthdata 认证失败"));
  fireEvent.click(within(failedCard).getByTestId("prep-retry-btn"));
  assert.equal(retried, 1);
  fireEvent.click(within(failedCard).getByRole("button", { name: "关闭" }));
  assert.equal(
    staleAndFailedView.container.querySelector('[data-download-preparation-card="prep-failed-s1"]'),
    null,
  );
});

test("Preparation correlation never falls through mismatched createdTaskId or sourceBatchId, excludes baseline tasks, and claims each new task at most once", () => {
  const nowMs = Date.now();
  const sameRootFamilyTask: ApplicationTask = {
    task_id: "task-other-s2",
    batch_id: "batch-other",
    revision: 1,
    category: "scene_download",
    name: "Sentinel-2 L2A",
    dataset: "optical.sentinel-2.l2a",
    status: "running",
    done_bytes: 0,
    output_dir: DEFAULT_OUTPUT,
    created_at: new Date(nowMs + 100).toISOString(),
  };

  // 1. Mismatched createdTaskId MUST NOT fall through to family/outputRoot matching
  assert.equal(
    shouldReconcilePendingPreparation(
      {
        id: "prep-explicit-id",
        title: "Sentinel-2",
        count: 2,
        outputRoot: DEFAULT_OUTPUT,
        status: "preparing",
        createdAtMs: nowMs,
        createdTaskId: "task-expected-s2",
        resourceId: S2_RESOURCE_ID,
      },
      [sameRootFamilyTask],
    ),
    false,
  );

  // 2. Mismatched sourceBatchId MUST NOT fall through to family/outputRoot matching
  assert.equal(
    shouldReconcilePendingPreparation(
      {
        id: "prep-explicit-batch",
        title: "Sentinel-2",
        count: 2,
        outputRoot: DEFAULT_OUTPUT,
        status: "preparing",
        createdAtMs: nowMs,
        sourceBatchId: "batch-expected",
        resourceId: S2_RESOURCE_ID,
      },
      [sameRootFamilyTask],
    ),
    false,
  );

  // 3. Pre-existing task created 2 seconds earlier (or listed in baselineTaskIds) MUST NOT match
  const twoSecondsEarlierTask: ApplicationTask = {
    ...sameRootFamilyTask,
    task_id: "task-2s-earlier",
    batch_id: "batch-expected",
    created_at: new Date(nowMs - 2_000).toISOString(),
  };
  assert.equal(
    shouldReconcilePendingPreparation(
      {
        id: "prep-after-2s",
        title: "Sentinel-2",
        count: 2,
        outputRoot: DEFAULT_OUTPUT,
        status: "preparing",
        createdAtMs: nowMs,
        sourceBatchId: "batch-expected",
        resourceId: S2_RESOURCE_ID,
      },
      [twoSecondsEarlierTask],
    ),
    false,
  );
  assert.equal(
    shouldReconcilePendingPreparation(
      {
        id: "prep-baseline-excluded",
        title: "ESA WorldCover",
        count: 1,
        outputRoot: DEFAULT_OUTPUT,
        status: "preparing",
        createdAtMs: nowMs,
        baselineTaskIds: ["task-already-present"],
        resourceId: WORLDCOVER_RESOURCE_ID,
      },
      [
        {
          task_id: "task-already-present",
          revision: 1,
          category: "scene_download",
          name: "ESA WorldCover",
          dataset: "esa_worldcover",
          status: "completed",
          done_bytes: 8_300_000,
          output_dir: DEFAULT_OUTPUT,
          created_at: new Date(nowMs + 50).toISOString(),
        },
      ],
    ),
    false,
  );

  // 4. Two concurrent heuristic preparations for the same (outputRoot, dataset): 1 arriving task clears ONLY the older card
  const prepOlder: DesktopPendingDownloadPreparation = {
    id: "prep-wc-1",
    title: "ESA WorldCover",
    count: 1,
    outputRoot: DEFAULT_OUTPUT,
    status: "preparing",
    createdAtMs: nowMs,
    baselineTaskIds: [],
    resourceId: WORLDCOVER_RESOURCE_ID,
  };
  const prepNewer: DesktopPendingDownloadPreparation = {
    id: "prep-wc-2",
    title: "ESA WorldCover",
    count: 1,
    outputRoot: DEFAULT_OUTPUT,
    status: "preparing",
    createdAtMs: nowMs + 100,
    baselineTaskIds: [],
    resourceId: WORLDCOVER_RESOURCE_ID,
  };
  const singleArrivedWcTask: ApplicationTask = {
    task_id: "ext-wc-single-new",
    revision: 1,
    category: "scene_download",
    name: "ESA WorldCover",
    dataset: "esa_worldcover",
    status: "completed",
    done_bytes: 8_300_000,
    output_dir: DEFAULT_OUTPUT,
    created_at: new Date(nowMs + 200).toISOString(),
  };
  const remaining = reconcilePendingPreparations([prepNewer, prepOlder], [singleArrivedWcTask]);
  assert.deepEqual(
    remaining.map((item) => item.id),
    ["prep-wc-2"],
    "single newly arrived task must reconcile at most one preparation card (oldest first)",
  );

  // 5. upsertFailedPendingPreparation restores Retry card even when card was removed from prev
  let retryInvoked = 0;
  const upserted = upsertFailedPendingPreparation(
    [],
    {
      ...prepNewer,
      onRetry: () => {
        retryInvoked += 1;
      },
    },
    { error: "网络超时，任务未能写入" },
  );
  assert.equal(upserted.length, 1);
  assert.equal(upserted[0].id, "prep-wc-2");
  assert.equal(upserted[0].status, "failed");
  assert.equal(upserted[0].error, "网络超时，任务未能写入");
  void upserted[0].onRetry?.();
  assert.equal(retryInvoked, 1);
});

test("Submitting a 2nd batch to the same outputRoot and dataset 2s after an existing task keeps the 2nd preparing card and renders failed Retry card on failure", async () => {
  const base = createWorkbenchTestDesktopShellBridge();
  const existingCreatedAt = new Date(Date.now() - 2_000).toISOString();
  let historyItems: StoreTaskHistoryItem[] = [
    makeHistoryItem({
      task_id: "ext-worldcover-existing-2s-ago",
      created_at: existingCreatedAt,
      updated_at: existingCreatedAt,
      archived_at: existingCreatedAt,
      output_root: DEFAULT_OUTPUT,
    }),
  ];
  let rejectOrResolveDownload!: {
    resolve: (res: Record<string, unknown>) => void;
    reject: (err: Error) => void;
  };
  let downloadAttempts = 0;

  registerTestDesktopShellBridge({
    ...base,
    kind: "tauri",
    application: {
      ...base.application,
      desktopActiveResourceGet: async () => WORLDCOVER_RESOURCE_ID,
      coreRestore: async () => {
        const snap = opticalTaskReceiptFixture(
          { task_id: "init", output_root: DEFAULT_OUTPUT, created_at: "2026-12-21T00:00:00Z" },
          "dem-",
          0,
        );
        return {
          ...snap,
          core: {
            ...snap.core,
            workbench: null,
            tasks: [],
          },
        };
      },
      getWorkingAoi: async () => ({
        source_kind: "drawn",
        geometry: {
          type: "Polygon",
          coordinates: [
            [
              [103.7, 1.25],
              [104.0, 1.25],
              [104.0, 1.45],
              [103.7, 1.45],
              [103.7, 1.25],
            ],
          ],
        },
        bbox: { west: 103.7, south: 1.25, east: 104.0, north: 1.45, crs: "EPSG:4326" },
        crs: "EPSG:4326",
        display_name: "Singapore AOI",
      }),
      getSarDownloadPolicySettings: async () => ({
        mode: "manual",
        max_concurrent_items: 2,
        organize_by_product: false,
        default_output_root: DEFAULT_OUTPUT,
      }),
      unified: {
        ...base.application.unified,
        listSources: async () => [worldCoverSource(), sarSource()],
        sourceViews: async () => [],
        recordSourceViewBatch: async (resourceId, _providerId, _aoiName, _aoiGeo, _query, items) => ({
          view: {
            resource_id: resourceId,
            batch_id: `nonbatch-${resourceId}`,
            revision: 0,
            item_count: items.length,
            searched_at: new Date().toISOString(),
            pending_request_id: null,
            last_error: null,
          },
          retired_task_ids: [],
        }),
        taskOverview: async () => ({
          queue: [],
          history_page: {
            page_size: 50,
            has_more: false,
            next_cursor: null,
            items: historyItems,
          },
        }),
      },
      openGeodataQuery: async (request: Record<string, unknown>) => {
        const kw = String(request.keyword ?? "");
        if (kw.endsWith("|download") || kw === "download") {
          downloadAttempts += 1;
          return new Promise((resolve, reject) => {
            rejectOrResolveDownload = { resolve, reject };
          });
        }
        return {
          ok: true,
          dataset: "esa_worldcover",
          count: 1,
          items: [
            {
              id: "ESA_WorldCover_10m_2021_v200_N00E105_Map",
              title: "ESA_WorldCover_10m_2021_v200_N00E105_Map.tif",
              datetime: "2021-01-01T00:00:00Z",
              bbox: [105.0, 0.0, 108.0, 3.0],
              size_bytes: 8_500_000,
              downloadable: true,
            },
          ],
        };
      },
    },
  });

  window.location.hash = "#/workbench";
  const view = render(<DesktopWorkbench dark={false} onToggleDark={() => {}} />);
  await waitFor(() => assert.ok(view.getByTestId("manual-workbench")));

  const searchBtn = await waitFor(() => {
    const btn = view.getByTestId("btn-start-search") as HTMLButtonElement;
    assert.equal(btn.disabled, false);
    return btn;
  });
  fireEvent.click(searchBtn);

  const wcRow = await waitFor(() => {
    const el = view.container.querySelector(
      '[data-scene-id="ESA_WorldCover_10m_2021_v200_N00E105_Map"]',
    );
    assert.ok(el);
    return el as HTMLElement;
  });

  // Ensure the 2-second-old existing WorldCover task is already loaded in c1Tasks before 2nd submission
  fireEvent.click(within(wcRow).getByRole("button", { name: "下载", exact: true }));
  const dialog = await view.findByRole("dialog", { name: "确认下载任务" });
  fireEvent.click(within(dialog).getByRole("button", { name: "创建下载任务" }));

  await waitFor(() => assert.equal(downloadAttempts, 1));

  // 2nd preparation card MUST remain visible and MUST NOT be cleared by the existing 2s-earlier task!
  await new Promise((r) => setTimeout(r, 120));
  const preparingCard = view.container.querySelector("[data-download-preparation-card]") as HTMLElement | null;
  assert.ok(preparingCard, "2nd preparation card must not be falsely reconciled by 2s-earlier task");
  assert.equal(view.queryByTestId("prep-retry-btn"), null);

  // Now fail the 2nd creation -> failed card with error + Retry button MUST render cleanly
  await act(async () => {
    rejectOrResolveDownload.reject(new Error("WorldCover 瓦片网关连接超时"));
  });

  const failedCard = await waitFor(() => {
    const card = view.container.querySelector("[data-download-preparation-card]") as HTMLElement | null;
    assert.ok(card, "failed 2nd preparation card must stay visible");
    assert.ok(card.textContent?.includes("WorldCover 瓦片网关连接超时"));
    return card;
  });
  const retryBtn = within(failedCard).getByTestId("prep-retry-btn");
  assert.ok(retryBtn, "Retry button must render on failed 2nd preparation card");

  // Click Retry -> succeeds and clears the preparation card
  fireEvent.click(retryBtn);
  await waitFor(() => assert.equal(downloadAttempts, 2));

  const secondTaskNow = new Date().toISOString();
  historyItems = [
    makeHistoryItem({
      task_id: "ext-worldcover-second-batch",
      created_at: secondTaskNow,
      updated_at: secondTaskNow,
      archived_at: secondTaskNow,
      output_root: DEFAULT_OUTPUT,
    }),
    ...historyItems,
  ];
  await act(async () => {
    rejectOrResolveDownload.resolve({
      ok: true,
      dataset: "esa_worldcover",
      downloaded_file: `${DEFAULT_OUTPUT}\\ESA_WorldCover_10m_2021_v200_N00E105_Map.tif`,
      downloaded_bytes: 8_500_000,
      task_recorded: true,
      task_id: "ext-worldcover-second-batch",
      task_revision: 1,
      output_root: DEFAULT_OUTPUT,
      items: [{ id: "ESA_WorldCover_10m_2021_v200_N00E105_Map", datetime: "2021-01-01T00:00:00Z" }],
    });
  });

  await waitFor(() => {
    assert.equal(view.container.querySelector("[data-download-preparation-card]"), null);
  });
});

test("reconcilePendingPreparations is idempotent across repeated identical polls with unchanged tasks", () => {
  const nowMs = Date.now();
  const prepOlder: DesktopPendingDownloadPreparation = {
    id: "prep-wc-repeat-1",
    title: "ESA WorldCover",
    count: 1,
    outputRoot: DEFAULT_OUTPUT,
    status: "preparing",
    createdAtMs: nowMs,
    baselineTaskIds: [],
    resourceId: WORLDCOVER_RESOURCE_ID,
  };
  const prepNewer: DesktopPendingDownloadPreparation = {
    id: "prep-wc-repeat-2",
    title: "ESA WorldCover",
    count: 1,
    outputRoot: DEFAULT_OUTPUT,
    status: "preparing",
    createdAtMs: nowMs + 100,
    baselineTaskIds: [],
    resourceId: WORLDCOVER_RESOURCE_ID,
  };
  const tasks: ApplicationTask[] = [
    {
      task_id: "task-wc-1",
      revision: 1,
      category: "scene_download",
      name: "ESA WorldCover",
      dataset: "esa_worldcover",
      status: "completed",
      done_bytes: 8_300_000,
      output_dir: DEFAULT_OUTPUT,
      created_at: new Date(nowMs + 200).toISOString(),
    },
  ];

  // Pass 1: clears only the older preparation and persists the claimed task ID onto surviving card
  const pass1 = reconcilePendingPreparations([prepNewer, prepOlder], tasks);
  assert.deepEqual(
    pass1.map((item) => item.id),
    ["prep-wc-repeat-2"],
  );
  assert.ok(pass1[0].baselineTaskIds?.includes("task-wc-1"));

  // Pass 2 & Pass 3 with unchanged tasks: must keep surviving card intact and reference-equal
  const pass2 = reconcilePendingPreparations(pass1, tasks);
  assert.equal(pass2, pass1, "pass 2 with unchanged tasks must return reference-equal surviving preparations");
  assert.deepEqual(
    pass2.map((item) => item.id),
    ["prep-wc-repeat-2"],
  );

  const pass3 = reconcilePendingPreparations(pass2, tasks);
  assert.equal(pass3, pass1, "pass 3 with unchanged tasks must remain reference-equal and never empty");
  assert.deepEqual(
    pass3.map((item) => item.id),
    ["prep-wc-repeat-2"],
  );
});

test("reconcilePendingPreparations isolates explicit and heuristic overlap across passes in any order and honors externallyClaimedTaskIds", () => {
  const nowMs = Date.now();
  const makePrepExplicit = (): DesktopPendingDownloadPreparation => ({
    id: "prep-s2-explicit",
    title: "Sentinel-2 L2A",
    count: 2,
    outputRoot: DEFAULT_OUTPUT,
    status: "preparing",
    createdAtMs: nowMs + 100,
    createdTaskId: "task-s2-1",
    baselineTaskIds: [],
    resourceId: S2_RESOURCE_ID,
  });
  const makePrepHeuristic = (): DesktopPendingDownloadPreparation => ({
    id: "prep-s2-heuristic",
    title: "Sentinel-2 L2A",
    count: 2,
    outputRoot: DEFAULT_OUTPUT,
    status: "preparing",
    createdAtMs: nowMs,
    baselineTaskIds: [],
    resourceId: S2_RESOURCE_ID,
  });
  const tasks: ApplicationTask[] = [
    {
      task_id: "task-s2-1",
      revision: 1,
      category: "scene_download",
      name: "Sentinel-2 L2A",
      dataset: "optical.sentinel-2.l2a",
      status: "running",
      done_bytes: 1_000_000,
      output_dir: DEFAULT_OUTPUT,
      created_at: new Date(nowMs + 250).toISOString(),
    },
  ];

  // Both orders: [prepExplicit, prepHeuristic] and [prepHeuristic, prepExplicit]
  for (const [label, initial] of [
    ["explicit-first", [makePrepExplicit(), makePrepHeuristic()]],
    ["heuristic-first", [makePrepHeuristic(), makePrepExplicit()]],
  ] as const) {
    const pass1 = reconcilePendingPreparations(initial, tasks);
    assert.deepEqual(
      pass1.map((item) => item.id),
      ["prep-s2-heuristic"],
      `${label}: pass 1 must clear only prepExplicit even when prepHeuristic is older`,
    );
    assert.ok(
      pass1[0].baselineTaskIds?.includes("task-s2-1"),
      `${label}: surviving heuristic card must record claimed task-s2-1 in baselineTaskIds`,
    );

    const pass2 = reconcilePendingPreparations(pass1, tasks);
    assert.equal(
      pass2,
      pass1,
      `${label}: pass 2 with unchanged tasks must keep prepHeuristic intact and reference-equal`,
    );
  }

  // External explicit claim (e.g. DesktopWorkbench removed prepExplicit before task-s2-1 arrived in c1Tasks)
  const heuristicOnly = [makePrepHeuristic()];
  const externallyClaimed = new Set<string>(["task-s2-1"]);
  const afterExternalClaim = reconcilePendingPreparations(heuristicOnly, tasks, externallyClaimed);
  assert.equal(
    afterExternalClaim,
    heuristicOnly,
    "externallyClaimedTaskIds must prevent heuristic card from claiming task-s2-1",
  );
});

test("reconcilePendingPreparations holds createdTaskId placeholder until task arrives or safety timeout fires", async () => {
  const { stampPendingPreparationCreatedTask, PREPARATION_HANDOFF_TIMEOUT_MS } = await import(
    "../../lib/pendingDownloadPreparations"
  );
  const prep = {
    id: "prep-handoff-1",
    title: "Sentinel-1",
    count: 2,
    outputRoot: "/tmp/out-handoff",
    status: "preparing" as const,
    createdAtMs: 1_000,
    baselineTaskIds: [],
  };
  const stamped = stampPendingPreparationCreatedTask([prep], prep.id, "task-handoff-1", 2_000);
  assert.equal(stamped[0]?.createdTaskId, "task-handoff-1");
  assert.equal(stamped[0]?.phase, "committing");
  assert.equal(stamped[0]?.createdTaskStampedAtMs, 2_000);

  // While the real task is not in c1Tasks yet and within timeout, keep placeholder mounted (zero blank gap).
  const held = reconcilePendingPreparations(stamped, [], undefined, 2_500);
  assert.equal(held.length, 1);

  // Once the real task arrives in c1Tasks, reconcile removes the placeholder atomically.
  const arrivedTask = {
    task_id: "task-handoff-1",
    revision: 1,
    category: "scene_download" as const,
    name: "Sentinel-1",
    provider: "ASF",
    dataset: "SLC-BURST",
    output_dir: "/tmp/out-handoff",
    status: "queued" as const,
    done_bytes: 0,
    total_bytes: 100,
    created_at: "2026-12-29T00:00:00Z",
    updated_at: "2026-12-29T00:00:00Z",
  };
  const cleared = reconcilePendingPreparations(held, [arrivedTask as never], undefined, 2_600);
  assert.equal(cleared.length, 0);

  // Bounded safety timeout clears stamped placeholder if the created task is filtered/archived.
  const timedOut = reconcilePendingPreparations(
    stamped,
    [],
    undefined,
    2_000 + PREPARATION_HANDOFF_TIMEOUT_MS,
  );
  assert.equal(timedOut.length, 0);
});
