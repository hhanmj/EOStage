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

test("Slice-2A M-1 & M-2: rust_local MintPy IPC guards, 1.0 mm/rad colorbar lower-bound parity, and missing-layer effectiveLayer SSOT", () => {
  // 1) Colorbar & map overlay lower-bound parity with Rust (clip_mm >= 1.0, clip_rad >= 1.0).
  for (const rawP98 of [0, 0.2]) {
    const built = buildInsarMapOverlayFromLocalBurst({
      projectId: "p1",
      title: "pair",
      workspaceDir: "/tmp/p1",
      pngDataUrl: "data:image/png;base64,AAAA",
      wgs84Bbox: [91.0, 33.0, 92.0, 34.0],
      p98AbsMm: rawP98,
    });
    assert.ok(built !== null);
    assert.equal(built.p98AbsMmYr, 1.0, `rawP98=${rawP98} must clamp to 1.0 mm`);

    const losView = render(
      React.createElement(InsarBurstColorbar, {
        mode: "los_mm",
        wavelengthM: 0.05546576,
        losClipAbsMm: rawP98,
      }),
    );
    assert.ok(losView.getByTestId("insar-burst-colorbar").textContent?.includes("-1.0"));
    assert.ok(losView.getByTestId("insar-burst-colorbar").textContent?.includes("+1.0"));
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

test("Slice I2-C: MDOW Hillshade toggle registers hillshade_mdow + sets Multiply blendMode, handles missing DEM, error retry, and restores normal on toggle off", async () => {
  const { getMapLayerRegistrySnapshot, resetMapLayerRegistryForTest, selectWorkspaceBucket } =
    await import("@/lib/mapLayers/mapLayerRegistry");
  const { getInsarMdowHillshadeLayerId } = await import("@/lib/insarMdowQgisActions");
  resetMapLayerRegistryForTest();

  const renderHud = (layer: InsarMapOverlayLayer, qgisInvoker?: any) =>
    render(
      <InsarMapHudAndInspector
        layer={layer}
        providerCrs="WGS84"
        workspaceId="manual"
        qgisInvoker={qgisInvoker}
        inspectMode="off"
        pixelData={null}
        queryingPixel={false}
        inspectError={null}
        compareReferenceLalo={null}
        fitModel="linear"
        applyingFullRef={false}
      />,
    );

  const noDemView = renderHud({ ...SAMPLE_LAYER, demPath: null });
  const disabledBtn = noDemView.getByTestId("insar-map-mdow-toggle-btn") as HTMLButtonElement;
  assert.equal(disabledBtn.disabled, true);
  assert.ok((disabledBtn.getAttribute("title") ?? "").length > 0);
  noDemView.unmount();
  cleanup();

  let callCount = 0;
  const invoker = async <T,>(command: string, args: Record<string, unknown>): Promise<T> => {
    assert.equal(command, "generate_mdow_hillshade");
    assert.equal((args.request as Record<string, unknown>).dem_path, "/tmp/mintpy_hefei/dem.tif");
    if (++callCount === 1) throw new Error("DEM projection mismatch");
    return {
      png_path: "/tmp/mintpy_hefei/exports/mdow.png",
      png_data_url: "data:image/png;base64,hillshade==",
      geotiff_path: "/tmp/mintpy_hefei/exports/mdow_hillshade.tif",
      wgs84_bbox: [117.0, 31.6, 117.5, 32.0],
      width: 512,
      height: 512,
      azimuths_deg: [225, 270, 315, 360],
      altitude_deg: 30,
      z_factor: 1.5,
    } as T;
  };

  const layerWithDem: InsarMapOverlayLayer = { ...SAMPLE_LAYER, demPath: "/tmp/mintpy_hefei/dem.tif" };
  const view = renderHud(layerWithDem, invoker);
  try {
    const mdowBtn = view.getByTestId("insar-map-mdow-toggle-btn") as HTMLButtonElement;
    assert.equal(mdowBtn.disabled, false);

    fireEvent.click(mdowBtn);
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-map-mdow-error").textContent?.includes("DEM projection mismatch"));
    });

    fireEvent.click(view.getByTestId("insar-map-mdow-retry-btn"));
    await waitFor(() => {
      assert.equal(mdowBtn.getAttribute("aria-pressed"), "true");
    });

    const ws = selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "manual");
    const hillshadeId = getInsarMdowHillshadeLayerId(layerWithDem.id);
    assert.equal(ws.layersById[hillshadeId]?.renderKind, "hillshade_mdow");
    assert.equal(ws.layersById[hillshadeId]?.anchorSlot, "raster_bottom");
    assert.equal(ws.layersById[layerWithDem.id]?.style.blendMode, "multiply");

    fireEvent.click(mdowBtn);
    await waitFor(() => {
      assert.equal(mdowBtn.getAttribute("aria-pressed"), "false");
    });
    const wsAfter = selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "manual");
    assert.equal(wsAfter.layersById[hillshadeId], undefined);
    assert.equal(wsAfter.layersById[layerWithDem.id]?.style.blendMode, "normal");
  } finally {
    view.unmount();
    cleanup();
    resetMapLayerRegistryForTest();
  }
});

test("Slice I2-C: Export QGIS (.qgz) invokes export_insar_qgis_project with symmetric vmax + active hillshade, supports retry and Reveal in Folder", async () => {
  const { resetMapLayerRegistryForTest } = await import("@/lib/mapLayers/mapLayerRegistry");
  resetMapLayerRegistryForTest();

  const calls: Array<{ command: string; args: Record<string, unknown> }> = [];
  let exportAttempt = 0;
  const invoker = async <T,>(command: string, args: Record<string, unknown>): Promise<T> => {
    calls.push({ command, args });
    if (command === "generate_mdow_hillshade") {
      return {
        png_path: "/tmp/mintpy_hefei/exports/mdow.png",
        png_data_url: "data:image/png;base64,hillshade==",
        geotiff_path: "/tmp/mintpy_hefei/exports/mdow_hillshade.tif",
        wgs84_bbox: [117.0, 31.6, 117.5, 32.0],
        width: 512,
        height: 512,
        azimuths_deg: [225, 270, 315, 360],
        altitude_deg: 30,
        z_factor: 1.5,
      } as T;
    }
    if (++exportAttempt === 1) throw new Error("Disk full");
    return {
      package_dir: "/tmp/mintpy_hefei/exports/eostage-sbas-hefei",
      qgz_path: "/tmp/mintpy_hefei/exports/eostage-sbas-hefei/eostage-sbas-hefei.qgz",
      deformation_layer_rel: "rasters/velocity.tif",
      deformation_qml_rel: "styles/velocity.qml",
      deformation_v_max: 28.0,
      blend_mode: 6,
      included_layers: ["velocity", "mdow_hillshade"],
    } as T;
  };

  const revealedPaths: string[] = [];
  let revealAttempt = 0;
  const view = render(
    <InsarMapHudAndInspector
      layer={{
        ...SAMPLE_LAYER,
        demPath: "/tmp/mintpy_hefei/dem.tif",
        deformationTifPath: "/tmp/mintpy_hefei/exports/velocity.tif",
        vabsOverrideMmYr: 28.0,
      }}
      providerCrs="WGS84"
      workspaceId="manual"
      qgisInvoker={invoker}
      onRevealExportPath={(p) => {
        revealedPaths.push(p);
        revealAttempt += 1;
        return revealAttempt === 1
          ? { ok: true }
          : { ok: false, error: "V3_LOCAL_FILE_ROOT_DENIED" };
      }}
      inspectMode="off"
      pixelData={null}
      queryingPixel={false}
      inspectError={null}
      compareReferenceLalo={null}
      fitModel="linear"
      applyingFullRef={false}
    />,
  );
  try {
    fireEvent.click(view.getByTestId("insar-map-mdow-toggle-btn"));
    await waitFor(() => {
      assert.equal(view.getByTestId("insar-map-mdow-toggle-btn").getAttribute("aria-pressed"), "true");
    });

    fireEvent.click(view.getByTestId("insar-map-qgis-export-btn"));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-map-qgis-error").textContent?.includes("Disk full"));
    });

    fireEvent.click(view.getByTestId("insar-map-qgis-retry-btn"));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-map-qgis-export-card"));
    });

    const cardText = view.getByTestId("insar-map-qgis-export-card").textContent ?? "";
    assert.ok(!cardText.includes("{") && !cardText.includes("}"), `no literal brace residue: ${cardText}`);

    const exportCalls = calls.filter((c) => c.command === "export_insar_qgis_project");
    assert.equal(exportCalls.length, 2);
    const req = exportCalls[1].args.request as Record<string, unknown>;
    assert.equal(req.deformation_v_max, 28.0);
    assert.equal(req.mdow_hillshade_tif, "/tmp/mintpy_hefei/exports/mdow_hillshade.tif");

    const pathEl = view.getByTestId("insar-map-qgis-export-path");
    const pathText = pathEl.textContent ?? "";
    const pathTitle = pathEl.getAttribute("title") ?? "";
    assert.ok(pathEl.className.includes("truncate"));
    assert.equal(pathEl.className.includes("break-all"), false);
    assert.equal(pathText, "eostage-sbas-hefei.qgz");
    assert.equal(pathText.includes("velocity.qml"), false);
    assert.equal(pathText.includes("/tmp/mintpy_hefei/exports/"), false);
    assert.ok(pathTitle.includes("/tmp/mintpy_hefei/exports/eostage-sbas-hefei/eostage-sbas-hefei.qgz"));
    assert.ok(pathTitle.includes("styles/velocity.qml"));

    fireEvent.click(view.getByTestId("insar-map-qgis-reveal-btn"));
    await waitFor(() => {
      assert.deepEqual(revealedPaths, ["/tmp/mintpy_hefei/exports/eostage-sbas-hefei/eostage-sbas-hefei.qgz"]);
    });

    // Second reveal returning { ok: false } must surface error instead of swallowing it
    fireEvent.click(view.getByTestId("insar-map-qgis-reveal-btn"));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-map-qgis-error").textContent?.includes("V3_LOCAL_FILE_ROOT_DENIED"));
    });
  } finally {
    view.unmount();
    cleanup();
    resetMapLayerRegistryForTest();
  }
});

test("Slice I2-C P2: concurrent MDOW hillshade and QGIS export never deadlock pending state in either order and MDOW commits live layer props", async () => {
  const { getMapLayerRegistrySnapshot, resetMapLayerRegistryForTest, selectWorkspaceBucket } =
    await import("@/lib/mapLayers/mapLayerRegistry");
  const { getInsarMdowHillshadeLayerId } = await import("@/lib/insarMdowQgisActions");
  resetMapLayerRegistryForTest();

  let resolveMdow: (() => void) | null = null;
  let resolveQgis: (() => void) | null = null;

  const invoker = async <T,>(command: string): Promise<T> => {
    if (command === "generate_mdow_hillshade") {
      await new Promise<void>((resolve) => {
        resolveMdow = resolve;
      });
      return {
        png_path: "/tmp/mintpy_hefei/exports/mdow.png",
        png_data_url: "data:image/png;base64,hillshade==",
        geotiff_path: "/tmp/mintpy_hefei/exports/mdow_hillshade.tif",
        wgs84_bbox: [117.0, 31.6, 117.5, 32.0],
        width: 512,
        height: 512,
        azimuths_deg: [225, 270, 315, 360],
        altitude_deg: 30,
        z_factor: 1.5,
      } as T;
    }
    await new Promise<void>((resolve) => {
      resolveQgis = resolve;
    });
    return {
      package_dir: "/tmp/mintpy_hefei/exports/eostage-sbas-hefei",
      qgz_path: "/tmp/mintpy_hefei/exports/eostage-sbas-hefei/eostage-sbas-hefei.qgz",
      deformation_layer_rel: "rasters/velocity.tif",
      deformation_qml_rel: "styles/velocity.qml",
      deformation_v_max: 45.0,
      blend_mode: 6,
      included_layers: ["velocity"],
    } as T;
  };

  const baseLayer: InsarMapOverlayLayer = {
    ...SAMPLE_LAYER,
    demPath: "/tmp/mintpy_hefei/dem.tif",
    deformationTifPath: "/tmp/mintpy_hefei/exports/velocity.tif",
  };

  const renderHud = (layer: InsarMapOverlayLayer) => (
    <InsarMapHudAndInspector
      layer={layer}
      providerCrs="WGS84"
      workspaceId="manual"
      qgisInvoker={invoker}
      inspectMode="off"
      pixelData={null}
      queryingPixel={false}
      inspectError={null}
      compareReferenceLalo={null}
      fitModel="linear"
      applyingFullRef={false}
    />
  );

  // Order 1: Start MDOW first, then start QGIS while MDOW is in-flight
  const view = render(renderHud(baseLayer));
  try {
    const mdowBtn = view.getByTestId("insar-map-mdow-toggle-btn") as HTMLButtonElement;
    const qgisBtn = view.getByTestId("insar-map-qgis-export-btn") as HTMLButtonElement;

    fireEvent.click(mdowBtn);
    assert.equal(mdowBtn.disabled, true);
    assert.equal(qgisBtn.disabled, false);

    fireEvent.click(qgisBtn);
    assert.equal(mdowBtn.disabled, true);
    assert.equal(qgisBtn.disabled, true);

    await act(async () => {
      resolveQgis?.();
      await Promise.resolve();
    });
    await waitFor(() => {
      assert.equal(qgisBtn.disabled, false);
      assert.ok(view.queryByTestId("insar-map-qgis-export-card") !== null);
    });
    assert.equal(mdowBtn.disabled, true);

    await act(async () => {
      resolveMdow?.();
      await Promise.resolve();
    });
    await waitFor(() => {
      assert.equal(mdowBtn.disabled, false);
      assert.equal(mdowBtn.getAttribute("aria-pressed"), "true");
    });

    // Order 2: Start QGIS first, then toggle MDOW off and back on while QGIS is in-flight
    fireEvent.click(view.getByTestId("insar-map-qgis-card-dismiss-btn"));
    resolveQgis = null;
    resolveMdow = null;

    fireEvent.click(qgisBtn);
    assert.equal(qgisBtn.disabled, true);

    // Turning MDOW off increments mdowGenRef only and must not deadlock QGIS pending
    fireEvent.click(mdowBtn);
    assert.equal(mdowBtn.getAttribute("aria-pressed"), "false");
    assert.equal(qgisBtn.disabled, true);

    // Turning MDOW back on while QGIS is still in-flight, and mutating layer visibility/image mid-flight
    fireEvent.click(mdowBtn);
    assert.equal(mdowBtn.disabled, true);
    assert.equal(qgisBtn.disabled, true);

    view.rerender(
      renderHud({
        ...baseLayer,
        visible: false,
        opacity: 0.4,
        pngDataUrl: "data:image/png;base64,UPDATED==",
      }),
    );

    await act(async () => {
      resolveMdow?.();
      await Promise.resolve();
    });
    await waitFor(() => {
      assert.equal(mdowBtn.disabled, false);
    });
    assert.equal(qgisBtn.disabled, true);

    // Verify MDOW committed the live (hidden, updated opacity & image) layer state
    const ws = selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "manual");
    const hillshadeId = getInsarMdowHillshadeLayerId(baseLayer.id);
    assert.equal(ws.layersById[hillshadeId]?.visible, false);
    assert.equal(ws.layersById[baseLayer.id]?.visible, false);
    assert.equal(ws.layersById[baseLayer.id]?.opacity, 0.4);
    if (ws.layersById[baseLayer.id]?.renderSpec.renderKind === "raster_image") {
      assert.equal(
        ws.layersById[baseLayer.id].renderSpec.imageUrl,
        "data:image/png;base64,UPDATED==",
      );
    }

    // Resolving QGIS now must cleanly clear qgisPending and render export card
    await act(async () => {
      resolveQgis?.();
      await Promise.resolve();
    });
    await waitFor(() => {
      assert.equal(qgisBtn.disabled, false);
      assert.ok(view.queryByTestId("insar-map-qgis-export-card") !== null);
    });
  } finally {
    view.unmount();
    cleanup();
    resetMapLayerRegistryForTest();
  }
});
