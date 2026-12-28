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

  fireEvent.change(view.getByTestId("stretch-test-vabs-input"), { target: { value: "35" } });
  assert.deepEqual(emitted[2], { mode: "symmetric", vabs: 35, vmin: -35, vmax: 35 });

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
