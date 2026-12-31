import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React, { act } from "react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { waitFor, within } from "@testing-library/react";
import { registerHooks } from "node:module";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { transformSync } from "esbuild";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
  type DesktopShellBridge,
} from "../../lib/desktopShellBridge.ts";
import { createWorkbenchTestDesktopShellBridge } from "../../test-utils/workbenchDesktopBridge.ts";
import type { SourceDescriptor } from "../../shell/api/types.ts";
import {
  ManualConditionsPanel,
  getWorkbenchToolOptions,
  updateWorkbenchToolOptions,
  type ManualConditionsPanelProps,
} from "./ManualConditionsPanel.tsx";
import { WaybackPanel } from "./WaybackPanel.tsx";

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

if (typeof window !== "undefined" && typeof window.HTMLElement !== "undefined") {
  window.HTMLElement.prototype.scrollIntoView ??= () => {};
}

const INITIAL_TOOL_OPTIONS = getWorkbenchToolOptions();

const xyzSource: SourceDescriptor = {
  resource_id: "auxiliary.xyz-tiles.v1",
  group_id: "auxiliary.xyz-tiles.v1",
  display_name_zh: "XYZ 瓦片",
  family: "thematic",
  search_mode: "open_geodata",
  filter_schema_id: null,
  filter_schema_revision: null,
  result_cap: 1000,
  accounts: [],
  network_default: "direct",
  availability: "available",
  availability_reason_zh: null,
};

function makePanelProps(
  overrides: Partial<ManualConditionsPanelProps> = {},
): ManualConditionsPanelProps {
  return {
    scientificMode: "sar",
    onScientificModeChange: () => {},
    onResetParams: () => {},
    availableSources: [xyzSource],
    activeResourceId: xyzSource.resource_id,
    onSelectSource: () => {},
    productType: "SLC",
    onProductTypeChange: () => {},
    workingAoi: { west: 114.1, south: 30.4, east: 114.5, north: 30.7 },
    workingGeometry: null,
    aoiLabel: "",
    onReplaceAoi: async () => {},
    onPreviewAdminGeometry: () => {},
    onImportVectorSuccess: () => {},
    startDate: "2026-01-01",
    endDate: "2026-12-31",
    onStartDateChange: () => {},
    onEndDateChange: () => {},
    orbitDirection: "all",
    onOrbitDirectionChange: () => {},
    relativeOrbit: null,
    onRelativeOrbitChange: () => {},
    frame: null,
    onFrameChange: () => {},
    searching: false,
    onTriggerSearch: () => {},
    ...overrides,
  };
}

test.afterEach(() => {
  cleanup();
  clearTestDesktopShellBridge();
  updateWorkbenchToolOptions(INITIAL_TOOL_OPTIONS);
});

test("ManualConditionsPanel renders NASA MODIS/VIIRS date picker, Ovi auto-convert badge with 1-click apply, and GeoTIFF Grid Auto-Split", async () => {
  updateWorkbenchToolOptions({
    xyzTileSource: "nasa_modis_terra_true_color",
    xyzTileExportFormat: "gtiff",
    xyzTileStitchMosaic: true,
    xyzTileZooms: [8],
    xyzTileZoom: 8,
  });

  const view = render(<ManualConditionsPanel {...makePanelProps()} />);

  // NASA MODIS Terra date picker is visible
  const dateInput = view.getByTestId("xyz-gibs-date-input") as HTMLInputElement;
  assert.ok(dateInput !== null);
  fireEvent.change(dateInput, { target: { value: "2026-10-15" } });
  await waitFor(() => {
    assert.equal(dateInput.value, "2026-10-15");
  });

  // GeoTIFF Grid Auto-Split control is rendered, and compression dropdown restricts to DEFLATE/LZW/JPEG only
  assert.ok(view.getByTestId("xyz-grid-split-field") !== null);
  const compField = view.getByTestId("xyz-compression-field");
  const compTrigger = within(compField).getByRole("combobox");
  fireEvent.click(compTrigger);
  const compOptions = Array.from(document.querySelectorAll('[role="option"]')).map(
    (el) => el.textContent?.trim() || "",
  );
  assert.equal(compOptions.length, 3, `expected exactly 3 TIFF codecs (Deflate/LZW/JPEG 75), got: ${compOptions.join(", ")}`);
  assert.equal(compOptions.some((o) => /\bWEBP\b|\bNONE\b/i.test(o)), false);
  fireEvent.keyDown(compTrigger, { key: "Escape" });

  // Switching format to PNG hides TIFF compression/pyramids controls so UI agrees with submit planner
  updateWorkbenchToolOptions({ xyzTileExportFormat: "png" });
  await waitFor(() => {
    assert.ok(view.queryByTestId("xyz-compression-field") === null);
  });
  updateWorkbenchToolOptions({ xyzTileExportFormat: "gtiff" });
  await waitFor(() => {
    assert.ok(view.queryByTestId("xyz-compression-field") !== null);
  });

  // Switch to custom source and paste an Ovi URL with {$s}/{$x}/{$y}/{$z}
  updateWorkbenchToolOptions({
    xyzTileSource: "custom",
    xyzTileCustomUrl:
      "https://webst0{$s}.is.autonavi.com/appmaptile?style=6&x={$x}&y={$y}&z={$z}",
  });

  await waitFor(() => {
    assert.ok(view.queryByTestId("xyz-ovital-autodetect-badge") !== null);
  });
  fireEvent.click(view.getByTestId("xyz-ovital-autodetect-apply"));
  await waitFor(() => {
    const urlInput = view.getByTestId("xyz-custom-url-input") as HTMLInputElement;
    assert.equal(
      urlInput.value,
      "https://webst0{s}.is.autonavi.com/appmaptile?style=6&x={x}&y={y}&z={z}",
    );
    assert.ok(view.queryByTestId("xyz-ovital-autodetect-badge") === null);
  });

  // QuadKey {$q} template is also auto-detected and converted cleanly
  updateWorkbenchToolOptions({
    xyzTileCustomUrl: "https://ecn.t{$s}.tiles.virtualearth.net/tiles/a{$q}.jpeg",
  });
  await waitFor(() => {
    assert.ok(view.queryByTestId("xyz-ovital-autodetect-badge") !== null);
  });
  fireEvent.click(view.getByTestId("xyz-ovital-autodetect-apply"));
  await waitFor(() => {
    const urlInput = view.getByTestId("xyz-custom-url-input") as HTMLInputElement;
    assert.equal(
      urlInput.value,
      "https://ecn.t{s}.tiles.virtualearth.net/tiles/a{q}.jpeg",
    );
  });
});

test("WaybackPanel inspects AOI centroid release vs capture dates and highlights local imagery changes", async () => {
  const inspectedRequests: Array<{ lon: number; lat: number; zoom: number; release_ids: number[] }> = [];
  registerTestDesktopShellBridge({
    kind: "tauri",
    application: {
      openGeodataQuery: async (req: { dataset?: string }) => {
        if (req.dataset === "esri_wayback_versions") {
          return {
            ok: true,
            count: 2,
            cache_source: "test",
            fetched_at_epoch_secs: 1700000000,
            versions: [
              {
                release_num: "43291",
                release_date: "2026-10-29",
                label: "Wayback 2026-10-29",
                item_url: "",
                metadata_layer_url: "",
                layer_identifier: "",
                tile_url_template: "",
              },
              {
                release_num: "3692",
                release_date: "2025-11-18",
                label: "Wayback 2025-11-18",
                item_url: "",
                metadata_layer_url: "",
                layer_identifier: "",
                tile_url_template: "",
              },
            ],
          };
        }
        if (req.dataset === "esri_wayback_probe_zoom") {
          return { ok: true, version_id: "43291", max_zoom: 19 };
        }
        return { ok: true };
      },
      waybackInspectPointDates: async (req) => {
        inspectedRequests.push(req);
        return [
          {
            release_id: 43291,
            release_date: "2026-10-29",
            capture_date: "2026-08-15",
            source_desc: "Maxar Vivid",
            resolution_m: 0.3,
          },
          {
            release_id: 3692,
            release_date: "2025-11-18",
            capture_date: "2024-06-01",
            source_desc: "Airbus SPOT",
            resolution_m: 0.5,
          },
        ];
      },
    },
  } as unknown as DesktopShellBridge);

  const selectedVersions: string[] = [];
  const view = render(
    <WaybackPanel
      workingAoi={{ west: 114.2, south: 30.4, east: 114.4, north: 30.6 }}
      selectedZooms={[16]}
      activeVersionId="43291"
      selectedPeriods={[{ releaseNum: "43291", dateLabel: "2026-10-29" }]}
      probedMaxZoom={19}
      onChangeActiveVersionId={(v) => selectedVersions.push(v)}
      onChangeSelectedPeriods={() => {}}
      onChangeProbedMaxZoom={() => {}}
    />,
  );

  await waitFor(() => {
    assert.ok(view.queryByTestId("wayback-inspect-point-dates") !== null);
  });
  fireEvent.click(view.getByTestId("wayback-inspect-point-dates"));

  await waitFor(() => {
    assert.ok(view.queryByTestId("wayback-point-dates-table") !== null);
  });
  assert.equal(inspectedRequests.length, 1);
  assert.ok(Math.abs(inspectedRequests[0]!.lon - 114.3) < 1e-6);
  assert.ok(Math.abs(inspectedRequests[0]!.lat - 30.5) < 1e-6);
  const tableText = view.getByTestId("wayback-point-dates-table").textContent || "";
  assert.ok(tableText.includes("2026-08-15"));
  assert.ok(tableText.includes("Maxar Vivid"));
  assert.ok(tableText.includes("0.30m"));
  assert.ok(view.queryAllByTestId("wayback-point-date-changed").length >= 1);

  fireEvent.click(view.getByTestId("wayback-point-date-row-3692"));
  assert.ok(selectedVersions.includes("3692"));
});

test("DesktopWorkbench first-run storage-required resume submits XYZ via async application_xyz_tiles_submit_task (never legacy sync) and gates custom GCJ-02 sources on Native GIS", async () => {
  window.localStorage.clear();
  window.sessionStorage.clear();
  window.localStorage.setItem("eostage.desktop.onboarding.v1", "1");
  window.localStorage.setItem("eostage.desktop.guided_tour.v1", "1");

  const asyncSubmittedSpecs: Array<Record<string, unknown>> = [];
  const legacySyncCalls: unknown[] = [];

  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    dialog: {
      ...base.dialog,
      pickDirectory: async () => ({ ok: true, path: "/data/eostage-first-run-xyz" }),
    },
    application: {
      ...base.application,
      desktopOnboardingStateGet: async () => ({ completed: true }),
      desktopActiveResourceGet: async () => xyzSource.resource_id,
      desktopLastDownloadDirGet: async () => null,
      coreRestore: async (includeTerminal) => {
        const snap = await base.application.coreRestore(includeTerminal);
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
              [114.2, 30.5],
              [114.25, 30.5],
              [114.25, 30.55],
              [114.2, 30.55],
              [114.2, 30.5],
            ],
          ],
        },
        bbox: { west: 114.2, south: 30.5, east: 114.25, north: 30.55, crs: "EPSG:4326" },
        crs: "EPSG:4326",
        display_name: "Wuhan Test AOI",
      }),
      getSarDownloadPolicySettings: async () => ({
        ok: true,
        mode: "manual",
        max_concurrent_items: 2,
        organize_by_product: false,
        default_output_root: "",
      }),
      saveSarDownloadPolicySettings: async (policy) => ({
        ok: true,
        ...policy,
      }),
      setSarDownloadPolicySettings: async (policy) => ({
        ok: true,
        ...policy,
      }),
      getRuntimeComponents: async () => ({
        ok: true,
        install_root: "/tmp/runtime",
        manifest_found: true,
        app_version: "0.2.0",
        host_platform: "macos-aarch64",
        components: [
          {
            id: "native-gis-runtime",
            name: "Native GIS",
            kind: "runtime",
            version: "1.0.0",
            install_root: "runtime/gis",
            status: "missing",
            file_count: 0,
            total_bytes: 0,
            verified: false,
            detail: "missing",
            capabilities: [],
          },
        ],
      }),
      unified: {
        ...base.application.unified,
        listSources: async () => [xyzSource],
        sourceViews: async () => [],
        taskOverview: async () => ({
          queue: [],
          history_page: {
            page_size: 50,
            has_more: false,
            next_cursor: null,
            items: [],
          },
        }),
      },
      openGeodataQuery: async (req: Record<string, unknown>) => {
        if (req.dataset === "xyz_satellite_tiles") {
          legacySyncCalls.push(req);
        }
        return { ok: true };
      },
      xyzTilesSubmitTask: async (spec) => {
        asyncSubmittedSpecs.push(spec as unknown as Record<string, unknown>);
        return {
          task_id: `geodata-xyz-async-${asyncSubmittedSpecs.length}`,
          revision: 1,
          status: "running",
          total_tiles: 16,
          output_path: "/data/eostage-first-run-xyz/out.tif",
          export_format: spec.export_format,
          resume_fingerprint: "fp-test",
        };
      },
    },
  });

  // Case 1: Pure-Rust default EPSG:3857 GeoTIFF on fresh profile with NO storage dir configured yet
  updateWorkbenchToolOptions({
    xyzTileSource: "nasa_modis_terra_true_color",
    xyzTileExportFormat: "gtiff",
    xyzTileStitchMosaic: true,
    xyzTileOutputCrs: "EPSG:3857",
    xyzTileZooms: [8],
    xyzTileZoom: 8,
    xyzTileGibsDate: "2026-10-15",
  });

  window.location.hash = "#/workbench";
  const view = render(<DesktopWorkbench dark={false} onToggleDark={() => {}} />);
  await waitFor(() => {
    assert.ok(view.queryByTestId("manual-workbench") !== null);
  });
  const searchBtn = await waitFor(() => {
    const btn = view.getByTestId("btn-start-search") as HTMLButtonElement;
    assert.equal(btn.disabled, false);
    return btn;
  });

  // Trigger download -> first-run storage-required prompt opens
  fireEvent.click(searchBtn);
  await waitFor(() => {
    assert.ok(view.queryByTestId("storage-required-pick-dir") !== null);
  });

  // Pick directory directly -> MUST route through async xyzTilesSubmitTask (NEVER legacy sync openGeodataQuery)
  fireEvent.click(view.getByTestId("storage-required-pick-dir"));
  await waitFor(() => {
    assert.equal(asyncSubmittedSpecs.length, 1);
  });
  assert.equal(
    legacySyncCalls.length,
    0,
    "first-run storage resume must NEVER fall back to legacy sync xyz_satellite_tiles",
  );
  assert.equal(asyncSubmittedSpecs[0]?.source_key, "nasa_modis_terra_true_color");
  assert.equal(asyncSubmittedSpecs[0]?.export_format, "gtiff");
  assert.equal(asyncSubmittedSpecs[0]?.date, "2026-10-15");

  // Case 2: Custom non-AutoNavi XYZ source with explicit coordSys="gcj02" MUST trigger Native GIS prompt pre-submit!
  updateWorkbenchToolOptions({
    xyzTileSource: "custom",
    xyzTileCustomUrl: "https://custom-tiles.example.org/{z}/{x}/{y}.png",
    xyzTileCoordSys: "gcj02",
    xyzTileExportFormat: "gtiff",
    xyzTileStitchMosaic: true,
    xyzTileOutputCrs: "EPSG:3857",
    xyzTileZooms: [14],
    xyzTileZoom: 14,
  });

  fireEvent.click(view.getByTestId("btn-start-search"));
  const dialog = await view.findByRole("dialog", { name: "确认下载任务" });
  fireEvent.click(within(dialog).getByRole("button", { name: "创建下载任务" }));

  await waitFor(() => {
    assert.ok(
      view.container.textContent?.includes("GCJ-02"),
      "custom GCJ-02 source must open Native GIS runtime prompt when runtime is missing",
    );
  });
  assert.equal(
    asyncSubmittedSpecs.length,
    1,
    "custom GCJ-02 task must NOT submit before Native GIS runtime is installed",
  );
});

test("WaybackPanel cancel button stops in-flight point-dates lookup promptly and sends cancel request", async () => {
  const cancelledIds: string[] = [];
  let resolveLookup: ((val: unknown) => void) | null = null;
  registerTestDesktopShellBridge({
    kind: "tauri",
    application: {
      openGeodataQuery: async (req: { dataset?: string }) => {
        if (req.dataset === "esri_wayback_versions") {
          return {
            ok: true,
            count: 1,
            cache_source: "test",
            fetched_at_epoch_secs: 1700000000,
            versions: [
              {
                release_num: "12718",
                release_date: "2026-12-17",
                label: "Wayback 2026-12-17",
                item_url: "",
                metadata_layer_url: "",
                layer_identifier: "",
                tile_url_template: "",
              },
            ],
          };
        }
        if (req.dataset === "esri_wayback_probe_zoom") {
          return { ok: true, version_id: "12718", max_zoom: 19 };
        }
        return { ok: true };
      },
      waybackInspectPointDatesDetailed: () =>
        new Promise((resolve) => {
          resolveLookup = resolve;
        }),
      waybackCancelPointDates: async (requestId: string) => {
        cancelledIds.push(requestId);
        return true;
      },
    },
  } as unknown as DesktopShellBridge);

  const view = render(
    <WaybackPanel
      workingAoi={{ west: 114.2, south: 30.4, east: 114.4, north: 30.6 }}
      selectedZooms={[12]}
      activeVersionId="12718"
      selectedPeriods={[{ releaseNum: "12718", dateLabel: "2026-12-17" }]}
      probedMaxZoom={19}
      onChangeActiveVersionId={() => {}}
      onChangeSelectedPeriods={() => {}}
      onChangeProbedMaxZoom={() => {}}
    />,
  );

  await waitFor(() => {
    assert.ok(view.queryByTestId("wayback-inspect-point-dates") !== null);
  });

  // Click compare -> button shows short loading label and inline Cancel button appears
  fireEvent.click(view.getByTestId("wayback-inspect-point-dates"));
  await waitFor(() => {
    assert.ok(view.queryByTestId("wayback-cancel-point-dates") !== null);
  });
  const btnWhileLoading = view.getByTestId("wayback-inspect-point-dates") as HTMLButtonElement;
  assert.equal(btnWhileLoading.disabled, true);
  assert.ok(
    btnWhileLoading.textContent?.includes("查询中") || btnWhileLoading.textContent?.includes("Querying"),
    `expected short loading label, got: ${btnWhileLoading.textContent}`,
  );

  // Click Cancel -> button re-enables immediately and cancel IPC is sent
  fireEvent.click(view.getByTestId("wayback-cancel-point-dates"));
  await waitFor(() => {
    assert.equal(cancelledIds.length, 1);
    assert.equal((view.getByTestId("wayback-inspect-point-dates") as HTMLButtonElement).disabled, false);
  });
  assert.ok(view.queryByTestId("wayback-point-dates-notice") !== null);

  // Late response from cancelled lookup MUST be ignored
  act(() => {
    resolveLookup?.({
      items: [
        { release_id: 12718, release_date: "2026-12-17", capture_date: "2026-11-01" },
      ],
      inspected_count: 1,
      total_count: 1,
      partial: false,
      timed_out: false,
      cancelled: false,
    });
  });
  assert.equal(view.queryByTestId("wayback-point-dates-table"), null);
});

test("WaybackPanel displays honest partial notice when point-dates lookup times out", async () => {
  registerTestDesktopShellBridge({
    kind: "tauri",
    application: {
      openGeodataQuery: async (req: { dataset?: string }) => {
        if (req.dataset === "esri_wayback_versions") {
          return {
            ok: true,
            count: 2,
            cache_source: "test",
            fetched_at_epoch_secs: 1700000000,
            versions: [
              {
                release_num: "12718",
                release_date: "2026-12-17",
                label: "Wayback 2026-12-17",
                item_url: "",
                metadata_layer_url: "",
                layer_identifier: "",
                tile_url_template: "",
              },
              {
                release_num: "3692",
                release_date: "2025-11-18",
                label: "Wayback 2025-11-18",
                item_url: "",
                metadata_layer_url: "",
                layer_identifier: "",
                tile_url_template: "",
              },
            ],
          };
        }
        if (req.dataset === "esri_wayback_probe_zoom") {
          return { ok: true, version_id: "12718", max_zoom: 19 };
        }
        return { ok: true };
      },
      waybackInspectPointDatesDetailed: async () => ({
        items: [
          {
            release_id: 12718,
            release_date: "2026-12-17",
            capture_date: "2026-10-01",
            source_desc: "Maxar",
            resolution_m: 0.3,
          },
        ],
        inspected_count: 1,
        total_count: 2,
        partial: true,
        timed_out: true,
        cancelled: false,
      }),
    },
  } as unknown as DesktopShellBridge);

  const view = render(
    <WaybackPanel
      workingAoi={{ west: 114.2, south: 30.4, east: 114.4, north: 30.6 }}
      selectedZooms={[12]}
      activeVersionId="12718"
      selectedPeriods={[{ releaseNum: "12718", dateLabel: "2026-12-17" }]}
      probedMaxZoom={19}
      onChangeActiveVersionId={() => {}}
      onChangeSelectedPeriods={() => {}}
      onChangeProbedMaxZoom={() => {}}
    />,
  );

  await waitFor(() => {
    assert.ok(view.queryByTestId("wayback-inspect-point-dates") !== null);
  });
  fireEvent.click(view.getByTestId("wayback-inspect-point-dates"));
  await waitFor(() => {
    assert.ok(view.queryByTestId("wayback-point-dates-table") !== null);
    assert.ok(view.queryByTestId("wayback-point-dates-notice") !== null);
  });
  const notice = view.getByTestId("wayback-point-dates-notice").textContent || "";
  assert.ok(notice.includes("1/2"), `expected partial ratio 1/2 in notice, got: ${notice}`);
});

test("WaybackPanel surfaces explicit error notice on IPC/upstream failure instead of empty metadata", async () => {
  registerTestDesktopShellBridge({
    kind: "tauri",
    application: {
      openGeodataQuery: async (req: { dataset?: string }) => {
        if (req.dataset === "esri_wayback_versions") {
          return {
            ok: true,
            count: 2,
            cache_source: "test",
            fetched_at_epoch_secs: 1700000000,
            versions: [
              {
                release_num: "12718",
                release_date: "2026-12-17",
                label: "Wayback 2026-12-17",
                item_url: "",
                metadata_layer_url: "",
                layer_identifier: "",
                tile_url_template: "",
              },
              {
                release_num: "10001",
                release_date: "2025-11-18",
                label: "Wayback 2025-11-18",
                item_url: "",
                metadata_layer_url: "",
                layer_identifier: "",
                tile_url_template: "",
              },
            ],
          };
        }
        return { ok: true };
      },
      waybackInspectPointDatesDetailed: async () => {
        throw new Error("HTTP 503 Service Unavailable");
      },
    },
  } as unknown as DesktopShellBridge);

  const view = render(
    <WaybackPanel
      workingAoi={{ west: 114.2, south: 30.4, east: 114.4, north: 30.6 }}
      selectedZooms={[12]}
      activeVersionId="12718"
      selectedPeriods={[{ releaseNum: "12718", dateLabel: "2026-12-17" }]}
      probedMaxZoom={19}
      onChangeActiveVersionId={() => {}}
      onChangeSelectedPeriods={() => {}}
      onChangeProbedMaxZoom={() => {}}
    />,
  );

  await waitFor(() => {
    assert.ok(view.queryByTestId("wayback-inspect-point-dates") !== null);
  });
  fireEvent.click(view.getByTestId("wayback-inspect-point-dates"));
  await waitFor(() => {
    assert.ok(view.queryByTestId("wayback-point-dates-notice") !== null);
  });
  assert.ok(
    view.queryByTestId("wayback-point-dates-empty") === null,
    "upstream failure must NOT render the empty/no-metadata state",
  );
});
