import assert from "node:assert/strict";
import test from "node:test";

import {
  createTauriDesktopShellBridge,
  type TauriBridgeDependencies,
} from "./desktopShellBridgeTauri.ts";

function bridgeWithRecorder(
  recorded: Array<{ cmd: string; args: unknown }>,
) {
  const deps: TauriBridgeDependencies = {
    invoke: async <T = unknown>(cmd: string, args?: unknown) => {
      recorded.push({ cmd, args });
      return { ok: true, queued: true, task_id: "geodata-nisar_hdf5_subset-test" } as T;
    },
    getCurrentWindow: () => ({
      minimize: async () => undefined,
      toggleMaximize: async () => undefined,
      close: async () => undefined,
      innerSize: async () => ({ width: 100, height: 100 }),
      startResizeDragging: async () => undefined,
    }),
    open: async () => null,
  };
  return createTauriDesktopShellBridge(deps, "tauri://localhost/", false);
}

test("nisarSubsetSubmitBackgroundBatch wraps payload inside { request } for Tauri IPC", async () => {
  const calls: Array<{ cmd: string; args: unknown }> = [];
  const bridge = bridgeWithRecorder(calls);
  const payload = {
    requests: [
      {
        url: "https://example.org/nisar/sample_gslc.h5",
        granule_id: "NISAR_S2_UR_GSLC_001",
        product_level: "GSLC",
        band: "S",
        bbox_wgs84: [78.48, 17.38, 78.51, 17.41],
        output_dir: "/data/nisar-subsets",
        frequencies: ["frequencyA"],
        datasets: ["HH"],
        estimated_subset_bytes: 1024,
      },
    ],
  };

  const res = await bridge.application!.nisarSubsetSubmitBackgroundBatch!(payload);
  assert.equal(res.ok, true);
  assert.equal(calls.length, 1);
  assert.equal(calls[0].cmd, "application_nisar_subset_submit_background_batch");
  assert.deepEqual(calls[0].args, { request: payload });
  assert.equal("requests" in (calls[0].args as Record<string, unknown>), false);
});

test("nisarSubsetSubmitBackground wraps payload inside { request } for Tauri IPC", async () => {
  const calls: Array<{ cmd: string; args: unknown }> = [];
  const bridge = bridgeWithRecorder(calls);
  const single = {
    url: "https://example.org/nisar/sample_gslc.h5",
    granule_id: "NISAR_S2_UR_GSLC_002",
    product_level: "GSLC",
    band: "S",
    bbox_wgs84: [78.48, 17.38, 78.51, 17.41],
    output_dir: "/data/nisar-subsets",
  };

  const res = await bridge.application!.nisarSubsetSubmitBackground!(single);
  assert.equal(res.ok, true);
  assert.equal(calls.length, 1);
  assert.equal(calls[0].cmd, "application_nisar_subset_submit_background");
  assert.deepEqual(calls[0].args, { request: single });
});
