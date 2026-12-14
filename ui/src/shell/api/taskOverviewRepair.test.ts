import assert from "node:assert/strict";
import test from "node:test";
import { parseStoreTaskSummary } from "./taskOverviewParser.ts";
import { mapStoreTaskSummaryToApplicationTask } from "./production.ts";

function summary(overrides: Record<string, unknown> = {}) {
  return {
    task_id: "dem-task", batch_id: "dem-batch", provider_id: "compat.dem",
    dataset_id: "dem.cop30.v1", concurrency: 1, task_type: null,
    created_at: "2026-12-08T00:00:00Z", status: "running", revision: 1,
    updated_at: "2026-12-08T00:00:01Z", selected_count: 2,
    delivery_requested_count: 2, delivery_rejected_count: 0, checked_count: 0,
    active_count: 1, paused_count: 0, queued_count: 1, completed_count: 0,
    failed_count: 0, skipped_count: 0, cancelled_count: 0, terminal_bytes: 0,
    active_bytes: 0, other_bytes: 0, transferred_bytes: 0, total_bytes: null,
    source_total_bytes: null, bytes_per_second: 0, transfer_active_millis: 1000,
    network_bytes_received: 12345, output_root: "fixture-output",
    operation: {
      operation_id: "op-1", kind: "dem_download", phase: "download",
      region_id: "region-1", approved_worker_operation: "dem_download",
      source_provider: "COPERNICUS_AWS", input_path: null,
      source_vertical_datum: "EGM2008", convert: false,
      bbox: [116.5, 31.25, 117.75, 32.25],
    },
    ...overrides,
  };
}

test("task overview preserves measured network bytes separately from output bytes", () => {
  const parsed = parseStoreTaskSummary(summary());
  assert.equal(parsed.network_bytes_received, 12345);
  assert.equal(parsed.transferred_bytes, 0);
  const task = mapStoreTaskSummaryToApplicationTask(parsed);
  assert.equal(task.network_bytes_received, 12345);
  assert.equal(task.done_bytes, 0);
});

test("old overview payloads keep network bytes unknown", () => {
  const raw = summary();
  delete (raw as Record<string, unknown>).network_bytes_received;
  const parsed = parseStoreTaskSummary(raw);
  assert.equal(parsed.network_bytes_received, null);
  assert.equal(mapStoreTaskSummaryToApplicationTask(parsed).network_bytes_received, null);
});

test("strict overview parsing preserves the frozen operation source provider", () => {
  const parsed = parseStoreTaskSummary(summary());
  assert.equal(parsed.operation?.source_provider, "COPERNICUS_AWS");
  assert.equal(mapStoreTaskSummaryToApplicationTask(parsed).data_channel, "COPERNICUS_AWS");
  assert.deepEqual(mapStoreTaskSummaryToApplicationTask(parsed).bbox, [116.5, 31.25, 117.75, 32.25]);
});

test("standalone DEM operation keeps DEM category when dataset id is absent", () => {
  const parsed = parseStoreTaskSummary(summary({ dataset_id: null }));
  assert.equal(mapStoreTaskSummaryToApplicationTask(parsed).category, "dem_convert");
});

test("strict operation parsing rejects non-string provider metadata", () => {
  const raw = summary();
  (raw.operation as Record<string, unknown>).source_provider = 123;
  assert.throws(() => parseStoreTaskSummary(raw), /operation.source_provider/);
});

test("inverted task bbox is rejected instead of treated as antimeridian", () => {
  const raw = summary();
  (raw.operation as Record<string, unknown>).bbox = [110, 0, 100, 10];
  assert.throws(() => parseStoreTaskSummary(raw), /operation.bbox is out of range/);
});

test("an existing operation with unknown provider keeps an explicit unknown channel", () => {
  const raw = summary();
  (raw.operation as Record<string, unknown>).source_provider = null;
  const parsed = parseStoreTaskSummary(raw);
  assert.equal(mapStoreTaskSummaryToApplicationTask(parsed).data_channel, "");
});

test("old operation payloads remain readable without bbox", () => {
  const raw = summary();
  delete (raw.operation as Record<string, unknown>).bbox;
  const parsed = parseStoreTaskSummary(raw);
  assert.equal(parsed.operation?.bbox, null);
  assert.equal(mapStoreTaskSummaryToApplicationTask(parsed).bbox, undefined);
});

test("absent operation remains unknown rather than borrowing compat.dem", () => {
  const parsed = parseStoreTaskSummary(summary({ operation: undefined }));
  assert.equal(parsed.operation, null);
  assert.equal(mapStoreTaskSummaryToApplicationTask(parsed).data_channel, undefined);
});
