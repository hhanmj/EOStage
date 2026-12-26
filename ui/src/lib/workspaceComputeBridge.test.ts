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
  computeSaveReproScript,
  computeVerifyLineageChain,
  formatPythonEnvIdentity,
  formatPythonEnvLabel,
  getCachedWorkspaceDetail,
  getCachedWorkspaceList,
  middleTruncatePath,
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
  classifyStreamEvents,
  extractAppliedSteerIds,
  extractLatestCompactionStatus,
} from "../shell/api/agentStreamLogic.ts";
import type { AgentStreamEvent } from "../shell/api/agentBridgeTypes.ts";

test.afterEach(() => {
  clearTestDesktopShellBridge();
  resetWorkspaceComputeMockState();
});

test("slugifyWorkspaceName and validateMountAlias match Rust derive_slug and Zone W scratch rules", () => {
  assert.equal(slugifyWorkspaceName("Western Sichuan 2026!"), "western-sichuan-2026");
  assert.match(slugifyWorkspaceName("   "), /^ws-[0-9a-f]{8}$/);
  const cjkSlug = slugifyWorkspaceName("川西滑坡监测");
  assert.match(cjkSlug, /^ws-[0-9a-f]{8}$/);
  assert.equal(slugifyWorkspaceName("川西滑坡监测"), cjkSlug);

  assert.equal(validateMountAlias(""), "empty");
  assert.equal(validateMountAlias("scratch"), "reserved_scratch");
  assert.equal(validateMountAlias("SCRATCH"), "reserved_scratch");
  assert.equal(validateMountAlias("123_dem-2026"), null);
  assert.equal(validateMountAlias("sentinel_archive-1"), null);
  assert.equal(validateMountAlias("bad alias!"), "invalid_chars");
  assert.equal(validateMountAlias("a".repeat(65)), "invalid_chars");
});

test("middleTruncatePath preserves start and basename for long paths", () => {
  assert.equal(middleTruncatePath("/tmp/short.tif", 40), "/tmp/short.tif");
  const longPath = "/data/projects/western-sichuan-insar/2026/sentinel1/outputs/coherence_map_final.tif";
  const truncated = middleTruncatePath(longPath, 42);
  assert.ok(truncated.length <= 42);
  assert.ok(truncated.includes("…"));
  assert.ok(truncated.endsWith("coherence_map_final.tif"));
});

test("formatPythonEnvLabel deduplicates identical kind/name and omits empty Python version", () => {
  assert.equal(formatPythonEnvIdentity({ kind: "system", name: "system" }), "system");
  assert.equal(formatPythonEnvIdentity({ kind: "System", name: "system" }), "system");
  assert.equal(formatPythonEnvIdentity({ kind: "conda", name: "eostage-geo" }), "conda · eostage-geo");

  assert.equal(
    formatPythonEnvLabel({ kind: "system", name: "system", python_version: "" }),
    "system",
  );
  assert.equal(
    formatPythonEnvLabel({ kind: "system", name: "system", python_version: "   " }),
    "system",
  );
  assert.equal(
    formatPythonEnvLabel({ kind: "system", name: "system", python_version: "3.11.9" }),
    "system (Python 3.11.9)",
  );
  assert.equal(
    formatPythonEnvLabel({ kind: "conda", name: "eostage-geo", python_version: "3.11.9" }),
    "conda · eostage-geo (Python 3.11.9)",
  );
  assert.equal(
    formatPythonEnvLabel({ kind: "conda", name: "eostage-geo", python_version: "" }),
    "conda · eostage-geo",
  );
});

test("Workspace V2 mock fallback uses Rust spatial JSON shapes and supports CRUD, mounts, and manifest sync", async () => {
  const initial = await workspaceV2List();
  assert.equal(initial.length, 1);
  assert.ok(getCachedWorkspaceList());

  const created = await workspaceV2Create({
    name: "InSAR Basin Study",
    root_dir: "/tmp/insar-basin",
    initial_spatial: {
      aoi_name: "Sichuan Basin",
      bbox_wgs84: [101.5, 29.0, 104.5, 31.5],
      time_range: ["2025-01-01", "2026-04-01"],
    },
  });
  assert.equal(created.workspace.slug, "insar-basin-study");
  assert.equal(created.spatial_context?.aoi_name, "Sichuan Basin");
  const bbox = JSON.parse(created.spatial_context?.aoi_bbox_json ?? "{}");
  assert.deepEqual(bbox, { west: 101.5, south: 29.0, east: 104.5, north: 31.5, crs: "EPSG:4326" });
  const timeRange = JSON.parse(created.spatial_context?.time_range_json ?? "{}");
  assert.deepEqual(timeRange, { start: "2025-01-01", end: "2026-04-01" });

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

test("Tauri bridge fails closed when a command is missing or rejects (never falls back to mockStore)", async () => {
  registerTestDesktopShellBridge({
    kind: "tauri",
    agent: {
      workspaceV2List: async () => {
        throw new Error("sqlite busy");
      },
    },
  } as unknown as DesktopShellBridge);

  await assert.rejects(() => workspaceV2List(), /sqlite busy/);
  await assert.rejects(() => computeVerifyLineageChain("ws-1"), /unavailable/i);
  await assert.rejects(() => computeSaveReproScript("ws-1", "run-1"), /unavailable/i);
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
      computeSaveReproScript: async (wsId, runId) => {
        calls.push(`save:${wsId}:${runId}`);
        return {
          ok: true,
          cancelled: false,
          destination: `/tmp/repro_${runId}.py`,
          bytes_written: 12,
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
  const saved = await computeSaveReproScript("ws-1", "run-9");
  assert.equal(saved.ok, true);
  assert.equal(saved.destination, "/tmp/repro_run-9.py");
  assert.deepEqual(calls, ["lineage:ws-1", "verify:ws-1", "export:ws-1:run-9", "save:ws-1:run-9"]);
});

test("SteerQueue, Rust-aligned PinnedConstraint, and stream extractors/classifiers work cleanly", async () => {
  const s1 = await agentRunSteer("sess-1", "run-1", "steer", "Use EPSG:32648", "opt-1");
  const s2 = await agentRunSteer("sess-1", "run-1", "follow_up", "Export PNG quicklook", "opt-2");
  const s3 = await agentRunSteer("sess-1", "run-1", "aside", "Keep original nodata=-9999", "opt-3");
  const list = await agentRunSteerList("sess-1", "run-1");
  assert.equal(list.length, 3);

  const withdrawn = await agentRunSteerWithdraw("sess-1", "run-1", s1.steer_id);
  assert.equal(withdrawn, true);
  assert.equal((await agentRunSteerList("sess-1", "run-1")).length, 2);

  const cleared = await agentRunSteerClear("sess-1", "run-1");
  assert.equal(cleared, 2);

  const constraintsAfterUpsert = await agentSessionPinnedConstraintsUpsert("sess-1", {
    id: "c1",
    text: "Always project outputs to EPSG:32648",
    scope: "crs",
  });
  assert.equal(constraintsAfterUpsert.length, 1);
  assert.equal(constraintsAfterUpsert[0].id, "c1");
  assert.equal(constraintsAfterUpsert[0].text, "Always project outputs to EPSG:32648");
  assert.equal(constraintsAfterUpsert[0].scope, "crs");
  assert.ok(constraintsAfterUpsert[0].created_at);

  assert.equal((await agentSessionPinnedConstraintsList("sess-1")).length, 1);
  await agentSessionPinnedConstraintsRemove("sess-1", "c1");
  assert.equal((await agentSessionPinnedConstraintsList("sess-1")).length, 0);

  const streamEvents = [
    {
      seq: 1,
      kind: "steer_applied",
      payload: { steer_id: s3.steer_id, optimistic_id: "opt-3", channel: "aside", text: s3.text },
    },
    {
      seq: 2,
      kind: "steer_follow_up_ready",
      payload: { steer_id: s2.steer_id, optimistic_id: "opt-2", channel: "follow_up", text: s2.text },
    },
    {
      seq: 3,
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
  assert.equal(applied.has(s3.steer_id), true);
  assert.equal(applied.has("opt-3"), true);
  assert.equal(applied.has(s2.steer_id), true);
  assert.equal(applied.has("opt-2"), true);

  const classified = classifyStreamEvents(streamEvents);
  const steerAppliedItem = classified.find((item) => item.kind === "steer_applied");
  assert.ok(steerAppliedItem && steerAppliedItem.kind === "steer_applied");
  assert.equal(steerAppliedItem.channel, "aside");
  assert.equal(steerAppliedItem.text, "Keep original nodata=-9999");

  const compaction = extractLatestCompactionStatus(streamEvents);
  assert.ok(compaction);
  assert.equal(compaction.phase, "completed");
  assert.equal(compaction.before_tokens, 92000);
  assert.equal(compaction.after_tokens, 24000);
  assert.equal(compaction.preserved_aoi, true);
  assert.equal(compaction.preserved_constraints_count, 3);
  assert.equal(compaction.preserved_mounts_count, 2);
});
