import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";
import React from "react";
import { act, waitFor } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { I18nProvider } from "../../i18n";
import {
  InsarNodeInspector,
  isNisarGslcInputs,
  NISAR_STREAMING_KEYS,
} from "./InsarNodeInspector";
import { InsarStandardWorkbenchView } from "./InsarStandardWorkbenchView";
import { RemoteComputeSettingsSection } from "../settings/RemoteComputeSettingsSection";
import {
  setInsarProjectTestAdapterForTests,
  type InsarProjectIndexEntry,
  type InsarProjectInspection,
  type InsarSopNode,
  type InsarSopRecipe,
} from "../../shell/api/insarProject";
import {
  setNisarGslcTestTransportForTests,
  type NisarGslcProgressEvent,
} from "../../lib/nisarGslcClient";
import {
  setRemoteComputeTestAdapterForTests,
  type InsarStackJobSpec,
  type RemoteSshProfileRecord,
} from "../../shell/api/remoteCompute";
import {
  DEFAULT_WSL2_DISTRO_NAME,
  DEFAULT_WSL2_PROFILE_ID,
  DEFAULT_WSL2_SLURM_PARTITION_SENTINEL,
  setWsl2PlatformOverrideForTests,
  setWsl2RuntimeTestAdapterForTests,
} from "../../shell/api/wsl2Runtime";

const SOP01_NODES: InsarSopNode[] = [
  {
    node_id: "l1_rslc_select",
    layer: "L1",
    order: 1,
    label_key: "panels.insarPipeline.nodeRslcSelect",
    locked_params: [],
    default_params: {},
    upstream_node_ids: [],
    affected_param_keys: [],
  },
  {
    node_id: "l2_local_coreg_ifg",
    layer: "L2",
    order: 2,
    label_key: "panels.insarPipeline.nodeLocalCoregIfg",
    locked_params: [],
    default_params: {
      multilook_range: 10,
      multilook_azimuth: 2,
    },
    upstream_node_ids: ["l1_rslc_select"],
    affected_param_keys: ["multilook_range", "multilook_azimuth"],
  },
];

const SOP01_RECIPE: InsarSopRecipe = {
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
  nodes: SOP01_NODES,
};

const SOP02_NODES: InsarSopNode[] = [
  {
    node_id: "l1_rslc_pool",
    layer: "L1",
    order: 1,
    label_key: "panels.insarPipeline.nodeRslcPool",
    locked_params: [],
    default_params: {},
    upstream_node_ids: [],
    affected_param_keys: [],
  },
  {
    node_id: "l2_local_ifg_stack",
    layer: "L2",
    order: 2,
    label_key: "panels.insarPipeline.nodeLocalIfgStack",
    locked_params: [],
    default_params: {
      max_temporal_baseline_days: 60,
      k_nearest: 3,
    },
    upstream_node_ids: ["l1_rslc_pool"],
    affected_param_keys: ["max_temporal_baseline_days", "k_nearest"],
  },
];

const SOP02_RECIPE: InsarSopRecipe = {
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
  nodes: SOP02_NODES,
};

function makeInspection(
  recipe: InsarSopRecipe,
  overrides: {
    local_burst_inputs?: InsarProjectInspection["manifest"]["local_burst_inputs"];
    local_sbas_inputs?: InsarProjectInspection["manifest"]["local_sbas_inputs"];
    param_overrides?: Record<string, unknown>;
  } = {},
): InsarProjectInspection {
  const paramOverrides = overrides.param_overrides ?? {};
  return {
    manifest: {
      schema_version: 2,
      project_id: "proj-nisar-1",
      name: "NISAR Test Project",
      root_dir: "/tmp/proj-nisar-1",
      created_at: "2026-12-30T00:00:00Z",
      updated_at: "2026-12-30T00:00:00Z",
      active_recipe_id: recipe.recipe_id,
      active_l2_engine: "rust_local",
      param_overrides: paramOverrides,
      linked_manifest_id: null,
      linked_mintpy_workspace_dir: null,
      local_burst_inputs: overrides.local_burst_inputs ?? null,
      local_sbas_inputs: overrides.local_sbas_inputs ?? null,
      runs: [],
      aoi_summary: {
        bbox_wgs84: [-118.4, 34.1, -117.6, 34.9],
      },
    },
    recipe,
    available_recipes: [SOP01_RECIPE, SOP02_RECIPE],
    effective_params: {
      multilook_range: 10,
      multilook_azimuth: 2,
      max_temporal_baseline_days: 60,
      k_nearest: 3,
      ...paramOverrides,
    },
    qc_reports: [],
    assets: {
      project_id: "proj-nisar-1",
      root_dir: "/tmp/proj-nisar-1",
      buckets: [],
    },
  };
}

describe("NISAR GSLC gating, workbench execution wiring, and LocalWSL2 settings UX", () => {
  afterEach(() => {
    cleanup();
    setInsarProjectTestAdapterForTests(null);
    setNisarGslcTestTransportForTests(null);
    setRemoteComputeTestAdapterForTests(null);
    setWsl2PlatformOverrideForTests(null);
    setWsl2RuntimeTestAdapterForTests(null);
  });

  it("InsarNodeInspector hides NisarGslcStreamingControls on Sentinel-1 TOPS Burst and shows + counts overrides on NISAR .h5 inputs", () => {
    assert.equal(NISAR_STREAMING_KEYS.length, 5);
    assert.equal(
      isNisarGslcInputs({
        burstInputs: {
          master_tiff: "/data/s1a-iw1-slc-vv.tiff",
          master_xml: "/data/s1a-iw1-slc-vv.xml",
          secondary_tiff: "/data/s1a-iw1-slc-vv-2.tiff",
          secondary_xml: "/data/s1a-iw1-slc-vv-2.xml",
        },
      }),
      false,
    );
    assert.equal(
      isNisarGslcInputs({
        burstInputs: {
          master_tiff: "/data/NISAR_L2_PR_GSLC_20260101.h5",
          secondary_tiff: "/data/NISAR_L2_PR_GSLC_20260113.h5",
        },
      }),
      true,
    );

    // 1. Sentinel-1 TOPS Burst -> streaming controls MUST NOT render
    const s1View = render(
      <I18nProvider>
        <InsarNodeInspector
          projectId="proj-s1"
          recipe={SOP01_RECIPE}
          node={SOP01_NODES[1]}
          activeL2Engine="rust_local"
          qcReport={null}
          isStale={false}
          paramOverrides={{ streaming_mode: true }}
          effectiveParams={{ streaming_mode: true }}
          localBurstInputs={{
            master_tiff: "/data/s1a-iw1-slc-vv.tiff",
            master_xml: "/data/s1a-iw1-slc-vv.xml",
            secondary_tiff: "/data/s1a-iw1-slc-vv-2.tiff",
            secondary_xml: "/data/s1a-iw1-slc-vv-2.xml",
          }}
          onUpdateParam={() => undefined}
          onResetSopDefaults={() => undefined}
          onSwitchToHyp3Cloud={() => undefined}
          onOpenClassicStep={() => undefined}
        />
      </I18nProvider>,
    );
    assert.equal(s1View.queryByTestId("nisar-streaming-toggle-header"), null);
    assert.equal(s1View.queryByTestId("insar-reset-sop-defaults-btn"), null);
    s1View.unmount();

    // 2. NISAR L2 GSLC .h5 -> streaming controls render, overrides count includes streaming keys, Reset SOP defaults works
    let resetCalled = false;
    const nisarView = render(
      <I18nProvider>
        <InsarNodeInspector
          projectId="proj-nisar"
          recipe={SOP01_RECIPE}
          node={SOP01_NODES[1]}
          activeL2Engine="rust_local"
          qcReport={null}
          isStale={false}
          paramOverrides={{ streaming_mode: true, ram_budget_mb: 4096 }}
          effectiveParams={{ streaming_mode: true, ram_budget_mb: 4096 }}
          localBurstInputs={{
            master_tiff: "/data/NISAR_L2_PR_GSLC_20260101.h5",
            secondary_tiff: "/data/NISAR_L2_PR_GSLC_20260113.h5",
          }}
          onUpdateParam={() => undefined}
          onResetSopDefaults={() => {
            resetCalled = true;
          }}
          onSwitchToHyp3Cloud={() => undefined}
          onOpenClassicStep={() => undefined}
        />
      </I18nProvider>,
    );
    assert.ok(nisarView.getByTestId("nisar-streaming-toggle-header"));
    assert.match(nisarView.getByTestId("insar-inspector-tab-params").textContent ?? "", /2/);
    fireEvent.click(nisarView.getByTestId("insar-reset-sop-defaults-btn"));
    assert.equal(resetCalled, true);
  });

  it("InsarStandardWorkbenchView dispatches NISAR .h5 pair preflight/run/progress/cancel with processing overrides and preserves untouched multilook default", async () => {
    const invoked: Array<{ command: string; args?: Record<string, unknown> }> = [];
    let progressHandler: ((evt: NisarGslcProgressEvent) => void) | null = null;
    let resolveRun!: (v: unknown) => void;

    const inspection = makeInspection(SOP01_RECIPE, {
      local_burst_inputs: {
        master_tiff: "/data/NISAR_L2_PR_GSLC_20260101.h5",
        secondary_tiff: "/data/NISAR_L2_PR_GSLC_20260113.h5",
      },
      param_overrides: {
        streaming_mode: true,
        ram_budget_mb: 4096,
        tile_size: 1024,
        tile_overlap: 64,
        unwrapper_backend: "snaphu_tile",
        nisar_frequency: "B",
        nisar_polarization: "VV",
        goldstein_enabled: true,
        goldstein_alpha_mode: "fixed",
        goldstein_alpha: 0.65,
        unwrap_method: "quality_guided",
        unwrap_coherence_threshold: 0.35,
        unwrap_min_component_pixels: 128,
      },
    });
    const entry: InsarProjectIndexEntry = {
      project_id: inspection.manifest.project_id,
      name: inspection.manifest.name,
      root_dir: inspection.manifest.root_dir,
      active_recipe_id: inspection.manifest.active_recipe_id,
      updated_at: inspection.manifest.updated_at,
      exists_on_disk: true,
    };

    setInsarProjectTestAdapterForTests({
      listProjects: async () => [entry],
      inspectProject: async () => inspection,
      updateRecipe: async () => inspection,
    });
    setNisarGslcTestTransportForTests({
      invoke: async <T,>(command: string, args?: Record<string, unknown>): Promise<T> => {
        invoked.push({ command, args });
        if (command === "preflight_nisar_gslc_pair") {
          return {
            ok: true,
            epsg: 32611,
            dx_m: 10,
            dy_m: 10,
            wavelength_m: 0.2384,
            overlap_width: 4096,
            overlap_height: 4096,
            overlap_ratio: 0.98,
            temporal_baseline_days: 12,
            pass_direction: "ASCENDING",
            warnings: [],
          } as T;
        }
        if (command === "run_nisar_gslc_pair") {
          return (await new Promise((resolve) => {
            resolveRun = resolve;
          })) as T;
        }
        if (command === "cancel_nisar_gslc_job") {
          return { cancelled: true } as T;
        }
        throw new Error(`Unexpected command: ${command}`);
      },
      listen: async <T,>(_event: string, handler: (payload: T) => void) => {
        progressHandler = handler as unknown as (evt: NisarGslcProgressEvent) => void;
        return () => {
          progressHandler = null;
        };
      },
    });

    const view = render(
      <I18nProvider>
        <InsarStandardWorkbenchView
          active
          onSwitchToClassicStep={() => undefined}
          earthdataReady
          creditsSummary="100"
          mintpyReady
          mintpyLabel="MintPy"
          condaEnvPath="/opt/nisar-env"
          assistantOpen={false}
          onToggleAssistant={() => undefined}
          onOpenAccountSettings={() => undefined}
          scenes={[]}
          pairingNetwork={null}
          availableStacks={[]}
          jobsPanelNode={null}
          pipelineState={null}
          hasResults={false}
          resultMeta={null}
          modeQuality={null}
          workspaceDir={null}
          logsTail={[]}
          logsByStep={[]}
        />
      </I18nProvider>,
    );

    // 1. Preflight dispatches preflight_nisar_gslc_pair without requiring XML
    await waitFor(() => {
      assert.equal(
        (view.getByTestId("insar-burst-preflight-btn") as HTMLButtonElement).disabled,
        false,
      );
    });
    fireEvent.click(view.getByTestId("insar-burst-preflight-btn"));
    await waitFor(() => {
      assert.ok(invoked.some((c) => c.command === "preflight_nisar_gslc_pair"));
    });
    const preflightCall = invoked.find((c) => c.command === "preflight_nisar_gslc_pair")!;
    const preflightReq = preflightCall.args?.request as Record<string, unknown>;
    assert.equal(preflightReq.conda_env_path, "/opt/nisar-env");
    assert.equal(preflightReq.frequency, "B");
    assert.equal(preflightReq.polarization, "VV");

    // 2. Run pipeline dispatches run_nisar_gslc_pair with processing + streaming overrides
    fireEvent.click(view.getByTestId("insar-pipeline-quick-run-btn"));
    await waitFor(() => {
      assert.ok(invoked.some((c) => c.command === "run_nisar_gslc_pair"));
    });
    const runCall = invoked.find((c) => c.command === "run_nisar_gslc_pair")!;
    const req = runCall.args?.request as Record<string, unknown>;
    assert.equal(req.master_h5, "/data/NISAR_L2_PR_GSLC_20260101.h5");
    assert.equal(req.secondary_h5, "/data/NISAR_L2_PR_GSLC_20260113.h5");
    assert.equal(req.conda_env_path, "/opt/nisar-env");
    assert.equal(req.frequency, "B");
    assert.equal(req.polarization, "VV");
    assert.equal(req.goldstein_enabled, true);
    assert.equal(req.goldstein_alpha, 0.65);
    assert.equal(req.unwrap_method, "quality_guided");
    assert.equal(req.coherence_threshold, 0.35);
    assert.equal(req.min_component_pixels, 128);
    // Untouched multilook_range/multilook_azimuth must NOT be forwarded so native [2, 2] default holds
    assert.equal(req.multilook_x, undefined);
    assert.equal(req.multilook_y, undefined);
    assert.equal(req.streaming_mode, true);
    assert.equal(req.ram_budget_mb, 4096);
    assert.equal(req.tile_size, 1024);
    assert.equal(req.tile_overlap, 64);
    assert.equal(req.unwrapper_backend, "snaphu_tile");

    // 3. Emit fractional [0.0, 1.0] progress event and verify [55%] formatting + Cancel routing
    await act(async () => {
      progressHandler?.({
        stage: "unwrap",
        progress: 0.55,
        message: "Unwrapping tile 2/4",
      });
    });
    await waitFor(() => {
      assert.match(view.container.textContent ?? "", /\[55%\] unwrap: Unwrapping tile 2\/4/);
    });

    fireEvent.click(view.getByTestId("insar-pipeline-quick-cancel-btn"));
    await waitFor(() => {
      assert.ok(invoked.some((c) => c.command === "cancel_nisar_gslc_job"));
    });

    // Settle in-flight run promise cleanly inside act()
    await act(async () => {
      resolveRun({
        output_dir: "/tmp/proj-nisar-1/out",
        qc_report: {
          mean_coherence: 0.72,
          total_elapsed_ms: 1500,
        },
        wgs84_bbox: [-118.4, 34.1, -117.6, 34.9],
      });
    });
  });

  it("InsarStandardWorkbenchView persists, preflights, runs, and cancels NISAR .h5 SBAS with strict backend xml_path enforcement", async () => {
    const invoked: Array<{ command: string; args?: Record<string, unknown> }> = [];
    const persistedEpochs: Array<{ tiff_path: string; xml_path: string }> = [];
    let resolveSbas!: (v: unknown) => void;

    const inspection = makeInspection(SOP02_RECIPE, {
      local_sbas_inputs: {
        epochs: [
          { date: "20260101", tiff_path: "/data/NISAR_20260101.h5", xml_path: "", eof_path: null },
          { date: "20260113", tiff_path: "/data/NISAR_20260113.h5", xml_path: "", eof_path: null },
        ],
        dem_path: null,
      },
      param_overrides: {
        streaming_mode: true,
        ram_budget_mb: 2048,
        tile_size: 2048,
        tile_overlap: 128,
        unwrapper_backend: "rust_mcf_tile",
        multilook_range: 4,
        multilook_azimuth: 4,
        coherence_threshold: 0.3,
      },
    });
    const entry: InsarProjectIndexEntry = {
      project_id: inspection.manifest.project_id,
      name: inspection.manifest.name,
      root_dir: inspection.manifest.root_dir,
      active_recipe_id: inspection.manifest.active_recipe_id,
      updated_at: inspection.manifest.updated_at,
      exists_on_disk: true,
    };

    setInsarProjectTestAdapterForTests({
      listProjects: async () => [entry],
      inspectProject: async () => inspection,
      updateRecipe: async (req) => {
        // Enforce backend contract: every persisted single-file SBAS epoch must have non-empty xml_path
        for (const ep of req.local_sbas_inputs?.epochs ?? []) {
          if ((ep.subswaths?.length ?? 0) === 0) {
            assert.ok(
              ep.tiff_path.trim().length > 0 && ep.xml_path.trim().length > 0,
              "Backend requires non-empty tiff_path and xml_path for persisted SBAS epochs",
            );
            persistedEpochs.push({ tiff_path: ep.tiff_path, xml_path: ep.xml_path });
          }
        }
        return inspection;
      },
    });
    setNisarGslcTestTransportForTests({
      invoke: async <T,>(command: string, args?: Record<string, unknown>): Promise<T> => {
        invoked.push({ command, args });
        if (command === "preflight_nisar_gslc_pair") {
          return {
            ok: true,
            epsg: 32611,
            dx_m: 10,
            dy_m: 10,
            wavelength_m: 0.2384,
            overlap_width: 2048,
            overlap_height: 2048,
            overlap_ratio: 0.99,
            temporal_baseline_days: 12,
            master_date: "20260101",
            secondary_date: "20260113",
            pass_direction: "ASCENDING",
            warnings: [],
          } as T;
        }
        if (command === "run_nisar_gslc_sbas") {
          return (await new Promise((resolve) => {
            resolveSbas = resolve;
          })) as T;
        }
        if (command === "cancel_nisar_gslc_job") {
          return { cancelled: true } as T;
        }
        throw new Error(`Unexpected command: ${command}`);
      },
      listen: async () => () => undefined,
    });

    const view = render(
      <I18nProvider>
        <InsarStandardWorkbenchView
          active
          onSwitchToClassicStep={() => undefined}
          earthdataReady
          creditsSummary="100"
          mintpyReady
          mintpyLabel="MintPy"
          condaEnvPath="/opt/nisar-env"
          assistantOpen={false}
          onToggleAssistant={() => undefined}
          onOpenAccountSettings={() => undefined}
          scenes={[]}
          pairingNetwork={null}
          availableStacks={[]}
          jobsPanelNode={null}
          pipelineState={null}
          hasResults={false}
          resultMeta={null}
          modeQuality={null}
          workspaceDir={null}
          logsTail={[]}
          logsByStep={[]}
        />
      </I18nProvider>,
    );

    await waitFor(() => {
      assert.equal(
        (view.getByTestId("insar-pipeline-quick-run-btn") as HTMLButtonElement).disabled,
        false,
      );
    });

    // Self-contained NISAR .h5 SBAS rows hide xml_path/eof_path and show self-contained badge
    assert.ok(view.getByTestId("insar-sbas-epoch-0-nisar-self-contained"));
    assert.equal(view.queryByTestId("insar-sbas-epoch-0-xml_path"), null);
    assert.equal(view.queryByTestId("insar-sbas-epoch-0-eof_path"), null);

    // 1. SBAS Preflight dispatches preflight_nisar_gslc_pair and persists normalized epochs
    fireEvent.click(view.getByTestId("insar-sbas-preflight-btn"));
    await waitFor(() => {
      assert.ok(invoked.some((c) => c.command === "preflight_nisar_gslc_pair"));
    });
    assert.ok(persistedEpochs.length >= 2);
    assert.equal(persistedEpochs[0].xml_path, "/data/NISAR_20260101.h5");

    // 2. SBAS Run dispatches run_nisar_gslc_sbas with explicit multilook overrides & coherence threshold
    fireEvent.click(view.getByTestId("insar-pipeline-quick-run-btn"));
    await waitFor(() => {
      assert.ok(invoked.some((c) => c.command === "run_nisar_gslc_sbas"));
    });
    const sbasReq = invoked.find((c) => c.command === "run_nisar_gslc_sbas")!.args
      ?.request as Record<string, unknown>;
    assert.deepEqual(sbasReq.epoch_h5_paths, [
      "/data/NISAR_20260101.h5",
      "/data/NISAR_20260113.h5",
    ]);
    assert.equal(sbasReq.conda_env_path, "/opt/nisar-env");
    assert.equal(sbasReq.coherence_threshold, 0.3);
    assert.equal(sbasReq.multilook_x, 4);
    assert.equal(sbasReq.multilook_y, 4);
    assert.equal(sbasReq.streaming_mode, true);

    fireEvent.click(view.getByTestId("insar-pipeline-quick-cancel-btn"));
    await waitFor(() => {
      assert.ok(invoked.some((c) => c.command === "cancel_nisar_gslc_job"));
    });

    await act(async () => {
      resolveSbas({
        output_dir: "/tmp/proj-nisar-1/sbas",
        pair_count: 1,
        completed_pairs: 1,
        resumed_pairs: 0,
        mintpy_ready_dir: "/tmp/proj-nisar-1/mintpy",
        warnings: [],
      });
    });
  });

  it("RemoteComputeSettingsSection locks probe engine, hides SSH/Slurm edit fields, and sends WSL2 sentinel + paths for local_wsl2 profiles", async () => {
    setWsl2PlatformOverrideForTests(false);
    const probedSpecs: InsarStackJobSpec[] = [];
    const wsl2Profile: RemoteSshProfileRecord = {
      profile_id: DEFAULT_WSL2_PROFILE_ID,
      display_name: "Local WSL2 (EOStage-ISCE3)",
      target_kind: "local_wsl2",
      host: "",
      port: 22,
      user: "",
      auth: { mode: "ssh_agent" },
      host_key_policy: "strict_yes",
      default_zone_r_root: "",
      default_zone_w_root: "/var/eostage",
      default_partition: "",
      default_account: null,
      connect_timeout_secs: 15,
      wsl2_target: {
        id: `local_wsl2:${DEFAULT_WSL2_DISTRO_NAME}`,
        distro_name: DEFAULT_WSL2_DISTRO_NAME,
        install_dir_win: "C:\\EOStage\\wsl2-isce3",
        work_root_posix: "/var/eostage",
        conda_env_dir: "/opt/eostage-env",
        gpu_enabled: true,
        network_policy: "deny",
      },
    };

    setRemoteComputeTestAdapterForTests({
      listProfiles: async () => [wsl2Profile],
      preflight: async (spec) => {
        probedSpecs.push(spec);
        return {
          spec,
          preflight: {
            passed: true,
            detected_binaries: { compass: "/opt/eostage-env/bin/s1_cslc.py" },
            engine_version: "ISCE3 0.24",
            zone_w_free_gb: 256.0,
            gpu_available: true,
            gpu_model: "RTX 4090",
            warnings: [],
            blockers: [],
          },
          planned_script_preview: "#!/bin/bash",
        };
      },
    });

    const view = render(
      <I18nProvider>
        <RemoteComputeSettingsSection />
      </I18nProvider>,
    );

    const card = await waitFor(() =>
      view.getByTestId(`remote-profile-item-${DEFAULT_WSL2_PROFILE_ID}`),
    );
    const cardText = card.textContent ?? "";
    assert.match(cardText, /WSL2 · EOStage-ISCE3/);
    assert.equal(cardText.includes("@:22"), false);

    // SSH-only and Slurm-only edit inputs must be hidden for local_wsl2
    assert.equal(view.container.querySelector("#rc-host"), null);
    assert.equal(view.container.querySelector("#rc-user"), null);
    assert.equal(view.container.querySelector("#rc-port"), null);
    assert.equal(view.container.querySelector("#rc-partition"), null);
    assert.equal(view.container.querySelector("#rc-account"), null);
    assert.equal(view.container.querySelector("#rc-host-key-policy"), null);
    assert.equal(view.container.querySelector("#rc-proxy-jump"), null);

    // Probe engine select is auto-locked to isce3_compass_nisar and disabled
    const engineSelect = view.getByTestId("remote-probe-engine-select") as HTMLSelectElement;
    assert.equal(engineSelect.value, "isce3_compass_nisar");
    assert.equal(engineSelect.disabled, true);

    // Transport traffic lights use WSL2-specific labels (never SSH/SLURM)
    const gridText = view.getByTestId("remote-preflight-grid").textContent ?? "";
    assert.match(gridText, /WSL2 (distro|发行版|ディストリ)/);
    assert.match(gridText, /(Local runtime|本地运行时|ローカル実行環境)/);
    assert.equal(gridText.includes("SSH"), false);
    assert.equal(gridText.includes("SLURM"), false);

    // Clicking probe sends strict sentinel slurm_partition + WSL2 Zone-R placeholder paths
    fireEvent.click(view.getByTestId("remote-preflight-test-btn"));
    await waitFor(() => {
      assert.equal(probedSpecs.length, 1);
    });
    assert.equal(probedSpecs[0].engine, "isce3_compass_nisar");
    assert.equal(probedSpecs[0].slurm_partition, DEFAULT_WSL2_SLURM_PARTITION_SENTINEL);
    assert.equal(probedSpecs[0].zone_r_slc_dir, "/mnt/c/eostage/slc");
    assert.equal(probedSpecs[0].zone_r_dem_path, "/mnt/c/eostage/dem.tif");
    assert.equal(probedSpecs[0].slurm_account, null);
  });

  it("RemoteComputeSettingsSection localizes WSL2_* probe errors and blockers with collapsed diagnostic details", async () => {
    const localWsl2Profile: RemoteSshProfileRecord = {
      profile_id: DEFAULT_WSL2_PROFILE_ID,
      display_name: "Local WSL2 (EOStage-ISCE3)",
      target_kind: "local_wsl2",
      wsl2_target: {
        id: `local_wsl2:${DEFAULT_WSL2_DISTRO_NAME}`,
        distro_name: DEFAULT_WSL2_DISTRO_NAME,
        install_dir_win: "C:\\EOStage\\wsl2-isce3",
        work_root_posix: "/var/eostage",
        conda_env_dir: "/opt/eostage-env",
        gpu_enabled: false,
        network_policy: "deny",
      },
      host: "",
      port: 22,
      user: "",
      auth: { mode: "ssh_agent" },
      host_key_policy: "strict_yes",
      known_hosts_file: null,
      proxy_jump: null,
      default_zone_r_root: "/mnt/c/eostage",
      default_zone_w_root: "/var/eostage",
      default_partition: DEFAULT_WSL2_SLURM_PARTITION_SENTINEL,
      default_account: null,
      connect_timeout_secs: 20,
    };

    let mode: "error" | "blocked" | "save_wsl2_err" = "error";
    setRemoteComputeTestAdapterForTests({
      listProfiles: async () => [
        {
          ...localWsl2Profile,
          wsl2_target: {
            ...localWsl2Profile.wsl2_target!,
            distro_name: "EOStage-CustomDev",
          },
        },
      ],
      upsertProfile: async () => {
        if (mode === "save_wsl2_err") {
          throw { code: "WSL2_INVALID_INSTALL_DIR", context: "bad dir" };
        }
        return localWsl2Profile;
      },
      preflight: async (spec) => {
        if (mode === "error") {
          throw {
            code: "WSL2_DISTRO_NOT_INSTALLED",
            context: "EOStage-CustomDev missing",
          };
        }
        return {
          plan: {
            plan_digest_sha256: "d2",
            slurm_job_name: "j2",
            slurm_submit_argv: ["wsl.exe"],
            stage_chain_count: 1,
            zone_w_run_dir: spec.zone_w_run_dir,
            script_previews: {},
          },
          preflight: {
            passed: false,
            engine: spec.engine,
            detected_binaries: {},
            zone_w_free_gb: 50,
            gpu_available: false,
            blockers: ["WSL2_INTEROP_NOT_HARDENED: wsl.conf missing appendWindowsPath=false"],
            warnings: [],
          },
        };
      },
    });

    const view = render(<RemoteComputeSettingsSection />);
    await waitFor(() => view.getByTestId("remote-preflight-test-btn"));

    // 1) probeError with custom distro_name & WSL2_DISTRO_NOT_INSTALLED
    fireEvent.click(view.getByTestId("remote-preflight-test-btn"));
    const probeErr = await waitFor(() => view.getByTestId("remote-probe-error"));
    assert.ok(probeErr.textContent?.includes("EOStage-CustomDev"), `expected custom distro name, got: ${probeErr.textContent}`);
    assert.equal(probeErr.textContent?.includes("EOStage-ISCE3"), false);
    const errDetails = probeErr.querySelector("details");
    assert.ok(errDetails !== null && errDetails.open === false);
    assert.ok(errDetails.textContent?.includes("WSL2_DISTRO_NOT_INSTALLED"));

    // 2) probeResult.preflight.blockers with WSL2_INTEROP_NOT_HARDENED
    mode = "blocked";
    fireEvent.click(view.getByTestId("remote-preflight-test-btn"));
    const blockerItem = await waitFor(() => {
      const el = view.container.querySelector("[data-blocker-code='WSL2_INTEROP_NOT_HARDENED']");
      assert.ok(el !== null);
      return el;
    });
    assert.ok(blockerItem.textContent?.includes("安全加固"));
    assert.equal(blockerItem.textContent?.includes("WSL2_INTEROP_NOT_HARDENED"), false);

    // 3) Profile save notice omits raw WSL2 code suffix from main text, tucked inside collapsed <details>
    mode = "save_wsl2_err";
    fireEvent.submit(view.getByTestId("remote-profile-form"));
    const noticeEl = await waitFor(() => view.getByTestId("remote-profile-notice"));
    assert.ok(noticeEl.textContent?.includes("安装目录路径"));
    const noticeMainSpan = noticeEl.querySelector("div > span");
    assert.ok(noticeMainSpan !== null);
    assert.equal(noticeMainSpan.textContent?.includes("WSL2_INVALID_INSTALL_DIR"), false);
    const noticeDetails = noticeEl.querySelector("details");
    assert.ok(noticeDetails !== null && noticeDetails.open === false);
    assert.ok(noticeDetails.textContent?.includes("WSL2_INVALID_INSTALL_DIR"));
  });

  it("RemoteComputeSettingsSection drops late probe errors when switching from distro A to distro B", async () => {
    const profileA: RemoteSshProfileRecord = {
      profile_id: "wsl2-alpha",
      display_name: "Alpha WSL2",
      target_kind: "local_wsl2",
      wsl2_target: {
        id: "local_wsl2:EOStage-Alpha",
        distro_name: "EOStage-Alpha",
        install_dir_win: "C:\\EOStage\\alpha",
        work_root_posix: "/var/eostage",
        conda_env_dir: "/opt/eostage-env",
        gpu_enabled: false,
        network_policy: "deny",
      },
      host: "",
      port: 22,
      user: "",
      auth: { mode: "ssh_agent" },
      host_key_policy: "strict_yes",
      known_hosts_file: null,
      proxy_jump: null,
      default_zone_r_root: "/mnt/c/eostage",
      default_zone_w_root: "/var/eostage",
      default_partition: DEFAULT_WSL2_SLURM_PARTITION_SENTINEL,
      default_account: null,
      connect_timeout_secs: 20,
    };
    const profileB: RemoteSshProfileRecord = {
      ...profileA,
      profile_id: "wsl2-beta",
      display_name: "Beta WSL2",
      wsl2_target: {
        ...profileA.wsl2_target!,
        id: "local_wsl2:EOStage-Beta",
        distro_name: "EOStage-Beta",
      },
    };

    let rejectAlpha!: (err: unknown) => void;
    setRemoteComputeTestAdapterForTests({
      listProfiles: async () => [profileA, profileB],
      preflight: async (spec) => {
        if (spec.target_profile_id === "wsl2-alpha") {
          return new Promise((_, reject) => {
            rejectAlpha = reject;
          });
        }
        throw new Error("unexpected beta probe");
      },
    });

    const view = render(<RemoteComputeSettingsSection />);
    await waitFor(() => view.getByTestId("remote-preflight-test-btn"));

    // Start probe on Alpha, then switch to Beta before Alpha rejects
    fireEvent.click(view.getByTestId("remote-preflight-test-btn"));
    fireEvent.click(view.getByTestId("remote-profile-item-wsl2-beta"));

    await act(async () => {
      rejectAlpha({ code: "WSL2_DISTRO_NOT_INSTALLED", context: "EOStage-Alpha missing" });
      await Promise.resolve();
    });

    // Late Alpha rejection must NOT appear while Beta is selected
    assert.equal(view.queryByTestId("remote-probe-error"), null);
  });

  it("InsarStandardWorkbenchView explicitly rejects mixed NISAR HDF5 + Sentinel-1 TIFF/XML SBAS stacks in both preflight and launch", async () => {
    const invoked: string[] = [];
    let recipeUpdates = 0;

    const inspection = makeInspection(SOP02_RECIPE, {
      local_sbas_inputs: {
        epochs: [
          { date: "20260101", tiff_path: "/data/NISAR_20260101.h5", xml_path: "", eof_path: null },
          { date: "20260113", tiff_path: "/data/NISAR_20260113.h5", xml_path: "", eof_path: null },
          {
            date: "20260125",
            tiff_path: "/data/s1a-iw1-slc-vv-20260125.tiff",
            xml_path: "/data/s1a-iw1-slc-vv-20260125.xml",
            eof_path: null,
          },
        ],
        dem_path: null,
      },
    });
    const entry: InsarProjectIndexEntry = {
      project_id: inspection.manifest.project_id,
      name: inspection.manifest.name,
      root_dir: inspection.manifest.root_dir,
      active_recipe_id: inspection.manifest.active_recipe_id,
      updated_at: inspection.manifest.updated_at,
      exists_on_disk: true,
    };

    setInsarProjectTestAdapterForTests({
      listProjects: async () => [entry],
      inspectProject: async () => inspection,
      updateRecipe: async () => {
        recipeUpdates += 1;
        return inspection;
      },
    });
    setNisarGslcTestTransportForTests({
      invoke: async <T,>(command: string): Promise<T> => {
        invoked.push(command);
        throw new Error(`Unexpected command: ${command}`);
      },
      listen: async () => () => undefined,
    });

    const view = render(
      <I18nProvider>
        <InsarStandardWorkbenchView
          active
          onSwitchToClassicStep={() => undefined}
          earthdataReady
          creditsSummary="100"
          mintpyReady
          mintpyLabel="MintPy"
          assistantOpen={false}
          onToggleAssistant={() => undefined}
          onOpenAccountSettings={() => undefined}
          scenes={[]}
          pairingNetwork={null}
          availableStacks={[]}
          jobsPanelNode={null}
          pipelineState={null}
          hasResults={false}
          resultMeta={null}
          modeQuality={null}
          workspaceDir={null}
          logsTail={[]}
          logsByStep={[]}
        />
      </I18nProvider>,
    );

    await waitFor(() => {
      assert.ok(view.getByTestId("insar-sbas-preflight-btn"));
    });

    // 1. Preflight rejects mixed stack without calling backend
    fireEvent.click(view.getByTestId("insar-sbas-preflight-btn"));
    await waitFor(() => {
      assert.match(
        view.container.textContent ?? "",
        /(Cannot mix NISAR GSLC|无法在同一 SBAS 时序栈中混用 NISAR GSLC|同一の SBAS スタック内で NISAR GSLC)/,
      );
    });
    assert.equal(invoked.length, 0);
    assert.equal(recipeUpdates, 0);

    // 2. Launch/Run rejects mixed stack without calling backend
    fireEvent.click(view.getByTestId("insar-pipeline-quick-run-btn"));
    await waitFor(() => {
      assert.match(
        view.container.textContent ?? "",
        /(Cannot mix NISAR GSLC|无法在同一 SBAS 时序栈中混用 NISAR GSLC|同一の SBAS スタック内で NISAR GSLC)/,
      );
    });
    assert.equal(invoked.length, 0);
    assert.equal(recipeUpdates, 0);
  });

  it("InsarStandardWorkbenchView NISAR SBAS preflight sorts 3 unsorted epochs with k_nearest=1 into chain e1-e2, e2-e3 and surfaces 0-pair warning when exceeding max_temporal_baseline_days", async () => {
    const preflightPairs: Array<[string, string]> = [];

    const chainInspection = makeInspection(SOP02_RECIPE, {
      local_sbas_inputs: {
        epochs: [
          { date: "20260125", tiff_path: "/data/NISAR_20260125.h5", xml_path: "", eof_path: null },
          { date: "20260101", tiff_path: "/data/NISAR_20260101.h5", xml_path: "", eof_path: null },
          { date: "20260113", tiff_path: "/data/NISAR_20260113.h5", xml_path: "", eof_path: null },
        ],
        dem_path: null,
      },
      param_overrides: {
        max_temporal_baseline_days: 60,
        k_nearest: 1,
      },
    });
    const entry: InsarProjectIndexEntry = {
      project_id: chainInspection.manifest.project_id,
      name: chainInspection.manifest.name,
      root_dir: chainInspection.manifest.root_dir,
      active_recipe_id: chainInspection.manifest.active_recipe_id,
      updated_at: chainInspection.manifest.updated_at,
      exists_on_disk: true,
    };

    setInsarProjectTestAdapterForTests({
      listProjects: async () => [entry],
      inspectProject: async () => chainInspection,
      updateRecipe: async () => chainInspection,
    });
    setNisarGslcTestTransportForTests({
      invoke: async <T,>(command: string, args?: Record<string, unknown>): Promise<T> => {
        if (command === "preflight_nisar_gslc_pair") {
          const req = args?.request as { master_h5: string; secondary_h5: string };
          preflightPairs.push([req.master_h5, req.secondary_h5]);
          return {
            ok: true,
            epsg: 32611,
            dx_m: 10,
            dy_m: 10,
            wavelength_m: 0.2384,
            overlap_width: 2048,
            overlap_height: 2048,
            overlap_ratio: 0.99,
            temporal_baseline_days: 12,
            pass_direction: "ASCENDING",
            warnings: [],
          } as T;
        }
        throw new Error(`Unexpected command: ${command}`);
      },
      listen: async () => () => undefined,
    });

    const view = render(
      <I18nProvider>
        <InsarStandardWorkbenchView
          active
          onSwitchToClassicStep={() => undefined}
          earthdataReady
          creditsSummary="100"
          mintpyReady
          mintpyLabel="MintPy"
          assistantOpen={false}
          onToggleAssistant={() => undefined}
          onOpenAccountSettings={() => undefined}
          scenes={[]}
          pairingNetwork={null}
          availableStacks={[]}
          jobsPanelNode={null}
          pipelineState={null}
          hasResults={false}
          resultMeta={null}
          modeQuality={null}
          workspaceDir={null}
          logsTail={[]}
          logsByStep={[]}
        />
      </I18nProvider>,
    );

    await waitFor(() => {
      assert.ok(view.getByTestId("insar-sbas-preflight-btn"));
    });

    fireEvent.click(view.getByTestId("insar-sbas-preflight-btn"));
    await waitFor(() => {
      assert.equal(preflightPairs.length, 2);
    });
    assert.deepEqual(preflightPairs, [
      ["/data/NISAR_20260101.h5", "/data/NISAR_20260113.h5"],
      ["/data/NISAR_20260113.h5", "/data/NISAR_20260125.h5"],
    ]);
    view.unmount();

    // Now verify 0-pair disconnected warning when epochs exceed max_temporal_baseline_days
    const spacedInspection = makeInspection(SOP02_RECIPE, {
      local_sbas_inputs: {
        epochs: [
          { date: "20260101", tiff_path: "/data/NISAR_20260101.h5", xml_path: "", eof_path: null },
          { date: "20260401", tiff_path: "/data/NISAR_20260401.h5", xml_path: "", eof_path: null },
        ],
        dem_path: null,
      },
      param_overrides: {
        max_temporal_baseline_days: 30,
        k_nearest: 3,
      },
    });
    setInsarProjectTestAdapterForTests({
      listProjects: async () => [entry],
      inspectProject: async () => spacedInspection,
      updateRecipe: async () => spacedInspection,
    });

    const spacedView = render(
      <I18nProvider>
        <InsarStandardWorkbenchView
          active
          onSwitchToClassicStep={() => undefined}
          earthdataReady
          creditsSummary="100"
          mintpyReady
          mintpyLabel="MintPy"
          assistantOpen={false}
          onToggleAssistant={() => undefined}
          onOpenAccountSettings={() => undefined}
          scenes={[]}
          pairingNetwork={null}
          availableStacks={[]}
          jobsPanelNode={null}
          pipelineState={null}
          hasResults={false}
          resultMeta={null}
          modeQuality={null}
          workspaceDir={null}
          logsTail={[]}
          logsByStep={[]}
        />
      </I18nProvider>,
    );

    await waitFor(() => {
      assert.ok(spacedView.getByTestId("insar-sbas-preflight-btn"));
    });
    fireEvent.click(spacedView.getByTestId("insar-sbas-preflight-btn"));
    await waitFor(() => {
      assert.match(
        spacedView.container.textContent ?? "",
        /(No SBAS pairs formed|未生成任何 SBAS 干涉对|SBAS ペアが形成されませんでした)/,
      );
    });
  });
});
