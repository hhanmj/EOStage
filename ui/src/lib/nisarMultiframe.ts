/**
 * Client-side NISAR same-pass adjacent-frame detection and grouping helper.
 *
 * Mirrors `crates/insar-core/src/nisar_multiframe.rs` for immediate UI feedback
 * inside `NisarMultiLevelSubsetModal`. Authoritative grouping, mosaic naming, and
 * geogrid integrity checks remain owned by Rust (`insar-core` / `insar-download`).
 */

export type NisarProductClass = "L1" | "L2";

export interface ParsedNisarGranuleTokens {
  rawId: string;
  cleanStem: string;
  band: "L" | "S";
  productLevel: string;
  productClass: NisarProductClass;
  cycle: number;
  secondaryCycle: number | null;
  track: number;
  direction: "A" | "D";
  frame: number;
  rawFrameToken: string;
  frameTokenIndex: number;
  bandwidthOrMode: string | null;
  polarizationMode: string;
  startUtc: string;
  endUtc: string | null;
  passDate: string;
  secondaryPassDate: string | null;
  crid: string | null;
  isBhoonidhiSBand: boolean;
}

export interface NisarAdjacentFrameGroup {
  groupId: string;
  band: "L" | "S";
  productLevel: string;
  productClass: NisarProductClass;
  cycle: number;
  secondaryCycle: number | null;
  track: number;
  direction: "A" | "D";
  frames: number[];
  frameSpanToken: string;
  passDate: string;
  secondaryPassDate: string | null;
  bandwidthOrMode: string | null;
  polarizationMode: string;
  memberIds: string[];
  canonicalMosaicFilename: string;
  canSeamlessMosaic: boolean;
  canonicalConcatFilename: string;
  canAlongTrackConcat: boolean;
}

export interface NisarAmbiguousFrameSlot {
  band: "L" | "S";
  productLevel: string;
  cycle: number;
  secondaryCycle: number | null;
  track: number;
  direction: "A" | "D";
  passDate: string;
  secondaryPassDate: string | null;
  bandwidthOrMode: string | null;
  polarizationMode: string;
  frame: number;
  conflictingIds: string[];
}

export interface NisarSceneIdSource {
  scene_id?: string | null;
  product_id?: string | null;
  file_name?: string | null;
  native_metadata?: Record<string, unknown> | null;
  assets?: ReadonlyArray<{ file_name?: string | null; url?: string | null }> | null;
}

const L1_LEVELS = new Set(["RSLC", "RIFG", "RUNW", "ROFF"]);
const L2_LEVELS = new Set(["GSLC", "GCOV", "GUNW", "GOFF"]);
const PAIR_LEVELS = new Set(["GUNW", "GOFF", "RIFG", "RUNW", "ROFF"]);

function isAsciiDigits(token: string): boolean {
  return token.length > 0 && /^[0-9]+$/.test(token);
}

function isNisarUtcToken(token: string): boolean {
  return /^[0-9]{8}T[0-9]{6}$/.test(token);
}

function isCridToken(token: string): boolean {
  return /^[PRT][0-9]{3,}$/.test(token);
}

function stripNisarStem(raw: string): string {
  // Strip URL query strings and fragments BEFORE splitting on path separators
  // so `?token=...` or `?id=...` parameters are never parsed or leaked.
  const withoutQuery = raw.split(/[?#]/, 1)[0].trim();
  const base = (withoutQuery.split(/[/\\]/).pop() ?? withoutQuery).trim();
  let unwrapped = base;
  const matchIdx = base.toUpperCase().indexOf("NISAR_");
  if (matchIdx >= 0) {
    const boundaryOk = matchIdx === 0 || !/[A-Za-z0-9]/.test(base[matchIdx - 1]);
    if (boundaryOk) {
      unwrapped = base.slice(matchIdx);
    }
  }
  const withoutExt = unwrapped.replace(/\.(h5|H5|zip|ZIP)$/, "");
  return withoutExt.replace(
    /(_MOSAIC_SUBSET|_CONCAT_SUBSET|_MOSAIC|_CONCAT|_SUBSET)$/,
    "",
  );
}

/**
 * Normalizes a raw granule ID, file path, or provider-wrapped ID (for example
 * `bhoonidhi:NISAR_S1_...` or `isro.nrsc.bhoonidhi/NISAR_S1_...`) into the
 * bare canonical NISAR stem, stripping any URL query/fragment first.
 */
export function normalizeCanonicalNisarId(raw: string): string {
  return stripNisarStem(raw);
}

function asNonEmptyString(value: unknown): string | null {
  return typeof value === "string" && value.trim().length > 0 ? value.trim() : null;
}

function asRecord(value: unknown): Record<string, unknown> | null {
  return typeof value === "object" && value !== null && !Array.isArray(value)
    ? value as Record<string, unknown>
    : null;
}

/**
 * Returns the validated canonical NISAR granule stem (query/fragment stripped
 * and verified against `parseNisarGranuleTokens`), or `null` if no candidate
 * contains a valid NISAR granule identifier.
 */
export function extractValidatedCanonicalNisarId(
  scene: NisarSceneIdSource | null | undefined,
): string | null {
  if (!scene) return null;
  const native = asRecord(scene.native_metadata);
  const props = asRecord(native?.properties);
  const candidates: Array<string | null> = [
    asNonEmptyString(scene.scene_id),
    asNonEmptyString(scene.product_id),
    asNonEmptyString(scene.file_name),
    asNonEmptyString(native?.provider_product_id),
    asNonEmptyString(native?.granule_id),
    asNonEmptyString(native?.scene_id),
    asNonEmptyString(native?.product_id),
    asNonEmptyString(props?.ID),
    asNonEmptyString(props?.id),
    asNonEmptyString(props?.Scene_Identifier),
    asNonEmptyString(props?.scene_identifier),
    asNonEmptyString(props?.provider_product_id),
  ];
  if (Array.isArray(scene.assets)) {
    for (const asset of scene.assets) {
      candidates.push(asNonEmptyString(asset?.file_name));
      candidates.push(asNonEmptyString(asset?.url));
    }
  }
  for (const cand of candidates) {
    if (!cand) continue;
    const normalized = normalizeCanonicalNisarId(cand);
    if (parseNisarGranuleTokens(normalized)) {
      return normalized;
    }
  }
  return null;
}

/**
 * Resolves the canonical NISAR granule ID from a SceneRow-like object before
 * adjacent-frame detection so Bhoonidhi S-Band items with provider wrapper IDs
 * or metadata-nested canonical identifiers still surface stitch/concat controls.
 */
export function resolveCanonicalNisarGranuleId(
  scene: NisarSceneIdSource | null | undefined,
): string {
  if (!scene) return "";
  return extractValidatedCanonicalNisarId(scene)
    ?? asNonEmptyString(scene.scene_id)
    ?? asNonEmptyString(scene.product_id)
    ?? "";
}

function productClassFromLevel(level: string): NisarProductClass | null {
  const up = level.trim().toUpperCase();
  if (L1_LEVELS.has(up)) return "L1";
  if (L2_LEVELS.has(up)) return "L2";
  return null;
}

export function formatNisarFrameSpanToken(frames: readonly number[]): string {
  if (frames.length === 0) return "F000";
  const pad = (n: number) => String(n).padStart(3, "0");
  if (frames.length === 1) return `F${pad(frames[0])}`;
  return `F${pad(frames[0])}-${pad(frames[frames.length - 1])}`;
}

export function parseNisarGranuleTokens(rawId: string): ParsedNisarGranuleTokens | null {
  const cleanStem = stripNisarStem(rawId);
  if (/[\s?#&=]/.test(cleanStem)) {
    return null;
  }
  const tokens = cleanStem.split("_");
  if (tokens.length < 8 || tokens[0].toUpperCase() !== "NISAR") {
    return null;
  }

  const bandLevel = tokens[1].toUpperCase();
  let band: "L" | "S";
  let fallbackClass: NisarProductClass | null = null;
  if (bandLevel === "L1") {
    band = "L";
    fallbackClass = "L1";
  } else if (bandLevel === "L2") {
    band = "L";
    fallbackClass = "L2";
  } else if (bandLevel === "S1") {
    band = "S";
    fallbackClass = "L1";
  } else if (bandLevel === "S2") {
    band = "S";
    fallbackClass = "L2";
  } else {
    return null;
  }

  if (!/^[A-Za-z]{2}$/.test(tokens[2])) return null;
  const productLevel = tokens[3].toUpperCase();
  const productClass = productClassFromLevel(productLevel) ?? fallbackClass;
  if (!productClass) return null;

  if (!isAsciiDigits(tokens[4]) || !isAsciiDigits(tokens[5]) || !isAsciiDigits(tokens[7])) {
    return null;
  }
  const cycle = Number.parseInt(tokens[4], 10);
  const track = Number.parseInt(tokens[5], 10);
  const dirUpper = tokens[6].toUpperCase();
  if (dirUpper !== "A" && dirUpper !== "D") return null;
  const direction = dirUpper;
  const frame = Number.parseInt(tokens[7], 10);
  const rawFrameToken = tokens[7];
  const frameTokenIndex = 7;

  let cursor = 8;
  let secondaryCycle: number | null = null;
  if (
    PAIR_LEVELS.has(productLevel) &&
    cursor < tokens.length &&
    tokens[cursor].length === 3 &&
    isAsciiDigits(tokens[cursor])
  ) {
    secondaryCycle = Number.parseInt(tokens[cursor], 10);
    cursor += 1;
  }

  let bandwidthOrMode: string | null = null;
  if (cursor < tokens.length && tokens[cursor].length === 4 && isAsciiDigits(tokens[cursor])) {
    bandwidthOrMode = tokens[cursor];
    cursor += 1;
  }

  let polarizationMode = "";
  if (cursor < tokens.length && /^[A-Za-z]{2,4}$/.test(tokens[cursor])) {
    polarizationMode = tokens[cursor].toUpperCase();
    cursor += 1;
  }

  const timestamps: string[] = [];
  let crid: string | null = null;
  let centerIsIsro = false;
  for (let i = cursor; i < tokens.length; i += 1) {
    const tok = tokens[i];
    if (isNisarUtcToken(tok)) {
      timestamps.push(tok);
    } else if (!crid && isCridToken(tok)) {
      crid = tok.toUpperCase();
    } else if (tok.toUpperCase() === "I" && crid) {
      centerIsIsro = true;
    }
  }

  if (timestamps.length === 0) return null;
  const startUtc = timestamps[0];
  const passDate = startUtc.slice(0, 8);
  const endUtc = timestamps.length >= 2 ? timestamps[1] : null;
  const secondaryPassDate = timestamps.length >= 3 ? timestamps[2].slice(0, 8) : null;

  return {
    rawId,
    cleanStem,
    band,
    productLevel,
    productClass,
    cycle,
    secondaryCycle,
    track,
    direction,
    frame,
    rawFrameToken,
    frameTokenIndex,
    bandwidthOrMode,
    polarizationMode,
    startUtc,
    endUtc,
    passDate,
    secondaryPassDate,
    crid,
    isBhoonidhiSBand: band === "S" || centerIsIsro,
  };
}

export function canonicalNisarMosaicFilename(
  leadGranuleId: string,
  frames: readonly number[],
): string {
  const span = formatNisarFrameSpanToken(frames);
  const parsed = parseNisarGranuleTokens(leadGranuleId);
  if (parsed) {
    const parts = parsed.cleanStem.split("_");
    if (parsed.frameTokenIndex < parts.length) {
      parts[parsed.frameTokenIndex] = span;
    }
    return `${parts.join("_")}_MOSAIC_SUBSET.h5`;
  }
  return `${stripNisarStem(leadGranuleId)}_${span}_MOSAIC_SUBSET.h5`;
}

export function canonicalNisarConcatFilename(
  leadGranuleId: string,
  frames: readonly number[],
): string {
  const span = formatNisarFrameSpanToken(frames);
  const parsed = parseNisarGranuleTokens(leadGranuleId);
  if (parsed) {
    const parts = parsed.cleanStem.split("_");
    if (parsed.frameTokenIndex < parts.length) {
      parts[parsed.frameTokenIndex] = span;
    }
    return `${parts.join("_")}_CONCAT_SUBSET.h5`;
  }
  return `${stripNisarStem(leadGranuleId)}_${span}_CONCAT_SUBSET.h5`;
}

type FrameSlotState =
  | { kind: "unique"; id: string; tokens: ParsedNisarGranuleTokens }
  | { kind: "ambiguous"; conflictingIds: string[] };

interface PassBucketMeta {
  band: "L" | "S";
  productLevel: string;
  cycle: number;
  secondaryCycle: number | null;
  track: number;
  direction: "A" | "D";
  passDate: string;
  secondaryPassDate: string | null;
  bandwidthOrMode: string | null;
  polarizationMode: string;
}

function collectPassBuckets(
  granuleIds: readonly string[],
): Map<string, { meta: PassBucketMeta; frames: Map<number, FrameSlotState> }> {
  const buckets = new Map<
    string,
    {
      meta: PassBucketMeta;
      frames: Map<number, FrameSlotState>;
    }
  >();

  for (const id of granuleIds) {
    const tokens = parseNisarGranuleTokens(id);
    if (!tokens) continue;
    const key = [
      tokens.band,
      tokens.productLevel,
      tokens.cycle,
      tokens.secondaryCycle ?? "",
      tokens.track,
      tokens.direction,
      tokens.passDate,
      tokens.secondaryPassDate ?? "",
      tokens.bandwidthOrMode ?? "",
      tokens.polarizationMode,
    ].join("|");
    let bucket = buckets.get(key);
    if (!bucket) {
      bucket = {
        meta: {
          band: tokens.band,
          productLevel: tokens.productLevel,
          cycle: tokens.cycle,
          secondaryCycle: tokens.secondaryCycle,
          track: tokens.track,
          direction: tokens.direction,
          passDate: tokens.passDate,
          secondaryPassDate: tokens.secondaryPassDate,
          bandwidthOrMode: tokens.bandwidthOrMode,
          polarizationMode: tokens.polarizationMode,
        },
        frames: new Map(),
      };
      buckets.set(key, bucket);
    }
    const existing = bucket.frames.get(tokens.frame);
    if (!existing) {
      bucket.frames.set(tokens.frame, { kind: "unique", id, tokens });
    } else if (existing.kind === "unique") {
      if (existing.tokens.cleanStem.toUpperCase() === tokens.cleanStem.toUpperCase()) {
        // Exact duplicate reference to the same granule stem; deduplicate idempotently.
        continue;
      }
      const conflicts = Array.from(new Set([existing.id, id])).sort();
      bucket.frames.set(tokens.frame, { kind: "ambiguous", conflictingIds: conflicts });
    } else if (!existing.conflictingIds.includes(id)) {
      existing.conflictingIds = [...existing.conflictingIds, id].sort();
    }
  }

  return buckets;
}

export function findAmbiguousNisarFrameSlots(
  granuleIds: readonly string[],
): NisarAmbiguousFrameSlot[] {
  const buckets = collectPassBuckets(granuleIds);
  const ambiguous: NisarAmbiguousFrameSlot[] = [];
  for (const key of Array.from(buckets.keys()).sort()) {
    const bucket = buckets.get(key)!;
    const ordered = Array.from(bucket.frames.entries()).sort((a, b) => a[0] - b[0]);
    for (const [frame, state] of ordered) {
      if (state.kind === "ambiguous") {
        ambiguous.push({
          ...bucket.meta,
          frame,
          conflictingIds: state.conflictingIds,
        });
      }
    }
  }
  return ambiguous;
}

export function groupSamePassAdjacentFramesWithAmbiguities(
  granuleIds: readonly string[],
): { groups: NisarAdjacentFrameGroup[]; ambiguousSlots: NisarAmbiguousFrameSlot[] } {
  const buckets = collectPassBuckets(granuleIds);
  const groups: NisarAdjacentFrameGroup[] = [];
  const ambiguousSlots: NisarAmbiguousFrameSlot[] = [];
  const sortedKeys = Array.from(buckets.keys()).sort();
  for (const key of sortedKeys) {
    const bucket = buckets.get(key)!;
    const ordered = Array.from(bucket.frames.entries()).sort((a, b) => a[0] - b[0]);
    let run: Array<[number, { id: string; tokens: ParsedNisarGranuleTokens }]> = [];

    const flush = () => {
      if (run.length < 2) {
        run = [];
        return;
      }
      const frames = run.map(([f]) => f);
      const frameSpanToken = formatNisarFrameSpanToken(frames);
      const memberIds = run.map(([, v]) => v.id);
      const lead = run[0][1];
      const bandDir = bucket.meta.band === "S" ? "SSAR" : "LSAR";
      const pad = (n: number) => String(n).padStart(3, "0");
      const bwSuffix = bucket.meta.bandwidthOrMode ? `_BW${bucket.meta.bandwidthOrMode}` : "";
      const groupId =
        bucket.meta.secondaryCycle !== null && bucket.meta.secondaryPassDate
          ? `${bandDir}_${bucket.meta.productLevel}_C${pad(bucket.meta.cycle)}-${pad(bucket.meta.secondaryCycle)}_T${pad(bucket.meta.track)}_${bucket.meta.direction}_${frameSpanToken}_${bucket.meta.passDate}_${bucket.meta.secondaryPassDate}${bwSuffix}`
          : `${bandDir}_${bucket.meta.productLevel}_C${pad(bucket.meta.cycle)}_T${pad(bucket.meta.track)}_${bucket.meta.direction}_${frameSpanToken}_${bucket.meta.passDate}${bwSuffix}`;
      groups.push({
        groupId,
        band: bucket.meta.band,
        productLevel: bucket.meta.productLevel,
        productClass: lead.tokens.productClass,
        cycle: bucket.meta.cycle,
        secondaryCycle: bucket.meta.secondaryCycle,
        track: bucket.meta.track,
        direction: bucket.meta.direction,
        frames,
        frameSpanToken,
        passDate: bucket.meta.passDate,
        secondaryPassDate: bucket.meta.secondaryPassDate,
        bandwidthOrMode: bucket.meta.bandwidthOrMode,
        polarizationMode: bucket.meta.polarizationMode,
        memberIds,
        canonicalMosaicFilename: canonicalNisarMosaicFilename(lead.id, frames),
        canSeamlessMosaic: lead.tokens.productClass === "L2",
        canonicalConcatFilename: canonicalNisarConcatFilename(lead.id, frames),
        canAlongTrackConcat: bucket.meta.productLevel.toUpperCase() === "RSLC",
      });
      run = [];
    };

    for (const [frame, state] of ordered) {
      if (state.kind === "ambiguous") {
        // Explicitly reject ambiguous duplicate slots and break any adjacent run.
        flush();
        ambiguousSlots.push({
          ...bucket.meta,
          frame,
          conflictingIds: state.conflictingIds,
        });
        continue;
      }
      if (run.length > 0 && frame !== run[run.length - 1][0] + 1) {
        flush();
      }
      run.push([frame, { id: state.id, tokens: state.tokens }]);
    }
    flush();
  }

  return { groups, ambiguousSlots };
}

export function groupSamePassAdjacentFrames(
  granuleIds: readonly string[],
): NisarAdjacentFrameGroup[] {
  return groupSamePassAdjacentFramesWithAmbiguities(granuleIds).groups;
}
