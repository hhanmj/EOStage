import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test, { afterEach } from "node:test";
import React, { useRef, useState } from "react";
import { waitFor } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { emitLocalDesktopHostEvent } from "../../lib/desktopHostEvents";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
  type DesktopInspectLocalGisFileRequest,
  type DesktopLocalGisInspectResult,
} from "../../lib/desktopShellBridge";
import { unifiedMapLayerStore } from "../../lib/mapLayers/unifiedMapLayerStore";
import {
  createComposerGisRefAttachment,
  inspectLocalGisFile,
  normalizeDroppedGisPaths,
  pushLocalGisResultToMapLayer,
  requiresDeferredVectorAoiResolution,
  resolveCrameriPaletteStops,
} from "../../lib/localGisDrop";
import { CRAMERI_BASE_STOPS } from "../../lib/crameriColormaps";
import { useNativeVectorDropTarget } from "../../lib/vectorDropImport";
import {
  fromWireAttachments,
  mergeUniqueComposerAttachments,
  toWireAttachments,
  type ComposerAttachment,
} from "./agent/composerAttachments";
import { AgentComposer } from "./AgentComposer";
import { GisLayerManagerPanel } from "../map/GisLayerManagerPanel";
import { createWorkbenchTestDesktopShellBridge } from "../../test-utils/workbenchDesktopBridge";

afterEach(() => {
  cleanup();
  clearTestDesktopShellBridge();
  unifiedMapLayerStore.resetForTest();
});

const SAMPLE_RASTER_RESULT: Extract<DesktopLocalGisInspectResult, { ok: true }> = {
  ok: true,
  kind: "raster",
  path: "D:/data/dem_hefei.tif",
  file_name: "dem_hefei.tif",
  extension: ".tif",
  size_bytes: 12_345_678,
  can_map_preview: true,
  map_preview_reason: null,
  crs: "EPSG:4326",
  wgs84_bbox: [117.1, 31.7, 117.4, 32.0],
  preview_data_url: "data:image/png;base64,iVBORw0KGgo=",
  vector_geojson: null,
  aoi_geometry: null,
  metadata: {
    driver: "GTiff",
    width: 1024,
    height: 1024,
    band_count: 1,
    feature_count: null,
    fields: [],
  },
};

const SAMPLE_VECTOR_RESULT: Extract<DesktopLocalGisInspectResult, { ok: true }> = {
  ok: true,
  kind: "vector",
  path: "D:/data/study.shp",
  file_name: "study.shp",
  extension: ".shp",
  size_bytes: 4096,
  can_map_preview: true,
  map_preview_reason: null,
  crs: "EPSG:4326",
  wgs84_bbox: [117.0, 31.6, 117.5, 32.1],
  preview_data_url: null,
  vector_geojson: {
    type: "FeatureCollection",
    features: [
      {
        type: "Feature",
        properties: { name: "Hefei" },
        geometry: {
          type: "Polygon",
          coordinates: [[[117.0, 31.6], [117.5, 31.6], [117.5, 32.1], [117.0, 32.1], [117.0, 31.6]]],
        },
      },
    ],
  },
  aoi_geometry: {
    type: "Polygon",
    coordinates: [[[117.0, 31.6], [117.5, 31.6], [117.5, 32.1], [117.0, 32.1], [117.0, 31.6]]],
  },
  metadata: {
    driver: "SHP",
    feature_count: 1,
    fields: ["name"],
    display_field: "name",
  },
};

function mockRect(left: number, top: number, right: number, bottom: number): DOMRect {
  return {
    left,
    top,
    right,
    bottom,
    width: right - left,
    height: bottom - top,
    x: left,
    y: top,
    toJSON: () => ({}),
  } as DOMRect;
}

test("normalizeDroppedGisPaths collapses shapefile sidecars and deduplicates paths", () => {
  const normalized = normalizeDroppedGisPaths([
    "D:/data/study.shp",
    "D:/data/study.dbf",
    "D:/data/study.shx",
    "D:/data/study.prj",
    "D:/data/study.cpg",
    "d:/data/STUDY.SHP",
    "D:/data/dem.tif",
    "D:/data/sub.gpkg",
    "D:/data/readme.txt",
  ]);
  assert.deepEqual(normalized, [
    "D:/data/study.shp",
    "D:/data/dem.tif",
    "D:/data/sub.gpkg",
  ]);
});

test("coordinate-based drop routing dispatches map drop to layer stack and chat drop to GIS ref card", async () => {
  const calls: DesktopInspectLocalGisFileRequest[] = [];
  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      inspectLocalGisFile: async (req) => {
        calls.push(req);
        if (req.path.endsWith(".tif")) {
          return req.render_preview
            ? SAMPLE_RASTER_RESULT
            : { ...SAMPLE_RASTER_RESULT, preview_data_url: null };
        }
        return req.render_preview
          ? SAMPLE_VECTOR_RESULT
          : { ...SAMPLE_VECTOR_RESULT, vector_geojson: null, aoi_geometry: null };
      },
    },
  });

  function SplitDropHarness() {
    const chatRef = useRef<HTMLDivElement | null>(null);
    const mapRef = useRef<HTMLDivElement | null>(null);
    const [chatHover, setChatHover] = useState(false);
    const [mapHover, setMapHover] = useState(false);
    const [attachments, setAttachments] = useState<ComposerAttachment[]>([]);

    useNativeVectorDropTarget({
      enabled: true,
      priority: 12,
      containerRef: chatRef,
      onHoverChange: setChatHover,
      onPathsDropped: (paths) => {
        void (async () => {
          for (const p of normalizeDroppedGisPaths(paths)) {
            const inspected = await inspectLocalGisFile(p, { renderPreview: false });
            if (inspected.ok) {
              setAttachments((prev) =>
                mergeUniqueComposerAttachments(prev, [createComposerGisRefAttachment(inspected)]),
              );
            }
          }
        })();
      },
    });

    useNativeVectorDropTarget({
      enabled: true,
      priority: 10,
      containerRef: mapRef,
      onHoverChange: setMapHover,
      onPathsDropped: (paths) => {
        void (async () => {
          for (const p of normalizeDroppedGisPaths(paths)) {
            const inspected = await inspectLocalGisFile(p, { renderPreview: true });
            pushLocalGisResultToMapLayer(inspected);
          }
        })();
      },
    });

    return (
      <div>
        <div
          ref={(el) => {
            chatRef.current = el;
            if (el) el.getBoundingClientRect = () => mockRect(0, 0, 500, 800);
          }}
          data-testid="chat-zone"
          data-hover={chatHover ? "true" : "false"}
        >
          <AgentComposer
            value=""
            onInputChange={() => {}}
            onSubmit={() => {}}
            channels={[]}
            channelReadiness={{ ready: true, reason: null, activeLabel: "Test" }}
            attachments={attachments}
            onRemoveAttachment={(id) =>
              setAttachments((prev) => prev.filter((item) => item.id !== id))
            }
            onLoadGisAttachmentToMap={async (att) => {
              if (!att.localPath) return;
              const inspected = await inspectLocalGisFile(att.localPath, { renderPreview: true });
              pushLocalGisResultToMapLayer(inspected);
            }}
          />
        </div>
        <div
          ref={(el) => {
            mapRef.current = el;
            if (el) el.getBoundingClientRect = () => mockRect(500, 0, 1200, 800);
          }}
          data-testid="map-zone"
          data-hover={mapHover ? "true" : "false"}
        />
      </div>
    );
  }

  const view = render(<SplitDropHarness />);

  // Drop raster onto map zone (physical coords with scaleFactor=2 -> CSS 800, 300)
  emitLocalDesktopHostEvent("workbench:file-drop", {
    kind: "drop",
    paths: ["D:/data/dem_hefei.tif"],
    position: { x: 1600, y: 600 },
    scaleFactor: 2,
  });
  await waitFor(() =>
    assert.equal(unifiedMapLayerStore.getWorkspaceSnapshot("manual").orderedLayerIds.length, 1),
  );
  assert.equal(calls[0].render_preview, true);
  {
    const ws = unifiedMapLayerStore.getWorkspaceSnapshot("manual");
    const first = ws.layersById[ws.orderedLayerIds[0]];
    assert.equal(first?.origin, "local_file");
    assert.equal(first?.renderKind, "cog_image");
  }

  // Drop shapefile bundle onto chat zone (physical coords with scaleFactor=2 -> CSS 200, 300)
  emitLocalDesktopHostEvent("workbench:file-drop", {
    kind: "drop",
    paths: ["D:/data/study.shp", "D:/data/study.dbf", "D:/data/study.prj"],
    position: { x: 400, y: 600 },
    scaleFactor: 2,
  });
  await waitFor(() =>
    assert.ok(view.container.querySelector('[data-attachment-kind="gis-ref"]')),
  );
  assert.equal(calls.length, 2);
  assert.equal(calls[1].render_preview, false);
  assert.equal(calls[1].path, "D:/data/study.shp");

  // Click "Load to map" on the chat GIS ref card -> pushes local vector layer to unified stack
  const loadBtn = view.container.querySelector('[data-testid^="composer-attachment-load-map-"]') as HTMLButtonElement;
  assert.ok(loadBtn);
  fireEvent.click(loadBtn);
  await waitFor(() =>
    assert.equal(unifiedMapLayerStore.getWorkspaceSnapshot("manual").orderedLayerIds.length, 2),
  );
  {
    const ws = unifiedMapLayerStore.getWorkspaceSnapshot("manual");
    const top = ws.layersById[ws.orderedLayerIds[0]];
    assert.equal(top?.origin, "local_file");
    assert.equal(top?.renderKind, "geojson_vector");
  }
});

test("toWireAttachments emits strictly allowed SendAttachment fields without UI-only GIS properties", () => {
  const refCard = createComposerGisRefAttachment(SAMPLE_RASTER_RESULT);
  const wire = toWireAttachments([refCard]);
  assert.equal(wire.length, 1);
  assert.equal(wire[0].kind, "file");
  assert.equal(wire[0].name, "dem_hefei.tif");
  assert.equal(wire[0].size_bytes, 12_345_678);
  assert.ok(typeof wire[0].text_content === "string" && wire[0].text_content.length < 2048);

  const allowedKeys = new Set(["kind", "name", "mime_type", "data_base64", "text_content", "size_bytes", "attachment_id"]);
  for (const key of Object.keys(wire[0])) {
    assert.ok(allowedKeys.has(key), `unexpected wire key: ${key}`);
  }
  assert.ok(!("localPath" in wire[0]));
  assert.ok(!("gisKind" in wire[0]));
});

test("unified layer manager shows Set as AOI button and keeps local layers visible with local_file origin", async () => {
  unifiedMapLayerStore.upsertLayer("manual", {
    id: "local-gis:D:/data/study.shp",
    origin: "local_file",
    renderKind: "geojson_vector",
    title: "study.shp",
    bbox: [117.0, 31.6, 117.5, 32.1],
    provenance: { filePath: "D:/data/study.shp", fileFormat: "shapefile" },
    payload: {
      renderKind: "geojson_vector",
      data: SAMPLE_VECTOR_RESULT.vector_geojson as Record<string, unknown>,
      aoiGeometry: SAMPLE_VECTOR_RESULT.aoi_geometry as Record<string, unknown>,
    },
  });

  const aoiCalls: Array<{ id: string; localPath?: string | null }> = [];
  const view = render(
    <GisLayerManagerPanel
      workspaceId="manual"
      onSetLayerAsAoi={(layer) => aoiCalls.push({ id: layer.id, localPath: layer.provenance.filePath })}
    />,
  );

  const badge = view.getByTestId("gis-layer-origin-badge-local-gis:D:/data/study.shp");
  assert.equal(badge.getAttribute("data-origin"), "local_file");

  const btn = view.container.querySelector(
    '[data-testid="gis-layer-set-aoi-local-gis:D:/data/study.shp"]',
  ) as HTMLButtonElement;
  assert.ok(btn, "Set as AOI button must exist on unified layer manager item");
  fireEvent.click(btn);
  assert.equal(aoiCalls.length, 1);
  assert.equal(aoiCalls[0].localPath, "D:/data/study.shp");
});

test("degraded gpkg / unreferenced raster fails map push with reason but builds valid chat ref", () => {
  const gpkgRes: Extract<DesktopLocalGisInspectResult, { ok: true }> = {
    ok: true,
    kind: "vector",
    path: "D:/data/parcels.gpkg",
    file_name: "parcels.gpkg",
    extension: ".gpkg",
    size_bytes: 8192,
    can_map_preview: false,
    map_preview_reason: "GeoPackage (.gpkg) 暂不支持地图直接叠加预览，可拖入对话区交给 AI 工具分析或转换",
    metadata: { driver: "GPKG" },
  };
  const pushed = pushLocalGisResultToMapLayer(gpkgRes);
  assert.equal(pushed.ok, false);
  if (!pushed.ok) {
    assert.match(pushed.error, /\.gpkg/);
  }
  const refCard = createComposerGisRefAttachment(gpkgRes);
  assert.equal(refCard.gisKind, "vector");
  assert.equal(refCard.canMapPreview, false);
  assert.equal(refCard.localPath, "D:/data/parcels.gpkg");
});

test("createComposerGisRefAttachment keeps valid JSON under 4096 chars even for extreme escaped paths and round-trips through fromWireAttachments", () => {
  const normal = createComposerGisRefAttachment(SAMPLE_VECTOR_RESULT);
  const restored = fromWireAttachments(toWireAttachments([normal]));
  assert.equal(restored.length, 1);
  assert.equal(restored[0].localPath, SAMPLE_VECTOR_RESULT.path);
  assert.equal(restored[0].gisKind, "vector");

  const hugeEscapedPath = `D:\\${"dir\\\"".repeat(900)}huge.tif`;
  const hugeResult: Extract<DesktopLocalGisInspectResult, { ok: true }> = {
    ...SAMPLE_RASTER_RESULT,
    path: hugeEscapedPath,
    file_name: `${"a\"".repeat(200)}.tif`,
  };
  const card = createComposerGisRefAttachment(hugeResult);
  assert.ok(typeof card.textContent === "string");
  assert.ok(card.textContent.length < 4096, `expected < 4096 chars, got ${card.textContent.length}`);
  const parsed = JSON.parse(card.textContent) as Record<string, unknown>;
  assert.equal(parsed.kind, "raster");
  assert.equal(parsed.path_truncated, true);

  // Specifically guard the early-exit edge case: raw.length <= budget, escaped length > 4096
  const backslashHeavy = createComposerGisRefAttachment({
    ...SAMPLE_RASTER_RESULT,
    path: "\\".repeat(2500),
    file_name: "a.tif",
  });
  assert.ok(typeof backslashHeavy.textContent === "string");
  assert.ok(
    backslashHeavy.textContent.length < 4096,
    `expected < 4096 chars for backslash-heavy path, got ${backslashHeavy.textContent.length}`,
  );
  const parsedBackslash = JSON.parse(backslashHeavy.textContent) as Record<string, unknown>;
  assert.equal(parsedBackslash.path_truncated, true);
  // Truncated historical refs must not restore a broken localPath
  const restoredTruncated = fromWireAttachments(toWireAttachments([backslashHeavy]));
  assert.equal(restoredTruncated.length, 1);
  assert.equal(restoredTruncated[0].localPath, undefined);
});

test("drop routing falls back cleanly without position and ignores drops outside bounded zones", async () => {
  const hits: string[] = [];

  function OutsideDropHarness() {
    const mapRef = useRef<HTMLDivElement | null>(null);
    useNativeVectorDropTarget({
      enabled: true,
      priority: 10,
      containerRef: mapRef,
      onHoverChange: () => {},
      onPathsDropped: (paths) => hits.push(`map:${paths[0]}`),
    });
    useNativeVectorDropTarget({
      enabled: true,
      priority: 5,
      onHoverChange: () => {},
      onPathsDropped: (paths) => hits.push(`fallback:${paths[0]}`),
    });

    return (
      <div
        ref={(el) => {
          mapRef.current = el;
          if (el) el.getBoundingClientRect = () => mockRect(500, 0, 1200, 800);
        }}
      />
    );
  }

  render(<OutsideDropHarness />);

  // Drop outside bounded mapRef -> routes to unbounded fallback
  emitLocalDesktopHostEvent("workbench:file-drop", {
    kind: "drop",
    paths: ["D:/data/outside.geojson"],
    position: { x: 100, y: 100 },
    scaleFactor: 1,
  });
  // Drop without position -> routes to highest priority target
  emitLocalDesktopHostEvent("workbench:file-drop", {
    kind: "drop",
    paths: ["D:/data/nopos.geojson"],
  });

  await waitFor(() => assert.equal(hits.length, 2));
  assert.deepEqual(hits, ["fallback:D:/data/outside.geojson", "map:D:/data/nopos.geojson"]);
});

test("mixed pmtiles + raster/vector drop routes both pmtiles and local GIS files without early return", async () => {
  const { partitionDroppedMapPaths } = await import("../../lib/localGisDrop");
  const dropped = ["D:/tiles/region.pmtiles", "D:/data/dem_hefei.tif", "D:/data/study.kml"];
  const partitioned = partitionDroppedMapPaths(dropped);
  assert.equal(partitioned.pmtilesPath, "D:/tiles/region.pmtiles");
  assert.deepEqual(partitioned.remainingPaths, ["D:/data/dem_hefei.tif", "D:/data/study.kml"]);
  assert.deepEqual(partitioned.gisPaths, ["D:/data/dem_hefei.tif", "D:/data/study.kml"]);
});

test("KML with consecutive duplicate vertices succeeds through both map-layer drop and AOI-panel drop", async () => {
  const { importVectorPreview } = await import("../../lib/vectorDropImport");
  const kmlDedupGeoJson = {
    type: "FeatureCollection",
    features: [
      {
        type: "Feature",
        properties: { name: "Hefei Dup" },
        geometry: {
          type: "Polygon",
          coordinates: [[[117.1, 31.7], [117.4, 31.7], [117.4, 32.0], [117.1, 32.0], [117.1, 31.7]]],
        },
      },
    ],
  };
  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      aoiNormalize: async () => ({
        ok: true,
        geometry: kmlDedupGeoJson.features[0].geometry,
        bbox: { west: 117.1, south: 31.7, east: 117.4, north: 32.0, crs: "EPSG:4326" },
      }),
      inspectLocalGisFile: async (req) => ({
        ok: true,
        kind: "vector",
        path: req.path,
        file_name: "dup_ring.kml",
        extension: ".kml",
        size_bytes: 512,
        can_map_preview: true,
        map_preview_reason: null,
        crs: "EPSG:4326",
        wgs84_bbox: [117.1, 31.7, 117.4, 32.0],
        preview_data_url: null,
        vector_geojson: req.render_preview ? kmlDedupGeoJson : null,
        aoi_geometry: req.render_preview ? kmlDedupGeoJson.features[0].geometry : null,
        metadata: { driver: "KML", feature_count: 1, fields: ["name"], display_field: "name" },
      }),
    },
  });

  // 1) Map-layer drop path
  const inspected = await inspectLocalGisFile("D:/data/dup_ring.kml", { renderPreview: true });
  const pushed = pushLocalGisResultToMapLayer(inspected);
  assert.equal(pushed.ok, true);
  const wsAfterKml = unifiedMapLayerStore.getWorkspaceSnapshot("manual");
  assert.equal(wsAfterKml.orderedLayerIds.length, 1);
  const kmlLayer = wsAfterKml.layersById[wsAfterKml.orderedLayerIds[0]];
  assert.equal(kmlLayer?.origin, "local_file");
  assert.equal(kmlLayer?.renderKind, "geojson_vector");
  assert.deepEqual(kmlLayer?.bbox, [117.1, 31.7, 117.4, 32.0]);

  // 2) AOI-panel drop path
  const aoiImported = await importVectorPreview(
    {
      ok: true,
      file_name: "dup_ring.kml",
      geojson: kmlDedupGeoJson,
      display_field: "name",
      features: [
        {
          id: "0",
          index: 1,
          name: "Hefei Dup",
          bbox: { west: 117.1, south: 31.7, east: 117.4, north: 32.0, crs: "EPSG:4326" },
          properties: { name: "Hefei Dup" },
        },
      ],
    },
    "dup_ring.kml",
    { persistWorkingAoi: false },
  );
  assert.equal(aoiImported.ok, true);
  if (aoiImported.ok) {
    assert.deepEqual(aoiImported.bbox, {
      west: 117.1,
      south: 31.7,
      east: 117.4,
      north: 32.0,
      crs: "EPSG:4326",
    });
  }
});

test("mixed pmtiles + raster/vector drop aggregates errors across both halves in any completion order", async () => {
  const { runMixedMapDrop } = await import("../../lib/localGisDrop");

  function deferred<T>() {
    let resolve!: (value: T) => void;
    const promise = new Promise<T>((r) => {
      resolve = r;
    });
    return { promise, resolve };
  }

  // Case A: raster fails first, then pmtiles succeeds -> raster error MUST NOT be erased.
  {
    const pm = deferred<string | null>();
    const gis = deferred<string[]>();
    const errors: Array<string | null> = [];
    const done = runMixedMapDrop({
      pmtilesTask: pm.promise,
      otherTask: gis.promise,
      isCurrent: () => true,
      onSettledError: (err) => errors.push(err),
    });
    gis.resolve(["raster failed"]);
    await Promise.resolve();
    pm.resolve(null);
    const combined = await done;
    assert.equal(combined, "raster failed");
    assert.deepEqual(errors, ["raster failed"]);
  }

  // Case B: pmtiles fails first, then raster succeeds -> pmtiles error MUST NOT be erased.
  {
    const pm = deferred<string | null>();
    const gis = deferred<string[]>();
    const errors: Array<string | null> = [];
    const done = runMixedMapDrop({
      pmtilesTask: pm.promise,
      otherTask: gis.promise,
      isCurrent: () => true,
      onSettledError: (err) => errors.push(err),
    });
    pm.resolve("pmtiles failed");
    await Promise.resolve();
    gis.resolve([]);
    const combined = await done;
    assert.equal(combined, "pmtiles failed");
    assert.deepEqual(errors, ["pmtiles failed"]);
  }

  // Case C: both fail -> both errors preserved in aggregated message.
  {
    const pm = deferred<string | null>();
    const gis = deferred<string[]>();
    const errors: Array<string | null> = [];
    const done = runMixedMapDrop({
      pmtilesTask: pm.promise,
      otherTask: gis.promise,
      isCurrent: () => true,
      onSettledError: (err) => errors.push(err),
    });
    pm.resolve("pmtiles failed");
    gis.resolve(["raster failed"]);
    const combined = await done;
    assert.equal(combined, "pmtiles failed | raster failed");
    assert.deepEqual(errors, ["pmtiles failed | raster failed"]);
  }

  // Case D: both succeed -> clears error to null.
  {
    const combined = await runMixedMapDrop({
      pmtilesTask: Promise.resolve(null),
      otherTask: Promise.resolve([]),
      isCurrent: () => true,
      onSettledError: () => {},
    });
    assert.equal(combined, null);
  }
});

test("DesktopAgentWorkbench ignores late Load-to-Map completion after session switch", async () => {
  Object.assign(window.HTMLElement.prototype, { scrollTo() {} });
  const { registerHooks } = await import("node:module");
  const { readFileSync } = await import("node:fs");
  const { fileURLToPath } = await import("node:url");
  const { transformSync } = await import("esbuild");
  const scopedSource = (url: string) =>
    `import.meta.env ??= { DEV: true };\n${readFileSync(fileURLToPath(url), "utf8")}`;
  const hooks = registerHooks({
    load(url, context, nextLoad) {
      if (url.endsWith("/DesktopAgentWorkbench.tsx")) {
        return {
          format: "module",
          shortCircuit: true,
          source: transformSync(scopedSource(url), { loader: "tsx", format: "esm" }).code,
        };
      }
      return nextLoad(url, context);
    },
  });
  let DesktopAgentWorkbench: typeof import("./DesktopAgentWorkbench").DesktopAgentWorkbench;
  try {
    ({ DesktopAgentWorkbench } = await import("./DesktopAgentWorkbench"));
  } finally {
    hooks.deregister();
  }

  let resolveDeferredPreview!: (val: DesktopLocalGisInspectResult) => void;
  const deferredPreview = new Promise<DesktopLocalGisInspectResult>((resolve) => {
    resolveDeferredPreview = resolve;
  });

  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      inspectLocalGisFile: async (req) => {
        if (!req.render_preview) {
          return { ...SAMPLE_RASTER_RESULT, preview_data_url: null };
        }
        return deferredPreview;
      },
    },
    agent: {
      ...base.agent!,
      sessionsList: async () => [
        { session_id: "session-1", title: "Session 1", created_at: "2026-12-19T00:00:00Z", updated_at: "2026-12-19T00:00:00Z" },
        { session_id: "session-2", title: "Session 2", created_at: "2026-12-19T00:00:00Z", updated_at: "2026-12-19T00:00:00Z" },
      ],
      eventsList: async () => [],
      runsList: async () => [],
    },
  });

  const panelOpenCalls: boolean[] = [];
  const view = render(
    <DesktopAgentWorkbench
      openSessionId="session-1"
      onPanelOpenChange={(open) => panelOpenCalls.push(open)}
    />,
  );

  // Drop raster onto composer to create a GIS reference card in session-1.
  await waitFor(() =>
    assert.ok(view.container.querySelector('[data-testid="agent-home-composer-shell"], [data-testid="eo-input-shell-inner"]')),
  );
  emitLocalDesktopHostEvent("workbench:file-drop", {
    kind: "drop",
    paths: ["D:/data/dem_hefei.tif"],
  });
  const loadBtn = await waitFor(() => {
    const el = view.container.querySelector(
      '[data-testid^="composer-attachment-load-map-"]',
    ) as HTMLButtonElement | null;
    assert.ok(el);
    return el;
  });

  // Trigger Load to Map while preview inspection is still pending.
  fireEvent.click(loadBtn);

  // Switch conversation context before inspectLocalGisFile resolves.
  view.rerender(
    <DesktopAgentWorkbench
      openSessionId="session-2"
      onPanelOpenChange={(open) => panelOpenCalls.push(open)}
    />,
  );

  // Now resolve the abandoned Load-to-Map request.
  resolveDeferredPreview(SAMPLE_RASTER_RESULT);
  await new Promise((r) => setTimeout(r, 30));

  assert.equal(
    unifiedMapLayerStore.getWorkspaceSnapshot("manual").orderedLayerIds.length,
    0,
    "stale Load-to-Map must not push layer",
  );
  assert.ok(!panelOpenCalls.includes(true), "stale Load-to-Map must not open map split pane");
  assert.ok(
    view.container.querySelector('[data-testid="composer-attachment-error"]') === null,
    "stale Load-to-Map must not mutate error banner",
  );
});

test("newer PMTiles-only drop error cannot be cleared by an earlier drop finishing late", async () => {
  const { runMixedMapDrop } = await import("../../lib/localGisDrop");

  function deferred<T>() {
    let resolve!: (value: T) => void;
    const promise = new Promise<T>((r) => {
      resolve = r;
    });
    return { promise, resolve };
  }

  let batchGen = 0;
  let currentError: string | null = null;

  // Earlier drop (gen 1) starts and stays pending while succeeding later.
  const firstBatchGen = (batchGen += 1);
  const firstGis = deferred<string[]>();
  const firstDone = runMixedMapDrop({
    pmtilesTask: null,
    otherTask: firstGis.promise,
    isCurrent: () => batchGen === firstBatchGen,
    onSettledError: (err) => {
      currentError = err;
    },
  });

  // Newer PMTiles-only drop (gen 2) bumps batchGen and fails.
  const secondBatchGen = (batchGen += 1);
  const secondPmTiles = deferred<string | null>();
  const secondDone = runMixedMapDrop({
    pmtilesTask: secondPmTiles.promise,
    otherTask: Promise.resolve([]),
    isCurrent: () => batchGen === secondBatchGen,
    onSettledError: (err) => {
      currentError = err;
    },
  });

  secondPmTiles.resolve("pmtiles broken archive");
  await secondDone;
  assert.equal(currentError, "pmtiles broken archive");

  // Earlier drop finishes late with success (no errors) -> MUST NOT clear gen 2's error!
  firstGis.resolve([]);
  await firstDone;
  assert.equal(currentError, "pmtiles broken archive");
});

test("DesktopAgentWorkbench ignores late Agent chat GIS drop after session switch", async () => {
  Object.assign(window.HTMLElement.prototype, { scrollTo() {} });
  const { registerHooks } = await import("node:module");
  const { readFileSync } = await import("node:fs");
  const { fileURLToPath } = await import("node:url");
  const { transformSync } = await import("esbuild");
  const scopedSource = (url: string) =>
    `import.meta.env ??= { DEV: true };\n${readFileSync(fileURLToPath(url), "utf8")}`;
  const hooks = registerHooks({
    load(url, context, nextLoad) {
      if (url.endsWith("/DesktopAgentWorkbench.tsx")) {
        return {
          format: "module",
          shortCircuit: true,
          source: transformSync(scopedSource(url), { loader: "tsx", format: "esm" }).code,
        };
      }
      return nextLoad(url, context);
    },
  });
  let DesktopAgentWorkbench: typeof import("./DesktopAgentWorkbench").DesktopAgentWorkbench;
  try {
    ({ DesktopAgentWorkbench } = await import("./DesktopAgentWorkbench"));
  } finally {
    hooks.deregister();
  }

  let resolveDrop!: (val: DesktopLocalGisInspectResult) => void;
  const deferredDrop = new Promise<DesktopLocalGisInspectResult>((resolve) => {
    resolveDrop = resolve;
  });

  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      inspectLocalGisFile: async () => deferredDrop,
    },
    agent: {
      ...base.agent!,
      sessionsList: async () => [
        { session_id: "session-a", title: "Session A", created_at: "2026-12-19T00:00:00Z", updated_at: "2026-12-19T00:00:00Z" },
        { session_id: "session-b", title: "Session B", created_at: "2026-12-19T00:00:00Z", updated_at: "2026-12-19T00:00:00Z" },
      ],
      eventsList: async () => [],
      runsList: async () => [],
    },
  });

  const view = render(<DesktopAgentWorkbench openSessionId="session-a" />);
  await waitFor(() =>
    assert.ok(view.container.querySelector('[data-testid="eo-input-shell-inner"]')),
  );

  // Drop a GIS file in session-a while inspectLocalGisFile remains pending.
  emitLocalDesktopHostEvent("workbench:file-drop", {
    kind: "drop",
    paths: ["D:/data/dem_hefei.tif"],
  });

  // Switch to session-b before inspection resolves.
  view.rerender(<DesktopAgentWorkbench openSessionId="session-b" />);
  await waitFor(() =>
    assert.ok(view.container.querySelector('[data-testid="eo-input-shell-inner"]')),
  );

  resolveDrop({ ...SAMPLE_RASTER_RESULT, preview_data_url: null });
  await new Promise((r) => setTimeout(r, 30));

  assert.ok(
    view.container.querySelector('[data-attachment-kind="gis-ref"]') === null,
    "stale Agent drop must not attach GIS reference card into the new session",
  );
  assert.ok(
    view.container.querySelector('[data-testid="composer-attachment-error"]') === null,
    "stale Agent drop must not mutate error banner in the new session",
  );
});

test("deferred polygon vector layers require on-demand AOI resolution instead of bbox fallback", () => {
  const deferredResult: Extract<DesktopLocalGisInspectResult, { ok: true }> = {
    ...SAMPLE_VECTOR_RESULT,
    path: "D:/data/large_lakes.zip",
    file_name: "large_lakes.zip",
    aoi_geometry: null,
    aoi_geometry_deferred: true,
  };
  const pushedDeferred = pushLocalGisResultToMapLayer(deferredResult);
  assert.equal(pushedDeferred.ok, true);
  if (pushedDeferred.ok) {
    assert.equal(pushedDeferred.layer.payload.renderKind, "geojson_vector");
    if (pushedDeferred.layer.payload.renderKind === "geojson_vector") {
      assert.equal(pushedDeferred.layer.payload.aoiGeometryDeferred, true);
    }
    assert.equal(requiresDeferredVectorAoiResolution(pushedDeferred.layer), true);
  }

  // Even without explicit flag, polygonal local_vector layers with null aoiGeometry must not silently fall back to bbox.
  const implicitNullPoly = pushLocalGisResultToMapLayer({
    ...SAMPLE_VECTOR_RESULT,
    path: "D:/data/failed_normalize_poly.shp",
    file_name: "failed_normalize_poly.shp",
    aoi_geometry: null,
  });
  assert.equal(implicitNullPoly.ok, true);
  if (implicitNullPoly.ok) {
    assert.equal(requiresDeferredVectorAoiResolution(implicitNullPoly.layer), true);
  }

  // Resolved polygon vector layer proceeds directly.
  const pushedResolved = pushLocalGisResultToMapLayer(SAMPLE_VECTOR_RESULT);
  assert.equal(pushedResolved.ok, true);
  if (pushedResolved.ok) {
    assert.equal(pushedResolved.layer.payload.renderKind, "geojson_vector");
    if (pushedResolved.layer.payload.renderKind === "geojson_vector") {
      assert.equal(pushedResolved.layer.payload.aoiGeometryDeferred, false);
    }
    assert.equal(requiresDeferredVectorAoiResolution(pushedResolved.layer), false);
  }

  // Point / LineString / raster layers keep bbox-based Set as AOI behavior.
  const pointLayer = pushLocalGisResultToMapLayer({
    ...SAMPLE_VECTOR_RESULT,
    path: "D:/data/points.geojson",
    file_name: "points.geojson",
    aoi_geometry: null,
    vector_geojson: {
      type: "FeatureCollection",
      features: [
        {
          type: "Feature",
          properties: {},
          geometry: { type: "Point", coordinates: [117.1, 31.8] },
        },
      ],
    },
  });
  assert.equal(pointLayer.ok, true);
  if (pointLayer.ok) {
    assert.equal(requiresDeferredVectorAoiResolution(pointLayer.layer), false);
  }
  assert.equal(
    requiresDeferredVectorAoiResolution({
      sourceKind: "local_raster",
      aoiGeometry: null,
      vectorGeoJson: null,
    }),
    false,
  );
});

test("pushLocalGisResultToMapLayer forwards Crameri colormap_id and stretch bounds into MapLayerRegistry colorbar legend", () => {
  const romaStops = resolveCrameriPaletteStops("roma");
  assert.deepEqual(romaStops, [...CRAMERI_BASE_STOPS.roma]);
  assert.deepEqual(resolveCrameriPaletteStops("oslo_r"), [...CRAMERI_BASE_STOPS.oslo].reverse());
  assert.deepEqual(resolveCrameriPaletteStops("gdal_palette"), []);
  assert.deepEqual(resolveCrameriPaletteStops(null), []);

  const velRes: Extract<DesktopLocalGisInspectResult, { ok: true }> = {
    ...SAMPLE_RASTER_RESULT,
    path: "D:/data/los_velocity.tif",
    file_name: "los_velocity.tif",
    colormap_id: "roma",
    stretch_vmin: -42.5,
    stretch_vmax: 42.5,
    zero_anchored: true,
  };
  const pushedVel = pushLocalGisResultToMapLayer(velRes, "manual");
  assert.equal(pushedVel.ok, true);
  if (pushedVel.ok) {
    assert.equal(pushedVel.layer.origin, "local_file");
    assert.equal(pushedVel.layer.style.colormapId, "roma");
    assert.equal(pushedVel.layer.style.stretchVmin, -42.5);
    assert.equal(pushedVel.layer.style.stretchVmax, 42.5);
    assert.equal(pushedVel.layer.style.legend?.zeroAnchored, true);
    assert.deepEqual(pushedVel.layer.style.legend?.palette, [...CRAMERI_BASE_STOPS.roma]);
  }
  const velRec =
    unifiedMapLayerStore.getWorkspaceSnapshot("manual").layersById[
      "local-gis:D:/data/los_velocity.tif"
    ];
  assert.ok(velRec && velRec.origin === "local_file");
  assert.equal(velRec.style.colormapId, "roma");
  assert.equal(velRec.style.stretchVmin, -42.5);
  assert.equal(velRec.style.stretchVmax, 42.5);
  assert.equal(velRec.style.legend?.zeroAnchored, true);
  assert.equal(velRec.style.legend?.min, -42.5);
  assert.equal(velRec.style.legend?.max, 42.5);
  assert.deepEqual(velRec.style.legend?.palette, [...CRAMERI_BASE_STOPS.roma]);

  // Asymmetric coastal topo-bathy DEM (oleron) preserves zeroAnchored=true and exact asymmetric bounds
  const coastalDemRes: Extract<DesktopLocalGisInspectResult, { ok: true }> = {
    ...SAMPLE_RASTER_RESULT,
    path: "D:/data/coastal_oleron_dem.tif",
    file_name: "coastal_oleron_dem.tif",
    colormap_id: "oleron",
    stretch_vmin: -250,
    stretch_vmax: 1400,
    zero_anchored: true,
  };
  const pushedCoastal = pushLocalGisResultToMapLayer(coastalDemRes, "manual");
  assert.equal(pushedCoastal.ok, true);
  const coastalRec =
    unifiedMapLayerStore.getWorkspaceSnapshot("manual").layersById[
      "local-gis:D:/data/coastal_oleron_dem.tif"
    ];
  assert.ok(coastalRec && coastalRec.origin === "local_file");
  assert.equal(coastalRec.style.colormapId, "oleron");
  assert.equal(coastalRec.style.legend?.zeroAnchored, true);
  assert.equal(coastalRec.style.legend?.min, -250);
  assert.equal(coastalRec.style.legend?.max, 1400);

  // Categorical GDAL palette rasters keep empty continuous legend so RasterColorbarLegendCard is not misleading.
  const palRes: Extract<DesktopLocalGisInspectResult, { ok: true }> = {
    ...SAMPLE_RASTER_RESULT,
    path: "D:/data/worldcover.tif",
    file_name: "worldcover.tif",
    colormap_id: "gdal_palette",
    stretch_vmin: null,
    stretch_vmax: null,
  };
  const pushedPal = pushLocalGisResultToMapLayer(palRes, "manual");
  assert.equal(pushedPal.ok, true);
  if (pushedPal.ok) {
    assert.equal(pushedPal.layer.style.colormapId, "gdal_palette");
    assert.equal(pushedPal.layer.style.legend?.palette, undefined);
  }
  const palRec =
    unifiedMapLayerStore.getWorkspaceSnapshot("manual").layersById[
      "local-gis:D:/data/worldcover.tif"
    ];
  assert.ok(palRec && palRec.origin === "local_file");
  assert.equal(palRec.style.legend, undefined);
});
