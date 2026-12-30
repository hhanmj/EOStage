import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { waitFor } from "@testing-library/react";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
  type DesktopShellBridge,
} from "../../lib/desktopShellBridge.ts";
import type { SourceDescriptor } from "../../shell/api/types.ts";
import {
  ManualConditionsPanel,
  getWorkbenchToolOptions,
  updateWorkbenchToolOptions,
  type ManualConditionsPanelProps,
} from "./ManualConditionsPanel.tsx";
import { WaybackPanel } from "./WaybackPanel.tsx";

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

  // GeoTIFF Grid Auto-Split control is rendered
  assert.ok(view.getByTestId("xyz-grid-split-field") !== null);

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
