import "@/test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { act, cleanup, fireEvent, render, waitFor } from "@testing-library/react";
import { I18nProvider, LOCALE_STORAGE_KEY } from "@/i18n";
import {
  setInsarTsTestAdapterForTests,
  type CfGridDiscoveryEntry,
  type InsarTsRenderCfGridOverlayResponse,
} from "@/lib/insarTsBridge";
import { unifiedMapLayerStore } from "@/lib/mapLayers/unifiedMapLayerStore";
import { makeCfGridLayerId, resolveMapInspectClickRoute } from "@/lib/insarCfGridLayer";
import { useCfGridInspection } from "@/lib/useCfGridInspection";
import { InsarCfGridMountPanel } from "./InsarCfGridMountPanel";
import { InsarTimeSeriesDrawer } from "./InsarTimeSeriesDrawer";

const SAMPLE_WGS84: CfGridDiscoveryEntry = {
  rel_path: "golden_wgs84_i16.nc",
  display_name: "golden_wgs84_i16",
  file_size_bytes: 59150,
  grid_shape: [8, 10],
  n_epochs: 3,
  crs_epsg: 4326,
  crs_is_geographic: true,
  bounds_wgs84: [108.9995, 30.9925, 109.0095, 31.0005],
  available_layers: {
    velocity: true,
    velocity_var: "vel_sbas",
    cum_disp: true,
    temp_coh: true,
    dem_height: true,
    valid_mask: true,
    velocity_std: true,
  },
  renderable_layers: {
    velocity: true,
    cum_disp: true,
    temp_coh: true,
    dem_height: true,
  },
  dates: ["20240101", "20240113", "20240125"],
  reference_date: "20240101",
  orbit_direction: "ASCENDING",
  look_direction: "RIGHT",
  wavelength_m: 0.055465,
  los_sign: "positive_toward_satellite",
  compatible: true,
};

const SAMPLE_UTM: CfGridDiscoveryEntry = {
  rel_path: "golden_utm_i32.nc",
  display_name: "golden_utm_i32",
  file_size_bytes: 52992,
  grid_shape: [6, 8],
  n_epochs: 2,
  crs_epsg: 32648,
  crs_is_geographic: false,
  bounds_wgs84: [105.0, 31.0, 105.01, 31.01],
  available_layers: {
    velocity: true,
    velocity_var: "vel_ols",
    cum_disp: true,
    temp_coh: false,
    dem_height: false,
    valid_mask: false,
    velocity_std: false,
  },
  renderable_layers: {
    velocity: true,
    cum_disp: true,
    temp_coh: false,
    dem_height: false,
  },
  dates: ["20240101", "20240201"],
  reference_date: "20240101",
  orbit_direction: "DESCENDING",
  look_direction: "RIGHT",
  wavelength_m: 0.055465,
  los_sign: "positive_toward_satellite",
  compatible: true,
};

function makeOverlay(
  relPath: string,
  layer: "velocity" | "cum_disp" | "temp_coh" | "dem_height",
  epochDate?: string,
): InsarTsRenderCfGridOverlayResponse {
  return {
    data_url: `data:image/png;base64,AAAA_${relPath}_${layer}_${epochDate ?? "none"}`,
    width: 64,
    height: 60,
    bounds_wgs84: [108.9995, 30.9925, 109.0095, 31.0005],
    corners_wgs84: [
      [108.9995, 31.0005],
      [109.0095, 31.0005],
      [109.0095, 30.9925],
      [108.9995, 30.9925],
    ],
    layer_used: layer,
    source_var: layer === "velocity" ? "vel_sbas" : layer,
    epoch_date: epochDate ?? null,
    units_display:
      layer === "velocity" ? "mm/yr" : layer === "cum_disp" ? "mm" : layer === "dem_height" ? "m" : "1",
    colormap_id: layer === "temp_coh" ? "oslo" : layer === "dem_height" ? "batlow" : "roma",
    zero_anchored: layer === "velocity" || layer === "cum_disp",
    vmin: layer === "temp_coh" ? 0 : -20,
    vmax: layer === "temp_coh" ? 1 : 20,
    p95_abs: 15,
    valid_pixels: 79,
    total_pixels: 80,
    coherence_filter_applied: null,
    valid_mask_applied: true,
    crs_epsg: relPath.includes("utm") ? 32648 : 4326,
    los_sign: "positive_toward_satellite",
    reference_date: "20240101",
    dates: ["20240101", "20240113", "20240125"],
    colorbar_stops: [
      { position: 0, value: -20, hex: "#7e1700" },
      { position: 0.5, value: 0, hex: "#eae7ca" },
      { position: 1, value: 20, hex: "#1a3399" },
    ],
    palette_hex: ["#7e1700", "#eae7ca", "#1a3399"],
  };
}

test.afterEach(() => {
  cleanup();
  setInsarTsTestAdapterForTests(null);
  unifiedMapLayerStore.resetForTest();
});

test("workspace-scoped CF layer IDs isolate identical relative paths across workspaces", () => {
  const idA = makeCfGridLayerId("/ws/alpha", "cube.nc");
  const idB = makeCfGridLayerId("/ws/beta", "cube.nc");
  const idANorm = makeCfGridLayerId("/ws/alpha/", "./cube.nc");
  assert.notEqual(idA, idB);
  assert.equal(idA, idANorm);
  assert.equal(idA.includes("/ws/"), false);
  assert.equal(idA.includes("alpha"), false);
});

test("InsarCfGridMountPanel lists, mounts, switches layers, re-selects ready cube without deletion, and syncs store deletion", async () => {
  const renderedCalls: string[] = [];
  const selections: Array<string | null> = [];
  setInsarTsTestAdapterForTests({
    listCfGrids: async () => ({
      entries: [SAMPLE_WGS84, SAMPLE_UTM],
      truncated: false,
      scanned_entries: 2,
      rejected_count: 0,
    }),
    renderCfGridOverlay: async (req) => {
      renderedCalls.push(`${req.cf_grid_rel_path}:${req.layer}:${req.epoch_date ?? ""}`);
      return makeOverlay(req.cf_grid_rel_path, req.layer, req.epoch_date);
    },
  });

  const view = render(
    React.createElement(
      I18nProvider,
      { initialLocale: "en" },
      React.createElement(InsarCfGridMountPanel, {
        workspaceDir: "/ws/demo",
        mapWorkspaceId: "manual",
        onSelectInspectSource: (sel) => {
          selections.push(sel && sel.source.kind === "cf_grid" ? sel.source.cfGridRelPath : null);
        },
      }),
    ),
  );

  await waitFor(() => {
    assert.ok(view.queryByTestId("cf-grid-item-golden_wgs84_i16.nc") !== null);
    assert.ok(view.queryByTestId("cf-grid-item-golden_utm_i32.nc") !== null);
  });

  const wgsId = makeCfGridLayerId("/ws/demo", "golden_wgs84_i16.nc");
  const utmId = makeCfGridLayerId("/ws/demo", "golden_utm_i32.nc");

  // Mount WGS84 cube.
  fireEvent.click(view.getByTestId("cf-grid-mount-golden_wgs84_i16.nc"));
  await waitFor(() => {
    const layer = unifiedMapLayerStore.getWorkspaceSnapshot("manual").layersById[wgsId];
    assert.ok(layer !== undefined);
    assert.equal(layer.origin, "insar_product");
    assert.equal(layer.renderKind, "cog_image");
    assert.equal(layer.style.colormapId, "roma");
    assert.equal(layer.style.legend?.zeroAnchored, true);
  });

  // Switch to cum_disp -> epoch scrubber appears.
  fireEvent.click(view.getByTestId("cf-grid-layer-cum_disp"));
  await waitFor(() => {
    assert.ok(view.queryByTestId("cf-grid-epoch-scrubber") !== null);
  });

  // Mount UTM cube -> missing temp_coh and dem_height tabs must be disabled.
  fireEvent.click(view.getByTestId("cf-grid-mount-golden_utm_i32.nc"));
  await waitFor(() => {
    const tempCohBtn = view.getByTestId("cf-grid-layer-temp_coh") as HTMLButtonElement;
    const demBtn = view.getByTestId("cf-grid-layer-dem_height") as HTMLButtonElement;
    assert.equal(tempCohBtn.disabled, true);
    assert.equal(demBtn.disabled, true);
  });

  // WGS84 cube is already ready-mounted; Select button re-activates it without re-rendering!
  const rendersBeforeSelect = renderedCalls.length;
  fireEvent.click(view.getByTestId("cf-grid-select-golden_wgs84_i16.nc"));
  await waitFor(() => {
    assert.equal(selections.at(-1), "golden_wgs84_i16.nc");
  });
  assert.equal(renderedCalls.length, rendersBeforeSelect);

  // External removal from unifiedMapLayerStore clears active controls cleanly.
  act(() => {
    unifiedMapLayerStore.removeLayer("manual", wgsId);
  });
  await waitFor(() => {
    assert.ok(view.queryByTestId("cf-grid-active-controls") === null);
    assert.equal(selections.at(-1), null);
  });

  // Re-deleting UTM layer succeeds cleanly.
  act(() => {
    unifiedMapLayerStore.removeLayer("manual", utmId);
  });
  assert.equal(view.container.querySelectorAll("select").length, 0);
});

test("reattach uses isUpdate semantics and never resurrects a deleted pending_reattach layer", async () => {
  let resolveRender!: (resp: InsarTsRenderCfGridOverlayResponse) => void;
  const layerId = makeCfGridLayerId("/ws/demo", "golden_wgs84_i16.nc");
  unifiedMapLayerStore.upsertLayer("manual", {
    id: layerId,
    origin: "insar_product",
    renderKind: "cog_image",
    title: "golden_wgs84_i16",
    hydrationStatus: "pending_reattach",
    pinned: true,
    removable: true,
    reorderable: true,
    swipeEligible: true,
    style: { visible: true, opacity: 0.8, blendMode: "normal" },
    provenance: { fileFormat: "insar", mintpyWorkspaceDir: "/ws/demo", filePath: "golden_wgs84_i16.nc" },
    payload: { renderKind: "cog_image", bounds: [108.9, 30.9, 109.1, 31.1] },
    metadata: {
      cfGrid: true,
      workspaceDir: "/ws/demo",
      cfGridRelPath: "golden_wgs84_i16.nc",
      displayName: "golden_wgs84_i16",
      cfLayer: "velocity",
      epochDate: null,
      minCoherence: null,
      useValidMask: true,
      colormapId: "roma",
      vabsOverride: null,
    },
  });

  setInsarTsTestAdapterForTests({
    listCfGrids: async () => ({
      entries: [SAMPLE_WGS84],
      truncated: false,
      scanned_entries: 1,
      rejected_count: 0,
    }),
    renderCfGridOverlay: () =>
      new Promise((resolve) => {
        resolveRender = resolve;
      }),
  });

  const view = render(
    React.createElement(
      I18nProvider,
      { initialLocale: "en" },
      React.createElement(InsarCfGridMountPanel, {
        workspaceDir: "/ws/demo",
        mapWorkspaceId: "manual",
      }),
    ),
  );

  await waitFor(() => {
    assert.ok(view.queryByTestId("cf-grid-reattach-golden_wgs84_i16.nc") !== null);
  });
  fireEvent.click(view.getByTestId("cf-grid-reattach-golden_wgs84_i16.nc"));
  // Delete the layer while reattach render is still in flight.
  act(() => {
    unifiedMapLayerStore.removeLayer("manual", layerId);
  });
  await act(async () => {
    resolveRender(makeOverlay("golden_wgs84_i16.nc", "velocity"));
  });
  assert.equal(unifiedMapLayerStore.getWorkspaceSnapshot("manual").layersById[layerId], undefined);
});

test("useCfGridInspection wires live pixel clicks, fit/ref re-queries, two-click transect, and idempotent reload auto-reattach", async () => {
  const seenPoint: Array<Record<string, unknown>> = [];
  const seenProfile: Array<Record<string, unknown>> = [];
  let reattachCalls = 0;

  const pendingLayerId = makeCfGridLayerId("/ws/demo", "golden_wgs84_i16.nc");
  unifiedMapLayerStore.upsertLayer("manual", {
    id: pendingLayerId,
    origin: "insar_product",
    renderKind: "cog_image",
    title: "golden_wgs84_i16",
    hydrationStatus: "pending_reattach",
    pinned: true,
    removable: true,
    reorderable: true,
    swipeEligible: true,
    style: { visible: true, opacity: 0.85, blendMode: "normal" },
    provenance: { fileFormat: "insar", mintpyWorkspaceDir: "/ws/demo", filePath: "golden_wgs84_i16.nc" },
    payload: { renderKind: "cog_image", bounds: [108.9995, 30.9925, 109.0095, 31.0005] },
    metadata: {
      cfGrid: true,
      workspaceDir: "/ws/demo",
      cfGridRelPath: "golden_wgs84_i16.nc",
      displayName: "golden_wgs84_i16",
      cfLayer: "velocity",
      epochDate: null,
      minCoherence: null,
      useValidMask: true,
      colormapId: "roma",
      vabsOverride: null,
    },
  });

  setInsarTsTestAdapterForTests({
    renderCfGridOverlay: async (req) => {
      reattachCalls += 1;
      return makeOverlay(req.cf_grid_rel_path, req.layer, req.epoch_date);
    },
    queryPoint: async (req) => {
      seenPoint.push(req as unknown as Record<string, unknown>);
      return {
        status: "ok",
        row: 2,
        col: 3,
        lat: req.lat ?? 30.998,
        lon: req.lon ?? 109.003,
        unit: "mm",
        los_sign: "positive_toward_satellite",
        compare_reference_applied: req.compare_ref_lat != null,
        fit_model: req.fit_model ?? "linear",
        dates: ["20240101", "20240113", "20240125"],
        raw_mm: [0, 1, 2],
        corrected_mm: [0, 1, 2],
        fitted_mm: [0, 1, 2],
        residual_mm: [0, 0, 0],
        invariant_flags: [],
      };
    },
    queryProfile: async (req) => {
      seenProfile.push(req as unknown as Record<string, unknown>);
      return {
        status: "ok",
        unit: "mm",
        los_sign: "positive_toward_satellite",
        swath_width_m: 0,
        total_distance_km: 1.2,
        aliasing_warning_count: 0,
        samples: [
          {
            index: 0,
            distance_km: 0,
            lat: req.start_lat,
            lon: req.start_lon,
            row: 0,
            col: 0,
            valid: true,
            velocity_mm_yr: 0,
            cumulative_disp_mm: 0,
            aliasing_risk: "none",
          },
          {
            index: 1,
            distance_km: 1.2,
            lat: req.end_lat,
            lon: req.end_lon,
            row: 1,
            col: 1,
            valid: true,
            velocity_mm_yr: -5,
            cumulative_disp_mm: -2,
            aliasing_risk: "none",
          },
        ],
        invariant_flags: [],
      };
    },
  });

  function Harness() {
    const hook = useCfGridInspection({
      mapWorkspaceId: "manual",
      authorizedWorkspaceDirs: ["/ws/demo"],
    });
    return React.createElement(
      "div",
      null,
      React.createElement(
        "button",
        {
          type: "button",
          "data-testid": "activate",
          onClick: () =>
            hook.selectTarget({
              workspaceDir: "/ws/demo",
              cfGridRelPath: "golden_wgs84_i16.nc",
              layerId: pendingLayerId,
              displayName: "golden_wgs84_i16",
            }),
        },
        "activate",
      ),
      React.createElement(
        "button",
        {
          type: "button",
          "data-testid": "map-click",
          onClick: () => hook.handleMapClick(30.998, 109.003),
        },
        "map-click",
      ),
      React.createElement(
        "button",
        {
          type: "button",
          "data-testid": "map-click-end",
          onClick: () => hook.handleMapClick(31.0, 109.008),
        },
        "map-click-end",
      ),
      React.createElement(
        "div",
        { "data-testid": "transect-ready" },
        hook.transectStart && hook.transectEnd ? "yes" : "no",
      ),
      hook.activeTarget &&
        hook.activeSource &&
        React.createElement(InsarTimeSeriesDrawer, {
          workspaceDir: hook.activeTarget.workspaceDir,
          source: hook.activeSource,
          pixelData: hook.pixelData,
          referencePixel: hook.referencePixel,
          onSetReferencePixel: hook.handleSetReferencePixel,
          onResetReferencePixel: hook.handleResetReferencePixel,
          fitModel: hook.fitModel,
          onChangeFitModel: hook.handleChangeFitModel,
          stepDate: hook.stepDate,
          appliedStepDate: hook.appliedStepDate,
          onChangeStepDate: hook.handleChangeStepDate,
          pinnedPoints: hook.pinnedPoints,
          onChangePinnedPoints: hook.setPinnedPoints,
          transectStart: hook.transectStart,
          transectEnd: hook.transectEnd,
          onChangeTransectStart: hook.setTransectStart,
          onChangeTransectEnd: hook.setTransectEnd,
          pickingTransectEndpoint: hook.pickingTransectEndpoint,
          onRequestPickTransectEndpoint: hook.setPickingTransectEndpoint,
        }),
    );
  }

  const view = render(
    React.createElement(
      I18nProvider,
      { initialLocale: "en" },
      React.createElement(Harness),
    ),
  );

  // Reload auto-reattach runs once and restores ready state.
  await waitFor(() => {
    assert.equal(
      unifiedMapLayerStore.getWorkspaceSnapshot("manual").layersById[pendingLayerId]?.hydrationStatus,
      "ready",
    );
  });
  assert.equal(reattachCalls, 1);

  fireEvent.click(view.getByTestId("activate"));
  fireEvent.click(view.getByTestId("map-click"));
  await waitFor(() => {
    assert.equal(seenPoint.length, 1);
  });
  assert.equal(seenPoint[0].cf_grid_rel_path, "golden_wgs84_i16.nc");
  assert.equal("mintpy_rel_dir" in seenPoint[0], false);

  // Switching fit model re-queries the SAME CF cube.
  fireEvent.click(view.getByTestId("insar-fit-seasonal-btn"));
  await waitFor(() => {
    assert.equal(seenPoint.length, 2);
  });
  assert.equal(seenPoint[1].fit_model, "linear_seasonal");
  assert.equal(seenPoint[1].cf_grid_rel_path, "golden_wgs84_i16.nc");

  // Two-click map transect -> Profile tab query submits cf_grid_rel_path!
  fireEvent.click(view.getByTestId("insar-ts-tab-profile"));
  await waitFor(() => {
    assert.ok(view.queryByTestId("insar-profile-pick-start-btn") !== null);
  });
  fireEvent.click(view.getByTestId("insar-profile-pick-start-btn"));
  fireEvent.click(view.getByTestId("map-click"));
  fireEvent.click(view.getByTestId("map-click-end"));
  await waitFor(() => {
    assert.equal(view.getByTestId("transect-ready").textContent, "yes");
  });
  fireEvent.click(view.getByTestId("insar-profile-run-btn"));
  await waitFor(() => {
    assert.equal(seenProfile.length, 1);
  });
  assert.equal(seenProfile[0].cf_grid_rel_path, "golden_wgs84_i16.nc");
  assert.equal("mintpy_rel_dir" in seenProfile[0], false);
});

test("InsarTimeSeriesDrawer dispatches cf_grid_rel_path when source.kind is cf_grid", async () => {
  const seenAudit: Array<Record<string, unknown>> = [];
  const seenSummary: Array<Record<string, unknown>> = [];
  setInsarTsTestAdapterForTests({
    auditInvariants: async (req) => {
      seenAudit.push(req as unknown as Record<string, unknown>);
      return {
        overall_status: "pass",
        pass_count: 7,
        info_count: 0,
        warn_count: 0,
        fail_count: 0,
        checks: [],
        invariant_flags: [],
      };
    },
    workspaceSummary: async (req) => {
      seenSummary.push(req as unknown as Record<string, unknown>);
      return {
        files_present: {
          velocity_h5: true,
          timeseries_h5: true,
          timeseries_base_h5: false,
          temporal_coherence_h5: true,
          mask_h5: true,
          geometry_h5: true,
        },
        grid: { n_rows: 8, n_cols: 10, crs_epsg: 4326 },
        sensor: { los_sign: "positive_toward_satellite" },
        temporal: { epoch_count: 3 },
        reference_pixel: { valid: true },
        velocity_stats_mm_yr: { valid_pixels: 79, total_pixels: 80, valid_ratio: 0.9875 },
        temporal_coherence_stats: {},
        invariant_flags: [],
      };
    },
  });

  const view = render(
    React.createElement(
      I18nProvider,
      { initialLocale: "en" },
      React.createElement(InsarTimeSeriesDrawer, {
        workspaceDir: "/ws/demo",
        source: { kind: "cf_grid", cfGridRelPath: "golden_wgs84_i16.nc" },
        pixelData: {
          status: "ok",
          row: 2,
          col: 3,
          lat: 30.998,
          lon: 109.003,
          los_sign: "positive_toward_satellite",
          dates: ["20240101", "20240113", "20240125"],
          raw_mm: [0, 0, 0],
          corrected_mm: [0, 0, 0],
          fitted_mm: [0, 0, 0],
          residual_mm: [0, 0, 0],
          invariant_flags: [],
        },
        referencePixel: null,
        onSetReferencePixel: () => {},
        onResetReferencePixel: () => {},
      }),
    ),
  );

  fireEvent.click(view.getByTestId("insar-ts-run-audit-btn"));
  await waitFor(() => {
    assert.equal(seenAudit.length, 1);
    assert.equal(seenSummary.length, 1);
  });

  assert.equal(seenAudit[0].cf_grid_rel_path, "golden_wgs84_i16.nc");
  assert.equal("mintpy_rel_dir" in seenAudit[0], false);
  assert.equal(seenSummary[0].cf_grid_rel_path, "golden_wgs84_i16.nc");
  assert.equal("mintpy_rel_dir" in seenSummary[0], false);
});

function makeEntry(rel_path: string, display_name: string): CfGridDiscoveryEntry {
  return { ...SAMPLE_WGS84, rel_path, display_name };
}

test("inline onSelectInspectSource survives parent re-renders without re-scanning or resetting active cube", async () => {
  let listCalls = 0;
  setInsarTsTestAdapterForTests({
    listCfGrids: async () => {
      listCalls += 1;
      return {
        entries: [makeEntry("cube_inline.nc", "cube_inline")],
        truncated: false,
        scanned_entries: 1,
        rejected_count: 0,
      };
    },
    renderCfGridOverlay: async (req) => makeOverlay(req.cf_grid_rel_path, req.layer, req.epoch_date),
  });

  function Parent() {
    const [tick, setTick] = React.useState(0);
    const inspection = useCfGridInspection({
      mapWorkspaceId: "manual",
      currentWorkspaceDir: "/ws/inline",
      authorizedWorkspaceDirs: ["/ws/inline"],
    });
    return React.createElement(
      "div",
      null,
      React.createElement(
        "button",
        { type: "button", "data-testid": "rerender", onClick: () => setTick((n) => n + 1) },
        `tick:${tick}`,
      ),
      React.createElement(
        "div",
        { "data-testid": "selected-cube" },
        inspection.activeTarget?.cfGridRelPath ?? "none",
      ),
      React.createElement(InsarCfGridMountPanel, {
        workspaceDir: "/ws/inline",
        mapWorkspaceId: "manual",
        onSelectInspectSource: (sel) => {
          inspection.selectTarget(
            sel && sel.source.kind === "cf_grid"
              ? {
                  workspaceDir: sel.workspaceDir,
                  cfGridRelPath: sel.source.cfGridRelPath,
                  layerId: sel.layerId,
                  displayName: sel.entry?.display_name,
                }
              : null,
          );
        },
      }),
    );
  }

  const view = render(
    React.createElement(I18nProvider, { initialLocale: "en" }, React.createElement(Parent)),
  );

  await waitFor(() => {
    assert.ok(view.queryByTestId("cf-grid-mount-cube_inline.nc") !== null);
  });
  assert.equal(listCalls, 1);

  fireEvent.click(view.getByTestId("cf-grid-mount-cube_inline.nc"));
  await waitFor(() => {
    assert.equal(view.getByTestId("selected-cube").textContent, "cube_inline.nc");
  });

  fireEvent.click(view.getByTestId("rerender"));
  fireEvent.click(view.getByTestId("rerender"));
  assert.equal(listCalls, 1);
  assert.equal(view.getByTestId("selected-cube").textContent, "cube_inline.nc");
});

test("useCfGridInspection clears stale pixelData on failure, resets on workspace switch, clears pins on ref change, and respects closeInspection", async () => {
  let failNext = false;
  let queryCount = 0;
  const layerId = makeCfGridLayerId("/ws/a", "cube_a.nc");
  unifiedMapLayerStore.upsertLayer("manual", {
    id: layerId,
    origin: "insar_product",
    renderKind: "cog_image",
    title: "cube_a",
    hydrationStatus: "ready",
    pinned: true,
    removable: true,
    reorderable: true,
    swipeEligible: true,
    style: { visible: true, opacity: 0.85, blendMode: "normal" },
    provenance: { fileFormat: "insar", mintpyWorkspaceDir: "/ws/a", filePath: "cube_a.nc" },
    payload: { renderKind: "cog_image", bounds: [108.9, 30.9, 109.1, 31.1] },
    metadata: {
      cfGrid: true,
      workspaceDir: "/ws/a",
      cfGridRelPath: "cube_a.nc",
      displayName: "cube_a",
      cfLayer: "velocity",
      epochDate: null,
      minCoherence: null,
      useValidMask: true,
      colormapId: "roma",
      vabsOverride: null,
    },
  });

  setInsarTsTestAdapterForTests({
    queryPoint: async (req) => {
      queryCount += 1;
      if (failNext) throw new Error("Simulated query failure");
      return {
        status: "ok",
        row: 1,
        col: 1,
        lat: req.lat ?? 31.0,
        lon: req.lon ?? 109.0,
        unit: "mm",
        los_sign: "positive_toward_satellite",
        dates: ["20240101", "20240113"],
        raw_mm: [0, 3],
        corrected_mm: [0, 3],
        fitted_mm: [0, 3],
        residual_mm: [0, 0],
        invariant_flags: [],
      };
    },
  });

  function Harness({ wsDir }: { wsDir: string }) {
    const hook = useCfGridInspection({
      mapWorkspaceId: "manual",
      currentWorkspaceDir: wsDir,
      authorizedWorkspaceDirs: [wsDir],
    });
    return React.createElement(
      "div",
      null,
      React.createElement(
        "button",
        {
          type: "button",
          "data-testid": "select",
          onClick: () =>
            hook.selectTarget({ workspaceDir: "/ws/a", cfGridRelPath: "cube_a.nc", layerId }),
        },
        "select",
      ),
      React.createElement(
        "button",
        { type: "button", "data-testid": "click-map", onClick: () => hook.handleMapClick(31.0, 109.0) },
        "click-map",
      ),
      React.createElement(
        "button",
        {
          type: "button",
          "data-testid": "pin",
          onClick: () =>
            hook.setPinnedPoints([
              { id: "p1", label: "P1", lat: 31.0, lon: 109.0, dates: ["20240101"], valuesMm: [0] },
            ]),
        },
        "pin",
      ),
      React.createElement(
        "button",
        {
          type: "button",
          "data-testid": "set-ref",
          onClick: () => hook.handleSetReferencePixel({ lat: 31.01, lon: 109.01, row: 0, col: 0 }),
        },
        "set-ref",
      ),
      React.createElement(
        "button",
        { type: "button", "data-testid": "close", onClick: () => hook.closeInspection() },
        "close",
      ),
      React.createElement("div", { "data-testid": "target" }, hook.activeTarget?.cfGridRelPath ?? "none"),
      React.createElement("div", { "data-testid": "has-pixel" }, hook.pixelData ? "yes" : "no"),
      React.createElement("div", { "data-testid": "pin-count" }, String(hook.pinnedPoints.length)),
      React.createElement("div", { "data-testid": "error" }, hook.pointError ?? ""),
      React.createElement("div", { "data-testid": "inspect-active" }, hook.inspectActive ? "yes" : "no"),
    );
  }

  const view = render(React.createElement(Harness, { wsDir: "/ws/a" }));
  fireEvent.click(view.getByTestId("select"));
  fireEvent.click(view.getByTestId("click-map"));
  await waitFor(() => assert.equal(view.getByTestId("has-pixel").textContent, "yes"));

  // Changing reference pixel clears pinned comparison snapshots.
  fireEvent.click(view.getByTestId("pin"));
  assert.equal(view.getByTestId("pin-count").textContent, "1");
  fireEvent.click(view.getByTestId("set-ref"));
  await waitFor(() => assert.equal(view.getByTestId("pin-count").textContent, "0"));

  // Failed query clears stale pixelData and surfaces pointError.
  failNext = true;
  fireEvent.click(view.getByTestId("click-map"));
  await waitFor(() => assert.equal(view.getByTestId("has-pixel").textContent, "no"));
  assert.match(view.getByTestId("error").textContent ?? "", /Simulated query failure/);

  // closeInspection turns off inspectActive so subsequent clicks do not re-query.
  const countBeforeClose = queryCount;
  fireEvent.click(view.getByTestId("close"));
  assert.equal(view.getByTestId("inspect-active").textContent, "no");
  fireEvent.click(view.getByTestId("click-map"));
  assert.equal(queryCount, countBeforeClose);

  // Switching workspace resets active target even with mount panel closed.
  fireEvent.click(view.getByTestId("select"));
  assert.equal(view.getByTestId("target").textContent, "cube_a.nc");
  view.rerender(React.createElement(Harness, { wsDir: "/ws/b" }));
  await waitFor(() => assert.equal(view.getByTestId("target").textContent, "none"));
});

test("auto-reattach forwards colormap/vabs overrides and skips commit when layer is already ready", async () => {
  const seenRender: Array<Record<string, unknown>> = [];
  let resolvePending: ((v: InsarTsRenderCfGridOverlayResponse) => void) | null = null;
  const legacyId = "insar-cf:legacy_cube.nc";
  unifiedMapLayerStore.upsertLayer("manual", {
    id: legacyId,
    origin: "insar_product",
    renderKind: "cog_image",
    title: "legacy_cube",
    hydrationStatus: "pending_reattach",
    pinned: true,
    removable: true,
    reorderable: true,
    swipeEligible: true,
    style: { visible: true, opacity: 0.77, blendMode: "normal" },
    provenance: { fileFormat: "insar", mintpyWorkspaceDir: "/ws/reattach", filePath: "legacy_cube.nc" },
    payload: { renderKind: "cog_image", bounds: [108.9, 30.9, 109.1, 31.1] },
    metadata: {
      cfGrid: true,
      workspaceDir: "/ws/reattach",
      cfGridRelPath: "legacy_cube.nc",
      displayName: "legacy_cube",
      cfLayer: "velocity",
      epochDate: null,
      minCoherence: null,
      useValidMask: true,
      colormapId: "vik",
      vabsOverride: 25,
    },
  });

  setInsarTsTestAdapterForTests({
    renderCfGridOverlay: (req) => {
      seenRender.push(req as unknown as Record<string, unknown>);
      return new Promise((resolve) => {
        resolvePending = resolve;
      });
    },
  });

  function ReattachHarness() {
    useCfGridInspection({
      mapWorkspaceId: "manual",
      currentWorkspaceDir: "/ws/reattach",
      authorizedWorkspaceDirs: ["/ws/reattach"],
    });
    return null;
  }

  render(React.createElement(ReattachHarness));
  await waitFor(() => assert.equal(seenRender.length, 1));
  assert.equal(seenRender[0].colormap_override, "vik");
  assert.equal(seenRender[0].vabs_override, 25);

  // Transition the layer to `ready` with a newer image before the pending reattach resolves.
  const newer = makeOverlay("legacy_cube.nc", "velocity");
  act(() => {
    unifiedMapLayerStore.upsertLayer("manual", {
      id: legacyId,
      origin: "insar_product",
      renderKind: "cog_image",
      title: "newer_title",
      hydrationStatus: "ready",
      pinned: true,
      removable: true,
      reorderable: true,
      swipeEligible: true,
      style: { visible: true, opacity: 0.9, blendMode: "normal" },
      provenance: { fileFormat: "insar", mintpyWorkspaceDir: "/ws/reattach", filePath: "legacy_cube.nc" },
      payload: { renderKind: "cog_image", imageUrl: newer.data_url, bounds: newer.bounds_wgs84 },
      metadata: {
        cfGrid: true,
        workspaceDir: "/ws/reattach",
        cfGridRelPath: "legacy_cube.nc",
        displayName: "newer_title",
        cfLayer: "velocity",
        epochDate: null,
        minCoherence: null,
        useValidMask: true,
        colormapId: "roma",
        vabsOverride: null,
      },
    });
  });

  await act(async () => {
    resolvePending?.(makeOverlay("legacy_cube.nc", "dem_height"));
  });
  const live = unifiedMapLayerStore.getWorkspaceSnapshot("manual").layersById[legacyId];
  assert.equal(live?.title, "newer_title");
});

test("selecting a ready mounted cube hydrates its stored legend and legacy R1 IDs remove cleanly", async () => {
  const legacyId = "insar-cf:legacy_r1.nc";
  unifiedMapLayerStore.upsertLayer("manual", {
    id: legacyId,
    origin: "insar_product",
    renderKind: "cog_image",
    title: "legacy_r1",
    hydrationStatus: "ready",
    pinned: true,
    removable: true,
    reorderable: true,
    swipeEligible: true,
    style: {
      visible: true,
      opacity: 0.85,
      blendMode: "normal",
      legend: {
        title: "legacy_r1 (vel_sbas)",
        unit: "mm/yr",
        min: -42,
        max: 42,
        palette: ["#0000ff", "#ffffff", "#ff0000"],
        zeroAnchored: true,
      },
    },
    provenance: { fileFormat: "insar", mintpyWorkspaceDir: "/ws/r1", filePath: "legacy_r1.nc" },
    payload: { renderKind: "cog_image", bounds: [108.9, 30.9, 109.1, 31.1] },
    metadata: {
      cfGrid: true,
      workspaceDir: "/ws/r1",
      cfGridRelPath: "legacy_r1.nc",
      displayName: "legacy_r1",
      cfLayer: "velocity",
      epochDate: null,
      minCoherence: null,
      useValidMask: true,
      colormapId: "roma",
      vabsOverride: null,
    },
  });

  setInsarTsTestAdapterForTests({
    listCfGrids: async () => ({
      entries: [makeEntry("legacy_r1.nc", "legacy_r1")],
      truncated: false,
      scanned_entries: 1,
      rejected_count: 0,
    }),
  });

  const view = render(
    React.createElement(
      I18nProvider,
      { initialLocale: "en" },
      React.createElement(InsarCfGridMountPanel, {
        workspaceDir: "/ws/r1",
        mapWorkspaceId: "manual",
      }),
    ),
  );

  await waitFor(() => {
    assert.ok(view.queryByTestId("cf-grid-select-legacy_r1.nc") !== null);
  });
  fireEvent.click(view.getByTestId("cf-grid-select-legacy_r1.nc"));
  await waitFor(() => {
    assert.ok(view.queryByTestId("cf-grid-legend") !== null);
  });
  assert.match(view.getByTestId("cf-grid-legend").textContent ?? "", /-42\.00/);
  assert.match(view.getByTestId("cf-grid-legend").textContent ?? "", /42\.00/);

  fireEvent.click(view.getByTestId("cf-grid-unmount-legacy_r1.nc"));
  assert.equal(unifiedMapLayerStore.getWorkspaceSnapshot("manual").layersById[legacyId], undefined);
});

test("two mounted panels share one target cleanly without cross-panel clear or scope reset", async () => {
  const idA = makeCfGridLayerId("/ws/p1", "cube_a.nc");
  const idB = makeCfGridLayerId("/ws/p2", "cube_b.nc");
  unifiedMapLayerStore.upsertLayer("manual", {
    id: idA,
    origin: "insar_product",
    renderKind: "cog_image",
    title: "cube_a",
    hydrationStatus: "ready",
    pinned: true,
    removable: true,
    reorderable: true,
    swipeEligible: true,
    style: { visible: true, opacity: 0.85, blendMode: "normal" },
    provenance: { fileFormat: "insar", mintpyWorkspaceDir: "/ws/p1", filePath: "cube_a.nc" },
    payload: { renderKind: "cog_image", bounds: [108.9, 30.9, 109.1, 31.1] },
    metadata: {
      cfGrid: true,
      workspaceDir: "/ws/p1",
      cfGridRelPath: "cube_a.nc",
      displayName: "cube_a",
      cfLayer: "velocity",
      epochDate: null,
      minCoherence: null,
      useValidMask: true,
      colormapId: "roma",
      vabsOverride: null,
    },
  });
  unifiedMapLayerStore.upsertLayer("manual", {
    id: idB,
    origin: "insar_product",
    renderKind: "cog_image",
    title: "cube_b",
    hydrationStatus: "ready",
    pinned: true,
    removable: true,
    reorderable: true,
    swipeEligible: true,
    style: { visible: true, opacity: 0.85, blendMode: "normal" },
    provenance: { fileFormat: "insar", mintpyWorkspaceDir: "/ws/p2", filePath: "cube_b.nc" },
    payload: { renderKind: "cog_image", bounds: [109.0, 31.0, 109.2, 31.2] },
    metadata: {
      cfGrid: true,
      workspaceDir: "/ws/p2",
      cfGridRelPath: "cube_b.nc",
      displayName: "cube_b",
      cfLayer: "velocity",
      epochDate: null,
      minCoherence: null,
      useValidMask: true,
      colormapId: "roma",
      vabsOverride: null,
    },
  });

  setInsarTsTestAdapterForTests({
    listCfGrids: async (req) => ({
      entries:
        req.workspace_dir === "/ws/p2"
          ? [makeEntry("cube_b.nc", "cube_b")]
          : [makeEntry("cube_a.nc", "cube_a")],
      truncated: false,
      scanned_entries: 1,
      rejected_count: 0,
    }),
  });

  function TwoPanels({ panelAWs }: { panelAWs: string }) {
    const inspection = useCfGridInspection({
      mapWorkspaceId: "manual",
      currentMapWorkspaceDir: panelAWs,
      currentInsarWorkspaceDir: "/ws/p2",
      authorizedWorkspaceDirs: [panelAWs, "/ws/p2"],
    });
    return React.createElement(
      "div",
      null,
      React.createElement(
        "div",
        { "data-testid": "shared-target" },
        inspection.activeTarget
          ? `${inspection.activeTarget.ownerContext}:${inspection.activeTarget.cfGridRelPath}`
          : "none",
      ),
      React.createElement(InsarCfGridMountPanel, {
        workspaceDir: panelAWs,
        mapWorkspaceId: "manual",
        activeTarget: inspection.activeTarget,
        onClearInspectSourceIfMatches: inspection.clearTargetIfMatches,
        onSelectInspectSource: (sel) =>
          inspection.selectTarget(
            sel && sel.source.kind === "cf_grid"
              ? {
                  workspaceDir: sel.workspaceDir,
                  cfGridRelPath: sel.source.cfGridRelPath,
                  layerId: sel.layerId,
                  ownerContext: "map",
                }
              : null,
          ),
      }),
      React.createElement(InsarCfGridMountPanel, {
        workspaceDir: "/ws/p2",
        mapWorkspaceId: "manual",
        activeTarget: inspection.activeTarget,
        onClearInspectSourceIfMatches: inspection.clearTargetIfMatches,
        onSelectInspectSource: (sel) =>
          inspection.selectTarget(
            sel && sel.source.kind === "cf_grid"
              ? {
                  workspaceDir: sel.workspaceDir,
                  cfGridRelPath: sel.source.cfGridRelPath,
                  layerId: sel.layerId,
                  ownerContext: "insar",
                }
              : null,
          ),
      }),
    );
  }

  const view = render(
    React.createElement(
      I18nProvider,
      { initialLocale: "en" },
      React.createElement(TwoPanels, { panelAWs: "/ws/p1" }),
    ),
  );

  await waitFor(() => {
    assert.ok(view.queryByTestId("cf-grid-select-cube_b.nc") !== null);
    assert.ok(view.queryByTestId("cf-grid-unmount-cube_a.nc") !== null);
  });

  // Select Cube B owned by Panel B (insar context).
  fireEvent.click(view.getByTestId("cf-grid-select-cube_b.nc"));
  assert.equal(view.getByTestId("shared-target").textContent, "insar:cube_b.nc");

  // Unmounting Cube A in Panel A must NOT clear Cube B!
  fireEvent.click(view.getByTestId("cf-grid-unmount-cube_a.nc"));
  assert.equal(view.getByTestId("shared-target").textContent, "insar:cube_b.nc");

  // Switching Panel A's map workspace must NOT clear Cube B owned by insar context!
  view.rerender(
    React.createElement(
      I18nProvider,
      { initialLocale: "en" },
      React.createElement(TwoPanels, { panelAWs: "/ws/p3" }),
    ),
  );
  await waitFor(() => {
    assert.equal(view.getByTestId("shared-target").textContent, "insar:cube_b.nc");
  });
});

test("auto-reattach discards stale pending render when pending params mutate mid-flight", async () => {
  const layerId = makeCfGridLayerId("/ws/pend", "mutate.nc");
  const resolvers: Array<(v: InsarTsRenderCfGridOverlayResponse) => void> = [];
  const seenColors: string[] = [];

  unifiedMapLayerStore.upsertLayer("manual", {
    id: layerId,
    origin: "insar_product",
    renderKind: "cog_image",
    title: "mutate",
    hydrationStatus: "pending_reattach",
    pinned: true,
    removable: true,
    reorderable: true,
    swipeEligible: true,
    style: { visible: true, opacity: 0.8, blendMode: "normal" },
    provenance: { fileFormat: "insar", mintpyWorkspaceDir: "/ws/pend", filePath: "mutate.nc" },
    payload: { renderKind: "cog_image", bounds: [108.9, 30.9, 109.1, 31.1] },
    metadata: {
      cfGrid: true,
      workspaceDir: "/ws/pend",
      cfGridRelPath: "mutate.nc",
      displayName: "mutate",
      cfLayer: "velocity",
      epochDate: null,
      minCoherence: null,
      useValidMask: true,
      colormapId: "roma",
      vabsOverride: null,
    },
  });

  setInsarTsTestAdapterForTests({
    renderCfGridOverlay: (req) => {
      seenColors.push(req.colormap_override ?? "none");
      return new Promise((resolve) => {
        resolvers.push(resolve);
      });
    },
  });

  function Harness() {
    useCfGridInspection({
      mapWorkspaceId: "manual",
      currentMapWorkspaceDir: "/ws/pend",
      authorizedWorkspaceDirs: ["/ws/pend"],
    });
    return null;
  }

  render(React.createElement(Harness));
  await waitFor(() => assert.equal(seenColors.length, 1));
  assert.equal(seenColors[0], "roma");

  // Mutate pending params (same createdAt, same pending_reattach) -> triggers second attempt.
  const existing = unifiedMapLayerStore.getWorkspaceSnapshot("manual").layersById[layerId];
  act(() => {
    unifiedMapLayerStore.upsertLayer("manual", {
      id: layerId,
      createdAt: existing.createdAt,
      origin: "insar_product",
      renderKind: "cog_image",
      title: "mutate",
      hydrationStatus: "pending_reattach",
      pinned: true,
      removable: true,
      reorderable: true,
      swipeEligible: true,
      style: { visible: true, opacity: 0.8, blendMode: "normal" },
      provenance: { fileFormat: "insar", mintpyWorkspaceDir: "/ws/pend", filePath: "mutate.nc" },
      payload: { renderKind: "cog_image", bounds: [108.9, 30.9, 109.1, 31.1] },
      metadata: {
        cfGrid: true,
        workspaceDir: "/ws/pend",
        cfGridRelPath: "mutate.nc",
        displayName: "mutate",
        cfLayer: "velocity",
        epochDate: null,
        minCoherence: 0.5,
        useValidMask: true,
        colormapId: "vik",
        vabsOverride: null,
      },
    });
  });
  await waitFor(() => assert.equal(seenColors.length, 2));
  assert.equal(seenColors[1], "vik");

  // Resolve stale first render first: must be discarded!
  await act(async () => {
    resolvers[0]({ ...makeOverlay("mutate.nc", "velocity"), colormap_id: "roma" });
  });
  assert.equal(
    unifiedMapLayerStore.getWorkspaceSnapshot("manual").layersById[layerId]?.hydrationStatus,
    "pending_reattach",
  );

  // Resolve current second render: must commit!
  await act(async () => {
    resolvers[1]({ ...makeOverlay("mutate.nc", "velocity"), colormap_id: "vik" });
  });
  const finalLayer = unifiedMapLayerStore.getWorkspaceSnapshot("manual").layersById[layerId];
  assert.equal(finalLayer?.hydrationStatus, "ready");
  assert.equal(finalLayer?.style.colormapId, "vik");
});

test("removing unrelated layer during render completes active render cleanly, and switching scope clears stale rows immediately", async () => {
  const idB = makeCfGridLayerId("/ws/busy", "cube_b.nc");
  unifiedMapLayerStore.upsertLayer("manual", {
    id: idB,
    origin: "insar_product",
    renderKind: "cog_image",
    title: "cube_b",
    hydrationStatus: "ready",
    pinned: true,
    removable: true,
    reorderable: true,
    swipeEligible: true,
    style: { visible: true, opacity: 0.85, blendMode: "normal" },
    provenance: { fileFormat: "insar", mintpyWorkspaceDir: "/ws/busy", filePath: "cube_b.nc" },
    payload: { renderKind: "cog_image", bounds: [108.9, 30.9, 109.1, 31.1] },
    metadata: {
      cfGrid: true,
      workspaceDir: "/ws/busy",
      cfGridRelPath: "cube_b.nc",
      displayName: "cube_b",
      cfLayer: "velocity",
      epochDate: null,
      minCoherence: null,
      useValidMask: true,
      colormapId: "roma",
      vabsOverride: null,
    },
  });

  let resolveRenderA: ((v: InsarTsRenderCfGridOverlayResponse) => void) | null = null;
  let resolveListS2: ((v: { entries: CfGridDiscoveryEntry[]; truncated: boolean; scanned_entries: number; rejected_count: number }) => void) | null = null;

  setInsarTsTestAdapterForTests({
    listCfGrids: async (req) => {
      if (req.workspace_dir === "/ws/busy") {
        return {
          entries: [makeEntry("cube_a.nc", "cube_a"), makeEntry("cube_b.nc", "cube_b")],
          truncated: false,
          scanned_entries: 2,
          rejected_count: 0,
        };
      }
      return new Promise((resolve) => {
        resolveListS2 = resolve;
      });
    },
    renderCfGridOverlay: () =>
      new Promise((resolve) => {
        resolveRenderA = resolve;
      }),
  });

  const view = render(
    React.createElement(
      I18nProvider,
      { initialLocale: "en" },
      React.createElement(InsarCfGridMountPanel, {
        workspaceDir: "/ws/busy",
        mapWorkspaceId: "manual",
      }),
    ),
  );

  await waitFor(() => {
    assert.ok(view.queryByTestId("cf-grid-mount-cube_a.nc") !== null);
    assert.ok(view.queryByTestId("cf-grid-unmount-cube_b.nc") !== null);
  });

  // Start rendering Cube A, then remove unrelated Cube B mid-flight.
  fireEvent.click(view.getByTestId("cf-grid-mount-cube_a.nc"));
  fireEvent.click(view.getByTestId("cf-grid-unmount-cube_b.nc"));
  assert.equal(unifiedMapLayerStore.getWorkspaceSnapshot("manual").layersById[idB], undefined);

  await act(async () => {
    resolveRenderA?.(makeOverlay("cube_a.nc", "velocity"));
  });
  await waitFor(() => {
    assert.ok(view.queryByTestId("cf-grid-active-controls") !== null);
  });
  assert.equal(
    unifiedMapLayerStore.getWorkspaceSnapshot("manual").layersById[
      makeCfGridLayerId("/ws/busy", "cube_a.nc")
    ]?.hydrationStatus,
    "ready",
  );

  // Switch workspaceDir to /ws/next while its listCfGrids is pending: old rows vanish immediately!
  view.rerender(
    React.createElement(
      I18nProvider,
      { initialLocale: "en" },
      React.createElement(InsarCfGridMountPanel, {
        workspaceDir: "/ws/next",
        mapWorkspaceId: "manual",
      }),
    ),
  );
  assert.equal(view.queryByTestId("cf-grid-item-cube_a.nc"), null);

  await act(async () => {
    resolveListS2?.({
      entries: [makeEntry("cube_next.nc", "cube_next")],
      truncated: false,
      scanned_entries: 1,
      rejected_count: 0,
    });
  });
  await waitFor(() => {
    assert.ok(view.queryByTestId("cf-grid-item-cube_next.nc") !== null);
  });
});

test("R4-M1: two panels sharing the same workspaceDir respect ownerContext on scope reset", async () => {
  const sharedWs = "/ws/shared_same_root";
  const idB = makeCfGridLayerId(sharedWs, "cube_b.nc");
  unifiedMapLayerStore.upsertLayer("manual", {
    id: idB,
    origin: "insar_product",
    renderKind: "cog_image",
    title: "cube_b",
    hydrationStatus: "ready",
    pinned: true,
    removable: true,
    reorderable: true,
    swipeEligible: true,
    style: { visible: true, opacity: 0.85, blendMode: "normal" },
    provenance: { fileFormat: "insar", mintpyWorkspaceDir: sharedWs, filePath: "cube_b.nc" },
    payload: { renderKind: "cog_image", bounds: [108.9, 30.9, 109.1, 31.1] },
    metadata: {
      cfGrid: true,
      workspaceDir: sharedWs,
      cfGridRelPath: "cube_b.nc",
      displayName: "cube_b",
      cfLayer: "velocity",
      epochDate: null,
      minCoherence: null,
      useValidMask: true,
      colormapId: "roma",
      vabsOverride: null,
    },
  });

  setInsarTsTestAdapterForTests({
    listCfGrids: async () => ({
      entries: [makeEntry("cube_b.nc", "cube_b")],
      truncated: false,
      scanned_entries: 1,
      rejected_count: 0,
    }),
  });

  function SharedRootTwoPanels({ mapWs }: { mapWs: string }) {
    const inspection = useCfGridInspection({
      mapWorkspaceId: "manual",
      currentMapWorkspaceDir: mapWs,
      currentInsarWorkspaceDir: sharedWs,
      authorizedWorkspaceDirs: [mapWs, sharedWs],
    });
    return React.createElement(
      "div",
      null,
      React.createElement(
        "div",
        { "data-testid": "shared-owner-target" },
        inspection.activeTarget
          ? `${inspection.activeTarget.ownerContext}:${inspection.activeTarget.cfGridRelPath}`
          : "none",
      ),
      React.createElement(InsarCfGridMountPanel, {
        workspaceDir: mapWs,
        mapWorkspaceId: "manual",
        ownerContext: "map",
        activeTarget: inspection.activeTarget,
        getSelectionIntentRev: inspection.getSelectionIntentRev,
        onClearInspectSourceIfMatches: inspection.clearTargetIfMatches,
        onSelectInspectSource: (sel) =>
          inspection.selectTarget(
            sel && sel.source.kind === "cf_grid"
              ? {
                  workspaceDir: sel.workspaceDir,
                  cfGridRelPath: sel.source.cfGridRelPath,
                  layerId: sel.layerId,
                  ownerContext: "map",
                }
              : null,
          ),
      }),
      React.createElement(InsarCfGridMountPanel, {
        workspaceDir: sharedWs,
        mapWorkspaceId: "manual",
        ownerContext: "insar",
        activeTarget: inspection.activeTarget,
        getSelectionIntentRev: inspection.getSelectionIntentRev,
        onClearInspectSourceIfMatches: inspection.clearTargetIfMatches,
        onSelectInspectSource: (sel) =>
          inspection.selectTarget(
            sel && sel.source.kind === "cf_grid"
              ? {
                  workspaceDir: sel.workspaceDir,
                  cfGridRelPath: sel.source.cfGridRelPath,
                  layerId: sel.layerId,
                  ownerContext: "insar",
                }
              : null,
          ),
      }),
    );
  }

  const view = render(
    React.createElement(
      I18nProvider,
      { initialLocale: "en" },
      React.createElement(SharedRootTwoPanels, { mapWs: sharedWs }),
    ),
  );
  await waitFor(() => assert.equal(view.getAllByTestId("cf-grid-select-cube_b.nc").length, 2));
  fireEvent.click(view.getAllByTestId("cf-grid-select-cube_b.nc")[1]);
  assert.equal(view.getByTestId("shared-owner-target").textContent, "insar:cube_b.nc");

  // Map panel switches workspace away from sharedWs; insar-owned Cube B MUST survive.
  view.rerender(
    React.createElement(
      I18nProvider,
      { initialLocale: "en" },
      React.createElement(SharedRootTwoPanels, { mapWs: "/ws/other_map" }),
    ),
  );
  await waitFor(() => {
    assert.equal(view.getByTestId("shared-owner-target").textContent, "insar:cube_b.nc");
  });
});

test("R4-M2: same-cube applied parameter and legend edits sync across both mounted panels", async () => {
  const ws = "/ws/sync_same_cube";
  const idA = makeCfGridLayerId(ws, "cube_sync.nc");
  const entryA = makeEntry("cube_sync.nc", "cube_sync");
  unifiedMapLayerStore.upsertLayer("manual", {
    id: idA,
    origin: "insar_product",
    renderKind: "cog_image",
    title: "cube_sync",
    hydrationStatus: "ready",
    pinned: true,
    removable: true,
    reorderable: true,
    swipeEligible: true,
    style: {
      visible: true,
      opacity: 0.85,
      blendMode: "normal",
      legend: {
        title: "cube_sync (vel_sbas)",
        unit: "mm/yr",
        min: -10,
        max: 10,
        palette: ["#0000ff", "#ff0000"],
        zeroAnchored: true,
      },
    },
    provenance: { fileFormat: "insar", mintpyWorkspaceDir: ws, filePath: "cube_sync.nc" },
    payload: { renderKind: "cog_image", bounds: [108.9, 30.9, 109.1, 31.1] },
    metadata: {
      cfGrid: true,
      workspaceDir: ws,
      cfGridRelPath: "cube_sync.nc",
      displayName: "cube_sync",
      cfLayer: "velocity",
      epochDate: null,
      minCoherence: null,
      useValidMask: true,
      colormapId: "roma",
      vabsOverride: null,
    },
  });

  setInsarTsTestAdapterForTests({
    listCfGrids: async () => ({
      entries: [entryA],
      truncated: false,
      scanned_entries: 1,
      rejected_count: 0,
    }),
  });

  const seenOpenDrawerOverlays: Array<unknown> = [];
  function TwoSameCubePanels() {
    const inspection = useCfGridInspection({
      mapWorkspaceId: "manual",
      currentMapWorkspaceDir: ws,
      currentInsarWorkspaceDir: ws,
      authorizedWorkspaceDirs: [ws],
    });
    return React.createElement(
      "div",
      null,
      React.createElement(
        "div",
        { "data-testid": "panel-one" },
        React.createElement(InsarCfGridMountPanel, {
          workspaceDir: ws,
          mapWorkspaceId: "manual",
          ownerContext: "map",
          activeTarget: inspection.activeTarget,
          getSelectionIntentRev: inspection.getSelectionIntentRev,
          onClearInspectSourceIfMatches: inspection.clearTargetIfMatches,
          onOpenDrawer: inspection.openDrawer,
          onSelectInspectSource: (sel) => {
            seenOpenDrawerOverlays.push(sel?.overlay ?? null);
            inspection.selectTarget(
              sel && sel.source.kind === "cf_grid"
                ? {
                    workspaceDir: sel.workspaceDir,
                    cfGridRelPath: sel.source.cfGridRelPath,
                    layerId: sel.layerId,
                    ownerContext: "map",
                    overlay: sel.overlay,
                  }
                : null,
            );
          },
        }),
      ),
      React.createElement(
        "div",
        { "data-testid": "panel-two" },
        React.createElement(InsarCfGridMountPanel, {
          workspaceDir: ws,
          mapWorkspaceId: "manual",
          ownerContext: "insar",
          activeTarget: inspection.activeTarget,
          getSelectionIntentRev: inspection.getSelectionIntentRev,
          onClearInspectSourceIfMatches: inspection.clearTargetIfMatches,
          onOpenDrawer: inspection.openDrawer,
          onSelectInspectSource: (sel) => {
            seenOpenDrawerOverlays.push(sel?.overlay ?? null);
            inspection.selectTarget(
              sel && sel.source.kind === "cf_grid"
                ? {
                    workspaceDir: sel.workspaceDir,
                    cfGridRelPath: sel.source.cfGridRelPath,
                    layerId: sel.layerId,
                    ownerContext: "insar",
                    overlay: sel.overlay,
                  }
                : null,
            );
          },
        }),
      ),
    );
  }

  const view = render(
    React.createElement(I18nProvider, { initialLocale: "en" }, React.createElement(TwoSameCubePanels)),
  );
  await waitFor(() => assert.equal(view.getAllByTestId("cf-grid-select-cube_sync.nc").length, 2));
  fireEvent.click(view.getAllByTestId("cf-grid-select-cube_sync.nc")[0]);
  await waitFor(() => assert.equal(view.getAllByTestId("cf-grid-legend").length, 2));

  // Mutate the live store layer to cum_disp, epoch 20240113, minCoherence=0.6, legend [-33, 33].
  act(() => {
    unifiedMapLayerStore.upsertLayer("manual", {
      id: idA,
      origin: "insar_product",
      renderKind: "cog_image",
      title: "cube_sync",
      hydrationStatus: "ready",
      pinned: true,
      removable: true,
      reorderable: true,
      swipeEligible: true,
      style: {
        visible: true,
        opacity: 0.85,
        blendMode: "normal",
        legend: {
          title: "cube_sync (cum_disp)",
          unit: "mm",
          min: -33,
          max: 33,
          palette: ["#0044ff", "#ff4400"],
          zeroAnchored: true,
        },
      },
      provenance: { fileFormat: "insar", mintpyWorkspaceDir: ws, filePath: "cube_sync.nc" },
      payload: { renderKind: "cog_image", bounds: [108.9, 30.9, 109.1, 31.1] },
      metadata: {
        cfGrid: true,
        workspaceDir: ws,
        cfGridRelPath: "cube_sync.nc",
        displayName: "cube_sync",
        cfLayer: "cum_disp",
        epochDate: "20240113",
        minCoherence: 0.6,
        useValidMask: true,
        colormapId: "roma",
        vabsOverride: null,
      },
    });
  });

  await waitFor(() => {
    const legends = view.getAllByTestId("cf-grid-legend");
    assert.match(legends[1].textContent ?? "", /-33\.00/);
    assert.match(legends[1].textContent ?? "", /33\.00/);
  });
  const epochValues = view.getAllByTestId("cf-grid-epoch-value");
  assert.equal(epochValues[1].textContent, "2024-01-13");
  const cohSliders = view.getAllByTestId("cf-grid-min-coh-slider") as HTMLInputElement[];
  assert.equal(cohSliders[1].value, "0.6");

  // Open Drawer from Panel 2 passes live-aligned overlay (null when no stale overlay matches).
  seenOpenDrawerOverlays.length = 0;
  fireEvent.click(view.getAllByTestId("cf-grid-open-drawer-btn")[1]);
  assert.equal(seenOpenDrawerOverlays[0], null);
});

test("R4-M3: late render completion from Panel A cannot hijack newer Cube B selected in Panel B", async () => {
  const ws = "/ws/race_rev";
  const idB = makeCfGridLayerId(ws, "cube_b.nc");
  unifiedMapLayerStore.upsertLayer("manual", {
    id: idB,
    origin: "insar_product",
    renderKind: "cog_image",
    title: "cube_b",
    hydrationStatus: "ready",
    pinned: true,
    removable: true,
    reorderable: true,
    swipeEligible: true,
    style: { visible: true, opacity: 0.85, blendMode: "normal" },
    provenance: { fileFormat: "insar", mintpyWorkspaceDir: ws, filePath: "cube_b.nc" },
    payload: { renderKind: "cog_image", bounds: [109.0, 31.0, 109.2, 31.2] },
    metadata: {
      cfGrid: true,
      workspaceDir: ws,
      cfGridRelPath: "cube_b.nc",
      displayName: "cube_b",
      cfLayer: "velocity",
      epochDate: null,
      minCoherence: null,
      useValidMask: true,
      colormapId: "roma",
      vabsOverride: null,
    },
  });

  let resolveRenderA: ((v: InsarTsRenderCfGridOverlayResponse) => void) | null = null;
  setInsarTsTestAdapterForTests({
    listCfGrids: async () => ({
      entries: [makeEntry("cube_a.nc", "cube_a"), makeEntry("cube_b.nc", "cube_b")],
      truncated: false,
      scanned_entries: 2,
      rejected_count: 0,
    }),
    renderCfGridOverlay: () =>
      new Promise((resolve) => {
        resolveRenderA = resolve;
      }),
  });

  function RaceHarness() {
    const inspection = useCfGridInspection({
      mapWorkspaceId: "manual",
      currentMapWorkspaceDir: ws,
      currentInsarWorkspaceDir: ws,
      authorizedWorkspaceDirs: [ws],
    });
    return React.createElement(
      "div",
      null,
      React.createElement(
        "div",
        { "data-testid": "race-target" },
        inspection.activeTarget?.cfGridRelPath ?? "none",
      ),
      React.createElement(
        "div",
        { "data-testid": "race-panel-a" },
        React.createElement(InsarCfGridMountPanel, {
          workspaceDir: ws,
          mapWorkspaceId: "manual",
          ownerContext: "map",
          activeTarget: inspection.activeTarget,
          getSelectionIntentRev: inspection.getSelectionIntentRev,
          onClearInspectSourceIfMatches: inspection.clearTargetIfMatches,
          onSelectInspectSource: (sel) =>
            inspection.selectTarget(
              sel && sel.source.kind === "cf_grid"
                ? {
                    workspaceDir: sel.workspaceDir,
                    cfGridRelPath: sel.source.cfGridRelPath,
                    layerId: sel.layerId,
                    ownerContext: "map",
                  }
                : null,
            ),
        }),
      ),
      React.createElement(
        "div",
        { "data-testid": "race-panel-b" },
        React.createElement(InsarCfGridMountPanel, {
          workspaceDir: ws,
          mapWorkspaceId: "manual",
          ownerContext: "insar",
          activeTarget: inspection.activeTarget,
          getSelectionIntentRev: inspection.getSelectionIntentRev,
          onClearInspectSourceIfMatches: inspection.clearTargetIfMatches,
          onSelectInspectSource: (sel) =>
            inspection.selectTarget(
              sel && sel.source.kind === "cf_grid"
                ? {
                    workspaceDir: sel.workspaceDir,
                    cfGridRelPath: sel.source.cfGridRelPath,
                    layerId: sel.layerId,
                    ownerContext: "insar",
                  }
                : null,
            ),
        }),
      ),
    );
  }

  const view = render(
    React.createElement(I18nProvider, { initialLocale: "en" }, React.createElement(RaceHarness)),
  );
  await waitFor(() => assert.equal(view.getAllByTestId("cf-grid-mount-cube_a.nc").length, 2));

  // Panel A starts rendering Cube A, then Panel B selects Cube B before A resolves.
  fireEvent.click(view.getAllByTestId("cf-grid-mount-cube_a.nc")[0]);
  fireEvent.click(view.getAllByTestId("cf-grid-select-cube_b.nc")[1]);
  assert.equal(view.getByTestId("race-target").textContent, "cube_b.nc");

  await act(async () => {
    resolveRenderA?.(makeOverlay("cube_a.nc", "velocity"));
  });

  // Cube A upserts into store, while Cube B remains the authoritative activeTarget!
  assert.equal(
    unifiedMapLayerStore.getWorkspaceSnapshot("manual").layersById[
      makeCfGridLayerId(ws, "cube_a.nc")
    ]?.hydrationStatus,
    "ready",
  );
  assert.equal(view.getByTestId("race-target").textContent, "cube_b.nc");
});

test("R4-m2: removing previously selected Cube B mid-flight does not cancel unrelated new mount A", async () => {
  const ws = "/ws/remove_prev";
  const idB = makeCfGridLayerId(ws, "prev_b.nc");
  unifiedMapLayerStore.upsertLayer("manual", {
    id: idB,
    origin: "insar_product",
    renderKind: "cog_image",
    title: "prev_b",
    hydrationStatus: "ready",
    pinned: true,
    removable: true,
    reorderable: true,
    swipeEligible: true,
    style: { visible: true, opacity: 0.85, blendMode: "normal" },
    provenance: { fileFormat: "insar", mintpyWorkspaceDir: ws, filePath: "prev_b.nc" },
    payload: { renderKind: "cog_image", bounds: [108.9, 30.9, 109.1, 31.1] },
    metadata: {
      cfGrid: true,
      workspaceDir: ws,
      cfGridRelPath: "prev_b.nc",
      displayName: "prev_b",
      cfLayer: "velocity",
      epochDate: null,
      minCoherence: null,
      useValidMask: true,
      colormapId: "roma",
      vabsOverride: null,
    },
  });

  let resolveMountA: ((v: InsarTsRenderCfGridOverlayResponse) => void) | null = null;
  setInsarTsTestAdapterForTests({
    listCfGrids: async () => ({
      entries: [makeEntry("new_a.nc", "new_a"), makeEntry("prev_b.nc", "prev_b")],
      truncated: false,
      scanned_entries: 2,
      rejected_count: 0,
    }),
    renderCfGridOverlay: () =>
      new Promise((resolve) => {
        resolveMountA = resolve;
      }),
  });

  const view = render(
    React.createElement(
      I18nProvider,
      { initialLocale: "en" },
      React.createElement(InsarCfGridMountPanel, {
        workspaceDir: ws,
        mapWorkspaceId: "manual",
      }),
    ),
  );
  await waitFor(() => {
    assert.ok(view.queryByTestId("cf-grid-select-prev_b.nc") !== null);
    assert.ok(view.queryByTestId("cf-grid-mount-new_a.nc") !== null);
  });

  // Select Cube B, start mounting Cube A, then remove previously selected Cube B mid-flight.
  fireEvent.click(view.getByTestId("cf-grid-select-prev_b.nc"));
  fireEvent.click(view.getByTestId("cf-grid-mount-new_a.nc"));
  fireEvent.click(view.getByTestId("cf-grid-unmount-prev_b.nc"));
  assert.equal(unifiedMapLayerStore.getWorkspaceSnapshot("manual").layersById[idB], undefined);

  await act(async () => {
    resolveMountA?.(makeOverlay("new_a.nc", "velocity"));
  });
  await waitFor(() => {
    assert.equal(
      unifiedMapLayerStore.getWorkspaceSnapshot("manual").layersById[
        makeCfGridLayerId(ws, "new_a.nc")
      ]?.hydrationStatus,
      "ready",
    );
  });
  const resetBtn = view.getByTestId("cf-grid-reset-stretch-btn") as HTMLButtonElement;
  assert.equal(resetBtn.disabled, false);
});

test("R4-m3: mixed legacy and CF arbitration turns off legacy mode and blocks late async legacy restore", async () => {
  const ws = "/ws/mixed_mode";
  const idA = makeCfGridLayerId(ws, "cube_mix.nc");
  unifiedMapLayerStore.upsertLayer("manual", {
    id: idA,
    origin: "insar_product",
    renderKind: "cog_image",
    title: "cube_mix",
    hydrationStatus: "ready",
    pinned: true,
    removable: true,
    reorderable: true,
    swipeEligible: true,
    style: { visible: true, opacity: 0.85, blendMode: "normal" },
    provenance: { fileFormat: "insar", mintpyWorkspaceDir: ws, filePath: "cube_mix.nc" },
    payload: { renderKind: "cog_image", bounds: [108.9, 30.9, 109.1, 31.1] },
    metadata: {
      cfGrid: true,
      workspaceDir: ws,
      cfGridRelPath: "cube_mix.nc",
      displayName: "cube_mix",
      cfLayer: "velocity",
      epochDate: null,
      minCoherence: null,
      useValidMask: true,
      colormapId: "roma",
      vabsOverride: null,
    },
  });

  function MixedArbitrationHarness() {
    const [legacyMode, setLegacyMode] = React.useState<"off" | "query">("query");
    const cf = useCfGridInspection({
      mapWorkspaceId: "manual",
      currentMapWorkspaceDir: ws,
      currentInsarWorkspaceDir: ws,
      authorizedWorkspaceDirs: [ws],
    });
    const cfTakesClicksRef = React.useRef(false);
    cfTakesClicksRef.current = cf.inspectActive || cf.pickingTransectEndpoint !== null;

    React.useEffect(() => {
      if (cf.inspectActive || cf.pickingTransectEndpoint !== null) {
        setLegacyMode("off");
      }
    }, [cf.inspectActive, cf.pickingTransectEndpoint]);

    return React.createElement(
      "div",
      null,
      React.createElement("div", { "data-testid": "legacy-mode" }, legacyMode),
      React.createElement("div", { "data-testid": "cf-active" }, cf.inspectActive ? "yes" : "no"),
      React.createElement(
        "button",
        {
          type: "button",
          "data-testid": "select-cf",
          onClick: () =>
            cf.selectTarget({
              workspaceDir: ws,
              cfGridRelPath: "cube_mix.nc",
              layerId: idA,
              ownerContext: "insar",
            }),
        },
        "select-cf",
      ),
      React.createElement(
        "button",
        { type: "button", "data-testid": "close-cf", onClick: () => cf.closeInspection() },
        "close-cf",
      ),
      React.createElement(
        "button",
        { type: "button", "data-testid": "reopen-cf", onClick: () => cf.openDrawer() },
        "reopen-cf",
      ),
      React.createElement(
        "button",
        {
          type: "button",
          "data-testid": "late-legacy-ref",
          onClick: () => {
            if (!cfTakesClicksRef.current) setLegacyMode("query");
          },
        },
        "late-legacy-ref",
      ),
    );
  }

  const view = render(React.createElement(MixedArbitrationHarness));
  assert.equal(view.getByTestId("legacy-mode").textContent, "query");

  // Module 05 selects CF cube -> legacy mode immediately drops to "off".
  fireEvent.click(view.getByTestId("select-cf"));
  await waitFor(() => assert.equal(view.getByTestId("legacy-mode").textContent, "off"));
  assert.equal(view.getByTestId("cf-active").textContent, "yes");

  // Late async legacy reference completion MUST NOT restore "query" while CF owns clicks.
  fireEvent.click(view.getByTestId("late-legacy-ref"));
  assert.equal(view.getByTestId("legacy-mode").textContent, "off");

  // Closing CF clears inspectActive; late legacy can resume; reopening CF forces legacy "off" again.
  fireEvent.click(view.getByTestId("close-cf"));
  assert.equal(view.getByTestId("cf-active").textContent, "no");
  fireEvent.click(view.getByTestId("late-legacy-ref"));
  assert.equal(view.getByTestId("legacy-mode").textContent, "query");
  fireEvent.click(view.getByTestId("reopen-cf"));
  await waitFor(() => assert.equal(view.getByTestId("legacy-mode").textContent, "off"));
});

test("R5-M1: stale Panel A mount does not emit autoZoom viewportCommand and explicit same-cube reselect wins", async () => {
  const ws = "/ws/r5_viewport";
  const idB = makeCfGridLayerId(ws, "cube_b.nc");
  unifiedMapLayerStore.clearViewportCommand("manual");
  unifiedMapLayerStore.upsertLayer("manual", {
    id: idB,
    origin: "insar_product",
    renderKind: "cog_image",
    title: "cube_b",
    hydrationStatus: "ready",
    pinned: true,
    removable: true,
    reorderable: true,
    swipeEligible: true,
    style: { visible: true, opacity: 0.85, blendMode: "normal" },
    provenance: { fileFormat: "insar", mintpyWorkspaceDir: ws, filePath: "cube_b.nc" },
    payload: { renderKind: "cog_image", bounds: [109.0, 31.0, 109.2, 31.2] },
    metadata: {
      cfGrid: true,
      workspaceDir: ws,
      cfGridRelPath: "cube_b.nc",
      displayName: "cube_b",
      cfLayer: "velocity",
      epochDate: null,
      minCoherence: null,
      useValidMask: true,
      colormapId: "roma",
      vabsOverride: null,
    },
  });

  let resolveA: ((v: InsarTsRenderCfGridOverlayResponse) => void) | null = null;
  setInsarTsTestAdapterForTests({
    listCfGrids: async () => ({
      entries: [makeEntry("cube_a.nc", "cube_a"), makeEntry("cube_b.nc", "cube_b")],
      truncated: false,
      scanned_entries: 2,
      rejected_count: 0,
    }),
    renderCfGridOverlay: () =>
      new Promise((resolve) => {
        resolveA = resolve;
      }),
  });

  function ViewportRaceHarness() {
    const inspection = useCfGridInspection({
      mapWorkspaceId: "manual",
      currentMapWorkspaceDir: ws,
      currentInsarWorkspaceDir: ws,
      authorizedWorkspaceDirs: [ws],
    });
    return React.createElement(
      "div",
      null,
      React.createElement(
        "div",
        { "data-testid": "r5-target" },
        inspection.activeTarget
          ? `${inspection.activeTarget.ownerContext}:${inspection.activeTarget.cfGridRelPath}`
          : "none",
      ),
      React.createElement(
        "button",
        {
          type: "button",
          "data-testid": "r5-init-b-map",
          onClick: () =>
            inspection.selectTarget({
              workspaceDir: ws,
              cfGridRelPath: "cube_b.nc",
              layerId: idB,
              ownerContext: "map",
            }),
        },
        "init-b-map",
      ),
      React.createElement(
        "button",
        {
          type: "button",
          "data-testid": "r5-handoff-b-insar",
          onClick: () =>
            inspection.selectTarget({
              workspaceDir: ws,
              cfGridRelPath: "cube_b.nc",
              layerId: idB,
              ownerContext: "insar",
            }),
        },
        "handoff-b-insar",
      ),
      React.createElement(InsarCfGridMountPanel, {
        workspaceDir: ws,
        mapWorkspaceId: "manual",
        ownerContext: "map",
        activeTarget: inspection.activeTarget,
        getSelectionIntentRev: inspection.getSelectionIntentRev,
        onClearInspectSourceIfMatches: inspection.clearTargetIfMatches,
        onSelectInspectSource: (sel) =>
          inspection.selectTarget(
            sel && sel.source.kind === "cf_grid"
              ? {
                  workspaceDir: sel.workspaceDir,
                  cfGridRelPath: sel.source.cfGridRelPath,
                  layerId: sel.layerId,
                  ownerContext: "map",
                }
              : null,
          ),
      }),
    );
  }

  const view = render(
    React.createElement(I18nProvider, { initialLocale: "en" }, React.createElement(ViewportRaceHarness)),
  );
  await waitFor(() => assert.ok(view.queryByTestId("cf-grid-mount-cube_a.nc") !== null));

  // B is already active under map; Panel A starts mounting A; user hands B off to insar mid-flight.
  fireEvent.click(view.getByTestId("r5-init-b-map"));
  assert.equal(view.getByTestId("r5-target").textContent, "map:cube_b.nc");
  fireEvent.click(view.getByTestId("cf-grid-mount-cube_a.nc"));
  fireEvent.click(view.getByTestId("r5-handoff-b-insar"));
  assert.equal(view.getByTestId("r5-target").textContent, "insar:cube_b.nc");

  const vpBefore = unifiedMapLayerStore.getWorkspaceSnapshot("manual").viewportCommand;
  await act(async () => {
    resolveA?.(makeOverlay("cube_a.nc", "velocity"));
  });

  // A upserts passively with NO autoZoom viewportCommand hijack; B stays active under insar.
  assert.equal(
    unifiedMapLayerStore.getWorkspaceSnapshot("manual").layersById[
      makeCfGridLayerId(ws, "cube_a.nc")
    ]?.hydrationStatus,
    "ready",
  );
  assert.equal(view.getByTestId("r5-target").textContent, "insar:cube_b.nc");
  assert.deepEqual(unifiedMapLayerStore.getWorkspaceSnapshot("manual").viewportCommand, vpBefore);
});

test("R5-M2: palette-only store update syncs exact palette and Open Drawer never resurrects stale overlay", async () => {
  const ws = "/ws/r5_palette";
  const idA = makeCfGridLayerId(ws, "pal_cube.nc");
  const entryA = makeEntry("pal_cube.nc", "pal_cube");
  const overlayP1: InsarTsRenderCfGridOverlayResponse = {
    ...makeOverlay("pal_cube.nc", "velocity"),
    vmin: -20,
    vmax: 20,
    colormap_id: "roma",
    units_display: "mm/yr",
    zero_anchored: true,
    palette_hex: ["#112233", "#445566"],
  };

  unifiedMapLayerStore.upsertLayer("manual", {
    id: idA,
    origin: "insar_product",
    renderKind: "cog_image",
    title: "pal_cube",
    hydrationStatus: "ready",
    pinned: true,
    removable: true,
    reorderable: true,
    swipeEligible: true,
    style: {
      visible: true,
      opacity: 0.85,
      blendMode: "normal",
      colormapId: "roma",
      legend: {
        title: "pal_cube (vel_sbas)",
        unit: "mm/yr",
        min: -20,
        max: 20,
        palette: ["#112233", "#445566"],
        zeroAnchored: true,
      },
    },
    provenance: { fileFormat: "insar", mintpyWorkspaceDir: ws, filePath: "pal_cube.nc" },
    payload: { renderKind: "cog_image", bounds: [108.9, 30.9, 109.1, 31.1] },
    metadata: {
      cfGrid: true,
      workspaceDir: ws,
      cfGridRelPath: "pal_cube.nc",
      displayName: "pal_cube",
      cfLayer: "velocity",
      epochDate: null,
      minCoherence: null,
      useValidMask: true,
      colormapId: "roma",
      vabsOverride: null,
    },
  });

  setInsarTsTestAdapterForTests({
    listCfGrids: async () => ({
      entries: [entryA],
      truncated: false,
      scanned_entries: 1,
      rejected_count: 0,
    }),
  });

  const openOverlays: Array<unknown> = [];
  function PaletteSyncHarness() {
    const inspection = useCfGridInspection({
      mapWorkspaceId: "manual",
      currentMapWorkspaceDir: ws,
      currentInsarWorkspaceDir: ws,
      authorizedWorkspaceDirs: [ws],
    });
    return React.createElement(
      "div",
      null,
      React.createElement(
        "button",
        {
          type: "button",
          "data-testid": "seed-overlay-p1",
          onClick: () =>
            inspection.selectTarget({
              workspaceDir: ws,
              cfGridRelPath: "pal_cube.nc",
              layerId: idA,
              ownerContext: "map",
              overlay: overlayP1,
            }),
        },
        "seed",
      ),
      React.createElement(InsarCfGridMountPanel, {
        workspaceDir: ws,
        mapWorkspaceId: "manual",
        ownerContext: "insar",
        activeTarget: inspection.activeTarget,
        getSelectionIntentRev: inspection.getSelectionIntentRev,
        onClearInspectSourceIfMatches: inspection.clearTargetIfMatches,
        onOpenDrawer: inspection.openDrawer,
        onSelectInspectSource: (sel) => {
          openOverlays.push(sel?.overlay ?? null);
          inspection.selectTarget(
            sel && sel.source.kind === "cf_grid"
              ? {
                  workspaceDir: sel.workspaceDir,
                  cfGridRelPath: sel.source.cfGridRelPath,
                  layerId: sel.layerId,
                  ownerContext: "insar",
                  overlay: sel.overlay,
                }
              : null,
          );
        },
      }),
    );
  }

  const view = render(
    React.createElement(I18nProvider, { initialLocale: "en" }, React.createElement(PaletteSyncHarness)),
  );
  await waitFor(() => assert.ok(view.queryByTestId("cf-grid-item-pal_cube.nc") !== null));
  fireEvent.click(view.getByTestId("seed-overlay-p1"));
  await waitFor(() => assert.ok(view.queryByTestId("cf-grid-legend") !== null));

  // Mutate ONLY palette colors (identical variable, epoch, vmin=-20, vmax=20, colormapId="roma").
  act(() => {
    unifiedMapLayerStore.upsertLayer("manual", {
      id: idA,
      origin: "insar_product",
      renderKind: "cog_image",
      title: "pal_cube",
      hydrationStatus: "ready",
      pinned: true,
      removable: true,
      reorderable: true,
      swipeEligible: true,
      style: {
        visible: true,
        opacity: 0.85,
        blendMode: "normal",
        colormapId: "roma",
        legend: {
          title: "pal_cube (vel_sbas)",
          unit: "mm/yr",
          min: -20,
          max: 20,
          palette: ["#aa0000", "#00aa00"],
          zeroAnchored: true,
        },
      },
      provenance: { fileFormat: "insar", mintpyWorkspaceDir: ws, filePath: "pal_cube.nc" },
      payload: { renderKind: "cog_image", bounds: [108.9, 30.9, 109.1, 31.1] },
      metadata: {
        cfGrid: true,
        workspaceDir: ws,
        cfGridRelPath: "pal_cube.nc",
        displayName: "pal_cube",
        cfLayer: "velocity",
        epochDate: null,
        minCoherence: null,
        useValidMask: true,
        colormapId: "roma",
        vabsOverride: null,
      },
    });
  });

  await waitFor(() => {
    const bar = view.getByTestId("cf-grid-legend").firstElementChild as HTMLElement | null;
    assert.match(bar?.getAttribute("style") ?? "", /#aa0000|#00aa00|rgb\(170, 0, 0\)/i);
  });

  openOverlays.length = 0;
  fireEvent.click(view.getByTestId("cf-grid-open-drawer-btn"));
  assert.equal(openOverlays[0], null);
});

test("R5-m1: real resolveMapInspectClickRoute and handleMapClick route mixed legacy+CF clicks accurately", async () => {
  const ws = "/ws/r5_route";
  const idA = makeCfGridLayerId(ws, "route_cube.nc");
  unifiedMapLayerStore.upsertLayer("manual", {
    id: idA,
    origin: "insar_product",
    renderKind: "cog_image",
    title: "route_cube",
    hydrationStatus: "ready",
    pinned: true,
    removable: true,
    reorderable: true,
    swipeEligible: true,
    style: { visible: true, opacity: 0.85, blendMode: "normal" },
    provenance: { fileFormat: "insar", mintpyWorkspaceDir: ws, filePath: "route_cube.nc" },
    payload: { renderKind: "cog_image", bounds: [108.9, 30.9, 109.1, 31.1] },
    metadata: {
      cfGrid: true,
      workspaceDir: ws,
      cfGridRelPath: "route_cube.nc",
      displayName: "route_cube",
      cfLayer: "velocity",
      epochDate: null,
      minCoherence: null,
      useValidMask: true,
      colormapId: "roma",
      vabsOverride: null,
    },
  });

  let cfCalls = 0;
  let legacyCalls = 0;
  setInsarTsTestAdapterForTests({
    queryPoint: async (req) => {
      cfCalls += 1;
      return {
        status: "ok",
        row: 1,
        col: 1,
        lat: req.lat ?? 31.0,
        lon: req.lon ?? 109.0,
        unit: "mm",
        los_sign: "positive_toward_satellite",
        dates: ["20240101", "20240113"],
        raw_mm: [0, 1],
        corrected_mm: [0, 1],
        fitted_mm: [0, 1],
        residual_mm: [0, 0],
        invariant_flags: [],
      };
    },
  });

  function RealRouteHarness() {
    const [legacyMode, setLegacyMode] = React.useState<"off" | "query">("query");
    const cf = useCfGridInspection({
      mapWorkspaceId: "manual",
      currentMapWorkspaceDir: ws,
      currentInsarWorkspaceDir: ws,
      authorizedWorkspaceDirs: [ws],
    });
    const cfTakesClicksRef = React.useRef(false);
    cfTakesClicksRef.current = cf.inspectActive || cf.pickingTransectEndpoint !== null;

    React.useEffect(() => {
      if (cf.inspectActive || cf.pickingTransectEndpoint !== null) {
        setLegacyMode("off");
      }
    }, [cf.inspectActive, cf.pickingTransectEndpoint]);

    const dispatchClick = () => {
      const route = resolveMapInspectClickRoute({
        drawActive: false,
        cfGridInspectActive: Boolean(
          cf.activeTarget &&
            (cf.pickingTransectEndpoint !== null ||
              (cf.inspectActive && cf.activeLayerVisible)),
        ),
        cfGridPickingTransect: cf.pickingTransectEndpoint !== null,
        legacyOverlayVisible: true,
        legacyInspectMode: legacyMode,
      });
      if (route === "cf_grid") void cf.handleMapClick(31.0, 109.0);
      else if (route === "legacy_insar") legacyCalls += 1;
    };

    return React.createElement(
      "div",
      null,
      React.createElement("div", { "data-testid": "route-legacy-mode" }, legacyMode),
      React.createElement(
        "button",
        {
          type: "button",
          "data-testid": "route-select-cf",
          onClick: () =>
            cf.selectTarget({
              workspaceDir: ws,
              cfGridRelPath: "route_cube.nc",
              layerId: idA,
              ownerContext: "insar",
            }),
        },
        "select",
      ),
      React.createElement(
        "button",
        { type: "button", "data-testid": "route-click", onClick: dispatchClick },
        "click",
      ),
      React.createElement(
        "button",
        { type: "button", "data-testid": "route-close", onClick: () => cf.closeInspection() },
        "close",
      ),
      React.createElement(
        "button",
        { type: "button", "data-testid": "route-reopen", onClick: () => cf.openDrawer() },
        "reopen",
      ),
      React.createElement(
        "button",
        {
          type: "button",
          "data-testid": "route-late-legacy",
          onClick: () => {
            if (!cfTakesClicksRef.current) setLegacyMode("query");
          },
        },
        "late",
      ),
    );
  }

  const view = render(React.createElement(RealRouteHarness));
  fireEvent.click(view.getByTestId("route-select-cf"));
  await waitFor(() => assert.equal(view.getByTestId("route-legacy-mode").textContent, "off"));
  fireEvent.click(view.getByTestId("route-click"));
  await waitFor(() => assert.equal(cfCalls, 1));
  assert.equal(legacyCalls, 0);

  fireEvent.click(view.getByTestId("route-close"));
  fireEvent.click(view.getByTestId("route-click"));
  assert.equal(cfCalls, 1);
  assert.equal(legacyCalls, 0);

  fireEvent.click(view.getByTestId("route-reopen"));
  await waitFor(() => assert.equal(view.getByTestId("route-legacy-mode").textContent, "off"));
  fireEvent.click(view.getByTestId("route-late-legacy"));
  assert.equal(view.getByTestId("route-legacy-mode").textContent, "off");
  fireEvent.click(view.getByTestId("route-click"));
  await waitFor(() => assert.equal(cfCalls, 2));
  assert.equal(legacyCalls, 0);
});

test("metadata row uses single-line dot separators with px unit across en/zh-CN/ja and footer hint persists on cum_disp", async () => {
  const ws = "/ws/meta_footer_check";
  const idA = makeCfGridLayerId(ws, "golden_utm_i32.nc");
  const utmDates = ["20240101", "20240201", "20240301", "20240401", "20240601"];
  const entryUtm: CfGridDiscoveryEntry = {
    ...SAMPLE_UTM,
    rel_path: "golden_utm_i32.nc",
    display_name: "golden_utm_i32",
    grid_shape: [6, 8],
    n_epochs: utmDates.length,
    dates: utmDates,
    crs_epsg: 32648,
    crs_is_geographic: false,
    orbit_direction: "DESCENDING",
  };
  setInsarTsTestAdapterForTests({
    listCfGrids: async () => ({
      workspace_dir: ws,
      entries: [entryUtm],
      truncated: false,
      rejected_count: 0,
    }),
    renderCfGridOverlay: async (req) => ({
      ...makeOverlay(
        req.cf_grid_rel_path,
        req.layer,
        req.layer === "cum_disp" ? req.epoch_date ?? utmDates[utmDates.length - 1] : undefined,
      ),
      width: 8,
      height: 6,
      bounds_wgs84: [104.9999, 31.1823, 105.0026, 31.1841],
      corners_wgs84: [
        [104.9999, 31.1841],
        [105.0026, 31.1841],
        [105.0026, 31.1823],
        [104.9999, 31.1823],
      ],
      valid_pixels: 47,
      total_pixels: 48,
      vmin: -12000,
      vmax: 12000,
      crs_epsg: 32648,
      dates: utmDates,
    }),
  });

  const previousLocale = window.localStorage.getItem(LOCALE_STORAGE_KEY);
  try {
    const cases: Array<{ locale: "en" | "zh-CN" | "ja"; expected: string }> = [
      { locale: "en", expected: "6 × 8 px · 5 epochs · EPSG:32648 · DESCENDING" },
      { locale: "zh-CN", expected: "6 × 8 px · 5 期 · EPSG:32648 · DESCENDING" },
      { locale: "ja", expected: "6 × 8 px · 5 時期 · EPSG:32648 · DESCENDING" },
    ];

    for (const tc of cases) {
      cleanup();
      window.localStorage.setItem(LOCALE_STORAGE_KEY, tc.locale);
      const view = render(
        React.createElement(
          I18nProvider,
          null,
          React.createElement(InsarCfGridMountPanel, {
            workspaceDir: ws,
            mapWorkspaceId: "manual",
            ownerContext: "map",
          }),
        ),
      );
      await waitFor(() => assert.ok(view.getByTestId("cf-grid-meta-golden_utm_i32.nc")));
      const metaEl = view.getByTestId("cf-grid-meta-golden_utm_i32.nc");
      assert.equal(metaEl.textContent, tc.expected);
      assert.equal(metaEl.getAttribute("title"), tc.expected);
      assert.ok(metaEl.className.includes("whitespace-nowrap"));
      assert.ok(!metaEl.className.includes("flex-wrap"));

      if (tc.locale === "en") {
        fireEvent.click(view.getByTestId("cf-grid-mount-golden_utm_i32.nc"));
        await waitFor(() => {
          const mounted = unifiedMapLayerStore.getWorkspaceSnapshot("manual").layersById[idA];
          assert.ok(mounted);
          return true;
        });
        const mounted = unifiedMapLayerStore.getWorkspaceSnapshot("manual").layersById[idA];
        assert.ok(
          mounted?.payload?.renderKind === "cog_image" &&
            typeof mounted.payload.imageUrl === "string" &&
            mounted.payload.imageUrl.startsWith("data:image/png;base64,"),
        );
        assert.ok(view.getByTestId("cf-grid-inspect-hint"));

        fireEvent.click(view.getByTestId("cf-grid-layer-cum_disp"));
        await waitFor(() => assert.ok(view.getByTestId("cf-grid-epoch-scrubber")));
        assert.ok(view.getByTestId("cf-grid-inspect-hint"));
      }
    }
  } finally {
    if (previousLocale === null) {
      window.localStorage.removeItem(LOCALE_STORAGE_KEY);
    } else {
      window.localStorage.setItem(LOCALE_STORAGE_KEY, previousLocale);
    }
  }
});

test("InsarTimeSeriesDrawer renders custom emptyHint when provided", () => {
  const previousLocale = window.localStorage.getItem(LOCALE_STORAGE_KEY);
  try {
    window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
    const customHint = "Open Map Workbench to pick a pixel, or switch to Profile Transect above to inspect this cube.";
    const view = render(
      React.createElement(
        I18nProvider,
        null,
        React.createElement(InsarTimeSeriesDrawer, {
          workspaceDir: "/ws/module05_hint",
          source: { kind: "cf_grid", cfGridRelPath: "cube.nc" },
          pixelData: null,
          referencePixel: null,
          onSetReferencePixel: () => {},
          onResetReferencePixel: () => {},
          emptyHint: customHint,
        }),
      ),
    );
    assert.equal(view.getByTestId("insar-ts-drawer-empty-prompt").textContent, customHint);
  } finally {
    if (previousLocale === null) {
      window.localStorage.removeItem(LOCALE_STORAGE_KEY);
    } else {
      window.localStorage.setItem(LOCALE_STORAGE_KEY, previousLocale);
    }
  }
});

test("closeInspection invalidates pending render claims so in-flight re-render updates passively", async () => {
  const ws = "/ws/close_mid_render";
  const rel = "golden_wgs84_i16.nc";
  const idA = makeCfGridLayerId(ws, rel);
  const entryA: CfGridDiscoveryEntry = { ...SAMPLE_WGS84, rel_path: rel };
  let resolveSecondRender: ((res: InsarTsRenderCfGridOverlayResponse) => void) | null = null;
  let renderCount = 0;

  setInsarTsTestAdapterForTests({
    listCfGrids: async () => ({
      workspace_dir: ws,
      entries: [entryA],
      truncated: false,
      rejected_count: 0,
    }),
    renderCfGridOverlay: (req) => {
      renderCount += 1;
      if (renderCount === 1) {
        return Promise.resolve(makeOverlay(rel, req.layer, req.epoch_date ?? undefined));
      }
      return new Promise<InsarTsRenderCfGridOverlayResponse>((resolve) => {
        resolveSecondRender = resolve;
      });
    },
  });

  function CloseRaceHarness() {
    const cf = useCfGridInspection({
      mapWorkspaceId: "manual",
      currentMapWorkspaceDir: ws,
      authorizedWorkspaceDirs: [ws],
    });
    return React.createElement(
      "div",
      null,
      React.createElement(
        "span",
        { "data-testid": "close-race-inspect" },
        String(cf.inspectActive),
      ),
      React.createElement(
        "span",
        { "data-testid": "close-race-drawer" },
        String(cf.drawerOpen),
      ),
      React.createElement(
        "button",
        { type: "button", "data-testid": "close-race-open", onClick: () => cf.openDrawer() },
        "open",
      ),
      React.createElement(
        "button",
        { type: "button", "data-testid": "close-race-close", onClick: () => cf.closeInspection() },
        "close",
      ),
      React.createElement(InsarCfGridMountPanel, {
        workspaceDir: ws,
        mapWorkspaceId: "manual",
        ownerContext: "map",
        activeTarget: cf.activeTarget,
        getSelectionIntentRev: cf.getSelectionIntentRev,
        onClearInspectSourceIfMatches: cf.clearTargetIfMatches,
        onSelectInspectSource: (sel) =>
          cf.selectTarget(
            sel && sel.source.kind === "cf_grid"
              ? {
                  workspaceDir: sel.workspaceDir,
                  cfGridRelPath: sel.source.cfGridRelPath,
                  layerId: sel.layerId,
                  ownerContext: "map",
                }
              : null,
          ),
      }),
    );
  }

  const view = render(
    React.createElement(I18nProvider, null, React.createElement(CloseRaceHarness)),
  );
  await waitFor(() => assert.ok(view.getByTestId(`cf-grid-mount-${rel}`)));
  fireEvent.click(view.getByTestId(`cf-grid-mount-${rel}`));
  await waitFor(() => assert.equal(view.getByTestId("close-race-inspect").textContent, "true"));
  fireEvent.click(view.getByTestId("close-race-open"));
  await waitFor(() => assert.equal(view.getByTestId("close-race-drawer").textContent, "true"));

  const viewportBefore =
    unifiedMapLayerStore.getWorkspaceSnapshot("manual").pendingViewportCommand;

  // Start deferred cum_disp re-render, then close inspection before it resolves.
  fireEvent.click(view.getByTestId("cf-grid-layer-cum_disp"));
  await waitFor(() => assert.ok(resolveSecondRender));
  fireEvent.click(view.getByTestId("close-race-close"));
  assert.equal(view.getByTestId("close-race-inspect").textContent, "false");
  assert.equal(view.getByTestId("close-race-drawer").textContent, "false");

  const updatedOverlay = makeOverlay(rel, "cum_disp", "20240125");
  await act(async () => {
    resolveSecondRender?.(updatedOverlay);
    await Promise.resolve();
  });

  await waitFor(() => {
    const layer = unifiedMapLayerStore.getWorkspaceSnapshot("manual").layersById[idA];
    assert.equal(layer?.payload?.renderKind, "cog_image");
    assert.equal(layer?.payload?.imageUrl, updatedOverlay.data_url);
    return true;
  });
  assert.equal(view.getByTestId("close-race-inspect").textContent, "false");
  assert.equal(view.getByTestId("close-race-drawer").textContent, "false");
  assert.deepEqual(
    unifiedMapLayerStore.getWorkspaceSnapshot("manual").pendingViewportCommand,
    viewportBefore,
  );
});
