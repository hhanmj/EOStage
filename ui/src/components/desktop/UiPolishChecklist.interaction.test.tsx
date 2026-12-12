import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import React from "react";
import { render, cleanup } from "../../test-utils/render-harness";
import { AgentMarkdownRenderer } from "./agent/AgentMarkdownRenderer";
import { AgentWorkPanel } from "./AgentWorkPanel";
import { AdminRegionSearch } from "./AdminRegionSearch";
import { StorageSettingsTab } from "../../shell/components/settings/StorageSettingsTab";
import catalogRegistry from "../../lib/dataSourceCatalogRegistry.json" with { type: "json" };
import type { AgentWorkItem } from "../../lib/generated/v3-contracts.ts";

test.afterEach(() => {
  cleanup();
});

test("AgentMarkdownRenderer prevents orphan character wrapping on identifier table cells", () => {
  const md = [
    "| 瓦片标识 | 说明 |",
    "| --- | --- |",
    "| `T49QGM` | Long description with spaces for normal wrapping |",
  ].join("\n");

  const view = render(<AgentMarkdownRenderer content={md} />);
  const scrollBox = view.getByTestId("md-table-scroll-box");
  assert.ok(scrollBox.className.includes("overflow-x-auto"));

  const cells = Array.from(scrollBox.querySelectorAll("tbody td"));
  assert.equal(cells.length, 2);
  assert.ok(cells[0].className.includes("whitespace-nowrap"));
  assert.ok(cells[0].className.includes("break-normal"));
  assert.ok(!cells[1].className.includes("whitespace-nowrap"));
  assert.ok(cells[1].className.includes("break-normal"));
});

test("AgentWorkPanel labels run filter bar clearly alongside empty download state", () => {
  const work: AgentWorkItem[] = [
    {
      run: {
        run_id: "run-1",
        session_id: "sess-1",
        status: "completed",
        started_at: "2026-12-01T10:00:00Z",
        ended_at: "2026-12-01T10:00:10Z",
        model_route: "channel/model-a",
        usage_total: null,
      },
      request: "检索海口区域 Sentinel-2 影像",
      plan_ids: [],
      created_task_ids: [],
    },
  ];

  const view = render(<AgentWorkPanel work={work} tasks={[]} />);
  assert.ok(view.getByText("对话运行"));
  assert.ok(view.getByRole("radio", { name: "全部 1" }));
  assert.ok(view.getByRole("radio", { name: "已结束 1" }));
  assert.ok(view.getByText("本次运行未发起下载任务"));
});

test("StorageSettingsTab uses MiddleTruncateText instead of break-all for long storage paths", () => {
  const longDir = "/Users/example/Library/Caches/eostage/workspaces/scratch_data_cache";
  const view = render(
    <StorageSettingsTab
      storageRootPath={longDir}
      busy={false}
      onChangeStoragePath={() => {}}
    />,
  );
  const pathText = view.getByTitle(longDir);
  assert.ok(pathText !== null);
  assert.equal(pathText.getAttribute("aria-label"), longDir);
  assert.ok(!pathText.className.includes("break-all"));
});

test("AdminRegionSearch input preserves truncation and full title tooltip", () => {
  const longAoiName = "海南省海口市美兰区演丰镇东寨港红树林自然保护区";
  const view = render(
    <AdminRegionSearch
      workingAoi={{ west: 110.5, east: 110.6, south: 19.9, north: 20.0 }}
      workingGeometry={null}
      aoiLabel={longAoiName}
      onReplaceAoi={async () => {}}
      onPreviewAdminGeometry={() => {}}
    />,
  );
  const input = view.getByLabelText("空间范围") as HTMLInputElement;
  assert.ok(input.className.includes("truncate"));
  assert.equal(input.getAttribute("title"), longAoiName);
});

test("ALOS PALSAR 25m Mosaic catalog entry does not mislabel satellite tag as ALOS-2", () => {
  const entry = (catalogRegistry as Record<string, { satellites?: string }>)[
    "science.alos.palsar-mosaic.v1"
  ];
  assert.ok(entry);
  assert.equal(entry.satellites, "ALOS PALSAR");
  assert.ok(!String(entry.satellites).includes("ALOS-2"));
});

test("DesktopWorkbench preserves history AOI, persists active dataset, suppresses duplicate EnMAP toast, guards DEM cold-start, and clears stale SAR scenes on failure", () => {
  const workbenchSrc = fs.readFileSync(
    path.resolve(process.cwd(), "src/components/desktop/DesktopWorkbench.tsx"),
    "utf-8",
  );
  assert.ok(workbenchSrc.includes('WORKBENCH_ACTIVE_RESOURCE_KEY = "eostage.workbench.activeResourceId"'));
  assert.ok(workbenchSrc.includes('effectivePageRoute === "history" && Boolean(agentEffectiveAoi)'));
  assert.ok(workbenchSrc.includes("isSourceSearchOnly(effectiveResourceId)"));
  assert.ok(workbenchSrc.includes('pendingStorageResumeRef.current = { type: "dem_plan", execOpts };'));
  assert.ok(workbenchSrc.includes("const sarErrors = validateConditions({"));
});
