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
  polarizationMode: string;
  memberIds: string[];
  canonicalMosaicFilename: string;
  canSeamlessMosaic: boolean;
  canonicalConcatFilename: string;
  canAlongTrackConcat: boolean;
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
  const base = (raw.split(/[/\\]/).pop() ?? raw).trim();
  const withoutExt = base.replace(/\.(h5|H5)$/, "");
  return withoutExt.replace(/(_MOSAIC_SUBSET|_CONCAT_SUBSET|_SUBSET)$/, "");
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

export function groupSamePassAdjacentFrames(
  granuleIds: readonly string[],
): NisarAdjacentFrameGroup[] {
  const buckets = new Map<
    string,
    {
      meta: {
        band: "L" | "S";
        productLevel: string;
        cycle: number;
        secondaryCycle: number | null;
        track: number;
        direction: "A" | "D";
        passDate: string;
        secondaryPassDate: string | null;
        polarizationMode: string;
      };
      frames: Map<number, { id: string; tokens: ParsedNisarGranuleTokens }>;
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
          polarizationMode: tokens.polarizationMode,
        },
        frames: new Map(),
      };
      buckets.set(key, bucket);
    }
    if (!bucket.frames.has(tokens.frame)) {
      bucket.frames.set(tokens.frame, { id, tokens });
    }
  }

  const groups: NisarAdjacentFrameGroup[] = [];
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
      const groupId =
        bucket.meta.secondaryCycle !== null && bucket.meta.secondaryPassDate
          ? `${bandDir}_${bucket.meta.productLevel}_C${pad(bucket.meta.cycle)}-${pad(bucket.meta.secondaryCycle)}_T${pad(bucket.meta.track)}_${bucket.meta.direction}_${frameSpanToken}_${bucket.meta.passDate}_${bucket.meta.secondaryPassDate}`
          : `${bandDir}_${bucket.meta.productLevel}_C${pad(bucket.meta.cycle)}_T${pad(bucket.meta.track)}_${bucket.meta.direction}_${frameSpanToken}_${bucket.meta.passDate}`;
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
        polarizationMode: bucket.meta.polarizationMode,
        memberIds,
        canonicalMosaicFilename: canonicalNisarMosaicFilename(lead.id, frames),
        canSeamlessMosaic: lead.tokens.productClass === "L2",
        canonicalConcatFilename: canonicalNisarConcatFilename(lead.id, frames),
        canAlongTrackConcat: bucket.meta.productLevel.toUpperCase() === "RSLC",
      });
      run = [];
    };

    for (const item of ordered) {
      if (run.length > 0 && item[0] !== run[run.length - 1][0] + 1) {
        flush();
      }
      run.push(item);
    }
    flush();
  }

  return groups;
}
