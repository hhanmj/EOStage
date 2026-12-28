import assert from "node:assert/strict";
import test from "node:test";
import type { InsarMapOverlayLayer } from "./insarMapOverlay.ts";
import {
  cleanupInsarRegistryLayers,
  disableInsarMdowHillshade,
  enableInsarMdowHillshade,
  exportInsarQgisBundle,
  getInsarMdowHillshadeLayerId,
  resolveInsarDeformationTifPath,
  resolveInsarDemPath,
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
      activeVelocityFile: "velocity.tif",
      timeseriesBaseSha8: "abc12345",
      createdAt: "2026-12-27T00:00:00Z",
    },
    ...overrides,
  };
}

test("enableInsarMdowHillshade registers hillshade_mdow + raster_image with multiply blendMode and disable restores normal", async () => {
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

  const res = await enableInsarMdowHillshade({ workspaceId: "manual", layer, invoker });
  assert.equal(calls[0].command, "generate_mdow_hillshade");
  const req = calls[0].args.request as Record<string, unknown>;
  assert.equal(req.dem_path, "/tmp/insar_ws/dem/cop30.tif");
  assert.equal(req.output_dir, "/tmp/insar_ws/exports");
  assert.equal(req.write_geotiff, true);
  assert.deepEqual(req.target_wgs84_bbox, [116.5, 31.2, 117.1, 31.8]);
  assert.equal(res.geotiff_path, "/tmp/insar_ws/exports/mdow_hillshade.tif");

  const ws = selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "manual");
  const hillshadeId = getInsarMdowHillshadeLayerId(layer.id);
  assert.equal(ws.layersById[hillshadeId]?.renderKind, "hillshade_mdow");
  assert.equal(ws.layersById[hillshadeId]?.anchorSlot, "raster_bottom");
  assert.equal(ws.layersById[layer.id]?.renderKind, "raster_image");
  assert.equal(ws.layersById[layer.id]?.anchorSlot, "raster_top");
  assert.equal(ws.layersById[layer.id]?.style.blendMode, "multiply");

  syncInsarRegistryLayerState({ workspaceId: "manual", layer: { ...layer, visible: false, opacity: 0.5 } });
  const synced = selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "manual").layersById[layer.id];
  assert.equal(synced.visible, false);
  assert.equal(synced.opacity, 0.5);

  disableInsarMdowHillshade({ workspaceId: "manual", layerId: layer.id });
  const afterDisable = selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "manual");
  assert.equal(afterDisable.layersById[hillshadeId], undefined);
  assert.equal(afterDisable.layersById[layer.id]?.style.blendMode, "normal");

  cleanupInsarRegistryLayers({ workspaceId: "manual", layerId: layer.id });
  assert.equal(selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "manual").layersById[layer.id], undefined);
});

test("exportInsarQgisBundle passes symmetric vmax, deformation kind, and optional hillshade path", async () => {
  const layer = makeLayer({ vabsOverrideMmYr: 35.0 });
  const calls: Array<{ command: string; args: Record<string, unknown> }> = [];
  const invoker: QgisInteropInvoker = async <T,>(command: string, args: Record<string, unknown>) => {
    calls.push({ command, args });
    return {
      package_dir: "/tmp/insar_ws/exports/stack-01",
      qgz_path: "/tmp/insar_ws/exports/stack-01/stack-01.qgz",
      deformation_layer_rel: "rasters/velocity.tif",
      deformation_qml_rel: "styles/velocity.qml",
      deformation_v_max: 35.0,
      blend_mode: "multiply",
      included_layers: ["velocity", "mdow_hillshade"],
    } as T;
  };

  const res = await exportInsarQgisBundle({ layer, mdowHillshadeTif: "/tmp/insar_ws/exports/mdow_hillshade.tif", invoker });
  assert.equal(calls[0].command, "export_insar_qgis_project");
  const req = calls[0].args.request as Record<string, unknown>;
  assert.equal(req.deformation_tif, "/tmp/insar_ws/velocity.tif");
  assert.equal(req.deformation_kind, "velocity_mm_yr");
  assert.equal(req.deformation_v_max, 35.0);
  assert.equal(req.mdow_hillshade_tif, "/tmp/insar_ws/exports/mdow_hillshade.tif");
  assert.deepEqual(req.reference_lat_lon, [31.5, 116.8]);
  assert.equal(res.included_layers.length, 2);
});

test("path and symmetric vmax resolvers handle missing DEM and local burst layers cleanly", () => {
  const noDem = makeLayer({ demPath: null });
  assert.equal(resolveInsarDemPath(noDem), null);
  assert.equal(resolveInsarSymmetricVmax(noDem), 24.5);
  const localBurst = makeLayer({
    unit: "mm",
    workspaceDir: "/tmp/burst_ws",
    provenance: { ...makeLayer().provenance, sourceKind: "rust_local", activeVelocityFile: "los_displacement_wgs84.tif" },
  });
  assert.equal(resolveInsarDeformationTifPath(localBurst), "/tmp/burst_ws/los_displacement_wgs84.tif");
});
