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
    assert.ok(screen.getByTestId("confirm-s1-safe-sbas-summary"));
  });
  const unavailableText = screen.getByTestId("confirm-s1-safe-esd-unavailable").textContent ?? "";
  assert.ok(unavailableText.includes("未在当前检索结果中找到相邻 Burst"));
  assert.equal(unavailableText.includes("建议"), false);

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
