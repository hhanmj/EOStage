import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React, { act } from "react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { I18nProvider, setCurrentLocale, useI18n } from "../../i18n/index.ts";
import type { TaskCardSummaryV1, TaskCardSummaryValueList } from "../../lib/generated/v3-contracts.ts";
import { clearTestDesktopShellBridge, registerTestDesktopShellBridge } from "../../lib/desktopShellBridge";
import { createBrowserFixtureDesktopShellBridge } from "../../lib/desktopShellBridgeFixture";
import type { ApplicationTask } from "../../shell/api/types";
import { DownloadTaskRow } from "./DownloadTaskRow";

function vlist(values: string[], total?: number): TaskCardSummaryValueList {
  return { values, total_unique_count: total ?? values.length };
}

function emptyCardSummary(overrides: Partial<TaskCardSummaryV1> = {}): TaskCardSummaryV1 {
  return {
    schema_version: 1,
    single_scene_name: null,
    is_nisar_subset: false,
    nisar_bands: vlist([]),
    nisar_bands_complete: false,
    nisar_product_types: vlist([]),
    nisar_product_types_complete: false,
    is_burst_task: false,
    nisar_frequencies: vlist([]),
    nisar_polarizations: vlist([]),
    orbit_directions: vlist([]),
    relative_orbits: vlist([]),
    nisar_subset: null,
    sar_modes: vlist([]),
    sar_subswaths: vlist([]),
    sar_polarizations: vlist([]),
    optical_platforms: vlist([]),
    optical_bands: vlist([]),
    optical_has_full_product: false,
    optical_is_band_delivery: false,
    dem_resolutions: vlist([]),
    dem_vertical_datum: null,
    dem_formats: vlist([]),
    dem_deliverables: null,
    atmo_variables: vlist([]),
    atmo_utc_times: vlist([]),
    atmo_formats: vlist([]),
    atmo_date_count: 0,
    stitch_outcome: null,
    ...overrides,
  };
}

function makeBridgeSpy(pageItems: unknown[] = []) {
  let taskPageCalls = 0;
  let taskEventsCalls = 0;
  const fixtureBridge = createBrowserFixtureDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...fixtureBridge,
    kind: "tauri",
    application: {
      ...fixtureBridge.application,
      taskPage: async (req) => {
        taskPageCalls += 1;
        return {
          ok: true,
          page: {
            task_id: req.task_id,
            revision: req.expected_revision,
            page_index: 0,
            page_size: 100,
            total_count: pageItems.length,
            source_total_bytes: null,
            network_bytes_received: 0,
            items: pageItems as never[],
          },
        };
      },
      taskEvents: async (req) => {
        taskEventsCalls += 1;
        return {
          ok: true,
          page: {
            task_id: req.task_id,
            revision: 1,
            has_more: false,
            next_before_sequence: null,
            items: [],
          },
        };
      },
    },
  });
  return {
    getTaskPageCalls: () => taskPageCalls,
    getTaskEventsCalls: () => taskEventsCalls,
  };
}

test.afterEach(() => {
  cleanup();
  clearTestDesktopShellBridge();
  setCurrentLocale("zh-CN");
});

async function flushMicrotasks() {
  await act(async () => {
    await new Promise((r) => setTimeout(r, 0));
  });
}

function LocaleSwitchControl() {
  const { setLocale } = useI18n();
  return React.createElement(
    "div",
    null,
    React.createElement("button", { type: "button", "data-testid": "set-en", onClick: () => setLocale("en") }, "en"),
    React.createElement("button", { type: "button", "data-testid": "set-ja", onClick: () => setLocale("ja") }, "ja"),
  );
}

test("DownloadTaskRow with card_summary executes 0 taskPage and 0 taskEvents calls across mount, remount, revision bump, history, and locale switch, then loads on expand", async () => {
  const spy = makeBridgeSpy([
    {
      ordinal: 0,
      checked: true,
      status: "completed",
      bytes_completed: 512,
      total_bytes: 512,
      source_total_bytes: null,
      bytes_per_second: 0,
      attempt: 1,
      destination: "/tmp/out/scene1.zip",
      failure: null,
      finished_at: "2026-12-01T00:01:00Z",
      retryable: false,
      local_reuse: null,
      orbit_recheck: null,
      item: {
        item_id: "item-1",
        provider_id: "asf.nisar",
        display_name: "NISAR_L1_PR_RSLC_001_042_A_001_2005_DHDH_A",
        acquisition_datetime: null,
        footprint_geojson: null,
        metadata: { dataset: "NISAR", processing_level: "RSLC" },
        payload: {},
        asset_access: null,
        execution_policy: null,
      },
    },
  ]);

  const tasks: ApplicationTask[] = [
    {
      task_id: "t-nisar-stitched",
      revision: 3,
      category: "scene_download",
      name: "NISAR L1 RSLC",
      provider: "ASF",
      source_provider_id: "asf.nisar",
      dataset: "NISAR",
      status: "completed",
      done_bytes: 1000,
      total_bytes: 1000,
      items_count: 2,
      completed_items_count: 2,
      failed_items_count: 0,
      card_summary: emptyCardSummary({
        nisar_bands: vlist(["L-Band"]),
        nisar_bands_complete: true,
        nisar_product_types: vlist(["RSLC"]),
        nisar_product_types_complete: true,
        nisar_frequencies: vlist(["A+B"]),
        nisar_polarizations: vlist(["HH+HV"]),
        orbit_directions: vlist(["ascending"]),
        relative_orbits: vlist(["42"]),
        stitch_outcome: {
          mode: "rslc_concat",
          status: "stitched",
          has_canonical_output: true,
          constituent_frames: ["001", "002"],
          frame_span: "F001-002",
          frame_count: 2,
          scene_count: 2,
        },
      }),
    },
    {
      task_id: "t-nisar-fallback",
      revision: 2,
      category: "scene_download",
      name: "NISAR L2 GCOV",
      provider: "ASF",
      source_provider_id: "asf.nisar",
      dataset: "NISAR",
      status: "completed",
      done_bytes: 1000,
      total_bytes: 1000,
      items_count: 2,
      completed_items_count: 2,
      failed_items_count: 0,
      card_summary: emptyCardSummary({
        nisar_bands: vlist(["L-Band"]),
        nisar_bands_complete: true,
        nisar_product_types: vlist(["GCOV"]),
        nisar_product_types_complete: true,
        stitch_outcome: {
          mode: "l2_mosaic",
          status: "fallback_separate",
          has_canonical_output: true,
          constituent_frames: ["001", "002"],
          frame_span: "F001-002",
          frame_count: 2,
          scene_count: 2,
        },
      }),
    },
    {
      task_id: "t-dem-completed",
      revision: 1,
      category: "dem_convert",
      name: "Copernicus DEM",
      provider: "COP30",
      source_provider_id: "DEM.COP30.V1",
      dataset: "COP30",
      status: "completed",
      done_bytes: 512,
      total_bytes: 512,
      items_count: 1,
      completed_items_count: 1,
      failed_items_count: 0,
      card_summary: emptyCardSummary({
        dem_resolutions: vlist(["30m"]),
        dem_vertical_datum: "wgs84_ellipsoid",
        dem_formats: vlist(["GeoTIFF", "SARscape"]),
        dem_deliverables: {
          has_raw_dem: true,
          has_ellipsoid_dem: true,
          has_sarscape_dem: true,
          has_geotiff: true,
        },
      }),
    },
    {
      task_id: "t-single-scene",
      revision: 1,
      category: "scene_download",
      name: "Sentinel-1",
      provider: "ASF",
      source_provider_id: "asf.sentinel1",
      dataset: "SENTINEL-1",
      status: "running",
      done_bytes: 100,
      total_bytes: 1000,
      items_count: 1,
      completed_items_count: 0,
      failed_items_count: 0,
      card_summary: emptyCardSummary({
        single_scene_name: "S1A_IW_SLC__1SDV_20261201T000000",
        sar_modes: vlist(["IW"]),
        sar_polarizations: vlist(["VV+VH"]),
      }),
    },
    {
      task_id: "t-nisar-subset",
      revision: 1,
      category: "scene_download",
      name: "NISAR Subset",
      provider: "ASF",
      source_provider_id: "asf.nisar",
      dataset: "NISAR",
      task_type: "nisar_subset",
      status: "queued",
      done_bytes: 0,
      total_bytes: 0,
      items_count: 4,
      completed_items_count: 0,
      failed_items_count: 0,
      card_summary: emptyCardSummary({
        is_nisar_subset: true,
        nisar_bands: vlist(["L-Band"]),
        nisar_bands_complete: true,
        nisar_product_types: vlist(["GCOV"]),
        nisar_product_types_complete: true,
        nisar_subset: {
          frequencies: vlist(["A"]),
          polarizations: vlist(["HH+HV"]),
          layers: vlist([]),
        },
      }),
    },
  ];

  // 1. Cold mount in zh-CN
  const view = render(
    React.createElement(
      I18nProvider,
      null,
      React.createElement(
        "div",
        null,
        React.createElement(LocaleSwitchControl),
        ...tasks.map((t) =>
          React.createElement(DownloadTaskRow, {
            key: t.task_id,
            task: t,
            onAction: () => {},
          }),
        ),
      ),
    ),
  );
  await flushMicrotasks();

  assert.strictEqual(spy.getTaskPageCalls(), 0, "cold mount must execute 0 taskPage calls");
  assert.strictEqual(spy.getTaskEventsCalls(), 0, "cold mount must execute 0 taskEvents calls");
  assert.ok(view.container.textContent?.includes("升轨"), "zh-CN renders orbit direction synchronously");
  assert.ok(view.container.textContent?.includes("HH+HV"));
  assert.ok(view.container.textContent?.includes("S1A_IW_SLC__1SDV_20261201T000000"));
  assert.ok(view.container.textContent?.includes("GeoTIFF/SARscape"));
  assert.ok(view.container.textContent?.includes("WGS84"));
  const stitchedCard = view.container.querySelector('[data-task-id="t-nisar-stitched"]');
  const fallbackCard = view.container.querySelector('[data-task-id="t-nisar-fallback"]');
  assert.ok(stitchedCard?.querySelector('[data-testid="stitch-badge"]'), "stitched card shows stitch badge");
  assert.strictEqual(fallbackCard?.querySelector('[data-testid="stitch-badge"]'), null, "fallback card hides stitch badge");

  // 2. Revision bump (simulating 1s poll)
  const bumpedTasks = tasks.map((t) => (t.task_id === "t-nisar-stitched" ? { ...t, revision: 9 } : t));
  view.rerender(
    React.createElement(
      I18nProvider,
      null,
      React.createElement(
        "div",
        null,
        React.createElement(LocaleSwitchControl),
        ...bumpedTasks.map((t) =>
          React.createElement(DownloadTaskRow, {
            key: t.task_id,
            task: t,
            onAction: () => {},
          }),
        ),
      ),
    ),
  );
  await flushMicrotasks();
  assert.strictEqual(spy.getTaskPageCalls(), 0, "revision bump must execute 0 taskPage calls");
  assert.strictEqual(spy.getTaskEventsCalls(), 0, "revision bump must execute 0 taskEvents calls");

  // 3. Locale switch zh-CN -> en -> ja with 0 IPC
  const btnEn = view.container.querySelector('[data-testid="set-en"]') as HTMLButtonElement;
  fireEvent.click(btnEn);
  await flushMicrotasks();
  assert.ok(view.container.textContent?.includes("Ascending"), "locale en updates orbit direction synchronously");
  assert.strictEqual(spy.getTaskPageCalls(), 0);
  assert.strictEqual(spy.getTaskEventsCalls(), 0);

  const btnJa = view.container.querySelector('[data-testid="set-ja"]') as HTMLButtonElement;
  fireEvent.click(btnJa);
  await flushMicrotasks();
  assert.ok(view.container.textContent?.includes("昇交軌道"), "locale ja updates orbit direction synchronously");
  assert.strictEqual(spy.getTaskPageCalls(), 0);
  assert.strictEqual(spy.getTaskEventsCalls(), 0);

  // 4. Tab switch (unmount + remount in history mode) -> 0 IPC
  view.unmount();
  const historyView = render(
    React.createElement(
      I18nProvider,
      null,
      React.createElement(DownloadTaskRow, {
        task: { ...tasks[0], revision: 11 },
        historyMode: true,
        onAction: () => {},
      }),
    ),
  );
  await flushMicrotasks();
  assert.strictEqual(spy.getTaskPageCalls(), 0, "tab switch + history mode must execute 0 taskPage calls");
  assert.strictEqual(spy.getTaskEventsCalls(), 0, "tab switch + history mode must execute 0 taskEvents calls");

  // 5. Explicit expand loads page 0 cleanly
  const headerButton = historyView.container.querySelector('button[aria-expanded]') as HTMLButtonElement | null;
  assert.ok(headerButton, "expand toggle exists");
  fireEvent.click(headerButton);
  await flushMicrotasks();
  assert.ok(spy.getTaskPageCalls() >= 1, "expanding card loads scene page 0");
});

test("DownloadTaskRow shows stitch badge for completed card_summary with has_canonical_output even without events, hides when fallback_separate, and renders nisar_hdf5_subset with 0 IPC", async () => {
  const spy = makeBridgeSpy();
  const canonicalNoEventTask: ApplicationTask = {
    task_id: "t-canonical-planned-status",
    revision: 4,
    category: "scene_download",
    name: "NISAR HDF5 Subset",
    provider: "OpenGeodata",
    source_provider_id: "open_geodata.nisar_hdf5_subset",
    dataset: "nisar_hdf5_subset",
    task_type: "nisar_subset",
    status: "completed",
    done_bytes: 2048,
    total_bytes: 2048,
    items_count: 2,
    completed_items_count: 2,
    failed_items_count: 0,
    card_summary: emptyCardSummary({
      is_nisar_subset: true,
      nisar_bands: vlist(["L-Band"]),
      nisar_bands_complete: true,
      nisar_product_types: vlist(["GCOV"]),
      nisar_product_types_complete: true,
      nisar_subset: {
        frequencies: vlist(["A"]),
        polarizations: vlist([]),
        layers: vlist(["HHHH", "HVHV"]),
      },
      stitch_outcome: {
        mode: "l2_mosaic",
        status: "planned",
        has_canonical_output: true,
        constituent_frames: ["001", "002"],
        frame_span: "F001-002",
        frame_count: 2,
        scene_count: 2,
      },
    }),
  };
  const fallbackTask: ApplicationTask = {
    ...canonicalNoEventTask,
    task_id: "t-canonical-fallback-status",
    card_summary: emptyCardSummary({
      is_nisar_subset: true,
      nisar_subset: {
        frequencies: vlist(["A"]),
        polarizations: vlist([]),
        layers: vlist(["HHHH"]),
      },
      stitch_outcome: {
        mode: "l2_mosaic",
        status: "fallback_separate",
        has_canonical_output: true,
        constituent_frames: ["001", "002"],
        frame_span: "F001-002",
        frame_count: 2,
        scene_count: 2,
      },
    }),
  };

  const view = render(
    React.createElement(
      I18nProvider,
      null,
      React.createElement(
        "div",
        null,
        React.createElement(DownloadTaskRow, { task: canonicalNoEventTask, onAction: () => {} }),
        React.createElement(DownloadTaskRow, { task: fallbackTask, onAction: () => {} }),
      ),
    ),
  );
  await flushMicrotasks();

  assert.strictEqual(spy.getTaskPageCalls(), 0);
  assert.strictEqual(spy.getTaskEventsCalls(), 0);
  assert.ok(view.container.textContent?.includes("HHHH"));
  const canonicalRow = view.container.querySelector('[data-task-id="t-canonical-planned-status"]');
  const fallbackRow = view.container.querySelector('[data-task-id="t-canonical-fallback-status"]');
  assert.ok(
    canonicalRow?.querySelector('[data-testid="stitch-badge"]'),
    "has_canonical_output must light up stitch badge without events unless fallback_separate",
  );
  assert.strictEqual(
    fallbackRow?.querySelector('[data-testid="stitch-badge"]'),
    null,
    "fallback_separate must never light up stitch badge even when has_canonical_output is true",
  );
});

test("DownloadTaskRow preserves event-backed card_summary stitch badge across expand with plain items and re-collapse", async () => {
  const spy = makeBridgeSpy([
    {
      ordinal: 0,
      checked: true,
      status: "completed",
      bytes_completed: 512,
      total_bytes: 512,
      source_total_bytes: null,
      bytes_per_second: 0,
      attempt: 1,
      destination: "/tmp/out/raw_granule_1.h5",
      failure: null,
      finished_at: "2026-12-01T00:01:00Z",
      retryable: false,
      local_reuse: null,
      orbit_recheck: null,
      item: {
        item_id: "plain-1",
        provider_id: "asf.nisar",
        display_name: "NISAR_L2_PR_GCOV_001_042_A_001_2005_DHDH_A",
        acquisition_datetime: null,
        footprint_geojson: null,
        // Intentionally lacks stitch flags, canonical filenames, and task_events
        metadata: { dataset: "NISAR", processing_level: "GCOV" },
        payload: {},
        asset_access: null,
        execution_policy: null,
      },
    },
  ]);

  const eventBackedTask: ApplicationTask = {
    task_id: "t-event-only-stitched",
    revision: 5,
    category: "scene_download",
    name: "NISAR Event-Only Stitch",
    provider: "ASF",
    source_provider_id: "asf.nisar",
    dataset: "NISAR",
    task_type: "nisar_complete",
    status: "completed",
    done_bytes: 1024,
    total_bytes: 1024,
    items_count: 2,
    completed_items_count: 2,
    failed_items_count: 0,
    card_summary: emptyCardSummary({
      nisar_bands: vlist(["L-Band"]),
      nisar_bands_complete: true,
      nisar_product_types: vlist(["GCOV"]),
      nisar_product_types_complete: true,
      stitch_outcome: {
        mode: "l2_mosaic",
        status: "stitched",
        has_canonical_output: false,
        constituent_frames: ["001", "002"],
        frame_span: "F001-002",
        frame_count: 2,
        scene_count: 2,
      },
    }),
  };

  const view = render(
    React.createElement(
      I18nProvider,
      null,
      React.createElement(DownloadTaskRow, { task: eventBackedTask, onAction: () => {} }),
    ),
  );
  await flushMicrotasks();

  assert.strictEqual(spy.getTaskPageCalls(), 0);
  assert.strictEqual(spy.getTaskEventsCalls(), 0);
  assert.ok(
    view.container.querySelector('[data-task-id="t-event-only-stitched"] [data-testid="stitch-badge"]'),
    "collapsed card displays stitch badge from card_summary.stitch_outcome",
  );

  // Expand to load plain source items lacking synthesis metadata
  const toggle = view.container.querySelector('button[aria-expanded]') as HTMLButtonElement;
  fireEvent.click(toggle);
  await flushMicrotasks();
  assert.strictEqual(spy.getTaskPageCalls(), 1, "expanding fetches scene page 0");
  assert.strictEqual(spy.getTaskEventsCalls(), 0);
  assert.ok(
    view.container.querySelector('[data-task-id="t-event-only-stitched"] [data-testid="stitch-badge"]'),
    "stitch badge remains visible while expanded with plain source items",
  );

  // Collapse again -> stitch badge must remain visible
  fireEvent.click(toggle);
  await flushMicrotasks();
  assert.ok(
    view.container.querySelector('[data-task-id="t-event-only-stitched"] [data-testid="stitch-badge"]'),
    "stitch badge remains visible after re-collapsing",
  );
});
