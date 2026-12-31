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
  type RemoteSshProfileRecord,
} from "../../shell/api/remoteCompute";
import {
  DEFAULT_WSL2_DISTRO_NAME,
  DEFAULT_WSL2_PROFILE_ID,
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

describe("P1-3 NISAR GSLC gating, workbench execution wiring, and P1-2 settings display", () => {
  afterEach(() => {
    cleanup();
    setInsarProjectTestAdapterForTests(null);
    setNisarGslcTestTransportForTests(null);
    setRemoteComputeTestAdapterForTests(null);
    setWsl2PlatformOverrideForTests(null);
    setWsl2RuntimeTestAdapterForTests(null);
  });

  it("P1-3: InsarNodeInspector hides NisarGslcStreamingControls on Sentinel-1 TOPS Burst and shows + counts overrides on NISAR .h5 inputs", () => {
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
    // Params tab badge reflects 2 streaming overrides and Reset SOP defaults button appears
    assert.match(nisarView.getByTestId("insar-inspector-tab-params").textContent ?? "", /2/);
    fireEvent.click(nisarView.getByTestId("insar-reset-sop-defaults-btn"));
    assert.equal(resetCalled, true);
  });

  it("P1-3: InsarStandardWorkbenchView dispatches NISAR .h5 pair preflight/run/progress/cancel with streaming_mode overrides", async () => {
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

    // 2. Run pipeline dispatches run_nisar_gslc_pair with all 5 streaming overrides
    fireEvent.click(view.getByTestId("insar-pipeline-quick-run-btn"));
    await waitFor(() => {
      assert.ok(invoked.some((c) => c.command === "run_nisar_gslc_pair"));
    });
    const runCall = invoked.find((c) => c.command === "run_nisar_gslc_pair")!;
    const req = runCall.args?.request as Record<string, unknown>;
    assert.equal(req.master_h5, "/data/NISAR_L2_PR_GSLC_20260101.h5");
    assert.equal(req.secondary_h5, "/data/NISAR_L2_PR_GSLC_20260113.h5");
    assert.equal(req.streaming_mode, true);
    assert.equal(req.ram_budget_mb, 4096);
    assert.equal(req.tile_size, 1024);
    assert.equal(req.tile_overlap, 64);
    assert.equal(req.unwrapper_backend, "snaphu_tile");

    // 3. Emit progress event and verify Cancel routes to cancel_nisar_gslc_job
    await act(async () => {
      progressHandler?.({
        stage: "unwrap",
        progress: 55,
        message: "Unwrapping tile 2/4",
      });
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

  it("P1-3: InsarStandardWorkbenchView dispatches NISAR .h5 SBAS run and cancel", async () => {
    const invoked: Array<{ command: string; args?: Record<string, unknown> }> = [];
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

  it("P1-2: RemoteComputeSettingsSection renders WSL2 distro label instead of @:22 for local_wsl2 profiles", async () => {
    setWsl2PlatformOverrideForTests(false);
    const wsl2Profile: RemoteSshProfileRecord = {
      profile_id: DEFAULT_WSL2_PROFILE_ID,
      display_name: "Local WSL2 (EOStage-ISCE3)",
      target_kind: "local_wsl2",
      host: "",
      port: 22,
      user: "",
      auth: { mode: "ssh_agent" },
      host_key_policy: "strict_yes",
      default_zone_r_root: "/mnt/c/EOStage/data",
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
  });
});
