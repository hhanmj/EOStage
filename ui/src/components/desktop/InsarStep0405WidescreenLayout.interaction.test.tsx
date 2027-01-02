import "@/test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render, waitFor } from "@testing-library/react";
import { I18nProvider } from "@/i18n";
import { INSAR_STUDY_AREA_PRESETS_FALLBACK } from "@/lib/insarEmpiricalPresets";
import {
  setIfgManifestTestAdapterForTests,
  type IfgStackSummary,
} from "@/shell/api/ifgManifest";
import {
  setInsarMintpyTestAdapterForTests,
  type InsarModeQualityVerdict,
} from "@/shell/api/insarMintpy";
import type { Hyp3DinsarPairResult } from "@/shell/api/insarDinsar";
import { InsarStudyAreaPresetSelector } from "./InsarStudyAreaPresetSelector";
import { InsarModeQualityCard } from "./InsarModeQualityCard";
import { InsarMintpyResultPanel, type MintpyOverviewData } from "./InsarMintpyResultPanel";
import { InsarInversionTab } from "./InsarInversionTab";
import { InsarWorkflowStepper } from "./InsarWorkflowStepper";
import { InsarAssistantDrawer, type InsarAssistantBridgeSlice } from "./InsarAssistantDrawer";
import type { AgentInsarLiveContextSnapshot } from "@/lib/generated/v3-contracts";

test.afterEach(() => {
  cleanup();
  setIfgManifestTestAdapterForTests(null);
  setInsarMintpyTestAdapterForTests(null);
});

const SAMPLE_OVERVIEW: MintpyOverviewData = {
  preview_png_data_url: "data:image/png;base64,iVBORw0KGgo=",
  shape: [120, 160],
  crs_epsg: 32614,
  dates: ["20240101", "20240113", "20240125"],
  unit: "mm/yr",
  colormap: "roma",
  reference_date: "20240101",
  stats: {
    min_mm_yr: -85.2,
    max_mm_yr: 18.4,
    mean_mm_yr: -4.1,
    p98_abs_mm_yr: 60,
    display_vabs_mm_yr: 60,
    stretch_mode: "auto",
    valid_sampled_pixels: 4200,
    full_valid_pixels: 123456,
  },
};

const SAMPLE_VERDICT: InsarModeQualityVerdict = {
  schema_version: 1,
  verdict_id: "verdict-layout-01",
  mode: "linear+pyaps",
  base_mode: "no",
  corrected_mode: "pyaps",
  status: "PASS",
  reasons: [],
  metrics: {
    stable_rms: {
      pixel_count: 5000,
      no_median_mm: 2.1,
      corrected_median_mm: 1.4,
      no_p95_mm: 4.5,
      corrected_p95_mm: 3.1,
      median_ratio: 0.67,
      p95_ratio: 0.69,
    },
    dem_correlation: {
      no: 0.312,
      corrected: 0.084,
      magnitude_delta: -0.228,
      corrected_abs: 0.084,
    },
    valid_pixels: {
      no: 123456,
      corrected: 120000,
      retention_ratio: 0.972,
    },
    high_signal_retention: {
      verification_status: "VERIFIED",
      pixel_count: 850,
      retention_ratio: 0.96,
      correlation: 0.99,
    },
  },
};

const SAMPLE_DINSAR_PAIR: Hyp3DinsarPairResult = {
  pair_id: "S1_20250101_20250113",
  source_path: "/tmp/hyp3/pair",
  reference_date: "2025-01-01",
  secondary_date: "2025-01-13",
  pass_direction: "ASCENDING",
  baseline_m: 42.5,
  reference_lat: 19.432,
  reference_lon: -99.133,
  bounds_latlon: [19.0, -99.6, 19.9, -98.7],
  overlay_png_path: "/tmp/hyp3/pair/overlay.png",
  overlay_data_url: "data:image/png;base64,iVBORw0KGgo=",
  stats: {
    min_mm: -45.2,
    max_mm: 18.7,
    p98_mm: 32.1,
    median_coherence: 0.684,
  },
} as Hyp3DinsarPairResult;

const SAMPLE_STACK: IfgStackSummary = {
  stack_id: "stack-layout-01",
  name: "Mexico-SBAS-Test",
  source_kind: "hyp3",
  source_deployment: "basic",
  root_dir: "/tmp/stacks/mexico",
  workspace_dir: "/tmp/ws/mexico",
  product_count: 3,
  ready_product_count: 3,
  missing_path_count: 0,
  incomplete_layer_count: 0,
  corrupt_count: 0,
  total_bytes: 1024 * 1024,
  has_conncomp_all: true,
  has_lv_phi_any: false,
  epoch_dates: ["20240101", "20240113", "20240125"],
  duplicate_pair_warnings: [],
  job_types: ["INSAR_GAMMA"],
  geometry_status: "aligned",
  geometry_detail: null,
  crs_epsg: 32614,
  common_bounds: null,
  needs_clip_align: false,
  mintpy_ready: true,
  warnings: [],
  products: [],
  created_at: "",
  updated_at: "",
};

function hasClasses(el: Element, tokens: readonly string[]): boolean {
  const cls = el.className.split(/\s+/);
  return tokens.every((tok) => cls.includes(tok));
}

test("Step 04 preset selector uses 3-col presets, 2-col validity boundaries with odd-tail span, and custom accessible checkboxes", () => {
  const tidesChanges: boolean[] = [];
  const topoChanges: boolean[] = [];
  const view = render(
    <I18nProvider initialLocale="zh-CN">
      <InsarStudyAreaPresetSelector
        presets={INSAR_STUDY_AREA_PRESETS_FALLBACK}
        selectedPresetId="urban_subsidence"
        onSelectPreset={() => {}}
        solidEarthTides={false}
        onChangeSolidEarthTides={(v) => tidesChanges.push(v)}
        deramp="linear"
        onChangeDeramp={() => {}}
        topographicResidual={true}
        onChangeTopographicResidual={(v) => topoChanges.push(v)}
        stepFuncDate=""
        onChangeStepFuncDate={() => {}}
        tropoMethod="pyaps"
        unwrapErrorMethod="no"
        coherenceThreshold={0.45}
      />
    </I18nProvider>,
  );

  const presetBtn = view.getByTestId("insar-preset-btn-urban_subsidence");
  const presetGroup = presetBtn.parentElement;
  assert.ok(presetGroup !== null);
  assert.ok(
    hasClasses(presetGroup, ["grid", "grid-cols-2", "sm:grid-cols-3", "gap-2"]),
    `expected 3-col responsive preset grid, got: ${presetGroup.className}`,
  );

  const boundariesSection = view.getByTestId("insar-preset-validity-boundaries");
  const boundaryGrid = boundariesSection.querySelector(".grid");
  assert.ok(boundaryGrid !== null);
  assert.ok(
    hasClasses(boundaryGrid, ["grid", "grid-cols-1", "sm:grid-cols-2", "gap-2"]),
    `expected 2-col validity boundary grid, got: ${boundaryGrid.className}`,
  );
  // urban_subsidence has 3 validity boundaries; the trailing odd card spans full 2 columns.
  assert.equal(boundaryGrid.children.length, 3);
  assert.ok(hasClasses(boundaryGrid.children[2], ["sm:col-span-2"]));

  const derampSelect = view.getByTestId("insar-deramp-select");
  const solidTidesToggle = view.getByTestId("insar-solid-earth-tides-toggle") as HTMLInputElement;
  const topoResToggle = view.getByTestId("insar-topo-residual-toggle") as HTMLInputElement;
  const derampGrid = derampSelect.closest(".grid");
  assert.ok(derampGrid !== null);
  assert.ok(
    hasClasses(derampGrid, ["grid", "grid-cols-1", "sm:grid-cols-2"]),
    `expected paired deramp/toggles grid, got: ${derampGrid.className}`,
  );
  assert.ok(derampGrid.contains(solidTidesToggle));
  assert.ok(derampGrid.contains(topoResToggle));

  // Verify explicit theme-token rounded-square checkbox visual and working toggle callbacks.
  assert.ok(solidTidesToggle.parentElement?.querySelector('[data-checkbox-shape="rounded-square"]') !== null);
  assert.ok(topoResToggle.parentElement?.querySelector('[data-checkbox-shape="rounded-square"]') !== null);
  assert.equal(solidTidesToggle.checked, false);
  assert.equal(topoResToggle.checked, true);
  fireEvent.click(solidTidesToggle);
  fireEvent.click(topoResToggle);
  assert.deepEqual(tidesChanges, [true]);
  assert.deepEqual(topoChanges, [false]);
});

test("InsarModeQualityCard uses 2x2/4-col gap-3 grid without forced nowrap overflow", () => {
  const view = render(
    <I18nProvider initialLocale="zh-CN">
      <InsarModeQualityCard verdict={SAMPLE_VERDICT} />
    </I18nProvider>,
  );
  const dl = view.getByTestId("insar-mode-quality-card").querySelector("dl");
  assert.ok(dl !== null);
  assert.ok(
    hasClasses(dl, ["grid", "grid-cols-2", "xl:grid-cols-4", "gap-3"]),
    `expected crisp 4-col quality grid, got: ${dl.className}`,
  );
  const dds = Array.from(dl.querySelectorAll("dd"));
  assert.equal(dds.length, 4);
  for (const dd of dds) {
    assert.equal(dd.className.includes("whitespace-nowrap"), false);
  }
});

test("Step 05 InsarMintpyResultPanel places 4-col KPI grid and consolidated inline display bar at full width", () => {
  for (const hideInline of [false, true]) {
    cleanup();
    const topoChanges: boolean[] = [];
    const view = render(
      <I18nProvider initialLocale="zh-CN">
        <InsarMintpyResultPanel
          workspaceDir="/tmp/ws_mexico"
          overview={SAMPLE_OVERVIEW}
          pixelData={null}
          correctionsReport={null}
          weatherReport={null}
          queryingPixel={false}
          applyingCorrections={false}
          checkingWeather={false}
          exportingFormat={null}
          deramp="linear"
          troposphere="pyaps"
          topographicResidual={true}
          tempCohThreshold="0.60"
          referenceLalo="auto"
          referenceDate="auto"
          fitModel="linear"
          hideInlinePixelTimeSeries={hideInline}
          onChangeDeramp={() => {}}
          onChangeTroposphere={() => {}}
          onChangeTopographicResidual={(v) => topoChanges.push(v)}
          onChangeTempCohThreshold={() => {}}
          onChangeReferenceLalo={() => {}}
          onChangeReferenceDate={() => {}}
          onChangeFitModel={() => {}}
          onPickPixel={() => {}}
          onApplyCorrections={() => {}}
          onCheckWeather={() => {}}
          onExportFormat={() => {}}
          onChangeVelocityDisplay={() => {}}
        />
      </I18nProvider>,
    );

    const kpiGrid = view.getByTestId("insar-result-kpi-grid");
    assert.ok(
      hasClasses(kpiGrid, ["grid", "grid-cols-2", "lg:grid-cols-4", "gap-3", "w-full"]),
      `expected full-width 4-col KPI grid, got: ${kpiGrid.className}`,
    );
    assert.equal(kpiGrid.children.length, 4);

    // KPI grid must sit outside the pixel-timeseries split row so it always spans 100% width.
    const inlineCard = view.queryByTestId("insar-pixel-timeseries-card");
    if (inlineCard !== null) {
      assert.equal(inlineCard.parentElement?.contains(kpiGrid), false);
    }

    const displayControls = view.getByTestId("insar-result-display-controls");
    assert.ok(
      hasClasses(displayControls, ["flex", "flex-wrap", "items-center", "justify-between", "gap-3"]),
      `expected consolidated horizontal controls bar, got: ${displayControls.className}`,
    );

    const stretchControl = view.getByTestId("insar-result-stretch-control");
    assert.ok(
      hasClasses(stretchControl, ["flex", "flex-wrap", "items-center", "gap-2"]),
      `expected compact inline stretch control, got: ${stretchControl.className}`,
    );

    const topoCheckbox = view.getByTestId("insar-result-topo-residual-toggle") as HTMLInputElement;
    assert.ok(topoCheckbox.parentElement?.querySelector('[data-checkbox-shape="rounded-square"]') !== null);
    assert.equal(topoCheckbox.checked, true);
    fireEvent.click(topoCheckbox);
    assert.deepEqual(topoChanges, [false]);
  }
});

test("Step 04 InsarInversionTab uses centered 50/50 wide-screen split with paired parameter rows", async () => {
  setIfgManifestTestAdapterForTests({
    listManifests: async () => ({
      stacks: [SAMPLE_STACK],
      manifest_path: "/tmp/manifests/index.json",
      reconciled_hyp3_count: 0,
    }),
    importLocalDir: async () => SAMPLE_STACK,
    verifyStack: async () => SAMPLE_STACK,
    removeStack: async () => true,
    prepareWorkspace: async () => ({
      stack_id: SAMPLE_STACK.stack_id,
      effective_input_dir: "/tmp/stacks/mexico",
      workspace_dir: "/tmp/ws/mexico",
      unpacked_pair_count: 3,
      total_pair_count: 3,
      valid_bperp_count: 3,
      cfg_path: "/tmp/ws/mexico/smallbaselineApp.cfg",
      prep_script_path: "/tmp/ws/mexico/prepare.py",
      bperp_file_path: "/tmp/ws/mexico/bperp.txt",
      plot_script_path: "/tmp/ws/mexico/plot.py",
      run_script_sh_path: "/tmp/ws/mexico/run.sh",
      run_script_ps1_path: "/tmp/ws/mexico/run.ps1",
      generated_files: [],
      warnings: [],
    }),
    openDir: async () => ({ opened: true, path: "/tmp/ws/mexico" }),
  });

  const view = render(
    <I18nProvider initialLocale="zh-CN">
      <InsarInversionTab
        active={true}
        activeSubStep="04"
        jobs={[]}
        selectedBatchName={SAMPLE_STACK.name}
        onSelectBatchName={() => {}}
        inspectExternalGisOverride={async () => null}
      />
    </I18nProvider>,
  );

  await waitFor(() => {
    const batchStatus = view.queryByTestId("insar-step04-batch-status");
    assert.ok(batchStatus !== null);
    assert.ok((batchStatus.textContent ?? "").includes(SAMPLE_STACK.name));
  });

  const root = view.getByTestId("insar-module-04-view");
  assert.ok(hasClasses(root, ["@container"]));
  assert.equal(root.className.includes("@5xl:overflow-hidden"), false);

  const scrollShell = view.getByTestId("insar-step04-scroll-shell");
  assert.ok(root !== scrollShell);
  assert.ok(root.contains(scrollShell));
  assert.ok(hasClasses(scrollShell, ["overflow-y-auto", "@5xl:overflow-hidden"]));

  const layoutGrid = view.getByTestId("insar-step04-layout-grid");
  assert.ok(scrollShell.contains(layoutGrid));
  assert.ok(
    hasClasses(layoutGrid, ["max-w-[1560px]", "grid", "grid-cols-1", "@5xl:grid-cols-12", "gap-5"]),
    `expected balanced Step 04 layout grid, got: ${layoutGrid.className}`,
  );

  const leftPane = view.getByTestId("insar-step04-left-pane");
  assert.ok(hasClasses(leftPane, ["@5xl:col-span-6"]));
  assert.equal(leftPane.className.includes("w-[336px]"), false);

  const rightPane = view.getByTestId("insar-step04-right-pane");
  assert.ok(hasClasses(rightPane, ["@5xl:col-span-6"]));

  const cohRefGrid = view.getByTestId("insar-step04-paired-coherence-ref");
  assert.ok(hasClasses(cohRefGrid, ["grid", "grid-cols-1", "sm:grid-cols-2", "gap-3"]));
  assert.ok(cohRefGrid.contains(view.getByTestId("insar-coherence-thresh-input")));
  assert.ok(cohRefGrid.contains(view.getByTestId("insar-ref-lalo-input")));

  const tropoUnwrapGrid = view.getByTestId("insar-step04-paired-tropo-unwrap");
  assert.ok(hasClasses(tropoUnwrapGrid, ["grid", "grid-cols-1", "sm:grid-cols-2", "gap-3", "items-end"]));
  assert.ok(tropoUnwrapGrid.contains(view.getByTestId("insar-tropo-method-select")));
  assert.ok(tropoUnwrapGrid.contains(view.getByTestId("insar-unwrap-method-select")));
  assert.ok(tropoUnwrapGrid.querySelector(".sm\\:col-span-2") !== null);
  const leftLabelRow = tropoUnwrapGrid.children[0]?.firstElementChild;
  const rightLabelRow = tropoUnwrapGrid.children[1]?.firstElementChild;
  assert.ok(leftLabelRow !== null && leftLabelRow !== undefined && hasClasses(leftLabelRow, ["min-h-[26px]"]));
  assert.ok(rightLabelRow !== null && rightLabelRow !== undefined && hasClasses(rightLabelRow, ["min-h-[26px]"]));
});

test("Step 05 InsarInversionTab renders wide-screen 2-column D-InSAR hero card with aligned CF-1.8 bar and secondary loader CTA", async () => {
  const view = render(
    <I18nProvider initialLocale="zh-CN">
      <InsarInversionTab
        active={true}
        activeSubStep="05"
        workflowFamily="dinsar"
        activeDinsarPair={SAMPLE_DINSAR_PAIR}
        jobs={[]}
        selectedBatchName={null}
        onSelectBatchName={() => {}}
        onReopenActiveDinsarMap={() => {}}
        onOpenLocalHyp3DinsarPair={() => {}}
        cfGridInspection={{} as never}
        inspectExternalGisOverride={async () => null}
      />
    </I18nProvider>,
  );

  await waitFor(() => assert.ok(view.queryByTestId("insar-step05-dinsar-summary-card") !== null));

  const viewRoot = view.getByTestId("insar-module-05-view");
  assert.ok(hasClasses(viewRoot, ["@container"]));

  const card = view.getByTestId("insar-step05-dinsar-summary-card");
  assert.ok(hasClasses(card, ["mx-auto", "w-full", "max-w-[1280px]"]));

  const cfContainer = view.getByTestId("insar-step05-cf-grid-container");
  assert.ok(hasClasses(cfContainer, ["mx-auto", "w-full", "max-w-[1280px]"]));
  assert.equal(cfContainer.className.includes("max-w-[1440px]"), false);

  const heroGrid = view.getByTestId("insar-step05-dinsar-hero-grid");
  assert.ok(hasClasses(heroGrid, ["grid", "grid-cols-1", "@5xl:grid-cols-12", "gap-6"]));

  const leftCol = heroGrid.children[0];
  const rightCol = heroGrid.children[1];
  assert.ok(hasClasses(leftCol, ["@5xl:col-span-7"]));
  assert.ok(hasClasses(rightCol, ["@5xl:col-span-5"]));
  assert.ok(leftCol.contains(view.getByTestId("insar-step05-dinsar-preview-img")));
  const heroCta = view.getByTestId("insar-step05-reopen-dinsar-map-btn");
  assert.ok(rightCol.contains(heroCta));
  assert.ok(hasClasses(heroCta, ["eo-settings-btn-primary"]));

  const pairSubmitBtn = view.getByTestId("insar-step05-hyp3-pair-submit-btn");
  assert.ok(hasClasses(pairSubmitBtn, ["eo-settings-btn-secondary"]));
  assert.equal(pairSubmitBtn.className.includes("eo-settings-btn-primary"), false);

  const kpiGrid = view.getByTestId("insar-step05-dinsar-kpi-grid");
  assert.ok(hasClasses(kpiGrid, ["grid", "grid-cols-2", "gap-3"]));
  assert.ok(rightCol.contains(kpiGrid));
  assert.ok(rightCol.contains(view.getByTestId("insar-step05-hyp3-pair-bar")));
});

test("R4 P1-1: Earthdata setup pill relaxes max-width on desktop so status text does not truncate prematurely", () => {
  const view = render(
    <I18nProvider initialLocale="zh-CN">
      <InsarWorkflowStepper
        activeModule="05"
        onSelectModule={() => {}}
        earthdataReady={false}
        creditsSummary="需配置"
        mintpyReady={true}
        mintpyLabel="mintpy"
        onOpenAccountSettings={() => {}}
        stagedCount={0}
        activePairCount={0}
        succeededJobCount={0}
        activeCloudJobCount={0}
        stackCount={0}
        pipelineState={null}
        hasResults={true}
      />
    </I18nProvider>,
  );

  const setupBtn = view.getByTestId("insar-env-setup-earthdata-btn");
  assert.ok(hasClasses(setupBtn, ["max-w-[260px]", "lg:max-w-none"]));
  assert.equal(setupBtn.className.includes("max-w-[180px]"), false);
  assert.ok((view.getByTestId("hyp3-credits-badge").textContent ?? "").includes("需配置"));
});

test("R4 P1-2: D-InSAR path input shows middle-truncated basename while unfocused and stays fully editable on focus", async () => {
  const longPath =
    "/data/projects/insar-archive/2025/california-ridgecrest/hyp3_downloads/S1AA_20250101T140212_20250113T140211_VVP012_INT80_G_ueF_ABCD.zip";

  const view = render(
    <I18nProvider initialLocale="zh-CN">
      <InsarInversionTab
        active={true}
        activeSubStep="05"
        workflowFamily="dinsar"
        activeDinsarPair={SAMPLE_DINSAR_PAIR}
        jobs={[]}
        selectedBatchName={null}
        onSelectBatchName={() => {}}
        onReopenActiveDinsarMap={() => {}}
        onOpenLocalHyp3DinsarPair={() => {}}
        inspectExternalGisOverride={async () => null}
      />
    </I18nProvider>,
  );

  await waitFor(() => assert.ok(view.queryByTestId("insar-step05-hyp3-pair-input") !== null));
  const input = view.getByTestId("insar-step05-hyp3-pair-input") as HTMLInputElement;
  fireEvent.change(input, { target: { value: longPath } });
  assert.equal(input.value, longPath);
  assert.equal(input.getAttribute("title"), longPath);

  // Unfocused: MiddleTruncateText overlay renders full prefix + basename tail.
  const displayOverlay = view.getByTestId("insar-step05-hyp3-pair-path-display");
  assert.ok((displayOverlay.textContent ?? "").includes("INT80_G_ueF_ABCD.zip"));
  assert.equal(input.className.includes("text-transparent"), true);

  // Focused: overlay disappears and editable input text is directly visible.
  fireEvent.focus(input);
  assert.ok(view.queryByTestId("insar-step05-hyp3-pair-path-display") === null);
  assert.equal(input.className.includes("text-transparent"), false);

  // Blurred again: overlay returns with preserved path value.
  fireEvent.blur(input);
  assert.ok(view.queryByTestId("insar-step05-hyp3-pair-path-display") !== null);
  assert.equal(input.value, longPath);
});

test("R4 P1-3: D-InSAR mode shows D-InSAR status bar summary and D-InSAR Assistant Step 05 prompt instead of SBAS copy", async () => {
  const statusView = render(
    <I18nProvider initialLocale="zh-CN">
      <InsarInversionTab
        active={true}
        activeSubStep="05"
        workflowFamily="dinsar"
        activeDinsarPair={SAMPLE_DINSAR_PAIR}
        jobs={[]}
        selectedBatchName={null}
        onSelectBatchName={() => {}}
        inspectExternalGisOverride={async () => null}
      />
    </I18nProvider>,
  );

  await waitFor(() => assert.ok(statusView.queryByTestId("insar-inversion-status-bar") !== null));
  const loadedBarText = statusView.getByTestId("insar-inversion-status-bar").textContent ?? "";
  assert.ok(loadedBarText.includes("2025-01-01 → 2025-01-13"));
  assert.ok(loadedBarText.includes("ASCENDING"));
  assert.ok(loadedBarText.includes("42.5 m"));
  assert.ok(loadedBarText.includes("0.684"));
  assert.equal(loadedBarText.includes("mintpy-work"), false);
  cleanup();

  const idleView = render(
    <I18nProvider initialLocale="zh-CN">
      <InsarInversionTab
        active={true}
        activeSubStep="05"
        workflowFamily="dinsar"
        activeDinsarPair={null}
        jobs={[]}
        selectedBatchName={null}
        onSelectBatchName={() => {}}
        inspectExternalGisOverride={async () => null}
      />
    </I18nProvider>,
  );
  await waitFor(() => assert.ok(idleView.queryByTestId("insar-inversion-status-bar") !== null));
  const idleBarText = idleView.getByTestId("insar-inversion-status-bar").textContent ?? "";
  assert.ok(idleBarText.includes("D-InSAR"));
  assert.equal(idleBarText.includes("mintpy-work"), false);
  cleanup();

  const inertBridge: InsarAssistantBridgeSlice = {
    channelsGet: async () => [],
    disabledItemsGet: async () => ({ providers: [], models: [] }),
    sessionsCreate: async () => ({ id: "sess-r4", title: "test" } as never),
    send: async () => ({ run_id: "run-r4" } as never),
    streamPoll: async () => ({ events: [], done: true } as never),
    runCancel: async () => ({ ok: true } as never),
  };

  const step05Context = {
    schema_version: 1,
    captured_at: "2027-01-01T00:00:00Z",
    workflow: {
      active_module: "05",
      stage: "dinsar_single_pair_analysis",
      stage_label: "Cloud HyP3 Single-Pair D-InSAR",
    },
    readiness: { earthdata_ready: true, mintpy_ready: false, stack_count: 0 },
    credits: { remaining: null, summary: "" },
    staged: { total: 0, burst: 0, slc: 0, grd: 0 },
    cloud_jobs: { total: 0, running: 0, succeeded: 0, failed: 0 },
    inversion: { stack_name: null, state: null, has_results: true, result_meta: null },
    recent_errors: [],
    digest: "",
    truncated: false,
  } as unknown as AgentInsarLiveContextSnapshot;

  const dinsarAssistant = render(
    <I18nProvider initialLocale="zh-CN">
      <InsarAssistantDrawer
        open={true}
        onClose={() => {}}
        workflowFamily="dinsar"
        insarContext={step05Context}
        currentParams={{
          maxTemporalBaselineDays: 200,
          maxPerpendicularBaselineMeters: 200,
          coherenceThreshold: "0.45",
          tropoMethod: "no",
          unwrapErrorMethod: "no",
          referenceLalo: "",
        }}
        bridgeOverride={inertBridge}
      />
    </I18nProvider>,
  );

  await waitFor(() => {
    const txt = dinsarAssistant.container.textContent ?? "";
    assert.ok(txt.includes("解读当前单景对 D-InSAR 缠绕条纹、LOS 形变与干涉相干性"));
    assert.equal(txt.includes("时间相干性与单点沉降曲线"), false);
  });
  cleanup();

  const sbasAssistant = render(
    <I18nProvider initialLocale="zh-CN">
      <InsarAssistantDrawer
        open={true}
        onClose={() => {}}
        workflowFamily="sbas"
        insarContext={{
          ...step05Context,
          workflow: {
            active_module: "05",
            stage: "result_analysis",
            stage_label: "Result Analysis",
          },
        }}
        currentParams={{
          maxTemporalBaselineDays: 200,
          maxPerpendicularBaselineMeters: 200,
          coherenceThreshold: "0.45",
          tropoMethod: "no",
          unwrapErrorMethod: "no",
          referenceLalo: "",
        }}
        bridgeOverride={inertBridge}
      />
    </I18nProvider>,
  );

  await waitFor(() => {
    const txt = sbasAssistant.container.textContent ?? "";
    assert.ok(txt.includes("解读当前 LOS 形变速率分布、时间相干性与单点沉降曲线"));
    assert.equal(txt.includes("缠绕条纹"), false);
  });
  cleanup();

  // Explicit workflowFamily="sbas" overrides stale dinsar_single_pair_analysis context stage.
  const staleStageSbasAssistant = render(
    <I18nProvider initialLocale="zh-CN">
      <InsarAssistantDrawer
        open={true}
        onClose={() => {}}
        workflowFamily="sbas"
        insarContext={step05Context}
        currentParams={{
          maxTemporalBaselineDays: 200,
          maxPerpendicularBaselineMeters: 200,
          coherenceThreshold: "0.45",
          tropoMethod: "no",
          unwrapErrorMethod: "no",
          referenceLalo: "",
        }}
        bridgeOverride={inertBridge}
      />
    </I18nProvider>,
  );

  await waitFor(() => {
    const txt = staleStageSbasAssistant.container.textContent ?? "";
    assert.ok(txt.includes("解读当前 LOS 形变速率分布、时间相干性与单点沉降曲线"));
    assert.equal(txt.includes("缠绕条纹"), false);
  });
});

test("R5 P1: empty-state D-InSAR path focus resets when transitioning to loaded Hero Card without blur", async () => {
  const longPath =
    "/data/projects/insar-archive/2025/california-ridgecrest/hyp3_downloads/S1AA_20250101T140212_20250113T140211_VVP012_INT80_G_ueF_WXYZ.zip";
  const submitted: string[] = [];

  const view = render(
    <I18nProvider initialLocale="zh-CN">
      <InsarInversionTab
        active={true}
        activeSubStep="05"
        workflowFamily="dinsar"
        activeDinsarPair={null}
        jobs={[]}
        selectedBatchName={null}
        onSelectBatchName={() => {}}
        onOpenLocalHyp3DinsarPair={(p) => {
          submitted.push(p);
        }}
        inspectExternalGisOverride={async () => null}
      />
    </I18nProvider>,
  );

  // Open the empty-state quick loader, focus input, type long path, and submit WITHOUT firing blur.
  await waitFor(() => assert.ok(view.queryByTestId("insar-step05-open-hyp3-pair-btn") !== null));
  fireEvent.click(view.getByTestId("insar-step05-open-hyp3-pair-btn"));
  const emptyInput = view.getByTestId("insar-step05-hyp3-pair-input") as HTMLInputElement;
  fireEvent.focus(emptyInput);
  fireEvent.change(emptyInput, { target: { value: longPath } });
  assert.ok(view.queryByTestId("insar-step05-hyp3-pair-path-display") === null);

  fireEvent.click(view.getByTestId("insar-step05-hyp3-pair-submit-btn"));
  assert.deepEqual(submitted, [longPath]);

  // Transition activeDinsarPair from null -> loaded (unmounts empty-state input without onBlur).
  view.rerender(
    <I18nProvider initialLocale="zh-CN">
      <InsarInversionTab
        active={true}
        activeSubStep="05"
        workflowFamily="dinsar"
        activeDinsarPair={SAMPLE_DINSAR_PAIR}
        jobs={[]}
        selectedBatchName={null}
        onSelectBatchName={() => {}}
        onOpenLocalHyp3DinsarPair={(p) => {
          submitted.push(p);
        }}
        inspectExternalGisOverride={async () => null}
      />
    </I18nProvider>,
  );

  await waitFor(() => assert.ok(view.queryByTestId("insar-step05-dinsar-summary-card") !== null));
  const displayOverlay = view.getByTestId("insar-step05-hyp3-pair-path-display");
  assert.ok((displayOverlay.textContent ?? "").includes("INT80_G_ueF_WXYZ.zip"));
  const loadedInput = view.getByTestId("insar-step05-hyp3-pair-input") as HTMLInputElement;
  assert.equal(loadedInput.className.includes("text-transparent"), true);
});
