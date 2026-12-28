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
import { setIfgManifestTestAdapterForTests } from "@/shell/api/ifgManifest";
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
    const [fit, setFit] = useState<"linear" | "linear_seasonal">("linear");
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
