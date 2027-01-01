import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { waitFor } from "@testing-library/react";
import { InsarNodeInspector } from "@/components/desktop/InsarNodeInspector";
import {
  InsarRemoteComputePanel,
  REMOTE_JOB_SPECS_STORAGE_KEY,
} from "@/components/desktop/InsarRemoteComputePanel";
import { setWsl2PlatformOverrideForTests } from "@/shell/api/wsl2Runtime";
import {
  deriveFreshRemoteRunDir,
  registerRemotePullbackLayer,
  setRemoteComputeTestAdapterForTests,
  type InsarStackJobSpec,
  type RemoteJobRecord,
  type RemotePreflightResponse,
  type RemotePullbackLandReceipt,
  type RemotePullbackRequest,
  type RemoteSshProfileRecord,
  type SubmittedJobHandle,
} from "@/shell/api/remoteCompute";
import type { InsarSopNode, InsarSopRecipe } from "@/shell/api/insarProject";
import { unifiedMapLayerStore } from "@/lib/mapLayers/unifiedMapLayerStore";

test.afterEach(() => {
  cleanup();
  setRemoteComputeTestAdapterForTests(null);
  unifiedMapLayerStore.resetForTest();
  if (typeof window !== "undefined" && window.localStorage) {
    window.localStorage.removeItem(REMOTE_JOB_SPECS_STORAGE_KEY);
  }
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
    detected_binaries: {
      "stackSentinel.py": "/opt/isce2/stackSentinel.py",
      snaphu: "/usr/bin/snaphu",
    },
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
    files_to_upload: [
      {
        remote_abs_path: "/scratch/insar/run.sbatch",
        content: "#!/bin/bash\nsrun topsApp.py\n",
        posix_mode: 0o755,
        sha256: "1122334455667788",
      },
    ],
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

  // Contradictory empty-params fallback must NOT appear when InsarRemoteComputePanel is mounted
  const text = view.container.textContent || "";
  assert.equal(text.includes("该节点无直接可调参数"), false);
  assert.equal(text.includes("no directly editable parameters"), false);

  // SNWE readout shows all 4 coordinates without truncation class
  const snweEl = await waitFor(() => view.getByTestId("remote-panel-aoi-snwe"));
  assert.equal(snweEl.className.includes("truncate"), false);
  assert.equal(snweEl.textContent, "34.10, 34.90, -118.40, -117.60");
  assert.match(snweEl.parentElement?.getAttribute("title") || "", /34\.10, 34\.90, -118\.40, -117\.60/);
});

test("InsarRemoteComputePanel: preflight -> inline submit confirm -> cancel -> retry generates a fresh run_id", async () => {
  const submittedSpecs: InsarStackJobSpec[] = [];
  let submitCount = 0;

  setRemoteComputeTestAdapterForTests({
    listProfiles: async () => [SAMPLE_PROFILE],
    listJobs: async () => ({ jobs: [], reconcile_warnings: [] }),
    preflight: async () => SAMPLE_PREFLIGHT,
    submit: async (args) => {
      submitCount += 1;
      submittedSpecs.push(args.spec);
      const handle: SubmittedJobHandle = {
        engine: args.spec.engine,
        project_id: args.spec.project_id,
        run_id: args.spec.run_id,
        plan_digest_sha256: args.plan.plan_digest_sha256,
        client_submission_token: `tok-submit-${submitCount}`,
        slurm_job_id: `54321${submitCount}`,
        slurm_job_name: `eostage-proj1-${submitCount}`,
        dependent_job_ids: [],
        zone_w_run_dir: args.spec.zone_w_run_dir,
        reused_existing_job: false,
      };
      return handle;
    },
    cancel: async (_profileId, token) => ({
      client_submission_token: token,
      cancelled_job_ids: ["543211"],
      already_terminal: false,
    }),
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

  // Max pullback input is locked to max=256
  const pullbackInput = view.getByTestId("remote-panel-max-pullback") as HTMLInputElement;
  assert.equal(pullbackInput.max, "256");

  // Run first preflight -> inline confirm card appears with core-hours & pullback MB
  fireEvent.click(view.getByTestId("remote-panel-preflight-btn"));
  await waitFor(() => view.getByTestId("remote-submit-confirm-card"));

  assert.match(view.getByTestId("remote-est-core-hours").textContent || "", /192/);
  assert.match(view.getByTestId("remote-est-pullback-mb").textContent || "", /256/);

  const submitBtn = view.getByTestId("remote-submit-confirm-btn");
  assert.equal(submitBtn.className.includes("eo-settings-btn-primary"), true);
  assert.equal(submitBtn.className.includes("bg-blue-600"), false);

  fireEvent.click(submitBtn);
  const supervisorCard = await waitFor(() => view.getByTestId("remote-job-supervisor-card"));
  assert.match(supervisorCard.textContent || "", /543211/);

  // Cancel job (two-step inline arm + confirm)
  fireEvent.click(view.getByTestId("remote-job-cancel-btn"));
  fireEvent.click(view.getByTestId("remote-job-cancel-btn"));
  await waitFor(() =>
    assert.equal(view.queryByTestId("remote-job-cancel-btn"), null),
  );

  // Retry with same params -> MUST generate a brand-new run_id (never reuse cancelled run_id)
  fireEvent.click(view.getByTestId("remote-panel-preflight-btn"));
  await waitFor(() => view.getByTestId("remote-submit-confirm-card"));
  fireEvent.click(view.getByTestId("remote-submit-confirm-btn"));

  await waitFor(() => assert.equal(submittedSpecs.length, 2));
  assert.notEqual(submittedSpecs[0].run_id, submittedSpecs[1].run_id);
  assert.notEqual(submittedSpecs[0].zone_w_run_dir, submittedSpecs[1].zone_w_run_dir);
  // Default isce2_tops_stack derives zone_r_aux_dir and zone_r_orbit_dir from zone_r_slc_dir parent
  assert.equal(submittedSpecs[0].zone_r_aux_dir, "/ro/sar/aux");
  assert.equal(submittedSpecs[0].zone_r_orbit_dir, "/ro/sar/orbits");
});

test("InsarRemoteComputePanel: restart auto-reconcile preserves saved opera_dolphin engine on pullback, shows warnings, and registers layer", async () => {
  const submissionKey = "tok-reconnected-dolphin-99";
  window.localStorage.setItem(
    REMOTE_JOB_SPECS_STORAGE_KEY,
    JSON.stringify({
      [submissionKey]: {
        engine: "opera_dolphin",
        zone_r_slc_dir: "/ro/opera/cslc",
        zone_r_dem_path: "/ro/opera/dem.tif",
        slurm_partition: "gpu-a100",
        zone_w_run_dir: "/scratch/insar/proj-1/remote-dolphin-099",
        max_pullback_bytes: 134_217_728,
      },
    }),
  );

  const reconciledJob: RemoteJobRecord = {
    client_submission_token: submissionKey,
    project_id: "proj-1",
    run_id: "remote-dolphin-099",
    profile_id: "hpc-01",
    plan_digest_sha256: "deadbeef1234",
    slurm_job_name: "eostage-proj1-099",
    slurm_job_id: "887766",
    dependent_job_ids: [],
    zone_w_run_dir: "/scratch/insar/proj-1/remote-dolphin-099",
    state: "succeeded",
    created_at_epoch_ms: Date.now() - 3600_000,
    updated_at_epoch_ms: Date.now(),
    last_exit_code: 0,
    last_reason: null,
    reconnect_history: [
      {
        timestamp_epoch_ms: Date.now() - 5000,
        reason: "reconciled on app startup via sacct",
        recovered_slurm_job_id: "887766",
        resulting_state: "succeeded",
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
    dolphin_handoff_hint: "dolphin_output",
    direct_velocity_h5_path: "/tmp/proj-1/04_Inversion_Runs/remote-stack-099/velocity.h5",
    quicklook_png_paths: ["/tmp/proj-1/04_Inversion_Runs/remote-stack-099/velocity_quicklook.png"],
    verified_files: ["qc_summary.json", "velocity_quicklook.png", "velocity.h5"],
    total_bytes: 12_582_912,
    manifest_registered: true,
    project_updated: true,
    project_id: "proj-1",
  };

  let capturedPullbackReq: RemotePullbackRequest | null = null;
  let completedReceipt: RemotePullbackLandReceipt | null = null;
  setRemoteComputeTestAdapterForTests({
    listProfiles: async () => [SAMPLE_PROFILE],
    listJobs: async (args) => {
      assert.equal(args?.reconcileActive, true);
      return {
        jobs: [reconciledJob],
        reconcile_warnings: ["hpc-02 unreachable during startup reconciliation"],
      };
    },
    pullback: async (req) => {
      capturedPullbackReq = req;
      return receipt;
    },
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

  // Reconcile warnings banner appears
  const warnBanner = await waitFor(() => view.getByTestId("remote-reconcile-warnings"));
  assert.match(warnBanner.textContent || "", /hpc-02 unreachable/);

  // Reconnected badge appears after startup reconciliation
  const reconnectBadge = await waitFor(() => view.getByTestId("remote-job-reconnect-badge"));
  assert.ok(reconnectBadge);

  // Pullback button uses .eo-settings-btn-primary and restores opera_dolphin engine & paths
  const pullbackBtn = await waitFor(() => view.getByTestId("remote-pullback-load-btn"));
  assert.equal(pullbackBtn.className.includes("eo-settings-btn-primary"), true);
  assert.equal(pullbackBtn.className.includes("bg-blue-600"), false);

  fireEvent.click(pullbackBtn);
  await waitFor(() => view.getByTestId("remote-pullback-receipt"));
  assert.equal(completedReceipt?.stack_id, "remote-stack-099");
  assert.equal(capturedPullbackReq?.spec.engine, "opera_dolphin");
  assert.equal(capturedPullbackReq?.handle.engine, "opera_dolphin");
  assert.equal(capturedPullbackReq?.spec.zone_r_slc_dir, "/ro/opera/cslc");
  assert.equal(capturedPullbackReq?.spec.slurm_partition, "gpu-a100");
  assert.equal(capturedPullbackReq?.project_root, "/tmp/proj-1");

  const projectWs = unifiedMapLayerStore.getWorkspaceSnapshot("insar:proj-1");
  const manualWs = unifiedMapLayerStore.getWorkspaceSnapshot("manual");
  assert.equal(projectWs.orderedLayerIds.includes("remote-hpc-remote-stack-099"), true);
  assert.equal(manualWs.orderedLayerIds.includes("remote-hpc-remote-stack-099"), true);
});

test("InsarRemoteComputePanel: disables pullback when projectRoot is missing (never passes '.') and parses ShellError cleanly", async () => {
  const succeededJob: RemoteJobRecord = {
    client_submission_token: "tok-no-root",
    project_id: "proj-no-root",
    run_id: "remote-no-root",
    profile_id: "hpc-01",
    plan_digest_sha256: "aaaa1111",
    slurm_job_name: "eostage-no-root",
    slurm_job_id: "776655",
    dependent_job_ids: [],
    zone_w_run_dir: "/scratch/insar/proj-no-root/remote-no-root",
    state: "succeeded",
    created_at_epoch_ms: Date.now() - 1000,
    updated_at_epoch_ms: Date.now(),
    reconnect_history: [],
  };

  let pullbackCalled = false;
  setRemoteComputeTestAdapterForTests({
    listProfiles: async () => [SAMPLE_PROFILE],
    listJobs: async () => ({ jobs: [succeededJob], reconcile_warnings: [] }),
    preflight: async () => {
      throw {
        code: "ERR_SSH_CONNECT_TIMEOUT",
        message_key: "remote_compute.ssh_timeout",
        context: "SSH handshake timed out after 15s",
      };
    },
    pullback: async () => {
      pullbackCalled = true;
      throw new Error("should not be called");
    },
  });

  const view = render(
    <InsarRemoteComputePanel
      projectId="proj-no-root"
      projectRoot={null}
      projectAoiBbox={[-118.4, 34.1, -117.6, 34.9]}
    />,
  );

  const pullbackBtn = (await waitFor(() =>
    view.getByTestId("remote-pullback-load-btn"),
  )) as HTMLButtonElement;
  assert.equal(pullbackBtn.disabled, true);
  assert.ok(view.getByTestId("remote-pullback-missing-root-hint"));

  fireEvent.click(pullbackBtn);
  assert.equal(pullbackCalled, false);

  // Trigger preflight ShellError and verify human-readable localized text + code badge (never "[object Object]")
  fireEvent.click(view.getByTestId("remote-panel-preflight-btn"));
  const errEl = await waitFor(() => view.getByTestId("remote-panel-error"));
  const errCodeEl = view.getByTestId("remote-panel-error-code");
  assert.equal((errEl.textContent || "").includes("[object Object]"), false);
  assert.equal(errCodeEl.textContent, "ERR_SSH_CONNECT_TIMEOUT");
  assert.match(errEl.textContent || "", /SSH 连接超时|SSH connection timed out/);
});

test("registerRemotePullbackLayer converges event + receipt registrations idempotently to 1 layer with full metadata and preserved style", () => {
  const stackId = "remote_hpc:isce2:run-evt-1";
  // Order 1: lightweight event first, then full receipt
  registerRemotePullbackLayer({
    projectId: "proj-event-test",
    stackId,
    runId: "remote_run-evt-1",
    quicklookPath: "/tmp/quicklook.png",
    bboxWgs84: [100.0, 20.0, 101.0, 21.0],
    productKind: "velocity",
  });
  registerRemotePullbackLayer({
    projectId: "proj-event-test",
    stackId,
    runId: "run-evt-1",
    quicklookPath: "/tmp/quicklook.png",
    bboxWgs84: [100.0, 20.0, 101.0, 21.0],
    totalBytes: 12_582_912,
    qcSummaryPath: "/tmp/qc_summary.json",
    verifiedFilesCount: 3,
  });

  // Simulate user customizing layer style before a late lightweight event arrives
  const layerId = `remote-hpc-${stackId}`;
  unifiedMapLayerStore.setLayerOpacity("insar:proj-event-test", layerId, 0.55);
  unifiedMapLayerStore.setLayerVisibility("insar:proj-event-test", layerId, false);

  // Order 2: late lightweight event must NOT duplicate layer, downgrade metadata, or clobber style
  registerRemotePullbackLayer({
    projectId: "proj-event-test",
    stackId,
    runId: "remote_run-evt-1",
    quicklookPath: "/tmp/quicklook.png",
    bboxWgs84: [100.0, 20.0, 101.0, 21.0],
    productKind: "velocity",
  });

  const projWs = unifiedMapLayerStore.getWorkspaceSnapshot("insar:proj-event-test");
  const manualWs = unifiedMapLayerStore.getWorkspaceSnapshot("manual");
  assert.equal(projWs.orderedLayerIds.length, 1);
  assert.equal(manualWs.orderedLayerIds.length, 1);
  const projLayer = projWs.layersById[layerId];
  assert.ok(projLayer);
  assert.equal(projLayer.origin, "insar_product");
  assert.equal(projLayer.subtitle, "12.0 MB");
  assert.equal(projLayer.metadata?.total_bytes, 12_582_912);
  assert.equal(projLayer.metadata?.qc_summary_path, "/tmp/qc_summary.json");
  assert.equal(projLayer.metadata?.verified_files_count, 3);
  assert.equal(projLayer.style.opacity, 0.55);
  assert.equal(projLayer.style.visible, false);
});

test("InsarRemoteComputePanel hydrates engine_kind slug and remote_work_root from backend RemoteComputeProjectBinding without localStorage", async () => {
  const agentJob: RemoteJobRecord = {
    client_submission_token: "tok-agent-dolphin",
    project_id: "proj-agent",
    run_id: "remote-agent-42",
    profile_id: "hpc-01",
    plan_digest_sha256: "cafe1234",
    slurm_job_name: "eostage-agent-42",
    slurm_job_id: "991122",
    dependent_job_ids: [],
    zone_w_run_dir: "/scratch/agent/run_42",
    state: "succeeded",
    created_at_epoch_ms: Date.now() - 2000,
    updated_at_epoch_ms: Date.now(),
    reconnect_history: [],
  };

  let capturedReq: RemotePullbackRequest | null = null;
  setRemoteComputeTestAdapterForTests({
    listProfiles: async () => [SAMPLE_PROFILE],
    listJobs: async () => ({ jobs: [agentJob], reconcile_warnings: [] }),
    pullback: async (req) => {
      capturedReq = req;
      return {
        stack_id: "remote_hpc:dolphin:remote-agent-42",
        stack_dir: "/tmp/proj-agent/03_Ifg_Stacks/remote_dolphin_remote-agent-42",
        handoff_dir: "/tmp/proj-agent/04_Inversion_Runs/remote_remote-agent-42",
        qc_summary_path: "/tmp/proj-agent/qc_summary.json",
        pullback_manifest_path: "/tmp/proj-agent/pullback_manifest.json",
        quicklook_png_paths: [],
        verified_files: ["qc_summary.json"],
        total_bytes: 1024,
        manifest_registered: true,
        project_updated: true,
        project_id: "proj-agent",
      };
    },
  });

  const view = render(
    <InsarRemoteComputePanel
      projectId="proj-agent"
      projectRoot="/tmp/proj-agent"
      projectAoiBbox={[-118.4, 34.1, -117.6, 34.9]}
      remoteComputeBinding={{
        profile_id: "hpc-01",
        engine_kind: "dolphin",
        remote_work_root: "/scratch/agent/run_42",
        last_run_id: "remote-agent-42",
        last_slurm_job_id: "991122",
      }}
    />,
  );

  await waitFor(() => {
    const zoneWInput = view.getByTestId("remote-panel-zone-w-run") as HTMLInputElement;
    // Hydrated binding must derive a fresh per-run directory distinct from the previous run
    assert.notEqual(zoneWInput.value, "/scratch/agent/run_42");
    assert.match(zoneWInput.value, /^\/scratch\/agent\/remote-\d{14}-[a-z0-9]{4}$/);
  });

  fireEvent.click(await waitFor(() => view.getByTestId("remote-pullback-load-btn")));
  await waitFor(() => assert.ok(capturedReq));
  assert.equal(capturedReq!.spec.engine, "opera_dolphin");
  assert.equal(capturedReq!.handle.engine, "opera_dolphin");
  // Pullback still reads the selected job exact previous run directory
  assert.equal(capturedReq!.spec.zone_w_run_dir, "/scratch/agent/run_42");
  // OPERA-compatible engine_params preserved on pullback (not empty {})
  assert.deepEqual(capturedReq!.spec.engine_params, {
    bandwidth_mode: "opera_s1_cslc",
    polarization: "VV",
  });
});

test("deriveFreshRemoteRunDir strips previous run segments and keeps clean parent roots intact", () => {
  assert.equal(
    deriveFreshRemoteRunDir("/scratch/agent/run_42", "remote-20261228-aa11", "remote-agent-42"),
    "/scratch/agent/remote-20261228-aa11",
  );
  assert.equal(
    deriveFreshRemoteRunDir("/scratch/proj/remote-20261227-1111/", "remote-20261228-aa11", "remote-20261227-1111"),
    "/scratch/proj/remote-20261228-aa11",
  );
  assert.equal(
    deriveFreshRemoteRunDir("/scratch/proj/custom-dir", "remote-20261228-aa11", "custom-dir"),
    "/scratch/proj/remote-20261228-aa11",
  );
  assert.equal(
    deriveFreshRemoteRunDir("/scratch/insar_runs", "remote-20261228-aa11"),
    "/scratch/insar_runs/remote-20261228-aa11",
  );
  assert.equal(deriveFreshRemoteRunDir("", "remote-20261228-aa11"), "");
});

test("InsarRemoteComputePanel supplies and preserves OPERA-compatible engine_params for opera_dolphin", async () => {
  const preflightSpecs: InsarStackJobSpec[] = [];
  const submittedSpecs: InsarStackJobSpec[] = [];
  const pullbackReqs: RemotePullbackRequest[] = [];

  setRemoteComputeTestAdapterForTests({
    listProfiles: async () => [SAMPLE_PROFILE],
    listJobs: async () => ({ jobs: [], reconcile_warnings: [] }),
    preflight: async (spec) => {
      preflightSpecs.push(spec);
      return {
        ...SAMPLE_PREFLIGHT,
        preflight: { ...SAMPLE_PREFLIGHT.preflight, engine: spec.engine },
        plan: { ...SAMPLE_PREFLIGHT.plan, engine: spec.engine },
      };
    },
    submit: async ({ spec }) => {
      submittedSpecs.push(spec);
      return {
        engine: spec.engine,
        project_id: spec.project_id,
        run_id: spec.run_id,
        plan_digest_sha256: "d01f0101",
        client_submission_token: "tok-dolphin-opera",
        slurm_job_id: "551100",
        slurm_job_name: "eostage-dolphin-opera",
        dependent_job_ids: [],
        zone_w_run_dir: spec.zone_w_run_dir,
        reused_existing_job: false,
      };
    },
    poll: async (_profileId, token) => ({
      client_submission_token: token,
      slurm_job_id: "551100",
      state: "succeeded",
      reconnected: false,
      source: "sacct",
    }),
    pullback: async (req) => {
      pullbackReqs.push(req);
      return {
        stack_id: "remote_hpc:dolphin:run-dolphin",
        stack_dir: "/tmp/proj-d/03_Ifg_Stacks/dolphin",
        handoff_dir: "/tmp/proj-d/04_Inversion_Runs/dolphin",
        qc_summary_path: "/tmp/proj-d/qc_summary.json",
        pullback_manifest_path: "/tmp/proj-d/pullback_manifest.json",
        quicklook_png_paths: [],
        verified_files: ["qc_summary.json"],
        total_bytes: 512,
        manifest_registered: true,
        project_updated: true,
        project_id: "proj-d",
      };
    },
  });

  const view = render(
    <InsarRemoteComputePanel
      projectId="proj-d"
      projectRoot="/tmp/proj-d"
      projectAoiBbox={[-118.4, 34.1, -117.6, 34.9]}
    />,
  );

  await waitFor(() => view.getByTestId("remote-panel-engine-select"));
  fireEvent.click(view.getByTestId("remote-panel-engine-select"));
  fireEvent.click(view.getByRole("option", { name: /OPERA Dolphin/i }));

  // Default mode is opera_s1_cslc / VV
  await waitFor(() => view.getByTestId("remote-panel-dolphin-mode-select"));
  fireEvent.click(view.getByTestId("remote-panel-preflight-btn"));
  await waitFor(() => assert.equal(preflightSpecs.length, 1));
  assert.equal(preflightSpecs[0].sensor, "opera-cslc");
  assert.deepEqual(preflightSpecs[0].engine_params, {
    bandwidth_mode: "opera_s1_cslc",
    polarization: "VV",
  });

  // Switch to NISAR 40 MHz (defaults polarization to HH) and submit
  fireEvent.click(view.getByTestId("remote-panel-dolphin-mode-select"));
  fireEvent.click(view.getByRole("option", { name: /NISAR 40 MHz/i }));
  fireEvent.click(view.getByTestId("remote-panel-preflight-btn"));
  await waitFor(() => view.getByTestId("remote-submit-confirm-btn"));
  assert.equal(preflightSpecs[1].sensor, "NISAR");
  assert.deepEqual(preflightSpecs[1].engine_params, {
    bandwidth_mode: "nisar40_mhz",
    polarization: "HH",
  });

  fireEvent.click(view.getByTestId("remote-submit-confirm-btn"));
  await waitFor(() => assert.equal(submittedSpecs.length, 1));
  assert.equal(submittedSpecs[0].sensor, "NISAR");
  assert.deepEqual(submittedSpecs[0].engine_params, {
    bandwidth_mode: "nisar40_mhz",
    polarization: "HH",
  });

  // Change form back to OPERA S1 CSLC, poll to succeeded, and verify pullback preserves submitted NISAR HH params
  fireEvent.click(view.getByTestId("remote-panel-dolphin-mode-select"));
  fireEvent.click(view.getByRole("option", { name: /OPERA S1 CSLC/i }));
  fireEvent.click(view.getByTestId("remote-job-refresh-btn"));
  await waitFor(() => view.getByTestId("remote-pullback-load-btn"));
  fireEvent.click(view.getByTestId("remote-pullback-load-btn"));
  await waitFor(() => assert.equal(pullbackReqs.length, 1));
  assert.equal(pullbackReqs[0].spec.sensor, "NISAR");
  assert.deepEqual(pullbackReqs[0].spec.engine_params, {
    bandwidth_mode: "nisar40_mhz",
    polarization: "HH",
  });
});

test("InsarRemoteComputePanel lets user switch between multiple reconciled jobs for refresh, cancel, and pullback", async () => {
  const now = Date.now();
  const jobNewest: RemoteJobRecord = {
    client_submission_token: "tok-job-newest",
    project_id: "proj-multi",
    run_id: "remote-run-new",
    profile_id: "hpc-01",
    plan_digest_sha256: "aaaa0001",
    slurm_job_name: "eostage-new",
    slurm_job_id: "2002",
    dependent_job_ids: [],
    zone_w_run_dir: "/scratch/insar/proj-multi/remote-run-new",
    state: "running",
    created_at_epoch_ms: now - 1000,
    updated_at_epoch_ms: now,
    reconnect_history: [],
  };
  const jobOlder: RemoteJobRecord = {
    client_submission_token: "tok-job-older",
    project_id: "proj-multi",
    run_id: "remote-run-old",
    profile_id: "hpc-01",
    plan_digest_sha256: "bbbb0002",
    slurm_job_name: "eostage-old",
    slurm_job_id: "1001",
    dependent_job_ids: [],
    zone_w_run_dir: "/scratch/insar/proj-multi/remote-run-old",
    state: "succeeded",
    created_at_epoch_ms: now - 5000,
    updated_at_epoch_ms: now - 2000,
    reconnect_history: [],
  };

  const polledTokens: string[] = [];
  const cancelledTokens: string[] = [];
  const pullbackTargets: Array<{ token: string; zoneW: string }> = [];

  setRemoteComputeTestAdapterForTests({
    listProfiles: async () => [SAMPLE_PROFILE],
    listJobs: async () => ({ jobs: [jobOlder, jobNewest], reconcile_warnings: [] }),
    poll: async (_profileId, token) => {
      polledTokens.push(token);
      return {
        client_submission_token: token,
        slurm_job_id: token === "tok-job-newest" ? "2002" : "1001",
        state: token === "tok-job-newest" ? "running" : "succeeded",
        reconnected: false,
        source: "squeue",
      };
    },
    cancel: async (_profileId, token) => {
      cancelledTokens.push(token);
      return {
        client_submission_token: token,
        cancelled_job_ids: ["2002"],
        already_terminal: false,
      };
    },
    pullback: async (req) => {
      pullbackTargets.push({
        token: req.handle.client_submission_token,
        zoneW: req.spec.zone_w_run_dir,
      });
      return {
        stack_id: "remote_hpc:isce2:remote-run-old",
        stack_dir: "/tmp/proj-multi/03_Ifg_Stacks/old",
        handoff_dir: "/tmp/proj-multi/04_Inversion_Runs/old",
        qc_summary_path: "/tmp/proj-multi/qc_summary.json",
        pullback_manifest_path: "/tmp/proj-multi/pullback_manifest.json",
        quicklook_png_paths: [],
        verified_files: ["qc_summary.json"],
        total_bytes: 256,
        manifest_registered: true,
        project_updated: true,
        project_id: "proj-multi",
      };
    },
  });

  const view = render(
    <InsarRemoteComputePanel
      projectId="proj-multi"
      projectRoot="/tmp/proj-multi"
      projectAoiBbox={[-118.4, 34.1, -117.6, 34.9]}
    />,
  );

  // Starts on newest running job (#2002)
  const jobSelect = await waitFor(() => view.getByTestId("remote-job-select"));
  assert.match(view.getByTestId("remote-job-supervisor-card").textContent || "", /2002/);
  assert.ok(view.getByTestId("remote-job-cancel-btn"));

  // Switch to older succeeded job (#1001) and verify pullback targets exact job & zone_w_run_dir
  fireEvent.click(jobSelect);
  fireEvent.click(view.getByRole("option", { name: /remote-run-old/i }));
  await waitFor(() => {
    assert.match(view.getByTestId("remote-job-supervisor-card").textContent || "", /1001/);
  });
  fireEvent.click(view.getByTestId("remote-job-refresh-btn"));
  await waitFor(() => assert.deepEqual(polledTokens, ["tok-job-older"]));

  fireEvent.click(view.getByTestId("remote-pullback-load-btn"));
  await waitFor(() =>
    assert.deepEqual(pullbackTargets, [
      { token: "tok-job-older", zoneW: "/scratch/insar/proj-multi/remote-run-old" },
    ]),
  );

  // Switch back to newest running job (#2002) and verify cancel targets tok-job-newest
  fireEvent.click(view.getByTestId("remote-job-select"));
  fireEvent.click(view.getByRole("option", { name: /remote-run-new/i }));
  await waitFor(() => {
    assert.match(view.getByTestId("remote-job-supervisor-card").textContent || "", /2002/);
  });
  fireEvent.click(view.getByTestId("remote-job-cancel-btn"));
  fireEvent.click(view.getByTestId("remote-job-cancel-btn"));
  await waitFor(() => assert.deepEqual(cancelledTokens, ["tok-job-newest"]));
});

test("P1-12: InsarRemoteComputePanel invalidates preflight digest on ANY buildSpec input change (including AOI prop) and resets zoneWRunDir on project switch", async () => {
  let resolveSlowPreflight: ((v: RemotePreflightResponse) => void) | null = null;
  let preflightCalls = 0;

  const profileB: RemoteSshProfileRecord = {
    ...SAMPLE_PROFILE,
    profile_id: "hpc-01",
    default_zone_w_root: "/scratch/insar",
  };

  setRemoteComputeTestAdapterForTests({
    listProfiles: async () => [profileB],
    listJobs: async () => ({ jobs: [], reconcile_warnings: [] }),
    preflight: async () => {
      preflightCalls += 1;
      if (preflightCalls === 1) {
        return SAMPLE_PREFLIGHT;
      }
      return await new Promise<RemotePreflightResponse>((resolve) => {
        resolveSlowPreflight = resolve;
      });
    },
  });

  const view = render(
    <InsarRemoteComputePanel
      projectId="proj-alpha"
      projectRoot="/tmp/proj-alpha"
      projectAoiBbox={[-118.4, 34.1, -117.6, 34.9]}
    />,
  );

  await waitFor(() => {
    const zoneW = view.getByTestId("remote-panel-zone-w-run") as HTMLInputElement;
    assert.ok(zoneW.value.includes("/proj-alpha/"), `expected proj-alpha zoneWRunDir, got ${zoneW.value}`);
  });

  // 1. Run preflight -> confirm card renders
  fireEvent.click(view.getByTestId("remote-panel-preflight-btn"));
  await waitFor(() => view.getByTestId("remote-submit-confirm-card"));

  // 2. Parent changes projectAoiBbox (a buildSpec() input!) -> stale preflightResult MUST clear immediately
  view.rerender(
    <InsarRemoteComputePanel
      projectId="proj-alpha"
      projectRoot="/tmp/proj-alpha"
      projectAoiBbox={[-119.0, 35.0, -118.0, 36.0]}
    />,
  );
  await waitFor(() => {
    assert.ok(view.queryByTestId("remote-submit-confirm-card") === null);
  });

  // 3. Start an in-flight preflight, edit zoneWRunDir mid-flight -> stale response discarded & button not stuck busy
  fireEvent.click(view.getByTestId("remote-panel-preflight-btn"));
  await waitFor(() => assert.equal(preflightCalls, 2));
  const zoneWInput = view.getByTestId("remote-panel-zone-w-run") as HTMLInputElement;
  fireEvent.change(zoneWInput, { target: { value: "/scratch/insar/proj-alpha/edited-dir" } });
  resolveSlowPreflight?.(SAMPLE_PREFLIGHT);
  await new Promise((r) => setTimeout(r, 20));
  assert.ok(view.queryByTestId("remote-submit-confirm-card") === null);
  assert.equal((view.getByTestId("remote-panel-preflight-btn") as HTMLButtonElement).disabled, false);

  // 4. Switch projectId while panel remains mounted -> zoneWRunDir resets cleanly to proj-beta (no proj-alpha leak)
  view.rerender(
    <InsarRemoteComputePanel
      projectId="proj-beta"
      projectRoot="/tmp/proj-beta"
      projectAoiBbox={[-119.0, 35.0, -118.0, 36.0]}
    />,
  );
  await waitFor(() => {
    const nextZoneW = view.getByTestId("remote-panel-zone-w-run") as HTMLInputElement;
    assert.ok(
      nextZoneW.value.includes("/proj-beta/"),
      `expected proj-beta zoneWRunDir after project switch, got ${nextZoneW.value}`,
    );
    assert.equal(nextZoneW.value.includes("proj-alpha"), false);
  });
});

test("InsarRemoteComputePanel switches cleanly to Local WSL2 target view on non-Windows", async () => {
  setWsl2PlatformOverrideForTests(false);
  setRemoteComputeTestAdapterForTests({
    listProfiles: async () => [SAMPLE_PROFILE],
    listJobs: async () => ({ jobs: [], reconcile_warnings: [] }),
  });

  try {
    const view = render(
      <InsarRemoteComputePanel
        projectId="proj-wsl2"
        projectRoot="/tmp/proj-wsl2"
        projectAoiBbox={[-118.5, 34.0, -117.5, 35.0]}
      />,
    );

    await waitFor(() => {
      assert.ok(view.getByTestId("remote-panel-target-switcher"));
    });

    fireEvent.click(view.getByTestId("remote-panel-target-wsl2"));
    await waitFor(() => {
      assert.ok(view.getByTestId("wsl2-setup-wizard"));
      assert.ok(view.getByTestId("wsl2-non-windows-notice"));
    });

    fireEvent.click(view.getByTestId("remote-panel-target-ssh"));
    await waitFor(() => {
      assert.ok(view.getByTestId("remote-panel-preflight-btn"));
    });
  } finally {
    setWsl2PlatformOverrideForTests(null);
  }
});

test("P1-2: Local WSL2 target keeps job form, preflight, submit, and supervisor mounted below wizard without Slurm partition", async () => {
  const {
    DEFAULT_WSL2_DISTRO_NAME,
    DEFAULT_WSL2_PROFILE_ID,
    setWsl2RuntimeTestAdapterForTests,
  } = await import("@/shell/api/wsl2Runtime");

  const wsl2Profile: RemoteSshProfileRecord = {
    profile_id: DEFAULT_WSL2_PROFILE_ID,
    display_name: "Local WSL2 (EOStage-ISCE3)",
    target_kind: "local_wsl2",
    host: "localhost",
    port: 22,
    user: "eostage",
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

  const preflightSpecs: InsarStackJobSpec[] = [];
  const submittedSpecs: InsarStackJobSpec[] = [];

  setWsl2PlatformOverrideForTests(true);
  setWsl2RuntimeTestAdapterForTests({
    preflight: async () => ({
      available: true,
      host_supported: true,
      target_distro: DEFAULT_WSL2_DISTRO_NAME,
      distro_state: "stopped",
      distro_version: 2,
      sandbox_enforcement: "bwrap_ro_zone_r",
      bwrap_ro_verified: true,
      wsl_conf_hardened: true,
      ext4_free_gb: 80,
      gpu_available: true,
      gpu_model: "NVIDIA RTX 4080",
      detected_packages: { isce3: "0.24.0" },
      host_report: {
        available: true,
        host_supported: true,
        target_distro: DEFAULT_WSL2_DISTRO_NAME,
        distro_state: "stopped",
        distro_version: 2,
        host_status: {
          default_distribution: DEFAULT_WSL2_DISTRO_NAME,
          default_version: 2,
          wsl_version: "2.3.26.0",
          kernel_version: "5.15.167.4-microsoft-standard-WSL2",
          kernel_semver: [5, 15, 167],
          virtualization_disabled: false,
        },
        installed_distros: [
          {
            name: DEFAULT_WSL2_DISTRO_NAME,
            state: "stopped",
            version: 2,
            is_default: true,
          },
        ],
        supports_gpu: true,
        supports_dockerless_linux: true,
        blockers: [],
        warnings: [],
      },
      blockers: [],
      warnings: [],
    }),
  });
  setRemoteComputeTestAdapterForTests({
    listProfiles: async () => [SAMPLE_PROFILE, wsl2Profile],
    upsertProfile: async (p) => p,
    listJobs: async () => ({ jobs: [], reconcile_warnings: [] }),
    preflight: async (spec) => {
      preflightSpecs.push(spec);
      return {
        ...SAMPLE_PREFLIGHT,
        preflight: { ...SAMPLE_PREFLIGHT.preflight, engine: spec.engine },
        plan: { ...SAMPLE_PREFLIGHT.plan, engine: spec.engine },
      };
    },
    submit: async ({ spec }) => {
      submittedSpecs.push(spec);
      return {
        engine: spec.engine,
        project_id: spec.project_id,
        run_id: spec.run_id,
        plan_digest_sha256: "wsl2plan123",
        client_submission_token: "tok-wsl2-1",
        slurm_job_id: "wsl2-pid-99",
        slurm_job_name: "eostage-wsl2-1",
        dependent_job_ids: [],
        zone_w_run_dir: spec.zone_w_run_dir,
        reused_existing_job: false,
      };
    },
  });

  try {
    const view = render(
      <InsarRemoteComputePanel
        projectId="proj-wsl2-exec"
        projectRoot="/tmp/proj-wsl2-exec"
        projectAoiBbox={[-118.5, 34.0, -117.5, 35.0]}
      />,
    );

    await waitFor(() => {
      assert.ok(view.getByTestId("remote-panel-target-switcher"));
    });

    fireEvent.click(view.getByTestId("remote-panel-target-wsl2"));

    // Wizard AND job form must both be mounted; Slurm partition field must be hidden
    await waitFor(() => {
      assert.ok(view.getByTestId("wsl2-setup-wizard"));
      assert.ok(view.getByTestId("wsl2-ready-badge"));
      assert.ok(view.getByTestId("remote-panel-preflight-btn"));
    });
    assert.equal(view.queryByTestId("remote-panel-partition"), null);

    // Profile label displays WSL2 distro name instead of user@host
    const profileSelectText = view.getByTestId("remote-panel-profile-select").textContent ?? "";
    assert.match(profileSelectText, /WSL2 · EOStage-ISCE3/);
    assert.equal(profileSelectText.includes("@:22"), false);

    // Preflight & submit succeed with engine locked to isce3_compass_nisar and strict-identifier partition sentinel
    fireEvent.click(view.getByTestId("remote-panel-preflight-btn"));
    await waitFor(() => view.getByTestId("remote-submit-confirm-card"));
    assert.equal(preflightSpecs.length, 1);
    assert.equal(preflightSpecs[0].engine, "isce3_compass_nisar");
    assert.equal(preflightSpecs[0].slurm_partition, "wsl2-local");
    assert.match(preflightSpecs[0].slurm_partition, /^[A-Za-z0-9._][A-Za-z0-9._-]{0,63}$/);
    assert.equal(preflightSpecs[0].target_profile_id, DEFAULT_WSL2_PROFILE_ID);

    fireEvent.click(view.getByTestId("remote-submit-confirm-btn"));
    await waitFor(() => view.getByTestId("remote-job-supervisor-card"));
    assert.equal(submittedSpecs.length, 1);
    assert.equal(submittedSpecs[0].engine, "isce3_compass_nisar");
    assert.equal(submittedSpecs[0].target_profile_id, DEFAULT_WSL2_PROFILE_ID);
  } finally {
    setWsl2PlatformOverrideForTests(null);
    setWsl2RuntimeTestAdapterForTests(null);
  }
});

test("InsarRemoteComputePanel localizes WSL2_* errors (direct & embedded in REMOTE_PREFLIGHT_FAILED) and preflight blockers with raw codes tucked inside collapsed details", async () => {
  const { formatRemoteComputeError } = await import("../../shell/api/remoteCompute");
  const { setCurrentLocale } = await import("../../i18n");
  const tZh = (key: string, params?: Record<string, string | number>) => {
    const map: Record<string, string> = {
      "settings.remoteCompute.wsl2.blockers.WSL2_SANDBOX_UNAVAILABLE": "发行版内缺少可用的 bubblewrap（bwrap）只读沙箱，无法安全挂载数据。",
      "settings.remoteCompute.wsl2.blockers.WSL2_INTEROP_NOT_HARDENED": "wsl.conf 安全加固未完成，请点击重新安装或检查发行版配置。",
      "settings.remoteCompute.wsl2.blockers.WSL2_TRANSPORT_INIT": "无法初始化 WSL2 本地传输通道，请确认发行版可正常启动。",
      "settings.remoteCompute.wsl2.blockers.WSL2_DISTRO_NOT_INSTALLED": `尚未安装专用发行版「${params?.distro ?? "EOStage-ISCE3"}」，请点击下方一键安装或导入离线镜像包。`,
    };
    return map[key] ?? key;
  };

  for (const [input, expectedCode, expectedSnippet] of [
    [new Error("WSL2_SANDBOX_UNAVAILABLE: bubblewrap missing"), "WSL2_SANDBOX_UNAVAILABLE", "bubblewrap"],
    ["WSL2_INTEROP_NOT_HARDENED: appendWindowsPath=true", "WSL2_INTEROP_NOT_HARDENED", "安全加固"],
    [{ code: "WSL2_TRANSPORT_INIT", context: "wsl.exe exited 1" }, "WSL2_TRANSPORT_INIT", "传输通道"],
    [
      { code: "REMOTE_PREFLIGHT_FAILED", context: "WSL2_DISTRO_NOT_INSTALLED: EOStage-ISCE3 missing" },
      "WSL2_DISTRO_NOT_INSTALLED",
      "尚未安装专用发行版",
    ],
  ] as const) {
    const res = formatRemoteComputeError(input, tZh);
    assert.equal(res.code, expectedCode);
    assert.ok(res.summary.includes(expectedSnippet), `${expectedCode}: ${res.summary}`);
    assert.equal(res.summary.includes(expectedCode), false);
    assert.ok(res.detail && res.detail.includes(expectedCode));
  }

  // Custom distro_name must appear truthfully instead of hardcoded EOStage-ISCE3
  const customDistroRes = formatRemoteComputeError(
    { code: "REMOTE_PREFLIGHT_FAILED", context: "WSL2_DISTRO_NOT_INSTALLED: EOStage-Lab" },
    tZh,
    { distroName: "EOStage-Lab" },
  );
  assert.ok(customDistroRes.summary.includes("EOStage-Lab"));
  assert.equal(customDistroRes.summary.includes("EOStage-ISCE3"), false);

  setCurrentLocale("zh-CN");
  const {
    setWsl2PlatformOverrideForTests,
    setWsl2RuntimeTestAdapterForTests,
    DEFAULT_WSL2_DISTRO_NAME,
  } = await import("@/shell/api/wsl2Runtime");
  setWsl2PlatformOverrideForTests(true);
  setWsl2RuntimeTestAdapterForTests({
    preflight: async () => ({
      available: true,
      host_supported: true,
      target_distro: DEFAULT_WSL2_DISTRO_NAME,
      distro_state: "stopped",
      distro_version: 2,
      sandbox_enforcement: "bwrap_ro_zone_r",
      bwrap_ro_verified: true,
      wsl_conf_hardened: true,
      ext4_free_gb: 90,
      gpu_available: false,
      detected_packages: {},
      host_report: {
        available: true,
        host_supported: true,
        target_distro: DEFAULT_WSL2_DISTRO_NAME,
        distro_state: "stopped",
        host_status: { virtualization_disabled: false, wsl_version: "2.3.0", kernel_version: "5.15.167", kernel_semver: [5, 15, 167] },
        installed_distros: [],
        supports_gpu: false,
        supports_dockerless_linux: true,
        blockers: [],
        warnings: [],
      },
      blockers: [],
      warnings: [],
    }),
  });
  let mode: "error" | "blocked" = "error";
  setRemoteComputeTestAdapterForTests({
    listProfiles: async () => [SAMPLE_PROFILE],
    listJobs: async () => ({ jobs: [], reconcile_warnings: [] }),
    preflight: async (spec) => {
      if (mode === "error") {
        throw {
          code: "REMOTE_PREFLIGHT_FAILED",
          context: "WSL2_DISTRO_NOT_INSTALLED: EOStage-ISCE3 missing",
        };
      }
      return {
        plan: {
          plan_digest_sha256: "d1",
          slurm_job_name: "j1",
          slurm_submit_argv: ["sbatch"],
          stage_chain_count: 1,
          zone_w_run_dir: spec.zone_w_run_dir,
          script_previews: {},
        },
        preflight: {
          passed: false,
          engine: spec.engine,
          detected_binaries: {},
          zone_w_free_gb: 100,
          gpu_available: false,
          blockers: ["WSL2_SANDBOX_UNAVAILABLE: bubblewrap (bwrap) not found in LocalWsl2 PATH"],
          warnings: [],
        },
      };
    },
  });

  try {
    const view = render(
      <InsarRemoteComputePanel
        projectId="proj-wsl2-loc"
        projectRoot="/tmp/proj-wsl2-loc"
        projectAoiBbox={[-118.5, 34.0, -117.5, 35.0]}
      />,
    );
    await waitFor(() => view.getByTestId("remote-panel-preflight-btn"));
    fireEvent.change(view.getByTestId("remote-panel-zone-r-slc"), { target: { value: "/data/slc" } });
    fireEvent.change(view.getByTestId("remote-panel-zone-r-dem"), { target: { value: "/data/dem.tif" } });
    fireEvent.change(view.getByTestId("remote-panel-zone-w-run"), { target: { value: "/scratch/run" } });
    fireEvent.change(view.getByTestId("remote-panel-partition"), { target: { value: "compute" } });

    // 1) REMOTE_PREFLIGHT_FAILED embedding WSL2_DISTRO_NOT_INSTALLED -> natural zh-CN text + collapsed <details>
    fireEvent.click(view.getByTestId("remote-panel-preflight-btn"));
    const errEl = await waitFor(() => view.getByTestId("remote-panel-error"));
    assert.ok(errEl.textContent?.includes("尚未安装专用发行版"));
    const errDetails = errEl.querySelector("details");
    assert.ok(errDetails !== null && errDetails.open === false);
    assert.ok(errDetails.textContent?.includes("WSL2_DISTRO_NOT_INSTALLED"));

    // 2) preflight.blockers with WSL2_SANDBOX_UNAVAILABLE -> natural zh-CN text + collapsed <details>
    mode = "blocked";
    fireEvent.click(view.getByTestId("remote-panel-preflight-btn"));
    const blockedEl = await waitFor(() => view.getByTestId("remote-preflight-blocked"));
    assert.ok(blockedEl.textContent?.includes("bubblewrap（bwrap）只读沙箱"));
    const blockerRow = blockedEl.querySelector("[data-blocker-code='WSL2_SANDBOX_UNAVAILABLE']");
    assert.ok(blockerRow !== null);
    assert.equal(blockerRow.textContent?.includes("WSL2_SANDBOX_UNAVAILABLE"), false);
    const blockedDetails = blockedEl.querySelector("details");
    assert.ok(blockedDetails !== null && blockedDetails.open === false);
    assert.ok(blockedDetails.textContent?.includes("WSL2_SANDBOX_UNAVAILABLE"));
  } finally {
    setWsl2PlatformOverrideForTests(null);
    setWsl2RuntimeTestAdapterForTests(null);
  }
});
