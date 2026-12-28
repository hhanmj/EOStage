import assert from "node:assert/strict";
import test from "node:test";
import type { InsarMapOverlayLayer } from "./insarMapOverlay.ts";
import {
  canExportInsarQgisBundle,
  cleanupInsarRegistryLayers,
  disableInsarMdowHillshade,
  enableInsarMdowHillshade,
  exportInsarQgisBundle,
  formatInsarMdowHillshadeTitle,
  getInsarMdowHillshadeLayerId,
  resolveInsarDeformationTifPath,
  resolveInsarDemPath,
  resolveInsarExportsDir,
  resolveInsarSymmetricVmax,
  syncInsarRegistryLayerState,
} from "./insarMdowQgisActions.ts";
import {
  getMapLayerRegistrySnapshot,
  resetMapLayerRegistryForTest,
  selectWorkspaceBucket,
} from "./mapLayers/mapLayerRegistry.ts";
import type { QgisInteropInvoker } from "./qgisInteropClient.ts";

function makeLayer(overrides: Partial<InsarMapOverlayLayer> = {}): InsarMapOverlayLayer {
  return {
    id: "insar-vel:stack-01:abc12345",
    stackId: "stack-01",
    title: "Track 40 Velocity",
    workspaceDir: "/tmp/insar_ws",
    condaEnvPath: null,
    demPath: "/tmp/insar_ws/dem/cop30.tif",
    pngDataUrl: "data:image/png;base64,iVBORw0KGgo=",
    boundsWgs84: { west: 116.5, south: 31.2, east: 117.1, north: 31.8 },
    nativeCrsEpsg: 32650,
    overlayCrs: "EPSG:3857",
    alignmentMode: "gdal_warp_epsg3857",
    alignmentError: null,
    visible: true,
    opacity: 0.85,
    unit: "mm/yr",
    colormap: "rdbu_r",
    p98AbsMmYr: 24.5,
    minMmYr: -32,
    maxMmYr: 18,
    meanMmYr: -1.2,
    validPixelCount: 12000,
    referenceLat: 31.5,
    referenceLon: 116.8,
    referenceDate: "20240101",
    dates: ["20240101", "20240113"],
    provenance: {
      stackName: "Track 40 Velocity",
      sourceKind: "hyp3",
      engine: "MintPy",
      engineVersion: "1.6",
      gdalVersion: "3.8",
      algorithm: "SBAS",
      deramp: null,
      troposphere: null,
      topographicResidual: null,
      activeVelocityFile: "velocity.h5",
      timeseriesBaseSha8: "abc12345",
      createdAt: "2026-12-27T00:00:00Z",
    },
    ...overrides,
  };
}

test("enableInsarMdowHillshade registers hillshade_mdow + raster_image with multiply, syncs hillshade visibility, respects isCurrent guard, and cleans up", async () => {
  resetMapLayerRegistryForTest();
  const layer = makeLayer();
  const calls: Array<{ command: string; args: Record<string, unknown> }> = [];
  const invoker: QgisInteropInvoker = async <T,>(command: string, args: Record<string, unknown>) => {
    calls.push({ command, args });
    return {
      png_path: "/tmp/insar_ws/exports/mdow.png",
      png_data_url: "data:image/png;base64,hillshade==",
      geotiff_path: "/tmp/insar_ws/exports/mdow_hillshade.tif",
      wgs84_bbox: [116.5, 31.2, 117.1, 31.8],
      width: 512,
      height: 512,
      azimuths_deg: [225, 270, 315, 360],
      altitude_deg: 30,
      z_factor: 1.5,
    } as T;
  };

  // Stale request guard prevents ghost layer registration
  await enableInsarMdowHillshade({ workspaceId: "manual", layer, invoker, isCurrent: () => false });
  assert.equal(Object.keys(selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "manual").layersById).length, 0);

  const res = await enableInsarMdowHillshade({ workspaceId: "manual", layer, locale: "zh-CN", invoker, isCurrent: () => true });
  assert.equal(calls[1].command, "generate_mdow_hillshade");
  assert.equal(res.geotiff_path, "/tmp/insar_ws/exports/mdow_hillshade.tif");

  const ws = selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "manual");
  const hillshadeId = getInsarMdowHillshadeLayerId(layer.id);
  assert.equal(ws.layersById[hillshadeId]?.renderKind, "hillshade_mdow");
  assert.equal(ws.layersById[hillshadeId]?.title, "多向山影 · Track 40 Velocity");
  assert.equal(formatInsarMdowHillshadeTitle("Track 40 Velocity", "en"), "MDOW Hillshade · Track 40 Velocity");
  assert.equal(formatInsarMdowHillshadeTitle("Track 40 Velocity", "ja"), "多方向陰影 · Track 40 Velocity");
  assert.equal(ws.layersById[hillshadeId]?.anchorSlot, "raster_bottom");
  assert.equal(ws.layersById[layer.id]?.style.blendMode, "multiply");

  // Visibility sync must also hide/show paired MDOW hillshade layer
  syncInsarRegistryLayerState({ workspaceId: "manual", layer: { ...layer, visible: false, opacity: 0.5 } });
  const synced = selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "manual");
  assert.equal(synced.layersById[layer.id]?.visible, false);
  assert.equal(synced.layersById[hillshadeId]?.visible, false);

  disableInsarMdowHillshade({ workspaceId: "manual", layerId: layer.id });
  const afterDisable = selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "manual");
  assert.equal(afterDisable.layersById[hillshadeId], undefined);
  assert.equal(afterDisable.layersById[layer.id]?.style.blendMode, "normal");

  cleanupInsarRegistryLayers({ workspaceId: "manual", layerId: layer.id });
  assert.equal(selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "manual").layersById[layer.id], undefined);
});

test("exportInsarQgisBundle materializes MintPy GeoTIFF on demand and uses numeric blend_mode", async () => {
  const layer = makeLayer({ vabsOverrideMmYr: 35.0 });
  const mintpyCalls: Array<Record<string, unknown>> = [];
  const qgisCalls: Array<{ command: string; args: Record<string, unknown> }> = [];
  const invoker: QgisInteropInvoker = async <T,>(command: string, args: Record<string, unknown>) => {
    qgisCalls.push({ command, args });
    return {
      package_dir: "/tmp/insar_ws/exports/stack-01",
      qgz_path: "/tmp/insar_ws/exports/stack-01/stack-01.qgz",
      deformation_layer_rel: "rasters/velocity.tif",
      deformation_qml_rel: "styles/velocity.qml",
      deformation_v_max: 35.0,
      blend_mode: 6,
      included_layers: ["velocity", "mdow_hillshade"],
    } as T;
  };

  const res = await exportInsarQgisBundle({
    layer,
    mdowHillshadeTif: "/tmp/insar_ws/exports/mdow_hillshade.tif",
    invoker,
    mintpyExporter: async (req) => {
      mintpyCalls.push(req as unknown as Record<string, unknown>);
      return { output_path: "/tmp/insar_ws/exports/stack-01_velocity.tif" };
    },
  });

  assert.equal(mintpyCalls.length, 1);
  assert.equal(mintpyCalls[0].format, "geotiff");
  assert.equal(qgisCalls[0].command, "export_insar_qgis_project");
  const req = qgisCalls[0].args.request as Record<string, unknown>;
  assert.equal(req.deformation_tif, "/tmp/insar_ws/exports/stack-01_velocity.tif");
  assert.equal(req.deformation_v_max, 35.0);
  assert.equal(res.blend_mode, 6);
});

test("path resolvers guard against non-deformation auxiliary layers and relative workspaceDir", () => {
  assert.equal(resolveInsarDemPath(makeLayer({ demPath: null })), null);
  assert.equal(resolveInsarSymmetricVmax(makeLayer()), 24.5);
  assert.equal(resolveInsarExportsDir(makeLayer({ workspaceDir: "relative_dir" })), null);
  assert.equal(canExportInsarQgisBundle(makeLayer({ workspaceDir: "relative_dir" })), false);

  const wrappedPhase = makeLayer({
    unit: "rad",
    layerKind: "wrapped_phase",
    deformationTifPath: "/tmp/burst/03_Ifg_Stacks/p1/wrapped_phase_wgs84.tif",
  });
  assert.equal(resolveInsarDeformationTifPath(wrappedPhase), null);
  assert.equal(canExportInsarQgisBundle(wrappedPhase), false);

  const localLos = makeLayer({
    unit: "mm",
    layerKind: "los_displacement",
    deformationTifPath: "/tmp/burst/03_Ifg_Stacks/p1/los_displacement_wgs84.tif",
    coherenceTifPath: "/tmp/burst/03_Ifg_Stacks/p1/coherence_wgs84.tif",
    provenance: { ...makeLayer().provenance, sourceKind: "rust_local" },
  });
  assert.equal(canExportInsarQgisBundle(localLos), true);
  assert.equal(resolveInsarDeformationTifPath(localLos), "/tmp/burst/03_Ifg_Stacks/p1/los_displacement_wgs84.tif");
});

test("Windows verbatim drive-letter paths normalize cleanly while UNC and device paths remain blocked", async () => {
  const winLos = makeLayer({
    unit: "mm",
    layerKind: "los_displacement",
    workspaceDir: "\\\\?\\C:\\Users\\demo\\proj",
    demPath: "\\\\?\\C:\\Users\\demo\\proj\\dem\\cop30.tif",
    deformationTifPath: "\\\\?\\C:\\Users\\demo\\proj\\03_Ifg_Stacks\\pair\\los_displacement_wgs84.tif",
    coherenceTifPath: "\\\\?\\C:\\Users\\demo\\proj\\03_Ifg_Stacks\\pair\\coherence_wgs84.tif",
    provenance: { ...makeLayer().provenance, sourceKind: "rust_local" },
  });

  assert.equal(canExportInsarQgisBundle(winLos), true);
  assert.equal(resolveInsarDemPath(winLos), "C:\\Users\\demo\\proj\\dem\\cop30.tif");
  assert.equal(resolveInsarExportsDir(winLos), "C:\\Users\\demo\\proj\\exports");
  assert.equal(
    resolveInsarDeformationTifPath(winLos),
    "C:\\Users\\demo\\proj\\03_Ifg_Stacks\\pair\\los_displacement_wgs84.tif",
  );

  const qgisCalls: Array<{ command: string; args: Record<string, unknown> }> = [];
  const invoker: QgisInteropInvoker = async <T,>(command: string, args: Record<string, unknown>) => {
    qgisCalls.push({ command, args });
    return {
      package_dir: "C:\\Users\\demo\\proj\\exports\\stack-01_qgis",
      qgz_path: "C:\\Users\\demo\\proj\\exports\\stack-01_qgis\\stack-01.qgz",
      deformation_layer_rel: "./layers/los_displacement_mm.tif",
      deformation_qml_rel: "./layers/los_displacement_mm.qml",
      deformation_v_max: 24.5,
      blend_mode: 6,
      included_layers: ["./layers/los_displacement_mm.tif"],
    } as T;
  };

  await exportInsarQgisBundle({
    layer: winLos,
    mdowHillshadeTif: "\\\\?\\C:\\Users\\demo\\proj\\exports\\mdow_hillshade.tif",
    invoker,
  });

  assert.equal(qgisCalls.length, 1);
  const req = qgisCalls[0].args.request as Record<string, unknown>;
  assert.equal(req.output_dir, "C:\\Users\\demo\\proj\\exports");
  assert.equal(req.deformation_tif, "C:\\Users\\demo\\proj\\03_Ifg_Stacks\\pair\\los_displacement_wgs84.tif");
  assert.equal(req.coherence_tif, "C:\\Users\\demo\\proj\\03_Ifg_Stacks\\pair\\coherence_wgs84.tif");
  assert.equal(req.mdow_hillshade_tif, "C:\\Users\\demo\\proj\\exports\\mdow_hillshade.tif");

  // UNC & device paths must remain blocked
  for (const blockedWs of [
    "\\\\?\\UNC\\server\\share",
    "\\\\server\\share",
    "\\\\.\\PhysicalDrive0",
  ]) {
    const blocked = makeLayer({
      unit: "mm",
      layerKind: "los_displacement",
      workspaceDir: blockedWs,
      deformationTifPath: `${blockedWs}\\los_displacement_wgs84.tif`,
      provenance: { ...makeLayer().provenance, sourceKind: "rust_local" },
    });
    assert.equal(canExportInsarQgisBundle(blocked), false, `Expected ${blockedWs} to be blocked`);
  }
});

test("enableInsarMdowHillshade commits latest liveLayer state after await and aborts if layer removed or replaced", async () => {
  resetMapLayerRegistryForTest();
  const initialLayer = makeLayer({
    visible: true,
    opacity: 0.85,
    pngDataUrl: "data:image/png;base64,OLD==",
    boundsWgs84: { west: 116.5, south: 31.2, east: 117.1, north: 31.8 },
  });

  const mdowPayload = {
    png_path: "/tmp/insar_ws/exports/mdow.png",
    png_data_url: "data:image/png;base64,hillshade==",
    geotiff_path: "/tmp/insar_ws/exports/mdow_hillshade.tif",
    wgs84_bbox: [116.5, 31.2, 117.1, 31.8] as [number, number, number, number],
    width: 512,
    height: 512,
    azimuths_deg: [225, 270, 315, 360],
    altitude_deg: 30,
    z_factor: 1.5,
  };

  // Case 1: layer mutates visible, opacity, pngDataUrl, and bounds during await
  let resolveMdow!: () => void;
  let liveLayer: InsarMapOverlayLayer | null = initialLayer;
  const invoker: QgisInteropInvoker = async <T,>() => {
    await new Promise<void>((resolve) => {
      resolveMdow = resolve;
    });
    return mdowPayload as T;
  };

  const pending = enableInsarMdowHillshade({
    workspaceId: "manual",
    layer: initialLayer,
    invoker,
    getCurrentLayer: () => liveLayer,
  });

  liveLayer = {
    ...initialLayer,
    visible: false,
    opacity: 0.35,
    pngDataUrl: "data:image/png;base64,NEW==",
    boundsWgs84: { west: 116.6, south: 31.3, east: 117.2, north: 31.9 },
  };
  resolveMdow();
  await pending;

  const ws = selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "manual");
  const hillshadeId = getInsarMdowHillshadeLayerId(initialLayer.id);
  assert.equal(ws.layersById[hillshadeId]?.visible, false);
  const raster = ws.layersById[initialLayer.id];
  assert.ok(raster);
  assert.equal(raster.visible, false);
  assert.equal(raster.opacity, 0.35);
  assert.equal(raster.style.blendMode, "multiply");
  assert.deepEqual(raster.bbox, [116.6, 31.3, 117.2, 31.9]);
  assert.equal(raster.renderSpec.renderKind, "raster_image");
  if (raster.renderSpec.renderKind === "raster_image") {
    assert.equal(raster.renderSpec.imageUrl, "data:image/png;base64,NEW==");
    assert.deepEqual(raster.renderSpec.bounds, [116.6, 31.3, 117.2, 31.9]);
  }

  // Case 2: layer removed (null) during await -> abort registration
  resetMapLayerRegistryForTest();
  liveLayer = initialLayer;
  const pendingRemoved = enableInsarMdowHillshade({
    workspaceId: "manual",
    layer: initialLayer,
    invoker,
    getCurrentLayer: () => liveLayer,
  });
  liveLayer = null;
  resolveMdow();
  await pendingRemoved;
  assert.equal(
    Object.keys(selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "manual").layersById).length,
    0,
  );

  // Case 3: layer replaced with different id during await -> abort registration
  resetMapLayerRegistryForTest();
  liveLayer = initialLayer;
  const pendingReplaced = enableInsarMdowHillshade({
    workspaceId: "manual",
    layer: initialLayer,
    invoker,
    getCurrentLayer: () => liveLayer,
  });
  liveLayer = makeLayer({ id: "insar-vel:stack-02:different" });
  resolveMdow();
  await pendingReplaced;
  assert.equal(
    Object.keys(selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "manual").layersById).length,
    0,
  );
});
