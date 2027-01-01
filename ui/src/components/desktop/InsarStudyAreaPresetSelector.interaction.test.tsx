import test from "node:test";
import assert from "node:assert/strict";
import React, { useState } from "react";
import { cleanup, fireEvent, render, waitFor } from "@testing-library/react";
import "../../test-utils/setup-dom.ts";
import { I18nProvider, LOCALE_STORAGE_KEY } from "@/i18n";
import { InsarStudyAreaPresetSelector } from "./InsarStudyAreaPresetSelector";
import { InsarInversionTab } from "./InsarInversionTab";
import {
  setIfgManifestTestAdapterForTests,
  type IfgStackSummary,
} from "@/shell/api/ifgManifest";
import { setInsarMintpyTestAdapterForTests } from "@/shell/api/insarMintpy";
import {
  INSAR_STUDY_AREA_PRESETS_FALLBACK,
  getEffectivePresetMintPyForBand,
  type InsarEmpiricalPresetSpec,
  type InsarRadarBand,
  type InsarStudyAreaPresetId,
} from "@/lib/insarEmpiricalPresets";

function PresetHarness({ sourceKind = "hyp3", nisarApplyIonosphere = true }: { sourceKind?: string; nisarApplyIonosphere?: boolean }) {
  const [selectedPresetId, setSelectedPresetId] = useState<InsarStudyAreaPresetId | null>(null);
  const [solidEarthTides, setSolidEarthTides] = useState<boolean>(false);
  const [deramp, setDeramp] = useState<"no" | "linear" | "quadratic">("linear");
  const [topographicResidual, setTopographicResidual] = useState<boolean>(false);
  const [stepFuncDate, setStepFuncDate] = useState<string>("");
  const [tropoMethod, setTropoMethod] = useState<string>("no");
  const [unwrapErrorMethod, setUnwrapErrorMethod] = useState<string>("no");
  const [coherenceThreshold, setCoherenceThreshold] = useState<number>(0.45);
  const [inversionMaskDataset, setInversionMaskDataset] = useState<string>("no");

  const handleSelect = (preset: InsarEmpiricalPresetSpec) => {
    setSelectedPresetId(preset.id);
    setSolidEarthTides(preset.mintpy.solidEarthTides);
    setDeramp(preset.mintpy.deramp === "linear" || preset.mintpy.deramp === "quadratic" ? preset.mintpy.deramp : "no");
    setTopographicResidual(preset.mintpy.topographicResidual);
    setTropoMethod(preset.mintpy.tropoMethod);
    setUnwrapErrorMethod(preset.mintpy.unwrapErrorMethod);
    setCoherenceThreshold(preset.mintpy.networkMinCoherence);
    setInversionMaskDataset(sourceKind === "nisar_gunw" ? "avgSpatialCoh" : preset.mintpy.inversionMaskDataset);
  };

  return (
    <I18nProvider initialLocale="zh-CN">
      <InsarStudyAreaPresetSelector
        presets={INSAR_STUDY_AREA_PRESETS_FALLBACK}
        selectedPresetId={selectedPresetId}
        onSelectPreset={handleSelect}
        solidEarthTides={solidEarthTides}
        onChangeSolidEarthTides={setSolidEarthTides}
        deramp={deramp}
        onChangeDeramp={setDeramp}
        topographicResidual={topographicResidual}
        onChangeTopographicResidual={setTopographicResidual}
        stepFuncDate={stepFuncDate}
        onChangeStepFuncDate={setStepFuncDate}
        tropoMethod={tropoMethod}
        unwrapErrorMethod={unwrapErrorMethod}
        coherenceThreshold={coherenceThreshold}
        inversionMaskDataset={inversionMaskDataset}
        sourceKind={sourceKind}
        nisarApplyIonosphere={nisarApplyIonosphere}
      />
      <button type="button" data-testid="force-linear-deramp" onClick={() => setDeramp("linear")}>Force Linear</button>
      <button type="button" data-testid="force-quadratic-deramp" onClick={() => setDeramp("quadratic")}>Force Quadratic</button>
    </I18nProvider>
  );
}

test.afterEach(() => { cleanup(); });

test("renders all 6 study-area presets, applies coseismic params, and triggers live redline warning on deramp edit", () => {
  const view = render(<PresetHarness />);
  for (const preset of INSAR_STUDY_AREA_PRESETS_FALLBACK) {
    assert.ok(view.getByTestId(`insar-preset-btn-${preset.id}`));
  }
  fireEvent.click(view.getByTestId("insar-preset-btn-earthquake_co_postseismic"));
  assert.ok(view.getByTestId("insar-preset-provenance"));
  assert.equal((view.getByTestId("insar-solid-earth-tides-toggle") as HTMLInputElement).checked, true);
  assert.equal((view.getByTestId("insar-topo-residual-toggle") as HTMLInputElement).checked, true);
  assert.ok(view.getByTestId("insar-step-func-date-input"));
  assert.equal(view.queryByTestId("insar-redline-coseismic_deramp"), null);

  fireEvent.click(view.getByTestId("force-linear-deramp"));
  assert.ok(view.getByTestId("insar-redline-coseismic_deramp"));
  assert.ok(view.getByTestId("insar-preset-custom-badge"));

  fireEvent.click(view.getByTestId("insar-preset-reset-btn"));
  assert.equal(view.queryByTestId("insar-redline-coseismic_deramp"), null);
  assert.equal(view.queryByTestId("insar-preset-custom-badge"), null);
});

test("displays L-band NISAR ionosphere and zero-redundancy advisories when sourceKind is nisar_gunw", () => {
  const view = render(<PresetHarness sourceKind="nisar_gunw" nisarApplyIonosphere={false} />);
  assert.ok(view.getByTestId("insar-redline-l_band_ionosphere_off"));
  assert.ok(view.getByTestId("insar-redline-nisar_zero_redundancy_coh"));
});

test("NISAR stacks show zero preset drift across all 6 presets and reset cleanly after customization", () => {
  const view = render(<PresetHarness sourceKind="nisar_gunw" nisarApplyIonosphere={true} />);
  for (const preset of INSAR_STUDY_AREA_PRESETS_FALLBACK) {
    fireEvent.click(view.getByTestId(`insar-preset-btn-${preset.id}`));
    assert.equal(
      view.queryByTestId("insar-preset-custom-badge"),
      null,
      `expected zero drift badge for NISAR preset ${preset.id}`,
    );
    assert.equal(
      view.queryByTestId("insar-preset-reset-btn"),
      null,
      `expected no reset button for NISAR preset ${preset.id}`,
    );
  }

  fireEvent.click(view.getByTestId("insar-preset-btn-urban_subsidence"));
  fireEvent.click(view.getByTestId("force-quadratic-deramp"));
  assert.ok(view.getByTestId("insar-preset-custom-badge"));
  assert.ok(view.getByTestId("insar-preset-reset-btn"));

  fireEvent.click(view.getByTestId("insar-preset-reset-btn"));
  assert.equal(view.queryByTestId("insar-preset-custom-badge"), null);
  assert.equal(view.queryByTestId("insar-preset-reset-btn"), null);
});

test("renders localized Japanese preset labels and physics rationale under ja locale", () => {
  const view = render(
    <I18nProvider initialLocale="ja">
      <InsarStudyAreaPresetSelector
        presets={INSAR_STUDY_AREA_PRESETS_FALLBACK}
        selectedPresetId="earthquake_co_postseismic"
        onSelectPreset={() => {}}
        solidEarthTides={true}
        onChangeSolidEarthTides={() => {}}
        deramp="no"
        onChangeDeramp={() => {}}
        topographicResidual={true}
        onChangeTopographicResidual={() => {}}
        stepFuncDate="bad-date"
        onChangeStepFuncDate={() => {}}
        tropoMethod="pyaps"
        unwrapErrorMethod="bridging"
        coherenceThreshold={0.45}
      />
    </I18nProvider>,
  );
  const btn = view.getByTestId("insar-preset-btn-earthquake_co_postseismic");
  assert.match(btn.textContent ?? "", /地震/);
  assert.ok(view.getByTestId("insar-redline-invalid_step_func_date"));
});

test("pre-apply diff preview flow: select scenario -> toggle C/L-band -> inspect guardrails -> apply", () => {
  const applied: Array<{ id: InsarStudyAreaPresetId; band: InsarRadarBand }> = [];

  function ConfirmHarness() {
    const [selectedPresetId, setSelectedPresetId] = useState<InsarStudyAreaPresetId | null>(null);
    const [band, setBand] = useState<InsarRadarBand>("c_band");
    const [deramp, setDeramp] = useState<"no" | "linear" | "quadratic">("linear");
    const [tropoMethod, setTropoMethod] = useState<string>("height_correlation");
    const [ionosphericDelayMethod, setIonosphericDelayMethod] = useState<string>("no");
    const [solidEarthTides, setSolidEarthTides] = useState<boolean>(false);
    const [topographicResidual, setTopographicResidual] = useState<boolean>(true);
    const [stepFuncDate, setStepFuncDate] = useState<string>("");

    const handleApply = (preset: InsarEmpiricalPresetSpec, targetBand: InsarRadarBand) => {
      applied.push({ id: preset.id, band: targetBand });
      const effective = getEffectivePresetMintPyForBand(preset, targetBand);
      setSelectedPresetId(preset.id);
      setDeramp(effective.deramp === "linear" || effective.deramp === "quadratic" ? effective.deramp : "no");
      setTropoMethod(effective.tropoMethod);
      setIonosphericDelayMethod(effective.ionosphericDelayMethod);
      setSolidEarthTides(effective.solidEarthTides);
      setTopographicResidual(effective.topographicResidual);
    };

    return (
      <I18nProvider initialLocale="en">
        <InsarStudyAreaPresetSelector
          presets={INSAR_STUDY_AREA_PRESETS_FALLBACK}
          selectedPresetId={selectedPresetId}
          requireConfirmApply={true}
          band={band}
          onChangeBand={setBand}
          onSelectPreset={(p) => handleApply(p, band)}
          onApplyPreset={handleApply}
          solidEarthTides={solidEarthTides}
          onChangeSolidEarthTides={setSolidEarthTides}
          deramp={deramp}
          onChangeDeramp={setDeramp}
          topographicResidual={topographicResidual}
          onChangeTopographicResidual={setTopographicResidual}
          stepFuncDate={stepFuncDate}
          onChangeStepFuncDate={setStepFuncDate}
          tropoMethod={tropoMethod}
          unwrapErrorMethod="bridging+phase_closure"
          coherenceThreshold={0.45}
          ionosphericDelayMethod={ionosphericDelayMethod}
        />
      </I18nProvider>
    );
  }

  const view = render(<ConfirmHarness />);
  // 1. Click scenario button -> previews WITHOUT applying immediately.
  fireEvent.click(view.getByTestId("insar-preset-btn-earthquake_co_postseismic"));
  assert.equal(applied.length, 0);
  assert.ok(view.getByTestId("insar-preset-pending-badge"));
  assert.ok(view.getByTestId("insar-preset-diff-table"));
  assert.equal(view.getByTestId("insar-preset-diff-row-deramp").getAttribute("data-severity"), "guardrail");
  assert.match(view.getByTestId("insar-preset-validity-VB_QUAKE_NEAR_FIELD_ALIASING").textContent ?? "", /1\.38 cm\/px/);

  // 2. Toggle to L-band -> validity limits and split_spectrum guardrail update live.
  fireEvent.click(view.getByTestId("insar-band-btn-l_band"));
  assert.match(view.getByTestId("insar-preset-validity-VB_QUAKE_NEAR_FIELD_ALIASING").textContent ?? "", /5\.96 cm\/px/);
  assert.equal(
    view.getByTestId("insar-preset-diff-row-ionosphericDelayMethod").getAttribute("data-severity"),
    "guardrail",
  );
  assert.equal(applied.length, 0);

  // 3. Toggle "Show all" -> shows matched rows as well.
  const showAllBtn = view.queryByTestId("insar-preset-diff-show-all-btn");
  if (showAllBtn) {
    fireEvent.click(showAllBtn);
    assert.ok(view.getByTestId("insar-preset-diff-table"));
  }

  // 4. Click Apply -> commits preset with l_band.
  fireEvent.click(view.getByTestId("insar-preset-apply-btn"));
  assert.deepEqual(applied, [{ id: "earthquake_co_postseismic", band: "l_band" }]);
  assert.equal(view.queryByTestId("insar-preset-pending-badge"), null);
  assert.equal((view.getByTestId("insar-solid-earth-tides-toggle") as HTMLInputElement).checked, true);

  // 5. Select another scenario then cancel preview -> does not apply.
  fireEvent.click(view.getByTestId("insar-preset-btn-volcanic_deformation"));
  assert.ok(view.getByTestId("insar-preset-pending-badge"));
  fireEvent.click(view.getByTestId("insar-preset-cancel-preview-btn"));
  assert.equal(view.queryByTestId("insar-preset-pending-badge"), null);
  assert.equal(applied.length, 1);
});

test("displays volcanic height_correlation prohibition guardrail in diff preview", () => {
  const view = render(
    <I18nProvider initialLocale="zh-CN">
      <InsarStudyAreaPresetSelector
        presets={INSAR_STUDY_AREA_PRESETS_FALLBACK}
        selectedPresetId="volcanic_deformation"
        onSelectPreset={() => {}}
        solidEarthTides={false}
        onChangeSolidEarthTides={() => {}}
        deramp="linear"
        onChangeDeramp={() => {}}
        topographicResidual={true}
        onChangeTopographicResidual={() => {}}
        stepFuncDate="20250101"
        onChangeStepFuncDate={() => {}}
        tropoMethod="height_correlation"
        unwrapErrorMethod="bridging+phase_closure"
        coherenceThreshold={0.6}
      />
    </I18nProvider>,
  );
  assert.equal(
    view.getByTestId("insar-preset-diff-row-tropoMethod").getAttribute("data-severity"),
    "guardrail",
  );
  assert.ok(view.getByTestId("insar-preset-citations"));
  assert.ok(view.getByTestId("insar-preset-failure-warnings"));
  assert.ok(view.getByTestId("insar-preset-warning-INSAR_WARN_HEIGHT_CORRELATION_FORBIDDEN"));
  // Volcano has two tropo_method boundaries in source data; selector must deduplicate to 1 row
  const boundarySection = view.getByTestId("insar-preset-validity-boundaries");
  assert.equal((boundarySection.textContent ?? "").split("对流层校正方法").length - 1, 1);
  assert.equal((boundarySection.textContent ?? "").includes("tropo_method"), false);
});

test("deduplicates alpine tropo_method warning and localizes all boundary metrics and limits in zh-CN", () => {
  const alpine = INSAR_STUDY_AREA_PRESETS_FALLBACK.find(
    (p) => p.id === "alpine_vegetated_landslide",
  )!;
  const withDupBoundary: InsarEmpiricalPresetSpec = {
    ...alpine,
    validityBoundaries: [
      ...alpine.validityBoundaries,
      {
        code: "VB_ALPINE_NO_HEIGHT_CORRELATION",
        metric: "tropo_method",
        cBandLimit: "gacos | pyaps | opera (never height_correlation)",
        lBandLimit: "gacos | pyaps | opera (never height_correlation)",
        action: "forbid_height_correlation",
        rationale: "Empirical phase-elevation regression (height_correlation) can absorb elevation-correlated alpine slope creep.",
      },
    ],
  };
  const view = render(
    <I18nProvider initialLocale="zh-CN">
      <InsarStudyAreaPresetSelector
        presets={[withDupBoundary]}
        selectedPresetId="alpine_vegetated_landslide"
        onSelectPreset={() => {}}
        solidEarthTides={true}
        onChangeSolidEarthTides={() => {}}
        deramp="no"
        onChangeDeramp={() => {}}
        topographicResidual={true}
        onChangeTopographicResidual={() => {}}
        stepFuncDate=""
        onChangeStepFuncDate={() => {}}
        tropoMethod="pyaps"
        unwrapErrorMethod="bridging"
        coherenceThreshold={0.45}
      />
    </I18nProvider>,
  );
  const text = view.getByTestId("insar-preset-validity-boundaries").textContent ?? "";
  assert.equal(text.split("对流层校正方法").length - 1, 1, "tropo_method must be deduplicated");
  assert.ok(text.includes("阴影与叠掩掩膜"));
  assert.ok(text.includes("必须开启"));
  assert.ok(text.includes("≤ 1000 像素（40 m 分辨率建议 500 像素）"));
  assert.equal(text.includes("Empirical phase-elevation regression"), false);
  assert.equal(text.includes("shadow_mask"), false);
  assert.equal(text.includes("true (mandatory)"), false);
  assert.equal(text.includes("tropo_method"), false);
});

test("R1 regressions: legacy payload safety, sourceKind band sync, onSelectPreset band arg, auto-expand guardrail, mitigation, and a11y", () => {
  const prevLocale = window.localStorage.getItem(LOCALE_STORAGE_KEY);
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
  try {
  // P0-1: partial legacy preset lacking validityBoundaries/failureWarnings + dinsar_single_pair badge
  const urban = INSAR_STUDY_AREA_PRESETS_FALLBACK[0];
  const partialLegacy = {
    ...urban,
    workflowMode: "dinsar_single_pair" as const,
    validityBoundaries: undefined,
    failureWarnings: undefined,
  } as unknown as InsarEmpiricalPresetSpec;
  const legacyView = render(
    <I18nProvider initialLocale="en">
      <InsarStudyAreaPresetSelector
        presets={[partialLegacy]}
        selectedPresetId="urban_subsidence"
        onSelectPreset={() => {}}
        solidEarthTides={false}
        onChangeSolidEarthTides={() => {}}
        deramp="linear"
        onChangeDeramp={() => {}}
        topographicResidual={true}
        onChangeTopographicResidual={() => {}}
        stepFuncDate=""
        onChangeStepFuncDate={() => {}}
        tropoMethod="pyaps"
        unwrapErrorMethod="bridging+phase_closure"
        coherenceThreshold={0.65}
        sourceKind="hyp3"
        nisarApplyIonosphere={true}
      />
    </I18nProvider>,
  );
  assert.equal(legacyView.getByTestId("insar-preset-workflow-badge").textContent, "Single-Pair D-InSAR");
  // P1-2: no phantom C-band ionosphericDelayMethod diff when sourceKind is hyp3
  assert.equal(legacyView.queryByTestId("insar-preset-diff-row-ionosphericDelayMethod"), null);
  // P2-3: SpSelect combobox accessible name + citation rel="noopener noreferrer"
  const derampCombobox = legacyView.getByTestId("insar-deramp-select");
  assert.ok(derampCombobox.getAttribute("aria-label")?.length);
  for (const link of legacyView.getByTestId("insar-preset-citations").querySelectorAll("a")) {
    assert.equal(link.getAttribute("rel"), "noopener noreferrer");
  }
  cleanup();

  // P1-2 + P1-3 + P2-1 + P2-3: sourceKind sync, onSelectPreset(preset, band), empty inversionMaskDataset preserved,
  // post-mount guardrail auto-expand, mitigation rendering, scope="col" headers
  const selectedBands: Array<{ id: InsarStudyAreaPresetId; band: InsarRadarBand }> = [];
  function LiveSyncHarness() {
    const [sourceKind, setSourceKind] = useState<string | null>(null);
    const [selectedPresetId, setSelectedPresetId] = useState<InsarStudyAreaPresetId | null>(
      "earthquake_co_postseismic",
    );
    const [deramp, setDeramp] = useState<"no" | "linear" | "quadratic">("no");
    const [maskDataset, setMaskDataset] = useState<string>("");

    return (
      <I18nProvider initialLocale="en">
        <InsarStudyAreaPresetSelector
          presets={INSAR_STUDY_AREA_PRESETS_FALLBACK}
          selectedPresetId={selectedPresetId}
          onSelectPreset={(preset, band) => {
            selectedBands.push({ id: preset.id, band });
            setSelectedPresetId(preset.id);
          }}
          solidEarthTides={true}
          onChangeSolidEarthTides={() => {}}
          deramp={deramp}
          onChangeDeramp={setDeramp}
          topographicResidual={true}
          onChangeTopographicResidual={() => {}}
          stepFuncDate="20250107"
          onChangeStepFuncDate={() => {}}
          tropoMethod="pyaps"
          unwrapErrorMethod="bridging"
          coherenceThreshold={0.6}
          inversionMaskDataset={maskDataset}
          sourceKind={sourceKind}
        />
        <button type="button" data-testid="switch-nisar" onClick={() => setSourceKind("nisar_gunw")}>NISAR</button>
        <button type="button" data-testid="switch-hyp3" onClick={() => setSourceKind("hyp3")}>HyP3</button>
        <button type="button" data-testid="trigger-guardrail" onClick={() => setDeramp("linear")}>Linear</button>
        <button type="button" data-testid="set-mask-coh" onClick={() => setMaskDataset("coherence")}>Mask</button>
      </I18nProvider>
    );
  }

  const syncView = render(<LiveSyncHarness />);
  assert.equal(syncView.getByTestId("insar-band-btn-c_band").getAttribute("aria-pressed"), "true");
  // P2-1: mitigation text rendered inside warning card
  assert.match(
    syncView.getByTestId("insar-preset-warning-INSAR_WARN_DERAMP_REMOVES_REGIONAL_SIGNAL").textContent ?? "",
    /Mitigation:/,
  );

  // Switch sourceKind -> nisar_gunw syncs uncontrolled band toggle to l_band (and auto-expands diff on L-band guardrail)
  fireEvent.click(syncView.getByTestId("switch-nisar"));
  assert.equal(syncView.getByTestId("insar-band-btn-l_band").getAttribute("aria-pressed"), "true");

  // Apply button appears on active preset when band switch produces changes, and forwards activeBand to onSelectPreset
  fireEvent.click(syncView.getByTestId("insar-preset-apply-btn"));
  assert.deepEqual(selectedBands, [{ id: "earthquake_co_postseismic", band: "l_band" }]);

  // Empty-string inversionMaskDataset is NOT dropped (diff row visible against avgSpatialCoh on L-band)
  if (!syncView.queryByTestId("insar-preset-diff-table")) {
    fireEvent.click(syncView.getByTestId("insar-preset-diff-toggle"));
  }
  assert.ok(syncView.getByTestId("insar-preset-diff-row-inversionMaskDataset"));
  // Scope="col" on all diff table headers
  for (const th of syncView.getByTestId("insar-preset-diff-table").querySelectorAll("th")) {
    assert.equal(th.getAttribute("scope"), "col");
  }
  // Switch back to hyp3 (syncs band toggle to c_band, zero guardrails), collapse diff manually, then trigger guardrail post-mount -> auto-expands
  fireEvent.click(syncView.getByTestId("switch-hyp3"));
  assert.equal(syncView.getByTestId("insar-band-btn-c_band").getAttribute("aria-pressed"), "true");
  if (syncView.queryByTestId("insar-preset-diff-table")) {
    fireEvent.click(syncView.getByTestId("insar-preset-diff-toggle"));
  }
  assert.equal(syncView.queryByTestId("insar-preset-diff-table"), null);
  fireEvent.click(syncView.getByTestId("trigger-guardrail"));
  assert.ok(syncView.getByTestId("insar-preset-diff-table"));
  assert.equal(
    syncView.getByTestId("insar-preset-diff-row-deramp").getAttribute("data-severity"),
    "guardrail",
  );
  cleanup();

  // P1-3: mining undefined networkTempBaseMax renders deterministic lambda/4 advisory row,
  // and clicking already-active preset with zero band diff does not enter pending preview
  const mining = INSAR_STUDY_AREA_PRESETS_FALLBACK.find(
    (p) => p.id === "mining_large_gradient_collapse",
  )!;
  const miningView = render(
    <I18nProvider initialLocale="en">
      <InsarStudyAreaPresetSelector
        presets={INSAR_STUDY_AREA_PRESETS_FALLBACK}
        selectedPresetId="mining_large_gradient_collapse"
        requireConfirmApply={true}
        onSelectPreset={() => {}}
        solidEarthTides={mining.mintpy.solidEarthTides}
        onChangeSolidEarthTides={() => {}}
        deramp={mining.mintpy.deramp as "no" | "linear" | "quadratic"}
        onChangeDeramp={() => {}}
        topographicResidual={mining.mintpy.topographicResidual}
        onChangeTopographicResidual={() => {}}
        stepFuncDate=""
        onChangeStepFuncDate={() => {}}
        tropoMethod={mining.mintpy.tropoMethod}
        unwrapErrorMethod={mining.mintpy.unwrapErrorMethod}
        coherenceThreshold={mining.mintpy.networkMinCoherence}
        inversionWeightFunc={mining.mintpy.inversionWeightFunc}
        inversionMaskDataset={mining.mintpy.inversionMaskDataset}
        inversionMaskThreshold={mining.mintpy.inversionMaskThreshold}
        minTempCoh={mining.mintpy.minTempCoh}
        shadowMask={mining.mintpy.shadowMask}
        networkPerpBaseMax={mining.mintpy.networkPerpBaseMax}
        networkConnNumMax={mining.mintpy.networkConnNumMax}
        unwrapConnCompMinArea={mining.mintpy.unwrapConnCompMinArea}
        unwrapErrorBridgePtsRadius={mining.mintpy.unwrapErrorBridgePtsRadius}
        unwrapErrorRamp={mining.mintpy.unwrapErrorRamp}
        sourceKind="hyp3"
      />
    </I18nProvider>,
  );
  fireEvent.click(miningView.getByTestId("insar-preset-btn-mining_large_gradient_collapse"));
  assert.equal(miningView.queryByTestId("insar-preset-pending-badge"), null);
  fireEvent.click(miningView.getByTestId("insar-preset-diff-toggle"));
  assert.ok(miningView.getByTestId("insar-preset-diff-row-networkTempBaseMax"));
  } finally {
    if (prevLocale === null) {
      window.localStorage.removeItem(LOCALE_STORAGE_KEY);
    } else {
      window.localStorage.setItem(LOCALE_STORAGE_KEY, prevLocale);
    }
  }
});

test("InsarInversionTab honors selected radar band on preset apply, syncs on stack switch, and passes live correction props to diff preview", async () => {
  const prevLocale = window.localStorage.getItem(LOCALE_STORAGE_KEY);
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");

  const makeStack = (
    stackId: string,
    name: string,
    sourceKind: "hyp3" | "nisar_gunw",
  ): IfgStackSummary => ({
    stack_id: stackId,
    name,
    source_kind: sourceKind,
    source_deployment: "basic",
    root_dir: `/data/${name}`,
    workspace_dir: null,
    product_count: 1,
    ready_product_count: 1,
    missing_path_count: 0,
    incomplete_layer_count: 0,
    corrupt_count: 0,
    total_bytes: 1024,
    has_conncomp_all: true,
    has_lv_phi_any: true,
    epoch_dates: ["20260913", "20260925"],
    duplicate_pair_warnings: [],
    job_types: [sourceKind === "nisar_gunw" ? "NISAR_GUNW" : "INSAR_ISCE_BURST"],
    geometry_status: "ready",
    geometry_detail: null,
    crs_epsg: 32650,
    common_bounds: [500000, 3500000, 560000, 3560000],
    needs_clip_align: false,
    mintpy_ready: true,
    warnings: [],
    products: [],
    created_at: "2026-11-24T00:00:00Z",
    updated_at: "2026-11-24T00:00:00Z",
  });

  const hyp3Stack = makeStack("hyp3:basic:s1-stack", "s1-stack", "hyp3");
  const nisarStack = makeStack("nisar:basic:l-stack", "l-stack", "nisar_gunw");

  setIfgManifestTestAdapterForTests({
    listManifests: async () => ({
      stacks: [hyp3Stack, nisarStack],
      manifest_path: "/data/manifest.json",
      reconciled_hyp3_count: 1,
    }),
    importLocalDir: async () => hyp3Stack,
    verifyStack: async () => hyp3Stack,
    removeStack: async () => true,
    prepareWorkspace: async () => {
      throw new Error("not used");
    },
  });
  setInsarMintpyTestAdapterForTests({
    runPipeline: async () => {
      throw new Error("not used");
    },
    applyCorrections: async () => ({ ok: true, temporal_coherence_threshold: 0.6 }),
    queryResult: async () => {
      throw new Error("not used");
    },
    queryPixel: async () => {
      throw new Error("not used");
    },
  });

  function TabHarness() {
    const [batch, setBatch] = useState<string | null>(hyp3Stack.stack_id);
    return (
      <I18nProvider>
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
          inspectExternalGisOverride={async () => ({
            installed: true,
            conda_environments: [
              { id: "mintpy", name: "mintpy", env_prefix: "/opt/conda/envs/mintpy", geo_packages: ["mintpy"] },
            ],
          })}
        />
        <button
          type="button"
          data-testid="test-switch-to-nisar"
          onClick={() => setBatch(nisarStack.stack_id)}
        >
          NISAR
        </button>
        <button
          type="button"
          data-testid="test-switch-to-hyp3"
          onClick={() => setBatch(hyp3Stack.stack_id)}
        >
          HyP3
        </button>
      </I18nProvider>
    );
  }

  try {
    const view = render(<TabHarness />);
    await waitFor(() => {
      assert.ok(view.getByTestId("insar-study-area-preset-section"));
      assert.match(view.container.textContent ?? "", /s1-stack/);
      assert.equal(view.getByTestId("insar-band-btn-c_band").getAttribute("aria-pressed"), "true");
    });

    // PR #313 finding 1: select L-band on a HyP3 stack and apply urban_subsidence -> MUST keep L-band adaptation
    fireEvent.click(view.getByTestId("insar-band-btn-l_band"));
    assert.equal(view.getByTestId("insar-band-btn-l_band").getAttribute("aria-pressed"), "true");
    fireEvent.click(view.getByTestId("insar-preset-btn-urban_subsidence"));
    assert.equal(view.getByTestId("insar-band-btn-l_band").getAttribute("aria-pressed"), "true");

    // PR #313 finding 2: toggle back to C-band without reapplying and inspect diff ->
    // live props (minTempCoh, unwrapErrorRamp, unwrapConnCompMinArea, unwrapErrorBridgePtsRadius, inversionMaskDataset)
    // must reflect the applied L-band state vs C-band preset targets.
    fireEvent.click(view.getByTestId("insar-band-btn-c_band"));
    if (!view.queryByTestId("insar-preset-diff-table")) {
      fireEvent.click(view.getByTestId("insar-preset-diff-toggle"));
    }
    const rampRow = view.getByTestId("insar-preset-diff-row-unwrapErrorRamp");
    assert.equal(rampRow.getAttribute("data-changed"), "true");
    assert.match(rampRow.textContent ?? "", /linear/i);

    const minAreaRow = view.getByTestId("insar-preset-diff-row-unwrapConnCompMinArea");
    assert.equal(minAreaRow.getAttribute("data-changed"), "true");
    assert.match(minAreaRow.textContent ?? "", /400 px/);
    assert.match(minAreaRow.textContent ?? "", /2500 px/);

    const maskRow = view.getByTestId("insar-preset-diff-row-inversionMaskDataset");
    assert.equal(maskRow.getAttribute("data-changed"), "true");
    assert.match(maskRow.textContent ?? "", /avgSpatialCoh/);

    const showAllBtn = view.queryByTestId("insar-preset-diff-show-all-btn");
    if (showAllBtn) {
      fireEvent.click(showAllBtn);
    }
    assert.ok(view.getByTestId("insar-preset-diff-row-minTempCoh"));
    assert.match(view.getByTestId("insar-preset-diff-row-minTempCoh").textContent ?? "", /0\.7/);
    assert.ok(view.getByTestId("insar-preset-diff-row-unwrapErrorBridgePtsRadius"));
    assert.match(
      view.getByTestId("insar-preset-diff-row-unwrapErrorBridgePtsRadius").textContent ?? "",
      /50 px/,
    );

    // Also verify switching scenarios shows live minTempCoh diff (urban 0.7 vs alpine C-band 0.5)
    fireEvent.click(view.getByTestId("insar-preset-btn-alpine_vegetated_landslide"));
    if (!view.queryByTestId("insar-preset-diff-table")) {
      fireEvent.click(view.getByTestId("insar-preset-diff-toggle"));
    }
    if (view.queryByTestId("insar-preset-diff-show-all-btn")) {
      fireEvent.click(view.getByTestId("insar-preset-diff-show-all-btn"));
    }
    assert.match(view.getByTestId("insar-preset-diff-row-minTempCoh").textContent ?? "", /0\.5/);

    // Switch stack to NISAR -> controlled band auto-syncs to L-band and re-adapts active preset
    fireEvent.click(view.getByTestId("test-switch-to-nisar"));
    await waitFor(() => {
      assert.equal(view.getByTestId("insar-band-btn-l_band").getAttribute("aria-pressed"), "true");
    });

    // Switch stack back to HyP3 -> controlled band auto-syncs to C-band and re-adapts active preset
    fireEvent.click(view.getByTestId("test-switch-to-hyp3"));
    await waitFor(() => {
      assert.equal(view.getByTestId("insar-band-btn-c_band").getAttribute("aria-pressed"), "true");
    });
  } finally {
    setIfgManifestTestAdapterForTests(null);
    setInsarMintpyTestAdapterForTests(null);
    if (prevLocale === null) {
      window.localStorage.removeItem(LOCALE_STORAGE_KEY);
    } else {
      window.localStorage.setItem(LOCALE_STORAGE_KEY, prevLocale);
    }
  }
});
