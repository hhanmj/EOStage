import assert from "node:assert/strict";
import test from "node:test";

import {
  buildTaskManifestCsvContent,
  buildTaskManifestCsvFileName,
  collectDeliveredFilePaths,
  escapeCsvCell,
  formatAcquisitionTimestamp,
  resolveDeliveredFilePath,
  resolveDetailItemDisplayLabel,
} from "./taskDetailLogic.ts";

test("escapeCsvCell neutralizes spreadsheet formula injection triggers while leaving normal values untouched", () => {
  // All direct formula triggers (=, +, -, @, \t, \r) and leading whitespace before formula operators
  assert.equal(escapeCsvCell("=cmd|'/C calc'!A0"), `"'=cmd|'/C calc'!A0"`);
  assert.equal(escapeCsvCell("+1+1"), `"'+1+1"`);
  assert.equal(escapeCsvCell("-2+3"), `"'-2+3"`);
  assert.equal(escapeCsvCell("@SUM(1,2)"), `"'@SUM(1,2)"`);
  assert.equal(escapeCsvCell("\t=1"), `"'\t=1"`);
  assert.equal(escapeCsvCell("\r+1"), `"'\r+1"`);
  assert.equal(escapeCsvCell("  =HYPERLINK(\"https://example.com\",\"click\")"), `"'  =HYPERLINK(""https://example.com"",""click"")"`);

  // Normal timestamps, UNIX/Windows paths, scene IDs, and empty cells remain unchanged
  assert.equal(escapeCsvCell("2026-12-13 21:11:05 UTC"), `"2026-12-13 21:11:05 UTC"`);
  assert.equal(escapeCsvCell("/mnt/EXT_DRIVE/NISAR_L2.h5"), `"/mnt/EXT_DRIVE/NISAR_L2.h5"`);
  assert.equal(escapeCsvCell("C:\\downloads\\S1A.zip"), `"C:\\downloads\\S1A.zip"`);
  assert.equal(escapeCsvCell("S1A_IW_SLC__1SDV_2026-12-13"), `"S1A_IW_SLC__1SDV_2026-12-13"`);
  assert.equal(escapeCsvCell(""), `""`);
});

test("buildTaskManifestCsvContent neutralizes formula payloads across item fields and preserves clean values", () => {
  const csv = buildTaskManifestCsvContent(
    [
      {
        status: "failed",
        bytes_completed: 0,
        total_bytes: null,
        destination: "/mnt/EXT_DRIVE",
        started_at: "2026-12-18T01:00:00Z",
        finished_at: "2026-12-18T01:02:00Z",
        failure: { reason_zh: "=cmd|' /C calc'!A0" },
        item: {
          item_id: "@SUM(1,2)",
          display_name: "  =HYPERLINK(\"https://example.com\")",
          acquisition_datetime: "2026-12-13T21:11:05.000000Z",
          metadata: {},
        },
      },
      {
        status: "completed",
        bytes_completed: 1024,
        total_bytes: 1024,
        destination: "/mnt/EXT_DRIVE/S1A_IW_SLC__1SDV_20261213.zip",
        started_at: "2026-12-18T01:00:00Z",
        finished_at: "2026-12-18T01:01:00Z",
        failure: null,
        item: {
          item_id: "S1A-OK-1",
          display_name: "S1A_IW_SLC__1SDV_20261213.zip",
          acquisition_datetime: "2026-12-13T21:11:05.000000Z",
          metadata: {},
        },
      },
    ],
    "/mnt/EXT_DRIVE",
  );

  const lines = csv.split("\n");
  assert.equal(lines.length, 3);
  assert.ok(lines[1]!.includes(`"'=HYPERLINK(""https://example.com"")"`));
  assert.ok(lines[1]!.includes(`"'@SUM(1,2)"`));
  assert.ok(lines[1]!.includes(`"'=cmd|' /C calc'!A0"`));
  assert.ok(lines[1]!.includes(`"2026-12-13 21:11:05 UTC"`));

  assert.ok(lines[2]!.includes(`"S1A_IW_SLC__1SDV_20261213.zip"`));
  assert.ok(lines[2]!.includes(`"/mnt/EXT_DRIVE/S1A_IW_SLC__1SDV_20261213.zip"`));
});

test("collectDeliveredFilePaths deduplicates concrete file paths and skips directory-only or failed entries", () => {
  const paths = collectDeliveredFilePaths(
    [
      { destination: "/mnt/EXT_DRIVE", status: "failed" },
      { destination: "/mnt/EXT_DRIVE/A.h5", status: "completed" },
      { destination: "/mnt/EXT_DRIVE/A.h5", status: "skipped" },
      { destination: "/mnt/EXT_DRIVE/B.h5.part", status: "failed" },
      { destination: "/mnt/EXT_DRIVE/C.h5", status: "completed" },
    ],
    "/mnt/EXT_DRIVE",
  );
  assert.deepEqual(paths, ["/mnt/EXT_DRIVE/A.h5", "/mnt/EXT_DRIVE/C.h5"]);
  assert.equal(resolveDeliveredFilePath({ destination: "/mnt/EXT_DRIVE/", status: "completed" }, "/mnt/EXT_DRIVE"), null);
  assert.equal(formatAcquisitionTimestamp("2026-12-13T21:11:05.000000Z"), "2026-12-13 21:11:05 UTC");
});

test("buildTaskManifestCsvFileName treats astral Unicode code points as single characters matching Rust .chars()", () => {
  assert.equal(buildTaskManifestCsvFileName("foo😀"), "foo_-manifest.csv");
  assert.equal(buildTaskManifestCsvFileName("éabc"), "_abc-manifest.csv");
  assert.equal(buildTaskManifestCsvFileName("task-1"), "task-1-manifest.csv");
});

test("resolveDetailItemDisplayLabel derives canonical Burst scene ID for legacy rows while preserving basename", () => {
  const canonicalId = "S1A_IW_SLC__1SDV_20261201T120000_IW3_VV_LEGACY-BURST";
  const deliveredPath = `/downloads/${canonicalId}/3.tiff`;
  const result = resolveDetailItemDisplayLabel(
    {
      destination: deliveredPath,
      item: {
        item_id: "legacy-burst-tiff",
        display_name: "3.tiff",
        metadata: {},
      },
    },
    deliveredPath,
  );
  assert.equal(result.readableSceneName, canonicalId);
  assert.equal(result.fileLabel, canonicalId);
  assert.equal(result.assetBasename, "3.tiff");
});
