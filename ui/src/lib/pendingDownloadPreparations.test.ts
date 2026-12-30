import assert from "node:assert/strict";
import test from "node:test";
import {
  shouldReconcilePendingPreparation,
  type DesktopPendingDownloadPreparation,
} from "./pendingDownloadPreparations.ts";
import type { ApplicationTask } from "../shell/api/types.ts";

function makePrep(title: string, resourceId: string): DesktopPendingDownloadPreparation {
  return {
    id: `prep-${resourceId}`,
    title,
    count: 1,
    outputRoot: "/tmp/eostage-dem-out",
    status: "preparing",
    createdAtMs: 1_700_000_000_000,
    baselineTaskIds: [],
    resourceId,
  };
}

function makeDemTask(taskId: string, dataset: string): ApplicationTask {
  return {
    task_id: taskId,
    name: `${dataset} Download`,
    dataset,
    provider: "open_geodata",
    status: "running",
    category: "dem_convert",
    created_at: new Date(1_700_000_001_000).toISOString(),
    output_dir: "/tmp/eostage-dem-out",
    done_bytes: 0,
    total_bytes: 1024,
    items_count: 1,
    completed_items_count: 0,
  } as unknown as ApplicationTask;
}

test("pendingDownloadPreparations reconciles all 13 DEM families including cop90, aw3d30, nasadem, fabdem, gem-15, aster-gdem, and nisar-dem", () => {
  const datasets = [
    ["COP90", "auxiliary.dem.cop90"],
    ["GLO-90", "auxiliary.dem.glo-90"],
    ["AW3D30", "auxiliary.dem.aw3d30"],
    ["NASADEM", "auxiliary.dem.nasadem"],
    ["FABDEM", "auxiliary.dem.fabdem"],
    ["GEM-15", "auxiliary.dem.gem-15"],
    ["ASTER-GDEM", "auxiliary.dem.aster-gdem"],
    ["NISAR-DEM", "auxiliary.dem.nisar-dem"],
  ] as const;

  for (const [dataset, resourceId] of datasets) {
    const prep = makePrep(`${dataset} 30m`, resourceId);
    const task = makeDemTask(`task-${dataset}`, dataset);
    assert.equal(
      shouldReconcilePendingPreparation(prep, [task]),
      true,
      `expected ${dataset} pending preparation to reconcile against its DEM task`,
    );
  }
});
