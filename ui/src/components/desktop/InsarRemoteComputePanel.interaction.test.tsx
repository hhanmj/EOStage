import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { waitFor } from "@testing-library/react";
import { InsarNodeInspector } from "@/components/desktop/InsarNodeInspector";
import { InsarRemoteComputePanel } from "@/components/desktop/InsarRemoteComputePanel";
import {
  registerRemotePullbackLayer,
  setRemoteComputeTestAdapterForTests,
  type RemoteJobRecord,
  type RemotePreflightResponse,
  type RemotePullbackLandReceipt,
  type RemoteSshProfileRecord,
  type SubmittedJobHandle,
} from "@/shell/api/remoteCompute";
import type { InsarSopNode, InsarSopRecipe } from "@/shell/api/insarProject";
import {
  getMapLayerRegistrySnapshot,
  resetMapLayerRegistryForTest,
  selectRegistryOrderedLayers,
} from "@/lib/mapLayers/mapLayerRegistry";

test.afterEach(() => {
  cleanup();
  setRemoteComputeTestAdapterForTests(null);
  resetMapLayerRegistryForTest();
});

const SAMPLE_PROFILE: RemoteSshProfileRecord = {
  profile_id: "hpc-01",
  display_name: "University HPC",
  host: "login.univ.edu",
  port: 22,
  user: "researcher",
  auth: { mode: "ssh_agent" },
  host_key_policy: "strict_yes",
  known_hosts_file: null,
  proxy_jump: null,
  default_zone_r_root: "/ro/sar",
  default_zone_w_root: "/scratch/insar",
  default_partition: "gpu-v100",
  default_account: "sar-lab",
  connect_timeout_secs: 15,
};

const SAMPLE_PREFLIGHT: RemotePreflightResponse = {
  preflight: {
    engine: "isce2_tops_stack",
    passed: true,
    engine_version: "isce2-2.6.3",
    detected_binaries: { topsApp: "/opt/isce2/topsApp.py" },
    gpu_available: true,
    gpu_model: "NVIDIA V100",
    zone_r_readonly_verified: true,
    zone_w_free_gb: 812,
    license_status: "not_required",
    warnings: [],
    blockers: [],
  },
  plan: {
    engine: "isce2_tops_stack",
    plan_digest_sha256: "99887766554433221100",
    entry_sbatch_path: "/scratch/insar/run.sbatch",
    files_to_upload: [],
    slurm_submit_argv: ["sbatch", "/scratch/insar/run.sbatch"],
    stage_chain_count: 2,
    estimated_disk_gb: 48.5,
    empirical_guardrails_applied: ["tops_esd_overlap", "dem_wgs84_check"],
    warnings: [],
  },
};

const SAMPLE_L2_NODE: InsarSopNode = {
  node_id: "l2_hyp3_cloud_jobs",
  layer: "L2",
  order: 2,
  label_key: "panels.insarPipeline.nodeHyp3CloudJobs",
  locked_params: [],
  default_params: {},
  upstream_node_ids: ["l1_scene_pairing"],
  affected_param_keys: [],
};

const SAMPLE_RECIPE: InsarSopRecipe = {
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
      engine: "remote_ssh_slurm",
      support_state: "executable",
      label_key: "panels.insarSop.engineRemoteSshSlurm",
    },
  ],
  nodes: [SAMPLE_L2_NODE],
};

test("InsarNodeInspector mounts InsarRemoteComputePanel when L2 engine is remote_ssh_slurm", async () => {
  setRemoteComputeTestAdapterForTests({
    listProfiles: async () => [SAMPLE_PROFILE],
    listJobs: async () => ({ jobs: [], reconcile_warnings: [] }),
  });

  const view = render(
    <InsarNodeInspector
      projectId="proj-1"
      projectRoot="/tmp/proj-1"
      projectAoiBbox={[-118.4, 34.1, -117.6, 34.9]}
      recipe={SAMPLE_RECIPE}
      node={SAMPLE_L2_NODE}
      activeL2Engine="remote_ssh_slurm"
      qcReport={null}
      isStale={false}
      paramOverrides={{}}
      effectiveParams={{}}
      onUpdateParam={() => undefined}
      onResetSopDefaults={() => undefined}
      onSwitchToHyp3Cloud={() => undefined}
      onOpenClassicStep={() => undefined}
    />,
  );

  const panel = await waitFor(() => view.getByTestId("insar-remote-compute-panel"));
  assert.ok(panel);
});

test("InsarRemoteComputePanel: preflight -> inline submit confirm (core-hours & pullback cap) -> submit -> supervisor card", async () => {
  let submittedDigest: string | null | undefined = null;
  const submittedHandle: SubmittedJobHandle = {
    engine: "isce2_tops_stack",
    project_id: "proj-1",
    run_id: "remote-001",
    plan_digest_sha256: SAMPLE_PREFLIGHT.plan.plan_digest_sha256,
    client_submission_token: "tok-submit-1",
    slurm_job_id: "543210",
    slurm_job_name: "eostage-proj1",
    dependent_job_ids: [],
    zone_w_run_dir: "/scratch/insar/proj-1/remote-001",
    reused_existing_job: false,
  };

  setRemoteComputeTestAdapterForTests({
    listProfiles: async () => [SAMPLE_PROFILE],
    listJobs: async () => ({ jobs: [], reconcile_warnings: [] }),
    preflight: async () => SAMPLE_PREFLIGHT,
    submit: async (args) => {
      submittedDigest = args.expectedPlanDigestSha256;
      return submittedHandle;
    },
  });

  const view = render(
    <InsarRemoteComputePanel
      projectId="proj-1"
      projectRoot="/tmp/proj-1"
      projectAoiBbox={[-118.4, 34.1, -117.6, 34.9]}
    />,
  );

  // Wait for profile defaults to populate
  await waitFor(() => {
    const slcInput = view.getByTestId("remote-panel-zone-r-slc") as HTMLInputElement;
    assert.equal(slcInput.value, "/ro/sar/slc");
  });

  // Run zero-write preflight -> inline confirm card appears with core-hours & pullback MB
  fireEvent.click(view.getByTestId("remote-panel-preflight-btn"));
  const confirmCard = await waitFor(() => view.getByTestId("remote-submit-confirm-card"));
  assert.ok(confirmCard);

  // Default 8 CPUs * 12h * 2 stages = 192 CPU·h; default pullback cap = 256 MB
  assert.match(view.getByTestId("remote-est-core-hours").textContent || "", /192/);
  assert.match(view.getByTestId("remote-est-pullback-mb").textContent || "", /256/);

  // Primary confirm button uses .eo-settings-btn-primary (B4 contrast)
  const submitBtn = view.getByTestId("remote-submit-confirm-btn");
  assert.equal(submitBtn.className.includes("eo-settings-btn-primary"), true);
  assert.equal(submitBtn.className.includes("bg-blue-600"), false);

  fireEvent.click(submitBtn);
  const supervisorCard = await waitFor(() => view.getByTestId("remote-job-supervisor-card"));
  assert.ok(supervisorCard);
  assert.equal(submittedDigest, SAMPLE_PREFLIGHT.plan.plan_digest_sha256);
  assert.match(supervisorCard.textContent || "", /543210/);
});

test("InsarRemoteComputePanel: restart auto-reconcile shows reconnect badge & pullback registers layer in MapLayerRegistry", async () => {
  const reconciledJob: RemoteJobRecord = {
    client_submission_token: "tok-reconnected-99",
    project_id: "proj-1",
    run_id: "remote-099",
    profile_id: "hpc-01",
    plan_digest_sha256: "deadbeef1234",
    slurm_job_name: "eostage-proj1-099",
    slurm_job_id: "887766",
    dependent_job_ids: [],
    zone_w_run_dir: "/scratch/insar/proj-1/remote-099",
    state: "succeeded",
    created_at_epoch_ms: Date.now() - 3600_000,
    updated_at_epoch_ms: Date.now(),
    last_exit_code: 0,
    last_reason: null,
    reconnect_history: [
      {
        timestamp_epoch_ms: Date.now() - 5000,
        previous_state: "running",
        reconciled_state: "succeeded",
        source: "sacct",
        note: "reconciled on app startup",
      },
    ],
  };

  const receipt: RemotePullbackLandReceipt = {
    stack_id: "remote-stack-099",
    stack_dir: "/tmp/proj-1/03_Ifg_Stacks/remote-stack-099",
    handoff_dir: "/tmp/proj-1/04_Inversion_Runs/remote-stack-099",
    qc_summary_path: "/tmp/proj-1/04_Inversion_Runs/remote-stack-099/qc_summary.json",
    pullback_manifest_path: "/tmp/proj-1/04_Inversion_Runs/remote-stack-099/pullback_manifest.json",
    recommended_mintpy_cfg_path: null,
    dolphin_handoff_hint: null,
    direct_velocity_h5_path: "/tmp/proj-1/04_Inversion_Runs/remote-stack-099/velocity.h5",
    quicklook_png_paths: ["/tmp/proj-1/04_Inversion_Runs/remote-stack-099/velocity_quicklook.png"],
    verified_files: ["qc_summary.json", "velocity_quicklook.png", "velocity.h5"],
    total_bytes: 12_582_912,
    manifest_registered: true,
    project_updated: true,
    project_id: "proj-1",
  };

  let completedReceipt: RemotePullbackLandReceipt | null = null;
  setRemoteComputeTestAdapterForTests({
    listProfiles: async () => [SAMPLE_PROFILE],
    listJobs: async (args) => {
      assert.equal(args?.reconcileActive, true);
      return { jobs: [reconciledJob], reconcile_warnings: [] };
    },
    pullback: async () => receipt,
  });

  const view = render(
    <InsarRemoteComputePanel
      projectId="proj-1"
      projectRoot="/tmp/proj-1"
      projectAoiBbox={[-118.4, 34.1, -117.6, 34.9]}
      onPullbackComplete={(r) => {
        completedReceipt = r;
      }}
    />,
  );

  // Reconnected badge appears after startup reconciliation
  const reconnectBadge = await waitFor(() => view.getByTestId("remote-job-reconnect-badge"));
  assert.ok(reconnectBadge);

  // Pullback button uses .eo-settings-btn-primary and registers layer into MapLayerRegistry
  const pullbackBtn = await waitFor(() => view.getByTestId("remote-pullback-load-btn"));
  assert.equal(pullbackBtn.className.includes("eo-settings-btn-primary"), true);
  assert.equal(pullbackBtn.className.includes("bg-blue-600"), false);

  fireEvent.click(pullbackBtn);
  await waitFor(() => view.getByTestId("remote-pullback-receipt"));
  assert.equal(completedReceipt?.stack_id, "remote-stack-099");

  const snapshot = getMapLayerRegistrySnapshot();
  const projectLayers = selectRegistryOrderedLayers(snapshot, "insar:proj-1");
  const manualLayers = selectRegistryOrderedLayers(snapshot, "manual");
  assert.equal(projectLayers.some((l) => l.id === "remote-hpc-remote-stack-099"), true);
  assert.equal(manualLayers.some((l) => l.id === "remote-hpc-remote-stack-099"), true);
});

test("registerRemotePullbackLayer registers raster overlay with remote_hpc_pullback metadata", () => {
  const rec = registerRemotePullbackLayer({
    projectId: "proj-event-test",
    stackId: "stack-evt-1",
    runId: "run-evt-1",
    quicklookPath: "/tmp/quicklook.png",
    bboxWgs84: [100.0, 20.0, 101.0, 21.0],
    productKind: "velocity",
  });
  assert.ok(rec);
  assert.equal(rec.renderKind, "raster_image");
  assert.equal(rec.metadata?.source_kind, "remote_hpc_pullback");
  const layers = selectRegistryOrderedLayers(getMapLayerRegistrySnapshot(), "insar:proj-event-test");
  assert.equal(layers.length, 1);
  assert.equal(layers[0].id, "remote-hpc-stack-evt-1");
});
