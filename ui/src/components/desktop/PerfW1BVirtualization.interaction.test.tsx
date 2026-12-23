import "../../test-utils/setup-dom";
import React, { useRef } from "react";
import assert from "node:assert/strict";
import test from "node:test";
import { act } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { DownloadTaskRow } from "./DownloadTaskRow";
import {
  DesktopDownloadDrawer,
  type DesktopPendingDownloadPreparation,
} from "./DesktopDownloadDrawer";
import { useVirtualList } from "../../lib/useVirtualList";
import {
  getActiveSecondTickerCount,
  getActiveSecondTickerSubscriberCount,
} from "../../lib/sharedSecondTicker";
import type { ApplicationTask } from "@/shell/api/types";

function makeLargeSceneTask(sceneCount: number): ApplicationTask {
  const sceneIds = Array.from(
    { length: sceneCount },
    (_, i) => `S1A_IW_SLC__1SDV_20250501T000000_${String(i).padStart(4, "0")}`,
  );
  return {
    task_id: "task-virt-1200",
    revision: 1,
    name: "Large Sentinel-1 Batch",
    dataset: "Sentinel-1",
    provider: "ASF",
    category: "scene_download",
    status: "completed",
    items_count: sceneCount,
    completed_items_count: sceneCount,
    failed_items_count: 0,
    done_bytes: sceneCount * 1024 * 1024,
    total_bytes: sceneCount * 1024 * 1024,
    created_at: "2025-05-01T00:00:00Z",
    updated_at: "2025-05-01T00:10:00Z",
    scene_ids: sceneIds,
    card_summary: {
      total_items: sceneCount,
      completed_items: sceneCount,
      failed_items: 0,
    },
  } as unknown as ApplicationTask;
}

test("DownloadTaskRow W1-B: expanded 1,200 sub-scenes render bounded virtual DOM with zero idle timers", () => {
  try {
    const task = makeLargeSceneTask(1_200);
    const { container } = render(
      <DownloadTaskRow
        task={task}
        onAction={async () => {}}
      />,
    );

    // Expand the task row's sub-scene list
    const expandBtn = container.querySelector('button[aria-expanded="false"]');
    assert.ok(expandBtn, "expected expand toggle button");
    fireEvent.click(expandBtn);

    const panel = container.querySelector('[role="list"]');
    assert.ok(panel, "expected expanded sub-scene list panel");

    // Verify bounded DOM: far fewer than 1,200 rows rendered (around viewport + overscan)
    const renderedSceneTexts = panel.querySelectorAll(".font-mono");
    assert.ok(
      renderedSceneTexts.length > 0 && renderedSceneTexts.length < 40,
      `expected bounded virtualized rows (<40), got ${renderedSceneTexts.length}`,
    );

    // Zero active shared 1s timers when no rate-limit cooldown is active
    assert.equal(getActiveSecondTickerCount(), 0);
  } finally {
    cleanup();
  }
});

test("DesktopDownloadDrawer W1-B: closed drawer holds zero active timers and releases ticker immediately on close", () => {
  const preparingCard: DesktopPendingDownloadPreparation = {
    id: "prep-1",
    title: "Sentinel-2 Batch",
    count: 10,
    outputRoot: "/tmp/eostage-test",
    status: "preparing",
    createdAtMs: Date.now(),
  };

  try {
    const { rerender } = render(
      <DesktopDownloadDrawer
        open={false}
        tasks={[]}
        pendingPreparations={[preparingCard]}
      />,
    );

    assert.equal(getActiveSecondTickerCount(), 0, "closed drawer must run 0 interval timers");
    assert.equal(getActiveSecondTickerSubscriberCount(), 0);

    // Opening drawer with active preparing card starts exactly 1 shared ticker
    rerender(
      <DesktopDownloadDrawer
        open={true}
        tasks={[]}
        pendingPreparations={[preparingCard]}
      />,
    );
    assert.equal(getActiveSecondTickerCount(), 1, "open drawer with preparing card shares 1 ticker");

    // Closing drawer immediately clears the shared ticker
    rerender(
      <DesktopDownloadDrawer
        open={false}
        tasks={[]}
        pendingPreparations={[preparingCard]}
      />,
    );
    assert.equal(getActiveSecondTickerCount(), 0, "closing drawer must clear active ticker immediately");
  } finally {
    cleanup();
  }
});

test("useVirtualList React hook: 1,500 grouped items render bounded DOM and scrollToIndex locates target row", () => {
  let triggerScrollTo: ((idx: number) => void) | null = null;

  function VirtualHarness() {
    const scrollRef = useRef<HTMLDivElement | null>(null);
    const items = Array.from({ length: 1_500 }, (_, i) => ({
      id: `scene-${i}`,
      kind: i % 15 === 0 ? "header" : "row",
    }));
    const vList = useVirtualList({
      count: items.length,
      getScrollElement: () => scrollRef.current,
      estimateSize: (i) => (items[i]?.kind === "header" ? 36 : 96),
      getItemKey: (i) => items[i]?.id ?? i,
      overscan: 4,
      fallbackViewportHeight: 600,
    });
    triggerScrollTo = (idx: number) => vList.scrollToIndex(idx, { align: "center" });

    return (
      <div ref={scrollRef} data-testid="virt-scroll" style={{ height: 600, overflowY: "auto" }}>
        <div style={{ height: vList.totalSize, position: "relative" }}>
          {vList.virtualItems.map((vItem) => (
            <div
              key={vItem.key}
              data-scene-id={items[vItem.index].id}
              style={{ position: "absolute", top: 0, transform: `translateY(${vItem.start}px)` }}
            >
              {items[vItem.index].id}
            </div>
          ))}
        </div>
      </div>
    );
  }

  try {
    const { container } = render(<VirtualHarness />);
    const initialNodes = container.querySelectorAll("[data-scene-id]");
    assert.ok(
      initialNodes.length > 0 && initialNodes.length < 30,
      `expected bounded virtual DOM (<30), got ${initialNodes.length}`,
    );
    assert.equal(container.querySelector('[data-scene-id="scene-900"]'), null);

    // Programmatic scrollToIndex(900) mounts scene-900 into the DOM
    act(() => {
      triggerScrollTo?.(900);
    });
    assert.ok(
      container.querySelector('[data-scene-id="scene-900"]'),
      "scrollToIndex(900) must render scene-900 in DOM",
    );
  } finally {
    cleanup();
  }
});
