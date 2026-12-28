import test from "node:test";
import assert from "node:assert/strict";
import React, { useState } from "react";
import { cleanup, fireEvent, render } from "@testing-library/react";
import "../../test-utils/setup-dom.ts";
import { I18nProvider } from "@/i18n";
import { InsarTimeSeriesDrawer, computeReReferencedSeries, type InsarTimeSeriesReferencePixel } from "./InsarTimeSeriesDrawer";
import type { MintpyPixelData } from "./InsarMintpyResultPanel";

const PIXEL_A: MintpyPixelData = {
  status: "ok", row: 10, col: 20, lat: 39.9042, lon: 116.4074,
  velocity_mm_yr: -20.0, temporal_coherence: 0.912,
  dates: ["20240101", "20240701", "20250101"], corrected_mm: [0, -10, -20],
};
const PIXEL_B: MintpyPixelData = {
  status: "ok", row: 14, col: 28, lat: 39.915, lon: 116.425,
  velocity_mm_yr: -5.0, temporal_coherence: 0.875,
  dates: ["20240101", "20240701", "20250101"], corrected_mm: [0, -2.5, -5],
};

function Harness() {
  const [pixel, setPixel] = useState<MintpyPixelData>(PIXEL_A);
  const [refPixel, setRefPixel] = useState<InsarTimeSeriesReferencePixel | null>(null);
  return (
    <I18nProvider initialLocale="en">
      <button type="button" data-testid="switch-to-b" onClick={() => setPixel(PIXEL_B)}>Switch B</button>
      <InsarTimeSeriesDrawer
        pixelData={pixel}
        referencePixel={refPixel}
        onSetReferencePixel={setRefPixel}
        onResetReferencePixel={() => setRefPixel(null)}
      />
    </I18nProvider>
  );
}

test.afterEach(() => { cleanup(); });

test("computeReReferencedSeries subtracts reference pixel epoch displacements cleanly", () => {
  const res = computeReReferencedSeries(PIXEL_B.dates!, PIXEL_B.corrected_mm!, {
    row: PIXEL_A.row, col: PIXEL_A.col, lat: PIXEL_A.lat, lon: PIXEL_A.lon,
    dates: PIXEL_A.dates!, correctedMm: PIXEL_A.corrected_mm!,
  });
  assert.equal(res.reReferenced, true);
  assert.deepEqual(res.valuesMm, [0, 7.5, 15]);
  assert.ok(res.velocityMmYr != null && res.velocityMmYr > 14 && res.velocityMmYr < 16);
});

test("InsarTimeSeriesDrawer renders SVG chart, hover tooltip, reference-point delta subtraction, and reset", () => {
  const view = render(<Harness />);
  assert.ok(view.getByTestId("insar-ts-drawer-svg"));
  assert.ok(view.getByTestId("insar-ts-drawer-line"));
  assert.ok(view.getByTestId("insar-ts-drawer-trend"));
  assert.match(view.getByTestId("insar-ts-drawer-coord").textContent ?? "", /39\.9042, 116\.4074/);
  assert.match(view.getByTestId("insar-ts-drawer-velocity").textContent ?? "", /-20\.00 mm\/yr/);
  assert.match(view.getByTestId("insar-ts-drawer-coh").textContent ?? "", /0\.912/);

  fireEvent.mouseEnter(view.getByTestId("insar-ts-point-2"));
  assert.match(view.getByTestId("insar-ts-drawer-tooltip").textContent ?? "", /-20\.00 mm/);

  fireEvent.click(view.getByTestId("insar-ts-set-ref-btn"));
  assert.match(view.getByTestId("insar-ts-active-ref-pill").textContent ?? "", /39\.9042, 116\.4074/);
  assert.match(view.getByTestId("insar-ts-drawer-velocity").textContent ?? "", /0\.00 mm\/yr/);

  fireEvent.click(view.getByTestId("switch-to-b"));
  fireEvent.mouseEnter(view.getByTestId("insar-ts-point-2"));
  assert.match(view.getByTestId("insar-ts-drawer-tooltip").textContent ?? "", /\+15\.00 mm/);

  fireEvent.click(view.getByTestId("insar-ts-reset-ref-btn"));
  assert.equal(view.queryByTestId("insar-ts-active-ref-pill"), null);
  assert.match(view.getByTestId("insar-ts-drawer-velocity").textContent ?? "", /-5\.00 mm\/yr/);
});

test("computeReReferencedSeries normalizes hyphenated vs compact dates and drawer stays visible on empty overlap", () => {
  const res = computeReReferencedSeries(
    ["2024-01-01", "2024-07-01"],
    [0, -4],
    { dates: ["20240101", "20240701"], correctedMm: [0, -1] },
  );
  assert.deepEqual(res.valuesMm, [0, -3]);

  let resetCalled = false;
  const view = render(
    <I18nProvider initialLocale="en">
      <InsarTimeSeriesDrawer
        pixelData={{
          status: "ok", row: 1, col: 2, lat: 35.1, lon: 139.2,
          dates: ["20240101", "20240201"], corrected_mm: [0, -2],
        }}
        referencePixel={{
          lat: 35.0, lon: 139.0,
          dates: ["20250101", "20250201"], correctedMm: [0, -1],
        }}
        onSetReferencePixel={() => {}}
        onResetReferencePixel={() => { resetCalled = true; }}
      />
    </I18nProvider>,
  );
  assert.ok(view.getByTestId("insar-ts-drawer-empty-overlap"));
  fireEvent.click(view.getByTestId("insar-ts-reset-ref-btn"));
  assert.equal(resetCalled, true);
});

test("InsarTimeSeriesDrawer maps SVG X coordinates proportionally to real elapsed time", () => {
  const view = render(
    <I18nProvider initialLocale="en">
      <InsarTimeSeriesDrawer
        pixelData={{
          status: "ok", row: 1, col: 2, lat: 35.1, lon: 139.2,
          dates: ["20240101", "20240113", "20250101"], corrected_mm: [0, -1, -10],
        }}
        referencePixel={null}
        onSetReferencePixel={() => {}}
        onResetReferencePixel={() => {}}
      />
    </I18nProvider>,
  );
  const cx0 = Number(view.getByTestId("insar-ts-point-0").getAttribute("cx"));
  const cx1 = Number(view.getByTestId("insar-ts-point-1").getAttribute("cx"));
  const cx2 = Number(view.getByTestId("insar-ts-point-2").getAttribute("cx"));
  const frac = (cx1 - cx0) / (cx2 - cx0);
  // 12 days out of 366 days is ~0.033 (not 0.5 for uniform index spacing)
  assert.ok(frac > 0.01 && frac < 0.08, `Expected proportional elapsed-time fraction ~0.033, got ${frac}`);
});
