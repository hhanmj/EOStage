import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  bboxesMatchClosely,
  buildBboxPolygonGeometry,
  isRealNonRectangularPolygon,
  isValidFiniteBbox,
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

    // Small disjoint regions must never match due to a fixed degree tolerance floor
    const smallA = { west: 10, south: 45, east: 10.005, north: 45.005, crs: "EPSG:4326" };
    const smallB = { west: 10.015, south: 45.015, east: 10.02, north: 45.02, crs: "EPSG:4326" };
    const smallAMatch = { west: 10.0001, south: 45.0001, east: 10.0049, north: 45.0049, crs: "EPSG:4326" };
    assert.equal(bboxesMatchClosely(smallA, smallB), false);
    assert.equal(bboxesMatchClosely(smallA, smallAMatch), true);
  });

  it("supports antimeridian-crossing bboxes (west > east) and rejects invalid bounds", () => {
    const fiji = { west: 177.2, south: -20.5, east: -178.1, north: -15.8, crs: "EPSG:4326" };
    const fijiRounded = { west: 177.21, south: -20.49, east: -178.09, north: -15.81, crs: "EPSG:4326" };
    const tonga = { west: -176.5, south: -22.0, east: -173.5, north: -15.0, crs: "EPSG:4326" };

    assert.equal(isValidFiniteBbox(fiji), true);
    assert.equal(isValidFiniteBbox({ west: 10, south: 0, east: 10, north: 5 }), false);
    assert.equal(isValidFiniteBbox({ west: 10, south: 5, east: 20, north: 5 }), false);
    assert.equal(isValidFiniteBbox({ west: 10, south: -95, east: 20, north: 5 }), false);
    assert.equal(isValidFiniteBbox({ west: -185, south: 0, east: 20, north: 5 }), false);

    assert.equal(bboxesMatchClosely(fiji, fijiRounded), true);
    assert.equal(bboxesMatchClosely(fiji, tonga), false);

    const geom = buildBboxPolygonGeometry(fiji) as { coordinates: number[][][] };
    const xs = geom.coordinates[0].map((p) => p[0]);
    assert.ok(xs[1] > xs[0], "antimeridian bbox polygon must unwrap east longitude past 180");
    assert.equal(xs[1], -178.1 + 360);
  });
});
