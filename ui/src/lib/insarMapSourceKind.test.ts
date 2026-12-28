import test from "node:test";
import assert from "node:assert/strict";
import { resolveInsarMapSourceKindOverride } from "./insarMapSourceKind.ts";

test("resolveInsarMapSourceKindOverride maps remote_ssh_slurm to remote_hpc", () => {
  assert.equal(resolveInsarMapSourceKindOverride("remote_ssh_slurm"), "remote_hpc");
});

test("resolveInsarMapSourceKindOverride maps rust_local to local_rust_sbas", () => {
  assert.equal(resolveInsarMapSourceKindOverride("rust_local"), "local_rust_sbas");
});

test("resolveInsarMapSourceKindOverride returns null for other or unset engines", () => {
  assert.equal(resolveInsarMapSourceKindOverride("hyp3_cloud"), null);
  assert.equal(resolveInsarMapSourceKindOverride("local_mintpy"), null);
  assert.equal(resolveInsarMapSourceKindOverride(null), null);
  assert.equal(resolveInsarMapSourceKindOverride(undefined), null);
});
