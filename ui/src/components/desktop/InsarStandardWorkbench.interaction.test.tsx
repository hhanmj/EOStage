import "@/test-utils/setup-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import React from "react";
import { cleanup, fireEvent, render, waitFor } from "@testing-library/react";
import { setCurrentLocale } from "@/i18n";
import {
  setInsarMintpyTestAdapterForTests,
  type InsarPipelineRunRequest,
} from "@/shell/api/insarMintpy";
import {
  computePipelineNodeStaleSet,
  setInsarProjectTestAdapterForTests,
  type InsarL2EngineKind,
  type InsarProjectIndexEntry,
  type InsarProjectInspection,
  type InsarProjectManifest,
  type InsarProjectRecordRunRequest,
  type InsarSopRecipe,
  type InsarSopRecipeId,
  type LocalSbasStackInputs,
  type StageQcReport,
} from "@/shell/api/insarProject";
import { InsarAssetExplorer } from "./InsarAssetExplorer";
import { InsarProcessingPage } from "./InsarProcessingPage";
import { InsarNodeInspector } from "./InsarNodeInspector";
import { InsarStandardWorkbenchView } from "./InsarStandardWorkbenchView";
import {
  InsarInversionTab,
  type InsarInversionWorkbenchController,
} from "./InsarInversionTab";

const BUILTIN_RECIPES: InsarSopRecipe[] = [
  {
    recipe_id: "sop_01_local_dinsar",
    label_key: "panels.insarSop.sop01Label",
    description_key: "panels.insarSop.sop01Desc",
    default_l2_engine: "rust_local",
    engine_support_state: "executable",
    allowed_l2_engines: [
      {
        engine: "rust_local",
        support_state: "executable",
        label_key: "panels.insarSop.engineRustLocal",
      },
    ],
    nodes: [
      {
        node_id: "l1_rslc_select",
        layer: "L1",
        order: 10,
        label_key: "panels.insarPipeline.nodeRslcSelect",
        locked_params: [],
        default_params: {},
        upstream_node_ids: [],
        affected_param_keys: [],
      },
      {
        node_id: "l1_dem_orbit",
        layer: "L1",
        order: 20,
        label_key: "panels.insarPipeline.nodeDemOrbit",
        locked_params: [],
        default_params: {},
        upstream_node_ids: ["l1_rslc_select"],
        affected_param_keys: [],
      },
      {
        node_id: "l2_local_coreg_ifg",
        layer: "L2",
        order: 30,
        label_key: "panels.insarPipeline.nodeLocalCoregIfg",
        locked_params: [],
        default_params: {
          multilook_range: 10,
          multilook_azimuth: 2,
          write_rslc: true,
        },
        upstream_node_ids: ["l1_dem_orbit"],
        affected_param_keys: ["multilook_range", "multilook_azimuth", "write_rslc"],
      },
      {
        node_id: "l2_local_unwrap",
        layer: "L2",
        order: 40,
        label_key: "panels.insarPipeline.nodeLocalUnwrap",
        locked_params: [],
        default_params: {
          unwrap_method: "mcf",
          unwrap_coherence_threshold: 0.25,
          unwrap_min_component_pixels: 64,
        },
        upstream_node_ids: ["l2_local_coreg_ifg"],
        affected_param_keys: [
          "unwrap_method",
          "unwrap_coherence_threshold",
          "unwrap_min_component_pixels",
        ],
      },
      {
        node_id: "l3_dinsar_geocode_qc",
        layer: "L3",
        order: 50,
        label_key: "panels.insarPipeline.nodeDinsarGeocodeQc",
        locked_params: [],
        default_params: {
          geocode_enabled: true,
          geocode_resolution_deg: 0.0002777777777777778,
        },
        upstream_node_ids: ["l2_local_unwrap"],
        affected_param_keys: ["geocode_enabled", "geocode_resolution_deg"],
      },
    ],
  },
  {
    recipe_id: "sop_02_local_sbas",
    label_key: "panels.insarSop.sop02Label",
    description_key: "panels.insarSop.sop02Desc",
    default_l2_engine: "rust_local",
    engine_support_state: "executable",
    allowed_l2_engines: [
      {
        engine: "rust_local",
        support_state: "executable",
        label_key: "panels.insarSop.engineRustLocal",
      },
    ],
    nodes: [
      {
        node_id: "l1_rslc_pool",
        layer: "L1",
        order: 10,
        label_key: "panels.insarPipeline.nodeRslcPool",
        locked_params: [],
        default_params: {},
        upstream_node_ids: [],
        affected_param_keys: [],
      },
      {
        node_id: "l1_baseline_plan",
        layer: "L1",
        order: 20,
        label_key: "panels.insarPipeline.nodeBaselinePlan",
        locked_params: [],
        default_params: {
          max_temporal_baseline_days: 60,
          max_perp_baseline_m: 200,
          k_nearest: 3,
        },
        upstream_node_ids: ["l1_rslc_pool"],
        affected_param_keys: [
          "max_temporal_baseline_days",
          "max_perp_baseline_m",
          "k_nearest",
        ],
      },
      {
        node_id: "l2_local_ifg_stack",
        layer: "L2",
        order: 30,
        label_key: "panels.insarPipeline.nodeLocalIfgStack",
        locked_params: [],
        default_params: {
          unwrap_method: "mcf",
          coherence_threshold: 0.25,
          multilook_range: 10,
          multilook_azimuth: 2,
        },
        upstream_node_ids: ["l1_baseline_plan"],
        affected_param_keys: [
          "max_temporal_baseline_days",
          "max_perp_baseline_m",
          "k_nearest",
          "unwrap_method",
          "coherence_threshold",
          "multilook_range",
          "multilook_azimuth",
        ],
      },
    ],
  },
  {
    recipe_id: "sop_03_hyp3_mintpy_sbas",
    label_key: "panels.insarSop.sop03Label",
    description_key: "panels.insarSop.sop03Desc",
    default_l2_engine: "hyp3_cloud",
    engine_support_state: "executable",
    allowed_l2_engines: [
      {
        engine: "hyp3_cloud",
        support_state: "executable",
        label_key: "panels.insarSop.engineHyp3Cloud",
      },
      {
        engine: "external_ingest",
        support_state: "executable",
        label_key: "panels.insarSop.engineExternalIngest",
      },
      {
        engine: "rust_local",
        support_state: "planned_l2",
        label_key: "panels.insarSop.engineRustLocal",
      },
    ],
    nodes: [
      {
        node_id: "l1_scene_pairing",
        layer: "L1",
        order: 10,
        label_key: "panels.insarPipeline.nodeScenePairing",
        locked_params: [],
        default_params: {},
        upstream_node_ids: [],
        affected_param_keys: [],
      },
      {
        node_id: "l2_hyp3_cloud_jobs",
        layer: "L2",
        order: 20,
        label_key: "panels.insarPipeline.nodeHyp3CloudJobs",
        locked_params: ["l2_engine"],
        default_params: { l2_engine: "hyp3_cloud" },
        upstream_node_ids: ["l1_scene_pairing"],
        affected_param_keys: [],
      },
      {
        node_id: "l2_stack_prepare",
        layer: "L2",
        order: 30,
        label_key: "panels.hyp3.pipelineStepWorkspacePrepare",
        locked_params: [],
        default_params: {},
        upstream_node_ids: ["l2_hyp3_cloud_jobs"],
        affected_param_keys: [],
      },
      {
        node_id: "load_data",
        layer: "L3",
        order: 40,
        label_key: "panels.hyp3.pipelineStepLoadData",
        locked_params: ["input_format"],
        default_params: { input_format: "hyp3_geotiff" },
        upstream_node_ids: ["l2_stack_prepare"],
        affected_param_keys: [],
      },
      {
        node_id: "modify_network",
        layer: "L3",
        order: 50,
        label_key: "panels.hyp3.pipelineStepModifyNetwork",
        locked_params: [],
        default_params: {
          network_coherence_based: true,
          network_min_coherence: 0.45,
          network_keep_min_span_tree: true,
        },
        upstream_node_ids: ["load_data"],
        affected_param_keys: [
          "network_coherence_based",
          "network_min_coherence",
          "network_keep_min_span_tree",
        ],
      },
      {
        node_id: "reference_point",
        layer: "L3",
        order: 60,
        label_key: "panels.hyp3.pipelineStepReferencePoint",
        locked_params: [],
        default_params: { reference_lalo: "" },
        upstream_node_ids: ["modify_network"],
        affected_param_keys: ["reference_lalo"],
      },
      {
        node_id: "correct_troposphere",
        layer: "L3",
        order: 90,
        label_key: "panels.hyp3.pipelineStepCorrectTroposphere",
        locked_params: [],
        default_params: { tropo_method: "no" },
        upstream_node_ids: ["reference_point"],
        affected_param_keys: ["tropo_method"],
      },
      {
        node_id: "post_process",
        layer: "L3",
        order: 100,
        label_key: "panels.hyp3.pipelineStepPostProcess",
        locked_params: ["mode_quality_contract_version"],
        default_params: { mode_quality_contract_version: 2 },
        upstream_node_ids: ["correct_troposphere"],
        affected_param_keys: [],
      },
    ],
  },
  {
    recipe_id: "sop_04_external_timeseries",
    label_key: "panels.insarSop.sop04Label",
    description_key: "panels.insarSop.sop04Desc",
    default_l2_engine: "external_ingest",
    engine_support_state: "executable",
    allowed_l2_engines: [
      {
        engine: "external_ingest",
        support_state: "executable",
        label_key: "panels.insarSop.engineExternalIngest",
      },
    ],
    nodes: [
      {
        node_id: "l1_external_import",
        layer: "L1",
        order: 10,
        label_key: "panels.insarPipeline.nodeExternalImport",
        locked_params: [],
        default_params: {},
        upstream_node_ids: [],
        affected_param_keys: [],
      },
    ],
  },
];

function createInMemoryProjectAdapter() {
  const projects = new Map<string, InsarProjectManifest>();
  const seed: InsarProjectManifest = {
    schema_version: 1,
    project_id: "proj_sample",
    name: "Sample SBAS Project",
    root_dir: "sample-project",
    created_at: "2026-12-23T00:00:00Z",
    updated_at: "2026-12-23T01:00:00Z",
    active_recipe_id: "sop_03_hyp3_mintpy_sbas",
    active_l2_engine: "hyp3_cloud",
    linked_manifest_id: "stack_demo",
    linked_mintpy_workspace_dir: "/virtual/ws_demo",
    aoi_summary: null,
    param_overrides: {},
    runs: [
      {
        run_id: "run_alpha",
        recipe_id: "sop_03_hyp3_mintpy_sbas",
        l2_engine: "hyp3_cloud",
        created_at: "2026-12-23T00:10:00Z",
        finished_at: "2026-12-23T00:12:00Z",
        final_state: "completed",
        workspace_dir: "ws-alpha",
        mintpy_dir: "ws-alpha/mintpy",
        snapshot_dir: null,
        param_overrides_snapshot: {
          network_min_coherence: 0.45,
          tropo_method: "no",
        },
        metrics: {
          pair_count: 18,
          epoch_count: 9,
          min_mm_yr: -42.5,
          max_mm_yr: 11.2,
          mean_mm_yr: -3.1,
          p98_abs_mm_yr: 29.4,
          valid_sampled_pixels: 14500,
          duration_ms_total: 120000,
        },
        mode_quality_status: "PASS",
        mode_quality_verdict_id: "vq_alpha",
        preview_png_path: null,
        map_overlay_png_path: null,
        map_overlay_bounds_latlon: null,
        timeseries_base_sha256: null,
      },
      {
        run_id: "run_beta",
        recipe_id: "sop_03_hyp3_mintpy_sbas",
        l2_engine: "hyp3_cloud",
        created_at: "2026-12-23T00:20:00Z",
        finished_at: "2026-12-23T00:23:00Z",
        final_state: "completed",
        workspace_dir: "ws-beta",
        mintpy_dir: "ws-beta/mintpy",
        snapshot_dir: null,
        param_overrides_snapshot: {
          network_min_coherence: 0.45,
          tropo_method: "pyaps",
        },
        metrics: {
          pair_count: 18,
          epoch_count: 9,
          min_mm_yr: null,
          max_mm_yr: null,
          mean_mm_yr: null,
          p98_abs_mm_yr: null,
          valid_sampled_pixels: null,
          duration_ms_total: 180000,
        },
        mode_quality_status: "RISK",
        mode_quality_verdict_id: "vq_beta",
        preview_png_path: null,
        map_overlay_png_path: null,
        map_overlay_bounds_latlon: null,
        timeseries_base_sha256: null,
      },
    ],
  };
  projects.set(seed.project_id, seed);

  const buildInspection = (manifest: InsarProjectManifest): InsarProjectInspection => {
    const recipe =
      BUILTIN_RECIPES.find((r) => r.recipe_id === manifest.active_recipe_id) ??
      BUILTIN_RECIPES[2];
    const effectiveParams: Record<string, unknown> = {};
    for (const node of recipe.nodes) {
      Object.assign(effectiveParams, node.default_params);
    }
    Object.assign(effectiveParams, manifest.param_overrides);

    const isSop01 = manifest.active_recipe_id === "sop_01_local_dinsar";
    const isPlanned =
      !isSop01 &&
      (manifest.active_l2_engine === "rust_local" ||
        recipe.engine_support_state === "planned_l2");
    const qcReports: StageQcReport[] = recipe.nodes.map((node) => {
      const isNodePlanned = isPlanned;
      const hasOverrideMismatch =
        !isNodePlanned &&
        !isSop01 &&
        node.affected_param_keys.some(
          (k) =>
            Object.prototype.hasOwnProperty.call(manifest.param_overrides, k) &&
            manifest.param_overrides[k] !== node.default_params[k],
        );
      return {
        node_id: node.node_id,
        layer: node.layer,
        status: isNodePlanned
          ? "planned"
          : isSop01
            ? "pending"
            : node.node_id === "load_data"
            ? "cached"
            : node.node_id === "modify_network"
              ? "cached"
              : node.node_id === "correct_troposphere" &&
                  effectiveParams.tropo_method === "no"
                ? "skipped"
                : "pass",
        stale_due_to_override: hasOverrideMismatch,
        metrics: node.node_id === "load_data" ? { pairs: 18 } : {},
        warnings: [],
        blocking_error: null,
        evidence_paths: node.node_id === "load_data" ? ["sample/mintpy/load_data.done.json"] : [],
        duration_ms:
          node.node_id === "load_data"
            ? 2400
            : node.node_id === "modify_network"
              ? 1200
              : node.node_id === "correct_troposphere"
                ? 0
                : 800,
        fingerprint: node.node_id === "load_data" ? "abcdef1234567890" : "1234567890abcdef",
      };
    });

    return {
      manifest,
      recipe,
      available_recipes: BUILTIN_RECIPES,
      assets: {
        project_root: manifest.root_dir,
        scanned_at: "2026-12-23T01:00:00Z",
        buckets: [
          {
            bucket_key: "01_inputs",
            dir_name: "01_Inputs",
            dir_path: `${manifest.root_dir}/01_Inputs`,
            exists_on_disk: true,
            items: [
              {
                asset_id: "ast_scene_1",
                bucket: "01_inputs",
                label: "S1A_IW_SLC_demo.txt",
                abs_path: `${manifest.root_dir}/01_Inputs/S1A_IW_SLC_demo.txt`,
                size_bytes: 512,
                exists_on_disk: true,
                producer_node_id: "l1_scene_pairing",
                run_id: null,
                metadata_hint: null,
              },
            ],
            empty_reason: null,
            truncated: false,
          },
          {
            bucket_key: "02_rslc_pool",
            dir_name: "02_RSLC_Pool",
            dir_path: `${manifest.root_dir}/02_RSLC_Pool`,
            exists_on_disk: true,
            items: [],
            empty_reason: "no_local_rslc",
            truncated: false,
          },
          {
            bucket_key: "03_ifg_stacks",
            dir_name: "03_Ifg_Stacks",
            dir_path: `${manifest.root_dir}/03_Ifg_Stacks`,
            exists_on_disk: true,
            items: [
              {
                asset_id: "ast_stack_1",
                bucket: "03_ifg_stacks",
                label: "Sample Stack (18 pairs)",
                abs_path: `${manifest.root_dir}/03_Ifg_Stacks`,
                size_bytes: 1024000,
                exists_on_disk: true,
                producer_node_id: "l2_stack_prepare",
                run_id: null,
                metadata_hint: "manifest:stack_demo",
              },
            ],
            empty_reason: null,
            truncated: false,
          },
          {
            bucket_key: "04_inversion_runs",
            dir_name: "04_Inversion_Runs",
            dir_path: `${manifest.root_dir}/04_Inversion_Runs`,
            exists_on_disk: true,
            items: manifest.runs.map((run) => ({
              asset_id: `run:${run.run_id}`,
              bucket: "04_inversion_runs",
              label: `${run.run_id} [${run.final_state}]`,
              abs_path: run.mintpy_dir ?? "",
              size_bytes: null,
              exists_on_disk: true,
              producer_node_id: "post_process",
              run_id: run.run_id,
              metadata_hint: run.mode_quality_status ?? null,
            })),
            empty_reason: manifest.runs.length === 0 ? "no_inversion_runs" : null,
            truncated: false,
          },
        ],
        total_entries_scanned: 4,
        truncated: false,
      },
      qc_reports: qcReports,
      effective_params: effectiveParams,
    };
  };

  setInsarProjectTestAdapterForTests({
    listProjects: async (): Promise<InsarProjectIndexEntry[]> =>
      Array.from(projects.values()).map((p) => ({
        project_id: p.project_id,
        name: p.name,
        root_dir: p.root_dir,
        updated_at: p.updated_at,
        exists_on_disk: true,
      })),
    createProject: async (req) => {
      const nextRecipeId: InsarSopRecipeId =
        req.active_recipe_id ?? "sop_03_hyp3_mintpy_sbas";
      const recipe =
        BUILTIN_RECIPES.find((r) => r.recipe_id === nextRecipeId) ?? BUILTIN_RECIPES[2];
      const created: InsarProjectManifest = {
        schema_version: 1,
        project_id: `proj_${projects.size + 1}`,
        name: req.name,
        root_dir: req.root_dir,
        created_at: "2026-12-23T02:00:00Z",
        updated_at: "2026-12-23T02:00:00Z",
        active_recipe_id: nextRecipeId,
        active_l2_engine: req.active_l2_engine ?? recipe.default_l2_engine,
        linked_manifest_id: req.linked_manifest_id ?? null,
        linked_mintpy_workspace_dir: req.linked_mintpy_workspace_dir ?? null,
        aoi_summary: req.aoi_summary ?? null,
        param_overrides: {},
        runs: [],
      };
      projects.set(created.project_id, created);
      return created;
    },
    openProject: async (req) => {
      const hit = req.project_id ? projects.get(req.project_id) : undefined;
      if (!hit) throw new Error("Project not found");
      return hit;
    },
    inspectProject: async (req) => {
      const hit = req.project_id ? projects.get(req.project_id) : undefined;
      if (!hit) throw new Error("Project not found");
      return buildInspection(hit);
    },
    updateRecipe: async (req) => {
      const hit = req.project_id ? projects.get(req.project_id) : undefined;
      if (!hit) throw new Error("Project not found");
      const nextRecipeId = req.active_recipe_id ?? hit.active_recipe_id;
      const recipe =
        BUILTIN_RECIPES.find((r) => r.recipe_id === nextRecipeId) ?? BUILTIN_RECIPES[2];
      const nextEngine: InsarL2EngineKind =
        req.active_l2_engine ??
        (recipe.allowed_l2_engines.some((o) => o.engine === hit.active_l2_engine)
          ? hit.active_l2_engine
          : recipe.default_l2_engine);

      const defaults: Record<string, unknown> = {};
      for (const node of recipe.nodes) {
        Object.assign(defaults, node.default_params);
      }
      const nextOverrides: Record<string, unknown> = {};
      const incoming = req.param_overrides ?? hit.param_overrides;
      for (const [k, v] of Object.entries(incoming)) {
        if (defaults[k] !== v) {
          nextOverrides[k] = v;
        }
      }

      const updated: InsarProjectManifest = {
        ...hit,
        active_recipe_id: nextRecipeId,
        active_l2_engine: nextEngine,
        param_overrides: nextOverrides,
        updated_at: "2026-12-23T02:05:00Z",
      };
      projects.set(updated.project_id, updated);
      return buildInspection(updated);
    },
  });
}

const mintpyReadyReport = async () => ({
  ok: true,
  platform: "darwin",
  prefs: { custom_paths: {} },
  toolchains: [],
  conda_environments: [
    {
      id: "mintpy",
      name: "mintpy",
      source: "conda" as const,
      env_prefix: "opt-conda/mintpy",
      python_path: "opt-conda/mintpy/bin/python",
      is_default: true,
      has_gdal: true,
      has_rasterio: true,
      has_geopandas: true,
      geo_packages: ["mintpy"],
    },
  ],
});

afterEach(() => {
  cleanup();
  setInsarProjectTestAdapterForTests(null);
  setInsarMintpyTestAdapterForTests(null);
  setCurrentLocale("zh-CN");
});

test("Standard Workbench loads project, displays 4-tier assets, and shows honest empty RSLC hint", async () => {
  setCurrentLocale("zh-CN");
  createInMemoryProjectAdapter();
  const originalWidth = window.innerWidth;
  Object.defineProperty(window, "innerWidth", { value: 1440, configurable: true });
  try {
    const view = render(
      React.createElement(InsarProcessingPage, {
        scenes: [],
        initialViewMode: "workbench",
        onOpenAccountSettings: () => {},
        inspectExternalGisOverride: mintpyReadyReport,
      }),
    );

    await waitFor(() => {
      assert.ok(view.getByTestId("insar-structured-pipeline") !== null);
      assert.ok(view.getByTestId("insar-asset-bucket-count-01_inputs").textContent === "1");
      assert.ok(view.getByTestId("insar-asset-bucket-count-02_rslc_pool").textContent === "0");
      assert.ok(view.getByTestId("insar-asset-bucket-count-03_ifg_stacks").textContent === "1");
      assert.ok(view.getByTestId("insar-asset-bucket-count-04_inversion_runs").textContent === "2");
      assert.ok(
        view.getByTestId("insar-asset-empty-02_rslc_pool").textContent?.includes("暂无 RSLC 缓存"),
      );
    });

    // Create a new project through the modal dialog
    fireEvent.click(view.getByTestId("insar-project-create-btn"));
    assert.ok(view.getByTestId("insar-project-create-dialog") !== null);
    fireEvent.change(view.getByTestId("insar-project-name-input"), {
      target: { value: "New Case" },
    });
    fireEvent.change(view.getByTestId("insar-project-root-input"), {
      target: { value: "new-case-dir" },
    });
    fireEvent.click(view.getByTestId("insar-project-create-submit-btn"));

    await waitFor(() => {
      assert.ok(view.queryByTestId("insar-project-create-dialog") === null);
      assert.ok(view.getByTestId("insar-project-select").textContent?.includes("New Case"));
    });
  } finally {
    Object.defineProperty(window, "innerWidth", { value: originalWidth, configurable: true });
  }
});

test("Switching SOP to SOP-01 or L2 engine to rust_local shows honest Planned state and disables execution", async () => {
  setCurrentLocale("zh-CN");
  createInMemoryProjectAdapter();
  const view = render(
    React.createElement(InsarProcessingPage, {
      scenes: [],
      initialViewMode: "workbench",
      onOpenAccountSettings: () => {},
      inspectExternalGisOverride: mintpyReadyReport,
    }),
  );

  await waitFor(() => {
    assert.ok(view.getByTestId("insar-pipeline-node-l2_stack_prepare") !== null);
  });

  // Switch SOP-03 L2 engine to rust_local
  fireEvent.click(view.getByTestId("insar-l2-engine-select"));
  const rustOption = await waitFor(() =>
    view.getByRole("option", { name: /本地 Rust/ }),
  );
  fireEvent.click(rustOption);

  await waitFor(() => {
    assert.equal(
      view.getByTestId("insar-l2-engine-pill").getAttribute("data-planned"),
      "true",
    );
    assert.equal(
      view.getByTestId("insar-pipeline-quick-run-btn").hasAttribute("disabled"),
      true,
    );
    assert.ok(view.getByTestId("insar-planned-engine-banner") !== null);
    // [P1 #5] Only ONE primary switch-to-HyP3 button (inside right viewport, never duplicated in inspector).
    assert.equal(view.queryByTestId("insar-switch-to-hyp3-btn"), null);
    assert.ok(view.getByTestId("insar-viewport-switch-to-hyp3-btn") !== null);
  });

  // One-click switch back to HyP3 Cloud restores executable state
  fireEvent.click(view.getByTestId("insar-viewport-switch-to-hyp3-btn"));
  await waitFor(() => {
    assert.equal(
      view.getByTestId("insar-l2-engine-pill").getAttribute("data-planned"),
      "false",
    );
    assert.equal(
      view.getByTestId("insar-pipeline-quick-run-btn").hasAttribute("disabled"),
      false,
    );
  });

  // Switch recipe to SOP-01 Local DInSAR: 3 executable nodes + 2 dashed planned downstream nodes.
  fireEvent.click(view.getByTestId("insar-sop-select"));
  const sop1Option = await waitFor(() =>
    view.getByRole("option", { name: /本地双景 DInSAR 差分/ }),
  );
  fireEvent.click(sop1Option);
  await waitFor(() => {
    assert.equal(
      view.getByTestId("insar-l2-engine-pill").getAttribute("data-planned"),
      "false",
    );
    assert.equal(
      view.getByTestId("insar-pipeline-node-l2_local_coreg_ifg").getAttribute("data-status"),
      "pending",
    );
    assert.equal(
      view.getByTestId("insar-pipeline-node-l2_local_unwrap").getAttribute("data-status"),
      "pending",
    );
    assert.equal(
      view.getByTestId("insar-pipeline-node-l3_dinsar_geocode_qc").getAttribute("data-status"),
      "pending",
    );
    assert.equal(
      view.getByTestId("insar-pipeline-quick-run-btn").hasAttribute("disabled"),
      true,
    );
  });
});

test("Clicking an asset jumps to its producer node and syncs viewport; parameter edit propagates Stale and resets cleanly", async () => {
  setCurrentLocale("zh-CN");
  createInMemoryProjectAdapter();
  const originalWidth = window.innerWidth;
  Object.defineProperty(window, "innerWidth", { value: 1440, configurable: true });
  try {
    const view = render(
      React.createElement(InsarProcessingPage, {
        scenes: [],
        initialViewMode: "workbench",
        onOpenAccountSettings: () => {},
        inspectExternalGisOverride: mintpyReadyReport,
      }),
    );

    await waitFor(() => {
      assert.ok(view.getByTestId("insar-asset-item-ast_scene_1") !== null);
    });

    // Click scene asset -> jumps to l1_scene_pairing and switches viewport to L1
    fireEvent.click(view.getByTestId("insar-asset-item-ast_scene_1"));
    await waitFor(() => {
      assert.equal(
        view.getByTestId("insar-node-inspector").getAttribute("data-node-id"),
        "l1_scene_pairing",
      );
      assert.ok(view.getByTestId("insar-viewport-l1") !== null);
    });

    // Select modify_network -> edit network_min_coherence -> downstream turns stale while load_data stays cached
    fireEvent.click(view.getByTestId("insar-pipeline-node-modify_network"));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-param-network_min_coherence") !== null);
    });

    fireEvent.change(view.getByTestId("insar-param-network_min_coherence"), {
      target: { value: "0.6" },
    });

    await waitFor(() => {
      assert.ok(view.getByTestId("insar-param-modified-network_min_coherence") !== null);
      assert.equal(
        view.getByTestId("insar-pipeline-node-load_data").getAttribute("data-stale"),
        "false",
      );
      assert.equal(
        view.getByTestId("insar-pipeline-node-modify_network").getAttribute("data-stale"),
        "true",
      );
      assert.equal(
        view.getByTestId("insar-pipeline-node-reference_point").getAttribute("data-stale"),
        "true",
      );
      assert.equal(
        view.getByTestId("insar-pipeline-node-post_process").getAttribute("data-stale"),
        "true",
      );
      assert.ok(view.getByTestId("insar-inspector-tab-params").textContent?.includes("1"));
    });

    // [P1 #2] Parameterless node (post_process) must NOT claim global overrides or show reset button.
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-pipeline-overrides-badge") !== null);
    });
    fireEvent.click(view.getByTestId("insar-pipeline-node-post_process"));
    await waitFor(() => {
      assert.equal(view.getByTestId("insar-inspector-tab-params").textContent?.trim(), "参数");
      assert.equal(view.queryByTestId("insar-reset-sop-defaults-btn"), null);
    });
    // Switch back to modify_network before resetting defaults
    fireEvent.click(view.getByTestId("insar-pipeline-node-modify_network"));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-reset-sop-defaults-btn") !== null);
    });
    // Reset SOP defaults clears override and stale flags
    fireEvent.click(view.getByTestId("insar-reset-sop-defaults-btn"));
    await waitFor(() => {
      assert.equal(
        view.getByTestId("insar-pipeline-node-modify_network").getAttribute("data-stale"),
        "false",
      );
      assert.equal(
        view.queryByTestId("insar-param-modified-network_min_coherence") === null,
        true,
      );
    });
  } finally {
    Object.defineProperty(window, "innerWidth", { value: originalWidth, configurable: true });
  }
});

test("Selecting two historical runs renders InsarRunCompareView with accurate parameter diff and real null dashes", async () => {
  setCurrentLocale("zh-CN");
  createInMemoryProjectAdapter();
  const originalWidth = window.innerWidth;
  Object.defineProperty(window, "innerWidth", { value: 1440, configurable: true });
  try {
    const view = render(
      React.createElement(InsarProcessingPage, {
        scenes: [],
        initialViewMode: "workbench",
        onOpenAccountSettings: () => {},
        inspectExternalGisOverride: mintpyReadyReport,
      }),
    );

    await waitFor(() => {
      assert.ok(view.getByTestId("insar-compare-runs-toggle") !== null);
    });

    fireEvent.click(view.getByTestId("insar-compare-runs-toggle"));
    fireEvent.click(view.getByTestId("insar-compare-run-checkbox-run_alpha"));
    fireEvent.click(view.getByTestId("insar-compare-run-checkbox-run_beta"));

    await waitFor(() => {
      assert.ok(view.getByTestId("insar-run-compare-view") !== null);
      const paramTable = view.getByTestId("insar-run-compare-param-table").textContent ?? "";
      // Only differing key (tropo_method) should appear, NOT identical network_min_coherence
      assert.ok(paramTable.includes("tropo_method"));
      assert.ok(paramTable.includes("pyaps"));
      assert.equal(paramTable.includes("network_min_coherence"), false);

      const metricsTable = view.getByTestId("insar-run-compare-metrics-table").textContent ?? "";
      assert.ok(metricsTable.includes("-42.50 / 11.20"));
      assert.ok(metricsTable.includes("— / —"));
      assert.ok(metricsTable.includes("PASS"));
      assert.ok(metricsTable.includes("RISK"));
      // [P1 #6] Narrow env pill groups status dots with compact count badge
      assert.ok(view.getByTestId("insar-env-readiness-pill") !== null);
    });
  } finally {
    Object.defineProperty(window, "innerWidth", { value: originalWidth, configurable: true });
  }
});

test("View mode switch toggles cleanly between Workbench and Classic 01-05 Steps, including narrow 920px tabs", async () => {
  setCurrentLocale("zh-CN");
  createInMemoryProjectAdapter();
  const originalWidth = window.innerWidth;
  Object.defineProperty(window, "innerWidth", { value: 920, configurable: true });
  try {
    const view = render(
      React.createElement(InsarProcessingPage, {
        scenes: [],
        initialViewMode: "workbench",
        onOpenAccountSettings: () => {},
        inspectExternalGisOverride: mintpyReadyReport,
      }),
    );

    await waitFor(() => {
      assert.ok(view.getByTestId("insar-standard-workbench") !== null);
      assert.ok(view.getByTestId("insar-mobile-tab-inspector") !== null);
      assert.ok(view.getByTestId("insar-mobile-tab-viewport") !== null);
    });

    fireEvent.click(view.getByTestId("insar-mobile-tab-viewport"));
    assert.ok(view.getByTestId("insar-synced-viewport") !== null);

    // Switch to 01-05 classic detail steps
    fireEvent.click(view.getByTestId("insar-mode-classic-btn"));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-workflow-stepper") !== null);
      assert.ok(view.getByTestId("insar-switch-to-workbench-btn") !== null);
    });

    // Switch back to standardized workbench
    fireEvent.click(view.getByTestId("insar-switch-to-workbench-btn"));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-standard-workbench") !== null);
    });
  } finally {
    Object.defineProperty(window, "innerWidth", { value: originalWidth, configurable: true });
  }
});

test("Carbon R1: adopt dialog preserves existing project, openDir uses managed IPC, opera tropo exists, unbound stack is honest, and preview data URL renders", async () => {
  setCurrentLocale("zh-CN");
  let adoptedRoot: string | null = null;
  let openDirCall: { project_id: string; target_path?: string | null } | null = null;
  const baseRecipe = BUILTIN_RECIPES[2];
  const manifest: InsarProjectManifest = {
    schema_version: 1,
    project_id: "proj_r1",
    name: "R1 Audit Case",
    root_dir: "/virtual/proj_r1",
    created_at: "2026-12-23T00:00:00Z",
    updated_at: "2026-12-23T01:00:00Z",
    active_recipe_id: "sop_03_hyp3_mintpy_sbas",
    active_l2_engine: "hyp3_cloud",
    linked_manifest_id: null,
    linked_mintpy_workspace_dir: null,
    aoi_summary: null,
    param_overrides: {},
    runs: [
      {
        run_id: "run_r1_a",
        recipe_id: "sop_03_hyp3_mintpy_sbas",
        l2_engine: "hyp3_cloud",
        created_at: "2026-12-23T00:10:00Z",
        finished_at: "2026-12-23T00:11:00Z",
        final_state: "completed",
        workspace_dir: null,
        mintpy_dir: null,
        snapshot_dir: "/virtual/proj_r1/04_Inversion_Runs/run_r1_a",
        param_overrides_snapshot: {},
        metrics: { pair_count: 10, epoch_count: 5 },
        mode_quality_status: "PASS",
        mode_quality_verdict_id: "vq_a",
        preview_png_path: "/virtual/proj_r1/04_Inversion_Runs/run_r1_a/velocity_preview.png",
        preview_png_data_url: "data:image/png;base64,iVBORw0KGgo=",
      },
      {
        run_id: "run_r1_b",
        recipe_id: "sop_03_hyp3_mintpy_sbas",
        l2_engine: "hyp3_cloud",
        created_at: "2026-12-23T00:20:00Z",
        finished_at: "2026-12-23T00:21:00Z",
        final_state: "completed",
        workspace_dir: null,
        mintpy_dir: null,
        snapshot_dir: "/virtual/proj_r1/04_Inversion_Runs/run_r1_b",
        param_overrides_snapshot: {},
        metrics: { pair_count: 10, epoch_count: 5 },
        mode_quality_status: "RISK",
        mode_quality_verdict_id: "vq_b",
        preview_png_path: "https://untrusted.example/leak.png",
        preview_png_data_url: null,
      },
    ],
  };

  setInsarProjectTestAdapterForTests({
    listProjects: async () => [
      {
        project_id: manifest.project_id,
        name: manifest.name,
        root_dir: manifest.root_dir,
        updated_at: manifest.updated_at,
        exists_on_disk: true,
      },
    ],
    openProject: async (req) => {
      if (req.root_dir) adoptedRoot = req.root_dir;
      return manifest;
    },
    inspectProject: async () => ({
      manifest,
      recipe: baseRecipe,
      available_recipes: BUILTIN_RECIPES,
      assets: {
        project_root: manifest.root_dir,
        scanned_at: "2026-12-23T01:00:00Z",
        buckets: [
          {
            bucket_key: "04_inversion_runs",
            dir_name: "04_Inversion_Runs",
            dir_path: `${manifest.root_dir}/04_Inversion_Runs`,
            exists_on_disk: true,
            items: manifest.runs.map((r) => ({
              asset_id: `run:${r.run_id}`,
              bucket: "04_inversion_runs",
              label: `${r.run_id} [${r.final_state}]`,
              abs_path: r.snapshot_dir ?? "",
              size_bytes: null,
              exists_on_disk: true,
              producer_node_id: "post_process",
              run_id: r.run_id,
              metadata_hint: r.mode_quality_status ?? null,
            })),
            empty_reason: null,
            truncated: false,
          },
        ],
        total_entries_scanned: 2,
        truncated: false,
      },
      qc_reports: [],
      effective_params: { tropo_method: "no", network_min_coherence: 0.45 },
    }),
    openDir: async (req) => {
      openDirCall = req;
      return { opened_dir: req.target_path ?? manifest.root_dir };
    },
  });

  const originalWidth = window.innerWidth;
  Object.defineProperty(window, "innerWidth", { value: 1440, configurable: true });
  try {
    const view = render(
      React.createElement(InsarProcessingPage, {
        scenes: [],
        initialViewMode: "workbench",
        onOpenAccountSettings: () => {},
        inspectExternalGisOverride: mintpyReadyReport,
      }),
    );

    await waitFor(() => {
      assert.ok(view.getByTestId("insar-project-open-dir-btn") !== null);
    });

    // Managed openDir IPC is called with project_id
    fireEvent.click(view.getByTestId("insar-project-open-dir-btn"));
    await waitFor(() => {
      assert.deepEqual(openDirCall, {
        project_id: "proj_r1",
        target_path: "/virtual/proj_r1",
      });
    });

    // Unbound stack shows honest prompt (no implicit fallback to availableStacks[0])
    fireEvent.click(view.getByTestId("insar-pipeline-node-l2_stack_prepare"));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-viewport-unbound-stack-hint") !== null);
    });

    // tropo_method selector includes 'opera' option
    fireEvent.click(view.getByTestId("insar-pipeline-node-correct_troposphere"));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-param-tropo_method") !== null);
    });
    fireEvent.click(view.getByTestId("insar-param-tropo_method"));
    await waitFor(() => {
      assert.ok(view.getByRole("option", { name: /opera/i }) !== null);
    });
    fireEvent.click(view.getByRole("option", { name: /opera/i }));

    // Compare runs renders data:image/png;base64 preview safely and blocks non-data URLs
    fireEvent.click(view.getByTestId("insar-compare-runs-toggle"));
    fireEvent.click(view.getByTestId("insar-compare-run-checkbox-run_r1_a"));
    fireEvent.click(view.getByTestId("insar-compare-run-checkbox-run_r1_b"));
    await waitFor(() => {
      const img = view.getByTestId("insar-run-compare-img-run_r1_a") as HTMLImageElement;
      assert.ok(img.getAttribute("src")?.startsWith("data:image/png;base64,"));
      assert.equal(view.queryByTestId("insar-run-compare-img-run_r1_b"), null);
    });

    // Adopt existing project mode calls openProject({ root_dir })
    fireEvent.click(view.getByTestId("insar-project-create-btn"));
    fireEvent.click(view.getByTestId("insar-project-mode-adopt-tab"));
    fireEvent.change(view.getByTestId("insar-project-root-input"), {
      target: { value: "/virtual/existing_proj" },
    });
    fireEvent.click(view.getByTestId("insar-project-create-submit-btn"));
    await waitFor(() => {
      assert.equal(adoptedRoot, "/virtual/existing_proj");
      assert.ok(view.queryByTestId("insar-project-create-dialog") === null);
    });
  } finally {
    Object.defineProperty(window, "innerWidth", { value: originalWidth, configurable: true });
  }
});

test("Carbon R1: quick Run/Cancel execute real MintPy IPC with all 7 SOP params and record real run metrics", async () => {
  setCurrentLocale("zh-CN");
  let capturedRunReq: InsarPipelineRunRequest | null = null;
  let capturedCancelWs: string | null = null;
  let capturedRecordedRun: InsarProjectRecordRunRequest | null = null;
  let resolveRunPromise: ((value: {
    run_id: string;
    state: "completed";
    workspace_dir: string;
    mintpy_dir: string;
    current_step: null;
    started_at: string;
    updated_at: string;
    finished_at: string;
    steps: never[];
    logs_tail: never[];
    error: null;
    mode_quality: {
      schema_version: number;
      verdict_id: string;
      status: "RISK";
      mode: string;
      reason_codes: string[];
      summary_zh: string;
      summary_en: string;
      metrics: Record<string, unknown>;
    };
  }) => void) | null = null;

  const baseRecipe = BUILTIN_RECIPES[2];
  const manifest: InsarProjectManifest = {
    schema_version: 1,
    project_id: "proj_ipc",
    name: "IPC Run Case",
    root_dir: "/virtual/proj_ipc",
    created_at: "2026-12-23T00:00:00Z",
    updated_at: "2026-12-23T01:00:00Z",
    active_recipe_id: "sop_03_hyp3_mintpy_sbas",
    active_l2_engine: "hyp3_cloud",
    linked_manifest_id: null,
    linked_mintpy_workspace_dir: "/virtual/ws_ipc",
    aoi_summary: null,
    param_overrides: {
      network_coherence_based: false,
      network_min_coherence: 0.38,
      network_keep_min_span_tree: false,
      reference_lalo: "35.12,139.65",
      unwrap_error_method: "bridging_phase_closure",
      tropo_method: "opera",
      inversion_weight_func: "fim",
    },
    runs: [],
  };

  setInsarProjectTestAdapterForTests({
    listProjects: async () => [
      {
        project_id: manifest.project_id,
        name: manifest.name,
        root_dir: manifest.root_dir,
        updated_at: manifest.updated_at,
        exists_on_disk: true,
      },
    ],
    openProject: async () => manifest,
    inspectProject: async () => ({
      manifest,
      recipe: baseRecipe,
      available_recipes: BUILTIN_RECIPES,
      assets: {
        project_root: manifest.root_dir,
        scanned_at: "2026-12-23T01:00:00Z",
        buckets: [],
        total_entries_scanned: 0,
        truncated: false,
      },
      qc_reports: [],
      effective_params: { ...manifest.param_overrides },
    }),
    recordRun: async (req) => {
      capturedRecordedRun = req;
      manifest.runs = [req.run];
      return manifest;
    },
  });

  setInsarMintpyTestAdapterForTests({
    getRunStatus: async () => ({
      run_id: "",
      state: "idle",
      workspace_dir: "/virtual/ws_ipc",
      mintpy_dir: "/virtual/ws_ipc/mintpy",
      current_step: null,
      started_at: null,
      updated_at: null,
      finished_at: null,
      steps: [],
      logs_tail: [],
      error: null,
    }),
    runPipeline: async (req) => {
      capturedRunReq = req;
      return new Promise((resolve) => {
        resolveRunPromise = resolve;
      });
    },
    cancelRun: async (ws) => {
      capturedCancelWs = ws;
      return true;
    },
    applyCorrections: async () => ({
      mode_quality: {
        schema_version: 1,
        verdict_id: "vq_ipc_1",
        status: "RISK",
        mode: "sbas",
        reason_codes: [],
        summary_zh: "ok",
        summary_en: "ok",
        metrics: {},
      },
    }),
    queryResult: async () => ({
      status: "ok",
      shape: [0, 0],
      stats: {
        min_mm_yr: -31.5,
        max_mm_yr: 12.4,
        mean_mm_yr: -1.8,
        p98_abs_mm_yr: 24.0,
        valid_sampled_pixels: 8420,
      },
      preview_png_path: "/virtual/ws_ipc/mintpy/derived/velocity_preview.png",
      map_overlay_png_path: "/virtual/ws_ipc/mintpy/derived/velocity_overlay.png",
      map_overlay_bounds_latlon: [34.9, 139.4, 35.4, 139.9],
      provenance: {
        timeseries_base_sha256: "abc123def456",
      },
      mode_quality: {
        schema_version: 1,
        verdict_id: "vq_ipc_1",
        status: "RISK",
        mode: "sbas",
        reason_codes: [],
        summary_zh: "ok",
        summary_en: "ok",
        metrics: {},
      },
    }),
  });

  const originalWidth = window.innerWidth;
  Object.defineProperty(window, "innerWidth", { value: 1440, configurable: true });
  try {
    const view = render(
      React.createElement(InsarProcessingPage, {
        scenes: [],
        initialViewMode: "workbench",
        onOpenAccountSettings: () => {},
        inspectExternalGisOverride: mintpyReadyReport,
      }),
    );

    await waitFor(() => {
      assert.ok(view.getByTestId("insar-pipeline-quick-run-btn") !== null);
      assert.equal(
        (view.getByTestId("insar-pipeline-quick-run-btn") as HTMLButtonElement).disabled,
        false,
      );
    });

    fireEvent.click(view.getByTestId("insar-pipeline-quick-run-btn"));

    await waitFor(() => {
      assert.ok(capturedRunReq !== null);
      assert.ok(view.getByTestId("insar-pipeline-quick-cancel-btn") !== null);
    });

    assert.equal(capturedRunReq!.workspace_dir, "/virtual/ws_ipc");
    assert.equal(capturedRunReq!.params?.network_coherence_based, false);
    assert.equal(capturedRunReq!.params?.network_min_coherence, 0.38);
    assert.equal(capturedRunReq!.params?.network_keep_min_span_tree, false);
    assert.equal(capturedRunReq!.params?.reference_lalo, "35.12,139.65");
    assert.equal(capturedRunReq!.params?.unwrap_error_method, "bridging+phase_closure");
    assert.equal(capturedRunReq!.params?.tropo_method, "opera");
    assert.equal(capturedRunReq!.params?.inversion_weight_func, "fim");

    // Cancel IPC invokes real cancelRun on bound workspace
    fireEvent.click(view.getByTestId("insar-pipeline-quick-cancel-btn"));
    await waitFor(() => {
      assert.equal(capturedCancelWs, "/virtual/ws_ipc");
    });

    // Resolve run and verify persistent run recording populates real metrics
    resolveRunPromise!({
      run_id: "run_ipc_2026",
      state: "completed",
      workspace_dir: "/virtual/ws_ipc",
      mintpy_dir: "/virtual/ws_ipc/mintpy",
      current_step: null,
      started_at: "2026-12-23T01:00:00Z",
      updated_at: "2026-12-23T01:01:00Z",
      finished_at: "2026-12-23T01:01:00Z",
      steps: [],
      logs_tail: [],
      error: null,
      mode_quality: {
        schema_version: 1,
        verdict_id: "vq_ipc_1",
        status: "RISK",
        mode: "sbas",
        reason_codes: [],
        summary_zh: "ok",
        summary_en: "ok",
        metrics: {},
      },
    });

    await waitFor(() => {
      assert.ok(capturedRecordedRun !== null);
    });
    assert.equal(capturedRecordedRun!.project_id, "proj_ipc");
    assert.equal(capturedRecordedRun!.run.run_id, "run_ipc_2026");
    assert.equal(capturedRecordedRun!.run.mintpy_dir, "/virtual/ws_ipc/mintpy");
    assert.equal(capturedRecordedRun!.run.metrics.min_mm_yr, -31.5);
    assert.equal(capturedRecordedRun!.run.metrics.max_mm_yr, 12.4);
    assert.equal(capturedRecordedRun!.run.metrics.mean_mm_yr, -1.8);
    assert.equal(capturedRecordedRun!.run.metrics.p98_abs_mm_yr, 24.0);
    assert.equal(capturedRecordedRun!.run.metrics.valid_sampled_pixels, 8420);
    assert.equal(capturedRecordedRun!.run.mode_quality_status, "RISK");
    assert.equal(capturedRecordedRun!.run.mode_quality_verdict_id, "vq_ipc_1");
    assert.equal(capturedRecordedRun!.run.timeseries_base_sha256, "abc123def456");
    assert.deepEqual(capturedRecordedRun!.run.map_overlay_bounds_latlon, [34.9, 139.4, 35.4, 139.9]);
  } finally {
    Object.defineProperty(window, "innerWidth", { value: originalWidth, configurable: true });
  }
});

test("Carbon R2: completed non-default overrides stay non-stale when backend says fresh, and switching to blank project clears results/logs", async () => {
  setCurrentLocale("zh-CN");
  const baseRecipe = BUILTIN_RECIPES[2];
  const projA: InsarProjectManifest = {
    schema_version: 1,
    project_id: "proj_a_pop",
    name: "Populated Project A",
    root_dir: "/virtual/proj_a_pop",
    created_at: "2026-12-23T00:00:00Z",
    updated_at: "2026-12-23T02:00:00Z",
    active_recipe_id: "sop_03_hyp3_mintpy_sbas",
    active_l2_engine: "hyp3_cloud",
    linked_manifest_id: null,
    linked_mintpy_workspace_dir: "/virtual/ws_a",
    aoi_summary: null,
    param_overrides: {
      network_min_coherence: 0.6,
      tropo_method: "pyaps",
    },
    runs: [],
  };
  const projB: InsarProjectManifest = {
    schema_version: 1,
    project_id: "proj_b_blank",
    name: "Blank Project B",
    root_dir: "/virtual/proj_b_blank",
    created_at: "2026-12-23T00:00:00Z",
    updated_at: "2026-12-23T01:00:00Z",
    active_recipe_id: "sop_03_hyp3_mintpy_sbas",
    active_l2_engine: "hyp3_cloud",
    linked_manifest_id: null,
    linked_mintpy_workspace_dir: null,
    aoi_summary: null,
    param_overrides: {},
    runs: [],
  };
  const map = new Map<string, InsarProjectManifest>([
    [projA.project_id, projA],
    [projB.project_id, projB],
  ]);

  setInsarProjectTestAdapterForTests({
    listProjects: async () =>
      Array.from(map.values()).map((p) => ({
        project_id: p.project_id,
        name: p.name,
        root_dir: p.root_dir,
        updated_at: p.updated_at,
        exists_on_disk: true,
      })),
    openProject: async (req) => {
      const hit = req.project_id ? map.get(req.project_id) : undefined;
      if (!hit) throw new Error("Project not found");
      return hit;
    },
    inspectProject: async (req) => {
      const hit = req.project_id ? map.get(req.project_id) : undefined;
      if (!hit) throw new Error("Project not found");
      return {
        manifest: hit,
        recipe: baseRecipe,
        available_recipes: BUILTIN_RECIPES,
        assets: {
          project_root: hit.root_dir,
          scanned_at: "2026-12-23T02:00:00Z",
          buckets: [],
          total_entries_scanned: 0,
          truncated: false,
        },
        // Real backend reports stale_due_to_override: false for a completed run even with overrides.
        qc_reports: baseRecipe.nodes.map((node) => ({
          node_id: node.node_id,
          layer: node.layer,
          status: "pass",
          stale_due_to_override: false,
          metrics: {},
          warnings: [],
          blocking_error: null,
          evidence_paths: [],
          duration_ms: 1200,
          fingerprint: "cafebabe12345678",
        })),
        effective_params: {
          network_min_coherence: hit.param_overrides.network_min_coherence ?? 0.45,
          tropo_method: hit.param_overrides.tropo_method ?? "no",
        },
      };
    },
  });

  setInsarMintpyTestAdapterForTests({
    getRunStatus: async (ws) => {
      if (ws === "/virtual/ws_a") {
        return {
          run_id: "run_a_done",
          state: "completed",
          workspace_dir: "/virtual/ws_a",
          mintpy_dir: "/virtual/ws_a/mintpy",
          current_step: null,
          started_at: "2026-12-23T00:10:00Z",
          updated_at: "2026-12-23T00:11:00Z",
          finished_at: "2026-12-23T00:11:00Z",
          steps: [],
          logs_tail: ["PROJ_A_SENTINEL_LOG_LINE"],
          error: null,
          mode_quality: {
            contract_version: 2,
            schema_version: 2,
            verdict_id: "vq_proj_a",
            status: "PASS",
            base_mode: "no",
            corrected_mode: "pyaps",
            mode: "pyaps",
            comparison_scope: "no_vs_corrected_mintpy_products",
            reasons: [],
            metrics: {
              stable_rms: {
                pixel_count: 100,
                no_median_mm: 3.0,
                corrected_median_mm: 2.8,
                no_p95_mm: 5.5,
                corrected_p95_mm: 5.0,
                median_ratio: 0.93,
                p95_ratio: 0.91,
              },
              dem_correlation: {
                no: 0.3,
                corrected: 0.04,
                signed_delta: -0.26,
                magnitude_delta: -0.26,
                absolute_change: 0.26,
              },
              valid_pixels: {
                no: 800,
                corrected: 799,
                retention_ratio: 0.999,
              },
              high_signal_retention: {
                verification_status: "VERIFIED",
                method: "provided_fault_or_high_signal_mask",
                paired_pixel_count: 800,
                pixel_count: 30,
                retention_ratio: 1.0,
                field_correlation: 0.95,
              },
            },
            thresholds: {},
            inputs: {},
          },
        };
      }
      throw new Error("no run_status.json");
    },
    queryResult: async () => ({
      status: "ok",
      shape: [40, 50],
      dates: ["20260101", "20260113"],
      stats: { min_mm_yr: -10, max_mm_yr: 10 },
    }),
  });

  const originalWidth = window.innerWidth;
  Object.defineProperty(window, "innerWidth", { value: 1440, configurable: true });
  try {
    const view = render(
      React.createElement(InsarProcessingPage, {
        scenes: [],
        initialViewMode: "workbench",
        onOpenAccountSettings: () => {},
        inspectExternalGisOverride: mintpyReadyReport,
      }),
    );

    // Project A loads with non-default overrides but backend says stale_due_to_override=false.
    await waitFor(() => {
      assert.equal(
        view.getByTestId("insar-pipeline-node-modify_network").getAttribute("data-stale"),
        "false",
      );
      assert.equal(
        view.getByTestId("insar-pipeline-node-correct_troposphere").getAttribute("data-stale"),
        "false",
      );
    });

    // Verify Project A hydrated its real log line.
    fireEvent.click(view.getByTestId("insar-pipeline-node-post_process"));
    fireEvent.click(view.getByTestId("insar-log-drawer-toggle-btn"));
    await waitFor(() => {
      assert.ok(view.container.textContent?.includes("PROJ_A_SENTINEL_LOG_LINE"));
    });

    // Switch to Blank Project B (linked_mintpy_workspace_dir === null) and verify logs/results clear.
    fireEvent.click(view.getByTestId("insar-project-select"));
    fireEvent.click(view.getByRole("option", { name: /Blank Project B/ }));
    await waitFor(() => {
      assert.equal(
        view.container.textContent?.includes("PROJ_A_SENTINEL_LOG_LINE"),
        false,
      );
    });
  } finally {
    Object.defineProperty(window, "innerWidth", { value: originalWidth, configurable: true });
  }
});

test("Desktop audit fixes: fallback SOP list on zero projects, QC dedup + velocity preview, planned L2 isolation, live resize collapse, and linked workspace summary", async () => {
  setCurrentLocale("zh-CN");
  const originalWidth = window.innerWidth;
  Object.defineProperty(window, "innerWidth", { value: 1440, configurable: true });

  // 1) [P1 #3] Zero projects still shows all 4 SOP options in Create Project modal.
  setInsarProjectTestAdapterForTests({
    listProjects: async () => [],
  });
  try {
    const emptyView = render(
      React.createElement(InsarProcessingPage, {
        scenes: [],
        initialViewMode: "workbench",
        onOpenAccountSettings: () => {},
        inspectExternalGisOverride: mintpyReadyReport,
      }),
    );
    await waitFor(() => {
      assert.ok(emptyView.getByTestId("insar-project-create-btn") !== null);
    });
    fireEvent.click(emptyView.getByTestId("insar-project-create-btn"));
    await waitFor(() => {
      assert.ok(emptyView.getByTestId("insar-project-initial-sop-select") !== null);
    });
    fireEvent.click(emptyView.getByTestId("insar-project-initial-sop-select"));
    await waitFor(() => {
      assert.ok(emptyView.getByRole("option", { name: /本地双景 DInSAR 差分/ }) !== null);
      assert.ok(emptyView.getByRole("option", { name: /本地多景 SBAS 时序/ }) !== null);
      assert.ok(emptyView.getByRole("option", { name: /云端 HyP3 \+ 本地 MintPy 时序/ }) !== null);
      assert.ok(emptyView.getByRole("option", { name: /外部干涉栈 \/ 时序导入/ }) !== null);
    });
    emptyView.unmount();
  } finally {
    cleanup();
  }

  // 2) [P1 #4, P1 #5, P2 #7, P2 #8] Populated workspace without linked_manifest_id.
  const longVerdictId = "a".repeat(64);
  let activeRecipeId: InsarSopRecipeId = "sop_03_hyp3_mintpy_sbas";
  let activeEngine: InsarL2EngineKind = "hyp3_cloud";
  const baseProj: InsarProjectManifest = {
    schema_version: 1,
    project_id: "proj_desktop_audit",
    name: "Mexico City Audit",
    root_dir: "/virtual/mex_audit",
    created_at: "2026-12-23T00:00:00Z",
    updated_at: "2026-12-23T02:00:00Z",
    active_recipe_id: activeRecipeId,
    active_l2_engine: activeEngine,
    linked_manifest_id: null,
    linked_mintpy_workspace_dir: "/virtual/ws_mex",
    aoi_summary: null,
    param_overrides: {},
    runs: [],
  };

  const makeInsp = (): InsarProjectInspection => {
    const recipe = BUILTIN_RECIPES.find((r) => r.recipe_id === activeRecipeId) ?? BUILTIN_RECIPES[2];
    const manifest: InsarProjectManifest = {
      ...baseProj,
      active_recipe_id: activeRecipeId,
      active_l2_engine: activeEngine,
    };
    const isLocalExec =
      activeRecipeId === "sop_01_local_dinsar" || activeRecipeId === "sop_02_local_sbas";
    const isPlanned =
      !isLocalExec &&
      (activeEngine === "rust_local" || recipe.engine_support_state === "planned_l2");
    return {
      manifest,
      recipe,
      available_recipes: BUILTIN_RECIPES,
      assets: {
        project_root: manifest.root_dir,
        scanned_at: "2026-12-23T02:00:00Z",
        buckets: [],
        total_entries_scanned: 0,
        truncated: false,
      },
      qc_reports: recipe.nodes.map((node) => ({
        node_id: node.node_id,
        layer: node.layer,
        status: isPlanned ? "planned" : isLocalExec ? "pending" : "pass",
        stale_due_to_override: false,
        metrics: node.node_id === "post_process" ? { verdict_id: longVerdictId } : {},
        warnings: [],
        blocking_error: null,
        evidence_paths: [],
        duration_ms: 900,
        fingerprint: "1234567890abcdef",
      })),
      effective_params: {},
    };
  };

  setInsarProjectTestAdapterForTests({
    listProjects: async () => [
      {
        project_id: baseProj.project_id,
        name: baseProj.name,
        root_dir: baseProj.root_dir,
        updated_at: baseProj.updated_at,
        exists_on_disk: true,
      },
    ],
    openProject: async () => ({ ...baseProj, active_recipe_id: activeRecipeId, active_l2_engine: activeEngine }),
    inspectProject: async () => makeInsp(),
    updateRecipe: async (req) => {
      if (req.active_recipe_id) {
        activeRecipeId = req.active_recipe_id;
        const r = BUILTIN_RECIPES.find((x) => x.recipe_id === activeRecipeId) ?? BUILTIN_RECIPES[2];
        activeEngine = req.active_l2_engine ?? r.default_l2_engine;
      } else if (req.active_l2_engine) {
        activeEngine = req.active_l2_engine;
      }
      return makeInsp();
    },
  });

  setInsarMintpyTestAdapterForTests({
    getRunStatus: async () => ({
      run_id: "run_mex_1",
      state: "completed",
      workspace_dir: "/virtual/ws_mex",
      mintpy_dir: "/virtual/ws_mex/mintpy",
      current_step: null,
      started_at: "2026-12-23T00:10:00Z",
      updated_at: "2026-12-23T00:11:00Z",
      finished_at: "2026-12-23T00:11:00Z",
      steps: [],
      logs_tail: [],
      error: null,
    }),
    queryResult: async () => ({
      status: "ok",
      shape: [80, 90],
      dates: ["20260101", "20260113"],
      preview_png_data_url: "data:image/png;base64,iVBORw0KGgo=",
      stats: {
        min_mm_yr: -85.2,
        max_mm_yr: 12.1,
        mean_mm_yr: -6.4,
        p98_abs_mm_yr: 62.3,
        valid_sampled_pixels: 5120,
      },
      mode_quality: {
        contract_version: 2,
        schema_version: 2,
        verdict_id: longVerdictId,
        status: "PASS",
        base_mode: "no",
        corrected_mode: "pyaps",
        mode: "pyaps",
        comparison_scope: "no_vs_corrected_mintpy_products",
        reasons: [],
        metrics: {
          stable_rms: {
            pixel_count: 100,
            no_median_mm: 3.0,
            corrected_median_mm: 2.8,
            no_p95_mm: 5.5,
            corrected_p95_mm: 5.0,
            median_ratio: 0.93,
            p95_ratio: 0.91,
          },
          dem_correlation: {
            no: 0.3,
            corrected: 0.04,
            signed_delta: -0.26,
            magnitude_delta: -0.26,
            absolute_change: 0.26,
          },
          valid_pixels: { no: 800, corrected: 799, retention_ratio: 0.999 },
          high_signal_retention: {
            verification_status: "VERIFIED",
            method: "provided_fault_or_high_signal_mask",
            paired_pixel_count: 800,
            pixel_count: 30,
            retention_ratio: 1.0,
            field_correlation: 0.95,
          },
        },
        thresholds: {},
        inputs: {},
      },
    }),
  });

  try {
    const view = render(
      React.createElement(InsarProcessingPage, {
        scenes: [],
        initialViewMode: "workbench",
        onOpenAccountSettings: () => {},
        inspectExternalGisOverride: mintpyReadyReport,
      }),
    );

    // [P1 #7] Linked workspace summary visible on L2 stack prepare with honest title (NOT "5 图层完备度").
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-pipeline-node-l2_stack_prepare") !== null);
    });
    fireEvent.click(view.getByTestId("insar-pipeline-node-l2_stack_prepare"));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-viewport-linked-workspace-summary") !== null);
      assert.ok(view.getByTestId("insar-viewport-stack").textContent?.includes("已关联 MintPy 工作区预览"));
      assert.ok(!view.getByTestId("insar-viewport-stack").textContent?.includes("5 图层完备度"));
      assert.ok(view.getByTestId("insar-viewport-ws-colorbar") !== null);
    });

    // [P1 #4] Post-process QC tab renders 1-line verdict badge (only ONE InsarModeQualityCard in DOM!),
    // localized metric keys, middle-truncated verdict_id + copy button, NO duplicate AI buttons inside inspector,
    // and real velocity preview + colorbar + thousands-separated pixel count.
    fireEvent.click(view.getByTestId("insar-pipeline-node-post_process"));
    fireEvent.click(view.getByTestId("insar-inspector-tab-qc"));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-inspector-qc-verdict-badge") !== null);
      assert.equal(view.getAllByTestId("insar-mode-quality-card").length, 1);
      assert.ok(view.getByTestId("insar-viewport-velocity-preview-img") !== null);
      assert.ok(view.getByTestId("insar-viewport-velocity-colorbar") !== null);
      assert.ok(view.getByTestId("insar-viewport-velocity-preview").textContent?.includes("5,120"));
      assert.ok(view.getByTestId("insar-copy-verdict-id-btn") !== null);
      assert.equal(
        view.getByTestId("insar-inspector-qc-panel").querySelectorAll('[data-testid="insar-assistant-trigger"]').length,
        0,
      );
      const dd = view.getByTestId("insar-inspector-qc-panel").querySelector("dd");
      assert.equal(dd?.getAttribute("title"), longVerdictId);
      assert.ok(dd?.className.includes("truncate"));
      assert.ok(dd?.textContent?.includes("…"));
    });

    // [P1 #5] Switching to SOP-02 (executable local SBAS) shows the epoch editor & clean idle SBAS log state.
    fireEvent.click(view.getByTestId("insar-sop-select"));
    fireEvent.click(await waitFor(() => view.getByRole("option", { name: /本地多景 SBAS 时序/ })));
    fireEvent.click(await waitFor(() => view.getByTestId("insar-pipeline-node-l1_rslc_pool")));
    fireEvent.click(view.getByTestId("insar-inspector-tab-params"));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-sbas-epoch-form") !== null);
      assert.ok(view.getByTestId("insar-log-drawer").textContent?.includes("0 行"));
      assert.ok(view.getByTestId("insar-log-drawer").textContent?.includes("本地 SBAS 栈尚未运行"));
      const paramsPanel = view.getByTestId("insar-inspector-params-panel").textContent ?? "";
      assert.equal(paramsPanel.includes("engine_support_state"), false);
    });

    // [P2 #7] Live resize below 1024px collapses Asset Explorer automatically.
    assert.ok(view.queryByTestId("insar-asset-explorer") !== null);
    Object.defineProperty(window, "innerWidth", { value: 920, configurable: true });
    fireEvent(window, new Event("resize"));
    await waitFor(() => {
      assert.equal(view.queryByTestId("insar-asset-explorer"), null);
    });
  } finally {
    Object.defineProperty(window, "innerWidth", { value: originalWidth, configurable: true });
  }
});

test("SOP-01 local burst D-InSAR runs with exact params, renders CSP-safe previews, and rejects non-PNG URLs", async () => {
  setCurrentLocale("zh-CN");
  const SAFE_PHASE_PNG =
    "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
  const SAFE_COH_PNG =
    "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

  const sop1Recipe = BUILTIN_RECIPES.find((r) => r.recipe_id === "sop_01_local_dinsar")!;
  let manifest: InsarProjectManifest = {
    schema_version: 1,
    project_id: "proj_burst_01",
    name: "Plateau Burst",
    root_dir: "/tmp/plateau-burst",
    created_at: "2026-12-23T00:00:00Z",
    updated_at: "2026-12-23T00:00:00Z",
    active_recipe_id: "sop_01_local_dinsar",
    active_l2_engine: "rust_local",
    local_burst_inputs: null,
    param_overrides: {},
    runs: [],
  };
  let hasRun = false;
  let capturedPreflightReq: Record<string, unknown> | null = null;
  let capturedRunReq: Record<string, unknown> | null = null;
  let injectUnsafeUrl = false;

  const makeInspection = (): InsarProjectInspection => ({
    manifest,
    recipe: sop1Recipe,
    available_recipes: BUILTIN_RECIPES,
    assets: {
      project_root: manifest.root_dir,
      scanned_at: "2026-12-23T00:00:00Z",
      buckets: [
        {
          bucket_key: "02_rslc_pool",
          label_key: "panels.insarProject.bucketRslcPool",
          items: [
            {
              asset_id: "ast_rslc_m",
              bucket: "02_rslc_pool",
              label: "20261019_IW1_305203_VV/rslc.tif",
              abs_path: `${manifest.root_dir}/02_RSLC_Pool/20261019_IW1_305203_VV/rslc.tif`,
              kind: "raster",
              exists_on_disk: true,
            },
          ],
          truncated: false,
        },
        {
          bucket_key: "03_ifg_stacks",
          label_key: "panels.insarProject.bucketIfgStacks",
          items: [
            {
              asset_id: "ast_ifg_phase",
              bucket: "03_ifg_stacks",
              label: "20261019_20261031_IW1_305203_VV/wrapped_phase.tif",
              abs_path: `${manifest.root_dir}/03_Ifg_Stacks/20261019_20261031_IW1_305203_VV/wrapped_phase.tif`,
              kind: "raster",
              exists_on_disk: true,
            },
            {
              asset_id: "ast_ifg_coh",
              bucket: "03_ifg_stacks",
              label: "20261019_20261031_IW1_305203_VV/coherence.tif",
              abs_path: `${manifest.root_dir}/03_Ifg_Stacks/20261019_20261031_IW1_305203_VV/coherence.tif`,
              kind: "raster",
              exists_on_disk: true,
            },
            {
              asset_id: "ast_ifg_qc",
              bucket: "03_ifg_stacks",
              label: "20261019_20261031_IW1_305203_VV/burst_ifg_qc.json",
              abs_path: `${manifest.root_dir}/03_Ifg_Stacks/20261019_20261031_IW1_305203_VV/burst_ifg_qc.json`,
              kind: "manifest",
              exists_on_disk: true,
            },
          ],
          truncated: false,
        },
      ],
      total_entries_scanned: 4,
      truncated: false,
    },
    qc_reports: sop1Recipe.nodes.map((n): StageQcReport => {
      if (!hasRun) {
        return {
          node_id: n.node_id,
          layer: n.layer,
          status: "pending",
          stale_due_to_override: false,
          metrics: {},
          warnings: [],
          evidence_paths: [],
        };
      }
      return {
        node_id: n.node_id,
        layer: n.layer,
        status:
          n.node_id === "l1_rslc_select" ||
          n.node_id === "l2_local_unwrap" ||
          n.node_id === "l3_dinsar_geocode_qc"
            ? "pass"
            : "warn",
        stale_due_to_override: false,
        metrics:
          n.node_id === "l2_local_coreg_ifg"
            ? {
                mean_coherence: 0.5301,
                median_coherence: 0.5514,
                p90_coherence: 0.7838,
                valid_pixel_ratio: 0.9182,
                perp_baseline_m: -31.47,
                parallel_baseline_m: -1.72,
                temporal_baseline_days: 12.0,
                dem_source: "external_geotiff",
                dem_coverage_ratio: 0.0672,
                coreg_lut_max_residual_px: 3.7e-7,
                mean_range_offset_px: 0.7394,
                mean_azimuth_offset_px: 0.0688,
                multilook: [10, 2],
                output_shape: [746, 2131],
                radar_wavelength_m: 0.05546576,
                reference_latlon: [33.5876, 91.5967],
                los_p98_abs_mm: 29.95,
                geocoded_wgs84_bbox: [91.126, 33.473, 92.091, 33.784],
                wrapped_phase_preview_data_url: injectUnsafeUrl
                  ? "https://evil.example/phase.png"
                  : SAFE_PHASE_PNG,
                filtered_phase_preview_data_url: injectUnsafeUrl
                  ? "https://evil.example/filt.png"
                  : SAFE_PHASE_PNG,
                unwrapped_phase_preview_data_url: injectUnsafeUrl
                  ? "https://evil.example/unw.png"
                  : SAFE_COH_PNG,
                los_displacement_preview_data_url: injectUnsafeUrl
                  ? "https://evil.example/los.png"
                  : SAFE_COH_PNG,
                map_overlay_los_3857_data_url: injectUnsafeUrl
                  ? "https://evil.example/los3857.png"
                  : SAFE_COH_PNG,
                coherence_preview_data_url: injectUnsafeUrl
                  ? "file:///tmp/evil.png"
                  : SAFE_COH_PNG,
              }
            : n.node_id === "l2_local_unwrap"
              ? {
                  unwrap_method: "mcf",
                  unwrapped_valid_ratio: 0.885,
                  residue_count: 19637,
                  re_wrapped_rmse_rad: 5.06e-17,
                  los_min_mm: -1853.76,
                  los_p98_abs_mm: 29.95,
                }
              : n.node_id === "l3_dinsar_geocode_qc"
                ? {
                    geocode_crs_epsg: 4326,
                    geocode_shape: [1119, 3474],
                    geocode_valid_pixel_ratio: 0.981,
                  }
                : {},
        warnings: n.node_id === "l2_local_coreg_ifg" ? ["PARTIAL_DEM_COVERAGE"] : [],
        evidence_paths: [],
      };
    }),
    effective_params: {
      multilook_range: 10,
      multilook_azimuth: 2,
      write_rslc: true,
      ...manifest.param_overrides,
    },
  });

  setInsarProjectTestAdapterForTests({
    listProjects: async () => [
      {
        project_id: manifest.project_id,
        name: manifest.name,
        root_dir: manifest.root_dir,
        updated_at: manifest.updated_at,
        exists_on_disk: true,
      },
    ],
    openProject: async () => manifest,
    inspectProject: async () => makeInspection(),
    updateRecipe: async (req) => {
      if (req.local_burst_inputs !== undefined) {
        manifest = { ...manifest, local_burst_inputs: req.local_burst_inputs };
      }
      if (req.param_overrides !== undefined) {
        manifest = { ...manifest, param_overrides: req.param_overrides };
      }
      return makeInspection();
    },
    preflightLocalBurstIfg: async (req) => {
      capturedPreflightReq = req as unknown as Record<string, unknown>;
      return {
        plan: {
          master_burst_id: "M",
          secondary_burst_id: "S",
          platform: "S1D",
          subswath: "IW1",
          polarization: "VV",
          pass_direction: "Ascending",
          master_lines: 1492,
          master_samples: 21310,
          secondary_lines: 1492,
          secondary_samples: 21310,
          output_height: 746,
          output_width: 2131,
          temporal_baseline_days: 12.0,
          master_orbit_source: "xml_annotation",
          secondary_orbit_source: "xml_annotation",
          dem_source: "external_geotiff",
          dem_coverage_estimate: 0.0672,
          warnings: [],
        },
        output_dir_preview: `${manifest.root_dir}/03_Ifg_Stacks/pair`,
        rslc_dir_preview: `${manifest.root_dir}/02_RSLC_Pool/rslc`,
      };
    },
    runLocalBurstIfg: async (req) => {
      capturedRunReq = req as unknown as Record<string, unknown>;
      hasRun = true;
      return {
        output_dir: `${manifest.root_dir}/03_Ifg_Stacks/pair`,
        rslc_dir: `${manifest.root_dir}/02_RSLC_Pool/rslc`,
        qc_report: {
          schema_version: 1,
          master_burst_id: "M",
          secondary_burst_id: "S",
          platform: "S1D",
          subswath: "IW1",
          polarization: "VV",
          pass_direction: "Ascending",
          master_date: "20261019",
          secondary_date: "20261031",
          radar_wavelength_m: 0.05546576,
          multilook: [10, 2],
          coherence_window: [10, 2],
          output_shape: [746, 2131],
          footprint_wgs84_bbox: [91.1, 33.4, 92.1, 33.8],
          temporal_baseline_days: 12.0,
          perp_baseline_m: -31.47,
          parallel_baseline_m: -1.72,
          master_orbit_source: "xml_annotation",
          secondary_orbit_source: "xml_annotation",
          dem_source: "external_geotiff",
          dem_coverage_ratio: 0.0672,
          mean_range_offset_px: 0.74,
          mean_azimuth_offset_px: 0.07,
          coreg_lut_max_residual_px: 3.7e-7,
          warnings: ["PARTIAL_DEM_COVERAGE"],
          valid_pixel_ratio: 0.9182,
          mean_coherence: 0.5301,
          median_coherence: 0.5514,
          p90_coherence: 0.7838,
          total_elapsed_ms: 7777,
        },
        wrapped_phase_preview_data_url: SAFE_PHASE_PNG,
        coherence_preview_data_url: SAFE_COH_PNG,
      };
    },
  });

  let pushedLayer: unknown = null;
  const view = render(
    React.createElement(InsarProcessingPage, {
      scenes: [],
      initialViewMode: "workbench",
      onPushToMap: (layer) => {
        pushedLayer = layer;
      },
    }),
  );

  await waitFor(() => {
    const enginePill = view.getByTestId("insar-l2-engine-pill");
    assert.equal(enginePill.getAttribute("data-planned"), "false");
    assert.equal(enginePill.textContent?.trim(), "本地 Rust L2");
    assert.equal(enginePill.textContent?.includes("规划中"), false);
    // [P2 #7] SOP-01 topbar shows green Rust 本地就绪 pill instead of MintPy/Earthdata dots.
    assert.ok(view.getByTestId("insar-env-rust-ready-pill").textContent?.includes("Rust 本地就绪"));
    assert.equal(view.queryByTestId("insar-env-readiness-pill"), null);
    assert.equal(
      view.getByTestId("insar-pipeline-node-l1_rslc_select").getAttribute("data-status"),
      "pending",
    );
    assert.equal(
      view.getByTestId("insar-pipeline-node-l1_dem_orbit").getAttribute("data-status"),
      "pending",
    );
    assert.equal(
      view.getByTestId("insar-pipeline-node-l2_local_coreg_ifg").getAttribute("data-status"),
      "pending",
    );
    assert.equal(
      view.getByTestId("insar-pipeline-node-l2_local_unwrap").getAttribute("data-status"),
      "pending",
    );
    assert.equal(
      view.getByTestId("insar-pipeline-node-l3_dinsar_geocode_qc").getAttribute("data-status"),
      "pending",
    );
  });

  // Bind burst files on l1_rslc_select and save.
  fireEvent.change(view.getByTestId("insar-burst-input-master_tiff"), {
    target: { value: "/mock/master/3.tiff" },
  });
  fireEvent.change(view.getByTestId("insar-burst-input-master_xml"), {
    target: { value: "/mock/master/3.xml" },
  });
  fireEvent.change(view.getByTestId("insar-burst-input-secondary_tiff"), {
    target: { value: "/mock/secondary/3.tiff" },
  });
  fireEvent.change(view.getByTestId("insar-burst-input-secondary_xml"), {
    target: { value: "/mock/secondary/3.xml" },
  });
  fireEvent.click(view.getByTestId("insar-burst-save-inputs-btn"));
  // [m-1] Preflight forwards all 7 Slice-2A parameters.
  fireEvent.click(view.getByTestId("insar-burst-preflight-btn"));
  await waitFor(() => {
    assert.ok(capturedPreflightReq !== null);
    assert.equal(capturedPreflightReq?.goldstein_enabled, true);
    assert.equal(capturedPreflightReq?.goldstein_alpha_mode, "adaptive");
    assert.equal(capturedPreflightReq?.goldstein_alpha, 0.5);
    assert.equal(capturedPreflightReq?.unwrap_method, "mcf");
    assert.equal(capturedPreflightReq?.unwrap_coherence_threshold, 0.25);
    assert.equal(capturedPreflightReq?.unwrap_min_component_pixels, 64);
    assert.equal(capturedPreflightReq?.geocode_enabled, true);
    assert.ok(typeof capturedPreflightReq?.geocode_resolution_deg === "number");
  });

  // Switch to l2_local_coreg_ifg and run.
  await waitFor(() => {
    assert.equal(view.getByTestId("insar-pipeline-quick-run-btn").hasAttribute("disabled"), false);
  });
  fireEvent.click(view.getByTestId("insar-pipeline-node-l2_local_coreg_ifg"));
  const runBtn = await waitFor(() => view.getByTestId("insar-burst-run-btn"));
  // [P1 #2] Inspector run button is Secondary so topbar Run Pipeline stays sole Primary CTA.
  assert.ok(runBtn.className.includes("eo-settings-btn-secondary"));
  assert.equal(runBtn.className.includes("eo-settings-btn-primary"), false);
  // [P2 #7] write_rslc checkbox label has concise CInt16 tooltip.
  const writeRslcLabel = view.getByTestId("insar-param-write_rslc").closest("label");
  assert.ok(writeRslcLabel?.getAttribute("title")?.includes("CInt16"));
  fireEvent.click(runBtn);

  await waitFor(() => {
    assert.ok(capturedRunReq !== null);
    assert.equal(capturedRunReq?.multilook_range, 10);
    assert.equal(capturedRunReq?.multilook_azimuth, 2);
    assert.equal(capturedRunReq?.write_rslc, true);
    assert.equal(capturedRunReq?.master_tiff, "/mock/master/3.tiff");
    assert.equal(view.getByTestId("insar-burst-metric-mean-coh").textContent, "0.530");
    assert.equal(
      view.getByTestId("insar-burst-preview-img").getAttribute("src"),
      SAFE_PHASE_PNG,
    );
    // [P1 #2] Native React colorbar for wrapped phase.
    const cb = view.getByTestId("insar-burst-colorbar");
    assert.equal(cb.getAttribute("data-mode"), "phase");
    assert.ok(cb.textContent?.includes("2.77 cm LOS"));
    assert.ok(cb.textContent?.includes("-π"));
    assert.ok(cb.textContent?.includes("+π"));
    // [P1 #3] Viewport warning includes actual DEM coverage percentage.
    assert.ok(view.getByTestId("insar-burst-warnings").textContent?.includes("6.7%"));
    // [P1 #1] Preview img tightens cleanly when InsarLogDrawer is expanded.
    assert.ok(view.getByTestId("insar-burst-preview-img").className.includes("max-h-[290px]"));
  });

  fireEvent.click(view.getByTestId("insar-log-drawer-toggle-btn"));
  await waitFor(() => {
    assert.equal(view.getByTestId("insar-log-drawer").getAttribute("data-expanded"), "true");
    assert.ok(view.getByTestId("insar-burst-preview-img").className.includes("max-h-[210px]"));
  });
  fireEvent.click(view.getByTestId("insar-log-drawer-toggle-btn"));

  // Segmented toggle switches through all 5 layers including LOS Disp. (mm) with Crameri roma polarity.
  fireEvent.click(view.getByTestId("insar-burst-preview-filt-btn"));
  await waitFor(() => {
    assert.equal(view.getByTestId("insar-burst-colorbar").getAttribute("data-mode"), "filtered");
  });
  fireEvent.click(view.getByTestId("insar-burst-preview-unw-btn"));
  await waitFor(() => {
    assert.equal(view.getByTestId("insar-burst-colorbar").getAttribute("data-mode"), "unwrapped");
  });
  fireEvent.click(view.getByTestId("insar-burst-preview-los-btn"));
  await waitFor(() => {
    const cb = view.getByTestId("insar-burst-colorbar");
    assert.equal(cb.getAttribute("data-mode"), "los_mm");
    assert.ok(cb.textContent?.includes("红 = 远离视线 / 沉降"));
    assert.ok(cb.textContent?.includes("蓝 = 靠近视线 / 抬升"));
  });
  // [Slice-2A] On L3 Geocode node with safe map overlay, exactly ONE Push-to-Map CTA renders (viewport top-right only).
  fireEvent.click(view.getByTestId("insar-pipeline-node-l3_dinsar_geocode_qc"));
  await waitFor(() => {
    assert.equal(view.queryByTestId("insar-inspector-push-to-map-btn"), null);
    assert.equal(
      view.container.querySelectorAll("[data-testid='insar-push-to-map-btn']").length,
      1,
    );
  });
  fireEvent.click(view.getByTestId("insar-push-to-map-btn"));
  await waitFor(() => {
    assert.ok(pushedLayer !== null);
    const l = pushedLayer as { overlayCrs: string; unit: string; boundsWgs84: { west: number } };
    assert.equal(l.overlayCrs, "EPSG:3857");
    assert.equal(l.unit, "mm");
    assert.equal(l.boundsWgs84.west, 91.126);
  });
  fireEvent.click(view.getByTestId("insar-burst-preview-coh-btn"));
  await waitFor(() => {
    assert.equal(
      view.getByTestId("insar-burst-preview-img").getAttribute("src"),
      SAFE_COH_PNG,
    );
    const cb = view.getByTestId("insar-burst-colorbar");
    assert.equal(cb.getAttribute("data-mode"), "coherence");
    assert.ok(cb.textContent?.includes("复相干性 [0, 1]"));
  });

  // Verify non-data:image/png;base64 URLs are strictly rejected.
  fireEvent.click(view.getByTestId("insar-pipeline-node-l2_local_coreg_ifg"));
  injectUnsafeUrl = true;
  fireEvent.click(view.getByTestId("insar-burst-run-btn"));
  await waitFor(() => {
    assert.equal(view.queryByTestId("insar-burst-preview-img"), null);
  });

  // [Fix 1 + P1 #3 + P2 #4] QC tab excludes *_data_url, uses compact warning pill with %,
  // orders all 15 burst metrics by physical group, and clarifies multilook axis order.
  fireEvent.click(view.getByTestId("insar-inspector-tab-qc"));
  await waitFor(() => {
    const qcPanelEl = view.getByTestId("insar-inspector-qc-panel");
    const qcPanel = qcPanelEl.textContent ?? "";
    assert.equal(qcPanel.includes("_data_url"), false);
    assert.equal(qcPanel.includes("PARTIAL_DEM_COVERAGE"), false);
    assert.ok(view.getByTestId("insar-inspector-qc-warnings").textContent?.includes("部分 DEM 覆盖 · 6.7%"));
    assert.equal(view.queryByTestId("insar-qc-metric-wrapped_phase_preview_data_url"), null);
    assert.equal(view.queryByTestId("insar-qc-metric-coherence_preview_data_url"), null);
    assert.ok(view.getByTestId("insar-qc-metric-mean_coherence").textContent?.includes("平均相干性"));
    assert.ok(view.getByTestId("insar-qc-metric-valid_pixel_ratio").textContent?.includes("91.8%"));
    assert.ok(view.getByTestId("insar-qc-metric-perp_baseline_m").textContent?.includes("-31.5 m"));
    assert.ok(view.getByTestId("insar-qc-metric-parallel_baseline_m").textContent?.includes("-1.7 m"));
    assert.ok(view.getByTestId("insar-qc-metric-temporal_baseline_days").textContent?.includes("12.0 d"));
    assert.ok(view.getByTestId("insar-qc-metric-dem_source").textContent?.includes("外部 GeoTIFF DEM"));
    assert.ok(view.getByTestId("insar-qc-metric-dem_coverage_ratio").textContent?.includes("6.7%"));
    assert.ok(view.getByTestId("insar-qc-metric-coreg_lut_max_residual_px").textContent?.includes("3.7e-7 px"));
    assert.ok(view.getByTestId("insar-qc-metric-mean_range_offset_px").textContent?.includes("0.739 px"));
    assert.ok(view.getByTestId("insar-qc-metric-mean_azimuth_offset_px").textContent?.includes("0.069 px"));
    assert.ok(view.getByTestId("insar-qc-metric-multilook").textContent?.includes("10 × 2（距离 × 方位）"));
    assert.ok(view.getByTestId("insar-qc-metric-output_shape").textContent?.includes("746 × 2,131"));
    assert.ok(view.getByTestId("insar-qc-metric-radar_wavelength_m").textContent?.includes("5.55 cm"));

    const orderedIds = Array.from(qcPanelEl.querySelectorAll("[data-testid^='insar-qc-metric-']")).map(
      (el) => el.getAttribute("data-testid")?.replace("insar-qc-metric-", ""),
    );
    assert.deepEqual(orderedIds, [
      "mean_coherence",
      "median_coherence",
      "p90_coherence",
      "valid_pixel_ratio",
      "coreg_lut_max_residual_px",
      "mean_azimuth_offset_px",
      "mean_range_offset_px",
      "perp_baseline_m",
      "parallel_baseline_m",
      "temporal_baseline_days",
      "radar_wavelength_m",
      "multilook",
      "output_shape",
      "dem_source",
      "dem_coverage_ratio",
      "reference_latlon",
      "los_p98_abs_mm",
      "geocoded_wgs84_bbox",
    ]);
  });

  // [Fix 4 + P2 #5] Nested 02_rslc_pool / 03_ifg_stacks items show distinct basenames + compact pair subtitle + relative title.
  const phaseItem = view.getByTestId("insar-asset-item-ast_ifg_phase");
  const cohItem = view.getByTestId("insar-asset-item-ast_ifg_coh");
  const qcItem = view.getByTestId("insar-asset-item-ast_ifg_qc");
  const rslcItem = view.getByTestId("insar-asset-item-ast_rslc_m");
  assert.equal(phaseItem.getAttribute("title"), "20261019_20261031_IW1_305203_VV/wrapped_phase.tif");
  assert.ok(phaseItem.textContent?.includes("wrapped_phase.tif"));
  assert.ok(phaseItem.textContent?.includes("20261019→20261031 · IW1"));
  assert.ok(cohItem.textContent?.includes("coherence.tif"));
  assert.ok(qcItem.textContent?.includes("burst_ifg_qc.json"));
  assert.ok(rslcItem.textContent?.includes("rslc.tif"));

  // [Slice-2A] SOP-01 l2_local_unwrap & l3_dinsar_geocode_qc are now Executable (5/5)!
  fireEvent.click(view.getByTestId("insar-pipeline-node-l2_local_unwrap"));
  await waitFor(() => {
    assert.equal(view.queryByTestId("insar-viewport-planned-l2"), null);
    assert.ok(view.getByTestId("insar-qc-metric-unwrap_method").textContent?.includes("MCF"));
    assert.ok(view.getByTestId("insar-qc-metric-unwrapped_valid_ratio").textContent?.includes("88.5%"));
    assert.ok(view.getByTestId("insar-qc-metric-re_wrapped_rmse_rad") !== null);
    assert.ok(view.getByTestId("insar-qc-metric-los_min_mm").textContent?.includes("-1,853.76 mm"));
  });
  // Switch unwrap_method via SpSelect in Params tab -> persists override cleanly.
  fireEvent.click(view.getByTestId("insar-inspector-tab-params"));
  const unwSel = await waitFor(() => view.getByTestId("insar-param-unwrap_method"));
  fireEvent.click(unwSel);
  const qgffOpt = await waitFor(() => view.getByRole("option", { name: /QGFF/i }));
  fireEvent.click(qgffOpt);
  await waitFor(() => {
    assert.equal(manifest.param_overrides.unwrap_method, "quality_guided");
  });
  fireEvent.click(view.getByTestId("insar-pipeline-node-l3_dinsar_geocode_qc"));
  fireEvent.click(view.getByTestId("insar-inspector-tab-qc"));
  await waitFor(() => {
    assert.equal(view.queryByTestId("insar-viewport-planned-l2"), null);
    assert.ok(view.getByTestId("insar-qc-metric-geocode_shape").textContent?.includes("1,119 × 3,474"));
    assert.ok(view.getByTestId("insar-qc-metric-geocode_valid_pixel_ratio").textContent?.includes("98.1%"));
    assert.equal(view.queryByTestId("insar-inspector-push-to-map-btn"), null);
  });
});

test("SOP-01 isolates progress/run state per project, prevents completion hijack, disables MintPy cancel, and clears blank-to-blank drafts", async () => {
  setCurrentLocale("zh-CN");
  const sop1Recipe = BUILTIN_RECIPES.find((r) => r.recipe_id === "sop_01_local_dinsar")!;

  let manifests: Record<string, InsarProjectManifest> = {
    proj_a: {
      schema_version: 1,
      project_id: "proj_a",
      name: "Project A",
      root_dir: "/tmp/proj-a",
      created_at: "2026-12-23T00:00:00Z",
      updated_at: "2026-12-23T00:00:00Z",
      active_recipe_id: "sop_01_local_dinsar",
      active_l2_engine: "rust_local",
      local_burst_inputs: null,
      param_overrides: {},
      runs: [],
    },
    proj_b: {
      schema_version: 1,
      project_id: "proj_b",
      name: "Project B",
      root_dir: "/tmp/proj-b",
      created_at: "2026-12-23T00:00:00Z",
      updated_at: "2026-12-23T00:00:00Z",
      active_recipe_id: "sop_01_local_dinsar",
      active_l2_engine: "rust_local",
      local_burst_inputs: null,
      param_overrides: {},
      runs: [],
    },
  };

  const makeInsp = (pid: string): InsarProjectInspection => ({
    manifest: manifests[pid],
    recipe: sop1Recipe,
    available_recipes: BUILTIN_RECIPES,
    assets: {
      project_root: manifests[pid].root_dir,
      scanned_at: "2026-12-23T00:00:00Z",
      buckets: [],
      total_entries_scanned: 0,
      truncated: false,
    },
    qc_reports: sop1Recipe.nodes.map((n): StageQcReport => ({
      node_id: n.node_id,
      layer: n.layer,
      status: "pending",
      stale_due_to_override: false,
      metrics: {},
      warnings: [],
      evidence_paths: [],
    })),
    effective_params: { multilook_range: 10, multilook_azimuth: 2, write_rslc: true },
  });

  let emitProgress:
    | ((evt: {
        project_id: string;
        stage: string;
        message: string;
        progress_pct: number;
        elapsed_ms: number;
      }) => void)
    | null = null;
  let resolveRunA: (() => void) | null = null;
  const runAPromise = new Promise<void>((res) => {
    resolveRunA = res;
  });
  let mintpyCancelCalls = 0;

  setInsarProjectTestAdapterForTests({
    listProjects: async () =>
      Object.values(manifests).map((m) => ({
        project_id: m.project_id,
        name: m.name,
        root_dir: m.root_dir,
        updated_at: m.updated_at,
        exists_on_disk: true,
      })),
    openProject: async (req) => manifests[req.project_id ?? "proj_a"],
    inspectProject: async (req) => makeInsp(req.project_id ?? "proj_a"),
    updateRecipe: async (req) => {
      const pid = req.project_id ?? "proj_a";
      if (req.local_burst_inputs !== undefined) {
        manifests = {
          ...manifests,
          [pid]: { ...manifests[pid], local_burst_inputs: req.local_burst_inputs },
        };
      }
      return makeInsp(pid);
    },
    subscribeLocalBurstProgress: async (handler) => {
      emitProgress = handler;
      return () => {
        emitProgress = null;
      };
    },
    runLocalBurstIfg: async (req) => {
      await runAPromise;
      return {
        output_dir: `${manifests[req.project_id ?? "proj_a"].root_dir}/03_Ifg_Stacks/pair`,
        rslc_dir: null,
        qc_report: {
          schema_version: 1,
          master_burst_id: "M",
          secondary_burst_id: "S",
          platform: "S1D",
          subswath: "IW1",
          polarization: "VV",
          pass_direction: "Ascending",
          master_date: "20261019",
          secondary_date: "20261031",
          radar_wavelength_m: 0.05546576,
          multilook: [10, 2],
          coherence_window: [10, 2],
          output_shape: [746, 2131],
          footprint_wgs84_bbox: [91.1, 33.4, 92.1, 33.8],
          temporal_baseline_days: 12.0,
          perp_baseline_m: -31.5,
          parallel_baseline_m: -1.7,
          master_orbit_source: "xml_annotation",
          secondary_orbit_source: "xml_annotation",
          dem_source: "xml_geogrid_fallback",
          dem_coverage_ratio: 0,
          mean_range_offset_px: 0.7,
          mean_azimuth_offset_px: 0.1,
          coreg_lut_max_residual_px: 1e-6,
          warnings: ["NO_EXTERNAL_DEM_TOPO_PHASE_UNREMOVED"],
          valid_pixel_ratio: 0.9,
          mean_coherence: 0.52,
          median_coherence: 0.54,
          p90_coherence: 0.76,
          total_elapsed_ms: 4200,
        },
        wrapped_phase_preview_data_url: null,
        coherence_preview_data_url: null,
      };
    },
  });

  const view = render(
    React.createElement(InsarProcessingPage, {
      scenes: [],
      initialViewMode: "workbench",
      onRequestCancelPipeline: () => {
        mintpyCancelCalls += 1;
      },
    }),
  );

  // [m-1] Enter unsaved draft in blank Project A, switch to blank Project B -> draft must clear.
  await waitFor(() => {
    assert.ok(view.getByTestId("insar-burst-input-master_tiff") !== null);
  });
  fireEvent.change(view.getByTestId("insar-burst-input-master_tiff"), {
    target: { value: "/draft/only-in-a.tiff" },
  });
  fireEvent.click(view.getByTestId("insar-project-select"));
  fireEvent.click(await waitFor(() => view.getByRole("option", { name: "Project B" })));
  await waitFor(() => {
    assert.ok(view.getByTestId("insar-project-select").textContent?.includes("Project B"));
    assert.equal(
      (view.getByTestId("insar-burst-input-master_tiff") as HTMLInputElement).value,
      "",
    );
  });

  // Switch back to Project A, bind valid files, start in-flight local burst run.
  fireEvent.click(view.getByTestId("insar-project-select"));
  fireEvent.click(await waitFor(() => view.getByRole("option", { name: "Project A" })));
  await waitFor(() => {
    assert.ok(view.getByTestId("insar-project-select").textContent?.includes("Project A"));
    assert.ok(view.getByTestId("insar-burst-input-master_tiff") !== null);
  });
  fireEvent.change(view.getByTestId("insar-burst-input-master_tiff"), {
    target: { value: "/a/m.tiff" },
  });
  fireEvent.change(view.getByTestId("insar-burst-input-master_xml"), {
    target: { value: "/a/m.xml" },
  });
  fireEvent.change(view.getByTestId("insar-burst-input-secondary_tiff"), {
    target: { value: "/a/s.tiff" },
  });
  fireEvent.change(view.getByTestId("insar-burst-input-secondary_xml"), {
    target: { value: "/a/s.xml" },
  });
  fireEvent.click(view.getByTestId("insar-pipeline-node-l2_local_coreg_ifg"));
  fireEvent.click(await waitFor(() => view.getByTestId("insar-burst-run-btn")));

  // [M-3] While SOP-01 local run is in-flight, topbar shows disabled Running spinner (NO Cancel Run).
  await waitFor(() => {
    assert.ok(view.getByTestId("insar-pipeline-running-status") !== null);
    assert.equal(view.queryByTestId("insar-pipeline-quick-cancel-btn"), null);
  });

  // [M-1] Emit progress for Project A, switch to Project B, emit another event for Project A.
  emitProgress?.({
    project_id: "proj_a",
    stage: "coreg",
    message: "Coregistering A",
    progress_pct: 50,
    elapsed_ms: 1200,
  });
  fireEvent.click(view.getByTestId("insar-project-select"));
  fireEvent.click(await waitFor(() => view.getByRole("option", { name: "Project B" })));
  emitProgress?.({
    project_id: "proj_a",
    stage: "ifg",
    message: "Still running A",
    progress_pct: 80,
    elapsed_ms: 2400,
  });

  await waitFor(() => {
    assert.equal(view.getByTestId("insar-project-select").textContent?.includes("Project B"), true);
    const drawerB = view.getByTestId("insar-log-drawer").textContent ?? "";
    assert.equal(drawerB.includes("Coregistering A"), false);
    assert.equal(drawerB.includes("Still running A"), false);
    assert.equal(view.queryByTestId("insar-pipeline-running-status"), null);
  });

  // Resolve Project A run -> must NOT hijack active view back to Project A.
  resolveRunA?.();
  await new Promise((r) => setTimeout(r, 40));
  assert.equal(view.getByTestId("insar-project-select").textContent?.includes("Project B"), true);
  assert.equal(mintpyCancelCalls, 0);

  // Switch back to Project A -> verify Project A retained its own logs & completion line.
  fireEvent.click(view.getByTestId("insar-project-select"));
  fireEvent.click(await waitFor(() => view.getByRole("option", { name: "Project A" })));
  fireEvent.click(view.getByTestId("insar-log-drawer-toggle-btn"));
  await waitFor(() => {
    const drawerA = view.getByTestId("insar-log-drawer").textContent ?? "";
    assert.ok(drawerA.includes("Coregistering A"));
    assert.ok(drawerA.includes("Still running A"));
    assert.ok(drawerA.includes("mean_coh=0.520"));
  });
});

test("SOP-01 multi-burst rejects half-filled extra pair and persists esd_enabled immediately", async () => {
  setCurrentLocale("zh-CN");
  const sop1Recipe = BUILTIN_RECIPES.find((r) => r.recipe_id === "sop_01_local_dinsar")!;
  let manifest: InsarProjectManifest = {
    schema_version: 1,
    project_id: "proj_mb_test",
    name: "Multi-Burst Test",
    root_dir: "/tmp/proj-mb",
    created_at: "2026-12-23T00:00:00Z",
    updated_at: "2026-12-23T00:00:00Z",
    active_recipe_id: "sop_01_local_dinsar",
    active_l2_engine: "rust_local",
    local_burst_inputs: {
      master_tiff: "/m1.tiff",
      master_xml: "/m1.xml",
      secondary_tiff: "/s1.tiff",
      secondary_xml: "/s1.xml",
      extra_burst_pairs: [],
      esd_enabled: true,
    },
    param_overrides: {},
    runs: [],
  };
  let lastSavedEsd: boolean | undefined;
  const makeInsp = (): InsarProjectInspection => ({
    manifest,
    recipe: sop1Recipe,
    available_recipes: BUILTIN_RECIPES,
    assets: {
      project_root: manifest.root_dir,
      scanned_at: "2026-12-23T00:00:00Z",
      buckets: [],
      total_entries_scanned: 0,
      truncated: false,
    },
    qc_reports: sop1Recipe.nodes.map((n): StageQcReport => ({
      node_id: n.node_id,
      layer: n.layer,
      status: "pending",
      stale_due_to_override: false,
      metrics: {},
      warnings: [],
      evidence_paths: [],
    })),
    effective_params: { multilook_range: 10, multilook_azimuth: 2, write_rslc: true },
  });

  setInsarProjectTestAdapterForTests({
    listProjects: async () => [
      {
        project_id: manifest.project_id,
        name: manifest.name,
        root_dir: manifest.root_dir,
        updated_at: manifest.updated_at,
        exists_on_disk: true,
      },
    ],
    openProject: async () => manifest,
    inspectProject: async () => makeInsp(),
    updateRecipe: async (req) => {
      if (req.local_burst_inputs !== undefined) {
        manifest = { ...manifest, local_burst_inputs: req.local_burst_inputs };
        lastSavedEsd = req.local_burst_inputs?.esd_enabled;
      }
      return makeInsp();
    },
  });

  const view = render(
    React.createElement(InsarProcessingPage, { scenes: [], initialViewMode: "workbench" }),
  );
  await waitFor(() => {
    assert.ok(view.getByTestId("insar-burst-add-extra-btn") !== null);
  });

  // Add extra burst pair and fill only 1 field -> error banner shown, Save/Preflight disabled.
  fireEvent.click(view.getByTestId("insar-burst-add-extra-btn"));
  fireEvent.change(view.getByTestId("insar-burst-extra-0-master_tiff"), {
    target: { value: "/m2.tiff" },
  });
  await waitFor(() => {
    assert.ok(view.getByTestId("insar-burst-extra-validation-error") !== null);
    assert.equal(view.getByTestId("insar-burst-save-inputs-btn").hasAttribute("disabled"), true);
    assert.equal(view.getByTestId("insar-burst-preflight-btn").hasAttribute("disabled"), true);
  });

  // Fill remaining 3 fields -> error clears, buttons enabled.
  fireEvent.change(view.getByTestId("insar-burst-extra-0-master_xml"), {
    target: { value: "/m2.xml" },
  });
  fireEvent.change(view.getByTestId("insar-burst-extra-0-secondary_tiff"), {
    target: { value: "/s2.tiff" },
  });
  fireEvent.change(view.getByTestId("insar-burst-extra-0-secondary_xml"), {
    target: { value: "/s2.xml" },
  });
  await waitFor(() => {
    assert.equal(view.queryByTestId("insar-burst-extra-validation-error"), null);
    assert.equal(view.getByTestId("insar-burst-save-inputs-btn").hasAttribute("disabled"), false);
  });

  // Switch to l2_local_coreg_ifg and verify action order, write_rslc disabled state, and ESD persistence.
  fireEvent.click(view.getByTestId("insar-pipeline-node-l2_local_coreg_ifg"));
  const runBtn = await waitFor(() => view.getByTestId("insar-burst-run-btn"));
  const esdToggle = await waitFor(() => view.getByTestId("insar-burst-esd-toggle"));
  assert.ok(
    Boolean(runBtn.compareDocumentPosition(esdToggle) & Node.DOCUMENT_POSITION_FOLLOWING),
    "Run button should appear above ESD toggle",
  );
  const writeRslcCheckbox = view.getByTestId("insar-param-write_rslc") as HTMLInputElement;
  assert.equal(writeRslcCheckbox.disabled, true);
  assert.equal(writeRslcCheckbox.checked, false);
  assert.ok(view.getByTestId("insar-param-write-rslc-single-only-hint") !== null);
  fireEvent.click(esdToggle);
  await waitFor(() => {
    assert.equal(lastSavedEsd, false);
  });
});

test("SOP-02 local SBAS workbench renders executable nodes, epoch editor, baseline preflight chart, and stale propagation", async () => {
  const sop02 = BUILTIN_RECIPES.find((r) => r.recipe_id === "sop_02_local_sbas")!;
  let manifest: InsarProjectManifest = {
    schema_version: 1,
    project_id: "proj_sbas_1",
    name: "Xiongba SBAS Test",
    root_dir: "/tmp/proj_sbas_1",
    created_at: "2026-12-24T00:00:00Z",
    updated_at: "2026-12-24T00:00:00Z",
    active_recipe_id: "sop_02_local_sbas",
    active_l2_engine: "rust_local",
    linked_manifest_id: null,
    linked_mintpy_workspace_dir: null,
    local_sbas_inputs: {
      epochs: [
        { date: "20201011", tiff_path: "/e1.tiff", xml_path: "/e1.xml", eof_path: null },
        { date: "20201104", tiff_path: "/e2.tiff", xml_path: "/e2.xml", eof_path: null },
      ],
      dem_path: "/dem.tif",
    },
    param_overrides: {},
    runs: [],
  };
  const makeInspection = (): InsarProjectInspection => ({
    manifest,
    recipe: sop02,
    available_recipes: BUILTIN_RECIPES,
    assets: {
      project_root: manifest.root_dir,
      scanned_at: "2026-12-24T00:00:00Z",
      buckets: [],
      total_entries_scanned: 0,
      truncated: false,
    },
    qc_reports: sop02.nodes.map((n) => ({
      node_id: n.node_id,
      layer: n.layer,
      status: n.node_id === "l1_rslc_pool" ? "pass" : "pending",
      stale_due_to_override: false,
      metrics: {},
      warnings: [],
      evidence_paths: [],
    })),
    effective_params: {
      max_temporal_baseline_days: 60,
      max_perp_baseline_m: 200,
      k_nearest: 3,
      unwrap_method: "mcf",
      coherence_threshold: 0.25,
      multilook_range: 10,
      multilook_azimuth: 2,
      ...manifest.param_overrides,
    },
  });

  setInsarProjectTestAdapterForTests({
    listProjects: async () => [
      {
        project_id: manifest.project_id,
        name: manifest.name,
        root_dir: manifest.root_dir,
        updated_at: manifest.updated_at,
        exists_on_disk: true,
      },
    ],
    openProject: async () => manifest,
    inspectProject: async () => makeInspection(),
    updateRecipe: async (req) => {
      manifest = {
        ...manifest,
        local_sbas_inputs:
          req.local_sbas_inputs !== undefined ? req.local_sbas_inputs : manifest.local_sbas_inputs,
        param_overrides: req.param_overrides ?? manifest.param_overrides,
      };
      return makeInspection();
    },
    preflightLocalSbasStack: async () => ({
      output_dir_preview: "/tmp/proj_sbas_1/03_Ifg_Stacks/local_sbas_stack",
      plan: {
        epochs: [
          {
            index: 0,
            date: "20201011",
            platform: "S1A",
            subswath: "IW3",
            polarization: "VV",
            pass_direction: "Descending",
            burst_id: "b1",
            absolute_orbit: 100,
            orbit_source: "esa_pod_eof",
            lines: 1000,
            samples: 2000,
            dt_to_ref_days: -24,
            bperp_to_ref_m: -3.5,
          },
          {
            index: 1,
            date: "20201104",
            platform: "S1A",
            subswath: "IW3",
            polarization: "VV",
            pass_direction: "Descending",
            burst_id: "b2",
            absolute_orbit: 200,
            orbit_source: "esa_pod_eof",
            lines: 1000,
            samples: 2000,
            dt_to_ref_days: 0,
            bperp_to_ref_m: 0,
          },
        ],
        pairs: [
          {
            pair_index: 0,
            reference_index: 0,
            secondary_index: 1,
            reference_date: "20201011",
            secondary_date: "20201104",
            temporal_baseline_days: 24,
            perp_baseline_m: 3.5,
            pair_slug: "20201011_20201104",
            hyp3_stem: "S1AA_20201011T232122_20201104T232122_VVP024_INT40_G_ueF_1234",
            is_mst_edge: false,
          },
        ],
        reference_epoch_index: 1,
        connected_components: 1,
        target_grid: {
          west_deg: 98.27,
          north_deg: 31.26,
          width: 100,
          height: 100,
          resolution_deg: 0.0002777777777777778,
        },
        dem_source: "dem.tif",
        warnings: [],
      },
    }),
  });

  const view = render(
    React.createElement(InsarProcessingPage, { scenes: [], initialViewMode: "workbench" }),
  );
  await waitFor(() => {
    assert.ok(view.getByTestId("insar-sbas-epoch-form"));
    assert.ok(view.getByTestId("insar-pipeline-node-l2_local_ifg_stack"));
  });

  // Trigger preflight network preview -> switches viewport to l1_baseline_plan chart.
  await waitFor(() => {
    const pfBtn = view.getByTestId("insar-sbas-preflight-btn") as HTMLButtonElement;
    assert.equal(pfBtn.disabled, false);
  });
  fireEvent.click(view.getByTestId("insar-sbas-preflight-btn"));
  await waitFor(() => {
    const errEl = view.queryByTestId("insar-sbas-preflight-error");
    assert.equal(errEl, null, `unexpected preflight error: ${errEl?.textContent}`);
    assert.ok(view.queryByTestId("insar-viewport-sbas-network"));
  });

  // Stale propagation helper must cascade from l1_rslc_pool -> l1_baseline_plan -> l2_local_ifg_stack.
  const stale = computePipelineNodeStaleSet(sop02, {}, [
    {
      node_id: "l1_rslc_pool",
      layer: "L1",
      status: "pass",
      stale_due_to_override: true,
      metrics: {},
      warnings: [],
      evidence_paths: [],
    },
  ]);
  assert.ok(stale.has("l1_rslc_pool"));
  assert.ok(stale.has("l1_baseline_plan"));
  assert.ok(stale.has("l2_local_ifg_stack"));

  // Topbar must mark SOP-02 executable with Rust local + MintPy readiness (never Earthdata/planned).
  const enginePill = view.getByTestId("insar-l2-engine-pill");
  assert.equal(enginePill.getAttribute("data-planned"), "false");
  assert.ok(view.getByTestId("insar-env-sbas-ready-pill"));
  assert.ok(view.getByTestId("insar-env-rust-ready-pill"));
  assert.equal(view.queryByTestId("insar-env-earthdata-btn"), null);
  const overallQc = view.getByTestId("insar-pipeline-overall-qc");
  assert.notEqual(overallQc.getAttribute("data-status"), "planned");
  const quickRunBtn = view.getByTestId("insar-pipeline-quick-run-btn") as HTMLButtonElement;
  assert.equal(quickRunBtn.disabled, false);

  // Switch to l2_local_ifg_stack: secondary Run Stack button + localized editable numeric params (zero raw snake_case).
  fireEvent.click(view.getByTestId("insar-pipeline-node-l2_local_ifg_stack"));
  await waitFor(() => {
    const sbasRunBtn = view.getByTestId("insar-sbas-run-btn");
    assert.ok(sbasRunBtn.className.includes("eo-settings-btn-secondary"));
    assert.ok(!sbasRunBtn.className.includes("eo-settings-btn-primary"));
    const inspectorText = view.getByTestId("insar-node-inspector").textContent ?? "";
    for (const rawKey of [
      "coherence_threshold",
      "max_temporal_baseline_days",
      "max_perp_baseline_m",
      "k_nearest",
    ]) {
      assert.ok(
        !inspectorText.includes(rawKey),
        `expected localized label instead of raw key ${rawKey}`,
      );
    }
    assert.equal(
      (view.getByTestId("insar-param-max_temporal_baseline_days") as HTMLInputElement).type,
      "number",
    );
    assert.equal(
      (view.getByTestId("insar-param-max_perp_baseline_m") as HTMLInputElement).type,
      "number",
    );
    assert.equal((view.getByTestId("insar-param-k_nearest") as HTMLInputElement).type, "number");
    assert.equal(
      (view.getByTestId("insar-param-coherence_threshold") as HTMLInputElement).type,
      "number",
    );
  });

  // [M4] During an active MintPy L3 run on SOP-02, pipeline quick-cancel must remain visible
  // and inline L2 SBAS buttons must be disabled to prevent mutating interferograms/ mid-read.
  view.unmount();
  const viewBusy = render(
    React.createElement(InsarStandardWorkbenchView, {
      active: true,
      onSwitchToClassicStep: () => undefined,
      earthdataReady: false,
      creditsSummary: "0",
      mintpyReady: true,
      mintpyLabel: "MintPy 1.6.4",
      assistantOpen: false,
      onToggleAssistant: () => undefined,
      onOpenAccountSettings: () => undefined,
      scenes: [],
      pairingNetwork: null,
      availableStacks: [],
      jobsPanelNode: null,
      pipelineState: "running",
      hasResults: false,
      resultMeta: null,
      modeQuality: null,
      workspaceDir: null,
      logsTail: [],
      logsByStep: [],
    }),
  );
  await waitFor(() => {
    assert.ok(viewBusy.getByTestId("insar-pipeline-quick-cancel-btn"));
    assert.equal(
      (viewBusy.getByTestId("insar-sbas-preflight-btn") as HTMLButtonElement).disabled,
      true,
    );
  });
});

test("R2-3 & R2-7: SBAS preflight clears busy state when invalidated mid-flight and clears cache on Reset SOP Defaults", async () => {
  const sop02 = BUILTIN_RECIPES.find((r) => r.recipe_id === "sop_02_local_sbas")!;
  let manifest: InsarProjectManifest = {
    schema_version: 1,
    project_id: "proj_sbas_r23",
    name: "Xiongba SBAS R2-3",
    root_dir: "/tmp/proj_sbas_r23",
    created_at: "2026-12-24T00:00:00Z",
    updated_at: "2026-12-24T00:00:00Z",
    active_recipe_id: "sop_02_local_sbas",
    active_l2_engine: "rust_local",
    linked_manifest_id: null,
    linked_mintpy_workspace_dir: null,
    local_sbas_inputs: {
      epochs: [
        { date: "20201011", tiff_path: "/e1.tiff", xml_path: "/e1.xml", eof_path: null },
        { date: "20201104", tiff_path: "/e2.tiff", xml_path: "/e2.xml", eof_path: null },
      ],
      dem_path: "/dem.tif",
    },
    param_overrides: { k_nearest: 5 },
    runs: [],
  };
  const makeInspection = (): InsarProjectInspection => ({
    manifest,
    recipe: sop02,
    available_recipes: BUILTIN_RECIPES,
    assets: {
      project_root: manifest.root_dir,
      scanned_at: "2026-12-24T00:00:00Z",
      buckets: [],
      total_entries_scanned: 0,
      truncated: false,
    },
    qc_reports: sop02.nodes.map((n) => ({
      node_id: n.node_id,
      layer: n.layer,
      status: n.node_id === "l1_rslc_pool" ? "pass" : "pending",
      stale_due_to_override: false,
      metrics: {},
      warnings: [],
      evidence_paths: [],
    })),
    effective_params: {
      max_temporal_baseline_days: 60,
      max_perp_baseline_m: 200,
      k_nearest:
        typeof manifest.param_overrides.k_nearest === "number"
          ? manifest.param_overrides.k_nearest
          : 3,
      unwrap_method: "mcf",
      coherence_threshold: 0.25,
      multilook_range: 10,
      multilook_azimuth: 2,
    },
    overall_qc_status: "pending",
  });
  let resolveSlowPreflight: ((v: unknown) => void) | null = null;
  let callCount = 0;
  setInsarProjectTestAdapterForTests({
    listProjects: async () => [
      {
        project_id: manifest.project_id,
        name: manifest.name,
        root_dir: manifest.root_dir,
        active_recipe_id: manifest.active_recipe_id,
        active_l2_engine: manifest.active_l2_engine,
        updated_at: manifest.updated_at,
        exists_on_disk: true,
      },
    ],
    createProject: async () => makeInspection(),
    inspectProject: async () => makeInspection(),
    updateRecipe: async (req) => {
      if (req.param_overrides !== undefined) {
        manifest = { ...manifest, param_overrides: req.param_overrides };
      }
      if (req.local_sbas_inputs !== undefined) {
        manifest = { ...manifest, local_sbas_inputs: req.local_sbas_inputs };
      }
      return makeInspection();
    },
    recordRun: async () => makeInspection(),
    openProjectDir: async () => undefined,
    preflightLocalSbasStack: async () => {
      callCount += 1;
      const makeResp = () => ({
        output_dir_preview: "/tmp/proj_sbas_r23/03_Ifg_Stacks/local_sbas_stack",
        plan: {
          epochs: [
            {
              index: 0,
              date_compact: "20201011",
              acquisition_utc: "2020-10-11T23:21:22Z",
              platform: "S1A",
              absolute_orbit: 34753,
              has_eof: false,
              bperp_to_ref_m: 3.5,
            },
            {
              index: 1,
              date_compact: "20201104",
              acquisition_utc: "2020-11-04T23:21:22Z",
              platform: "S1A",
              absolute_orbit: 35103,
              has_eof: false,
              bperp_to_ref_m: 0,
            },
          ],
          pairs: [
            {
              pair_index: 0,
              reference_index: 0,
              secondary_index: 1,
              reference_date: "20201011",
              secondary_date: "20201104",
              temporal_baseline_days: 24,
              perp_baseline_m: 3.5,
              pair_slug: "20201011_20201104",
              hyp3_stem: "S1AA_20201011T232122_20201104T232122_VVP024_INT40_G_ueF_1234",
              is_mst_edge: false,
            },
          ],
          reference_epoch_index: 1,
          connected_components: 1,
          target_grid: {
            west_deg: 98.27,
            north_deg: 31.26,
            width: 100,
            height: 100,
            resolution_deg: 0.0002777777777777778,
          },
          dem_source: "dem.tif",
          warnings: [],
        },
      });
      if (callCount === 1) {
        return (await new Promise((resolve) => {
          resolveSlowPreflight = resolve;
        })) as ReturnType<typeof makeResp>;
      }
      return makeResp();
    },
  });

  const view = render(
    React.createElement(InsarProcessingPage, { scenes: [], initialViewMode: "workbench" }),
  );
  await waitFor(() => {
    const pfBtn = view.getByTestId("insar-sbas-preflight-btn") as HTMLButtonElement;
    assert.equal(pfBtn.disabled, false);
  });

  // Start slow preflight, then click Reset SOP Defaults mid-flight to bump invalidation gen.
  fireEvent.click(view.getByTestId("insar-sbas-preflight-btn"));
  await waitFor(() => {
    assert.equal(
      (view.getByTestId("insar-sbas-preflight-btn") as HTMLButtonElement).disabled,
      true,
    );
    assert.ok(resolveSlowPreflight);
  });
  fireEvent.click(view.getByTestId("insar-pipeline-node-l1_baseline_plan"));
  await waitFor(() => {
    assert.ok(view.getByTestId("insar-reset-sop-defaults-btn"));
  });
  fireEvent.click(view.getByTestId("insar-reset-sop-defaults-btn"));
  await waitFor(() => {
    assert.equal(Object.keys(manifest.param_overrides).length, 0);
  });

  // Resolve the invalidated in-flight preflight: stale chart must NOT render,
  // AND preflight button busy state MUST clear cleanly (never stuck disabled).
  fireEvent.click(view.getByTestId("insar-pipeline-node-l1_rslc_pool"));
  resolveSlowPreflight!({
    output_dir_preview: "/tmp/proj_sbas_r23/03_Ifg_Stacks/local_sbas_stack",
    plan: {
      epochs: [],
      pairs: [],
      reference_epoch_index: 0,
      connected_components: 1,
      target_grid: {
        west_deg: 98.27,
        north_deg: 31.26,
        width: 100,
        height: 100,
        resolution_deg: 0.0002777777777777778,
      },
      dem_source: "dem.tif",
      warnings: [],
    },
  });
  await waitFor(() => {
    assert.equal(
      (view.getByTestId("insar-sbas-preflight-btn") as HTMLButtonElement).disabled,
      false,
    );
    assert.equal(view.queryByTestId("insar-viewport-sbas-network"), null);
  });

  // Set an override FIRST, run a fresh preflight (which switches to l1_baseline_plan and shows
  // the chart), then click Reset SOP Defaults -> MUST clear the rendered chart itself.
  fireEvent.click(view.getByTestId("insar-pipeline-node-l1_baseline_plan"));
  fireEvent.change(view.getByTestId("insar-param-k_nearest"), { target: { value: "4" } });
  await waitFor(() => {
    assert.equal(manifest.param_overrides.k_nearest, 4);
  });
  fireEvent.click(view.getByTestId("insar-pipeline-node-l1_rslc_pool"));
  fireEvent.click(view.getByTestId("insar-sbas-preflight-btn"));
  await waitFor(() => {
    assert.ok(view.queryByTestId("insar-baseline-network-panel"));
    assert.ok(view.getByTestId("insar-reset-sop-defaults-btn"));
  });
  fireEvent.click(view.getByTestId("insar-reset-sop-defaults-btn"));
  await waitFor(() => {
    assert.equal(view.queryByTestId("insar-baseline-network-panel"), null);
  });
});

test("Carbon M-1: adding and half-filling an SBAS epoch row stays local with zero invalid-param RPC or error toast", async () => {
  const sop02 = BUILTIN_RECIPES.find((r) => r.recipe_id === "sop_02_local_sbas")!;
  let manifest: InsarProjectManifest = {
    schema_version: 1,
    project_id: "proj_sbas_m1",
    name: "Xiongba SBAS M-1",
    root_dir: "/tmp/proj_sbas_m1",
    created_at: "2026-12-24T00:00:00Z",
    updated_at: "2026-12-24T00:00:00Z",
    active_recipe_id: "sop_02_local_sbas",
    active_l2_engine: "rust_local",
    linked_manifest_id: null,
    linked_mintpy_workspace_dir: null,
    local_sbas_inputs: {
      epochs: [],
      dem_path: null,
    },
    param_overrides: {},
    runs: [],
  };
  const makeInspection = (): InsarProjectInspection => ({
    manifest,
    recipe: sop02,
    available_recipes: BUILTIN_RECIPES,
    assets: {
      project_root: manifest.root_dir,
      scanned_at: "2026-12-24T00:00:00Z",
      buckets: [],
      total_entries_scanned: 0,
      truncated: false,
    },
    qc_reports: sop02.nodes.map((n) => ({
      node_id: n.node_id,
      layer: n.layer,
      status: "pending",
      stale_due_to_override: false,
      metrics: {},
      warnings: [],
      evidence_paths: [],
    })),
    effective_params: {
      max_temporal_baseline_days: 60,
      max_perp_baseline_m: 200,
      k_nearest: 3,
      unwrap_method: "mcf",
      coherence_threshold: 0.25,
      multilook_range: 10,
      multilook_azimuth: 2,
    },
    overall_qc_status: "pending",
  });
  const updateCalls: Array<unknown> = [];
  setInsarProjectTestAdapterForTests({
    listProjects: async () => [
      {
        project_id: manifest.project_id,
        name: manifest.name,
        root_dir: manifest.root_dir,
        active_recipe_id: manifest.active_recipe_id,
        active_l2_engine: manifest.active_l2_engine,
        updated_at: manifest.updated_at,
        exists_on_disk: true,
      },
    ],
    createProject: async () => makeInspection(),
    inspectProject: async () => makeInspection(),
    updateRecipe: async (req) => {
      updateCalls.push(req);
      if (req.local_sbas_inputs !== undefined) {
        manifest = { ...manifest, local_sbas_inputs: req.local_sbas_inputs };
      }
      return makeInspection();
    },
    recordRun: async () => makeInspection(),
    openProjectDir: async () => undefined,
  });

  const view = render(
    React.createElement(InsarProcessingPage, { scenes: [], initialViewMode: "workbench" }),
  );
  await waitFor(
    () => {
      assert.ok(view.getByTestId("insar-sbas-add-epoch-btn"));
    },
    { timeout: 3000 },
  );

  // 1. Clicking Add epoch must NOT fire updateRecipe RPC.
  fireEvent.click(view.getByTestId("insar-sbas-add-epoch-btn"));
  await waitFor(
    () => {
      assert.ok(view.getByTestId("insar-sbas-epoch-0-tiff_path"));
    },
    { timeout: 3000 },
  );
  assert.equal(updateCalls.length, 0);

  // 2. Filling TIFF only + blur must stay local with inline hint and ZERO RPC / error toast.
  const tiffInput = view.getByTestId("insar-sbas-epoch-0-tiff_path");
  fireEvent.change(tiffInput, { target: { value: "/data/e1.tiff" } });
  fireEvent.blur(tiffInput);
  await waitFor(
    () => {
      assert.ok(view.getByTestId("insar-sbas-epoch-0-incomplete-hint"));
    },
    { timeout: 3000 },
  );
  assert.equal(updateCalls.length, 0);
  assert.equal(view.queryByTestId("insar-sbas-preflight-error"), null);

  // 3. Filling XML + blur completes the epoch -> triggers updateRecipe with full row!
  const xmlInput = view.getByTestId("insar-sbas-epoch-0-xml_path");
  fireEvent.change(xmlInput, { target: { value: "/data/e1.xml" } });
  fireEvent.blur(xmlInput);
  await waitFor(
    () => {
      assert.equal(updateCalls.length, 1);
      assert.equal(view.queryByTestId("insar-sbas-epoch-0-incomplete-hint"), null);
    },
    { timeout: 3000 },
  );
  assert.equal(manifest.local_sbas_inputs?.epochs.length, 1);
  assert.equal(manifest.local_sbas_inputs?.epochs[0]?.tiff_path, "/data/e1.tiff");
  assert.equal(manifest.local_sbas_inputs?.epochs[0]?.xml_path, "/data/e1.xml");

  // 4. [R4-2] Clear XML on existing complete epoch #1 + blur, trigger inspection refresh,
  //    and verify row stays in place without restoring saved row + appending duplicate row #2.
  fireEvent.change(view.getByTestId("insar-sbas-epoch-0-xml_path"), { target: { value: "" } });
  fireEvent.blur(view.getByTestId("insar-sbas-epoch-0-xml_path"));
  await waitFor(
    () => {
      assert.ok(view.getByTestId("insar-sbas-epoch-0-incomplete-hint"));
    },
    { timeout: 3000 },
  );
  assert.equal(updateCalls.length, 1);
  // Trigger a same-project inspection refresh via parameter update.
  fireEvent.click(view.getByTestId("insar-pipeline-node-l1_baseline_plan"));
  fireEvent.change(view.getByTestId("insar-param-k_nearest"), { target: { value: "4" } });
  await waitFor(
    () => {
      assert.equal(updateCalls.length, 2);
    },
    { timeout: 3000 },
  );
  fireEvent.click(view.getByTestId("insar-pipeline-node-l1_rslc_pool"));
  await waitFor(
    () => {
      assert.ok(view.getByTestId("insar-sbas-epoch-0-xml_path"));
    },
    { timeout: 3000 },
  );
  assert.equal(view.queryByTestId("insar-sbas-epoch-1"), null);
  assert.equal(
    (view.getByTestId("insar-sbas-epoch-0-xml_path") as HTMLInputElement).value,
    "",
  );
  assert.ok(view.getByTestId("insar-sbas-epoch-0-incomplete-hint"));
});

test("Phase 3B: insar:project-updated scopes refresh by project_id, insar:map-overlay-ready pushes overlay, and unmount cleans up listeners", async () => {
  const sop02 = BUILTIN_RECIPES.find((r) => r.recipe_id === "sop_02_local_sbas")!;
  const manifest: InsarProjectManifest = {
    schema_version: 1,
    project_id: "proj_p3b_live",
    name: "Phase 3B Live Sync",
    root_dir: "/tmp/proj_p3b_live",
    created_at: "2026-12-25T00:00:00Z",
    updated_at: "2026-12-25T00:00:00Z",
    active_recipe_id: "sop_02_local_sbas",
    active_l2_engine: "rust_local",
    linked_manifest_id: null,
    linked_mintpy_workspace_dir: null,
    local_sbas_inputs: { epochs: [], dem_path: null },
    param_overrides: {},
    runs: [],
  };
  const makeInspection = (): InsarProjectInspection => ({
    manifest,
    recipe: sop02,
    available_recipes: BUILTIN_RECIPES,
    assets: {
      project_root: manifest.root_dir,
      scanned_at: "2026-12-25T00:00:00Z",
      buckets: [],
      total_entries_scanned: 0,
      truncated: false,
    },
    qc_reports: sop02.nodes.map((n) => ({
      node_id: n.node_id,
      layer: n.layer,
      status: "pending",
      stale_due_to_override: false,
      metrics: {},
      warnings: [],
      evidence_paths: [],
    })),
    effective_params: {},
    overall_qc_status: "pending",
  });

  const inspectIds: string[] = [];
  let updatedHandler: ((evt: { project_id: string; reason: "configured"; timestamp_ms: number }) => void) | null = null;
  let overlayHandler: ((evt: { project_id: string; source_kind: "local_sbas_mintpy"; layer_kind: "velocity" }) => void) | null = null;
  let updatedCleaned = false;
  let overlayCleaned = false;
  let pushCalls = 0;

  setInsarProjectTestAdapterForTests({
    listProjects: async () => [
      {
        project_id: manifest.project_id,
        name: manifest.name,
        root_dir: manifest.root_dir,
        active_recipe_id: manifest.active_recipe_id,
        active_l2_engine: manifest.active_l2_engine,
        updated_at: manifest.updated_at,
        exists_on_disk: true,
      },
    ],
    createProject: async () => makeInspection(),
    inspectProject: async (req) => {
      if (req.project_id) inspectIds.push(req.project_id);
      return makeInspection();
    },
    updateRecipe: async () => makeInspection(),
    recordRun: async () => makeInspection(),
    openProjectDir: async () => undefined,
    subscribeInsarProjectUpdated: async (handler) => {
      updatedHandler = handler;
      return () => {
        updatedCleaned = true;
      };
    },
    subscribeInsarMapOverlayReady: async (handler) => {
      overlayHandler = handler;
      return () => {
        overlayCleaned = true;
      };
    },
  });

  const view = render(
    React.createElement(InsarStandardWorkbenchView, {
      active: true,
      onSwitchToClassicStep: () => undefined,
      earthdataReady: false,
      creditsSummary: "0",
      mintpyReady: true,
      mintpyLabel: "MintPy 1.6.4",
      assistantOpen: false,
      onToggleAssistant: () => undefined,
      onOpenAccountSettings: () => undefined,
      scenes: [],
      pairingNetwork: null,
      availableStacks: [],
      jobsPanelNode: null,
      pipelineState: "idle",
      hasResults: true,
      resultMeta: null,
      modeQuality: null,
      workspaceDir: null,
      logsTail: [],
      logsByStep: [],
      onRequestPushToMap: () => {
        pushCalls += 1;
      },
    }),
  );

  await waitFor(() => {
    assert.ok(updatedHandler);
    assert.ok(overlayHandler);
    assert.ok(inspectIds.includes("proj_p3b_live"));
  });

  const countBefore = inspectIds.length;
  // Foreign project event MUST be ignored.
  updatedHandler!({ project_id: "proj_other", reason: "configured", timestamp_ms: 1 });
  overlayHandler!({ project_id: "proj_other", source_kind: "local_sbas_mintpy", layer_kind: "velocity" });
  await new Promise((r) => setTimeout(r, 30));
  assert.equal(inspectIds.length, countBefore);
  assert.equal(pushCalls, 0);

  // Matching project event refreshes inspection (once for project-updated and once
  // for fresh local_sbas_mintpy overlay-ready per R2-2) and forwards map overlay push.
  updatedHandler!({ project_id: "proj_p3b_live", reason: "configured", timestamp_ms: 2 });
  overlayHandler!({ project_id: "proj_p3b_live", source_kind: "local_sbas_mintpy", layer_kind: "velocity" });
  await waitFor(() => {
    assert.equal(inspectIds.length, countBefore + 2);
    assert.equal(pushCalls, 1);
  });

  // local_burst_dinsar MUST NEVER fall back to MintPy onRequestPushToMap!
  overlayHandler!({ project_id: "proj_p3b_live", source_kind: "local_burst_dinsar", layer_kind: "coherence" });
  await new Promise((r) => setTimeout(r, 30));
  assert.equal(pushCalls, 1);

  // Unmount MUST clean up both event listeners.
  view.unmount();
  assert.equal(updatedCleaned, true);
  assert.equal(overlayCleaned, true);
});

test("Phase 3B: local_burst_dinsar overlay-ready fetches fresh inspection, honors layer_kind, and mounts live inspector triggers", async () => {
  const sop01 = BUILTIN_RECIPES.find((r) => r.recipe_id === "sop_01_local_dinsar")!;
  const fakePng = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+ip1sAAAAASUVORK5CYII=";
  let freshReady = false;
  const manifest: InsarProjectManifest = {
    schema_version: 1,
    project_id: "proj_p3b_dinsar_layer",
    name: "Dingri Local",
    root_dir: "/tmp/proj_p3b_dinsar_layer",
    created_at: "2026-12-25T00:00:00Z",
    updated_at: "2026-12-25T00:00:00Z",
    active_recipe_id: "sop_01_local_dinsar",
    active_l2_engine: "rust_local",
    linked_manifest_id: null,
    linked_mintpy_workspace_dir: null,
    local_burst_inputs: null,
    param_overrides: {},
    runs: [],
  };
  const makeInspection = (): InsarProjectInspection => ({
    manifest,
    recipe: sop01,
    available_recipes: BUILTIN_RECIPES,
    assets: {
      project_root: manifest.root_dir,
      scanned_at: "2026-12-25T00:00:00Z",
      buckets: [],
      total_entries_scanned: 0,
      truncated: false,
    },
    qc_reports: sop01.nodes.map((n) => ({
      node_id: n.node_id,
      layer: n.layer,
      status: n.node_id === "l2_local_coreg_ifg" && freshReady ? "pass" : "pending",
      stale_due_to_override: false,
      metrics:
        n.node_id === "l2_local_coreg_ifg" && freshReady
          ? {
              map_overlay_coh_3857_data_url: fakePng,
              geocoded_wgs84_bbox: [87.0, 28.0, 87.5, 28.5],
            }
          : {},
      warnings: [],
      evidence_paths: [],
    })),
    effective_params: {},
    overall_qc_status: freshReady ? "pass" : "pending",
  });

  let overlayHandler: ((evt: InsarMapOverlayReadyEvent) => void) | null = null;
  let mintpyPushCalls = 0;
  let localPushedTitle: string | null = null;
  let qcTriggerCalls = 0;
  let l2TriggerCalls = 0;

  setInsarProjectTestAdapterForTests({
    listProjects: async () => [
      {
        project_id: manifest.project_id,
        name: manifest.name,
        root_dir: manifest.root_dir,
        active_recipe_id: manifest.active_recipe_id,
        active_l2_engine: manifest.active_l2_engine,
        updated_at: manifest.updated_at,
        exists_on_disk: true,
      },
    ],
    createProject: async () => makeInspection(),
    inspectProject: async () => makeInspection(),
    updateRecipe: async () => makeInspection(),
    recordRun: async () => makeInspection(),
    openProjectDir: async () => undefined,
    subscribeInsarMapOverlayReady: async (handler) => {
      overlayHandler = handler;
      return () => undefined;
    },
  });

  const view = render(
    React.createElement(InsarStandardWorkbenchView, {
      active: true,
      onSwitchToClassicStep: () => undefined,
      earthdataReady: false,
      creditsSummary: "0",
      mintpyReady: false,
      mintpyLabel: "—",
      assistantOpen: false,
      onToggleAssistant: () => undefined,
      onOpenAccountSettings: () => undefined,
      scenes: [],
      pairingNetwork: null,
      availableStacks: [],
      jobsPanelNode: null,
      pipelineState: "idle",
      hasResults: false,
      resultMeta: null,
      modeQuality: null,
      workspaceDir: null,
      logsTail: [],
      logsByStep: [],
      onRequestPushToMap: () => {
        mintpyPushCalls += 1;
      },
      onPushLocalBurstToMap: (layer) => {
        localPushedTitle = layer.title;
      },
      onTriggerLocalQcDiagnose: () => {
        qcTriggerCalls += 1;
      },
      onTriggerLocalL2Orchestrate: () => {
        l2TriggerCalls += 1;
      },
    }),
  );

  await waitFor(() => {
    assert.ok(overlayHandler);
    assert.ok(view.queryByTestId("insar-pipeline-node-l2_local_coreg_ifg"));
  });

  // Live inspector QC triggers on local L2 node.
  fireEvent.click(view.getByTestId("insar-pipeline-node-l2_local_coreg_ifg"));
  fireEvent.click(view.getByTestId("insar-inspector-tab-qc"));
  await waitFor(() => {
    assert.ok(view.queryByTestId("insar-assistant-trigger-local_qc_diagnose"));
    assert.ok(view.queryByTestId("insar-assistant-trigger-local_l2_orchestrate"));
  });
  fireEvent.click(view.getByTestId("insar-assistant-trigger-local_qc_diagnose"));
  fireEvent.click(view.getByTestId("insar-assistant-trigger-local_l2_orchestrate"));
  assert.equal(qcTriggerCalls, 1);
  assert.equal(l2TriggerCalls, 1);

  // Flip fresh disk artifact ready AFTER mount, fire coherence event, ensure fresh fetch & exact layer_kind!
  freshReady = true;
  overlayHandler!({
    project_id: "proj_p3b_dinsar_layer",
    source_kind: "local_burst_dinsar",
    layer_kind: "coherence",
  });
  await waitFor(() => {
    assert.equal(localPushedTitle, "Dingri Local · Coherence");
  });
  assert.equal(mintpyPushCalls, 0);
  view.unmount();
});

test("R4-1: appended run B triggers fresh MintPy hydration and awaited push-to-map receives B workspace", async () => {
  const sop02 = BUILTIN_RECIPES.find((r) => r.recipe_id === "sop_02_local_sbas")!;
  let runs: InsarProjectManifest["runs"] = [
    {
      run_id: "run-a",
      recipe_id: "sop_02_local_sbas",
      l2_engine: "rust_local",
      created_at: "2026-10-01T00:00:00Z",
      finished_at: "2026-10-01T01:00:00Z",
      final_state: "completed",
      workspace_dir: "/tmp/proj_r41/ws_a",
      mintpy_dir: "/tmp/proj_r41/ws_a/mintpy",
      param_overrides_snapshot: {},
      metrics: {},
    },
  ];
  let linkedWs = "/tmp/proj_r41/ws_a";
  const makeInspection = (): InsarProjectInspection => ({
    manifest: {
      schema_version: 1,
      project_id: "proj_r41",
      name: "R4-1 Fresh MintPy",
      root_dir: "/tmp/proj_r41",
      created_at: "2026-10-01T00:00:00Z",
      updated_at: "2026-10-02T01:00:00Z",
      active_recipe_id: "sop_02_local_sbas",
      active_l2_engine: "rust_local",
      linked_manifest_id: null,
      linked_mintpy_workspace_dir: linkedWs,
      param_overrides: {},
      runs: [...runs],
    },
    recipe: sop02,
    available_recipes: BUILTIN_RECIPES,
    assets: {
      project_root: "/tmp/proj_r41",
      scanned_at: "2026-10-02T01:00:00Z",
      buckets: [],
      total_entries_scanned: 0,
      truncated: false,
    },
    qc_reports: sop02.nodes.map((n) => ({
      node_id: n.node_id,
      layer: n.layer,
      status: "pending",
      stale_due_to_override: false,
      metrics: {},
      warnings: [],
      evidence_paths: [],
    })),
    effective_params: {},
    overall_qc_status: "pending",
  });

  const hydratedWs: Array<string | null> = [];
  const pushedWs: Array<string | null | undefined> = [];
  let overlayHandler: ((evt: InsarMapOverlayReadyEvent) => void) | null = null;

  setInsarProjectTestAdapterForTests({
    listProjects: async () => [
      {
        project_id: "proj_r41",
        name: "R4-1 Fresh MintPy",
        root_dir: "/tmp/proj_r41",
        active_recipe_id: "sop_02_local_sbas",
        active_l2_engine: "rust_local",
        updated_at: "2026-10-02T01:00:00Z",
        exists_on_disk: true,
      },
    ],
    createProject: async () => makeInspection(),
    inspectProject: async () => makeInspection(),
    updateRecipe: async () => makeInspection(),
    recordRun: async () => makeInspection(),
    openProjectDir: async () => undefined,
    subscribeInsarMapOverlayReady: async (handler) => {
      overlayHandler = handler;
      return () => undefined;
    },
  });

  const view = render(
    React.createElement(InsarStandardWorkbenchView, {
      active: true,
      onSwitchToClassicStep: () => undefined,
      earthdataReady: false,
      creditsSummary: "0",
      mintpyReady: true,
      mintpyLabel: "MintPy 1.6.4",
      assistantOpen: false,
      onToggleAssistant: () => undefined,
      onOpenAccountSettings: () => undefined,
      scenes: [],
      pairingNetwork: null,
      availableStacks: [],
      jobsPanelNode: null,
      pipelineState: "idle",
      hasResults: true,
      resultMeta: null,
      modeQuality: null,
      workspaceDir: linkedWs,
      logsTail: [],
      logsByStep: [],
      onHydrateWorkspace: (ws) => {
        hydratedWs.push(ws);
      },
      onRequestPushToMap: async (ws) => {
        await Promise.resolve();
        pushedWs.push(ws);
      },
    }),
  );

  await waitFor(() => {
    assert.ok(overlayHandler);
    assert.equal(hydratedWs.length, 1);
  });

  // Append run B chronologically after run A (same ws or new ws_b) and emit overlay-ready.
  linkedWs = "/tmp/proj_r41/ws_b";
  runs = [
    ...runs,
    {
      run_id: "run-b",
      recipe_id: "sop_02_local_sbas",
      l2_engine: "rust_local",
      created_at: "2026-10-02T00:00:00Z",
      finished_at: "2026-10-02T01:00:00Z",
      final_state: "completed",
      workspace_dir: "/tmp/proj_r41/ws_b",
      mintpy_dir: "/tmp/proj_r41/ws_b/mintpy",
      param_overrides_snapshot: {},
      metrics: {},
    },
  ];
  overlayHandler!({
    project_id: "proj_r41",
    source_kind: "local_sbas_mintpy",
    layer_kind: "velocity",
    run_id: "run-b",
  });

  await waitFor(() => {
    assert.deepEqual(hydratedWs, ["/tmp/proj_r41/ws_a", "/tmp/proj_r41/ws_b"]);
    assert.deepEqual(pushedWs, ["/tmp/proj_r41/ws_b"]);
  });
  view.unmount();
});

test("R5-1: hydrateAndPushOverviewToMap cancels stale push on workspace switch or unmount mid-flight", async () => {
  type Deferred<T> = {
    promise: Promise<T>;
    resolve: (v: T) => void;
    reject: (e: unknown) => void;
  };
  const makeDeferred = <T,>(): Deferred<T> => {
    let resolve!: (v: T) => void;
    let reject!: (e: unknown) => void;
    const promise = new Promise<T>((res, rej) => {
      resolve = res;
      reject = rej;
    });
    return { promise, resolve, reject };
  };

  const makeStatus = (ws: string, runId: string) => ({
    run_id: runId,
    workspace_dir: ws,
    mintpy_dir: `${ws}/mintpy`,
    state: "completed",
    current_step: null,
    stages: [],
    cfg_path: `${ws}/mintpy/smallbaselineApp.cfg`,
    updated_at: "2026-12-25T00:00:00Z",
    logs_tail: [],
  });
  const fakePng =
    "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+ip1sAAAAASUVORK5CYII=";
  const makeOverview = (p98: number) => ({
    status: "ok",
    shape: [10, 10],
    stats: {
      min_mm_yr: -p98,
      max_mm_yr: p98,
      mean_mm_yr: 0,
      p98_abs_mm_yr: p98,
      valid_sampled_pixels: 100,
    },
    map_overlay_png_data_url: fakePng,
    map_overlay_bounds_latlon: [28.0, 87.0, 28.5, 87.5],
    provenance: { timeseries_base_sha256: "abc123" },
  });

  const pendingStatus = new Map<string, Deferred<ReturnType<typeof makeStatus>>>();
  const pushedOverlays: Array<{ workspaceDir: string; p98: number }> = [];
  const ctrlRef: React.MutableRefObject<InsarInversionWorkbenchController | null> = {
    current: null,
  };

  setInsarMintpyTestAdapterForTests({
    getRunStatus: async (ws) => {
      const d = makeDeferred<ReturnType<typeof makeStatus>>();
      pendingStatus.set(ws, d);
      return d.promise as never;
    },
    queryResult: async (req) => makeOverview(req.workspace_dir.endsWith("ws_b") ? 42 : 11),
  });

  const view = render(
    React.createElement(InsarInversionTab, {
      active: true,
      jobs: [],
      selectedBatchName: null,
      onSelectBatchName: () => undefined,
      controlledByParent: true,
      workbenchControllerRef: ctrlRef,
      onPushToMap: (layer) => {
        pushedOverlays.push({ workspaceDir: layer.workspaceDir, p98: layer.p98AbsMmYr });
      },
    }),
  );

  await waitFor(() => {
    assert.ok(ctrlRef.current);
  });

  // (a) Start ws_a, then start ws_b mid-flight; resolve ws_a first -> MUST be ignored!
  const pA = ctrlRef.current!.hydrateAndPushOverviewToMap("/tmp/ws_a", "Run A");
  await waitFor(() => assert.ok(pendingStatus.has("/tmp/ws_a")));
  const pB = ctrlRef.current!.hydrateAndPushOverviewToMap("/tmp/ws_b", "Run B");
  await waitFor(() => assert.ok(pendingStatus.has("/tmp/ws_b")));

  pendingStatus.get("/tmp/ws_a")!.resolve(makeStatus("/tmp/ws_a", "run-a"));
  await pA;
  assert.equal(pushedOverlays.length, 0);

  pendingStatus.get("/tmp/ws_b")!.resolve(makeStatus("/tmp/ws_b", "run-b"));
  await pB;
  assert.deepEqual(pushedOverlays, [{ workspaceDir: "/tmp/ws_b", p98: 42 }]);

  // (b) Start ws_c, unmount mid-flight, resolve ws_c -> MUST NOT fire onPushToMap!
  const pC = ctrlRef.current!.hydrateAndPushOverviewToMap("/tmp/ws_c", "Run C");
  await waitFor(() => assert.ok(pendingStatus.has("/tmp/ws_c")));
  view.unmount();
  pendingStatus.get("/tmp/ws_c")!.resolve(makeStatus("/tmp/ws_c", "run-c"));
  await pC;
  assert.equal(pushedOverlays.length, 1);
});

test("SOP-01 subswath group toggles render summary badge IW1(1) · IW2(1) · IW3(1) and localize seam QC warnings", async () => {
  setCurrentLocale("en");
  const sop01 = BUILTIN_RECIPES.find((r) => r.recipe_id === "sop_01_local_dinsar")!;
  const rslcNode = sop01.nodes.find((n) => n.node_id === "l1_rslc_select")!;
  const geoNode = sop01.nodes.find((n) => n.node_id === "l3_dinsar_geocode_qc")!;
  const manifest: InsarProjectManifest = {
    schema_version: 1,
    project_id: "proj_sw_test",
    name: "Multi-Subswath Test",
    root_dir: "/tmp/proj_sw_test",
    created_at: "2026-12-25T00:00:00Z",
    updated_at: "2026-12-25T00:00:00Z",
    active_recipe_id: "sop_01_local_dinsar",
    active_l2_engine: "rust_local",
    local_burst_inputs: {
      master_tiff: "/tmp/iw2_m.tiff",
      master_xml: "/tmp/iw2_m.xml",
      secondary_tiff: "/tmp/iw2_s.tiff",
      secondary_xml: "/tmp/iw2_s.xml",
      extra_burst_pairs: [],
      subswath_groups: [],
      esd_enabled: true,
    },
    param_overrides: {},
    runs: [],
  };

  const view = render(
    React.createElement(InsarNodeInspector, {
      projectId: "proj_sw_test",
      recipe: sop01,
      node: rslcNode,
      activeL2Engine: "rust_local",
      qcReport: {
        node_id: "l1_rslc_select",
        layer: "L1",
        status: "pending",
        stale_due_to_override: false,
        metrics: {},
        warnings: [],
        evidence_paths: [],
      },
      isStale: false,
      paramOverrides: {},
      effectiveParams: {},
      onUpdateParam: () => undefined,
      onResetSopDefaults: () => undefined,
      onPreflightLocalBurst: async () => undefined,
      localBurstInputs: manifest.local_burst_inputs,
    }),
  );

  await waitFor(() => {
    assert.ok(view.getByTestId("insar-subswath-groups-section"));
  });

  fireEvent.click(view.getByTestId("insar-subswath-toggle-IW1"));
  fireEvent.click(view.getByTestId("insar-subswath-toggle-IW2"));
  fireEvent.click(view.getByTestId("insar-subswath-toggle-IW3"));

  await waitFor(() => {
    assert.equal(
      view.getByTestId("insar-subswath-summary-badge").textContent,
      "IW1\u00d71 \u00b7 IW2\u00d71 \u00b7 IW3\u00d71",
    );
  });

  // [Carbon B-1] Smart prefill: primary is IW2 -> IW2 prefilled, IW1 & IW3 initialized empty!
  assert.equal(
    (view.getByTestId("insar-subswath-IW2-pair-0-master_tiff") as HTMLInputElement).value,
    "/tmp/iw2_m.tiff",
  );
  assert.equal(
    (view.getByTestId("insar-subswath-IW1-pair-0-master_tiff") as HTMLInputElement).value,
    "",
  );
  assert.equal(
    (view.getByTestId("insar-subswath-IW3-pair-0-master_tiff") as HTMLInputElement).value,
    "",
  );
  // [Codex M4] Empty/partial group pair shows inline validation error and disables Save/Preflight.
  assert.ok(view.getByTestId("insar-subswath-validation-error"));
  assert.equal(
    (view.getByTestId("insar-burst-preflight-btn") as HTMLButtonElement).disabled,
    true,
  );
  // [Codex m1] Dirty burstDraft survives same-project inspection refresh!
  fireEvent.change(view.getByTestId("insar-subswath-IW1-pair-0-master_tiff"), {
    target: { value: "/tmp/iw1_m.tiff" },
  });
  view.rerender(
    React.createElement(InsarNodeInspector, {
      projectId: "proj_sw_test",
      recipe: sop01,
      node: rslcNode,
      activeL2Engine: "rust_local",
      qcReport: {
        node_id: "l1_rslc_select",
        layer: "L1",
        status: "pending",
        stale_due_to_override: false,
        metrics: {},
        warnings: [],
        evidence_paths: [],
      },
      isStale: false,
      paramOverrides: {},
      effectiveParams: {},
      onUpdateParam: () => undefined,
      onResetSopDefaults: () => undefined,
      onPreflightLocalBurst: async () => undefined,
      localBurstInputs: { ...manifest.local_burst_inputs, dem_path: "/tmp/refreshed.dem" },
    }),
  );
  assert.equal(
    (view.getByTestId("insar-subswath-IW1-pair-0-master_tiff") as HTMLInputElement).value,
    "/tmp/iw1_m.tiff",
  );

  view.rerender(
    React.createElement(InsarNodeInspector, {
      projectId: "proj_sw_test",
      recipe: sop01,
      node: geoNode,
      activeL2Engine: "rust_local",
      qcReport: {
        node_id: "l3_dinsar_geocode_qc",
        layer: "L3",
        status: "warn",
        stale_due_to_override: false,
        metrics: {
          geocode_crs_epsg: 4326,
          subswath_merge_qc: {
            anchor_subswath: "IW2",
            subswaths: ["IW1", "IW2", "IW3"],
            total_burst_count: 9,
            blend_mode: { kind: "cosine_feather", half_width_px: 6 },
            seams: [
              {
                target_subswath: "IW1",
                post_align_residual_rad: 0.42,
                overlap_pixels_high_coh: 48117,
              },
            ],
          },
        },
        warnings: [
          "SUBSWATH_SEAM_RESIDUAL_HIGH",
          "SUBSWATH_LOW_OVERLAP_COHERENCE",
          "SUBSWATH_POST_MERGE_RMSE_HIGH",
        ],
        evidence_paths: [],
      },
      isStale: false,
      paramOverrides: {},
      effectiveParams: {},
      onUpdateParam: () => undefined,
      onResetSopDefaults: () => undefined,
      onPreflightLocalBurst: async () => undefined,
      localBurstInputs: manifest.local_burst_inputs,
    }),
  );

  fireEvent.click(view.getByText("QC Gate"));

  await waitFor(() => {
    assert.ok(view.getByTestId("insar-qc-subswath-summary"));
    assert.match(view.container.textContent ?? "", /IW1\+IW2\+IW3/);
    assert.match(view.container.textContent ?? "", /0\.420 rad/);
    assert.match(view.container.textContent ?? "", /48,117 px/);
    assert.equal(view.getByTestId("insar-qc-metric-geocode_crs_epsg").textContent?.includes("4326"), true);
    assert.equal(view.container.textContent?.includes("4,326"), false);
    assert.equal(view.queryByTestId("insar-qc-metric-subswath_merge_qc"), null);
    assert.match(view.container.textContent ?? "", /High subswath seam residual/);
    assert.match(view.container.textContent ?? "", /Insufficient high-coherence overlap pixels/);
    assert.match(view.container.textContent ?? "", /Post-merge WGS84 primary re-wrapped phase RMSE/);
    assert.doesNotMatch(view.container.textContent ?? "", /SUBSWATH_SEAM_RESIDUAL_HIGH/);
    assert.doesNotMatch(view.container.textContent ?? "", /SUBSWATH_POST_MERGE_RMSE_HIGH/);
  });

  // [Live-QA Polish #1] Viewport warning banner localizes seam warnings (zero raw UPPER_SNAKE_CASE).
  const { InsarSyncedViewport } = await import("./InsarSyncedViewport");
  const vp = render(
    React.createElement(InsarSyncedViewport, {
      activeNodeId: "l3_dinsar_geocode_qc",
      activeRecipeId: "sop_01_local_dinsar",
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
      onOpenClassicStep: () => undefined,
      onSwitchToHyp3Cloud: () => undefined,
      localBurstQcReport: {
        node_id: "l3_dinsar_geocode_qc",
        layer: "L3",
        status: "warn",
        stale_due_to_override: false,
        metrics: {
          subswath: "IW1_IW2_IW3",
          polarization: "VV",
          temporal_baseline_days: 12,
          perp_baseline_m: 15,
          mean_coherence: 0.72,
          valid_pixel_ratio: 0.9,
        },
        warnings: [
          "SUBSWATH_SEAM_RESIDUAL_HIGH",
          "SUBSWATH_LOW_OVERLAP_COHERENCE",
          "SUBSWATH_POST_MERGE_RMSE_HIGH",
        ],
        evidence_paths: [],
      },
    }),
  );
  await waitFor(() => {
    const warnBox = vp.getByTestId("insar-burst-warnings").textContent ?? "";
    assert.match(warnBox, /High subswath seam residual/);
    assert.match(warnBox, /Insufficient high-coherence overlap pixels/);
    assert.match(warnBox, /Post-merge WGS84 primary re-wrapped phase RMSE/);
    assert.doesNotMatch(warnBox, /SUBSWATH_SEAM_RESIDUAL_HIGH/);
    assert.doesNotMatch(warnBox, /SUBSWATH_LOW_OVERLAP_COHERENCE/);
    assert.doesNotMatch(warnBox, /SUBSWATH_POST_MERGE_RMSE_HIGH/);
  });
});

test("Round-2: deferred nested picker isolation, failed save keeps dirty draft, invalid groups block DEM save/ESD toggle, and IW1/2/3 subtitle", async () => {
  setCurrentLocale("en");
  const { registerTestDesktopShellBridge, clearTestDesktopShellBridge } = await import(
    "@/lib/desktopShellBridge"
  );
  const { InsarAssetExplorer } = await import("./InsarAssetExplorer");

  let resolvePick!: (val: string | null) => void;
  let pickCalled = false;
  const pickPromise = new Promise<string | null>((resolve) => {
    resolvePick = resolve;
  });
  const win = window as unknown as Record<string, unknown>;
  const prevTauri = win.__TAURI_INTERNALS__;
  win.__TAURI_INTERNALS__ = {
    invoke: async (cmd: string) => {
      if (cmd !== "plugin:dialog|open") return null;
      pickCalled = true;
      return pickPromise;
    },
  };
  registerTestDesktopShellBridge({ kind: "tauri" } as Parameters<
    typeof registerTestDesktopShellBridge
  >[0]);

  try {
    const sop01 = BUILTIN_RECIPES.find((r) => r.recipe_id === "sop_01_local_dinsar")!;
    const rslcNode = sop01.nodes.find((n) => n.node_id === "l1_rslc_select")!;
    const demNode = sop01.nodes.find((n) => n.node_id === "l1_dem_orbit")!;
    const coregNode = sop01.nodes.find((n) => n.node_id === "l2_local_coreg_ifg")!;

    let saveCalls = 0;
    const makePair = (p: string) => ({
      master_tiff: p ? `${p}_m.tiff` : "",
      master_xml: p ? `${p}_m.xml` : "",
      secondary_tiff: p ? `${p}_s.tiff` : "",
      secondary_xml: p ? `${p}_s.xml` : "",
    });
    const inputsA = {
      master_tiff: "/tmp/projA_m.tiff",
      master_xml: "/tmp/projA_m.xml",
      secondary_tiff: "/tmp/projA_s.tiff",
      secondary_xml: "/tmp/projA_s.xml",
      extra_burst_pairs: [],
      subswath_groups: [
        { subswath: "IW1", pairs: [makePair("/tmp/a_iw1"), makePair("/tmp/a_iw1_2")] },
        { subswath: "IW2", pairs: [makePair("/tmp/a_iw2")] },
      ],
      esd_enabled: true,
    };
    const inputsB = {
      master_tiff: "/tmp/projB_m.tiff",
      master_xml: "/tmp/projB_m.xml",
      secondary_tiff: "/tmp/projB_s.tiff",
      secondary_xml: "/tmp/projB_s.xml",
      extra_burst_pairs: [],
      subswath_groups: [
        { subswath: "IW1", pairs: [makePair("/tmp/b_iw1")] },
        { subswath: "IW2", pairs: [makePair("/tmp/b_iw2")] },
      ],
      esd_enabled: true,
    };

    const view = render(
      React.createElement(InsarNodeInspector, {
        projectId: "proj_A",
        recipe: sop01,
        node: rslcNode,
        activeL2Engine: "rust_local",
        qcReport: null,
        isStale: false,
        paramOverrides: {},
        effectiveParams: {},
        onUpdateParam: () => undefined,
        onResetSopDefaults: () => undefined,
        onUpdateLocalBurstInputs: async () => {
          saveCalls += 1;
          return false; // Simulate failed save
        },
        localBurstInputs: inputsA,
      }),
    );

    // [Codex R2-4] Open nested file picker on project A, switch to project B mid-flight, then resolve.
    fireEvent.click(view.getByTestId("insar-subswath-IW1-pair-0-browse-master_tiff"));
    await waitFor(() => {
      assert.equal(pickCalled, true);
    });
    view.rerender(
      React.createElement(InsarNodeInspector, {
        projectId: "proj_B",
        recipe: sop01,
        node: rslcNode,
        activeL2Engine: "rust_local",
        qcReport: null,
        isStale: false,
        paramOverrides: {},
        effectiveParams: {},
        onUpdateParam: () => undefined,
        onResetSopDefaults: () => undefined,
        onUpdateLocalBurstInputs: async () => {
          saveCalls += 1;
          return false;
        },
        localBurstInputs: inputsB,
      }),
    );
    resolvePick("/tmp/STALE_FROM_PROJECT_A.tiff");
    await Promise.resolve();
    await Promise.resolve();
    assert.equal(
      (view.getByTestId("insar-subswath-IW1-pair-0-master_tiff") as HTMLInputElement).value,
      "/tmp/b_iw1_m.tiff",
      "stale picker resolution from project A must not inject into project B",
    );

    // [Codex R2-11] Failed Save keeps burstDraft dirty across same-project refresh.
    fireEvent.change(view.getByTestId("insar-subswath-IW1-pair-0-master_tiff"), {
      target: { value: "/tmp/b_unsaved_edit.tiff" },
    });
    fireEvent.click(view.getByTestId("insar-burst-save-inputs-btn"));
    await waitFor(() => {
      assert.equal(saveCalls, 1);
    });
    view.rerender(
      React.createElement(InsarNodeInspector, {
        projectId: "proj_B",
        recipe: sop01,
        node: rslcNode,
        activeL2Engine: "rust_local",
        qcReport: null,
        isStale: false,
        paramOverrides: {},
        effectiveParams: {},
        onUpdateParam: () => undefined,
        onResetSopDefaults: () => undefined,
        onUpdateLocalBurstInputs: async () => false,
        localBurstInputs: { ...inputsB, dem_path: "/tmp/refresh.dem" },
      }),
    );
    assert.equal(
      (view.getByTestId("insar-subswath-IW1-pair-0-master_tiff") as HTMLInputElement).value,
      "/tmp/b_unsaved_edit.tiff",
      "dirty draft must survive same-project refresh after failed save",
    );

    // [Carbon m-1] Invalid subswath_groups disables DEM save button and ESD toggle, emitting 0 RPCs.
    const invalidInputs = {
      ...inputsA,
      subswath_groups: [
        { subswath: "IW1", pairs: [makePair(""), makePair("/tmp/a_iw1_2")] },
        { subswath: "IW2", pairs: [makePair("/tmp/a_iw2")] },
      ],
    };
    let blockedRpcCalls = 0;
    view.rerender(
      React.createElement(InsarNodeInspector, {
        projectId: "proj_C",
        recipe: sop01,
        node: demNode,
        activeL2Engine: "rust_local",
        qcReport: null,
        isStale: false,
        paramOverrides: {},
        effectiveParams: {},
        onUpdateParam: () => undefined,
        onResetSopDefaults: () => undefined,
        onUpdateLocalBurstInputs: async () => {
          blockedRpcCalls += 1;
          return true;
        },
        localBurstInputs: invalidInputs,
      }),
    );
    const demSaveBtn = view.getByTestId("insar-burst-save-dem-btn") as HTMLButtonElement;
    assert.equal(demSaveBtn.disabled, true);
    fireEvent.click(demSaveBtn);
    assert.equal(blockedRpcCalls, 0);

    view.rerender(
      React.createElement(InsarNodeInspector, {
        projectId: "proj_C",
        recipe: sop01,
        node: coregNode,
        activeL2Engine: "rust_local",
        qcReport: null,
        isStale: false,
        paramOverrides: {},
        effectiveParams: {},
        onUpdateParam: () => undefined,
        onResetSopDefaults: () => undefined,
        onUpdateLocalBurstInputs: async () => {
          blockedRpcCalls += 1;
          return true;
        },
        localBurstInputs: invalidInputs,
      }),
    );
    const esdToggle = view.getByTestId("insar-burst-esd-toggle") as HTMLInputElement;
    assert.equal(esdToggle.disabled, true);
    fireEvent.click(esdToggle);
    assert.equal(blockedRpcCalls, 0);

    // [Visual Polish] InsarAssetExplorer renders compact IW1/2/3 for 3-subswath contiguous folder.
    const ae = render(
      React.createElement(InsarAssetExplorer, {
        open: true,
        onClose: () => undefined,
        manifest: null,
        availableRecipes: BUILTIN_RECIPES,
        availableStacks: [],
        selectedAssetId: null,
        onSelectAsset: () => undefined,
        compareMode: false,
        onToggleCompareMode: () => undefined,
        selectedCompareRunIds: [],
        onToggleCompareRunId: () => undefined,
        onOpenProjectDir: () => undefined,
        onCreateProject: async () => undefined,
        onAdoptProject: async () => undefined,
        createDialogOpen: false,
        onSetCreateDialogOpen: () => undefined,
        assets: {
          project_root: "/tmp/proj",
          scanned_at: "2026-12-25T00:00:00Z",
          total_entries_scanned: 1,
          truncated: false,
          buckets: [
            {
              bucket_key: "03_ifg_stacks",
              dir_name: "03_Ifg_Stacks",
              dir_path: "/tmp/proj/03_Ifg_Stacks",
              exists_on_disk: true,
              empty_reason: null,
              truncated: false,
              items: [
                {
                  asset_id: "asset_ms_1",
                  bucket: "03_ifg_stacks",
                  rel_path:
                    "03_Ifg_Stacks/20250105_20250117_VV_IW1_IW2_IW3_sw3_a1b2c3d4/los_displacement_wgs84.tif",
                  label:
                    "20250105_20250117_VV_IW1_IW2_IW3_sw3_a1b2c3d4/los_displacement_wgs84.tif",
                  kind: "file",
                  size_bytes: 1024,
                  modified_at: "2026-12-25T00:00:00Z",
                  producer_node_id: "l3_dinsar_geocode_qc",
                },
              ],
            },
          ],
        },
      }),
    );
    await waitFor(() => {
      assert.match(ae.container.textContent ?? "", /20250105→20250117 · IW1\/2\/3/);
    });
  } finally {
    clearTestDesktopShellBridge();
    if (prevTauri === undefined) {
      delete win.__TAURI_INTERNALS__;
    } else {
      win.__TAURI_INTERNALS__ = prevTauri;
    }
  }
});

test("Round-3: edit B during save A stays dirty, extra_burst_pairs survive browse, and deleting row cancels open picker", async () => {
  setCurrentLocale("en");
  const { registerTestDesktopShellBridge, clearTestDesktopShellBridge } = await import(
    "@/lib/desktopShellBridge"
  );
  const resolvers: Array<(v: string | null) => void> = [];
  const win = window as unknown as Record<string, unknown>;
  const prevTauri = win.__TAURI_INTERNALS__;
  win.__TAURI_INTERNALS__ = {
    invoke: async (cmd: string) => {
      if (cmd !== "plugin:dialog|open") return null;
      return new Promise<string | null>((resolve) => {
        resolvers.push(resolve);
      });
    },
  };
  registerTestDesktopShellBridge({ kind: "tauri" } as Parameters<
    typeof registerTestDesktopShellBridge
  >[0]);

  try {
    const sop01 = BUILTIN_RECIPES.find((r) => r.recipe_id === "sop_01_local_dinsar")!;
    const rslcNode = sop01.nodes.find((n) => n.node_id === "l1_rslc_select")!;
    let resolveSaveA!: (ok: boolean) => void;
    const baseInputs = {
      master_tiff: "/tmp/init_m.tiff",
      master_xml: "/tmp/init_m.xml",
      secondary_tiff: "/tmp/init_s.tiff",
      secondary_xml: "/tmp/init_s.xml",
      extra_burst_pairs: [
        {
          master_tiff: "/tmp/ext_m.tiff",
          master_xml: "/tmp/ext_m.xml",
          secondary_tiff: "/tmp/ext_s.tiff",
          secondary_xml: "/tmp/ext_s.xml",
        },
      ],
      subswath_groups: [
        {
          subswath: "IW1",
          pairs: [
            {
              master_tiff: "/tmp/iw1_0_m.tiff",
              master_xml: "/tmp/iw1_0_m.xml",
              secondary_tiff: "/tmp/iw1_0_s.tiff",
              secondary_xml: "/tmp/iw1_0_s.xml",
            },
            {
              master_tiff: "/tmp/iw1_1_m.tiff",
              master_xml: "/tmp/iw1_1_m.xml",
              secondary_tiff: "/tmp/iw1_1_s.tiff",
              secondary_xml: "/tmp/iw1_1_s.xml",
            },
          ],
        },
        {
          subswath: "IW2",
          pairs: [
            {
              master_tiff: "/tmp/iw2_0_m.tiff",
              master_xml: "/tmp/iw2_0_m.xml",
              secondary_tiff: "/tmp/iw2_0_s.tiff",
              secondary_xml: "/tmp/iw2_0_s.xml",
            },
          ],
        },
      ],
      esd_enabled: true,
    };

    const view = render(
      React.createElement(InsarNodeInspector, {
        projectId: "proj_r3",
        recipe: sop01,
        node: rslcNode,
        activeL2Engine: "rust_local",
        qcReport: null,
        isStale: false,
        paramOverrides: {},
        effectiveParams: {},
        onUpdateParam: () => undefined,
        onResetSopDefaults: () => undefined,
        onUpdateLocalBurstInputs: async () =>
          new Promise<boolean>((resolve) => {
            resolveSaveA = resolve;
          }),
        localBurstInputs: baseInputs,
      }),
    );

    // [R3-2] Start save A, make edit B while A is in flight, resolve A -> edit B stays dirty.
    fireEvent.change(view.getByTestId("insar-burst-input-master_tiff"), {
      target: { value: "/tmp/save_a.tiff" },
    });
    fireEvent.click(view.getByTestId("insar-burst-save-inputs-btn"));
    fireEvent.change(view.getByTestId("insar-burst-input-master_tiff"), {
      target: { value: "/tmp/edit_b_newer.tiff" },
    });
    resolveSaveA(true);
    await Promise.resolve();
    await Promise.resolve();
    view.rerender(
      React.createElement(InsarNodeInspector, {
        projectId: "proj_r3",
        recipe: sop01,
        node: rslcNode,
        activeL2Engine: "rust_local",
        qcReport: null,
        isStale: false,
        paramOverrides: {},
        effectiveParams: {},
        onUpdateParam: () => undefined,
        onResetSopDefaults: () => undefined,
        onUpdateLocalBurstInputs: async () => true,
        localBurstInputs: { ...baseInputs, master_tiff: "/tmp/save_a.tiff" },
      }),
    );
    assert.equal(
      (view.getByTestId("insar-burst-input-master_tiff") as HTMLInputElement).value,
      "/tmp/edit_b_newer.tiff",
      "edit B made during save A must stay dirty after save A resolves",
    );

    // [R3-4] Edit extra_burst_pairs, then browse primary master_tiff -> extra_burst_pairs kept.
    fireEvent.change(view.getByTestId("insar-burst-extra-0-master_tiff"), {
      target: { value: "/tmp/ext_updated.tiff" },
    });
    fireEvent.click(view.getByTestId("insar-burst-browse-master_tiff"));
    await waitFor(() => {
      assert.equal(resolvers.length, 1);
    });
    resolvers[0]("/tmp/browsed_primary.tiff");
    await waitFor(() => {
      assert.equal(
        (view.getByTestId("insar-burst-input-master_tiff") as HTMLInputElement).value,
        "/tmp/browsed_primary.tiff",
      );
    });
    assert.equal(
      (view.getByTestId("insar-burst-extra-0-master_tiff") as HTMLInputElement).value,
      "/tmp/ext_updated.tiff",
      "browsing primary file must not drop edited extra_burst_pairs",
    );

    // [R3-5] Open picker on IW1 pair 0, delete pair 0 mid-flight, resolve picker -> discarded.
    fireEvent.click(view.getByTestId("insar-subswath-IW1-pair-0-browse-master_tiff"));
    await waitFor(() => {
      assert.equal(resolvers.length, 2);
    });
    fireEvent.click(view.getByTestId("insar-subswath-IW1-remove-pair-0"));
    resolvers[1]("/tmp/STALE_DELETED_ROW.tiff");
    await Promise.resolve();
    await Promise.resolve();
    assert.equal(
      (view.getByTestId("insar-subswath-IW1-pair-0-master_tiff") as HTMLInputElement).value,
      "/tmp/iw1_1_m.tiff",
      "deleting pair row while picker is open must discard stale picker result",
    );
  } finally {
    clearTestDesktopShellBridge();
    if (prevTauri === undefined) {
      delete win.__TAURI_INTERNALS__;
    } else {
      win.__TAURI_INTERNALS__ = prevTauri;
    }
  }
});

test("SOP-02 collapsible multi-subswath editor, seam summary card, and P2-1 burst prefix labels", async () => {
  setCurrentLocale("en");
  const sop02 = BUILTIN_RECIPES.find((r) => r.recipe_id === "sop_02_local_sbas")!;
  const poolNode = sop02.nodes.find((n) => n.node_id === "l1_rslc_pool")!;
  const stackNode = sop02.nodes.find((n) => n.node_id === "l2_local_ifg_stack")!;
  let savedSbas: LocalSbasStackInputs | null = null;

  const view = render(
    React.createElement(InsarNodeInspector, {
      projectId: "proj_sop02_ms",
      recipe: sop02,
      node: poolNode,
      activeL2Engine: "rust_local",
      qcReport: null,
      isStale: false,
      paramOverrides: {},
      effectiveParams: {},
      onUpdateParam: () => undefined,
      onResetSopDefaults: () => undefined,
      onSwitchToHyp3Cloud: () => undefined,
      onOpenClassicStep: () => undefined,
      onUpdateLocalSbasInputs: (next: LocalSbasStackInputs) => {
        savedSbas = next;
      },
      localSbasInputs: {
        epochs: [
          {
            date: "20201011",
            tiff_path: "",
            xml_path: "",
            subswaths: [
              { subswath: "IW2", bursts: [{ tiff_path: "/d/e1_iw2.tiff", xml_path: "/d/e1_iw2.xml" }] },
              { subswath: "IW3", bursts: [{ tiff_path: "/d/e1_iw3.tiff", xml_path: "/d/e1_iw3.xml" }] },
            ],
          },
          {
            date: "20201104",
            tiff_path: "",
            xml_path: "",
            subswaths: [
              { subswath: "IW2", bursts: [{ tiff_path: "/d/e2_iw2.tiff", xml_path: "/d/e2_iw2.xml" }] },
              { subswath: "IW3", bursts: [{ tiff_path: "/d/e2_iw3.tiff", xml_path: "/d/e2_iw3.xml" }] },
            ],
          },
        ],
        dem_path: "/d/dem.tif",
      },
    }),
  );

  // Collapsible toggle and preflight enabled for complete multi-subswath epochs.
  assert.ok(view.getByTestId("insar-sbas-epoch-0-subswaths-toggle"));
  assert.ok(view.getByTestId("insar-sbas-epoch-0-sw-IW2"));
  assert.ok(view.getByTestId("insar-sbas-epoch-0-sw-IW3"));
  assert.equal(
    (view.getByTestId("insar-sbas-preflight-btn") as HTMLButtonElement).disabled,
    false,
  );
  // Adding IW1 toggles subswath cleanly without crashing.
  fireEvent.click(view.getByTestId("insar-sbas-epoch-0-sw-toggle-IW1"));
  assert.ok(view.getByTestId("insar-sbas-epoch-0-sw-IW1"));
  assert.equal(savedSbas, null, "half-filled newly toggled IW1 must not prematurely save");

  // Seam summary card renders above the fold on l2_local_ifg_stack QC tab.
  view.rerender(
    React.createElement(InsarNodeInspector, {
      projectId: "proj_sop02_ms",
      recipe: sop02,
      node: stackNode,
      activeL2Engine: "rust_local",
      qcReport: {
        node_id: "l2_local_ifg_stack",
        layer: "L2",
        status: "warn",
        stale_due_to_override: false,
        metrics: {
          subswaths: ["IW2", "IW3"],
          max_seam_residual_rad: 0.41,
          low_overlap_warning_pairs: 1,
          max_post_merge_rewrap_rmse_rad: 0.38,
        },
        warnings: ["SBAS_STACK_SEAM_RESIDUAL_HIGH"],
        evidence_paths: [],
      },
      isStale: false,
      paramOverrides: {},
      effectiveParams: {},
      onUpdateParam: () => undefined,
      onResetSopDefaults: () => undefined,
      onSwitchToHyp3Cloud: () => undefined,
      onOpenClassicStep: () => undefined,
    }),
  );
  fireEvent.click(view.getByTestId("insar-inspector-tab-qc"));
  const summary = await waitFor(() => view.getByTestId("insar-qc-sbas-subswath-summary"));
  assert.ok(summary.textContent?.includes("IW2+IW3"));
  assert.ok(summary.textContent?.includes("0.410 rad"));
  assert.ok(summary.textContent?.includes("0.380 rad"));

  // P2-1: SOP-01 subswath burst rows render fixed-width English labels + title tooltip.
  const sop01 = BUILTIN_RECIPES.find((r) => r.recipe_id === "sop_01_local_dinsar")!;
  const rslcNode = sop01.nodes.find((n) => n.node_id === "l1_rslc_select")!;
  view.rerender(
    React.createElement(InsarNodeInspector, {
      projectId: "proj_p2_1",
      recipe: sop01,
      node: rslcNode,
      activeL2Engine: "rust_local",
      qcReport: null,
      isStale: false,
      paramOverrides: {},
      effectiveParams: {},
      onUpdateParam: () => undefined,
      onResetSopDefaults: () => undefined,
      onSwitchToHyp3Cloud: () => undefined,
      onOpenClassicStep: () => undefined,
      localBurstInputs: {
        subswath_groups: [
          {
            subswath: "IW1",
            pairs: [
              {
                master_tiff: "/long/path/20201011t231921-002.tiff",
                master_xml: "/long/path/20201011t231921-002.xml",
                secondary_tiff: "/long/path/20201023t231921-002.tiff",
                secondary_xml: "/long/path/20201023t231921-002.xml",
              },
            ],
          },
          {
            subswath: "IW2",
            pairs: [
              {
                master_tiff: "/long/path/iw2_m.tiff",
                master_xml: "/long/path/iw2_m.xml",
                secondary_tiff: "/long/path/iw2_s.tiff",
                secondary_xml: "/long/path/iw2_s.xml",
              },
            ],
          },
        ],
      },
    }),
  );
  fireEvent.click(view.getByTestId("insar-inspector-tab-params"));
  assert.ok(view.getAllByText("Ref TIFF").length >= 1);
  assert.ok(view.getAllByText("Ref XML").length >= 1);
  assert.ok(view.getAllByText("Sec TIFF").length >= 1);
  assert.ok(view.getAllByText("Sec XML").length >= 1);
  assert.equal(
    view.getByTestId("insar-subswath-IW1-pair-0-master_tiff").getAttribute("title"),
    "/long/path/20201011t231921-002.tiff",
  );
});

test("SOP-01 loaded local results show localLoadedNoLiveLog when live logs are empty (P2-2)", async () => {
  setCurrentLocale("en");
  const sop01 = BUILTIN_RECIPES.find((r) => r.recipe_id === "sop_01_local_dinsar")!;
  const manifest: InsarProjectManifest = {
    schema_version: 1,
    project_id: "proj_p2_2",
    name: "Loaded Local SOP01",
    root_dir: "/tmp/proj-p2-2",
    created_at: "2026-12-23T00:00:00Z",
    updated_at: "2026-12-23T00:00:00Z",
    active_recipe_id: "sop_01_local_dinsar",
    active_l2_engine: "rust_local",
    local_burst_inputs: null,
    param_overrides: {},
    runs: [],
  };
  const insp: InsarProjectInspection = {
    manifest,
    recipe: sop01,
    available_recipes: BUILTIN_RECIPES,
    assets: {
      project_root: manifest.root_dir,
      scanned_at: "2026-12-23T00:00:00Z",
      buckets: [],
      total_entries_scanned: 0,
      truncated: false,
    },
    qc_reports: sop01.nodes.map((n) => ({
      node_id: n.node_id,
      layer: n.layer,
      status: n.node_id === "l2_local_coreg_ifg" ? "pass" : "pending",
      stale_due_to_override: false,
      metrics: {},
      warnings: [],
      evidence_paths: [],
    })),
    effective_params: {},
  };
  setInsarProjectTestAdapterForTests({
    listProjects: async () => [
      {
        project_id: manifest.project_id,
        name: manifest.name,
        root_dir: manifest.root_dir,
        updated_at: manifest.updated_at,
        exists_on_disk: true,
      },
    ],
    openProject: async () => manifest,
    inspectProject: async () => insp,
  });
  const view = render(
    React.createElement(InsarProcessingPage, {
      scenes: [],
      initialViewMode: "workbench",
    }),
  );
  const logToggle = await waitFor(() => view.getByTestId("insar-log-drawer-toggle-btn"));
  fireEvent.click(logToggle);
  await waitFor(() => {
    assert.equal(
      view.getByTestId("insar-log-drawer-empty").textContent?.trim(),
      "Local results loaded (no live log in this session)",
    );
  });
  setInsarProjectTestAdapterForTests(null);
});

test("Round-1 SOP-02: deferred DEM/nested picker isolation, in-flight save dirty retention, collapse toggle, pair-prefixed warnings, and no [object Object]", async () => {
  setCurrentLocale("en");
  const { registerTestDesktopShellBridge, clearTestDesktopShellBridge } = await import(
    "@/lib/desktopShellBridge"
  );
  const sop02 = BUILTIN_RECIPES.find((r) => r.recipe_id === "sop_02_local_sbas")!;
  const poolNode = sop02.nodes.find((n) => n.node_id === "l1_rslc_pool")!;
  const stackNode = sop02.nodes.find((n) => n.node_id === "l2_local_ifg_stack")!;
  const win = window as unknown as { __TAURI_INTERNALS__?: Record<string, unknown> };
  const prevTauri = win.__TAURI_INTERNALS__;
  const resolvers: Array<(val: string | null) => void> = [];
  win.__TAURI_INTERNALS__ = {
    invoke: async (cmd: string) => {
      if (cmd !== "plugin:dialog|open") return null;
      return new Promise<string | null>((resolve) => {
        resolvers.push(resolve);
      });
    },
  };
  registerTestDesktopShellBridge({ kind: "tauri" } as Parameters<
    typeof registerTestDesktopShellBridge
  >[0]);

  try {
    let resolveSaveA!: (ok: boolean) => void;
    const baseSbas: LocalSbasStackInputs = {
      epochs: [
        {
          date: "20201011",
          tiff_path: "",
          xml_path: "",
          subswaths: [
            { subswath: "IW2", bursts: [{ tiff_path: "/d/e1_iw2.tiff", xml_path: "/d/e1_iw2.xml" }] },
            { subswath: "IW3", bursts: [{ tiff_path: "/d/e1_iw3.tiff", xml_path: "/d/e1_iw3.xml" }] },
          ],
        },
        {
          date: "20201104",
          tiff_path: "",
          xml_path: "",
          subswaths: [
            { subswath: "IW2", bursts: [{ tiff_path: "/d/e2_iw2.tiff", xml_path: "/d/e2_iw2.xml" }] },
            { subswath: "IW3", bursts: [{ tiff_path: "/d/e2_iw3.tiff", xml_path: "/d/e2_iw3.xml" }] },
          ],
        },
      ],
      dem_path: "/d/dem_v1.tif",
    };

    const view = render(
      React.createElement(InsarNodeInspector, {
        projectId: "proj_sbas_r1_a",
        recipe: sop02,
        node: poolNode,
        activeL2Engine: "rust_local",
        qcReport: null,
        isStale: false,
        paramOverrides: {},
        effectiveParams: {},
        onUpdateParam: () => undefined,
        onResetSopDefaults: () => undefined,
        onSwitchToHyp3Cloud: () => undefined,
        onOpenClassicStep: () => undefined,
        onUpdateLocalSbasInputs: async () =>
          new Promise<boolean>((resolve) => {
            resolveSaveA = resolve;
          }),
        localSbasInputs: baseSbas,
      }),
    );

    // (c) Populated multi-subswath panel starts expanded AND can be collapsed.
    assert.ok(view.getByTestId("insar-sbas-epoch-0-subswaths-panel"));
    fireEvent.click(view.getByTestId("insar-sbas-epoch-0-subswaths-toggle"));
    assert.equal(view.queryByTestId("insar-sbas-epoch-0-subswaths-panel"), null);
    fireEvent.click(view.getByTestId("insar-sbas-epoch-0-subswaths-toggle"));
    assert.ok(view.getByTestId("insar-sbas-epoch-0-subswaths-panel"));

    // (b) Save A in flight -> edit B -> resolve A -> refresh with A -> edit B stays dirty.
    fireEvent.change(view.getByTestId("insar-sbas-dem-input"), {
      target: { value: "/d/dem_save_a.tif" },
    });
    fireEvent.blur(view.getByTestId("insar-sbas-dem-input"));
    fireEvent.change(view.getByTestId("insar-sbas-dem-input"), {
      target: { value: "/d/dem_edit_b.tif" },
    });
    resolveSaveA(true);
    await Promise.resolve();
    await Promise.resolve();
    view.rerender(
      React.createElement(InsarNodeInspector, {
        projectId: "proj_sbas_r1_a",
        recipe: sop02,
        node: poolNode,
        activeL2Engine: "rust_local",
        qcReport: null,
        isStale: false,
        paramOverrides: {},
        effectiveParams: {},
        onUpdateParam: () => undefined,
        onResetSopDefaults: () => undefined,
        onSwitchToHyp3Cloud: () => undefined,
        onOpenClassicStep: () => undefined,
        onUpdateLocalSbasInputs: async () => true,
        localSbasInputs: { ...baseSbas, dem_path: "/d/dem_save_a.tif" },
      }),
    );
    assert.equal(
      (view.getByTestId("insar-sbas-dem-input") as HTMLInputElement).value,
      "/d/dem_edit_b.tif",
    );

    // (a) Launch DEM picker and nested picker concurrently; earlier picker & post-switch picker are discarded.
    fireEvent.click(view.getByTestId("insar-sbas-dem-browse-btn"));
    await waitFor(() => assert.equal(resolvers.length, 1));
    fireEvent.click(view.getByTestId("insar-sbas-epoch-0-sw-IW2-burst-0-browse-tiff_path"));
    await waitFor(() => assert.equal(resolvers.length, 2));
    resolvers[0]("/d/STALE_CONCURRENT_DEM.tif");
    await Promise.resolve();
    await Promise.resolve();
    assert.equal(
      (view.getByTestId("insar-sbas-dem-input") as HTMLInputElement).value,
      "/d/dem_edit_b.tif",
      "concurrent later picker launch must cancel earlier DEM picker",
    );

    view.rerender(
      React.createElement(InsarNodeInspector, {
        projectId: "proj_sbas_r1_b",
        recipe: sop02,
        node: poolNode,
        activeL2Engine: "rust_local",
        qcReport: null,
        isStale: false,
        paramOverrides: {},
        effectiveParams: {},
        onUpdateParam: () => undefined,
        onResetSopDefaults: () => undefined,
        onSwitchToHyp3Cloud: () => undefined,
        onOpenClassicStep: () => undefined,
        onUpdateLocalSbasInputs: async () => true,
        localSbasInputs: { epochs: [], dem_path: "/d/proj_b_dem.tif" },
      }),
    );
    resolvers[1]("/d/STALE_PROJ_A_NESTED.tiff");
    await Promise.resolve();
    await Promise.resolve();
    assert.equal(
      (view.getByTestId("insar-sbas-dem-input") as HTMLInputElement).value,
      "/d/proj_b_dem.tif",
      "switching project must discard deferred nested picker result",
    );

    // (d) Pair-prefixed warning localization + no duplicate seam rows + no [object Object] + completed_pairs localized.
    view.rerender(
      React.createElement(InsarNodeInspector, {
        projectId: "proj_sbas_r1_qc",
        recipe: sop02,
        node: stackNode,
        activeL2Engine: "rust_local",
        qcReport: {
          node_id: "l2_local_ifg_stack",
          layer: "L2",
          status: "warn",
          stale_due_to_override: false,
          metrics: {
            subswaths: ["IW2", "IW3"],
            max_seam_residual_rad: 0.41,
            low_overlap_warning_pairs: 1,
            max_post_merge_rewrap_rmse_rad: 0.39,
            completed_pairs: 12,
            resumed_pairs: 3,
            sbas_network: { epochs: [], pairs: [] },
            target_grid: { width: 100, height: 100 },
          },
          warnings: [
            "20210115_20210304: SUBSWATH_SEAM_RESIDUAL_HIGH",
            "SBAS_STACK_SEAM_RESIDUAL_HIGH",
          ],
          evidence_paths: [],
        },
        isStale: false,
        paramOverrides: {},
        effectiveParams: {},
        onUpdateParam: () => undefined,
        onResetSopDefaults: () => undefined,
        onSwitchToHyp3Cloud: () => undefined,
        onOpenClassicStep: () => undefined,
      }),
    );
    fireEvent.click(view.getByTestId("insar-inspector-tab-qc"));
    await waitFor(() => assert.ok(view.getByTestId("insar-qc-sbas-subswath-summary")));
    const txt = view.container.textContent ?? "";
    assert.ok(txt.includes("20210115→20210304: High subswath seam residual"), txt);
    assert.ok(!txt.includes("SUBSWATH_SEAM_RESIDUAL_HIGH"), "raw warning code must not leak");
    assert.ok(!txt.includes("[object Object]"), "nested objects must be filtered from QC table");
    assert.ok(txt.includes("Completed pairs"), "completed_pairs must be localized");
    assert.ok(txt.includes("Resumed pairs"), "resumed_pairs must be localized");
    assert.equal(view.queryByTestId("insar-qc-metric-max_seam_residual_rad"), null);
    assert.equal(view.queryByTestId("insar-qc-metric-low_overlap_warning_pairs"), null);
    assert.equal(view.queryByTestId("insar-qc-metric-max_post_merge_rewrap_rmse_rad"), null);
  } finally {
    clearTestDesktopShellBridge();
    if (prevTauri === undefined) {
      delete win.__TAURI_INTERNALS__;
    } else {
      win.__TAURI_INTERNALS__ = prevTauri;
    }
  }
});

test("Round-1 Live QA #1: clicking insar-viewport-push-to-map-btn on SOP-02 MintPy view succeeds without TypeError", async () => {
  setCurrentLocale("en");
  const baseSop02 = BUILTIN_RECIPES.find((r) => r.recipe_id === "sop_02_local_sbas")!;
  const sop02: InsarSopRecipe = {
    ...baseSop02,
    nodes: [
      ...baseSop02.nodes,
      {
        node_id: "post_process",
        layer: "L3",
        order: 90,
        label_key: "panels.insarPipeline.nodePostProcess",
        locked_params: [],
        default_params: {},
        upstream_node_ids: ["l2_local_ifg_stack"],
        affected_param_keys: [],
      },
    ],
  };
  const wsDir = "/tmp/xiongba_iw23_ws";
  const manifest: InsarProjectManifest = {
    schema_version: 1,
    project_id: "proj_push_r1",
    name: "Xiongba IW23",
    root_dir: wsDir,
    created_at: "2026-12-23T00:00:00Z",
    updated_at: "2026-12-23T00:00:00Z",
    active_recipe_id: "sop_02_local_sbas",
    active_l2_engine: "rust_local",
    linked_mintpy_workspace_dir: wsDir,
    param_overrides: {},
    runs: [
      {
        run_id: "run_1",
        status: "completed",
        created_at: "2026-12-23T00:00:00Z",
        finished_at: "2026-12-23T00:05:00Z",
        workspace_dir: wsDir,
        recipe_id: "sop_02_local_sbas",
        l2_engine: "rust_local",
        param_overrides: {},
        metrics: { valid_sampled_pixels: 50386 },
      },
    ],
  };
  const insp: InsarProjectInspection = {
    manifest,
    recipe: sop02,
    available_recipes: BUILTIN_RECIPES,
    assets: {
      project_root: wsDir,
      scanned_at: "2026-12-23T00:00:00Z",
      buckets: [],
      total_entries_scanned: 0,
      truncated: false,
    },
    qc_reports: sop02.nodes.map((n) => ({
      node_id: n.node_id,
      layer: n.layer,
      status: n.layer === "L3" ? "pass" : "pending",
      stale_due_to_override: false,
      metrics: {},
      warnings: [],
      evidence_paths: [],
    })),
    effective_params: {},
  };
  let pushedTitle: string | null = null;
  let pushedSourceKind: string | null = null;
  let pushedUnit: string | null = null;
  setInsarProjectTestAdapterForTests({
    listProjects: async () => [
      {
        project_id: manifest.project_id,
        name: manifest.name,
        root_dir: manifest.root_dir,
        updated_at: manifest.updated_at,
        exists_on_disk: true,
      },
    ],
    openProject: async () => manifest,
    inspectProject: async () => insp,
  });
  setInsarMintpyTestAdapterForTests({
    getRunStatus: async () => ({
      workspace_dir: wsDir,
      state: "completed",
      current_step: "post_process",
      progress_pct: 100,
      logs_tail: [],
      steps: [],
      mode_quality: null,
    }),
    queryResult: async () => ({
      ok: true,
      preview_png_data_url: "data:image/png;base64,iVBORw0KGgo=",
      map_overlay_png_data_url: "data:image/png;base64,iVBORw0KGgo=",
      map_overlay_bounds_latlon: [31.0, 98.0, 32.0, 99.0],
      bounds_latlon: [31.0, 98.0, 32.0, 99.0],
      map_overlay_vabs_mm_yr: 50,
      stats: {
        min_mm_yr: -120,
        max_mm_yr: 20,
        mean_mm_yr: -2,
        p98_abs_mm_yr: 50,
        valid_sampled_pixels: 50386,
      },
      dates: ["20201011", "20201104"],
      attrs: {},
      mode_quality: null,
    }),
  });
  const unhandled: unknown[] = [];
  const onUnhandled = (reason: unknown) => {
    unhandled.push(reason);
  };
  process.on("unhandledRejection", onUnhandled);
  try {
    const view = render(
      React.createElement(InsarProcessingPage, {
        scenes: [],
        initialViewMode: "workbench",
        onPushToMap: (layer) => {
          pushedTitle = layer.title;
          pushedSourceKind = layer.provenance.sourceKind;
          pushedUnit = layer.unit;
        },
      }),
    );
    const l3Node = await waitFor(() => view.getByTestId("insar-pipeline-node-post_process"));
    fireEvent.click(l3Node);
    const btn = await waitFor(() => view.getByTestId("insar-viewport-push-to-map-btn"));
    fireEvent.click(btn);
    await waitFor(() => {
      assert.ok(pushedTitle !== null, "onPushToMap must be called after clicking Push to Map");
    });
    assert.equal(pushedSourceKind, "local_rust_sbas");
    assert.equal(pushedUnit, "mm/yr");
    assert.equal(unhandled.length, 0, `unexpected unhandledRejection: ${String(unhandled[0])}`);
  } finally {
    process.off("unhandledRejection", onUnhandled);
    setInsarProjectTestAdapterForTests(null);
    setInsarMintpyTestAdapterForTests(null);
  }
});

test("Round-2 SOP-02: blank row retained on DEM save/refresh (R2-3), external reorder cancels picker (R2-4), and ESD_LOW_CONFIDENCE_SKIPPED localized (R2-9)", async () => {
  setCurrentLocale("en");
  const { registerTestDesktopShellBridge, clearTestDesktopShellBridge } = await import(
    "@/lib/desktopShellBridge"
  );
  const win = window as unknown as { __TAURI_INTERNALS__?: Record<string, unknown> };
  const prevTauri = win.__TAURI_INTERNALS__;
  const resolvers: Array<(val: string | null) => void> = [];
  win.__TAURI_INTERNALS__ = {
    invoke: async (cmd: string) => {
      if (cmd !== "plugin:dialog|open") return null;
      return new Promise<string | null>((resolve) => {
        resolvers.push(resolve);
      });
    },
  };
  registerTestDesktopShellBridge({ kind: "tauri" } as Parameters<
    typeof registerTestDesktopShellBridge
  >[0]);

  try {
    const sop02 = BUILTIN_RECIPES.find((r) => r.recipe_id === "sop_02_local_sbas")!;
    const poolNode = sop02.nodes.find((n) => n.node_id === "l1_rslc_pool")!;
    const stackNode = sop02.nodes.find((n) => n.node_id === "l2_local_ifg_stack")!;
    const initial: LocalSbasStackInputs = {
      epochs: [
        { date: "20201011", tiff_path: "/d/e1.tiff", xml_path: "/d/e1.xml", eof_path: null },
        { date: "20201104", tiff_path: "/d/e2.tiff", xml_path: "/d/e2.xml", eof_path: null },
      ],
      dem_path: "/d/dem1.tif",
    };

    // (R2-3) Add blank epoch -> save DEM -> same-project refresh retains blank epoch.
    const view = render(
      React.createElement(InsarNodeInspector, {
        projectId: "proj_r2_3",
        recipe: sop02,
        node: poolNode,
        activeL2Engine: "rust_local",
        qcReport: null,
        isStale: false,
        paramOverrides: {},
        effectiveParams: {},
        onUpdateParam: () => undefined,
        onResetSopDefaults: () => undefined,
        onSwitchToHyp3Cloud: () => undefined,
        onOpenClassicStep: () => undefined,
        onUpdateLocalSbasInputs: async () => true,
        localSbasInputs: initial,
      }),
    );
    fireEvent.click(view.getByTestId("insar-sbas-add-epoch-btn"));
    assert.ok(view.getByTestId("insar-sbas-epoch-2"));
    fireEvent.change(view.getByTestId("insar-sbas-dem-input"), {
      target: { value: "/d/dem2.tif" },
    });
    fireEvent.blur(view.getByTestId("insar-sbas-dem-input"));
    await Promise.resolve();
    await Promise.resolve();
    view.rerender(
      React.createElement(InsarNodeInspector, {
        projectId: "proj_r2_3",
        recipe: sop02,
        node: poolNode,
        activeL2Engine: "rust_local",
        qcReport: null,
        isStale: false,
        paramOverrides: {},
        effectiveParams: {},
        onUpdateParam: () => undefined,
        onResetSopDefaults: () => undefined,
        onSwitchToHyp3Cloud: () => undefined,
        onOpenClassicStep: () => undefined,
        onUpdateLocalSbasInputs: async () => true,
        localSbasInputs: { ...initial, dem_path: "/d/dem2.tif" },
      }),
    );
    assert.ok(
      view.getByTestId("insar-sbas-epoch-2"),
      "R2-3: unsaved blank epoch row must survive DEM save and same-project refresh",
    );

    // (R2-4) Clean project -> open picker on epoch 0 -> external refresh reorders epochs -> picker discarded.
    view.rerender(
      React.createElement(InsarNodeInspector, {
        projectId: "proj_r2_4",
        recipe: sop02,
        node: poolNode,
        activeL2Engine: "rust_local",
        qcReport: null,
        isStale: false,
        paramOverrides: {},
        effectiveParams: {},
        onUpdateParam: () => undefined,
        onResetSopDefaults: () => undefined,
        onSwitchToHyp3Cloud: () => undefined,
        onOpenClassicStep: () => undefined,
        onUpdateLocalSbasInputs: async () => true,
        localSbasInputs: initial,
      }),
    );
    const epoch0Row = view.getByTestId("insar-sbas-epoch-0");
    const browseBtns = Array.from(epoch0Row.querySelectorAll("button")).filter((b) =>
      /Browse|浏览|参照/i.test(b.textContent ?? ""),
    );
    assert.ok(browseBtns.length >= 1, "expected browse button on epoch 0");
    fireEvent.click(browseBtns[0]);
    await waitFor(() => assert.equal(resolvers.length, 1));
    // External refresh swaps epoch order before picker resolves!
    const reordered: LocalSbasStackInputs = {
      epochs: [initial.epochs[1], initial.epochs[0]],
      dem_path: "/d/dem1.tif",
    };
    view.rerender(
      React.createElement(InsarNodeInspector, {
        projectId: "proj_r2_4",
        recipe: sop02,
        node: poolNode,
        activeL2Engine: "rust_local",
        qcReport: null,
        isStale: false,
        paramOverrides: {},
        effectiveParams: {},
        onUpdateParam: () => undefined,
        onResetSopDefaults: () => undefined,
        onSwitchToHyp3Cloud: () => undefined,
        onOpenClassicStep: () => undefined,
        onUpdateLocalSbasInputs: async () => true,
        localSbasInputs: reordered,
      }),
    );
    resolvers[0]("/d/STALE_PRE_REORDER.tiff");
    await Promise.resolve();
    await Promise.resolve();
    assert.equal(
      (view.getByTestId("insar-sbas-epoch-0-tiff_path") as HTMLInputElement).value,
      "/d/e2.tiff",
      "R2-4: external same-project refresh must discard in-flight pre-refresh picker",
    );

    // (R2-9) ESD_LOW_CONFIDENCE_SKIPPED is localized cleanly in QC warning pills.
    view.rerender(
      React.createElement(InsarNodeInspector, {
        projectId: "proj_r2_9",
        recipe: sop02,
        node: stackNode,
        activeL2Engine: "rust_local",
        qcReport: {
          node_id: "l2_local_ifg_stack",
          layer: "L2",
          status: "warn",
          stale_due_to_override: false,
          metrics: {},
          warnings: ["20201011_20201104: ESD_LOW_CONFIDENCE_SKIPPED"],
          evidence_paths: [],
        },
        isStale: false,
        paramOverrides: {},
        effectiveParams: {},
        onUpdateParam: () => undefined,
        onResetSopDefaults: () => undefined,
        onSwitchToHyp3Cloud: () => undefined,
        onOpenClassicStep: () => undefined,
      }),
    );
    fireEvent.click(view.getByTestId("insar-inspector-tab-qc"));
    await waitFor(() => {
      const txt = view.container.textContent ?? "";
      assert.ok(txt.includes("ESD skipped safely due to low overlap confidence"), txt);
      assert.ok(!txt.includes("ESD_LOW_CONFIDENCE_SKIPPED"), "raw ESD warning code must not leak");
    });
  } finally {
    clearTestDesktopShellBridge();
    if (prevTauri === undefined) {
      delete win.__TAURI_INTERNALS__;
    } else {
      win.__TAURI_INTERNALS__ = prevTauri;
    }
  }
});

test("Scientific upgrades: colormap switcher, denoise/scale controls, info_notes strip, honest ESD row, and localized contract version", async () => {
  setCurrentLocale("en");
  const { InsarVelocityColorbar } = await import("./InsarVelocityColorbar");
  const { InsarSyncedViewport } = await import("./InsarSyncedViewport");

  // (1) Colormap switcher: turbo_r default -> jet_r -> rdbu_r syncs gradient + caption
  const displayPatches: Array<Record<string, unknown>> = [];
  const cbView = render(
    React.createElement(InsarSyncedViewport, {
      activeNodeId: "post_process",
      activeRecipeId: "sop_02_local_sbas",
      compareMode: false,
      runs: [],
      selectedCompareRunIds: [],
      scenes: [],
      pairingNetwork: null,
      linkedStack: null,
      jobsPanelNode: null,
      hasResults: true,
      resultMeta: "Test",
      overviewPreviewDataUrl: "data:image/png;base64,AAAA",
      overviewStats: {
        min_mm_yr: -15,
        max_mm_yr: 18,
        p95_abs_mm_yr: 14,
        p98_abs_mm_yr: 14,
        full_valid_pixels: 850000,
        valid_sampled_pixels: 42000,
      },
      velocityColormap: "roma",
      velocityMinSpatialCoh: 0.4,
      velocityVabsOverride: null,
      onChangeVelocityDisplay: (p) => displayPatches.push(p as Record<string, unknown>),
      logs: [],
      workspaceDir: "/tmp/ws",
      onOpenClassicStep: () => undefined,
    }),
  );
  assert.equal(
    cbView.getByTestId("insar-viewport-velocity-colorbar").getAttribute("data-colormap"),
    "roma",
  );
  assert.ok((cbView.container.textContent ?? "").includes("850,000"));
  assert.ok((cbView.container.textContent ?? "").includes("Red: Subsidence / away"));
  fireEvent.click(cbView.getByTestId("insar-viewport-cmap-trigger"));
  fireEvent.click(cbView.getByTestId("insar-viewport-cmap-option-roma"));
  fireEvent.click(cbView.getByTestId("insar-viewport-cmap-trigger"));
  fireEvent.click(cbView.getByTestId("insar-viewport-cmap-option-vik_r"));
  fireEvent.click(cbView.getByTestId("insar-viewport-filter-0.55"));
  fireEvent.click(cbView.getByTestId("insar-viewport-stretch-mode-symmetric"));
  assert.deepEqual(displayPatches, [
    { colormap: "roma" },
    { colormap: "vik_r" },
    { minSpatialCoh: 0.55 },
    { stretchMode: "symmetric", vabsOverrideMmYr: 14, vminOverrideMmYr: null, vmaxOverrideMmYr: null },
  ]);
  cbView.rerender(React.createElement(InsarVelocityColorbar, { vabs: 20, colormap: "vik_r" }));
  assert.equal(
    cbView.getByTestId("insar-velocity-colorbar").getAttribute("data-colormap"),
    "vik_r",
  );
  assert.ok((cbView.container.textContent ?? "").includes("Red: Subsidence / away"));

  // (2) Collapsed info_notes strip + honest ESD not-triggered vs applied + localized mode_quality_contract_version
  const sop02 = BUILTIN_RECIPES.find((r) => r.recipe_id === "sop_02_local_sbas")!;
  const stackNode = sop02.nodes.find((n) => n.node_id === "l2_local_ifg_stack")!;
  const postNode: InsarSopRecipe["nodes"][number] = {
    node_id: "post_process",
    layer: "L3",
    order: 90,
    label_key: "panels.insarPipeline.nodePostProcess",
    locked_params: ["mode_quality_contract_version"],
    default_params: { mode_quality_contract_version: 2 },
    upstream_node_ids: ["l2_local_ifg_stack"],
    affected_param_keys: [],
  };

  const qcView = render(
    React.createElement(InsarNodeInspector, {
      projectId: "proj_upg",
      recipe: sop02,
      node: stackNode,
      activeL2Engine: "rust_local",
      qcReport: {
        node_id: "l2_local_ifg_stack",
        layer: "L2",
        status: "pass",
        stale_due_to_override: false,
        metrics: {
          subswaths: ["IW2", "IW3"],
          pair_count: 17,
          low_overlap_warning_pairs: 3,
          esd_eligible: false,
          esd_applied_pairs: 0,
        },
        warnings: [],
        info_notes: ["SBAS_STACK_LOW_OVERLAP_PAIRS"],
        evidence_paths: [],
      },
      isStale: false,
      paramOverrides: {},
      effectiveParams: {},
      onUpdateParam: () => undefined,
      onResetSopDefaults: () => undefined,
      onSwitchToHyp3Cloud: () => undefined,
      onOpenClassicStep: () => undefined,
    }),
  );
  fireEvent.click(qcView.getByTestId("insar-inspector-tab-qc"));
  const infoStrip = await waitFor(() => qcView.getByTestId("insar-inspector-qc-info-notes"));
  assert.equal((infoStrip as HTMLDetailsElement).open, false, "info_notes must default collapsed");
  assert.equal(qcView.queryByTestId("insar-inspector-qc-warnings"), null);
  assert.ok(
    (qcView.getByTestId("insar-qc-sbas-esd-status").textContent ?? "").includes("Not triggered"),
  );

  // ESD applied case
  qcView.rerender(
    React.createElement(InsarNodeInspector, {
      projectId: "proj_upg",
      recipe: sop02,
      node: stackNode,
      activeL2Engine: "rust_local",
      qcReport: {
        node_id: "l2_local_ifg_stack",
        layer: "L2",
        status: "pass",
        stale_due_to_override: false,
        metrics: {
          subswaths: ["IW2", "IW3"],
          pair_count: 5,
          esd_eligible: true,
          esd_applied_pairs: 3,
          esd_median_offset_px: 0.0025,
          esd_median_coherence: 0.68,
        },
        warnings: [],
        evidence_paths: [],
      },
      isStale: false,
      paramOverrides: {},
      effectiveParams: {},
      onUpdateParam: () => undefined,
      onResetSopDefaults: () => undefined,
      onSwitchToHyp3Cloud: () => undefined,
      onOpenClassicStep: () => undefined,
    }),
  );
  const esdTxt = qcView.getByTestId("insar-qc-sbas-esd-status").textContent ?? "";
  assert.ok(esdTxt.includes("3/5"), esdTxt);
  assert.ok(esdTxt.includes("+0.0025"), esdTxt);
  assert.ok(esdTxt.includes("0.68"), esdTxt);

  // Localized mode_quality_contract_version (no raw snake_case)
  qcView.rerender(
    React.createElement(InsarNodeInspector, {
      projectId: "proj_upg",
      recipe: sop02,
      node: postNode,
      activeL2Engine: "rust_local",
      qcReport: null,
      isStale: false,
      paramOverrides: {},
      effectiveParams: { mode_quality_contract_version: 2 },
      onUpdateParam: () => undefined,
      onResetSopDefaults: () => undefined,
      onSwitchToHyp3Cloud: () => undefined,
      onOpenClassicStep: () => undefined,
    }),
  );
  fireEvent.click(qcView.getByTestId("insar-inspector-tab-params"));
  const pTxt = qcView.container.textContent ?? "";
  assert.ok(pTxt.includes("QC Contract Version"), pTxt);
  assert.ok(!pTxt.includes("mode_quality_contract_version"), "raw snake_case must not leak");
});

test("Carbon R1 + Codex R1: local burst rdbu_r sign parity, compare legacy default, true P95 floor, fail-closed RISK badge, and 4 ESD states", async () => {
  setCurrentLocale("en");
  const { buildInsarMapOverlayFromLocalBurst } = await import("@/lib/insarMapOverlay");
  const { InsarRunCompareView } = await import("./InsarRunCompareView");
  const { InsarModeQualityCard } = await import("./InsarModeQualityCard");
  const { InsarSyncedViewport } = await import("./InsarSyncedViewport");

  // (1) Carbon Blocker-1: local burst LOS overlay MUST explicitly use rdbu_r!
  const localOv = buildInsarMapOverlayFromLocalBurst({
    projectId: "p_local",
    title: "Local Pair",
    workspaceDir: "/tmp/local",
    pngDataUrl: "data:image/png;base64,AAAA",
    wgs84Bbox: [98.0, 31.0, 99.0, 32.0],
    layerKind: "los_displacement",
    p98AbsMm: 20,
  });
  assert.equal(localOv?.colormap, "roma");

  // (2) Codex M1: legacy run snapshot without colormap defaults to rdbu_r in RunCompareView!
  const cmpView = render(
    React.createElement(InsarRunCompareView, {
      runs: [
        {
          run_id: "r_legacy",
          recipe_id: "sop_02_local_sbas",
          l2_engine: "rust_local",
          created_at: "2026-12-20T00:00:00Z",
          final_state: "completed",
          param_overrides_snapshot: {},
          metrics: { p98_abs_mm_yr: 18 },
          preview_png_data_url: "data:image/png;base64,AAAA",
        },
        {
          run_id: "r_turbo",
          recipe_id: "sop_02_local_sbas",
          l2_engine: "rust_local",
          created_at: "2026-12-25T00:00:00Z",
          final_state: "completed",
          param_overrides_snapshot: {},
          metrics: { p98_abs_mm_yr: 18, colormap: "turbo_r" },
          preview_png_data_url: "data:image/png;base64,AAAA",
        },
      ],
      selectedRunIds: ["r_legacy", "r_turbo"],
    }),
  );
  assert.equal(
    cmpView.getByTestId("insar-run-compare-colorbar-r_legacy").getAttribute("data-colormap"),
    "vik_r",
  );
  assert.equal(
    cmpView.getByTestId("insar-run-compare-colorbar-r_turbo").getAttribute("data-colormap"),
    "roma",
  );

  // (3) Carbon Minor-1: missing stable_rms MUST keep RISK badge (not calm unverified-ROI info)!
  const mqView = render(
    React.createElement(InsarModeQualityCard, {
      verdict: {
        contract_version: 2,
        schema_version: 2,
        base_mode: "no",
        corrected_mode: "height_correlation",
        mode: "height_correlation",
        comparison_scope: "no_vs_corrected_mintpy_products",
        status: "RISK",
        verdict_id: "v1",
        provenance: {},
        reasons: [
          {
            code: "SIGNAL_RETENTION_UNVERIFIED",
            severity: "RISK",
            message: "no ROI",
          },
        ],
        metrics: {
          valid_pixels: { retention_ratio: 0.95 },
        },
        thresholds: {},
        inputs: {},
      },
    }),
  );
  assert.ok((mqView.getByTestId("insar-mode-quality-badge").textContent ?? "").includes("RISK"));

  // (4) Codex m2: KPI shows true P95 (2.00 mm/yr) while colorbar safely uses display_vabs_mm_yr (10).
  const vpView = render(
    React.createElement(InsarSyncedViewport, {
      activeNodeId: "post_process",
      activeRecipeId: "sop_02_local_sbas",
      compareMode: false,
      runs: [],
      selectedCompareRunIds: [],
      scenes: [],
      pairingNetwork: null,
      linkedStack: null,
      jobsPanelNode: null,
      hasResults: true,
      resultMeta: "Low motion",
      overviewPreviewDataUrl: "data:image/png;base64,AAAA",
      overviewStats: {
        min_mm_yr: -2.0,
        max_mm_yr: 2.0,
        p95_abs_mm_yr: 2.0,
        display_vabs_mm_yr: 10.0,
        p98_abs_mm_yr: 10.0,
        full_valid_pixels: 1200,
      },
      logs: [],
      workspaceDir: "/tmp/ws",
      onOpenClassicStep: () => undefined,
    }),
  );
  assert.equal(
    vpView.getByTestId("insar-viewport-velocity-colorbar").getAttribute("data-vabs"),
    "10",
  );
  assert.ok((vpView.container.textContent ?? "").includes("2.00 mm/yr"));

  // (5) Carbon Major-2 / Codex m1: ESD manually disabled & legacy cache without ESD metadata.
  const sop02 = BUILTIN_RECIPES.find((r) => r.recipe_id === "sop_02_local_sbas")!;
  const stackNode = sop02.nodes.find((n) => n.node_id === "l2_local_ifg_stack")!;
  const esdView = render(
    React.createElement(InsarNodeInspector, {
      projectId: "p_esd",
      recipe: sop02,
      node: stackNode,
      activeL2Engine: "rust_local",
      qcReport: {
        node_id: "l2_local_ifg_stack",
        layer: "L2",
        status: "pass",
        stale_due_to_override: false,
        metrics: {
          subswaths: ["IW2", "IW3"],
          pair_count: 5,
          esd_eligible: true,
          esd_enabled: false,
          esd_metadata_present: true,
          esd_applied_pairs: 0,
        },
        warnings: [],
        evidence_paths: [],
      },
      isStale: false,
      paramOverrides: {},
      effectiveParams: {},
      onUpdateParam: () => undefined,
      onResetSopDefaults: () => undefined,
      onSwitchToHyp3Cloud: () => undefined,
      onOpenClassicStep: () => undefined,
    }),
  );
  fireEvent.click(esdView.getByTestId("insar-inspector-tab-qc"));
  assert.ok(
    (esdView.getByTestId("insar-qc-sbas-esd-status").textContent ?? "").includes(
      "Disabled manually",
    ),
  );
  esdView.rerender(
    React.createElement(InsarNodeInspector, {
      projectId: "p_esd",
      recipe: sop02,
      node: stackNode,
      activeL2Engine: "rust_local",
      qcReport: {
        node_id: "l2_local_ifg_stack",
        layer: "L2",
        status: "pass",
        stale_due_to_override: false,
        metrics: {
          subswaths: ["IW2", "IW3"],
          pair_count: 5,
          esd_eligible: false,
          esd_metadata_present: false,
          esd_applied_pairs: 0,
        },
        warnings: [],
        evidence_paths: [],
      },
      isStale: false,
      paramOverrides: {},
      effectiveParams: {},
      onUpdateParam: () => undefined,
      onResetSopDefaults: () => undefined,
      onSwitchToHyp3Cloud: () => undefined,
      onOpenClassicStep: () => undefined,
    }),
  );
  assert.ok(
    (esdView.getByTestId("insar-qc-sbas-esd-status").textContent ?? "").includes("Legacy cache"),
  );

  // Codex R3-3 / Carbon Minor-R3-1: eligible legacy SBAS resume with all-None esd_qc
  // (esd_eligible=true, esd_metadata_present=false, esd_applied_pairs=0) MUST render Legacy cache.
  esdView.rerender(
    React.createElement(InsarNodeInspector, {
      projectId: "p_esd_legacy_elig",
      recipe: sop02,
      node: stackNode,
      activeL2Engine: "rust_local",
      qcReport: {
        node_id: "l2_local_ifg_stack",
        layer: "L2",
        status: "pass",
        stale_due_to_override: false,
        metrics: {
          subswaths: ["IW2", "IW3"],
          pair_count: 5,
          esd_eligible: true,
          esd_enabled: true,
          esd_metadata_present: false,
          esd_applied_pairs: 0,
        },
        warnings: [],
        evidence_paths: [],
      },
      isStale: false,
      paramOverrides: {},
      effectiveParams: {},
      onUpdateParam: () => undefined,
      onResetSopDefaults: () => undefined,
      onSwitchToHyp3Cloud: () => undefined,
      onOpenClassicStep: () => undefined,
    }),
  );
  assert.ok(
    (esdView.getByTestId("insar-qc-sbas-esd-status").textContent ?? "").includes("Legacy cache"),
  );

  // Codex R2-m1: legacy typed D-InSAR subswath_merge_qc with esd_metadata_present=false
  // and esd_eligible=false MUST show "Legacy cache" (NOT "Not triggered").
  const sop01 = BUILTIN_RECIPES.find((r) => r.recipe_id === "sop_01_local_dinsar")!;
  const geoNode = sop01.nodes.find((n) => n.node_id === "l3_dinsar_geocode_qc")!;
  esdView.rerender(
    React.createElement(InsarNodeInspector, {
      projectId: "p_esd_legacy_dinsar",
      recipe: sop01,
      node: geoNode,
      activeL2Engine: "rust_local",
      qcReport: {
        node_id: "l3_dinsar_geocode_qc",
        layer: "L3",
        status: "pass",
        stale_due_to_override: false,
        metrics: {
          subswath_merge_qc: {
            anchor_subswath: "IW2",
            subswaths: ["IW1", "IW2"],
            esd_eligible: false,
            esd_enabled: true,
            esd_metadata_present: false,
            blend_mode: { kind: "midline_hard_cut" },
            seams: [],
          },
        },
        warnings: [],
        evidence_paths: [],
      },
      isStale: false,
      paramOverrides: {},
      effectiveParams: {},
      onUpdateParam: () => undefined,
      onResetSopDefaults: () => undefined,
      onSwitchToHyp3Cloud: () => undefined,
      onOpenClassicStep: () => undefined,
    }),
  );
  assert.ok(
    (esdView.getByTestId("insar-qc-subswath-esd-status").textContent ?? "").includes(
      "Legacy cache",
    ),
  );
});

test("Codex R2-1 + R2-m2: rapid Jet+Strict merges pending opts, hydrate before display switch does not overwrite", async () => {
  setCurrentLocale("en");
  const { setInsarMintpyTestAdapterForTests } = await import("@/shell/api/insarMintpy");
  const { InsarInversionTab } = await import("./InsarInversionTab");
  type Ctrl = import("./InsarInversionTab").InsarInversionWorkbenchController;
  const ctrlRef: { current: Ctrl | null } = { current: null };

  const queryCalls: Array<{
    req: Record<string, unknown>;
    resolve: (v: Record<string, unknown>) => void;
  }> = [];
  const statusCalls: Array<{
    ws: string;
    resolve: (v: import("@/shell/api/insarMintpy").InsarPipelineRunStatus) => void;
  }> = [];

  setInsarMintpyTestAdapterForTests({
    getRunStatus: (ws) =>
      new Promise((resolve) => {
        statusCalls.push({ ws, resolve });
      }),
    queryResult: (req) =>
      new Promise((resolve) => {
        queryCalls.push({ req: req as unknown as Record<string, unknown>, resolve });
      }),
  });

  try {
    render(
      React.createElement(InsarInversionTab, {
        active: true,
        jobs: [],
        selectedBatchName: null,
        onSelectBatchName: () => undefined,
        onOpenAccountSettings: () => undefined,
        workbenchControllerRef: ctrlRef,
      }),
    );

    // (1) Start hydrate for ws_a, resolve status, then trigger rapid Jet + Strict BEFORE hydrate query finishes.
    const hydratePromise = ctrlRef.current!.hydrateWorkspace("/tmp/ws_a");
    statusCalls[0].resolve({
      run_id: "r_a",
      workspace_dir: "/tmp/ws_a",
      mintpy_dir: "/tmp/ws_a/mintpy",
      state: "completed",
      current_step: null,
      stages: [],
      cfg_path: "/tmp/ws_a/mintpy/smallbaselineApp.cfg",
      timeseries_base_path: null,
      timeseries_base_sha256: null,
      peak_memory_bytes: null,
      updated_at: "2026-12-25T00:00:00Z",
      error: null,
      logs_tail: [],
    });
    await waitFor(() => assert.equal(queryCalls.length, 1));

    const pVik = ctrlRef.current!.updateVelocityDisplay({ colormap: "vik_r" }, "/tmp/ws_a");
    const pStrict = ctrlRef.current!.updateVelocityDisplay({ minSpatialCoh: 0.55 }, "/tmp/ws_a");
    assert.equal(queryCalls.length, 3);
    assert.equal(queryCalls[1].req.colormap, "vik_r");
    // Codex R2-m2: rapid second click MUST carry vik_r + 0.55!
    assert.equal(queryCalls[2].req.colormap, "vik_r");
    assert.equal(queryCalls[2].req.min_spatial_coh, 0.55);

    // Resolve newest Strict+Vik first, then stale hydrate query[0].
    queryCalls[2].resolve({
      ok: true,
      colormap: "vik_r",
      preview_png_data_url: "data:image/png;base64,AAAA",
      stats: { applied_min_spatial_coh: 0.55, p95_abs_mm_yr: 12, display_vabs_mm_yr: 12 },
    });
    await pStrict;
    queryCalls[1].resolve({ ok: true, colormap: "vik_r", stats: {} });
    await pVik;
    queryCalls[0].resolve({
      ok: true,
      colormap: "roma",
      preview_png_data_url: "data:image/png;base64,BBBB",
      stats: { applied_min_spatial_coh: 0.4, p95_abs_mm_yr: 99, display_vabs_mm_yr: 99 },
    });
    await hydratePromise;

    // Switching workspace A -> B cancels any pending request targeting A.
    const hydrateB = ctrlRef.current!.hydrateWorkspace("/tmp/ws_b");
    statusCalls[1].resolve({
      run_id: "r_b",
      workspace_dir: "/tmp/ws_b",
      mintpy_dir: "/tmp/ws_b/mintpy",
      state: "completed",
      current_step: null,
      stages: [],
      cfg_path: "/tmp/ws_b/mintpy/smallbaselineApp.cfg",
      timeseries_base_path: null,
      timeseries_base_sha256: null,
      peak_memory_bytes: null,
      updated_at: "2026-12-25T00:01:00Z",
      error: null,
      logs_tail: [],
    });
    await waitFor(() => assert.equal(queryCalls.length, 4));
    assert.equal(queryCalls[3].req.workspace_dir, "/tmp/ws_b");
    // B resets requested display options cleanly to default roma / 0.4!
    assert.equal(queryCalls[3].req.colormap, "roma");
    assert.equal(queryCalls[3].req.min_spatial_coh, 0.4);
    queryCalls[3].resolve({
      ok: true,
      colormap: "roma",
      stats: { applied_min_spatial_coh: 0.4, p95_abs_mm_yr: 15, display_vabs_mm_yr: 15 },
    });
    await hydrateB;
  } finally {
    setInsarMintpyTestAdapterForTests(null);
  }
});

test("Codex R3-1 + R3-2: post-correction rebuild honors concurrent jet_r click and A->B clears applyingCorrections", async () => {
  setCurrentLocale("en");
  const { setInsarMintpyTestAdapterForTests } = await import("@/shell/api/insarMintpy");
  const { InsarInversionTab } = await import("./InsarInversionTab");
  type Ctrl = import("./InsarInversionTab").InsarInversionWorkbenchController;
  const ctrlRef: { current: Ctrl | null } = { current: null };

  const queryCalls: Array<{
    req: Record<string, unknown>;
    resolve: (v: Record<string, unknown>) => void;
  }> = [];
  const corrCalls: Array<{
    req: Record<string, unknown>;
    resolve: (v: Record<string, unknown>) => void;
  }> = [];
  const statusCalls: Array<{
    ws: string;
    resolve: (v: import("@/shell/api/insarMintpy").InsarPipelineRunStatus) => void;
  }> = [];

  setInsarMintpyTestAdapterForTests({
    getRunStatus: (ws) =>
      new Promise((resolve) => {
        statusCalls.push({ ws, resolve });
      }),
    queryResult: (req) =>
      new Promise((resolve) => {
        queryCalls.push({ req: req as unknown as Record<string, unknown>, resolve });
      }),
    applyCorrections: (req) =>
      new Promise((resolve) => {
        corrCalls.push({ req: req as unknown as Record<string, unknown>, resolve });
      }),
  });

  const makeStatus = (runId: string, ws: string) => ({
    run_id: runId,
    workspace_dir: ws,
    mintpy_dir: `${ws}/mintpy`,
    state: "completed" as const,
    current_step: null,
    stages: [],
    cfg_path: `${ws}/mintpy/smallbaselineApp.cfg`,
    timeseries_base_path: null,
    timeseries_base_sha256: null,
    peak_memory_bytes: null,
    custom_cfg_tropo: "no",
    updated_at: "2026-12-25T00:00:00Z",
    error: null,
    logs_tail: [],
  });

  try {
    const view = render(
      React.createElement(InsarInversionTab, {
        active: true,
        activeSubStep: "05",
        jobs: [],
        selectedBatchName: null,
        onSelectBatchName: () => undefined,
        onOpenAccountSettings: () => undefined,
        workbenchControllerRef: ctrlRef,
      }),
    );

    // Hydrate workspace A with initial turbo_r overview (p95=10, PNG AAAA).
    const hydrateA = ctrlRef.current!.hydrateWorkspace("/tmp/ws_r3_a");
    statusCalls[0].resolve(makeStatus("r3_a", "/tmp/ws_r3_a"));
    await waitFor(() => assert.equal(queryCalls.length, 1));
    queryCalls[0].resolve({
      ok: true,
      colormap: "roma",
      preview_png_data_url: "data:image/png;base64,AAAA",
      dates: ["20260101", "20260113"],
      stats: { applied_min_spatial_coh: 0.4, p95_abs_mm_yr: 10, display_vabs_mm_yr: 10 },
    });
    await hydrateA;
    await waitFor(() => assert.ok(view.getByTestId("insar-apply-corrections-btn")));

    // R3-1: start applyCorrections, switch colormap to vik_r while correction is in flight,
    // let that pre-correction display query finish, then resolve correction.
    fireEvent.click(view.getByTestId("insar-apply-corrections-btn"));
    await waitFor(() => {
      assert.equal(corrCalls.length, 1);
      assert.equal((view.getByTestId("insar-apply-corrections-btn") as HTMLButtonElement).disabled, true);
    });

    const pVik = ctrlRef.current!.updateVelocityDisplay({ colormap: "vik_r" }, "/tmp/ws_r3_a");
    assert.equal(queryCalls.length, 2);
    assert.equal(queryCalls[1].req.colormap, "vik_r");
    queryCalls[1].resolve({
      ok: true,
      colormap: "vik_r",
      preview_png_data_url: "data:image/png;base64,BBBB",
      dates: ["20260101", "20260113"],
      stats: { applied_min_spatial_coh: 0.4, p95_abs_mm_yr: 10, display_vabs_mm_yr: 10 },
    });
    await pVik;

    // Now resolve applyCorrections -> must trigger a FRESH post-correction query with vik_r!
    corrCalls[0].resolve({ ok: true });
    await waitFor(() => assert.equal(queryCalls.length, 3));
    assert.equal(queryCalls[2].req.colormap, "vik_r");
    queryCalls[2].resolve({
      ok: true,
      colormap: "vik_r",
      preview_png_data_url: "data:image/png;base64,CCCC",
      dates: ["20260101", "20260113"],
      stats: { applied_min_spatial_coh: 0.4, p95_abs_mm_yr: 42, display_vabs_mm_yr: 42 },
    });
    await waitFor(() => {
      const img = view.getByTestId("insar-velocity-preview-img") as HTMLImageElement;
      const bar = view.getByTestId("insar-result-panel-colorbar");
      assert.equal(img.getAttribute("src"), "data:image/png;base64,CCCC");
      assert.equal(bar.getAttribute("data-colormap"), "vik_r");
      assert.equal(bar.getAttribute("data-vabs"), "42");
      assert.equal((view.getByTestId("insar-apply-corrections-btn") as HTMLButtonElement).disabled, false);
    });

    // R3-2: start another correction on A, switch A -> B mid-flight -> B's button must be
    // immediately cleared (enabled) and remain enabled when A's promise settles.
    fireEvent.click(view.getByTestId("insar-apply-corrections-btn"));
    await waitFor(() => {
      assert.equal(corrCalls.length, 2);
      assert.equal((view.getByTestId("insar-apply-corrections-btn") as HTMLButtonElement).disabled, true);
    });

    const hydrateB = ctrlRef.current!.hydrateWorkspace("/tmp/ws_r3_b");
    statusCalls[1].resolve(makeStatus("r3_b", "/tmp/ws_r3_b"));
    await waitFor(() => assert.equal(queryCalls.length, 4));
    queryCalls[3].resolve({
      ok: true,
      colormap: "turbo_r",
      preview_png_data_url: "data:image/png;base64,DDDD",
      dates: ["20260201", "20260213"],
      stats: { applied_min_spatial_coh: 0.4, p95_abs_mm_yr: 18, display_vabs_mm_yr: 18 },
    });
    await hydrateB;
    await waitFor(() => {
      assert.equal((view.getByTestId("insar-apply-corrections-btn") as HTMLButtonElement).disabled, false);
      assert.equal(
        view.getByTestId("insar-result-panel-colorbar").getAttribute("data-vabs"),
        "18",
      );
    });

    // Settling A's old correction must NOT re-disable or corrupt B.
    corrCalls[1].resolve({ ok: true });
    await new Promise((r) => setTimeout(r, 20));
    assert.equal(queryCalls.length, 4);
    assert.equal((view.getByTestId("insar-apply-corrections-btn") as HTMLButtonElement).disabled, false);
    assert.equal(
      view.getByTestId("insar-result-panel-colorbar").getAttribute("data-vabs"),
      "18",
    );
  } finally {
    setInsarMintpyTestAdapterForTests(null);
  }
});

test("Shot-02 polish: post_process has strictly one Open Full Analysis CTA and KPI labels applied coherence filter", async () => {
  setCurrentLocale("zh-CN");
  const { InsarSyncedViewport } = await import("./InsarSyncedViewport");
  const sop02 = BUILTIN_RECIPES.find((r) => r.recipe_id === "sop_02_local_sbas")!;
  const postNode = sop02.nodes.find((n) => n.node_id === "post_process")!;

  const view = render(
    React.createElement(
      "div",
      null,
      React.createElement(InsarNodeInspector, {
        projectId: "proj_shot02",
        recipe: sop02,
        node: postNode,
        activeL2Engine: "rust_local",
        qcReport: null,
        isStale: false,
        paramOverrides: {},
        effectiveParams: {},
        onUpdateParam: () => undefined,
        onResetSopDefaults: () => undefined,
        onSwitchToHyp3Cloud: () => undefined,
        onOpenClassicStep: () => undefined,
      }),
      React.createElement(InsarSyncedViewport, {
        activeNodeId: "post_process",
        activeRecipeId: "sop_02_local_sbas",
        compareMode: false,
        runs: [],
        selectedCompareRunIds: [],
        scenes: [],
        pairingNetwork: null,
        linkedStack: null,
        jobsPanelNode: null,
        hasResults: true,
        resultMeta: null,
        overviewPreviewDataUrl: "data:image/png;base64,AA==",
        overviewStats: {
          min_mm_yr: -10,
          max_mm_yr: 10,
          p95_abs_mm_yr: 8,
          full_valid_pixels: 12345,
          applied_min_spatial_coh: 0.4,
        },
        velocityColormap: "turbo_r",
        velocityMinSpatialCoh: 0.4,
        velocityVabsOverride: null,
        logs: [],
        workspaceDir: "/tmp/ws_shot02",
        onOpenClassicStep: () => undefined,
      }),
    ),
  );

  const openFullBtns = view
    .getAllByRole("button")
    .filter((btn) => (btn.textContent ?? "").includes("进入全宽形变分析"));
  assert.equal(openFullBtns.length, 1, "post_process screen must show strictly 1 Open Full Analysis CTA");
  assert.equal(
    view.getByTestId("insar-viewport-valid-pixels-label").textContent,
    "显示有效像元（≥0.40）",
  );

  view.rerender(
    React.createElement(InsarSyncedViewport, {
      activeNodeId: "post_process",
      activeRecipeId: "sop_02_local_sbas",
      compareMode: false,
      runs: [],
      selectedCompareRunIds: [],
      scenes: [],
      pairingNetwork: null,
      linkedStack: null,
      jobsPanelNode: null,
      hasResults: true,
      resultMeta: null,
      overviewPreviewDataUrl: "data:image/png;base64,AA==",
      overviewStats: {
        min_mm_yr: -10,
        max_mm_yr: 10,
        p95_abs_mm_yr: 8,
        full_valid_pixels: 22222,
        applied_min_spatial_coh: 0,
      },
      velocityColormap: "turbo_r",
      velocityMinSpatialCoh: 0,
      velocityVabsOverride: null,
      logs: [],
      workspaceDir: "/tmp/ws_shot02",
      onOpenClassicStep: () => undefined,
    }),
  );
  assert.equal(
    view.getByTestId("insar-viewport-valid-pixels-label").textContent,
    "显示有效像元（未滤波）",
  );
});

test("Carbon R1 P1-3: hydrateWorkspace resets all 6 display states and blocks stale workspaceDirOverride calls across projects", async () => {
  setCurrentLocale("en");
  const { setInsarMintpyTestAdapterForTests } = await import("@/shell/api/insarMintpy");
  const { InsarInversionTab } = await import("./InsarInversionTab");
  type Ctrl = import("./InsarInversionTab").InsarInversionWorkbenchController;
  type RuntimeStatus = import("./InsarInversionTab").InsarInversionRuntimeStatus;
  const ctrlRef: { current: Ctrl | null } = { current: null };
  const runtimeSnapshots: RuntimeStatus[] = [];
  const queryCalls: Array<Record<string, unknown>> = [];

  setInsarMintpyTestAdapterForTests({
    getRunStatus: async (ws) => ({
      run_id: `run_${ws}`,
      workspace_dir: ws,
      mintpy_dir: `${ws}/mintpy`,
      state: ws.includes("proj_a") ? "completed" : "running",
      current_step: null,
      stages: [],
      cfg_path: `${ws}/mintpy/smallbaselineApp.cfg`,
      timeseries_base_path: null,
      timeseries_base_sha256: null,
      peak_memory_bytes: null,
      updated_at: "2026-12-28T00:00:00Z",
      error: null,
      logs_tail: [],
    }),
    queryResult: async (req) => {
      queryCalls.push(req as unknown as Record<string, unknown>);
      return {
        ok: true,
        colormap: req.colormap ?? "roma",
        preview_png_data_url: "data:image/png;base64,AAAA",
        dates: ["20260101", "20260113"],
        stats: {
          applied_min_spatial_coh: req.min_spatial_coh ?? 0.4,
          stretch_mode: req.stretch_mode ?? "auto",
          display_vmin_mm_yr: req.vmin_override_mm_yr ?? -20,
          display_vmax_mm_yr: req.vmax_override_mm_yr ?? 20,
          display_vabs_mm_yr: 80,
          p98_abs_mm_yr: 80,
        },
      };
    },
  });

  try {
    render(
      React.createElement(InsarInversionTab, {
        active: true,
        jobs: [],
        selectedBatchName: null,
        onSelectBatchName: () => undefined,
        onOpenAccountSettings: () => undefined,
        onRuntimeStatusChange: (status) => runtimeSnapshots.push(status),
        workbenchControllerRef: ctrlRef,
      }),
    );

    // 1) Hydrate Project A and switch to berlin_r + asymmetric [-80, 15] + strict 0.55.
    await ctrlRef.current!.hydrateWorkspace("/tmp/proj_a");
    await ctrlRef.current!.updateVelocityDisplay(
      {
        colormap: "berlin_r",
        minSpatialCoh: 0.55,
        stretchMode: "asymmetric",
        vminOverrideMmYr: -80,
        vmaxOverrideMmYr: 15,
      },
      "/tmp/proj_a",
    );
    await waitFor(() => {
      const latest = runtimeSnapshots[runtimeSnapshots.length - 1];
      assert.equal(latest?.velocityColormap, "berlin_r");
      assert.equal(latest?.velocityStretchMode, "asymmetric");
      assert.equal(latest?.velocityVminOverride, -80);
      assert.equal(latest?.velocityVmaxOverride, 15);
      assert.equal(latest?.velocityMinSpatialCoh, 0.55);
    });

    // 2) Switch to Project B (overviewData === null / running state): ALL 6 display states must reset.
    const callsBeforeSwitch = queryCalls.length;
    await ctrlRef.current!.hydrateWorkspace("/tmp/proj_b");
    await waitFor(() => {
      const latest = runtimeSnapshots[runtimeSnapshots.length - 1];
      assert.equal(latest?.workspaceDir, "/tmp/proj_b");
      assert.equal(latest?.velocityColormap, "roma");
      assert.equal(latest?.velocityMinSpatialCoh, 0.4);
      assert.equal(latest?.velocityVabsOverride, null);
      assert.equal(latest?.velocityStretchMode, "auto");
      assert.equal(latest?.velocityVminOverride, null);
      assert.equal(latest?.velocityVmaxOverride, null);
    });

    // 3) Stale debounced call from Project A arriving AFTER switch must be dropped immediately.
    await ctrlRef.current!.updateVelocityDisplay(
      {
        colormap: "berlin_r",
        stretchMode: "asymmetric",
        vminOverrideMmYr: -80,
        vmaxOverrideMmYr: 15,
      },
      "/tmp/proj_a",
    );
    assert.equal(queryCalls.length, callsBeforeSwitch, "stale Project A call must NOT hit queryResult");
    const latestAfterStale = runtimeSnapshots[runtimeSnapshots.length - 1];
    assert.equal(latestAfterStale?.velocityColormap, "roma");
    assert.equal(latestAfterStale?.velocityStretchMode, "auto");
    assert.equal(latestAfterStale?.velocityVminOverride, null);
    assert.equal(latestAfterStale?.velocityVmaxOverride, null);
  } finally {
    setInsarMintpyTestAdapterForTests(null);
  }
});

test("InsarAssetExplorer formats remote_hpc stack asset subtitles without raw manifest: prefix", () => {
  const view = render(
    React.createElement(InsarAssetExplorer, {
      open: true,
      onClose: () => undefined,
      manifest: null,
      assets: {
        project_id: "proj-remote",
        root_dir: "/tmp/proj-remote",
        buckets: [
          {
            bucket_key: "03_ifg_stacks",
            dir_name: "03_Ifg_Stacks",
            dir_path: "/tmp/proj-remote/03_Ifg_Stacks",
            exists_on_disk: true,
            items: [
              {
                asset_id: "ast_remote_1",
                bucket: "03_ifg_stacks",
                label: "Remote Stack A",
                abs_path: "/tmp/proj-remote/03_Ifg_Stacks/remote_a",
                size_bytes: 2048,
                exists_on_disk: true,
                producer_node_id: "l2_stack_prepare",
                run_id: null,
                metadata_hint: "manifest:remote_isce2_tops_stack_20261228",
              },
              {
                asset_id: "ast_remote_2",
                bucket: "03_ifg_stacks",
                label: "Remote Stack B",
                abs_path: "/tmp/proj-remote/03_Ifg_Stacks/remote_b",
                size_bytes: 4096,
                exists_on_disk: true,
                producer_node_id: "l2_stack_prepare",
                run_id: null,
                metadata_hint: "manifest:remote_hpc:isce2:run-42",
              },
            ],
            empty_reason: null,
            truncated: false,
          },
        ],
        total_entries_scanned: 2,
        truncated: false,
      },
      availableRecipes: [],
      availableStacks: [],
      selectedAssetId: null,
      onSelectAsset: () => undefined,
      compareMode: false,
      onToggleCompareMode: () => undefined,
      selectedCompareRunIds: [],
      onToggleCompareRunId: () => undefined,
      onOpenProjectDir: () => undefined,
      onCreateProject: async () => undefined,
      onAdoptProject: async () => undefined,
      createDialogOpen: false,
      onSetCreateDialogOpen: () => undefined,
    }),
  );

  const item1 = view.getByTestId("insar-asset-item-ast_remote_1");
  const item2 = view.getByTestId("insar-asset-item-ast_remote_2");
  assert.equal((item1.textContent || "").includes("manifest:"), false);
  assert.equal((item2.textContent || "").includes("manifest:"), false);
  assert.match(item1.textContent || "", /ISCE2 TOPS · 20261228/);
  assert.match(item2.textContent || "", /ISCE2 TOPS · run-42/);
});

test("InsarNodeInspector hides noEditableParamsHint only when remote_ssh_slurm L2 panel is mounted", () => {
  const emptyL2Node = {
    node_id: "l2_remote_empty",
    layer: "L2" as const,
    label_key: "panels.insarNodes.ifgStackLabel",
    description_key: "panels.insarNodes.ifgStackDesc",
    upstream_node_ids: [],
    downstream_node_ids: [],
    locked_params: [],
    default_params: {},
    affected_param_keys: [],
    qc_gate_kind: "stage" as const,
    cache_namespace: "l2",
  };
  const recipe = BUILTIN_RECIPES[0];

  const remoteView = render(
    React.createElement(InsarNodeInspector, {
      projectId: "proj-remote-check",
      recipe,
      node: emptyL2Node,
      activeL2Engine: "remote_ssh_slurm",
      qcReport: null,
      isStale: false,
      paramOverrides: {},
      effectiveParams: {},
      onUpdateParam: () => undefined,
      onResetSopDefaults: () => undefined,
      onSwitchToHyp3Cloud: () => undefined,
      onOpenClassicStep: () => undefined,
    }),
  );
  assert.equal((remoteView.container.textContent || "").includes("该节点无直接可调参数"), false);
  assert.equal((remoteView.container.textContent || "").includes("no directly editable parameters"), false);
  cleanup();

  const localView = render(
    React.createElement(InsarNodeInspector, {
      projectId: "proj-local-check",
      recipe,
      node: emptyL2Node,
      activeL2Engine: "external_ingest",
      qcReport: null,
      isStale: false,
      paramOverrides: {},
      effectiveParams: {},
      onUpdateParam: () => undefined,
      onResetSopDefaults: () => undefined,
      onSwitchToHyp3Cloud: () => undefined,
      onOpenClassicStep: () => undefined,
    }),
  );
  assert.match(localView.container.textContent || "", /该节点无直接可调参数|no directly editable parameters/);
});

test("Visual QA R1 P1#1 & P1#2: empty workbench renders unified empty-state card with single primary CTA and explicit topbar status pills", async () => {
  setInsarProjectTestAdapterForTests({
    listProjects: async () => [],
    createProject: async () => {
      throw new Error("not used");
    },
    openProject: async () => {
      throw new Error("not used");
    },
    inspectProject: async () => {
      throw new Error("not used");
    },
    updateRecipe: async () => {
      throw new Error("not used");
    },
    recordRun: async () => {
      throw new Error("not used");
    },
    openProjectDir: async () => undefined,
  });

  let classicStepCalled = 0;
  let accountSettingsCalled = 0;
  let runtimeSettingsCalled = 0;

  const view = render(
    React.createElement(InsarStandardWorkbenchView, {
      active: true,
      onSwitchToClassicStep: () => {
        classicStepCalled += 1;
      },
      earthdataReady: false,
      creditsSummary: "0",
      mintpyReady: false,
      mintpyLabel: "MintPy",
      assistantOpen: false,
      onToggleAssistant: () => undefined,
      onOpenAccountSettings: () => {
        accountSettingsCalled += 1;
      },
      onOpenRuntimeSettings: () => {
        runtimeSettingsCalled += 1;
      },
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
    }),
  );

  await waitFor(() => {
    assert.ok(view.queryByTestId("insar-workbench-empty-state"));
  });

  // P1 #1: Ghost panes are hidden when no project is open.
  const bodyText = view.container.textContent || "";
  assert.equal(bodyText.includes("选择流水线节点以检视参数与质检状态"), false);
  assert.equal(bodyText.includes("尚无质检指标记录"), false);
  assert.equal(view.queryByTestId("insar-mobile-tab-inspector"), null);
  assert.equal(view.queryByTestId("insar-viewport-open-analysis-btn"), null);

  // Strictly ONE primary CTA on screen when empty: empty-state create button is primary,
  // while left rail create button and empty-state classic-steps button are secondary.
  const emptyCreateBtn = view.getByTestId("insar-empty-create-project-btn");
  const emptyStepsBtn = view.getByTestId("insar-empty-open-steps-btn");
  const railCreateBtn = view.getByTestId("insar-project-create-btn");
  assert.ok(emptyCreateBtn.className.includes("eo-settings-btn-primary"));
  assert.ok(emptyStepsBtn.className.includes("eo-settings-btn-secondary"));
  assert.ok(railCreateBtn.className.includes("eo-settings-btn-secondary"));
  assert.equal(railCreateBtn.className.includes("eo-settings-btn-primary"), false);

  fireEvent.click(emptyStepsBtn);
  assert.equal(classicStepCalled, 1);

  fireEvent.click(emptyCreateBtn);
  await waitFor(() => {
    assert.ok(view.queryByTestId("insar-project-create-dialog"));
  });

  // P1 #2: Topbar status pills show explicit semantic labels and open settings on click.
  const earthdataBtn = view.getByTestId("insar-env-earthdata-btn");
  const mintpyBtn = view.getByTestId("insar-env-mintpy-btn");
  assert.ok((earthdataBtn.textContent || "").includes("Earthdata"));
  assert.ok((earthdataBtn.textContent || "").includes("未配置"));
  assert.ok((mintpyBtn.textContent || "").includes("MintPy"));
  assert.ok((mintpyBtn.textContent || "").includes("未配置"));

  fireEvent.click(earthdataBtn);
  fireEvent.click(mintpyBtn);
  assert.equal(accountSettingsCalled, 1);
  assert.equal(runtimeSettingsCalled, 1);
  cleanup();

  // Verify ready state labels on topbar pills.
  const readyView = render(
    React.createElement(InsarStandardWorkbenchView, {
      active: true,
      onSwitchToClassicStep: () => undefined,
      earthdataReady: true,
      creditsSummary: "8000",
      mintpyReady: true,
      mintpyLabel: "MintPy 1.6.1",
      assistantOpen: false,
      onToggleAssistant: () => undefined,
      onOpenAccountSettings: () => undefined,
      onOpenRuntimeSettings: () => undefined,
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
    }),
  );
  await waitFor(() => {
    assert.ok(readyView.queryByTestId("insar-env-earthdata-btn"));
  });
  assert.ok((readyView.getByTestId("insar-env-earthdata-btn").textContent || "").includes("Earthdata 已就绪"));
  assert.ok((readyView.getByTestId("insar-env-mintpy-btn").textContent || "").includes("MintPy 已就绪"));
});
