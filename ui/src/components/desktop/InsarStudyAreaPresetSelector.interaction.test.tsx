import test from "node:test";
import assert from "node:assert/strict";
import React, { useState } from "react";
import { cleanup, fireEvent, render } from "@testing-library/react";
import "../../test-utils/setup-dom.ts";
import { I18nProvider } from "@/i18n";
import { InsarStudyAreaPresetSelector } from "./InsarStudyAreaPresetSelector";
import { INSAR_STUDY_AREA_PRESETS_FALLBACK, type InsarEmpiricalPresetSpec, type InsarStudyAreaPresetId } from "@/lib/insarEmpiricalPresets";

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
