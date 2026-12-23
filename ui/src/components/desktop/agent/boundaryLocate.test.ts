import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  bboxesMatchClosely,
  buildBboxPolygonGeometry,
  isRealNonRectangularPolygon,
} from "./boundaryLocate.ts";

describe("boundaryLocate helpers", () => {
  it("distinguishes real polygons from axis-aligned bbox rectangles", () => {
    const rectPoly = buildBboxPolygonGeometry({
      west: 91.5,
      south: 30.8,
      east: 92.6,
      north: 31.8,
    });
    assert.equal(isRealNonRectangularPolygon(rectPoly), false);
    assert.equal(
      isRealNonRectangularPolygon({
        type: "Feature",
        properties: {},
        geometry: rectPoly,
      }),
      false
    );
    assert.equal(isRealNonRectangularPolygon(null), false);

    const realPoly = {
      type: "Polygon",
      coordinates: [
        [
          [91.5, 31.2],
          [91.8, 31.7],
          [92.3, 31.8],
          [92.6, 31.3],
          [92.1, 30.9],
          [91.6, 30.8],
          [91.5, 31.2],
        ],
      ],
    };
    assert.equal(isRealNonRectangularPolygon(realPoly), true);
    assert.equal(
      isRealNonRectangularPolygon({
        type: "Feature",
        properties: { name: "Seni" },
        geometry: realPoly,
      }),
      true
    );
    assert.equal(
      isRealNonRectangularPolygon({
        type: "MultiPolygon",
        coordinates: [realPoly.coordinates],
      }),
      true
    );
  });

  it("matches identical and slightly rounded bboxes while rejecting different regions", () => {
    const seni = { west: 91.45, south: 30.78, east: 92.68, north: 31.92, crs: "EPSG:4326" };
    const seniRounded = { west: 91.46, south: 30.79, east: 92.67, north: 31.91, crs: "EPSG:4326" };
    const hefei = { west: 116.68, south: 30.94, east: 117.87, north: 32.54, crs: "EPSG:4326" };
    const neighbor = { west: 92.68, south: 30.78, east: 93.8, north: 31.92, crs: "EPSG:4326" };

    assert.equal(bboxesMatchClosely(seni, seni), true);
    assert.equal(bboxesMatchClosely(seni, seniRounded), true);
    assert.equal(bboxesMatchClosely(seni, hefei), false);
    assert.equal(bboxesMatchClosely(seni, neighbor), false);
    assert.equal(bboxesMatchClosely(seni, null), false);
  });
});
