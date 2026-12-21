import type {
  TaskCardSummaryDemDeliverables,
  TaskCardSummaryNisarSubset,
  TaskCardSummaryStitchMode,
  TaskCardSummaryStitchOutcome,
  TaskCardSummaryStitchStatus,
  TaskCardSummaryV1,
  TaskCardSummaryValueList,
} from "./generated/v3-contracts.ts";

function asRecord(value: unknown): Record<string, unknown> | null {
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

function hasExactKeys(rec: Record<string, unknown>, allowed: readonly string[]): boolean {
  const keys = Object.keys(rec);
  return keys.length === allowed.length && allowed.every((k) => Object.prototype.hasOwnProperty.call(rec, k));
}

function codePointLength(value: string): number {
  return Array.from(value).length;
}

function asNonNegInt(value: unknown): number | null {
  return typeof value === "number" && Number.isInteger(value) && value >= 0 ? value : null;
}

function parseValueList(raw: unknown): TaskCardSummaryValueList | null {
  const rec = asRecord(raw);
  if (!rec || !hasExactKeys(rec, ["values", "total_unique_count"])) return null;
  if (!Array.isArray(rec.values) || rec.values.length > 16) return null;
  const values: string[] = [];
  for (const item of rec.values) {
    if (typeof item !== "string" || item.length === 0 || codePointLength(item) > 96) return null;
    values.push(item);
  }
  const totalUnique = asNonNegInt(rec.total_unique_count);
  if (totalUnique === null) return null;
  return { values, total_unique_count: totalUnique };
}

function hasOnlyAllowedKeys(rec: Record<string, unknown>, allowed: readonly string[]): boolean {
  const allowedSet = new Set(allowed);
  return Object.keys(rec).every((k) => allowedSet.has(k));
}

function parseNisarSubset(raw: unknown): TaskCardSummaryNisarSubset | null | undefined {
  if (raw === null || raw === undefined) return null;
  const rec = asRecord(raw);
  if (!rec || !hasOnlyAllowedKeys(rec, ["frequencies", "polarizations", "layers"])) return undefined;
  const frequencies = rec.frequencies == null ? null : parseValueList(rec.frequencies);
  const polarizations = rec.polarizations == null ? null : parseValueList(rec.polarizations);
  const layers = rec.layers == null ? null : parseValueList(rec.layers);
  if (
    (rec.frequencies != null && !frequencies) ||
    (rec.polarizations != null && !polarizations) ||
    (rec.layers != null && !layers)
  ) {
    return undefined;
  }
  return { frequencies, polarizations, layers };
}

function parseDemDeliverables(raw: unknown): TaskCardSummaryDemDeliverables | null | undefined {
  if (raw === null || raw === undefined) return null;
  const rec = asRecord(raw);
  if (!rec || !hasExactKeys(rec, ["has_raw_dem", "has_ellipsoid_dem", "has_sarscape_dem", "has_geotiff"])) {
    return undefined;
  }
  if (
    typeof rec.has_raw_dem !== "boolean" ||
    typeof rec.has_ellipsoid_dem !== "boolean" ||
    typeof rec.has_sarscape_dem !== "boolean" ||
    typeof rec.has_geotiff !== "boolean"
  ) {
    return undefined;
  }
  return {
    has_raw_dem: rec.has_raw_dem,
    has_ellipsoid_dem: rec.has_ellipsoid_dem,
    has_sarscape_dem: rec.has_sarscape_dem,
    has_geotiff: rec.has_geotiff,
  };
}

function parseStitchOutcome(raw: unknown): TaskCardSummaryStitchOutcome | null | undefined {
  if (raw === null || raw === undefined) return null;
  const rec = asRecord(raw);
  if (
    !rec ||
    !hasExactKeys(rec, [
      "mode",
      "status",
      "has_canonical_output",
      "constituent_frames",
      "frame_span",
      "frame_count",
      "scene_count",
    ])
  ) {
    return undefined;
  }
  if (rec.mode !== "l2_mosaic" && rec.mode !== "rslc_concat" && rec.mode !== "s1_burst_safe") return undefined;
  if (
    rec.status !== "planned" &&
    rec.status !== "stitched" &&
    rec.status !== "fallback_separate" &&
    rec.status !== "mixed"
  ) {
    return undefined;
  }
  if (typeof rec.has_canonical_output !== "boolean") return undefined;
  if (!Array.isArray(rec.constituent_frames) || rec.constituent_frames.length > 16) {
    return undefined;
  }
  const constituentFrames: string[] = [];
  for (const frame of rec.constituent_frames) {
    if (typeof frame !== "string" || frame.length === 0 || codePointLength(frame) > 32) return undefined;
    constituentFrames.push(frame);
  }
  let frameSpan: string | null = null;
  if (rec.frame_span !== null && rec.frame_span !== undefined) {
    if (typeof rec.frame_span !== "string" || codePointLength(rec.frame_span) > 64) return undefined;
    frameSpan = rec.frame_span;
  }
  const frameCount =
    rec.frame_count === null || rec.frame_count === undefined ? null : asNonNegInt(rec.frame_count);
  if (rec.frame_count !== null && rec.frame_count !== undefined && frameCount === null) {
    return undefined;
  }
  const sceneCount =
    rec.scene_count === null || rec.scene_count === undefined ? null : asNonNegInt(rec.scene_count);
  if (rec.scene_count !== null && rec.scene_count !== undefined && sceneCount === null) {
    return undefined;
  }
  return {
    mode: rec.mode as TaskCardSummaryStitchMode,
    status: rec.status as TaskCardSummaryStitchStatus,
    has_canonical_output: rec.has_canonical_output,
    constituent_frames: constituentFrames,
    frame_span: frameSpan,
    frame_count: frameCount,
    scene_count: sceneCount,
  };
}

/**
 * Strictly parses an optional `TaskCardSummaryV1` field.
 * Returns `null` when absent/null, `TaskCardSummaryV1` when valid, or `undefined` when malformed.
 */
export function parseTaskCardSummaryV1(raw: unknown): TaskCardSummaryV1 | null | undefined {
  if (raw === null || raw === undefined) return null;
  const rec = asRecord(raw);
  if (
    !rec ||
    !hasOnlyAllowedKeys(rec, [
      "schema_version",
      "single_scene_name",
      "is_nisar_subset",
      "nisar_bands",
      "nisar_bands_complete",
      "nisar_product_types",
      "nisar_product_types_complete",
      "is_burst_task",
      "burst_logical_count",
      "burst_completed_count",
      "nisar_frequencies",
      "nisar_polarizations",
      "orbit_directions",
      "relative_orbits",
      "nisar_subset",
      "sar_modes",
      "sar_subswaths",
      "sar_polarizations",
      "optical_platforms",
      "optical_bands",
      "optical_has_full_product",
      "optical_is_band_delivery",
      "dem_resolutions",
      "dem_vertical_datum",
      "dem_formats",
      "dem_deliverables",
      "atmo_variables",
      "atmo_utc_times",
      "atmo_formats",
      "atmo_date_count",
      "stitch_outcome",
    ])
  ) {
    return undefined;
  }
  if (rec.schema_version !== 1) return undefined;
  let singleSceneName: string | null = null;
  if (rec.single_scene_name !== null && rec.single_scene_name !== undefined) {
    if (typeof rec.single_scene_name !== "string" || codePointLength(rec.single_scene_name) > 256) {
      return undefined;
    }
    singleSceneName = rec.single_scene_name;
  }
  const optionalBool = (v: unknown): boolean | undefined =>
    v === undefined ? false : typeof v === "boolean" ? v : undefined;
  const isNisarSubset = optionalBool(rec.is_nisar_subset);
  const nisarBandsComplete = optionalBool(rec.nisar_bands_complete);
  const nisarProductTypesComplete = optionalBool(rec.nisar_product_types_complete);
  const isBurstTask = optionalBool(rec.is_burst_task);
  const burstLogicalCount =
    rec.burst_logical_count === null || rec.burst_logical_count === undefined
      ? null
      : asNonNegInt(rec.burst_logical_count);
  const burstCompletedCount =
    rec.burst_completed_count === null || rec.burst_completed_count === undefined
      ? null
      : asNonNegInt(rec.burst_completed_count);
  const opticalHasFullProduct = optionalBool(rec.optical_has_full_product);
  const opticalIsBandDelivery = optionalBool(rec.optical_is_band_delivery);
  if (
    isNisarSubset === undefined ||
    nisarBandsComplete === undefined ||
    nisarProductTypesComplete === undefined ||
    isBurstTask === undefined ||
    (rec.burst_logical_count !== null &&
      rec.burst_logical_count !== undefined &&
      burstLogicalCount === null) ||
    (rec.burst_completed_count !== null &&
      rec.burst_completed_count !== undefined &&
      burstCompletedCount === null) ||
    opticalHasFullProduct === undefined ||
    opticalIsBandDelivery === undefined
  ) {
    return undefined;
  }

  const parseOptList = (v: unknown): TaskCardSummaryValueList | null | undefined => {
    if (v === null || v === undefined) return null;
    return parseValueList(v) ?? undefined;
  };
  const nisarBands = parseOptList(rec.nisar_bands);
  const nisarProductTypes = parseOptList(rec.nisar_product_types);
  const nisarFrequencies = parseOptList(rec.nisar_frequencies);
  const nisarPolarizations = parseOptList(rec.nisar_polarizations);
  const orbitDirections = parseOptList(rec.orbit_directions);
  const relativeOrbits = parseOptList(rec.relative_orbits);
  const nisarSubset = parseNisarSubset(rec.nisar_subset);
  const sarModes = parseOptList(rec.sar_modes);
  const sarSubswaths = parseOptList(rec.sar_subswaths);
  const sarPolarizations = parseOptList(rec.sar_polarizations);
  const opticalPlatforms = parseOptList(rec.optical_platforms);
  const opticalBands = parseOptList(rec.optical_bands);
  const demResolutions = parseOptList(rec.dem_resolutions);
  const demFormats = parseOptList(rec.dem_formats);
  const demDeliverables = parseDemDeliverables(rec.dem_deliverables);
  const atmoVariables = parseOptList(rec.atmo_variables);
  const atmoUtcTimes = parseOptList(rec.atmo_utc_times);
  const atmoFormats = parseOptList(rec.atmo_formats);
  const atmoDateCount = rec.atmo_date_count === undefined ? 0 : asNonNegInt(rec.atmo_date_count);
  const stitchOutcome = parseStitchOutcome(rec.stitch_outcome);

  if (
    nisarBands === undefined ||
    nisarProductTypes === undefined ||
    nisarFrequencies === undefined ||
    nisarPolarizations === undefined ||
    orbitDirections === undefined ||
    relativeOrbits === undefined ||
    nisarSubset === undefined ||
    sarModes === undefined ||
    sarSubswaths === undefined ||
    sarPolarizations === undefined ||
    opticalPlatforms === undefined ||
    opticalBands === undefined ||
    demResolutions === undefined ||
    demFormats === undefined ||
    demDeliverables === undefined ||
    atmoVariables === undefined ||
    atmoUtcTimes === undefined ||
    atmoFormats === undefined ||
    atmoDateCount === null ||
    stitchOutcome === undefined
  ) {
    return undefined;
  }

  let demVerticalDatum: string | null = null;
  if (rec.dem_vertical_datum !== null && rec.dem_vertical_datum !== undefined) {
    if (typeof rec.dem_vertical_datum !== "string" || codePointLength(rec.dem_vertical_datum) > 64) {
      return undefined;
    }
    demVerticalDatum = rec.dem_vertical_datum;
  }

  return {
    schema_version: 1,
    single_scene_name: singleSceneName,
    is_nisar_subset: isNisarSubset,
    nisar_bands: nisarBands,
    nisar_bands_complete: nisarBandsComplete,
    nisar_product_types: nisarProductTypes,
    nisar_product_types_complete: nisarProductTypesComplete,
    is_burst_task: isBurstTask,
    burst_logical_count: burstLogicalCount,
    burst_completed_count: burstCompletedCount,
    nisar_frequencies: nisarFrequencies,
    nisar_polarizations: nisarPolarizations,
    orbit_directions: orbitDirections,
    relative_orbits: relativeOrbits,
    nisar_subset: nisarSubset,
    sar_modes: sarModes,
    sar_subswaths: sarSubswaths,
    sar_polarizations: sarPolarizations,
    optical_platforms: opticalPlatforms,
    optical_bands: opticalBands,
    optical_has_full_product: opticalHasFullProduct,
    optical_is_band_delivery: opticalIsBandDelivery,
    dem_resolutions: demResolutions,
    dem_vertical_datum: demVerticalDatum,
    dem_formats: demFormats,
    dem_deliverables: demDeliverables,
    atmo_variables: atmoVariables,
    atmo_utc_times: atmoUtcTimes,
    atmo_formats: atmoFormats,
    atmo_date_count: atmoDateCount,
    stitch_outcome: stitchOutcome,
  };
}
