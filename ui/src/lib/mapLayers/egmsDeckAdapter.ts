/**
 * EGMS v0.2.0 — Canonical Deck.gl Layer Adapter for `unifiedMapLayerStore`.
 *
 * Converts parsed EGMS L2a/L2b measurement point clouds or L3 100 m grid cell
 * payloads into canonical `UnifiedMapLayerInput` entries (`origin: "insar_product"`,
 * `renderKind: "deck_overlay"`, `groupId: "vectors_top"`, `zSlot: eostage-anchor-deck-top`)
 * strictly aligned with PR #328 (zero legacy `geeMapLayerStore` or `gee:` prefix usage).
 *
 * Pure framework-agnostic module (zero React, DOM, MapLibre, or Tauri imports).
 */

import {
  CRAMERI_BASE_STOPS,
  getCrameriLegendGradient,
} from "../crameriColormaps.ts";
import {
  UNIFIED_ANCHOR_DECK_TOP,
  type BboxTuple,
  type MapWorkspaceId,
  type UnifiedMapLayer,
  type UnifiedMapLayerInput,
} from "./unifiedTypes.ts";
import type { UnifiedMapLayerStore, UpsertLayerOptions } from "./unifiedMapLayerStore.ts";

export const EGMS_ATTRIBUTION =
  "Generated using European Union's Copernicus Land Monitoring Service information: European Ground Motion Service (EGMS)";

export const OFFICIAL_EGMS_PROVENANCE =
  "Official Copernicus CLMS EGMS API (2020-2025, L2a/L2b/L3)";

export const COMMUNITY_MIRROR_PROVENANCE =
  "Community Preview Mirror (2019-2023, L2a)";

export type EgmsLevel = "L2a" | "L2b" | "L3";

export type EgmsRelease =
  | "2020-2025"
  | "2020-2024"
  | "2019-2023"
  | "2018-2022"
  | "2015-2021";

export type EgmsDirection = "Ascending" | "Descending";
export type EgmsSwath = "IW1" | "IW2" | "IW3";
export type EgmsOrthoComponent = "U" | "E";

export type EgmsSourceMode = "official" | "community_preview";

export type EgmsVelocityColormapId = "roma" | "roma_r" | "vik" | "vik_r";

export const DEFAULT_EGMS_VELOCITY_COLORMAP: EgmsVelocityColormapId = "roma";
export const DEFAULT_EGMS_MAX_ABS_VELOCITY_MM_YR = 20;
export const DEFAULT_EGMS_TEMPORAL_COHERENCE_MIN = 0.7;
export const DEFAULT_EGMS_L3_CELL_SIZE_METERS = 100;

export type RgbaColor = [number, number, number, number];

export interface EgmsPointSample {
  pid?: string;
  lon: number;
  lat: number;
  meanVelocityMmYr: number | null | undefined;
  temporalCoherence?: number | null;
  height?: number | null;
  rmse?: number | null;
}

export interface EgmsGridCellSample {
  cellId?: string;
  lon: number;
  lat: number;
  meanVelocityMmYr: number | null | undefined;
  temporalCoherence?: number | null;
  stdMmYr?: number | null;
  component?: EgmsOrthoComponent;
}

export interface EgmsPointDatasetPayload {
  kind: "points";
  id: string;
  title?: string;
  level: "L2a" | "L2b";
  release: EgmsRelease;
  direction?: EgmsDirection;
  swath?: EgmsSwath;
  relativeOrbit?: number;
  sourceMode?: EgmsSourceMode;
  sourceUrl?: string;
  filePath?: string;
  tileId?: string;
  points: readonly EgmsPointSample[];
}

export interface EgmsGridDatasetPayload {
  kind: "grid";
  id: string;
  title?: string;
  level: "L3";
  release: EgmsRelease;
  orthoComponent?: EgmsOrthoComponent;
  cellSizeMeters?: number;
  sourceMode?: EgmsSourceMode;
  sourceUrl?: string;
  filePath?: string;
  tileId?: string;
  cells: readonly EgmsGridCellSample[];
}

export type EgmsDatasetPayload = EgmsPointDatasetPayload | EgmsGridDatasetPayload;

export interface EgmsDeckFeatureDatum {
  id?: string;
  position: [number, number];
  meanVelocityMmYr: number;
  temporalCoherence?: number;
  height?: number;
  rmse?: number;
  stdMmYr?: number;
  component?: EgmsOrthoComponent;
  color: RgbaColor;
}

export interface EgmsFilterAndColorResult {
  data: EgmsDeckFeatureDatum[];
  bbox: BboxTuple | undefined;
  totalInputCount: number;
  keptCount: number;
  filteredOutLowCoherence: number;
  filteredOutInvalidValue: number;
  colormapId: EgmsVelocityColormapId;
  maxAbsVelocityMmYr: number;
  temporalCoherenceMin: number;
}

export interface EgmsDeckLayerOptions {
  layerId?: string;
  title?: string;
  subtitle?: string;
  colormapId?: EgmsVelocityColormapId | string;
  maxAbsVelocityMmYr?: number;
  temporalCoherenceMin?: number;
  requireTemporalCoherence?: boolean;
  nodataValue?: number;
  opacity?: number;
  visible?: boolean;
  pinned?: boolean;
  ephemeral?: boolean;
  pointRadiusMeters?: number;
  alpha?: number;
  createdAt?: number;
  updatedAt?: number;
}

function clamp(value: number, min: number, max: number): number {
  if (!Number.isFinite(value)) return min;
  return Math.max(min, Math.min(max, value));
}

function normalizeSignedZero(value: number): number {
  return value === 0 ? 0 : value;
}

function fnv1aHex8(input: string): string {
  let hash = 0x811c9dc5;
  for (let i = 0; i < input.length; i += 1) {
    hash ^= input.charCodeAt(i);
    hash = Math.imul(hash, 0x01000193) >>> 0;
  }
  return hash.toString(16).padStart(8, "0");
}

function sanitizeLayerIdSegment(raw: string): string {
  const cleaned = raw
    .trim()
    .toLowerCase()
    .replace(/^gee:/, "")
    .replace(/[^a-z0-9._-]+/g, "-")
    .replace(/^-+|-+$/g, "");
  return cleaned || "tile";
}

function parseHexRgb(hex: string): [number, number, number] {
  const clean = hex.trim().replace(/^#/, "");
  const r = Number.parseInt(clean.slice(0, 2), 16);
  const g = Number.parseInt(clean.slice(2, 4), 16);
  const b = Number.parseInt(clean.slice(4, 6), 16);
  return [
    Number.isFinite(r) ? r : 0,
    Number.isFinite(g) ? g : 0,
    Number.isFinite(b) ? b : 0,
  ];
}

/**
 * Validates that Community Preview Mirror provenance is restricted strictly
 * to `L2a` + `2019-2023`, preventing L3 or active-release mirror mislabeling.
 */
export function isValidCommunityMirrorDataset(
  dataset: Pick<EgmsDatasetPayload, "level" | "release" | "sourceMode">,
): boolean {
  if (dataset.sourceMode !== "community_preview") return true;
  return dataset.level === "L2a" && dataset.release === "2019-2023";
}

/**
 * Resolves supported EGMS diverging velocity colormaps (`roma`, `roma_r`, `vik`, `vik_r`).
 * Defaults safely to `roma` for unknown IDs.
 */
export function resolveEgmsVelocityColormapId(raw?: string | null): EgmsVelocityColormapId {
  const lower = (raw ?? "").trim().toLowerCase();
  if (lower === "vik") return "vik";
  if (lower === "vik_r") return "vik_r";
  if (lower === "roma_r") return "roma_r";
  return DEFAULT_EGMS_VELOCITY_COLORMAP;
}

function getOrderedCrameriStops(colormapId: EgmsVelocityColormapId): readonly string[] {
  const isReversed = colormapId.endsWith("_r");
  const base = colormapId.startsWith("vik") ? CRAMERI_BASE_STOPS.vik : CRAMERI_BASE_STOPS.roma;
  return isReversed ? [...base].reverse() : base;
}

export function resolveEgmsProvenanceLabel(sourceMode: EgmsSourceMode): string {
  return sourceMode === "community_preview"
    ? COMMUNITY_MIRROR_PROVENANCE
    : OFFICIAL_EGMS_PROVENANCE;
}

export function normalizeMaxAbsVelocity(raw?: number | null): number {
  if (typeof raw === "number" && Number.isFinite(raw) && raw > 0) {
    return raw;
  }
  return DEFAULT_EGMS_MAX_ABS_VELOCITY_MM_YR;
}

export function normalizeTemporalCoherenceMin(raw?: number | null): number {
  if (typeof raw === "number" && Number.isFinite(raw)) {
    return clamp(raw, 0, 1);
  }
  return DEFAULT_EGMS_TEMPORAL_COHERENCE_MIN;
}

/**
 * Materializes JSON-serializable Deck.gl accessor expressions (`"@@=position"`,
 * `"@@=color"`, etc.) into real accessor functions for runtime Deck.gl rendering.
 */
export function materializeEgmsDeckProps(
  deckProps: Record<string, unknown>,
): Record<string, unknown> {
  const next: Record<string, unknown> = {};
  for (const [key, value] of Object.entries(deckProps)) {
    if (typeof value === "string" && value.startsWith("@@=")) {
      const expr = value.slice(3).trim();
      if (/^[A-Za-z_$][A-Za-z0-9_$]*$/.test(expr)) {
        next[key] = (datum: Record<string, unknown>) => datum?.[expr];
        continue;
      }
    }
    next[key] = value;
  }
  return next;
}

/**
 * Maps a finite velocity value in mm/yr onto a symmetric zero-anchored Crameri
 * diverging ramp (`[-maxAbs, +maxAbs]`).
 *
 * Returns `null` for non-finite or missing/NoData values.
 * Strictly preserves `0.0` (and `-0.0`) as finite at exact midpoint `t = 0.5`.
 */
export function sampleEgmsVelocityRgba(
  velocityMmYr: number | null | undefined,
  colormapId: EgmsVelocityColormapId | string = DEFAULT_EGMS_VELOCITY_COLORMAP,
  maxAbsVelocityMmYr: number = DEFAULT_EGMS_MAX_ABS_VELOCITY_MM_YR,
  options?: { alpha?: number; nodataValue?: number },
): RgbaColor | null {
  if (typeof velocityMmYr !== "number" || !Number.isFinite(velocityMmYr)) {
    return null;
  }
  if (
    typeof options?.nodataValue === "number" &&
    Number.isFinite(options.nodataValue) &&
    velocityMmYr === options.nodataValue
  ) {
    return null;
  }

  const maxAbs = normalizeMaxAbsVelocity(maxAbsVelocityMmYr);
  const safeVal = normalizeSignedZero(velocityMmYr);
  const t = clamp((safeVal + maxAbs) / (2 * maxAbs), 0, 1);
  const resolvedId = resolveEgmsVelocityColormapId(colormapId);
  const stops = getOrderedCrameriStops(resolvedId);
  const lastIdx = stops.length - 1;
  const scaled = t * lastIdx;
  const lo = Math.floor(scaled);
  const hi = Math.min(lastIdx, Math.ceil(scaled));
  const frac = scaled - lo;

  const [r0, g0, b0] = parseHexRgb(stops[lo]);
  const [r1, g1, b1] = parseHexRgb(stops[hi]);
  const alpha =
    typeof options?.alpha === "number" && Number.isFinite(options.alpha)
      ? Math.round(clamp(options.alpha, 0, 255))
      : 230;

  return [
    Math.round(r0 + (r1 - r0) * frac),
    Math.round(g0 + (g1 - g0) * frac),
    Math.round(b0 + (b1 - b0) * frac),
    alpha,
  ];
}

function isValidLonLat(lon: unknown, lat: unknown): lon is number {
  return (
    typeof lon === "number" &&
    typeof lat === "number" &&
    Number.isFinite(lon) &&
    Number.isFinite(lat) &&
    lon >= -180 &&
    lon <= 180 &&
    lat >= -90 &&
    lat <= 90
  );
}

/**
 * Filters EGMS point or grid cell records by coordinate validity, finite
 * non-NoData velocity (strictly preserving `0.0`), and strict `[0, 1]`
 * temporal coherence validation, then computes symmetric zero-anchored Crameri
 * RGBA colors and tight WGS84 bbox.
 */
export function filterAndColorEgmsSamples(
  dataset: EgmsDatasetPayload,
  options?: Pick<
    EgmsDeckLayerOptions,
    | "colormapId"
    | "maxAbsVelocityMmYr"
    | "temporalCoherenceMin"
    | "requireTemporalCoherence"
    | "nodataValue"
    | "alpha"
  >,
): EgmsFilterAndColorResult {
  const colormapId = resolveEgmsVelocityColormapId(options?.colormapId);
  const maxAbsVelocityMmYr = normalizeMaxAbsVelocity(options?.maxAbsVelocityMmYr);
  const temporalCoherenceMin = normalizeTemporalCoherenceMin(options?.temporalCoherenceMin);
  const requireMissingCoherence =
    options?.requireTemporalCoherence === true
      ? true
      : options?.requireTemporalCoherence === false
        ? false
        : dataset.level !== "L3" && temporalCoherenceMin > 0;

  const data: EgmsDeckFeatureDatum[] = [];
  let west = Infinity;
  let south = Infinity;
  let east = -Infinity;
  let north = -Infinity;
  let filteredOutLowCoherence = 0;
  let filteredOutInvalidValue = 0;

  const records = dataset.kind === "points" ? dataset.points : dataset.cells;
  for (let i = 0; i < records.length; i += 1) {
    const rec = records[i];
    if (!rec || !isValidLonLat(rec.lon, rec.lat)) {
      filteredOutInvalidValue += 1;
      continue;
    }

    const color = sampleEgmsVelocityRgba(
      rec.meanVelocityMmYr,
      colormapId,
      maxAbsVelocityMmYr,
      { alpha: options?.alpha, nodataValue: options?.nodataValue },
    );
    if (color === null) {
      filteredOutInvalidValue += 1;
      continue;
    }

    const coh = rec.temporalCoherence;
    if (coh === null || coh === undefined) {
      if (requireMissingCoherence) {
        filteredOutLowCoherence += 1;
        continue;
      }
    } else if (
      typeof coh !== "number" ||
      !Number.isFinite(coh) ||
      coh < 0 ||
      coh > 1 ||
      coh < temporalCoherenceMin
    ) {
      filteredOutLowCoherence += 1;
      continue;
    }

    const safeVelocity = normalizeSignedZero(rec.meanVelocityMmYr as number);
    const datum: EgmsDeckFeatureDatum = {
      position: [normalizeSignedZero(rec.lon), normalizeSignedZero(rec.lat)],
      meanVelocityMmYr: safeVelocity,
      color,
    };

    if (typeof coh === "number" && Number.isFinite(coh)) {
      datum.temporalCoherence = normalizeSignedZero(coh);
    }

    if (dataset.kind === "points") {
      const pt = rec as EgmsPointSample;
      if (pt.pid) datum.id = pt.pid;
      if (typeof pt.height === "number" && Number.isFinite(pt.height)) {
        datum.height = normalizeSignedZero(pt.height);
      }
      if (typeof pt.rmse === "number" && Number.isFinite(pt.rmse)) {
        datum.rmse = normalizeSignedZero(pt.rmse);
      }
    } else {
      const cell = rec as EgmsGridCellSample;
      if (cell.cellId) datum.id = cell.cellId;
      if (typeof cell.stdMmYr === "number" && Number.isFinite(cell.stdMmYr)) {
        datum.stdMmYr = normalizeSignedZero(cell.stdMmYr);
      }
      if (cell.component ?? dataset.orthoComponent) {
        datum.component = cell.component ?? dataset.orthoComponent;
      }
    }

    data.push(datum);
    if (rec.lon < west) west = rec.lon;
    if (rec.lat < south) south = rec.lat;
    if (rec.lon > east) east = rec.lon;
    if (rec.lat > north) north = rec.lat;
  }

  const bbox: BboxTuple | undefined =
    data.length > 0 &&
    Number.isFinite(west) &&
    Number.isFinite(south) &&
    Number.isFinite(east) &&
    Number.isFinite(north)
      ? [west, south, east, north]
      : undefined;

  return {
    data,
    bbox,
    totalInputCount: records.length,
    keptCount: data.length,
    filteredOutLowCoherence,
    filteredOutInvalidValue,
    colormapId,
    maxAbsVelocityMmYr,
    temporalCoherenceMin,
  };
}

/**
 * Generates an unambiguous canonical layer ID encoding level, provenance source
 * (`official` vs `mirror`), release, optional ortho component, and base ID.
 * Guarantees official `2020-2025` and community mirror `2019-2023` tiles for
 * the same area coexist safely in `unifiedMapLayerStore`.
 */
export function buildEgmsLayerId(
  dataset: Pick<EgmsDatasetPayload, "id" | "level" | "release" | "sourceMode"> & {
    orthoComponent?: EgmsOrthoComponent;
  },
  explicitLayerId?: string,
): string {
  const sourceTag = dataset.sourceMode === "community_preview" ? "mirror" : "official";
  const releaseTag = sanitizeLayerIdSegment(dataset.release);
  const compTag =
    dataset.level === "L3" && dataset.orthoComponent
      ? `-${dataset.orthoComponent.toLowerCase()}`
      : "";
  const rawKey = (explicitLayerId?.trim() || dataset.id).trim();
  const baseId = sanitizeLayerIdSegment(rawKey);
  const caseHash = fnv1aHex8(rawKey);
  return `egms-${dataset.level.toLowerCase()}-${sourceTag}-${releaseTag}${compTag}-${baseId}-${caseHash}`;
}

/**
 * Converts a parsed EGMS L2a/L2b point cloud or L3 100 m grid payload into a
 * canonical `unifiedMapLayerStore` `UnifiedMapLayerInput` anchored at
 * `eostage-anchor-deck-top` with `origin: "insar_product"` and
 * `renderKind: "deck_overlay"`.
 */
export function buildEgmsDeckLayerInput(
  dataset: EgmsDatasetPayload,
  options?: EgmsDeckLayerOptions,
): UnifiedMapLayerInput {
  if (!isValidCommunityMirrorDataset(dataset)) {
    throw new Error("EGMS_MIRROR_PROVENANCE_INVALID");
  }

  const sourceMode: EgmsSourceMode =
    dataset.sourceMode === "community_preview" ? "community_preview" : "official";
  const provenanceSource: "official" | "mirror" =
    sourceMode === "community_preview" ? "mirror" : "official";
  const provenanceLabel = resolveEgmsProvenanceLabel(sourceMode);

  const filtered = filterAndColorEgmsSamples(dataset, options);
  const {
    colormapId,
    maxAbsVelocityMmYr,
    temporalCoherenceMin,
    totalInputCount,
    keptCount,
    filteredOutLowCoherence,
    filteredOutInvalidValue,
    bbox,
  } = filtered;

  const layerId = buildEgmsLayerId(
    {
      id: dataset.id,
      level: dataset.level,
      release: dataset.release,
      sourceMode,
      orthoComponent: dataset.kind === "grid" ? dataset.orthoComponent : undefined,
    },
    options?.layerId,
  );
  const deckLayerId = `deck-${layerId}`;
  const palette = [...getOrderedCrameriStops(colormapId)];

  const isGrid = dataset.kind === "grid";
  const cellSizeMeters = isGrid
    ? typeof dataset.cellSizeMeters === "number" &&
      Number.isFinite(dataset.cellSizeMeters) &&
      dataset.cellSizeMeters > 0
      ? dataset.cellSizeMeters
      : DEFAULT_EGMS_L3_CELL_SIZE_METERS
    : undefined;

  const defaultTitle =
    dataset.title?.trim() ||
    (isGrid
      ? `EGMS ${dataset.level} ${dataset.orthoComponent ?? "U"} (${dataset.release})`
      : `EGMS ${dataset.level} (${dataset.release})`);

  const deckLayerType = isGrid ? "GridCellLayer" : "ScatterplotLayer";
  const deckProps: Record<string, unknown> = isGrid
    ? {
        data: filtered.data,
        getPosition: "@@=position",
        getFillColor: "@@=color",
        getColor: "@@=color",
        cellSize: cellSizeMeters,
        extruded: false,
        pickable: true,
        filled: true,
        stroked: false,
        attribution: EGMS_ATTRIBUTION,
        provenance: provenanceLabel,
      }
    : {
        data: filtered.data,
        getPosition: "@@=position",
        getFillColor: "@@=color",
        getColor: "@@=color",
        radiusMinPixels: 2,
        radiusMaxPixels: 10,
        radiusUnits: "meters",
        getRadius:
          typeof options?.pointRadiusMeters === "number" &&
          Number.isFinite(options.pointRadiusMeters) &&
          options.pointRadiusMeters > 0
            ? options.pointRadiusMeters
            : 25,
        pickable: true,
        filled: true,
        stroked: false,
        attribution: EGMS_ATTRIBUTION,
        provenance: provenanceLabel,
      };

  const cleanFilePath = dataset.filePath?.trim() || undefined;
  const ephemeral = !cleanFilePath || Boolean(options?.ephemeral);

  const now = options?.updatedAt ?? options?.createdAt ?? Date.now();
  return {
    id: layerId,
    origin: "insar_product",
    renderKind: "deck_overlay",
    groupId: "vectors_top",
    zSlot: UNIFIED_ANCHOR_DECK_TOP,
    title: options?.title?.trim() || defaultTitle,
    subtitle: options?.subtitle ?? provenanceLabel,
    pinned: options?.pinned ?? false,
    removable: true,
    reorderable: true,
    swipeEligible: false,
    hydrationStatus: "ready",
    bbox,
    style: {
      visible: options?.visible ?? true,
      opacity: clamp(options?.opacity ?? 0.9, 0, 1),
      blendMode: "normal",
      colormapId,
      stretchMode: "symmetric_zero",
      stretchVmin: -maxAbsVelocityMmYr,
      stretchVmax: maxAbsVelocityMmYr,
      ...(typeof options?.nodataValue === "number" && Number.isFinite(options.nodataValue)
        ? { nodataValue: options.nodataValue }
        : {}),
      legend: {
        title: isGrid
          ? `EGMS ${dataset.level} ${dataset.orthoComponent ?? "U"} Velocity`
          : `EGMS ${dataset.level} LOS Velocity`,
        unit: "mm/yr",
        min: -maxAbsVelocityMmYr,
        max: maxAbsVelocityMmYr,
        minLabel: `${-maxAbsVelocityMmYr} mm/yr`,
        maxLabel: `+${maxAbsVelocityMmYr} mm/yr`,
        zeroAnchored: true,
        palette,
        gradientCss: getCrameriLegendGradient(colormapId, 50),
        note: EGMS_ATTRIBUTION,
      },
    },
    provenance: {
      datasetId: sourceMode === "community_preview" ? "egms-community-preview" : "clms-egms",
      sceneId: dataset.tileId ?? dataset.id,
      ...(cleanFilePath ? { filePath: cleanFilePath } : {}),
      ...(dataset.sourceUrl ? { sourceUrl: dataset.sourceUrl } : {}),
      fileFormat: "insar",
      operation: `egms_${dataset.level.toLowerCase()}_deck`,
    },
    payload: {
      renderKind: "deck_overlay",
      deckLayerId,
      deckLayerType,
      deckProps,
    },
    metadata: {
      egms: true,
      ephemeral,
      sourceMode,
      provenanceSource,
      isCommunityPreview: sourceMode === "community_preview",
      provenance: provenanceLabel,
      attribution: EGMS_ATTRIBUTION,
      exportAttributionHint: EGMS_ATTRIBUTION,
      level: dataset.level,
      release: dataset.release,
      productKind: isGrid ? "grid_100m" : "measurement_points",
      ...(isGrid && dataset.orthoComponent ? { orthoComponent: dataset.orthoComponent } : {}),
      ...(isGrid && cellSizeMeters ? { cellSizeMeters } : {}),
      ...(!isGrid && dataset.direction ? { direction: dataset.direction } : {}),
      ...(!isGrid && dataset.swath ? { swath: dataset.swath } : {}),
      ...(!isGrid && typeof dataset.relativeOrbit === "number"
        ? { relativeOrbit: dataset.relativeOrbit }
        : {}),
      colormapId,
      zeroAnchored: true,
      maxAbsVelocityMmYr,
      temporalCoherenceMin,
      totalInputCount,
      keptCount,
      filteredOutLowCoherence,
      filteredOutInvalidValue,
    },
    createdAt: options?.createdAt ?? now,
    updatedAt: now,
  };
}

/**
 * Convenience helper to upsert an EGMS Deck.gl overlay directly into the
 * canonical `unifiedMapLayerStore` for a given workspace.
 */
export function upsertEgmsDeckLayer(
  store: UnifiedMapLayerStore,
  workspaceId: MapWorkspaceId,
  dataset: EgmsDatasetPayload,
  options?: EgmsDeckLayerOptions,
  upsertOptions?: UpsertLayerOptions,
): UnifiedMapLayer {
  const input = buildEgmsDeckLayerInput(dataset, options);
  return store.upsertLayer(workspaceId, input, upsertOptions);
}
