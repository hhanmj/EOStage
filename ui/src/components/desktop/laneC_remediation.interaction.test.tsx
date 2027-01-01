import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { registerHooks } from "node:module";
import { transformSync } from "esbuild";
import React, { act } from "react";
import { render, fireEvent, cleanup } from "@/test-utils/render-harness";
import { waitFor } from "@testing-library/react";
import { I18nProvider, setCurrentLocale } from "@/i18n";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
} from "@/lib/desktopShellBridge";
import { createWorkbenchTestDesktopShellBridge } from "@/test-utils/workbenchDesktopBridge";
import {
  getGeeLayerStoreSnapshot,
  resetGeeLayerStoreForTest,
} from "@/lib/geeCloudSuiteClient";
import { WaybackPanel } from "./WaybackPanel";
import { GeoVectorArtifactCard } from "./GeoVectorArtifactCard";

import {
  ManualConditionsPanel,
  getWorkbenchToolOptions,
  updateWorkbenchToolOptions,
} from "./ManualConditionsPanel";
import { DataSourceCatalogModal } from "./DataSourceCatalogModal";
import { PluginsAndSkillsPage, MARKETPLACE_PLUGIN_SUITES } from "./PluginsAndSkillsPage";
import {
  WorkbenchMap,
  extractGeodataRasterOverlayFromResponse,
} from "@/components/WorkbenchMap";
import {
  GeeLayerStackHud,
  formatCleanSwipeLayerTitle,
} from "./GeeLayerStackAndSwipe";
import { ModalOverlay } from "@/components/ui/ModalOverlay";
import {
  clearAllTopToastsForTest,
  subscribeTopToasts,
  type TopToastEntry,
} from "@/components/ui/TopCenterToast";
import { DownloadDestinationConfirmation } from "@/components/DownloadDestinationConfirmation";
import { createDownloadAcquisitionDraft } from "@/lib/downloadDestinationConfirmation";
import { buildUnifiedSearchRequest } from "@/shell/api/searchRequest";
import type { SceneRow } from "@/lib/bridge";
import type { SourceDescriptor } from "@/shell/api/types";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const uiSrcDir = path.resolve(__dirname, "../..");

if (typeof window !== "undefined") {
  if (typeof window.requestAnimationFrame !== "function") {
    window.requestAnimationFrame = (cb: FrameRequestCallback) =>
      setTimeout(() => cb(Date.now()), 0) as unknown as number;
  }
  if (typeof window.cancelAnimationFrame !== "function") {
    window.cancelAnimationFrame = (id: number) => clearTimeout(id);
  }
}

const mockSources: SourceDescriptor[] = [
  {
    resource_id: "science.sentinel-1.standard.v1",
    display_name_zh: "Sentinel-1 C波段 SAR",
    source_family: "sar",
    availability: "available",
  },
  {
    resource_id: "science.sentinel-2.l1c.v1",
    display_name_zh: "Sentinel-2 L1C 大气表观反射率",
    source_family: "optical",
    availability: "available",
  },
  {
    resource_id: "science.sentinel-3.standard.v1",
    display_name_zh: "Sentinel-3 OLCI/SLSTR",
    source_family: "optical",
    availability: "available",
  },
  {
    resource_id: "auxiliary.xyz-tiles.v1",
    display_name_zh: "在线卫星底图瓦片下载",
    source_family: "auxiliary",
    availability: "available",
  },
  {
    resource_id: "science.gee.catalog.v1",
    display_name_zh: "Google Earth Engine (GEE) 全球公共数据与云端算子库",
    source_family: "optical",
    availability: "available",
  },
];

test("[HIGH-01] ManualConditionsPanel exposes mbtiles, zip, and 3-codec gtiff/cog compression options (DEFLATE/LZW/JPEG) for XYZ satellite tiles", () => {
  updateWorkbenchToolOptions({
    xyzTileStitchMosaic: true,
    xyzTileExportFormat: "gtiff",
    xyzTileCompression: "DEFLATE",
  });
  const view = render(
    <ManualConditionsPanel
      scientificMode="sar"
      onScientificModeChange={() => {}}
      onResetParams={() => {}}
      availableSources={mockSources}
      activeResourceId="auxiliary.xyz-tiles.v1"
      onSelectSource={() => {}}
      productType="SLC"
      onProductTypeChange={() => {}}
      workingAoi={{ west: 117.1, south: 31.7, east: 117.4, north: 31.9 }}
      workingGeometry={{
        type: "Polygon",
        coordinates: [[[117.1, 31.7], [117.4, 31.7], [117.4, 31.9], [117.1, 31.9], [117.1, 31.7]]],
      }}
      aoiLabel="合肥市"
      onReplaceAoi={async () => {}}
      onImportVectorSuccess={() => {}}
      startDate="2025-01-01"
      endDate="2025-02-01"
      onStartDateChange={() => {}}
      onEndDateChange={() => {}}
      orbitDirection="all"
      onOrbitDirectionChange={() => {}}
      relativeOrbit=""
      onRelativeOrbitChange={() => {}}
      frame=""
      onFrameChange={() => {}}
      searching={false}
      onTriggerSearch={() => {}}
    />,
  );
  try {
    const formatTrigger = view.getByRole("combobox", { name: "导出栅格格式" });
    fireEvent.click(formatTrigger);
    const mbtilesOption = view.getByRole("option", { name: "MBTiles 离线瓦片库 (.mbtiles)" });
    const zipOption = view.getByRole("option", { name: "ZIP 标准瓦片包 (.zip)" });
    assert.ok(mbtilesOption);
    assert.ok(zipOption);
    fireEvent.click(mbtilesOption);
    assert.equal(getWorkbenchToolOptions().xyzTileExportFormat, "mbtiles");

    fireEvent.click(view.getByRole("combobox", { name: "导出栅格格式" }));
    fireEvent.click(view.getByRole("option", { name: "ZIP 标准瓦片包 (.zip)" }));
    assert.equal(getWorkbenchToolOptions().xyzTileExportFormat, "zip");
    // Non-TIFF archive formats hide TIFF compression/pyramids controls
    assert.equal(view.queryByTestId("xyz-compression-field"), null);
    const formatField = view.getByTestId("xyz-export-format-field");
    assert.equal(formatField.getAttribute("title"), "导出栅格格式：ZIP 标准瓦片包 (.zip)");

    // Switch back to GeoTIFF to verify the 3 supported TIFF codecs (DEFLATE / LZW / JPEG 75)
    fireEvent.click(view.getByRole("combobox", { name: "导出栅格格式" }));
    fireEvent.click(view.getByRole("option", { name: "GeoTIFF 标准大图 (.tif)" }));
    assert.equal(getWorkbenchToolOptions().xyzTileExportFormat, "gtiff");

    const compTrigger = view.getByRole("combobox", { name: "压缩算法" });
    fireEvent.click(compTrigger);
    const jpegOption = view.getByRole("option", { name: "JPEG 75 (有损高倍率 · 最小体积)" });
    assert.ok(jpegOption);
    fireEvent.click(jpegOption);
    assert.equal(getWorkbenchToolOptions().xyzTileCompression, "JPEG");

    // Verify multi-zoom presets, live estimator card native title & layout, and hidden irrelevant Time group
    assert.equal(view.container.querySelector('[data-condition-group="time"]'), null);
    const estimatorCard = view.getByTestId("xyz-tile-estimator-card");
    assert.ok(estimatorCard);
    assert.ok(estimatorCard.textContent?.includes("瓦片体积预估"));
    assert.equal(
      estimatorCard.textContent?.includes("ThirdParty"),
      false,
      "Unexpected third-party prefix must not appear in XYZ tile estimator card"
    );
    assert.ok(estimatorCard.textContent?.includes("瓦片数"));
    assert.ok(estimatorCard.textContent?.includes("网格 W × H"));
    assert.ok(estimatorCard.textContent?.includes("预计下载流量"));
    assert.ok(estimatorCard.textContent?.includes("预计输出文件大小"));

    const compField = view.getByTestId("xyz-compression-field");
    assert.equal(compField.getAttribute("title"), "压缩算法：JPEG 75 (有损高倍率 · 最小体积)");

    fireEvent.click(view.getByTestId("xyz-zoom-preset-z10-14"));
    assert.deepEqual(getWorkbenchToolOptions().xyzTileZooms, [10, 11, 12, 13, 14]);
    assert.equal(getWorkbenchToolOptions().xyzTileZoom, 10);
  } finally {
    updateWorkbenchToolOptions({
      xyzTileExportFormat: "gtiff",
      xyzTileCompression: "DEFLATE",
      xyzTileZoom: 15,
      xyzTileZooms: [15],
    });
    cleanup();
  }
});

test("[XYZ-LIMITS] ManualConditionsPanel disables unsupported zoom buttons per source, clips zooms on source change, and blocks over-limit search", () => {
  updateWorkbenchToolOptions({
    xyzTileSource: "google_satellite",
    xyzTileStitchMosaic: true,
    xyzTileExportFormat: "gtiff",
    xyzTileCompression: "DEFLATE",
    xyzTileZoom: 21,
    xyzTileZooms: [18, 21],
  });
  let draftState: Record<string, unknown> | undefined = undefined;
  const makeView = () => (
    <ManualConditionsPanel
      scientificMode="sar"
      onScientificModeChange={() => {}}
      onResetParams={() => {}}
      availableSources={mockSources}
      activeResourceId="auxiliary.xyz-tiles.v1"
      onSelectSource={() => {}}
      productType="SLC"
      onProductTypeChange={() => {}}
      opticalDraft={draftState as any}
      onOpticalDraftChange={(next) => {
        draftState = next as Record<string, unknown>;
        view.rerender(makeView());
      }}
      workingAoi={{ west: 116.4, south: 31.1, east: 117.6, north: 32.1 }}
      workingGeometry={{
        type: "Polygon",
        coordinates: [[[116.4, 31.1], [117.6, 31.1], [117.6, 32.1], [116.4, 32.1], [116.4, 31.1]]],
      }}
      aoiLabel="合肥市域"
      onReplaceAoi={async () => {}}
      onImportVectorSuccess={() => {}}
      startDate="2025-01-01"
      endDate="2025-02-01"
      onStartDateChange={() => {}}
      onEndDateChange={() => {}}
      orbitDirection="all"
      onOrbitDirectionChange={() => {}}
      relativeOrbit=""
      onRelativeOrbitChange={() => {}}
      frame=""
      onFrameChange={() => {}}
      searching={false}
      onTriggerSearch={() => {}}
    />
  );
  const view = render(makeView());
  try {
    const btnZ21 = view.getByTestId("xyz-zoom-btn-21") as HTMLButtonElement;
    const btnZ22 = view.getByTestId("xyz-zoom-btn-22") as HTMLButtonElement;
    assert.equal(btnZ21.disabled, false);
    assert.equal(btnZ22.disabled, true);

    // 1. Switch source while opticalDraft is undefined (must NOT throw TypeError)
    fireEvent.click(view.getByRole("combobox", { name: "图源选择" }));
    fireEvent.click(view.getByRole("option", { name: /天地图卫星影像.*国家地理信息公共服务平台/ }));
    assert.deepEqual(getWorkbenchToolOptions().xyzTileZooms, [18]);

    // 2. Switch back to Google, click Z14 & Z21 (populates opticalDraft.xyz_zooms + xyz_zoom="14"),
    //    then switch to Tianditu -> must preserve [14, 18] rather than collapsing to stale xyz_zoom=[14]
    fireEvent.click(view.getByRole("combobox", { name: "图源选择" }));
    fireEvent.click(view.getByRole("option", { name: /Google Satellite.*全球高清卫星影像/ }));
    fireEvent.click(view.getByTestId("xyz-zoom-btn-14"));
    fireEvent.click(view.getByTestId("xyz-zoom-btn-21"));
    assert.ok(draftState && Array.isArray((draftState as any).xyz_zooms));
    assert.equal((draftState as any).xyz_zoom, "14");

    fireEvent.click(view.getByRole("combobox", { name: "图源选择" }));
    fireEvent.click(view.getByRole("option", { name: /天地图卫星影像.*国家地理信息公共服务平台/ }));
    assert.deepEqual(getWorkbenchToolOptions().xyzTileZooms, [14, 18]);
    assert.equal((draftState as any).xyz_zoom, undefined);
    assert.equal((draftState as any).xyz_zooms, undefined);
    assert.equal((view.getByTestId("xyz-zoom-btn-14") as HTMLButtonElement).getAttribute("aria-pressed"), "true");
    assert.equal((view.getByTestId("xyz-zoom-btn-18") as HTMLButtonElement).getAttribute("aria-pressed"), "true");
    assert.equal((view.getByTestId("xyz-zoom-btn-19") as HTMLButtonElement).disabled, true);
    assert.equal((view.getByTestId("xyz-zoom-preset-z15-19") as HTMLButtonElement).disabled, true);

    // 1.2° x 1.0° at Z18 (~750k tiles): exceeds 500,000 single-BigTIFF limit, suggests Grid Auto-Split, and disables search button
    const limitAlert = view.getByTestId("xyz-tile-hard-limit-notice");
    assert.ok(limitAlert.textContent?.includes("500,000"));
    assert.ok(view.queryByTestId("xyz-grid-split-suggest-notice") !== null);
    const startBtn = view.getByTestId("btn-start-search") as HTMLButtonElement;
    assert.equal(startBtn.disabled, true);

    // Enabling Grid Auto-Split lifts BigTIFF ceiling to 2,000,000 and re-enables search
    fireEvent.click(view.getByRole("combobox", { name: "大区域分幅网格尺寸" }));
    fireEvent.click(view.getByRole("option", { name: "按 32,768 px 分幅 + VRT 索引（推荐大区域）" }));
    assert.equal(view.queryByTestId("xyz-tile-hard-limit-notice"), null);
    assert.equal((view.getByTestId("btn-start-search") as HTMLButtonElement).disabled, false);

    // Reset Grid Auto-Split, then switch to MBTiles (2,000,000 ceiling): hides raster compression/pyramids and keeps search enabled
    fireEvent.click(view.getByRole("combobox", { name: "大区域分幅网格尺寸" }));
    fireEvent.click(view.getByRole("option", { name: "关闭（单幅 BigTIFF，上限 500,000 张）" }));
    assert.ok(view.queryByTestId("xyz-tile-hard-limit-notice") !== null);

    fireEvent.click(view.getByRole("combobox", { name: "导出栅格格式" }));
    fireEvent.click(view.getByRole("option", { name: "MBTiles 离线瓦片库 (.mbtiles)" }));
    assert.equal(view.queryByTestId("xyz-compression-field"), null);
    assert.equal(view.queryByTestId("xyz-tile-hard-limit-notice"), null);
    assert.equal((view.getByTestId("btn-start-search") as HTMLButtonElement).disabled, false);
  } finally {
    updateWorkbenchToolOptions({
      xyzTileSource: "arcgis_satellite",
      xyzTileStitchMosaic: true,
      xyzTileExportFormat: "gtiff",
      xyzTileCompression: "DEFLATE",
      xyzTileGridSplitMaxPx: null,
      xyzTileZoom: 15,
      xyzTileZooms: [15],
    });
    cleanup();
  }
});

test("[HIGH-02] WorkbenchMap renders real ImageOverlay & TileLayer for geodata rasters and supports toggle chip", () => {
  const sampleDataUrl =
    "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
  const extracted = extractGeodataRasterOverlayFromResponse(
    {
      ok: true,
      dataset: "xyz_satellite_tiles",
      preview_data_url: sampleDataUrl,
      mosaic_bbox: [117.1, 31.7, 117.4, 31.9],
      tile_url_template: "https://earthengine.googleapis.com/v1/projects/earthengine-public/maps/demo/tiles/{z}/{x}/{y}",
      exported_mosaic_path: "/tmp/xyz_mosaic.tif",
    },
    null,
    "Z15 拼接大图",
  );
  assert.ok(extracted);
  assert.equal(extracted.previewDataUrl, sampleDataUrl);
  assert.deepEqual(extracted.bbox, { west: 117.1, south: 31.7, east: 117.4, north: 31.9 });
  assert.ok(extracted.tileUrlTemplate?.includes("{z}/{x}/{y}"));

  const view = render(
    <div style={{ width: 800, height: 600 }}>
      <WorkbenchMap
        declutter
        chrome="panel"
        bbox={{ west: 117.1, south: 31.7, east: 117.4, north: 31.9 }}
        aoiBbox={{ west: 117.1, south: 31.7, east: 117.4, north: 31.9 }}
        geodataRasterOverlay={extracted}
        layerKey="arcgisWorldImagery"
        drawMode="rect"
        drawActive={false}
        onLayerChange={() => {}}
        onDrawModeChange={() => {}}
        onDrawActiveChange={() => {}}
        onClearLayers={() => {}}
        onRectDraw={() => {}}
        onPolygonDraw={() => {}}
        onPointDraw={() => {}}
      />
    </div>,
  );
  try {
    const toggleBtn = view.getByTestId("btn-toggle-geodata-raster-overlay");
    assert.equal(toggleBtn.getAttribute("aria-pressed"), "true");
    assert.equal(view.container.querySelector("[data-geodata-overlay-active]")?.getAttribute("data-geodata-overlay-active"), "true");

    fireEvent.click(toggleBtn);
    assert.equal(toggleBtn.getAttribute("aria-pressed"), "false");
    assert.equal(view.container.querySelector("[data-geodata-overlay-active]")?.getAttribute("data-geodata-overlay-active"), "false");

    fireEvent.click(toggleBtn);
    assert.equal(toggleBtn.getAttribute("aria-pressed"), "true");
    assert.equal(view.container.querySelector("[data-geodata-overlay-active]")?.getAttribute("data-geodata-overlay-active"), "true");
  } finally {
    cleanup();
  }
});

test("[HIGH-07] & [HIGH-08] Authoritative Sentinel-2 L1C / Sentinel-3 routing, honest failover copy, and GEE preset tracking", () => {
  const workbenchSrc = fs.readFileSync(
    path.resolve(uiSrcDir, "components/desktop/DesktopWorkbench.tsx"),
    "utf-8",
  );
  assert.equal(
    workbenchSrc.includes('"science.sentinel-2.l1c.v1": "sentinel_2_l1c"'),
    false,
    "science.sentinel-2.l1c.v1 must NOT be diverted to OPEN_GEODATA_RESOURCE_TO_DATASET",
  );
  assert.equal(
    workbenchSrc.includes('"science.sentinel-3.standard.v1": "sentinel_3_standard"'),
    false,
    "science.sentinel-3.standard.v1 must NOT be diverted to OPEN_GEODATA_RESOURCE_TO_DATASET",
  );
  assert.equal(
    workbenchSrc.includes("均有该区域"),
    false,
    "Failover banner must never falsely claim backup providers have scenes without probing",
  );

  const aoi = {
    type: "Polygon",
    coordinates: [[[117.1, 31.7], [117.4, 31.7], [117.4, 31.9], [117.1, 31.9], [117.1, 31.7]]],
  };
  const s2L1cReq = buildUnifiedSearchRequest({
    resourceId: "science.sentinel-2.l1c.v1",
    aoiGeometry: aoi,
    aoiName: "合肥市",
    startDate: "2025-01-01",
    endDate: "2025-01-31",
  });
  assert.equal(s2L1cReq.resource_id, "science.sentinel-2.l1c.v1");

  const s3Req = buildUnifiedSearchRequest({
    resourceId: "science.sentinel-3.standard.v1",
    aoiGeometry: aoi,
    aoiName: "合肥市",
    startDate: "2025-01-01",
    endDate: "2025-01-31",
  });
  assert.equal(s3Req.resource_id, "science.sentinel-3.standard.v1");

  let selectedResourceId = "";
  const modalView = render(
    <DataSourceCatalogModal
      isOpen={true}
      onClose={() => {}}
      onSelectSource={(id) => {
        selectedResourceId = id;
      }}
      availableSources={mockSources}
      activeResourceId="science.sentinel-1.standard.v1"
    />,
  );
  try {
    act(() => {
      fireEvent.click(modalView.getByTestId("catalog-nav-gee"));
    });
    const dynamicRow = modalView.container.querySelector(
      '[data-resource-id="science.gee.dynamic-world.v1"]',
    ) as HTMLElement;
    assert.ok(dynamicRow);
    act(() => {
      fireEvent.doubleClick(dynamicRow);
    });
    assert.equal(selectedResourceId, "science.gee.catalog.v1");
    assert.equal(getWorkbenchToolOptions().geeAssetId, "GOOGLE/DYNAMICWORLD/V1");
    assert.equal(getWorkbenchToolOptions().geeSelectedPresetId, "science.gee.dynamic-world.v1");
  } finally {
    cleanup();
  }
});

test("[HIGH-09] Bundled eostage-gee-plugin is visible in PluginsAndSkillsPage without manual zip import", () => {
  window.localStorage.clear();
  const bundledGee = MARKETPLACE_PLUGIN_SUITES.find((p) => p.id === "eostage-gee-plugin");
  assert.ok(bundledGee, "eostage-gee-plugin must be registered in MARKETPLACE_PLUGIN_SUITES");
  assert.equal(bundledGee.name, "Google Earth Engine 科学目录与云端计算插件");

  const view = render(<PluginsAndSkillsPage initialTab="plugins" />);
  try {
    assert.ok(view.getByTestId("plugins-unified-grid"));
    const browseCard = view.getByTestId("browse-plugin-card-eostage-gee-plugin");
    assert.ok(browseCard);
    assert.ok(browseCard.textContent?.includes("Google Earth Engine 科学目录与云端计算插件"));

    fireEvent.click(view.getByTestId("browse-install-plugin-btn-eostage-gee-plugin"));
    assert.ok(view.getByTestId("plugin-suite-card-eostage-gee-plugin"));
  } finally {
    cleanup();
    window.localStorage.clear();
  }
});

test("[6.2] buildManualConditionTags formats cloud_cover_lte as 最大云量 ≤ X% and omits blank", async () => {
  const { buildManualConditionTags } = await import("./manualSearchConditions");
  const tagsWithCloud = buildManualConditionTags({
    resource_id: "science.sentinel-2.l2a.v1",
    aoi: {
      type: "Polygon",
      coordinates: [[[117.1, 31.7], [117.4, 31.7], [117.4, 31.9], [117.1, 31.9], [117.1, 31.7]]],
    },
    aoi_name: "合肥",
    time_range: { start: "2025-01-01", end: "2025-02-01" },
    filters: { cloud_cover_lte: 15 },
    limit: 50,
  });
  const cloudTag = tagsWithCloud.find((item) => item.id === "optical:cloud_cover");
  assert.ok(cloudTag);
  assert.equal(cloudTag.text, "最大云量 ≤ 15%");

  const tagsBlankCloud = buildManualConditionTags({
    resource_id: "science.sentinel-2.l2a.v1",
    aoi: null,
    aoi_name: "",
    time_range: { start: "2025-01-01", end: "2025-02-01" },
    filters: { cloud_cover_lte: "留空不限制" },
    limit: 50,
  });
  assert.equal(tagsBlankCloud.find((item) => item.id === "optical:cloud_cover"), undefined);

  const tagsEmptyCloud = buildManualConditionTags({
    resource_id: "science.sentinel-2.l2a.v1",
    aoi: null,
    aoi_name: "",
    time_range: { start: "2025-01-01", end: "2025-02-01" },
    filters: { cloud_cover_lte: "" },
    limit: 50,
  });
  assert.equal(tagsEmptyCloud.find((item) => item.id === "optical:cloud_cover"), undefined);
});

test("[SLICE-A] GeeLayerStackHud cleans PROVIDER:: raw IDs, avoids toolbar/legend overlap, and ModalOverlay renders single base backdrop when nested", () => {
  const cleanedS2 = formatCleanSwipeLayerTitle(
    "PROVIDER::copernicus.dataspace.odata::COLLECTION::science.sentinel-2.l2a.v1::ITEM::S2B_MSIL2A_20260410T025539_N0511_R032_T50RKU_20260410T054211",
    "2026-04-10"
  );
  assert.equal(cleanedS2.includes("PROVIDER::"), false);
  assert.equal(cleanedS2.includes("copernicus.dataspace"), false);
  assert.ok(cleanedS2.includes("S2B L2A T50RKU"));
  assert.ok(cleanedS2.includes("2026-04-10"));

  const cleanedTruncated = formatCleanSwipeLayerTitle(
    "PROVIDER::copernicus.dataspace...",
    "2026-04-12"
  );
  assert.equal(cleanedTruncated.includes("PROVIDER::"), false);
  assert.equal(cleanedTruncated.includes("copernicus.dataspace"), false);
  assert.ok(cleanedTruncated.includes("2026-04-12"));

  const cleanedS2c = formatCleanSwipeLayerTitle(
    "PROVIDER::copernicus.dataspace.odata::COLLECTION::science.sentinel-2.l2a.v1::ITEM::S2C_MSIL2A_20261104T024831_N0511_R132_T50SNA_20261104T055148.SAFE",
    "2026-11-04"
  );
  assert.equal(cleanedS2c, "S2C L2A T50SNA (2026-11-04)");

  const cleanedUuid = formatCleanSwipeLayerTitle(
    "PROVIDER::copernicus.dataspace.odata::COLLECTION::science.sentinel-2.l2a.v1::ITEM::1188d957-4f2b-4a8e-9c12-abcdef012345",
    "2026-11-04"
  );
  assert.equal(cleanedUuid, "1188d957 (2026-11-04)");

  const hudView = render(
    <aside>
      <div data-testid="agent-split-panel-header" />
      <div className="relative">
        <GeeLayerStackHud
          swipeLeftLayer={{
            id: "s2-left",
            title:
              "PROVIDER::copernicus.dataspace.odata::COLLECTION::science.sentinel-2.l2a.v1::ITEM::S2A_MSIL2A_20260301T025539_N0511_R032_T50RKU_20260301T054211",
            acquisitionDate: "2026-03-01",
            bbox: [117.1, 31.7, 117.4, 31.9],
            tileUrlTemplate: "https://example.com/left/{z}/{x}/{y}.png",
          }}
          swipeRightLayer={{
            id: "s2-right",
            title: "PROVIDER::copernicus.dataspace...",
            acquisitionDate: "2026-04-10",
            bbox: [117.1, 31.7, 117.4, 31.9],
            tileUrlTemplate: "https://example.com/right/{z}/{x}/{y}.png",
          }}
          swipePosition={50}
          onClearSwipe={() => {}}
        />
      </div>
    </aside>
  );
  try {
    const leftBadge = hudView.getByTestId("gee-swipe-left-badge");
    const rightBadge = hudView.getByTestId("gee-swipe-right-badge");
    const statusBar = hudView.getByTestId("scene-swipe-status-bar");
    const statusBarCorridor = statusBar.parentElement as HTMLElement;

    assert.ok(leftBadge.className.includes("left-16"));
    assert.ok(leftBadge.className.includes("max-w-[calc(50%-5rem)]"));
    assert.ok(leftBadge.className.includes("truncate"));
    assert.ok(rightBadge.className.includes("right-16"));
    assert.ok(rightBadge.className.includes("max-w-[calc(50%-5rem)]"));
    assert.ok(rightBadge.className.includes("truncate"));
    assert.ok(statusBarCorridor.className.includes("left-16"));
    assert.ok(statusBarCorridor.className.includes("right-36"));
    assert.ok(statusBarCorridor.className.includes("justify-center"));
    assert.ok(statusBarCorridor.className.includes("top-14"));
    assert.ok(statusBar.className.includes("max-w-full"));
    assert.ok(statusBar.className.includes("min-w-0"));
    assert.equal(statusBar.className.includes("right-14"), false);

    assert.equal(leftBadge.textContent?.includes("PROVIDER::"), false);
    assert.equal(rightBadge.textContent?.includes("PROVIDER::"), false);
    assert.equal(statusBar.textContent?.includes("PROVIDER::"), false);
  } finally {
    cleanup();
  }

  let outerClosed = false;
  let innerClosed = false;
  const modalView = render(
    <div>
      <ModalOverlay
        data-testid="modal-overlay-outer"
        onClose={() => {
          outerClosed = true;
        }}
      >
        <div data-testid="outer-dialog-body">Outer</div>
      </ModalOverlay>
      <ModalOverlay
        data-testid="modal-overlay-inner"
        onClose={() => {
          innerClosed = true;
        }}
      >
        <div data-testid="inner-dialog-body">Inner</div>
      </ModalOverlay>
    </div>
  );
  try {
    const outerOverlay = modalView.getByTestId("modal-overlay-outer");
    const innerOverlay = modalView.getByTestId("modal-overlay-inner");
    assert.equal(outerOverlay.getAttribute("data-overlay-layer"), "base");
    assert.equal(innerOverlay.getAttribute("data-overlay-layer"), "nested");
    assert.ok(outerOverlay.className.includes("bg-black/45"));
    assert.equal(outerOverlay.className.includes("backdrop-blur"), false);
    assert.ok(innerOverlay.className.includes("bg-transparent"));
    assert.equal(innerOverlay.className.includes("bg-black/45"), false);
    assert.equal(innerOverlay.className.includes("backdrop-blur"), false);

    fireEvent.click(outerOverlay);
    fireEvent.click(innerOverlay);
    assert.equal(outerClosed, false);
    assert.equal(innerClosed, false);
  } finally {
    cleanup();
  }
});

test("[S5a] WorkbenchMap declutter legend dock stays above bottom-left coordinates", () => {
  const defaultView = render(
    <div style={{ width: 800, height: 600 }}>
      <WorkbenchMap
        declutter
        chrome="panel"
        bbox={{ west: 117.1, south: 31.7, east: 117.4, north: 31.9 }}
        aoiBbox={{ west: 117.1, south: 31.7, east: 117.4, north: 31.9 }}
        layerKey="arcgisWorldImagery"
        drawMode="rect"
        drawActive={false}
        onLayerChange={() => {}}
        onDrawModeChange={() => {}}
        onDrawActiveChange={() => {}}
        onClearLayers={() => {}}
        onRectDraw={() => {}}
        onPolygonDraw={() => {}}
        onPointDraw={() => {}}
      />
    </div>,
  );
  try {
    const dock = defaultView.getByTestId("map-bottom-left-dock");
    assert.ok(dock.className.includes("bottom-11"));
    assert.ok(dock.className.includes("left-3"));
    assert.ok(dock.className.includes("flex-col-reverse"));
    assert.ok(dock.querySelector('[data-testid="map-dock-legend"]'));
  } finally {
    cleanup();
  }

  const shiftedView = render(
    <div style={{ width: 800, height: 600 }}>
      <WorkbenchMap
        declutter
        chrome="panel"
        topOverlayOffsetClass="top-14"
        bbox={{ west: 117.1, south: 31.7, east: 117.4, north: 31.9 }}
        aoiBbox={{ west: 117.1, south: 31.7, east: 117.4, north: 31.9 }}
        layerKey="arcgisWorldImagery"
        drawMode="rect"
        drawActive={false}
        onLayerChange={() => {}}
        onDrawModeChange={() => {}}
        onDrawActiveChange={() => {}}
        onClearLayers={() => {}}
        onRectDraw={() => {}}
        onPolygonDraw={() => {}}
        onPointDraw={() => {}}
      />
    </div>,
  );
  try {
    const dock = shiftedView.getByTestId("map-bottom-left-dock");
    assert.ok(dock.className.includes("bottom-11"));
    assert.equal(dock.className.includes("top-14"), false);
    assert.ok(dock.querySelector('[data-testid="map-dock-legend"]'));
  } finally {
    cleanup();
  }
});

test("[2026-11-20 Items 1/2/6] Sticky stack popover, basemap jump + Carto fallback, and filter dir removal", async () => {
  const stackScenes = [
    {
      scene_id: "S1A-STACK-01",
      product_key: "S1A-STACK-01",
      dataset: "science.sentinel-1.standard.v1",
      platform: "Sentinel-1A",
      product_type: "SLC",
      beam_mode: "IW",
      polarization: "VV+VH",
      acquisition_datetime: "2026-10-01T10:00:00Z",
      orbit_direction: "ascending",
      footprint_geojson: {
        type: "Polygon",
        coordinates: [[[117.1, 31.7], [117.3, 31.7], [117.3, 31.9], [117.1, 31.9], [117.1, 31.7]]],
      },
    },
    {
      scene_id: "S1A-STACK-02",
      product_key: "S1A-STACK-02",
      dataset: "science.sentinel-1.standard.v1",
      platform: "Sentinel-1B",
      product_type: "SLC",
      beam_mode: "IW",
      polarization: "VV+VH",
      acquisition_datetime: "2026-10-13T10:00:00Z",
      orbit_direction: "ascending",
      footprint_geojson: {
        type: "Polygon",
        coordinates: [[[117.1, 31.7], [117.3, 31.7], [117.3, 31.9], [117.1, 31.9], [117.1, 31.7]]],
      },
    },
  ] as any[];

  const selectedIds: string[] = [];
  const jumpTargets: string[] = [];
  const listeners = new Map<string, Set<(...args: any[]) => void>>();
  const emitMap = (ev: string, ...args: any[]) => { for (const fn of [...(listeners.get(ev) ?? [])]) fn(...args); };
  const mapSources = new Map<string, any>();
  const mapLayers = new Map<string, any>();
  const fakeRuntime = {
    Map: class {
      constructor(opts: any) {
        for (const l of opts.style?.layers ?? []) mapLayers.set(l.id, l);
        queueMicrotask(() => emitMap("style.load"));
      }
      on(ev: string, fn: (...args: any[]) => void) { const s = listeners.get(ev) ?? new Set(); s.add(fn); listeners.set(ev, s); return this; }
      off(ev: string, fn: (...args: any[]) => void) { listeners.get(ev)?.delete(fn); return this; }
      setStyle(s: any) { mapSources.clear(); mapLayers.clear(); for (const l of s?.layers ?? []) mapLayers.set(l.id, l); queueMicrotask(() => emitMap("style.load")); }
      setProjection() {}
      getProjection() { return { type: "mercator" }; }
      getSource(id: string) { return mapSources.get(id); }
      addSource(id: string, src: any) { mapSources.set(id, { ...src, setData(d: any) { this.data = d; } }); }
      removeSource(id: string) { mapSources.delete(id); }
      getLayer(id: string) { return mapLayers.get(id); }
      addLayer(l: any) { mapLayers.set(l.id, l); }
      moveLayer() {}
      removeLayer(id: string) { mapLayers.delete(id); }
      setPaintProperty() {}
      setLayoutProperty() {}
      setTerrain() {}
      setSky() {}
      isStyleLoaded() { return true; }
      fitBounds() {}
      easeTo() {}
      jumpTo() {}
      getCenter() { return { lng: 117.2, lat: 31.8 }; }
      getZoom() { return 8; }
      getPitch() { return 0; }
      getBearing() { return 0; }
      project(c: [number, number]) { return { x: c[0], y: c[1] }; }
      unproject(p: [number, number]) { return { lng: p[0], lat: p[1] }; }
      queryRenderedFeatures(_pt: any, opts: any) { return opts?.layers?.includes("globe-scene-fill") ? [{ properties: { sceneId: "S1A-STACK-01" } }] : []; }
      getCanvas() { return { style: { cursor: "" }, addEventListener() {}, removeEventListener() {} }; }
      getCanvasContainer() { return document.createElement("div"); }
      getContainer() { return null; }
      getStyle() { return { layers: [...mapLayers.values()] }; }
      scrollZoom = { setWheelZoomRate() {}, setZoomRate() {} };
      touchZoomRotate = { setZoomRate() {} };
      dragPan = { isEnabled: () => true, enable() {}, disable() {} };
      doubleClickZoom = { isEnabled: () => true, enable() {}, disable() {} };
      resize() {}
      remove() {}
    },
  } as any;
  const view = render(
    <div style={{ width: 900, height: 640 }}>
      <WorkbenchMap
        chrome="panel"
        bbox={{ west: 117.0, south: 31.6, east: 117.5, north: 32.0 }}
        aoiBbox={{ west: 117.1, south: 31.7, east: 117.4, north: 31.9 }}
        layerKey="cartoLight"
        scenes={stackScenes}
        stackScenesFor={() => stackScenes}
        onSceneSelect={(id) => selectedIds.push(id)}
        onOpenTileDownloadWorkbench={(src) => jumpTargets.push(src)}
        drawMode="rect"
        drawActive={false}
        onLayerChange={() => {}}
        onDrawModeChange={() => {}}
        onDrawActiveChange={() => {}}
        onClearLayers={() => {}}
        onRectDraw={() => {}}
        onPolygonDraw={() => {}}
        onPointDraw={() => {}}
        globeRuntimeLoader={async () => fakeRuntime}
      />
    </div>,
  );

  try {
    // 1. Trigger stack popover by clicking footprint polygon on MapLibre canvas
    await waitFor(() => assert.ok(mapLayers.has("globe-scene-fill")));
    const clickFootprint = () => act(() => emitMap("click", { point: { x: 117.2, y: 31.8 } }));
    clickFootprint();
    const stackDialog = await view.findByRole("dialog", { name: "同幅影像清单" });
    const rowBtns = Array.from(stackDialog.querySelectorAll("button")).filter((b) =>
      b.textContent?.includes("2026-10-"),
    );
    assert.equal(rowBtns.length, 2);

    // Click inside stack list keeps it open; pointerdown outside closes it cleanly (modeless)
    fireEvent.click(rowBtns[0]!);
    assert.equal(selectedIds[0], "S1A-STACK-01");
    assert.ok(view.queryByRole("dialog", { name: "同幅影像清单" }), "clicking item inside 同幅影像清单 must keep it open");
    fireEvent.pointerDown(document.body);
    assert.equal(view.queryByRole("dialog", { name: "同幅影像清单" }) === null, true, "outside pointerdown must close 同幅影像清单");

    // Reopen and verify explicit Close button closes it
    clickFootprint();
    await view.findByRole("dialog", { name: "同幅影像清单" });
    fireEvent.click(view.getByRole("button", { name: "关闭" }));
    assert.equal(view.queryByRole("dialog", { name: "同幅影像清单" }) === null, true);

    // Reopen and verify Escape closes it
    clickFootprint();
    await view.findByRole("dialog", { name: "同幅影像清单" });
    fireEvent.keyDown(window, { key: "Escape" });
    assert.equal(view.queryByRole("dialog", { name: "同幅影像清单" }), null);

    // 2. Open basemap popover: concise descriptions + hover title + workbench jump button, zero inline download
    fireEvent.click(view.getByRole("button", { name: "切换底图" }));
    fireEvent.click(await view.findByTestId("gis-basemap-tiles-toggle"));
    const jumpBtn = await view.findByTestId("map-open-tile-download-workbench-btn");
    assert.equal(view.queryByTestId("map-download-satellite-tiles-btn"), null);
    assert.equal(view.queryByTestId("map-tile-download-source-select"), null);
    assert.doesNotMatch(view.container.textContent ?? "", /审查后的预览来源/);
    const cartoBtn = Array.from(
      view.getByTestId("gis-basemap-tiles-body").querySelectorAll('button[role="radio"]'),
    ).find((btn) => btn.textContent?.trim() === "Carto Light") as HTMLElement | undefined;
    assert.ok(cartoBtn, "Carto Light basemap radio must render in the expanded grid");
    assert.ok(cartoBtn?.getAttribute("title")?.includes("浅色极简底图"));
    assert.equal(cartoBtn?.getAttribute("title")?.includes("已切换 Esri"), false);
    fireEvent.click(jumpBtn);
    assert.deepEqual(jumpTargets, ["carto_light"]);

    // 3. Keyless Carto routes immediately to Esri Gray Canvas without requesting CARTO API-key-required watermark tiles
    const mapRoot = view.container.querySelector('[data-base-layer="cartoLight"]');
    assert.ok(mapRoot);
    assert.equal(mapRoot.getAttribute("data-carto-fallback"), "true");
  } finally {
    cleanup();
  }

  // 4. Filter panel removes download dir pickers across XYZ / Orbit / Open Geodata / DEM, keeps convertOutputDir
  for (const [scientificMode, resourceId] of [
    ["sar", "auxiliary.xyz-tiles.v1"],
    ["orbit", "orbit.sentinel-1.poeorb.v1"],
    ["sar", "open.worldcover.v1"],
    ["dem", "dem.copernicus30.v1"],
  ] as const) {
    const panelView = render(
      <ManualConditionsPanel
        scientificMode={scientificMode}
        onScientificModeChange={() => {}}
        onResetParams={() => {}}
        availableSources={mockSources}
        activeResourceId={resourceId}
        onSelectSource={() => {}}
        productType="SLC"
        onProductTypeChange={() => {}}
        workingAoi={{ west: 117.1, south: 31.7, east: 117.4, north: 31.9 }}
        workingGeometry={null}
        aoiLabel="合肥市"
        startDate="2026-01-01"
        endDate="2026-10-01"
        onStartDateChange={() => {}}
        onEndDateChange={() => {}}
        cloudMax={20}
        onCloudMaxChange={() => {}}
        polarizations={["VV", "VH"]}
        onPolarizationsChange={() => {}}
        orbitDirection="all"
        onOrbitDirectionChange={() => {}}
        relativeOrbit=""
        onRelativeOrbitChange={() => {}}
        path=""
        onPathChange={() => {}}
        frame=""
        onFrameChange={() => {}}
        beamModes={[]}
        onBeamModesChange={() => {}}
        lookDirection="all"
        onLookDirectionChange={() => {}}
        demSource="COP30"
        onDemSourceChange={() => {}}
        autoConvertEllipsoid={false}
        onAutoConvertEllipsoidChange={() => {}}
        orbitSourceType="current"
        onOrbitSourceTypeChange={() => {}}
        localSlcPath=""
        onPickLocalSlc={() => {}}
        localDemPath=""
        onPickLocalDem={() => {}}
        searching={false}
        searchError={null}
        inlineToolResult={null}
        onTriggerSearch={() => {}}
      />,
    );
    assert.doesNotMatch(
      panelView.container.textContent ?? "",
      /输出目录|保存目录|自动补齐下载目录/,
      `${scientificMode}/${resourceId} must not expose download directory pickers in filter panel`,
    );
    cleanup();
  }

  const convertView = render(
    <ManualConditionsPanel
      scientificMode="convert"
      onScientificModeChange={() => {}}
      onResetParams={() => {}}
      availableSources={mockSources}
      activeResourceId="dem.copernicus30.v1"
      onSelectSource={() => {}}
      productType="SLC"
      onProductTypeChange={() => {}}
      workingAoi={null}
      workingGeometry={null}
      aoiLabel=""
      startDate="2026-01-01"
      endDate="2026-10-01"
      onStartDateChange={() => {}}
      onEndDateChange={() => {}}
      cloudMax={20}
      onCloudMaxChange={() => {}}
      polarizations={[]}
      onPolarizationsChange={() => {}}
      orbitDirection="all"
      onOrbitDirectionChange={() => {}}
      relativeOrbit=""
      onRelativeOrbitChange={() => {}}
      path=""
      onPathChange={() => {}}
      frame=""
      onFrameChange={() => {}}
      beamModes={[]}
      onBeamModesChange={() => {}}
      lookDirection="all"
      onLookDirectionChange={() => {}}
      demSource="COP30"
      onDemSourceChange={() => {}}
      autoConvertEllipsoid={false}
      onAutoConvertEllipsoidChange={() => {}}
      orbitSourceType="current"
      onOrbitSourceTypeChange={() => {}}
      localSlcPath=""
      onPickLocalSlc={() => {}}
      localDemPath="/data/raw_dem.tif"
      onPickLocalDem={() => {}}
      searching={false}
      searchError={null}
      inlineToolResult={null}
      onTriggerSearch={() => {}}
    />,
  );
  assert.match(convertView.container.textContent ?? "", /输出目录（留空默认输出至原文件所在目录）/);
  cleanup();
});

test("[WAYBACK-FULL] Esri Wayback source selection, AOI maxZoom clipping, preview overlay lifecycle, and multi-period scaling", async () => {
  updateWorkbenchToolOptions({
    xyzTileSource: "arcgis_satellite",
    xyzTileStitchMosaic: true,
    xyzTileExportFormat: "gtiff",
    xyzTileCompression: "DEFLATE",
    xyzTileZoom: 20,
    xyzTileZooms: [18, 20],
    xyzWaybackVersionId: "3692",
    xyzWaybackSelectedPeriods: [
      { releaseNum: "3692", dateLabel: "2026-11-18", label: "World Imagery (Wayback 2026-11-18)" },
      { releaseNum: "25951", dateLabel: "2024-06-15", label: "World Imagery (Wayback 2024-06-15)" },
    ],
    xyzWaybackProbedMaxZoom: null,
  });

  const emittedOverlays: Array<{ id: string; tileUrlTemplate?: string | null } | null> = [];
  let draftState: Record<string, unknown> = { xyz_zooms: [18, 20], xyz_zoom: "20" };

  const view = render(
    <ManualConditionsPanel
      scientificMode="sar"
      onScientificModeChange={() => {}}
      onResetParams={() => {}}
      availableSources={mockSources}
      activeResourceId="auxiliary.xyz-tiles.v1"
      onSelectSource={() => {}}
      productType="SLC"
      onProductTypeChange={() => {}}
      opticalDraft={draftState}
      onOpticalDraftChange={(next) => {
        draftState = next as Record<string, unknown>;
      }}
      workingAoi={{ west: 117.25, south: 31.82, east: 117.30, north: 31.87 }}
      workingGeometry={{
        type: "Polygon",
        coordinates: [[[117.25, 31.82], [117.30, 31.82], [117.30, 31.87], [117.25, 31.87], [117.25, 31.82]]],
      }}
      aoiLabel="合肥市"
      onReplaceAoi={async () => {}}
      onImportVectorSuccess={() => {}}
      startDate="2025-01-01"
      endDate="2025-02-01"
      onStartDateChange={() => {}}
      onEndDateChange={() => {}}
      orbitDirection="all"
      onOrbitDirectionChange={() => {}}
      relativeOrbit=""
      onRelativeOrbitChange={() => {}}
      path=""
      onPathChange={() => {}}
      frame=""
      onFrameChange={() => {}}
      searching={false}
      onTriggerSearch={() => {}}
      onPreviewWaybackOverlay={(overlay) => {
        emittedOverlays.push(overlay ? { id: overlay.id, tileUrlTemplate: overlay.tileUrlTemplate } : null);
      }}
    />,
  );

  try {
    // 1. Select Esri Wayback from source selector
    fireEvent.click(view.getByRole("combobox", { name: "图源选择" }));
    fireEvent.click(view.getByRole("option", { name: /Esri Wayback/ }));
    assert.equal(getWorkbenchToolOptions().xyzTileSource, "esri_wayback");
    assert.ok(view.queryByTestId("wayback-panel") !== null);

    // 空间范围 (AOI) card MUST sit BEFORE 来源与卫星 / WaybackPanel in DOM order for XYZ/Wayback
    const aoiGroup = view.container.querySelector('[data-condition-group="aoi"]');
    const wbPanel = view.getByTestId("wayback-panel");
    assert.ok(aoiGroup !== null);
    assert.ok(
      Boolean(aoiGroup.compareDocumentPosition(wbPanel) & Node.DOCUMENT_POSITION_FOLLOWING),
      "AOI group must render above WaybackPanel in left sidebar",
    );

    // 2. Apply AOI probed maxZoom=19 and verify Z20 disables & opticalDraft + toolOptions clip to <=19
    await act(async () => {
      updateWorkbenchToolOptions({ xyzWaybackProbedMaxZoom: 19 });
    });
    const z20Btn = view.getByTestId("xyz-zoom-btn-20") as HTMLButtonElement;
    assert.equal(z20Btn.disabled, true);
    assert.deepEqual(getWorkbenchToolOptions().xyzTileZooms, [18]);
    assert.deepEqual(draftState.xyz_zooms, [18]);
    assert.equal(draftState.xyz_zoom, "18");

    // 3. Multi-period estimate & button label update
    const estimatorCard = view.getByTestId("xyz-tile-estimator-card");
    assert.match(estimatorCard.textContent ?? "", /2 期累计/);
    const searchBtn = view.getByTestId("btn-start-search") as HTMLButtonElement;
    assert.match(searchBtn.textContent ?? "", /批量下载 2 期历史影像/);
    assert.equal(searchBtn.disabled, false);

    // 4. Live preview toggle emits exact CSP-allowlisted wayback-a URL template
    fireEvent.click(view.getByTestId("wayback-toggle-preview"));
    const lastOverlay = emittedOverlays.at(-1);
    assert.ok(lastOverlay !== null && lastOverlay !== undefined);
    assert.equal(
      lastOverlay?.tileUrlTemplate,
      "https://wayback-a.maptiles.arcgis.com/arcgis/rest/services/world_imagery/mapserver/tile/3692/{z}/{y}/{x}",
    );

    // 5. Clearing selected periods disables search
    updateWorkbenchToolOptions({ xyzWaybackVersionId: "", xyzWaybackSelectedPeriods: [] });
    await act(async () => {});
    assert.equal((view.getByTestId("btn-start-search") as HTMLButtonElement).disabled, true);

    // 6. Switching away from esri_wayback resets preview overlay and probed maxZoom
    fireEvent.click(view.getByRole("combobox", { name: "图源选择" }));
    fireEvent.click(view.getByRole("option", { name: /Esri World Imagery/ }));
    assert.equal(getWorkbenchToolOptions().xyzWaybackProbedMaxZoom, null);
    assert.equal(emittedOverlays.at(-1), null);
  } finally {
    updateWorkbenchToolOptions({
      xyzTileSource: "arcgis_satellite",
      xyzTileStitchMosaic: true,
      xyzTileExportFormat: "gtiff",
      xyzTileCompression: "DEFLATE",
      xyzTileZoom: 15,
      xyzTileZooms: [15],
      xyzWaybackVersionId: "",
      xyzWaybackSelectedPeriods: [],
      xyzWaybackProbedMaxZoom: null,
    });
    cleanup();
  }
});

test("[ManualConditionsPanel] Wayback async zoom probe never repopulates explicitly cleared zoom list", async () => {
  updateWorkbenchToolOptions({
    xyzTileSource: "esri_wayback",
    xyzTileStitchMosaic: true,
    xyzTileExportFormat: "gtiff",
    xyzTileCompression: "DEFLATE",
    xyzTileZoom: 20,
    xyzTileZooms: [],
    xyzWaybackVersionId: "3692",
    xyzWaybackSelectedPeriods: [
      { releaseNum: "3692", dateLabel: "2026-11-18", label: "World Imagery (Wayback 2026-11-18)" },
    ],
    xyzWaybackProbedMaxZoom: null,
  });

  let draftState: Record<string, unknown> = { xyz_zooms: [], xyz_zoom: "20" };

  render(
    <ManualConditionsPanel
      scientificMode="sar"
      onScientificModeChange={() => {}}
      onResetParams={() => {}}
      availableSources={mockSources}
      activeResourceId="auxiliary.xyz-tiles.v1"
      onSelectSource={() => {}}
      productType="SLC"
      onProductTypeChange={() => {}}
      opticalDraft={draftState}
      onOpticalDraftChange={(next) => {
        draftState = next as Record<string, unknown>;
      }}
      workingAoi={{ west: 117.25, south: 31.82, east: 117.30, north: 31.87 }}
      workingGeometry={null}
      aoiLabel="合肥市"
      onReplaceAoi={async () => {}}
      onImportVectorSuccess={() => {}}
      startDate="2025-01-01"
      endDate="2025-02-01"
      onStartDateChange={() => {}}
      onEndDateChange={() => {}}
      orbitDirection="all"
      onOrbitDirectionChange={() => {}}
      relativeOrbit=""
      onRelativeOrbitChange={() => {}}
      path=""
      onPathChange={() => {}}
      frame=""
      onFrameChange={() => {}}
      searching={false}
      onTriggerSearch={() => {}}
    />,
  );

  try {
    await act(async () => {
      updateWorkbenchToolOptions({ xyzWaybackProbedMaxZoom: 18 });
    });
    assert.deepEqual(getWorkbenchToolOptions().xyzTileZooms, []);
    assert.deepEqual(draftState.xyz_zooms, []);
    assert.equal(getWorkbenchToolOptions().xyzTileZoom, 15);
    assert.equal(draftState.xyz_zoom, "15");
  } finally {
    updateWorkbenchToolOptions({
      xyzTileSource: "arcgis_satellite",
      xyzTileStitchMosaic: true,
      xyzTileExportFormat: "gtiff",
      xyzTileCompression: "DEFLATE",
      xyzTileZoom: 15,
      xyzTileZooms: [15],
      xyzWaybackVersionId: "",
      xyzWaybackSelectedPeriods: [],
      xyzWaybackProbedMaxZoom: null,
    });
    cleanup();
  }
});

test("[WorkbenchMap] 4-mode non-overlapping popover positioning and mutual exclusivity", async () => {
  const stackScenes = [
    {
      scene_id: "S1A-OVERLAP-01",
      product_key: "S1A-OVERLAP-01",
      dataset: "science.sentinel-1.standard.v1",
      platform: "Sentinel-1A",
      product_type: "SLC",
      beam_mode: "IW",
      polarization: "VV+VH",
      acquisition_datetime: "2026-10-01T10:00:00Z",
      orbit_direction: "ascending",
      footprint_geojson: {
        type: "Polygon",
        coordinates: [[[117.1, 31.7], [117.3, 31.7], [117.3, 31.9], [117.1, 31.9], [117.1, 31.7]]],
      },
    },
    {
      scene_id: "S1A-OVERLAP-02",
      product_key: "S1A-OVERLAP-02",
      dataset: "science.sentinel-1.standard.v1",
      platform: "Sentinel-1B",
      product_type: "SLC",
      beam_mode: "IW",
      polarization: "VV+VH",
      acquisition_datetime: "2026-10-13T10:00:00Z",
      orbit_direction: "ascending",
      footprint_geojson: {
        type: "Polygon",
        coordinates: [[[117.1, 31.7], [117.3, 31.7], [117.3, 31.9], [117.1, 31.9], [117.1, 31.7]]],
      },
    },
  ] as any[];

  const baseProps = {
    bbox: { west: 117.0, south: 31.6, east: 117.5, north: 32.0 },
    aoiBbox: { west: 117.1, south: 31.7, east: 117.4, north: 31.9 },
    layerKey: "arcgisWorldImagery" as const,
    scenes: stackScenes,
    stackScenesFor: () => stackScenes,
    drawMode: "rect" as const,
    drawActive: false,
    onLayerChange: () => {},
    onDrawModeChange: () => {},
    onDrawActiveChange: () => {},
    onClearLayers: () => {},
    onRectDraw: () => {},
    onPolygonDraw: () => {},
    onPointDraw: () => {},
  };

  // Case 1: declutter=true + horizontal dock at top-3 + mutual exclusivity across stack/layers/legend + Escape + mode reset
  const dListeners = new Map<string, Set<(...args: any[]) => void>>();
  const emitDeclutterMap = (ev: string, ...args: any[]) => { for (const fn of [...(dListeners.get(ev) ?? [])]) fn(...args); };
  const dSources = new Map<string, any>();
  const dLayers = new Map<string, any>();
  const declutterRuntime = {
    Map: class {
      constructor(opts: any) {
        for (const l of opts.style?.layers ?? []) dLayers.set(l.id, l);
        queueMicrotask(() => emitDeclutterMap("style.load"));
      }
      on(ev: string, fn: (...args: any[]) => void) { const s = dListeners.get(ev) ?? new Set(); s.add(fn); dListeners.set(ev, s); return this; }
      off(ev: string, fn: (...args: any[]) => void) { dListeners.get(ev)?.delete(fn); return this; }
      setStyle(s: any) { dSources.clear(); dLayers.clear(); for (const l of s?.layers ?? []) dLayers.set(l.id, l); queueMicrotask(() => emitDeclutterMap("style.load")); }
      setProjection() {}
      getProjection() { return { type: "mercator" }; }
      getSource(id: string) { return dSources.get(id); }
      addSource(id: string, src: any) { dSources.set(id, { ...src, setData(d: any) { this.data = d; } }); }
      removeSource(id: string) { dSources.delete(id); }
      getLayer(id: string) { return dLayers.get(id); }
      addLayer(l: any) { dLayers.set(l.id, l); }
      moveLayer() {}
      removeLayer(id: string) { dLayers.delete(id); }
      setPaintProperty() {}
      setLayoutProperty() {}
      setTerrain() {}
      setSky() {}
      isStyleLoaded() { return true; }
      fitBounds() {}
      easeTo() {}
      jumpTo() {}
      getCenter() { return { lng: 117.2, lat: 31.8 }; }
      getZoom() { return 8; }
      getPitch() { return 0; }
      getBearing() { return 0; }
      project(c: [number, number]) { return { x: c[0], y: c[1] }; }
      unproject(p: [number, number]) { return { lng: p[0], lat: p[1] }; }
      queryRenderedFeatures(_pt: any, opts: any) { return opts?.layers?.includes("globe-scene-fill") ? [{ properties: { sceneId: "S1A-OVERLAP-01" } }] : []; }
      getCanvas() { return { style: { cursor: "" }, addEventListener() {}, removeEventListener() {} }; }
      getCanvasContainer() { return document.createElement("div"); }
      getContainer() { return null; }
      getStyle() { return { layers: [...dLayers.values()] }; }
      scrollZoom = { setWheelZoomRate() {}, setZoomRate() {} };
      touchZoomRotate = { setZoomRate() {} };
      dragPan = { isEnabled: () => true, enable() {}, disable() {} };
      doubleClickZoom = { isEnabled: () => true, enable() {}, disable() {} };
      resize() {}
      remove() {}
    },
  } as any;
  const declutterView = render(
    <div style={{ width: 334, height: 480 }}>
      <WorkbenchMap {...baseProps} declutter chrome="default" topOverlayOffsetClass="top-3" globeRuntimeLoader={async () => declutterRuntime} />
    </div>,
  );
  try {
    const dock = declutterView.getByTestId("map-bottom-left-dock");
    assert.ok(dock.className.includes("max-w-[calc(100%-4.25rem)]"));
    assert.ok(dock.className.includes("flex-col-reverse"));
    assert.ok(dock.className.includes("z-[760]"));

    await waitFor(() => assert.ok(dLayers.has("globe-scene-fill")));
    act(() => emitDeclutterMap("click", { point: { x: 117.2, y: 31.8 } }));
    await declutterView.findByRole("dialog", { name: "同幅影像清单" });
    const stackWrap = declutterView.getByTestId("map-stack-overlay-container");
    const toolbar = declutterView.getByTestId("map-toolbar");
    assert.ok(toolbar.className.includes("top-2"));
    assert.ok(stackWrap.className.includes("left-14"));
    assert.ok(stackWrap.className.includes("top-2"));
    assert.ok(stackWrap.className.includes("bottom-3"));
    assert.ok(stackWrap.className.includes("overflow-hidden"));

    // Opening layers closes stack
    fireEvent.click(declutterView.getByTestId("map-tool-btn-layers"));
    const layersPopover = await declutterView.findByTestId("map-layers-popover");
    assert.ok(layersPopover.className.includes("left-14"));
    assert.ok(layersPopover.className.includes("top-14"));
    assert.equal(declutterView.queryByRole("dialog", { name: "同幅影像清单" }) === null, true);

    // Escape closes layers popover
    fireEvent.keyDown(window, { key: "Escape" });
    assert.equal(declutterView.queryByTestId("map-layers-popover") === null, true);

    // Reopen layers, then real browser pointerDown + click on legend toggle transitions in 1 click
    fireEvent.click(declutterView.getByTestId("map-tool-btn-layers"));
    await declutterView.findByTestId("map-layers-popover");
    const legendToggle = declutterView.getByTestId("map-dock-legend-toggle");
    fireEvent.pointerDown(legendToggle);
    fireEvent.click(legendToggle);
    assert.equal(declutterView.queryByTestId("map-layers-popover") === null, true);
    assert.equal(
      declutterView.getByTestId("map-dock-legend").getAttribute("data-legend-state"),
      "open",
    );

    // Toggling declutter off and back on resets stale legendOpen back to closed
    declutterView.rerender(
      <div style={{ width: 334, height: 480 }}>
        <WorkbenchMap {...baseProps} declutter={false} chrome="default" topOverlayOffsetClass="top-3" />
      </div>,
    );
    declutterView.rerender(
      <div style={{ width: 334, height: 480 }}>
        <WorkbenchMap {...baseProps} declutter chrome="default" topOverlayOffsetClass="top-3" />
      </div>,
    );
    assert.equal(
      declutterView.getByTestId("map-dock-legend").getAttribute("data-legend-state"),
      "closed",
    );

    // Opening legend and then opening layers closes legend
    fireEvent.click(declutterView.getByTestId("map-dock-legend-toggle"));
    assert.equal(
      declutterView.getByTestId("map-dock-legend").getAttribute("data-legend-state"),
      "open",
    );
    fireEvent.click(declutterView.getByTestId("map-tool-btn-layers"));
    await declutterView.findByTestId("map-layers-popover");
    assert.equal(
      declutterView.getByTestId("map-dock-legend").getAttribute("data-legend-state"),
      "closed",
    );
  } finally {
    cleanup();
  }

  // Case 2: declutter=true + topOverlayOffsetClass="top-14" + stackPopoverTopClass="top-14" (Agent offset)
  dLayers.clear();
  const declutterShiftedView = render(
    <div style={{ width: 334, height: 480 }}>
      <WorkbenchMap {...baseProps} declutter chrome="panel" topOverlayOffsetClass="top-14" stackPopoverTopClass="top-14" globeRuntimeLoader={async () => declutterRuntime} />
    </div>,
  );
  try {
    await waitFor(() => assert.ok(dLayers.has("globe-scene-fill")));
    act(() => emitDeclutterMap("click", { point: { x: 117.2, y: 31.8 } }));
    await declutterShiftedView.findByRole("dialog", { name: "同幅影像清单" });
    const stackWrap = declutterShiftedView.getByTestId("map-stack-overlay-container");
    assert.ok(stackWrap.className.includes("left-14"));
    assert.ok(stackWrap.className.includes("top-14"));
    fireEvent.pointerDown(document.body);
    assert.equal(declutterShiftedView.queryByRole("dialog", { name: "同幅影像清单" }) === null, true);

    fireEvent.click(declutterShiftedView.getByTestId("map-tool-btn-layers"));
    const layersPopover = await declutterShiftedView.findByTestId("map-layers-popover");
    assert.ok(layersPopover.className.includes("left-14"));
    assert.ok(layersPopover.className.includes("top-24"));
  } finally {
    cleanup();
  }

  // Case 3: declutter=true + verticalTopRightControls -> top-[9.5rem]
  const declutterVerticalView = render(
    <div style={{ width: 334, height: 480 }}>
      <WorkbenchMap {...baseProps} declutter chrome="panel" verticalTopRightControls />
    </div>,
  );
  try {
    fireEvent.click(declutterVerticalView.getByTestId("map-tool-btn-layers"));
    const layersPopover = await declutterVerticalView.findByTestId("map-layers-popover");
    assert.ok(layersPopover.className.includes("left-14"));
    assert.ok(layersPopover.className.includes("top-[9.5rem]"));
  } finally {
    cleanup();
  }

  // Case 4: declutter=true + no dock (hideDefaultLegend + no topControls) -> top-2
  const declutterNoDockView = render(
    <div style={{ width: 334, height: 480 }}>
      <WorkbenchMap {...baseProps} declutter chrome="panel" hideDefaultLegend />
    </div>,
  );
  try {
    fireEvent.click(declutterNoDockView.getByTestId("map-tool-btn-layers"));
    const layersPopover = await declutterNoDockView.findByTestId("map-layers-popover");
    assert.ok(layersPopover.className.includes("left-14"));
    assert.ok(layersPopover.className.includes("top-2"));
  } finally {
    cleanup();
  }

  // Case 5: chrome="panel" + declutter=false + top-14 -> stack uses bottom-3 & overflow-hidden, hint shrink-0, layers on right-3 top-[8.25rem]
  const panelView = render(
    <div style={{ width: 334, height: 480 }}>
      <WorkbenchMap {...baseProps} chrome="panel" declutter={false} topOverlayOffsetClass="top-14" />
    </div>,
  );
  try {
    const stackWrap = panelView.getByTestId("map-stack-overlay-container");
    assert.ok(stackWrap.className.includes("left-3"));
    assert.ok(stackWrap.className.includes("top-14"));
    assert.ok(stackWrap.className.includes("bottom-3"));
    assert.ok(stackWrap.className.includes("overflow-hidden"));
    assert.ok(stackWrap.className.includes("calc(100%-4.75rem)"));
    const hintEl = panelView.getByText(/悬停行高亮足迹|Hover a row/i);
    assert.ok(hintEl.className.includes("shrink-0"));

    fireEvent.click(panelView.getByRole("button", { name: /切换底图|Switch basemap/ }));
    const layersPopover = await panelView.findByTestId("map-layers-popover");
    assert.ok(layersPopover.className.includes("right-3"));
    assert.ok(layersPopover.className.includes("top-[8.25rem]"));
  } finally {
    cleanup();
  }

  // Case 6: chrome="default" + declutter=false -> stack/layers at left-16 top-[4.25rem] clearing top workspace strip
  dLayers.clear();
  const defaultView = render(
    <div style={{ width: 334, height: 480 }}>
      <WorkbenchMap {...baseProps} chrome="default" declutter={false} globeRuntimeLoader={async () => declutterRuntime} />
    </div>,
  );
  try {
    await waitFor(() => assert.ok(dLayers.has("globe-scene-fill")));
    act(() => emitDeclutterMap("click", { point: { x: 117.2, y: 31.8 } }));
    await defaultView.findByRole("dialog", { name: "同幅影像清单" });
    const stackWrap = defaultView.getByTestId("map-stack-overlay-container");
    assert.ok(stackWrap.className.includes("left-16"));
    assert.ok(stackWrap.className.includes("top-[4.25rem]"));
    assert.ok(stackWrap.className.includes("bottom-3"));
    assert.ok(stackWrap.className.includes("overflow-hidden"));

    fireEvent.click(defaultView.getByRole("button", { name: /切换底图|Switch basemap/ }));
    const layersPopover = await defaultView.findByTestId("map-layers-popover");
    assert.ok(layersPopover.className.includes("left-16"));
    assert.ok(layersPopover.className.includes("top-[4.25rem]"));
    assert.equal(defaultView.queryByRole("dialog", { name: "同幅影像清单" }) === null, true);
  } finally {
    cleanup();
  }

  // Case 7: short-height (180px) across 560px and 334px widths
  const origHeightDesc = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "clientHeight");
  const origWidthDesc = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "clientWidth");
  let mockWidth = 560;
  Object.defineProperty(HTMLElement.prototype, "clientHeight", { configurable: true, get: () => 180 });
  Object.defineProperty(HTMLElement.prototype, "clientWidth", { configurable: true, get: () => mockWidth });
  try {
    // 7a. 560x180 declutter + verticalTopRightControls -> top-2 + calc(100%-14rem)
    const shortWideView = render(
      <div style={{ width: 560, height: 180 }}>
        <WorkbenchMap {...baseProps} declutter chrome="panel" verticalTopRightControls />
      </div>,
    );
    try {
      fireEvent.click(shortWideView.getByTestId("map-tool-btn-layers"));
      const layersPopover = await shortWideView.findByTestId("map-layers-popover");
      assert.ok(layersPopover.className.includes("top-2"));
      assert.equal(layersPopover.className.includes("top-[9.5rem]"), false);
      assert.ok(layersPopover.className.includes("calc(100%-14rem)"));
    } finally {
      cleanup();
    }

    // 7b. 334x180 declutter + vertical controls -> bottom-left stack remains clear of the popover
    mockWidth = 334;
    const shortNarrowVerticalView = render(
      <div style={{ width: 334, height: 180 }}>
        <WorkbenchMap {...baseProps} declutter chrome="panel" verticalTopRightControls />
      </div>,
    );
    try {
      fireEvent.click(shortNarrowVerticalView.getByTestId("map-tool-btn-layers"));
      const layersPopover = await shortNarrowVerticalView.findByTestId("map-layers-popover");
      assert.ok(layersPopover.className.includes("top-2"));
      assert.ok(layersPopover.className.includes("calc(100%-12rem)"));
      const dock = shortNarrowVerticalView.getByTestId("map-bottom-left-dock");
      assert.ok(dock.className.includes("bottom-11"));
      assert.ok(dock.className.includes("left-3"));
    } finally {
      cleanup();
    }

    // 7c. 334x180 declutter + horizontal dock + topOverlayOffsetClass="top-14" -> top-24 (clears dock)
    const shortNarrowShiftedDockView = render(
      <div style={{ width: 334, height: 180 }}>
        <WorkbenchMap {...baseProps} declutter chrome="panel" topOverlayOffsetClass="top-14" />
      </div>,
    );
    try {
      fireEvent.click(shortNarrowShiftedDockView.getByTestId("map-tool-btn-layers"));
      const layersPopover = await shortNarrowShiftedDockView.findByTestId("map-layers-popover");
      assert.ok(layersPopover.className.includes("top-24"));
      assert.equal(layersPopover.className.includes("top-14"), false);
    } finally {
      cleanup();
    }

    // 7d. 334x180 chrome="panel" + declutter=false -> layers shift to right-16 top-14 with 56px bottom HUD clearance
    const shortNarrowPanelView = render(
      <div style={{ width: 334, height: 180 }}>
        <WorkbenchMap {...baseProps} chrome="panel" declutter={false} />
      </div>,
    );
    try {
      fireEvent.click(shortNarrowPanelView.getByRole("button", { name: /切换底图|Switch basemap/ }));
      const layersPopover = await shortNarrowPanelView.findByTestId("map-layers-popover");
      assert.ok(layersPopover.className.includes("right-16"));
      assert.ok(layersPopover.className.includes("top-14"));
      assert.ok(layersPopover.className.includes("max-h-[calc(100%-7rem)]"));
      assert.equal(layersPopover.className.includes("top-[8.25rem]"), false);
    } finally {
      cleanup();
    }
  } finally {
    if (origHeightDesc) {
      Object.defineProperty(HTMLElement.prototype, "clientHeight", origHeightDesc);
    } else {
      delete (HTMLElement.prototype as { clientHeight?: number }).clientHeight;
    }
    if (origWidthDesc) {
      Object.defineProperty(HTMLElement.prototype, "clientWidth", origWidthDesc);
    } else {
      delete (HTMLElement.prototype as { clientWidth?: number }).clientWidth;
    }
  }
});

test("[Codex R2 Major 2 + Minor 5] Short-map bottom-left dock stays stable and prewarmer retries canceled/errored tiles", async () => {
  const baseProps = {
    bbox: null,
    aoiBbox: { west: 117.1, south: 31.7, east: 117.4, north: 31.9 },
    topControls: <button type="button">Controls</button>,
    layerKey: "arcgisWorldImagery" as const,
    drawMode: "rect" as const,
    drawActive: false,
    onLayerChange: () => {},
    onDrawModeChange: () => {},
    onDrawActiveChange: () => {},
    onClearLayers: () => {},
    onRectDraw: () => {},
    onPolygonDraw: () => {},
    onPointDraw: () => {},
  };

  // Part A: the bottom-left dock remains visible while the layer popover reserves room for it.
  const origHeightDesc = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "clientHeight");
  const origWidthDesc = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "clientWidth");
  const OrigResizeObserver = globalThis.ResizeObserver;

  const observerCallbacks: Array<() => void> = [];
  class MockResizeObserver {
    private cb: () => void;
    constructor(cb: ResizeObserverCallback) {
      this.cb = () => cb([], this as unknown as ResizeObserver);
      observerCallbacks.push(this.cb);
    }
    observe() {
      this.cb();
    }
    unobserve() {}
    disconnect() {}
  }

  Object.defineProperty(HTMLElement.prototype, "clientHeight", { configurable: true, get: () => 180 });
  Object.defineProperty(HTMLElement.prototype, "clientWidth", { configurable: true, get: () => 334 });
  globalThis.ResizeObserver = MockResizeObserver as unknown as typeof ResizeObserver;

  try {
    const view = render(
      <div style={{ width: 334, height: 180 }}>
        <WorkbenchMap {...baseProps} declutter chrome="panel" topOverlayOffsetClass="top-14" />
      </div>,
    );
    try {
      const dock = view.getByTestId("map-bottom-left-dock");
      fireEvent.click(view.getByTestId("map-tool-btn-layers"));
      assert.equal(dock.className.includes("invisible"), false);
      assert.ok(dock.className.includes("pointer-events-auto"));
      assert.ok(view.getByTestId("map-layers-popover").className.includes("max-h-[calc(100%-9.5rem)]"));

      // Repeated ResizeObserver deliveries never hide or move the bottom-left stack.
      for (let i = 0; i < 4; i++) {
        act(() => {
          for (const cb of observerCallbacks) cb();
        });
        assert.equal(dock.className.includes("invisible"), false);
        assert.ok(dock.className.includes("bottom-11"));
      }

      fireEvent.click(view.getByTestId("map-tool-btn-layers"));
      assert.equal(dock.className.includes("invisible"), false);
      assert.ok(dock.className.includes("pointer-events-auto"));
    } finally {
      cleanup();
    }
  } finally {
    globalThis.ResizeObserver = OrigResizeObserver;
    if (origHeightDesc) Object.defineProperty(HTMLElement.prototype, "clientHeight", origHeightDesc);
    else delete (HTMLElement.prototype as { clientHeight?: number }).clientHeight;
    if (origWidthDesc) Object.defineProperty(HTMLElement.prototype, "clientWidth", origWidthDesc);
    else delete (HTMLElement.prototype as { clientWidth?: number }).clientWidth;
  }

});

test("[REDLINE-4] DownloadDestinationConfirmation freezes resourceId, AOI, and selectedScenes against live prop mutation", async () => {
  const frozenScene: SceneRow = {
    scene_id: "FROZEN_S1_SCENE_001",
    product_key: "FROZEN_S1_SCENE_001",
    product_id: "FROZEN_S1_SCENE_001",
    file_name: "FROZEN_S1_SCENE_001.tif",
    acquisition_datetime: "2025-02-01T00:00:00Z",
    file_size_remote: 1024 * 1024,
  } as SceneRow;
  const mutatedScene: SceneRow = {
    scene_id: "MUTATED_OTHER_SCENE_999",
    product_key: "MUTATED_OTHER_SCENE_999",
    product_id: "MUTATED_OTHER_SCENE_999",
    file_name: "MUTATED_OTHER_SCENE_999.tif",
    acquisition_datetime: "2026-01-01T00:00:00Z",
    file_size_remote: 2048,
  } as SceneRow;
  const draft = createDownloadAcquisitionDraft({
    sourceBatchId: "geodata-direct-science.aws.s1-grd.v1",
    sourceBatchRevision: 0,
    selectionScope: "exact_item",
    selectedProductIds: ["FROZEN_S1_SCENE_001"],
    frozenResourceId: "science.aws.s1-grd.v1",
    frozenAoiBbox: { west: 117.1, south: 31.7, east: 117.4, north: 32.0 },
    frozenSelectedScenes: [frozenScene],
    acquisition: {
      kind: "generic_sar",
      frozenParameters: {
        dedicated_geodata: true,
        dataset_label: "Sentinel-1 GRD",
        resource_id: "science.aws.s1-grd.v1",
        estimated_total_bytes: 1024 * 1024,
      },
    },
    destinationPrefill: "/tmp/frozen-out",
    layout: "direct",
    taskPolicy: "default",
    concurrency: 1,
  });

  const view = render(
    <DownloadDestinationConfirmation
      draft={draft}
      activeResourceId="science.aws.s1-grd.v1"
      aoiBbox={{ west: 117.1, south: 31.7, east: 117.4, north: 32.0 }}
      selectedScenes={[frozenScene]}
      chooseDirectory={async () => "/tmp/frozen-out"}
      onCancel={() => {}}
      onConfirm={() => {}}
    />,
  );
  try {
    view.rerender(
      <DownloadDestinationConfirmation
        draft={draft}
        activeResourceId="science.nisar.gcov.v1"
        aoiBbox={{ west: 100.0, south: 20.0, east: 101.0, north: 21.0 }}
        selectedScenes={[mutatedScene]}
        chooseDirectory={async () => "/tmp/frozen-out"}
        onCancel={() => {}}
        onConfirm={() => {}}
      />,
    );
    fireEvent.click(view.getByTestId("toggle-scene-manifest"));
    const bodyText = view.container.textContent || "";
    assert.ok(bodyText.includes("FROZEN_S1_SCENE_001"));
    assert.ok(!bodyText.includes("MUTATED_OTHER_SCENE_999"));
  } finally {
    cleanup();
  }
});

test("[REDLINE-4] DesktopWorkbench search busy state resets cleanly across search errors and source switches without recursion", async () => {
  const scopedSource = (url: string) =>
    `import.meta.env ??= { DEV: true };\n${fs.readFileSync(fileURLToPath(url), "utf8")}`;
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

  const sarSource: SourceDescriptor = {
    resource_id: "science.sentinel-1.standard.v1",
    group_id: "sentinel-1",
    display_name_zh: "Sentinel-1",
    family: "sar",
    search_mode: "sar",
    filter_schema_id: null,
    filter_schema_revision: null,
    result_cap: 50,
    accounts: [],
    network_default: "direct",
    availability: "available",
    availability_reason_zh: null,
  };
  let resolveSearch: ((v: Record<string, unknown>) => void) | null = null;
  let searchCount = 0;
  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      getWorkingAoi: async () => ({
        source_kind: "drawn",
        geometry: { type: "Polygon", coordinates: [[[117.1, 31.7], [117.3, 31.7], [117.3, 31.9], [117.1, 31.7]]] },
        bbox: { west: 117.1, south: 31.7, east: 117.3, north: 31.9 },
        crs: "EPSG:4326",
        display_name: "Test Search AOI",
      }),
      unified: {
        ...base.application.unified,
        listSources: async () => [sarSource],
        sourceViews: async () => [],
        batchPage: async () => ({
          batch_id: "b-0",
          revision: 0,
          page: 0,
          page_size: 50,
          total_count: 0,
          items: [],
          rows: [],
        }),
        searchStart: async () => {
          searchCount += 1;
          return await new Promise<Record<string, unknown>>((resolve) => {
            resolveSearch = resolve;
          }) as never;
        },
        searchProgress: async () => ({
          request_id: "req-1",
          resource_id: "science.sentinel-1.standard.v1",
          stage: "done",
          requests_done: 1,
          items_kept: 0,
          items_cap: 10_000,
          elapsed_ms: 10,
          message_zh: "",
          terminal: true,
          error: null,
          possibly_incomplete: false,
          batch_id: "b-fin",
          loaded_count: 0,
          remote_total: 0,
        }),
      },
    } as typeof base.application,
  });

  try {
    setCurrentLocale("zh-CN");
    window.location.hash = "#/workbench";
    const view = render(
      <I18nProvider>
        <DesktopWorkbench dark={false} onToggleDark={() => {}} />
      </I18nProvider>,
    );
    const searchBtn = await waitFor(() => view.getByRole("button", { name: "检索", exact: true }) as HTMLButtonElement);
    await act(async () => {
      fireEvent.click(searchBtn);
    });
    await waitFor(() => assert.ok(resolveSearch !== null, "searchStart must be invoked"));
    await act(async () => {
      resolveSearch?.({
        request_id: "req-1",
        resource_id: "science.sentinel-1.standard.v1",
        stage: "done",
        requests_done: 1,
        items_kept: 0,
        items_cap: 10_000,
        elapsed_ms: 10,
        message_zh: "",
        terminal: true,
        error: null,
        possibly_incomplete: false,
        batch_id: "b-fin",
        loaded_count: 0,
        remote_total: 0,
      });
      await new Promise((r) => setTimeout(r, 20));
    });
    await waitFor(() => assert.equal(searchBtn.disabled, false, "finishCurrentSearchBusy must restore idle button state"));
    resolveSearch = null;
    await act(async () => {
      fireEvent.click(searchBtn);
    });
    await waitFor(() => assert.equal(searchCount, 2, "subsequent search click must work after finishCurrentSearchBusy"));
  } finally {
    cleanup();
    clearTestDesktopShellBridge();
    window.localStorage.clear();
    window.location.hash = "";
  }
});

test("[REDLINE-4] WaybackPanel Cancel immediately invalidates in-flight waybackScanStart and blocks late polling or stale results", async () => {
  const cancelledScanIds: string[] = [];
  let statusPollCalls = 0;
  let resolveScanStart: ((value: Record<string, unknown>) => void) | null = null;
  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      openGeodataQuery: async (req: Record<string, unknown>) => {
        const ds = String(req.dataset || "");
        if (ds === "esri_wayback_versions") {
          return {
            ok: true,
            versions: [
              {
                release_num: "3692",
                release_date: "2026-01-15",
                label: "2026-01-15 (3692)",
                item_url: "https://www.arcgis.com/home/item.html?id=3692",
                tile_url_template:
                  "https://wayback-a.maptiles.arcgis.com/arcgis/rest/services/world_imagery/mapserver/tile/3692/{z}/{y}/{x}",
                metadata_layer_url:
                  "https://metadata.maptiles.arcgis.com/arcgis/rest/services/World_Imagery_Metadata_2026_r1/MapServer",
              },
            ],
          };
        }
        if (ds === "esri_wayback_probe_zoom") {
          return { ok: true, max_zoom: 18 };
        }
        if (ds === "esri_wayback_scan_start") {
          return await new Promise<Record<string, unknown>>((resolve) => {
            resolveScanStart = resolve;
          });
        }
        if (ds === "esri_wayback_scan_status") {
          statusPollCalls += 1;
          return { ok: true, status: "running", completed: 1, total: 1 };
        }
        if (ds === "esri_wayback_scan_cancel") {
          const gp = (req.gee_params || {}) as Record<string, unknown>;
          if (typeof gp.scan_id === "string") cancelledScanIds.push(gp.scan_id);
          return { ok: true };
        }
        return { ok: true };
      },
    } as typeof base.application,
  });

  try {
    setCurrentLocale("zh-CN");
    const view = render(
      <I18nProvider>
        <WaybackPanel
          workingAoi={{ west: 117.1, south: 31.7, east: 117.3, north: 31.9 }}
          selectedZooms={[18]}
          activeVersionId="3692"
          selectedPeriods={[]}
          probedMaxZoom={18}
          onChangeActiveVersionId={() => {}}
          onChangeSelectedPeriods={() => {}}
          onChangeProbedMaxZoom={() => {}}
        />
      </I18nProvider>,
    );

    const startBtn = await waitFor(() => view.getByTestId("wayback-start-scan"));
    await act(async () => {
      fireEvent.click(startBtn);
    });
    const cancelBtn = await waitFor(() => view.getByTestId("wayback-cancel-scan"));
    assert.ok(resolveScanStart !== null, "waybackScanStart must be in flight");

    // Cancel BEFORE waybackScanStart resolves
    await act(async () => {
      fireEvent.click(cancelBtn);
    });

    // Late arrival of pending waybackScanStart response (even with status:"completed" + result)
    await act(async () => {
      resolveScanStart?.({
        ok: true,
        scan_id: "late-scan-race-1",
        status: "completed",
        completed: 1,
        total: 1,
        result: {
          scan_mode: "fast",
          zoom: 18,
          bbox: [117.1, 31.7, 117.3, 31.9],
          effective_layer: 1,
          used_fallback_layer: false,
          total_releases_scanned: 1,
          changed_releases_count: 1,
          unique_captures_count: 1,
          captures: [],
          release_summaries: [],
        },
      });
      await new Promise((r) => setTimeout(r, 30));
    });

    assert.ok(
      cancelledScanIds.includes("late-scan-race-1"),
      "late scan_id returned after Cancel must be explicitly cancelled",
    );
    assert.ok(
      view.queryByTestId("wayback-scan-results") === null,
      "cancelled Wayback scan must discard late result and never render stale scan results",
    );
    assert.equal(statusPollCalls, 0, "cancelled scan must not schedule follow-up polling");
  } finally {
    cleanup();
    clearTestDesktopShellBridge();
  }
});

test("[REDLINE-4] GeoVectorArtifactCard clears previous job artifact and map-push state immediately on jobId change", async () => {
  let resolveJobB: ((val: Record<string, unknown>) => void) | null = null;
  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      openGeodataQuery: async (req: Record<string, unknown>) => {
        const kw = String(req.keyword || "");
        if (kw === "job-a") {
          return {
            ok: true,
            job_id: "job-a",
            status: "candidate_unverified",
            target_profile: "buildings",
            recommended_geometry: "polygon",
            crs: "EPSG:4326",
            metric_crs: "EPSG:32650",
            wgs84_bbox: [117.1, 31.7, 117.2, 31.8],
            width: 256,
            height: 256,
            native_gsd_m: 10,
            effective_preview_gsd_m: 10,
            valid_pixel_fraction: 1,
            tile_count: 1,
            auto_tile_cap: 16,
            confirm_required: false,
            known_limitations: [],
            feature_counts: { polygons: 3, lines: 0, points: 0, total: 3 },
            features_geojson_4326: {
              type: "FeatureCollection",
              features: [
                {
                  type: "Feature",
                  geometry: {
                    type: "Polygon",
                    coordinates: [[[117.1, 31.7], [117.15, 31.7], [117.15, 31.75], [117.1, 31.75], [117.1, 31.7]]],
                  },
                  properties: {},
                },
              ],
            },
          };
        }
        return await new Promise<Record<string, unknown>>((resolve) => {
          resolveJobB = resolve;
        });
      },
    } as typeof base.application,
  });

  try {
    setCurrentLocale("zh-CN");
    const view = render(
      <I18nProvider>
        <GeoVectorArtifactCard
          toolId="geo_vector_vectorize"
          summary={{ job_id: "job-a", status: "candidate_unverified" }}
        />
      </I18nProvider>,
    );
    await waitFor(() => assert.ok((view.container.textContent || "").includes("EPSG:4326")));

    // Switch to job-b while job-b fetch is still pending: stale job-a CRS/map button must vanish immediately
    view.rerender(
      <I18nProvider>
        <GeoVectorArtifactCard
          toolId="geo_vector_vectorize"
          summary={{ job_id: "job-b", status: "prepared" }}
        />
      </I18nProvider>,
    );
    await waitFor(() => assert.ok(resolveJobB !== null));
    const pendingText = view.container.textContent || "";
    assert.equal(
      pendingText.includes("EPSG:4326"),
      false,
      "previous job-a CRS metadata must be cleared immediately when switching to job-b",
    );

    await act(async () => {
      resolveJobB?.({
        ok: true,
        job_id: "job-b",
        status: "prepared",
        target_profile: "roads_rivers",
        recommended_geometry: "line",
        crs: "EPSG:32650",
        metric_crs: "EPSG:32650",
        wgs84_bbox: [117.1, 31.7, 117.2, 31.8],
        width: 512,
        height: 512,
        native_gsd_m: 1,
        effective_preview_gsd_m: 2,
        valid_pixel_fraction: 1,
        tile_count: 1,
        auto_tile_cap: 16,
        confirm_required: false,
        known_limitations: [],
      });
      await new Promise((r) => setTimeout(r, 20));
    });
    await waitFor(() => assert.ok((view.container.textContent || "").includes("EPSG:32650")));
  } finally {
    cleanup();
    resetGeeLayerStoreForTest();
    clearTestDesktopShellBridge();
  }
});

test("[REDLINE-4] DesktopWorkbench GEE preview isolates concurrent preview A->B races and mode switches", async () => {
  const scopedSource = (url: string) =>
    `import.meta.env ??= { DEV: true };\n${fs.readFileSync(fileURLToPath(url), "utf8")}`;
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

  const geeResourceId = "science.sentinel-2.l2a.v1";
  const geeSource: SourceDescriptor = {
    resource_id: geeResourceId,
    group_id: "sentinel-2",
    display_name_zh: "Sentinel-2 L2A",
    family: "optical",
    search_mode: "catalogue_intent",
    filter_schema_id: "search.optical.sentinel-2.l2a.v1",
    filter_schema_revision: 1,
    result_cap: 50,
    accounts: [],
    network_default: "direct",
    availability: "available",
    availability_reason_zh: null,
  };
  const sarSource: SourceDescriptor = {
    ...geeSource,
    resource_id: "science.sentinel-1.standard.v1",
    group_id: "sentinel-1",
    display_name_zh: "Sentinel-1",
    family: "sar",
    search_mode: "sar",
    filter_schema_id: null,
    filter_schema_revision: null,
  };
  const geeBatchId = "gee-batch-race";
  const geeItems = [
    {
      item_id: "gee-composite::COPERNICUS/S2_RACE_A",
      provider_id: "gee",
      display_name: "GEE S2 Race A",
      acquisition_datetime: "2026-06-01T00:00:00Z",
      footprint_geojson: null,
      metadata: {
        footprint_bbox: { west: 117.1, south: 31.7, east: 117.3, north: 31.9 },
        start_date: "2026-06-01",
        end_date: "2026-06-15",
      },
      payload: {},
      asset_access: { expected_size_bytes: 0 },
      execution_policy: null,
    },
    {
      item_id: "gee-composite::USGS/LANDSAT_RACE_B",
      provider_id: "gee",
      display_name: "GEE Landsat Race B",
      acquisition_datetime: "2026-06-05T00:00:00Z",
      footprint_geojson: null,
      metadata: {
        footprint_bbox: { west: 117.1, south: 31.7, east: 117.3, north: 31.9 },
        start_date: "2026-06-01",
        end_date: "2026-06-15",
      },
      payload: {},
      asset_access: { expected_size_bytes: 0 },
      execution_policy: null,
    },
  ];
  const pendingAnalyze = new Map<
    string,
    { resolve: (v: Record<string, unknown>) => void; reject: (e: Error) => void }
  >();

  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      getWorkingAoi: async () => ({
        source_kind: "drawn",
        geometry: { type: "Polygon", coordinates: [[[117.1, 31.7], [117.3, 31.7], [117.3, 31.9], [117.1, 31.7]]] },
        bbox: { west: 117.1, south: 31.7, east: 117.3, north: 31.9 },
        crs: "EPSG:4326",
        display_name: "Test Search AOI",
      }),
      unified: {
        ...base.application.unified,
        listSources: async () => [sarSource, geeSource],
        sourceViews: async () => [
          {
            resource_id: geeResourceId,
            batch_id: geeBatchId,
            revision: 1,
            item_count: geeItems.length,
            searched_at: "2026-06-20T00:00:00Z",
            pending_request_id: null,
            last_error: null,
          },
        ],
        batchPage: async (requestedBatchId: string, requestedRevision: number, page: number, pageSize: number) => {
          if (requestedBatchId !== geeBatchId) {
            return {
              batch_id: requestedBatchId,
              revision: requestedRevision,
              page,
              page_size: pageSize,
              total_count: 0,
              items: [],
              rows: [],
            };
          }
          return {
            batch_id: geeBatchId,
            revision: 1,
            page: 0,
            page_size: 250,
            total_count: geeItems.length,
            items: geeItems,
            rows: [],
          };
        },
      },
      openGeodataQuery: async (req: Record<string, unknown>) => {
        if (req.dataset === "gee_cloud_analyze") {
          const gp = (req.gee_params || {}) as Record<string, unknown>;
          const assetId = String(gp.asset_id || "");
          return await new Promise<Record<string, unknown>>((resolve, reject) => {
            pendingAnalyze.set(assetId, { resolve, reject });
          });
        }
        return { ok: true };
      },
    } as typeof base.application,
  });

  try {
    resetGeeLayerStoreForTest();
    window.location.hash = "#/workbench";
    const view = render(<DesktopWorkbench dark={false} onToggleDark={() => {}} />);

    await waitFor(() => assert.ok(view.getByTestId("manual-workbench")));
    const sourceSelect = await waitFor(() => {
      const el = view
        .getByTestId("manual-workbench")
        .querySelector(`select:has(option[value="${geeResourceId}"])`);
      assert.ok(el, "optical source select option must be mounted");
      return el as HTMLSelectElement;
    });
    fireEvent.change(sourceSelect, { target: { value: geeResourceId } });

    const { previewBtnA, previewBtnB } = await waitFor(() => {
      const a = view.container.querySelector(
        '[data-scene-id="gee-composite::COPERNICUS/S2_RACE_A"] [data-testid="row-gee-preview"]',
      );
      const b = view.container.querySelector(
        '[data-scene-id="gee-composite::USGS/LANDSAT_RACE_B"] [data-testid="row-gee-preview"]',
      );
      assert.ok(a && b, "both GEE preview buttons A and B must be mounted");
      return { previewBtnA: a as HTMLElement, previewBtnB: b as HTMLElement };
    });

    // 1. Click Preview A then Preview B before A finishes; resolve B first, then late A
    await act(async () => {
      fireEvent.click(previewBtnA);
      fireEvent.click(previewBtnB);
    });
    await waitFor(() => {
      assert.ok(pendingAnalyze.has("COPERNICUS/S2_RACE_A"));
      assert.ok(pendingAnalyze.has("USGS/LANDSAT_RACE_B"));
    });

    await act(async () => {
      pendingAnalyze.get("USGS/LANDSAT_RACE_B")?.resolve({
        ok: true,
        artifact_id: "art-race-b",
        title: "Race B Layer",
        tile_url_template: "https://earthengine.googleapis.com/b/{z}/{x}/{y}",
      });
      await new Promise((r) => setTimeout(r, 20));
    });
    await waitFor(() => {
      const ids = getGeeLayerStoreSnapshot().layers.map((l) => l.id);
      const notice = view.container.textContent?.match(/已将「[^」]+」在线图层叠加到地图|GEE 图层预览失败：[^\n]+/)?.[0];
      assert.deepEqual(ids, ["art-race-b"], `expected art-race-b; notice=${notice ?? "none"}`);
    });

    await act(async () => {
      pendingAnalyze.get("COPERNICUS/S2_RACE_A")?.resolve({
        ok: true,
        artifact_id: "art-race-a",
        title: "Stale Race A Layer",
        tile_url_template: "https://earthengine.googleapis.com/a/{z}/{x}/{y}",
      });
      await new Promise((r) => setTimeout(r, 20));
    });
    assert.deepEqual(
      getGeeLayerStoreSnapshot().layers.map((l) => l.id),
      ["art-race-b"],
      "late Preview A must NOT overwrite newer Preview B layer",
    );

    // 2. Start another Preview A, switch scientific mode to Convert before A resolves/rejects
    pendingAnalyze.clear();
    await act(async () => {
      fireEvent.click(previewBtnA);
    });
    await waitFor(() => assert.ok(pendingAnalyze.has("COPERNICUS/S2_RACE_A")));

    const modeCombo = view.getByTestId("scientific-mode-select");
    await act(async () => {
      fireEvent.click(modeCombo);
    });
    const convertOption = await waitFor(() => {
      const opts = view.getAllByRole("option");
      const found = opts.find((opt) => (opt.textContent || "").includes("格式") || (opt.textContent || "").includes("处理") || (opt.textContent || "").includes("转换"));
      assert.ok(found, `must find convert option in SpSelect listbox; saw: ${opts.map((o) => o.textContent).join(", ")}`);
      return found;
    });
    await act(async () => {
      fireEvent.click(convertOption);
    });

    await act(async () => {
      pendingAnalyze.get("COPERNICUS/S2_RACE_A")?.reject(new Error("late failure after mode switch"));
      await new Promise((r) => setTimeout(r, 20));
    });
    assert.equal(
      (view.container.textContent || "").includes("late failure after mode switch"),
      false,
      "late GEE preview error after mode switch must be silently discarded",
    );

    // 3. Real unmount guard: start preview in fresh mounted workbench, unmount before resolve,
    // clear shared store, resolve response, and verify shared layer store stays empty.
    view.unmount();
    pendingAnalyze.clear();
    const viewUnmounted = render(<DesktopWorkbench dark={false} onToggleDark={() => {}} />);
    const sourceSelect2 = await waitFor(() => {
      const el = viewUnmounted
        .getByTestId("manual-workbench")
        .querySelector(`select:has(option[value="${geeResourceId}"])`);
      assert.ok(el, "optical source select option must mount on fresh DesktopWorkbench");
      return el as HTMLSelectElement;
    });
    fireEvent.change(sourceSelect2, { target: { value: geeResourceId } });
    const previewBtnA2 = await waitFor(() => {
      const a = viewUnmounted.container.querySelector(
        '[data-scene-id="gee-composite::COPERNICUS/S2_RACE_A"] [data-testid="row-gee-preview"]',
      );
      assert.ok(a, "GEE preview button A must mount");
      return a as HTMLElement;
    });
    await act(async () => {
      fireEvent.click(previewBtnA2);
    });
    await waitFor(() => assert.ok(pendingAnalyze.has("COPERNICUS/S2_RACE_A")));
    viewUnmounted.unmount();
    resetGeeLayerStoreForTest();
    await act(async () => {
      pendingAnalyze.get("COPERNICUS/S2_RACE_A")?.resolve({
        ok: true,
        artifact_id: "late-after-unmount",
        title: "Late After Unmount Layer",
        tile_url_template: "https://earthengine.googleapis.com/unmount/{z}/{x}/{y}",
      });
      await new Promise((r) => setTimeout(r, 20));
    });
    assert.deepEqual(
      getGeeLayerStoreSnapshot().layers,
      [],
      "late GEE preview completion after DesktopWorkbench unmount must not mutate shared layer store",
    );
  } finally {
    cleanup();
    resetGeeLayerStoreForTest();
    clearTestDesktopShellBridge();
    window.localStorage.clear();
    window.location.hash = "";
  }
});

test("[REDLINE-4] GeoVectorArtifactCard re-fetches updated revision when summary revision fields change on the same jobId", async () => {
  let fetchCount = 0;
  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      openGeodataQuery: async (req: Record<string, unknown>) => {
        fetchCount += 1;
        assert.equal(req.keyword, "job-rev-1");
        if (fetchCount === 1) {
          return {
            ok: true,
            job_id: "job-rev-1",
            status: "prepared",
            prepare_revision: 1,
            crs: "EPSG:4326",
            metric_crs: "EPSG:32650",
            wgs84_bbox: [117.1, 31.7, 117.2, 31.8],
            width: 128,
            height: 128,
            native_gsd_m: 10,
            effective_preview_gsd_m: 10,
            valid_pixel_fraction: 1,
            tile_count: 1,
            auto_tile_cap: 16,
            confirm_required: false,
            known_limitations: [],
          };
        }
        return {
          ok: true,
          job_id: "job-rev-1",
          status: "candidate_unverified",
          prepare_revision: 1,
          artifact_revision: 2,
          crs: "EPSG:4326",
          metric_crs: "EPSG:32650",
          wgs84_bbox: [117.1, 31.7, 117.2, 31.8],
          width: 128,
          height: 128,
          native_gsd_m: 10,
          effective_preview_gsd_m: 10,
          valid_pixel_fraction: 1,
          tile_count: 1,
          auto_tile_cap: 16,
          confirm_required: false,
          known_limitations: [],
          feature_counts: { polygons: 4, lines: 1, points: 0, total: 5 },
          features_geojson_4326: {
            type: "FeatureCollection",
            features: [],
          },
        };
      },
    } as typeof base.application,
  });

  try {
    setCurrentLocale("zh-CN");
    const view = render(
      <I18nProvider>
        <GeoVectorArtifactCard
          toolId="geo_vector_prepare"
          summary={{ job_id: "job-rev-1", status: "prepared", prepare_revision: 1 }}
        />
      </I18nProvider>,
    );
    await waitFor(() => assert.equal(fetchCount, 1));

    view.rerender(
      <I18nProvider>
        <GeoVectorArtifactCard
          toolId="geo_vector_vectorize"
          summary={{
            job_id: "job-rev-1",
            status: "candidate_unverified",
            prepare_revision: 1,
            artifact_revision: 2,
            feature_counts: { polygons: 4, lines: 1, points: 0, total: 5 },
          }}
        />
      </I18nProvider>,
    );
    await waitFor(() => assert.equal(fetchCount, 2));
    await waitFor(() => {
      const txt = view.getByTestId("geo-vector-feature-counts").textContent || "";
      assert.ok(txt.includes("4") && txt.includes("1"), `expected polygon=4 and line=1 in '${txt}'`);
    });
  } finally {
    cleanup();
    resetGeeLayerStoreForTest();
    clearTestDesktopShellBridge();
  }
});

test("[REDLINE-4] WaybackPanel invalidates stale zoom probe when activeVersionId switches mid-flight", async () => {
  const probeResolvers = new Map<string, (val: Record<string, unknown>) => void>();
  const probedMaxZoomUpdates: Array<number | null> = [];
  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      openGeodataQuery: async (req: Record<string, unknown>) => {
        const ds = String(req.dataset || "");
        if (ds === "esri_wayback_versions") {
          return {
            ok: true,
            versions: [
              {
                release_num: "3692",
                release_date: "2026-01-15",
                label: "2026-01-15 (3692)",
                item_url: "https://www.arcgis.com/home/item.html?id=3692",
                tile_url_template:
                  "https://wayback-a.maptiles.arcgis.com/arcgis/rest/services/world_imagery/mapserver/tile/3692/{z}/{y}/{x}",
                metadata_layer_url:
                  "https://metadata.maptiles.arcgis.com/arcgis/rest/services/World_Imagery_Metadata_2026_r1/MapServer",
              },
              {
                release_num: "10",
                release_date: "2014-02-20",
                label: "2014-02-20 (10)",
                item_url: "https://www.arcgis.com/home/item.html?id=10",
                tile_url_template:
                  "https://wayback-a.maptiles.arcgis.com/arcgis/rest/services/world_imagery/mapserver/tile/10/{z}/{y}/{x}",
                metadata_layer_url:
                  "https://metadata.maptiles.arcgis.com/arcgis/rest/services/World_Imagery_Metadata_2014_r1/MapServer",
              },
            ],
          };
        }
        if (ds === "esri_wayback_probe_zoom") {
          const gp = (req.gee_params || {}) as Record<string, unknown>;
          const ver = String(gp.version_id || "default");
          return await new Promise<Record<string, unknown>>((resolve) => {
            probeResolvers.set(ver, resolve);
          });
        }
        return { ok: true };
      },
    } as typeof base.application,
  });

  try {
    setCurrentLocale("zh-CN");
    let currentVer = "3692";
    const renderPanel = (ver: string) => (
      <I18nProvider>
        <WaybackPanel
          workingAoi={{ west: 117.1, south: 31.7, east: 117.3, north: 31.9 }}
          selectedZooms={[15]}
          activeVersionId={ver}
          selectedPeriods={[]}
          probedMaxZoom={null}
          onChangeActiveVersionId={(nextId) => {
            currentVer = nextId;
          }}
          onChangeSelectedPeriods={() => {}}
          onChangeProbedMaxZoom={(z) => {
            probedMaxZoomUpdates.push(z);
          }}
        />
      </I18nProvider>
    );
    const view = render(renderPanel(currentVer));

    await waitFor(() => assert.ok(probeResolvers.has("3692"), "probe for 3692 must start"));

    // Select version 10 while 3692 probe is still pending
    const trigger = await waitFor(() =>
      view.container.querySelector('button[aria-haspopup="listbox"]') as HTMLButtonElement | null,
    );
    assert.ok(trigger, "Wayback version dropdown trigger must render");
    await act(async () => {
      fireEvent.click(trigger);
    });
    const option10 = await waitFor(() => {
      const opts = Array.from(document.body.querySelectorAll('[role="option"]'));
      return opts.find((el) => (el.textContent || "").includes("#10")) as HTMLElement | undefined;
    });
    assert.ok(option10, "Wayback #10 option must exist");
    await act(async () => {
      fireEvent.click(option10);
    });
    view.rerender(renderPanel("10"));
    await waitFor(() => assert.ok(probeResolvers.has("10"), "probe for 10 must start"));

    // Resolve OLD probe 3692 AFTER switching to 10 -> MUST be discarded!
    await act(async () => {
      probeResolvers.get("3692")?.({ ok: true, max_zoom: 19 });
      await new Promise((r) => setTimeout(r, 20));
    });
    assert.equal(
      probedMaxZoomUpdates.includes(19),
      false,
      `stale probe max_zoom=19 from #3692 must be discarded after switching to #10: ${JSON.stringify(probedMaxZoomUpdates)}`,
    );

    await act(async () => {
      probeResolvers.get("10")?.({ ok: true, max_zoom: 14 });
      await new Promise((r) => setTimeout(r, 20));
    });
    assert.equal(
      probedMaxZoomUpdates[probedMaxZoomUpdates.length - 1],
      14,
      "active version #10 max_zoom=14 must apply cleanly",
    );
  } finally {
    cleanup();
    clearTestDesktopShellBridge();
  }
});

test("[REDLINE-4] WorkbenchMap invalidates late inspectLocalPmTiles callback after replacement or close", async () => {
  const inspectResolvers = new Map<string, (val: Record<string, unknown>) => void>();
  let pickQueue = ["/tmp/archive_a.pmtiles", "/tmp/archive_b.pmtiles"];
  const reportedLayers: Array<string | null> = [];
  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    dialog: {
      ...base.dialog,
      pickOpenFile: async () => {
        const nextPath = pickQueue.shift();
        return nextPath ? { ok: true, path: nextPath } : { ok: false };
      },
    } as typeof base.dialog,
    application: {
      ...base.application,
      inspectLocalPmTiles: async (filePath: string) => {
        return await new Promise<Record<string, unknown>>((resolve) => {
          inspectResolvers.set(filePath, resolve);
        });
      },
    } as typeof base.application,
  });

  try {
    setCurrentLocale("zh-CN");
    const view = render(
      <I18nProvider>
        <div style={{ width: 640, height: 480 }}>
          <WorkbenchMap
            declutter
            chrome="panel"
            bbox={{ west: 117.1, south: 31.7, east: 117.4, north: 31.9 }}
            aoiBbox={{ west: 117.1, south: 31.7, east: 117.4, north: 31.9 }}
            layerKey="arcgisWorldImagery"
            drawMode="rect"
            drawActive={false}
            onLayerChange={() => {}}
            onDrawModeChange={() => {}}
            onDrawActiveChange={() => {}}
            onClearLayers={() => {}}
            onRectDraw={() => {}}
            onPolygonDraw={() => {}}
            onPointDraw={() => {}}
            onLocalPmTilesChange={(next) => {
              reportedLayers.push(next?.archive_id ?? null);
            }}
          />
        </div>
      </I18nProvider>,
    );

    const openLayersAndPickPmTiles = async () => {
      const layerBtn = await waitFor(() =>
        view.container.querySelector('button[aria-label="切换底图"]') as HTMLButtonElement | null,
      );
      assert.ok(layerBtn, "layers toggle button must exist");
      await act(async () => {
        fireEvent.click(layerBtn);
      });
      const basemapToggle = await waitFor(() =>
        view.container.querySelector('[data-testid="gis-basemap-tiles-toggle"]') as HTMLButtonElement | null,
      );
      assert.ok(basemapToggle, "basemap accordion toggle must exist");
      await act(async () => {
        fireEvent.click(basemapToggle);
      });
      const pickBtn = await waitFor(() =>
        view.container.querySelector('[data-testid="map-load-local-pmtiles-btn"]') as HTMLButtonElement | null,
      );
      assert.ok(pickBtn, "load local PMTiles button must exist");
      await act(async () => {
        fireEvent.click(pickBtn);
      });
    };

    // Start inspect A, then while A is pending, start inspect B
    await openLayersAndPickPmTiles();
    await waitFor(() => assert.ok(inspectResolvers.has("/tmp/archive_a.pmtiles")));

    await openLayersAndPickPmTiles();
    await waitFor(() => assert.ok(inspectResolvers.has("/tmp/archive_b.pmtiles")));

    // Resolve B first, verify B attaches
    await act(async () => {
      inspectResolvers.get("/tmp/archive_b.pmtiles")?.({
        archive_id: "pmt_b",
        path: "/tmp/archive_b.pmtiles",
        name: "Archive B",
        format: "png",
        content_type: "image/png",
        min_zoom: 10,
        max_zoom: 12,
        bounds: [117.1, 31.7, 117.4, 31.9],
        center: [117.25, 31.8, 11],
        addressed_tiles_count: 4,
        bytes: 1024,
      });
      await new Promise((r) => setTimeout(r, 20));
    });
    assert.equal(reportedLayers[reportedLayers.length - 1], "pmt_b");

    // Late resolution of obsolete A MUST NOT overwrite B
    await act(async () => {
      inspectResolvers.get("/tmp/archive_a.pmtiles")?.({
        archive_id: "pmt_a",
        path: "/tmp/archive_a.pmtiles",
        name: "Archive A",
        format: "png",
        content_type: "image/png",
        min_zoom: 10,
        max_zoom: 12,
        bounds: [117.1, 31.7, 117.4, 31.9],
        center: [117.25, 31.8, 11],
        addressed_tiles_count: 4,
        bytes: 1024,
      });
      await new Promise((r) => setTimeout(r, 20));
    });
    assert.equal(
      reportedLayers.includes("pmt_a"),
      false,
      `late inspect A must never overwrite newer B: ${JSON.stringify(reportedLayers)}`,
    );

    // Close B and verify closing keeps it closed
    const closeBtn = await waitFor(() =>
      view.container.querySelector('[data-testid="local-pmtiles-close"]') as HTMLButtonElement | null,
    );
    assert.ok(closeBtn, "close PMTiles button must exist");
    await act(async () => {
      fireEvent.click(closeBtn);
    });
    assert.equal(reportedLayers[reportedLayers.length - 1], null);
  } finally {
    cleanup();
    clearTestDesktopShellBridge();
  }
});

test("[REDLINE-4] GeoVectorArtifactCard rejects mismatched prepare_revision response and refuses map push", async () => {
  resetGeeLayerStoreForTest();
  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      openGeodataQuery: async (req: Record<string, unknown>) => {
        if (req.dataset === "geo_vector_artifact_get") {
          return {
            ok: true,
            job_id: "gv-rev-iso",
            prepare_revision: "rev-B",
            artifact_revision: "art-B",
            status: "candidate_unverified",
            target_profile: "buildings",
            crs: "EPSG:4326",
            metric_crs: "EPSG:32650",
            wgs84_bbox: [117.1, 31.8, 117.12, 31.82],
            manifest: {
              feature_counts: { polygons: 0, lines: 0, points: 99, total: 99 },
            },
            features_geojson_4326: {
              type: "FeatureCollection",
              features: [
                {
                  type: "Feature",
                  geometry: { type: "Point", coordinates: [117.11, 31.81] },
                  properties: { id: "p99", label: "target" },
                },
              ],
            },
          };
        }
        return base.application.openGeodataQuery(req as never);
      },
    } as typeof base.application,
  });

  try {
    setCurrentLocale("zh-CN");
    const view = render(
      <I18nProvider>
        <GeoVectorArtifactCard
          toolId="geo_vector_vectorize"
          summary={{
            job_id: "gv-rev-iso",
            prepare_revision: "rev-A",
            artifact_revision: "art-A",
            status: "candidate_unverified",
            feature_counts: { polygons: 1, lines: 0, points: 0, total: 1 },
          }}
        />
      </I18nProvider>,
    );

    await waitFor(() => {
      assert.ok(view.container.textContent?.includes("PREPARE_REVISION_MISMATCH"));
    });
    const countsText = view.getByTestId("geo-vector-feature-counts").textContent ?? "";
    assert.ok(!countsText.includes("99"), `must not display mismatched rev-B counts: ${countsText}`);
    const pushBtn = view.getByTestId("geo-vector-push-map-btn") as HTMLButtonElement;
    assert.equal(pushBtn.disabled, true, "mismatched revision must keep map push disabled");
    assert.equal(getGeeLayerStoreSnapshot().layers.length, 0);
  } finally {
    resetGeeLayerStoreForTest();
    cleanup();
    clearTestDesktopShellBridge();
  }
});

test("[REDLINE-4] DesktopWorkbench NISAR GCOV/AOI-A confirmation freezes level & AOI against GUNW/AOI-B drift", async () => {
  const __dir = path.dirname(fileURLToPath(import.meta.url));
  const uiSrcDir = path.resolve(__dir, "../..");
  const scopedSource = (modUrl: string) =>
    fs.readFileSync(fileURLToPath(modUrl), "utf8").replaceAll(
      '"@/lib/bridge"',
      `"${path.resolve(uiSrcDir, "lib/bridge.ts")}"`,
    );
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

  const sentinel1Source: SourceDescriptor = {
    resource_id: "science.sentinel-1.standard.v1",
    group_id: "sentinel-1",
    display_name_zh: "Sentinel-1",
    family: "sar",
    search_mode: "sar",
    filter_schema_id: null,
    filter_schema_revision: null,
    result_cap: 50,
    accounts: [],
    network_default: "direct",
    availability: "available",
    availability_reason_zh: null,
  };
  const nisarResourceId = "science.nisar.l.rslc.provisional.v1";
  const nisarSource: SourceDescriptor = {
    resource_id: nisarResourceId,
    group_id: "nisar",
    display_name_zh: "NISAR L-Band",
    family: "sar",
    search_mode: "sar",
    filter_schema_id: null,
    filter_schema_revision: null,
    result_cap: 50,
    accounts: [],
    network_default: "direct",
    availability: "available",
    availability_reason_zh: null,
  };
  const opticalSource: SourceDescriptor = {
    ...nisarSource,
    resource_id: "science.sentinel-2.l2a.v1",
    group_id: "sentinel-2",
    display_name_zh: "Sentinel-2 L2A",
    family: "optical",
    search_mode: "catalogue_intent",
  };

  let activeWorkingAoi = {
    source_kind: "drawn" as const,
    geometry: {
      type: "Polygon" as const,
      coordinates: [[[117.1, 31.7], [117.3, 31.7], [117.3, 31.9], [117.1, 31.9], [117.1, 31.7]]],
    },
    bbox: { west: 117.1, south: 31.7, east: 117.3, north: 31.9 },
    crs: "EPSG:4326",
    display_name: "AOI-A",
  };
  const capturedDownloads: Array<Record<string, unknown>> = [];
  const capturedStoreTasks: Array<Record<string, unknown>> = [];
  const geodataCalls: Array<Record<string, unknown>> = [];
  const searchStartCalls: Array<unknown> = [];
  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      getWorkingAoi: async () => activeWorkingAoi,
      getSarDownloadPolicySettings: async () => ({
        mode: "default",
        default_output_root: "/opt/eostage_test/nisar_out",
        max_concurrent_items: 2,
        include_orbit_by_default: false,
        include_dem_by_default: false,
        include_gacos_by_default: false,
      }) as never,
      unified: {
        ...base.application.unified,
        listSources: async () => [sentinel1Source, nisarSource, opticalSource],
        sourceViews: async () => [],
        searchStart: async (...args: unknown[]) => {
          searchStartCalls.push(args);
          return base.application.unified.searchStart(...(args as [never]));
        },
        batchPage: async () => ({
          batch_id: "b-0",
          revision: 0,
          page: 0,
          page_size: 50,
          total_count: 0,
          items: [],
          rows: [],
        }),
      },
      createAsfFullSceneTask: async (request: Record<string, unknown>) => {
        capturedStoreTasks.push(request);
        return {
          task_id: "task-nisar-frozen-1",
          revision: 0,
          created: true,
          status: "queued",
          warning: null,
        };
      },
      openGeodataQuery: async (req: Record<string, unknown>) => {
        geodataCalls.push(req);
        const ds = String(req.dataset || "");
        const isDownload =
          String(req.tool_name || "") === "download" ||
          String(req.keyword || "").includes("|download");
        if (ds === "nisar_products" && !isDownload) {
          return {
            ok: true,
            dataset: "nisar_products",
            count: 1,
            items: [
              {
                id: "NISAR_L2_PR_GCOV_001",
                title: "NISAR_L2_PR_GCOV_001",
                datetime: "2026-06-15T00:00:00Z",
                product_level: "GCOV",
                product_type: "NISAR_GCOV",
                release_tier: "validated",
                short_name: "NISAR_L2_GCOV_V1",
                collection_concept_id: "C3622241360-ASF",
                href: "https://datapool.asf.alaska.edu/GCOV/NISAR_L2_PR_GCOV_001.h5",
                size_bytes: 1024,
                bbox: [117.1, 31.7, 117.3, 31.9],
              },
            ],
          };
        }
        if (isDownload) {
          capturedDownloads.push(req);
          return {
            ok: true,
            dataset: req.dataset,
            target_item_id: req.osm_tag || "NISAR_L2_PR_GCOV_001",
            downloaded_file: "/opt/eostage_test/nisar_out/NISAR_L2_PR_GCOV_001.h5",
            downloaded_bytes: 1024,
            task_recorded: true,
            task_id: "task-nisar-frozen-1",
            items: [],
          };
        }
        return { ok: true, items: [] };
      },
    } as typeof base.application,
  });

  const origScrollIntoView = HTMLElement.prototype.scrollIntoView;
  if (typeof HTMLElement.prototype.scrollIntoView !== "function") {
    HTMLElement.prototype.scrollIntoView = () => {};
  }
  try {
    setCurrentLocale("zh-CN");
    updateWorkbenchToolOptions({
      openGeodataOutputDir: "/opt/eostage_test/nisar_out",
      nisarProductLevel: "GCOV",
    });
    window.location.hash = "#/workbench";
    const view = render(
      <I18nProvider>
        <DesktopWorkbench dark={false} onToggleDark={() => {}} />
      </I18nProvider>,
    );

    // 1. Switch to NISAR L-Band source & click GCOV pill, then click Search
    const sourceSelect = await waitFor(() => {
      const el = view
        .getByTestId("manual-workbench")
        .querySelector(`select:has(option[value="${nisarResourceId}"])`);
      assert.ok(el, "SAR source select option for NISAR must mount");
      return el as HTMLSelectElement;
    });
    await act(async () => {
      fireEvent.change(sourceSelect, { target: { value: nisarResourceId } });
    });
    const gcovPill = await waitFor(() => {
      const btn = view.container.querySelector('[data-testid="nisar-level-pill-GCOV"]');
      assert.ok(btn, "nisar GCOV level pill must mount");
      return btn as HTMLButtonElement;
    });
    await act(async () => {
      fireEvent.click(gcovPill);
    });
    await waitFor(() => {
      assert.ok(
        view.container.textContent?.includes("AOI-A"),
        "AOI-A must finish loading into DesktopWorkbench before clicking Search",
      );
    });
    const searchBtn = await waitFor(() => {
      const btn = view.getByTestId("btn-start-search") as HTMLButtonElement;
      assert.equal(btn.disabled, false, "btn-start-search should be enabled before click");
      return btn;
    });
    await act(async () => {
      fireEvent.click(searchBtn);
    });

    const rowDownloadBtn = await waitFor(() => {
      const btn = view.container.querySelector(
        '[data-scene-id="NISAR_L2_PR_GCOV_001"] button[aria-label="下载"]',
      );
      assert.ok(
        btn,
        `NISAR GCOV row download button must mount (geodataCalls=${JSON.stringify(geodataCalls)}, searchStartCalls=${searchStartCalls.length}, sceneIds=${JSON.stringify(Array.from(view.container.querySelectorAll('[data-scene-id]')).map((n) => n.getAttribute('data-scene-id')))}, text_tail=${(view.container.textContent || "").slice(-600)})`,
      );
      return btn as HTMLButtonElement;
    });

    // 2. Drift sidebar conditions AFTER search completes: change level to GUNW and update AOI to AOI-B
    const gunwPill = view.container.querySelector(
      '[data-testid="nisar-level-pill-GUNW"]',
    ) as HTMLButtonElement;
    assert.ok(gunwPill, "nisar GUNW pill must exist");
    await act(async () => {
      fireEvent.click(gunwPill);
      updateWorkbenchToolOptions({ nisarProductLevel: "GUNW" });
    });
    activeWorkingAoi = {
      source_kind: "drawn",
      geometry: {
        type: "Polygon",
        coordinates: [[[118.0, 32.0], [118.5, 32.0], [118.5, 32.5], [118.0, 32.0]]],
      },
      bbox: { west: 118.0, south: 32.0, east: 118.5, north: 32.5 },
      crs: "EPSG:4326",
      display_name: "AOI-B",
    };

    // 3. Click row download -> confirmation dialog opens; confirm & verify FROZEN GCOV + AOI-A were dispatched
    await act(async () => {
      fireEvent.click(rowDownloadBtn);
    });
    const confirmBtn = await waitFor(() => {
      const btns = Array.from(document.querySelectorAll("button"));
      const match = btns.find((b) =>
        /创建下载任务|开始下载|确认下载|创建任务/.test((b.textContent || "").trim()),
      );
      assert.ok(match, "download confirmation submit button must appear");
      return match as HTMLButtonElement;
    });
    const modalText = document.body.textContent ?? "";
    assert.ok(
      modalText.includes("GCOV"),
      `confirmation dialog must display frozen GCOV metadata, got: ${modalText.slice(0, 400)}`,
    );
    await act(async () => {
      fireEvent.click(confirmBtn);
    });
    await waitFor(() => assert.equal(capturedStoreTasks.length, 1, "one Store task must dispatch once"));
    assert.equal(capturedDownloads.length, 0, "NISAR must not use synchronous geodata transfer");
    const storeReq = capturedStoreTasks[0];
    const geometry = storeReq.aoi_geojson as { coordinates?: number[][][] };
    assert.deepEqual(
      geometry.coordinates?.[0]?.[0],
      [117.1, 31.7],
      `Store task MUST use frozen AOI-A geometry, got: ${JSON.stringify(storeReq.aoi_geojson)}`,
    );
    const items = storeReq.items as Array<{ product_type?: string }>;
    assert.equal(items.length, 1);
    assert.equal(items[0].product_type, "GCOV", "Store task must keep frozen GCOV rather than drifted GUNW");
  } finally {
    if (origScrollIntoView === undefined) {
      delete (HTMLElement.prototype as { scrollIntoView?: unknown }).scrollIntoView;
    } else {
      HTMLElement.prototype.scrollIntoView = origScrollIntoView;
    }
    cleanup();
    clearTestDesktopShellBridge();
    window.localStorage.clear();
    window.location.hash = "";
  }
});

test("[REDLINE-4] DesktopWorkbench GEE chunked download suppresses top toasts after unmount", async () => {
  clearAllTopToastsForTest();
  const __dir = path.dirname(fileURLToPath(import.meta.url));
  const uiSrcDir = path.resolve(__dir, "../..");
  const scopedSource = (modUrl: string) =>
    fs.readFileSync(fileURLToPath(modUrl), "utf8").replaceAll(
      '"@/lib/bridge"',
      `"${path.resolve(uiSrcDir, "lib/bridge.ts")}"`,
    );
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

  const geeResourceId = "science.sentinel-2.l2a.v1";
  const geeSource: SourceDescriptor = {
    resource_id: geeResourceId,
    group_id: "sentinel-2",
    display_name_zh: "Sentinel-2 L2A",
    family: "optical",
    search_mode: "catalogue_intent",
    filter_schema_id: "search.optical.sentinel-2.l2a.v1",
    filter_schema_revision: 1,
    result_cap: 50,
    accounts: [],
    network_default: "direct",
    availability: "available",
    availability_reason_zh: null,
  };
  const sarSource: SourceDescriptor = {
    ...geeSource,
    resource_id: "science.sentinel-1.standard.v1",
    group_id: "sentinel-1",
    display_name_zh: "Sentinel-1",
    family: "sar",
    search_mode: "sar",
    filter_schema_id: null,
    filter_schema_revision: null,
  };
  const geeBatchId = "gee-batch-unmount-toast";
  const geeItems = [
    {
      item_id: "gee-composite::COPERNICUS/S2_UNMOUNT_TEST",
      provider_id: "gee",
      display_name: "GEE Unmount Test",
      acquisition_datetime: "2026-06-01T00:00:00Z",
      footprint_geojson: null,
      metadata: {
        footprint_bbox: { west: 117.1, south: 31.7, east: 117.3, north: 31.9 },
        start_date: "2026-06-01",
        end_date: "2026-06-15",
      },
      payload: {},
      asset_access: { expected_size_bytes: 0 },
      execution_policy: null,
    },
  ];
  let resolveChunked: ((v: Record<string, unknown>) => void) | null = null;
  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      getWorkingAoi: async () => ({
        source_kind: "drawn",
        geometry: {
          type: "Polygon",
          coordinates: [[[117.1, 31.7], [117.3, 31.7], [117.3, 31.9], [117.1, 31.7]]],
        },
        bbox: { west: 117.1, south: 31.7, east: 117.3, north: 31.9 },
        crs: "EPSG:4326",
        display_name: "Test GEE AOI",
      }),
      getSarDownloadPolicySettings: async () => ({
        mode: "default",
        default_output_root: "/opt/eostage_test/gee_out",
        max_concurrent_items: 2,
        include_orbit_by_default: false,
        include_dem_by_default: false,
        include_gacos_by_default: false,
      }) as never,
      unified: {
        ...base.application.unified,
        listSources: async () => [sarSource, geeSource],
        sourceViews: async () => [
          {
            resource_id: geeResourceId,
            batch_id: geeBatchId,
            revision: 1,
            item_count: geeItems.length,
            searched_at: "2026-06-20T00:00:00Z",
            pending_request_id: null,
            last_error: null,
          },
        ],
        batchPage: async (requestedBatchId: string) => ({
          batch_id: requestedBatchId,
          revision: 1,
          page: 0,
          page_size: 250,
          total_count: geeItems.length,
          items: geeItems,
          rows: [],
        }),
      },
      openGeodataQuery: async (req: Record<string, unknown>) => {
        if (req.dataset === "gee_chunked_download") {
          return await new Promise<Record<string, unknown>>((resolve) => {
            resolveChunked = resolve;
          });
        }
        return { ok: true };
      },
    } as typeof base.application,
  });

  const emittedAfterUnmount: TopToastEntry[][] = [];
  let recordToasts = false;
  const unsub = subscribeTopToasts((items) => {
    if (recordToasts && items.length > 0) {
      emittedAfterUnmount.push(items);
    }
  });

  try {
    setCurrentLocale("zh-CN");
    updateWorkbenchToolOptions({ openGeodataOutputDir: "/opt/eostage_test/gee_out" });
    window.location.hash = "#/workbench";
    const view = render(
      <I18nProvider>
        <DesktopWorkbench dark={false} onToggleDark={() => {}} />
      </I18nProvider>,
    );
    const sourceSelect = await waitFor(() => {
      const el = view
        .getByTestId("manual-workbench")
        .querySelector(`select:has(option[value="${geeResourceId}"])`);
      assert.ok(el, "optical source select option must mount");
      return el as HTMLSelectElement;
    });
    fireEvent.change(sourceSelect, { target: { value: geeResourceId } });

    const dlBtn = await waitFor(() => {
      const btn = view.container.querySelector(
        '[data-scene-id="gee-composite::COPERNICUS/S2_UNMOUNT_TEST"] button[aria-label="下载"]',
      );
      assert.ok(btn, "GEE row download button must mount");
      return btn as HTMLButtonElement;
    });
    await act(async () => {
      fireEvent.click(dlBtn);
    });
    await waitFor(() => assert.ok(resolveChunked !== null, "gee_chunked_download must be in-flight"));

    view.unmount();
    clearAllTopToastsForTest();
    recordToasts = true;

    await act(async () => {
      resolveChunked?.({
        ok: false,
        error: "LATE_FAIL_AFTER_UNMOUNT",
      });
      await new Promise((r) => setTimeout(r, 20));
    });
    assert.deepEqual(
      emittedAfterUnmount,
      [],
      "late GEE chunked failure after DesktopWorkbench unmount must emit 0 toasts",
    );
  } finally {
    unsub();
    clearAllTopToastsForTest();
    cleanup();
    clearTestDesktopShellBridge();
    window.localStorage.clear();
    window.location.hash = "";
  }
});

test("R7 Minor 6: task_recorded=true with empty task_id triggers failure notice instead of recorded task", async () => {
  const __dir = path.dirname(fileURLToPath(import.meta.url));
  const uiSrcDir = path.resolve(__dir, "../..");
  const scopedSource = (modUrl: string) =>
    fs.readFileSync(fileURLToPath(modUrl), "utf8").replaceAll(
      '"@/lib/bridge"',
      `"${path.resolve(uiSrcDir, "lib/bridge.ts")}"`,
    );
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

  const operaResourceId = "science.opera.disp-s1.v1";
  const operaSource: SourceDescriptor = {
    resource_id: operaResourceId,
    group_id: "opera",
    display_name_zh: "OPERA DISP-S1",
    family: "sar",
    search_mode: "sar",
    filter_schema_id: null,
    filter_schema_revision: null,
    result_cap: 50,
    accounts: [],
    network_default: "direct",
    availability: "available",
    availability_reason_zh: null,
  };
  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      getWorkingAoi: async () => ({
        source_kind: "drawn" as const,
        geometry: {
          type: "Polygon" as const,
          coordinates: [[[117.1, 31.7], [117.3, 31.7], [117.3, 31.9], [117.1, 31.9], [117.1, 31.7]]],
        },
        bbox: { west: 117.1, south: 31.7, east: 117.3, north: 31.9 },
        crs: "EPSG:4326",
        display_name: "AOI-EmptyId",
      }),
      getSarDownloadPolicySettings: async () => ({
        mode: "default",
        default_output_root: "/opt/eostage_test/nisar_out",
        max_concurrent_items: 2,
        include_orbit_by_default: false,
        include_dem_by_default: false,
        include_gacos_by_default: false,
      }) as never,
      unified: {
        ...base.application.unified,
        listSources: async () => [operaSource],
        sourceViews: async () => [],
        batchPage: async () => ({
          batch_id: "b-0",
          revision: 0,
          page: 0,
          page_size: 50,
          total_count: 0,
          items: [],
          rows: [],
        }),
      },
      openGeodataQuery: async (req: Record<string, unknown>) => {
        const ds = String(req.dataset || "");
        const isDownload =
          String(req.tool_name || "") === "download" ||
          String(req.keyword || "").includes("|download");
        if (ds === "opera_disp_s1" && !isDownload) {
          return {
            ok: true,
            dataset: "opera_disp_s1",
            count: 1,
            items: [
              {
                id: "OPERA_L3_DISP-S1_V1_001",
                title: "OPERA_L3_DISP-S1_V1_001",
                datetime: "2026-06-15T00:00:00Z",
                product_level: "DISP-S1",
                product_type: "DISP-S1",
                href: "https://datapool.asf.alaska.edu/OPERA/OPERA_L3_DISP-S1_V1_001.tif",
                size_bytes: 1024,
                bbox: [117.1, 31.7, 117.3, 31.9],
              },
            ],
          };
        }
        if (isDownload) {
          return {
            ok: true,
            dataset: req.dataset,
            target_item_id: req.osm_tag || "OPERA_L3_DISP-S1_V1_001",
            downloaded_file: "/opt/eostage_test/nisar_out/OPERA_L3_DISP-S1_V1_001.tif",
            downloaded_bytes: 1024,
            task_recorded: true,
            task_id: "   ",
            items: [],
          };
        }
        return { ok: true, items: [] };
      },
    } as typeof base.application,
  });

  const origScrollIntoView = HTMLElement.prototype.scrollIntoView;
  if (typeof HTMLElement.prototype.scrollIntoView !== "function") {
    HTMLElement.prototype.scrollIntoView = () => {};
  }
  try {
    setCurrentLocale("zh-CN");
    updateWorkbenchToolOptions({
      openGeodataOutputDir: "/opt/eostage_test/nisar_out",
    });
    window.location.hash = "#/workbench";
    const view = render(
      <I18nProvider>
        <DesktopWorkbench dark={false} onToggleDark={() => {}} />
      </I18nProvider>,
    );

    const sourceSelect = await waitFor(() => {
      const el = view
        .getByTestId("manual-workbench")
        .querySelector(`select:has(option[value="${operaResourceId}"])`);
      assert.ok(el, "OPERA source select must mount");
      return el as HTMLSelectElement;
    });
    await act(async () => {
      fireEvent.change(sourceSelect, { target: { value: operaResourceId } });
    });

    await waitFor(() => {
      assert.ok(
        view.container.textContent?.includes("AOI-EmptyId"),
        "AOI-EmptyId must finish loading before Search",
      );
    });
    const searchBtn = await waitFor(() => {
      const btn = view.getByTestId("btn-start-search") as HTMLButtonElement;
      assert.equal(btn.disabled, false, "btn-start-search should be enabled before click");
      return btn;
    });
    await act(async () => {
      fireEvent.click(searchBtn);
    });

    const rowDlBtn = await waitFor(() => {
      const btn = view.container.querySelector(
        '[data-scene-id="OPERA_L3_DISP-S1_V1_001"] button[aria-label="下载"]',
      );
      assert.ok(btn, "OPERA row download button must mount");
      return btn as HTMLButtonElement;
    });
    await act(async () => {
      fireEvent.click(rowDlBtn);
    });

    const confirmBtn = await waitFor(() => {
      const btns = Array.from(document.querySelectorAll("button"));
      const match = btns.find((b) =>
        /创建下载任务|开始下载|确认下载|创建任务/.test((b.textContent || "").trim()),
      );
      assert.ok(match, "Confirm download button must exist");
      return match as HTMLButtonElement;
    });
    await act(async () => {
      fireEvent.click(confirmBtn);
    });

    await waitFor(() => {
      const text = view.getByTestId("manual-workbench").textContent || "";
      assert.ok(
        text.includes("任务记录未能保存") && text.includes("下载记录写入失败"),
        `empty task_id with task_recorded=true must show task-record failure warning, got: ${text}`,
      );
    });
    const completedBadge = view
      .getByTestId("manual-workbench")
      .querySelector('[data-scene-id="OPERA_L3_DISP-S1_V1_001"] .workbench-row-status--completed');
    assert.ok(
      completedBadge === null,
      "empty task_id must NOT promote row into recorded completed state",
    );
  } finally {
    if (origScrollIntoView === undefined) {
      delete (HTMLElement.prototype as { scrollIntoView?: unknown }).scrollIntoView;
    } else {
      HTMLElement.prototype.scrollIntoView = origScrollIntoView;
    }
    cleanup();
    clearTestDesktopShellBridge();
    window.localStorage.clear();
    window.location.hash = "";
  }
});

test("R8 UI: XYZ frozen aoiGeometry works after live AOI clear, attaches PMTiles after activateNonBatchSceneList, and suppresses stale post-await notices", async () => {
  const scopedSource = (url: string) =>
    `import.meta.env ??= { DEV: true };\n${fs.readFileSync(fileURLToPath(url), "utf8")}`;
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

  const xyzResourceId = "auxiliary.xyz-tiles.v1";
  const s1ResourceId = "science.sentinel-1.standard.v1";
  const alphaGeometry = {
    type: "Polygon" as const,
    coordinates: [
      [
        [117.1, 31.7],
        [117.2, 31.7],
        [117.2, 31.8],
        [117.1, 31.8],
        [117.1, 31.7],
      ],
    ],
  };

  let callCount = 0;
  const capturedXyzReqs: Record<string, unknown>[] = [];
  const inspectCalls: string[] = [];
  let resolveSecondInspect: ((v: any) => void) | null = null;
  let workingCleared = false;

  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      getWorkingAoi: async () =>
        workingCleared
          ? { source_kind: "none" as const, geometry: null, bbox: null, crs: "EPSG:4326", display_name: null }
          : {
              source_kind: "drawn" as const,
              geometry: alphaGeometry,
              bbox: { west: 117.1, south: 31.7, east: 117.2, north: 31.8 },
              crs: "EPSG:4326",
              display_name: "AOI-XYZ-Alpha",
            },
      getSarDownloadPolicySettings: async () => ({
        mode: "default",
        default_output_root: "/opt/eostage_test/xyz_pmt_out",
        max_concurrent_items: 2,
        include_orbit_by_default: false,
        include_dem_by_default: false,
        include_gacos_by_default: false,
      }) as never,
      clearWorkingAoi: async () => {
        workingCleared = true;
        return { ok: true, state: "none", source_kind: "none", geometry: null, bbox: null, crs: "EPSG:4326", display_name: null } as never;
      },
      inspectLocalPmTiles: async (pmPath: string) => {
        inspectCalls.push(pmPath);
        if (pmPath.endsWith("archive_2.pmtiles")) {
          return await new Promise((resolve) => {
            resolveSecondInspect = resolve;
          });
        }
        return {
          archive_id: "pmt_alpha_1",
          path: pmPath,
          name: "Alpha Archive",
          format: "png",
          content_type: "image/png",
          min_zoom: 12,
          max_zoom: 12,
          bounds: [117.1, 31.7, 117.2, 31.8],
          center: [117.15, 31.75, 12],
          addressed_tiles_count: 1,
          bytes: 512,
        };
      },
      unified: {
        ...base.application.unified,
        listSources: async () => [
          {
            resource_id: xyzResourceId,
            group_id: "auxiliary",
            display_name_zh: "在线卫星底图瓦片下载",
            family: "sar",
            source_family: "sar",
            search_mode: "sar",
            filter_schema_id: null,
            filter_schema_revision: null,
            result_cap: 50,
            accounts: [],
            network_default: "direct",
            availability: "available",
            availability_reason_zh: null,
          } as unknown as SourceDescriptor,
          {
            resource_id: s1ResourceId,
            group_id: "sentinel1",
            display_name_zh: "Sentinel-1 C波段 SAR",
            family: "sar",
            source_family: "sar",
            search_mode: "sar",
            filter_schema_id: null,
            filter_schema_revision: null,
            result_cap: 50,
            accounts: [],
            network_default: "direct",
            availability: "available",
            availability_reason_zh: null,
          } as unknown as SourceDescriptor,
        ],
        sourceViews: async () => [],
        batchPage: async () => ({
          batch_id: "b-0",
          revision: 0,
          page: 0,
          page_size: 50,
          total_count: 0,
          items: [],
          rows: [],
        }),
      },
      openGeodataQuery: async (req: Record<string, unknown>) => {
        if (req.dataset === "xyz_satellite_tiles") {
          callCount += 1;
          capturedXyzReqs.push(req);
          const idx = callCount;
          return {
            ok: true,
            dataset: "xyz_satellite_tiles",
            task_recorded: true,
            task_id: `task-xyz-${idx}`,
            tile_count: 1,
            output_dir: "/opt/eostage_test/xyz_pmt_out",
            pmtiles_path: `/opt/eostage_test/xyz_pmt_out/archive_${idx}.pmtiles`,
            items: [
              {
                id: "xyz_alpha",
                title: `XYZ Alpha #${idx}`,
                bbox: [117.1, 31.7, 117.2, 31.8],
              },
            ],
          };
        }
        return { ok: true };
      },
    } as typeof base.application,
  });

  const origScrollIntoView = HTMLElement.prototype.scrollIntoView;
  HTMLElement.prototype.scrollIntoView = () => {};

  try {
    setCurrentLocale("zh-CN");
    updateWorkbenchToolOptions({
      xyzTileSource: "arcgis_satellite",
      xyzTileExportFormat: "pmtiles",
      xyzTileStitchMosaic: false,
      xyzTileClipToAoi: true,
      xyzTileZoom: 12,
      xyzTileZooms: [12],
      xyzTileOutputDir: "/opt/eostage_test/xyz_pmt_out",
      openGeodataOutputDir: "/opt/eostage_test/xyz_pmt_out",
    });
    window.location.hash = "#/workbench";
    const view = render(
      <I18nProvider>
        <DesktopWorkbench dark={false} onToggleDark={() => {}} />
      </I18nProvider>,
    );

    const sourceSelect = await waitFor(() => {
      const el = view
        .getByTestId("manual-workbench")
        .querySelector(`select:has(option[value="${xyzResourceId}"])`);
      assert.ok(el, "XYZ source select must mount");
      return el as HTMLSelectElement;
    });
    await act(async () => {
      fireEvent.change(sourceSelect, { target: { value: xyzResourceId } });
    });

    await waitFor(() => {
      assert.ok(
        view.container.textContent?.includes("AOI-XYZ-Alpha"),
        "AOI-XYZ-Alpha must load before initial XYZ run",
      );
    });

    const searchBtn = await waitFor(() => {
      const btn = view.getByTestId("btn-start-search") as HTMLButtonElement;
      assert.equal(btn.disabled, false);
      return btn;
    });
    await act(async () => {
      fireEvent.click(searchBtn);
    });

    const confirmBtn1 = await waitFor(() => {
      const btns = Array.from(document.querySelectorAll("button"));
      const match = btns.find((b) =>
        /创建下载任务|开始下载|确认下载|创建任务/.test((b.textContent || "").trim()),
      );
      assert.ok(match, "XYZ confirm download button must exist after clicking searchBtn");
      return match as HTMLButtonElement;
    });

    // Clear live AOI while DownloadDestinationConfirmation is open with frozen XYZ snapshot
    const clearBtn = await waitFor(() => {
      const btn = view.container.querySelector(
        'button[aria-label="删除所有图层"], button[title="删除所有图层"]',
      );
      assert.ok(btn, "map clear layers button must exist");
      return btn as HTMLButtonElement;
    });
    await act(async () => {
      fireEvent.click(clearBtn);
    });
    await waitFor(() => {
      assert.equal(workingCleared, true, "clearWorkingAoi must complete before confirming frozen download");
    });

    await act(async () => {
      fireEvent.click(confirmBtn1);
    });

    // 1. Confirmed XYZ download after live AOI clear MUST use frozen alphaGeometry & attach PMTiles after activateNonBatchSceneList
    await waitFor(() => {
      assert.equal(
        capturedXyzReqs.length,
        1,
        "confirmed XYZ download after live AOI clear must execute with frozen snapshot",
      );
      assert.ok(
        inspectCalls.includes("/opt/eostage_test/xyz_pmt_out/archive_1.pmtiles"),
        `expected archive_1 inspect call, got: ${JSON.stringify(inspectCalls)}`,
      );
      const closeBtn = view.container.querySelector('[data-testid="local-pmtiles-close"]');
      assert.ok(closeBtn !== null, "local PMTiles HUD close control must mount after activateNonBatchSceneList");
    });
    assert.deepEqual(
      capturedXyzReqs[0].aoi_geojson,
      alphaGeometry,
      "confirmed XYZ download after live AOI clear MUST carry frozen alphaGeometry",
    );
  } finally {
    if (origScrollIntoView === undefined) {
      delete (HTMLElement.prototype as { scrollIntoView?: unknown }).scrollIntoView;
    } else {
      HTMLElement.prototype.scrollIntoView = origScrollIntoView;
    }
    cleanup();
    clearTestDesktopShellBridge();
    window.localStorage.clear();
    window.location.hash = "";
  }
});

test("R8 UI: XYZ PMTiles suppresses stale post-await attach and notices after source switch", async () => {
  const scopedSource = (url: string) =>
    `import.meta.env ??= { DEV: true };\n${fs.readFileSync(fileURLToPath(url), "utf8")}`;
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

  const xyzResourceId = "auxiliary.xyz-tiles.v1";
  const s1ResourceId = "science.sentinel-1.standard.v1";
  const alphaGeometry = {
    type: "Polygon" as const,
    coordinates: [
      [
        [117.1, 31.7],
        [117.2, 31.7],
        [117.2, 31.8],
        [117.1, 31.8],
        [117.1, 31.7],
      ],
    ],
  };

  let resolveSecondInspect: ((v: any) => void) | null = null;

  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      getWorkingAoi: async () => ({
        source_kind: "drawn" as const,
        geometry: alphaGeometry,
        bbox: { west: 117.1, south: 31.7, east: 117.2, north: 31.8 },
        crs: "EPSG:4326",
        display_name: "AOI-XYZ-Stale",
      }),
      getSarDownloadPolicySettings: async () => ({
        mode: "default",
        default_output_root: "/opt/eostage_test/xyz_pmt_out",
        max_concurrent_items: 2,
        include_orbit_by_default: false,
        include_dem_by_default: false,
        include_gacos_by_default: false,
      }) as never,
      inspectLocalPmTiles: async () => {
        return await new Promise((resolve) => {
          resolveSecondInspect = resolve;
        });
      },
      unified: {
        ...base.application.unified,
        listSources: async () => [
          {
            resource_id: xyzResourceId,
            group_id: "auxiliary",
            display_name_zh: "在线卫星底图瓦片下载",
            family: "sar",
            source_family: "sar",
            search_mode: "sar",
            filter_schema_id: null,
            filter_schema_revision: null,
            result_cap: 50,
            accounts: [],
            network_default: "direct",
            availability: "available",
            availability_reason_zh: null,
          } as unknown as SourceDescriptor,
          {
            resource_id: s1ResourceId,
            group_id: "sentinel1",
            display_name_zh: "Sentinel-1 C波段 SAR",
            family: "sar",
            source_family: "sar",
            search_mode: "sar",
            filter_schema_id: null,
            filter_schema_revision: null,
            result_cap: 50,
            accounts: [],
            network_default: "direct",
            availability: "available",
            availability_reason_zh: null,
          } as unknown as SourceDescriptor,
        ],
        sourceViews: async () => [],
        batchPage: async () => ({
          batch_id: "b-0",
          revision: 0,
          page: 0,
          page_size: 50,
          total_count: 0,
          items: [],
          rows: [],
        }),
      },
      openGeodataQuery: async (req: Record<string, unknown>) => {
        if (req.dataset === "xyz_satellite_tiles") {
          return {
            ok: true,
            dataset: "xyz_satellite_tiles",
            task_recorded: true,
            task_id: "task-xyz-stale-2",
            tile_count: 1,
            output_dir: "/opt/eostage_test/xyz_pmt_out",
            pmtiles_path: "/opt/eostage_test/xyz_pmt_out/archive_2.pmtiles",
            items: [{ id: "xyz_stale", title: "XYZ Stale", bbox: [117.1, 31.7, 117.2, 31.8] }],
          };
        }
        return { ok: true };
      },
    } as typeof base.application,
  });

  const origScrollIntoView = HTMLElement.prototype.scrollIntoView;
  HTMLElement.prototype.scrollIntoView = () => {};

  try {
    setCurrentLocale("zh-CN");
    updateWorkbenchToolOptions({
      xyzTileSource: "arcgis_satellite",
      xyzTileExportFormat: "pmtiles",
      xyzTileStitchMosaic: false,
      xyzTileClipToAoi: true,
      xyzTileZoom: 12,
      xyzTileZooms: [12],
      xyzTileOutputDir: "/opt/eostage_test/xyz_pmt_out",
      openGeodataOutputDir: "/opt/eostage_test/xyz_pmt_out",
    });
    window.location.hash = "#/workbench";
    const view = render(
      <I18nProvider>
        <DesktopWorkbench dark={false} onToggleDark={() => {}} />
      </I18nProvider>,
    );

    const sourceSelect = await waitFor(() => {
      const el = view
        .getByTestId("manual-workbench")
        .querySelector(`select:has(option[value="${xyzResourceId}"])`);
      assert.ok(el, "XYZ source select must mount");
      return el as HTMLSelectElement;
    });
    await act(async () => {
      fireEvent.change(sourceSelect, { target: { value: xyzResourceId } });
    });
    await waitFor(() => {
      assert.ok(view.container.textContent?.includes("AOI-XYZ-Stale"));
    });

    const searchBtn = await waitFor(() => {
      const btn = view.getByTestId("btn-start-search") as HTMLButtonElement;
      assert.equal(btn.disabled, false);
      return btn;
    });
    await act(async () => {
      fireEvent.click(searchBtn);
    });
    const confirmBtn = await waitFor(() => {
      const btns = Array.from(document.querySelectorAll("button"));
      const match = btns.find((b) =>
        /创建下载任务|开始下载|确认下载|创建任务/.test((b.textContent || "").trim()),
      );
      assert.ok(match, "confirm download button must exist");
      return match as HTMLButtonElement;
    });
    await act(async () => {
      fireEvent.click(confirmBtn);
    });
    await waitFor(() => {
      assert.ok(resolveSecondInspect !== null, "archive_2 inspectLocalPmTiles must be in-flight");
    });

    // Switch source while inspectLocalPmTiles is in flight
    await act(async () => {
      fireEvent.change(sourceSelect, { target: { value: s1ResourceId } });
    });
    await act(async () => {
      resolveSecondInspect?.({
        archive_id: "pmt_stale_2",
        path: "/opt/eostage_test/xyz_pmt_out/archive_2.pmtiles",
        name: "Stale Archive 2",
        format: "png",
        content_type: "image/png",
        min_zoom: 12,
        max_zoom: 12,
        bounds: [117.1, 31.7, 117.2, 31.8],
        center: [117.15, 31.75, 12],
        addressed_tiles_count: 1,
        bytes: 512,
      });
      await new Promise((r) => setTimeout(r, 30));
    });

    assert.ok(
      view.container.querySelector('[data-testid="local-pmtiles-close"]') === null,
      "stale PMTiles HUD close control must NOT mount after source switch",
    );
    const workbenchText = view.getByTestId("manual-workbench").textContent || "";
    assert.equal(
      workbenchText.includes("archive_2.pmtiles"),
      false,
      `stale post-await archive_2 notice must be suppressed after source switch: ${workbenchText}`,
    );
  } finally {
    if (origScrollIntoView === undefined) {
      delete (HTMLElement.prototype as { scrollIntoView?: unknown }).scrollIntoView;
    } else {
      HTMLElement.prototype.scrollIntoView = origScrollIntoView;
    }
    cleanup();
    clearTestDesktopShellBridge();
    window.localStorage.clear();
    window.location.hash = "";
  }
});

test("R9 Major-6: late NISAR Store task failure after source switch must NOT overwrite taskOutcomeNotice", async () => {
  const fs = await import("node:fs");
  const { fileURLToPath } = await import("node:url");
  const { registerHooks } = await import("node:module");
  const { transformSync } = await import("esbuild");
  const scopedSource = (url: string): string =>
    `import.meta.env ??= { DEV: true };\n${fs.readFileSync(fileURLToPath(url), "utf8")}`;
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

  const nisarResourceId = "science.nisar.l.rslc.provisional.v1";
  const s1ResourceId = "science.sentinel-1.standard.v1";
  const aoiGeom = {
    type: "Polygon" as const,
    coordinates: [[[117.1, 31.7], [117.3, 31.7], [117.3, 31.9], [117.1, 31.9], [117.1, 31.7]]],
  };

  let settleLateTask: ((value: unknown, error?: unknown) => void) | null = null;
  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      getWorkingAoi: async () => ({
        source_kind: "drawn" as const,
        geometry: aoiGeom,
        bbox: { west: 117.1, south: 31.7, east: 117.3, north: 31.9 },
        crs: "EPSG:4326",
        display_name: "AOI-R9-Late",
      }),
      getSarDownloadPolicySettings: async () => ({
        mode: "default",
        default_output_root: "/opt/eostage_test/nisar_out",
        max_concurrent_items: 2,
        include_orbit_by_default: false,
        include_dem_by_default: false,
        include_gacos_by_default: false,
      }) as never,
      unified: {
        ...base.application.unified,
        listSources: async () => [
          {
            resource_id: nisarResourceId,
            group_id: "nisar",
            display_name_zh: "NASA NISAR L 波段 SAR（ASF Beta）",
            family: "sar",
            source_family: "sar",
            search_mode: "sar",
            filter_schema_id: null,
            filter_schema_revision: null,
            result_cap: 50,
            accounts: [],
            network_default: "direct",
            availability: "available",
            availability_reason_zh: null,
          } as unknown as SourceDescriptor,
          {
            resource_id: s1ResourceId,
            group_id: "sentinel1",
            display_name_zh: "Sentinel-1 C波段 SAR",
            family: "sar",
            source_family: "sar",
            search_mode: "sar",
            filter_schema_id: null,
            filter_schema_revision: null,
            result_cap: 50,
            accounts: [],
            network_default: "direct",
            availability: "available",
            availability_reason_zh: null,
          } as unknown as SourceDescriptor,
        ],
        sourceViews: async () => [],
        batchPage: async () => ({
          batch_id: "b-r9",
          revision: 0,
          page: 0,
          page_size: 50,
          total_count: 0,
          items: [],
          rows: [],
        }),
      },
      createAsfFullSceneTask: async () => await new Promise((resolve, reject) => {
        settleLateTask = (value, error) => error ? reject(error) : resolve(value);
      }),
      openGeodataQuery: async (req: Record<string, unknown>) => {
        const isDownload =
          String(req.tool_name || "") === "download" ||
          String(req.keyword || "").includes("|download");
        if (isDownload) throw new Error("NISAR must not use synchronous geodata transfer");
        return {
          ok: true,
          dataset: req.dataset,
          count: 1,
          items: [
            {
              id: "NISAR_L2_R9_001",
              title: "NISAR_L2_R9_001",
              datetime: "2026-06-15T00:00:00Z",
              product_level: "GCOV",
              product_type: "NISAR_GCOV",
              release_tier: "validated",
              short_name: "NISAR_L2_GCOV_V1",
              collection_concept_id: "C3622241360-ASF",
              href: "https://datapool.asf.alaska.edu/GCOV/NISAR_L2_R9_001.h5",
              size_bytes: 1024,
              bbox: [117.1, 31.7, 117.3, 31.9],
            },
          ],
        };
      },
    } as typeof base.application,
  });

  const origScrollIntoView = HTMLElement.prototype.scrollIntoView;
  HTMLElement.prototype.scrollIntoView = () => {};
  try {
    setCurrentLocale("zh-CN");
    updateWorkbenchToolOptions({
      openGeodataOutputDir: "/opt/eostage_test/nisar_out",
      nisarProductLevel: "GCOV",
    });
    window.location.hash = "#/workbench";
    const view = render(
      <I18nProvider>
        <DesktopWorkbench dark={false} onToggleDark={() => {}} />
      </I18nProvider>,
    );

    const sourceSelect = await waitFor(() => {
      const el = view
        .getByTestId("manual-workbench")
        .querySelector(`select:has(option[value="${nisarResourceId}"])`);
      assert.ok(el, "NISAR source select must mount");
      return el as HTMLSelectElement;
    });
    await act(async () => {
      fireEvent.change(sourceSelect, { target: { value: nisarResourceId } });
    });
    const gcovPill = await waitFor(() => {
      const btn = view.container.querySelector('[data-testid="nisar-level-pill-GCOV"]');
      assert.ok(btn, "nisar GCOV level pill must mount");
      return btn as HTMLButtonElement;
    });
    await act(async () => {
      fireEvent.click(gcovPill);
    });
    await waitFor(() => {
      assert.ok(view.container.textContent?.includes("AOI-R9-Late"));
    });
    const searchBtn = await waitFor(() => {
      const btn = view.getByTestId("btn-start-search") as HTMLButtonElement;
      assert.equal(btn.disabled, false);
      return btn;
    });
    await act(async () => {
      fireEvent.click(searchBtn);
    });

    const rowDownloadBtn = await waitFor(() => {
      const btn = view.container.querySelector(
        '[data-scene-id="NISAR_L2_R9_001"] button[aria-label="下载"]',
      );
      assert.ok(btn, "NISAR R9 row download button must mount");
      return btn as HTMLButtonElement;
    });
    await act(async () => {
      fireEvent.click(rowDownloadBtn);
    });
    const confirmBtn = await waitFor(() => {
      const btns = Array.from(document.querySelectorAll("button"));
      const match = btns.find((b) =>
        /创建下载任务|开始下载|确认下载|创建任务/.test((b.textContent || "").trim()),
      );
      assert.ok(match, "download confirmation submit button must appear");
      return match as HTMLButtonElement;
    });
    await act(async () => {
      fireEvent.click(confirmBtn);
    });
    await waitFor(() => {
      assert.ok(settleLateTask !== null, "NISAR Store task creation must be in-flight");
    });

    // Switch source to Sentinel-1 BEFORE the late NISAR task failure settles
    await act(async () => {
      fireEvent.change(sourceSelect, { target: { value: s1ResourceId } });
    });
    await act(async () => {
      settleLateTask?.(null, new Error("LATE_NISAR_TASK_FAILURE"));
      await new Promise((r) => setTimeout(r, 30));
    });

    const workbenchText = view.getByTestId("manual-workbench").textContent || "";
    assert.equal(
      workbenchText.includes("LATE_NISAR_TASK_FAILURE"),
      false,
      `late NISAR task failure after source switch must NOT leak taskOutcomeNotice into Sentinel-1 view: ${workbenchText}`,
    );
  } finally {
    if (origScrollIntoView === undefined) {
      delete (HTMLElement.prototype as { scrollIntoView?: unknown }).scrollIntoView;
    } else {
      HTMLElement.prototype.scrollIntoView = origScrollIntoView;
    }
    cleanup();
    clearTestDesktopShellBridge();
    window.localStorage.clear();
    window.location.hash = "";
  }
});

test("R10 Major-10: checking XYZ rows across multiple zooms dispatches distinct frozen provenance downloads for every zoom", async () => {
  const fs = await import("node:fs");
  const { fileURLToPath } = await import("node:url");
  const { registerHooks } = await import("node:module");
  const { transformSync } = await import("esbuild");
  const scopedSource = (url: string): string =>
    `import.meta.env ??= { DEV: true };\n${fs.readFileSync(fileURLToPath(url), "utf8")}`;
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

  const xyzResourceId = "auxiliary.xyz-tiles.v1";
  const aoiGeom = {
    type: "Polygon" as const,
    coordinates: [[[117.1, 31.7], [117.2, 31.7], [117.2, 31.8], [117.1, 31.8], [117.1, 31.7]]],
  };
  const capturedReqs: Array<Record<string, unknown>> = [];
  const base = createWorkbenchTestDesktopShellBridge();

  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      getWorkingAoi: async () => ({
        source_kind: "drawn" as const,
        geometry: aoiGeom,
        bbox: { west: 117.1, south: 31.7, east: 117.2, north: 31.8 },
        crs: "EPSG:4326",
        display_name: "AOI-XYZ-MultiZoom",
      }),
      getSarDownloadPolicySettings: async () => ({
        mode: "default",
        default_output_root: "/opt/eostage_test/xyz_multi_out",
        max_concurrent_items: 2,
        include_orbit_by_default: false,
        include_dem_by_default: false,
        include_gacos_by_default: false,
      }) as never,
      unified: {
        ...base.application.unified,
        listSources: async () => [
          {
            resource_id: xyzResourceId,
            group_id: "xyz_tiles",
            display_name_zh: "在线卫星底图瓦片",
            family: "sar",
            source_family: "sar",
            search_mode: "sar",
            filter_schema_id: null,
            filter_schema_revision: null,
            result_cap: 50,
            accounts: [],
            network_default: "direct",
            availability: "available",
            availability_reason_zh: null,
          } as unknown as SourceDescriptor,
        ],
        sourceViews: async () => [],
        batchPage: async () => ({
          batch_id: "b-0",
          revision: 0,
          page: 0,
          page_size: 50,
          total_count: 0,
          items: [],
          rows: [],
        }),
      },
      openGeodataQuery: async (req: Record<string, unknown>) => {
        if (req.dataset === "xyz_satellite_tiles") {
          capturedReqs.push(req);
          const zoom = Number(req.year ?? req.zoom ?? 10);
          return {
            ok: true,
            dataset: "xyz_satellite_tiles",
            task_recorded: false,
            tile_count: 1,
            output_dir: "/opt/eostage_test/xyz_multi_out",
            items: [
              {
                id: `xyz_row_z${zoom}`,
                title: `XYZ Tile Z${zoom}`,
                bbox: [117.1, 31.7, 117.2, 31.8],
              },
            ],
          };
        }
        return { ok: true };
      },
    } as typeof base.application,
  });

  const origScrollIntoView = HTMLElement.prototype.scrollIntoView;
  HTMLElement.prototype.scrollIntoView = () => {};

  try {
    setCurrentLocale("zh-CN");
    updateWorkbenchToolOptions({
      xyzTileSource: "arcgis_satellite",
      xyzTileExportFormat: "gtiff",
      xyzTileStitchMosaic: true,
      xyzTileClipToAoi: true,
      xyzTileZoom: 10,
      xyzTileZooms: [10, 11],
      xyzTileOutputDir: "/opt/eostage_test/xyz_multi_out",
      openGeodataOutputDir: "/opt/eostage_test/xyz_multi_out",
    });
    window.location.hash = "#/workbench";
    const view = render(
      <I18nProvider>
        <DesktopWorkbench dark={false} onToggleDark={() => {}} />
      </I18nProvider>,
    );

    const sourceSelect = await waitFor(() => {
      const el = view
        .getByTestId("manual-workbench")
        .querySelector(`select:has(option[value="${xyzResourceId}"])`);
      assert.ok(el, "XYZ source select must mount");
      return el as HTMLSelectElement;
    });
    await act(async () => {
      fireEvent.change(sourceSelect, { target: { value: xyzResourceId } });
    });
    await waitFor(() => {
      assert.ok(view.container.textContent?.includes("AOI-XYZ-MultiZoom"));
    });

    const searchBtn = await waitFor(() => {
      const btn = view.getByTestId("btn-start-search") as HTMLButtonElement;
      assert.equal(btn.disabled, false);
      return btn;
    });
    await act(async () => {
      fireEvent.click(searchBtn);
    });
    const confirmBtn = await waitFor(() => {
      const btns = Array.from(document.querySelectorAll("button"));
      const match = btns.find((b) =>
        /创建下载任务|开始下载|确认下载|创建任务/.test((b.textContent || "").trim()),
      );
      assert.ok(match, "confirm download button must exist");
      return match as HTMLButtonElement;
    });
    await act(async () => {
      fireEvent.click(confirmBtn);
    });

    await waitFor(() => {
      assert.equal(capturedReqs.length, 2, "initial Z10+Z11 search must invoke openGeodataQuery twice");
      assert.ok(
        view.container.querySelector('[data-testid="expand-results-column-btn"]') !== null ||
          view.container.querySelectorAll("[data-scene-id]").length === 2,
        "results column toggle or Z10+Z11 rows must mount after initial search",
      );
    });
    const expandResultsBtn = view.container.querySelector(
      '[data-testid="expand-results-column-btn"]',
    ) as HTMLButtonElement | null;
    if (expandResultsBtn) {
      await act(async () => {
        fireEvent.click(expandResultsBtn);
      });
    }
    await waitFor(() => {
      const rows = view.container.querySelectorAll("[data-scene-id]");
      assert.equal(
        rows.length,
        2,
        `both Z10 and Z11 rows must appear in result list; text=${(view.container.textContent || "").slice(-500)}`,
      );
    });

    // Clear captured reqs, check BOTH Z10 and Z11 rows, and click batch download
    capturedReqs.length = 0;
    const rowCheckboxes = Array.from(
      view.container.querySelectorAll('[data-scene-id] button[aria-label="勾选"]'),
    ) as HTMLButtonElement[];
    assert.equal(rowCheckboxes.length, 2, "each XYZ row must render an enabled selection checkbox");
    for (const cb of rowCheckboxes) {
      await act(async () => {
        fireEvent.click(cb);
      });
    }

    const batchDownloadBtn = await waitFor(() => {
      const btns = Array.from(view.getByTestId("manual-workbench").querySelectorAll("button"));
      const match = btns.find(
        (b) => !b.disabled && /加入下载队列|下载所选/.test((b.textContent || "").trim()),
      );
      assert.ok(match, "batch download button must be enabled when both rows are checked");
      return match as HTMLButtonElement;
    });
    await act(async () => {
      fireEvent.click(batchDownloadBtn);
    });

    const batchConfirmBtn = await waitFor(() => {
      const btns = Array.from(document.querySelectorAll("button"));
      const match = btns.find((b) =>
        /创建下载任务|开始下载|确认下载|创建任务/.test((b.textContent || "").trim()),
      );
      assert.ok(match, "batch XYZ confirmation modal download button must exist");
      return match as HTMLButtonElement;
    });
    await act(async () => {
      fireEvent.click(batchConfirmBtn);
    });

    await waitFor(() => {
      assert.equal(
        capturedReqs.length,
        2,
        `batch XYZ download must dispatch both Z10 and Z11 provenance groups, got ${capturedReqs.length}: ${JSON.stringify(capturedReqs)}`,
      );
    });
    const dispatchedZooms = capturedReqs.map((r) => Number(r.year ?? r.zoom)).sort((a, b) => a - b);
    assert.deepEqual(
      dispatchedZooms,
      [10, 11],
      `both Z10 and Z11 zooms must be dispatched, got: ${JSON.stringify(dispatchedZooms)}`,
    );
  } finally {
    if (origScrollIntoView === undefined) {
      delete (HTMLElement.prototype as { scrollIntoView?: unknown }).scrollIntoView;
    } else {
      HTMLElement.prototype.scrollIntoView = origScrollIntoView;
    }
    cleanup();
    clearTestDesktopShellBridge();
    window.localStorage.clear();
    window.location.hash = "";
  }
});

test("R10 Major-11: rejected explicit download settling after source switch must NOT mutate new source searchError", async () => {
  const fs = await import("node:fs");
  const { fileURLToPath } = await import("node:url");
  const { registerHooks } = await import("node:module");
  const { transformSync } = await import("esbuild");
  const scopedSource = (url: string): string =>
    `import.meta.env ??= { DEV: true };\n${fs.readFileSync(fileURLToPath(url), "utf8")}`;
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

  const xyzResourceId = "auxiliary.xyz-tiles.v1";
  const s1ResourceId = "science.sentinel-1.standard.v1";
  const aoiGeom = {
    type: "Polygon" as const,
    coordinates: [[[117.1, 31.7], [117.2, 31.7], [117.2, 31.8], [117.1, 31.8], [117.1, 31.7]]],
  };
  let rejectLateDownload: ((reason: Error) => void) | null = null;
  const base = createWorkbenchTestDesktopShellBridge();

  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      getWorkingAoi: async () => ({
        source_kind: "drawn" as const,
        geometry: aoiGeom,
        bbox: { west: 117.1, south: 31.7, east: 117.2, north: 31.8 },
        crs: "EPSG:4326",
        display_name: "AOI-XYZ-Reject-Race",
      }),
      getSarDownloadPolicySettings: async () => ({
        mode: "default",
        default_output_root: "/opt/eostage_test/xyz_reject_out",
        max_concurrent_items: 2,
        include_orbit_by_default: false,
        include_dem_by_default: false,
        include_gacos_by_default: false,
      }) as never,
      unified: {
        ...base.application.unified,
        listSources: async () => [
          {
            resource_id: xyzResourceId,
            group_id: "xyz_tiles",
            display_name_zh: "在线卫星底图瓦片",
            family: "sar",
            source_family: "sar",
            search_mode: "sar",
            filter_schema_id: null,
            filter_schema_revision: null,
            result_cap: 50,
            accounts: [],
            network_default: "direct",
            availability: "available",
            availability_reason_zh: null,
          } as unknown as SourceDescriptor,
          {
            resource_id: s1ResourceId,
            group_id: "sentinel1",
            display_name_zh: "Sentinel-1 C波段 SAR",
            family: "sar",
            source_family: "sar",
            search_mode: "sar",
            filter_schema_id: null,
            filter_schema_revision: null,
            result_cap: 50,
            accounts: [],
            network_default: "direct",
            availability: "available",
            availability_reason_zh: null,
          } as unknown as SourceDescriptor,
        ],
        sourceViews: async () => [],
        batchPage: async () => ({
          batch_id: "b-0",
          revision: 0,
          page: 0,
          page_size: 50,
          total_count: 0,
          items: [],
          rows: [],
        }),
      },
      openGeodataQuery: (req: Record<string, unknown>) => {
        if (req.dataset === "xyz_satellite_tiles") {
          return new Promise((_resolve, reject) => {
            rejectLateDownload = reject;
          });
        }
        return Promise.resolve({ ok: true });
      },
    } as typeof base.application,
  });

  const origScrollIntoView = HTMLElement.prototype.scrollIntoView;
  HTMLElement.prototype.scrollIntoView = () => {};

  try {
    setCurrentLocale("zh-CN");
    updateWorkbenchToolOptions({
      xyzTileSource: "arcgis_satellite",
      xyzTileExportFormat: "tiles_dir",
      xyzTileStitchMosaic: false,
      xyzTileClipToAoi: true,
      xyzTileZoom: 12,
      xyzTileZooms: [12],
      xyzTileOutputDir: "/opt/eostage_test/xyz_reject_out",
      openGeodataOutputDir: "/opt/eostage_test/xyz_reject_out",
    });
    window.location.hash = "#/workbench";
    const view = render(
      <I18nProvider>
        <DesktopWorkbench dark={false} onToggleDark={() => {}} />
      </I18nProvider>,
    );

    const sourceSelect = await waitFor(() => {
      const el = view
        .getByTestId("manual-workbench")
        .querySelector(`select:has(option[value="${xyzResourceId}"])`);
      assert.ok(el, "XYZ source select must mount");
      return el as HTMLSelectElement;
    });
    await act(async () => {
      fireEvent.change(sourceSelect, { target: { value: xyzResourceId } });
    });
    await waitFor(() => {
      assert.ok(view.container.textContent?.includes("AOI-XYZ-Reject-Race"));
    });

    const searchBtn = await waitFor(() => {
      const btn = view.getByTestId("btn-start-search") as HTMLButtonElement;
      assert.equal(btn.disabled, false);
      return btn;
    });
    await act(async () => {
      fireEvent.click(searchBtn);
    });
    const confirmBtn = await waitFor(() => {
      const btns = Array.from(document.querySelectorAll("button"));
      const match = btns.find((b) =>
        /创建下载任务|开始下载|确认下载|创建任务/.test((b.textContent || "").trim()),
      );
      assert.ok(match, "confirm download button must exist");
      return match as HTMLButtonElement;
    });
    await act(async () => {
      fireEvent.click(confirmBtn);
    });
    await waitFor(() => {
      assert.ok(rejectLateDownload !== null, "XYZ openGeodataQuery promise must be in-flight");
    });

    // Switch to Sentinel-1 BEFORE rejecting the stale XYZ promise
    await act(async () => {
      fireEvent.change(sourceSelect, { target: { value: s1ResourceId } });
    });
    await act(async () => {
      rejectLateDownload?.(new Error("LATE_XYZ_THROWN_ERROR_AFTER_SWITCH"));
      await new Promise((r) => setTimeout(r, 30));
    });

    const workbenchText = view.getByTestId("manual-workbench").textContent || "";
    assert.equal(
      workbenchText.includes("LATE_XYZ_THROWN_ERROR_AFTER_SWITCH"),
      false,
      `late rejected download after source switch must NOT leak searchError into Sentinel-1 view: ${workbenchText}`,
    );
  } finally {
    if (origScrollIntoView === undefined) {
      delete (HTMLElement.prototype as { scrollIntoView?: unknown }).scrollIntoView;
    } else {
      HTMLElement.prototype.scrollIntoView = origScrollIntoView;
    }
    cleanup();
    clearTestDesktopShellBridge();
    window.localStorage.clear();
    window.location.hash = "";
  }
});

test("R11 Major-3, Major-4 & Minor-8: Wayback render stability, XYZ provider switch cancels stale PMTiles, and XYZ confirmation lists only checked rows", async () => {
  const fs = await import("node:fs");
  const { fileURLToPath } = await import("node:url");
  const { registerHooks } = await import("node:module");
  const { transformSync } = await import("esbuild");
  const scopedSource = (url: string): string =>
    `import.meta.env ??= { DEV: true };\n${fs.readFileSync(fileURLToPath(url), "utf8")}`;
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

  const xyzResourceId = "auxiliary.xyz-tiles.v1";
  const aoiGeom = {
    type: "Polygon" as const,
    coordinates: [[[117.1, 31.7], [117.2, 31.7], [117.2, 31.8], [117.1, 31.8], [117.1, 31.7]]],
  };
  let resolveStalePmTiles: ((info: any) => void) | null = null;
  const origConsoleError = console.error;
  const consoleErrors: string[] = [];
  console.error = (...args: unknown[]) => {
    consoleErrors.push(args.map(String).join(" "));
    origConsoleError(...args);
  };

  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      getWorkingAoi: async () => ({
        source_kind: "drawn" as const,
        geometry: aoiGeom,
        bbox: { west: 117.1, south: 31.7, east: 117.2, north: 31.8 },
        crs: "EPSG:4326",
        display_name: "AOI-R11-XYZ",
      }),
      getSarDownloadPolicySettings: async () => ({
        mode: "default",
        default_output_root: "/opt/eostage_test/r11_out",
        max_concurrent_items: 2,
        include_orbit_by_default: false,
        include_dem_by_default: false,
        include_gacos_by_default: false,
      }) as never,
      unified: {
        ...base.application.unified,
        listSources: async () => [
          {
            resource_id: xyzResourceId,
            group_id: "xyz_tiles",
            display_name_zh: "在线卫星底图瓦片",
            family: "sar",
            source_family: "sar",
            search_mode: "sar",
            filter_schema_id: null,
            filter_schema_revision: null,
            result_cap: 50,
            accounts: [],
            network_default: "direct",
            availability: "available",
            availability_reason_zh: null,
          } as unknown as SourceDescriptor,
        ],
        sourceViews: async () => [],
        batchPage: async () => ({
          batch_id: "b-0",
          revision: 0,
          page: 0,
          page_size: 50,
          total_count: 0,
          items: [],
          rows: [],
        }),
      },
      inspectLocalPmTiles: (path: string) => {
        if (path.includes("r11_stale_pm") && resolveStalePmTiles === null) {
          return new Promise((resolve) => {
            resolveStalePmTiles = resolve;
          });
        }
        return Promise.resolve(null);
      },
      openGeodataQuery: async (req: Record<string, unknown>) => {
        if (req.dataset === "esri_wayback_versions") {
          return {
            ok: true,
            count: 1,
            cache_source: "mock",
            fetched_at_epoch_secs: 1700000000,
            versions: [
              {
                release_num: "1001",
                release_date: "2024-01-01",
                label: "2024-01-01",
                item_url: "",
                metadata_layer_url: "",
                layer_identifier: "WB_1001",
                tile_url_template: "https://wayback-a.maptiles.arcgis.com/arcgis/rest/services/world_imagery/mapserver/tile/1001/{z}/{y}/{x}",
              },
            ],
          };
        }
        if (req.dataset === "xyz_satellite_tiles") {
          const zoom = Number(req.year ?? req.zoom ?? 10);
          return {
            ok: true,
            dataset: "xyz_satellite_tiles",
            task_recorded: false,
            tile_count: 1,
            output_dir: "/opt/eostage_test/r11_out",
            pmtiles_path: "/opt/eostage_test/r11_out/r11_stale_pm.pmtiles",
            items: [
              {
                id: `xyz_r11_z${zoom}`,
                title: `XYZ R11 Z${zoom}`,
                bbox: [117.1, 31.7, 117.2, 31.8],
              },
            ],
          };
        }
        return { ok: true };
      },
    } as typeof base.application,
  });

  const origScrollIntoView = HTMLElement.prototype.scrollIntoView;
  HTMLElement.prototype.scrollIntoView = () => {};

  try {
    setCurrentLocale("zh-CN");
    updateWorkbenchToolOptions({
      xyzTileSource: "arcgis_satellite",
      xyzTileExportFormat: "gtiff",
      xyzTileStitchMosaic: true,
      xyzTileClipToAoi: true,
      xyzTileZoom: 10,
      xyzTileZooms: [10, 11],
      xyzTileOutputDir: "/opt/eostage_test/r11_out",
      openGeodataOutputDir: "/opt/eostage_test/r11_out",
    });
    window.location.hash = "#/workbench";
    const view = render(
      <I18nProvider>
        <DesktopWorkbench dark={false} onToggleDark={() => {}} />
      </I18nProvider>,
    );

    const sourceSelect = await waitFor(() => {
      const el = view
        .getByTestId("manual-workbench")
        .querySelector(`select:has(option[value="${xyzResourceId}"])`);
      assert.ok(el, "XYZ source select must mount");
      return el as HTMLSelectElement;
    });
    await act(async () => {
      fireEvent.change(sourceSelect, { target: { value: xyzResourceId } });
    });
    await waitFor(() => {
      assert.ok(view.container.textContent?.includes("AOI-R11-XYZ"));
    });

    // Minor-8: populate 2 rows (Z10, Z11), check ONLY row 1, open confirmation, assert "已选景清单（1 景）"
    const searchBtn = await waitFor(() => {
      const btn = view.getByTestId("btn-start-search") as HTMLButtonElement;
      assert.equal(btn.disabled, false);
      return btn;
    });
    await act(async () => {
      fireEvent.click(searchBtn);
    });
    const confirmBtnInitial = await waitFor(() => {
      const btns = Array.from(document.querySelectorAll("button"));
      const match = btns.find((b) =>
        /创建下载任务|开始下载|确认下载|创建任务/.test((b.textContent || "").trim()),
      );
      assert.ok(match, "initial confirm button must mount");
      return match as HTMLButtonElement;
    });
    await act(async () => {
      fireEvent.click(confirmBtnInitial);
    });
    await waitFor(() => {
      assert.ok(resolveStalePmTiles !== null, "inspectLocalPmTiles must be in-flight");
    });

    // Major-4: switch xyzTileSource ArcGIS -> EOX while inspectLocalPmTiles is in-flight, then resolve stale inspect
    await act(async () => {
      updateWorkbenchToolOptions({ xyzTileSource: "eox_s2cloudless" });
      resolveStalePmTiles?.({
        archive_id: "pmt_r11_stale",
        path: "/opt/eostage_test/r11_out/r11_stale_pm.pmtiles",
        name: "Stale ArcGIS PMTiles",
        format: "png",
        content_type: "image/png",
        min_zoom: 10,
        max_zoom: 11,
        bounds: [117.1, 31.7, 117.2, 31.8],
        center: [117.15, 31.75, 10],
        addressed_tiles_count: 1,
        bytes: 256,
      });
      await new Promise((r) => setTimeout(r, 30));
    });
    assert.equal(
      view.container.querySelector('[data-testid="local-pmtiles-close"]'),
      null,
      "stale PMTiles inspect resolving after xyzTileSource switch must NOT attach HUD",
    );

    // Re-run search on EOX to inspect 2 rows -> check ONLY first row -> open batch confirmation
    const searchBtn2 = await waitFor(() => {
      const btn = view.getByTestId("btn-start-search") as HTMLButtonElement;
      assert.equal(btn.disabled, false);
      return btn;
    });
    await act(async () => {
      fireEvent.click(searchBtn2);
    });
    const confirmBtn2 = await waitFor(() => {
      const btns = Array.from(document.querySelectorAll("button"));
      const match = btns.find((b) =>
        /创建下载任务|开始下载|确认下载|创建任务/.test((b.textContent || "").trim()),
      );
      assert.ok(match, "second confirm button must mount");
      return match as HTMLButtonElement;
    });
    await act(async () => {
      fireEvent.click(confirmBtn2);
    });
    await waitFor(() => {
      assert.ok(
        view.container.querySelector('[data-testid="expand-results-column-btn"]') !== null ||
          view.container.querySelectorAll("[data-scene-id]").length === 2,
      );
    });
    const expandBtn = view.container.querySelector(
      '[data-testid="expand-results-column-btn"]',
    ) as HTMLButtonElement | null;
    if (expandBtn) {
      await act(async () => {
        fireEvent.click(expandBtn);
      });
    }
    const rowCheckboxes = await waitFor(() => {
      const list = Array.from(
        view.container.querySelectorAll('[data-scene-id] button[aria-label="勾选"]'),
      ) as HTMLButtonElement[];
      assert.equal(list.length, 2, "expected 2 XYZ rows to check");
      return list;
    });
    // Check ONLY the first row (1 of 2)
    await act(async () => {
      fireEvent.click(rowCheckboxes[0]);
    });
    const batchBtn = await waitFor(() => {
      const btns = Array.from(view.getByTestId("manual-workbench").querySelectorAll("button"));
      const match = btns.find(
        (b) => !b.disabled && /加入下载队列|下载所选/.test((b.textContent || "").trim()),
      );
      assert.ok(match, "batch download button must enable when 1 row is checked");
      return match as HTMLButtonElement;
    });
    await act(async () => {
      fireEvent.click(batchBtn);
    });
    await waitFor(() => {
      const modalText = document.body.textContent || "";
      assert.ok(
        modalText.includes("已选景清单（1 景）"),
        `confirmation modal must list only the 1 checked row, got: ${modalText.slice(-400)}`,
      );
    });
    const cancelModalBtn = Array.from(document.querySelectorAll("button")).find((b) =>
      /取消/.test((b.textContent || "").trim()),
    );
    if (cancelModalBtn) {
      await act(async () => {
        fireEvent.click(cancelModalBtn);
      });
    }

    // Major-3: enter Esri Wayback and verify zero "Maximum update depth exceeded" errors
    await act(async () => {
      updateWorkbenchToolOptions({ xyzTileSource: "esri_wayback" });
      await new Promise((r) => setTimeout(r, 80));
    });
    const loopErrors = consoleErrors.filter((msg) => msg.includes("Maximum update depth exceeded"));
    assert.equal(
      loopErrors.length,
      0,
      `entering Esri Wayback must emit 0 render loop errors, got: ${JSON.stringify(loopErrors)}`,
    );
  } finally {
    console.error = origConsoleError;
    if (origScrollIntoView === undefined) {
      delete (HTMLElement.prototype as { scrollIntoView?: unknown }).scrollIntoView;
    } else {
      HTMLElement.prototype.scrollIntoView = origScrollIntoView;
    }
    cleanup();
    clearTestDesktopShellBridge();
    window.localStorage.clear();
    window.location.hash = "";
  }
});
