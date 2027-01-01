import assert from "node:assert/strict";
import test from "node:test";
import {
  buildInsarMapOverlayFromResult,
  createInsarMapGenerationTracker,
  formatInsarMetricNumber,
  getInsarOverlayCapabilities,
  normalizeExecutedTroposphere,
  parseBoundsLatLonToBbox,
  resolveExecutedTroposphere,
  type InsarMapOverlayLayer,
} from "./insarMapOverlay.ts";

test("formatInsarMetricNumber keeps exact 0.0 finite and rejects null/NaN", () => {
  assert.equal(formatInsarMetricNumber(0.0, 2), "0.00");
  assert.equal(formatInsarMetricNumber(-0.0, 2), "0.00");
  assert.equal(formatInsarMetricNumber(-0.0001, 2), "0.00");
  assert.equal(formatInsarMetricNumber(null, 2), "—");
  assert.equal(formatInsarMetricNumber(undefined, 2), "—");
  assert.equal(formatInsarMetricNumber(Number.NaN, 2), "—");
});

test("buildInsarMapOverlayFromResult prefers EPSG:3857 warped overlay and attaches provenance", () => {
  const layer = buildInsarMapOverlayFromResult({
    overview: {
      preview_png_data_url: "data:image/png;base64,NATIVE",
      bounds_latlon: [31.5, 117.0, 32.0, 117.6],
      map_overlay_png_data_url: "data:image/png;base64,WARPED3857",
      map_overlay_bounds_latlon: [31.49, 116.99, 32.01, 117.61],
      map_overlay_crs: "EPSG:3857",
      map_overlay_alignment_mode: "gdal_warp_epsg3857",
      map_overlay_alignment_error_m: {
        rms_m: 12.4,
        max_m: 28.1,
        pixel_size_m: 80.0,
        control_point_count: 25,
        roundtrip_exact_count: 25,
      },
      crs_epsg: 32650,
      unit: "mm/yr",
      reference_lat: 31.82,
      reference_lon: 117.22,
      reference_date: "20260913",
      dates: ["20260913", "20260925"],
      stats: {
        min_mm_yr: -24.5,
        max_mm_yr: 18.2,
        mean_mm_yr: 0.0,
        p98_abs_mm_yr: 25.0,
        valid_sampled_pixels: 1200,
      },
      provenance: {
        engine: "MintPy",
        engine_version: "1.6.1",
        gdal_version: "3.9.2",
        algorithm: "SBAS",
        deramp: "linear",
        troposphere: "no",
        topographic_residual: "true",
        active_velocity_file: "velocity_corrected.h5",
        timeseries_base_sha256: "3d4a1f74aabbccdd",
      },
    },
    workspaceDir: "/tmp/ws",
    stackId: "hyp3:basic:eostage-sbas-hefei",
    stackName: "eostage-sbas-hefei",
    sourceKind: "hyp3",
  });

  assert.ok(layer !== null);
  assert.equal(layer.pngDataUrl, "data:image/png;base64,WARPED3857");
  assert.deepEqual(layer.boundsWgs84, {
    south: 31.49,
    west: 116.99,
    north: 32.01,
    east: 117.61,
  });
  assert.equal(layer.overlayCrs, "EPSG:3857");
  assert.equal(layer.meanMmYr, 0);
  assert.equal(layer.maxVelocityStdMmYr, 0.0);
  assert.equal(layer.provenance.engine, "MintPy");
  assert.equal(layer.provenance.engineVersion, "1.6.1");
  assert.equal(layer.provenance.timeseriesBaseSha8, "3d4a1f74");
  assert.equal(parseBoundsLatLonToBbox([32, 117, 31, 118]), null);

  assert.ok(!JSON.stringify(layer.provenance).includes("/tmp/ws"));
});

test("parseBoundsLatLonToBbox rejects out-of-range WGS84 coordinates and degenerate boxes", () => {
  assert.equal(parseBoundsLatLonToBbox([-91, 10, 20, 30]), null);
  assert.equal(parseBoundsLatLonToBbox([10, 10, 90.1, 30]), null);
  assert.equal(parseBoundsLatLonToBbox([10, -181, 20, 30]), null);
  assert.equal(parseBoundsLatLonToBbox([10, 10, 20, 180.5]), null);
  assert.equal(parseBoundsLatLonToBbox([20, 10, 20, 30]), null);
  assert.equal(parseBoundsLatLonToBbox([10, 30, 20, 30]), null);
  assert.equal(parseBoundsLatLonToBbox([Number.NaN, 10, 20, 30]), null);
  assert.deepEqual(parseBoundsLatLonToBbox([-90, -180, 90, 180]), {
    south: -90,
    west: -180,
    north: 90,
    east: 180,
  });
});

test("createInsarMapGenerationTracker isolates pixel queries from full-reference apply while resetOverlay invalidates both", () => {
  const tracker = createInsarMapGenerationTracker();
  const refToken = tracker.beginRefApply();
  const px1 = tracker.beginPixelQuery();

  // Ordinary pixel click or follow-up pixel refresh must NOT invalidate active ref apply
  assert.equal(tracker.isRefApplyCurrent(refToken), true);
  assert.equal(tracker.isPixelQueryCurrent(px1), true);

  const px2 = tracker.beginPixelQuery();
  assert.equal(tracker.isPixelQueryCurrent(px1), false);
  assert.equal(tracker.isPixelQueryCurrent(px2), true);
  assert.equal(tracker.isRefApplyCurrent(refToken), true);

  // Closing inspector cancels pixel query without invalidating ref apply
  tracker.cancelPixelQuery();
  assert.equal(tracker.isPixelQueryCurrent(px2), false);
  assert.equal(tracker.isRefApplyCurrent(refToken), true);

  // Clearing or replacing overlay invalidates both
  tracker.resetOverlay();
  assert.equal(tracker.isRefApplyCurrent(refToken), false);
  assert.equal(tracker.isPixelQueryCurrent(px2), false);
});

test("getInsarOverlayCapabilities decouples hyp3_dinsar from local_burst_dinsar and MintPy SBAS", () => {
  const hyp3DinsarCaps = getInsarOverlayCapabilities({
    unit: "mm",
    provenance: { sourceKind: "hyp3_dinsar" },
  } as unknown as InsarMapOverlayLayer);
  assert.equal(hyp3DinsarCaps.isSinglePair, true);
  assert.equal(hyp3DinsarCaps.isHyp3Dinsar, true);
  assert.equal(hyp3DinsarCaps.supportsTimeSeriesChart, false);
  assert.equal(hyp3DinsarCaps.supportsPixelQuery, true);
  assert.equal(hyp3DinsarCaps.supportsDisplayControls, true);
  assert.equal(hyp3DinsarCaps.supportsRefRepick, true);

  const localCaps = getInsarOverlayCapabilities({
    unit: "mm",
    provenance: { sourceKind: "local_burst_dinsar" },
  } as unknown as InsarMapOverlayLayer);
  assert.equal(localCaps.isSinglePair, true);
  assert.equal(localCaps.isLocalBurstDinsar, true);
  assert.equal(localCaps.supportsTimeSeriesChart, false);
  assert.equal(localCaps.supportsPixelQuery, false);
  assert.equal(localCaps.supportsDisplayControls, false);
  assert.equal(localCaps.supportsRefRepick, false);

  const mintpyCaps = getInsarOverlayCapabilities({
    unit: "mm/yr",
    provenance: { sourceKind: "hyp3" },
  } as unknown as InsarMapOverlayLayer);
  assert.equal(mintpyCaps.isSinglePair, false);
  assert.equal(mintpyCaps.supportsTimeSeriesChart, true);
  assert.equal(mintpyCaps.supportsPixelQuery, true);
  assert.equal(mintpyCaps.supportsDisplayControls, true);
  assert.equal(mintpyCaps.supportsRefRepick, true);
});

test("normalizeExecutedTroposphere and buildInsarMapOverlayFromResult never leak unnormalized provenance strings", () => {
  assert.equal(normalizeExecutedTroposphere("pyaps"), "pyaps");
  assert.equal(normalizeExecutedTroposphere("ERA5"), "pyaps");
  assert.equal(normalizeExecutedTroposphere("none"), "no");
  assert.equal(normalizeExecutedTroposphere("height_correlation"), "height_correlation");
  assert.equal(normalizeExecutedTroposphere("bogus_unrecognized"), null);
  assert.equal(normalizeExecutedTroposphere(""), null);

  const overlay = buildInsarMapOverlayFromResult({
    overview: {
      map_overlay_png_data_url: "data:image/png;base64,AAAA",
      map_overlay_bounds_latlon: [31.5, 117.0, 32.0, 117.5],
      provenance: { troposphere: "unrecognized_custom_mode" },
    },
    workspaceDir: "/tmp/ws_tropo",
    troposphere: "height_correlation",
  });
  assert.ok(overlay !== null);
  assert.equal(overlay.provenance.troposphere, "height_correlation");

  const unknownOverlay = buildInsarMapOverlayFromResult({
    overview: {
      map_overlay_png_data_url: "data:image/png;base64,AAAA",
      map_overlay_bounds_latlon: [31.5, 117.0, 32.0, 117.5],
      provenance: { troposphere: "unrecognized_custom_mode" },
    },
    workspaceDir: "/tmp/ws_tropo_unknown",
    troposphere: null,
  });
  assert.ok(unknownOverlay !== null);
  assert.equal(unknownOverlay.provenance.troposphere, null);

  const normalizedOverlay = buildInsarMapOverlayFromResult({
    overview: {
      map_overlay_png_data_url: "data:image/png;base64,AAAA",
      map_overlay_bounds_latlon: [31.5, 117.0, 32.0, 117.5],
      provenance: { troposphere: "ERA5" },
    },
    workspaceDir: "/tmp/ws_tropo_era5",
    troposphere: "no",
  });
  assert.ok(normalizedOverlay !== null);
  assert.equal(normalizedOverlay.provenance.troposphere, "pyaps");
});

test("resolveExecutedTroposphere and buildInsarMapOverlayFromResult agree when corrected_mode overrides custom_cfg_tropo and when unknown", () => {
  const status = {
    run_id: "r1",
    workspace_dir: "/tmp/ws_tropo_parity",
    mintpy_dir: "/tmp/ws_tropo_parity/mintpy",
    state: "completed",
    current_step: null,
    stages: [],
    cfg_path: "",
    updated_at: "2026-01-01T00:00:00Z",
    logs_tail: [],
    custom_cfg_tropo: "no",
    mode_quality: {
      mode: "no",
      corrected_mode: "height_correlation",
      status: "RISK",
      reasons: [],
      verdict_id: "v1",
      computed_at: "2026-01-01T00:00:00Z",
    },
  } as unknown as Parameters<typeof resolveExecutedTroposphere>[1];

  const step05Resolved = resolveExecutedTroposphere(undefined, status);
  const overlay = buildInsarMapOverlayFromResult({
    overview: {
      map_overlay_png_data_url: "data:image/png;base64,AAAA",
      map_overlay_bounds_latlon: [31.5, 117.0, 32.0, 117.5],
      provenance: {},
    },
    workspaceDir: "/tmp/ws_tropo_parity",
    pipelineStatus: status,
  });
  assert.equal(step05Resolved, "height_correlation");
  assert.ok(overlay !== null);
  assert.equal(overlay.provenance.troposphere, "height_correlation");

  // Explicit unknown case: both Step 05 and overlay must resolve to null.
  const emptyStatus = {
    run_id: "r2",
    workspace_dir: "/tmp/ws_tropo_none",
    mintpy_dir: "/tmp/ws_tropo_none/mintpy",
    state: "completed",
    current_step: null,
    stages: [],
    cfg_path: "",
    updated_at: "2026-01-01T00:00:00Z",
    logs_tail: [],
  } as unknown as Parameters<typeof resolveExecutedTroposphere>[1];

  const unknownStep05 = resolveExecutedTroposphere(undefined, emptyStatus);
  const unknownOverlay = buildInsarMapOverlayFromResult({
    overview: {
      map_overlay_png_data_url: "data:image/png;base64,AAAA",
      map_overlay_bounds_latlon: [31.5, 117.0, 32.0, 117.5],
      provenance: {},
    },
    workspaceDir: "/tmp/ws_tropo_none",
    pipelineStatus: emptyStatus,
  });
  assert.equal(unknownStep05, null);
  assert.ok(unknownOverlay !== null);
  assert.equal(unknownOverlay.provenance.troposphere, null);

  // Authoritative correctionsReport.troposphere ("height_correlation") overrides
  // custom_cfg_tropo ("no") when mode_quality and overview provenance are absent.
  const cfgOnlyStatus = {
    run_id: "r3",
    workspace_dir: "/tmp/ws_tropo_corr_report",
    mintpy_dir: "/tmp/ws_tropo_corr_report/mintpy",
    state: "completed",
    current_step: null,
    stages: [],
    cfg_path: "",
    updated_at: "2026-01-01T00:00:00Z",
    logs_tail: [],
    custom_cfg_tropo: "no",
  } as unknown as Parameters<typeof resolveExecutedTroposphere>[1];

  const corrStep05 = resolveExecutedTroposphere(
    undefined,
    cfgOnlyStatus,
    undefined,
    "height_correlation",
  );
  const corrOverlayViaExecuted = buildInsarMapOverlayFromResult({
    overview: {
      map_overlay_png_data_url: "data:image/png;base64,AAAA",
      map_overlay_bounds_latlon: [31.5, 117.0, 32.0, 117.5],
      provenance: {},
    },
    workspaceDir: "/tmp/ws_tropo_corr_report",
    pipelineStatus: cfgOnlyStatus,
    troposphere: corrStep05,
    executedTroposphere: corrStep05,
  });
  const corrOverlayViaField = buildInsarMapOverlayFromResult({
    overview: {
      map_overlay_png_data_url: "data:image/png;base64,AAAA",
      map_overlay_bounds_latlon: [31.5, 117.0, 32.0, 117.5],
      provenance: {},
    },
    workspaceDir: "/tmp/ws_tropo_corr_report",
    pipelineStatus: cfgOnlyStatus,
    correctionsTroposphere: "height_correlation",
  });
  assert.equal(corrStep05, "height_correlation");
  assert.ok(corrOverlayViaExecuted !== null);
  assert.equal(corrOverlayViaExecuted.provenance.troposphere, "height_correlation");
  assert.ok(corrOverlayViaField !== null);
  assert.equal(corrOverlayViaField.provenance.troposphere, "height_correlation");

  // Explicit executedTroposphere: null MUST stay null even if custom_cfg_tropo is set.
  const explicitUnknownOverlay = buildInsarMapOverlayFromResult({
    overview: {
      map_overlay_png_data_url: "data:image/png;base64,AAAA",
      map_overlay_bounds_latlon: [31.5, 117.0, 32.0, 117.5],
      provenance: {},
    },
    workspaceDir: "/tmp/ws_tropo_explicit_unknown",
    pipelineStatus: cfgOnlyStatus,
    executedTroposphere: null,
  });
  assert.ok(explicitUnknownOverlay !== null);
  assert.equal(explicitUnknownOverlay.provenance.troposphere, null);
});
