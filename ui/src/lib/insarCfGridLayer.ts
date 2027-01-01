/**
 * Pure helpers mapping `insar_ts_render_cf_grid_overlay` payloads into
 * `unifiedMapLayerStore` entries (`origin: "insar_product"`, `renderKind: "cog_image"`)
 * with deterministic workspace-scoped IDs (zero host path leakage), exact LUT
 * legend parity, and persisted render metadata for reload recovery.
 */

import type {
  CfGridDiscoveryEntry,
  CfGridRenderLayer,
  InsarTsRenderCfGridOverlayResponse,
} from "./insarTsBridge.ts";
import type {
  LayerLegendSpec,
  UnifiedMapLayer,
  UnifiedMapLayerInput,
} from "./mapLayers/unifiedTypes.ts";

export interface CfGridPersistedRenderParams {
  cfGrid: true;
  workspaceDir: string;
  cfGridRelPath: string;
  displayName: string;
  cfLayer: CfGridRenderLayer;
  epochDate: string | null;
  minCoherence: number | null;
  useValidMask: boolean;
  colormapId: string;
  vabsOverride: number | null;
}

export function normalizeCfWorkspaceDir(raw: string): string {
  return raw.trim().replace(/\\/g, "/").replace(/\/+$/, "");
}

export function normalizeCfRelPath(raw: string): string {
  return raw
    .trim()
    .replace(/\\/g, "/")
    .replace(/^\.\//, "")
    .replace(/\/+/g, "/");
}

/**
 * Deterministic 64-bit FNV-1a hex digest keeping layer IDs unique per
 * `(workspaceDir, cfGridRelPath)` pair while leaking zero host filesystem paths.
 */
function fnv1a64Hex(input: string): string {
  let hash = 0xcbf29ce484222325n;
  const prime = 0x100000001b3n;
  const mask = 0xffffffffffffffffn;
  const encoder = new TextEncoder();
  for (const byte of encoder.encode(input)) {
    hash ^= BigInt(byte);
    hash = (hash * prime) & mask;
  }
  return hash.toString(16).padStart(16, "0");
}

export function makeCfGridLayerId(workspaceDir: string, cfGridRelPath: string): string {
  const ws = normalizeCfWorkspaceDir(workspaceDir);
  const rel = normalizeCfRelPath(cfGridRelPath);
  return `insar-cf:${fnv1a64Hex(`${ws}::${rel}`)}`;
}

export function buildCfGridLegendSpec(
  title: string,
  overlay: InsarTsRenderCfGridOverlayResponse,
): LayerLegendSpec {
  return {
    title: `${title} (${overlay.source_var})`,
    unit: overlay.units_display,
    min: overlay.vmin,
    max: overlay.vmax,
    palette: [...overlay.palette_hex],
    zeroAnchored: overlay.zero_anchored,
  };
}

export function isCfLayerRenderable(
  entry: CfGridDiscoveryEntry | null,
  layer: CfGridRenderLayer,
): boolean {
  if (!entry) return false;
  if (entry.renderable_layers) {
    switch (layer) {
      case "velocity":
        return entry.renderable_layers.velocity;
      case "cum_disp":
        return entry.renderable_layers.cum_disp && entry.dates.length > 0;
      case "temp_coh":
        return entry.renderable_layers.temp_coh;
      case "dem_height":
        return entry.renderable_layers.dem_height;
    }
  }
  switch (layer) {
    case "velocity":
      return entry.compatible && entry.available_layers.velocity;
    case "cum_disp":
      return entry.compatible && entry.available_layers.cum_disp && entry.dates.length > 0;
    case "temp_coh":
      return entry.available_layers.temp_coh;
    case "dem_height":
      return entry.available_layers.dem_height;
  }
}

export function chooseDefaultCfGridLayer(entry: CfGridDiscoveryEntry): CfGridRenderLayer {
  if (isCfLayerRenderable(entry, "velocity")) return "velocity";
  if (isCfLayerRenderable(entry, "cum_disp")) return "cum_disp";
  if (isCfLayerRenderable(entry, "temp_coh")) return "temp_coh";
  return "dem_height";
}

export function buildCfGridUnifiedLayerInput(params: {
  workspaceDir: string;
  entry: Pick<CfGridDiscoveryEntry, "rel_path" | "display_name">;
  overlay: InsarTsRenderCfGridOverlayResponse;
  minCoherence: number | null;
  useValidMask: boolean;
  vabsOverride: number | null;
  existingStyle?: { visible?: boolean; opacity?: number };
}): UnifiedMapLayerInput {
  const { workspaceDir, entry, overlay } = params;
  const cleanWs = normalizeCfWorkspaceDir(workspaceDir);
  const relPath = normalizeCfRelPath(entry.rel_path);
  const subtitleParts = [
    overlay.source_var,
    overlay.epoch_date ? overlay.epoch_date : null,
    overlay.units_display,
  ].filter((p): p is string => Boolean(p));

  const metadata: CfGridPersistedRenderParams = {
    cfGrid: true,
    workspaceDir: cleanWs,
    cfGridRelPath: relPath,
    displayName: entry.display_name,
    cfLayer: overlay.layer_used,
    epochDate: overlay.epoch_date ?? null,
    minCoherence:
      typeof params.minCoherence === "number" && Number.isFinite(params.minCoherence)
        ? params.minCoherence
        : null,
    useValidMask: params.useValidMask,
    colormapId: overlay.colormap_id,
    vabsOverride:
      typeof params.vabsOverride === "number" &&
      Number.isFinite(params.vabsOverride) &&
      params.vabsOverride > 0
        ? params.vabsOverride
        : null,
  };

  return {
    id: makeCfGridLayerId(cleanWs, relPath),
    origin: "insar_product",
    renderKind: "cog_image",
    groupId: "rasters",
    zSlot: "eostage-anchor-raster-top",
    title: entry.display_name,
    subtitle: subtitleParts.join(" · "),
    bbox: overlay.bounds_wgs84,
    pinned: true,
    removable: true,
    reorderable: true,
    swipeEligible: true,
    hydrationStatus: "ready",
    style: {
      visible: params.existingStyle?.visible ?? true,
      opacity: params.existingStyle?.opacity ?? 0.85,
      blendMode: "normal",
      colormapId: overlay.colormap_id,
      stretchMode: overlay.zero_anchored ? "symmetric" : "linear",
      stretchVmin: overlay.vmin,
      stretchVmax: overlay.vmax,
      ...(overlay.reference_lat != null &&
      overlay.reference_lon != null &&
      Number.isFinite(overlay.reference_lat) &&
      Number.isFinite(overlay.reference_lon)
        ? { referenceLatLon: [overlay.reference_lat, overlay.reference_lon] as [number, number] }
        : {}),
      legend: buildCfGridLegendSpec(entry.display_name, overlay),
    },
    provenance: {
      fileFormat: "insar",
      mintpyWorkspaceDir: cleanWs,
      filePath: relPath,
      operation: "cf_grid_overlay",
    },
    payload: {
      renderKind: "cog_image",
      imageUrl: overlay.data_url,
      bounds: overlay.bounds_wgs84,
      coordinates: overlay.corners_wgs84,
      crs: overlay.crs_epsg ? `EPSG:${overlay.crs_epsg}` : "EPSG:4326",
    },
    metadata: metadata as unknown as Record<string, unknown>,
  };
}

export function extractCfGridRenderParams(
  layer: UnifiedMapLayer | null | undefined,
): CfGridPersistedRenderParams | null {
  if (!layer || layer.origin !== "insar_product" || !layer.metadata) return null;
  const meta = layer.metadata as Record<string, unknown>;
  if (meta.cfGrid !== true) return null;
  if (typeof meta.workspaceDir !== "string" || !meta.workspaceDir.trim()) return null;
  if (typeof meta.cfGridRelPath !== "string" || !meta.cfGridRelPath.trim()) return null;
  const cfLayer =
    meta.cfLayer === "velocity" ||
    meta.cfLayer === "cum_disp" ||
    meta.cfLayer === "temp_coh" ||
    meta.cfLayer === "dem_height"
      ? meta.cfLayer
      : "velocity";
  return {
    cfGrid: true,
    workspaceDir: normalizeCfWorkspaceDir(meta.workspaceDir),
    cfGridRelPath: normalizeCfRelPath(meta.cfGridRelPath),
    displayName: typeof meta.displayName === "string" ? meta.displayName : layer.title,
    cfLayer,
    epochDate: typeof meta.epochDate === "string" && meta.epochDate.trim() ? meta.epochDate : null,
    minCoherence:
      typeof meta.minCoherence === "number" &&
      Number.isFinite(meta.minCoherence) &&
      meta.minCoherence >= 0 &&
      meta.minCoherence <= 1
        ? meta.minCoherence
        : null,
    useValidMask: typeof meta.useValidMask === "boolean" ? meta.useValidMask : true,
    colormapId: typeof meta.colormapId === "string" && meta.colormapId.trim() ? meta.colormapId : "roma",
    vabsOverride:
      typeof meta.vabsOverride === "number" &&
      Number.isFinite(meta.vabsOverride) &&
      meta.vabsOverride > 0
        ? meta.vabsOverride
        : null,
  };
}

export function matchesCfGridIdentity(
  params: Pick<CfGridPersistedRenderParams, "workspaceDir" | "cfGridRelPath"> | null | undefined,
  workspaceDir: string | null | undefined,
  cfGridRelPath: string | null | undefined,
): boolean {
  if (!params || !workspaceDir || !cfGridRelPath) return false;
  return (
    normalizeCfWorkspaceDir(params.workspaceDir) === normalizeCfWorkspaceDir(workspaceDir) &&
    normalizeCfRelPath(params.cfGridRelPath) === normalizeCfRelPath(cfGridRelPath)
  );
}

export type MapInspectClickRoute = "cf_grid" | "legacy_insar" | "none";

/**
 * Single source of truth for Map Workbench click arbitration between AOI
 * drawing, CF-1.8 transect picking / pixel inspection, and legacy InSAR overlays.
 */
export function resolveMapInspectClickRoute(params: {
  drawActive: boolean;
  cfGridInspectActive: boolean;
  cfGridPickingTransect: boolean;
  legacyOverlayVisible: boolean;
  legacyInspectMode: string;
}): MapInspectClickRoute {
  if (params.drawActive) return "none";
  if (params.cfGridInspectActive && params.cfGridPickingTransect) return "cf_grid";
  if (params.legacyOverlayVisible && params.legacyInspectMode !== "off") {
    return "legacy_insar";
  }
  if (params.cfGridInspectActive) return "cf_grid";
  return "none";
}
