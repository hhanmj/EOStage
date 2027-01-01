import "../../test-utils/setup-dom.ts";
import test from "node:test";
import assert from "node:assert/strict";
import React, { useState } from "react";
import { act, waitFor } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { I18nProvider, LOCALE_STORAGE_KEY } from "@/i18n";
import {
  setInsarMintpyTestAdapterForTests,
  type InsarExportRequest,
} from "@/shell/api/insarMintpy";
import { setInsarTsTestAdapterForTests } from "@/lib/insarTsBridge";
import { setIfgManifestTestAdapterForTests, type IfgStackSummary } from "@/shell/api/ifgManifest";
import { InsarInversionTab } from "./InsarInversionTab";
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
  setInsarTsTestAdapterForTests(null);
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
  assert.ok(view.getByTestId("insar-pixel-timeseries-svg"));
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

    const svg = view.getByTestId("insar-pixel-timeseries-svg");
    assert.equal(svg.getAttribute("viewBox"), "0 0 760 220");
    assert.match(svg.getAttribute("class") ?? "", /block w-full h-\[220px\]/);

    assert.ok(resizeCb, "ResizeObserver callback should be registered");
    act(() => {
      resizeCb!([{ contentRect: { width: 1280 } }]);
    });
    assert.equal(svg.getAttribute("viewBox"), "0 0 1280 220");

    act(() => {
      resizeCb!([{ contentRect: { width: 2200 } }]);
    });
    assert.equal(svg.getAttribute("viewBox"), "0 0 1400 220");

    act(() => {
      resizeCb!([{ contentRect: { width: 320 } }]);
    });
    assert.equal(svg.getAttribute("viewBox"), "0 0 480 220");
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

test("InsarTimeSeriesDrawer surfaces fit selector, pin comparison, copy button, and collapsible epoch table", () => {
  function ControlsHarness() {
    const [fit, setFit] = useState<"linear" | "linear_seasonal" | "linear_step">("linear");
    return (
      <I18nProvider initialLocale="en">
        <InsarTimeSeriesDrawer
          pixelData={PIXEL_A}
          referencePixel={null}
          onSetReferencePixel={() => {}}
          onResetReferencePixel={() => {}}
          fitModel={fit}
          onChangeFitModel={setFit}
        />
      </I18nProvider>
    );
  }
  const view = render(<ControlsHarness />);
  assert.equal(view.getByTestId("insar-fit-linear-btn").getAttribute("data-active"), "true");
  fireEvent.click(view.getByTestId("insar-fit-seasonal-btn"));
  assert.equal(view.getByTestId("insar-fit-seasonal-btn").getAttribute("data-active"), "true");

  fireEvent.click(view.getByTestId("insar-pin-pixel-btn"));
  assert.ok(view.getByTestId("insar-pinned-chip-1"));
  assert.ok(view.getByTestId("insar-copy-ts-btn"));

  assert.equal(view.queryByTestId("insar-pixel-data-table"), null);
  fireEvent.click(view.getByTestId("insar-toggle-ts-table-btn"));
  assert.ok(view.getByTestId("insar-pixel-data-table"));
});

test("InsarInversionTab forwards active drawer custom reference pixel to CSV export", async () => {
  let capturedExportReq: InsarExportRequest | null = null;
  let queryCount = 0;

  setIfgManifestTestAdapterForTests({
    listManifests: async () => ({
      stacks: [
        {
          stack_id: "local:ref-csv-stack",
          name: "ref-csv-stack",
          source_kind: "local",
          source_deployment: null,
          root_dir: "/tmp/ref-csv-stack",
          workspace_dir: "/tmp/ref-csv-ws",
          product_count: 3,
          ready_product_count: 3,
          missing_path_count: 0,
          incomplete_layer_count: 0,
          corrupt_count: 0,
          total_bytes: 1024,
          has_conncomp_all: true,
          has_lv_phi_any: true,
          epoch_dates: ["20240101", "20240701", "20250101"],
          duplicate_pair_warnings: [],
          job_types: ["INSAR_ISCE_BURST"],
          geometry_status: "ready",
          geometry_detail: null,
          mintpy_ready: true,
          mintpy_blocker: null,
          warnings: [],
          products: [],
        },
      ],
      manifest_path: "/tmp/ifg_product_manifest.v1.json",
      reconciled_hyp3_count: 0,
    }),
    prepareWorkspace: async (req) => ({
      stack_id: req.stack_id,
      effective_input_dir: "/tmp/ref-csv-stack",
      workspace_dir: "/tmp/ref-csv-ws",
      unpacked_pair_count: 3,
      total_pair_count: 3,
      valid_bperp_count: 3,
      cfg_path: "/tmp/ref-csv-ws/smallbaselineApp.cfg",
      prep_script_path: "/tmp/ref-csv-ws/prepare_hyp3_for_mintpy.py",
      bperp_file_path: "/tmp/ref-csv-ws/bperp_file.txt",
      plot_script_path: "/tmp/ref-csv-ws/plot_baseline_network.py",
      run_script_sh_path: "/tmp/ref-csv-ws/run_mintpy.sh",
      run_script_ps1_path: "/tmp/ref-csv-ws/run_mintpy.ps1",
      generated_files: ["smallbaselineApp.cfg"],
    }),
  });

  setInsarMintpyTestAdapterForTests({
    getRunStatus: async (ws) => ({
      run_id: "run-ref-csv",
      workspace_dir: ws,
      mintpy_dir: `${ws}/mintpy`,
      state: "completed",
      stages: [{ step: "load_data", status: "completed", fingerprint: "f1", duration_ms: 10, skipped_cached: false, finished_at: "2026-12-27T00:00:00Z" }],
      cfg_path: `${ws}/mintpy/smallbaselineApp.cfg`,
      updated_at: "2026-12-27T00:00:00Z",
      logs_tail: [],
    }),
    runPipeline: async (req) => ({
      run_id: "run-ref-csv",
      workspace_dir: req.workspace_dir,
      mintpy_dir: `${req.workspace_dir}/mintpy`,
      state: "completed",
      stages: [{ step: "load_data", status: "completed", fingerprint: "f1", duration_ms: 10, skipped_cached: false, finished_at: "2026-12-27T00:00:00Z" }],
      cfg_path: `${req.workspace_dir}/mintpy/smallbaselineApp.cfg`,
      updated_at: "2026-12-27T00:00:00Z",
      logs_tail: [],
    }),
    applyCorrections: async () => ({ ok: true, deramp: "linear", troposphere: "no", warnings: [] }),
    queryResult: async () => ({
      ok: true,
      preview_png_data_url: "data:image/png;base64,iVBORw0KGgo=",
      shape: [64, 64],
      crs_epsg: 32650,
      bounds_latlon: [39.8, 116.3, 40.0, 116.5],
      dates: ["20240101", "20240701", "20250101"],
      stats: { min_mm_yr: -30, max_mm_yr: 10, mean_mm_yr: -4, p98_abs_mm_yr: 25 },
    }),
    queryPixel: async (req) => {
      queryCount += 1;
      if (req.lat != null && Math.abs(req.lat - PIXEL_B.lat!) < 0.005) {
        return { ok: true, ...PIXEL_B };
      }
      return { ok: true, ...PIXEL_A };
    },
    exportResult: async (req) => {
      capturedExportReq = req;
      return { ok: true, format: req.format, output_path: req.output_path, size_bytes: 256 };
    },
  });

  function StatefulExportTab() {
    const [step, setStep] = useState<"03" | "04" | "05">("04");
    const [batch, setBatch] = useState<string | null>("ref-csv-stack");
    return (
      <I18nProvider initialLocale="en">
        <InsarInversionTab
          active
          pageActive
          controlledByParent
          activeSubStep={step}
          onSelectSubStep={setStep}
          deployment="basic"
          jobs={[]}
          selectedBatchName={batch}
          onSelectBatchName={setBatch}
          onOpenRuntimeSettings={() => {}}
          inspectExternalGisOverride={async () => ({
            installed: true,
            conda_environments: [
              { id: "mintpy", name: "mintpy", env_prefix: "/opt/conda/envs/mintpy", geo_packages: ["mintpy"] },
            ],
          })}
        />
      </I18nProvider>
    );
  }

  try {
    const view = render(<StatefulExportTab />);

    await waitFor(() => {
      const runBtn = view.getByTestId("insar-run-mintpy-pipeline-btn") as HTMLButtonElement;
      assert.equal(runBtn.disabled, false);
    });
    fireEvent.click(view.getByTestId("insar-run-mintpy-pipeline-btn"));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-step04-next-btn"));
    });
    fireEvent.click(view.getByTestId("insar-step04-next-btn"));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-ts-set-ref-btn"));
    });

    // Set PIXEL_A (row 10, col 20) as custom reference pixel
    fireEvent.click(view.getByTestId("insar-ts-set-ref-btn"));
    assert.ok(view.getByTestId("insar-ts-active-ref-pill"));

    // Probe PIXEL_B (row 14, col 28) via coordinate jump
    fireEvent.change(view.getByTestId("insar-coord-jump-input"), {
      target: { value: "39.9150, 116.4250" },
    });
    fireEvent.click(view.getByTestId("insar-coord-jump-btn"));
    await waitFor(() => {
      assert.ok(queryCount >= 2);
      assert.match(view.getByTestId("insar-ts-drawer-coord").textContent ?? "", /39\.9150, 116\.4250/);
    });

    // Export CSV -> must carry custom reference pixel coordinates (ref_row=10, ref_col=20)
    fireEvent.click(view.getByTestId("insar-export-csv-btn"));
    await waitFor(() => {
      assert.ok(capturedExportReq !== null);
    });
    assert.equal(capturedExportReq!.format, "csv");
    assert.equal(capturedExportReq!.row, 14);
    assert.equal(capturedExportReq!.col, 28);
    assert.equal(capturedExportReq!.ref_row, 10);
    assert.equal(capturedExportReq!.ref_col, 20);
  } finally {
    setInsarMintpyTestAdapterForTests(null);
    setIfgManifestTestAdapterForTests(null);
  }
});

test("InsarTimeSeriesDrawer preserves finite 0.0 values, supports linear_step, and avoids double re-referencing", () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
  function StepHarness() {
    const [fit, setFit] = useState<"linear" | "linear_seasonal" | "linear_step">("linear");
    const [stepDate, setStepDate] = useState("");
    return (
      <I18nProvider initialLocale="en">
        <InsarTimeSeriesDrawer
          pixelData={{
            status: "ok",
            row: 0,
            col: 0,
            lat: 0,
            lon: 0,
            los_sign: "positive_toward_satellite",
            wavelength_m: 0.05546576,
            orbit_direction: "ascending",
            compare_reference_applied: true,
            velocity_mm_yr: 0,
            fitted_velocity_mm_yr: 0,
            seasonal_amplitude_mm: 0,
            step_offset_mm: 0,
            temporal_coherence: 0,
            dem_height_m: 0,
            fit_rms_mm: 0,
            dates: ["20240101", "20240701", "20250101"],
            corrected_mm: [0, 0, 0],
            fitted_mm: [0, 0, 0],
          }}
          referencePixel={{
            row: 5,
            col: 5,
            lat: 1,
            lon: 1,
            dates: ["20240101", "20240701", "20250101"],
            correctedMm: [10, 20, 30],
          }}
          onSetReferencePixel={() => {}}
          onResetReferencePixel={() => {}}
          fitModel={fit}
          onChangeFitModel={setFit}
          stepDate={stepDate}
          onChangeStepDate={setStepDate}
        />
      </I18nProvider>
    );
  }

  const view = render(<StepHarness />);
  assert.match(view.getByTestId("insar-ts-drawer-velocity").textContent ?? "", /0\.00 mm\/yr/);
  assert.match(view.getByTestId("insar-ts-drawer-coh").textContent ?? "", /0\.000/);
  assert.match(view.getByTestId("insar-ts-drawer-rms").textContent ?? "", /0\.00 mm/);
  assert.match(view.getByTestId("insar-ts-drawer-seasonal-amp").textContent ?? "", /0\.00 mm/);
  assert.match(view.getByTestId("insar-ts-drawer-step-offset").textContent ?? "", /0\.00 mm/);
  assert.match(view.getByTestId("insar-ts-drawer-dem").textContent ?? "", /0\.0 m/);
  assert.match(view.getByTestId("insar-ts-los-sign").textContent ?? "", /toward satellite/i);
  assert.match(view.getByTestId("insar-ts-drawer-wavelength").textContent ?? "", /5\.55 cm/);
  assert.match(view.getByTestId("insar-ts-drawer-orbit").textContent ?? "", /ascending/i);

  // Because compare_reference_applied=true, hovering epoch 2 must stay 0.00 mm (not -30.00 mm).
  fireEvent.mouseEnter(view.getByTestId("insar-ts-point-2"));
  assert.match(view.getByTestId("insar-ts-drawer-tooltip").textContent ?? "", /\+0\.00 mm/);

  fireEvent.click(view.getByTestId("insar-fit-step-btn"));
  assert.ok(view.getByTestId("insar-fit-step-date-input"));
  fireEvent.change(view.getByTestId("insar-fit-step-date-input"), { target: { value: "20241399" } });
  assert.ok(view.getByTestId("insar-fit-step-date-error"));
  fireEvent.change(view.getByTestId("insar-fit-step-date-input"), { target: { value: "20240615" } });
  assert.ok(view.queryByTestId("insar-fit-step-date-error") === null);
});

test("InsarTimeSeriesDrawer renders explicit masked_nodata and out_of_bounds states with invariant badges", () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
  const maskedView = render(
    <I18nProvider initialLocale="en">
      <InsarTimeSeriesDrawer
        pixelData={{
          status: "masked_nodata",
          row: 12,
          col: 34,
          invariant_flags: [
            {
              code: "INV-REF-004",
              severity: "warn",
              message: "Low temporal coherence at pixel.",
              measured_value: 0.35,
              threshold: 0.7,
              remediation: "Pick a coherent scatterer.",
            },
            {
              code: "INV-SIGN-001",
              severity: "info",
              message: "LOS sign assumed positive toward satellite.",
            },
          ],
        }}
        referencePixel={null}
        onSetReferencePixel={() => {}}
        onResetReferencePixel={() => {}}
        workspaceDir="/tmp/ws"
      />
    </I18nProvider>,
  );
  assert.ok(maskedView.getByTestId("insar-ts-status-masked"));
  assert.equal(maskedView.getByTestId("insar-invariant-badge-INV-REF-004").getAttribute("data-severity"), "warn");
  assert.equal(maskedView.getByTestId("insar-invariant-badge-INV-SIGN-001").getAttribute("data-severity"), "info");
  fireEvent.click(maskedView.getByTestId("insar-invariant-badge-INV-REF-004"));
  assert.ok(maskedView.getByTestId("insar-invariant-detail-INV-REF-004"));
  assert.match(maskedView.getByTestId("insar-invariant-detail-INV-REF-004").textContent ?? "", /Pick a coherent scatterer/);
  cleanup();

  const oobView = render(
    <I18nProvider initialLocale="en">
      <InsarTimeSeriesDrawer
        pixelData={{
          status: "out_of_bounds",
          lat: 45.0,
          lon: 120.0,
          invariant_flags: [
            {
              code: "INV-BOUNDS-007",
              severity: "fail",
              message: "Coordinate lies outside raster bounds.",
              measured_value: [45, 120],
              threshold: [39, 116, 40, 117],
              remediation: "Select a point within raster extent.",
            },
          ],
        }}
        referencePixel={null}
        onSetReferencePixel={() => {}}
        onResetReferencePixel={() => {}}
      />
    </I18nProvider>,
  );
  assert.ok(oobView.getByTestId("insar-ts-status-oob"));
  assert.equal(oobView.getByTestId("insar-invariant-badge-INV-BOUNDS-007").getAttribute("data-severity"), "fail");
});

test("InsarTimeSeriesDrawer Profile Transect tab queries backend, breaks NaN SVG gaps, warns on aliasing, exports CSV, and runs physical audit", async () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
  let capturedCsv = "";
  let capturedFilename = "";
  let auditCalls = 0;
  let summaryCalls = 0;

  setInsarTsTestAdapterForTests({
    queryProfile: async () => ({
      status: "ok",
      unit: "mm",
      los_sign: "positive_toward_satellite",
      epoch_date: "20250101",
      swath_width_m: 100,
      total_distance_km: 4.25,
      wavelength_m: 0.05546576,
      orbit_direction: "descending",
      nyquist_gradient_mm_per_px: 13.866,
      max_adjacent_gradient_mm_per_px: 16.5,
      aliasing_warning_count: 1,
      samples: [
        {
          index: 0,
          distance_km: 0,
          lat: 39.9,
          lon: 116.4,
          row: 10,
          col: 10,
          valid: true,
          velocity_mm_yr: 0,
          velocity_std_mm_yr: 0.5,
          cumulative_disp_mm: 0,
          temporal_coherence: 0.92,
          dem_height_m: 45,
          adjacent_gradient_mm_per_px: 0,
          aliasing_risk: "none",
        },
        {
          index: 1,
          distance_km: 1.4,
          lat: 39.91,
          lon: 116.41,
          row: 11,
          col: 11,
          valid: false,
          velocity_mm_yr: null,
          velocity_std_mm_yr: null,
          cumulative_disp_mm: null,
          temporal_coherence: null,
          dem_height_m: null,
          adjacent_gradient_mm_per_px: null,
          aliasing_risk: "none",
        },
        {
          index: 2,
          distance_km: 2.8,
          lat: 39.92,
          lon: 116.42,
          row: 12,
          col: 12,
          valid: true,
          velocity_mm_yr: -12,
          velocity_std_mm_yr: 1.0,
          cumulative_disp_mm: -12,
          temporal_coherence: 0.85,
          dem_height_m: 80,
          adjacent_gradient_mm_per_px: 11.5,
          aliasing_risk: "warn",
        },
        {
          index: 3,
          distance_km: 4.25,
          lat: 39.93,
          lon: 116.43,
          row: 13,
          col: 13,
          valid: true,
          velocity_mm_yr: -30,
          velocity_std_mm_yr: 1.5,
          cumulative_disp_mm: -28.5,
          temporal_coherence: 0.81,
          dem_height_m: 110,
          adjacent_gradient_mm_per_px: 16.5,
          aliasing_risk: "exceeded",
        },
      ],
      invariant_flags: [
        {
          code: "INV-ALIAS-002",
          severity: "fail",
          message: "Adjacent gradient exceeds lambda/4 Nyquist limit.",
          measured_value: 16.5,
          threshold: 13.866,
          remediation: "Use POT or L-band SAR.",
        },
      ],
    }),
    auditInvariants: async () => {
      auditCalls += 1;
      return {
        overall_status: "warn",
        pass_count: 5,
        info_count: 1,
        warn_count: 1,
        fail_count: 0,
        checks: [
          {
            code: "INV-SIGN-001",
            name: "LOS Sign",
            status: "pass",
            message: "positive_toward_satellite confirmed.",
          },
          {
            code: "INV-REF-004",
            name: "Reference Pixel",
            status: "warn",
            message: "Temporal coherence near threshold.",
            measured_value: 0.71,
            threshold: 0.7,
          },
        ],
        invariant_flags: [],
      };
    },
    workspaceSummary: async () => {
      summaryCalls += 1;
      return {
        files_present: {
          velocity_h5: true,
          timeseries_h5: true,
          timeseries_base_h5: false,
          temporal_coherence_h5: true,
          mask_h5: true,
          geometry_h5: true,
        },
        grid: { n_rows: 128, n_cols: 256, crs_epsg: 32650 },
        sensor: { los_sign: "positive_toward_satellite" },
        temporal: { epoch_count: 24, span_years: 1.5 },
        reference_pixel: { row: 10, col: 20, valid: true },
        velocity_stats_mm_yr: {
          valid_pixels: 24576,
          total_pixels: 32768,
          valid_ratio: 0.75,
          p2: -22.5,
          p98: 8.1,
        },
        temporal_coherence_stats: { p50: 0.884 },
        invariant_flags: [],
      };
    },
  });

  const view = render(
    <I18nProvider initialLocale="en">
      <InsarTimeSeriesDrawer
        pixelData={null}
        referencePixel={null}
        onSetReferencePixel={() => {}}
        onResetReferencePixel={() => {}}
        workspaceDir="/tmp/ws"
        mintpyRelDir="mintpy"
        onExportProfileCsvOverride={(csv, filename) => {
          capturedCsv = csv;
          capturedFilename = filename;
        }}
      />
    </I18nProvider>,
  );

  // Switch to Profile Transect tab
  fireEvent.click(view.getByTestId("insar-ts-tab-profile"));
  fireEvent.change(view.getByTestId("insar-profile-start-lat"), { target: { value: "39.90" } });
  fireEvent.change(view.getByTestId("insar-profile-start-lon"), { target: { value: "116.40" } });
  fireEvent.change(view.getByTestId("insar-profile-end-lat"), { target: { value: "39.93" } });
  fireEvent.change(view.getByTestId("insar-profile-end-lon"), { target: { value: "116.43" } });
  fireEvent.change(view.getByTestId("insar-profile-swath-input"), { target: { value: "100" } });
  fireEvent.click(view.getByTestId("insar-profile-run-btn"));

  await waitFor(() => {
    assert.ok(view.getByTestId("insar-profile-svg"));
  });

  // Summary metrics + aliasing banner + INV-ALIAS-002 badge
  assert.match(view.getByTestId("insar-profile-total-distance").textContent ?? "", /4\.25 km/);
  assert.match(view.getByTestId("insar-profile-nyquist").textContent ?? "", /13\.87 mm\/px/);
  assert.match(view.getByTestId("insar-profile-max-grad").textContent ?? "", /16\.50 mm\/px/);
  assert.equal(view.getByTestId("insar-profile-aliasing-count").textContent?.trim(), "1");
  assert.ok(view.getByTestId("insar-profile-aliasing-banner"));
  assert.equal(view.getByTestId("insar-invariant-badge-INV-ALIAS-002").getAttribute("data-severity"), "fail");

  // SVG path must contain 2 disconnected M subpaths across invalid sample 1!
  const dAttr = view.getByTestId("insar-profile-primary-path").getAttribute("d") ?? "";
  assert.equal((dAttr.match(/M/g) ?? []).length, 2, `Expected gap break in path, got: ${dAttr}`);
  assert.equal(view.getByTestId("insar-profile-point-3").getAttribute("data-aliasing-risk"), "exceeded");

  // Export CSV preserves 0.000 and leaves masked sample empty (line 0 = metadata header, line 1 = column header)
  fireEvent.click(view.getByTestId("insar-profile-export-csv-btn"));
  assert.equal(capturedFilename, "eostage_profile_20250101.csv");
  const csvLines = capturedCsv.split("\n");
  assert.match(csvLines[0], /# EOStage Profile Transect/);
  assert.match(csvLines[2], /,true,0\.0000,0\.5000,0\.000,/);
  assert.match(csvLines[3], /,false,,,,,,,none$/);

  // Run Physical Audit & verify workspace summary + checklist
  fireEvent.click(view.getByTestId("insar-ts-run-audit-btn"));
  await waitFor(() => {
    assert.ok(view.getByTestId("insar-workspace-summary-card"));
    assert.ok(view.getByTestId("insar-audit-checklist"));
  });
  assert.equal(auditCalls, 1);
  assert.equal(summaryCalls, 1);
  assert.match(view.getByTestId("insar-workspace-summary-card").textContent ?? "", /128 × 256/);
  assert.ok(view.getByTestId("insar-audit-check-INV-SIGN-001"));
  assert.ok(view.getByTestId("insar-audit-check-INV-REF-004"));
});

test("InsarInvariantBadges localizes INV-* messages/values and renders mm/px unit on INV-ALIAS-002", () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  const view = render(
    <I18nProvider initialLocale="zh-CN">
      <InsarTimeSeriesDrawer
        pixelData={{
          status: "ok",
          row: 1,
          col: 2,
          lat: 39.9,
          lon: 116.4,
          los_sign: "positive_toward_satellite",
          dates: ["20240101", "20240701", "20250101"],
          corrected_mm: [0, -10, -20],
          fitted_mm: [0, -10, -20],
          fit_rms_mm: 0.1,
          velocity_mm_yr: -20,
          fitted_velocity_mm_yr: -20,
          invariant_flags: [
            {
              code: "INV-SIGN-001",
              severity: "info",
              message:
                "LOS displacement sign convention uses default MintPy positive_toward_satellite (not explicitly declared in HDF5 attributes).",
              measured_value: "assumed_positive_toward_satellite",
              threshold: "positive_toward_satellite",
              remediation:
                "Record explicit LOS sign metadata in HDF5 attributes when exchanging products across processors.",
            },
            {
              code: "INV-ALIAS-002",
              severity: "info",
              message:
                "Unevaluated: no valid adjacent-pixel gradient pairs supplied (heuristic proxy for per-interferogram lambda/4 aliasing).",
              measured_value: null,
              threshold: 13.866,
              remediation: null,
            },
          ],
        }}
        referencePixel={null}
        onSetReferencePixel={() => {}}
        onResetReferencePixel={() => {}}
        workspaceDir="/tmp/ws"
      />
    </I18nProvider>,
  );
  try {
    fireEvent.click(view.getByTestId("insar-invariant-toggle-details-btn"));
    const signDetail = view.getByTestId("insar-invariant-detail-INV-SIGN-001").textContent ?? "";
    assert.ok(signDetail.includes("默认正值朝向卫星"), signDetail);
    assert.ok(!signDetail.includes("assumed_positive_toward_satellite"), signDetail);
    const aliasDetail = view.getByTestId("insar-invariant-detail-INV-ALIAS-002").textContent ?? "";
    assert.ok(aliasDetail.includes("13.866 mm/px"), aliasDetail);
    assert.ok(!aliasDetail.includes("Unevaluated:"), aliasDetail);
  } finally {
    view.unmount();
    cleanup();
  }
});

test("InsarInvariantBadges handles INV-ORBIT-006 clean/legacy strings and all INV-* Fail variants in zh-CN and ja", () => {
  for (const locale of ["zh-CN", "ja"] as const) {
    window.localStorage.setItem(LOCALE_STORAGE_KEY, locale);
    const view = render(
      <I18nProvider initialLocale={locale}>
        <InsarTimeSeriesDrawer
          pixelData={{
            status: "ok",
            row: 1,
            col: 2,
            lat: 39.9,
            lon: 116.4,
            los_sign: "positive_toward_satellite",
            dates: ["20240101", "20240701", "20250101"],
            corrected_mm: [0, -10, -20],
            fitted_mm: [0, -10, -20],
            fit_rms_mm: 0.1,
            velocity_mm_yr: -20,
            fitted_velocity_mm_yr: -20,
            invariant_flags: [
              {
                code: "INV-ORBIT-006",
                severity: "info",
                message: "Single-track workspace audit (orbit=ASCENDING, wavelength=Some(0.05546576) m).",
                measured_value: "unknown",
                threshold: "canonical ASCENDING/DESCENDING and positive finite wavelength",
                remediation: "Populate canonical ORBIT_DIRECTION and positive WAVELENGTH attributes for dual-track comparisons.",
              },
              {
                code: "INV-ORBIT-006",
                severity: "info",
                message: "Single-track workspace audit (orbit=unknown, wavelength=None m).",
                measured_value: "unknown",
                threshold: "canonical ASCENDING/DESCENDING and positive finite wavelength",
              },
              {
                code: "INV-ORBIT-006",
                severity: "info",
                message: "Single-track workspace audit (orbit=DESCENDING, wavelength=0.055466 m).",
                measured_value: "DESCENDING",
                threshold: "canonical ASCENDING/DESCENDING and positive finite wavelength",
              },
              {
                code: "INV-ORBIT-006",
                severity: "fail",
                message: "ORBIT_GEOMETRY_MISMATCH: primary (orbit=ASCENDING, wavelength=0.055466 m) vs comparison (orbit=DESCENDING, wavelength=unknown).",
                measured_value: {
                  primary_orbit: "ASCENDING",
                  comparison_orbit: "DESCENDING",
                  primary_wavelength_m: 0.055466,
                  comparison_wavelength_m: null,
                },
                threshold: "same canonical orbit direction and positive wavelength band for raw LOS comparison",
                remediation: "Never directly difference or average ascending and descending LOS rasters; verify canonical ORBIT_DIRECTION and positive WAVELENGTH on both tracks and run 2D East-West / Vertical decomposition using incidenceAngle and azimuthAngle on a common grid.",
              },
              {
                code: "INV-CRS-003",
                severity: "fail",
                message: "GRID_OR_CRS_MISMATCH: companion layer(s) disagree with primary grid 100x200 (crs=EPSG:32645): mask (99x200, crs=missing)",
                measured_value: ["mask"],
                threshold: "100x200, crs=EPSG:32645",
                remediation: "Re-align or re-geocode companion MintPy HDF5 layers onto a common grid and CRS before mixing values.",
              },
              {
                code: "INV-REF-004",
                severity: "info",
                message: "Mask file is absent; reference and target masking could not be verified.",
                measured_value: false,
                threshold: "maskTempCoh.h5 present",
              },
              {
                code: "INV-REF-004",
                severity: "fail",
                message: "Reference pixel residual |ts[ref_date, 10, 20]| = 2.000e-3 m exceeds 1e-6 m tolerance.",
                measured_value: 0.002,
                threshold: 1e-6,
                remediation: "Re-reference timeseries.h5 to (REF_DATE, REF_Y, REF_X) so displacement is exact 0.0.",
              },
              {
                code: "INV-EPOCH-005",
                severity: "fail",
                message: "Epochs are not strictly monotonic at index 2 ('20240101').",
                measured_value: "20240101",
                threshold: "dates[i] < dates[i+1]",
                remediation: "Sort and deduplicate epochs in timeseries.h5.",
              },
              {
                code: "INV-BOUNDS-007",
                severity: "fail",
                message: "Requested coordinate is out of bounds and was NOT clamped: row=999",
                measured_value: "out_of_bounds",
                threshold: "0 <= row < n_rows, 0 <= col < n_cols",
                remediation: "Query coordinates strictly within the raster grid footprint.",
              },
            ],
          }}
          referencePixel={null}
          onSetReferencePixel={() => {}}
          onResetReferencePixel={() => {}}
          workspaceDir="/tmp/ws"
        />
      </I18nProvider>,
    );
    try {
      const panelText = view.getByTestId("insar-invariant-details-panel").textContent ?? "";
      assert.ok(!panelText.includes("Some("), `${locale}: leaked Some(: ${panelText}`);
      assert.ok(!panelText.includes("None m"), `${locale}: leaked None m: ${panelText}`);
      assert.ok(!panelText.includes("m m"), `${locale}: duplicated unit m m: ${panelText}`);
      assert.ok(!panelText.includes("Single-track workspace audit"), `${locale}: leaked raw English`);
      assert.ok(!panelText.includes("ORBIT_GEOMETRY_MISMATCH"), `${locale}: leaked raw ORBIT_GEOMETRY_MISMATCH`);
      assert.ok(!panelText.includes("GRID_OR_CRS_MISMATCH"), `${locale}: leaked raw GRID_OR_CRS_MISMATCH`);
      assert.ok(!panelText.includes("Mask file is absent"), `${locale}: leaked raw mask absent`);
      assert.ok(!panelText.includes("Epochs are not strictly monotonic"), `${locale}: leaked raw epoch`);
      assert.ok(!panelText.includes("Never directly difference"), `${locale}: leaked raw remediation`);
      assert.ok(!panelText.includes("primary_orbit"), `${locale}: leaked raw orbit JSON: ${panelText}`);
      assert.ok(!panelText.includes(": DESCENDING"), `${locale}: leaked raw DESCENDING measured value: ${panelText}`);
      assert.ok(!panelText.includes(": ASCENDING"), `${locale}: leaked raw ASCENDING measured value: ${panelText}`);
      assert.ok(!panelText.includes(": false"), `${locale}: leaked raw boolean false: ${panelText}`);
      assert.ok(
        panelText.includes(locale === "zh-CN" ? "降轨" : "降交軌道"),
        `${locale}: missing localized descending orbit: ${panelText}`,
      );
      assert.ok(panelText.includes("0.055466 m"), `${locale}: expected clean wavelength`);
    } finally {
      view.unmount();
      cleanup();
    }
  }
});

test("InsarTimeSeriesDrawer enforces unknown los_sign warning, empty fitted_mm honesty, and collapsible fail audit", async () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");

  // Unknown los_sign + explicit empty fitted_mm from backend -> never fabricate trend or default sign.
  const view = render(
    <I18nProvider initialLocale="en">
      <InsarTimeSeriesDrawer
        pixelData={{
          status: "ok",
          row: 1,
          col: 2,
          lat: 39.9,
          lon: 116.4,
          los_sign: "ambiguous_custom",
          dates: ["20240101", "20240701", "20250101"],
          corrected_mm: [0, -10, -20],
          fitted_mm: [],
          fit_rms_mm: null,
          velocity_mm_yr: null,
          fitted_velocity_mm_yr: null,
          invariant_flags: [],
        }}
        referencePixel={null}
        onSetReferencePixel={() => {}}
        onResetReferencePixel={() => {}}
        workspaceDir="/tmp/ws"
      />
    </I18nProvider>,
  );

  assert.equal(view.getByTestId("insar-ts-los-sign").getAttribute("data-los-sign-known"), "false");
  assert.match(view.getByTestId("insar-ts-los-sign").textContent ?? "", /ambiguous_custom/);
  assert.ok(view.queryByTestId("insar-ts-drawer-trend") === null);
  assert.match(view.getByTestId("insar-ts-drawer-rms").textContent ?? "", /^--$/);
  // Before audit runs, status badge must be Unchecked (not All checks clean).
  assert.ok(view.getByTestId("insar-invariant-unchecked"));
  assert.ok(view.queryByTestId("insar-invariant-all-clean") === null);

  // Failed audit shows Unavailable badge and readable ShellError text (no [object Object]).
  setInsarTsTestAdapterForTests({
    auditInvariants: async () => {
      throw { code: "INSAR_TS_ERROR", context: "INV-BOUNDS-007: unauthorized workspace" };
    },
    workspaceSummary: async () => {
      throw { code: "INSAR_TS_ERROR", context: "INV-BOUNDS-007: unauthorized workspace" };
    },
  });
  fireEvent.click(view.getByTestId("insar-ts-run-audit-btn"));
  await waitFor(() => {
    assert.ok(view.getByTestId("insar-invariant-unavailable"));
    assert.match(
      view.getByTestId("insar-ts-audit-error").textContent ?? "",
      /INV-BOUNDS-007: unauthorized workspace/,
    );
  });

  // Audit with fail_count > 0 auto-expands once, and clicking Hide details collapses cleanly.
  setInsarTsTestAdapterForTests({
    auditInvariants: async () => ({
      overall_status: "fail",
      pass_count: 6,
      info_count: 0,
      warn_count: 0,
      fail_count: 1,
      checks: [
        {
          code: "INV-SIGN-001",
          name: "LOS Sign",
          status: "fail",
          message: "Ambiguous sign convention.",
        },
      ],
      invariant_flags: [],
    }),
    workspaceSummary: async () => ({
      files_present: {
        velocity_h5: true,
        timeseries_h5: true,
        timeseries_base_h5: false,
        temporal_coherence_h5: true,
        mask_h5: true,
        geometry_h5: true,
      },
      grid: { n_rows: 10, n_cols: 10 },
      sensor: { los_sign: "ambiguous_custom" },
      temporal: { epoch_count: 3 },
      reference_pixel: { valid: true },
      velocity_stats_mm_yr: { valid_pixels: 80, total_pixels: 100, valid_ratio: 0.8 },
      temporal_coherence_stats: { p50: 0.9 },
      invariant_flags: [],
    }),
  });
  fireEvent.click(view.getByTestId("insar-ts-run-audit-btn"));
  await waitFor(() => {
    assert.ok(view.getByTestId("insar-invariant-details-panel"));
  });
  fireEvent.click(view.getByTestId("insar-invariant-toggle-details-btn"));
  assert.ok(view.queryByTestId("insar-invariant-details-panel") === null);
});

test("InsarProfileTransectPanel invalidates stale profile on edit, clears loading on cancel, and shows effective swath", async () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
  let resolvePending!: (v: unknown) => void;
  let callIndex = 0;

  setInsarTsTestAdapterForTests({
    queryProfile: async (req) => {
      callIndex += 1;
      if (callIndex === 1) {
        return {
          status: "ok",
          unit: "mm",
          los_sign: "positive_toward_satellite",
          swath_width_m: req.swath_width_m ?? 0,
          effective_swath_width_m: 200,
          total_distance_km: 2.0,
          nyquist_gradient_mm_per_px: 13.866,
          aliasing_warning_count: 0,
          samples: [
            {
              index: 0,
              distance_km: 0,
              lat: 39.9,
              lon: 116.4,
              row: 1,
              col: 1,
              valid: true,
              velocity_mm_yr: -5,
              velocity_std_mm_yr: 0.5,
              cumulative_disp_mm: -5,
              temporal_coherence: 0.9,
              dem_height_m: 50,
              adjacent_gradient_mm_per_px: 0,
              aliasing_risk: "none",
            },
            {
              index: 1,
              distance_km: 2.0,
              lat: 39.92,
              lon: 116.42,
              row: 2,
              col: 2,
              valid: true,
              velocity_mm_yr: -8,
              velocity_std_mm_yr: 0.5,
              cumulative_disp_mm: -8,
              temporal_coherence: 0.9,
              dem_height_m: 60,
              adjacent_gradient_mm_per_px: 3,
              aliasing_risk: "none",
            },
          ],
          invariant_flags: [],
        };
      }
      return await new Promise((resolve) => {
        resolvePending = resolve;
      });
    },
  });

  const view = render(
    <I18nProvider initialLocale="en">
      <InsarTimeSeriesDrawer
        pixelData={null}
        referencePixel={null}
        onSetReferencePixel={() => {}}
        onResetReferencePixel={() => {}}
        workspaceDir="/tmp/ws"
      />
    </I18nProvider>,
  );

  fireEvent.click(view.getByTestId("insar-ts-tab-profile"));
  fireEvent.change(view.getByTestId("insar-profile-start-lat"), { target: { value: "39.90" } });
  fireEvent.change(view.getByTestId("insar-profile-start-lon"), { target: { value: "116.40" } });
  fireEvent.change(view.getByTestId("insar-profile-end-lat"), { target: { value: "39.92" } });
  fireEvent.change(view.getByTestId("insar-profile-end-lon"), { target: { value: "116.42" } });
  fireEvent.change(view.getByTestId("insar-profile-swath-input"), { target: { value: "1000" } });
  fireEvent.click(view.getByTestId("insar-profile-run-btn"));

  await waitFor(() => {
    assert.ok(view.getByTestId("insar-profile-svg"));
    assert.match(view.getByTestId("insar-profile-effective-swath").textContent ?? "", /200 m/);
  });

  // Editing an input invalidates stale profile immediately and disables Export CSV.
  fireEvent.change(view.getByTestId("insar-profile-swath-input"), { target: { value: "500" } });
  assert.ok(view.queryByTestId("insar-profile-svg") === null);
  assert.equal((view.getByTestId("insar-profile-export-csv-btn") as HTMLButtonElement).disabled, true);

  // Trigger a pending request, then click Clear -> loading resets immediately so Run is re-enabled.
  fireEvent.click(view.getByTestId("insar-profile-run-btn"));
  await waitFor(() => {
    assert.equal((view.getByTestId("insar-profile-run-btn") as HTMLButtonElement).disabled, true);
  });
  fireEvent.click(view.getByTestId("insar-profile-clear-btn"));
  assert.equal((view.getByTestId("insar-profile-run-btn") as HTMLButtonElement).disabled, false);
  // Resolving stale request after Clear must not resurrect profile.
  resolvePending?.({
    status: "ok",
    unit: "mm",
    los_sign: "positive_toward_satellite",
    swath_width_m: 500,
    total_distance_km: 9,
    nyquist_gradient_mm_per_px: 13.866,
    aliasing_warning_count: 0,
    samples: [],
    invariant_flags: [],
  });
  await new Promise((r) => setTimeout(r, 20));
  assert.ok(view.queryByTestId("insar-profile-svg") === null);
});

test("InsarTimeSeriesDrawer Profile tab works uncontrolled when only onChangeActiveTab is passed, and forwards max gradient to audit", async () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
  const tabEvents: string[] = [];
  let auditedMaxGrad: number | undefined;

  setInsarTsTestAdapterForTests({
    queryProfile: async () => ({
      status: "ok",
      unit: "mm",
      los_sign: "positive_toward_satellite",
      swath_width_m: 0,
      total_distance_km: 1.0,
      nyquist_gradient_mm_per_px: 13.866,
      max_adjacent_gradient_mm_per_px: 19.25,
      aliasing_warning_count: 1,
      samples: [
        {
          index: 0,
          distance_km: 0,
          lat: 39.9,
          lon: 116.4,
          row: 1,
          col: 1,
          valid: true,
          velocity_mm_yr: 0,
          velocity_std_mm_yr: 0.5,
          cumulative_disp_mm: 0,
          temporal_coherence: 0.9,
          dem_height_m: 50,
          adjacent_gradient_mm_per_px: 0,
          aliasing_risk: "none",
        },
        {
          index: 1,
          distance_km: 1.0,
          lat: 39.91,
          lon: 116.41,
          row: 2,
          col: 2,
          valid: true,
          velocity_mm_yr: -20,
          velocity_std_mm_yr: 0.5,
          cumulative_disp_mm: -19.25,
          temporal_coherence: 0.88,
          dem_height_m: 55,
          adjacent_gradient_mm_per_px: 19.25,
          aliasing_risk: "exceeded",
        },
      ],
      invariant_flags: [],
    }),
    auditInvariants: async (req) => {
      auditedMaxGrad = req.max_adjacent_gradient_mm_per_px;
      return {
        overall_status: "fail",
        pass_count: 6,
        info_count: 0,
        warn_count: 0,
        fail_count: 1,
        checks: [
          {
            code: "INV-ALIAS-002",
            name: "Aliasing",
            status: "fail",
            message: "Gradient exceeds lambda/4 proxy.",
          },
        ],
        invariant_flags: [],
      };
    },
    workspaceSummary: async () => ({
      files_present: {
        velocity_h5: true,
        timeseries_h5: true,
        timeseries_base_h5: false,
        temporal_coherence_h5: true,
        mask_h5: true,
        geometry_h5: true,
      },
      grid: { n_rows: 10, n_cols: 10 },
      sensor: { los_sign: "positive_toward_satellite" },
      temporal: { epoch_count: 2 },
      reference_pixel: { valid: true },
      velocity_stats_mm_yr: { valid_pixels: 80, total_pixels: 100, valid_ratio: 0.8 },
      temporal_coherence_stats: { p50: 0.9 },
      invariant_flags: [],
    }),
  });

  const view = render(
    <I18nProvider initialLocale="en">
      <InsarTimeSeriesDrawer
        pixelData={null}
        referencePixel={null}
        onSetReferencePixel={() => {}}
        onResetReferencePixel={() => {}}
        workspaceDir="/tmp/ws"
        onChangeActiveTab={(tab) => tabEvents.push(tab)}
      />
    </I18nProvider>,
  );

  fireEvent.click(view.getByTestId("insar-ts-tab-profile"));
  assert.ok(view.getByTestId("insar-profile-transect-panel"));
  assert.deepEqual(tabEvents, ["profile"]);

  fireEvent.change(view.getByTestId("insar-profile-start-lat"), { target: { value: "39.90" } });
  fireEvent.change(view.getByTestId("insar-profile-start-lon"), { target: { value: "116.40" } });
  fireEvent.change(view.getByTestId("insar-profile-end-lat"), { target: { value: "39.91" } });
  fireEvent.change(view.getByTestId("insar-profile-end-lon"), { target: { value: "116.41" } });
  fireEvent.click(view.getByTestId("insar-profile-run-btn"));
  await waitFor(() => {
    assert.ok(view.getByTestId("insar-profile-svg"));
  });

  fireEvent.click(view.getByTestId("insar-ts-run-audit-btn"));
  await waitFor(() => {
    assert.equal(auditedMaxGrad, 19.25);
  });
});

test("InsarTimeSeriesDrawer invalidates stale step curve when stepDate diverges from appliedStepDate", () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
  const view = render(
    <I18nProvider initialLocale="en">
      <InsarTimeSeriesDrawer
        pixelData={{
          status: "ok",
          row: 1,
          col: 2,
          lat: 39.9,
          lon: 116.4,
          fit_model: "linear_step",
          step_offset_mm: -12.5,
          fit_rms_mm: 0.75,
          dates: ["20240101", "20240701", "20250101"],
          corrected_mm: [0, -10, -20],
          fitted_mm: [0, -10, -20],
        }}
        referencePixel={null}
        onSetReferencePixel={() => {}}
        onResetReferencePixel={() => {}}
        fitModel="linear_step"
        stepDate="20240801"
        appliedStepDate="20240601"
      />
    </I18nProvider>,
  );

  assert.ok(view.queryByTestId("insar-ts-drawer-step-offset") === null);
  assert.ok(view.queryByTestId("insar-ts-drawer-trend") === null);
  assert.match(view.getByTestId("insar-ts-drawer-rms").textContent ?? "", /^--$/);
});

test("InsarTimeSeriesDrawer preserves explicit empty fitted_mm even during client-side re-referencing", () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
  const view = render(
    <I18nProvider initialLocale="en">
      <InsarTimeSeriesDrawer
        pixelData={{
          status: "ok",
          row: 1,
          col: 2,
          lat: 39.9,
          lon: 116.4,
          compare_reference_applied: false,
          dates: ["20240101", "20240701", "20250101"],
          corrected_mm: [0, -10, -20],
          fitted_mm: [],
          fit_rms_mm: null,
        }}
        referencePixel={{
          row: 5,
          col: 5,
          lat: 39.95,
          lon: 116.45,
          dates: ["20240101", "20240701", "20250101"],
          correctedMm: [0, -2, -4],
        }}
        onSetReferencePixel={() => {}}
        onResetReferencePixel={() => {}}
      />
    </I18nProvider>,
  );

  assert.ok(view.queryByTestId("insar-ts-drawer-trend") === null);
  assert.match(view.getByTestId("insar-ts-drawer-rms").textContent ?? "", /^--$/);
});

test("InsarTimeSeriesDrawer optional ERA5 Wet Delay overlay preserves 0.0, breaks joint missing epochs, and resets on workspace change", () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
  // Epoch 2024-04-01 is missing in BOTH displacement (NaN) and atmosphericSeries,
  // verifying the overlay path strictly breaks instead of bridging t1->t3,
  // and dynamic source labels reflect non-ERA5 sources honestly!
  const atmosphericSeries = [
    { epoch_utc: "2024-01-01T12:00:00Z", source: "ecmwf_open_data", zwd_mm: 0 },
    { epoch_utc: "2024-07-01T12:00:00Z", source: "ecmwf_open_data", zwd_mm: 180.5 },
    { epoch_utc: "2024-10-01T06:00:00Z", source: "ecmwf_open_data", zwd_mm: 95.2 },
    { epoch_utc: "2024-10-01T18:00:00Z", source: "ecmwf_open_data", zwd_mm: 110.4 },
  ];

  const props = {
    pixelData: {
      status: "ok",
      row: 1,
      col: 2,
      lat: 39.9,
      lon: 116.4,
      los_sign: "positive_toward_satellite",
      dates: ["20240101", "20240401", "20240701", "20241001"],
      corrected_mm: [0, Number.NaN, -6, -9],
      fitted_mm: [0, Number.NaN, -6, -9],
    },
    referencePixel: null,
    onSetReferencePixel: () => {},
    onResetReferencePixel: () => {},
    atmosphericSeries,
  };

  const view = render(
    <I18nProvider initialLocale="en">
      <InsarTimeSeriesDrawer {...props} workspaceDir="/ws/a" />
    </I18nProvider>,
  );

  // Overlay is off by default; button label reflects actual source ("ECMWF Open Data", never hardcoded "ERA5").
  assert.ok(view.queryByTestId("insar-ts-era5-overlay-path") === null);
  assert.match(view.getByTestId("insar-ts-era5-overlay-toggle").textContent ?? "", /ECMWF Open Data Wet Delay/);
  fireEvent.click(view.getByTestId("insar-ts-era5-overlay-toggle"));
  const dAttr = view.getByTestId("insar-ts-era5-overlay-path").getAttribute("d") ?? "";
  // Must have 2 disconnected M subpaths because 2024-04-01 is missing in full timeline,
  // and 2024-10-01 same-day multi-timestamp collision is excluded instead of silently overwritten!
  assert.equal((dAttr.match(/M/g) ?? []).length, 2, `Expected gap break in overlay path, got: ${dAttr}`);
  assert.ok(view.getByTestId("insar-ts-era5-point-0"));
  assert.ok(view.getByTestId("insar-ts-era5-point-1"));
  assert.ok(view.queryByTestId("insar-ts-era5-point-2") === null);
  assert.match(view.getByTestId("insar-ts-era5-legend").textContent ?? "", /ECMWF Open Data ZWD \(0\.0-180\.5 mm\)/);
  assert.match(view.getByTestId("insar-ts-era5-ambiguous-note").textContent ?? "", /1 ambiguous day skipped/);

  // Switching workspace resets the overlay toggle cleanly.
  view.rerender(
    <I18nProvider initialLocale="en">
      <InsarTimeSeriesDrawer {...props} workspaceDir="/ws/b" />
    </I18nProvider>,
  );
  assert.ok(view.queryByTestId("insar-ts-era5-overlay-path") === null);
});

test("InsarMintpyResultPanel displays honest weather provider, dimensional stratified badge, missing LOS as --, unknown date, and disabled GACOS cross-check hint", () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
  let crosscheckClicks = 0;
  const baseProps = {
    workspaceDir: "/ws/a",
    overview: {
      shape: [10, 10] as [number, number],
      dates: ["20240101", "20240401"],
      bounds_latlon: [39.0, 116.0, 40.0, 117.0],
    },
    pixelData: null,
    correctionsReport: null,
    weatherReport: {
      ok: true,
      latitude: 39.5,
      longitude: 116.5,
      provider: "open_meteo_fallback",
      native_catalog_tier_available: "arco_era5",
      tcwv_kg_m2: 0,
      zhd_mm: 2295.4,
      zwd_mm: 120.2,
      ztd_mm: 2415.6,
      los_delay_est_mm: null,
      stratified_gradient_mm_km: 18.5,
      flagged_dates: [],
      summary_note: "Checked 2 epochs",
      samples: [
        { date: "2024-01-01", precipitation_mm: 0, temperature_mean_c: 4, wind_speed_max_kmh: 5, atmospheric_risk: "clear_or_low_risk" },
        { date: "2024-04-01", precipitation_mm: null, temperature_mean_c: null, wind_speed_max_kmh: null, atmospheric_risk: "unknown" },
      ],
    },
    queryingPixel: false,
    applyingCorrections: false,
    checkingWeather: false,
    exportingFormat: null,
    deramp: "linear" as const,
    troposphere: "gacos" as const,
    topographicResidual: true,
    tempCohThreshold: "0.6",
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
    onCrosscheckGacosEra5: () => {
      crosscheckClicks += 1;
    },
    onExportFormat: () => {},
  };

  // Without AOI relief or backend risk flag, raw 18.5 mm/km MUST NOT trigger STRATIFIED_TROPO_HIGH!
  const view = render(
    <I18nProvider initialLocale="en">
      <InsarMintpyResultPanel
        {...baseProps}
        gacosCrosscheckDisabled={true}
        gacosCrosscheckDisabledHint="Stage per-epoch ERA5 first"
      />
    </I18nProvider>,
  );

  assert.equal(view.getByTestId("insar-weather-provider-badge").textContent?.trim(), "Open-Meteo");
  assert.ok(view.getByTestId("insar-weather-native-tier").textContent?.includes("arco_era5"));
  assert.match(view.getByTestId("insar-weather-tropo-metrics").textContent ?? "", /TCWV: 0\.0 kg\/m²/);
  assert.match(view.getByTestId("insar-weather-los-delay").textContent ?? "", /-- mm/);
  assert.ok(view.queryByTestId("insar-weather-stratified-badge") === null);
  assert.equal((view.getByTestId("insar-gacos-crosscheck-btn") as HTMLButtonElement).disabled, true);
  assert.match(view.getByTestId("insar-gacos-crosscheck-hint").textContent ?? "", /Stage per-epoch ERA5/);

  // Unknown date chip MUST NOT print "0 mm / 0 km/h"
  const unknownChip = view.getByTestId("insar-weather-unknown-2024-04-01");
  assert.match(unknownChip.textContent ?? "", /unknown/);
  assert.ok(!(unknownChip.textContent ?? "").includes("0 mm"));

  // With missing provider -> Unknown provider (never defaulted to Open-Meteo);
  // with AOI relief 1000 m -> 18.5 * 1.0 = 18.5 > 15 mm -> STRATIFIED_TROPO_HIGH renders!
  view.rerender(
    <I18nProvider initialLocale="en">
      <InsarMintpyResultPanel
        {...baseProps}
        weatherReport={{ ...baseProps.weatherReport, provider: undefined }}
        aoiReliefM={1000}
        gacosCrosscheckDisabled={false}
        gacosCrosscheckResult={{
          ok: true,
          workspace_id: "ws-a",
          era5_source: "staged_verified",
          provider: "arco_era5",
          matched_epochs: 2,
          total_requested_epochs: 2,
          sampling_lat: 39.5,
          sampling_lon: 116.5,
          stats: {
            sample_count: 2,
            pearson_r: 0.962,
            rmse_mm: 4.3,
            mean_bias_mm: -0.5,
            max_abs_diff_mm: 5.1,
            outlier_epoch_indices: [],
            outlier_threshold_mm: 25,
          },
          pairs: [],
          outlier_epochs: [],
          attribution: "ERA5",
        }}
      />
    </I18nProvider>,
  );
  assert.equal(view.getByTestId("insar-weather-provider-badge").textContent?.trim(), "Unknown provider");
  assert.equal(view.getByTestId("insar-weather-stratified-badge").textContent?.trim(), "STRATIFIED_TROPO_HIGH");
  fireEvent.click(view.getByTestId("insar-gacos-crosscheck-btn"));
  assert.equal(crosscheckClicks, 1);
  assert.match(view.getByTestId("insar-gacos-crosscheck-card").textContent ?? "", /RMSE: 4\.3 mm/);
  assert.match(view.getByTestId("insar-gacos-crosscheck-card").textContent ?? "", /r: 0\.962/);
  assert.match(view.getByTestId("insar-gacos-crosscheck-card").textContent ?? "", /GACOS vs\. ARCO-ERA5/);
  assert.equal(view.getByTestId("insar-gacos-crosscheck-coverage").textContent?.trim(), "2/2");
  assert.match(view.getByTestId("insar-gacos-crosscheck-coord").textContent ?? "", /39\.500, 116\.500/);

  // Truthful localized labels for mixed, ecmwf_cds, and absent provider + persistent stagedEra5Notice.
  view.rerender(
    <I18nProvider initialLocale="en">
      <InsarMintpyResultPanel
        {...baseProps}
        stagedEra5Notice="Skipped invalid staged file ERA5_20250714_15.json"
        gacosCrosscheckDisabled={false}
        gacosCrosscheckResult={{
          ok: true,
          workspace_id: "ws-a",
          era5_source: "staged_verified",
          provider: "mixed",
          matched_epochs: 1,
          total_requested_epochs: 2,
          stats: {
            sample_count: 1,
            pearson_r: null,
            rmse_mm: 2.1,
            mean_bias_mm: 0.2,
            max_abs_diff_mm: 2.1,
            outlier_epoch_indices: [],
            outlier_threshold_mm: 25,
          },
          pairs: [],
          outlier_epochs: [],
          attribution: "mixed",
        }}
      />
    </I18nProvider>,
  );
  assert.match(view.getByTestId("insar-staged-era5-notice").textContent ?? "", /ERA5_20250714_15\.json/);
  assert.match(view.getByTestId("insar-gacos-crosscheck-card").textContent ?? "", /GACOS vs\. Mixed ERA5/);

  // Verify localized zh-CN crosscheck result heading uses template (no hardcoded "GACOS vs.").
  view.unmount();
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  const zhView = render(
    <I18nProvider initialLocale="zh-CN">
      <InsarMintpyResultPanel
        {...baseProps}
        gacosCrosscheckDisabled={false}
        gacosCrosscheckResult={{
          ok: true,
          workspace_id: "ws-a",
          era5_source: "staged_verified",
          provider: "arco_era5",
          matched_epochs: 1,
          total_requested_epochs: 2,
          stats: {
            sample_count: 1,
            pearson_r: null,
            rmse_mm: 2.1,
            mean_bias_mm: 0.2,
            max_abs_diff_mm: 2.1,
            outlier_epoch_indices: [],
            outlier_threshold_mm: 25,
          },
          pairs: [],
          outlier_epochs: [],
          attribution: "ARCO-ERA5",
        }}
      />
    </I18nProvider>,
  );
  assert.match(zhView.getByTestId("insar-gacos-crosscheck-card").textContent ?? "", /GACOS 与 ARCO-ERA5 交叉校验/);
});

test("InsarTimeSeriesDrawer breaks exact-timestamp mismatches and always shows ambiguity note when toggle is off", () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
  const view = render(
    <I18nProvider initialLocale="en">
      <InsarTimeSeriesDrawer
        pixelData={{
          status: "ok",
          row: 0,
          col: 0,
          lat: 19.43,
          lon: -99.13,
          velocity_mm_yr: 1.0,
          temporal_coherence: 0.9,
          dates: ["2025-07-14T13:00:00Z", "2025-07-26T13:00:00Z"],
          corrected_mm: [0, 5],
        }}
        atmosphericSeries={[
          // Same day 2025-07-14 but DIFFERENT exact UTC hour -> MUST NOT fall back to pointByDate!
          { epoch_utc: "2025-07-14T06:00:00Z", source: "arco_era5", zwd_mm: 120 },
          // Duplicate exact UTC collision on 2025-07-26 -> increments ambiguousDayCount!
          { epoch_utc: "2025-07-26T13:00:00Z", source: "arco_era5", zwd_mm: 130 },
          { epoch_utc: "2025-07-26T13:00:00Z", source: "arco_era5", zwd_mm: 135 },
          // Distinct exact valid epoch on 2025-08-07 (so valid points exist while toggle is OFF)
          { epoch_utc: "2025-08-07T13:00:00Z", source: "arco_era5", zwd_mm: 110 },
        ]}
        referencePixel={null}
        onSetReferencePixel={() => {}}
        onResetReferencePixel={() => {}}
      />
    </I18nProvider>,
  );
  // Ambiguity warning MUST render even though ERA5 overlay toggle is OFF.
  assert.match(view.getByTestId("insar-ts-era5-ambiguous-note").textContent ?? "", /1 ambiguous/);
});

test("InsarInversionTab blocks late Stack A pipeline completion from contaminating Stack B", async () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
  let resolveRunA: ((val: unknown) => void) | null = null;
  let queryCallsForA = 0;

  setIfgManifestTestAdapterForTests({
    listManifests: async () => ({
      stacks: [
        {
          stack_id: "local:stack-a",
          name: "stack-a",
          source_kind: "local",
          source_deployment: null,
          root_dir: "/ws/stack-a",
          workspace_dir: "/ws/stack-a",
          product_count: 2,
          ready_product_count: 2,
          missing_path_count: 0,
          incomplete_layer_count: 0,
          corrupt_count: 0,
          total_bytes: 1024,
          has_conncomp_all: true,
          has_lv_phi_any: true,
          epoch_dates: ["20250714", "20250726"],
          crs_epsg: 4326,
          common_bounds: [116.0, 39.0, 117.0, 40.0],
          duplicate_pair_warnings: [],
          job_types: ["INSAR_ISCE_BURST"],
          geometry_status: "ready",
          geometry_detail: null,
          mintpy_ready: true,
          mintpy_blocker: null,
          warnings: [],
          products: [],
        } as unknown as IfgStackSummary,
        {
          stack_id: "local:stack-b",
          name: "stack-b",
          source_kind: "local",
          source_deployment: null,
          root_dir: "/ws/stack-b",
          workspace_dir: "/ws/stack-b",
          product_count: 2,
          ready_product_count: 2,
          missing_path_count: 0,
          incomplete_layer_count: 0,
          corrupt_count: 0,
          total_bytes: 1024,
          has_conncomp_all: true,
          has_lv_phi_any: true,
          epoch_dates: ["20250801", "20250813"],
          crs_epsg: 4326,
          common_bounds: [-100.0, 19.0, -98.0, 20.0],
          duplicate_pair_warnings: [],
          job_types: ["INSAR_ISCE_BURST"],
          geometry_status: "ready",
          geometry_detail: null,
          mintpy_ready: true,
          mintpy_blocker: null,
          warnings: [],
          products: [],
        } as unknown as IfgStackSummary,
      ],
      manifest_path: "/tmp/ifg_product_manifest.v1.json",
      reconciled_hyp3_count: 0,
    }),
    prepareWorkspace: async (req) => ({
      stack_id: req.stack_id,
      effective_input_dir: "/ws/stack-a",
      workspace_dir: "/ws/stack-a",
      unpacked_pair_count: 2,
      total_pair_count: 2,
      valid_bperp_count: 2,
      cfg_path: "/ws/stack-a/mintpy/smallbaselineApp.cfg",
      prep_script_path: "/ws/stack-a/prepare_hyp3_for_mintpy.py",
      bperp_file_path: "/ws/stack-a/bperp_file.txt",
      plot_script_path: "/ws/stack-a/plot_baseline_network.py",
      run_script_sh_path: "/ws/stack-a/run_mintpy.sh",
      run_script_ps1_path: "/ws/stack-a/run_mintpy.ps1",
      generated_files: ["smallbaselineApp.cfg"],
    }),
  });

  setInsarMintpyTestAdapterForTests({
    getRunStatus: async (ws) => ({
      run_id: "run-switch",
      workspace_dir: ws,
      mintpy_dir: `${ws}/mintpy`,
      state: "idle",
      stages: [],
      cfg_path: `${ws}/mintpy/smallbaselineApp.cfg`,
      updated_at: "2026-12-27T00:00:00Z",
      logs_tail: [],
    }),
    runPipeline: async () =>
      new Promise((resolve) => {
        resolveRunA = resolve;
      }) as Promise<never>,
    applyCorrections: async () => ({
      ok: true,
      deramp: "linear",
      troposphere: "no",
      warnings: ["STACK_A_WARNING"],
    }),
    queryResult: async (req) => {
      if (req.workspace_dir.includes("stack-a")) queryCallsForA += 1;
      return {
        ok: true,
        preview_png_data_url: "data:image/png;base64,iVBORw0KGgo=",
        shape: [8, 8],
        crs_epsg: 4326,
        bounds_latlon: [39.0, 116.0, 40.0, 117.0],
        dates: ["20250714", "20250726"],
        stats: { min_mm_yr: -5, max_mm_yr: 5, mean_mm_yr: 0, p98_abs_mm_yr: 4 },
      };
    },
    queryPixel: async () => ({ ok: true, status: "masked_nodata", row: 0, col: 0 }),
    exportResult: async () => ({ ok: true, format: "csv", output_path: "/ws/a.csv", size_bytes: 1 }),
  });

  let switchToB: (() => void) | null = null;
  function SwitchHarness() {
    const [batch, setBatch] = useState<string | null>("stack-a");
    const [step, setStep] = useState<"03" | "04" | "05">("04");
    switchToB = () => setBatch("stack-b");
    return (
      <I18nProvider initialLocale="en">
        <InsarInversionTab
          active
          pageActive
          controlledByParent
          activeSubStep={step}
          onSelectSubStep={setStep}
          deployment="basic"
          jobs={[]}
          selectedBatchName={batch}
          onSelectBatchName={setBatch}
          onOpenRuntimeSettings={() => {}}
          inspectExternalGisOverride={async () => ({
            installed: true,
            conda_environments: [
              { id: "mintpy", name: "mintpy", env_prefix: "/opt/conda/envs/mintpy", geo_packages: ["mintpy"] },
            ],
          })}
        />
      </I18nProvider>
    );
  }

  try {
    const view = render(<SwitchHarness />);
    await waitFor(() => {
      assert.equal(
        (view.getByTestId("insar-run-mintpy-pipeline-btn") as HTMLButtonElement).disabled,
        false,
      );
    });
    // Start Stack A run
    fireEvent.click(view.getByTestId("insar-run-mintpy-pipeline-btn"));
    await waitFor(() => {
      assert.ok(resolveRunA !== null);
    });
    // Switch to Stack B mid-flight
    await act(async () => {
      switchToB?.();
    });
    // Complete Stack A late
    await act(async () => {
      resolveRunA?.({
        run_id: "run-a",
        state: "completed",
        workspace_dir: "/ws/stack-a",
        mintpy_dir: "/ws/stack-a/mintpy",
        stages: [{ step: "load_data", status: "completed", fingerprint: "f1", duration_ms: 10, skipped_cached: false, finished_at: "2026-12-27T00:00:00Z" }],
        cfg_path: "/ws/stack-a/mintpy/smallbaselineApp.cfg",
        updated_at: "2026-12-27T00:00:00Z",
        logs_tail: [],
      });
      await new Promise((r) => setTimeout(r, 40));
    });
    // Stack B must show ZERO Stack A overview / next button / warnings
    assert.equal(queryCallsForA, 0);
    assert.ok(view.queryByTestId("insar-step04-next-btn") === null);
    assert.ok(!(view.container.textContent ?? "").includes("STACK_A_WARNING"));
  } finally {
    setInsarMintpyTestAdapterForTests(null);
    setIfgManifestTestAdapterForTests(null);
  }
});

test("InsarInversionTab preserves Workbench-hydrated Stack B overview and result-panel Push-to-Map while Classic selects Stack A", async () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
  let pushedOverlay: {
    stackId?: string | null;
    title?: string | null;
    provenance?: { sourceKind?: string | null } | null;
    workspaceDir?: string | null;
  } | null = null;
  let lastRuntimeHasResults = false;
  const controllerRef: { current: { hydrateWorkspace: (ws: string | null) => Promise<void>; pushOverviewToMap: () => void } | null } = {
    current: null,
  };

  setIfgManifestTestAdapterForTests({
    listManifests: async () => ({
      stacks: [
        {
          stack_id: "local:stack-a",
          name: "stack-a",
          source_kind: "hyp3",
          source_deployment: null,
          root_dir: "/ws/stack-a",
          workspace_dir: "/ws/stack-a",
          product_count: 2,
          ready_product_count: 2,
          missing_path_count: 0,
          incomplete_layer_count: 0,
          corrupt_count: 0,
          total_bytes: 1024,
          has_conncomp_all: true,
          has_lv_phi_any: true,
          epoch_dates: ["20250714", "20250726"],
          crs_epsg: 4326,
          common_bounds: [116.0, 39.0, 117.0, 40.0],
          duplicate_pair_warnings: [],
          job_types: ["INSAR_ISCE_BURST"],
          geometry_status: "ready",
          geometry_detail: null,
          mintpy_ready: true,
          mintpy_blocker: null,
          warnings: [],
          products: [],
        } as unknown as IfgStackSummary,
        {
          stack_id: "local:stack-b",
          name: "stack-b",
          source_kind: "local",
          source_deployment: null,
          root_dir: "/ws/stack-b",
          workspace_dir: "/ws/stack-b",
          product_count: 2,
          ready_product_count: 2,
          missing_path_count: 0,
          incomplete_layer_count: 0,
          corrupt_count: 0,
          total_bytes: 1024,
          has_conncomp_all: true,
          has_lv_phi_any: true,
          epoch_dates: ["20250801", "20250813"],
          crs_epsg: 4326,
          common_bounds: [-100.0, 19.0, -98.0, 20.0],
          duplicate_pair_warnings: [],
          job_types: ["INSAR_ISCE_BURST"],
          geometry_status: "ready",
          geometry_detail: null,
          mintpy_ready: true,
          mintpy_blocker: null,
          warnings: [],
          products: [],
        } as unknown as IfgStackSummary,
      ],
      manifest_path: "/tmp/ifg_product_manifest.v1.json",
      reconciled_hyp3_count: 0,
    }),
    prepareWorkspace: async () => {
      throw new Error("unused");
    },
  });

  setInsarMintpyTestAdapterForTests({
    getRunStatus: async (ws) => ({
      run_id: "run-b",
      workspace_dir: ws,
      mintpy_dir: `${ws}/mintpy`,
      state: "completed",
      stages: [{ step: "load_data", status: "completed", fingerprint: "fb", duration_ms: 10, skipped_cached: false, finished_at: "2026-12-27T00:00:00Z" }],
      cfg_path: `${ws}/mintpy/smallbaselineApp.cfg`,
      updated_at: "2026-12-27T00:00:00Z",
      logs_tail: [],
    }),
    runPipeline: async () => {
      throw new Error("unused");
    },
    applyCorrections: async () => {
      throw new Error("unused");
    },
    queryResult: async () => ({
      ok: true,
      preview_png_data_url: "data:image/png;base64,iVBORw0KGgo=",
      shape: [8, 8],
      crs_epsg: 4326,
      bounds_latlon: [19.0, -100.0, 20.0, -98.0],
      map_overlay_png_path: "/ws/stack-b/exports/velocity.png",
      dates: ["20250801", "20250813"],
      stats: { min_mm_yr: -8, max_mm_yr: 8, mean_mm_yr: 0, p98_abs_mm_yr: 7 },
    }),
    queryPixel: async () => ({ ok: true, status: "masked_nodata", row: 0, col: 0 }),
    exportResult: async () => ({ ok: true, format: "csv", output_path: "/ws/b.csv", size_bytes: 1 }),
  });

  try {
    const view = render(
      <I18nProvider initialLocale="en">
        <InsarInversionTab
          active
          pageActive
          controlledByParent
          activeSubStep="05"
          onSelectSubStep={() => {}}
          deployment="basic"
          jobs={[]}
          selectedBatchName="stack-a"
          onSelectBatchName={() => {}}
          onOpenRuntimeSettings={() => {}}
          workbenchControllerRef={controllerRef as never}
          onRuntimeStatusChange={(st) => {
            lastRuntimeHasResults = st.hasResults;
          }}
          onPushToMap={(overlay) => {
            pushedOverlay = overlay as unknown as typeof pushedOverlay;
          }}
          inspectExternalGisOverride={async () => ({
            installed: true,
            conda_environments: [
              { id: "mintpy", name: "mintpy", env_prefix: "/opt/conda/envs/mintpy", geo_packages: ["mintpy"] },
            ],
          })}
        />
      </I18nProvider>,
    );
    await waitFor(() => {
      assert.ok(controllerRef.current !== null);
    });
    await act(async () => {
      await controllerRef.current!.hydrateWorkspace("/ws/stack-b");
    });
    await waitFor(() => {
      assert.equal(lastRuntimeHasResults, true);
    });
    // Click actual Step 05 <InsarMintpyResultPanel> Push-to-Map button (not just controller).
    fireEvent.click(view.getByTestId("insar-push-to-map-btn"));
    assert.ok(pushedOverlay !== null);
    assert.equal(pushedOverlay!.stackId, "local:stack-b");
    assert.equal(pushedOverlay!.title, "stack-b");
    assert.equal(pushedOverlay!.provenance?.sourceKind, "local");
    assert.ok(view.queryByTestId("insar-result-qgis-export-btn"));
  } finally {
    setInsarMintpyTestAdapterForTests(null);
    setIfgManifestTestAdapterForTests(null);
  }
});

test("InsarInversionTab keeps hydrating Workbench Stack B when Classic auto-select fires null -> Stack A", async () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
  let resolveRunStatusB: ((val: unknown) => void) | null = null;
  let resolveManifests: ((val: unknown) => void) | null = null;
  let lastRuntimeHasResults = false;
  const controllerRef: { current: { hydrateWorkspace: (ws: string | null) => Promise<void> } | null } = {
    current: null,
  };

  setIfgManifestTestAdapterForTests({
    listManifests: async () =>
      new Promise((resolve) => {
        resolveManifests = resolve;
      }) as Promise<never>,
    prepareWorkspace: async () => {
      throw new Error("unused");
    },
  });

  setInsarMintpyTestAdapterForTests({
    getRunStatus: async () =>
      new Promise((resolve) => {
        resolveRunStatusB = resolve;
      }) as Promise<never>,
    runPipeline: async () => {
      throw new Error("unused");
    },
    applyCorrections: async () => {
      throw new Error("unused");
    },
    queryResult: async () => ({
      ok: true,
      preview_png_data_url: "data:image/png;base64,iVBORw0KGgo=",
      shape: [8, 8],
      crs_epsg: 4326,
      bounds_latlon: [19.0, -100.0, 20.0, -98.0],
      dates: ["20250801", "20250813"],
      stats: { min_mm_yr: -8, max_mm_yr: 8, mean_mm_yr: 0, p98_abs_mm_yr: 7 },
    }),
    queryPixel: async () => ({ ok: true, status: "masked_nodata", row: 0, col: 0 }),
    exportResult: async () => ({ ok: true, format: "csv", output_path: "/ws/b.csv", size_bytes: 1 }),
  });

  function AutoSelectHarness() {
    const [batch, setBatch] = useState<string | null>(null);
    return (
      <I18nProvider initialLocale="en">
        <InsarInversionTab
          active
          pageActive
          controlledByParent
          activeSubStep="05"
          onSelectSubStep={() => {}}
          deployment="basic"
          jobs={[]}
          selectedBatchName={batch}
          onSelectBatchName={setBatch}
          onOpenRuntimeSettings={() => {}}
          workbenchControllerRef={controllerRef as never}
          onRuntimeStatusChange={(st) => {
            lastRuntimeHasResults = st.hasResults;
          }}
          inspectExternalGisOverride={async () => ({
            installed: true,
            conda_environments: [
              { id: "mintpy", name: "mintpy", env_prefix: "/opt/conda/envs/mintpy", geo_packages: ["mintpy"] },
            ],
          })}
        />
      </I18nProvider>
    );
  }

  try {
    const view = render(<AutoSelectHarness />);
    await waitFor(() => {
      assert.ok(controllerRef.current !== null);
      assert.ok(resolveManifests !== null);
    });
    // Start hydrating Workbench Stack B while selectedBatchName is still null.
    let hydratePromise: Promise<void> | null = null;
    await act(async () => {
      hydratePromise = controllerRef.current!.hydrateWorkspace("/ws/stack-b");
    });
    await waitFor(() => {
      assert.ok(resolveRunStatusB !== null);
    });
    // Resolve manifests -> triggers Classic auto-select null -> local:stack-a.
    await act(async () => {
      resolveManifests?.({
        stacks: [
          {
            stack_id: "local:stack-a",
            name: "stack-a",
            source_kind: "local",
            source_deployment: null,
            root_dir: "/ws/stack-a",
            workspace_dir: "/ws/stack-a",
            product_count: 2,
            ready_product_count: 2,
            missing_path_count: 0,
            incomplete_layer_count: 0,
            corrupt_count: 0,
            total_bytes: 1024,
            has_conncomp_all: true,
            has_lv_phi_any: true,
            epoch_dates: ["20250714", "20250726"],
            crs_epsg: 4326,
            common_bounds: [116.0, 39.0, 117.0, 40.0],
            duplicate_pair_warnings: [],
            job_types: ["INSAR_ISCE_BURST"],
            geometry_status: "ready",
            geometry_detail: null,
            mintpy_ready: true,
            mintpy_blocker: null,
            warnings: [],
            products: [],
          },
          {
            stack_id: "local:stack-b",
            name: "stack-b",
            source_kind: "local",
            source_deployment: null,
            root_dir: "/ws/stack-b",
            workspace_dir: "/ws/stack-b",
            product_count: 2,
            ready_product_count: 2,
            missing_path_count: 0,
            incomplete_layer_count: 0,
            corrupt_count: 0,
            total_bytes: 1024,
            has_conncomp_all: true,
            has_lv_phi_any: true,
            epoch_dates: ["20250801", "20250813"],
            crs_epsg: 4326,
            common_bounds: [-100.0, 19.0, -98.0, 20.0],
            duplicate_pair_warnings: [],
            job_types: ["INSAR_ISCE_BURST"],
            geometry_status: "ready",
            geometry_detail: null,
            mintpy_ready: true,
            mintpy_blocker: null,
            warnings: [],
            products: [],
          },
        ],
        manifest_path: "/tmp/ifg_product_manifest.v1.json",
        reconciled_hyp3_count: 0,
      });
    });
    // Now finish B's runStatus -> B overviewData must commit and stay visible!
    await act(async () => {
      resolveRunStatusB?.({
        run_id: "run-b",
        workspace_dir: "/ws/stack-b",
        mintpy_dir: "/ws/stack-b/mintpy",
        state: "completed",
        stages: [{ step: "load_data", status: "completed", fingerprint: "fb", duration_ms: 10, skipped_cached: false, finished_at: "2026-12-27T00:00:00Z" }],
        cfg_path: "/ws/stack-b/mintpy/smallbaselineApp.cfg",
        updated_at: "2026-12-27T00:00:00Z",
        logs_tail: [],
      });
      await hydratePromise;
    });
    await waitFor(() => {
      assert.equal(lastRuntimeHasResults, true);
    });
    assert.ok(view.queryByTestId("insar-result-qgis-export-btn"));
  } finally {
    setInsarMintpyTestAdapterForTests(null);
    setIfgManifestTestAdapterForTests(null);
  }
});

test("InsarInversionTab discards late prepareWorkspace completion for Stack A after switching to Stack B", async () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
  let resolvePrepA: ((val: unknown) => void) | null = null;
  const boundCalls: Array<{ stackId?: string | null; workspaceDir?: string | null }> = [];
  const controllerRef: { current: { prepareWorkspace: (stackId: string) => Promise<void> } | null } = {
    current: null,
  };

  setIfgManifestTestAdapterForTests({
    listManifests: async () => ({
      stacks: [
        {
          stack_id: "local:stack-a",
          name: "stack-a",
          source_kind: "local",
          source_deployment: null,
          root_dir: "/ws/stack-a",
          workspace_dir: null,
          product_count: 2,
          ready_product_count: 2,
          missing_path_count: 0,
          incomplete_layer_count: 0,
          corrupt_count: 0,
          total_bytes: 1024,
          has_conncomp_all: true,
          has_lv_phi_any: true,
          epoch_dates: ["20250714", "20250726"],
          crs_epsg: 4326,
          common_bounds: [116.0, 39.0, 117.0, 40.0],
          duplicate_pair_warnings: [],
          job_types: ["INSAR_ISCE_BURST"],
          geometry_status: "ready",
          geometry_detail: null,
          mintpy_ready: true,
          mintpy_blocker: null,
          warnings: [],
          products: [],
        } as unknown as IfgStackSummary,
        {
          stack_id: "local:stack-b",
          name: "stack-b",
          source_kind: "local",
          source_deployment: null,
          root_dir: "/ws/stack-b",
          workspace_dir: null,
          product_count: 2,
          ready_product_count: 2,
          missing_path_count: 0,
          incomplete_layer_count: 0,
          corrupt_count: 0,
          total_bytes: 1024,
          has_conncomp_all: true,
          has_lv_phi_any: true,
          epoch_dates: ["20250801", "20250813"],
          crs_epsg: 4326,
          common_bounds: [-100.0, 19.0, -98.0, 20.0],
          duplicate_pair_warnings: [],
          job_types: ["INSAR_ISCE_BURST"],
          geometry_status: "ready",
          geometry_detail: null,
          mintpy_ready: true,
          mintpy_blocker: null,
          warnings: [],
          products: [],
        } as unknown as IfgStackSummary,
      ],
      manifest_path: "/tmp/ifg_product_manifest.v1.json",
      reconciled_hyp3_count: 0,
    }),
    prepareWorkspace: async () =>
      new Promise((resolve) => {
        resolvePrepA = resolve;
      }) as Promise<never>,
  });

  let switchToB: (() => void) | null = null;
  function PrepHarness() {
    const [batch, setBatch] = useState<string | null>("stack-a");
    switchToB = () => setBatch("stack-b");
    return (
      <I18nProvider initialLocale="en">
        <InsarInversionTab
          active
          pageActive
          controlledByParent
          activeSubStep="04"
          onSelectSubStep={() => {}}
          deployment="basic"
          jobs={[]}
          selectedBatchName={batch}
          onSelectBatchName={setBatch}
          onOpenRuntimeSettings={() => {}}
          workbenchControllerRef={controllerRef as never}
          onStackOrWorkspaceBound={(b) => {
            boundCalls.push(b);
          }}
          inspectExternalGisOverride={async () => ({
            installed: true,
            conda_environments: [
              { id: "mintpy", name: "mintpy", env_prefix: "/opt/conda/envs/mintpy", geo_packages: ["mintpy"] },
            ],
          })}
        />
      </I18nProvider>
    );
  }

  try {
    render(<PrepHarness />);
    await waitFor(() => {
      assert.ok(controllerRef.current !== null);
    });
    let prepPromise: Promise<void> | null = null;
    await act(async () => {
      prepPromise = controllerRef.current!.prepareWorkspace("local:stack-a");
    });
    await waitFor(() => {
      assert.ok(resolvePrepA !== null);
    });
    // Switch to Stack B while prepare A is in flight.
    await act(async () => {
      switchToB?.();
    });
    // Complete prepare A late -> must be discarded!
    await act(async () => {
      resolvePrepA?.({
        stack_id: "local:stack-a",
        effective_input_dir: "/ws/stack-a",
        workspace_dir: "/ws/stack-a",
        unpacked_pair_count: 2,
        total_pair_count: 2,
        valid_bperp_count: 2,
        cfg_path: "/ws/stack-a/mintpy/smallbaselineApp.cfg",
        prep_script_path: "/ws/stack-a/prepare_hyp3_for_mintpy.py",
        bperp_file_path: "/ws/stack-a/bperp_file.txt",
        plot_script_path: "/ws/stack-a/plot_baseline_network.py",
        run_script_sh_path: "/ws/stack-a/run_mintpy.sh",
        run_script_ps1_path: "/ws/stack-a/run_mintpy.ps1",
        generated_files: ["smallbaselineApp.cfg"],
      });
      await prepPromise;
    });
    assert.deepEqual(boundCalls, []);
  } finally {
    setIfgManifestTestAdapterForTests(null);
  }
});

test("InsarInversionTab discards stale controller prepareWorkspace when Project B hydrates during initial refreshManifest()", async () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
  let resolveManifests: ((val: unknown) => void) | null = null;
  let prepareCalls = 0;
  const boundCalls: Array<{ stackId?: string | null; workspaceDir?: string | null }> = [];
  const controllerRef: {
    current: {
      prepareWorkspace: (stackId: string) => Promise<void>;
      hydrateWorkspace: (ws: string | null) => Promise<void>;
    } | null;
  } = { current: null };

  setIfgManifestTestAdapterForTests({
    listManifests: async () =>
      new Promise((resolve) => {
        resolveManifests = resolve;
      }) as Promise<never>,
    prepareWorkspace: async (req) => {
      prepareCalls += 1;
      return {
        stack_id: req.stack_id,
        effective_input_dir: "/ws/stack-a",
        workspace_dir: "/ws/stack-a",
        unpacked_pair_count: 2,
        total_pair_count: 2,
        valid_bperp_count: 2,
        cfg_path: "/ws/stack-a/mintpy/smallbaselineApp.cfg",
        prep_script_path: "/ws/stack-a/prepare_hyp3_for_mintpy.py",
        bperp_file_path: "/ws/stack-a/bperp_file.txt",
        plot_script_path: "/ws/stack-a/plot_baseline_network.py",
        run_script_sh_path: "/ws/stack-a/run_mintpy.sh",
        run_script_ps1_path: "/ws/stack-a/run_mintpy.ps1",
        generated_files: ["smallbaselineApp.cfg"],
      };
    },
  });

  setInsarMintpyTestAdapterForTests({
    getRunStatus: async () => {
      throw new Error("no status");
    },
    runPipeline: async () => {
      throw new Error("unused");
    },
    applyCorrections: async () => {
      throw new Error("unused");
    },
    queryResult: async () => {
      throw new Error("unused");
    },
    queryPixel: async () => ({ ok: true, status: "masked_nodata", row: 0, col: 0 }),
    exportResult: async () => ({ ok: true, format: "csv", output_path: "/ws/b.csv", size_bytes: 1 }),
  });

  try {
    render(
      <I18nProvider initialLocale="en">
        <InsarInversionTab
          active
          pageActive
          controlledByParent
          activeSubStep="04"
          onSelectSubStep={() => {}}
          deployment="basic"
          jobs={[]}
          selectedBatchName={null}
          onSelectBatchName={() => {}}
          onOpenRuntimeSettings={() => {}}
          workbenchControllerRef={controllerRef as never}
          onStackOrWorkspaceBound={(b) => {
            boundCalls.push(b);
          }}
          inspectExternalGisOverride={async () => ({
            installed: true,
            conda_environments: [
              { id: "mintpy", name: "mintpy", env_prefix: "/opt/conda/envs/mintpy", geo_packages: ["mintpy"] },
            ],
          })}
        />
      </I18nProvider>,
    );
    await waitFor(() => {
      assert.ok(controllerRef.current !== null);
      assert.ok(resolveManifests !== null);
    });
    // Start controller prepareWorkspace while manifest is NOT yet loaded.
    let prepPromise: Promise<void> | null = null;
    await act(async () => {
      prepPromise = controllerRef.current!.prepareWorkspace("local:stack-a");
    });
    // User switches to Project B (hydrateWorkspace bumps hydrateGenRef + prepareOpRef) BEFORE refreshManifest resolves.
    await act(async () => {
      await controllerRef.current!.hydrateWorkspace("/ws/project-b");
    });
    // Now resolve the initial refreshManifest() with Stack A.
    await act(async () => {
      resolveManifests?.({
        stacks: [
          {
            stack_id: "local:stack-a",
            name: "stack-a",
            source_kind: "local",
            source_deployment: null,
            root_dir: "/ws/stack-a",
            workspace_dir: null,
            product_count: 2,
            ready_product_count: 2,
            missing_path_count: 0,
            incomplete_layer_count: 0,
            corrupt_count: 0,
            total_bytes: 1024,
            has_conncomp_all: true,
            has_lv_phi_any: true,
            epoch_dates: ["20250714", "20250726"],
            crs_epsg: 4326,
            common_bounds: [116.0, 39.0, 117.0, 40.0],
            duplicate_pair_warnings: [],
            job_types: ["INSAR_ISCE_BURST"],
            geometry_status: "ready",
            geometry_detail: null,
            mintpy_ready: true,
            mintpy_blocker: null,
            warnings: [],
            products: [],
          },
        ],
        manifest_path: "/tmp/ifg_product_manifest.v1.json",
        reconciled_hyp3_count: 0,
      });
      await prepPromise;
    });
    // Must NEVER prepare or bind Stack A onto Project B!
    assert.equal(prepareCalls, 0);
    assert.deepEqual(boundCalls, []);
  } finally {
    setInsarMintpyTestAdapterForTests(null);
    setIfgManifestTestAdapterForTests(null);
  }
});

test("InsarInversionTab allows first-time controller prepareWorkspace across null -> Stack A auto-select and clears busy on missing second target", async () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
  let resolveManifests: ((val: unknown) => void) | null = null;
  let resolvePrepA: ((val: unknown) => void) | null = null;
  let prepareCalls = 0;
  const boundCalls: Array<{ stackId?: string | null; workspaceDir?: string | null }> = [];
  const controllerRef: {
    current: { prepareWorkspace: (stackId: string) => Promise<void> } | null;
  } = { current: null };

  setIfgManifestTestAdapterForTests({
    listManifests: async () =>
      new Promise((resolve) => {
        resolveManifests = resolve;
      }) as Promise<never>,
    prepareWorkspace: async () => {
      prepareCalls += 1;
      return new Promise((resolve) => {
        resolvePrepA = resolve;
      }) as Promise<never>;
    },
  });

  function InitialPrepareHarness() {
    const [batch, setBatch] = useState<string | null>(null);
    return (
      <I18nProvider initialLocale="en">
        <InsarInversionTab
          active
          pageActive
          controlledByParent
          activeSubStep="04"
          onSelectSubStep={() => {}}
          deployment="basic"
          jobs={[]}
          selectedBatchName={batch}
          onSelectBatchName={setBatch}
          onOpenRuntimeSettings={() => {}}
          workbenchControllerRef={controllerRef as never}
          onStackOrWorkspaceBound={(b) => {
            boundCalls.push(b);
          }}
          inspectExternalGisOverride={async () => ({
            installed: true,
            conda_environments: [
              { id: "mintpy", name: "mintpy", env_prefix: "/opt/conda/envs/mintpy", geo_packages: ["mintpy"] },
            ],
          })}
        />
      </I18nProvider>
    );
  }

  try {
    const view = render(<InitialPrepareHarness />);
    await waitFor(() => {
      assert.ok(controllerRef.current !== null);
      assert.ok(resolveManifests !== null);
    });
    // Start prepareWorkspace("local:stack-a") while manifest is NOT yet loaded & selectedBatchName=null.
    let prepPromiseA: Promise<void> | null = null;
    await act(async () => {
      prepPromiseA = controllerRef.current!.prepareWorkspace("local:stack-a");
    });
    // Resolve manifest -> triggers Classic auto-select null -> local:stack-a (NO project switch).
    await act(async () => {
      resolveManifests?.({
        stacks: [
          {
            stack_id: "local:stack-a",
            name: "stack-a",
            source_kind: "local",
            source_deployment: null,
            root_dir: "/ws/stack-a",
            workspace_dir: null,
            product_count: 2,
            ready_product_count: 2,
            missing_path_count: 0,
            incomplete_layer_count: 0,
            corrupt_count: 0,
            total_bytes: 1024,
            has_conncomp_all: true,
            has_lv_phi_any: true,
            epoch_dates: ["20250714", "20250726"],
            crs_epsg: 4326,
            common_bounds: [116.0, 39.0, 117.0, 40.0],
            duplicate_pair_warnings: [],
            job_types: ["INSAR_ISCE_BURST"],
            geometry_status: "ready",
            geometry_detail: null,
            mintpy_ready: true,
            mintpy_blocker: null,
            warnings: [],
            products: [],
          },
        ],
        manifest_path: "/tmp/ifg_product_manifest.v1.json",
        reconciled_hyp3_count: 0,
      });
    });
    await waitFor(() => {
      assert.ok(resolvePrepA !== null);
    });
    // Complete prepare A -> MUST SUCCEED (1 prepare / 1 bind)!
    await act(async () => {
      resolvePrepA?.({
        stack_id: "local:stack-a",
        effective_input_dir: "/ws/stack-a",
        workspace_dir: "/ws/stack-a",
        unpacked_pair_count: 2,
        total_pair_count: 2,
        valid_bperp_count: 2,
        cfg_path: "/ws/stack-a/mintpy/smallbaselineApp.cfg",
        prep_script_path: "/ws/stack-a/prepare_hyp3_for_mintpy.py",
        bperp_file_path: "/ws/stack-a/bperp_file.txt",
        plot_script_path: "/ws/stack-a/plot_baseline_network.py",
        run_script_sh_path: "/ws/stack-a/run_mintpy.sh",
        run_script_ps1_path: "/ws/stack-a/run_mintpy.ps1",
        generated_files: ["smallbaselineApp.cfg"],
      });
      await prepPromiseA;
    });
    assert.equal(prepareCalls, 1);
    assert.equal(boundCalls.length, 1);
    assert.equal(boundCalls[0].stackId, "local:stack-a");
    assert.equal(boundCalls[0].workspaceDir, "/ws/stack-a");

    // Verify second prepareWorkspace with missing target while a real prepare is in flight clears preparingWorkspace (never sticks busy).
    resolvePrepA = null;
    let inFlightPrep: Promise<void> | null = null;
    await act(async () => {
      inFlightPrep = controllerRef.current!.prepareWorkspace("local:stack-a");
    });
    await waitFor(() => {
      assert.ok(resolvePrepA !== null);
    });
    await act(async () => {
      await controllerRef.current!.prepareWorkspace("local:does-not-exist");
    });
    const prepBtn = view.queryByTestId("insar-prepare-mintpy-workspace-btn") as HTMLButtonElement | null;
    if (prepBtn) {
      assert.equal(prepBtn.disabled, false);
    }
    await act(async () => {
      resolvePrepA?.({
        stack_id: "local:stack-a",
        effective_input_dir: "/ws/stack-a",
        workspace_dir: "/ws/stack-a",
        unpacked_pair_count: 2,
        total_pair_count: 2,
        valid_bperp_count: 2,
        cfg_path: "/ws/stack-a/mintpy/smallbaselineApp.cfg",
        prep_script_path: "/ws/stack-a/prepare_hyp3_for_mintpy.py",
        bperp_file_path: "/ws/stack-a/bperp_file.txt",
        plot_script_path: "/ws/stack-a/plot_baseline_network.py",
        run_script_sh_path: "/ws/stack-a/run_mintpy.sh",
        run_script_ps1_path: "/ws/stack-a/run_mintpy.ps1",
        generated_files: ["smallbaselineApp.cfg"],
      });
      await inFlightPrep;
    });
    assert.equal(prepareCalls, 2);
    assert.equal(boundCalls.length, 1);
  } finally {
    setIfgManifestTestAdapterForTests(null);
  }
});
