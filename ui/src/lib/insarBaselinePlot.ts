import type { SceneRow } from "./bridge.ts";
import type {
  Hyp3Candidate,
  Hyp3CandidatePair,
  Hyp3MultiBurstPair,
  Hyp3TrackedJob,
} from "../shell/api/hyp3.ts";

export interface BaselineInputPair {
  id: string;
  refId: string;
  secId: string;
  temporalDays: number | null;
  perpBaselineDiffM?: number | null;
  underlyingPairIds?: string[];
}

export interface BaselineExcludedInputPair extends BaselineInputPair {
  status: "filtered_temporal" | "filtered_bperp" | "filtered_coherence" | "excluded_manual";
}

export interface BaselineNetworkNode {
  id: string;
  label: string;
  dateKey: string;
  acquisitionDatetime: string;
  epochMs: number;
  groupKey: string;
  groupLabel: string;
  bperpM: number | null;
  laneIndex: number;
  x: number;
  y: number;
  degree: number;
  isolated: boolean;
  isReference: boolean;
  componentIndex: number;
}

export interface BaselineNetworkEdge {
  id: string;
  sourceId: string;
  targetId: string;
  x1: number;
  y1: number;
  x2: number;
  y2: number;
  cx: number;
  cy: number;
  pathD: string;
  temporalDays: number | null;
  perpBaselineDiffM: number | null;
  coherence: number | null;
  status: "selected" | "filtered_temporal" | "filtered_bperp" | "filtered_coherence" | "excluded_manual";
  color: string;
  strokeWidth: number;
  dashed: boolean;
  underlyingPairIds: string[];
}

export interface BaselineAxisTick {
  value: number;
  pos: number;
  label: string;
}

export interface InsarTrackStack {
  stackKey: string;
  label: string;
  kind: "burst" | "slc";
  relativeOrbit: number | null;
  orbitDirection: string;
  polarization: string;
  dates: string[];
  dateCount: number;
  burstCount: number;
  candidates: Hyp3Candidate[];
  candidatesByDate: Record<string, Hyp3Candidate[]>;
  representativeGranuleByDate: Record<string, string>;
  granulesByDate: Record<string, string[]>;
  defaultReferenceDate: string;
}

export interface InsarBaselineNetwork {
  svgWidth: number;
  svgHeight: number;
  plotBox: {
    left: number;
    right: number;
    top: number;
    bottom: number;
    width: number;
    height: number;
  };
  yMode: "bperp_m" | "temporal_only";
  yMin: number;
  yMax: number;
  zeroLineY: number | null;
  referenceNodeId: string | null;
  colorMode: "monochrome" | "coherence";
  lineColor: string;
  coherenceThreshold: number | null;
  colorRange: { min: number; max: number };
  colorStops: Array<{ offset: number; color: string; label: string }>;
  nodes: BaselineNetworkNode[];
  edges: BaselineNetworkEdge[];
  includedCount: number;
  filteredTemporalCount: number;
  filteredBperpCount: number;
  filteredCoherenceCount: number;
  excludedManualCount: number;
  componentCount: number;
  components: string[][];
  isConnected: boolean;
  isolatedNodeIds: string[];
  spanDays: number | null;
  minTemporalDays: number | null;
  maxTemporalDays: number | null;
  meanTemporalDays: number | null;
  minBperpM: number | null;
  maxBperpM: number | null;
  minAbsPairBperpM: number | null;
  maxAbsPairBperpM: number | null;
  hasSignedPairBperp?: boolean;
  xTicks: BaselineAxisTick[];
  yTicks: BaselineAxisTick[];
  minorYTicks: number[];
}

export const BASELINE_SVG_WIDTH = 760;
export const BASELINE_SVG_HEIGHT = 420;
export const BASELINE_PLOT_BOX = {
  left: 74,
  right: 636,
  top: 76,
  bottom: 332,
  width: 636 - 74,
  height: 332 - 76,
} as const;

export const BASELINE_PLOT_PALETTE = {
  ink: "#202b33",
  muted: "#536575",
  teal: "#007872",
  blue: "#296f88",
  rust: "#ae4d2b",
  line: "#d4dce0",
  dropped: "#b8c2c8",
  coherenceStops: ["#d89b72", "#e8d29c", "#8bc4b5", "#24847e", "#10475c"] as const,
} as const;

const COHERENCE_RAMP: Array<[number, [number, number, number]]> = [
  [0.0, [216, 155, 114]],  // #d89b72
  [0.25, [232, 210, 156]], // #e8d29c
  [0.5, [139, 196, 181]],  // #8bc4b5
  [0.75, [36, 132, 126]],  // #24847e
  [1.0, [16, 71, 92]],     // #10475c
];

function lerpColorRamp(
  t: number,
  ramp: Array<[number, [number, number, number]]>
): string {
  const clamped = Math.max(0, Math.min(1, Number.isFinite(t) ? t : 0));
  for (let i = 0; i < ramp.length - 1; i += 1) {
    const [t0, c0] = ramp[i];
    const [t1, c1] = ramp[i + 1];
    if (clamped >= t0 && clamped <= t1) {
      const span = t1 - t0 || 1;
      const u = (clamped - t0) / span;
      const r = Math.round(c0[0] + (c1[0] - c0[0]) * u);
      const g = Math.round(c0[1] + (c1[1] - c0[1]) * u);
      const b = Math.round(c0[2] + (c1[2] - c0[2]) * u);
      return `#${r.toString(16).padStart(2, "0")}${g.toString(16).padStart(2, "0")}${b.toString(16).padStart(2, "0")}`;
    }
  }
  const last = ramp[ramp.length - 1][1];
  return `#${last[0].toString(16).padStart(2, "0")}${last[1].toString(16).padStart(2, "0")}${last[2].toString(16).padStart(2, "0")}`;
}

export const COHERENCE_VMIN = 0.2;
export const COHERENCE_VMAX = 0.95;

export function lerpCoherenceColor(coh: number): string {
  const norm = (coh - COHERENCE_VMIN) / (COHERENCE_VMAX - COHERENCE_VMIN);
  return lerpColorRamp(norm, COHERENCE_RAMP);
}

const MAX_COHERENCE_TEXT_CHARS = 10_000_000;
const MAX_COHERENCE_TEXT_LINES = 50_000;

function normalizeCoherenceDateToken(raw: string): string | null {
  const digits = raw.replace(/[^0-9]/g, "");
  if (digits.length < 8) return null;
  const y = digits.slice(0, 4);
  const m = digits.slice(4, 6);
  const d = digits.slice(6, 8);
  const month = Number(m);
  const day = Number(d);
  if (month < 1 || month > 12 || day < 1 || day > 31) return null;
  return `${y}-${m}-${d}`;
}

export function canonicalCoherencePairKey(dateA: string, dateB: string): string | null {
  const a = normalizeCoherenceDateToken(dateA);
  const b = normalizeCoherenceDateToken(dateB);
  if (!a || !b || a === b) return null;
  return a <= b ? `${a}::${b}` : `${b}::${a}`;
}

/**
 * Parse a 3-column spatial coherence text file (`YYYYMMDD YYYYMMDD mean_coherence`).
 * Ignores `#` comments and blank lines cleanly while bounding size and line count.
 */
export function parseCoherenceTableText(text: string): {
  table: Record<string, number>;
  count: number;
  skipped: number;
} {
  if (text.length > MAX_COHERENCE_TEXT_CHARS) {
    throw new Error("Coherence table exceeds 10 MB safety limit.");
  }
  const lines = text.split(/\r?\n/);
  if (lines.length > MAX_COHERENCE_TEXT_LINES) {
    throw new Error("Coherence table exceeds 50,000 line safety limit.");
  }
  const table: Record<string, number> = {};
  let skipped = 0;
  for (const raw of lines) {
    const trimmed = raw.trim();
    if (!trimmed || trimmed.startsWith("#")) continue;
    const parts = trimmed.split(/[\s,;]+/);
    if (parts.length < 3) {
      skipped += 1;
      continue;
    }
    const key = canonicalCoherencePairKey(parts[0], parts[1]);
    const val = Number(parts[2]);
    if (!key || !Number.isFinite(val) || val < 0 || val > 1) {
      skipped += 1;
      continue;
    }
    table[key] = val;
  }
  return { table, count: Object.keys(table).length, skipped };
}

export function serializeCoherenceTableText(
  table: Readonly<Record<string, number>>
): string {
  const rows = Object.entries(table)
    .sort(([a], [b]) => a.localeCompare(b))
    .map(([key, val]) => {
      const [d1, d2] = key.split("::");
      if (!d1 || !d2 || !Number.isFinite(val)) return null;
      return `${d1.replace(/-/g, "")}  ${d2.replace(/-/g, "")}  ${val.toFixed(4)}`;
    })
    .filter((ln): ln is string => Boolean(ln));
  return ["# date1    date2     mean_coherence", ...rows].join("\n");
}

function resolvePairCoherence(
  pairId: string,
  refDateKey: string,
  secDateKey: string,
  pairCoherences?: Record<string, number | null>
): number | null {
  if (!pairCoherences) return null;
  const direct = pairCoherences[pairId];
  if (typeof direct === "number" && Number.isFinite(direct)) return direct;
  const canon = canonicalCoherencePairKey(refDateKey, secDateKey);
  if (canon) {
    const byDate = pairCoherences[canon];
    if (typeof byDate === "number" && Number.isFinite(byDate)) return byDate;
    const compact = canon.replace(/-/g, "").replace("::", "_");
    const byCompact = pairCoherences[compact];
    if (typeof byCompact === "number" && Number.isFinite(byCompact)) return byCompact;
  }
  return null;
}

export function extractPerpendicularBaselineM(scene?: SceneRow | null): number | null {
  if (!scene || !scene.native_metadata || typeof scene.native_metadata !== "object") {
    return null;
  }
  const meta = scene.native_metadata as Record<string, unknown>;
  const props =
    meta.properties && typeof meta.properties === "object"
      ? (meta.properties as Record<string, unknown>)
      : null;

  const candidates = [
    meta.perpendicularBaseline,
    meta.perpendicular_baseline,
    meta.bperp,
    meta.perp_baseline_m,
    props?.perpendicularBaseline,
    props?.perpendicular_baseline,
    props?.bperp,
  ];
  for (const val of candidates) {
    if (typeof val === "number" && Number.isFinite(val)) {
      return val;
    }
    if (typeof val === "string" && val.trim()) {
      const parsed = Number(val.trim());
      if (Number.isFinite(parsed)) {
        return parsed;
      }
    }
  }
  return null;
}

function parseAcquisitionEpochMs(dt: string, dateKey: string, fallbackIndex: number): number {
  const ms = Date.parse(dt);
  if (Number.isFinite(ms)) return ms;
  const dateMs = Date.parse(`${dateKey}T00:00:00Z`);
  if (Number.isFinite(dateMs)) return dateMs;
  return Date.UTC(2025, 0, 1) + fallbackIndex * 86_400_000;
}

function formatUtcTickLabel(ms: number, includeDay: boolean): string {
  const d = new Date(ms);
  const y = d.getUTCFullYear();
  const m = String(d.getUTCMonth() + 1).padStart(2, "0");
  const day = String(d.getUTCDate()).padStart(2, "0");
  return includeDay ? `${y}-${m}-${day}` : `${y}-${m}`;
}

function formatOrbitDirectionLabel(dir: string): string {
  const upper = dir.trim().toUpperCase();
  if (upper.startsWith("ASC")) return "Asc";
  if (upper.startsWith("DESC")) return "Desc";
  return upper || "-";
}

/**
 * Group compatible SAR candidates into orbital track stacks (`Path + OrbitDir + Pol`).
 * Within each track stack, multiple bursts acquired on the same date collapse cleanly into
 * one acquisition epoch node, using the modal shared burst/frame geometry as the CMR representative.
 */
export function groupCandidatesIntoTrackStacks(
  candidates: readonly Hyp3Candidate[]
): InsarTrackStack[] {
  const byStack = new Map<string, Hyp3Candidate[]>();
  for (const c of candidates) {
    if (c.kind === "grd") continue;
    const stackKey =
      c.kind === "burst"
        ? `burst:${c.relativeOrbit ?? "na"}:${c.orbitDirection || "na"}:${c.polarization || "na"}`
        : `slc:${c.relativeOrbit ?? "na"}:${c.frame ?? "na"}:${c.orbitDirection || "na"}:${c.polarization || "na"}`;
    const list = byStack.get(stackKey) ?? [];
    list.push(c);
    byStack.set(stackKey, list);
  }

  const stacks: InsarTrackStack[] = [];
  for (const [stackKey, list] of byStack.entries()) {
    const sorted = [...list].sort(
      (a, b) =>
        a.dateKey.localeCompare(b.dateKey) ||
        a.acquisitionDatetime.localeCompare(b.acquisitionDatetime) ||
        a.granuleId.localeCompare(b.granuleId)
    );
    const first = sorted[0];
    const kind = first.kind === "burst" ? "burst" : "slc";

    // Find modal burst/frame geometry across dates so CMR queries sample the exact same geometric anchor
    const geomCounts = new Map<string, number>();
    const candidatesByDate: Record<string, Hyp3Candidate[]> = {};
    const burstSet = new Set<string>();
    for (const c of sorted) {
      const listForDate = candidatesByDate[c.dateKey] ?? [];
      listForDate.push(c);
      candidatesByDate[c.dateKey] = listForDate;
      if (c.kind === "burst") {
        const bKey = c.burstFullId ?? String(c.burstRelativeId ?? c.granuleId);
        burstSet.add(bKey);
        geomCounts.set(bKey, (geomCounts.get(bKey) ?? 0) + 1);
      } else {
        const sKey = `${c.frame ?? "na"}`;
        geomCounts.set(sKey, (geomCounts.get(sKey) ?? 0) + 1);
      }
    }

    let modalGeomKey = "";
    let modalGeomCount = -1;
    for (const [gk, cnt] of geomCounts.entries()) {
      if (cnt > modalGeomCount || (cnt === modalGeomCount && gk < modalGeomKey)) {
        modalGeomCount = cnt;
        modalGeomKey = gk;
      }
    }

    const dates = Object.keys(candidatesByDate).sort((a, b) => a.localeCompare(b));
    const representativeGranuleByDate: Record<string, string> = {};
    const granulesByDate: Record<string, string[]> = {};
    for (const d of dates) {
      const dayCandidates = candidatesByDate[d];
      granulesByDate[d] = dayCandidates.map((c) => c.granuleId);
      const preferred =
        dayCandidates.find((c) =>
          c.kind === "burst"
            ? (c.burstFullId ?? String(c.burstRelativeId ?? c.granuleId)) === modalGeomKey
            : `${c.frame ?? "na"}` === modalGeomKey
        ) ?? dayCandidates[0];
      representativeGranuleByDate[d] = preferred.granuleId;
    }

    const polText = first.polarization || "-";
    const dirText = formatOrbitDirectionLabel(first.orbitDirection);
    const label =
      kind === "burst"
        ? `Path ${first.relativeOrbit ?? "-"} · ${dirText} · ${polText}`
        : `Path ${first.relativeOrbit ?? "-"} · F${first.frame ?? "-"} · ${dirText}`;

    stacks.push({
      stackKey,
      label,
      kind,
      relativeOrbit: first.relativeOrbit,
      orbitDirection: first.orbitDirection,
      polarization: polText,
      dates,
      dateCount: dates.length,
      burstCount: kind === "burst" ? burstSet.size : 1,
      candidates: sorted,
      candidatesByDate,
      representativeGranuleByDate,
      granulesByDate,
      defaultReferenceDate: dates[0] ?? "",
    });
  }

  return stacks.sort(
    (a, b) =>
      b.dateCount - a.dateCount ||
      b.burstCount - a.burstCount ||
      (a.relativeOrbit ?? 0) - (b.relativeOrbit ?? 0) ||
      a.stackKey.localeCompare(b.stackKey)
  );
}

/**
 * Collapse candidate pairs in an orbital track stack into 1-node-per-date physical inputs.
 * Preserves exact pair `id` when a date pair maps to 1 pair (for deterministic testing),
 * while aggregating burst pairs across a shared date pair into `underlyingPairIds`.
 */
export function buildTrackDateNetworkInputs(input: {
  stack: InsarTrackStack;
  includedPairs: readonly Hyp3CandidatePair[];
  unfilteredPairs: readonly Hyp3CandidatePair[];
  excludedPairIds: ReadonlySet<string>;
  bperpByGranule?: Record<string, number | null>;
  maxTemporalDays?: number | null;
  maxPerpBaselineM?: number | null;
}): {
  epochNodes: Hyp3Candidate[];
  includedPairs: BaselineInputPair[];
  excludedPairs: BaselineExcludedInputPair[];
  perpendicularBaselines: Record<string, number | null>;
} {
  const { stack } = input;
  const epochNodes: Hyp3Candidate[] = [];
  const perpendicularBaselines: Record<string, number | null> = {};

  for (const d of stack.dates) {
    const repId = stack.representativeGranuleByDate[d];
    const rep =
      stack.candidatesByDate[d]?.find((c) => c.granuleId === repId) ??
      stack.candidatesByDate[d]?.[0];
    if (!rep) continue;

    // Preserve single-granule ID when stack only has 1 granule on that date, else collapse to canonical date node ID
    const uniqueDayCount = stack.candidatesByDate[d]?.length ?? 0;
    const nodeId = uniqueDayCount === 1 && stack.burstCount <= 1 ? rep.granuleId : `${stack.stackKey}::${d}`;
    epochNodes.push({
      ...rep,
      granuleId: nodeId,
      groupKey: stack.stackKey,
      label: d,
    });

    const bp =
      input.bperpByGranule?.[rep.granuleId] ??
      stack.candidatesByDate[d]
        ?.map((c) => input.bperpByGranule?.[c.granuleId])
        .find((v): v is number => typeof v === "number" && Number.isFinite(v)) ??
      null;
    perpendicularBaselines[nodeId] = bp;
  }

  const nodeIdByDate = new Map(epochNodes.map((n) => [n.dateKey, n.granuleId]));
  const stackGranuleIds = new Set(stack.candidates.map((c) => c.granuleId));
  const includedIdSet = new Set(input.includedPairs.map((p) => p.id));

  // Aggregate unfiltered pairs by unordered date pair within this stack
  const byDatePair = new Map<
    string,
    {
      refNodeId: string;
      secNodeId: string;
      temporalDays: number | null;
      allPairIds: string[];
      includedPairIds: string[];
      excludedManualIds: string[];
      representativeDirectId: string;
    }
  >();

  for (const p of input.unfilteredPairs) {
    if (!stackGranuleIds.has(p.reference.granuleId) || !stackGranuleIds.has(p.secondary.granuleId)) {
      continue;
    }
    const d1 = p.reference.dateKey;
    const d2 = p.secondary.dateKey;
    const n1 = nodeIdByDate.get(d1);
    const n2 = nodeIdByDate.get(d2);
    if (!n1 || !n2 || n1 === n2) continue;
    const [da, db] = d1 <= d2 ? [d1, d2] : [d2, d1];
    const [na, nb] = d1 <= d2 ? [n1, n2] : [n2, n1];
    const key = `${da}::${db}`;
    const entry = byDatePair.get(key) ?? {
      refNodeId: na,
      secNodeId: nb,
      temporalDays: p.temporalDays,
      allPairIds: [],
      includedPairIds: [],
      excludedManualIds: [],
      representativeDirectId: p.id,
    };
    entry.allPairIds.push(p.id);
    if (includedIdSet.has(p.id)) {
      entry.includedPairIds.push(p.id);
    } else if (input.excludedPairIds.has(p.id)) {
      entry.excludedManualIds.push(p.id);
    }
    byDatePair.set(key, entry);
  }

  const includedOut: BaselineInputPair[] = [];
  const excludedOut: BaselineExcludedInputPair[] = [];
  const maxDt = input.maxTemporalDays ?? null;
  const maxBp = input.maxPerpBaselineM ?? null;

  for (const [dateKeyPair, entry] of byDatePair.entries()) {
    const b1 = perpendicularBaselines[entry.refNodeId];
    const b2 = perpendicularBaselines[entry.secNodeId];
    const perpDiff =
      typeof b1 === "number" && Number.isFinite(b1) && typeof b2 === "number" && Number.isFinite(b2)
        ? Math.round(Math.abs(b2 - b1) * 10) / 10
        : null;
    const edgeId = entry.allPairIds.length === 1 ? entry.representativeDirectId : `${stack.stackKey}::${dateKeyPair}`;

    if (entry.includedPairIds.length > 0) {
      includedOut.push({
        id: edgeId,
        refId: entry.refNodeId,
        secId: entry.secNodeId,
        temporalDays: entry.temporalDays,
        perpBaselineDiffM: perpDiff,
        underlyingPairIds: entry.allPairIds,
      });
    } else {
      let status: "filtered_temporal" | "filtered_bperp" | "excluded_manual" = "excluded_manual";
      if (
        typeof maxDt === "number" &&
        Number.isFinite(maxDt) &&
        maxDt > 0 &&
        entry.temporalDays !== null &&
        entry.temporalDays > maxDt
      ) {
        status = "filtered_temporal";
      } else if (
        typeof maxBp === "number" &&
        Number.isFinite(maxBp) &&
        maxBp > 0 &&
        perpDiff !== null &&
        perpDiff > maxBp
      ) {
        status = "filtered_bperp";
      }
      excludedOut.push({
        id: edgeId,
        refId: entry.refNodeId,
        secId: entry.secNodeId,
        temporalDays: entry.temporalDays,
        perpBaselineDiffM: perpDiff,
        underlyingPairIds: entry.allPairIds,
        status,
      });
    }
  }

  return {
    epochNodes,
    includedPairs: includedOut,
    excludedPairs: excludedOut,
    perpendicularBaselines,
  };
}

export function buildMultiBurstDateNetworkInputs(input: {
  stack: InsarTrackStack;
  includedPairs: readonly Hyp3MultiBurstPair[];
  unfilteredPairs: readonly Hyp3MultiBurstPair[];
  excludedPairIds: ReadonlySet<string>;
  bperpByGranule?: Record<string, number | null>;
  maxTemporalDays?: number | null;
  maxPerpBaselineM?: number | null;
}): {
  epochNodes: Hyp3Candidate[];
  includedPairs: BaselineInputPair[];
  excludedPairs: BaselineExcludedInputPair[];
  perpendicularBaselines: Record<string, number | null>;
} {
  const { stack } = input;
  const epochNodes: Hyp3Candidate[] = [];
  const perpendicularBaselines: Record<string, number | null> = {};

  for (const d of stack.dates) {
    const repId = stack.representativeGranuleByDate[d];
    const rep =
      stack.candidatesByDate[d]?.find((c) => c.granuleId === repId) ??
      stack.candidatesByDate[d]?.[0];
    if (!rep) continue;
    const nodeId = `${stack.stackKey}::${d}`;
    epochNodes.push({
      ...rep,
      granuleId: nodeId,
      groupKey: stack.stackKey,
      label: d,
    });
    const bp =
      input.bperpByGranule?.[rep.granuleId] ??
      stack.candidatesByDate[d]
        ?.map((c) => input.bperpByGranule?.[c.granuleId])
        .find((v): v is number => typeof v === "number" && Number.isFinite(v)) ??
      null;
    perpendicularBaselines[nodeId] = bp;
  }

  const nodeIdByDate = new Map(epochNodes.map((n) => [n.dateKey, n.granuleId]));
  const stackGranuleIds = new Set(stack.candidates.map((c) => c.granuleId));
  const includedSet = new Set(input.includedPairs.map((p) => p.id));

  const byDatePair = new Map<
    string,
    {
      refNodeId: string;
      secNodeId: string;
      temporalDays: number | null;
      allPairIds: string[];
      includedCount: number;
    }
  >();

  for (const p of input.unfilteredPairs) {
    if (
      !p.referenceIds.every((id) => stackGranuleIds.has(id)) ||
      !p.secondaryIds.every((id) => stackGranuleIds.has(id))
    ) {
      continue;
    }
    const n1 = nodeIdByDate.get(p.referenceDate);
    const n2 = nodeIdByDate.get(p.secondaryDate);
    if (!n1 || !n2 || n1 === n2) continue;
    const [da, db] =
      p.referenceDate <= p.secondaryDate
        ? [p.referenceDate, p.secondaryDate]
        : [p.secondaryDate, p.referenceDate];
    const [na, nb] = p.referenceDate <= p.secondaryDate ? [n1, n2] : [n2, n1];
    const key = `${da}::${db}`;
    const entry = byDatePair.get(key) ?? {
      refNodeId: na,
      secNodeId: nb,
      temporalDays: p.temporalDays,
      allPairIds: [],
      includedCount: 0,
    };
    entry.allPairIds.push(p.id);
    if (includedSet.has(p.id)) entry.includedCount += 1;
    byDatePair.set(key, entry);
  }

  const includedOut: BaselineInputPair[] = [];
  const excludedOut: BaselineExcludedInputPair[] = [];
  const maxDt = input.maxTemporalDays ?? null;
  const maxBp = input.maxPerpBaselineM ?? null;

  for (const [dateKeyPair, entry] of byDatePair.entries()) {
    const b1 = perpendicularBaselines[entry.refNodeId];
    const b2 = perpendicularBaselines[entry.secNodeId];
    const perpDiff =
      typeof b1 === "number" && Number.isFinite(b1) && typeof b2 === "number" && Number.isFinite(b2)
        ? Math.round(Math.abs(b2 - b1) * 10) / 10
        : null;
    const edgeId = `${stack.stackKey}::mb::${dateKeyPair}`;
    if (entry.includedCount > 0) {
      includedOut.push({
        id: edgeId,
        refId: entry.refNodeId,
        secId: entry.secNodeId,
        temporalDays: entry.temporalDays,
        perpBaselineDiffM: perpDiff,
        underlyingPairIds: entry.allPairIds,
      });
    } else {
      let status: "filtered_temporal" | "filtered_bperp" | "excluded_manual" = "excluded_manual";
      if (
        typeof maxDt === "number" &&
        Number.isFinite(maxDt) &&
        maxDt > 0 &&
        entry.temporalDays !== null &&
        entry.temporalDays > maxDt
      ) {
        status = "filtered_temporal";
      } else if (
        typeof maxBp === "number" &&
        Number.isFinite(maxBp) &&
        maxBp > 0 &&
        perpDiff !== null &&
        perpDiff > maxBp
      ) {
        status = "filtered_bperp";
      }
      excludedOut.push({
        id: edgeId,
        refId: entry.refNodeId,
        secId: entry.secNodeId,
        temporalDays: entry.temporalDays,
        perpBaselineDiffM: perpDiff,
        underlyingPairIds: entry.allPairIds,
        status,
      });
    }
  }

  return {
    epochNodes,
    includedPairs: includedOut,
    excludedPairs: excludedOut,
    perpendicularBaselines,
  };
}

export function toCandidateInputPairs(
  included: readonly Hyp3CandidatePair[],
  unfiltered: readonly Hyp3CandidatePair[],
  excludedIds: ReadonlySet<string>
): {
  includedPairs: BaselineInputPair[];
  excludedPairs: BaselineExcludedInputPair[];
} {
  const includedIds = new Set(included.map((p) => p.id));
  const includedPairs: BaselineInputPair[] = included.map((p) => ({
    id: p.id,
    refId: p.reference.granuleId,
    secId: p.secondary.granuleId,
    temporalDays: p.temporalDays,
    underlyingPairIds: [p.id],
  }));
  const excludedPairs: BaselineExcludedInputPair[] = [];
  for (const p of unfiltered) {
    if (includedIds.has(p.id)) continue;
    excludedPairs.push({
      id: p.id,
      refId: p.reference.granuleId,
      secId: p.secondary.granuleId,
      temporalDays: p.temporalDays,
      underlyingPairIds: [p.id],
      status: excludedIds.has(p.id) ? "excluded_manual" : "filtered_temporal",
    });
  }
  return { includedPairs, excludedPairs };
}

export function toMultiBurstInputNodesAndPairs(
  candidates: readonly Hyp3Candidate[],
  included: readonly Hyp3MultiBurstPair[],
  unfiltered: readonly Hyp3MultiBurstPair[],
  excludedIds: ReadonlySet<string>
): {
  nodes: Hyp3Candidate[];
  includedPairs: BaselineInputPair[];
  excludedPairs: BaselineExcludedInputPair[];
} {
  const byTrackDate = new Map<string, Hyp3Candidate>();
  for (const c of candidates) {
    if (c.kind !== "burst") continue;
    const trackKey = `${c.relativeOrbit ?? "na"}:${c.burstSubswath ?? "na"}:${c.polarization || "na"}`;
    const key = `${trackKey}::${c.dateKey}`;
    if (!byTrackDate.has(key)) {
      byTrackDate.set(key, {
        ...c,
        granuleId: c.dateKey,
        groupKey: trackKey,
        label: c.dateKey,
      });
    }
  }
  const nodes = [...byTrackDate.values()].sort((a, b) =>
    a.acquisitionDatetime.localeCompare(b.acquisitionDatetime)
  );
  const includedIds = new Set(included.map((p) => p.id));
  const includedPairs: BaselineInputPair[] = included.map((p) => ({
    id: p.id,
    refId: p.referenceDate,
    secId: p.secondaryDate,
    temporalDays: p.temporalDays,
    underlyingPairIds: [p.id],
  }));
  const excludedPairs: BaselineExcludedInputPair[] = [];
  for (const p of unfiltered) {
    if (includedIds.has(p.id)) continue;
    excludedPairs.push({
      id: p.id,
      refId: p.referenceDate,
      secId: p.secondaryDate,
      temporalDays: p.temporalDays,
      underlyingPairIds: [p.id],
      status: excludedIds.has(p.id) ? "excluded_manual" : "filtered_temporal",
    });
  }
  return { nodes, includedPairs, excludedPairs };
}

function chooseNiceStep(span: number, targetTickCount = 4): number {
  const safeSpan = Math.max(10, span);
  const rough = safeSpan / targetTickCount;
  const candidates = [5, 10, 20, 25, 40, 50, 75, 100, 150, 200, 250, 500, 1000];
  for (const step of candidates) {
    if (step >= rough) return step;
  }
  return Math.ceil(rough / 500) * 500;
}

export function buildInsarBaselineNetwork(input: {
  candidates: readonly Hyp3Candidate[];
  includedPairs: readonly BaselineInputPair[];
  excludedPairs?: readonly BaselineExcludedInputPair[];
  perpendicularBaselines?: Record<string, number | null>;
  pairCoherences?: Record<string, number | null>;
  coherenceThreshold?: number | null;
  referenceNodeId?: string | null;
  lineColor?: string;
  yDomainOverride?: [number, number] | null;
  hasSignedPairBperp?: boolean;
}): InsarBaselineNetwork {
  const deduped = new Map<string, Hyp3Candidate>();
  for (const c of input.candidates) {
    if (!deduped.has(c.granuleId)) {
      deduped.set(c.granuleId, c);
    }
  }
  const sortedCandidates = [...deduped.values()].sort(
    (a, b) =>
      a.acquisitionDatetime.localeCompare(b.acquisitionDatetime) ||
      a.granuleId.localeCompare(b.granuleId)
  );

  const nodeEpochPairs = sortedCandidates.map((c, idx) => ({
    candidate: c,
    epochMs: parseAcquisitionEpochMs(c.acquisitionDatetime, c.dateKey, idx),
    bperpM: input.perpendicularBaselines?.[c.granuleId] ?? null,
  }));

  const finiteBperps = nodeEpochPairs
    .map((n) => n.bperpM)
    .filter((v): v is number => typeof v === "number" && Number.isFinite(v));
  const yMode: "bperp_m" | "temporal_only" =
    finiteBperps.length >= 2 ? "bperp_m" : "temporal_only";

  // Pre-scan coherence availability to choose monochrome vs coherence layout & colorbar room
  const candById = new Map(sortedCandidates.map((c) => [c.granuleId, c]));
  const rawIncludedPairs = input.includedPairs.filter(
    (p) => candById.has(p.refId) && candById.has(p.secId) && p.refId !== p.secId
  );
  const resolvedIncludedCohs = rawIncludedPairs.map((p) => {
    const c1 = candById.get(p.refId)!;
    const c2 = candById.get(p.secId)!;
    return resolvePairCoherence(p.id, c1.dateKey, c2.dateKey, input.pairCoherences);
  });
  const hasAnyCoherence = resolvedIncludedCohs.some(
    (v) => typeof v === "number" && Number.isFinite(v)
  );
  const colorMode: "monochrome" | "coherence" =
    rawIncludedPairs.length > 0 && hasAnyCoherence ? "coherence" : "monochrome";
  const lineColor = input.lineColor || BASELINE_PLOT_PALETTE.teal;
  const cohThreshold =
    typeof input.coherenceThreshold === "number" &&
    Number.isFinite(input.coherenceThreshold) &&
    input.coherenceThreshold > 0
      ? input.coherenceThreshold
      : null;

  // Dynamic right edge: reserve room for coherence colorbar only when colorMode === "coherence"
  const box = {
    left: BASELINE_PLOT_BOX.left,
    right: colorMode === "coherence" ? BASELINE_PLOT_BOX.right : 720,
    top: BASELINE_PLOT_BOX.top,
    bottom: BASELINE_PLOT_BOX.bottom,
    width: (colorMode === "coherence" ? BASELINE_PLOT_BOX.right : 720) - BASELINE_PLOT_BOX.left,
    height: BASELINE_PLOT_BOX.height,
  };

  // X scale (acquisition dates)
  const minEpoch =
    nodeEpochPairs.length > 0 ? Math.min(...nodeEpochPairs.map((n) => n.epochMs)) : 0;
  const maxEpoch =
    nodeEpochPairs.length > 0 ? Math.max(...nodeEpochPairs.map((n) => n.epochMs)) : 0;
  const spanDays =
    nodeEpochPairs.length >= 2 ? Math.round((maxEpoch - minEpoch) / 86_400_000) : null;
  const xPadMs = Math.max(86_400_000 * 4, (maxEpoch - minEpoch) * 0.06);
  const xMin = minEpoch - xPadMs;
  const xMax = maxEpoch + xPadMs;
  const mapX = (epochMs: number): number => {
    if (nodeEpochPairs.length <= 1 || xMax <= xMin) {
      return box.left + box.width / 2;
    }
    return box.left + ((epochMs - xMin) / (xMax - xMin)) * box.width;
  };

  // Y scale (real physical Bperp meters matching MaxNLocator(5) + minor ticks)
  let yMin = -50;
  let yMax = 50;
  const yTicks: BaselineAxisTick[] = [];
  const minorYTicks: number[] = [];
  if (yMode === "bperp_m") {
    const rawMin = input.yDomainOverride
      ? input.yDomainOverride[0]
      : Math.min(...finiteBperps, 0);
    const rawMax = input.yDomainOverride
      ? input.yDomainOverride[1]
      : Math.max(...finiteBperps, 0);
    const dy = Math.max(rawMax - rawMin, 40);
    const step = chooseNiceStep(dy * 1.29, 4);
    yMin = input.yDomainOverride
      ? Math.floor(rawMin / step) * step
      : Math.floor((rawMin - 0.14 * dy) / step) * step;
    yMax = input.yDomainOverride
      ? Math.ceil(rawMax / step) * step
      : Math.ceil((rawMax + 0.15 * dy) / step) * step;
    if (yMax <= yMin) {
      yMin -= 25;
      yMax += 25;
    }
    for (let v = yMin; v <= yMax + 1e-6; v += step) {
      const roundedV = Math.round(v);
      const pos = Number(
        (box.bottom - ((roundedV - yMin) / (yMax - yMin)) * box.height).toFixed(2)
      );
      yTicks.push({
        value: roundedV,
        pos,
        label: `${roundedV}`,
      });
      const halfV = v + step * 0.5;
      if (halfV < yMax - 1e-6) {
        const halfPos = Number(
          (box.bottom - ((halfV - yMin) / (yMax - yMin)) * box.height).toFixed(2)
        );
        minorYTicks.push(halfPos);
      }
    }
  } else {
    yTicks.push({
      value: 0,
      pos: Number((box.top + box.height / 2).toFixed(2)),
      label: "0",
    });
  }

  const mapY = (rawY: number): number => {
    if (yMode === "temporal_only" || yMax <= yMin) {
      return box.top + box.height / 2;
    }
    return box.bottom - ((rawY - yMin) / (yMax - yMin)) * box.height;
  };

  const zeroLineY =
    yMode === "bperp_m" && yMin <= 0 && yMax >= 0
      ? Number(mapY(0).toFixed(2))
      : null;

  // Separate coherence-threshold dropped edges cleanly when coherence threshold is set
  const cohFilteredPairs: BaselineExcludedInputPair[] = [];
  const validIncludedPairs: BaselineInputPair[] = [];
  for (let idx = 0; idx < rawIncludedPairs.length; idx += 1) {
    const p = rawIncludedPairs[idx];
    const coh = resolvedIncludedCohs[idx];
    if (
      colorMode === "coherence" &&
      cohThreshold !== null &&
      (coh === null || coh < cohThreshold)
    ) {
      cohFilteredPairs.push({ ...p, status: "filtered_coherence" });
    } else {
      validIncludedPairs.push(p);
    }
  }

  // Build adjacency graph using surviving validIncludedPairs ONLY
  const adjacency = new Map<string, Set<string>>();
  for (const n of nodeEpochPairs) {
    adjacency.set(n.candidate.granuleId, new Set());
  }
  for (const p of validIncludedPairs) {
    adjacency.get(p.refId)?.add(p.secId);
    adjacency.get(p.secId)?.add(p.refId);
  }

  // BFS connected components
  const visited = new Set<string>();
  const components: string[][] = [];
  const componentOf = new Map<string, number>();
  for (const n of nodeEpochPairs) {
    const startId = n.candidate.granuleId;
    if (visited.has(startId)) continue;
    const queue = [startId];
    visited.add(startId);
    const comp: string[] = [];
    while (queue.length > 0) {
      const cur = queue.shift()!;
      comp.push(cur);
      for (const nxt of adjacency.get(cur) ?? []) {
        if (!visited.has(nxt)) {
          visited.add(nxt);
          queue.push(nxt);
        }
      }
    }
    const compIdx = components.length;
    for (const id of comp) componentOf.set(id, compIdx);
    components.push(comp);
  }

  const explicitRefId =
    input.referenceNodeId &&
    nodeEpochPairs.some((n) => n.candidate.granuleId === input.referenceNodeId)
      ? input.referenceNodeId
      : nodeEpochPairs.find((n) => n.bperpM === 0)?.candidate.granuleId ??
        nodeEpochPairs[0]?.candidate.granuleId ??
        null;

  const nodes: BaselineNetworkNode[] = nodeEpochPairs.map((item) => {
    const c = item.candidate;
    const degree = adjacency.get(c.granuleId)?.size ?? 0;
    const groupLabel =
      c.kind === "burst"
        ? `Path ${c.relativeOrbit ?? "-"} · ${formatOrbitDirectionLabel(c.orbitDirection)} · ${c.polarization || "-"}`
        : `Path ${c.relativeOrbit ?? "-"} · Frame ${c.frame ?? "-"}`;
    const bp = item.bperpM;
    return {
      id: c.granuleId,
      label: c.label,
      dateKey: c.dateKey,
      acquisitionDatetime: c.acquisitionDatetime,
      epochMs: item.epochMs,
      groupKey: c.groupKey,
      groupLabel,
      bperpM: bp,
      laneIndex: 0,
      x: Number(mapX(item.epochMs).toFixed(2)),
      y: Number(mapY(bp ?? 0).toFixed(2)),
      degree,
      isolated: degree === 0,
      isReference: c.granuleId === explicitRefId,
      componentIndex: componentOf.get(c.granuleId) ?? 0,
    };
  });

  const nodeById = new Map(nodes.map((n) => [n.id, n]));

  const tempValues = validIncludedPairs
    .map((p) => p.temporalDays)
    .filter((v): v is number => typeof v === "number" && Number.isFinite(v));
  const minTemporalDays = tempValues.length > 0 ? Math.min(...tempValues) : null;
  const maxTemporalDays = tempValues.length > 0 ? Math.max(...tempValues) : null;
  const meanTemporalDays =
    tempValues.length > 0
      ? Math.round(tempValues.reduce((s, v) => s + v, 0) / tempValues.length)
      : null;

  const minBperpM = finiteBperps.length > 0 ? Math.min(...finiteBperps) : null;
  const maxBperpM = finiteBperps.length > 0 ? Math.max(...finiteBperps) : null;

  const colorRange =
    colorMode === "coherence"
      ? { min: COHERENCE_VMIN, max: COHERENCE_VMAX }
      : { min: 0, max: 1 };

  const colorStops =
    colorMode === "coherence"
      ? [
          { offset: 0, color: lerpCoherenceColor(0.2), label: "0.2" },
          { offset: 0.25, color: lerpCoherenceColor(0.39), label: "0.4" },
          { offset: 0.5, color: lerpCoherenceColor(0.575), label: "0.6" },
          { offset: 0.75, color: lerpCoherenceColor(0.76), label: "0.8" },
          { offset: 1, color: lerpCoherenceColor(0.95), label: "0.95" },
        ]
      : [];

  const allExcludedPairs = [
    ...(input.excludedPairs ?? []).filter(
      (p) => nodeById.has(p.refId) && nodeById.has(p.secId) && p.refId !== p.secId
    ),
    ...cohFilteredPairs,
  ];

  const allInputPairs: Array<{
    pair: BaselineInputPair;
    status: "selected" | "filtered_temporal" | "filtered_bperp" | "filtered_coherence" | "excluded_manual";
  }> = [
    ...validIncludedPairs.map((pair) => ({ pair, status: "selected" as const })),
    ...allExcludedPairs.map((pair) => ({ pair, status: pair.status })),
  ];

  const nodeOrderById = new Map(nodes.map((n, i) => [n.id, i]));
  const edges: BaselineNetworkEdge[] = allInputPairs.map(({ pair, status }, edgeIdx) => {
    const n1 = nodeById.get(pair.refId)!;
    const n2 = nodeById.get(pair.secId)!;
    const idx1 = nodeOrderById.get(pair.refId) ?? 0;
    const idx2 = nodeOrderById.get(pair.secId) ?? 0;
    const hop = Math.abs(idx2 - idx1);

    let cx = Number(((n1.x + n2.x) / 2).toFixed(2));
    let cy = Number(((n1.y + n2.y) / 2).toFixed(2));
    let pathD = `M ${n1.x} ${n1.y} L ${n2.x} ${n2.y}`;
    if (yMode === "temporal_only" && hop > 1) {
      const sign = edgeIdx % 2 === 0 ? -1 : 1;
      const archPx = sign * Math.min(68, 20 + (hop - 1) * 14);
      cy = Number(Math.max(box.top + 8, Math.min(box.bottom - 8, cy + archPx)).toFixed(2));
      pathD = `M ${n1.x} ${n1.y} Q ${cx} ${cy} ${n2.x} ${n2.y}`;
    }

    const perpBaselineDiffM =
      pair.perpBaselineDiffM !== undefined
        ? pair.perpBaselineDiffM
        : typeof n1.bperpM === "number" && typeof n2.bperpM === "number"
        ? Math.round(Math.abs(n2.bperpM - n1.bperpM) * 10) / 10
        : null;

    const coh = resolvePairCoherence(pair.id, n1.dateKey, n2.dateKey, input.pairCoherences);
    let color: string = BASELINE_PLOT_PALETTE.dropped;
    if (status === "selected") {
      if (colorMode === "coherence" && typeof coh === "number") {
        color = lerpCoherenceColor(coh);
      } else {
        color = lineColor;
      }
    }

    return {
      id: pair.id,
      sourceId: pair.refId,
      targetId: pair.secId,
      x1: n1.x,
      y1: n1.y,
      x2: n2.x,
      y2: n2.y,
      cx,
      cy,
      pathD,
      temporalDays: pair.temporalDays,
      perpBaselineDiffM,
      coherence: coh,
      status,
      color,
      strokeWidth: status === "selected" ? (colorMode === "coherence" ? 1.8 : 1.55) : 1.15,
      dashed: status !== "selected",
      underlyingPairIds:
        pair.underlyingPairIds && pair.underlyingPairIds.length > 0
          ? pair.underlyingPairIds
          : [pair.id],
    };
  });

  // Sort coherence edges lowest-to-highest so high-coherence pairs sit crisp on top (matches plot_baseline_network.py line 274)
  if (colorMode === "coherence") {
    edges.sort((a, b) => {
      const sa = a.status === "selected" ? 1 : 0;
      const sb = b.status === "selected" ? 1 : 0;
      if (sa !== sb) return sa - sb;
      return (a.coherence ?? -1) - (b.coherence ?? -1);
    });
  }

  const absPairBperps = edges
    .filter((e) => e.status === "selected" && e.perpBaselineDiffM !== null)
    .map((e) => e.perpBaselineDiffM as number);
  const minAbsPairBperpM = absPairBperps.length > 0 ? Math.min(...absPairBperps) : null;
  const maxAbsPairBperpM = absPairBperps.length > 0 ? Math.max(...absPairBperps) : null;

  // X axis ticks (YYYY-MM for >=45d span matching journal convention, evenly spaced 4-7 ticks)
  const xTicks: BaselineAxisTick[] = [];
  if (nodeEpochPairs.length === 1) {
    xTicks.push({
      value: nodeEpochPairs[0].epochMs,
      pos: mapX(nodeEpochPairs[0].epochMs),
      label: formatUtcTickLabel(nodeEpochPairs[0].epochMs, true),
    });
  } else if (nodeEpochPairs.length >= 2) {
    const tickCount = Math.min(6, Math.max(2, nodeEpochPairs.length));
    const includeDay = (maxEpoch - minEpoch) / 86_400_000 < 45;
    for (let i = 0; i < tickCount; i += 1) {
      const ratio = i / (tickCount - 1);
      const ms = minEpoch + (maxEpoch - minEpoch) * ratio;
      xTicks.push({
        value: ms,
        pos: Number(mapX(ms).toFixed(2)),
        label: formatUtcTickLabel(ms, includeDay),
      });
    }
  }

  const isolatedNodeIds = nodes.filter((n) => n.isolated).map((n) => n.id);
  const filteredTemporalCount = allExcludedPairs.filter(
    (p) => p.status === "filtered_temporal"
  ).length;
  const filteredBperpCount = allExcludedPairs.filter(
    (p) => p.status === "filtered_bperp"
  ).length;
  const filteredCoherenceCount = allExcludedPairs.filter(
    (p) => p.status === "filtered_coherence"
  ).length;
  const excludedManualCount = allExcludedPairs.filter(
    (p) => p.status === "excluded_manual"
  ).length;

  return {
    svgWidth: BASELINE_SVG_WIDTH,
    svgHeight: BASELINE_SVG_HEIGHT,
    plotBox: box,
    yMode,
    yMin,
    yMax,
    zeroLineY,
    referenceNodeId: explicitRefId,
    colorMode,
    lineColor,
    coherenceThreshold: cohThreshold,
    colorRange,
    colorStops,
    nodes,
    edges,
    includedCount: validIncludedPairs.length,
    filteredTemporalCount,
    filteredBperpCount,
    filteredCoherenceCount,
    excludedManualCount,
    componentCount: components.length,
    components,
    isConnected: nodes.length >= 2 && components.length === 1,
    isolatedNodeIds,
    spanDays,
    minTemporalDays,
    maxTemporalDays,
    meanTemporalDays,
    minBperpM,
    maxBperpM,
    minAbsPairBperpM,
    maxAbsPairBperpM,
    hasSignedPairBperp:
      Boolean(input.hasSignedPairBperp) || (minAbsPairBperpM !== null && minAbsPairBperpM < 0),
    xTicks,
    yTicks,
    minorYTicks,
  };
}

function escapeXml(value: string): string {
  return value
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;")
    .replaceAll("'", "&apos;");
}

export function starPolygonPoints(cx: number, cy: number, outerR = 7.5, innerR = 3.3): string {
  const pts: string[] = [];
  for (let i = 0; i < 10; i += 1) {
    const angle = -Math.PI / 2 + (i * Math.PI) / 5;
    const r = i % 2 === 0 ? outerR : innerR;
    pts.push(`${(cx + r * Math.cos(angle)).toFixed(2)},${(cy + r * Math.sin(angle)).toFixed(2)}`);
  }
  return pts.join(" ");
}

/**
 * Format active network edges in exact GAMMA `base_calc` / `base_plot` 9-column `bperp_file` layout.
 */
export function formatGammaBperpFile(network: InsarBaselineNetwork): string {
  const nodeById = new Map(network.nodes.map((n) => [n.id, n]));
  const refNode = network.nodes.find((n) => n.isReference) ?? network.nodes[0];
  const refMs = refNode ? refNode.epochMs : 0;
  const selected = network.edges.filter((e) => e.status === "selected");
  const sourceEdges = selected.length > 0 ? selected : network.edges;
  const lines: string[] = [];

  sourceEdges.forEach((edge, idx) => {
    const n1 = nodeById.get(edge.sourceId);
    const n2 = nodeById.get(edge.targetId);
    if (!n1 || !n2) return;
    const d1 = n1.dateKey.replace(/-/g, "");
    const d2 = n2.dateKey.replace(/-/g, "");
    const bp1 = n1.bperpM ?? 0;
    const bp2 = n2.bperpM ?? 0;
    const dBperp = bp2 - bp1;
    const dT = Math.abs(Math.round((n2.epochMs - n1.epochMs) / 86_400_000));
    const t1 = Math.round((n1.epochMs - refMs) / 86_400_000);
    const t2 = Math.round((n2.epochMs - refMs) / 86_400_000);
    lines.push(
      `${String(idx + 1).padStart(4)}  ${d1} ${d2}  ${dBperp.toFixed(5).padStart(10)}  ${dT
        .toFixed(4)
        .padStart(9)}  ${t1.toFixed(5).padStart(10)}  ${t2.toFixed(5).padStart(10)}  ${bp1
        .toFixed(4)
        .padStart(9)}  ${bp2.toFixed(4).padStart(9)}`
    );
  });

  return lines.join("\n");
}

function buildRangeCaption(net: InsarBaselineNetwork): string {
  const bpRange =
    net.minAbsPairBperpM !== null && net.maxAbsPairBperpM !== null
      ? `${net.minAbsPairBperpM.toFixed(1)}-${net.maxAbsPairBperpM.toFixed(1)} m`
      : "0.0-0.0 m";
  const dtRange =
    net.minTemporalDays !== null && net.maxTemporalDays !== null
      ? `${net.minTemporalDays}-${net.maxTemporalDays} days`
      : "-";
  return `|Bperp| range: ${bpRange}; |dT| range: ${dtRange}.`;
}

export function renderPublicationBaselineSvg(
  network: InsarBaselineNetwork,
  options: {
    title?: string;
    includeFiltered?: boolean;
    showIndices?: boolean;
  } = {}
): string {
  const {
    svgWidth,
    svgHeight,
    plotBox,
    edges,
    nodes,
    xTicks,
    yTicks,
    minorYTicks,
    colorStops,
    zeroLineY,
    colorMode,
    lineColor,
    coherenceThreshold,
  } = network;
  const showFiltered = options.includeFiltered ?? true;
  const showIndices = Boolean(options.showIndices) && nodes.length <= 36;
  const refNode = nodes.find((n) => n.isReference) ?? nodes[0];
  const titleText =
    options.title?.trim() || "Spatiotemporal baseline network (Sentinel-1)";

  const gradId = "eoStagePubGrad";
  const gridX = xTicks
    .map(
      (tk) =>
        `<line x1="${tk.pos}" y1="${plotBox.top}" x2="${tk.pos}" y2="${plotBox.bottom}" stroke="${BASELINE_PLOT_PALETTE.line}" stroke-dasharray="1.5 2.5" stroke-width="0.75" />`
    )
    .join("\n    ");
  const gridY = yTicks
    .map(
      (tk) =>
        `<line x1="${plotBox.left}" y1="${tk.pos}" x2="${plotBox.right}" y2="${tk.pos}" stroke="${BASELINE_PLOT_PALETTE.line}" stroke-dasharray="1.5 2.5" stroke-width="0.75" />`
    )
    .join("\n    ");
  const zeroLine =
    zeroLineY !== null
      ? `<line x1="${plotBox.left}" y1="${zeroLineY}" x2="${plotBox.right}" y2="${zeroLineY}" stroke="${BASELINE_PLOT_PALETTE.line}" stroke-dasharray="5 3.5" stroke-width="1.05" />`
      : "";

  const renderedEdges = edges
    .filter((e) => showFiltered || e.status === "selected")
    .map((e) => {
      const dash = e.dashed ? ' stroke-dasharray="5 4" opacity="0.75"' : ' opacity="0.88"';
      return `<path d="${e.pathD}" fill="none" stroke="${e.color}" stroke-width="${e.strokeWidth}" stroke-linecap="round"${dash} />`;
    })
    .join("\n    ");

  const renderedNodes = nodes
    .map((n, idx) => {
      const indexLabel = showIndices
        ? `<text x="${n.x}" y="${n.y - 8}" text-anchor="middle" font-size="9.5" fill="${BASELINE_PLOT_PALETTE.muted}">${idx + 1}</text>`
        : "";
      if (n.isReference) {
        return `<polygon points="${starPolygonPoints(n.x, n.y, 7.6, 3.3)}" fill="${BASELINE_PLOT_PALETTE.rust}" stroke="#ffffff" stroke-width="1.1" />${indexLabel}`;
      }
      const fill = n.isolated ? "#ffffff" : BASELINE_PLOT_PALETTE.ink;
      const stroke = n.isolated ? BASELINE_PLOT_PALETTE.rust : "#ffffff";
      return `<circle cx="${n.x}" cy="${n.y}" r="4.2" fill="${fill}" stroke="${stroke}" stroke-width="1.2" />${indexLabel}`;
    })
    .join("\n    ");

  // Outward major X ticks tilted -25 deg
  const xTickMarks = xTicks
    .map(
      (tk) =>
        `<line x1="${tk.pos}" y1="${plotBox.bottom}" x2="${tk.pos}" y2="${plotBox.bottom + 4.5}" stroke="${BASELINE_PLOT_PALETTE.muted}" stroke-width="0.9" />` +
        `<text x="${tk.pos}" y="${plotBox.bottom + 15}" transform="rotate(-25 ${tk.pos} ${plotBox.bottom + 15})" text-anchor="end" font-size="10.5" fill="${BASELINE_PLOT_PALETTE.muted}">${escapeXml(tk.label)}</text>`
    )
    .join("\n    ");

  // Outward major & minor Y ticks (open left spine only)
  const yTickMarks = [
    ...minorYTicks.map(
      (pos) =>
        `<line x1="${plotBox.left - 2.6}" y1="${pos}" x2="${plotBox.left}" y2="${pos}" stroke="${BASELINE_PLOT_PALETTE.muted}" stroke-width="0.7" />`
    ),
    ...yTicks.map(
      (tk) =>
        `<line x1="${plotBox.left - 4.5}" y1="${tk.pos}" x2="${plotBox.left}" y2="${tk.pos}" stroke="${BASELINE_PLOT_PALETTE.muted}" stroke-width="0.9" />` +
        `<text x="${plotBox.left - 8}" y="${tk.pos + 3.5}" text-anchor="end" font-size="10.5" fill="${BASELINE_PLOT_PALETTE.muted}">${escapeXml(tk.label)}</text>`
    ),
  ].join("\n    ");

  const cbarX = plotBox.right + 22;
  const cbarY = plotBox.top + 8;
  const cbarW = 13;
  const cbarH = plotBox.height - 16;
  const gradStops = [...colorStops]
    .reverse()
    .map(
      (st) =>
        `<stop offset="${Math.round((1 - st.offset) * 100)}%" stop-color="${st.color}" />`
    )
    .join("\n      ");

  const colorbarSvg =
    colorMode === "coherence"
      ? `  <g>
    <rect x="${cbarX}" y="${cbarY}" width="${cbarW}" height="${cbarH}" fill="url(#${gradId})" stroke="${BASELINE_PLOT_PALETTE.muted}" stroke-width="0.8" />
    <text x="${cbarX + cbarW + 7}" y="${cbarY + 5}" font-size="10" fill="${BASELINE_PLOT_PALETTE.muted}">${escapeXml(colorStops[colorStops.length - 1]?.label ?? "0.95")}</text>
    <text x="${cbarX + cbarW + 7}" y="${cbarY + cbarH / 2 + 4}" font-size="10" fill="${BASELINE_PLOT_PALETTE.muted}">${escapeXml(colorStops[2]?.label ?? "0.6")}</text>
    <text x="${cbarX + cbarW + 7}" y="${cbarY + cbarH}" font-size="10" fill="${BASELINE_PLOT_PALETTE.muted}">${escapeXml(colorStops[0]?.label ?? "0.2")}</text>
    <text transform="translate(${cbarX + cbarW + 40}, ${cbarY + cbarH / 2}) rotate(90)" text-anchor="middle" font-size="10.5" fill="${BASELINE_PLOT_PALETTE.ink}">Mean spatial coherence</text>
  </g>`
      : "";

  const legendPairSvg =
    colorMode === "monochrome"
      ? `<line x1="${plotBox.left + 286}" y1="48" x2="${plotBox.left + 306}" y2="48" stroke="${lineColor}" stroke-width="1.8" />
  <text x="${plotBox.left + 312}" y="51.5" font-size="10.5" fill="${BASELINE_PLOT_PALETTE.ink}">Pairs (n = ${network.includedCount})</text>`
      : coherenceThreshold !== null
      ? `<line x1="${plotBox.left + 286}" y1="48" x2="${plotBox.left + 306}" y2="48" stroke="${BASELINE_PLOT_PALETTE.dropped}" stroke-width="1.3" stroke-dasharray="4 3" />
  <text x="${plotBox.left + 312}" y="51.5" font-size="10.5" fill="${BASELINE_PLOT_PALETTE.ink}">coh &lt; ${coherenceThreshold.toFixed(2)} (dropped)</text>`
      : "";

  const caption = buildRangeCaption(network);

  return `<?xml version="1.0" encoding="UTF-8"?>
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${svgWidth} ${svgHeight}" width="${svgWidth}" height="${svgHeight}" font-family="Arial, Helvetica, sans-serif">
  <defs>
    <clipPath id="eoStagePlotClip">
      <rect x="${plotBox.left}" y="${plotBox.top}" width="${plotBox.width}" height="${plotBox.height}" />
    </clipPath>
    <linearGradient id="${gradId}" x1="0" y1="0" x2="0" y2="1">
      ${gradStops}
    </linearGradient>
  </defs>
  <rect width="${svgWidth}" height="${svgHeight}" fill="#ffffff" />
  <text x="26" y="24" font-size="14" font-weight="700" fill="${BASELINE_PLOT_PALETTE.ink}">${escapeXml(titleText)}</text>
  <circle cx="${plotBox.left + 6}" cy="48" r="4" fill="${BASELINE_PLOT_PALETTE.ink}" />
  <text x="${plotBox.left + 16}" y="51.5" font-size="10.5" fill="${BASELINE_PLOT_PALETTE.ink}">SLCs (n = ${nodes.length})</text>
  <polygon points="${starPolygonPoints(plotBox.left + 128, 48, 6.2, 2.7)}" fill="${BASELINE_PLOT_PALETTE.rust}" />
  <text x="${plotBox.left + 139}" y="51.5" font-size="10.5" fill="${BASELINE_PLOT_PALETTE.ink}">Ref. (${escapeXml(refNode?.dateKey ?? "-")})</text>
  ${legendPairSvg}
  <g>
    ${gridX}
    ${gridY}
    ${zeroLine}
  </g>
  <g clip-path="url(#eoStagePlotClip)">
    ${renderedEdges}
  </g>
  <line x1="${plotBox.left}" y1="${plotBox.top}" x2="${plotBox.left}" y2="${plotBox.bottom}" stroke="${BASELINE_PLOT_PALETTE.muted}" stroke-width="1.0" />
  <line x1="${plotBox.left}" y1="${plotBox.bottom}" x2="${plotBox.right}" y2="${plotBox.bottom}" stroke="${BASELINE_PLOT_PALETTE.muted}" stroke-width="1.0" />
  <g>
    ${renderedNodes}
  </g>
  <g>
    ${xTickMarks}
    ${yTickMarks}
  </g>
  <text x="${plotBox.left + plotBox.width / 2}" y="${svgHeight - 26}" text-anchor="middle" font-size="11.5" font-weight="600" fill="${BASELINE_PLOT_PALETTE.ink}">Acquisition date</text>
  <text transform="translate(22, ${plotBox.top + plotBox.height / 2}) rotate(-90)" text-anchor="middle" font-size="11.5" font-weight="600" fill="${BASELINE_PLOT_PALETTE.ink}">Perpendicular baseline Bperp (m)</text>
  ${colorbarSvg}
  <text x="26" y="${svgHeight - 8}" font-size="10" fill="${BASELINE_PLOT_PALETTE.muted}">${escapeXml(caption)}</text>
</svg>`;
}

export function renderDualOrbitPublicationSvg(
  net1: InsarBaselineNetwork,
  net2: InsarBaselineNetwork,
  options: {
    title?: string;
    label1?: string;
    label2?: string;
    includeFiltered?: boolean;
    showIndices?: boolean;
  } = {}
): string {
  const width = 960;
  const height = 430;
  const showFiltered = options.includeFiltered ?? true;
  const showIndices = Boolean(options.showIndices);
  const useCoh = net1.colorMode === "coherence" || net2.colorMode === "coherence";
  const boxA = { left: 72, right: useCoh ? 432 : 482, top: 86, bottom: 340, width: useCoh ? 360 : 410, height: 254 };
  const boxB = { left: useCoh ? 484 : 532, right: useCoh ? 844 : 942, top: 86, bottom: 340, width: useCoh ? 360 : 410, height: 254 };

  const remap = (net: InsarBaselineNetwork, srcBox: InsarBaselineNetwork["plotBox"], dstBox: typeof boxA, panelIdx: number) => {
    const sx = dstBox.width / srcBox.width;
    const sy = dstBox.height / srcBox.height;
    const rx = (x: number) => Number((dstBox.left + (x - srcBox.left) * sx).toFixed(2));
    const ry = (y: number) => Number((dstBox.top + (y - srcBox.top) * sy).toFixed(2));

    const gridX = net.xTicks
      .map((tk) => `<line x1="${rx(tk.pos)}" y1="${dstBox.top}" x2="${rx(tk.pos)}" y2="${dstBox.bottom}" stroke="${BASELINE_PLOT_PALETTE.line}" stroke-dasharray="1.5 2.5" stroke-width="0.7" />`)
      .join("\n    ");
    const gridY = net.yTicks
      .map((tk) => `<line x1="${dstBox.left}" y1="${ry(tk.pos)}" x2="${dstBox.right}" y2="${ry(tk.pos)}" stroke="${BASELINE_PLOT_PALETTE.line}" stroke-dasharray="1.5 2.5" stroke-width="0.7" />`)
      .join("\n    ");
    const zeroL =
      net.zeroLineY !== null
        ? `<line x1="${dstBox.left}" y1="${ry(net.zeroLineY)}" x2="${dstBox.right}" y2="${ry(net.zeroLineY)}" stroke="${BASELINE_PLOT_PALETTE.line}" stroke-dasharray="5 3.5" stroke-width="1.0" />`
        : "";
    const edges = net.edges
      .filter((e) => showFiltered || e.status === "selected")
      .map((e) => {
        const dash = e.dashed ? ' stroke-dasharray="4 3" opacity="0.72"' : ' opacity="0.88"';
        return `<line x1="${rx(e.x1)}" y1="${ry(e.y1)}" x2="${rx(e.x2)}" y2="${ry(e.y2)}" stroke="${e.color}" stroke-width="1.4" stroke-linecap="round"${dash} />`;
      })
      .join("\n    ");
    const nodes = net.nodes
      .map((n, i) => {
        const nx = rx(n.x);
        const ny = ry(n.y);
        const idxLbl =
          showIndices && net.nodes.length <= 36
            ? `<text x="${nx}" y="${ny - 7}" text-anchor="middle" font-size="8.5" fill="${BASELINE_PLOT_PALETTE.muted}">${i + 1}</text>`
            : "";
        if (n.isReference) {
          return `<polygon points="${starPolygonPoints(nx, ny, 7, 3)}" fill="${BASELINE_PLOT_PALETTE.rust}" stroke="#ffffff" stroke-width="1" />${idxLbl}`;
        }
        return `<circle cx="${nx}" cy="${ny}" r="3.8" fill="${n.isolated ? "#ffffff" : BASELINE_PLOT_PALETTE.ink}" stroke="${n.isolated ? BASELINE_PLOT_PALETTE.rust : "#ffffff"}" stroke-width="1.1" />${idxLbl}`;
      })
      .join("\n    ");
    const xt = net.xTicks
      .map((tk) => {
        const xp = rx(tk.pos);
        return `<line x1="${xp}" y1="${dstBox.bottom}" x2="${xp}" y2="${dstBox.bottom + 4}" stroke="${BASELINE_PLOT_PALETTE.muted}" stroke-width="0.9" /><text x="${xp}" y="${dstBox.bottom + 14}" transform="rotate(-25 ${xp} ${dstBox.bottom + 14})" text-anchor="end" font-size="10" fill="${BASELINE_PLOT_PALETTE.muted}">${escapeXml(tk.label)}</text>`;
      })
      .join("\n    ");
    const yt =
      panelIdx === 0
        ? net.yTicks
            .map((tk) => {
              const yp = ry(tk.pos);
              return `<line x1="${dstBox.left - 4}" y1="${yp}" x2="${dstBox.left}" y2="${yp}" stroke="${BASELINE_PLOT_PALETTE.muted}" stroke-width="0.9" /><text x="${dstBox.left - 7}" y="${yp + 3.5}" text-anchor="end" font-size="10" fill="${BASELINE_PLOT_PALETTE.muted}">${escapeXml(tk.label)}</text>`;
            })
            .join("\n    ")
        : net.yTicks
            .map((tk) => `<line x1="${dstBox.left - 4}" y1="${ry(tk.pos)}" x2="${dstBox.left}" y2="${ry(tk.pos)}" stroke="${BASELINE_PLOT_PALETTE.muted}" stroke-width="0.9" />`)
            .join("\n    ");

    return `
    ${gridX}
    ${gridY}
    ${zeroL}
    <g clip-path="url(#eoStagePlotClip)">${edges}</g>
    <line x1="${dstBox.left}" y1="${dstBox.top}" x2="${dstBox.left}" y2="${dstBox.bottom}" stroke="${BASELINE_PLOT_PALETTE.muted}" stroke-width="1.0" />
    <line x1="${dstBox.left}" y1="${dstBox.bottom}" x2="${dstBox.right}" y2="${dstBox.bottom}" stroke="${BASELINE_PLOT_PALETTE.muted}" stroke-width="1.0" />
    ${nodes}
    ${xt}
    ${yt}
    <text x="${dstBox.left + dstBox.width / 2}" y="395" text-anchor="middle" font-size="11" font-weight="600" fill="${BASELINE_PLOT_PALETTE.ink}">Acquisition date</text>`;
  };

  const labelA = options.label1?.trim() || "Track a";
  const labelB = options.label2?.trim() || "Track b";
  const ref1 = net1.nodes.find((n) => n.isReference)?.dateKey ?? "-";
  const ref2 = net2.nodes.find((n) => n.isReference)?.dateKey ?? "-";

  return `<?xml version="1.0" encoding="UTF-8"?>
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${width} ${height}" width="${width}" height="${height}" font-family="Arial, Helvetica, sans-serif">
  <defs>
    <clipPath id="eoStagePlotClip">
      <rect x="0" y="${boxA.top}" width="${width}" height="${boxA.height}" />
    </clipPath>
  </defs>
  <rect width="${width}" height="${height}" fill="#ffffff" />
  <text x="24" y="24" font-size="14" font-weight="700" fill="${BASELINE_PLOT_PALETTE.ink}">${escapeXml(options.title?.trim() || "Dual-orbit spatiotemporal baseline networks")}</text>
  <circle cx="32" cy="46" r="4" fill="${BASELINE_PLOT_PALETTE.ink}" />
  <text x="42" y="49.5" font-size="10.5" fill="${BASELINE_PLOT_PALETTE.ink}">SAR acquisitions</text>
  <polygon points="${starPolygonPoints(162, 46, 6.2, 2.7)}" fill="${BASELINE_PLOT_PALETTE.rust}" />
  <text x="173" y="49.5" font-size="10.5" fill="${BASELINE_PLOT_PALETTE.ink}">Super-reference SLC</text>
  <line x1="296" y1="46" x2="316" y2="46" stroke="${BASELINE_PLOT_PALETTE.teal}" stroke-width="1.8" />
  <text x="322" y="49.5" font-size="10.5" fill="${BASELINE_PLOT_PALETTE.ink}">Track a pairs</text>
  <line x1="406" y1="46" x2="426" y2="46" stroke="${BASELINE_PLOT_PALETTE.blue}" stroke-width="1.8" />
  <text x="432" y="49.5" font-size="10.5" fill="${BASELINE_PLOT_PALETTE.ink}">Track b pairs</text>

  <text x="34" y="74" font-size="12" font-weight="700" fill="${BASELINE_PLOT_PALETTE.ink}">a</text>
  <text x="${boxA.left}" y="74" font-size="11.5" font-weight="700" fill="${BASELINE_PLOT_PALETTE.ink}">${escapeXml(labelA)} (${net1.nodes.length} SLCs, ${net1.includedCount} pairs)</text>
  <text x="${boxB.left - 34}" y="74" font-size="12" font-weight="700" fill="${BASELINE_PLOT_PALETTE.ink}">b</text>
  <text x="${boxB.left}" y="74" font-size="11.5" font-weight="700" fill="${BASELINE_PLOT_PALETTE.ink}">${escapeXml(labelB)} (${net2.nodes.length} SLCs, ${net2.includedCount} pairs)</text>

  ${remap(net1, net1.plotBox, boxA, 0)}
  ${remap(net2, net2.plotBox, boxB, 1)}
  <text transform="translate(22, ${boxA.top + boxA.height / 2}) rotate(-90)" text-anchor="middle" font-size="11" font-weight="600" fill="${BASELINE_PLOT_PALETTE.ink}">Perpendicular baseline Bperp (m)</text>
  <text x="24" y="${height - 10}" font-size="10" fill="${BASELINE_PLOT_PALETTE.muted}">Unified Bperp axis across tracks. Red stars: reference SLCs (${escapeXml(ref1)} &amp; ${escapeXml(ref2)}).</text>
</svg>`;
}

export function generateJournalBaselinePythonScript(
  network: InsarBaselineNetwork,
  meta: {
    jobName?: string;
    jobType?: string;
    trackLabel?: string;
    maxTemporalDays?: number | null;
    maxPerpBaselineM?: number | null;
    secondNetwork?: InsarBaselineNetwork | null;
    trackLabel2?: string;
    coherenceTableText?: string | null;
    coherenceTableText2?: string | null;
    coherenceThreshold?: number | null;
    showIndices?: boolean;
  } = {}
): string {
  const gammaText1 = formatGammaBperpFile(network);
  const gammaText2 = meta.secondNetwork ? formatGammaBperpFile(meta.secondNetwork) : "";
  const label1 = (meta.trackLabel || network.nodes[0]?.groupLabel || "Sentinel-1").replace(
    /\\/g,
    "/"
  );
  const label2 = (
    meta.trackLabel2 ||
    meta.secondNetwork?.nodes[0]?.groupLabel ||
    "Descending"
  ).replace(/\\/g, "/");
  const cohText1 = (meta.coherenceTableText || "").trim();
  const cohText2 = (meta.coherenceTableText2 || "").trim();
  const defaultColorBy = cohText1 ? "coherence" : "none";
  const defaultCohThresh =
    typeof meta.coherenceThreshold === "number" && Number.isFinite(meta.coherenceThreshold)
      ? meta.coherenceThreshold.toFixed(2)
      : "None";

  return `#!/usr/bin/env python3
"""
Top-journal InSAR Spatiotemporal Baseline Network Script (EOStage Publication Edition)
- Fixed millimeter publication sizing (single 145x94 mm / dual-orbit 188x98 mm)
- Restrained monochrome links by default (#007872 / #296f88); 5-stop coherence colormap when spatial coherence is provided
- Supports GAMMA 9-column bperp_file AND SARscape/ENVI Time-Position Plot txt inputs
- Embeds active EOStage GAMMA baseline data for zero-arg quick execution; pass --input / --input2 to plot external files
- Exports 300 dpi PNG + editable vector PDF (FontType 42)
"""

from __future__ import annotations

import argparse
from dataclasses import dataclass
from datetime import datetime, timedelta
from pathlib import Path

import matplotlib.dates as mdates
import matplotlib.pyplot as plt
from matplotlib.colors import LinearSegmentedColormap, Normalize
from matplotlib.ticker import AutoMinorLocator, MaxNLocator
import numpy as np

# ==============================================================================
# 0. Embedded EOStage Baseline Data & Quick Config
# ==============================================================================
EMBEDDED_GAMMA_BPERP_1 = r'''${gammaText1}'''
EMBEDDED_GAMMA_BPERP_2 = r'''${gammaText2}'''
EMBEDDED_COH_1 = r'''${cohText1}'''
EMBEDDED_COH_2 = r'''${cohText2}'''

DEFAULT_LABEL1 = ${JSON.stringify(label1)}
DEFAULT_LABEL2 = ${JSON.stringify(label2)}
DEFAULT_COLOR_BY = ${JSON.stringify(defaultColorBy)}
DEFAULT_COH_THRESH = ${defaultCohThresh}
DEFAULT_SHOW_INDICES = ${meta.showIndices ? "True" : "False"}
DEFAULT_OUTPUT = Path("out_baseline_network")
DEFAULT_DPI = 300

MM = 1.0 / 25.4
INK = "${BASELINE_PLOT_PALETTE.ink}"
MUTED = "${BASELINE_PLOT_PALETTE.muted}"
TEAL = "${BASELINE_PLOT_PALETTE.teal}"
BLUE = "${BASELINE_PLOT_PALETTE.blue}"
RUST = "${BASELINE_PLOT_PALETTE.rust}"
LINE = "${BASELINE_PLOT_PALETTE.line}"
DROPPED = "${BASELINE_PLOT_PALETTE.dropped}"

CMAP_COHERENCE = LinearSegmentedColormap.from_list(
    "pfs_coherence",
    [${BASELINE_PLOT_PALETTE.coherenceStops.map((c) => `"${c}"`).join(", ")}],
)

PFS_STYLE = {
    "font.family": "sans-serif",
    "font.sans-serif": ["DejaVu Sans", "Arial", "Helvetica"],
    "mathtext.fontset": "dejavusans",
    "font.size": 8.0,
    "axes.labelsize": 8.5,
    "axes.titlesize": 9.5,
    "axes.edgecolor": MUTED,
    "axes.labelcolor": INK,
    "text.color": INK,
    "axes.linewidth": 0.65,
    "xtick.color": MUTED,
    "ytick.color": MUTED,
    "xtick.labelsize": 7.5,
    "ytick.labelsize": 7.5,
    "xtick.major.width": 0.6,
    "ytick.major.width": 0.6,
    "xtick.minor.width": 0.45,
    "ytick.minor.width": 0.45,
    "xtick.major.size": 3.0,
    "ytick.major.size": 3.0,
    "xtick.minor.size": 1.6,
    "ytick.minor.size": 1.6,
    "axes.spines.top": False,
    "axes.spines.right": False,
    "axes.unicode_minus": False,
    "legend.frameon": False,
    "legend.fontsize": 7.2,
    "pdf.fonttype": 42,
    "ps.fonttype": 42,
    "svg.fonttype": "none",
}


@dataclass
class BaselineNetwork:
    name: str
    dates: list[datetime]
    bperp: np.ndarray
    ref_idx: int
    edges: list[tuple[int, int]]
    edge_bp: np.ndarray
    edge_dt: np.ndarray
    edge_coh: np.ndarray | None = None
    coh_is_synthetic: bool = False


def load_coherence_text(text: str) -> dict[tuple[str, str], float]:
    table: dict[tuple[str, str], float] = {}
    for raw in text.splitlines():
        ln = raw.strip()
        if not ln or ln.startswith("#"):
            continue
        parts = ln.split()
        if len(parts) >= 3:
            d1, d2 = sorted((parts[0].replace("-", "")[:8], parts[1].replace("-", "")[:8]))
            table[(d1, d2)] = float(parts[2])
    return table


def parse_baseline_text(
    text: str,
    name: str = "Sentinel-1",
    coh_text: str | None = None,
) -> BaselineNetwork:
    lines = [ln.strip() for ln in text.splitlines() if ln.strip()]
    if not lines:
        raise ValueError("Baseline input text is empty.")

    if any("Time-Position Plot" in ln or "Number of vertex" in ln for ln in lines[:10]):
        num_vertices, super_ref_raw, start_idx = 0, None, 0
        for i, ln in enumerate(lines):
            if "Number of vertex" in ln:
                num_vertices = int(ln.split("=")[1].strip())
            elif "Super Reference Label" in ln:
                val = ln.split("=")[1].strip()
                if val:
                    super_ref_raw = int(val)
            elif "Outlayers Vertex Label" in ln:
                start_idx = i + 1
                break
        raw_nodes: dict[int, tuple[datetime, float]] = {}
        for ln in lines[start_idx : start_idx + num_vertices]:
            parts = ln.split()
            if len(parts) >= 3:
                raw_nodes[int(parts[0])] = (datetime.strptime(parts[1].replace("-", "")[:8], "%Y%m%d"), float(parts[2]))
        raw_edges: set[tuple[int, int]] = set()
        for ln in lines[start_idx + num_vertices :]:
            parts = ln.split()
            if len(parts) == 2:
                u, v = int(parts[0]), int(parts[1])
                if u in raw_nodes and v in raw_nodes and u != v:
                    raw_edges.add((min(u, v), max(u, v)))
        sorted_raw = sorted(raw_nodes.keys(), key=lambda k: raw_nodes[k][0])
        raw_to_idx = {k: i for i, k in enumerate(sorted_raw)}
        dates = [raw_nodes[k][0] for k in sorted_raw]
        bperp = np.array([raw_nodes[k][1] for k in sorted_raw], dtype=float)
        ref_idx = raw_to_idx[super_ref_raw] if super_ref_raw in raw_to_idx else int(np.argmin(np.abs(bperp)))
        edges = sorted((raw_to_idx[u], raw_to_idx[v]) for u, v in raw_edges)
    else:
        scene_map: dict[str, tuple[datetime, float]] = {}
        pair_keys: set[tuple[str, str]] = set()
        for ln in lines:
            if ln.startswith("#"):
                continue
            parts = ln.split()
            if len(parts) < 9:
                continue
            try:
                int(parts[0])
                d1, d2 = parts[1].replace("-", "")[:8], parts[2].replace("-", "")[:8]
                dt1, dt2 = datetime.strptime(d1, "%Y%m%d"), datetime.strptime(d2, "%Y%m%d")
                bp1, bp2 = float(parts[7]), float(parts[8])
            except ValueError:
                continue
            scene_map.setdefault(d1, (dt1, bp1))
            scene_map.setdefault(d2, (dt2, bp2))
            if d1 != d2:
                pair_keys.add(tuple(sorted((d1, d2))))
        sorted_keys = sorted(scene_map.keys())
        key_to_idx = {k: i for i, k in enumerate(sorted_keys)}
        dates = [scene_map[k][0] for k in sorted_keys]
        bperp = np.array([scene_map[k][1] for k in sorted_keys], dtype=float)
        ref_idx = int(np.argmin(np.abs(bperp)))
        edges = sorted((key_to_idx[a], key_to_idx[b]) for a, b in pair_keys)

    edge_bp = np.array([abs(bperp[v] - bperp[u]) for u, v in edges], dtype=float) if edges else np.array([0.0])
    edge_dt = np.array([abs((dates[v] - dates[u]).days) for u, v in edges], dtype=float) if edges else np.array([0.0])
    net = BaselineNetwork(name, dates, bperp, ref_idx, edges, edge_bp, edge_dt)
    if coh_text and coh_text.strip():
        table = load_coherence_text(coh_text)
        net.edge_coh = np.array(
            [table.get(tuple(sorted((dates[u].strftime("%Y%m%d"), dates[v].strftime("%Y%m%d")))), np.nan) for u, v in edges],
            dtype=float,
        )
    return net


def _draw_single_axis(
    ax: plt.Axes,
    net: BaselineNetwork,
    color_by: str,
    norm_coh: Normalize | None = None,
    coh_thresh: float | None = None,
    line_color: str = TEAL,
    show_indices: bool = False,
) -> None:
    ax.axhline(0.0, color=LINE, linestyle="--", linewidth=0.85, zorder=1)
    ax.grid(True, which="major", linestyle=":", linewidth=0.55, color=LINE, zorder=0)

    if color_by == "coherence" and net.edge_coh is not None and norm_coh is not None:
        order = np.argsort(np.nan_to_num(net.edge_coh, nan=-1.0))
        for idx in order:
            u, v = net.edges[idx]
            g = net.edge_coh[idx]
            if np.isnan(g) or (coh_thresh is not None and g < coh_thresh):
                ax.plot([net.dates[u], net.dates[v]], [net.bperp[u], net.bperp[v]], color=DROPPED, linewidth=0.75, linestyle="--", alpha=0.78, zorder=2)
            else:
                ax.plot([net.dates[u], net.dates[v]], [net.bperp[u], net.bperp[v]], color=CMAP_COHERENCE(norm_coh(g)), linewidth=1.05, alpha=0.88, solid_capstyle="round", zorder=3)
    else:
        for u, v in net.edges:
            ax.plot([net.dates[u], net.dates[v]], [net.bperp[u], net.bperp[v]], color=line_color, linewidth=0.90, alpha=0.68, solid_capstyle="round", zorder=2)

    normal_mask = np.ones(len(net.dates), dtype=bool)
    normal_mask[net.ref_idx] = False
    normal_dates = [net.dates[i] for i in range(len(net.dates)) if normal_mask[i]]
    ax.scatter(normal_dates, net.bperp[normal_mask], s=22, facecolor=INK, edgecolor="white", linewidth=0.65, zorder=5)
    ax.scatter([net.dates[net.ref_idx]], [net.bperp[net.ref_idx]], s=115, marker="*", facecolor=RUST, edgecolor="white", linewidth=0.6, zorder=7)

    if show_indices and len(net.dates) <= 36:
        for i, (dt_obj, bp_val) in enumerate(zip(net.dates, net.bperp), start=1):
            ax.annotate(str(i), xy=(dt_obj, bp_val), xytext=(0, 4.2), textcoords="offset points", ha="center", va="bottom", fontsize=6.0, color=MUTED, zorder=6)

    d_span = max((net.dates[-1] - net.dates[0]).days, 30)
    ax.set_xlim(net.dates[0] - timedelta(days=0.06 * d_span), net.dates[-1] + timedelta(days=0.06 * d_span))
    bp_lo, bp_hi = float(net.bperp.min()), float(net.bperp.max())
    dy = max(bp_hi - bp_lo, 40.0)
    ax.set_ylim(bp_lo - 0.14 * dy, bp_hi + 0.15 * dy)
    ax.xaxis.set_major_locator(mdates.AutoDateLocator(minticks=4, maxticks=7))
    ax.xaxis.set_major_formatter(mdates.DateFormatter("%Y-%m"))
    ax.yaxis.set_major_locator(MaxNLocator(5))
    ax.yaxis.set_minor_locator(AutoMinorLocator(2))
    for lbl in ax.get_xticklabels():
        lbl.set_rotation(25)
        lbl.set_ha("right")
    ax.set_xlabel("Acquisition date")
    ax.set_ylabel(r"Perpendicular baseline $B_\\perp$ (m)")


def plot_baseline_network(
    net1: BaselineNetwork,
    out_base: Path,
    net2: BaselineNetwork | None = None,
    color_by: str = "none",
    coh_thresh: float | None = None,
    coh_vmin: float = 0.2,
    coh_vmax: float = 0.95,
    show_indices: bool = False,
    dpi: int = 300,
) -> None:
    use_coh = color_by == "coherence" and net1.edge_coh is not None
    norm_coh = Normalize(vmin=coh_vmin, vmax=coh_vmax) if use_coh else None

    with plt.rc_context(PFS_STYLE):
        if net2 is None:
            fig = plt.figure(figsize=(145 * MM, 94 * MM), facecolor="white")
            right_edge = 0.845 if use_coh else 0.955
            ax = fig.add_axes([0.115, 0.20, right_edge - 0.115, 0.56])
            _draw_single_axis(ax, net1, "coherence" if use_coh else "none", norm_coh=norm_coh, coh_thresh=coh_thresh, line_color=TEAL, show_indices=show_indices)
            handles = [
                plt.Line2D([0], [0], marker="o", color="w", markerfacecolor=INK, markeredgecolor="white", ms=5.5, label=f"SLCs (n = {len(net1.dates)})"),
                plt.Line2D([0], [0], marker="*", color="w", markerfacecolor=RUST, markeredgecolor="white", ms=8.8, label=f"Ref. ({net1.dates[net1.ref_idx].strftime('%Y-%m-%d')})"),
            ]
            if not use_coh:
                handles.append(plt.Line2D([0], [0], color=TEAL, lw=1.2, label=f"Pairs (n = {len(net1.edges)})"))
            elif coh_thresh is not None:
                handles.append(plt.Line2D([0], [0], color=DROPPED, lw=0.9, ls="--", label=rf"$\\bar{{\\gamma}} < {coh_thresh:.2f}$ (dropped)"))
            fig.text(0.04, 0.935, f"Spatiotemporal baseline network ({net1.name})", fontsize=10.4, weight="bold", color=INK)
            fig.legend(handles=handles, loc="center left", bbox_to_anchor=(0.035, 0.855), ncol=len(handles), frameon=False, fontsize=7.0, columnspacing=1.0)
            if use_coh and norm_coh is not None:
                cax = fig.add_axes([0.870, 0.20, 0.018, 0.56])
                sm = plt.cm.ScalarMappable(cmap=CMAP_COHERENCE, norm=norm_coh)
                sm.set_array([])
                cb = fig.colorbar(sm, cax=cax)
                cb.outline.set_linewidth(0.5)
                cb.set_label(r"Mean spatial coherence $\\bar{\\gamma}$", fontsize=7.5)
                cb.ax.tick_params(labelsize=6.7)
            cap = rf"$|B_\\perp|$ range: {net1.edge_bp.min():.1f}–{net1.edge_bp.max():.1f} m; $|\\Delta T|$ range: {net1.edge_dt.min():.0f}–{net1.edge_dt.max():.0f} days."
            fig.text(0.04, 0.022, cap, fontsize=6.4, color=MUTED)
        else:
            fig = plt.figure(figsize=(188 * MM, 98 * MM), facecolor="white")
            ax_a = fig.add_axes([0.072, 0.20, 0.375 if use_coh else 0.415, 0.54])
            ax_b = fig.add_axes([0.515 if use_coh else 0.545, 0.20, 0.375 if use_coh else 0.415, 0.54])
            _draw_single_axis(ax_a, net1, "coherence" if use_coh else "none", norm_coh=norm_coh, coh_thresh=coh_thresh, line_color=TEAL, show_indices=show_indices)
            _draw_single_axis(ax_b, net2, "coherence" if use_coh else "none", norm_coh=norm_coh, coh_thresh=coh_thresh, line_color=BLUE, show_indices=show_indices)
            y_lo = min(ax_a.get_ylim()[0], ax_b.get_ylim()[0])
            y_hi = max(ax_a.get_ylim()[1], ax_b.get_ylim()[1])
            ax_a.set_ylim(y_lo, y_hi)
            ax_b.set_ylim(y_lo, y_hi)
            ax_b.set_ylabel("")
            handles = [
                plt.Line2D([0], [0], marker="o", color="w", markerfacecolor=INK, markeredgecolor="white", ms=5.5, label="SAR acquisitions"),
                plt.Line2D([0], [0], marker="*", color="w", markerfacecolor=RUST, markeredgecolor="white", ms=8.8, label="Super-reference SLC"),
            ]
            if not use_coh:
                handles.append(plt.Line2D([0], [0], color=TEAL, lw=1.2, label="Track a pairs"))
                handles.append(plt.Line2D([0], [0], color=BLUE, lw=1.2, label="Track b pairs"))
            elif coh_thresh is not None:
                handles.append(plt.Line2D([0], [0], color=DROPPED, lw=0.9, ls="--", label=rf"$\\bar{{\\gamma}} < {coh_thresh:.2f}$ (dropped)"))
            title = "Dual-orbit baseline networks (colored by coherence)" if use_coh else "Dual-orbit spatiotemporal baseline networks"
            fig.text(0.030, 0.942, title, fontsize=11.0, weight="bold", color=INK)
            fig.legend(handles=handles, loc="center left", bbox_to_anchor=(0.025, 0.875), ncol=len(handles), frameon=False, fontsize=7.1, columnspacing=1.2)
            if use_coh and norm_coh is not None:
                cax = fig.add_axes([0.912, 0.20, 0.014, 0.54])
                sm = plt.cm.ScalarMappable(cmap=CMAP_COHERENCE, norm=norm_coh)
                sm.set_array([])
                cb = fig.colorbar(sm, cax=cax)
                cb.outline.set_linewidth(0.5)
                cb.set_label(r"Mean spatial coherence $\\bar{\\gamma}$", fontsize=7.4)
                cb.ax.tick_params(labelsize=6.6)
            fig.text(0.030, 0.798, "a", fontsize=10.6, weight="bold", color=INK)
            fig.text(0.072, 0.798, f"{net1.name} ({len(net1.dates)} SLCs, {len(net1.edges)} pairs)", fontsize=8.0, weight="bold", color=INK)
            pos_b = ax_b.get_position()
            fig.text(pos_b.x0 - 0.042, 0.798, "b", fontsize=10.6, weight="bold", color=INK)
            fig.text(pos_b.x0, 0.798, f"{net2.name} ({len(net2.dates)} SLCs, {len(net2.edges)} pairs)", fontsize=8.0, weight="bold", color=INK)
            cap = rf"Unified $B_\\perp$ axis across tracks. Red stars: reference SLCs ({net1.dates[net1.ref_idx].strftime('%Y-%m-%d')} & {net2.dates[net2.ref_idx].strftime('%Y-%m-%d')})."
            fig.text(0.030, 0.020, cap, fontsize=6.4, color=MUTED)

        out_base.parent.mkdir(parents=True, exist_ok=True)
        pdf_path = out_base.with_suffix(".pdf")
        png_path = out_base.with_suffix(".png")
        fig.savefig(pdf_path, facecolor="white")
        fig.savefig(png_path, dpi=dpi, facecolor="white")
        plt.close(fig)
        print(f"[OK] Saved PNG={png_path} PDF={pdf_path}")


def main() -> None:
    parser = argparse.ArgumentParser(description="Top-journal InSAR Spatiotemporal Baseline Network Script")
    parser.add_argument("--input", type=Path, default=None, help="Track 1 baseline file (GAMMA bperp_file or ENVI Time-Position txt)")
    parser.add_argument("--input2", type=Path, default=None, help="Optional Track 2 baseline file for dual-orbit side-by-side plot")
    parser.add_argument("--label1", type=str, default=DEFAULT_LABEL1)
    parser.add_argument("--label2", type=str, default=DEFAULT_LABEL2)
    parser.add_argument("--color-by", choices=["none", "coherence"], default=DEFAULT_COLOR_BY)
    parser.add_argument("--coh-file", type=Path, default=None, help="3-column coherence table (YYYYMMDD YYYYMMDD coherence)")
    parser.add_argument("--coh-file2", type=Path, default=None)
    parser.add_argument("--coh-thresh", type=float, default=DEFAULT_COH_THRESH)
    parser.add_argument("--coh-vmin", type=float, default=0.2)
    parser.add_argument("--coh-vmax", type=float, default=0.95)
    parser.add_argument("--show-indices", action="store_true", default=DEFAULT_SHOW_INDICES)
    parser.add_argument("-o", "--output", type=Path, default=DEFAULT_OUTPUT)
    parser.add_argument("--dpi", type=int, default=DEFAULT_DPI)
    args = parser.parse_args()

    raw1 = args.input.read_text(encoding="utf-8", errors="ignore") if args.input else EMBEDDED_GAMMA_BPERP_1
    coh1 = args.coh_file.read_text(encoding="utf-8", errors="ignore") if args.coh_file else (EMBEDDED_COH_1 or None)
    net1 = parse_baseline_text(raw1, name=args.label1, coh_text=coh1)

    raw2 = args.input2.read_text(encoding="utf-8", errors="ignore") if args.input2 else (EMBEDDED_GAMMA_BPERP_2 if args.input is None and EMBEDDED_GAMMA_BPERP_2.strip() else None)
    coh2 = args.coh_file2.read_text(encoding="utf-8", errors="ignore") if args.coh_file2 else (EMBEDDED_COH_2 or None)
    net2 = parse_baseline_text(raw2, name=args.label2, coh_text=coh2) if raw2 and raw2.strip() else None

    plot_baseline_network(
        net1=net1,
        out_base=args.output,
        net2=net2,
        color_by="coherence" if (args.color_by == "coherence" or args.coh_file is not None) and net1.edge_coh is not None else "none",
        coh_thresh=args.coh_thresh,
        coh_vmin=args.coh_vmin,
        coh_vmax=args.coh_vmax,
        show_indices=args.show_indices,
        dpi=args.dpi,
    )


if __name__ == "__main__":
    main()
`;
}

export interface MintpyReadyBatchSummary {
  batchName: string;
  jobCount: number;
  readyCount: number;
  totalBytes: number;
  hasConncompAll: boolean;
  jobTypes: string[];
  latestDownloadedAt: string;
  jobs: Hyp3TrackedJob[];
}

export function groupMintpyReadyBatches(
  jobs: readonly Hyp3TrackedJob[]
): MintpyReadyBatchSummary[] {
  const map = new Map<string, MintpyReadyBatchSummary>();
  for (const item of jobs) {
    if (item.job.status_code !== "SUCCEEDED") continue;
    const files = Object.values(item.local_downloads);
    const readyFiles = files.filter(
      (f) => f.exists_on_disk && f.product_manifest?.mintpy_ready
    );
    if (readyFiles.length === 0) continue;

    const batchName =
      item.local_project_name?.trim() ||
      item.job.name?.trim() ||
      item.job.job_id.slice(0, 8);
    const cur = map.get(batchName) ?? {
      batchName,
      jobCount: 0,
      readyCount: 0,
      totalBytes: 0,
      hasConncompAll: true,
      jobTypes: [],
      latestDownloadedAt: "",
      jobs: [],
    };
    cur.jobCount += 1;
    cur.readyCount += readyFiles.length;
    for (const f of readyFiles) {
      cur.totalBytes += f.bytes_written || 0;
      if (!f.product_manifest?.mintpy_has_conncomp) {
        cur.hasConncompAll = false;
      }
      if (f.downloaded_at > cur.latestDownloadedAt) {
        cur.latestDownloadedAt = f.downloaded_at;
      }
    }
    if (!cur.jobTypes.includes(item.job.job_type)) {
      cur.jobTypes.push(item.job.job_type);
    }
    cur.jobs.push(item);
    map.set(batchName, cur);
  }
  return [...map.values()].sort((a, b) =>
    b.latestDownloadedAt.localeCompare(a.latestDownloadedAt)
  );
}

export function generateMintpyPrepBundle(
  batchName: string,
  options: {
    useGacos: boolean;
    tropoMethod?: "pyaps" | "opera" | "gacos" | "height_correlation" | "no";
    unwrapErrorMethod?: "no" | "bridging" | "phase_closure" | "bridging_phase_closure";
    outputDir?: string | null;
    batchRootGlob?: string;
    hasConncomp?: boolean;
    hasLvPhi?: boolean;
  }
): { cfgText: string; prepScriptText: string } {
  const safeBatch = batchName.replace(/[^a-zA-Z0-9._-]+/g, "_") || "hyp3_stack";
  const baseDir = options.outputDir?.trim() || "./hyp3_downloads";
  const customClipGlob = options.batchRootGlob?.trim();
  const clipPrefix = customClipGlob
    ? customClipGlob.endsWith("*")
      ? customClipGlob
      : `${customClipGlob}[!.]*`
    : `./aligned_${safeBatch}/[!.]*/[!.]*`;
  const hasConncomp = options.hasConncomp ?? true;
  const hasLvPhi = options.hasLvPhi ?? false;
  const tropoMethod = options.tropoMethod ?? (options.useGacos ? "gacos" : "pyaps");
  const unwrapMethod = options.unwrapErrorMethod ?? "no";
  const tropoLines =
    tropoMethod === "pyaps"
      ? "mintpy.troposphericDelay.method = pyaps\nmintpy.troposphericDelay.weatherModel = ERA5"
      : tropoMethod === "opera"
        ? "mintpy.troposphericDelay.method = opera"
        : tropoMethod === "gacos"
          ? "mintpy.troposphericDelay.method = gacos\nmintpy.troposphericDelay.gacosDir = ./GACOS"
          : tropoMethod === "height_correlation"
            ? "mintpy.troposphericDelay.method = height_correlation"
            : "mintpy.troposphericDelay.method = no";

  const cfgText = `# EOStage generated MintPy configuration for HyP3 batch: ${batchName}
# Run inside Conda/Python environment with MintPy >= 1.5.2:
#   1) python3 prepare_hyp3_for_mintpy.py --input-dir "${baseDir}" --work-dir "./aligned_${safeBatch}"
#   2) smallbaselineApp.py smallbaselineApp.cfg

########## 1. Load Data (ASF HyP3) ##########
mintpy.load.processor         = hyp3
mintpy.load.updateMode        = yes
mintpy.load.compression       = default

mintpy.load.unwFile           = ${clipPrefix}_unw_phase_clip.tif
mintpy.load.corFile           = ${clipPrefix}_corr_clip.tif
mintpy.load.connCompFile      = ${hasConncomp ? `${clipPrefix}_conncomp_clip.tif` : "None"}
mintpy.load.demFile           = ${clipPrefix}_dem_clip.tif
mintpy.load.incAngleFile      = ${clipPrefix}_lv_theta_clip.tif
mintpy.load.azAngleFile       = ${hasLvPhi ? `${clipPrefix}_lv_phi_clip.tif` : "None"}
mintpy.load.waterMaskFile     = ${clipPrefix}_water_mask_clip.tif

########## 2. Network & Reference ##########
mintpy.network.coherenceBased = no
mintpy.network.minCoherence   = 0.35
mintpy.networkInversion.weightFunc = var
mintpy.networkInversion.minNormVelocity = yes

########## 3. Unwrapping Error & Troposphere ##########
mintpy.solidEarthTides        = no
mintpy.unwrapError.method     = ${unwrapMethod === "bridging_phase_closure" ? "bridging+phase_closure" : unwrapMethod}
${unwrapMethod === "bridging" || unwrapMethod === "bridging_phase_closure" ? "mintpy.unwrapError.connCompMinArea = 100\nmintpy.unwrapError.bridgePtsRadius = 5\n" : ""}${tropoLines}
mintpy.topographicResidual    = yes
mintpy.deramp                 = linear
`;

  const prepScriptText = `#!/usr/bin/env python3
"""
Prepare ASF HyP3 ZIP products for MintPy (extract + clip to common overlap grid).
Generated by EOStage for batch: ${batchName}
Dependencies: osgeo.gdal (or rasterio) + numpy
"""

from __future__ import annotations

import argparse
import os
import zipfile
from pathlib import Path
from osgeo import gdal

gdal.UseExceptions()

LAYER_SUFFIXES = (
    "_unw_phase.tif",
    "_corr.tif",
    "_conncomp.tif",
    "_dem.tif",
    "_lv_theta.tif",
    "_lv_phi.tif",
    "_water_mask.tif",
)


def is_ignored_name(path: Path) -> bool:
    """Ignore hidden files and macOS AppleDouble ._* sidecars on ExFAT."""
    return path.name.startswith(".")


def remove_appledouble_sidecars(root: Path) -> int:
    if root.is_symlink() or not root.is_dir():
        return 0
    removed = 0
    for dirpath, _dirnames, filenames in os.walk(root, followlinks=False):
        if Path(dirpath).is_symlink():
            continue
        for fname in filenames:
            if not fname.startswith("._"):
                continue
            path = Path(dirpath) / fname
            try:
                if path.is_symlink() or path.is_file():
                    path.unlink()
                    removed += 1
            except OSError:
                pass
    return removed


def extract_zips(input_dir: Path, unzip_dir: Path) -> list[Path]:
    unzip_dir.mkdir(parents=True, exist_ok=True)
    extracted = []
    for zpath in sorted(input_dir.rglob("*.zip")):
        if is_ignored_name(zpath):
            continue
        target = unzip_dir / zpath.stem
        if not target.exists():
            with zipfile.ZipFile(zpath, "r") as zf:
                zf.extractall(target)
            remove_appledouble_sidecars(target)
        extracted.append(target)
    return extracted


def compute_common_bounds(tifs: list[Path]):
    lefts, bottoms, rights, tops = [], [], [], []
    srs_wkt = None
    x_res, y_res = None, None
    for tif in tifs:
        ds = gdal.Open(str(tif), gdal.GA_ReadOnly)
        if ds is None:
            continue
        gt = ds.GetGeoTransform()
        w, h = ds.RasterXSize, ds.RasterYSize
        if srs_wkt is None:
            srs_wkt = ds.GetProjection()
            x_res = abs(gt[1])
            y_res = abs(gt[5])
        x0, y1 = gt[0], gt[3]
        x1 = x0 + w * gt[1]
        y0 = y1 + h * gt[5]
        lefts.append(min(x0, x1))
        rights.append(max(x0, x1))
        bottoms.append(min(y0, y1))
        tops.append(max(y0, y1))
    bounds = (max(lefts), max(bottoms), min(rights), min(tops))
    if bounds[0] >= bounds[2] or bounds[1] >= bounds[3]:
        raise RuntimeError(f"Empty spatial intersection across HyP3 files: {bounds}")
    return bounds, srs_wkt, x_res, y_res


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--input-dir", type=Path, required=True)
    parser.add_argument("--work-dir", type=Path, default=Path("./aligned_${safeBatch}"))
    args = parser.parse_args()

    remove_appledouble_sidecars(args.work_dir)
    extracted_dirs = [
        d for d in extract_zips(args.input_dir, args.work_dir / "_unzipped") if not is_ignored_name(d)
    ]
    corrs = [
        next((p for p in d.rglob("*_corr.tif") if not is_ignored_name(p)), None)
        for d in extracted_dirs
    ]
    corrs = [p for p in corrs if p is not None]
    if not corrs:
        raise SystemExit("No *_corr.tif found under input directory.")

    (xmin, ymin, xmax, ymax), srs_wkt, xres, yres = compute_common_bounds(corrs)
    print(f"Common grid bounds: {xmin:.2f}, {ymin:.2f}, {xmax:.2f}, {ymax:.2f} (res={xres}m)")

    for d in extracted_dirs:
        out_dir = args.work_dir / d.name
        out_dir.mkdir(parents=True, exist_ok=True)
        for tif in sorted(d.rglob("*.tif")):
            if is_ignored_name(tif) or not any(tif.name.endswith(sfx) for sfx in LAYER_SUFFIXES):
                continue
            out_tif = out_dir / tif.name.replace(".tif", "_clip.tif")
            if out_tif.exists():
                continue
            resample = "near" if ("conncomp" in tif.name or "water_mask" in tif.name) else "bilinear"
            gdal.Warp(
                str(out_tif),
                str(tif),
                outputBounds=[xmin, ymin, xmax, ymax],
                xRes=xres,
                yRes=yres,
                dstSRS=srs_wkt,
                resampleAlg=resample,
                creationOptions=["COMPRESS=DEFLATE", "TILED=YES"],
            )
    remove_appledouble_sidecars(args.work_dir)
    print(f"Aligned products ready under {args.work_dir}. Next: smallbaselineApp.py smallbaselineApp.cfg")


if __name__ == "__main__":
    main()
`;

  return { cfgText, prepScriptText };
}

export function triggerTextFileDownload(
  filename: string,
  content: string,
  mimeType = "text/plain;charset=utf-8"
): boolean {
  if (typeof document === "undefined" || typeof URL === "undefined") {
    return false;
  }
  if (typeof URL.createObjectURL !== "function") {
    return false;
  }
  const blob = new Blob([content], { type: mimeType });
  const href = URL.createObjectURL(blob);
  const link = document.createElement("a");
  link.href = href;
  link.download = filename;
  link.style.display = "none";
  document.body.appendChild(link);
  link.click();
  document.body.removeChild(link);
  window.setTimeout(() => {
    URL.revokeObjectURL?.(href);
  }, 500);
  return true;
}
