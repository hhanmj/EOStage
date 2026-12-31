import test from "node:test";
import assert from "node:assert/strict";
import {
  buildSceneTimelineItems,
  buildWaybackTimelineItems,
  computeTemporalBaselineDays,
  computeTimelineTicks,
  computeTimelineYearMarkers,
  parseTimelineDateMs,
  stepTimelineIndex,
} from "./mapTimelineLogic.ts";
import type { SceneRow } from "./bridge.ts";
import type { WaybackScanResult, WaybackVersion } from "./waybackLogic.ts";

test("parseTimelineDateMs parses YYYY-MM-DD and ISO strings and rejects invalid dates", () => {
  const a = parseTimelineDateMs("2014-02-20");
  assert.deepEqual(a, { dateLabel: "2014-02-20", timestampMs: Date.UTC(2014, 1, 20) });

  const b = parseTimelineDateMs("2025-07-15T10:23:45.123Z");
  assert.deepEqual(b, { dateLabel: "2025-07-15", timestampMs: Date.UTC(2025, 6, 15) });

  assert.equal(parseTimelineDateMs("2025-02-30"), null);
  assert.equal(parseTimelineDateMs(""), null);
  assert.equal(parseTimelineDateMs("not-a-date"), null);
});

test("buildWaybackTimelineItems sorts oldest->newest and handles scan filtering + zero-change fallback", () => {
  const versions: WaybackVersion[] = [
    {
      release_num: "100",
      release_date: "2024-06-01",
      label: "2024-06",
      item_url: "",
      metadata_layer_url: "",
      layer_identifier: "",
      tile_url_template: "",
    },
    {
      release_num: "10",
      release_date: "2014-02-20",
      label: "2014-02",
      item_url: "",
      metadata_layer_url: "",
      layer_identifier: "",
      tile_url_template: "",
    },
    {
      release_num: "2",
      release_date: "2014-02-20",
      label: "2014-02 early",
      item_url: "",
      metadata_layer_url: "",
      layer_identifier: "",
      tile_url_template: "",
    },
    {
      release_num: "999",
      release_date: "invalid",
      label: "bad",
      item_url: "",
      metadata_layer_url: "",
      layer_identifier: "",
      tile_url_template: "",
    },
  ];

  const baseItems = buildWaybackTimelineItems({
    versions,
    scanResult: null,
    onlyChanged: true,
    selectedReleaseNums: new Set(["10"]),
  });
  assert.deepEqual(
    baseItems.map((i) => i.id),
    ["2", "10", "100"],
  );
  assert.equal(baseItems[1]?.isSelectedForDownload, true);
  assert.equal(baseItems[0]?.canSwipe, true);

  const scanWithChanges: WaybackScanResult = {
    scan_mode: "fast",
    zoom: 16,
    bbox: [117, 31, 118, 32],
    effective_layer: 16,
    used_fallback_layer: false,
    total_releases_scanned: 3,
    changed_releases_count: 1,
    unique_captures_count: 1,
    captures: [],
    release_summaries: [
      {
        release_num: "100",
        release_date: "2024-06-01",
        label: "2024-06",
        tile_url_template: "",
        has_local_change: false,
        coverage_ratio: 1,
        capture_count: 0,
        capture_dates: [],
        primary_source: "",
        min_resolution_m: null,
        from_dead_service: false,
      },
      {
        release_num: "10",
        release_date: "2014-02-20",
        label: "2014-02",
        tile_url_template: "",
        has_local_change: true,
        coverage_ratio: 1,
        capture_count: 1,
        capture_dates: ["2013-11-05"],
        primary_source: "Maxar",
        min_resolution_m: 0.5,
        from_dead_service: false,
      },
    ],
  };

  const filtered = buildWaybackTimelineItems({
    versions,
    scanResult: scanWithChanges,
    onlyChanged: true,
    selectedReleaseNums: new Set(),
  });
  assert.deepEqual(filtered.map((i) => i.id), ["10"]);
  assert.equal(filtered[0]?.subtitle, "2013-11-05");
  assert.equal(filtered[0]?.isChanged, true);

  const scanNoChanges: WaybackScanResult = {
    ...scanWithChanges,
    changed_releases_count: 0,
    release_summaries: scanWithChanges.release_summaries.map((r) => ({
      ...r,
      has_local_change: false,
    })),
  };
  const fallbackAll = buildWaybackTimelineItems({
    versions,
    scanResult: scanNoChanges,
    onlyChanged: true,
    selectedReleaseNums: new Set(),
  });
  assert.deepEqual(fallbackAll.map((i) => i.id), ["10", "100"]);
});

test("buildSceneTimelineItems sorts chronologically and preserves SAR orbit & cloud metadata", () => {
  const scenes = [
    {
      scene_id: "S1B",
      platform: "Sentinel-1A",
      product_type: "SLC",
      beam_mode: "IW",
      polarization: "VV",
      acquisition_datetime: "2025-01-13T10:00:00Z",
      absolute_orbit: 100,
      relative_orbit: 40,
      path: null,
      frame: null,
      orbit_direction: "ASCENDING",
      has_url: true,
    },
    {
      scene_id: "S1A",
      platform: "Sentinel-1A",
      product_type: "SLC",
      beam_mode: "IW",
      polarization: "VV",
      acquisition_datetime: "2025-01-01T10:00:00Z",
      absolute_orbit: 99,
      relative_orbit: 40,
      path: null,
      frame: null,
      orbit_direction: "DESCENDING",
      has_url: true,
    },
    {
      scene_id: "BAD",
      platform: "Landsat",
      product_type: "L2",
      beam_mode: "",
      polarization: "",
      acquisition_datetime: "",
      absolute_orbit: null,
      relative_orbit: null,
      path: null,
      frame: null,
      orbit_direction: "",
      has_url: false,
    },
  ] as SceneRow[];

  const items = buildSceneTimelineItems(scenes);
  assert.deepEqual(items.map((i) => i.id), ["S1A", "S1B"]);
  assert.equal(items[0]?.canSwipe, false);
  assert.equal(items[0]?.relativeOrbit, 40);
  assert.equal(items[0]?.orbitDirection, "DESCENDING");
  assert.equal(computeTemporalBaselineDays(items[1], items[0]), 12);
  assert.equal(computeTemporalBaselineDays(items[0], items[1]), -12);

  const swipeableItems = buildSceneTimelineItems(scenes, {
    canSwipeScene: (scene) => scene.scene_id === "S1B",
  });
  assert.equal(swipeableItems[0]?.canSwipe, false);
  assert.equal(swipeableItems[1]?.canSwipe, true);
});

test("computeTimelineTicks and stepTimelineIndex handle normal, identical, and single-item arrays", () => {
  const items = buildWaybackTimelineItems({
    versions: [
      { release_num: "1", release_date: "2020-01-01", label: "a", item_url: "", metadata_layer_url: "", layer_identifier: "", tile_url_template: "" },
      { release_num: "2", release_date: "2020-01-11", label: "b", item_url: "", metadata_layer_url: "", layer_identifier: "", tile_url_template: "" },
      { release_num: "3", release_date: "2020-01-21", label: "c", item_url: "", metadata_layer_url: "", layer_identifier: "", tile_url_template: "" },
    ],
    scanResult: null,
    onlyChanged: false,
    selectedReleaseNums: new Set(),
  });

  const ticks = computeTimelineTicks(items);
  assert.deepEqual(
    ticks.map((t) => Math.round(t.positionPct)),
    [0, 50, 100],
  );

  const single = computeTimelineTicks([items[0]!]);
  assert.equal(single[0]?.positionPct, 50);

  const sameDateItems = [
    { ...items[0]!, id: "x1" },
    { ...items[0]!, id: "x2" },
    { ...items[0]!, id: "x3" },
  ];
  assert.deepEqual(
    computeTimelineTicks(sameDateItems).map((t) => Math.round(t.positionPct)),
    [0, 50, 100],
  );

  assert.equal(stepTimelineIndex(0, 3, -1, false), 0);
  assert.equal(stepTimelineIndex(0, 3, -1, true), 2);
  assert.equal(stepTimelineIndex(2, 3, 1, false), 2);
  assert.equal(stepTimelineIndex(2, 3, 1, true), 0);
});

test("computeTimelineYearMarkers places first, last, and spaced year ticks without crowding", () => {
  const mk = (id: string, dateLabel: string) => ({
    id,
    dateLabel,
    timestampMs: Date.parse(`${dateLabel}T00:00:00Z`),
    title: id,
    waybackReleaseNum: id,
  });
  const items = [
    mk("1", "2014-02-20"),
    mk("2", "2014-10-01"),
    mk("3", "2015-03-01"),
    mk("4", "2018-06-01"),
    mk("5", "2018-12-01"),
    mk("6", "2019-06-01"),
    mk("7", "2022-04-01"),
    mk("8", "2024-04-01"),
    mk("9", "2025-04-01"),
    mk("10", "2026-11-18"),
  ];
  // 2015 is at 2/9 (~22% < 30%) -> skipped; 2018 is at 3/9 (~33%) & 100-33=67% -> kept!
  const sparse = computeTimelineYearMarkers(items, 30);
  assert.deepEqual(
    sparse.map((m) => m.year),
    ["2014", "2018", "2022", "2026"],
  );
  assert.equal(sparse[0]?.positionPct, 0);
  assert.equal(sparse[sparse.length - 1]?.positionPct, 100);

  // Realistic 200-release distribution (2014–2026, ~12 releases in 2024/2025/2026) keeps 2024 & 2025 labels
  const dense: ReturnType<typeof mk>[] = [];
  const countsByYear: Array<[number, number]> = [
    [2014, 15], [2015, 16], [2016, 16], [2017, 16], [2018, 17],
    [2019, 17], [2020, 17], [2021, 17], [2022, 17], [2023, 16],
    [2024, 12], [2025, 12], [2026, 12],
  ];
  let seq = 1;
  for (const [year, count] of countsByYear) {
    for (let i = 0; i < count; i += 1) {
      const month = String(Math.min(12, Math.floor((i * 12) / count) + 1)).padStart(2, "0");
      dense.push(mk(String(seq++), `${year}-${month}-01`));
    }
  }
  const denseMarkers = computeTimelineYearMarkers(dense);
  const denseYears = denseMarkers.map((m) => m.year);
  assert.ok(denseYears.includes("2024"), `expected 2024 tick, got: ${denseYears.join(",")}`);
  assert.ok(denseYears.includes("2025"), `expected 2025 tick, got: ${denseYears.join(",")}`);
  assert.ok(denseYears.includes("2026"), `expected 2026 tick, got: ${denseYears.join(",")}`);
});
