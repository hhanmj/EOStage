import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { CatalogResultRow, ProductName } from "./CatalogResultRow";
import { splitMiddleEllipsis } from "../ui/MiddleTruncateText";
import {
  canonicalAgentDatasetShortName,
  detectNisarSceneReleaseTier,
} from "../../shell/api/agentSessionWorkspace";
import type { SceneRow } from "../../lib/bridge";

const scene: SceneRow = {
  scene_id: "S1A_IW_SLC__1SDV_20240408T100132_20240408T100159_053341_067676_8A12",
  file_name: "S1A_IW_SLC__1SDV_20240408T100132_20240408T100159_053341_067676_8A12.SAFE",
  platform: "Sentinel-1A",
  product_type: "SLC",
  beam_mode: "IW",
  polarization: "VV+VH",
  acquisition_datetime: "2024-04-08T10:01:32Z",
  absolute_orbit: 53341,
  relative_orbit: 69,
  path: 69,
  frame: 450,
  orbit_direction: "ascending",
  file_size_remote: 1_500_000_000,
  has_url: true,
};

test.afterEach(() => cleanup());

test("full product name inserts break opportunities after underscores without truncating", () => {
  const view = render(<ProductName value={scene.file_name!} />);
  assert.equal(view.container.textContent, scene.file_name);
  assert.equal(view.container.querySelectorAll("wbr").length, scene.file_name!.split("_").length - 1);
});

test("dot-delimited HLS and long product names use middle-ellipsis truncation preserving start and suffix", () => {
  const hlsId = "HLS.S30.T51SUA.2025165T024529.v2.0";
  const view = render(<ProductName value={hlsId} />);
  assert.equal(view.container.textContent, hlsId);
  assert.equal(view.container.querySelectorAll("wbr").length, hlsId.split(".").length - 1);
  cleanup();

  const hlsScene: SceneRow = {
    ...scene,
    scene_id: hlsId,
    file_name: hlsId,
    platform: "Sentinel-2B",
    product_type: "HLS_S30",
  };
  const rowView = render(<CatalogResultRow scene={hlsScene} family="optical" />);
  const nameEl = rowView.getByTestId("product-name");
  assert.equal(nameEl.textContent, hlsId);
  assert.equal(nameEl.getAttribute("title"), hlsId);
  assert.equal(nameEl.className.includes("min-w-0 flex-1"), true);
  assert.equal(nameEl.className.includes("truncate"), false);
  const tailSpan = nameEl.querySelector("span.shrink-0");
  assert.ok(tailSpan, "MiddleTruncateText must pin a shrink-0 tail span");
  assert.ok(tailSpan.textContent?.endsWith(".v2.0"), `expected suffix .v2.0, got ${tailSpan.textContent}`);
  cleanup();

  for (const ext of [".zip", ".tif", ".h5"]) {
    const longFile = `NISAR_L1_PR_RSLC_012_045_A_008_20250101T000000_20250101T000030_D00400_N_F_J_001${ext}`;
    const extRow = render(
      <CatalogResultRow
        scene={{ ...scene, scene_id: longFile, file_name: longFile }}
        family="sar"
      />,
    );
    const extNameEl = extRow.getByTestId("product-name");
    assert.equal(extNameEl.textContent, longFile);
    assert.equal(extNameEl.getAttribute("title"), longFile);
    const extTail = extNameEl.querySelector("span.shrink-0");
    assert.ok(extTail?.textContent?.endsWith(ext), `expected suffix ${ext}, got ${extTail?.textContent}`);
    cleanup();
  }
});

test("row hover calls the map highlight callback and preserves the download action", () => {
  let hovered: string | null = null;
  let downloaded: string | null = null;
  const view = render(<CatalogResultRow
    scene={scene}
    family="sar"
    onHoverChange={(id) => { hovered = id; }}
    onRowAction={(id, action) => { if (action === "download") downloaded = id; }}
  />);
  const row = view.container.querySelector("[data-scene-id]")!;
  fireEvent.mouseEnter(row);
  assert.equal(hovered, scene.scene_id);
  fireEvent.mouseLeave(row);
  assert.equal(hovered, null);
  assert.equal(view.getByTestId("product-name").textContent, scene.file_name);
  assert.equal(view.getByTestId("product-name").className.includes("truncate"), false);
  assert.ok(view.getByText("Path", { exact: false }).textContent?.includes("69"));
  assert.ok(view.getByText("Frame", { exact: false }).textContent?.includes("450"));
  assert.ok(view.getByText("VV+VH"));
  fireEvent.click(view.getByRole("button", { name: "下载" }));
  assert.equal(downloaded, scene.scene_id);
});

test("missing SAR metadata is omitted rather than fabricated", () => {
  const sparse: SceneRow = {
    ...scene,
    relative_orbit: null,
    path: null,
    frame: null,
    polarization: "",
    orbit_direction: "",
    file_size_remote: null,
  };
  const view = render(<CatalogResultRow scene={sparse} family="sar" />);
  assert.equal(view.queryByText("Path", { exact: false }), null);
  assert.equal(view.queryByText("Frame", { exact: false }), null);
  assert.equal(view.queryByText("--"), null);
});

test("row info button shows hover summary popover and copies full metadata without hijacking selection", async () => {
  let selectedId: string | null = null;
  let copiedText = "";
  const originalClipboard = navigator.clipboard;
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: {
      writeText: async (txt: string) => {
        copiedText = txt;
      },
    },
  });

  try {
    const view = render(
      <CatalogResultRow
        scene={{
          ...scene,
          footprint_bbox: { west: 117.1, south: 31.6, east: 117.9, north: 32.2, crs: "EPSG:4326" },
        }}
        family="sar"
        onSelectScene={(id) => { selectedId = id; }}
      />,
    );
    const infoBtn = view.getByTestId("row-info-copy");
    assert.equal(view.queryByTestId("row-pin-swipe-left"), null);
    assert.equal(view.queryByTestId("row-pin-swipe-right"), null);

    fireEvent.mouseEnter(infoBtn);
    const popover = view.getByTestId("row-info-popover");
    assert.ok(popover.textContent?.includes(scene.scene_id));
    assert.ok(popover.textContent?.includes("WGS84"));
    assert.equal(popover.textContent?.includes("同幅覆盖区"), false);

    fireEvent.click(infoBtn);
    await new Promise((r) => setTimeout(r, 10));
    assert.ok(copiedText.includes(scene.scene_id));
    assert.ok(copiedText.includes("Product ID:"));
    assert.ok(copiedText.includes("Track: 69"));
    assert.ok(copiedText.includes("Frame: 450"));
    assert.ok(copiedText.includes("Acquisition UTC:"));
    assert.ok(copiedText.includes("BBox (WGS84):"));
    assert.equal(copiedText.includes("PROVIDER::"), false);
    assert.equal(copiedText.includes("同幅覆盖区"), false);
    assert.equal(selectedId, null);

    fireEvent.mouseLeave(infoBtn);
    assert.equal(view.queryByTestId("row-info-popover") === null, true);
  } finally {
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: originalClipboard,
    });
  }
});

test("optical eligible row renders AOI clip button and forwards scene_id", () => {
  let clippedId: string | null = null;
  const opticalScene: SceneRow = {
    ...scene,
    scene_id: "S2A_OPT_ROW_1",
    file_name: "S2A_MSIL2A_20260101T030000_N0511_R032_T50RKU_20260101T070000.SAFE",
    platform: "Sentinel-2A",
    product_type: "S2MSI2A",
    provider: "microsoft.planetary-computer",
    native_metadata: { logical_dataset: "optical.sentinel-2.l2a" },
  };
  const view = render(
    <CatalogResultRow
      scene={opticalScene}
      family="optical"
      canOpticalAoiClip
      onOpticalAoiClip={(id) => {
        clippedId = id;
      }}
    />,
  );
  const nameEl = view.getByTestId("product-name");
  assert.equal(nameEl.className.includes("min-w-0"), true);
  assert.equal(nameEl.className.includes("truncate"), false);
  const clipBtn = view.getByTestId("btn-optical-aoi-clip-row");
  fireEvent.click(clipBtn);
  assert.equal(clippedId, "S2A_OPT_ROW_1");
});

test("uppercase DESCENDING and ASCENDING orbit_direction render localized descending/ascending badges", () => {
  const descView = render(
    <CatalogResultRow scene={{ ...scene, orbit_direction: "DESCENDING" }} family="sar" />,
  );
  assert.ok(descView.getByText(/降轨|Descending/));
  cleanup();

  const ascView = render(
    <CatalogResultRow scene={{ ...scene, orbit_direction: "ASCENDING" }} family="sar" />,
  );
  assert.ok(ascView.getByText(/升轨|Ascending/));
});

test("row preview toggle button fires onTogglePinPreview for eligible previews and hides when unavailable", () => {
  let toggledId: string | null = null;
  let selectedId: string | null = null;
  const view = render(
    <CatalogResultRow
      scene={{
        ...scene,
        footprint_bbox: { west: 80, south: 31, east: 83, north: 34, crs: "EPSG:4326" },
        assets: [{ role: "thumbnail", url: "https://bhoonidhi.nrsc.gov.in/thumb.jpg", file_name: "thumb.jpg", media_type: "image/jpeg", size_bytes: null }],
      }}
      family="sar"
      isPreviewPinned={false}
      onSelectScene={(id) => { selectedId = id; }}
      onTogglePinPreview={(sc) => { toggledId = sc.scene_id; }}
    />,
  );
  const btn = view.getByTestId("row-preview-toggle");
  assert.equal(btn.getAttribute("aria-pressed"), "false");
  fireEvent.click(btn);
  assert.equal(toggledId, scene.scene_id);
  assert.equal(selectedId, null);
  cleanup();

  // No thumbnail/browse/tile authority -> preview toggle must not appear
  const noPreviewView = render(
    <CatalogResultRow
      scene={{
        ...scene,
        footprint_bbox: { west: 80, south: 31, east: 83, north: 34, crs: "EPSG:4326" },
        assets: [],
      }}
      family="sar"
      batchId="b-no-preview"
      onTogglePinPreview={() => {}}
    />,
  );
  assert.equal(noPreviewView.queryByTestId("row-preview-toggle") === null, true);
  cleanup();

  // Blocked external host -> preview toggle must not appear
  const blockedView = render(
    <CatalogResultRow
      scene={{
        ...scene,
        footprint_bbox: { west: 80, south: 31, east: 83, north: 34, crs: "EPSG:4326" },
        assets: [{ role: "thumbnail", url: "https://example.invalid/thumb.jpg", file_name: "thumb.jpg", media_type: "image/jpeg", size_bytes: null }],
      }}
      family="sar"
      onTogglePinPreview={() => {}}
    />,
  );
  assert.equal(blockedView.queryByTestId("row-preview-toggle") === null, true);
});

test("Item 1: NISAR Validated granule with _L1_PR_ name renders official Validated badge, never Provisional or V1", () => {
  const nisarValidated: SceneRow = {
    ...scene,
    scene_id: "NISAR_L1_PR_RSLC_001_055_A_001_20261101",
    file_name: "NISAR_L1_PR_RSLC_001_055_A_001_20261101.h5",
    platform: "NISAR",
    product_type: "RSLC",
    native_metadata: {
      release_tier: "validated",
      collection_concept_id: "C3622236985-ASF",
      collection_short_name: "NISAR_L1_RSLC_V1",
    },
  };
  const validView = render(<CatalogResultRow scene={nisarValidated} family="sar" />);
  const validBadge = validView.getByTestId("row-nisar-tier-badge");
  assert.equal(validBadge.textContent?.trim(), "Validated");
  assert.equal(validBadge.textContent?.includes("V1"), false);
  const secondaryMeta = validView.getByTestId("row-meta-sar-secondary");
  assert.ok(secondaryMeta.className.includes("flex-wrap"));
  assert.ok(secondaryMeta.className.includes("gap-1.5"));
  assert.equal(validBadge.parentElement, secondaryMeta, "Validated badge must be a direct flex child so no leading dot wraps with it");
  assert.equal(validBadge.previousSibling?.textContent?.trim() === "·", false, "Validated badge must not have a leading separator dot");
  assert.equal(detectNisarSceneReleaseTier(nisarValidated), "validated");
  assert.equal(
    canonicalAgentDatasetShortName("science.nisar.l.rslc.v1", [nisarValidated]),
    "NISAR RSLC (Validated)",
  );
  cleanup();

  // Validated by collection_concept_id alone even when granule contains _L2_PR_
  const nisarValidatedByCollection: SceneRow = {
    ...nisarValidated,
    scene_id: "NISAR_L2_PR_GSLC_001_055_A_001_20261101",
    file_name: "NISAR_L2_PR_GSLC_001_055_A_001_20261101.h5",
    product_type: "GSLC",
    native_metadata: {
      collection_concept_id: "C3622244601-ASF",
      collection_short_name: "NISAR_L2_GSLC_V1",
    },
  };
  assert.equal(detectNisarSceneReleaseTier(nisarValidatedByCollection), "validated");

  const nisarProvisional: SceneRow = {
    ...nisarValidated,
    scene_id: "NISAR_L1_PR_RSLC_002_055_A_001_20261101",
    native_metadata: {
      release_tier: "provisional",
      collection_concept_id: "C2853145197-ASF",
      collection_short_name: "NISAR_L1_RSLC_PROVISIONAL_V1",
    },
  };
  const provView = render(<CatalogResultRow scene={nisarProvisional} family="sar" />);
  assert.equal(provView.getByTestId("row-nisar-tier-badge").textContent?.trim(), "Provisional");
  assert.equal(detectNisarSceneReleaseTier(nisarProvisional), "provisional");
  assert.equal(
    canonicalAgentDatasetShortName("science.nisar.l.rslc.v1", [nisarProvisional]),
    "NISAR RSLC (Provisional)",
  );
});

test("Item 10: failed row displays real sanitized failure cause and guidance instead of bare DL005 box", () => {
  const view = render(
    <CatalogResultRow
      scene={scene}
      family="sar"
      rowState={{
        item_id: scene.scene_id,
        task_id: "t-fail-1",
        task_status: "failed",
        item_status: "failed",
        actions: [],
      }}
      task={{
        task_id: "t-fail-1",
        revision: 2,
        category: "scene_download",
        name: "Sentinel-1",
        status: "failed",
        items_count: 1,
        failure: {
          codes: ["DL005"],
          message_zh: "远端服务器返回 HTTP 503（服务暂时不可用），重试后仍未恢复。",
          failed_items: 1,
          total_items: 1,
        },
      }}
      isFailureExpanded
    />,
  );

  const causeEl = view.getByTestId("row-failure-cause");
  assert.ok(causeEl.textContent?.includes("HTTP 503"));
  const guidanceEl = view.getByTestId("row-failure-guidance");
  assert.ok(guidanceEl.textContent?.includes("建议操作"));
  assert.ok(guidanceEl.textContent?.includes("繁忙或触发限流"));
  const diagEl = view.getByTestId("row-failure-diagnostic-ref");
  assert.ok(diagEl.textContent?.includes("诊断参考：DL005"));
  assert.equal(view.queryByText("错误码:") === null, true);
});

test("Bhoonidhi NISAR S-SAR row displays authoritative Product ID, Track/Frame/DH/RSLC, and copies clean English metadata", async () => {
  let copiedText = "";
  const originalClipboard = navigator.clipboard;
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: {
      writeText: async (txt: string) => {
        copiedText = txt;
      },
    },
  });

  const itemId = "NISAR_S1_UR_RSLC_035_026_A_018_3700_DHNA_A_20261106T234845_20261106T234921_P00500_M_F_I_001";
  const bhoonidhiRow: SceneRow = {
    scene_id: `PROVIDER::isro.nrsc.bhoonidhi::COLLECTION::NISAR_SSAR_RSLC::ITEM::${itemId}`,
    product_key: `PROVIDER::isro.nrsc.bhoonidhi::COLLECTION::NISAR_SSAR_RSLC::ITEM::${itemId}`,
    product_id: `PROVIDER::isro.nrsc.bhoonidhi::COLLECTION::NISAR_SSAR_RSLC::ITEM::${itemId}`,
    file_name: "2026310234512_26_18",
    provider: "isro.nrsc.bhoonidhi",
    dataset: "sar.nisar.s.ssar.rslc.v1",
    platform: "NISAR",
    instrument: "SSAR",
    processing_level: "RSLC",
    product_type: "RSLC",
    beam_mode: "W",
    polarization: "DH",
    orbit_direction: "ascending",
    relative_orbit: 26,
    path: 26,
    frame: 18,
    absolute_orbit: 6944,
    acquisition_datetime: "2026-11-06T23:48:45Z",
    footprint_bbox: { west: 79.897268, south: 31.275294, east: 83.177631, north: 34.071074, crs: "EPSG:4326" },
    has_url: false,
    sar_product: {
      product_key: `PROVIDER::isro.nrsc.bhoonidhi::COLLECTION::NISAR_SSAR_RSLC::ITEM::${itemId}`,
      provider_product_key: `PROVIDER::isro.nrsc.bhoonidhi::COLLECTION::NISAR_SSAR_RSLC::ITEM::${itemId}`,
      provider_product_id: itemId,
      canonical_product_key: null,
      identity_rule_id: "isro.nrsc.bhoonidhi.nisar.s.ssar.rslc.identity.v1",
      product_id: itemId,
      scene_id: "2026310234512_26_18",
      provider: "isro.nrsc.bhoonidhi",
      dataset: "sar.nisar.s.ssar.rslc.v1",
      platform: "NISAR",
      instrument: "SSAR",
      processing_level: "RSLC",
      product_family: "NISAR_SSAR_RSLC",
      beam_mode: "W",
      beam_swath: null,
      polarization: "DH",
      flight_direction: "ASCENDING",
      look_direction: "LEFT",
      relative_orbit: 26,
      absolute_orbit: 6944,
      frame: 18,
      asf_frame: null,
      path: 26,
      acquisition_start: "2026-11-06T23:48:45Z",
      acquisition_stop: "2026-11-06T23:49:21Z",
      footprint_geojson: null,
      footprint_bbox: { west: 79.897268, south: 31.275294, east: 83.177631, north: 34.071074, crs: "EPSG:4326" },
      download_url: null,
      file_name: `${itemId}.h5`,
      file_size_remote: null,
      checksum: null,
      local_path: null,
      native_metadata: {
        logical_dataset: "sar.nisar.s.ssar.rslc.v1",
        properties: {
          Track: 26,
          Frame: 18,
          Polarization: "DH",
          Mode: "W",
          Scene_Identifier: "2026310234512_26_18",
          Imaging_Orbit: 6944,
        },
      },
      burst: null,
      assets: [],
    },
  };

  try {
    const view = render(<CatalogResultRow scene={bhoonidhiRow} family="sar" />);
    assert.equal(view.getByTestId("product-name").textContent, itemId);
    assert.ok(view.getByText("2026-11-06 23:48 UTC"));
    assert.ok(view.getByText("Track", { exact: false }).textContent?.includes("26"));
    assert.ok(view.getByText("Frame", { exact: false }).textContent?.includes("18"));
    assert.ok(view.getByText("DH"));
    assert.ok(view.getByText("RSLC"));

    const infoBtn = view.getByTestId("row-info-copy");
    fireEvent.mouseEnter(infoBtn);
    const popover = view.getByTestId("row-info-popover");
    assert.ok(popover.textContent?.includes("产品 ID"));
    assert.ok(popover.textContent?.includes("2026310234512_26_18"));
    assert.equal(popover.textContent?.includes("同幅覆盖区"), false);

    fireEvent.click(infoBtn);
    await new Promise((r) => setTimeout(r, 10));
    assert.match(copiedText, new RegExp(`^Product ID: ${itemId}$`, "m"));
    assert.match(copiedText, /^Scene ID: 2026310234512_26_18$/m);
    assert.match(copiedText, /^Source: NISAR S-SAR RSLC \(ISRO Bhoonidhi\)$/m);
    assert.match(copiedText, /^Track: 26$/m);
    assert.match(copiedText, /^Frame: 18$/m);
    assert.match(copiedText, /^Polarization: DH$/m);
    assert.match(copiedText, /^Acquisition UTC: 2026-11-06 23:48:45 ~ 23:49:21 UTC$/m);
    assert.equal(copiedText.includes("PROVIDER::"), false);
    assert.equal(copiedText.includes("同幅覆盖区"), false);
  } finally {
    Object.defineProperty(navigator, "clipboard", { configurable: true, value: originalClipboard });
  }
});

test("non-SAR rows (GEE and earthquake) classify cleanly even when family defaults to sar", async () => {
  const geeRow: SceneRow = {
    scene_id: "gee-composite::COPERNICUS/S2_SR_HARMONIZED",
    product_key: "gee-composite::COPERNICUS/S2_SR_HARMONIZED",
    product_id: "gee-composite::COPERNICUS/S2_SR_HARMONIZED",
    dataset: "science.gee.catalog.v1",
    provider: "Google Earth Engine",
    file_name: "Sentinel-2 L2A · AOI 云端合成 (8 景)",
    platform: "COPERNICUS/S2_SR_HARMONIZED",
    product_type: "GEE 合成 (10m)",
    beam_mode: "",
    polarization: "",
    acquisition_datetime: "2026-11-20",
    absolute_orbit: null,
    relative_orbit: null,
    path: null,
    frame: null,
    orbit_direction: "",
    has_url: true,
    native_metadata: {
      gee_asset_id: "COPERNICUS/S2_SR_HARMONIZED",
      is_gee_composite: true,
      native_scale_m: 10,
      matched_scenes: 8,
      total_scenes: 12,
    },
  };
  const view = render(<CatalogResultRow scene={geeRow} family="sar" />);
  assert.ok(view.getByText("有效 8/12 景"));
  assert.equal(view.queryByText(/升轨|降轨/) === null, true);
  assert.equal(view.queryByText("-") === null, true);
  cleanup();

  const eqRow: SceneRow = {
    scene_id: "ci40001234",
    product_key: "ci40001234",
    product_id: "ci40001234",
    dataset: "event.usgs.earthquake.v1",
    provider: "USGS",
    file_name: "M 4.2 - 12km SE of Los Angeles, CA",
    platform: "USGS Earthquake",
    product_type: "Mw 4.2",
    beam_mode: "",
    polarization: "",
    acquisition_datetime: "2026-11-10T08:15:30Z",
    absolute_orbit: null,
    relative_orbit: null,
    path: null,
    frame: null,
    orbit_direction: "",
    has_url: false,
    native_metadata: { magnitude: 4.2, depth_km: 11.4, place: "12km SE of Los Angeles, CA" },
  };
  const eqView = render(<CatalogResultRow scene={eqRow} family="sar" />);
  assert.ok(eqView.getByText("2026-11-10 08:15 UTC"));
  assert.ok(eqView.getByText("Mw 4.2"));
  assert.equal(eqView.queryByText(/升轨|降轨/) === null, true);
});

test("optical row ignores fallback sar/undefined family and omits fake Unknown/Path/Frame while keeping cloud cover", () => {
  const s2Scene: SceneRow = {
    scene_id: "PROVIDER::copernicus.dataspace.odata::COLLECTION::SENTINEL-2::ITEM::S2B_TEST_CLOUD",
    product_key: "PROVIDER::copernicus.dataspace.odata::COLLECTION::SENTINEL-2::ITEM::S2B_TEST_CLOUD",
    product_id: "S2B_MSIL2A_20261124T030031_N0513_R032_T50SNB_20261124T062550.SAFE",
    provider: "copernicus.dataspace.odata",
    dataset: "optical.sentinel-2.l2a",
    file_name: "S2B_MSIL2A_20261124T030031_N0513_R032_T50SNB_20261124T062550.SAFE",
    platform: "Sentinel-2B",
    product_type: "L2A",
    processing_level: "L2A",
    beam_mode: "",
    polarization: "",
    acquisition_datetime: "2026-11-24T03:00:31Z",
    absolute_orbit: null,
    relative_orbit: null,
    path: null,
    frame: null,
    orbit_direction: "",
    has_url: false,
    native_metadata: {
      logical_dataset: "optical.sentinel-2.l2a",
      properties: { cloud_cover: 18.5 },
    },
  };

  for (const passedFamily of [undefined, "sar"] as const) {
    const view = render(<CatalogResultRow scene={s2Scene} family={passedFamily} />);
    assert.ok(view.getByText(/云量\s*18\.5%/));
    assert.equal(view.queryByText(/Unknown/) === null, true);
    assert.equal(view.queryByText(/Path\s*未知/) === null, true);
    assert.equal(view.queryByText(/Frame\s*未知/) === null, true);
    cleanup();
  }
});

test("clicking GEE preview invokes onPreviewScene exclusively without triggering onTogglePinPreview", () => {
  const geeScene: SceneRow = {
    scene_id: "gee-scene::COPERNICUS/S2_SR_HARMONIZED/20261120",
    product_key: "gee-scene::COPERNICUS/S2_SR_HARMONIZED/20261120",
    product_id: "gee-scene::COPERNICUS/S2_SR_HARMONIZED/20261120",
    dataset: "science.gee.catalog.v1",
    provider: "Google Earth Engine",
    file_name: "S2_SR_20261120",
    platform: "COPERNICUS/S2_SR_HARMONIZED",
    product_type: "GEE 景",
    beam_mode: "",
    polarization: "",
    acquisition_datetime: "2026-11-20T03:00:00Z",
    absolute_orbit: null,
    relative_orbit: null,
    path: null,
    frame: null,
    orbit_direction: "",
    has_url: true,
    native_metadata: { gee_asset_id: "COPERNICUS/S2_SR_HARMONIZED" },
  };

  let previewCalls = 0;
  let pinCalls = 0;
  const view = render(
    <CatalogResultRow
      scene={geeScene}
      family="optical"
      onPreviewScene={() => { previewCalls += 1; }}
      onTogglePinPreview={() => { pinCalls += 1; }}
    />,
  );
  fireEvent.click(view.getByTestId("row-gee-preview"));
  assert.equal(previewCalls, 1);
  assert.equal(pinCalls, 0);
});

test("USGS Declassified KeyHole rows distinguish free digitized scenes from EarthExplorer scan-order frames", () => {
  const freeDeclassScene: SceneRow = {
    ...scene,
    scene_id: "DS1025-103310F035",
    product_id: "DS1025-103310F035",
    dataset: "science.usgs.declass.v1",
    file_name: "DS1025-1033DF035",
    platform: "CORONA Mission 1025-1",
    acquisition_datetime: "1965-10-12",
    has_url: true,
    native_metadata: {
      dataset_alias: "corona2",
      downloadable: true,
      order_url: "https://earthexplorer.usgs.gov/scene/metadata/full/5e839febdccb64b3/DS1025-103310F035/",
    },
  };

  let downloadedId: string | null = null;
  const freeView = render(
    <CatalogResultRow
      scene={freeDeclassScene}
      family="sar"
      onRowAction={(id, act) => {
        if (act === "download") downloadedId = id;
      }}
    />,
  );
  assert.equal(freeView.getByTestId("row-digitized-free-badge").textContent, "Free");
  assert.ok(freeView.queryByTestId("row-scan-order-badge") === null);
  const dlBtn = freeView.getByRole("button", { name: "下载" });
  fireEvent.click(dlBtn);
  assert.equal(downloadedId, "DS1025-103310F035");
  cleanup();

  const orderOnlyScene: SceneRow = {
    ...freeDeclassScene,
    scene_id: "DS1104-2130DF012",
    product_id: "DS1104-2130DF012",
    file_name: "DS1104-2130DF012",
    has_url: false,
    native_metadata: {
      dataset_alias: "corona2",
      downloadable: false,
      order_url: "https://earthexplorer.usgs.gov/",
    },
  };
  let checkedOrderRow = false;
  const orderView = render(
    <CatalogResultRow
      scene={orderOnlyScene}
      family="sar"
      onToggleCheckScene={() => { checkedOrderRow = true; }}
    />,
  );
  assert.equal(orderView.getByTestId("row-scan-order-badge").textContent, "Paid");
  const link = orderView.getByTestId("row-scan-order-link") as HTMLAnchorElement;
  assert.equal(link.getAttribute("href"), "https://earthexplorer.usgs.gov/");
  assert.ok(orderView.queryByRole("button", { name: "下载" }) === null);
  const checkboxBtn = orderView.getByRole("button", { name: "Paid" }) as HTMLButtonElement;
  assert.equal(checkboxBtn.disabled, true);
  fireEvent.click(checkboxBtn);
  assert.equal(checkedOrderRow, false);
});

test("Fix 2: single-click highlights scene without zooming while double-click focuses footprint on map (ignoring interactive controls)", () => {
  cleanup();
  const selectedIds: string[] = [];
  const focusedScenes: SceneRow[] = [];
  const view = render(
    <CatalogResultRow
      scene={scene}
      family="sar"
      onSelectScene={(id) => selectedIds.push(id)}
      onFocusScene={(sc) => focusedScenes.push(sc)}
      onToggleCheckScene={() => {}}
    />,
  );
  const rowEl = view.container.querySelector(`[data-scene-id="${scene.scene_id}"]`) as HTMLElement;
  assert.ok(rowEl !== null);

  // Single click selects/highlights only — NEVER triggers map zoom.
  fireEvent.click(rowEl);
  assert.deepEqual(selectedIds, [scene.scene_id]);
  assert.equal(focusedScenes.length, 0);

  // Double-click on the checkbox button must NOT zoom the map.
  const checkbox = view.container.querySelector("button") as HTMLButtonElement;
  assert.ok(checkbox !== null);
  fireEvent.doubleClick(checkbox);
  assert.equal(focusedScenes.length, 0);

  // Double-click on the row body triggers map zoom/fit to the scene footprint.
  fireEvent.doubleClick(rowEl);
  assert.equal(focusedScenes.length, 1);
  assert.equal(focusedScenes[0].scene_id, scene.scene_id);
});

test("SWOT Raster opens non-georeferenced chart lightbox and hides map pin toggle; LakeSP shows vector scale badge and no-preview placeholder", () => {
  cleanup();
  const swotRasterScene: SceneRow = {
    scene_id: "SWOT_L2_HR_Raster_100m_UTM48Q_N_x_x_x_060_396_057F_20261217T085343_20261217T085404_PID2_01",
    file_name: "SWOT_L2_HR_Raster_100m_UTM48Q_N_x_x_x_060_396_057F_20261217T085343_20261217T085404_PID2_01.nc",
    platform: "SWOT",
    dataset: "science.swot.l2-hr.hydrology.v1",
    product_type: "Raster 100m",
    acquisition_datetime: "2026-12-17T08:53:43Z",
    file_size_remote: 44459622,
    thumbnail_url: "https://archive.swot.podaac.earthdata.nasa.gov/podaac-swot-ops-cumulus-public/SWOT_L2_HR_Raster_100m_D/browse.png",
    footprint_bbox: { west: 102.38, south: 22.77, east: 103.83, north: 24.1, crs: "EPSG:4326" },
    native_metadata: {
      subproduct: "Raster",
      resolution: "100m",
      cycle: 60,
      pass: 396,
      geometry_source: "gpolygon",
      browse_url: "https://archive.swot.podaac.earthdata.nasa.gov/podaac-swot-ops-cumulus-public/SWOT_L2_HR_Raster_100m_D/browse.png",
      thumbnail_url: "https://archive.swot.podaac.earthdata.nasa.gov/podaac-swot-ops-cumulus-public/SWOT_L2_HR_Raster_100m_D/browse.png",
    },
  } as SceneRow;

  const pinnedCalls: SceneRow[] = [];
  const rasterView = render(
    <CatalogResultRow
      scene={swotRasterScene}
      family="thematic"
      onTogglePinPreview={(sc) => pinnedCalls.push(sc)}
    />,
  );

  // Never renders the MapLibre pin preview button for SWOT Raster charts.
  assert.equal(rasterView.queryByTestId("row-preview-toggle"), null);
  assert.equal(rasterView.getByTestId("row-swot-scale-badge").textContent, "128km 瓦片");

  // Opens clean Lightbox Modal with chart disclaimer and closes on Escape.
  const chartBtn = rasterView.getByTestId("row-swot-chart-preview");
  fireEvent.click(chartBtn);
  const modal = rasterView.getByTestId("swot-chart-lightbox-modal");
  assert.ok(modal !== null);
  assert.ok(
    (rasterView.getByTestId("swot-chart-lightbox-subtitle").textContent ?? "").includes("非地理配准图表"),
  );
  assert.equal(pinnedCalls.length, 0);
  fireEvent.keyDown(window, { key: "Escape" });
  assert.equal(rasterView.queryByTestId("swot-chart-lightbox-modal"), null);

  // Backdrop click also closes the modal cleanly.
  fireEvent.click(chartBtn);
  assert.ok(rasterView.getByTestId("swot-chart-lightbox-modal") !== null);
  fireEvent.click(rasterView.getByTestId("swot-chart-lightbox-modal"));
  assert.equal(rasterView.queryByTestId("swot-chart-lightbox-modal"), null);

  cleanup();

  // SWOT LakeSP vector pass row: continental scale badge + vector no-preview icon + zero preview buttons.
  const swotLakeSpScene: SceneRow = {
    scene_id: "SWOT_L2_HR_LakeSP_Obs_060_396_AS_20261217T085000_20261217T090200_PID2_01",
    file_name: "SWOT_L2_HR_LakeSP_Obs_060_396_AS_20261217T085000_20261217T090200_PID2_01.zip",
    platform: "SWOT",
    dataset: "science.swot.l2-hr.hydrology.v1",
    product_type: "LakeSP (Obs)",
    acquisition_datetime: "2026-12-17T08:50:00Z",
    file_size_remote: 10590617,
    footprint_bbox: { west: 98.0, south: 1.0, east: 112.0, north: 48.0, crs: "EPSG:4326" },
    native_metadata: {
      subproduct: "LakeSP",
      is_continental_pass: true,
      geometry_source: "bounding_rectangle",
    },
  } as SceneRow;

  const lakeView = render(
    <CatalogResultRow
      scene={swotLakeSpScene}
      family="thematic"
      onTogglePinPreview={(sc) => pinnedCalls.push(sc)}
    />,
  );
  assert.equal(lakeView.queryByTestId("row-preview-toggle"), null);
  assert.equal(lakeView.queryByTestId("row-swot-chart-preview"), null);
  assert.equal(lakeView.getByTestId("row-swot-scale-badge").textContent, "洲级过境条带（矢量）");
  const placeholder = lakeView.getByTestId("thumbnail-swot-vector-placeholder");
  assert.ok(placeholder.getAttribute("title")?.includes("矢量水文包"));

  cleanup();

  // SWOT LakeSP (Unassigned) wrapped metadata row must never emit literal middot spans
  // so wrapping onto a second line can never start with "· LakeSP (Unassigned)".
  const swotUnassignedScene: SceneRow = {
    ...swotLakeSpScene,
    scene_id: "SWOT_L2_HR_LakeSP_Unassigned_060_549_AS_20261222T201503_20261222T202822_PID2_01",
    file_name: "SWOT_L2_HR_LakeSP_Unassigned_060_549_AS_20261222T201503_20261222T202822_PID2_01.zip",
    product_type: "LakeSP (Unassigned)",
    acquisition_datetime: "2026-12-22T20:15:03Z",
    file_size_remote: 66_584_576,
  } as SceneRow;
  const unassignedView = render(
    <CatalogResultRow scene={swotUnassignedScene} family="thematic" />,
  );
  const primaryRow = unassignedView.getByTestId("row-swot-meta-primary");
  assert.ok(primaryRow.className.includes("flex-wrap"));
  assert.ok(primaryRow.textContent?.includes("2026-12-22 20:15 UTC"));
  assert.ok(primaryRow.textContent?.includes("SWOT"));
  assert.ok(primaryRow.textContent?.includes("LakeSP (Unassigned)"));
  assert.equal(
    primaryRow.textContent?.includes("·"),
    false,
    "primary SWOT metadata row must not contain literal middot separators",
  );
  const secondaryRow = unassignedView.getByTestId("row-swot-meta-secondary");
  assert.equal(
    secondaryRow.textContent?.includes("·"),
    false,
    "secondary SWOT metadata row must not contain literal middot separators",
  );
  assert.equal(secondaryRow.textContent?.trim().startsWith("·"), false);

  cleanup();

  // SWOT Raster with browse_url ONLY inside native_metadata (no root thumbnail_url):
  // clicking thumbnail opens Lightbox directly with loaded <img> even while pending.
  const metadataOnlyUrl = "https://data.lpdaac.earthdatacloud.nasa.gov/swot-chart-fixture.png";
  const swotRasterMetaOnly: SceneRow = {
    scene_id: "SWOT_L2_HR_Raster_250m_UTM48Q_N_x_x_x_060_396_057F_20261217T085343_20261217T085404_PID2_01",
    file_name: "SWOT_L2_HR_Raster_250m_UTM48Q_N_x_x_x_060_396_057F_20261217T085343_20261217T085404_PID2_01.nc",
    platform: "SWOT",
    dataset: "science.swot.l2-hr.hydrology.v1",
    product_type: "Raster 250m",
    footprint_bbox: { west: 102.38, south: 22.77, east: 103.83, north: 24.1, crs: "EPSG:4326" },
    native_metadata: {
      subproduct: "Raster",
      resolution: "250m",
      geometry_source: "gpolygon",
      browse_url: metadataOnlyUrl,
    },
  } as SceneRow;
  const metaOnlyView = render(
    <CatalogResultRow scene={swotRasterMetaOnly} family="thematic" />,
  );
  const thumbBtn = metaOnlyView.getByTestId("row-thumbnail-chart-btn");
  thumbBtn.focus();
  fireEvent.click(thumbBtn);
  const modalImg = metaOnlyView
    .getByTestId("swot-chart-lightbox-modal")
    .querySelector("img") as HTMLImageElement | null;
  assert.ok(modalImg !== null, "Lightbox must render <img> from native_metadata.browse_url");
  assert.equal(modalImg!.getAttribute("src"), metadataOnlyUrl);
  // img load error transitions cleanly to failed state instead of leaving a broken icon.
  fireEvent.error(modalImg!);
  assert.equal(
    metaOnlyView.getByTestId("swot-chart-lightbox-modal").querySelector("img"),
    null,
  );
  // Closing restores focus to the trigger button that opened the modal.
  fireEvent.keyDown(window, { key: "Escape" });
  assert.equal(document.activeElement, thumbBtn);

  cleanup();

  // SWOT Raster with NO browse URL falls back to generic missing-quicklook placeholder (not vector package).
  const swotRasterNoBrowse: SceneRow = {
    scene_id: "SWOT_L2_HR_Raster_100m_UTM48Q_NOBROWSE_060_396_057F_20261217T085343_20261217T085404_PID2_01",
    file_name: "SWOT_L2_HR_Raster_100m_UTM48Q_NOBROWSE_060_396_057F_20261217T085343_20261217T085404_PID2_01.nc",
    platform: "SWOT",
    dataset: "science.swot.l2-hr.hydrology.v1",
    product_type: "Raster 100m",
    footprint_bbox: { west: 102.38, south: 22.77, east: 103.83, north: 24.1, crs: "EPSG:4326" },
    native_metadata: { subproduct: "Raster", resolution: "100m", geometry_source: "gpolygon" },
  } as SceneRow;
  const noBrowseView = render(
    <CatalogResultRow scene={swotRasterNoBrowse} family="thematic" />,
  );
  assert.equal(noBrowseView.queryByTestId("thumbnail-swot-vector-placeholder"), null);
  assert.equal(noBrowseView.queryByTestId("row-swot-chart-preview"), null);
  assert.equal(noBrowseView.getByTestId("row-swot-scale-badge").textContent, "128km 瓦片");
});

test("COMET-LiCSAR multi-pair interferogram cards render distinct Frame ID + pair dates + clean suffix and preserve raw filename tooltip", () => {
  const chengduPairs: Array<{
    sceneId: string;
    fileName: string;
    frameId: string;
    pair: string;
    track: number;
    orbitDir: "ASCENDING" | "DESCENDING";
    productType: string;
    nativeProductType: string;
    expectedTitle: string;
    expectedPairDates: string;
    expectedDirRegex: RegExp;
    expectedPath: string;
    expectedSuffix: string;
  }> = [
    {
      sceneId: "LiCSAR_062D_05831_131313_20240606_20240712_unw",
      fileName: "LiCSAR_062D_05831_131313_bb772b242895c9528d2b8f1a6c_20240606_20240712.geo.unw.tif",
      frameId: "062D_05831_131313",
      pair: "20240606_20240712",
      track: 62,
      orbitDir: "DESCENDING",
      productType: "解缠相位",
      nativeProductType: "GEOCODED_UNW_GEOTIFF",
      expectedTitle: "062D_05831_131313",
      expectedSuffix: "unw.tif",
      expectedPairDates: "2024-06-06 → 2024-07-12",
      expectedDirRegex: /降轨|Descending/,
      expectedPath: "Path 62",
    },
    {
      sceneId: "LiCSAR_062D_05831_131313_20240618_20240712_unw",
      fileName: "LiCSAR_062D_05831_131313_bb772b242895c9528d2b8f1a6c_20240618_20240712.geo.unw.tif",
      frameId: "062D_05831_131313",
      pair: "20240618_20240712",
      track: 62,
      orbitDir: "DESCENDING",
      productType: "解缠相位",
      nativeProductType: "GEOCODED_UNW_GEOTIFF",
      expectedTitle: "062D_05831_131313",
      expectedSuffix: "unw.tif",
      expectedPairDates: "2024-06-18 → 2024-07-12",
      expectedDirRegex: /降轨|Descending/,
      expectedPath: "Path 62",
    },
    {
      sceneId: "LiCSAR_062D_06031_131313_20240630_20240712_cc",
      fileName: "LiCSAR_062D_06031_131313_bb772b242895c9528d2b8f1a6c_20240630_20240712.geo.cc.tif",
      frameId: "062D_06031_131313",
      pair: "20240630_20240712",
      track: 62,
      orbitDir: "DESCENDING",
      productType: "相干图",
      nativeProductType: "GEOCODED_COHERENCE_GEOTIFF",
      expectedTitle: "062D_06031_131313",
      expectedSuffix: "cc.tif",
      expectedPairDates: "2024-06-30 → 2024-07-12",
      expectedDirRegex: /降轨|Descending/,
      expectedPath: "Path 62",
    },
    {
      sceneId: "LiCSAR_128A_05969_131313_20240618_20240630_diff_pha",
      fileName: "LiCSAR_128A_05969_131313_bb772b242895c9528d2b8f1a6c_20240618_20240630.geo.diff_pha.tif",
      frameId: "128A_05969_131313",
      pair: "20240618_20240630",
      track: 128,
      orbitDir: "ASCENDING",
      productType: "缠绕相位",
      nativeProductType: "GEOCODED_WRAPPED_PHA_GEOTIFF",
      expectedTitle: "128A_05969_131313",
      expectedSuffix: "diff_pha.tif",
      expectedPairDates: "2024-06-18 → 2024-06-30",
      expectedDirRegex: /升轨|Ascending/,
      expectedPath: "Path 128",
    },
  ];

  const renderedSignatures = new Set<string>();
  for (const item of chengduPairs) {
    const row: SceneRow = {
      scene_id: item.sceneId,
      file_name: item.fileName,
      dataset: "science.comet.licsar.v1",
      platform: "Sentinel-1",
      product_type: item.productType,
      beam_mode: "IW",
      polarization: "",
      acquisition_datetime: "2024-07-12T00:00:00Z",
      absolute_orbit: null,
      relative_orbit: item.track,
      path: item.track,
      frame: null,
      orbit_direction: item.orbitDir,
      has_url: true,
      native_metadata: {
        id: item.sceneId,
        title: item.fileName,
        frame_id: item.frameId,
        pair: item.pair,
        track: item.track,
        flight_direction: item.orbitDir,
        product_type: item.nativeProductType,
      },
    };
    const view = render(<CatalogResultRow scene={row} family="sar" />);
    const nameEl = view.getByTestId("product-name");
    assert.equal(nameEl.textContent, item.expectedTitle);
    assert.equal(nameEl.getAttribute("title"), item.fileName);
    assert.equal(nameEl.textContent?.includes("bb772b242895c9528d2b8f1a6c"), false);
    assert.equal(nameEl.textContent?.includes("eo.cc.tif"), false);
    assert.equal(nameEl.textContent?.includes(" .unw.tif"), false);

    const primaryMeta = view.getByTestId("row-meta-sar-primary").textContent ?? "";
    assert.ok(primaryMeta.includes(item.expectedPairDates), `expected pair dates ${item.expectedPairDates}, got ${primaryMeta}`);
    assert.match(primaryMeta, item.expectedDirRegex);
    assert.ok(primaryMeta.includes(item.expectedPath), `expected ${item.expectedPath}, got ${primaryMeta}`);
    assert.equal(primaryMeta.includes("00:00 UTC"), false);

    const secondaryMeta = view.getByTestId("row-meta-sar-secondary").textContent ?? "";
    assert.ok(secondaryMeta.includes(item.expectedSuffix), `expected suffix ${item.expectedSuffix}, got ${secondaryMeta}`);

    renderedSignatures.add(`${nameEl.textContent}|${primaryMeta}|${secondaryMeta}`);
    cleanup();
  }
  assert.equal(renderedSignatures.size, chengduPairs.length, "all four Chengdu LiCSAR cards must be visually distinct");
});

test("COMET-LiCSAR frame-level DEM (.geo.hgt.tif) renders Frame ID + hgt.tif + DEM without bogus dates", () => {
  const rawDemFile = "LiCSAR_062D_05831_131313_bb772b242895c9528d2b8f1a6c_062D_05831_131313.geo.hgt.tif";
  const demScene: SceneRow = {
    scene_id: "LiCSAR_062D_05831_131313",
    file_name: rawDemFile,
    dataset: "comet_licsar",
    platform: "Sentinel-1",
    product_type: "DEM",
    beam_mode: "IW",
    polarization: "",
    acquisition_datetime: "2024-07-12T00:00:00Z",
    absolute_orbit: null,
    relative_orbit: 62,
    path: 62,
    frame: null,
    orbit_direction: "DESCENDING",
    has_url: true,
    native_metadata: {
      id: "LiCSAR_062D_05831_131313",
      title: rawDemFile,
      frame_id: "062D_05831_131313",
      pair: null,
      track: 62,
      flight_direction: "DESCENDING",
      product_type: "GEOCODED_HGT_GEOTIFF",
    },
  };
  const view = render(<CatalogResultRow scene={demScene} family="sar" />);
  const nameEl = view.getByTestId("product-name");
  assert.equal(nameEl.textContent, "062D_05831_131313");
  assert.equal(nameEl.getAttribute("title"), rawDemFile);

  const primaryMeta = view.getByTestId("row-meta-sar-primary").textContent ?? "";
  assert.equal(primaryMeta.includes("2024-07-12"), false, "frame DEM must not display synthetic search end date");
  assert.equal(primaryMeta.includes("→"), false, "frame DEM must not display bogus pair arrow");
  assert.match(primaryMeta, /降轨|Descending/);
  assert.ok(primaryMeta.includes("Path 62"));

  const secondaryMeta = view.getByTestId("row-meta-sar-secondary").textContent ?? "";
  assert.ok(secondaryMeta.includes("DEM"));
  assert.ok(secondaryMeta.includes("hgt.tif"));
});

test("splitMiddleEllipsis preserves .geo.*.tif compound extensions with zero stray boundary whitespace", () => {
  const rawNames = [
    { name: "LiCSAR_062D_05831_131313_bb772b242895c9528d2b8f1a6c_20240606_20240712.geo.cc.tif", ext: ".geo.cc.tif" },
    { name: "LiCSAR_062D_05831_131313_bb772b242895c9528d2b8f1a6c_20240606_20240712.geo.unw.tif", ext: ".geo.unw.tif" },
    { name: "LiCSAR_062D_05831_131313_bb772b242895c9528d2b8f1a6c_20240606_20240712.geo.diff_pha.tif", ext: ".geo.diff_pha.tif" },
    { name: "LiCSAR_062D_05831_131313_bb772b242895c9528d2b8f1a6c_062D_05831_131313.geo.hgt.tif", ext: ".geo.hgt.tif" },
  ];
  for (const { name, ext } of rawNames) {
    const [head, tail] = splitMiddleEllipsis(name, 12);
    assert.equal(head + tail, name);
    assert.equal(tail, ext);
    assert.equal(/^\s/.test(tail), false, "tail must never start with whitespace");
    assert.equal(/\s$/.test(head), false, "head must never end with whitespace");
  }
  const [titleHead, titleTail] = splitMiddleEllipsis("062D_05831_131313 · diff_pha.tif", 12);
  assert.equal(titleHead + titleTail, "062D_05831_131313 · diff_pha.tif");
  assert.equal(/^\s/.test(titleTail), false);
  assert.equal(/\s$/.test(titleHead), false);
});

test("long Sentinel-2 optical and SAR filenames enforce overflow containment against preview/clip/download controls while keeping COMET-LiCSAR 17-char Frame ID untruncated", () => {
  const s2Granule = "S2B_MSIL2A_20261124T030031_N0513_R032_T50SNB_20261124T062550.SAFE";
  const opticalRow: SceneRow = {
    ...scene,
    scene_id: "S2B_OPT_LONG_OVERFLOW_TEST",
    file_name: s2Granule,
    platform: "Sentinel-2B",
    product_type: "S2MSI2A",
    provider: "microsoft.planetary-computer",
    dataset: "optical.sentinel-2.l2a",
    footprint_bbox: { west: 117.1, south: 31.6, east: 117.9, north: 32.2, crs: "EPSG:4326" },
    assets: [
      {
        role: "thumbnail",
        url: "https://planetarycomputer.microsoft.com/thumb.png",
        file_name: "thumb.png",
        media_type: "image/png",
        size_bytes: null,
      },
    ],
    native_metadata: { logical_dataset: "optical.sentinel-2.l2a" },
  };

  const optView = render(
    <CatalogResultRow
      scene={opticalRow}
      family="optical"
      canOpticalAoiClip
      onOpticalAoiClip={() => {}}
      onTogglePinPreview={() => {}}
      onRowAction={() => {}}
    />,
  );
  const optRowRoot = optView.container.querySelector("[data-scene-id]") as HTMLElement | null;
  assert.ok(optRowRoot !== null && optRowRoot.className.includes("@container"));
  const optName = optView.getByTestId("product-name");
  assert.equal(optName.className.includes("min-w-0"), true);
  assert.equal(optName.className.includes("flex-1"), true);
  assert.equal(optName.className.includes("overflow-hidden"), true);
  assert.equal(optName.className.includes("truncate"), false);
  const optTail = optName.querySelector("span.shrink-0");
  assert.ok(optTail !== null && optTail.textContent?.endsWith(".SAFE"));
  assert.equal(optTail.textContent.length <= 10, true, `expected compact optical suffix, got ${optTail.textContent}`);

  const actionsEl = optView.getByTestId("row-actions");
  assert.equal(actionsEl.className.includes("shrink-0"), true);
  const previewBtn = optView.getByTestId("row-preview-toggle");
  const infoBtn = optView.getByTestId("row-info-copy");
  const clipBtn = optView.getByTestId("btn-optical-aoi-clip-row");
  const dlBtn = optView.getByRole("button", { name: "下载" });
  for (const btn of [previewBtn, clipBtn, dlBtn]) {
    assert.equal(btn.className.includes("shrink-0"), true);
    assert.equal(btn.className.includes("whitespace-nowrap"), true);
  }
  for (const compactBtn of [previewBtn, clipBtn]) {
    assert.ok(compactBtn.getAttribute("aria-label"), "compact icon-only button must keep aria-label");
    assert.ok(compactBtn.getAttribute("title"), "compact icon-only button must keep title");
    const labelSpan = compactBtn.querySelector("span");
    assert.ok(labelSpan !== null && labelSpan.className.includes("hidden @[480px]:inline"));
  }
  assert.equal(infoBtn.className.includes("shrink-0"), true);
  cleanup();

  // Long SAR granule with preview toggle enforces identical containment
  const sarView = render(
    <CatalogResultRow
      scene={{
        ...scene,
        footprint_bbox: { west: 117.1, south: 31.6, east: 117.9, north: 32.2, crs: "EPSG:4326" },
        assets: [
          {
            role: "thumbnail",
            url: "https://datapool.asf.alaska.edu/thumb.png",
            file_name: "thumb.png",
            media_type: "image/png",
            size_bytes: null,
          },
        ],
      }}
      family="sar"
      onTogglePinPreview={() => {}}
      onRowAction={() => {}}
    />,
  );
  const sarName = sarView.getByTestId("product-name");
  assert.equal(sarName.className.includes("min-w-0"), true);
  assert.equal(sarName.className.includes("flex-1"), true);
  assert.equal(sarName.className.includes("overflow-hidden"), true);
  assert.equal(sarView.getByTestId("row-preview-toggle").className.includes("shrink-0"), true);
  cleanup();

  // COMET-LiCSAR 17-char Frame ID stays intact without middle-split while contained by overflow-hidden
  const licsarRow: SceneRow = {
    ...scene,
    scene_id: "LiCSAR_062D_05831_131313_20240606_20240712_unw",
    file_name: "LiCSAR_062D_05831_131313_bb772b242895c9528d2b8f1a6c_20240606_20240712.geo.unw.tif",
    dataset: "science.comet.licsar.v1",
    native_metadata: {
      frame_id: "062D_05831_131313",
      pair: "20240606_20240712",
      track: 62,
      flight_direction: "DESCENDING",
      product_type: "GEOCODED_UNW_GEOTIFF",
    },
  };
  const licsarView = render(<CatalogResultRow scene={licsarRow} family="sar" />);
  const licsarName = licsarView.getByTestId("product-name");
  assert.equal(licsarName.textContent, "062D_05831_131313");
  assert.equal(licsarName.className.includes("overflow-hidden"), true);
  assert.equal(licsarName.querySelector("span.shrink-0") === null, true);
});
