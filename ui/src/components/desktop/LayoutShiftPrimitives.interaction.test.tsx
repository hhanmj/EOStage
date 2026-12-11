import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React, { act } from "react";
import { render, cleanup, fireEvent } from "../../test-utils/render-harness";
import { CollapsiblePanel } from "../ui/CollapsiblePanel";
import { Button } from "../ui/button";
import { SpSelect } from "../ui/SpSelect";
import { CatalogSkeletonRows } from "../ui/Skeleton";
import { DownloadTaskRow } from "./DownloadTaskRow";
import { ManualConditionsPanel } from "./ManualConditionsPanel";
import { DesktopTitlebar } from "./DesktopTitlebar";
import type { ApplicationTask } from "../../lib/generated/v3-contracts";
import type { DataSourceDescriptor } from "../../lib/api";

test.afterEach(() => {
  cleanup();
});

test("1. CollapsiblePanel mounts/unmounts cleanly in jsdom without leaving stale body", () => {
  const view = render(
    <CollapsiblePanel open={false} data-testid="panel-wrap">
      <div data-testid="panel-body">Inner content</div>
    </CollapsiblePanel>
  );
  assert.ok(view.queryByTestId("panel-body") === null);

  view.rerender(
    <CollapsiblePanel open={true} data-testid="panel-wrap">
      <div data-testid="panel-body">Inner content</div>
    </CollapsiblePanel>
  );
  assert.ok(view.getByTestId("panel-body") !== null);

  view.rerender(
    <CollapsiblePanel open={false} data-testid="panel-wrap">
      <div data-testid="panel-body">Inner content</div>
    </CollapsiblePanel>
  );
  assert.ok(view.queryByTestId("panel-body") === null);
});

test("2. Button loading prop uses single-cell inline-grid width lock and sets aria-busy", () => {
  const view = render(
    <Button data-testid="loading-btn" loading={false}>
      Save Changes
    </Button>
  );
  const btn = view.getByTestId("loading-btn") as HTMLButtonElement;
  assert.strictEqual(btn.disabled, false);
  assert.strictEqual(btn.getAttribute("aria-busy"), null);
  assert.ok(btn.querySelector(".inline-grid") !== null);

  view.rerender(
    <Button data-testid="loading-btn" loading={true}>
      Save Changes
    </Button>
  );
  assert.strictEqual(btn.disabled, true);
  assert.strictEqual(btn.getAttribute("aria-busy"), "true");
  const hiddenLabel = btn.querySelector('[aria-hidden="true"]');
  assert.ok(hiddenLabel !== null);
  assert.ok(hiddenLabel.className.includes("invisible"));
});

test("3. SpSelect reserves Check icon slot and font-semibold width for every option", () => {
  const view = render(
    <SpSelect
      data-testid="stable-select"
      value="a"
      onChange={() => {}}
      options={[
        { value: "a", label: "Sentinel-1" },
        { value: "b", label: "Sentinel-2" },
      ]}
      aria-label="Sensor"
    />
  );

  fireEvent.click(view.getByTestId("stable-select"));
  const options = view.getAllByRole("option");
  assert.strictEqual(options.length, 2);

  const firstSvg = options[0].querySelector("svg");
  const secondSvg = options[1].querySelector("svg");
  assert.ok(firstSvg !== null);
  assert.ok(secondSvg !== null);
  assert.ok(firstSvg.getAttribute("class")?.includes("opacity-100"));
  assert.ok(secondSvg.getAttribute("class")?.includes("opacity-0"));

  const secondBoldReserve = options[1].querySelector(".eo-bold-reserve");
  assert.ok(secondBoldReserve !== null);
  assert.strictEqual(secondBoldReserve.getAttribute("data-label"), "Sentinel-2");
});

test("4. CatalogSkeletonRows renders w-12 h-12 thumbnail placeholder and min-h-[82px] rows", () => {
  const view = render(<CatalogSkeletonRows rows={3} />);
  const root = view.getByTestId("catalog-skeleton-rows");
  const rows = Array.from(root.children) as HTMLElement[];
  assert.strictEqual(rows.length, 3);
  for (const row of rows) {
    assert.ok(row.className.includes("min-h-[82px]"));
    assert.ok(row.querySelector(".h-12.w-12") !== null);
  }
});

test("5. DownloadTaskRow reserves h-[18px] placeholder row when needSingleSceneAutoLoad is true", () => {
  const singleScenePendingTask: ApplicationTask = {
    task_id: "task-single-scene-1",
    revision: 1,
    category: "scene_download",
    task_type: "scene_download",
    dataset: "SENTINEL-1",
    name: "Single Scene Download",
    status: "queued",
    items_count: 1,
    done_bytes: 0,
    total_bytes: 1024,
    scene_items: [],
    scene_ids: [],
  };

  const view = render(<DownloadTaskRow task={singleScenePendingTask} />);
  const placeholder = view.getByTestId("single-scene-name-placeholder");
  assert.ok(placeholder.className.includes("h-[18px]"));
  assert.ok(view.queryByTestId("task-summary-line")?.className.includes("tabular-nums"));
});

test("6. ManualConditionsPanel renders tabular-nums min-w-[4.5ch] elapsed timer during search", (t) => {
  let nowMs = 1_000_000;
  t.mock.method(Date, "now", () => nowMs);
  let intervalCb: (() => void) | null = null;
  t.mock.method(window, "setInterval", (cb: TimerHandler) => {
    intervalCb = typeof cb === "function" ? cb : null;
    return 1 as unknown as number;
  });
  t.mock.method(window, "clearInterval", () => {});

  const mockSources: DataSourceDescriptor[] = [
    {
      resource_id: "science.sentinel-1.standard.v1",
      group_id: "sar",
      display_name_zh: "Sentinel-1",
      family: "sar",
      search_mode: "open_geodata",
      filter_schema_id: null,
      filter_schema_revision: null,
      result_cap: 100,
    },
  ];

  const view = render(
    <ManualConditionsPanel
      scientificMode="sar"
      onScientificModeChange={() => {}}
      onResetParams={() => {}}
      availableSources={mockSources}
      activeResourceId="science.sentinel-1.standard.v1"
      onSelectSource={() => {}}
      productType="SLC"
      onProductTypeChange={() => {}}
      workingAoi={[-120, 34, -119, 35]}
      workingGeometry={null}
      aoiLabel="Test AOI"
      onReplaceAoi={async () => {}}
      onPreviewAdminGeometry={() => {}}
      onImportVectorSuccess={() => {}}
      startDate="2025-04-01"
      endDate="2025-06-30"
      onStartDateChange={() => {}}
      onEndDateChange={() => {}}
      orbitDirection="all"
      onOrbitDirectionChange={() => {}}
      relativeOrbit={null}
      onRelativeOrbitChange={() => {}}
      frame={null}
      onFrameChange={() => {}}
      searching={true}
      searchError={null}
      onTriggerSearch={() => {}}
      onCancelSearch={() => {}}
    />
  );

  act(() => {
    nowMs += 1200;
    intervalCb?.();
  });

  const timerSpan = view.getByTestId("search-elapsed-sec");
  assert.strictEqual(timerSpan.textContent, "1.2");
  assert.ok(timerSpan.className.includes("tabular-nums"));
  assert.ok(timerSpan.className.includes("min-w-[4.5ch]"));
});

test("7. DesktopTitlebar download trigger preserves border box model and min-w-[2ch] count when active", () => {
  const activeTask: ApplicationTask = {
    task_id: "task-active-1",
    revision: 1,
    category: "scene_download",
    task_type: "scene_download",
    dataset: "SENTINEL-1",
    name: "Active Download",
    status: "running",
    done_bytes: 512,
    total_bytes: 1024,
  };

  const view = render(<DesktopTitlebar activeDownloadCount={0} downloadTasks={[]} onOpenDownloadDrawer={() => {}} />);
  const idleBtn = view.getByTestId("titlebar-download-trigger");
  assert.ok(idleBtn.className.includes("border"));
  assert.ok(idleBtn.querySelector(".min-w-\\[2ch\\]") !== null);

  view.rerender(<DesktopTitlebar activeDownloadCount={1} downloadTasks={[activeTask]} onOpenDownloadDrawer={() => {}} />);
  const activeBtn = view.getByTestId("titlebar-download-trigger");
  assert.ok(activeBtn.className.includes("border"));
  assert.ok(activeBtn.className.includes("border-transparent"));
  assert.ok(activeBtn.querySelector(".min-w-\\[2ch\\]") !== null);
});
