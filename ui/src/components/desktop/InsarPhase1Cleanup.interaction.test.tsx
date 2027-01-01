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
import { setHyp3TestAdapter, type Hyp3TestAdapter } from "@/shell/api/hyp3";
import {
  setInsarMintpyTestAdapterForTests,
  type InsarMintpyTestAdapter,
  type InsarModeQualityVerdict,
  type InsarPipelineRunStatus,
} from "@/shell/api/insarMintpy";
import {
  setIfgManifestTestAdapterForTests,
  type IfgManifestTestAdapter,
  type IfgStackSummary,
} from "@/shell/api/ifgManifest";
import { setCurrentLocale } from "@/i18n";
import { MESSAGES } from "../../i18n/locales.ts";
import { InsarInversionTab } from "./InsarInversionTab";
import { InsarProcessingPage } from "./InsarProcessingPage";
import type { ExternalGisInspectReport } from "@/lib/bridge";
import { InsarMapHudAndInspector } from "./InsarMapOverlay";
import type { InsarMapOverlayLayer } from "@/lib/insarMapOverlay";
import { InsarMintpyResultPanel, type MintpyPixelData } from "./InsarMintpyResultPanel";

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

function installInsarAdapters(
  stack: IfgStackSummary,
  modeQuality?: InsarModeQualityVerdict,
  overrides?: {
    hyp3?: Partial<Hyp3TestAdapter>;
    mintpy?: Partial<InsarMintpyTestAdapter>;
    ifg?: Partial<IfgManifestTestAdapter>;
  },
) {
  const baseHyp3: Hyp3TestAdapter = {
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
  };
  setHyp3TestAdapter({ ...baseHyp3, ...(overrides?.hyp3 ?? {}) });
  const baseIfg: IfgManifestTestAdapter = {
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
  };
  setIfgManifestTestAdapterForTests({ ...baseIfg, ...(overrides?.ifg ?? {}) });
  const baseMintpy: InsarMintpyTestAdapter = {
    runPipeline: async (request) => ({
      run_id: "run-phase1",
      workspace_dir: request.workspace_dir,
      mintpy_dir: `${request.workspace_dir}/mintpy`,
      state: "completed",
      stages: [
        { step: "load_data", status: "completed", fingerprint: "f1", duration_ms: 110, skipped_cached: false, finished_at: "2026-12-23T00:00:01Z" },
        { step: "modify_network", status: "completed", fingerprint: "f2", duration_ms: 20, skipped_cached: false, finished_at: "2026-12-23T00:00:02Z" },
        { step: "reference_point", status: "completed", fingerprint: "f3", duration_ms: 30, skipped_cached: false, finished_at: "2026-12-23T00:00:03Z" },
        { step: "correct_unwrap_error", status: "skipped_disabled", fingerprint: "f4", duration_ms: 0, skipped_cached: false, finished_at: "2026-12-23T00:00:04Z" },
        { step: "invert_network", status: "completed", fingerprint: "f5", duration_ms: 210, skipped_cached: false, finished_at: "2026-12-23T00:00:05Z" },
        {
          step: "correct_troposphere",
          status:
            (request.params?.tropo_method ?? request.params?.troposphere ?? "no") === "no"
              ? "skipped_disabled"
              : "completed",
          fingerprint: "f6",
          duration_ms:
            (request.params?.tropo_method ?? request.params?.troposphere ?? "no") === "no"
              ? 0
              : 140,
          skipped_cached: false,
          finished_at: "2026-12-23T00:00:06Z",
        },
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
      dates: [
        "20241030", "20241111", "20241123", "20241205", "20241217",
        "20250122", "20250203", "20250227", "20250311", "20250323", "20250404",
      ],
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
      dates: [
        "20241030", "20241111", "20241123", "20241205", "20241217",
        "20250122", "20250203", "20250227", "20250311", "20250323", "20250404",
      ],
      raw_mm: [0, -0.1, -6.8, -75.1, -20.5, -72.3, -117.0, -132.2, -46.1, -103.5, -135.5],
      corrected_mm: [0, 0.1, -2.7, -4.6, -2.6, -7.0, -8.6, -11.3, 1.0, -5.3, -7.9],
      fitted_mm: [0, -0.8, -1.7, -2.5, -3.4, -4.2, -5.1, -5.9, -6.8, -7.6, -8.5],
    }),
  };
  setInsarMintpyTestAdapterForTests({ ...baseMintpy, ...(overrides?.mintpy ?? {}) });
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
  pageActive = true,
  inspectOverride,
}: {
  initialStep?: "04" | "05";
  withMintpy?: boolean;
  pageActive?: boolean;
  inspectOverride?: () => Promise<ExternalGisInspectReport | null>;
}) {
  const [step, setStep] = React.useState<"03" | "04" | "05">(initialStep);
  return (
    <InsarInversionTab
      active
      pageActive={pageActive}
      controlledByParent
      activeSubStep={step}
      onSelectSubStep={setStep}
      deployment="basic"
      jobs={[]}
      selectedBatchName={null}
      onSelectBatchName={() => {}}
      onOpenRuntimeSettings={() => {}}
      inspectExternalGisOverride={
        inspectOverride ??
        (async () => ({
          installed: true,
          conda_environments: withMintpy
            ? [{ id: "mintpy", name: "mintpy", env_prefix: "/opt/conda/envs/mintpy", geo_packages: ["mintpy"] }]
            : [],
        }))
      }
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
    await waitFor(() => {
      const subtitle = view.getByTestId("titlebar-context-subtitle");
      assert.equal(subtitle.textContent, "InSAR 处理 (Beta)");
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
    assert.equal(steps.length, 8, "Step 04 timeline must expose the real 8 stages");

    for (const key of [
      "workspace_prepare",
      "load_data",
      "modify_network",
      "reference_point",
      "correct_unwrap_error",
      "invert_network",
      "correct_troposphere",
      "post_process",
    ]) {
      assert.ok(view.getByTestId(`insar-pipeline-step-${key}`) !== null, `missing stage ${key}`);
    }
    // Unified default mode matches SOP-03/04 & insar_mintpy.rs ("no").
    assert.ok(
      view.getByTestId("insar-pipeline-step-correct_troposphere").textContent?.includes("已跳过"),
    );

    // Switching mode updates the troposphere stage label.
    fireEvent.click(view.getByTestId("insar-tropo-method-select"));
    fireEvent.click(view.getByRole("option", { name: "GACOS" }));
    await waitFor(() => {
      assert.ok(
        view.getByTestId("insar-pipeline-step-correct_troposphere").textContent?.includes("GACOS"),
      );
    });

    fireEvent.click(view.getByTestId("insar-run-mintpy-pipeline-btn"));
    await waitFor(() => {
      assert.equal(
        view.getByTestId("insar-pipeline-step-workspace_prepare").getAttribute("data-step-state"),
        "completed",
      );
      assert.equal(
        view.getByTestId("insar-pipeline-step-correct_troposphere").getAttribute("data-step-state"),
        "completed",
      );
      assert.ok(
        view.getByTestId("insar-pipeline-step-correct_troposphere").textContent?.includes("GACOS"),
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
      const unwrapStage = view.getByTestId("insar-pipeline-step-correct_unwrap_error");
      assert.equal(unwrapStage.getAttribute("data-step-state"), "skipped");
      assert.ok(unwrapStage.textContent?.includes("已跳过"));
      assert.equal(unwrapStage.textContent?.includes("待执行"), false);
      assert.ok(unwrapStage.querySelector("svg")?.getAttribute("class")?.includes("lucide-minus"));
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

    // X-axis date labels must not collide (11 dates, final 20250404 kept, penultimate 25-03-23 suppressed).
    const xLabels = Array.from(
      view.getByTestId("insar-pixel-timeseries-svg").querySelectorAll("text"),
    )
      .filter((el) => el.getAttribute("y") === "210")
      .map((el) => ({ x: Number(el.getAttribute("x")), text: el.textContent ?? "" }));
    assert.ok(xLabels.some((label) => label.text.includes("25-04-04")));
    assert.equal(xLabels.some((label) => label.text.includes("25-03-23")), false);
    for (let i = 1; i < xLabels.length; i += 1) {
      assert.ok(
        Math.abs(xLabels[i].x - xLabels[i - 1].x) >= 60,
        `x-axis labels ${xLabels[i - 1].text} and ${xLabels[i].text} collide`,
      );
    }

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

const STAGE_KEYS = [
  "workspace_prepare",
  "load_data",
  "modify_network",
  "reference_point",
  "correct_unwrap_error",
  "invert_network",
  "correct_troposphere",
  "post_process",
] as const;

const MINTBY_ENV_REPORT: ExternalGisInspectReport = {
  ok: true,
  platform: "darwin",
  prefs: { custom_paths: {} },
  toolchains: [],
  conda_environments: [
    {
      id: "mintpy",
      name: "mintpy",
      source: "conda",
      env_prefix: "/opt/conda/envs/mintpy",
      python_path: "/opt/conda/envs/mintpy/bin/python",
      python_version: "3.11.8",
      geo_packages: ["mintpy"],
      verified: true,
      detail: "ready",
    },
  ],
} as unknown as ExternalGisInspectReport;

function baseHyp3Jobs(): { basic: any; plus: any } {
  const make = (deployment: "basic" | "plus", id: string, project: string) => ({
    deployment,
    last_synced_at: "2026-12-23T00:00:00Z",
    local_project_name: project,
    job: {
      job_id: id,
      job_type: "INSAR_GAMMA",
      name: project,
      status_code: "SUCCEEDED",
      credit_cost: 10,
      job_parameters: {},
      files: [],
    },
    local_downloads: {},
  });
  return {
    basic: make("basic", "job-basic", "basic-batch"),
    plus: make("plus", "job-plus", "plus-batch"),
  };
}

test("Phase 1 (e): InsarProcessingPage keeps InsarInversionTab mounted across 04 -> 02 -> 04, preserving results, 7-stage state and tropoMethod", async () => {
  installInsarAdapters(PHASE1_STACK, PASS_VERDICT);
  const view = render(
    <InsarProcessingPage
      scenes={[]}
      focusTabRequest={{ tab: "inversion", nonce: 1 }}
      onOpenAccountSettings={() => {}}
      inspectExternalGisOverride={async () => MINTBY_ENV_REPORT}
    />,
  );
  try {
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-module-03-view") !== null);
      assert.ok(view.getByTestId("insar-inversion-batch-batch-phase1") !== null);
    });
    fireEvent.click(view.getByTestId("insar-step03-next-btn"));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-module-04-view") !== null);
      assert.ok(view.getByTestId("insar-tropo-method-select") !== null);
    });
    fireEvent.click(view.getByTestId("insar-tropo-method-select"));
    fireEvent.click(view.getByRole("option", { name: "高程相关经验法" }));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-tropo-method-select").textContent?.includes("高程相关经验法"));
    });
    fireEvent.click(view.getByTestId("insar-run-mintpy-pipeline-btn"));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-step04-completion-summary") !== null);
    });

    // Leave Step 04 for Step 02 (unmounts Step 04 JSX but keeps InsarInversionTab state).
    fireEvent.click(view.getByTestId("insar-compose-subview-jobs"));
    await waitFor(() => {
      assert.ok(view.getByTestId("hyp3-jobs-panel") !== null);
      assert.equal(view.queryByTestId("insar-module-04-view"), null);
    });

    // Return to Step 04: completion summary, 7-stage state and modified tropoMethod survive.
    fireEvent.click(view.getByTestId("insar-module-04-btn"));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-module-04-view") !== null);
      assert.ok(view.getByTestId("insar-step04-completion-summary") !== null);
      assert.ok(view.getByTestId("insar-step04-elapsed").textContent?.includes("总耗时"));
      assert.ok(
        view.getByTestId("insar-step04-completion-summary").querySelector('[data-testid="insar-mode-quality-card"]') !== null,
      );
      for (const key of STAGE_KEYS) {
        assert.equal(
          view.getByTestId(`insar-pipeline-step-${key}`).getAttribute("data-step-state"),
          key === "correct_unwrap_error" ? "skipped" : "completed",
          `stage ${key} should stay ${key === "correct_unwrap_error" ? "skipped" : "completed"} across step switching`,
        );
      }
      assert.ok(
        view.getByTestId("insar-pipeline-step-correct_troposphere").textContent?.includes("高程相关经验法"),
      );
      assert.ok(view.getByTestId("insar-tropo-method-select").textContent?.includes("高程相关经验法"));
    });

    // Results also survive when advancing to Step 05 via the explicit CTA.
    fireEvent.click(view.getByTestId("insar-step04-next-btn"));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-module-05-view") !== null);
      assert.ok(view.getByTestId("insar-mintpy-result-panel") !== null);
    });
  } finally {
    cleanup();
  }
});

test("Phase 1 (f1): tropoMethod=no renders the troposphere stage as 已跳过", async () => {
  installInsarAdapters(PHASE1_STACK, PASS_VERDICT);
  const view = render(renderTab("04"));
  try {
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-tropo-method-select") !== null);
    });
    fireEvent.click(view.getByTestId("insar-tropo-method-select"));
    fireEvent.click(view.getByRole("option", { name: "关闭" }));
    fireEvent.click(view.getByTestId("insar-run-mintpy-pipeline-btn"));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-step04-completion-summary") !== null);
      const troposphere = view.getByTestId("insar-pipeline-step-correct_troposphere");
      assert.equal(troposphere.getAttribute("data-step-state"), "skipped");
      assert.ok(troposphere.textContent?.includes("已跳过"));
    });
  } finally {
    cleanup();
  }
});

test("Phase 1 (f2): mid-stage MintPy failure marks the failed stage failed but keeps Stage 7 pending", async () => {
  installInsarAdapters(PHASE1_STACK, PASS_VERDICT, {
    mintpy: {
      runPipeline: async (request) => ({
        run_id: "run-mid-fail",
        workspace_dir: request.workspace_dir,
        mintpy_dir: `${request.workspace_dir}/mintpy`,
        state: "failed",
        current_step: "load_data",
        stages: [
          {
            step: "load_data",
            status: "failed",
            fingerprint: "f1",
            duration_ms: 12,
            skipped_cached: false,
            finished_at: "2026-12-23T00:00:01Z",
          },
        ],
        cfg_path: `${request.workspace_dir}/mintpy/smallbaselineApp.cfg`,
        updated_at: "2026-12-23T00:00:01Z",
        error: { code: "MINT_LOAD_FAILED", summary: "load_data failed", actionable_fix: "check stack" },
        logs_tail: ["load_data failed"],
      }),
    },
  });
  const view = render(renderTab("04"));
  try {
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-run-mintpy-pipeline-btn") !== null);
    });
    fireEvent.click(view.getByTestId("insar-run-mintpy-pipeline-btn"));
    await waitFor(() => {
      assert.equal(
        view.getByTestId("insar-pipeline-step-load_data").getAttribute("data-step-state"),
        "failed",
      );
      // Stage 8 must stay pending: the run never reached post-processing.
      assert.equal(
        view.getByTestId("insar-pipeline-step-post_process").getAttribute("data-step-state"),
        "pending",
      );
      assert.ok(view.getByTestId("insar-pipeline-state-badge").textContent?.includes("失败"));
      assert.equal(view.queryByTestId("insar-step04-completion-summary"), null);
      assert.ok(view.getByTestId("insar-pipeline-error-alert") !== null);
    });
  } finally {
    cleanup();
  }
});

test("Phase 1 (f3): post-MintPy queryResult failure shows failed, never a fake green completed", async () => {
  installInsarAdapters(PHASE1_STACK, PASS_VERDICT, {
    mintpy: {
      queryResult: async () => {
        throw new Error("queryResult backend timeout");
      },
    },
  });
  const view = render(renderTab("04"));
  try {
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-run-mintpy-pipeline-btn") !== null);
    });
    fireEvent.click(view.getByTestId("insar-run-mintpy-pipeline-btn"));
    await waitFor(() => {
      const badge = view.getByTestId("insar-pipeline-state-badge");
      assert.ok(badge.textContent?.includes("失败"));
      assert.equal(badge.textContent?.includes("已完成"), false);
      assert.equal(
        view.getByTestId("insar-pipeline-step-post_process").getAttribute("data-step-state"),
        "failed",
      );
      assert.equal(
        view.getByTestId("insar-pipeline-step-invert_network").getAttribute("data-step-state"),
        "completed",
      );
      assert.equal(view.queryByTestId("insar-step04-completion-summary"), null);
    });
  } finally {
    cleanup();
  }
});

test("Phase 1 (f4): cancelling a run shows 已取消 on the interrupted stage and never falls back to running", async () => {
  let resolveRun!: (status: InsarPipelineRunStatus) => void;
  let cancelCalls = 0;
  installInsarAdapters(PHASE1_STACK, PASS_VERDICT, {
    mintpy: {
      runPipeline: () =>
        new Promise<InsarPipelineRunStatus>((resolve) => {
          resolveRun = resolve;
        }),
      cancelRun: async () => {
        cancelCalls += 1;
        return true;
      },
    },
  });
  const view = render(renderTab("04"));
  try {
    await waitFor(() => assert.ok(view.getByTestId("insar-run-mintpy-pipeline-btn") !== null));
    fireEvent.click(view.getByTestId("insar-run-mintpy-pipeline-btn"));
    await waitFor(() => {
      assert.equal(typeof resolveRun, "function");
      assert.ok(view.getByTestId("insar-cancel-mintpy-btn") !== null);
    });
    fireEvent.click(view.getByTestId("insar-cancel-mintpy-btn"));
    await waitFor(() => assert.equal(cancelCalls, 1));
    resolveRun({
      run_id: "run-cancelled",
      workspace_dir: "/workspace/batch-phase1",
      mintpy_dir: "/workspace/batch-phase1/mintpy",
      state: "cancelled",
      current_step: "load_data",
      stages: [
        {
          step: "load_data",
          status: "running",
          fingerprint: "f1",
          duration_ms: 0,
          skipped_cached: false,
          finished_at: "2026-12-23T00:00:01Z",
        },
      ],
      cfg_path: "/workspace/batch-phase1/mintpy/smallbaselineApp.cfg",
      updated_at: "2026-12-23T00:00:01Z",
      logs_tail: [],
    });
    await waitFor(() => {
      const badge = view.getByTestId("insar-pipeline-state-badge");
      assert.ok(badge.textContent?.includes("已取消"));
      assert.equal(badge.textContent?.includes("运行中"), false);
      assert.equal(
        view.getByTestId("insar-pipeline-step-load_data").getAttribute("data-step-state"),
        "cancelled",
      );
      assert.equal(
        view.getByTestId("insar-pipeline-step-post_process").getAttribute("data-step-state"),
        "pending",
      );
      assert.equal(view.queryByTestId("insar-step04-completion-summary"), null);
    });
  } finally {
    cleanup();
  }
});

test("Phase 1 (g): Step 02 keeps the single top-bar deployment selector/quota and passes live deployment to Hyp3JobsPanel", async () => {
  const { basic, plus } = baseHyp3Jobs();
  const synced: string[] = [];
  const saved: string[] = [];
  const accountRequests: string[] = [];
  installInsarAdapters(PHASE1_STACK, undefined, {
    hyp3: {
      getState: async () => ({
        earthdata_readiness: "ready",
        prefs: { deployment: "basic", default_output_dir: "/tmp/hyp3" },
        jobs: [basic, plus],
        active_downloads: [],
      }),
      refreshAccountAndCosts: async (dep) => {
        accountRequests.push(dep);
        return {
          user: {
            user_id: `user-${dep}`,
            credits_per_month: 8000,
            remaining_credits: dep === "plus" ? 7000 : 5000,
          },
          costs: {
            rtc_gamma_by_resolution: { "30": 5 },
            insar_gamma_by_looks: { "20x4": 10, "10x2": 15 },
            insar_isce_burst_cost: 1,
            insar_isce_multi_burst_by_looks: {},
          },
          costs_from_server: true,
        };
      },
      savePrefs: async (prefs) => {
        saved.push(prefs.deployment);
        return prefs;
      },
      syncJobs: async (dep) => {
        synced.push(dep);
        return { jobs: dep === "plus" ? [plus] : [basic], truncated: false, synced_at: "2026-12-23T00:00:00Z" };
      },
    },
  });
  const view = render(
    <InsarProcessingPage
      scenes={[]}
      focusTabRequest={{ tab: "compose", composeView: "jobs", nonce: 1 }}
      onOpenAccountSettings={() => {}}
      inspectExternalGisOverride={async () => MINTBY_ENV_REPORT}
    />,
  );
  try {
    await waitFor(() => {
      assert.ok(view.getByTestId("hyp3-jobs-panel") !== null);
      assert.ok(view.getByTestId("hyp3-deployment-select") !== null);
      assert.ok(view.getByTestId("hyp3-credits-badge") !== null);
      assert.ok(view.getByTestId("hyp3-refresh-credits-btn") !== null);
      assert.equal(view.queryByTestId("hyp3-panel-deployment-select"), null);
      assert.ok(view.getByTestId("hyp3-job-card-job-basic") !== null);
    });
    assert.equal(view.queryByTestId("hyp3-job-card-job-plus"), null);

    fireEvent.click(view.getByTestId("hyp3-deployment-select"));
    fireEvent.click(view.getByRole("option", { name: /HyP3\+/ }));
    await waitFor(() => {
      assert.ok(saved.includes("plus"));
      assert.ok(view.getByTestId("hyp3-job-card-job-plus") !== null);
      assert.equal(view.queryByTestId("hyp3-job-card-job-basic"), null);
    });

    // Panel sync actions immediately target the new deployment (no stale prefs.deployment).
    fireEvent.click(view.getByTestId("hyp3-sync-jobs-btn"));
    await waitFor(() => {
      assert.ok(synced.includes("plus"));
      assert.equal(synced.includes("basic"), false);
    });
    await waitFor(() => assert.ok(accountRequests.includes("plus")));
  } finally {
    cleanup();
  }
});

test("Phase 1 (h1): insar-probe-env-btn recovers from the missing-MintPy blocking hint without restart", async () => {
  installInsarAdapters(PHASE1_STACK, PASS_VERDICT);
  let probeCalls = 0;
  const inspectOverride = async (): Promise<ExternalGisInspectReport> => {
    probeCalls += 1;
    if (probeCalls === 1) {
      return { ...MINTBY_ENV_REPORT, conda_environments: [] } as ExternalGisInspectReport;
    }
    return MINTBY_ENV_REPORT;
  };
  const view = render(
    <StatefulPhase1Tab initialStep="04" inspectOverride={inspectOverride} />,
  );
  try {
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-mintpy-blocking-hint") !== null);
      assert.ok(view.getByTestId("insar-probe-env-btn") !== null);
    });
    assert.equal(probeCalls, 1);
    fireEvent.click(view.getByTestId("insar-probe-env-btn"));
    await waitFor(() => {
      assert.equal(probeCalls, 2);
      assert.equal(view.queryByTestId("insar-mintpy-blocking-hint"), null);
    });
  } finally {
    cleanup();
  }
});

test("Phase 1 (h2): returning to #/insar from #/settings re-probes MintPy automatically when it was missing", async () => {
  installInsarAdapters(PHASE1_STACK, PASS_VERDICT);
  let probeCalls = 0;
  const inspectOverride = async (): Promise<ExternalGisInspectReport> => {
    probeCalls += 1;
    if (probeCalls === 1) {
      return { ...MINTBY_ENV_REPORT, conda_environments: [] } as ExternalGisInspectReport;
    }
    return MINTBY_ENV_REPORT;
  };
  const view = render(
    <StatefulPhase1Tab initialStep="04" pageActive={true} inspectOverride={inspectOverride} />,
  );
  try {
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-mintpy-blocking-hint") !== null);
    });
    assert.equal(probeCalls, 1);
    // Page hidden behind #/settings, then re-activated: probe must run again without a restart.
    view.rerender(
      <StatefulPhase1Tab initialStep="04" pageActive={false} inspectOverride={inspectOverride} />,
    );
    view.rerender(
      <StatefulPhase1Tab initialStep="04" pageActive={true} inspectOverride={inspectOverride} />,
    );
    await waitFor(() => {
      assert.equal(probeCalls, 2);
      assert.equal(view.queryByTestId("insar-mintpy-blocking-hint"), null);
    });
  } finally {
    cleanup();
  }
});

test("Phase 1 (i): narrow-viewport compact Agent split does not re-expand the activity rail on entering #/insar", async () => {
  installInertWorkbenchBridge();
  const originalWidth = window.innerWidth;
  Object.defineProperty(window, "innerWidth", { configurable: true, value: 900 });
  try {
    window.history.replaceState({}, "", "/?panel=open#/agent");
    const view = render(<DesktopWorkbench dark={false} onToggleDark={() => {}} />);
    await waitFor(() => {
      const rail = view.container.querySelector("[data-sidebar-state]") as HTMLElement | null;
      assert.ok(rail !== null);
    });
    // Enter #/insar from the compact Agent split.
    await waitFor(() => assert.ok(view.getByTestId("rail-nav-insar") !== null));
    fireEvent.click(view.getByTestId("rail-nav-insar"));
    await waitFor(() => {
      const rail = view.container.querySelector("[data-sidebar-state]") as HTMLElement;
      assert.equal(rail.dataset.sidebarState, "collapsed");
      assert.equal(rail.style.width, "52px");
    });
    cleanup();
  } finally {
    Object.defineProperty(window, "innerWidth", { configurable: true, value: originalWidth });
    window.history.replaceState({}, "", "/");
  }
});

test("Phase 1 (f5): workspace_prepare failure during Run renders Stage 1 failed and the workflow rail shows failed", async () => {
  installInsarAdapters(PHASE1_STACK, PASS_VERDICT, {
    ifg: {
      prepareWorkspace: async () => {
        throw new Error("prepare workspace boom");
      },
    },
  });
  const view = render(
    <InsarProcessingPage
      scenes={[]}
      focusTabRequest={{ tab: "inversion", nonce: 1 }}
      onOpenAccountSettings={() => {}}
      inspectExternalGisOverride={async () => MINTBY_ENV_REPORT}
    />,
  );
  try {
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-module-03-view") !== null);
      assert.ok(view.getByTestId("insar-inversion-batch-batch-phase1") !== null);
    });
    fireEvent.click(view.getByTestId("insar-step03-next-btn"));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-run-mintpy-pipeline-btn") !== null);
    });
    fireEvent.click(view.getByTestId("insar-run-mintpy-pipeline-btn"));
    await waitFor(() => {
      assert.equal(
        view.getByTestId("insar-pipeline-step-workspace_prepare").getAttribute("data-step-state"),
        "failed",
      );
      // Stages 2-7 stay pending; the run never started the MintPy stages.
      for (const key of STAGE_KEYS.slice(1)) {
        assert.equal(
          view.getByTestId(`insar-pipeline-step-${key}`).getAttribute("data-step-state"),
          "pending",
          `stage ${key} must stay pending after workspace_prepare failure`,
        );
      }
      assert.ok(view.getByTestId("insar-pipeline-state-badge").textContent?.includes("失败"));
      // Workflow rail step 04 reflects failed instead of the idle "7 stages · MintPy SBAS" meta.
      assert.ok(view.getByTestId("insar-module-04-btn").textContent?.includes("失败"));
      assert.equal(view.queryByTestId("insar-step04-completion-summary"), null);
    });
  } finally {
    cleanup();
  }
});

test("Phase 1 (h3): multi-Conda machines keep the insar-conda-env-select accessible in Step 04", async () => {
  installInsarAdapters(PHASE1_STACK, PASS_VERDICT);
  const multiEnvReport = {
    ...MINTBY_ENV_REPORT,
    conda_environments: [
      {
        id: "base",
        name: "base",
        source: "conda",
        env_prefix: "/opt/conda/envs/base",
        python_path: "/opt/conda/envs/base/bin/python",
        python_version: "3.11.8",
        geo_packages: ["gdal"],
        verified: true,
        detail: "ready",
      },
      ...(MINTBY_ENV_REPORT.conda_environments ?? []),
    ],
  } as unknown as ExternalGisInspectReport;
  const view = render(
    <StatefulPhase1Tab initialStep="04" inspectOverride={async () => multiEnvReport} />,
  );
  try {
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-conda-env-select") !== null);
    });
    const select = view.getByTestId("insar-conda-env-select");
    assert.ok(select.textContent?.includes("mintpy"));
    fireEvent.click(select);
    fireEvent.click(view.getByRole("option", { name: /^base / }));
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-conda-env-select").textContent?.includes("base"));
    });
  } finally {
    cleanup();
  }
});

test("Phase 1 (j): hidden Step 01/02 mount keeps the real Step 03 stack count instead of (0)", async () => {
  const secondStack: IfgStackSummary = {
    ...PHASE1_STACK,
    stack_id: "stack-phase1-b",
    name: "batch-phase1-b",
  };
  installInsarAdapters(PHASE1_STACK, undefined, {
    ifg: {
      listManifests: async () => ({
        manifest_path: "/tmp/ifg_product_manifest.v1.json",
        reconciled_hyp3_count: 0,
        stacks: [PHASE1_STACK, secondStack],
      }),
    },
  });
  const view = render(
    <InsarProcessingPage
      scenes={[]}
      onOpenAccountSettings={() => {}}
      inspectExternalGisOverride={async () => MINTBY_ENV_REPORT}
    />,
  );
  try {
    // Starts on Step 01 while InsarInversionTab is mounted hidden (manifest not loaded there yet).
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-compose-subview-plan") !== null);
      const step03 = view.getByTestId("insar-module-03-btn");
      assert.ok(
        step03.textContent?.includes("2"),
        `expected Step 03 badge to show 2, got: ${step03.textContent}`,
      );
      assert.equal(step03.textContent?.includes("(2)"), false);
      assert.equal(step03.textContent?.includes("(0)"), false);
      assert.equal(step03.getAttribute("data-active"), "false");
    });

    // Switching to Step 02 keeps the real stack count while the Inversion tab stays hidden.
    fireEvent.click(view.getByTestId("insar-compose-subview-jobs"));
    await waitFor(() => {
      assert.ok(view.getByTestId("hyp3-jobs-panel") !== null);
      const step03 = view.getByTestId("insar-module-03-btn");
      assert.ok(step03.textContent?.includes("2"));
      assert.equal(step03.textContent?.includes("(0)"), false);
    });
  } finally {
    cleanup();
  }
});


test("Phase 1 (f6): correct_troposphere failure attributes failed to Stage 7 while Stage 6 stays completed", async () => {
  const failStages = [
    { step: "load_data", status: "completed", fingerprint: "f1", duration_ms: 110, skipped_cached: false, finished_at: "2026-12-23T00:00:01Z" },
    { step: "modify_network", status: "completed", fingerprint: "f2", duration_ms: 20, skipped_cached: false, finished_at: "2026-12-23T00:00:02Z" },
    { step: "reference_point", status: "completed", fingerprint: "f3", duration_ms: 30, skipped_cached: false, finished_at: "2026-12-23T00:00:03Z" },
    { step: "correct_unwrap_error", status: "skipped_disabled", fingerprint: "f4", duration_ms: 0, skipped_cached: false, finished_at: "2026-12-23T00:00:04Z" },
    { step: "invert_network", status: "completed", fingerprint: "f5", duration_ms: 210, skipped_cached: false, finished_at: "2026-12-23T00:00:05Z" },
  ];
  installInsarAdapters(PHASE1_STACK, PASS_VERDICT, {
    mintpy: {
      runPipeline: async () => {
        throw new Error("MINTPY_TROPO_STAGE_FAILED: timeseries_SET.h5 missing");
      },
      getRunStatus: async (workspaceDir) => ({
        run_id: "run-tropo-fail",
        workspace_dir: workspaceDir,
        mintpy_dir: `${workspaceDir}/mintpy`,
        state: "failed",
        current_step: "correct_troposphere",
        stages: failStages,
        cfg_path: `${workspaceDir}/mintpy/smallbaselineApp.cfg`,
        updated_at: "2026-12-23T00:00:06Z",
        error: {
          code: "MINTPY_TROPO_STAGE_FAILED",
          summary: "correct_troposphere failed",
          actionable_fix: "check troposphere inputs",
        },
        logs_tail: ["correct_troposphere failed"],
      }),
    },
  });
  const view = render(renderTab("04"));
  try {
    await waitFor(() => assert.ok(view.getByTestId("insar-run-mintpy-pipeline-btn") !== null));
    fireEvent.click(view.getByTestId("insar-run-mintpy-pipeline-btn"));
    await waitFor(() => {
      assert.equal(
        view.getByTestId("insar-pipeline-step-invert_network").getAttribute("data-step-state"),
        "completed",
      );
      assert.equal(
        view.getByTestId("insar-pipeline-step-correct_troposphere").getAttribute("data-step-state"),
        "failed",
      );
      assert.ok(view.getByTestId("insar-pipeline-step-correct_unwrap_error").textContent?.includes("已跳过"));
      assert.ok(view.getByTestId("insar-pipeline-state-badge").textContent?.includes("失败"));
      assert.equal(view.queryByTestId("insar-step04-completion-summary"), null);
    });
  } finally {
    cleanup();
  }
});

test("R2 P1-3: InsarMintpyResultPanel renders localized Unknown (not recorded) when executed troposphere mode is missing", () => {
  setCurrentLocale("zh-CN");
  const view = render(
    React.createElement(InsarMintpyResultPanel, {
      workspaceDir: "/tmp/mintpy_unknown_tropo",
      overview: {
        preview_png_data_url: "data:image/png;base64,AAAA",
        shape: [10, 10],
        dates: ["20240101", "20240201"],
        provenance: {},
        stats: { min_mm_yr: -5, max_mm_yr: 5, p98_abs_mm_yr: 5 },
      },
      pixelData: null,
      correctionsReport: null,
      weatherReport: null,
      queryingPixel: false,
      applyingCorrections: false,
      applyCorrectionsDisabled: true,
      checkingWeather: false,
      exportingFormat: null,
      deramp: "linear",
      troposphere: "height_correlation",
      troposphereLocked: true,
      troposphereUnknown: true,
      topographicResidual: true,
      tempCohThreshold: "0.7",
      referenceLalo: "",
      referenceDate: "",
      fitModel: "linear",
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
    }),
  );
  try {
    const tropoSelect = view.getByTestId("insar-tropo-select") as HTMLButtonElement;
    assert.equal(tropoSelect.disabled, true);
    assert.ok(tropoSelect.textContent?.includes("未知（未记录）"), tropoSelect.textContent ?? "");
    assert.equal(tropoSelect.textContent?.includes("高程相关"), false);
    const lockedHint = view.getByTestId("insar-tropo-locked-hint");
    assert.ok(lockedHint.textContent?.includes("未记录已执行的对流层改正模式"), lockedHint.textContent ?? "");
    assert.equal((view.getByTestId("insar-apply-corrections-btn") as HTMLButtonElement).disabled, true);
  } finally {
    view.unmount();
    cleanup();
  }
});
