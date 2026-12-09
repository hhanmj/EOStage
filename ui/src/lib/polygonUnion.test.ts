import assert from "node:assert/strict";
import test from "node:test";
import { ringSignedArea, unionPolygons } from "./polygonUnion.ts";
import { mergeAoiRegions } from "./aoiBookmarksAndMerge.ts";

function polygonArea(coords: number[][][]): number {
  let area = Math.abs(ringSignedArea(coords[0] as [number, number][]));
  for (let i = 1; i < coords.length; i += 1) {
    area -= Math.abs(ringSignedArea(coords[i] as [number, number][]));
  }
  return area;
}

function assertValidClosedRings(geometry: Record<string, unknown>): void {
  const type = geometry.type;
  assert.ok(type === "Polygon" || type === "MultiPolygon", `unexpected type: ${String(type)}`);
  const polygons =
    type === "Polygon"
      ? [geometry.coordinates as number[][][]]
      : (geometry.coordinates as number[][][][]);
  assert.ok(polygons.length > 0);
  for (const poly of polygons) {
    assert.ok(poly.length >= 1);
    for (const ring of poly) {
      assert.ok(ring.length >= 4, "ring must have >= 4 positions");
      assert.deepEqual(ring[0], ring[ring.length - 1], "ring must be closed");
      for (let i = 0; i < ring.length - 1; i += 1) {
        assert.notDeepEqual(ring[i], ring[i + 1], "ring must not have consecutive duplicate vertices");
      }
      for (const pt of ring) {
        assert.equal(pt.length, 2, "coordinates must be 2D [lng, lat]");
        assert.ok(Number.isFinite(pt[0]) && pt[0] >= -180 && pt[0] <= 180);
        assert.ok(Number.isFinite(pt[1]) && pt[1] >= -90 && pt[1] <= 90);
      }
    }
  }
}

test("unionPolygons keeps disjoint polygons as separate MultiPolygon components", () => {
  const p1 = [[[116.0, 31.0], [117.0, 31.0], [117.0, 32.0], [116.0, 32.0], [116.0, 31.0]]];
  const p2 = [[[118.0, 31.0], [119.0, 31.0], [119.0, 32.0], [118.0, 32.0], [118.0, 31.0]]];
  const unioned = unionPolygons([p1, p2]);
  assert.equal(unioned.length, 2);
});

test("unionPolygons merges adjacent edge-sharing polygons into a single Polygon", () => {
  const luan = [[[116.0, 31.0], [117.0, 31.0], [117.0, 32.0], [116.0, 32.0], [116.0, 31.0]]];
  const hefei = [[[117.0, 31.0], [118.0, 31.0], [118.0, 32.0], [117.0, 32.0], [117.0, 31.0]]];
  const unioned = unionPolygons([luan, hefei]);
  assert.equal(unioned.length, 1);
  assert.ok(Math.abs(polygonArea(unioned[0]) - 2.0) < 1e-9);
});

test("unionPolygons merges slightly overlapping adjacent polygons without double-counting area", () => {
  // Simulates OSM/DataV adjacent cities with a 0.01 deg boundary sliver overlap
  const luan = [[[116.0, 31.0], [117.01, 31.0], [117.01, 32.0], [116.0, 32.0], [116.0, 31.0]]];
  const hefei = [[[117.0, 31.0], [118.0, 31.0], [118.0, 32.0], [117.0, 32.0], [117.0, 31.0]]];
  const unioned = unionPolygons([luan, hefei]);
  assert.equal(unioned.length, 1);
  assert.ok(Math.abs(polygonArea(unioned[0]) - 2.0) < 1e-9);
});

test("unionPolygons merges jagged multi-vertex overlapping adjacent boundaries", () => {
  const leftBorder: [number, number][] = [];
  const rightBorder: [number, number][] = [];
  for (let i = 0; i <= 20; i += 1) {
    const y = 31.0 + i * 0.05;
    const xOffset = 0.02 * Math.sin(i * 0.7);
    leftBorder.push([117.005 + xOffset, y]);
    rightBorder.push([116.995 + xOffset, y]);
  }
  const polyA = [[[116.0, 31.0], ...leftBorder, [116.0, 32.0], [116.0, 31.0]]];
  const polyB = [[[118.0, 32.0], ...[...rightBorder].reverse(), [118.0, 31.0], [118.0, 32.0]]];
  const unioned = unionPolygons([polyA, polyB]);
  assert.equal(unioned.length, 1);
  assert.ok(Math.abs(polygonArea(unioned[0]) - 2.0) < 1e-6);
});

test("unionPolygons handles contained and duplicate polygons cleanly", () => {
  const outer = [[[116.0, 31.0], [118.0, 31.0], [118.0, 33.0], [116.0, 33.0], [116.0, 31.0]]];
  const inner = [[[116.5, 31.5], [117.5, 31.5], [117.5, 32.5], [116.5, 32.5], [116.5, 31.5]]];
  const unionedContained = unionPolygons([outer, inner]);
  assert.equal(unionedContained.length, 1);
  assert.ok(Math.abs(polygonArea(unionedContained[0]) - 4.0) < 1e-9);

  const unionedDup = unionPolygons([outer, outer]);
  assert.equal(unionedDup.length, 1);
  assert.ok(Math.abs(polygonArea(unionedDup[0]) - 4.0) < 1e-9);
});

test("mergeAoiRegions normalizes unclosed rings, Z coords, and FeatureCollection wrappers", () => {
  const merged = mergeAoiRegions([
    {
      id: "luan",
      label: "六安市",
      bbox: { west: 116.0, south: 31.0, east: 117.01, north: 32.0 },
      geometry: {
        type: "Feature",
        geometry: {
          type: "Polygon",
          // Unclosed ring with Z coordinate and consecutive duplicate vertex
          coordinates: [[[116.0, 31.0, 0], [117.01, 31.0, 0], [117.01, 31.0, 0], [117.01, 32.0, 0], [116.0, 32.0, 0]]],
        },
        properties: {},
      },
    },
    {
      id: "hefei",
      label: "合肥市",
      bbox: { west: 117.0, south: 31.0, east: 118.0, north: 32.0 },
      geometry: {
        type: "MultiPolygon",
        coordinates: [[[[117.0, 31.0], [118.0, 31.0], [118.0, 32.0], [117.0, 32.0], [117.0, 31.0]]]],
      },
    },
  ]);

  assert.ok(merged);
  assert.equal(merged.label, "六安市 + 合肥市");
  assert.equal(merged.geometry.type, "Polygon");
  assertValidClosedRings(merged.geometry);
  assert.deepEqual(merged.tupleBbox, [116.0, 31.0, 118.0, 32.0]);
});
