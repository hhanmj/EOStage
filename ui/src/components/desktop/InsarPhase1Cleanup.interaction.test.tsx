import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { readFileSync } from "node:fs";
import { registerHooks } from "node:module";
import { fileURLToPath } from "node:url";
import { transformSync } from "esbuild";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { waitFor } from "@testing-library/react";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
} from "@/lib/desktopShellBridge";
import { createWorkbenchTestDesktopShellBridge } from "../../test-utils/workbenchDesktopBridge";
import { setHyp3TestAdapter } from "@/shell/api/hyp3";
import {
  setInsarMintpyTestAdapterForTests,
  type InsarModeQualityVerdict,
} from "@/shell/api/insarMintpy";
import {
  setIfgManifestTestAdapterForTests,
  type IfgStackSummary,
} from "@/shell/api/ifgManifest";
import { setCurrentLocale } from "@/i18n";
import { MESSAGES } from "../../i18n/locales.ts";
import { InsarInversionTab } from "./InsarInversionTab";
import { InsarMapHudAndInspector } from "./InsarMapOverlay";
import type { InsarMapOverlayLayer } from "@/lib/insarMapOverlay";
import type { MintpyPixelData } from "./InsarMintpyResultPanel";

// DesktopWorkbench is imported through the same scoped-hook loader used by the
// other workbench interaction suites so `import.meta.env` exists in Node.
const scopedSource = (url: string) =>
  `import.meta.env ??= { DEV: true };\n${readFileSync(fileURLToPath(url), "utf8")}`;
const hooks = registerHooks({
  load(url, context, nextLoad) {
    if (url.endsWith("/DesktopWorkbench.tsx") || url.endsWith("/DesktopAgentWorkbench.tsx")) {
      return {
        format: "module",
        shortCircuit: true,
        source: transformSync(scopedSource(url), { loader: "tsx", format: "esm" }).code,
      };
    }
    return nextLoad(url, context);
  },
});
const { DesktopWorkbench } = await import("./DesktopWorkbench");
hooks.deregister();

test.afterEach(() => {
  cleanup();
  clearTestDesktopShellBridge();
  setHyp3TestAdapter(null);
  setInsarMintpyTestAdapterForTests(null);
  setIfgManifestTestAdapterForTests(null);
  setCurrentLocale("zh-CN");
  window.localStorage.clear();
  window.sessionStorage.clear();
  window.location.hash = "";
});

function installInertWorkbenchBridge() {
  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    kind: "tauri",
    application: {
      ...base.application,
      getWorkingAoi: async () => ({
        source_kind: "drawn",
        geometry: { type: "Polygon", coordinates: [] },
        bbox: { west: 120, south: 30, east: 121, north: 31 },
        crs: "EPSG:4326",
        display_name: "Test AOI",
      }),
      getSarDownloadPolicySettings: async () => ({
        mode: "manual",
        max_concurrent_items: 3,
        organize_by_product: true,
        default_output_root: "D:\\EOStage\\default",
      }),
      unified: {
        ...base.application.unified,
        listSources: async () => [],
        sourceViews: async () => [],
      },
    },
  });
}

function installInsarAdapters(stack: IfgStackSummary, modeQuality?: InsarModeQualityVerdict) {
  setHyp3TestAdapter({
    getState: async () => ({
      earthdata_readiness: "ready",
      prefs: {
        deployment: "basic",
        default_output_dir: "/tmp/hyp3",
        anonymize_remote_job_name: true,
        auto_download_succeeded: false,
      },
      jobs: [],
      active_downloads: [],
    }),
    refreshAccountAndCosts: async () => ({
      user: { user_id: "phase1-user", credits_per_month: 8000, remaining_credits: 5000 },
      costs: {
        rtc_gamma_by_resolution: { "30": 5 },
        insar_gamma_by_looks: { "20x4": 10, "10x2": 15 },
        insar_isce_burst_cost: 1,
        insar_isce_multi_burst_by_looks: {},
      },
      costs_from_server: true,
    }),
  });
  setIfgManifestTestAdapterForTests({
    listManifests: async () => ({
      manifest_path: "/tmp/ifg_product_manifest.v1.json",
      reconciled_hyp3_count: 0,
      stacks: [stack],
    }),
    prepareWorkspace: async (request) => ({
      stack_id: request.stack_id,
      effective_input_dir: "/data/batch-phase1",
      workspace_dir: request.workspace_dir || "/workspace/batch-phase1",
      unpacked_pair_count: 1,
      total_pair_count: 1,
      valid_bperp_count: 1,
      cfg_path: "/workspace/batch-phase1/smallbaselineApp.cfg",
      prep_script_path: "/workspace/batch-phase1/prepare_hyp3_for_mintpy.py",
      bperp_file_path: "/workspace/batch-phase1/bperp_file.txt",
      plot_script_path: "/workspace/batch-phase1/plot_baseline_network.py",
      run_script_sh_path: "/workspace/batch-phase1/run_mintpy.sh",
      run_script_ps1_path: "/workspace/batch-phase1/run_mintpy.ps1",
      generated_files: ["smallbaselineApp.cfg"],
      warnings: [],
    }),
  });
  setInsarMintpyTestAdapterForTests({
    runPipeline: async (request) => ({
      run_id: "run-phase1",
      workspace_dir: request.workspace_dir,
      mintpy_dir: `${request.workspace_dir}/mintpy`,
      state: "completed",
      stages: [
        { step: "load_data", status: "completed", fingerprint: "f1", duration_ms: 110, skipped_cached: false, finished_at: "2026-12-23T00:00:01Z" },
        { step: "modify_network", status: "completed", fingerprint: "f2", duration_ms: 20, skipped_cached: false, finished_at: "2026-12-23T00:00:02Z" },
        { step: "reference_point", status: "completed", fingerprint: "f3", duration_ms: 30, skipped_cached: false, finished_at: "2026-12-23T00:00:03Z" },
        { step: "correct_unwrap_error", status: "completed", fingerprint: "f4", duration_ms: 40, skipped_cached: false, finished_at: "2026-12-23T00:00:04Z" },
        { step: "invert_network", status: "completed", fingerprint: "f5", duration_ms: 210, skipped_cached: false, finished_at: "2026-12-23T00:00:05Z" },
      ],
      cfg_path: `${request.workspace_dir}/mintpy/smallbaselineApp.cfg`,
      updated_at: "2026-12-23T00:00:05Z",
      logs_tail: ["invert_network completed"],
    }),
    applyCorrections: async (request) => ({
      ok: true,
      deramp: request.deramp ?? "linear",
      troposphere: request.troposphere ?? "no",
      rms_before_mean_mm: 4.2,
      rms_after_mean_mm: 2.8,
      mode_quality: modeQuality ?? null,
      warnings: [],
    }),
    queryResult: async () => ({
      ok: true,
      preview_png_data_url: "data:image/png;base64,iVBORw0KGgo=",
      shape: [40, 50],
      crs_epsg: 32650,
      bounds_latlon: [31.7, 117.1, 31.95, 117.4],
      dates: ["20261019", "20261031", "20261112"],
      stats: { min_mm_yr: -8.1, max_mm_yr: 5.2, mean_mm_yr: -0.6, p98_abs_mm_yr: 7.4 },
      mode_quality: modeQuality ?? null,
    }),
    queryPixel: async (request) => ({
      ok: true,
      status: "ok",
      row: request.row ?? 20,
      col: request.col ?? 25,
      lat: 31.86,
      lon: 117.28,
      reference_date: "20261019",
      velocity_mm_yr: -4.2,
      temporal_coherence: 0.93,
      fit_rms_mm: 1.1,
      dates: ["20261019", "20261031", "20261112"],
      raw_mm: [0, -1.8, -3.6],
      corrected_mm: [0, -1.5, -3.2],
      fitted_mm: [0, -1.6, -3.1],
    }),
  });
}

test("Phase 1 (d): Step 04 replaces the duplicate runtime strip with one compact MintPy blocking hint above Run", async () => {
  installInsarAdapters(PHASE1_STACK);
  const view = render(<StatefulPhase1Tab initialStep="04" withMintpy={false} />);
  try {
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-run-mintpy-pipeline-btn") !== null);
      // The duplicate runtime strip is gone; only the compact inline blocking hint remains above Run.
      assert.equal(view.queryByTestId("insar-runtime-status-strip"), null);
      assert.ok(view.getByTestId("insar-mintpy-blocking-hint") !== null);
      assert.ok(view.getByTestId("insar-mintpy-blocking-hint").textContent?.includes("未检测到 MintPy 环境"));
    });
  } finally {
    cleanup();
  }
});

const PHASE1_STACK: IfgStackSummary = {
  stack_id: "stack-phase1",
  name: "batch-phase1",
  source_kind: "hyp3",
  source_deployment: "basic",
  root_dir: "/data/batch-phase1",
  workspace_dir: null,
  product_count: 1,
  ready_product_count: 1,
  missing_path_count: 0,
  incomplete_layer_count: 0,
  corrupt_count: 0,
  total_bytes: 1024,
  has_conncomp_all: true,
  has_lv_phi_any: false,
  epoch_dates: ["20261019", "20261031"],
  duplicate_pair_warnings: [],
  job_types: ["INSAR_ISCE_BURST"],
  geometry_status: "ready",
  geometry_detail: null,
  crs_epsg: 32650,
  common_bounds: [500000, 4200000, 500100, 4200100],
  needs_clip_align: false,
  mintpy_ready: true,
  warnings: [],
  products: [],
  created_at: "2026-10-19T00:00:00Z",
  updated_at: "2026-10-19T00:00:00Z",
};

const PASS_VERDICT: InsarModeQualityVerdict = {
  contract_version: 2,
  schema_version: 2,
  base_mode: "no",
  corrected_mode: "height_correlation",
  mode: "height_correlation",
  comparison_scope: "no_vs_corrected_mintpy_products",
  status: "PASS",
  verdict_id: "b".repeat(64),
  provenance: {
    base_mode: "no",
    corrected_mode: "height_correlation",
    base_observed_modes: ["no"],
    corrected_observed_modes: ["height_correlation"],
    corrected_inputs_distinct: true,
    base_timeseries_mode: "no",
    base_velocity_mode: "no",
    corrected_timeseries_mode: "height_correlation",
    corrected_velocity_mode: "height_correlation",
  },
  reasons: [],
  metrics: {
    stable_rms: {
      pixel_count: 200,
      no_median_mm: 3.0,
      corrected_median_mm: 2.9,
      no_p95_mm: 6.0,
      corrected_p95_mm: 5.8,
      median_ratio: 0.97,
      p95_ratio: 0.97,
    },
    dem_correlation: { no: 0.4, corrected: 0.03, signed_delta: -0.37, magnitude_delta: -0.37, absolute_change: 0.37 },
    valid_pixels: { no: 1000, corrected: 999, retention_ratio: 0.999 },
    high_signal_retention: {
      verification_status: "VERIFIED",
      method: "provided_fault_or_high_signal_mask",
      paired_pixel_count: 1000,
      pixel_count: 40,
      retention_ratio: 1.0,
      field_correlation: 0.96,
    },
  },
  thresholds: {},
  inputs: {},
};

function StatefulPhase1Tab({
  initialStep = "04",
  withMintpy = true,
}: {
  initialStep?: "04" | "05";
  withMintpy?: boolean;
}) {
  const [step, setStep] = React.useState<"03" | "04" | "05">(initialStep);
  return (
    <InsarInversionTab
      active
      controlledByParent
      activeSubStep={step}
      onSelectSubStep={setStep}
      deployment="basic"
      jobs={[]}
      selectedBatchName={null}
      onSelectBatchName={() => {}}
      inspectExternalGisOverride={async () => ({
        installed: true,
        conda_environments: withMintpy
          ? [{ id: "mintpy", name: "mintpy", env_prefix: "/opt/conda/envs/mintpy", geo_packages: ["mintpy"] }]
          : [],
      })}
    />
  );
}

function renderTab(initialStep: "04" | "05" = "04") {
  return <StatefulPhase1Tab initialStep={initialStep} />;
}

test("Phase 1 (a): entering #/insar auto-collapses DesktopActivityRail and keeps manual toggle working", async () => {
  installInertWorkbenchBridge();
  window.location.hash = "#/insar";

  const view = render(<DesktopWorkbench dark={false} onToggleDark={() => {}} />);
  try {
    await waitFor(() => {
      const rail = view.container.querySelector("[data-sidebar-state]") as HTMLElement | null;
      assert.ok(rail, "activity rail should render");
      assert.equal(rail.dataset.sidebarState, "collapsed");
      assert.equal(rail.style.width, "52px");
    });

    // Manual toggle still expands the rail inside #/insar without persisting an auto-collapse override.
    await waitFor(() => {
      assert.ok(view.getByLabelText("展开侧栏") !== null);
    });
    fireEvent.click(view.getByLabelText("展开侧栏"));
    await waitFor(() => {
      const rail = view.container.querySelector("[data-sidebar-state]") as HTMLElement;
      assert.equal(rail.dataset.sidebarState, "expanded");
    });
    assert.equal(window.localStorage.getItem("eostage.shell.sidebarExpanded"), null);

    // Leaving to another route restores the preferred state; re-entering #/insar collapses again.
    fireEvent.click(view.getByTestId("rail-nav-downloads"));
    await waitFor(() => {
      const rail = view.container.querySelector("[data-sidebar-state]") as HTMLElement;
      assert.equal(rail.dataset.sidebarState, "expanded");
    });
    fireEvent.click(view.getByTestId("rail-nav-insar"));
    await waitFor(() => {
      const rail = view.container.querySelector("[data-sidebar-state]") as HTMLElement;
      assert.equal(rail.dataset.sidebarState, "collapsed");
      assert.equal(rail.style.width, "52px");
    });
  } finally {
    cleanup();
  }
});

test("Phase 1 (b): Step 04 shows the honest 7-stage timeline with troposphere mode and stays on Step 04 with CTA after completion", async () => {
  installInsarAdapters(PHASE1_STACK, PASS_VERDICT);

  const view = render(renderTab("04"));
  try {
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-pipeline-vertical-steps") !== null);
    });
    const steps = Array.from(
      view.getByTestId("insar-pipeline-vertical-steps").querySelectorAll("li"),
    );
    assert.equal(steps.length, 7, "Step 04 timeline must expose the real 7 stages");

    for (const key of [
      "workspace_prepare",
      "load_data",
      "modify_network",
      "reference_point",
      "correct_unwrap_error",
      "invert_network",
      "troposphere_corrections",
    ]) {
      assert.ok(view.getByTestId(`insar-pipeline-step-${key}`) !== null, `missing stage ${key}`);
    }
    // Default mode is PyAPS/ERA5 and the troposphere stage label shows it dynamically.
    assert.ok(
      view.getByTestId("insar-pipeline-step-troposphere_corrections").textContent?.includes("PyAPS · ERA5"),
    );

    // Switching mode updates the troposphere stage label.
    fireEvent.click(view.getByTestId("insar-tropo-method-select"));
    fireEvent.click(view.getByRole("option", { name: "GACOS" }));
    await waitFor(() => {
      assert.ok(
        view.getByTestId("insar-pipeline-step-troposphere_corrections").textContent?.includes("GACOS"),
      );
    });

    fireEvent.click(view.getByTestId("insar-run-mintpy-pipeline-btn"));
    await waitFor(() => {
      assert.equal(
        view.getByTestId("insar-pipeline-step-workspace_prepare").getAttribute("data-step-state"),
        "completed",
      );
      assert.equal(
        view.getByTestId("insar-pipeline-step-troposphere_corrections").getAttribute("data-step-state"),
        "completed",
      );
      assert.ok(
        view.getByTestId("insar-pipeline-step-troposphere_corrections").textContent?.includes("GACOS"),
      );
      // Stay on Step 04: no forced auto-jump; concise quality summary + elapsed + primary CTA.
      assert.ok(view.getByTestId("insar-module-04-view") !== null);
      assert.equal(view.queryByTestId("insar-module-05-view"), null);
      const summary = view.getByTestId("insar-step04-completion-summary");
      assert.ok(summary.textContent?.includes("反演已完成"));
      assert.ok(view.getByTestId("insar-step04-elapsed").textContent?.includes("总耗时"));
      assert.ok(summary.querySelector('[data-testid="insar-mode-quality-card"]') !== null);
      const cta = view.getByTestId("insar-step04-next-btn");
      assert.ok(cta.textContent?.includes("查看形变分析（步骤 05）"));
    });

    // The CTA advances to Step 05.
    fireEvent.click(view.getByTestId("insar-step04-next-btn"));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-module-05-view") !== null);
      assert.ok(view.getByTestId("insar-mintpy-result-panel") !== null);
    });
  } finally {
    cleanup();
  }
});

test("Phase 1 (c): Step 05 / InsarMapOverlay render localized scientific labels and the locked troposphere jump-to-Step-04 link", async () => {
  installInsarAdapters(PHASE1_STACK, PASS_VERDICT);

  const view = render(renderTab("04"));
  try {
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-run-mintpy-pipeline-btn") !== null);
    });
    fireEvent.click(view.getByTestId("insar-tropo-method-select"));
    fireEvent.click(view.getByRole("option", { name: "高程相关经验法" }));
    fireEvent.click(view.getByTestId("insar-run-mintpy-pipeline-btn"));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-step04-next-btn") !== null);
    });
    fireEvent.click(view.getByTestId("insar-step04-next-btn"));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-mintpy-result-panel") !== null);
    });

    // Localized KPI / stats / deramp labels in Step 05 (no raw developer English keys).
    const panel = view.getByTestId("insar-mintpy-result-panel");
    assert.ok(panel.textContent?.includes("LOS 形变速率 (mm/yr)"));
    assert.ok(panel.textContent?.includes("时间相干性"));
    assert.ok(panel.textContent?.includes("拟合残差 (RMS)"));
    assert.ok(panel.textContent?.includes("像元行列号"));
    assert.ok(panel.textContent?.includes("相位去趋势"));
    assert.equal(panel.textContent?.includes("row / col"), false);
    assert.equal(panel.textContent?.includes("LOS Velocity"), false);
    assert.equal(panel.textContent?.includes("Temp. Coh"), false);
    assert.equal(panel.textContent?.includes("Fit RMS"), false);

    // Locked troposphere selector shows the localized note + quick jump back to Step 04.
    assert.equal((view.getByTestId("insar-tropo-select") as HTMLButtonElement).disabled, true);
    const lockedHint = view.getByTestId("insar-tropo-locked-hint");
    assert.ok(lockedHint.textContent?.includes("对流层改正已固化在反演结果中"));
    assert.ok(lockedHint.textContent?.includes("步骤 04"));
    fireEvent.click(view.getByTestId("insar-tropo-jump-step04-btn"));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-module-04-view") !== null);
      assert.equal(view.queryByTestId("insar-module-05-view"), null);
    });
  } finally {
    cleanup();
  }

  // InsarMapOverlay HUD uses the same localized scientific labels.
  setCurrentLocale("zh-CN");
  const layer: InsarMapOverlayLayer = {
    id: "insar-vel:phase1:abc",
    stackId: "hyp3:basic:batch-phase1",
    title: "batch-phase1",
    workspaceDir: "/tmp/mintpy_phase1",
    condaEnvPath: null,
    pngDataUrl: "data:image/png;base64,AAAA",
    boundsWgs84: { south: 31.6, west: 117.0, north: 32.0, east: 117.5 },
    nativeCrsEpsg: 32650,
    overlayCrs: "EPSG:3857",
    alignmentMode: "gdal_warp_epsg3857",
    alignmentError: { rms_m: 14.2, max_m: 29.8, pixel_size_m: 80, control_point_count: 25, roundtrip_exact_count: 25 },
    visible: true,
    opacity: 0.85,
    unit: "mm/yr",
    p98AbsMmYr: 45.0,
    minMmYr: -42.0,
    maxMmYr: 39.0,
    meanMmYr: 0.0,
    validPixelCount: 50000,
    referenceLat: 31.82,
    referenceLon: 117.22,
    referenceDate: "20261019",
    dates: ["20261019", "20261031", "20261112"],
    provenance: {
      stackName: "batch-phase1",
      sourceKind: "hyp3",
      engine: "MintPy",
      engineVersion: "1.6.4",
      gdalVersion: "3.12.3",
      algorithm: "SBAS",
      deramp: "linear",
      troposphere: "height_correlation",
      topographicResidual: "true",
      activeVelocityFile: "velocity_corrected.h5",
      timeseriesBaseSha8: "3d4a1f74",
      createdAt: "2026-12-23T00:00:00Z",
    },
  };
  const pixel: MintpyPixelData = {
    status: "ok",
    row: 120,
    col: 240,
    lat: 31.82,
    lon: 117.22,
    reference_date: "20261019",
    velocity_mm_yr: -2.5,
    velocity_std_mm_yr: 0.4,
    temporal_coherence: 0.91,
    dem_height_m: 42.5,
    fit_model: "linear",
    fit_rms_mm: 0.8,
    dates: ["20261019", "20261031", "20261112"],
    raw_mm: [0, -1, -2],
    corrected_mm: [0, -0.8, -1.6],
    fitted_mm: [0, -0.85, -1.6],
    residual_mm: [0, 0.05, 0.0],
  };
  const overlay = render(
    <InsarMapHudAndInspector
      layer={layer}
      providerCrs="WGS84"
      inspectMode="query"
      pixelData={pixel}
      queryingPixel={false}
      inspectError={null}
      compareReferenceLalo={null}
      fitModel="linear"
      applyingFullRef={false}
    />,
  );
  try {
    const text = overlay.container.textContent ?? "";
    assert.ok(text.includes("LOS 形变速率 (mm/yr)"));
    assert.ok(text.includes("时间相干性"));
    assert.ok(text.includes("拟合残差 (RMS)"));
    assert.ok(text.includes("纬度 / 经度 · 像元"));
    assert.equal(text.includes("LOS Velocity"), false);
    assert.equal(text.includes("Temp. Coh"), false);
    assert.equal(text.includes("Lat / Lon · Pixel"), false);
    assert.equal(text.includes("row/col"), false);
  } finally {
    overlay.unmount();
  }

  // English and Japanese translations exist for the same scientific labels.
  assert.equal(MESSAGES.en.panels.hyp3.kpiLosVelocity, "LOS Velocity (mm/yr)");
  assert.equal(MESSAGES.en.panels.hyp3.kpiTemporalCoherence, "Temporal Coherence");
  assert.equal(MESSAGES.en.panels.hyp3.kpiFitRms, "Fit RMS");
  assert.equal(MESSAGES.en.panels.hyp3.inversionDerampLabel, "Phase Deramp");
  assert.equal(MESSAGES.ja.panels.hyp3.kpiLosVelocity, "LOS 変位速度 (mm/yr)");
  assert.equal(MESSAGES.ja.panels.hyp3.kpiTemporalCoherence, "時間コヒーレンス");
  assert.equal(MESSAGES.ja.panels.hyp3.kpiFitRms, "フィット残差 (RMS)");
  assert.equal(MESSAGES.ja.panels.hyp3.inversionDerampLabel, "位相デトレンド");
});
