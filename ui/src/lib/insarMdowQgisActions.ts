import type { InsarMapOverlayLayer } from "./insarMapOverlay.ts";
import {
  getMapLayerRegistrySnapshot,
  registerLayer,
  removeLayer,
  selectWorkspaceBucket,
  setBlendMode,
  updateLayer,
} from "./mapLayers/mapLayerRegistry.ts";
import type { BboxTuple, MapWorkspaceId } from "./mapLayers/types.ts";
import {
  exportInsarQgisProject,
  generateMdowHillshade,
  type MdowHillshadeResponse,
  type QgisExportResponse,
  type QgisInteropInvoker,
} from "./qgisInteropClient.ts";

const HILLSHADE_LAYER_PREFIX = "mdow-hillshade:";

export function getInsarMdowHillshadeLayerId(insarLayerId: string): string {
  return `${HILLSHADE_LAYER_PREFIX}${insarLayerId}`;
}

function joinPath(baseDir: string, leaf: string): string {
  const sep = baseDir.includes("\\") && !baseDir.includes("/") ? "\\" : "/";
  return `${baseDir.replace(/[\\/]+$/, "")}${sep}${leaf}`;
}

function isAbsolutePath(path: string): boolean {
  return path.startsWith("/") || /^[A-Za-z]:[\\/]/.test(path);
}

function isSinglePairLocalLayer(layer: InsarMapOverlayLayer): boolean {
  return (
    layer.provenance.sourceKind === "rust_local" ||
    layer.provenance.sourceKind === "local_burst_dinsar" ||
    layer.unit === "mm"
  );
}

export function resolveInsarDemPath(layer: InsarMapOverlayLayer): string | null {
  return layer.demPath?.trim() || null;
}

export function resolveInsarDeformationTifPath(layer: InsarMapOverlayLayer): string | null {
  if (layer.deformationTifPath?.trim()) return layer.deformationTifPath.trim();
  const workspaceDir = layer.workspaceDir?.trim();
  if (!workspaceDir) return null;
  const activeFile = layer.provenance.activeVelocityFile?.trim();
  if (activeFile) {
    if (isAbsolutePath(activeFile)) return activeFile;
    if (/\.tiff?$/i.test(activeFile)) return joinPath(workspaceDir, activeFile);
  }
  return joinPath(workspaceDir, isSinglePairLocalLayer(layer) ? "los_displacement_wgs84.tif" : "velocity.tif");
}

export function resolveInsarCoherenceTifPath(layer: InsarMapOverlayLayer): string | null {
  return layer.coherenceTifPath?.trim() || null;
}

export function resolveInsarExportsDir(layer: InsarMapOverlayLayer): string {
  const workspaceDir = layer.workspaceDir?.trim();
  return workspaceDir ? joinPath(workspaceDir, "exports") : "exports";
}

export function resolveInsarSymmetricVmax(layer: InsarMapOverlayLayer): number {
  if (layer.vabsOverrideMmYr != null && Number.isFinite(layer.vabsOverrideMmYr) && layer.vabsOverrideMmYr > 0) {
    return layer.vabsOverrideMmYr;
  }
  return Number.isFinite(layer.p98AbsMmYr) && layer.p98AbsMmYr > 0 ? layer.p98AbsMmYr : 20;
}

export function resolveInsarDeformationKind(
  layer: InsarMapOverlayLayer,
): "velocity_mm_yr" | "los_displacement_mm" {
  return isSinglePairLocalLayer(layer) ? "los_displacement_mm" : "velocity_mm_yr";
}

function sanitizeProjectSlug(raw: string): string {
  return raw.trim().toLowerCase().replace(/[^a-z0-9_-]+/g, "_").replace(/^_+|_+$/g, "") || "insar_export";
}

function toBboxTuple(layer: InsarMapOverlayLayer): BboxTuple {
  return [layer.boundsWgs84.west, layer.boundsWgs84.south, layer.boundsWgs84.east, layer.boundsWgs84.north];
}

export async function enableInsarMdowHillshade(params: {
  workspaceId: MapWorkspaceId;
  layer: InsarMapOverlayLayer;
  invoker?: QgisInteropInvoker;
}): Promise<MdowHillshadeResponse> {
  const { workspaceId, layer, invoker } = params;
  const demPath = resolveInsarDemPath(layer);
  if (!demPath) throw new Error("No DEM path is associated with this InSAR layer.");

  const targetBbox = toBboxTuple(layer);
  const response = await generateMdowHillshade(
    { dem_path: demPath, output_dir: resolveInsarExportsDir(layer), target_wgs84_bbox: targetBbox, write_geotiff: true },
    invoker,
  );

  const insarProjectId = layer.stackId ?? layer.id;
  registerLayer(workspaceId, {
    id: getInsarMdowHillshadeLayerId(layer.id),
    title: `${layer.title} · MDOW Hillshade`,
    sourceKind: "insar_deck",
    renderKind: "hillshade_mdow",
    anchorSlot: "raster_bottom",
    bbox: response.wgs84_bbox,
    visible: true,
    opacity: 1,
    pinned: false,
    removable: true,
    reorderable: true,
    swipeEligible: false,
    renderSpec: {
      renderKind: "hillshade_mdow",
      imageUrl: response.png_data_url,
      bounds: response.wgs84_bbox,
      azimuths: [...response.azimuths_deg],
      altitudeDeg: response.altitude_deg,
      zFactor: response.z_factor,
    },
    insarProjectId,
    productKind: "hillshade_mdow",
    mintpyWorkspaceDir: layer.workspaceDir,
    provenance: { operation: "generate_mdow_hillshade", localPath: response.geotiff_path ?? response.png_path, insarProjectId },
  });

  registerLayer(workspaceId, {
    id: layer.id,
    title: layer.title,
    sourceKind: "insar_deck",
    renderKind: "raster_image",
    anchorSlot: "raster_top",
    bbox: targetBbox,
    visible: layer.visible,
    opacity: layer.opacity,
    pinned: false,
    removable: true,
    reorderable: true,
    swipeEligible: true,
    renderSpec: { renderKind: "raster_image", imageUrl: layer.pngDataUrl, bounds: targetBbox },
    insarProjectId,
    productKind: layer.layerKind ?? "velocity",
    colormapSymmetricMaxMmYr: resolveInsarSymmetricVmax(layer),
    referenceLatLon: layer.referenceLat != null && layer.referenceLon != null ? [layer.referenceLat, layer.referenceLon] : undefined,
    mintpyWorkspaceDir: layer.workspaceDir,
    provenance: { operation: `${layer.provenance.engine} · ${layer.provenance.algorithm}`, insarProjectId },
  });

  setBlendMode(workspaceId, layer.id, "multiply");
  return response;
}

export function disableInsarMdowHillshade(params: { workspaceId: MapWorkspaceId; layerId: string }): void {
  setBlendMode(params.workspaceId, params.layerId, "normal");
  removeLayer(params.workspaceId, getInsarMdowHillshadeLayerId(params.layerId));
}

export function syncInsarRegistryLayerState(params: { workspaceId: MapWorkspaceId; layer: InsarMapOverlayLayer }): void {
  const existing = selectWorkspaceBucket(getMapLayerRegistrySnapshot(), params.workspaceId).layersById[params.layer.id];
  if (!existing || existing.renderKind !== "raster_image") return;
  updateLayer(params.workspaceId, params.layer.id, {
    visible: params.layer.visible,
    opacity: params.layer.opacity,
    renderSpec: { renderKind: "raster_image", imageUrl: params.layer.pngDataUrl, bounds: toBboxTuple(params.layer) },
  });
}

export function cleanupInsarRegistryLayers(params: { workspaceId: MapWorkspaceId; layerId: string }): void {
  removeLayer(params.workspaceId, getInsarMdowHillshadeLayerId(params.layerId));
  removeLayer(params.workspaceId, params.layerId);
}

export async function exportInsarQgisBundle(params: {
  layer: InsarMapOverlayLayer;
  mdowHillshadeTif?: string | null;
  outputDir?: string;
  invoker?: QgisInteropInvoker;
}): Promise<QgisExportResponse> {
  const { layer, mdowHillshadeTif, outputDir, invoker } = params;
  const deformationTif = resolveInsarDeformationTifPath(layer);
  if (!deformationTif) throw new Error("No deformation GeoTIFF path is available for QGIS export.");

  return exportInsarQgisProject(
    {
      project_slug: sanitizeProjectSlug(layer.stackId || layer.title || layer.id),
      project_title: layer.title,
      output_dir: outputDir?.trim() || resolveInsarExportsDir(layer),
      deformation_tif: deformationTif,
      deformation_kind: resolveInsarDeformationKind(layer),
      deformation_v_max: resolveInsarSymmetricVmax(layer),
      coherence_tif: resolveInsarCoherenceTifPath(layer) ?? undefined,
      mdow_hillshade_tif: mdowHillshadeTif?.trim() || undefined,
      reference_lat_lon: layer.referenceLat != null && layer.referenceLon != null ? [layer.referenceLat, layer.referenceLon] : undefined,
      overwrite: true,
    },
    invoker,
  );
}
