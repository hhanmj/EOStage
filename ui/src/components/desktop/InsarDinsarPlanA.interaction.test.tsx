import "@/test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import fs from "node:fs";
import path from "node:path";
import { cleanup, fireEvent, render, waitFor } from "@testing-library/react";
import {
  InsarWorkbenchTopbar,
  sopRecipeSortOrder,
} from "./InsarWorkbenchTopbar";
import { InsarWorkflowStepper } from "./InsarWorkflowStepper";
import { Hyp3JobsPanel } from "./Hyp3JobsPanel";
import { InsarProcessingPage } from "./InsarProcessingPage";
import { InsarStandardWorkbenchView } from "./InsarStandardWorkbenchView";
import type { SceneRow } from "@/lib/bridge";
import type { InsarSopRecipe, InsarSopRecipeId } from "@/shell/api/insarProject";
import { setInsarProjectTestAdapterForTests } from "@/shell/api/insarProject";
import {
  setHyp3TestAdapter,
  type Hyp3NewJobRequest,
  type Hyp3TrackedJob,
} from "@/shell/api/hyp3";
import {
  buildHyp3DinsarOverlayLayer,
  setInsarDinsarTestAdapterForTests,
  type Hyp3DinsarPairResult,
  type Hyp3DinsarPrepareRequest,
} from "@/shell/api/insarDinsar";
import {
  ALLOWED_RESULT_METRIC_KEYS,
  buildInsarLiveContextSnapshot,
  validateInsarLiveContextSnapshot,
} from "@/lib/insarLiveContext";
import {
  canExportInsarQgisBundle,
  exportInsarQgisBundle,
} from "@/lib/insarQgisExportActions";
import type { InsarMapOverlayLayer } from "@/lib/insarMapOverlay";
import { panels as zhCNPanels } from "@/i18n/locales/zh-CN/panels";
import { panels as enPanels } from "@/i18n/locales/en/panels";
import { panels as jaPanels } from "@/i18n/locales/ja/panels";

const SAMPLE_RECIPES: InsarSopRecipe[] = [
  {
    recipe_id: "sop_03_hyp3_mintpy_sbas",
    label_key: "panels.insarSop.sop03Label",
    description_key: "panels.insarSop.sop03Desc",
    default_l2_engine: "hyp3_cloud",
    engine_support_state: "executable",
    allowed_l2_engines: [],
    nodes: [],
  },
  {
    recipe_id: "sop_01_local_dinsar",
    label_key: "panels.insarSop.sop01Label",
    description_key: "panels.insarSop.sop01Desc",
    default_l2_engine: "rust_local",
    engine_support_state: "executable",
    allowed_l2_engines: [],
    nodes: [],
  },
  {
    recipe_id: "sop_05_hyp3_dinsar",
    label_key: "panels.insarSop.sop05Label",
    description_key: "panels.insarSop.sop05Desc",
    default_l2_engine: "hyp3_cloud",
    engine_support_state: "executable",
    allowed_l2_engines: [],
    nodes: [],
  },
  {
    recipe_id: "sop_02_local_sbas",
    label_key: "panels.insarSop.sop02Label",
    description_key: "panels.insarSop.sop02Desc",
    default_l2_engine: "rust_local",
    engine_support_state: "executable",
    allowed_l2_engines: [],
    nodes: [],
  },
  {
    recipe_id: "sop_04_external_timeseries",
    label_key: "panels.insarSop.sop04Label",
    description_key: "panels.insarSop.sop04Desc",
    default_l2_engine: "external_ingest",
    engine_support_state: "executable",
    allowed_l2_engines: [],
    nodes: [],
  },
];

const SAMPLE_DINSAR_RESULT: Hyp3DinsarPairResult = {
  pair_id: "S1AA_20250101T001100_20250113T001100_VVP012_INT80_G_ueF_dingri",
  workspace_dir: "/tmp/dinsar_dingri",
  manifest_path: "/tmp/dinsar_dingri/dinsar_pair_manifest.json",
  source_kind: "hyp3_dinsar",
  active_layer_kind: "los_displacement",
  colormap: "vik",
  unit: "mm",
  wrapped_source: "native_wrapped_tif",
  fringe_scale: 1.0,
  fringe_mm: 27.73288,
  wavelength_mm: 55.465763,
  applied_min_coherence: 0.25,
  applied_water_mask: true,
  overlay_png_path: "/tmp/dinsar_dingri/los_displacement_3857.png",
  overlay_data_url: "data:image/png;base64,AAAA",
  los_displacement_tif: "/tmp/dinsar_dingri/los_displacement_mm.tif",
  wrapped_phase_tif: "/tmp/dinsar_dingri/wrapped_phase_rad.tif",
  coherence_tif: "/tmp/dinsar_dingri/coherence.tif",
  dem_tif: "/tmp/dinsar_dingri/dem.tif",
  bounds_wgs84: [87.0, 28.1, 87.9, 29.1],
  corners_wgs84: [
    [87.0, 29.1],
    [87.9, 29.1],
    [87.9, 28.1],
    [87.0, 28.1],
  ],
  width: 1200,
  height: 900,
  reference_lat: 28.51,
  reference_lon: 87.62,
  reference_row: 123,
  reference_col: 456,
  reference_date: "2025-01-01",
  secondary_date: "2025-01-13",
  pass_direction: "DESCENDING",
  baseline_m: 42.5,
  resolution_m: 80.0,
  stats: {
    min_mm: -1062.4,
    max_mm: 758.2,
    mean_mm: -18.5,
    p2_mm: -412.0,
    p98_mm: 288.0,
    display_vabs_mm: 420.0,
    median_coherence: 0.78,
    valid_pixels: 540210,
    total_pixels: 812000,
    valid_ratio: 0.665,
  },
  alignment: {
    rms_m: 0.12,
    tested_pts: 25,
    exact_roundtrip: 25,
  },
};

function makeTwoSlcScenes(): SceneRow[] {
  return [
    {
      scene_id: "S1A_IW_SLC__1SDV_20250101T001100_20250101T001127_057242_070A88_1111",
      product_id: "S1A_IW_SLC__1SDV_20250101T001100_20250101T001127_057242_070A88_1111-SLC",
      file_name: "S1A_IW_SLC__1SDV_20250101T001100_20250101T001127_057242_070A88_1111.zip",
      provider: "asf",
      dataset: "SENTINEL-1",
      platform: "Sentinel-1A",
      product_type: "SLC",
      acquisition_datetime: "2025-01-01T00:11:00Z",
      relative_orbit: 121,
      orbit_direction: "DESCENDING",
      polarization: "VV+VH",
      beam_mode: "IW",
    } as SceneRow,
    {
      scene_id: "S1A_IW_SLC__1SDV_20250113T001100_20250113T001127_057417_071190_2222",
      product_id: "S1A_IW_SLC__1SDV_20250113T001100_20250113T001127_057417_071190_2222-SLC",
      file_name: "S1A_IW_SLC__1SDV_20250113T001100_20250113T001127_057417_071190_2222.zip",
      provider: "asf",
      dataset: "SENTINEL-1",
      platform: "Sentinel-1A",
      product_type: "SLC",
      acquisition_datetime: "2025-01-13T00:11:00Z",
      relative_orbit: 121,
      orbit_direction: "DESCENDING",
      polarization: "VV+VH",
      beam_mode: "IW",
    } as SceneRow,
  ];
}

test("D-InSAR | SBAS topbar switch & sop_05_hyp3_dinsar priority ordering", () => {
  const sorted = [...SAMPLE_RECIPES]
    .sort((a, b) => sopRecipeSortOrder(a.recipe_id) - sopRecipeSortOrder(b.recipe_id))
    .map((r) => r.recipe_id);
  assert.deepEqual(sorted, [
    "sop_05_hyp3_dinsar",
    "sop_01_local_dinsar",
    "sop_03_hyp3_mintpy_sbas",
    "sop_02_local_sbas",
    "sop_04_external_timeseries",
  ]);

  const selectedRecipes: InsarSopRecipeId[] = [];
  const view = render(
    React.createElement(InsarWorkbenchTopbar, {
      assetExplorerOpen: false,
      onToggleAssetExplorer: () => {},
      projects: [],
      activeProjectId: null,
      onSelectProject: () => {},
      onRequestCreateProject: () => {},
      availableRecipes: SAMPLE_RECIPES,
      activeRecipeId: "sop_03_hyp3_mintpy_sbas",
      onSelectRecipe: (id) => selectedRecipes.push(id),
      activeL2Engine: "hyp3_cloud",
      viewMode: "workbench",
      onChangeViewMode: () => {},
      earthdataReady: true,
      creditsSummary: "1000 cr",
      mintpyReady: true,
      mintpyLabel: "mintpy",
      assistantOpen: false,
      onToggleAssistant: () => {},
      onOpenAccountSettings: () => {},
    }),
  );

  try {
    assert.ok(view.queryByTestId("insar-workflow-family-switch") !== null);
    assert.equal(
      view.getByTestId("insar-workflow-family-sbas-btn").getAttribute("aria-selected"),
      "true",
    );
    fireEvent.click(view.getByTestId("insar-workflow-family-dinsar-btn"));
    assert.equal(selectedRecipes[0], "sop_05_hyp3_dinsar");
  } finally {
    view.unmount();
    cleanup();
  }
});

test("SOP-01 and HyP3 locales contain zero stale planned/Phase 3 claims across zh-CN, en, ja", () => {
  for (const [lang, bundle] of [
    ["zh-CN", zhCNPanels],
    ["en", enPanels],
    ["ja", jaPanels],
  ] as const) {
    assert.equal(
      /规划中|planned|計画中/i.test(bundle.insarSop.sop01Desc),
      false,
      `${lang} sop01Desc must not claim planned: ${bundle.insarSop.sop01Desc}`,
    );
    assert.ok(
      bundle.insarSop.sop01Desc.includes("Sentinel-1 Burst"),
      `${lang} sop01Desc must honestly scope to Sentinel-1 Burst`,
    );
    assert.equal(
      /Phase 3|三期|第3期/i.test(bundle.hyp3.engineLocalSoonOption),
      false,
      `${lang} engineLocalSoonOption must not say Phase 3`,
    );
    assert.ok(bundle.insarSop.sop05Label.length > 0, `${lang} sop05Label must exist`);
    assert.ok(bundle.insarSop.sop05Desc.length > 0, `${lang} sop05Desc must exist`);
  }
});

test("Step 01 detects 2-scene differential pair, shows banner, and auto-enables include_wrapped_phase / include_dem / include_los_displacement", async () => {
  const submittedBatches: Hyp3NewJobRequest[][] = [];
  setHyp3TestAdapter({
    getState: async () => ({
      earthdata_readiness: "ready",
      prefs: { deployment: "basic", default_output_dir: "/tmp/hyp3" },
      jobs: [],
      active_downloads: [],
    }),
    refreshAccountAndCosts: async () => ({
      user: { user_id: "tester", remaining_credits: 500, credits_per_month: 1000 },
      costs: {
        rtc_gamma_by_resolution: { "30": 5 },
        insar_gamma_by_looks: { "20x4": 10, "10x2": 15 },
        insar_isce_burst_cost: 1,
        insar_isce_multi_burst_by_looks: {},
      },
      costs_from_server: true,
    }),
    resolveBaselines: async () => ({
      reference_granule_id: "",
      baselines: {},
      unresolved_ids: [],
      source: "test",
    }),
    submitJobs: async (_dep, jobs) => {
      submittedBatches.push(jobs);
      return {
        submitted_jobs: [],
        confirmed_job_ids: [],
        total_credits_estimated: 10,
        partial_error: null,
        failed_from_index: null,
        local_persistence_status: "persisted",
        local_persistence_error: null,
        reconciliation_required: false,
        reconciliation_chunks: [],
      };
    },
  });

  const view = render(
    React.createElement(InsarProcessingPage, {
      scenes: makeTwoSlcScenes(),
      initialViewMode: "classic_steps",
      onOpenAccountSettings: () => {},
      inspectExternalGisOverride: async () => null,
    }),
  );

  try {
    await waitFor(() => {
      assert.ok(view.queryByTestId("insar-step01-two-scene-dinsar-banner") !== null);
    });

    // Step 04 should automatically mark skipped in single-pair D-InSAR mode
    const step04 = view.getByTestId("insar-module-04-btn");
    assert.equal(step04.getAttribute("data-skipped"), "true");

    // Submit the single INSAR_GAMMA job and verify auto-enabled flags
    const submitBtn = view.getByTestId("hyp3-submit-jobs-btn");
    await waitFor(() => {
      assert.equal((submitBtn as HTMLButtonElement).disabled, false);
    });
    fireEvent.click(submitBtn);

    await waitFor(() => {
      assert.equal(submittedBatches.length, 1);
    });
    const req = submittedBatches[0][0];
    assert.equal(req.job_type, "INSAR_GAMMA");
    if (req.job_type === "INSAR_GAMMA") {
      assert.equal(req.job_parameters.include_wrapped_phase, true);
      assert.equal(req.job_parameters.include_dem, true);
      assert.equal(req.job_parameters.include_los_displacement, true);
    }
  } finally {
    setHyp3TestAdapter(null);
    view.unmount();
    cleanup();
  }
});

test("Step 02 downloaded INSAR_GAMMA row exposes Open in D-InSAR Map button and triggers insar_dinsar_prepare_hyp3_pair", async () => {
  const prepareRequests: Hyp3DinsarPrepareRequest[] = [];
  const pushedLayers: InsarMapOverlayLayer[] = [];

  const downloadedJob: Hyp3TrackedJob = {
    deployment: "basic",
    last_synced_at: "2026-12-30T00:00:00Z",
    local_project_name: "dingri-coseismic",
    job: {
      job_id: "job-dingri-01",
      job_type: "INSAR_GAMMA",
      name: "dingri-coseismic",
      status_code: "SUCCEEDED",
      request_time: "2025-01-14T00:00:00Z",
      credit_cost: 10,
      job_parameters: {},
      files: [
        {
          filename: "S1AA_20250101T001100_20250113T001100_VVP012_INT80_G_ueF_dingri.zip",
          size: 123456789,
          url: "https://example.invalid/dingri.zip",
        },
      ],
    },
    local_downloads: {
      "S1AA_20250101T001100_20250113T001100_VVP012_INT80_G_ueF_dingri.zip": {
        saved_path: "/tmp/hyp3/dingri.zip",
        bytes_written: 123456789,
        downloaded_at: "2025-01-14T01:00:00Z",
        exists_on_disk: true,
      },
    },
  };

  setHyp3TestAdapter({
    getState: async () => ({
      earthdata_readiness: "ready",
      prefs: { deployment: "basic", default_output_dir: "/tmp/hyp3" },
      jobs: [downloadedJob],
      active_downloads: [],
    }),
  });
  setInsarDinsarTestAdapterForTests({
    prepareHyp3Pair: async (req) => {
      prepareRequests.push(req);
      return SAMPLE_DINSAR_RESULT;
    },
  });

  const view = render(
    React.createElement(InsarProcessingPage, {
      scenes: [],
      initialViewMode: "classic_steps",
      focusTabRequest: { tab: "compose", composeView: "jobs", nonce: 1 },
      onOpenAccountSettings: () => {},
      onPushToMap: (layer) => pushedLayers.push(layer),
      inspectExternalGisOverride: async () => null,
    }),
  );

  try {
    const openBtn = await waitFor(() => view.getByTestId("hyp3-open-dinsar-map-job-dingri-01"));
    fireEvent.click(openBtn);

    await waitFor(() => {
      assert.equal(prepareRequests.length, 1);
      assert.equal(pushedLayers.length, 1);
    });
    assert.equal(prepareRequests[0].input_path, "/tmp/hyp3/dingri.zip");
    assert.equal(pushedLayers[0].provenance.sourceKind, "hyp3_dinsar");
    assert.equal(pushedLayers[0].wrappedPhaseTifPath, "/tmp/dinsar_dingri/wrapped_phase_rad.tif");
  } finally {
    setHyp3TestAdapter(null);
    setInsarDinsarTestAdapterForTests(null);
    view.unmount();
    cleanup();
  }
});

test("InsarWorkflowStepper marks Step 04 skipped and unlocks Step 05 without mintpyReady in single-pair D-InSAR mode", () => {
  const view = render(
    React.createElement(InsarWorkflowStepper, {
      activeModule: "02",
      onSelectModule: () => {},
      earthdataReady: true,
      creditsSummary: "500 cr",
      mintpyReady: false,
      mintpyLabel: "",
      onOpenAccountSettings: () => {},
      stagedCount: 2,
      activePairCount: 1,
      succeededJobCount: 1,
      activeCloudJobCount: 0,
      stackCount: 0,
      pipelineState: null,
      hasResults: true,
      dinsarSinglePairMode: true,
    }),
  );

  try {
    const step04 = view.getByTestId("insar-module-04-btn");
    const step05 = view.getByTestId("insar-module-05-btn");
    assert.equal(step04.getAttribute("data-skipped"), "true");
    assert.equal(step04.getAttribute("data-prereq-missing"), null);
    assert.ok(
      step04.textContent?.includes("已跳过") ||
        step04.textContent?.includes("Skipped") ||
        step04.textContent?.includes("スキップ"),
    );
    assert.equal(step05.getAttribute("data-prereq-missing"), null);
  } finally {
    view.unmount();
    cleanup();
  }
});

test("InsarStandardWorkbenchView empty state exposes Open Local HyP3 Pair Folder / ZIP action", async () => {
  const openedPaths: string[] = [];
  setInsarProjectTestAdapterForTests({
    listProjects: async () => [],
  });

  const view = render(
    React.createElement(InsarStandardWorkbenchView, {
      active: true,
      onSwitchToClassicStep: () => {},
      earthdataReady: true,
      creditsSummary: "100 cr",
      mintpyReady: false,
      mintpyLabel: "",
      assistantOpen: false,
      onToggleAssistant: () => {},
      onOpenAccountSettings: () => {},
      scenes: [],
      pairingNetwork: null,
      availableStacks: [],
      jobsPanelNode: null,
      pipelineState: null,
      hasResults: false,
      resultMeta: null,
      modeQuality: null,
      workspaceDir: null,
      logsTail: [],
      logsByStep: [],
      onOpenLocalHyp3DinsarPair: (p) => {
        openedPaths.push(p);
      },
    }),
  );

  try {
    const triggerBtn = await waitFor(() => view.getByTestId("insar-open-hyp3-pair-btn"));
    fireEvent.click(triggerBtn);
    const input = view.getByTestId("insar-open-hyp3-pair-input");
    fireEvent.change(input, { target: { value: "/tmp/local_hyp3_pair.zip" } });
    fireEvent.click(view.getByTestId("insar-open-hyp3-pair-submit-btn"));
    assert.deepEqual(openedPaths, ["/tmp/local_hyp3_pair.zip"]);
  } finally {
    setInsarProjectTestAdapterForTests(null);
    view.unmount();
    cleanup();
  }
});

test("hyp3_dinsar QGIS export passes wrapped_phase_tif from wrapped_phase sub-layer and live context stays strictly v3-compliant", async () => {
  const layer = buildHyp3DinsarOverlayLayer({
    ...SAMPLE_DINSAR_RESULT,
    active_layer_kind: "wrapped_phase",
    colormap: "romaO",
    unit: "rad",
  });
  assert.equal(canExportInsarQgisBundle(layer), true);

  let capturedReq: Record<string, unknown> | null = null;
  await exportInsarQgisBundle({
    layer,
    invoker: async <T,>(_cmd, payload) => {
      capturedReq = (payload?.request as Record<string, unknown>) ?? null;
      return {
        package_dir: "/tmp/dinsar_dingri/exports/dingri_qgis",
        qgz_path: "/tmp/dinsar_dingri/exports/dingri_qgis/dingri.qgz",
        deformation_layer_rel: "layers/los_displacement_mm.tif",
        deformation_qml_rel: "layers/los_displacement_mm.qml",
        deformation_v_min: -420,
        deformation_v_max: 420,
        colormap_id: "vik",
        blend_mode: 1,
        included_layers: ["los_displacement_mm", "coherence", "wrapped_phase_rad"],
      } as unknown as T;
    },
  });

  assert.ok(capturedReq !== null);
  assert.equal(capturedReq.wrapped_phase_tif, "/tmp/dinsar_dingri/wrapped_phase_rad.tif");
  assert.equal(capturedReq.deformation_tif, "/tmp/dinsar_dingri/los_displacement_mm.tif");
  assert.equal(capturedReq.deformation_kind, "los_displacement_mm");
  assert.equal(capturedReq.coherence_tif, "/tmp/dinsar_dingri/coherence.tif");

  const snap = buildInsarLiveContextSnapshot({
    capturedAt: "2026-12-30T00:00:00Z",
    activeModule: "05",
    stageLabel: "",
    earthdataReady: true,
    earthdataStatus: "ready",
    mintpyReady: false,
    sceneCount: 2,
    pairCount: 1,
    stackReady: true,
    dinsarPair: {
      pairId: SAMPLE_DINSAR_RESULT.pair_id,
      referenceDate: "2025-01-01",
      secondaryDate: "2025-01-13",
      passDirection: "DESCENDING",
      baselineM: 42.5,
      wrappedSource: "native_wrapped_tif",
      minMm: -1062.4,
      maxMm: 758.2,
      medianCoherence: 0.78,
      validRatio: 0.665,
      referenceLat: 28.51,
      referenceLon: 87.62,
    },
  });

  const validation = validateInsarLiveContextSnapshot(snap);
  assert.equal(validation.ok, true, `validation failed: ${validation.errors.join(", ")}`);
  assert.equal(snap.workflow?.stage, "dinsar_single_pair_analysis");
  assert.equal(snap.workflow?.stage_label, "Cloud HyP3 Single-Pair D-InSAR");
  assert.ok(snap.inversion?.network_summary?.includes("2025-01-01->2025-01-13"));
  assert.ok(snap.inversion?.result_metrics !== null);
  for (const key of Object.keys(snap.inversion?.result_metrics ?? {})) {
    assert.ok(ALLOWED_RESULT_METRIC_KEYS.has(key), `unexpected v3 key: ${key}`);
  }
});

const REAL_SOP05_RECIPE: InsarSopRecipe = {
  recipe_id: "sop_05_hyp3_dinsar",
  label_key: "panels.insarSop.sop05Label",
  description_key: "panels.insarSop.sop05Desc",
  default_l2_engine: "hyp3_cloud",
  engine_support_state: "executable",
  allowed_l2_engines: [
    {
      engine: "hyp3_cloud",
      support_state: "executable",
      label_key: "panels.insarSop.engineHyp3Cloud",
    },
  ],
  nodes: [
    {
      node_id: "l1_pair_select",
      layer: "L1",
      order: 1,
      label_key: "panels.insarPipeline.nodeScenePairing",
      locked_params: [],
      default_params: {},
      upstream_node_ids: [],
      affected_param_keys: [],
    },
    {
      node_id: "l2_hyp3_single_pair",
      layer: "L2",
      order: 2,
      label_key: "panels.insarPipeline.nodeHyp3CloudJobs",
      locked_params: [],
      default_params: {},
      upstream_node_ids: ["l1_pair_select"],
      affected_param_keys: [],
    },
    {
      node_id: "l3_dinsar_map_qc",
      layer: "L3",
      order: 3,
      label_key: "panels.insarPipeline.nodePostQc",
      locked_params: [],
      default_params: {},
      upstream_node_ids: ["l2_hyp3_single_pair"],
      affected_param_keys: [],
    },
  ],
};

test("R1 P1-1 & P1-2: Craft Workbench wires real 3-node sop_05_hyp3_dinsar recipe, syncs workflowFamily, hides MintPy warning and Run button, and keeps local HyP3 pair import accessible", async () => {
  const familyChanges: Array<"dinsar" | "sbas"> = [];
  const cloudJobsActiveChanges: boolean[] = [];
  const openedLocalPaths: string[] = [];
  let reopenCount = 0;
  let mintpyRunCalled = 0;

  setInsarProjectTestAdapterForTests({
    listProjects: async () => [
      {
        project_id: "proj-dingri-dinsar",
        name: "Dingri D-InSAR",
        root_dir: "/tmp/proj_dingri",
        updated_at: "2026-12-30T00:00:00Z",
        exists_on_disk: true,
      },
    ],
    inspectProject: async () => ({
      manifest: {
        schema_version: 1,
        project_id: "proj-dingri-dinsar",
        name: "Dingri D-InSAR",
        root_dir: "/tmp/proj_dingri",
        created_at: "2026-12-30T00:00:00Z",
        updated_at: "2026-12-30T00:00:00Z",
        active_recipe_id: "sop_05_hyp3_dinsar",
        active_l2_engine: "hyp3_cloud",
        param_overrides: {},
        runs: [],
      },
      recipe: REAL_SOP05_RECIPE,
      available_recipes: [REAL_SOP05_RECIPE, ...SAMPLE_RECIPES.filter((r) => r.recipe_id !== "sop_05_hyp3_dinsar")],
      assets: {
        project_root: "/tmp/proj_dingri",
        scanned_at: "2026-12-30T00:00:00Z",
        buckets: [],
        total_entries_scanned: 0,
        truncated: false,
      },
      qc_reports: [],
      effective_params: {},
    }),
  });

  const view = render(
    React.createElement(InsarStandardWorkbenchView, {
      active: true,
      onSwitchToClassicStep: () => {},
      earthdataReady: true,
      creditsSummary: "500 cr",
      mintpyReady: false,
      mintpyLabel: "",
      assistantOpen: false,
      onToggleAssistant: () => {},
      onOpenAccountSettings: () => {},
      scenes: [],
      pairingNetwork: null,
      availableStacks: [],
      jobsPanelNode: React.createElement("div", { "data-testid": "mock-hyp3-jobs-panel" }, "Jobs"),
      pipelineState: null,
      hasResults: false,
      resultMeta: null,
      modeQuality: null,
      workspaceDir: null,
      logsTail: [],
      logsByStep: [],
      onRequestRunPipeline: () => {
        mintpyRunCalled += 1;
      },
      onOpenLocalHyp3DinsarPair: (p) => {
        openedLocalPaths.push(p);
      },
      activeDinsarPair: SAMPLE_DINSAR_RESULT,
      onReopenActiveDinsarMap: () => {
        reopenCount += 1;
      },
      workflowFamily: "dinsar",
      onChangeWorkflowFamily: (f) => familyChanges.push(f),
      onCloudJobsNodeActiveChange: (sel) => cloudJobsActiveChanges.push(sel),
    }),
  );

  try {
    // Loads project, syncs workflowFamily to dinsar, hides MintPy warning & SBAS run button
    await waitFor(() => {
      assert.ok(view.queryByTestId("insar-pipeline-node-l1_pair_select") !== null);
    });
    assert.ok(familyChanges.includes("dinsar"));
    assert.ok(view.queryByTestId("insar-env-mintpy-btn") === null, "must hide MintPy warning on sop_05_hyp3_dinsar");
    assert.ok(view.queryByTestId("insar-env-earthdata-btn") !== null);
    assert.ok(view.queryByTestId("insar-pipeline-quick-run-btn") === null, "must hide MintPy SBAS run button on sop_05_hyp3_dinsar");

    // Node 1: l1_pair_select -> L1 viewport + Step 01 CTA
    assert.ok(view.queryByTestId("insar-viewport-l1") !== null);
    assert.ok(view.queryByTestId("insar-node-open-step01-btn") !== null);

    // Node 2: l2_hyp3_single_pair -> jobsPanelNode + cloud-jobs active callback + inspector import card
    fireEvent.click(view.getByTestId("insar-pipeline-node-l2_hyp3_single_pair"));
    await waitFor(() => {
      assert.ok(view.queryByTestId("insar-viewport-cloud-jobs") !== null);
      assert.ok(view.queryByTestId("mock-hyp3-jobs-panel") !== null);
    });
    assert.ok(cloudJobsActiveChanges.includes(true));
    assert.ok(view.queryByTestId("insar-node-open-step02-btn") !== null);
    assert.ok(view.queryByTestId("insar-node-dinsar-import-card") !== null);

    // Node 3: l3_dinsar_map_qc -> honest D-InSAR viewport (NEVER MintPy SBAS) + local import + reopen CTA
    fireEvent.click(view.getByTestId("insar-pipeline-node-l3_dinsar_map_qc"));
    await waitFor(() => {
      assert.ok(view.queryByTestId("insar-viewport-dinsar-map-qc") !== null);
    });
    assert.ok(view.queryByTestId("insar-viewport-inversion") === null, "must NOT fall through to MintPy SBAS");
    fireEvent.click(view.getByTestId("insar-viewport-dinsar-open-map-btn"));
    assert.equal(reopenCount, 1);

    fireEvent.change(view.getByTestId("insar-viewport-dinsar-import-input"), {
      target: { value: "/tmp/open_project_hyp3_pair.zip" },
    });
    fireEvent.click(view.getByTestId("insar-viewport-dinsar-import-submit-btn"));
    assert.deepEqual(openedLocalPaths, ["/tmp/open_project_hyp3_pair.zip"]);
    assert.equal(mintpyRunCalled, 0);
  } finally {
    setInsarProjectTestAdapterForTests(null);
    view.unmount();
    cleanup();
  }
});

test("R1 P1-3: INSAR_ISCE_MULTI_BURST exposes Open in D-InSAR Map button and DesktopWorkbench re-queries open pixel on mask/fringe change", async () => {
  const opened: string[] = [];
  const multiBurstJob: Hyp3TrackedJob = {
    deployment: "basic",
    last_synced_at: "2026-12-30T00:00:00Z",
    local_project_name: "dingri-multiburst",
    job: {
      job_id: "job-mb-01",
      job_type: "INSAR_ISCE_MULTI_BURST",
      name: "dingri-multiburst",
      status_code: "SUCCEEDED",
      request_time: "2025-01-14T00:00:00Z",
      credit_cost: 5,
      job_parameters: {},
      files: [
        {
          filename: "S1_multiburst_20250101_20250113.zip",
          size: 88888888,
          url: "https://example.invalid/mb.zip",
        },
      ],
    },
    local_downloads: {
      "S1_multiburst_20250101_20250113.zip": {
        saved_path: "/tmp/hyp3/mb.zip",
        bytes_written: 88888888,
        downloaded_at: "2025-01-14T01:00:00Z",
        exists_on_disk: true,
      },
    },
  };

  setHyp3TestAdapter({
    getState: async () => ({
      earthdata_readiness: "ready",
      prefs: { deployment: "basic", default_output_dir: "/tmp/hyp3" },
      jobs: [multiBurstJob],
      active_downloads: [],
    }),
  });

  const view = render(
    React.createElement(Hyp3JobsPanel, {
      active: true,
      deployment: "basic",
      onOpenDinsarMap: (_job, savedPath) => {
        opened.push(savedPath);
      },
    }),
  );

  try {
    const btn = await waitFor(() => view.getByTestId("hyp3-open-dinsar-map-job-mb-01"));
    fireEvent.click(btn);
    assert.deepEqual(opened, ["/tmp/hyp3/mb.zip"]);
  } finally {
    setHyp3TestAdapter(null);
    view.unmount();
    cleanup();
  }

  // Verify DesktopWorkbench re-queries open D-InSAR pixel when mask or fringeScale changes
  const desktopSrc = fs.readFileSync(
    path.resolve(process.cwd(), "src/components/desktop/DesktopWorkbench.tsx"),
    "utf8",
  );
  const displayIdx = desktopSrc.indexOf("const handleInsarMapDisplayOptions = useCallback");
  const displaySlice = desktopSrc.slice(displayIdx, displayIdx + 7000);
  assert.ok(displaySlice.includes("maskOrFringeChanged"));
  assert.ok(displaySlice.includes("queryInsarMapPixel("));
});

test("R1 P2-1 & P2-3: unlocked Step 05 renders honest single-pair D-InSAR summary card with reopen CTA and Browse Folder / Browse ZIP buttons", async () => {
  const pushedLayers: InsarMapOverlayLayer[] = [];
  const downloadedJob: Hyp3TrackedJob = {
    deployment: "basic",
    last_synced_at: "2026-12-30T00:00:00Z",
    local_project_name: "dingri-coseismic",
    job: {
      job_id: "job-step05-01",
      job_type: "INSAR_GAMMA",
      name: "dingri-coseismic",
      status_code: "SUCCEEDED",
      request_time: "2025-01-14T00:00:00Z",
      credit_cost: 10,
      job_parameters: {},
      files: [
        {
          filename: "S1AA_20250101T001100_20250113T001100_VVP012_INT80_G_ueF_dingri.zip",
          size: 123456789,
          url: "https://example.invalid/dingri.zip",
        },
      ],
    },
    local_downloads: {
      "S1AA_20250101T001100_20250113T001100_VVP012_INT80_G_ueF_dingri.zip": {
        saved_path: "/tmp/hyp3/dingri.zip",
        bytes_written: 123456789,
        downloaded_at: "2025-01-14T01:00:00Z",
        exists_on_disk: true,
      },
    },
  };

  setHyp3TestAdapter({
    getState: async () => ({
      earthdata_readiness: "ready",
      prefs: { deployment: "basic", default_output_dir: "/tmp/hyp3" },
      jobs: [downloadedJob],
      active_downloads: [],
    }),
  });
  setInsarDinsarTestAdapterForTests({
    prepareHyp3Pair: async () => SAMPLE_DINSAR_RESULT,
  });

  const view = render(
    React.createElement(InsarProcessingPage, {
      scenes: [],
      initialViewMode: "classic_steps",
      focusTabRequest: { tab: "compose", composeView: "jobs", nonce: 7 },
      onOpenAccountSettings: () => {},
      onPushToMap: (layer) => pushedLayers.push(layer),
      inspectExternalGisOverride: async () => null,
    }),
  );

  try {
    // Open D-InSAR map from Step 02 to populate activeDinsarPair
    const openBtn = await waitFor(() => view.getByTestId("hyp3-open-dinsar-map-job-step05-01"));
    fireEvent.click(openBtn);
    await waitFor(() => assert.equal(pushedLayers.length, 1));

    // Click unlocked Step 05 -> must show honest D-InSAR summary card (NOT MintPy empty state)
    fireEvent.click(view.getByTestId("insar-module-05-btn"));
    await waitFor(() => {
      assert.ok(view.queryByTestId("insar-step05-dinsar-summary-card") !== null);
    });
    assert.ok(view.queryByTestId("insar-step05-goto-pipeline-btn") === null);
    assert.ok(view.queryByTestId("insar-step05-hyp3-pair-browse-folder-btn") !== null);
    assert.ok(view.queryByTestId("insar-step05-hyp3-pair-browse-zip-btn") !== null);

    // Reopen CTA pushes layer again
    fireEvent.click(view.getByTestId("insar-step05-reopen-dinsar-map-btn"));
    assert.equal(pushedLayers.length, 2);

    // Switch back to unrun SBAS -> Step 04 unskipped, Step 05 shows SBAS empty state (never stale D-InSAR card)
    fireEvent.click(view.getByTestId("insar-classic-family-sbas-btn"));
    await waitFor(() => {
      assert.equal(view.queryByTestId("insar-step05-dinsar-summary-card"), null);
      assert.ok(view.queryByTestId("insar-step05-goto-pipeline-btn") !== null);
    });
    assert.equal(
      view.getByTestId("insar-module-04-btn").getAttribute("data-skipped"),
      null,
    );
  } finally {
    setHyp3TestAdapter(null);
    setInsarDinsarTestAdapterForTests(null);
    view.unmount();
    cleanup();
  }
});

test("dot R2 P2-3: empty D-InSAR Step 05 CTA routes to Step 02 Cloud Jobs and Assistant context omits SBAS/Step04 draft params", async () => {
  setHyp3TestAdapter({
    getState: async () => ({
      earthdata_readiness: "ready",
      prefs: { deployment: "basic", default_output_dir: "/tmp/hyp3" },
      jobs: [],
      active_downloads: [],
    }),
  });
  const capturedContexts: Array<Record<string, unknown>> = [];
  const view = render(
    React.createElement(InsarProcessingPage, {
      scenes: [],
      initialViewMode: "classic_steps",
      onOpenAccountSettings: () => {},
      assistantBridgeOverride: {
        channelsGet: async () => [{
          id: "dinsar-r2-openai",
          display_name: "D-InSAR R2",
          protocol: "openai_chat_completions",
          base_url: "https://example.invalid/v1",
          model: "dinsar-model",
          models: [{ id: "dinsar-model", input_types: ["text"], reasoning_levels: [] }],
          key_ready: true,
          is_default: true,
        }],
        disabledItemsGet: async () => ({
          disabled_providers: [],
          disabled_models: [],
          disabled_skills: [],
        }),
        sessionsList: async () => [],
        sessionsCreate: async () => ({ session_id: "sess-dinsar-r2", ephemeral: true }) as never,
        send: async (_sessionId, _text, context) => {
          if (context?.insar_context) {
            capturedContexts.push(context.insar_context as Record<string, unknown>);
          }
          return "run-dinsar-r2";
        },
        streamPoll: async (_sessionId, cursor) => ({
          cursor: cursor + 1,
          events: [{
            seq: cursor + 1,
            kind: "conclusion",
            payload: { run_id: "run-dinsar-r2", text: "ok", claims: [] },
          }],
        }),
        runCancel: async () => true,
      },
    }),
  );
  try {
    fireEvent.click(view.getByTestId("insar-classic-family-dinsar-btn"));
    fireEvent.click(view.getByTestId("insar-module-05-btn"));
    const cta = await waitFor(() => view.getByTestId("insar-step05-dinsar-goto-jobs-btn"));
    assert.equal(view.queryByTestId("insar-step05-goto-pipeline-btn"), null);

    // Open Assistant and send a prompt to inspect the live D-InSAR context snapshot.
    fireEvent.click(view.getByTestId("insar-assistant-trigger"));
    await waitFor(() => {
      assert.ok(view.queryByTestId("insar-assistant-status-capsule"));
      assert.equal(view.queryByTestId("insar-assistant-no-model-banner"), null);
    });
    const input = await waitFor(() => view.getByTestId("insar-assistant-input"));
    fireEvent.change(input, { target: { value: "status" } });
    fireEvent.click(view.getByTestId("insar-assistant-send-btn"));
    await waitFor(() => assert.ok(capturedContexts.length >= 1));
    const netSummary = String(
      ((capturedContexts[0].inversion as Record<string, unknown> | undefined)?.network_summary as
        | string
        | undefined) ?? "",
    );
    assert.ok(netSummary.includes("workflow=dinsar"), JSON.stringify(capturedContexts[0]));
    assert.equal(netSummary.includes("step04("), false, netSummary);
    assert.equal(netSummary.includes("pairing="), false, netSummary);
    assert.equal(netSummary.includes("epochs /"), false, netSummary);

    fireEvent.click(cta);
    await waitFor(() => {
      assert.equal(view.getByTestId("insar-compose-subview-jobs").getAttribute("data-active"), "true");
    });
  } finally {
    setHyp3TestAdapter(null);
    view.unmount();
    cleanup();
  }
});
