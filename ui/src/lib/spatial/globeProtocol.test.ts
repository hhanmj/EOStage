import assert from "node:assert/strict";
import test from "node:test";
import {
  buildGlobeMapStyle,
  globePointerLonLat,
  resolveGlobeBasemap,
} from "./globeProtocol.ts";

const styleBasemap = (style: ReturnType<typeof buildGlobeMapStyle>) => {
  const source = style.sources?.basemap;
  assert.equal(source?.type, "raster");
  if (source?.type !== "raster") throw new Error("missing raster");
  return source;
};

test("globe basemaps exclude GCJ-02 and fall back to WGS84 Esri imagery", () => {
  for (const key of ["gaodeMap", "gaodeSatellite"]) {
    assert.equal(resolveGlobeBasemap(key), "arcgisSatellite");
    const source = styleBasemap(buildGlobeMapStyle({ basemapKey: key }));
    assert.ok(source.tiles?.every((url) => url.includes("arcgisonline.com")));
    assert.ok(source.tiles?.every((url) => !url.includes("autonavi.com")));
  }
  assert.equal(resolveGlobeBasemap("osm"), "osm");
  assert.equal(resolveGlobeBasemap("tiandituVector"), "tiandituVector");
  assert.equal(resolveGlobeBasemap("not-a-provider"), "arcgisSatellite");
});

test("Carto retina templates use MapLibre ratio tokens", () => {
  const source = styleBasemap(buildGlobeMapStyle({ basemapKey: "cartoDark" }));
  assert.equal(source.tiles?.length, 4);
  assert.ok(source.tiles?.every((url) => url.includes("{ratio}.png")));
  assert.ok(source.tiles?.every((url) => !url.includes("{r}")));
  assert.ok(source.tiles?.every((url) => !url.includes("{s}")));
});

test("Tianditu credentials are forwarded on initial and rebuilt globe styles", () => {
  for (const token of ["first key", "rotated&key"]) {
    const source = styleBasemap(buildGlobeMapStyle({
      basemapKey: "tiandituSatellite",
      tiandituToken: token,
    }));
    assert.equal(source.tiles?.length, 8);
    assert.ok(source.tiles?.every((url) => url.endsWith(`tk=${encodeURIComponent(token)}`)));
  }
});

const identity = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1];
const camera = {
  projection: "globe" as const,
  globeness: 1,
  verticalPerspective: {
    projection: "vertical-perspective" as const,
    cameraPosition: [0, 0, 2],
    inverseModelViewProjectionMatrix: identity,
    width: 100,
    height: 100,
  },
};

test("globe ray hit-testing returns WGS84 lon/lat on the visible surface", () => {
  const coordinate = globePointerLonLat(camera, { x: 50, y: 50 });
  assert.ok(coordinate);
  assert.ok(Math.abs(coordinate[0]) < 1e-9);
  assert.ok(Math.abs(coordinate[1]) < 1e-9);
  assert.deepEqual(globePointerLonLat(camera.verticalPerspective, [50, 50]), coordinate);
});

test("globe ray hit-testing rejects outer-space rays instead of reporting horizon coordinates", () => {
  assert.equal(globePointerLonLat(camera, { x: 200, y: 50 }), null);
  assert.equal(globePointerLonLat(camera, { x: 50, y: -50 }), null);
  assert.equal(globePointerLonLat(camera, { x: Number.NaN, y: 50 }), null);
  assert.equal(globePointerLonLat(null, { x: 50, y: 50 }), null);
  assert.equal(globePointerLonLat({ projection: "globe", globeness: 0 }, { x: 50, y: 50 }), null);
});
