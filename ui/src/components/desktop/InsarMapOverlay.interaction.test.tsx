import "@/test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import fs from "node:fs";
import path from "node:path";
import { act, cleanup, fireEvent, render, waitFor } from "@testing-library/react";
import { InsarBurstColorbar } from "./InsarBurstColorbar";
import { InsarSyncedViewport } from "./InsarSyncedViewport";
import {
  buildInsarOverlayMarkerGeoJson,
  INSAR_MARKER_LABEL_STYLE,
  INSAR_MARKER_POINT_STYLES,
  InsarMapHudAndInspector,
} from "./InsarMapOverlay";
import {
  buildInsarMapOverlayFromLocalBurst,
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
    // Anchored at top-right via FloatingMapCard (never top-center)
    const dock = view.getByTestId("insar-map-hud-dock");
    assert.equal(dock.getAttribute("data-floating-anchor"), "top-right");
    assert.ok(!dock.className.includes("left-1/2"), "must not anchor at top-center");
    assert.ok(!dock.className.includes("-translate-x-1/2"), "must not translate-center");
    assert.ok(dock.querySelector("[data-floating-drag-handle='true']"), "must expose drag handle");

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

    // Collapsing switches card to compact slim pill with mini colorbar, hides slider AND hides belowCard inspector
    fireEvent.click(view.getByTestId("insar-map-collapse-btn"));
    assert.ok(view.getByTestId("insar-map-layer-card").className.includes("rounded-full"));
    assert.ok(view.queryByTestId("insar-map-mini-colorbar") !== null, "collapsed pill must show mini colorbar");
    assert.ok(view.queryByTestId("insar-map-visibility-btn") !== null, "collapsed pill must keep eye toggle");
    assert.ok(view.queryByTestId("insar-map-opacity-slider") === null);
    assert.equal(
      view.queryByTestId("insar-map-pixel-timeseries-svg"),
      null,
      "collapsed capsule must hide belowCard pixel inspector",
    );

    // Expanding restores slider and belowCard pixel inspector
    fireEvent.click(view.getByTestId("insar-map-collapse-btn"));
    assert.ok(view.queryByTestId("insar-map-opacity-slider") !== null);
    assert.ok(
      view.queryByTestId("insar-map-pixel-timeseries-svg") !== null,
      "expanding must restore belowCard pixel inspector",
    );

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
    assert.ok(cardText.includes("Rust L2 · TOPS D-InSAR"));
    assert.equal(cardText.includes("EOStage Rust L2 · TOPS D-InSAR"), false);
    assert.ok(cardText.includes("InSAR 形变图层") || cardText.includes("InSAR Displacement"));
    const headingSpan = view.getByTestId("insar-map-layer-card").querySelector("span.text-sp-accent");
    assert.equal(headingSpan?.className.includes("uppercase"), false);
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

test("Slice-2A M-1 & M-2: rust_local MintPy IPC guards, 2.0 mm / 1.0 rad colorbar lower-bound parity, and missing-layer effectiveLayer SSOT", () => {
  // 1) Colorbar & map overlay lower-bound parity with Rust (clip_mm >= 2.0, clip_rad >= 1.0).
  for (const rawP98 of [0, 0.2, 1.5]) {
    const built = buildInsarMapOverlayFromLocalBurst({
      projectId: "p1",
      title: "pair",
      workspaceDir: "/tmp/p1",
      pngDataUrl: "data:image/png;base64,AAAA",
      wgs84Bbox: [91.0, 33.0, 92.0, 34.0],
      p98AbsMm: rawP98,
    });
    assert.ok(built !== null);
    assert.equal(built.p98AbsMmYr, 2.0, `rawP98=${rawP98} must clamp to 2.0 mm`);

    const losView = render(
      React.createElement(InsarBurstColorbar, {
        mode: "los_mm",
        wavelengthM: 0.05546576,
        losClipAbsMm: rawP98,
      }),
    );
    assert.ok(losView.getByTestId("insar-burst-colorbar").textContent?.includes("-2.0"));
    assert.ok(losView.getByTestId("insar-burst-colorbar").textContent?.includes("+2.0"));
    assert.ok(losView.getByTestId("insar-burst-colorbar").textContent?.includes("P98"));
    losView.unmount();
    cleanup();

    const unwView = render(
      React.createElement(InsarBurstColorbar, {
        mode: "unwrapped",
        wavelengthM: 0.05546576,
        losClipAbsMm: rawP98,
      }),
    );
    assert.ok(unwView.getByTestId("insar-burst-colorbar").textContent?.includes("-1.0"));
    assert.ok(unwView.getByTestId("insar-burst-colorbar").textContent?.includes("+1.0"));
    unwView.unmount();
    cleanup();
  }

  // 2) InsarSyncedViewport keeps <img>, Tab aria-selected, and <InsarBurstColorbar> locked to effectiveLayer when a layer disappears.
  const makeReport = (includeLos: boolean) => ({
    node_id: "l2_local_coreg_ifg",
    layer: "l2_in_sar" as const,
    status: "pass" as const,
    stale_due_to_override: false,
    metrics: {
      wrapped_phase_preview_data_url: "data:image/png;base64,WPAA",
      coherence_preview_data_url: "data:image/png;base64,COHA",
      ...(includeLos ? { los_displacement_preview_data_url: "data:image/png;base64,LOSA" } : {}),
      mean_coherence: 0.53,
      los_p98_abs_mm: 20,
      radar_wavelength_m: 0.05546576,
    },
    warnings: [],
    evidence_paths: [],
  });

  const vp = render(
    React.createElement(InsarSyncedViewport, {
      activeNodeId: "l2_local_coreg_ifg",
      activeRecipeId: "sop_01_local_dinsar",
      localBurstQcReport: makeReport(true),
      compareMode: false,
      runs: [],
      selectedCompareRunIds: [],
      scenes: [],
      pairingNetwork: null,
      linkedStack: null,
      jobsPanelNode: null,
      hasResults: false,
      resultMeta: null,
      logs: [],
      workspaceDir: null,
      onOpenClassicStep: () => {},
    }),
  );
  try {
    fireEvent.click(vp.getByTestId("insar-burst-preview-los-btn"));
    assert.equal(vp.getByTestId("insar-burst-preview-img").getAttribute("data-layer"), "los_mm");
    assert.equal(vp.getByTestId("insar-burst-colorbar").getAttribute("data-mode"), "los_mm");

    // Re-render without los_mm (e.g., Goldstein/unwrap disabled or switched to older project).
    vp.rerender(
      React.createElement(InsarSyncedViewport, {
        activeNodeId: "l2_local_coreg_ifg",
        activeRecipeId: "sop_01_local_dinsar",
        localBurstQcReport: makeReport(false),
        compareMode: false,
        runs: [],
        selectedCompareRunIds: [],
        scenes: [],
        pairingNetwork: null,
        linkedStack: null,
        jobsPanelNode: null,
        hasResults: false,
        resultMeta: null,
        logs: [],
        workspaceDir: null,
        onOpenClassicStep: () => {},
      }),
    );
    assert.equal(vp.queryByTestId("insar-burst-preview-los-btn"), null);
    assert.equal(vp.getByTestId("insar-burst-preview-img").getAttribute("data-layer"), "phase");
    assert.equal(vp.getByTestId("insar-burst-colorbar").getAttribute("data-mode"), "phase");
    assert.equal(
      vp.getByTestId("insar-burst-preview-phase-btn").getAttribute("aria-selected"),
      "true",
    );
  } finally {
    vp.unmount();
    cleanup();
  }

  // 3) DesktopWorkbench blocks MintPy pixel-query and ref-apply IPC on rust_local overlays.
  const desktopSrc = fs.readFileSync(
    path.resolve(process.cwd(), "src/components/desktop/DesktopWorkbench.tsx"),
    "utf8",
  );
  assert.ok(desktopSrc.includes('setInsarMapInspectMode(isSinglePairLocal ? "off" : "query")'));
  const queryIdx = desktopSrc.indexOf("const queryInsarMapPixel = useCallback");
  const querySlice = desktopSrc.slice(queryIdx, queryIdx + 500);
  assert.ok(querySlice.includes('layer.provenance.sourceKind === "rust_local"'));
  const clickIdx = desktopSrc.indexOf("const handleInsarMapInspectClick = useCallback");
  const clickSlice = desktopSrc.slice(clickIdx, clickIdx + 400);
  assert.ok(clickSlice.includes('insarMapOverlay.provenance.sourceKind === "rust_local"'));
  const applyIdx = desktopSrc.indexOf("const handleInsarMapApplyFullRef = useCallback");
  const applySlice = desktopSrc.slice(applyIdx, applyIdx + 400);
  assert.ok(applySlice.includes('insarMapOverlay.provenance.sourceKind === "rust_local"'));
});

test("MintPy velocity map HUD heading preserves exact InSAR casing without uppercase transform", () => {
  const src = fs.readFileSync(
    path.resolve(process.cwd(), "src/components/desktop/InsarMapOverlay.tsx"),
    "utf8",
  );
  assert.ok(!src.includes("shrink-0 uppercase"), "mapLayerHeading must not force INSAR uppercase");
});

test("R2-3: wrapped_phase and coherence local overlays render honest non-LOS colorbars and captions", () => {
  const phaseLayer: InsarMapOverlayLayer = {
    ...SAMPLE_LAYER,
    id: "insar-burst:p1:wrapped_phase",
    title: "Dingri · Wrapped Phase (rad)",
    unit: "rad",
    layerKind: "wrapped_phase",
    p98AbsMmYr: Math.PI,
    provenance: {
      ...SAMPLE_LAYER.provenance,
      sourceKind: "rust_local",
      engine: "EOStage Rust L2",
      algorithm: "TOPS D-InSAR + QGFF",
    },
  };
  const phaseView = render(
    <InsarMapHudAndInspector
      layer={phaseLayer}
      providerCrs="WGS84"
      inspectMode="off"
      pixelLoading={false}
      pixelError={null}
      pixelData={null}
    />,
  );
  try {
    assert.equal(
      phaseView.getByTestId("insar-map-colorbar").getAttribute("data-layer-kind"),
      "wrapped_phase",
    );
    assert.ok(phaseView.container.textContent?.includes("-π"));
    assert.ok(phaseView.container.textContent?.includes("0 rad"));
    assert.ok(phaseView.container.textContent?.includes("+π"));
    assert.ok(phaseView.getByTestId("insar-map-single-pair-caption").textContent?.includes("2.77 cm"));
    assert.ok(!phaseView.container.textContent?.includes("±20"));
  } finally {
    phaseView.unmount();
    cleanup();
  }

  const cohLayer: InsarMapOverlayLayer = {
    ...SAMPLE_LAYER,
    id: "insar-burst:p1:coherence",
    title: "Dingri · Coherence",
    unit: "",
    layerKind: "coherence",
    p98AbsMmYr: 1.0,
    provenance: {
      ...SAMPLE_LAYER.provenance,
      sourceKind: "rust_local",
      engine: "EOStage Rust L2",
      algorithm: "TOPS D-InSAR + QGFF",
    },
  };
  const cohView = render(
    <InsarMapHudAndInspector
      layer={cohLayer}
      providerCrs="WGS84"
      inspectMode="off"
      pixelLoading={false}
      pixelError={null}
      pixelData={null}
    />,
  );
  try {
    assert.equal(
      cohView.getByTestId("insar-map-colorbar").getAttribute("data-layer-kind"),
      "coherence",
    );
    assert.ok(cohView.container.textContent?.includes("0.0"));
    assert.ok(cohView.container.textContent?.includes("0.5"));
    assert.ok(cohView.container.textContent?.includes("1.0"));
    assert.ok(!cohView.container.textContent?.includes("mm"));
  } finally {
    cohView.unmount();
    cleanup();
  }
});

test("R3-4: Twilight shifted and Viridis CSS gradients match preview.rs exact RGB stops", async () => {
  const { TWILIGHT_SHIFTED_LEGEND_GRADIENT, VIRIDIS_LEGEND_GRADIENT } = await import(
    "@/lib/insarMintpyPlot"
  );
  // Exact 0-point (50% stop) from crates/insar-burst-l2/src/preview.rs twilight_shifted_rgb.
  assert.ok(TWILIGHT_SHIFTED_LEGEND_GRADIENT.includes("rgb(226, 217, 226) 50%"));
  assert.ok(TWILIGHT_SHIFTED_LEGEND_GRADIENT.includes("rgb(47, 20, 54) 0%"));
  assert.ok(TWILIGHT_SHIFTED_LEGEND_GRADIENT.includes("rgb(47, 20, 54) 100%"));
  // Exact endpoints and midpoint from crates/insar-burst-l2/src/preview.rs viridis_rgb.
  assert.ok(VIRIDIS_LEGEND_GRADIENT.includes("rgb(68, 1, 84) 0%"));
  assert.ok(VIRIDIS_LEGEND_GRADIENT.includes("rgb(38, 130, 142) 50%"));
  assert.ok(VIRIDIS_LEGEND_GRADIENT.includes("rgb(253, 231, 37) 100%"));
});

test("InsarMapHudAndInspector exposes one-click QGIS export without any MDOW hillshade controls", async () => {
  const revealedPaths: string[] = [];
  const invokedCmds: Array<{ cmd: string; payload: Record<string, unknown> }> = [];
  let mintpyExportCalls = 0;

  const view = render(
    React.createElement(InsarMapHudAndInspector, {
      layer: SAMPLE_LAYER,
      providerCrs: "WGS84",
      inspectMode: "query",
      pixelData: null,
      queryingPixel: false,
      inspectError: null,
      compareReferenceLalo: null,
      fitModel: "linear",
      applyingFullRef: false,
      mintpyExporter: async (req) => {
        mintpyExportCalls += 1;
        return { output_path: req.output_path };
      },
      qgisInvoker: async <T,>(cmd: string, payload: Record<string, unknown>) => {
        invokedCmds.push({ cmd, payload });
        return {
          qgz_path: "/tmp/mintpy_hefei/exports/hyp3_basic_eostage-sbas-hefei.qgz",
          output_dir: "/tmp/mintpy_hefei/exports",
          deformation_qml_rel: "styles/velocity_mm_yr.qml",
          included_layers: ["velocity_mm_yr", "reference_point"],
          deformation_v_max: 45.0,
        } as unknown as T;
      },
      onRevealExportPath: async (p) => {
        revealedPaths.push(p);
        return { ok: true };
      },
    }),
  );

  try {
    // Must NOT expose any MDOW hillshade toggle or error chrome
    assert.equal(view.queryByTestId("insar-map-mdow-toggle-btn"), null);
    assert.equal(view.queryByTestId("insar-map-mdow-error"), null);

    const exportBtn = view.getByTestId("insar-map-qgis-export-btn") as HTMLButtonElement;
    assert.equal(exportBtn.disabled, false);

    fireEvent.click(exportBtn);

    await waitFor(() => {
      assert.ok(view.queryByTestId("insar-map-qgis-export-card") !== null);
    });

    assert.equal(mintpyExportCalls, 1);
    assert.equal(invokedCmds.length, 1);
    assert.equal(invokedCmds[0].cmd, "export_insar_qgis_project");
    assert.equal(
      view.getByTestId("insar-map-qgis-export-path").textContent,
      "hyp3_basic_eostage-sbas-hefei.qgz",
    );

    fireEvent.click(view.getByTestId("insar-map-qgis-reveal-btn"));
    await waitFor(() => {
      assert.deepEqual(revealedPaths, [
        "/tmp/mintpy_hefei/exports/hyp3_basic_eostage-sbas-hefei.qgz",
      ]);
    });

    fireEvent.click(view.getByTestId("insar-map-qgis-card-dismiss-btn"));
    assert.equal(view.queryByTestId("insar-map-qgis-export-card"), null);
  } finally {
    view.unmount();
    cleanup();
  }
});

test("InsarMapHudAndInspector disables QGIS export on auxiliary layers, retries errors, and isolates layer switches", async () => {
  const phaseLayer: InsarMapOverlayLayer = {
    ...SAMPLE_LAYER,
    id: "insar-burst:p1:wrapped_phase",
    layerKind: "wrapped_phase",
    unit: "rad",
    provenance: { ...SAMPLE_LAYER.provenance, sourceKind: "rust_local" },
  };
  const auxView = render(
    React.createElement(InsarMapHudAndInspector, {
      layer: phaseLayer,
      providerCrs: "WGS84",
      inspectMode: "off",
      pixelData: null,
      queryingPixel: false,
      inspectError: null,
      compareReferenceLalo: null,
      fitModel: "linear",
      applyingFullRef: false,
    }),
  );
  try {
    const btn = auxView.getByTestId("insar-map-qgis-export-btn") as HTMLButtonElement;
    assert.equal(btn.disabled, true);
    assert.ok(Boolean(btn.getAttribute("title")));
  } finally {
    auxView.unmount();
    cleanup();
  }

  // Error + retry + stale layer-switch isolation
  let attempt = 0;
  let resolveSlow!: (val: unknown) => void;
  const view = render(
    React.createElement(InsarMapHudAndInspector, {
      layer: SAMPLE_LAYER,
      providerCrs: "WGS84",
      inspectMode: "query",
      pixelData: null,
      queryingPixel: false,
      inspectError: null,
      compareReferenceLalo: null,
      fitModel: "linear",
      applyingFullRef: false,
      mintpyExporter: async (req) => ({ output_path: req.output_path }),
      qgisInvoker: async <T,>() => {
        attempt += 1;
        if (attempt === 1) {
          throw new Error("Disk full");
        }
        return (await new Promise((resolve) => {
          resolveSlow = resolve;
        })) as T;
      },
    }),
  );

  try {
    fireEvent.click(view.getByTestId("insar-map-qgis-export-btn"));
    await waitFor(() => {
      assert.ok(view.queryByTestId("insar-map-qgis-error") !== null);
    });
    assert.ok(view.getByTestId("insar-map-qgis-error").textContent?.includes("Disk full"));

    // Retry starts second export; switch layer before it resolves
    fireEvent.click(view.getByTestId("insar-map-qgis-retry-btn"));
    await waitFor(() => {
      assert.equal(attempt, 2);
    });

    view.rerender(
      React.createElement(InsarMapHudAndInspector, {
        layer: { ...SAMPLE_LAYER, id: "insar-vel:other:99999999", title: "other-stack" },
        providerCrs: "WGS84",
        inspectMode: "query",
        pixelData: null,
        queryingPixel: false,
        inspectError: null,
        compareReferenceLalo: null,
        fitModel: "linear",
        applyingFullRef: false,
      }),
    );

    await act(async () => {
      resolveSlow({
        qgz_path: "/tmp/stale.qgz",
        output_dir: "/tmp",
        deformation_qml_rel: "styles/velocity_mm_yr.qml",
        included_layers: ["velocity_mm_yr"],
        deformation_v_max: 45.0,
      });
      await Promise.resolve();
    });

    assert.equal(
      view.queryByTestId("insar-map-qgis-export-card"),
      null,
      "stale QGIS export response from previous layer must be discarded",
    );
  } finally {
    view.unmount();
    cleanup();
  }
});

test("Crameri R2-P1-1 & R2-P1-2: InsarBurstColorbar polarity (0% #7e1700 -> 100% #033198), auxiliary map legends (romaO/oslo), and los_robust_clip_abs_mm preference", async () => {
  const { ROMA_LEGEND_GRADIENT, ROMAO_LEGEND_GRADIENT, OSLO_LEGEND_GRADIENT } = await import(
    "../../lib/insarMintpyPlot.ts"
  );
  const toJsdomCss = (grad: string) =>
    grad.replace(/#([0-9a-f]{6})/gi, (_, hex: string) => {
      const r = Number.parseInt(hex.slice(0, 2), 16);
      const g = Number.parseInt(hex.slice(2, 4), 16);
      const b = Number.parseInt(hex.slice(4, 6), 16);
      return `rgb(${r}, ${g}, ${b})`;
    });

  assert.ok(
    ROMA_LEGEND_GRADIENT.includes("#7e1700 0%") && ROMA_LEGEND_GRADIENT.includes("#033198 100%"),
    "ROMA_LEGEND_GRADIENT must map 0% subsidence warm red (#7e1700) to 100% uplift cool blue (#033198)",
  );

  // 1) InsarBurstColorbar los_mm & unwrapped polarity + phase/filtered (romaO) + coherence (oslo)
  const modeCases: Array<{
    mode: "los_mm" | "unwrapped" | "phase" | "filtered" | "coherence";
    expectedGradient: string;
    leftRgb: string;
    rightRgb: string;
  }> = [
    {
      mode: "los_mm",
      expectedGradient: ROMA_LEGEND_GRADIENT,
      leftRgb: "rgb(126, 23, 0) 0%",
      rightRgb: "rgb(3, 49, 152) 100%",
    },
    {
      mode: "unwrapped",
      expectedGradient: ROMA_LEGEND_GRADIENT,
      leftRgb: "rgb(126, 23, 0) 0%",
      rightRgb: "rgb(3, 49, 152) 100%",
    },
    {
      mode: "phase",
      expectedGradient: ROMAO_LEGEND_GRADIENT,
      leftRgb: "rgb(115, 57, 87) 0%",
      rightRgb: "rgb(114, 57, 89) 100%",
    },
    {
      mode: "filtered",
      expectedGradient: ROMAO_LEGEND_GRADIENT,
      leftRgb: "rgb(115, 57, 87) 0%",
      rightRgb: "rgb(114, 57, 89) 100%",
    },
    {
      mode: "coherence",
      expectedGradient: OSLO_LEGEND_GRADIENT,
      leftRgb: "rgb(1, 1, 1) 0%",
      rightRgb: "rgb(255, 255, 255) 100%",
    },
  ];
  for (const tc of modeCases) {
    const view = render(
      React.createElement(InsarBurstColorbar, {
        mode: tc.mode,
        wavelengthM: 0.05546576,
        losClipAbsMm: 12.5,
      }),
    );
    try {
      const bar = view.getByTestId("insar-burst-colorbar").querySelector("[aria-hidden='true']") as HTMLElement | null;
      assert.ok(bar !== null, `gradient bar missing for mode=${tc.mode}`);
      const bg = bar.style.background;
      assert.equal(bg, toJsdomCss(tc.expectedGradient), `mode=${tc.mode} must use Crameri SSOT gradient`);
      assert.ok(bg.includes(tc.leftRgb), `mode=${tc.mode} left stop must be ${tc.leftRgb}`);
      assert.ok(bg.includes(tc.rightRgb), `mode=${tc.mode} right stop must be ${tc.rightRgb}`);
      assert.ok(!bg.includes("rgb(5, 48, 97)"), `mode=${tc.mode} must not use inverted legacy RdBu_r`);
      if (tc.mode === "los_mm") {
        const captionText = view.getByTestId("insar-burst-colorbar").textContent ?? "";
        assert.ok(
          captionText.includes("红 = 远离视线 / 沉降") && captionText.includes("蓝 = 靠近视线 / 抬升"),
          `los_mm caption must match Crameri roma polarity (red=away/subsidence, blue=toward/uplift), got: ${captionText}`,
        );
      }
    } finally {
      view.unmount();
      cleanup();
    }
  }

  // 2) InsarMapOverlay auxiliary layers use romaO (wrapped_phase) and oslo (coherence)
  for (const aux of [
    { layerKind: "wrapped_phase" as const, expected: ROMAO_LEGEND_GRADIENT },
    { layerKind: "coherence" as const, expected: OSLO_LEGEND_GRADIENT },
  ]) {
    const auxLayer = buildInsarMapOverlayFromLocalBurst({
      projectId: "p-aux",
      title: `aux-${aux.layerKind}`,
      workspaceDir: "/tmp/p-aux",
      pngDataUrl: "data:image/png;base64,AAAA",
      wgs84Bbox: [91.0, 33.0, 92.0, 34.0],
      layerKind: aux.layerKind,
    });
    assert.ok(auxLayer !== null);
    const view = render(
      React.createElement(InsarMapHudAndInspector, {
        layer: auxLayer,
        providerCrs: "WGS84",
        inspectMode: "query",
        pixelData: null,
        queryingPixel: false,
        inspectError: null,
        compareReferenceLalo: null,
        fitModel: "linear",
        applyingFullRef: false,
      }),
    );
    try {
      const cb = view.getByTestId("insar-map-colorbar");
      assert.equal(cb.style.background, toJsdomCss(aux.expected));
    } finally {
      view.unmount();
      cleanup();
    }
  }

  // 3) InsarSyncedViewport prefers los_robust_clip_abs_mm over los_p98_abs_mm
  const vp = render(
    React.createElement(InsarSyncedViewport, {
      activeNodeId: "l2_local_unwrap",
      activeRecipeId: "sop_01_local_dinsar",
      localBurstQcReport: {
        node_id: "l2_local_unwrap",
        layer: "l2_in_sar",
        status: "pass",
        stale_due_to_override: false,
        metrics: {
          los_displacement_preview_data_url: "data:image/png;base64,LOSA",
          los_p98_abs_mm: 24.0,
          los_robust_clip_abs_mm: 9.5,
          radar_wavelength_m: 0.05546576,
        },
        warnings: [],
        evidence_paths: [],
      },
      compareMode: false,
      runs: [],
      selectedCompareRunIds: [],
      scenes: [],
      pairingNetwork: null,
      linkedStack: null,
      jobsPanelNode: null,
      hasResults: false,
      resultMeta: null,
      logs: [],
      workspaceDir: null,
      onOpenClassicStep: () => {},
    }),
  );
  try {
    const text = vp.getByTestId("insar-burst-colorbar").textContent ?? "";
    assert.ok(text.includes("-9.5") && text.includes("+9.5"), `expected ±9.5 from los_robust_clip_abs_mm, got: ${text}`);
  } finally {
    vp.unmount();
    cleanup();
  }
});

test("Carbon R1 P1-1: InsarMapOverlay renders real [vmin, vmax] endpoints for all-negative and sequential asymmetric ranges without fake symmetric bounds or center 0", () => {
  // 1) All-negative asymmetric range [-80, -10] with diverging roma
  const negLayer: InsarMapOverlayLayer = {
    ...SAMPLE_LAYER,
    colormap: "roma",
    stretchMode: "asymmetric",
    vminMmYr: -80,
    vmaxMmYr: -10,
    p98AbsMmYr: 80,
  };
  const negView = render(
    React.createElement(InsarMapHudAndInspector, {
      layer: negLayer,
      providerCrs: "WGS84",
      inspectMode: "off",
      pixelData: null,
      queryingPixel: false,
      inspectError: null,
      compareReferenceLalo: null,
      fitModel: "linear",
      applyingFullRef: false,
    }),
  );
  try {
    const cardText = negView.getByTestId("insar-map-layer-card").textContent ?? "";
    assert.ok(cardText.includes("-80.0"), `expected -80.0 endpoint, got: ${cardText}`);
    assert.ok(cardText.includes("-10.0"), `expected -10.0 endpoint, got: ${cardText}`);
    assert.equal(cardText.includes("+80.0"), false, "must NOT fabricate symmetric +80.0 bound");
    assert.equal(negView.queryByTestId("insar-map-colorbar-zero-tick"), null, "must NOT render 0 tick for all-negative interval");
    assert.equal(negView.queryByTestId("insar-map-colorbar-zero-marker"), null);
    assert.equal(negView.queryByTestId("insar-map-colorbar-polarity-caption"), null, "must NOT render signed polarity caption for all-negative interval");
    assert.equal(cardText.includes("Subsidence") || cardText.includes("沉降"), false);
    assert.equal(cardText.includes("Uplift") || cardText.includes("抬升"), false);
  } finally {
    negView.unmount();
    cleanup();
  }

  // 1b) All-positive asymmetric range [5, 20] with diverging roma must also suppress signed polarity captions
  const posLayer: InsarMapOverlayLayer = {
    ...SAMPLE_LAYER,
    colormap: "roma",
    stretchMode: "asymmetric",
    vminMmYr: 5,
    vmaxMmYr: 20,
    p98AbsMmYr: 20,
  };
  const posView = render(
    React.createElement(InsarMapHudAndInspector, {
      layer: posLayer,
      providerCrs: "WGS84",
      inspectMode: "off",
      pixelData: null,
      queryingPixel: false,
      inspectError: null,
      compareReferenceLalo: null,
      fitModel: "linear",
      applyingFullRef: false,
    }),
  );
  try {
    const posText = posView.getByTestId("insar-map-layer-card").textContent ?? "";
    assert.ok(posText.includes("5.0") && posText.includes("20.0"));
    assert.equal(posView.queryByTestId("insar-map-colorbar-zero-tick"), null);
    assert.equal(posView.queryByTestId("insar-map-colorbar-polarity-caption"), null, "must NOT render signed polarity caption for all-positive interval");
    assert.equal(posText.includes("Subsidence") || posText.includes("沉降"), false);
    assert.equal(posText.includes("Uplift") || posText.includes("抬升"), false);
  } finally {
    posView.unmount();
    cleanup();
  }

  // 2) Sequential colormap batlow with cross-zero asymmetric range [-80, +15]
  const seqLayer: InsarMapOverlayLayer = {
    ...SAMPLE_LAYER,
    colormap: "batlow",
    stretchMode: "asymmetric",
    vminMmYr: -80,
    vmaxMmYr: 15,
    p98AbsMmYr: 80,
  };
  const seqView = render(
    React.createElement(InsarMapHudAndInspector, {
      layer: seqLayer,
      providerCrs: "WGS84",
      inspectMode: "off",
      pixelData: null,
      queryingPixel: false,
      inspectError: null,
      compareReferenceLalo: null,
      fitModel: "linear",
      applyingFullRef: false,
    }),
  );
  try {
    const cardText = seqView.getByTestId("insar-map-layer-card").textContent ?? "";
    assert.ok(cardText.includes("-80.0"), `expected -80.0 endpoint, got: ${cardText}`);
    assert.ok(cardText.includes("15.0"), `expected 15.0 endpoint, got: ${cardText}`);
    assert.equal(cardText.includes("+80.0"), false, "must NOT fabricate symmetric +80.0 bound");
    assert.equal(seqView.queryByTestId("insar-map-colorbar-zero-tick"), null, "sequential colormap must NOT render zero-anchored 0 tick");
  } finally {
    seqView.unmount();
    cleanup();
  }
});

test("Carbon R1 P2-1: QGIS export card displays asymmetric [vmin, vmax] range instead of ±-10.0", async () => {
  const asymLayer: InsarMapOverlayLayer = {
    ...SAMPLE_LAYER,
    deformationTifPath: "/tmp/mintpy_hefei/velocity.tif",
    colormap: "vik_r",
    stretchMode: "asymmetric",
    vminMmYr: -80,
    vmaxMmYr: -10,
    p98AbsMmYr: 80,
  };
  const view = render(
    React.createElement(InsarMapHudAndInspector, {
      layer: asymLayer,
      providerCrs: "WGS84",
      inspectMode: "off",
      pixelData: null,
      queryingPixel: false,
      inspectError: null,
      compareReferenceLalo: null,
      fitModel: "linear",
      applyingFullRef: false,
      qgisInvoker: async <T,>() =>
        ({
          package_dir: "/tmp/mintpy_hefei/exports/qgis",
          qgz_path: "/tmp/mintpy_hefei/exports/qgis/hefei.qgz",
          deformation_layer_rel: "layers/velocity.tif",
          deformation_qml_rel: "styles/velocity.qml",
          deformation_v_min: -80,
          deformation_v_max: -10,
          colormap_id: "vik_r",
          blend_mode: 6,
          included_layers: ["velocity"],
        }) as unknown as T,
    }),
  );
  try {
    fireEvent.click(view.getByTestId("insar-map-qgis-export-btn"));
    await waitFor(() => assert.ok(view.getByTestId("insar-map-qgis-export-card")));
    const metaText = view.getByTestId("insar-map-qgis-export-meta").textContent ?? "";
    assert.ok(metaText.includes("vik_r"), `expected colormap id vik_r, got: ${metaText}`);
    assert.ok(
      metaText.includes("量程") || metaText.includes("range") || metaText.includes("レンジ"),
      `expected range/量程/レンジ label, got: ${metaText}`,
    );
    assert.ok(metaText.includes("[-80.0, -10.0]"), `expected [-80.0, -10.0], got: ${metaText}`);
    assert.equal(metaText.includes("±-"), false, `must never render ±-, got: ${metaText}`);
  } finally {
    view.unmount();
    cleanup();
  }
});
