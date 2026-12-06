import assert from "node:assert/strict";
import test from "node:test";
import { Hyp3Client, type Hyp3InvokeFn } from "./hyp3.ts";

test("Hyp3Client wraps every registered IPC command with Tauri camelCase arguments", async () => {
  const calls: Array<{ command: string; args?: Record<string, unknown> }> = [];
  const invoke: Hyp3InvokeFn = async (command, args) => {
    calls.push({ command, args });
    return {};
  };
  const client = new Hyp3Client(invoke);

  await client.getState();
  await client.savePrefs({
    deployment: "basic",
    default_output_dir: null,
    anonymize_remote_job_name: true,
    auto_download_succeeded: false,
  });
  await client.refreshAccountAndCosts("plus");
  await client.validateJobs("basic", []);
  await client.submitJobs("basic", []);
  await client.syncJobs("basic", "batch");
  await client.downloadFile("basic", "job", "file.zip", "/tmp/output");
  await client.cancelDownload("basic", "job", "file.zip");
  await client.openOutputDir({ deployment: "basic", workspace_dir: "/tmp/workspace" });
  await client.resolveBaselines(["S1A_ONE", "S1A_TWO"], "S1A_ONE");
  await client.inspectLocalProduct("basic", "job", "file.zip");
  await client.prepareMintpyWorkspace({
    deployment: "basic",
    batch_name: "batch",
    workspace_dir: "/tmp/workspace",
    use_gacos: false,
    tropo_method: "height_correlation",
    unwrap_error_method: "bridging_phase_closure",
    coherence_threshold: 0.42,
    reference_lalo: "31.86, 117.28",
  });

  assert.deepEqual(calls.map((call) => call.command), [
    "hyp3_get_state",
    "hyp3_save_prefs",
    "hyp3_refresh_account_and_costs",
    "hyp3_validate_jobs",
    "hyp3_submit_jobs",
    "hyp3_sync_jobs",
    "hyp3_download_file",
    "hyp3_cancel_download",
    "hyp3_open_output_dir",
    "hyp3_resolve_baselines",
    "hyp3_inspect_local_product",
    "hyp3_prepare_mintpy_workspace",
  ]);
  assert.deepEqual(calls[5].args, { deployment: "basic", nameFilter: "batch" });
  assert.deepEqual(calls[6].args, {
    deployment: "basic",
    jobId: "job",
    filename: "file.zip",
    outputDirOverride: "/tmp/output",
  });
  assert.deepEqual(calls[9].args, {
    granuleIds: ["S1A_ONE", "S1A_TWO"],
    referenceGranuleId: "S1A_ONE",
  });
  assert.deepEqual(calls[11].args, {
    request: {
      deployment: "basic",
      batch_name: "batch",
      workspace_dir: "/tmp/workspace",
      use_gacos: false,
      tropo_method: "height_correlation",
      unwrap_error_method: "bridging_phase_closure",
      coherence_threshold: 0.42,
      reference_lalo: "31.86, 117.28",
    },
  });
});
