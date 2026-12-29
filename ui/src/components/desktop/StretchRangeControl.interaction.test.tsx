import "@/test-utils/setup-dom";
import assert from "node:assert/strict";
import test, { afterEach } from "node:test";
import React from "react";
import { cleanup, fireEvent, render } from "@testing-library/react";
import { StretchRangeControl } from "./StretchRangeControl";
import { InsarVelocityColorbar } from "./InsarVelocityColorbar";

afterEach(() => {
  cleanup();
});

test("StretchRangeControl supports Auto, Symmetric presets + numeric input, Asymmetric validation, and Reset", () => {
  const emitted: Array<Record<string, unknown>> = [];
  const view = render(
    React.createElement(StretchRangeControl, {
      value: { mode: "auto", vabs: null, vmin: null, vmax: null },
      autoVabs: 22,
      unit: "mm/yr",
      zeroAnchored: true,
      testIdPrefix: "stretch-test",
      onChange: (next) => emitted.push(next as unknown as Record<string, unknown>),
    }),
  );

  assert.ok(view.getByTestId("stretch-test-auto-hint").textContent?.includes("22"));

  // Switch to Symmetric mode.
  fireEvent.click(view.getByTestId("stretch-test-mode-symmetric"));
  assert.deepEqual(emitted[0], { mode: "symmetric", vabs: 22, vmin: -22, vmax: 22 });

  view.rerender(
    React.createElement(StretchRangeControl, {
      value: { mode: "symmetric", vabs: 22, vmin: -22, vmax: 22 },
      autoVabs: 22,
      unit: "mm/yr",
      zeroAnchored: true,
      testIdPrefix: "stretch-test",
      onChange: (next) => emitted.push(next as unknown as Record<string, unknown>),
    }),
  );
  fireEvent.click(view.getByTestId("stretch-test-preset-50"));
  assert.deepEqual(emitted[1], { mode: "symmetric", vabs: 50, vmin: -50, vmax: 50 });

  const vabsInput = view.getByTestId("stretch-test-vabs-input");
  assert.ok(vabsInput.className.includes("dark:[color-scheme:dark]"));
  assert.ok(vabsInput.className.includes("[&::-webkit-inner-spin-button]:appearance-none"));
  fireEvent.change(vabsInput, { target: { value: "35" } });
  assert.deepEqual(emitted[2], { mode: "symmetric", vabs: 35, vmin: -35, vmax: 35 });

  // Reset button label must NOT duplicate the segmented Auto tab label.
  const autoTabText = view.getByTestId("stretch-test-mode-auto").textContent?.trim();
  const resetBtnText = view.getByTestId("stretch-test-reset-btn").textContent?.trim();
  assert.notEqual(resetBtnText, autoTabText, "reset button must show Reset/重置 instead of duplicating Auto");

  // Switch to Asymmetric mode.
  fireEvent.click(view.getByTestId("stretch-test-mode-asymmetric"));
  view.rerender(
    React.createElement(StretchRangeControl, {
      value: { mode: "asymmetric", vabs: 80, vmin: -80, vmax: 20 },
      autoVabs: 22,
      unit: "mm/yr",
      zeroAnchored: true,
      testIdPrefix: "stretch-test",
      onChange: (next) => emitted.push(next as unknown as Record<string, unknown>),
    }),
  );
  assert.ok(view.getByTestId("stretch-test-zero-badge"));
  for (const tid of ["stretch-test-vmin-input", "stretch-test-vmax-input"]) {
    const inp = view.getByTestId(tid);
    assert.ok(inp.className.includes("dark:[color-scheme:dark]"));
    assert.ok(inp.className.includes("[&::-webkit-inner-spin-button]:appearance-none"));
  }

  // Invalid range vmin >= vmax shows alert and must NOT emit.
  const countBeforeInvalid = emitted.length;
  fireEvent.change(view.getByTestId("stretch-test-vmin-input"), { target: { value: "30" } });
  assert.ok(view.getByTestId("stretch-test-error"));
  assert.equal(emitted.length, countBeforeInvalid);

  // Same-sign valid range shows non-zero hint and hides zero badge.
  fireEvent.change(view.getByTestId("stretch-test-vmin-input"), { target: { value: "5" } });
  assert.equal(view.queryByTestId("stretch-test-error"), null);
  assert.equal(view.queryByTestId("stretch-test-zero-badge"), null);
  assert.ok(view.getByTestId("stretch-test-nonzero-hint"));

  // Reset returns to Auto.
  fireEvent.click(view.getByTestId("stretch-test-reset-btn"));
  assert.deepEqual(emitted[emitted.length - 1], {
    mode: "auto",
    vabs: null,
    vmin: null,
    vmax: null,
  });
});

test("InsarVelocityColorbar renders asymmetric ticks with zero tick pinned at exact zeroPct", () => {
  const view = render(
    React.createElement(InsarVelocityColorbar, {
      vabs: 80,
      colormap: "roma",
      stretchMode: "asymmetric",
      vmin: -80,
      vmax: 20,
      "data-testid": "cb-asym",
    }),
  );

  const root = view.getByTestId("cb-asym");
  assert.equal(root.getAttribute("data-stretch-mode"), "asymmetric");
  assert.equal(root.getAttribute("data-zero-pct"), "80.00");
  assert.ok((root.textContent ?? "").includes("-80"));
  assert.ok((root.textContent ?? "").includes("20"));

  const zeroTick = view.getByTestId("cb-asym-zero-tick") as HTMLElement;
  assert.equal(zeroTick.style.left, "80%");
  const zeroMarker = view.getByTestId("cb-asym-zero-marker") as HTMLElement;
  assert.equal(zeroMarker.style.left, "80%");
  assert.ok(view.getByTestId("cb-asym-zero-anchor-tag"));
});

test("Carbon R1 P1-2: clearing Min or Max in asymmetric mode does NOT coerce empty string to 0 or emit errors/hints", () => {
  const emitted: Array<Record<string, unknown>> = [];
  const view = render(
    React.createElement(StretchRangeControl, {
      value: { mode: "asymmetric", vabs: 80, vmin: -80, vmax: 20 },
      autoVabs: 22,
      unit: "mm/yr",
      zeroAnchored: true,
      testIdPrefix: "stretch-clear",
      onChange: (next) => emitted.push(next as unknown as Record<string, unknown>),
    }),
  );

  // Clearing Min in [-80, +20] must not trigger onChange, nonzero hint, or error.
  fireEvent.change(view.getByTestId("stretch-clear-vmin-input"), { target: { value: "" } });
  assert.equal(emitted.length, 0);
  assert.equal(view.queryByTestId("stretch-clear-error"), null);
  assert.equal(view.queryByTestId("stretch-clear-nonzero-hint"), null);

  // Pressing Enter while empty shows validation error and still does not emit 0.
  fireEvent.keyDown(view.getByTestId("stretch-clear-vmin-input"), { key: "Enter" });
  assert.ok(view.getByTestId("stretch-clear-error"));
  assert.equal(emitted.length, 0);

  // Restore -80 and clear Max in [-80, +20].
  fireEvent.change(view.getByTestId("stretch-clear-vmin-input"), { target: { value: "-80" } });
  const countAfterRestore = emitted.length;
  fireEvent.change(view.getByTestId("stretch-clear-vmax-input"), { target: { value: "" } });
  assert.equal(emitted.length, countAfterRestore);
  assert.equal(view.queryByTestId("stretch-clear-error"), null);
  assert.equal(view.queryByTestId("stretch-clear-nonzero-hint"), null);

  // Rerender with all-negative [-80, -10] and clear Min -> no false alert, no emit.
  view.rerender(
    React.createElement(StretchRangeControl, {
      value: { mode: "asymmetric", vabs: 80, vmin: -80, vmax: -10 },
      autoVabs: 22,
      unit: "mm/yr",
      zeroAnchored: true,
      testIdPrefix: "stretch-clear",
      onChange: (next) => emitted.push(next as unknown as Record<string, unknown>),
    }),
  );
  const countBeforeNegClear = emitted.length;
  fireEvent.change(view.getByTestId("stretch-clear-vmin-input"), { target: { value: "" } });
  assert.equal(emitted.length, countBeforeNegClear);
  assert.equal(view.queryByTestId("stretch-clear-error"), null);
  assert.equal(view.queryByTestId("stretch-clear-nonzero-hint"), null);
});
