import "@/test-utils/setup-dom";
import test from "node:test";
import assert from "node:assert/strict";
import React, { useRef } from "react";
import { act, cleanup, fireEvent, render } from "@testing-library/react";
import {
  clampFloatingOffset,
  FloatingMapCard,
  type FloatingMapCardAnchor,
} from "./FloatingMapCard";

function mockRect(el: HTMLElement, rect: { left: number; top: number; width: number; height: number }) {
  Object.defineProperty(el, "getBoundingClientRect", {
    configurable: true,
    value: () => ({
      left: rect.left,
      top: rect.top,
      right: rect.left + rect.width,
      bottom: rect.top + rect.height,
      width: rect.width,
      height: rect.height,
      x: rect.left,
      y: rect.top,
      toJSON: () => rect,
    }),
  });
}

function Harness({
  anchor = "top-right",
  storageKey,
  onHeaderBtnClick,
  defaultCollapsed = false,
}: {
  anchor?: FloatingMapCardAnchor;
  storageKey?: string;
  onHeaderBtnClick?: () => void;
  defaultCollapsed?: boolean;
}) {
  const boundsRef = useRef<HTMLDivElement | null>(null);
  return (
    <div ref={boundsRef} data-testid="map-bounds" style={{ position: "relative", width: 800, height: 600 }}>
      <FloatingMapCard
        storageKey={storageKey}
        defaultAnchor={anchor}
        insets={{ top: 12, right: 12, bottom: 12, left: 12 }}
        defaultCollapsed={defaultCollapsed}
        boundsContainerRef={boundsRef}
        testId="floating-dock"
        cardTestId="floating-card"
        collapseButtonTestId="floating-collapse-btn"
        ariaLabel="Floating test card"
        headerLeading={<span data-testid="floating-title">Layer HUD</span>}
        headerActions={
          <button
            type="button"
            data-testid="floating-header-action"
            onClick={onHeaderBtnClick}
          >
            Action
          </button>
        }
        renderCollapsed={({ toggleCollapse }) => (
          <div data-testid="floating-collapsed-pill" className="flex items-center gap-2">
            <span>Compact Pill</span>
            <button
              type="button"
              data-testid="floating-collapse-btn"
              onClick={toggleCollapse}
              aria-expanded={false}
            >
              Expand
            </button>
          </div>
        )}
      >
        <div data-testid="floating-body">Expanded card body</div>
      </FloatingMapCard>
    </div>
  );
}

test("FloatingMapCard anchors cleanly to requested corner without centering", () => {
  const view = render(<Harness anchor="top-right" />);
  try {
    const dock = view.getByTestId("floating-dock");
    assert.equal(dock.getAttribute("data-floating-anchor"), "top-right");
    assert.equal(dock.style.top, "12px");
    assert.equal(dock.style.right, "12px");
    assert.equal(dock.style.left, "");
    assert.ok(!dock.className.includes("left-1/2"), "must never anchor at top-center");
    assert.ok(!dock.className.includes("-translate-x-1/2"), "must never translate-center");

    const card = view.getByTestId("floating-card");
    assert.ok(card.className.includes("bg-white/92"));
    assert.ok(card.className.includes("backdrop-blur-md"));
    assert.ok(card.className.includes("dark:bg-[#232323]/92"));
  } finally {
    view.unmount();
    cleanup();
  }
});

test("FloatingMapCard drags via handle, clamps within container bounds, persists, and double-click resets", () => {
  const storageKey = "eostage.test.floatingCard.drag.v1";
  window.localStorage.removeItem(storageKey);

  const view = render(<Harness anchor="top-right" storageKey={storageKey} />);
  try {
    const bounds = view.getByTestId("map-bounds");
    const dock = view.getByTestId("floating-dock");
    const handle = dock.querySelector("[data-floating-drag-handle='true']") as HTMLElement;
    assert.ok(handle, "drag handle must exist");

    // Bounds: 800x600; Card sits at top-right: left=588, top=12, width=200, height=160
    mockRect(bounds, { left: 0, top: 0, width: 800, height: 600 });
    mockRect(dock, { left: 588, top: 12, width: 200, height: 160 });

    // Drag left by 120px and down by 80px
    fireEvent.pointerDown(handle, { pointerId: 1, button: 0, clientX: 650, clientY: 30 });
    fireEvent.pointerMove(handle, { pointerId: 1, clientX: 530, clientY: 110 });
    fireEvent.pointerUp(handle, { pointerId: 1, clientX: 530, clientY: 110 });

    assert.equal(dock.getAttribute("data-floating-offset-x"), "-120");
    assert.equal(dock.getAttribute("data-floating-offset-y"), "80");
    assert.equal(window.localStorage.getItem(storageKey), JSON.stringify({ x: -120, y: 80 }));

    // Drag far outside left/bottom bounds -> strictly clamped within 8px viewport padding
    mockRect(dock, { left: 588 - 120, top: 12 + 80, width: 200, height: 160 });
    fireEvent.pointerDown(handle, { pointerId: 2, button: 0, clientX: 500, clientY: 100 });
    fireEvent.pointerMove(handle, { pointerId: 2, clientX: -1000, clientY: 2000 });
    fireEvent.pointerUp(handle, { pointerId: 2, clientX: -1000, clientY: 2000 });

    // minLeft - baseLeft = 8 - 588 = -580; maxTop - baseTop = (600 - 160 - 8) - 12 = 420
    assert.equal(dock.getAttribute("data-floating-offset-x"), "-580");
    assert.equal(dock.getAttribute("data-floating-offset-y"), "420");

    // Double-click drag handle resets to (0, 0) and clears persisted offset
    fireEvent.doubleClick(handle);
    assert.equal(dock.getAttribute("data-floating-offset-x"), "0");
    assert.equal(dock.getAttribute("data-floating-offset-y"), "0");
    assert.equal(window.localStorage.getItem(storageKey), null);
  } finally {
    window.localStorage.removeItem(storageKey);
    view.unmount();
    cleanup();
  }
});

test("FloatingMapCard does not initiate drag when clicking interactive header buttons", () => {
  let actionClicks = 0;
  const view = render(
    <Harness
      anchor="top-left"
      onHeaderBtnClick={() => {
        actionClicks += 1;
      }}
    />,
  );
  try {
    const bounds = view.getByTestId("map-bounds");
    const dock = view.getByTestId("floating-dock");
    const actionBtn = view.getByTestId("floating-header-action");
    mockRect(bounds, { left: 0, top: 0, width: 800, height: 600 });
    mockRect(dock, { left: 12, top: 12, width: 200, height: 160 });

    fireEvent.pointerDown(actionBtn, { pointerId: 3, button: 0, clientX: 180, clientY: 24 });
    fireEvent.pointerMove(actionBtn, { pointerId: 3, clientX: 280, clientY: 124 });
    fireEvent.pointerUp(actionBtn, { pointerId: 3, clientX: 280, clientY: 124 });
    fireEvent.click(actionBtn);

    assert.equal(actionClicks, 1);
    assert.equal(dock.getAttribute("data-floating-offset-x"), "0");
    assert.equal(dock.getAttribute("data-floating-offset-y"), "0");
  } finally {
    view.unmount();
    cleanup();
  }
});

test("FloatingMapCard re-clamps offset via ResizeObserver when container shrinks", () => {
  const OriginalRO = globalThis.ResizeObserver;
  let roCallback: ResizeObserverCallback | null = null;
  class MockResizeObserver {
    constructor(cb: ResizeObserverCallback) {
      roCallback = cb;
    }
    observe() {}
    unobserve() {}
    disconnect() {}
  }
  (globalThis as unknown as { ResizeObserver: typeof ResizeObserver }).ResizeObserver =
    MockResizeObserver as unknown as typeof ResizeObserver;

  const view = render(<Harness anchor="top-left" />);
  try {
    const bounds = view.getByTestId("map-bounds");
    const dock = view.getByTestId("floating-dock");
    const handle = dock.querySelector("[data-floating-drag-handle='true']") as HTMLElement;

    mockRect(bounds, { left: 0, top: 0, width: 1000, height: 700 });
    mockRect(dock, { left: 12, top: 12, width: 200, height: 160 });

    // Drag card to x=+700, y=+400 (valid inside 1000x700)
    fireEvent.pointerDown(handle, { pointerId: 4, button: 0, clientX: 50, clientY: 30 });
    fireEvent.pointerMove(handle, { pointerId: 4, clientX: 750, clientY: 430 });
    fireEvent.pointerUp(handle, { pointerId: 4, clientX: 750, clientY: 430 });

    assert.equal(dock.getAttribute("data-floating-offset-x"), "700");
    assert.equal(dock.getAttribute("data-floating-offset-y"), "400");

    // Container shrinks to 500x400; card rect reflects previous offset
    mockRect(bounds, { left: 0, top: 0, width: 500, height: 400 });
    mockRect(dock, { left: 12 + 700, top: 12 + 400, width: 200, height: 160 });
    assert.ok(roCallback, "ResizeObserver callback must be registered");
    act(() => {
      roCallback!([], {} as ResizeObserver);
    });

    // Re-clamped to maxLeft - baseLeft = (500 - 200 - 8) - 12 = 280; maxTop - baseTop = (400 - 160 - 8) - 12 = 220
    assert.equal(dock.getAttribute("data-floating-offset-x"), "280");
    assert.equal(dock.getAttribute("data-floating-offset-y"), "220");
  } finally {
    (globalThis as unknown as { ResizeObserver: typeof ResizeObserver }).ResizeObserver = OriginalRO;
    view.unmount();
    cleanup();
  }
});

test("FloatingMapCard toggles cleanly between expanded card and compact collapsed capsule", () => {
  const view = render(<Harness anchor="top-right" />);
  try {
    const dock = view.getByTestId("floating-dock");
    assert.equal(dock.getAttribute("data-floating-collapsed"), "false");
    assert.ok(view.queryByTestId("floating-body") !== null);

    // Collapse to compact pill
    fireEvent.click(view.getByTestId("floating-collapse-btn"));
    assert.equal(dock.getAttribute("data-floating-collapsed"), "true");
    assert.equal(view.queryByTestId("floating-body"), null);
    assert.ok(view.queryByTestId("floating-collapsed-pill") !== null);
    assert.ok(view.getByTestId("floating-card").className.includes("rounded-full"));

    // Expand back to full card
    fireEvent.click(view.getByTestId("floating-collapse-btn"));
    assert.equal(dock.getAttribute("data-floating-collapsed"), "false");
    assert.ok(view.queryByTestId("floating-body") !== null);
  } finally {
    view.unmount();
    cleanup();
  }
});

test("clampFloatingOffset handles degenerate zero-size bounds safely", () => {
  const out = clampFloatingOffset({
    proposed: { x: 42, y: -18 },
    current: { x: 0, y: 0 },
    cardRect: { left: 0, top: 0, width: 0, height: 0 },
    boundsRect: { left: 0, top: 0, width: 0, height: 0 },
    padding: 8,
  });
  assert.deepEqual(out, { x: 42, y: -18 });
});

test("FloatingMapCard routes entrance animation class to surfaceRef and uses sp-floating-card-dock without transition-transform", () => {
  const boundsRef = React.createRef<HTMLDivElement>();
  const view = render(
    <div ref={boundsRef} data-testid="map-bounds" style={{ position: "relative", width: 800, height: 600 }}>
      <FloatingMapCard
        defaultAnchor="top-left"
        insets={{ top: 60, left: 60, right: 12, bottom: 12 }}
        safeInsets={{ top: 8, right: 8, bottom: 36, left: 56 }}
        boundsContainerRef={boundsRef}
        surfaceClassName="sp-popover-blur-in"
        testId="floating-dock"
        cardTestId="floating-card"
        collapseButtonTestId="floating-collapse-btn"
        ariaLabel="Animated test card"
        headerLeading={<span>Layer Stack</span>}
      >
        <div>Body</div>
      </FloatingMapCard>
    </div>,
  );
  try {
    const dock = view.getByTestId("floating-dock");
    const card = view.getByTestId("floating-card");
    assert.ok(!dock.className.includes("sp-popover-blur-in"), "outer wrapperRef must not carry sp-popover-blur-in");
    assert.ok(card.className.includes("sp-popover-blur-in"), "inner surfaceRef must receive sp-popover-blur-in");
    assert.ok(!dock.className.includes("transition-transform"), "outer wrapperRef must not carry transition-transform");
    assert.ok(dock.className.includes("sp-floating-card-dock"), "outer wrapperRef must carry sp-floating-card-dock");
  } finally {
    view.unmount();
    cleanup();
  }
});

test("clampFloatingOffset enforces directional safeInsets and reclampIntoViewport clamps overflow from (0, 0)", () => {
  const clamped = clampFloatingOffset({
    proposed: { x: -500, y: 600 },
    current: { x: 0, y: 0 },
    cardRect: { left: 588, top: 12, width: 200, height: 160 },
    boundsRect: { left: 0, top: 0, width: 800, height: 600 },
    padding: 8,
    safeInsets: { left: 56, bottom: 36, top: 8, right: 8 },
  });
  // minLeft = 56 -> x >= 56 - 588 = -532 (keeps left MapToolbar unobstructed)
  // maxTop = 600 - 160 - 36 = 404 -> y <= 404 - 12 = 392 (keeps bottom bar unobstructed)
  assert.equal(clamped.x, -500);
  assert.equal(clamped.y, 392);

  const clampedLeft = clampFloatingOffset({
    proposed: { x: -700, y: 0 },
    current: { x: 0, y: 0 },
    cardRect: { left: 588, top: 12, width: 200, height: 160 },
    boundsRect: { left: 0, top: 0, width: 800, height: 600 },
    padding: 8,
    safeInsets: { left: 56, bottom: 36, top: 8, right: 8 },
  });
  assert.equal(clampedLeft.x, -532);

  // Verify reclampIntoViewport does not blindly early-return at (0, 0) when a narrow resize overflows bounds
  const OriginalRO = globalThis.ResizeObserver;
  let roCallback: ResizeObserverCallback | null = null;
  class MockResizeObserver {
    constructor(cb: ResizeObserverCallback) {
      roCallback = cb;
    }
    observe() {}
    unobserve() {}
    disconnect() {}
  }
  (globalThis as unknown as { ResizeObserver: typeof ResizeObserver }).ResizeObserver =
    MockResizeObserver as unknown as typeof ResizeObserver;

  const view = render(<Harness anchor="top-left" />);
  try {
    const bounds = view.getByTestId("map-bounds");
    const dock = view.getByTestId("floating-dock");
    // Card at offset (0, 0) sits at left=60, width=320 inside a container shrunk to width=340 -> overflows right edge by 48px
    mockRect(bounds, { left: 0, top: 0, width: 340, height: 400 });
    mockRect(dock, { left: 60, top: 12, width: 320, height: 160 });
    assert.ok(roCallback, "ResizeObserver callback must be registered");
    act(() => {
      roCallback!([], {} as ResizeObserver);
    });
    // maxLeft = Math.max(8, 340 - 320 - 8) = 12; clampedX = 12 - 60 = -48
    assert.equal(dock.getAttribute("data-floating-offset-x"), "-48");
    assert.equal(dock.getAttribute("data-floating-offset-y"), "0");
  } finally {
    (globalThis as unknown as { ResizeObserver: typeof ResizeObserver }).ResizeObserver = OriginalRO;
    view.unmount();
    cleanup();
  }
});
