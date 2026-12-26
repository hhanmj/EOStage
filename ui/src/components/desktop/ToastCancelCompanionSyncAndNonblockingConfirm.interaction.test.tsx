import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React, { useState } from "react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { waitFor, within } from "@testing-library/react";
import { registerHooks } from "node:module";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { transformSync } from "esbuild";
import { setCurrentLocale } from "@/i18n";
import { ProgressNotificationHost } from "../ui/ProgressNotification";
import { CompanionDownloadPopover } from "./CompanionDownloadPopover";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
} from "@/lib/desktopShellBridge";
import { createWorkbenchTestDesktopShellBridge } from "../../test-utils/workbenchDesktopBridge";
import { opticalTaskReceiptFixture } from "../../test-utils/optical-task-fixture";
import {
  COMPANION_STORAGE_KEY_PREFIX,
  type CompanionState,
} from "@/lib/companionDownloadLogic";
import type {
  ApplicationTask,
  CreateTaskOptions,
  SourceDescriptor,
  SourceView,
  StoreTaskSummary,
} from "@/shell/api/types";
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

const SAR_RESOURCE_ID = "science.sentinel-1.standard.v1";
const DEFAULT_OUTPUT = "D:\\ScenePort\\default";

test.afterEach(() => {
  cleanup();
  clearTestDesktopShellBridge();
  window.localStorage.clear();
  window.sessionStorage.clear();
  window.location.hash = "";
  setCurrentLocale("zh-CN");
});

function makeQueuedDemTask(overrides: Partial<ApplicationTask> = {}): ApplicationTask {
  return {
    task_id: "dem-task-standalone-01",
    revision: 0,
    category: "dem_convert",
    name: "Copernicus DEM 30m (GLO-30)",
    provider: "OpenTopography",
    dataset: "dem.cop30.v1",
    status: "queued",
    done_bytes: 0,
    total_bytes: null,
    created_at: new Date(Date.now() - 5000).toISOString(),
    updated_at: new Date(Date.now() - 5000).toISOString(),
    selected_count: 1,
    completed_count: 0,
    failed_count: 0,
    paused_count: 0,
    queued_count: 1,
    skipped_count: 0,
    cancelled_count: 0,
    ...overrides,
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

function sarView(batchId: string): SourceView {
  return {
    resource_id: SAR_RESOURCE_ID,
    batch_id: batchId,
    revision: 7,
    item_count: 2,
    searched_at: "2026-12-19T00:00:00Z",
    pending_request_id: null,
    last_error: null,
  };
}

function sarScene(index: number): SceneRow {
  return {
    scene_id: `s1-item-${index}`,
    platform: "Sentinel-1A",
    product_type: "SLC",
    beam_mode: "IW",
    polarization: "VV+VH",
    acquisition_datetime: "2026-10-31T03:26:01Z",
    absolute_orbit: null,
    relative_orbit: null,
    path: null,
    frame: null,
    orbit_direction: "ascending",
    has_url: false,
    footprint_bbox: [102.5, 23.0, 103.5, 24.0],
    native_metadata: {
      logical_dataset: "sentinel-1.slc",
      product_kind: "sar_scene",
    },
  };
}

function sarStoreItem(index: number) {
  const row = sarScene(index);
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
      properties: {},
    },
    payload: {},
    asset_access: { expected_size_bytes: 1024 },
    execution_policy: null,
  };
}

function installSarBridge(overrides?: {
  onCreateTask?: (
    batchId: string,
    revision: number,
    itemIds: string[],
    options: CreateTaskOptions,
  ) => Promise<{ task_id: string; revision: number; status: "queued"; created: boolean }>;
  onTaskAction?: (taskId: string, revision: number, action: string) => Promise<unknown>;
  initialQueue?: StoreTaskSummary[];
  extraSources?: SourceDescriptor[];
  onPlanGacos?: (outputDir: string, options: Record<string, unknown>) => Promise<Record<string, unknown>>;
  onSubmitGacos?: (plan: Record<string, unknown>) => Promise<Record<string, unknown>>;
  workingAoi?: { west: number; south: number; east: number; north: number; crs: string };
  workingGeometry?: Record<string, unknown>;
  aoiDisplayName?: string;
}) {
  const demCalls: Array<Record<string, unknown>> = [];
  const gacosPlanCalls: Array<Record<string, unknown>> = [];
  const base = createWorkbenchTestDesktopShellBridge();
  const queue = overrides?.initialQueue ?? [];
  const defaultAoi = overrides?.workingAoi ?? { west: 102.5, south: 23.0, east: 103.5, north: 24.0, crs: "EPSG:4326" };
  const defaultGeometry = overrides?.workingGeometry ?? {
    type: "Polygon",
    coordinates: [[[102.5, 23.0], [103.5, 23.0], [103.5, 24.0], [102.5, 24.0], [102.5, 23.0]]],
  };
  const allSources = [sarSource(), ...(overrides?.extraSources ?? [])];
  let currentAoi = defaultAoi;
  let currentGeometry = defaultGeometry;
  let currentAoiName = overrides?.aoiDisplayName ?? "Honghe AOI";
  let currentKind: "tauri" | "browser_fixture" = "tauri";

  registerTestDesktopShellBridge({
    ...base,
    get kind() {
      return currentKind;
    },
    application: {
      ...base.application,
      getRuntimeComponents: async () => ({
        ok: true,
        install_root: "D:\\EOStage",
        manifest_found: true,
        app_version: "0.1.4",
        host_platform: "windows-x86_64",
        components: [
          {
            id: "native-gis-runtime",
            name: "Native GIS",
            kind: "runtime" as const,
            version: "1.0.0",
            install_root: "runtime/gis",
            status: "ready" as const,
            file_count: 1,
            total_bytes: 1024,
            verified: true,
            detail: "ready",
            capabilities: [],
          },
          {
            id: "vertical-grid-egm2008",
            name: "EGM2008",
            kind: "grid" as const,
            version: "1.0.0",
            install_root: "runtime/grids",
            status: "ready" as const,
            file_count: 1,
            total_bytes: 1024,
            verified: true,
            detail: "ready",
            capabilities: [],
          },
        ],
      }),
      coreRestore: async () => {
        const snap = opticalTaskReceiptFixture(
          { task_id: "init", output_root: DEFAULT_OUTPUT, created_at: "2026-12-19T00:00:00Z" },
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
        geometry: currentGeometry,
        bbox: currentAoi,
        crs: "EPSG:4326",
        display_name: currentAoiName,
      }),
      getSarDownloadPolicySettings: async () => ({
        mode: "manual",
        max_concurrent_items: 3,
        organize_by_product: true,
        default_output_root: DEFAULT_OUTPUT,
      }),
      createStandaloneDemTask: async (req) => {
        demCalls.push(req as unknown as Record<string, unknown>);
        return opticalTaskReceiptFixture(req, "dem-");
      },
      gacosPlan: async (request) => {
        const req = request as unknown as Record<string, unknown>;
        gacosPlanCalls.push({ outputDir: req.output_dir, options: req });
        if (overrides?.onPlanGacos) {
          return overrides.onPlanGacos(String(req.output_dir ?? ""), req) as never;
        }
        return {
          ok: true,
          plan: { plan_fingerprint_sha256: "fp-test-1" },
          report: { valid: true, has_errors: false, issues: [] },
        } as never;
      },
      gacosSubmitRequest: async (request) => {
        const req = request as unknown as Record<string, unknown>;
        if (overrides?.onSubmitGacos) {
          return overrides.onSubmitGacos(req) as never;
        }
        return {
          ok: true,
          task_id: "gacos-task-1",
          submitted_count: 1,
          request_groups: [{}],
          manual_action_required: true,
          message: "submitted",
        } as never;
      },
      unified: {
        ...base.application.unified,
        listSources: async () => allSources,
        sourceViews: async () => [sarView("batch-sar-1")],
        batchPage: async (batchId, revision, page, pageSize) => ({
          batch_id: batchId,
          revision,
          page,
          page_size: pageSize,
          total_count: 2,
          items: [sarStoreItem(1), sarStoreItem(2)],
          rows: [],
        }),
        taskOverview: async () => ({
          queue,
          history_page: {
            page_size: 20,
            has_more: false,
            next_cursor: null,
            items: [],
          },
        }),
        checkExistingDownloadedScenes: async () => ({
          existing_count: 0,
          existing_scenes: [],
          complete_existing: [],
          corrupted_or_incomplete: [],
        }),
        createTask: async (batchId, revision, itemIds, options) => {
          if (overrides?.onCreateTask) {
            return overrides.onCreateTask(batchId, revision, itemIds, options);
          }
          return { task_id: "task-1", revision: 1, status: "queued", created: true };
        },
        taskAction: async (taskId, revision, action) => {
          if (overrides?.onTaskAction) {
            return overrides.onTaskAction(taskId, revision, action) as never;
          }
          return { task_id: taskId, revision: revision + 1, status: "cancelled", created: false };
        },
      },
    },
  });

  return {
    demCalls,
    gacosPlanCalls,
    setBridgeKind(nextKind: "tauri" | "browser_fixture") {
      currentKind = nextKind;
    },
    setLiveAoi(nextBbox: typeof defaultAoi, nextGeometry: Record<string, unknown>, nextName: string) {
      currentAoi = nextBbox;
      currentGeometry = nextGeometry;
      currentAoiName = nextName;
    },
  };
}

async function renderWorkbench() {
  window.location.hash = "#/workbench";
  const rendered = render(<DesktopWorkbench dark={false} onToggleDark={() => {}} />);
  await waitFor(() => assert.ok(rendered.getByTestId("manual-workbench")));
  await waitFor(() => assert.ok(rendered.container.querySelector('[data-scene-id="s1-item-1"]')));
  return rendered;
}

function rowDownload(view: ReturnType<typeof render>, index = 1) {
  const row = view.container.querySelector(`[data-scene-id="s1-item-${index}"]`);
  assert.ok(row, `missing result row ${index}`);
  return within(row as HTMLElement).getByRole("button", { name: "下载", exact: true });
}

test("Fix 1a: ProgressNotificationHost cancel button shows pending state, ignores double-click, and re-enables on rejection", async () => {
  let calls = 0;
  let rejectCancel!: (err: Error) => void;
  const view = render(
    <ProgressNotificationHost
      tasks={[makeQueuedDemTask()]}
      pendingPreparations={[]}
      onCancelTask={() => {
        calls += 1;
        return new Promise<void>((_, reject) => {
          rejectCancel = reject;
        });
      }}
    />,
  );

  const btn = view.getByRole("button", { name: "取消" }) as HTMLButtonElement;
  assert.equal(btn.disabled, false);

  fireEvent.click(btn);
  assert.equal(calls, 1);
  await waitFor(() => {
    assert.equal(btn.disabled, true);
    assert.equal(btn.getAttribute("aria-busy"), "true");
    assert.equal(btn.textContent, "取消中…");
  });

  // Double-click synchronously in the same render frame AND again after re-render: both ignored!
  fireEvent.click(btn);
  assert.equal(calls, 1);
  await waitFor(() => {
    assert.equal(btn.disabled, true);
    assert.equal(btn.getAttribute("aria-busy"), "true");
    assert.equal(btn.textContent, "取消中…");
  });

  fireEvent.click(btn);
  assert.equal(calls, 1);

  rejectCancel(new Error("存储锁繁忙"));
  await waitFor(() => {
    assert.equal(btn.disabled, false);
    assert.equal(btn.textContent, "取消");
  });

  // After rejection settles, reentry guard is released so retry succeeds
  fireEvent.click(btn);
  assert.equal(calls, 2);

  // Localization check (en / ja)
  cleanup();
  setCurrentLocale("en");
  const enView = render(
    <ProgressNotificationHost
      tasks={[makeQueuedDemTask()]}
      pendingPreparations={[]}
      onCancelTask={() => new Promise<void>(() => {})}
    />,
  );
  const enBtn = enView.getByRole("button", { name: "Cancel" }) as HTMLButtonElement;
  fireEvent.click(enBtn);
  await waitFor(() => assert.equal(enBtn.textContent, "Cancelling…"));

  cleanup();
  setCurrentLocale("ja");
  const jaView = render(
    <ProgressNotificationHost
      tasks={[makeQueuedDemTask()]}
      pendingPreparations={[]}
      onCancelTask={() => new Promise<void>(() => {})}
    />,
  );
  const jaBtn = jaView.getByRole("button", { name: "キャンセル" }) as HTMLButtonElement;
  fireEvent.click(jaBtn);
  await waitFor(() => assert.equal(jaBtn.textContent, "キャンセル中…"));
});

test("Fix 1b: DesktopWorkbench floating cancel surfaces backend error toast instead of swallowing it", async () => {
  installSarBridge({
    initialQueue: [
      {
        task_id: "dem-task-standalone-01",
        batch_id: "dem-standalone-01",
        provider_id: "compat.dem",
        dataset_id: "dem.cop30.v1",
        task_type: "dem_download",
        revision: 0,
        status: "queued",
        selected_count: 1,
        checked_count: 1,
        active_count: 0,
        completed_count: 0,
        failed_count: 0,
        paused_count: 0,
        queued_count: 1,
        skipped_count: 0,
        cancelled_count: 0,
        terminal_bytes: 0,
        active_bytes: 0,
        other_bytes: 0,
        transferred_bytes: 0,
        total_bytes: null,
        source_total_bytes: null,
        network_bytes_received: null,
        operation: null,
        bytes_per_second: 0,
        failure: null,
        pause_reason: null,
        source_task_id: null,
        auxiliary_kind: null,
        created_at: new Date(Date.now() - 5000).toISOString(),
        updated_at: new Date(Date.now() - 5000).toISOString(),
        output_root: DEFAULT_OUTPUT,
      },
    ],
    onTaskAction: async () => {
      throw Object.assign(new Error("backend rejected"), {
        code: "V3_APPLICATION_UNAVAILABLE",
        message_zh: "队列服务暂不可用，取消未生效",
      });
    },
  });

  const view = await renderWorkbench();
  const card = await view.findByTestId("progress-notification-card");
  fireEvent.click(within(card).getByRole("button", { name: "取消" }));
  await waitFor(() => {
    assert.ok(view.container.textContent?.includes("队列服务暂不可用，取消未生效"));
  });
});

test("Fix 2a: CompanionDownloadPopover footer shows muted non-checkmark label when all companions are unchecked", () => {
  function Harness() {
    const [state, setState] = useState<CompanionState>({
      preciseOrbit: false,
      dem: false,
      gacos: false,
      extentMode: "study_area",
    });
    return (
      <CompanionDownloadPopover
        isOpen={true}
        onClose={() => {}}
        activeResourceId={SAR_RESOURCE_ID}
        selectedScenes={[sarScene(1)]}
        workingAoiBbox={{ west: 102.5, south: 23.0, east: 103.5, north: 24.0, crs: "EPSG:4326" }}
        companionState={state}
        onCompanionStateChange={setState}
      />
    );
  }

  const view = render(<Harness />);
  const footer = view.getByTestId("companion-footer-status");
  assert.equal(footer.textContent, "未选择配套项（仅下载主影像）");
  assert.equal(footer.querySelector("svg"), null);

  fireEvent.click(view.getByTestId("checkbox-dem"));
  assert.ok(footer.querySelector("svg") !== null);
  assert.equal(footer.textContent, "下载主影像时自动同步附带");

  // Round-1 Finding 3: DEM-only and GACOS-only footer text is localized in en / ja without CJK
  cleanup();
  setCurrentLocale("en");
  const enView = render(<Harness />);
  fireEvent.click(enView.getByTestId("checkbox-dem"));
  assert.equal(
    enView.getByTestId("companion-footer-status").textContent,
    "Automatically included with primary imagery",
  );
  assert.equal(/[\u4e00-\u9fff]/.test(enView.getByTestId("companion-footer-status").textContent ?? ""), false);

  cleanup();
  setCurrentLocale("ja");
  const jaView = render(<Harness />);
  fireEvent.click(jaView.getByTestId("checkbox-gacos"));
  assert.equal(
    jaView.getByTestId("companion-footer-status").textContent,
    "主画像のダウンロード時に自動で同梱",
  );
});

test("Fix 2b: Popover and confirmation modal share one source of truth; Cancel leaves popover & localStorage untouched and never writes disjoint sourceKey keys", async () => {
  installSarBridge();
  const view = await renderWorkbench();

  // Open row 1 modal, enable DEM, confirm -> updates popover & resourceId key only
  fireEvent.click(rowDownload(view, 1));
  const dialog1 = await view.findByRole("dialog", { name: "确认下载任务" });
  fireEvent.click(within(dialog1).getByTestId("confirm-checkbox-dem"));
  fireEvent.click(within(dialog1).getByRole("button", { name: "创建下载任务" }));
  await waitFor(() => assert.equal(view.queryByRole("dialog", { name: "确认下载任务" }), null));
  assert.equal(
    window.localStorage.getItem(`${COMPANION_STORAGE_KEY_PREFIX}${SAR_RESOURCE_ID}_dem`),
    "true",
  );

  // Close drawer so outer companion popover button is unobstructed
  fireEvent.keyDown(window, { key: "Escape" });

  // Open outer companion popover and uncheck DEM -> must win over same-batch confirmedDownloadSettings!
  fireEvent.click(view.getByTestId("btn-companion-download"));
  const popover = await view.findByTestId("companion-download-popover");
  const popDem = within(popover).getByTestId("checkbox-dem") as HTMLInputElement;
  assert.equal(popDem.checked, true);
  fireEvent.click(popDem);
  assert.equal(popDem.checked, false);
  fireEvent.keyDown(window, { key: "Escape" });

  // Reopen modal on the SAME batch -> DEM must stay UNCHECKED
  fireEvent.click(rowDownload(view, 1));
  const dialog2 = await view.findByRole("dialog", { name: "确认下载任务" });
  assert.equal((within(dialog2).getByTestId("confirm-checkbox-dem") as HTMLInputElement).checked, false);

  // Toggle Orbit/GACOS/DEM inside modal then CANCEL -> popover & localStorage stay untouched, no sentinel1_slc keys written
  fireEvent.click(within(dialog2).getByRole("checkbox", { name: "同时下载精密轨道（Orbit / POEORB）" }));
  fireEvent.click(within(dialog2).getByTestId("confirm-checkbox-gacos"));
  fireEvent.click(within(dialog2).getByTestId("confirm-checkbox-dem"));
  fireEvent.click(within(dialog2).getByRole("button", { name: "取消", exact: true }));
  await waitFor(() => assert.equal(view.queryByRole("dialog", { name: "确认下载任务" }), null));

  assert.equal(
    window.localStorage.getItem(`${COMPANION_STORAGE_KEY_PREFIX}${SAR_RESOURCE_ID}_dem`),
    "false",
  );
  assert.equal(
    window.localStorage.getItem(`${COMPANION_STORAGE_KEY_PREFIX}${SAR_RESOURCE_ID}_gacos`),
    "false",
  );
  assert.equal(
    window.localStorage.getItem(`${COMPANION_STORAGE_KEY_PREFIX}sentinel1_slc_orbit`),
    null,
  );
  assert.equal(
    window.localStorage.getItem(`${COMPANION_STORAGE_KEY_PREFIX}sentinel1_slc_gacos`),
    null,
  );
});

test("Fix 3: Confirming Sentinel-1 download closes modal immediately before slow createTask resolves and shows Download Center error + Retry", async () => {
  let attempt = 0;
  let rejectFirst!: (err: Error) => void;
  let resolveSecond!: (val: { task_id: string; revision: number; status: "queued"; created: boolean }) => void;

  const { demCalls } = installSarBridge({
    onCreateTask: () => {
      attempt += 1;
      if (attempt === 1) {
        return new Promise((_, reject) => {
          rejectFirst = reject;
        });
      }
      return new Promise((resolve) => {
        resolveSecond = resolve;
      });
    },
  });

  const view = await renderWorkbench();
  fireEvent.click(rowDownload(view, 1));
  const dialog = await view.findByRole("dialog", { name: "确认下载任务" });
  fireEvent.click(within(dialog).getByTestId("confirm-checkbox-dem"));
  fireEvent.click(within(dialog).getByRole("button", { name: "创建下载任务" }));

  // Modal MUST close immediately even though createTask has NOT resolved yet!
  await waitFor(() => assert.equal(view.queryByRole("dialog", { name: "确认下载任务" }), null));
  await waitFor(() => assert.equal(attempt, 1));
  assert.ok(view.container.textContent?.includes("正在创建下载任务"));

  // Reject slow createTask -> Download Center displays real error + Retry, DEM never spawned
  rejectFirst(new Error("SMB Z: 写入探测超时"));
  const retryBtn = await view.findByTestId("prep-retry-btn");
  assert.ok(view.container.textContent?.includes("SMB Z: 写入探测超时"));
  assert.equal(demCalls.length, 0);

  // Retry succeeds -> clears failed card
  fireEvent.click(retryBtn);
  await waitFor(() => assert.equal(attempt, 2));
  resolveSecond({ task_id: "task-2", revision: 1, status: "queued", created: true });
  await waitFor(() => assert.equal(view.queryByTestId("prep-retry-btn"), null));
});

test("Round-1 Finding 1: Companion GACOS & DEM inputs stay frozen across mid-flight source/extent changes and Retry", async () => {
  let attempt = 0;
  let rejectFirst!: (err: Error) => void;
  let resolveSecond!: (val: { task_id: string; revision: number; status: "queued"; created: boolean }) => void;

  const frozenGeom = {
    type: "Polygon",
    coordinates: [[[102.5, 23.0], [103.5, 23.0], [103.5, 24.0], [102.5, 24.0], [102.5, 23.0]]],
  };
  const secondSource: SourceDescriptor = {
    resource_id: "science.sentinel-2.l2a.v1",
    group_id: "sentinel-2",
    display_name_zh: "Sentinel-2 L2A",
    family: "optical",
    search_mode: "catalogue_intent",
    filter_schema_id: "search.optical.sentinel-2.l2a.v1",
    filter_schema_revision: 1,
    result_cap: 100,
    accounts: ["cdse"],
    network_default: "direct",
    availability: "available",
    availability_reason_zh: null,
  };

  const { demCalls, gacosPlanCalls, setLiveAoi } = installSarBridge({
    extraSources: [secondSource],
    workingAoi: { west: 102.5, south: 23.0, east: 103.5, north: 24.0, crs: "EPSG:4326" },
    workingGeometry: frozenGeom,
    aoiDisplayName: "Original Honghe AOI",
    onCreateTask: () => {
      attempt += 1;
      if (attempt === 1) {
        return new Promise((_, reject) => {
          rejectFirst = reject;
        });
      }
      return new Promise((resolve) => {
        resolveSecond = resolve;
      });
    },
  });

  const view = await renderWorkbench();
  fireEvent.click(rowDownload(view, 1));
  const dialog = await view.findByRole("dialog", { name: "确认下载任务" });
  fireEvent.click(within(dialog).getByTestId("confirm-checkbox-gacos"));
  fireEvent.click(within(dialog).getByTestId("confirm-checkbox-dem"));
  fireEvent.click(within(dialog).getByRole("button", { name: "创建下载任务" }));

  await waitFor(() => assert.equal(view.queryByRole("dialog", { name: "确认下载任务" }), null));
  await waitFor(() => assert.equal(attempt, 1));

  // Mutate live AOI/source state mid-flight before Retry runs!
  setLiveAoi(
    { west: 110.0, south: 35.0, east: 111.0, north: 36.0, crs: "EPSG:4326" },
    {
      type: "Polygon",
      coordinates: [[[110.0, 35.0], [111.0, 35.0], [111.0, 36.0], [110.0, 36.0], [110.0, 35.0]]],
    },
    "Switched AOI",
  );
  // Close drawer, switch source in selector, then reopen drawer to retry
  fireEvent.keyDown(window, { key: "Escape" });
  const sourceSelect = view.getByTestId("manual-workbench").querySelector(
    'select:has(option[value="science.sentinel-2.l2a.v1"])',
  ) as HTMLSelectElement | null;
  if (sourceSelect) {
    fireEvent.change(sourceSelect, { target: { value: "science.sentinel-2.l2a.v1" } });
  }

  rejectFirst(new Error("临时网络错误"));
  // Reopen download drawer if closed by Escape
  let retryBtn = view.queryByTestId("prep-retry-btn");
  if (!retryBtn) {
    const titlebarTrigger = view.queryByTestId("titlebar-download-trigger");
    if (titlebarTrigger) {
      fireEvent.click(titlebarTrigger);
      const drawerBtn = view.queryByTestId("titlebar-open-download-drawer-btn");
      if (drawerBtn) fireEvent.click(drawerBtn);
    } else {
      const downloadsToggle = view.queryAllByRole("button", { name: /下载中心|任务中心|下载队列/ })[0];
      if (downloadsToggle) fireEvent.click(downloadsToggle);
    }
    retryBtn = await view.findByTestId("prep-retry-btn");
  }
  fireEvent.click(retryBtn);

  await waitFor(() => assert.equal(attempt, 2));
  resolveSecond({ task_id: "task-retry-2", revision: 1, status: "queued", created: true });

  await waitFor(() => assert.equal(gacosPlanCalls.length, 1));
  const gacosOpts = gacosPlanCalls[0].options as {
    selected_scene_ids: string[];
    aoi_name: string;
    aoi_geojson: Record<string, unknown>;
    scenes: Array<{ acquisition_datetime?: string }>;
  };
  assert.deepEqual(gacosOpts.selected_scene_ids, ["s1-item-1"]);
  assert.equal(gacosOpts.aoi_name, "Original Honghe AOI");
  assert.deepEqual(gacosOpts.aoi_geojson, frozenGeom);
  assert.equal(gacosOpts.scenes[0]?.acquisition_datetime, "2026-10-31T03:26:01Z");

  // DEM forwarded the ORIGINAL frozen Honghe bbox [102.5, 23.0, 103.5, 24.0] through Retry;
  // because live getWorkingAoi() changed to [110, 35, 111, 36], startCompanionDemForExplicitBbox
  // MUST fail closed with DEM_AOI_BBOX_STALE instead of silently downloading the wrong AOI!
  await waitFor(() => {
    assert.ok(
      view.container.textContent?.includes("伴随 DEM 范围与当前研究区 AOI 不一致"),
      "expected fail-closed DEM_AOI_BBOX_STALE notice proving frozen bbox was forwarded on Retry",
    );
  });
  assert.equal(demCalls.length, 0, "DEM must never download the switched live AOI [110, 35, 111, 36]");
});

test("PR #109 P2-1: Inline-login retry preserves confirmed DEM and frozen companion inputs", async () => {
  let attempt = 0;
  const frozenGeom = {
    type: "Polygon",
    coordinates: [[[102.5, 23.0], [103.5, 23.0], [103.5, 24.0], [102.5, 24.0], [102.5, 23.0]]],
  };
  const { demCalls, gacosPlanCalls, setBridgeKind, setLiveAoi } = installSarBridge({
    workingAoi: { west: 102.5, south: 23.0, east: 103.5, north: 24.0, crs: "EPSG:4326" },
    workingGeometry: frozenGeom,
    aoiDisplayName: "Original Honghe AOI",
    onCreateTask: async () => {
      attempt += 1;
      if (attempt === 1) {
        // Flip bridge kind to browser_fixture so InplaceLoginCard renders its
        // simulated inline-login submit button ("立即登录") that invokes onSuccess.
        setBridgeKind("browser_fixture");
        throw {
          code: "LOGIN_REQUIRED",
          message_zh: "需要登录 Earthdata 账号以继续下载",
          retryable: true,
          needs_account: "earthdata",
          needs_user_confirmation: false,
        };
      }
      return { task_id: "task-login-retry-2", revision: 1, status: "queued", created: true };
    },
  });

  const view = await renderWorkbench();
  fireEvent.click(rowDownload(view, 1));
  const dialog = await view.findByRole("dialog", { name: "确认下载任务" });
  fireEvent.click(within(dialog).getByTestId("confirm-checkbox-gacos"));
  fireEvent.click(within(dialog).getByTestId("confirm-checkbox-dem"));
  fireEvent.click(within(dialog).getByRole("button", { name: "创建下载任务" }));

  const loginDialog = await view.findByRole("dialog", { name: "数据中心账户授权" });

  // Mutate live AOI while inline login is pending (same batch/generation)
  setLiveAoi(
    { west: 110.0, south: 35.0, east: 111.0, north: 36.0, crs: "EPSG:4326" },
    {
      type: "Polygon",
      coordinates: [[[110.0, 35.0], [111.0, 35.0], [111.0, 36.0], [110.0, 36.0], [110.0, 35.0]]],
    },
    "Switched AOI",
  );

  fireEvent.click(within(loginDialog).getByRole("button", { name: "立即登录" }));
  // Restore tauri kind so onSuccessInlineLogin routes executeDownloadTask through the test bridge.
  setBridgeKind("tauri");

  await waitFor(() => assert.equal(attempt, 2), { timeout: 4000 });
  await waitFor(() => assert.equal(gacosPlanCalls.length, 1), { timeout: 4000 });

  const gacosOpts = gacosPlanCalls[0].options as {
    selected_scene_ids: string[];
    aoi_name: string;
    aoi_geojson: Record<string, unknown>;
    scenes: Array<{ acquisition_datetime?: string }>;
  };
  assert.deepEqual(gacosOpts.selected_scene_ids, ["s1-item-1"]);
  assert.equal(gacosOpts.aoi_name, "Original Honghe AOI");
  assert.deepEqual(gacosOpts.aoi_geojson, frozenGeom);
  assert.equal(gacosOpts.scenes[0]?.acquisition_datetime, "2026-10-31T03:26:01Z");

  // DEM inclusion and its frozen Honghe bbox must also survive inline-login retry
  await waitFor(() => {
    assert.ok(
      view.container.textContent?.includes("伴随 DEM 范围与当前研究区 AOI 不一致"),
      "expected fail-closed DEM_AOI_BBOX_STALE notice proving DEM and frozen bbox survived inline-login retry",
    );
  }, { timeout: 4000 });
  assert.equal(demCalls.length, 0, "DEM must never download the switched live AOI [110, 35, 111, 36]");
});

test("PR #109 P2-2: ProgressNotificationHost releases cancel-owned timer pause on settlement", async () => {
  // Case A: leave card while cancel is pending -> after cancel rejects, timer resumes and auto-dismisses
  let rejectA!: (err: Error) => void;
  const viewA = render(
    <ProgressNotificationHost
      tasks={[makeQueuedDemTask({ task_id: "dem-cancel-leave" })]}
      pendingPreparations={[]}
      autoDismissMs={120}
      exitAnimationMs={0}
      onCancelTask={() => new Promise<void>((_, reject) => { rejectA = reject; })}
    />,
  );
  const cardA = viewA.getByTestId("progress-notification-card");
  fireEvent.mouseEnter(cardA);
  fireEvent.click(within(cardA).getByRole("button", { name: "取消" }));
  fireEvent.mouseLeave(cardA);

  await new Promise((r) => setTimeout(r, 320));
  assert.ok(viewA.queryByTestId("progress-notification-card"), "card must stay visible while cancel is pending");

  rejectA(new Error("cancel failed"));
  await waitFor(
    () => assert.equal(viewA.queryByTestId("progress-notification-card"), null),
    { timeout: 1500 },
  );

  // Case B: keep pointer on card while cancel is pending -> after cancel rejects, card stays paused until mouseLeave
  cleanup();
  let rejectB!: (err: Error) => void;
  const viewB = render(
    <ProgressNotificationHost
      tasks={[makeQueuedDemTask({ task_id: "dem-cancel-hover" })]}
      pendingPreparations={[]}
      autoDismissMs={120}
      exitAnimationMs={0}
      onCancelTask={() => new Promise<void>((_, reject) => { rejectB = reject; })}
    />,
  );
  const cardB = viewB.getByTestId("progress-notification-card");
  fireEvent.mouseEnter(cardB);
  fireEvent.click(within(cardB).getByRole("button", { name: "取消" }));

  rejectB(new Error("cancel failed"));
  await waitFor(() => {
    const retryBtn = within(cardB).getByRole("button", { name: "取消" }) as HTMLButtonElement;
    assert.equal(retryBtn.disabled, false);
  });
  await new Promise((r) => setTimeout(r, 400));
  assert.ok(
    viewB.queryByTestId("progress-notification-card"),
    "card must stay paused while pointer genuinely remains on card",
  );

  fireEvent.mouseLeave(cardB);
  await waitFor(
    () => assert.equal(viewB.queryByTestId("progress-notification-card"), null),
    { timeout: 1500 },
  );
});
