import "@/test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { act, cleanup, fireEvent, render, waitFor } from "@testing-library/react";
import {
  buildInsarOverlayMarkerGeoJson,
  INSAR_MARKER_LABEL_STYLE,
  INSAR_MARKER_POINT_STYLES,
  InsarMapHudAndInspector,
} from "./InsarMapOverlay";
import {
  createInsarMapGenerationTracker,
  type InsarMapOverlayLayer,
} from "@/lib/insarMapOverlay";
import type { MintpyPixelData } from "./InsarMintpyResultPanel";

const SAMPLE_LAYER: InsarMapOverlayLayer = {
  id: "insar-vel:hefei:3d4a1f74",
  stackId: "hyp3:basic:eostage-sbas-hefei",
  title: "eostage-sbas-hefei",
  workspaceDir: "/tmp/mintpy_hefei",
  condaEnvPath: null,
  pngDataUrl: "data:image/png;base64,AAAA",
  boundsWgs84: { south: 31.6, west: 117.0, north: 32.0, east: 117.5 },
  nativeCrsEpsg: 32650,
  overlayCrs: "EPSG:3857",
  alignmentMode: "gdal_warp_epsg3857",
  alignmentError: {
    rms_m: 14.2,
    max_m: 29.8,
    pixel_size_m: 80,
    control_point_count: 25,
    roundtrip_exact_count: 25,
  },
  visible: true,
  opacity: 0.85,
  unit: "mm/yr",
  p98AbsMmYr: 45.0,
  minMmYr: -42.0,
  maxMmYr: 39.0,
  meanMmYr: 0.0,
  validPixelCount: 50000,
  referenceLat: 31.82,
  referenceLon: 117.22,
  referenceDate: "20260913",
  dates: ["20260913", "20260925", "20261007", "20261031"],
  provenance: {
    stackName: "eostage-sbas-hefei",
    sourceKind: "hyp3",
    engine: "MintPy",
    engineVersion: "1.6.1",
    gdalVersion: "3.9.2",
    algorithm: "SBAS",
    deramp: "linear",
    troposphere: "no",
    topographicResidual: "true",
    activeVelocityFile: "velocity_corrected.h5",
    timeseriesBaseSha8: "3d4a1f74",
    createdAt: "2026-11-28T00:00:00Z",
  },
};

const ZERO_PIXEL: MintpyPixelData = {
  status: "ok",
  row: 120,
  col: 240,
  lat: 31.82,
  lon: 117.22,
  reference_date: "20260913",
  reference_lat: 31.82,
  reference_lon: 117.22,
  compare_reference_applied: true,
  velocity_mm_yr: 0.0,
  velocity_std_mm_yr: 1.2,
  fitted_velocity_mm_yr: 0.0,
  temporal_coherence: 0.96,
  dem_height_m: 42.5,
  fit_model: "linear",
  fit_rms_mm: 0.0,
  dates: ["20260913", "20260925", "20261007", "20261031"],
  raw_mm: [0, 1.2, -0.5, 0.3],
  corrected_mm: [0, 0, 0, 0],
  fitted_mm: [0, 0, 0, 0],
  residual_mm: [0, 0, 0, 0],
};

test("InsarMapHudAndInspector anchors at top-center away from 4 corners, collapses to slim pill, and renders provenance & controls", () => {
  let opacityVal = 0.85;
  let toggledVis = 0;
  let located = 0;
  let removed = 0;
  let refSetCalls = 0;
  let refApplyCalls = 0;
  let refResetCalls = 0;
  let inspectMode: "off" | "query" | "pick_reference" = "query";
  let fitModel: "linear" | "linear_seasonal" = "linear";

  const view = render(
    React.createElement(InsarMapHudAndInspector, {
      layer: SAMPLE_LAYER,
      providerCrs: "GCJ-02",
      inspectMode,
      pixelData: ZERO_PIXEL,
      queryingPixel: false,
      inspectError: null,
      compareReferenceLalo: "31.820000,117.220000",
      fitModel,
      applyingFullRef: false,
      onLocateLayer: () => {
        located += 1;
      },
      onToggleVisibility: () => {
        toggledVis += 1;
      },
      onChangeOpacity: (v) => {
        opacityVal = v;
      },
      onChangeInspectMode: (m) => {
        inspectMode = m;
      },
      onChangeFitModel: (m) => {
        fitModel = m;
      },
      onRemoveLayer: () => {
        removed += 1;
      },
      onSetCompareReference: () => {
        refSetCalls += 1;
      },
      onApplyReferenceToFullMap: () => {
        refApplyCalls += 1;
      },
      onResetReference: () => {
        refResetCalls += 1;
      },
    }),
  );

  try {
    // Anchored at top-center, clear of all 4 reserved corners
    const dock = view.getByTestId("insar-map-hud-dock");
    assert.ok(dock.className.includes("top-2.5"));
    assert.ok(dock.className.includes("left-1/2"));
    assert.ok(!dock.className.includes("right-"));
    assert.ok(!dock.className.includes("bottom-"));

    // Alignment badge & GCJ-02 notice
    assert.ok(view.queryByTestId("insar-map-alignment-badge") !== null);
    assert.ok(view.queryByTestId("insar-map-gcj-notice") !== null);

    // Exact 0.00 mm/yr velocity readout and SVG curve
    const vel = view.getByTestId("insar-map-pixel-velocity");
    assert.ok(vel.textContent?.includes("0.00"));
    assert.ok(view.queryByTestId("insar-map-pixel-timeseries-svg") !== null);
    assert.ok(view.queryByTestId("insar-map-compare-ref-badge") !== null);

    // Controls trigger callbacks
    fireEvent.click(view.getByTestId("insar-map-locate-btn"));
    assert.equal(located, 1);

    fireEvent.click(view.getByTestId("insar-map-visibility-btn"));
    assert.equal(toggledVis, 1);

    fireEvent.change(view.getByTestId("insar-map-opacity-slider"), {
      target: { value: "60" },
    });
    assert.equal(opacityVal, 0.6);

    fireEvent.click(view.getByTestId("insar-map-pick-ref-btn"));
    assert.equal(inspectMode, "pick_reference");

    fireEvent.click(view.getByTestId("insar-map-fit-seasonal-btn"));
    assert.equal(fitModel, "linear_seasonal");

    fireEvent.click(view.getByTestId("insar-map-set-ref-btn"));
    assert.equal(refSetCalls, 1);

    fireEvent.click(view.getByTestId("insar-map-apply-ref-full-btn"));
    assert.equal(refApplyCalls, 1);

    fireEvent.click(view.getByTestId("insar-map-reset-ref-btn"));
    assert.equal(refResetCalls, 1);

    // Collapsing switches card to compact slim pill and hides slider
    fireEvent.click(view.getByTestId("insar-map-collapse-btn"));
    assert.ok(view.getByTestId("insar-map-layer-card").className.includes("rounded-full"));
    assert.ok(view.queryByTestId("insar-map-opacity-slider") === null);

    // Expanding restores slider
    fireEvent.click(view.getByTestId("insar-map-collapse-btn"));
    assert.ok(view.queryByTestId("insar-map-opacity-slider") !== null);

    fireEvent.click(view.getByTestId("insar-map-remove-btn"));
    assert.equal(removed, 1);
  } finally {
    view.unmount();
    cleanup();
  }
});

test("InsarMapHudAndInspector renders out_of_bounds, masked_nodata, loading, and error states distinctly", () => {
  const view = render(
    React.createElement(InsarMapHudAndInspector, {
      layer: SAMPLE_LAYER,
      providerCrs: "WGS84",
      inspectMode: "query",
      pixelData: { status: "out_of_bounds" },
      queryingPixel: false,
      inspectError: null,
      compareReferenceLalo: null,
      fitModel: "linear",
      applyingFullRef: false,
    }),
  );

  try {
    assert.ok(view.queryByTestId("insar-map-gcj-notice") === null);
    assert.ok(view.queryByTestId("insar-map-query-oob") !== null);
    assert.ok(view.queryByTestId("insar-map-query-masked") === null);

    view.rerender(
      React.createElement(InsarMapHudAndInspector, {
        layer: SAMPLE_LAYER,
        providerCrs: "WGS84",
        inspectMode: "query",
        pixelData: { status: "masked_nodata", row: 12, col: 34 },
        queryingPixel: false,
        inspectError: null,
        compareReferenceLalo: null,
        fitModel: "linear",
        applyingFullRef: false,
      }),
    );
    assert.ok(view.queryByTestId("insar-map-query-masked") !== null);
    assert.ok(view.getByTestId("insar-map-query-masked").textContent?.includes("(12, 34)"));

    view.rerender(
      React.createElement(InsarMapHudAndInspector, {
        layer: SAMPLE_LAYER,
        providerCrs: "WGS84",
        inspectMode: "query",
        pixelData: null,
        queryingPixel: true,
        inspectError: "MintPy worker timeout",
        compareReferenceLalo: null,
        fitModel: "linear",
        applyingFullRef: false,
      }),
    );
    assert.ok(view.queryByTestId("insar-map-query-loading") !== null);
    assert.ok(view.queryByTestId("insar-map-query-error") !== null);
    assert.ok(
      view.getByTestId("insar-map-query-error").textContent?.includes("MintPy worker timeout"),
    );
  } finally {
    view.unmount();
    cleanup();
  }
});

test("Full-map reference apply clears applyingFullRef after follow-up pixel refresh and survives mid-flight pixel queries", async () => {
  let resolveApply!: () => void;
  let resolveOverview!: () => void;
  let resolveMidPixel!: (px: MintpyPixelData) => void;
  let resolveFinalPixel!: (px: MintpyPixelData) => void;
  let pixelQueryCount = 0;

  function Harness() {
    const trackerRef = React.useRef(createInsarMapGenerationTracker());
    const [layer, setLayer] = React.useState<InsarMapOverlayLayer | null>(SAMPLE_LAYER);
    const [pixelData, setPixelData] = React.useState<MintpyPixelData | null>(ZERO_PIXEL);
    const [applyingFullRef, setApplyingFullRef] = React.useState(false);

    const runPixelQuery = React.useCallback(async () => {
      const token = trackerRef.current.beginPixelQuery();
      pixelQueryCount += 1;
      const callNum = pixelQueryCount;
      const px = await new Promise<MintpyPixelData>((resolve) => {
        if (callNum === 1) resolveMidPixel = resolve;
        else resolveFinalPixel = resolve;
      });
      if (!trackerRef.current.isPixelQueryCurrent(token)) return;
      setPixelData(px);
    }, []);

    const handleApplyFullRef = React.useCallback(async () => {
      const refToken = trackerRef.current.beginRefApply();
      setApplyingFullRef(true);
      try {
        await new Promise<void>((resolve) => {
          resolveApply = resolve;
        });
        if (!trackerRef.current.isRefApplyCurrent(refToken)) return;
        await new Promise<void>((resolve) => {
          resolveOverview = resolve;
        });
        if (!trackerRef.current.isRefApplyCurrent(refToken)) return;
        setLayer((prev) => (prev ? { ...prev, id: "insar-vel:hefei:refreshed" } : null));
        await runPixelQuery();
      } finally {
        if (trackerRef.current.isRefApplyCurrent(refToken)) {
          setApplyingFullRef(false);
        }
      }
    }, [runPixelQuery]);

    return React.createElement(
      "div",
      null,
      React.createElement("button", {
        type: "button",
        "data-testid": "trigger-mid-pixel-query",
        onClick: () => void runPixelQuery(),
      }),
      React.createElement(InsarMapHudAndInspector, {
        layer,
        providerCrs: "WGS84",
        inspectMode: "query",
        pixelData,
        queryingPixel: false,
        inspectError: null,
        compareReferenceLalo: null,
        fitModel: "linear",
        applyingFullRef,
        onApplyReferenceToFullMap: () => void handleApplyFullRef(),
      }),
    );
  }

  const view = render(React.createElement(Harness));
  try {
    const applyBtn = view.getByTestId("insar-map-apply-ref-full-btn") as HTMLButtonElement;
    assert.equal(applyBtn.disabled, false);

    // Start full-map reference apply
    fireEvent.click(applyBtn);
    assert.equal(applyBtn.disabled, true);

    // Trigger an ordinary pixel query while applyCorrections is in-flight
    fireEvent.click(view.getByTestId("trigger-mid-pixel-query"));

    // Resolve applyCorrections + overview refresh
    await act(async () => {
      resolveApply();
      await Promise.resolve();
    });
    await act(async () => {
      resolveOverview();
      await Promise.resolve();
    });

    // Stale mid-flight pixel query resolves late; follow-up pixel refresh resolves
    await act(async () => {
      resolveMidPixel({ ...ZERO_PIXEL, velocity_mm_yr: 99.9 });
      resolveFinalPixel({ ...ZERO_PIXEL, velocity_mm_yr: -1.25 });
      await Promise.resolve();
    });

    // Apply button MUST be re-enabled (applyingFullRef === false) and latest pixel velocity shown
    await waitFor(() => {
      assert.equal(
        (view.getByTestId("insar-map-apply-ref-full-btn") as HTMLButtonElement).disabled,
        false,
      );
    });
    assert.ok(view.getByTestId("insar-map-pixel-velocity").textContent?.includes("-1.25"));
  } finally {
    view.unmount();
    cleanup();
  }
});

test("InSAR overlay markers keep the reference star and queried pixel visually distinct", () => {
  const markers = buildInsarOverlayMarkerGeoJson(SAMPLE_LAYER, ZERO_PIXEL);
  assert.ok(markers, "visible layer with reference + queried pixel emits markers");
  const features = (markers as { features: Array<Record<string, any>> }).features;
  assert.deepEqual(
    features.map((feature) => feature.properties.kind),
    ["insar_reference", "insar_pixel"],
  );
  assert.equal(features[0]!.properties.label, "Ref \u2605");
  assert.deepEqual(features[0]!.geometry.coordinates, [117.22, 31.82]);

  const reference = INSAR_MARKER_POINT_STYLES.find((style) => style.kind === "insar_reference");
  const pixel = INSAR_MARKER_POINT_STYLES.find((style) => style.kind === "insar_pixel");
  assert.ok(reference && pixel, "both marker kinds carry an explicit point style");
  assert.notEqual(reference.color, pixel.color, "reference and pixel must not share a colour");
  assert.notEqual(reference.radius, pixel.radius, "reference and pixel must not share a radius");
  assert.deepEqual(INSAR_MARKER_LABEL_STYLE.kinds, ["insar_reference"]);
  assert.equal(INSAR_MARKER_LABEL_STYLE.field, "label");
});

test("Single-pair rust_local D-InSAR overlay shows honest displacement HUD and hides MintPy time-series actions", () => {
  const localLayer: InsarMapOverlayLayer = {
    ...SAMPLE_LAYER,
    id: "insar-los:nagqu:20261019_20261031",
    stackId: "local_burst:nagqu",
    title: "20261019_20261031_IW1",
    unit: "mm",
    p98AbsMmYr: 28.4,
    provenance: {
      ...SAMPLE_LAYER.provenance,
      sourceKind: "rust_local",
      engine: "EOStage Rust L2",
      algorithm: "TOPS D-InSAR",
      timeseriesBaseSha8: null,
    },
  };

  let located = 0;
  let removed = 0;
  let toggled = 0;
  let opacity = 0.85;

  const view = render(
    React.createElement(InsarMapHudAndInspector, {
      layer: localLayer,
      providerCrs: "WGS84",
      inspectMode: "off",
      pixelData: ZERO_PIXEL,
      queryingPixel: false,
      inspectError: null,
      compareReferenceLalo: null,
      fitModel: "linear",
      applyingFullRef: false,
      onLocateLayer: () => {
        located += 1;
      },
      onToggleVisibility: () => {
        toggled += 1;
      },
      onChangeOpacity: (v) => {
        opacity = v;
      },
      onRemoveLayer: () => {
        removed += 1;
      },
    }),
  );

  try {
    const cardText = view.getByTestId("insar-map-layer-card").textContent ?? "";
    assert.equal(cardText.includes("rust_local"), false);
    assert.ok(cardText.includes("本地 Rust L2") || cardText.includes("Local Rust L2"));
    assert.ok(cardText.includes("EOStage Rust L2 · TOPS D-InSAR"));
    assert.ok(cardText.includes("InSAR 形变图层") || cardText.includes("InSAR Displacement"));
    assert.ok(view.queryByTestId("insar-map-single-pair-caption") !== null);

    // MintPy multi-epoch controls and pixel curve inspector must stay hidden
    assert.equal(view.queryByTestId("insar-map-inspect-toggle"), null);
    assert.equal(view.queryByTestId("insar-map-pick-ref-btn"), null);
    assert.equal(view.queryByTestId("insar-map-pixel-timeseries-svg"), null);

    // Layer framing, visibility, opacity, and remove controls stay active
    fireEvent.click(view.getByTestId("insar-map-locate-btn"));
    fireEvent.click(view.getByTestId("insar-map-visibility-btn"));
    fireEvent.change(view.getByTestId("insar-map-opacity-slider"), { target: { value: "50" } });
    fireEvent.click(view.getByTestId("insar-map-remove-btn"));
    assert.equal(located, 1);
    assert.equal(toggled, 1);
    assert.equal(opacity, 0.5);
    assert.equal(removed, 1);
  } finally {
    view.unmount();
    cleanup();
  }
});
