import "../../test-utils/setup-dom";
import React, { useRef } from "react";
import assert from "node:assert/strict";
import test from "node:test";
import { act, waitFor } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { DownloadTaskRow } from "./DownloadTaskRow";
import {
  DesktopDownloadDrawer,
  type DesktopPendingDownloadPreparation,
} from "./DesktopDownloadDrawer";
import { LazyChunkErrorBoundary, lazyWithRetry } from "./LazyChunkErrorBoundary";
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
    const { container } = render(<DownloadTaskRow task={task} />);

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

test("useVirtualList P0-1 regression: remounting scroll container while count > 0 rebinds scroll listener", async () => {
  function RemountHarness({ containerKey }: { containerKey: number }) {
    const scrollRef = useRef<HTMLDivElement | null>(null);
    const items = Array.from({ length: 200 }, (_, i) => `row-${i}`);
    const vList = useVirtualList({
      count: items.length,
      getScrollElement: () => scrollRef.current,
      estimateSize: () => 50,
      getItemKey: (i) => items[i],
      overscan: 2,
      fallbackViewportHeight: 200,
    });

    const handleRef = React.useCallback(
      (el: HTMLDivElement | null) => {
        scrollRef.current = el;
        vList.scrollElementRef(el);
      },
      [vList.scrollElementRef],
    );

    return (
      <div
        key={containerKey}
        ref={handleRef}
        data-testid="remount-scroll"
        style={{ height: 200, overflowY: "auto" }}
      >
        <div style={{ height: vList.totalSize, position: "relative" }}>
          {vList.virtualItems.map((vItem) => (
            <div
              key={vItem.key}
              data-row-id={items[vItem.index]}
              style={{ position: "absolute", top: 0, transform: `translateY(${vItem.start}px)` }}
            >
              {items[vItem.index]}
            </div>
          ))}
        </div>
      </div>
    );
  }

  try {
    const { container, rerender } = render(<RemountHarness containerKey={1} />);
    assert.ok(container.querySelector('[data-row-id="row-0"]'));
    assert.equal(container.querySelector('[data-row-id="row-120"]'), null);

    // Remount the scroll container with a brand-new DOM node while count > 0 stays true.
    rerender(<RemountHarness containerKey={2} />);
    const scroller = container.querySelector('[data-testid="remount-scroll"]') as HTMLDivElement;
    assert.ok(scroller, "expected remounted scroll container");

    // Simulate scrolling well past initial overscan on the NEW DOM element.
    await act(async () => {
      Object.defineProperty(scroller, "clientHeight", { value: 200, configurable: true });
      scroller.scrollTop = 120 * 50;
      fireEvent.scroll(scroller);
      await new Promise<void>((resolve) => {
        if (typeof window.requestAnimationFrame === "function") {
          window.requestAnimationFrame(() => window.requestAnimationFrame(() => resolve()));
        } else {
          setTimeout(resolve, 0);
        }
      });
    });
    assert.ok(
      container.querySelector('[data-row-id="row-120"]'),
      "scrolling remounted container past initial overscan must render row-120 (not blank)",
    );
  } finally {
    cleanup();
  }
});

test("DownloadTaskRow P2-1 regression: duplicate scene_ids render cleanly with index-qualified keys", () => {
  const consoleErrors: string[] = [];
  const origError = console.error;
  console.error = (...args: unknown[]) => {
    consoleErrors.push(args.map(String).join(" "));
  };
  try {
    const task = makeLargeSceneTask(0);
    task.items_count = 4;
    task.scene_ids = ["DUP_SCENE_A", "DUP_SCENE_A", "DUP_SCENE_B", "DUP_SCENE_A"];
    const { container } = render(<DownloadTaskRow task={task} />);
    const expandBtn = container.querySelector('button[aria-expanded="false"]');
    assert.ok(expandBtn);
    fireEvent.click(expandBtn);
    const panel = container.querySelector('[role="list"]');
    assert.ok(panel);
    assert.equal(panel.querySelectorAll(".font-mono").length, 4);
    assert.equal(
      consoleErrors.some((msg) => msg.includes("same key")),
      false,
      `unexpected duplicate key warning: ${consoleErrors.join(" | ")}`,
    );
  } finally {
    console.error = origError;
    cleanup();
  }
});

test("DesktopDownloadDrawer P1-2 regression: focus restoration, consumed focusTaskRequest, and lazyWithRetry recovery", async () => {
  try {
    const trigger = document.createElement("button");
    trigger.id = "drawer-trigger";
    document.body.appendChild(trigger);
    trigger.focus();
    assert.equal(document.activeElement, trigger);

    const consumedNonces: number[] = [];
    const task = makeLargeSceneTask(3);
    task.task_id = "task-focus-1";
    const { rerender } = render(
      <DesktopDownloadDrawer
        open={true}
        tasks={[task]}
        focusTaskRequest={{ taskId: "task-focus-1", nonce: 7 }}
        onConsumeFocusTask={(nonce) => consumedNonces.push(nonce)}
      />,
    );
    assert.deepEqual(consumedNonces, [7], "focusTaskRequest nonce must be consumed via callback");

    // Closing drawer returns focus to the trigger button even on initial mount-while-open.
    rerender(
      <DesktopDownloadDrawer
        open={false}
        tasks={[task]}
        focusTaskRequest={null}
        onConsumeFocusTask={(nonce) => consumedNonces.push(nonce)}
      />,
    );
    assert.equal(document.activeElement, trigger, "closing drawer must restore focus to trigger button");
    trigger.remove();
  } finally {
    cleanup();
  }

  // Real React.lazy rejected-then-resolved dynamic import recovery through LazyChunkErrorBoundary.
  const origError = console.error;
  console.error = () => {};
  let importAttempts = 0;
  const LazyRecovered = lazyWithRetry(async () => {
    importAttempts += 1;
    if (importAttempts === 1) {
      throw new Error("chunk load failed");
    }
    return {
      default: function RecoveredLazyChild({ label }: { label: string }) {
        return <div data-testid="recovered-lazy-child">{label}</div>;
      },
    };
  });
  try {
    const { container, rerender } = render(
      <LazyChunkErrorBoundary>
        <React.Suspense fallback={<div data-testid="lazy-fallback">loading</div>}>
          <LazyRecovered label="recovered-ok" />
        </React.Suspense>
      </LazyChunkErrorBoundary>,
    );
    await waitFor(() => {
      assert.ok(container.querySelector('[data-testid="lazy-chunk-error"]'));
    });
    assert.equal(importAttempts, 1, "first dynamic import attempt should fail into ErrorBoundary");

    const retryBtn = container.querySelector('[data-testid="lazy-chunk-retry-btn"]') as HTMLButtonElement;
    assert.ok(retryBtn);
    fireEvent.click(retryBtn);

    await waitFor(() => {
      assert.ok(container.querySelector('[data-testid="recovered-lazy-child"]'));
    });
    assert.equal(importAttempts, 2, "clicking Retry must swap in a fresh React.lazy instance and re-invoke import()");
    assert.equal(
      container.querySelector('[data-testid="recovered-lazy-child"]')?.textContent,
      "recovered-ok",
    );

    // Subsequent rerenders reuse the resolved singleton without re-invoking import().
    rerender(
      <LazyChunkErrorBoundary>
        <React.Suspense fallback={<div data-testid="lazy-fallback">loading</div>}>
          <LazyRecovered label="recovered-rerender" />
        </React.Suspense>
      </LazyChunkErrorBoundary>,
    );
    assert.equal(importAttempts, 2, "resolved lazyWithRetry chunk must remain cached across rerenders");
    assert.equal(
      container.querySelector('[data-testid="recovered-lazy-child"]')?.textContent,
      "recovered-rerender",
    );
  } finally {
    console.error = origError;
    cleanup();
  }
});

test("useVirtualList Codex P2 regression: equal-length key swap recomputes offsets from cached per-key heights", () => {
  const shortItems = [
    { id: "short-0", height: 40 },
    { id: "short-1", height: 40 },
    { id: "short-2", height: 40 },
  ];
  const tallItems = [
    { id: "tall-0", height: 120 },
    { id: "tall-1", height: 120 },
    { id: "tall-2", height: 120 },
  ];

  // Stable estimator matching TaskDetailView: offset differences must come from cached per-key heights.
  const stableEstimate = () => 60;

  function FilterSwapHarness({ mode }: { mode: "short" | "tall" }) {
    const items = mode === "short" ? shortItems : tallItems;
    const scrollRef = useRef<HTMLDivElement | null>(null);
    const getItemKey = React.useCallback((index: number) => items[index]?.id ?? index, [items]);
    const vList = useVirtualList({
      count: items.length,
      getScrollElement: () => scrollRef.current,
      estimateSize: stableEstimate,
      getItemKey,
      overscan: 4,
      fallbackViewportHeight: 600,
    });

    return (
      <div ref={scrollRef} data-testid="swap-scroll">
        <div data-testid="swap-total" data-total={vList.totalSize}>
          {vList.virtualItems.map((vItem) => {
            const item = items[vItem.index];
            return (
              <div
                key={vItem.key}
                data-item-key={String(vItem.key)}
                data-start={vItem.start}
                data-size={vItem.size}
                ref={(el) => {
                  if (el) {
                    Object.defineProperty(el, "getBoundingClientRect", {
                      value: () => ({ height: item.height }),
                      configurable: true,
                    });
                  }
                  vList.measureElement(vItem.index, el);
                }}
              />
            );
          })}
        </div>
      </div>
    );
  }

  const readLayout = (container: HTMLElement) => ({
    totalSize: Number(container.querySelector('[data-testid="swap-total"]')?.getAttribute("data-total")),
    rows: Array.from(container.querySelectorAll("[data-item-key]")).map((el) => ({
      key: el.getAttribute("data-item-key"),
      start: Number(el.getAttribute("data-start")),
      size: Number(el.getAttribute("data-size")),
    })),
  });

  try {
    const { container, rerender } = render(<FilterSwapHarness mode="short" />);
    assert.deepEqual(readLayout(container), {
      totalSize: 120,
      rows: [
        { key: "short-0", start: 0, size: 40 },
        { key: "short-1", start: 40, size: 40 },
        { key: "short-2", start: 80, size: 40 },
      ],
    });

    // Switch to equal-length tall dataset so its heights get measured & cached.
    rerender(<FilterSwapHarness mode="tall" />);
    assert.deepEqual(readLayout(container), {
      totalSize: 360,
      rows: [
        { key: "tall-0", start: 0, size: 120 },
        { key: "tall-1", start: 120, size: 120 },
        { key: "tall-2", start: 240, size: 120 },
      ],
    });

    // Swap back to short (already cached: no measureVersion bump) — offsets must update immediately.
    rerender(<FilterSwapHarness mode="short" />);
    assert.deepEqual(readLayout(container), {
      totalSize: 120,
      rows: [
        { key: "short-0", start: 0, size: 40 },
        { key: "short-1", start: 40, size: 40 },
        { key: "short-2", start: 80, size: 40 },
      ],
    });

    // Swap back to tall (already cached) — taller rows must NOT reuse shorter offsets.
    rerender(<FilterSwapHarness mode="tall" />);
    assert.deepEqual(readLayout(container), {
      totalSize: 360,
      rows: [
        { key: "tall-0", start: 0, size: 120 },
        { key: "tall-1", start: 120, size: 120 },
        { key: "tall-2", start: 240, size: 120 },
      ],
    });
  } finally {
    cleanup();
  }
});
