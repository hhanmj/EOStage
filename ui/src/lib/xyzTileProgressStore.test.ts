import assert from "node:assert/strict";
import test from "node:test";
import {
  clearXyzTileProgress,
  formatTileEtaSeconds,
  formatTileSpeed,
  getXyzTileProgress,
  ingestXyzTileProgress,
  resetXyzTileProgressStore,
  resolveTileProgressViewModel,
  seedXyzTileProgress,
  subscribeXyzTilePhaseTransition,
  type TileDownloadProgress,
} from "./xyzTileProgressStore.ts";

test.afterEach(() => {
  resetXyzTileProgressStore();
});

test("ingestXyzTileProgress stores bounded snapshots and notifies only on phase transitions", () => {
  const transitions: string[] = [];
  const unsub = subscribeXyzTilePhaseTransition((p) => {
    transitions.push(`${p.task_id}:${p.phase}`);
  });

  const base: TileDownloadProgress = {
    task_id: "xyz-task-1",
    completed_tiles: 0,
    total_tiles: 1000,
    failed_tiles: 0,
    skipped_tiles: 0,
    bytes_downloaded: 0,
    speed_bps: 0,
    eta_seconds: null,
    phase: "planning",
    message: null,
  };
  seedXyzTileProgress(base);
  assert.deepEqual(transitions, [], "initial planning seed must not spuriously fire transition refresh");
  assert.equal(getXyzTileProgress("xyz-task-1")?.total_tiles, 1000);

  // Transition planning -> downloading fires once
  ingestXyzTileProgress({
    ...base,
    completed_tiles: 120,
    bytes_downloaded: 2_400_000,
    speed_bps: 1_200_000,
    eta_seconds: 15,
    phase: "downloading",
  });
  ingestXyzTileProgress({
    ...base,
    completed_tiles: 250,
    bytes_downloaded: 5_000_000,
    speed_bps: 1_500_000,
    eta_seconds: 10,
    phase: "downloading",
  });
  assert.deepEqual(transitions, ["xyz-task-1:downloading"]);

  // Transition downloading -> packaging -> completed fires once per phase
  ingestXyzTileProgress({ ...base, completed_tiles: 1000, phase: "packaging" });
  ingestXyzTileProgress({ ...base, completed_tiles: 1000, phase: "completed" });
  assert.deepEqual(transitions, [
    "xyz-task-1:downloading",
    "xyz-task-1:packaging",
    "xyz-task-1:completed",
  ]);

  clearXyzTileProgress("xyz-task-1");
  assert.equal(getXyzTileProgress("xyz-task-1"), null);
  unsub();
});

test("resolveTileProgressViewModel reconciles SQLite terminal status over stale in-flight downloading events", () => {
  const live: TileDownloadProgress = {
    task_id: "xyz-task-2",
    completed_tiles: 400,
    skipped_tiles: 100,
    total_tiles: 1000,
    failed_tiles: 3,
    bytes_downloaded: 12_000_000,
    speed_bps: 2_500_000,
    eta_seconds: 120,
    phase: "downloading",
    message: null,
  };

  // Running downloading: skipped + completed count toward numerator
  const runningVm = resolveTileProgressViewModel(live, "running");
  assert.ok(runningVm);
  assert.equal(runningVm.doneTiles, 500);
  assert.equal(runningVm.percent, 50);
  assert.equal(runningVm.isIndeterminate, false);
  assert.equal(runningVm.speedBps, 2_500_000);
  assert.equal(runningVm.etaSeconds, 120);
  assert.equal(runningVm.failedTiles, 3);

  // Authoritative SQLite paused overrides stale downloading event -> speed 0, no ETA
  const pausedVm = resolveTileProgressViewModel(live, "paused");
  assert.ok(pausedVm);
  assert.equal(pausedVm.effectivePhase, "paused");
  assert.equal(pausedVm.speedBps, 0);
  assert.equal(pausedVm.etaSeconds, null);

  // Resume/Retry back to running/queued clears stale paused/failed phase (Carbon R1 P2-1)
  const resumedVm = resolveTileProgressViewModel({ ...live, phase: "paused" }, "running");
  assert.ok(resumedVm);
  assert.equal(resumedVm.effectivePhase, "downloading");
  const retriedVm = resolveTileProgressViewModel({ ...live, phase: "failed", failed_tiles: 5 }, "queued");
  assert.ok(retriedVm);
  assert.equal(retriedVm.effectivePhase, "planning");
  assert.equal(retriedVm.failedTiles, 0);

  // Late seedXyzTileProgress must never clobber fresher worker events backward to planning (Carbon R1 P2-1)
  ingestXyzTileProgress({ ...live, task_id: "xyz-race-1", completed_tiles: 42, phase: "downloading" });
  seedXyzTileProgress({ ...live, task_id: "xyz-race-1", completed_tiles: 0, phase: "planning" });
  assert.equal(getXyzTileProgress("xyz-race-1")?.phase, "downloading");
  assert.equal(getXyzTileProgress("xyz-race-1")?.completed_tiles, 42);

  // Packaging while running -> indeterminate bar so user knows archive is finalizing
  const packVm = resolveTileProgressViewModel({ ...live, completed_tiles: 900, phase: "packaging" }, "running");
  assert.ok(packVm);
  assert.equal(packVm.effectivePhase, "packaging");
  assert.equal(packVm.isIndeterminate, true);
  assert.equal(packVm.percent, null);
  assert.equal(packVm.speedBps, 0);
});

test("formatTileSpeed and formatTileEtaSeconds format human-readable strings across locales", () => {
  assert.equal(formatTileSpeed(0), "0 B/s");
  assert.equal(formatTileSpeed(512), "512 B/s");
  assert.equal(formatTileSpeed(2048), "2.0 KB/s");
  assert.equal(formatTileSpeed(12.8 * 1024 * 1024), "12.8 MB/s");

  assert.equal(formatTileEtaSeconds(null, "zh-CN"), null);
  assert.equal(formatTileEtaSeconds(25, "zh-CN"), "约 25 秒");
  assert.equal(formatTileEtaSeconds(25, "en-US"), "~25s");
  assert.equal(formatTileEtaSeconds(840, "zh-CN"), "约 14 分钟");
  assert.equal(formatTileEtaSeconds(840, "en-US"), "~14m");
  assert.equal(formatTileEtaSeconds(4200, "zh-CN"), "约 1 小时 10 分钟");
});

test("resolveTileProgressViewModel handles extended XYZ phases (repairing_missing, stitching, building_overviews, finalizing) and stage/cache counters", () => {
  const transitions: string[] = [];
  const unsub = subscribeXyzTilePhaseTransition((p) => {
    transitions.push(`${p.task_id}:${p.phase}`);
  });
  const base: TileDownloadProgress = {
    task_id: "xyz-task-extended",
    completed_tiles: 980,
    skipped_tiles: 10,
    total_tiles: 1000,
    failed_tiles: 10,
    cached_tiles: 200,
    repaired_tiles: 4,
    stage_done: 4,
    stage_total: 10,
    bytes_downloaded: 20_000_000,
    speed_bps: 1_500_000,
    eta_seconds: 6,
    phase: "repairing_missing",
    message: null,
  };
  ingestXyzTileProgress(base);
  const repairVm = resolveTileProgressViewModel(getXyzTileProgress(base.task_id), "running");
  assert.ok(repairVm);
  assert.equal(repairVm.effectivePhase, "repairing_missing");
  assert.equal(repairVm.cachedTiles, 200);
  assert.equal(repairVm.repairedTiles, 4);
  assert.equal(repairVm.stageDone, 4);
  assert.equal(repairVm.stageTotal, 10);
  assert.equal(repairVm.percent, 40);
  assert.equal(repairVm.isIndeterminate, false);
  assert.equal(repairVm.speedBps, 1_500_000);

  ingestXyzTileProgress({
    ...base,
    failed_tiles: 0,
    repaired_tiles: 10,
    stage_done: 120,
    stage_total: 240,
    phase: "building_overviews",
  });
  const ovVm = resolveTileProgressViewModel(getXyzTileProgress(base.task_id), "running");
  assert.ok(ovVm);
  assert.equal(ovVm.effectivePhase, "building_overviews");
  assert.equal(ovVm.percent, 50);
  assert.equal(ovVm.isIndeterminate, false);
  assert.equal(ovVm.speedBps, 0);

  ingestXyzTileProgress({
    ...base,
    stage_done: null,
    stage_total: null,
    phase: "finalizing",
  });
  const finVm = resolveTileProgressViewModel(getXyzTileProgress(base.task_id), "running");
  assert.ok(finVm);
  assert.equal(finVm.effectivePhase, "finalizing");
  assert.equal(finVm.isIndeterminate, true);
  assert.equal(finVm.percent, null);

  assert.deepEqual(transitions, [
    "xyz-task-extended:repairing_missing",
    "xyz-task-extended:building_overviews",
    "xyz-task-extended:finalizing",
  ]);
  unsub();
});
