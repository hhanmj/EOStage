import test from "node:test";
import assert from "node:assert/strict";
import React, { useState } from "react";
import { cleanup, fireEvent, render } from "@testing-library/react";
import "../../test-utils/setup-dom.ts";
import { I18nProvider } from "@/i18n";
import { InsarStudyAreaPresetSelector } from "./InsarStudyAreaPresetSelector";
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
});
