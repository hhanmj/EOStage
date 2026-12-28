import test from "node:test";
import assert from "node:assert/strict";
import React, { useState } from "react";
import { act, cleanup, fireEvent, render } from "@testing-library/react";
import "../../test-utils/setup-dom.ts";
import { I18nProvider, LOCALE_STORAGE_KEY } from "@/i18n";
import {
  InsarTimeSeriesDrawer,
  computeReReferencedSeries,
  type InsarTimeSeriesReferencePixel,
} from "./InsarTimeSeriesDrawer";
import {
  InsarMintpyResultPanel,
  type MintpyOverviewData,
  type MintpyPixelData,
} from "./InsarMintpyResultPanel";

const PIXEL_A: MintpyPixelData = {
  status: "ok", row: 10, col: 20, lat: 39.9042, lon: 116.4074,
  velocity_mm_yr: -20.0, temporal_coherence: 0.912, fit_rms_mm: 1.45,
  dates: ["20240101", "20240701", "20250101"], corrected_mm: [0, -10, -20],
};
const PIXEL_B: MintpyPixelData = {
  status: "ok", row: 14, col: 28, lat: 39.915, lon: 116.425,
  velocity_mm_yr: -5.0, temporal_coherence: 0.875, fit_rms_mm: 0.82,
  dates: ["20240101", "20240701", "20250101"], corrected_mm: [0, -2.5, -5],
};

const SAMPLE_OVERVIEW: MintpyOverviewData = {
  status: "ok",
  shape: [64, 64],
  dates: ["20240101", "20240701", "20250101"],
  reference_date: "20240101",
  stats: {
    min_mm_yr: -30,
    max_mm_yr: 10,
    mean_mm_yr: -4,
    p98_abs_mm_yr: 25,
    valid_sampled_pixels: 4096,
  },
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

test.afterEach(() => {
  cleanup();
  window.localStorage.removeItem(LOCALE_STORAGE_KEY);
});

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
  assert.match(view.getByTestId("insar-ts-drawer-rms").textContent ?? "", /1\.45 mm/);

  fireEvent.mouseEnter(view.getByTestId("insar-ts-point-2"));
  assert.match(view.getByTestId("insar-ts-drawer-tooltip").textContent ?? "", /-20\.00 mm/);

  fireEvent.click(view.getByTestId("insar-ts-set-ref-btn"));
  assert.match(view.getByTestId("insar-ts-active-ref-pill").textContent ?? "", /39\.9042, 116\.4074/);
  assert.match(view.getByTestId("insar-ts-drawer-velocity").textContent ?? "", /0\.00 mm\/yr/);
  assert.match(view.getByTestId("insar-ts-drawer-rms").textContent ?? "", /0\.00 mm/);

  fireEvent.click(view.getByTestId("switch-to-b"));
  fireEvent.mouseEnter(view.getByTestId("insar-ts-point-2"));
  assert.match(view.getByTestId("insar-ts-drawer-tooltip").textContent ?? "", /\+15\.00 mm/);

  fireEvent.click(view.getByTestId("insar-ts-reset-ref-btn"));
  assert.equal(view.queryByTestId("insar-ts-active-ref-pill"), null);
  assert.match(view.getByTestId("insar-ts-drawer-velocity").textContent ?? "", /-5\.00 mm\/yr/);
  assert.match(view.getByTestId("insar-ts-drawer-rms").textContent ?? "", /0\.82 mm/);
});

test("InsarTimeSeriesDrawer renders Y-axis mm unit and high-contrast legend in zh-CN, en, and ja", () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  const zhView = render(
    <I18nProvider>
      <InsarTimeSeriesDrawer
        pixelData={PIXEL_A}
        referencePixel={null}
        onSetReferencePixel={() => {}}
        onResetReferencePixel={() => {}}
      />
    </I18nProvider>,
  );
  assert.match(zhView.getByTestId("insar-ts-drawer-yaxis-unit").textContent ?? "", /位移 \(mm\)/);
  const zhLegend = zhView.getByTestId("insar-ts-drawer-legend").textContent ?? "";
  assert.match(zhLegend, /实测位移/);
  assert.match(zhLegend, /线性拟合/);
  cleanup();

  window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
  const enView = render(
    <I18nProvider>
      <InsarTimeSeriesDrawer
        pixelData={PIXEL_A}
        referencePixel={null}
        onSetReferencePixel={() => {}}
        onResetReferencePixel={() => {}}
      />
    </I18nProvider>,
  );
  assert.match(enView.getByTestId("insar-ts-drawer-yaxis-unit").textContent ?? "", /Displacement \(mm\)/);
  const enLegend = enView.getByTestId("insar-ts-drawer-legend").textContent ?? "";
  assert.match(enLegend, /Observed/);
  assert.match(enLegend, /Linear Fit/);
  cleanup();

  window.localStorage.setItem(LOCALE_STORAGE_KEY, "ja");
  const jaView = render(
    <I18nProvider>
      <InsarTimeSeriesDrawer
        pixelData={PIXEL_A}
        referencePixel={null}
        onSetReferencePixel={() => {}}
        onResetReferencePixel={() => {}}
      />
    </I18nProvider>,
  );
  assert.match(jaView.getByTestId("insar-ts-drawer-yaxis-unit").textContent ?? "", /変位 \(mm\)/);
  const jaLegend = jaView.getByTestId("insar-ts-drawer-legend").textContent ?? "";
  assert.match(jaLegend, /観測変位/);
  assert.match(jaLegend, /線形フィット/);
});

test("InsarTimeSeriesDrawer uses wide-screen two-column layout and ResizeObserver-driven responsive SVG viewBox", () => {
  let resizeCb: ((entries: Array<{ contentRect: { width: number } }>) => void) | null = null;
  const origResizeObserver = globalThis.ResizeObserver;

  class MockResizeObserver {
    constructor(cb: (entries: Array<{ contentRect: { width: number } }>) => void) {
      resizeCb = cb;
    }
    observe() {}
    unobserve() {}
    disconnect() {}
  }

  globalThis.ResizeObserver = MockResizeObserver as unknown as typeof ResizeObserver;
  try {
    const view = render(
      <I18nProvider initialLocale="en">
        <InsarTimeSeriesDrawer
          pixelData={PIXEL_A}
          referencePixel={null}
          onSetReferencePixel={() => {}}
          onResetReferencePixel={() => {}}
        />
      </I18nProvider>,
    );

    const layout = view.getByTestId("insar-ts-drawer-layout");
    assert.match(layout.className, /lg:grid-cols-\[260px_minmax\(0,1fr\)\]/);

    const svg = view.getByTestId("insar-ts-drawer-svg");
    assert.equal(svg.getAttribute("viewBox"), "0 0 760 184");
    assert.match(svg.getAttribute("class") ?? "", /block w-full h-\[184px\]/);

    assert.ok(resizeCb, "ResizeObserver callback should be registered");
    act(() => {
      resizeCb!([{ contentRect: { width: 1280 } }]);
    });
    assert.equal(svg.getAttribute("viewBox"), "0 0 1280 184");

    act(() => {
      resizeCb!([{ contentRect: { width: 2200 } }]);
    });
    assert.equal(svg.getAttribute("viewBox"), "0 0 1400 184");

    act(() => {
      resizeCb!([{ contentRect: { width: 320 } }]);
    });
    assert.equal(svg.getAttribute("viewBox"), "0 0 480 184");
  } finally {
    globalThis.ResizeObserver = origResizeObserver;
  }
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

test("InsarMintpyResultPanel hides inline pixel time-series card when hideInlinePixelTimeSeries is true", () => {
  const baseProps = {
    workspaceDir: "/tmp/ws",
    overview: SAMPLE_OVERVIEW,
    pixelData: PIXEL_A,
    correctionsReport: null,
    weatherReport: null,
    queryingPixel: false,
    applyingCorrections: false,
    checkingWeather: false,
    exportingFormat: null,
    deramp: "linear" as const,
    troposphere: "no",
    topographicResidual: true,
    tempCohThreshold: "0.60",
    referenceLalo: "auto",
    referenceDate: "auto",
    fitModel: "linear" as const,
    onChangeDeramp: () => {},
    onChangeTroposphere: () => {},
    onChangeTopographicResidual: () => {},
    onChangeTempCohThreshold: () => {},
    onChangeReferenceLalo: () => {},
    onChangeReferenceDate: () => {},
    onChangeFitModel: () => {},
    onPickPixel: () => {},
    onApplyCorrections: () => {},
    onCheckWeather: () => {},
    onExportFormat: () => {},
    mapActive: false,
  };

  const hiddenView = render(
    <I18nProvider initialLocale="en">
      <InsarMintpyResultPanel {...baseProps} hideInlinePixelTimeSeries={true} />
    </I18nProvider>,
  );
  assert.equal(hiddenView.queryByTestId("insar-pixel-timeseries-card"), null);
  cleanup();

  const defaultView = render(
    <I18nProvider initialLocale="en">
      <InsarMintpyResultPanel {...baseProps} />
    </I18nProvider>,
  );
  assert.ok(defaultView.getByTestId("insar-pixel-timeseries-card"));
});
