import assert from "node:assert/strict";
import test from "node:test";

import { JSDOM } from "jsdom";
import React from "react";

import { setCurrentLocale } from "../i18n";
import type { SceneRow } from "../lib/bridge";
import { resolveAuxiliaryExtent, resolveAuxiliaryExtentGeojson } from "../lib/companionDownloadLogic";
import type { DesktopS1BurstEsdNeighborLookupResponse } from "../lib/desktopShellBridge";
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

test("DownloadDestinationConfirmation: .SAFE toggle locks paired .tiff+.xml, shows neutral ESD unavailable note (no nagging warning), SBAS summary, and passes reconstructSafe=true", async () => {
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
  assert.ok(section.textContent?.includes("重构为标准 ESA .SAFE（ISCE / GAMMA / GMTSAR / SNAP / SARscape）"));

  const checkbox = screen.getByTestId("confirm-checkbox-s1-reconstruct-safe") as HTMLInputElement;
  assert.equal(checkbox.checked, false);

  await act(async () => {
    fireEvent.click(checkbox);
  });
  assert.equal(checkbox.checked, true);

  assert.ok(screen.getByTestId("confirm-s1-safe-paired-lock"));
  assert.equal(screen.queryByTestId("confirm-s1-safe-sarscape-tip"), null);
  assert.equal(screen.queryByTestId("confirm-s1-safe-esd-warning"), null);

  await waitFor(() => {
    assert.ok(screen.getByTestId("confirm-s1-safe-esd-unavailable"));
    assert.ok(screen.getByTestId("confirm-s1-safe-esd-single-burst-summary"));
    assert.ok(screen.getByTestId("confirm-s1-safe-sbas-summary"));
  });
  const summaryText = screen.getByTestId("confirm-s1-safe-esd-single-burst-summary").textContent ?? "";
  assert.ok(summaryText.includes("单 Burst"));
  assert.ok(summaryText.includes("可直接重构 .SAFE"));
  assert.ok(summaryText.includes("ESD 精密配准"), `expected unified ESD 精密配准 in summary, got: ${summaryText}`);
  assert.equal(summaryText.includes("ESD 精配准"), false);
  assert.equal(screen.queryByTestId("confirm-s1-safe-esd-details-list"), null);
  const asfToggle = screen.getByTestId("confirm-checkbox-s1-esd-asf-lookup") as HTMLInputElement;
  assert.equal(asfToggle.checked, false);
  const asfLabelText = asfToggle.closest("label")?.textContent ?? "";
  assert.ok(
    asfLabelText.includes("自动从 ASF 检索并补齐相邻 Burst（用于 ESD 精密配准）"),
    `expected unified ESD 精密配准 in checkbox label, got: ${asfLabelText}`,
  );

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

test("DownloadDestinationConfirmation: real adjacent-burst ESD auto-completion adds neighbor when .SAFE is checked and drops it when unchecked", async () => {
  setCurrentLocale("zh-CN");
  const iw1a = "S1A_135522_IW1_20261128T100928_VV_E764-BURST";
  const iw1b = "S1A_135523_IW1_20261128T100931_VV_E764-BURST";
  const iw2a = "S1A_053833_IW2_20261128T100930_VV_A111-BURST";
  const iw2Neighbor = "S1A_053834_IW2_20261128T100933_VV_A112-BURST";
  const unrelated = "S1B_053835_IW2_20261128T100936_VV_B999-BURST";

  const makeScene = (id: string, _subswath: string, platform: string) => ({
    scene_id: id,
    product_key: id,
    provider: "ASF",
    dataset: "SLC-BURST",
    acquisition_datetime: "2026-11-28T10:09:30Z",
    platform,
    orbit_direction: "ASCENDING",
    relative_orbit: 128,
    polarization: "VV",
  });

  const selectedScenes = [
    makeScene(iw1a, "IW1", "S1A"),
    makeScene(iw1b, "IW1", "S1A"),
    makeScene(iw2a, "IW2", "S1A"),
  ];
  const candidateScenes = [
    ...selectedScenes,
    makeScene(iw2Neighbor, "IW2", "S1A"),
    makeScene(unrelated, "IW2", "S1B"),
  ];

  let confirmed: ConfirmedDownloadTaskDraft | null = null;
  const view = render(
    React.createElement(DownloadDestinationConfirmation, {
      draft: makeBurstDraft([iw1a, iw1b, iw2a]),
      selectedScenes,
      candidateScenes,
      chooseDirectory: async () => null,
      onCancel: () => {},
      onConfirm: async (c) => {
        confirmed = c;
      },
    }),
  );

  const checkbox = screen.getByTestId("confirm-checkbox-s1-reconstruct-safe") as HTMLInputElement;
  assert.equal(checkbox.checked, false);
  assert.equal(screen.queryByTestId("confirm-s1-safe-esd-auto-completed"), null);

  // Check .SAFE -> auto-completes iw2Neighbor, updates burst count from 3 to 4.
  await act(async () => {
    fireEvent.click(checkbox);
  });

  await waitFor(() => {
    assert.ok(screen.getByTestId("confirm-s1-safe-esd-auto-completed"));
  });
  const autoBlock = screen.getByTestId("confirm-s1-safe-esd-auto-completed");
  assert.ok(autoBlock.textContent?.includes("已自动补齐相邻 Burst（满足 TOPS ESD 配准）"));
  assert.ok(autoBlock.textContent?.includes("IW2"));
  assert.ok(autoBlock.textContent?.includes(iw2Neighbor));
  assert.equal(screen.queryByTestId("confirm-s1-safe-esd-unavailable"), null);
  assert.equal(screen.queryByTestId("confirm-s1-safe-esd-warning"), null);

  const planSummary = screen.getByTestId("confirm-s1-safe-plan-summary");
  assert.ok(planSummary.textContent?.includes("4"), `expected updated 4 bursts in plan summary, got: ${planSummary.textContent}`);

  // Confirm with .SAFE checked -> payload includes the auto-completed neighbor burst.
  await act(async () => {
    fireEvent.click(screen.getByRole("button", { name: /创建下载任务/ }));
  });
  await waitFor(() => {
    assert.ok(confirmed !== null);
  });
  assert.equal(confirmed!.reconstructSafe, true);
  assert.equal(confirmed!.selectedProductCount, 4);
  assert.deepEqual(confirmed!.selectedProductIds, [iw1a, iw1b, iw2a, iw2Neighbor]);
  assert.deepEqual(confirmed!.autoCompletedProductIds, [iw2Neighbor]);
  assert.equal(confirmed!.autoCompletedScenes?.length, 1);
  assert.equal(confirmed!.autoCompletedScenes?.[0]?.scene_id, iw2Neighbor);

  view.unmount();

  // Re-render, check then uncheck .SAFE -> neighbor burst is dropped cleanly.
  let uncheckedConfirmed: ConfirmedDownloadTaskDraft | null = null;
  render(
    React.createElement(DownloadDestinationConfirmation, {
      draft: makeBurstDraft([iw1a, iw1b, iw2a]),
      selectedScenes,
      candidateScenes,
      chooseDirectory: async () => null,
      onCancel: () => {},
      onConfirm: async (c) => {
        uncheckedConfirmed = c;
      },
    }),
  );
  const cb2 = screen.getByTestId("confirm-checkbox-s1-reconstruct-safe") as HTMLInputElement;
  await act(async () => {
    fireEvent.click(cb2);
  });
  await waitFor(() => {
    assert.ok(screen.getByTestId("confirm-s1-safe-esd-auto-completed"));
  });
  await act(async () => {
    fireEvent.click(cb2);
  });
  assert.equal(cb2.checked, false);
  assert.equal(screen.queryByTestId("confirm-s1-safe-esd-auto-completed"), null);

  await act(async () => {
    fireEvent.click(screen.getByRole("button", { name: /创建下载任务/ }));
  });
  await waitFor(() => {
    assert.ok(uncheckedConfirmed !== null);
  });
  assert.notEqual(uncheckedConfirmed!.reconstructSafe, true);
  assert.equal(uncheckedConfirmed!.selectedProductCount, 3);
  assert.deepEqual(uncheckedConfirmed!.selectedProductIds, [iw1a, iw1b, iw2a]);
  assert.deepEqual(uncheckedConfirmed!.autoCompletedProductIds ?? [], []);
});

test("DownloadDestinationConfirmation: .SAFE primary option renders ABOVE orbit, GACOS, and DEM companion options with concise wording", () => {
  setCurrentLocale("zh-CN");
  const { container } = render(
    React.createElement(DownloadDestinationConfirmation, {
      draft: makeBurstDraft(["S1A_135523_IW1_20230502T100931_VV_E764-BURST"], {
        allow_companion_orbit: true,
        allow_companion_gacos: true,
      }),
      chooseDirectory: async () => null,
      onCancel: () => {},
      onConfirm: async () => {},
      onConfirmSarCompanions: async () => {},
    }),
  );

  const safeSection = screen.getByTestId("confirm-s1-safe-section");
  const orbitLabel = screen.getByText("同时下载精密轨道（Orbit / POEORB）");
  const gacosCheckbox = screen.getByTestId("confirm-checkbox-gacos");
  const demSection = screen.getByTestId("confirm-sar-companion-section");

  assert.ok(
    (safeSection.compareDocumentPosition(orbitLabel) & Node.DOCUMENT_POSITION_FOLLOWING) !== 0,
    ".SAFE section must render before companion orbit option",
  );
  assert.ok(
    (safeSection.compareDocumentPosition(gacosCheckbox) & Node.DOCUMENT_POSITION_FOLLOWING) !== 0,
    ".SAFE section must render before companion GACOS option",
  );
  assert.ok(
    (safeSection.compareDocumentPosition(demSection) & Node.DOCUMENT_POSITION_FOLLOWING) !== 0,
    ".SAFE section must render before companion DEM section",
  );
  assert.equal((container.textContent ?? "").includes("已默认附带精密轨道"), false);
  assert.equal(screen.queryByTestId("confirm-s1-safe-sarscape-tip"), null);
});

test("DownloadDestinationConfirmation: exact en and ja labels with zero Chinese leak (both auto-completed and unavailable)", async () => {
  const selectedId = "S1A_135523_IW1_20230502T100931_VV_E764-BURST";
  const neighborId = "S1A_135524_IW1_20230502T100934_VV_E765-BURST";
  for (const [lang, expectedLabel, expectedAutoTitle] of [
    [
      "en",
      "Reconstruct standard ESA .SAFE (ISCE / GAMMA / GMTSAR / SNAP / SARscape)",
      "Adjacent Burst auto-added (for TOPS ESD coregistration)",
    ],
    [
      "ja",
      "標準 ESA .SAFE を再構成（ISCE / GAMMA / GMTSAR / SNAP / SARscape）",
      "隣接バーストを自動補完しました（TOPS ESD 整合対応）",
    ],
  ] as const) {
    setCurrentLocale(lang);
    // 1. Unavailable case (no candidate neighbor)
    const { unmount } = render(
      React.createElement(DownloadDestinationConfirmation, {
        draft: makeBurstDraft([selectedId]),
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
      assert.ok(screen.getByTestId("confirm-s1-safe-esd-unavailable"));
    });
    if (lang === "en") {
      assert.equal(CJK_RE.test(section.textContent ?? ""), false, "no CJK characters in en confirmation section");
    }
    unmount();

    // 2. Auto-completed case (neighbor available in candidateScenes)
    const autoView = render(
      React.createElement(DownloadDestinationConfirmation, {
        draft: makeBurstDraft([selectedId]),
        candidateScenes: [
          { scene_id: selectedId, product_key: selectedId, provider: "ASF", dataset: "SLC-BURST", acquisition_datetime: "2023-05-02T10:09:31Z", platform: "S1A", polarization: "VV" },
          { scene_id: neighborId, product_key: neighborId, provider: "ASF", dataset: "SLC-BURST", acquisition_datetime: "2023-05-02T10:09:34Z", platform: "S1A", polarization: "VV" },
        ],
        chooseDirectory: async () => null,
        onCancel: () => {},
        onConfirm: async () => {},
      }),
    );
    await act(async () => {
      fireEvent.click(screen.getByTestId("confirm-checkbox-s1-reconstruct-safe"));
    });
    await waitFor(() => {
      assert.ok(screen.getByTestId("confirm-s1-safe-esd-auto-completed"));
    });
    const autoSection = screen.getByTestId("confirm-s1-safe-section");
    assert.ok(autoSection.textContent?.includes(expectedAutoTitle), `expected ${lang} auto-completed title`);
    assert.equal(/[{}]/.test(autoSection.textContent ?? ""), false, `zero brace residue in ${lang}`);
    if (lang === "en") {
      assert.equal(CJK_RE.test(autoSection.textContent ?? ""), false, "no CJK characters in en auto-completed section");
    }
    autoView.unmount();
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

test("i18n interpolation across zh-CN, en, ja leaves zero literal '{' or '}' brace residue", async () => {
  const { t } = await import("../i18n");
  for (const lang of ["zh-CN", "en", "ja"] as const) {
    setCurrentLocale(lang);
    const { unmount } = render(
      React.createElement(DownloadDestinationConfirmation, {
        draft: makeBurstDraft([
          "ASF::SLC-BURST::S1A_135523_IW1_20230502T100931_VV_E764-BURST",
          "ASF::SLC-BURST::S1A_135523_IW1_20230514T100931_VV_A111-BURST",
        ]),
        chooseDirectory: async () => null,
        onCancel: () => {},
        onConfirm: async () => {},
      }),
    );
    await act(async () => {
      fireEvent.click(screen.getByTestId("confirm-checkbox-s1-reconstruct-safe"));
    });
    await waitFor(() => {
      assert.ok(screen.getByTestId("confirm-s1-safe-plan-summary"));
      assert.ok(screen.getByTestId("confirm-s1-safe-esd-unavailable"));
      assert.ok(screen.getByTestId("confirm-s1-safe-sbas-summary"));
    });
    const sectionText = screen.getByTestId("confirm-s1-safe-section").textContent ?? "";
    assert.equal(
      /[{}]/.test(sectionText),
      false,
      `literal brace residue in ${lang} confirmation section: ${sectionText}`,
    );

    const detailTexts = [
      t("downloads.detail.s1SafeSectionTitle", { count: 2 }),
      t("downloads.detail.s1SafeBurstSummary", {
        bursts: 4,
        subswaths: "IW1/IW2",
        polarizations: "VV",
      }),
      t("panels.downloadDestination.s1SafeEsdNeighbors", {
        ids: "S1A_135522_IW1_20230502T100928_VV_E764-BURST",
      }),
      t("panels.downloadDestination.s1SafeEsdAutoCompletedTitle"),
      t("panels.downloadDestination.s1SafeEsdAutoCompletedItem", {
        date: "2023-05-02",
        subswath: "IW1",
        pol: "VV",
        count: 1,
        ids: "S1A_135522_IW1_20230502T100928_VV_E764-BURST",
      }),
      t("panels.downloadDestination.s1SafeEsdUnavailableItem", {
        date: "2023-05-02",
        subswath: "IW1",
        pol: "VV",
      }),
      t("panels.downloadDestination.s1SafeSbasIncompleteDates", {
        details: "2023-05-14 (-135524)",
      }),
    ];
    for (const rendered of detailTexts) {
      assert.equal(
        /[{}]/.test(rendered),
        false,
        `literal brace residue in ${lang} string: ${rendered}`,
      );
    }
    unmount();
  }
});

test("DownloadDestinationConfirmation hides .SAFE toggle on historical burst successor drafts", () => {
  setCurrentLocale("en");
  render(
    React.createElement(DownloadDestinationConfirmation, {
      draft: makeBurstDraft(["S1A_135523_IW1_20230502T100931_VV_E764-BURST"], {
        source_task_id: "task-history-origin-1",
        expected_source_task_revision: 4,
      }),
      chooseDirectory: async () => null,
      onCancel: () => {},
      onConfirm: async () => {},
    }),
  );
  assert.equal(screen.queryByTestId("confirm-s1-safe-section"), null);
});

test("production.ts forwards reconstruct_safe + enforce_esd_min_bursts and duplicate-skip preserves bursts for .SAFE", async () => {
  const { buildProductionCreateTaskOptions } = await import("../shell/api/production");
  const { computeLocalS1BurstSafePlan, resolveS1SafeDuplicateSkipSelection } = await import(
    "../lib/s1BurstSafePlanFallback"
  );

  const opts = buildProductionCreateTaskOptions("/data/out", {
    concurrency: 3,
    layout: "direct",
    reconstruct_safe: true,
    enforce_esd_min_bursts: true,
  });
  assert.equal(opts.reconstruct_safe, true);
  assert.equal(opts.enforce_esd_min_bursts, true);

  const plainOpts = buildProductionCreateTaskOptions("/data/out", {
    concurrency: 2,
    layout: "direct",
  });
  assert.equal("reconstruct_safe" in plainOpts, false);
  assert.equal("enforce_esd_min_bursts" in plainOpts, false);

  const preserved = resolveS1SafeDuplicateSkipSelection({
    candidateProductIds: ["B1", "B2", "B3"],
    resolvedItemIds: ["B2"],
    resolvedSkipIds: ["B1", "B3"],
    reconstructSafe: true,
    duplicatePolicy: "skip",
  });
  assert.deepEqual(preserved.itemIds, ["B1", "B2", "B3"]);
  assert.deepEqual(preserved.skipIds, []);

  const normalSkip = resolveS1SafeDuplicateSkipSelection({
    candidateProductIds: ["B1", "B2", "B3"],
    resolvedItemIds: ["B2"],
    resolvedSkipIds: ["B1", "B3"],
    reconstructSafe: false,
    duplicatePolicy: "skip",
  });
  assert.deepEqual(normalSkip.itemIds, ["B2"]);
  assert.deepEqual(normalSkip.skipIds, ["B1", "B3"]);

  const plan = computeLocalS1BurstSafePlan({
    selected_bursts: [{ burst_id: "ASF::SLC-BURST::S1A_135523_IW1_20230502T100931_VV_E764-BURST" }],
    candidate_batch_bursts: [
      { burst_id: "asf::slc-burst::S1A_135524_IW1_20230502T100934_VV_E764-BURST" },
    ],
  });
  assert.equal(plan.selected_burst_count, 1);
  assert.equal(plan.unparseable_burst_ids.length, 0);
  assert.deepEqual(plan.esd_warnings[0]?.suggested_neighbor_burst_ids, [
    "S1A_135524_IW1_20230502T100934_VV_E764-BURST",
  ]);
});

test("Bug A: taskSnapshotChanged detects card_summary.stitch_outcome transition from planned to stitched", async () => {
  const { taskSnapshotChanged } = await import("../shell/api/taskOverviewSource");
  const planned = {
    ...makeS1SafeCardTask("fallback_separate"),
    revision: 4,
    card_summary: {
      ...makeS1SafeCardTask("fallback_separate").card_summary!,
      stitch_outcome: {
        mode: "s1_burst_safe",
        status: "planned",
        has_canonical_output: false,
        constituent_frames: [],
        frame_span: null,
        frame_count: null,
        scene_count: 2,
      },
    },
  } as unknown as TaskOverviewItem;
  const stitched = {
    ...planned,
    card_summary: {
      ...planned.card_summary!,
      stitch_outcome: {
        ...planned.card_summary!.stitch_outcome!,
        status: "stitched",
        has_canonical_output: true,
      },
    },
  } as unknown as TaskOverviewItem;

  assert.equal(taskSnapshotChanged([planned], [stitched]), true);
  assert.equal(taskSnapshotChanged([stitched], [stitched]), false);
});

test("Bug A + Bug B: TaskDetailView renders .SAFE reconstruction label (never L1 RSLC), deliverable path, Copy Path, and Open Folder across zh-CN, en, ja", async () => {
  const { TaskDetailView } = await import("./desktop/DesktopDownloadDrawer");
  const {
    clearTestDesktopShellBridge,
    registerTestDesktopShellBridge,
  } = await import("../lib/desktopShellBridge");
  const { createBrowserFixtureDesktopShellBridge } = await import(
    "../lib/desktopShellBridgeFixture"
  );

  const safeDirName = "S1D_IW_SLC__1SSV_20250501T100928_20250501T100934_000001_000001_E764.SAFE";
  const safePath = `/data/s1-burst-out/${safeDirName}`;
  const fixtureBridge = createBrowserFixtureDesktopShellBridge();

  const copiedTexts: string[] = [];
  Object.defineProperty(globalThis.navigator, "clipboard", {
    configurable: true,
    value: {
      writeText: async (text: string) => {
        copiedTexts.push(text);
      },
    },
  });

  const makeRawTaskPage = (req: {
    task_id: string;
    expected_revision: number;
    page_index: number;
    page_size: number;
  }) => ({
    task_id: req.task_id,
    revision: req.expected_revision,
    page_index: req.page_index,
    page_size: req.page_size,
    total_count: 2,
    items: [
      {
        ordinal: 0,
        checked: true,
        item: {
          item_id: "burst-1",
          provider_id: "asf.catalog",
          display_name: "S1D_135522_IW2_20250501T100928_VV_E764-BURST.tiff",
          acquisition_datetime: "2025-05-01T10:09:28Z",
          footprint_geojson: null,
          metadata: {
            dataset: "SLC-BURST",
            s1_reconstruct_safe: true,
            s1_safe_deliverables: [
              {
                path: safePath,
                subswaths: ["IW2"],
                polarizations: ["VV"],
                burst_count: 2,
                group_key: "S1D_IW_20250501",
              },
            ],
          },
          payload: {},
          asset_access: null,
          execution_policy: null,
        },
        status: "completed",
        bytes_completed: 1024,
        total_bytes: 1024,
        bytes_per_second: 0,
        attempt: 1,
        destination: "/data/s1-burst-out/S1D_135522_IW2_20250501T100928_VV_E764-BURST/0.tiff",
        failure: null,
        started_at: "2026-12-20T00:00:01Z",
        finished_at: "2026-12-20T00:00:05Z",
        retryable: false,
      },
    ],
  });

  const { parseTaskPage } = await import("../lib/coreRestoreProjection");
  const parsedPage = parseTaskPage(
    makeRawTaskPage({
      task_id: "task-s1-safe-parse-check",
      expected_revision: 7,
      page_index: 0,
      page_size: 50,
    }),
  );
  assert.ok(parsedPage !== null, "parseTaskPage must accept StoreTaskPage with s1_safe_deliverables");
  assert.equal(parsedPage.revision, 7);

  registerTestDesktopShellBridge({
    ...fixtureBridge,
    kind: "tauri",
    application: {
      ...fixtureBridge.application,
      taskPage: async (req: { task_id: string; expected_revision: number; page_index: number; page_size: number }) => ({
        ok: true,
        page: makeRawTaskPage(req),
      }),
      taskEventPage: async (req: { task_id: string; expected_revision: number; page_size: number }) => ({
        ok: true,
        page: {
          task_id: req.task_id,
          revision: req.expected_revision,
          page_size: req.page_size,
          has_more: false,
          next_before_sequence: null,
          items: [
            {
              sequence: 12,
              occurred_at: "2026-12-20T00:01:00Z",
              level: "info",
              event_kind: "updated",
              item_label: null,
              // Exact persisted StoreTaskEventPageItem shape: code is null, message_zh carries the .SAFE completion text.
              code: null,
              message_zh: "Sentinel-1 Burst .SAFE 重构已完成",
            },
          ],
        },
      }),
    } as never,
  });

  try {
    for (const [lang, expectedModeLabel, expectedCopyLabel, expectedOpenLabel, expectedRowCopyLabel, expectedLocateLabel, forbiddenRowCopyFilename] of [
      ["zh-CN", "标准 ESA .SAFE 重构", "复制路径", "打开", "复制文件路径", "定位文件", "复制文件名"],
      ["en", "Standard ESA .SAFE reconstruction", "Copy path", "Open", "Copy file path", "Locate file", "Copy filename"],
      ["ja", "標準 ESA .SAFE 再構成", "パスをコピー", "開く", "ファイルパスをコピー", "ファイルを表示", "ファイル名をコピー"],
    ] as const) {
      setCurrentLocale(lang);
      const openedRefs: unknown[] = [];
      const task = {
        ...makeS1SafeCardTask("stitched"),
        task_id: `task-s1-safe-detail-${lang}`,
        revision: 7,
        name: "Sentinel-1 Burst",
        provider: "ASF",
        source_provider_id: "asf.catalog",
        dataset: "SLC-BURST",
        status: "completed",
        output_dir: "/data/s1-burst-out",
        items_count: 2,
        completed_items_count: 2,
        failed_items_count: 0,
        skipped_items_count: 0,
        frozen_search_params: {
          dataset: "SLC-BURST",
          s1_reconstruct_safe: true,
        },
      } as never;

      const view = render(
        React.createElement(TaskDetailView, {
          task,
          onOpenFolder: (ref) => {
            openedRefs.push(ref);
          },
        }),
      );

      await waitFor(() => {
        assert.ok(view.getByTestId("detail-s1-safe-subtitle"), `expected .SAFE subtitle in ${lang}`);
      });

      // Requirement 1: ONLY ONE directory section (zero duplicate stacked .SAFE directory block).
      assert.equal(view.queryByTestId("detail-s1-safe-deliverables"), null);
      assert.equal(view.getAllByTestId("detail-output-dir-section").length, 1);

      const fullText = view.container.textContent ?? "";
      assert.equal(fullText.includes("L1 RSLC"), false, `must never render L1 RSLC in ${lang}`);
      assert.equal(fullText.includes("沿轨无缝拼接"), false, `must never render 沿轨无缝拼接 in ${lang}`);
      assert.equal(fullText.toLowerCase().includes("along-track"), false, `must never render along-track in ${lang}`);
      assert.ok(
        fullText.includes(expectedModeLabel),
        `expected '${expectedModeLabel}' in ${lang}, got: ${fullText}`,
      );

      const outputDirSection = view.getByTestId("detail-output-dir-section");
      const outputDirPath = view.getByTestId("detail-output-dir-path");
      assert.equal((outputDirPath.textContent ?? "").trim(), safePath);
      assert.ok(outputDirSection.textContent?.includes(safeDirName));
      assert.ok(view.getByTestId("detail-s1-safe-subtitle").textContent?.includes("ESA .SAFE"));
      if (lang === "en") {
        assert.equal(
          CJK_RE.test(outputDirSection.textContent ?? ""),
          false,
          `zero CJK leak in en Save Directory section: ${outputDirSection.textContent}`,
        );
      }

      // Exactly ONE Copy Path + ONE Open button pair in the entire TaskDetailView.
      assert.equal(view.queryByTestId("detail-s1-safe-copy-path"), null);
      assert.equal(view.queryByTestId("detail-s1-safe-reveal-folder"), null);
      const outputDirCopyBtn = view.getByTestId("detail-output-dir-copy-path");
      const outputDirOpenBtn = view.getByTestId("detail-output-dir-open-folder");
      assert.equal((outputDirCopyBtn.textContent ?? "").trim(), expectedCopyLabel);
      assert.equal((outputDirOpenBtn.textContent ?? "").trim(), expectedOpenLabel);
      assert.equal(outputDirCopyBtn.className, outputDirOpenBtn.className);
      assert.equal(view.getAllByRole("button", { name: expectedCopyLabel }).length, 1);
      assert.equal(view.getAllByRole("button", { name: expectedOpenLabel }).length, 1);

      // Delivered imagery header must omit duplicate Copy Path while keeping Export CSV.
      assert.equal(view.queryByTestId("imagery-copy-all-paths-btn"), null);
      assert.ok(view.getByTestId("imagery-export-csv-btn"));

      // Delivered file row renders borderless icon-only copy-path & locate-file buttons without bordered text buttons.
      const imagerySection = view.getByTestId("detail-section-imagery");
      assert.equal((imagerySection.textContent ?? "").includes(forbiddenRowCopyFilename), false);
      const rowCopyBtn = view.getByTestId("imagery-copy-path-btn-burst-1");
      const rowLocateBtn = view.getByTestId("imagery-locate-file-btn-burst-1");
      assert.equal((rowCopyBtn.textContent ?? "").trim(), "");
      assert.equal(rowCopyBtn.getAttribute("aria-label"), expectedRowCopyLabel);
      assert.equal(rowCopyBtn.getAttribute("title"), expectedRowCopyLabel);
      assert.equal(rowCopyBtn.className.includes("border"), false);
      assert.equal((rowLocateBtn.textContent ?? "").trim(), "");
      assert.equal(rowLocateBtn.getAttribute("aria-label"), expectedLocateLabel);
      assert.equal(rowLocateBtn.getAttribute("title"), expectedLocateLabel);
      assert.equal(rowLocateBtn.className.includes("border"), false);

      await act(async () => {
        fireEvent.click(outputDirCopyBtn);
      });
      await waitFor(() => {
        assert.ok(copiedTexts.includes(safePath), `Copy Path must copy ${safePath} in ${lang}`);
      });

      await act(async () => {
        fireEvent.click(outputDirOpenBtn);
      });
      await waitFor(() => {
        assert.ok(openedRefs.length >= 1, `Open Folder must invoke handler in ${lang}`);
      });

      view.unmount();
    }
  } finally {
    clearTestDesktopShellBridge();
  }
});

test("Requirement 1: mixed-track warning, SBAS per-row track/pass label, default-ON track-subdir toggle & single-track quick filter", async () => {
  setCurrentLocale("zh-CN");
  const t84d1 = "S1A_021658_IW1_20260916T100931_VV_A101-BURST";
  const t84d2 = "S1A_021658_IW1_20260928T100931_VV_A102-BURST";
  const t11d1 = "S1A_004321_IW2_20260917T101500_VV_B201-BURST";
  const t11d2 = "S1A_004321_IW2_20260929T101500_VV_B202-BURST";
  const makeScene = (id: string, date: string, orbit: number, dir: string) => ({
    scene_id: id,
    product_key: id,
    provider: "asf.catalog",
    dataset: "SLC-BURST",
    acquisition_datetime: `${date}T10:09:31Z`,
    platform: "S1A",
    orbit_direction: dir,
    relative_orbit: orbit,
    polarization: "VV",
  });
  const selectedScenes = [
    makeScene(t84d1, "2026-09-16", 84, "ASCENDING"),
    makeScene(t84d2, "2026-09-28", 84, "ASCENDING"),
    makeScene(t11d1, "2026-09-17", 11, "DESCENDING"),
    makeScene(t11d2, "2026-09-29", 11, "DESCENDING"),
  ];

  let confirmedAll: ConfirmedDownloadTaskDraft | null = null;
  let precheckGroupFlag: boolean | null = null;
  const view1 = render(
    React.createElement(DownloadDestinationConfirmation, {
      draft: makeBurstDraft([t84d1, t84d2, t11d1, t11d2]),
      selectedScenes,
      chooseDirectory: async () => null,
      onGroupByTrackSubdirChange: (enabled) => {
        precheckGroupFlag = enabled;
      },
      onCancel: () => {},
      onConfirm: async (c) => {
        confirmedAll = c;
      },
    }),
  );

  const warning = screen.getByTestId("confirm-s1-mixed-track-warning");
  assert.equal(warning.getAttribute("data-state"), "warning");
  assert.ok(screen.getByTestId("confirm-s1-mixed-track-warning-icon"));
  assert.equal(screen.queryByTestId("confirm-s1-mixed-track-resolved-icon"), null);
  assert.ok(warning.textContent?.includes("检测到混选了 2 条不同轨道"));
  assert.ok(warning.textContent?.includes("Track 84 · 升轨"));
  assert.ok(warning.textContent?.includes("Track 11 · 降轨"));

  const layoutSummary1 = screen.getByTestId("confirm-summary-layout");
  assert.equal(layoutSummary1.textContent, "按轨道分子文件夹保存");

  const subdirCb = screen.getByTestId("confirm-checkbox-s1-group-by-track-subdir") as HTMLInputElement;
  assert.equal(subdirCb.checked, true);
  assert.equal(precheckGroupFlag, true);
  const preview = screen.getByTestId("confirm-s1-track-subdir-preview");
  assert.ok(preview.textContent?.includes("/data/s1-burst-out/T084_ASC/"));
  assert.ok(preview.textContent?.includes("/data/s1-burst-out/T011_DESC/"));

  // Unchecking split-by-track immediately updates top summary back to direct save mode.
  await act(async () => {
    fireEvent.click(subdirCb);
  });
  assert.equal(subdirCb.checked, false);
  assert.equal(layoutSummary1.textContent, "直接保存到所选文件夹");
  await act(async () => {
    fireEvent.click(subdirCb);
  });
  assert.equal(subdirCb.checked, true);
  assert.equal(layoutSummary1.textContent, "按轨道分子文件夹保存");

  await act(async () => {
    fireEvent.click(screen.getByTestId("confirm-checkbox-s1-reconstruct-safe"));
  });
  await waitFor(() => {
    assert.ok(screen.getByTestId("confirm-s1-safe-sbas-summary"));
  });
  const sbasText = screen.getByTestId("confirm-s1-safe-sbas-summary").textContent ?? "";
  assert.ok(sbasText.includes("Track 84 · 升轨 · IW1 (VV)"), `expected Track 84 ASC in SBAS: ${sbasText}`);
  assert.ok(sbasText.includes("Track 11 · 降轨 · IW2 (VV)"), `expected Track 11 DESC in SBAS: ${sbasText}`);
  const completeDateSpans = screen.getAllByTestId("confirm-s1-safe-sbas-complete-dates");
  assert.equal(completeDateSpans.length, 2);
  for (const span of completeDateSpans) {
    assert.ok(span.className.includes("whitespace-nowrap"));
    assert.ok(span.className.includes("tabular-nums"));
    assert.match(span.textContent ?? "", /· 完整时相 \d+\/\d+/);
  }

  await act(async () => {
    fireEvent.click(screen.getByRole("button", { name: /创建下载任务/ }));
  });
  await waitFor(() => {
    assert.ok(confirmedAll !== null);
  });
  assert.equal(confirmedAll!.groupByTrackSubdir, true);
  assert.equal(confirmedAll!.selectedProductCount, 4);
  view1.unmount();

  let confirmedSingleTrack: ConfirmedDownloadTaskDraft | null = null;
  const view2 = render(
    React.createElement(DownloadDestinationConfirmation, {
      draft: makeBurstDraft([t84d1, t84d2, t11d1, t11d2]),
      selectedScenes,
      chooseDirectory: async () => null,
      onCancel: () => {},
      onConfirm: async (c) => {
        confirmedSingleTrack = c;
      },
    }),
  );
  await act(async () => {
    fireEvent.click(screen.getByTestId("confirm-checkbox-s1-reconstruct-safe"));
  });
  await act(async () => {
    fireEvent.click(screen.getByTestId("confirm-s1-track-filter-T084_ASC"));
  });

  assert.equal(screen.queryByTestId("confirm-s1-track-subdir-section"), null);
  assert.equal(screen.getByTestId("confirm-summary-layout").textContent, "直接保存到所选文件夹");
  const resolvedBanner = screen.getByTestId("confirm-s1-mixed-track-warning");
  assert.equal(resolvedBanner.getAttribute("data-state"), "resolved");
  assert.ok(resolvedBanner.className.includes("border-sp-accent/30"));
  assert.ok(resolvedBanner.className.includes("bg-sp-accent/10"));
  assert.equal(resolvedBanner.className.includes("warning"), false);
  assert.ok(screen.getByTestId("confirm-s1-mixed-track-resolved-icon"));
  assert.equal(screen.queryByTestId("confirm-s1-mixed-track-warning-icon"), null);
  assert.ok(
    resolvedBanner.textContent?.includes("原勾选包含 2 条不同轨道，当前已仅保留 Track 84 · 升轨（2 景）"),
    `expected resolved banner copy, got: ${resolvedBanner.textContent}`,
  );
  // All filter pills stay visible and clickable.
  assert.ok(screen.getByTestId("confirm-s1-track-filter-all"));
  assert.ok(screen.getByTestId("confirm-s1-track-filter-T084_ASC"));
  assert.ok(screen.getByTestId("confirm-s1-track-filter-T011_DESC"));
  await waitFor(() => {
    const filteredSbas = screen.getByTestId("confirm-s1-safe-sbas-summary").textContent ?? "";
    assert.ok(filteredSbas.includes("Track 84 · 升轨"));
    assert.equal(filteredSbas.includes("Track 11 · 降轨"), false);
  });

  // Clicking back to All restores warning banner and split-by-track save mode.
  await act(async () => {
    fireEvent.click(screen.getByTestId("confirm-s1-track-filter-all"));
  });
  assert.equal(screen.getByTestId("confirm-s1-mixed-track-warning").getAttribute("data-state"), "warning");
  assert.ok(screen.getByTestId("confirm-s1-mixed-track-warning-icon"));
  assert.equal(screen.getByTestId("confirm-summary-layout").textContent, "按轨道分子文件夹保存");

  // Re-select Track 84 before confirming single-track submission.
  await act(async () => {
    fireEvent.click(screen.getByTestId("confirm-s1-track-filter-T084_ASC"));
  });

  await act(async () => {
    fireEvent.click(screen.getByRole("button", { name: /创建下载任务/ }));
  });
  await waitFor(() => {
    assert.ok(confirmedSingleTrack !== null);
  });
  assert.deepEqual(confirmedSingleTrack!.selectedProductIds, [t84d1, t84d2]);
  assert.equal(confirmedSingleTrack!.selectedProductCount, 2);
  assert.equal(confirmedSingleTrack!.groupByTrackSubdir, undefined);
  view2.unmount();
});

test("Requirement 2: collapsed single-burst summary, expandable details, opt-in ASF ESD lookup with boundary partial fallback and lossless uncheck revert", async () => {
  setCurrentLocale("zh-CN");
  const d1 = "S1A_021658_IW1_20260904T100931_VV_A001-BURST";
  const d2 = "S1A_021658_IW1_20260916T100931_VV_A002-BURST";
  const d3 = "S1A_021658_IW1_20260928T100931_VV_A003-BURST";
  const n1 = "S1A_021659_IW1_20260904T100934_VV_N001-BURST";
  const n2 = "S1A_021659_IW1_20260916T100934_VV_N002-BURST";
  const selectedScenes = [
    { scene_id: d1, product_key: d1, provider: "asf.catalog", dataset: "SLC-BURST", acquisition_datetime: "2026-09-04T10:09:31Z", platform: "S1A", orbit_direction: "ASCENDING", relative_orbit: 84, polarization: "VV" },
    { scene_id: d2, product_key: d2, provider: "asf.catalog", dataset: "SLC-BURST", acquisition_datetime: "2026-09-16T10:09:31Z", platform: "S1A", orbit_direction: "ASCENDING", relative_orbit: 84, polarization: "VV" },
    { scene_id: d3, product_key: d3, provider: "asf.catalog", dataset: "SLC-BURST", acquisition_datetime: "2026-09-28T10:09:31Z", platform: "S1A", orbit_direction: "ASCENDING", relative_orbit: 84, polarization: "VV" },
  ];

  let lookupCalls = 0;
  const mockLookup = async () => {
    lookupCalls += 1;
    return {
      neighbors: [
        {
          product_id: n1,
          anchor_source_item_id: d1,
          direction: "+1",
          platform: "S1A",
          acquisition_datetime: "2026-09-04T10:09:34Z",
          acquisition_date: "2026-09-04",
          relative_orbit: 84,
          pass_direction: "ASCENDING",
          subswath: "IW1",
          polarization: "VV",
          relative_burst_id: 21659,
          full_burst_id: "084_021659_IW1",
          tiff_url: "mock://burst/n1.tiff",
          tiff_file_name: `${n1}.tiff`,
          tiff_size_bytes: 32_000_000,
          xml_url: "mock://burst/n1.xml",
          xml_file_name: `${n1}.xml`,
          xml_size_bytes: 512_000,
        },
        {
          product_id: n2,
          anchor_source_item_id: d2,
          direction: "+1",
          platform: "S1A",
          acquisition_datetime: "2026-09-16T10:09:34Z",
          acquisition_date: "2026-09-16",
          relative_orbit: 84,
          pass_direction: "ASCENDING",
          subswath: "IW1",
          polarization: "VV",
          relative_burst_id: 21659,
          full_burst_id: "084_021659_IW1",
          tiff_url: "mock://burst/n2.tiff",
          tiff_file_name: `${n2}.tiff`,
          tiff_size_bytes: 32_000_000,
          xml_url: "mock://burst/n2.xml",
          xml_file_name: `${n2}.xml`,
          xml_size_bytes: 512_000,
        },
      ],
      stacks: [
        {
          track_number: 84,
          pass_direction: "ASCENDING",
          subswath: "IW1",
          polarization: "VV",
          chosen_direction: "+1",
          chosen_neighbor_burst_ids: [21659],
          total_dates: 3,
          covered_dates: 2,
          missing_boundary_dates: ["2026-09-28"],
          estimated_added_bytes: 65_024_000,
        },
      ],
      total_single_burst_dates: 3,
      covered_dates: 2,
      missing_boundary_dates: 1,
      estimated_added_bytes: 65_024_000,
    };
  };

  let confirmedWithAsf: ConfirmedDownloadTaskDraft | null = null;
  const view = render(
    React.createElement(DownloadDestinationConfirmation, {
      draft: makeBurstDraft([d1, d2, d3]),
      selectedScenes,
      lookupS1BurstEsdNeighbors: mockLookup,
      chooseDirectory: async () => null,
      onCancel: () => {},
      onConfirm: async (c) => {
        confirmedWithAsf = c;
      },
    }),
  );

  await act(async () => {
    fireEvent.click(screen.getByTestId("confirm-checkbox-s1-reconstruct-safe"));
  });
  await waitFor(() => {
    assert.ok(screen.getByTestId("confirm-s1-safe-esd-single-burst-summary"));
  });

  assert.equal(screen.queryByTestId("confirm-s1-safe-esd-details-list"), null);
  await act(async () => {
    fireEvent.click(screen.getByTestId("confirm-s1-safe-esd-details-toggle"));
  });
  assert.ok(screen.getByTestId("confirm-s1-safe-esd-details-list"));
  assert.equal(lookupCalls, 0, "ASF lookup must NOT fire before user checks opt-in toggle");

  const asfCb = screen.getByTestId("confirm-checkbox-s1-esd-asf-lookup") as HTMLInputElement;
  await act(async () => {
    fireEvent.click(asfCb);
  });
  await waitFor(() => {
    assert.ok(screen.getByTestId("confirm-s1-safe-esd-asf-summary"));
  });
  assert.equal(lookupCalls, 1);
  const asfSummaryText = screen.getByTestId("confirm-s1-safe-esd-asf-summary").textContent ?? "";
  assert.ok(asfSummaryText.includes("已补齐 2/3 期，1 期位于条带边界无邻居（保持单 Burst）"));
  assert.ok(asfSummaryText.includes("+1 (21659)"));
  await waitFor(() => {
    assert.ok((screen.getByTestId("confirm-s1-safe-plan-summary").textContent ?? "").includes("5"));
  });

  await act(async () => {
    fireEvent.click(asfCb);
  });
  assert.equal(screen.queryByTestId("confirm-s1-safe-esd-asf-summary"), null);
  await waitFor(() => {
    assert.ok((screen.getByTestId("confirm-s1-safe-plan-summary").textContent ?? "").includes("3"));
  });

  await act(async () => {
    fireEvent.click(asfCb);
  });
  await waitFor(() => {
    assert.ok(screen.getByTestId("confirm-s1-safe-esd-asf-summary"));
  });
  await act(async () => {
    fireEvent.click(screen.getByRole("button", { name: /创建下载任务/ }));
  });
  await waitFor(() => {
    assert.ok(confirmedWithAsf !== null);
  });
  assert.equal(confirmedWithAsf!.reconstructSafe, true);
  assert.equal(confirmedWithAsf!.extraS1EsdBursts?.length, 2);
  assert.equal(confirmedWithAsf!.extraS1EsdBursts?.[0]?.product_id, n1);
  assert.equal(confirmedWithAsf!.extraS1EsdBursts?.[1]?.product_id, n2);
  view.unmount();
});

function makeBurstScene(
  id: string,
  acquisition_datetime: string,
  relative_orbit: number,
  orbit_direction: string,
): SceneRow {
  return {
    scene_id: id,
    product_key: id,
    provider: "asf.catalog",
    dataset: "SLC-BURST",
    acquisition_datetime,
    platform: "S1A",
    orbit_direction,
    relative_orbit,
    polarization: "VV",
  } as SceneRow;
}

test("multi-page all_matching uses backend track_summaries and keeps all_matching scope + predicate on single-track pill click", async () => {
  const page1OnlyBurst = "S1A_052600_IW2_20240115T012345_VV_A000-BURST";
  const page1Scenes: SceneRow[] = [
    makeBurstScene(page1OnlyBurst, "2024-01-15T01:23:45Z", 84, "ASCENDING"),
  ];
  const predicateCalls: Array<Record<string, unknown> | null> = [];
  const precheckFilterCalls: Array<{
    selectedIds: readonly string[] | null;
    predicate: Record<string, unknown> | null;
  }> = [];
  let confirmed: ConfirmedDownloadTaskDraft | null = null;

  const allMatchDraft = createDownloadAcquisitionDraft({
    sourceBatchId: "batch-multipage-tracks",
    sourceBatchRevision: 0,
    selectionScope: "all_matching",
    selectedProductIds: [page1OnlyBurst],
    selectedProductCount: 65,
    allMatchPreview: {
      batch_id: "batch-multipage-tracks",
      revision: 0,
      batch_total_count: 65,
      matched_count: 65,
      excluded_count: 0,
      skipped_active_count: 0,
      rejected_count: 0,
      admissible_count: 65,
      known_bytes: 65_000_000,
      unknown_size_count: 0,
      selection_digest: "digest-all-65",
      track_summaries: [
        { relative_orbit: 84, pass_direction: "ASCENDING", count: 40, admissible_count: 40 },
        { relative_orbit: 157, pass_direction: "DESCENDING", count: 25, admissible_count: 25 },
      ],
    },
    acquisition: {
      kind: "burst",
      frozenParameters: { reconstruct_safe: false },
    },
    destinationPrefill: "/data/multipage",
    layout: "direct",
    taskPolicy: "manual",
    concurrency: 2,
  });

  const view = render(
    React.createElement(DownloadDestinationConfirmation, {
      draft: allMatchDraft,
      selectedScenes: page1Scenes,
      onAllMatchPredicateChange: (p) => {
        predicateCalls.push((p as Record<string, unknown> | null) ?? null);
      },
      onPrecheckFilterChange: (f) => {
        precheckFilterCalls.push({
          selectedIds: f.selectedIds,
          predicate: (f.predicate as Record<string, unknown> | null) ?? null,
        });
      },
      chooseDirectory: async () => null,
      onCancel: () => {},
      onConfirm: async (c) => {
        confirmed = c;
      },
    }),
  );

  // Mixed-track warning must appear even though page-1 scenes only contain T084!
  assert.ok(screen.getByTestId("confirm-s1-mixed-track-warning"));
  const track157Btn = screen.getByTestId("confirm-s1-track-filter-T157_DESC");
  assert.ok((track157Btn.textContent ?? "").includes("25"));

  await act(async () => {
    fireEvent.click(track157Btn);
  });

  assert.equal(predicateCalls.length, 1);
  assert.deepEqual(predicateCalls[0], {
    version: 1,
    relative_orbit: 157,
    orbit_direction: "descending",
  });
  assert.equal(precheckFilterCalls.length, 1);
  assert.equal(precheckFilterCalls[0].selectedIds, null);
  assert.deepEqual(precheckFilterCalls[0].predicate, {
    version: 1,
    relative_orbit: 157,
    orbit_direction: "descending",
  });

  await act(async () => {
    fireEvent.click(screen.getByRole("button", { name: /创建下载任务/ }));
  });
  await waitFor(() => {
    assert.ok(confirmed !== null);
  });
  assert.equal(confirmed!.selectionScope, "all_matching");
  assert.deepEqual(confirmed!.allMatchPredicate, {
    version: 1,
    relative_orbit: 157,
    orbit_direction: "descending",
  });
  view.unmount();
});

test("checked mode single-track pill click syncs narrowed selectedIds into onPrecheckFilterChange", async () => {
  const b84 = "S1A_052600_IW2_20240115T012345_VV_A000-BURST";
  const b157 = "S1A_061200_IW2_20240116T101112_VV_D000-BURST";
  const selectedScenes: SceneRow[] = [
    makeBurstScene(b84, "2024-01-15T01:23:45Z", 84, "ASCENDING"),
    makeBurstScene(b157, "2024-01-16T10:11:12Z", 157, "DESCENDING"),
  ];
  const precheckFilterCalls: Array<{
    selectedIds: readonly string[] | null;
    predicate: Record<string, unknown> | null;
  }> = [];

  const view = render(
    React.createElement(DownloadDestinationConfirmation, {
      draft: makeBurstDraft([b84, b157]),
      selectedScenes,
      onPrecheckFilterChange: (f) => {
        precheckFilterCalls.push({
          selectedIds: f.selectedIds,
          predicate: (f.predicate as Record<string, unknown> | null) ?? null,
        });
      },
      chooseDirectory: async () => null,
      onCancel: () => {},
      onConfirm: async () => {},
    }),
  );

  await act(async () => {
    fireEvent.click(screen.getByTestId("confirm-s1-track-filter-T084_ASC"));
  });
  assert.equal(precheckFilterCalls.length, 1);
  assert.deepEqual(precheckFilterCalls[0].selectedIds, [b84]);
  assert.equal(precheckFilterCalls[0].predicate, null);
  view.unmount();
});

test("SBAS track summary omits pass direction suffix when pass_direction is unknown", async () => {
  const b1 = "S1A_021658_IW1_20260904T001234_VV_ABCD-BURST";
  const b2 = "S1A_021659_IW1_20260904T001237_VV_ABCD-BURST";
  const b3 = "S1A_021658_IW1_20260916T001234_VV_EFGH-BURST";
  const b4 = "S1A_021659_IW1_20260916T001237_VV_EFGH-BURST";
  const selectedScenes: SceneRow[] = [
    makeBurstScene(b1, "2026-09-04T00:12:34Z", 84, ""),
    makeBurstScene(b2, "2026-09-04T00:12:37Z", 84, ""),
    makeBurstScene(b3, "2026-09-16T00:12:34Z", 84, ""),
    makeBurstScene(b4, "2026-09-16T00:12:37Z", 84, ""),
  ];

  const view = render(
    React.createElement(DownloadDestinationConfirmation, {
      draft: makeBurstDraft([b1, b2, b3, b4]),
      selectedScenes,
      chooseDirectory: async () => null,
      onCancel: () => {},
      onConfirm: async () => {},
    }),
  );

  await act(async () => {
    fireEvent.click(screen.getByTestId("confirm-checkbox-s1-reconstruct-safe"));
  });
  await waitFor(() => {
    assert.ok(screen.getByTestId("confirm-s1-safe-sbas-summary"));
  });
  const sbasText = screen.getByTestId("confirm-s1-safe-sbas-summary").textContent ?? "";
  assert.ok(sbasText.includes("84"), `expected Track 84 in SBAS summary, got: ${sbasText}`);
  assert.equal(
    sbasText.includes("降轨"),
    false,
    `unknown pass direction must not fabricate 降轨, got: ${sbasText}`,
  );
  assert.equal(
    sbasText.includes("升轨"),
    false,
    `unknown pass direction must not fabricate 升轨, got: ${sbasText}`,
  );
  view.unmount();
});

test("submit button is disabled while ASF ESD neighbor lookup is loading and re-enabled on resolve", async () => {
  const d1 = "S1A_021658_IW1_20260904T001234_VV_1111-BURST";
  const selectedScenes: SceneRow[] = [
    makeBurstScene(d1, "2026-09-04T00:12:34Z", 84, "ASCENDING"),
  ];

  let resolveLookup!: (res: DesktopS1BurstEsdNeighborLookupResponse) => void;
  const mockLookup = async () =>
    new Promise<DesktopS1BurstEsdNeighborLookupResponse>((resolve) => {
      resolveLookup = resolve;
    });

  const view = render(
    React.createElement(DownloadDestinationConfirmation, {
      draft: makeBurstDraft([d1]),
      selectedScenes,
      lookupS1BurstEsdNeighbors: mockLookup,
      chooseDirectory: async () => null,
      onCancel: () => {},
      onConfirm: async () => {},
    }),
  );

  await act(async () => {
    fireEvent.click(screen.getByTestId("confirm-checkbox-s1-reconstruct-safe"));
  });
  await waitFor(() => {
    assert.ok(screen.getByTestId("confirm-checkbox-s1-esd-asf-lookup"));
  });

  const submitBtn = screen.getByRole("button", { name: /创建下载任务/ }) as HTMLButtonElement;
  assert.equal(submitBtn.disabled, false);

  await act(async () => {
    fireEvent.click(screen.getByTestId("confirm-checkbox-s1-esd-asf-lookup"));
  });

  // While ASF lookup is in flight, submit button must be disabled.
  await waitFor(() => {
    assert.equal(submitBtn.disabled, true);
  });

  await act(async () => {
    resolveLookup({
      stacks: [],
      neighbors: [],
      total_single_burst_dates: 1,
      covered_dates: 0,
      missing_boundary_dates: 1,
      estimated_added_bytes: 0,
    });
  });

  // Once ASF lookup completes, submit button is re-enabled.
  await waitFor(() => {
    assert.equal(submitBtn.disabled, false);
  });
  view.unmount();
});

test("companion DEM/GACOS/Orbit envelope expands to cover ASF ESD neighbor footprint & cross-midnight date and narrows on single-track quick filter", async () => {
  setCurrentLocale("zh-CN");
  const anchorT84 = "S1A_021658_IW1_20240115T235958_VV_A001-BURST";
  const neighborT84 = "S1A_021659_IW1_20240116T000001_VV_N001-BURST";
  const otherTrackT157 = "S1A_061200_IW2_20240120T101500_VV_D001-BURST";

  const polygonFor = (w: number, s: number, e: number, n: number) => ({
    type: "Polygon",
    coordinates: [[[w, s], [e, s], [e, n], [w, n], [w, s]]],
  });

  const anchorScene: SceneRow = {
    ...makeBurstScene(anchorT84, "2024-01-15T23:59:58Z", 84, "ASCENDING"),
    footprint_bbox: { west: 110.0, south: 29.0, east: 110.5, north: 29.3 },
    footprint_geojson: polygonFor(110.0, 29.0, 110.5, 29.3),
  };
  const otherTrackScene: SceneRow = {
    ...makeBurstScene(otherTrackT157, "2024-01-20T10:15:00Z", 157, "DESCENDING"),
    footprint_bbox: { west: 115.0, south: 34.0, east: 115.5, north: 34.5 },
    footprint_geojson: polygonFor(115.0, 34.0, 115.5, 34.5),
  };

  const mockLookup = async (): Promise<DesktopS1BurstEsdNeighborLookupResponse> => ({
    neighbors: [
      {
        product_id: neighborT84,
        anchor_source_item_id: anchorT84,
        parent_scene_id: "S1A_IW_SLC__1SDV_20240116T000000_20240116T000027_052123_064CE1_BBBB",
        direction: "+1",
        platform: "S1A",
        acquisition_datetime: "2024-01-16T00:00:01Z",
        acquisition_date: "2024-01-16",
        relative_orbit: 84,
        pass_direction: "ASCENDING",
        subswath: "IW1",
        polarization: "VV",
        relative_burst_id: 21659,
        full_burst_id: "084_021659_IW1",
        tiff_url: "mock://burst/n1.tiff",
        tiff_file_name: `${neighborT84}.tiff`,
        tiff_size_bytes: 32_000_000,
        xml_url: "mock://burst/n1.xml",
        xml_file_name: `${neighborT84}.xml`,
        xml_size_bytes: 512_000,
        footprint_geojson: polygonFor(110.0, 29.3, 110.5, 29.6),
        bbox: [110.0, 29.3, 110.5, 29.6],
      },
    ],
    stacks: [
      {
        track_number: 84,
        pass_direction: "ASCENDING",
        subswath: "IW1",
        polarization: "VV",
        chosen_direction: "+1",
        chosen_neighbor_burst_ids: [21659],
        total_dates: 1,
        covered_dates: 1,
        missing_boundary_dates: [],
        estimated_added_bytes: 32_512_000,
      },
    ],
    total_single_burst_dates: 1,
    covered_dates: 1,
    missing_boundary_dates: 0,
    estimated_added_bytes: 32_512_000,
  });

  let confirmed: ConfirmedDownloadTaskDraft | null = null;
  let companionRequest: {
    includeOrbit: boolean;
    includeGacos: boolean;
    includeDem: boolean;
    scenes?: readonly SceneRow[];
    envelopeScenes?: boolean;
  } | null = null;

  const view = render(
    React.createElement(DownloadDestinationConfirmation, {
      draft: makeBurstDraft([anchorT84, otherTrackT157], {
        allow_companion_orbit: true,
        allow_companion_gacos: true,
      }),
      selectedScenes: [anchorScene, otherTrackScene],
      lookupS1BurstEsdNeighbors: mockLookup,
      chooseDirectory: async () => null,
      onCancel: () => {},
      onConfirm: async (c) => {
        confirmed = c;
      },
      onConfirmSarCompanions: async (req) => {
        companionRequest = req;
      },
    }),
  );

  // 1. Narrow to Track 84 via single-track quick filter (excludes Track 157 at [115, 34, 115.5, 34.5] & 2024-01-20).
  await act(async () => {
    fireEvent.click(screen.getByTestId("confirm-s1-track-filter-T084_ASC"));
  });

  // 2. Enable .SAFE reconstruction, ASF ESD neighbor lookup, companion GACOS and companion DEM.
  await act(async () => {
    fireEvent.click(screen.getByTestId("confirm-checkbox-s1-reconstruct-safe"));
  });
  await waitFor(() => {
    assert.ok(screen.getByTestId("confirm-checkbox-s1-esd-asf-lookup"));
  });
  await act(async () => {
    fireEvent.click(screen.getByTestId("confirm-checkbox-s1-esd-asf-lookup"));
  });
  await waitFor(() => {
    assert.ok(screen.getByTestId("confirm-s1-safe-esd-asf-summary"));
  });
  await act(async () => {
    fireEvent.click(screen.getByTestId("confirm-checkbox-gacos"));
    fireEvent.click(screen.getByTestId("confirm-checkbox-dem"));
  });

  // 3. Submit and verify finalCompanionScenes + companion DEM/GACOS bbox expansion & Track 157 exclusion.
  await act(async () => {
    fireEvent.click(screen.getByRole("button", { name: /创建下载任务/ }));
  });
  await waitFor(() => {
    assert.ok(confirmed !== null);
    assert.ok(companionRequest !== null);
  });

  const finalScenes = confirmed!.finalCompanionScenes ?? [];
  const finalIds = finalScenes.map((s) => s.scene_id);
  assert.deepEqual(finalIds, [anchorT84, neighborT84]);
  assert.equal(finalIds.includes(otherTrackT157), false, "Track 157 must be excluded after single-track quick filter");
  assert.deepEqual(
    finalScenes.map((s) => (s.acquisition_datetime ?? "").slice(0, 10)),
    ["2024-01-15", "2024-01-16"],
  );
  assert.equal(companionRequest!.includeDem, true);
  assert.equal(companionRequest!.includeGacos, true);
  assert.equal(companionRequest!.envelopeScenes, true);
  assert.deepEqual(
    (companionRequest!.scenes ?? []).map((s) => s.scene_id),
    [anchorT84, neighborT84],
  );

  // Companion DEM bbox must strictly expand from a small user AOI [110.1, 29.1, 110.4, 29.2] to [110.0, 29.0, 110.5, 29.6].
  const smallAoi = { west: 110.1, south: 29.1, east: 110.4, north: 29.2 };
  const demExtent = resolveAuxiliaryExtent("study_area", smallAoi, finalScenes, undefined, { envelopeScenes: true });
  assert.deepEqual(demExtent, { west: 110.0, south: 29.0, east: 110.5, north: 29.6, crs: "EPSG:4326" });

  // Companion GACOS extent GeoJSON must likewise envelope [110.0, 29.0, 110.5, 29.6].
  const gacosGeojson = resolveAuxiliaryExtentGeojson("study_area", smallAoi, null, finalScenes, { envelopeScenes: true });
  assert.ok(gacosGeojson !== null);
  const ring = (gacosGeojson as { coordinates: number[][][] }).coordinates[0];
  const lons = ring.map((pt) => pt[0]);
  const lats = ring.map((pt) => pt[1]);
  assert.equal(Math.min(...lons), 110.0);
  assert.equal(Math.max(...lons), 110.5);
  assert.equal(Math.min(...lats), 29.0);
  assert.equal(Math.max(...lats), 29.6);
  view.unmount();
});

test("Carbon R2 P1-1: multi-page all_matching Track 157 on Page 2 produces non-empty DEM bbox, GACOS dates+bbox, and .SAFE plan", async () => {
  // Simulate 65 scenes across 2 pages:
  //   Page 1 (in memory): 50 Track 84 ASC scenes at [100.0, 20.0, 100.5, 20.5]
  //   Page 2 (only in backend BatchAllMatchPreview.s1_burst_items): 15 Track 157 DESC scenes at [105.0, 25.0, 105.8, 25.9]
  const page1Track84Scenes: SceneRow[] = Array.from({ length: 50 }, (_, idx) => {
    const sid = `S1A_${String(135000 + idx).padStart(6, "0")}_IW1_20250401T100928_VV_E764-BURST`;
    return {
      ...makeBurstScene(sid, "2025-04-01T10:09:28Z", 84, "ASCENDING"),
      product_key: `ASF::SLC-BURST::${sid}`,
      footprint_bbox: { west: 100.0, south: 20.0, east: 100.5, north: 20.5 },
    } as SceneRow;
  });

  const page2Track157BurstItems = Array.from({ length: 15 }, (_, idx) => {
    const sid = `S1A_${String(135050 + idx).padStart(6, "0")}_IW1_${idx % 2 === 0 ? "20250615T221015" : "20250627T221015"}_VV_E764-BURST`;
    return {
      item_id: `ASF::SLC-BURST::${sid}`,
      scene_id: sid,
      acquisition_datetime: idx % 2 === 0 ? "2025-06-15T22:10:15Z" : "2025-06-27T22:10:15Z",
      relative_orbit: 157,
      pass_direction: "DESCENDING",
      polarization: "VV",
      subswath: "IW1",
      platform: "Sentinel-1A",
      bbox: [105.0, 25.0, 105.8, 25.9] as [number, number, number, number],
    };
  });

  const baseAllMatchPreview = {
    batch_id: "batch-multipage-p1-1",
    revision: 1,
    batch_total_count: 65,
    matched_count: 65,
    excluded_count: 0,
    skipped_active_count: 0,
    rejected_count: 0,
    admissible_count: 65,
    known_bytes: 65 * 50_000_000,
    unknown_size_count: 0,
    selection_digest: "digest-all-65",
    track_summaries: [
      { relative_orbit: 84, pass_direction: "ASCENDING", count: 50, admissible_count: 50 },
      { relative_orbit: 157, pass_direction: "DESCENDING", count: 15, admissible_count: 15 },
    ],
    companion_union_bbox: [100.0, 20.0, 105.8, 25.9] as [number, number, number, number],
    companion_dates: ["2025-04-01", "2025-06-15", "2025-06-27"],
    s1_burst_items: [
      ...page1Track84Scenes.map((s) => ({
        item_id: s.product_key!,
        scene_id: s.scene_id,
        acquisition_datetime: s.acquisition_datetime ?? null,
        relative_orbit: 84,
        pass_direction: "ASCENDING",
        polarization: "VV",
        subswath: "IW1",
        platform: "Sentinel-1A",
        bbox: [100.0, 20.0, 100.5, 20.5] as [number, number, number, number],
      })),
      ...page2Track157BurstItems,
    ],
  };

  const track157Preview = {
    ...baseAllMatchPreview,
    matched_count: 15,
    admissible_count: 15,
    known_bytes: 15 * 50_000_000,
    selection_digest: "digest-track-157",
    track_summaries: [
      { relative_orbit: 157, pass_direction: "DESCENDING", count: 15, admissible_count: 15 },
    ],
    companion_union_bbox: [105.0, 25.0, 105.8, 25.9] as [number, number, number, number],
    companion_dates: ["2025-06-15", "2025-06-27"],
    s1_burst_items: page2Track157BurstItems,
  };

  const { computeLocalS1BurstSafePlan } = await import("../lib/s1BurstSafePlanFallback");
  const plannedBurstIds: string[][] = [];
  let confirmed: ConfirmedDownloadTaskDraft | null = null;
  const mockPlanS1BurstSafe: NonNullable<React.ComponentProps<typeof DownloadDestinationConfirmation>["planS1BurstSafe"]> = async (req) => {
    plannedBurstIds.push(req.selected_bursts.map((s) => s.burst_id));
    return computeLocalS1BurstSafePlan(req);
  };
  const makeDraft = (preview: typeof baseAllMatchPreview) =>
    createDownloadAcquisitionDraft({
      sourceBatchId: "batch-multipage-p1-1",
      sourceBatchRevision: 1,
      destinationPrefill: "/data/s1-burst-multipage-p1-1",
      layout: "direct",
      taskPolicy: "asf_burst",
      concurrency: 2,
      selectionScope: "all_matching",
      selectedProductIds: [],
      selectedProductCount: preview.admissible_count,
      allMatchPreview: preview,
      frozenSelectedScenes: page1Track84Scenes,
      acquisition: {
        kind: "burst",
        frozenParameters: {
          allow_companion_orbit: true,
          download_orbit: true,
          allow_companion_gacos: true,
          request_gacos: true,
          allow_companion_dem: true,
          download_dem: true,
        },
      },
    });

  const view = render(
    <DownloadDestinationConfirmation
      draft={makeDraft(baseAllMatchPreview)}
      defaultOutputRoot="/data/s1-burst-multipage-p1-1"
      selectedScenes={page1Track84Scenes}
      candidateScenes={page1Track84Scenes}
      planS1BurstSafe={mockPlanS1BurstSafe}
      onAllMatchPredicateChange={(pred) => {
        const nextPreview = pred?.relative_orbit === 157 ? track157Preview : baseAllMatchPreview;
        view.rerender(
          <DownloadDestinationConfirmation
            draft={makeDraft(nextPreview)}
            defaultOutputRoot="/data/s1-burst-multipage-p1-1"
            selectedScenes={page1Track84Scenes}
            candidateScenes={page1Track84Scenes}
            planS1BurstSafe={mockPlanS1BurstSafe}
            onCancel={() => {}}
            onConfirm={async (c) => {
              confirmed = c;
            }}
          />,
        );
      }}
      onCancel={() => {}}
      onConfirm={async (c) => {
        confirmed = c;
      }}
    />,
  );

  // Select Track 157 (which exists ONLY on Page 2, NOT in Page 1's page1Track84Scenes!).
  const track157Btn = await screen.findByRole("button", { name: /Track 157/ });
  await act(async () => {
    fireEvent.click(track157Btn);
  });

  // Enable .SAFE reconstruction and verify planS1BurstSafe receives all 15 Page 2 bursts.
  const safeCheckbox = screen.getByTestId("confirm-checkbox-s1-reconstruct-safe");
  await act(async () => {
    fireEvent.click(safeCheckbox);
  });
  await waitFor(() => {
    assert.ok(
      plannedBurstIds.some((ids) => ids.length === 15 && ids.every((id) => id.includes("202506"))),
      "expected planS1BurstSafe to plan over all 15 Track 157 Page 2 bursts",
    );
  });

  // Confirm and verify finalCompanionScenes covers Page 2's 15 Track 157 scenes + non-empty DEM/GACOS bbox & dates.
  await act(async () => {
    fireEvent.click(screen.getByRole("button", { name: /创建下载任务/ }));
  });
  await waitFor(() => {
    assert.ok(confirmed !== null);
  });
  const finalScenes = confirmed!.finalCompanionScenes ?? [];
  assert.equal(finalScenes.length, 15, "finalCompanionScenes must contain all 15 Page 2 Track 157 scenes");
  const demExtent = resolveAuxiliaryExtent("scene_coverage", null, finalScenes, undefined, { envelopeScenes: true });
  assert.deepEqual(demExtent, { west: 105.0, south: 25.0, east: 105.8, north: 25.9, crs: "EPSG:4326" });
  const gacosDates = Array.from(new Set(finalScenes.map((s) => (s.acquisition_datetime ?? "").slice(0, 10)))).sort();
  assert.deepEqual(gacosDates, ["2025-06-15", "2025-06-27"]);
  view.unmount();
});

test("all_matching single-track pill synchronously filters allMatchAuthoritativeBurstScenes before async preview resolves", async () => {
  const track84Items = Array.from({ length: 3 }, (_, idx) => ({
    item_id: `ASF::SLC-BURST::S1A_${135000 + idx}_IW1_20250501T100000_VV_E764-BURST`,
    scene_id: `S1A_${135000 + idx}_IW1_20250501T100000_VV_E764-BURST`,
    acquisition_datetime: "2025-05-01T10:00:00Z",
    relative_orbit: 84,
    pass_direction: "ASCENDING",
    polarization: "VV",
    subswath: "IW1",
    platform: "Sentinel-1A",
    bbox: [100.0, 20.0, 100.5, 20.5] as [number, number, number, number],
  }));
  const track157Items = Array.from({ length: 2 }, (_, idx) => ({
    item_id: `ASF::SLC-BURST::S1A_${135100 + idx}_IW1_20250615T110000_VV_E764-BURST`,
    scene_id: `S1A_${135100 + idx}_IW1_20250615T110000_VV_E764-BURST`,
    acquisition_datetime: "2025-06-15T11:00:00Z",
    relative_orbit: 157,
    pass_direction: "DESCENDING",
    polarization: "VV",
    subswath: "IW1",
    platform: "Sentinel-1A",
    bbox: [105.0, 25.0, 105.8, 25.9] as [number, number, number, number],
  }));
  const mixedPreview: BatchAllMatchPreview = {
    batch_id: "batch-sync-filter-p2-3",
    revision: 0,
    batch_total_count: 5,
    matched_count: 5,
    excluded_count: 0,
    skipped_active_count: 0,
    rejected_count: 0,
    admissible_count: 5,
    known_bytes: 5000,
    unknown_size_count: 0,
    selection_digest: "digest-mixed-5",
    track_summaries: [
      { relative_orbit: 84, pass_direction: "ASCENDING", count: 3, admissible_count: 3 },
      { relative_orbit: 157, pass_direction: "DESCENDING", count: 2, admissible_count: 2 },
    ],
    companion_union_bbox: [100.0, 20.0, 105.8, 25.9],
    companion_dates: ["2025-05-01", "2025-06-15"],
    s1_burst_items: [...track84Items, ...track157Items],
  };

  const draft: DownloadAcquisitionDraft = {
    sourceBatchId: "batch-sync-filter-p2-3",
    sourceBatchRevision: 0,
    selectionScope: "all_matching",
    selectedProductIds: track84Items.map((i) => i.item_id),
    selectedProductCount: 5,
    allMatchPreview: mixedPreview,
    allMatchPreviewLoading: false,
    destinationPrefill: "/data/s1-sync-filter",
    layout: "direct",
    concurrency: 2,
    acquisition: {
      kind: "burst",
      frozenParameters: {
        reconstruct_safe: true,
        allow_companion_orbit: false,
        allow_companion_gacos: false,
      },
    },
  };

  const plannedCalls: string[][] = [];
  const mockPlan = async (req: DesktopS1BurstSafePlanRequest): Promise<DesktopS1BurstSafePlanReport> => {
    plannedCalls.push(req.selected_bursts.map((b) => b.burst_id));
    return {
      selected_burst_count: req.selected_bursts.length,
      predicted_safe_count: 1,
      subswaths: ["IW1"],
      polarizations: ["VV"],
      groups: [],
      esd_warnings: [],
      auto_completed_burst_ids: [],
      sbas_tracks: [],
    };
  };

  // Deliberately do NOT rerender with a filtered preview inside onAllMatchPredicateChange
  // to simulate the transient window before async previewAllMatchTask resolves.
  const view = render(
    <DownloadDestinationConfirmation
      draft={draft}
      defaultOutputRoot="/data/s1-sync-filter"
      selectedScenes={[]}
      candidateScenes={[]}
      planS1BurstSafe={mockPlan}
      onAllMatchPredicateChange={() => {}}
      onCancel={() => {}}
      onConfirm={async () => {}}
    />,
  );

  const track157Btn = await screen.findByRole("button", { name: /Track 157/ });
  plannedCalls.length = 0;
  await act(async () => {
    fireEvent.click(track157Btn);
  });

  await waitFor(() => {
    assert.ok(plannedCalls.length > 0, "expected planS1BurstSafe to re-run after clicking Track 157");
  });
  const latestIds = plannedCalls[plannedCalls.length - 1]!;
  assert.equal(latestIds.length, 2, "must immediately filter down to the 2 Track 157 bursts");
  assert.ok(
    latestIds.every((id) => id.includes("20250615")),
    `expected zero cross-track leakage from Track 84, got ${JSON.stringify(latestIds)}`,
  );
  view.unmount();
});

test("Visual QA Round 1: en and ja dynamic save mode, calm resolved banner, and SBAS complete-dates nowrap span", async () => {
  const t84d1 = "S1A_021658_IW1_20260916T100931_VV_A101-BURST";
  const t84d2 = "S1A_021658_IW1_20260928T100931_VV_A102-BURST";
  const t11d1 = "S1A_004321_IW2_20260917T101500_VV_B201-BURST";
  const t11d2 = "S1A_004321_IW2_20260929T101500_VV_B202-BURST";
  const selectedScenes = [
    makeBurstScene(t84d1, "2026-09-16T10:09:31Z", 84, "ASCENDING"),
    makeBurstScene(t84d2, "2026-09-28T10:09:31Z", 84, "ASCENDING"),
    makeBurstScene(t11d1, "2026-09-17T10:15:00Z", 11, "DESCENDING"),
    makeBurstScene(t11d2, "2026-09-29T10:15:00Z", 11, "DESCENDING"),
  ];
  for (const [lang, expectedSplit, expectedDirect, expectedResolved, expectedCompletePrefix] of [
    [
      "en",
      "Split into per-track subfolders",
      "Save flat in chosen folder",
      "Original selection included 2 different tracks; currently keeping only Track 84 · Ascending (2 bursts)",
      "· Complete dates ",
    ],
    [
      "ja",
      "軌道別サブフォルダに保存",
      "選択したフォルダに直接保存",
      "元の選択には 2 本の異なる軌道が含まれていましたが、現在は Track 84 · 昇交軌道（2 シーン）のみ保持しています",
      "· 完全時期 ",
    ],
  ] as const) {
    setCurrentLocale(lang);
    const view = render(
      React.createElement(DownloadDestinationConfirmation, {
        draft: makeBurstDraft([t84d1, t84d2, t11d1, t11d2]),
        selectedScenes,
        chooseDirectory: async () => null,
        onCancel: () => {},
        onConfirm: async () => {},
      }),
    );
    assert.equal(screen.getByTestId("confirm-summary-layout").textContent, expectedSplit);
    assert.equal(screen.getByTestId("confirm-s1-mixed-track-warning").getAttribute("data-state"), "warning");
    await act(async () => {
      fireEvent.click(screen.getByTestId("confirm-checkbox-s1-reconstruct-safe"));
    });
    await waitFor(() => {
      assert.ok(screen.getAllByTestId("confirm-s1-safe-sbas-complete-dates").length > 0);
    });
    for (const span of screen.getAllByTestId("confirm-s1-safe-sbas-complete-dates")) {
      assert.ok(span.className.includes("whitespace-nowrap"));
      assert.ok(span.className.includes("tabular-nums"));
      assert.ok((span.textContent ?? "").startsWith(expectedCompletePrefix));
    }
    await act(async () => {
      fireEvent.click(screen.getByTestId("confirm-s1-track-filter-T084_ASC"));
    });
    assert.equal(screen.getByTestId("confirm-summary-layout").textContent, expectedDirect);
    const resolved = screen.getByTestId("confirm-s1-mixed-track-warning");
    assert.equal(resolved.getAttribute("data-state"), "resolved");
    assert.ok(resolved.textContent?.includes(expectedResolved), `unexpected ${lang} resolved text: ${resolved.textContent}`);
    assert.ok(screen.getByTestId("confirm-s1-mixed-track-resolved-icon"));
    if (lang === "en") {
      assert.equal(CJK_RE.test(resolved.textContent ?? ""), false);
      assert.equal(CJK_RE.test(screen.getByTestId("confirm-summary-layout").textContent ?? ""), false);
    }
    view.unmount();
  }
});

test("all_matching confirm stays disabled while filtered preview is loading and re-enables on resolve", async () => {
  setCurrentLocale("zh-CN");
  const initialPreview = {
    batch_id: "batch-all-match-loading-guard",
    revision: 1,
    batch_total_count: 5,
    matched_count: 5,
    excluded_count: 0,
    skipped_active_count: 0,
    rejected_count: 0,
    admissible_count: 5,
    known_bytes: 5000,
    unknown_size_count: 0,
    selection_digest: "digest-all-5",
    track_summaries: [
      { relative_orbit: 84, pass_direction: "ASCENDING", count: 3, admissible_count: 3 },
      { relative_orbit: 157, pass_direction: "DESCENDING", count: 2, admissible_count: 2 },
    ],
  };
  const filteredPreview = {
    ...initialPreview,
    matched_count: 2,
    admissible_count: 2,
    known_bytes: 2000,
    selection_digest: "digest-track-157",
    track_summaries: [
      { relative_orbit: 157, pass_direction: "DESCENDING", count: 2, admissible_count: 2 },
    ],
  };
  const makeDraft = (opts: {
    preview: typeof initialPreview;
    predicate?: { version: number; relative_orbit?: number; orbit_direction?: "ascending" | "descending" } | null;
    loading: boolean;
  }) =>
    createDownloadAcquisitionDraft({
      sourceBatchId: "batch-all-match-loading-guard",
      sourceBatchRevision: 1,
      selectionScope: "all_matching",
      selectedProductIds: [],
      selectedProductCount: opts.preview.admissible_count,
      allMatchPreview: opts.preview,
      allMatchPredicate: opts.predicate ?? null,
      allMatchPreviewLoading: opts.loading,
      destinationPrefill: "/data/s1-loading-guard",
      layout: "direct",
      taskPolicy: "manual",
      concurrency: 2,
      acquisition: {
        kind: "burst",
        frozenParameters: { reconstruct_safe: false },
      },
    });

  let confirmed: ConfirmedDownloadTaskDraft | null = null;
  const view = render(
    React.createElement(DownloadDestinationConfirmation, {
      draft: makeDraft({ preview: initialPreview, predicate: null, loading: false }),
      chooseDirectory: async () => null,
      onCancel: () => {},
      onConfirm: async (c) => {
        confirmed = c;
      },
    }),
  );

  const confirmBtn = screen.getByRole("button", { name: /创建下载任务/ }) as HTMLButtonElement;
  assert.equal(confirmBtn.disabled, false);

  // User clicks Track 157; parent updates predicate and sets loading=true while keeping stale preview.
  await act(async () => {
    fireEvent.click(screen.getByTestId("confirm-s1-track-filter-T157_DESC"));
    view.rerender(
      React.createElement(DownloadDestinationConfirmation, {
        draft: makeDraft({
          preview: initialPreview,
          predicate: { version: 1, relative_orbit: 157, orbit_direction: "descending" },
          loading: true,
        }),
        chooseDirectory: async () => null,
        onCancel: () => {},
        onConfirm: async (c) => {
          confirmed = c;
        },
      }),
    );
  });

  // Must remain disabled while allMatchPreviewLoading=true so stale digest cannot be submitted.
  assert.equal(confirmBtn.disabled, true);
  await act(async () => {
    fireEvent.click(confirmBtn);
  });
  assert.equal(confirmed, null);

  // Once filtered preview resolves (loading=false + updated digest), confirm re-enables with fresh digest.
  await act(async () => {
    view.rerender(
      React.createElement(DownloadDestinationConfirmation, {
        draft: makeDraft({
          preview: filteredPreview,
          predicate: { version: 1, relative_orbit: 157, orbit_direction: "descending" },
          loading: false,
        }),
        chooseDirectory: async () => null,
        onCancel: () => {},
        onConfirm: async (c) => {
          confirmed = c;
        },
      }),
    );
  });

  await waitFor(() => {
    assert.equal(confirmBtn.disabled, false);
  });
  await act(async () => {
    fireEvent.click(confirmBtn);
  });
  await waitFor(() => {
    assert.ok(confirmed !== null);
  });
  assert.equal(confirmed!.allMatchPreview?.selection_digest, "digest-track-157");
  assert.equal(confirmed!.allMatchPreview?.admissible_count, 2);
  view.unmount();
});

