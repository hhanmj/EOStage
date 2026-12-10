import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React, { useState } from "react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { waitFor } from "@testing-library/react";
import { I18nProvider, setCurrentLocale } from "../../i18n/index.ts";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
} from "../../lib/desktopShellBridge.ts";
import { createBrowserFixtureDesktopShellBridge } from "../../lib/desktopShellBridgeFixture.ts";
import {
  ManualConditionsPanel,
  updateWorkbenchToolOptions,
} from "./ManualConditionsPanel.tsx";
import { DownloadDestinationConfirmation } from "@/components/DownloadDestinationConfirmation";
import { createDownloadAcquisitionDraft } from "@/lib/downloadDestinationConfirmation";
import { DownloadTaskRow } from "./DownloadTaskRow.tsx";
import { TaskDetailView } from "./DesktopDownloadDrawer.tsx";
import type { ApplicationTask } from "../../shell/api/types.ts";
import {
  planDemDownloadBbox,
  startDemDownloadBbox,
} from "../../lib/bridge.ts";

test.afterEach(() => {
  cleanup();
  clearTestDesktopShellBridge();
  setCurrentLocale("zh-CN");
  updateWorkbenchToolOptions({ lastDemPlanSummary: null });
});

function basePanelProps() {
  const noop = () => {};
  return {
    scientificMode: "dem" as const,
    onScientificModeChange: noop,
    onResetParams: noop,
    availableSources: [],
    activeResourceId: "dem.cop30.v1",
    onSelectSource: noop,
    productType: "",
    onProductTypeChange: noop,
    workingAoi: { west: 117.0, east: 117.2, south: 31.8, north: 32.0, crs: "EPSG:4326" },
    workingGeometry: null,
    aoiLabel: "Shushan",
    onReplaceAoi: async () => {},
    onPreviewAdminGeometry: noop,
    onImportVectorSuccess: noop,
    startDate: "2026-01-01",
    endDate: "2026-02-01",
    onStartDateChange: noop,
    onEndDateChange: noop,
    orbitDirection: null,
    onOrbitDirectionChange: noop,
    relativeOrbit: null,
    onRelativeOrbitChange: noop,
    frame: null,
    onFrameChange: noop,
    searching: false,
    onTriggerSearch: noop,
    demSource: "COP30",
    onDemSourceChange: noop,
  };
}

test("1. Standalone DEM panel removes duplicate DEM source dropdown and keeps read-only summary", () => {
  const view = render(
    <I18nProvider>
      <ManualConditionsPanel {...basePanelProps()} />
    </I18nProvider>,
  );

  // Duplicate DEM source select must NOT be present.
  assert.equal(view.queryByLabelText("DEM 数据源"), null);
  assert.equal(view.queryByLabelText("DEM source"), null);

  // Read-only summary (resolution + datum + geoid + channel) stays visible.
  assert.ok(view.getAllByText(/30m/).length >= 1);
  assert.ok(view.getAllByText(/EGM2008/).length >= 1);
});

test("2. Standalone DEM panel renders both independent checkboxes and live preview updates datum & outputs across all 4 combinations", async () => {
  updateWorkbenchToolOptions({
    lastDemPlanSummary: {
      ok: true,
      dataset: "COP30",
      tileCount: 1,
      sourceDatum: "EGM2008",
      targetDatum: "WGS84_ELLIPSOID",
      convertToWgs84Ellipsoid: true,
      exportSarscape: true,
      rawDemPath: "/tmp/dem/cop30.tif",
      ellipsoidDemPath: "/tmp/dem/cop30_ellipsoid.tif",
      sarscapeDemPath: "/tmp/dem/cop30_dem",
      outputDir: "/tmp/dem",
    },
  });

  function Harness() {
    const [wgs84, setWgs84] = useState(true);
    const [sarscape, setSarscape] = useState(true);
    return (
      <I18nProvider>
        <ManualConditionsPanel
          {...basePanelProps()}
          autoConvertEllipsoid={wgs84}
          onToggleAutoConvertEllipsoid={() => setWgs84((v) => !v)}
          exportSarscape={sarscape}
          onToggleExportSarscape={() => setSarscape((v) => !v)}
        />
      </I18nProvider>
    );
  }

  const view = render(<Harness />);
  const wgs84Checkbox = view.getByTestId("dem-toggle-wgs84-ellipsoid") as HTMLInputElement;
  const sarscapeCheckbox = view.getByTestId("dem-toggle-export-sarscape") as HTMLInputElement;

  // Combo (true, true)
  assert.equal(wgs84Checkbox.checked, true);
  assert.equal(sarscapeCheckbox.checked, true);
  let summary = view.getByTestId("dem-preview-plan-summary");
  assert.ok(summary.textContent?.includes("EGM2008 → WGS84 椭球高"));
  assert.ok(summary.textContent?.includes("原始 DEM"));
  assert.ok(summary.textContent?.includes("WGS84 椭球高 DEM"));
  assert.ok(summary.textContent?.includes("SARscape 数据"));
  assert.ok(summary.textContent?.includes("SARscape 头文件"));
  assert.ok(summary.textContent?.includes("SARscape 元数据"));

  // Combo (false, true): uncheck WGS84, keep SARscape
  fireEvent.click(wgs84Checkbox);
  await waitFor(() => {
    summary = view.getByTestId("dem-preview-plan-summary");
    assert.ok(summary.textContent?.includes("EGM2008 → EGM2008"));
  });
  assert.ok(!summary.textContent?.includes("WGS84 椭球高 DEM"));
  assert.ok(summary.textContent?.includes("SARscape 数据"));

  // Combo (false, false): uncheck SARscape too
  fireEvent.click(sarscapeCheckbox);
  await waitFor(() => {
    summary = view.getByTestId("dem-preview-plan-summary");
    assert.ok(!summary.textContent?.includes("SARscape 数据"));
  });
  assert.ok(summary.textContent?.includes("EGM2008 → EGM2008"));
  assert.ok(summary.textContent?.includes("原始 DEM"));

  // Combo (true, false): check WGS84, SARscape stays unchecked
  fireEvent.click(wgs84Checkbox);
  await waitFor(() => {
    summary = view.getByTestId("dem-preview-plan-summary");
    assert.ok(summary.textContent?.includes("EGM2008 → WGS84 椭球高"));
  });
  assert.ok(summary.textContent?.includes("WGS84 椭球高 DEM"));
  assert.ok(!summary.textContent?.includes("SARscape 数据"));
});

test("3. Companion 30m DEM in DownloadDestinationConfirmation exposes both independent sub-toggles and passes all flags", async () => {
  const confirmedPayloads: Array<{
    includeDem: boolean;
    demConvertToWgs84Ellipsoid?: boolean;
    demExportSarscape?: boolean;
  }> = [];

  const draft = createDownloadAcquisitionDraft({
    sourceBatchId: "batch-s1-1",
    sourceBatchRevision: 1,
    selectionScope: "checked",
    selectedProductIds: ["S1A_IW_SLC__1"],
    frozenResourceId: "asf.sentinel-1.slc.v1",
    acquisition: {
      kind: "generic_sar",
      frozenParameters: {
        dataset: "SENTINEL-1",
        product_type: "SLC",
        allow_companion_orbit: true,
        download_orbit: false,
        request_dem: false,
      },
    },
    destinationPrefill: "/Users/test/s1-out",
    layout: "direct",
    taskPolicy: "default",
    concurrency: 2,
  });

  const view = render(
    <I18nProvider>
      <DownloadDestinationConfirmation
        draft={draft}
        chooseDirectory={async () => "/Users/test/s1-out"}
        onCancel={() => {}}
        onConfirm={async () => {}}
        onConfirmSarCompanions={async (opts) => {
          confirmedPayloads.push({
            includeDem: opts.includeDem,
            demConvertToWgs84Ellipsoid: opts.demConvertToWgs84Ellipsoid,
            demExportSarscape: opts.demExportSarscape,
          });
        }}
      />
    </I18nProvider>,
  );

  // Sub-toggles are hidden until 30m DEM is checked.
  assert.equal(view.queryByTestId("confirm-dem-subtoggles"), null);

  fireEvent.click(view.getByTestId("confirm-checkbox-dem"));
  const wgs84Sub = view.getByTestId("confirm-checkbox-dem-wgs84") as HTMLInputElement;
  const sarscapeSub = view.getByTestId("confirm-checkbox-dem-sarscape") as HTMLInputElement;
  assert.equal(wgs84Sub.checked, true);
  assert.equal(sarscapeSub.checked, true);

  // Toggle WGS84 off while keeping SARscape on.
  fireEvent.click(wgs84Sub);
  assert.equal(wgs84Sub.checked, false);
  assert.equal(sarscapeSub.checked, true);

  const confirmBtn = view.getByRole("button", { name: /创建下载任务/ });
  fireEvent.click(confirmBtn);

  await waitFor(() => {
    assert.equal(confirmedPayloads.length, 1);
  });
  assert.deepEqual(confirmedPayloads[0], {
    includeDem: true,
    demConvertToWgs84Ellipsoid: false,
    demExportSarscape: true,
  });
});

test("4. DownloadTaskRow and TaskDetailView render all 5 dem_deliverables with role labels and sizes", async () => {
  const deliverables = [
    { role: "raw_dem", path: "/tmp/dem/cop30_merged.tif", size_bytes: 1024 * 1024 },
    { role: "ellipsoid_dem", path: "/tmp/dem/cop30_merged_ellipsoid.tif", size_bytes: 1024 * 1024 + 512 },
    { role: "sarscape_dem", path: "/tmp/dem/cop30_merged_dem", size_bytes: 2 * 1024 * 1024 },
    { role: "sarscape_hdr", path: "/tmp/dem/cop30_merged_dem.hdr", size_bytes: 420 },
    { role: "sarscape_sml", path: "/tmp/dem/cop30_merged_dem.sml", size_bytes: 890 },
  ];

  const demTask: ApplicationTask = {
    task_id: "dem-task-1",
    revision: 3,
    category: "dem_convert",
    name: "Copernicus DEM 30m (GLO-30)",
    provider: "COPERNICUS_AWS",
    source_provider_id: "dem.cop30.v1",
    dataset: "COP30",
    status: "completed",
    done_bytes: 4_195_614,
    total_bytes: 4_195_614,
    items_count: 1,
    completed_items_count: 1,
    failed_items_count: 0,
    output_dir: "/tmp/dem",
    scene_items: [
      {
        item_id: "dem-item-1",
        scene_id: "COP30",
        status: "completed",
        done_bytes: 4_195_614,
        total_bytes: 4_195_614,
        destination: "/tmp/dem/cop30_merged.tif",
        dem_deliverables: deliverables,
      },
    ],
  };

  const makeDemTaskPage = () => ({
    ok: true as const,
    page: {
      task_id: "dem-task-1",
      revision: 3,
      page_index: 0,
      page_size: 100,
      total_count: 1,
      source_total_bytes: null,
      network_bytes_received: null,
      items: [
        {
          ordinal: 0,
          checked: true,
          status: "completed" as const,
          bytes_completed: 4_195_614,
          total_bytes: 4_195_614,
          source_total_bytes: null,
          bytes_per_second: 0,
          attempt: 1,
          destination: "/tmp/dem/cop30_merged.tif",
          failure: null,
          finished_at: "2026-12-01T10:05:00Z",
          retryable: false,
          local_reuse: null,
          orbit_recheck: null,
          item: {
            item_id: "dem-item-1",
            provider_id: "dem.cop30.v1",
            display_name: "COP30",
            acquisition_datetime: null,
            footprint_geojson: null,
            metadata: {
              dem_deliverables: deliverables,
            },
            payload: {},
            asset_access: null,
            execution_policy: null,
          },
        },
      ],
    },
  });

  const fixtureBridge = createBrowserFixtureDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...fixtureBridge,
    kind: "tauri",
    application: {
      ...fixtureBridge.application,
      taskPage: async () => makeDemTaskPage(),
    } as never,
  });

  let openedCount = 0;
  const rowView = render(
    <I18nProvider>
      <DownloadTaskRow
        task={demTask}
        onOpenFolder={async () => {
          openedCount += 1;
        }}
      />
    </I18nProvider>,
  );

  // Expand the row to inspect deliverables.
  const expandBtn = rowView.getByRole("button", { name: /展开/ });
  fireEvent.click(expandBtn);

  await waitFor(() => {
    assert.ok(rowView.getByTestId("dem-deliverables-list"));
  }, { timeout: 3000 });
  assert.ok(rowView.getByTestId("dem-deliverable-row-raw_dem"));
  assert.ok(rowView.getByTestId("dem-deliverable-row-ellipsoid_dem"));
  assert.ok(rowView.getByTestId("dem-deliverable-row-sarscape_dem"));
  assert.ok(rowView.getByTestId("dem-deliverable-row-sarscape_hdr"));
  assert.ok(rowView.getByTestId("dem-deliverable-row-sarscape_sml"));

  const locateButtons = rowView.getAllByRole("button", { name: "定位文件" });
  assert.equal(locateButtons.length, 5);
  fireEvent.click(locateButtons[0]);
  await waitFor(() => {
    assert.equal(openedCount, 1);
  });

  cleanup();
  // Also test TaskDetailView (i detail view) reading item.metadata.dem_deliverables from task page.
  registerTestDesktopShellBridge({
    ...fixtureBridge,
    kind: "tauri",
    application: {
      ...fixtureBridge.application,
      taskPage: async () => makeDemTaskPage(),
    } as never,
  });

  const detailView = render(
    <I18nProvider>
      <TaskDetailView
        task={demTask}
        onBack={() => {}}
        onOpenFolder={async () => {
          openedCount += 1;
        }}
      />
    </I18nProvider>,
  );

  await waitFor(() => {
    assert.ok(detailView.getByTestId("detail-dem-deliverables"));
  });
  assert.ok(detailView.getByTestId("detail-dem-deliverable-raw_dem"));
  assert.ok(detailView.getByTestId("detail-dem-deliverable-ellipsoid_dem"));
  assert.ok(detailView.getByTestId("detail-dem-deliverable-sarscape_dem"));
  assert.ok(detailView.getByTestId("detail-dem-deliverable-sarscape_hdr"));
  assert.ok(detailView.getByTestId("detail-dem-deliverable-sarscape_sml"));
  assert.ok(detailView.getByText("已生成 5 个交付文件"));
});

test("5. bridge sends both convert_to_wgs84_ellipsoid and export_sarscape explicitly for all 4 combinations", async () => {
  const standaloneTaskPayloads: Record<string, unknown>[] = [];
  const standalonePlanPayloads: Record<string, unknown>[] = [];

  (globalThis as Record<string, unknown>).__TAURI_INTERNALS__ = {};
  (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
  const fixtureBridge = createBrowserFixtureDesktopShellBridge();
  const validCore = {
    readiness: { schema_version: 11, ready: true },
    workspace_context: {
      workspace_id: "workspace-dem",
      workspace_root: "/Users/test/ws",
      workspace_name: "Workspace",
      project_id: "project-dem",
      project_name: "Project",
      region_id: "region-dem",
      region_name: "Region",
    },
    region_aoi: {
      region_id: "region-dem",
      revision: 1,
      display_name: "TestAOI",
      bbox: [117.0, 31.8, 117.2, 32.0],
      geometry: {
        type: "Polygon",
        coordinates: [[[117.0, 31.8], [117.2, 31.8], [117.2, 32.0], [117.0, 32.0], [117.0, 31.8]]],
      },
      source: "drawn",
      updated_at: "2026-12-10T00:00:00Z",
    },
    region_aois: [],
    dem_source_identity: null,
    tasks: [],
    legacy_task_warnings: [],
    workbench: null,
  };

  registerTestDesktopShellBridge({
    ...fixtureBridge,
    kind: "tauri",
    application: {
      ...fixtureBridge.application,
      coreRestore: async () => ({
        ok: true,
        readiness: { contract: "application.v1", status: "ready", store_schema_version: 11 },
        core: validCore as never,
      }),
      standaloneDem: async (request) => {
        standalonePlanPayloads.push(request as unknown as Record<string, unknown>);
        return {
          ok: true,
          result: {
            ok: true,
            plan: {
              source_vertical_datum: "EGM2008",
              target_vertical_datum: request.convert_to_wgs84_ellipsoid ? "WGS84_ELLIPSOID" : "EGM2008",
              convert_to_wgs84_ellipsoid: Boolean(request.convert_to_wgs84_ellipsoid),
              export_sarscape: Boolean(request.export_sarscape),
            },
          },
        };
      },
      createStandaloneDemTask: async (request) => {
        standaloneTaskPayloads.push(request as unknown as Record<string, unknown>);
        return {
          ok: true,
          readiness: { contract: "application.v1", status: "ready", store_schema_version: 11 },
          core: {
            ...validCore,
            tasks: [
              {
                task_id: request.task_id,
                batch_id: null,
                provider_id: "dem.cop30.v1",
                dataset_id: "COP30",
                task_type: null,
                status: "queued",
                revision: 1,
                created_at: request.created_at,
                updated_at: request.created_at,
                total_items: 1,
                completed_items: 0,
                failed_items: 0,
                bytes_completed: 0,
                total_bytes: null,
                source_total_bytes: null,
                network_bytes_received: null,
                output_root: request.output_root,
                failure: null,
              },
            ],
          } as never,
        };
      },
    } as never,
  });

  const combos: Array<[boolean, boolean]> = [
    [false, false],
    [true, false],
    [false, true],
    [true, true],
  ];

  try {
    for (const [convertWgs84, exportSarscape] of combos) {
      const planRes = await planDemDownloadBbox(
        117.0,
        117.2,
        31.8,
        32.0,
        "/Users/test/dem-out",
        "COP30",
        "auto",
        { convertToWgs84Ellipsoid: convertWgs84, exportSarscape },
      );
      assert.equal(planRes.ok, true, JSON.stringify(planRes));
      if (planRes.ok) {
        const planObj = planRes.plan as Record<string, unknown>;
        assert.equal(
          planObj.target_vertical_datum,
          convertWgs84 ? "WGS84_ELLIPSOID" : "EGM2008",
        );
        assert.equal(planObj.convert_to_wgs84_ellipsoid, convertWgs84);
        assert.equal(planObj.export_sarscape, exportSarscape);
      }

      const startRes = await startDemDownloadBbox(
        117.0,
        117.2,
        31.8,
        32.0,
        "/Users/test/dem-out",
        "COP30",
        "auto",
        convertWgs84 || exportSarscape,
        "auto",
        { convertToWgs84Ellipsoid: convertWgs84, exportSarscape },
      );
      assert.equal(startRes.ok, true, JSON.stringify(startRes));
    }

    assert.equal(standalonePlanPayloads.length, 4);
    assert.equal(standaloneTaskPayloads.length, 4);
    for (let i = 0; i < combos.length; i += 1) {
      const [convertWgs84, exportSarscape] = combos[i];
      assert.equal(standalonePlanPayloads[i].convert_to_wgs84_ellipsoid, convertWgs84);
      assert.equal(standalonePlanPayloads[i].export_sarscape, exportSarscape);
      assert.equal(standaloneTaskPayloads[i].convert_to_wgs84_ellipsoid, convertWgs84);
      assert.equal(standaloneTaskPayloads[i].export_sarscape, exportSarscape);
    }
  } finally {
    delete (globalThis as Record<string, unknown>).__TAURI_INTERNALS__;
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
  }
});
