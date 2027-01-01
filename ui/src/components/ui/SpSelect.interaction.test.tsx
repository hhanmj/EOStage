import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React, { useState } from "react";
import { render, cleanup, fireEvent } from "../../test-utils/render-harness";
import { screen, act } from "@testing-library/react";
import { SpSelect, type SpSelectOption } from "./SpSelect";

test.afterEach(() => {
  cleanup();
});

const OPTIONS: SpSelectOption[] = [
  { value: "sar", label: "数据检索" },
  { value: "dem", label: "DEM 规划" },
  { value: "orbit", label: "精密轨道" },
  { value: "convert", label: "高程转换", disabled: true },
];

test("SpSelect renders with selected label, opens dropdown, and triggers onChange", () => {
  function SelectHarness() {
    const [val, setVal] = useState("sar");
    return (
      <SpSelect
        data-testid="mode-select"
        value={val}
        onChange={setVal}
        options={OPTIONS}
        aria-label="模式选择"
      />
    );
  }

  render(<SelectHarness />);

  const trigger = screen.getByTestId("mode-select");
  assert.strictEqual(trigger.textContent?.includes("数据检索"), true);
  assert.strictEqual(trigger.getAttribute("aria-expanded"), "false");

  // 点击展开
  fireEvent.click(trigger);
  assert.strictEqual(trigger.getAttribute("aria-expanded"), "true");
  const listbox = screen.getByRole("listbox");
  assert.ok(listbox);

  // 点击选择 DEM 规划
  const demOption = screen.getByText("DEM 规划");
  fireEvent.click(demOption);

  // 展开关闭，值更新为 DEM 规划
  assert.strictEqual(trigger.textContent?.includes("DEM 规划"), true);
  assert.strictEqual(trigger.getAttribute("aria-expanded"), "false");
});

test("SpSelect supports keyboard navigation (ArrowDown, Enter, Escape)", () => {
  let selected = "sar";
  const { rerender } = render(
    <SpSelect
      data-testid="keyboard-select"
      value={selected}
      onChange={(v) => {
        selected = v;
      }}
      options={OPTIONS}
      aria-label="模式选择"
    />
  );

  const trigger = screen.getByTestId("keyboard-select");

  // 按下回车打开
  fireEvent.keyDown(trigger, { key: "Enter" });
  assert.strictEqual(trigger.getAttribute("aria-expanded"), "true");

  // 下移一项并回车选中
  fireEvent.keyDown(trigger, { key: "ArrowDown" });
  fireEvent.keyDown(trigger, { key: "Enter" });

  assert.strictEqual(selected, "dem");
  rerender(
    <SpSelect
      data-testid="keyboard-select"
      value={selected}
      onChange={(v) => {
        selected = v;
      }}
      options={OPTIONS}
      aria-label="模式选择"
    />
  );
  assert.strictEqual(trigger.textContent?.includes("DEM 规划"), true);

  // 再次打开后按 Escape 关闭
  fireEvent.keyDown(trigger, { key: " " });
  assert.strictEqual(trigger.getAttribute("aria-expanded"), "true");
  fireEvent.keyDown(trigger, { key: "Escape" });
  assert.strictEqual(trigger.getAttribute("aria-expanded"), "false");
});

test("SpSelect portals fixed-position popover with dynamic minWidth/maxWidth, z-[3000], .sp-modern scope, and full title tooltip", () => {
  render(
    <div className="sp-modern">
      <SpSelect
        data-testid="wide-select"
        value="cog"
        onChange={() => {}}
        options={[
          { value: "cog", label: "COG 云优化 GeoTIFF (.tif)", description: "Cloud Optimized GeoTIFF" },
          { value: "mbtiles", label: "MBTiles 离线瓦片库 (.mbtiles)" },
        ]}
        aria-label="导出格式"
      />
    </div>
  );

  fireEvent.click(screen.getByTestId("wide-select"));
  const listbox = screen.getByRole("listbox", { name: "导出格式" });
  assert.equal(listbox.parentElement, document.body);
  assert.equal(listbox.style.position, "fixed");
  assert.ok(listbox.style.minWidth.length > 0, "portal listbox must compute inline minWidth");
  assert.ok(listbox.style.maxWidth.includes("460px"), `expected bounded maxWidth up to 460px, got: ${listbox.style.maxWidth}`);
  assert.equal(listbox.className.includes("w-max"), true);
  assert.equal(listbox.className.includes("z-[3000]"), true);
  assert.equal(listbox.className.includes("sp-modern"), true);
  const firstOpt = screen.getByRole("option", { name: /COG 云优化/ });
  assert.ok(firstOpt.getAttribute("title")?.includes("COG 云优化 GeoTIFF (.tif)"));
  assert.equal(listbox.className.includes("eo-visible-scrollbar"), true);
  assert.equal(listbox.className.includes("scroll-py-1"), true);
});

test("SpSelect maintains strict 4px gap, removes 88px overlap floor, and clamps ultra-cramped viewports", () => {
  const origInnerHeight = window.innerHeight;
  Object.defineProperty(window, "innerHeight", { value: 120, configurable: true });
  try {
    render(
      <SpSelect
        data-testid="tight-select"
        value="sar"
        onChange={() => {}}
        options={OPTIONS}
        aria-label="紧凑模式"
      />,
    );
    const trigger = screen.getByTestId("tight-select");
    const origRect = trigger.getBoundingClientRect.bind(trigger);
    // Trigger sits near bottom so only 44px remains below (below old 88px floor) and 52px above
    trigger.getBoundingClientRect = () =>
      ({
        ...origRect(),
        top: 64,
        bottom: 92,
        left: 20,
        right: 220,
        width: 200,
        height: 28,
        x: 20,
        y: 64,
        toJSON: () => ({}),
      }) as DOMRect;
    fireEvent.click(trigger);
    const listbox = screen.getByRole("listbox", { name: "紧凑模式" });
    const maxH = Number.parseFloat(listbox.style.maxHeight);
    assert.ok(maxH > 0 && maxH <= 52, `expected maxHeight <= 52 (no 88px overlap floor), got ${maxH}`);
    assert.equal(Number.parseFloat(listbox.style.bottom), 60);
    cleanup();

    // Ultra-cramped viewport: neither above nor below can fit one complete option
    Object.defineProperty(window, "innerHeight", { value: 60, configurable: true });
    render(
      <SpSelect
        data-testid="cramped-select"
        value="sar"
        onChange={() => {}}
        options={OPTIONS}
        aria-label="极小视口"
      />,
    );
    const trigger2 = screen.getByTestId("cramped-select");
    trigger2.getBoundingClientRect = () =>
      ({
        ...origRect(),
        top: 20,
        bottom: 48,
        left: 20,
        right: 220,
        width: 200,
        height: 28,
        x: 20,
        y: 20,
        toJSON: () => ({}),
      }) as DOMRect;
    fireEvent.click(trigger2);
    const listbox2 = screen.getByRole("listbox", { name: "极小视口" });
    assert.equal(Number.parseFloat(listbox2.style.top), 8);
    assert.equal(listbox2.style.overflowY, "auto");
    const crampedMaxH = Number.parseFloat(listbox2.style.maxHeight);
    assert.ok(crampedMaxH > 0 && crampedMaxH <= 44, `expected clamped height in (0, 44], got ${crampedMaxH}`);
  } finally {
    Object.defineProperty(window, "innerHeight", { value: origInnerHeight, configurable: true });
  }
});

test("SpSelect snaps maxHeight to whole measured option rows so subtitles are not sliced", () => {
  const origInnerHeight = window.innerHeight;
  const origRaf = window.requestAnimationFrame;
  const origCaf = window.cancelAnimationFrame;
  const callbacks: FrameRequestCallback[] = [];
  Object.defineProperty(window, "innerHeight", { value: 360, configurable: true });
  window.requestAnimationFrame = (cb) => {
    callbacks.push(cb);
    return callbacks.length;
  };
  window.cancelAnimationFrame = () => {};
  try {
    const richOptions: SpSelectOption[] = Array.from({ length: 8 }, (_, idx) => ({
      value: `src-${idx + 1}`,
      label: `图源 ${idx + 1}`,
      description: `子标题说明 ${idx + 1}`,
    }));
    render(
      <SpSelect
        data-testid="snap-select"
        value="src-1"
        onChange={() => {}}
        options={richOptions}
        aria-label="图源选择"
      />,
    );
    const trigger = screen.getByTestId("snap-select");
    const origRect = trigger.getBoundingClientRect.bind(trigger);
    trigger.getBoundingClientRect = () =>
      ({
        ...origRect(),
        top: 30,
        bottom: 58,
        left: 16,
        right: 260,
        width: 244,
        height: 28,
        x: 16,
        y: 30,
        toJSON: () => ({}),
      }) as DOMRect;

    fireEvent.click(trigger);
    const listbox = screen.getByRole("listbox", { name: "图源选择" });
    // Available space below = 360 - 58 - 8 - 4 = 290; each option row = 50px + py-1(8px) => 5 full rows = 258px (never slices 6th row!)
    for (const child of Array.from(listbox.children)) {
      Object.defineProperty(child, "offsetHeight", { value: 50, configurable: true });
    }
    act(() => {
      const raf1 = callbacks.shift();
      assert.ok(raf1);
      raf1!(16);
      const raf2 = callbacks.shift();
      assert.ok(raf2);
      raf2!(32);
    });
    assert.equal(Number.parseFloat(listbox.style.top), 62);
    assert.equal(Number.parseFloat(listbox.style.maxHeight), 258);
    assert.equal(listbox.style.overflowY, "auto");
  } finally {
    window.requestAnimationFrame = origRaf;
    window.cancelAnimationFrame = origCaf;
    Object.defineProperty(window, "innerHeight", { value: origInnerHeight, configurable: true });
  }
});

test("SpSelect measures fractional getBoundingClientRect heights and list chrome under 110% DPI", () => {
  const origInnerHeight = window.innerHeight;
  const origRaf = window.requestAnimationFrame;
  const origCaf = window.cancelAnimationFrame;
  const origGetComputedStyle = window.getComputedStyle;
  const callbacks: FrameRequestCallback[] = [];
  Object.defineProperty(window, "innerHeight", { value: 360, configurable: true });
  window.requestAnimationFrame = (cb) => {
    callbacks.push(cb);
    return callbacks.length;
  };
  window.cancelAnimationFrame = () => {};
  try {
    const richOptions: SpSelectOption[] = Array.from({ length: 8 }, (_, idx) => ({
      value: `dpi-${idx + 1}`,
      label: `源 ${idx + 1}`,
      description: `DPI 说明 ${idx + 1}`,
    }));
    render(
      <SpSelect
        data-testid="dpi-select"
        value="dpi-1"
        onChange={() => {}}
        options={richOptions}
        aria-label="DPI 图源选择"
      />,
    );
    const trigger = screen.getByTestId("dpi-select");
    const origRect = trigger.getBoundingClientRect.bind(trigger);
    trigger.getBoundingClientRect = () =>
      ({
        ...origRect(),
        top: 30,
        bottom: 58,
        left: 16,
        right: 260,
        width: 244,
        height: 28,
        x: 16,
        y: 30,
        toJSON: () => ({}),
      }) as DOMRect;

    fireEvent.click(trigger);
    const listbox = screen.getByRole("listbox", { name: "DPI 图源选择" });
    window.getComputedStyle = ((el: Element) => {
      if (el === listbox) {
        return {
          ...origGetComputedStyle(el),
          paddingTop: "4.4px",
          paddingBottom: "4.4px",
          borderTopWidth: "1.1px",
          borderBottomWidth: "1.1px",
        } as CSSStyleDeclaration;
      }
      return origGetComputedStyle(el);
    }) as typeof window.getComputedStyle;

    // Integer offsetHeight = 49 would under-measure by 0.4px per row (2px across 5 rows).
    // With fractional rect height = 49.4 and chrome = 11.0 => 5 rows = 258.0px (<= 290px).
    for (const child of Array.from(listbox.children)) {
      Object.defineProperty(child, "offsetHeight", { value: 49, configurable: true });
      (child as HTMLElement).getBoundingClientRect = () =>
        ({
          top: 0,
          bottom: 49.4,
          left: 0,
          right: 244,
          width: 244,
          height: 49.4,
          x: 0,
          y: 0,
          toJSON: () => ({}),
        }) as DOMRect;
    }
    act(() => {
      const raf1 = callbacks.shift();
      assert.ok(raf1);
      raf1!(16);
      const raf2 = callbacks.shift();
      assert.ok(raf2);
      raf2!(32);
    });
    assert.equal(Number.parseFloat(listbox.style.maxHeight), 258);
  } finally {
    window.getComputedStyle = origGetComputedStyle;
    window.requestAnimationFrame = origRaf;
    window.cancelAnimationFrame = origCaf;
    Object.defineProperty(window, "innerHeight", { value: origInnerHeight, configurable: true });
  }
});

test("SpSelect tracks aria-activedescendant and scrolls highlighted option into view", () => {
  const origInnerHeight = window.innerHeight;
  Object.defineProperty(window, "innerHeight", { value: 600, configurable: true });
  try {
    render(
      <SpSelect
        data-testid="scroll-select"
        value="sar"
        onChange={() => {}}
        options={OPTIONS}
        aria-label="滚动模式"
      />,
    );
    const trigger = screen.getByTestId("scroll-select");
    fireEvent.click(trigger);
    const listbox = screen.getByRole("listbox", { name: "滚动模式" });
    const scrolledIds: string[] = [];
    for (const child of Array.from(listbox.children)) {
      (child as HTMLElement).scrollIntoView = () => {
        scrolledIds.push(child.id);
      };
    }
    fireEvent.keyDown(trigger, { key: "ArrowDown" });
    const activeId = trigger.getAttribute("aria-activedescendant");
    assert.ok(activeId && activeId.endsWith("-opt-1"), `expected -opt-1 active descendant, got ${activeId}`);
    assert.ok(scrolledIds.includes(activeId), "expected scrollIntoView on highlighted option");
  } finally {
    Object.defineProperty(window, "innerHeight", { value: origInnerHeight, configurable: true });
  }
});

test("SpSelect re-measures trigger rect on double rAF and cancels pending frames on unmount", () => {
  const origInnerHeight = window.innerHeight;
  const origRaf = window.requestAnimationFrame;
  const origCaf = window.cancelAnimationFrame;
  Object.defineProperty(window, "innerHeight", { value: 600, configurable: true });
  const callbacks: FrameRequestCallback[] = [];
  const cancelledIds: number[] = [];
  window.requestAnimationFrame = (cb) => {
    callbacks.push(cb);
    return callbacks.length;
  };
  window.cancelAnimationFrame = (id) => {
    cancelledIds.push(id);
  };
  try {
    const view = render(
      <SpSelect
        data-testid="raf-select"
        value="sar"
        onChange={() => {}}
        options={OPTIONS}
        aria-label="图源选择"
      />,
    );
    const trigger = screen.getByTestId("raf-select");
    const origRect = trigger.getBoundingClientRect.bind(trigger);
    let currentTop = 100;
    trigger.getBoundingClientRect = () =>
      ({
        ...origRect(),
        top: currentTop,
        bottom: currentTop + 28,
        left: 20,
        right: 220,
        width: 200,
        height: 28,
        x: 20,
        y: currentTop,
        toJSON: () => ({}),
      }) as DOMRect;

    fireEvent.click(trigger);
    const listbox = screen.getByRole("listbox", { name: "图源选择" });
    assert.equal(Number.parseFloat(listbox.style.top), 132);

    // Simulate layout shift settling after navigation
    currentTop = 180;
    act(() => {
      const raf1 = callbacks.shift();
      assert.ok(raf1);
      raf1!(16);
      const raf2 = callbacks.shift();
      assert.ok(raf2);
      raf2!(32);
    });
    assert.equal(Number.parseFloat(listbox.style.top), 212);

    // Re-open and unmount before frames fire -> pending raf must be cancelled
    fireEvent.keyDown(trigger, { key: "Escape" });
    fireEvent.click(trigger);
    view.unmount();
    assert.ok(cancelledIds.length >= 1, "expected pending rAF to be cancelled on unmount");
  } finally {
    window.requestAnimationFrame = origRaf;
    window.cancelAnimationFrame = origCaf;
    Object.defineProperty(window, "innerHeight", { value: origInnerHeight, configurable: true });
  }
});
