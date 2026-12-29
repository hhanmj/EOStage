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
import { startCompanionDemForExplicitBbox } from "../../lib/companionDownloadLogic.ts";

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
    destinationPrefill: "E:/EOStage/s1-out",
    layout: "direct",
    taskPolicy: "default",
    concurrency: 2,
  });

  const view = render(
    <I18nProvider>
      <DownloadDestinationConfirmation
        draft={draft}
        chooseDirectory={async () => "E:/EOStage/s1-out"}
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

  // Blocker-1: clicking locate button inside TaskDetailView must not throw ReferenceError.
  const detailLocateButtons = detailView.getAllByRole("button", { name: "定位文件" });
  assert.equal(detailLocateButtons.length, 5);
  fireEvent.click(detailLocateButtons[0]);
  await waitFor(() => {
    assert.equal(openedCount, 2);
  });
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
      workspace_root: "/tmp/eostage-test/ws",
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
        "/tmp/eostage-test/dem-out",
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
        "/tmp/eostage-test/dem-out",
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

test("6. Major-2: unchecking 30m DEM alone still calls onConfirmSarCompanions with includeDem=false", async () => {
  const companionPayloads: Array<{ includeDem: boolean }> = [];
  const confirmedFrozenParams: Array<Record<string, unknown>> = [];

  const draft = createDownloadAcquisitionDraft({
    sourceBatchId: "batch-s1-uncheck",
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
        request_dem: true,
        dem_convert_to_wgs84_ellipsoid: true,
        dem_export_sarscape: false,
      },
    },
    destinationPrefill: "E:/EOStage/s1-out",
    layout: "direct",
    taskPolicy: "default",
    concurrency: 2,
  });

  const view = render(
    <I18nProvider>
      <DownloadDestinationConfirmation
        draft={draft}
        chooseDirectory={async () => "E:/EOStage/s1-out"}
        onCancel={() => {}}
        onConfirm={async (confirmed) => {
          confirmedFrozenParams.push(confirmed.acquisition.frozenParameters ?? {});
        }}
        onConfirmSarCompanions={async (opts) => {
          companionPayloads.push({ includeDem: opts.includeDem });
        }}
      />
    </I18nProvider>,
  );

  // Uncheck 30m DEM while orbit & gacos remain false.
  const demCheckbox = view.getByTestId("confirm-checkbox-dem") as HTMLInputElement;
  assert.equal(demCheckbox.checked, true);
  fireEvent.click(demCheckbox);
  assert.equal(demCheckbox.checked, false);

  fireEvent.click(view.getByRole("button", { name: /创建下载任务/ }));

  await waitFor(() => {
    assert.equal(companionPayloads.length, 1);
    assert.equal(confirmedFrozenParams.length, 1);
  });
  assert.equal(companionPayloads[0].includeDem, false);
});

test("7. Major-3: switching DEM source clears stale sourceDatum/rawDemPath and ignores stale async plan responses", async () => {
  updateWorkbenchToolOptions({
    lastDemPlanSummary: {
      ok: true,
      dataset: "COP30",
      tileCount: 1,
      sourceDatum: "EGM2008",
      targetDatum: "EGM2008",
      convertToWgs84Ellipsoid: false,
      exportSarscape: false,
      rawDemPath: "/tmp/dem/cop30.tif",
      ellipsoidDemPath: "",
      sarscapeDemPath: "",
      outputDir: "/tmp/dem",
    },
  });

  let resolveCop30Plan: ((v: unknown) => void) | null = null;
  const fixtureBridge = createBrowserFixtureDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...fixtureBridge,
    kind: "tauri",
    application: {
      ...fixtureBridge.application,
      standaloneDem: (req: { dataset: string }) =>
        new Promise((resolve) => {
          if (req.dataset === "COP30") {
            resolveCop30Plan = resolve;
          } else {
            resolve({
              ok: true,
              result: {
                ok: true,
                plan: {
                  source_vertical_datum: "EGM96",
                  target_vertical_datum: "EGM96",
                  convert_to_wgs84_ellipsoid: false,
                  export_sarscape: false,
                  raw_dem_path: "/tmp/dem/nasadem.tif",
                  planned_outputs: [{ role: "raw_dem", path: "/tmp/dem/nasadem.tif" }],
                },
              },
            });
          }
        }),
    } as never,
  });

  function SwitchHarness({ source }: { source: string }) {
    return (
      <I18nProvider>
        <ManualConditionsPanel
          {...basePanelProps()}
          demSource={source}
          autoConvertEllipsoid={false}
          exportSarscape={false}
        />
      </I18nProvider>
    );
  }

  const view = render(<SwitchHarness source="COP30" />);
  // Trigger in-flight COP30 preview
  fireEvent.click(view.getByTestId("dem-preview-plan-btn"));
  // Switch to NASADEM (EGM96) before COP30 resolves
  view.rerender(<SwitchHarness source="NASADEM" />);

  await waitFor(() => {
    const summary = view.getByTestId("dem-preview-plan-summary");
    assert.ok(summary.textContent?.includes("EGM96 → EGM96"));
    assert.ok(!summary.textContent?.includes("cop30.tif"));
  });

  // Resolve stale COP30 response late; it must NOT overwrite NASADEM's EGM96 preview
  if (resolveCop30Plan) {
    (resolveCop30Plan as (v: unknown) => void)({
      ok: true,
      result: {
        ok: true,
        plan: {
          source_vertical_datum: "EGM2008",
          target_vertical_datum: "EGM2008",
          raw_dem_path: "/tmp/dem/cop30.tif",
        },
      },
    });
  }
  await new Promise((r) => setTimeout(r, 20));
  const summaryAfter = view.getByTestId("dem-preview-plan-summary");
  assert.ok(summaryAfter.textContent?.includes("EGM96 → EGM96"));
  assert.ok(!summaryAfter.textContent?.includes("cop30.tif"));
});

test("8. Major-4: DownloadTaskRow refreshes taskPage when revision advances from running to completed", async () => {
  const deliverables = [
    { role: "raw_dem", path: "/tmp/dem/cop30_merged.tif", size_bytes: 1024 },
    { role: "ellipsoid_dem", path: "/tmp/dem/cop30_merged_ellipsoid.tif", size_bytes: 2048 },
  ];
  const fixtureBridge = createBrowserFixtureDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...fixtureBridge,
    kind: "tauri",
    application: {
      ...fixtureBridge.application,
      taskPage: async (req: { expected_revision: number }) => ({
        ok: true,
        page: {
          task_id: "dem-rev-1",
          revision: req.expected_revision,
          page_index: 0,
          page_size: 100,
          total_count: 1,
          source_total_bytes: null,
          network_bytes_received: null,
          items: [
            {
              ordinal: 0,
              checked: true,
              status: req.expected_revision === 1 ? ("active" as const) : ("completed" as const),
              bytes_completed: req.expected_revision === 1 ? 512 : 3072,
              total_bytes: 3072,
              source_total_bytes: null,
              bytes_per_second: 0,
              attempt: 1,
              destination: "/tmp/dem/cop30_merged.tif",
              failure: null,
              finished_at: req.expected_revision === 1 ? null : "2026-12-01T10:05:00Z",
              retryable: false,
              local_reuse: null,
              orbit_recheck: null,
              item: {
                item_id: "dem-item-rev",
                provider_id: "compat.dem",
                display_name: "COP30",
                acquisition_datetime: null,
                footprint_geojson: null,
                metadata: req.expected_revision === 1 ? {} : { dem_deliverables: deliverables },
                payload: {},
                asset_access: null,
                execution_policy: null,
              },
            },
          ],
        },
      }),
    } as never,
  });

  const runningTask: ApplicationTask = {
    task_id: "dem-rev-1",
    revision: 1,
    category: "dem_convert",
    name: "Copernicus DEM 30m (GLO-30)",
    provider: "COPERNICUS_AWS",
    source_provider_id: "compat.dem",
    dataset: "COP30",
    status: "running",
    done_bytes: 512,
    total_bytes: 3072,
    items_count: 1,
    completed_items_count: 0,
    failed_items_count: 0,
    output_dir: "/tmp/dem",
  };

  const view = render(
    <I18nProvider>
      <DownloadTaskRow task={runningTask} />
    </I18nProvider>,
  );

  // Expand while running (caches revision 1 without dem_deliverables), then collapse
  const expandBtn = view.getByRole("button", { name: /展开/ });
  fireEvent.click(expandBtn);
  await waitFor(() => {
    assert.ok(view.getByText("COP30"));
  });
  fireEvent.click(view.getByRole("button", { name: /收起/ }));

  // Advance to revision 3 completed: auto-load must NOT be blocked by rev-1 cache!
  view.rerender(
    <I18nProvider>
      <DownloadTaskRow task={{ ...runningTask, revision: 3, status: "completed", completed_items_count: 1, done_bytes: 3072 }} />
    </I18nProvider>,
  );

  fireEvent.click(view.getByRole("button", { name: /展开/ }));
  await waitFor(() => {
    assert.ok(view.getByTestId("dem-deliverables-list"));
    assert.ok(view.getByTestId("dem-deliverable-row-ellipsoid_dem"));
  });
});

test("9. Major-2-R2: onConfirm runs before onConfirmSarCompanions and rejected primary confirm never spawns companion DEM", async () => {
  const callOrder: string[] = [];
  let shouldRejectConfirm = true;

  const draft = createDownloadAcquisitionDraft({
    sourceBatchId: "batch-s1-order",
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
        request_dem: true,
        dem_convert_to_wgs84_ellipsoid: true,
        dem_export_sarscape: true,
      },
    },
    destinationPrefill: "E:/EOStage/s1-out",
    layout: "direct",
    taskPolicy: "default",
    concurrency: 2,
  });

  const view = render(
    <I18nProvider>
      <DownloadDestinationConfirmation
        draft={draft}
        chooseDirectory={async () => "E:/EOStage/s1-out"}
        onCancel={() => {}}
        onConfirm={async () => {
          callOrder.push("onConfirm");
          if (shouldRejectConfirm) {
            throw new Error("rowSelectionExpired");
          }
        }}
        onConfirmSarCompanions={async (opts) => {
          callOrder.push(`onConfirmSarCompanions:${opts.includeDem}:${opts.demConvertToWgs84Ellipsoid}:${opts.demExportSarscape}`);
        }}
      />
    </I18nProvider>,
  );

  // Uncheck WGS84 inside modal before submitting
  fireEvent.click(view.getByTestId("confirm-checkbox-dem-wgs84"));
  fireEvent.click(view.getByRole("button", { name: /创建下载任务/ }));

  await waitFor(() => {
    assert.ok(view.getByText(/rowSelectionExpired/));
  });
  assert.deepEqual(callOrder, ["onConfirm"]);

  // Retry after primary validation passes: onConfirm runs first, then onConfirmSarCompanions with updated flags
  shouldRejectConfirm = false;
  fireEvent.click(view.getByRole("button", { name: /创建下载任务/ }));
  await waitFor(() => {
    assert.equal(callOrder.length, 3);
  });
  assert.deepEqual(callOrder, [
    "onConfirm",
    "onConfirm",
    "onConfirmSarCompanions:true:false:true",
  ]);
});

test("10. Codex P1: scene_coverage bbox mismatch returns DEM_AOI_BBOX_STALE error and never silently downloads wrong study AOI", async () => {
  const createdTasks: unknown[] = [];
  const fixtureBridge = createBrowserFixtureDesktopShellBridge();
  const validCore = {
    readiness: { schema_version: 11, ready: true },
    workspace_context: {
      workspace_id: "workspace-dem",
      workspace_root: "E:/EOStage/ws",
      workspace_name: "Workspace",
      project_id: "project-dem",
      project_name: "Project",
      region_id: "region-dem",
      region_name: "Region",
    },
    region_aoi: {
      region_id: "region-dem",
      revision: 1,
      display_name: "StudyAOI",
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
      createStandaloneDemTask: async (req) => {
        createdTasks.push(req);
        return {
          ok: true,
          readiness: { contract: "application.v1", status: "ready", store_schema_version: 11 },
          core: validCore as never,
        };
      },
    } as never,
  });

  // scene_coverage bbox differs from Store StudyAOI [117.0, 117.2, 31.8, 32.0]
  const sceneCoverageBbox = { west: 116.5, east: 117.8, south: 31.2, north: 32.5, crs: "EPSG:4326" };
  const outcome = await startCompanionDemForExplicitBbox(
    sceneCoverageBbox,
    "E:/EOStage/dem-out",
    { convertToWgs84Ellipsoid: true, exportSarscape: false },
    startDemDownloadBbox,
  );

  assert.equal(outcome.ok, false);
  assert.equal(outcome.code, "DEM_AOI_BBOX_STALE");
  assert.ok(outcome.error && outcome.error.includes("不一致"));
  assert.equal(createdTasks.length, 0, "must never silently create a DEM task for the wrong study AOI");

  // Carbon R2 P0-1: When allowExplicitBboxOverride is enabled (expanded S1 Burst .SAFE union bbox),
  // startDemDownloadBbox must bypass DEM_AOI_BBOX_STALE and forward explicit_bbox [west, south, east, north].
  const overrideOutcome = await startCompanionDemForExplicitBbox(
    sceneCoverageBbox,
    "E:/EOStage/dem-out",
    {
      convertToWgs84Ellipsoid: true,
      exportSarscape: false,
      allowExplicitBboxOverride: true,
    },
    startDemDownloadBbox,
  );
  assert.equal(overrideOutcome.ok, true);
  assert.equal(createdTasks.length, 1);
  assert.deepEqual(
    (createdTasks[0] as { explicit_bbox?: number[] }).explicit_bbox,
    [116.5, 31.2, 117.8, 32.5],
  );
});

test("11. Major-1 & MiddleTruncateText: TaskDetailView sums DEM deliverables, avoids unknown channel, and labels raw-only DEM tasks", async () => {
  const deliverables = [
    { role: "raw_dem", path: "/tmp/dem/cop30_raw.tif", size_bytes: 158000 },
    { role: "ellipsoid_dem", path: "/tmp/dem/cop30_ellipsoid.tif", size_bytes: 158000 },
    { role: "sarscape_dem", path: "/tmp/dem/cop30_dem", size_bytes: 159000 },
    { role: "sarscape_hdr", path: "/tmp/dem/cop30_dem.hdr", size_bytes: 700 },
    { role: "sarscape_sml", path: "/tmp/dem/cop30_dem.sml", size_bytes: 800 },
  ];
  const fixtureBridge = createBrowserFixtureDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...fixtureBridge,
    kind: "tauri",
    application: {
      ...fixtureBridge.application,
      taskPage: async (req: { task_id: string; page_size: number }) => ({
        ok: true,
        page: {
          task_id: req.task_id,
          revision: 1,
          page_index: 0,
          page_size: req.page_size,
          total_count: 1,
          source_total_bytes: null,
          network_bytes_received: null,
          items: [
            {
              ordinal: 0,
              checked: true,
              status: "completed" as const,
              bytes_completed: 158000,
              total_bytes: 158000,
              source_total_bytes: null,
              bytes_per_second: 0,
              attempt: 1,
              destination: "/tmp/dem/cop30_raw.tif",
              failure: null,
              finished_at: "2026-12-01T10:05:00Z",
              retryable: false,
              local_reuse: null,
              orbit_recheck: null,
              item: {
                item_id: "dem-item-sum",
                provider_id: "compat.dem",
                display_name: "COP30",
                acquisition_datetime: null,
                footprint_geojson: null,
                metadata:
                  req.task_id === "dem-raw-only"
                    ? { dem_deliverables: [deliverables[0]] }
                    : { dem_deliverables: deliverables },
                payload: {},
                asset_access: null,
                execution_policy: null,
              },
            },
          ],
        },
      }),
      taskEventPage: async () => ({ ok: true, items: [] }),
    } as never,
  });

  const fullDemTask: ApplicationTask = {
    task_id: "dem-full-5",
    revision: 1,
    category: "dem_convert",
    name: "Copernicus DEM 30m (GLO-30)",
    provider: "compat.dem",
    source_provider_id: "compat.dem",
    data_channel: "COPERNICUS_AWS",
    dataset: "COP30",
    status: "completed",
    done_bytes: 158000,
    total_bytes: 158000,
    items_count: 1,
    output_dir: "/tmp/dem",
  };

  const fullView = render(
    <I18nProvider>
      <TaskDetailView task={fullDemTask} />
    </I18nProvider>,
  );
  await waitFor(() => {
    assert.ok(fullView.queryByTestId("detail-dem-deliverable-sarscape_sml"));
  });
  assert.equal(fullView.container.textContent?.includes("未知渠道"), false);
  assert.ok(fullView.container.textContent?.includes("Copernicus AWS 公开 COG"));
  assert.ok(fullView.container.textContent?.includes("465.3 KB"));
  assert.ok(fullView.container.textContent?.includes("DEM 转换任务"));
  fullView.unmount();

  const rawOnlyTask: ApplicationTask = {
    ...fullDemTask,
    task_id: "dem-raw-only",
    frozen_search_params: { auto_convert_ellipsoid: false, export_sarscape: false },
  };
  const rawView = render(
    <I18nProvider>
      <TaskDetailView task={rawOnlyTask} />
    </I18nProvider>,
  );
  await waitFor(() => {
    assert.ok(rawView.queryByTestId("detail-dem-deliverable-raw_dem"));
  });
  assert.ok(rawView.container.textContent?.includes("DEM 下载任务"));
  rawView.unmount();
});

test("12. DEM preview planned outputs render with MiddleTruncateText preserving all 5 suffixes", () => {
  updateWorkbenchToolOptions({
    lastDemPlanSummary: {
      ok: true,
      dataset: "COP30",
      tileCount: 1,
      sourceDatum: "EGM2008",
      targetDatum: "WGS84_ELLIPSOID",
      convertToWgs84Ellipsoid: true,
      exportSarscape: true,
      rawDemPath: "/Users/example/EOStage/dem/very_long_study_area_name_cop30_raw.tif",
      ellipsoidDemPath: "/Users/example/EOStage/dem/very_long_study_area_name_cop30_raw_ellipsoid.tif",
      sarscapeDemPath: "/Users/example/EOStage/dem/very_long_study_area_name_cop30_raw_dem",
      outputDir: "/Users/example/EOStage/dem",
    },
  });
  const preview = render(
    <I18nProvider>
      <ManualConditionsPanel
        {...basePanelProps()}
        convertToWgs84Ellipsoid={true}
        exportSarscape={true}
      />
    </I18nProvider>,
  );
  const summaryEl = preview.getByTestId("dem-preview-plan-summary");
  const pinnedTails = Array.from(summaryEl.querySelectorAll("span.shrink-0"));
  const tailTexts = pinnedTails.map((el) => el.textContent ?? "");
  for (const suffix of [".tif", "_ellipsoid.tif", "_dem", ".hdr", ".sml"]) {
    assert.ok(
      tailTexts.some((txt) => txt.endsWith(suffix)),
      `expected MiddleTruncateText shrink-0 tail ending with ${suffix}, got ${JSON.stringify(tailTexts)}`,
    );
  }
  preview.unmount();
});
