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
