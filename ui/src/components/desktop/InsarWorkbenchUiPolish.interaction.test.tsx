import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { registerHooks } from "node:module";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { transformSync } from "esbuild";
import { act, waitFor } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { setCurrentLocale } from "@/i18n";
import type { SceneRow } from "@/lib/bridge";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
} from "@/lib/desktopShellBridge";
import { createWorkbenchTestDesktopShellBridge } from "@/test-utils/workbenchDesktopBridge";
import type { DesktopAgentBridge } from "@/shell/api/agentBridgeTypes";
import {
  setHyp3TestAdapter,
  type Hyp3TrackedJob,
} from "@/shell/api/hyp3";
import {
  setInsarProjectTestAdapterForTests,
  type InsarProjectInspection,
  type InsarSopRecipe,
} from "@/shell/api/insarProject";
import { setIfgManifestTestAdapterForTests } from "@/shell/api/ifgManifest";
import { setInsarMintpyTestAdapterForTests } from "@/shell/api/insarMintpy";
import { InsarStandardWorkbenchView } from "./InsarStandardWorkbenchView";
import { InsarBaselineNetworkChart } from "./InsarBaselineNetworkChart";
import { InsarProcessingPage } from "./InsarProcessingPage";
import {
  InsarInversionTab,
  type InsarInversionWorkbenchController,
} from "./InsarInversionTab";
import { InsarModeQualityCard } from "./InsarModeQualityCard";
import { InsarTimeSeriesDrawer } from "./InsarTimeSeriesDrawer";
import {
  Hyp3JobsPanel,
  compareHyp3TrackedJobsChronologically,
} from "./Hyp3JobsPanel";
import { InsarMapHudAndInspector } from "./InsarMapOverlay";
import { syncInsarPreviewMap, type InsarPreviewSyncState } from "./InsarMapPreview";
import { buildInsarBaselineNetwork } from "@/lib/insarBaselinePlot";
import type { InsarMapOverlayLayer } from "@/lib/insarMapOverlay";

function makeS1Scene(id: string, dt: string): SceneRow {
  return {
    product_key: id,
    scene_id: id,
    platform: "Sentinel-1A",
    product_type: "SLC",
    processing_level: "SLC",
    beam_mode: "IW",
    polarization: "VV+VH",
    orbit_direction: "DESCENDING",
    relative_orbit: 143,
    datetime: dt,
    bbox: [-99.4, 19.2, -98.8, 19.7],
    source_id: "asf_s1",
    provider: "ASF",
    properties: {
      granule_name: id,
    },
  } as unknown as SceneRow;
}

function makeSop03Recipe(): InsarSopRecipe {
  return {
    recipe_id: "sop_03_hyp3_mintpy_sbas",
    label_key: "panels.insarSop.sop03Label",
    description_key: "panels.insarSop.sop03Desc",
    default_l2_engine: "hyp3_cloud",
    allowed_l2_engines: [
      {
        engine: "hyp3_cloud",
        label_key: "panels.insarSop.engineHyp3Cloud",
        support_state: "executable",
      },
    ],
    engine_support_state: "executable",
    nodes: [
      { node_id: "l1_scene_pairing", layer: "L1", order: 1, label_key: "panels.insarPipeline.nodeScenePairing", locked_params: [], default_params: {}, upstream_node_ids: [], affected_param_keys: [] },
      { node_id: "l2_hyp3_cloud_jobs", layer: "L2", order: 2, label_key: "panels.insarPipeline.nodeHyp3CloudJobs", locked_params: [], default_params: {}, upstream_node_ids: ["l1_scene_pairing"], affected_param_keys: [] },
      { node_id: "l2_stack_prepare", layer: "L2", order: 3, label_key: "panels.hyp3.pipelineStepWorkspacePrepare", locked_params: [], default_params: {}, upstream_node_ids: ["l2_hyp3_cloud_jobs"], affected_param_keys: [] },
      { node_id: "load_data", layer: "L3", order: 4, label_key: "panels.hyp3.pipelineShortLoadData", locked_params: [], default_params: {}, upstream_node_ids: ["l2_stack_prepare"], affected_param_keys: [] },
      { node_id: "modify_network", layer: "L3", order: 5, label_key: "panels.hyp3.pipelineShortModifyNetwork", locked_params: [], default_params: {}, upstream_node_ids: ["load_data"], affected_param_keys: ["network_min_coherence"] },
      { node_id: "invert_network", layer: "L3", order: 6, label_key: "panels.hyp3.pipelineShortInvertNetwork", locked_params: [], default_params: {}, upstream_node_ids: ["modify_network"], affected_param_keys: [] },
      { node_id: "post_process", layer: "L3", order: 7, label_key: "panels.hyp3.pipelineShortPostProcess", locked_params: [], default_params: {}, upstream_node_ids: ["invert_network"], affected_param_keys: [] },
    ],
    default_params: { network_min_coherence: 0.45 },
    locked_params: [],
  };
}

test("P0-3 + P1 #5: Craft Workbench range map mounts with non-zero height classes and hydrates completed DAG nodes honestly", async () => {
  setCurrentLocale("zh-CN");
  const recipe = makeSop03Recipe();
  const inspection: InsarProjectInspection = {
    manifest: {
      schema_version: 1,
      project_id: "proj_mexico_city",
      name: "Mexico City Basin 2024-2025",
      root_dir: "/tmp/eostage-test/mexico-city",
      created_at: "2026-01-01T00:00:00Z",
      updated_at: "2026-01-02T00:00:00Z",
      active_recipe_id: "sop_03_hyp3_mintpy_sbas",
      active_l2_engine: "hyp3_cloud",
      aoi_summary: { bbox_wgs84: [-99.35, 19.25, -98.85, 19.65], label: "CDMX" },
      linked_manifest_id: null,
      linked_mintpy_workspace_dir: "/tmp/eostage-test/mexico-city/mintpy-work",
      param_overrides: {},
      runs: [],
    },
    recipe,
    available_recipes: [recipe],
    assets: {
      project_id: "proj_mexico_city",
      root_dir: "/tmp/eostage-test/mexico-city",
      buckets: [
        { bucket: "01_inputs", dir_name: "01_Inputs", dir_path: "/tmp/eostage-test/mexico-city/01_Inputs", items: [], empty_reason: "no_inputs" },
        { bucket: "04_inversion_runs", dir_name: "04_Inversion_Runs", dir_path: "/tmp/eostage-test/mexico-city/04_Inversion_Runs", items: [], empty_reason: "no_inversion_runs" },
      ],
    },
    effective_params: { network_min_coherence: 0.45 },
    qc_reports: [
      {
        node_id: "post_process",
        layer: "L3",
        status: "pass",
        stale_due_to_override: false,
        metrics: {},
        warnings: [],
        evidence_paths: [],
      },
    ],
  };

  setInsarProjectTestAdapterForTests({
    listProjects: async () => [
      {
        project_id: "proj_mexico_city",
        name: "Mexico City Basin 2024-2025",
        root_dir: "/tmp/eostage-test/mexico-city",
        active_recipe_id: "sop_03_hyp3_mintpy_sbas",
        active_l2_engine: "hyp3_cloud",
        updated_at: "2026-01-02T00:00:00Z",
        exists_on_disk: true,
      },
    ],
    openProject: async () => inspection.manifest,
    inspectProject: async () => inspection,
    createProject: async () => inspection.manifest,
    updateRecipe: async () => inspection,
    recordRun: async () => inspection.manifest,
    openDir: async () => ({ opened_path: "/tmp/eostage-test/mexico-city" }),
  });

  const scenes = [
    makeS1Scene("S1A_IW_SLC__20241001", "2024-10-01T12:00:00Z"),
    makeS1Scene("S1A_IW_SLC__20241013", "2024-10-13T12:00:00Z"),
  ];

  const view = render(
    React.createElement(InsarStandardWorkbenchView, {
      active: true,
      onSwitchToClassicStep: () => {},
      earthdataReady: true,
      creditsSummary: "5,945 积分",
      mintpyReady: true,
      mintpyLabel: "eostage-insar",
      assistantOpen: false,
      onToggleAssistant: () => {},
      onOpenAccountSettings: () => {},
      scenes,
      pairingNetwork: null,
      availableStacks: [],
      jobsPanelNode: React.createElement("div", null, "jobs"),
      pipelineState: "completed",
      hasResults: true,
      resultMeta: "11 epochs",
      modeQuality: null,
      workspaceDir: "/tmp/eostage-test/mexico-city/mintpy-work",
      logsTail: [],
      logsByStep: [],
    }),
  );

  try {
    await waitFor(() => {
      assert.ok(view.queryByTestId("insar-pipeline-node-load_data") !== null);
    });

    // Upstream nodes must NOT falsely remain pending when linked MintPy run is completed.
    for (const nodeId of [
      "l1_scene_pairing",
      "l2_hyp3_cloud_jobs",
      "l2_stack_prepare",
      "load_data",
      "modify_network",
      "invert_network",
    ]) {
      const nodeEl = view.getByTestId(`insar-pipeline-node-${nodeId}`);
      assert.notEqual(nodeEl.getAttribute("data-status"), "pending", `${nodeId} must not be pending`);
      assert.ok(
        nodeEl.textContent?.includes("已完成（外部引用）"),
        `${nodeId} should show linked completed status, got: ${nodeEl.textContent}`,
      );
    }

    // Click L1 scene pairing node so the synced viewport mounts 范围地图.
    fireEvent.click(view.getByTestId("insar-pipeline-node-l1_scene_pairing"));
    const mapPreview = await waitFor(() => view.getByTestId("insar-viewport-footprint-map"));
    assert.ok(
      mapPreview.className.includes("min-h-[340px]") || mapPreview.className.includes("min-h-[280px]"),
      `Expected non-zero min-height class on insar-viewport-footprint-map, got: ${mapPreview.className}`,
    );

    // Asset explorer uses friendly bucket labels without raw folder prefixes.
    const explorerText = view.getByTestId("insar-asset-explorer").textContent ?? "";
    assert.ok(!explorerText.includes("01_Inputs"));
    assert.ok(!explorerText.includes("04_Inversion_Runs"));

    // P1-2: Clicking a hydrated linked node shows 已完成（外部引用） in the inspector,
    // resolves upstream chips to localized names (no raw IDs), and hides external_linked metric.
    fireEvent.click(view.getByTestId("insar-pipeline-node-load_data"));
    await waitFor(() => {
      const pill = view.getByTestId("insar-inspector-status-pill");
      assert.ok(
        pill.textContent?.includes("已完成（外部引用）"),
        `Inspector status pill must match linked status, got: ${pill.textContent}`,
      );
    });
    fireEvent.click(view.getByTestId("insar-inspector-tab-inputs"));
    await waitFor(() => {
      const chip = view.getByTestId("insar-upstream-chip-l2_stack_prepare");
      assert.ok(!chip.textContent?.includes("l2_stack_prepare"));
      assert.ok(chip.textContent?.includes("工作区裁剪"));
    });
    fireEvent.click(view.getByTestId("insar-inspector-tab-qc"));
    await waitFor(() => {
      assert.equal(view.queryByTestId("insar-qc-metric-external_linked"), null);
    });
  } finally {
    cleanup();
    setInsarProjectTestAdapterForTests(null);
  }

  // P1-1: syncInsarPreviewMap defers fitBounds when container is hidden at 0x0, then fits once resized.
  let containerWidth = 0;
  let containerHeight = 0;
  let fitBoundsCalls = 0;
  const fakeMap = {
    getContainer: () => ({ clientWidth: containerWidth, clientHeight: containerHeight }),
    getSource: () => null,
    getLayer: () => null,
    addSource: () => {},
    addLayer: () => {},
    removeLayer: () => {},
    removeSource: () => {},
    fitBounds: () => {
      fitBoundsCalls += 1;
    },
  };
  const syncState: InsarPreviewSyncState = { lastFittedBoundsKey: null, lastBasemapDark: null };
  const previewData = {
    footprintFeatures: [],
    aoiBbox: [-99.35, 19.25, -98.85, 19.65] as [number, number, number, number],
    overlayDataUrl: null,
    overlayImage: null,
    validOverlayBbox: null,
    overlayOpacity: 0.85,
    referenceLat: null,
    referenceLon: null,
    activePixelLat: null,
    activePixelLon: null,
    pinnedPoints: undefined,
    targetBounds: [-99.35, 19.25, -98.85, 19.65] as [number, number, number, number],
    isDark: false,
  };
  syncInsarPreviewMap(fakeMap as never, previewData, syncState);
  assert.equal(fitBoundsCalls, 0, "0x0 hidden container must not burn fitBounds");
  assert.equal(syncState.lastFittedBoundsKey, null);

  containerWidth = 800;
  containerHeight = 520;
  syncInsarPreviewMap(fakeMap as never, previewData, syncState);
  assert.equal(fitBoundsCalls, 1, "Visible container must execute fitBounds once resized");
  assert.ok(syncState.lastFittedBoundsKey !== null);
});

test("P1 #4 + P1 #8: Baseline network SVG constrains viewport height and INSAR_GAMMA Looks uses resolution hint instead of credits", async () => {
  setCurrentLocale("zh-CN");
  const scenes = [
    makeS1Scene("S1A_IW_SLC__1SDV_20241001T122411_20241001T122438_055910_06D5AB_1111", "2024-10-01T12:24:11Z"),
    makeS1Scene("S1A_IW_SLC__1SDV_20241013T122411_20241013T122438_056085_06DC10_2222", "2024-10-13T12:24:11Z"),
    makeS1Scene("S1A_IW_SLC__1SDV_20241025T122411_20241025T122438_056260_06E301_3333", "2024-10-25T12:24:11Z"),
  ];
  const makeCand = (id: string, dt: string, dateKey: string) => ({
    key: id,
    granuleId: id,
    kind: "SLC" as const,
    acquisitionDatetime: dt,
    dateKey,
    relativeOrbit: 143,
    frame: 528,
    orbitDirection: "DESCENDING",
    polarization: "VV+VH",
    burstFullId: null,
    burstSubswath: null,
    burstRelativeId: null,
    burstIndex: null,
    groupKey: "D143",
  });
  const c1 = makeCand("S1_1", "2024-10-01T12:00:00Z", "2024-10-01");
  const c2 = makeCand("S1_2", "2024-10-13T12:00:00Z", "2024-10-13");
  const c3 = makeCand("S1_3", "2024-10-25T12:00:00Z", "2024-10-25");
  const network = buildInsarBaselineNetwork({
    candidates: [c1, c2, c3],
    includedPairs: [
      { id: "p1", refId: c1.granuleId, secId: c2.granuleId, temporalDays: 12 },
      { id: "p2", refId: c2.granuleId, secId: c3.granuleId, temporalDays: 12 },
    ],
    excludedPairs: [
      { id: "p3", refId: c1.granuleId, secId: c3.granuleId, temporalDays: 24, status: "filtered_temporal" },
    ],
  });

  const chartView = render(
    React.createElement(InsarBaselineNetworkChart, {
      network,
    }),
  );
  try {
    const svg = chartView.getByTestId("insar-baseline-network-svg");
    const svgClass = svg.getAttribute("class") ?? "";
    assert.ok(svgClass.includes("max-h-[380px]"), `Expected responsive max-h constraint, got: ${svgClass}`);
    assert.equal(svg.getAttribute("preserveAspectRatio"), "xMidYMid meet");
    assert.ok(chartView.queryByTestId("baseline-show-filtered-toggle") !== null);
  } finally {
    chartView.unmount();
  }

  setHyp3TestAdapter({
    getState: async () => ({
      earthdata_readiness: "ready",
      prefs: { deployment: "basic", default_output_dir: null },
      jobs: [],
      active_downloads: [],
    }),
    refreshAccountAndCosts: async () => ({
      deployment: "basic",
      user: { user_id: "demo", remaining_credits: 5945, quota: { max_jobs_per_month: 6000 }, job_names: [] },
      costs: { rtc_gamma: 1, insar_gamma_by_looks: { "20x4": 10, "10x2": 15 }, insar_isce_burst: 1, insar_isce_multi_burst: 2 },
      used_fallback_costs: false,
    }),
    submitJobs: async () => ({ deployment: "basic", submitted_count: 0, jobs: [] }),
    syncJobs: async () => ({ deployment: "basic", jobs: [], truncated: false }),
    downloadFile: async () => ({ deployment: "basic", job_id: "", filename: "", status: "completed", bytes_downloaded: 0, total_bytes: 0, speed_bps: 0, error: null }),
    cancelDownload: async () => undefined,
    savePrefs: async (p) => p,
    openOutputDir: async () => undefined,
    inspectLocalProduct: async () => { throw new Error("unused"); },
    prepareMintpyWorkspace: async () => { throw new Error("unused"); },
    fetchOrbitVectors: async () => ({ vectors: {}, missing: [] }),
  });

  const pageView = render(
    React.createElement(InsarProcessingPage, {
      active: true,
      scenes,
      onRemoveScene: () => {},
      onClearScenes: () => {},
      onGoToWorkbench: () => {},
      focusTabRequest: { tab: "compose", nonce: 1 },
      onOpenAccountSettings: () => {},
    }),
  );
  try {
    await waitFor(() => {
      assert.ok(pageView.queryByTestId("hyp3-insar-looks-select") !== null);
    });
    // Single non-duplicated credits badge in stepper pill (formatted 5,945 积分).
    await waitFor(() => {
      const creditBadges = pageView.getAllByTestId("hyp3-credits-badge");
      assert.equal(creditBadges.length, 1, "Quota badge must not duplicate below stepper");
      assert.ok(creditBadges[0].textContent?.includes("5,945"));
    });

    // Looks control shows spatial resolution hint, NEVER bogus 积分 unit.
    const looksContainer = pageView.getByTestId("hyp3-insar-looks-select").parentElement?.parentElement;
    assert.ok(looksContainer !== null && looksContainer !== undefined);
    assert.ok(looksContainer.textContent?.includes("约 80m / 40m"));
    assert.ok(!looksContainer.textContent?.includes("积分"));
  } finally {
    cleanup();
    setHyp3TestAdapter(null);
  }
});

test("P1 #6 + P1 #9 + P2 #15: Step 04 linked workspace enables re-run, eliminates raw internal IDs, formats seconds, and drops orphan dash", async () => {
  setCurrentLocale("zh-CN");
  setIfgManifestTestAdapterForTests({
    list: async () => [],
    importLocalDir: async () => { throw new Error("unused"); },
    verifyStack: async () => { throw new Error("unused"); },
    removeStack: async () => undefined,
    prepareWorkspace: async () => { throw new Error("unused"); },
    openDir: async () => undefined,
  });
  setInsarMintpyTestAdapterForTests({
    runPipeline: async () => { throw new Error("unused"); },
    getRunStatus: async (ws) => ({
      run_id: "run-linked-1",
      workspace_dir: ws,
      mintpy_dir: `${ws}/mintpy`,
      state: "completed",
      stages: [
        { step: "load_data", status: "completed", fingerprint: "f1", duration_ms: 14651, skipped_cached: false, finished_at: "2026-01-01T00:00:01Z" },
        { step: "invert_network", status: "completed", fingerprint: "f2", duration_ms: 420, skipped_cached: false, finished_at: "2026-01-01T00:00:02Z" },
      ],
      logs_tail: [],
    }),
    applyCorrections: async () => { throw new Error("unused"); },
    queryResult: async () => ({
      ok: true,
      preview_png_data_url: "data:image/png;base64,iVBORw0KGgo=",
      shape: [20, 20],
      crs_epsg: 32614,
      dates: ["20241001", "20241101"],
      stats: { min_mm_yr: -144.4, max_mm_yr: 12.2, mean_mm_yr: -18.5, p98_abs_mm_yr: 110.0 },
    }),
    queryPixel: async () => { throw new Error("unused"); },
    checkWeather: async () => { throw new Error("unused"); },
    exportProduct: async () => { throw new Error("unused"); },
    cancelRun: async () => undefined,
  });

  const controllerRef: { current: InsarInversionWorkbenchController | null } = { current: null };
  const view = render(
    React.createElement(InsarInversionTab, {
      active: true,
      pageActive: true,
      activeSubStep: "04",
      jobs: [],
      workbenchControllerRef: controllerRef,
    }),
  );

  try {
    await waitFor(() => assert.ok(controllerRef.current !== null));
    await act(async () => {
      await controllerRef.current?.hydrateWorkspace("/tmp/eostage-test/mintpy-work", "proj_mexico");
    });

    await waitFor(() => {
      const statusText = view.getByTestId("insar-step04-batch-status").textContent ?? "";
      assert.ok(statusText.includes("mintpy-work"), `Expected linked workspace status, got: ${statusText}`);
    });

    const runBtn = view.getByTestId("insar-run-mintpy-pipeline-btn") as HTMLButtonElement;
    assert.equal(runBtn.disabled, false, "Linked MintPy workspace must enable Step 04 run button");

    const fullText = view.getByTestId("insar-module-04-view").textContent ?? "";
    for (const forbidden of [
      "solidEarthTides",
      "topographicResidual",
      "workspace_prepare",
      "load_data",
      "modify_network",
      "invert_network",
      "0.0–1.0 无量纲",
      "5 种可选模式",
      "4 种改正策略",
      "14651ms",
    ]) {
      assert.ok(!fullText.includes(forbidden), `Step 04 must not expose raw token: ${forbidden}`);
    }
    assert.ok(fullText.includes("14.7s"), "Durations >= 1000ms must format in human seconds");

    const footerText = view.getByTestId("insar-inversion-status-bar").textContent ?? "";
    assert.ok(!footerText.includes("—"), `Footer must not contain orphan dash: ${footerText}`);
  } finally {
    cleanup();
    setIfgManifestTestAdapterForTests(null);
    setInsarMintpyTestAdapterForTests(null);
  }

  // Quality gate no -> no renders localized disabled label instead of raw "no → no".
  const qcView = render(
    React.createElement(InsarModeQualityCard, {
      verdict: {
        status: "PASS",
        mode: "no",
        base_mode: "no",
        corrected_mode: "no",
        reasons: [],
        metrics: {},
      },
    }),
  );
  try {
    const qcText = qcView.getByTestId("insar-mode-quality-card").textContent ?? "";
    assert.ok(!qcText.includes("no → no"));
    assert.ok(qcText.includes("未启用改正"));
  } finally {
    qcView.unmount();
  }
});

test("P2 #12: Time-series probe renders rounded Y ticks including 0 and whitespace-nowrap velocity", () => {
  setCurrentLocale("zh-CN");
  const view = render(
    React.createElement(InsarTimeSeriesDrawer, {
      pixelData: {
        status: "ok",
        row: 12,
        col: 18,
        lat: 19.42954,
        lon: -99.11545,
        velocity_mm_yr: -144.42,
        temporal_coherence: 0.91,
        fit_rms_mm: 2.34,
        dates: ["20241001", "20241106", "20241212", "20250117", "20250222"],
        corrected_mm: [5.4, -31.2, -69.5, -104.8, -144.42],
        fitted_mm: [0, -36.1, -72.2, -108.3, -144.42],
      },
      referencePixel: null,
      onSetReferencePixel: () => {},
      onResetReferencePixel: () => {},
    }),
  );
  try {
    const velocityEl = view.getByTestId("insar-ts-drawer-velocity");
    assert.ok(velocityEl.className.includes("whitespace-nowrap"));
    assert.ok(velocityEl.textContent?.includes("-144.42 mm/yr"));

    const tickLabels = view.getAllByTestId("insar-ts-drawer-ytick").map((el) => el.textContent ?? "");
    assert.ok(tickLabels.includes("0"), `Expected exact 0 tick in ${JSON.stringify(tickLabels)}`);
    for (const label of tickLabels) {
      assert.ok(!/\.\d+$/.test(label), `Expected rounded integer tick for large range, got: ${label}`);
    }

    // P2-2: Reserved constant-height h-5 hover slot exists before hover so hover causes 0px vertical shift.
    const slot = view.getByTestId("insar-ts-drawer-tooltip-slot");
    assert.ok(slot.className.includes("h-5"));
  } finally {
    view.unmount();
  }
});

test("P2 #13 + P2 #15: Step 02 sorts HyP3 jobs chronologically and Map HUD removes mixed-language InSAR LOS Velocity", async () => {
  setCurrentLocale("zh-CN");
  const makeJob = (id: string, filename: string, reqTime: string): Hyp3TrackedJob => ({
    deployment: "basic",
    local_project_name: "cdmx-sbas",
    last_synced_at: reqTime,
    local_downloads: {},
    job: {
      job_id: id,
      job_type: "INSAR_GAMMA",
      name: "cdmx-sbas",
      status_code: "SUCCEEDED",
      request_time: reqTime,
      files: [{ filename, url: `https://example.invalid/${filename}`, size: 1024 }],
      credit_cost: 10,
    },
  });

  const unsorted = [
    makeJob("j3", "S1AA_20241118T122411_20241130T122411_VVP012_INT80_G_ueF_AAAA.zip", "2026-01-01T00:00:00Z"),
    makeJob("j1", "S1AA_20241001T122411_20241013T122411_VVP012_INT80_G_ueF_BBBB.zip", "2026-01-03T00:00:00Z"),
    makeJob("j2", "S1AA_20241025T122411_20241106T122411_VVP012_INT80_G_ueF_CCCC.zip", "2026-01-02T00:00:00Z"),
  ];
  const sorted = [...unsorted].sort(compareHyp3TrackedJobsChronologically);
  assert.deepEqual(
    sorted.map((item) => item.job.job_id),
    ["j1", "j2", "j3"],
  );

  setHyp3TestAdapter({
    getState: async () => ({
      earthdata_readiness: "ready",
      prefs: { deployment: "basic", default_output_dir: null },
      jobs: unsorted,
      active_downloads: [],
    }),
    refreshAccountAndCosts: async () => { throw new Error("unused"); },
    submitJobs: async () => ({ deployment: "basic", submitted_count: 0, jobs: [] }),
    syncJobs: async () => ({ deployment: "basic", jobs: unsorted, truncated: false }),
    downloadFile: async () => { throw new Error("unused"); },
    cancelDownload: async () => undefined,
    savePrefs: async (p) => p,
    openOutputDir: async () => undefined,
    inspectLocalProduct: async () => { throw new Error("unused"); },
    prepareMintpyWorkspace: async () => { throw new Error("unused"); },
    fetchOrbitVectors: async () => ({ vectors: {}, missing: [] }),
  });

  const jobsView = render(
    React.createElement(Hyp3JobsPanel, {
      active: true,
      deployment: "basic",
    }),
  );
  try {
    await waitFor(() => {
      assert.ok(jobsView.queryByTestId("hyp3-job-card-j1") !== null);
    });
    const renderedIds = Array.from(
      jobsView.container.querySelectorAll("[data-testid^='hyp3-job-card-']"),
    ).map((el) => el.getAttribute("data-testid"));
    assert.deepEqual(renderedIds, ["hyp3-job-card-j1", "hyp3-job-card-j2", "hyp3-job-card-j3"]);
  } finally {
    cleanup();
    setHyp3TestAdapter(null);
  }

  const overlayLayer: InsarMapOverlayLayer = {
    id: "insar-test",
    title: "InSAR LOS Velocity",
    workspaceDir: "/tmp/eostage-test/mintpy-work",
    pngDataUrl: "data:image/png;base64,iVBORw0KGgo=",
    bbox: [-99.3, 19.2, -98.8, 19.6],
    boundsLatLon: [19.2, -99.3, 19.6, -98.8],
    opacity: 0.85,
    visible: true,
    unit: "mm/yr",
    colormap: "roma",
    p98AbsMmYr: 120,
    alignmentError: { rms_m: 12.34, max_m: 196.69, pixel_size_m: 80, control_point_count: 9, roundtrip_exact_count: 9 },
    provenance: {
      sourceKind: "hyp3",
      engine: "MintPy",
      algorithm: "SBAS",
    },
  };
  const hudView = render(
    React.createElement(InsarMapHudAndInspector, {
      layer: overlayLayer,
      pixelData: null,
      loadingPixel: false,
      pixelError: null,
      onChangeOpacity: () => {},
    }),
  );
  try {
    const hudText = hudView.getByTestId("insar-map-layer-card").textContent ?? "";
    assert.ok(hudText.includes("InSAR 速率图层"));
    assert.ok(!hudText.includes("InSAR LOS Velocity"), `Map HUD must not duplicate English title: ${hudText}`);
    const alignText = hudView.getByTestId("insar-map-alignment-badge").textContent ?? "";
    assert.ok(alignText.includes("最差\u00A0196.69m"));
  } finally {
    hudView.unmount();
  }
});

test("P1 #10: Configuring NASA Earthdata dispatches eostage:credentials-changed and refreshes Home onboarding toast immediately", async () => {
  setCurrentLocale("zh-CN");
  const scopedSource = (url: string) =>
    `import.meta.env ??= { DEV: true };\n${readFileSync(fileURLToPath(url), "utf8")}`;
  const hooks = registerHooks({
    resolve(specifier, context, nextResolve) {
      return nextResolve(specifier, context);
    },
    load(url, context, nextLoad) {
      if (
        url.endsWith("/DesktopAgentWorkbench.tsx") ||
        url.endsWith("/WorkbenchMap.tsx")
      ) {
        return {
          format: "module",
          shortCircuit: true,
          source: transformSync(scopedSource(url), {
            loader: url.endsWith(".ts") ? "ts" : "tsx",
            format: "esm",
            jsx: "automatic",
          }).code,
        };
      }
      return nextLoad(url, context);
    },
  });
  const { DesktopAgentWorkbench } = await import("./DesktopAgentWorkbench");
  hooks.deregister();

  let earthdataState = "none";
  const base = createWorkbenchTestDesktopShellBridge();
  const agent = {
    ...base.agent,
    channelsGet: async () => [
      {
        id: "demo-channel",
        protocol: "chat_completions",
        base_url: "https://provider.example.invalid/v1",
        model: "demo-model",
        models: [{ id: "demo-model", input_types: ["text"], reasoning_levels: [] }],
        key_ready: true,
        is_default: true,
      },
    ],
    channelsModels: async () => ["demo-model"],
    sessionsList: async () => [],
    runsList: async () => [],
    sessionWork: async () => [],
    permissionModeGet: async () => ({
      effective: "confirm_changes",
      session_override: null,
      global_default: "confirm_changes",
    }),
  } as unknown as DesktopAgentBridge;
  registerTestDesktopShellBridge({
    ...base,
    agent,
    credentials: {
      ...base.credentials,
      getStatus: async () => ({
        ok: true,
        status: {
          cdse: "none",
          earthdata: earthdataState,
          usgs: "none",
          earthdata_input: { mode: "none", token: "", username: "", password: "" },
          bhoonidhi: "none",
          opentopography: "none",
          gacos: "none",
        },
      }),
    },
  });
  window.localStorage.removeItem("eostage.onboarding.calloutDismissed");

  const view = render(
    React.createElement(DesktopAgentWorkbench, {
      openSessionId: null,
      onOpenSettings: () => {},
    }),
  );

  try {
    await waitFor(() => {
      const callout = view.queryByTestId("onboarding-readiness-callout");
      assert.ok(callout !== null);
      assert.ok(callout.textContent?.includes("NASA Earthdata"));
    });

    // Simulate user saving NASA Earthdata credentials in Settings.
    earthdataState = "configured";
    act(() => {
      window.dispatchEvent(
        new window.CustomEvent("eostage:credentials-changed", {
          detail: { accountId: "earthdata" },
        }),
      );
    });

    await waitFor(() => {
      const callout = view.queryByTestId("onboarding-readiness-callout");
      assert.ok(callout !== null);
      assert.ok(
        !callout.textContent?.includes("NASA Earthdata"),
        `Stale NASA Earthdata must disappear after save, got: ${callout.textContent}`,
      );
      assert.ok(callout.textContent?.includes("Copernicus CDSE"));
    });
  } finally {
    cleanup();
    clearTestDesktopShellBridge();
  }
});

test("P2-INSAR-5: Step 04 gacos open-folder button is disabled with tooltip when unbound and opens workspace GACOS dir when bound", async () => {
  setCurrentLocale("zh-CN");
  const openedDirs: string[] = [];
  setHyp3TestAdapter({
    getState: async () => ({
      earthdata_readiness: "ready",
      prefs: { deployment: "basic", default_output_dir: null },
      jobs: [],
      active_downloads: [],
    }),
    refreshAccountAndCosts: async () => { throw new Error("unused"); },
    submitJobs: async () => { throw new Error("unused"); },
    syncJobs: async () => ({ deployment: "basic", jobs: [], truncated: false }),
    downloadFile: async () => { throw new Error("unused"); },
    cancelDownload: async () => undefined,
    savePrefs: async (p) => p,
    openOutputDir: async (_deployment, _jobId, overridePath) => {
      if (overridePath) openedDirs.push(overridePath);
    },
    inspectLocalProduct: async () => { throw new Error("unused"); },
    prepareMintpyWorkspace: async () => { throw new Error("unused"); },
    fetchOrbitVectors: async () => ({ vectors: {}, missing: [] }),
  });
  setIfgManifestTestAdapterForTests({
    list: async () => [],
    importLocalDir: async () => { throw new Error("unused"); },
    verifyStack: async () => { throw new Error("unused"); },
    removeStack: async () => undefined,
    prepareWorkspace: async () => { throw new Error("unused"); },
    openDir: async () => undefined,
  });
  setInsarMintpyTestAdapterForTests({
    runPipeline: async () => { throw new Error("unused"); },
    getRunStatus: async (ws) => ({
      run_id: "run-gacos-1",
      workspace_dir: ws,
      mintpy_dir: `${ws}/mintpy`,
      state: "completed",
      stages: [],
      logs_tail: [],
    }),
    applyCorrections: async () => { throw new Error("unused"); },
    queryResult: async () => ({
      ok: true,
      shape: [10, 10],
      dates: ["20241001", "20241101"],
      stats: { min_mm_yr: -20, max_mm_yr: 10, mean_mm_yr: -2, p98_abs_mm_yr: 18 },
    }),
    queryPixel: async () => { throw new Error("unused"); },
    checkWeather: async () => { throw new Error("unused"); },
    exportProduct: async () => { throw new Error("unused"); },
    cancelRun: async () => undefined,
  });

  const controllerRef: { current: InsarInversionWorkbenchController | null } = { current: null };
  const view = render(
    React.createElement(InsarInversionTab, {
      active: true,
      pageActive: true,
      activeSubStep: "04",
      jobs: [],
      workbenchControllerRef: controllerRef,
    }),
  );

  try {
    await waitFor(() => assert.ok(view.queryByTestId("insar-tropo-method-select") !== null));
    fireEvent.click(view.getByTestId("insar-tropo-method-select"));
    fireEvent.click(view.getByRole("option", { name: "GACOS" }));

    const openBtnUnbound = await waitFor(
      () => view.getByTestId("insar-open-gacos-dir-btn") as HTMLButtonElement,
    );
    assert.equal(openBtnUnbound.disabled, true);
    assert.ok(
      (openBtnUnbound.getAttribute("title") ?? "").includes("工作区"),
      `Disabled GACOS button must expose tooltip, got: ${openBtnUnbound.getAttribute("title")}`,
    );

    await act(async () => {
      await controllerRef.current?.hydrateWorkspace("/tmp/eostage-test/cdmx-ws", "proj_mexico");
    });

    await waitFor(() => {
      const btn = view.getByTestId("insar-open-gacos-dir-btn") as HTMLButtonElement;
      assert.equal(btn.disabled, false);
    });
    fireEvent.click(view.getByTestId("insar-open-gacos-dir-btn"));
    await waitFor(() => {
      assert.deepEqual(openedDirs, ["/tmp/eostage-test/cdmx-ws/GACOS"]);
    });
  } finally {
    cleanup();
    setHyp3TestAdapter(null);
    setIfgManifestTestAdapterForTests(null);
    setInsarMintpyTestAdapterForTests(null);
  }
});
