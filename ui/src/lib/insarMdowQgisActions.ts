import type { InsarMapOverlayLayer } from "./insarMapOverlay.ts";
import {
  getMapLayerRegistrySnapshot,
  registerLayer,
  removeLayer,
  selectWorkspaceBucket,
  setBlendMode,
  setVisibility,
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
import { insarMintpyExport, type InsarExportRequest } from "../shell/api/insarMintpy.ts";

const HILLSHADE_LAYER_PREFIX = "mdow-hillshade:";

export type MintpyGeotiffExporter = (
  request: InsarExportRequest,
) => Promise<Record<string, unknown>>;

export function getInsarMdowHillshadeLayerId(insarLayerId: string): string {
  return `${HILLSHADE_LAYER_PREFIX}${insarLayerId}`;
}

function joinPath(baseDir: string, leaf: string): string {
  const sep = baseDir.includes("\\") && !baseDir.includes("/") ? "\\" : "/";
  return `${baseDir.replace(/[\\/]+$/, "")}${sep}${leaf}`;
}

export function stripWindowsVerbatimDiskPrefix(path: string | null | undefined): string {
  return (path?.trim() ?? "").replace(/^\\\\\?\\(?=[A-Za-z]:[\\/])/, "");
}

export function isLikelyAbsolutePath(path: string | null | undefined): boolean {
  const cleaned = stripWindowsVerbatimDiskPrefix(path);
  return cleaned.startsWith("/") || /^[A-Za-z]:[\\/]/.test(cleaned);
}

function isSinglePairLocalLayer(layer: InsarMapOverlayLayer): boolean {
  return (
    layer.provenance.sourceKind === "rust_local" ||
    layer.provenance.sourceKind === "local_burst_dinsar" ||
    layer.unit === "mm"
  );
}

export function isNonDeformationAuxiliaryLayer(layer: InsarMapOverlayLayer): boolean {
  return layer.layerKind === "wrapped_phase" || layer.layerKind === "coherence";
}

export function resolveInsarDemPath(layer: InsarMapOverlayLayer): string | null {
  const cleaned = stripWindowsVerbatimDiskPrefix(layer.demPath);
  return cleaned || null;
}

export function resolveInsarDeformationTifPath(layer: InsarMapOverlayLayer): string | null {
  if (isNonDeformationAuxiliaryLayer(layer)) return null;
  const explicit = stripWindowsVerbatimDiskPrefix(layer.deformationTifPath);
  if (explicit) return explicit;
  const activeFile = stripWindowsVerbatimDiskPrefix(layer.provenance.activeVelocityFile);
  if (activeFile && /\.tiff?$/i.test(activeFile)) {
    if (isLikelyAbsolutePath(activeFile)) return activeFile;
  }
  return null;
}

export function resolveInsarCoherenceTifPath(layer: InsarMapOverlayLayer): string | null {
  const cleaned = stripWindowsVerbatimDiskPrefix(layer.coherenceTifPath);
  return cleaned || null;
}

export function resolveInsarExportsDir(layer: InsarMapOverlayLayer): string | null {
  const workspaceDir = stripWindowsVerbatimDiskPrefix(layer.workspaceDir);
  if (!isLikelyAbsolutePath(workspaceDir)) return null;
  return joinPath(workspaceDir, "exports");
}

export function canExportInsarQgisBundle(layer: InsarMapOverlayLayer): boolean {
  if (isNonDeformationAuxiliaryLayer(layer)) return false;
  if (!resolveInsarExportsDir(layer)) return false;
  if (resolveInsarDeformationTifPath(layer)) return true;
  // MintPy velocity layers can materialize velocity.tif via insarMintpyExport on demand.
  return !isSinglePairLocalLayer(layer);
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

export function formatInsarMdowHillshadeTitle(baseTitle: string, locale?: string): string {
  const cleaned = baseTitle.trim();
  const normalizedLocale = (locale ?? "").trim().toLowerCase();
  const prefix = normalizedLocale.startsWith("zh")
    ? "多向山影"
    : normalizedLocale.startsWith("ja")
      ? "多方向陰影"
      : "MDOW Hillshade";
  return cleaned ? `${prefix} · ${cleaned}` : prefix;
}

export async function enableInsarMdowHillshade(params: {
  workspaceId: MapWorkspaceId;
  layer: InsarMapOverlayLayer;
  locale?: string;
  invoker?: QgisInteropInvoker;
  isCurrent?: () => boolean;
  getCurrentLayer?: () => InsarMapOverlayLayer | null;
}): Promise<MdowHillshadeResponse> {
  const { workspaceId, layer, locale, invoker, isCurrent, getCurrentLayer } = params;
  const demPath = resolveInsarDemPath(layer);
  if (!demPath) throw new Error("No DEM path is associated with this InSAR layer.");
  const outputDir = resolveInsarExportsDir(layer);
  if (!outputDir) throw new Error("InSAR workspace directory must be an absolute path.");

  const targetBbox = toBboxTuple(layer);
  const response = await generateMdowHillshade(
    { dem_path: demPath, output_dir: outputDir, target_wgs84_bbox: targetBbox, write_geotiff: true },
    invoker,
  );
  if (isCurrent && !isCurrent()) return response;

  const liveLayer = getCurrentLayer ? getCurrentLayer() : layer;
  if (!liveLayer || liveLayer.id !== layer.id) return response;

  const liveBbox = toBboxTuple(liveLayer);
  const insarProjectId = liveLayer.stackId ?? liveLayer.id;
  registerLayer(workspaceId, {
    id: getInsarMdowHillshadeLayerId(liveLayer.id),
    title: formatInsarMdowHillshadeTitle(liveLayer.title, locale),
    sourceKind: "insar_deck",
    renderKind: "hillshade_mdow",
    anchorSlot: "raster_bottom",
    bbox: response.wgs84_bbox,
    visible: liveLayer.visible,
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
    mintpyWorkspaceDir: liveLayer.workspaceDir,
    provenance: { operation: "generate_mdow_hillshade", localPath: response.geotiff_path ?? response.png_path, insarProjectId },
  });

  registerLayer(workspaceId, {
    id: liveLayer.id,
    title: liveLayer.title,
    sourceKind: "insar_deck",
    renderKind: "raster_image",
    anchorSlot: "raster_top",
    bbox: liveBbox,
    visible: liveLayer.visible,
    opacity: liveLayer.opacity,
    pinned: false,
    removable: true,
    reorderable: true,
    swipeEligible: true,
    renderSpec: { renderKind: "raster_image", imageUrl: liveLayer.pngDataUrl, bounds: liveBbox },
    insarProjectId,
    productKind: liveLayer.layerKind ?? "velocity",
    colormapSymmetricMaxMmYr: resolveInsarSymmetricVmax(liveLayer),
    referenceLatLon: liveLayer.referenceLat != null && liveLayer.referenceLon != null ? [liveLayer.referenceLat, liveLayer.referenceLon] : undefined,
    mintpyWorkspaceDir: liveLayer.workspaceDir,
    provenance: { operation: `${liveLayer.provenance.engine} · ${liveLayer.provenance.algorithm}`, insarProjectId },
  });

  setBlendMode(workspaceId, liveLayer.id, "multiply");
  return response;
}

export function disableInsarMdowHillshade(params: { workspaceId: MapWorkspaceId; layerId: string }): void {
  setBlendMode(params.workspaceId, params.layerId, "normal");
  removeLayer(params.workspaceId, getInsarMdowHillshadeLayerId(params.layerId));
}

export function syncInsarRegistryLayerState(params: { workspaceId: MapWorkspaceId; layer: InsarMapOverlayLayer }): void {
  const bucket = selectWorkspaceBucket(getMapLayerRegistrySnapshot(), params.workspaceId);
  const existing = bucket.layersById[params.layer.id];
  if (!existing || existing.renderKind !== "raster_image") return;
  updateLayer(params.workspaceId, params.layer.id, {
    visible: params.layer.visible,
    opacity: params.layer.opacity,
    renderSpec: { renderKind: "raster_image", imageUrl: params.layer.pngDataUrl, bounds: toBboxTuple(params.layer) },
  });
  const hillshadeId = getInsarMdowHillshadeLayerId(params.layer.id);
  if (bucket.layersById[hillshadeId]) {
    setVisibility(params.workspaceId, hillshadeId, params.layer.visible);
  }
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
  mintpyExporter?: MintpyGeotiffExporter;
}): Promise<QgisExportResponse> {
  const { layer, mdowHillshadeTif, outputDir, invoker, mintpyExporter } = params;
  if (isNonDeformationAuxiliaryLayer(layer)) {
    throw new Error("QGIS deformation export is only supported for velocity or LOS displacement layers.");
  }
  const normalizedOutDir = stripWindowsVerbatimDiskPrefix(outputDir);
  const resolvedOutDir = normalizedOutDir
    ? isLikelyAbsolutePath(normalizedOutDir) ? normalizedOutDir : null
    : resolveInsarExportsDir(layer);
  if (!resolvedOutDir) {
    throw new Error("InSAR export output directory must be an absolute path.");
  }

  const projectSlug = sanitizeProjectSlug(layer.stackId || layer.title || layer.id);
  let deformationTif = resolveInsarDeformationTifPath(layer);
  if (!deformationTif && !isSinglePairLocalLayer(layer)) {
    const targetGeoTiff = joinPath(resolvedOutDir, `${projectSlug}_velocity.tif`);
    const exported = await (mintpyExporter ?? insarMintpyExport)({
      workspace_dir: stripWindowsVerbatimDiskPrefix(layer.workspaceDir),
      format: "geotiff",
      output_path: targetGeoTiff,
      conda_env_path: layer.condaEnvPath ?? undefined,
    });
    const returnedPath =
      typeof exported?.output_path === "string"
        ? stripWindowsVerbatimDiskPrefix(exported.output_path)
        : "";
    deformationTif = returnedPath || targetGeoTiff;
  }
  const normalizedDeformationTif = stripWindowsVerbatimDiskPrefix(deformationTif);
  if (!normalizedDeformationTif) {
    throw new Error("No deformation GeoTIFF path is available for QGIS export.");
  }
  const normalizedMdowTif = stripWindowsVerbatimDiskPrefix(mdowHillshadeTif) || undefined;

  return exportInsarQgisProject(
    {
      project_slug: projectSlug,
      project_title: layer.title,
      output_dir: resolvedOutDir,
      deformation_tif: normalizedDeformationTif,
      deformation_kind: resolveInsarDeformationKind(layer),
      deformation_v_max: resolveInsarSymmetricVmax(layer),
      coherence_tif: resolveInsarCoherenceTifPath(layer) ?? undefined,
      mdow_hillshade_tif: normalizedMdowTif,
      reference_lat_lon: layer.referenceLat != null && layer.referenceLon != null ? [layer.referenceLat, layer.referenceLon] : undefined,
      overwrite: true,
    },
    invoker,
  );
}
