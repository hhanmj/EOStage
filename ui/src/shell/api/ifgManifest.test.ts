import test from "node:test";
import assert from "node:assert/strict";
import {
  hasIfgManifestTestAdapterForTests,
  ifgManifestImportLocalDir,
  ifgManifestList,
  ifgManifestOpenDir,
  ifgManifestPrepareWorkspace,
  ifgManifestRemoveStack,
  ifgManifestVerifyStack,
  setIfgManifestTestAdapterForTests,
  type IfgStackSummary,
} from "./ifgManifest.ts";

function makeSampleStack(): IfgStackSummary {
  return {
    stack_id: "local:abc123",
    name: "sample_local_stack",
    source_kind: "local_dir",
    source_deployment: null,
    root_dir: "/data/insar/sample",
    workspace_dir: null,
    product_count: 1,
    ready_product_count: 1,
    missing_path_count: 0,
    incomplete_layer_count: 0,
    corrupt_count: 0,
    total_bytes: 1024,
    has_conncomp_all: true,
    has_lv_phi_any: false,
    epoch_dates: ["20260913", "20260925"],
    duplicate_pair_warnings: [],
    job_types: ["INSAR_ISCE_BURST"],
    geometry_status: "ready",
    geometry_detail: null,
    crs_epsg: 32650,
    common_bounds: [0, 0, 100, 100],
    needs_clip_align: false,
    mintpy_ready: true,
    warnings: [],
    products: [],
    created_at: "2026-11-24T00:00:00Z",
    updated_at: "2026-11-24T00:00:00Z",
  };
}

test("ifgManifest API dispatches through test adapter cleanly", async () => {
  const sample = makeSampleStack();
  assert.equal(hasIfgManifestTestAdapterForTests(), false);

  setIfgManifestTestAdapterForTests({
    listManifests: async () => ({
      stacks: [sample],
      manifest_path: "/tmp/ifg_product_manifest.v1.json",
      reconciled_hyp3_count: 1,
    }),
    importLocalDir: async (req) => ({ ...sample, name: req.stack_name ?? sample.name }),
    verifyStack: async () => ({ ...sample, geometry_status: "ready" }),
    removeStack: async (id) => id === sample.stack_id,
    prepareWorkspace: async (req) => ({
      stack_id: req.stack_id,
      effective_input_dir: "/data/insar/sample",
      workspace_dir: req.workspace_dir ?? "/data/insar/ws",
      unpacked_pair_count: 1,
      total_pair_count: 1,
      valid_bperp_count: 1,
      cfg_path: "/data/insar/ws/smallbaselineApp.cfg",
      prep_script_path: "/data/insar/ws/prepare_hyp3_for_mintpy.py",
      bperp_file_path: "/data/insar/ws/bperp_file.txt",
      plot_script_path: "/data/insar/ws/plot_baseline_network.py",
      run_script_sh_path: "/data/insar/ws/run_mintpy.sh",
      run_script_ps1_path: "/data/insar/ws/run_mintpy.ps1",
      generated_files: ["smallbaselineApp.cfg"],
      warnings: [],
    }),
    openDir: async () => ({ opened_dir: "/data/insar/ws" }),
  });

  try {
    assert.equal(hasIfgManifestTestAdapterForTests(), true);
    const list = await ifgManifestList();
    assert.equal(list.stacks.length, 1);
    const imp = await ifgManifestImportLocalDir({ dir_path: "/data/insar/sample", stack_name: "renamed" });
    assert.equal(imp.name, "renamed");
    const ver = await ifgManifestVerifyStack({ stack_id: sample.stack_id, check_checksums: true });
    assert.equal(ver.geometry_status, "ready");
    const prep = await ifgManifestPrepareWorkspace({ stack_id: sample.stack_id, use_gacos: true });
    assert.equal(prep.effective_input_dir, "/data/insar/sample");
    const open = await ifgManifestOpenDir({ stack_id: sample.stack_id });
    assert.equal(open.opened_dir, "/data/insar/ws");
    assert.equal(await ifgManifestRemoveStack(sample.stack_id), true);
  } finally {
    setIfgManifestTestAdapterForTests(null);
  }
});

test("ifgManifest accepts nisar_gunw source kind as mintpy_ready", async () => {
  const nisarStack: IfgStackSummary = {
    ...makeSampleStack(),
    stack_id: "local:nisar001",
    name: "nisar_l2_gunw_subset",
    source_kind: "nisar_gunw",
    job_types: ["NISAR_L_GUNW_DESC"],
    crs_epsg: 32649,
    mintpy_ready: true,
  };
  setIfgManifestTestAdapterForTests({
    listManifests: async () => ({
      stacks: [nisarStack],
      manifest_path: "/tmp/ifg_product_manifest.v1.json",
      reconciled_hyp3_count: 0,
    }),
  });
  try {
    const res = await ifgManifestList();
    assert.equal(res.stacks[0].source_kind, "nisar_gunw");
    assert.equal(res.stacks[0].mintpy_ready, true);
  } finally {
    setIfgManifestTestAdapterForTests(null);
  }
});
