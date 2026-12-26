import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { within } from "@testing-library/react";
import { waitFor } from "@testing-library/react";
import { registerHooks } from "node:module";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { transformSync } from "esbuild";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
} from "@/lib/desktopShellBridge";
import { resetLastDownloadDirCacheForTests } from "@/lib/lastDownloadDir";
import { createWorkbenchTestDesktopShellBridge } from "../../test-utils/workbenchDesktopBridge";
import { opticalTaskReceiptFixture } from "../../test-utils/optical-task-fixture";
import type {
  DesktopSentinel2BandTaskRequest,
  DesktopStandaloneDemTaskRequest,
} from "@/lib/desktopShellBridge";
import type { CreateTaskOptions, SourceDescriptor, SourceView } from "@/shell/api/types";
import type { SceneRow } from "@/lib/bridge";

const scopedSource = (url: string) => `import.meta.env ??= { DEV: true };\n${readFileSync(fileURLToPath(url), "utf8")}`;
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
const OPTICAL_RESOURCE_ID = "science.sentinel-2.l2a.v1";
const DEFAULT_OUTPUT = "D:\\ScenePort\\default";
const CHOSEN_OUTPUT = "D:\\ScenePort\\chosen";

type TaskCall = {
  batchId: string;
  revision: number;
  itemIds: string[];
  options: CreateTaskOptions;
};

function source(resourceId: string, family: "sar" | "optical"): SourceDescriptor {
  return {
    resource_id: resourceId,
    group_id: family === "sar" ? "sentinel-1" : "sentinel-2",
    display_name_zh: family === "sar" ? "Sentinel-1" : "Sentinel-2 L2A",
    family,
    search_mode: family === "sar" ? "sar" : "catalogue_intent",
    filter_schema_id: family === "sar" ? null : "search.optical.sentinel-2.l2a.v1",
    filter_schema_revision: family === "sar" ? null : 1,
    result_cap: 100,
    accounts: family === "sar" ? ["earthdata"] : ["cdse"],
    network_default: "direct",
    availability: "available",
    availability_reason_zh: null,
  };
}

function view(resourceId: string, batchId: string): SourceView {
  return {
    resource_id: resourceId,
    batch_id: batchId,
    revision: 7,
    item_count: 2,
    searched_at: "2026-11-01T09:00:00Z",
    pending_request_id: null,
    last_error: null,
  };
}

function scene(resourceId: string, index: number): SceneRow {
  const optical = resourceId === OPTICAL_RESOURCE_ID;
  return {
    scene_id: `${optical ? "s2" : "s1"}-item-${index}`,
    platform: optical ? "Sentinel-2A" : "Sentinel-1A",
    product_type: optical ? "S2MSI2A" : "SLC",
    beam_mode: optical ? "" : "IW",
    polarization: optical ? "" : "VV+VH",
    acquisition_datetime: "2026-10-31T03:26:01Z",
    absolute_orbit: null,
    relative_orbit: null,
    path: null,
    frame: null,
    orbit_direction: optical ? "" : "ascending",
    has_url: false,
    native_metadata: {
      logical_dataset: optical ? "optical.sentinel-2.l2a" : "sentinel-1.slc",
      product_kind: optical ? "optical_scene" : "sar_scene",
    },
  };
}

function storeItem(resourceId: string, index: number) {
  const row = scene(resourceId, index);
  const optical = resourceId === OPTICAL_RESOURCE_ID;
  return {
    item_id: row.scene_id,
    provider_id: optical ? "copernicus.dataspace.odata" : "asf",
    display_name: row.scene_id,
    acquisition_datetime: row.acquisition_datetime,
    footprint_geojson: null,
    metadata: {
      logical_dataset: optical ? "optical.sentinel-2.l2a" : "sentinel-1.slc",
      product_kind: optical ? "optical_scene" : "sar_scene",
      product_type: row.product_type,
      platform: row.platform,
      beam_mode: row.beam_mode,
      polarization: row.polarization,
      orbit_direction: row.orbit_direction,
      properties: optical ? { product_type: row.product_type } : {},
    },
    payload: {},
    asset_access: { expected_size_bytes: 1024 },
    execution_policy: null,
  };
}

function installBridge(
  resourceId: string,
  family: "sar" | "optical",
  opts?: { withDemCore?: boolean },
) {
  const taskCalls: TaskCall[] = [];
  const bandTaskCalls: DesktopSentinel2BandTaskRequest[] = [];
  const demCalls: DesktopStandaloneDemTaskRequest[] = [];
  const batchReads: string[] = [];
  let batchNumber = 1;
  let views = [view(resourceId, "batch-1")];
  const base = createWorkbenchTestDesktopShellBridge();
  const currentSource = source(resourceId, family);
  const sources = family === "sar"
    ? [currentSource, source(OPTICAL_RESOURCE_ID, "optical")]
    : [source(SAR_RESOURCE_ID, "sar"), currentSource];

  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      ...(opts?.withDemCore
        ? {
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
                { task_id: "init", output_root: DEFAULT_OUTPUT, created_at: "2026-11-01T09:00:00Z" },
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
          }
        : {}),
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
        default_output_root: DEFAULT_OUTPUT,
      }),
      createSentinel2BandTask: async (request) => {
        bandTaskCalls.push(request);
        return opticalTaskReceiptFixture(request, "sentinel2-bands-");
      },
      createStandaloneDemTask: async (request) => {
        demCalls.push(request);
        return opticalTaskReceiptFixture(request, "dem-");
      },
      unified: {
        ...base.application.unified,
        listSources: async () => sources,
        sourceViews: async () => views,
        searchStart: async (request) => {
          batchNumber += 1;
          views = [view(request.resource_id, `batch-${batchNumber}`)];
          return {
            request_id: "search-next",
            resource_id: request.resource_id,
            stage: "requesting",
            requests_done: 0,
            items_kept: 0,
            items_cap: 100,
            elapsed_ms: 0,
            message_zh: "检索中",
            terminal: false,
            error: null,
          };
        },
        searchProgress: async (requestId) => ({
          request_id: requestId,
          resource_id: resourceId,
          stage: "done",
          requests_done: 1,
          items_kept: 2,
          items_cap: 100,
          elapsed_ms: 250,
          message_zh: "检索完成",
          terminal: true,
          error: null,
        }),
        batchPage: async (batchId, revision, page, pageSize) => {
          batchReads.push(batchId);
          return {
            batch_id: batchId,
            revision,
            page,
            page_size: pageSize,
            total_count: 2,
            items: [storeItem(resourceId, 1), storeItem(resourceId, 2)],
            rows: [],
          };
        },
        createTask: async (batchId, revision, itemIds, options) => {
          taskCalls.push({ batchId, revision, itemIds, options });
          return { task_id: `task-${taskCalls.length}`, revision: 1, status: "queued", created: true };
        },
      },
      ...(family === "optical"
        ? {
            cdseSessionStatus: async () => ({
              ok: true as const,
              status: {
                network_mode: "direct" as const,
                authenticated: true,
                refresh_available: true,
                expires_in_seconds: 600,
              },
            }),
          }
        : {}),
    },
    dialog: {
      ...base.dialog,
      pickDirectory: async () => ({ ok: true, path: CHOSEN_OUTPUT }),
    },
  });
  return { taskCalls, bandTaskCalls, demCalls, batchReads };
}

async function renderWorkbench(resourceId = SAR_RESOURCE_ID) {
  window.location.hash = "#/workbench";
  const rendered = render(<DesktopWorkbench dark={false} onToggleDark={() => {}} />);
  await waitFor(() => assert.ok(rendered.getByTestId("manual-workbench")));
  if (resourceId !== SAR_RESOURCE_ID) {
    const select = await waitFor(() => rendered.getByTestId("manual-workbench").querySelector(
      `select:has(option[value="${resourceId}"])`,
    ) as HTMLSelectElement);
    fireEvent.change(select, { target: { value: resourceId } });
  }
  await waitFor(() => assert.ok(rendered.container.querySelector(`[data-scene-id="${resourceId === SAR_RESOURCE_ID ? "s1" : "s2"}-item-1"]`)));
  return rendered;
}

function rowDownload(view: ReturnType<typeof render>, index: number, family: "sar" | "optical" = "sar") {
  const row = view.container.querySelector(`[data-scene-id="${family === "sar" ? "s1" : "s2"}-item-${index}"]`);
  assert.ok(row, `missing result row ${index}`);
  return within(row as HTMLElement).getByRole("button", { name: "下载", exact: true });
}

test.afterEach(() => {
  cleanup();
  clearTestDesktopShellBridge();
  resetLastDownloadDirCacheForTests();
  window.localStorage.clear();
  window.location.hash = "";
});

test("SAR row downloads always confirm, persist last confirmed directory across new search, and offer Reset to default", async () => {
  const { taskCalls, batchReads } = installBridge(SAR_RESOURCE_ID, "sar");
  const rendered = await renderWorkbench();

  fireEvent.click(rowDownload(rendered, 1));
  const dialog = await rendered.findByRole("dialog", { name: "确认下载任务" });
  assert.equal(taskCalls.length, 0);
  assert.equal((within(dialog).getByLabelText("目的目录") as HTMLInputElement).value, DEFAULT_OUTPUT);
  const orbitCheckbox = within(dialog).getByRole("checkbox", { name: "同时下载精密轨道（Orbit / POEORB）" }) as HTMLInputElement;
  assert.equal(orbitCheckbox.checked, true);
  assert.ok(within(dialog).queryByText("已默认附带精密轨道") === null);

  fireEvent.click(within(dialog).getByRole("button", { name: "选择目录" }));
  await waitFor(() => assert.equal((within(dialog).getByLabelText("目的目录") as HTMLInputElement).value, CHOSEN_OUTPUT));
  fireEvent.click(within(dialog).getByRole("button", { name: "创建下载任务" }));
  await waitFor(() => assert.equal(taskCalls.length, 1));
  await waitFor(() => assert.ok(rendered.queryByRole("dialog", { name: "确认下载任务" }) === null));
  assert.deepEqual(taskCalls[0], {
    batchId: "batch-1",
    revision: 7,
    itemIds: ["s1-item-1"],
    options: { output_root: CHOSEN_OUTPUT, concurrency: 3, layout: "sar_dataset_processing", include_precise_orbit: true },
  });

  // Second row in the same batch MUST still open confirmation with prefilled directory & switches.
  fireEvent.click(rowDownload(rendered, 2));
  const secondDialog = await rendered.findByRole("dialog", { name: "确认下载任务" });
  assert.equal(taskCalls.length, 1);
  assert.equal((within(secondDialog).getByLabelText("目的目录") as HTMLInputElement).value, CHOSEN_OUTPUT);
  const secondOrbitCheckbox = within(secondDialog).getByRole("checkbox", { name: "同时下载精密轨道（Orbit / POEORB）" }) as HTMLInputElement;
  assert.equal(secondOrbitCheckbox.checked, true);

  // User overrides orbit switch in the second dialog -> submitted options use the new value.
  fireEvent.click(secondOrbitCheckbox);
  assert.equal(secondOrbitCheckbox.checked, false);
  fireEvent.click(within(secondDialog).getByRole("button", { name: "创建下载任务" }));
  await waitFor(() => assert.equal(taskCalls.length, 2));
  await waitFor(() => assert.ok(rendered.queryByRole("dialog", { name: "确认下载任务" }) === null));
  assert.deepEqual(taskCalls[1], {
    batchId: "batch-1",
    revision: 7,
    itemIds: ["s1-item-2"],
    options: { output_root: CHOSEN_OUTPUT, concurrency: 3, layout: "sar_dataset_processing", include_precise_orbit: false },
  });

  fireEvent.click(rendered.getByRole("button", { name: "检索", exact: true }));
  await waitFor(() => assert.ok(batchReads.includes("batch-2")));
  fireEvent.click(rowDownload(rendered, 1));
  const nextSearchDialog = await rendered.findByRole("dialog", { name: "确认下载任务" });
  // Remembered last-used dir persists across new searches; Reset to default restores Settings default.
  assert.equal((within(nextSearchDialog).getByLabelText("目的目录") as HTMLInputElement).value, CHOSEN_OUTPUT);
  fireEvent.click(within(nextSearchDialog).getByTestId("reset-default-download-dir"));
  assert.equal((within(nextSearchDialog).getByLabelText("目的目录") as HTMLInputElement).value, DEFAULT_OUTPUT);
  assert.equal(taskCalls.length, 2);
});

test("cancelling the row confirmation does not confirm the batch", async () => {
  const { taskCalls } = installBridge(SAR_RESOURCE_ID, "sar");
  const rendered = await renderWorkbench();

  fireEvent.click(rowDownload(rendered, 1));
  let dialog = await rendered.findByRole("dialog", { name: "确认下载任务" });
  fireEvent.click(within(dialog).getByRole("button", { name: "取消", exact: true }));
  await waitFor(() => assert.equal(rendered.queryByRole("dialog", { name: "确认下载任务" }), null));
  assert.equal(taskCalls.length, 0);

  fireEvent.click(rowDownload(rendered, 1));
  dialog = await rendered.findByRole("dialog", { name: "确认下载任务" });
  assert.ok(dialog);
  assert.equal(taskCalls.length, 0);
});

test("checked downloads always confirm, create one task for all checked ids, and cancel creates nothing", async () => {
  const { taskCalls } = installBridge(SAR_RESOURCE_ID, "sar");
  const rendered = await renderWorkbench();

  fireEvent.click(within(rendered.container.querySelector('[data-scene-id="s1-item-1"]') as HTMLElement)
    .getByRole("button", { name: "勾选", exact: true }));
  fireEvent.click(within(rendered.container.querySelector('[data-scene-id="s1-item-2"]') as HTMLElement)
    .getByRole("button", { name: "勾选", exact: true }));
  fireEvent.click(rendered.getByRole("button", { name: "加入下载队列", exact: true }));
  let dialog = await rendered.findByRole("dialog", { name: "确认下载任务" });
  assert.equal(taskCalls.length, 0);
  assert.equal(within(dialog).getByText("内容：", { exact: true }).parentElement?.textContent, "内容：2 个产品");

  const checkedOrbitCheckbox = within(dialog).getByRole("checkbox", { name: "同时下载精密轨道（Orbit / POEORB）" }) as HTMLInputElement;
  assert.equal(checkedOrbitCheckbox.checked, true);
  assert.ok(within(dialog).queryByText("已默认附带精密轨道") === null);

  fireEvent.click(within(dialog).getByRole("button", { name: "选择目录" }));
  await waitFor(() => assert.equal((within(dialog).getByLabelText("目的目录") as HTMLInputElement).value, CHOSEN_OUTPUT));
  fireEvent.click(within(dialog).getByRole("button", { name: "创建下载任务" }));
  await waitFor(() => assert.equal(taskCalls.length, 1));
  assert.deepEqual(taskCalls[0], {
    batchId: "batch-1",
    revision: 7,
    itemIds: ["s1-item-1", "s1-item-2"],
    options: { output_root: CHOSEN_OUTPUT, concurrency: 3, layout: "sar_dataset_processing", include_precise_orbit: true },
  });
  await waitFor(() => assert.equal(
    (rendered.getByRole("button", { name: "加入下载队列", exact: true }) as HTMLButtonElement).disabled,
    true,
  ));

  // The checked confirmation prefills the subsequent single-row confirmation dialog without skipping it.
  fireEvent.click(rowDownload(rendered, 1));
  const rowDialog = await rendered.findByRole("dialog", { name: "确认下载任务" });
  assert.equal(taskCalls.length, 1);
  assert.equal((within(rowDialog).getByLabelText("目的目录") as HTMLInputElement).value, CHOSEN_OUTPUT);
  assert.equal(
    (within(rowDialog).getByRole("checkbox", { name: "同时下载精密轨道（Orbit / POEORB）" }) as HTMLInputElement).checked,
    true,
  );
  fireEvent.click(within(rowDialog).getByRole("button", { name: "创建下载任务" }));
  await waitFor(() => assert.equal(taskCalls.length, 2));
  await waitFor(() => assert.ok(rendered.queryByRole("dialog", { name: "确认下载任务" }) === null));
  assert.equal(taskCalls[1].options.output_root, CHOSEN_OUTPUT);
  assert.equal(taskCalls[1].options.include_precise_orbit, true);

  fireEvent.click(within(rendered.container.querySelector('[data-scene-id="s1-item-2"]') as HTMLElement)
    .getByRole("button", { name: "勾选", exact: true }));
  fireEvent.click(rendered.getByRole("button", { name: "加入下载队列", exact: true }));
  dialog = await rendered.findByRole("dialog", { name: "确认下载任务" });
  assert.equal(taskCalls.length, 2);
  fireEvent.click(within(dialog).getByRole("button", { name: "取消", exact: true }));
  await waitFor(() => assert.equal(rendered.queryByRole("dialog", { name: "确认下载任务" }), null));
  assert.equal(taskCalls.length, 2);

  fireEvent.click(rendered.getByRole("button", { name: "加入下载队列", exact: true }));
  assert.ok(await rendered.findByRole("dialog", { name: "确认下载任务" }));
  assert.equal(taskCalls.length, 2);
});

test("optical row downloads always confirm, prefill previous directory/delivery/bands, and use modified choices on the second row", async () => {
  const { taskCalls, bandTaskCalls } = installBridge(OPTICAL_RESOURCE_ID, "optical");
  const rendered = await renderWorkbench(OPTICAL_RESOURCE_ID);

  fireEvent.click(rowDownload(rendered, 1, "optical"));
  const dialog = await rendered.findByRole("dialog", { name: "确认下载任务" });
  assert.equal(taskCalls.length, 0);
  assert.equal(bandTaskCalls.length, 0);
  // Sentinel-2 L2A confirmation exposes product label & explicit SAFE / analysis-band choice.
  assert.ok(within(dialog).getByText("Sentinel-2 L2A", { exact: true }));
  assert.ok(within(dialog).getByRole("radio", { name: /完整 SAFE 产品/ }));
  assert.ok(within(dialog).getByRole("radio", { name: /分析波段/ }));
  assert.ok(within(dialog).queryByText("generic_sar", { exact: true }) === null);
  assert.ok(within(dialog).queryByRole("checkbox", { name: "同时下载精密轨道（Orbit / POEORB）" }) === null);
  assert.ok(within(dialog).queryByText("已默认附带精密轨道") === null);

  fireEvent.click(within(dialog).getByRole("button", { name: "选择目录" }));
  await waitFor(() => assert.equal((within(dialog).getByLabelText("目的目录") as HTMLInputElement).value, CHOSEN_OUTPUT));
  fireEvent.click(within(dialog).getByRole("radio", { name: /分析波段/ }));
  fireEvent.click(within(dialog).getByRole("radio", { name: /^真彩色/ }));
  fireEvent.click(within(dialog).getByRole("button", { name: "创建下载任务" }));
  await waitFor(() => assert.equal(bandTaskCalls.length, 1));
  await waitFor(() => assert.ok(rendered.queryByRole("dialog", { name: "确认下载任务" }) === null));
  assert.equal(bandTaskCalls[0].item_id, "s2-item-1");
  assert.equal(bandTaskCalls[0].output_root, CHOSEN_OUTPUT);
  assert.deepEqual(bandTaskCalls[0].asset_keys, ["B02", "B03", "B04"]);

  // Second optical row MUST still open confirmation with directory, delivery form, and band preset prefilled.
  fireEvent.click(rowDownload(rendered, 2, "optical"));
  const secondDialog = await rendered.findByRole("dialog", { name: "确认下载任务" });
  assert.equal(bandTaskCalls.length, 1);
  assert.equal((within(secondDialog).getByLabelText("目的目录") as HTMLInputElement).value, CHOSEN_OUTPUT);
  assert.equal((within(secondDialog).getByRole("radio", { name: /分析波段/ }) as HTMLInputElement).checked, true);
  assert.equal((within(secondDialog).getByRole("radio", { name: /^真彩色/ }) as HTMLInputElement).checked, true);

  // Switch band preset in the second dialog -> submitted asset_keys match the second confirmation.
  fireEvent.click(within(secondDialog).getByRole("radio", { name: /^植被/ }));
  fireEvent.click(within(secondDialog).getByRole("button", { name: "创建下载任务" }));
  await waitFor(() => assert.equal(bandTaskCalls.length, 2));
  await waitFor(() => assert.ok(rendered.queryByRole("dialog", { name: "确认下载任务" }) === null));
  assert.equal(bandTaskCalls[1].item_id, "s2-item-2");
  assert.equal(bandTaskCalls[1].output_root, CHOSEN_OUTPUT);
  assert.deepEqual(bandTaskCalls[1].asset_keys, ["B04", "B08"]);
});

test("unchecking precise orbit in dialog cancels companion orbit, prefills next row dialog, and persists preference", async () => {
  const { taskCalls, batchReads } = installBridge(SAR_RESOURCE_ID, "sar");
  const rendered = await renderWorkbench();

  fireEvent.click(rowDownload(rendered, 1));
  const dialog = await rendered.findByRole("dialog", { name: "确认下载任务" });
  const orbitCheckbox = within(dialog).getByRole("checkbox", { name: "同时下载精密轨道（Orbit / POEORB）" }) as HTMLInputElement;
  assert.equal(orbitCheckbox.checked, true);
  assert.ok(within(dialog).queryByText("已默认附带精密轨道") === null);

  // Uncheck the precise orbit checkbox
  fireEvent.click(orbitCheckbox);
  assert.equal(orbitCheckbox.checked, false);
  assert.ok(within(dialog).queryByText("已默认附带精密轨道") === null);

  fireEvent.click(within(dialog).getByRole("button", { name: "创建下载任务" }));
  await waitFor(() => assert.equal(taskCalls.length, 1));
  await waitFor(() => assert.ok(rendered.queryByRole("dialog", { name: "确认下载任务" }) === null));
  assert.equal(taskCalls[0].options.include_precise_orbit, false);

  // Subsequent download in same batch still opens confirmation with orbit prefilled false.
  fireEvent.click(rowDownload(rendered, 2));
  const secondDialog = await rendered.findByRole("dialog", { name: "确认下载任务" });
  assert.equal(taskCalls.length, 1);
  const secondCheckbox = within(secondDialog).getByRole("checkbox", { name: "同时下载精密轨道（Orbit / POEORB）" }) as HTMLInputElement;
  assert.equal(secondCheckbox.checked, false);
  fireEvent.click(within(secondDialog).getByRole("button", { name: "创建下载任务" }));
  await waitFor(() => assert.equal(taskCalls.length, 2));
  await waitFor(() => assert.ok(rendered.queryByRole("dialog", { name: "确认下载任务" }) === null));
  assert.equal(taskCalls[1].options.include_precise_orbit, false);

  // In a new search, the remembered preference is false (uncheck persisted)
  fireEvent.click(rendered.getByRole("button", { name: "检索", exact: true }));
  await waitFor(() => assert.ok(batchReads.includes("batch-2")));
  fireEvent.click(rowDownload(rendered, 1));
  const newDialog = await rendered.findByRole("dialog", { name: "确认下载任务" });
  const newCheckbox = within(newDialog).getByRole("checkbox", { name: "同时下载精密轨道（Orbit / POEORB）" }) as HTMLInputElement;
  assert.equal(newCheckbox.checked, false);
  assert.ok(within(newDialog).queryByText("已默认附带精密轨道") === null);
});

test("SAR companion toggles (GACOS, DEM, WGS84 ellipsoid, SARscape) prefill the second row dialog and honor edits", async () => {
  const { taskCalls, demCalls } = installBridge(SAR_RESOURCE_ID, "sar", { withDemCore: true });
  const rendered = await renderWorkbench();

  fireEvent.click(rowDownload(rendered, 1));
  const dialog = await rendered.findByRole("dialog", { name: "确认下载任务" });
  fireEvent.click(within(dialog).getByRole("button", { name: "选择目录" }));
  await waitFor(() => assert.equal((within(dialog).getByLabelText("目的目录") as HTMLInputElement).value, CHOSEN_OUTPUT));

  const orbitCheckbox = within(dialog).getByRole("checkbox", { name: "同时下载精密轨道（Orbit / POEORB）" }) as HTMLInputElement;
  const gacosCheckbox = within(dialog).getByTestId("confirm-checkbox-gacos") as HTMLInputElement;
  const demCheckbox = within(dialog).getByTestId("confirm-checkbox-dem") as HTMLInputElement;

  fireEvent.click(orbitCheckbox);
  fireEvent.click(gacosCheckbox);
  fireEvent.click(demCheckbox);

  const wgs84Checkbox = await within(dialog).findByTestId("confirm-checkbox-dem-wgs84") as HTMLInputElement;
  const sarscapeCheckbox = within(dialog).getByTestId("confirm-checkbox-dem-sarscape") as HTMLInputElement;
  assert.equal(wgs84Checkbox.checked, true);
  assert.equal(sarscapeCheckbox.checked, true);
  fireEvent.click(wgs84Checkbox);
  assert.equal(wgs84Checkbox.checked, false);

  fireEvent.click(within(dialog).getByRole("button", { name: "创建下载任务" }));
  await waitFor(() => assert.equal(taskCalls.length, 1));
  await waitFor(() => assert.equal(demCalls.length, 1));
  await waitFor(() => assert.ok(rendered.queryByRole("dialog", { name: "确认下载任务" }) === null));

  assert.equal(taskCalls[0].options.output_root, CHOSEN_OUTPUT);
  assert.equal(taskCalls[0].options.include_precise_orbit, false);
  assert.equal(demCalls[0].convert_to_wgs84_ellipsoid, false);
  assert.equal(demCalls[0].export_sarscape, true);

  // Second row opens dialog with all companion options prefilled from row 1.
  fireEvent.click(rowDownload(rendered, 2));
  const secondDialog = await rendered.findByRole("dialog", { name: "确认下载任务" });
  assert.equal((within(secondDialog).getByLabelText("目的目录") as HTMLInputElement).value, CHOSEN_OUTPUT);
  const secondOrbit = within(secondDialog).getByRole("checkbox", { name: "同时下载精密轨道（Orbit / POEORB）" }) as HTMLInputElement;
  const secondGacos = within(secondDialog).getByTestId("confirm-checkbox-gacos") as HTMLInputElement;
  const secondDem = within(secondDialog).getByTestId("confirm-checkbox-dem") as HTMLInputElement;
  const secondWgs84 = within(secondDialog).getByTestId("confirm-checkbox-dem-wgs84") as HTMLInputElement;
  const secondSarscape = within(secondDialog).getByTestId("confirm-checkbox-dem-sarscape") as HTMLInputElement;

  assert.equal(secondOrbit.checked, false);
  assert.equal(secondGacos.checked, true);
  assert.equal(secondDem.checked, true);
  assert.equal(secondWgs84.checked, false);
  assert.equal(secondSarscape.checked, true);

  // Override orbit, GACOS, and DEM sub-toggles in the second dialog -> submitted values reflect row 2 edits.
  fireEvent.click(secondOrbit);
  fireEvent.click(secondGacos);
  fireEvent.click(secondWgs84);
  fireEvent.click(secondSarscape);
  fireEvent.click(within(secondDialog).getByRole("button", { name: "创建下载任务" }));

  await waitFor(() => assert.equal(taskCalls.length, 2));
  await waitFor(() => assert.equal(demCalls.length, 2));
  await waitFor(() => assert.ok(rendered.queryByRole("dialog", { name: "确认下载任务" }) === null));
  assert.equal(taskCalls[1].itemIds[0], "s1-item-2");
  assert.equal(taskCalls[1].options.output_root, CHOSEN_OUTPUT);
  assert.equal(taskCalls[1].options.include_precise_orbit, true);
  assert.equal(demCalls[1].convert_to_wgs84_ellipsoid, true);
  assert.equal(demCalls[1].export_sarscape, false);

  // Third click in the same batch confirms that row 2's edits (GACOS false, WGS84 true, SARscape false) prefill next.
  fireEvent.click(rowDownload(rendered, 1));
  const thirdDialog = await rendered.findByRole("dialog", { name: "确认下载任务" });
  assert.equal((within(thirdDialog).getByTestId("confirm-checkbox-gacos") as HTMLInputElement).checked, false);
  assert.equal((within(thirdDialog).getByTestId("confirm-checkbox-dem-wgs84") as HTMLInputElement).checked, true);
  assert.equal((within(thirdDialog).getByTestId("confirm-checkbox-dem-sarscape") as HTMLInputElement).checked, false);
  fireEvent.click(within(thirdDialog).getByRole("button", { name: "取消", exact: true }));
  await waitFor(() => assert.ok(rendered.queryByRole("dialog", { name: "确认下载任务" }) === null));
});

test("primary task creation failure closes modal immediately, surfaces Retry in Download Center, never starts companion DEM, and Retry succeeds", async () => {
  const { taskCalls, demCalls } = installBridge(SAR_RESOURCE_ID, "sar", { withDemCore: true });
  const prevBase = (await import("@/lib/desktopShellBridge")).getDesktopShellBridge();
  let failOnce = true;
  registerTestDesktopShellBridge({
    ...prevBase,
    application: {
      ...prevBase.application,
      unified: {
        ...prevBase.application.unified,
        createTask: async (batchId, revision, itemIds, options) => {
          taskCalls.push({ batchId, revision, itemIds, options });
          if (failOnce) {
            failOnce = false;
            throw new Error("主下载队列创建被拒绝");
          }
          return { task_id: `task-${taskCalls.length}`, revision: 1, status: "queued", created: true };
        },
      },
    },
  });

  const rendered = await renderWorkbench();
  fireEvent.click(rowDownload(rendered, 1));
  const dialog = await rendered.findByRole("dialog", { name: "确认下载任务" });
  fireEvent.click(within(dialog).getByTestId("confirm-checkbox-dem"));

  fireEvent.click(within(dialog).getByRole("button", { name: "创建下载任务" }));
  await waitFor(() => assert.equal(rendered.queryByRole("dialog", { name: "确认下载任务" }), null));
  await waitFor(() => assert.equal(taskCalls.length, 1));
  const retryBtn = await rendered.findByTestId("prep-retry-btn");
  assert.ok(rendered.container.textContent?.includes("主下载队列创建被拒绝"));
  assert.equal(demCalls.length, 0, "companion DEM MUST NOT be started when primary download creation fails");

  fireEvent.click(retryBtn);
  await waitFor(() => assert.equal(taskCalls.length, 2));
  await waitFor(() => assert.equal(demCalls.length, 1));
  await waitFor(() => assert.equal(rendered.queryByTestId("prep-retry-btn"), null));
});

test("same-source optical async draft race ignores stale earlier response and never re-opens dismissed dialog", async () => {
  installBridge(OPTICAL_RESOURCE_ID, "optical");
  const prevBase = (await import("@/lib/desktopShellBridge")).getDesktopShellBridge();
  let statusCallCount = 0;
  let releaseFirstStatus: (() => void) | null = null;

  registerTestDesktopShellBridge({
    ...prevBase,
    application: {
      ...prevBase.application,
      cdseSessionStatus: () => {
        statusCallCount += 1;
        if (statusCallCount === 1) {
          return new Promise((resolve) => {
            releaseFirstStatus = () =>
              resolve({
                ok: true as const,
                status: {
                  network_mode: "direct" as const,
                  authenticated: true,
                  refresh_available: true,
                  expires_in_seconds: 600,
                },
              });
          });
        }
        return Promise.resolve({
          ok: true as const,
          status: {
            network_mode: "direct" as const,
            authenticated: true,
            refresh_available: true,
            expires_in_seconds: 600,
          },
        });
      },
    },
  });

  const rendered = await renderWorkbench(OPTICAL_RESOURCE_ID);
  // Start slow draft #1 (row 1), then fast draft #2 (row 2) on the exact same optical source
  fireEvent.click(rowDownload(rendered, 1, "optical"));
  await waitFor(() => assert.equal(statusCallCount, 1));
  fireEvent.click(rowDownload(rendered, 2, "optical"));

  const dialogForRow2 = await rendered.findByRole("dialog", { name: "确认下载任务" });
  fireEvent.click(within(dialogForRow2).getByTestId("toggle-scene-manifest"));
  assert.ok(dialogForRow2.textContent?.includes("s2-item-2"));

  // Resolve delayed draft #1 -> must be ignored and must not overwrite row 2's confirmation
  releaseFirstStatus?.();
  await new Promise((r) => setTimeout(r, 30));
  const currentDialog = rendered.getByRole("dialog", { name: "确认下载任务" });
  assert.ok(currentDialog.textContent?.includes("s2-item-2"));
  assert.equal(currentDialog.textContent?.includes("s2-item-1"), false);

  // Also test cancelling a slow request before it resolves never re-opens dismissed dialog
  statusCallCount = 0;
  releaseFirstStatus = null;
  fireEvent.click(within(currentDialog).getByRole("button", { name: "取消", exact: true }));
  await waitFor(() => assert.ok(rendered.queryByRole("dialog", { name: "确认下载任务" }) === null));

  fireEvent.click(rowDownload(rendered, 1, "optical"));
  await waitFor(() => assert.equal(statusCallCount, 1));
  // Open fast draft #2 and cancel it, then resolve slow #1 -> dialog stays closed
  fireEvent.click(rowDownload(rendered, 2, "optical"));
  const fastDialog = await rendered.findByRole("dialog", { name: "确认下载任务" });
  fireEvent.click(within(fastDialog).getByRole("button", { name: "取消", exact: true }));
  await waitFor(() => assert.ok(rendered.queryByRole("dialog", { name: "确认下载任务" }) === null));

  releaseFirstStatus?.();
  await new Promise((r) => setTimeout(r, 30));
  assert.ok(rendered.queryByRole("dialog", { name: "确认下载任务" }) === null);
});

test("failed optical confirmation closes modal immediately and Download Center Retry leaves zero lingering failed preparation banners", async () => {
  const { bandTaskCalls } = installBridge(OPTICAL_RESOURCE_ID, "optical");
  const prevBase = (await import("@/lib/desktopShellBridge")).getDesktopShellBridge();
  let failOnce = true;

  registerTestDesktopShellBridge({
    ...prevBase,
    application: {
      ...prevBase.application,
      createSentinel2BandTask: async (request) => {
        bandTaskCalls.push(request);
        if (failOnce) {
          failOnce = false;
          throw new Error("光学签名准备工作台拒绝");
        }
        return opticalTaskReceiptFixture(request, "sentinel2-bands-");
      },
    },
  });

  const rendered = await renderWorkbench(OPTICAL_RESOURCE_ID);
  fireEvent.click(rowDownload(rendered, 1, "optical"));
  const dialog = await rendered.findByRole("dialog", { name: "确认下载任务" });
  fireEvent.click(within(dialog).getByRole("radio", { name: /分析波段/ }));
  fireEvent.click(within(dialog).getByRole("button", { name: "创建下载任务" }));

  await waitFor(() => assert.equal(rendered.queryByRole("dialog", { name: "确认下载任务" }), null));
  await waitFor(() => assert.equal(bandTaskCalls.length, 1));
  const retryBtn = await rendered.findByTestId("prep-retry-btn");
  assert.ok(rendered.container.textContent?.includes("光学签名准备工作台拒绝"));

  // Retry cleanly inside Download Center -> succeeds and clears failed preparation card
  fireEvent.click(retryBtn);
  await waitFor(() => assert.equal(bandTaskCalls.length, 2));
  await waitFor(() =>
    assert.ok(
      rendered.queryAllByText(/下载中心|下载队列/).length > 0 ||
        rendered.queryByTestId("download-drawer") !== null,
    ),
  );
  await waitFor(() => assert.equal(rendered.queryByTestId("prep-retry-btn"), null));
  assert.equal(
    rendered.container.textContent?.includes("光学签名准备工作台拒绝"),
    false,
    "resolved Download Center Retry must leave zero lingering failed preparation banners",
  );
});
