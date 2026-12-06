import assert from "node:assert/strict";
import test from "node:test";

import { buildSceneFullCopyText, buildSceneRowMetaDisplay } from "./catalogProductInfo.ts";
import { mapOpenGeodataResponseToScenes } from "./openGeodataSceneMapper.ts";
import { sceneFootprintRenderModel } from "./sceneFootprint.ts";

test("mapOpenGeodataResponseToScenes keeps acquisition_datetime empty for static GEM Active Faults even when openEndDate is passed", () => {
  const res = {
    ok: true,
    dataset: "gem_active_faults",
    provider: "GEM Foundation (GAF-DB)",
    items: [
      {
        id: "GEM_GAF_85",
        catalog_id: "GAF_85",
        catalog_name: "HimaTibetMap",
        name: "Longmenshan Thrust",
        title: "Longmenshan Thrust (Reverse · HimaTibetMap)",
        product_type: "Reverse",
        slip_type: "Reverse",
        slip_rate_mm_yr: 3.2,
        platform: "GEM Active Faults",
        bbox: [102.0, 30.0, 103.5, 31.5],
        geometry: {
          type: "Polygon",
          coordinates: [
            [
              [102.0, 30.0],
              [103.5, 30.0],
              [103.5, 31.5],
              [102.0, 31.5],
              [102.0, 30.0],
            ],
          ],
        },
      },
    ],
  };

  const rows = mapOpenGeodataResponseToScenes(
    "geodesy.gem.active-faults.v1",
    res,
    { west: 101.0, south: 29.0, east: 106.0, north: 33.0 },
    "2026-12-04",
  );
  assert.equal(rows.length, 1);
  assert.equal(rows[0]?.acquisition_datetime, "");

  const meta = buildSceneRowMetaDisplay(rows[0]!);
  assert.equal(meta.compactTime, "");
  assert.equal(meta.scaleOrSpanText, "3.20 mm/yr");
  assert.equal(meta.placeOrStation, "HimaTibetMap");

  const copyText = buildSceneFullCopyText(rows[0]!);
  assert.equal(copyText.includes("Acquisition UTC"), false);
  assert.equal(copyText.includes("2026-12-04"), false);
});

test("sceneFootprintRenderModel admits antimeridian MultiPolygon seam components without merging into a 360-degree box", () => {
  const multiPolygon = {
    type: "MultiPolygon",
    coordinates: [
      [
        [
          [179.6, -17.5],
          [180.0, -17.5],
          [180.0, -17.4],
          [179.6, -17.4],
          [179.6, -17.5],
        ],
      ],
      [
        [
          [-180.0, -17.42],
          [-179.7, -17.42],
          [-179.7, -17.3],
          [-180.0, -17.3],
          [-180.0, -17.42],
        ],
      ],
    ],
  };
  const rendered = sceneFootprintRenderModel(multiPolygon);
  assert.ok(rendered !== null);
  assert.equal(rendered.polygons.length, 2);
  for (const poly of rendered.polygons) {
    const lons = poly[0]!.map(([, lon]) => lon);
    const width = Math.max(...lons) - Math.min(...lons);
    assert.ok(width > 0 && width < 1.0, `each seam polygon should remain local, got width=${width}`);
  }
});
