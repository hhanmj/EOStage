import assert from "node:assert/strict";
import test from "node:test";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
  type DesktopShellBridge,
} from "./desktopShellBridge.ts";
import {
  agentRunSteer,
  agentRunSteerClear,
  agentRunSteerList,
  agentRunSteerWithdraw,
  agentSessionPinnedConstraintsList,
  agentSessionPinnedConstraintsRemove,
  agentSessionPinnedConstraintsUpsert,
  computeExportReproScript,
  computeReadQuicklookDataUrl,
  computeReadRunManifest,
  computeReadWorkspaceLineage,
  computeVerifyLineageChain,
  getCachedWorkspaceDetail,
  getCachedWorkspaceList,
  resetWorkspaceComputeMockState,
  slugifyWorkspaceName,
  validateMountAlias,
  workspaceV2Create,
  workspaceV2GetDetail,
  workspaceV2List,
  workspaceV2MountRemove,
  workspaceV2MountUpsert,
  workspaceV2SelectActive,
  workspaceV2SyncManifest,
} from "./workspaceComputeBridge.ts";
import {
  extractAppliedSteerIds,
  extractLatestCompactionStatus,
} from "../shell/api/agentStreamLogic.ts";
import type { AgentStreamEvent } from "../shell/api/agentBridgeTypes.ts";

test.afterEach(() => {
  clearTestDesktopShellBridge();
  resetWorkspaceComputeMockState();
});

test("slugifyWorkspaceName and validateMountAlias enforce Zone W scratch reservation", () => {
  assert.equal(slugifyWorkspaceName("Western Sichuan 2026!"), "western-sichuan-2026");
  assert.equal(slugifyWorkspaceName("   "), "workspace");
  assert.equal(validateMountAlias(""), "empty");
  assert.equal(validateMountAlias("scratch"), "reserved_scratch");
  assert.equal(validateMountAlias("SCRATCH"), "reserved_scratch");
  assert.equal(validateMountAlias("123bad"), "invalid_chars");
  assert.equal(validateMountAlias("sentinel_archive-1"), null);
});

test("Workspace V2 mock fallback supports CRUD, mounts, manifest sync, and cache-first reads", async () => {
  const initial = await workspaceV2List();
  assert.equal(initial.length, 1);
  assert.ok(getCachedWorkspaceList());

  const created = await workspaceV2Create({
    name: "InSAR Basin Study",
    root_dir: "/tmp/insar-basin",
    initial_spatial: { aoi_name: "Sichuan Basin" },
  });
  assert.equal(created.workspace.slug, "insar-basin-study");
  assert.equal(created.spatial_context?.aoi_name, "Sichuan Basin");

  const active = await workspaceV2SelectActive(created.workspace.workspace_id);
  assert.equal(active.active, true);
  assert.equal(
    getCachedWorkspaceDetail(created.workspace.workspace_id)?.workspace.name,
    "InSAR Basin Study",
  );

  const mount = await workspaceV2MountUpsert({
    workspace_id: created.workspace.workspace_id,
    alias: "sar_archive",
    uri_or_path: "/tmp/sar-ro",
    access_mode: "read_only_mount",
    media_hint: "SAR",
  });
  assert.equal(mount.zone, "R");
  assert.equal(mount.mount.alias, "sar_archive");

  await assert.rejects(
    () =>
      workspaceV2MountUpsert({
        workspace_id: created.workspace.workspace_id,
        alias: "scratch",
        uri_or_path: "/tmp/bad",
      }),
    /reserved/,
  );

  const synced = await workspaceV2SyncManifest(created.workspace.workspace_id);
  assert.equal(synced.manifest_synced, true);

  const removed = await workspaceV2MountRemove(created.workspace.workspace_id, "sar_archive");
  assert.equal(removed, true);
  const refreshed = await workspaceV2GetDetail(created.workspace.workspace_id);
  assert.equal(refreshed.mounts.length, 0);
});

test("GeoCompute fallback fails closed on missing run/quicklook and forwards to registered bridge", async () => {
  await assert.rejects(() => computeReadRunManifest("ws-default", "run-missing"), /not found/);
  await assert.rejects(() => computeExportReproScript("ws-default", "run-missing"), /not found/);
  await assert.rejects(() => computeReadQuicklookDataUrl("ws-default", "ql.png"), /unavailable/);

  const calls: string[] = [];
  registerTestDesktopShellBridge({
    kind: "tauri",
    agent: {
      computeReadWorkspaceLineage: async (wsId) => {
        calls.push(`lineage:${wsId}`);
        return {
          workspace_id: wsId,
          entries: [],
          total_entries: 0,
          chain_verified: true,
          chain_error: null,
        };
      },
      computeVerifyLineageChain: async (wsId) => {
        calls.push(`verify:${wsId}`);
        return { workspace_id: wsId, verified: true, entry_count: 2, error: null };
      },
      computeExportReproScript: async (wsId, runId) => {
        calls.push(`export:${wsId}:${runId}`);
        return {
          workspace_id: wsId,
          run_id: runId,
          filename: `repro_${runId}.py`,
          python_script: "print('ok')\n",
          script_sha256: "abc123",
          embedded_source: true,
        };
      },
    },
  } as unknown as DesktopShellBridge);

  const lineage = await computeReadWorkspaceLineage("ws-1");
  assert.equal(lineage.chain_verified, true);
  const verify = await computeVerifyLineageChain("ws-1");
  assert.equal(verify.entry_count, 2);
  const exported = await computeExportReproScript("ws-1", "run-9");
  assert.equal(exported.filename, "repro_run-9.py");
  assert.deepEqual(calls, ["lineage:ws-1", "verify:ws-1", "export:ws-1:run-9"]);
});

test("SteerQueue and Pinned Constraints mock fallback and stream extractors work cleanly", async () => {
  const s1 = await agentRunSteer("sess-1", "run-1", "steer", "Use EPSG:32648", "opt-1");
  const s2 = await agentRunSteer("sess-1", "run-1", "follow_up", "Export PNG quicklook", "opt-2");
  const list = await agentRunSteerList("sess-1", "run-1");
  assert.equal(list.length, 2);

  const withdrawn = await agentRunSteerWithdraw("sess-1", "run-1", s1.steer_id);
  assert.equal(withdrawn, true);
  assert.equal((await agentRunSteerList("sess-1", "run-1")).length, 1);

  const cleared = await agentRunSteerClear("sess-1", "run-1");
  assert.equal(cleared, 1);

  await agentSessionPinnedConstraintsUpsert("sess-1", {
    constraint_id: "c1",
    kind: "crs",
    label: "EPSG:32648",
    value_json: "\"EPSG:32648\"",
  });
  assert.equal((await agentSessionPinnedConstraintsList("sess-1")).length, 1);
  await agentSessionPinnedConstraintsRemove("sess-1", "c1");
  assert.equal((await agentSessionPinnedConstraintsList("sess-1")).length, 0);

  const streamEvents = [
    {
      seq: 1,
      kind: "steer_applied",
      payload: { steer_id: s2.steer_id, optimistic_id: "opt-2", channel: "follow_up", text: s2.text },
    },
    {
      seq: 2,
      kind: "compaction_status",
      payload: {
        phase: "completed",
        before_tokens: 92000,
        after_tokens: 24000,
        compacted_turns: 8,
        preserved_aoi: true,
        preserved_constraints_count: 3,
        preserved_mounts_count: 2,
      },
    },
  ] as unknown as AgentStreamEvent[];

  const applied = extractAppliedSteerIds(streamEvents);
  assert.equal(applied.has(s2.steer_id), true);
  assert.equal(applied.has("opt-2"), true);

  const compaction = extractLatestCompactionStatus(streamEvents);
  assert.ok(compaction);
  assert.equal(compaction.phase, "completed");
  assert.equal(compaction.before_tokens, 92000);
  assert.equal(compaction.after_tokens, 24000);
  assert.equal(compaction.preserved_aoi, true);
  assert.equal(compaction.preserved_constraints_count, 3);
  assert.equal(compaction.preserved_mounts_count, 2);
});
