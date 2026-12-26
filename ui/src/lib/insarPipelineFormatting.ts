import type { IfgStackSummary } from "../shell/api/ifgManifest.ts";
import {
  buildInsarBaselineNetwork,
  type BaselineInputPair,
  type InsarBaselineNetwork,
} from "./insarBaselinePlot.ts";
import type { Hyp3Candidate } from "../shell/api/hyp3.ts";

/**
 * Formats a stage or total run duration using human-readable tabular units:
 * - `< 60_000ms` -> `0.8s`, `46.4s`
 * - `>= 60_000ms` -> `2m 15s`
 */
export function formatPipelineDuration(durationMs: number | null | undefined): string {
  if (durationMs === null || durationMs === undefined || !Number.isFinite(durationMs) || durationMs < 0) {
    return "";
  }
  const totalSec = durationMs / 1000;
  if (totalSec < 60) {
    return `${totalSec.toFixed(1)}s`;
  }
  const wholeSec = Math.floor(totalSec);
  const mins = Math.floor(wholeSec / 60);
  const secs = wholeSec % 60;
  return `${mins}m ${secs}s`;
}

export interface SanitizedPipelineLogLine {
  text: string;
  utmNote: string | null;
}

const SAFE_ARTIFACT_EXT_RE =
  /\.(?:tif|tiff|h5|hdf5|he5|nc|json|txt|cfg|png|jpg|jpeg|svg|csv|tsv|gpkg|shp|dbf|prj|shx|md|py|sh|ps1|ztd|rsc|log|xml|yaml|yml)$/i;

const SCIENTIFIC_UNIT_TOKENS = new Set([
  "mm/yr",
  "cm/yr",
  "m/yr",
  "mm/year",
  "cm/year",
  "m/year",
  "mm/s",
  "m/s",
  "km/h",
  "rad/m",
  "rad/yr",
  "rad/day",
  "px/s",
  "mb/s",
  "gb/s",
  "kb/s",
]);

const REF_LAT_RE = /['"]?REF_LAT['"]?\s*[:=]\s*['"]?(-?\d+(?:\.\d+)?)['"]?/i;
const REF_LON_RE = /['"]?REF_LON['"]?\s*[:=]\s*['"]?(-?\d+(?:\.\d+)?)['"]?/i;

function replaceWorkspacePrefix(line: string, workspaceDir: string): string {
  const trimmed = workspaceDir.trim().replace(/[\\/]+$/, "");
  if (!trimmed) return line;
  const posixWs = trimmed.replace(/\\/g, "/");
  const winWs = trimmed.replace(/\//g, "\\");
  let out = line;
  for (const variant of new Set([trimmed, posixWs, winWs])) {
    if (variant.length < 3) continue;
    if (out.includes(`${variant}/`)) {
      out = out.split(`${variant}/`).join("$WS/");
    }
    if (out.includes(`${variant}\\`)) {
      out = out.split(`${variant}\\`).join("$WS/");
    }
    if (out.includes(variant)) {
      out = out.split(variant).join("$WS");
    }
  }
  return out;
}

function shortenPathMatch(rawPath: string): string {
  const normalized = rawPath.replace(/\\/g, "/").replace(/\/+$/, "");
  const parts = normalized.split("/").filter(Boolean);
  if (parts.length === 0) return "<local-path>/";
  const tail = parts[parts.length - 1];
  if (tail && !tail.startsWith(".") && SAFE_ARTIFACT_EXT_RE.test(tail)) {
    return `<local-path>/${tail}`;
  }
  return "<local-path>/";
}

/**
 * Formats a local directory path for compact UI display without leaking
 * parent user/machine folders: normalizes slashes and returns `…/${tail}` for
 * the final non-dotfile segment, falling back to `<local-path>/` when empty.
 */
export function formatSanitizedDirDisplay(rawPath: string): string {
  const normalized = rawPath.trim().replace(/\\/g, "/").replace(/\/+$/, "");
  if (!normalized) return "<local-path>/";
  const parts = normalized.split("/").filter(Boolean);
  if (parts.length === 0) return "<local-path>/";
  const tail = parts[parts.length - 1];
  if (!tail || tail.startsWith(".")) return "<local-path>/";
  if (/^[A-Za-z]:$/.test(tail)) return "<local-path>/";
  return `…/${tail}`;
}

function maskLocalLogPaths(input: string): string {
  let out = input;
  // 1. Quoted absolute paths, including ones containing spaces.
  out = out.replace(
    /(["'])((?:[A-Za-z]:[\\/]|\\\\|~\/|\/)[^"'\r\n]*)\1/g,
    (full, quote: string, inner: string) => {
      // Preserve simple quoted scientific tokens like "mm/yr" or single non-path word.
      if (!inner.includes("/") && !inner.includes("\\")) return full;
      if (SCIENTIFIC_UNIT_TOKENS.has(inner.trim().toLowerCase())) return full;
      if (/^https?:\/\//i.test(inner)) return full;
      // Ignore short single-slash non-file tokens like "/a" when unquoted style.
      if (inner.startsWith("/") && !inner.slice(1).includes("/") && !SAFE_ARTIFACT_EXT_RE.test(inner)) {
        return full;
      }
      return `${quote}${shortenPathMatch(inner)}${quote}`;
    },
  );
  // 2. Windows drive and UNC paths (unquoted). Drive letter must not follow another letter (`https:`).
  out = out.replace(
    /(?<![A-Za-z0-9])(?:[A-Za-z]:[\\/][^\s"'`<>|]*|\\\\[^\s"'`<>|]+)/g,
    (match) => shortenPathMatch(match),
  );
  // 3. Home-relative paths (`~/...`).
  out = out.replace(
    /(?<![\w:/])~\/[^\s"'`<>|]*/g,
    (match) => shortenPathMatch(match),
  );
  // 4. Multi-segment POSIX absolute paths (not inside URLs, `$WS/`, or `<local-path>/`).
  out = out.replace(
    /(?<![\w:/$>])(?:\/[A-Za-z0-9._-]+){2,}\/?/g,
    (match) => {
      if (SCIENTIFIC_UNIT_TOKENS.has(match.trim().toLowerCase())) return match;
      return shortenPathMatch(match);
    },
  );
  // 5. Single-segment POSIX file paths (not inside URLs, `$WS/`, or `<local-path>/`).
  out = out.replace(
    /(?<![\w:/$>])\/[A-Za-z0-9._-]+\.[A-Za-z0-9]{1,8}\b/g,
    (match) => shortenPathMatch(match),
  );
  return out;
}

/**
 * Strips machine-local absolute paths from raw MintPy/worker log lines before
 * rendering in the UI, and flags UTM meter coordinates falsely labeled as
 * `REF_LAT` / `REF_LON` by MintPy's stdout dump.
 */
export function sanitizePipelineLogLine(
  rawLine: string,
  workspaceDir?: string | null,
): SanitizedPipelineLogLine {
  let text = rawLine;
  if (workspaceDir) {
    text = replaceWorkspacePrefix(text, workspaceDir);
  }
  text = maskLocalLogPaths(text);

  let hasUtmLat = false;
  let hasUtmLon = false;
  const latMatch = text.match(REF_LAT_RE);
  if (latMatch) {
    const val = Number.parseFloat(latMatch[1]);
    if (Number.isFinite(val) && Math.abs(val) > 90) {
      hasUtmLat = true;
    }
  }
  const lonMatch = text.match(REF_LON_RE);
  if (lonMatch) {
    const val = Number.parseFloat(lonMatch[1]);
    if (Number.isFinite(val) && Math.abs(val) > 180) {
      hasUtmLon = true;
    }
  }

  let utmNote: string | null = null;
  if (hasUtmLat && hasUtmLon) {
    utmNote = "UTM meters (REF_LAT/REF_LON)";
  } else if (hasUtmLat) {
    utmNote = "UTM northing (m)";
  } else if (hasUtmLon) {
    utmNote = "UTM easting (m)";
  }

  return { text, utmNote };
}

/**
 * Maps backend preflight event names into honest Stage 01 sub-stage identifiers.
 */
export function resolveWorkspacePrepareSubstage(
  currentStep: string | null | undefined,
): "probe" | "clip_align" | null {
  if (currentStep === "probe") return "probe";
  if (currentStep === "clip_align") return "clip_align";
  return null;
}

/**
 * Single source of truth for `InSAR 知微` completed step counting: includes
 * completed, cached, and disabled/bypassed steps so skipped nodes are never
 * under-counted as pending.
 */
export function countCompletedInsarSteps(
  stageRecords: ReadonlyArray<{ step: string; status: string }>,
): string[] {
  return stageRecords
    .filter(
      (record) =>
        record.status === "completed" ||
        record.status === "cached" ||
        record.status === "skipped_cached" ||
        record.status === "skipped_disabled" ||
        record.status === "skipped",
    )
    .map((record) => record.step);
}

export type StackLayerKey = "unw_phase" | "corr" | "dem" | "lv_theta" | "conncomp";

export interface StackLayerCompletenessItem {
  key: StackLayerKey;
  present: number;
  total: number;
  required: boolean;
  complete: boolean;
}

/**
 * Summarizes real per-layer completeness across a manifest stack for Step 03.
 */
export function summarizeStackLayerCompleteness(
  stack: IfgStackSummary,
): StackLayerCompletenessItem[] {
  const products = stack.products ?? [];
  const total = products.length > 0 ? products.length : Math.max(0, stack.product_count);
  const specs: ReadonlyArray<{ key: StackLayerKey; required: boolean }> = [
    { key: "unw_phase", required: true },
    { key: "corr", required: true },
    { key: "dem", required: true },
    { key: "lv_theta", required: true },
    { key: "conncomp", required: false },
  ];

  return specs.map(({ key, required }) => {
    let present = 0;
    if (products.length > 0) {
      present = products.filter((p) => Boolean(p.layers?.[key])).length;
    } else if (total > 0) {
      if (key === "conncomp") {
        present = stack.has_conncomp_all ? total : 0;
      } else {
        present = Math.max(0, Math.min(total, stack.ready_product_count));
      }
    }
    return {
      key,
      present,
      total,
      required,
      complete: total > 0 && present === total,
    };
  });
}

function normalizeIsoDate(raw: string | null | undefined): string | null {
  if (!raw) return null;
  const digits = raw.replace(/[^0-9]/g, "");
  if (digits.length < 8) return null;
  return `${digits.slice(0, 4)}-${digits.slice(4, 6)}-${digits.slice(6, 8)}`;
}

function daysBetweenIso(a: string, b: string): number {
  const ta = Date.parse(`${a}T00:00:00Z`);
  const tb = Date.parse(`${b}T00:00:00Z`);
  if (!Number.isFinite(ta) || !Number.isFinite(tb)) return 0;
  return Math.round(Math.abs(tb - ta) / 86_400_000);
}

/**
 * Builds a real `InsarBaselineNetwork` directly from `IfgStackSummary.products[]`
 * without fabricating missing perpendicular baselines or coherence values.
 * If fewer than 2 epochs can be linked by finite `bperp_m`, the chart honestly
 * renders in `temporal_only` mode.
 */
export function buildBaselineNetworkFromIfgStack(
  stack: IfgStackSummary | null | undefined,
  options?: {
    pairCoherences?: Record<string, number | null>;
    coherenceThreshold?: number | null;
  },
): InsarBaselineNetwork | null {
  if (!stack || !stack.products || stack.products.length === 0) return null;

  const dateSet = new Set<string>();
  const validPairs: Array<{
    id: string;
    d1: string;
    d2: string;
    temporalDays: number;
    bperpM: number | null;
  }> = [];

  for (const prod of stack.products) {
    const d1 = normalizeIsoDate(prod.date1);
    const d2 = normalizeIsoDate(prod.date2);
    if (!d1 || !d2 || d1 === d2) continue;
    dateSet.add(d1);
    dateSet.add(d2);
    const temporalDays =
      typeof prod.temporal_baseline_days === "number" && Number.isFinite(prod.temporal_baseline_days)
        ? Math.abs(Math.round(prod.temporal_baseline_days))
        : daysBetweenIso(d1, d2);
    const bperpM =
      typeof prod.bperp_m === "number" && Number.isFinite(prod.bperp_m)
        ? prod.bperp_m
        : null;
    validPairs.push({ id: prod.product_id, d1, d2, temporalDays, bperpM });
  }

  const dates = [...dateSet].sort();
  if (dates.length < 2 || validPairs.length === 0) return null;

  // Solve relative Bperp per epoch using BFS over observed finite pair baselines only.
  const adj = new Map<string, Array<{ next: string; delta: number }>>();
  let finiteEdgeCount = 0;
  for (const p of validPairs) {
    if (p.bperpM === null) continue;
    finiteEdgeCount += 1;
    if (!adj.has(p.d1)) adj.set(p.d1, []);
    if (!adj.has(p.d2)) adj.set(p.d2, []);
    adj.get(p.d1)!.push({ next: p.d2, delta: p.bperpM });
    adj.get(p.d2)!.push({ next: p.d1, delta: -p.bperpM });
  }

  const perpBaselines: Record<string, number | null> = {};
  if (finiteEdgeCount > 0) {
    const refDate = dates[Math.floor(dates.length / 2)];
    const visited = new Map<string, number>();
    const startDate = adj.has(refDate) ? refDate : [...adj.keys()][0];
    if (startDate) {
      visited.set(startDate, 0);
      const queue = [startDate];
      while (queue.length > 0) {
        const cur = queue.shift()!;
        const curVal = visited.get(cur) ?? 0;
        for (const edge of adj.get(cur) ?? []) {
          if (!visited.has(edge.next)) {
            visited.set(edge.next, curVal + edge.delta);
            queue.push(edge.next);
          }
        }
      }
      if (visited.size >= 2) {
        for (const [d, v] of visited.entries()) {
          perpBaselines[d] = Math.round(v * 10) / 10;
        }
      }
    }
  }

  const candidates: Hyp3Candidate[] = dates.map((d) => ({
    key: d,
    granuleId: d,
    kind: "burst",
    dateKey: d,
    acquisitionDatetime: `${d}T00:00:00Z`,
    orbitDirection: "",
    relativeOrbit: null,
    frame: null,
    polarization: "",
    burstFullId: null,
    burstSubswath: null,
    burstRelativeId: null,
    burstIndex: null,
    groupKey: stack.stack_id,
    label: d,
  }));

  const includedPairs: BaselineInputPair[] = validPairs.map((p) => ({
    id: p.id,
    refId: p.d1,
    secId: p.d2,
    temporalDays: p.temporalDays,
    perpBaselineDiffM: p.bperpM,
    underlyingPairIds: [p.id],
  }));

  return buildInsarBaselineNetwork({
    candidates,
    includedPairs,
    perpendicularBaselines: perpBaselines,
    pairCoherences: options?.pairCoherences,
    coherenceThreshold: options?.coherenceThreshold ?? null,
    referenceNodeId: dates[Math.floor(dates.length / 2)] ?? dates[0],
  });
}

/**
 * Counts how many pairs in `stack.products` carry a real finite `bperp_m`.
 */
export function countValidStackBperp(stack: IfgStackSummary | null | undefined): number {
  if (!stack?.products) return 0;
  return stack.products.filter(
    (p) => typeof p.bperp_m === "number" && Number.isFinite(p.bperp_m),
  ).length;
}

/**
 * Converts a backend `SbasNetworkPlan` (from `preflight_local_sbas_stack` or `sbas_stack_qc.json`)
 * into an `InsarBaselineNetwork` renderable directly by `InsarBaselineNetworkChart`.
 */
export function buildBaselineNetworkFromSbasPlan(
  plan: {
    epochs: ReadonlyArray<{
      date: string;
      bperp_to_ref_m: number;
      pass_direction?: string;
      polarization?: string;
      subswath?: string;
    }>;
    pairs: ReadonlyArray<{
      pair_slug: string;
      reference_date: string;
      secondary_date: string;
      temporal_baseline_days: number;
      perp_baseline_m: number;
    }>;
    reference_epoch_index?: number;
  } | null | undefined,
): InsarBaselineNetwork | null {
  if (!plan || plan.epochs.length < 2 || plan.pairs.length === 0) return null;

  const toIso = (raw: string) => normalizeIsoDate(raw) ?? raw;
  const candidates: Hyp3Candidate[] = plan.epochs.map((ep) => {
    const d = toIso(ep.date);
    return {
      key: d,
      granuleId: d,
      kind: "burst",
      dateKey: d,
      acquisitionDatetime: `${d}T00:00:00Z`,
      orbitDirection: ep.pass_direction ?? "",
      relativeOrbit: null,
      frame: null,
      polarization: ep.polarization ?? "",
      burstFullId: null,
      burstSubswath: ep.subswath ?? null,
      burstRelativeId: null,
      burstIndex: null,
      groupKey: "local_sbas",
      label: d,
    };
  });

  const perpBaselines: Record<string, number | null> = {};
  for (const ep of plan.epochs) {
    const d = toIso(ep.date);
    perpBaselines[d] = Number.isFinite(ep.bperp_to_ref_m)
      ? Math.round(ep.bperp_to_ref_m * 10) / 10
      : null;
  }

  const includedPairs: BaselineInputPair[] = plan.pairs.map((p) => ({
    id: p.pair_slug,
    refId: toIso(p.reference_date),
    secId: toIso(p.secondary_date),
    temporalDays: Math.abs(Math.round(p.temporal_baseline_days)),
    perpBaselineDiffM: Number.isFinite(p.perp_baseline_m) ? p.perp_baseline_m : null,
    underlyingPairIds: [p.pair_slug],
  }));

  const refEpoch = plan.epochs[plan.reference_epoch_index ?? Math.floor(plan.epochs.length / 2)] ?? plan.epochs[0];
  return buildInsarBaselineNetwork({
    candidates,
    includedPairs,
    perpendicularBaselines: perpBaselines,
    referenceNodeId: toIso(refEpoch.date),
    hasSignedPairBperp: true,
  });
}
