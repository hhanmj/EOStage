import "@/test-utils/setup-dom";
import assert from "node:assert/strict";
import test, { afterEach } from "node:test";
import React from "react";
import { cleanup, fireEvent, render } from "@testing-library/react";
import { ColormapPickerPopover } from "./ColormapPickerPopover";
import { CRAMERI_PRESETS } from "@/lib/crameriColormaps";

afterEach(() => {
  cleanup();
});

test("ColormapPickerPopover opens all 4 groups with 19 Crameri presets, dark badges, and real gradients", () => {
  const selected: string[] = [];
  const view = render(
    React.createElement(ColormapPickerPopover, {
      value: "roma",
      onChange: (cmap) => selected.push(cmap),
      testIdPrefix: "cmap-test",
    }),
  );

  const trigger = view.getByTestId("cmap-test-trigger");
  assert.equal(trigger.getAttribute("data-colormap"), "roma");
  assert.equal(trigger.getAttribute("aria-expanded"), "false");
  assert.ok(view.queryByTestId("cmap-test-popover") === null);

  fireEvent.click(trigger);
  assert.equal(trigger.getAttribute("aria-expanded"), "true");

  const popover = view.getByTestId("cmap-test-popover");
  assert.ok(popover !== null);
  for (const cat of ["diverging", "sequential", "cyclic", "multi_sequential"]) {
    assert.ok(view.getByTestId(`cmap-test-group-${cat}`), `Missing group ${cat}`);
  }
  for (const preset of CRAMERI_PRESETS) {
    assert.ok(view.getByTestId(`cmap-test-option-${preset.id}`), `Missing option ${preset.id}`);
  }
  assert.ok(view.getByTestId("cmap-test-dark-badge-berlin_r"));
  assert.ok(view.getByTestId("cmap-test-dark-badge-oslo"));

  // Real CSS gradient swatch present inside trigger and option.
  const swatch = view.getByTestId("cmap-test-swatch") as HTMLElement;
  assert.ok(swatch.style.background.includes("linear-gradient"));

  // Zero emoji characters anywhere inside the popover.
  assert.equal(/[\u{1F300}-\u{1FAFF}]/u.test(popover.textContent ?? ""), false);

  fireEvent.click(view.getByTestId("cmap-test-option-berlin_r"));
  assert.deepEqual(selected, ["berlin_r"]);
  assert.equal(view.queryByTestId("cmap-test-popover"), null);
});

test("ColormapPickerPopover toggles _r reverse and closes on Escape / outside pointerdown", () => {
  const changes: string[] = [];
  const view = render(
    React.createElement(ColormapPickerPopover, {
      value: "vik_r",
      onChange: (cmap) => changes.push(cmap),
      testIdPrefix: "cmap-rev",
    }),
  );

  // Trigger shows _r indicator for reversed preset.
  assert.ok(view.getByTestId("cmap-rev-reversed-indicator"));

  fireEvent.click(view.getByTestId("cmap-rev-trigger"));
  fireEvent.click(view.getByTestId("cmap-rev-reverse-btn"));
  assert.deepEqual(changes, ["vik"]);

  // Escape closes popover.
  fireEvent.keyDown(document, { key: "Escape" });
  assert.equal(view.queryByTestId("cmap-rev-popover"), null);

  // Reopen and close via outside pointerdown.
  fireEvent.click(view.getByTestId("cmap-rev-trigger"));
  assert.ok(view.getByTestId("cmap-rev-popover"));
  fireEvent.pointerDown(document.body);
  assert.equal(view.queryByTestId("cmap-rev-popover"), null);
});
