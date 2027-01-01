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
});

test("SpSelect closes portaled listbox when scrolled outside its clipping ancestor container", () => {
  render(
    <div data-testid="scroll-ancestor" style={{ overflowY: "auto", height: "120px" }}>
      <SpSelect
        data-testid="clipped-select"
        value="sar"
        onChange={() => {}}
        options={OPTIONS}
        aria-label="滚动裁剪测试"
      />
    </div>
  );

  const ancestor = screen.getByTestId("scroll-ancestor");
  const trigger = screen.getByTestId("clipped-select");
  const origAncestorRect = ancestor.getBoundingClientRect.bind(ancestor);
  const origTriggerRect = trigger.getBoundingClientRect.bind(trigger);

  ancestor.getBoundingClientRect = () =>
    ({ ...origAncestorRect(), top: 100, bottom: 220, left: 0, right: 320, width: 320, height: 120, x: 0, y: 100, toJSON: () => ({}) }) as DOMRect;
  let triggerTop = 120;
  trigger.getBoundingClientRect = () =>
    ({ ...origTriggerRect(), top: triggerTop, bottom: triggerTop + 28, left: 10, right: 200, width: 190, height: 28, x: 10, y: triggerTop, toJSON: () => ({}) }) as DOMRect;

  fireEvent.click(trigger);
  assert.strictEqual(trigger.getAttribute("aria-expanded"), "true");
  assert.ok(screen.queryByRole("listbox", { name: "滚动裁剪测试" }) !== null);

  // Scroll trigger above the clipping ancestor top edge
  triggerTop = 50;
  fireEvent.scroll(ancestor);
  assert.strictEqual(trigger.getAttribute("aria-expanded"), "false");
  assert.ok(screen.queryByRole("listbox", { name: "滚动裁剪测试" }) === null);
});

test("SpSelect never overlaps trigger, flips strictly above when space below is tight, and caps maxHeight to available space", () => {
  const origInnerHeight = window.innerHeight;
  Object.defineProperty(window, "innerHeight", { value: 320, configurable: true });
  try {
    const richOptions: SpSelectOption[] = Array.from({ length: 8 }, (_, idx) => ({
      value: `opt-${idx}`,
      label: `Option ${idx + 1}`,
      description: `Description line for option ${idx + 1}`,
    }));
    render(
      <SpSelect
        data-testid="flip-select"
        value="opt-0"
        onChange={() => {}}
        options={richOptions}
        aria-label="图源选择"
      />
    );
    const trigger = screen.getByTestId("flip-select");
    const origRect = trigger.getBoundingClientRect.bind(trigger);

    // Case 1: Near bottom (bottom=290 in 320px viewport -> only 18px below, 250px above) -> flips strictly ABOVE trigger
    trigger.getBoundingClientRect = () =>
      ({ ...origRect(), top: 262, bottom: 290, left: 20, right: 220, width: 200, height: 28, x: 20, y: 262, toJSON: () => ({}) }) as DOMRect;
    fireEvent.click(trigger);
    let listbox = screen.getByRole("listbox", { name: "图源选择" });
    const bottomOffset = Number.parseFloat(listbox.style.bottom);
    const topOffset = listbox.style.top ? Number.parseFloat(listbox.style.top) : Number.NaN;
    assert.ok(Number.isNaN(topOffset), "flipped-up listbox should anchor with bottom, not top");
    assert.equal(bottomOffset, 320 - 262 + 4);
    assert.ok(Number.parseFloat(listbox.style.maxHeight) <= 250);
    fireEvent.keyDown(trigger, { key: "Escape" });

    // Case 2: Near top (top=20, bottom=48 -> 260px below, only 8px above) -> stays strictly BELOW trigger
    trigger.getBoundingClientRect = () =>
      ({ ...origRect(), top: 20, bottom: 48, left: 20, right: 220, width: 200, height: 28, x: 20, y: 20, toJSON: () => ({}) }) as DOMRect;
    fireEvent.click(trigger);
    listbox = screen.getByRole("listbox", { name: "图源选择" });
    assert.equal(Number.parseFloat(listbox.style.top), 52);
    assert.ok(Number.parseFloat(listbox.style.maxHeight) <= 260);
    fireEvent.keyDown(trigger, { key: "Escape" });

    // Case 3: Tight space below AND above (120px viewport, trigger top=40 bottom=68 -> spaceAbove=28, spaceBelow=40 < 56px option height)
    // Falls back to viewport-clamped anchor [margin, vh - margin] so >= 1 complete option is visible and usable.
    Object.defineProperty(window, "innerHeight", { value: 120, configurable: true });
    trigger.getBoundingClientRect = () =>
      ({ ...origRect(), top: 40, bottom: 68, left: 20, right: 220, width: 200, height: 28, x: 20, y: 40, toJSON: () => ({}) }) as DOMRect;
    fireEvent.click(trigger);
    listbox = screen.getByRole("listbox", { name: "图源选择" });
    assert.equal(Number.parseFloat(listbox.style.top), 8);
    assert.ok(Number.parseFloat(listbox.style.maxHeight) >= 56, `expected >= 1 complete option height, got ${listbox.style.maxHeight}`);
    assert.ok(Number.parseFloat(listbox.style.maxHeight) <= 104, `expected maxHeight <= 104, got ${listbox.style.maxHeight}`);
    fireEvent.keyDown(trigger, { key: "Escape" });

    // Case 4: Zero space below AND above (36px viewport) -> accessible non-zero bounded maxHeight inside viewport, never 0px
    Object.defineProperty(window, "innerHeight", { value: 36, configurable: true });
    trigger.getBoundingClientRect = () =>
      ({ ...origRect(), top: 4, bottom: 32, left: 20, right: 220, width: 200, height: 28, x: 20, y: 4, toJSON: () => ({}) }) as DOMRect;
    fireEvent.click(trigger);
    listbox = screen.getByRole("listbox", { name: "图源选择" });
    assert.equal(Number.parseFloat(listbox.style.top), 8);
    assert.ok(Number.parseFloat(listbox.style.maxHeight) > 0, `open listbox must never render with maxHeight 0, got ${listbox.style.maxHeight}`);
    assert.ok(Number.parseFloat(listbox.style.maxHeight) <= 20, `expected clamped to vh - 2*margin (20), got ${listbox.style.maxHeight}`);
    assert.equal(listbox.style.overflowY, "auto");

    // Case 5: Keyboard navigation wires aria-activedescendant and calls scrollIntoView
    const scrolledIds: string[] = [];
    const options = Array.from(listbox.querySelectorAll('[role="option"]')) as HTMLElement[];
    for (const opt of options) {
      opt.scrollIntoView = () => {
        scrolledIds.push(opt.id);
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

test("SpSelect re-measures trigger rect on double requestAnimationFrame after first open", () => {
  const origInnerHeight = window.innerHeight;
  const origRaf = window.requestAnimationFrame;
  const origCaf = window.cancelAnimationFrame;
  Object.defineProperty(window, "innerHeight", { value: 600, configurable: true });
  const callbacks: FrameRequestCallback[] = [];
  window.requestAnimationFrame = (cb) => {
    callbacks.push(cb);
    return callbacks.length;
  };
  window.cancelAnimationFrame = () => {};
  try {
    render(
      <SpSelect
        data-testid="raf-select"
        value="sar"
        onChange={() => {}}
        options={OPTIONS}
        aria-label="图源选择"
      />
    );
    const trigger = screen.getByTestId("raf-select");
    const origRect = trigger.getBoundingClientRect.bind(trigger);
    let currentTop = 100;
    trigger.getBoundingClientRect = () =>
      ({ ...origRect(), top: currentTop, bottom: currentTop + 28, left: 20, right: 220, width: 200, height: 28, x: 20, y: currentTop, toJSON: () => ({}) }) as DOMRect;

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
    cleanup();
  } finally {
    window.requestAnimationFrame = origRaf;
    window.cancelAnimationFrame = origCaf;
    Object.defineProperty(window, "innerHeight", { value: origInnerHeight, configurable: true });
  }
});
