import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { waitFor } from "@testing-library/react";
import { setCurrentLocale } from "@/i18n";
import type { SceneRow } from "@/lib/bridge";
import { InsarProcessingPage } from "./InsarProcessingPage";
import { InsarMintpyResultPanel } from "./InsarMintpyResultPanel";

test.afterEach(() => {
  cleanup();
  setCurrentLocale("zh-CN");
  window.localStorage.clear();
  window.sessionStorage.clear();
});

function makeScene(id: string, date: string, bbox: [number, number, number, number]): SceneRow {
  return {
    scene_id: id,
    product_key: `ASF::SLC-BURST::${id}`,
    platform: "SENTINEL-1A",
    product_type: "SLC",
    processing_level: "BURST",
    beam_mode: "IW",
    polarization: "VV",
    acquisition_datetime: `${date}T00:00:00Z`,
    relative_orbit: 143,
    path: 143,
    frame: 526,
    orbit_direction: "DESCENDING",
    has_url: true,
    bbox,
    geometry: null,
    native_metadata: { perpendicularBaseline: 0 },
  } as unknown as SceneRow;
}

test("Phase 3: top horizontal stepper replaces left 240px rail and exposes direct Step 03 import CTA", async () => {
  const view = render(
    React.createElement(InsarProcessingPage, {
      scenes: [],
    }),
  );

  await waitFor(() => {
    assert.ok(view.getByTestId("insar-workflow-stepper"));
    assert.equal(view.queryByTestId("insar-workflow-sidebar"), null);
    assert.ok(view.getByTestId("insar-env-status-panel"));
    assert.ok(view.getByTestId("insar-compose-subview-plan"));
    assert.ok(view.getByTestId("insar-compose-subview-jobs"));
    assert.ok(view.getByTestId("insar-module-03-btn"));
    assert.ok(view.getByTestId("insar-module-04-btn"));
    assert.ok(view.getByTestId("insar-module-05-btn"));
  });

  // Direct import CTA in Step 01 empty state jumps straight to Step 03
  fireEvent.click(view.getByTestId("insar-empty-import-stack-btn"));
  await waitFor(() => {
    assert.ok(view.getByTestId("insar-module-03-view"));
    assert.equal(view.getByTestId("insar-module-03-btn").getAttribute("data-active"), "true");
  });
});

test("Phase 3: Step 01 switches cleanly between Baseline Network and embedded Scene Footprint Map", async () => {
  const view = render(
    React.createElement(InsarProcessingPage, {
      scenes: [
        makeScene("S1_143_IW2_20260101T000000_VV_AAAA-BURST", "2026-01-01", [-99.3, 19.2, -98.9, 19.6]),
        makeScene("S1_143_IW2_20260113T000000_VV_BBBB-BURST", "2026-01-13", [-99.28, 19.22, -98.88, 19.62]),
      ],
    }),
  );

  await waitFor(() => {
    assert.ok(view.getByTestId("insar-step01-view-network-btn"));
    assert.ok(view.getByTestId("insar-step01-view-map-btn"));
  });

  fireEvent.click(view.getByTestId("insar-step01-view-map-btn"));
  await waitFor(() => {
    const preview = view.getByTestId("insar-step01-map-preview");
    assert.ok(preview);
    // In jsdom (no WebGL), graceful fallback displays footprint count and bounds
    assert.equal(preview.getAttribute("data-fallback"), "no-webgl");
    assert.ok(preview.textContent?.includes("2"));
  });

  // Switch back to Baseline Network chart
  fireEvent.click(view.getByTestId("insar-step01-view-network-btn"));
  await waitFor(() => {
    assert.equal(view.queryByTestId("insar-step01-map-preview"), null);
  });
});

test("Phase 3: Step 05 exposes Map Overlay toggle and keeps push-to-map workbench CTA intact", async () => {
  let pushCalls = 0;
  const view = render(
    React.createElement(InsarMintpyResultPanel, {
      workspaceDir: "/tmp/mexico/mintpy",
      overview: {
        preview_png_data_url: "data:image/png;base64,iVBORw0KGgo=",
        map_overlay_png_data_url: "data:image/png;base64,iVBORw0KGgo=",
        map_overlay_bounds_latlon: [19.2, -99.3, 19.6, -98.9],
        reference_lat: 19.4,
        reference_lon: -99.1,
        shape: [100, 100],
        dates: ["20260101", "20260113"],
      },
      pixelData: null,
      correctionsReport: null,
      weatherReport: null,
      queryingPixel: false,
      applyingCorrections: false,
      checkingWeather: false,
      exportingFormat: null,
      deramp: "no",
      troposphere: "pyaps",
      topographicResidual: false,
      tempCohThreshold: "0.7",
      referenceLalo: "auto",
      referenceDate: "",
      fitModel: "linear",
      onChangeDeramp: () => {},
      onChangeTroposphere: () => {},
      onChangeTopographicResidual: () => {},
      onChangeTempCohThreshold: () => {},
      onChangeReferenceLalo: () => {},
      onChangeReferenceDate: () => {},
      onChangeFitModel: () => {},
      onPickPixel: () => {},
      onApplyCorrections: () => {},
      onCheckWeather: () => {},
      onExportFormat: () => {},
      onPushToMap: () => {
        pushCalls += 1;
      },
    }),
  );

  // Push-to-map button remains intact
  assert.ok(view.getByTestId("insar-push-to-map-btn"));
  fireEvent.click(view.getByTestId("insar-push-to-map-btn"));
  assert.equal(pushCalls, 1);

  // Toggle to Map Overlay preview
  fireEvent.click(view.getByTestId("insar-step05-view-map-btn"));
  await waitFor(() => {
    const preview = view.getByTestId("insar-step05-map-preview");
    assert.ok(preview);
    assert.ok(preview.textContent?.includes("19.4000"));
  });

  // Toggle back to static rate plot
  fireEvent.click(view.getByTestId("insar-step05-view-static-btn"));
  await waitFor(() => {
    assert.ok(view.getByTestId("insar-velocity-preview-img"));
  });
});
