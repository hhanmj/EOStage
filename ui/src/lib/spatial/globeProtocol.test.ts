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

test("globe style includes the zero-key Terrarium DEM source", () => {
  const source = buildGlobeMapStyle({ basemapKey: "arcgisSatellite" }).sources?.["globe-terrain"];
  assert.equal(source?.type, "raster-dem");
  if (source?.type !== "raster-dem") throw new Error("missing terrain source");
  assert.equal(source.encoding, "terrarium");
  assert.equal(source.tileSize, 256);
  assert.equal(source.maxzoom, 12);
  assert.deepEqual(source.tiles, ["https://s3.amazonaws.com/elevation-tiles-prod/terrarium/{z}/{x}/{y}.png"]);
});

test("globe style layers place hillshade and labels between basemap and vectors", () => {
  const style = buildGlobeMapStyle({ basemapKey: "arcgisSatellite" });
  assert.equal(style.layers.find((layer) => layer.id === "globe-basemap")?.paint?.["raster-resampling"], "linear");
  const ids = style.layers.map((layer) => layer.id);
  assert.ok(ids.indexOf("globe-basemap") < ids.indexOf("globe-hillshade"));
  assert.ok(ids.indexOf("globe-hillshade") < ids.indexOf("globe-place-labels"));
  assert.deepEqual(style.layers.find((layer) => layer.id === "globe-hillshade")?.paint?.["hillshade-exaggeration"], ["interpolate", ["linear"], ["zoom"], 6, 0.22, 11, 0.16, 13, 0]);
  assert.equal(style.layers.find((layer) => layer.id === "globe-place-labels")?.layout?.visibility, "visible");
  const labels = style.sources?.["place-labels"];
  assert.equal(labels?.type, "raster");
  if (labels?.type === "raster") {
    assert.equal(labels.tiles?.length, 8);
    assert.ok(labels.tiles?.every((url) => url.includes("cia_w") && url.includes("tk=")));
  }
  const hybrid = buildGlobeMapStyle({ basemapKey: "googleHybrid" });
  assert.equal(hybrid.layers.find((layer) => layer.id === "globe-place-labels")?.layout?.visibility, "none");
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

test("globe ray hit-testing recovers off-equator and polar WGS84 latitudes", () => {
  const locations: Array<{ name: string; lng: number; lat: number }> = [
    { name: "Beijing", lng: 116.4, lat: 39.9 },
    { name: "London", lng: -0.12, lat: 51.5 },
    { name: "Sydney", lng: 151.2, lat: -33.87 },
    { name: "North Pole", lng: 0, lat: 90 },
  ];
  for (const location of locations) {
    const lng = location.lng * Math.PI / 180;
    const lat = location.lat * Math.PI / 180;
    const vector = [Math.sin(lng) * Math.cos(lat), Math.sin(lat), Math.cos(lng) * Math.cos(lat)];
    const matrix = [...identity];
    matrix[10] = 0;
    matrix[12] = vector[0]!;
    matrix[13] = vector[1]!;
    matrix[14] = vector[2]!;
    const coordinate = globePointerLonLat({
      ...camera,
      verticalPerspective: { ...camera.verticalPerspective, cameraPosition: vector.map((value) => value * 2), inverseModelViewProjectionMatrix: matrix },
    }, { x: 50, y: 50 });
    assert.ok(coordinate, location.name);
    assert.ok(Math.abs(coordinate[0] - location.lng) < 1e-6, `${location.name} longitude`);
    assert.ok(Math.abs(coordinate[1] - location.lat) < 1e-6, `${location.name} latitude`);
  }
});

test("globe ray hit-testing rejects outer-space rays instead of reporting horizon coordinates", () => {
  assert.equal(globePointerLonLat(camera, { x: 200, y: 50 }), null);
  assert.equal(globePointerLonLat(camera, { x: 50, y: -50 }), null);
  assert.equal(globePointerLonLat(camera, { x: Number.NaN, y: 50 }), null);
  assert.equal(globePointerLonLat(null, { x: 50, y: 50 }), null);
  assert.equal(globePointerLonLat({ projection: "globe", globeness: 0 }, { x: 50, y: 50 }), null);
});

test("globe style configures all three Tianditu annotation layers (cia, cva, cta) and honors placeLabelMode", () => {
  const token = "my-tdt-token";
  const vectorStyle = buildGlobeMapStyle({
    basemapKey: "arcgisSatellite",
    tiandituToken: token,
    placeLabelMode: "vector",
  });
  const cia = vectorStyle.sources?.["place-labels"];
  const cva = vectorStyle.sources?.["place-labels-vector"];
  const cta = vectorStyle.sources?.["place-labels-terrain"];
  assert.equal(cia?.type, "raster");
  assert.equal(cva?.type, "raster");
  assert.equal(cta?.type, "raster");
  if (cia?.type === "raster" && cva?.type === "raster" && cta?.type === "raster") {
    assert.ok(cia.tiles?.every((u) => u.includes("cia_w") && u.includes(`tk=${token}`)));
    assert.ok(cva.tiles?.every((u) => u.includes("cva_w") && u.includes(`tk=${token}`)));
    assert.ok(cta.tiles?.every((u) => u.includes("cta_w") && u.includes(`tk=${token}`)));
    assert.equal(cia.maxzoom, 18);
    assert.equal(cva.maxzoom, 18);
    assert.equal(cta.maxzoom, 14);
  }
  const visOf = (style: ReturnType<typeof buildGlobeMapStyle>, id: string) =>
    style.layers.find((layer) => layer.id === id)?.layout?.visibility;
  assert.equal(visOf(vectorStyle, "globe-place-labels"), "none");
  assert.equal(visOf(vectorStyle, "globe-place-labels-vector"), "visible");
  assert.equal(visOf(vectorStyle, "globe-place-labels-terrain"), "none");

  const terrainStyle = buildGlobeMapStyle({
    basemapKey: "arcgisSatellite",
    tiandituToken: token,
    placeLabelMode: "terrain",
  });
  assert.equal(visOf(terrainStyle, "globe-place-labels"), "none");
  assert.equal(visOf(terrainStyle, "globe-place-labels-vector"), "none");
  assert.equal(visOf(terrainStyle, "globe-place-labels-terrain"), "visible");

  const offStyle = buildGlobeMapStyle({
    basemapKey: "arcgisSatellite",
    tiandituToken: token,
    placeLabelMode: "off",
  });
  assert.equal(visOf(offStyle, "globe-place-labels"), "none");
  assert.equal(visOf(offStyle, "globe-place-labels-vector"), "none");
  assert.equal(visOf(offStyle, "globe-place-labels-terrain"), "none");

  const hybridStyle = buildGlobeMapStyle({
    basemapKey: "googleHybrid",
    tiandituToken: token,
    placeLabelMode: "terrain",
  });
  assert.equal(visOf(hybridStyle, "globe-place-labels"), "none");
  assert.equal(visOf(hybridStyle, "globe-place-labels-vector"), "none");
  assert.equal(visOf(hybridStyle, "globe-place-labels-terrain"), "none");
});

test("globe style configures Tianditu world boundary (ibo_w) source and independent toggle visibility", () => {
  const token = "my-tdt-token";
  const offStyle = buildGlobeMapStyle({
    basemapKey: "arcgisLightGray",
    tiandituToken: token,
    placeLabelMode: "off",
    worldBoundaryEnabled: false,
  });
  const boundarySrc = offStyle.sources?.["world-boundary"];
  assert.equal(boundarySrc?.type, "raster");
  if (boundarySrc?.type === "raster") {
    assert.equal(boundarySrc.tiles?.length, 8);
    assert.ok(boundarySrc.tiles?.every((u) => u.includes("/ibo_w/wmts") && u.includes(`tk=${token}`)));
    assert.equal(boundarySrc.maxzoom, 10);
  }
  const offLayer = offStyle.layers.find((layer) => layer.id === "globe-world-boundary");
  assert.equal(offLayer?.layout?.visibility, "none");

  const onStyle = buildGlobeMapStyle({
    basemapKey: "arcgisLightGray",
    tiandituToken: token,
    placeLabelMode: "off",
    worldBoundaryEnabled: true,
  });
  const onLayer = onStyle.layers.find((layer) => layer.id === "globe-world-boundary");
  assert.equal(onLayer?.layout?.visibility, "visible");
  const ids = onStyle.layers.map((layer) => layer.id);
  assert.ok(ids.indexOf("eostage-anchor-swipe-clip") < ids.indexOf("globe-world-boundary"));
  assert.ok(ids.indexOf("globe-world-boundary") < ids.indexOf("globe-place-labels"));
  assert.ok(ids.indexOf("globe-world-boundary") < ids.indexOf("eostage-anchor-place-labels"));
});
