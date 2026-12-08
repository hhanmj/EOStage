import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, render } from "../../test-utils/render-harness";
import { DesktopDownloadDrawer } from "./DesktopDownloadDrawer";
import type { ApplicationTask } from "../../shell/api/types";

test.afterEach(cleanup);

function demTask(overrides: Partial<ApplicationTask> = {}): ApplicationTask {
  return {
    task_id: "dem-repair-task",
    revision: 1,
    category: "dem_convert",
    name: "DEM 下载",
    provider: "未知渠道",
    dataset: "dem.cop30.v1",
    status: "running",
    done_bytes: 0,
    total_bytes: null,
    network_bytes_received: 12288,
    items_count: 2,
    completed_items_count: 0,
    failed_items_count: 0,
    output_dir: "fixture-output",
    ...overrides,
  };
}

test("running DEM rows show network bytes, a stable speed placeholder", () => {
  const view = render(
    <DesktopDownloadDrawer open variant="page" tasks={[demTask()]} />,
  );
  assert.ok(view.getByText(/网络已接收 12\.0 KB/));
  assert.ok(view.getByText(/速度 --/));
  assert.equal(view.queryByText(/大小未知/), null);
});

test("running DEM speed slot stays present when a fresh sample is absent", () => {
  const initial = demTask({ speed_formatted: "1.0 KB/s" });
  const view = render(<DesktopDownloadDrawer open variant="page" tasks={[initial]} />);
  assert.ok(view.getByText(/速度 1\.0 KB\/s/));
  view.rerender(<DesktopDownloadDrawer open variant="page" tasks={[{ ...initial, speed_formatted: undefined }]} />);
  assert.ok(view.getByText(/速度 --/));
  assert.ok(view.getByText(/网络已接收 12\.0 KB/));
});
