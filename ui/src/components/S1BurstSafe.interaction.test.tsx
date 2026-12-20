import assert from "node:assert/strict";
import test from "node:test";

import { JSDOM } from "jsdom";
import React from "react";

import { setCurrentLocale } from "../i18n";
import { createDownloadAcquisitionDraft, type ConfirmedDownloadTaskDraft } from "../lib/downloadDestinationConfirmation";
import { DownloadDestinationConfirmation } from "./DownloadDestinationConfirmation";
import { DownloadTaskRow } from "./desktop/DownloadTaskRow";
import type { TaskOverviewItem } from "../shell/api/types";

const dom = new JSDOM("<!doctype html><html><body></body></html>", {
  url: "http://127.0.0.1/",
});
Object.assign(globalThis, {
  window: dom.window,
  document: dom.window.document,
  HTMLElement: dom.window.HTMLElement,
  Node: dom.window.Node,
  MutationObserver: dom.window.MutationObserver,
  getComputedStyle: dom.window.getComputedStyle,
  IS_REACT_ACT_ENVIRONMENT: true,
});
Object.defineProperty(globalThis, "navigator", {
  configurable: true,
  value: dom.window.navigator,
});

const { act, cleanup, fireEvent, render, screen, waitFor } = await import("@testing-library/react");
test.afterEach(() => {
  cleanup();
  setCurrentLocale("zh-CN");
});

const CJK_RE = /[\u4e00-\u9fff]/;

function makeBurstDraft(productIds: string[], extraParams: Record<string, unknown> = {}) {
  return createDownloadAcquisitionDraft({
    sourceBatchId: "batch-s1-burst",
    sourceBatchRevision: 1,
    selectionScope: "checked",
    selectedProductIds: productIds,
    acquisition: {
      kind: "burst",
      frozenParameters: {
        dataset: "SLC-BURST",
        asset_policy: "primary",
        ...extraParams,
      },
    },
    destinationPrefill: "/data/s1-burst-out",
    layout: "direct",
    taskPolicy: "auto",
    concurrency: 2,
  });
}

test("DownloadDestinationConfirmation: .SAFE toggle locks paired .tiff+.xml, shows ESD warning, SBAS summary, SARscape tip, and passes reconstructSafe=true", async () => {
  setCurrentLocale("zh-CN");
  let confirmed: ConfirmedDownloadTaskDraft | null = null;

  render(
    React.createElement(DownloadDestinationConfirmation, {
      draft: makeBurstDraft([
        "S1A_135523_IW1_20230502T100931_VV_E764-BURST",
        "S1A_135523_IW1_20230514T100931_VV_A111-BURST",
      ]),
      chooseDirectory: async () => null,
      onCancel: () => {},
      onConfirm: async (c) => {
        confirmed = c;
      },
    }),
  );

  const section = screen.getByTestId("confirm-s1-safe-section");
  assert.ok(section.textContent?.includes("重构为标准 ESA .SAFE（SARscape / GAMMA / SNAP 就绪）"));

  const checkbox = screen.getByTestId("confirm-checkbox-s1-reconstruct-safe") as HTMLInputElement;
  assert.equal(checkbox.checked, false);

  await act(async () => {
    fireEvent.click(checkbox);
  });
  assert.equal(checkbox.checked, true);

  assert.ok(screen.getByTestId("confirm-s1-safe-paired-lock"));
  assert.ok(screen.getByTestId("confirm-s1-safe-sarscape-tip").textContent?.includes("AUX_POEORB"));
  assert.ok(screen.getByTestId("confirm-s1-safe-sarscape-tip").textContent?.includes("WGS84"));

  await waitFor(() => {
    assert.ok(screen.getByTestId("confirm-s1-safe-esd-warning"));
    assert.ok(screen.getByTestId("confirm-s1-safe-sbas-summary"));
  });

  const confirmBtn = screen.getByRole("button", { name: /创建下载任务/ });
  await act(async () => {
    fireEvent.click(confirmBtn);
  });

  await waitFor(() => {
    assert.ok(confirmed !== null);
  });
  assert.equal(confirmed!.reconstructSafe, true);
  assert.equal(confirmed!.acquisition.frozenParameters.asset_policy, "all");
});

test("DownloadDestinationConfirmation: exact en and ja labels with zero Chinese leak", async () => {
  for (const [lang, expectedLabel] of [
    ["en", "Reconstruct standard ESA .SAFE (SARscape / GAMMA / SNAP ready)"],
    ["ja", "標準 ESA .SAFE を再構成（SARscape / GAMMA / SNAP 対応）"],
  ] as const) {
    setCurrentLocale(lang);
    const { unmount } = render(
      React.createElement(DownloadDestinationConfirmation, {
        draft: makeBurstDraft(["S1A_135523_IW1_20230502T100931_VV_E764-BURST"]),
        chooseDirectory: async () => null,
        onCancel: () => {},
        onConfirm: async () => {},
      }),
    );
    const section = screen.getByTestId("confirm-s1-safe-section");
    assert.ok(section.textContent?.includes(expectedLabel), `expected ${lang} label`);
    await act(async () => {
      fireEvent.click(screen.getByTestId("confirm-checkbox-s1-reconstruct-safe"));
    });
    await waitFor(() => {
      assert.ok(screen.getByTestId("confirm-s1-safe-esd-warning"));
    });
    if (lang === "en") {
      assert.equal(CJK_RE.test(section.textContent ?? ""), false, "no CJK characters in en confirmation section");
    }
    unmount();
  }
});

function makeS1SafeCardTask(status: "stitched" | "fallback_separate"): TaskOverviewItem {
  return {
    task_id: `task-s1-safe-${status}`,
    revision: 3,
    status: "completed",
    source_provider_id: "asf.catalog",
    dataset: "SLC-BURST",
    display_title: "Sentinel-1 Burst",
    output_root: "/tmp/s1-out",
    total_items: 4,
    completed_items: 4,
    failed_items: 0,
    skipped_items: 0,
    active_items: 0,
    queued_items: 0,
    paused_items: 0,
    cancelled_items: 0,
    bytes_completed: 2048,
    bytes_total: 2048,
    created_at: "2026-12-20T00:00:00Z",
    updated_at: "2026-12-20T00:01:00Z",
    card_summary: {
      schema_version: 1,
      primary_title: "Sentinel-1 Burst",
      domain: "sar",
      provider_key: "asf",
      product_badge: "SLC-BURST",
      is_orbit: false,
      is_gacos: false,
      is_dem: false,
      total_unique_scenes: 2,
      completed_unique_scenes: 2,
      stitch_outcome: {
        mode: "s1_burst_safe",
        status,
        has_canonical_output: status === "stitched",
        constituent_frames: [],
        frame_span: null,
        frame_count: null,
        scene_count: 2,
      },
    },
  } as unknown as TaskOverviewItem;
}

test("DownloadTaskRow: compact 14px stitch-badge renders for s1_burst_safe with zero CJK leak in en/ja and hides on fallback_separate", () => {
  for (const [lang, expectedTooltip] of [
    ["zh-CN", "标准 ESA .SAFE 重构"],
    ["en", "Reconstructed ESA .SAFE"],
    ["ja", "標準 ESA .SAFE 再構成"],
  ] as const) {
    setCurrentLocale(lang);
    const { unmount } = render(
      React.createElement(DownloadTaskRow, {
        task: makeS1SafeCardTask("stitched"),
        selected: false,
        onSelect: () => {},
        onOpenDetail: () => {},
      }),
    );
    const badge = screen.getByTestId("stitch-badge");
    assert.equal(badge.getAttribute("data-stitch-mode"), "s1_burst_safe");
    assert.equal(badge.getAttribute("aria-label"), expectedTooltip);
    assert.equal(badge.getAttribute("title"), expectedTooltip);
    // Card Minimalism Rule: icon-only, zero visible text pill inside stitch-badge.
    assert.equal((badge.textContent ?? "").trim(), "");
    if (lang === "en") {
      assert.equal(CJK_RE.test(badge.getAttribute("aria-label") ?? ""), false);
    }
    unmount();
  }

  // Fallback hides the stitch badge cleanly.
  setCurrentLocale("en");
  render(
    React.createElement(DownloadTaskRow, {
      task: makeS1SafeCardTask("fallback_separate"),
      selected: false,
      onSelect: () => {},
      onOpenDetail: () => {},
    }),
  );
  assert.equal(screen.queryByTestId("stitch-badge"), null);
});
