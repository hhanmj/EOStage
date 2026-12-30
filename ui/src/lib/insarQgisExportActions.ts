import {
  getInsarOverlayCapabilities,
  type InsarMapOverlayLayer,
} from "./insarMapOverlay.ts";
import {
  exportInsarQgisProject,
  type QgisExportResponse,
  type QgisInteropInvoker,
} from "./qgisInteropClient.ts";
import { insarMintpyExport, type InsarExportRequest } from "../shell/api/insarMintpy.ts";

export type MintpyGeotiffExporter = (
  request: InsarExportRequest,
) => Promise<Record<string, unknown>>;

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

function isSinglePairLayer(layer: InsarMapOverlayLayer): boolean {
  const caps = getInsarOverlayCapabilities(layer);
  return caps.isSinglePair || layer.unit === "mm";
}

export function isNonDeformationAuxiliaryLayer(layer: InsarMapOverlayLayer): boolean {
  return layer.layerKind === "wrapped_phase" || layer.layerKind === "coherence";
}

export function resolveInsarDeformationTifPath(layer: InsarMapOverlayLayer): string | null {
  const caps = getInsarOverlayCapabilities(layer);
  if (!caps.isHyp3Dinsar && isNonDeformationAuxiliaryLayer(layer)) return null;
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

export function resolveInsarWrappedPhaseTifPath(layer: InsarMapOverlayLayer): string | null {
  const cleaned = stripWindowsVerbatimDiskPrefix(layer.wrappedPhaseTifPath);
  return cleaned || null;
}

export function resolveInsarExportsDir(layer: InsarMapOverlayLayer): string | null {
  const workspaceDir = stripWindowsVerbatimDiskPrefix(
    layer.dinsarWorkspaceDir || layer.workspaceDir,
  );
  if (!isLikelyAbsolutePath(workspaceDir)) return null;
  return joinPath(workspaceDir, "exports");
}

export function canExportInsarQgisBundle(layer: InsarMapOverlayLayer): boolean {
  const caps = getInsarOverlayCapabilities(layer);
  if (!caps.isHyp3Dinsar && isNonDeformationAuxiliaryLayer(layer)) return false;
  if (!resolveInsarExportsDir(layer)) return false;
  if (resolveInsarDeformationTifPath(layer)) return true;
  // MintPy velocity layers can materialize velocity.tif via insarMintpyExport on demand.
  return !isSinglePairLayer(layer);
}

export function resolveInsarSymmetricVmax(layer: InsarMapOverlayLayer): number {
  if (
    layer.vabsOverrideMmYr != null &&
    Number.isFinite(layer.vabsOverrideMmYr) &&
    layer.vabsOverrideMmYr > 0
  ) {
    return layer.vabsOverrideMmYr;
  }
  const caps = getInsarOverlayCapabilities(layer);
  if (
    caps.isHyp3Dinsar &&
    layer.dinsarStats?.display_vabs_mm != null &&
    Number.isFinite(layer.dinsarStats.display_vabs_mm) &&
    layer.dinsarStats.display_vabs_mm > 0
  ) {
    return layer.dinsarStats.display_vabs_mm;
  }
  return Number.isFinite(layer.p98AbsMmYr) && layer.p98AbsMmYr > 0 ? layer.p98AbsMmYr : 20;
}

export function resolveInsarDeformationKind(
  layer: InsarMapOverlayLayer,
): "velocity_mm_yr" | "los_displacement_mm" {
  return isSinglePairLayer(layer) ? "los_displacement_mm" : "velocity_mm_yr";
}

function sanitizeProjectSlug(raw: string): string {
  return (
    raw
      .trim()
      .toLowerCase()
      .replace(/[^a-z0-9_-]+/g, "_")
      .replace(/^_+|_+$/g, "") || "insar_export"
  );
}

export async function exportInsarQgisBundle(params: {
  layer: InsarMapOverlayLayer;
  outputDir?: string;
  invoker?: QgisInteropInvoker;
  mintpyExporter?: MintpyGeotiffExporter;
}): Promise<QgisExportResponse> {
  const { layer, outputDir, invoker, mintpyExporter } = params;
  const caps = getInsarOverlayCapabilities(layer);
  if (!caps.isHyp3Dinsar && isNonDeformationAuxiliaryLayer(layer)) {
    throw new Error(
      "QGIS deformation export is only supported for velocity or LOS displacement layers.",
    );
  }
  const normalizedOutDir = stripWindowsVerbatimDiskPrefix(outputDir);
  const resolvedOutDir = normalizedOutDir
    ? isLikelyAbsolutePath(normalizedOutDir)
      ? normalizedOutDir
      : null
    : resolveInsarExportsDir(layer);
  if (!resolvedOutDir) {
    throw new Error("InSAR export output directory must be an absolute path.");
  }

  const projectSlug = sanitizeProjectSlug(layer.stackId || layer.title || layer.id);
  let deformationTif = resolveInsarDeformationTifPath(layer);
  if (!deformationTif && !isSinglePairLayer(layer)) {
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

  const hasValidAsymmetricBounds =
    !isNonDeformationAuxiliaryLayer(layer) &&
    layer.stretchMode === "asymmetric" &&
    typeof layer.vminMmYr === "number" &&
    Number.isFinite(layer.vminMmYr) &&
    typeof layer.vmaxMmYr === "number" &&
    Number.isFinite(layer.vmaxMmYr) &&
    layer.vminMmYr < layer.vmaxMmYr;

  const wrappedPhaseTif = resolveInsarWrappedPhaseTifPath(layer);
  const resolvedDeformationColormap =
    caps.isHyp3Dinsar && isNonDeformationAuxiliaryLayer(layer)
      ? "vik"
      : layer.colormap;
  const wrappedPhaseColormap =
    wrappedPhaseTif
      ? layer.layerKind === "wrapped_phase" && layer.colormap
        ? layer.colormap
        : "romaO"
      : undefined;

  return exportInsarQgisProject(
    {
      project_slug: projectSlug,
      project_title: layer.title,
      output_dir: resolvedOutDir,
      deformation_tif: normalizedDeformationTif,
      deformation_kind: resolveInsarDeformationKind(layer),
      ...(resolvedDeformationColormap ? { colormap_id: resolvedDeformationColormap } : {}),
      ...(hasValidAsymmetricBounds
        ? {
            deformation_v_min: layer.vminMmYr!,
            deformation_v_max: layer.vmaxMmYr!,
          }
        : {
            deformation_v_max: resolveInsarSymmetricVmax(layer),
          }),
      coherence_tif: resolveInsarCoherenceTifPath(layer) ?? undefined,
      ...(wrappedPhaseTif
        ? {
            wrapped_phase_tif: wrappedPhaseTif,
            wrapped_phase_colormap_id: wrappedPhaseColormap,
          }
        : {}),
      reference_lat_lon:
        layer.referenceLat != null && layer.referenceLon != null
          ? [layer.referenceLat, layer.referenceLon]
          : undefined,
      overwrite: true,
    },
    invoker,
  );
}
