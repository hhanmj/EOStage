import test from "node:test";
import assert from "node:assert/strict";
import React from "react";
import { cleanup, fireEvent, render, waitFor } from "@testing-library/react";
import "../../test-utils/setup-dom.ts";
import { I18nProvider } from "@/i18n";
import { InsarLogDrawer } from "./InsarLogDrawer";

function renderDrawer(props: {
  logs: readonly string[];
  logsByStep?: ReadonlyArray<{ step: string; line: string }>;
  selectedStageKey?: string;
}) {
  return render(
    <I18nProvider initialLocale="en">
      <InsarLogDrawer
        logs={props.logs}
        logsByStep={props.logsByStep}
        workspaceDir={null}
        selectedStageKey={props.selectedStageKey ?? "load_data"}
      />
    </I18nProvider>,
  );
}

test.afterEach(() => {
  cleanup();
});

test("all mode renders full logs_tail when it outnumbers partial logs_by_step", async () => {
  const logs = [
    "[probe] overlap check complete",
    "[clip_align] gdalwarp done",
    "[load_data] ingesting interferograms",
    "[modify_network] network filtered",
    "[reference_point] reference selected",
  ];
  const view = renderDrawer({
    logs,
    logsByStep: [
      { step: "probe", line: "[probe] overlap check complete" },
      { step: "clip_align", line: "[clip_align] gdalwarp done" },
    ],
  });

  fireEvent.click(view.getByTestId("insar-log-drawer-toggle-btn"));
  fireEvent.click(view.getByTestId("insar-log-filter-all"));
  await waitFor(() => {
    const bodyText = view.getByTestId("insar-log-drawer-body").textContent ?? "";
    assert.ok(bodyText.includes("[load_data] ingesting interferograms"));
    assert.ok(bodyText.includes("[modify_network] network filtered"));
    assert.ok(bodyText.includes("[reference_point] reference selected"));
  });
});

test("stage filter matches [probe]/[clip_align] fallback lines to Stage 01", async () => {
  const logs = [
    "[probe] overlap check complete",
    "[clip_align] gdalwarp done",
    "[load_data] ingesting interferograms",
  ];
  const view = renderDrawer({ logs, selectedStageKey: "workspace_prepare" });

  fireEvent.click(view.getByTestId("insar-log-drawer-toggle-btn"));
  fireEvent.click(view.getByTestId("insar-log-filter-stage"));
  await waitFor(() => {
    const bodyText = view.getByTestId("insar-log-drawer-body").textContent ?? "";
    assert.ok(bodyText.includes("[probe] overlap check complete"));
    assert.ok(bodyText.includes("[clip_align] gdalwarp done"));
    assert.ok(!bodyText.includes("[load_data] ingesting interferograms"));
  });
});

test("stage filter matches [post_process] fallback lines to Stage 08", async () => {
  const logs = [
    "[post_process] apply_corrections completed",
    "[load_data] ingesting interferograms",
  ];
  const view = renderDrawer({ logs, selectedStageKey: "post_process" });

  fireEvent.click(view.getByTestId("insar-log-drawer-toggle-btn"));
  fireEvent.click(view.getByTestId("insar-log-filter-stage"));
  await waitFor(() => {
    const bodyText = view.getByTestId("insar-log-drawer-body").textContent ?? "";
    assert.ok(bodyText.includes("[post_process] apply_corrections completed"));
    assert.ok(!bodyText.includes("[load_data] ingesting interferograms"));
  });
});

test("stage filter without step markers stays text-scoped", async () => {
  const logs = ["plain streaming line about coherence", "[load_data] ingesting interferograms"];
  const view = renderDrawer({ logs, selectedStageKey: "load_data" });

  fireEvent.click(view.getByTestId("insar-log-drawer-toggle-btn"));
  fireEvent.click(view.getByTestId("insar-log-filter-stage"));
  await waitFor(() => {
    const bodyText = view.getByTestId("insar-log-drawer-body").textContent ?? "";
    assert.ok(bodyText.includes("[load_data] ingesting interferograms"));
    assert.ok(!bodyText.includes("plain streaming line about coherence"));
  });
});

test("expanded log drawer renders 200 lines visibly with fixed scroll container height", async () => {
  const logs = Array.from({ length: 200 }, (_, i) => `[invert_network] line ${i + 1} completed`);
  const view = renderDrawer({ logs, selectedStageKey: "post_process" });

  fireEvent.click(view.getByTestId("insar-log-drawer-toggle-btn"));
  await waitFor(() => {
    const body = view.getByTestId("insar-log-drawer-body");
    assert.ok(body.className.includes("h-[208px]"));
    assert.ok(body.className.includes("overflow-y-auto"));
    assert.ok((body.textContent ?? "").includes("[invert_network] line 1 completed"));
    assert.ok((body.textContent ?? "").includes("[invert_network] line 200 completed"));
  });
});
