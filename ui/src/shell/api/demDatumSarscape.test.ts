import assert from "node:assert/strict";
import test from "node:test";
import {
  demDeliverableRoleI18nKey,
  extractDemDeliverables,
  middleTruncateFilename,
} from "../../components/desktop/taskDetailLogic.ts";
import {
  normalizeTaskDisplayName,
  taskDataTypeKey,
} from "../../components/desktop/downloadFilterLogic.ts";
import { humanTaskLabel } from "./taskCardNaming.ts";
import { taskPageToSceneItems } from "./sceneProgress.ts";
import {
  classifyDetailTaskKind,
  computeTaskDetailDeliveredBytes,
  isDemRawDownloadOnly,
  resolveTaskDetailProviderLabel,
} from "../../components/desktop/taskDetailLogic.ts";
import {
  mapCoreTaskSummaryToStoreTaskSummary,
  projectHistoryTaskSummaryToApplicationTask,
} from "../../lib/desktopHistoryPageProjection.ts";

test("extractDemDeliverables reads all 5 roles from metadata and falls back to legacy destination", () => {
  const full = extractDemDeliverables({
    metadata: {
      dem_deliverables: [
        { role: "raw_dem", path: "/tmp/dem/cop30.tif", size_bytes: 1024 },
        { role: "ellipsoid_dem", path: "/tmp/dem/cop30_ellipsoid.tif", size_bytes: 2048 },
        { role: "sarscape_dem", path: "/tmp/dem/cop30_dem", size_bytes: 4096 },
        { role: "sarscape_hdr", path: "/tmp/dem/cop30_dem.hdr", size_bytes: 256 },
        { role: "sarscape_sml", path: "/tmp/dem/cop30_dem.sml", size_bytes: 512 },
      ],
    },
    destination: "/tmp/dem/cop30.tif",
    bytes_completed: 1024,
  });
  assert.equal(full.length, 5);
  assert.deepEqual(
    full.map((d) => d.role),
    ["raw_dem", "ellipsoid_dem", "sarscape_dem", "sarscape_hdr", "sarscape_sml"],
  );
  assert.equal(demDeliverableRoleI18nKey("raw_dem"), "downloads.detail.demRoleRaw");
  assert.equal(demDeliverableRoleI18nKey("ellipsoid_dem"), "downloads.detail.demRoleEllipsoid");
  assert.equal(demDeliverableRoleI18nKey("sarscape_dem"), "downloads.detail.demRoleSarscapeDem");
  assert.equal(demDeliverableRoleI18nKey("sarscape_hdr"), "downloads.detail.demRoleSarscapeHdr");
  assert.equal(demDeliverableRoleI18nKey("sarscape_sml"), "downloads.detail.demRoleSarscapeSml");

  const legacy = extractDemDeliverables({
    metadata: {},
    destination: "/tmp/dem/legacy_cop30.tif",
    bytes_completed: 9999,
  });
  assert.deepEqual(legacy, [
    { role: "raw_dem", path: "/tmp/dem/legacy_cop30.tif", size_bytes: 9999 },
  ]);
});

test("taskPageToSceneItems preserves metadata.dem_deliverables on mapped items", () => {
  const items = taskPageToSceneItems({
    items: [
      {
        status: "completed",
        bytes_completed: 4096,
        total_bytes: 4096,
        source_total_bytes: null,
        orbit_recheck: null,
        failure: null,
        destination: "/tmp/dem/cop30.tif",
        item: {
          item_id: "dem-item-1",
          display_name: "COP30",
          metadata: {
            dem_deliverables: [
              { role: "raw_dem", path: "/tmp/dem/cop30.tif", size_bytes: 1024 },
              { role: "ellipsoid_dem", path: "/tmp/dem/cop30_ellipsoid.tif", size_bytes: 2048 },
            ],
          },
        },
      },
    ],
  });
  assert.equal(items.length, 1);
  assert.equal(items[0].item_id, "dem-item-1");
  assert.equal(items[0].dem_deliverables?.length, 2);
  assert.equal(items[0].dem_deliverables?.[1].role, "ellipsoid_dem");
});

test("middleTruncateFilename preserves prefix and extension suffix for long filenames", () => {
  const longName = "copernicus_glo30_shushan_aoi_2026_merged_ellipsoid.tif";
  const truncated = middleTruncateFilename(longName, 30);
  assert.ok(truncated.includes("…"));
  assert.ok(truncated.endsWith("ellipsoid.tif"));
  assert.ok(truncated.length <= 31);
});

test("DEM tasks never fall back to SAR 影像 in card naming or type classification", () => {
  assert.equal(
    taskDataTypeKey({ category: "dem_convert", dataset: null, provider: "compat.sar", name: null }),
    "builtin:dem_convert",
  );
  assert.equal(
    normalizeTaskDisplayName({ category: "dem_convert", dataset: null, name: "SAR 影像" }),
    "DEM 高程",
  );
  assert.equal(
    normalizeTaskDisplayName({ category: "dem_convert", dataset: "COP30", name: "" }),
    "Copernicus DEM 30m (GLO-30)",
  );
  const label = humanTaskLabel({
    task_id: "t-dem-1",
    dataset_id: "COP30",
    provider_id: "OPENTOPOGRAPHY",
  });
  assert.notEqual(label.title, "SAR 影像");
  assert.ok(label.title.includes("Copernicus DEM 30m"));
});

test("Major-1: history projection preserves operation and classifies compat.dem / NISAR_DEM / FABDEM as DEM", () => {
  const baseCoreSummary = {
    task_id: "dem-hist-1",
    batch_id: "",
    provider_id: "compat.dem",
    dataset_id: "FABDEM",
    concurrency: 1,
    task_type: null,
    created_at: "2026-12-01T10:00:00Z",
    status: "completed" as const,
    revision: 3,
    updated_at: "2026-12-01T10:05:00Z",
    selected_count: 1,
    delivery_requested_count: 1,
    delivery_rejected_count: 0,
    checked_count: 1,
    active_count: 0,
    paused_count: 0,
    queued_count: 0,
    completed_count: 1,
    failed_count: 0,
    skipped_count: 0,
    cancelled_count: 0,
    terminal_bytes: 1024,
    active_bytes: 0,
    other_bytes: 0,
    transferred_bytes: 1024,
    total_bytes: 1024,
    source_total_bytes: null,
    bytes_per_second: 0,
    transfer_active_millis: 1000,
    active_item: null,
    output_root: "/tmp/dem",
    layout: "direct" as const,
    operation: {
      kind: "dem",
      approved_worker_operation: "dem_download",
    },
    source_task_id: null,
    auxiliary_kind: null,
    actionable: false,
  };

  const storeSummary = mapCoreTaskSummaryToStoreTaskSummary(baseCoreSummary as never);
  assert.equal(storeSummary.operation?.kind, "dem");
  assert.equal(storeSummary.operation?.approved_worker_operation, "dem_download");

  const appTask = projectHistoryTaskSummaryToApplicationTask(baseCoreSummary as never);
  assert.equal(appTask.category, "dem_convert");
  assert.equal(appTask.name, "FABDEM 30m 去林冠地面高程");
  assert.equal(classifyDetailTaskKind(appTask), "dem");

  const nisarDem = humanTaskLabel({
    task_id: "dem-nisar-1",
    dataset_id: "NISAR_DEM",
    provider_id: "compat.dem",
  });
  assert.equal(nisarDem.title, "NISAR Copernicus DEM");

  const nullDatasetCompatDem = humanTaskLabel({
    task_id: "dem-compat-null",
    dataset_id: null,
    provider_id: "compat.dem",
  });
  assert.notEqual(nullDatasetCompatDem.title, "SAR 影像");
});

test("Major-1: TaskDetailView DEM helpers resolve real provider, sum deliverables bytes, and detect raw-only DEM", () => {
  const providerResolved = resolveTaskDetailProviderLabel(
    {
      provider: "compat.dem",
      source_provider_id: "compat.dem",
      data_channel: "COPERNICUS_AWS",
      dataset: "COP30",
      category: "dem_convert",
      name: "Copernicus DEM 30m (GLO-30)",
    },
    "dem",
    "未知",
    "未知渠道",
  );
  assert.equal(providerResolved, "Copernicus AWS 公开 COG");

  const datasetFallback = resolveTaskDetailProviderLabel(
    {
      provider: "compat.dem",
      source_provider_id: "compat.dem",
      data_channel: "",
      dataset: "COP30",
      category: "dem_convert",
      name: "Copernicus DEM 30m (GLO-30)",
    },
    "dem",
    "未知",
    "未知渠道",
  );
  assert.notEqual(datasetFallback, "未知渠道");
  assert.equal(datasetFallback, "Copernicus DEM 30m (GLO-30)");

  const totalBytes = computeTaskDetailDeliveredBytes(
    { bytes_reported: true, done_bytes: 158000 },
    "dem",
    [
      {
        bytes_completed: 158000,
        destination: "/tmp/dem.tif",
        item: {
          metadata: {
            dem_deliverables: [
              { role: "raw_dem", path: "/tmp/dem.tif", size_bytes: 158000 },
              { role: "ellipsoid_dem", path: "/tmp/dem_ellipsoid.tif", size_bytes: 158000 },
              { role: "sarscape_dem", path: "/tmp/dem_dem", size_bytes: 159000 },
              { role: "sarscape_hdr", path: "/tmp/dem_dem.hdr", size_bytes: 700 },
              { role: "sarscape_sml", path: "/tmp/dem_dem.sml", size_bytes: 800 },
            ],
          },
        },
      },
    ],
  );
  assert.equal(totalBytes, 476500);

  assert.equal(
    isDemRawDownloadOnly(
      { frozen_search_params: { auto_convert_ellipsoid: false, export_sarscape: false } },
      [],
    ),
    true,
  );
  assert.equal(
    isDemRawDownloadOnly(
      { frozen_search_params: { auto_convert_ellipsoid: true, export_sarscape: false } },
      [],
    ),
    false,
  );
  assert.equal(
    isDemRawDownloadOnly(
      { frozen_search_params: {} },
      [
        {
          bytes_completed: 158000,
          destination: "/tmp/dem.tif",
          item: {
            metadata: {
              dem_deliverables: [{ role: "raw_dem", path: "/tmp/dem.tif", size_bytes: 158000 }],
            },
          },
        },
      ],
    ),
    true,
  );
});

test("computeTaskDetailDeliveredBytes deduplicates identical deliverable paths across antimeridian window items", () => {
  const sharedDeliverables = [
    { role: "raw_dem", path: "/tmp/dem/antimeridian_merged.tif", size_bytes: 158000 },
    { role: "ellipsoid_dem", path: "/tmp/dem/antimeridian_merged_ellipsoid.tif", size_bytes: 158000 },
    { role: "sarscape_dem", path: "/tmp/dem/antimeridian_merged_dem", size_bytes: 159000 },
    { role: "sarscape_hdr", path: "/tmp/dem/antimeridian_merged_dem.hdr", size_bytes: 700 },
    { role: "sarscape_sml", path: "/tmp/dem/antimeridian_merged_dem.sml", size_bytes: 800 },
  ];
  const totalBytes = computeTaskDetailDeliveredBytes(
    { bytes_reported: true, done_bytes: 158000 },
    "dem",
    [
      {
        bytes_completed: 79000,
        destination: "/tmp/dem/antimeridian_merged.tif",
        item: { metadata: { dem_deliverables: sharedDeliverables } },
      },
      {
        bytes_completed: 79000,
        destination: "/tmp/dem/antimeridian_merged.tif",
        item: { metadata: { dem_deliverables: sharedDeliverables } },
      },
    ],
  );
  assert.equal(totalBytes, 476500);
});
