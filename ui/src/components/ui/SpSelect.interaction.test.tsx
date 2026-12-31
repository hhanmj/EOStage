import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React, { useState } from "react";
import { render, cleanup, fireEvent } from "../../test-utils/render-harness";
import { screen } from "@testing-library/react";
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
